//! 管理中心的無障礙模型（純邏輯，不呼叫任何 Win32 API）。
//!
//! 每次重繪後由「命中區清單 + 介面狀態」產生：
//! 1. [`A11yItem`]：每個可互動或有資訊的區域（名稱、角色、狀態、視覺範圍、焦點環形狀），
//!    同時是鍵盤焦點模型（[`crate::focus`]）的輸入；
//! 2. [`A11yTree`]：UI Automation 節點樹的快照（視窗為根），由 `uia` 模組提供給輔助技術。
//!
//! 同意面板開啟時只產生面板內的項目：焦點因此被限制在面板內，UIA 樹也只剩面板（背景內容不可互動）。

#![forbid(unsafe_code)]

use std::collections::HashSet;

use deskkit_common::consent::{AUTHOR_UNVERIFIED_NOTE, OFFICIAL_ID_WARNING};
use deskkit_common::widget_look::WidgetLook;
use deskkit_common::{TINT_SWATCHES, WidgetSize, resolve_category_descriptor};

use super::gallery::{self, SidebarRow};
use super::gallery_paint;
use super::gallery_paint::{CAT_PILL_RADIUS, GALLERY_LIST_TOP, SEARCH_KEY, SEARCH_RADIUS};
use super::instances::{self, InstanceState};
use super::size_picker::SizeLevel;
use super::tone_model::{SWATCH_DIAMETER, ToneTarget};
use super::update_rate_ui;
use super::{
    CARD_PAD, CollapsibleGroup, DESKTOP_TOGGLE_ROWS, HitId, HitZone, MANAGER_FIRST_WIDGET_TAB,
    MANAGER_HEIGHT_DIP, MANAGER_TAB_GALLERY, MANAGER_WIDTH_DIP, ManagerConsentView,
    ManagerImportChoice, ManagerUiState, SIDEBAR_LIST_BOTTOM_INSET, SIDEBAR_LIST_TOP,
    SIDEBAR_PILL_RADIUS, SIDEBAR_ROW_H, SIDEBAR_WIDTH_DIP, STEPPER_H, SYS_NAV_LABELS,
    THEME_SEG_LABELS, TOGGLE_H, TOGGLE_W, compute_max_content_scroll, compute_max_sidebar_scroll,
    is_sensitive_config_key, manager_action_indices, sidebar_sys_y, size_label_zh,
    split_label_unit, theme_to_seg_index,
};
use crate::focus::{FocusItem, FocusRect, sort_reading_order};

/// 同意面板「取消」按鈕的識別碼（面板開啟時的預設焦點）。
pub const CONSENT_CANCEL_KEY: &str = "consent:cancel";
/// 鍵盤捲動時，聚焦項目與可視範圍邊緣保留的距離（DIP）。
pub const SCROLL_MARGIN_DIP: f32 = 12.0;

/// 項目的角色（決定 UIA 控制類型與支援的 Pattern）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// 按鈕（Invoke）
    Button,
    /// 開關（以 Toggle Pattern 呈現的按鈕）
    Toggle,
    /// 分段控制的選項（`RadioButton` + `SelectionItem`）
    Radio,
    /// 側邊欄分頁（`TabItem` + `SelectionItem`）
    TabItem,
    /// 清單列（ListItem + Invoke：進入該小工具的設定頁）
    ListItem,
    /// 文字輸入欄位（UIA `Edit`；小工具庫的搜尋欄，由原生 `EDIT` 代管值與文字模式）
    Edit,
    /// 滑桿（UIA `Slider` + `RangeValuePattern`：色相、著色強度、玻璃不透明度）
    Slider,
    /// 純資訊文字
    Text,
    /// 下拉選單的按鈕（UIA `ComboBox` + `ExpandCollapse`，值為目前的選項）
    ComboBox,
    /// 開啟中選單的選項（UIA `ListItem` + `SelectionItem`）
    Option,
    /// 開啟中動作選單的項目（UIA `MenuItem` + `Invoke`）
    MenuItem,
}

/// 滑桿的數值與範圍（供 UIA `RangeValuePattern` 讀取與設定）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RangeInfo {
    /// 目前數值
    pub value: f64,
    /// 最小值
    pub min: f64,
    /// 最大值
    pub max: f64,
    /// 方向鍵微調步距
    pub small_step: f64,
    /// `PageUp` / `PageDown` 大步距
    pub large_step: f64,
}

/// 容器種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerKind {
    /// 側邊欄分頁清單（Tab + Selection）
    TabList,
    /// 分段控制（Group + Selection）
    RadioGroup,
    /// 清單（List）
    List,
    /// 一般群組（UIA `Group`；小工具庫的每個套件區塊）
    Group,
    /// 下拉選單的選項清單（List + Selection）
    OptionList,
    /// 動作選單（Menu）
    Menu,
}

/// 項目所屬的容器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    /// 識別碼
    pub key: String,
    /// 名稱
    pub name: String,
    /// 種類
    pub kind: ContainerKind,
}

/// 項目所在的區域（決定可視範圍與捲動方式）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Region {
    /// 視窗按鈕
    Chrome,
    /// 側邊欄固定分頁
    Sidebar,
    /// 側邊欄可捲動的小工具清單
    SidebarList,
    /// 右側內容（可捲動）
    Content,
    /// 小工具庫的清單（與內容一起捲動，但上緣被固定的頁首與搜尋欄遮住）
    GalleryList,
    /// 安裝同意面板
    Dialog,
    /// 開啟中的下拉選單（最上層；鍵盤焦點限制在裡面）
    Menu,
}

/// 焦點環形狀。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RingShape {
    /// 畫在控制項外圍（與控制項留 1 DIP 間隙），圓角為控制項圓角
    Outset {
        /// 控制項圓角
        radius: f32,
    },
    /// 緊湊外圍焦點環（2 DIP 線寬 + 1 DIP 間隙，供密集排列的圓形色盤圓點避免相鄰重疊）
    CompactOutset {
        /// 控制項圓角
        radius: f32,
    },
    /// 畫在控制項內側（相鄰項目緊貼時使用：側邊欄列、分段選項、清單列）
    Inset {
        /// 控制項圓角
        radius: f32,
    },
    /// 數字增減器的一半：外框圍住整個增減器，並標示聚焦的一半
    StepperHalf {
        /// 整個增減器的範圍
        stepper: FocusRect,
    },
}

/// 繪製時另外記錄的資訊區域（狀態訊息、同意面板的文字）。
#[derive(Debug, Clone, PartialEq)]
pub struct InfoZone {
    /// 識別碼
    pub key: String,
    /// 朗讀的文字
    pub name: String,
    /// 補充說明
    pub help: String,
    /// 範圍
    pub rect: FocusRect,
    /// 內容改變時是否主動朗讀（LiveRegion）
    pub live: bool,
}

/// 一個可互動或有資訊的區域。
#[derive(Debug, Clone, PartialEq)]
pub struct A11yItem {
    /// 穩定識別碼（UIA `AutomationId` 與焦點鍵）
    pub key: String,
    /// 啟動時觸發的命中區（純文字為 `None`）
    pub hit: Option<HitId>,
    /// 角色
    pub role: Role,
    /// 名稱（使用者看得到的文字）
    pub name: String,
    /// 補充說明（副標）
    pub help: String,
    /// 控制項本身的視覺範圍（焦點環依此繪製）
    pub rect: FocusRect,
    /// 可點擊範圍（UIA 的 `BoundingRectangle`；開關列是整列）
    pub bounds: FocusRect,
    /// 是否可用
    pub enabled: bool,
    /// 是否可取得鍵盤焦點
    pub focusable: bool,
    /// 開關狀態
    pub toggled: Option<bool>,
    /// 選取狀態
    pub selected: Option<bool>,
    /// 展開狀態（下拉選單、收合列）
    pub expanded: Option<bool>,
    /// 目前的值（下拉選單顯示的選項）
    pub value: Option<String>,
    /// 滑桿範圍資訊（`Role::Slider`）
    pub range: Option<RangeInfo>,
    /// 所屬容器
    pub container: Option<Container>,
    /// 鍵盤分組（方向鍵在組內移動，整組一個 Tab 停駐點）；通常與容器相同，小工具庫的縮圖另成一組
    /// （同一區塊的「設定…」等按鈕仍是各自的停駐點）
    pub focus_group: Option<String>,
    /// 所在區域
    pub region: Region,
    /// 焦點環形狀
    pub ring: RingShape,
    /// 內容改變時主動朗讀
    pub live: bool,
}

/// 名稱、說明、角色與狀態。
struct Description {
    role: Role,
    name: String,
    help: String,
    toggled: Option<bool>,
    selected: Option<bool>,
    expanded: Option<bool>,
    value: Option<String>,
    range: Option<RangeInfo>,
    container: Option<Container>,
    /// 不同於容器的鍵盤分組（`None` = 依容器分組）
    focus_group: Option<String>,
}

impl Description {
    fn new(role: Role, name: impl Into<String>, help: impl Into<String>) -> Self {
        Self {
            role,
            name: name.into(),
            help: help.into(),
            toggled: None,
            selected: None,
            expanded: None,
            value: None,
            range: None,
            container: None,
            focus_group: None,
        }
    }

    fn button(name: impl Into<String>, help: impl Into<String>) -> Self {
        Self::new(Role::Button, name, help)
    }

    fn toggle(name: impl Into<String>, help: impl Into<String>, on: bool) -> Self {
        Self {
            toggled: Some(on),
            ..Self::new(Role::Toggle, name, help)
        }
    }

    /// 收合列：按鈕加上展開狀態。
    fn disclosure(name: impl Into<String>, help: impl Into<String>, open: bool) -> Self {
        Self {
            expanded: Some(open),
            ..Self::button(name, help)
        }
    }

    fn radio(name: impl Into<String>, selected: bool, container: Container) -> Self {
        Self {
            selected: Some(selected),
            container: Some(container),
            ..Self::new(Role::Radio, name, "")
        }
    }
}

fn radio_group(key: String, name: &str) -> Container {
    Container {
        key,
        name: name.to_string(),
        kind: ContainerKind::RadioGroup,
    }
}

fn to_rect(r: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F) -> FocusRect {
    FocusRect::new(r.left, r.top, r.right, r.bottom)
}

/// 識別碼中的尺寸（`4x2`）。
fn size_key(size: WidgetSize) -> String {
    let (cols, rows) = size.grid_span();
    format!("{cols}x{rows}")
}

/// 展示架卡片與「加入」的識別碼。
fn shelf_card_key(w: usize, part: &str, look: &WidgetLook, size: WidgetSize) -> String {
    format!("g{w}:{part}:{}:{}", look.key(), size_key(size))
}

/// 命中區的穩定識別碼（同一個識別碼出現多次時由 [`dedupe_keys`] 加上序號）。
// 每個命中區一列、刻意保持窮舉（不用 `_`）：新增 `HitId` 時編譯器要求補上 UIA 識別碼，
// 不會悄悄得到空字串
#[allow(clippy::too_many_lines)]
pub(super) fn hit_key(hit: &HitId) -> String {
    match hit {
        HitId::ToggleGroup(group) => format!("group:{group:?}"),
        HitId::CloseButton => "close".to_string(),
        HitId::MinimizeButton => "minimize".to_string(),
        HitId::MaximizeButton => "maximize".to_string(),
        HitId::NavTab(tab) => format!("row:{tab}"),
        HitId::SidebarDuplicate(_) | HitId::SidebarRemove(_) => {
            instances::row_action_key(hit).unwrap_or_default()
        }
        HitId::ThemeSeg(i) => format!("theme:{i}"),
        HitId::AccentSeg(i) => format!("accent:{i}"),
        HitId::UpdateRateSeg(i) => format!("rate:{i}"),
        HitId::ToggleLocked => "locked".to_string(),
        HitId::ToggleHidden => "hidden".to_string(),
        HitId::ToggleSonomaFade => "fade".to_string(),
        HitId::ToggleAutostart => "autostart".to_string(),
        HitId::BtnResetLayout => "reset-layout".to_string(),
        HitId::BtnInstallPackage => "install".to_string(),
        HitId::BtnInstallPackageFile => "install-file".to_string(),
        HitId::UpdateAction => "update".to_string(),
        HitId::UpdateLink(idx) => format!("update:link:{idx}"),
        HitId::ToggleAutoUpdate => "update:auto".to_string(),
        HitId::BtnExportDiagnostics => "export".to_string(),
        HitId::WidgetShow(w) => format!("w{w}:show"),
        HitId::WidgetDuplicate(w) => format!("w{w}:duplicate"),
        HitId::WidgetRemove(w) => format!("w{w}:remove"),
        HitId::WidgetSizeSeg(w, s) => format!("w{w}:size:{s}"),
        HitId::WidgetSizeLevel(w, level) => format!("w{w}:level:{}", level.key()),
        HitId::ConfigChoice(w, k, o) => format!("w{w}:cfg:{k}:{o}"),
        HitId::ConfigBool(w, k) | HitId::ConfigDropdown(w, k) => format!("w{w}:cfg:{k}"),
        // 項目的識別碼由選單產生（見 `menu_items`），這裡只求唯一
        HitId::MenuItem(i) => format!("menu-row:{i}"),
        HitId::MenuPanel => "menu-panel".to_string(),
        HitId::MenuBackdrop => "menu-backdrop".to_string(),
        HitId::ConfigNumberDec(w, k) => format!("w{w}:cfg:{k}:dec"),
        HitId::ConfigNumberInc(w, k) => format!("w{w}:cfg:{k}:inc"),
        HitId::ConfigTextEdit(w, k) => format!("w{w}:cfg:{k}:edit"),
        HitId::InlineEditReveal => "inline:reveal".to_string(),
        HitId::InlineEditCommit => "inline:commit".to_string(),
        HitId::InlineEditCancel => "inline:cancel".to_string(),
        HitId::WidgetAction(w, a) => format!("w{w}:action:{a}"),
        HitId::Account(w, hit) => super::accounts::hit_key(*w, hit),
        HitId::Home(w, hit) => super::home_ui::hit_key(*w, hit),
        HitId::List(w, key, hit) => super::list_field::hit_key(*w, key, hit),
        HitId::Device(w, hit) => format!("w{w}:device:{}", hit.key()),
        HitId::WidgetUninstall(w) => format!("w{w}:uninstall"),
        HitId::WelcomeDismiss => "welcome".to_string(),
        HitId::RecoveryDismiss => "recovery:dismiss".to_string(),
        HitId::RecoveryOpenReports => "recovery:reports".to_string(),
        HitId::RecoveryExitSafeMode => "recovery:safe-mode".to_string(),
        HitId::RecoveryReviewWidgets => "recovery:review".to_string(),
        HitId::RecoveryLoadOthers => "recovery:load-others".to_string(),
        HitId::RetryWidget(w) => format!("w{w}:retry"),
        HitId::ReinstallWidget(w) => format!("w{w}:reinstall"),
        HitId::OpenLogFolder => "logs".to_string(),
        HitId::OpenStartupSettings => "startup-settings".to_string(),
        HitId::UndoRemoval => "undo".to_string(),
        HitId::UndoCategoryDelete => "undo:category".to_string(),
        HitId::UndoFontRemove => "undo:font".to_string(),
        HitId::UndoResetLayout => "undo:layout".to_string(),
        HitId::UndoListItem => "undo:list".to_string(),
        HitId::ConsentInstall => "consent:install".to_string(),
        HitId::ConsentCancel => CONSENT_CANCEL_KEY.to_string(),
        HitId::ShelfCategory(id) => format!("shelf:category:{id}"),
        HitId::ShelfTree(id) => format!("shelf:tree:{id}"),
        HitId::ShelfContent(id) => {
            let mode = id.mode.as_deref().unwrap_or("-");
            format!("shelf:content:{}:{mode}", id.package)
        }
        HitId::ShelfCard(w, look, size) => shelf_card_key(*w, "card", look, *size),
        HitId::ShelfAdd(w, look, size) => shelf_card_key(*w, "add", look, *size),
        HitId::ShelfFold(w, mode) => format!("g{w}:fold:{}", mode.as_deref().unwrap_or("-")),
        HitId::ShelfFoldAll => "shelf:fold-all".to_string(),
        HitId::ShelfInstall(w) => format!("g{w}:install"),
        HitId::CommunityConnect => "community:connect".to_string(),
        HitId::CommunityRetry => "community:retry".to_string(),
        HitId::CommunityLink(w, i) => format!("g{w}:link:{i}"),
        HitId::ToggleCommunityCheck => "community:check".to_string(),
        HitId::ShelfOthers(w, mode) => format!("g{w}:others:{}", mode.as_deref().unwrap_or("-")),
        HitId::ShelfSize(size) => format!("shelf:size:{}", size_key(*size)),
        HitId::ShelfSizeLevel(level) => format!("shelf:level:{}", level.key()),
        HitId::GallerySearch => SEARCH_KEY.to_string(),
        HitId::ToneSwatch(ToneTarget::Global, i) => format!("tone:swatch:{i}"),
        HitId::ToneSwatch(ToneTarget::Widget(w), i) => format!("w{w}:tone:swatch:{i}"),
        HitId::ToneSlider(ToneTarget::Global, k) => format!("tone:slider:{}", k.key_suffix()),
        HitId::ToneSlider(ToneTarget::Widget(w), k) => {
            format!("w{w}:tone:slider:{}", k.key_suffix())
        }
        HitId::ToneShadow(ToneTarget::Global) => "tone:shadow".to_string(),
        HitId::ToneShadow(ToneTarget::Widget(w)) => format!("w{w}:tone:shadow"),
        HitId::ToneReset(ToneTarget::Global) => "tone:reset".to_string(),
        HitId::ToneReset(ToneTarget::Widget(w)) => format!("w{w}:tone:reset"),
        HitId::WidgetToneMode(w, m) => format!("w{w}:tone:mode:{m}"),
        HitId::SidebarView(m) => format!("sidebar:view:{m}"),
        HitId::GalleryAddCategory => "gallery:cat:add".to_string(),
        HitId::WidgetInfoToggle(w) => format!("w{w}:info"),
        HitId::WidgetInfoCopyId(w) => format!("w{w}:info:copy"),
        HitId::WidgetInfoDismiss => "info:dismiss".to_string(),
        HitId::WidgetAdvancedToggle(w) => format!("w{w}:advanced"),
        HitId::WidgetAppearanceToggle(w) => format!("w{w}:appearance"),
        HitId::RenameCustomCategory(id) => format!("cat:rename:{id}"),
        HitId::DeleteCustomCategory(id) => format!("cat:del:{id}"),
        HitId::GlobalFont(fam) => {
            if fam.is_empty() {
                "font:global:default".to_string()
            } else {
                format!("font:global:{fam}")
            }
        }
        HitId::ImportFontFile => "font:import".to_string(),
        HitId::RemoveImportedFont(name) => format!("font:remove:{name}"),
        HitId::ToggleFontLinks => "font:links:toggle".to_string(),
        HitId::OpenRecommendedFont(idx) => format!("font:rec:{idx}"),
        HitId::WidgetFontMode(w, m) => format!("w{w}:font:mode:{m}"),
        HitId::WidgetFont(w, fam) => {
            if fam.is_empty() {
                format!("w{w}:font:default")
            } else {
                format!("w{w}:font:{fam}")
            }
        }
        HitId::NotifyGlobal => "notify:global".to_string(),
        HitId::NotifyWidget(i) => format!("notify:{i}"),
        HitId::OpenNotifySettings => "notify:windows-settings".to_string(),
        // 堆疊與情境群組
        HitId::StackMoveUp(s, m) => format!("stack{s}:m{m}:up"),
        HitId::StackMoveDown(s, m) => format!("stack{s}:m{m}:down"),
        HitId::StackShowOnTop(s, m) => format!("stack{s}:m{m}:top"),
        HitId::StackAutoRotate(s) => format!("stack{s}:rotate"),
        HitId::StackDissolve(s) => format!("stack{s}:dissolve"),
        HitId::StackUndo => "stack:undo".to_string(),
        HitId::SceneSwitch(i) => format!("scene{i}"),
        HitId::SceneRename(i) => format!("scene{i}:rename"),
        HitId::SceneDelete(i) => format!("scene{i}:delete"),
        HitId::SceneAdd => "scenes:add".to_string(),
        HitId::SceneExport => "scenes:export".to_string(),
        HitId::SceneImport => "scenes:import".to_string(),
        HitId::SceneSheet(choice) => scene_sheet_key(*choice),
        HitId::SceneUndo => "undo:scene".to_string(),
    }
}

/// 列內編輯的是情境名稱（`R-27`），不是小工具設定。
fn renaming_scene(ui: &ManagerUiState) -> bool {
    ui.inline_edit.as_ref().is_some_and(|e| e.scene.is_some())
}

/// 匯入工作表按鈕的焦點鍵。
fn scene_sheet_key(choice: ManagerImportChoice) -> String {
    match choice {
        ManagerImportChoice::Cancel => "scene-sheet:cancel",
        ManagerImportChoice::AddAsScene => "scene-sheet:add",
        ManagerImportChoice::ReplaceDesktop => "scene-sheet:replace",
    }
    .to_string()
}

/// 「帳號」清單與清單設定的控制項：開啟選單的按鈕帶展開狀態。
fn describe_account_control(ui: &ManagerUiState, hit: &HitId) -> Option<Description> {
    let (name, help, menu) = match hit {
        HitId::Account(w, account) => super::accounts::describe(ui, *w, account)?,
        HitId::Home(_, home) => super::home_ui::describe(ui, home)?,
        HitId::List(w, key, part) => super::list_field::describe(ui, *w, key, part)?,
        _ => return None,
    };
    Some(if menu {
        let open = ui.menu.as_ref().is_some_and(|m| m.anchor == *hit);
        Description::disclosure(name, help, open)
    } else {
        Description::button(name, help)
    })
}

/// 「情境」群組與匯入工作表的控制項（`R-27`）：名稱帶上情境名稱。
fn describe_scene_control(ui: &ManagerUiState, hit: &HitId) -> Option<Description> {
    use deskkit_common::ui_copy;
    let scene = |i: usize| ui.scenes.view.scenes.get(i);
    let name = |i: usize| scene(i).map(|s| s.name.clone()).unwrap_or_default();
    let d = match hit {
        HitId::SceneSwitch(i) => {
            let row = scene(*i)?;
            let mut d = Description::radio(
                row.name.clone(),
                row.active,
                radio_group("group:scenes".to_string(), ui_copy::SCENES_TITLE),
            );
            d.help = super::ManagerScenesView::count_caption(row.widget_count);
            d
        }
        HitId::SceneRename(i) => {
            Description::button(format!("{}：{}", ui_copy::SCENE_RENAME, name(*i)), "")
        }
        HitId::SceneDelete(i) => {
            Description::button(format!("{}：{}", ui_copy::SCENE_DELETE, name(*i)), "")
        }
        HitId::SceneAdd => Description::button(ui_copy::SCENE_ADD, ui_copy::SCENES_SAVE_DESKTOP),
        HitId::SceneExport => Description::button(ui_copy::SCENE_EXPORT, ""),
        HitId::SceneImport => Description::button(ui_copy::SCENE_IMPORT, ""),
        HitId::SceneSheet(choice) => Description::button(choice.label(), ""),
        HitId::SceneUndo => Description::button(
            ui_copy::TOAST_UNDO,
            ui.status_banner.clone().unwrap_or_default(),
        ),
        _ => return None,
    };
    Some(d)
}

/// 「堆疊」群組的控制項（`FP-70`）：名稱帶上成員名稱，螢幕閱讀器不必看畫面也知道在操作哪一個。
fn describe_stack_control(ui: &ManagerUiState, hit: &HitId) -> Option<Description> {
    use deskkit_common::ui_copy;
    // 成員名稱帶上狀態（「目前顯示」只以藍點標示，螢幕閱讀器由名稱得知）
    let member = |s: usize, m: usize| {
        let Some(st) = ui.stacks.get(s) else {
            return String::new();
        };
        let name = st
            .members
            .get(m)
            .map(|x| x.name.clone())
            .unwrap_or_default();
        match super::stack_ui::member_status(st, m) {
            Some(status) => format!("{name}（{status}）"),
            None => name,
        }
    };
    let heading = |s: usize| {
        ui.stacks
            .get(s)
            .map(super::stack_ui::stack_heading)
            .unwrap_or_default()
    };
    let d = match hit {
        HitId::StackMoveUp(s, m) => Description::button(
            format!("{}：{}", ui_copy::MANAGER_STACK_MOVE_UP, member(*s, *m)),
            heading(*s),
        ),
        HitId::StackMoveDown(s, m) => Description::button(
            format!("{}：{}", ui_copy::MANAGER_STACK_MOVE_DOWN, member(*s, *m)),
            heading(*s),
        ),
        HitId::StackShowOnTop(s, m) => Description::button(
            format!("{}：{}", ui_copy::MANAGER_STACK_SHOW_ON_TOP, member(*s, *m)),
            heading(*s),
        ),
        HitId::StackAutoRotate(s) => Description::toggle(
            ui_copy::LABEL_AUTO_ROTATE_STACK,
            heading(*s),
            ui.stacks.get(*s).is_some_and(|st| st.auto_rotate),
        ),
        HitId::StackDissolve(s) => {
            Description::button(ui_copy::MANAGER_STACK_DISSOLVE, heading(*s))
        }
        HitId::StackUndo => Description::button(ui_copy::TOAST_UNDO, ui_copy::TOAST_DISSOLVED),
        _ => return None,
    };
    Some(d)
}

/// 「通知」群組的控制項（`FP-34`）。
fn describe_notify_control(ui: &ManagerUiState, hit: &HitId) -> Option<Description> {
    use deskkit_common::ui_copy;
    let d = match hit {
        HitId::NotifyGlobal => Description::toggle(
            ui_copy::MANAGER_NOTIFY_GLOBAL,
            if ui.notify.reset_notice && !ui.notify.global_enabled {
                ui_copy::MANAGER_NOTIFY_RESET_CAPTION
            } else {
                ui_copy::MANAGER_NOTIFY_GLOBAL_CAPTION
            },
            ui.notify.global_enabled,
        ),
        HitId::NotifyWidget(i) => {
            let row = ui.notify.rows.get(*i)?;
            Description::toggle(
                format!("{}：{}", ui_copy::MANAGER_NOTIFY_TITLE, row.name),
                row.caption_text(),
                row.enabled,
            )
        }
        HitId::OpenNotifySettings => Description::button(
            ui_copy::MANAGER_NOTIFY_OPEN_SETTINGS,
            ui_copy::MANAGER_NOTIFY_BLOCKED,
        ),
        _ => return None,
    };
    Some(d)
}

/// 小工具庫的一種內容（UIA `Group`，名稱為內容名稱）。
fn gallery_block(w: usize, mode: Option<&str>, name: &str) -> Container {
    Container {
        key: format!("g{w}:block:{}", mode.unwrap_or("-")),
        name: name.to_string(),
        kind: ContainerKind::Group,
    }
}

/// 樣子的朗讀名稱：「時鐘，指針」；這個尺寸只有一種樣子時只有內容名稱。
fn look_name(
    ui: &ManagerUiState,
    w: usize,
    look: &WidgetLook,
    size: WidgetSize,
) -> Option<(String, String)> {
    let entry = ui.widgets.get(w)?;
    let mode = look.mode.as_deref();
    let content = super::instances::content_name(&entry.manifest, mode);
    let style = gallery::shelf_looks(&entry.manifest, mode, Some(size))
        .into_iter()
        .find(|(known, _)| known == look)
        .map(|(_, name)| name)
        .filter(|name| !name.is_empty());
    let full = match style {
        Some(style) => format!("{content}，{style}"),
        None => content.clone(),
    };
    Some((content, full))
}

/// 展示架一列朗讀的名稱：來源、狀態與樣式數。
fn row_name(ui: &ManagerUiState, w: usize, name: &str, count: usize) -> String {
    if let Some(widget) = ui.community_widget(w) {
        return super::community::describe_row(name, &widget, count);
    }
    let package = ui.entry(w).map(|entry| &entry.manifest.widget.id);
    match ui.more(w).map(|more| more.removed) {
        Some(true) => format!("{name}，解除安裝過，{count} 種樣式"),
        Some(false) => format!("{name}，新，{count} 種樣式"),
        None if package.is_some_and(|id| ui.community.installed.contains(id)) => {
            format!("{name}，社群小工具，{count} 種樣式")
        }
        None => format!("{name}，{count} 種樣式"),
    }
}

/// 社群區塊的按鈕與連結；其他控制項為 `None`。
fn describe_community(ui: &ManagerUiState, hit: &HitId) -> Option<Description> {
    Some(match hit {
        HitId::ShelfInstall(w) => {
            let state = &ui.community_widget(*w)?.state;
            let widget = &ui.entry(*w)?.manifest.widget;
            let (name, help) = super::community::describe_button(&widget.name, state);
            Description {
                container: Some(gallery_block(*w, None, &widget.name)),
                focus_group: Some("shelf:installs".to_string()),
                ..Description::button(name, help)
            }
        }
        HitId::CommunityConnect => {
            let card = ui.community.card.as_ref()?;
            Description::button(card.button.clone(), card.title.clone())
        }
        HitId::CommunityRetry => Description::button("重試", "重新取得社群清單"),
        HitId::CommunityLink(w, i) => {
            let name = &ui.entry(*w)?.manifest.widget.name;
            let widget = ui.community_widget(*w)?;
            let fact = widget.facts.get(*i)?;
            Description {
                container: Some(gallery_block(*w, None, name)),
                ..Description::button(format!("{}：{}", fact.label, fact.value), "以瀏覽器開啟")
            }
        }
        _ => return None,
    })
}

/// 展示架的列、卡片、「加入」與尺寸選擇。
fn describe_shelf(ui: &ManagerUiState, hit: &HitId) -> Option<Description> {
    let card = |w: usize, look: &WidgetLook, size: WidgetSize| {
        let (content, full) = look_name(ui, w, look, size)?;
        let placed = gallery_paint::placed_sizes(ui, w, size, look);
        let help = match placed.iter().filter(|s| **s == size).count() {
            0 => String::new(),
            count => format!("桌面上有 {count} 個"),
        };
        Some((gallery_block(w, look.mode.as_deref(), &content), full, help))
    };
    let d = match hit {
        HitId::ShelfInstall(w) => {
            let widget = &ui.entry(*w)?.manifest.widget;
            Description {
                container: Some(gallery_block(*w, None, &widget.name)),
                focus_group: Some("shelf:installs".to_string()),
                ..Description::button(
                    format!("安裝 {}", widget.name),
                    "放進小工具庫，不會自己出現在桌面上",
                )
            }
        }
        HitId::ShelfFold(w, mode) => {
            let entry = ui.entry(*w)?;
            let id = gallery::ContentId {
                package: entry.manifest.widget.id.clone(),
                mode: mode.clone(),
            };
            let (name, count) = gallery_paint::tree_content(ui, &id)?;
            let count = gallery_paint::listed_looks(ui, &id).unwrap_or(count);
            Description {
                container: Some(gallery_block(*w, mode.as_deref(), &name)),
                focus_group: Some("shelf:contents".to_string()),
                ..Description::disclosure(
                    row_name(ui, *w, &name, count),
                    gallery::content_caption(&entry.manifest, mode.as_deref()),
                    gallery_paint::is_unfolded(ui, &id),
                )
            }
        }
        HitId::ShelfOthers(w, mode) => {
            let entry = ui.widgets.get(*w)?;
            let id = gallery::ContentId {
                package: entry.manifest.widget.id.clone(),
                mode: mode.clone(),
            };
            let (name, _) = gallery_paint::tree_content(ui, &id)?;
            let label = gallery_paint::others_label(ui, &id)?;
            Description {
                container: Some(gallery_block(*w, mode.as_deref(), &name)),
                ..Description::button(format!("{name}，{label}"), "列出或收起不符合搜尋的樣式")
            }
        }
        HitId::ShelfFoldAll => {
            let open = gallery_paint::fold_all_opens(ui, &gallery_paint::shelf_groups(ui))?;
            Description::button(gallery_paint::fold_all_label(open), "")
        }
        HitId::ShelfAdd(w, look, size) => {
            let (block, name, help) = card(*w, look, *size)?;
            let mode = look.mode.as_deref().unwrap_or("-");
            Description {
                container: Some(block),
                focus_group: Some(format!("shelf:adds:{w}:{mode}")),
                ..Description::button(
                    format!("加入「{name}」，{}", gallery::size_name(*size)),
                    help,
                )
            }
        }
        HitId::ShelfCard(w, look, size) => {
            // 畫面是預覽圖：鍵盤停在列與「加入」，不在這裡停
            let (block, name, help) = card(*w, look, *size)?;
            Description {
                container: Some(block),
                ..Description::new(
                    Role::Text,
                    format!(
                        "預覽{}：{name}，{}",
                        if gallery_paint::shows_sample(ui, *w, *size, look) {
                            "（示意）"
                        } else {
                            ""
                        },
                        gallery::size_name(*size)
                    ),
                    help,
                )
            }
        }
        HitId::ShelfSize(size) => Description::radio(
            gallery::size_name(*size),
            ui.shelf.size == *size,
            radio_group("shelf:sizes".to_string(), "卡片形狀"),
        ),
        HitId::ShelfSizeLevel(level) => Description::radio(
            level.label(),
            SizeLevel::of(ui.shelf.size) == *level,
            radio_group("shelf:levels".to_string(), "卡片尺寸"),
        ),
        _ => return None,
    };
    Some(d)
}

/// 小工具庫的控制項：展示架與搜尋欄。
fn describe_gallery(ui: &ManagerUiState, hit: &HitId) -> Option<Description> {
    if let Some(d) = describe_community(ui, hit).or_else(|| describe_shelf(ui, hit)) {
        return Some(d);
    }
    let d = match hit {
        HitId::GallerySearch => Description::new(
            Role::Edit,
            "搜尋小工具",
            "依名稱、樣式、類別、說明或套件 ID 篩選；Esc 清除",
        ),
        _ => return None,
    };
    Some(d)
}

/// 側邊欄視圖切換、收合列、單一小工具類別指派與自訂類別管理按鈕的無障礙說明。
fn describe_category_control(ui: &ManagerUiState, hit: &HitId) -> Option<Description> {
    let d = match hit {
        HitId::GalleryAddCategory => {
            Description::button("新增小工具類別", "建立一個自訂類別標籤以分類小工具")
        }
        HitId::SidebarView(m) => {
            let selected = match ui.sidebar_view {
                gallery::SidebarView::OnDesktop => *m == 0,
                gallery::SidebarView::Library => *m == 1,
            };
            let label = if *m == 1 { "小工具庫" } else { "桌面中" };
            Description::radio(
                label,
                selected,
                radio_group("sidebar:view-mode".to_string(), "側邊欄視圖"),
            )
        }
        HitId::WidgetInfoToggle(_) => Description::button(
            "套件資訊",
            "顯示版本、作者、來源、識別碼與權限，並可複製識別碼",
        ),
        HitId::WidgetInfoCopyId(_) => {
            Description::button("複製識別碼", "複製這個小工具的套件識別碼到剪貼簿")
        }
        HitId::WidgetInfoDismiss => Description::button("關閉", "關閉套件資訊面板"),
        HitId::WidgetAdvancedToggle(w) => {
            let entry = ui.widgets.get(*w)?;
            let open = ui.advanced_open.contains(&entry.instance_key);
            let form = super::visible_form(ui, entry);
            let status = super::advanced_status(&form.advanced, &entry.config_values);
            let detail = if open {
                "收合較少用的設定"
            } else {
                "展開較少用的設定"
            };
            let help = if status.is_empty() {
                detail.to_string()
            } else {
                format!("{status}；{detail}")
            };
            Description::disclosure("進階設定", help, open)
        }
        HitId::WidgetAppearanceToggle(w) => {
            let disclosed = ui.disclosed.contains(w);
            let detail = if disclosed {
                "收合「外觀與字型」設定"
            } else {
                "展開「外觀與字型」設定（卡片色調與字型覆寫）"
            };
            Description::disclosure("外觀與字型", detail, disclosed)
        }
        HitId::RenameCustomCategory(id) => {
            let name = resolve_category_descriptor(id, &ui.custom_categories).name;
            Description::button(format!("重新命名類別「{name}」"), "")
        }
        HitId::DeleteCustomCategory(id) => {
            let name = resolve_category_descriptor(id, &ui.custom_categories).name;
            Description::button(
                format!("刪除類別「{name}」"),
                "刪除這個自訂類別，原有小工具會退回預設類別",
            )
        }
        _ => return describe_font_control(ui, hit),
    };
    Some(d)
}

/// 字型選項的無障礙名稱：顯示名稱，匯入的字型加註「（已匯入）」以與內建字型區分。
fn font_choice_label(ui: &ManagerUiState, family: &str) -> String {
    if family.is_empty() {
        return "系統預設".to_string();
    }
    let name = deskkit_common::font_display_name(family);
    if super::font_ui::is_imported_family(ui, family) {
        format!("{name}（已匯入）")
    } else {
        name.to_string()
    }
}

/// 全域／單一小工具自訂字型、匯入／刪除字型檔與開源字型導引的無障礙說明。
fn describe_font_control(ui: &ManagerUiState, hit: &HitId) -> Option<Description> {
    let d = match hit {
        HitId::GlobalFont(fam) => {
            let selected = if fam.is_empty() {
                ui.widget_font.is_empty()
            } else {
                ui.widget_font.eq_ignore_ascii_case(fam)
            };
            let label = font_choice_label(ui, fam);
            Description::radio(
                label,
                selected,
                radio_group("font:global".to_string(), "全域小工具字型"),
            )
        }
        HitId::ImportFontFile => Description::button(
            "匯入字型…",
            "從本機匯入 .ttf、.otf 或 .ttc 字型檔，只供 DeskKit 使用，不會安裝到 Windows",
        ),
        HitId::RemoveImportedFont(file_name) => {
            let fam = ui
                .imported_fonts
                .iter()
                .find(|e| e.file_name == *file_name)
                .map_or(file_name.as_str(), |e| e.family_name.as_str());
            Description::button(
                format!("移除「{fam}」"),
                "移除這個匯入的字型檔（可於底部提示一鍵復原）",
            )
        }
        HitId::ToggleFontLinks => Description::button(
            if ui.font_links_expanded {
                "收合精選開源字型下載頁"
            } else {
                "展開取得更多字型…"
            },
            "檢視或隱藏精選開源字型官方下載連結",
        ),
        HitId::OpenRecommendedFont(idx) => {
            let rec = deskkit_common::RECOMMENDED_OPEN_SOURCE_FONTS.get(*idx);
            let name = rec.map_or("開源字型", |r| r.display_name);
            let sub = rec.map_or("", |r| r.subtitle);
            if let Some(dl) = rec.and_then(|r| r.direct_download) {
                Description::button(
                    format!("一鍵下載 {name}"),
                    format!(
                        "{sub}（{} · 應用程式內下載並驗證 SHA-256 後自動匯入）",
                        dl.size_hint
                    ),
                )
            } else {
                Description::button(
                    format!("下載 {name}"),
                    format!("{sub}。在瀏覽器開啟官方下載頁"),
                )
            }
        }
        HitId::WidgetFontMode(w, m) => {
            let is_custom = ui
                .widgets
                .get(*w)
                .is_some_and(|e| e.font_override.is_some());
            let label = if *m == 1 { "自訂" } else { "跟隨全域" };
            let selected = if *m == 1 { is_custom } else { !is_custom };
            Description::radio(
                label,
                selected,
                radio_group(format!("w{w}:font:mode"), "卡片字型來源"),
            )
        }
        HitId::WidgetFont(w, fam) => {
            let current = ui
                .widgets
                .get(*w)
                .and_then(|e| e.font_override.as_deref())
                .unwrap_or_default();
            let selected = if fam.is_empty() {
                current.is_empty()
            } else {
                current.eq_ignore_ascii_case(fam)
            };
            let label = font_choice_label(ui, fam);
            Description::radio(
                label,
                selected,
                radio_group(format!("w{w}:font:family"), "單一小工具自訂字型"),
            )
        }
        _ => return None,
    };
    Some(d)
}

/// 桌面上這一個小工具的名稱（與側邊欄的列和設定頁標題相同）。
fn page_name(ui: &ManagerUiState, w: usize) -> String {
    ui.widgets
        .get(w)
        .map_or_else(|| "小工具".to_string(), instances::row_name)
}

/// 套件的名稱（展示架、「已安裝」與解除安裝都以套件為單位）。
fn widget_name(ui: &ManagerUiState, w: usize) -> String {
    ui.widgets
        .get(w)
        .map_or_else(|| "小工具".to_string(), |e| e.display_name().into_owned())
}

/// 實例的完整名稱（帶模式與尺寸），同一小工具放了好幾個時才分得出是哪一個。
fn spoken_name(ui: &ManagerUiState, w: usize) -> String {
    ui.widgets.get(w).map_or_else(
        || "小工具".to_string(),
        |entry| {
            let tag = ui
                .sidebar_labels
                .get(&w)
                .and_then(|label| label.tag.as_deref());
            instances::spoken_name(entry, tag)
        },
    )
}

/// 設定欄位目前的值（未設定時為預設值）。
fn config_value<'a>(ui: &'a ManagerUiState, w: usize, key: &str) -> Option<&'a str> {
    let entry = ui.widgets.get(w)?;
    let field = entry.manifest.config.iter().find(|f| f.key == key)?;
    Some(
        entry
            .config_values
            .get(key)
            .map_or(field.default.as_str(), String::as_str),
    )
}

fn config_label(ui: &ManagerUiState, w: usize, key: &str) -> (String, String) {
    ui.widgets
        .get(w)
        .and_then(|e| e.manifest.config.iter().find(|f| f.key == key))
        .map_or_else(
            || (key.to_string(), String::new()),
            |f| (f.label.clone(), f.description.clone()),
        )
}

/// 桌面與自動啟動開關的描述。
fn describe_system_toggle(ui: &ManagerUiState, hit: &HitId) -> Option<Description> {
    if let Some((_, title, caption)) = DESKTOP_TOGGLE_ROWS.iter().find(|(id, _, _)| id == hit) {
        let on = match hit {
            HitId::ToggleLocked => ui.locked,
            HitId::ToggleHidden => ui.hidden_all,
            _ => ui.sonoma_fade,
        };
        return Some(Description::toggle(*title, *caption, on));
    }
    if hit == &HitId::ToggleCommunityCheck {
        return Some(Description::toggle(
            deskkit_common::ui_copy::STORE_AUTO_CHECK_LABEL,
            deskkit_common::ui_copy::STORE_AUTO_CHECK_CAPTION,
            ui.community.auto_check,
        ));
    }
    if hit == &HitId::ToggleAutoUpdate {
        return Some(Description::toggle(
            deskkit_common::ui_copy::UPDATE_AUTO_CHECK_LABEL,
            deskkit_common::ui_copy::UPDATE_AUTO_CHECK_CAPTION,
            ui.update.auto_check,
        ));
    }
    (hit == &HitId::ToggleAutostart).then(|| {
        let caption = if ui.autostart.caption.is_empty() {
            super::AUTOSTART_DEFAULT_CAPTION
        } else {
            ui.autostart.caption.as_str()
        };
        // 被 Windows 擋住時開關顯示關閉，按下後開啟 Windows 的啟動設定
        let on = ui.autostart.enabled && !ui.autostart.blocked_by_windows;
        Description::toggle("登入時自動啟動", caption, on)
    })
}

/// 「系統」頁、歡迎說明與載入失敗列的按鈕。
#[allow(clippy::too_many_lines)]
fn describe_package_button(ui: &ManagerUiState, hit: &HitId) -> Option<Description> {
    let busy = ui.busy_task.as_deref();
    let d = match hit {
        HitId::BtnResetLayout => Description::button(
            if ui.reset_layout {
                "已排入重新排列"
            } else {
                "重新排列小工具"
            },
            "依目前的螢幕重新排列所有小工具",
        ),
        HitId::BtnInstallPackage => Description::button(
            format!(
                "安裝小工具：{}",
                busy.map_or(super::INSTALL_BUTTON_LABEL, |_| "處理中…")
            ),
            busy.unwrap_or(super::INSTALL_CAPTION),
        ),
        HitId::BtnInstallPackageFile => Description::button(
            format!(
                "安裝小工具：{}",
                busy.map_or(super::INSTALL_FILE_BUTTON_LABEL, |_| "處理中…")
            ),
            busy.unwrap_or(super::INSTALL_CAPTION),
        ),
        HitId::UpdateAction => {
            let (name, caption) = super::update_ui::describe_update_button(&ui.update);
            Description::button(name, caption)
        }
        HitId::UpdateLink(idx) => Description::button(
            ui.update
                .links
                .get(*idx)
                .map_or_else(String::new, |(label, _)| label.clone()),
            ui.update.title.as_str(),
        ),
        HitId::BtnExportDiagnostics => Description::button(
            format!("診斷包：{}", busy.map_or("匯出…", |_| "處理中…")),
            super::DIAGNOSTICS_CAPTION,
        ),
        HitId::WelcomeDismiss => {
            Description::button("開始使用", "完成首次引導並啟用連網小工具同步")
        }
        HitId::RecoveryDismiss => Description::button("知道了", "關閉意外結束的說明"),
        HitId::RecoveryOpenReports => {
            Description::button("顯示報告", "開啟意外結束紀錄與傾印檔所在的資料夾")
        }
        HitId::RecoveryExitSafeMode => {
            Description::button("結束安全模式", "載入所有暫停的小工具並結束安全模式")
        }
        HitId::RecoveryReviewWidgets => {
            Description::button("逐一檢查…", "前往「系統」，逐一載入被暫停的小工具")
        }
        HitId::RecoveryLoadOthers => Description::button(
            "載入其餘小工具",
            "載入其他暫停的小工具；可能導致意外結束的那一個維持暫停",
        ),
        HitId::RetryWidget(w) => {
            let paused = ui.widgets.get(*w).is_some_and(|e| e.safe_mode_paused);
            let verb = if paused { "載入" } else { "重試載入" };
            Description::button(format!("{verb}「{}」", widget_name(ui, *w)), "")
        }
        HitId::ReinstallWidget(w) => {
            Description::button(format!("重新安裝「{}」…", widget_name(ui, *w)), "")
        }
        HitId::OpenLogFolder => Description::button("開啟日誌資料夾", ""),
        HitId::OpenStartupSettings => {
            Description::button("開啟 Windows 啟動設定", "在那裡把 DeskKit 切換為「開啟」")
        }
        HitId::UndoRemoval => Description::button(
            ui.undo.as_ref().map_or_else(
                || "復原".to_string(),
                |u| format!("復原解除安裝「{}」", u.name),
            ),
            "",
        ),
        HitId::UndoCategoryDelete => Description::button(
            ui.undo_category.as_ref().map_or_else(
                || "復原".to_string(),
                |u| format!("復原刪除類別「{}」", u.category.name),
            ),
            "",
        ),
        HitId::UndoFontRemove => Description::button(
            ui.undo_font.as_ref().map_or_else(
                || "復原".to_string(),
                |u| format!("復原字型「{}」", u.entry.family_name),
            ),
            "",
        ),
        HitId::UndoListItem => Description::button(
            ui.undo_list
                .as_ref()
                .map_or_else(|| "復原".to_string(), |u| format!("復原移除「{}」", u.name)),
            "",
        ),
        HitId::UndoResetLayout => {
            Description::button("復原重新排列小工具", "將桌面小工具還原到重新排列前的位置")
        }
        HitId::InlineEditReveal => {
            let revealed = ui.inline_edit.as_ref().is_some_and(|e| e.revealed);
            Description::button(
                if revealed {
                    "隱藏密鑰"
                } else {
                    "顯示密鑰"
                },
                "切換輸入欄位中的遮罩顯示",
            )
        }
        HitId::InlineEditCommit if renaming_scene(ui) => Description::button(
            deskkit_common::ui_copy::SCENE_RENAME_SAVE_A11Y,
            deskkit_common::ui_copy::SCENE_RENAME_SAVE_HELP,
        ),
        HitId::InlineEditCancel if renaming_scene(ui) => Description::button(
            deskkit_common::ui_copy::SCENE_RENAME_CANCEL_A11Y,
            deskkit_common::ui_copy::SCENE_RENAME_CANCEL_HELP,
        ),
        HitId::InlineEditCommit => Description::button("儲存設定", "儲存目前輸入的內容（Enter）"),
        HitId::InlineEditCancel => Description::button("取消編輯", "放棄修改並關閉輸入欄（Esc）"),
        HitId::ConsentInstall => {
            let label = ui.consent.as_ref().map(|c| c.summary.confirm_label());
            Description::button(label.unwrap_or("安裝"), "只安裝你信任的來源")
        }
        HitId::ConsentCancel => {
            let update = ui.consent.as_ref().is_some_and(|c| c.summary.is_update());
            let help = if update {
                "不更新，保留目前的版本"
            } else {
                "不安裝，關閉此面板"
            };
            Description::button("取消", help)
        }
        HitId::CloseButton => Description::button("關閉", "關閉管理中心（Esc）"),
        HitId::MinimizeButton => Description::button("最小化", "將管理中心縮至工作列"),
        HitId::MaximizeButton => Description::button(
            if ui.window_maximized {
                "還原大小"
            } else {
                "最大化"
            },
            "切換管理中心最大化或還原視窗尺寸",
        ),
        HitId::NavTab(tab) => {
            let w = tab.saturating_sub(MANAGER_FIRST_WIDGET_TAB);
            let help = ui
                .widgets
                .get(w)
                .map(|e| {
                    e.status_note
                        .clone()
                        .filter(|_| e.enabled)
                        .unwrap_or_else(|| format!("版本 {}", e.manifest.widget.version))
                })
                .unwrap_or_default();
            Description {
                container: Some(Container {
                    key: "list:installed".to_string(),
                    name: "已安裝".to_string(),
                    kind: ContainerKind::List,
                }),
                ..Description::new(Role::ListItem, widget_name(ui, w), help)
            }
        }
        _ => return None,
    };
    Some(d)
}

/// 小工具設定頁上的控制項。
#[allow(clippy::too_many_lines)]
fn describe_widget_control(ui: &ManagerUiState, hit: &HitId) -> Option<Description> {
    let d = match hit {
        HitId::WidgetShow(w) => Description::button(
            format!("{}：{}", instances::LABEL_SHOW, page_name(ui, *w)),
            "設定都還在，加入後會照原本的樣子顯示",
        ),
        HitId::WidgetDuplicate(w) | HitId::SidebarDuplicate(w) => Description::button(
            format!("{}：{}", instances::LABEL_DUPLICATE, spoken_name(ui, *w)),
            "設定、尺寸與外觀都相同；進行中的計時不會複製",
        ),
        HitId::WidgetRemove(w) | HitId::SidebarRemove(w) => Description::button(
            format!("{}：{}", instances::LABEL_REMOVE, spoken_name(ui, *w)),
            "20 秒內可以復原",
        ),
        HitId::WidgetSizeSeg(w, s) => {
            let entry = ui.widgets.get(*w)?;
            let size = *entry.manifest.widget.sizes.get(*s)?;
            Description::radio(
                size_label_zh(size),
                entry.selected_size == size,
                radio_group(format!("w{w}:size"), "形狀"),
            )
        }
        HitId::WidgetSizeLevel(w, level) => {
            let entry = ui.widgets.get(*w)?;
            Description::radio(
                level.label(),
                SizeLevel::of(entry.selected_size) == *level,
                radio_group(format!("w{w}:level"), "尺寸"),
            )
        }
        HitId::ConfigBool(w, k) => {
            let (label, caption) = config_label(ui, *w, k);
            let on = config_value(ui, *w, k).is_some_and(|v| v == "true" || v == "1");
            Description::toggle(label, caption, on)
        }
        HitId::ConfigChoice(w, k, o) => {
            let field = ui
                .widgets
                .get(*w)?
                .manifest
                .config
                .iter()
                .find(|f| &f.key == k)?;
            let option = field.options.get(*o)?;
            let current = config_value(ui, *w, k).unwrap_or_default();
            let selected = super::current_option(field, current) == *o;
            let mut d = Description::radio(
                option.label.clone(),
                selected,
                radio_group(format!("w{w}:choice:{k}"), &field.label),
            );
            // 說明只放在目前的選項：Tab 進入分組時朗讀一次，方向鍵切換時不重複
            if selected {
                d.help.clone_from(&field.description);
            }
            d
        }
        HitId::ConfigDropdown(w, k) => {
            let (label, caption) = config_label(ui, *w, k);
            let field = ui
                .widgets
                .get(*w)?
                .manifest
                .config
                .iter()
                .find(|f| &f.key == k)?;
            let current = config_value(ui, *w, k).unwrap_or_default();
            Description {
                value: field
                    .options
                    .get(super::current_option(field, current))
                    .map(|o| o.label.clone()),
                expanded: Some(ui.menu.as_ref().is_some_and(|m| m.anchor == *hit)),
                ..Description::new(Role::ComboBox, label, caption)
            }
        }
        HitId::ConfigNumberDec(w, k) | HitId::ConfigNumberInc(w, k) => {
            describe_number_config(ui, *w, k, matches!(hit, HitId::ConfigNumberInc(..)))
        }
        HitId::ConfigTextEdit(w, k) => {
            let (label, _) = config_label(ui, *w, k);
            let value = config_value(ui, *w, k).unwrap_or_default().trim();
            // 密鑰與私人網址不朗讀內容（與畫面上的遮罩一致）
            let shown = if value.is_empty() {
                "未設定"
            } else if is_sensitive_config_key(k) {
                "已設定"
            } else {
                value
            };
            let verb = if super::folder_field::is_folder(ui, *w, k) {
                "選擇資料夾"
            } else {
                "編輯"
            };
            Description::button(format!("{label}：{verb}"), shown)
        }
        HitId::WidgetAction(w, a) => {
            let manifest = &ui.widgets.get(*w)?.manifest;
            let (_, act) = manager_action_indices(manifest)
                .into_iter()
                .find(|(idx, _)| idx == a)?;
            let row = act.label.trim_end_matches(['…', '.']);
            let button = act.effective_button_label();
            let name = if row == button.trim_end_matches(['…', '.']) {
                button.to_string()
            } else {
                format!("{row}：{button}")
            };
            Description::button(name, "")
        }
        HitId::Device(w, hit) => {
            let (name, help) = super::device_notes::describe(ui, *w, *hit);
            Description::button(name, help)
        }
        HitId::WidgetUninstall(w) => {
            let name = widget_name(ui, *w);
            if ui.active_tab == MANAGER_FIRST_WIDGET_TAB + w {
                Description::button(
                    deskkit_common::ui_copy::LABEL_UNINSTALL_WIDGET,
                    format!("解除安裝「{name}」"),
                )
            } else {
                Description::button(format!("解除安裝「{name}」"), "")
            }
        }
        _ => return None,
    };
    Some(d)
}

fn describe_number_config(ui: &ManagerUiState, w: usize, k: &str, is_inc: bool) -> Description {
    let (label, _) = config_label(ui, w, k);
    let (name, unit) = split_label_unit(&label);
    let value = config_value(ui, w, k).unwrap_or_default();
    let verb = if is_inc { "增加" } else { "減少" };
    let help = if unit.is_empty() {
        format!("目前 {value}")
    } else {
        format!("目前 {value} {unit}")
    };
    Description::button(format!("{verb}「{name}」"), help)
}

/// 色調自訂控制項（色盤、滑桿、還原與來源切換）。
fn describe_tone_control(ui: &ManagerUiState, hit: &HitId) -> Option<Description> {
    let d = match hit {
        HitId::WidgetToneMode(w, m) => {
            let custom = ui
                .widgets
                .get(*w)
                .is_some_and(|e| e.tone_override.is_some());
            let label = if *m == 0 { "跟隨全域" } else { "自訂" };
            let selected = (*m == 1) == custom;
            Description::radio(
                label,
                selected,
                radio_group(format!("w{w}:tone-mode"), "色調來源"),
            )
        }
        HitId::ToneSwatch(target, idx) => {
            let tone = match target {
                ToneTarget::Global => ui.widget_tone,
                ToneTarget::Widget(w) => ui
                    .widgets
                    .get(*w)
                    .and_then(|e| e.tone_override)
                    .unwrap_or(ui.widget_tone),
            };
            let group_key = match target {
                ToneTarget::Global => "tone:swatches".to_string(),
                ToneTarget::Widget(w) => format!("w{w}:tone:swatches"),
            };
            let name = TINT_SWATCHES.get(*idx).map_or("色調", |s| s.name);
            Description::radio(
                format!("色盤：{name}"),
                tone.matched_swatch() == Some(*idx),
                radio_group(group_key, "精選色盤"),
            )
        }
        HitId::ToneSlider(target, kind) => {
            let tone = ui.tone_of(*target);
            let val = kind.format_value(tone);
            let (value, min, max, small_step, large_step) = kind.range_bounds(tone);
            Description {
                range: Some(RangeInfo {
                    value,
                    min,
                    max,
                    small_step,
                    large_step,
                }),
                ..Description::new(
                    Role::Slider,
                    kind.label(),
                    format!("目前 {val}；使用左右方向鍵、Home／End 或拖曳滑桿調整"),
                )
            }
        }
        HitId::ToneShadow(target) => {
            Description::toggle(super::tone_ui::SHADOW_LABEL, "", ui.tone_of(*target).shadow)
        }
        HitId::ToneReset(_) => Description::button("還原預設色調", "恢復外觀預設色調與不透明度"),
        _ => return None,
    };
    Some(d)
}

/// 「系統」頁可收合群組標題：名稱＝群組的可見標題，以 Toggle 狀態與說明文字
/// 表達收合／展開（漸進式揭露群組，標題列整列可點）。
fn describe_collapsible_group(ui: &ManagerUiState, hit: &HitId) -> Option<Description> {
    let HitId::ToggleGroup(group) = hit else {
        return None;
    };
    let collapsed = ui.collapsed.collapsed(*group);
    let name = match group {
        CollapsibleGroup::Scenes => deskkit_common::ui_copy::SCENES_TITLE,
        CollapsibleGroup::Stacks => deskkit_common::ui_copy::MANAGER_STACKS_TITLE,
        CollapsibleGroup::Notify => deskkit_common::ui_copy::MANAGER_NOTIFY_TITLE,
        CollapsibleGroup::Installed => "已安裝",
        CollapsibleGroup::Categories => "自訂類別",
    };
    let help = if collapsed {
        "已收合；點擊標題展開"
    } else {
        "已展開；點擊標題收合"
    };
    Some(Description::toggle(name, help, !collapsed))
}

/// 命中區的名稱、角色與狀態。
fn describe(ui: &ManagerUiState, hit: &HitId) -> Description {
    if let HitId::ThemeSeg(i) = hit {
        let selected = theme_to_seg_index(ui.theme_follows_system, ui.preferred_theme) == *i;
        let mut d = Description::radio(
            THEME_SEG_LABELS.get(*i).copied().unwrap_or("外觀"),
            selected,
            radio_group("group:theme".to_string(), "外觀"),
        );
        if ui.system_high_contrast {
            d.help = "由系統高對比控制".to_string();
        }
        return d;
    }
    if let HitId::AccentSeg(i) = hit {
        let labels = &deskkit_common::ui_copy::ACCENT_CHOICE_LABELS;
        let selected = (*i == 0) == ui.accent_follows_system;
        return Description::radio(
            labels.get(*i).copied().unwrap_or_default(),
            selected,
            radio_group(
                "group:accent".to_string(),
                deskkit_common::ui_copy::LABEL_ACCENT_COLOR,
            ),
        );
    }
    if let HitId::UpdateRateSeg(i) = hit {
        let (name, title, selected) = update_rate_ui::describe(ui, *i);
        let mut d =
            Description::radio(name, selected, radio_group("group:rate".to_string(), title));
        d.help = update_rate_ui::CAPTION.to_string();
        return d;
    }
    describe_system_toggle(ui, hit)
        .or_else(|| describe_gallery(ui, hit))
        .or_else(|| describe_category_control(ui, hit))
        .or_else(|| describe_package_button(ui, hit))
        .or_else(|| describe_widget_control(ui, hit))
        .or_else(|| describe_tone_control(ui, hit))
        .or_else(|| describe_stack_control(ui, hit))
        .or_else(|| describe_scene_control(ui, hit))
        .or_else(|| describe_notify_control(ui, hit))
        .or_else(|| describe_account_control(ui, hit))
        .or_else(|| describe_collapsible_group(ui, hit))
        .unwrap_or_else(|| Description::button(hit_key(hit), ""))
}

/// 判斷是否為圓角類別膠囊（小工具庫與單一卡片頁的膠囊皆採 `CompactOutset` 避免 8 DIP 間距內碰撞）。
fn is_category_pill_hit(hit: &HitId, bounds: FocusRect) -> bool {
    matches!(
        hit,
        HitId::GalleryAddCategory
            | HitId::GlobalFont(_)
            | HitId::ImportFontFile
            | HitId::RemoveImportedFont(_)
            | HitId::OpenRecommendedFont(_)
            | HitId::WidgetFont(..)
    ) || (matches!(hit, HitId::RenameCustomCategory(_))
        && (bounds.height() - CAT_PILL_RADIUS * 2.0).abs() < 1.0)
}

/// 圖磚排成好幾列時，上下鍵移到相鄰一列最接近的圖磚；已在邊緣時停在原處。
/// 分組只有一列（分段控制等）時為 `None`，由呼叫端改為前後移動。
#[must_use]
pub fn tile_in_adjacent_row(items: &[A11yItem], current: &str, down: bool) -> Option<String> {
    let here = items.iter().find(|i| i.key == current)?;
    let group = here.focus_group.as_ref()?;
    let others = || {
        items
            .iter()
            .filter(|i| i.focus_group.as_ref() == Some(group) && i.enabled && i.focusable)
    };
    if here.role != Role::Radio || others().all(|i| (i.bounds.top - here.bounds.top).abs() < 1.0) {
        return None;
    }
    let center = f32::midpoint(here.bounds.left, here.bounds.right);
    let distance = |i: &A11yItem| {
        let rows = (i.bounds.top - here.bounds.top).abs();
        let cols = (f32::midpoint(i.bounds.left, i.bounds.right) - center).abs();
        (rows, cols)
    };
    others()
        .filter(|i| {
            let dy = i.bounds.top - here.bounds.top;
            if down { dy > 1.0 } else { dy < -1.0 }
        })
        .min_by(|a, b| {
            let (a, b) = (distance(a), distance(b));
            a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
        })
        .or(Some(here))
        .map(|i| i.key.clone())
}

/// 控制項的視覺範圍與焦點環形狀（由命中區推算：開關列的命中區是整列、分段與增減器的命中區比圖形大）。
#[allow(clippy::too_many_lines)]
fn visual_and_ring(hit: &HitId, bounds: FocusRect, role: Role) -> (FocusRect, RingShape) {
    if is_category_pill_hit(hit, bounds) {
        return (
            bounds,
            RingShape::CompactOutset {
                radius: CAT_PILL_RADIUS,
            },
        );
    }
    match (hit, role) {
        (HitId::ConfigNumberDec(..), _) => {
            let half = FocusRect::new(
                bounds.left + 6.0,
                bounds.top,
                bounds.right,
                bounds.bottom - 6.0,
            );
            let stepper = FocusRect::new(
                half.left,
                half.top - STEPPER_H * 0.5,
                half.right,
                half.bottom,
            );
            (half, RingShape::StepperHalf { stepper })
        }
        (HitId::ConfigNumberInc(..), _) => {
            let half = FocusRect::new(
                bounds.left + 6.0,
                bounds.top + 6.0,
                bounds.right,
                bounds.bottom,
            );
            let stepper = FocusRect::new(
                half.left,
                half.top,
                half.right,
                half.bottom + STEPPER_H * 0.5,
            );
            (half, RingShape::StepperHalf { stepper })
        }
        (_, Role::Toggle) => {
            let right = bounds.right - CARD_PAD;
            let top = bounds.top + (bounds.height() - TOGGLE_H) * 0.5;
            (
                FocusRect::new(right - TOGGLE_W, top, right, top + TOGGLE_H),
                RingShape::Outset {
                    radius: TOGGLE_H * 0.5,
                },
            )
        }
        (HitId::ToneSwatch(..), _) => {
            let cx = f32::midpoint(bounds.left, bounds.right);
            let cy = f32::midpoint(bounds.top, bounds.bottom);
            let r = SWATCH_DIAMETER * 0.5;
            (
                FocusRect::new(cx - r, cy - r, cx + r, cy + r),
                RingShape::CompactOutset { radius: r },
            )
        }
        (HitId::ToneSlider(..), _) => (bounds, RingShape::Outset { radius: 8.0 }),
        (HitId::WidgetAdvancedToggle(_) | HitId::WidgetAppearanceToggle(_), _) => {
            (bounds.inflate(-4.0), RingShape::Inset { radius: 8.0 })
        }
        (HitId::SidebarView(_) | HitId::ShelfSize(_) | HitId::ShelfSizeLevel(_), _) => {
            (bounds, RingShape::Inset { radius: 4.5 })
        }
        (HitId::ShelfFold(..), _) => (bounds.inflate(-3.0), RingShape::Inset { radius: 8.0 }),
        // 圖磚選項（圖片加標籤，比分段控制高得多）：焦點環圍住整個圖磚
        (_, Role::Radio) if bounds.height() > super::CONTROL_H * 2.0 => {
            (bounds, RingShape::CompactOutset { radius: 10.0 })
        }
        (_, Role::Radio) => (
            FocusRect::new(
                bounds.left + 2.0,
                bounds.top + 4.0,
                bounds.right - 2.0,
                bounds.bottom - 4.0,
            ),
            RingShape::Inset { radius: 5.0 },
        ),
        (_, Role::TabItem) => (
            bounds,
            RingShape::Inset {
                radius: SIDEBAR_PILL_RADIUS,
            },
        ),
        (HitId::ToggleFontLinks, _) | (_, Role::ListItem) => {
            (bounds, RingShape::Inset { radius: 8.0 })
        }
        (HitId::CloseButton | HitId::MinimizeButton | HitId::MaximizeButton, _) => {
            (bounds, RingShape::Outset { radius: 7.0 })
        }
        (HitId::GallerySearch, _) => (
            bounds,
            RingShape::Outset {
                radius: SEARCH_RADIUS,
            },
        ),
        // 文字按鈕是膠囊形（圓角 = 高度一半），焦點環沿著同一個外形
        (_, Role::Button) if is_capsule_button(bounds) => (bounds, capsule_ring(bounds)),
        _ => (bounds, RingShape::Outset { radius: 6.0 }),
    }
}

/// 一般文字按鈕（膠囊形）的點擊範圍：與控制項等高，且明顯寬於高（排除方形圖示按鈕）。
fn is_capsule_button(bounds: FocusRect) -> bool {
    let h = bounds.height();
    h <= super::CONTROL_H + 0.5 && bounds.width() > h * 1.5
}

/// 膠囊按鈕的焦點環：圓角為高度一半。
fn capsule_ring(bounds: FocusRect) -> RingShape {
    RingShape::Outset {
        radius: bounds.height() * 0.5,
    }
}

fn hit_item(ui: &ManagerUiState, zone: &HitZone, region: Region, enabled: bool) -> A11yItem {
    let d = describe(ui, &zone.id);
    let bounds = to_rect(zone.rect);
    let (mut rect, ring) = visual_and_ring(&zone.id, bounds, d.role);
    // 右上角三顆視窗控制鈕在最大化時 `bounds` 向上／向右延伸支援 Fitts's Law，焦點環仍貼齊視覺按鈕（P1-2）
    if let Some(vis) =
        super::window_caption_visual_rect(&zone.id, ui.window_width_dip, ui.window_maximized)
    {
        rect = to_rect(vis);
    }
    A11yItem {
        key: hit_key(&zone.id),
        hit: Some(zone.id.clone()),
        role: d.role,
        name: d.name,
        help: d.help,
        rect,
        bounds,
        enabled,
        focusable: !matches!(
            zone.id,
            HitId::CloseButton
                | HitId::MinimizeButton
                | HitId::MaximizeButton
                | HitId::ShelfCard(..)
        ),
        toggled: d.toggled,
        selected: d.selected,
        expanded: d.expanded,
        value: d.value,
        range: d.range,
        // 一般群組（小工具庫區塊）只是結構：裡面的按鈕各自是停駐點，不依容器分組
        focus_group: d.focus_group.or_else(|| {
            d.container
                .as_ref()
                .filter(|c| c.kind != ContainerKind::Group)
                .map(|c| c.key.clone())
        }),
        container: d.container,
        region,
        ring,
        live: false,
    }
}

/// 內容區的命中區所在的區域：小工具庫清單內的項目被固定頁首遮住的部分不可見。
fn content_region(ui: &ManagerUiState, hit: &HitId) -> Region {
    if ui.in_gallery_list(hit) {
        Region::GalleryList
    } else {
        Region::Content
    }
}

fn text_item(zone: &InfoZone, region: Region) -> A11yItem {
    A11yItem {
        key: zone.key.clone(),
        hit: None,
        role: Role::Text,
        name: zone.name.clone(),
        help: zone.help.clone(),
        rect: zone.rect,
        bounds: zone.rect,
        enabled: true,
        focusable: false,
        toggled: None,
        selected: None,
        expanded: None,
        value: None,
        range: None,
        container: None,
        focus_group: None,
        region,
        ring: RingShape::Outset { radius: 0.0 },
        live: zone.live,
    }
}

/// 側邊欄頂端（進場位移；與繪製共用，減少動態時為 0）。
fn slide_y(ui: &ManagerUiState) -> f32 {
    super::entrance_slide_y(ui)
}

/// 側邊欄列的說明：目前的狀態，需要注意時說明原因。
fn sidebar_row_help(ui: &ManagerUiState, w: usize) -> String {
    let Some(entry) = ui.widgets.get(w) else {
        return String::new();
    };
    let state = instances::instance_state(ui, entry);
    match state {
        InstanceState::Shown | InstanceState::Hidden => state.label().to_string(),
        _ => instances::state_caption(state, entry),
    }
}

/// 側邊欄列尾的「複製此實例」與「從桌面移除」：螢幕閱讀器在每一列都找得到；鍵盤只在焦點所在的列上
/// 停留（按 Tab 進入），不會讓清單的停駐點變成三倍。
fn sidebar_row_actions(
    ui: &ManagerUiState,
    w: usize,
    top: f32,
    container: &Container,
) -> Vec<A11yItem> {
    let Some(entry) = ui.widgets.get(w) else {
        return Vec::new();
    };
    let can_duplicate = instances::instance_state(ui, entry).can_duplicate();
    let focusable = instances::row_has_focus(ui, w);
    instances::row_actions(w, top, can_duplicate)
        .into_iter()
        .filter_map(|(hit, rect)| {
            let d = describe_widget_control(ui, &hit)?;
            Some(A11yItem {
                key: hit_key(&hit),
                hit: Some(hit),
                role: d.role,
                name: d.name,
                help: d.help,
                rect,
                bounds: rect,
                enabled: true,
                focusable,
                toggled: None,
                selected: None,
                expanded: None,
                value: None,
                range: None,
                container: Some(container.clone()),
                focus_group: None,
                region: Region::SidebarList,
                ring: RingShape::Inset { radius: 5.0 },
                live: false,
            })
        })
        .collect()
}

/// 「小工具庫」樹的一列 `(動作, 名稱, 說明, 展開狀態)`。
fn tree_row(
    ui: &ManagerUiState,
    categories: &[super::ia::ShelfCategoryRow],
    row: &SidebarRow,
) -> Option<(HitId, String, String, Option<bool>)> {
    match row {
        SidebarRow::Category(id) if id == super::ia::SHELF_MORE => {
            let name = super::ia::SHELF_MORE_NAME;
            let official = ui.available.len();
            let mut name = match official {
                0 => name.to_string(),
                n => format!("{name}，{n} 個可以安裝"),
            };
            if ui.more_count() > official {
                name = format!("{name}，{} 個有更新", ui.more_count() - official);
            }
            let help = if ui.community.enabled {
                "列出還沒安裝的官方小工具與社群小工具"
            } else {
                "列出還沒安裝的官方小工具"
            };
            let help = help.to_string();
            Some((HitId::ShelfCategory(id.clone()), name, help, None))
        }
        SidebarRow::Category(id) => {
            let category = categories.iter().find(|c| c.id == *id)?;
            let open = gallery_paint::category_has_contents(ui, id)
                .then(|| ui.shelf.tree_open.contains(id));
            Some((
                HitId::ShelfCategory(id.clone()),
                category.name.clone(),
                "只列出這個類別的小工具".to_string(),
                open,
            ))
        }
        SidebarRow::Content(id) => {
            let (name, count) = gallery_paint::tree_content(ui, id)?;
            Some((
                HitId::ShelfContent(id.clone()),
                format!("{name}，{count} 種樣式"),
                String::new(),
                None,
            ))
        }
        SidebarRow::Widget(_) => None,
    }
}

/// 側邊欄：固定分頁 +「桌面中」視圖的每個已啟用實例一頁（或「小工具庫」視圖的家族列；
/// 包含捲出可視範圍的列，鍵盤才能到達）。
#[allow(clippy::too_many_lines)]
fn sidebar_items(ui: &ManagerUiState) -> (Vec<A11yItem>, Vec<A11yItem>) {
    let slide = slide_y(ui);
    let container = Container {
        key: "sidebar".to_string(),
        name: "側邊欄".to_string(),
        kind: ContainerKind::TabList,
    };
    let tab_item = |tab: usize, rect: FocusRect, region: Region| {
        let (name, help) = if let Some(label) = SYS_NAV_LABELS.get(tab) {
            ((*label).to_string(), String::new())
        } else {
            let w = tab - MANAGER_FIRST_WIDGET_TAB;
            (spoken_name(ui, w), sidebar_row_help(ui, w))
        };
        A11yItem {
            key: format!("nav:{tab}"),
            hit: Some(HitId::NavTab(tab)),
            role: Role::TabItem,
            name,
            help,
            rect,
            bounds: rect,
            enabled: true,
            focusable: true,
            toggled: None,
            selected: Some(ui.active_tab == tab),
            expanded: None,
            value: None,
            range: None,
            container: Some(container.clone()),
            focus_group: Some(container.key.clone()),
            region,
            ring: RingShape::Inset {
                radius: SIDEBAR_PILL_RADIUS,
            },
            live: false,
        }
    };
    let fixed_tabs: Vec<A11yItem> = (0..MANAGER_FIRST_WIDGET_TAB)
        .map(|tab| {
            let top = sidebar_sys_y(tab) + slide;
            let rect = FocusRect::new(10.0, top, SIDEBAR_WIDTH_DIP - 10.0, top + SIDEBAR_ROW_H);
            tab_item(tab, rect, Region::Sidebar)
        })
        .collect();
    let mut list_items = Vec::new();
    let list_top = SIDEBAR_LIST_TOP + slide - ui.sidebar_scroll.current;
    let categories = gallery_paint::shelf_category_rows(ui);
    let highlighted = gallery_paint::highlighted_row(ui);
    for (row, local_y) in &ui.sidebar.rows {
        let top = list_top + *local_y;
        match row {
            SidebarRow::Widget(w) => {
                let rect = FocusRect::new(10.0, top, SIDEBAR_WIDTH_DIP - 10.0, top + SIDEBAR_ROW_H);
                list_items.push(tab_item(
                    MANAGER_FIRST_WIDGET_TAB + *w,
                    rect,
                    Region::SidebarList,
                ));
                list_items.extend(sidebar_row_actions(ui, *w, top, &container));
            }
            SidebarRow::Category(_) | SidebarRow::Content(_) => {
                let Some((hit, name, help, expanded)) = tree_row(ui, &categories, row) else {
                    continue;
                };
                let rect = FocusRect::new(10.0, top, SIDEBAR_WIDTH_DIP - 10.0, top + SIDEBAR_ROW_H);
                list_items.push(A11yItem {
                    key: hit_key(&hit),
                    hit: Some(hit),
                    role: Role::TabItem,
                    name,
                    help,
                    rect,
                    bounds: rect,
                    enabled: true,
                    focusable: true,
                    toggled: None,
                    selected: Some(highlighted.as_ref() == Some(row)),
                    expanded,
                    value: None,
                    range: None,
                    container: Some(container.clone()),
                    focus_group: Some(container.key.clone()),
                    region: Region::SidebarList,
                    ring: RingShape::Inset {
                        radius: SIDEBAR_PILL_RADIUS,
                    },
                    live: false,
                });
            }
        }
    }
    (fixed_tabs, list_items)
}

/// 依閱讀順序排序項目（以控制項的視覺範圍為準）。
fn sort_items(items: &mut Vec<A11yItem>) {
    let mut order: Vec<FocusItem<usize>> = items
        .iter()
        .enumerate()
        .map(|(i, it)| FocusItem {
            key: i,
            group: None,
            // 同一列的卡片高矮不一、底部對齊：以底緣排序，閱讀順序才會由左到右
            rect: if matches!(it.hit, Some(HitId::ShelfCard(..))) {
                FocusRect::new(
                    it.rect.left,
                    it.rect.bottom - 1.0,
                    it.rect.right,
                    it.rect.bottom,
                )
            } else {
                it.rect
            },
            enabled: true,
            selected: false,
        })
        .collect();
    sort_reading_order(&mut order);
    let mut taken: Vec<Option<A11yItem>> = items.drain(..).map(Some).collect();
    items.extend(
        order
            .iter()
            .filter_map(|o| taken.get_mut(o.key).and_then(Option::take)),
    );
}

/// 同一個識別碼出現多次（例如每個載入失敗列都有「日誌」）時，第二個起加上序號。
fn dedupe_keys(items: &mut [A11yItem]) {
    let mut seen: HashSet<String> = HashSet::with_capacity(items.len());
    for item in items {
        if seen.insert(item.key.clone()) {
            continue;
        }
        let mut n = 2usize;
        loop {
            let candidate = format!("{}#{n}", item.key);
            if seen.insert(candidate.clone()) {
                item.key = candidate;
                break;
            }
            n += 1;
        }
    }
}

/// 由最近一次繪製的命中區與介面狀態產生全部項目（依焦點順序：視窗按鈕 → 側邊欄 → 內容由上到下、由左到右）。
pub fn collect_items(ui: &ManagerUiState) -> Vec<A11yItem> {
    let mut out: Vec<A11yItem> = Vec::with_capacity(ui.hits.len() + ui.widgets.len() + 4);
    if ui.consent.is_some() {
        out.extend(ui.info_zones.iter().map(|z| text_item(z, Region::Dialog)));
        out.extend(
            ui.hits
                .iter()
                .filter(|z| matches!(z.id, HitId::ConsentCancel | HitId::ConsentInstall))
                .map(|z| hit_item(ui, z, Region::Dialog, true)),
        );
        sort_items(&mut out);
        dedupe_keys(&mut out);
        return out;
    }
    if ui.scenes.sheet.is_some() {
        // 匯入工作表（`R-27`）：與同意面板一樣，焦點限制在工作表內
        out.extend(ui.info_zones.iter().map(|z| text_item(z, Region::Dialog)));
        out.extend(
            ui.hits
                .iter()
                .filter(|z| matches!(z.id, HitId::SceneSheet(_)))
                .map(|z| hit_item(ui, z, Region::Dialog, true)),
        );
        sort_items(&mut out);
        dedupe_keys(&mut out);
        return out;
    }
    if ui.accounts.sheet_open() {
        // 登出的確認工作表：焦點同樣限制在工作表內
        out.extend(ui.info_zones.iter().map(|z| text_item(z, Region::Dialog)));
        out.extend(
            ui.hits
                .iter()
                .filter(|z| matches!(z.id, HitId::Account(..)))
                .map(|z| hit_item(ui, z, Region::Dialog, true)),
        );
        sort_items(&mut out);
        dedupe_keys(&mut out);
        return out;
    }
    // 依 Windows 右上角視覺順序（由左至右：最小化 → 最大化／還原 → 關閉，對應 B12）
    for chrome_id in [
        HitId::MinimizeButton,
        HitId::MaximizeButton,
        HitId::CloseButton,
    ] {
        if let Some(btn) = ui.hits.iter().find(|z| z.id == chrome_id) {
            out.push(hit_item(ui, btn, Region::Chrome, true));
        }
    }
    let (fixed_tabs, list_items) = sidebar_items(ui);
    out.extend(fixed_tabs);
    // 依視覺由上到下順序：「桌面中／小工具庫」位於固定分頁之下、小工具清單之上
    out.extend(
        ui.hits
            .iter()
            .filter(|z| matches!(z.id, HitId::SidebarView(_)))
            .map(|z| hit_item(ui, z, Region::Sidebar, true)),
    );
    out.extend(list_items);
    let mut content: Vec<A11yItem> = ui
        .hits
        .iter()
        .filter(|z| match z.id {
            HitId::CloseButton
            | HitId::MinimizeButton
            | HitId::MaximizeButton
            | HitId::SidebarView(_)
            | HitId::SidebarDuplicate(_)
            | HitId::SidebarRemove(_)
            // 選單的項目另外加在最後（含捲出範圍的項目）
            | HitId::MenuItem(_)
            | HitId::MenuPanel
            | HitId::MenuBackdrop => false,
            // 側邊欄的列已由狀態產生（含捲出範圍的列）
            HitId::NavTab(_)
            | HitId::ShelfCategory(_)
            | HitId::ShelfTree(_)
            | HitId::ShelfContent(_) => z.rect.left >= SIDEBAR_WIDTH_DIP,
            _ => true,
        })
        .map(|z| hit_item(ui, z, content_region(ui, &z.id), true))
        .chain(
            ui.inert_hits
                .iter()
                .map(|z| hit_item(ui, z, content_region(ui, &z.id), false)),
        )
        .chain(ui.info_zones.iter().map(|z| {
            // 小工具庫清單內的文字（載入失敗原因、找不到結果）隨清單捲動
            let in_list = ui.active_tab == MANAGER_TAB_GALLERY && z.key.starts_with('g');
            text_item(
                z,
                if in_list {
                    Region::GalleryList
                } else {
                    Region::Content
                },
            )
        }))
        .collect();
    sort_items(&mut content);
    out.extend(content);
    dedupe_keys(&mut out);
    out.extend(menu_items(ui));
    out
}

/// 開啟中選單的項目（依清單順序，含捲出可視範圍的項目，輔助技術才讀得到全部選項）。
fn menu_items(ui: &ManagerUiState) -> Vec<A11yItem> {
    let Some(menu) = ui.menu.as_ref() else {
        return Vec::new();
    };
    let choice = menu.kind == super::dropdown::MenuKind::Choice;
    let container = Container {
        key: MENU_KEY.to_string(),
        name: menu.name.clone(),
        kind: if choice {
            ContainerKind::OptionList
        } else {
            ContainerKind::Menu
        },
    };
    menu.items()
        .filter_map(|(i, item)| {
            let rect = menu.row_rect(i)?;
            Some(A11yItem {
                key: menu.item_key(i)?,
                hit: Some(HitId::MenuItem(i)),
                role: if choice { Role::Option } else { Role::MenuItem },
                name: if item.detail.is_empty() {
                    item.label.clone()
                } else {
                    format!("{}，{}", item.label, item.detail)
                },
                help: item.description.clone(),
                rect,
                bounds: rect,
                enabled: !item.disabled,
                focusable: true,
                toggled: item.toggle.then_some(item.checked),
                selected: choice.then_some(item.checked),
                expanded: None,
                value: None,
                range: None,
                container: Some(container.clone()),
                focus_group: None,
                region: Region::Menu,
                ring: RingShape::Inset { radius: 5.0 },
                live: false,
            })
        })
        .collect()
}

/// 開啟中選單的節點識別碼。
pub const MENU_KEY: &str = "menu";

/// 鍵盤焦點模型的輸入：可聚焦的項目；同一容器（側邊欄、分段控制、清單）為同一分組。
///
/// 選單開啟中只提供選單的項目：焦點不會跑到底下的控制項。
pub fn focus_items(items: &[A11yItem]) -> Vec<FocusItem<String>> {
    let mut groups: Vec<&str> = Vec::new();
    // 側邊欄整組只算一個停駐點，排在視圖切換之前；列上的按鈕緊接在它後面，按 Tab 就從列進到按鈕
    let is_row_action = |i: &&A11yItem| {
        matches!(
            i.hit,
            Some(HitId::SidebarDuplicate(_) | HitId::SidebarRemove(_))
        )
    };
    let after_tabs = items
        .iter()
        .position(|i| matches!(i.hit, Some(HitId::SidebarView(_))))
        .unwrap_or(items.len());
    let menu_open = items.iter().any(|i| i.region == Region::Menu);
    let (head, tail) = items.split_at(after_tabs);
    head.iter()
        .chain(tail.iter().filter(is_row_action))
        .chain(tail.iter().filter(|i| !is_row_action(i)))
        .filter(|i| i.focusable && (!menu_open || i.region == Region::Menu))
        .map(|i| {
            let group = i.focus_group.as_deref().map(|key| {
                let idx = groups.iter().position(|g| *g == key).unwrap_or_else(|| {
                    groups.push(key);
                    groups.len() - 1
                });
                u32::try_from(idx).unwrap_or(u32::MAX)
            });
            FocusItem {
                key: i.key.clone(),
                group,
                rect: i.rect,
                enabled: i.enabled,
                selected: i.selected.unwrap_or(false),
            }
        })
        .collect()
}

/// 同一個選項設定換了控制項（選掉舊選項後，下拉選單變成分段控制，或反過來）：焦點跟著移到新的控制項。
fn swapped_choice_key(items: &[A11yItem], key: &str) -> Option<String> {
    if !key.contains(":cfg:") || items.iter().any(|i| i.key == key) {
        return None;
    }
    let segment = format!("{key}:");
    items
        .iter()
        .find(|i| i.role == Role::Radio && i.selected == Some(true) && i.key.starts_with(&segment))
        .or_else(|| {
            let (field, _) = key.rsplit_once(':')?;
            items
                .iter()
                .find(|i| i.role == Role::ComboBox && i.key == field)
        })
        .map(|i| i.key.clone())
}

/// 重繪後更新項目清單並同步焦點（同意面板開啟時焦點移到「取消」並限制在面板內）。
pub fn refresh(ui: &mut ManagerUiState) {
    ui.a11y_items = collect_items(ui);
    if let Some(key) = ui
        .focus
        .current
        .as_deref()
        .and_then(|key| swapped_choice_key(&ui.a11y_items, key))
    {
        ui.focus.current = Some(key);
    }
    let items = focus_items(&ui.a11y_items);
    let dialog_default = if ui.consent.is_some() {
        Some(CONSENT_CANCEL_KEY.to_string())
    } else if ui.scenes.sheet.is_none() && ui.accounts.sheet_open() {
        Some(super::accounts::confirm_key(false).to_string())
    } else {
        // 匯入工作表的預設按鈕是「取代目前的桌面」（可復原）
        ui.scenes
            .sheet
            .is_some()
            .then(|| scene_sheet_key(ManagerImportChoice::ReplaceDesktop))
    };
    let _ = ui.focus.sync(&items, dialog_default.as_ref());
}

/// 視窗座標中的可視範圍：側邊欄小工具清單與右側內容會捲動，超出的部分被裁掉。
///
/// `gallery_list_top` 為當幀小工具庫類別列下方的動態裁切上緣（多列換行時會大於 [`GALLERY_LIST_TOP`]）；
/// `win_w` / `win_h` 為目前管理中心視窗 DIP 寬高（支援縮放，對應 B1）。
pub fn region_viewport(region: Region, gallery_list_top: f32, win_w: f32, win_h: f32) -> FocusRect {
    match region {
        Region::SidebarList => FocusRect::new(
            0.0,
            SIDEBAR_LIST_TOP,
            SIDEBAR_WIDTH_DIP,
            (win_h - SIDEBAR_LIST_BOTTOM_INSET).max(SIDEBAR_LIST_TOP + 1.0),
        ),
        Region::Content => FocusRect::new(SIDEBAR_WIDTH_DIP + 1.0, 0.0, win_w, win_h),
        Region::GalleryList => FocusRect::new(
            SIDEBAR_WIDTH_DIP + 1.0,
            gallery_list_top.max(GALLERY_LIST_TOP),
            win_w,
            win_h,
        ),
        Region::Chrome | Region::Sidebar | Region::Dialog | Region::Menu => {
            FocusRect::new(0.0, 0.0, win_w, win_h)
        }
    }
}

/// 要讓 `rect` 完整出現在 `viewport` 內（上下各留 `margin`）需要捲動的距離（正值往下捲）；已在範圍內時為 0。
pub fn scroll_delta_into_view(rect: FocusRect, viewport: FocusRect, margin: f32) -> f32 {
    let top = viewport.top + margin;
    let bottom = viewport.bottom - margin;
    if rect.top < top {
        rect.top - top
    } else if rect.bottom > bottom {
        // 比可視範圍還高的項目：對齊上緣
        (rect.bottom - bottom).min(rect.top - top)
    } else {
        0.0
    }
}

/// 同意面板開頭的說明（版本、作者、來源與警告）；畫面與螢幕閱讀器共用。
pub fn consent_detail_lines(view: &ManagerConsentView) -> Vec<String> {
    let summary = &view.summary;
    if let Some(widget) = &view.community {
        return super::community::consent_lines(summary, widget).into();
    }
    let mut lines = vec![
        summary
            .replace_line()
            .unwrap_or_else(|| format!("版本 v{}（全新安裝）", summary.version)),
        match &summary.author {
            Some(author) => format!("作者：{author}（{AUTHOR_UNVERIFIED_NOTE}）"),
            None => format!("作者：未署名（{AUTHOR_UNVERIFIED_NOTE}）"),
        },
        format!("來源：{}", view.source_dir),
    ];
    if summary.claims_official_id {
        lines.push(OFFICIAL_ID_WARNING.to_string());
    }
    lines
}

/// 同意面板的標題。
pub fn consent_title(view: &ManagerConsentView) -> String {
    view.summary.question()
}

/// 匯入工作表的標題與說明（螢幕閱讀器朗讀）。
pub fn scene_sheet_info_zones(title: &str, body: &str, sheet: FocusRect) -> Vec<InfoZone> {
    vec![InfoZone {
        key: "scene-sheet:title".to_string(),
        name: title.to_string(),
        help: format!(
            "{body}{}",
            deskkit_common::ui_copy::LAYOUT_IMPORT_SHEET_NOTE
        ),
        rect: FocusRect::new(
            sheet.left + 22.0,
            sheet.top + 20.0,
            sheet.right - 22.0,
            sheet.top + 42.0,
        ),
        live: false,
    }]
}

/// 同意面板繪製後的資訊區域：標題（含版本、作者、來源）與每一列權限。
///
/// `row_heights` 為每列高度，`list_top` 為清單頂端（未捲動），`list_view` 為清單可見高度。
pub fn consent_info_zones(
    view: &ManagerConsentView,
    sheet: FocusRect,
    row_heights: &[f32],
    list_top: f32,
    list_view: f32,
    scroll: f32,
) -> Vec<InfoZone> {
    let mut zones = vec![InfoZone {
        key: "consent:title".to_string(),
        name: consent_title(view),
        help: consent_detail_lines(view).join("；"),
        rect: FocusRect::new(
            sheet.left + 22.0,
            sheet.top + 20.0,
            sheet.right - 22.0,
            sheet.top + 42.0,
        ),
        live: false,
    }];
    let summary = &view.summary;
    zones.push(InfoZone {
        key: "consent:section".to_string(),
        name: super::consent_section_title(summary),
        help: String::new(),
        rect: FocusRect::new(
            sheet.left + 22.0,
            list_top - 24.0,
            sheet.right - 22.0,
            list_top - 6.0,
        ),
        live: false,
    });
    let mut top = list_top - scroll;
    for (i, (item, h)) in summary.items.iter().zip(row_heights).enumerate() {
        let mut help = item.detail.clone();
        if item.high_risk {
            help = format!("{}；{help}", deskkit_common::consent::HIGH_RISK_MARK);
        }
        // 名稱一定會朗讀，說明不一定
        let name = if item.newly_added {
            format!("新增：{}", item.title)
        } else {
            item.title.clone()
        };
        let rect = FocusRect::new(sheet.left + 14.0, top, sheet.right - 14.0, top + h);
        // 捲出清單範圍的列仍提供（螢幕閱讀器可逐項朗讀），範圍裁到清單內
        let visible = FocusRect::new(rect.left, list_top, rect.right, list_top + list_view);
        zones.push(InfoZone {
            key: format!("consent:permission:{i}"),
            name,
            help: help.trim_end_matches('；').to_string(),
            rect: rect
                .intersect(&visible)
                .unwrap_or_else(|| FocusRect::new(rect.left, rect.top, rect.right, rect.top)),
            live: false,
        });
        top += h;
    }
    if !summary.removed_titles.is_empty() {
        let y = list_top + list_view + 6.0;
        zones.push(InfoZone {
            key: "consent:removed".to_string(),
            name: format!("不再需要：{}", summary.removed_titles.join("、")),
            help: String::new(),
            rect: FocusRect::new(sheet.left + 22.0, y, sheet.right - 22.0, y + 18.0),
            live: false,
        });
    }
    zones
}

// ---------------------------------------------------------------------------------------------
// UI Automation 節點樹快照
// ---------------------------------------------------------------------------------------------

/// UIA 節點的角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeRole {
    /// 視窗（根；名稱與控制類型由視窗本身提供）
    Root,
    /// 右側內容（Pane，可捲動）
    Pane,
    /// 安裝同意面板（Pane + `IsDialog`）
    Dialog,
    /// 項目容器
    Container(ContainerKind),
    /// 一般項目
    Item(Role),
}

/// 捲動狀態（DIP）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollInfo {
    /// 目前捲動位移
    pub offset: f32,
    /// 可捲動的最大值
    pub max: f32,
    /// 可視高度
    pub view: f32,
}

/// UIA 節點。
#[derive(Debug, Clone, PartialEq)]
pub struct TreeNode {
    /// 穩定識別碼（`RuntimeId` 與 `AutomationId` 由此產生）
    pub key: String,
    /// 父節點索引（根為 `None`）
    pub parent: Option<usize>,
    /// 子節點索引（依閱讀順序）
    pub children: Vec<usize>,
    /// 角色
    pub role: NodeRole,
    /// 名稱
    pub name: String,
    /// 補充說明
    pub help: String,
    /// 範圍（視窗用戶區 DIP）
    pub bounds: FocusRect,
    /// 可視範圍（超出者為 Offscreen）
    pub viewport: FocusRect,
    /// 是否可用
    pub enabled: bool,
    /// 是否可取得鍵盤焦點
    pub focusable: bool,
    /// 開關狀態
    pub toggled: Option<bool>,
    /// 選取狀態
    pub selected: Option<bool>,
    /// 展開狀態（`ExpandCollapse`）
    pub expanded: Option<bool>,
    /// 目前的值（唯讀的 `Value`）
    pub value: Option<String>,
    /// 滑桿數值範圍（`Role::Slider`）
    pub range: Option<RangeInfo>,
    /// 內容改變時主動朗讀
    pub live: bool,
    /// 捲動狀態（可捲動的容器）
    pub scroll: Option<ScrollInfo>,
    /// 由原生子視窗代管的節點（搜尋欄）：該子視窗的視窗代碼，UIA 會合併它的原生提供者（值與文字模式）
    pub hosted_hwnd: isize,
}

impl TreeNode {
    fn new(key: &str, role: NodeRole, name: String) -> Self {
        Self {
            key: key.to_string(),
            parent: None,
            children: Vec::new(),
            role,
            name,
            help: String::new(),
            bounds: FocusRect::default(),
            viewport: FocusRect::new(0.0, 0.0, MANAGER_WIDTH_DIP, MANAGER_HEIGHT_DIP),
            enabled: true,
            focusable: false,
            toggled: None,
            selected: None,
            expanded: None,
            value: None,
            range: None,
            live: false,
            scroll: None,
            hosted_hwnd: 0,
        }
    }

    fn from_item(item: &A11yItem, gallery_list_top: f32, win_w: f32, win_h: f32) -> Self {
        Self {
            help: item.help.clone(),
            bounds: item.bounds,
            viewport: region_viewport(item.region, gallery_list_top, win_w, win_h),
            enabled: item.enabled,
            focusable: item.focusable && item.enabled,
            toggled: item.toggled,
            selected: item.selected,
            expanded: item.expanded,
            value: item.value.clone(),
            range: item.range,
            live: item.live,
            ..Self::new(&item.key, NodeRole::Item(item.role), item.name.clone())
        }
    }

    /// 可視部分（完全捲出可視範圍時為 `None`）。
    #[must_use]
    pub fn visible_bounds(&self) -> Option<FocusRect> {
        self.bounds.intersect(&self.viewport)
    }

    /// 是否支援 Invoke。
    #[must_use]
    pub const fn invokable(&self) -> bool {
        matches!(
            self.role,
            NodeRole::Item(Role::Button | Role::ListItem | Role::MenuItem)
        )
    }

    /// 是否支援 `SelectionItem`。
    #[must_use]
    pub const fn selectable(&self) -> bool {
        matches!(
            self.role,
            NodeRole::Item(Role::Radio | Role::TabItem | Role::Option)
        )
    }

    /// 是否支援 Selection（選項容器）。
    #[must_use]
    pub const fn selection_container(&self) -> bool {
        matches!(
            self.role,
            NodeRole::Container(
                ContainerKind::TabList | ContainerKind::RadioGroup | ContainerKind::OptionList
            )
        )
    }
}

/// UIA 節點樹快照（索引 0 為根）。
#[derive(Debug, Clone, PartialEq)]
pub struct A11yTree {
    /// 全部節點
    pub nodes: Vec<TreeNode>,
    /// 鍵盤焦點所在節點的識別碼
    pub focus: Option<String>,
    /// 視窗是否在前景（不在前景時沒有節點擁有鍵盤焦點）
    pub window_active: bool,
    /// DIP → 實體像素倍率
    pub scale: f32,
}

impl Default for A11yTree {
    fn default() -> Self {
        Self {
            nodes: vec![TreeNode::new("root", NodeRole::Root, String::new())],
            focus: None,
            window_active: true,
            scale: 1.0,
        }
    }
}

impl A11yTree {
    /// 依識別碼找節點。
    #[must_use]
    pub fn find(&self, key: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.key == key)
    }

    fn push(&mut self, parent: usize, mut node: TreeNode) -> usize {
        node.parent = Some(parent);
        let idx = self.nodes.len();
        self.nodes.push(node);
        if let Some(p) = self.nodes.get_mut(parent) {
            p.children.push(idx);
        }
        idx
    }

    /// 由項目清單建立節點樹。
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn build(items: &[A11yItem], context: &TreeContext) -> Self {
        let mut tree = Self {
            focus: context.focus.clone(),
            window_active: context.window_active,
            scale: context.scale,
            ..Self::default()
        };
        let gallery_top = context.gallery_list_top.max(GALLERY_LIST_TOP);
        let win_w = context.window_width_dip.max(MANAGER_WIDTH_DIP * 0.5);
        let win_h = context.window_height_dip.max(MANAGER_HEIGHT_DIP * 0.5);
        if let Some(root) = tree.nodes.first_mut() {
            root.viewport = FocusRect::new(0.0, 0.0, win_w, win_h);
        }
        if let Some(dialog) = &context.dialog {
            let mut node = TreeNode::new("dialog", NodeRole::Dialog, dialog.name.clone());
            node.viewport = FocusRect::new(0.0, 0.0, win_w, win_h);
            node.help.clone_from(&dialog.help);
            node.scroll = dialog.scroll;
            let d = tree.push(0, node);
            for item in items {
                tree.push(d, TreeNode::from_item(item, gallery_top, win_w, win_h));
            }
            tree.finish_bounds();
            return tree;
        }
        let mut sidebar: Option<usize> = None;
        let mut pane_idx: Option<usize> = None;
        let mut menu_idx: Option<usize> = None;
        let mut containers: Vec<(String, usize)> = Vec::new();
        for item in items {
            let parent = match item.region {
                Region::Chrome | Region::Dialog => 0,
                Region::Menu => *menu_idx.get_or_insert_with(|| {
                    let (kind, name) = item.container.as_ref().map_or_else(
                        || (ContainerKind::Menu, String::new()),
                        |c| (c.kind, c.name.clone()),
                    );
                    let mut node = TreeNode::new(MENU_KEY, NodeRole::Container(kind), name);
                    node.viewport = context.menu_viewport;
                    tree.push(0, node)
                }),
                Region::Sidebar | Region::SidebarList => {
                    if let Some(c) = item
                        .container
                        .as_ref()
                        .filter(|c| c.kind == ContainerKind::RadioGroup)
                    {
                        if let Some((_, idx)) = containers.iter().find(|(k, _)| *k == c.key) {
                            *idx
                        } else {
                            let mut node =
                                TreeNode::new(&c.key, NodeRole::Container(c.kind), c.name.clone());
                            node.viewport = FocusRect::new(0.0, 0.0, win_w, win_h);
                            let idx = tree.push(0, node);
                            containers.push((c.key.clone(), idx));
                            idx
                        }
                    } else {
                        *sidebar.get_or_insert_with(|| {
                            let mut node = TreeNode::new(
                                "sidebar",
                                NodeRole::Container(ContainerKind::TabList),
                                "側邊欄".to_string(),
                            );
                            node.viewport = FocusRect::new(0.0, 0.0, win_w, win_h);
                            node.scroll = Some(context.sidebar_scroll);
                            tree.push(0, node)
                        })
                    }
                }
                Region::Content | Region::GalleryList => {
                    let pane = *pane_idx.get_or_insert_with(|| {
                        let mut node =
                            TreeNode::new("content", NodeRole::Pane, context.page_title.clone());
                        node.scroll = Some(context.content_scroll);
                        node.viewport = region_viewport(Region::Content, gallery_top, win_w, win_h);
                        tree.push(0, node)
                    });
                    match &item.container {
                        Some(c) => {
                            if let Some((_, idx)) = containers.iter().find(|(k, _)| *k == c.key) {
                                *idx
                            } else {
                                let mut node = TreeNode::new(
                                    &c.key,
                                    NodeRole::Container(c.kind),
                                    c.name.clone(),
                                );
                                node.viewport =
                                    region_viewport(Region::Content, gallery_top, win_w, win_h);
                                let idx = tree.push(pane, node);
                                containers.push((c.key.clone(), idx));
                                idx
                            }
                        }
                        None => pane,
                    }
                }
            };
            let mut node = TreeNode::from_item(item, gallery_top, win_w, win_h);
            if item.region == Region::Menu {
                node.viewport = context.menu_viewport;
            } else if item.region == Region::Content {
                node.viewport.top = node.viewport.top.max(context.content_top);
            }
            if item.key == SEARCH_KEY {
                node.hosted_hwnd = context.search_hwnd;
            }
            tree.push(parent, node);
        }
        tree.finish_bounds();
        tree
    }

    /// 容器的範圍為子節點範圍的聯集（由下往上）。
    fn finish_bounds(&mut self) {
        for idx in (1..self.nodes.len()).rev() {
            let Some(node) = self.nodes.get(idx) else {
                continue;
            };
            if node.children.is_empty() {
                continue;
            }
            let union = node
                .children
                .iter()
                .filter_map(|&c| self.nodes.get(c).map(|n| n.bounds))
                .reduce(|a, b| {
                    FocusRect::new(
                        a.left.min(b.left),
                        a.top.min(b.top),
                        a.right.max(b.right),
                        a.bottom.max(b.bottom),
                    )
                });
            if let (Some(union), Some(node)) = (union, self.nodes.get_mut(idx)) {
                if matches!(node.role, NodeRole::Pane) {
                    // 內容窗格的範圍就是它的可視範圍
                    node.bounds = node.viewport;
                } else {
                    node.bounds = union;
                }
            }
        }
    }

    /// 包含點 `(x, y)`（DIP）的最深節點；只看可見的部分。點不在任何節點內時回傳根（0）。
    #[must_use]
    pub fn hit_test(&self, x: f32, y: f32) -> usize {
        let mut current = 0usize;
        loop {
            let Some(node) = self.nodes.get(current) else {
                return 0;
            };
            let next = node.children.iter().rev().copied().find(|&c| {
                self.nodes
                    .get(c)
                    .and_then(TreeNode::visible_bounds)
                    .is_some_and(|b| b.contains(x, y))
            });
            match next {
                Some(c) => current = c,
                None => return current,
            }
        }
    }
}

/// 建立節點樹時需要的頁面資訊。
#[derive(Debug, Clone, PartialEq)]
pub struct TreeContext {
    /// 目前頁面標題（內容窗格的名稱）
    pub page_title: String,
    /// 同意面板（開啟時）
    pub dialog: Option<DialogInfo>,
    /// 內容捲動狀態
    pub content_scroll: ScrollInfo,
    /// 內容可見範圍的上緣（捲動後為標題列下緣）
    pub content_top: f32,
    /// 側邊欄捲動狀態
    pub sidebar_scroll: ScrollInfo,
    /// 鍵盤焦點
    pub focus: Option<String>,
    /// 視窗是否在前景
    pub window_active: bool,
    /// DIP → 實體像素倍率
    pub scale: f32,
    /// 原生搜尋欄的視窗代碼（0 = 沒有）
    pub search_hwnd: isize,
    /// 小工具庫動態清單上緣（多列類別膠囊換行時會大於 [`GALLERY_LIST_TOP`]）
    pub gallery_list_top: f32,
    /// 目前管理中心視窗寬度（DIP）
    pub window_width_dip: f32,
    /// 目前管理中心視窗高度（DIP）
    pub window_height_dip: f32,
    /// 開啟中選單的清單可視範圍
    pub menu_viewport: FocusRect,
}

/// 同意面板節點的資訊。
#[derive(Debug, Clone, PartialEq)]
pub struct DialogInfo {
    /// 標題
    pub name: String,
    /// 說明
    pub help: String,
    /// 權限清單的捲動狀態
    pub scroll: Option<ScrollInfo>,
}

/// 由介面狀態產生節點樹的頁面資訊。
pub fn tree_context(ui: &ManagerUiState, scale: f32) -> TreeContext {
    let page_title = match ui.active_tab {
        tab if tab < MANAGER_FIRST_WIDGET_TAB => SYS_NAV_LABELS
            .get(tab)
            .copied()
            .unwrap_or_default()
            .to_string(),
        tab => page_name(ui, tab - MANAGER_FIRST_WIDGET_TAB),
    };
    let list_view = ui.sidebar_list_view_h();
    TreeContext {
        page_title,
        dialog: ui
            .consent
            .as_ref()
            .map(|view| DialogInfo {
                name: consent_title(view),
                help: consent_detail_lines(view).join("；"),
                scroll: (ui.consent_scroll_max > 0.0).then_some(ScrollInfo {
                    offset: ui.consent_scroll,
                    max: ui.consent_scroll_max,
                    view: ui.consent_list_view,
                }),
            })
            // 匯入工作表（R-27）同樣是 dialog：若無 Dialog 節點，其標題與按鈕會直接掛在根節點下，
            // UIA 消費者（Narrator）得不到「對話框」語意；同意面板優先。
            .or_else(|| {
                ui.scenes.sheet.as_ref().map(|sheet| DialogInfo {
                    name: sheet.name.clone(),
                    help: sheet.details.join("；"),
                    scroll: None,
                })
            })
            .or_else(|| {
                super::accounts::sheet_text(ui).map(|(name, help)| DialogInfo {
                    name,
                    help,
                    scroll: None,
                })
            }),
        content_scroll: ScrollInfo {
            offset: ui.content_scroll.current,
            max: compute_max_content_scroll(ui),
            view: ui.window_height_dip,
        },
        content_top: ui.title_bar_rect.map_or(0.0, |bar| bar.bottom),
        sidebar_scroll: ScrollInfo {
            offset: ui.sidebar_scroll.current,
            max: compute_max_sidebar_scroll(ui),
            view: list_view,
        },
        focus: ui.focus.current.clone(),
        window_active: ui.window_active,
        scale,
        search_hwnd: ui.search_hwnd,
        gallery_list_top: ui.list_clip_top.max(GALLERY_LIST_TOP),
        window_width_dip: ui.window_width_dip,
        window_height_dip: ui.window_height_dip,
        menu_viewport: ui
            .menu
            .as_ref()
            .map_or_else(FocusRect::default, super::dropdown::MenuPopover::list_view),
    }
}

/// 預覽圖要示範焦點環的控制項。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewFocusTarget {
    /// 側邊欄第 n 列
    Sidebar(usize),
    /// 側邊欄第 n 個小工具列上的「複製此實例」
    SidebarDuplicate(usize),
    /// 展示架的第 n 個「加入」
    ShelfAdd(usize),
    /// 展示架的第 n 列
    ShelfFold(usize),
    /// 展示架尺寸選擇的第 n 段
    ShelfSize(usize),
    /// 頁面上第一個開關
    FirstToggle,
    /// 頁面上第一個按鈕
    FirstButton,
    /// 頁面上第一個下拉選單
    FirstDropdown,
    /// 頁面上第 n 個圖磚選項
    Tile(usize),
    /// 頁面上第一個分段控制的第 n 段
    Segment(usize),
    /// 同意面板的「取消」
    ConsentCancel,
}

/// 預覽用：找出要聚焦的項目。
pub fn resolve_preview_focus(items: &[A11yItem], target: PreviewFocusTarget) -> Option<String> {
    let found = match target {
        PreviewFocusTarget::Sidebar(tab) => {
            let key = format!("nav:{tab}");
            items.iter().find(|i| i.key == key)
        }
        PreviewFocusTarget::SidebarDuplicate(w) => items
            .iter()
            .find(|i| i.hit == Some(HitId::SidebarDuplicate(w))),
        PreviewFocusTarget::ShelfAdd(n) => items
            .iter()
            .filter(|i| matches!(i.hit, Some(HitId::ShelfAdd(..))))
            .nth(n),
        PreviewFocusTarget::ShelfFold(n) => items
            .iter()
            .filter(|i| matches!(i.hit, Some(HitId::ShelfFold(..))))
            .nth(n),
        PreviewFocusTarget::ShelfSize(n) => items
            .iter()
            .filter(|i| matches!(i.hit, Some(HitId::ShelfSize(_))))
            .nth(n),
        PreviewFocusTarget::FirstToggle => items
            .iter()
            .find(|i| i.role == Role::Toggle && i.region == Region::Content),
        PreviewFocusTarget::FirstButton => items
            .iter()
            .find(|i| i.role == Role::Button && i.focusable && i.region == Region::Content),
        PreviewFocusTarget::FirstDropdown => items.iter().find(|i| i.role == Role::ComboBox),
        PreviewFocusTarget::Tile(n) => items
            .iter()
            .filter(|i| i.role == Role::Radio && i.bounds.height() > super::CONTROL_H * 2.0)
            .nth(n),
        PreviewFocusTarget::Segment(n) => {
            let first_group = items
                .iter()
                .find(|i| i.role == Role::Radio && i.enabled)
                .and_then(|i| i.container.as_ref())?;
            items
                .iter()
                .filter(|i| i.container.as_ref() == Some(first_group))
                .nth(n)
        }
        PreviewFocusTarget::ConsentCancel => items.iter().find(|i| i.key == CONSENT_CANCEL_KEY),
    };
    found.map(|i| i.key.clone())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use deskkit_common::package::PackageSource;
    use deskkit_common::{ThemeMode, WidgetManifest, WidgetSize, build_consent_summary};
    use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

    use super::super::{
        AutostartView, MANAGER_TAB_APPEARANCE, MANAGER_TAB_PACKAGES, ManagerCenterInput,
        ManagerWidgetEntry,
    };
    use super::*;
    use crate::focus::{TabDirection, next_tab_stop};

    fn manifest() -> WidgetManifest {
        WidgetManifest::from_toml_str(
            r#"
[widget]
id = "com.example.weather"
name = "天氣"
version = "1.2.0"
min_host_version = "0.1.0"
sizes = ["small_2x2", "medium_4x2"]
default_size = "small_2x2"
description = "目前天氣"

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 60000

[permissions]
network_http = ["api.example.com"]

[[config]]
key = "show_feels"
label = "顯示體感溫度"
description = "在溫度下方顯示體感溫度"
type = "bool"
default = "true"

[[config]]
key = "units"
label = "單位"
type = "choice"
default = "c"
options = [{ value = "c", label = "攝氏" }, { value = "f", label = "華氏" }]

[[config]]
key = "interval"
label = "更新間隔（分鐘）"
type = "number"
default = "15"
min = 5
max = 60
step = 5

[[config]]
key = "api_token"
label = "API 權杖"
type = "text"
default = ""
"#,
        )
        .expect("manifest")
    }

    fn input() -> ManagerCenterInput {
        let manifest = manifest();
        let mut values = BTreeMap::new();
        values.insert("api_token".to_string(), "secret-value".to_string());
        values.insert("units".to_string(), "f".to_string());
        ManagerCenterInput {
            theme: ThemeMode::Dark,
            theme_follows_system: false,
            system_light: false,
            system_high_contrast: false,
            high_contrast_palette: None,
            show_welcome: false,
            recovery_notice: None,
            stacks: Vec::new(),
            stack_undo: None,
            update: crate::manager_center::ManagerUpdateView::default(),
            notify: crate::ManagerNotifyView::default(),
            initial_widget_id: None,
            pending_consent: None,
            locked: true,
            hidden_all: false,
            sonoma_fade: false,
            accent_follows_system: true,
            update_rate: deskkit_common::update_rate::UpdateRate::default(),
            topology_summary: String::new(),
            health_summary: String::new(),
            wireless_summary: String::new(),
            widgets: vec![ManagerWidgetEntry {
                instance_key: manifest.widget.id.clone(),
                instance_index: 1,
                manifest,
                source: PackageSource::Bundled,
                enabled: true,
                selected_size: WidgetSize::Medium4x2,
                config_values: values,
                status_note: None,
                load_failed: false,
                safe_mode_paused: false,
                card_changed_settings: Vec::new(),
                content_tag: String::new(),
                tone_override: None,
                category_id: "life".to_string(),
                font_override: None,
            }],
            available: Vec::new(),
            community: crate::ManagerCommunity::default(),
            autostart: AutostartView {
                enabled: true,
                caption: String::new(),
                blocked_by_windows: false,
            },
            widget_tone: deskkit_common::WidgetToneConfig::default(),
            custom_categories: Vec::new(),
            widget_font: String::new(),
            imported_fonts: Vec::new(),
            fonts_dir: None,
            window_size_dip: None,
            shelf_size: None,
        }
    }

    fn zone(id: HitId, left: f32, top: f32, right: f32, bottom: f32) -> HitZone {
        HitZone {
            id,
            rect: D2D_RECT_F {
                left,
                top,
                right,
                bottom,
            },
        }
    }

    /// 外觀頁繪製後的命中區（與實際繪製的順序與範圍一致的縮小版）。
    fn appearance_page() -> ManagerUiState {
        let mut ui = ManagerUiState::from_input(&input(), false, MANAGER_TAB_APPEARANCE);
        ui.hits = vec![
            zone(HitId::MinimizeButton, 696.0, 6.0, 732.0, 34.0),
            zone(HitId::MaximizeButton, 736.0, 6.0, 772.0, 34.0),
            zone(HitId::CloseButton, 776.0, 6.0, 812.0, 34.0),
            zone(HitId::NavTab(0), 10.0, 44.0, 214.0, 70.0),
            zone(HitId::NavTab(1), 10.0, 72.0, 214.0, 98.0),
            zone(HitId::NavTab(2), 10.0, 130.0, 214.0, 156.0),
        ];
        for i in 0..4 {
            #[allow(clippy::cast_precision_loss)]
            let left = 500.0 + 70.0 * i as f32;
            ui.hits
                .push(zone(HitId::ThemeSeg(i), left, 64.0, left + 70.0, 96.0));
        }
        ui.hits
            .push(zone(HitId::BtnResetLayout, 640.0, 150.0, 782.0, 174.0));
        for (i, id) in [
            HitId::ToggleLocked,
            HitId::ToggleSonomaFade,
            HitId::ToggleHidden,
        ]
        .into_iter()
        .enumerate()
        {
            #[allow(clippy::cast_precision_loss)]
            let top = 230.0 + 54.0 * i as f32;
            ui.hits.push(zone(id, 248.0, top, 796.0, top + 54.0));
        }
        ui.hits
            .push(zone(HitId::ToggleAutostart, 248.0, 420.0, 796.0, 474.0));
        refresh(&mut ui);
        ui
    }

    fn widget_page() -> ManagerUiState {
        let mut ui = ManagerUiState::from_input(&input(), false, MANAGER_FIRST_WIDGET_TAB);
        ui.hits = vec![
            zone(HitId::CloseButton, 776.0, 6.0, 812.0, 34.0),
            zone(HitId::WidgetDuplicate(0), 590.0, 56.0, 690.0, 80.0),
            zone(HitId::WidgetRemove(0), 698.0, 56.0, 782.0, 80.0),
            zone(HitId::WidgetSizeSeg(0, 0), 600.0, 112.0, 690.0, 144.0),
            zone(HitId::WidgetSizeSeg(0, 1), 690.0, 112.0, 782.0, 144.0),
            zone(
                HitId::ConfigBool(0, "show_feels".into()),
                248.0,
                200.0,
                796.0,
                254.0,
            ),
            zone(
                HitId::ConfigChoice(0, "units".into(), 0),
                640.0,
                258.0,
                710.0,
                290.0,
            ),
            zone(
                HitId::ConfigChoice(0, "units".into(), 1),
                710.0,
                258.0,
                782.0,
                290.0,
            ),
            zone(
                HitId::ConfigNumberDec(0, "interval".into()),
                761.0,
                311.0,
                782.0,
                328.0,
            ),
            zone(
                HitId::ConfigNumberInc(0, "interval".into()),
                761.0,
                294.0,
                782.0,
                311.0,
            ),
            zone(
                HitId::ConfigTextEdit(0, "api_token".into()),
                720.0,
                350.0,
                782.0,
                374.0,
            ),
            zone(HitId::WidgetUninstall(0), 690.0, 600.0, 796.0, 624.0),
        ];
        refresh(&mut ui);
        ui
    }

    fn item<'a>(ui: &'a ManagerUiState, key: &str) -> &'a A11yItem {
        ui.a11y_items
            .iter()
            .find(|i| i.key == key)
            .expect("a11y item")
    }

    #[test]
    fn every_item_has_a_name_and_the_right_role() {
        for ui in [appearance_page(), widget_page()] {
            for item in &ui.a11y_items {
                assert!(!item.name.trim().is_empty(), "{} 沒有名稱", item.key);
            }
        }
        let ui = appearance_page();
        let chrome_keys: Vec<&str> = ui
            .a11y_items
            .iter()
            .filter(|i| i.region == Region::Chrome)
            .map(|i| i.key.as_str())
            .collect();
        assert_eq!(chrome_keys, ["minimize", "maximize", "close"]);
        for key in chrome_keys {
            assert_eq!(item(&ui, key).ring, RingShape::Outset { radius: 7.0 });
        }
        // 最大化時 `bounds` 延伸至視窗頂緣與右緣（Fitts's Law），但焦點環用的 `rect` 仍嚴格貼齊 36×28 視覺按鈕
        let mut maxed = appearance_page();
        maxed.window_maximized = true;
        maxed.hits.retain(|z| !matches!(z.id, HitId::CloseButton));
        maxed.hits.push(zone(
            HitId::CloseButton,
            776.0,
            0.0,
            maxed.window_width_dip,
            34.0,
        ));
        refresh(&mut maxed);
        let close_max = item(&maxed, "close");
        assert!((close_max.bounds.top - 0.0).abs() < f32::EPSILON);
        assert!((close_max.bounds.right - maxed.window_width_dip).abs() < f32::EPSILON);
        assert!((close_max.rect.top - 6.0).abs() < f32::EPSILON);
        assert!((close_max.rect.right - (maxed.window_width_dip - 8.0)).abs() < f32::EPSILON);
        assert_eq!(item(&ui, "close").role, Role::Button);
        assert!(!item(&ui, "close").focusable);
        assert_eq!(item(&ui, "nav:0").role, Role::TabItem);
        assert_eq!(item(&ui, "nav:0").name, "小工具");
        assert_eq!(item(&ui, "nav:1").selected, Some(true));
        assert_eq!(item(&ui, "nav:3").name, "天氣，中型 4×2");
        // 側邊欄「小工具庫」視圖的類別列：可聚焦的頁籤式項目
        let mut library = appearance_page();
        library.sidebar_view = gallery::SidebarView::Library;
        library.rebuild_sidebar();
        refresh(&mut library);
        let category = item(&library, "shelf:category:system");
        assert_eq!(category.role, Role::TabItem);
        assert_eq!(category.name, "系統監測");
        assert!(category.focusable);
        // 不在展示架時沒有選中的類別
        assert_eq!(category.selected, Some(false));
        assert_eq!(item(&ui, "theme:1").role, Role::Radio);
        assert_eq!(item(&ui, "theme:1").name, "深色");
        assert_eq!(item(&ui, "theme:1").selected, Some(true));
        assert_eq!(item(&ui, "locked").role, Role::Toggle);
        assert_eq!(item(&ui, "locked").name, "鎖定小工具位置");
        assert_eq!(item(&ui, "locked").toggled, Some(true));
        assert_eq!(item(&ui, "fade").toggled, Some(false));
        assert_eq!(
            item(&ui, "autostart").help,
            super::super::AUTOSTART_DEFAULT_CAPTION
        );
        assert_eq!(item(&ui, "reset-layout").name, "重新排列小工具");

        let ui = widget_page();
        assert_eq!(item(&ui, "w0:duplicate").name, "複製此實例：天氣，中型 4×2");
        assert_eq!(item(&ui, "w0:remove").name, "從桌面移除：天氣，中型 4×2");
        assert_eq!(item(&ui, "w0:size:1").selected, Some(true));
        assert_eq!(
            item(&ui, "w0:cfg:show_feels").help,
            "在溫度下方顯示體感溫度"
        );
        assert_eq!(item(&ui, "w0:cfg:units:1").selected, Some(true));
        assert_eq!(item(&ui, "w0:cfg:units:1").name, "華氏");
        assert_eq!(
            item(&ui, "w0:cfg:units:1")
                .container
                .as_ref()
                .map(|c| c.name.as_str()),
            Some("單位")
        );
        assert_eq!(item(&ui, "w0:cfg:interval:inc").name, "增加「更新間隔」");
        assert_eq!(item(&ui, "w0:cfg:interval:inc").help, "目前 15 分鐘");
        // 權杖不朗讀內容
        assert_eq!(item(&ui, "w0:cfg:api_token:edit").help, "已設定");
        assert_eq!(item(&ui, "w0:uninstall").name, "解除安裝小工具");
    }

    #[test]
    fn toggle_focus_ring_hugs_the_switch_not_the_whole_row() {
        let ui = appearance_page();
        let locked = item(&ui, "locked");
        assert!((locked.rect.width() - TOGGLE_W).abs() < 0.01);
        assert!((locked.rect.right - (796.0 - CARD_PAD)).abs() < 0.01);
        assert!(locked.bounds.width() > 500.0);
        // 分段：視覺範圍比命中區小
        let seg = item(&ui, "theme:0");
        assert!(seg.rect.height() < seg.bounds.height());
    }

    #[test]
    fn focus_order_is_sidebar_then_content_top_to_bottom() {
        let ui = appearance_page();
        let items = focus_items(&ui.a11y_items);
        let mut order = Vec::new();
        let mut current: Option<String> = None;
        for _ in 0..8 {
            current = next_tab_stop(&items, current.as_ref(), TabDirection::Forward);
            order.push(current.clone().unwrap_or_default());
        }
        assert_eq!(
            order,
            [
                "nav:1",
                "theme:1",
                "reset-layout",
                "locked",
                "fade",
                "hidden",
                "autostart",
                "nav:1"
            ]
        );
    }

    #[test]
    fn disabled_theme_selector_is_exposed_but_skipped() {
        let mut ui = appearance_page();
        ui.system_high_contrast = true;
        let segs: Vec<HitZone> = ui
            .hits
            .iter()
            .filter(|z| matches!(z.id, HitId::ThemeSeg(_)))
            .cloned()
            .collect();
        ui.hits.retain(|z| !matches!(z.id, HitId::ThemeSeg(_)));
        ui.inert_hits = segs;
        refresh(&mut ui);
        let seg = item(&ui, "theme:0");
        assert!(!seg.enabled);
        assert_eq!(seg.help, "由系統高對比控制");
        let items = focus_items(&ui.a11y_items);
        let next = next_tab_stop(&items, Some(&"nav:1".to_string()), TabDirection::Forward);
        assert_eq!(next.as_deref(), Some("reset-layout"));
    }

    #[test]
    fn duplicate_hits_get_unique_keys() {
        let mut ui = appearance_page();
        ui.hits
            .push(zone(HitId::OpenLogFolder, 700.0, 500.0, 740.0, 524.0));
        ui.hits
            .push(zone(HitId::OpenLogFolder, 700.0, 540.0, 740.0, 564.0));
        refresh(&mut ui);
        let keys: Vec<&str> = ui.a11y_items.iter().map(|i| i.key.as_str()).collect();
        assert!(keys.contains(&"logs"));
        assert!(keys.contains(&"logs#2"));
        let unique: HashSet<&str> = keys.iter().copied().collect();
        assert_eq!(unique.len(), keys.len());
    }

    #[test]
    fn tree_has_sidebar_content_and_radio_groups_with_correct_relations() {
        let ui = widget_page();
        let tree = A11yTree::build(&ui.a11y_items, &tree_context(&ui, 1.5));
        let root = &tree.nodes[0];
        assert_eq!(root.role, NodeRole::Root);
        let child_keys: Vec<&str> = root
            .children
            .iter()
            .map(|&c| tree.nodes[c].key.as_str())
            .collect();
        assert_eq!(child_keys, ["close", "sidebar", "content"]);
        let content = tree.find("content").expect("content");
        assert_eq!(tree.nodes[content].name, "天氣");
        assert!(tree.nodes[content].scroll.is_some());
        let group = tree.find("w0:choice:units").expect("units group");
        assert_eq!(tree.nodes[group].parent, Some(content));
        assert!(tree.nodes[group].selection_container());
        let kids: Vec<&str> = tree.nodes[group]
            .children
            .iter()
            .map(|&c| tree.nodes[c].key.as_str())
            .collect();
        assert_eq!(kids, ["w0:cfg:units:0", "w0:cfg:units:1"]);
        // 每個節點：父節點的子清單包含自己、兄弟依序排列
        for (idx, node) in tree.nodes.iter().enumerate().skip(1) {
            let parent = node.parent.expect("parent");
            assert!(tree.nodes[parent].children.contains(&idx));
            assert!(!node.name.trim().is_empty(), "{} 沒有名稱", node.key);
        }
        // 側邊欄：每個分頁都是 TabItem，選中的是目前頁
        let sidebar = tree.find("sidebar").expect("sidebar");
        // 三個固定分頁 + 一個已啟用實例與它的兩個按鈕
        let sidebar_keys: Vec<&str> = tree.nodes[sidebar]
            .children
            .iter()
            .map(|&c| tree.nodes[c].key.as_str())
            .collect();
        assert_eq!(
            sidebar_keys,
            [
                "nav:0",
                "nav:1",
                "nav:2",
                "nav:3",
                "w0:row:duplicate",
                "w0:row:remove"
            ]
        );
        let selected: Vec<&str> = tree.nodes[sidebar]
            .children
            .iter()
            .filter(|&&c| tree.nodes[c].selected == Some(true))
            .map(|&c| tree.nodes[c].key.as_str())
            .collect();
        assert_eq!(selected, ["nav:3"]);
        assert_eq!(tree.nodes[tree.hit_test(720.0, 70.0)].key, "w0:remove");
        // 「桌面中」視圖：第一個已啟用實例列位於清單頂端
        assert_eq!(tree.nodes[tree.hit_test(100.0, 180.0)].key, "nav:3");
        assert_eq!(tree.nodes[tree.hit_test(198.0, 180.0)].key, "w0:row:remove");
        assert_eq!(tree.hit_test(-5.0, -5.0), 0);
    }

    #[test]
    fn collapsible_group_headers_have_visible_names_and_toggle_state() {
        // 「系統」頁可收合群組標題：UIA 名稱＝群組的可見標題（不再是內部鍵 `group:…`），
        // Toggle 狀態與說明文字指出收合／展開
        let mut ui = ManagerUiState::from_input(&input(), false, MANAGER_TAB_PACKAGES);
        ui.hits = vec![
            zone(
                HitId::ToggleGroup(CollapsibleGroup::Scenes),
                248.0,
                100.0,
                796.0,
                124.0,
            ),
            zone(
                HitId::ToggleGroup(CollapsibleGroup::Stacks),
                248.0,
                130.0,
                796.0,
                154.0,
            ),
            zone(
                HitId::ToggleGroup(CollapsibleGroup::Notify),
                248.0,
                160.0,
                796.0,
                184.0,
            ),
            zone(
                HitId::ToggleGroup(CollapsibleGroup::Installed),
                248.0,
                190.0,
                796.0,
                214.0,
            ),
            zone(
                HitId::ToggleGroup(CollapsibleGroup::Categories),
                248.0,
                220.0,
                796.0,
                244.0,
            ),
        ];
        refresh(&mut ui);
        for (key, title, collapsed) in [
            ("group:Scenes", "情境", true),
            ("group:Stacks", "堆疊", true),
            ("group:Notify", "通知", true),
            ("group:Installed", "已安裝", false),
            ("group:Categories", "自訂類別", false),
        ] {
            let it = item(&ui, key);
            assert_eq!(it.name, title, "{key}");
            assert_eq!(it.role, Role::Toggle, "{key}");
            assert_eq!(it.toggled, Some(!collapsed), "{key}");
            assert_eq!(
                it.help,
                if collapsed {
                    "已收合；點擊標題展開"
                } else {
                    "已展開；點擊標題收合"
                },
                "{key}"
            );
        }
    }

    #[test]
    fn consent_dialog_traps_focus_and_reshapes_the_tree() {
        let mut ui = appearance_page();
        ui.focus.set(Some("locked".to_string()));
        let summary = build_consent_summary(&manifest(), None);
        let view = ManagerConsentView {
            summary,
            source_dir: r"C:\pkg".to_string(),
            community: None,
        };
        let sheet = FocusRect::new(170.0, 100.0, 650.0, 480.0);
        ui.info_zones = consent_info_zones(&view, sheet, &[42.0], 250.0, 42.0, 0.0);
        ui.consent = Some(view);
        ui.hits.clear();
        ui.hits
            .push(zone(HitId::ConsentInstall, 550.0, 440.0, 628.0, 464.0));
        ui.hits
            .push(zone(HitId::ConsentCancel, 464.0, 440.0, 540.0, 464.0));
        refresh(&mut ui);
        assert_eq!(ui.focus.current.as_deref(), Some(CONSENT_CANCEL_KEY));
        let items = focus_items(&ui.a11y_items);
        assert_eq!(items.len(), 2);
        let next = next_tab_stop(&items, ui.focus.current.as_ref(), TabDirection::Forward);
        assert_eq!(next.as_deref(), Some("consent:install"));

        let tree = A11yTree::build(&ui.a11y_items, &tree_context(&ui, 1.0));
        assert_eq!(tree.nodes[0].children.len(), 1);
        let dialog = &tree.nodes[tree.nodes[0].children[0]];
        assert_eq!(dialog.role, NodeRole::Dialog);
        assert_eq!(dialog.name, "要安裝「天氣」嗎？");
        let kids: Vec<&str> = dialog
            .children
            .iter()
            .map(|&c| tree.nodes[c].key.as_str())
            .collect();
        assert_eq!(
            kids,
            [
                "consent:title",
                "consent:section",
                "consent:permission:0",
                CONSENT_CANCEL_KEY,
                "consent:install"
            ]
        );
        assert!(tree.find("sidebar").is_none());

        // 更新：標題與按鈕說的是更新，新增的權限連名稱都標出來
        let mut old = manifest();
        old.widget.version = deskkit_common::semver::Version::new(0, 0, 1);
        old.permissions = deskkit_common::ManifestPermissionsSection::default();
        let view = ManagerConsentView {
            summary: build_consent_summary(&manifest(), Some(&old)),
            source_dir: String::new(),
            community: None,
        };
        ui.info_zones = consent_info_zones(&view, sheet, &[42.0], 250.0, 42.0, 0.0);
        let title = view.summary.items[0].title.clone();
        ui.consent = Some(view);
        refresh(&mut ui);
        let tree = A11yTree::build(&ui.a11y_items, &tree_context(&ui, 1.0));
        let name = |key: &str| tree.nodes[tree.find(key).expect("node")].name.clone();
        assert_eq!(name("consent:title"), "要更新「天氣」嗎？");
        assert_eq!(name("consent:install"), "更新");
        assert_eq!(name("consent:permission:0"), format!("新增：{title}"));

        // 面板關閉：焦點回到開啟前的控制項
        ui.consent = None;
        ui.info_zones.clear();
        ui.hits = appearance_page().hits;
        refresh(&mut ui);
        assert_eq!(ui.focus.current.as_deref(), Some("locked"));
    }

    #[test]
    fn scrolling_brings_items_into_view_with_a_margin() {
        let view = FocusRect::new(0.0, 0.0, 100.0, 500.0);
        assert!(
            scroll_delta_into_view(FocusRect::new(0.0, 100.0, 10.0, 140.0), view, 12.0).abs()
                < f32::EPSILON
        );
        assert!(
            (scroll_delta_into_view(FocusRect::new(0.0, 520.0, 10.0, 560.0), view, 12.0) - 72.0)
                .abs()
                < 0.01
        );
        assert!(
            (scroll_delta_into_view(FocusRect::new(0.0, -30.0, 10.0, 0.0), view, 12.0) + 42.0)
                .abs()
                < 0.01
        );
        // 比可視範圍高：對齊上緣
        assert!(
            (scroll_delta_into_view(FocusRect::new(0.0, 600.0, 10.0, 1400.0), view, 12.0) - 588.0)
                .abs()
                < 0.01
        );
    }

    #[test]
    fn sidebar_rows_scrolled_out_of_view_are_still_reachable_but_offscreen() {
        let mut ui = appearance_page();
        ui.sidebar_scroll = super::super::SpringVal::new(200.0);
        refresh(&mut ui);
        let row = item(&ui, "nav:3");
        assert_eq!(row.region, Region::SidebarList);
        assert!(
            row.rect
                .intersect(&region_viewport(
                    Region::SidebarList,
                    GALLERY_LIST_TOP,
                    MANAGER_WIDTH_DIP,
                    MANAGER_HEIGHT_DIP,
                ))
                .is_none()
        );
        let tree = A11yTree::build(&ui.a11y_items, &tree_context(&ui, 1.0));
        let idx = tree.find("nav:3").expect("row");
        assert!(tree.nodes[idx].visible_bounds().is_none());
    }

    /// 有兩種內容的小工具。
    fn mode_manifest() -> WidgetManifest {
        WidgetManifest::from_toml_str(
            r#"
[widget]
id = "com.example.monitor"
name = "監測"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2", "medium_4x2"]
default_size = "small_2x2"
description = "電腦狀態"

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 60000

[[config]]
key = "mode"
label = "顯示內容"
type = "choice"
default = "cpu"
options = [{ value = "cpu", label = "處理器" }, { value = "memory", label = "記憶體" }]
"#,
        )
        .expect("manifest")
    }

    /// 展示架繪製後的命中區（中型；`scroll` 為清單往下捲的距離）。
    fn gallery_page(scroll: f32) -> ManagerUiState {
        let mut data = input();
        let entry = &mut data.widgets[0];
        entry.manifest = mode_manifest();
        entry.instance_key = entry.manifest.widget.id.clone();
        entry.config_values.clear();
        let mut ui = ManagerUiState::from_input(&data, false, MANAGER_TAB_GALLERY);
        ui.list_clip_top = GALLERY_LIST_TOP;
        ui.search_hwnd = 0x1234;
        let medium = WidgetSize::Medium4x2;
        ui.hits = vec![
            zone(HitId::CloseButton, 776.0, 6.0, 812.0, 34.0),
            zone(HitId::GallerySearch, 248.0, 42.0, 470.0, 70.0),
        ];
        let mut left = 480.0;
        for level in SizeLevel::ALL {
            let id = HitId::ShelfSizeLevel(level);
            ui.hits.push(zone(id, left, 42.0, left + 40.0, 70.0));
            left += 40.0;
        }
        for size in gallery::SHELF_SIZES {
            let id = HitId::ShelfSize(size);
            ui.hits.push(zone(id, left, 42.0, left + 48.0, 70.0));
            left += 48.0;
        }
        for (mode, left) in [("cpu", 248.0), ("memory", 530.0)] {
            let look = deskkit_common::widget_look::WidgetLook::of_mode(Some(mode));
            let mode = Some(mode.to_string());
            let mut at = |id: HitId, l: f32, t: f32, r: f32, b: f32| {
                let id = zone(id, left + l, t - scroll, left + r, b - scroll);
                ui.hits.push(id);
            };
            at(HitId::ShelfFold(0, mode), 0.0, 100.0, 266.0, 268.0);
            let picture = HitId::ShelfCard(0, look.clone(), medium);
            at(picture, 12.0, 112.0, 254.0, 227.0);
            at(HitId::ShelfAdd(0, look, medium), 192.0, 232.0, 254.0, 256.0);
        }
        refresh(&mut ui);
        ui
    }

    #[test]
    fn shelf_controls_have_names_roles_and_groups() {
        let ui = gallery_page(0.0);
        for item in &ui.a11y_items {
            assert!(!item.name.trim().is_empty(), "{} 沒有名稱", item.key);
        }
        let search = item(&ui, SEARCH_KEY);
        assert_eq!(search.role, Role::Edit);
        assert_eq!(search.name, "搜尋小工具");
        assert!(search.focusable);
        assert_eq!(search.region, Region::Content);
        // 整列：展開這種內容；名稱只有內容與樣式數，不提套件
        let row = item(&ui, "g0:fold:cpu");
        assert_eq!((row.focusable, row.expanded), (true, Some(false)));
        assert_eq!(row.name, "處理器，1 種樣式");
        assert_eq!(row.help, "電腦狀態");
        // 「加入」：名稱有內容與尺寸；已在桌面的數量在說明
        let add = item(&ui, "g0:add:cpu:4x2");
        assert_eq!(add.role, Role::Button);
        assert_eq!(add.name, "加入「處理器」，中型 4×2");
        assert_eq!(add.help, "桌面上有 1 個");
        assert_eq!(add.region, Region::GalleryList);
        let block = add.container.as_ref().expect("block");
        assert_eq!(block.kind, ContainerKind::Group);
        assert_eq!(block.name, "處理器");
        assert_eq!(item(&ui, "g0:add:memory:4x2").help, "");
        // 尺寸是整頁一個單選組
        let size = item(&ui, "shelf:size:4x2");
        assert_eq!((size.role, size.selected), (Role::Radio, Some(true)));
        assert_eq!(size.region, Region::Content);
        assert_eq!(item(&ui, "shelf:size:2x2").selected, Some(false));
        let group = size.container.as_ref().expect("group");
        assert_eq!(group.kind, ContainerKind::RadioGroup);
        assert_eq!(group.name, "卡片形狀");
        let level = item(&ui, "shelf:level:medium");
        assert_eq!((level.role, level.selected), (Role::Radio, Some(true)));
        assert_eq!(item(&ui, "shelf:level:small").selected, Some(false));
        // 小工具的畫面是預覽圖：不是鍵盤停駐點
        let card = item(&ui, "g0:card:cpu:4x2");
        assert_eq!((card.role, card.focusable), (Role::Text, false));
        assert_eq!(card.name, "預覽：處理器，中型 4×2");
    }

    #[test]
    fn sample_previews_say_so_and_stop_when_real_data_arrives() {
        let mut ui = gallery_page(0.0);
        let medium = WidgetSize::Medium4x2;
        let picture = |sample| {
            super::super::gallery_runtime::thumb_state_from(Ok(crate::ManagerThumbnail {
                width_px: 1,
                height_px: 1,
                bgra_pixels: vec![0; 4],
                image: None,
                outset_dip: 0.0,
                revision: 1,
                sample,
            }))
        };
        let key = gallery_paint::thumb_key(
            &ui,
            0,
            medium,
            &deskkit_common::widget_look::WidgetLook::of_mode(Some("cpu")),
        )
        .expect("key");
        ui.store_thumbnail(&key, picture(true));
        refresh(&mut ui);
        assert_eq!(
            item(&ui, "g0:card:cpu:4x2").name,
            "預覽（示意）：處理器，中型 4×2"
        );
        // 只標示那一張
        assert_eq!(
            item(&ui, "g0:card:memory:4x2").name,
            "預覽：記憶體，中型 4×2"
        );
        ui.store_thumbnail(&key, picture(false));
        refresh(&mut ui);
        assert_eq!(item(&ui, "g0:card:cpu:4x2").name, "預覽：處理器，中型 4×2");
    }

    #[test]
    fn shelf_groups_are_one_tab_stop_each_with_arrow_keys_inside() {
        let ui = gallery_page(0.0);
        let items = focus_items(&ui.a11y_items);
        let mut order = Vec::new();
        let mut current: Option<String> = None;
        for _ in 0..8 {
            current = next_tab_stop(&items, current.as_ref(), TabDirection::Forward);
            order.push(current.clone().unwrap_or_default());
        }
        assert_eq!(
            order,
            [
                "nav:0",
                SEARCH_KEY,
                "shelf:level:medium",
                "shelf:size:4x2",
                "g0:fold:cpu",
                "g0:add:cpu:4x2",
                "g0:add:memory:4x2",
                "nav:0"
            ]
        );
        for (from, to) in [
            ("g0:fold:cpu", Some("g0:fold:memory")),
            ("shelf:size:2x2", Some("shelf:size:4x2")),
        ] {
            assert_eq!(
                crate::focus::step_in_group(&items, &from.to_string(), 1).as_deref(),
                to
            );
        }
        for (target, key) in [
            (PreviewFocusTarget::ShelfAdd(1), "g0:add:memory:4x2"),
            (PreviewFocusTarget::ShelfFold(1), "g0:fold:memory"),
            (PreviewFocusTarget::ShelfSize(0), "shelf:size:1x2"),
        ] {
            assert_eq!(
                resolve_preview_focus(&ui.a11y_items, target).as_deref(),
                Some(key)
            );
        }
    }

    #[test]
    fn gallery_tree_has_edit_and_content_groups_and_hides_rows_under_the_header() {
        let ui = gallery_page(0.0);
        let tree = A11yTree::build(&ui.a11y_items, &tree_context(&ui, 1.0));
        let content = tree.find("content").expect("content");
        assert_eq!(tree.nodes[content].name, "小工具");
        let search = tree.find(SEARCH_KEY).expect("search");
        assert_eq!(tree.nodes[search].role, NodeRole::Item(Role::Edit));
        assert_eq!(tree.nodes[search].parent, Some(content));
        // 原生搜尋欄由 UIA 代管（值與文字模式來自原生 EDIT）
        assert_eq!(tree.nodes[search].hosted_hwnd, 0x1234);
        for mode in ["cpu", "memory"] {
            let block = tree.find(&format!("g0:block:{mode}")).expect("block");
            assert_eq!(
                tree.nodes[block].role,
                NodeRole::Container(ContainerKind::Group)
            );
            assert_eq!(tree.nodes[block].parent, Some(content));
            assert!(!tree.nodes[block].focusable);
            let mut kids: Vec<&str> = tree.nodes[block]
                .children
                .iter()
                .map(|&c| tree.nodes[c].key.as_str())
                .collect();
            kids.sort_unstable();
            assert_eq!(
                kids,
                [
                    format!("g0:add:{mode}:4x2"),
                    format!("g0:card:{mode}:4x2"),
                    format!("g0:fold:{mode}")
                ]
            );
        }
        let sizes = tree.find("shelf:sizes").expect("sizes");
        assert_eq!(
            tree.nodes[sizes].role,
            NodeRole::Container(ContainerKind::RadioGroup)
        );
        // 捲到頁首底下的項目：仍可由鍵盤與螢幕閱讀器到達，但不在可見範圍
        let scrolled = gallery_page(200.0);
        let tree = A11yTree::build(&scrolled.a11y_items, &tree_context(&scrolled, 1.0));
        let card = tree.find("g0:card:cpu:4x2").expect("card");
        assert!(tree.nodes[card].visible_bounds().is_none());
        let scrolled = gallery_page(60.0);
        let tree = A11yTree::build(&scrolled.a11y_items, &tree_context(&scrolled, 1.0));
        let card = tree.find("g0:card:cpu:4x2").expect("card");
        let visible = tree.nodes[card].visible_bounds().expect("partly visible");
        assert!((visible.top - GALLERY_LIST_TOP).abs() < 0.01);
        // 滑鼠：被頁首遮住的清單項目不接受點擊，頁首上的搜尋欄與清單內露出的部分可以
        assert_eq!(scrolled.hit_at(300.0, 60.0), Some(HitId::GallerySearch));
        assert_eq!(scrolled.hit_at(270.0, 76.0), None);
        let cpu = Some("cpu".to_string());
        assert_eq!(
            scrolled.hit_at(270.0, 100.0),
            Some(HitId::ShelfCard(
                0,
                deskkit_common::widget_look::WidgetLook::of_mode(Some("cpu")),
                WidgetSize::Medium4x2
            ))
        );
        assert_eq!(
            scrolled.hit_at(252.0, 100.0),
            Some(HitId::ShelfFold(0, cpu))
        );
    }

    #[test]
    fn preview_focus_targets_resolve() {
        let ui = appearance_page();
        let items = &ui.a11y_items;
        assert_eq!(
            resolve_preview_focus(items, PreviewFocusTarget::Sidebar(1)).as_deref(),
            Some("nav:1")
        );
        assert_eq!(
            resolve_preview_focus(items, PreviewFocusTarget::FirstToggle).as_deref(),
            Some("locked")
        );
        assert_eq!(
            resolve_preview_focus(items, PreviewFocusTarget::FirstButton).as_deref(),
            Some("reset-layout")
        );
        assert_eq!(
            resolve_preview_focus(items, PreviewFocusTarget::Segment(2)).as_deref(),
            Some("theme:2")
        );
        assert_eq!(
            resolve_preview_focus(items, PreviewFocusTarget::ConsentCancel),
            None
        );
    }

    #[test]
    fn tone_sliders_expose_slider_role_and_range_info_and_compact_swatch_rings() {
        use super::super::tone_model::{SWATCH_DIAMETER, ToneSliderKind, ToneTarget};
        let mut ui = appearance_page();
        ui.hits.push(HitZone {
            id: HitId::ToneSwatch(ToneTarget::Global, 1),
            rect: D2D_RECT_F {
                left: 500.0,
                top: 200.0,
                right: 523.0,
                bottom: 224.0,
            },
        });
        ui.hits.push(HitZone {
            id: HitId::ToneSlider(ToneTarget::Global, ToneSliderKind::Hue),
            rect: D2D_RECT_F {
                left: 500.0,
                top: 250.0,
                right: 720.0,
                bottom: 282.0,
            },
        });
        refresh(&mut ui);
        let swatch = ui
            .a11y_items
            .iter()
            .find(|i| i.key == "tone:swatch:1")
            .expect("swatch");
        assert!((swatch.rect.width() - SWATCH_DIAMETER).abs() < 0.01);
        assert!(matches!(swatch.ring, RingShape::CompactOutset { .. }));

        let slider = ui
            .a11y_items
            .iter()
            .find(|i| i.key == "tone:slider:hue")
            .expect("slider");
        assert_eq!(slider.role, Role::Slider);
        let range = slider.range.expect("range");
        assert_eq!(range.min, 0.0);
        assert_eq!(range.max, 360.0);
        assert_eq!(range.small_step, 5.0);
        assert_eq!(range.large_step, 15.0);

        let tree = A11yTree::build(&ui.a11y_items, &tree_context(&ui, 1.0));
        let idx = tree.find("tone:slider:hue").expect("tree slider");
        assert_eq!(tree.nodes[idx].role, NodeRole::Item(Role::Slider));
        assert_eq!(tree.nodes[idx].range, Some(range));
    }

    #[test]
    fn sidebar_view_and_wrapped_gallery_clip_match_uia_and_focus_order() {
        let mut ui = gallery_page(0.0);
        // 清單裁切區下移至 150.0 DIP 時，GalleryList 的可視區跟隨動態值
        ui.list_clip_top = 150.0;
        ui.hits
            .push(zone(HitId::SidebarView(0), 10.0, 136.0, 114.0, 160.0));
        ui.hits
            .push(zone(HitId::SidebarView(1), 114.0, 136.0, 218.0, 160.0));
        refresh(&mut ui);

        // SidebarView 位於固定分頁與右側搜尋欄之間（視覺由上到下 Tab 順序）
        let focus = focus_items(&ui.a11y_items);
        let first = next_tab_stop(&focus, None, TabDirection::Forward);
        assert_eq!(first.as_deref(), Some("nav:0"));
        let second = next_tab_stop(&focus, first.as_ref(), TabDirection::Forward);
        assert_eq!(second.as_deref(), Some("sidebar:view:0"));

        // UIA 樹中「側邊欄視圖」為獨立 RadioGroup（不可塞在 sidebar TabList 之下）
        let tree = A11yTree::build(&ui.a11y_items, &tree_context(&ui, 1.0));
        let grp_idx = tree
            .find("sidebar:view-mode")
            .expect("sidebar view radio group");
        assert_eq!(
            tree.nodes[grp_idx].role,
            NodeRole::Container(ContainerKind::RadioGroup)
        );
        assert_eq!(tree.nodes[grp_idx].parent, Some(0));
        let desktop_idx = tree.find("sidebar:view:0").expect("desktop radio");
        assert_eq!(tree.nodes[desktop_idx].parent, Some(grp_idx));

        // GalleryList 的可視區上緣跟隨動態 list_clip_top (150.0)，而非硬編碼 GALLERY_LIST_TOP (80.0)
        let add_idx = tree.find("g0:add:cpu:4x2").expect("add");
        assert!((tree.nodes[add_idx].viewport.top - 150.0).abs() < 0.01);
        assert!(tree.nodes[add_idx].visible_bounds().is_some());
        // 捲到 112..136 的按鈕位於 150.0 之上，必須回報為 Offscreen (visible_bounds == None)
        let mut scrolled_ui = gallery_page(120.0);
        scrolled_ui.list_clip_top = 150.0;
        refresh(&mut scrolled_ui);
        let scrolled_tree =
            A11yTree::build(&scrolled_ui.a11y_items, &tree_context(&scrolled_ui, 1.0));
        let hidden_idx = scrolled_tree.find("g0:add:cpu:4x2").expect("hidden");
        assert!(scrolled_tree.nodes[hidden_idx].visible_bounds().is_none());
    }

    #[test]
    fn closed_dropdown_is_a_combo_box_with_value_and_expand_state() {
        let mut ui = widget_page();
        let anchor = HitId::ConfigDropdown(0, "units".to_string());
        ui.hits.push(zone(anchor, 640.0, 262.0, 782.0, 286.0));
        refresh(&mut ui);
        let combo = item(&ui, "w0:cfg:units");
        assert_eq!(combo.role, Role::ComboBox);
        assert_eq!(combo.name, "單位");
        assert_eq!(combo.value.as_deref(), Some("華氏"));
        assert_eq!(combo.expanded, Some(false));
        assert!(combo.focusable && combo.enabled);
        let tree = A11yTree::build(&ui.a11y_items, &tree_context(&ui, 1.0));
        let node = &tree.nodes[tree.find("w0:cfg:units").expect("node")];
        assert_eq!(node.value.as_deref(), Some("華氏"));
        assert_eq!(node.expanded, Some(false));
        assert!(!node.invokable() && !node.selectable());
        assert!(tree.find(MENU_KEY).is_none());
    }

    #[test]
    fn advanced_row_is_a_disclosure_button() {
        let mut ui = widget_page();
        ui.hits.push(zone(
            HitId::WidgetAdvancedToggle(0),
            248.0,
            400.0,
            796.0,
            440.0,
        ));
        refresh(&mut ui);
        let row = item(&ui, "w0:advanced");
        assert_eq!((row.role, row.expanded), (Role::Button, Some(false)));
        let key = ui.widgets[0].instance_key.clone();
        ui.advanced_open.insert(key);
        refresh(&mut ui);
        assert_eq!(item(&ui, "w0:advanced").expanded, Some(true));
    }
}
