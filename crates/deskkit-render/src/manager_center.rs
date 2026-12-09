//! macOS Sonoma / Sequoia 風格「DeskKit 管理中心」（動態每小工具獨立設定 + 獨立套件安裝/升級 + 原生 DWM Acrylic 毛玻璃與彈簧動畫）。
//!
//! - **主程式純框架化**：本視窗完全不硬編碼任何小工具清單或設定項目，所有小工具頁面、開關、分段選單、數字微調與專屬動作皆由各套件 `manifest.toml` 的 `[[config]]` / `[[actions]]` 自動生成。
//! - **零 `WebView2` / 零常駐記憶體**：開啟時共用既有 [`SharedGpuDevice`] 建立單一 `IDCompositionSurface`，關閉時立即 `DestroyWindow` 釋放全部表面與計時器。
//! - **原生毛玻璃與按需 60fps 彈簧動畫**：開窗淡入微升、側邊欄選中膠囊滑動、macOS 綠色撥動開關平滑滑動與變色、滑動式 Segmented Control、分頁淡入切換；收斂後立即停用計時器維持 0% 待機 CPU。

#![allow(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::Instant;

use deskkit_common::package::PackageSource;
use deskkit_common::{ColorRgba, ConfigFieldType, ThemeMode, WidgetManifest, WidgetSize};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP,
    D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_CAP_STYLE_ROUND, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_LAYER_OPTIONS1_NONE,
    D2D1_LAYER_PARAMETERS1, D2D1_LINE_JOIN_ROUND, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_MAP_OPTIONS_READ, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, ID2D1DeviceContext, ID2D1Factory, ID2D1RenderTarget,
    ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteFactory,
};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, HTCLIENT,
    IDC_ARROW, KillTimer, LoadCursorW, MSG, PostMessageW, RegisterClassExW, SM_CXSCREEN,
    SM_CYSCREEN, SW_SHOWNORMAL, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, WM_CLOSE, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCHITTEST, WM_PAINT,
    WM_TIMER, WNDCLASSEXW, WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
};
use windows::core::{PCWSTR, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::icons::draw_vector_icon;
use crate::painter::{OffscreenFrame, WidgetSurface};
use crate::{RenderError, WallpaperBlurCache};

const MANAGER_CLASS: PCWSTR = w!("DeskKitMacOSManagerWindowClass");
const ANIM_TIMER_ID: usize = 9001;
const DWMSBT_TRANSIENTWINDOW: u32 = 3;
const WM_MOUSELEAVE: u32 = 0x02A3;

/// 管理中心視窗邏輯寬度 (DIP)。
pub const MANAGER_WIDTH_DIP: f32 = 820.0;
/// 管理中心視窗邏輯高度 (DIP)。
pub const MANAGER_HEIGHT_DIP: f32 = 580.0;
const SIDEBAR_WIDTH_DIP: f32 = 224.0;
const FOOTER_HEIGHT_DIP: f32 = 58.0;

/// 傳入管理中心的單一已安裝小工具套件與其獨立設定快照。
#[derive(Debug, Clone)]
pub struct ManagerWidgetEntry {
    /// 該套件的完整 Manifest（含版本、權限、`[[config]]` 與 `[[actions]]`）
    pub manifest: WidgetManifest,
    /// 套件來源（內建或使用者獨立安裝/升級）
    pub source: PackageSource,
    /// 目前是否於桌面啟用
    pub enabled: bool,
    /// 目前選用的卡片尺寸
    pub selected_size: WidgetSize,
    /// 該小工具獨立設定檔中的目前鍵值
    pub config_values: BTreeMap<String, String>,
}

/// 管理中心回傳之單一小工具獨立設定與啟用狀態更新。
#[derive(Debug, Clone)]
pub struct ManagerWidgetUpdate {
    /// 套件唯一 ID
    pub widget_id: String,
    /// 是否於桌面啟用
    pub enabled: bool,
    /// 選用的卡片尺寸
    pub selected_size: WidgetSize,
    /// 更新後的該小工具專屬獨立設定鍵值對
    pub config_values: BTreeMap<String, String>,
}

/// 使用者於某個小工具獨立設定頁點擊的專屬動作事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerActionTrigger {
    /// 目標小工具套件 ID
    pub widget_id: String,
    /// 宣告於 `[[actions]]` 的動作 ID
    pub action_id: String,
    /// 若該動作宣告 `prompt_text = true`，此處為使用者透過中文 IME 輸入的內容
    pub payload: Option<String>,
}

/// 開啟 macOS 風格「DeskKit 管理中心」時傳入的系統與動態套件狀態。
#[derive(Debug, Clone)]
pub struct ManagerCenterInput {
    /// 目前主題模式
    pub theme: ThemeMode,
    /// 是否鎖定桌面小工具拖移
    pub locked: bool,
    /// 是否暫時隱藏全部小工具
    pub hidden_all: bool,
    /// 多螢幕拓撲與解析度摘要
    pub topology_summary: String,
    /// 引擎自我健康監控摘要
    pub health_summary: String,
    /// 無線週邊電量摘要（`BW-04b`）
    pub wireless_summary: String,
    /// 動態探索到的全部已安裝小工具套件清單（每個皆帶自身設定 Schema）
    pub widgets: Vec<ManagerWidgetEntry>,
}

/// 使用者按下「套用變更」後回傳的更新結果與套件管理動作。
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct ManagerCenterResult {
    /// 選定的全域主題
    pub theme: ThemeMode,
    /// 是否鎖定位置
    pub locked: bool,
    /// 是否暫時隱藏全部小工具
    pub hidden_all: bool,
    /// 是否要求依多螢幕重新排列
    pub reset_layout: bool,
    /// 各小工具獨立更新結果（各自寫回獨立設定檔 `configs/<widget-id>.toml`）
    pub widgets: Vec<ManagerWidgetUpdate>,
    /// 各小工具待執行的專屬動作
    pub triggered_actions: Vec<ManagerActionTrigger>,
    /// 若使用者於「套件與診斷」選取了新套件資料夾進行獨立安裝或升級，此處回傳該資料夾路徑
    pub install_package_dir: Option<PathBuf>,
    /// 使用者要求移除的使用者獨立安裝套件 ID 清單
    pub uninstall_widget_ids: Vec<String>,
}

/// 管理中心外部原生對話框與即時套用回呼（所有修改無需按下套用即刻同步桌面，全由宿主透過標準介面提供）。
pub struct ManagerHostCallbacks<'a> {
    /// 彈出原生中文 IME 文字輸入框（帶入標題，回傳使用者輸入字串）
    pub prompt_text: &'a mut dyn FnMut(&str) -> Option<String>,
    /// 彈出原生 Windows 資料夾選擇器以挑選小工具套件目錄
    pub pick_package_folder: &'a mut dyn FnMut() -> Option<PathBuf>,
    /// 任何設定或動作變更時立即呼叫，免按「套用」即刻更新桌面小工具與獨立設定檔
    pub on_live_change: &'a mut dyn FnMut(&ManagerCenterResult),
}

/// 互動命中區域識別碼。
#[derive(Debug, Clone, PartialEq, Eq)]
enum HitId {
    CloseTrafficLight,
    TitleDrag,
    NavTab(usize),
    ThemeSeg(usize),
    ToggleLocked,
    ToggleHidden,
    BtnResetLayout,
    BtnInstallPackage,
    PkgOverviewToggle(usize),
    WidgetEnabledToggle(usize),
    WidgetSizeSeg(usize, usize),
    ConfigBool(usize, String),
    ConfigChoice(usize, String, usize),
    ConfigNumberDec(usize, String),
    ConfigNumberInc(usize, String),
    ConfigTextEdit(usize, String),
    WidgetAction(usize, usize),
    WidgetUninstall(usize),
    BtnApply,
}

#[derive(Debug, Clone)]
struct HitZone {
    id: HitId,
    rect: D2D_RECT_F,
}

/// 解析二階臨界阻尼彈簧數值（無過衝絲滑手感，收斂後即停止計時器確保 0% 待機 CPU）。
#[derive(Debug, Clone, Copy)]
struct SpringVal {
    current: f32,
    velocity: f32,
    target: f32,
}

impl SpringVal {
    const fn new(val: f32) -> Self {
        Self {
            current: val,
            velocity: 0.0,
            target: val,
        }
    }

    fn set(&mut self, target: f32) {
        self.target = target;
    }

    fn step(&mut self, dt: f32, omega: f32) -> bool {
        let delta = self.current - self.target;
        if delta.abs() < 0.002 && self.velocity.abs() < 0.02 {
            self.current = self.target;
            self.velocity = 0.0;
            return false;
        }
        let clamped_dt = dt.clamp(0.001, 0.05);
        let decay = (-omega * clamped_dt).exp();
        let coeff = self.velocity + omega * delta;
        self.current = self.target + (delta + coeff * clamped_dt) * decay;
        self.velocity = (self.velocity - coeff * omega * clamped_dt) * decay;

        if (self.current - self.target).abs() < 0.002 && self.velocity.abs() < 0.02 {
            self.current = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

/// 計算系統固定區分頁（0..2）的邏輯 Y 座標。
#[allow(clippy::cast_precision_loss)]
fn sidebar_sys_y(tab: usize) -> f32 {
    88.0 + (tab.min(1) as f32) * 38.0
}

/// 計算小工具捲動清單內分頁（>=2）相對於清單頂部的未捲動 Y 座標（渲染時直接減去 `sidebar_scroll`，杜絕捲動慢半拍）。
#[allow(clippy::cast_precision_loss)]
fn sidebar_widget_local_y(tab: usize) -> f32 {
    (tab.saturating_sub(2) as f32) * 34.0
}

/// 依套件 ID 自動映射對應之 Apple SF Symbols 向量圖示名稱（主程式零小工具硬編碼相依）。
fn widget_sidebar_icon(widget_id: &str) -> &'static str {
    if widget_id.contains("calendar") {
        "calendar"
    } else if widget_id.contains("device-battery") {
        "battery"
    } else if widget_id.contains("battery") || widget_id.contains("device") {
        "devices"
    } else if widget_id.contains("ai-usage") || widget_id.contains("ai") {
        "spark"
    } else if widget_id.contains("clock") {
        "clock"
    } else if widget_id.contains("network") {
        "wifi"
    } else if widget_id.contains("notes") || widget_id.contains("todo") {
        "checklist"
    } else if widget_id.contains("pomodoro") {
        "flame"
    } else if widget_id.contains("quick-actions") || widget_id.contains("audio") {
        "speaker"
    } else if widget_id.contains("storage") || widget_id.contains("disk") {
        "drive"
    } else if widget_id.contains("system") || widget_id.contains("cpu") {
        "cpu"
    } else {
        "spark"
    }
}

/// 管理中心執行期互動與動畫狀態。
#[allow(clippy::struct_excessive_bools)]
struct ManagerUiState {
    active_tab: usize,
    theme: ThemeMode,
    locked: bool,
    hidden_all: bool,
    reset_layout: bool,
    topology_summary: String,
    health_summary: String,
    wireless_summary: String,
    widgets: Vec<ManagerWidgetEntry>,
    triggered_actions: Vec<ManagerActionTrigger>,
    install_package_dir: Option<PathBuf>,
    uninstall_widget_ids: Vec<String>,
    status_banner: Option<String>,

    sidebar_scroll: SpringVal,
    content_scroll: SpringVal,

    // macOS Sequoia 彈簧動畫與轉場狀態
    entrance: SpringVal,
    content_alpha: SpringVal,
    content_slide_y: SpringVal,
    sidebar_sys_pill_y: SpringVal,
    sidebar_widget_pill_y: SpringVal,
    theme_seg_x: SpringVal,
    toggle_locked_anim: SpringVal,
    toggle_hidden_anim: SpringVal,
    /// 動態鍵值動畫表（涵蓋所有小工具開關、尺寸分段滑塊與各小工具獨立設定開關/分段）
    springs: HashMap<String, SpringVal>,

    hovered: Option<HitId>,
    hits: Vec<HitZone>,
    last_frame: Instant,
    animating: bool,
}

impl ManagerUiState {
    fn from_input(input: &ManagerCenterInput, animate_entrance: bool, initial_tab: usize) -> Self {
        let mut entrance = SpringVal::new(if animate_entrance { 0.0 } else { 1.0 });
        entrance.set(1.0);

        let max_tab = 1 + input.widgets.len();
        let tab = initial_tab.min(max_tab);
        let mut springs = HashMap::with_capacity(32);

        for (i, entry) in input.widgets.iter().enumerate() {
            springs.insert(
                format!("w_en:{i}"),
                SpringVal::new(if entry.enabled { 1.0 } else { 0.0 }),
            );
            let sz_idx = entry
                .manifest
                .widget
                .sizes
                .iter()
                .position(|&s| s == entry.selected_size)
                .unwrap_or(0);
            #[allow(clippy::cast_precision_loss)]
            springs.insert(format!("w_sz:{i}"), SpringVal::new(sz_idx as f32));

            for field in &entry.manifest.config {
                let val = entry
                    .config_values
                    .get(&field.key)
                    .map_or(field.default.as_str(), String::as_str);
                match field.field_type {
                    ConfigFieldType::Bool => {
                        let on = val == "true" || val == "1";
                        springs.insert(
                            format!("cfg:{i}:{}", field.key),
                            SpringVal::new(if on { 1.0 } else { 0.0 }),
                        );
                    }
                    ConfigFieldType::Choice => {
                        let idx = field
                            .options
                            .iter()
                            .position(|o| o.value == val)
                            .unwrap_or(0);
                        #[allow(clippy::cast_precision_loss)]
                        springs
                            .insert(format!("cfg:{i}:{}", field.key), SpringVal::new(idx as f32));
                    }
                    ConfigFieldType::Text | ConfigFieldType::Number => {}
                }
            }
        }

        Self {
            active_tab: tab,
            theme: input.theme,
            locked: input.locked,
            hidden_all: input.hidden_all,
            reset_layout: false,
            topology_summary: input.topology_summary.clone(),
            health_summary: input.health_summary.clone(),
            wireless_summary: input.wireless_summary.clone(),
            widgets: input.widgets.clone(),
            triggered_actions: Vec::new(),
            install_package_dir: None,
            uninstall_widget_ids: Vec::new(),
            status_banner: None,
            sidebar_scroll: SpringVal::new(0.0),
            content_scroll: SpringVal::new(0.0),
            entrance,
            content_alpha: SpringVal::new(1.0),
            content_slide_y: SpringVal::new(0.0),
            sidebar_sys_pill_y: SpringVal::new(sidebar_sys_y(tab)),
            sidebar_widget_pill_y: SpringVal::new(sidebar_widget_local_y(tab)),
            #[allow(clippy::cast_precision_loss)]
            theme_seg_x: SpringVal::new(theme_to_seg_index(input.theme) as f32),
            toggle_locked_anim: SpringVal::new(if input.locked { 1.0 } else { 0.0 }),
            toggle_hidden_anim: SpringVal::new(if input.hidden_all { 1.0 } else { 0.0 }),
            springs,
            hovered: None,
            hits: Vec::with_capacity(48),
            last_frame: Instant::now(),
            animating: animate_entrance,
        }
    }

    fn spring_value(&self, key: &str, fallback: f32) -> f32 {
        self.springs.get(key).map_or(fallback, |s| s.current)
    }

    fn sync_targets(&mut self) {
        #[allow(clippy::cast_precision_loss)]
        self.theme_seg_x.set(theme_to_seg_index(self.theme) as f32);
        self.toggle_locked_anim
            .set(if self.locked { 1.0 } else { 0.0 });
        self.toggle_hidden_anim
            .set(if self.hidden_all { 1.0 } else { 0.0 });

        for (i, entry) in self.widgets.iter().enumerate() {
            let en_val = if entry.enabled { 1.0 } else { 0.0 };
            self.springs
                .entry(format!("w_en:{i}"))
                .or_insert_with(|| SpringVal::new(en_val))
                .set(en_val);

            let sz_idx = entry
                .manifest
                .widget
                .sizes
                .iter()
                .position(|&s| s == entry.selected_size)
                .unwrap_or(0);
            #[allow(clippy::cast_precision_loss)]
            let sz_f = sz_idx as f32;
            self.springs
                .entry(format!("w_sz:{i}"))
                .or_insert_with(|| SpringVal::new(sz_f))
                .set(sz_f);

            for field in &entry.manifest.config {
                let val = entry
                    .config_values
                    .get(&field.key)
                    .map_or(field.default.as_str(), String::as_str);
                match field.field_type {
                    ConfigFieldType::Bool => {
                        let target = if val == "true" || val == "1" {
                            1.0
                        } else {
                            0.0
                        };
                        self.springs
                            .entry(format!("cfg:{i}:{}", field.key))
                            .or_insert_with(|| SpringVal::new(target))
                            .set(target);
                    }
                    ConfigFieldType::Choice => {
                        let idx = field
                            .options
                            .iter()
                            .position(|o| o.value == val)
                            .unwrap_or(0);
                        #[allow(clippy::cast_precision_loss)]
                        let target = idx as f32;
                        self.springs
                            .entry(format!("cfg:{i}:{}", field.key))
                            .or_insert_with(|| SpringVal::new(target))
                            .set(target);
                    }
                    ConfigFieldType::Text | ConfigFieldType::Number => {}
                }
            }
        }
    }

    fn step_animations(&mut self, now: Instant) -> bool {
        let dt = now
            .saturating_duration_since(self.last_frame)
            .as_secs_f32()
            .clamp(0.001, 0.06);
        self.last_frame = now;
        self.sync_targets();

        let mut active = false;
        active |= self.entrance.step(dt, 20.0);
        active |= self.content_alpha.step(dt, 22.0);
        active |= self.content_slide_y.step(dt, 24.0);
        active |= self.sidebar_scroll.step(dt, 28.0);
        active |= self.content_scroll.step(dt, 28.0);
        if self.active_tab < 2 {
            self.sidebar_sys_pill_y.set(sidebar_sys_y(self.active_tab));
            active |= self.sidebar_sys_pill_y.step(dt, 28.0);
        } else {
            self.sidebar_widget_pill_y
                .set(sidebar_widget_local_y(self.active_tab));
            active |= self.sidebar_widget_pill_y.step(dt, 28.0);
        }
        active |= self.theme_seg_x.step(dt, 24.0);
        active |= self.toggle_locked_anim.step(dt, 24.0);
        active |= self.toggle_hidden_anim.step(dt, 24.0);
        for sp in self.springs.values_mut() {
            active |= sp.step(dt, 24.0);
        }
        self.animating = active;
        active
    }

    fn to_result(&self) -> ManagerCenterResult {
        let mut updates: Vec<ManagerWidgetUpdate> = self
            .widgets
            .iter()
            .map(|w| ManagerWidgetUpdate {
                widget_id: w.manifest.widget.id.clone(),
                enabled: w.enabled,
                selected_size: w.selected_size,
                config_values: w.config_values.clone(),
            })
            .collect();
        if !updates.is_empty() && !updates.iter().any(|u| u.enabled) {
            updates[0].enabled = true;
        }
        ManagerCenterResult {
            theme: self.theme,
            locked: self.locked,
            hidden_all: self.hidden_all,
            reset_layout: self.reset_layout,
            widgets: updates,
            triggered_actions: self.triggered_actions.clone(),
            install_package_dir: self.install_package_dir.clone(),
            uninstall_widget_ids: self.uninstall_widget_ids.clone(),
        }
    }
}

const fn theme_to_seg_index(mode: ThemeMode) -> usize {
    match mode {
        ThemeMode::Dark => 0,
        ThemeMode::Light => 1,
        ThemeMode::Tinted | ThemeMode::HighContrast => 2,
    }
}

const fn seg_index_to_theme(idx: usize) -> ThemeMode {
    match idx {
        1 => ThemeMode::Light,
        2 => ThemeMode::Tinted,
        _ => ThemeMode::Dark,
    }
}

const fn size_label_zh(size: WidgetSize) -> &'static str {
    match size {
        WidgetSize::Small2x2 => "2×2 小",
        WidgetSize::Medium4x2 => "4×2 中",
        WidgetSize::Large4x4 => "4×4 大",
        WidgetSize::XLarge6x4 => "6×4 寬",
    }
}

/// 視窗訊息迴圈所持有的執行期狀態。
#[allow(clippy::struct_excessive_bools)]
struct WindowRuntime<'a, 'b> {
    gpu: &'a SharedGpuDevice,
    wallpaper: Option<&'a WallpaperBlurCache>,
    surface: Option<WidgetSurface>,
    ui: ManagerUiState,
    dpi_scale: f32,
    callbacks: ManagerHostCallbacks<'b>,
    dragging: bool,
    drag_start_cursor: POINT,
    drag_start_win: RECT,
    tracking_mouse: bool,
    timer_running: bool,
    accepted: bool,
    done: bool,
}

impl WindowRuntime<'_, '_> {
    fn ensure_anim_timer(&mut self, hwnd: HWND) {
        if self.ui.animating && !self.timer_running {
            // SAFETY: 有效視窗啟動 8ms (120Hz) 高滑順度彈簧計時器，收斂即停維持 0% 待機 CPU。
            unsafe {
                let _ = SetTimer(Some(hwnd), ANIM_TIMER_ID, 8, None);
            }
            self.timer_running = true;
        } else if !self.ui.animating && self.timer_running {
            // SAFETY: 動畫已收斂，停用計時器維持 0% 待機 CPU。
            unsafe {
                let _ = KillTimer(Some(hwnd), ANIM_TIMER_ID);
            }
            self.timer_running = false;
        }
    }

    fn redraw(&mut self, hwnd: HWND) {
        let Some(ref mut surface) = self.surface else {
            return;
        };
        let dpi = self.dpi_scale * 96.0;
        let mut offset = POINT::default();
        // SAFETY: 成對呼叫 `BeginDraw` / `EndDraw`，於釋放 ctx 後統一 `gpu.commit()`。
        unsafe {
            let Ok(ctx) = surface.begin_draw_raw(&raw mut offset) else {
                return;
            };
            ctx.SetDpi(dpi, dpi);
            #[allow(clippy::cast_precision_loss)]
            let tx = (offset.x as f32) / self.dpi_scale;
            #[allow(clippy::cast_precision_loss)]
            let ty = (offset.y as f32) / self.dpi_scale;
            ctx.SetTransform(&Matrix3x2::translation(tx, ty));
            let _ =
                paint_manager_window(&ctx, self.gpu, &mut self.ui, self.wallpaper.is_some(), true);
            drop(ctx);
            let _ = surface.end_draw_raw();
            let _ = self.gpu.commit();
        }
        self.ensure_anim_timer(hwnd);
    }

    /// 即時將目前設定與動作同步至桌面宿主（免按「套用」即刻生效），並清空已執行之一次性事件。
    fn emit_live_change(&mut self) {
        let snapshot = self.ui.to_result();
        (self.callbacks.on_live_change)(&snapshot);
        self.ui.reset_layout = false;
        self.ui.triggered_actions.clear();
        self.ui.install_package_dir = None;
        self.ui.uninstall_widget_ids.clear();
    }

    #[allow(clippy::too_many_lines)]
    fn handle_click(&mut self, hwnd: HWND, hit: HitId) {
        let mut live_changed = false;
        match hit {
            HitId::CloseTrafficLight | HitId::BtnApply => {
                self.accepted = true;
                self.done = true;
                // SAFETY: 請求關閉管理中心（所有修改皆已即時生效）。
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                return;
            }
            HitId::NavTab(tab) => {
                if self.ui.active_tab != tab {
                    let prev_tab = self.ui.active_tab;
                    self.ui.active_tab = tab;
                    self.ui.content_scroll = SpringVal::new(0.0);
                    self.ui.content_alpha = SpringVal::new(0.0);
                    self.ui.content_alpha.set(1.0);
                    self.ui.content_slide_y = SpringVal::new(12.0);
                    self.ui.content_slide_y.set(0.0);
                    if tab < 2 {
                        if prev_tab >= 2 {
                            self.ui.sidebar_sys_pill_y = SpringVal::new(sidebar_sys_y(tab));
                        } else {
                            self.ui.sidebar_sys_pill_y.set(sidebar_sys_y(tab));
                        }
                    } else if prev_tab < 2 {
                        self.ui.sidebar_widget_pill_y = SpringVal::new(sidebar_widget_local_y(tab));
                    } else {
                        self.ui
                            .sidebar_widget_pill_y
                            .set(sidebar_widget_local_y(tab));
                    }
                    self.ui.animating = true;
                }
            }
            HitId::ThemeSeg(idx) => {
                self.ui.theme = seg_index_to_theme(idx);
                self.ui.animating = true;
                apply_dwm_chrome(hwnd, !matches!(self.ui.theme, ThemeMode::Light));
                live_changed = true;
            }
            HitId::ToggleLocked => {
                self.ui.locked = !self.ui.locked;
                self.ui.animating = true;
                live_changed = true;
            }
            HitId::ToggleHidden => {
                self.ui.hidden_all = !self.ui.hidden_all;
                self.ui.animating = true;
                live_changed = true;
            }
            HitId::BtnResetLayout => {
                self.ui.reset_layout = true;
                self.ui.status_banner =
                    Some("已依目前多螢幕拓撲重新排列所有桌面小工具".to_string());
                live_changed = true;
            }
            HitId::BtnInstallPackage => {
                if let Some(dir) = (self.callbacks.pick_package_folder)() {
                    self.ui.status_banner = Some(format!("已即時安裝/升級套件：{}", dir.display()));
                    self.ui.install_package_dir = Some(dir);
                    live_changed = true;
                }
                // SAFETY: 對話框關閉後取回前景焦點。
                unsafe {
                    let _ = SetForegroundWindow(hwnd);
                }
            }
            HitId::PkgOverviewToggle(idx) | HitId::WidgetEnabledToggle(idx) => {
                if let Some(entry) = self.ui.widgets.get(idx) {
                    let next = !entry.enabled;
                    let enabled_cnt = self.ui.widgets.iter().filter(|w| w.enabled).count();
                    if next || enabled_cnt > 1 {
                        if let Some(m) = self.ui.widgets.get_mut(idx) {
                            m.enabled = next;
                            self.ui.animating = true;
                            live_changed = true;
                        }
                    }
                }
            }
            HitId::WidgetSizeSeg(w_idx, s_idx) => {
                if let Some(entry) = self.ui.widgets.get_mut(w_idx) {
                    if let Some(&sz) = entry.manifest.widget.sizes.get(s_idx) {
                        if entry.selected_size != sz {
                            entry.selected_size = sz;
                            self.ui.animating = true;
                            live_changed = true;
                        }
                    }
                }
            }
            HitId::ConfigBool(w_idx, key) => {
                if let Some(entry) = self.ui.widgets.get_mut(w_idx) {
                    let cur = entry
                        .config_values
                        .get(&key)
                        .is_some_and(|v| v == "true" || v == "1");
                    entry
                        .config_values
                        .insert(key, if cur { "false" } else { "true" }.to_string());
                    self.ui.animating = true;
                    live_changed = true;
                }
            }
            HitId::ConfigChoice(w_idx, key, opt_idx) => {
                if let Some(entry) = self.ui.widgets.get_mut(w_idx) {
                    if let Some(field) = entry.manifest.config.iter().find(|f| f.key == key) {
                        if let Some(opt) = field.options.get(opt_idx) {
                            entry.config_values.insert(key, opt.value.clone());
                            self.ui.animating = true;
                            live_changed = true;
                        }
                    }
                }
            }
            HitId::ConfigNumberDec(w_idx, key) => {
                self.step_number_config(w_idx, &key, false);
                live_changed = true;
            }
            HitId::ConfigNumberInc(w_idx, key) => {
                self.step_number_config(w_idx, &key, true);
                live_changed = true;
            }
            HitId::ConfigTextEdit(w_idx, key) => {
                let title = self
                    .ui
                    .widgets
                    .get(w_idx)
                    .and_then(|e| e.manifest.config.iter().find(|f| f.key == key))
                    .map_or_else(|| "編輯設定".to_string(), |f| f.label.clone());
                if let Some(text) = (self.callbacks.prompt_text)(&title) {
                    if let Some(entry) = self.ui.widgets.get_mut(w_idx) {
                        entry.config_values.insert(key, text.trim().to_string());
                        live_changed = true;
                    }
                }
                // SAFETY: 對話框關閉後取回前景焦點。
                unsafe {
                    let _ = SetForegroundWindow(hwnd);
                }
            }
            HitId::WidgetAction(w_idx, a_idx) => {
                if let Some(entry) = self.ui.widgets.get(w_idx) {
                    if let Some(act) = entry.manifest.actions.get(a_idx).cloned() {
                        let widget_id = entry.manifest.widget.id.clone();
                        let payload = if act.prompt_text {
                            let title = if act.prompt_title.is_empty() {
                                act.label.as_str()
                            } else {
                                act.prompt_title.as_str()
                            };
                            let entered = (self.callbacks.prompt_text)(title);
                            // SAFETY: 對話框關閉後取回前景焦點。
                            unsafe {
                                let _ = SetForegroundWindow(hwnd);
                            }
                            let Some(val) = entered.filter(|s| !s.trim().is_empty()) else {
                                return;
                            };
                            Some(val)
                        } else {
                            None
                        };
                        self.ui.status_banner = Some(format!("已即時執行「{}」", act.label));
                        self.ui.triggered_actions.push(ManagerActionTrigger {
                            widget_id,
                            action_id: act.id,
                            payload,
                        });
                        live_changed = true;
                    }
                }
            }
            HitId::WidgetUninstall(w_idx) => {
                if let Some(entry) = self.ui.widgets.get(w_idx) {
                    if entry.source == PackageSource::UserInstalled {
                        let id = entry.manifest.widget.id.clone();
                        if !self.ui.uninstall_widget_ids.contains(&id) {
                            self.ui.uninstall_widget_ids.push(id.clone());
                        }
                        self.ui.status_banner = Some(format!("已即時移除獨立套件 {id}"));
                        live_changed = true;
                    }
                }
            }
            HitId::TitleDrag => {}
        }
        if live_changed {
            self.emit_live_change();
        }
        self.ui.last_frame = Instant::now();
        self.redraw(hwnd);
    }

    fn step_number_config(&mut self, w_idx: usize, key: &str, is_inc: bool) {
        if let Some(entry) = self.ui.widgets.get_mut(w_idx) {
            if let Some(field) = entry.manifest.config.iter().find(|f| f.key == key) {
                let cur = entry
                    .config_values
                    .get(key)
                    .and_then(|v| v.parse::<i64>().ok())
                    .unwrap_or_else(|| field.default.parse::<i64>().unwrap_or(0));
                let step = field.step.unwrap_or(1).max(1);
                let min_v = field.min.unwrap_or(i64::MIN);
                let max_v = field.max.unwrap_or(i64::MAX);
                let next = if is_inc {
                    cur.saturating_add(step).min(max_v)
                } else {
                    cur.saturating_sub(step).max(min_v)
                };
                entry
                    .config_values
                    .insert(key.to_string(), next.to_string());
            }
        }
    }
}

/// 開啟非常駐 macOS 風格毛玻璃動畫「DeskKit 管理中心」；關閉時立即銷毀釋放全部 GPU 資源。
#[must_use]
pub fn show_manager_center(
    gpu: &SharedGpuDevice,
    wallpaper: Option<&WallpaperBlurCache>,
    input: &ManagerCenterInput,
    callbacks: ManagerHostCallbacks<'_>,
) -> Option<ManagerCenterResult> {
    register_manager_class();

    let mut runtime = Box::new(WindowRuntime {
        gpu,
        wallpaper,
        surface: None,
        ui: ManagerUiState::from_input(input, true, 0),
        dpi_scale: 1.0,
        callbacks,
        dragging: false,
        drag_start_cursor: POINT::default(),
        drag_start_win: RECT::default(),
        tracking_mouse: false,
        timer_running: false,
        accepted: false,
        done: false,
    });

    // SAFETY: 建立非常駐 DComp + Win11 DWM Acrylic 毛玻璃視窗並保證離開函式前 `DestroyWindow`。
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);

        #[allow(clippy::cast_possible_truncation)]
        let init_w = MANAGER_WIDTH_DIP as i32;
        #[allow(clippy::cast_possible_truncation)]
        let init_h = MANAGER_HEIGHT_DIP as i32;
        let x = ((screen_w - init_w) / 2).max(20);
        let y = ((screen_h - init_h) / 2).max(20);

        let rt_ptr: *mut WindowRuntime<'_, '_> = &raw mut *runtime;
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_APPWINDOW,
            MANAGER_CLASS,
            w!("DeskKit 管理中心"),
            WS_POPUP | WS_CLIPCHILDREN,
            x,
            y,
            init_w,
            init_h,
            None,
            None,
            Some(hinst.into()),
            Some(rt_ptr.cast::<c_void>()),
        ) else {
            return None;
        };

        let dpi = GetDpiForWindow(hwnd);
        #[allow(clippy::cast_precision_loss)]
        let dpi_scale = if dpi >= 48 { (dpi as f32) / 96.0 } else { 1.0 };
        runtime.dpi_scale = dpi_scale;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let width_px = (MANAGER_WIDTH_DIP * dpi_scale).round().max(1.0) as u32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let height_px = (MANAGER_HEIGHT_DIP * dpi_scale).round().max(1.0) as u32;
        let w_i32 = i32::try_from(width_px).unwrap_or(init_w);
        let h_i32 = i32::try_from(height_px).unwrap_or(init_h);
        let cx = ((screen_w - w_i32) / 2).max(16);
        let cy = ((screen_h - h_i32) / 2).max(16);
        let _ = SetWindowPos(hwnd, None, cx, cy, w_i32, h_i32, SWP_NOZORDER);

        apply_dwm_chrome(hwnd, !matches!(runtime.ui.theme, ThemeMode::Light));

        if let Ok(surface) = WidgetSurface::attach(gpu, hwnd, width_px, height_px) {
            runtime.surface = Some(surface);
        } else {
            let _ = DestroyWindow(hwnd);
            return None;
        }

        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        runtime.redraw(hwnd);

        let mut msg = MSG::default();
        while !runtime.done && GetMessageW(&raw mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }

        if runtime.timer_running {
            let _ = KillTimer(Some(hwnd), ANIM_TIMER_ID);
            runtime.timer_running = false;
        }
        runtime.surface = None;
        let _ = gpu.commit();
        let _ = DestroyWindow(hwnd);
    }

    runtime.accepted.then(|| runtime.ui.to_result())
}

/// 離屏輸出「DeskKit 管理中心」指定分頁之高 DPI PNG 預覽圖（`tab 0`=外觀、`tab 1`=套件管理、`tab 2+i`=第 `i` 個小工具獨立設定頁）。
///
/// # Errors
/// Direct2D 離屏繪製或 PNG 寫入失敗時回傳 [`RenderError`]。
pub fn render_manager_preview_png(
    gpu: &SharedGpuDevice,
    input: &ManagerCenterInput,
    tab: usize,
    dpi_scale: f32,
    path: &Path,
) -> Result<(), RenderError> {
    let scale = dpi_scale.max(0.5);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let width_px = (MANAGER_WIDTH_DIP * scale).round().max(1.0) as u32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let height_px = (MANAGER_HEIGHT_DIP * scale).round().max(1.0) as u32;
    let dpi = scale * 96.0;

    let mut ui = ManagerUiState::from_input(input, false, tab);

    // SAFETY: 於共用 `d2d_device` 建立離屏目標位圖並回讀寫入 PNG。
    unsafe {
        let ctx = gpu
            .d2d_device
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
            .map_err(|e| classify_dx_error("CreateDeviceContext(manager preview)", &e))?;

        let target_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            ..Default::default()
        };
        let target_bmp = ctx
            .CreateBitmap(
                D2D_SIZE_U {
                    width: width_px,
                    height: height_px,
                },
                None,
                0,
                &raw const target_props,
            )
            .map_err(|e| classify_dx_error("CreateBitmap(manager target)", &e))?;

        ctx.SetTarget(&target_bmp);
        ctx.SetDpi(dpi, dpi);
        ctx.BeginDraw();
        let draw_res = paint_manager_window(&ctx, gpu, &mut ui, false, false);
        let end_res = ctx
            .EndDraw(None, None)
            .map_err(|e| classify_dx_error("EndDraw(manager preview)", &e));
        draw_res?;
        end_res?;

        let staging_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let staging = ctx
            .CreateBitmap(
                D2D_SIZE_U {
                    width: width_px,
                    height: height_px,
                },
                None,
                0,
                &raw const staging_props,
            )
            .map_err(|e| classify_dx_error("CreateBitmap(manager staging)", &e))?;
        staging
            .CopyFromBitmap(None, &target_bmp, None)
            .map_err(|e| classify_dx_error("CopyFromBitmap(manager)", &e))?;

        let mapped = staging
            .Map(D2D1_MAP_OPTIONS_READ)
            .map_err(|e| classify_dx_error("Map(manager staging)", &e))?;
        let row_bytes = (width_px * 4) as usize;
        let pitch = mapped.pitch as usize;
        let mut pixels = vec![0u8; row_bytes * (height_px as usize)];
        let src_slice = std::slice::from_raw_parts(mapped.bits, pitch * (height_px as usize));
        for y in 0..(height_px as usize) {
            let src_row = &src_slice[y * pitch..y * pitch + row_bytes];
            let dst_row = &mut pixels[y * row_bytes..(y + 1) * row_bytes];
            dst_row.copy_from_slice(src_row);
        }
        let _ = staging.Unmap();

        let frame = OffscreenFrame {
            width_px,
            height_px,
            bgra_pixels: pixels,
        };
        frame.save_png(path)
    }
}

fn apply_dwm_chrome(hwnd: HWND, dark: bool) {
    let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
    let backdrop: u32 = DWMSBT_TRANSIENTWINDOW;
    let dark_flag: i32 = i32::from(dark);
    // SAFETY: 呼叫 Windows 11 DWM API 設定圓角、Acrylic 毛玻璃與深淺色框架。
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            u32::try_from(std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>()).unwrap_or(0),
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const backdrop).cast(),
            u32::try_from(std::mem::size_of::<u32>()).unwrap_or(0),
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark_flag).cast(),
            u32::try_from(std::mem::size_of::<i32>()).unwrap_or(0),
        );
    }
}

fn register_manager_class() {
    // SAFETY: 註冊管理中心視窗類別。
    unsafe {
        if let Ok(hinst) = GetModuleHandleW(None) {
            let wc = WNDCLASSEXW {
                cbSize: u32::try_from(std::mem::size_of::<WNDCLASSEXW>()).unwrap_or(0),
                lpfnWndProc: Some(manager_wndproc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: MANAGER_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&raw const wc);
        }
    }
}

#[allow(clippy::cast_possible_truncation)]
fn lparam_to_dip(lparam: LPARAM, dpi_scale: f32) -> (f32, f32) {
    let x = f32::from((lparam.0 & 0xFFFF) as i16);
    let y = f32::from(((lparam.0 >> 16) & 0xFFFF) as i16);
    (x / dpi_scale, y / dpi_scale)
}

fn hit_test(hits: &[HitZone], x: f32, y: f32) -> Option<HitId> {
    hits.iter().rev().find_map(|hz| {
        (x >= hz.rect.left && x <= hz.rect.right && y >= hz.rect.top && y <= hz.rect.bottom)
            .then(|| hz.id.clone())
    })
}

#[allow(clippy::too_many_lines)]
unsafe extern "system" fn manager_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 遵循標準 Win32 `GWLP_USERDATA` 生命週期。
    unsafe {
        if msg == WM_NCCREATE {
            let cs = lparam.0 as *const CREATESTRUCTW;
            if let Some(cs_ref) = cs.as_ref() {
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs_ref.lpCreateParams as isize);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowRuntime<'_, '_>;
        let Some(rt) = ptr.as_mut() else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };

        match msg {
            WM_NCHITTEST => LRESULT(isize::try_from(HTCLIENT).unwrap_or(1)),
            WM_PAINT => {
                rt.redraw(hwnd);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_TIMER if wparam.0 == ANIM_TIMER_ID => {
                rt.ui.step_animations(Instant::now());
                rt.redraw(hwnd);
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                let delta = f32::from(((wparam.0 >> 16) & 0xFFFF) as i16);
                let step = -(delta / 120.0) * 32.0;
                let mut pt = POINT::default();
                let mut wr = RECT::default();
                let in_sidebar = if GetCursorPos(&raw mut pt).is_ok()
                    && GetWindowRect(hwnd, &raw mut wr).is_ok()
                {
                    #[allow(clippy::cast_precision_loss)]
                    let rel_x = ((pt.x - wr.left) as f32) / rt.dpi_scale;
                    rel_x < SIDEBAR_WIDTH_DIP
                } else {
                    false
                };
                if in_sidebar {
                    #[allow(clippy::cast_precision_loss)]
                    let max_sb = ((rt.ui.widgets.len() as f32) * 34.0 - 260.0).max(0.0);
                    let next = (rt.ui.sidebar_scroll.target + step).clamp(0.0, max_sb);
                    rt.ui.sidebar_scroll.set(next);
                } else {
                    let next = (rt.ui.content_scroll.target + step).clamp(0.0, 320.0);
                    rt.ui.content_scroll.set(next);
                }
                rt.ui.animating = true;
                rt.ui.last_frame = Instant::now();
                rt.redraw(hwnd);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if !rt.tracking_mouse {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: u32::try_from(std::mem::size_of::<TRACKMOUSEEVENT>()).unwrap_or(0),
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&raw mut tme);
                    rt.tracking_mouse = true;
                }
                if rt.dragging {
                    let mut pt = POINT::default();
                    if GetCursorPos(&raw mut pt).is_ok() {
                        let nx = rt.drag_start_win.left + (pt.x - rt.drag_start_cursor.x);
                        let ny = rt.drag_start_win.top + (pt.y - rt.drag_start_cursor.y);
                        let _ = SetWindowPos(hwnd, None, nx, ny, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
                    }
                    return LRESULT(0);
                }
                let (dx, dy) = lparam_to_dip(lparam, rt.dpi_scale);
                let new_hover = hit_test(&rt.ui.hits, dx, dy);
                if new_hover != rt.ui.hovered {
                    rt.ui.hovered = new_hover;
                    rt.redraw(hwnd);
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                rt.tracking_mouse = false;
                if rt.ui.hovered.is_some() {
                    rt.ui.hovered = None;
                    rt.redraw(hwnd);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (dx, dy) = lparam_to_dip(lparam, rt.dpi_scale);
                if let Some(hit) = hit_test(&rt.ui.hits, dx, dy) {
                    if hit == HitId::TitleDrag {
                        let mut cur = POINT::default();
                        let mut wr = RECT::default();
                        if GetCursorPos(&raw mut cur).is_ok()
                            && GetWindowRect(hwnd, &raw mut wr).is_ok()
                        {
                            rt.dragging = true;
                            rt.drag_start_cursor = cur;
                            rt.drag_start_win = wr;
                            let _ = SetCapture(hwnd);
                        }
                    } else {
                        rt.handle_click(hwnd, hit);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if rt.dragging {
                    rt.dragging = false;
                    let _ = ReleaseCapture();
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let vk = u16::try_from(wparam.0).unwrap_or(0);
                if vk == VK_ESCAPE.0 {
                    rt.accepted = false;
                    rt.done = true;
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    return LRESULT(0);
                }
                if vk == VK_RETURN.0 {
                    rt.accepted = true;
                    rt.done = true;
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CLOSE => {
                rt.done = true;
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ManagerColors {
    window_bg: ColorRgba,
    sidebar_bg: ColorRgba,
    card_bg: ColorRgba,
    card_border: ColorRgba,
    hairline: ColorRgba,
    text_primary: ColorRgba,
    text_secondary: ColorRgba,
    text_muted: ColorRgba,
    pill_selected: ColorRgba,
    pill_hover: ColorRgba,
    seg_track: ColorRgba,
    seg_thumb: ColorRgba,
    toggle_off: ColorRgba,
    toggle_on: ColorRgba,
    accent: ColorRgba,
    accent_hover: ColorRgba,
    danger_bg: ColorRgba,
    danger_text: ColorRgba,
    rim_top: ColorRgba,
    rim_bottom: ColorRgba,
}

impl ManagerColors {
    fn for_theme(theme: ThemeMode, live_dwm_acrylic: bool) -> Self {
        let is_light = matches!(theme, ThemeMode::Light);
        if is_light {
            let win_alpha = if live_dwm_acrylic { 0.80 } else { 0.97 };
            let sb_alpha = if live_dwm_acrylic { 0.68 } else { 0.94 };
            Self {
                window_bg: ColorRgba::new(0.955, 0.96, 0.975, win_alpha),
                sidebar_bg: ColorRgba::new(0.92, 0.93, 0.955, sb_alpha),
                card_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.78),
                card_border: ColorRgba::new(0.08, 0.10, 0.15, 0.09),
                hairline: ColorRgba::new(0.08, 0.10, 0.15, 0.09),
                text_primary: ColorRgba::new(0.11, 0.11, 0.12, 0.96),
                text_secondary: ColorRgba::new(0.38, 0.39, 0.43, 0.92),
                text_muted: ColorRgba::new(0.50, 0.51, 0.56, 0.85),
                pill_selected: ColorRgba::new(0.0, 0.48, 1.0, 0.14),
                pill_hover: ColorRgba::new(0.06, 0.08, 0.12, 0.06),
                seg_track: ColorRgba::new(0.08, 0.10, 0.15, 0.08),
                seg_thumb: ColorRgba::new(1.0, 1.0, 1.0, 0.96),
                toggle_off: ColorRgba::new(0.10, 0.12, 0.16, 0.20),
                toggle_on: ColorRgba::new(0.20, 0.78, 0.35, 1.0),
                accent: ColorRgba::new(0.0, 0.48, 1.0, 1.0),
                accent_hover: ColorRgba::new(0.0, 0.42, 0.92, 1.0),
                danger_bg: ColorRgba::new(1.0, 0.23, 0.19, 0.14),
                danger_text: ColorRgba::new(0.90, 0.15, 0.12, 0.98),
                rim_top: ColorRgba::new(1.0, 1.0, 1.0, 0.85),
                rim_bottom: ColorRgba::new(0.60, 0.64, 0.72, 0.35),
            }
        } else {
            let win_alpha = if live_dwm_acrylic { 0.76 } else { 0.97 };
            let sb_alpha = if live_dwm_acrylic { 0.58 } else { 0.93 };
            Self {
                window_bg: ColorRgba::new(0.11, 0.115, 0.135, win_alpha),
                sidebar_bg: ColorRgba::new(0.085, 0.09, 0.11, sb_alpha),
                card_bg: ColorRgba::new(1.0, 1.0, 1.0, 0.055),
                card_border: ColorRgba::new(1.0, 1.0, 1.0, 0.095),
                hairline: ColorRgba::new(1.0, 1.0, 1.0, 0.085),
                text_primary: ColorRgba::new(0.96, 0.965, 0.98, 0.98),
                text_secondary: ColorRgba::new(0.70, 0.71, 0.76, 0.90),
                text_muted: ColorRgba::new(0.54, 0.56, 0.62, 0.84),
                pill_selected: ColorRgba::new(0.16, 0.59, 1.0, 0.22),
                pill_hover: ColorRgba::new(1.0, 1.0, 1.0, 0.075),
                seg_track: ColorRgba::new(1.0, 1.0, 1.0, 0.085),
                seg_thumb: ColorRgba::new(1.0, 1.0, 1.0, 0.18),
                toggle_off: ColorRgba::new(1.0, 1.0, 1.0, 0.18),
                toggle_on: ColorRgba::new(0.19, 0.82, 0.35, 1.0),
                accent: ColorRgba::new(0.04, 0.52, 1.0, 1.0),
                accent_hover: ColorRgba::new(0.14, 0.58, 1.0, 1.0),
                danger_bg: ColorRgba::new(1.0, 0.27, 0.23, 0.18),
                danger_text: ColorRgba::new(1.0, 0.42, 0.38, 0.98),
                rim_top: ColorRgba::new(1.0, 1.0, 1.0, 0.22),
                rim_bottom: ColorRgba::new(1.0, 1.0, 1.0, 0.07),
            }
        }
    }
}

/// 繪製整個 macOS Sonoma/Sequoia 風格管理中心介面（同時服務實機 `DComp` 與離屏 PNG 預覽）。
#[allow(clippy::too_many_lines)]
unsafe fn paint_manager_window(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    ui: &mut ManagerUiState,
    _has_wallpaper: bool,
    live_dwm_acrylic: bool,
) -> Result<(), RenderError> {
    let dwrite = &gpu.dwrite_factory;
    let round_stroke: Option<ID2D1StrokeStyle> = {
        let props = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            dashCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            ..Default::default()
        };
        // SAFETY: `d2d_factory` 有效，建立圓頭筆畫供側邊欄 SF Symbols 向量圖示繪製。
        unsafe { ID2D1Factory::CreateStrokeStyle(&gpu.d2d_factory, &raw const props, None).ok() }
    };
    ui.hits.clear();
    let colors = &ManagerColors::for_theme(ui.theme, live_dwm_acrylic);
    let w = MANAGER_WIDTH_DIP;
    let h = MANAGER_HEIGHT_DIP;
    let slide_y = (1.0 - ui.entrance.current) * 10.0;

    // SAFETY: 呼叫端保證位於有效的 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        ctx.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));

        // 1. 視窗基底與毛玻璃側邊欄
        let outer_rect = D2D_RECT_F {
            left: 0.5,
            top: 0.5 + slide_y,
            right: w - 0.5,
            bottom: h - 0.5,
        };
        let outer_rr = D2D1_ROUNDED_RECT {
            rect: outer_rect,
            radiusX: 16.0,
            radiusY: 16.0,
        };
        let win_brush = solid(ctx, scale_alpha(colors.window_bg, ui.entrance.current))?;
        ctx.FillRoundedRectangle(&raw const outer_rr, &win_brush);

        let sb_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 0.5,
                top: 0.5 + slide_y,
                right: SIDEBAR_WIDTH_DIP,
                bottom: h - 0.5,
            },
            radiusX: 16.0,
            radiusY: 16.0,
        };
        let sb_brush = solid(ctx, scale_alpha(colors.sidebar_bg, ui.entrance.current))?;
        ctx.FillRoundedRectangle(&raw const sb_rr, &sb_brush);
        let sb_patch = D2D_RECT_F {
            left: SIDEBAR_WIDTH_DIP - 18.0,
            top: 0.5 + slide_y,
            right: SIDEBAR_WIDTH_DIP,
            bottom: h - 0.5,
        };
        ctx.FillRectangle(&raw const sb_patch, &sb_brush);

        // 頂部柔和鏡面高光
        let sheen_stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: to_d2d(ColorRgba::new(1.0, 1.0, 1.0, 0.06 * ui.entrance.current)),
            },
            D2D1_GRADIENT_STOP {
                position: 0.35,
                color: to_d2d(ColorRgba::new(1.0, 1.0, 1.0, 0.0)),
            },
        ];
        if let Ok(sc) = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            &sheen_stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        ) {
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 { X: 0.0, Y: slide_y },
                endPoint: Vector2 { X: 0.0, Y: h * 0.4 },
            };
            if let Ok(gb) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc) {
                ctx.FillRoundedRectangle(&raw const outer_rr, &gb);
            }
        }

        let hairline_brush = solid(ctx, colors.hairline)?;
        ctx.DrawLine(
            Vector2 {
                X: SIDEBAR_WIDTH_DIP,
                Y: 1.0 + slide_y,
            },
            Vector2 {
                X: SIDEBAR_WIDTH_DIP,
                Y: h - 1.0,
            },
            &hairline_brush,
            1.0,
            None,
        );

        ui.hits.push(HitZone {
            id: HitId::TitleDrag,
            rect: D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: w,
                bottom: 50.0,
            },
        });

        // 2. macOS 紅黃綠視窗燈號與品牌標頭
        let tl_y = 22.0 + slide_y;
        let close_hovered = ui.hovered == Some(HitId::CloseTrafficLight);
        for (idx, (dx, col)) in [
            (22.0_f32, ColorRgba::new(1.0, 0.37, 0.34, 0.98)),
            (42.0_f32, ColorRgba::new(0.99, 0.74, 0.18, 0.60)),
            (62.0_f32, ColorRgba::new(0.16, 0.78, 0.25, 0.60)),
        ]
        .into_iter()
        .enumerate()
        {
            let b = solid(ctx, col)?;
            let el = D2D1_ELLIPSE {
                point: Vector2 { X: dx, Y: tl_y },
                radiusX: 6.0,
                radiusY: 6.0,
            };
            ctx.FillEllipse(&raw const el, &b);
            if idx == 0 && close_hovered {
                let xb = solid(ctx, ColorRgba::new(0.28, 0.02, 0.02, 0.92))?;
                ctx.DrawLine(
                    Vector2 {
                        X: dx - 2.6,
                        Y: tl_y - 2.6,
                    },
                    Vector2 {
                        X: dx + 2.6,
                        Y: tl_y + 2.6,
                    },
                    &xb,
                    1.3,
                    None,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: dx + 2.6,
                        Y: tl_y - 2.6,
                    },
                    Vector2 {
                        X: dx - 2.6,
                        Y: tl_y + 2.6,
                    },
                    &xb,
                    1.3,
                    None,
                );
            }
        }
        ui.hits.push(HitZone {
            id: HitId::CloseTrafficLight,
            rect: D2D_RECT_F {
                left: 12.0,
                top: tl_y - 10.0,
                right: 32.0,
                bottom: tl_y + 10.0,
            },
        });

        // Apple 極簡美學專屬品牌 Squircle 圖示（藍紫漸層＋三格桌面小工具幾何）
        draw_deskkit_brand_icon(
            ctx,
            D2D_RECT_F {
                left: 18.0,
                top: 44.0 + slide_y,
                right: 48.0,
                bottom: 74.0 + slide_y,
            },
        )?;
        draw_ui_text(
            ctx,
            dwrite,
            "DeskKit",
            16.5,
            600,
            D2D_RECT_F {
                left: 56.0,
                top: 42.0 + slide_y,
                right: SIDEBAR_WIDTH_DIP - 12.0,
                bottom: 64.0 + slide_y,
            },
            colors.text_primary,
            0,
        )?;
        draw_ui_text(
            ctx,
            dwrite,
            "即時同步 · 獨立套件框架",
            10.0,
            500,
            D2D_RECT_F {
                left: 56.0,
                top: 62.0 + slide_y,
                right: SIDEBAR_WIDTH_DIP - 12.0,
                bottom: 78.0 + slide_y,
            },
            colors.text_muted,
            0,
        )?;

        // 3. 左側導覽列（系統固定區選中膠囊 + 捲動區 1:1 鎖定選中膠囊，徹底消除捲動慢半拍）
        let list_top = 200.0 + slide_y;
        let list_bottom = h - 42.0;
        if ui.active_tab < 2 {
            let pill_y = ui.sidebar_sys_pill_y.current + slide_y;
            draw_sidebar_selection_pill(
                ctx,
                D2D_RECT_F {
                    left: 12.0,
                    top: pill_y,
                    right: SIDEBAR_WIDTH_DIP - 12.0,
                    bottom: pill_y + 34.0,
                },
                9.0,
                colors,
            )?;
        }

        let sys_items = [
            ("外觀與螢幕", ColorRgba::new(0.16, 0.59, 1.0, 1.0)),
            ("套件與診斷", ColorRgba::new(0.75, 0.35, 0.95, 1.0)),
        ];
        for (idx, (label, badge_col)) in sys_items.into_iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let y = 88.0 + (idx as f32) * 38.0 + slide_y;
            let row_rect = D2D_RECT_F {
                left: 12.0,
                top: y,
                right: SIDEBAR_WIDTH_DIP - 12.0,
                bottom: y + 34.0,
            };
            if ui.active_tab != idx && ui.hovered == Some(HitId::NavTab(idx)) {
                let hb = solid(ctx, colors.pill_hover)?;
                let rr = D2D1_ROUNDED_RECT {
                    rect: row_rect,
                    radiusX: 9.0,
                    radiusY: 9.0,
                };
                ctx.FillRoundedRectangle(&raw const rr, &hb);
            }

            let icon_rect = D2D_RECT_F {
                left: 21.0,
                top: y + 6.0,
                right: 43.0,
                bottom: y + 28.0,
            };
            draw_squircle_badge(ctx, icon_rect, 6.0, badge_col)?;
            draw_sidebar_glyph(ctx, idx, 32.0, y + 17.0)?;

            draw_ui_text(
                ctx,
                dwrite,
                label,
                12.5,
                if ui.active_tab == idx { 600 } else { 500 },
                D2D_RECT_F {
                    left: 52.0,
                    top: y,
                    right: SIDEBAR_WIDTH_DIP - 16.0,
                    bottom: y + 34.0,
                },
                if ui.active_tab == idx {
                    colors.text_primary
                } else {
                    colors.text_secondary
                },
                0,
            )?;
            ui.hits.push(HitZone {
                id: HitId::NavTab(idx),
                rect: row_rect,
            });
        }

        // 分隔線 + 「小工具獨立設定」標題
        let sec_y = 172.0 + slide_y;
        ctx.DrawLine(
            Vector2 { X: 16.0, Y: sec_y },
            Vector2 {
                X: SIDEBAR_WIDTH_DIP - 16.0,
                Y: sec_y,
            },
            &hairline_brush,
            0.75,
            None,
        );
        let sec_title = format!("小工具獨立設定（{}）", ui.widgets.len());
        draw_ui_text(
            ctx,
            dwrite,
            &sec_title,
            10.5,
            600,
            D2D_RECT_F {
                left: 18.0,
                top: sec_y + 6.0,
                right: SIDEBAR_WIDTH_DIP - 14.0,
                bottom: sec_y + 24.0,
            },
            colors.text_muted,
            0,
        )?;

        // 動態渲染每個已安裝套件的獨立設定分頁入口（選中反藍直接共用同一捲動偏移，1:1 零延遲跟隨）
        ctx.PushAxisAlignedClip(
            &D2D_RECT_F {
                left: 0.0,
                top: list_top,
                right: SIDEBAR_WIDTH_DIP,
                bottom: list_bottom,
            },
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );
        if ui.active_tab >= 2 {
            let w_pill_y = list_top + ui.sidebar_widget_pill_y.current - ui.sidebar_scroll.current;
            if w_pill_y + 31.0 >= list_top && w_pill_y <= list_bottom {
                draw_sidebar_selection_pill(
                    ctx,
                    D2D_RECT_F {
                        left: 12.0,
                        top: w_pill_y,
                        right: SIDEBAR_WIDTH_DIP - 12.0,
                        bottom: w_pill_y + 31.0,
                    },
                    8.5,
                    colors,
                )?;
            }
        }
        for (i, entry) in ui.widgets.iter().enumerate() {
            let tab_idx = 2 + i;
            #[allow(clippy::cast_precision_loss)]
            let y = list_top + (i as f32) * 34.0 - ui.sidebar_scroll.current;
            if y + 32.0 < list_top || y > list_bottom {
                continue;
            }
            let row_rect = D2D_RECT_F {
                left: 12.0,
                top: y,
                right: SIDEBAR_WIDTH_DIP - 12.0,
                bottom: y + 31.0,
            };
            if ui.active_tab != tab_idx && ui.hovered == Some(HitId::NavTab(tab_idx)) {
                let hb = solid(ctx, colors.pill_hover)?;
                let rr = D2D1_ROUNDED_RECT {
                    rect: row_rect,
                    radiusX: 8.5,
                    radiusY: 8.5,
                };
                ctx.FillRoundedRectangle(&raw const rr, &hb);
            }

            // macOS 系統設定風格 20×20 彩色圓角方塊圖示 + SF Symbols 向量符號
            let sq_rect = D2D_RECT_F {
                left: 20.0,
                top: y + 5.5,
                right: 40.0,
                bottom: y + 25.5,
            };
            let accent_col = entry.manifest.accent_rgba();
            draw_squircle_badge(ctx, sq_rect, 5.5, accent_col)?;
            let icon_name = widget_sidebar_icon(&entry.manifest.widget.id);
            let _ = draw_vector_icon(
                ctx,
                gpu,
                round_stroke.as_ref(),
                icon_name,
                D2D_RECT_F {
                    left: sq_rect.left + 3.5,
                    top: sq_rect.top + 3.5,
                    right: sq_rect.right - 3.5,
                    bottom: sq_rect.bottom - 3.5,
                },
                ColorRgba::new(1.0, 1.0, 1.0, 0.96),
            );

            draw_ui_text(
                ctx,
                dwrite,
                &entry.manifest.widget.name,
                12.0,
                if ui.active_tab == tab_idx { 600 } else { 500 },
                D2D_RECT_F {
                    left: 48.0,
                    top: y,
                    right: SIDEBAR_WIDTH_DIP - 28.0,
                    bottom: y + 31.0,
                },
                if ui.active_tab == tab_idx {
                    colors.text_primary
                } else {
                    colors.text_secondary
                },
                0,
            )?;

            // 右側細緻狀態點標示已啟用狀態
            let status_col = if entry.enabled {
                colors.toggle_on
            } else {
                colors.toggle_off
            };
            let st_b = solid(ctx, status_col)?;
            let st_dot = D2D1_ELLIPSE {
                point: Vector2 {
                    X: SIDEBAR_WIDTH_DIP - 21.0,
                    Y: y + 15.5,
                },
                radiusX: 2.8,
                radiusY: 2.8,
            };
            ctx.FillEllipse(&raw const st_dot, &st_b);

            ui.hits.push(HitZone {
                id: HitId::NavTab(tab_idx),
                rect: row_rect,
            });
        }
        ctx.PopAxisAlignedClip();

        let active_count = ui.widgets.iter().filter(|w| w.enabled).count();
        let footer_note = format!("啟用 {active_count} / {} 個獨立套件", ui.widgets.len());
        draw_ui_text(
            ctx,
            dwrite,
            &footer_note,
            10.5,
            500,
            D2D_RECT_F {
                left: 18.0,
                top: h - 36.0,
                right: SIDEBAR_WIDTH_DIP - 14.0,
                bottom: h - 14.0,
            },
            colors.text_muted,
            0,
        )?;

        // 4. 右側主內容分頁（macOS 彈簧微升 + 淡入轉場與慣性平滑捲動）
        let content_x = SIDEBAR_WIDTH_DIP + 24.0;
        let content_right = w - 24.0;
        let content_top = 20.0 + slide_y + ui.content_slide_y.current - ui.content_scroll.current;
        let footer_y = h - FOOTER_HEIGHT_DIP;

        let tab_alpha = ui.content_alpha.current.clamp(0.0, 1.0);
        let pushed_tab_layer = if tab_alpha < 0.999 {
            let layer_params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: D2D_RECT_F {
                    left: SIDEBAR_WIDTH_DIP,
                    top: 0.0,
                    right: w,
                    bottom: footer_y,
                },
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: tab_alpha,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            ctx.PushLayer(&raw const layer_params, None);
            let mut owned = layer_params;
            std::mem::ManuallyDrop::drop(&mut owned.geometricMask);
            std::mem::ManuallyDrop::drop(&mut owned.opacityBrush);
            true
        } else {
            false
        };

        ctx.PushAxisAlignedClip(
            &D2D_RECT_F {
                left: SIDEBAR_WIDTH_DIP + 1.0,
                top: 1.0 + slide_y,
                right: w - 1.0,
                bottom: footer_y - 1.0,
            },
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );

        let tab_res = match ui.active_tab {
            0 => paint_tab_appearance(
                ctx,
                dwrite,
                ui,
                colors,
                content_x,
                content_right,
                content_top,
            ),
            1 => paint_tab_packages_and_health(
                ctx,
                dwrite,
                ui,
                colors,
                content_x,
                content_right,
                content_top,
            ),
            tab => paint_tab_widget_detail(
                ctx,
                dwrite,
                ui,
                tab - 2,
                colors,
                content_x,
                content_right,
                content_top,
            ),
        };
        ctx.PopAxisAlignedClip();
        if pushed_tab_layer {
            ctx.PopLayer();
        }
        tab_res?;

        // 5. 底部毛玻璃動作列
        ctx.DrawLine(
            Vector2 {
                X: SIDEBAR_WIDTH_DIP,
                Y: footer_y,
            },
            Vector2 {
                X: w - 1.0,
                Y: footer_y,
            },
            &hairline_brush,
            1.0,
            None,
        );

        let live_dot = D2D1_ELLIPSE {
            point: Vector2 {
                X: content_x + 4.0,
                Y: footer_y + FOOTER_HEIGHT_DIP * 0.5,
            },
            radiusX: 3.5,
            radiusY: 3.5,
        };
        let live_dot_b = solid(ctx, colors.toggle_on)?;
        ctx.FillEllipse(&raw const live_dot, &live_dot_b);

        let hint = ui
            .status_banner
            .as_deref()
            .unwrap_or("即時套用中 · 修改將立即同步至桌面並自動存檔");
        draw_ui_text(
            ctx,
            dwrite,
            hint,
            11.0,
            500,
            D2D_RECT_F {
                left: content_x + 14.0,
                top: footer_y,
                right: content_right - 108.0,
                bottom: h,
            },
            colors.text_muted,
            0,
        )?;

        let done_rect = D2D_RECT_F {
            left: content_right - 92.0,
            top: footer_y + 13.0,
            right: content_right,
            bottom: footer_y + 45.0,
        };
        draw_mac_button(
            ctx,
            dwrite,
            done_rect,
            "完成",
            true,
            ui.hovered == Some(HitId::BtnApply),
            colors,
        )?;
        ui.hits.push(HitZone {
            id: HitId::BtnApply,
            rect: done_rect,
        });

        // 6. 外圍 1px 漸層高光邊框
        let rim_stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: to_d2d(colors.rim_top),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: to_d2d(colors.rim_bottom),
            },
        ];
        if let Ok(sc) = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            &rim_stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        ) {
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 { X: 0.0, Y: slide_y },
                endPoint: Vector2 { X: 0.0, Y: h },
            };
            if let Ok(rb) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc) {
                ctx.DrawRoundedRectangle(&raw const outer_rr, &rb, 1.0, None);
            }
        }
        Ok(())
    }
}

/// 分頁 0：全域外觀、多螢幕拓撲與桌面鎖定行為。
#[allow(clippy::too_many_lines)]
unsafe fn paint_tab_appearance(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    ui: &mut ManagerUiState,
    colors: &ManagerColors,
    x0: f32,
    x1: f32,
    top: f32,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_page_header(
            ctx,
            dwrite,
            "外觀與螢幕",
            "調整全域毛玻璃主題、多螢幕自動適配與桌面鎖定行為（各小工具設定請由左側單獨選取）",
            x0,
            x1,
            top,
            colors,
        )?;

        let card1 = D2D_RECT_F {
            left: x0,
            top: top + 58.0,
            right: x1,
            bottom: top + 148.0,
        };
        draw_group_card(ctx, card1, colors)?;
        draw_ui_text(
            ctx,
            dwrite,
            "毛玻璃主題外觀",
            13.0,
            600,
            D2D_RECT_F {
                left: x0 + 16.0,
                top: card1.top + 12.0,
                right: x1 - 16.0,
                bottom: card1.top + 32.0,
            },
            colors.text_primary,
            0,
        )?;
        let seg_rect = D2D_RECT_F {
            left: x0 + 16.0,
            top: card1.top + 42.0,
            right: x1 - 16.0,
            bottom: card1.top + 76.0,
        };
        draw_segmented_control(
            ctx,
            dwrite,
            seg_rect,
            &["深色毛玻璃", "淺色霧面", "桌布著色 Tinted"],
            ui.theme_seg_x.current,
            theme_to_seg_index(ui.theme),
            colors,
        )?;
        let seg_w = (seg_rect.right - seg_rect.left) / 3.0;
        for i in 0..3 {
            #[allow(clippy::cast_precision_loss)]
            let sx = seg_rect.left + (i as f32) * seg_w;
            ui.hits.push(HitZone {
                id: HitId::ThemeSeg(i),
                rect: D2D_RECT_F {
                    left: sx,
                    top: seg_rect.top,
                    right: sx + seg_w,
                    bottom: seg_rect.bottom,
                },
            });
        }

        let card2 = D2D_RECT_F {
            left: x0,
            top: top + 164.0,
            right: x1,
            bottom: top + 260.0,
        };
        draw_group_card(ctx, card2, colors)?;
        draw_ui_text(
            ctx,
            dwrite,
            "多螢幕與 Per-Monitor DPI 拓撲",
            13.0,
            600,
            D2D_RECT_F {
                left: x0 + 16.0,
                top: card2.top + 14.0,
                right: x1 - 16.0,
                bottom: card2.top + 34.0,
            },
            colors.text_primary,
            0,
        )?;
        draw_ui_text(
            ctx,
            dwrite,
            &ui.topology_summary,
            11.5,
            400,
            D2D_RECT_F {
                left: x0 + 16.0,
                top: card2.top + 38.0,
                right: x1 - 16.0,
                bottom: card2.top + 58.0,
            },
            colors.text_secondary,
            0,
        )?;
        let relayout_rect = D2D_RECT_F {
            left: x0 + 16.0,
            top: card2.top + 62.0,
            right: x0 + 190.0,
            bottom: card2.top + 88.0,
        };
        draw_mac_button(
            ctx,
            dwrite,
            relayout_rect,
            if ui.reset_layout {
                "✓ 套用時將重新排列"
            } else {
                "依多螢幕重新排列"
            },
            ui.reset_layout,
            ui.hovered == Some(HitId::BtnResetLayout),
            colors,
        )?;
        ui.hits.push(HitZone {
            id: HitId::BtnResetLayout,
            rect: relayout_rect,
        });

        let card3 = D2D_RECT_F {
            left: x0,
            top: top + 276.0,
            right: x1,
            bottom: top + 378.0,
        };
        draw_group_card(ctx, card3, colors)?;
        draw_toggle_row(
            ctx,
            dwrite,
            card3.left,
            card3.right,
            card3.top,
            51.0,
            "鎖定桌面小工具位置",
            "開啟後禁止拖移卡片，避免工作時誤觸移動",
            ui.toggle_locked_anim.current,
            colors,
            true,
        )?;
        ui.hits.push(HitZone {
            id: HitId::ToggleLocked,
            rect: D2D_RECT_F {
                left: card3.left,
                top: card3.top,
                right: card3.right,
                bottom: card3.top + 51.0,
            },
        });
        draw_toggle_row(
            ctx,
            dwrite,
            card3.left,
            card3.right,
            card3.top + 51.0,
            51.0,
            "暫時隱藏所有桌面小工具",
            "也可隨時按全域快捷鍵 Ctrl+Alt+H 切換顯示",
            ui.toggle_hidden_anim.current,
            colors,
            false,
        )?;
        ui.hits.push(HitZone {
            id: HitId::ToggleHidden,
            rect: D2D_RECT_F {
                left: card3.left,
                top: card3.top + 51.0,
                right: card3.right,
                bottom: card3.top + 102.0,
            },
        });
        Ok(())
    }
}

/// 分頁 1：獨立套件安裝/升級管理與引擎診斷。
#[allow(clippy::too_many_lines)]
unsafe fn paint_tab_packages_and_health(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    ui: &mut ManagerUiState,
    colors: &ManagerColors,
    x0: f32,
    x1: f32,
    top: f32,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_page_header(
            ctx,
            dwrite,
            "套件管理與系統診斷",
            "主程式僅提供 API 與沙盒執行框架；各小工具皆為獨立可安裝/升級之 WASM AOT 套件",
            x0,
            x1,
            top,
            colors,
        )?;

        // 卡片 1：安裝/升級外部套件 + 系統診斷
        let c1 = D2D_RECT_F {
            left: x0,
            top: top + 54.0,
            right: x1,
            bottom: top + 150.0,
        };
        draw_group_card(ctx, c1, colors)?;
        draw_ui_text(
            ctx,
            dwrite,
            "獨立安裝 / 升級小工具套件（免重編主程式）",
            13.0,
            600,
            D2D_RECT_F {
                left: x0 + 16.0,
                top: c1.top + 10.0,
                right: x1 - 210.0,
                bottom: c1.top + 30.0,
            },
            colors.text_primary,
            0,
        )?;
        let inst_btn = D2D_RECT_F {
            left: x1 - 196.0,
            top: c1.top + 8.0,
            right: x1 - 14.0,
            bottom: c1.top + 36.0,
        };
        draw_mac_button(
            ctx,
            dwrite,
            inst_btn,
            "+ 安裝 / 升級套件...",
            true,
            ui.hovered == Some(HitId::BtnInstallPackage),
            colors,
        )?;
        ui.hits.push(HitZone {
            id: HitId::BtnInstallPackage,
            rect: inst_btn,
        });

        draw_ui_text(
            ctx,
            dwrite,
            &ui.health_summary,
            11.5,
            500,
            D2D_RECT_F {
                left: x0 + 16.0,
                top: c1.top + 44.0,
                right: x1 - 16.0,
                bottom: c1.top + 64.0,
            },
            colors.text_secondary,
            0,
        )?;
        draw_ui_text(
            ctx,
            dwrite,
            &ui.wireless_summary,
            11.5,
            500,
            D2D_RECT_F {
                left: x0 + 16.0,
                top: c1.top + 68.0,
                right: x1 - 16.0,
                bottom: c1.top + 88.0,
            },
            colors.text_secondary,
            0,
        )?;

        // 卡片 2：已安裝獨立套件總覽
        let list_top = c1.bottom + 12.0;
        let row_h = 40.0;
        #[allow(clippy::cast_precision_loss)]
        let c2_h = (ui.widgets.len().max(1) as f32) * row_h;
        let c2 = D2D_RECT_F {
            left: x0,
            top: list_top,
            right: x1,
            bottom: list_top + c2_h,
        };
        draw_group_card(ctx, c2, colors)?;

        for (i, entry) in ui.widgets.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let ry = list_top + (i as f32) * row_h;
            let dot_b = solid(ctx, entry.manifest.accent_rgba())?;
            let dot = D2D1_ELLIPSE {
                point: Vector2 {
                    X: x0 + 20.0,
                    Y: ry + row_h * 0.5,
                },
                radiusX: 4.5,
                radiusY: 4.5,
            };
            ctx.FillEllipse(&raw const dot, &dot_b);

            let title = format!(
                "{}  v{}",
                entry.manifest.widget.name, entry.manifest.widget.version
            );
            let sub = format!(
                "{} · {} · {} 項獨立設定",
                entry.manifest.widget.id,
                entry.source.label_zh(),
                entry.manifest.config.len()
            );
            draw_ui_text(
                ctx,
                dwrite,
                &title,
                12.5,
                600,
                D2D_RECT_F {
                    left: x0 + 34.0,
                    top: ry + 5.0,
                    right: x1 - 74.0,
                    bottom: ry + 23.0,
                },
                colors.text_primary,
                0,
            )?;
            draw_ui_text(
                ctx,
                dwrite,
                &sub,
                10.5,
                400,
                D2D_RECT_F {
                    left: x0 + 34.0,
                    top: ry + 23.0,
                    right: x1 - 74.0,
                    bottom: ry + 39.0,
                },
                colors.text_muted,
                0,
            )?;

            let anim = ui.spring_value(&format!("w_en:{i}"), if entry.enabled { 1.0 } else { 0.0 });
            draw_mac_toggle(ctx, x1 - 56.0, ry + (row_h - 22.0) * 0.5, anim, colors)?;

            if i + 1 < ui.widgets.len() {
                let hb = solid(ctx, colors.hairline)?;
                ctx.DrawLine(
                    Vector2 {
                        X: x0 + 34.0,
                        Y: ry + row_h,
                    },
                    Vector2 {
                        X: x1 - 14.0,
                        Y: ry + row_h,
                    },
                    &hb,
                    0.75,
                    None,
                );
            }
            ui.hits.push(HitZone {
                id: HitId::PkgOverviewToggle(i),
                rect: D2D_RECT_F {
                    left: x0,
                    top: ry,
                    right: x1,
                    bottom: ry + row_h,
                },
            });
        }
        Ok(())
    }
}

/// 分頁 2+i：單一小工具套件專屬獨立設定頁（100% 由其 `manifest.toml` 自動生成）。
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
unsafe fn paint_tab_widget_detail(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    ui: &mut ManagerUiState,
    w_idx: usize,
    colors: &ManagerColors,
    x0: f32,
    x1: f32,
    top: f32,
) -> Result<(), RenderError> {
    let Some(entry) = ui.widgets.get(w_idx).cloned() else {
        return Ok(());
    };
    let manifest = &entry.manifest;

    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        // 標頭：套件名稱、版本徽章、說明與總啟用開關
        let title_with_ver = format!("{}   v{}", manifest.widget.name, manifest.widget.version);
        let desc = if manifest.widget.description.is_empty() {
            format!("{} · {}", manifest.widget.id, entry.source.label_zh())
        } else {
            manifest.widget.description.clone()
        };
        draw_page_header(
            ctx,
            dwrite,
            &title_with_ver,
            &desc,
            x0,
            x1 - 68.0,
            top,
            colors,
        )?;

        let en_anim = ui.spring_value(
            &format!("w_en:{w_idx}"),
            if entry.enabled { 1.0 } else { 0.0 },
        );
        draw_mac_toggle(ctx, x1 - 46.0, top + 8.0, en_anim, colors)?;
        ui.hits.push(HitZone {
            id: HitId::WidgetEnabledToggle(w_idx),
            rect: D2D_RECT_F {
                left: x1 - 60.0,
                top,
                right: x1,
                bottom: top + 38.0,
            },
        });

        let mut cursor_y = top + 56.0;

        // 卡片 A：尺寸選擇（依套件 manifest.widget.sizes 動態生成）
        if !manifest.widget.sizes.is_empty() {
            let sz_card = D2D_RECT_F {
                left: x0,
                top: cursor_y,
                right: x1,
                bottom: cursor_y + 84.0,
            };
            draw_group_card(ctx, sz_card, colors)?;
            draw_ui_text(
                ctx,
                dwrite,
                "桌面卡片尺寸",
                12.5,
                600,
                D2D_RECT_F {
                    left: x0 + 16.0,
                    top: cursor_y + 10.0,
                    right: x1 - 16.0,
                    bottom: cursor_y + 30.0,
                },
                colors.text_primary,
                0,
            )?;
            let labels: Vec<&str> = manifest
                .widget
                .sizes
                .iter()
                .map(|&s| size_label_zh(s))
                .collect();
            let sel_idx = manifest
                .widget
                .sizes
                .iter()
                .position(|&s| s == entry.selected_size)
                .unwrap_or(0);
            #[allow(clippy::cast_precision_loss)]
            let sz_anim = ui.spring_value(&format!("w_sz:{w_idx}"), sel_idx as f32);
            let seg = D2D_RECT_F {
                left: x0 + 16.0,
                top: cursor_y + 38.0,
                right: x1 - 16.0,
                bottom: cursor_y + 72.0,
            };
            draw_segmented_control(ctx, dwrite, seg, &labels, sz_anim, sel_idx, colors)?;
            #[allow(clippy::cast_precision_loss)]
            let seg_w = (seg.right - seg.left) / (labels.len() as f32);
            for s_i in 0..labels.len() {
                #[allow(clippy::cast_precision_loss)]
                let sx = seg.left + (s_i as f32) * seg_w;
                ui.hits.push(HitZone {
                    id: HitId::WidgetSizeSeg(w_idx, s_i),
                    rect: D2D_RECT_F {
                        left: sx,
                        top: seg.top,
                        right: sx + seg_w,
                        bottom: seg.bottom,
                    },
                });
            }
            cursor_y = sz_card.bottom + 14.0;
        }

        // 卡片 B：該小工具獨立設定選項（依 `[[config]]` Schema 自動生成對應控制項）
        if !manifest.config.is_empty() {
            let mut total_h = 0.0_f32;
            let row_heights: Vec<f32> = manifest
                .config
                .iter()
                .map(|f| match f.field_type {
                    ConfigFieldType::Choice => 84.0,
                    ConfigFieldType::Bool | ConfigFieldType::Number | ConfigFieldType::Text => 52.0,
                })
                .collect();
            for &rh in &row_heights {
                total_h += rh;
            }
            let cfg_card = D2D_RECT_F {
                left: x0,
                top: cursor_y,
                right: x1,
                bottom: cursor_y + total_h,
            };
            draw_group_card(ctx, cfg_card, colors)?;

            let mut ry = cursor_y;
            for (f_idx, field) in manifest.config.iter().enumerate() {
                let rh = row_heights[f_idx];
                let has_div = f_idx + 1 < manifest.config.len();
                let cur_val = entry
                    .config_values
                    .get(&field.key)
                    .map_or(field.default.as_str(), String::as_str);

                match field.field_type {
                    ConfigFieldType::Bool => {
                        let on = cur_val == "true" || cur_val == "1";
                        let anim = ui.spring_value(
                            &format!("cfg:{w_idx}:{}", field.key),
                            if on { 1.0 } else { 0.0 },
                        );
                        draw_toggle_row(
                            ctx,
                            dwrite,
                            x0,
                            x1,
                            ry,
                            rh,
                            &field.label,
                            &field.description,
                            anim,
                            colors,
                            has_div,
                        )?;
                        ui.hits.push(HitZone {
                            id: HitId::ConfigBool(w_idx, field.key.clone()),
                            rect: D2D_RECT_F {
                                left: x0,
                                top: ry,
                                right: x1,
                                bottom: ry + rh,
                            },
                        });
                    }
                    ConfigFieldType::Choice => {
                        draw_ui_text(
                            ctx,
                            dwrite,
                            &field.label,
                            12.5,
                            600,
                            D2D_RECT_F {
                                left: x0 + 16.0,
                                top: ry + 10.0,
                                right: x1 - 16.0,
                                bottom: ry + 30.0,
                            },
                            colors.text_primary,
                            0,
                        )?;
                        let labels: Vec<&str> =
                            field.options.iter().map(|o| o.label.as_str()).collect();
                        let sel_idx = field
                            .options
                            .iter()
                            .position(|o| o.value == cur_val)
                            .unwrap_or(0);
                        #[allow(clippy::cast_precision_loss)]
                        let anim =
                            ui.spring_value(&format!("cfg:{w_idx}:{}", field.key), sel_idx as f32);
                        let seg = D2D_RECT_F {
                            left: x0 + 16.0,
                            top: ry + 38.0,
                            right: x1 - 16.0,
                            bottom: ry + 72.0,
                        };
                        draw_segmented_control(ctx, dwrite, seg, &labels, anim, sel_idx, colors)?;
                        #[allow(clippy::cast_precision_loss)]
                        let sw = (seg.right - seg.left) / (labels.len().max(1) as f32);
                        for o_i in 0..labels.len() {
                            #[allow(clippy::cast_precision_loss)]
                            let sx = seg.left + (o_i as f32) * sw;
                            ui.hits.push(HitZone {
                                id: HitId::ConfigChoice(w_idx, field.key.clone(), o_i),
                                rect: D2D_RECT_F {
                                    left: sx,
                                    top: seg.top,
                                    right: sx + sw,
                                    bottom: seg.bottom,
                                },
                            });
                        }
                        if has_div {
                            let hb = solid(ctx, colors.hairline)?;
                            ctx.DrawLine(
                                Vector2 {
                                    X: x0 + 16.0,
                                    Y: ry + rh,
                                },
                                Vector2 {
                                    X: x1 - 14.0,
                                    Y: ry + rh,
                                },
                                &hb,
                                0.75,
                                None,
                            );
                        }
                    }
                    ConfigFieldType::Number => {
                        draw_ui_text(
                            ctx,
                            dwrite,
                            &field.label,
                            12.5,
                            600,
                            D2D_RECT_F {
                                left: x0 + 16.0,
                                top: ry + 7.0,
                                right: x1 - 140.0,
                                bottom: ry + 26.0,
                            },
                            colors.text_primary,
                            0,
                        )?;
                        draw_ui_text(
                            ctx,
                            dwrite,
                            &field.description,
                            10.5,
                            400,
                            D2D_RECT_F {
                                left: x0 + 16.0,
                                top: ry + 26.0,
                                right: x1 - 140.0,
                                bottom: ry + 44.0,
                            },
                            colors.text_muted,
                            0,
                        )?;
                        let dec_r = D2D_RECT_F {
                            left: x1 - 122.0,
                            top: ry + 12.0,
                            right: x1 - 92.0,
                            bottom: ry + 40.0,
                        };
                        let inc_r = D2D_RECT_F {
                            left: x1 - 44.0,
                            top: ry + 12.0,
                            right: x1 - 14.0,
                            bottom: ry + 40.0,
                        };
                        draw_mac_button(
                            ctx,
                            dwrite,
                            dec_r,
                            "−",
                            false,
                            ui.hovered == Some(HitId::ConfigNumberDec(w_idx, field.key.clone())),
                            colors,
                        )?;
                        draw_ui_text(
                            ctx,
                            dwrite,
                            cur_val,
                            13.0,
                            700,
                            D2D_RECT_F {
                                left: x1 - 92.0,
                                top: ry + 12.0,
                                right: x1 - 44.0,
                                bottom: ry + 40.0,
                            },
                            colors.text_primary,
                            1,
                        )?;
                        draw_mac_button(
                            ctx,
                            dwrite,
                            inc_r,
                            "+",
                            false,
                            ui.hovered == Some(HitId::ConfigNumberInc(w_idx, field.key.clone())),
                            colors,
                        )?;
                        ui.hits.push(HitZone {
                            id: HitId::ConfigNumberDec(w_idx, field.key.clone()),
                            rect: dec_r,
                        });
                        ui.hits.push(HitZone {
                            id: HitId::ConfigNumberInc(w_idx, field.key.clone()),
                            rect: inc_r,
                        });
                        if has_div {
                            let hb = solid(ctx, colors.hairline)?;
                            ctx.DrawLine(
                                Vector2 {
                                    X: x0 + 16.0,
                                    Y: ry + rh,
                                },
                                Vector2 {
                                    X: x1 - 14.0,
                                    Y: ry + rh,
                                },
                                &hb,
                                0.75,
                                None,
                            );
                        }
                    }
                    ConfigFieldType::Text => {
                        draw_ui_text(
                            ctx,
                            dwrite,
                            &field.label,
                            12.5,
                            600,
                            D2D_RECT_F {
                                left: x0 + 16.0,
                                top: ry + 7.0,
                                right: x1 - 120.0,
                                bottom: ry + 26.0,
                            },
                            colors.text_primary,
                            0,
                        )?;
                        draw_ui_text(
                            ctx,
                            dwrite,
                            cur_val,
                            10.5,
                            400,
                            D2D_RECT_F {
                                left: x0 + 16.0,
                                top: ry + 26.0,
                                right: x1 - 120.0,
                                bottom: ry + 44.0,
                            },
                            colors.text_secondary,
                            0,
                        )?;
                        let edit_r = D2D_RECT_F {
                            left: x1 - 102.0,
                            top: ry + 12.0,
                            right: x1 - 14.0,
                            bottom: ry + 40.0,
                        };
                        draw_mac_button(
                            ctx,
                            dwrite,
                            edit_r,
                            "編輯...",
                            false,
                            ui.hovered == Some(HitId::ConfigTextEdit(w_idx, field.key.clone())),
                            colors,
                        )?;
                        ui.hits.push(HitZone {
                            id: HitId::ConfigTextEdit(w_idx, field.key.clone()),
                            rect: edit_r,
                        });
                        if has_div {
                            let hb = solid(ctx, colors.hairline)?;
                            ctx.DrawLine(
                                Vector2 {
                                    X: x0 + 16.0,
                                    Y: ry + rh,
                                },
                                Vector2 {
                                    X: x1 - 14.0,
                                    Y: ry + rh,
                                },
                                &hb,
                                0.75,
                                None,
                            );
                        }
                    }
                }
                ry += rh;
            }
            cursor_y = cfg_card.bottom + 14.0;
        }

        // 卡片 C：該小工具專屬動作（依 `[[actions]]` 自動生成）
        if !manifest.actions.is_empty() {
            let act_card = D2D_RECT_F {
                left: x0,
                top: cursor_y,
                right: x1,
                bottom: cursor_y + 84.0,
            };
            draw_group_card(ctx, act_card, colors)?;
            draw_ui_text(
                ctx,
                dwrite,
                "小工具專屬動作",
                12.5,
                600,
                D2D_RECT_F {
                    left: x0 + 16.0,
                    top: cursor_y + 10.0,
                    right: x1 - 16.0,
                    bottom: cursor_y + 30.0,
                },
                colors.text_primary,
                0,
            )?;
            let mut bx = x0 + 16.0;
            for (a_idx, act) in manifest.actions.iter().enumerate() {
                let bw = 158.0_f32;
                let br = D2D_RECT_F {
                    left: bx,
                    top: cursor_y + 38.0,
                    right: (bx + bw).min(x1 - 16.0),
                    bottom: cursor_y + 70.0,
                };
                draw_mac_button(
                    ctx,
                    dwrite,
                    br,
                    &act.label,
                    act.primary,
                    ui.hovered == Some(HitId::WidgetAction(w_idx, a_idx)),
                    colors,
                )?;
                ui.hits.push(HitZone {
                    id: HitId::WidgetAction(w_idx, a_idx),
                    rect: br,
                });
                bx += bw + 12.0;
            }
            cursor_y = act_card.bottom + 14.0;
        }

        // 卡片 D：獨立套件資訊、沙盒權限宣告與獨立移除
        let info_card = D2D_RECT_F {
            left: x0,
            top: cursor_y,
            right: x1,
            bottom: cursor_y + 82.0,
        };
        draw_group_card(ctx, info_card, colors)?;
        let author = if manifest.widget.author.is_empty() {
            "DeskKit Community"
        } else {
            manifest.widget.author.as_str()
        };
        let meta_line = format!(
            "套件 ID：{}  ·  作者：{author}  ·  來源：{}",
            manifest.widget.id,
            entry.source.label_zh()
        );
        draw_ui_text(
            ctx,
            dwrite,
            &meta_line,
            11.0,
            500,
            D2D_RECT_F {
                left: x0 + 16.0,
                top: cursor_y + 12.0,
                right: x1 - 16.0,
                bottom: cursor_y + 32.0,
            },
            colors.text_secondary,
            0,
        )?;
        let perm_line = if manifest.permissions.telemetry.is_empty() {
            "沙盒權限：零系統遙測存取（純離線隔離執行）".to_string()
        } else {
            format!("沙盒權限：{}", manifest.permissions.telemetry.join(" · "))
        };
        draw_ui_text(
            ctx,
            dwrite,
            &perm_line,
            10.5,
            400,
            D2D_RECT_F {
                left: x0 + 16.0,
                top: cursor_y + 38.0,
                right: if entry.source == PackageSource::UserInstalled {
                    x1 - 150.0
                } else {
                    x1 - 16.0
                },
                bottom: cursor_y + 62.0,
            },
            colors.text_muted,
            0,
        )?;

        if entry.source == PackageSource::UserInstalled {
            let un_rect = D2D_RECT_F {
                left: x1 - 138.0,
                top: cursor_y + 40.0,
                right: x1 - 14.0,
                bottom: cursor_y + 68.0,
            };
            let rr = D2D1_ROUNDED_RECT {
                rect: un_rect,
                radiusX: 8.0,
                radiusY: 8.0,
            };
            let db = solid(ctx, colors.danger_bg)?;
            ctx.FillRoundedRectangle(&raw const rr, &db);
            draw_ui_text(
                ctx,
                dwrite,
                "移除獨立套件",
                11.5,
                600,
                un_rect,
                colors.danger_text,
                1,
            )?;
            ui.hits.push(HitZone {
                id: HitId::WidgetUninstall(w_idx),
                rect: un_rect,
            });
        }
        Ok(())
    }
}

unsafe fn draw_sidebar_glyph(
    ctx: &ID2D1DeviceContext,
    tab_idx: usize,
    cx: f32,
    cy: f32,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let white = solid(ctx, ColorRgba::new(1.0, 1.0, 1.0, 0.96))?;
        if tab_idx == 0 {
            let scr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 6.0,
                    top: cy - 5.0,
                    right: cx + 6.0,
                    bottom: cy + 3.0,
                },
                radiusX: 1.5,
                radiusY: 1.5,
            };
            ctx.DrawRoundedRectangle(&raw const scr, &white, 1.4, None);
            ctx.DrawLine(
                Vector2 {
                    X: cx - 3.0,
                    Y: cy + 5.5,
                },
                Vector2 {
                    X: cx + 3.0,
                    Y: cy + 5.5,
                },
                &white,
                1.4,
                None,
            );
        } else {
            // 套件方塊圖示
            let box_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 5.5,
                    top: cy - 5.5,
                    right: cx + 5.5,
                    bottom: cy + 5.5,
                },
                radiusX: 2.0,
                radiusY: 2.0,
            };
            ctx.DrawRoundedRectangle(&raw const box_rr, &white, 1.4, None);
            ctx.DrawLine(
                Vector2 {
                    X: cx - 5.0,
                    Y: cy - 1.0,
                },
                Vector2 {
                    X: cx + 5.0,
                    Y: cy - 1.0,
                },
                &white,
                1.2,
                None,
            );
            ctx.DrawLine(
                Vector2 { X: cx, Y: cy - 1.0 },
                Vector2 { X: cx, Y: cy + 5.0 },
                &white,
                1.2,
                None,
            );
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_page_header(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    title: &str,
    subtitle: &str,
    x0: f32,
    x1: f32,
    top: f32,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        draw_ui_text(
            ctx,
            dwrite,
            title,
            20.0,
            700,
            D2D_RECT_F {
                left: x0,
                top,
                right: x1,
                bottom: top + 28.0,
            },
            colors.text_primary,
            0,
        )?;
        draw_ui_text(
            ctx,
            dwrite,
            subtitle,
            11.5,
            400,
            D2D_RECT_F {
                left: x0,
                top: top + 28.0,
                right: x1,
                bottom: top + 46.0,
            },
            colors.text_secondary,
            0,
        )
    }
}

/// 繪製側邊欄反藍選中膠囊（具細緻半透明高光邊框）。
unsafe fn draw_sidebar_selection_pill(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    radius: f32,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let sb = solid(ctx, colors.pill_selected)?;
        ctx.FillRoundedRectangle(&raw const rr, &sb);
        let rim = solid(
            ctx,
            ColorRgba::new(colors.accent.r, colors.accent.g, colors.accent.b, 0.30),
        )?;
        ctx.DrawRoundedRectangle(&raw const rr, &rim, 0.75, None);
        Ok(())
    }
}

/// 繪製 Apple 極簡美學專屬 DeskKit 品牌 Squircle 圖示（藍紫漸層＋三格白玻璃桌面小工具幾何）。
unsafe fn draw_deskkit_brand_icon(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
) -> Result<(), RenderError> {
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: w * 0.25,
        radiusY: h * 0.25,
    };
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: to_d2d(ColorRgba::new(0.06, 0.56, 1.0, 1.0)),
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: to_d2d(ColorRgba::new(0.37, 0.36, 0.92, 1.0)),
        },
    ];
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if let Ok(sc) = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            &stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        ) {
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 {
                    X: rect.left,
                    Y: rect.top,
                },
                endPoint: Vector2 {
                    X: rect.right,
                    Y: rect.bottom,
                },
            };
            if let Ok(gb) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc) {
                ctx.FillRoundedRectangle(&raw const rr, &gb);
            }
        }
        let rim = solid(ctx, ColorRgba::new(1.0, 1.0, 1.0, 0.28))?;
        ctx.DrawRoundedRectangle(&raw const rr, &rim, 0.85, None);

        // 極簡 Apple Bento 三格白色磨砂小工具幾何
        let pad = w * 0.19;
        let gap = w * 0.08;
        let inner_w = w - pad * 2.0;
        let inner_h = h - pad * 2.0;
        let col_w = (inner_w - gap) * 0.5;
        let row_h = (inner_h - gap) * 0.5;

        let white_hi = solid(ctx, ColorRgba::new(1.0, 1.0, 1.0, 0.95))?;
        let white_soft = solid(ctx, ColorRgba::new(1.0, 1.0, 1.0, 0.72))?;

        let left_tile = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.left + pad,
                top: rect.top + pad,
                right: rect.left + pad + col_w,
                bottom: rect.bottom - pad,
            },
            radiusX: 2.8,
            radiusY: 2.8,
        };
        ctx.FillRoundedRectangle(&raw const left_tile, &white_hi);

        let upper_tile = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.left + pad + col_w + gap,
                top: rect.top + pad,
                right: rect.right - pad,
                bottom: rect.top + pad + row_h,
            },
            radiusX: 2.4,
            radiusY: 2.4,
        };
        ctx.FillRoundedRectangle(&raw const upper_tile, &white_soft);

        let lower_tile = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.left + pad + col_w + gap,
                top: rect.top + pad + row_h + gap,
                right: rect.right - pad,
                bottom: rect.bottom - pad,
            },
            radiusX: 2.4,
            radiusY: 2.4,
        };
        ctx.FillRoundedRectangle(&raw const lower_tile, &white_hi);
        Ok(())
    }
}

/// 繪製 macOS Sequoia 系統設定風格垂直漸層圓角方塊（Squircle App Badge + 頂部鏡面高光）。
unsafe fn draw_squircle_badge(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    radius: f32,
    base_col: ColorRgba,
) -> Result<(), RenderError> {
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    };
    let top_col = ColorRgba::new(
        (base_col.r + 0.14).min(1.0),
        (base_col.g + 0.14).min(1.0),
        (base_col.b + 0.14).min(1.0),
        base_col.a,
    );
    let bot_col = ColorRgba::new(
        base_col.r * 0.84,
        base_col.g * 0.84,
        base_col.b * 0.84,
        base_col.a,
    );
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: to_d2d(top_col),
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: to_d2d(bot_col),
        },
    ];
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if let Ok(sc) = ID2D1RenderTarget::CreateGradientStopCollection(
            ctx,
            &stops,
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        ) {
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 {
                    X: rect.left,
                    Y: rect.top,
                },
                endPoint: Vector2 {
                    X: rect.left,
                    Y: rect.bottom,
                },
            };
            if let Ok(gb) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc) {
                ctx.FillRoundedRectangle(&raw const rr, &gb);
            } else {
                let b = solid(ctx, base_col)?;
                ctx.FillRoundedRectangle(&raw const rr, &b);
            }
        } else {
            let b = solid(ctx, base_col)?;
            ctx.FillRoundedRectangle(&raw const rr, &b);
        }
        let rim = solid(ctx, ColorRgba::new(1.0, 1.0, 1.0, 0.22))?;
        ctx.DrawRoundedRectangle(&raw const rr, &rim, 0.7, None);
        Ok(())
    }
}

unsafe fn draw_group_card(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: 14.0,
            radiusY: 14.0,
        };
        let bg = solid(ctx, colors.card_bg)?;
        let bd = solid(ctx, colors.card_border)?;
        ctx.FillRoundedRectangle(&raw const rr, &bg);
        // 頂部微細鏡面高光（macOS Sequoia 卡片立體玻璃層次）
        let sheen = solid(ctx, ColorRgba::new(1.0, 1.0, 1.0, 0.045))?;
        ctx.DrawLine(
            Vector2 {
                X: rect.left + 12.0,
                Y: rect.top + 0.8,
            },
            Vector2 {
                X: rect.right - 12.0,
                Y: rect.top + 0.8,
            },
            &sheen,
            1.0,
            None,
        );
        ctx.DrawRoundedRectangle(&raw const rr, &bd, 0.9, None);
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_segmented_control(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    rect: D2D_RECT_F,
    labels: &[&str],
    anim_index: f32,
    selected_idx: usize,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    if labels.is_empty() {
        return Ok(());
    }
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let track_rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: 9.0,
            radiusY: 9.0,
        };
        let track_b = solid(ctx, colors.seg_track)?;
        ctx.FillRoundedRectangle(&raw const track_rr, &track_b);

        #[allow(clippy::cast_precision_loss)]
        let seg_w = (rect.right - rect.left - 6.0) / (labels.len() as f32);
        let thumb_x = rect.left + 3.0 + anim_index * seg_w;
        let thumb_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: thumb_x,
                top: rect.top + 3.0,
                right: thumb_x + seg_w,
                bottom: rect.bottom - 3.0,
            },
            radiusX: 7.0,
            radiusY: 7.0,
        };
        let thumb_b = solid(ctx, colors.seg_thumb)?;
        ctx.FillRoundedRectangle(&raw const thumb_rr, &thumb_b);
        let thumb_border = solid(ctx, colors.card_border)?;
        ctx.DrawRoundedRectangle(&raw const thumb_rr, &thumb_border, 0.75, None);

        for (i, lbl) in labels.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let lx = rect.left + 3.0 + (i as f32) * seg_w;
            let col = if i == selected_idx {
                colors.text_primary
            } else {
                colors.text_secondary
            };
            draw_ui_text(
                ctx,
                dwrite,
                lbl,
                12.0,
                if i == selected_idx { 600 } else { 500 },
                D2D_RECT_F {
                    left: lx,
                    top: rect.top,
                    right: lx + seg_w,
                    bottom: rect.bottom,
                },
                col,
                1,
            )?;
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_toggle_row(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    x0: f32,
    x1: f32,
    y: f32,
    h: f32,
    title: &str,
    subtitle: &str,
    anim_val: f32,
    colors: &ManagerColors,
    draw_divider: bool,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if subtitle.is_empty() {
            draw_ui_text(
                ctx,
                dwrite,
                title,
                12.5,
                600,
                D2D_RECT_F {
                    left: x0 + 16.0,
                    top: y,
                    right: x1 - 74.0,
                    bottom: y + h,
                },
                colors.text_primary,
                0,
            )?;
        } else {
            draw_ui_text(
                ctx,
                dwrite,
                title,
                12.5,
                600,
                D2D_RECT_F {
                    left: x0 + 16.0,
                    top: y + 7.0,
                    right: x1 - 74.0,
                    bottom: y + 26.0,
                },
                colors.text_primary,
                0,
            )?;
            draw_ui_text(
                ctx,
                dwrite,
                subtitle,
                10.5,
                400,
                D2D_RECT_F {
                    left: x0 + 16.0,
                    top: y + 26.0,
                    right: x1 - 74.0,
                    bottom: y + 44.0,
                },
                colors.text_muted,
                0,
            )?;
        }
        draw_mac_toggle(ctx, x1 - 56.0, y + (h - 22.0) * 0.5, anim_val, colors)?;
        if draw_divider {
            let hb = solid(ctx, colors.hairline)?;
            ctx.DrawLine(
                Vector2 {
                    X: x0 + 16.0,
                    Y: y + h,
                },
                Vector2 {
                    X: x1 - 14.0,
                    Y: y + h,
                },
                &hb,
                0.75,
                None,
            );
        }
        Ok(())
    }
}

unsafe fn draw_mac_toggle(
    ctx: &ID2D1DeviceContext,
    x: f32,
    y: f32,
    t: f32,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let clamped = t.clamp(0.0, 1.0);
    let track_col = lerp_color(colors.toggle_off, colors.toggle_on, clamped);
    let track_rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: x,
            top: y,
            right: x + 40.0,
            bottom: y + 22.0,
        },
        radiusX: 11.0,
        radiusY: 11.0,
    };
    let knob_x = x + 11.0 + clamped * 18.0;
    let knob_y = y + 11.0;

    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let tb = solid(ctx, track_col)?;
        ctx.FillRoundedRectangle(&raw const track_rr, &tb);

        let shadow_b = solid(ctx, ColorRgba::new(0.0, 0.0, 0.0, 0.22))?;
        let shadow = D2D1_ELLIPSE {
            point: Vector2 {
                X: knob_x,
                Y: knob_y + 0.8,
            },
            radiusX: 8.6,
            radiusY: 8.6,
        };
        ctx.FillEllipse(&raw const shadow, &shadow_b);

        let knob_b = solid(ctx, ColorRgba::new(1.0, 1.0, 1.0, 0.98))?;
        let knob = D2D1_ELLIPSE {
            point: Vector2 {
                X: knob_x,
                Y: knob_y,
            },
            radiusX: 8.5,
            radiusY: 8.5,
        };
        ctx.FillEllipse(&raw const knob, &knob_b);
        Ok(())
    }
}

unsafe fn draw_mac_button(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    rect: D2D_RECT_F,
    label: &str,
    primary: bool,
    hovered: bool,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: 8.5,
        radiusY: 8.5,
    };
    let (bg_col, text_col) = if primary {
        (
            if hovered {
                colors.accent_hover
            } else {
                colors.accent
            },
            ColorRgba::new(1.0, 1.0, 1.0, 0.98),
        )
    } else {
        (
            if hovered {
                colors.pill_hover
            } else {
                colors.card_bg
            },
            colors.text_primary,
        )
    };

    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if primary {
            let hi = ColorRgba::new(
                (bg_col.r + 0.10).min(1.0),
                (bg_col.g + 0.10).min(1.0),
                (bg_col.b + 0.10).min(1.0),
                bg_col.a,
            );
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: to_d2d(hi),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: to_d2d(bg_col),
                },
            ];
            if let Ok(sc) = ID2D1RenderTarget::CreateGradientStopCollection(
                ctx,
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            ) {
                let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: Vector2 {
                        X: rect.left,
                        Y: rect.top,
                    },
                    endPoint: Vector2 {
                        X: rect.left,
                        Y: rect.bottom,
                    },
                };
                if let Ok(gb) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc) {
                    ctx.FillRoundedRectangle(&raw const rr, &gb);
                } else {
                    let bg = solid(ctx, bg_col)?;
                    ctx.FillRoundedRectangle(&raw const rr, &bg);
                }
            }
            let rim = solid(ctx, ColorRgba::new(1.0, 1.0, 1.0, 0.24))?;
            ctx.DrawRoundedRectangle(&raw const rr, &rim, 0.75, None);
        } else {
            let bg = solid(ctx, bg_col)?;
            ctx.FillRoundedRectangle(&raw const rr, &bg);
            let bd = solid(ctx, colors.card_border)?;
            ctx.DrawRoundedRectangle(&raw const rr, &bd, 1.0, None);
        }
        draw_ui_text(ctx, dwrite, label, 12.0, 600, rect, text_col, 1)
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_ui_text(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    text: &str,
    size: f32,
    weight: u16,
    rect: D2D_RECT_F,
    color: ColorRgba,
    align: u8,
) -> Result<(), RenderError> {
    if text.is_empty() {
        return Ok(());
    }
    let is_cjk = !text.is_ascii();
    let wide: Vec<u16> = text.encode_utf16().collect();
    let family = if is_cjk {
        w!("Noto Sans TC")
    } else {
        w!("Calibri")
    };
    let soft_weight = if weight >= 680 { 600 } else { weight };
    // SAFETY: 透過有效 `dwrite` 與 `ctx` 繪製溫潤圓滑字型文字。
    unsafe {
        let format = dwrite
            .CreateTextFormat(
                family,
                None,
                DWRITE_FONT_WEIGHT(i32::from(soft_weight)),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("zh-TW"),
            )
            .map_err(|e| RenderError::DeviceInit(format!("CreateTextFormat(manager): {e}")))?;
        let _ = format.SetTextAlignment(match align {
            1 => DWRITE_TEXT_ALIGNMENT_CENTER,
            2 => DWRITE_TEXT_ALIGNMENT_TRAILING,
            _ => DWRITE_TEXT_ALIGNMENT_LEADING,
        });
        let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        if let Ok(ellipsis) = dwrite.CreateEllipsisTrimmingSign(&format) {
            let _ = format.SetTrimming(&raw const trimming, &ellipsis);
        }

        let layout = dwrite
            .CreateTextLayout(
                &wide,
                &format,
                (rect.right - rect.left).max(1.0),
                (rect.bottom - rect.top).max(1.0),
            )
            .map_err(|e| RenderError::DeviceInit(format!("CreateTextLayout(manager): {e}")))?;
        let brush = solid(ctx, color)?;
        ctx.DrawTextLayout(
            Vector2 {
                X: rect.left,
                Y: rect.top,
            },
            &layout,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
        );
        Ok(())
    }
}

unsafe fn solid(
    ctx: &ID2D1DeviceContext,
    c: ColorRgba,
) -> Result<ID2D1SolidColorBrush, RenderError> {
    // SAFETY: `ctx` 為有效 Direct2D 裝置內容。
    unsafe {
        ctx.CreateSolidColorBrush(&to_d2d(c), None)
            .map_err(|e| classify_dx_error("CreateSolidColorBrush(manager)", &e))
    }
}

const fn to_d2d(c: ColorRgba) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

fn scale_alpha(c: ColorRgba, factor: f32) -> ColorRgba {
    ColorRgba::new(c.r, c.g, c.b, (c.a * factor).clamp(0.0, 1.0))
}

fn lerp_color(a: ColorRgba, b: ColorRgba, t: f32) -> ColorRgba {
    let k = t.clamp(0.0, 1.0);
    ColorRgba::new(
        a.r + (b.r - a.r) * k,
        a.g + (b.g - a.g) * k,
        a.b + (b.b - a.b) * k,
        a.a + (b.a - a.a) * k,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_dynamic_per_widget_manager_center_offscreen_png() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP GPU device");
        let manifest = WidgetManifest::from_toml_str(
            r##"
[widget]
id = "com.deskkit.clock"
name = "時鐘與農曆"
version = "0.1.0"
min_host_version = "0.1.0"
sizes = ["small_2x2", "medium_4x2"]
default_size = "small_2x2"
description = "極簡數位時鐘與農曆"
author = "DeskKit Official"
accent_color = "#FF9F0A"

[permissions]
telemetry = []

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 60000

[[config]]
key = "use_24h"
label = "24 小時制"
description = "關閉時切換為 12 小時制"
type = "bool"
default = "true"
"##,
        )
        .expect("manifest");
        let values = manifest.default_config_map();
        let input = ManagerCenterInput {
            theme: ThemeMode::Dark,
            locked: false,
            hidden_all: false,
            topology_summary: "已偵測 1 個螢幕：主螢幕 2560×1392 @ 100%".to_string(),
            health_summary: "Handles: 256 · GDI: 0 · USER: 14 · 記憶體: 12.0 MiB（健康）"
                .to_string(),
            wireless_summary: "無線週邊：MX Master 3S 78%".to_string(),
            widgets: vec![ManagerWidgetEntry {
                manifest,
                source: PackageSource::UserInstalled,
                enabled: true,
                selected_size: WidgetSize::Small2x2,
                config_values: values,
            }],
        };
        let out = std::env::temp_dir().join("deskkit_dynamic_manager_test.png");
        render_manager_preview_png(&gpu, &input, 2, 1.5, &out).expect("render widget detail tab");
        let bytes = std::fs::read(&out).expect("read png");
        assert!(bytes.len() > 2000);
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let _ = std::fs::remove_file(&out);
    }
}
