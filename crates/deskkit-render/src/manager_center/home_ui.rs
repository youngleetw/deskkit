//! 家庭小工具設定頁的「裝置」與「場景」清單：加入、命名、分房間、移除，以及這張卡片要顯示哪些。
//!
//! - 內容由宿主以 [`ManagerHostEvent::QueryHome`] 提供；操作以 [`ManagerHomeCommand`] 送回宿主。這裡不連線、不讀檔。
//! - Token 只從輸入欄經 [`HomeToken`] 交給宿主一次：畫面一律遮罩、不朗讀，也不出現在除錯輸出。
//! - 掃描區域網路與取得完整功能（會把型號送到外部網站）都只在使用者選擇之後進行；後者先顯示說明。

#![allow(unsafe_code)] // Direct2D 繪圖邊界

use std::collections::BTreeSet;

use deskkit_common::{ColorRgba, ThemeMode};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_ELLIPSE, D2D1_ROUNDED_RECT};
use windows_numerics::Vector2;

use super::accounts::HomeAsk;
use super::{
    ButtonKind, CAPTION_LINE_H, CARD_PAD, CONTROL_H, GROUP_GAP, HitId, HitZone, InlineEditState,
    MANAGER_FIRST_WIDGET_TAB, ManagerColors, ManagerHostEvent, ManagerUiState, ManagerWidgetEntry,
    MenuEntry, MenuItem, MenuKind, MenuOwner, MenuPopover, PageCtx, ROW_H, ROW_H_CAPTION,
    WindowRuntime, a11y, draw_ui_paragraph_top, draw_ui_text, dropdown, gallery_paint,
    inline_field, measure_paragraph_lines, measure_ui_text, search_field, solid,
    stroke_inset_rounded,
};
use crate::RenderError;
use crate::focus::FocusRect;
use crate::icons::{IconSurface, draw_vector_icon_on, is_supported_icon};

/// 家庭小工具的套件 ID。
const PACKAGE: &str = "com.deskkit.home";
/// 這張卡片不顯示的裝置與場景（逗號分隔的本機編號；只有宿主使用）。
const HIDDEN_KEY: &str = "home_hidden";
/// 規格來自哪個網站（說明文字用）。
const SPEC_SITE: &str = "miot-spec.org";

/// 裝置目前的狀態（宿主提供）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ManagerHomeState {
    /// 還沒有結果
    #[default]
    Checking,
    /// 開著
    On,
    /// 關著
    Off,
    /// 有回應，但沒有電源開關（感測器）
    Online,
    /// 沒有回應
    Offline,
    /// Token 不正確或已變更
    TokenInvalid,
    /// 不支援這個型號
    Unsupported,
}

/// 一台裝置。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagerHomeDevice {
    /// 本機編號
    pub id: String,
    /// 名稱
    pub name: String,
    /// 房間；沒有時為空字串
    pub room: String,
    /// 種類（與圖示同名）
    pub kind: &'static str,
    /// 目前的狀態
    pub state: ManagerHomeState,
    /// 位址
    pub addr: String,
    /// 型號；裝置沒有回報時為空字串
    pub model: String,
    /// 只有基本功能，可以取得完整功能
    pub can_fetch: bool,
}

/// 一個場景。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagerHomeScene {
    /// 本機編號
    pub id: String,
    /// 名稱
    pub name: String,
    /// 圖示
    pub icon: &'static str,
}

/// 掃描到的一台。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagerHomeFound {
    /// 位址
    pub addr: String,
    /// 已經加入時的名稱
    pub known: Option<String>,
}

/// 掃描的進度。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ManagerHomeScan {
    /// 沒有掃描
    #[default]
    Idle,
    /// 掃描中
    Running,
    /// 結果
    Done(Vec<ManagerHomeFound>),
    /// 無法掃描的原因
    Failed(String),
}

/// 宿主正在做或剛做完的事。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ManagerHomeTask {
    /// 沒有
    #[default]
    Idle,
    /// 進行中（說明）
    Busy(String),
    /// 完成（說明）
    Done(String),
    /// 失敗（原因）
    Failed(String),
}

/// 家庭頁的內容（宿主提供）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagerHomeView {
    /// 清單已經讀好
    pub loaded: bool,
    /// 裝置，依房間與名稱排列
    pub devices: Vec<ManagerHomeDevice>,
    /// 場景
    pub scenes: Vec<ManagerHomeScene>,
    /// 掃描
    pub scan: ManagerHomeScan,
    /// 加入或下載
    pub task: ManagerHomeTask,
    /// 已經結束幾次加入或下載
    pub finished: u64,
}

/// 使用者輸入的 Token；除錯輸出不含內容。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct HomeToken(pub String);

impl std::fmt::Debug for HomeToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HomeToken(…)")
    }
}

/// 使用者的操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerHomeCommand {
    /// 掃描區域網路
    Scan,
    /// 收起掃描結果與訊息
    Dismiss,
    /// 加入裝置（同一台已經加入過時更新 Token 與位址）
    Add {
        /// 位址
        addr: String,
        /// Token
        token: HomeToken,
        /// 名稱；空白時由宿主命名
        name: String,
        /// 房間
        room: String,
    },
    /// 重新命名裝置
    Rename {
        /// 本機編號
        id: String,
        /// 名稱
        name: String,
    },
    /// 換房間
    Room {
        /// 本機編號
        id: String,
        /// 房間；空字串為沒有房間
        room: String,
    },
    /// 移除裝置（已確認）
    Remove(String),
    /// 取得完整功能（使用者已看過說明並同意送出型號）
    FetchSpec(String),
    /// 把這些裝置目前的狀態存成場景
    SaveScene {
        /// 名稱
        name: String,
        /// 裝置的本機編號
        devices: Vec<String>,
    },
    /// 重新命名場景
    RenameScene {
        /// 本機編號
        id: String,
        /// 名稱
        name: String,
    },
    /// 移除場景（已確認）
    RemoveScene(String),
}

/// 家庭頁的控制項。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeHit {
    /// 一台裝置的「⋯」
    Device(String),
    /// 一個場景的「⋯」
    Scene(String),
    /// 「新增裝置」
    Add,
    /// 「新增場景」
    AddScene,
    /// 加入掃描到的第 n 台
    AddFound(usize),
    /// 收起掃描結果
    CloseScan,
    /// 輸入步驟的第 n 個欄位
    Field(usize),
    /// 輸入步驟的主要按鈕
    Submit,
    /// 取消輸入步驟
    Cancel,
}

/// 選單屬於哪個控制項。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeMenu {
    /// 「新增裝置」
    Add,
    /// 裝置的「⋯」
    Device(String),
    /// 裝置的房間
    Room(String),
    /// 場景的「⋯」
    Scene(String),
}

/// 輸入步驟要做的事。
#[derive(Debug, Clone, PartialEq, Eq)]
enum StepKind {
    Add,
    Token(String),
    Rename(String),
    Room(String),
    SaveScene,
    RenameScene(String),
}

#[derive(Debug, Clone, Default)]
struct StepField {
    label: &'static str,
    placeholder: &'static str,
    value: String,
    secret: bool,
}

/// 頁面上的一個輸入步驟。
#[derive(Clone)]
struct HomeStep {
    instance_key: String,
    kind: StepKind,
    title: String,
    help: &'static str,
    fields: Vec<StepField>,
    submit: &'static str,
    message: Option<String>,
    /// 已送出：等宿主完成的次數超過這個數
    waiting: Option<u64>,
}

impl HomeStep {
    const fn is_scene(&self) -> bool {
        matches!(self.kind, StepKind::SaveScene | StepKind::RenameScene(_))
    }
}

/// 家庭頁的介面狀態。
#[derive(Clone, Default)]
pub(super) struct HomeUi {
    revision: Option<u64>,
    view: ManagerHomeView,
    step: Option<HomeStep>,
}

impl HomeUi {
    /// 離開頁面：收起步驟；下次進入時重新索取內容。
    pub(super) fn leave_page(&mut self) {
        self.step = None;
        self.revision = None;
    }
}

const STEP_EDIT: &str = "home:step:";
const ITEM_SCAN: &str = "scan";
const ITEM_ADDRESS: &str = "address";
const ITEM_SHOW: &str = "show";
const ITEM_RENAME: &str = "rename";
const ITEM_ROOM: &str = "room";
const ITEM_TOKEN: &str = "token";
const ITEM_FETCH: &str = "fetch";
const ITEM_REMOVE: &str = "remove";
const ITEM_NO_ROOM: &str = "none";
const ITEM_NEW_ROOM: &str = "new";
/// 現有房間的項目：前綴加上名稱。
const ITEM_IN_ROOM: &str = "in:";

/// 列內編輯屬於家庭頁的第幾個欄位。
pub(super) fn step_field(edit: &InlineEditState) -> Option<usize> {
    edit.key.strip_prefix(STEP_EDIT)?.parse().ok()
}

/// 這個小工具的設定頁要顯示家庭清單。
pub(super) fn is_home(entry: &ManagerWidgetEntry) -> bool {
    entry.manifest.widget.id == PACKAGE
}

fn hidden_ids(entry: &ManagerWidgetEntry) -> BTreeSet<String> {
    let raw = entry.config_values.get(HIDDEN_KEY);
    raw.map_or("", String::as_str)
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect()
}

/// 輸入步驟是否已不在頁面上。
pub(super) fn step_hidden(ui: &ManagerUiState) -> bool {
    ui.home.step.as_ref().is_none_or(|step| {
        !ui.widgets
            .iter()
            .any(|w| w.instance_key == step.instance_key && is_home(w))
    })
}

impl ManagerHomeView {
    fn device(&self, id: &str) -> Option<&ManagerHomeDevice> {
        self.devices.iter().find(|d| d.id == id)
    }

    fn scene(&self, id: &str) -> Option<&ManagerHomeScene> {
        self.scenes.iter().find(|s| s.id == id)
    }

    fn rooms(&self) -> BTreeSet<&str> {
        let rooms = self.devices.iter().map(|d| d.room.as_str());
        rooms.filter(|r| !r.is_empty()).collect()
    }

    /// 可以記下狀態的裝置。
    fn can_save_scene(&self) -> bool {
        self.devices
            .iter()
            .any(|d| matches!(d.state, ManagerHomeState::On | ManagerHomeState::Off))
    }
}

const fn state_text(state: ManagerHomeState) -> &'static str {
    match state {
        ManagerHomeState::Checking => "連線中…",
        ManagerHomeState::On => "開啟",
        ManagerHomeState::Off => "關閉",
        ManagerHomeState::Online => "已連線",
        ManagerHomeState::Offline => "離線",
        ManagerHomeState::TokenInvalid => "需要新的 Token",
        ManagerHomeState::Unsupported => "不支援",
    }
}

fn state_color(state: ManagerHomeState, colors: &ManagerColors) -> ColorRgba {
    match state {
        ManagerHomeState::On | ManagerHomeState::Online => colors.status_on,
        ManagerHomeState::TokenInvalid => colors.danger_text,
        ManagerHomeState::Checking
        | ManagerHomeState::Off
        | ManagerHomeState::Offline
        | ManagerHomeState::Unsupported => colors.text_muted,
    }
}

fn icon_or(name: &'static str, fallback: &'static str) -> &'static str {
    if is_supported_icon(name) {
        name
    } else {
        fallback
    }
}

// ── 選單 ─────────────────────────────────────────────────────────────────────

fn device_entries(
    view: &ManagerHomeView,
    entry: &ManagerWidgetEntry,
    device: &ManagerHomeDevice,
) -> Vec<MenuEntry> {
    let item = |id: &str, label: &str| MenuEntry::Item(MenuItem::new(id, label));
    let mut out = vec![
        show_entry(entry, &device.id),
        item(ITEM_RENAME, "重新命名…"),
        item(ITEM_ROOM, "房間…"),
        item(ITEM_TOKEN, "貼上新的 Token…"),
    ];
    if device.can_fetch {
        out.push(MenuEntry::Item(MenuItem {
            disabled: matches!(view.task, ManagerHomeTask::Busy(_)),
            ..MenuItem::new(ITEM_FETCH, "取得完整功能…")
        }));
    }
    out.extend(remove_entries());
    out
}

fn show_entry(entry: &ManagerWidgetEntry, id: &str) -> MenuEntry {
    MenuEntry::Item(MenuItem {
        checked: !hidden_ids(entry).contains(id),
        toggle: true,
        ..MenuItem::new(ITEM_SHOW, "顯示在這張卡片上")
    })
}

fn remove_entries() -> [MenuEntry; 2] {
    [
        MenuEntry::Separator,
        MenuEntry::Item(MenuItem {
            destructive: true,
            ..MenuItem::new(ITEM_REMOVE, "移除…")
        }),
    ]
}

fn room_entries(view: &ManagerHomeView, device: &ManagerHomeDevice) -> Vec<MenuEntry> {
    let mut out = vec![MenuEntry::Item(MenuItem {
        checked: device.room.is_empty(),
        ..MenuItem::new(ITEM_NO_ROOM, "沒有房間")
    })];
    out.extend(view.rooms().into_iter().map(|room| {
        MenuEntry::Item(MenuItem {
            checked: device.room == room,
            ..MenuItem::new(format!("{ITEM_IN_ROOM}{room}"), room)
        })
    }));
    out.push(MenuEntry::Separator);
    out.push(MenuEntry::Item(MenuItem::new(ITEM_NEW_ROOM, "新增房間…")));
    out
}

fn build_menu(ui: &ManagerUiState, w_idx: usize, target: &HomeMenu) -> Option<MenuPopover> {
    let entry = ui.widgets.get(w_idx).filter(|e| is_home(e))?;
    let view = &ui.home.view;
    let (anchor, name, entries) = match target {
        HomeMenu::Add => (
            HomeHit::Add,
            "新增裝置".to_string(),
            vec![
                MenuEntry::Item(MenuItem {
                    description: "只在你選擇時找一次，不會自動掃描".to_string(),
                    disabled: view.scan == ManagerHomeScan::Running,
                    ..MenuItem::new(ITEM_SCAN, "尋找家裡的裝置")
                }),
                MenuEntry::Item(MenuItem {
                    description: "已經知道裝置的 IP 位址".to_string(),
                    ..MenuItem::new(ITEM_ADDRESS, "輸入位址…")
                }),
            ],
        ),
        HomeMenu::Device(id) => {
            let device = view.device(id)?;
            (
                HomeHit::Device(id.clone()),
                device.name.clone(),
                device_entries(view, entry, device),
            )
        }
        HomeMenu::Room(id) => {
            let device = view.device(id)?;
            (
                HomeHit::Device(id.clone()),
                format!("{}的房間", device.name),
                room_entries(view, device),
            )
        }
        HomeMenu::Scene(id) => {
            let mut entries = vec![
                show_entry(entry, id),
                MenuEntry::Item(MenuItem::new(ITEM_RENAME, "重新命名…")),
            ];
            entries.extend(remove_entries());
            (
                HomeHit::Scene(id.clone()),
                view.scene(id)?.name.clone(),
                entries,
            )
        }
    };
    let kind = if matches!(target, HomeMenu::Room(_)) {
        MenuKind::Choice
    } else {
        MenuKind::Commands
    };
    Some(MenuPopover::new(
        MenuOwner::Home(w_idx, target.clone()),
        HitId::Home(w_idx, anchor),
        name,
        kind,
        entries,
    ))
}

// ── 輸入步驟 ─────────────────────────────────────────────────────────────────

const TOKEN_HELP: &str =
    "Token 是米家裝置在區域網路使用的金鑰（32 個字元）。只會加密存在這台電腦，不會傳到網路上。";

fn build_step(
    ui: &ManagerUiState,
    entry: &ManagerWidgetEntry,
    kind: StepKind,
    addr: &str,
) -> Option<HomeStep> {
    let view = &ui.home.view;
    let name_field = |value: &str| StepField {
        label: "名稱",
        value: value.to_string(),
        ..StepField::default()
    };
    let address = |value: &str| StepField {
        label: "位址",
        placeholder: "例如 192.168.1.20",
        value: value.to_string(),
        ..StepField::default()
    };
    let token = || StepField {
        label: "Token",
        placeholder: "32 個 0–9、a–f 的字元",
        secret: true,
        ..StepField::default()
    };
    let room = |value: &str| StepField {
        label: "房間",
        placeholder: "例如 客廳",
        value: value.to_string(),
        ..StepField::default()
    };
    let (title, help, fields, submit) = match &kind {
        StepKind::Add => (
            "新增裝置".to_string(),
            TOKEN_HELP,
            vec![address(addr), token(), name_field(""), room("")],
            "加入",
        ),
        StepKind::Token(id) => {
            let device = view.device(id)?;
            (
                format!("「{}」的新 Token", device.name),
                "重設或重新配對裝置之後，Token 會改變。",
                vec![address(&device.addr), token()],
                "更新",
            )
        }
        StepKind::Rename(id) => (
            "重新命名裝置".to_string(),
            "",
            vec![name_field(&view.device(id)?.name)],
            "儲存",
        ),
        StepKind::Room(id) => (
            format!("「{}」的房間", view.device(id)?.name),
            "",
            vec![room("")],
            "儲存",
        ),
        StepKind::SaveScene => (
            "新增場景".to_string(),
            "記下這張卡片上每一台裝置現在的開關、亮度等狀態，之後按一下就能回到這樣。",
            vec![StepField {
                placeholder: "例如 睡前",
                ..name_field("")
            }],
            "儲存",
        ),
        StepKind::RenameScene(id) => (
            "重新命名場景".to_string(),
            "",
            vec![name_field(&view.scene(id)?.name)],
            "儲存",
        ),
    };
    Some(HomeStep {
        instance_key: entry.instance_key.clone(),
        kind,
        title,
        help,
        fields,
        submit,
        message: None,
        waiting: None,
    })
}

fn field_edit(w_idx: usize, index: usize, field: &StepField) -> InlineEditState {
    InlineEditState {
        w_idx,
        key: format!("{STEP_EDIT}{index}"),
        sensitive: field.secret,
        revealed: false,
        draft: field.value.clone(),
        field_rect: None,
        scene: None,
    }
}

impl WindowRuntime<'_, '_> {
    /// 目前開著的是家庭小工具的設定頁。
    fn home_page(&self) -> Option<usize> {
        let w_idx = self.ui.active_tab.checked_sub(MANAGER_FIRST_WIDGET_TAB)?;
        self.ui
            .widgets
            .get(w_idx)
            .filter(|e| is_home(e))
            .map(|_| w_idx)
    }

    /// 向宿主查詢家庭頁的內容；有變化時回傳 `true`（需要重繪）。不在這一頁時告訴宿主沒有人在看。
    pub(super) fn poll_home(&mut self, hwnd: HWND) -> bool {
        let seen = self.home_page().map(|_| self.ui.home.revision);
        let mut fresh: Option<(u64, ManagerHomeView)> = None;
        let _ = (self.on_event)(ManagerHostEvent::QueryHome(seen, &mut fresh));
        let mut changed = false;
        if let Some((revision, view)) = fresh {
            self.ui.home.revision = Some(revision);
            changed = self.ui.home.view != view;
            self.ui.home.view = view;
        }
        if self.ui.home.step.is_some() && step_hidden(&self.ui) {
            self.close_home_step(hwnd);
            changed = true;
        }
        if changed {
            self.settle_home_step(hwnd);
            self.refresh_home_menu();
        }
        changed
    }

    /// 送出的加入有了結果：成功時收起步驟，失敗時把原因寫在步驟裡。
    fn settle_home_step(&mut self, hwnd: HWND) {
        let view = &self.ui.home.view;
        let Some(step) = self.ui.home.step.as_mut() else {
            return;
        };
        if step.waiting.is_none_or(|sent| view.finished <= sent) {
            return;
        }
        step.waiting = None;
        if let ManagerHomeTask::Failed(reason) = &view.task {
            step.message = Some(reason.clone());
        } else {
            self.close_home_step(hwnd);
        }
    }

    /// 選單開著時內容改變：換成新的項目。
    fn refresh_home_menu(&mut self) {
        let Some(MenuOwner::Home(w_idx, target)) = self.ui.menu.as_ref().map(|m| m.owner.clone())
        else {
            return;
        };
        let fresh = build_menu(&self.ui, w_idx, &target);
        match (self.ui.menu.as_mut(), fresh) {
            (Some(menu), Some(fresh)) if menu.entries != fresh.entries => {
                menu.replace_entries(fresh.entries);
                self.ui.sync_menu_focus();
            }
            (Some(_), None) => {
                self.ui.close_menu();
            }
            _ => {}
        }
    }

    /// 送出操作；宿主不接受時回傳原因。
    fn send_home(&mut self, command: ManagerHomeCommand) -> Result<(), String> {
        let mut problem: Option<String> = None;
        let _ = (self.on_event)(ManagerHostEvent::HomeCommand(command, &mut problem));
        problem.map_or(Ok(()), Err)
    }

    fn open_home_menu(&mut self, hwnd: HWND, w_idx: usize, target: &HomeMenu) {
        if let Some(menu) = build_menu(&self.ui, w_idx, target) {
            self.open_menu(hwnd, menu);
        }
    }

    /// 家庭頁的點擊。
    pub(super) fn handle_home_click(&mut self, hwnd: HWND, w_idx: usize, hit: HomeHit) {
        let anchor = HitId::Home(w_idx, hit.clone());
        if self.ui.menu.as_ref().is_some_and(|m| m.anchor == anchor) {
            self.ui.close_menu();
            return;
        }
        match hit {
            HomeHit::Add => self.open_home_menu(hwnd, w_idx, &HomeMenu::Add),
            HomeHit::Device(id) => self.open_home_menu(hwnd, w_idx, &HomeMenu::Device(id)),
            HomeHit::Scene(id) => self.open_home_menu(hwnd, w_idx, &HomeMenu::Scene(id)),
            HomeHit::AddScene => self.open_home_step(hwnd, w_idx, StepKind::SaveScene, ""),
            HomeHit::AddFound(index) => {
                let ManagerHomeScan::Done(found) = &self.ui.home.view.scan else {
                    return;
                };
                if let Some(addr) = found.get(index).map(|f| f.addr.clone()) {
                    self.open_home_step(hwnd, w_idx, StepKind::Add, &addr);
                }
            }
            HomeHit::CloseScan => {
                let _ = self.send_home(ManagerHomeCommand::Dismiss);
                let key = a11y::hit_key(&HitId::Home(w_idx, HomeHit::Add));
                self.ui.focus.set(Some(key));
            }
            HomeHit::Field(index) => self.open_home_field(hwnd, index),
            HomeHit::Submit => self.submit_home_step(hwnd),
            HomeHit::Cancel => self.close_home_step(hwnd),
        }
        let _ = self.poll_home(hwnd);
    }

    /// 選單選定項目。
    pub(super) fn home_menu_picked(
        &mut self,
        hwnd: HWND,
        w_idx: usize,
        target: &HomeMenu,
        id: &str,
    ) {
        match (target, id) {
            (HomeMenu::Add, ITEM_SCAN) => {
                let _ = self.send_home(ManagerHomeCommand::Scan);
            }
            (HomeMenu::Add, _) => self.open_home_step(hwnd, w_idx, StepKind::Add, ""),
            (HomeMenu::Device(item) | HomeMenu::Scene(item), ITEM_SHOW) => {
                self.toggle_home_item(w_idx, item);
            }
            (HomeMenu::Device(item), ITEM_ROOM) => {
                self.open_home_menu(hwnd, w_idx, &HomeMenu::Room(item.clone()));
            }
            (HomeMenu::Device(item), ITEM_RENAME) => {
                self.open_home_step(hwnd, w_idx, StepKind::Rename(item.clone()), "");
            }
            (HomeMenu::Device(item), ITEM_TOKEN) => {
                self.open_home_step(hwnd, w_idx, StepKind::Token(item.clone()), "");
            }
            (HomeMenu::Device(item), ITEM_FETCH) => {
                self.ask_home(w_idx, HomeAsk::FetchSpec(item.clone()));
            }
            (HomeMenu::Device(item), ITEM_REMOVE) => {
                self.ask_home(w_idx, HomeAsk::RemoveDevice(item.clone()));
            }
            (HomeMenu::Scene(item), ITEM_RENAME) => {
                self.open_home_step(hwnd, w_idx, StepKind::RenameScene(item.clone()), "");
            }
            (HomeMenu::Scene(item), ITEM_REMOVE) => {
                self.ask_home(w_idx, HomeAsk::RemoveScene(item.clone()));
            }
            (HomeMenu::Room(item), ITEM_NEW_ROOM) => {
                self.open_home_step(hwnd, w_idx, StepKind::Room(item.clone()), "");
            }
            (HomeMenu::Room(item), choice) => {
                let _ = self.send_home(ManagerHomeCommand::Room {
                    id: item.clone(),
                    room: choice
                        .strip_prefix(ITEM_IN_ROOM)
                        .unwrap_or_default()
                        .to_string(),
                });
            }
            _ => {}
        }
        let _ = self.poll_home(hwnd);
        self.after_input(hwnd);
    }

    fn toggle_home_item(&mut self, w_idx: usize, id: &str) {
        let Some(entry) = self.ui.widgets.get(w_idx) else {
            return;
        };
        let mut hidden = hidden_ids(entry);
        if !hidden.remove(id) {
            hidden.insert(id.to_string());
        }
        // 已經移除的裝置與場景不留在設定裡
        let view = &self.ui.home.view;
        hidden.retain(|id| view.device(id).is_some() || view.scene(id).is_some());
        let value = hidden.into_iter().collect::<Vec<_>>().join(",");
        self.set_account_config(w_idx, HIDDEN_KEY, value);
        self.emit_live_change();
    }

    fn ask_home(&mut self, w_idx: usize, ask: HomeAsk) {
        let Some(entry) = self.ui.widgets.get(w_idx) else {
            return;
        };
        if let Some((title, body, button)) = ask_text(&self.ui.home.view, &ask) {
            let key = entry.instance_key.clone();
            self.ui.accounts.ask_home(key, ask, title, body, button);
        }
    }

    /// 確認工作表的結果。
    pub(super) fn home_answered(
        &mut self,
        hwnd: HWND,
        instance_key: &str,
        ask: HomeAsk,
        accept: bool,
    ) {
        let position = |w: &ManagerWidgetEntry| w.instance_key == instance_key;
        let Some(w_idx) = self.ui.widgets.iter().position(position) else {
            return;
        };
        let origin = match (&ask, accept) {
            (HomeAsk::RemoveDevice(_), true) => HomeHit::Add,
            (HomeAsk::RemoveScene(_), true) => HomeHit::AddScene,
            (HomeAsk::RemoveDevice(id) | HomeAsk::FetchSpec(id), _) => HomeHit::Device(id.clone()),
            (HomeAsk::RemoveScene(id), false) => HomeHit::Scene(id.clone()),
        };
        let key = a11y::hit_key(&HitId::Home(w_idx, origin));
        self.ui.focus.set(Some(key));
        if accept {
            let _ = self.send_home(match ask {
                HomeAsk::RemoveDevice(id) => ManagerHomeCommand::Remove(id),
                HomeAsk::RemoveScene(id) => ManagerHomeCommand::RemoveScene(id),
                HomeAsk::FetchSpec(id) => ManagerHomeCommand::FetchSpec(id),
            });
            let _ = self.poll_home(hwnd);
        }
    }

    fn open_home_step(&mut self, hwnd: HWND, w_idx: usize, kind: StepKind, addr: &str) {
        let Some(entry) = self.ui.widgets.get(w_idx) else {
            return;
        };
        let Some(step) = build_step(&self.ui, entry, kind, addr) else {
            return;
        };
        self.cancel_inline_edit(hwnd);
        // 第一個還沒填的欄位
        let first = step.fields.iter().position(|f| f.value.is_empty());
        self.ui.home.step = Some(step);
        self.open_home_field(hwnd, first.unwrap_or(0));
    }

    fn home_step_widget(&self) -> Option<usize> {
        let step = self.ui.home.step.as_ref()?;
        self.ui
            .widgets
            .iter()
            .position(|w| w.instance_key == step.instance_key)
    }

    fn open_home_field(&mut self, hwnd: HWND, index: usize) {
        self.stash_home_draft();
        let Some(w_idx) = self.home_step_widget() else {
            return;
        };
        let step = self.ui.home.step.as_ref();
        // 等待結果時不能修改
        let Some(field) = step
            .filter(|s| s.waiting.is_none())
            .and_then(|s| s.fields.get(index))
            .cloned()
        else {
            return;
        };
        let edit = field_edit(w_idx, index, &field);
        self.begin_inline_edit(hwnd, edit, field.label, field.placeholder);
    }

    /// 把輸入中的內容收回步驟。
    pub(super) fn stash_home_draft(&mut self) {
        let Some(edit) = self.ui.inline_edit.as_ref() else {
            return;
        };
        let Some(index) = step_field(edit) else {
            return;
        };
        let text = self
            .inline_field
            .as_ref()
            .map_or_else(|| edit.draft.clone(), inline_field::InlineTextField::text);
        let step = self.ui.home.step.as_mut();
        if let Some(field) = step.and_then(|s| s.fields.get_mut(index)) {
            field.value = text.trim().to_string();
        }
    }

    /// 在輸入欄按 Tab：移到下一個或前一個欄位，最後是按鈕。
    pub(super) fn tab_home_field(&mut self, hwnd: HWND, index: usize, backward: bool) {
        self.stash_home_draft();
        let count = self.ui.home.step.as_ref().map_or(0, |s| s.fields.len());
        let next = if backward {
            index.checked_sub(1)
        } else {
            Some(index + 1)
        };
        if let Some(next) = next.filter(|n| *n < count) {
            self.open_home_field(hwnd, next);
            return;
        }
        search_field::focus_window(hwnd);
        let Some(w_idx) = self.home_step_widget() else {
            return;
        };
        let key = |hit: HomeHit| a11y::hit_key(&HitId::Home(w_idx, hit));
        if backward {
            self.ui.focus.set(Some(key(HomeHit::Field(0))));
            self.handle_nav_key(hwnd, super::NavKey::Tab { shift: true }, false);
        } else {
            self.move_focus(hwnd, Some(key(HomeHit::Cancel)));
        }
    }

    /// 收起輸入步驟（沒有送出的內容不保留）。
    pub(super) fn close_home_step(&mut self, hwnd: HWND) {
        let w_idx = self.home_step_widget();
        let Some(step) = self.ui.home.step.take() else {
            return;
        };
        let editing = self.ui.inline_edit.as_ref();
        if editing.and_then(step_field).is_some() {
            self.cancel_inline_edit(hwnd);
        }
        if let Some(w_idx) = w_idx {
            let hit = match &step.kind {
                StepKind::Add => HomeHit::Add,
                StepKind::SaveScene => HomeHit::AddScene,
                StepKind::Token(id) | StepKind::Rename(id) | StepKind::Room(id) => {
                    HomeHit::Device(id.clone())
                }
                StepKind::RenameScene(id) => HomeHit::Scene(id.clone()),
            };
            let key = a11y::hit_key(&HitId::Home(w_idx, hit));
            self.ui.focus.set(Some(key));
        }
    }

    /// Esc：收起輸入步驟；沒有開啟時回傳 `false`。
    pub(super) fn escape_home(&mut self, hwnd: HWND) -> bool {
        let open = self.ui.home.step.is_some();
        self.close_home_step(hwnd);
        open
    }

    /// 主要按鈕或在輸入欄按 Enter。
    pub(super) fn submit_home_step(&mut self, hwnd: HWND) {
        self.stash_home_draft();
        let hidden = self
            .home_step_widget()
            .and_then(|w| self.ui.widgets.get(w))
            .map(hidden_ids)
            .unwrap_or_default();
        let view = &self.ui.home.view;
        let finished = view.finished;
        let Some(step) = self.ui.home.step.as_ref().filter(|s| s.waiting.is_none()) else {
            return;
        };
        let value = |i: usize| step.fields.get(i).map_or("", |f| f.value.as_str());
        // 依序填：跳到第一個必填而還沒填的欄位
        let required = match step.kind {
            StepKind::Add | StepKind::Token(_) => 2,
            _ => 1,
        };
        if let Some(empty) = (0..required).find(|i| value(*i).is_empty()) {
            self.open_home_field(hwnd, empty);
            return;
        }
        let text = |i: usize| value(i).to_string();
        let command = match &step.kind {
            StepKind::Add | StepKind::Token(_) => ManagerHomeCommand::Add {
                addr: text(0),
                token: HomeToken(text(1)),
                name: text(2),
                room: text(3),
            },
            StepKind::Rename(id) => ManagerHomeCommand::Rename {
                id: id.clone(),
                name: text(0),
            },
            StepKind::Room(id) => ManagerHomeCommand::Room {
                id: id.clone(),
                room: text(0),
            },
            StepKind::SaveScene => ManagerHomeCommand::SaveScene {
                name: text(0),
                devices: view
                    .devices
                    .iter()
                    .map(|d| d.id.clone())
                    .filter(|id| !hidden.contains(id))
                    .collect(),
            },
            StepKind::RenameScene(id) => ManagerHomeCommand::RenameScene {
                id: id.clone(),
                name: text(0),
            },
        };
        let waits = matches!(command, ManagerHomeCommand::Add { .. });
        let sent = self.send_home(command);
        let Some(step) = self.ui.home.step.as_mut() else {
            return;
        };
        match sent {
            Err(reason) => step.message = Some(reason),
            Ok(()) if waits => {
                step.message = None;
                step.waiting = Some(finished);
                self.ui.inline_edit = None;
                search_field::focus_window(hwnd);
            }
            Ok(()) => self.close_home_step(hwnd),
        }
        let _ = self.poll_home(hwnd);
    }
}

/// 確認工作表的 `(標題, 內文, 執行按鈕)`。
fn ask_text(view: &ManagerHomeView, ask: &HomeAsk) -> Option<(String, String, &'static str)> {
    Some(match ask {
        HomeAsk::RemoveDevice(id) => (
            format!("要移除「{}」嗎？", view.device(id)?.name),
            "這會刪除保存的 Token，並從場景中拿掉這台裝置。裝置本身與米家 App 不受影響。"
                .to_string(),
            "移除",
        ),
        HomeAsk::RemoveScene(id) => (
            format!("要移除場景「{}」嗎？", view.scene(id)?.name),
            "裝置目前的狀態不會改變。".to_string(),
            "移除",
        ),
        HomeAsk::FetchSpec(id) => {
            let model = &view.device(id)?.model;
            (
                "從網路取得完整功能？".to_string(),
                format!(
                    "DeskKit 會連線到 {SPEC_SITE}（公開的米家裝置規格網站），查詢型號「{model}」。\n\
                     這個網站會知道你有這個型號，以及你的網路位址；不會送出 Token、裝置名稱或其他裝置。\n\
                     第一次要下載幾 MB 的型號清單，結果存在這台電腦。不取得也能繼續使用基本功能。"
                ),
                "取得",
            )
        }
    })
}

// ── 繪製 ─────────────────────────────────────────────────────────────────────

const ICON: f32 = 18.0;
const MORE_W: f32 = 30.0;
const FIELD_H: f32 = 38.0;
const FIELD_BOX_H: f32 = 30.0;
const FIELD_LABEL_W: f32 = 72.0;
const PRIVACY_NOTE: &str = "只在家裡的網路內控制，不經過雲端。Token 加密存在這台電腦。";

fn to_focus(r: D2D_RECT_F) -> FocusRect {
    FocusRect::new(r.left, r.top, r.right, r.bottom)
}

/// 清單的一列：裝置、場景或掃描結果。
struct Row<'a> {
    icon: &'static str,
    name: &'a str,
    detail: &'a str,
    /// 狀態文字與圓點顏色
    status: Option<(&'static str, Option<ColorRgba>)>,
    /// 右側的控制項；有文字時是按鈕，否則是「⋯」
    hit: Option<(HomeHit, Option<&'static str>)>,
    /// 沒有顯示在這張卡片上
    dimmed: bool,
}

impl Row<'_> {
    const fn height(&self) -> f32 {
        if self.detail.is_empty() {
            ROW_H
        } else {
            ROW_H_CAPTION
        }
    }
}

/// 「裝置」與「場景」兩個群組。回傳下一個群組的起點。
///
/// # Safety
/// 呼叫端確保位於有效 Direct2D `BeginDraw`/`EndDraw` 期間。
pub(super) unsafe fn paint_home(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    entry: &ManagerWidgetEntry,
    y: f32,
) -> Result<f32, RenderError> {
    let view = ui.home.view.clone();
    let step = ui
        .home
        .step
        .clone()
        .filter(|s| s.instance_key == entry.instance_key);
    let (scene_step, device_step) = match step {
        Some(step) if step.is_scene() => (Some(step), None),
        step => (None, step),
    };
    let hidden = hidden_ids(entry);
    let devices: Vec<Row<'_>> = view
        .devices
        .iter()
        .map(|d| Row {
            icon: icon_or(d.kind, icon_or("device", "devices")),
            name: &d.name,
            detail: &d.room,
            status: Some((state_text(d.state), Some(state_color(d.state, page.colors)))),
            hit: Some((HomeHit::Device(d.id.clone()), None)),
            dimmed: hidden.contains(&d.id),
        })
        .collect();
    let scenes: Vec<Row<'_>> = view
        .scenes
        .iter()
        .map(|s| Row {
            icon: icon_or(s.icon, "star"),
            name: &s.name,
            detail: "",
            status: None,
            hit: Some((HomeHit::Scene(s.id.clone()), None)),
            dimmed: hidden.contains(&s.id),
        })
        .collect();
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let mut y = page.group_header("裝置", y)?;
        y = paint_group(
            page,
            ui,
            w_idx,
            (&devices, &found_rows(&view.scan)),
            device_step.as_ref(),
            &device_foot(&view),
            y,
        )?;
        let width = page.x1 - page.x0 - 2.0 * CARD_PAD;
        let lines = measure_paragraph_lines(page.dwrite(), PRIVACY_NOTE, 11.0, width);
        let note = D2D_RECT_F {
            left: page.x0 + CARD_PAD,
            top: y + 6.0,
            right: page.x1 - CARD_PAD,
            bottom: y + 8.0 + CAPTION_LINE_H * f32::from(u16::try_from(lines).unwrap_or(1)),
        };
        draw_ui_paragraph_top(
            page.ctx,
            page.dwrite(),
            PRIVACY_NOTE,
            11.0,
            note,
            page.colors.text_muted,
        )?;
        ui.info_zones.push(a11y::InfoZone {
            key: format!("w{w_idx}:home:privacy"),
            name: PRIVACY_NOTE.to_string(),
            help: String::new(),
            rect: to_focus(note),
            live: false,
        });
        y = note.bottom + GROUP_GAP;
        if view.devices.is_empty() && view.scenes.is_empty() {
            return Ok(y);
        }
        y = page.group_header("場景", y)?;
        let foot = Foot {
            title: if view.scenes.is_empty() {
                "一次把好幾台裝置變成想要的樣子"
            } else {
                ""
            },
            notice: None,
            button: view
                .can_save_scene()
                .then_some((HomeHit::AddScene, "＋ 新增場景", false)),
        };
        y = paint_group(
            page,
            ui,
            w_idx,
            (&scenes, &[]),
            scene_step.as_ref(),
            &foot,
            y,
        )?;
        Ok(y + GROUP_GAP)
    }
}

/// 掃描結果的各列。
fn found_rows(scan: &ManagerHomeScan) -> Vec<Row<'_>> {
    let ManagerHomeScan::Done(found) = scan else {
        return Vec::new();
    };
    found
        .iter()
        .enumerate()
        .map(|(i, f)| Row {
            icon: "wifi",
            name: f.known.as_deref().unwrap_or(&f.addr),
            detail: if f.known.is_some() { &f.addr } else { "" },
            status: f.known.is_some().then_some(("已加入", None)),
            hit: f
                .known
                .is_none()
                .then_some((HomeHit::AddFound(i), Some("加入…"))),
            dimmed: f.known.is_some(),
        })
        .collect()
}

/// 清單最下面的一列。
struct Foot {
    title: &'static str,
    /// 訊息與是否為錯誤
    notice: Option<(String, bool)>,
    /// 按鈕：`(控制項, 文字, 是否開啟選單)`
    button: Option<(HomeHit, &'static str, bool)>,
}

fn device_foot(view: &ManagerHomeView) -> Foot {
    let notice = match (&view.scan, &view.task) {
        (ManagerHomeScan::Running, _) => Some(("正在尋找家裡的裝置…".to_string(), false)),
        (_, ManagerHomeTask::Busy(text) | ManagerHomeTask::Done(text)) => {
            Some((text.clone(), false))
        }
        (_, ManagerHomeTask::Failed(text)) | (ManagerHomeScan::Failed(text), _) => {
            Some((text.clone(), true))
        }
        (ManagerHomeScan::Done(found), _) if found.is_empty() => Some((
            "沒有找到裝置。確認裝置和電腦在同一個網路，或改用輸入位址。".to_string(),
            false,
        )),
        _ => None,
    };
    Foot {
        title: if view.loaded && view.devices.is_empty() && notice.is_none() {
            "還沒有加入裝置"
        } else {
            ""
        },
        notice,
        button: view.loaded.then_some((HomeHit::Add, "＋ 新增裝置", true)),
    }
}

/// 一張清單卡片：列、掃描結果、輸入步驟或最下面的一列。回傳卡片下緣。
unsafe fn paint_group(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    (rows, found): (&[Row<'_>], &[Row<'_>]),
    step: Option<&HomeStep>,
    foot: &Foot,
    y: f32,
) -> Result<f32, RenderError> {
    let head_h = if found.is_empty() { 0.0 } else { ROW_H };
    let foot_h = step.map_or_else(|| foot.height(page), |s| step_height(page, s));
    let rows_h: f32 = rows.iter().chain(found).map(Row::height).sum();
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        page.card(y, rows_h + head_h + foot_h)?;
        let mut y = y;
        for row in rows {
            paint_row(page, ui, w_idx, row, y)?;
            y += row.height();
            page.divider(y)?;
        }
        if !found.is_empty() {
            let colors = page.colors;
            let text = format!("在網路上找到 {} 台", found.len());
            page.row_label(
                y,
                ROW_H,
                page.x1 - CARD_PAD - 90.0,
                &text,
                "",
                colors.text_secondary,
            )?;
            let id = HitId::Home(w_idx, HomeHit::CloseScan);
            let hovered = ui.hovered.as_ref() == Some(&id);
            let rect = page.button_right(
                page.x1 - CARD_PAD,
                y,
                ROW_H,
                "收起",
                ButtonKind::Normal,
                hovered,
            )?;
            ui.hits.push(HitZone { id, rect });
            y += ROW_H;
            for row in found {
                paint_row(page, ui, w_idx, row, y)?;
                y += row.height();
                page.divider(y)?;
            }
        }
        match step {
            Some(step) => paint_step(page, ui, w_idx, step, y)?,
            None => foot.paint(page, ui, w_idx, y)?,
        }
        Ok(y + foot_h)
    }
}

#[allow(clippy::too_many_lines)]
unsafe fn paint_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    row: &Row<'_>,
    y: f32,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let row_h = row.height();
    let mid = y + row_h * 0.5;
    let left = page.x0 + CARD_PAD;
    let surface = IconSurface {
        high_contrast: colors.high_contrast,
        light_surface: matches!(ui.theme, ThemeMode::Light),
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let _ = draw_vector_icon_on(
            page.ctx,
            page.gpu,
            page.stroke,
            row.icon,
            D2D_RECT_F {
                left,
                top: mid - ICON * 0.5,
                right: left + ICON,
                bottom: mid + ICON * 0.5,
            },
            colors.text_secondary,
            surface,
        );
        let mut right = page.x1 - CARD_PAD;
        match &row.hit {
            Some((hit, Some(label))) => {
                let id = HitId::Home(w_idx, hit.clone());
                let hovered = ui.hovered.as_ref() == Some(&id);
                let rect =
                    page.button_right(right, y, row_h, label, ButtonKind::Normal, hovered)?;
                ui.hits.push(HitZone { id, rect });
                right = rect.left - 10.0;
            }
            Some((hit, None)) => {
                right = paint_more(page, ui, HitId::Home(w_idx, hit.clone()), (right, mid))?;
            }
            None => {}
        }
        let mut spoken = row.name.to_string();
        if !row.detail.is_empty() {
            spoken = format!("{spoken}，{}", row.detail);
        }
        if row.dimmed && row.hit.is_some() {
            spoken.push_str("，不顯示在這張卡片上");
        }
        if let Some((text, dot)) = row.status {
            let text_left = right - measure_ui_text(page.dwrite(), text, 12.0, 400).ceil() - 1.0;
            let rect = D2D_RECT_F {
                left: text_left,
                top: mid - 9.0,
                right,
                bottom: mid + 9.0,
            };
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                text,
                12.0,
                400,
                rect,
                colors.text_secondary,
                0,
            )?;
            if let Some(color) = dot {
                let dot = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: text_left - 10.0,
                        Y: mid,
                    },
                    radiusX: 3.5,
                    radiusY: 3.5,
                };
                page.ctx
                    .FillEllipse(&raw const dot, &solid(page.ctx, color)?);
            }
            spoken = format!("{spoken}，{text}");
            right = text_left - 24.0;
        }
        page.row_label_from(
            left + ICON + 10.0,
            (y, row_h, right),
            row.name,
            row.detail,
            colors.text_secondary,
        )?;
        if row.dimmed && row.hit.as_ref().is_some_and(|(_, label)| label.is_none()) {
            // 名稱後面註明：不用顏色深淺讓人猜
            let name_w = measure_ui_text(page.dwrite(), row.name, 13.0, 500).ceil();
            let start = left + ICON + 10.0 + name_w + 8.0;
            let name_mid = if row.detail.is_empty() {
                mid
            } else {
                mid - 8.5
            };
            if start + 60.0 < right {
                draw_ui_text(
                    page.ctx,
                    page.dwrite(),
                    "不顯示",
                    11.0,
                    400,
                    D2D_RECT_F {
                        left: start,
                        top: name_mid - 9.0,
                        right,
                        bottom: name_mid + 9.0,
                    },
                    colors.text_muted,
                    0,
                )?;
            }
        }
        ui.info_zones.push(a11y::InfoZone {
            key: format!(
                "w{w_idx}:home:row:{}",
                row.hit
                    .as_ref()
                    .map_or_else(|| row.name.to_string(), |(hit, _)| part_key(hit))
            ),
            name: spoken,
            help: String::new(),
            rect: FocusRect::new(left, y + 4.0, right, y + row_h - 4.0),
            live: true,
        });
    }
    Ok(())
}

/// 一列的「⋯」；回傳左側可用空間的右緣。
unsafe fn paint_more(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    id: HitId,
    (right, mid): (f32, f32),
) -> Result<f32, RenderError> {
    let colors = page.colors;
    let rect = D2D_RECT_F {
        left: right - MORE_W + 6.0,
        top: mid - CONTROL_H * 0.5,
        right: right + 6.0,
        bottom: mid + CONTROL_H * 0.5,
    };
    let radius = dropdown::BUTTON_RADIUS;
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let open = ui.menu.as_ref().is_some_and(|m| m.anchor == id);
        if open || ui.hovered.as_ref() == Some(&id) {
            let rr = D2D1_ROUNDED_RECT {
                rect,
                radiusX: radius,
                radiusY: radius,
            };
            page.ctx
                .FillRoundedRectangle(&raw const rr, &solid(page.ctx, colors.control_hover)?);
            if colors.high_contrast {
                stroke_inset_rounded(page.ctx, rect, radius, colors.control_border, 1.0)?;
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
            IconSurface {
                high_contrast: colors.high_contrast,
                light_surface: matches!(ui.theme, ThemeMode::Light),
            },
        );
    }
    ui.hits.push(HitZone { id, rect });
    Ok(rect.left - 6.0)
}

impl Foot {
    fn button_width(&self, page: &PageCtx<'_>) -> f32 {
        let max = page.x1 - page.x0 - 2.0 * CARD_PAD;
        match self.button {
            Some((_, label, true)) => dropdown::dropdown_button_width(page.dwrite(), label, max),
            Some((_, label, false)) => super::button_width(page.dwrite(), label),
            None => 0.0,
        }
    }

    fn text_width(&self, page: &PageCtx<'_>) -> f32 {
        (page.x1 - page.x0 - 2.0 * CARD_PAD - self.button_width(page) - 16.0).max(80.0)
    }

    fn lines(&self, page: &PageCtx<'_>) -> f32 {
        let lines = self.notice.as_ref().map_or(0, |(text, _)| {
            measure_paragraph_lines(page.dwrite(), text, 12.0, self.text_width(page))
        });
        f32::from(u16::try_from(lines).unwrap_or(1))
    }

    fn height(&self, page: &PageCtx<'_>) -> f32 {
        (self.lines(page) * CAPTION_LINE_H + 16.0).max(ROW_H + 4.0)
    }

    unsafe fn paint(
        &self,
        page: &PageCtx<'_>,
        ui: &mut ManagerUiState,
        w_idx: usize,
        y: f32,
    ) -> Result<(), RenderError> {
        let h = self.height(page);
        let left = page.x0 + CARD_PAD;
        let right = page.x1 - CARD_PAD;
        let text_right = left + self.text_width(page);
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            let shown = if let Some((text, failed)) = &self.notice {
                let text_h = self.lines(page) * CAPTION_LINE_H;
                let rect = D2D_RECT_F {
                    left,
                    top: y + (h - text_h) * 0.5,
                    right: text_right,
                    bottom: y + h,
                };
                let color = if *failed {
                    page.colors.danger_text
                } else {
                    page.colors.text_primary
                };
                draw_ui_paragraph_top(page.ctx, page.dwrite(), text, 12.0, rect, color)?;
                Some((text.as_str(), rect))
            } else if self.title.is_empty() {
                None
            } else {
                let rect = D2D_RECT_F {
                    left,
                    top: y + h * 0.5 - 9.5,
                    right: text_right,
                    bottom: y + h * 0.5 + 9.5,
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
                Some((self.title, rect))
            };
            if let Some((text, rect)) = shown {
                ui.info_zones.push(a11y::InfoZone {
                    key: format!("w{w_idx}:home:foot:{}", self.button.is_some()),
                    name: text.to_string(),
                    help: String::new(),
                    rect: to_focus(rect),
                    live: true,
                });
            }
            let Some((hit, label, menu)) = &self.button else {
                return Ok(());
            };
            let id = HitId::Home(w_idx, hit.clone());
            let hovered = ui.hovered.as_ref() == Some(&id);
            let rect = if *menu {
                let top = y + (h - CONTROL_H) * 0.5;
                let rect = D2D_RECT_F {
                    left: right - self.button_width(page),
                    top,
                    right,
                    bottom: top + CONTROL_H,
                };
                let active = hovered || ui.menu.as_ref().is_some_and(|m| m.anchor == id);
                dropdown::draw_dropdown_button(
                    page.ctx,
                    page.dwrite(),
                    page.stroke,
                    to_focus(rect),
                    label,
                    active,
                    page.colors,
                )?;
                rect
            } else {
                page.button_right(right, y, h, label, ButtonKind::Normal, hovered)?
            };
            ui.hits.push(HitZone { id, rect });
        }
        Ok(())
    }
}

/// 步驟裡說明與訊息的高度。
fn step_text(page: &PageCtx<'_>, step: &HomeStep) -> (f32, f32) {
    let width = page.x1 - page.x0 - 2.0 * CARD_PAD;
    let height = |text: &str| {
        if text.is_empty() {
            return 0.0;
        }
        let lines = measure_paragraph_lines(page.dwrite(), text, 12.0, width);
        f32::from(u16::try_from(lines).unwrap_or(1)) * CAPTION_LINE_H
    };
    let message = step.message.as_deref().unwrap_or_default();
    (height(step.help), height(message))
}

fn step_height(page: &PageCtx<'_>, step: &HomeStep) -> f32 {
    let (help, message) = step_text(page, step);
    #[allow(clippy::cast_precision_loss)]
    let fields = step.fields.len() as f32 * FIELD_H;
    10.0 + 19.0 + help + 6.0 + fields + message + 44.0
}

unsafe fn paint_step(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    step: &HomeStep,
    y: f32,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let (left, right) = (page.x0 + CARD_PAD, page.x1 - CARD_PAD);
    let (help_h, message_h) = step_text(page, step);
    let block = |top: f32, h: f32| D2D_RECT_F {
        left,
        top,
        right,
        bottom: top + h,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let mut y = y + 10.0;
        let dwrite = page.dwrite();
        draw_ui_text(
            page.ctx,
            dwrite,
            &step.title,
            13.0,
            500,
            block(y, 18.0),
            colors.text_primary,
            0,
        )?;
        ui.info_zones.push(a11y::InfoZone {
            key: format!("w{w_idx}:home:step"),
            name: step.title.clone(),
            help: step.help.to_string(),
            rect: to_focus(block(y, 19.0 + help_h)),
            live: false,
        });
        y += 19.0;
        if !step.help.is_empty() {
            let rect = block(y, help_h + 2.0);
            draw_ui_paragraph_top(
                page.ctx,
                dwrite,
                step.help,
                12.0,
                rect,
                colors.text_secondary,
            )?;
        }
        y += help_h + 6.0;
        for (i, field) in step.fields.iter().enumerate() {
            paint_field(page, ui, w_idx, (i, field), y)?;
            y += FIELD_H;
        }
        if let Some(message) = &step.message {
            let rect = block(y, message_h + 2.0);
            draw_ui_paragraph_top(page.ctx, dwrite, message, 12.0, rect, colors.danger_text)?;
            y += message_h;
            ui.info_zones.push(a11y::InfoZone {
                key: format!("w{w_idx}:home:step-message"),
                name: message.clone(),
                help: String::new(),
                rect: to_focus(rect),
                live: true,
            });
        }
        let mut edge = right;
        let waiting = step.waiting.is_some();
        if waiting {
            draw_ui_text(
                page.ctx,
                dwrite,
                "連線中…",
                12.0,
                400,
                D2D_RECT_F {
                    left,
                    top: y + 11.0,
                    right: left + 160.0,
                    bottom: y + 31.0,
                },
                colors.text_secondary,
                0,
            )?;
        }
        let submit = (HomeHit::Submit, step.submit, ButtonKind::Primary);
        let cancel = (HomeHit::Cancel, "取消", ButtonKind::Normal);
        for (hit, label, kind) in std::iter::once(submit)
            .filter(|_| !waiting)
            .chain(std::iter::once(cancel))
        {
            let id = HitId::Home(w_idx, hit);
            let hovered = ui.hovered.as_ref() == Some(&id);
            let rect = page.button_right(edge, y, 40.0, label, kind, hovered)?;
            ui.hits.push(HitZone { id, rect });
            edge = rect.left - 8.0;
        }
    }
    Ok(())
}

unsafe fn paint_field(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    (index, field): (usize, &StepField),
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
            field.label,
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
        let edit = ui
            .inline_edit
            .as_mut()
            .filter(|e| step_field(e) == Some(index));
        let editing = edit.is_some();
        let (stroke, width) = if editing {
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
            None => field.value.clone(),
        };
        // 原生輸入欄顯示中的那一格由它自己畫
        let native = editing && ui.inline_visible && ui.inline_hwnd != 0;
        let (shown, color) = if value.is_empty() {
            (field.placeholder.to_string(), colors.text_muted)
        } else if field.secret {
            // 長度也不透露
            ("•".repeat(16), colors.text_primary)
        } else {
            (value, colors.text_primary)
        };
        if !native {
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
                color,
                0,
            )?;
        }
        ui.hits.push(HitZone {
            id: HitId::Home(w_idx, HomeHit::Field(index)),
            rect,
        });
    }
    Ok(())
}

// ── 無障礙 ───────────────────────────────────────────────────────────────────

fn part_key(hit: &HomeHit) -> String {
    match hit {
        HomeHit::Device(id) => format!("device:{id}"),
        HomeHit::Scene(id) => format!("scene:{id}"),
        HomeHit::Add => "add".to_string(),
        HomeHit::AddScene => "add-scene".to_string(),
        HomeHit::AddFound(i) => format!("found:{i}"),
        HomeHit::CloseScan => "close-scan".to_string(),
        HomeHit::Field(i) => format!("field:{i}"),
        HomeHit::Submit => "submit".to_string(),
        HomeHit::Cancel => "cancel".to_string(),
    }
}

/// 控制項識別碼。
pub(super) fn hit_key(w_idx: usize, hit: &HomeHit) -> String {
    format!("w{w_idx}:home:{}", part_key(hit))
}

/// 朗讀用的 `(名稱, 說明, 是否為開啟選單的按鈕)`。
pub(super) fn describe(ui: &ManagerUiState, hit: &HomeHit) -> Option<(String, String, bool)> {
    let view = &ui.home.view;
    let step = ui.home.step.as_ref();
    let button = |name: &str| (name.to_string(), String::new(), false);
    Some(match hit {
        HomeHit::Device(id) => {
            let device = view.device(id)?;
            (
                format!("{}：更多動作", device.name),
                state_text(device.state).to_string(),
                true,
            )
        }
        HomeHit::Scene(id) => (
            format!("{}：更多動作", view.scene(id)?.name),
            String::new(),
            true,
        ),
        HomeHit::Add => ("新增裝置".to_string(), String::new(), true),
        HomeHit::AddScene => button("新增場景"),
        HomeHit::AddFound(i) => {
            let ManagerHomeScan::Done(found) = &view.scan else {
                return None;
            };
            button(&format!("加入 {}", found.get(*i)?.addr))
        }
        HomeHit::CloseScan => button("收起找到的裝置"),
        HomeHit::Field(i) => {
            let field = step?.fields.get(*i)?;
            let help = match (&field.value, field.secret) {
                (value, _) if value.is_empty() => "未填".to_string(),
                (_, true) => "已填".to_string(),
                (value, false) => value.clone(),
            };
            (format!("{}：編輯", field.label), help, false)
        }
        HomeHit::Submit => button(step?.submit),
        HomeHit::Cancel => button("取消"),
    })
}

// ── 預覽 ─────────────────────────────────────────────────────────────────────

/// 預覽圖要示範的家庭頁。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagerPreviewHome {
    /// 內容
    pub view: ManagerHomeView,
    /// 開啟「新增裝置」的輸入步驟，並填好這個位址
    pub add: Option<String>,
    /// 開啟選單：`"add"` 或裝置的本機編號
    pub menu: Option<String>,
    /// 顯示取得這台裝置完整功能的說明
    pub fetch: Option<String>,
}

/// 預覽：套用內容與開啟中的步驟或工作表。
pub(super) fn apply_preview(ui: &mut ManagerUiState, preview: &ManagerPreviewHome, tab: usize) {
    ui.home.view = preview.view.clone();
    let Some(w_idx) = tab.checked_sub(MANAGER_FIRST_WIDGET_TAB) else {
        return;
    };
    let Some(entry) = ui.widgets.get(w_idx).cloned() else {
        return;
    };
    if let Some(addr) = &preview.add {
        let step = build_step(ui, &entry, StepKind::Add, addr);
        ui.inline_edit = step
            .as_ref()
            .and_then(|s| s.fields.get(1))
            .map(|field| field_edit(w_idx, 1, field));
        ui.home.step = step;
    }
    if let Some(id) = &preview.fetch {
        let ask = HomeAsk::FetchSpec(id.clone());
        if let Some((title, body, button)) = ask_text(&ui.home.view, &ask) {
            ui.accounts
                .ask_home(entry.instance_key, ask, title, body, button);
        }
    }
}

/// 預覽：把清單捲進畫面並開啟選單。
pub(super) fn open_preview_menu(ui: &mut ManagerUiState, preview: &ManagerPreviewHome) {
    let Some(w_idx) = ui.active_tab.checked_sub(MANAGER_FIRST_WIDGET_TAB) else {
        return;
    };
    let zones = ui.info_zones.iter();
    let top = zones
        .filter(|z| z.key.starts_with(&format!("w{w_idx}:home:")))
        .map(|z| z.rect.top)
        .fold(f32::INFINITY, f32::min);
    if top.is_finite() {
        let max = super::compute_max_content_scroll(ui);
        let next = (ui.content_scroll.current + top - 110.0).clamp(0.0, max);
        ui.content_scroll = super::SpringVal::new(next);
    }
    let target = match preview.menu.as_deref() {
        None => return,
        Some("add") => HomeMenu::Add,
        Some(id) => HomeMenu::Device(id.to_string()),
    };
    if let Some(mut menu) = build_menu(ui, w_idx, &target) {
        menu.anim.snap();
        ui.menu = Some(menu);
        ui.sync_menu_focus();
    }
}

#[cfg(test)]
#[path = "home_ui_tests.rs"]
mod tests;
