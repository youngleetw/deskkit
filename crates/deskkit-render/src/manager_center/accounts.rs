//! 設定頁的「帳號」清單：已連結的帳號各一列，「新增帳號」選單只列出還沒連結的服務。
//!
//! - 有哪些服務由 [`deskkit_common::account_services`] 決定；連結狀態由宿主以
//!   [`ManagerHostEvent::QueryAccounts`] 提供（版本號沒變時宿主不回傳內容）。這裡不接觸權杖、也不讀檔。
//! - 操作以 [`ManagerAccountCommand`] 送回宿主，由宿主執行既有的登入、同步與登出流程。
//! - 行事曆訂閱網址是秘密：畫面、朗讀與選單都只出現主機名稱，輸入時一律遮罩。
//! - 登入一律在預設瀏覽器完成，這裡沒有任何帳號或密碼的輸入欄；有風險的服務先顯示一段說明。
//! - 登出與移除用視窗內的工作表確認一次（與匯入版面相同的做法）。

#![allow(unsafe_code)] // Direct2D 繪圖邊界

use deskkit_common::account_services::{self, AccountGroup, AccountService, DeviceCode};
use deskkit_common::widget_data::UninstallFacts;
use deskkit_common::{ColorRgba, ThemeMode, WidgetConfigField, WidgetManifest, ics_sources};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_ELLIPSE, D2D1_ROUNDED_RECT, ID2D1DeviceContext};
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
use windows_numerics::Vector2;

use super::{
    ButtonKind, CAPTION_LINE_H, CARD_PAD, CONTROL_H, GROUP_GAP, HitId, HitZone, InlineEditState,
    MANAGER_FIRST_WIDGET_TAB, MANAGER_RADIUS_DIP, ManagerColors, ManagerHostEvent, ManagerUiState,
    ManagerWidgetEntry, MenuEntry, MenuItem, MenuKind, MenuOwner, MenuPopover, PageCtx, ROW_H,
    ROW_H_CAPTION, SHEET_FOOTER_H, SHEET_MARGIN_Y, SHEET_PAD, SheetGeom, WindowRuntime, a11y,
    button_width, draw_mac_button, draw_ui_paragraph_top, draw_ui_text, dropdown,
    field_visible_when, gallery_paint, inline_field, measure_paragraph_lines, measure_ui_text,
    paint_sheet_backdrop, search_field, solid, stroke_inset_rounded,
};
use crate::RenderError;
use crate::focus::FocusRect;
use crate::icons::{IconSurface, draw_vector_icon_on, is_supported_icon};

/// 帳號目前的狀態（宿主提供）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ManagerAccountState {
    /// 沒有連結（不列出）
    #[default]
    NotLinked,
    /// 連線中
    Connecting,
    /// 等待使用者在瀏覽器完成登入
    WaitingBrowser,
    /// 已連結，正在第一次取得用量
    ReadingUsage,
    /// 已連結
    Linked,
    /// 需要重新登入
    NeedsSignIn,
    /// 最近一次更新失敗
    Failed,
    /// 已連結，但服務不提供用量
    NoUsage,
    /// 正在登出
    SigningOut,
}

/// 等待使用者在瀏覽器完成登入時的情況（只有可以重新開啟登入頁的服務）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerSignInWait {
    /// 剛開啟登入頁
    Fresh,
    /// 超過一分鐘沒有結果
    Slow,
    /// 登入頁帶回了錯誤；仍在等待
    PageError,
}

impl ManagerSignInWait {
    const ALL: [Self; 3] = [Self::Fresh, Self::Slow, Self::PageError];

    /// 按鈕旁的說明。
    const fn hint(self) -> &'static str {
        match self {
            Self::Fresh => "在瀏覽器完成後會自動繼續。",
            Self::Slow => {
                "還沒收到登入結果。請在瀏覽器完成；頁面出錯或已關閉時，請重新開啟登入頁或取消。"
            }
            Self::PageError => "登入頁回報沒有完成。請重新開啟登入頁再試，或取消。",
        }
    }
}

/// 一個服務的狀態。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerAccountStatus {
    /// 套件 ID
    pub package: String,
    /// 服務識別碼（見 [`deskkit_common::account_services`]）
    pub service: String,
    /// 目前的狀態
    pub state: ManagerAccountState,
    /// 等待瀏覽器時要使用者到網頁輸入或核對的代碼（只顯示與複製）
    pub code: Option<DeviceCode>,
    /// 等待瀏覽器時的情況；不能重新開啟登入頁的服務為 `None`
    pub wait: Option<ManagerSignInWait>,
    /// 名稱下方的說明（資料從哪裡來、沒有用量的原因）
    pub detail: Option<String>,
    /// 不是登入，而是從這台電腦上的官方程式讀取
    pub local: bool,
    /// 保存了瀏覽器登入（從官方程式讀取時可以改回去）
    pub signed_in: bool,
    /// 還沒存回帳號的修改有幾項：登出會捨棄它們
    pub unsaved: usize,
}

/// 可以不登入、改從這台電腦上的官方程式讀取的服務。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerLocalSource {
    /// 服務識別碼
    pub service: String,
    /// 程式名稱
    pub program: String,
    /// 這台電腦上找得到
    pub found: bool,
}

/// 一個實例可以登入的服務。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerAccountOffers {
    /// 實例鍵
    pub instance_key: String,
    /// 服務識別碼
    pub services: Vec<String>,
}

/// 宿主要求顯示的帳號頁（卡片上的登入或「新增帳號」按鈕）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerAccountPage {
    /// 識別碼（新的要求一定比較大）
    pub id: u64,
    /// 要切換到的實例
    pub instance_key: String,
    /// 顯示這個服務的登入前說明；`None` 為開啟「新增帳號」選單
    pub service: Option<String>,
}

/// 要讓使用者知道的一句話（登入失敗的原因、更新太頻繁…）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerAccountNotice {
    /// 識別碼（新的訊息一定比較大）
    pub id: u64,
    /// 套件 ID
    pub package: String,
    /// 登入失敗的服務；一般說明為 `None`
    pub failed_service: Option<String>,
    /// 顯示文字
    pub text: String,
}

/// 全部帳號的狀態（宿主提供；沒有列出的服務視為沒有連結）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagerAccountsView {
    /// 各服務的狀態
    pub statuses: Vec<ManagerAccountStatus>,
    /// 最近一次下載失敗的訂閱網址（[`ics_sources::fingerprint`]）
    pub failed_feeds: Vec<u64>,
    /// 已知的訂閱行事曆名稱（[`ics_sources::fingerprint`]、[`ics_sources::display_name`]）
    pub feed_names: Vec<(u64, String)>,
    /// 使用者要求的更新還在進行的套件
    pub syncing: Vec<String>,
    /// 目前不能開始新的登入的套件（另一個帳號正在登入）
    pub signing_in: Vec<String>,
    /// 目前的訊息
    pub notice: Option<ManagerAccountNotice>,
    /// 各實例可以登入的服務；沒有列出的實例比照套件本身
    pub offers: Vec<ManagerAccountOffers>,
    /// 可以改從官方程式讀取的服務
    pub local: Vec<ManagerLocalSource>,
    /// 要顯示的帳號頁
    pub page: Option<ManagerAccountPage>,
}

/// 使用者對帳號的操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerAccountAction {
    /// 登入或連結
    SignIn {
        /// 使用者剛剛看過登入前的說明並選擇繼續
        notice_accepted: bool,
    },
    /// 不登入，改從這台電腦上的官方程式讀取
    UseLocal,
    /// 從官方程式改回已保存的瀏覽器登入
    UseBrowser,
    /// 取消等待中的登入
    Cancel,
    /// 重新開啟等待中的登入頁
    Reopen,
    /// 複製要到網頁輸入的代碼
    CopyCode,
    /// 立即更新
    Sync,
    /// 登出或中斷連結（已確認）
    SignOut,
}

/// 送給宿主的操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerAccountCommand {
    /// 操作所在的實例
    pub instance_key: String,
    /// 套件 ID
    pub package: String,
    /// 服務識別碼；`None` 為行事曆訂閱
    pub service: Option<String>,
    /// 操作
    pub action: ManagerAccountAction,
}

/// 帳號清單的控制項。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountHit {
    /// 一列的「⋯」
    More(AccountRow),
    /// 一列的「重新登入」（登入已過期）
    SignIn(String),
    /// 一列的「改用…」（服務不提供用量，但這台電腦上有官方程式）
    UseLocal(String),
    /// 「新增帳號」
    Add,
    /// 取消等待中的登入
    Cancel(String),
    /// 重新開啟等待中的登入頁
    Reopen(String),
    /// 複製要到網頁輸入的代碼
    CopyCode(String),
    /// 新增訂閱網址的輸入框
    FeedField,
    /// 「加入」訂閱網址
    FeedAdd,
    /// 取消新增訂閱網址
    FeedDismiss,
    /// 確認工作表的按鈕（`true` = 執行）
    Confirm(bool),
}

/// 清單中的一列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountRow {
    /// 服務
    Service(String),
    /// 第 n 個訂閱網址
    Feed(usize),
}

/// 帳號選單屬於哪個控制項。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountMenu {
    /// 「新增帳號」
    Add,
    /// 一列的「⋯」
    Row(AccountRow),
}

/// 新增行事曆訂閱網址（訂閱不是登入，沒有其他輸入步驟）。
#[derive(Debug, Clone)]
struct FeedStep {
    instance_key: String,
    url: String,
    message: Option<&'static str>,
}

const FEED_TITLE: &str = "新增行事曆訂閱";
const FEED_HELP: &str =
    "貼上 Google、Outlook 或 iCloud 行事曆的私人網址（https:// 或 webcal:// 開頭）。";
const FEED_LABEL: &str = "訂閱網址";

/// 確認之後要做的事。
#[derive(Debug, Clone, PartialEq, Eq)]
enum ConfirmKind {
    /// 登出或移除一列
    Remove(AccountRow),
    /// 看過說明後開始登入
    SignIn(&'static str),
    /// 只看說明
    About(&'static str),
    /// 解除安裝一個小工具
    Uninstall,
    /// 家庭頁的確認（見 `home_ui`）
    Home(HomeAsk),
}

/// 家庭頁要確認的事 `(本機編號)`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum HomeAsk {
    /// 移除裝置
    RemoveDevice(String),
    /// 移除場景
    RemoveScene(String),
    /// 把型號送到外部網站以取得完整功能
    FetchSpec(String),
}

impl ConfirmKind {
    /// 會刪除東西：內文是一段話，按鈕是紅色。
    const fn is_removal(&self) -> bool {
        matches!(
            self,
            Self::Remove(_)
                | Self::Uninstall
                | Self::Home(HomeAsk::RemoveDevice(_) | HomeAsk::RemoveScene(_))
        )
    }
}

/// 顯示中的確認工作表。
#[derive(Debug, Clone, PartialEq, Eq)]
struct AccountConfirm {
    instance_key: String,
    kind: ConfirmKind,
    title: String,
    body: String,
    /// 執行的按鈕；只看說明時為 `None`（只有一個「關閉」）
    button: Option<&'static str>,
    /// 關閉後焦點回到哪裡
    origin: AccountHit,
}

impl AccountConfirm {
    /// 不執行任何事的按鈕（預設按鈕，也是 Esc）。
    const fn dismiss_label(&self) -> &'static str {
        if self.button.is_some() {
            "取消"
        } else {
            "關閉"
        }
    }
}

/// 帳號清單的介面狀態。
#[derive(Debug, Clone, Default)]
pub(super) struct AccountUi {
    revision: u64,
    view: ManagerAccountsView,
    step: Option<FeedStep>,
    confirm: Option<AccountConfirm>,
    /// 換頁後不再顯示到這個識別碼為止的訊息
    seen_notice: u64,
    /// 處理過的 [`ManagerAccountPage`]
    seen_page: u64,
}

impl AccountUi {
    /// 顯示家庭頁的確認工作表。
    pub(super) fn ask_home(
        &mut self,
        instance_key: String,
        ask: HomeAsk,
        title: String,
        body: String,
        button: &'static str,
    ) {
        self.confirm = Some(AccountConfirm {
            instance_key,
            kind: ConfirmKind::Home(ask),
            title,
            body,
            button: Some(button),
            origin: AccountHit::Add,
        });
    }

    /// 確認工作表開啟中（蓋在整個視窗上）。
    pub(super) fn sheet_open(&self) -> bool {
        self.confirm.is_some()
    }

    /// 需要定期檢查狀態：登入或更新正在進行。
    pub(super) fn busy(&self) -> bool {
        !self.view.signing_in.is_empty()
            || !self.view.syncing.is_empty()
            || self
                .view
                .statuses
                .iter()
                .any(|s| s.state == ManagerAccountState::SigningOut)
    }

    /// 離開頁面：收起步驟，看過的訊息不再出現。
    pub(super) fn leave_page(&mut self) {
        self.step = None;
        self.confirm = None;
        if let Some(notice) = &self.view.notice {
            self.seen_notice = self.seen_notice.max(notice.id);
        }
    }
}

/// 列內編輯屬於新增訂閱網址時的鍵（不是小工具設定）。
const STEP_EDIT_KEY: &str = "account:feed";

/// 列內編輯是否屬於新增訂閱網址。
pub(super) fn is_step_edit(edit: &InlineEditState) -> bool {
    edit.key == STEP_EDIT_KEY
}

// ── 模型 ─────────────────────────────────────────────────────────────────────

/// 這個實例要顯示的帳號清單：目錄有這個套件，而且目前的模式用得到帳號。
pub(super) fn group_of(entry: &ManagerWidgetEntry) -> Option<&'static AccountGroup> {
    use deskkit_common::ConfigPresentation::AccountSource;
    let group = account_services::group_for(&entry.manifest)?;
    entry
        .manifest
        .config
        .iter()
        .any(|f| {
            f.presentation == Some(AccountSource)
                && field_visible_when(&entry.manifest, &entry.config_values, f)
        })
        .then_some(group)
}

/// 這個動作是否由帳號清單取代（不再列在「動作」）。
pub(super) fn replaces_action(manifest: &WidgetManifest, action_id: &str) -> bool {
    account_services::group_for(manifest).is_some_and(|g| g.actions.contains(&action_id))
}

/// 一列要顯示的內容。
#[derive(Debug, Clone, PartialEq, Eq)]
struct RowModel {
    row: AccountRow,
    name: String,
    /// 名稱下方的灰字（訂閱網址的主機）
    detail: Option<String>,
    icon: &'static str,
    state: ManagerAccountState,
    /// 等待瀏覽器時要輸入或核對的代碼
    code: Option<DeviceCode>,
    /// 等待瀏覽器時的情況：這一列多出說明與「重新開啟登入頁」
    wait: Option<ManagerSignInWait>,
    /// 更新失敗時的狀態文字
    failed_text: &'static str,
    /// 從官方程式讀取（不是登入）
    local: bool,
    /// 服務不提供用量時可以改用的官方程式
    offer: Option<String>,
    /// 登入已過期，而且這個版本可以重新登入
    can_sign_in: bool,
}

impl RowModel {
    /// 等待瀏覽器的列一開始就留好說明的空間：提示出現時按鈕不會移動。
    fn height(&self, page: &PageCtx<'_>) -> f32 {
        if self.wait.is_some() {
            ROW_H + WaitLayout::new(page, self).height
        } else if self.detail.is_some() {
            ROW_H_CAPTION
        } else {
            ROW_H
        }
    }

    /// 朗讀用的名稱：有第二行時一併唸出。
    fn spoken_name(&self) -> String {
        match &self.detail {
            Some(detail) => format!("{}，{detail}", self.name),
            None => self.name.clone(),
        }
    }

    /// 狀態文字；有代碼時說明要輸入或核對什麼。
    fn status_text(&self) -> String {
        match &self.code {
            Some(code) if code.prefilled => format!("請在瀏覽器確認代碼 {}", code.text),
            Some(code) => format!("請在瀏覽器輸入代碼 {}", code.text),
            None if self.state == ManagerAccountState::Failed => self.failed_text.to_string(),
            None if self.state == ManagerAccountState::ReadingUsage && self.local => {
                "正在取得用量…".to_string()
            }
            None => state_text(self.state).to_string(),
        }
    }
}

fn service_icon(service: &AccountService) -> &'static str {
    service
        .icons
        .iter()
        .copied()
        .find(|name| is_supported_icon(name))
        .unwrap_or("circle")
}

impl ManagerAccountsView {
    fn status(&self, package: &str, service: &str) -> ManagerAccountState {
        self.statuses
            .iter()
            .find(|s| s.package == package && s.service == service)
            .map_or(ManagerAccountState::NotLinked, |s| s.state)
    }

    fn has_saved_sign_in(&self, package: &str, service: &str) -> bool {
        self.statuses
            .iter()
            .any(|s| s.package == package && s.service == service && s.signed_in)
    }

    /// 名稱下方的說明，以及是不是從官方程式讀取。
    fn source(&self, package: &str, service: &str) -> (Option<String>, bool) {
        self.statuses
            .iter()
            .find(|s| s.package == package && s.service == service)
            .map_or((None, false), |s| (s.detail.clone(), s.local))
    }

    fn local_source(&self, service: &str) -> Option<&ManagerLocalSource> {
        self.local.iter().find(|l| l.service == service)
    }

    fn sign_in_wait(&self, package: &str, service: &str) -> Option<ManagerSignInWait> {
        self.statuses
            .iter()
            .find(|s| s.package == package && s.service == service)
            .and_then(|s| s.wait)
    }

    fn device_code(&self, package: &str, service: &str) -> Option<&DeviceCode> {
        self.statuses
            .iter()
            .find(|s| s.package == package && s.service == service)
            .and_then(|s| s.code.as_ref())
    }

    /// 這個實例能不能登入某個服務。
    fn offers_sign_in(&self, entry: &ManagerWidgetEntry, service: &str) -> bool {
        let of = |key: &str| self.offers.iter().find(|o| o.instance_key == key);
        of(&entry.instance_key)
            .or_else(|| of(&entry.manifest.widget.id))
            .is_some_and(|o| o.services.iter().any(|s| s == service))
    }

    /// 登入已過期而且可以重新登入：除了重新登入，其他更新都不會成功。
    fn is_expired(&self, group: &AccountGroup, entry: &ManagerWidgetEntry, service: &str) -> bool {
        self.status(group.package, service) == ManagerAccountState::NeedsSignIn
            && self.offers_sign_in(entry, service)
    }

    /// 暫時不能開始別的登入。還在等瀏覽器、可以重新開啟的登入不算：開始別的登入就會取代它，
    /// 關掉瀏覽器分頁的使用者不必先找到「取消」。
    fn is_signing_in(&self, package: &str) -> bool {
        let replaceable = self
            .statuses
            .iter()
            .any(|s| s.package == package && s.wait.is_some());
        !replaceable && self.signing_in.iter().any(|p| p == package)
    }

    fn is_syncing(&self, package: &str) -> bool {
        self.syncing.iter().any(|p| p == package)
    }
}

fn feeds_raw<'a>(group: &AccountGroup, entry: &'a ManagerWidgetEntry) -> &'a str {
    group
        .feeds_key
        .and_then(|key| entry.config_values.get(key))
        .map_or("", String::as_str)
}

/// 已連結（或正在連結）的帳號與訂閱網址，依目錄順序。
fn rows(
    view: &ManagerAccountsView,
    group: &AccountGroup,
    entry: &ManagerWidgetEntry,
) -> Vec<RowModel> {
    use ManagerAccountState as S;
    // 使用者按了「立即更新」：同一次更新涵蓋這個套件的全部帳號
    let shown = |state: S| match state {
        S::Linked | S::Failed | S::NoUsage if view.is_syncing(group.package) => S::Connecting,
        other => other,
    };
    let mut out: Vec<RowModel> = group
        .services
        .iter()
        .filter_map(|s| {
            let state = view.status(group.package, s.id);
            let (detail, local) = view.source(group.package, s.id);
            let offer = view
                .local_source(s.id)
                .filter(|l| state == S::NoUsage && l.found && !local)
                .map(|l| l.program.clone());
            // 讀不到用量但電腦上有官方程式：直接說可以怎麼做，不列原因
            let detail = offer
                .as_ref()
                .map(|program| format!("改用這台電腦上的 {program} 讀取"))
                .or(detail);
            (state != S::NotLinked).then(|| RowModel {
                row: AccountRow::Service(s.id.to_string()),
                name: s.name.to_string(),
                detail: detail.filter(|_| state != S::WaitingBrowser),
                local,
                offer,
                icon: service_icon(s),
                state: shown(state),
                code: view
                    .device_code(group.package, s.id)
                    .filter(|_| state == S::WaitingBrowser)
                    .cloned(),
                wait: view
                    .sign_in_wait(group.package, s.id)
                    .filter(|_| state == S::WaitingBrowser),
                failed_text: if group.package == AI_PACKAGE {
                    "用量無法取得"
                } else {
                    state_text(S::Failed)
                },
                can_sign_in: view.is_expired(group, entry, s.id),
            })
        })
        .collect();
    let raw = feeds_raw(group, entry);
    let urls = ics_sources::split(raw);
    out.extend(
        ics_sources::labels(raw, &view.feed_names)
            .into_iter()
            .zip(urls)
            .enumerate()
            .map(|(i, (label, url))| {
                let failed = view.failed_feeds.contains(&ics_sources::fingerprint(url));
                RowModel {
                    row: AccountRow::Feed(i),
                    name: label.title,
                    detail: label.host,
                    icon: "link",
                    state: shown(if failed { S::Failed } else { S::Linked }),
                    code: None,
                    wait: None,
                    failed_text: state_text(S::Failed),
                    local: false,
                    offer: None,
                    can_sign_in: false,
                }
            }),
    );
    out
}

/// AI 用量套件：帳號連結的是用量，不是行程或待辦。
const AI_PACKAGE: &str = "com.deskkit.ai-usage";

/// 狀態文字。
const fn state_text(state: ManagerAccountState) -> &'static str {
    match state {
        ManagerAccountState::NotLinked => "未連結",
        ManagerAccountState::Connecting => "連線中…",
        ManagerAccountState::WaitingBrowser => "請在瀏覽器完成登入",
        ManagerAccountState::ReadingUsage => "已登入，正在取得用量…",
        ManagerAccountState::Linked => "已連結",
        ManagerAccountState::NeedsSignIn => "需要重新登入",
        ManagerAccountState::Failed => "更新失敗",
        ManagerAccountState::NoUsage => "已登入，但服務暫時不提供用量",
        ManagerAccountState::SigningOut => "登出中…",
    }
}

/// 狀態點的顏色：綠色只給真的已連結的帳號。
fn state_color(state: ManagerAccountState, colors: &ManagerColors) -> ColorRgba {
    match state {
        ManagerAccountState::Linked => colors.status_on,
        ManagerAccountState::NeedsSignIn
        | ManagerAccountState::Failed
        | ManagerAccountState::NoUsage => colors.danger_text,
        ManagerAccountState::NotLinked
        | ManagerAccountState::Connecting
        | ManagerAccountState::WaitingBrowser
        | ManagerAccountState::ReadingUsage
        | ManagerAccountState::SigningOut => colors.text_muted,
    }
}

/// 進行中的登入沒有可用的操作，不顯示「⋯」；更新中仍保留（位置與焦點不變）。
fn has_menu(model: &RowModel, view: &ManagerAccountsView, package: &str) -> bool {
    match model.state {
        ManagerAccountState::WaitingBrowser
        | ManagerAccountState::ReadingUsage
        | ManagerAccountState::SigningOut => false,
        ManagerAccountState::Connecting => view.is_syncing(package),
        _ => true,
    }
}

/// 「新增帳號」選單的項目；沒有可新增的服務時為空。
fn add_entries(
    view: &ManagerAccountsView,
    group: &AccountGroup,
    entry: &ManagerWidgetEntry,
) -> Vec<MenuEntry> {
    let busy = view.is_signing_in(group.package);
    let mut out: Vec<MenuEntry> = group
        .services
        .iter()
        .filter(|s| {
            view.status(group.package, s.id) == ManagerAccountState::NotLinked
                && view.offers_sign_in(entry, s.id)
        })
        .flat_map(|s| {
            let item = |id: String, usable: bool, description: String| {
                MenuEntry::Item(MenuItem {
                    icon: Some(service_icon(s)),
                    disabled: busy || !usable,
                    description: if busy {
                        "先完成目前的登入".to_string()
                    } else {
                        description
                    },
                    ..MenuItem::new(id, s.name)
                })
            };
            // 有官方程式可用的服務：先列不必另外登入的方式
            let local = view.local_source(s.id);
            let browser = if local.is_some() {
                "用瀏覽器登入"
            } else {
                ""
            };
            local
                .map(|l| {
                    let text = if l.found {
                        format!("使用這台電腦上的 {}", l.program)
                    } else {
                        format!("這台電腦上找不到 {}，請先安裝", l.program)
                    };
                    item(format!("{LOCAL_ITEM}{}", s.id), l.found, text)
                })
                .into_iter()
                .chain([item(s.id.to_string(), true, browser.to_string())])
        })
        .collect();
    let can_add_feed = group.feeds_key.is_some()
        && ics_sources::split(feeds_raw(group, entry)).len() < ics_sources::MAX_ICS_URLS;
    if can_add_feed {
        out.push(MenuEntry::Item(MenuItem {
            icon: Some("link"),
            ..MenuItem::new(FEED_ITEM, "行事曆訂閱網址…")
        }));
    }
    out
}

const FEED_ITEM: &str = "feed";
/// 「新增帳號」選單中從官方程式讀取的項目：後面接服務識別碼。
const LOCAL_ITEM: &str = "local:";
const ITEM_USE_LOCAL: &str = "use-local";
const ITEM_USE_BROWSER: &str = "use-browser";
const ITEM_SYNC: &str = "sync";
const ITEM_SIGN_IN: &str = "sign-in";
const ITEM_SHOW: &str = "show";
const ITEM_ABOUT: &str = "about";
const ITEM_SIGN_OUT: &str = "sign-out";
/// 登入過期時列上的按鈕與選單第一項。
const SIGN_IN_AGAIN: &str = "重新登入";

/// 布林設定目前是否開啟。
fn is_on(entry: &ManagerWidgetEntry, key: &str) -> bool {
    let value = entry.config_values.get(key).map(String::as_str);
    let value = value.or_else(|| {
        let field = entry.manifest.config.iter().find(|f| f.key == key);
        field.map(|f| f.default.as_str())
    });
    matches!(value, Some("true" | "1"))
}

/// 一列「⋯」選單的項目。
fn row_entries(
    view: &ManagerAccountsView,
    group: &AccountGroup,
    entry: &ManagerWidgetEntry,
    row: &AccountRow,
) -> Vec<MenuEntry> {
    let syncing = view.is_syncing(group.package);
    let sync = |hidden: bool| {
        MenuEntry::Item(MenuItem {
            disabled: syncing || hidden,
            ..MenuItem::new(
                ITEM_SYNC,
                if syncing {
                    "更新中…"
                } else {
                    "立即更新"
                },
            )
        })
    };
    let remove = |label: &str| {
        [
            MenuEntry::Separator,
            MenuEntry::Item(MenuItem {
                destructive: true,
                ..MenuItem::new(ITEM_SIGN_OUT, label)
            }),
        ]
    };
    match row {
        AccountRow::Feed(_) => std::iter::once(sync(false)).chain(remove("移除")).collect(),
        AccountRow::Service(id) => {
            let Some(service) = group.service(id) else {
                return Vec::new();
            };
            let shown = service.show_key.is_none_or(|key| is_on(entry, key));
            let first = if view.is_expired(group, entry, id) {
                MenuEntry::Item(MenuItem {
                    disabled: view.is_signing_in(group.package),
                    ..MenuItem::new(ITEM_SIGN_IN, SIGN_IN_AGAIN)
                })
            } else {
                sync(!shown)
            };
            let mut out = vec![first];
            if service.show_key.is_some() {
                out.push(MenuEntry::Item(MenuItem {
                    checked: shown,
                    toggle: true,
                    ..MenuItem::new(ITEM_SHOW, "顯示在卡片上")
                }));
            }
            let (_, local) = view.source(group.package, id);
            if let Some(source) = view.local_source(id).filter(|l| l.found && !local) {
                out.push(MenuEntry::Item(MenuItem {
                    disabled: view.is_signing_in(group.package),
                    description: "瀏覽器登入會保留".to_string(),
                    ..MenuItem::new(
                        ITEM_USE_LOCAL,
                        format!("改用這台電腦上的 {}", source.program),
                    )
                }));
            }
            let saved = view.has_saved_sign_in(group.package, id);
            if local && saved {
                out.push(MenuEntry::Item(MenuItem {
                    disabled: view.is_signing_in(group.package),
                    ..MenuItem::new(ITEM_USE_BROWSER, "改回瀏覽器登入")
                }));
            }
            if service.notice.is_some() && (!local || saved) {
                out.push(MenuEntry::Item(MenuItem::new(ITEM_ABOUT, "關於這個登入…")));
            }
            out.extend(remove(if local && !saved {
                "移除"
            } else {
                service.sign_out
            }));
            out
        }
    }
}

/// 目前要顯示的訊息。
fn visible_notice<'a>(ui: &'a ManagerUiState, package: &str) -> Option<&'a str> {
    ui.accounts
        .view
        .notice
        .as_ref()
        .filter(|n| n.package == package && n.id > ui.accounts.seen_notice)
        .map(|n| n.text.as_str())
}

/// 這個實例開著的輸入步驟。
fn step_of<'a>(ui: &'a ManagerUiState, entry: &ManagerWidgetEntry) -> Option<&'a FeedStep> {
    ui.accounts
        .step
        .as_ref()
        .filter(|s| s.instance_key == entry.instance_key)
}

/// 用來選服務的選項設定（每個選項都是目錄裡的服務，例如「預設顯示的服務」）要列出的選項：
/// 可以登入或已經連結的服務。少於兩個已連結時沒有東西可選，回傳空清單；其他設定為 `None`。
pub(super) fn service_options(
    ui: &ManagerUiState,
    entry: &ManagerWidgetEntry,
    field: &WidgetConfigField,
) -> Option<Vec<usize>> {
    use ManagerAccountState as S;
    let group = group_of(entry)?;
    let is_picker = !field.options.is_empty()
        && field
            .options
            .iter()
            .all(|o| group.service(&o.value).is_some());
    if !is_picker {
        return None;
    }
    let view = &ui.accounts.view;
    let linked = |service: &str| {
        let state = view.status(group.package, service);
        matches!(
            state,
            S::Linked | S::ReadingUsage | S::Failed | S::NoUsage | S::NeedsSignIn
        )
    };
    if group.services.iter().filter(|s| linked(s.id)).count() < 2 {
        return Some(Vec::new());
    }
    let listed = field.options.iter().enumerate();
    Some(
        listed
            .filter(|(_, o)| linked(&o.value) || view.offers_sign_in(entry, &o.value))
            .map(|(i, _)| i)
            .collect(),
    )
}

/// 輸入步驟是否還在頁面上（模式改變後帳號清單會消失）。
pub(super) fn step_hidden(ui: &ManagerUiState) -> bool {
    ui.accounts.step.as_ref().is_none_or(|step| {
        !ui.widgets
            .iter()
            .any(|w| w.instance_key == step.instance_key && group_of(w).is_some())
    })
}

/// 開啟帳號清單的選單。
fn build_menu(ui: &ManagerUiState, w_idx: usize, target: &AccountMenu) -> Option<MenuPopover> {
    let entry = ui.widgets.get(w_idx)?;
    let group = group_of(entry)?;
    let view = &ui.accounts.view;
    let (anchor, name, entries) = match target {
        AccountMenu::Add => (
            AccountHit::Add,
            "新增帳號".to_string(),
            add_entries(view, group, entry),
        ),
        AccountMenu::Row(row) => (
            AccountHit::More(row.clone()),
            rows(view, group, entry)
                .into_iter()
                .find(|r| r.row == *row)?
                .name,
            row_entries(view, group, entry, row),
        ),
    };
    (!entries.is_empty()).then(|| {
        MenuPopover::new(
            MenuOwner::Account(w_idx, target.clone()),
            HitId::Account(w_idx, anchor),
            name,
            MenuKind::Commands,
            entries,
        )
    })
}

/// 登出或移除的確認文字。
fn build_confirm(
    view: &ManagerAccountsView,
    entry: &ManagerWidgetEntry,
    group: &AccountGroup,
    row: &AccountRow,
) -> Option<AccountConfirm> {
    let (title, body, button) = match row {
        AccountRow::Service(id) => {
            let service = group.service(id)?;
            let program = view
                .local_source(id)
                .filter(|_| view.source(group.package, id).1);
            if let Some(source) = program {
                let (verb, saved) = if view.has_saved_sign_in(group.package, id) {
                    ("登出", "這會刪除這台電腦上保存的登入資料。")
                } else {
                    ("移除", "")
                };
                return Some(AccountConfirm {
                    instance_key: entry.instance_key.clone(),
                    kind: ConfirmKind::Remove(row.clone()),
                    title: format!("要{verb} {} 嗎？", service.name),
                    body: format!(
                        "{saved}DeskKit 不會再執行 {0} 讀取用量，{0} 本身的登入不受影響。",
                        source.program
                    ),
                    button: Some(verb),
                    origin: AccountHit::More(row.clone()),
                });
            }
            let ask = if service.sign_out == "登出" {
                format!("要登出 {} 嗎？", service.name)
            } else {
                format!("要中斷「{}」的連結嗎？", service.name)
            };
            let mut body = format!(
                "這會刪除這台電腦上保存的登入資料，桌面上所有「{}」卡片都會受影響。",
                entry.manifest.widget.name
            );
            let unsaved = view
                .statuses
                .iter()
                .find(|s| s.package == group.package && s.service == *id)
                .map_or(0, |s| s.unsaved);
            if unsaved > 0 {
                body = format!("有 {unsaved} 項修改還沒存到這個帳號，會一起捨棄。{body}");
            }
            (ask, body, service.sign_out)
        }
        AccountRow::Feed(i) => {
            let name = ics_sources::labels(feeds_raw(group, entry), &view.feed_names)
                .into_iter()
                .nth(*i)?
                .title;
            (
                format!("要移除 {name} 嗎？"),
                "這張卡片不再顯示這份行事曆的行程；之後要重新貼上網址才能加回來。".to_string(),
                "移除",
            )
        }
    };
    Some(AccountConfirm {
        instance_key: entry.instance_key.clone(),
        kind: ConfirmKind::Remove(row.clone()),
        title,
        body,
        button: Some(button),
        origin: AccountHit::More(row.clone()),
    })
}

/// 解除安裝前的確認：會失去什麼要說清楚，並說明只想收起卡片時該用哪個動作。
/// `cards`：桌面上有幾張它的卡片；`facts`：現在會一併刪除的帳號內容。
fn uninstall_confirm(
    entry: &ManagerWidgetEntry,
    cards: usize,
    facts: &UninstallFacts,
) -> AccountConfirm {
    let widget = &entry.manifest.widget;
    let bundled = entry.source == deskkit_common::package::PackageSource::Bundled;
    let mut lines = Vec::new();
    // 一個小工具可能有好幾種內容，分頁只顯示其中一種的名稱：先說清楚會一起解除安裝的有哪些
    let contents = super::gallery::shelf_modes(&entry.manifest);
    if contents.len() > 1 {
        let labels: Vec<&str> = contents.iter().map(|(_, label)| label.as_str()).collect();
        lines.push(format!("包含：{}。", labels.join("、")));
    }
    let gone = match cards {
        0 => String::new(),
        n => format!("桌面上的 {n} 張卡片會收起。"),
    };
    if bundled {
        lines.push(format!(
            "{gone}外觀與選項會留著，之後可以在「更多小工具」再安裝。"
        ));
        lines.extend(
            deskkit_common::widget_data::data_of(&widget.id)
                .map(|data| data.describe_loss(facts))
                .filter(|text| !text.is_empty()),
        );
    } else {
        lines.push(format!("{gone}它的設定與資料會一起刪除。"));
    }
    lines.push(format!(
        "解除安裝後 {} 秒內可以復原。只是不想看到卡片的話，用「{}」就好，不會刪除任何東西。",
        super::UNDO_REMOVAL_WINDOW.as_secs(),
        deskkit_common::ui_copy::LABEL_REMOVE_FROM_DESKTOP,
    ));
    AccountConfirm {
        instance_key: entry.instance_key.clone(),
        kind: ConfirmKind::Uninstall,
        title: format!("要解除安裝「{}」嗎？", widget.name),
        body: lines.join("\n"),
        button: Some(deskkit_common::ui_copy::LABEL_UNINSTALL),
        origin: AccountHit::Add,
    }
}

impl ManagerUiState {
    /// 打開解除安裝的確認工作表。
    pub(super) fn ask_uninstall(&mut self, w_idx: usize, facts: &UninstallFacts) {
        if let Some(entry) = self.widgets.get(w_idx) {
            let id = &entry.manifest.widget.id;
            let same = self.widgets.iter().filter(|w| &w.manifest.widget.id == id);
            let cards = same.filter(|w| w.enabled).count();
            self.accounts.confirm = Some(uninstall_confirm(entry, cards, facts));
        }
    }
}

/// 登入前的說明（`about` 時只看說明）；不需要說明的服務為 `None`。
fn build_notice(
    entry: &ManagerWidgetEntry,
    service: &AccountService,
    about: bool,
    origin: AccountHit,
) -> Option<AccountConfirm> {
    Some(AccountConfirm {
        instance_key: entry.instance_key.clone(),
        kind: if about {
            ConfirmKind::About(service.id)
        } else {
            ConfirmKind::SignIn(service.id)
        },
        title: if about {
            format!("關於 {} 的登入", service.name)
        } else {
            account_services::NOTICE_TITLE.to_string()
        },
        body: service.notice?.to_string(),
        button: (!about).then_some("繼續"),
        origin,
    })
}

// ── 操作 ─────────────────────────────────────────────────────────────────────

impl WindowRuntime<'_, '_> {
    /// 向宿主查詢帳號狀態；有變化時回傳 `true`（需要重繪）。
    pub(super) fn poll_accounts(&mut self, hwnd: HWND) -> bool {
        let mut fresh: Option<(u64, ManagerAccountsView)> = None;
        let _ = (self.on_event)(ManagerHostEvent::QueryAccounts(
            self.ui.accounts.revision,
            &mut fresh,
        ));
        let mut changed = false;
        if let Some((revision, view)) = fresh {
            self.ui.accounts.revision = revision;
            changed = self.ui.accounts.view != view;
            self.ui.accounts.view = view;
        }
        if self.ui.accounts.step.is_some() && step_hidden(&self.ui) {
            self.close_account_step(hwnd);
            changed = true;
        }
        if changed {
            self.refresh_account_menu();
        }
        self.show_requested_page(hwnd) || changed
    }

    /// 宿主要求的帳號頁：切換到那個小工具，顯示登入前的說明或「新增帳號」選單。
    /// 其他工作表開著時先等它關閉。
    fn show_requested_page(&mut self, hwnd: HWND) -> bool {
        let seen = self.ui.accounts.seen_page;
        let Some(page) = self.ui.accounts.view.page.clone().filter(|p| p.id > seen) else {
            return false;
        };
        if self.ui.consent.is_some() || self.ui.scenes.sheet.is_some() {
            return false;
        }
        self.ui.accounts.seen_page = page.id;
        let Some(w_idx) = self
            .ui
            .widgets
            .iter()
            .position(|w| w.instance_key == page.instance_key)
        else {
            return false;
        };
        self.ui.close_menu();
        self.cancel_inline_edit(hwnd);
        self.ui.accounts.confirm = None;
        self.switch_tab(MANAGER_FIRST_WIDGET_TAB + w_idx);
        // 先畫出新的頁面，清單的位置才正確
        self.redraw(hwnd);
        if hwnd != HWND::default() {
            // SAFETY: `hwnd` 是目前執行緒擁有的管理中心視窗；使用者剛點擊了同一個程式的卡片。
            let _ = unsafe { SetForegroundWindow(hwnd) };
        }
        let service = page.service.as_deref().and_then(|id| {
            let entry = self.ui.widgets.get(w_idx)?;
            group_of(entry)?.service(id)
        });
        if page.service.is_some() {
            self.sign_in(w_idx, service, AccountHit::Add);
            self.after_input(hwnd);
        } else if let Some(menu) = build_menu(&self.ui, w_idx, &AccountMenu::Add) {
            self.open_menu(hwnd, menu);
        }
        true
    }

    /// 選單開著時狀態改變：換成新的項目，反白留在同一個項目上。
    fn refresh_account_menu(&mut self) {
        let Some(MenuOwner::Account(w_idx, target)) =
            self.ui.menu.as_ref().map(|m| m.owner.clone())
        else {
            return;
        };
        let fresh = build_menu(&self.ui, w_idx, &target);
        match (self.ui.menu.as_mut(), fresh) {
            (Some(menu), Some(fresh)) if menu.entries != fresh.entries => {
                menu.replace_entries(fresh.entries);
                self.ui.sync_menu_focus();
            }
            (Some(_), Some(_)) | (None, _) => {}
            (Some(_), None) => {
                self.ui.close_menu();
            }
        }
    }

    fn send_account(&mut self, w_idx: usize, service: Option<&str>, action: ManagerAccountAction) {
        let Some(entry) = self.ui.widgets.get(w_idx) else {
            return;
        };
        let command = ManagerAccountCommand {
            instance_key: entry.instance_key.clone(),
            package: entry.manifest.widget.id.clone(),
            service: service.map(str::to_string),
            action,
        };
        let _ = (self.on_event)(ManagerHostEvent::AccountCommand(command));
    }

    /// 改寫這個實例的設定（回傳後由呼叫端送出即時變更）。
    pub(super) fn set_account_config(&mut self, w_idx: usize, key: &str, value: String) {
        if let Some(entry) = self.ui.widgets.get_mut(w_idx) {
            entry.config_values.insert(key.to_string(), value);
            let instance = entry.instance_key.clone();
            self.ui.config_dirty_widgets.insert(instance);
        }
    }

    /// 帳號清單的點擊。
    pub(super) fn handle_account_click(&mut self, hwnd: HWND, w_idx: usize, hit: AccountHit) {
        match hit {
            AccountHit::More(_) | AccountHit::Add => {
                let anchor = HitId::Account(w_idx, hit.clone());
                if self.ui.menu.as_ref().is_some_and(|m| m.anchor == anchor) {
                    self.ui.close_menu();
                    return;
                }
                let target = match hit {
                    AccountHit::More(row) => AccountMenu::Row(row),
                    _ => AccountMenu::Add,
                };
                if let Some(menu) = build_menu(&self.ui, w_idx, &target) {
                    self.open_menu(hwnd, menu);
                }
            }
            AccountHit::SignIn(service) => {
                let known = self
                    .ui
                    .widgets
                    .get(w_idx)
                    .and_then(|entry| group_of(entry)?.service(&service));
                // 另一個登入進行中時宿主不會受理
                let busy = self
                    .ui
                    .widgets
                    .get(w_idx)
                    .is_none_or(|e| self.ui.accounts.view.is_signing_in(&e.manifest.widget.id));
                if !busy {
                    self.sign_in(w_idx, known, AccountHit::SignIn(service));
                    let _ = self.poll_accounts(hwnd);
                }
            }
            AccountHit::UseLocal(service) => {
                let known = self
                    .ui
                    .widgets
                    .get(w_idx)
                    .and_then(|entry| group_of(entry)?.service(&service));
                self.use_local(w_idx, known);
                let _ = self.poll_accounts(hwnd);
            }
            AccountHit::Cancel(service) => {
                self.send_account(w_idx, Some(&service), ManagerAccountAction::Cancel);
            }
            AccountHit::Reopen(service) => {
                self.send_account(w_idx, Some(&service), ManagerAccountAction::Reopen);
                let _ = self.poll_accounts(hwnd);
            }
            AccountHit::CopyCode(service) => {
                self.send_account(w_idx, Some(&service), ManagerAccountAction::CopyCode);
            }
            AccountHit::FeedField => self.open_feed_field(hwnd),
            AccountHit::FeedAdd => self.submit_step_field(hwnd),
            AccountHit::FeedDismiss => self.close_account_step(hwnd),
            AccountHit::Confirm(accept) => self.close_account_confirm(hwnd, accept),
        }
    }

    /// 帳號選單選定項目。
    pub(super) fn account_menu_picked(
        &mut self,
        hwnd: HWND,
        w_idx: usize,
        target: &AccountMenu,
        id: &str,
    ) {
        let Some(entry) = self.ui.widgets.get(w_idx).cloned() else {
            return;
        };
        let Some(group) = group_of(&entry) else {
            return;
        };
        match (target, id) {
            (AccountMenu::Add, FEED_ITEM) => self.open_feed_step(hwnd, w_idx),
            (AccountMenu::Add, picked) => match picked.strip_prefix(LOCAL_ITEM) {
                Some(id) => self.use_local(w_idx, group.service(id)),
                None => self.sign_in(w_idx, group.service(picked), AccountHit::Add),
            },
            (AccountMenu::Row(AccountRow::Service(service)), ITEM_USE_LOCAL) => {
                self.use_local(w_idx, group.service(service));
            }
            (AccountMenu::Row(AccountRow::Service(service)), ITEM_USE_BROWSER) => {
                self.send_account(w_idx, Some(service), ManagerAccountAction::UseBrowser);
            }
            (AccountMenu::Row(row), ITEM_SYNC) => {
                let service = match row {
                    AccountRow::Service(id) => Some(id.as_str()),
                    AccountRow::Feed(_) => None,
                };
                self.send_account(w_idx, service, ManagerAccountAction::Sync);
            }
            (AccountMenu::Row(AccountRow::Service(service)), ITEM_SIGN_IN) => {
                let origin = AccountHit::More(AccountRow::Service(service.clone()));
                self.sign_in(w_idx, group.service(service), origin);
            }
            (AccountMenu::Row(AccountRow::Service(service)), ITEM_ABOUT) => {
                let origin = AccountHit::More(AccountRow::Service(service.clone()));
                self.ui.accounts.confirm = group
                    .service(service)
                    .and_then(|s| build_notice(&entry, s, true, origin));
            }
            (AccountMenu::Row(AccountRow::Service(service)), ITEM_SHOW) => {
                if let Some(key) = group.service(service).and_then(|s| s.show_key) {
                    self.set_account_config(w_idx, key, (!is_on(&entry, key)).to_string());
                    self.emit_live_change();
                }
            }
            (AccountMenu::Row(row), ITEM_SIGN_OUT) => {
                self.ui.accounts.confirm =
                    build_confirm(&self.ui.accounts.view, &entry, group, row);
            }
            _ => {}
        }
        let _ = self.poll_accounts(hwnd);
        self.after_input(hwnd);
    }

    /// 開始登入：有風險的服務先顯示說明，其他的直接開啟瀏覽器。
    fn sign_in(
        &mut self,
        w_idx: usize,
        service: Option<&'static AccountService>,
        origin: AccountHit,
    ) {
        let Some((entry, service)) = self.ui.widgets.get(w_idx).zip(service) else {
            return;
        };
        if let Some(notice) = build_notice(entry, service, false, origin) {
            self.ui.accounts.confirm = Some(notice);
        } else {
            self.start_sign_in(w_idx, service, false);
        }
    }

    fn start_sign_in(&mut self, w_idx: usize, service: &AccountService, notice_accepted: bool) {
        self.show_and_send(
            w_idx,
            service,
            ManagerAccountAction::SignIn { notice_accepted },
        );
    }

    /// 從官方程式讀取：沒有登入，也就沒有登入前的說明。
    fn use_local(&mut self, w_idx: usize, service: Option<&AccountService>) {
        if let Some(service) = service {
            self.show_and_send(w_idx, service, ManagerAccountAction::UseLocal);
        }
    }

    fn show_and_send(
        &mut self,
        w_idx: usize,
        service: &AccountService,
        action: ManagerAccountAction,
    ) {
        // 剛新增的帳號一定要看得到：之前隱藏過的服務重新顯示在卡片上
        if let Some(key) = service.show_key {
            let hidden = self
                .ui
                .widgets
                .get(w_idx)
                .is_some_and(|entry| !is_on(entry, key));
            if hidden {
                self.set_account_config(w_idx, key, "true".to_string());
            }
        }
        if !self.ui.config_dirty_widgets.is_empty() {
            self.emit_live_change();
        }
        self.send_account(w_idx, Some(service.id), action);
    }

    fn open_feed_step(&mut self, hwnd: HWND, w_idx: usize) {
        let Some(entry) = self.ui.widgets.get(w_idx) else {
            return;
        };
        let step = new_feed_step(entry);
        self.cancel_inline_edit(hwnd);
        self.ui.accounts.step = Some(step);
        self.open_feed_field(hwnd);
    }

    /// Esc：先關閉確認工作表，再收起輸入步驟；都沒有開啟時回傳 `false`。
    pub(super) fn escape_accounts(&mut self, hwnd: HWND) -> bool {
        if self.ui.accounts.sheet_open() {
            self.close_account_confirm(hwnd, false);
        } else if self.ui.accounts.step.is_some() {
            self.close_account_step(hwnd);
        } else {
            return false;
        }
        true
    }

    /// 收起輸入步驟（已填但沒有送出的內容不保留），焦點回到「新增帳號」。
    pub(super) fn close_account_step(&mut self, hwnd: HWND) {
        let w_idx = self.step_widget();
        self.ui.accounts.step = None;
        if self.ui.inline_edit.as_ref().is_some_and(is_step_edit) {
            self.cancel_inline_edit(hwnd);
        }
        if let Some(w_idx) = w_idx {
            let key = a11y::hit_key(&HitId::Account(w_idx, AccountHit::Add));
            self.ui.focus.set(Some(key));
        }
    }

    fn step_widget(&self) -> Option<usize> {
        let step = self.ui.accounts.step.as_ref()?;
        self.ui
            .widgets
            .iter()
            .position(|w| w.instance_key == step.instance_key)
    }

    /// 在訂閱網址欄顯示原生輸入欄。
    fn open_feed_field(&mut self, hwnd: HWND) {
        self.stash_step_draft();
        let Some(w_idx) = self.step_widget() else {
            return;
        };
        let Some(draft) = self.ui.accounts.step.as_ref().map(|s| s.url.clone()) else {
            return;
        };
        self.begin_inline_edit(hwnd, feed_edit(w_idx, draft), FEED_LABEL, "");
    }

    /// 把輸入中的內容收回步驟（換欄位、繼續與失去輸入欄之前）。
    pub(super) fn stash_step_draft(&mut self) {
        let Some(edit) = self.ui.inline_edit.as_ref().filter(|e| is_step_edit(e)) else {
            return;
        };
        let text = self
            .inline_field
            .as_ref()
            .map_or_else(|| edit.draft.clone(), inline_field::InlineTextField::text);
        if let Some(step) = self.ui.accounts.step.as_mut() {
            step.url = text.trim().to_string();
        }
    }

    /// 在輸入欄按 Tab：移到旁邊的按鈕或前一個控制項。
    pub(super) fn tab_step_field(&mut self, hwnd: HWND, backward: bool) {
        self.stash_step_draft();
        search_field::focus_window(hwnd);
        let Some(w_idx) = self.step_widget() else {
            return;
        };
        let key = |hit: AccountHit| a11y::hit_key(&HitId::Account(w_idx, hit));
        if backward {
            self.ui.focus.set(Some(key(AccountHit::FeedField)));
            self.handle_nav_key(hwnd, super::NavKey::Tab { shift: true }, false);
        } else {
            self.move_focus(hwnd, Some(key(AccountHit::FeedDismiss)));
        }
    }

    /// 「加入」或在輸入欄按 Enter：檢查網址、保存並同步。
    pub(super) fn submit_step_field(&mut self, hwnd: HWND) {
        self.stash_step_draft();
        let Some(w_idx) = self.step_widget() else {
            return;
        };
        let Some(entry) = self.ui.widgets.get(w_idx) else {
            return;
        };
        let Some((group, key)) = group_of(entry).and_then(|g| g.feeds_key.map(|k| (g, k))) else {
            return;
        };
        let raw = feeds_raw(group, entry).to_string();
        let Some(step) = self.ui.accounts.step.as_mut() else {
            return;
        };
        match ics_sources::add(&raw, &step.url) {
            Ok(value) => {
                self.set_account_config(w_idx, key, value);
                self.close_account_step(hwnd);
                self.emit_live_change();
                self.send_account(w_idx, None, ManagerAccountAction::Sync);
                let _ = self.poll_accounts(hwnd);
            }
            Err(message) => {
                step.message = Some(message);
                self.open_feed_field(hwnd);
            }
        }
    }

    /// 關閉確認工作表；`accept` 時執行登出、移除或開始登入。
    pub(super) fn close_account_confirm(&mut self, hwnd: HWND, accept: bool) {
        let Some(confirm) = self.ui.accounts.confirm.take() else {
            return;
        };
        if let ConfirmKind::Home(ask) = confirm.kind {
            self.home_answered(hwnd, &confirm.instance_key, ask, accept);
            return;
        }
        let w_idx = self
            .ui
            .widgets
            .iter()
            .position(|w| w.instance_key == confirm.instance_key);
        let accept = accept && confirm.button.is_some();
        if confirm.kind == ConfirmKind::Uninstall {
            // 取消時焦點回到原來的按鈕；執行後由捲動與換頁決定
            if let Some(w_idx) = w_idx {
                if accept {
                    self.uninstall_widget(w_idx);
                    self.emit_live_change();
                } else {
                    let key = a11y::hit_key(&HitId::WidgetUninstall(w_idx));
                    self.ui.focus.set(Some(key));
                }
            }
            return;
        }
        // 焦點回到原來的控制項；執行後那一列會消失，改到「新增帳號」
        if let Some(w_idx) = w_idx {
            let hit = if accept {
                AccountHit::Add
            } else {
                confirm.origin.clone()
            };
            let key = a11y::hit_key(&HitId::Account(w_idx, hit));
            self.ui.focus.set(Some(key));
        }
        let Some(w_idx) = w_idx.filter(|_| accept) else {
            return;
        };
        match &confirm.kind {
            ConfirmKind::About(_) | ConfirmKind::Home(_) | ConfirmKind::Uninstall => {}
            ConfirmKind::SignIn(id) => {
                let service = self
                    .ui
                    .widgets
                    .get(w_idx)
                    .and_then(|entry| group_of(entry)?.service(id));
                if let Some(service) = service {
                    self.start_sign_in(w_idx, service, true);
                }
            }
            ConfirmKind::Remove(AccountRow::Service(id)) => {
                self.send_account(w_idx, Some(id), ManagerAccountAction::SignOut);
                self.clear_saved_login(id);
            }
            ConfirmKind::Remove(AccountRow::Feed(index)) => {
                let updated = self.ui.widgets.get(w_idx).and_then(|entry| {
                    let group = group_of(entry)?;
                    let key = group.feeds_key?;
                    Some((key, ics_sources::remove(feeds_raw(group, entry), *index)))
                });
                if let Some((key, value)) = updated {
                    self.set_account_config(w_idx, key, value);
                    self.emit_live_change();
                    self.send_account(w_idx, None, ManagerAccountAction::Sync);
                }
            }
        }
        let _ = self.poll_accounts(hwnd);
    }
}

impl WindowRuntime<'_, '_> {
    /// 中斷連結時一併清空這個套件存在設定裡的帳號與密碼（設定頁已經沒有地方可以清除）。
    fn clear_saved_login(&mut self, service: &str) {
        let mut cleared = Vec::new();
        for (w_idx, entry) in self.ui.widgets.iter().enumerate() {
            let keys = account_services::group_for(&entry.manifest)
                .and_then(|g| g.service(service))
                .map_or(&[][..], |s| s.clear_keys);
            let filled = |key: &&&str| {
                entry
                    .config_values
                    .get(**key)
                    .is_some_and(|v| !v.is_empty())
            };
            cleared.extend(keys.iter().filter(filled).map(|key| (w_idx, *key)));
        }
        if cleared.is_empty() {
            return;
        }
        for (w_idx, key) in cleared {
            self.set_account_config(w_idx, key, String::new());
        }
        self.emit_live_change();
    }
}

fn new_feed_step(entry: &ManagerWidgetEntry) -> FeedStep {
    FeedStep {
        instance_key: entry.instance_key.clone(),
        url: String::new(),
        message: None,
    }
}

/// 訂閱網址的列內編輯（網址是秘密：一律遮罩）。
fn feed_edit(w_idx: usize, draft: String) -> InlineEditState {
    InlineEditState {
        w_idx,
        key: STEP_EDIT_KEY.to_string(),
        sensitive: true,
        revealed: false,
        draft,
        field_rect: None,
        scene: None,
    }
}

// ── 繪製 ─────────────────────────────────────────────────────────────────────

/// 圖示大小與名稱起點。
const ICON: f32 = 16.0;
/// 「⋯」按鈕的寬度。
const MORE_W: f32 = 30.0;
/// 輸入步驟：一個欄位的高度、輸入框高度、標題欄寬度。
const FIELD_H: f32 = 38.0;
const FIELD_BOX_H: f32 = 30.0;
const FIELD_LABEL_W: f32 = 96.0;

/// 「帳號」群組：標題、已連結的帳號、輸入步驟與「新增帳號」。回傳下一個群組的起點。
///
/// # Safety
/// 呼叫端確保位於有效 Direct2D `BeginDraw`/`EndDraw` 期間。
pub(super) unsafe fn paint_accounts(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    entry: &ManagerWidgetEntry,
    group: &AccountGroup,
    y: f32,
) -> Result<f32, RenderError> {
    let models = rows(&ui.accounts.view, group, entry);
    let step = step_of(ui, entry).cloned();
    let can_add = !add_entries(&ui.accounts.view, group, entry).is_empty();
    let sign_in = group
        .services
        .iter()
        .any(|s| ui.accounts.view.offers_sign_in(entry, s.id));
    let notice = visible_notice(ui, group.package).map(str::to_string);
    // 這個版本沒有可以登入的服務，也沒有連結過：不留下一個什麼都不能做的區塊
    if models.is_empty() && !can_add && !sign_in && notice.is_none() {
        return Ok(y);
    }
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let mut y = page.group_header("帳號", y)?;
        let foot = FootLayout::new(
            page,
            match (models.is_empty(), sign_in) {
                (false, _) => "",
                (true, true) => "請登入帳號",
                (true, false) => "未連結行事曆",
            },
            can_add,
            notice,
        );
        let foot_h = step
            .as_ref()
            .map_or_else(|| foot.height(), |s| step_height(page, s));
        let rows_h: f32 = models.iter().map(|m| m.height(page)).sum();
        page.card(y, rows_h + foot_h)?;
        for (i, model) in models.iter().enumerate() {
            paint_row(page, ui, w_idx, group, model, y)?;
            y += model.height(page);
            if i + 1 < models.len() || foot_h > 0.0 {
                page.divider(y)?;
            }
        }
        match step {
            Some(step) => paint_step(page, ui, w_idx, &step, y)?,
            None => foot.paint(page, ui, w_idx, y)?,
        }
        Ok(y + foot_h + GROUP_GAP)
    }
}

fn to_focus(r: D2D_RECT_F) -> FocusRect {
    FocusRect::new(r.left, r.top, r.right, r.bottom)
}

#[allow(clippy::too_many_lines)] // 依序畫一列的各個部分
unsafe fn paint_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    group: &AccountGroup,
    model: &RowModel,
    y: f32,
) -> Result<(), RenderError> {
    let colors = page.colors;
    // 等待瀏覽器的列：名稱與狀態在上面，說明與按鈕在下面
    let row_h = if model.wait.is_some() {
        ROW_H
    } else {
        model.height(page)
    };
    let mid = y + row_h * 0.5;
    let left = page.x0 + CARD_PAD;
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let icon_rect = D2D_RECT_F {
            left,
            top: mid - ICON * 0.5,
            right: left + ICON,
            bottom: mid + ICON * 0.5,
        };
        let surface = IconSurface {
            high_contrast: colors.high_contrast,
            light_surface: matches!(ui.theme, ThemeMode::Light),
        };
        let _ = draw_vector_icon_on(
            page.ctx,
            page.gpu,
            page.stroke,
            model.icon,
            icon_rect,
            colors.text_secondary,
            surface,
        );
        // 右側：「⋯」或「取消」
        let mut right = page.x1 - CARD_PAD;
        let service = match &model.row {
            AccountRow::Service(id) => Some(id.clone()),
            AccountRow::Feed(_) => None,
        };
        if has_menu(model, &ui.accounts.view, group.package) {
            let rect = D2D_RECT_F {
                left: right - MORE_W + 6.0,
                top: mid - CONTROL_H * 0.5,
                right: right + 6.0,
                bottom: mid + CONTROL_H * 0.5,
            };
            let id = HitId::Account(w_idx, AccountHit::More(model.row.clone()));
            let open = ui.menu.as_ref().is_some_and(|m| m.anchor == id);
            if open || ui.hovered.as_ref() == Some(&id) {
                let rr = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: dropdown::BUTTON_RADIUS,
                    radiusY: dropdown::BUTTON_RADIUS,
                };
                page.ctx
                    .FillRoundedRectangle(&raw const rr, &solid(page.ctx, colors.control_hover)?);
                if colors.high_contrast {
                    stroke_inset_rounded(
                        page.ctx,
                        rect,
                        dropdown::BUTTON_RADIUS,
                        colors.control_border,
                        1.0,
                    )?;
                }
            }
            let cx = f32::midpoint(rect.left, rect.right);
            let _ = draw_vector_icon_on(
                page.ctx,
                page.gpu,
                page.stroke,
                "more",
                D2D_RECT_F {
                    left: cx - 8.0,
                    top: mid - 8.0,
                    right: cx + 8.0,
                    bottom: mid + 8.0,
                },
                colors.text_primary,
                surface,
            );
            ui.hits.push(HitZone { id, rect });
            right = rect.left - 6.0;
            // 登入過期，或服務不給用量：唯一有用的動作直接放在列上；另一個登入進行中時先不顯示
            let action = service
                .filter(|_| !ui.accounts.view.is_signing_in(group.package))
                .and_then(|service| match &model.offer {
                    _ if model.can_sign_in => {
                        Some((AccountHit::SignIn(service), SIGN_IN_AGAIN.to_string()))
                    }
                    Some(program) => {
                        Some((AccountHit::UseLocal(service), format!("改用 {program}")))
                    }
                    None => None,
                });
            if let Some((hit, label)) = action {
                let id = HitId::Account(w_idx, hit);
                let hovered = ui.hovered.as_ref() == Some(&id);
                let rect =
                    page.button_right(right, y, row_h, &label, ButtonKind::Normal, hovered)?;
                ui.hits.push(HitZone { id, rect });
                right = rect.left - 10.0;
            }
        } else if model.wait.is_some() {
            if let Some(service) = service {
                paint_wait(page, ui, w_idx, model, &service, y + ROW_H)?;
            }
        } else if let Some(service) =
            service.filter(|_| model.state == ManagerAccountState::WaitingBrowser)
        {
            let copy = model
                .code
                .as_ref()
                .map(|_| (AccountHit::CopyCode(service.clone()), "複製"));
            for (hit, label) in std::iter::once((AccountHit::Cancel(service), "取消")).chain(copy)
            {
                let id = HitId::Account(w_idx, hit);
                let hovered = ui.hovered.as_ref() == Some(&id);
                let rect =
                    page.button_right(right, y, row_h, label, ButtonKind::Normal, hovered)?;
                ui.hits.push(HitZone { id, rect });
                right = rect.left - 8.0;
            }
            right -= 2.0;
        }
        // 狀態：小圓點加文字（顏色只是輔助）
        let text = model.status_text();
        let text = text.as_str();
        let text_w = measure_ui_text(page.dwrite(), text, 12.0, 400).ceil() + 1.0;
        let text_left = right - text_w;
        // 有第二行時名稱往上移，兩行一起置中
        let name_mid = if model.detail.is_some() {
            mid - 8.5
        } else {
            mid
        };
        // 服務的第二行是一句說明，要用整列的寬度：狀態與名稱同一行
        let wide = model.detail.is_some() && matches!(model.row, AccountRow::Service(_));
        let name_left = left + ICON + 10.0;
        // 視窗很窄、名稱會被截斷時：狀態改寫在第二行，說明省略（列上的按鈕說的是同一件事）
        let stacked = wide
            && model.offer.is_some()
            && name_left + measure_ui_text(page.dwrite(), &model.name, 13.0, 500).ceil()
                > text_left - 24.0;
        let (text_left, status_mid) = match (stacked, wide) {
            (true, _) => (name_left + 13.0, mid + 9.0),
            (false, true) => (text_left, name_mid),
            (false, false) => (text_left, mid),
        };
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            text,
            12.0,
            400,
            D2D_RECT_F {
                left: text_left,
                top: status_mid - 9.0,
                right,
                bottom: status_mid + 9.0,
            },
            colors.text_secondary,
            0,
        )?;
        let dot = D2D1_ELLIPSE {
            point: Vector2 {
                X: text_left - 10.0,
                Y: status_mid,
            },
            radiusX: 3.5,
            radiusY: 3.5,
        };
        page.ctx.FillEllipse(
            &raw const dot,
            &solid(page.ctx, state_color(model.state, colors))?,
        );
        let name = D2D_RECT_F {
            left: name_left,
            top: name_mid - 9.0,
            right: if stacked { right } else { text_left - 24.0 },
            bottom: name_mid + 9.0,
        };
        if let Some(detail) = model.detail.as_ref().filter(|_| !stacked) {
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                detail,
                11.0,
                400,
                D2D_RECT_F {
                    top: mid + 1.0,
                    bottom: mid + 17.0,
                    right: if wide { right } else { name.right },
                    ..name
                },
                colors.text_secondary,
                0,
            )?;
        }
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &model.name,
            13.0,
            500,
            name,
            colors.text_primary,
            0,
        )?;
        ui.info_zones.push(a11y::InfoZone {
            key: format!("w{w_idx}:account:{}", row_key(&model.row)),
            name: format!("{}，{text}", model.spoken_name()),
            help: String::new(),
            rect: FocusRect::new(left, y + 4.0, right, y + row_h - 4.0),
            live: true,
        });
    }
    Ok(())
}

/// 「重新開啟登入頁」。
const REOPEN_LABEL: &str = "重新開啟登入頁";

/// 等待瀏覽器的列下半部：左邊說明、右邊按鈕。
struct WaitLayout {
    text_left: f32,
    text_right: f32,
    height: f32,
}

/// 等待列的按鈕，由右到左。
fn wait_buttons(model: &RowModel, service: &str) -> Vec<(AccountHit, &'static str)> {
    let id = || service.to_string();
    let mut out = vec![
        (AccountHit::Cancel(id()), "取消"),
        (AccountHit::Reopen(id()), REOPEN_LABEL),
    ];
    if model.code.is_some() {
        out.push((AccountHit::CopyCode(id()), "複製"));
    }
    out
}

impl WaitLayout {
    fn new(page: &PageCtx<'_>, model: &RowModel) -> Self {
        let right = page.x1 - CARD_PAD;
        let buttons: f32 = wait_buttons(model, "")
            .iter()
            .map(|(_, label)| button_width(page.dwrite(), label) + 8.0)
            .sum();
        let text_left = page.x0 + CARD_PAD + ICON + 10.0;
        let text_right = right - buttons - 8.0;
        let width = (text_right - text_left).max(80.0);
        // 以最長的說明決定高度，換成別的說明時不會變
        let lines = ManagerSignInWait::ALL
            .iter()
            .map(|wait| measure_paragraph_lines(page.dwrite(), wait.hint(), 12.0, width))
            .max()
            .unwrap_or(1);
        #[allow(clippy::cast_precision_loss)]
        let text_h = lines as f32 * CAPTION_LINE_H;
        Self {
            text_left,
            text_right,
            height: text_h.max(CONTROL_H) + 10.0,
        }
    }
}

unsafe fn paint_wait(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    model: &RowModel,
    service: &str,
    y: f32,
) -> Result<(), RenderError> {
    let Some(wait) = model.wait else {
        return Ok(());
    };
    let layout = WaitLayout::new(page, model);
    let rect = D2D_RECT_F {
        left: layout.text_left,
        top: y,
        right: layout.text_right,
        bottom: y + layout.height,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        draw_ui_paragraph_top(
            page.ctx,
            page.dwrite(),
            wait.hint(),
            12.0,
            rect,
            if wait == ManagerSignInWait::Fresh {
                page.colors.text_secondary
            } else {
                page.colors.text_primary
            },
        )?;
        let mut right = page.x1 - CARD_PAD;
        for (hit, label) in wait_buttons(model, service) {
            let id = HitId::Account(w_idx, hit);
            let hovered = ui.hovered.as_ref() == Some(&id);
            let rect =
                page.button_right(right, y, CONTROL_H, label, ButtonKind::Normal, hovered)?;
            ui.hits.push(HitZone { id, rect });
            right = rect.left - 8.0;
        }
    }
    ui.info_zones.push(a11y::InfoZone {
        key: format!("w{w_idx}:account:{service}:wait"),
        name: wait.hint().to_string(),
        help: String::new(),
        rect: to_focus(rect),
        live: true,
    });
    Ok(())
}

fn row_key(row: &AccountRow) -> String {
    match row {
        AccountRow::Service(id) => id.clone(),
        AccountRow::Feed(i) => format!("feed{i}"),
    }
}

/// 清單最下面的一列：沒有帳號時的提示、登入結果與「新增帳號」按鈕。
struct FootLayout {
    title: &'static str,
    notice: Option<String>,
    button_w: f32,
    lines: u32,
    text_right: f32,
}

/// 「新增帳號」按鈕的文字。
const ADD_LABEL: &str = "＋ 新增帳號";

impl FootLayout {
    fn new(page: &PageCtx<'_>, title: &'static str, can_add: bool, notice: Option<String>) -> Self {
        let right = page.x1 - CARD_PAD;
        let button_w = if can_add {
            dropdown::dropdown_button_width(page.dwrite(), ADD_LABEL, right - page.x0 - CARD_PAD)
        } else {
            0.0
        };
        let text_right = right - if can_add { button_w + 16.0 } else { 0.0 };
        let width = (text_right - page.x0 - CARD_PAD).max(80.0);
        let lines = notice.as_deref().map_or(0, |text| {
            measure_paragraph_lines(page.dwrite(), text, 12.0, width)
        });
        Self {
            title,
            notice,
            button_w,
            lines,
            text_right,
        }
    }

    fn text_height(&self) -> f32 {
        let title = if self.title.is_empty() { 0.0 } else { 19.0 };
        #[allow(clippy::cast_precision_loss)]
        let notice = self.lines as f32 * CAPTION_LINE_H;
        title + notice
    }

    fn height(&self) -> f32 {
        if self.button_w <= 0.0 && self.title.is_empty() && self.notice.is_none() {
            return 0.0;
        }
        (self.text_height() + 16.0).max(ROW_H)
    }

    unsafe fn paint(
        &self,
        page: &PageCtx<'_>,
        ui: &mut ManagerUiState,
        w_idx: usize,
        y: f32,
    ) -> Result<(), RenderError> {
        let h = self.height();
        let left = page.x0 + CARD_PAD;
        let mut text_y = y + (h - self.text_height()) * 0.5;
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            if !self.title.is_empty() {
                let rect = D2D_RECT_F {
                    left,
                    top: text_y,
                    right: self.text_right,
                    bottom: text_y + 19.0,
                };
                draw_ui_text(
                    page.ctx,
                    page.dwrite(),
                    self.title,
                    13.0,
                    400,
                    rect,
                    page.colors.text_secondary,
                    0,
                )?;
                ui.info_zones.push(a11y::InfoZone {
                    key: format!("w{w_idx}:account:none"),
                    name: self.title.to_string(),
                    help: String::new(),
                    rect: to_focus(rect),
                    live: false,
                });
                text_y += 19.0;
            }
            if let Some(notice) = &self.notice {
                let rect = D2D_RECT_F {
                    left,
                    top: text_y,
                    right: self.text_right,
                    bottom: y + h,
                };
                draw_ui_paragraph_top(
                    page.ctx,
                    page.dwrite(),
                    notice,
                    12.0,
                    rect,
                    page.colors.text_primary,
                )?;
                ui.info_zones.push(a11y::InfoZone {
                    key: format!("w{w_idx}:account:notice"),
                    name: notice.clone(),
                    help: String::new(),
                    rect: to_focus(rect),
                    live: true,
                });
            }
            if self.button_w > 0.0 {
                let right = page.x1 - CARD_PAD;
                let top = y + (h - CONTROL_H) * 0.5;
                let rect = D2D_RECT_F {
                    left: right - self.button_w,
                    top,
                    right,
                    bottom: top + CONTROL_H,
                };
                let id = HitId::Account(w_idx, AccountHit::Add);
                let active = ui.hovered.as_ref() == Some(&id)
                    || ui.menu.as_ref().is_some_and(|m| m.anchor == id);
                dropdown::draw_dropdown_button(
                    page.ctx,
                    page.dwrite(),
                    page.stroke,
                    to_focus(rect),
                    ADD_LABEL,
                    active,
                    page.colors,
                )?;
                ui.hits.push(HitZone { id, rect });
            }
        }
        Ok(())
    }
}

/// 新增訂閱網址各段的高度：`(說明行數, 訊息行數)`。
fn step_lines(page: &PageCtx<'_>, step: &FeedStep) -> (u32, u32) {
    let width = page.x1 - page.x0 - 2.0 * CARD_PAD;
    let lines = |text: &str| measure_paragraph_lines(page.dwrite(), text, 12.0, width);
    (lines(FEED_HELP), step.message.map_or(0, lines))
}

#[allow(clippy::cast_precision_loss)]
fn step_height(page: &PageCtx<'_>, step: &FeedStep) -> f32 {
    let (help, message) = step_lines(page, step);
    10.0 + 19.0
        + help as f32 * CAPTION_LINE_H
        + 8.0
        + FIELD_H
        + message as f32 * CAPTION_LINE_H
        + 42.0
}

#[allow(clippy::cast_precision_loss)]
unsafe fn paint_step(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    step: &FeedStep,
    y: f32,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let (left, right) = (page.x0 + CARD_PAD, page.x1 - CARD_PAD);
    let (help_lines, message_lines) = step_lines(page, step);
    let block = |top: f32, h: f32| D2D_RECT_F {
        left,
        top,
        right,
        bottom: top + h,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let mut y = y + 10.0;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            FEED_TITLE,
            13.0,
            500,
            block(y, 18.0),
            colors.text_primary,
            0,
        )?;
        let title_top = y;
        y += 19.0;
        let help_h = help_lines as f32 * CAPTION_LINE_H;
        draw_ui_paragraph_top(
            page.ctx,
            page.dwrite(),
            FEED_HELP,
            12.0,
            block(y, help_h + 2.0),
            colors.text_secondary,
        )?;
        y += help_h + 8.0;
        ui.info_zones.push(a11y::InfoZone {
            key: format!("w{w_idx}:account:step"),
            name: FEED_TITLE.to_string(),
            help: FEED_HELP.to_string(),
            rect: FocusRect::new(left, title_top, right, y - 8.0),
            live: false,
        });
        paint_feed_field(page, ui, w_idx, &step.url, y)?;
        y += FIELD_H;
        if let Some(message) = step.message {
            let rect = block(y, message_lines as f32 * CAPTION_LINE_H + 2.0);
            draw_ui_paragraph_top(
                page.ctx,
                page.dwrite(),
                message,
                12.0,
                rect,
                colors.danger_text,
            )?;
            y += message_lines as f32 * CAPTION_LINE_H;
            ui.info_zones.push(a11y::InfoZone {
                key: format!("w{w_idx}:account:step-message"),
                name: message.to_string(),
                help: String::new(),
                rect: to_focus(rect),
                live: true,
            });
        }
        let mut edge = right;
        for (hit, label, kind) in [
            (AccountHit::FeedAdd, "加入", ButtonKind::Primary),
            (AccountHit::FeedDismiss, "取消", ButtonKind::Normal),
        ] {
            let id = HitId::Account(w_idx, hit);
            let hovered = ui.hovered.as_ref() == Some(&id);
            let rect = page.button_right(edge, y, 38.0, label, kind, hovered)?;
            ui.hits.push(HitZone { id, rect });
            edge = rect.left - 8.0;
        }
    }
    Ok(())
}

unsafe fn paint_feed_field(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    url: &str,
    y: f32,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let left = page.x0 + CARD_PAD;
    let rect = D2D_RECT_F {
        left: left + FIELD_LABEL_W,
        top: y + 4.0,
        right: page.x1 - CARD_PAD,
        bottom: y + 4.0 + FIELD_BOX_H,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            FEED_LABEL,
            13.0,
            400,
            D2D_RECT_F {
                left,
                right: rect.left - 8.0,
                ..rect
            },
            colors.text_primary,
            0,
        )?;
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: 7.0,
            radiusY: 7.0,
        };
        let fill = gallery_paint::search_fill(colors);
        page.ctx
            .FillRoundedRectangle(&raw const rr, &solid(page.ctx, fill)?);
        let edit = ui.inline_edit.as_mut().filter(|e| is_step_edit(e));
        let (stroke, width) = if edit.is_some() {
            (colors.accent_ui, 1.5)
        } else {
            (colors.control_border, 1.0)
        };
        stroke_inset_rounded(page.ctx, rect, 7.0, stroke, width)?;
        let value = match edit {
            Some(edit) => {
                edit.field_rect = Some(to_focus(rect));
                edit.draft.clone()
            }
            None => url.to_string(),
        };
        // 原生輸入欄顯示中的那一格由它自己畫
        let native = ui.inline_visible && ui.inline_hwnd != 0;
        if !native && !value.is_empty() {
            let shown = "•".repeat(value.chars().count().clamp(8, 20));
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                &shown,
                13.0,
                400,
                D2D_RECT_F {
                    left: rect.left + inline_field::INLINE_TEXT_INSET_X,
                    right: rect.right - inline_field::INLINE_TEXT_INSET_X,
                    ..rect
                },
                colors.text_primary,
                0,
            )?;
        }
        ui.hits.push(HitZone {
            id: HitId::Account(w_idx, AccountHit::FeedField),
            rect,
        });
    }
    Ok(())
}

/// 確認工作表的寬度。
const CONFIRM_W: f32 = 400.0;
/// 條列說明的文字縮排與兩點之間的距離。
const BULLET_INDENT: f32 = 15.0;
const BULLET_GAP: f32 = 8.0;

/// 登出、移除與登入前說明的確認工作表：「取消」是預設按鈕，底下的設定頁不會誤觸。
///
/// # Safety
/// 呼叫端確保位於有效 Direct2D `BeginDraw`/`EndDraw` 期間。
#[allow(clippy::cast_precision_loss, clippy::too_many_lines)] // 依序畫標題、內文與按鈕
pub(super) unsafe fn paint_confirm_sheet(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    colors: &ManagerColors,
    ui: &mut ManagerUiState,
) -> Result<(), RenderError> {
    let Some(confirm) = ui.accounts.confirm.clone() else {
        return Ok(());
    };
    let (win_w, win_h) = (ui.window_width_dip, ui.window_height_dip);
    let width = CONFIRM_W.min(win_w - 32.0);
    let text_w = width - 2.0 * SHEET_PAD;
    let title_h = 22.0
        * super::measure_wrapped_lines(dwrite, &confirm.title, 15.0, 600, text_w).clamp(1, 2)
            as f32;
    // 登入說明是一行一點的條列；登出與移除是一段話
    let bullets = !confirm.kind.is_removal();
    let indent = if bullets { BULLET_INDENT } else { 0.0 };
    let gap = match confirm.kind {
        ConfirmKind::Uninstall => 8.0,
        _ if bullets => BULLET_GAP,
        _ => 0.0,
    };
    let mut body_h = -gap;
    let points: Vec<(&str, f32, f32)> = confirm
        .body
        .lines()
        .map(|text| {
            let lines = measure_paragraph_lines(dwrite, text, 13.0, text_w - indent).max(1);
            let (y, h) = (body_h + gap, 18.0 * lines as f32);
            body_h = y + h;
            (text, y, h)
        })
        .collect();
    let height = 20.0 + title_h + 6.0 + body_h + 8.0 + SHEET_FOOTER_H;
    let left = (win_w - width) * 0.5;
    let top = ((win_h - height) * 0.5).max(SHEET_MARGIN_Y);
    let geom = SheetGeom {
        left,
        right: left + width,
        top,
        bottom: top + height,
        text_l: left + SHEET_PAD,
        text_r: left + width - SHEET_PAD,
        list_view: 0.0,
        list_full: 0.0,
    };
    let corner = if ui.window_maximized {
        0.0
    } else {
        MANAGER_RADIUS_DIP
    };
    let light = matches!(ui.theme, ThemeMode::Light);
    let text = |y: f32, h: f32| D2D_RECT_F {
        left: geom.text_l,
        top: y,
        right: geom.text_r,
        bottom: y + h,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        paint_sheet_backdrop(ctx, &geom, win_w, win_h, corner, light, colors)?;
        super::draw_ui_text_in(
            ctx,
            dwrite,
            &confirm.title,
            super::TextStyle {
                size: 15.0,
                weight: 600,
                align: 0,
                wrap: true,
                top: false,
            },
            text(top + 20.0, title_h),
            colors.text_primary,
        )?;
        let body_top = top + 26.0 + title_h;
        for (point, y, h) in points {
            let mut rect = text(body_top + y, h + 4.0);
            if bullets {
                let dot = D2D1_ELLIPSE {
                    point: windows_numerics::Vector2 {
                        X: rect.left + 3.5,
                        Y: rect.top + 9.5,
                    },
                    radiusX: 2.0,
                    radiusY: 2.0,
                };
                ctx.FillEllipse(&raw const dot, &solid(ctx, colors.text_primary)?);
            }
            rect.left += indent;
            draw_ui_paragraph_top(ctx, dwrite, point, 13.0, rect, colors.text_primary)?;
        }
        ui.hits.clear();
        let w_idx = ui.active_tab.saturating_sub(MANAGER_FIRST_WIDGET_TAB);
        let btn_top = geom.bottom - SHEET_FOOTER_H + (SHEET_FOOTER_H - CONTROL_H) * 0.5;
        let mut right = geom.text_r;
        let accept_kind = if confirm.kind.is_removal() {
            ButtonKind::Destructive
        } else {
            ButtonKind::Normal
        };
        let accept = confirm.button.map(|label| (true, label, accept_kind));
        let dismiss = (false, confirm.dismiss_label(), ButtonKind::Primary);
        for (accept, label, kind) in std::iter::once(dismiss).chain(accept) {
            let w = button_width(dwrite, label).max(76.0);
            let rect = D2D_RECT_F {
                left: right - w,
                top: btn_top,
                right,
                bottom: btn_top + CONTROL_H,
            };
            let id = HitId::Account(w_idx, AccountHit::Confirm(accept));
            let hovered = ui.hovered.as_ref() == Some(&id);
            draw_mac_button(ctx, dwrite, rect, label, kind, hovered, colors)?;
            ui.hits.push(HitZone { id, rect });
            right = rect.left - 10.0;
        }
        ui.info_zones = vec![a11y::InfoZone {
            key: "account-sheet:title".to_string(),
            name: confirm.title,
            help: confirm.body,
            rect: to_focus(text(top + 20.0, title_h)),
            live: false,
        }];
    }
    Ok(())
}

// ── 無障礙 ───────────────────────────────────────────────────────────────────

/// 確認工作表的標題與說明。
pub(super) fn sheet_text(ui: &ManagerUiState) -> Option<(&str, &str)> {
    ui.accounts
        .confirm
        .as_ref()
        .map(|c| (c.title.as_str(), c.body.as_str()))
}

/// 控制項識別碼。
pub(super) fn hit_key(w_idx: usize, hit: &AccountHit) -> String {
    let part = match hit {
        AccountHit::More(row) => format!("{}:more", row_key(row)),
        AccountHit::Add => "add".to_string(),
        AccountHit::SignIn(id) => format!("{id}:signin"),
        AccountHit::Cancel(id) => format!("{id}:cancel"),
        AccountHit::Reopen(id) => format!("{id}:reopen"),
        AccountHit::UseLocal(id) => format!("{id}:use-local"),
        AccountHit::CopyCode(id) => format!("{id}:copy"),
        AccountHit::FeedField => "feed:field".to_string(),
        AccountHit::FeedAdd => "feed:add".to_string(),
        AccountHit::FeedDismiss => "feed:dismiss".to_string(),
        AccountHit::Confirm(accept) => return confirm_key(*accept).to_string(),
    };
    format!("w{w_idx}:account:{part}")
}

/// 確認工作表按鈕的識別碼。
pub(super) const fn confirm_key(accept: bool) -> &'static str {
    if accept {
        "account-sheet:confirm"
    } else {
        "account-sheet:cancel"
    }
}

/// 朗讀用的 `(名稱, 說明, 是否為開啟選單的按鈕)`。
pub(super) fn describe(
    ui: &ManagerUiState,
    w_idx: usize,
    hit: &AccountHit,
) -> Option<(String, String, bool)> {
    let entry = ui.widgets.get(w_idx);
    let button = |name: String, help: &str| Some((name, help.to_string(), false));
    match hit {
        AccountHit::More(row) => {
            let entry = entry?;
            let models = rows(&ui.accounts.view, group_of(entry)?, entry);
            let model = models.iter().find(|m| m.row == *row)?;
            Some((
                format!("{}：更多動作", model.name),
                model.status_text(),
                true,
            ))
        }
        AccountHit::Add => Some(("新增帳號".to_string(), "選擇要連結的服務".to_string(), true)),
        AccountHit::Cancel(id) => {
            let name = account_services::group_for(&entry?.manifest)?
                .service(id)?
                .name;
            button(format!("取消登入 {name}"), "")
        }
        AccountHit::Reopen(id) => {
            let name = account_services::group_for(&entry?.manifest)?
                .service(id)?
                .name;
            button(format!("{REOPEN_LABEL} {name}"), "再開啟一次瀏覽器")
        }
        AccountHit::UseLocal(id) => {
            let name = account_services::group_for(&entry?.manifest)?
                .service(id)?
                .name;
            let local = &ui.accounts.view.local;
            let program = &local.iter().find(|l| l.service == *id)?.program;
            button(
                format!("{name}：改用 {program}"),
                &format!("改從這台電腦上的 {program} 讀取用量，保留登入"),
            )
        }
        AccountHit::SignIn(id) => {
            let name = account_services::group_for(&entry?.manifest)?
                .service(id)?
                .name;
            button(format!("重新登入 {name}"), "開啟瀏覽器登入")
        }
        AccountHit::CopyCode(_) => button("複製代碼".to_string(), ""),
        AccountHit::FeedField => {
            // 內容不朗讀（網址是秘密），只說有沒有填
            let empty = ui.accounts.step.as_ref()?.url.is_empty();
            button(
                format!("{FEED_LABEL}：編輯"),
                if empty { "未填" } else { "已填" },
            )
        }
        AccountHit::FeedAdd => button("加入".to_string(), "加入這個訂閱網址"),
        AccountHit::FeedDismiss => button("取消".to_string(), "不加入，回到帳號清單"),
        AccountHit::Confirm(false) => button(
            ui.accounts.confirm.as_ref()?.dismiss_label().to_string(),
            "",
        ),
        AccountHit::Confirm(true) => {
            let confirm = ui.accounts.confirm.as_ref()?;
            let help = match confirm.kind {
                ConfirmKind::SignIn(_) => "開啟瀏覽器登入",
                _ => "",
            };
            button(confirm.button?.to_string(), help)
        }
    }
}

// ── 預覽 ─────────────────────────────────────────────────────────────────────

/// 預覽圖要示範的帳號狀態。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagerPreviewAccounts {
    /// 各帳號的狀態
    pub view: ManagerAccountsView,
    /// 開啟新增訂閱網址的步驟
    pub feed: bool,
    /// 開啟選單：`"add"`，或要開啟「⋯」的服務識別碼
    pub menu: Option<String>,
    /// 顯示登出這個服務的確認工作表
    pub confirm: Option<String>,
    /// 顯示這個服務的登入前說明
    pub notice: Option<String>,
    /// 顯示「關於這個登入」
    pub about: Option<String>,
    /// 顯示解除安裝這個小工具的確認工作表
    pub uninstall: bool,
    /// 確認工作表：會一併刪除的帳號內容
    pub uninstall_facts: UninstallFacts,
}

/// 預覽：套用帳號狀態與開啟中的步驟或工作表。
pub(super) fn apply_preview(ui: &mut ManagerUiState, preview: &ManagerPreviewAccounts, tab: usize) {
    ui.accounts.view = preview.view.clone();
    let Some(w_idx) = tab.checked_sub(MANAGER_FIRST_WIDGET_TAB) else {
        return;
    };
    if preview.uninstall {
        ui.ask_uninstall(w_idx, &preview.uninstall_facts);
    }
    let Some(entry) = ui.widgets.get(w_idx).cloned() else {
        return;
    };
    let Some(group) = group_of(&entry) else {
        return;
    };
    if preview.feed {
        ui.accounts.step = Some(new_feed_step(&entry));
        ui.inline_edit = Some(feed_edit(w_idx, String::new()));
    }
    for (id, about) in [(&preview.notice, false), (&preview.about, true)] {
        if let Some(service) = id.as_deref().and_then(|id| group.service(id)) {
            ui.accounts.confirm = build_notice(&entry, service, about, AccountHit::Add);
        }
    }
    if let Some(id) = &preview.confirm {
        ui.accounts.confirm = build_confirm(
            &ui.accounts.view,
            &entry,
            group,
            &AccountRow::Service(id.clone()),
        );
    }
}

/// 預覽：把帳號清單捲進畫面並開啟選單。
pub(super) fn open_preview_menu(ui: &mut ManagerUiState, preview: &ManagerPreviewAccounts) {
    let Some(w_idx) = ui.active_tab.checked_sub(MANAGER_FIRST_WIDGET_TAB) else {
        return;
    };
    let bottom = ui
        .hits
        .iter()
        .filter(|z| matches!(z.id, HitId::Account(..)))
        .map(|z| z.rect.bottom)
        .fold(0.0, f32::max);
    // 清單下方留出選單的空間，看得到整個開啟的樣子
    let room = if preview.menu.is_some() { 170.0 } else { 40.0 };
    let below = bottom + room - ui.window_height_dip;
    if below > 0.0 {
        let max = super::compute_max_content_scroll(ui);
        let next = (ui.content_scroll.current + below).clamp(0.0, max);
        ui.content_scroll = super::SpringVal::new(next);
    }
    let Some(id) = &preview.menu else {
        return;
    };
    let target = if id == "add" {
        AccountMenu::Add
    } else {
        AccountMenu::Row(AccountRow::Service(id.clone()))
    };
    if let Some(mut menu) = build_menu(ui, w_idx, &target) {
        menu.anim.snap();
        ui.menu = Some(menu);
        ui.sync_menu_focus();
    }
}

#[cfg(test)]
#[path = "accounts_tests.rs"]
mod tests;
