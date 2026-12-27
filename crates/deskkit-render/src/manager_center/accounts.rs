//! 設定頁的「帳號」清單：已連結的帳號各一列，「新增帳號」選單只列出還沒連結的服務。
//!
//! - 有哪些服務由 [`deskkit_common::account_services`] 決定；連結狀態由宿主以
//!   [`ManagerHostEvent::QueryAccounts`] 提供（版本號沒變時宿主不回傳內容）。這裡不接觸權杖、也不讀檔。
//! - 操作以 [`ManagerAccountCommand`] 送回宿主，由宿主執行既有的登入、同步與登出流程。
//! - 行事曆訂閱網址是秘密：畫面、朗讀與選單都只出現主機名稱，輸入時一律遮罩。
//! - 登入一律在預設瀏覽器完成，這裡沒有任何帳號或密碼的輸入欄；有風險的服務先顯示一段說明。
//!   只提供 API 金鑰的服務以 [`super::key_sheet`] 貼上金鑰。
//! - 登出與移除用視窗內的工作表確認一次（與匯入版面相同的做法）。

#![allow(unsafe_code)] // Direct2D 繪圖邊界

use deskkit_common::account_services::{self, AccountGroup, AccountService, DeviceCode};
use deskkit_common::widget_data::UninstallFacts;
use deskkit_common::{
    ColorRgba, SecretText, ThemeMode, WidgetConfigField, WidgetManifest, ics_sources,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_ELLIPSE, D2D1_ROUNDED_RECT, ID2D1DeviceContext};
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
use windows_numerics::Vector2;

use super::key_sheet::{KeySheet, ManagerPreviewKey, is_key_edit};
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

/// 從官方程式讀取時，要使用者做的一件事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerLocalNeed {
    /// 程式還沒登入：可以開啟終端機執行它的官方登入
    SignIn,
    /// 已經開啟終端機，等使用者登入完回來
    Return,
    /// 找不到程式：可以選擇它的位置
    Locate,
}

/// 一個服務的狀態。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
    /// 從官方程式讀取時要使用者做的事
    pub need: Option<ManagerLocalNeed>,
    /// 官方程式讀取到第幾步 `(目前, 全部)`
    pub step: Option<(u8, u8)>,
    /// 瀏覽器登入連續好幾次讀不到用量
    pub failing: bool,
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

/// 檢查一把 API 金鑰的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerKeyState {
    /// 正在向服務讀取一次用量
    Checking,
    /// 可以使用，已經保存
    Added,
    /// 沒有保存的原因
    Refused(String),
}

/// 最近一次檢查 API 金鑰。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerKeyCheck {
    /// 識別碼（新的檢查一定比較大）
    pub id: u64,
    /// 服務識別碼
    pub service: String,
    /// 結果
    pub state: ManagerKeyState,
}

/// 「用 Claude Code 的狀態列更新用量」目前的狀態。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ManagerStatusLineState {
    /// 沒有開啟
    #[default]
    Off,
    /// 使用中
    On,
    /// 開啟之後，狀態列被別人改過
    Changed,
    /// 要關閉後重新開啟（換了安裝位置或 shell）
    Moved,
}

/// 開啟之前要給使用者看的更動。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerStatusLinePreview {
    /// 識別碼（新的一定比較大）
    pub id: u64,
    /// 要改的設定檔
    pub path: String,
    /// 目前的狀態列指令；沒有時為 `None`
    pub before: Option<String>,
    /// 小程式的位置
    pub helper: String,
}

/// 「用 Claude Code 的狀態列更新用量」。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagerStatusLine {
    /// 目前的狀態
    pub state: ManagerStatusLineState,
    /// 最近一次取得用量的時間
    pub captured: Option<String>,
    /// 上一次操作的結果或沒有成功的原因
    pub message: Option<String>,
    /// 等使用者確認的更動
    pub preview: Option<ManagerStatusLinePreview>,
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
    /// 剛剛複製了診斷資料
    pub diagnostics_copied: bool,
    /// 最近一次檢查 API 金鑰
    pub key_check: Option<ManagerKeyCheck>,
    /// 用 Claude Code 的狀態列更新用量
    pub status_line: ManagerStatusLine,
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
    /// 開啟終端機執行官方程式自己的登入
    OpenTerminal,
    /// 在終端機登入完了：再讀取一次
    Recheck,
    /// 選擇官方程式的位置（沒有指定服務時依選到的檔案判斷）
    PickProgram,
    /// 複製診斷資料
    CopyDiagnostics,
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
    /// 檢查並保存使用者貼上的 API 金鑰
    AddKey,
    /// 放棄還在檢查的金鑰
    CancelKey,
    /// 開啟服務建立金鑰的頁面
    OpenKeyPage,
    /// 準備開啟「用 Claude Code 的狀態列更新用量」：只查看，不寫任何東西
    StatusLinePreview,
    /// 看過更動並確認：寫入 Claude Code 的設定
    StatusLineEnable,
    /// 關閉並還原 Claude Code 的設定
    StatusLineDisable,
}

/// 送給宿主的操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerAccountCommand {
    /// 操作所在的實例
    pub instance_key: String,
    /// 套件 ID
    pub package: String,
    /// 服務識別碼；`None` 為行事曆訂閱，或與單一服務無關的操作
    pub service: Option<String>,
    /// 操作
    pub action: ManagerAccountAction,
    /// 選到的程式檔案（只有 [`ManagerAccountAction::PickProgram`]）
    pub path: Option<std::path::PathBuf>,
    /// 使用者貼上的金鑰（只有 [`ManagerAccountAction::AddKey`]）
    pub secret: Option<SecretText>,
}

/// 帳號清單的控制項。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountHit {
    /// 一列的「⋯」
    More(AccountRow),
    /// 一列的「重新登入」（登入已過期）
    SignIn(String),
    /// 一列的「顯示用量」，或瀏覽器登入讀不到用量時的「改用…」
    UseLocal(String),
    /// 一列的「在終端機登入」
    OpenTerminal(String),
    /// 一列的「我登入好了」
    Recheck(String),
    /// 「選擇程式位置…」；清單最下面的那一個沒有指定服務
    PickProgram(Option<String>),
    /// 「複製診斷資料」
    CopyDiagnostics,
    /// 開啟或關閉「用 Claude Code 的狀態列更新用量」
    StatusLine,
    /// 「新增帳號」或「加入其他服務…」
    Add,
    /// 「加入其他服務」清單中的一個服務
    Pick(String),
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
    /// 確認或金鑰工作表的按鈕（`true` = 執行）
    Confirm(bool),
    /// 貼上 API 金鑰的輸入框
    KeyField,
    /// 「在瀏覽器建立金鑰」
    KeyPage,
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

/// 清單底下展開的步驟：新增行事曆訂閱網址，或尋找要加入的服務。
#[derive(Debug, Clone)]
struct AddStep {
    instance_key: String,
    kind: StepKind,
    /// 輸入的內容（訂閱網址或搜尋文字）
    text: String,
    message: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepKind {
    /// 新增行事曆訂閱網址（網址是秘密：一律遮罩）
    Feed,
    /// 「加入其他服務」：可以搜尋的清單
    Find,
}

impl StepKind {
    const fn edit_key(self) -> &'static str {
        match self {
            Self::Feed => "account:feed",
            Self::Find => "account:find",
        }
    }

    const fn field_label(self) -> &'static str {
        match self {
            Self::Feed => FEED_LABEL,
            Self::Find => FIND_LABEL,
        }
    }
}

const FIND_TITLE: &str = "加入其他服務";
const FIND_LABEL: &str = "搜尋服務";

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
    /// 要先安裝的官方程式；確認後選擇它的位置
    Install(&'static str),
    /// 修改 Claude Code 的狀態列設定
    StatusLine,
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
    step: Option<AddStep>,
    confirm: Option<AccountConfirm>,
    /// 已經顯示過的狀態列更動
    seen_status_line: u64,
    /// 貼上 API 金鑰的工作表
    pub(super) key: Option<KeySheet>,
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
        self.confirm.is_some() || self.key.is_some()
    }

    /// 金鑰工作表的輸入欄可以使用。
    pub(super) fn key_accepts_input(&self) -> bool {
        self.key.as_ref().is_some_and(KeySheet::accepts_input)
    }

    pub(super) const fn key_check(&self) -> Option<&ManagerKeyCheck> {
        self.view.key_check.as_ref()
    }

    pub(super) fn is_linked(&self, package: &str, service: &str) -> bool {
        self.view.status(package, service) != ManagerAccountState::NotLinked
    }

    /// 需要定期檢查狀態：登入或更新正在進行。
    pub(super) fn busy(&self) -> bool {
        !self.view.signing_in.is_empty()
            || self.key.as_ref().is_some_and(KeySheet::is_checking)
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
        self.key = None;
        if let Some(notice) = &self.view.notice {
            self.seen_notice = self.seen_notice.max(notice.id);
        }
    }
}

/// 列內編輯是否屬於清單底下展開的步驟（不是小工具設定）。
pub(super) fn is_step_edit(edit: &InlineEditState) -> bool {
    [StepKind::Feed, StepKind::Find]
        .iter()
        .any(|kind| edit.key == kind.edit_key())
}

/// 列內編輯是否為搜尋服務：每改一個字就要重畫清單。
pub(super) fn is_find_edit(edit: &InlineEditState) -> bool {
    edit.key == StepKind::Find.edit_key()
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
    /// 從官方程式讀取時要使用者做的事
    need: Option<ManagerLocalNeed>,
    /// 官方程式讀取到第幾步
    step: Option<(u8, u8)>,
    /// 列上唯一的按鈕
    button: Option<(AccountHit, String)>,
    /// 以 API 金鑰連結
    keyed: bool,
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

    /// 把 `服務：原因` 寫在這一列的第二行；放不下時回傳 `false`，由呼叫端另外顯示。
    fn explain(&mut self, page: &PageCtx<'_>, notice: &str) -> bool {
        let prefix = format!("{}：", self.name);
        let reason = notice.strip_prefix(&prefix).unwrap_or(notice);
        // 圖示、按鈕與「⋯」以外的寬度
        let room = page.x1 - page.x0 - 2.0 * CARD_PAD - 200.0;
        let full = format!("瀏覽器登入沒有完成：{reason}");
        let text = [full.as_str(), reason]
            .into_iter()
            .skip(usize::from(self.has_status()))
            .find(|text| measure_ui_text(page.dwrite(), text, 11.0, 400) <= room);
        if let Some(text) = text {
            self.detail = Some(text.to_string());
        }
        text.is_some()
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
            None => match (self.need, self.step, self.state) {
                (Some(ManagerLocalNeed::SignIn), ..) => "還沒登入",
                (Some(ManagerLocalNeed::Return), ..) => "等你登入",
                (Some(ManagerLocalNeed::Locate), ..) => "找不到程式",
                (_, Some((step, _)), _) => step_text(step),
                (.., ManagerAccountState::Failed) => self.failed_text,
                (.., ManagerAccountState::NeedsSignIn) if self.keyed => "金鑰無法使用",
                (.., state) => state_text(state),
            }
            .to_string(),
        }
    }

    /// 找到但還沒使用的程式：沒有狀態，只有說明與按鈕。
    fn has_status(&self) -> bool {
        self.state != ManagerAccountState::NotLinked
    }
}

/// 官方程式讀取到哪一步。
const fn step_text(step: u8) -> &'static str {
    match step {
        0 | 1 => "正在啟動…",
        2 => "正在確認登入…",
        _ => "正在讀取用量…",
    }
}

/// 標誌的顏色：和次要文字看起來相同，但不透明。彩色標誌只取透明度，才不會變暗。
fn mark_ink(colors: &ManagerColors) -> ColorRgba {
    crate::toast::over(colors.text_secondary, colors.card_bg_opaque())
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
    fn found(&self, package: &str, service: &str) -> Option<&ManagerAccountStatus> {
        self.statuses
            .iter()
            .find(|s| s.package == package && s.service == service)
    }

    fn status(&self, package: &str, service: &str) -> ManagerAccountState {
        self.found(package, service)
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

/// 使用者按了「立即更新」：同一次更新涵蓋這個套件的全部帳號。
fn shown_state(
    view: &ManagerAccountsView,
    package: &str,
    state: ManagerAccountState,
) -> ManagerAccountState {
    use ManagerAccountState as S;
    match state {
        S::Linked | S::Failed | S::NoUsage if view.is_syncing(package) => S::Connecting,
        other => other,
    }
}

/// 「顯示用量」。
const SHOW_USAGE: &str = "顯示用量";
/// 「選擇程式位置…」。
const PICK_PROGRAM: &str = "選擇程式位置…";

/// 瀏覽器登入讀不到用量：要登入的已過期、服務不肯給，或連續好幾次失敗。
fn is_troubled(status: &ManagerAccountStatus) -> bool {
    use ManagerAccountState as S;
    match status.state {
        S::NoUsage | S::NeedsSignIn => true,
        S::Failed => status.failing,
        _ => false,
    }
}

/// 「在這台電腦找到」的一列；這個服務沒有可用的官方程式時為 `None`。
fn local_row(
    view: &ManagerAccountsView,
    package: &str,
    service: &AccountService,
) -> Option<RowModel> {
    use ManagerAccountState as S;
    let source = view.local_source(service.id)?;
    let program = source.program.as_str();
    let id = || service.id.to_string();
    let status = view.found(package, service.id);
    let failed_here = || {
        let notice = view.notice.as_ref();
        notice.is_some_and(|n| n.failed_service.as_deref() == Some(service.id))
    };
    let (detail, button) = match status {
        None if source.found => (
            if failed_here() {
                format!("瀏覽器登入沒有完成，可以改用這台電腦上的 {program}")
            } else {
                format!("這台電腦已安裝 {program}")
            },
            Some((AccountHit::UseLocal(id()), SHOW_USAGE.to_string())),
        ),
        None => return None,
        // 瀏覽器登入讀不到用量：同一列直接提供切換
        Some(s) if !s.local => {
            if !(source.found && is_troubled(s)) {
                return None;
            }
            (
                format!("改用這台電腦上的 {program} 讀取"),
                Some((AccountHit::UseLocal(id()), format!("改用 {program}"))),
            )
        }
        Some(s) => match s.need {
            Some(ManagerLocalNeed::SignIn) => (
                format!("會開啟終端機，執行 {program} 自己的登入"),
                Some((AccountHit::OpenTerminal(id()), "在終端機登入".to_string())),
            ),
            Some(ManagerLocalNeed::Return) => (
                format!("在終端機登入 {program} 後，回到這裡就會更新"),
                Some((AccountHit::Recheck(id()), "我登入好了".to_string())),
            ),
            Some(ManagerLocalNeed::Locate) => (
                format!("找不到 {program}，請選擇它的位置"),
                Some((
                    AccountHit::PickProgram(Some(id())),
                    PICK_PROGRAM.to_string(),
                )),
            ),
            None => (
                s.detail
                    .clone()
                    .unwrap_or_else(|| format!("使用這台電腦上的 {program}")),
                None,
            ),
        },
    };
    let state = status.map_or(S::NotLinked, |s| s.state);
    Some(RowModel {
        row: AccountRow::Service(id()),
        name: service.name.to_string(),
        detail: Some(detail),
        icon: service_icon(service),
        state: shown_state(view, package, state),
        code: None,
        wait: None,
        failed_text: "用量無法取得",
        need: status.and_then(|s| s.need),
        step: status.and_then(|s| s.step),
        button,
        keyed: false,
    })
}

/// 「在這台電腦找到」：官方程式可用的服務，依目錄順序。
fn local_rows(view: &ManagerAccountsView, group: &AccountGroup) -> Vec<RowModel> {
    if group.package != AI_PACKAGE {
        return Vec::new();
    }
    let services = group.services.iter();
    services
        .filter_map(|s| local_row(view, group.package, s))
        .collect()
}

/// 找不到、也沒有在使用的官方程式名稱。
fn missing_programs<'a>(view: &'a ManagerAccountsView, group: &AccountGroup) -> Vec<&'a str> {
    if group.package != AI_PACKAGE {
        return Vec::new();
    }
    let listed = |id: &str| view.source(group.package, id).1;
    // 只提最早的三個程式；其他的在「加入其他服務」裡才列出來
    let main = |id: &str| group.service(id).is_some_and(|s| s.sign_in);
    let missing = view
        .local
        .iter()
        .filter(|l| !l.found && main(&l.service) && !listed(&l.service));
    missing.map(|l| l.program.as_str()).collect()
}

/// 全部的列：先列官方程式，再列其他帳號與訂閱網址。
fn all_rows(
    view: &ManagerAccountsView,
    group: &AccountGroup,
    entry: &ManagerWidgetEntry,
) -> Vec<RowModel> {
    let mut out = local_rows(view, group);
    out.extend(rows(view, group, entry));
    out
}

/// 已連結（或正在連結）的帳號與訂閱網址，依目錄順序；不含 [`local_rows`]。
fn rows(
    view: &ManagerAccountsView,
    group: &AccountGroup,
    entry: &ManagerWidgetEntry,
) -> Vec<RowModel> {
    use ManagerAccountState as S;
    let shown = |state: S| shown_state(view, group.package, state);
    let local = local_rows(view, group);
    let in_local = |id: &str| {
        let row = AccountRow::Service(id.to_string());
        local.iter().any(|r| r.row == row)
    };
    let mut out: Vec<RowModel> = group
        .services
        .iter()
        .filter(|s| !in_local(s.id))
        .filter_map(|s| {
            let state = view.status(group.package, s.id);
            let (detail, _) = view.source(group.package, s.id);
            (state != S::NotLinked).then(|| RowModel {
                row: AccountRow::Service(s.id.to_string()),
                name: s.name.to_string(),
                detail: detail.filter(|_| state != S::WaitingBrowser),
                need: None,
                step: None,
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
                button: view.is_expired(group, entry, s.id).then(|| {
                    let hit = AccountHit::SignIn(s.id.to_string());
                    let label = if s.key.is_some() {
                        REPLACE_KEY
                    } else {
                        SIGN_IN_AGAIN
                    };
                    (hit, label.to_string())
                }),
                keyed: s.key.is_some(),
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
                    need: None,
                    step: None,
                    button: None,
                    keyed: false,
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
        ManagerAccountState::NotLinked
        | ManagerAccountState::WaitingBrowser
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
        .map(|s| {
            let item = |id: String, description: String| {
                MenuEntry::Item(MenuItem {
                    icon: Some(service_icon(s)),
                    disabled: busy,
                    description: if busy {
                        "先完成目前的登入".to_string()
                    } else {
                        description
                    },
                    ..MenuItem::new(id, s.name)
                })
            };
            // 有官方程式可用的服務：說明這是另一種方式
            let browser = if view.local_source(s.id).is_some() {
                "用瀏覽器登入"
            } else {
                ""
            };
            item(s.id.to_string(), browser.to_string())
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
const ITEM_USE_LOCAL: &str = "use-local";
const ITEM_USE_BROWSER: &str = "use-browser";
const ITEM_SYNC: &str = "sync";
const ITEM_SIGN_IN: &str = "sign-in";
const ITEM_SHOW: &str = "show";
const ITEM_ABOUT: &str = "about";
const ITEM_SIGN_OUT: &str = "sign-out";
/// 登入過期時列上的按鈕與選單第一項。
const SIGN_IN_AGAIN: &str = "重新登入";
const REPLACE_KEY: &str = "更換金鑰";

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
            let keyed = service.key.is_some();
            let change_key = || {
                let label = format!("{REPLACE_KEY}…");
                MenuEntry::Item(MenuItem::new(ITEM_SIGN_IN, label))
            };
            let mut out = if keyed && view.is_expired(group, entry, id) {
                vec![change_key()]
            } else if keyed {
                vec![sync(!shown), change_key()]
            } else if view.is_expired(group, entry, id) {
                vec![MenuEntry::Item(MenuItem {
                    disabled: view.is_signing_in(group.package),
                    ..MenuItem::new(ITEM_SIGN_IN, SIGN_IN_AGAIN)
                })]
            } else {
                vec![sync(!shown)]
            };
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
fn step_of<'a>(ui: &'a ManagerUiState, entry: &ManagerWidgetEntry) -> Option<&'a AddStep> {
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
            .filter(|(_, o)| {
                // 用金鑰的服務很多：連結之後才列出
                let keyed = group.service(&o.value).is_some_and(|s| s.untested);
                linked(&o.value) || !keyed && view.offers_sign_in(entry, &o.value)
            })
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
            all_rows(view, group, entry)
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
            if service.key.is_some() {
                return Some(AccountConfirm {
                    instance_key: entry.instance_key.clone(),
                    kind: ConfirmKind::Remove(row.clone()),
                    title: format!("要移除 {} 嗎？", service.name),
                    body: format!(
                        "這會刪除這台電腦上保存的金鑰，桌面上所有「{}」卡片都不再顯示它。金鑰在 {} 的網站上仍然有效，不再使用時請到那裡刪除。",
                        entry.manifest.widget.name, service.name
                    ),
                    button: Some("移除"),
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

/// 要先安裝官方程式才能加入的服務。
fn build_install(
    view: &ManagerAccountsView,
    entry: &ManagerWidgetEntry,
    service: &AccountService,
) -> Option<AccountConfirm> {
    let program = &view.local_source(service.id)?.program;
    Some(AccountConfirm {
        instance_key: entry.instance_key.clone(),
        kind: ConfirmKind::Install(service.id),
        title: format!("{} 要先安裝 {program}", service.name),
        body: format!(
            "安裝並登入 {program} 之後，它會自動出現在「在這台電腦找到」。\n\
             DeskKit 只執行它查詢用量的指令，不會另外登入，也不會送出任何對話。\n\
             {}。",
            account_services::UNTESTED
        ),
        button: Some(PICK_PROGRAM),
        origin: AccountHit::Add,
    })
}

/// 登入前的說明（`about` 時只看說明）；不需要說明的服務為 `None`。
fn build_notice(
    entry: &ManagerWidgetEntry,
    service: &AccountService,
    about: bool,
    origin: AccountHit,
) -> Option<AccountConfirm> {
    // 沒有風險說明、只是還沒實測的服務：登入前說明一次
    if service.notice.is_none() && service.untested && !about {
        return Some(AccountConfirm {
            instance_key: entry.instance_key.clone(),
            kind: ConfirmKind::SignIn(service.id),
            title: format!("加入 {}", service.name),
            body: format!(
                "接著會開啟瀏覽器，由你在 {} 的網站登入。DeskKit 只要求讀取餘額的權限。\n{}。",
                service.name,
                account_services::UNTESTED
            ),
            button: Some("繼續"),
            origin,
        });
    }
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
        let changed = self.follow_key_check(hwnd) || changed;
        let changed = self.show_status_line_change() || changed;
        self.show_requested_page(hwnd) || changed
    }

    /// 宿主準備好狀態列的更動：顯示確認的對話框。其他工作表開著時先等它關閉。
    fn show_status_line_change(&mut self) -> bool {
        let accounts = &self.ui.accounts;
        let seen = accounts.seen_status_line;
        let Some(preview) = accounts
            .view
            .status_line
            .preview
            .clone()
            .filter(|p| p.id > seen)
        else {
            return false;
        };
        if self.ui.consent.is_some() || self.ui.scenes.sheet.is_some() || accounts.sheet_open() {
            return false;
        }
        self.ui.accounts.seen_status_line = preview.id;
        let w_idx = self.ui.active_tab.checked_sub(MANAGER_FIRST_WIDGET_TAB);
        let entry = w_idx.and_then(|i| self.ui.widgets.get(i));
        // 等待期間換到別的頁面：不突然跳出來
        let Some(entry) = entry.filter(|e| e.manifest.widget.id == AI_PACKAGE) else {
            return false;
        };
        self.ui.accounts.confirm = Some(build_status_line(&entry.instance_key, &preview));
        true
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
        self.close_key_sheet(hwnd, None);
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
        // 這台電腦上有官方程式可用：頁面最上面就有「顯示用量」，不先帶去瀏覽器登入
        let view = &self.ui.accounts.view;
        let found = |id: &str| view.local_source(id).is_some_and(|l| l.found);
        let ready = match &page.service {
            Some(id) => found(id),
            None => view.local.iter().any(|l| {
                l.found && view.status(AI_PACKAGE, &l.service) == ManagerAccountState::NotLinked
            }),
        };
        if ready && self.lists_services(w_idx) {
            self.after_input(hwnd);
        } else if page.service.is_some() {
            self.sign_in(hwnd, w_idx, service, AccountHit::Add);
            self.after_input(hwnd);
        } else if self.lists_services(w_idx) {
            self.open_step(hwnd, w_idx, StepKind::Find);
        } else if let Some(menu) = build_menu(&self.ui, w_idx, &AccountMenu::Add) {
            self.open_menu(hwnd, menu);
        }
        true
    }

    /// 視窗回到前景：使用者可能剛在終端機登入完，再讀取一次。
    pub(super) fn recheck_local_programs(&mut self, hwnd: HWND) {
        let waiting: Vec<(String, String)> = self
            .ui
            .accounts
            .view
            .statuses
            .iter()
            .filter(|s| s.need == Some(ManagerLocalNeed::Return))
            .map(|s| (s.package.clone(), s.service.clone()))
            .collect();
        for (package, service) in waiting {
            let w_idx = self
                .ui
                .widgets
                .iter()
                .position(|w| w.manifest.widget.id == package);
            if let Some(w_idx) = w_idx {
                self.send_account(w_idx, Some(&service), ManagerAccountAction::Recheck);
                let _ = self.poll_accounts(hwnd);
            }
        }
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

    pub(super) fn send_account(
        &mut self,
        w_idx: usize,
        service: Option<&str>,
        action: ManagerAccountAction,
    ) {
        self.send_account_with(w_idx, service, action, (None, None));
    }

    /// 把使用者貼上的金鑰交給宿主；加入後一定顯示在卡片上。
    pub(super) fn send_key(&mut self, w_idx: usize, service: &'static str, secret: SecretText) {
        self.show_on_card(w_idx, service);
        let action = ManagerAccountAction::AddKey;
        self.send_account_with(w_idx, Some(service), action, (None, Some(secret)));
    }

    /// 使用者選了官方程式的檔案；取消時不做任何事。
    pub(super) fn program_picked(
        &mut self,
        hwnd: HWND,
        w_idx: usize,
        service: Option<&str>,
        picked: Option<std::path::PathBuf>,
    ) {
        if picked.is_some() {
            let action = ManagerAccountAction::PickProgram;
            self.send_account_with(w_idx, service, action, (picked, None));
            let _ = self.poll_accounts(hwnd);
        }
    }

    fn send_account_with(
        &mut self,
        w_idx: usize,
        service: Option<&str>,
        action: ManagerAccountAction,
        (path, secret): (Option<std::path::PathBuf>, Option<SecretText>),
    ) {
        let Some(entry) = self.ui.widgets.get(w_idx) else {
            return;
        };
        let command = ManagerAccountCommand {
            instance_key: entry.instance_key.clone(),
            package: entry.manifest.widget.id.clone(),
            service: service.map(str::to_string),
            action,
            path,
            secret,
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

    /// 開啟時先請宿主準備要給使用者看的更動；關閉直接還原。
    fn status_line_clicked(&mut self, hwnd: HWND, w_idx: usize) {
        let action = match self.ui.accounts.view.status_line.state {
            ManagerStatusLineState::Off | ManagerStatusLineState::Changed => {
                ManagerAccountAction::StatusLinePreview
            }
            ManagerStatusLineState::On | ManagerStatusLineState::Moved => {
                ManagerAccountAction::StatusLineDisable
            }
        };
        self.send_account(w_idx, None, action);
        let _ = self.poll_accounts(hwnd);
    }

    /// 帳號清單的點擊。
    pub(super) fn handle_account_click(&mut self, hwnd: HWND, w_idx: usize, hit: AccountHit) {
        match hit {
            AccountHit::Add if self.lists_services(w_idx) => {
                self.open_step(hwnd, w_idx, StepKind::Find);
            }
            AccountHit::Pick(service) => {
                self.close_account_step(hwnd);
                let known = self
                    .ui
                    .widgets
                    .get(w_idx)
                    .and_then(|entry| group_of(entry)?.service(&service));
                let install = known
                    .filter(|s| !s.sign_in)
                    .zip(self.ui.widgets.get(w_idx))
                    .and_then(|(s, e)| build_install(&self.ui.accounts.view, e, s));
                if install.is_some() {
                    self.ui.accounts.confirm = install;
                    return;
                }
                self.sign_in(hwnd, w_idx, known, AccountHit::Add);
                let _ = self.poll_accounts(hwnd);
            }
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
                    self.sign_in(hwnd, w_idx, known, AccountHit::SignIn(service));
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
            AccountHit::OpenTerminal(service) => {
                self.send_account(w_idx, Some(&service), ManagerAccountAction::OpenTerminal);
                let _ = self.poll_accounts(hwnd);
            }
            AccountHit::Recheck(service) => {
                self.send_account(w_idx, Some(&service), ManagerAccountAction::Recheck);
                let _ = self.poll_accounts(hwnd);
            }
            AccountHit::PickProgram(service) => {
                self.pending_modal = Some(super::PendingModal::PickProgram { w_idx, service });
            }
            AccountHit::CopyDiagnostics => {
                self.send_account(w_idx, None, ManagerAccountAction::CopyDiagnostics);
                let _ = self.poll_accounts(hwnd);
            }
            AccountHit::StatusLine => self.status_line_clicked(hwnd, w_idx),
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
            AccountHit::FeedField => self.open_step_field(hwnd),
            AccountHit::FeedAdd => self.submit_step_field(hwnd),
            AccountHit::FeedDismiss => self.close_account_step(hwnd),
            AccountHit::KeyField => self.open_key_field(hwnd),
            AccountHit::KeyPage => self.open_key_page(),
            AccountHit::Confirm(true) if self.ui.accounts.key.is_some() => self.submit_key(hwnd),
            AccountHit::Confirm(false) if self.ui.accounts.key.is_some() => {
                self.close_key_sheet(hwnd, None);
            }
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
            (AccountMenu::Add, FEED_ITEM) => self.open_step(hwnd, w_idx, StepKind::Feed),
            (AccountMenu::Add, picked) => {
                self.sign_in(hwnd, w_idx, group.service(picked), AccountHit::Add);
            }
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
                self.sign_in(hwnd, w_idx, group.service(service), origin);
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
        hwnd: HWND,
        w_idx: usize,
        service: Option<&'static AccountService>,
        origin: AccountHit,
    ) {
        let Some((entry, service)) = self.ui.widgets.get(w_idx).zip(service) else {
            return;
        };
        if service.key.is_some() {
            self.open_key_sheet(hwnd, w_idx, service, origin);
        } else if let Some(notice) = build_notice(entry, service, false, origin) {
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
        self.show_on_card(w_idx, service.id);
        self.send_account(w_idx, Some(service.id), action);
    }

    /// 剛新增的帳號一定要看得到：之前隱藏過的服務重新顯示在卡片上。
    fn show_on_card(&mut self, w_idx: usize, service: &str) {
        let hidden = self.ui.widgets.get(w_idx).and_then(|entry| {
            let key = group_of(entry)?.service(service)?.show_key?;
            (!is_on(entry, key)).then_some(key)
        });
        if let Some(key) = hidden {
            self.set_account_config(w_idx, key, "true".to_string());
        }
        if !self.ui.config_dirty_widgets.is_empty() {
            self.emit_live_change();
        }
    }

    fn open_step(&mut self, hwnd: HWND, w_idx: usize, kind: StepKind) {
        let Some(entry) = self.ui.widgets.get(w_idx) else {
            return;
        };
        let step = new_step(entry, kind);
        self.cancel_inline_edit(hwnd);
        self.ui.accounts.step = Some(step);
        self.open_step_field(hwnd);
    }

    /// 服務很多的套件以可以搜尋的清單加入，不用選單。
    fn lists_services(&self, w_idx: usize) -> bool {
        let entry = self.ui.widgets.get(w_idx);
        entry.is_some_and(|e| e.manifest.widget.id == AI_PACKAGE)
    }

    /// Esc：先關閉確認工作表，再收起輸入步驟；都沒有開啟時回傳 `false`。
    pub(super) fn escape_accounts(&mut self, hwnd: HWND) -> bool {
        if self.ui.accounts.key.is_some() {
            self.close_key_sheet(hwnd, None);
        } else if self.ui.accounts.sheet_open() {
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

    /// 在步驟的輸入欄顯示原生輸入欄。
    fn open_step_field(&mut self, hwnd: HWND) {
        self.stash_step_draft();
        let Some(w_idx) = self.step_widget() else {
            return;
        };
        let Some(step) = self.ui.accounts.step.as_ref() else {
            return;
        };
        let (kind, edit) = (step.kind, step_edit(w_idx, step));
        let hint = match kind {
            StepKind::Feed => "",
            StepKind::Find => FIND_LABEL,
        };
        self.begin_inline_edit(hwnd, edit, kind.field_label(), hint);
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
            step.text = text.trim().to_string();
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
            let find = self.ui.accounts.step.as_ref();
            let first = find
                .filter(|s| s.kind == StepKind::Find)
                .and_then(|s| {
                    let entry = self.ui.widgets.get(w_idx)?;
                    let view = &self.ui.accounts.view;
                    find_matches(view, group_of(entry)?, entry, &s.text)
                        .first()
                        .map(|s| AccountHit::Pick(s.id.to_string()))
                })
                .unwrap_or(AccountHit::FeedDismiss);
            self.move_focus(hwnd, Some(key(first)));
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
        // 搜尋時按 Enter：只剩一個服務才直接選它
        let find = self.ui.accounts.step.as_ref();
        if let Some(step) = find.filter(|s| s.kind == StepKind::Find) {
            let found = group_of(entry)
                .map(|group| find_matches(&self.ui.accounts.view, group, entry, &step.text));
            if let Some([only]) = found.as_deref() {
                let hit = AccountHit::Pick(only.id.to_string());
                self.handle_account_click(hwnd, w_idx, hit);
            }
            return;
        }
        let Some((group, key)) = group_of(entry).and_then(|g| g.feeds_key.map(|k| (g, k))) else {
            return;
        };
        let raw = feeds_raw(group, entry).to_string();
        let Some(step) = self.ui.accounts.step.as_mut() else {
            return;
        };
        match ics_sources::add(&raw, &step.text) {
            Ok(value) => {
                self.set_account_config(w_idx, key, value);
                self.close_account_step(hwnd);
                self.emit_live_change();
                self.send_account(w_idx, None, ManagerAccountAction::Sync);
                let _ = self.poll_accounts(hwnd);
            }
            Err(message) => {
                step.message = Some(message);
                self.open_step_field(hwnd);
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
            let hit = if accept && confirm.kind != ConfirmKind::StatusLine {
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
            ConfirmKind::Install(id) => {
                let service = Some((*id).to_string());
                self.pending_modal = Some(super::PendingModal::PickProgram { w_idx, service });
            }
            ConfirmKind::StatusLine => {
                self.send_account(w_idx, None, ManagerAccountAction::StatusLineEnable);
            }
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

fn new_step(entry: &ManagerWidgetEntry, kind: StepKind) -> AddStep {
    AddStep {
        instance_key: entry.instance_key.clone(),
        kind,
        text: String::new(),
        message: None,
    }
}

/// 步驟的列內編輯。
fn step_edit(w_idx: usize, step: &AddStep) -> InlineEditState {
    InlineEditState {
        w_idx,
        key: step.kind.edit_key().to_string(),
        sensitive: step.kind == StepKind::Feed,
        revealed: false,
        draft: step.text.clone(),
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
pub(super) const FIELD_BOX_H: f32 = 30.0;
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
    let mut local = local_rows(&ui.accounts.view, group);
    let missing = missing_programs(&ui.accounts.view, group);
    let has_programs = !local.is_empty() || !missing.is_empty();
    let none = missing.len() == ui.accounts.view.local.len();
    let missing = missing_note(&missing, none);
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
        let mut y = y;
        // 說明屬於上面的程式時顯示在上面，其他的顯示在「新增帳號」旁邊
        let about = ui.accounts.view.notice.as_ref();
        let about = about.and_then(|n| n.failed_service.clone());
        let (above, notice) = match about {
            _ if !has_programs => (None, notice),
            None => (notice, None),
            Some(id) => {
                let row = AccountRow::Service(id);
                match local.iter_mut().find(|m| m.row == row) {
                    Some(model) => (notice.filter(|text| !model.explain(page, text)), None),
                    None => (None, notice),
                }
            }
        };
        if has_programs {
            y = paint_local(page, ui, w_idx, group, &local, (missing, above), y)?;
        }
        let title = if has_programs {
            "其他服務"
        } else {
            "帳號"
        };
        y = page.group_header(title, y)?;
        let foot = FootLayout::new(
            page,
            match (models.is_empty(), sign_in) {
                (_, true) if has_programs => "用瀏覽器登入，或用 API 金鑰連結",
                (false, _) => "",
                (true, true) => "請登入帳號",
                (true, false) => "未連結行事曆",
            },
            can_add,
            notice,
        )
        .listing(page, has_programs);
        let diagnostics = has_programs.then(|| NoteRow {
            title: if ui.accounts.view.diagnostics_copied {
                "已複製，可以貼給協助你的人"
            } else {
                "讀不到用量？"
            }
            .to_string(),
            caption: Some("診斷資料不含帳號、權杖與程式輸出的內容。".to_string()),
            button: Some((AccountHit::CopyDiagnostics, "複製診斷資料")),
        });
        let diagnostics_h = diagnostics.as_ref().map_or(0.0, |n| n.height(page));
        let find: Option<Vec<FindGroup>> =
            step.as_ref().filter(|s| s.kind == StepKind::Find).map(|s| {
                let typed = ui.inline_edit.as_ref().filter(|e| is_find_edit(e));
                let text = typed.map_or(s.text.as_str(), |e| e.draft.as_str());
                find_groups(&ui.accounts.view, group, entry, text)
            });
        let foot_h = match (&step, &find) {
            (_, Some(found)) => find_height(page, found),
            (Some(step), None) => step_height(page, step),
            (None, None) => foot.height(),
        };
        let rows_h: f32 = models.iter().map(|m| m.height(page)).sum();
        page.card(y, rows_h + foot_h + diagnostics_h)?;
        for (i, model) in models.iter().enumerate() {
            paint_row(page, ui, w_idx, group, model, y)?;
            y += model.height(page);
            if i + 1 < models.len() || foot_h > 0.0 {
                page.divider(y)?;
            }
        }
        match (step, find) {
            (Some(step), Some(found)) => paint_find(page, ui, w_idx, (&step.text, &found), y)?,
            (Some(step), None) => paint_step(page, ui, w_idx, &step, y)?,
            (None, _) => foot.paint(page, ui, w_idx, y)?,
        }
        y += foot_h;
        if let Some(note) = diagnostics {
            page.divider(y)?;
            note.paint(page, ui, w_idx, y)?;
            y += diagnostics_h;
        }
        Ok(y + GROUP_GAP)
    }
}

/// 沒有找到的程式要顯示的一列；全部都找得到時為 `None`。
fn missing_note(missing: &[&str], none: bool) -> Option<NoteRow> {
    let (last, rest) = missing.split_last()?;
    let names = if rest.is_empty() {
        (*last).to_string()
    } else {
        format!("{} 或 {last}", rest.join("、"))
    };
    Some(NoteRow {
        title: format!("沒有找到 {names}"),
        caption: none.then(|| "安裝並登入其中一個，就能直接在這裡顯示用量。".to_string()),
        button: Some((AccountHit::PickProgram(None), PICK_PROGRAM)),
    })
}

/// 「在這台電腦找到」：每個官方程式一列。回傳下一個群組的起點。
unsafe fn paint_local(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    group: &AccountGroup,
    models: &[RowModel],
    (missing, notice): (Option<NoteRow>, Option<String>),
    y: f32,
) -> Result<f32, RenderError> {
    let notice = notice.map(|text| NoteRow {
        title: text,
        caption: None,
        button: None,
    });
    let notes: Vec<NoteRow> = notice
        .into_iter()
        .chain(screen_note(&ui.accounts.view, models))
        .chain(status_line_note(&ui.accounts.view, models))
        .chain(missing)
        .collect();
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let mut y = page.group_header("在這台電腦找到", y)?;
        let rows_h: f32 = models.iter().map(|m| m.height(page)).sum();
        let notes_h: f32 = notes.iter().map(|n| n.height(page)).sum();
        page.card(y, rows_h + notes_h)?;
        let mut first = true;
        for model in models {
            if !std::mem::take(&mut first) {
                page.divider(y)?;
            }
            paint_row(page, ui, w_idx, group, model, y)?;
            y += model.height(page);
        }
        for note in &notes {
            if !std::mem::take(&mut first) {
                page.divider(y)?;
            }
            note.paint(page, ui, w_idx, y)?;
            y += note.height(page);
        }
        Ok(y + GROUP_GAP)
    }
}

/// 有 Claude Code 時說明讀取的方式：它的額度可能只出現在自己的畫面上。
fn screen_note(view: &ManagerAccountsView, models: &[RowModel]) -> Option<NoteRow> {
    // 狀態列使用中：由它自己的說明交代什麼時候還會打開
    let shown = lists_claude(models) && view.status_line.state != ManagerStatusLineState::On;
    shown.then(|| NoteRow {
        title: "讀取 Claude 用量時會在背景打開 Claude Code".to_string(),
        caption: Some(
            "DeskKit 只輸入 /usage 並讀取用量畫面，不會送出問題。第一次會讓 Claude Code 信任 DeskKit 自己的空白資料夾，這個選擇由 Claude Code 記在它的設定檔。"
                .to_string(),
        ),
        button: None,
    })
}

fn lists_claude(models: &[RowModel]) -> bool {
    let is_claude = |m: &RowModel| matches!(&m.row, AccountRow::Service(id) if id == "claude");
    models.iter().any(is_claude)
}

const STATUS_LINE_TITLE: &str = "用 Claude Code 的狀態列更新用量";

/// 狀態列的選項。沒有開啟時只在正從 Claude Code 讀取用量時顯示；開啟過就一定看得到，才關得掉。
fn status_line_note(view: &ManagerAccountsView, models: &[RowModel]) -> Option<NoteRow> {
    let line = &view.status_line;
    let reading = view
        .found(AI_PACKAGE, "claude")
        .is_some_and(|status| status.local);
    if line.state == ManagerStatusLineState::Off
        && line.message.is_none()
        && !(reading && lists_claude(models))
    {
        return None;
    }
    let (title, caption, button) = match line.state {
        ManagerStatusLineState::Off => (
            format!("{STATUS_LINE_TITLE}：關閉"),
            "開啟後，使用 Claude Code 時會直接取得官方數字，通常不必在背景打開它。".to_string(),
            "開啟…",
        ),
        ManagerStatusLineState::On => (
            format!("{STATUS_LINE_TITLE}：開啟"),
            format!(
                "{}超過 15 分鐘沒有新的數字時，才會在背景打開 Claude Code 讀取。",
                line.captured.as_ref().map_or_else(
                    || "還沒有取得數字，請在 Claude Code 傳送一則訊息。".to_string(),
                    |at| format!("最近取得：{at}。")
                )
            ),
            "關閉",
        ),
        ManagerStatusLineState::Changed => (
            format!("{STATUS_LINE_TITLE}：已停用"),
            "狀態列後來被改過，DeskKit 保留目前的內容，沒有更動。要使用請重新開啟。".to_string(),
            "重新開啟…",
        ),
        ManagerStatusLineState::Moved => (
            format!("{STATUS_LINE_TITLE}：需要重新開啟"),
            "DeskKit 的位置或 Claude Code 使用的命令列改變了。請先關閉，再開啟一次。".to_string(),
            "關閉",
        ),
    };
    Some(NoteRow {
        title,
        caption: Some(line.message.clone().unwrap_or(caption)),
        button: Some((AccountHit::StatusLine, button)),
    })
}

/// 對話框裡的指令最多顯示幾個字元。
const MAX_COMMAND_CHARS: usize = 120;

fn build_status_line(instance_key: &str, preview: &ManagerStatusLinePreview) -> AccountConfirm {
    let one_line = |text: &str| {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut out: String = text.chars().take(MAX_COMMAND_CHARS).collect();
        if text.chars().nth(MAX_COMMAND_CHARS).is_some() {
            out.push('…');
        }
        out
    };
    let change = match &preview.before {
        Some(before) => format!(
            "目前：{}\n之後：先執行 DeskKit 的 deskkit-claude-status.exe，再照常執行上面的指令。狀態列看起來不變。",
            one_line(before)
        ),
        None => format!(
            "目前：沒有設定狀態列\n之後：{}。它不顯示任何文字。",
            preview.helper
        ),
    };
    AccountConfirm {
        instance_key: instance_key.to_string(),
        kind: ConfirmKind::StatusLine,
        title: format!("{STATUS_LINE_TITLE}？"),
        body: format!(
            "會修改 Claude Code 的設定檔，只改 statusLine 這一項：{}\n{change}\n\
             修改前會把設定檔備份到 DeskKit 的資料夾。\n\
             只有在使用 Claude Code 時才會更新。DeskKit 只記下用量百分比與時間。\n\
             關閉這個選項、刪除小工具資料或解除安裝時，會還原成原本的狀態列。",
            preview.path
        ),
        button: Some("修改並開啟"),
        origin: AccountHit::StatusLine,
    }
}

/// 一列說明，右側最多一個按鈕。
struct NoteRow {
    title: String,
    caption: Option<String>,
    button: Option<(AccountHit, &'static str)>,
}

impl NoteRow {
    /// `(文字右緣, 標題行數, 說明行數)`。
    fn lines(&self, page: &PageCtx<'_>) -> (f32, u32, u32) {
        let right = page.x1 - CARD_PAD;
        let button = self.button.as_ref();
        let right = button.map_or(right, |(_, label)| {
            right - button_width(page.dwrite(), label) - 16.0
        });
        let width = (right - page.x0 - CARD_PAD).max(80.0);
        let lines =
            |text: &str, size: f32| measure_paragraph_lines(page.dwrite(), text, size, width);
        let caption = self.caption.as_deref().map_or(0, |text| lines(text, 11.0));
        (right, lines(&self.title, 13.0), caption)
    }

    #[allow(clippy::cast_precision_loss)]
    fn text_height(&self, page: &PageCtx<'_>) -> f32 {
        let (_, title, caption) = self.lines(page);
        title as f32 * NOTE_LINE_H + caption as f32 * CAPTION_LINE_H
    }

    fn height(&self, page: &PageCtx<'_>) -> f32 {
        (self.text_height(page) + 16.0).max(ROW_H)
    }

    #[allow(clippy::cast_precision_loss)]
    unsafe fn paint(
        &self,
        page: &PageCtx<'_>,
        ui: &mut ManagerUiState,
        w_idx: usize,
        y: f32,
    ) -> Result<(), RenderError> {
        let h = self.height(page);
        let (right, title, _) = self.lines(page);
        let top = y + (h - self.text_height(page)) * 0.5;
        let middle = top + title as f32 * NOTE_LINE_H;
        let block = |top: f32, bottom: f32| D2D_RECT_F {
            left: page.x0 + CARD_PAD,
            top,
            right,
            bottom,
        };
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            draw_ui_paragraph_top(
                page.ctx,
                page.dwrite(),
                &self.title,
                13.0,
                block(top, middle + 2.0),
                page.colors.text_primary,
            )?;
            if let Some(caption) = &self.caption {
                draw_ui_paragraph_top(
                    page.ctx,
                    page.dwrite(),
                    caption,
                    11.0,
                    block(middle, y + h),
                    page.colors.text_secondary,
                )?;
            }
            let key = self.button.as_ref().map_or("notice", |(hit, _)| match hit {
                AccountHit::CopyDiagnostics => "diagnostics-text",
                AccountHit::StatusLine => "status-line-text",
                _ => "missing",
            });
            ui.info_zones.push(a11y::InfoZone {
                key: format!("w{w_idx}:account:{key}"),
                name: self.title.clone(),
                help: self.caption.clone().unwrap_or_default(),
                rect: to_focus(block(top, y + h - 4.0)),
                live: true,
            });
            if let Some((hit, label)) = &self.button {
                let id = HitId::Account(w_idx, hit.clone());
                let hovered = ui.hovered.as_ref() == Some(&id);
                let right = page.x1 - CARD_PAD;
                let rect = page.button_right(right, y, h, label, ButtonKind::Normal, hovered)?;
                ui.hits.push(HitZone { id, rect });
            }
        }
        Ok(())
    }
}

/// 說明列標題的行高（13 DIP 的段落）。
const NOTE_LINE_H: f32 = 18.0;

pub(super) fn to_focus(r: D2D_RECT_F) -> FocusRect {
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
            mark_ink(colors),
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
        }
        // 這一列唯一有用的動作直接放在列上；另一個登入進行中時不能重新登入
        let busy = ui.accounts.view.is_signing_in(group.package);
        let action = model.button.as_ref().filter(|(hit, _)| {
            !(busy && matches!(hit, AccountHit::SignIn(_)))
                && model.state != ManagerAccountState::ReadingUsage
        });
        if let Some((hit, label)) = action {
            let id = HitId::Account(w_idx, hit.clone());
            let hovered = ui.hovered.as_ref() == Some(&id);
            let rect = page.button_right(right, y, row_h, label, ButtonKind::Normal, hovered)?;
            ui.hits.push(HitZone { id, rect });
            right = rect.left - 10.0;
        }
        if model.wait.is_some() {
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
        let text = if model.has_status() {
            model.status_text()
        } else {
            String::new()
        };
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
            && model.button.is_some()
            && model.has_status()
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
        if model.has_status() {
            // 紅色只給真的失敗；等使用者登入不是錯誤
            let color = match model.need {
                Some(ManagerLocalNeed::SignIn | ManagerLocalNeed::Return) => colors.text_muted,
                Some(ManagerLocalNeed::Locate) => colors.danger_text,
                None => state_color(model.state, colors),
            };
            page.ctx
                .FillEllipse(&raw const dot, &solid(page.ctx, color)?);
        }
        if let Some(step) = model.step {
            paint_steps(page, step, right, mid + 9.0)?;
        }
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
            name: if text.is_empty() {
                model.spoken_name()
            } else {
                format!("{}，{text}", model.spoken_name())
            },
            help: String::new(),
            rect: FocusRect::new(left, y + 4.0, right, y + row_h - 4.0),
            live: true,
        });
    }
    Ok(())
}

/// 讀取進度：一步一段，做完與正在做的填滿；畫在列的右下。
unsafe fn paint_steps(
    page: &PageCtx<'_>,
    (step, total): (u8, u8),
    right: f32,
    mid: f32,
) -> Result<(), RenderError> {
    const SEGMENT_W: f32 = 28.0;
    const GAP: f32 = 4.0;
    for i in 0..total {
        let end = right - f32::from(total - 1 - i) * (SEGMENT_W + GAP);
        let bar = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: end - SEGMENT_W,
                top: mid - 2.0,
                right: end,
                bottom: mid + 2.0,
            },
            radiusX: 2.0,
            radiusY: 2.0,
        };
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            let color = if i < step {
                page.colors.accent_ui
            } else {
                page.colors.control_border
            };
            page.ctx
                .FillRoundedRectangle(&raw const bar, &solid(page.ctx, color)?);
        }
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
    /// 按鈕打開可以搜尋的清單，不是選單
    lists: bool,
}

/// 「新增帳號」按鈕的文字。
const ADD_LABEL: &str = "＋ 新增帳號";
/// 服務很多的套件：打開清單的按鈕文字。
const LIST_LABEL: &str = "加入其他服務…";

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
            lists: false,
        }
    }

    /// 改成打開清單的按鈕（寬度不同，說明的行數要重算）。
    fn listing(mut self, page: &PageCtx<'_>, lists: bool) -> Self {
        if lists && self.button_w > 0.0 {
            self.lists = true;
            self.button_w = button_width(page.dwrite(), LIST_LABEL);
            self.text_right = page.x1 - CARD_PAD - self.button_w - 16.0;
            let width = (self.text_right - page.x0 - CARD_PAD).max(80.0);
            self.lines = self.notice.as_deref().map_or(0, |text| {
                measure_paragraph_lines(page.dwrite(), text, 12.0, width)
            });
        }
        self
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
                if self.lists {
                    let hovered = ui.hovered.as_ref() == Some(&id);
                    let rect =
                        page.button_right(right, y, h, LIST_LABEL, ButtonKind::Normal, hovered)?;
                    ui.hits.push(HitZone { id, rect });
                    return Ok(());
                }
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
fn step_lines(page: &PageCtx<'_>, step: &AddStep) -> (u32, u32) {
    let width = page.x1 - page.x0 - 2.0 * CARD_PAD;
    let lines = |text: &str| measure_paragraph_lines(page.dwrite(), text, 12.0, width);
    (lines(FEED_HELP), step.message.map_or(0, lines))
}

#[allow(clippy::cast_precision_loss)]
fn step_height(page: &PageCtx<'_>, step: &AddStep) -> f32 {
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
    step: &AddStep,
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
        paint_step_field(page, ui, w_idx, step, y)?;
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

/// 符合搜尋文字、還沒有連結的服務。
fn find_matches(
    view: &ManagerAccountsView,
    group: &AccountGroup,
    entry: &ManagerWidgetEntry,
    text: &str,
) -> Vec<&'static AccountService> {
    let groups = find_groups(view, group, entry, text);
    groups.into_iter().flat_map(|(_, found)| found).collect()
}

/// 清單中的一段：標題與服務。
type FindGroup = (&'static str, Vec<&'static AccountService>);

/// 清單中排在前面的金鑰服務。
const KNOWN: &[&str] = &[
    "deepseek",
    "moonshot",
    "moonshotcn",
    "zai",
    "zhipu",
    "ollama",
    "elevenlabs",
    "mimo",
    "mimosg",
    "stepfun",
    "vercel",
    "siliconflow",
];

/// 可以加入的服務，依加入的方式分段；沒有符合的段落不列出。
fn find_groups(
    view: &ManagerAccountsView,
    group: &AccountGroup,
    entry: &ManagerWidgetEntry,
    text: &str,
) -> Vec<FindGroup> {
    let wanted = text.trim().to_lowercase();
    let matches = |s: &&'static AccountService| {
        let aliases = s.key.map_or("", |key| key.aliases);
        s.name.to_lowercase().contains(&wanted)
            || s.id.contains(&wanted)
            || aliases.contains(&wanted)
    };
    let free = |s: &&'static AccountService| {
        view.status(group.package, s.id) == ManagerAccountState::NotLinked
    };
    let services = || group.services.iter().filter(free).filter(matches);
    let offered = |s: &&'static AccountService| view.offers_sign_in(entry, s.id);
    // 已經找得到的程式在上面就有一列
    let missing = |s: &&'static AccountService| view.local_source(s.id).is_some_and(|l| !l.found);
    let mut keys: Vec<_> = services()
        .filter(|s| s.key.is_some())
        .filter(offered)
        .collect();
    // 最多人用的在前，其他依名稱
    let known = |s: &AccountService| KNOWN.iter().position(|id| *id == s.id);
    keys.sort_by_key(|s| (known(s).unwrap_or(KNOWN.len()), s.name.to_lowercase()));
    let out = [
        (
            "用瀏覽器登入",
            services()
                .filter(|s| s.key.is_none())
                .filter(offered)
                .collect(),
        ),
        (
            "用官方程式讀取",
            services().filter(|s| !s.sign_in).filter(missing).collect(),
        ),
        ("用 API 金鑰", keys),
    ];
    out.into_iter()
        .filter(|(_, found): &FindGroup| !found.is_empty())
        .collect()
}

/// 夠寬時排成兩欄。
fn find_columns(page: &PageCtx<'_>) -> usize {
    if page.x1 - page.x0 >= 420.0 { 2 } else { 1 }
}

/// 一段標題的高度。
const FIND_TITLE_H: f32 = 26.0;

/// 標題列與搜尋欄的高度。
const FIND_HEAD_H: f32 = 38.0 + FIELD_H + 4.0;
/// 清單中一個服務的高度。
const FIND_ROW_H: f32 = 34.0;

#[allow(clippy::cast_precision_loss)]
fn find_height(page: &PageCtx<'_>, found: &[FindGroup]) -> f32 {
    let columns = find_columns(page);
    let groups: f32 = found
        .iter()
        .map(|(_, list)| FIND_TITLE_H + list.len().div_ceil(columns) as f32 * FIND_ROW_H)
        .sum();
    FIND_HEAD_H + if found.is_empty() { FIND_ROW_H } else { groups } + 8.0
}

/// 「加入其他服務」：搜尋欄與可以加入的服務，一列一個。
#[allow(clippy::too_many_lines)] // 依序畫標題、搜尋欄與各段清單
unsafe fn paint_find(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    (typed, found): (&str, &[FindGroup]),
    y: f32,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let (left, right) = (page.x0 + CARD_PAD, page.x1 - CARD_PAD);
    let line = |top: f32, h: f32, left: f32| D2D_RECT_F {
        left,
        top,
        right,
        bottom: top + h,
    };
    let surface = IconSurface {
        high_contrast: colors.high_contrast,
        light_surface: matches!(ui.theme, ThemeMode::Light),
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            FIND_TITLE,
            13.0,
            500,
            line(y, 38.0, left),
            colors.text_primary,
            0,
        )?;
        let id = HitId::Account(w_idx, AccountHit::FeedDismiss);
        let hovered = ui.hovered.as_ref() == Some(&id);
        let rect = page.button_right(right, y, 38.0, "取消", ButtonKind::Normal, hovered)?;
        ui.hits.push(HitZone { id, rect });
        let field = D2D_RECT_F {
            left,
            top: y + 38.0,
            right,
            bottom: y + 38.0 + FIELD_BOX_H,
        };
        let id = HitId::Account(w_idx, AccountHit::FeedField);
        let on = (page.ctx, page.dwrite(), colors);
        paint_field_box(on, ui, id, (typed, FIND_LABEL), field)?;
        let mut top = y + FIND_HEAD_H;
        if found.is_empty() {
            let text = "沒有符合的服務";
            let rect = line(top, FIND_ROW_H, left);
            let color = colors.text_secondary;
            draw_ui_text(page.ctx, page.dwrite(), text, 13.0, 400, rect, color, 0)?;
            ui.info_zones.push(a11y::InfoZone {
                key: format!("w{w_idx}:account:find-none"),
                name: text.to_string(),
                help: String::new(),
                rect: to_focus(rect),
                live: true,
            });
        }
        let columns = find_columns(page);
        #[allow(clippy::cast_precision_loss)]
        let cell_w = (page.x1 - page.x0 - 12.0) / columns as f32;
        for (title, services) in found {
            let rect = D2D_RECT_F {
                top: top + 8.0,
                ..line(top, FIND_TITLE_H, left)
            };
            let color = colors.text_secondary;
            draw_ui_text(page.ctx, page.dwrite(), title, 11.0, 500, rect, color, 0)?;
            top += FIND_TITLE_H;
            for (at, service) in services.iter().enumerate() {
                let id = HitId::Account(w_idx, AccountHit::Pick(service.id.to_string()));
                #[allow(clippy::cast_precision_loss)]
                let cell_l = page.x0 + 6.0 + cell_w * (at % columns) as f32;
                let rect = D2D_RECT_F {
                    left: cell_l,
                    top,
                    right: cell_l + cell_w,
                    bottom: top + FIND_ROW_H,
                };
                let left = cell_l + CARD_PAD - 6.0;
                if ui.hovered.as_ref() == Some(&id) {
                    let rr = D2D1_ROUNDED_RECT {
                        rect,
                        radiusX: dropdown::BUTTON_RADIUS,
                        radiusY: dropdown::BUTTON_RADIUS,
                    };
                    page.ctx.FillRoundedRectangle(
                        &raw const rr,
                        &solid(page.ctx, colors.control_hover)?,
                    );
                }
                let mid = top + FIND_ROW_H * 0.5;
                let icon = D2D_RECT_F {
                    left,
                    top: mid - ICON * 0.5,
                    right: left + ICON,
                    bottom: mid + ICON * 0.5,
                };
                let _ = draw_vector_icon_on(
                    page.ctx,
                    page.gpu,
                    page.stroke,
                    service_icon(service),
                    icon,
                    mark_ink(colors),
                    surface,
                );
                draw_ui_text(
                    page.ctx,
                    page.dwrite(),
                    service.name,
                    13.0,
                    400,
                    D2D_RECT_F {
                        left: left + ICON + 10.0,
                        right: rect.right - 6.0,
                        ..rect
                    },
                    colors.text_primary,
                    0,
                )?;
                ui.hits.push(HitZone { id, rect });
                if at % columns + 1 == columns || at + 1 == services.len() {
                    top += FIND_ROW_H;
                }
            }
        }
    }
    Ok(())
}

unsafe fn paint_step_field(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    step: &AddStep,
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
        let id = HitId::Account(w_idx, AccountHit::FeedField);
        let on = (page.ctx, page.dwrite(), colors);
        paint_field_box(on, ui, id, (&step.text, ""), rect)
    }
}

/// 步驟與金鑰工作表的輸入框；訂閱網址遮罩，搜尋文字照樣顯示（金鑰的草稿本來就只有圓點）。
pub(super) unsafe fn paint_field_box(
    (ctx, dwrite, colors): (&ID2D1DeviceContext, &IDWriteFactory, &ManagerColors),
    ui: &mut ManagerUiState,
    id: HitId,
    (text, hint): (&str, &str),
    rect: D2D_RECT_F,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: 7.0,
            radiusY: 7.0,
        };
        let fill = gallery_paint::search_fill(colors);
        ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, fill)?);
        let edit = ui
            .inline_edit
            .as_mut()
            .filter(|e| is_step_edit(e) || is_key_edit(e));
        let (stroke, width) = if edit.is_some() {
            (colors.accent_ui, 1.5)
        } else {
            (colors.control_border, 1.0)
        };
        stroke_inset_rounded(ctx, rect, 7.0, stroke, width)?;
        let value = match edit {
            Some(edit) => {
                edit.field_rect = Some(to_focus(rect));
                edit.draft.clone()
            }
            None => text.to_string(),
        };
        // 原生輸入欄顯示中的那一格由它自己畫
        let native = ui.inline_visible && ui.inline_hwnd != 0;
        let empty = value.is_empty();
        if !(native || empty && hint.is_empty()) {
            let shown = match (hint.is_empty(), empty) {
                (true, _) => "•".repeat(value.chars().count().clamp(8, 20)),
                (false, true) => hint.to_string(),
                (false, false) => value,
            };
            draw_ui_text(
                ctx,
                dwrite,
                &shown,
                13.0,
                400,
                D2D_RECT_F {
                    left: rect.left + inline_field::INLINE_TEXT_INSET_X,
                    right: rect.right - inline_field::INLINE_TEXT_INSET_X,
                    ..rect
                },
                if empty {
                    colors.text_muted
                } else {
                    colors.text_primary
                },
                0,
            )?;
        }
        ui.hits.push(HitZone { id, rect });
    }
    Ok(())
}

/// 確認工作表的寬度。
pub(super) const CONFIRM_W: f32 = 400.0;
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
pub(super) fn sheet_text(ui: &ManagerUiState) -> Option<(String, String)> {
    let confirm = ui.accounts.confirm.as_ref();
    let key = ui.accounts.key.as_ref();
    key.map(KeySheet::spoken)
        .or_else(|| confirm.map(|c| (c.title.clone(), c.body.clone())))
}

/// 控制項識別碼。
pub(super) fn hit_key(w_idx: usize, hit: &AccountHit) -> String {
    let part = match hit {
        AccountHit::More(row) => format!("{}:more", row_key(row)),
        AccountHit::Add => "add".to_string(),
        AccountHit::Pick(id) => format!("pick:{id}"),
        AccountHit::SignIn(id) => format!("{id}:signin"),
        AccountHit::Cancel(id) => format!("{id}:cancel"),
        AccountHit::Reopen(id) => format!("{id}:reopen"),
        AccountHit::UseLocal(id) => format!("{id}:use-local"),
        AccountHit::OpenTerminal(id) => format!("{id}:terminal"),
        AccountHit::Recheck(id) => format!("{id}:recheck"),
        AccountHit::PickProgram(id) => format!("{}:pick", id.as_deref().unwrap_or("local")),
        AccountHit::CopyDiagnostics => "diagnostics".to_string(),
        AccountHit::StatusLine => "status-line".to_string(),
        AccountHit::CopyCode(id) => format!("{id}:copy"),
        AccountHit::KeyField => return "account-sheet:key".to_string(),
        AccountHit::KeyPage => return "account-sheet:key-page".to_string(),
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
#[allow(clippy::too_many_lines)] // 每種按鈕一段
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
            let models = all_rows(&ui.accounts.view, group_of(entry)?, entry);
            let model = models.iter().find(|m| m.row == *row)?;
            Some((
                format!("{}：更多動作", model.name),
                model.status_text(),
                true,
            ))
        }
        AccountHit::Add if entry.is_some_and(|e| e.manifest.widget.id == AI_PACKAGE) => {
            button(FIND_TITLE.to_string(), "搜尋並選擇要加入的服務")
        }
        AccountHit::Pick(id) => {
            let service = account_services::group_for(&entry?.manifest)?.service(id)?;
            button(format!("加入 {}", service.name), "")
        }
        AccountHit::Add if entry.is_some_and(|e| e.manifest.widget.id == AI_PACKAGE) => {
            button(FIND_TITLE.to_string(), "")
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
            let view = &ui.accounts.view;
            let program = &view.local_source(id)?.program;
            if view.status(AI_PACKAGE, id) == ManagerAccountState::NotLinked {
                return button(
                    format!("{name}：{SHOW_USAGE}"),
                    &format!("執行這台電腦上的 {program} 讀取用量，不必另外登入"),
                );
            }
            button(
                format!("{name}：改用 {program}"),
                &format!("改從這台電腦上的 {program} 讀取用量，保留登入"),
            )
        }
        AccountHit::OpenTerminal(id) => {
            let program = &ui.accounts.view.local_source(id)?.program;
            button(
                format!("在終端機登入 {program}"),
                "開啟終端機執行它自己的登入，DeskKit 不讀取內容",
            )
        }
        AccountHit::Recheck(id) => {
            let program = &ui.accounts.view.local_source(id)?.program;
            button(format!("{program}：我登入好了"), "再讀取一次用量")
        }
        AccountHit::PickProgram(_) => button(PICK_PROGRAM.to_string(), "選擇已安裝的程式檔案"),
        AccountHit::CopyDiagnostics => {
            button("複製診斷資料".to_string(), "不含帳號、權杖與程式輸出的內容")
        }
        AccountHit::StatusLine => {
            let on = matches!(
                ui.accounts.view.status_line.state,
                ManagerStatusLineState::On | ManagerStatusLineState::Moved
            );
            let verb = if on { "關閉" } else { "開啟" };
            button(
                format!("{STATUS_LINE_TITLE}：{verb}"),
                if on {
                    "還原 Claude Code 的設定"
                } else {
                    "先顯示會修改什麼"
                },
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
            let step = ui.accounts.step.as_ref()?;
            let empty = step.text.is_empty();
            button(
                format!("{}：編輯", step.kind.field_label()),
                if empty { "未填" } else { "已填" },
            )
        }
        AccountHit::FeedAdd => button("加入".to_string(), "加入這個訂閱網址"),
        AccountHit::FeedDismiss => button("取消".to_string(), "不加入，回到帳號清單"),
        AccountHit::KeyField => {
            // 內容不朗讀，只說有沒有填
            let edit = ui.inline_edit.as_ref();
            let empty = edit.is_none_or(|e| e.draft.is_empty());
            button(
                "API 金鑰：編輯".to_string(),
                if empty { "未填" } else { "已填" },
            )
        }
        AccountHit::KeyPage => button("在瀏覽器建立金鑰".to_string(), "開啟服務的網站"),
        AccountHit::Confirm(accept) if ui.accounts.key.is_some() => button(
            if *accept { "加入" } else { "取消" }.to_string(),
            if *accept { "檢查並保存金鑰" } else { "" },
        ),
        AccountHit::Confirm(false) => button(
            ui.accounts.confirm.as_ref()?.dismiss_label().to_string(),
            "",
        ),
        AccountHit::Confirm(true) => {
            let confirm = ui.accounts.confirm.as_ref()?;
            let help = match confirm.kind {
                ConfirmKind::SignIn(_) => "開啟瀏覽器登入",
                ConfirmKind::StatusLine => "修改 Claude Code 的設定檔",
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
    /// 開啟「加入其他服務」的清單，並輸入這段搜尋文字
    pub find: Option<String>,
    /// 開啟選單：`"add"`，或要開啟「⋯」的服務識別碼
    pub menu: Option<String>,
    /// 顯示登出這個服務的確認工作表
    pub confirm: Option<String>,
    /// 顯示這個服務的登入前說明
    pub notice: Option<String>,
    /// 顯示「關於這個登入」
    pub about: Option<String>,
    /// 開啟貼上金鑰的工作表
    pub key: Option<ManagerPreviewKey>,
    /// 顯示解除安裝這個小工具的確認工作表
    pub uninstall: bool,
    /// 顯示修改 Claude Code 狀態列的確認工作表
    pub status_line: bool,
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
    let feed = preview.feed.then(|| (StepKind::Feed, String::new()));
    let find = preview.find.clone().map(|text| (StepKind::Find, text));
    if let Some((kind, text)) = feed.or(find) {
        let mut step = new_step(&entry, kind);
        step.text = text;
        ui.inline_edit = Some(step_edit(w_idx, &step));
        ui.accounts.step = Some(step);
    }
    for (id, about) in [(&preview.notice, false), (&preview.about, true)] {
        if let Some(service) = id.as_deref().and_then(|id| group.service(id)) {
            ui.accounts.confirm = build_notice(&entry, service, about, AccountHit::Add);
        }
    }
    if let Some(change) =
        (preview.view.status_line.preview.as_ref()).filter(|_| preview.status_line)
    {
        ui.accounts.confirm = Some(build_status_line(&entry.instance_key, change));
    }
    if let Some(key) = &preview.key {
        super::key_sheet::apply_preview(ui, w_idx, key);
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
    let mut below = bottom + room - ui.window_height_dip;
    // 尋找服務的清單比視窗高：從輸入框開始看
    let field = ui
        .hits
        .iter()
        .find(|z| matches!(z.id, HitId::Account(_, AccountHit::FeedField)));
    if let Some(field) = field.filter(|_| preview.find.is_some()) {
        below = below.min(field.rect.top - 150.0);
    }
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
