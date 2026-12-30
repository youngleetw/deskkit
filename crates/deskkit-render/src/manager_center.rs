//! 「DeskKit 管理中心」：非常駐的設定視窗，版面與控制項以 macOS「系統設定」為基準。
//!
//! - **主程式純框架化**：本視窗不硬編碼任何小工具清單或設定項目，所有小工具頁面、開關、分段選單、數字增減與專屬動作皆由各套件 `manifest.toml` 的 `[[config]]` / `[[actions]]` 生成。
//! - **零 `WebView2`、零常駐記憶體**：開啟時共用既有 [`SharedGpuDevice`]，內容以 Direct2D 繪製到 `Windows.UI.Composition` 的繪圖表面；關閉時立即銷毀視窗、表面與計時器。
//! - **合成器負責外形與進出場**：16 DIP 圓角裁切、陰影視窗、側邊欄材質與進出場縮放淡入都交給系統合成器（見 `composition_host`）；合成器無法建立時退回 `DirectComposition` 表面（無陰影與材質）。
//! - **按需動畫**：側邊欄選中列、開關、分段控制與分頁切換使用彈簧動畫，收斂後即停用計時器。

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskkit_common::consent::{OFFICIAL_ID_WARNING, permission_items};
use deskkit_common::package::PackageSource;
use deskkit_common::update_rate::UpdateRate;
use deskkit_common::widget_look::WidgetLook;
use deskkit_common::{
    ColorRgba, ConfigFieldType, ConfigPresentation, ConfigTier, ConsentSummary, CustomCategory,
    HOST_VERSION, ImportedFontEntry, RECOMMENDED_OPEN_SOURCE_FONTS, ThemeMode, WidgetActionDecl,
    WidgetConfigField, WidgetManifest, WidgetSize, WidgetToneConfig, add_custom_category,
    default_category_for, hsl_to_rgba, is_sensitive_config_key, remove_custom_category,
    rename_custom_category, resolve_category_descriptor, resolve_effective_theme,
    sanitize_font_family,
};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
    D2D1_COMPOSITE_MODE_SOURCE_OVER, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1Shadow, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_CAP_STYLE_ROUND, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1, D2D1_LINE_JOIN_ROUND,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_MAP_OPTIONS_READ, D2D1_PROPERTY_TYPE_UNKNOWN,
    D2D1_ROUNDED_RECT, D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION, D2D1_SHADOW_PROP_COLOR,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, ID2D1DeviceContext,
    ID2D1Factory, ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_WRAP, IDWriteFactory, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_CLOAKED, DWMWA_COLOR_NONE,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_DONOTROUND, DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HDC, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromRect,
    MonitorFromWindow, ScreenToClient, SetBkColor, SetTextColor,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_CONTROL, VK_DOWN,
    VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetCursorPos, GetSystemMetrics, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, HTBOTTOM,
    HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT,
    HTTOPRIGHT, IDC_ARROW, IsIconic, IsWindowVisible, IsZoomed, KillTimer, LWA_ALPHA, LoadCursorW,
    LoadIconW, MINMAXINFO, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, PostMessageW,
    QS_ALLINPUT, RegisterClassExW, SHOW_WINDOW_CMD, SIZE_MINIMIZED, SM_CXSCREEN, SM_CYSCREEN,
    SW_HIDE, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOWNOACTIVATE, SW_SHOWNORMAL,
    SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow,
    SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPlacement, SetWindowPos,
    ShowWindow, TranslateMessage, WA_INACTIVE, WINDOWPLACEMENT, WM_ACTIVATE, WM_CAPTURECHANGED,
    WM_CHAR, WM_CLOSE, WM_COMMAND, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DROPFILES, WM_ENTERSIZEMOVE,
    WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_GETOBJECT, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCCREATE,
    WM_NCHITTEST, WM_PAINT, WM_QUIT, WM_RBUTTONDOWN, WM_SETTINGCHANGE, WM_SHOWWINDOW, WM_SIZE,
    WM_TIMER, WM_WINDOWPOSCHANGED, WNDCLASSEXW, WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};
use windows::core::{PCWSTR, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::RenderError;
use crate::composition_host::{CompositionHost, EXIT_MS, HostMetrics, system_transparency_enabled};
use crate::device::{SharedGpuDevice, classify_dx_error};
use crate::icons::{IconSurface, draw_vector_icon_on};
use crate::painter::{OffscreenFrame, WidgetSurface};
use crate::typography::{FontSystem, soften_weight};

mod a11y;
mod accounts;
pub mod bench;
pub mod card_tilt;
mod collate;
mod colors;
mod community;
mod cover;
mod device_notes;
mod dropdown;
mod focus_ring;
mod folder_field;
mod font_ui;
mod gallery;
mod gallery_paint;
mod gallery_runtime;
mod home_ui;
mod host_options;
mod ia;
mod inline_field;
mod instances;
mod key_sheet;
mod keyboard;
mod list_field;
mod modal_ticks;
mod notify_ui;
mod retained;
mod scene_ui;
mod search_field;
mod shared_fields;
mod sheet;
mod shelf_drag;
mod size_picker;
mod stack_ui;
mod text_cache;
mod tiles;
mod tone_model;
mod tone_ui;
mod uia;
mod update_rate_ui;
mod update_ui;

pub use accounts::{
    ManagerAccountAction, ManagerAccountCommand, ManagerAccountNotice, ManagerAccountOffers,
    ManagerAccountPage, ManagerAccountState, ManagerAccountStatus, ManagerAccountsView,
    ManagerKeyCheck, ManagerKeyState, ManagerLocalNeed, ManagerLocalSource, ManagerPreviewAccounts,
    ManagerSignInWait, ManagerStatusLine, ManagerStatusLinePreview, ManagerStatusLineState,
};
pub use colors::HighContrastPalette;
pub use community::{
    COMMUNITY_ID_PREFIX, CommunityCard, CommunityCommand, CommunityFact, CommunityState,
    CommunityWidget, ManagerCommunity,
};
pub use gallery::instance_mode as manager_instance_mode;
pub use gallery_runtime::manager_thumbnail_requests;
pub use home_ui::{
    HomeToken, ManagerHomeCommand, ManagerHomeDevice, ManagerHomeFound, ManagerHomeScan,
    ManagerHomeScene, ManagerHomeState, ManagerHomeTask, ManagerHomeView, ManagerPreviewHome,
};
pub use ia::{
    MANAGER_FIRST_WIDGET_TAB, MANAGER_FOCUS_APPEARANCE, MANAGER_FOCUS_SCENES,
    MANAGER_TAB_APPEARANCE, MANAGER_TAB_GALLERY, MANAGER_TAB_PACKAGES,
};
pub use instances::{
    instance_labels as manager_instance_labels, instance_name as manager_instance_name,
};
pub use key_sheet::ManagerPreviewKey;
pub use list_field::ManagerPreviewList;
pub use sheet::{
    LauncherSheet, OpenSheet, SheetCheck, SheetPoll, SheetRequest, TargetInspect, TargetPicker,
    open_sheet,
};
pub use shelf_drag::{ManagerDragCancel, ManagerDragInput, ManagerDragStart, ManagerDragView};
pub use update_ui::{
    ManagerUpdateAction, ManagerUpdateActivity, ManagerUpdateCommand, ManagerUpdateProgress,
    ManagerUpdateTone, ManagerUpdateView,
};

use colors::ManagerColors;
#[cfg(test)]
use colors::colorref_to_rgba;
use dropdown::{MenuEntry, MenuItem, MenuKind, MenuOwner, MenuPopover};
use gallery::{SidebarLayout, ThumbCache, ThumbKey, ThumbState};
use gallery_paint::ThumbWant;
use ia::{CollapsedGroups, CollapsibleGroup, SYS_NAV_LABELS, focus_page, initial_tab_for};
use keyboard::NavKey;
use tone_ui::{ToneSliderKind, ToneTarget};
use uia::{ManagerUia, UiaRequest, WM_APP_MANAGER_UIA};

const MANAGER_CLASS: PCWSTR = w!("DeskKitMacOSManagerWindowClass");
/// 管理中心視窗類別名稱：既有實例收到第二個實例的「開啟管理中心」通知時，以它找出已開啟的視窗帶到前景。
pub const MANAGER_WINDOW_CLASS_NAME: &str = "DeskKitMacOSManagerWindowClass";
/// 陰影視窗的視窗類別（只負責承載陰影圖，不處理任何輸入）。
const SHADOW_CLASS: PCWSTR = w!("DeskKitManagerShadowWindowClass");
/// 視窗圓角半徑 (DIP)。
const MANAGER_RADIUS_DIP: f32 = 16.0;
/// 群組卡片圓角半徑 (DIP)：比視窗外框小 6 DIP，形成由外而內的圓角層級（`DESIGN_SYSTEM` §2）。
const CARD_RADIUS_DIP: f32 = MANAGER_RADIUS_DIP - 6.0;
/// 面板（如同意面板）的圓角半徑 (DIP)：置於卡片與視窗之間，維持三層圓角層級。
const SHEET_RADIUS_DIP: f32 = 14.0;
/// 卡片四周保留給陰影的外距 (DIP)。
const SHADOW_MARGIN_DIP: f32 = 72.0;
const ANIM_TIMER_ID: usize = 9001;
/// 一次性的喚醒（不需要逐格重畫、但之後要再看一次的狀態）。
const WAKE_TIMER_ID: usize = 9005;
/// 系統偏好／倍率變更遇到 `WindowRuntime` 借用中（重入）時的重試計時器（`FP-23`）：保留「已投遞」
/// 旗標，稍後再投遞一次，不遺失這次變更，也不會在模態迴圈中忙碌重投。
const PREFS_RETRY_TIMER_ID: usize = 9004;
const PREFS_RETRY_MS: u32 = 50;
/// `DWMSBT_NONE`：不要系統背景材質。
const DWMSBT_NONE: u32 = 1;
const WM_MOUSELEAVE: u32 = 0x02A3;
/// 滑鼠訊息 `wParam`：左鍵按住。
const MK_LBUTTON: usize = 0x0001;

/// 管理中心預設邏輯寬度 (DIP)。
pub const MANAGER_WIDTH_DIP: f32 = 820.0;
/// 管理中心預設邏輯高度 (DIP)。
pub const MANAGER_HEIGHT_DIP: f32 = 580.0;
/// 管理中心最小寬度 (DIP；確保側邊欄與內容卡片不擠壓)。
pub const MANAGER_MIN_WIDTH_DIP: f32 = 740.0;
/// 管理中心最小高度 (DIP)。
pub const MANAGER_MIN_HEIGHT_DIP: f32 = 480.0;
/// 管理中心持久化寬度上限 (DIP)。
pub const MANAGER_MAX_WIDTH_DIP: f32 = 2400.0;
/// 管理中心持久化高度上限 (DIP)。
pub const MANAGER_MAX_HEIGHT_DIP: f32 = 1600.0;
/// 無框視窗四邊可拖曳縮放感應區寬度 (DIP)。
const RESIZE_BORDER_DIP: f32 = 6.0;
/// 無框視窗四角可對角縮放感應區寬度 (DIP)。
const RESIZE_CORNER_DIP: f32 = 12.0;
const SIDEBAR_WIDTH_DIP: f32 = 224.0;
/// 側邊欄第一個分頁列的頂端。
const SIDEBAR_NAV_TOP: f32 = 44.0;
/// 右上角 Windows 風格視窗控制鈕幾何常數（DIP，對應 B12）。
const CAPTION_BTN_W: f32 = 36.0;
const CAPTION_BTN_H: f32 = 28.0;
const CAPTION_BTN_GAP: f32 = 4.0;
const CAPTION_BTN_RIGHT_INSET: f32 = 8.0;
const CAPTION_BTN_TOP: f32 = 6.0;
const CAPTION_BTN_RADIUS: f32 = 7.0;
/// 標題列右側為三顆視窗控制鈕保留的安全寬度（3×36 + 2×4 + 8 右留白 + 12 左間距 = 136 DIP）。
const CAPTION_CONTROLS_RESERVE_DIP: f32 =
    CAPTION_BTN_W * 3.0 + CAPTION_BTN_GAP * 2.0 + CAPTION_BTN_RIGHT_INSET + 12.0;
/// 側邊欄列距與列高（所有列一致）。
const SIDEBAR_ROW_PITCH: f32 = 28.0;
const SIDEBAR_ROW_H: f32 = 26.0;
/// 側邊欄選中列玻璃膠囊圓角（同心圓角語彙：列 8.0，Quiet Glass §3.2）。
const SIDEBAR_PILL_RADIUS: f32 = 8.0;
/// 側邊欄圖示底槽圓角（ Quiet Glass §3.2：圖示槽 7.0–8.0）。
const SIDEBAR_ICON_SLOT_RADIUS: f32 = 7.0;
/// 側邊欄分組切換器（「依狀態」／「依類別」）的頂端與高度。
const SIDEBAR_GROUP_BAR_Y: f32 = 136.0;
const SIDEBAR_GROUP_BAR_H: f32 = 22.0;
/// 側邊欄小工具清單（含分組小標，可捲動）的頂端與底部留白。
const SIDEBAR_LIST_TOP: f32 = 166.0;
const SIDEBAR_LIST_BOTTOM_INSET: f32 = 10.0;

/// 將任意管理中心視窗尺寸（DIP）夾在安全範圍內（無效數值退回預設值）。
#[must_use]
pub fn clamp_manager_window_dip(size: Option<(f32, f32)>) -> (f32, f32) {
    match size {
        Some((w, h)) if w.is_finite() && h.is_finite() => (
            w.clamp(MANAGER_MIN_WIDTH_DIP, MANAGER_MAX_WIDTH_DIP),
            h.clamp(MANAGER_MIN_HEIGHT_DIP, MANAGER_MAX_HEIGHT_DIP),
        ),
        _ => (MANAGER_WIDTH_DIP, MANAGER_HEIGHT_DIP),
    }
}

/// 內容卡片：左右內距、單行列高、含說明列高、資訊列高、群組間距。
/// 全部對齊 4 DIP 網格（Quiet Glass §3.3）：內距 16（＝`CARD_PADDING_DIP` 語彙）、
/// 含說明列高 52、群組間距 24。
const CARD_PAD: f32 = 16.0;
const ROW_H: f32 = 40.0;
const ROW_H_CAPTION: f32 = 52.0;
const INFO_ROW_H: f32 = 36.0;
/// 「關於」面板的值換行時一行的高度。
const INFO_LINE_H: f32 = 17.0;
/// 捲到「軟體更新」或「情境」時群組標題離視窗頂端的距離（DIP）。
const GROUP_SCROLL_TOP: f32 = 64.0;
const GROUP_GAP: f32 = 24.0;
/// 小工具設定頁標題列右端留給「ⓘ」的寬度（按鈕 22 加間距 10）。
const INFO_BUTTON_RESERVE: f32 = 32.0;
/// 按鈕與分段控制的高度；開關的尺寸。
const CONTROL_H: f32 = 24.0;
/// 數字增減器（左右兩半相連的膠囊）。
const STEPPER_W: f32 = 15.0;
const STEPPER_H: f32 = 22.0;
const TOGGLE_W: f32 = 30.0;
const TOGGLE_H: f32 = 18.0;

/// 「桌面」群組的開關：`(命中區, 標題, 說明)`（畫面與螢幕閱讀器共用）。
const DESKTOP_TOGGLE_ROWS: [(HitId, &str, &str); 3] = [
    (
        HitId::ToggleLocked,
        "鎖定小工具位置",
        "固定卡片位置，避免誤觸移動",
    ),
    (
        HitId::ToggleSonomaFade,
        "使用其他視窗時淡化",
        "使用其他 App 時降低彩度，回到桌面即恢復",
    ),
    (
        HitId::ToggleHidden,
        "隱藏所有小工具",
        "Ctrl+Alt+H 隱藏 · Ctrl+Alt+P 暫時顯示",
    ),
];
/// 「登入時自動啟動」沒有宿主說明時的預設說明。
const AUTOSTART_DEFAULT_CAPTION: &str = "登入 Windows 後自動開啟 DeskKit";
/// 「安裝小工具」按鈕與說明。
const INSTALL_BUTTON_LABEL: &str = "選擇資料夾…";
const INSTALL_CAPTION: &str = deskkit_common::ui_copy::INSTALL_PACKAGE_CAPTION;
/// 「安裝套件檔…」按鈕（`FP-33`）。
const INSTALL_FILE_BUTTON_LABEL: &str = deskkit_common::ui_copy::LABEL_INSTALL_PACKAGE_FILE;
/// 「診斷包」列的說明。
const DIAGNOSTICS_CAPTION: &str = "日誌、版本與套件清單；不含權杖、便條與小工具設定";

/// 「更多小工具」的一項：隨 DeskKit 提供、目前沒有安裝的小工具。
#[derive(Debug, Clone)]
pub struct ManagerAvailableWidget {
    /// 套件與保留下來的設定（只用來列出與預覽；不在桌面上）
    pub entry: ManagerWidgetEntry,
    /// 使用者移除過（否則是還沒裝過的新小工具）
    pub removed: bool,
    /// 社群小工具的狀態與說明；官方小工具為 `None`
    pub community: Option<Arc<CommunityWidget>>,
}

/// 傳入管理中心的單一已安裝小工具套件與其獨立設定快照。
#[derive(Debug, Clone)]
pub struct ManagerWidgetEntry {
    /// 該套件的完整 Manifest（含版本、權限、`[[config]]` 與 `[[actions]]`）
    pub manifest: WidgetManifest,
    /// 實例鍵（`FP-30`；第一個實例即套件 ID，其餘為 `套件 ID#n`）。設定、位置、色調等以它回報宿主
    pub instance_key: String,
    /// 實例序號（1 為第一個；2 以上只在桌面上有該實例時出現，小工具庫與「已安裝」只列第一個）
    pub instance_index: u16,
    /// 套件來源（內建或使用者獨立安裝/升級）
    pub source: PackageSource,
    /// 目前是否於桌面啟用
    pub enabled: bool,
    /// 目前選用的卡片尺寸
    pub selected_size: WidgetSize,
    /// 該小工具獨立設定檔中的目前鍵值
    pub config_values: BTreeMap<String, String>,
    /// 已啟用卻未顯示在桌面時的原因（例如桌面已無空位）；正常顯示時為 `None`
    pub status_note: Option<String>,
    /// 已啟用但載入失敗（可重試）；管理中心在該列提供「重試」與「開啟日誌資料夾」
    pub load_failed: bool,
    /// 安全模式暫停載入的第三方小工具（`FP-18`）：「系統」該列提供「載入」逐一啟用，側邊欄圓點轉灰
    pub safe_mode_paused: bool,
    /// 使用者在卡片上以快速切換動作（`mirrors_setting`）改過、因此卡片目前顯示可能與下方儲存值不同的設定鍵
    pub card_changed_settings: Vec<String>,
    /// 套件內容標記（例如版本與檔案雜湊）：改變時（重新安裝、升級）小工具庫的縮圖快取失效
    pub content_tag: String,
    /// 該小工具的個別色調覆寫（`None` = 跟隨全域色調）
    pub tone_override: Option<WidgetToneConfig>,
    /// 該小工具目前生效的類別識別鍵（內建如 `"system"` 或自訂如 `"custom:1"`）
    pub category_id: String,
    /// 該小工具的個別字族覆寫（`None` = 跟隨全域字型，`Some("")` = 強制系統預設）
    pub font_override: Option<String>,
}

/// 宿主為小工具庫與設定頁預覽產生的縮圖（以獨立的沙盒實例離屏渲染，不影響桌面上的實例）。
#[derive(Debug, Clone, PartialEq)]
pub struct ManagerThumbnail {
    /// 像素寬度（含四周陰影外擴邊）
    pub width_px: u32,
    /// 像素高度（含四周陰影外擴邊）
    pub height_px: u32,
    /// 緊密排列的預乘 BGRA 像素（長度 = 寬 × 高 × 4）；有 `image` 時為空
    pub bgra_pixels: Vec<u8>,
    /// 留在共用繪圖裝置上的圖（只在 [`ManagerThumbnailRequest::on_gpu`] 時）
    pub image: Option<crate::GpuImage>,
    /// 卡片四周的陰影外擴邊（卡片 DIP，未乘縮圖比例）
    pub outset_dip: f32,
    /// 畫面內容的版次（同一張縮圖內容改變時不同；`0` 表示宿主不提供，一律視為已改變）
    pub revision: u64,
    /// 這種內容目前沒有真實資料，畫面是固定的示意內容：管理中心在圖片旁標示「示意」
    pub sample: bool,
}

/// 管理中心要求宿主產生一張縮圖（[`ManagerHostEvent::RenderThumbnail`]）。
#[allow(clippy::struct_excessive_bools)] // 各自獨立的要求與回覆旗標
#[derive(Debug, Clone)]
pub struct ManagerThumbnailRequest {
    /// 套件 ID
    pub widget_id: String,
    /// 尺寸
    pub size: WidgetSize,
    /// 主題（與管理中心目前的實際主題相同）
    pub theme: ThemeMode,
    /// 高對比時的系統色
    pub high_contrast: Option<HighContrastPalette>,
    /// 渲染此縮圖時實際生效的小工具色調（個別覆寫或全域色調）
    pub tone: WidgetToneConfig,
    /// 渲染此縮圖時實際生效的自訂字族（`None` 代表系統預設）
    pub font_family: Option<String>,
    /// 每個卡片 DIP 對應的像素數（縮圖比例 × 管理中心縮放比）
    pub pixels_per_dip: f32,
    /// 卡片四周保留給陰影的外擴邊（卡片 DIP）
    pub outset_dip: f32,
    /// 以這組設定渲染（管理中心目前的設定值；展示架切換模式時 `mode` 已換成該模式）
    pub config_values: BTreeMap<String, String>,
    /// 展示架上的樣子（預設值為小工具目前的設定；`config_values` 已套用）
    pub shown: WidgetLook,
    /// 沒有真實資料時可以改畫示意內容（圖片旁會標示「示意」）；會出現在桌面上的圖片為 `false`
    pub allow_sample: bool,
    /// 管理中心已有的同一張縮圖版次（每秒更新時填入）；內容沒變時宿主設 `unchanged`，不重繪也不填 `result`
    pub known_revision: Option<u64>,
    /// 宿主回報內容與 `known_revision` 相同
    pub unchanged: bool,
    /// 宿主填入的結果；失敗時為顯示給使用者的原因（不填且 `pending` 為 `false` 表示宿主不支援縮圖）
    pub result: Option<Result<ManagerThumbnail, String>>,
    /// 可以分次做：宿主載入小工具之後先設 `deferred` 返回，下一次才繪製（每次佔用 UI 執行緒較短）
    pub may_defer: bool,
    /// 宿主已做完一部分：`result` 留空，管理中心處理完輸入與畫格後立刻再問
    pub deferred: bool,
    /// 宿主正在背景準備（載入程式碼、畫示意圖片）：`result` 留空，管理中心先做別的，稍後再問
    pub preparing: bool,
    /// 宿主還在等第一筆真實讀數：`result` 留空，管理中心稍後再問（`FP-15`）
    pub pending: bool,
    /// 可以直接給共用繪圖裝置上的圖（[`ManagerThumbnail::image`]），不必回讀像素
    pub on_gpu: bool,
}

/// 要在桌面上新增的一個小工具實例（[`ManagerCenterResult::add_instances`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerInstanceAdd {
    /// 套件 ID
    pub package: String,
    /// 卡片尺寸
    pub size: WidgetSize,
    /// 模式與樣式；沒有指定的使用套件預設
    pub look: WidgetLook,
    /// 複製這個實例（實例鍵）：尺寸、設定與外觀都跟它相同，忽略 `size` 與 `look`
    pub copy_of: Option<String>,
}

/// 預覽圖用的一張已產生縮圖（[`ManagerPreviewOverlay::thumbnails`]）。
#[derive(Debug, Clone, PartialEq)]
pub struct ManagerPreviewThumbnail {
    /// 套件 ID
    pub widget_id: String,
    /// 尺寸
    pub size: WidgetSize,
    /// 樣子；預設值為小工具目前的設定
    pub shown: WidgetLook,
    /// 縮圖或失敗原因
    pub result: Result<ManagerThumbnail, String>,
}

/// 縮圖產生的量測結果（[`ManagerHostEvent::ThumbnailsSettled`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ManagerThumbnailStats {
    /// 管理中心開啟到第一個畫格（版面骨架）完成
    pub open_to_first_frame: Duration,
    /// 這一輪縮圖從開始等待到全部完成（開啟時為開啟到全部完成）
    pub pending_to_settled: Duration,
    /// 管理中心開啟到第一張縮圖完成（這次開啟還沒有任何縮圖時為 `None`）
    pub open_to_first_thumbnail: Option<Duration>,
    /// 這一輪產生的縮圖數
    pub rendered: usize,
    /// 這一輪花在宿主渲染上的時間（不含期間處理的訊息）
    pub render_time: Duration,
    /// 這一輪單一畫格中花在縮圖上的最長時間
    pub longest_batch: Duration,
    /// 目前保存在 GPU 的縮圖位圖數
    pub gpu_bitmaps: usize,
    /// GPU 縮圖位圖的位元組數
    pub gpu_bytes: usize,
    /// 快取中的縮圖數（含產生失敗的結果）
    pub cached: usize,
    /// 仍留在 CPU 端（尚未上傳 GPU）的像素位元組數
    pub cpu_bytes: usize,
    /// 是否為開啟後的第一輪（量測「開啟到全部縮圖完成」）
    pub initial: bool,
}

/// 卡片上已切換過的設定在管理中心的提示文字（`labels` 為設定名稱）。
#[must_use]
pub fn card_changed_settings_note(labels: &[&str]) -> Option<String> {
    if labels.is_empty() {
        return None;
    }
    let names = labels
        .iter()
        .map(|l| format!("「{l}」"))
        .collect::<Vec<_>>()
        .join("、");
    Some(format!(
        "{names}已在卡片上切換過，卡片目前的樣子可能和這裡不同；在這裡改選其他選項時才會套用到卡片。"
    ))
}

/// 安裝同意面板的內容（權限清單與「取代 vA → vB」由 `deskkit-common` 的 [`ConsentSummary`] 提供）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerConsentView {
    /// 結構化的同意資料（與 `wgt install` 終端機文字同一來源）
    pub summary: ConsentSummary,
    /// 使用者選擇的來源資料夾
    pub source_dir: String,
    /// 社群小工具；按下「安裝」後才會下載
    pub community: Option<Arc<CommunityWidget>>,
}

/// 管理中心回傳之單一小工具獨立設定與啟用狀態更新。
#[derive(Debug, Clone)]
pub struct ManagerWidgetUpdate {
    /// 實例鍵（第一個實例即套件 ID，其餘為 `套件 ID#n`；`FP-30`）
    pub widget_id: String,
    /// 是否於桌面啟用
    pub enabled: bool,
    /// 選用的卡片尺寸
    pub selected_size: WidgetSize,
    /// 更新後的該小工具專屬獨立設定鍵值對
    pub config_values: BTreeMap<String, String>,
    /// 本次即時更新是否真的修改過該小工具的 `[[config]]` 欄位（宿主藉此避免對未改動套件執行多餘磁碟讀寫）
    pub config_dirty: bool,
    /// 該小工具的個別色調覆寫（`None` = 跟隨全域色調）
    pub tone_override: Option<WidgetToneConfig>,
    /// 該小工具更新後的類別識別鍵
    pub category_id: String,
    /// 該小工具更新後的個別字族覆寫（`None` = 跟隨全域字型）
    pub font_override: Option<String>,
}

impl ManagerWidgetEntry {
    /// 給使用者看的名稱：第一個實例為小工具名稱，其餘加上序號（「天氣預報 2」）。
    ///
    /// 第一個實例直接借用名稱，不配置（側邊欄每一幀都會呼叫）。
    #[must_use]
    pub fn display_name(&self) -> std::borrow::Cow<'_, str> {
        if self.instance_index <= 1 {
            std::borrow::Cow::Borrowed(self.manifest.widget.name.as_str())
        } else {
            std::borrow::Cow::Owned(format!(
                "{} {}",
                self.manifest.widget.name, self.instance_index
            ))
        }
    }

    /// 這個實例實際顯示的款式：整合後的套件依它自己的模式設定，不是套件的預設模式。
    fn variant(&self) -> Option<&'static deskkit_common::family::registry::WidgetVariant> {
        let mode = gallery::instance_mode(&self.manifest, &self.config_values);
        deskkit_common::family::registry::resolve_variant(&self.instance_key, mode.as_deref())
    }

    /// 是否為套件的第一個實例（小工具庫區塊、「已安裝」列與縮圖只對第一個實例顯示）。
    #[must_use]
    pub const fn is_primary_instance(&self) -> bool {
        self.instance_index <= 1
    }
}

/// 使用者於某個小工具獨立設定頁點擊的專屬動作事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerActionTrigger {
    /// 目標小工具實例鍵（`FP-30`）
    pub widget_id: String,
    /// 宣告於 `[[actions]]` 的動作 ID
    pub action_id: String,
    /// 若該動作宣告 `prompt_text = true`，此處為使用者透過中文 IME 輸入的內容
    pub payload: Option<String>,
}

/// 開啟 macOS 風格「DeskKit 管理中心」時傳入的系統與動態套件狀態。
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct ManagerCenterInput {
    /// 使用者手動選擇的主題（`theme_follows_system` 為 `true` 時不使用）
    pub theme: ThemeMode,
    /// 外觀「自動（跟隨系統）」
    pub theme_follows_system: bool,
    /// Windows 應用程式模式目前是否為淺色（宿主讀取）
    pub system_light: bool,
    /// Windows 高對比是否開啟（開啟時外觀選擇器停用）
    pub system_high_contrast: bool,
    /// 高對比時使用的系統色；`None` 表示繪製時以 `GetSysColor` 讀取目前系統色（實機）。
    /// 預覽與測試可指定一組固定的系統色。
    pub high_contrast_palette: Option<HighContrastPalette>,
    /// 顯示首次使用的歡迎說明（使用者按「知道了」後由宿主記錄，不再顯示）
    pub show_welcome: bool,
    /// 開啟時直接切到這個小工具的設定頁（右鍵選單「設定此小工具」）
    pub initial_widget_id: Option<String>,
    /// 開啟時即顯示的安裝同意面板（實機流程由 [`ManagerHostEvent::ReviewInstall`] 帶入；預覽圖使用此欄位）
    pub pending_consent: Option<ManagerConsentView>,
    /// 是否鎖定桌面小工具拖移
    pub locked: bool,
    /// 是否暫時隱藏全部小工具
    pub hidden_all: bool,
    /// 是否啟用 macOS Sonoma 前景視窗開啟時自動淡化／單色低干擾行為
    pub sonoma_fade: bool,
    /// 「強調色：跟隨系統」（`false` 為固定 DeskKit 藍；`FP-23`）
    pub accent_follows_system: bool,
    /// 「更新速度」：系統數字多久採集一次
    pub update_rate: UpdateRate,
    /// 多螢幕拓撲與解析度摘要
    pub topology_summary: String,
    /// 引擎自我健康監控摘要
    pub health_summary: String,
    /// 無線週邊電量摘要（`BW-04b`）
    pub wireless_summary: String,
    /// 動態探索到的全部已安裝小工具套件清單（每個皆帶自身設定 Schema）
    pub widgets: Vec<ManagerWidgetEntry>,
    /// 隨 DeskKit 提供、目前沒有安裝的小工具（「更多小工具」）
    pub available: Vec<ManagerAvailableWidget>,
    /// 「更多小工具」的社群區塊（倉庫沒有設定時不顯示）
    pub community: ManagerCommunity,
    /// 「登入時自動啟動」目前的實際狀態（宿主每次從登錄檔讀回）
    pub autostart: AutostartView,
    /// 全域小工具色調自訂設定（精選色盤、色相、著色強度、不透明度）
    pub widget_tone: WidgetToneConfig,
    /// 使用者自訂的小工具類別清單
    pub custom_categories: Vec<CustomCategory>,
    /// 全域小工具自訂字族名稱（空字串代表系統預設）
    pub widget_font: String,
    /// 使用者字型庫中已匯入的字型檔清單
    pub imported_fonts: Vec<ImportedFontEntry>,
    /// 使用者免安裝字型庫目錄路徑（供即時字樣預覽載入記憶體內字型）
    pub fonts_dir: Option<PathBuf>,
    /// 上次儲存的管理中心視窗大小（DIP `(寬, 高)`；`None` 使用預設 820×580，對應 B1）
    pub window_size_dip: Option<(f32, f32)>,
    /// 上次在小工具庫選的卡片尺寸（`None` 使用預設的中型 4×2）
    pub shelf_size: Option<WidgetSize>,
    /// 意外結束後的復原說明或安全模式提示（`FP-18`；`None` 不顯示）
    pub recovery_notice: Option<ManagerRecoveryNotice>,
    /// 桌面上的 Smart Stack（「系統」的「堆疊」群組，`FP-70`）
    pub stacks: Vec<ManagerStackView>,
    /// 開啟時仍可復原、由管理中心解散的堆疊（重新開啟管理中心時「已解散堆疊 · 復原」仍在）
    pub stack_undo: Option<ManagerStackUndo>,
    /// 「關於 DeskKit」的軟體更新列（`FP-24`；之後以 [`ManagerHostEvent::QueryUpdate`] 更新）
    pub update: ManagerUpdateView,
    /// 「系統」的「通知」群組（`FP-34`）
    pub notify: ManagerNotifyView,
}

/// 小工具庫頂端的復原提示卡片內容（`FP-18`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerRecoveryNotice {
    /// 上一次執行意外結束；`when` 為給使用者看的發生時間（例如「今天 14:32」）
    Recovered {
        /// 發生時間
        when: String,
        /// 由 Windows 自動重新開啟（否則為使用者自行開啟）
        auto_restarted: bool,
        /// 當機資料夾有可開啟的報告（沒有就不顯示「顯示報告」）
        has_reports: bool,
    },
    /// 連續意外結束，這次以安全模式啟動（暫停載入使用者安裝的第三方小工具）
    SafeMode {
        /// 連續意外結束的次數
        crashes: u32,
        /// 當機資料夾有可開啟的報告
        has_reports: bool,
        /// 安全模式中逐一載入後又意外結束時，最後載入的那個小工具 ID（保持暫停並標示「可能導致意外結束」）
        suspect: Option<String>,
    },
}

/// 「登入時自動啟動」開關的顯示狀態（由宿主從登錄檔讀回，管理中心不另存）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutostartView {
    /// 開關是否為開啟（登錄檔值存在且指向目前的執行檔）
    pub enabled: bool,
    /// 開關下方的說明文字
    pub caption: String,
    /// 使用者在 Windows 的啟動設定中停用了 DeskKit：顯示「開啟 Windows 啟動設定」按鈕
    pub blocked_by_windows: bool,
}

/// 宿主背景工作（安裝套件、匯出診斷包）的狀態；管理中心每個影格向宿主查詢一次。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ManagerTaskStatus {
    /// 沒有進行中的工作
    #[default]
    Idle,
    /// 工作進行中（內容為顯示給使用者的說明，例如「正在安裝…」）
    Running(String),
    /// 工作剛完成（每個工作只回報一次）
    Finished {
        /// 顯示給使用者的結果
        message: String,
        /// 小工具清單是否因此改變（需要重新向宿主索取清單）
        packages_changed: bool,
    },
    /// 小工具剛安裝完成：「安裝小工具」卡片的說明列顯示綠色勾號與結果約 6 秒，「已安裝」清單中
    /// 標出新的那一列（標題列的橫幅只是次要提示）
    Installed {
        /// 顯示給使用者的結果（「已安裝並啟用「番茄鐘」」）
        message: String,
        /// 剛安裝的套件 ID
        widget_id: String,
    },
}

/// 使用者按下「套用變更」後回傳的更新結果與套件管理動作。
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct ManagerCenterResult {
    /// 使用者手動選擇的主題（`theme_follows_system` 為 `true` 時不使用）
    pub theme: ThemeMode,
    /// 外觀「自動（跟隨系統）」
    pub theme_follows_system: bool,
    /// 是否鎖定位置
    pub locked: bool,
    /// 是否暫時隱藏全部小工具
    pub hidden_all: bool,
    /// 是否啟用 macOS Sonoma 前景自動淡化行為
    pub sonoma_fade: bool,
    /// 「強調色：跟隨系統」（`false` 為固定 DeskKit 藍；`FP-23`）
    pub accent_follows_system: bool,
    /// 「更新速度」：系統數字多久採集一次
    pub update_rate: UpdateRate,
    /// 是否要求依多螢幕重新排列
    pub reset_layout: bool,
    /// 各小工具獨立更新結果（各自寫回獨立設定檔 `configs/<widget-id>.toml`）
    pub widgets: Vec<ManagerWidgetUpdate>,
    /// 各小工具待執行的專屬動作
    pub triggered_actions: Vec<ManagerActionTrigger>,
    /// 使用者要求移除的小工具套件 ID 清單（可在 20 秒內「復原」：獨立安裝者先移到待刪除位置，
    /// 逾時才真正刪除並清除其資料；內建者的檔案留著，可在「更多小工具」重新安裝）
    pub uninstall_widget_ids: Vec<String>,
    /// 使用者在「更多小工具」按下「安裝」的內建套件 ID：只回到小工具庫，不放到桌面上
    pub install_bundled_ids: Vec<String>,
    /// 要在桌面上「再加入一個」的小工具（`FP-30`）：宿主配置新的實例鍵
    pub add_instances: Vec<ManagerInstanceAdd>,
    /// 更新後的全域小工具色調自訂設定
    pub widget_tone: WidgetToneConfig,
    /// 更新後的使用者自訂小工具類別清單
    pub custom_categories: Vec<CustomCategory>,
    /// 更新後的全域小工具自訂字族名稱（空字串代表系統預設）
    pub widget_font: String,
    /// 使用者調整後的管理中心視窗大小（非最大化狀態之 DIP `(寬, 高)`，供持久化還原，對應 B1）
    pub window_size_dip: Option<(u32, u32)>,
    /// 小工具庫選的卡片尺寸，下次開啟時沿用
    pub shelf_size: WidgetSize,
    /// 「堆疊」群組的變更（`FP-70`；一次性，宿主依序排入堆疊操作佇列）
    pub stack_edits: Vec<ManagerStackEdit>,
    /// 列在小工具設定頁的全域設定（鍵以 [`SHARED_FIELD_PREFIX`] 開頭）
    pub shared_settings: BTreeMap<String, String>,
}

/// 管理中心向桌面宿主發出的即時事件（設定變更或背景影格推進）。
#[derive(Debug)]
pub enum ManagerHostEvent<'a> {
    /// 使用者在管理中心即時變更主題、開關、尺寸、細項設定或安裝/移除套件
    LiveChange(&'a ManagerCenterResult),
    /// 滑桿拖曳期間的純記憶體色調即時預覽（零磁碟 I/O、零 `on_config_changed`、零佈局存檔，僅重繪受影響卡片）
    TonePreview {
        /// 全域小工具色調
        global: WidgetToneConfig,
        /// 單一小工具覆寫更新 `(widget_id, tone_override)`；全域拖曳時為 `None`
        widget_override: Option<(String, Option<WidgetToneConfig>)>,
    },
    /// 管理中心開啟期間的背景桌面影格推進（持續執行拖移落點預覽、磁吸自動歸位、彈簧滑移、懸停與遙測更新）
    DesktopTick,
    /// 管理中心完全擋住的桌面範圍（螢幕像素：左、上、右、下），在 [`Self::DesktopTick`] 之前更新；
    /// 視窗在移動、變淡、切到背景或關閉時為 `None`
    Covers(Option<(i32, i32, i32, i32)>),
    /// 詢問桌面上發生、管理中心要跟上的事（右鍵選單的動作、堆疊變更、卡片要求開啟設定頁）。每個影格在
    /// [`Self::DesktopTick`] 之後詢問，管理中心送出下一次變更前一定已經跟上
    PollDesktopRequest {
        /// 現在可以切換頁面；否則宿主保留 [`ManagerDesktopRequest::focus`]，下次再給
        can_switch: bool,
        /// 宿主填入
        request: &'a mut ManagerDesktopRequest,
    },
    /// 向宿主索取目前桌布的摘要（沒有桌布時為 `0`）；改變時所有縮圖重畫一次
    BackdropSignature(&'a mut u64),
    /// 套件清單改變（安裝、移除或還原）後向宿主索取最新狀態；宿主把新的輸入填入此欄位
    Refresh(&'a mut Option<ManagerCenterInput>),
    /// 每次即時變更後向宿主索取「已啟用卻未顯示」的小工具與原因（套件 ID → 原因）
    QueryNotes(&'a mut BTreeMap<String, String>),
    /// 定期向宿主索取桌面上目前的堆疊（`FP-90`）。第一個值為管理中心看過的清單版本：宿主只在版本
    /// 不同時填入（沒變時不複製內容）；有尚未套用的堆疊變更時保持 `None`
    QueryStacks(u64, &'a mut Option<ManagerStacksUpdate>),
    /// 查詢宿主背景工作（安裝、匯出診斷包）的狀態；宿主在完成時於 UI 執行緒套用結果後回報 `Finished`
    PollTask(&'a mut ManagerTaskStatus),
    /// 使用者切換「登入時自動啟動」；宿主寫入登錄檔後讀回實際狀態填入 `result`（失敗時保持 `None`）
    SetAutostart {
        /// 使用者要求的狀態
        enable: bool,
        /// 宿主讀回的實際狀態
        result: &'a mut Option<AutostartView>,
    },
    /// 使用者已選擇診斷包存放資料夾；宿主於背景匯出，若啟動失敗將訊息填入 `error` 以狀態橫幅顯示
    ExportDiagnostics {
        /// 目標資料夾路徑
        dir: &'a Path,
        /// 啟動匯出失敗時的白話錯誤訊息
        error: &'a mut Option<String>,
    },
    /// 使用者選了套件資料夾：宿主驗證、計算同意當下的雜湊並保留待安裝工作，把同意面板資料填入 `consent`；
    /// 驗證失敗時將白話原因填入 `error`（由管理中心橫幅呈現，不於回呼內彈出模態 `MessageBoxW`）
    ReviewInstall {
        /// 使用者選擇的資料夾，或 `.dkwidget` 單檔套件（`FP-33`；宿主解到暫存資料夾後走相同流程）
        dir: &'a Path,
        /// 同意面板資料
        consent: &'a mut Option<ConsentSummary>,
        /// 驗證失敗時的白話錯誤訊息
        error: &'a mut Option<String>,
    },
    /// 使用者在同意面板的選擇（`install = true` 安裝；`false` 取消）；無法啟動背景工作時將原因填入 `error`
    ConfirmInstall {
        /// 是否確認安裝
        install: bool,
        /// 啟動背景安裝失敗時的白話錯誤訊息
        error: &'a mut Option<String>,
    },
    /// 使用者關閉首次使用的歡迎說明
    DismissWelcome,
    /// 使用者關閉意外結束後的復原說明（`FP-18`）
    DismissRecoveryNotice,
    /// 開啟當機報告資料夾；資料夾不存在或開啟失敗時將白話原因填入 `error`
    OpenCrashReports {
        /// 開啟失敗時的提示訊息
        error: &'a mut Option<String>,
    },
    /// 離開安全模式：重新載入使用者安裝的第三方小工具
    ExitSafeMode,
    /// 每個影格詢問宿主是否有等待處理的結束或登出（`true` 時管理中心立即關閉、不播退場動畫，
    /// 讓宿主寫入資料並結束）
    ExitPending(&'a mut bool),
    /// 閒置時向宿主索取下一個桌面期限（毫秒，`None` 表示沒有；`FP-11`）與桌面是否暫停中
    IdleWait {
        /// 距離下一個桌面期限的毫秒數
        wait_ms: &'a mut Option<u32>,
        /// 桌面小工具全部暫停（隱藏、鎖定、睡眠）：系統對話框期間不必計時喚醒
        paused: &'a mut bool,
    },
    /// 開啟日誌資料夾；目錄尚未建立或開啟失敗時將白話原因填入 `error`
    OpenLogFolder {
        /// 開啟失敗時的提示訊息
        error: &'a mut Option<String>,
    },
    /// 開啟 Windows 的「啟動」設定頁（`ms-settings:startupapps`）
    OpenStartupSettings,
    /// 「通知」群組切換開關（`widget_id` 為 `None` 時是全域開關；`FP-34`）：宿主立即套用並寫入
    SetNotifications {
        /// 小工具（套件）ID；`None` = 「允許小工具傳送通知」
        widget_id: Option<&'a str>,
        /// 新狀態
        enabled: bool,
    },
    /// 開啟 Windows 的通知設定頁（`ms-settings:notifications`）
    OpenNotificationSettings,
    /// 重試載入失敗的小工具
    RetryWidget(&'a str),
    /// 打開解除安裝的確認前詢問：這個小工具有哪些帳號內容會一併刪除（要先說明）
    AskUninstallFacts {
        /// 小工具（套件）ID
        widget_id: &'a str,
        /// 宿主填入的答案
        facts: &'a mut deskkit_common::widget_data::UninstallFacts,
    },
    /// 復原剛剛的移除
    UndoRemoval(&'a str),
    /// 系統外觀（深淺色、高對比）改變：宿主重新讀取並套用到桌面小工具，回填目前狀態
    SystemAppearance {
        /// Windows 應用程式模式是否為淺色
        light: &'a mut bool,
        /// 是否開啟高對比
        high_contrast: &'a mut bool,
    },
    /// 產生一張小工具縮圖（在 UI 執行緒分批呼叫，每批之間處理訊息）。宿主必須使用獨立的沙盒實例，
    /// 不得改動桌面上正在執行的實例；把結果填入 `result`
    RenderThumbnail(&'a mut ManagerThumbnailRequest),
    /// 從展示架把卡片拖到桌面（`T3.1`）：宿主處理分身、落點與放下後的交接，並回填目前狀態。
    /// `view` 維持預設值代表沒有進行中的拖移，管理中心隨即恢復
    GalleryDrag {
        /// 發生的事
        input: ManagerDragInput,
        /// 宿主回填的目前狀態
        view: &'a mut ManagerDragView,
    },
    /// 一輪縮圖全部完成（開啟時與每次設定改變後各一次），供宿主記錄量測結果
    ThumbnailsSettled(ManagerThumbnailStats),
    /// 使用者點選「匯入字型…」並選取本機檔案後，由宿主驗證匯入，結果填入 `outcome`
    ImportFont {
        /// 使用者選取的字型檔路徑
        path: &'a Path,
        /// 匯入結果
        outcome: &'a mut Option<Result<ImportedFontEntry, String>>,
    },
    /// 使用者要求移除已匯入字型檔（宿主暫存移除以供復原並重載字型集合後回填 `removed`）
    RemoveFont {
        /// `fonts/` 目錄下的純檔名
        file_name: &'a str,
        /// 是否成功暫存移除
        removed: &'a mut bool,
    },
    /// 復原剛移除的字型檔（宿主自暫存還原並重載字型集合後回填 `restored`）
    UndoRemoveFont {
        /// `fonts/` 目錄下的純檔名
        file_name: &'a str,
        /// 是否成功還原
        restored: &'a mut bool,
    },
    /// 復原剛剛執行的「重新排列小工具」，將全部小工具移回重排前的螢幕與位置
    UndoResetLayout,
    /// 開啟經安全驗證的外部 `https://` 連結（例如精選開源字型官方下載頁）
    OpenExternalUrl(&'a str),
    /// 在應用程式內下載精選開源字型並以固定 SHA-256 校驗後自動匯入（背景執行，不阻塞 UI，對應 C8）
    DownloadRecommendedFont {
        /// 對應 `RECOMMENDED_OPEN_SOURCE_FONTS` 的索引
        index: usize,
        /// 啟動結果（`Ok(())` = 背景下載已開始，由 `PollTask` 回報完成；`Err` = 立即顯示錯誤橫幅）
        started: &'a mut Result<(), String>,
    },
    /// 定期向宿主查詢軟體更新列（`FP-24`）。第一個值為管理中心看過的版本號：宿主只在不同時填入
    QueryUpdate(u64, &'a mut Option<ManagerUpdateView>),
    /// 使用者按下更新列的按鈕或切換「自動檢查更新」（宿主在背景執行，結果經 `QueryUpdate` 回報）
    UpdateCommand(ManagerUpdateCommand),
    /// 定期向宿主查詢「更多小工具」的社群區塊
    QueryCommunity {
        /// 管理中心看過的版本：宿主只在版本不同時填入
        known: u64,
        /// 社群區塊正在畫面上：宿主可以更新清單與下載預覽圖（使用者同意連線之後）
        visible: bool,
        /// 新的內容
        fresh: &'a mut Option<ManagerCommunity>,
    },
    /// 使用者在社群區塊的操作（連線、安裝、停止、自動檢查；結果以下次 `QueryCommunity` 回報）
    CommunityCommand(CommunityCommand),
    /// 詢問宿主是否有待處理的 `.dkwidget` 安裝要求（`deskkit-app --install`，`FP-33`）；有時填入檔案路徑，
    /// 管理中心切到「系統」並走與「安裝套件檔…」相同的同意流程
    PollInstallRequest(&'a mut Option<PathBuf>),
    /// 詢問宿主是否要求顯示「軟體更新」（系統匣「檢查更新…」或點擊更新通知）；為真時切到「系統」並捲到該卡片
    PollShowUpdates(&'a mut bool),
    /// 定期向宿主索取「情境」清單（`R-27`）。第一個值為管理中心看過的版本：宿主只在版本不同時填入
    QueryScenes(u64, &'a mut Option<ManagerScenesView>),
    /// 使用者對情境的操作（切換、新增、改名、刪除、匯出、匯入與復原；結果以下次 `QueryScenes` 回報）
    SceneCommand(ManagerSceneCommand),
    /// 定期向宿主查詢帳號狀態。第一個值為管理中心看過的版本：宿主只在版本不同時填入（新版本, 內容）
    QueryAccounts(u64, &'a mut Option<(u64, ManagerAccountsView)>),
    /// 定期向宿主索取 `options_from` 的選項。第一個值為管理中心看過的版本：宿主只在版本不同時填入
    /// （新版本, 內容）
    QueryHostOptions(
        u64,
        &'a mut Option<(u64, Vec<deskkit_common::host_options::HostOptionList>)>,
    ),
    /// 使用者對帳號的操作（登入、取消、立即更新、登出；結果以下次 `QueryAccounts` 回報）
    AccountCommand(ManagerAccountCommand),
    /// 向宿主查詢家庭頁的內容。第一個值：這一頁沒有顯示時為 `None`，否則為看過的版本（還沒看過為
    /// `Some(None)`）；宿主只在版本不同時填入（新版本, 內容）
    QueryHome(Option<Option<u64>>, &'a mut Option<(u64, ManagerHomeView)>),
    /// 使用者對家庭裝置與場景的操作；不能接受時由宿主填入原因
    HomeCommand(ManagerHomeCommand, &'a mut Option<String>),
    /// 裝置電量設定頁「列出偵測到的裝置」：讀取同廠牌、但不認得或對不上的裝置並複製到剪貼簿；
    /// 填入複製了幾部，讀不到或無法複製時留空
    CopyDeviceList(&'a mut Option<usize>),
    /// 將文字寫入系統剪貼簿（單一小工具設定頁「複製識別碼」）
    CopyToClipboard(String),
}

/// 桌面要管理中心跟上的事（[`ManagerHostEvent::PollDesktopRequest`]）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagerDesktopRequest {
    /// 桌面上的小工具或它們的尺寸改變了：重新索取清單
    pub refresh: bool,
    /// 剛從桌面的右鍵選單移除的小工具（實例鍵）：提供與在管理中心移除時相同的「復原」
    pub removed: Option<String>,
    /// 管理中心的「復原」已經沒有意義（例如同一個實例鍵又被使用）
    pub drop_undo: bool,
    /// 切到這個小工具的設定頁（實例鍵、[`MANAGER_FOCUS_APPEARANCE`] 或 [`MANAGER_FOCUS_SCENES`]）
    pub focus: Option<String>,
    /// 把視窗帶到前景
    pub raise: bool,
}

/// 移除後可「復原」的時間（提示列至少顯示這麼久，讓使用者有時間看到並反應）。
pub const UNDO_REMOVAL_WINDOW: Duration = Duration::from_secs(20);

/// 管理中心外部原生對話框與即時套用回呼（所有修改無需按下套用即刻同步桌面，全由宿主透過標準介面提供）。
///
/// 原生模態檔案／資料夾挑選器皆與 `on_event` 分離，使管理中心得以於 `WndProc` 外執行並在期間維持桌面小工具運作。
pub struct ManagerHostCallbacks<'a> {
    /// 彈出原生 Windows 資料夾選擇器以挑選小工具套件目錄（帶入父視窗代碼確保模態鎖定）
    pub pick_package_folder: &'a mut dyn FnMut(isize) -> Option<PathBuf>,
    /// 彈出原生 Windows 檔案選擇器以挑選 `.dkwidget` 單檔套件（`FP-33`；帶入父視窗代碼）
    pub pick_package_file: &'a mut dyn FnMut(isize) -> Option<PathBuf>,
    /// 彈出原生 Windows 檔案選擇器以挑選 `.ttf`/`.otf`/`.ttc` 字型檔（帶入父視窗代碼）
    pub pick_font_file: &'a mut dyn FnMut(isize) -> Option<PathBuf>,
    /// 清單設定「選擇檔案…」「選擇資料夾…」：以 `(擁有者 HWND, 是否選資料夾)` 開啟系統選擇器；取消回傳 `None`
    pub pick_link_target: &'a mut dyn FnMut(isize, bool) -> Option<PathBuf>,
    /// 彈出原生 Windows 資料夾選擇器以挑選診斷包存放位置（帶入父視窗代碼確保模態鎖定）
    pub pick_export_folder: &'a mut dyn FnMut(isize) -> Option<PathBuf>,
    /// 彈出原生 Windows「另存新檔」（`true`，匯出版面）或「開啟」（`false`，匯入版面）對話框（`R-27`）
    pub pick_layout_file: &'a mut dyn FnMut(isize, bool) -> Option<PathBuf>,
    /// 處理管理中心即時變更與桌面背景影格推進（`DesktopTick` 回傳 `true` 表示有拖移或彈簧動畫進行中）
    pub on_event: &'a mut dyn FnMut(ManagerHostEvent<'_>) -> bool,
}

pub use device_notes::{RECEIVER_KEY, TRY_UNVERIFIED_KEY};
pub use notify_ui::{ManagerNotifyRow, ManagerNotifySystem, ManagerNotifyView};
pub use scene_ui::{
    ManagerImportChoice, ManagerImportPrompt, ManagerSceneCommand, ManagerSceneMessage,
    ManagerSceneRow, ManagerScenesView,
};
pub use shared_fields::SHARED_FIELD_PREFIX;
pub use stack_ui::{
    ManagerStackEdit, ManagerStackMember, ManagerStackNotice, ManagerStackNoticeKind,
    ManagerStackUndo, ManagerStackView, ManagerStacksUpdate,
};

/// 互動命中區域識別碼。
#[derive(Debug, Clone, PartialEq, Eq)]
enum HitId {
    /// 可收合群組標題：點擊展開／收合該群組（漸進式揭露）
    ToggleGroup(CollapsibleGroup),
    CloseButton,
    MinimizeButton,
    MaximizeButton,
    NavTab(usize),
    ThemeSeg(usize),
    /// 「強調色」分段（0 跟隨系統、1 DeskKit 藍；`FP-23`）
    AccentSeg(usize),
    /// 「更新速度」分段（順序同 [`UpdateRate::ALL`]）
    UpdateRateSeg(usize),
    ToggleLocked,
    ToggleHidden,
    ToggleSonomaFade,
    ToggleAutostart,
    BtnResetLayout,
    BtnInstallPackage,
    /// 「安裝套件檔…」（`.dkwidget`，`FP-33`）
    BtnInstallPackageFile,
    /// 軟體更新列的按鈕（`FP-24`）
    UpdateAction,
    /// 軟體更新列的文字按鈕（「略過此版本」「版本說明」）
    UpdateLink(usize),
    /// 「自動檢查更新」開關
    ToggleAutoUpdate,
    BtnExportDiagnostics,
    /// 設定頁開頭的「加入桌面」（目前不在桌面上的小工具）
    WidgetShow(usize),
    /// 設定頁開頭的「複製此實例」
    WidgetDuplicate(usize),
    /// 設定頁開頭的「從桌面移除」
    WidgetRemove(usize),
    /// 側邊欄列上的「複製此實例」
    SidebarDuplicate(usize),
    /// 側邊欄列上的「從桌面移除」
    SidebarRemove(usize),
    WidgetSizeSeg(usize, usize),
    /// 設定頁的「小／中／大」
    WidgetSizeLevel(usize, size_picker::SizeLevel),
    ConfigBool(usize, String),
    ConfigChoice(usize, String, usize),
    /// 選項較多的設定：開啟下拉選單 `(小工具索引, 設定鍵)`
    ConfigDropdown(usize, String),
    /// 開啟中選單的第 n 列
    MenuItem(usize),
    /// 開啟中選單的底板（項目以外的留白；不做任何事）
    MenuPanel,
    /// 開啟中選單以外的區域：關閉選單，不觸發底下的控制項
    MenuBackdrop,
    ConfigNumberDec(usize, String),
    ConfigNumberInc(usize, String),
    ConfigTextEdit(usize, String),
    /// 帳號清單的控制項 `(小工具索引, 控制項)`
    Account(usize, accounts::AccountHit),
    /// 家庭頁的控制項 `(小工具索引, 控制項)`
    Home(usize, home_ui::HomeHit),
    /// 清單設定的控制項 `(小工具索引, 設定鍵, 控制項)`
    List(usize, String, list_field::ListHit),
    /// 列內文字編輯：切換機密欄位的顯示／遮罩狀態
    InlineEditReveal,
    /// 列內文字編輯：儲存目前輸入內容
    InlineEditCommit,
    /// 列內文字編輯：取消並關閉列內編輯
    InlineEditCancel,
    WidgetAction(usize, usize),
    /// 裝置電量設定頁中沒有讀到的裝置
    Device(usize, device_notes::DeviceHit),
    WidgetUninstall(usize),
    WelcomeDismiss,
    /// 復原提示卡片：「知道了」
    RecoveryDismiss,
    /// 復原提示卡片：「顯示報告」（開啟當機紀錄資料夾）
    RecoveryOpenReports,
    /// 安全模式提示卡片：「全部重新啟用」第三方小工具
    RecoveryExitSafeMode,
    /// 安全模式卡片「逐一載入…」：前往「系統」
    RecoveryReviewWidgets,
    /// 安全模式：載入可疑小工具以外的其餘暫停中小工具
    RecoveryLoadOthers,
    RetryWidget(usize),
    /// 載入失敗列的「重新安裝…」（開啟資料夾選擇器）
    ReinstallWidget(usize),
    OpenLogFolder,
    OpenStartupSettings,
    UndoRemoval,
    /// 復原剛刪除的自訂類別與其小工具指派
    UndoCategoryDelete,
    /// 復原剛移除的字型檔與先前套用該字型的設定
    UndoFontRemove,
    /// 復原剛執行的「重新排列小工具」
    UndoResetLayout,
    ConsentInstall,
    ConsentCancel,
    /// 展示架上一種內容的一列 `(小工具, 模式)`：展開或收合
    ShelfFold(usize, Option<String>),
    /// 「全部展開／全部收合」
    ShelfFoldAll,
    /// 搜尋時列出或收起一種內容不符合的樣式 `(小工具, 模式)`
    ShelfOthers(usize, Option<String>),
    /// 「更多小工具」一列的「安裝」（[`ManagerUiState::entry`] 的索引）
    ShelfInstall(usize),
    /// 社群說明卡片的按鈕（「連線並瀏覽」或「重試」）
    CommunityConnect,
    /// 離線提示的「重試」
    CommunityRetry,
    /// 展開後的一個連結 `(小工具, 第幾列資訊)`
    CommunityLink(usize, usize),
    /// 「自動檢查社群小工具」
    ToggleCommunityCheck,
    /// 展開後一張卡片上小工具的畫面 `(小工具, 樣子, 尺寸)`：可以拖到桌面
    ShelfCard(usize, WidgetLook, WidgetSize),
    /// 「+ 加入」：以該樣子與尺寸在桌面上放一個 `(小工具, 樣子, 尺寸)`
    ShelfAdd(usize, WidgetLook, WidgetSize),
    /// 展示架整頁共用的尺寸（同一級的形狀）
    ShelfSize(WidgetSize),
    /// 展示架的「小／中／大」
    ShelfSizeLevel(size_picker::SizeLevel),
    /// 小工具庫的搜尋欄（原生 `EDIT` 子視窗位於其上）
    GallerySearch,
    /// 精選色盤圓點 `(目標, 色盤索引)`
    ToneSwatch(ToneTarget, usize),
    /// 色調滑桿 `(目標, 滑桿種類)`
    ToneSlider(ToneTarget, ToneSliderKind),
    /// 卡片陰影開關
    ToneShadow(ToneTarget),
    /// 還原預設色調
    ToneReset(ToneTarget),
    /// 單一小工具色調來源切換 `(小工具索引, 0 = 跟隨全域 / 1 = 自訂)`
    WidgetToneMode(usize, usize),
    /// 側邊欄視圖切換 `(0 = 桌面中 / 1 = 小工具庫)`
    SidebarView(usize),
    /// 側邊欄「小工具庫」的類別列：展示架只列出該類別（類別識別鍵）
    ShelfCategory(String),
    /// 類別列右端的箭頭：只展開或收合它底下的內容，不換清單（類別識別鍵）
    ShelfTree(String),
    /// 側邊欄「小工具庫」的內容列：展示架只列出這一種內容
    ShelfContent(gallery::ContentId),
    /// 小工具庫「+ 新增類別」按鈕
    GalleryAddCategory,
    /// 單一小工具設定頁標題列「ⓘ」：開啟／關閉套件資訊 Popover
    WidgetInfoToggle(usize),
    /// 套件資訊 Popover 內「複製識別碼」按鈕
    WidgetInfoCopyId(usize),
    /// 套件資訊 Popover 開啟時點擊面板以外區域：關閉 Popover
    WidgetInfoDismiss,
    /// 單一小工具設定頁「進階設定」列：展開／收合較少用的設定
    WidgetAdvancedToggle(usize),
    /// 單一小工具設定頁「外觀與字型」揭密列：展開／收合卡片外觀設定
    WidgetAppearanceToggle(usize),
    /// 「套件與診斷」重新命名自訂類別
    RenameCustomCategory(String),
    /// 「系統」刪除自訂類別
    DeleteCustomCategory(String),
    /// 全域小工具字型選擇（空字串 = 系統預設）
    GlobalFont(String),
    /// 匯入本機 `.ttf` / `.otf` / `.ttc` 字型檔
    ImportFontFile,
    /// 刪除已匯入字型檔（參數為安全純檔名）
    RemoveImportedFont(String),
    /// 展開／收合「取得更多字型…」精選開源字型下載清單
    ToggleFontLinks,
    /// 開啟精選開源字型官方下載連結（索引對應 `RECOMMENDED_OPEN_SOURCE_FONTS`）
    OpenRecommendedFont(usize),
    /// 單一小工具字型來源切換 `(小工具索引, 0 = 跟隨全域 / 1 = 自訂)`
    WidgetFontMode(usize, usize),
    /// 單一小工具指定字族 `(小工具索引, 字族名稱；空字串 = 系統預設)`
    WidgetFont(usize, String),
    /// 「堆疊」群組：成員上移 `(堆疊, 成員)`（`FP-70`）
    StackMoveUp(usize, usize),
    /// 「堆疊」群組：成員下移 `(堆疊, 成員)`
    StackMoveDown(usize, usize),
    /// 「堆疊」群組：顯示在最上面 `(堆疊, 成員)`
    StackShowOnTop(usize, usize),
    /// 「堆疊」群組：自動輪替開關
    StackAutoRotate(usize),
    /// 「堆疊」群組：解散堆疊
    StackDissolve(usize),
    /// 「堆疊」群組：「已解散堆疊 · 復原」
    StackUndo,
    /// 「情境」群組：切換到第 n 個情境（`R-27`）
    SceneSwitch(usize),
    /// 「情境」群組：重新命名第 n 個情境
    SceneRename(usize),
    /// 「情境」群組：刪除第 n 個情境
    SceneDelete(usize),
    /// 「情境」群組：新增情境（把目前的桌面存成情境）
    SceneAdd,
    /// 「情境」群組：匯出版面…
    SceneExport,
    /// 「情境」群組：匯入版面…
    SceneImport,
    /// 匯入工作表的按鈕
    SceneSheet(ManagerImportChoice),
    /// 刪除情境或匯入後的「復原」
    SceneUndo,
    /// 復原剛從清單設定移除的項目
    UndoListItem,
    /// 「通知」群組：允許小工具傳送通知（`FP-34`）
    NotifyGlobal,
    /// 「通知」群組：單一小工具的開關（`ui.notify.rows` 的索引）
    NotifyWidget(usize),
    /// 「通知」群組：開啟 Windows 通知設定
    OpenNotifySettings,
}

/// 剛解除安裝、仍可復原的小工具。
#[derive(Debug, Clone)]
struct PendingUndo {
    widget_id: String,
    name: String,
    origin_tab: usize,
    left_origin: bool,
    until: Instant,
    /// 時限一到就收起，停在原分頁也一樣：解除安裝的資料那時真的會刪除，不能還說可以復原
    ends_on_time: bool,
}

impl PendingUndo {
    /// 時限已過，宿主不再保留可以復原的資料。
    fn is_over(&self, now: Instant) -> bool {
        self.ends_on_time && now >= self.until
    }
}

/// 復原橫幅到期判斷（A8）：停留於原分頁期間永不自動消失；離開原分頁後至少保留 `UNDO_REMOVAL_WINDOW`（20 秒）。
#[must_use]
fn should_expire_undo(
    origin_tab: usize,
    left_origin: bool,
    until: Instant,
    active_tab: usize,
    now: Instant,
) -> bool {
    now >= until && (left_origin || active_tab != origin_tab)
}

/// 所有復原狀態到期後：只收回伴隨該筆復原的橫幅——其後若已有其他動作改寫了
/// `status_banner`，就保留新橫幅；來源記錄與復原狀態一起清除。
fn clear_expired_undo_banner(ui: &mut ManagerUiState) {
    if ui.status_banner.as_deref() == ui.undo_banner.as_deref() {
        ui.status_banner = None;
    }
    ui.undo_banner = None;
}

/// 重新整理期間保留的進行中互動狀態（同意面板捲動、按壓追蹤、拖曳中的滑桿、列內改名）：
/// `refresh_from_host` 重建 `ManagerUiState` 前取出、重建後原樣還原，避免進行中的操作被重置。
struct TransientInteraction {
    consent_scroll: f32,
    press: PressTracker,
    dragging_slider: Option<(ToneTarget, ToneSliderKind, D2D_RECT_F)>,
    slider_dirty: bool,
    inline_edit: Option<InlineEditState>,
    list_edit: Option<list_field::ListEdit>,
    drag_hint: shelf_drag::DragHint,
}

fn take_transient_interaction(ui: &mut ManagerUiState) -> TransientInteraction {
    TransientInteraction {
        consent_scroll: ui.consent_scroll,
        press: std::mem::take(&mut ui.press),
        dragging_slider: ui.dragging_slider.take(),
        slider_dirty: ui.slider_dirty,
        inline_edit: ui.inline_edit.take(),
        list_edit: ui.list_edit.take(),
        drag_hint: ui.drag_hint,
    }
}

impl TransientInteraction {
    /// 小工具清單改變後，指向某一列的操作改指向同一個實例；它不在清單裡了就結束操作。
    fn rebase(mut self, rows: &RowMap) -> Self {
        if rows.unchanged() {
            return self;
        }
        self.press = PressTracker::default();
        if let Some(mut edit) = self.inline_edit.take() {
            let row = if edit.scene.is_some() {
                Some(edit.w_idx)
            } else {
                rows.row(edit.w_idx)
            };
            if let Some(row) = row {
                edit.w_idx = row;
                self.inline_edit = Some(edit);
            }
        }
        if let Some((ToneTarget::Widget(old), kind, track)) = self.dragging_slider {
            self.dragging_slider = rows
                .row(old)
                .map(|row| (ToneTarget::Widget(row), kind, track));
        }
        self
    }
}

/// 重新整理前後，每一列小工具的對應（以實例鍵為準）。
struct RowMap(Vec<Option<usize>>);

impl RowMap {
    fn between(old: &[ManagerWidgetEntry], new: &[ManagerWidgetEntry]) -> Self {
        Self(
            old.iter()
                .map(|o| new.iter().position(|n| n.instance_key == o.instance_key))
                .collect(),
        )
    }

    fn unchanged(&self) -> bool {
        self.0.iter().enumerate().all(|(i, row)| *row == Some(i))
    }

    fn row(&self, old: usize) -> Option<usize> {
        self.0.get(old).copied().flatten()
    }

    /// 鍵盤焦點的鍵（`nav:<分頁>`、`w<列>:…`）改指向同一個實例；它不在了就沒有焦點。
    fn focus_key(&self, key: &str) -> Option<String> {
        if let Some(tab) = key
            .strip_prefix("nav:")
            .and_then(|t| t.parse::<usize>().ok())
        {
            return match tab.checked_sub(MANAGER_FIRST_WIDGET_TAB) {
                Some(old) => self
                    .row(old)
                    .map(|row| format!("nav:{}", row + MANAGER_FIRST_WIDGET_TAB)),
                None => Some(key.to_string()),
            };
        }
        let row = key
            .strip_prefix('w')
            .and_then(|rest| rest.split_once(':'))
            .and_then(|(n, rest)| Some((n.parse::<usize>().ok()?, rest)));
        match row {
            Some((old, rest)) => self.row(old).map(|row| format!("w{row}:{rest}")),
            None => Some(key.to_string()),
        }
    }
}

fn restore_transient_interaction(ui: &mut ManagerUiState, interaction: TransientInteraction) {
    ui.consent_scroll = interaction.consent_scroll;
    ui.press = interaction.press;
    ui.dragging_slider = interaction.dragging_slider;
    ui.slider_dirty = interaction.slider_dirty;
    ui.inline_edit = interaction.inline_edit;
    ui.list_edit = interaction.list_edit;
    ui.drag_hint = interaction.drag_hint;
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

    /// 直接到位（減少動態時取代彈簧過渡）。
    const fn snap(&mut self) {
        self.current = self.target;
        self.velocity = 0.0;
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

/// 減少動態時，開關與復原卡片淡出改用的彈簧角頻率（約 80 ms 內到位，不再是明顯的滑動）。
const REDUCED_MOTION_OMEGA: f32 = 60.0;

/// 減少動態時仍保留短暫過渡（不直接跳到位）的彈簧：復原卡片的淡出／收合。
fn keeps_short_motion(key: &str) -> bool {
    key == RECOVERY_SPRING || key == RECOVERY_HEIGHT_SPRING
}

/// 計算系統固定區分頁（`0..MANAGER_FIRST_WIDGET_TAB`）的邏輯 Y 座標。
#[allow(clippy::cast_precision_loss)]
fn sidebar_sys_y(tab: usize) -> f32 {
    SIDEBAR_NAV_TOP + (tab.min(MANAGER_FIRST_WIDGET_TAB - 1) as f32) * SIDEBAR_ROW_PITCH
}

/// 小工具分頁（`>= MANAGER_FIRST_WIDGET_TAB`）在側邊欄清單內相對於清單頂部的未捲動 Y 座標
/// （渲染時直接減去 `sidebar_scroll`，杜絕捲動慢半拍）。清單依「顯示中／未顯示」分組排序，位置由 `layout` 決定。
fn sidebar_widget_local_y(layout: &SidebarLayout, tab: usize) -> f32 {
    layout
        .widget_y(tab.saturating_sub(MANAGER_FIRST_WIDGET_TAB))
        .unwrap_or(0.0)
}

/// 側邊欄清單的版面：「桌面中」依類別分組列出已啟用實例（名稱依 Windows 繁中語系排序）、
/// 「小工具庫」列 `shelf`。兩個視圖的類別與順序相同。
fn build_sidebar_layout(
    widgets: &[ManagerWidgetEntry],
    view: gallery::SidebarView,
    tree: &[gallery::SidebarRow],
    custom: &[CustomCategory],
) -> SidebarLayout {
    let entries: Vec<gallery::SidebarEntry<'_>> = widgets
        .iter()
        .map(|w| gallery::SidebarEntry {
            name: &w.manifest.widget.name,
            index: w.instance_index,
            enabled: w.enabled,
            instance_key: &w.instance_key,
            category: ia::shelf_category_of(&w.category_id, custom),
            mode: gallery::instance_mode(&w.manifest, &w.config_values)
                .and_then(|mode| {
                    gallery::shelf_modes(&w.manifest)
                        .iter()
                        .position(|(value, _)| *value == mode)
                })
                .unwrap_or_default(),
        })
        .collect();
    // 「桌面中」不看展示架有沒有列出「未分類」（改名前的舊套件不在展示架上，桌面上仍可能有）
    let categories: Vec<String> = ia::shelf_categories(custom, true)
        .into_iter()
        .map(|row| row.id)
        .collect();
    SidebarLayout::build(
        &entries,
        view,
        &categories,
        tree,
        &collate::compare_display_names,
    )
}

/// 類別屬於套件：改了其中一個實例的類別，同套件的其他實例一起改（`FP-30`）。
fn set_package_category(widgets: &mut [ManagerWidgetEntry], w_idx: usize, cat_id: &str) {
    let Some(package) = widgets.get(w_idx).map(|w| w.manifest.widget.id.clone()) else {
        return;
    };
    for w in widgets
        .iter_mut()
        .filter(|w| w.manifest.widget.id == package)
    {
        cat_id.clone_into(&mut w.category_id);
    }
}

/// 移除額外實例時原分頁跟著消失：復原列改以落腳的分頁為原分頁（停留期間不會自動消失）。
fn rebase_instance_undo(mut undo: PendingUndo, tab: usize) -> PendingUndo {
    if undo
        .widget_id
        .contains(deskkit_common::instance::INSTANCE_SEPARATOR)
    {
        undo.origin_tab = tab;
    }
    undo
}

/// 安全模式暫停中的小工具，每個套件一列（取該套件第一個已啟用的實例，第一個實例已移除時取其他實例）。
fn paused_package_rows(
    widgets: &[ManagerWidgetEntry],
    keep: impl Fn(&ManagerWidgetEntry) -> bool,
) -> Vec<usize> {
    let mut seen: Vec<&str> = Vec::new();
    let mut rows = Vec::new();
    for (i, e) in widgets.iter().enumerate() {
        if e.safe_mode_paused
            && e.enabled
            && keep(e)
            && !seen.contains(&e.manifest.widget.id.as_str())
        {
            seen.push(e.manifest.widget.id.as_str());
            rows.push(i);
        }
    }
    rows
}

/// 同一小工具已佔用的實例數（第一個的位置永遠保留；與桌面右鍵選單同一規則，`FP-30`）。
fn instance_count(ui: &ManagerUiState, package_id: &str) -> usize {
    deskkit_common::slots_in_use(
        ui.widgets
            .iter()
            .filter(|w| w.enabled)
            .map(|w| w.instance_key.as_str()),
        package_id,
    )
}

/// 展示架列出的套件：官方依家族順序，其餘依顯示名稱（Windows 繁中語系排序）。加入桌面後位置不變。
///
/// 每個套件只列一次（第一個實例）；整併後改名的舊官方套件不列（[`gallery::listed_on_shelf`]）。
fn gallery_name_order(widgets: &[ManagerWidgetEntry]) -> Vec<usize> {
    let names: Vec<&str> = widgets
        .iter()
        .map(|w| w.manifest.widget.name.as_str())
        .collect();
    let mut order: Vec<usize> = gallery::sorted_by_name(&names, &collate::compare_display_names)
        .into_iter()
        .filter(|&i| {
            widgets.get(i).is_some_and(|w| {
                w.is_primary_instance() && gallery::listed_on_shelf(&w.manifest.widget.id)
            })
        })
        .collect();
    order.sort_by_key(|&i| {
        let id = widgets.get(i).map(|w| w.manifest.widget.id.as_str());
        gallery::shelf_rank(id.unwrap_or_default())
    });
    order
}

/// 「更多小工具」的順序：沒裝過的在前，移除過的在後，各自依名稱。
fn more_order(available: &[ManagerAvailableWidget]) -> Vec<ManagerAvailableWidget> {
    let mut sorted = available.to_vec();
    let name = |more: &ManagerAvailableWidget| more.entry.manifest.widget.name.clone();
    sorted.sort_by(|a, b| {
        let by_name = collate::compare_display_names(&name(a), &name(b));
        a.removed.cmp(&b.removed).then(by_name)
    });
    sorted
}

/// 不在官方目錄裡的套件：依套件 ID 的用詞選一個圖示。官方小工具的圖示見 [`instances::entry_icon`]。
fn third_party_icon(widget_id: &str) -> &'static str {
    const WORDS: &[(&str, &str)] = &[
        ("calendar", "calendar"),
        ("launcher", "app_grid"),
        ("countdown", "hourglass"),
        ("progress", "progress"),
        ("gpu", "gpu"),
        ("memory", "ram"),
        ("process", "processes"),
        ("stocks", "stocks"),
        ("battery", "battery"),
        ("device", "devices"),
        ("clock", "clock"),
        ("network", "wifi"),
        ("notes", "checklist"),
        ("todo", "checklist"),
        ("pomodoro", "tomato"),
        ("alarm", "bell"),
        ("timer", "timer"),
        ("stopwatch", "stopwatch"),
        ("album", "photo"),
        ("home", "home"),
        ("photo", "photo"),
        ("audio", "speaker"),
        ("storage", "drive"),
        ("disk", "drive"),
        ("weather", "cloud_sun"),
        ("media", "music"),
        ("music", "music"),
        ("system", "cpu"),
        ("cpu", "cpu"),
    ];
    WORDS
        .iter()
        .find(|(word, _)| widget_id.contains(word))
        .map_or("spark", |(_, icon)| icon)
}

/// 剛刪除、可一鍵復原的自訂類別與原本歸屬的小工具 ID 清單。
#[derive(Debug, Clone)]
struct PendingCategoryUndo {
    category: CustomCategory,
    affected_widget_ids: Vec<String>,
    origin_tab: usize,
    left_origin: bool,
    until: Instant,
}

/// 剛移除、可一鍵復原的匯入字型與原本套用的設定快照（B5）。
#[derive(Debug, Clone)]
struct PendingFontUndo {
    entry: ImportedFontEntry,
    prev_global_font: String,
    prev_widget_overrides: Vec<(String, Option<String>)>,
    origin_tab: usize,
    left_origin: bool,
    until: Instant,
}

/// 剛執行的「重新排列小工具」，可一鍵復原為原本的桌面卡片配置（A9）。
#[derive(Debug, Clone, Copy)]
struct PendingLayoutUndo {
    origin_tab: usize,
    left_origin: bool,
    until: Instant,
}

/// 單一小工具設定列內的就地文字編輯狀態（A3）。
#[derive(Debug, Clone)]
struct InlineEditState {
    w_idx: usize,
    key: String,
    sensitive: bool,
    revealed: bool,
    draft: String,
    /// 本幀繪製之輸入框 DIP 範圍（供原生分層 `EDIT` 子視窗定位）
    field_rect: Option<crate::focus::FocusRect>,
    /// 正在列內改名的情境 ID（`R-27`；此時 `w_idx`／`key` 不使用）
    scene: Option<String>,
}

/// 需呼叫系統模態檔案／資料夾／輸入對話框的延遲工作（於 `WndProc` 外執行，避免重入別名並維持桌面小工具運作，對應 A1）。
#[derive(Debug, Clone)]
enum PendingModal {
    InstallPackage,
    /// 「安裝套件檔…」：開啟 `.dkwidget` 檔案選擇器
    InstallPackageFile,
    /// 直接審閱一個路徑（拖放的套件檔、`--install` 收件匣的要求）
    ReviewPath(PathBuf),
    ImportFont,
    ExportDiagnostics,
    AddCategory {
        assign_widget: Option<usize>,
    },
    RenameCategory {
        cat_id: String,
    },
    ActionPrompt {
        w_idx: usize,
        action: Box<WidgetActionDecl>,
    },
    /// 清單設定：選擇檔案或資料夾填入「目標」
    PickListTarget {
        folder: bool,
    },
    /// 帳號清單：選擇官方程式的檔案
    PickProgram {
        w_idx: usize,
        service: Option<String>,
    },
    /// 資料夾設定（`presentation = "folder"`）：選好後直接寫入
    PickConfigFolder {
        w_idx: usize,
        key: String,
    },
    /// 新增情境：輸入名稱（預填不重複的預設名稱）
    AddScene {
        name: String,
    },
    /// 匯出（`save = true`）或匯入版面的系統檔案對話框
    PickLayout {
        save: bool,
    },
}

/// 管理中心執行期互動與動畫狀態。
#[allow(clippy::struct_excessive_bools)]
struct ManagerUiState {
    active_tab: usize,
    /// 實際使用的主題（決定管理中心配色；由下面四個欄位計算）
    theme: ThemeMode,
    /// 使用者手動選擇的主題
    preferred_theme: ThemeMode,
    theme_follows_system: bool,
    system_light: bool,
    system_high_contrast: bool,
    /// 注入的高對比系統色（`None` = 讀取系統）
    hc_palette: Option<HighContrastPalette>,
    show_welcome: bool,
    /// 小工具庫頂端的復原或安全模式提示
    recovery_notice: Option<ManagerRecoveryNotice>,
    /// 復原提示正在播放關閉的收合動畫（結束後清除 `recovery_notice`）
    recovery_dismissing: bool,
    /// 收合動畫期間凍結的安全模式卡片資訊（見 `begin_recovery_dismiss`）
    recovery_progress_frozen: Option<SafeModeProgress>,
    /// 顯示中的安裝同意面板
    consent: Option<ManagerConsentView>,
    /// 同意面板權限清單的捲動位移（DIP）
    consent_scroll: f32,
    /// 同意面板權限清單可捲動的最大值（由繪製結果回填）
    consent_scroll_max: f32,
    /// 剛移除、仍可復原的小工具
    undo: Option<PendingUndo>,
    /// 剛刪除、仍可復原的自訂類別
    undo_category: Option<PendingCategoryUndo>,
    /// 剛移除、仍可復原的已匯入字型
    undo_font: Option<PendingFontUndo>,
    /// 剛執行的「重新排列小工具」復原視窗
    undo_layout: Option<PendingLayoutUndo>,
    /// 剛從清單設定移除、可一鍵復原的項目
    undo_list: Option<list_field::PendingListUndo>,
    /// 「情境」群組、匯入工作表與它們的「復原」（`R-27`）
    scenes: scene_ui::SceneUiState,
    /// 設定頁的「帳號」清單
    accounts: accounts::AccountUi,
    /// 家庭小工具的裝置與場景
    home: home_ui::HomeUi,
    /// 由宿主提供的下拉選項
    host_options: host_options::HostOptions,
    locked: bool,
    hidden_all: bool,
    sonoma_fade: bool,
    /// 強調色跟隨 Windows（否則固定 DeskKit 藍；`FP-23`）
    accent_follows_system: bool,
    update_rate: UpdateRate,
    reset_layout: bool,
    topology_summary: String,
    health_summary: String,
    wireless_summary: String,
    widgets: Vec<ManagerWidgetEntry>,
    triggered_actions: Vec<ManagerActionTrigger>,
    uninstall_widget_ids: Vec<String>,
    install_bundled_ids: Vec<String>,
    /// 展示架「加入」的待送出要求（`FP-30`）
    add_instances: Vec<ManagerInstanceAdd>,
    /// 桌面上的 Smart Stack（`FP-70`；操作後先就地更新）
    stacks: Vec<ManagerStackView>,
    /// 「堆疊」群組待送出的變更
    stack_edits: Vec<ManagerStackEdit>,
    /// 「已解散堆疊 · 復原」橫幅的到期時間
    stack_banner: Option<stack_ui::StackUndoBanner>,
    /// 已顯示過「已解散堆疊 · 復原」的操作（同一個只顯示一次）
    stack_banner_seen: stack_ui::BannerSeen,
    /// 看過的「堆疊」清單版本（`QueryStacks`）
    stacks_revision: u64,
    /// 「通知」群組（`FP-34`；切換後先就地更新）
    notify: ManagerNotifyView,
    /// 上一次按「加入」的時間與卡片（同一張連按兩下只算一次）
    last_instance_add: Option<(Instant, HitId)>,
    /// 「更多小工具」列出的項目：沒裝過的在前，再依名稱（索引見 [`Self::entry`]）
    available: Vec<ManagerAvailableWidget>,
    /// 「更多小工具」的社群區塊
    community: ManagerCommunity,
    /// 每個社群小工具展開後說明的高度，以及量的時候的版本與寬度
    community_heights: ((u64, u32), Vec<f32>),
    autostart: AutostartView,
    /// 宿主背景工作進行中時的說明；期間停用安裝與匯出按鈕
    busy_task: Option<String>,
    status_banner: Option<String>,
    /// 伴隨目前這筆復原的橫幅文字：復原到期時只有 `status_banner` 仍是這段文字才收回，
    /// 避免誤收其後其他動作寫入的橫幅。
    undo_banner: Option<String>,
    /// 剛安裝完成的回饋（說明列的綠色勾號、標出新的那一列）
    install_feedback: Option<InstallFeedback>,
    /// 「關於 DeskKit」顯示的版本（只有預覽會指定）
    about_version: Option<String>,
    /// 「軟體更新」卡片切換狀態前的內容（交叉淡入淡出時畫在下層）
    update_prev: Option<ManagerUpdateView>,
    /// 新內容的不透明度（0 → 1）
    update_fade: SpringVal,
    /// 狀態列的高度（約 200 ms 緩動到新的高度）；`update_height_ready` 為假時直接採用目標值
    update_height: SpringVal,
    update_height_ready: bool,
    /// 進度條的填滿比例（每個影格向目標緩動）
    update_progress: SpringVal,
    /// 這個影格畫了轉圈或不定進度條（只有看得到時才持續重畫）
    activity_visible: bool,
    /// 轉圈動畫的起點
    activity_epoch: Instant,
    /// 目前分頁內容的總高度（由繪製結果回填，用來決定可捲動範圍）
    content_extent: f32,

    sidebar_scroll: SpringVal,
    content_scroll: SpringVal,

    // macOS Sequoia 彈簧動畫與轉場狀態
    entrance: SpringVal,
    content_alpha: SpringVal,
    content_slide_y: SpringVal,
    sidebar_sys_pill_y: SpringVal,
    sidebar_widget_pill_y: SpringVal,
    theme_seg_x: SpringVal,
    accent_seg_x: SpringVal,
    rate_seg_x: SpringVal,
    toggle_locked_anim: SpringVal,
    toggle_hidden_anim: SpringVal,
    toggle_sonoma_anim: SpringVal,
    toggle_autostart_anim: SpringVal,
    toggle_auto_update_anim: SpringVal,
    /// 軟體更新列（`FP-24`）
    update: ManagerUpdateView,
    /// 下一次繪製時捲到「軟體更新」卡片
    scroll_to_updates: bool,
    /// 下一次繪製時捲到「情境」群組
    scroll_to_scenes: bool,
    /// 動態鍵值動畫表（涵蓋所有小工具開關、尺寸分段滑塊與各小工具獨立設定開關/分段）
    springs: HashMap<String, SpringVal>,

    hovered: Option<HitId>,
    /// 按下滑鼠時所在的控制項（放開前顯示按下狀態；放開在同一控制項上才觸發）
    press: PressTracker,
    hits: Vec<HitZone>,
    /// 顯示中但停用的控制項（不接受點擊；鍵盤跳過，螢幕閱讀器讀得到「已停用」）
    inert_hits: Vec<HitZone>,
    /// 繪製時記錄的資訊文字（操作結果訊息、同意面板內容），提供給螢幕閱讀器
    info_zones: Vec<a11y::InfoZone>,
    /// 最近一次繪製後的無障礙項目（鍵盤焦點與 UI Automation 共用）
    a11y_items: Vec<a11y::A11yItem>,
    /// 鍵盤焦點
    focus: crate::focus::FocusState<String>,
    /// 視窗是否在前景（不在前景時不畫焦點環）
    window_active: bool,
    /// 同意面板權限清單的可見高度（由繪製結果回填）
    consent_list_view: f32,
    last_frame: Instant,
    animating: bool,
    /// 側邊欄小工具清單的版面（分組小標與排序）
    sidebar: SidebarLayout,
    /// 「桌面中」每一列的名稱與分辨文字（與 `sidebar` 同時更新）
    sidebar_labels: HashMap<usize, instances::RowLabel>,
    /// 展示架列出的套件（依名稱）
    gallery_order: Vec<usize>,
    /// 小工具庫搜尋欄的內容
    gallery_query: String,
    /// 縮圖快取（CPU 端）
    thumbs: ThumbCache,
    /// 已上傳到 GPU 的縮圖位圖（與 `thumbs` 同鍵；管理中心關閉時一併釋放）
    thumb_bitmaps: HashMap<ThumbKey, windows::Win32::Graphics::Direct2D::ID2D1Bitmap1>,
    /// 這一幀需要的縮圖（繪製時回填；可見的優先產生）
    thumb_wants: Vec<ThumbWant>,
    /// Windows 的「透明效果」是否開啟（關閉時卡片一律不透明，「玻璃」底下會說明）
    system_transparency: bool,
    /// 卡片背後的桌布與系統透明效果改變過幾次（縮圖快取鍵的一部分）
    thumb_backdrop: gallery_runtime::BackdropEpoch,
    /// 縮圖的執行期進度：宿主背景讀取中的、淡入中的與每格時間預算（`FP-15`）
    thumb_progress: gallery_runtime::ThumbProgress,
    /// 滑鼠停在展示架卡片上時的傾斜（`T2.3`）
    shelf_tilt: card_tilt::ShelfTilt,
    /// 最近一次繪製的內容（局部重畫用）
    frame: retained::FrameNotes,
    /// 擋住桌面卡片的狀態
    cover: cover::CoverState,
    /// 搜尋欄文字區在視窗中的範圍（DIP；小工具庫分頁以外為 `None`，原生 `EDIT` 子視窗據此定位）
    search_rect: Option<crate::focus::FocusRect>,
    /// 原生搜尋欄目前是否擁有鍵盤焦點
    search_focused: bool,
    /// 實機視窗中原生搜尋欄的視窗代碼（0 = 沒有：離屏預覽由繪製端自行畫出文字；UI Automation 以此代管原生欄位）
    search_hwnd: isize,
    /// 可捲動清單的上緣（小工具庫：搜尋欄下方；其他分頁為 0）：清單內的控制項在此之上不接受點擊
    list_clip_top: f32,
    /// DIP → 實體像素倍率（決定縮圖的像素密度）
    dpi_scale: f32,
    /// 最近一次繪製是否使用側邊欄材質（原生搜尋欄的配色與繪製一致）
    material: bool,
    /// 全域小工具色調設定
    widget_tone: WidgetToneConfig,
    /// 正在拖曳中的色調滑桿 `(目標, 種類, 軌道矩形)`
    dragging_slider: Option<(ToneTarget, ToneSliderKind, D2D_RECT_F)>,
    /// 拖曳滑桿期間是否已修改色調（放開滑鼠／放開按鍵時才寫檔持久化一次）
    slider_dirty: bool,
    /// 從展示架拖移小工具時的呈現方式
    drag_hint: shelf_drag::DragHint,
    /// 本次尚未送出給宿主的設定異動套件 ID 清單（避免純色調／開關更新掃描 21 份 TOML）
    config_dirty_widgets: HashSet<String>,
    /// 本幀繪製的所有色調滑桿精確軌道矩形（供點擊與拖曳換算數值）
    slider_tracks: HashMap<(ToneTarget, ToneSliderKind), D2D_RECT_F>,
    /// 側邊欄視圖（桌面中／小工具庫）
    sidebar_view: gallery::SidebarView,
    /// 側邊欄已對應過的頁面 `(實例鍵, 在不在桌面上)`；見 [`ManagerUiState::follow_page`]
    sidebar_page: Option<(String, bool)>,
    /// 上次繪製的展示架清單：沒有捲動時離可視上緣的距離與寬度（換尺寸時據此保留捲動位置）
    shelf_view: Option<(f32, f32)>,
    /// 展示架算好的清單
    shelf_cache: RefCell<gallery_paint::ShelfCache>,
    /// 展示架的類別、尺寸與打開中的內容
    shelf: gallery::ShelfState,
    /// 目前開啟套件資訊 Popover 的小工具索引（`None` = 未開啟）
    info_popover: Option<usize>,
    /// 已展開「外觀與字型」揭密列的小工具索引集合
    disclosed: HashSet<usize>,
    /// 已展開「進階設定」的小工具（實例鍵；見 [`session_advanced_open`]）
    advanced_open: HashSet<String>,
    /// 開啟中的下拉選單
    menu: Option<MenuPopover>,
    /// 使用者自訂的小工具類別清單
    custom_categories: Vec<CustomCategory>,
    /// 全域小工具字族名稱（空字串 = 系統預設）
    widget_font: String,
    /// 使用者已匯入字型清單
    imported_fonts: Vec<ImportedFontEntry>,
    /// 使用者字型庫路徑
    fonts_dir: Option<PathBuf>,
    /// 管理中心即時字樣預覽快取 `(已匯入字型簽章, FontSystem)`
    specimen_fonts: Option<(String, FontSystem)>,
    /// 「小工具字型」卡片底部的「取得更多字型…」是否展開（預設收合，對應 B4）
    font_links_expanded: bool,
    /// 可收合群組的收合狀態（跨重新整理保留；預設情境／堆疊／通知收合）
    collapsed: CollapsedGroups,
    /// 目前作用中的列內就地文字編輯狀態（對應 A3）
    inline_edit: Option<InlineEditState>,
    /// 清單設定進行中的新增或編輯
    list_edit: Option<list_field::ListEdit>,
    /// 選中、可以前後移動的膠囊
    list_pick: Option<list_field::ListPick>,
    /// 實機視窗中原生列內文字編輯欄的視窗代碼（0 = 離屏預覽模式）
    inline_hwnd: isize,
    /// 原生列內 `EDIT` 本幀是否處於可見狀態（被捲出視區隱藏時改由 Direct2D 補繪內容避免空白框，對應 P0-3）
    inline_visible: bool,
    /// 本幀浮動底部提示／復原膠囊的邊界（用於攔截膠囊文字區指標事件，避免穿透誤觸底層列，對應 P1-R2-1）
    floating_toast_rect: Option<D2D_RECT_F>,
    /// 本幀標題列的邊界（內容捲動後才有）：攔截點擊，不會按到捲到底下的控制項（P1-1）
    title_bar_rect: Option<D2D_RECT_F>,
    /// 目前管理中心視窗寬度（DIP，可縮放，對應 B1）
    window_width_dip: f32,
    /// 目前管理中心視窗高度（DIP，可縮放，對應 B1）
    window_height_dip: f32,
    /// 管理中心目前是否處於最大化狀態（最大化時隱藏外陰影並取消圓角）
    window_maximized: bool,
    /// 最近一次非最大化狀態下的視窗大小（DIP），供關閉或還原時持久化記憶
    restored_window_dip: (f32, f32),
    /// 使用者選的視窗大小（DIP；寫入設定檔）。文字大小放大後夾進工作區的大小只影響本次視窗，
    /// 不會覆寫這個值，文字大小調回來時視窗回到原本的大小
    preferred_window_dip: (f32, f32),
    /// 目前的捲動是鍵盤移動焦點造成的（減少動態時直接到位；滑鼠滾輪的平滑捲動不受影響）
    keyboard_scrolling: bool,
}

/// 按下／放開的點擊判定（與 macOS 相同：按下時顯示按下狀態，放開在同一個控制項上才觸發；
/// 按住拖出控制項時按下狀態消失，拖回來又出現，在外面放開不觸發）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PressTracker {
    /// 按下時所在的控制項
    pressed: Option<HitId>,
    /// 游標目前是否仍在按下的控制項上（決定是否顯示按下狀態）
    inside: bool,
}

impl PressTracker {
    /// 滑鼠按下：`hit` 為按下位置的控制項；回傳是否已進入按下狀態（需擷取滑鼠）。
    fn press(&mut self, hit: Option<HitId>) -> bool {
        if let Some(id) = hit {
            self.pressed = Some(id);
            self.inside = true;
            true
        } else {
            *self = Self::default();
            false
        }
    }

    /// 按住移動：回傳按下狀態的顯示是否改變（需要重繪）。
    fn moved(&mut self, hit: Option<&HitId>) -> bool {
        let Some(pressed) = &self.pressed else {
            return false;
        };
        let inside = hit == Some(pressed);
        let changed = inside != self.inside;
        self.inside = inside;
        changed
    }

    /// 滑鼠放開：放開位置仍是按下的同一個控制項才回傳它（觸發），否則取消。
    fn release(&mut self, hit: Option<&HitId>) -> Option<HitId> {
        let pressed = self.pressed.take();
        self.inside = false;
        pressed.filter(|id| hit == Some(id))
    }

    /// 失去滑鼠擷取（例如切換視窗）：取消按下，不觸發。
    fn cancel(&mut self) -> bool {
        let had = self.pressed.is_some();
        *self = Self::default();
        had
    }

    /// 目前要顯示按下狀態的控制項。
    fn shown(&self) -> Option<&HitId> {
        self.pressed.as_ref().filter(|_| self.inside)
    }
}

/// 各小工具開關、尺寸與設定控制項的初始彈簧值。
fn initial_widget_springs(widgets: &[ManagerWidgetEntry]) -> HashMap<String, SpringVal> {
    let mut springs = HashMap::with_capacity(32);
    for (i, entry) in widgets.iter().enumerate() {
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
                    springs.insert(
                        format!("cfg:{i}:{}", field.key),
                        SpringVal::new(choice_segment(field, val)),
                    );
                }
                ConfigFieldType::Text | ConfigFieldType::Number => {}
            }
        }
    }
    springs
}

impl ManagerUiState {
    fn from_input(input: &ManagerCenterInput, animate_entrance: bool, initial_tab: usize) -> Self {
        let mut ui = Self::initial(input, animate_entrance, initial_tab);
        if ui.follow_page() {
            ui.rebuild_sidebar();
        }
        if input.initial_widget_id.as_deref() == Some(MANAGER_FOCUS_SCENES) {
            ui.reveal_scenes();
        }
        ui
    }

    #[allow(clippy::too_many_lines)]
    fn initial(input: &ManagerCenterInput, animate_entrance: bool, initial_tab: usize) -> Self {
        let mut entrance = SpringVal::new(if animate_entrance { 0.0 } else { 1.0 });
        entrance.set(1.0);

        let (init_win_w, init_win_h) = clamp_manager_window_dip(input.window_size_dip);
        let max_tab = MANAGER_FIRST_WIDGET_TAB - 1 + input.widgets.len();
        let tab = initial_tab.min(max_tab);
        let springs = initial_widget_springs(&input.widgets);
        let sidebar = build_sidebar_layout(
            &input.widgets,
            gallery::SidebarView::OnDesktop,
            &[],
            &input.custom_categories,
        );
        let effective = resolve_effective_theme(
            input.theme_follows_system,
            input.theme,
            input.system_light,
            input.system_high_contrast,
        );
        Self {
            active_tab: tab,
            theme: effective,
            preferred_theme: input.theme,
            theme_follows_system: input.theme_follows_system,
            system_light: input.system_light,
            system_high_contrast: input.system_high_contrast,
            hc_palette: input.high_contrast_palette,
            show_welcome: input.show_welcome,
            recovery_notice: input.recovery_notice.clone(),
            recovery_dismissing: false,
            recovery_progress_frozen: None,
            consent: input.pending_consent.clone(),
            consent_scroll: 0.0,
            consent_scroll_max: 0.0,
            undo: None,
            undo_category: None,
            undo_font: None,
            undo_layout: None,
            undo_list: None,
            scenes: scene_ui::SceneUiState::default(),
            accounts: accounts::AccountUi::default(),
            home: home_ui::HomeUi::default(),
            host_options: host_options::HostOptions::default(),
            locked: input.locked,
            hidden_all: input.hidden_all,
            sonoma_fade: input.sonoma_fade,
            accent_follows_system: input.accent_follows_system,
            update_rate: input.update_rate,
            reset_layout: false,
            topology_summary: input.topology_summary.clone(),
            health_summary: input.health_summary.clone(),
            wireless_summary: input.wireless_summary.clone(),
            widgets: input.widgets.clone(),
            triggered_actions: Vec::new(),
            uninstall_widget_ids: Vec::new(),
            install_bundled_ids: Vec::new(),
            add_instances: Vec::new(),
            stacks: {
                let mut stacks = input.stacks.clone();
                instances::name_stack_members(&input.widgets, &mut stacks);
                stacks
            },
            notify: input.notify.clone(),
            stack_edits: Vec::new(),
            stack_banner: input.stack_undo.as_ref().map(|u| {
                stack_ui::StackUndoBanner::for_undo(
                    u,
                    &mut stack_ui::BannerSeen::default(),
                    Instant::now(),
                )
            }),
            stack_banner_seen: stack_ui::BannerSeen::with_undo(input.stack_undo.as_ref()),
            stacks_revision: 0,
            last_instance_add: None,
            available: more_order(&input.available),
            community: input.community.clone().ordered(),
            community_heights: ((0, 0), Vec::new()),
            autostart: input.autostart.clone(),
            busy_task: None,
            status_banner: None,
            undo_banner: None,
            install_feedback: None,
            about_version: None,
            update_prev: None,
            update_fade: SpringVal::new(1.0),
            update_height: SpringVal::new(0.0),
            update_height_ready: false,
            update_progress: SpringVal::new(
                input
                    .update
                    .progress
                    .as_ref()
                    .map_or(0.0, |p| f32::from(p.permille.min(1000)) / 1000.0),
            ),
            activity_visible: false,
            activity_epoch: Instant::now(),
            content_extent: 0.0,
            sidebar_scroll: SpringVal::new(0.0),
            content_scroll: SpringVal::new(0.0),
            entrance,
            content_alpha: SpringVal::new(1.0),
            content_slide_y: SpringVal::new(0.0),
            sidebar_sys_pill_y: SpringVal::new(sidebar_sys_y(tab)),
            sidebar_widget_pill_y: SpringVal::new(sidebar_widget_local_y(&sidebar, tab)),
            #[allow(clippy::cast_precision_loss)]
            theme_seg_x: SpringVal::new(
                theme_to_seg_index(input.theme_follows_system, input.theme) as f32,
            ),
            accent_seg_x: SpringVal::new(accent_to_seg_index(input.accent_follows_system)),
            rate_seg_x: SpringVal::new(update_rate_ui::position(input.update_rate)),
            toggle_locked_anim: SpringVal::new(if input.locked { 1.0 } else { 0.0 }),
            toggle_hidden_anim: SpringVal::new(if input.hidden_all { 1.0 } else { 0.0 }),
            toggle_sonoma_anim: SpringVal::new(if input.sonoma_fade { 1.0 } else { 0.0 }),
            toggle_autostart_anim: SpringVal::new(if input.autostart.enabled { 1.0 } else { 0.0 }),
            toggle_auto_update_anim: SpringVal::new(if input.update.auto_check {
                1.0
            } else {
                0.0
            }),
            update: input.update.clone(),
            scroll_to_updates: false,
            scroll_to_scenes: false,
            springs,
            hovered: None,
            press: PressTracker::default(),
            hits: Vec::with_capacity(48),
            inert_hits: Vec::new(),
            info_zones: Vec::new(),
            a11y_items: Vec::new(),
            // 開啟管理中心時焦點預設落在目前作用中的側邊欄分頁（焦點環維持隱藏，按下鍵盤才顯現）
            focus: {
                let mut focus = crate::focus::FocusState::default();
                focus.set(Some(format!("nav:{tab}")));
                focus
            },
            window_active: true,
            consent_list_view: 0.0,
            last_frame: Instant::now(),
            animating: animate_entrance,
            gallery_order: gallery_name_order(&input.widgets),
            sidebar_labels: instances::row_labels(&input.widgets, &sidebar),
            sidebar,
            gallery_query: String::new(),
            thumbs: ThumbCache::default(),
            thumb_bitmaps: HashMap::new(),
            thumb_wants: Vec::new(),
            system_transparency: deskkit_common::system_prefs::current().transparency,
            thumb_backdrop: gallery_runtime::BackdropEpoch::default(),
            thumb_progress: gallery_runtime::ThumbProgress::default(),
            shelf_tilt: card_tilt::ShelfTilt::default(),
            frame: retained::FrameNotes::default(),
            cover: cover::CoverState::default(),
            search_rect: None,
            search_focused: false,
            search_hwnd: 0,
            list_clip_top: 0.0,
            dpi_scale: 1.0,
            material: false,
            widget_tone: input.widget_tone.sanitized(),
            dragging_slider: None,
            slider_dirty: false,
            drag_hint: shelf_drag::DragHint::None,
            config_dirty_widgets: HashSet::new(),
            slider_tracks: HashMap::new(),
            sidebar_view: gallery::SidebarView::default(),
            sidebar_page: None,
            shelf_view: None,
            shelf_cache: RefCell::default(),
            shelf: gallery::ShelfState {
                size: input.shelf_size.unwrap_or(WidgetSize::Medium4x2),
                ..gallery::ShelfState::default()
            },
            info_popover: None,
            disclosed: HashSet::new(),
            advanced_open: session_advanced_open(),
            menu: None,
            custom_categories: input.custom_categories.clone(),
            widget_font: sanitize_font_family(&input.widget_font),
            imported_fonts: input.imported_fonts.clone(),
            fonts_dir: input.fonts_dir.clone(),
            specimen_fonts: None,
            font_links_expanded: false,
            collapsed: CollapsedGroups::new(),
            inline_edit: None,
            list_edit: None,
            list_pick: None,
            inline_hwnd: 0,
            inline_visible: false,
            floating_toast_rect: None,
            title_bar_rect: None,
            window_width_dip: init_win_w,
            window_height_dip: init_win_h,
            window_maximized: false,
            restored_window_dip: (init_win_w, init_win_h),
            preferred_window_dip: (init_win_w, init_win_h),
            keyboard_scrolling: false,
        }
    }

    /// 側邊欄小工具清單目前的可見高度（DIP，隨視窗縮放動態調整）。
    fn sidebar_list_view_h(&self) -> f32 {
        (self.window_height_dip - SIDEBAR_LIST_BOTTOM_INSET - SIDEBAR_LIST_TOP).max(60.0)
    }

    /// 側邊欄跟著開啟中的小工具頁面：不在桌面上時「桌面中」沒有它的列，改看「小工具庫」並標出
    /// 它的類別；剛加回桌面時回到「桌面中」。頁面沒有變時不動，使用者自己切換的視圖會留著。
    /// 換了視圖時回傳 `true`（呼叫端要重新排列側邊欄）。
    fn follow_page(&mut self) -> bool {
        let page = self
            .active_tab
            .checked_sub(MANAGER_FIRST_WIDGET_TAB)
            .and_then(|i| self.widgets.get(i))
            .map(|e| (e.instance_key.clone(), e.enabled));
        if page == self.sidebar_page {
            return false;
        }
        let view = match (&page, &self.sidebar_page) {
            (Some((_, false)), _) => gallery::SidebarView::Library,
            (Some((key, true)), Some((before, false))) if key == before => {
                gallery::SidebarView::OnDesktop
            }
            _ => self.sidebar_view,
        };
        self.sidebar_page = page;
        if view == self.sidebar_view {
            return false;
        }
        self.sidebar_view = view;
        self.sidebar_scroll = SpringVal::new(0.0);
        true
    }

    /// 啟用狀態或視圖改變後重新排列側邊欄，選中列的底色跟著移到新位置。
    fn rebuild_sidebar(&mut self) {
        self.follow_page();
        let tree = gallery_paint::tree_rows(self);
        self.sidebar = build_sidebar_layout(
            &self.widgets,
            self.sidebar_view,
            &tree,
            &self.custom_categories,
        );
        self.sidebar_labels = instances::row_labels(&self.widgets, &self.sidebar);
        instances::name_stack_members(&self.widgets, &mut self.stacks);
        if self.active_tab >= MANAGER_FIRST_WIDGET_TAB {
            self.sidebar_widget_pill_y
                .set(sidebar_widget_local_y(&self.sidebar, self.active_tab));
            self.animating = true;
        }
    }

    /// 放入一張縮圖結果；被取代的舊縮圖連同 GPU 位圖一併釋放。
    fn store_thumbnail(&mut self, key: &ThumbKey, mut state: ThumbState) {
        // 同鍵重新產生（例如裝置重建）時舊位圖也要換掉
        self.thumb_bitmaps.remove(key);
        if let ThumbState::Ready(img) = &mut state
            && let Some(image) = img.image.take()
        {
            self.thumb_bitmaps.insert(key.clone(), image.bitmap);
        }
        for gone in self.thumbs.insert(key.clone(), state) {
            self.thumb_bitmaps.remove(&gone);
        }
        let wants = &self.thumb_wants;
        if !wants.is_empty() {
            let near = |k: &ThumbKey| k == key || wants.iter().any(|w| w.key == *k);
            for gone in self.thumbs.trim(gallery::THUMB_MEMORY_LIMIT, near) {
                self.thumb_bitmaps.remove(&gone);
            }
        }
    }

    /// 釋放全部縮圖（CPU 與 GPU）。
    fn release_thumbnails(&mut self) {
        self.thumbs.clear();
        self.thumb_bitmaps.clear();
        self.thumb_wants.clear();
        self.thumb_progress.clear();
        self.shelf_tilt.release();
    }

    /// GPU 裝置遺失：舊裝置上的位圖全部作廢，已上傳的縮圖重新向宿主要。
    fn drop_gpu_thumbnails(&mut self) {
        self.thumb_bitmaps.clear();
        self.shelf_tilt.renderer.release();
        let _ = self.thumbs.forget_uploaded();
    }

    /// 點 `(x, y)`（DIP）上的控制項：
    /// - 浮動底部提示／復原膠囊遮擋底層捲動列，只允許命中膠囊內的復原按鈕（避免穿透誤觸）；
    /// - 捲動後的標題列遮住底下的內容，只允許命中三顆視窗控制鈕（其餘空白處可拖曳視窗）；
    /// - 捲到小工具庫頁首（搜尋欄）底下的清單項目不接受點擊。
    fn hit_at(&self, x: f32, y: f32) -> Option<HitId> {
        if self.menu.is_some() {
            // 選單開啟中：只有選單接受指標，其他地方都是「關閉選單」
            return self.hits.iter().rev().find_map(|hz| {
                let inside = x >= hz.rect.left
                    && x <= hz.rect.right
                    && y >= hz.rect.top
                    && y <= hz.rect.bottom;
                let in_menu = matches!(
                    hz.id,
                    HitId::MenuItem(_) | HitId::MenuPanel | HitId::MenuBackdrop
                );
                (inside && in_menu).then(|| hz.id.clone())
            });
        }
        if self.consent.is_none() {
            if let Some(bar) = self.title_bar_rect {
                if x >= bar.left && x <= bar.right && y >= bar.top && y <= bar.bottom {
                    return self.hits.iter().rev().find_map(|hz| {
                        let inside = x >= hz.rect.left
                            && x <= hz.rect.right
                            && y >= hz.rect.top
                            && y <= hz.rect.bottom;
                        let is_chrome = matches!(
                            hz.id,
                            HitId::MinimizeButton | HitId::MaximizeButton | HitId::CloseButton
                        );
                        (inside && is_chrome).then(|| hz.id.clone())
                    });
                }
            }
            if let Some(toast) = self.floating_toast_rect {
                if x >= toast.left && x <= toast.right && y >= toast.top && y <= toast.bottom {
                    let undo_id = active_undo_hit(self)?;
                    return self.hits.iter().rev().find_map(|hz| {
                        let inside = x >= hz.rect.left
                            && x <= hz.rect.right
                            && y >= hz.rect.top
                            && y <= hz.rect.bottom;
                        (inside && hz.id == undo_id).then(|| hz.id.clone())
                    });
                }
            }
        }
        self.hits.iter().rev().find_map(|hz| {
            let inside =
                x >= hz.rect.left && x <= hz.rect.right && y >= hz.rect.top && y <= hz.rect.bottom;
            let covered = y < self.list_clip_top && self.in_gallery_list(&hz.id);
            (inside && !covered).then(|| hz.id.clone())
        })
    }

    /// 關閉選單並把焦點還給開啟它的控制項；有開啟中的選單時回傳 `true`。
    fn close_menu(&mut self) -> bool {
        let Some(menu) = self.menu.take() else {
            return false;
        };
        self.focus.set(Some(a11y::hit_key(&menu.anchor)));
        self.hovered = None;
        true
    }

    /// 選單目前反白的項目同時是鍵盤焦點。
    fn sync_menu_focus(&mut self) {
        if let Some(key) = self
            .menu
            .as_ref()
            .and_then(|m| m.highlighted.and_then(|i| m.item_key(i)))
        {
            self.focus.set(Some(key));
        }
    }

    /// 位於小工具庫可捲動清單內的控制項。
    fn in_gallery_list(&self, id: &HitId) -> bool {
        self.active_tab == MANAGER_TAB_GALLERY
            && matches!(
                id,
                HitId::ShelfFold(..)
                    | HitId::ShelfOthers(..)
                    | HitId::ShelfInstall(_)
                    | HitId::CommunityConnect
                    | HitId::CommunityRetry
                    | HitId::CommunityLink(..)
                    | HitId::ShelfCard(..)
                    | HitId::ShelfAdd(..)
                    | HitId::RetryWidget(_)
                    | HitId::ReinstallWidget(_)
                    | HitId::WidgetUninstall(_)
                    | HitId::WelcomeDismiss
                    | HitId::RecoveryDismiss
                    | HitId::RecoveryOpenReports
                    | HitId::RecoveryExitSafeMode
                    | HitId::RecoveryReviewWidgets
                    | HitId::RecoveryLoadOthers
            )
    }

    /// 是否還有需要產生的縮圖（只算看得見的與預先產生範圍內的）。
    fn thumbnails_outstanding(&self) -> bool {
        self.thumb_wants.iter().any(|want| {
            want.priority != gallery::ThumbPriority::Deferred && !self.thumbs.contains(&want.key)
        })
    }

    /// 搜尋字詞改變：上一次搜尋結果的收合狀態作廢。
    fn forget_search_folds(&mut self) {
        let scope = gallery_paint::SEARCH_SCOPE;
        self.shelf.folds.retain(|(list, _), _| list != scope);
        self.shelf.every_look.clear();
        self.springs
            .retain(|key, _| !key.starts_with(&format!("shelf:fold:{scope}:")));
    }

    fn spring_value(&self, key: &str, fallback: f32) -> f32 {
        self.springs.get(key).map_or(fallback, |s| s.current)
    }

    /// 依外觀偏好與系統狀態重新計算實際主題；有改變時回傳 `true`。
    fn recompute_theme(&mut self) -> bool {
        let next = resolve_effective_theme(
            self.theme_follows_system,
            self.preferred_theme,
            self.system_light,
            self.system_high_contrast,
        );
        let changed = next != self.theme;
        self.theme = next;
        changed
    }

    fn sync_targets(&mut self) {
        #[allow(clippy::cast_precision_loss)]
        self.theme_seg_x
            .set(theme_to_seg_index(self.theme_follows_system, self.preferred_theme) as f32);
        self.accent_seg_x
            .set(accent_to_seg_index(self.accent_follows_system));
        self.rate_seg_x
            .set(update_rate_ui::position(self.update_rate));
        self.toggle_locked_anim
            .set(if self.locked { 1.0 } else { 0.0 });
        self.toggle_hidden_anim
            .set(if self.hidden_all { 1.0 } else { 0.0 });
        self.toggle_sonoma_anim
            .set(if self.sonoma_fade { 1.0 } else { 0.0 });
        self.toggle_autostart_anim
            .set(if self.autostart.enabled { 1.0 } else { 0.0 });
        self.toggle_auto_update_anim
            .set(if self.update.auto_check { 1.0 } else { 0.0 });
        notify_ui::sync_springs(self);

        for (i, entry) in self.widgets.iter().enumerate() {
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

            let tone_mode = if entry.tone_override.is_some() {
                1.0
            } else {
                0.0
            };
            self.springs
                .entry(format!("w_tone_mode:{i}"))
                .or_insert_with(|| SpringVal::new(tone_mode))
                .set(tone_mode);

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
                        let target = choice_segment(field, val);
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

    /// 開始關閉復原提示：淡出後收合（`paint_recovery_card` 在動畫結束時清除提示）。
    fn begin_recovery_dismiss(&mut self) {
        if self.recovery_notice.is_none() || self.recovery_dismissing {
            return;
        }
        self.recovery_dismissing = true;
        // 收合期間凍結卡片內容：「全部載入」會立即清除各列的暫停狀態，卡片不應在淡出途中換成別的文案
        let suspect = match &self.recovery_notice {
            Some(ManagerRecoveryNotice::SafeMode { suspect, .. }) => suspect.clone(),
            _ => None,
        };
        self.recovery_progress_frozen = Some(safe_mode_progress(self, suspect.as_deref()));
        let mut spring = SpringVal::new(1.0);
        spring.set(0.0);
        self.springs.insert(RECOVERY_SPRING.to_string(), spring);
        self.animating = true;
    }

    /// 系統關閉「動畫效果」（`FP-23`）：頁面滑入、側邊欄選取膠囊、分段滑塊、開關圓鈕與卡片
    /// 收合全部直接到位；只保留淡入淡出（`entrance`／`content_alpha` 的透明度）與捲動。
    ///
    /// 開關圓鈕與復原卡片的淡出／收合不在此列：它們改以 [`REDUCED_MOTION_OMEGA`] 快速完成
    /// （約 80 ms），保留「狀態改變了」的回饋而不產生明顯位移。
    fn snap_motion(&mut self) {
        for spring in [
            &mut self.content_slide_y,
            &mut self.theme_seg_x,
            &mut self.accent_seg_x,
            &mut self.rate_seg_x,
        ] {
            spring.snap();
        }
        // 側邊欄膠囊的目標在這裡才確定（`step_animations` 之後才會 `set`），直接建在目標位置
        if self.active_tab < MANAGER_FIRST_WIDGET_TAB {
            self.sidebar_sys_pill_y = SpringVal::new(sidebar_sys_y(self.active_tab));
        } else {
            self.sidebar_widget_pill_y =
                SpringVal::new(sidebar_widget_local_y(&self.sidebar, self.active_tab));
        }
        for (key, spring) in &mut self.springs {
            if !keeps_short_motion(key) {
                spring.snap();
            }
        }
        if self.keyboard_scrolling {
            self.content_scroll.snap();
            self.sidebar_scroll.snap();
        }
    }

    fn step_animations(&mut self, now: Instant) -> bool {
        let dt = now
            .saturating_duration_since(self.last_frame)
            .as_secs_f32()
            .clamp(0.001, 0.06);
        self.last_frame = now;
        self.sync_targets();
        let reduce = deskkit_common::system_prefs::reduce_motion();
        if reduce {
            self.snap_motion();
        }
        let toggle_omega = if reduce { REDUCED_MOTION_OMEGA } else { 24.0 };

        let mut active = false;
        // 入場彈性 omega 與 [`crate::animator`] 的 `ENTRANCE_OMEGA` 一致（`DESIGN_SYSTEM` §12）
        active |= self.entrance.step(dt, 15.0);
        active |= self.content_alpha.step(dt, 22.0);
        active |= self.content_slide_y.step(dt, 24.0);
        let sidebar_scrolling = self.sidebar_scroll.step(dt, 28.0);
        active |= sidebar_scrolling;
        let scrolling = self.content_scroll.step(dt, 28.0) | sidebar_scrolling;
        self.keyboard_scrolling &= scrolling;
        if self.active_tab < MANAGER_FIRST_WIDGET_TAB {
            self.sidebar_sys_pill_y.set(sidebar_sys_y(self.active_tab));
            active |= self.sidebar_sys_pill_y.step(dt, 28.0);
        } else {
            self.sidebar_widget_pill_y
                .set(sidebar_widget_local_y(&self.sidebar, self.active_tab));
            active |= self.sidebar_widget_pill_y.step(dt, 28.0);
        }
        active |= self.theme_seg_x.step(dt, 24.0);
        active |= self.accent_seg_x.step(dt, 24.0);
        active |= self.rate_seg_x.step(dt, 24.0);
        active |= self.toggle_locked_anim.step(dt, toggle_omega);
        active |= self.toggle_hidden_anim.step(dt, toggle_omega);
        active |= self.toggle_sonoma_anim.step(dt, toggle_omega);
        active |= self.toggle_autostart_anim.step(dt, toggle_omega);
        active |= self.toggle_auto_update_anim.step(dt, toggle_omega);
        // 軟體更新卡片：高度約 200 ms、交叉淡入淡出、進度條緩動；轉圈只在畫面上看得到時持續重畫。
        // 減少動態時高度與復原列的收合相同，改為約 80 ms 的短彈簧（`FP-23`）
        active |= self.update_height.step(dt, toggle_omega);
        if !self.update_fade.step(dt, 22.0) && self.update_prev.is_some() {
            self.update_prev = None;
        }
        active |= self.update_prev.is_some();
        active |= self.update_progress.step(dt, 6.0);
        active |= std::mem::take(&mut self.activity_visible) && !crate::animator::reduce_motion();
        // 安裝完成的回饋：只在最後淡出的 1.5 秒、而且畫過時才逐格重畫；其餘時間由一次性的計時器喚醒
        if let Some(feedback) = &self.install_feedback {
            if now >= feedback.until {
                self.install_feedback = None;
                active = true;
            } else if feedback.painted
                && now >= feedback.fade_start()
                && !crate::animator::reduce_motion()
            {
                active = true;
            }
        }
        for (key, sp) in &mut self.springs {
            let omega = if keeps_short_motion(key) {
                toggle_omega
            } else {
                24.0
            };
            active |= sp.step(dt, omega);
        }
        if let Some(menu) = self.menu.as_mut() {
            if reduce {
                menu.anim.snap();
            }
            active |= menu.anim.step(dt, dropdown::OPEN_OMEGA);
        }
        // 以下三種可以局部重畫；其他動畫進行中（以及剛停下的那一格）整個重畫
        let calm = !active;
        self.frame.list_only = calm && self.frame.calm;
        self.frame.calm = calm;
        active |= scrolling;
        active |= self.thumb_progress.step_fades(now);
        let tilting = self.shelf_tilt.deck.advance(now).animating;
        active |= tilting;
        if scrolling || tilting {
            // 傾斜與捲動期間不更新資料，兩者停下來後再補
            self.thumb_progress.hold_refresh(now);
        }
        self.animating = active;
        active
    }

    /// 不需要逐格重畫、但之後某個時間點要再看一次（安裝完成回饋開始淡出或到期）。
    fn pending_wake(&self, now: Instant) -> Option<Duration> {
        let feedback = self.install_feedback.as_ref()?;
        let fade = feedback.fade_start();
        let at = if now < fade && !crate::animator::reduce_motion() {
            fade
        } else {
            feedback.until
        };
        Some(
            at.saturating_duration_since(now)
                .max(Duration::from_millis(16)),
        )
    }

    fn to_result(&self) -> ManagerCenterResult {
        // 允許全部停用：桌面上不顯示任何小工具是合法狀態（管理中心顯示空狀態說明）
        let mut shared_settings = BTreeMap::new();
        let mut updates: Vec<ManagerWidgetUpdate> = self
            .widgets
            .iter()
            .map(|w| ManagerWidgetUpdate {
                widget_id: w.instance_key.clone(),
                enabled: w.enabled,
                selected_size: w.selected_size,
                config_values: w.config_values.clone(),
                config_dirty: self.config_dirty_widgets.contains(&w.instance_key),
                tone_override: w.tone_override,
                category_id: w.category_id.clone(),
                font_override: w.font_override.clone(),
            })
            .collect();
        for update in &mut updates {
            shared_fields::take(&mut update.config_values, &mut shared_settings);
        }
        ManagerCenterResult {
            shared_settings,
            theme: self.preferred_theme,
            theme_follows_system: self.theme_follows_system,
            locked: self.locked,
            hidden_all: self.hidden_all,
            sonoma_fade: self.sonoma_fade,
            accent_follows_system: self.accent_follows_system,
            update_rate: self.update_rate,
            reset_layout: self.reset_layout,
            widgets: updates,
            triggered_actions: self.triggered_actions.clone(),
            uninstall_widget_ids: self.uninstall_widget_ids.clone(),
            install_bundled_ids: self.install_bundled_ids.clone(),
            add_instances: self.add_instances.clone(),
            stack_edits: self.stack_edits.clone(),
            widget_tone: self.widget_tone.sanitized(),
            custom_categories: self.custom_categories.clone(),
            widget_font: sanitize_font_family(&self.widget_font),
            window_size_dip: {
                let (rw, rh) = clamp_manager_window_dip(Some(self.preferred_window_dip));
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                Some((rw.round() as u32, rh.round() as u32))
            },
            shelf_size: self.shelf.size,
        }
    }
}

/// 依宿主回報的背景工作狀態決定：新的「進行中」說明、要顯示的訊息、是否需要重新索取小工具清單。
fn apply_task_status(
    current_busy: Option<&str>,
    status: ManagerTaskStatus,
) -> (Option<String>, Option<String>, bool) {
    match status {
        ManagerTaskStatus::Idle => (None, None, false),
        ManagerTaskStatus::Running(label) => {
            let banner = (current_busy != Some(label.as_str())).then(|| label.clone());
            (Some(label), banner, false)
        }
        ManagerTaskStatus::Finished {
            message,
            packages_changed,
        } => (None, Some(message), packages_changed),
        ManagerTaskStatus::Installed { message, .. } => (None, Some(message), true),
    }
}

/// 安裝完成的回饋顯示多久（`FP-33`）。
const INSTALL_FEEDBACK_FOR: Duration = Duration::from_secs(6);

/// 剛安裝完成的回饋：說明列的綠色勾號與「已安裝」清單中標出的那一列。
#[derive(Debug, Clone)]
struct InstallFeedback {
    message: String,
    widget_id: String,
    until: Instant,
    /// 畫過了（使用者看得到時才需要淡出動畫；看不到就只等時間到）
    painted: bool,
}

/// 安裝完成回饋最後淡出的時間。
const INSTALL_FEEDBACK_FADE: Duration = Duration::from_millis(1500);

impl InstallFeedback {
    fn new(message: String, widget_id: String, now: Instant) -> Self {
        Self {
            message,
            widget_id,
            until: now + INSTALL_FEEDBACK_FOR,
            painted: false,
        }
    }

    fn fade_start(&self) -> Instant {
        self.until
            .checked_sub(INSTALL_FEEDBACK_FADE)
            .unwrap_or(self.until)
    }

    /// 標示的強度：最後 1.5 秒淡出（減少動態效果時維持到時間到才消失）。
    fn strength(&self, now: Instant) -> f32 {
        let left = self.until.saturating_duration_since(now).as_secs_f32();
        if crate::animator::reduce_motion() {
            return if left > 0.0 { 1.0 } else { 0.0 };
        }
        (left / INSTALL_FEEDBACK_FADE.as_secs_f32()).clamp(0.0, 1.0)
    }
}

/// 外觀分段控制的標籤（索引 0 為「自動」；深色／淺色／桌布著色統一取自 `ui_copy::theme_mode_label`）。
const THEME_SEG_LABELS: [&str; 4] = [
    "自動",
    deskkit_common::ui_copy::theme_mode_label(ThemeMode::Dark),
    deskkit_common::ui_copy::theme_mode_label(ThemeMode::Light),
    deskkit_common::ui_copy::theme_mode_label(ThemeMode::Tinted),
];

/// 「強調色」分段的位置（0 跟隨系統、1 DeskKit 藍）。
const fn accent_to_seg_index(follows_system: bool) -> f32 {
    if follows_system { 0.0 } else { 1.0 }
}

const fn theme_to_seg_index(follows_system: bool, preferred: ThemeMode) -> usize {
    if follows_system {
        return 0;
    }
    match preferred {
        ThemeMode::Dark => 1,
        ThemeMode::Light => 2,
        ThemeMode::Tinted | ThemeMode::HighContrast => 3,
    }
}

/// 分段索引 → `(跟隨系統, 手動主題)`；選「自動」時保留原本的手動主題。
const fn seg_index_to_theme(idx: usize, current: ThemeMode) -> (bool, ThemeMode) {
    match idx {
        0 => (true, current),
        2 => (false, ThemeMode::Light),
        3 => (false, ThemeMode::Tinted),
        _ => (false, ThemeMode::Dark),
    }
}

/// 是否沒有任何小工具顯示在桌面上（空狀態）。
fn no_widget_enabled(widgets: &[ManagerWidgetEntry]) -> bool {
    !widgets.iter().any(|w| w.enabled)
}

/// 設定頁尺寸切換的標籤：與小工具庫同名（「小型 2×2」），全介面只有一種寫法。
const fn size_label_zh(size: WidgetSize) -> &'static str {
    gallery::size_name(size)
}

/// 視窗內容的呈現方式。
enum Presenter {
    /// 尚未建立
    Pending,
    /// `Windows.UI.Composition`：圓角裁切、材質、陰影與進出場動畫由系統合成器處理
    Composition(CompositionHost),
    /// 系統合成器無法建立時的後備：直接以 `DirectComposition` 表面呈現（無陰影與材質）
    Legacy(Box<WidgetSurface>),
    /// 量測用的離屏位圖，沒有視窗（[`bench`]）
    Offscreen(bench::Canvas),
}

/// 縮放比例改變後管理中心視窗的新位置與大小（實體像素）。
#[derive(Debug, Clone, Copy, PartialEq)]
struct DpiLayout {
    /// DIP 到實體像素的新倍率
    scale: f32,
    /// 卡片視窗左上角
    x: i32,
    y: i32,
    /// 卡片視窗大小（由 DIP 尺寸換算，與繪圖表面完全一致）
    width: i32,
    height: i32,
}

/// 依 `WM_DPICHANGED` 的新 DPI、目前 DIP 視窗尺寸與系統建議的矩形計算新版面：位置採用系統建議
/// （讓視窗留在游標所在的螢幕上），大小由目前的 DIP 尺寸換算（避免建議矩形四捨五入與繪圖表面差 1 像素）。
/// 沒有建議矩形時保留目前位置。
fn dpi_change_layout(
    new_dpi: u32,
    ui_zoom: f32,
    suggested: Option<RECT>,
    current: RECT,
    width_dip: f32,
    height_dip: f32,
) -> DpiLayout {
    #[allow(clippy::cast_precision_loss)]
    let base = if new_dpi >= 48 {
        (new_dpi as f32) / 96.0
    } else {
        1.0
    };
    let scale = base * ui_zoom.max(1.0);
    #[allow(clippy::cast_possible_truncation)]
    let px = |dip: f32| (dip * scale).round().max(1.0) as i32;
    let origin = suggested.unwrap_or(current);
    DpiLayout {
        scale,
        x: origin.left,
        y: origin.top,
        width: px(width_dip),
        height: px(height_dip),
    }
}

/// 視窗所在螢幕的 DPI 倍率（`GetDpiForWindow / 96`；讀不到時為 1.0）。
fn window_dpi_scale(hwnd: HWND) -> f32 {
    // SAFETY: `GetDpiForWindow` 只讀取視窗屬性；無效視窗回傳 0。
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    #[allow(clippy::cast_precision_loss)]
    if dpi >= 48 { (dpi as f32) / 96.0 } else { 1.0 }
}

/// 依目前快取的 Windows「文字大小」與工作區像素大小，計算管理中心的整體介面倍率。
fn manager_ui_zoom(width_px: i32, height_px: i32, base_scale: f32) -> f32 {
    manager_text_scale_layout(
        deskkit_common::system_prefs::current().text_scale,
        (width_px, height_px),
        base_scale,
        None,
    )
    .zoom
}

/// 管理中心在某個文字大小與螢幕下的版面（供 `--audit-layout` 與視窗建立共用）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ManagerTextScaleLayout {
    /// 實際採用的介面倍率（Windows 文字大小，受工作區限制）
    pub zoom: f32,
    /// 開啟時的可視版面大小（DIP；已夾在工作區內）
    pub viewport_dip: (f32, f32),
    /// 可視版面不小於最小版面（740×480 DIP）：文字放大後版面不會被擠壞
    pub fits: bool,
}

/// 計算管理中心在 `text_scale` 下、工作區 `work_px`（像素）與螢幕 DPI 倍率 `base_scale` 的版面：
/// 介面倍率讓最小版面（740×480 DIP）放大後仍完整放進工作區（四邊各留 12 px）；
/// `window_dip` 為上次儲存的視窗大小（`None` 為預設 820×580）。
#[must_use]
pub fn manager_text_scale_layout(
    text_scale: f32,
    work_px: (i32, i32),
    base_scale: f32,
    window_dip: Option<(f32, f32)>,
) -> ManagerTextScaleLayout {
    let base = base_scale.max(0.5);
    #[allow(clippy::cast_precision_loss)]
    let avail = (
        (work_px.0 - 24).max(1) as f32 / base,
        (work_px.1 - 24).max(1) as f32 / base,
    );
    let zoom = deskkit_common::system_prefs::fit_ui_scale(
        text_scale,
        avail,
        (MANAGER_MIN_WIDTH_DIP, MANAGER_MIN_HEIGHT_DIP),
    );
    let (want_w, want_h) = clamp_manager_window_dip(window_dip);
    let viewport_dip = (want_w.min(avail.0 / zoom), want_h.min(avail.1 / zoom));
    ManagerTextScaleLayout {
        zoom,
        viewport_dip,
        fits: viewport_dip.0 + 0.01 >= MANAGER_MIN_WIDTH_DIP
            && viewport_dip.1 + 0.01 >= MANAGER_MIN_HEIGHT_DIP,
    }
}

/// 依視窗目前所在螢幕的工作區重新計算介面倍率（文字大小改變、同 DPI 換螢幕、工作區改變、
/// 借用失敗後重試的 DPI 變更；`FP-23`）。`previous_scale` 為目前實際的 DIP→像素倍率（螢幕 DPI ×
/// 介面倍率）；不變時回傳 `None`，否則回傳以 `viewport_dip`（使用者選的大小）重排並夾進工作區的
/// 新版面與新的介面倍率。
fn refit_zoom_for_work(
    text_scale: f32,
    base_scale: f32,
    previous_scale: f32,
    current: RECT,
    work: RECT,
    viewport_dip: (f32, f32),
    maximized: bool,
) -> Option<(DpiLayout, f32)> {
    let zoom = manager_text_scale_layout(
        text_scale,
        (work.right - work.left, work.bottom - work.top),
        base_scale,
        None,
    )
    .zoom;
    if (base_scale * zoom - previous_scale).abs() < 0.001 {
        return None;
    }
    let layout = zoom_change_layout(base_scale * zoom, current, work, viewport_dip, maximized);
    Some((layout, zoom))
}

/// 介面倍率改變後的新視窗矩形：保留 DIP 版面大小並夾在工作區內（必要時往左上移）；
/// 最大化時維持原本的像素矩形，只改變倍率。
fn zoom_change_layout(
    scale: f32,
    current: RECT,
    work: RECT,
    viewport_dip: (f32, f32),
    maximized: bool,
) -> DpiLayout {
    if maximized {
        return DpiLayout {
            scale,
            x: current.left,
            y: current.top,
            width: (current.right - current.left).max(1),
            height: (current.bottom - current.top).max(1),
        };
    }
    #[allow(clippy::cast_possible_truncation)]
    let px = |dip: f32| (dip * scale).round().max(1.0) as i32;
    clamp_layout_to_work(
        DpiLayout {
            scale,
            x: current.left,
            y: current.top,
            width: px(viewport_dip.0),
            height: px(viewport_dip.1),
        },
        work,
    )
}

/// 把版面夾進工作區：大小不超過工作區、位置往內移（必要時往左上）。
fn clamp_layout_to_work(layout: DpiLayout, work: RECT) -> DpiLayout {
    let width = layout.width.min((work.right - work.left).max(1));
    let height = layout.height.min((work.bottom - work.top).max(1));
    DpiLayout {
        x: layout.x.min(work.right - width).max(work.left),
        y: layout.y.min(work.bottom - height).max(work.top),
        width,
        height,
        ..layout
    }
}

/// `WM_DPICHANGED`（移到另一個螢幕）時依目標螢幕重新計算文字大小倍率並夾進該螢幕工作區：
/// 從大螢幕移到小螢幕時倍率自動降到放得下的值，視窗不會超出螢幕。回傳 `(版面, 新倍率)`。
fn refit_dpi_change(
    new_dpi: u32,
    text_scale: f32,
    suggested: Option<RECT>,
    current: RECT,
    work: RECT,
    viewport_dip: (f32, f32),
) -> (DpiLayout, f32) {
    #[allow(clippy::cast_precision_loss)]
    let base = if new_dpi >= 48 {
        (new_dpi as f32) / 96.0
    } else {
        1.0
    };
    let zoom = manager_text_scale_layout(
        text_scale,
        (work.right - work.left, work.bottom - work.top),
        base,
        None,
    )
    .zoom;
    let layout = dpi_change_layout(
        new_dpi,
        zoom,
        suggested,
        current,
        viewport_dip.0,
        viewport_dip.1,
    );
    (clamp_layout_to_work(layout, work), zoom)
}

/// 最大化時改變倍率：還原後的視窗矩形依「還原大小（DIP）× 新倍率」重算（左上角不動，大小不超過
/// 工作區），避免還原時沿用舊倍率的像素大小、把錯誤的大小寫回設定。
fn zoomed_restore_rect(normal: RECT, restored_dip: (f32, f32), scale: f32, work: RECT) -> RECT {
    #[allow(clippy::cast_possible_truncation)]
    let px = |dip: f32| (dip * scale).round().max(1.0) as i32;
    let width = px(restored_dip.0).min((work.right - work.left).max(1));
    let height = px(restored_dip.1).min((work.bottom - work.top).max(1));
    RECT {
        left: normal.left,
        top: normal.top,
        right: normal.left + width,
        bottom: normal.top + height,
    }
}

/// 套用最大化時的還原矩形（只改 `rcNormalPosition`，視窗維持最大化）。
fn apply_zoomed_restore_rect(hwnd: HWND, restored_dip: (f32, f32), scale: f32, work: RECT) {
    let mut placement = WINDOWPLACEMENT {
        length: u32::try_from(std::mem::size_of::<WINDOWPLACEMENT>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: `hwnd` 為本執行緒建立的有效視窗；`placement` 為堆疊上已設定 `length` 的有效結構。
    unsafe {
        if GetWindowPlacement(hwnd, &raw mut placement).is_ok() {
            placement.rcNormalPosition =
                zoomed_restore_rect(placement.rcNormalPosition, restored_dip, scale, work);
            let _ = SetWindowPlacement(hwnd, &raw const placement);
        }
    }
}

use deskkit_common::system_prefs::{WM_DWMCOLORIZATIONCOLORCHANGED, WM_SYSTEM_PREFS_CHANGED};

/// 右上角三顆 Windows 視窗控制鈕的視覺與命中區域（由左至右：最小化、最大化／還原、關閉，對應 B12）。
#[derive(Debug, Clone, Copy)]
struct WindowCaptionControls {
    minimize_visual: D2D_RECT_F,
    maximize_visual: D2D_RECT_F,
    close_visual: D2D_RECT_F,
    minimize_hit: D2D_RECT_F,
    maximize_hit: D2D_RECT_F,
    close_hit: D2D_RECT_F,
}

/// 計算右上角三顆視窗控制鈕的精確座標：
/// - 垂直中心 `20.0 + slide_y` 與側邊欄品牌字標及右側頁首標題嚴格齊平；
/// - 非最大化時四邊留出 ≥ `RESIZE_BORDER_DIP`（6 DIP），不與縮放邊界重疊；
/// - 最大化時命中區向上與向右延伸至視窗邊緣（Fitts's Law 角落一鍵關閉）。
#[must_use]
fn layout_window_caption_controls(
    window_width_dip: f32,
    slide_y: f32,
    maximized: bool,
) -> WindowCaptionControls {
    let top = CAPTION_BTN_TOP + slide_y;
    let bottom = top + CAPTION_BTN_H;
    let close_right = window_width_dip - CAPTION_BTN_RIGHT_INSET;
    let close_left = close_right - CAPTION_BTN_W;
    let max_right = close_left - CAPTION_BTN_GAP;
    let max_left = max_right - CAPTION_BTN_W;
    let min_right = max_left - CAPTION_BTN_GAP;
    let min_left = min_right - CAPTION_BTN_W;

    let minimize_visual = D2D_RECT_F {
        left: min_left,
        top,
        right: min_right,
        bottom,
    };
    let maximize_visual = D2D_RECT_F {
        left: max_left,
        top,
        right: max_right,
        bottom,
    };
    let close_visual = D2D_RECT_F {
        left: close_left,
        top,
        right: close_right,
        bottom,
    };
    let hit_top = if maximized { slide_y } else { top };
    let minimize_hit = D2D_RECT_F {
        top: hit_top,
        ..minimize_visual
    };
    let maximize_hit = D2D_RECT_F {
        top: hit_top,
        ..maximize_visual
    };
    let close_hit = D2D_RECT_F {
        top: hit_top,
        right: if maximized {
            window_width_dip
        } else {
            close_right
        },
        ..close_visual
    };
    WindowCaptionControls {
        minimize_visual,
        maximize_visual,
        close_visual,
        minimize_hit,
        maximize_hit,
        close_hit,
    }
}

/// 依視窗寬度與最大化狀態回傳指定視窗控制鈕的視覺矩形（供無障礙焦點環與測試共用，不隨 Fitts's Law 延伸變形）。
#[must_use]
fn window_caption_visual_rect(
    hit: &HitId,
    window_width_dip: f32,
    maximized: bool,
) -> Option<D2D_RECT_F> {
    let layout = layout_window_caption_controls(window_width_dip, 0.0, maximized);
    match hit {
        HitId::MinimizeButton => Some(layout.minimize_visual),
        HitId::MaximizeButton => Some(layout.maximize_visual),
        HitId::CloseButton => Some(layout.close_visual),
        _ => None,
    }
}

/// 判斷無框可縮放管理中心於用戶端座標 `(dx, dy)`（DIP）應回傳的 `WM_NCHITTEST` 區域碼（對應 B1）：
/// - 非最大化時四邊與四角回傳對應 `HT*` 縮放邊界；
/// - 標題列空白處（非同意面板、非互動控制項）回傳 `HTCAPTION` 以支援 Windows 原生貼齊（Aero Snap）與雙擊最大化；
/// - 其餘回傳 `HTCLIENT`。
#[must_use]
fn classify_window_nchittest(
    dx: f32,
    dy: f32,
    width_dip: f32,
    height_dip: f32,
    maximized: bool,
    has_interactive_hit: bool,
    consent_open: bool,
) -> u32 {
    if !maximized {
        let near_l = (-1.0..RESIZE_BORDER_DIP).contains(&dx);
        let near_r = dx > width_dip - RESIZE_BORDER_DIP && dx <= width_dip + 1.0;
        let near_t = (-1.0..RESIZE_BORDER_DIP).contains(&dy);
        let near_b = dy > height_dip - RESIZE_BORDER_DIP && dy <= height_dip + 1.0;
        let corner_l = (-1.0..RESIZE_CORNER_DIP).contains(&dx);
        let corner_r = dx > width_dip - RESIZE_CORNER_DIP && dx <= width_dip + 1.0;
        let corner_t = (-1.0..RESIZE_CORNER_DIP).contains(&dy);
        let corner_b = dy > height_dip - RESIZE_CORNER_DIP && dy <= height_dip + 1.0;
        if (near_l && corner_t) || (near_t && corner_l) {
            return HTTOPLEFT;
        }
        if (near_r && corner_t) || (near_t && corner_r) {
            return HTTOPRIGHT;
        }
        if (near_l && corner_b) || (near_b && corner_l) {
            return HTBOTTOMLEFT;
        }
        if (near_r && corner_b) || (near_b && corner_r) {
            return HTBOTTOMRIGHT;
        }
        if near_l {
            return HTLEFT;
        }
        if near_r {
            return HTRIGHT;
        }
        if near_t {
            return HTTOP;
        }
        if near_b {
            return HTBOTTOM;
        }
    }
    if !consent_open && !has_interactive_hit && (0.0..=44.0).contains(&dy) {
        return HTCAPTION;
    }
    HTCLIENT
}

/// 原生分層 `EDIT`（搜尋欄與列內編輯欄）的無鎖色彩表：存於 `WindowRuntime` 之外，
/// 讓 `WM_CTLCOLOREDIT` 在 `RefCell<WindowRuntime>` 借用期間同步重入時仍可正確回傳深／淺色筆刷（對應 P0-2）。
#[derive(Default)]
pub(super) struct EditColorTable {
    search: Cell<(isize, u32, u32, isize)>,
    inline: Cell<(isize, u32, u32, isize)>,
}

impl EditColorTable {
    pub(super) fn set_search(&self, entry: (isize, u32, u32, isize)) {
        self.search.set(entry);
    }

    pub(super) fn set_inline(&self, entry: (isize, u32, u32, isize)) {
        self.inline.set(entry);
    }

    fn answer_ctl_color(&self, hdc_wparam: WPARAM, source_lparam: LPARAM) -> Option<LRESULT> {
        let src = source_lparam.0;
        if src == 0 {
            return None;
        }
        for (hwnd, text_col, back_col, brush) in [self.inline.get(), self.search.get()] {
            if hwnd == src && brush != 0 {
                let hdc = HDC(hdc_wparam.0 as *mut _);
                // SAFETY: `hdc` 為系統於 `WM_CTLCOLOREDIT` 傳入之有效裝置內容，`brush` 與對應 `EDIT` 欄位同壽。
                unsafe {
                    let _ = SetTextColor(hdc, COLORREF(text_col));
                    let _ = SetBkColor(hdc, COLORREF(back_col));
                }
                return Some(LRESULT(brush));
            }
        }
        None
    }
}

/// 判斷 `manager_wndproc` 是否需要借用 `RefCell<WindowRuntime>` 才能處理該訊息。
///
/// 凡是不在此白名單內的系統訊息（特別是會進入作業系統模態拖移／縮放迴圈的
/// `WM_NCLBUTTONDOWN`、`WM_NCLBUTTONDBLCLK`、`WM_SYSCOMMAND`）一律不借用 `runtime` 直接轉交
/// `DefWindowProcW`，確保拖曳與貼齊期間重入的 `WM_WINDOWPOSCHANGED`／`WM_SIZE`／`WM_EXITSIZEMOVE`
/// 絕不會因 `RefCell` 已借用而被略過（徹底根除 A15 移動後陰影／玻璃殘影）。
/// 視窗目前看不看得到。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowVisibility {
    Shown,
    /// 被 DWM 遮蔽（在其他虛擬桌面）
    Cloaked,
    /// 最小化或隱藏
    Hidden,
}

/// 視窗是否看得到：最小化、隱藏，或被 DWM 遮蔽（在其他虛擬桌面）時動畫不重畫。
fn window_visibility(hwnd: HWND) -> WindowVisibility {
    let mut cloaked = 0u32;
    // SAFETY: 有效視窗；`DWMWA_CLOAKED` 寫入一個 `u32`，緩衝區大小正確且在呼叫期間存活。
    unsafe {
        let cloak = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4),
        );
        if IsIconic(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            WindowVisibility::Hidden
        } else if cloak.is_ok() && cloaked != 0 {
            WindowVisibility::Cloaked
        } else {
            WindowVisibility::Shown
        }
    }
}

#[must_use]
const fn should_borrow_runtime_for_message(msg: u32) -> bool {
    matches!(
        msg,
        WM_GETMINMAXINFO
            | WM_NCHITTEST
            | WM_SIZE
            | WM_ENTERSIZEMOVE
            | WM_EXITSIZEMOVE
            | WM_WINDOWPOSCHANGED
            | WM_PAINT
            | WM_TIMER
            | WM_SHOWWINDOW
            | WM_MOUSEWHEEL
            | WM_MOUSEMOVE
            | WM_MOUSELEAVE
            | WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_RBUTTONDOWN
            | WM_CAPTURECHANGED
            | WM_DPICHANGED
            | WM_SETTINGCHANGE
            | WM_DWMCOLORIZATIONCOLORCHANGED
            | WM_DISPLAYCHANGE
            | WM_SYSTEM_PREFS_CHANGED
            | WM_KEYDOWN
            | WM_KEYUP
            | WM_GETOBJECT
            | WM_APP_MANAGER_UIA
            | search_field::WM_APP_SEARCH_GETOBJECT
            | WM_COMMAND
            | WM_CHAR
            | search_field::WM_CTLCOLOREDIT
            | search_field::WM_APP_SEARCH_KEY
            | inline_field::WM_APP_INLINE_KEY
            | WM_ACTIVATE
            | WM_CLOSE
    )
}

/// 陰影視窗同步計畫（純邏輯，供 `sync_shadow_window` 與單元測試共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShadowSyncPlan {
    Hide,
    ShowAt {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
}

/// 主視窗目前狀態快照（供 [`compute_shadow_sync_plan`] 判斷是否顯示或隱藏陰影）。
#[derive(Debug, Clone, Copy)]
#[allow(clippy::struct_excessive_bools)]
struct ShadowWindowState {
    visible: bool,
    minimized: bool,
    maximized: bool,
    shadow_dirty: bool,
}

/// 依主視窗位置與狀態決定陰影視窗應隱藏或同步對齊的螢幕座標（對應 A15）。
#[must_use]
fn compute_shadow_sync_plan(
    window_rect: RECT,
    margin_px: i32,
    state: ShadowWindowState,
) -> ShadowSyncPlan {
    if !state.visible || state.minimized || state.maximized || state.shadow_dirty {
        return ShadowSyncPlan::Hide;
    }
    let w = (window_rect.right - window_rect.left).max(1);
    let h = (window_rect.bottom - window_rect.top).max(1);
    ShadowSyncPlan::ShowAt {
        x: window_rect.left - margin_px,
        y: window_rect.top - margin_px,
        width: w + 2 * margin_px,
        height: h + 2 * margin_px,
    }
}

/// 存放於 `GWLP_USERDATA` 的視窗根容器：無鎖 `edit_colors` 與 `RefCell<WindowRuntime>` 分離。
struct ManagerWindowSlot<'a, 'b> {
    edit_colors: Rc<EditColorTable>,
    /// 已投遞 [`WM_SYSTEM_PREFS_CHANGED`] 尚未處理：一連串系統設定廣播只重讀一次（`FP-23`）
    prefs_dirty: Cell<bool>,
    /// 視窗上次所在的螢幕（`HMONITOR` 數值；0 = 尚未得知）：同 DPI 換螢幕時 Windows 不送
    /// `WM_DPICHANGED`，以此偵測換螢幕並重新計算文字大小倍率（`FP-23`）
    monitor: Cell<isize>,
    /// `SetWindowPos` 之後第二次借用失敗、尚未完成的倍率變更 `(版面, 倍率相同)`；重試時先完成它，
    /// 避免 `zoom_resizing` 卡在 `true`
    pending_zoom_finish: Cell<Option<(DpiLayout, bool)>>,
    /// 系統的巢狀訊息迴圈（移動、縮放、視窗選單、對話框）期間的影格
    ticks: modal_ticks::ModalTicks,
    runtime: RefCell<WindowRuntime<'a, 'b>>,
}

/// 同 DPI 換螢幕偵測（純邏輯）：已知上一個螢幕且與目前不同。
const fn monitor_moved(previous: isize, current: isize) -> bool {
    previous != 0 && previous != current
}

impl ManagerWindowSlot<'_, '_> {
    /// 投遞一次 [`WM_SYSTEM_PREFS_CHANGED`]（已有一筆在佇列中時不重複投遞）。
    fn post_prefs_changed(&self, hwnd: HWND) {
        if !self.prefs_dirty.replace(true) {
            // SAFETY: `hwnd` 為本執行緒建立的有效視窗；`PostMessageW` 只排入訊息佇列。
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_SYSTEM_PREFS_CHANGED, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// 螢幕或縮放比改變：取消進行中的拖移（借用中時由下一個影格的視窗位置檢查處理）。
    fn cancel_shelf_drag(&self, hwnd: HWND) {
        let release = {
            let Ok(mut runtime) = self.runtime.try_borrow_mut() else {
                return;
            };
            runtime.cancel_shelf_drag(hwnd, ManagerDragCancel::DisplayChanged);
            runtime.shelf_drag.take_release_capture()
        };
        if release {
            shelf_drag::release_own_capture(hwnd);
        }
    }

    /// 借用中無法處理系統偏好變更：保留「已投遞」旗標，以計時器稍後重投（不忙碌重投）。
    fn retry_prefs_later(&self, hwnd: HWND) {
        self.prefs_dirty.set(true);
        // SAFETY: `hwnd` 為本執行緒建立的有效視窗；同一 ID 重設只會延後觸發時間。
        unsafe {
            let _ = SetTimer(Some(hwnd), PREFS_RETRY_TIMER_ID, PREFS_RETRY_MS, None);
        }
    }

    /// 視窗移到另一個螢幕（同 DPI 也算）時投遞重新計算倍率；記住目前的螢幕。
    fn note_monitor(&self, hwnd: HWND) {
        // SAFETY: `hwnd` 為本執行緒建立的有效視窗；`MonitorFromWindow` 只查詢。
        let current = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize;
        if monitor_moved(self.monitor.replace(current), current) {
            self.post_prefs_changed(hwnd);
        }
    }

    /// `SetWindowPos` 之後完成倍率變更；借用失敗時記下來稍後重試（`zoom_resizing` 不會卡住）。
    fn finish_zoom_or_retry(&self, hwnd: HWND, layout: DpiLayout, same_scale: bool) {
        if let Ok(mut rt) = self.runtime.try_borrow_mut() {
            rt.finish_dpi_change(hwnd, layout, same_scale);
        } else {
            self.pending_zoom_finish.set(Some((layout, same_scale)));
            self.retry_prefs_later(hwnd);
        }
    }
}

/// [`WindowRuntime::pump_frame`] 之後、釋放借用才能做的事，以及可以等多久。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct FrameOutcome {
    exit_pending: bool,
    wait_ms: u32,
    release_capture: bool,
    raise: bool,
}

/// 還原（最小化時）並把管理中心帶到前景。呼叫時不可借用 `runtime`（會同步送出 `WM_SIZE` 等訊息）。
fn raise_manager_window(hwnd: HWND) {
    // SAFETY: 本執行緒建立的有效視窗。
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

/// 視窗訊息迴圈所持有的執行期狀態。
#[allow(clippy::struct_excessive_bools)]
struct WindowRuntime<'a, 'b> {
    gpu: &'a SharedGpuDevice,
    presenter: Presenter,
    /// 陰影視窗（位於卡片視窗正下方、滑鼠穿透）；隨主視窗移動／縮放即時同步
    shadow_hwnd: Option<HWND>,
    metrics: HostMetrics,
    ui: ManagerUiState,
    /// 實際的 DIP→像素倍率：螢幕 DPI 倍率 × [`Self::ui_zoom`]
    dpi_scale: f32,
    /// 依 Windows「文字大小」放大的整體介面倍率（`FP-23`；`1.0..=2.25`，受工作區大小限制）
    ui_zoom: f32,
    /// 正在套用倍率造成的視窗大小改變（夾進工作區的大小不是使用者選的，不寫回偏好大小）
    zoom_resizing: bool,
    on_event: &'b mut dyn FnMut(ManagerHostEvent<'_>) -> bool,
    /// 共用的無鎖 `EDIT` 色彩快照表（供 `sync_search_field` 與 `sync_inline_field` 即時更新）
    edit_colors: Rc<EditColorTable>,
    /// 使用者正在拖曳視窗邊框移動或縮放中（僅實際改變尺寸時暫緩重繪 48 層外陰影，放開後一次重繪）
    resizing: bool,
    /// 拖曳縮放期間尺寸已變動、陰影表面待 `WM_EXITSIZEMOVE` 重繪（單純移動視窗時維持 `false`）
    shadow_dirty: bool,
    tracking_mouse: bool,
    timer_running: bool,
    /// 看不到視窗時動畫照常推進但沒有重畫：畫面停在舊的一格，再次看得到時重畫一次
    stale_while_hidden: bool,
    accepted: bool,
    done: bool,
    /// 建立合成承載層時的材質與陰影參數（縮放改變重建時沿用）
    want_material: bool,
    shadow_alpha: f32,
    /// UI Automation 提供者（輔助技術第一次查詢時才建立）
    uia: Option<ManagerUia>,
    /// 小工具庫的原生搜尋欄（第一次顯示小工具庫時建立，關閉管理中心時銷毀）
    search: Option<search_field::SearchField>,
    /// 設定列內的原生就地文字輸入欄（第一次點選編輯時建立，關閉管理中心時銷毀）
    inline_field: Option<inline_field::InlineTextField>,
    /// 待於釋放 `RefCell` 借用後才呼叫 `ShowWindow` 的視窗命令（避免同步重入 `WM_SIZE` 被阻擋）
    pending_window_cmd: Option<SHOW_WINDOW_CMD>,
    /// 待於 `WndProc` 外執行的系統模態對話框工作（確保零 Rust `&mut` 重入別名且桌面卡片不停住）
    pending_modal: Option<PendingModal>,
    /// 縮圖產生的計時（量測開啟到第一畫格、到全部縮圖完成）
    thumb_clock: gallery_runtime::ThumbClock,
    /// 上一格的畫面：捲動、滑過與每秒更新只重畫改變的部分
    retained: retained::RetainedFrame,
    /// 從展示架把卡片拖到桌面
    shelf_drag: shelf_drag::ShelfDrag,
}

impl WindowRuntime<'_, '_> {
    /// 關閉管理中心（Esc 與關閉按鈕）；`accepted` 表示是否回傳結果。
    fn request_close(&mut self, hwnd: HWND, accepted: bool) {
        self.accepted = accepted;
        self.done = true;
        // SAFETY: 對本執行緒建立的有效視窗投遞關閉訊息。
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    /// 目前狀態的 UI Automation 節點樹快照。
    fn a11y_tree(&self) -> a11y::A11yTree {
        a11y::A11yTree::build(
            &self.ui.a11y_items,
            &a11y::tree_context(&self.ui, self.dpi_scale),
        )
    }

    /// `WM_GETOBJECT`：第一次查詢時建立提供者，之後沿用同一個根節點。
    fn answer_uia(&mut self, hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        if self.uia.is_none() {
            let tree = self.a11y_tree();
            self.uia = Some(ManagerUia::new(hwnd, tree));
        }
        self.uia.as_ref()?.answer(hwnd, wparam, lparam)
    }

    /// 搜尋欄（原生子視窗）的 `WM_GETOBJECT`：回傳樹中代管它的節點（`lparam` = 搜尋欄視窗代碼）。
    fn answer_search_uia(&mut self, hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        if self.uia.is_none() {
            let tree = self.a11y_tree();
            self.uia = Some(ManagerUia::new(hwnd, tree));
        }
        let child = HWND(lparam.0 as *mut c_void);
        self.uia
            .as_ref()?
            .answer_hosted(child, wparam, gallery_paint::SEARCH_KEY)
    }

    /// 重繪後把最新快照交給 UI Automation 並發出事件（沒有輔助技術查詢過時不做任何事）。
    fn sync_uia(&mut self) {
        if self.uia.is_none() {
            return;
        }
        let tree = self.a11y_tree();
        if let Some(uia) = self.uia.as_mut() {
            uia.update(tree);
        }
    }

    /// 處理輔助技術排入的要求（Invoke、Toggle、Select、SetFocus、Scroll）：走與鍵盤、滑鼠相同的路徑。
    fn process_uia_requests(&mut self, hwnd: HWND) {
        let requests = self
            .uia
            .as_ref()
            .map(ManagerUia::take_requests)
            .unwrap_or_default();
        for request in requests {
            match request {
                UiaRequest::Activate(key) => self.activate(hwnd, &key),
                UiaRequest::Focus(key) => self.move_focus(hwnd, Some(key)),
                UiaRequest::Scroll(target, amount) => self.scroll(hwnd, target, amount),
                UiaRequest::SetRangeValue(key, val) => self.set_uia_range_value(hwnd, &key, val),
            }
        }
    }

    /// 處理 UIA `IRangeValueProvider::SetValue`（滑桿精準數值設定）。
    fn set_uia_range_value(&mut self, hwnd: HWND, key: &str, val: f64) {
        if self.ui.system_high_contrast {
            return;
        }
        let hit = self
            .ui
            .a11y_items
            .iter()
            .find(|i| i.key == key && i.enabled)
            .and_then(|i| i.hit.clone());
        let Some(HitId::ToneSlider(target, kind)) = hit else {
            return;
        };
        let next = kind.apply_numeric_value(self.current_tone_for(target), val);
        if self.apply_tone_for(target, next) {
            self.emit_live_change();
            self.after_input(hwnd);
        }
    }

    /// `WM_DPICHANGED` 第一階段：計算新位置／縮放並更新執行期倍率；回傳 `(layout, same_scale)` 供釋放
    /// `RefCell` 借用後呼叫 `SetWindowPos`（避免同步重入 `WM_WINDOWPOSCHANGED`/`WM_SIZE` 被阻擋）。
    fn prepare_dpi_change(
        &mut self,
        hwnd: HWND,
        new_dpi: u32,
        suggested: Option<RECT>,
    ) -> (DpiLayout, bool) {
        let mut current = RECT::default();
        let mut info = MONITORINFO {
            cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: `hwnd` 為本執行緒建立的有效視窗；輸出結構皆為堆疊上的有效變數。
        let work = unsafe {
            let _ = GetWindowRect(hwnd, &raw mut current);
            // 目標螢幕：系統建議矩形所在的螢幕（沒有建議矩形時為視窗目前所在的螢幕）
            let monitor = suggested.map_or_else(
                || MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
                |rect| MonitorFromRect(&raw const rect, MONITOR_DEFAULTTONEAREST),
            );
            if GetMonitorInfoW(monitor, &raw mut info).as_bool() {
                info.rcWork
            } else {
                suggested.unwrap_or(current)
            }
        };
        let (mut layout, zoom) = refit_dpi_change(
            new_dpi,
            deskkit_common::system_prefs::current().text_scale,
            suggested,
            current,
            work,
            // 使用者選的大小（不是上一個螢幕夾小後的大小）：回到大螢幕時恢復原本的大小
            self.ui.preferred_window_dip,
        );
        if self.ui.window_maximized {
            // 最大化：沿用系統建議的整個矩形（新螢幕的工作區），只更新倍率
            if let Some(rect) = suggested {
                layout.width = (rect.right - rect.left).max(1);
                layout.height = (rect.bottom - rect.top).max(1);
            }
        }
        self.ui_zoom = zoom;
        self.apply_zoomed_layout(layout);
        #[allow(clippy::float_cmp)]
        let same_scale = layout.scale == self.dpi_scale;
        self.dpi_scale = layout.scale;
        self.metrics.scale = layout.scale;
        (layout, same_scale)
    }

    /// Windows「文字大小」改變後重新計算介面倍率（`FP-23`）；倍率不變時回傳 `None`。
    ///
    /// 維持目前的 DIP 版面大小、只改變像素大小（放不下時夾在工作區內），回傳的版面交由
    /// 釋放借用後的 `SetWindowPos` 與 [`Self::finish_dpi_change`] 套用。
    ///
    /// 最大化時另外回傳 `(還原大小 DIP, 新倍率, 工作區)`，供釋放借用後改寫還原矩形。
    #[allow(clippy::type_complexity)]
    fn prepare_zoom_change(
        &mut self,
        hwnd: HWND,
    ) -> Option<(DpiLayout, Option<((f32, f32), f32, RECT)>)> {
        let base = window_dpi_scale(hwnd);
        let mut current = RECT::default();
        let mut info = MONITORINFO {
            cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: `hwnd` 為本執行緒建立的有效視窗；輸出結構皆為堆疊上的有效變數。
        let work = unsafe {
            let _ = GetWindowRect(hwnd, &raw mut current);
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if GetMonitorInfoW(monitor, &raw mut info).as_bool() {
                info.rcWork
            } else {
                current
            }
        };
        let (layout, zoom) = refit_zoom_for_work(
            deskkit_common::system_prefs::current().text_scale,
            base,
            self.dpi_scale,
            current,
            work,
            // 使用者選的大小（不是上一個螢幕夾小後的大小）：回到大螢幕時恢復原本的大小
            self.ui.preferred_window_dip,
            self.ui.window_maximized,
        )?;
        self.ui_zoom = zoom;
        self.dpi_scale = layout.scale;
        self.metrics.scale = layout.scale;
        self.apply_zoomed_layout(layout);
        let restore =
            self.ui
                .window_maximized
                .then_some((self.ui.preferred_window_dip, layout.scale, work));
        Some((layout, restore))
    }

    /// 倍率改變後更新視窗的 DIP 大小；接下來 `SetWindowPos` 造成的 `WM_SIZE` 不覆寫使用者選的大小。
    fn apply_zoomed_layout(&mut self, layout: DpiLayout) {
        let scale = layout.scale.max(0.5);
        #[allow(clippy::cast_precision_loss)]
        {
            self.ui.window_width_dip = (layout.width as f32 / scale).max(MANAGER_MIN_WIDTH_DIP);
            self.ui.window_height_dip = (layout.height as f32 / scale).max(MANAGER_MIN_HEIGHT_DIP);
        }
        self.metrics.card_width = self.ui.window_width_dip;
        self.metrics.card_height = self.ui.window_height_dip;
        self.zoom_resizing = true;
    }

    /// `WM_DPICHANGED` 第二階段（於 `SetWindowPos` 完成後執行）：必要時依新倍率重建繪圖表面並重繪。
    fn finish_dpi_change(&mut self, hwnd: HWND, layout: DpiLayout, same_scale: bool) {
        self.zoom_resizing = false;
        if same_scale {
            self.sync_shadow_window(hwnd);
            self.redraw(hwnd);
            return;
        }
        // 重建繪圖表面：先釋放舊的（同一個視窗同時只能有一個合成目標），再依新倍率建立
        let was_composition = matches!(self.presenter, Presenter::Composition(_));
        self.presenter = Presenter::Pending;
        let rebuilt = if was_composition {
            CompositionHost::attach(
                self.gpu,
                hwnd,
                self.shadow_hwnd,
                self.metrics,
                self.want_material,
                self.shadow_alpha,
            )
            .ok()
            .map(Presenter::Composition)
        } else {
            None
        };
        let w = u32::try_from(layout.width).unwrap_or(1);
        let h = u32::try_from(layout.height).unwrap_or(1);
        let presenter = rebuilt.or_else(|| {
            WidgetSurface::attach(self.gpu, hwnd, w, h)
                .ok()
                .map(|surface| Presenter::Legacy(Box::new(surface)))
        });
        // 無法重建繪圖表面：關閉管理中心（宿主照常運作，可再次開啟）
        self.done |= presenter.is_none();
        self.presenter = presenter.unwrap_or(Presenter::Pending);
        self.shadow_dirty = false;
        self.ui.hits.clear();
        self.sync_shadow_window(hwnd);
        self.redraw(hwnd);
    }

    /// 同步陰影視窗與主視窗的位置／大小與 Z-order；最大化、最小化、隱藏或縮放中陰影過期時即時隱藏，
    /// 防止移動或貼齊後原地殘留半透明陰影／玻璃外框（對應 A15）。
    fn sync_shadow_window(&self, hwnd: HWND) {
        let Some(shadow) = self.shadow_hwnd else {
            return;
        };
        // SAFETY: `hwnd` 與 `shadow` 均為本執行緒建立的有效視窗。
        unsafe {
            let mut wr = RECT::default();
            if GetWindowRect(hwnd, &raw mut wr).is_err() {
                return;
            }
            #[allow(clippy::cast_possible_truncation)]
            let margin_px = (SHADOW_MARGIN_DIP * self.dpi_scale).round() as i32;
            match compute_shadow_sync_plan(
                wr,
                margin_px,
                ShadowWindowState {
                    visible: IsWindowVisible(hwnd).as_bool(),
                    minimized: IsIconic(hwnd).as_bool(),
                    maximized: IsZoomed(hwnd).as_bool(),
                    shadow_dirty: self.shadow_dirty,
                },
            ) {
                ShadowSyncPlan::Hide => {
                    if IsWindowVisible(shadow).as_bool() {
                        let _ = ShowWindow(shadow, SW_HIDE);
                    }
                }
                ShadowSyncPlan::ShowAt {
                    x,
                    y,
                    width,
                    height,
                } => {
                    // 系統縮小全部視窗時陰影也會被縮小：管理中心還在就還原它
                    if IsIconic(shadow).as_bool() {
                        let _ = ShowWindow(shadow, SW_SHOWNOACTIVATE);
                    }
                    let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER;
                    if !IsWindowVisible(shadow).as_bool() {
                        flags |= SWP_SHOWWINDOW;
                    }
                    let _ = SetWindowPos(shadow, Some(hwnd), x, y, width, height, flags);
                }
            }
        }
    }

    /// 處理 `WM_SIZE`：更新視窗 DIP 尺寸、原地縮放合成表面（零閃爍）、夾緊捲動偏移並重繪（對應 B1）。
    fn apply_resize(&mut self, hwnd: HWND, width_px: u32, height_px: u32, maximized: bool) {
        if width_px == 0 || height_px == 0 {
            return;
        }
        let scale = self.dpi_scale.max(0.5);
        #[allow(clippy::cast_precision_loss)]
        let new_w = (width_px as f32 / scale).max(MANAGER_MIN_WIDTH_DIP);
        #[allow(clippy::cast_precision_loss)]
        let new_h = (height_px as f32 / scale).max(MANAGER_MIN_HEIGHT_DIP);
        let size_changed = (new_w - self.ui.window_width_dip).abs() > 0.25
            || (new_h - self.ui.window_height_dip).abs() > 0.25
            || maximized != self.ui.window_maximized;
        self.ui.window_width_dip = new_w;
        self.ui.window_height_dip = new_h;
        self.ui.window_maximized = maximized;
        if !maximized {
            self.ui.restored_window_dip = clamp_manager_window_dip(Some((new_w, new_h)));
            if !self.zoom_resizing {
                self.ui.preferred_window_dip = self.ui.restored_window_dip;
            }
        }
        self.metrics.card_width = new_w;
        self.metrics.card_height = new_h;
        self.metrics.radius = if maximized { 0.0 } else { MANAGER_RADIUS_DIP };

        if size_changed {
            self.ui.close_menu();
            let repaint_shadow = !self.resizing && !maximized;
            if self.resizing && !maximized {
                self.shadow_dirty = true;
            } else if repaint_shadow || maximized {
                self.shadow_dirty = false;
            }
            let resized_ok = match &mut self.presenter {
                Presenter::Composition(host) => host
                    .resize(self.metrics, self.shadow_alpha, repaint_shadow)
                    .is_ok(),
                Presenter::Legacy(_) => {
                    self.presenter = Presenter::Pending;
                    if let Ok(surface) = WidgetSurface::attach(self.gpu, hwnd, width_px, height_px)
                    {
                        self.presenter = Presenter::Legacy(Box::new(surface));
                        true
                    } else {
                        false
                    }
                }
                Presenter::Pending | Presenter::Offscreen(_) => true,
            };
            if !resized_ok {
                // 後備：原地縮放失敗時重建承載層
                self.presenter = Presenter::Pending;
                if let Ok(host) = CompositionHost::attach(
                    self.gpu,
                    hwnd,
                    self.shadow_hwnd,
                    self.metrics,
                    self.want_material,
                    self.shadow_alpha,
                ) {
                    self.presenter = Presenter::Composition(host);
                } else if let Ok(surface) =
                    WidgetSurface::attach(self.gpu, hwnd, width_px, height_px)
                {
                    self.presenter = Presenter::Legacy(Box::new(surface));
                }
            }
            let max_sb = compute_max_sidebar_scroll(&self.ui);
            self.ui.sidebar_scroll.current = self.ui.sidebar_scroll.current.clamp(0.0, max_sb);
            self.ui.sidebar_scroll.target = self.ui.sidebar_scroll.target.clamp(0.0, max_sb);
            let max_ct = compute_max_content_scroll(&self.ui);
            self.ui.content_scroll.current = self.ui.content_scroll.current.clamp(0.0, max_ct);
            self.ui.content_scroll.target = self.ui.content_scroll.target.clamp(0.0, max_ct);
            self.sync_shadow_window(hwnd);
            self.redraw(hwnd);
        } else {
            self.sync_shadow_window(hwnd);
        }
    }

    fn ensure_anim_timer(&mut self, hwnd: HWND) {
        if matches!(self.presenter, Presenter::Offscreen(_)) {
            // 沒有視窗可以掛計時器：由量測的迴圈推進
            return;
        }
        // 一次性的喚醒（安裝完成回饋開始淡出或到期）：只在沒有逐格動畫時需要
        let wake = (!self.ui.animating)
            .then(|| self.ui.pending_wake(Instant::now()))
            .flatten();
        // SAFETY: 有效視窗；同一個計時器編號重設或停用。
        unsafe {
            match wake {
                Some(after) => {
                    let ms = u32::try_from(after.as_millis()).unwrap_or(u32::MAX);
                    let _ = SetTimer(Some(hwnd), WAKE_TIMER_ID, ms, None);
                }
                None => {
                    let _ = KillTimer(Some(hwnd), WAKE_TIMER_ID);
                }
            }
        }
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

    /// 看不到時推進過動畫而沒有重畫：現在看得到了就重畫一次（並讓動畫再走一格，進行中的動畫接著播）。
    fn redraw_if_stale(&mut self, hwnd: HWND) {
        if self.stale_while_hidden && window_visibility(hwnd) == WindowVisibility::Shown {
            self.stale_while_hidden = false;
            self.ui.animating = true;
            self.redraw(hwnd);
        } else {
            self.ensure_anim_timer(hwnd);
        }
    }

    /// 是否看得到（量測用的離屏內容一律看得到）。
    fn visibility(&self, hwnd: HWND) -> WindowVisibility {
        if matches!(self.presenter, Presenter::Offscreen(_)) {
            WindowVisibility::Shown
        } else {
            window_visibility(hwnd)
        }
    }

    /// 滾輪轉動：側邊欄或右側內容往目標捲動 `step`（DIP）。
    fn wheel_scroll(&mut self, hwnd: HWND, in_sidebar: bool, step: f32) {
        if in_sidebar {
            let max = compute_max_sidebar_scroll(&self.ui);
            let next = (self.ui.sidebar_scroll.target + step).clamp(0.0, max);
            self.ui.sidebar_scroll.set(next);
        } else {
            let max = compute_max_content_scroll(&self.ui);
            let next = (self.ui.content_scroll.target + step).clamp(0.0, max);
            self.ui.content_scroll.set(next);
        }
        let now = Instant::now();
        let outline = self.ui.end_card_hover(now);
        // 「關於」面板指著標題列的按鈕：內容捲動時收起來，不跟著捲走
        let closed = !in_sidebar && self.ui.info_popover.take().is_some();
        if !self.ui.animating {
            self.ui.animating = true;
            self.ui.last_frame = now;
        }
        if outline || closed {
            self.redraw(hwnd);
        } else {
            // 位置由計時器推進：這一刻還沒有東西改變，不必重畫
            self.ensure_anim_timer(hwnd);
        }
    }

    /// 滑鼠移到另一個項目上：在展示架的卡片之間只重畫那兩張。
    fn change_hover(&mut self, hwnd: HWND, hit: Option<HitId>) {
        let old = std::mem::replace(&mut self.ui.hovered, hit);
        let damage = self.ui.hover_damage(old.as_ref());
        self.redraw_damage(hwnd, &damage);
    }

    /// 推進動畫之後重畫：只有清單、淡入與傾斜在動時局部重畫，捲動停下來時整個重畫。
    fn redraw_step(&mut self, hwnd: HWND) {
        let moving = self.ui.animating || !self.retained.is_shifted();
        if moving && self.ui.frame.list_only {
            self.redraw_damage(hwnd, &retained::Damage::Areas(Vec::new()));
        } else {
            self.redraw(hwnd);
        }
    }

    /// 整個視窗重畫。
    fn redraw(&mut self, hwnd: HWND) {
        self.redraw_damage(hwnd, &retained::Damage::All);
    }

    /// 把 `damage` 畫到保留的畫面上，再送到視窗；回傳是否完成（否則由呼叫端直接畫在視窗上）。
    fn present_retained(&mut self, damage: &retained::Damage) -> bool {
        let material = match &self.presenter {
            Presenter::Composition(host) => host.has_material,
            Presenter::Offscreen(_) => false,
            Presenter::Pending | Presenter::Legacy(_) => return false,
        };
        self.ui.dpi_scale = self.dpi_scale;
        let size = self.metrics.card_px();
        let scale = self.metrics.scale;
        let painted = self
            .retained
            .paint(self.gpu, &mut self.ui, damage, size, scale, material);
        let area = match painted {
            Ok(Some(area)) => area,
            Ok(None) => return true,
            Err(RenderError::DeviceLost(_)) => {
                self.ui.drop_gpu_thumbnails();
                return true;
            }
            Err(_) => return false,
        };
        let Some(bitmap) = self.retained.bitmap() else {
            return false;
        };
        let sent = match &mut self.presenter {
            Presenter::Composition(host) => host.present(bitmap, area),
            Presenter::Offscreen(canvas) => canvas.present(bitmap, area),
            Presenter::Pending | Presenter::Legacy(_) => return false,
        };
        if sent.is_err() {
            self.retained.forget();
        }
        true
    }

    /// 重畫 `damage`，以及每秒更新中換了內容、還沒重畫的卡片（同一張卡片才不會新舊各半）。
    fn redraw_damage(&mut self, hwnd: HWND, damage: &retained::Damage) {
        let changed = self.ui.thumb_progress.take_changed();
        let damage = &damage
            .clone()
            .and(self.ui.thumb_damage(changed.iter()), !changed.is_empty());
        if let Presenter::Offscreen(canvas) = &self.presenter {
            canvas.begin();
        }
        if self.present_retained(damage) {
            self.after_redraw(hwnd);
            return;
        }
        match &mut self.presenter {
            Presenter::Pending | Presenter::Offscreen(_) => return,
            Presenter::Composition(host) => {
                self.ui.dpi_scale = self.dpi_scale;
                if let Ok(ctx) = host.begin_draw(self.metrics) {
                    // SAFETY: 位於承載層 `begin_draw` / `end_draw` 之間的有效繪製區間。
                    let painted = unsafe {
                        paint_manager_window(&ctx, self.gpu, &mut self.ui, host.has_material)
                    };
                    host.end_draw(&ctx);
                    if matches!(painted, Err(RenderError::DeviceLost(_))) {
                        self.ui.drop_gpu_thumbnails();
                    }
                }
            }
            Presenter::Legacy(surface) => {
                self.ui.dpi_scale = self.dpi_scale;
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
                    let painted = paint_manager_window(&ctx, self.gpu, &mut self.ui, false);
                    if matches!(painted, Err(RenderError::DeviceLost(_))) {
                        self.ui.drop_gpu_thumbnails();
                    }
                    drop(ctx);
                    let _ = surface.end_draw_raw();
                    let _ = self.gpu.commit();
                }
            }
        }
        self.after_redraw(hwnd);
    }

    fn after_redraw(&mut self, hwnd: HWND) {
        // 內容變短（回到清單前改了視窗大小、搜尋或換尺寸）：不停在底下的空白處，下一格就回來
        let max_scroll = compute_max_content_scroll(&self.ui);
        if self.ui.content_scroll.target > max_scroll + 0.5 {
            self.ui.content_scroll = SpringVal::new(max_scroll);
            self.ui.animating = true;
        }
        if !matches!(self.presenter, Presenter::Offscreen(_)) {
            self.sync_search_field(hwnd);
            self.sync_inline_field(hwnd);
        }
        self.thumb_clock.frame_drawn();
        self.sync_uia();
        self.ui.recheck_card_hover(Instant::now());
        self.ensure_anim_timer(hwnd);
    }

    /// 即時將目前設定與動作同步至桌面宿主（免按「套用」即刻生效），並清空已執行之一次性事件。
    fn emit_live_change(&mut self) {
        let snapshot = self.ui.to_result();
        let _ = (self.on_event)(ManagerHostEvent::LiveChange(&snapshot));
        self.ui.reset_layout = false;
        self.ui.triggered_actions.clear();
        self.ui.config_dirty_widgets.clear();
        // 安裝在宿主背景執行，完成時才透過 `PollTask` 回報清單改變；這裡只處理同步完成的移除與內建套件的安裝
        // 增減實例也會改變清單（新實例要有自己的設定頁；關閉的實例要從側邊欄消失）
        let instances_changed = !self.ui.add_instances.is_empty()
            || self
                .ui
                .widgets
                .iter()
                .any(|w| !w.is_primary_instance() && !w.enabled);
        let packages_changed = !self.ui.uninstall_widget_ids.is_empty()
            || !self.ui.install_bundled_ids.is_empty()
            || instances_changed;
        self.ui.uninstall_widget_ids.clear();
        self.ui.install_bundled_ids.clear();
        self.ui.add_instances.clear();
        self.ui.stack_edits.clear();
        if packages_changed {
            self.refresh_from_host();
        } else {
            self.ui.rebuild_sidebar();
            // 啟用、停用或改尺寸後，哪些小工具放不下可能已經改變
            let mut notes: BTreeMap<String, String> = BTreeMap::new();
            let _ = (self.on_event)(ManagerHostEvent::QueryNotes(&mut notes));
            for entry in &mut self.ui.widgets {
                entry.status_note = notes.get(&entry.instance_key).cloned();
            }
        }
    }

    /// 套件清單改變後向宿主索取最新的小工具清單，並保留目前分頁與狀態列訊息。
    #[allow(clippy::too_many_lines)]
    fn refresh_from_host(&mut self) {
        let mut fresh: Option<ManagerCenterInput> = None;
        let _ = (self.on_event)(ManagerHostEvent::Refresh(&mut fresh));
        let Some(input) = fresh else {
            return;
        };
        // 小工具分頁的索引在清單改變後可能不再對應同一個實例：依實例鍵找回；實例已移除時回到同一套件的
        // 第一個實例，套件也不存在時回到「系統」
        let tab = if self.ui.active_tab >= MANAGER_FIRST_WIDGET_TAB {
            self.ui
                .widgets
                .get(self.ui.active_tab - MANAGER_FIRST_WIDGET_TAB)
                .and_then(|old| {
                    input
                        .widgets
                        .iter()
                        .position(|w| w.instance_key == old.instance_key)
                        .or_else(|| {
                            input.widgets.iter().position(|w| {
                                w.is_primary_instance()
                                    && w.manifest.widget.id == old.manifest.widget.id
                            })
                        })
                })
                .map_or(MANAGER_TAB_PACKAGES, |i| i + MANAGER_FIRST_WIDGET_TAB)
        } else {
            self.ui.active_tab
        };
        self.ui.close_menu();
        let rows = RowMap::between(&self.ui.widgets, &input.widgets);
        let banner = self.ui.status_banner.take();
        // 安裝完成的回饋（FP-33）：安裝本身就會觸發重新整理，須跨重新整理保留，
        // 否則 `poll_host_task` 設立的回饋會被 `from_input` 抹掉而永遠看不到。
        let install_feedback = self.ui.install_feedback.take();
        let busy = self.ui.busy_task.take();
        let undo = self.ui.undo.take();
        let undo_category = self.ui.undo_category.take();
        let undo_font = self.ui.undo_font.take();
        let undo_layout = self.ui.undo_layout.take();
        let undo_list = self.ui.undo_list.take();
        let undo_banner = self.ui.undo_banner.take();
        let scenes = std::mem::take(&mut self.ui.scenes);
        let accounts = std::mem::take(&mut self.ui.accounts);
        let home = std::mem::take(&mut self.ui.home);
        let host_options = std::mem::take(&mut self.ui.host_options);
        // 「加入」的連按防護與目前的滑過狀態：重新整理後保留（否則連按兩下的第二下會再放一個）
        let last_instance_add = self.ui.last_instance_add.take();
        let hovered = self.ui.hovered.take();
        let font_links_expanded = self.ui.font_links_expanded;
        let collapsed = self.ui.collapsed;
        let consent = self.ui.consent.take();
        // 進行中的操作狀態：與已保留的 `consent`、`inline_hwnd` 一致，重新整理不重置，
        // 避免拖曳中的滑桿、列內改名或同意面板捲動被重置。
        let interaction = take_transient_interaction(&mut self.ui).rebase(&rows);
        let sidebar_scroll = self.ui.sidebar_scroll;
        let content_scroll = self.ui.content_scroll;
        let mut focus = std::mem::take(&mut self.ui.focus);
        focus.current = focus.current.take().and_then(|key| rows.focus_key(&key));
        let window_active = self.ui.window_active;
        let query = std::mem::take(&mut self.ui.gallery_query);
        let sidebar_view = self.ui.sidebar_view;
        let sidebar_page = self.ui.sidebar_page.take();
        let shelf_state = std::mem::take(&mut self.ui.shelf);
        let mut thumbs = std::mem::take(&mut self.ui.thumbs);
        let mut bitmaps = std::mem::take(&mut self.ui.thumb_bitmaps);
        let thumb_progress = std::mem::take(&mut self.ui.thumb_progress);
        let shelf_tilt = std::mem::take(&mut self.ui.shelf_tilt);
        let (search_focused, search_hwnd, inline_hwnd, dpi_scale) = (
            self.ui.search_focused,
            self.ui.search_hwnd,
            self.ui.inline_hwnd,
            self.ui.dpi_scale,
        );
        let (win_w, win_h, win_max, restored_win, preferred_win) = (
            self.ui.window_width_dip,
            self.ui.window_height_dip,
            self.ui.window_maximized,
            self.ui.restored_window_dip,
            self.ui.preferred_window_dip,
        );
        // 縮圖快取：已移除的套件與內容改變（重新安裝、升級）的套件失效，其餘沿用
        let entries = || {
            let more = input.available.iter().chain(&input.community.widgets);
            input.widgets.iter().chain(more.map(|more| &more.entry))
        };
        let mut gone = thumbs.retain_widgets(|id| entries().any(|w| w.manifest.widget.id == id));
        for w in entries() {
            gone.extend(thumbs.invalidate_content(&w.manifest.widget.id, &w.content_tag));
        }
        for key in gone {
            bitmaps.remove(&key);
        }
        self.ui = ManagerUiState::from_input(&input, false, tab);
        self.ui.status_banner = banner;
        self.ui.install_feedback = install_feedback;
        self.ui.busy_task = busy;
        self.ui.undo = undo.map(|u| rebase_instance_undo(u, tab));
        self.ui.undo_category = undo_category;
        self.ui.undo_font = undo_font;
        self.ui.undo_layout = undo_layout;
        self.ui.undo_list = undo_list.map(|u| u.rebase(tab));
        self.ui.undo_banner = undo_banner;
        self.ui.scenes = scenes;
        self.ui.accounts = accounts;
        self.ui.home = home;
        self.ui.host_options = host_options;
        self.ui.fill_host_options();
        self.ui.last_instance_add = last_instance_add;
        self.ui.hovered = hovered;
        self.ui.font_links_expanded = font_links_expanded;
        self.ui.collapsed = collapsed;
        self.ui.consent = consent;
        restore_transient_interaction(&mut self.ui, interaction);
        self.ui.sidebar_scroll = sidebar_scroll;
        // 三個主要分頁的內容都夠長：同一分頁的重新整理一律保留捲動位置
        if tab == MANAGER_TAB_GALLERY
            || tab == MANAGER_TAB_APPEARANCE
            || tab == MANAGER_TAB_PACKAGES
        {
            self.ui.content_scroll = content_scroll;
        }
        // 鍵盤焦點保留（項目消失時由焦點模型改到鄰近的項目）
        self.ui.focus = focus;
        self.ui.window_active = window_active;
        self.ui.gallery_query = query;
        self.ui.sidebar_view = sidebar_view;
        self.ui.sidebar_page = sidebar_page;
        self.ui.shelf = shelf_state;
        self.ui.rebuild_sidebar();
        self.ui.thumbs = thumbs;
        self.ui.thumb_bitmaps = bitmaps;
        self.ui.thumb_progress = thumb_progress;
        self.ui.shelf_tilt = shelf_tilt;
        self.ui.search_focused = search_focused;
        self.ui.search_hwnd = search_hwnd;
        self.ui.inline_hwnd = inline_hwnd;
        self.ui.dpi_scale = dpi_scale;
        self.ui.window_width_dip = win_w;
        self.ui.window_height_dip = win_h;
        self.ui.window_maximized = win_max;
        self.ui.restored_window_dip = restored_win;
        self.ui.preferred_window_dip = preferred_win;
        self.ui.animating = true;
    }

    /// 清除全部進行中的復原狀態（當使用者執行新的可復原操作時，只保留最新一筆復原橫幅）。
    fn clear_all_undos(&mut self) {
        self.ui.undo = None;
        self.ui.undo_category = None;
        self.ui.undo_font = None;
        self.ui.undo_layout = None;
        self.ui.undo_list = None;
        self.ui.scenes.undo = None;
        self.ui.undo_banner = None;
    }

    /// 復原期限已過（且已離開原分頁）時收起「復原」按鈕與訊息；有改變時回傳 `true`（需要重繪）。
    /// 「堆疊」群組與桌面同步（`FP-90`）：桌面上疊放、移出或解散後把最新的清單換上；
    /// 「已解散堆疊 · 復原」到期時收起。回傳是否需要重畫。
    fn poll_stacks(&mut self, now: Instant) -> bool {
        let mut fresh: Option<ManagerStacksUpdate> = None;
        let _ = (self.on_event)(ManagerHostEvent::QueryStacks(
            self.ui.stacks_revision,
            &mut fresh,
        ));
        let mut changed = false;
        if let Some(update) = fresh.as_mut() {
            self.ui.stacks_revision = update.revision;
            instances::name_stack_members(&self.ui.widgets, &mut update.stacks);
            if update.stacks != self.ui.stacks {
                // 橫幅的位置還要依清單長度修正：不能把清單搬走
                self.ui.stacks.clone_from(&update.stacks);
                changed = true;
            }
        }
        let banner_before = self.ui.stack_banner.is_some();
        if stack_ui::advance_banner(
            &mut self.ui.stack_banner,
            &mut self.ui.stack_banner_seen,
            fresh.as_ref(),
            now,
        ) {
            changed = true;
        }
        // 堆疊復原橫幅送達時展開「堆疊」群組：收合時橫幅畫不出來，管理中心內沒有任何
        // 回饋（浮動復原膠囊不含堆疊復原，系統匣是唯一的替代路徑）。
        if !banner_before && self.ui.stack_banner.is_some() {
            self.ui.collapsed.stacks = false;
        }
        if self
            .ui
            .stack_banner
            .as_ref()
            .is_some_and(|b| b.collapsing_from.is_some())
        {
            // 收合動畫逐幀推進
            self.ui.animating = true;
        }
        changed
    }

    fn expire_undo(&mut self, now: Instant) -> bool {
        let tab = self.ui.active_tab;
        let mut changed = false;
        if self.ui.undo.as_ref().is_some_and(|u| {
            u.is_over(now) || should_expire_undo(u.origin_tab, u.left_origin, u.until, tab, now)
        }) {
            self.ui.undo = None;
            changed = true;
        }
        if self
            .ui
            .undo_category
            .as_ref()
            .is_some_and(|u| should_expire_undo(u.origin_tab, u.left_origin, u.until, tab, now))
        {
            self.ui.undo_category = None;
            changed = true;
        }
        if self
            .ui
            .undo_font
            .as_ref()
            .is_some_and(|u| should_expire_undo(u.origin_tab, u.left_origin, u.until, tab, now))
        {
            self.ui.undo_font = None;
            changed = true;
        }
        if self
            .ui
            .undo_layout
            .as_ref()
            .is_some_and(|u| should_expire_undo(u.origin_tab, u.left_origin, u.until, tab, now))
        {
            self.ui.undo_layout = None;
            changed = true;
        }
        if self
            .ui
            .undo_list
            .as_ref()
            .is_some_and(|u| should_expire_undo(u.origin_tab, u.left_origin, u.until, tab, now))
        {
            self.ui.undo_list = None;
            changed = true;
        }
        if self
            .ui
            .scenes
            .undo
            .as_ref()
            .is_some_and(|u| should_expire_undo(u.origin_tab, u.left_origin, u.until, tab, now))
        {
            self.ui.scenes.undo = None;
            changed = true;
        }
        if changed
            && self.ui.undo.is_none()
            && self.ui.undo_category.is_none()
            && self.ui.undo_font.is_none()
            && self.ui.undo_layout.is_none()
            && self.ui.undo_list.is_none()
            && self.ui.scenes.undo.is_none()
        {
            clear_expired_undo_banner(&mut self.ui);
        }
        changed
    }

    /// 關閉同意面板並把使用者的選擇告訴宿主。
    fn close_consent(&mut self, install: bool) {
        let Some(view) = self.ui.consent.take() else {
            return;
        };
        self.ui.consent_scroll = 0.0;
        if let Some(widget) = view.community {
            // 社群小工具：同意之後才下載，進度就在那一列上
            if install {
                self.community_command(CommunityCommand::Install(widget.id.clone()));
            }
            return;
        }
        let mut error: Option<String> = None;
        let _ = (self.on_event)(ManagerHostEvent::ConfirmInstall {
            install,
            error: &mut error,
        });
        if let Some(err) = error {
            self.ui.status_banner = Some(err);
        } else if install {
            let _ = self.poll_host_task();
        } else {
            self.ui.status_banner = Some("已取消安裝，未變更任何小工具".to_string());
        }
    }

    /// 系統外觀改變：向宿主取得最新狀態（宿主同時更新桌面小工具），必要時切換管理中心配色。
    fn refresh_system_appearance(&mut self, hwnd: HWND) {
        let mut light = self.ui.system_light;
        let mut high_contrast = self.ui.system_high_contrast;
        let _ = (self.on_event)(ManagerHostEvent::SystemAppearance {
            light: &mut light,
            high_contrast: &mut high_contrast,
        });
        self.ui.system_light = light;
        self.ui.system_high_contrast = high_contrast;
        self.ui.system_transparency = deskkit_common::system_prefs::current().transparency;
        if self.ui.recompute_theme() {
            apply_dwm_chrome(hwnd, !matches!(self.ui.theme, ThemeMode::Light));
        }
        self.ui.last_frame = Instant::now();
        self.redraw(hwnd);
    }

    /// 把使用者選的資料夾或 `.dkwidget` 檔交給宿主驗證；成功時顯示同意面板，失敗時以橫幅說明原因。
    fn review_install_path(&mut self, path: &Path) {
        self.ui.status_banner = None;
        let mut consent: Option<ConsentSummary> = None;
        let mut error: Option<String> = None;
        let _ = (self.on_event)(ManagerHostEvent::ReviewInstall {
            dir: path,
            consent: &mut consent,
            error: &mut error,
        });
        match consent {
            Some(summary) => {
                self.ui.consent = Some(ManagerConsentView {
                    summary,
                    source_dir: path.display().to_string(),
                    community: None,
                });
                self.ui.consent_scroll = 0.0;
            }
            None => {
                self.ui.status_banner =
                    Some(error.unwrap_or_else(|| "沒有安裝任何小工具（套件無效）".to_string()));
            }
        }
    }

    /// 向宿主查詢軟體更新列（版本號相同時宿主不複製內容）。畫面需要更新時回傳 `true`。
    fn poll_update(&mut self) -> bool {
        let mut fresh: Option<ManagerUpdateView> = None;
        let _ = (self.on_event)(ManagerHostEvent::QueryUpdate(
            self.ui.update.revision,
            &mut fresh,
        ));
        let Some(view) = fresh else {
            return false;
        };
        if view == self.ui.update {
            return false;
        }
        let reduce = crate::animator::reduce_motion();
        if let Some(progress) = &view.progress {
            let target = f32::from(progress.permille.min(1000)) / 1000.0;
            if self.ui.update.progress.is_none() || reduce {
                self.ui.update_progress = SpringVal::new(target);
            } else {
                self.ui.update_progress.set(target);
            }
        }
        // 狀態改變（不是同一狀態內的文字或進度更新）：舊內容淡出、新內容淡入
        if !reduce && update_ui::state_changed(&self.ui.update, &view) {
            self.ui.update_prev = Some(std::mem::replace(&mut self.ui.update, view));
            self.ui.update_fade = SpringVal::new(0.0);
            self.ui.update_fade.set(1.0);
        } else {
            self.ui.update = view;
        }
        self.ui.sync_targets();
        self.ui.animating = true;
        true
    }

    /// 桌面上的變更（右鍵選單、堆疊、情境）與卡片要求開啟的設定頁。回傳 `(需要重畫, 帶到前景)`。
    fn poll_desktop_request(&mut self) -> (bool, bool) {
        let mut request = ManagerDesktopRequest::default();
        // 工作表開著時不換頁：關閉後才切過去
        let can_switch = self.ui.consent.is_none()
            && self.ui.scenes.sheet.is_none()
            && !self.ui.accounts.sheet_open();
        let _ = (self.on_event)(ManagerHostEvent::PollDesktopRequest {
            can_switch,
            request: &mut request,
        });
        let ManagerDesktopRequest {
            refresh,
            removed,
            drop_undo,
            focus,
            raise,
        } = request;
        if drop_undo && self.ui.undo.take().is_some() {
            clear_expired_undo_banner(&mut self.ui);
        }
        if let Some(row) = self.row_of(removed.as_deref()) {
            self.arm_instance_undo(row);
        }
        if refresh {
            self.refresh_from_host();
        }
        let tab = focus.as_deref().and_then(|key| {
            focus_page(key).or_else(|| {
                self.row_of(Some(key))
                    .map(|row| row + MANAGER_FIRST_WIDGET_TAB)
            })
        });
        if let Some(tab) = tab {
            self.switch_tab(tab);
        }
        if focus.as_deref() == Some(MANAGER_FOCUS_SCENES) {
            self.ui.reveal_scenes();
        }
        (refresh || drop_undo || tab.is_some(), raise)
    }

    /// [`Self::poll_desktop_request`]，並讓標題列跟上從系統匣或情境改變的主題。
    fn follow_desktop(&mut self, hwnd: HWND) -> (bool, bool) {
        let before = self.ui.theme;
        let outcome = self.poll_desktop_request();
        if self.ui.theme != before {
            apply_dwm_chrome(hwnd, !matches!(self.ui.theme, ThemeMode::Light));
        }
        outcome
    }

    /// 實例鍵目前在清單的第幾列。
    fn row_of(&self, instance_key: Option<&str>) -> Option<usize> {
        let key = instance_key?;
        self.ui.widgets.iter().position(|w| w.instance_key == key)
    }

    /// 對話框要處理的小工具（實例鍵）。
    fn modal_target(&self, modal: &PendingModal) -> Option<String> {
        let row = match modal {
            PendingModal::ActionPrompt { w_idx, .. } => Some(*w_idx),
            PendingModal::AddCategory { assign_widget } => *assign_widget,
            _ => None,
        };
        row.and_then(|row| self.ui.widgets.get(row))
            .map(|w| w.instance_key.clone())
    }

    /// 系統匣「結束」、`--quit` 或登出／關機等著管理中心關閉。
    fn exit_requested(&mut self) -> bool {
        let mut pending = false;
        let _ = (self.on_event)(ManagerHostEvent::ExitPending(&mut pending));
        pending
    }

    /// 管理中心開著時的一個影格：推進桌面小工具，再處理宿主送來的狀態、預覽與背景工作。
    /// `show_manager_center` 的迴圈與系統巢狀迴圈（移動、縮放、視窗選單）共用。
    fn pump_frame(&mut self, hwnd: HWND) -> FrameOutcome {
        // 系統匣「結束」、`--quit` 或登出／關機：立即關閉（不播退場動畫），由宿主寫入資料並結束
        if self.exit_requested() {
            return FrameOutcome {
                exit_pending: true,
                ..FrameOutcome::default()
            };
        }
        // 桌面小工具的拖移落點預覽、磁吸歸位、彈簧動畫與遙測刷新
        self.report_cover(hwnd);
        let desktop_busy = (self.on_event)(ManagerHostEvent::DesktopTick);
        let (desktop_changed, raise) = self.follow_desktop(hwnd);
        self.poll_shelf_drag(hwnd);
        // 背景工作（安裝、匯出診斷包）進度與復原橫幅到期檢查
        self.poll_install_request();
        if desktop_changed
            | self.poll_backdrop()
            | self.poll_show_updates()
            | self.poll_host_task()
            | self.poll_update()
            | self.poll_community()
            | self.expire_undo(Instant::now())
            | self.poll_stacks(Instant::now())
            | self.poll_scenes(Instant::now())
            | self.poll_accounts(hwnd)
            | self.poll_home(hwnd)
            | self.poll_host_options(Some(Instant::now()))
        {
            self.ui.last_frame = Instant::now();
            self.redraw(hwnd);
        }
        // 縮圖：每格最多 `THUMB_FRAME_BUDGET`，之間回到訊息迴圈（輸入一到就讓出）
        let thumbs = self.pump_thumbnails(hwnd);
        let wait_ms = match thumbs {
            gallery_runtime::ThumbPump::Busy => 0,
            _ if desktop_busy || self.ui.animating || self.shelf_drag.is_active() => 8,
            gallery_runtime::ThumbPump::Waiting => {
                let poll = self.ui.thumb_progress.poll_wait_ms(Instant::now());
                poll.min(self.refresh_wait_ms())
            }
            // 閒置等待（`FP-11`）：只等到宿主的下一個期限、需要輪詢的狀態或下一次預覽更新
            gallery_runtime::ThumbPump::Idle => self.idle_wait_ms().min(self.refresh_wait_ms()),
        };
        FrameOutcome {
            exit_pending: false,
            wait_ms,
            release_capture: self.shelf_drag.take_release_capture(),
            raise,
        }
    }

    /// 有待處理的 `.dkwidget` 安裝要求時切到「系統」並排入審閱（同意面板開著或背景工作進行中時等下一輪）。
    fn poll_install_request(&mut self) {
        if self.pending_modal.is_some() || self.ui.consent.is_some() || self.ui.busy_task.is_some()
        {
            return;
        }
        let mut request: Option<PathBuf> = None;
        let _ = (self.on_event)(ManagerHostEvent::PollInstallRequest(&mut request));
        if let Some(path) = request {
            self.request_review(path);
        }
    }

    /// 宿主要求顯示「軟體更新」時切到「系統」並在下一次繪製時捲到該卡片。畫面需要更新時回傳 `true`。
    fn poll_show_updates(&mut self) -> bool {
        let mut show = false;
        let _ = (self.on_event)(ManagerHostEvent::PollShowUpdates(&mut show));
        if !show {
            return false;
        }
        if self.ui.active_tab != MANAGER_TAB_PACKAGES {
            self.switch_tab(MANAGER_TAB_PACKAGES);
        }
        self.ui.scroll_to_updates = true;
        self.ui.animating = true;
        true
    }

    /// 審閱一個套件路徑（拖放、收件匣）：切到「系統」，在 `WndProc` 外開始同意流程。
    fn request_review(&mut self, path: PathBuf) {
        if self.ui.busy_task.is_some() {
            self.ui.status_banner = Some("另一項工作正在進行，請稍後再安裝".to_string());
            return;
        }
        if self.ui.active_tab != MANAGER_TAB_PACKAGES {
            self.switch_tab(MANAGER_TAB_PACKAGES);
        }
        self.pending_modal = Some(PendingModal::ReviewPath(path));
    }

    /// 閒置等待（`FP-11`）：背景工作進行中或復原橫幅顯示中每 250 ms 檢查一次，
    /// 否則只等到宿主的下一個桌面期限（沒有就無限等待，由輸入或背景完成通知喚醒）。
    fn idle_wait_ms(&mut self) -> u32 {
        let polling = self.ui.busy_task.is_some()
            || self.ui.undo.is_some()
            || self.ui.undo_category.is_some()
            || self.ui.undo_font.is_some()
            || self.ui.undo_layout.is_some()
            || self.ui.undo_list.is_some()
            || self.ui.scenes.undo.is_some()
            || self.ui.accounts.busy()
            || self.ui.stack_banner.is_some();
        let mut host: Option<u32> = None;
        let mut paused = false;
        let _ = (self.on_event)(ManagerHostEvent::IdleWait {
            wait_ms: &mut host,
            paused: &mut paused,
        });
        let fallback = if polling { 250 } else { u32::MAX };
        host.map_or(fallback, |ms| ms.min(fallback))
    }

    fn desktop_paused(&mut self) -> bool {
        let mut host: Option<u32> = None;
        let mut paused = false;
        let _ = (self.on_event)(ManagerHostEvent::IdleWait {
            wait_ms: &mut host,
            paused: &mut paused,
        });
        paused
    }

    /// 向宿主查詢背景工作狀態並更新畫面；狀態有變化時回傳 `true`（需要重繪）。
    fn poll_host_task(&mut self) -> bool {
        let mut status = ManagerTaskStatus::Idle;
        let _ = (self.on_event)(ManagerHostEvent::PollTask(&mut status));
        let installed = if let ManagerTaskStatus::Installed { message, widget_id } = &status {
            self.ui.install_feedback = Some(InstallFeedback::new(
                message.clone(),
                widget_id.clone(),
                Instant::now(),
            ));
            true
        } else {
            false
        };
        let (busy, banner, refresh) = apply_task_status(self.ui.busy_task.as_deref(), status);
        let changed = busy != self.ui.busy_task || banner.is_some() || refresh;
        self.ui.busy_task = busy;
        if refresh {
            self.refresh_from_host();
        }
        // 安裝完成的回饋在「安裝小工具」列上；標題列不再重複同一句
        if let Some(text) = banner.filter(|_| !installed) {
            self.ui.status_banner = Some(text);
        }
        changed
    }

    #[allow(clippy::too_many_lines)]
    fn handle_click(&mut self, hwnd: HWND, hit: HitId) {
        let mut live_changed = false;
        match hit {
            HitId::CloseButton => {
                self.accepted = true;
                self.done = true;
                // SAFETY: 請求關閉管理中心（所有修改皆已即時生效）。
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                return;
            }
            HitId::MinimizeButton => {
                // 延後至釋放 `RefCell` 借用後再呼叫 `ShowWindow`，確保同步送達的 `WM_SIZE`／`WM_WINDOWPOSCHANGED` 不被阻擋
                self.pending_window_cmd = Some(SW_MINIMIZE);
                return;
            }
            HitId::MaximizeButton => {
                // SAFETY: `hwnd` 為本執行緒擁有的有效視窗。
                let cmd = unsafe {
                    if IsZoomed(hwnd).as_bool() {
                        SW_RESTORE
                    } else {
                        SW_MAXIMIZE
                    }
                };
                self.pending_window_cmd = Some(cmd);
                return;
            }
            HitId::NavTab(tab) => {
                if tab == MANAGER_TAB_GALLERY {
                    // 點「小工具」：回到全部類別的頂端
                    self.ui.shelf.category = ia::SHELF_CATEGORY_ALL.to_string();
                    self.ui.shelf.content = None;
                    self.ui.content_scroll = SpringVal::new(0.0);
                    self.ui.animating = true;
                }
                self.switch_tab(tab);
            }
            // 可收合群組標題：只切換收合狀態（影響繪製），不需宿主變更（漸進式揭露）
            HitId::ToggleGroup(group) => {
                self.ui.collapsed.toggle(group);
            }
            HitId::ShelfCategory(_)
            | HitId::ShelfTree(_)
            | HitId::ShelfContent(_)
            | HitId::ShelfFold(..)
            | HitId::ShelfFoldAll
            | HitId::ShelfOthers(..)
            | HitId::ShelfInstall(_)
            | HitId::CommunityConnect
            | HitId::CommunityRetry
            | HitId::CommunityLink(..)
            | HitId::ShelfCard(..)
            | HitId::ShelfAdd(..)
            | HitId::ShelfSize(_)
            | HitId::ShelfSizeLevel(_)
            | HitId::GallerySearch => {
                live_changed = self.handle_gallery_click(hwnd, &hit);
            }
            HitId::AccentSeg(idx) => {
                let follow = idx == 0;
                if follow != self.ui.accent_follows_system {
                    self.ui.accent_follows_system = follow;
                    // 落點框等常駐元件也讀同一個選擇
                    deskkit_common::system_prefs::set_accent_follows_system(follow);
                    self.ui.animating = true;
                    live_changed = true;
                }
            }
            HitId::UpdateRateSeg(idx) => {
                live_changed = update_rate_ui::choose(&mut self.ui, idx);
            }
            HitId::ThemeSeg(idx) => {
                if self.ui.system_high_contrast {
                    return;
                }
                let (follows, preferred) = seg_index_to_theme(idx, self.ui.preferred_theme);
                self.ui.theme_follows_system = follows;
                self.ui.preferred_theme = preferred;
                self.ui.recompute_theme();
                self.ui.animating = true;
                apply_dwm_chrome(hwnd, !matches!(self.ui.theme, ThemeMode::Light));
                live_changed = true;
            }
            HitId::WelcomeDismiss
            | HitId::RecoveryDismiss
            | HitId::RecoveryOpenReports
            | HitId::RecoveryExitSafeMode
            | HitId::RecoveryReviewWidgets
            | HitId::RecoveryLoadOthers
            | HitId::RetryWidget(_)
            | HitId::OpenLogFolder
            | HitId::OpenStartupSettings
            | HitId::UndoRemoval
            | HitId::UndoResetLayout
            | HitId::ConsentInstall
            | HitId::ConsentCancel => {
                self.handle_feedback_click(&hit);
            }
            HitId::SceneRename(i) => self.open_scene_rename(hwnd, i),
            HitId::SceneSwitch(_)
            | HitId::SceneDelete(_)
            | HitId::SceneAdd
            | HitId::SceneExport
            | HitId::SceneImport
            | HitId::SceneSheet(_)
            | HitId::SceneUndo => self.handle_scene_click(&hit),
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
            HitId::ToggleSonomaFade => {
                self.ui.sonoma_fade = !self.ui.sonoma_fade;
                self.ui.animating = true;
                live_changed = true;
            }
            HitId::BtnResetLayout => {
                self.ui.reset_layout = true;
                self.clear_all_undos();
                self.ui.undo_layout = Some(PendingLayoutUndo {
                    origin_tab: self.ui.active_tab,
                    left_origin: false,
                    until: Instant::now() + UNDO_REMOVAL_WINDOW,
                });
                self.ui.status_banner = Some("已重新排列小工具".to_string());
                self.ui.undo_banner = self.ui.status_banner.clone();
                live_changed = true;
            }
            // 載入失敗列的「重新安裝…」與「安裝套件」延遲至 WndProc 外開啟資料夾選擇器（A1：零重入別名且桌面不停住）
            HitId::BtnInstallPackage | HitId::ReinstallWidget(_) => {
                if self.ui.busy_task.is_some() {
                    return;
                }
                self.pending_modal = Some(PendingModal::InstallPackage);
                return;
            }
            HitId::BtnInstallPackageFile => {
                if self.ui.busy_task.is_some() {
                    return;
                }
                self.pending_modal = Some(PendingModal::InstallPackageFile);
                return;
            }
            HitId::UpdateAction => {
                if let Some(action) = self.ui.update.action {
                    let _ = (self.on_event)(ManagerHostEvent::UpdateCommand(
                        ManagerUpdateCommand::Run(action),
                    ));
                    let _ = self.poll_update();
                }
            }
            HitId::UpdateLink(idx) => {
                if let Some((_, action)) = self.ui.update.links.get(idx).cloned() {
                    let _ = (self.on_event)(ManagerHostEvent::UpdateCommand(
                        ManagerUpdateCommand::Run(action),
                    ));
                    let _ = self.poll_update();
                }
            }
            HitId::ToggleCommunityCheck => self.toggle_community_check(),
            HitId::ToggleAutoUpdate => {
                let enable = !self.ui.update.auto_check;
                let _ = (self.on_event)(ManagerHostEvent::UpdateCommand(
                    ManagerUpdateCommand::SetAutoCheck(enable),
                ));
                let _ = self.poll_update();
                self.ui.animating = true;
            }
            HitId::BtnExportDiagnostics => {
                if self.ui.busy_task.is_some() {
                    return;
                }
                self.pending_modal = Some(PendingModal::ExportDiagnostics);
                return;
            }
            HitId::NotifyGlobal | HitId::NotifyWidget(_) => {
                if let Some((widget_id, enabled)) = notify_ui::apply_local(&mut self.ui, &hit) {
                    let _ = (self.on_event)(ManagerHostEvent::SetNotifications {
                        widget_id: widget_id.as_deref(),
                        enabled,
                    });
                    self.ui.animating = true;
                }
            }
            HitId::OpenNotifySettings => {
                let _ = (self.on_event)(ManagerHostEvent::OpenNotificationSettings);
            }
            HitId::ToggleAutostart if self.ui.autostart.blocked_by_windows => {
                // Windows 的啟動設定擋住了 DeskKit：DeskKit 不能（也不該）改寫那個設定，改帶使用者過去
                let _ = (self.on_event)(ManagerHostEvent::OpenStartupSettings);
            }
            HitId::ToggleAutostart => {
                let mut result: Option<AutostartView> = None;
                let enable = !self.ui.autostart.enabled;
                let _ = (self.on_event)(ManagerHostEvent::SetAutostart {
                    enable,
                    result: &mut result,
                });
                // 開關一律顯示宿主讀回的實際狀態
                if let Some(actual) = result {
                    if actual.enabled != enable {
                        self.ui.status_banner =
                            Some("無法變更「登入時自動啟動」，請稍後再試".to_string());
                    }
                    self.ui.autostart = actual;
                } else {
                    self.ui.status_banner =
                        Some("無法變更「登入時自動啟動」，請稍後再試".to_string());
                }
                self.ui.animating = true;
            }
            HitId::WidgetShow(_)
            | HitId::WidgetDuplicate(_)
            | HitId::WidgetRemove(_)
            | HitId::SidebarDuplicate(_)
            | HitId::SidebarRemove(_) => self.handle_instance_click(hwnd, &hit),
            HitId::WidgetSizeSeg(..) | HitId::WidgetSizeLevel(..) => {
                let (HitId::WidgetSizeSeg(w_idx, _) | HitId::WidgetSizeLevel(w_idx, _)) = hit
                else {
                    return;
                };
                if let Some(entry) = self.ui.widgets.get_mut(w_idx) {
                    let sizes = &entry.manifest.widget.sizes;
                    let picked = match hit {
                        HitId::WidgetSizeLevel(_, level) => level.pick(entry.selected_size, sizes),
                        HitId::WidgetSizeSeg(_, s_idx) => sizes.get(s_idx).copied(),
                        _ => None,
                    };
                    if let Some(sz) = picked {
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
                    entry.card_changed_settings.retain(|k| *k != key);
                    entry
                        .config_values
                        .insert(key.clone(), if cur { "false" } else { "true" }.to_string());
                    if shared_fields::is_shared(&key) {
                        shared_fields::spread(&mut self.ui.widgets, w_idx, &key);
                    } else {
                        self.ui
                            .config_dirty_widgets
                            .insert(entry.instance_key.clone());
                    }
                    self.ui.animating = true;
                    live_changed = true;
                }
            }
            HitId::ConfigChoice(w_idx, key, opt_idx) => {
                if let Some(entry) = self.ui.widgets.get_mut(w_idx) {
                    if let Some(field) = entry.manifest.config.iter().find(|f| f.key == key) {
                        if let Some(opt) = field.options.get(opt_idx) {
                            if entry.config_values.get(&key) != Some(&opt.value) {
                                entry.card_changed_settings.retain(|k| *k != key);
                            }
                            entry.config_values.insert(key, opt.value.clone());
                            self.ui
                                .config_dirty_widgets
                                .insert(entry.instance_key.clone());
                            self.ui.animating = true;
                            live_changed = true;
                        }
                    }
                }
            }
            HitId::ConfigDropdown(w_idx, key) => {
                // 再按一次同一個控制項：關閉
                if !self.ui.close_menu() {
                    let _ = self.poll_host_options(None);
                    self.ui.fill_host_options();
                    if let Some(menu) = config_choice_menu(&self.ui, w_idx, &key) {
                        self.open_menu(hwnd, menu);
                        return;
                    }
                }
            }
            HitId::MenuItem(index) => {
                self.pick_menu_item(hwnd, index);
                return;
            }
            HitId::MenuPanel => return,
            HitId::MenuBackdrop => {
                self.ui.close_menu();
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
                if folder_field::is_folder(&self.ui, w_idx, &key) {
                    self.pending_modal = Some(PendingModal::PickConfigFolder { w_idx, key });
                } else {
                    self.open_inline_edit(hwnd, w_idx, &key);
                }
            }
            HitId::Account(w_idx, hit) => self.handle_account_click(hwnd, w_idx, hit),
            HitId::Home(w_idx, hit) => self.handle_home_click(hwnd, w_idx, hit),
            HitId::Device(w_idx, hit) => live_changed = self.handle_device_click(w_idx, hit),
            HitId::List(w_idx, key, hit) => {
                live_changed = self.handle_list_click(hwnd, w_idx, &key, &hit);
            }
            HitId::UndoListItem => live_changed = self.undo_list_item(hwnd),
            HitId::InlineEditReveal => {
                if let Some(edit) = self.ui.inline_edit.as_mut() {
                    if edit.sensitive {
                        edit.revealed = !edit.revealed;
                        if let Some(field) = self.inline_field.as_mut() {
                            field.set_masked(!edit.revealed);
                            field.focus();
                        }
                    }
                }
            }
            HitId::InlineEditCommit => {
                live_changed = self.commit_inline_edit(hwnd);
            }
            HitId::InlineEditCancel => {
                self.cancel_inline_edit(hwnd);
            }
            HitId::WidgetAction(w_idx, a_idx) => {
                if let Some(entry) = self.ui.widgets.get(w_idx) {
                    if let Some(act) = entry.manifest.actions.get(a_idx).cloned() {
                        if act.prompt_text {
                            self.pending_modal = Some(PendingModal::ActionPrompt {
                                w_idx,
                                action: Box::new(act),
                            });
                            return;
                        }
                        let widget_id = entry.instance_key.clone();
                        self.ui.status_banner = Some(format!("已執行「{}」", act.label));
                        self.ui.triggered_actions.push(ManagerActionTrigger {
                            widget_id,
                            action_id: act.id,
                            payload: None,
                        });
                        live_changed = true;
                    }
                }
            }
            HitId::WidgetUninstall(w_idx) => self.ask_uninstall(w_idx),
            HitId::ToneSwatch(target, idx) => {
                if self.ui.system_high_contrast {
                    return;
                }
                let next = self.current_tone_for(target).with_swatch(idx);
                if self.apply_tone_for(target, next) {
                    live_changed = true;
                }
            }
            HitId::ToneSlider(target, kind) => {
                if self.ui.system_high_contrast {
                    return;
                }
                // 鍵盤 Space/Enter 啟動滑桿時往前微調一格
                let next = tone_ui::step_slider(self.current_tone_for(target), kind, 5);
                if self.apply_tone_for(target, next) {
                    live_changed = true;
                }
            }
            HitId::ToneShadow(target) => {
                if self.ui.system_high_contrast {
                    return;
                }
                let tone = self.ui.tone_of(target);
                let next = WidgetToneConfig {
                    shadow: !tone.shadow,
                    ..tone
                };
                if self.apply_tone_for(target, next) {
                    self.ui.animating = true;
                    live_changed = true;
                }
            }
            HitId::ToneReset(target) => {
                if self.ui.system_high_contrast {
                    return;
                }
                if self.apply_tone_for(target, WidgetToneConfig::default()) {
                    self.ui.status_banner = Some("已還原預設色調".to_string());
                    live_changed = true;
                }
            }
            HitId::WidgetToneMode(w_idx, mode) => {
                if self.ui.system_high_contrast {
                    return;
                }
                if let Some(entry) = self.ui.widgets.get_mut(w_idx) {
                    let changed = if mode == 0 {
                        entry.tone_override.take().is_some()
                    } else if entry.tone_override.is_none() {
                        entry.tone_override = Some(self.ui.widget_tone);
                        true
                    } else {
                        false
                    };
                    if changed {
                        self.ui.animating = true;
                        live_changed = true;
                    }
                }
            }
            HitId::WidgetInfoToggle(w_idx) => {
                self.ui.info_popover = if self.ui.info_popover == Some(w_idx) {
                    None
                } else {
                    Some(w_idx)
                };
            }
            HitId::WidgetInfoDismiss => {
                self.ui.info_popover = None;
            }
            HitId::WidgetInfoCopyId(w_idx) => {
                if let Some(entry) = self.ui.widgets.get(w_idx) {
                    let id = entry.manifest.widget.id.clone();
                    let _ = (self.on_event)(ManagerHostEvent::CopyToClipboard(id.clone()));
                    self.ui.status_banner = Some(format!("已複製識別碼「{id}」"));
                }
            }
            HitId::WidgetAdvancedToggle(w_idx) => {
                if let Some(entry) = self.ui.widgets.get(w_idx) {
                    let key = entry.instance_key.clone();
                    if !self.ui.advanced_open.remove(&key) {
                        self.ui.advanced_open.insert(key);
                    }
                    remember_advanced_open(&self.ui.advanced_open);
                }
            }
            HitId::WidgetAppearanceToggle(w_idx) => {
                if !self.ui.disclosed.insert(w_idx) {
                    self.ui.disclosed.remove(&w_idx);
                }
            }
            HitId::SidebarView(_)
            | HitId::GalleryAddCategory
            | HitId::RenameCustomCategory(_)
            | HitId::DeleteCustomCategory(_)
            | HitId::UndoCategoryDelete => {
                live_changed = self.handle_category_click(hwnd, hit);
            }
            HitId::GlobalFont(_)
            | HitId::ImportFontFile
            | HitId::RemoveImportedFont(_)
            | HitId::UndoFontRemove
            | HitId::ToggleFontLinks
            | HitId::OpenRecommendedFont(_)
            | HitId::WidgetFontMode(..)
            | HitId::WidgetFont(..) => {
                live_changed = self.handle_font_click(hit);
            }
            HitId::StackMoveUp(..)
            | HitId::StackMoveDown(..)
            | HitId::StackShowOnTop(..)
            | HitId::StackAutoRotate(_)
            | HitId::StackDissolve(_) => {
                if let Some(edit) = stack_ui::apply_local(&mut self.ui.stacks, &hit) {
                    self.ui.stack_edits.push(edit);
                    self.ui.animating = true;
                    live_changed = true;
                }
            }
            HitId::StackUndo => {
                let Some(banner) = self.ui.stack_banner.as_mut() else {
                    return;
                };
                // 送出後立即收合（宿主確認後清單會換成復原後的內容）
                banner.collapsing_from.get_or_insert_with(Instant::now);
                let Some(op_id) = banner.undo else {
                    return;
                };
                self.ui.stack_edits.push(ManagerStackEdit::Undo { op_id });
                self.ui.animating = true;
                live_changed = true;
            }
        }
        self.drop_hidden_inline_edit(hwnd);
        if live_changed {
            self.emit_live_change();
        }
        self.ui.last_frame = Instant::now();
        self.redraw(hwnd);
    }

    /// 編輯中的文字設定已不在頁面上（條件不再成立，或「進階設定」收合了）：取消編輯，
    /// 鍵盤輸入不會繼續送到看不見的輸入欄。
    fn drop_hidden_inline_edit(&mut self, hwnd: HWND) {
        if inline_edit_hidden(&self.ui) {
            self.cancel_inline_edit(hwnd);
        }
    }

    /// 開啟選單：先把錨點控制項捲到看得見（輔助技術可能展開畫面外的控制項），再顯示並移入焦點。
    ///
    /// 選定後由 [`Self::menu_picked`] 依 [`MenuOwner`] 處理；關閉後焦點回到錨點控制項。
    pub(super) fn open_menu(&mut self, hwnd: HWND, mut menu: MenuPopover) {
        self.ui.close_menu();
        let anchor = a11y::hit_key(&menu.anchor);
        self.ui.focus.set(Some(anchor));
        self.scroll_focus_into_view();
        // 捲動直接到位：選單以控制項的位置定位，開啟後不能再移動
        self.ui.content_scroll.snap();
        if deskkit_common::system_prefs::reduce_motion() {
            menu.anim.snap();
        }
        // 正在輸入文字時按鍵會送到原生輸入欄：先收回鍵盤焦點，方向鍵與輸入找項目才會作用在選單
        search_field::focus_window(hwnd);
        self.ui.menu = Some(menu);
        self.ui.sync_menu_focus();
        self.ui.animating = true;
        self.after_input(hwnd);
    }

    /// 選定選單的第 `index` 列（滑鼠、鍵盤與輔助技術共用）：停用的項目不做任何事。
    pub(super) fn pick_menu_item(&mut self, hwnd: HWND, index: usize) {
        let Some(menu) = self.ui.menu.as_mut() else {
            return;
        };
        let Some(id) = menu
            .item(index)
            .filter(|item| !item.disabled)
            .map(|item| item.id.clone())
        else {
            return;
        };
        let owner = menu.owner.clone();
        if menu.kind == MenuKind::Choice {
            // 選單消失前先讓輔助技術讀到新的選取狀態（`SelectionItem` 事件）
            menu.check(&id);
            a11y::refresh(&mut self.ui);
            self.sync_uia();
        }
        self.ui.close_menu();
        self.menu_picked(hwnd, owner, &id);
    }

    /// 選單選定項目後的動作。新的選單用途在這裡加上 [`MenuOwner`] 的一個分支。
    fn menu_picked(&mut self, hwnd: HWND, owner: MenuOwner, id: &str) {
        match owner {
            MenuOwner::Account(w_idx, target) => self.account_menu_picked(hwnd, w_idx, &target, id),
            MenuOwner::Home(w_idx, target) => self.home_menu_picked(hwnd, w_idx, &target, id),
            MenuOwner::ListItem(w_idx, key, index) => {
                self.list_menu_picked(hwnd, (w_idx, &key, index), id);
            }
            MenuOwner::ListAdd(w_idx, key) => self.list_add_picked(hwnd, w_idx, &key, id),
            MenuOwner::ConfigChoice(w_idx, key) => {
                let option = self
                    .ui
                    .widgets
                    .get(w_idx)
                    .and_then(|e| e.manifest.config.iter().find(|f| f.key == key))
                    .and_then(|f| f.options.iter().position(|o| o.value == id));
                match option {
                    Some(o) => self.handle_click(hwnd, HitId::ConfigChoice(w_idx, key, o)),
                    None => self.after_input(hwnd),
                }
            }
        }
    }

    /// 開啟指定文字設定列的就地編輯欄位（預填現值，機密欄位預設以 `•` 遮罩；若靠近視區底端則自動捲入視野，對應 A3 / P0-3）。
    fn open_inline_edit(&mut self, hwnd: HWND, w_idx: usize, key: &str) {
        let Some(entry) = self.ui.widgets.get(w_idx) else {
            return;
        };
        let field_label = entry
            .manifest
            .config
            .iter()
            .find(|f| f.key == key)
            .map_or_else(|| key.to_string(), |f| f.label.clone());
        let sensitive = is_sensitive_config_key(key);
        let edit = InlineEditState {
            w_idx,
            key: key.to_string(),
            sensitive,
            revealed: false,
            draft: entry.config_values.get(key).cloned().unwrap_or_default(),
            field_rect: None,
            scene: None,
        };
        let placeholder = if sensitive {
            "輸入密鑰或私人網址（留空儲存可清除）"
        } else {
            "輸入內容（留空儲存可清除）"
        };
        self.begin_inline_edit(hwnd, edit, &field_label, placeholder);
    }

    /// 顯示原生輸入欄並開始編輯（文字設定列與帳號的輸入步驟共用）。
    fn begin_inline_edit(
        &mut self,
        hwnd: HWND,
        edit: InlineEditState,
        accessible_name: &str,
        placeholder: &str,
    ) {
        // 改到別的欄位編輯：帳號步驟或清單中已輸入的內容先收回
        self.stash_step_draft();
        self.stash_home_draft();
        self.stash_list_draft();
        let (sensitive, initial) = (edit.sensitive, edit.draft.clone());
        self.ui.inline_edit = Some(edit);
        if self.inline_field.is_none() {
            self.inline_field = inline_field::InlineTextField::create(hwnd);
        }
        if let Some(field) = self.inline_field.as_mut() {
            self.ui.inline_hwnd = field.hwnd_value();
            field.set_accessible_name(accessible_name);
            field.set_masked(sensitive);
            field.set_placeholder(placeholder);
            field.set_text(&initial);
            field.select_all();
        }
        self.redraw(hwnd);
        // 若展開後輸入框超出視窗底部或頂部，立即捲動使其完整進入可見區並重新定位原生 `EDIT`（P0-3）
        let editing = self.ui.inline_edit.as_ref();
        let room_below = editing.map_or(0.0, list_field::room_below);
        if let Some(rect) = editing.and_then(|e| e.field_rect) {
            let margin_bottom = self.ui.window_height_dip - 22.0 - room_below;
            let margin_top = TITLE_BAR_H + 6.0;
            let delta = if rect.bottom > margin_bottom {
                rect.bottom - margin_bottom
            } else if rect.top < margin_top {
                rect.top - margin_top
            } else {
                0.0
            };
            if delta.abs() > 0.5 {
                let max_scroll = compute_max_content_scroll(&self.ui);
                let target = (self.ui.content_scroll.current + delta).clamp(0.0, max_scroll);
                self.ui.content_scroll = SpringVal::new(target);
                self.redraw(hwnd);
            }
        }
        if self.ui.inline_visible {
            if let Some(field) = self.inline_field.as_ref() {
                field.focus();
                field.select_all();
            }
        }
    }

    /// 儲存列內編輯的文字設定（允許清空）並收合輸入框。
    fn commit_inline_edit(&mut self, hwnd: HWND) -> bool {
        let editing = self.ui.inline_edit.as_ref();
        if editing.is_some_and(accounts::is_step_edit) {
            self.submit_step_field(hwnd);
            return false;
        }
        if editing.is_some_and(key_sheet::is_key_edit) {
            self.submit_key(hwnd);
            return false;
        }
        if editing.and_then(home_ui::step_field).is_some() {
            self.submit_home_step(hwnd);
            return false;
        }
        if editing.and_then(list_field::edit_input).is_some() {
            return self.submit_list_item(hwnd);
        }
        let Some(edit) = self.ui.inline_edit.take() else {
            return false;
        };
        let raw = self
            .inline_field
            .as_ref()
            .map_or(edit.draft, inline_field::InlineTextField::text);
        if let Some(field) = self.inline_field.as_mut() {
            field.hide();
        }
        self.ui.inline_visible = false;
        search_field::focus_window(hwnd);
        if let Some(scene_id) = edit.scene {
            self.commit_scene_rename(scene_id, &raw);
            return false;
        }
        let trimmed = raw.trim().to_string();
        let Some(entry) = self.ui.widgets.get_mut(edit.w_idx) else {
            return false;
        };
        entry.config_values.insert(edit.key, trimmed.clone());
        self.ui
            .config_dirty_widgets
            .insert(entry.instance_key.clone());
        self.ui.status_banner = Some(if trimmed.is_empty() {
            "已清除設定".to_string()
        } else {
            "已更新設定".to_string()
        });
        true
    }

    /// 取消列內編輯並恢復焦點至管理中心。
    fn cancel_inline_edit(&mut self, hwnd: HWND) {
        let Some(edit) = self.ui.inline_edit.take() else {
            return;
        };
        if accounts::is_step_edit(&edit) {
            // 帳號的輸入步驟：取消輸入就是收起整個步驟
            self.close_account_step(hwnd);
        } else if key_sheet::is_key_edit(&edit) {
            self.close_key_sheet(hwnd, None);
        } else if home_ui::step_field(&edit).is_some() {
            self.close_home_step(hwnd);
        } else if list_field::edit_input(&edit).is_some() {
            self.close_list_form(hwnd);
        }
        if let Some(field) = self.inline_field.as_mut() {
            field.hide();
        }
        self.ui.inline_visible = false;
        search_field::focus_window(hwnd);
    }

    /// 重繪後將原生列內 `EDIT` 定位到本幀自繪輸入框內（離開原分頁或被捲出視區時自動隱藏）。
    fn sync_inline_field(&mut self, hwnd: HWND) {
        let Some(edit) = self.ui.inline_edit.as_ref() else {
            if let Some(field) = self.inline_field.as_mut() {
                field.hide();
            }
            self.ui.inline_visible = false;
            return;
        };
        let expected_tab = if edit.scene.is_some() {
            MANAGER_TAB_APPEARANCE
        } else {
            MANAGER_FIRST_WIDGET_TAB + edit.w_idx
        };
        let visible_rect = edit.field_rect.filter(|r| {
            self.ui.active_tab == expected_tab
                && self.ui.consent.is_none()
                && (!self.ui.accounts.sheet_open()
                    || key_sheet::is_key_edit(edit) && self.ui.accounts.key_accepts_input())
                // 原生輸入欄會蓋在自繪的選單上：選單開啟期間改由自繪文字顯示草稿
                && self.ui.menu.is_none()
                // 捲到標題列底下時收起（原生輸入欄會蓋在標題列上）
                && r.top >= TITLE_BAR_H
                && r.bottom <= self.ui.window_height_dip - 4.0
        });
        let Some(field_rect) = visible_rect else {
            if let Some(field) = self.inline_field.as_mut() {
                field.hide();
            }
            self.ui.inline_visible = false;
            return;
        };
        if self.inline_field.is_none() {
            self.inline_field = inline_field::InlineTextField::create(hwnd);
        }
        let Some(field) = self.inline_field.as_mut() else {
            self.ui.inline_hwnd = 0;
            self.ui.inline_visible = false;
            return;
        };
        self.ui.inline_hwnd = field.hwnd_value();
        field.set_masked(edit.sensitive && !edit.revealed);
        let palette = self
            .ui
            .hc_palette
            .unwrap_or_else(HighContrastPalette::from_system);
        let colors = ManagerColors::resolve(self.ui.theme, self.ui.material, &palette);
        let scale = self.dpi_scale.max(0.5);
        #[allow(clippy::cast_possible_truncation)]
        let font_px = (13.0 * scale).round() as i32;
        field.apply_style(search_field::SearchStyle {
            font_px,
            background: gallery_paint::search_fill(&colors),
            text: colors.text_primary,
        });
        // 在 `place()` 觸發同步 `WM_CTLCOLOREDIT` 前更新無鎖色彩表（對應 P0-2）
        self.edit_colors.set_inline(field.color_snapshot());
        #[allow(clippy::cast_precision_loss)]
        let line_dip = (field.line_px() as f32) / scale;
        let text = inline_field::inline_edit_text_rect(field_rect, line_dip + 2.0 / scale);
        #[allow(clippy::cast_possible_truncation)]
        let px = |v: f32| (v * scale).round() as i32;
        field.place(RECT {
            left: px(text.left),
            top: px(text.top),
            right: px(text.right),
            bottom: px(text.bottom),
        });
        self.ui.inline_visible = true;
    }

    /// 處理原生列內編輯欄的 `WM_COMMAND`、`WM_CTLCOLOREDIT` 與 `WM_APP_INLINE_KEY`。
    fn handle_inline_message(
        &mut self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        match msg {
            WM_COMMAND => {
                let field = self.inline_field.as_ref()?;
                if !field.is(lparam.0) {
                    return None;
                }
                let code = u32::try_from((wparam.0 >> 16) & 0xFFFF).unwrap_or(0);
                if code == search_field::EN_CHANGE {
                    let latest = field.text();
                    let mut finding = false;
                    if let Some(edit) = self.ui.inline_edit.as_mut() {
                        let latest = if key_sheet::is_key_edit(edit) {
                            // 金鑰只留在輸入欄：畫面狀態只知道有幾個字
                            let secret = deskkit_common::SecretText::new(latest);
                            finding = secret.is_blank() != edit.draft.is_empty();
                            key_sheet::dots(secret.expose())
                        } else {
                            finding = accounts::is_find_edit(edit) && edit.draft != latest;
                            latest
                        };
                        edit.draft = latest;
                    }
                    if finding {
                        self.redraw(hwnd);
                    }
                }
                Some(LRESULT(0))
            }
            search_field::WM_CTLCOLOREDIT => self.inline_field.as_ref()?.ctl_color(wparam, lparam),
            inline_field::WM_APP_INLINE_KEY => {
                let vk = u16::try_from(wparam.0).unwrap_or(0);
                if vk == VK_RETURN.0 {
                    if self.commit_inline_edit(hwnd) {
                        self.emit_live_change();
                    }
                    self.redraw(hwnd);
                } else if vk == VK_ESCAPE.0 {
                    self.cancel_inline_edit(hwnd);
                    self.redraw(hwnd);
                } else if vk == VK_TAB.0 {
                    // Tab 在列內編輯按鈕間順暢導覽（不意外提前提交，對應 P1-2）
                    let shift = lparam.0 != 0;
                    let editing = self.ui.inline_edit.as_ref();
                    if editing.is_some_and(accounts::is_step_edit) {
                        self.tab_step_field(hwnd, shift);
                        self.redraw(hwnd);
                        return Some(LRESULT(0));
                    }
                    if editing.is_some_and(key_sheet::is_key_edit) {
                        self.tab_key_field(hwnd, shift);
                        self.redraw(hwnd);
                        return Some(LRESULT(0));
                    }
                    if let Some(index) = editing.and_then(home_ui::step_field) {
                        self.tab_home_field(hwnd, index, shift);
                        self.redraw(hwnd);
                        return Some(LRESULT(0));
                    }
                    if let Some(input) = editing.and_then(list_field::edit_input) {
                        self.tab_list_input(hwnd, input, shift);
                        self.redraw(hwnd);
                        return Some(LRESULT(0));
                    }
                    search_field::focus_window(hwnd);
                    let sensitive = self.ui.inline_edit.as_ref().is_some_and(|e| e.sensitive);
                    let first_btn = if sensitive {
                        "inline:reveal"
                    } else {
                        "inline:commit"
                    };
                    if shift {
                        // 先將焦點對齊至列內第一個按鈕再往回一步，避免因原「編輯」鍵已隱藏而折返頁尾
                        self.ui.focus.set(Some(first_btn.to_string()));
                        self.handle_nav_key(hwnd, NavKey::Tab { shift: true }, false);
                    } else {
                        self.move_focus(hwnd, Some(first_btn.to_string()));
                    }
                }
                Some(LRESULT(0))
            }
            _ => None,
        }
    }

    /// 處理側邊欄視圖切換、單一卡片指派與自訂類別的新增／改名／刪除。
    fn handle_category_click(&mut self, _hwnd: HWND, hit: HitId) -> bool {
        match hit {
            HitId::SidebarView(idx) => {
                let next = if idx == 1 {
                    gallery::SidebarView::Library
                } else {
                    gallery::SidebarView::OnDesktop
                };
                if self.ui.sidebar_view != next {
                    self.ui.sidebar_view = next;
                    self.ui.sidebar_scroll = SpringVal::new(0.0);
                    self.ui.rebuild_sidebar();
                    self.ui.animating = true;
                }
                false
            }
            HitId::GalleryAddCategory => {
                self.pending_modal = Some(PendingModal::AddCategory {
                    assign_widget: None,
                });
                false
            }
            HitId::RenameCustomCategory(cat_id) => {
                self.pending_modal = Some(PendingModal::RenameCategory { cat_id });
                false
            }
            HitId::DeleteCustomCategory(cat_id) => self.handle_delete_custom_category(&cat_id),
            HitId::UndoCategoryDelete => self.handle_undo_category_delete(),
            _ => false,
        }
    }

    fn apply_add_custom_category(&mut self, assign_widget: Option<usize>, raw: &str) -> bool {
        match add_custom_category(&mut self.ui.custom_categories, raw) {
            Ok(created) => {
                self.ui.undo_category = None;
                if let Some(w_idx) = assign_widget {
                    set_package_category(&mut self.ui.widgets, w_idx, &created.id);
                    if let Some(entry) = self.ui.widgets.get(w_idx) {
                        self.ui.status_banner = Some(format!(
                            "已新增並將「{}」歸入「{}」",
                            entry.manifest.widget.name, created.name
                        ));
                    }
                } else {
                    self.ui.status_banner = Some(format!(
                        "已新增類別「{}」— 可於各小工具設定頁指派",
                        created.name
                    ));
                }
                self.ui.rebuild_sidebar();
                true
            }
            Err(err) => {
                self.ui.status_banner = Some(err.to_string());
                false
            }
        }
    }

    fn apply_rename_custom_category(&mut self, cat_id: &str, raw: &str) -> bool {
        match rename_custom_category(&mut self.ui.custom_categories, cat_id, raw) {
            Ok(()) => {
                self.ui.undo_category = None;
                let next_name =
                    resolve_category_descriptor(cat_id, &self.ui.custom_categories).name;
                self.ui.status_banner = Some(format!("已將類別改名為「{next_name}」"));
                self.ui.rebuild_sidebar();
                true
            }
            Err(err) => {
                self.ui.status_banner = Some(err.to_string());
                false
            }
        }
    }

    fn handle_delete_custom_category(&mut self, cat_id: &str) -> bool {
        let Some(removed_cat) = self
            .ui
            .custom_categories
            .iter()
            .find(|c| c.id == cat_id)
            .cloned()
        else {
            return false;
        };
        let mut dummy_overrides = HashMap::new();
        if !remove_custom_category(&mut self.ui.custom_categories, &mut dummy_overrides, cat_id) {
            return false;
        }
        let mut affected_widget_ids = Vec::new();
        for w in &mut self.ui.widgets {
            if w.category_id == cat_id {
                affected_widget_ids.push(w.manifest.widget.id.clone());
                w.category_id = default_category_for(
                    &w.manifest.widget.id,
                    &w.manifest.widget.category,
                    &self.ui.custom_categories,
                )
                .to_string();
            }
        }
        self.clear_all_undos();
        self.ui.status_banner = Some(format!("已刪除自訂類別「{}」", removed_cat.name));
        self.ui.undo_banner = self.ui.status_banner.clone();
        self.ui.undo_category = Some(PendingCategoryUndo {
            category: removed_cat,
            affected_widget_ids,
            origin_tab: self.ui.active_tab,
            left_origin: false,
            until: Instant::now() + UNDO_REMOVAL_WINDOW,
        });
        self.ui.rebuild_sidebar();
        true
    }

    fn handle_undo_category_delete(&mut self) -> bool {
        let Some(undo) = self.ui.undo_category.take() else {
            return false;
        };
        if !self
            .ui
            .custom_categories
            .iter()
            .any(|c| c.id == undo.category.id || c.name.eq_ignore_ascii_case(&undo.category.name))
            && self.ui.custom_categories.len() < deskkit_common::MAX_CUSTOM_CATEGORIES
        {
            self.ui.custom_categories.push(undo.category.clone());
        }
        for w in &mut self.ui.widgets {
            if undo.affected_widget_ids.contains(&w.manifest.widget.id) {
                w.category_id.clone_from(&undo.category.id);
            }
        }
        self.ui.status_banner = Some(format!("已復原類別「{}」", undo.category.name));
        self.ui.rebuild_sidebar();
        true
    }

    /// 處理全域／單一小工具字型切換、免安裝匯入／可復原移除字型檔、收合連結與開源字型官方連結。
    fn handle_font_click(&mut self, hit: HitId) -> bool {
        match hit {
            HitId::GlobalFont(family) => {
                let clean = sanitize_font_family(&family);
                if self.ui.widget_font == clean {
                    return false;
                }
                self.ui.widget_font.clone_from(&clean);
                self.ui.status_banner = Some(if clean.is_empty() {
                    "已還原系統預設字型".to_string()
                } else {
                    format!("已套用全域字型「{clean}」")
                });
                true
            }
            HitId::ImportFontFile => {
                self.pending_modal = Some(PendingModal::ImportFont);
                false
            }
            HitId::RemoveImportedFont(file_name) => self.handle_remove_font_click(&file_name),
            HitId::UndoFontRemove => self.handle_undo_font_remove(),
            HitId::ToggleFontLinks => {
                self.ui.font_links_expanded = !self.ui.font_links_expanded;
                false
            }
            HitId::OpenRecommendedFont(idx) => {
                if let Some(rec) = RECOMMENDED_OPEN_SOURCE_FONTS.get(idx) {
                    if rec.direct_download.is_some() {
                        if self.ui.busy_task.is_some() {
                            self.ui.status_banner =
                                Some("目前已有背景工作進行中，請稍候完成後再下載字型".to_string());
                            return false;
                        }
                        let mut started: Result<(), String> =
                            Err("此宿主模式不支援背景下載字型".to_string());
                        let _ = (self.on_event)(ManagerHostEvent::DownloadRecommendedFont {
                            index: idx,
                            started: &mut started,
                        });
                        match started {
                            Ok(()) => {
                                let label = format!("正在下載並校驗「{}」…", rec.display_name);
                                self.ui.busy_task = Some(label.clone());
                                self.ui.status_banner = Some(label);
                            }
                            Err(msg) => {
                                self.ui.status_banner = Some(msg);
                            }
                        }
                    } else {
                        let _ =
                            (self.on_event)(ManagerHostEvent::OpenExternalUrl(rec.download_url));
                        self.ui.status_banner = Some(format!(
                            "已在瀏覽器開啟「{}」下載頁，取得 .ttf / .otf 後點「匯入字型…」",
                            rec.display_name
                        ));
                    }
                }
                false
            }
            HitId::WidgetFontMode(w_idx, mode) => {
                let Some(entry) = self.ui.widgets.get_mut(w_idx) else {
                    return false;
                };
                if mode == 0 {
                    if entry.font_override.is_none() {
                        return false;
                    }
                    entry.font_override = None;
                    self.ui.animating = true;
                    true
                } else {
                    if entry.font_override.is_some() {
                        return false;
                    }
                    entry.font_override = Some(self.ui.widget_font.clone());
                    self.ui.animating = true;
                    true
                }
            }
            HitId::WidgetFont(w_idx, family) => {
                let Some(entry) = self.ui.widgets.get_mut(w_idx) else {
                    return false;
                };
                let clean = sanitize_font_family(&family);
                if entry.font_override.as_deref() == Some(clean.as_str()) {
                    return false;
                }
                let widget_name = entry.manifest.widget.name.clone();
                entry.font_override = Some(clean.clone());
                self.ui.status_banner = Some(if clean.is_empty() {
                    format!("「{widget_name}」已改為系統預設字型")
                } else {
                    format!("已將「{widget_name}」字型設為「{clean}」")
                });
                true
            }
            _ => false,
        }
    }

    fn apply_import_font_path(&mut self, path: &Path) -> bool {
        let mut outcome: Option<Result<ImportedFontEntry, String>> = None;
        let _ = (self.on_event)(ManagerHostEvent::ImportFont {
            path,
            outcome: &mut outcome,
        });
        match outcome {
            Some(Ok(entry)) => {
                if !self
                    .ui
                    .imported_fonts
                    .iter()
                    .any(|e| e.sha256 == entry.sha256)
                {
                    self.ui.imported_fonts.push(entry.clone());
                    self.ui.imported_fonts.sort_by(|a, b| {
                        a.family_name
                            .to_ascii_lowercase()
                            .cmp(&b.family_name.to_ascii_lowercase())
                    });
                }
                // 匯入新字型成功後清除舊的字型復原橫幅，避免覆寫新選擇或衝突重命名（P1-6）
                self.ui.undo_font = None;
                self.ui.specimen_fonts = None;
                self.ui.widget_font.clone_from(&entry.family_name);
                self.ui.status_banner = Some(format!("已匯入並套用字型「{}」", entry.family_name));
                true
            }
            Some(Err(msg)) => {
                self.ui.status_banner = Some(msg);
                false
            }
            None => false,
        }
    }

    /// 移除已匯入字型檔（免彈出模態確認框，以可一鍵復原的狀態橫幅取代，對應 B5）。
    fn handle_remove_font_click(&mut self, file_name: &str) -> bool {
        let Some(removed_entry) = self
            .ui
            .imported_fonts
            .iter()
            .find(|e| e.file_name == file_name)
            .cloned()
        else {
            return false;
        };
        let fam = removed_entry.family_name.clone();
        let uses = font_ui::font_usage_count(&self.ui, &fam);
        let prev_global_font = self.ui.widget_font.clone();
        let prev_widget_overrides: Vec<(String, Option<String>)> = self
            .ui
            .widgets
            .iter()
            .map(|w| (w.instance_key.clone(), w.font_override.clone()))
            .collect();

        let mut removed = false;
        let _ = (self.on_event)(ManagerHostEvent::RemoveFont {
            file_name,
            removed: &mut removed,
        });
        if !removed {
            return false;
        }
        self.ui.imported_fonts.retain(|e| e.file_name != file_name);
        self.ui.specimen_fonts = None;
        let still_exists = self
            .ui
            .imported_fonts
            .iter()
            .any(|e| e.family_name.eq_ignore_ascii_case(&fam));
        if !still_exists {
            if self.ui.widget_font.eq_ignore_ascii_case(&fam) {
                self.ui.widget_font.clear();
            }
            for w in &mut self.ui.widgets {
                if w.font_override
                    .as_deref()
                    .is_some_and(|f| f.eq_ignore_ascii_case(&fam))
                {
                    // 強制系統預設（空字串覆寫），不改成跟隨全域：全域可能是另一個自訂字型
                    w.font_override = Some(String::new());
                }
            }
        }
        self.clear_all_undos();
        self.ui.undo_font = Some(PendingFontUndo {
            entry: removed_entry,
            prev_global_font,
            prev_widget_overrides,
            origin_tab: self.ui.active_tab,
            left_origin: false,
            until: Instant::now() + UNDO_REMOVAL_WINDOW,
        });
        self.ui.status_banner = Some(if uses > 0 && !still_exists {
            format!("已移除字型「{fam}」（{uses} 個小工具改用系統預設）")
        } else {
            format!("已移除字型「{fam}」")
        });
        self.ui.undo_banner = self.ui.status_banner.clone();
        true
    }

    fn handle_undo_font_remove(&mut self) -> bool {
        let Some(undo) = self.ui.undo_font.take() else {
            return false;
        };
        let mut restored = false;
        let _ = (self.on_event)(ManagerHostEvent::UndoRemoveFont {
            file_name: &undo.entry.file_name,
            restored: &mut restored,
        });
        if !restored {
            self.ui.status_banner = Some(format!("無法復原字型「{}」", undo.entry.family_name));
            return false;
        }
        if !self
            .ui
            .imported_fonts
            .iter()
            .any(|e| e.file_name == undo.entry.file_name)
        {
            self.ui.imported_fonts.push(undo.entry.clone());
            self.ui.imported_fonts.sort_by(|a, b| {
                a.family_name
                    .to_ascii_lowercase()
                    .cmp(&b.family_name.to_ascii_lowercase())
            });
        }
        self.ui.specimen_fonts = None;
        self.ui.widget_font = undo.prev_global_font;
        for (wid, prev) in undo.prev_widget_overrides {
            if let Some(w) = self.ui.widgets.iter_mut().find(|w| w.instance_key == wid) {
                w.font_override = prev;
            }
        }
        self.ui.status_banner = Some(format!("已復原字型「{}」", undo.entry.family_name));
        true
    }

    /// 取得目標目前的色調設定。
    fn current_tone_for(&self, target: ToneTarget) -> WidgetToneConfig {
        match target {
            ToneTarget::Global => self.ui.widget_tone,
            ToneTarget::Widget(w) => self
                .ui
                .widgets
                .get(w)
                .and_then(|e| e.tone_override)
                .unwrap_or(self.ui.widget_tone),
        }
    }

    /// 套用新色調至目標；數值有實際改變時回傳 `true`。
    fn apply_tone_for(&mut self, target: ToneTarget, next: WidgetToneConfig) -> bool {
        let next = next.sanitized();
        match target {
            ToneTarget::Global => {
                if self.ui.widget_tone == next {
                    return false;
                }
                self.ui.widget_tone = next;
                true
            }
            ToneTarget::Widget(w) => {
                let Some(entry) = self.ui.widgets.get_mut(w) else {
                    return false;
                };
                if entry.tone_override == Some(next) {
                    return false;
                }
                entry.tone_override = Some(next);
                true
            }
        }
    }

    /// 鍵盤調整色調滑桿（純記憶體預覽；長按方向鍵 30 Hz 零磁碟 I/O，於 `WM_KEYUP` 或焦點移開時落盤一次）。
    pub(super) fn step_tone_slider_preview(
        &mut self,
        hwnd: HWND,
        target: ToneTarget,
        kind: ToneSliderKind,
        delta: i32,
    ) {
        if self.ui.system_high_contrast {
            return;
        }
        let next = tone_ui::step_slider(self.current_tone_for(target), kind, delta);
        if self.apply_tone_for(target, next) {
            self.ui.slider_dirty = true;
            self.emit_tone_preview(target);
            self.after_input(hwnd);
        }
    }

    /// 若滑桿有尚未持久化的色調預覽，立即寫入一次 `LiveChange`。
    pub(super) fn flush_slider_dirty(&mut self) {
        if std::mem::take(&mut self.ui.slider_dirty) {
            self.emit_live_change();
        }
    }

    /// 鍵盤調整色調滑桿（Home / End 至端點）。
    pub(super) fn set_tone_slider_ratio(
        &mut self,
        hwnd: HWND,
        target: ToneTarget,
        kind: ToneSliderKind,
        ratio: f32,
    ) {
        if self.ui.system_high_contrast {
            return;
        }
        let next = tone_ui::apply_slider_ratio(self.current_tone_for(target), kind, ratio);
        if self.apply_tone_for(target, next) {
            self.emit_live_change();
            self.after_input(hwnd);
        }
    }

    /// 發出純記憶體色調即時預覽（零磁碟 I/O、零側邊欄重建、零 `on_config_changed`）。
    fn emit_tone_preview(&mut self, target: ToneTarget) {
        let widget_override = match target {
            ToneTarget::Global => None,
            ToneTarget::Widget(w) => self
                .ui
                .widgets
                .get(w)
                .map(|e| (e.instance_key.clone(), e.tone_override)),
        };
        let _ = (self.on_event)(ManagerHostEvent::TonePreview {
            global: self.ui.widget_tone,
            widget_override,
        });
    }

    /// 滑鼠點擊或拖曳色調滑桿：依 X 座標即時更新色調，拖曳中僅做純記憶體 GPU 重繪（放開時才落盤一次）。
    fn update_slider_from_x(
        &mut self,
        hwnd: HWND,
        target: ToneTarget,
        kind: ToneSliderKind,
        track: D2D_RECT_F,
        x_dip: f32,
    ) {
        if self.ui.system_high_contrast {
            return;
        }
        let next = tone_ui::tone_from_pointer_x(self.current_tone_for(target), kind, track, x_dip);
        if self.apply_tone_for(target, next) {
            self.ui.slider_dirty = true;
            self.emit_tone_preview(target);
            self.ui.last_frame = Instant::now();
            self.redraw(hwnd);
        }
    }

    /// 切換分頁（側邊欄、清單列與小工具庫的「設定…」共用）：內容淡入微升，側邊欄選中列滑到新位置。
    fn switch_tab(&mut self, tab: usize) {
        if self.ui.active_tab == tab {
            return;
        }
        let prev_tab = self.ui.active_tab;
        // 離開原分頁時標記復原橫幅已離開（A8：停留原分頁期間不消失，離開後至少保留 20 秒）
        if let Some(u) = self.ui.undo.as_mut() {
            if u.origin_tab == prev_tab {
                u.left_origin = true;
            }
        }
        if let Some(u) = self.ui.undo_category.as_mut() {
            if u.origin_tab == prev_tab {
                u.left_origin = true;
            }
        }
        if let Some(u) = self.ui.undo_font.as_mut() {
            if u.origin_tab == prev_tab {
                u.left_origin = true;
            }
        }
        if let Some(u) = self.ui.undo_layout.as_mut() {
            if u.origin_tab == prev_tab {
                u.left_origin = true;
            }
        }
        if let Some(u) = self.ui.undo_list.as_mut() {
            if u.origin_tab == prev_tab {
                u.left_origin = true;
            }
        }
        if let Some(u) = self.ui.scenes.undo.as_mut() {
            if u.origin_tab == prev_tab {
                u.left_origin = true;
            }
        }
        // 切頁時收合列內編輯並隱藏原生輸入欄，並關閉選單與套件資訊 Popover
        self.ui.close_menu();
        self.ui.inline_edit = None;
        self.ui.list_edit = None;
        self.ui.accounts.leave_page();
        self.ui.home.leave_page();
        self.ui.info_popover = None;
        if let Some(field) = self.inline_field.as_mut() {
            field.hide();
        }
        self.ui.active_tab = tab;
        if self.ui.follow_page() {
            self.ui.rebuild_sidebar();
        }
        self.ui.content_scroll = SpringVal::new(0.0);
        self.ui.content_alpha = SpringVal::new(0.0);
        self.ui.content_alpha.set(1.0);
        self.ui.content_slide_y = SpringVal::new(12.0);
        self.ui.content_slide_y.set(0.0);
        let widget_y = sidebar_widget_local_y(&self.ui.sidebar, tab);
        if tab < MANAGER_FIRST_WIDGET_TAB {
            if prev_tab >= MANAGER_FIRST_WIDGET_TAB {
                self.ui.sidebar_sys_pill_y = SpringVal::new(sidebar_sys_y(tab));
            } else {
                self.ui.sidebar_sys_pill_y.set(sidebar_sys_y(tab));
            }
        } else if prev_tab < MANAGER_FIRST_WIDGET_TAB {
            self.ui.sidebar_widget_pill_y = SpringVal::new(widget_y);
        } else {
            self.ui.sidebar_widget_pill_y.set(widget_y);
        }
        self.ui.animating = true;
    }

    /// 安全模式「載入其餘小工具」：逐一以「載入」的同一路徑允許並載入暫停中的小工具，
    /// 可疑的那一個維持暫停。
    fn load_paused_except_suspect(&mut self) {
        // 逐一以「載入」的同一路徑允許並載入（可疑的那一個維持暫停）
        let suspect = match &self.ui.recovery_notice {
            Some(ManagerRecoveryNotice::SafeMode { suspect, .. }) => suspect.clone(),
            _ => None,
        };
        // 安全模式以套件為單位：每個套件只送一次（同套件的其他實例一起載入）
        let targets = paused_package_rows(&self.ui.widgets, |e| {
            suspect.as_deref() != Some(e.manifest.widget.id.as_str())
        });
        for idx in targets {
            self.handle_feedback_click(&HitId::RetryWidget(idx));
        }
        self.ui.status_banner =
            Some("已載入其餘小工具；可能導致意外結束的那一個維持暫停。".to_string());
    }

    /// 歡迎說明、載入失敗、復原解除安裝／重排與安裝同意面板的按鈕。
    fn handle_feedback_click(&mut self, hit: &HitId) {
        match hit {
            HitId::WelcomeDismiss => {
                self.ui.show_welcome = false;
                let _ = (self.on_event)(ManagerHostEvent::DismissWelcome);
            }
            HitId::RecoveryDismiss => {
                self.ui.begin_recovery_dismiss();
                let _ = (self.on_event)(ManagerHostEvent::DismissRecoveryNotice);
            }
            HitId::RecoveryReviewWidgets => {
                // 「系統」的已安裝清單：被暫停的列各有「載入」按鈕
                self.switch_tab(MANAGER_TAB_PACKAGES);
            }
            HitId::RecoveryLoadOthers => self.load_paused_except_suspect(),
            HitId::RecoveryOpenReports => {
                let mut error: Option<String> = None;
                let _ = (self.on_event)(ManagerHostEvent::OpenCrashReports { error: &mut error });
                if let Some(err) = error {
                    self.ui.status_banner = Some(err);
                }
            }
            HitId::RecoveryExitSafeMode => {
                self.ui.begin_recovery_dismiss();
                let _ = (self.on_event)(ManagerHostEvent::ExitSafeMode);
                // 第三方小工具重新載入後，更新各列的「安全模式暫停」說明
                let mut notes: BTreeMap<String, String> = BTreeMap::new();
                let _ = (self.on_event)(ManagerHostEvent::QueryNotes(&mut notes));
                for entry in &mut self.ui.widgets {
                    entry.status_note = notes.get(&entry.instance_key).cloned();
                    entry.load_failed = entry.load_failed && entry.status_note.is_some();
                    entry.safe_mode_paused = false;
                }
                self.ui.status_banner = Some(
                    "已載入所有小工具。若 10 分鐘內再次意外結束，DeskKit 會自動回到安全模式。"
                        .to_string(),
                );
            }
            HitId::OpenLogFolder => {
                let mut error: Option<String> = None;
                let _ = (self.on_event)(ManagerHostEvent::OpenLogFolder { error: &mut error });
                if let Some(err) = error {
                    self.ui.status_banner = Some(err);
                }
            }
            HitId::OpenStartupSettings => {
                let _ = (self.on_event)(ManagerHostEvent::OpenStartupSettings);
            }
            HitId::RetryWidget(idx) => {
                let Some(entry) = self.ui.widgets.get(*idx) else {
                    return;
                };
                let id = entry.manifest.widget.id.clone();
                let name = entry.manifest.widget.name.clone();
                let _ = (self.on_event)(ManagerHostEvent::RetryWidget(&id));
                let mut notes: BTreeMap<String, String> = BTreeMap::new();
                let _ = (self.on_event)(ManagerHostEvent::QueryNotes(&mut notes));
                let mut still_failed = false;
                for entry in &mut self.ui.widgets {
                    entry.status_note = notes.get(&entry.instance_key).cloned();
                    if entry.manifest.widget.id == id {
                        entry.load_failed = entry.load_failed && entry.status_note.is_some();
                        entry.safe_mode_paused = false;
                        still_failed |= entry.load_failed;
                    }
                }
                self.ui.status_banner = Some(if still_failed {
                    format!("「{name}」仍無法載入，請開啟日誌資料夾查看原因")
                } else {
                    format!("已重新載入「{name}」")
                });
            }
            HitId::UndoRemoval => {
                let Some(undo) = self.ui.undo.take() else {
                    return;
                };
                if undo.is_over(Instant::now()) {
                    clear_expired_undo_banner(&mut self.ui);
                    return;
                }
                let _ = (self.on_event)(ManagerHostEvent::UndoRemoval(&undo.widget_id));
                self.ui.status_banner = Some(format!("已復原「{}」", undo.name));
                self.refresh_from_host();
            }
            HitId::UndoResetLayout => {
                if self.ui.undo_layout.take().is_none() {
                    return;
                }
                let _ = (self.on_event)(ManagerHostEvent::UndoResetLayout);
                self.ui.status_banner = Some("已復原原本的小工具排列".to_string());
            }
            HitId::ConsentInstall => self.close_consent(true),
            HitId::ConsentCancel => self.close_consent(false),
            _ => {}
        }
    }

    /// 打開解除安裝的確認；先向宿主問有哪些帳號內容會一併刪除。
    fn ask_uninstall(&mut self, w_idx: usize) {
        let Some(id) = self
            .ui
            .widgets
            .get(w_idx)
            .map(|entry| entry.manifest.widget.id.clone())
        else {
            return;
        };
        let mut facts = deskkit_common::widget_data::UninstallFacts::default();
        let _ = (self.on_event)(ManagerHostEvent::AskUninstallFacts {
            widget_id: &id,
            facts: &mut facts,
        });
        self.ui.ask_uninstall(w_idx, &facts);
    }

    /// 確認之後解除安裝：時限內可以復原，真正刪除由宿主在時限過後執行。
    fn uninstall_widget(&mut self, w_idx: usize) {
        let Some(entry) = self.ui.widgets.get(w_idx) else {
            return;
        };
        let id = entry.manifest.widget.id.clone();
        let name = entry.manifest.widget.name.clone();
        if !self.ui.uninstall_widget_ids.contains(&id) {
            self.ui.uninstall_widget_ids.push(id.clone());
        }
        self.clear_all_undos();
        self.ui.status_banner = Some(format!("已解除安裝「{name}」"));
        self.ui.undo_banner = self.ui.status_banner.clone();
        self.ui.undo = Some(PendingUndo {
            widget_id: id,
            name,
            origin_tab: self.ui.active_tab,
            left_origin: false,
            until: Instant::now() + UNDO_REMOVAL_WINDOW,
            ends_on_time: true,
        });
    }

    /// 從桌面移除一個實例：提供與解除安裝相同的浮動「復原」（宿主在復原期間保留它的設定、位置與堆疊）。
    pub(super) fn arm_instance_undo(&mut self, w_idx: usize) {
        let Some(entry) = self.ui.widgets.get(w_idx) else {
            return;
        };
        let name = instances::row_name(entry);
        let widget_id = entry.instance_key.clone();
        self.clear_all_undos();
        self.ui.status_banner = Some(format!("已從桌面移除「{name}」"));
        self.ui.undo_banner = self.ui.status_banner.clone();
        self.ui.undo = Some(PendingUndo {
            widget_id,
            name,
            origin_tab: self.ui.active_tab,
            left_origin: false,
            until: Instant::now() + UNDO_REMOVAL_WINDOW,
            ends_on_time: false,
        });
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
                self.ui
                    .config_dirty_widgets
                    .insert(entry.instance_key.clone());
            }
        }
    }
}

/// 開啟非常駐 macOS 風格毛玻璃動畫「DeskKit 管理中心」；關閉時立即銷毀釋放全部 GPU 資源。
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn show_manager_center(
    gpu: &SharedGpuDevice,
    input: &ManagerCenterInput,
    callbacks: ManagerHostCallbacks<'_>,
) -> Option<ManagerCenterResult> {
    register_manager_class();

    let ManagerHostCallbacks {
        pick_package_folder,
        pick_package_file,
        pick_font_file,
        pick_link_target,
        pick_export_folder,
        pick_layout_file,
        on_event,
    } = callbacks;

    let thumb_clock = gallery_runtime::ThumbClock::new(Instant::now());
    let edit_colors = Rc::new(EditColorTable::default());
    // 以 `ManagerWindowSlot`（無鎖 `edit_colors` + `RefCell<WindowRuntime>`）封裝執行期狀態（A1 / P0-2）：
    // 1. `WM_CTLCOLOREDIT` 無鎖回應，即使同步重入也不會白底黑字閃爍；
    // 2. `manager_wndproc` 永遠只透過 `try_borrow_mut()` 取得唯一可變參考，徹底消除 Rust `&mut` 重入別名風險；
    // 3. 系統對話框、視窗移動與縮放期間由 `modal_ticks` 推進影格，桌面小工具與動畫不停住。
    let (init_win_w, init_win_h) = clamp_manager_window_dip(input.window_size_dip);
    let slot = Box::new(ManagerWindowSlot {
        edit_colors: Rc::clone(&edit_colors),
        prefs_dirty: Cell::new(false),
        monitor: Cell::new(0),
        pending_zoom_finish: Cell::new(None),
        ticks: modal_ticks::ModalTicks::default(),
        runtime: RefCell::new(WindowRuntime {
            gpu,
            presenter: Presenter::Pending,
            shadow_hwnd: None,
            metrics: HostMetrics {
                card_width: init_win_w,
                card_height: init_win_h,
                margin: SHADOW_MARGIN_DIP,
                radius: MANAGER_RADIUS_DIP,
                scale: 1.0,
            },
            ui: ManagerUiState::from_input(input, true, initial_tab_for(input)),
            dpi_scale: 1.0,
            ui_zoom: 1.0,
            zoom_resizing: false,
            on_event,
            edit_colors,
            resizing: false,
            shadow_dirty: false,
            tracking_mouse: false,
            timer_running: false,
            stale_while_hidden: false,
            accepted: false,
            done: false,
            want_material: false,
            shadow_alpha: 0.36,
            uia: None,
            search: None,
            inline_field: None,
            pending_window_cmd: None,
            pending_modal: None,
            thumb_clock,
            retained: retained::RetainedFrame::default(),
            shelf_drag: shelf_drag::ShelfDrag::default(),
        }),
    });

    // SAFETY: 建立非常駐的卡片視窗與陰影視窗，並保證離開函式前 `DestroyWindow`。
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        // 取得游標所在螢幕的工作區，確保管理中心永遠開在目前操作中的螢幕並完整容納於工作區內（B1）
        let work_area = {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&raw mut cursor);
            let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(0),
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &raw mut info).as_bool() {
                info.rcWork
            } else {
                RECT {
                    left: 0,
                    top: 0,
                    right: GetSystemMetrics(SM_CXSCREEN),
                    bottom: GetSystemMetrics(SM_CYSCREEN),
                }
            }
        };
        let work_w = (work_area.right - work_area.left).max(640);
        let work_h = (work_area.bottom - work_area.top).max(480);

        #[allow(clippy::cast_possible_truncation)]
        let init_w = (init_win_w.round() as i32).min(work_w - 24).max(320);
        #[allow(clippy::cast_possible_truncation)]
        let init_h = (init_win_h.round() as i32).min(work_h - 24).max(240);
        let x = work_area.left + ((work_w - init_w) / 2).max(12);
        let y = work_area.top + ((work_h - init_h) / 2).max(12);

        // 陰影視窗：滑鼠完全穿透、不搶焦點、不出現在工作列。它不可以是卡片視窗的擁有者：系統縮小陰影時
        // （顯示桌面、全部縮小）會連卡片視窗一起隱藏，切回來只拿到焦點而看不到畫面。
        // 卡片視窗每次移動或改變前後順序都由 `sync_shadow_window` 把陰影放回正下方。
        let shadow_hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE,
            SHADOW_CLASS,
            w!("DeskKit 視窗陰影"),
            WS_POPUP,
            x,
            y,
            init_w,
            init_h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .ok();
        if let Some(shadow) = shadow_hwnd {
            let _ = SetLayeredWindowAttributes(shadow, COLORREF(0), 255, LWA_ALPHA);
        }

        let slot_ptr: *const ManagerWindowSlot<'_, '_> = &raw const *slot;
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_APPWINDOW,
            MANAGER_CLASS,
            w!("DeskKit 管理中心"),
            WS_POPUP
                | WS_THICKFRAME
                | WS_MAXIMIZEBOX
                | WS_MINIMIZEBOX
                | WS_SYSMENU
                | WS_CLIPCHILDREN,
            x,
            y,
            init_w,
            init_h,
            None,
            None,
            Some(hinst.into()),
            Some(slot_ptr.cast::<c_void>()),
        ) else {
            if let Some(shadow) = shadow_hwnd {
                let _ = DestroyWindow(shadow);
            }
            return None;
        };

        let base_scale = window_dpi_scale(hwnd);
        // Windows「文字大小」：整個管理中心等比放大（文字與列高一起長大，版面不會互相擠壓）
        let ui_zoom = manager_ui_zoom(work_w, work_h, base_scale);
        let dpi_scale = base_scale * ui_zoom;
        #[allow(clippy::cast_precision_loss)]
        let max_dip_w = ((work_w - 24).max(320) as f32 / dpi_scale).max(MANAGER_MIN_WIDTH_DIP);
        #[allow(clippy::cast_precision_loss)]
        let max_dip_h = ((work_h - 24).max(240) as f32 / dpi_scale).max(MANAGER_MIN_HEIGHT_DIP);
        let fit_width_dip = init_win_w.min(max_dip_w);
        let fit_height_dip = init_win_h.min(max_dip_h);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let width_px = (fit_width_dip * dpi_scale).round().max(1.0) as u32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let height_px = (fit_height_dip * dpi_scale).round().max(1.0) as u32;
        let w_i32 = i32::try_from(width_px).unwrap_or(init_w);
        let h_i32 = i32::try_from(height_px).unwrap_or(init_h);
        #[allow(clippy::cast_possible_truncation)]
        let margin_px = (SHADOW_MARGIN_DIP * dpi_scale).round() as i32;
        let cx = work_area.left + ((work_w - w_i32) / 2).max(12);
        let cy = work_area.top + ((work_h - h_i32) / 2).max(12);
        {
            let mut rt = slot.runtime.borrow_mut();
            rt.ui.window_width_dip = fit_width_dip;
            rt.ui.window_height_dip = fit_height_dip;
            rt.ui.restored_window_dip = (fit_width_dip, fit_height_dip);
            rt.metrics.card_width = fit_width_dip;
            rt.metrics.card_height = fit_height_dip;
            rt.dpi_scale = dpi_scale;
            rt.ui_zoom = ui_zoom;
            rt.metrics.scale = dpi_scale;
            rt.zoom_resizing = true;
        }
        let _ = SetWindowPos(hwnd, None, cx, cy, w_i32, h_i32, SWP_NOZORDER);
        slot.runtime.borrow_mut().zoom_resizing = false;
        // 接受拖放的 `.dkwidget` 單檔套件（`FP-33`，見 `WM_DROPFILES`）
        windows::Win32::UI::Shell::DragAcceptFiles(hwnd, true);
        if let Some(shadow) = shadow_hwnd {
            let _ = SetWindowPos(
                shadow,
                None,
                cx - margin_px,
                cy - margin_px,
                w_i32 + 2 * margin_px,
                h_i32 + 2 * margin_px,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }

        let want_material = match std::env::var("DESKKIT_MANAGER_MATERIAL").as_deref() {
            Ok("on") => true,
            Ok("off") => false,
            _ => system_transparency_enabled(),
        };
        let attach_ok = {
            let mut runtime = slot.runtime.borrow_mut();
            runtime.dpi_scale = dpi_scale;
            runtime.metrics.scale = dpi_scale;
            let dark = !matches!(runtime.ui.theme, ThemeMode::Light);
            apply_dwm_chrome(hwnd, dark);
            let shadow_alpha = if dark { 0.62 } else { 0.36 };
            runtime.want_material = want_material;
            runtime.shadow_alpha = shadow_alpha;
            if let Ok(host) = CompositionHost::attach(
                gpu,
                hwnd,
                shadow_hwnd,
                runtime.metrics,
                want_material,
                shadow_alpha,
            ) {
                runtime.ui.entrance = SpringVal::new(1.0);
                runtime.shadow_hwnd = shadow_hwnd;
                runtime.presenter = Presenter::Composition(host);
                true
            } else {
                // 沒有合成器就不畫陰影：先隱藏，結束時與 `hwnd` 一併釋放。
                if let Some(shadow) = shadow_hwnd {
                    let _ = ShowWindow(shadow, SW_HIDE);
                }
                if let Ok(surface) = WidgetSurface::attach(gpu, hwnd, width_px, height_px) {
                    runtime.presenter = Presenter::Legacy(Box::new(surface));
                    true
                } else {
                    false
                }
            }
        };
        if !attach_ok {
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(hwnd);
            if let Some(shadow) = shadow_hwnd {
                let _ = DestroyWindow(shadow);
            }
            return None;
        }

        {
            let mut runtime = slot.runtime.borrow_mut();
            // 第一個畫格就有情境清單（不先閃過空狀態）
            let _ = runtime.poll_scenes(Instant::now());
            let _ = runtime.poll_accounts(hwnd);
            let _ = runtime.poll_home(hwnd);
            let _ = runtime.poll_host_options(None);
            runtime.redraw(hwnd);
            if let Presenter::Composition(host) = &runtime.presenter {
                host.play_entrance();
            }
        }
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        {
            let runtime = slot.runtime.borrow();
            runtime.sync_shadow_window(hwnd);
        }

        let mut msg = MSG::default();
        let mut skip_exit_animation = false;
        while !slot.runtime.borrow().done {
            let mut quit_seen = false;
            while PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    quit_seen = true;
                    break;
                }
                let _ = TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }
            if quit_seen || slot.runtime.borrow().done {
                break;
            }
            // 在 `WndProc` 外執行系統模態挑選器：此時 `slot.runtime` 完全未被借用，且由計時器維持桌面小工具運作（A1）
            let pending_modal = slot.runtime.borrow_mut().pending_modal.take();
            if let Some(modal) = pending_modal {
                // 桌面暫停中也要推進（系統匣的「顯示全部」、解鎖要能恢復），只是間隔拉長（`FP-11`）
                slot.ticks.begin(hwnd, modal_ticks::ModalLoop::Dialog);
                // 對話框期間可以在桌面上增刪小工具：以實例鍵記住對象，不用當時的索引
                let modal_target = slot.runtime.borrow().modal_target(&modal);
                match modal {
                    modal @ (PendingModal::InstallPackage
                    | PendingModal::InstallPackageFile
                    | PendingModal::ReviewPath(_)) => {
                        let picked = match modal {
                            PendingModal::InstallPackage => pick_package_folder(hwnd.0 as isize),
                            PendingModal::InstallPackageFile => pick_package_file(hwnd.0 as isize),
                            PendingModal::ReviewPath(path) => Some(path),
                            _ => None,
                        };
                        let Some(mut rt) = slot.after_dialog(hwnd) else {
                            break;
                        };
                        if let Some(path) = picked {
                            rt.review_install_path(&path);
                        }
                        rt.ui.last_frame = Instant::now();
                        rt.redraw(hwnd);
                    }
                    PendingModal::ImportFont => {
                        let picked = pick_font_file(hwnd.0 as isize);
                        let Some(mut rt) = slot.after_dialog(hwnd) else {
                            break;
                        };
                        if let Some(path) = picked {
                            if rt.apply_import_font_path(&path) {
                                rt.emit_live_change();
                            }
                        }
                        rt.ui.last_frame = Instant::now();
                        rt.redraw(hwnd);
                    }
                    PendingModal::PickListTarget { folder } => {
                        let picked = pick_link_target(hwnd.0 as isize, folder);
                        let Some(mut rt) = slot.after_dialog(hwnd) else {
                            break;
                        };
                        rt.list_target_picked(hwnd, picked.as_deref());
                        rt.ui.last_frame = Instant::now();
                        rt.redraw(hwnd);
                    }
                    PendingModal::PickProgram { w_idx, service } => {
                        let picked = pick_link_target(hwnd.0 as isize, false);
                        let Some(mut rt) = slot.after_dialog(hwnd) else {
                            break;
                        };
                        rt.program_picked(hwnd, w_idx, service.as_deref(), picked);
                        rt.ui.last_frame = Instant::now();
                        rt.redraw(hwnd);
                    }
                    PendingModal::PickConfigFolder { w_idx, key } => {
                        let picked = pick_link_target(hwnd.0 as isize, true);
                        let Some(mut rt) = slot.after_dialog(hwnd) else {
                            break;
                        };
                        if picked.is_some_and(|path| rt.config_folder_picked(w_idx, &key, &path)) {
                            rt.emit_live_change();
                        }
                        rt.ui.last_frame = Instant::now();
                        rt.redraw(hwnd);
                    }
                    PendingModal::ExportDiagnostics => {
                        let picked = pick_export_folder(hwnd.0 as isize);
                        let Some(mut rt) = slot.after_dialog(hwnd) else {
                            break;
                        };
                        if let Some(dir) = picked {
                            let mut error: Option<String> = None;
                            let _ = (rt.on_event)(ManagerHostEvent::ExportDiagnostics {
                                dir: &dir,
                                error: &mut error,
                            });
                            if let Some(err) = error {
                                rt.ui.status_banner = Some(format!("匯出診斷包失敗：{err}"));
                            } else {
                                let _ = rt.poll_host_task();
                            }
                        }
                        rt.ui.last_frame = Instant::now();
                        rt.redraw(hwnd);
                    }
                    PendingModal::AddCategory { assign_widget } => {
                        let request = {
                            let rt = slot.runtime.borrow();
                            let existing = rt.ui.custom_categories.clone();
                            sheet::SheetRequest::category(
                                "新增類別",
                                "新增",
                                String::new(),
                                move |name| {
                                    add_custom_category(&mut existing.clone(), name)
                                        .err()
                                        .map(|err| err.to_string())
                                },
                                rt.ui.theme,
                            )
                        };
                        let raw = sheet::show_sheet(gpu, hwnd, request);
                        let Some(mut rt) = slot.after_dialog(hwnd) else {
                            break;
                        };
                        if let Some(text) = raw {
                            let row = assign_widget.and(rt.row_of(modal_target.as_deref()));
                            if rt.apply_add_custom_category(row, &text) {
                                rt.emit_live_change();
                            }
                        }
                        rt.ui.last_frame = Instant::now();
                        rt.redraw(hwnd);
                    }
                    PendingModal::RenameCategory { cat_id } => {
                        let request = {
                            let rt = slot.runtime.borrow();
                            let existing = rt.ui.custom_categories.clone();
                            let id = cat_id.clone();
                            sheet::SheetRequest::category(
                                "重新命名類別",
                                "儲存",
                                resolve_category_descriptor(&cat_id, &existing).name,
                                move |name| {
                                    rename_custom_category(&mut existing.clone(), &id, name)
                                        .err()
                                        .map(|err| err.to_string())
                                },
                                rt.ui.theme,
                            )
                        };
                        let raw = sheet::show_sheet(gpu, hwnd, request);
                        let Some(mut rt) = slot.after_dialog(hwnd) else {
                            break;
                        };
                        if let Some(text) = raw {
                            if rt.apply_rename_custom_category(&cat_id, &text) {
                                rt.emit_live_change();
                            }
                        }
                        rt.ui.last_frame = Instant::now();
                        rt.redraw(hwnd);
                    }
                    PendingModal::ActionPrompt { action, .. } => {
                        let theme = slot.runtime.borrow().ui.theme;
                        let request = sheet::SheetRequest::action(&action, String::new(), theme);
                        let entered = sheet::show_sheet(gpu, hwnd, request);
                        let Some(mut rt) = slot.after_dialog(hwnd) else {
                            break;
                        };
                        if let Some(val) = entered.filter(|s| !s.trim().is_empty()) {
                            // 對話框期間已從桌面移除：沒有對象可以執行
                            if let Some(widget_id) = modal_target
                                .clone()
                                .filter(|key| rt.row_of(Some(key)).is_some())
                            {
                                rt.ui.status_banner = Some(format!("已執行「{}」", action.label));
                                rt.ui.triggered_actions.push(ManagerActionTrigger {
                                    widget_id,
                                    action_id: action.id,
                                    payload: Some(val),
                                });
                                rt.emit_live_change();
                            }
                        }
                        rt.ui.last_frame = Instant::now();
                        rt.redraw(hwnd);
                    }
                    modal @ (PendingModal::AddScene { .. } | PendingModal::PickLayout { .. }) => {
                        let (theme, scenes) = {
                            let rt = slot.runtime.borrow();
                            (rt.ui.theme, rt.ui.scenes.view.scenes.clone())
                        };
                        let result = scene_ui::run_scene_modal(
                            modal,
                            hwnd.0 as isize,
                            &mut |name| {
                                let taken: Vec<&str> =
                                    scenes.iter().map(|s| s.name.as_str()).collect();
                                let request = sheet::SheetRequest::scene_name(name, &taken, theme);
                                sheet::show_sheet(gpu, hwnd, request)
                            },
                            &mut *pick_layout_file,
                        );
                        let Some(mut rt) = slot.after_dialog(hwnd) else {
                            break;
                        };
                        if let Some(result) = result {
                            rt.apply_scene_modal(result);
                        }
                        rt.ui.last_frame = Instant::now();
                        rt.redraw(hwnd);
                    }
                }
                continue;
            }
            // 巢狀迴圈已結束而沒有收到結束訊息：計時器不留到外面
            slot.ticks.end(hwnd);
            let frame = slot.runtime.borrow_mut().pump_frame(hwnd);
            // 拖移由宿主或 Esc 結束：釋放借用後才放開滑鼠擷取
            if frame.release_capture {
                shelf_drag::release_own_capture(hwnd);
            }
            if frame.exit_pending {
                skip_exit_animation = true;
                break;
            }
            if frame.raise {
                raise_manager_window(hwnd);
            }
            let _ = MsgWaitForMultipleObjects(None, false, frame.wait_ms, QS_ALLINPUT);
        }

        let play_exit = {
            let mut runtime = slot.runtime.borrow_mut();
            if runtime.timer_running {
                let _ = KillTimer(Some(hwnd), ANIM_TIMER_ID);
                runtime.timer_running = false;
            }
            slot.ticks.end(hwnd);
            // 退場時會變淡：底下的卡片先補畫
            runtime.end_cover();
            // 拖移中關閉（Alt+F4、系統匣結束）：先收掉分身並恢復不透明，再播退場動畫
            runtime.cancel_shelf_drag(hwnd, ManagerDragCancel::Closed);
            // 同意面板開著就關閉視窗 = 取消安裝（宿主丟棄待安裝工作）
            // 匯入工作表開著就關閉視窗 = 取消匯入
            runtime.close_import_sheet(ManagerImportChoice::Cancel);
            if runtime.ui.consent.is_some() {
                runtime.ui.consent = None;
                let mut ignored_err = None;
                let _ = (runtime.on_event)(ManagerHostEvent::ConfirmInstall {
                    install: false,
                    error: &mut ignored_err,
                });
            }
            if let (false, Presenter::Composition(host)) = (skip_exit_animation, &runtime.presenter)
            {
                host.play_exit();
                true
            } else {
                false
            }
        };
        if slot.runtime.borrow_mut().shelf_drag.take_release_capture() {
            shelf_drag::release_own_capture(hwnd);
        }
        // 退場：縮小並淡出。動畫在合成器執行緒上推進，這裡只需讓訊息佇列繼續運轉到動畫結束
        if play_exit {
            let exit_end = Instant::now() + Duration::from_millis(EXIT_MS);
            while Instant::now() < exit_end {
                while PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&raw const msg);
                    DispatchMessageW(&raw const msg);
                }
                let _ = (slot.runtime.borrow_mut().on_event)(ManagerHostEvent::DesktopTick);
                let _ = MsgWaitForMultipleObjects(None, false, 8, QS_ALLINPUT);
            }
        }
        {
            let mut runtime = slot.runtime.borrow_mut();
            // 視窗銷毀前中斷 UI Automation 提供者（之後的查詢一律回傳「元素已不存在」）
            if let Some(provider) = runtime.uia.take() {
                provider.disconnect(hwnd);
            }
            // 搜尋欄、列內輸入欄與縮圖（CPU 像素與 GPU 位圖）隨管理中心一起釋放（先清零色彩快取避免懸空控制代碼）
            runtime.edit_colors.set_search((0, 0, 0, 0));
            runtime.edit_colors.set_inline((0, 0, 0, 0));
            runtime.search = None;
            runtime.inline_field = None;
            runtime.ui.release_thumbnails();
            runtime.presenter = Presenter::Pending;
        }
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = gpu.commit();
        let _ = DestroyWindow(hwnd);
        if let Some(shadow) = slot.runtime.borrow_mut().shadow_hwnd.take().or(shadow_hwnd) {
            let _ = DestroyWindow(shadow);
        }
    }
    release_ui_fonts();

    // 管理中心所有設定皆已即時生效，無論透過關閉鈕、Esc、Alt+F4 或工作列關閉皆回傳最終視窗狀態以保存縮放尺寸（P1-1）
    let runtime = slot.runtime.into_inner();
    Some(runtime.ui.to_result())
}

/// 離屏輸出「DeskKit 管理中心」指定分頁之高 DPI PNG 預覽圖（分頁編號見 [`MANAGER_TAB_GALLERY`]、
/// [`MANAGER_TAB_APPEARANCE`]、[`MANAGER_TAB_PACKAGES`]；[`MANAGER_FIRST_WIDGET_TAB`] + `i` 為第 `i` 個小工具的設定頁）。
///
/// # Errors
/// Direct2D 離屏繪製或 PNG 寫入失敗時回傳 [`RenderError`]。
#[cfg(test)]
pub(crate) fn render_manager_preview_png(
    gpu: &SharedGpuDevice,
    input: &ManagerCenterInput,
    tab: usize,
    dpi_scale: f32,
    path: &Path,
) -> Result<(), RenderError> {
    render_manager_preview_png_with(
        gpu,
        input,
        &ManagerPreviewOverlay::default(),
        tab,
        dpi_scale,
        path,
    )
}

/// 預覽圖額外呈現的執行期狀態（實機由使用者操作產生，預覽時直接指定）。
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // 彼此獨立的預覽選項
pub struct ManagerPreviewOverlay {
    /// 剛移除、可「復原」的小工具 ID（標題列顯示「已移除…」與「復原」按鈕）
    pub undo_widget_id: Option<String>,
    /// 宿主背景工作進行中時的說明（例如「正在安裝…」；安裝按鈕顯示「處理中…」）
    pub busy_task: Option<String>,
    /// 示範按下狀態：「安裝套件檔…」按鈕正被按住（放開前的外觀）
    pub pressed_install_button: bool,
    /// 頁首的狀態橫幅（例如「已安裝並啟用…」「一次只能安裝一個套件…」）
    pub status_banner: Option<String>,
    /// 剛安裝完成的回饋 `(訊息, 套件 ID)`：說明列的綠色勾號與標出的那一列
    pub installed_widget: Option<(String, String)>,
    /// 「關於 DeskKit」顯示的版本（預覽「已更新到 v…」時與新版一致；`None` 為目前的版本）
    pub about_version: Option<String>,
    /// 示範鍵盤焦點環：聚焦在指定的控制項上（與按 Tab 後的外觀相同）
    pub focus: Option<ManagerPreviewFocus>,
    /// 小工具庫搜尋欄的內容
    pub gallery_query: String,
    /// 已產生的縮圖；沒有列出的縮圖顯示為「載入中」的佔位框
    pub thumbnails: Vec<ManagerPreviewThumbnail>,
    /// 小工具庫往下捲動的距離（DIP）
    pub content_scroll: f32,
    /// 側邊欄是否為「小工具庫」視圖（`false` = 預設「桌面中」）
    pub sidebar_library: bool,
    /// 預覽「小工具字型」卡片展開「取得更多字型…」連結列
    pub expand_font_links: bool,
    /// 預覽單一小工具設定頁的列內文字編輯狀態（指定 `config` 欄位鍵名）
    pub inline_edit_key: Option<String>,
    /// 預覽底部浮動「復原」膠囊橫幅（移除字型後於捲動位置下方即時可見，對應 P0-1 / B5）
    pub undo_font_family: Option<String>,
    /// 預覽自訂管理中心視窗大小（DIP `(寬, 高)`；`None` 採用 `input.window_size_dip` 或預設 820×580，對應 B1）
    pub window_size_dip: Option<(f32, f32)>,
    /// 展示架選中的類別（空字串為全部；見側邊欄「小工具庫」）
    pub shelf_category: String,
    /// 側邊欄選中的一種內容 `(套件 ID, 模式)`：只列出它
    pub shelf_content: Option<(String, Option<String>)>,
    /// 展開展示架上的這個小工具（套件 ID）
    pub unfold_shelf: Option<String>,
    /// 展示架整頁共用的尺寸（`None` 為預設的中型 4×2）
    pub shelf_size: Option<WidgetSize>,
    /// 滑鼠停在展示架第 n 種內容的卡片上
    pub hover_shelf_card: Option<usize>,
    /// 滑鼠停在側邊欄第 n 個小工具（`ManagerCenterInput::widgets` 的索引）的列上
    pub hover_sidebar_widget: Option<usize>,
    /// 預覽縮圖剛產生、在骨架佔位框上淡入到這個進度（0–1；`None` 為已完成，`FP-15`）
    pub thumb_fade: Option<f32>,
    /// 預覽「情境」群組（`R-27`）：宿主回報的清單、匯入工作表與訊息
    pub scenes: Option<ManagerScenesView>,
    /// 預覽滑鼠停在第 n 個情境上（顯示「重新命名」與「刪除」）
    pub scene_hover_row: Option<usize>,
    /// 預覽第 n 個情境正在列內改名
    pub scene_rename_row: Option<usize>,
    /// 預覽拖移小工具時側邊欄的取消區（`T3.1`）
    pub drag_cancel_area: bool,
    /// 捲到指定群組的標題（依實際版面計算，覆寫 `content_scroll`；例如 README 的示意圖）
    pub scroll_to_section: Option<ManagerPreviewSection>,
    /// 小工具設定頁展開「進階設定」
    pub advanced_open: bool,
    /// 小工具設定頁展開「外觀與字型」
    pub look_open: bool,
    /// 小工具設定頁開啟指定設定（`config` 鍵名）的下拉選單
    pub open_dropdown: Option<String>,
    /// 由宿主提供的下拉選項
    pub host_options: Vec<deskkit_common::host_options::HostOptionList>,
    /// 預覽「帳號」清單的狀態、選單、輸入步驟與確認工作表
    pub accounts: Option<ManagerPreviewAccounts>,
    /// 預覽家庭小工具的裝置與場景
    pub home: Option<ManagerPreviewHome>,
    /// 預覽清單設定的新增、編輯或選單
    pub list: Option<ManagerPreviewList>,
}

/// 預覽圖要捲到的群組：群組標題放在視窗頂端（[`PREVIEW_SECTION_MARGIN`]），上方不露出前一張卡片。
/// 頁尾的群組捲不到頂端時，改把它前一個群組的標題放在頂端（必要時把視窗高度縮短到放得下，
/// 不低於最小高度），頂端一律是群組的分界。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerPreviewSection {
    /// 「系統」的「情境」
    Scenes,
    /// 「系統」的「軟體更新」
    Updates,
}

impl ManagerPreviewSection {
    const fn title(self) -> &'static str {
        match self {
            Self::Scenes => deskkit_common::ui_copy::SCENES_TITLE,
            Self::Updates => deskkit_common::ui_copy::UPDATE_TITLE,
        }
    }
}

/// 捲到群組時，群組標題離視窗頂端的距離（DIP）：在標題列下方，與標題列的間隔小於群組間距，
/// 前一張卡片的底緣不會露出。
const PREVIEW_SECTION_MARGIN: f32 = TITLE_BAR_H + 12.0;

thread_local! {
    /// 預覽量測：這一次繪製畫出的群組標題（文字、視窗座標的 Y）。只在計算「捲到群組」時開啟。
    static PREVIEW_GROUP_TOPS: RefCell<Option<Vec<(String, f32)>>> = const { RefCell::new(None) };
}

/// 預覽：依實際版面決定「捲到群組」的捲動位置（與必要時的視窗高度）。`tops` 為捲動位置 `scroll`
/// 時畫出的群組標題；回傳（捲動位置, 視窗高度）。
fn preview_section_scroll(
    tops: &[(String, f32)],
    scroll: f32,
    section: ManagerPreviewSection,
    content_extent: f32,
    window_h: f32,
) -> Option<(f32, f32)> {
    let index = tops.iter().position(|(text, _)| text == section.title())?;
    let target = tops[index].1 + scroll;
    let fits = |at: f32, h: f32| at <= (content_extent - h).max(0.0) + 0.5;
    // 先試目標群組本身，再試它前面的群組（目標群組的標題仍要在畫面內）；視窗可縮短到最小高度
    for (_, y) in tops[..=index].iter().rev() {
        let at = (y + scroll - PREVIEW_SECTION_MARGIN).max(0.0);
        let shown = |h: f32| target - at + ROW_H <= h;
        if fits(at, window_h) && shown(window_h) {
            return Some((at, window_h));
        }
        let h = (content_extent - at).ceil();
        if h >= MANAGER_MIN_HEIGHT_DIP && h <= window_h && shown(h) {
            return Some((at, h));
        }
    }
    None
}

/// 預覽圖要示範鍵盤焦點環的控制項。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerPreviewFocus {
    /// 側邊欄第 n 個分頁（0..3 為固定分頁，[`MANAGER_FIRST_WIDGET_TAB`] 起為小工具）
    Sidebar(usize),
    /// 側邊欄第 n 個小工具（`ManagerCenterInput::widgets` 的索引）列上的「複製此實例」
    SidebarDuplicate(usize),
    /// 展示架的第 n 個「加入」
    ShelfAdd(usize),
    /// 展示架的第 n 張卡片
    ShelfFold(usize),
    /// 展示架尺寸選擇的第 n 段
    ShelfSize(usize),
    /// 頁面上第一個開關
    FirstToggle,
    /// 頁面上第一個按鈕
    FirstButton,
    /// 頁面上第一個分段控制的第 n 段
    Segment(usize),
    /// 安裝同意面板的「取消」
    ConsentCancel,
    /// 第一個下拉選單
    FirstDropdown,
    /// 第 n 個圖磚選項
    Tile(usize),
}

impl ManagerPreviewFocus {
    const fn target(self) -> a11y::PreviewFocusTarget {
        match self {
            Self::Sidebar(n) => a11y::PreviewFocusTarget::Sidebar(n),
            Self::SidebarDuplicate(n) => a11y::PreviewFocusTarget::SidebarDuplicate(n),
            Self::FirstDropdown => a11y::PreviewFocusTarget::FirstDropdown,
            Self::Tile(n) => a11y::PreviewFocusTarget::Tile(n),
            Self::ShelfAdd(n) => a11y::PreviewFocusTarget::ShelfAdd(n),
            Self::ShelfFold(n) => a11y::PreviewFocusTarget::ShelfFold(n),
            Self::ShelfSize(n) => a11y::PreviewFocusTarget::ShelfSize(n),
            Self::FirstToggle => a11y::PreviewFocusTarget::FirstToggle,
            Self::FirstButton => a11y::PreviewFocusTarget::FirstButton,
            Self::Segment(n) => a11y::PreviewFocusTarget::Segment(n),
            Self::ConsentCancel => a11y::PreviewFocusTarget::ConsentCancel,
        }
    }
}

/// 預覽圖的縮圖放進快取（`overlay.thumb_fade` 指定時同時開始淡入）。
fn store_preview_thumbnails(ui: &mut ManagerUiState, overlay: &ManagerPreviewOverlay) {
    // 縮圖與 [`manager_thumbnail_requests`] 同序：同一小工具的第 n 張屬於它的第 n 個實例（各自的模式
    // 與設定不同）；張數比實例少時，其餘實例沿用最後一張
    let mut seen = HashMap::new();
    for ManagerPreviewThumbnail {
        widget_id,
        size,
        shown,
        result,
    } in &overlay.thumbnails
    {
        let nth = seen.entry((widget_id, *size, shown)).or_insert(0_usize);
        let indices: Vec<usize> = ui
            .widgets
            .iter()
            .enumerate()
            .chain(
                // 「更多小工具」裡還沒安裝的
                (gallery_paint::MORE_BASE..).zip(ui.available.iter().map(|more| &more.entry)),
            )
            .filter(|(_, w)| &w.manifest.widget.id == widget_id)
            .map(|(i, _)| i)
            .skip(*nth)
            .collect();
        *nth += 1;
        let more = (0..ui.available.len()).map(|i| gallery_paint::MORE_BASE + i);
        let community = (0..ui.community.widgets.len()).map(|i| gallery_paint::COMMUNITY_BASE + i);
        let more = more.chain(community).filter(|&w| {
            ui.entry(w)
                .is_some_and(|entry| &entry.manifest.widget.id == widget_id)
        });
        let indices: Vec<usize> = indices.into_iter().chain(more).collect();
        for w_idx in indices {
            if let Some(key) = gallery_paint::thumb_key(ui, w_idx, *size, shown) {
                if overlay.thumb_fade.is_some() && result.is_ok() {
                    ui.thumb_progress.start_fade(key.clone(), Instant::now());
                }
                ui.store_thumbnail(&key, gallery_runtime::thumb_state_from(result.clone()));
            }
        }
    }
}

/// 預覽：頁首橫幅與安裝完成的回饋。
fn apply_preview_notices(ui: &mut ManagerUiState, overlay: &ManagerPreviewOverlay) {
    ui.status_banner = overlay.status_banner.clone().or(ui.status_banner.take());
    ui.about_version.clone_from(&overlay.about_version);
    if let Some((message, widget_id)) = &overlay.installed_widget {
        ui.install_feedback = Some(InstallFeedback::new(
            message.clone(),
            widget_id.clone(),
            Instant::now(),
        ));
        // 與正式執行相同：安裝完成的回饋期間標題列不重複顯示
        ui.status_banner = None;
    }
}

/// 預覽：展示架的類別、尺寸與打開中的內容。
fn apply_preview_shelf(ui: &mut ManagerUiState, overlay: &ManagerPreviewOverlay) {
    if !overlay.shelf_category.is_empty() {
        ui.shelf.category.clone_from(&overlay.shelf_category);
    }
    if let Some(size) = overlay.shelf_size {
        ui.shelf.size = size;
    }
    ui.shelf.content = overlay
        .shelf_content
        .clone()
        .map(|(package, mode)| gallery::ContentId { package, mode });
    if ui.shelf.category != ia::SHELF_CATEGORY_ALL {
        ui.shelf.tree_open.insert(ui.shelf.category.clone());
    }
    if overlay.drag_cancel_area {
        ui.drag_hint = shelf_drag::DragHint::Sidebar { faded: false };
    }
    if let Some(package) = &overlay.unfold_shelf {
        let groups = gallery_paint::shelf_groups(ui);
        let mut contents = groups.iter().flat_map(|group| &group.contents);
        if let Some(content) = contents.find(|content| content.id.package == *package) {
            gallery_paint::toggle_fold(ui, &content.id);
            ui.springs.clear();
        }
    }
    if let Some(n) = overlay.hover_shelf_card {
        let content = gallery_paint::shelf_groups(ui)
            .iter()
            .flat_map(|group| &group.contents)
            .nth(n)
            .map(|content| (content.widget, content.id.mode.clone()));
        ui.hovered = content.map(|(w, mode)| HitId::ShelfFold(w, mode));
    }
}

/// 預覽用的介面狀態：在 `input` 的初始狀態上套用 `overlay` 指定的執行期狀態。
fn preview_ui_state(
    input: &ManagerCenterInput,
    overlay: &ManagerPreviewOverlay,
    tab: usize,
    dpi_scale: f32,
) -> ManagerUiState {
    let mut ui = ManagerUiState::from_input(input, false, tab);
    ui.dpi_scale = dpi_scale;
    // README 示意圖捲到「情境」：示意圖要呈現兩組的內容，強制展開「情境」與「通知」
    // （預設收合；否則截圖只剩群組標題）。展開發生在版面量測之前，捲動位置才正確。
    if overlay.scroll_to_section == Some(ManagerPreviewSection::Scenes) {
        ui.collapsed.scenes = false;
        ui.collapsed.notify = false;
    }
    ui.gallery_query.clone_from(&overlay.gallery_query);
    apply_preview_shelf(&mut ui, overlay);
    if overlay.sidebar_library {
        ui.sidebar_view = gallery::SidebarView::Library;
        ui.rebuild_sidebar();
    }
    if let Some(w) = overlay.hover_sidebar_widget {
        ui.hovered = Some(HitId::NavTab(MANAGER_FIRST_WIDGET_TAB + w));
    }
    ui.content_scroll = SpringVal::new(overlay.content_scroll.max(0.0));
    ui.thumb_progress.set_fade_override(overlay.thumb_fade);
    store_preview_thumbnails(&mut ui, overlay);
    ui.busy_task.clone_from(&overlay.busy_task);
    apply_preview_notices(&mut ui, overlay);
    if overlay.pressed_install_button {
        let _ = ui.press.press(Some(HitId::BtnInstallPackageFile));
    }
    if let Some(id) = &overlay.undo_widget_id {
        let name = input
            .widgets
            .iter()
            .find(|w| &w.manifest.widget.id == id)
            .map_or_else(|| id.clone(), |w| w.manifest.widget.name.clone());
        ui.status_banner = Some(format!("已解除安裝「{name}」"));
        ui.undo_banner = ui.status_banner.clone();
        ui.undo = Some(PendingUndo {
            widget_id: id.clone(),
            name,
            origin_tab: tab,
            left_origin: false,
            until: Instant::now() + UNDO_REMOVAL_WINDOW,
            ends_on_time: true,
        });
    }
    if let Some(fam) = &overlay.undo_font_family {
        ui.status_banner = Some(format!("已移除字型「{fam}」（7 個小工具改用系統預設）"));
        ui.undo_banner = ui.status_banner.clone();
        ui.undo_font = Some(PendingFontUndo {
            entry: ImportedFontEntry {
                file_name: "inter-preview.ttf".to_string(),
                family_name: fam.clone(),
                sha256: "preview".to_string(),
                size_bytes: 348_160,
            },
            prev_global_font: fam.clone(),
            prev_widget_overrides: Vec::new(),
            origin_tab: tab,
            left_origin: false,
            until: Instant::now() + UNDO_REMOVAL_WINDOW,
        });
    }
    ui.font_links_expanded = overlay.expand_font_links;
    if overlay.look_open {
        ui.disclosed = (0..ui.widgets.len()).collect();
    }
    if overlay.advanced_open {
        ui.advanced_open = ui.widgets.iter().map(|w| w.instance_key.clone()).collect();
    }
    if let Some(edit_key) = &overlay.inline_edit_key {
        preview_inline_edit(&mut ui, edit_key, tab);
    }
    if !overlay.host_options.is_empty() {
        ui.set_host_options(overlay.host_options.clone());
    }
    if let Some(preview) = &overlay.accounts {
        accounts::apply_preview(&mut ui, preview, tab);
    }
    if let Some(preview) = &overlay.home {
        home_ui::apply_preview(&mut ui, preview, tab);
    }
    if let Some(preview) = &overlay.list {
        list_field::apply_preview(&mut ui, preview);
    }
    ui
}

/// 預覽：開啟小工具設定頁上 `key` 的下拉選單，並讓它的控制項落在畫面內。
fn open_preview_dropdown(ui: &mut ManagerUiState, key: &str) {
    let Some(w_idx) = ui.active_tab.checked_sub(MANAGER_FIRST_WIDGET_TAB) else {
        return;
    };
    let anchor = HitId::ConfigDropdown(w_idx, key.to_string());
    if let Some(zone) = ui.hits.iter().find(|z| z.id == anchor) {
        let below = zone.rect.bottom + 60.0 - ui.window_height_dip;
        if below > 0.0 {
            let max = compute_max_content_scroll(ui);
            let next = (ui.content_scroll.current + below).clamp(0.0, max);
            ui.content_scroll = SpringVal::new(next);
        }
    }
    if let Some(mut menu) = config_choice_menu(ui, w_idx, key) {
        menu.anim.snap();
        ui.menu = Some(menu);
        ui.sync_menu_focus();
    }
}

/// 預覽的一個畫面：第一次繪製後才知道內容高度與命中區，必要時夾住捲動位移、設定焦點後重畫
/// （重畫會先清除畫面）。
///
/// # Safety
/// `ctx` 必須正在 `BeginDraw` 與 `EndDraw` 之間。
unsafe fn paint_preview_frame(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    ui: &mut ManagerUiState,
    overlay: &ManagerPreviewOverlay,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證 `ctx` 在繪製期間（同 `paint_manager_window` 的前提）。
    unsafe {
        paint_manager_window(ctx, gpu, ui, false)?;
        // 捲動位移超過內容高度（例如「捲到頁尾」的預覽）
        let max_scroll = compute_max_content_scroll(ui);
        if ui.content_scroll.current > max_scroll {
            ui.content_scroll = SpringVal::new(max_scroll);
            paint_manager_window(ctx, gpu, ui, false)?;
        }
        // 下拉選單：知道控制項的位置後捲到看得見的地方再開啟
        if let Some(key) = &overlay.open_dropdown {
            open_preview_dropdown(ui, key);
            paint_manager_window(ctx, gpu, ui, false)?;
        }
        if let Some(preview) = &overlay.accounts {
            accounts::open_preview_menu(ui, preview);
            paint_manager_window(ctx, gpu, ui, false)?;
        }
        if let Some(preview) = &overlay.home {
            home_ui::open_preview_menu(ui, preview);
            paint_manager_window(ctx, gpu, ui, false)?;
        }
        if let Some(preview) = &overlay.list {
            list_field::open_preview_menu(ui, preview);
            paint_manager_window(ctx, gpu, ui, false)?;
        }
        // 焦點環：產生命中區後才知道要聚焦哪個控制項
        if let Some(target) = overlay.focus {
            if let Some(key) = a11y::resolve_preview_focus(&ui.a11y_items, target.target()) {
                ui.focus.set(Some(key));
                ui.focus.visible = true;
                paint_manager_window(ctx, gpu, ui, false)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod preview_section_tests {
    use super::*;

    fn tops(list: &[(&str, f32)]) -> Vec<(String, f32)> {
        list.iter().map(|(t, y)| ((*t).to_string(), *y)).collect()
    }

    #[test]
    fn a_section_in_the_middle_moves_its_header_to_the_top() {
        let t = tops(&[("堆疊", 100.0), (ui_copy_scenes(), 500.0), ("通知", 900.0)]);
        let got = preview_section_scroll(&t, 0.0, ManagerPreviewSection::Scenes, 2000.0, 580.0);
        assert_eq!(got, Some((500.0 - PREVIEW_SECTION_MARGIN, 580.0)));
        // 量測時已經捲動過：換算成內容座標
        let got = preview_section_scroll(&t, 200.0, ManagerPreviewSection::Scenes, 2000.0, 580.0);
        assert_eq!(got, Some((700.0 - PREVIEW_SECTION_MARGIN, 580.0)));
    }

    #[test]
    fn a_section_near_the_end_starts_at_the_previous_section_boundary() {
        let t = tops(&[
            ("診斷", 790.0),
            (deskkit_common::ui_copy::UPDATE_TITLE, 1000.0),
            ("關於 DeskKit", 1250.0),
        ]);
        // 「軟體更新」捲不到頂端、視窗也不能縮到放得下：改把「診斷」放在頂端並把視窗縮短到剛好
        let at = 790.0 - PREVIEW_SECTION_MARGIN;
        let got = preview_section_scroll(&t, 0.0, ManagerPreviewSection::Updates, 1304.0, 580.0);
        assert_eq!(got, Some((at, (1304.0_f32 - at).ceil())));
        // 內容夠長時不縮短
        let got = preview_section_scroll(&t, 0.0, ManagerPreviewSection::Updates, 1600.0, 580.0);
        assert_eq!(got, Some((1000.0 - PREVIEW_SECTION_MARGIN, 580.0)));
        assert_eq!(
            preview_section_scroll(&t, 0.0, ManagerPreviewSection::Scenes, 1600.0, 580.0),
            None,
            "沒有畫出的群組"
        );
    }

    fn ui_copy_scenes() -> &'static str {
        deskkit_common::ui_copy::SCENES_TITLE
    }
}

/// 預覽「捲到群組」：先在離屏位圖上畫一次並記錄群組標題的位置，再決定捲動位置與視窗高度
/// （見 [`preview_section_scroll`]）。找不到群組時維持原本的捲動位置。
///
/// # Safety
/// 使用共用的 `d2d_device` 建立暫時的裝置內容與位圖（與 [`render_manager_preview_png_with`] 相同的前提）。
unsafe fn measure_preview_section(
    gpu: &SharedGpuDevice,
    ui: &mut ManagerUiState,
    section: ManagerPreviewSection,
    scale: f32,
) -> Result<(), RenderError> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let width_px = (ui.window_width_dip * scale).round().max(1.0) as u32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let height_px = (ui.window_height_dip * scale).round().max(1.0) as u32;
    let dpi = scale * 96.0;
    // SAFETY: 呼叫端保證前提；位圖只在這個函式內使用。
    let tops = unsafe {
        let ctx = gpu
            .d2d_device
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
            .map_err(|e| classify_dx_error("CreateDeviceContext(preview measure)", &e))?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: dpi,
            dpiY: dpi,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            ..Default::default()
        };
        let bmp = ctx
            .CreateBitmap(
                D2D_SIZE_U {
                    width: width_px,
                    height: height_px,
                },
                None,
                0,
                &raw const props,
            )
            .map_err(|e| classify_dx_error("CreateBitmap(preview measure)", &e))?;
        ctx.SetTarget(&bmp);
        ctx.SetDpi(dpi, dpi);
        PREVIEW_GROUP_TOPS.with(|t| *t.borrow_mut() = Some(Vec::new()));
        ctx.BeginDraw();
        let painted = paint_manager_window(&ctx, gpu, ui, false);
        let ended = ctx
            .EndDraw(None, None)
            .map_err(|e| classify_dx_error("EndDraw(preview measure)", &e));
        let tops = PREVIEW_GROUP_TOPS
            .with(|t| t.borrow_mut().take())
            .unwrap_or_default();
        painted?;
        ended?;
        tops
    };
    if let Some((scroll, height)) = preview_section_scroll(
        &tops,
        ui.content_scroll.current,
        section,
        ui.content_extent,
        ui.window_height_dip,
    ) {
        if (height - ui.window_height_dip).abs() > 0.5 {
            ui.window_height_dip = height;
            ui.restored_window_dip = (ui.window_width_dip, height);
            ui.preferred_window_dip = (ui.window_width_dip, height);
        }
        ui.content_scroll = SpringVal::new(scroll);
    }
    Ok(())
}

/// `--render-preview`：單一小工具設定頁的列內文字編輯（指定 `config` 欄位鍵名）。
fn preview_inline_edit(ui: &mut ManagerUiState, edit_key: &str, tab: usize) {
    if tab < MANAGER_FIRST_WIDGET_TAB {
        return;
    }
    let w_idx = tab - MANAGER_FIRST_WIDGET_TAB;
    if let Some(entry) = ui.widgets.get(w_idx) {
        let draft = entry
            .config_values
            .get(edit_key)
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| "https://calendar.example/private.ics".to_string());
        ui.inline_edit = Some(InlineEditState {
            w_idx,
            key: edit_key.to_string(),
            sensitive: is_sensitive_config_key(edit_key),
            revealed: false,
            draft,
            field_rect: None,
            scene: None,
        });
    }
}

/// 同 [`render_manager_preview_png`]，另外套用 `overlay` 指定的執行期狀態（復原橫幅、安裝進行中）。
///
/// # Errors
/// Direct2D 離屏繪製或 PNG 寫入失敗時回傳 [`RenderError`]。
pub fn render_manager_preview_png_with(
    gpu: &SharedGpuDevice,
    input: &ManagerCenterInput,
    overlay: &ManagerPreviewOverlay,
    tab: usize,
    dpi_scale: f32,
    path: &Path,
) -> Result<(), RenderError> {
    let scale = dpi_scale.max(0.5);
    let mut ui = preview_ui_state(input, overlay, tab, scale);
    scene_ui::apply_preview_overlay(&mut ui, overlay, tab);
    if let Some(sz) = overlay.window_size_dip {
        let (rw, rh) = clamp_manager_window_dip(Some(sz));
        ui.window_width_dip = rw;
        ui.window_height_dip = rh;
        ui.restored_window_dip = (rw, rh);
        ui.preferred_window_dip = (rw, rh);
    }
    if let Some(section) = overlay.scroll_to_section {
        // SAFETY: 量測用的離屏繪製，前提與下方相同（共用 `d2d_device`、繪製後即丟棄）。
        unsafe { measure_preview_section(gpu, &mut ui, section, scale)? };
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let width_px = (ui.window_width_dip * scale).round().max(1.0) as u32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let height_px = (ui.window_height_dip * scale).round().max(1.0) as u32;
    let dpi = scale * 96.0;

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
        let draw_res = paint_preview_frame(&ctx, gpu, &mut ui, overlay);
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

/// 把宿主的資源診斷字串轉成使用者看得懂的一句話；異常時保留原始明細供回報問題。
fn friendly_health_summary(raw: &str) -> String {
    if !raw.contains("健康") {
        return raw.to_string();
    }
    let memory = raw
        .split('·')
        .map(str::trim)
        .find_map(|part| part.strip_prefix("記憶體:"))
        .map(|rest| {
            rest.trim()
                .trim_end_matches("（健康）")
                .trim()
                .replace("MiB", "MB")
        });
    match memory {
        Some(mem) if !mem.is_empty() => format!("運作正常 · 使用記憶體 {mem}"),
        _ => "運作正常".to_string(),
    }
}

/// 視窗外形完全由自己繪製的 16 DIP 圓角矩形決定，圓角外的像素保持透明。
///
/// 不可使用 DWM 的系統背景材質或系統圓角：系統材質會鋪滿整個矩形視窗，系統圓角半徑固定為 8 DIP
/// （遠端桌面等環境甚至不套用），兩者都會在 16 DIP 圓角外露出一圈方形底色。
fn apply_dwm_chrome(hwnd: HWND, dark: bool) {
    let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_DONOTROUND;
    let backdrop: u32 = DWMSBT_NONE;
    let border_none: u32 = DWMWA_COLOR_NONE;
    let dark_flag: i32 = i32::from(dark);
    // SAFETY: 呼叫 Windows 11 DWM API 關閉系統圓角、系統背景材質與 1px 系統視窗外框，並設定深淺色框架。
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
            DWMWA_BORDER_COLOR,
            (&raw const border_none).cast(),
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
                // 主程式內嵌的應用程式圖示（資源 ID 1，見 deskkit-app/build.rs）；沒有時為預設圖示
                hIcon: LoadIconW(Some(hinst.into()), PCWSTR(std::ptr::without_provenance(1)))
                    .unwrap_or_default(),
                lpszClassName: MANAGER_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&raw const wc);
            let shadow = WNDCLASSEXW {
                cbSize: u32::try_from(std::mem::size_of::<WNDCLASSEXW>()).unwrap_or(0),
                lpfnWndProc: Some(shadow_wndproc),
                hInstance: hinst.into(),
                lpszClassName: SHADOW_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&raw const shadow);
        }
    }
}

/// 陰影視窗不處理任何訊息。
unsafe extern "system" fn shadow_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 轉交系統預設處理。
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// 虛擬鍵碼 → 鍵盤操作。
fn nav_key(vk: u16, shift: bool) -> Option<NavKey> {
    Some(match vk {
        v if v == VK_TAB.0 => NavKey::Tab { shift },
        v if v == VK_LEFT.0 => NavKey::Previous,
        v if v == VK_RIGHT.0 => NavKey::Next,
        v if v == VK_UP.0 => NavKey::Up,
        v if v == VK_DOWN.0 => NavKey::Down,
        v if v == VK_HOME.0 => NavKey::Home,
        v if v == VK_END.0 => NavKey::End,
        v if v == VK_PRIOR.0 => NavKey::PageUp,
        v if v == VK_NEXT.0 => NavKey::PageDown,
        v if v == VK_SPACE.0 => NavKey::Space,
        v if v == VK_RETURN.0 => NavKey::Enter,
        v if v == VK_ESCAPE.0 => NavKey::Escape,
        _ => return None,
    })
}

#[allow(clippy::cast_possible_truncation)]
fn lparam_to_dip(lparam: LPARAM, dpi_scale: f32) -> (f32, f32) {
    let x = f32::from((lparam.0 & 0xFFFF) as i16);
    let y = f32::from(((lparam.0 >> 16) & 0xFFFF) as i16);
    (x / dpi_scale, y / dpi_scale)
}

/// 拖放項目中的第一個路徑（`WM_DROPFILES`）。
///
/// # Safety
/// `hdrop` 必須是 `WM_DROPFILES` 傳入、尚未 `DragFinish` 的控制代碼。
unsafe fn first_dropped_path(hdrop: windows::Win32::UI::Shell::HDROP) -> Option<(PathBuf, u32)> {
    use windows::Win32::UI::Shell::DragQueryFileW;
    // SAFETY: 呼叫端保證 `hdrop` 有效；先以 `None` 查詢字元數，再配置含結尾 NUL 的緩衝區讀取。
    unsafe {
        let count = DragQueryFileW(hdrop, u32::MAX, None);
        if count == 0 {
            return None;
        }
        let len = usize::try_from(DragQueryFileW(hdrop, 0, None)).ok()?;
        if len == 0 || len > 32_767 {
            return None;
        }
        let mut buf = vec![0u16; len + 1];
        let copied = usize::try_from(DragQueryFileW(hdrop, 0, Some(&mut buf))).ok()?;
        buf.truncate(copied.min(len));
        String::from_utf16(&buf)
            .ok()
            .map(|path| (PathBuf::from(path), count))
    }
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

        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ManagerWindowSlot<'_, '_>;
        let Some(slot) = ptr.as_ref() else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        // `WM_NCCALCSIZE`（移除標準非用戶端框）與 `WM_ERASEBKGND`（由 DirectComposition 繪製）不需借用
        // `slot.runtime`，提前直返確保重入時也絕不會退回系統框或閃爍。
        if msg == WM_NCCALCSIZE && wparam.0 != 0 {
            return LRESULT(0);
        }
        if msg == WM_ERASEBKGND {
            return LRESULT(1);
        }
        // `WM_CTLCOLOREDIT` 由無鎖色彩表直接回應，即使 `WindowRuntime` 借用期間同步重入也絕不閃白（對應 P0-2）
        if msg == search_field::WM_CTLCOLOREDIT {
            if let Some(res) = slot.edit_colors.answer_ctl_color(wparam, lparam) {
                return res;
            }
        }
        // 系統的移動、縮放與視窗選單有自己的訊息迴圈，`show_manager_center` 的迴圈在那期間不會執行：
        // 由計時器與移動訊息推進影格，桌面小工具與預覽照常更新
        if slot.on_modal_loop_message(hwnd, msg, wparam, lparam) {
            return LRESULT(0);
        }
        // 未處理的訊息（含 `WM_NCLBUTTONDOWN`/`WM_SYSCOMMAND` 等會進入系統模態移動／縮放迴圈的訊息）
        // 不借用 `slot.runtime` 直接轉交 `DefWindowProcW`，確保重入的 `WM_WINDOWPOSCHANGED`/`WM_SIZE`
        // 永遠可正常同步陰影與版面（徹底修正 A15）。
        if !should_borrow_runtime_for_message(msg) {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }

        // 系統偏好改變（深淺色、高對比、強調色、動畫效果、文字大小；`FP-23`）：重讀後重繪，
        // 文字大小改變時與 `WM_DPICHANGED` 相同，在釋放借用後才 `SetWindowPos` 並重建繪圖表面
        // 一連串廣播只投遞一次 `WM_SYSTEM_PREFS_CHANGED`，與外觀無關的設定（環境變數等）直接略過
        // 解析度或工作區改變但 DPI 不變（`WM_DISPLAYCHANGE`，`FP-11B-7`）也重新計算倍率並夾進工作區
        if msg == WM_SETTINGCHANGE
            || msg == WM_DWMCOLORIZATIONCOLORCHANGED
            || msg == WM_DISPLAYCHANGE
        {
            let relevant = msg != WM_SETTINGCHANGE || {
                // SAFETY: `WM_SETTINGCHANGE` 的非零 `lParam` 指向系統提供、以 NUL 結尾的 UTF-16 字串。
                let area = (lparam.0 != 0)
                    .then(|| PCWSTR(lparam.0 as *const u16).to_string().ok())
                    .flatten();
                deskkit_common::system_prefs::setting_change_affects_appearance(
                    u32::try_from(wparam.0).unwrap_or(0),
                    area.as_deref(),
                )
            };
            if msg == WM_DISPLAYCHANGE {
                slot.cancel_shelf_drag(hwnd);
            }
            if relevant {
                slot.post_prefs_changed(hwnd);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        if msg == WM_SYSTEM_PREFS_CHANGED {
            let rezoom = {
                let Ok(mut rt_guard) = slot.runtime.try_borrow_mut() else {
                    // 借用中（重入）：不丟掉這次變更，保持「已投遞」並稍後重試
                    slot.retry_prefs_later(hwnd);
                    return LRESULT(0);
                };
                slot.prefs_dirty.set(false);
                if let Some((layout, same_scale)) = slot.pending_zoom_finish.take() {
                    rt_guard.finish_dpi_change(hwnd, layout, same_scale);
                }
                slot.monitor
                    .set(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST).0 as isize);
                rt_guard.refresh_system_appearance(hwnd);
                rt_guard.prepare_zoom_change(hwnd)
            };
            if let Some((layout, restore)) = rezoom {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    layout.x,
                    layout.y,
                    layout.width,
                    layout.height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                if let Some((restored_dip, scale, work)) = restore {
                    apply_zoomed_restore_rect(hwnd, restored_dip, scale, work);
                }
                slot.finish_zoom_or_retry(hwnd, layout, false);
            }
            return LRESULT(0);
        }

        // `WM_DPICHANGED` 需在釋放 `RefCell` 借用後呼叫 `SetWindowPos`，再重新借用重建繪圖表面
        if msg == WM_DPICHANGED {
            slot.cancel_shelf_drag(hwnd);
            let new_dpi = u32::try_from(wparam.0 & 0xFFFF).unwrap_or(96);
            let suggested = (lparam.0 as *const RECT).as_ref().copied();
            let prepared = {
                let Ok(mut rt_guard) = slot.runtime.try_borrow_mut() else {
                    // 借用中（重入）：稍後以 `WM_SYSTEM_PREFS_CHANGED` 依新 DPI 重新計算倍率並重排
                    slot.retry_prefs_later(hwnd);
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                };
                rt_guard.prepare_dpi_change(hwnd, new_dpi, suggested)
            };
            let (layout, same_scale) = prepared;
            let _ = SetWindowPos(
                hwnd,
                None,
                layout.x,
                layout.y,
                layout.width,
                layout.height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            slot.finish_zoom_or_retry(hwnd, layout, same_scale);
            slot.monitor
                .set(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST).0 as isize);
            return LRESULT(0);
        }

        let mut capture_op: Option<bool> = None;
        let (handled, pending_window_cmd): (Option<LRESULT>, Option<SHOW_WINDOW_CMD>) = {
            let Ok(mut rt_guard) = slot.runtime.try_borrow_mut() else {
                // 若處於非預期重入則直接安全退回預設處理，絕不產生 Rust `&mut` 別名未定義行為
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            };
            let rt = &mut *rt_guard;
            let result = match msg {
                WM_DROPFILES => {
                    // 拖放 `.dkwidget` 或套件資料夾（`FP-33`）：只取第一個項目，與「安裝套件檔…」走同一條同意流程
                    let hdrop = windows::Win32::UI::Shell::HDROP(wparam.0 as *mut c_void);
                    let dropped = first_dropped_path(hdrop);
                    windows::Win32::UI::Shell::DragFinish(hdrop);
                    if let Some((path, count)) = dropped {
                        let _ = SetForegroundWindow(hwnd);
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        rt.request_review(path);
                        if count > 1 && rt.pending_modal.is_some() {
                            rt.ui.status_banner = Some(
                                deskkit_common::ui_copy::INSTALL_ONLY_ONE_PACKAGE
                                    .replace("{name}", &name),
                            );
                        }
                        rt.ui.last_frame = Instant::now();
                        rt.redraw(hwnd);
                    }
                    Some(LRESULT(0))
                }
                WM_GETMINMAXINFO => {
                    if let Some(mmi) = (lparam.0 as *mut MINMAXINFO).as_mut() {
                        let dpi = GetDpiForWindow(hwnd);
                        #[allow(clippy::cast_precision_loss)]
                        let scale = if dpi >= 48 {
                            (dpi as f32) / 96.0 * rt.ui_zoom
                        } else {
                            rt.dpi_scale.max(0.5)
                        };
                        #[allow(clippy::cast_possible_truncation)]
                        let min_w = (MANAGER_MIN_WIDTH_DIP * scale).round() as i32;
                        #[allow(clippy::cast_possible_truncation)]
                        let min_h = (MANAGER_MIN_HEIGHT_DIP * scale).round() as i32;
                        mmi.ptMinTrackSize.x = min_w;
                        mmi.ptMinTrackSize.y = min_h;
                        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                        let mut info = MONITORINFO {
                            cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(0),
                            ..Default::default()
                        };
                        if GetMonitorInfoW(monitor, &raw mut info).as_bool() {
                            mmi.ptMaxPosition.x = info.rcWork.left - info.rcMonitor.left;
                            mmi.ptMaxPosition.y = info.rcWork.top - info.rcMonitor.top;
                            mmi.ptMaxSize.x = info.rcWork.right - info.rcWork.left;
                            mmi.ptMaxSize.y = info.rcWork.bottom - info.rcWork.top;
                        }
                    }
                    Some(LRESULT(0))
                }
                WM_NCHITTEST => {
                    let raw = lparam.0;
                    #[allow(clippy::cast_possible_truncation)]
                    let sx = i32::from((raw & 0xFFFF) as i16);
                    #[allow(clippy::cast_possible_truncation)]
                    let sy = i32::from(((raw >> 16) & 0xFFFF) as i16);
                    let mut pt = POINT { x: sx, y: sy };
                    let _ = ScreenToClient(hwnd, &raw mut pt);
                    let scale = rt.dpi_scale.max(0.5);
                    #[allow(clippy::cast_precision_loss)]
                    let (dx, dy) = (pt.x as f32 / scale, pt.y as f32 / scale);
                    let has_interactive = rt.ui.hit_at(dx, dy).is_some();
                    let code = classify_window_nchittest(
                        dx,
                        dy,
                        rt.ui.window_width_dip,
                        rt.ui.window_height_dip,
                        rt.ui.window_maximized,
                        has_interactive,
                        rt.ui.consent.is_some()
                            || rt.ui.scenes.sheet.is_some()
                            || rt.ui.accounts.sheet_open()
                            || rt.ui.menu.is_some(),
                    );
                    Some(LRESULT(isize::try_from(code).unwrap_or(1)))
                }
                WM_SIZE => {
                    if wparam.0 == SIZE_MINIMIZED as usize {
                        rt.sync_shadow_window(hwnd);
                    } else {
                        let w_px = u32::try_from(lparam.0 & 0xFFFF).unwrap_or(0);
                        let h_px = u32::try_from((lparam.0 >> 16) & 0xFFFF).unwrap_or(0);
                        let zoomed = IsZoomed(hwnd).as_bool();
                        rt.apply_resize(hwnd, w_px, h_px, zoomed);
                        // 從最小化還原：重畫錯過的畫面，恢復被暫停的動畫
                        rt.redraw_if_stale(hwnd);
                    }
                    Some(LRESULT(0))
                }
                WM_ENTERSIZEMOVE => {
                    rt.resizing = true;
                    rt.shadow_dirty = false;
                    Some(LRESULT(0))
                }
                WM_EXITSIZEMOVE => {
                    rt.resizing = false;
                    let need_shadow_repaint = std::mem::take(&mut rt.shadow_dirty);
                    if need_shadow_repaint && !rt.ui.window_maximized {
                        if let Presenter::Composition(ref mut host) = rt.presenter {
                            let _ = host.resize(rt.metrics, rt.shadow_alpha, true);
                        }
                        rt.sync_shadow_window(hwnd);
                        rt.redraw(hwnd);
                    } else {
                        rt.sync_shadow_window(hwnd);
                    }
                    // 拖到另一個螢幕（同 DPI 時 Windows 不送 `WM_DPICHANGED`）：重新計算倍率
                    slot.note_monitor(hwnd);
                    Some(LRESULT(0))
                }
                WM_WINDOWPOSCHANGED => {
                    rt.sync_shadow_window(hwnd);
                    // 拖移迴圈外的換螢幕（Win+Shift+方向鍵、程式移動）；拖移中留給 `WM_EXITSIZEMOVE`
                    if !rt.resizing {
                        slot.note_monitor(hwnd);
                    }
                    None
                }
                WM_PAINT => {
                    rt.redraw(hwnd);
                    None
                }
                WM_TIMER if wparam.0 == ANIM_TIMER_ID || wparam.0 == WAKE_TIMER_ID => {
                    if wparam.0 == WAKE_TIMER_ID {
                        let _ = KillTimer(Some(hwnd), WAKE_TIMER_ID);
                        rt.ui.animating = true;
                    }
                    rt.ui.step_animations(Instant::now());
                    match window_visibility(hwnd) {
                        WindowVisibility::Shown => rt.redraw_step(hwnd),
                        WindowVisibility::Cloaked => {
                            // 被 DWM 遮蔽（其他虛擬桌面）：動畫照常推進但不重畫，收斂時停掉計時器；
                            // 再次看得到（回到前景或顯示）時重畫一次
                            rt.stale_while_hidden = true;
                            rt.ensure_anim_timer(hwnd);
                        }
                        WindowVisibility::Hidden => {
                            // 最小化或隱藏：停掉計時器；還原、顯示或回到前景時重畫並重新開始
                            rt.stale_while_hidden = true;
                            let _ = KillTimer(Some(hwnd), ANIM_TIMER_ID);
                            rt.timer_running = false;
                        }
                    }
                    Some(LRESULT(0))
                }
                WM_SHOWWINDOW => {
                    // 再次顯示：重畫看不到時錯過的畫面，恢復動畫
                    if wparam.0 != 0 {
                        rt.redraw_if_stale(hwnd);
                    }
                    None
                }
                WM_TIMER if wparam.0 == PREFS_RETRY_TIMER_ID => {
                    let _ = KillTimer(Some(hwnd), PREFS_RETRY_TIMER_ID);
                    let _ = PostMessageW(Some(hwnd), WM_SYSTEM_PREFS_CHANGED, WPARAM(0), LPARAM(0));
                    Some(LRESULT(0))
                }
                WM_MOUSEWHEEL => {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                    let delta = f32::from(((wparam.0 >> 16) & 0xFFFF) as i16);
                    let step = -(delta / 120.0) * 32.0;
                    let mut at = POINT::default();
                    let _ = GetCursorPos(&raw mut at);
                    let _ = ScreenToClient(hwnd, &raw mut at);
                    #[allow(clippy::cast_precision_loss)]
                    let (at_x, at_y) = (at.x as f32 / rt.dpi_scale, at.y as f32 / rt.dpi_scale);
                    if rt.wheel_over_menu(at_x, at_y, step) {
                        rt.redraw(hwnd);
                    } else if rt.ui.consent.is_some() {
                        rt.ui.consent_scroll =
                            (rt.ui.consent_scroll + step).clamp(0.0, rt.ui.consent_scroll_max);
                        rt.redraw(hwnd);
                    } else {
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
                        rt.wheel_scroll(hwnd, in_sidebar, step);
                    }
                    Some(LRESULT(0))
                }
                WM_MOUSEMOVE => {
                    if !rt.tracking_mouse {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: u32::try_from(std::mem::size_of::<TRACKMOUSEEVENT>())
                                .unwrap_or(0),
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&raw mut tme);
                        rt.tracking_mouse = true;
                    }
                    let (dx, dy) = lparam_to_dip(lparam, rt.dpi_scale);
                    let left_down = wparam.0 & MK_LBUTTON != 0;
                    if let Some((target, kind, track)) = rt.ui.dragging_slider {
                        rt.update_slider_from_x(hwnd, target, kind, track, dx);
                    } else if rt.move_shelf_drag(hwnd, (dx, dy), lparam.0, left_down) {
                        // 拖移中：滑過狀態已結束，由分身跟著游標
                    } else {
                        let new_hover = rt.ui.hit_at(dx, dy);
                        let press_changed = rt.ui.press.moved(new_hover.as_ref());
                        rt.hover_menu_item(new_hover.as_ref());
                        let at = (dx, dy);
                        let outline =
                            rt.ui
                                .point_shelf_card(new_hover.as_ref(), at, Instant::now());
                        if press_changed || outline {
                            rt.ui.hovered = new_hover;
                            rt.redraw(hwnd);
                        } else if new_hover != rt.ui.hovered {
                            rt.change_hover(hwnd, new_hover);
                        } else if rt.ui.animating && !rt.timer_running {
                            // 傾斜由計時器逐格重畫，不隨每則滑鼠訊息重畫
                            rt.ensure_anim_timer(hwnd);
                        }
                    }
                    Some(LRESULT(0))
                }
                WM_MOUSELEAVE => {
                    rt.tracking_mouse = false;
                    let outline = rt.ui.end_card_hover(Instant::now());
                    let had_hover = rt.ui.hovered.take().is_some();
                    if had_hover || outline {
                        rt.redraw(hwnd);
                    }
                    Some(LRESULT(0))
                }
                WM_LBUTTONDOWN => {
                    let (dx, dy) = lparam_to_dip(lparam, rt.dpi_scale);
                    let hit = rt.ui.hit_at(dx, dy);
                    if rt.ui.menu.is_some() {
                        rt.ui.focus.visible = false;
                    } else {
                        // 滑鼠操作：隱藏焦點環，焦點移到按下的控制項
                        rt.focus_from_pointer(dx, dy);
                        rt.arm_shelf_drag(hit.as_ref(), (dx, dy));
                    }
                    if hit == Some(HitId::MenuBackdrop) {
                        // 點選單以外的地方：只關閉選單，這次點擊不觸發底下的控制項
                        rt.ui.close_menu();
                        rt.redraw(hwnd);
                    } else if let Some(HitId::ToneSlider(target, kind)) = hit {
                        if let Some(&track) = rt.ui.slider_tracks.get(&(target, kind)) {
                            rt.ui.dragging_slider = Some((target, kind, track));
                            capture_op = Some(true);
                            rt.update_slider_from_x(hwnd, target, kind, track, dx);
                        }
                    } else if rt.ui.press.press(hit) {
                        // 擷取滑鼠：拖出視窗外放開也收得到 WM_LBUTTONUP（屆時不觸發）
                        capture_op = Some(true);
                        rt.redraw(hwnd);
                    }
                    Some(LRESULT(0))
                }
                WM_LBUTTONUP => {
                    if rt.ui.dragging_slider.take().is_some() {
                        capture_op = Some(false);
                        if std::mem::take(&mut rt.ui.slider_dirty) {
                            rt.emit_live_change();
                        }
                        rt.redraw(hwnd);
                    } else if rt.release_shelf_drag(hwnd, lparam.0) {
                        capture_op = Some(false);
                    } else {
                        let (dx, dy) = lparam_to_dip(lparam, rt.dpi_scale);
                        let released_on = rt.ui.hit_at(dx, dy);
                        let clicked = rt.ui.press.release(released_on.as_ref());
                        capture_op = Some(false);
                        match clicked {
                            Some(hit) => rt.handle_click(hwnd, hit),
                            None => rt.redraw(hwnd),
                        }
                    }
                    Some(LRESULT(0))
                }
                WM_RBUTTONDOWN => {
                    rt.cancel_shelf_drag(hwnd, ManagerDragCancel::RightClick);
                    None
                }
                WM_CAPTURECHANGED => {
                    rt.cancel_shelf_drag(hwnd, ManagerDragCancel::CaptureLost);
                    let was_slider = rt.ui.dragging_slider.take().is_some();
                    if was_slider && std::mem::take(&mut rt.ui.slider_dirty) {
                        rt.emit_live_change();
                    }
                    if rt.ui.press.cancel() || was_slider {
                        rt.redraw(hwnd);
                    }
                    Some(LRESULT(0))
                }
                WM_KEYDOWN => {
                    let vk = u16::try_from(wparam.0).unwrap_or(0);
                    // lParam 第 30 位元：按鍵在這則訊息之前已經按著（自動重複）
                    let repeat = (lparam.0 >> 30) & 1 == 1;
                    // GetKeyState 的最高位元（負值）表示按住
                    let shift = GetKeyState(i32::from(VK_SHIFT.0)) < 0;
                    // Ctrl+F：搜尋小工具（必要時先切到小工具庫）
                    if rt.shelf_drag.is_active() {
                        // 拖移中只接受 Esc，其他按鍵不操作底下的介面
                        if vk == VK_ESCAPE.0 {
                            rt.cancel_shelf_drag(hwnd, ManagerDragCancel::Escape);
                        }
                        Some(LRESULT(0))
                    } else if vk == u16::from(b'F') && GetKeyState(i32::from(VK_CONTROL.0)) < 0 {
                        rt.focus_search(hwnd);
                        Some(LRESULT(0))
                    } else {
                        match nav_key(vk, shift) {
                            Some(key) if rt.handle_nav_key(hwnd, key, repeat) => Some(LRESULT(0)),
                            _ => None,
                        }
                    }
                }
                WM_KEYUP => {
                    if rt.ui.dragging_slider.is_none() && rt.ui.slider_dirty {
                        rt.flush_slider_dirty();
                        rt.redraw(hwnd);
                    }
                    None
                }
                WM_GETOBJECT => rt.answer_uia(hwnd, wparam, lparam),
                WM_APP_MANAGER_UIA => {
                    rt.process_uia_requests(hwnd);
                    Some(LRESULT(0))
                }
                search_field::WM_APP_SEARCH_GETOBJECT => Some(
                    rt.answer_search_uia(hwnd, wparam, lparam)
                        .unwrap_or(LRESULT(0)),
                ),
                WM_CHAR if rt.ui.menu.is_some() => {
                    let unit = u16::try_from(wparam.0 & 0xFFFF).unwrap_or(0);
                    if let Some(ch) = char::from_u32(u32::from(unit)) {
                        rt.menu_type_ahead(hwnd, ch);
                    }
                    Some(LRESULT(0))
                }
                WM_COMMAND
                | WM_CHAR
                | search_field::WM_CTLCOLOREDIT
                | search_field::WM_APP_SEARCH_KEY
                | inline_field::WM_APP_INLINE_KEY => rt
                    .handle_inline_message(hwnd, msg, wparam, lparam)
                    .or_else(|| rt.handle_search_message(hwnd, msg, wparam, lparam)),
                WM_ACTIVATE => {
                    // 視窗離開前景時隱藏焦點環，回到前景時再出現
                    let active = u32::try_from(wparam.0 & 0xFFFF).unwrap_or(0) != WA_INACTIVE;
                    if !active {
                        rt.cancel_shelf_drag(hwnd, ManagerDragCancel::CaptureLost);
                    }
                    if active != rt.ui.window_active {
                        rt.ui.window_active = active;
                        rt.ui.close_menu();
                        if active {
                            rt.recheck_local_programs(hwnd);
                        }
                        rt.redraw(hwnd);
                    }
                    // 回到前景（例如切回這個虛擬桌面）：重畫看不到時錯過的畫面，恢復動畫
                    rt.redraw_if_stale(hwnd);
                    None
                }
                WM_CLOSE => {
                    rt.flush_slider_dirty();
                    rt.accepted = true;
                    rt.done = true;
                    Some(LRESULT(0))
                }
                _ => None,
            };
            if rt.shelf_drag.take_release_capture() {
                capture_op = Some(false);
            }
            let window_cmd = rt.pending_window_cmd.take();
            (result, window_cmd)
        };

        // 以下呼叫皆在釋放 `RefCell<WindowRuntime>` 借用後執行，確保同步送達的重入訊息一律可正常處理
        match capture_op {
            Some(true) => {
                let _ = SetCapture(hwnd);
            }
            Some(false) => shelf_drag::release_own_capture(hwnd),
            None => {}
        }
        if let Some(cmd) = pending_window_cmd {
            let _ = ShowWindow(hwnd, cmd);
        }
        match handled {
            Some(res) => res,
            None => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// 開啟時整個版面的進場位移（DIP）。減少動態時只淡入、不往上滑；繪製與 UIA 邊界共用，兩者一致
/// （`FP-23`）。
fn entrance_slide_y(ui: &ManagerUiState) -> f32 {
    if deskkit_common::system_prefs::reduce_motion() {
        0.0
    } else {
        (1.0 - ui.entrance.current) * 10.0
    }
}

/// 連結文字的懸停色（`FP-23`）：往遠離底色的方向移動明度 0.08（淺色介面變深、深色介面變亮），
/// 色相不變、對比度只會更高。
fn link_hover_color(link: ColorRgba, dark_ui: bool) -> ColorRgba {
    use deskkit_common::system_prefs::{hsl_to_rgb, rgb_to_hsl};
    let (h, s, l) = rgb_to_hsl(link);
    let l = if dark_ui {
        (l + 0.08).min(1.0)
    } else {
        (l - 0.08).max(0.0)
    };
    hsl_to_rgb(h, s, l, link.a)
}

/// 繪製整個管理中心介面（同時服務實機視窗與離屏 PNG 預覽）。
#[allow(clippy::too_many_lines)]
unsafe fn paint_manager_window(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    ui: &mut ManagerUiState,
    material: bool,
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
        // SAFETY: `d2d_factory` 有效，建立圓頭筆畫供向量圖示繪製。
        unsafe { ID2D1Factory::CreateStrokeStyle(&gpu.d2d_factory, &raw const props, None).ok() }
    };
    ui.hits.clear();
    ui.inert_hits.clear();
    ui.info_zones.clear();
    ui.thumb_wants.clear();
    ui.frame.cards.clear();
    ui.frame.rows.clear();
    ui.frame.list = None;
    ui.frame.title_bar = false;
    ui.slider_tracks.clear();
    ui.floating_toast_rect = None;
    ui.title_bar_rect = None;
    if ui.consent.is_some() || ui.scenes.sheet.is_some() || ui.accounts.sheet_open() {
        // 工作表蓋上來：選單先關閉，工作表關閉後焦點才會回到開啟選單的控制項
        ui.close_menu();
    }
    ui.material = material;
    let palette = ui
        .hc_palette
        .unwrap_or_else(HighContrastPalette::from_system);
    let colors = &ManagerColors::resolve(ui.theme, material, &palette);
    let w = ui.window_width_dip;
    let h = ui.window_height_dip;
    let corner_r = if ui.window_maximized {
        0.0
    } else {
        MANAGER_RADIUS_DIP
    };
    let slide_y = entrance_slide_y(ui);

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

        // 1. 視窗基底：內容區與側邊欄各自填滿、互不重疊（側邊欄半透明時才不會疊到內容區的底色）
        let outer_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 0.0,
                top: slide_y,
                right: w,
                bottom: h,
            },
            radiusX: corner_r,
            radiusY: corner_r,
        };
        let win_brush = solid(ctx, scale_alpha(colors.window_bg, ui.entrance.current))?;
        let sb_brush = solid(ctx, scale_alpha(colors.sidebar_bg, ui.entrance.current))?;
        for (left, right, brush) in [
            (0.0, SIDEBAR_WIDTH_DIP, &sb_brush),
            (SIDEBAR_WIDTH_DIP, w, &win_brush),
        ] {
            ctx.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left,
                    top: 0.0,
                    right,
                    bottom: h,
                },
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED,
            );
            ctx.FillRoundedRectangle(&raw const outer_rr, brush);
            ctx.PopAxisAlignedClip();
        }

        // 側邊欄／內容區分隔線：只在系統高對比時畫（側邊欄與視窗底色同色，這是唯一的邊界）；
        // 一般模式下側邊欄底色本身已與內容區有深淺差，不再疊分隔線（減少視覺雜訊）。
        if colors.high_contrast {
            let hairline_brush = solid(ctx, colors.hairline)?;
            ctx.DrawLine(
                Vector2 {
                    X: SIDEBAR_WIDTH_DIP + 0.5,
                    Y: slide_y,
                },
                Vector2 {
                    X: SIDEBAR_WIDTH_DIP + 0.5,
                    Y: h,
                },
                &hairline_brush,
                1.0,
                None,
            );
        }

        // 2. 側邊欄頂部品牌標誌（取代 macOS 三色燈，維持整條頂部可拖曳；視覺中心 20.0 與右側標題／視窗鈕齊平）
        paint_sidebar_brand_header(ctx, dwrite, colors, slide_y, ui.window_active)?;

        // 3. 側邊欄：固定分頁 + 可捲動的小工具清單（「顯示中」「未顯示」兩組，所有列同高、同字級）
        let pill_left = 10.0;
        let pill_right = SIDEBAR_WIDTH_DIP - 10.0;
        let list_top = SIDEBAR_LIST_TOP + slide_y;
        let list_bottom = h - SIDEBAR_LIST_BOTTOM_INSET;
        if ui.active_tab < MANAGER_FIRST_WIDGET_TAB {
            let pill_y = ui.sidebar_sys_pill_y.current + slide_y;
            draw_sidebar_selection_pill(
                ctx,
                D2D_RECT_F {
                    left: pill_left,
                    top: pill_y,
                    right: pill_right,
                    bottom: pill_y + SIDEBAR_ROW_H,
                },
                colors,
            )?;
        }

        for (idx, label) in SYS_NAV_LABELS.into_iter().enumerate() {
            let y = sidebar_sys_y(idx) + slide_y;
            let selected = ui.active_tab == idx;
            let row_rect = D2D_RECT_F {
                left: pill_left,
                top: y,
                right: pill_right,
                bottom: y + SIDEBAR_ROW_H,
            };
            // 未選中列的 Hover 態（Quiet Glass：克制微透明底；高對比改外框）
            if !selected && ui.hovered.as_ref() == Some(&HitId::NavTab(idx)) {
                paint_sidebar_row_hover(ctx, row_rect, colors)?;
            }
            let icon_rect = D2D_RECT_F {
                left: 18.0,
                top: y + 3.0,
                right: 38.0,
                bottom: y + 23.0,
            };
            draw_sidebar_icon_slot(ctx, icon_rect, colors, selected)?;
            draw_sidebar_glyph(
                ctx,
                idx,
                28.0,
                y + 13.0,
                sidebar_glyph_color(colors, selected),
            )?;
            draw_ui_text(
                ctx,
                dwrite,
                label,
                13.0,
                if selected { 500 } else { 400 },
                D2D_RECT_F {
                    left: 46.0,
                    top: y,
                    right: pill_right - 8.0,
                    bottom: y + SIDEBAR_ROW_H,
                },
                if selected {
                    selected_row_fg(colors)
                } else {
                    colors.text_primary
                },
                0,
            )?;
            // 有新版本時「系統」右側的藍點（`FP-24`）
            if idx == MANAGER_TAB_PACKAGES && ui.update.badge {
                let dot = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: pill_right - 12.0,
                        Y: y + SIDEBAR_ROW_H * 0.5,
                    },
                    radiusX: 3.0,
                    radiusY: 3.0,
                };
                let dot_col = if selected {
                    selected_row_fg(colors)
                } else if colors.system_accent {
                    // 圓點旁沒有底色可依靠：系統強調色時用對側邊欄至少 3:1 的元件色（`FP-23`）
                    colors.accent_ui
                } else {
                    colors.accent
                };
                ctx.FillEllipse(&raw const dot, &solid(ctx, dot_col)?);
            }
            ui.hits.push(HitZone {
                id: HitId::NavTab(idx),
                rect: row_rect,
            });
        }

        // 側邊欄視圖切換器（「桌面中」／「小工具庫」），macOS 極簡緊湊分段膠囊
        {
            let bar_y = SIDEBAR_GROUP_BAR_Y + slide_y;
            let bar_rect = D2D_RECT_F {
                left: pill_left,
                top: bar_y,
                right: pill_right,
                bottom: bar_y + SIDEBAR_GROUP_BAR_H,
            };
            let track_bg = if colors.high_contrast {
                colors.window_bg
            } else {
                colors.seg_track
            };
            let track_rr = D2D1_ROUNDED_RECT {
                rect: bar_rect,
                radiusX: 6.0,
                radiusY: 6.0,
            };
            ctx.FillRoundedRectangle(&raw const track_rr, &solid(ctx, track_bg)?);
            if colors.high_contrast {
                stroke_inset_rounded(ctx, bar_rect, 6.0, colors.text_primary, 1.0)?;
            }
            let seg_w = (pill_right - pill_left) * 0.5;
            let active_idx = match ui.sidebar_view {
                gallery::SidebarView::OnDesktop => 0usize,
                gallery::SidebarView::Library => 1usize,
            };
            #[allow(clippy::cast_precision_loss)]
            let desktop_count = ui.widgets.iter().filter(|w| w.enabled).count();
            let labels = [format!("桌面中（{desktop_count}）"), "小工具庫".to_string()];
            let light_ui = colors.window_bg.r > 0.5 && !colors.high_contrast;
            for (s_idx, label) in labels.into_iter().enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let seg_left = pill_left + (s_idx as f32) * seg_w;
                let seg_rect = D2D_RECT_F {
                    left: seg_left,
                    top: bar_y,
                    right: seg_left + seg_w,
                    bottom: bar_y + SIDEBAR_GROUP_BAR_H,
                };
                if s_idx == active_idx {
                    let thumb = D2D_RECT_F {
                        left: seg_rect.left + 2.0,
                        top: seg_rect.top + 2.0,
                        right: seg_rect.right - 2.0,
                        bottom: seg_rect.bottom - 2.0,
                    };
                    let thumb_rr = D2D1_ROUNDED_RECT {
                        rect: thumb,
                        radiusX: 4.5,
                        radiusY: 4.5,
                    };
                    let thumb_col = if colors.high_contrast {
                        colors.accent
                    } else {
                        colors.seg_thumb
                    };
                    ctx.FillRoundedRectangle(&raw const thumb_rr, &solid(ctx, thumb_col)?);
                    if light_ui {
                        stroke_inset_rounded(
                            ctx,
                            thumb,
                            4.5,
                            ColorRgba::new(0.0, 0.0, 0.0, 0.08),
                            0.8,
                        )?;
                    }
                }
                let txt_col = if s_idx == active_idx {
                    if colors.high_contrast {
                        colors.selected_text
                    } else {
                        colors.text_primary
                    }
                } else {
                    colors.text_secondary
                };
                draw_ui_text(
                    ctx,
                    dwrite,
                    &label,
                    11.0,
                    if s_idx == active_idx { 600 } else { 400 },
                    seg_rect,
                    txt_col,
                    1,
                )?;
                ui.hits.push(HitZone {
                    id: HitId::SidebarView(s_idx),
                    rect: seg_rect,
                });
            }
        }

        ctx.PushAxisAlignedClip(
            &D2D_RECT_F {
                left: 0.0,
                top: list_top,
                right: SIDEBAR_WIDTH_DIP,
                bottom: list_bottom,
            },
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );
        // 目前頁面的小工具不在清單中（未在桌面上，或正在看「小工具庫」）：改由下面標出它的類別
        let listed = ui.active_tab >= MANAGER_FIRST_WIDGET_TAB
            && ui
                .sidebar
                .widget_y(ui.active_tab - MANAGER_FIRST_WIDGET_TAB)
                .is_some();
        if listed {
            let w_pill_y = list_top + ui.sidebar_widget_pill_y.current - ui.sidebar_scroll.current;
            if w_pill_y + SIDEBAR_ROW_H >= list_top && w_pill_y <= list_bottom {
                draw_sidebar_selection_pill(
                    ctx,
                    D2D_RECT_F {
                        left: pill_left,
                        top: w_pill_y,
                        right: pill_right,
                        bottom: w_pill_y + SIDEBAR_ROW_H,
                    },
                    colors,
                )?;
            }
        }
        let shelf_rows = gallery_paint::sidebar_category_rows(ui);
        let highlighted = gallery_paint::highlighted_row(ui);
        let sidebar_paint = instances::SidebarPaint {
            ctx,
            gpu,
            stroke: round_stroke.as_ref(),
            colors,
            clip: (list_top, list_bottom),
        };
        let mut rows: Vec<(usize, f32)> = Vec::new();
        for (row, local_y) in &ui.sidebar.rows {
            let y = list_top + *local_y - ui.sidebar_scroll.current;
            if y + SIDEBAR_ROW_H < list_top || y > list_bottom {
                continue;
            }
            match row {
                gallery::SidebarRow::Widget(i) => rows.push((*i, y)),
                gallery::SidebarRow::Category(id) => {
                    let Some(category) = shelf_rows.iter().find(|c| c.id == *id) else {
                        continue;
                    };
                    let rect = D2D_RECT_F {
                        left: pill_left,
                        top: y,
                        right: pill_right,
                        bottom: y + SIDEBAR_ROW_H,
                    };
                    let hit = HitId::ShelfCategory(id.clone());
                    let toggle = HitId::ShelfTree(id.clone());
                    let selected = highlighted.as_ref() == Some(row);
                    let hovered = [&hit, &toggle]
                        .into_iter()
                        .any(|h| ui.hovered.as_ref() == Some(h));
                    let open = gallery_paint::category_has_contents(ui, id)
                        .then(|| ui.shelf.tree_open.contains(id));
                    paint_sidebar_category_row(
                        ctx,
                        dwrite,
                        category,
                        rect,
                        (selected, hovered, open),
                        colors,
                        round_stroke.as_ref(),
                    )?;
                    if id == ia::SHELF_MORE {
                        let count = ui.more_count();
                        paint_sidebar_more_extras(ctx, dwrite, count, rect, selected, colors)?;
                    }
                    ui.hits.push(HitZone { id: hit, rect });
                    if open.is_some() {
                        ui.hits.push(HitZone {
                            id: toggle,
                            rect: D2D_RECT_F {
                                left: rect.right - SIDEBAR_CHEVRON_W,
                                ..rect
                            },
                        });
                    }
                }
                gallery::SidebarRow::Content(id) => {
                    let Some((name, count)) = gallery_paint::tree_content(ui, id) else {
                        continue;
                    };
                    let rect = D2D_RECT_F {
                        left: pill_left,
                        top: y,
                        right: pill_right,
                        bottom: y + SIDEBAR_ROW_H,
                    };
                    let hit = HitId::ShelfContent(id.clone());
                    let selected = highlighted.as_ref() == Some(row);
                    let hovered = ui.hovered.as_ref() == Some(&hit);
                    paint_sidebar_content_row(
                        ctx,
                        dwrite,
                        (&name, count),
                        rect,
                        (selected, hovered),
                        colors,
                    )?;
                    ui.hits.push(HitZone { id: hit, rect });
                }
            }
        }
        for (w_idx, y) in rows {
            if let Some(label) = ui.sidebar_labels.get(&w_idx).cloned() {
                instances::paint_sidebar_row(&sidebar_paint, ui, w_idx, &label, y)?;
            }
        }
        let max_sidebar = compute_max_sidebar_scroll(ui);
        // 清單超出可見範圍：上下緣淡出提示還有更多（捲軸只在捲動時出現，靜止時靠這個提示）
        draw_scroll_hints(
            ctx,
            D2D_RECT_F {
                left: 0.0,
                top: list_top,
                right: SIDEBAR_WIDTH_DIP - 1.0,
                bottom: list_bottom,
            },
            gallery::scroll_hints(ui.sidebar_scroll.current, max_sidebar),
            colors.sidebar_bg,
            colors,
        );
        ctx.PopAxisAlignedClip();
        draw_overlay_scrollbar(
            ctx,
            SIDEBAR_WIDTH_DIP - 4.0,
            list_top + 2.0,
            (list_bottom - list_top - 4.0).max(24.0),
            &ui.sidebar_scroll,
            max_sidebar,
            colors,
        )?;

        // 4. 右側內容（分頁切換時微升淡入；可捲動到視窗底緣）
        let content_x = SIDEBAR_WIDTH_DIP + 24.0;
        let content_right = w - 24.0;
        let content_top = 8.0 + slide_y + ui.content_slide_y.current - ui.content_scroll.current;

        let tab_alpha = ui.content_alpha.current.clamp(0.0, 1.0);
        let pushed_tab_layer = if tab_alpha < 0.999 {
            let layer_params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: D2D_RECT_F {
                    left: SIDEBAR_WIDTH_DIP,
                    top: 0.0,
                    right: w,
                    bottom: h,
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
                top: slide_y,
                right: w,
                bottom: h,
            },
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );

        let page = PageCtx {
            ctx,
            gpu,
            stroke: round_stroke.as_ref(),
            colors,
            x0: content_x,
            x1: content_right,
            top: content_top,
            hovered_row: hovered_toggle_rect(ui),
        };
        ui.list_clip_top = 0.0;
        ui.search_rect = None;
        if let Some(edit) = ui.inline_edit.as_mut() {
            edit.field_rect = None;
        }
        let tab_res = match ui.active_tab {
            MANAGER_TAB_GALLERY => gallery_paint::paint_tab_gallery(&page, ui, slide_y),
            MANAGER_TAB_APPEARANCE => paint_tab_appearance(&page, ui),
            MANAGER_TAB_PACKAGES => paint_tab_packages_and_health(&page, ui),
            tab => paint_tab_widget_detail(&page, ui, tab - MANAGER_FIRST_WIDGET_TAB),
        };
        ctx.PopAxisAlignedClip();
        if pushed_tab_layer {
            ctx.PopLayer();
        }
        let content_end = tab_res?;
        if ui.active_tab != MANAGER_TAB_GALLERY {
            // 右緣留給捲軸
            ui.frame.list = Some(D2D_RECT_F {
                left: SIDEBAR_WIDTH_DIP + 2.0,
                top: slide_y + TITLE_BAR_H,
                right: w - 16.0,
                bottom: h,
            });
            ui.frame.title_bar = true;
        }
        ui.content_extent = content_end - content_top + 8.0 + 22.0;
        let content_bar_top = if ui.list_clip_top > 0.0 {
            ui.list_clip_top + 2.0
        } else {
            // 從標題列下方開始，不與關閉鈕碰撞（P1-1）
            TITLE_BAR_H + slide_y
        };
        draw_overlay_scrollbar(
            ctx,
            w - 4.0,
            content_bar_top,
            h - 8.0 - content_bar_top,
            &ui.content_scroll,
            compute_max_content_scroll(ui),
            colors,
        )?;
        // 浮動底部狀態／復原膠囊（位於捲動裁切之外：無論捲動深度皆即時可見且點擊優先於底層卡片，對應 P0-1）
        if use_floating_toast(ui) {
            paint_floating_undo_toast(
                ctx,
                gpu,
                round_stroke.as_ref(),
                ui,
                colors,
                content_x,
                content_right,
                h,
            )?;
        }

        // 側邊欄列的說明浮在內容之上
        instances::paint_row_tip(&sidebar_paint, ui)?;

        // 4.4 捲動後固定在頂端的標題列：看得到目前是哪一頁，內容從它底下捲過
        paint_title_bar(ctx, dwrite, ui, colors, (w, slide_y))?;

        // 4.5 右上角 Windows 原生感視窗控制鈕（繪於捲動內容與命中區之後，永遠置頂可點且不被捲動卡片遮擋，對應 B12）
        paint_window_caption_controls(ctx, round_stroke.as_ref(), ui, colors, w, slide_y)?;

        // 5. 視窗邊緣的內側細線：與群組卡片同一條低對比髮絲邊框
        let edge_color = colors.card_border;
        let edge_brush = solid(ctx, scale_alpha(edge_color, ui.entrance.current))?;
        let edge_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 0.5,
                top: 0.5 + slide_y,
                right: w - 0.5,
                bottom: h - 0.5,
            },
            radiusX: (corner_r - 0.5).max(0.0),
            radiusY: (corner_r - 0.5).max(0.0),
        };
        ctx.DrawRoundedRectangle(&raw const edge_rr, &edge_brush, 1.0, None);

        // 5.5 拖移小工具時，側邊欄換成取消區
        shelf_drag::paint_cancel_panel(ctx, dwrite, colors, ui)?;
        // 5.5 開啟中的下拉選單（命中區在所有內容之後，永遠在最上層）
        dropdown::paint_menu(ctx, gpu, round_stroke.as_ref(), colors, ui)?;

        // 6. 安裝同意面板：蓋在整個視窗上，期間只接受面板內的按鈕
        if ui.consent.is_some() {
            paint_consent_sheet(ctx, dwrite, colors, ui)?;
        } else if ui.scenes.sheet.is_some() {
            // 匯入版面的工作表（`R-27`）：同樣蓋在整個視窗上
            scene_ui::paint_import_sheet(ctx, dwrite, colors, ui)?;
        } else if ui.accounts.key.is_some() {
            key_sheet::paint(ctx, dwrite, colors, ui)?;
        } else if ui.accounts.sheet_open() {
            accounts::paint_confirm_sheet(ctx, dwrite, colors, ui)?;
        }
        // 7. 按下狀態：滑鼠按住的控制項（游標仍在上面時）蓋一層變暗／變亮，放開才觸發
        if let Some((rect, radius)) = pressed_overlay_rect(ui) {
            paint_pressed_overlay(ctx, colors, ui.theme, rect, radius)?;
        }
        // 8. 無障礙項目與鍵盤焦點（依這一幀的命中區更新），最後畫焦點環
        a11y::refresh(ui);
        focus_ring::paint_focus_ring(ctx, colors, ui)?;
        Ok(())
    }
}

/// 側邊欄的類別列：色點（「全部」為四格、未分類為空心圓）與名稱；選中時為淡底與粗字
/// （上方的「小工具」才是選中的頁面，兩者深淺分開），高對比時為實心強調色。
unsafe fn paint_sidebar_category_row(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    category: &ia::ShelfCategoryRow,
    row: D2D_RECT_F,
    (selected, hovered, open): (bool, bool, Option<bool>),
    colors: &ManagerColors,
    stroke: Option<&ID2D1StrokeStyle>,
) -> Result<(), RenderError> {
    let inverted = selected && colors.high_contrast;
    let fg = if inverted {
        colors.selected_text
    } else {
        colors.text_primary
    };
    let mark = match category.hue {
        Some(hue) if !colors.high_contrast => hsl_to_rgba(f32::from(hue), 0.78, 0.56, 1.0),
        Some(_) => fg,
        None if colors.high_contrast => fg,
        None => colors.text_secondary,
    };
    let (cx, cy) = (28.0, f32::midpoint(row.top, row.bottom));
    // SAFETY: 呼叫端保證位於有效的 `BeginDraw`/`EndDraw` 繪製區間。
    unsafe {
        if selected {
            let rr = D2D1_ROUNDED_RECT {
                rect: row,
                radiusX: SIDEBAR_PILL_RADIUS,
                radiusY: SIDEBAR_PILL_RADIUS,
            };
            let fill = if inverted {
                colors.accent
            } else {
                colors.seg_track
            };
            ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, fill)?);
        } else if hovered {
            paint_sidebar_row_hover(ctx, row, colors)?;
        }
        let brush = solid(ctx, mark)?;
        if category.id == ia::SHELF_CATEGORY_ALL {
            for (dx, dy) in [(-5.0, -5.0), (1.0, -5.0), (-5.0, 1.0), (1.0, 1.0)] {
                let tile = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx + dx,
                        top: cy + dy,
                        right: cx + dx + 4.0,
                        bottom: cy + dy + 4.0,
                    },
                    radiusX: 1.2,
                    radiusY: 1.2,
                };
                ctx.FillRoundedRectangle(&raw const tile, &brush);
            }
        } else if category.id == ia::SHELF_MORE {
            paint_more_mark(ctx, (cx, cy), &brush, stroke);
        } else {
            let dot = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: 4.0,
                radiusY: 4.0,
            };
            if category.hue.is_some() {
                ctx.FillEllipse(&raw const dot, &brush);
            } else {
                ctx.DrawEllipse(&raw const dot, &brush, 1.3, None);
            }
        }
        if let Some(open) = open {
            let color = if inverted { fg } else { colors.text_muted };
            let chevron = solid(ctx, color)?;
            let x = row.right - 13.0;
            // 收合時朝右，展開時朝下
            let points = if open {
                [(-3.5, -1.75), (0.0, 1.75), (3.5, -1.75)]
            } else {
                [(-1.75, -3.5), (1.75, 0.0), (-1.75, 3.5)]
            };
            for pair in points.windows(2) {
                let at = |(dx, dy): (f32, f32)| Vector2 {
                    X: x + dx,
                    Y: cy + dy,
                };
                ctx.DrawLine(at(pair[0]), at(pair[1]), &chevron, 1.3, stroke);
            }
        }
        draw_ui_text(
            ctx,
            dwrite,
            &category.name,
            13.0,
            if selected { 600 } else { 400 },
            D2D_RECT_F {
                left: 46.0,
                right: row.right - SIDEBAR_CHEVRON_W,
                ..row
            },
            fg,
            0,
        )
    }
}

/// 「更多小工具」的圖示：圓圈裡的加號。
unsafe fn paint_more_mark(
    ctx: &ID2D1DeviceContext,
    (cx, cy): (f32, f32),
    brush: &ID2D1SolidColorBrush,
    stroke: Option<&ID2D1StrokeStyle>,
) {
    let ring = D2D1_ELLIPSE {
        point: Vector2 { X: cx, Y: cy },
        radiusX: 5.6,
        radiusY: 5.6,
    };
    let at = |dx: f32, dy: f32| Vector2 {
        X: cx + dx,
        Y: cy + dy,
    };
    // SAFETY: 呼叫端保證位於有效的 `BeginDraw`/`EndDraw` 繪製區間。
    unsafe {
        ctx.DrawEllipse(&raw const ring, brush, 1.2, None);
        for (dx, dy) in [(2.6, 0.0), (0.0, 2.6)] {
            ctx.DrawLine(at(-dx, -dy), at(dx, dy), brush, 1.2, stroke);
        }
    }
}

/// 「更多小工具」那一列上方的分隔線，以及右端的可安裝數量。
unsafe fn paint_sidebar_more_extras(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    count: usize,
    row: D2D_RECT_F,
    selected: bool,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let y = row.top - gallery::MORE_ROW_GAP * 0.5 - 1.0;
    // SAFETY: 呼叫端保證位於有效的 `BeginDraw`/`EndDraw` 繪製區間。
    unsafe {
        let line = D2D_RECT_F {
            left: row.left + 10.0,
            top: y - 0.5,
            right: row.right - 10.0,
            bottom: y + 0.5,
        };
        ctx.FillRectangle(&raw const line, &solid(ctx, colors.hairline)?);
        if count == 0 {
            return Ok(());
        }
        let color = if selected && colors.high_contrast {
            colors.selected_text
        } else {
            colors.text_secondary
        };
        let number = D2D_RECT_F {
            left: row.right - 34.0,
            right: row.right - 9.0,
            ..row
        };
        draw_ui_text(ctx, dwrite, &count.to_string(), 11.5, 400, number, color, 2)
    }
}

/// 側邊欄類別列右端箭頭的點擊寬度。
const SIDEBAR_CHEVRON_W: f32 = 26.0;

/// 側邊欄「小工具庫」展開的類別底下的一種內容：名稱與樣式數，向右縮排。
unsafe fn paint_sidebar_content_row(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    (name, count): (&str, usize),
    row: D2D_RECT_F,
    (selected, hovered): (bool, bool),
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let inverted = selected && colors.high_contrast;
    let (fg, muted) = if inverted {
        (colors.selected_text, colors.selected_text)
    } else {
        (colors.text_primary, colors.text_secondary)
    };
    // SAFETY: 呼叫端保證位於有效的 `BeginDraw`/`EndDraw` 繪製區間。
    unsafe {
        if selected {
            let rr = D2D1_ROUNDED_RECT {
                rect: row,
                radiusX: SIDEBAR_PILL_RADIUS,
                radiusY: SIDEBAR_PILL_RADIUS,
            };
            let fill = if inverted {
                colors.accent
            } else {
                colors.seg_track
            };
            ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, fill)?);
        } else if hovered {
            paint_sidebar_row_hover(ctx, row, colors)?;
        }
        let weight = if selected { 600 } else { 400 };
        let text = D2D_RECT_F {
            left: 58.0,
            right: row.right - 34.0,
            ..row
        };
        draw_ui_text(ctx, dwrite, name, 12.5, weight, text, fg, 0)?;
        let number = D2D_RECT_F {
            left: row.right - 34.0,
            right: row.right - 9.0,
            ..row
        };
        draw_ui_text(ctx, dwrite, &count.to_string(), 11.5, 400, number, muted, 2)
    }
}

/// 側邊欄頂部的極簡品牌標記（四格圓角小工具圖徽＋低彩度「DeskKit」字標，垂直中心固定於 `20.0 + slide_y`）。
unsafe fn paint_sidebar_brand_header(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    colors: &ManagerColors,
    slide_y: f32,
    window_active: bool,
) -> Result<(), RenderError> {
    let cy = 20.0 + slide_y;
    let icon_x = 18.0;
    let icon_y = cy - 6.0;
    let tile = 5.0;
    let gap = 2.0;
    let alpha_scale = if window_active || colors.high_contrast {
        1.0
    } else {
        0.55
    };
    let primary_tile = if colors.high_contrast {
        colors.text_primary
    } else {
        scale_alpha(colors.accent, 0.90 * alpha_scale)
    };
    let muted_tile = if colors.high_contrast {
        colors.text_primary
    } else {
        scale_alpha(colors.text_secondary, 0.55 * alpha_scale)
    };
    // SAFETY: 呼叫端保證位於有效的 `BeginDraw`/`EndDraw` 繪製區間。
    unsafe {
        let primary_brush = solid(ctx, primary_tile)?;
        let muted_brush = solid(ctx, muted_tile)?;
        for (idx, (dx, dy)) in [
            (0.0, 0.0),
            (tile + gap, 0.0),
            (0.0, tile + gap),
            (tile + gap, tile + gap),
        ]
        .into_iter()
        .enumerate()
        {
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: icon_x + dx,
                    top: icon_y + dy,
                    right: icon_x + dx + tile,
                    bottom: icon_y + dy + tile,
                },
                radiusX: 1.4,
                radiusY: 1.4,
            };
            ctx.FillRoundedRectangle(
                &raw const rr,
                if idx == 0 {
                    &primary_brush
                } else {
                    &muted_brush
                },
            );
        }
        let label_col = if colors.high_contrast {
            colors.text_primary
        } else {
            scale_alpha(colors.text_secondary, alpha_scale)
        };
        draw_ui_text(
            ctx,
            dwrite,
            "DeskKit",
            13.0,
            600,
            D2D_RECT_F {
                left: icon_x + 18.0,
                top: cy - 9.0,
                right: SIDEBAR_WIDTH_DIP - 12.0,
                bottom: cy + 9.0,
            },
            label_col,
            0,
        )?;
    }
    Ok(())
}

/// 繪製單顆右上角視窗控制鈕的細線幾何符號（最小化 `−`、最大化 `□`／還原 `❐`、關閉 `×`）。
unsafe fn paint_window_caption_glyph(
    ctx: &ID2D1DeviceContext,
    stroke: Option<&ID2D1StrokeStyle>,
    hit_id: &HitId,
    visual: D2D_RECT_F,
    glyph_col: ColorRgba,
    maximized: bool,
) -> Result<(), RenderError> {
    let cx = f32::midpoint(visual.left, visual.right);
    let cy = f32::midpoint(visual.top, visual.bottom);
    // SAFETY: 呼叫端保證位於有效的 `BeginDraw`/`EndDraw` 繪製區間。
    unsafe {
        let glyph = solid(ctx, glyph_col)?;
        match hit_id {
            HitId::MinimizeButton => {
                ctx.DrawLine(
                    Vector2 {
                        X: cx - 5.0,
                        Y: cy + 0.5,
                    },
                    Vector2 {
                        X: cx + 5.0,
                        Y: cy + 0.5,
                    },
                    &glyph,
                    1.2,
                    stroke,
                );
            }
            HitId::MaximizeButton if maximized => {
                // ❐ 還原：雙層錯位圓角方框
                let front = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - 4.8,
                        top: cy - 2.6,
                        right: cx + 2.6,
                        bottom: cy + 4.8,
                    },
                    radiusX: 1.4,
                    radiusY: 1.4,
                };
                ctx.DrawRoundedRectangle(&raw const front, &glyph, 1.15, stroke);
                ctx.DrawLine(
                    Vector2 {
                        X: cx - 2.4,
                        Y: cy - 4.8,
                    },
                    Vector2 {
                        X: cx + 4.6,
                        Y: cy - 4.8,
                    },
                    &glyph,
                    1.15,
                    stroke,
                );
                ctx.DrawLine(
                    Vector2 {
                        X: cx + 4.8,
                        Y: cy - 4.6,
                    },
                    Vector2 {
                        X: cx + 4.8,
                        Y: cy + 2.4,
                    },
                    &glyph,
                    1.15,
                    stroke,
                );
            }
            HitId::MaximizeButton => {
                // □ 最大化：精緻圓角方框
                let box_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx - 4.6,
                        top: cy - 4.6,
                        right: cx + 4.6,
                        bottom: cy + 4.6,
                    },
                    radiusX: 1.6,
                    radiusY: 1.6,
                };
                ctx.DrawRoundedRectangle(&raw const box_rr, &glyph, 1.15, stroke);
            }
            HitId::CloseButton => {
                for dir in [1.0_f32, -1.0] {
                    ctx.DrawLine(
                        Vector2 {
                            X: cx - 4.4,
                            Y: cy - 4.4 * dir,
                        },
                        Vector2 {
                            X: cx + 4.4,
                            Y: cy + 4.4 * dir,
                        },
                        &glyph,
                        1.2,
                        stroke,
                    );
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// 單顆右上角視窗控制鈕的視覺狀態（供 [`caption_button_colors`] 計算底色與前景色）。
#[derive(Debug, Clone, Copy)]
#[allow(clippy::struct_excessive_bools)]
struct CaptionButtonVisualState {
    window_active: bool,
    hovered: bool,
    pressed: bool,
    is_close: bool,
}

/// 計算單顆右上角視窗控制鈕的底色（`None` 表示透明）與圖示前景色（兼顧深／淺／高對比、失焦與按下態）。
#[must_use]
fn caption_button_colors(
    colors: &ManagerColors,
    theme: ThemeMode,
    state: CaptionButtonVisualState,
) -> (Option<ColorRgba>, ColorRgba) {
    if colors.high_contrast {
        return if state.hovered || state.pressed {
            (Some(colors.accent), colors.selected_text)
        } else {
            (Some(colors.window_bg), colors.text_primary)
        };
    }
    let light = matches!(theme, ThemeMode::Light);
    let bg = if state.pressed {
        Some(if state.is_close {
            ColorRgba::new(0.769, 0.169, 0.110, 0.96)
        } else if light {
            ColorRgba::new(0.0, 0.0, 0.0, 0.115)
        } else {
            ColorRgba::new(1.0, 1.0, 1.0, 0.16)
        })
    } else if state.hovered {
        Some(if state.is_close {
            ColorRgba::new(0.898, 0.224, 0.208, 0.92)
        } else if light {
            ColorRgba::new(0.0, 0.0, 0.0, 0.065)
        } else {
            ColorRgba::new(1.0, 1.0, 1.0, 0.10)
        })
    } else {
        None
    };
    let fg = if (state.hovered || state.pressed) && state.is_close {
        ColorRgba::new(1.0, 1.0, 1.0, 0.98)
    } else if state.hovered || state.pressed {
        colors.text_primary
    } else if state.window_active {
        scale_alpha(colors.text_primary, 0.78)
    } else {
        scale_alpha(colors.text_muted, 0.72)
    };
    (bg, fg)
}

/// 標題列的高度（DIP）：視窗三鍵（6 + 28）加上下緣留白。
const TITLE_BAR_H: f32 = 40.0;

/// 目前頁面的標題。
fn page_title(ui: &ManagerUiState) -> String {
    match ui.active_tab.checked_sub(MANAGER_FIRST_WIDGET_TAB) {
        Some(i) => ui.widgets.get(i).map(instances::row_name),
        None => SYS_NAV_LABELS.get(ui.active_tab).map(ToString::to_string),
    }
    .unwrap_or_default()
}

/// 內容捲動後固定在頂端的標題列：不透明底、頁面標題與下緣細線，內容不會從標題與視窗三鍵之間透出。
/// 標題的位置與字級和頁首相同，開始捲動時看起來就是頁首停在原處。小工具庫有自己固定的頁首。
///
/// # Safety
/// 呼叫端必須確保 `ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
unsafe fn paint_title_bar(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    ui: &mut ManagerUiState,
    colors: &ManagerColors,
    (window_w, slide_y): (f32, f32),
) -> Result<(), RenderError> {
    if ui.active_tab == MANAGER_TAB_GALLERY || ui.content_scroll.current <= 0.5 {
        return Ok(());
    }
    let bar = D2D_RECT_F {
        left: SIDEBAR_WIDTH_DIP + 1.0,
        top: slide_y,
        right: window_w,
        bottom: slide_y + TITLE_BAR_H,
    };
    // 讓 `hit_at()` 攔截標題列上的點擊，不會按到捲到底下的控制項（P1-1）
    ui.title_bar_rect = Some(bar);
    let radius = if ui.window_maximized {
        0.0
    } else {
        MANAGER_RADIUS_DIP
    };
    // 只有右上角是視窗的圓角：圓角矩形的其他三個角落在裁切範圍之外
    let plate = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: bar.left - MANAGER_RADIUS_DIP * 2.0,
            bottom: bar.bottom + MANAGER_RADIUS_DIP * 2.0,
            ..bar
        },
        radiusX: radius,
        radiusY: radius,
    };
    let left = SIDEBAR_WIDTH_DIP + 24.0 + CARD_PAD;
    let title = page_title(ui);
    // SAFETY: 呼叫端保證位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間；裁切成對推入與彈出。
    unsafe {
        ctx.PushAxisAlignedClip(&raw const bar, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        let painted = solid(ctx, colors.window_bg).map(|brush| {
            ctx.FillRoundedRectangle(&raw const plate, &brush);
        });
        ctx.PopAxisAlignedClip();
        painted?;
        let line = if colors.high_contrast {
            colors.text_primary
        } else {
            colors.hairline
        };
        ctx.FillRectangle(
            &D2D_RECT_F {
                top: bar.bottom - 1.0,
                ..bar
            },
            &solid(ctx, line)?,
        );
        draw_ui_text(
            ctx,
            dwrite,
            &title,
            16.0,
            600,
            D2D_RECT_F {
                left,
                top: slide_y + 8.0,
                right: window_w - CAPTION_CONTROLS_RESERVE_DIP,
                bottom: slide_y + 32.0,
            },
            colors.text_primary,
            0,
        )
    }
}

/// 右上角 Windows 習慣之「最小化／最大化還原／關閉」三鍵（柔和圓角微互動玻璃質感，對應 B12）。
/// 刻意採 `HTCLIENT`（不回傳 `HTMAXBUTTON`）以維持一致的自繪懸停／按下／高對比／UIA 行為，避免 Windows 傳統 NC 按鈕殘影。
unsafe fn paint_window_caption_controls(
    ctx: &ID2D1DeviceContext,
    stroke: Option<&ID2D1StrokeStyle>,
    ui: &mut ManagerUiState,
    colors: &ManagerColors,
    window_width_dip: f32,
    slide_y: f32,
) -> Result<(), RenderError> {
    let layout = layout_window_caption_controls(window_width_dip, slide_y, ui.window_maximized);
    let buttons = [
        (
            HitId::MinimizeButton,
            layout.minimize_visual,
            layout.minimize_hit,
        ),
        (
            HitId::MaximizeButton,
            layout.maximize_visual,
            layout.maximize_hit,
        ),
        (HitId::CloseButton, layout.close_visual, layout.close_hit),
    ];

    // SAFETY: 呼叫端保證位於有效的 `BeginDraw`/`EndDraw` 繪製區間。
    unsafe {
        for (hit_id, visual, hit_rect) in buttons {
            let hovered = ui.hovered.as_ref() == Some(&hit_id);
            let pressed = ui.press.shown() == Some(&hit_id);
            let is_close = matches!(hit_id, HitId::CloseButton);
            let (bg, fg) = caption_button_colors(
                colors,
                ui.theme,
                CaptionButtonVisualState {
                    window_active: ui.window_active,
                    hovered,
                    pressed,
                    is_close,
                },
            );
            if let Some(fill_col) = bg {
                let rr = D2D1_ROUNDED_RECT {
                    rect: visual,
                    radiusX: CAPTION_BTN_RADIUS,
                    radiusY: CAPTION_BTN_RADIUS,
                };
                let fill = solid(ctx, fill_col)?;
                ctx.FillRoundedRectangle(&raw const rr, &fill);
            }
            if colors.high_contrast {
                let (border_col, border_w) = if pressed {
                    (colors.accent, 2.0)
                } else {
                    (colors.text_primary, 1.0)
                };
                stroke_inset_rounded(ctx, visual, CAPTION_BTN_RADIUS, border_col, border_w)?;
            }
            paint_window_caption_glyph(ctx, stroke, &hit_id, visual, fg, ui.window_maximized)?;
            ui.hits.push(HitZone {
                id: hit_id,
                rect: hit_rect,
            });
        }
    }
    Ok(())
}

/// 目前作用中的可復原操作識別碼（供頁首與底部浮動復原膠囊共用）。
fn active_undo_hit(ui: &ManagerUiState) -> Option<HitId> {
    if ui.undo.is_some() {
        Some(HitId::UndoRemoval)
    } else if ui.undo_category.is_some() {
        Some(HitId::UndoCategoryDelete)
    } else if ui.undo_font.is_some() {
        Some(HitId::UndoFontRemove)
    } else if ui.undo_layout.is_some() {
        Some(HitId::UndoResetLayout)
    } else if ui.undo_list.is_some() {
        Some(HitId::UndoListItem)
    } else if ui.scenes.undo.is_some() {
        Some(HitId::SceneUndo)
    } else {
        None
    }
}

/// 是否由底部浮動膠囊呈現狀態與「復原」按鈕（任何復原視窗作用中，或已捲離頁首且有操作結果提示時啟用，對應 P0-1）。
fn use_floating_toast(ui: &ManagerUiState) -> bool {
    if ui.consent.is_some() {
        return false;
    }
    active_undo_hit(ui).is_some()
        || (ui.active_tab != MANAGER_TAB_GALLERY
            && ui.content_scroll.current > 28.0
            && ui.status_banner.is_some())
}

/// 繪製 Apple 風格底部浮動狀態／復原膠囊（置中於內容區底端，無論捲動多深皆立即可見且不與頁首重複）。
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
unsafe fn paint_floating_undo_toast(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    stroke: Option<&ID2D1StrokeStyle>,
    ui: &mut ManagerUiState,
    colors: &ManagerColors,
    content_x: f32,
    content_right: f32,
    window_h: f32,
) -> Result<(), RenderError> {
    let undo_hit = active_undo_hit(ui);
    let message = ui.status_banner.clone().unwrap_or_default();
    if undo_hit.is_none() && message.is_empty() {
        return Ok(());
    }
    let dwrite = &gpu.dwrite_factory;
    let pad_x = 16.0;
    let btn_w = if undo_hit.is_some() { 54.0 } else { 0.0 };
    let btn_gap = if undo_hit.is_some() { 12.0 } else { 0.0 };
    let msg_w = measure_ui_text(dwrite, &message, 12.0, 500);
    let max_w = (content_right - content_x - 24.0).max(220.0);
    let pill_w = (pad_x * 2.0 + msg_w + btn_gap + btn_w).clamp(180.0, max_w);
    let pill_h = 38.0;
    let center_x = f32::midpoint(content_x, content_right);
    let rect = D2D_RECT_F {
        left: center_x - pill_w * 0.5,
        top: window_h - 16.0 - pill_h,
        right: center_x + pill_w * 0.5,
        bottom: window_h - 16.0,
    };
    ui.floating_toast_rect = Some(rect);
    let radius = pill_h * 0.5;
    let dark_ui = !matches!(ui.theme, ThemeMode::Light);
    // 集中 token：面板底色（不透明）、髮絲外框；高維持實心底色加實線框
    let (bg_col, border_col, border_w) = if colors.high_contrast {
        (colors.window_bg, colors.text_primary, 2.0)
    } else {
        (colors.sheet_bg, colors.hairline, 1.0)
    };
    // SAFETY: 呼叫端確保位於有效 Direct2D `BeginDraw`/`EndDraw` 區間。
    unsafe {
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: radius,
            radiusY: radius,
        };
        if !colors.high_contrast {
            // D2D 高斯模糊軟陰影取代未模糊黑矩形
            let max_alpha = if dark_ui { 0.30 } else { 0.14 };
            if !draw_gaussian_shadow(ctx, &rr, 8.0, max_alpha, 4.0) {
                for (spread, alpha) in smooth_shadow_layers(12.0, max_alpha, 12) {
                    let sh_rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: rect.left - spread,
                            top: rect.top - spread + 4.0,
                            right: rect.right + spread,
                            bottom: rect.bottom + spread + 4.0,
                        },
                        radiusX: radius + spread,
                        radiusY: radius + spread,
                    };
                    ctx.FillRoundedRectangle(
                        &raw const sh_rr,
                        &solid(ctx, ColorRgba::new(0.0, 0.0, 0.0, alpha))?,
                    );
                }
            }
        }
        ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, bg_col)?);
        stroke_inset_rounded(ctx, rect, radius, border_col, border_w)?;
        let mut text_right = rect.right - pad_x;
        if let Some(hit_id) = undo_hit {
            let page = PageCtx {
                ctx,
                gpu,
                stroke,
                colors,
                x0: rect.left,
                x1: rect.right,
                top: rect.top,
                hovered_row: hovered_toggle_rect(ui),
            };
            let btn_rect = page.button_right(
                rect.right - 10.0,
                rect.top + (pill_h - CONTROL_H) * 0.5,
                CONTROL_H,
                "復原",
                ButtonKind::Primary,
                ui.hovered.as_ref() == Some(&hit_id),
            )?;
            ui.hits.push(HitZone {
                id: hit_id,
                rect: btn_rect,
            });
            text_right = btn_rect.left - btn_gap;
        }
        draw_ui_text(
            ctx,
            dwrite,
            &message,
            12.0,
            500,
            D2D_RECT_F {
                left: rect.left + pad_x,
                top: rect.top,
                right: text_right.max(rect.left + pad_x + 40.0),
                bottom: rect.bottom,
            },
            colors.text_primary,
            0,
        )?;
    }
    ui.info_zones.push(a11y::InfoZone {
        key: "status".to_string(),
        name: message,
        help: String::new(),
        rect: crate::focus::FocusRect::new(rect.left, rect.top, rect.right, rect.bottom),
        live: true,
    });
    Ok(())
}

/// 按下狀態 overlays 的圓角：必須與控制項的真實形狀一致（膠囊／膠囊型 pill／分段控制／圓點），
/// 而非一律 8 DIP——先前把搜尋欄、数字進位器等小控制項的按下態拉伸成圓角矩形（P1-2）。
fn press_overlay_radius(id: &HitId, rect: D2D_RECT_F) -> f32 {
    let h = rect.bottom - rect.top;
    match id {
        // 搜尋欄：與自繪外框同半徑
        HitId::GallerySearch => gallery_paint::SEARCH_RADIUS,
        // 分類／字型 pill：與自繪 pill 同半徑
        HitId::GalleryAddCategory
        | HitId::GlobalFont(_)
        | HitId::WidgetFont(_, _)
        | HitId::OpenRecommendedFont(_) => gallery_paint::CAT_PILL_RADIUS,
        // 圓形色樣：直徑即圓
        HitId::ToneSwatch(_, _) => (rect.right - rect.left).min(h) * 0.5,
        // 分段控制：膠囊（高度即直徑）
        HitId::ConfigChoice(..) if h > CONTROL_H * 2.0 => tiles::RADIUS,
        HitId::WidgetSizeSeg(..)
        | HitId::WidgetSizeLevel(..)
        | HitId::WidgetToneMode(_, _)
        | HitId::WidgetFontMode(_, _)
        | HitId::ConfigChoice(_, _, _) => CONTROL_H * 0.5,
        // 数字進位器的小方钮
        HitId::ConfigNumberDec(_, _)
        | HitId::ConfigNumberInc(_, _)
        | HitId::SidebarDuplicate(_)
        | HitId::SidebarRemove(_) => 5.0,
        HitId::ConfigDropdown(..)
        | HitId::Account(_, accounts::AccountHit::More(_) | accounts::AccountHit::Add)
        | HitId::Home(
            _,
            home_ui::HomeHit::Device(_) | home_ui::HomeHit::Scene(_) | home_ui::HomeHit::Add,
        ) => dropdown::BUTTON_RADIUS,
        HitId::Account(_, accounts::AccountHit::FeedField)
        | HitId::Home(_, home_ui::HomeHit::Field(_))
        | HitId::List(_, _, list_field::ListHit::Input(_)) => 7.0,
        HitId::List(_, _, list_field::ListHit::More(_) | list_field::ListHit::Move(_))
            if rect.right - rect.left < 34.0 =>
        {
            dropdown::BUTTON_RADIUS
        }
        // 展示架的卡片：與桌面卡片同比例縮小的圓角
        HitId::ShelfCard(..) => deskkit_common::CARD_CORNER_RADIUS_DIP * gallery::THUMB_SCALE,
        // 側邊欄分組模式切換與標題列「ⓘ」：小型膠囊／圓角方鈕
        HitId::SidebarView(_)
        | HitId::ShelfSize(_)
        | HitId::ShelfSizeLevel(_)
        | HitId::WidgetInfoToggle(_) => 6.0,
        HitId::ShelfCategory(_) | HitId::ShelfContent(_) | HitId::ShelfTree(_) => {
            SIDEBAR_PILL_RADIUS
        }
        // 列級開關與導覽頁签：列是寬矩形，按下態是圍繞控制項的小圓角矩形
        HitId::ShelfFold(..)
        | HitId::ConfigBool(_, _)
        | HitId::ToggleAutostart
        | HitId::ToggleAutoUpdate
        | HitId::ToggleCommunityCheck
        | HitId::ToggleLocked
        | HitId::ToneShadow(_)
        | HitId::ToggleHidden
        | HitId::ToggleSonomaFade
        | HitId::StackAutoRotate(_)
        | HitId::NotifyGlobal
        | HitId::NotifyWidget(_)
        | HitId::ToggleFontLinks
        | HitId::WidgetAdvancedToggle(_)
        | HitId::WidgetAppearanceToggle(_)
        | HitId::NavTab(_) => 8.0,
        // 一整塊區域不是膠囊：套用膠囊圓角會畫成半圓
        _ if h > CONTROL_H * 2.0 => 8.0,
        // 其餘（重设 pill 等）：膠囊
        _ => h * 0.5,
    }
}

/// 目前要顯示按下狀態的控制項範圍與圓角（最後一次繪製產生的命中區域）。
fn pressed_overlay_rect(ui: &ManagerUiState) -> Option<(D2D_RECT_F, f32)> {
    let pressed = ui.press.shown()?;
    // 右上角視窗控制鈕已於 `paint_window_caption_controls` 直接以視覺矩形繪製專屬按下態（避免最大化 Fitts's Law 延伸區爆框，P1-2）
    if matches!(
        pressed,
        HitId::MinimizeButton
            | HitId::MaximizeButton
            | HitId::CloseButton
            // 選單項目以反白表示，不另外疊按下狀態
            | HitId::MenuItem(_)
            | HitId::MenuPanel
            // 面板外面的「點一下就關閉」不是按鈕：看不見的範圍不能顯示按下狀態
            | HitId::MenuBackdrop
            | HitId::WidgetInfoDismiss
    ) {
        return None;
    }
    ui.hits
        .iter()
        .rev()
        .find(|z| &z.id == pressed)
        .map(|z| (z.rect, press_overlay_radius(&z.id, z.rect)))
}

/// 在按下的控制項上蓋一層：淺色主題變暗、深色主題變亮；高對比改畫系統強調色的外框。
unsafe fn paint_pressed_overlay(
    ctx: &ID2D1DeviceContext,
    colors: &ManagerColors,
    theme: ThemeMode,
    rect: D2D_RECT_F,
    radius: f32,
) -> Result<(), RenderError> {
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: 呼叫端保證位於有效的 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        if colors.high_contrast {
            let brush = solid(ctx, colors.accent)?;
            ctx.DrawRoundedRectangle(&raw const rr, &brush, 2.0, None);
        } else {
            let shade = if matches!(theme, ThemeMode::Light) {
                ColorRgba::new(0.0, 0.0, 0.0, 0.10)
            } else {
                ColorRgba::new(1.0, 1.0, 1.0, 0.12)
            };
            let brush = solid(ctx, shade)?;
            ctx.FillRoundedRectangle(&raw const rr, &brush);
        }
    }
    Ok(())
}

/// 內容分頁繪製時共用的環境。
struct PageCtx<'a> {
    ctx: &'a ID2D1DeviceContext,
    gpu: &'a SharedGpuDevice,
    stroke: Option<&'a ID2D1StrokeStyle>,
    colors: &'a ManagerColors,
    /// 內容左緣
    x0: f32,
    /// 內容右緣
    x1: f32,
    /// 內容頂端（已扣除捲動位移）
    top: f32,
    /// 目前游標悬浮的列級開關命中區（列悬浮狀態用，M02-③）
    hovered_row: Option<D2D_RECT_F>,
}

/// 游標悬浮的列級開關對應的命中區矩形（只有開關類型的悬浮才回傳；列悬浮狀態用）。
fn hovered_toggle_rect(ui: &ManagerUiState) -> Option<D2D_RECT_F> {
    let id = ui.hovered.as_ref()?;
    if !matches!(
        id,
        HitId::ConfigBool(_, _)
            | HitId::ToggleLocked
            | HitId::ToneShadow(_)
            | HitId::ToggleHidden
            | HitId::ToggleSonomaFade
            | HitId::ToggleAutostart
            | HitId::ToggleAutoUpdate
            | HitId::ToggleCommunityCheck
            | HitId::StackAutoRotate(_)
            | HitId::NotifyGlobal
            | HitId::NotifyWidget(_)
            | HitId::ToggleFontLinks
    ) {
        return None;
    }
    ui.hits.iter().rev().find(|z| &z.id == id).map(|z| z.rect)
}

impl PageCtx<'_> {
    fn dwrite(&self) -> &IDWriteFactory {
        &self.gpu.dwrite_factory
    }

    /// 頁面標題（左）與一次性的操作結果訊息（右）；當浮動底部膠囊接管復原／捲動後提示時標題列保持潔淨。
    ///
    /// `trailing` 是標題列右端留給其他按鈕（例如小工具設定頁的「ⓘ」）的寬度，訊息不會畫到那裡。
    unsafe fn header(
        &self,
        title: &str,
        trailing: f32,
        ui: &mut ManagerUiState,
    ) -> Result<f32, RenderError> {
        let delegated_to_toast = use_floating_toast(ui);
        let controls_left = ui.window_width_dip - CAPTION_CONTROLS_RESERVE_DIP;
        let header_right = (self.x1 - CARD_PAD).min(controls_left);
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            let mut status_right = header_right;
            if !delegated_to_toast {
                if let Some(hit_id) = active_undo_hit(ui) {
                    let rect = self.button_right(
                        header_right,
                        self.top,
                        24.0,
                        "復原",
                        ButtonKind::Normal,
                        ui.hovered.as_ref() == Some(&hit_id),
                    )?;
                    ui.hits.push(HitZone { id: hit_id, rect });
                    status_right = rect.left - 10.0;
                }
            }
            status_right -= trailing;
            let status = (!delegated_to_toast)
                .then(|| ui.status_banner.clone())
                .flatten();
            let title_w = measure_ui_text(self.dwrite(), title, 16.0, 600);
            draw_ui_text(
                self.ctx,
                self.dwrite(),
                title,
                16.0,
                600,
                D2D_RECT_F {
                    left: self.x0 + CARD_PAD,
                    top: self.top,
                    right: status_right.max(self.x0 + CARD_PAD + 80.0),
                    bottom: self.top + 24.0,
                },
                self.colors.text_primary,
                0,
            )?;
            if let Some(status) = status {
                let rect = D2D_RECT_F {
                    left: self.x0 + CARD_PAD + title_w + 24.0,
                    top: self.top,
                    right: status_right,
                    bottom: self.top + 24.0,
                };
                draw_ui_text(
                    self.ctx,
                    self.dwrite(),
                    &status,
                    12.0,
                    400,
                    rect,
                    self.colors.text_secondary,
                    2,
                )?;
                // 操作結果訊息：螢幕閱讀器在出現或改變時主動朗讀（LiveRegion）
                ui.info_zones.push(a11y::InfoZone {
                    key: "status".to_string(),
                    name: status,
                    help: String::new(),
                    rect: crate::focus::FocusRect::new(
                        rect.left,
                        rect.top,
                        rect.right,
                        rect.bottom,
                    ),
                    live: true,
                });
            }
        }
        Ok(self.top + 46.0)
    }

    /// 卡片外的群組標題；回傳卡片頂端。
    unsafe fn group_header(&self, text: &str, y: f32) -> Result<f32, RenderError> {
        PREVIEW_GROUP_TOPS.with(|tops| {
            if let Some(tops) = tops.borrow_mut().as_mut() {
                tops.push((text.to_string(), y));
            }
        });
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            draw_ui_text(
                self.ctx,
                self.dwrite(),
                text,
                13.0,
                500,
                D2D_RECT_F {
                    left: self.x0 + CARD_PAD,
                    top: y,
                    right: self.x1 - CARD_PAD,
                    bottom: y + 20.0,
                },
                self.colors.text_primary,
                0,
            )?;
        }
        Ok(y + 27.0)
    }

    /// 可收合群組的標題（漸進式揭露）：整個標題列可點擊展開／收合，標題右側以小型箭頭
    /// 表示狀態（收合＝朝右、展開＝朝下）。回傳標題下方的 y；收合時呼叫端應只畫標題就返回，
    /// 不再畫群組內容。預覽捲動錨點（`PREVIEW_GROUP_TOPS`）與一般群組標題相同。
    unsafe fn collapsible_header(
        &self,
        text: &str,
        group: CollapsibleGroup,
        y: f32,
        ui: &mut ManagerUiState,
    ) -> Result<f32, RenderError> {
        PREVIEW_GROUP_TOPS.with(|tops| {
            if let Some(tops) = tops.borrow_mut().as_mut() {
                tops.push((text.to_string(), y));
            }
        });
        let hovered = ui.hovered == Some(HitId::ToggleGroup(group));
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            let title_w = measure_ui_text(self.dwrite(), text, 13.0, 500);
            draw_ui_text(
                self.ctx,
                self.dwrite(),
                text,
                13.0,
                500,
                D2D_RECT_F {
                    left: self.x0 + CARD_PAD,
                    top: y,
                    right: self.x1 - CARD_PAD,
                    bottom: y + 20.0,
                },
                self.colors.text_primary,
                0,
            )?;
            // 小型箭頭：懸停時改用強調色給出提示反饋（DESIGN_SYSTEM §11）
            let arrow_col = if hovered {
                self.colors.accent
            } else {
                self.colors.text_secondary
            };
            let arrow = solid(self.ctx, arrow_col)?;
            let cx = self.x0 + CARD_PAD + title_w + 14.0;
            let cy = y + 10.0;
            if ui.collapsed.collapsed(group) {
                self.ctx.DrawLine(
                    Vector2 {
                        X: cx - 1.5,
                        Y: cy - 3.0,
                    },
                    Vector2 { X: cx + 1.5, Y: cy },
                    &arrow,
                    1.2,
                    None,
                );
                self.ctx.DrawLine(
                    Vector2 { X: cx + 1.5, Y: cy },
                    Vector2 {
                        X: cx - 1.5,
                        Y: cy + 3.0,
                    },
                    &arrow,
                    1.2,
                    None,
                );
            } else {
                self.ctx.DrawLine(
                    Vector2 {
                        X: cx - 3.0,
                        Y: cy - 1.5,
                    },
                    Vector2 { X: cx, Y: cy + 1.5 },
                    &arrow,
                    1.2,
                    None,
                );
                self.ctx.DrawLine(
                    Vector2 { X: cx, Y: cy + 1.5 },
                    Vector2 {
                        X: cx + 3.0,
                        Y: cy - 1.5,
                    },
                    &arrow,
                    1.2,
                    None,
                );
            }
        }
        ui.hits.push(HitZone {
            id: HitId::ToggleGroup(group),
            rect: D2D_RECT_F {
                left: self.x0,
                top: y - 4.0,
                right: self.x1,
                bottom: y + 24.0,
            },
        });
        Ok(y + 27.0)
    }

    unsafe fn card(&self, top: f32, height: f32) -> Result<(), RenderError> {
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            draw_group_card(
                self.ctx,
                D2D_RECT_F {
                    left: self.x0,
                    top,
                    right: self.x1,
                    bottom: top + height,
                },
                self.colors,
            )
        }
    }

    /// 列與列之間的分隔線（左側內縮到文字起點）。
    unsafe fn divider(&self, y: f32) -> Result<(), RenderError> {
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            let hb = solid(self.ctx, self.colors.hairline)?;
            self.ctx.DrawLine(
                Vector2 {
                    X: self.x0 + CARD_PAD,
                    Y: y - 0.5,
                },
                Vector2 {
                    X: self.x1 - CARD_PAD,
                    Y: y - 0.5,
                },
                &hb,
                1.0,
                None,
            );
        }
        Ok(())
    }

    /// 列的標題與（選配的）說明文字；`right` 為文字可用的右界。
    unsafe fn row_label(
        &self,
        y: f32,
        h: f32,
        right: f32,
        title: &str,
        caption: &str,
        caption_color: ColorRgba,
    ) -> Result<(), RenderError> {
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            self.row_label_from(
                self.x0 + CARD_PAD,
                (y, h, right),
                title,
                caption,
                caption_color,
            )
        }
    }

    /// 同 [`Self::row_label`]，文字從 `left` 開始（左側有圖示時）。
    unsafe fn row_label_from(
        &self,
        left: f32,
        (y, h, right): (f32, f32, f32),
        title: &str,
        caption: &str,
        caption_color: ColorRgba,
    ) -> Result<(), RenderError> {
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            if caption.is_empty() {
                return draw_ui_text(
                    self.ctx,
                    self.dwrite(),
                    title,
                    13.0,
                    500,
                    D2D_RECT_F {
                        left,
                        top: y,
                        right,
                        bottom: y + h,
                    },
                    self.colors.text_primary,
                    0,
                );
            }
            let mid = y + h * 0.5;
            draw_ui_text(
                self.ctx,
                self.dwrite(),
                title,
                13.0,
                500,
                D2D_RECT_F {
                    left,
                    top: mid - 19.0,
                    right,
                    bottom: mid,
                },
                self.colors.text_primary,
                0,
            )?;
            draw_ui_text(
                self.ctx,
                self.dwrite(),
                caption,
                12.0,
                400,
                D2D_RECT_F {
                    left,
                    top: mid + 1.0,
                    right,
                    bottom: mid + 18.0,
                },
                caption_color,
                0,
            )
        }
    }

    /// 標題在左、開關在右的一列。
    unsafe fn toggle_row(
        &self,
        y: f32,
        title: &str,
        caption: &str,
        caption_color: ColorRgba,
        anim: f32,
    ) -> Result<f32, RenderError> {
        let h = row_height(caption);
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            // 列 Hover 狀態（與情境頁列 Hover 同一原語 `paint_row_hover_capsule`）
            if let Some(hr) = self.hovered_row {
                if hr.top < y + h && hr.bottom > y {
                    let row_rect = D2D_RECT_F {
                        left: self.x0 + 6.0,
                        top: y + 4.0,
                        right: self.x1 - 6.0,
                        bottom: y + h - 4.0,
                    };
                    paint_row_hover_capsule(self.ctx, row_rect, self.colors)?;
                }
            }
            let toggle_x = self.x1 - CARD_PAD - TOGGLE_W;
            self.row_label(y, h, toggle_x - 12.0, title, caption, caption_color)?;
            draw_mac_toggle(
                self.ctx,
                toggle_x,
                y + (h - TOGGLE_H) * 0.5,
                anim,
                self.colors,
            )?;
        }
        Ok(h)
    }

    /// 標題在左、數值在右的一列。
    unsafe fn value_row(&self, y: f32, title: &str, value: &str) -> Result<(), RenderError> {
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            let title_w = measure_ui_text(self.dwrite(), title, 13.0, 500);
            self.row_label(
                y,
                INFO_ROW_H,
                self.x1 - CARD_PAD,
                title,
                "",
                self.colors.text_secondary,
            )?;
            draw_ui_text(
                self.ctx,
                self.dwrite(),
                value,
                13.0,
                400,
                D2D_RECT_F {
                    left: self.x0 + CARD_PAD + title_w + 20.0,
                    top: y,
                    right: self.x1 - CARD_PAD,
                    bottom: y + INFO_ROW_H,
                },
                self.colors.text_secondary,
                2,
            )
        }
    }

    /// 分段控制各段等寬時的總寬度（依最長標籤決定）。
    fn segmented_width(&self, labels: &[&str]) -> f32 {
        let widest = labels
            .iter()
            .map(|l| measure_ui_text(self.dwrite(), l, 13.0, 500))
            .fold(0.0_f32, f32::max);
        #[allow(clippy::cast_precision_loss)]
        let count = labels.len().max(1) as f32;
        ((widest + 24.0).max(44.0) * count + 4.0).ceil()
    }

    /// 選項列的版面：寬度足夠時標題在左、分段控制靠右同一列；否則分段控制換到下一行並撐滿。
    fn choice_layout(&self, title: &str, labels: &[&str], min_seg_width: f32) -> ChoiceLayout {
        let seg_w = self.segmented_width(labels).max(min_seg_width);
        let title_w = measure_ui_text(self.dwrite(), title, 13.0, 500);
        let avail = self.x1 - self.x0 - 2.0 * CARD_PAD - title_w - 20.0;
        if seg_w <= avail {
            ChoiceLayout {
                inline: true,
                seg_width: seg_w,
                height: ROW_H,
            }
        } else {
            ChoiceLayout {
                inline: false,
                seg_width: (self.x1 - self.x0 - 2.0 * CARD_PAD).min(seg_w),
                height: 70.0,
            }
        }
    }

    /// 繪製選項列，回傳各段的點擊範圍。
    unsafe fn choice_row(
        &self,
        y: f32,
        title: &str,
        labels: &[&str],
        anim: f32,
        min_seg_width: f32,
    ) -> Result<Vec<D2D_RECT_F>, RenderError> {
        let layout = self.choice_layout(title, labels, min_seg_width);
        let right = self.x1 - CARD_PAD;
        let seg = if layout.inline {
            D2D_RECT_F {
                left: right - layout.seg_width,
                top: y + (ROW_H - CONTROL_H) * 0.5,
                right,
                bottom: y + (ROW_H - CONTROL_H) * 0.5 + CONTROL_H,
            }
        } else {
            D2D_RECT_F {
                left: right - layout.seg_width,
                top: y + 36.0,
                right,
                bottom: y + 36.0 + CONTROL_H,
            }
        };
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            let label_h = if layout.inline { ROW_H } else { 36.0 };
            self.row_label(
                y,
                label_h,
                if layout.inline {
                    seg.left - 12.0
                } else {
                    right
                },
                title,
                "",
                self.colors.text_secondary,
            )?;
            draw_segmented_control(self.ctx, self.dwrite(), seg, labels, anim, self.colors)?;
        }
        #[allow(clippy::cast_precision_loss)]
        let seg_w = (seg.right - seg.left) / (labels.len().max(1) as f32);
        #[allow(clippy::cast_precision_loss)]
        let zones = (0..labels.len())
            .map(|i| D2D_RECT_F {
                left: seg.left + (i as f32) * seg_w,
                top: seg.top - 4.0,
                right: seg.left + ((i + 1) as f32) * seg_w,
                bottom: seg.bottom + 4.0,
            })
            .collect();
        Ok(zones)
    }

    /// [`Self::choice_row_captioned`] 的列高（有說明文字且分段控制項放得下同一列時較高）。
    fn choice_row_height_captioned(&self, title: &str, caption: &str, labels: &[&str]) -> f32 {
        let layout = self.choice_layout(title, labels, 0.0);
        if layout.inline && !caption.is_empty() {
            ROW_H_CAPTION
        } else {
            layout.height
        }
    }

    /// 標題下方帶一行說明文字的選項列（例如「目前使用：Consolas」）；回傳各段的點擊範圍。
    ///
    /// 分段控制項放不下同一列時退回 [`Self::choice_row`]（不顯示說明）。
    unsafe fn choice_row_captioned(
        &self,
        y: f32,
        title: &str,
        caption: &str,
        labels: &[&str],
        anim: f32,
    ) -> Result<Vec<D2D_RECT_F>, RenderError> {
        let layout = self.choice_layout(title, labels, 0.0);
        if caption.is_empty() || !layout.inline {
            // SAFETY: 呼叫端保證位於有效繪製階段。
            return unsafe { self.choice_row(y, title, labels, anim, 0.0) };
        }
        let right = self.x1 - CARD_PAD;
        let seg = D2D_RECT_F {
            left: right - layout.seg_width,
            top: y + (ROW_H_CAPTION - CONTROL_H) * 0.5,
            right,
            bottom: y + (ROW_H_CAPTION - CONTROL_H) * 0.5 + CONTROL_H,
        };
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            self.row_label(
                y,
                ROW_H_CAPTION,
                seg.left - 12.0,
                title,
                caption,
                self.colors.text_secondary,
            )?;
            draw_segmented_control(self.ctx, self.dwrite(), seg, labels, anim, self.colors)?;
        }
        #[allow(clippy::cast_precision_loss)]
        let seg_w = (seg.right - seg.left) / (labels.len().max(1) as f32);
        #[allow(clippy::cast_precision_loss)]
        let zones = (0..labels.len())
            .map(|i| D2D_RECT_F {
                left: seg.left + (i as f32) * seg_w,
                top: seg.top - 4.0,
                right: seg.left + ((i + 1) as f32) * seg_w,
                bottom: seg.bottom + 4.0,
            })
            .collect();
        Ok(zones)
    }

    /// 依標籤決定寬度的按鈕，右緣對齊 `right`、垂直置中於列內；回傳按鈕範圍。
    unsafe fn button_right(
        &self,
        right: f32,
        y: f32,
        h: f32,
        label: &str,
        kind: ButtonKind,
        hovered: bool,
    ) -> Result<D2D_RECT_F, RenderError> {
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe { self.button_right_sized(right, (y, h, CONTROL_H), label, kind, hovered) }
    }

    /// 無框的系統藍文字按鈕（與桌面提示的「復原」一致），垂直置中於 `(y, h)` 列內；懸停時改用較深的
    /// 強調色。**光學對齊**（`G1`）：字形的右緣就是內容邊緣 `right`（與上方卡片的文字、按鈕右緣對齊），
    /// 點擊範圍再往外延伸 `overhang`（可超出內容邊緣，不影響視覺）。回傳點擊範圍。
    unsafe fn text_button_right(
        &self,
        right: f32,
        (y, h): (f32, f32),
        label: &str,
        (hovered, overhang): (bool, f32),
    ) -> Result<D2D_RECT_F, RenderError> {
        let (rect, glyphs) = text_button_rects(
            measure_ui_text(self.dwrite(), label, 13.0, 400),
            right,
            (y, h),
            overhang,
        );
        let color = if self.colors.system_accent {
            // 系統強調色直接當文字色可能太淺（黃）：改用通過 4.5:1 的連結色；懸停時往遠離底色的方向
            // 再移一點明度，保留懸停回饋且對比只會更好
            if hovered {
                link_hover_color(self.colors.link_text, self.colors.window_bg.r < 0.5)
            } else {
                self.colors.link_text
            }
        } else if hovered {
            self.colors.accent_hover
        } else {
            self.colors.accent
        };
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            draw_ui_text(self.ctx, self.dwrite(), label, 13.0, 400, glyphs, color, 2)?;
        }
        Ok(rect)
    }

    /// 同 [`Self::button_right`]，按鈕高度為 `control_h`（與同列的圖示按鈕等高時用）。
    unsafe fn button_right_sized(
        &self,
        right: f32,
        (y, h, control_h): (f32, f32, f32),
        label: &str,
        kind: ButtonKind,
        hovered: bool,
    ) -> Result<D2D_RECT_F, RenderError> {
        let width = button_width(self.dwrite(), label);
        let top = y + (h - control_h) * 0.5;
        let rect = D2D_RECT_F {
            left: right - width,
            top,
            right,
            bottom: top + control_h,
        };
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            draw_mac_button(
                self.ctx,
                self.dwrite(),
                rect,
                label,
                kind,
                hovered,
                self.colors,
            )?;
        }
        Ok(rect)
    }
}

/// 無框文字按鈕的 `(點擊範圍, 字形範圍)`（純函式，`G1`）：字形的右緣在 `right`，點擊範圍左右各多
/// 6 DIP、右側再延伸到 `right + overhang`，高度為 [`CONTROL_H`]、垂直置中於 `(y, h)` 列內。
fn text_button_rects(
    text_w: f32,
    right: f32,
    (y, h): (f32, f32),
    overhang: f32,
) -> (D2D_RECT_F, D2D_RECT_F) {
    let width = text_w.ceil();
    let top = y + (h - CONTROL_H) * 0.5;
    let hit = D2D_RECT_F {
        left: right - width - 6.0,
        top,
        right: right + overhang.max(0.0),
        bottom: top + CONTROL_H,
    };
    let glyphs = D2D_RECT_F {
        left: right - width - 1.0,
        top: y,
        right,
        bottom: y + h,
    };
    (hit, glyphs)
}

/// 選項列的版面結果。
struct ChoiceLayout {
    inline: bool,
    seg_width: f32,
    height: f32,
}

/// 按鈕樣式。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonKind {
    /// 一般按鈕
    Normal,
    /// 主要動作（強調色）
    Primary,
    /// 破壞性動作（紅色文字）
    Destructive,
    /// 停用狀態（不可點擊）
    Disabled,
}

/// 「已安裝」清單一列的高度：載入失敗的列在名稱下方多兩行原因。
fn installed_row_height(entry: &ManagerWidgetEntry) -> f32 {
    if entry.load_failed && entry.enabled && entry.status_note.is_some() {
        ROW_H + FAILED_REASON_H
    } else {
        ROW_H
    }
}

/// 載入失敗原因（兩行 12 DIP 文字）佔用的額外高度。
const FAILED_REASON_H: f32 = 30.0;

/// 列高：有說明文字時較高。
fn row_height(caption: &str) -> f32 {
    if caption.is_empty() {
        ROW_H
    } else {
        ROW_H_CAPTION
    }
}

/// 「外觀」分頁：主題、強調色、色調、字型、螢幕排列、桌面行為與自動啟動。回傳內容底端的 Y 座標。
unsafe fn paint_tab_appearance(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
) -> Result<f32, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let mut y = page.header(SYS_NAV_LABELS[MANAGER_TAB_APPEARANCE], 0.0, ui)?;
        y = paint_theme_row(page, ui, y)? + GROUP_GAP;
        y = tone_ui::paint_global_tone_group(page, ui, y)? + GROUP_GAP;
        y = font_ui::paint_global_font_group(page, ui, y)? + GROUP_GAP;

        y = page.group_header("螢幕", y)?;
        let screens = screen_rows(&ui.topology_summary);
        #[allow(clippy::cast_precision_loss)]
        let screens_h = ROW_H_CAPTION * (screens.len().max(1) as f32);
        page.card(y, screens_h)?;
        let relayout_rect = page.button_right(
            page.x1 - CARD_PAD,
            y,
            ROW_H_CAPTION,
            if ui.reset_layout {
                "已排入重新排列"
            } else {
                deskkit_common::ui_copy::LABEL_REARRANGE_WIDGETS
            },
            ButtonKind::Normal,
            ui.hovered == Some(HitId::BtnResetLayout),
        )?;
        ui.hits.push(HitZone {
            id: HitId::BtnResetLayout,
            rect: relayout_rect,
        });
        let screen_count = screens.len();
        for (i, (name, spec)) in screens.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let row_y = y + ROW_H_CAPTION * (i as f32);
            page.row_label(
                row_y,
                ROW_H_CAPTION,
                relayout_rect.left - 12.0,
                name,
                spec,
                page.colors.text_secondary,
            )?;
            if i + 1 < screen_count {
                page.divider(row_y + ROW_H_CAPTION)?;
            }
        }
        y += screens_h + GROUP_GAP;

        y = page.group_header("桌面", y)?;
        let rows = DESKTOP_TOGGLE_ROWS;
        #[allow(clippy::cast_precision_loss)]
        let card_h = ROW_H_CAPTION * (rows.len() as f32);
        page.card(y, card_h)?;
        let count = rows.len();
        for (i, (id, title, caption)) in rows.into_iter().enumerate() {
            let anim = match id {
                HitId::ToggleLocked => ui.toggle_locked_anim.current,
                HitId::ToggleSonomaFade => ui.toggle_sonoma_anim.current,
                _ => ui.toggle_hidden_anim.current,
            };
            let h = page.toggle_row(y, title, caption, page.colors.text_secondary, anim)?;
            ui.hits.push(HitZone {
                id,
                rect: D2D_RECT_F {
                    left: page.x0,
                    top: y,
                    right: page.x1,
                    bottom: y + h,
                },
            });
            y += h;
            if i + 1 < count {
                page.divider(y)?;
            }
        }
        y = paint_desktop_footnote(page, ui, y)? + GROUP_GAP;

        paint_autostart_group(page, ui, y)
    }
}

/// 「桌面」卡片下方的註腳（`SC-08`）：與其他卡片下方說明相同的 11 DIP 次要文字，不是停駐點；
/// 螢幕閱讀器以一般文字朗讀。回傳註腳底端的 Y 座標。
unsafe fn paint_desktop_footnote(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
) -> Result<f32, RenderError> {
    let rect = D2D_RECT_F {
        left: page.x0 + CARD_PAD,
        top: y + 6.0,
        right: page.x1 - CARD_PAD,
        bottom: y + 23.0,
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            deskkit_common::ui_copy::NOTE_VIRTUAL_DESKTOPS,
            11.0,
            400,
            rect,
            page.colors.text_secondary,
            0,
        )?;
    }
    ui.info_zones.push(a11y::InfoZone {
        key: "virtual-desktops".to_string(),
        name: deskkit_common::ui_copy::NOTE_VIRTUAL_DESKTOPS.to_string(),
        help: String::new(),
        rect: crate::focus::FocusRect::new(rect.left, rect.top, rect.right, rect.bottom),
        live: false,
    });
    Ok(rect.bottom)
}

/// 首次使用的 Apple 風格 3 步驟視覺化引導卡片（按「開始使用」後不再出現，對應 B7）。回傳卡片底端的 Y 座標。
#[allow(clippy::too_many_lines)]
unsafe fn paint_welcome_card(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
) -> Result<f32, RenderError> {
    // 說明在逗號處明確換行：步驟方塊較窄，交給自動換行會把「字型」「桌面」這類詞拆到兩行
    const STEPS: [(&str, &str, &str); 3] = [
        ("1", "加入小工具", "在下方挑選樣式\n按「加入」放上桌面"),
        ("2", "拖移調整", "直接拖曳卡片位置\n自動避開桌面圖示"),
        ("3", "右鍵設定", "隨時切換尺寸\n自訂色調與字型"),
    ];
    let pad = CARD_PAD;
    let inner_w = (page.x1 - page.x0 - 2.0 * pad).max(240.0);
    let step_gap = 10.0;
    let step_w = ((inner_w - 2.0 * step_gap) / 3.0).max(110.0);
    let step_h = 74.0;
    let header_h = 46.0;
    let footer_h = 30.0;
    let card_h = header_h + step_h + 12.0 + footer_h;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.card(y, card_h)?;
        let btn = page.button_right(
            page.x1 - pad,
            y + 12.0,
            CONTROL_H,
            "開始使用",
            ButtonKind::Primary,
            ui.hovered == Some(HitId::WelcomeDismiss),
        )?;
        ui.hits.push(HitZone {
            id: HitId::WelcomeDismiss,
            rect: btn,
        });
        let left = page.x0 + pad;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            "歡迎使用 DeskKit",
            14.0,
            600,
            D2D_RECT_F {
                left,
                top: y + 10.0,
                right: btn.left - 12.0,
                bottom: y + 29.0,
            },
            page.colors.text_primary,
            0,
        )?;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            "三步驟開始打造你的 Windows 桌面儀表板",
            12.0,
            400,
            D2D_RECT_F {
                left,
                top: y + 28.0,
                right: btn.left - 12.0,
                bottom: y + 44.0,
            },
            page.colors.text_secondary,
            0,
        )?;

        // 3 欄流式步驟卡
        let steps_top = y + header_h + 4.0;
        // Quiet Glass §3.2 同心圓角收斂：外層歡迎卡半徑 10 DIP、內距 16 DIP →
        // `max(10 - 16, 8) = 8`（同時對齊 §10.1 圖示底槽 7–8 DIP 語彙）
        let tile_radius = 8.0;
        for (i, (num, title, desc)) in STEPS.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let sx = left + (step_w + step_gap) * (i as f32);
            let sr = D2D_RECT_F {
                left: sx,
                top: steps_top,
                right: sx + step_w,
                bottom: steps_top + step_h,
            };
            let srr = D2D1_ROUNDED_RECT {
                rect: sr,
                radiusX: tile_radius,
                radiusY: tile_radius,
            };
            // 淺色時控制項底色是純白，疊在白色卡片上看不出步驟方塊，改用視窗的分組灰底
            let tile_bg = if page.colors.high_contrast || page.colors.window_bg.r > 0.5 {
                page.colors.window_bg
            } else {
                page.colors.control_bg
            };
            page.ctx
                .FillRoundedRectangle(&raw const srr, &solid(page.ctx, tile_bg)?);
            if page.colors.high_contrast {
                stroke_inset_rounded(page.ctx, sr, tile_radius, page.colors.card_border, 1.0)?;
            }
            // 圓形強調色步驟編號徽章
            let badge_r = 9.0;
            let bx = sx + 10.0 + badge_r;
            let by = steps_top + 10.0 + badge_r;
            let badge = D2D1_ELLIPSE {
                point: Vector2 { X: bx, Y: by },
                radiusX: badge_r,
                radiusY: badge_r,
            };
            page.ctx
                .FillEllipse(&raw const badge, &solid(page.ctx, page.colors.accent)?);
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                num,
                11.0,
                700,
                D2D_RECT_F {
                    left: bx - badge_r,
                    top: by - badge_r,
                    right: bx + badge_r,
                    bottom: by + badge_r,
                },
                page.colors.selected_text,
                1,
            )?;
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                title,
                12.0,
                600,
                D2D_RECT_F {
                    left: bx + badge_r + 7.0,
                    top: steps_top + 10.0,
                    right: sr.right - 8.0,
                    bottom: steps_top + 28.0,
                },
                page.colors.text_primary,
                0,
            )?;
            draw_ui_paragraph(
                page.ctx,
                page.dwrite(),
                desc,
                11.0,
                D2D_RECT_F {
                    left: sx + 10.0,
                    top: steps_top + 33.0,
                    right: sr.right - 10.0,
                    bottom: sr.bottom - 6.0,
                },
                page.colors.text_secondary,
            )?;
        }

        // 底部隱私與系統匣提示
        let foot_top = steps_top + step_h + 8.0;
        page.divider(foot_top)?;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            "連網小工具於「開始使用」後開始同步 · 隨時可從系統匣重開管理中心",
            11.0,
            400,
            D2D_RECT_F {
                left,
                top: foot_top + 4.0,
                right: page.x1 - pad,
                bottom: y + card_h - 4.0,
            },
            page.colors.text_muted,
            0,
        )?;
    }
    Ok(y + card_h)
}

/// 復原提示卡片的最小高度（4 DIP 網格；與單列卡片同高語彙）。
const RECOVERY_CARD_MIN_H: f32 = 76.0;
/// 復原提示卡片的徽章邊長：與小工具庫各列的徽章同尺寸，文字左緣與下方各列對齊。
const RECOVERY_BADGE: f32 = 28.0;
/// 標題列與說明每行的高度（13 pt 標題、12 pt 說明；對齊 4 DIP 網格）。
const RECOVERY_TITLE_LINE_H: f32 = 20.0;
const RECOVERY_BODY_LINE_H: f32 = 16.0;
/// 按鈕放在文字右側時，文字欄至少要有的寬度；不足時按鈕改排在說明下方（窄視窗）。
const RECOVERY_MIN_TEXT_W: f32 = 240.0;
/// 關閉時收合動畫的彈簧鍵。
const RECOVERY_SPRING: &str = "recovery";
/// 卡片高度的彈簧鍵（內容改變時平滑過渡）。
const RECOVERY_HEIGHT_SPRING: &str = "recovery_h";

/// 平滑插值：`x` 在 `[e0, e1]` 間由 0 平滑升到 1（兩端斜率為 0）。
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 復原提示徽章色：Apple systemOrange（深色主題用較亮的版本）。
fn recovery_badge_color(colors: &ManagerColors) -> ColorRgba {
    let dark_window = colors.window_bg.r + colors.window_bg.g + colors.window_bg.b < 1.5;
    if colors.high_contrast {
        colors.text_primary
    } else if dark_window {
        ColorRgba::new(1.0, 0.624, 0.039, 1.0)
    } else {
        ColorRgba::new(1.0, 0.584, 0.0, 1.0)
    }
}

/// 安全模式已可結束時的徽章色：Apple systemGreen（深色主題用較亮的版本）。
fn recovery_done_badge_color(colors: &ManagerColors) -> ColorRgba {
    let dark_window = colors.window_bg.r + colors.window_bg.g + colors.window_bg.b < 1.5;
    if colors.high_contrast {
        colors.text_primary
    } else if dark_window {
        ColorRgba::new(0.188, 0.820, 0.345, 1.0)
    } else {
        ColorRgba::new(0.204, 0.780, 0.349, 1.0)
    }
}

/// 復原提示卡片的文案、符號與按鈕（由右至左：最右為主要動作）。
struct RecoveryCardContent {
    title: &'static str,
    body: String,
    glyph: &'static str,
    /// 徽章用綠色（已完成）而非橘色（需要注意）
    badge_done: bool,
    buttons: Vec<(HitId, &'static str, ButtonKind)>,
}

/// 安全模式卡片需要的即時資訊（由目前的小工具清單算出：使用者逐一載入後立即更新）。
#[derive(Debug, Clone, Default)]
struct SafeModeProgress {
    /// 仍被暫停的已啟用第三方小工具數
    paused: usize,
    /// 上次載入後又意外結束的小工具名稱
    suspect_name: Option<String>,
}

fn safe_mode_progress(ui: &ManagerUiState, suspect: Option<&str>) -> SafeModeProgress {
    SafeModeProgress {
        paused: ui
            .widgets
            .iter()
            .filter(|e| e.safe_mode_paused && e.enabled)
            .count(),
        suspect_name: suspect.and_then(|id| {
            ui.widgets
                .iter()
                .find(|e| e.manifest.widget.id == id && e.safe_mode_paused)
                .map(|e| e.manifest.widget.name.clone())
        }),
    }
}

fn recovery_card_content(
    notice: &ManagerRecoveryNotice,
    progress: &SafeModeProgress,
) -> RecoveryCardContent {
    match notice {
        ManagerRecoveryNotice::Recovered {
            when,
            auto_restarted,
            has_reports,
        } => {
            // 純告知：「知道了」用一般按鈕，避免與歡迎說明的「開始使用」搶主要動作
            let mut buttons = vec![(HitId::RecoveryDismiss, "知道了", ButtonKind::Normal)];
            if *has_reports {
                buttons.push((HitId::RecoveryOpenReports, "顯示報告", ButtonKind::Normal));
            }
            RecoveryCardContent {
                title: if *auto_restarted {
                    "DeskKit 已自動重新開啟"
                } else {
                    "DeskKit 已恢復運作"
                },
                body: format!("{when} 意外結束。\n桌面版面與所有設定都已保留。"),
                glyph: "refresh",
                badge_done: false,
                buttons,
            }
        }
        // 全部都已逐一載入：剩下的就是結束安全模式
        ManagerRecoveryNotice::SafeMode { has_reports, .. } if progress.paused == 0 => {
            let mut buttons = vec![(
                HitId::RecoveryExitSafeMode,
                "結束安全模式",
                ButtonKind::Primary,
            )];
            if *has_reports {
                buttons.push((HitId::RecoveryOpenReports, "顯示報告", ButtonKind::Normal));
            }
            RecoveryCardContent {
                title: "所有小工具都已載入",
                body: "結束安全模式後，DeskKit 會再觀察 10 分鐘；\n期間若意外結束，會自動回到安全模式。"
                    .to_string(),
                glyph: "checkmark",
                badge_done: true,
                buttons,
            }
        }
        ManagerRecoveryNotice::SafeMode {
            crashes,
            has_reports,
            ..
        } => {
            // 主要動作是安全的「逐一檢查…」；「全部載入」是可能重現問題的選擇，只做一般按鈕
            // 已找出可疑的小工具：「全部載入」會把它一起載入而可能再當機——改為只載入其餘的
            let load_all = if progress.suspect_name.is_some() {
                (
                    HitId::RecoveryLoadOthers,
                    "載入其餘小工具",
                    ButtonKind::Normal,
                )
            } else {
                (HitId::RecoveryExitSafeMode, "全部載入", ButtonKind::Normal)
            };
            let mut buttons = vec![
                (
                    HitId::RecoveryReviewWidgets,
                    "逐一檢查…",
                    ButtonKind::Primary,
                ),
                load_all,
            ];
            if *has_reports {
                buttons.push((HitId::RecoveryOpenReports, "顯示報告", ButtonKind::Normal));
            }
            let n = progress.paused;
            let body = match &progress.suspect_name {
                Some(name) => {
                    format!("載入「{name}」後又意外結束，已讓它維持暫停。\n內建小工具照常運作。")
                }
                None => format!(
                    "因連續 {crashes} 次意外結束，已暫停你另外安裝的 {n} 個小工具。\n內建小工具照常運作。"
                ),
            };
            RecoveryCardContent {
                title: "DeskKit 正在安全模式中執行",
                body,
                glyph: "pause",
                badge_done: false,
                buttons,
            }
        }
    }
}

/// 意外結束後的復原說明，或安全模式提示（`FP-18`）。位於小工具庫頂端；回傳下一個區塊的 Y 座標
/// （已含卡片間距）與卡片是否仍要保留（關閉的收合動畫結束後為 `false`）。
///
/// 版面：左側 28 DIP 橘色徽章（復原：順時針箭頭；安全模式：暫停），文字左緣與下方各列對齊；
/// 按鈕在右側垂直置中，文字欄不足 240 DIP 時（窄視窗）改排在說明下方靠右。卡片高度依說明
/// 實際換行行數計算，任何寬度都不會裁切文字。關閉時先淡出再收合，下方內容平滑上移。
#[allow(clippy::too_many_lines)]
unsafe fn paint_recovery_card(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    notice: &ManagerRecoveryNotice,
    y: f32,
) -> Result<(f32, bool), RenderError> {
    let reveal = if ui.recovery_dismissing {
        ui.spring_value(RECOVERY_SPRING, 1.0).clamp(0.0, 1.0)
    } else {
        1.0
    };
    if reveal < 0.01 {
        ui.recovery_dismissing = false;
        ui.recovery_progress_frozen = None;
        ui.springs.remove(RECOVERY_SPRING);
        ui.springs.remove(RECOVERY_HEIGHT_SPRING);
        return Ok((y, false));
    }
    let suspect = match notice {
        ManagerRecoveryNotice::SafeMode { suspect, .. } => suspect.as_deref(),
        ManagerRecoveryNotice::Recovered { .. } => None,
    };
    let progress = ui
        .recovery_progress_frozen
        .clone()
        .unwrap_or_else(|| safe_mode_progress(ui, suspect));
    let content = recovery_card_content(notice, &progress);
    let text_left = page.x0 + CARD_PAD + RECOVERY_BADGE + 12.0;
    let button_widths: f32 = content
        .buttons
        .iter()
        .map(|(_, label, _)| button_width(page.dwrite(), label) + 8.0)
        .sum::<f32>()
        - 8.0;
    let inline_text_right = page.x1 - CARD_PAD - button_widths - 16.0;
    let buttons_inline = inline_text_right - text_left >= RECOVERY_MIN_TEXT_W;
    let text_right = if buttons_inline {
        inline_text_right
    } else {
        page.x1 - CARD_PAD
    };
    let body_lines = content
        .body
        .split('\n')
        .map(|line| {
            measure_wrapped_lines(page.dwrite(), line, 12.0, 400, text_right - text_left).max(1)
        })
        .sum::<u32>();
    #[allow(clippy::cast_precision_loss)]
    let body_h = body_lines as f32 * RECOVERY_BODY_LINE_H;
    let text_h = RECOVERY_TITLE_LINE_H + 2.0 + body_h;
    let button_row_h = if buttons_inline {
        0.0
    } else {
        // 4 DIP 網格：按鈕列與說明之間的卡片內主要內容分區間距（§3.3）
        12.0 + CONTROL_H
    };
    let target_h = (text_h + button_row_h + 2.0 * CARD_PAD).max(RECOVERY_CARD_MIN_H);
    // 內容改變（例如最後一個小工具載入後按鈕改為並排）時高度平滑過渡，下方內容不跳動
    let card_h = {
        let spring = ui
            .springs
            .entry(RECOVERY_HEIGHT_SPRING.to_string())
            .or_insert_with(|| SpringVal::new(target_h));
        if (spring.target - target_h).abs() > 0.25 {
            spring.set(target_h);
            ui.animating = true;
        }
        spring.current
    };
    let resizing = (card_h - target_h).abs() > 0.25;
    // 兩段式關閉：前 35% 只淡出，30% 之後才收合高度（下方內容在卡片幾乎透明後才上移）
    let progress_out = 1.0 - reveal;
    let opacity = 1.0 - smoothstep(0.0, 0.35, progress_out);
    let height_k = 1.0 - smoothstep(0.3, 1.0, progress_out);
    let shown_h = card_h * height_k;
    // 文字區塊（與並排的按鈕）在按鈕列以外的高度內垂直置中；-0.5 DIP 補償字型上方留白的光學偏低
    let text_top = y + (card_h - button_row_h - text_h) * 0.5 - 0.5;

    // SAFETY: 呼叫端確保位於有效繪製階段；`PushLayer`/`PushAxisAlignedClip` 與下方的 `Pop` 成對。
    unsafe {
        let animating = reveal < 0.999 || resizing;
        if animating {
            let bounds = D2D_RECT_F {
                left: page.x0 - 2.0,
                top: y - 2.0,
                right: page.x1 + 2.0,
                bottom: y + shown_h + 2.0,
            };
            page.ctx
                .PushAxisAlignedClip(&raw const bounds, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: bounds,
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            page.ctx.PushLayer(&raw const params, None);
            let mut owned = params;
            std::mem::ManuallyDrop::drop(&mut owned.geometricMask);
            std::mem::ManuallyDrop::drop(&mut owned.opacityBrush);
        }
        let painted = paint_recovery_card_body(
            page,
            ui,
            &content,
            RecoveryCardGeometry {
                y,
                card_h,
                text_left,
                text_right,
                text_top,
                body_h,
                buttons_inline,
                interactive: !ui.recovery_dismissing,
            },
        );
        if animating {
            page.ctx.PopLayer();
            page.ctx.PopAxisAlignedClip();
        }
        painted?;
    }
    Ok((y + shown_h + GROUP_GAP * height_k, true))
}

/// 復原提示卡片的排版結果（[`paint_recovery_card`] 算好後交給 [`paint_recovery_card_body`]）。
#[derive(Debug, Clone, Copy)]
struct RecoveryCardGeometry {
    y: f32,
    card_h: f32,
    text_left: f32,
    text_right: f32,
    text_top: f32,
    body_h: f32,
    buttons_inline: bool,
    /// 收合動畫期間不接受點擊
    interactive: bool,
}

unsafe fn paint_recovery_card_body(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    content: &RecoveryCardContent,
    g: RecoveryCardGeometry,
) -> Result<(), RenderError> {
    let y = g.y;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.card(y, g.card_h)?;
        // 徽章與文字區塊（標題列）同一垂直中心；按鈕排在下方時徽章對齊文字區塊
        let text_h = RECOVERY_TITLE_LINE_H + 2.0 + g.body_h;
        let badge_cy = g.text_top + text_h * 0.5;
        let badge_rect = D2D_RECT_F {
            left: page.x0 + CARD_PAD,
            top: badge_cy - RECOVERY_BADGE * 0.5,
            right: page.x0 + CARD_PAD + RECOVERY_BADGE,
            bottom: badge_cy + RECOVERY_BADGE * 0.5,
        };
        draw_squircle_badge(
            page.ctx,
            badge_rect,
            7.0,
            if content.badge_done {
                recovery_done_badge_color(page.colors)
            } else {
                recovery_badge_color(page.colors)
            },
            page.colors,
        )?;
        // 18 DIP 符號置於 28 DIP 徽章內（與側邊欄、各列徽章的光學比例一致）
        let glyph_rect = D2D_RECT_F {
            left: badge_rect.left + 5.0,
            top: badge_rect.top + 5.0,
            right: badge_rect.right - 5.0,
            bottom: badge_rect.bottom - 5.0,
        };
        crate::icons::draw_vector_icon(
            page.ctx,
            page.gpu,
            page.stroke,
            content.glyph,
            glyph_rect,
            page.colors.badge_glyph(),
        )?;

        // 按鈕：主要動作在最右，其餘依序往左（與 macOS 對話框順序一致）
        let btn_top = if g.buttons_inline {
            badge_cy - CONTROL_H * 0.5
        } else {
            y + g.card_h - CARD_PAD - CONTROL_H
        };
        let mut right = page.x1 - CARD_PAD;
        for (id, label, kind) in &content.buttons {
            let hovered = g.interactive && ui.hovered.as_ref() == Some(id);
            let rect = page.button_right(right, btn_top, CONTROL_H, label, *kind, hovered)?;
            right = rect.left - 8.0;
            if g.interactive {
                ui.hits.push(HitZone {
                    id: id.clone(),
                    rect,
                });
            }
        }

        draw_ui_text(
            page.ctx,
            page.dwrite(),
            content.title,
            13.0,
            600,
            D2D_RECT_F {
                left: g.text_left,
                top: g.text_top,
                right: g.text_right,
                bottom: g.text_top + RECOVERY_TITLE_LINE_H,
            },
            page.colors.text_primary,
            0,
        )?;
        let body_top = g.text_top + RECOVERY_TITLE_LINE_H + 2.0;
        draw_ui_paragraph(
            page.ctx,
            page.dwrite(),
            &content.body,
            12.0,
            D2D_RECT_F {
                left: g.text_left,
                top: body_top,
                right: g.text_right,
                bottom: body_top + g.body_h,
            },
            page.colors.text_secondary,
        )?;
    }
    Ok(())
}

/// 沒有任何小工具顯示在桌面時的空狀態引導卡片（對應 B7）。回傳卡片底端的 Y 座標。
unsafe fn paint_empty_state_card(page: &PageCtx<'_>, y: f32) -> Result<f32, RenderError> {
    // 4 DIP 網格（§3.3）：含說明列高 52 ＋ 8 DIP 底部留白 = 60；標題與說明各佔 20 DIP
    let card_h = ROW_H_CAPTION + 8.0;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.card(y, card_h)?;
        let badge_rect = D2D_RECT_F {
            left: page.x0 + CARD_PAD,
            top: y + (card_h - 32.0) * 0.5,
            right: page.x0 + CARD_PAD + 32.0,
            bottom: y + f32::midpoint(card_h, 32.0),
        };
        draw_squircle_badge(page.ctx, badge_rect, 8.0, page.colors.accent, page.colors)?;
        draw_sidebar_glyph(
            page.ctx,
            MANAGER_TAB_GALLERY,
            f32::midpoint(badge_rect.left, badge_rect.right),
            f32::midpoint(badge_rect.top, badge_rect.bottom),
            page.colors.badge_glyph(),
        )?;
        let text_left = badge_rect.right + 12.0;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            "桌面上還沒有小工具",
            13.0,
            600,
            D2D_RECT_F {
                left: text_left,
                top: y + 8.0,
                right: page.x1 - CARD_PAD,
                bottom: y + 28.0,
            },
            page.colors.text_primary,
            0,
        )?;
        // §8.1 資訊減法：精簡說明文字，維持單行（4 DIP 網格：標題 8–28、說明 28–48）
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            "在下方挑選樣式與尺寸，按「加入」就會放到桌面。",
            12.0,
            400,
            D2D_RECT_F {
                left: text_left,
                top: y + 28.0,
                right: page.x1 - CARD_PAD,
                bottom: y + 48.0,
            },
            page.colors.text_secondary,
            0,
        )?;
    }
    Ok(y + card_h)
}

/// 外觀列：自動／深色／淺色／桌布著色。系統高對比開啟時停用並說明原因。回傳卡片底端的 Y 座標。
unsafe fn paint_theme_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
) -> Result<f32, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if ui.system_high_contrast {
            page.card(y, ROW_H_CAPTION)?;
            let seg_w = page.segmented_width(&THEME_SEG_LABELS);
            let right = page.x1 - CARD_PAD;
            let seg = D2D_RECT_F {
                left: right - seg_w,
                top: y + (ROW_H_CAPTION - CONTROL_H) * 0.5,
                right,
                bottom: y + (ROW_H_CAPTION - CONTROL_H) * 0.5 + CONTROL_H,
            };
            page.row_label(
                y,
                ROW_H_CAPTION,
                seg.left - 12.0,
                "外觀",
                "由系統高對比控制",
                page.colors.text_secondary,
            )?;
            // 停用的分段仍提供給螢幕閱讀器（讀得到「已停用」與原因），鍵盤則跳過
            #[allow(clippy::cast_precision_loss)]
            let each = (seg.right - seg.left) / (THEME_SEG_LABELS.len() as f32);
            for i in 0..THEME_SEG_LABELS.len() {
                #[allow(clippy::cast_precision_loss)]
                let left = seg.left + each * (i as f32);
                ui.inert_hits.push(HitZone {
                    id: HitId::ThemeSeg(i),
                    rect: D2D_RECT_F {
                        left,
                        top: seg.top - 4.0,
                        right: left + each,
                        bottom: seg.bottom + 4.0,
                    },
                });
            }
            // 由系統高對比控制時，DeskKit 的外觀選擇不生效：不畫任何選中的段（否則看起來像「深色」仍被選取）
            let anim = SEG_NONE;
            if page.colors.high_contrast {
                // 高對比不用半透明：停用的分段控制改以系統的停用色（COLOR_GRAYTEXT）繪製
                draw_segmented_control(
                    page.ctx,
                    page.dwrite(),
                    seg,
                    &THEME_SEG_LABELS,
                    anim,
                    &page.colors.disabled_controls(),
                )?;
                return Ok(y + ROW_H_CAPTION);
            }
            // 停用狀態：整個分段控制以低不透明度呈現，且不加入點擊範圍
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: seg,
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 0.4,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            page.ctx.PushLayer(&raw const params, None);
            let mut owned = params;
            std::mem::ManuallyDrop::drop(&mut owned.geometricMask);
            std::mem::ManuallyDrop::drop(&mut owned.opacityBrush);
            draw_segmented_control(
                page.ctx,
                page.dwrite(),
                seg,
                &THEME_SEG_LABELS,
                anim,
                page.colors,
            )?;
            page.ctx.PopLayer();
            return Ok(y + ROW_H_CAPTION);
        }
        // 每段標籤前留出色點的位置（兩個 en space ≈ 12.5 DIP：8 DIP 色點 + 間距）
        let padded =
            deskkit_common::ui_copy::ACCENT_CHOICE_LABELS.map(|l| format!("\u{2002}\u{2002}{l}"));
        let accent_labels = [padded[0].as_str(), padded[1].as_str()];
        let accent_labels = &accent_labels;
        let accent_title = deskkit_common::ui_copy::LABEL_ACCENT_COLOR;
        let accent_h = page.choice_row_height_captioned(accent_title, "", accent_labels);
        page.card(y, ROW_H + accent_h)?;
        let zones = page.choice_row(y, "外觀", &THEME_SEG_LABELS, ui.theme_seg_x.current, 0.0)?;
        for (i, rect) in zones.into_iter().enumerate() {
            ui.hits.push(HitZone {
                id: HitId::ThemeSeg(i),
                rect,
            });
        }
        // 強調色：跟隨 Windows 強調色，或固定 DeskKit 藍（`FP-23`）
        let y = y + ROW_H;
        page.divider(y)?;
        let zones =
            page.choice_row(y, accent_title, accent_labels, ui.accent_seg_x.current, 0.0)?;
        paint_accent_swatches(page, &zones, accent_labels)?;
        for (i, rect) in zones.into_iter().enumerate() {
            ui.hits.push(HitZone {
                id: HitId::AccentSeg(i),
                rect,
            });
        }
        Ok(y + accent_h)
    }
}

/// 「跟隨系統」色點的顏色：目前的 Windows 強調色經 [`derive_accent_set`] 守門後的填色；依（系統偏好
/// 版本號、深淺色）快取，不在每次繪製時重算。讀不到系統強調色時為 `None`。
///
/// [`derive_accent_set`]: deskkit_common::system_prefs::derive_accent_set
fn system_swatch_fill(dark: bool, card: ColorRgba) -> Option<ColorRgba> {
    use deskkit_common::system_prefs as prefs;
    type SwatchKey = (u64, bool);
    thread_local! {
        static CACHE: Cell<Option<(SwatchKey, Option<ColorRgba>)>> = const { Cell::new(None) };
    }
    let key = (prefs::generation(), dark);
    if let Some((cached, fill)) = CACHE.with(Cell::get) {
        if cached == key {
            return fill;
        }
    }
    let current = prefs::current();
    let fill = prefs::resolve_system_accent(
        true,
        current.system_accent,
        current.system_accent_light,
        dark,
    )
    .map(|accent| prefs::derive_accent_set(accent, card).fill);
    CACHE.with(|c| c.set(Some((key, fill))));
    fill
}

/// 強調色分段前的 8 DIP 色點：「跟隨系統」畫按鈕與選取列實際會用的填色（Windows 強調色經對比度
/// 守門後的顏色，與選「跟隨系統」後看到的一致；讀不到時畫 DeskKit 藍），「DeskKit 藍」畫 `#007AFF`
/// （深色外觀 `#0A84FF`），外加一圈淡髮絲讓淺色點在白底上也有邊界。
unsafe fn paint_accent_swatches(
    page: &PageCtx<'_>,
    zones: &[D2D_RECT_F],
    labels: &[&str],
) -> Result<(), RenderError> {
    use deskkit_common::system_prefs as prefs;
    let dark = page.colors.window_bg.r < 0.5;
    let deskkit_blue = if dark {
        prefs::DESKKIT_BLUE_DARK
    } else {
        prefs::DESKKIT_BLUE_LIGHT
    };
    let system = system_swatch_fill(dark, page.colors.card_bg_opaque()).unwrap_or(deskkit_blue);
    let ring = if dark {
        ColorRgba::new(1.0, 1.0, 1.0, 0.22)
    } else {
        ColorRgba::new(0.0, 0.0, 0.0, 0.16)
    };
    for ((zone, label), color) in zones.iter().zip(labels).zip([system, deskkit_blue]) {
        let text_w = measure_ui_text(page.dwrite(), label, 13.0, 400);
        let center = Vector2 {
            X: f32::midpoint(zone.left, zone.right) - text_w * 0.5 + 4.0,
            Y: f32::midpoint(zone.top, zone.bottom),
        };
        let dot = D2D1_ELLIPSE {
            point: center,
            radiusX: 4.0,
            radiusY: 4.0,
        };
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            let fill = solid(page.ctx, color)?;
            page.ctx.FillEllipse(&raw const dot, &fill);
            let edge = solid(page.ctx, ring)?;
            page.ctx.DrawEllipse(&raw const dot, &edge, 0.5, None);
        }
    }
    Ok(())
}

/// 「啟動」群組：登入時自動啟動。開關狀態一律是宿主從登錄檔讀回的實際值。回傳群組底端的 Y 座標。
unsafe fn paint_autostart_group(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    y: f32,
) -> Result<f32, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let y = page.group_header("啟動", y)?;
        let caption = if ui.autostart.caption.is_empty() {
            AUTOSTART_DEFAULT_CAPTION
        } else {
            ui.autostart.caption.as_str()
        };
        let blocked = ui.autostart.blocked_by_windows;
        let toggle_h = row_height(caption);
        page.card(y, toggle_h + if blocked { ROW_H } else { 0.0 })?;
        // 被 Windows 擋住時開關顯示關閉（登入時實際不會啟動），說明改用警示色
        let caption_color = if blocked {
            page.colors.danger_text
        } else {
            page.colors.text_secondary
        };
        let h = page.toggle_row(
            y,
            "登入時自動啟動",
            caption,
            caption_color,
            ui.toggle_autostart_anim.current,
        )?;
        ui.hits.push(HitZone {
            id: HitId::ToggleAutostart,
            rect: D2D_RECT_F {
                left: page.x0,
                top: y,
                right: page.x1,
                bottom: y + h,
            },
        });
        if !blocked {
            return Ok(y + h);
        }
        // Windows 的啟動設定擋住了 DeskKit：DeskKit 不改寫這個設定，只帶使用者到 Windows 的設定頁
        let y = y + h;
        page.divider(y)?;
        let btn = page.button_right(
            page.x1 - CARD_PAD,
            y + (ROW_H - CONTROL_H) * 0.5,
            CONTROL_H,
            "開啟 Windows 啟動設定",
            ButtonKind::Normal,
            ui.hovered == Some(HitId::OpenStartupSettings),
        )?;
        ui.hits.push(HitZone {
            id: HitId::OpenStartupSettings,
            rect: btn,
        });
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            "在那裡把 DeskKit 切換為「開啟」",
            12.0,
            400,
            D2D_RECT_F {
                left: page.x0 + CARD_PAD,
                top: y,
                right: btn.left - 12.0,
                bottom: y + ROW_H,
            },
            page.colors.text_secondary,
            0,
        )?;
        Ok(y + ROW_H)
    }
}
/// 「安裝小工具」列：標題與「✓ 已安裝並啟用「…」」（勾號為綠色，`FP-33`）。
unsafe fn paint_install_success_label(
    page: &PageCtx<'_>,
    (y, right): (f32, f32),
    message: &str,
    high_contrast: bool,
) -> Result<(), RenderError> {
    let mid = y + ROW_H_CAPTION * 0.5;
    let left = page.x0 + CARD_PAD;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            "安裝小工具",
            13.0,
            400,
            D2D_RECT_F {
                left,
                top: mid - 19.0,
                right,
                bottom: mid,
            },
            page.colors.text_primary,
            0,
        )?;
        update_ui::paint_check_badge(page, left + 6.0, mid + 9.5, high_contrast)?;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            message,
            12.0,
            400,
            D2D_RECT_F {
                left: left + 18.0,
                top: mid + 1.0,
                right,
                bottom: mid + 18.0,
            },
            page.colors.text_secondary,
            0,
        )
    }
}

/// 剛安裝的那一列在 `indices` 中的位置與標示強度（並記下回饋已畫過）。
fn installed_highlight(ui: &mut ManagerUiState, indices: &[usize]) -> Option<(usize, f32)> {
    let feedback = ui.install_feedback.as_ref()?;
    let strength = feedback.strength(Instant::now());
    let n = indices.iter().position(|&i| {
        ui.widgets
            .get(i)
            .is_some_and(|e| e.manifest.widget.id == feedback.widget_id)
    })?;
    if strength <= 0.0 {
        return None;
    }
    if let Some(f) = ui.install_feedback.as_mut() {
        f.painted = true;
    }
    Some((n, strength))
}

/// 「系統」的小工具列（`indices` 為 `ui.widgets` 的索引，依序排在同一張卡片內）。
/// 回傳卡片底端的 Y 座標（加上 `footer_h` 預留給呼叫端在卡片底部繪製的內容）。
#[allow(clippy::too_many_lines)]
unsafe fn paint_installed_rows(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    indices: &[usize],
    mut y: f32,
    footer_h: f32,
) -> Result<f32, RenderError> {
    let list_h: f32 = indices
        .iter()
        .filter_map(|&i| ui.widgets.get(i))
        .map(installed_row_height)
        .sum();
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.card(y, list_h + footer_h)?;
        let chevron_x = page.x1 - CARD_PAD - 3.0;
        let chevron_b = solid(page.ctx, page.colors.text_muted)?;
        let highlight = installed_highlight(ui, indices);
        for (n, &i) in indices.iter().enumerate() {
            let Some(entry) = ui.widgets.get(i) else {
                continue;
            };
            // 剛安裝的那一列：淡淡的強調色底，幾秒後淡出
            if let Some((_, strength)) = highlight.filter(|(hn, _)| *hn == n) {
                {
                    let mut tint = page.colors.accent;
                    tint.a *= 0.14 * strength;
                    let row = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: page.x0 + 4.0,
                            top: y + 2.0,
                            right: page.x1 - 4.0,
                            bottom: y + installed_row_height(entry) - 2.0,
                        },
                        radiusX: 8.0,
                        radiusY: 8.0,
                    };
                    page.ctx
                        .FillRoundedRectangle(&raw const row, &solid(page.ctx, tint)?);
                }
            }
            draw_icon_badge(
                page.ctx,
                page.gpu,
                page.stroke,
                instances::package_icon(&entry.manifest.widget.id),
                D2D_RECT_F {
                    left: page.x0 + CARD_PAD,
                    top: y + 10.0,
                    right: page.x0 + CARD_PAD + 20.0,
                    bottom: y + 30.0,
                },
                page.colors,
                false,
            )?;
            // 列尾：無法顯示時說明原因，否則顯示版本；整列點擊後進入該小工具的設定頁。
            // 載入失敗時改為「移除」「重新安裝…」「重試」與「日誌」按鈕（點擊範圍後加入，優先於整列），
            // 原因寫在名稱下方，指向的就是這一列上的按鈕
            let failed = entry.load_failed && entry.enabled;
            // 安全模式中上次載入後又意外結束的那一個：保持暫停並提醒，提供「仍要載入」與「解除安裝」
            let suspect =
                entry.safe_mode_paused && is_recovery_suspect(ui, &entry.manifest.widget.id);
            let mut row_buttons: Vec<HitZone> = Vec::new();
            let mut trailing_right = chevron_x - 14.0;
            if suspect {
                // 列仍可點擊進入設定頁：按鈕排在 chevron 左側
                let mut right = chevron_x - 14.0;
                for (id, label, kind) in [
                    (
                        HitId::WidgetUninstall(i),
                        deskkit_common::ui_copy::LABEL_UNINSTALL,
                        ButtonKind::Destructive,
                    ),
                    (HitId::RetryWidget(i), "仍要載入", ButtonKind::Normal),
                ] {
                    let hovered = ui.hovered.as_ref() == Some(&id);
                    let rect = page.button_right(right, y, ROW_H, label, kind, hovered)?;
                    right = rect.left - 8.0;
                    row_buttons.push(HitZone { id, rect });
                }
                trailing_right = right - 2.0;
            } else if failed {
                let mut right = page.x1 - CARD_PAD;
                for (id, label, kind) in [
                    (
                        HitId::WidgetUninstall(i),
                        deskkit_common::ui_copy::LABEL_UNINSTALL,
                        ButtonKind::Destructive,
                    ),
                    (
                        HitId::ReinstallWidget(i),
                        deskkit_common::ui_copy::LABEL_REINSTALL,
                        ButtonKind::Normal,
                    ),
                    (HitId::RetryWidget(i), "重試", ButtonKind::Normal),
                    (HitId::OpenLogFolder, "日誌", ButtonKind::Normal),
                ] {
                    let hovered = ui.hovered.as_ref() == Some(&id);
                    let rect = page.button_right(right, y, ROW_H, label, kind, hovered)?;
                    right = rect.left - 8.0;
                    row_buttons.push(HitZone { id, rect });
                }
                trailing_right = right - 2.0;
            } else if entry.safe_mode_paused && entry.enabled {
                // 安全模式：逐一載入第三方小工具（找出造成意外結束的那一個）
                let id = HitId::RetryWidget(i);
                let hovered = ui.hovered.as_ref() == Some(&id);
                // 列仍可點擊進入設定頁：按鈕放在 chevron 左側，保留導覽提示
                let rect = page.button_right(
                    chevron_x - 14.0,
                    y,
                    ROW_H,
                    "載入",
                    ButtonKind::Normal,
                    hovered,
                )?;
                trailing_right = rect.left - 10.0;
                row_buttons.push(HitZone { id, rect });
            }
            let note = entry.status_note.as_deref().filter(|_| entry.enabled);
            let (trailing, trailing_color) = match note {
                Some(_) if failed => ("載入失敗".to_string(), page.colors.danger_text),
                // 提醒用橘色（紅色只留給「解除安裝」這個破壞性動作）
                _ if suspect => (
                    "可能導致意外結束".to_string(),
                    recovery_badge_color(page.colors),
                ),
                // 安全模式暫停是刻意的狀態，不是錯誤：用次要文字色（組名已說明是安全模式）
                _ if entry.safe_mode_paused && entry.enabled => {
                    ("已暫停".to_string(), page.colors.text_secondary)
                }
                Some(note) => (note.to_string(), page.colors.danger_text),
                None => (
                    entry.manifest.widget.version.to_string(),
                    page.colors.text_secondary,
                ),
            };
            let name_w = measure_ui_text(page.dwrite(), &entry.manifest.widget.name, 13.0, 500);
            let name_left = page.x0 + CARD_PAD + 30.0;
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                &entry.manifest.widget.name,
                13.0,
                500,
                D2D_RECT_F {
                    left: name_left,
                    top: y,
                    right: trailing_right - 2.0,
                    bottom: y + ROW_H,
                },
                page.colors.text_primary,
                0,
            )?;
            let row_h = installed_row_height(entry);
            if failed {
                // 載入失敗的白話原因（不受信任、版本不相容、檔案損毀…）顯示在名稱下方，最多兩行
                if let Some(reason) = note {
                    draw_ui_paragraph(
                        page.ctx,
                        page.dwrite(),
                        reason,
                        12.0,
                        D2D_RECT_F {
                            left: name_left,
                            top: y + ROW_H - 8.0,
                            right: page.x1 - CARD_PAD,
                            bottom: y + row_h - 6.0,
                        },
                        page.colors.text_secondary,
                    )?;
                }
            }
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                &trailing,
                13.0,
                400,
                D2D_RECT_F {
                    left: name_left + name_w + 16.0,
                    top: y,
                    right: trailing_right,
                    bottom: y + ROW_H,
                },
                trailing_color,
                2,
            )?;
            if !failed {
                let mid = y + ROW_H * 0.5;
                for dir in [-1.0_f32, 1.0] {
                    page.ctx.DrawLine(
                        Vector2 {
                            X: chevron_x - 4.0,
                            Y: mid + 4.0 * dir,
                        },
                        Vector2 {
                            X: chevron_x,
                            Y: mid,
                        },
                        &chevron_b,
                        1.4,
                        page.stroke,
                    );
                }
            }
            ui.hits.push(HitZone {
                id: HitId::NavTab(MANAGER_FIRST_WIDGET_TAB + i),
                rect: D2D_RECT_F {
                    left: page.x0,
                    top: y,
                    right: page.x1,
                    bottom: y + row_h,
                },
            });
            ui.hits.extend(row_buttons);
            y += row_h;
            if n + 1 < indices.len() {
                // 標示中的那一列上下的分隔線跟著淡出（不切過圓角底色）
                let mut hairline = page.colors.hairline;
                if let Some((hn, strength)) = highlight {
                    if hn == n || hn == n + 1 {
                        hairline.a *= 1.0 - strength;
                    }
                }
                let hb = solid(page.ctx, hairline)?;
                page.ctx.DrawLine(
                    Vector2 {
                        X: name_left,
                        Y: y - 0.5,
                    },
                    Vector2 {
                        X: page.x1 - CARD_PAD,
                        Y: y - 0.5,
                    },
                    &hb,
                    1.0,
                    None,
                );
            }
        }
    }
    Ok(y)
}

/// 安全模式的「已暫停（N）」群組：被暫停的第三方小工具各自可「載入」，卡片底部說明內建小工具
/// 照常運作，並提供「全部載入並結束安全模式」。回傳下一個區塊的 Y 座標（已含群組間距）。
unsafe fn paint_paused_group(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    paused: &[usize],
    y: f32,
) -> Result<f32, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let y = page.group_header(&format!("已暫停（{}）", paused.len()), y)?;
        let rows_bottom = paint_installed_rows(page, ui, paused, y, ROW_H_CAPTION)?;
        page.divider(rows_bottom)?;
        // 可疑的小工具已找出時只載入其餘的（避免一鍵重現當機）；否則全部載入並結束安全模式
        let suspect_listed = paused
            .iter()
            .filter_map(|&i| ui.widgets.get(i))
            .any(|e| is_recovery_suspect(ui, &e.manifest.widget.id));
        let (id, label, title, caption) = if suspect_listed {
            (
                HitId::RecoveryLoadOthers,
                "載入其餘",
                "載入其餘小工具",
                "可能導致意外結束的小工具會維持暫停",
            )
        } else {
            (
                HitId::RecoveryExitSafeMode,
                "全部載入",
                "結束安全模式",
                "載入所有暫停的小工具；10 分鐘內若再意外結束會自動回到安全模式",
            )
        };
        let btn = page.button_right(
            page.x1 - CARD_PAD,
            rows_bottom,
            ROW_H_CAPTION,
            label,
            ButtonKind::Normal,
            ui.hovered.as_ref() == Some(&id),
        )?;
        ui.hits.push(HitZone { id, rect: btn });
        page.row_label(
            rows_bottom,
            ROW_H_CAPTION,
            btn.left - 12.0,
            title,
            caption,
            page.colors.text_secondary,
        )?;
        Ok(rows_bottom + ROW_H_CAPTION + GROUP_GAP)
    }
}

/// 安全模式中，這個小工具是否就是上次載入後又意外結束的那一個。
fn is_recovery_suspect(ui: &ManagerUiState, widget_id: &str) -> bool {
    matches!(
        &ui.recovery_notice,
        Some(ManagerRecoveryNotice::SafeMode { suspect: Some(id), .. }) if id == widget_id
    )
}

/// 分頁 2（「系統」）：軟體更新、通知／情境／堆疊（可收合）、套件安裝與已安裝清單、診斷與關於。
/// 回傳內容底端的 Y 座標。
#[allow(clippy::too_many_lines)]
unsafe fn paint_tab_packages_and_health(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
) -> Result<f32, RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let mut y = page.header(SYS_NAV_LABELS[MANAGER_TAB_PACKAGES], 0.0, ui)?;

        // 安全模式（`FP-18`）：被暫停的第三方小工具集中在頁首一組，逐一載入或全部載入並結束安全模式
        let paused = paused_package_rows(&ui.widgets, |_| true);
        if !paused.is_empty() {
            y = paint_paused_group(page, ui, &paused, y)?;
        }

        // 軟體更新（`FP-24`）：狀態列與「自動檢查更新」
        if ui.scroll_to_updates {
            // 系統匣「檢查更新…」或點擊更新通知：把這張卡片捲到內容頂端附近
            ui.scroll_to_updates = false;
            let target = (ui.content_scroll.current + y - GROUP_SCROLL_TOP).max(0.0);
            ui.content_scroll.set(target);
            ui.animating = true;
        }
        y = page.group_header(deskkit_common::ui_copy::UPDATE_TITLE, y)?;
        let card_h = update_ui::update_card_height(page, ui);
        page.card(y, card_h)?;
        y = update_ui::paint_update_rows(page, ui, y)?;
        y += GROUP_GAP;

        y = update_rate_ui::paint_row(page, ui, y)?;

        // 通知、情境、堆疊：可收合群組（漸進式揭露，預設收合；復原提示為浮動膠囊不受收合影響）
        y = notify_ui::paint_notify_group(page, ui, y)?;
        y = scene_ui::paint_scenes_group(page, ui, y)?;
        y = stack_ui::paint_stacks_group(page, ui, y)?;

        // 安裝（背景工作進行中時，按鈕位置改為轉圈，說明列顯示進度）
        let busy = ui.busy_task.is_some();
        page.card(y, ROW_H_CAPTION)?;
        let file_btn = if busy {
            // 處理中：轉圈取代停用的按鈕；螢幕閱讀器仍讀得到「已停用」的按鈕
            let size = update_ui::SPINNER_SIZE;
            let rect = D2D_RECT_F {
                left: page.x1 - CARD_PAD - size,
                top: y + (ROW_H_CAPTION - size) * 0.5,
                right: page.x1 - CARD_PAD,
                bottom: y + f32::midpoint(ROW_H_CAPTION, size),
            };
            update_ui::paint_spinner(page, ui, rect, y..y + ROW_H_CAPTION)?;
            ui.inert_hits.push(HitZone {
                id: HitId::BtnInstallPackageFile,
                rect,
            });
            rect
        } else {
            // 「安裝套件檔…」（`.dkwidget`，`FP-33`）是預設按鈕
            let rect = page.button_right(
                page.x1 - CARD_PAD,
                y,
                ROW_H_CAPTION,
                INSTALL_FILE_BUTTON_LABEL,
                ButtonKind::Primary,
                ui.hovered == Some(HitId::BtnInstallPackageFile),
            )?;
            ui.hits.push(HitZone {
                id: HitId::BtnInstallPackageFile,
                rect,
            });
            rect
        };
        // 「選擇資料夾…」（開發者與解開的套件）降為文字按鈕，放在預設按鈕左側；處理中時不顯示
        let mut label_right = file_btn.left - 12.0;
        if !busy {
            let inst_btn = page.text_button_right(
                file_btn.left - 14.0,
                (y, ROW_H_CAPTION),
                INSTALL_BUTTON_LABEL,
                (ui.hovered == Some(HitId::BtnInstallPackage), 6.0),
            )?;
            ui.hits.push(HitZone {
                id: HitId::BtnInstallPackage,
                rect: inst_btn,
            });
            label_right = inst_btn.left - 12.0;
        }
        let feedback = ui
            .install_feedback
            .as_ref()
            .filter(|_| !busy)
            .map(|f| f.message.clone());
        if let Some(message) = feedback {
            if let Some(f) = ui.install_feedback.as_mut() {
                f.painted = true;
            }
            paint_install_success_label(page, (y, label_right), &message, ui.system_high_contrast)?;
        } else {
            page.row_label(
                y,
                ROW_H_CAPTION,
                label_right,
                "安裝小工具",
                ui.busy_task.as_deref().unwrap_or(INSTALL_CAPTION),
                page.colors.text_secondary,
            )?;
        }
        y += ROW_H_CAPTION + GROUP_GAP;

        // 自訂類別管理（置於「已安裝」清單上方，無須捲過 20+ 套件即可即時新增／改名／刪除）
        y = paint_custom_categories_card(page, ui, y)?;

        // 已安裝（安全模式暫停的第三方小工具另成一組，排在頁首，見上方）
        // 每個套件只列一次（同一小工具的其他實例在側邊欄各自有設定頁，`FP-30`）
        let installed: Vec<usize> = (0..ui.widgets.len())
            .filter(|i| {
                !paused.contains(i)
                    && ui
                        .widgets
                        .get(*i)
                        .is_some_and(ManagerWidgetEntry::is_primary_instance)
            })
            .collect();
        if !installed.is_empty() {
            y = page.collapsible_header("已安裝", CollapsibleGroup::Installed, y, ui)?;
            if !ui.collapsed.collapsed(CollapsibleGroup::Installed) {
                y = paint_installed_rows(page, ui, &installed, y, 0.0)?;
            }
            y += GROUP_GAP;
        }

        // 診斷
        y = page.group_header("診斷", y)?;
        page.card(y, INFO_ROW_H * 2.0 + ROW_H_CAPTION)?;
        page.value_row(y, "執行狀態", &friendly_health_summary(&ui.health_summary))?;
        y += INFO_ROW_H;
        page.divider(y)?;
        page.value_row(y, "無線裝置電量", &ui.wireless_summary)?;
        y += INFO_ROW_H;
        page.divider(y)?;
        let export_btn = page.button_right(
            page.x1 - CARD_PAD,
            y,
            ROW_H_CAPTION,
            if busy { "處理中…" } else { "匯出…" },
            ButtonKind::Normal,
            !busy && ui.hovered == Some(HitId::BtnExportDiagnostics),
        )?;
        let export_zone = HitZone {
            id: HitId::BtnExportDiagnostics,
            rect: export_btn,
        };
        if busy {
            ui.inert_hits.push(export_zone);
        } else {
            ui.hits.push(export_zone);
        }
        page.row_label(
            y,
            ROW_H_CAPTION,
            export_btn.left - 12.0,
            "診斷包",
            DIAGNOSTICS_CAPTION,
            page.colors.text_secondary,
        )?;
        y += ROW_H_CAPTION + GROUP_GAP;

        // 關於 DeskKit（FP-24：版本、開源授權與日誌捷徑）
        y = page.group_header("關於 DeskKit", y)?;
        page.card(y, INFO_ROW_H + ROW_H_CAPTION)?;
        let version = ui.about_version.as_deref().unwrap_or(HOST_VERSION);
        page.value_row(y, "版本", &format!("v{version} · Apache-2.0 開源"))?;
        y += INFO_ROW_H;
        page.divider(y)?;
        let log_btn = page.button_right(
            page.x1 - CARD_PAD,
            y,
            ROW_H_CAPTION,
            "開啟日誌資料夾",
            ButtonKind::Normal,
            ui.hovered == Some(HitId::OpenLogFolder),
        )?;
        ui.hits.push(HitZone {
            id: HitId::OpenLogFolder,
            rect: log_btn,
        });
        page.row_label(
            y,
            ROW_H_CAPTION,
            log_btn.left - 12.0,
            "原生 Rust + Direct2D 桌面小工具",
            "零 WebView2 常駐渲染 · WebAssembly 沙盒外掛架構",
            page.colors.text_secondary,
        )?;
        y += ROW_H_CAPTION;
        Ok(y)
    }
}

/// 繪製「系統」頂端的「自訂類別」管理卡片（支援新增、重新命名與刪除，無須捲過已安裝清單）。
unsafe fn paint_custom_categories_card(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    mut y: f32,
) -> Result<f32, RenderError> {
    if ui.custom_categories.is_empty() {
        return Ok(y);
    }
    let cats = ui.custom_categories.clone();
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        y = page.collapsible_header("自訂類別", CollapsibleGroup::Categories, y, ui)?;
        if ui.collapsed.collapsed(CollapsibleGroup::Categories) {
            return Ok(y + GROUP_GAP);
        }
        #[allow(clippy::cast_precision_loss)]
        let cat_card_h = ((cats.len() + 1) as f32) * ROW_H;
        page.card(y, cat_card_h)?;
        for (idx, cat) in cats.iter().enumerate() {
            if idx > 0 {
                page.divider(y)?;
            }
            paint_custom_category_row(page, ui, cat, y)?;
            y += ROW_H;
        }
        page.divider(y)?;
        let add_btn = page.button_right(
            page.x1 - CARD_PAD,
            y,
            ROW_H,
            "+ 新增類別",
            ButtonKind::Normal,
            ui.hovered == Some(HitId::GalleryAddCategory),
        )?;
        ui.hits.push(HitZone {
            id: HitId::GalleryAddCategory,
            rect: add_btn,
        });
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            "新增自訂分類標籤",
            13.0,
            400,
            D2D_RECT_F {
                left: page.x0 + CARD_PAD,
                top: y,
                right: (add_btn.left - 12.0).max(page.x0 + CARD_PAD + 60.0),
                bottom: y + ROW_H,
            },
            page.colors.text_secondary,
            0,
        )?;
        y += ROW_H + GROUP_GAP;
        Ok(y)
    }
}

/// 繪製單一自訂類別列（色點、名稱與套用計數、重新命名與刪除按鈕）。
unsafe fn paint_custom_category_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    cat: &CustomCategory,
    y: f32,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let del_id = HitId::DeleteCustomCategory(cat.id.clone());
        let del_btn = page.button_right(
            page.x1 - CARD_PAD,
            y,
            ROW_H,
            "刪除",
            ButtonKind::Destructive,
            ui.hovered.as_ref() == Some(&del_id),
        )?;
        ui.hits.push(HitZone {
            id: del_id,
            rect: del_btn,
        });
        let ren_id = HitId::RenameCustomCategory(cat.id.clone());
        let ren_btn = page.button_right(
            del_btn.left - 8.0,
            y,
            ROW_H,
            "重新命名…",
            ButtonKind::Normal,
            ui.hovered.as_ref() == Some(&ren_id),
        )?;
        ui.hits.push(HitZone {
            id: ren_id,
            rect: ren_btn,
        });
        let dot_col = if page.colors.high_contrast {
            page.colors.accent
        } else {
            hsl_to_rgba(f32::from(cat.color_hue), 0.78, 0.56, 1.0)
        };
        let dot = D2D1_ELLIPSE {
            point: Vector2 {
                X: page.x0 + CARD_PAD + 5.0,
                Y: y + ROW_H * 0.5,
            },
            radiusX: 4.0,
            radiusY: 4.0,
        };
        page.ctx
            .FillEllipse(&raw const dot, &solid(page.ctx, dot_col)?);
        let count = ui
            .widgets
            .iter()
            .filter(|w| w.category_id == cat.id)
            .count();
        let label = format!("{}（{count}）", cat.name);
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &label,
            13.0,
            400,
            D2D_RECT_F {
                left: page.x0 + CARD_PAD + 16.0,
                top: y,
                right: (ren_btn.left - 12.0).max(page.x0 + CARD_PAD + 40.0),
                bottom: y + ROW_H,
            },
            page.colors.text_primary,
            0,
        )?;
        Ok(())
    }
}

/// 分頁 `MANAGER_FIRST_WIDGET_TAB + i`：單一小工具的設定頁（完全由其 `manifest.toml` 生成）。回傳內容底端的 Y 座標。
#[allow(clippy::too_many_lines)]
unsafe fn paint_tab_widget_detail(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
) -> Result<f32, RenderError> {
    let Some(entry) = ui.widgets.get(w_idx).cloned() else {
        return Ok(page.top);
    };
    let manifest = &entry.manifest;
    let colors = page.colors;

    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let mut y = page.header(&instances::row_name(&entry), INFO_BUTTON_RESERVE, ui)?;

        // 標題列「ⓘ」：套件資訊 Popover 觸鈕（取代原底部「關於」卡片，內容不丟）。
        // 右緣與標題列同一鉗制（避開視窗控制項保留區與「復原」按鈕）
        let mut info_right =
            (page.x1 - CARD_PAD).min(ui.window_width_dip - CAPTION_CONTROLS_RESERVE_DIP);
        if active_undo_hit(ui).is_some() && !use_floating_toast(ui) {
            info_right -= button_width(page.dwrite(), "復原") + 10.0;
        }
        {
            let cx = info_right - 10.0;
            let cy = page.top + 12.0;
            let ellipse = D2D1_ELLIPSE {
                point: Vector2 { X: cx, Y: cy },
                radiusX: 7.0,
                radiusY: 7.0,
            };
            // SAFETY: 呼叫端確保位於有效繪製階段。
            page.ctx.DrawEllipse(
                &raw const ellipse,
                &solid(page.ctx, colors.text_muted)?,
                1.0,
                None,
            );
            let i_w = measure_ui_text(page.dwrite(), "i", 12.0, 600);
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                "i",
                12.0,
                600,
                D2D_RECT_F {
                    left: cx - i_w * 0.5,
                    top: cy - 8.0,
                    right: cx + i_w * 0.5,
                    bottom: cy + 8.0,
                },
                colors.text_muted,
                0,
            )?;
            ui.hits.push(HitZone {
                id: HitId::WidgetInfoToggle(w_idx),
                rect: D2D_RECT_F {
                    left: info_right - 22.0,
                    top: page.top,
                    right: info_right + 2.0,
                    bottom: page.top + 24.0,
                },
            });
        }

        // 有裝置等著使用者開啟讀取：放在最上面，從卡片點進來一眼就看到
        y = device_notes::paint_waiting(page, ui, w_idx, y)?;
        y = device_notes::paint_receiver(page, ui, w_idx, y)?;

        // 預覽：目前尺寸與設定的實際外觀（與小工具庫共用縮圖管線與快取）
        y = gallery_paint::paint_detail_preview(page, ui, w_idx, y)? + GROUP_GAP;

        // 卡片 A：緊接在預覽下方的「顯示內容」與尺寸（按一下就換，預覽跟著變），最後是這一個小工具的
        // 狀態與動作（複製、移除或加入）
        let state = instances::instance_state(ui, &entry);
        let caption = instances::state_caption(state, &entry);
        let sizes = &manifest.widget.sizes;
        let size_h = if sizes.is_empty() { 0.0 } else { ROW_H_CAPTION };
        let state_h = instances::state_row_height(page, &caption);
        let form = visible_form(ui, &entry);
        let mode_rows = page.field_rows(ui, w_idx, &entry.config_values, form.mode.as_slice());
        let mode_h: f32 = mode_rows.iter().map(|r| r.height).sum();
        page.card(y, state_h + mode_h + size_h)?;
        for row in &mode_rows {
            paint_config_row(page, ui, w_idx, &entry.config_values, row, y)?;
            y += row.height;
            page.divider(y)?;
        }
        if !sizes.is_empty() {
            let right = page.x1 - CARD_PAD;
            let left = right - size_picker::width(sizes);
            let current = entry.selected_size;
            page.row_label(
                y,
                size_h,
                left - 12.0,
                "尺寸",
                gallery::size_name(current),
                colors.text_secondary,
            )?;
            let top = y + (size_h - CONTROL_H) * 0.5;
            let area = crate::focus::FocusRect::new(left, top, right, top + CONTROL_H);
            let place = size_picker::layout(area, sizes, current);
            size_picker::paint(
                page,
                ui,
                &place,
                current,
                |level| HitId::WidgetSizeLevel(w_idx, level),
                |size| {
                    let at = sizes.iter().position(|s| *s == size);
                    HitId::WidgetSizeSeg(w_idx, at.unwrap_or(0))
                },
            )?;
            y += size_h;
            page.divider(y)?;
        }
        instances::paint_state_row(page, ui, w_idx, y, (state, &caption))?;
        y += state_h + GROUP_GAP;

        // 帳號：目錄裡的官方小工具顯示已連結的帳號清單；其他小工具的帳號分組就是一張設定卡片
        if let Some(group) = accounts::group_of(&entry) {
            y = accounts::paint_accounts(page, ui, w_idx, &entry, group, y)?;
        } else if deskkit_common::account_services::group_for(manifest).is_none() {
            let account_fields: Vec<&WidgetConfigField> = manifest
                .config
                .iter()
                .filter(|f| {
                    f.group == ACCOUNT_GROUP
                        && field_visible_when(manifest, &entry.config_values, f)
                })
                .collect();
            if !account_fields.is_empty() {
                y = page.group_header("帳號", y)?;
                let rows = (account_fields.as_slice(), None);
                y = paint_field_card(page, ui, w_idx, &entry.config_values, rows, y)? + GROUP_GAP;
            }
        }

        // 家庭：裝置與場景清單
        if home_ui::is_home(&entry) {
            y = home_ui::paint_home(page, ui, w_idx, &entry, y)?;
        }

        // 小工具自己的設定：常用的依 `group` 分卡（宣告順序），較少用的收在下方「進階設定」。
        // `visible_when` 未成立的欄位不繪製，但值保留在 `config_values`（隱藏 ≠ 刪除，規格 C），
        // 條件再次成立時原選擇會回來
        //
        // 只有一個動作時不另開一張卡片：接在最後一組設定的最後一列
        let shown_actions = visible_actions(manifest, &entry.config_values);
        let lone_action = match shown_actions.as_slice() {
            [only] if !form.basic.is_empty() => Some(*only),
            _ => None,
        };
        for (i, section) in form.basic.iter().enumerate() {
            // 標題只用來區分多組設定；只有一組或沒有宣告分組時不需要
            if form.basic.len() > 1 && !section.title.is_empty() {
                y = page.group_header(section.title, y)?;
            }
            let action = lone_action.filter(|_| i + 1 == form.basic.len());
            let rows = (section.fields.as_slice(), action);
            y = paint_field_card(page, ui, w_idx, &entry.config_values, rows, y)? + GROUP_GAP;
        }
        // 卡片上的快速切換只改變執行期狀態、不寫回設定：在設定卡片下方說明兩者可能不同
        let changed_labels: Vec<&str> = manifest
            .config
            .iter()
            .filter(|f| entry.card_changed_settings.contains(&f.key))
            .map(|f| f.label.as_str())
            .collect();
        if let Some(note) = card_changed_settings_note(&changed_labels) {
            y -= GROUP_GAP;
            draw_ui_text_in(
                page.ctx,
                page.dwrite(),
                &note,
                TextStyle {
                    size: 11.0,
                    weight: 400,
                    align: 0,
                    wrap: true,
                    top: false,
                },
                D2D_RECT_F {
                    left: page.x0 + CARD_PAD,
                    top: y + 6.0,
                    right: page.x1 - CARD_PAD,
                    bottom: y + 6.0 + 32.0,
                },
                colors.text_secondary,
            )?;
            y += 38.0 + GROUP_GAP;
        }

        // 卡片 C：小工具自己的動作（依 `[[actions]]` 生成；一列一個，名稱在左、按鈕在右）。
        // 只是快速切換某個設定的動作（`mirrors_setting`）不重複列出：上方已經有那個設定
        if lone_action.is_none() && !shown_actions.is_empty() {
            if shown_actions.len() > 1 {
                y = page.group_header("動作", y)?;
            }
            #[allow(clippy::cast_precision_loss)]
            let card_h = ROW_H * (shown_actions.len() as f32);
            page.card(y, card_h)?;
            for (row, &action) in shown_actions.iter().enumerate() {
                paint_action_row(page, ui, w_idx, action, y)?;
                y += ROW_H;
                if row + 1 < shown_actions.len() {
                    page.divider(y)?;
                }
            }
            y += GROUP_GAP;
        }

        y = device_notes::paint_unread(page, ui, w_idx, y)?;

        // 較少用的設定預設收合（漸進式揭露）：「進階設定」與「外觀與字型」。
        // 原「關於」卡片內容移至此頁標題列的 ⓘ Popover（見 paint_info_popover），內容不丟
        let advanced_open = ui.advanced_open.contains(&entry.instance_key);
        let appearance_row = DisclosureRow {
            title: "外觀與字型",
            status: appearance_status(
                entry.tone_override.is_some() || entry.font_override.is_some(),
            )
            .to_string(),
            open: ui.disclosed.contains(&w_idx),
            hit: HitId::WidgetAppearanceToggle(w_idx),
        };
        if form.advanced.is_empty() {
            page.card(y, ROW_H)?;
        } else {
            let row = DisclosureRow {
                title: "進階設定",
                status: advanced_status(&form.advanced, &entry.config_values),
                open: advanced_open,
                hit: HitId::WidgetAdvancedToggle(w_idx),
            };
            if advanced_open {
                // 項目少或只有一組：全部接在這一列下面。項目多：沒有分組的接在下面，有分組的各自成卡
                let single_card = form.advanced.len() == 1
                    || form.advanced.iter().map(|s| s.fields.len()).sum::<usize>()
                        <= ADVANCED_INLINE_MAX;
                let (inline, grouped): (Vec<_>, Vec<_>) = form
                    .advanced
                    .iter()
                    .partition(|s| single_card || s.title.is_empty());
                let fields: Vec<&WidgetConfigField> = inline
                    .iter()
                    .flat_map(|s| s.fields.iter().copied())
                    .collect();
                let rows = page.field_rows(ui, w_idx, &entry.config_values, &fields);
                page.card(y, ROW_H + rows.iter().map(|r| r.height).sum::<f32>())?;
                paint_disclosure_row(page, ui, row, y)?;
                y += ROW_H;
                for row in &rows {
                    page.divider(y)?;
                    paint_config_row(page, ui, w_idx, &entry.config_values, row, y)?;
                    y += row.height;
                }
                y += GROUP_GAP;
                for section in grouped {
                    y = page.group_header(section.title, y)?;
                    let rows = (section.fields.as_slice(), None);
                    y = paint_field_card(page, ui, w_idx, &entry.config_values, rows, y)?
                        + GROUP_GAP;
                }
                page.card(y, ROW_H)?;
            } else {
                page.card(y, ROW_H * 2.0)?;
                paint_disclosure_row(page, ui, row, y)?;
                y += ROW_H;
                page.divider(y)?;
            }
        }
        let appearance_open = appearance_row.open;
        paint_disclosure_row(page, ui, appearance_row, y)?;
        y += ROW_H;
        if appearance_open {
            y = tone_ui::paint_widget_appearance_body(page, ui, w_idx, y + 10.0)?;
        }

        // 破壞性動作放在最底、靠右，與資訊卡片分開。解除安裝會移除整個小工具，只放在第一個實例的
        // 頁面（`FP-30`）；移除單一個在頁面開頭
        let mut bottom = y;
        if entry.is_primary_instance() {
            y += GROUP_GAP;
            let hit = HitId::WidgetUninstall(w_idx);
            let rect = page.button_right(
                page.x1,
                y,
                CONTROL_H,
                deskkit_common::ui_copy::LABEL_UNINSTALL_WIDGET,
                ButtonKind::Destructive,
                ui.hovered.as_ref() == Some(&hit),
            )?;
            ui.hits.push(HitZone { id: hit, rect });
            bottom = y + CONTROL_H;
        }
        // 套件資訊 Popover（標題列「ⓘ」）：最後繪製——其 hit zone 在其他所有 zone 之後推入，
        // 而 hit 解析取 rect 內最後推入的 zone，因此 Popover 與其Dismiss 區域優先
        if ui.info_popover == Some(w_idx) {
            paint_info_popover(page, ui, w_idx, &entry, manifest, bottom + 16.0)?;
        }
        Ok(bottom)
    }
}

/// 判斷設定欄位是否依其 `visible_when` 條件可見（規格 C）。
///
/// 可見性只影響繪製：欄位的值恆留在 `config_values`（隱藏 ≠ 刪除），條件再次成立時
/// 原選擇會直接回來。無條件時恆為可見；條件鍵沒有目前值時回退到該欄位的預設值。
fn field_visible_when(
    manifest: &WidgetManifest,
    values: &BTreeMap<String, String>,
    field: &WidgetConfigField,
) -> bool {
    deskkit_common::is_config_field_visible(&manifest.config, values, field)
}

/// 整合型帳號欄位的分組名稱（`[[config]] group`）。
const ACCOUNT_GROUP: &str = "account";

/// 「進階設定」不超過這個數量時不分組，全部放在同一張卡片。
const ADVANCED_INLINE_MAX: usize = 3;

/// 「外觀與字型」列右側的狀態（規格 B）：已有色調或字型覆寫時為「自訂」，否則「跟隨全域」。
#[must_use]
const fn appearance_status(overridden: bool) -> &'static str {
    if overridden { "自訂" } else { "跟隨全域" }
}

/// 「進階設定」列右側的狀態：有幾項和預設值不同（收合時也看得出來）；全部是預設值時為空字串。
fn advanced_status(sections: &[FormSection<'_>], values: &BTreeMap<String, String>) -> String {
    let changed = sections
        .iter()
        .flat_map(|s| &s.fields)
        .filter(|f| values.get(&f.key).is_some_and(|v| *v != f.default))
        .count();
    if changed == 0 {
        String::new()
    } else {
        format!("已自訂 {changed} 項")
    }
}

/// 設定頁的一組欄位（一張卡片）；`title` 為宣告的 `group`，空字串 = 沒有分組。
#[derive(Debug, Clone, PartialEq)]
struct FormSection<'a> {
    title: &'a str,
    fields: Vec<&'a WidgetConfigField>,
}

/// 設定頁要顯示的欄位：隱藏的（`visible_when`）與只剩一個選項的都已排除，不含帳號分組。
#[derive(Debug, Clone, PartialEq)]
struct FormSections<'a> {
    /// `mode` 設定：決定卡片顯示什麼，與「尺寸」放在同一張卡片
    mode: Option<&'a WidgetConfigField>,
    /// 常用設定
    basic: Vec<FormSection<'a>>,
    /// 較少用的設定（`tier = "advanced"`）
    advanced: Vec<FormSection<'a>>,
}

/// 依宣告順序把欄位分到各組；同名分組即使不相鄰也合併成一張卡片。
fn form_sections<'a>(
    manifest: &'a WidgetManifest,
    values: &BTreeMap<String, String>,
) -> FormSections<'a> {
    let mut form = FormSections {
        mode: None,
        basic: Vec::new(),
        advanced: Vec::new(),
    };
    for field in &manifest.config {
        if field.group == ACCOUNT_GROUP
            || field.tier == ConfigTier::Internal
            || !field_visible_when(manifest, values, field)
        {
            continue;
        }
        let is_choice = field.field_type == ConfigFieldType::Choice;
        if is_choice && listed_options(field, field_value(field, values)).len() < 2 {
            // 只剩一個選項：沒有東西可選
            continue;
        }
        let basic = field.tier == ConfigTier::Basic;
        if is_choice && basic && field.key == "mode" {
            form.mode = Some(field);
            continue;
        }
        let sections = if basic {
            &mut form.basic
        } else {
            &mut form.advanced
        };
        match sections.iter_mut().find(|s| s.title == field.group) {
            Some(section) => section.fields.push(field),
            None => sections.push(FormSection {
                title: &field.group,
                fields: vec![field],
            }),
        }
    }
    form
}

/// 設定頁實際要顯示的欄位：[`form_sections`] 再去掉沒有服務可選的「選服務」設定。
fn visible_form<'a>(ui: &ManagerUiState, entry: &'a ManagerWidgetEntry) -> FormSections<'a> {
    let mut form = form_sections(&entry.manifest, &entry.config_values);
    for sections in [&mut form.basic, &mut form.advanced] {
        for section in sections.iter_mut() {
            section.fields.retain(|field| {
                accounts::service_options(ui, entry, field).is_none_or(|listed| listed.len() > 1)
            });
        }
        sections.retain(|section| !section.fields.is_empty());
    }
    form
}

/// 欄位目前的值（沒有儲存值時為預設值）。
fn field_value<'a>(field: &'a WidgetConfigField, values: &'a BTreeMap<String, String>) -> &'a str {
    values
        .get(&field.key)
        .map_or(field.default.as_str(), String::as_str)
}

/// 要列出的選項（`field.options` 的索引）：舊選項（`legacy`）只在它就是目前的值時列出。
fn listed_options(field: &WidgetConfigField, current: &str) -> Vec<usize> {
    field
        .options
        .iter()
        .enumerate()
        .filter(|(_, o)| !o.legacy || o.value == current)
        .map(|(i, _)| i)
        .collect()
}

/// 目前選取的選項索引；值不在選項中時為預設值，再沒有則為第一項。
fn current_option(field: &WidgetConfigField, current: &str) -> usize {
    let find = |value: &str| field.options.iter().position(|o| o.value == value);
    find(current).or_else(|| find(&field.default)).unwrap_or(0)
}

/// 目前的值在分段控制中是第幾段（只計入列出的選項）。
#[allow(clippy::cast_precision_loss)]
fn choice_segment(field: &WidgetConfigField, current: &str) -> f32 {
    let selected = current_option(field, current);
    listed_options(field, current)
        .iter()
        .position(|&i| i == selected)
        .unwrap_or(0) as f32
}

/// 以圖磚呈現：宣告為 `tiles`，而且列出的選項至少有一個認得的圖片（全部不認得時改用一般選項控制）。
fn uses_tiles(field: &WidgetConfigField, current: &str) -> bool {
    field.presentation == Some(ConfigPresentation::Tiles)
        && option_pictures(field, &listed_options(field, current))
            .iter()
            .any(Option::is_some)
}

/// 列出的各選項的示意圖。
fn option_pictures(
    field: &WidgetConfigField,
    listed: &[usize],
) -> Vec<Option<crate::option_art::Picture>> {
    listed
        .iter()
        .map(|&i| {
            let option = field.options.get(i)?;
            crate::option_art::picture(option.picture.trim())
        })
        .collect()
}

/// 選項適合用分段控制：2～3 項、沒有指定下拉選單，且 `segment_width` 不超過可用寬度的六成
/// （還要留空間給標題與說明）。其餘一律用下拉選單，不換行、不擠成一團。
fn fits_segmented(
    field: &WidgetConfigField,
    listed: usize,
    segment_width: f32,
    inner: f32,
) -> bool {
    (2..=deskkit_common::MAX_SEGMENTED_OPTIONS).contains(&listed)
        && field.presentation != Some(ConfigPresentation::Dropdown)
        && field.options_from.is_empty()
        && segment_width <= inner * 0.6
}

/// 管理中心目前要列出的動作：略過拖曳型動作（只有在卡片上拖曳才有意義）與 `visible_when` 未成立的動作。
fn visible_actions<'a>(
    manifest: &'a WidgetManifest,
    values: &BTreeMap<String, String>,
) -> Vec<(usize, &'a WidgetActionDecl)> {
    manager_action_indices(manifest)
        .into_iter()
        .filter(|(_, act)| {
            // 登入、同步與登出由「帳號」清單取代；卡片上的按鈕照常可用
            if act.drag || accounts::replaces_action(manifest, &act.id) {
                return false;
            }
            let Some(condition) = &act.visible_when else {
                return true;
            };
            // 規則與設定欄位完全相同（含條件鏈）：以帶著同一條件的欄位代入同一個判斷
            manifest.config.first().is_some_and(|template| {
                let probe = WidgetConfigField {
                    visible_when: Some(condition.clone()),
                    ..template.clone()
                };
                field_visible_when(manifest, values, &probe)
            })
        })
        .collect()
}

/// 編輯中的文字設定是否已不在頁面上（條件不成立，或位於收合的「進階設定」）。
fn inline_edit_hidden(ui: &ManagerUiState) -> bool {
    let Some(edit) = ui.inline_edit.as_ref() else {
        return false;
    };
    if accounts::is_step_edit(edit) {
        return accounts::step_hidden(ui);
    }
    if key_sheet::is_key_edit(edit) {
        return ui.accounts.key.is_none();
    }
    if home_ui::step_field(edit).is_some() {
        return home_ui::step_hidden(ui);
    }
    if list_field::edit_input(edit).is_some() {
        return list_field::edit_hidden(ui);
    }
    let Some(entry) = ui.widgets.get(edit.w_idx) else {
        return false;
    };
    let Some(field) = entry.manifest.config.iter().find(|f| f.key == edit.key) else {
        // 不是小工具設定（情境名稱等其他列內編輯）
        return false;
    };
    let collapsed = field.tier == ConfigTier::Advanced
        && field.group != ACCOUNT_GROUP
        && !ui.advanced_open.contains(&entry.instance_key);
    collapsed || !field_visible_when(&entry.manifest, &entry.config_values, field)
}

/// 某個選項設定的下拉選單；欄位不存在或沒有可選的項目時為 `None`。
fn config_choice_menu(ui: &ManagerUiState, w_idx: usize, key: &str) -> Option<MenuPopover> {
    let entry = ui.widgets.get(w_idx)?;
    let field = entry.manifest.config.iter().find(|f| f.key == key)?;
    let current = field_value(field, &entry.config_values);
    let selected = current_option(field, current);
    let listed = accounts::service_options(ui, entry, field)
        .unwrap_or_else(|| listed_options(field, current));
    let entries: Vec<MenuEntry> = listed
        .into_iter()
        .filter_map(|i| field.options.get(i).map(|o| (i, o)))
        .map(|(i, o)| {
            MenuEntry::Item(MenuItem {
                checked: i == selected,
                icon: Some(o.extra.icon).filter(|icon| !icon.is_empty()),
                detail: o.extra.detail.clone(),
                disabled: o.extra.disabled,
                ..MenuItem::new(o.value.clone(), o.label.clone())
            })
        })
        .collect();
    (!entries.is_empty()).then(|| {
        MenuPopover::new(
            MenuOwner::ConfigChoice(w_idx, key.to_string()),
            HitId::ConfigDropdown(w_idx, key.to_string()),
            field.label.clone(),
            MenuKind::Choice,
            entries,
        )
    })
}

thread_local! {
    /// 展開過「進階設定」的小工具（實例鍵）：管理中心關閉再開啟時沿用，程式結束後恢復收合。
    static ADVANCED_OPEN: std::cell::RefCell<HashSet<String>> =
        std::cell::RefCell::new(HashSet::new());
}

/// 這次執行期間展開過「進階設定」的小工具。
fn session_advanced_open() -> HashSet<String> {
    ADVANCED_OPEN.with(|open| open.borrow().clone())
}

/// 記住目前展開「進階設定」的小工具。
fn remember_advanced_open(current: &HashSet<String>) {
    ADVANCED_OPEN.with(|open| open.borrow_mut().clone_from(current));
}

/// 收合列：標題在左、狀態與箭頭在右，整列可點。
struct DisclosureRow {
    title: &'static str,
    status: String,
    open: bool,
    hit: HitId,
}

/// 畫收合列（高 [`ROW_H`]，卡片底由呼叫端繪製）並登記命中區。
///
/// # Safety
/// 呼叫端確保位於有效 Direct2D `BeginDraw`/`EndDraw` 期間。
unsafe fn paint_disclosure_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    row: DisclosureRow,
    y: f32,
) -> Result<(), RenderError> {
    let colors = page.colors;
    let rect = D2D_RECT_F {
        left: page.x0,
        top: y,
        right: page.x1,
        bottom: y + ROW_H,
    };
    let right = page.x1 - CARD_PAD;
    let mid = y + ROW_H * 0.5;
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        if ui.hovered.as_ref() == Some(&row.hit) {
            paint_row_hover_capsule(page.ctx, rect, colors)?;
        }
        let _ = draw_vector_icon_on(
            page.ctx,
            page.gpu,
            page.stroke,
            if row.open {
                "chevron_down"
            } else {
                "chevron_right"
            },
            D2D_RECT_F {
                left: right - 12.0,
                top: mid - 6.0,
                right,
                bottom: mid + 6.0,
            },
            colors.text_secondary,
            IconSurface {
                high_contrast: colors.high_contrast,
                light_surface: false,
            },
        );
        let status_right = right - 20.0;
        let status_w = measure_ui_text(page.dwrite(), &row.status, 13.0, 400) + 2.0;
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            &row.status,
            13.0,
            400,
            D2D_RECT_F {
                left: status_right - status_w,
                right: status_right,
                ..rect
            },
            colors.text_secondary,
            2,
        )?;
        page.row_label(
            y,
            ROW_H,
            status_right - status_w - 12.0,
            row.title,
            "",
            colors.text_secondary,
        )?;
    }
    ui.hits.push(HitZone { id: row.hit, rect });
    Ok(())
}

/// 設定列右側的控制項。
#[derive(Debug, Clone, PartialEq)]
enum FieldControl {
    Toggle,
    /// 分段控制：各段對應的選項索引與總寬度
    Segmented {
        listed: Vec<usize>,
        width: f32,
    },
    /// 圖磚；`stacked` 時標題獨立在上方一行
    Tiles {
        listed: Vec<usize>,
        grid: tiles::TileGrid,
        stacked: bool,
    },
    /// 下拉按鈕的寬度
    Dropdown {
        width: f32,
    },
    Stepper,
    /// 文字設定；`editing` 時改為就地輸入欄
    Text {
        editing: bool,
    },
    /// 資料夾：路徑與「選擇資料夾…」；帶掃描結果的補充說明
    Folder {
        note: Option<String>,
    },
    /// 項目清單：標題列右側為「＋ 新增」，項目在下方
    List(list_field::ListLayout),
}

/// 一列設定的版面：高度與繪製都由同一份結果決定，卡片高度才會和內容一致。
struct FieldRow<'a> {
    field: &'a WidgetConfigField,
    control: FieldControl,
    /// 標題與說明可用的右界
    label_right: f32,
    /// 說明換行後的行數
    caption_lines: u32,
    height: f32,
}

/// 說明文字每多一行增加的列高（DIP）。
const CAPTION_LINE_H: f32 = 16.0;
/// 文字設定目前的值最多佔用的寬度（DIP；超過時以刪節號截斷）。
const TEXT_VALUE_MAX_W: f32 = 200.0;

/// 有 `lines` 行說明的列高。
#[allow(clippy::cast_precision_loss)]
fn described_row_height(lines: u32) -> f32 {
    match lines {
        0 => ROW_H,
        n => ROW_H_CAPTION + (n - 1) as f32 * CAPTION_LINE_H,
    }
}

/// 文字設定顯示的值：機密與私人訂閱網址不在設定頁明文顯示（避免螢幕分享或旁人窺見）。
fn shown_text_value<'a>(key: &str, value: &'a str) -> &'a str {
    if value.trim().is_empty() {
        "未設定"
    } else if is_sensitive_config_key(key) {
        "已設定 ••••••"
    } else {
        value
    }
}

impl PageCtx<'_> {
    /// 一張卡片內各列的版面；段數相同的分段控制共用同一寬度，左緣才會對齊。
    fn field_rows<'a>(
        &self,
        ui: &ManagerUiState,
        w_idx: usize,
        values: &BTreeMap<String, String>,
        fields: &[&'a WidgetConfigField],
    ) -> Vec<FieldRow<'a>> {
        let mut rows: Vec<FieldRow<'a>> = fields
            .iter()
            .map(|&field| self.field_row(ui, w_idx, values, field))
            .collect();
        let mut shared: HashMap<usize, f32> = HashMap::new();
        for row in &rows {
            if let FieldControl::Segmented { listed, width } = &row.control {
                let slot = shared.entry(listed.len()).or_insert(0.0);
                *slot = slot.max(*width);
            }
        }
        for row in &mut rows {
            if let FieldControl::Segmented { listed, width } = &mut row.control {
                let wide = shared.get(&listed.len()).copied().unwrap_or(*width);
                let title_w = measure_ui_text(self.dwrite(), &row.field.label, 13.0, 500);
                if self.x0 + CARD_PAD + title_w + 20.0 + wide <= self.x1 - CARD_PAD {
                    *width = wide;
                }
                row.label_right = self.x1 - CARD_PAD - *width - 12.0;
            }
            self.finish_row(row);
        }
        rows
    }

    /// 單一欄位的控制項與寬度（高度由 [`Self::finish_row`] 決定）。
    fn field_row<'a>(
        &self,
        ui: &ManagerUiState,
        w_idx: usize,
        values: &BTreeMap<String, String>,
        field: &'a WidgetConfigField,
    ) -> FieldRow<'a> {
        let left = self.x0 + CARD_PAD;
        let right = self.x1 - CARD_PAD;
        let value = field_value(field, values);
        let list = list_field::layout(self, ui, w_idx, values, field);
        let (control, control_w) = match field.field_type {
            _ if list.is_some() => {
                let layout = list.unwrap_or_default();
                let width = layout.action_w;
                (FieldControl::List(layout), width)
            }
            ConfigFieldType::Bool => (FieldControl::Toggle, TOGGLE_W),
            ConfigFieldType::Choice if uses_tiles(field, value) => {
                let listed = listed_options(field, value);
                let title_w = measure_ui_text(self.dwrite(), &field.label, 13.0, 500);
                let compact = option_pictures(field, &listed)
                    .iter()
                    .flatten()
                    .all(|p| p.compact);
                let (grid, stacked) =
                    tiles::TileGrid::place(listed.len(), compact, title_w, right - left);
                let width = if stacked { 0.0 } else { grid.width() };
                let control = FieldControl::Tiles {
                    listed,
                    grid,
                    stacked,
                };
                (control, width)
            }
            ConfigFieldType::Choice => {
                let listed = listed_options(field, value);
                let labels: Vec<&str> = listed
                    .iter()
                    .filter_map(|&i| field.options.get(i).map(|o| o.label.as_str()))
                    .collect();
                let seg_w = self.segmented_width(&labels);
                let title_w = measure_ui_text(self.dwrite(), &field.label, 13.0, 500);
                if fits_segmented(field, listed.len(), seg_w, right - left)
                    && title_w + 20.0 + seg_w <= right - left
                {
                    let width = seg_w;
                    (FieldControl::Segmented { listed, width }, width)
                } else {
                    let label = field
                        .options
                        .get(current_option(field, value))
                        .map_or("", |o| o.label.as_str());
                    let width =
                        dropdown::dropdown_button_width(self.dwrite(), label, (right - left) * 0.6);
                    (FieldControl::Dropdown { width }, width)
                }
            }
            ConfigFieldType::Number => {
                let text = number_value_text(field, value);
                let value_w = measure_ui_text(self.dwrite(), &text, 13.0, 400) + 2.0;
                (FieldControl::Stepper, STEPPER_W + 8.0 + value_w)
            }
            ConfigFieldType::Text
                if field.effective_presentation() == ConfigPresentation::Folder =>
            {
                let (note, width) = folder_field::measure(self, values, value);
                (FieldControl::Folder { note }, width)
            }
            ConfigFieldType::Text => {
                let editing = ui
                    .inline_edit
                    .as_ref()
                    .is_some_and(|e| e.w_idx == w_idx && e.key == field.key);
                let width = if editing {
                    0.0
                } else {
                    let shown = shown_text_value(&field.key, value);
                    button_width(self.dwrite(), "編輯")
                        + 10.0
                        + (measure_ui_text(self.dwrite(), shown, 13.0, 400) + 2.0)
                            .min(TEXT_VALUE_MAX_W)
                };
                (FieldControl::Text { editing }, width)
            }
        };
        let gap = if control_w > 0.0 { 12.0 } else { 0.0 };
        FieldRow {
            field,
            control,
            label_right: right - control_w - gap,
            caption_lines: 0,
            height: ROW_H,
        }
    }

    /// 依最後的標題寬度量測說明行數與列高。
    #[allow(clippy::cast_precision_loss)]
    fn finish_row(&self, row: &mut FieldRow<'_>) {
        let width = (row.label_right - self.x0 - CARD_PAD).max(80.0);
        row.caption_lines =
            measure_paragraph_lines(self.dwrite(), row.field.description.trim(), 12.0, width);
        let described = described_row_height(row.caption_lines);
        let captions = row.caption_lines as f32 * CAPTION_LINE_H;
        row.height = match &row.control {
            // 標題與提示、輸入欄，說明在輸入欄下方（輸入時最需要看到格式說明）
            FieldControl::Text { editing: true } => 78.0 + captions,
            FieldControl::Tiles {
                grid,
                stacked: true,
                ..
            } => tiles::PAD_Y * 2.0 + tiles::TITLE_H + captions + grid.height(),
            FieldControl::Tiles { grid, .. } => (tiles::PAD_Y * 2.0 + grid.height()).max(described),
            FieldControl::List(layout) => described + layout.height,
            FieldControl::Folder { note: Some(_) } => described + CAPTION_LINE_H,
            _ => described,
        };
    }

    /// 設定列的標題與（可換行的）說明，整體垂直置中。
    unsafe fn field_label(
        &self,
        y: f32,
        row: &FieldRow<'_>,
        title: &str,
    ) -> Result<(), RenderError> {
        let caption = row.field.description.trim();
        let color = self.colors.text_secondary;
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            if row.caption_lines < 2 {
                return self.row_label(y, row.height, row.label_right, title, caption, color);
            }
            let left = self.x0 + CARD_PAD;
            let rect = D2D_RECT_F {
                left,
                top: y + 7.0,
                right: row.label_right,
                bottom: y + 26.0,
            };
            draw_ui_text(
                self.ctx,
                self.dwrite(),
                title,
                13.0,
                500,
                rect,
                self.colors.text_primary,
                0,
            )?;
            draw_ui_paragraph_top(
                self.ctx,
                self.dwrite(),
                caption,
                12.0,
                D2D_RECT_F {
                    top: y + 27.0,
                    bottom: y + row.height,
                    ..rect
                },
                color,
            )
        }
    }
}

/// 數值設定顯示的文字：標籤尾端括號內的單位移到數值後面（「更新間隔（分鐘）」→「15 分鐘」）。
fn number_value_text(field: &WidgetConfigField, value: &str) -> String {
    let (_, unit) = split_label_unit(&field.label);
    if unit.is_empty() {
        value.to_string()
    } else {
        format!("{value} {unit}")
    }
}

/// 畫一列動作（名稱在左、按鈕在右，高 [`ROW_H`]）並登記命中區。
///
/// # Safety
/// 呼叫端確保位於有效 Direct2D `BeginDraw`/`EndDraw` 期間。
unsafe fn paint_action_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    (a_idx, act): (usize, &WidgetActionDecl),
    y: f32,
) -> Result<(), RenderError> {
    let id = HitId::WidgetAction(w_idx, a_idx);
    let kind = if act.primary {
        ButtonKind::Primary
    } else {
        ButtonKind::Normal
    };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let rect = page.button_right(
            page.x1 - CARD_PAD,
            y,
            ROW_H,
            act.effective_button_label(),
            kind,
            ui.hovered.as_ref() == Some(&id),
        )?;
        page.row_label(
            y,
            ROW_H,
            rect.left - 12.0,
            act.label.trim_end_matches(['…', '.']),
            "",
            page.colors.text_secondary,
        )?;
        ui.hits.push(HitZone { id, rect });
    }
    Ok(())
}

/// 畫一張設定卡片（底、每一列與分隔線；第二項為接在最後一列的動作）；回傳卡片底端的 Y 座標。
///
/// # Safety
/// 呼叫端確保位於有效 Direct2D `BeginDraw`/`EndDraw` 期間。
unsafe fn paint_field_card(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    values: &BTreeMap<String, String>,
    (fields, action): (&[&WidgetConfigField], Option<(usize, &WidgetActionDecl)>),
    mut y: f32,
) -> Result<f32, RenderError> {
    let rows = page.field_rows(ui, w_idx, values, fields);
    let action_h = if action.is_some() { ROW_H } else { 0.0 };
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        page.card(y, rows.iter().map(|r| r.height).sum::<f32>() + action_h)?;
        for (i, row) in rows.iter().enumerate() {
            if i > 0 {
                page.divider(y)?;
            }
            paint_config_row(page, ui, w_idx, values, row, y)?;
            y += row.height;
        }
        if let Some(action) = action {
            page.divider(y)?;
            paint_action_row(page, ui, w_idx, action, y)?;
            y += ROW_H;
        }
    }
    Ok(y)
}

/// 繪製設定卡片中的一列設定（版面由 [`PageCtx::field_rows`] 決定），並登記命中區。
/// 設定頁各卡片與帳號卡片的通用設定列共用。
///
/// # Safety
/// 呼叫端確保位於有效 Direct2D `BeginDraw`/`EndDraw` 期間。
#[allow(clippy::too_many_lines)]
unsafe fn paint_config_row(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    values: &BTreeMap<String, String>,
    row: &FieldRow<'_>,
    y: f32,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let colors = page.colors;
        let right = page.x1 - CARD_PAD;
        let field = row.field;
        let rh = row.height;
        let cur_val = field_value(field, values);
        match &row.control {
            FieldControl::Toggle => {
                let on = cur_val == "true" || cur_val == "1";
                let anim = ui.spring_value(
                    &format!("cfg:{w_idx}:{}", field.key),
                    if on { 1.0 } else { 0.0 },
                );
                let id = HitId::ConfigBool(w_idx, field.key.clone());
                let rect = D2D_RECT_F {
                    left: page.x0,
                    top: y,
                    right: page.x1,
                    bottom: y + rh,
                };
                if ui.hovered.as_ref() == Some(&id) {
                    paint_row_hover_capsule(page.ctx, rect, colors)?;
                }
                page.field_label(y, row, &field.label)?;
                draw_mac_toggle(
                    page.ctx,
                    right - TOGGLE_W,
                    y + (rh - TOGGLE_H) * 0.5,
                    anim,
                    colors,
                )?;
                ui.hits.push(HitZone { id, rect });
            }
            FieldControl::Segmented { listed, width } => {
                let labels: Vec<&str> = listed
                    .iter()
                    .filter_map(|&i| field.options.get(i).map(|o| o.label.as_str()))
                    .collect();
                let anim = ui.spring_value(
                    &format!("cfg:{w_idx}:{}", field.key),
                    choice_segment(field, cur_val),
                );
                let top = y + (rh - CONTROL_H) * 0.5;
                let seg = D2D_RECT_F {
                    left: right - width,
                    top,
                    right,
                    bottom: top + CONTROL_H,
                };
                page.field_label(y, row, &field.label)?;
                draw_segmented_control(page.ctx, page.dwrite(), seg, &labels, anim, colors)?;
                #[allow(clippy::cast_precision_loss)]
                let seg_w = width / listed.len().max(1) as f32;
                let mut left = seg.left;
                for &option in listed {
                    ui.hits.push(HitZone {
                        id: HitId::ConfigChoice(w_idx, field.key.clone(), option),
                        rect: D2D_RECT_F {
                            left,
                            top: seg.top - 4.0,
                            right: left + seg_w,
                            bottom: seg.bottom + 4.0,
                        },
                    });
                    left += seg_w;
                }
            }
            FieldControl::Tiles {
                listed,
                grid,
                stacked,
            } => {
                let origin = if *stacked {
                    let label_left = page.x0 + CARD_PAD;
                    page.row_label(
                        y + tiles::PAD_Y - 3.0,
                        tiles::TITLE_H,
                        right,
                        &field.label,
                        "",
                        colors.text_secondary,
                    )?;
                    draw_ui_paragraph_top(
                        page.ctx,
                        page.dwrite(),
                        field.description.trim(),
                        12.0,
                        D2D_RECT_F {
                            left: label_left,
                            top: y + tiles::PAD_Y + tiles::TITLE_H - 5.0,
                            right,
                            bottom: y + rh,
                        },
                        colors.text_secondary,
                    )?;
                    (label_left, y + rh - tiles::PAD_Y - grid.height())
                } else {
                    page.field_label(y, row, &field.label)?;
                    (right - grid.width(), y + (rh - grid.height()) * 0.5)
                };
                let selected = current_option(field, cur_val);
                let pictures = option_pictures(field, listed);
                for (i, (&option, picture)) in listed.iter().zip(&pictures).enumerate() {
                    let id = HitId::ConfigChoice(w_idx, field.key.clone(), option);
                    let rect = grid.tile(origin, i);
                    let tile = tiles::Tile {
                        label: field.options.get(option).map_or("", |o| o.label.as_str()),
                        picture: picture.as_ref(),
                        selected: option == selected,
                        hovered: ui.hovered.as_ref() == Some(&id),
                    };
                    tiles::paint_tile(page, rect, &tile)?;
                    ui.hits.push(HitZone { id, rect });
                }
            }
            FieldControl::Folder { note } => {
                let note = note.as_deref();
                folder_field::paint(page, ui, w_idx, (row, y), cur_val, note)?;
            }
            FieldControl::List(layout) => {
                let head_h = rh - layout.height;
                let head = FieldRow {
                    field,
                    control: FieldControl::Toggle,
                    label_right: row.label_right,
                    caption_lines: row.caption_lines,
                    height: head_h,
                };
                page.field_label(y, &head, &field.label)?;
                list_field::paint(page, ui, w_idx, field, layout, (y, head_h))?;
            }
            FieldControl::Dropdown { width } => {
                let id = HitId::ConfigDropdown(w_idx, field.key.clone());
                let top = y + (rh - CONTROL_H) * 0.5;
                let rect = D2D_RECT_F {
                    left: right - width,
                    top,
                    right,
                    bottom: top + CONTROL_H,
                };
                let label = field
                    .options
                    .get(current_option(field, cur_val))
                    .map_or("", |o| o.label.as_str());
                let active = ui.hovered.as_ref() == Some(&id)
                    || ui.menu.as_ref().is_some_and(|m| m.anchor == id);
                page.field_label(y, row, &field.label)?;
                dropdown::draw_dropdown_button(
                    page.ctx,
                    page.dwrite(),
                    page.stroke,
                    crate::focus::FocusRect::new(rect.left, rect.top, rect.right, rect.bottom),
                    label,
                    active,
                    colors,
                )?;
                ui.hits.push(HitZone { id, rect });
            }
            FieldControl::Stepper => {
                let top = y + (rh - STEPPER_H) * 0.5;
                let stepper = D2D_RECT_F {
                    left: right - STEPPER_W,
                    top,
                    right,
                    bottom: top + STEPPER_H,
                };
                let inc_r = D2D_RECT_F {
                    bottom: top + STEPPER_H * 0.5,
                    ..stepper
                };
                let dec_r = D2D_RECT_F {
                    top: top + STEPPER_H * 0.5,
                    ..stepper
                };
                let (name, _) = split_label_unit(&field.label);
                let value_text = number_value_text(field, cur_val);
                let value_w = measure_ui_text(page.dwrite(), &value_text, 13.0, 400) + 2.0;
                let value_r = D2D_RECT_F {
                    left: stepper.left - 8.0 - value_w,
                    top: y,
                    right: stepper.left - 8.0,
                    bottom: y + rh,
                };
                page.field_label(y, row, name)?;
                draw_ui_text(
                    page.ctx,
                    page.dwrite(),
                    &value_text,
                    13.0,
                    400,
                    value_r,
                    colors.text_primary,
                    2,
                )?;
                let dec_id = HitId::ConfigNumberDec(w_idx, field.key.clone());
                let inc_id = HitId::ConfigNumberInc(w_idx, field.key.clone());
                let hovered_half = if ui.hovered.as_ref() == Some(&dec_id) {
                    Some(dec_r)
                } else if ui.hovered.as_ref() == Some(&inc_id) {
                    Some(inc_r)
                } else {
                    None
                };
                draw_stepper(page.ctx, page.stroke, stepper, hovered_half, colors)?;
                // 點擊範圍比圖形寬，方便瞄準
                ui.hits.push(HitZone {
                    id: dec_id,
                    rect: D2D_RECT_F {
                        left: dec_r.left - 6.0,
                        bottom: dec_r.bottom + 6.0,
                        ..dec_r
                    },
                });
                ui.hits.push(HitZone {
                    id: inc_id,
                    rect: D2D_RECT_F {
                        left: inc_r.left - 6.0,
                        top: inc_r.top - 6.0,
                        ..inc_r
                    },
                });
            }
            FieldControl::Text { editing } => {
                if *editing {
                    let is_sensitive = ui.inline_edit.as_ref().is_some_and(|e| e.sensitive);
                    let is_revealed = ui.inline_edit.as_ref().is_some_and(|e| e.revealed);
                    let draft_preview = ui
                        .inline_edit
                        .as_ref()
                        .map(|e| e.draft.clone())
                        .unwrap_or_default();
                    // 上排：依實際提示寬度動態分割左右區域，避免較長欄位標題與提示互相重疊（P1-5）
                    let hint = if is_sensitive {
                        "機密會加密保存 · Enter 儲存 · Esc 取消"
                    } else {
                        "Enter 儲存 · Esc 取消（留空可清除）"
                    };
                    let hint_w = measure_ui_text(page.dwrite(), hint, 11.0, 400) + 4.0;
                    let hint_left = (right - hint_w).max(page.x0 + CARD_PAD + 140.0);
                    draw_ui_text(
                        page.ctx,
                        page.dwrite(),
                        &field.label,
                        13.0,
                        500,
                        D2D_RECT_F {
                            left: page.x0 + CARD_PAD,
                            top: y + 8.0,
                            right: (hint_left - 10.0).max(page.x0 + CARD_PAD + 60.0),
                            bottom: y + 26.0,
                        },
                        colors.text_primary,
                        0,
                    )?;
                    draw_ui_text(
                        page.ctx,
                        page.dwrite(),
                        hint,
                        11.0,
                        400,
                        D2D_RECT_F {
                            left: hint_left,
                            top: y + 8.0,
                            right,
                            bottom: y + 26.0,
                        },
                        colors.text_secondary,
                        2,
                    )?;
                    // 下排：就地輸入框 + [顯示/隱藏] + [儲存] + [取消]
                    let ctrl_top = y + 34.0;
                    let ctrl_h = 30.0;
                    let cancel_r = page.button_right(
                        right,
                        ctrl_top,
                        ctrl_h,
                        "取消",
                        ButtonKind::Normal,
                        ui.hovered == Some(HitId::InlineEditCancel),
                    )?;
                    ui.hits.push(HitZone {
                        id: HitId::InlineEditCancel,
                        rect: cancel_r,
                    });
                    let save_r = page.button_right(
                        cancel_r.left - 8.0,
                        ctrl_top,
                        ctrl_h,
                        "儲存",
                        ButtonKind::Primary,
                        ui.hovered == Some(HitId::InlineEditCommit),
                    )?;
                    ui.hits.push(HitZone {
                        id: HitId::InlineEditCommit,
                        rect: save_r,
                    });
                    let field_right = if is_sensitive {
                        let reveal_r = page.button_right(
                            save_r.left - 8.0,
                            ctrl_top,
                            ctrl_h,
                            if is_revealed { "隱藏" } else { "顯示" },
                            ButtonKind::Normal,
                            ui.hovered == Some(HitId::InlineEditReveal),
                        )?;
                        ui.hits.push(HitZone {
                            id: HitId::InlineEditReveal,
                            rect: reveal_r,
                        });
                        reveal_r.left - 8.0
                    } else {
                        save_r.left - 8.0
                    };
                    let field_rect = D2D_RECT_F {
                        left: page.x0 + CARD_PAD,
                        top: ctrl_top,
                        right: field_right.max(page.x0 + CARD_PAD + 90.0),
                        bottom: ctrl_top + ctrl_h,
                    };
                    let fill = gallery_paint::search_fill(colors);
                    let rr = D2D1_ROUNDED_RECT {
                        rect: field_rect,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    };
                    page.ctx
                        .FillRoundedRectangle(&raw const rr, &solid(page.ctx, fill)?);
                    stroke_inset_rounded(page.ctx, field_rect, 7.0, colors.accent_ui, 1.5)?;
                    if let Some(edit) = ui.inline_edit.as_mut() {
                        edit.field_rect = Some(crate::focus::FocusRect::new(
                            field_rect.left,
                            field_rect.top,
                            field_rect.right,
                            field_rect.bottom,
                        ));
                    }
                    // 離屏預覽或原生 EDIT 因捲出視區暫時隱藏時，直接由 Direct2D 繪出遮罩或文字避免空白框（P0-3 / P1-5）
                    if ui.inline_hwnd == 0 || !ui.inline_visible {
                        let is_empty = draft_preview.is_empty();
                        let shown = if is_empty {
                            if is_sensitive {
                                "輸入密鑰或私人網址"
                            } else {
                                "輸入內容"
                            }
                            .to_string()
                        } else if is_sensitive && !is_revealed {
                            "•".repeat(draft_preview.chars().count().clamp(8, 20))
                        } else {
                            draft_preview
                        };
                        let col = if is_empty {
                            colors.text_muted
                        } else {
                            colors.text_primary
                        };
                        draw_ui_text(
                            page.ctx,
                            page.dwrite(),
                            &shown,
                            13.0,
                            400,
                            D2D_RECT_F {
                                left: field_rect.left + inline_field::INLINE_TEXT_INSET_X,
                                top: field_rect.top,
                                right: field_rect.right - inline_field::INLINE_TEXT_INSET_X,
                                bottom: field_rect.bottom,
                            },
                            col,
                            0,
                        )?;
                    }
                    draw_ui_paragraph_top(
                        page.ctx,
                        page.dwrite(),
                        field.description.trim(),
                        12.0,
                        D2D_RECT_F {
                            left: page.x0 + CARD_PAD,
                            top: y + 70.0,
                            right: row.label_right,
                            bottom: y + rh,
                        },
                        colors.text_secondary,
                    )?;
                } else {
                    let edit_id = HitId::ConfigTextEdit(w_idx, field.key.clone());
                    let edit_r = page.button_right(
                        right,
                        y,
                        rh,
                        "編輯",
                        ButtonKind::Normal,
                        ui.hovered.as_ref() == Some(&edit_id),
                    )?;
                    page.field_label(y, row, &field.label)?;
                    draw_ui_text(
                        page.ctx,
                        page.dwrite(),
                        shown_text_value(&field.key, cur_val),
                        13.0,
                        400,
                        D2D_RECT_F {
                            left: row.label_right + 12.0,
                            top: y,
                            right: edit_r.left - 10.0,
                            bottom: y + rh,
                        },
                        colors.text_secondary,
                        2,
                    )?;
                    ui.hits.push(HitZone {
                        id: edit_id,
                        rect: edit_r,
                    });
                }
            }
        }
        Ok(())
    }
}

/// 套件資訊 Popover（標題列「ⓘ」）：版本／作者／來源／識別碼／權限＋「複製識別碼」。
/// 內容與原設定頁底部「關於」卡片相同（規格改置、內容不丟）。
///
/// Hit 分層：先推全頁 dismiss zone、再推面板與其控制項——hit 解析取 rect 內
/// 最後推入的 zone，因此面板控制項優先於 dismiss。
///
/// # Safety
/// 呼叫端確保位於有效 Direct2D `BeginDraw`/`EndDraw` 期間。
#[allow(clippy::too_many_lines)]
unsafe fn paint_info_popover(
    page: &PageCtx<'_>,
    ui: &mut ManagerUiState,
    w_idx: usize,
    entry: &ManagerWidgetEntry,
    manifest: &WidgetManifest,
    bottom_y: f32,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端確保位於有效繪製階段。
    unsafe {
        let colors = page.colors;
        // Dismiss zone：覆蓋全頁、但先推入（最後推入者優先，面板控制項優先於 dismiss）
        ui.hits.push(HitZone {
            id: HitId::WidgetInfoDismiss,
            rect: D2D_RECT_F {
                left: page.x0,
                top: page.top,
                right: page.x1,
                bottom: bottom_y,
            },
        });

        // 內容：與原「關於」卡片相同的五列
        let author = if manifest.widget.author.is_empty() {
            "DeskKit Community"
        } else {
            manifest.widget.author.as_str()
        };
        // 權限以白話標題列出（與安裝同意面板同一來源），不顯示原始頻道名稱
        let permission_titles: Vec<String> = permission_items(manifest)
            .into_iter()
            .map(|item| item.title)
            .collect();
        let permissions = if permission_titles.is_empty() {
            "無".to_string()
        } else {
            permission_titles.join("、")
        };
        let rows = [
            ("版本", manifest.widget.version.to_string()),
            ("作者", author.to_string()),
            ("來源", entry.source.label_zh().to_string()),
            ("識別碼", manifest.widget.id.clone()),
            ("權限", permissions),
        ];

        let panel_w = 300.0;
        let panel_right =
            (page.x1 - CARD_PAD).min(ui.window_width_dip - CAPTION_CONTROLS_RESERVE_DIP);
        let panel_left = panel_right - panel_w;
        let panel_top = page.top + 36.0;
        // 權限可能有好幾項：全部寫出來，列高跟著行數
        let value_w = panel_w - 80.0 - 14.0;
        #[allow(clippy::cast_precision_loss)]
        let heights: Vec<f32> = rows
            .iter()
            .map(|(_, value)| {
                let lines = measure_paragraph_lines(page.dwrite(), value, 12.0, value_w).max(1);
                INFO_ROW_H + INFO_LINE_H * (lines - 1) as f32
            })
            .collect();
        let panel_h = 30.0 + heights.iter().sum::<f32>() + CONTROL_H + 16.0;
        // 疊在內容上面的面板：不透明的底（卡片的底色是半透明的，底下的圖示與按鈕會透上來）
        dropdown::paint_popover_surface(
            page.ctx,
            colors,
            crate::focus::FocusRect::new(panel_left, panel_top, panel_right, panel_top + panel_h),
        )?;

        // 「關於」標題
        draw_ui_text(
            page.ctx,
            page.dwrite(),
            "關於",
            13.0,
            600,
            D2D_RECT_F {
                left: panel_left + 14.0,
                top: panel_top + 8.0,
                right: panel_right - 14.0,
                bottom: panel_top + 26.0,
            },
            colors.text_primary,
            0,
        )?;

        // 五列資訊：標題在左、值靠右（面板比全頁窄，手動繪製而非 value_row）
        let mut row_y = panel_top + 30.0;
        for (i, ((label, value), &row_h)) in rows.iter().zip(&heights).enumerate() {
            let wrapped = row_h > INFO_ROW_H;
            draw_ui_text(
                page.ctx,
                page.dwrite(),
                label,
                12.0,
                400,
                D2D_RECT_F {
                    left: panel_left + 14.0,
                    top: row_y,
                    right: panel_left + 74.0,
                    bottom: row_y + INFO_ROW_H,
                },
                colors.text_secondary,
                0,
            )?;
            let area = D2D_RECT_F {
                left: panel_left + 80.0,
                top: row_y,
                right: panel_right - 14.0,
                bottom: row_y + row_h,
            };
            if wrapped {
                // 第一行與左側的標題對齊
                let area = D2D_RECT_F {
                    top: row_y + (INFO_ROW_H - INFO_LINE_H) * 0.5,
                    ..area
                };
                let (ctx, color) = (page.ctx, colors.text_primary);
                draw_ui_paragraph_top(ctx, page.dwrite(), value, 12.0, area, color)?;
            } else {
                let color = colors.text_primary;
                draw_ui_text(page.ctx, page.dwrite(), value, 12.0, 400, area, color, 2)?;
            }
            row_y += row_h;
            if i + 1 < rows.len() {
                let line = D2D_RECT_F {
                    left: panel_left + 14.0,
                    top: row_y,
                    right: panel_right - 14.0,
                    bottom: row_y + 1.0,
                };
                // SAFETY: 呼叫端確保位於有效繪製階段。
                let line_rr = D2D1_ROUNDED_RECT {
                    rect: line,
                    radiusX: 0.0,
                    radiusY: 0.0,
                };
                page.ctx
                    .FillRoundedRectangle(&raw const line_rr, &solid(page.ctx, colors.hairline)?);
            }
        }

        // 「複製識別碼」按鈕
        let copy_r = page.button_right(
            panel_right - 14.0,
            row_y + 8.0,
            CONTROL_H,
            "複製識別碼",
            ButtonKind::Normal,
            ui.hovered.as_ref() == Some(&HitId::WidgetInfoCopyId(w_idx)),
        )?;
        ui.hits.push(HitZone {
            id: HitId::WidgetInfoCopyId(w_idx),
            rect: copy_r,
        });
        Ok(())
    }
}

/// 繪製小工具的圖示底槽（側邊欄、套件清單、通知與堆疊成員共用）：Quiet Glass 克制玻璃底槽
/// ＋單色線性圖示（§10.1），取代彩色實心方塊；`selected` 為側邊欄選中列時底槽帶強調色。
/// 圖示來自 [`instances::entry_icon`] 或 [`instances::package_icon`]。
unsafe fn draw_icon_badge(
    ctx: &ID2D1DeviceContext,
    gpu: &SharedGpuDevice,
    stroke: Option<&ID2D1StrokeStyle>,
    icon: &str,
    rect: D2D_RECT_F,
    colors: &ManagerColors,
    selected: bool,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        draw_sidebar_icon_slot(ctx, rect, colors, selected)?;
        let _ = draw_vector_icon_on(
            ctx,
            gpu,
            stroke,
            icon,
            D2D_RECT_F {
                left: rect.left + 3.5,
                top: rect.top + 3.5,
                right: rect.right - 3.5,
                bottom: rect.bottom - 3.5,
            },
            sidebar_glyph_color(colors, selected),
            IconSurface::behind(sidebar_glyph_color(colors, selected), colors.high_contrast),
        );
    }
    Ok(())
}

unsafe fn draw_sidebar_glyph(
    ctx: &ID2D1DeviceContext,
    tab_idx: usize,
    cx: f32,
    cy: f32,
    glyph: ColorRgba,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let white = solid(ctx, glyph)?;
        if tab_idx == MANAGER_TAB_GALLERY {
            // 小工具庫：大小不一的三塊圓角方塊（一大一小一寬，像桌面上的小工具）
            for (l, t, r, b) in [
                (-6.0, -6.0, -0.8, -0.8),
                (0.8, -6.0, 6.0, -0.8),
                (-6.0, 0.8, 6.0, 6.0),
            ] {
                let tile = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: cx + l,
                        top: cy + t,
                        right: cx + r,
                        bottom: cy + b,
                    },
                    radiusX: 1.4,
                    radiusY: 1.4,
                };
                ctx.FillRoundedRectangle(&raw const tile, &white);
            }
        } else if tab_idx == MANAGER_TAB_APPEARANCE {
            // Apple Studio Display 顯示器輪廓 + 支架頸部 + 底座
            let scr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 6.0,
                    top: cy - 5.4,
                    right: cx + 6.0,
                    bottom: cy + 2.4,
                },
                radiusX: 1.6,
                radiusY: 1.6,
            };
            ctx.DrawRoundedRectangle(&raw const scr, &white, 1.45, None);
            ctx.DrawLine(
                Vector2 { X: cx, Y: cy + 2.4 },
                Vector2 { X: cx, Y: cy + 5.4 },
                &white,
                1.45,
                None,
            );
            ctx.DrawLine(
                Vector2 {
                    X: cx - 3.4,
                    Y: cy + 5.6,
                },
                Vector2 {
                    X: cx + 3.4,
                    Y: cy + 5.6,
                },
                &white,
                1.45,
                None,
            );
        } else {
            // Apple SF Symbols shippingbox 3D 等角立體套件方塊
            let top = Vector2 { X: cx, Y: cy - 6.0 };
            let tr = Vector2 {
                X: cx + 5.4,
                Y: cy - 3.0,
            };
            let br = Vector2 {
                X: cx + 5.4,
                Y: cy + 3.0,
            };
            let bot = Vector2 { X: cx, Y: cy + 6.0 };
            let bl = Vector2 {
                X: cx - 5.4,
                Y: cy + 3.0,
            };
            let tl = Vector2 {
                X: cx - 5.4,
                Y: cy - 3.0,
            };
            let mid = Vector2 { X: cx, Y: cy };
            for (a, b) in [
                (top, tr),
                (tr, br),
                (br, bot),
                (bot, bl),
                (bl, tl),
                (tl, top),
                (tl, mid),
                (tr, mid),
                (mid, bot),
            ] {
                ctx.DrawLine(a, b, &white, 1.35, None);
            }
        }
        Ok(())
    }
}

/// 繪製側邊欄選中列底色：Quiet Glass 克制玻璃膠囊（§10.1）——比未選中列略亮的底槽、
/// 左側細強調色指示條；高對比時改實心強調色並加外環（選取狀態不只靠顏色）。
unsafe fn draw_sidebar_selection_pill(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: SIDEBAR_PILL_RADIUS,
        radiusY: SIDEBAR_PILL_RADIUS,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if colors.high_contrast {
            let sb = solid(ctx, colors.pill_selected)?;
            ctx.FillRoundedRectangle(&raw const rr, &sb);
            if let Some(hairline) = colors.accent_border {
                stroke_inset_rounded(ctx, rect, SIDEBAR_PILL_RADIUS, hairline, 0.5)?;
            }
            // 選取狀態不只靠顏色：高對比時選中列外側另加一圈實線框（畫在側邊欄底色上，必定看得見）
            let outer = D2D_RECT_F {
                left: rect.left - 2.0,
                top: rect.top - 2.0,
                right: rect.right + 2.0,
                bottom: rect.bottom + 2.0,
            };
            stroke_inset_rounded(
                ctx,
                outer,
                SIDEBAR_PILL_RADIUS + 2.0,
                colors.text_primary,
                2.0,
            )?;
            return Ok(());
        }
        // 玻璃膠囊：略亮底槽
        ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, colors.control_hover)?);
        if let Some(hairline) = colors.accent_border {
            stroke_inset_rounded(ctx, rect, SIDEBAR_PILL_RADIUS, hairline, 0.5)?;
        }
        // 細強調色指示條（左側、垂直置中）：選中態的克制識別
        let mid_y = f32::midpoint(rect.top, rect.bottom);
        let bar = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.left + 4.0,
                top: mid_y - 6.0,
                right: rect.left + 6.5,
                bottom: mid_y + 6.0,
            },
            radiusX: 1.25,
            radiusY: 1.25,
        };
        ctx.FillRoundedRectangle(&raw const bar, &solid(ctx, colors.accent)?);
        Ok(())
    }
}

/// 側邊欄圖示底槽（Quiet Glass §10.1）：克制的微透明玻璃底槽＋極細內微光邊框＋單色線性圖示，
/// 取代過多的彩色實心方塊；選中列的底槽帶強調色。高對比為實心底色加實線框。
///
/// # Safety
/// 呼叫端必須確保 `ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
unsafe fn draw_sidebar_icon_slot(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    colors: &ManagerColors,
    selected: bool,
) -> Result<(), RenderError> {
    let radius = SIDEBAR_ICON_SLOT_RADIUS;
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if colors.high_contrast {
            ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, colors.window_bg)?);
            stroke_inset_rounded(ctx, rect, radius, colors.text_primary, 1.0)?;
            return Ok(());
        }
        let slot = if selected {
            colors.accent
        } else {
            colors.control_bg
        };
        ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, slot)?);
        // 極細均勻內框：讓玻璃底槽有邊界而不靠彩色
        let inner = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rect.left + 0.5,
                top: rect.top + 0.5,
                right: rect.right - 0.5,
                bottom: rect.bottom - 0.5,
            },
            radiusX: (radius - 0.5).max(1.0),
            radiusY: (radius - 0.5).max(1.0),
        };
        // 選中時同樣只用髮絲邊；高對比需要明確外框才改用強調色上的文字色
        let edge = if selected && colors.high_contrast {
            colors.accent_text
        } else {
            colors.card_border
        };
        ctx.DrawRoundedRectangle(&raw const inner, &solid(ctx, edge)?, 0.7, None);
        Ok(())
    }
}

/// 側邊欄圖示單色：選中列在非高對比時用強調色上的文字色，其餘一律主題主文字色。
fn sidebar_glyph_color(colors: &ManagerColors, selected: bool) -> ColorRgba {
    if !colors.high_contrast && selected {
        colors.accent_text
    } else {
        colors.text_primary
    }
}

/// 側邊欄選中列的文字與狀態點色：高對比為強調底上的文字色；一般主題的玻璃膠囊不帶
/// 強調色底，淺色主題下白色選取文字不可讀，故用主題主文字色（辨識靠膠囊、指示條與字重）。
fn selected_row_fg(colors: &ManagerColors) -> ColorRgba {
    if colors.high_contrast {
        colors.selected_text
    } else {
        colors.text_primary
    }
}

/// 列 Hover 底色（與 `PageCtx::toggle_row`、情境頁列 Hover 同一原語）：內縮 6/4 DIP、
/// 圓角 8 的微透明軌道色填滿；高對比改 1 DIP 實線外框。呼叫端於列繪製前呼叫。
///
/// # Safety
/// 呼叫端必須確保 `ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
unsafe fn paint_row_hover_capsule(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let hover = D2D_RECT_F {
        left: rect.left + 6.0,
        top: rect.top + 4.0,
        right: rect.right - 6.0,
        bottom: rect.bottom - 4.0,
    };
    let rr = D2D1_ROUNDED_RECT {
        rect: hover,
        radiusX: 8.0,
        radiusY: 8.0,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if colors.high_contrast {
            stroke_inset_rounded(ctx, hover, 8.0, colors.text_primary, 1.0)?;
        } else {
            ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, colors.seg_track)?);
        }
        Ok(())
    }
}

/// 側邊欄列的 Hover 底色：與選中列的底色（[`draw_sidebar_selection_pill`]）同樣大小與圓角。
///
/// # Safety
/// 呼叫端必須確保 `ctx` 位於有效的 Direct2D `BeginDraw`/`EndDraw` 區間內。
unsafe fn paint_sidebar_row_hover(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: SIDEBAR_PILL_RADIUS,
        radiusY: SIDEBAR_PILL_RADIUS,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if colors.high_contrast {
            stroke_inset_rounded(ctx, rect, SIDEBAR_PILL_RADIUS, colors.text_primary, 1.0)?;
        } else {
            ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, colors.seg_track)?);
        }
    }
    Ok(())
}

/// 徽章底色：純色，必要時壓深到白色圖示至少 3:1（橘、綠等亮色）。
fn badge_fill(base: ColorRgba) -> ColorRgba {
    use deskkit_common::system_prefs::{MIN_UI_CONTRAST, ensure_contrast};
    ensure_contrast(base, ColorRgba::new(1.0, 1.0, 1.0, 1.0), MIN_UI_CONTRAST)
}

/// 繪製單一純色的圓角徽章底（沒有漸層與亮邊）。
unsafe fn draw_squircle_badge(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    radius: f32,
    base_col: ColorRgba,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    };
    if colors.high_contrast {
        // 高對比：不用彩色底，改為底色方塊加 1 DIP 實線框
        // SAFETY: 呼叫端保證位於有效繪製階段。
        unsafe {
            ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, colors.window_bg)?);
            stroke_inset_rounded(ctx, rect, radius, colors.text_primary, 1.0)?;
        }
        return Ok(());
    }
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        ctx.FillRoundedRectangle(&raw const rr, &solid(ctx, badge_fill(base_col))?);
        Ok(())
    }
}

#[allow(clippy::too_many_lines)]
unsafe fn draw_group_card(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        // 1. 底色
        let rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: CARD_RADIUS_DIP,
            radiusY: CARD_RADIUS_DIP,
        };
        let bg = solid(ctx, colors.card_bg)?;
        ctx.FillRoundedRectangle(&raw const rr, &bg);

        // 2. 外緣極淡陰影髮絲線（在亮色桌布上仍保有清晰輪廓；alpha 為 0 時跳過）
        if colors.surface_edge_shadow.a > 0.001 {
            let edge = solid(ctx, colors.surface_edge_shadow)?;
            ctx.DrawRoundedRectangle(&raw const rr, &edge, 1.0, None);
        }

        // 3. 唯一的髮絲內緣框
        if colors.card_border.a > 0.001 {
            let inset = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: rect.left + 0.5,
                    top: rect.top + 0.5,
                    right: rect.right - 0.5,
                    bottom: rect.bottom - 0.5,
                },
                radiusX: CARD_RADIUS_DIP - 0.5,
                radiusY: CARD_RADIUS_DIP - 0.5,
            };
            let bd = solid(ctx, colors.card_border)?;
            ctx.DrawRoundedRectangle(&raw const inset, &bd, 1.0, None);
        }
        Ok(())
    }
}

/// 分段控制相鄰兩段之間的細分隔線；滑塊經過時淡出。
unsafe fn draw_segment_dividers(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    seg_w: f32,
    count: usize,
    anim_index: f32,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        // 相鄰兩段之間的細分隔線；滑塊經過時淡出
        let divider_h = (rect.bottom - rect.top) * 0.5;
        let mid_y = f32::midpoint(rect.top, rect.bottom);
        for i in 1..count {
            #[allow(clippy::cast_precision_loss)]
            let boundary = i as f32;
            // 滑塊佔據 [anim_index, anim_index + 1]，邊界落在其中或貼著兩端時不畫
            let dist = (boundary - anim_index)
                .abs()
                .min((boundary - anim_index - 1.0).abs());
            let inside = boundary > anim_index && boundary < anim_index + 1.0;
            let alpha = if inside {
                0.0
            } else {
                (dist * 4.0).clamp(0.0, 1.0)
            };
            if alpha > 0.01 {
                let x = (rect.left + 2.0 + boundary * seg_w).round() + 0.5;
                let line = solid(ctx, scale_alpha(colors.hairline, alpha * 1.4))?;
                ctx.DrawLine(
                    Vector2 {
                        X: x,
                        Y: mid_y - divider_h * 0.5,
                    },
                    Vector2 {
                        X: x,
                        Y: mid_y + divider_h * 0.5,
                    },
                    &line,
                    1.0,
                    None,
                );
            }
        }
    }
    Ok(())
}

/// 分段控制沒有選中段（停用狀態）時傳入的位置。
const SEG_NONE: f32 = -1.0;

unsafe fn draw_segmented_control(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    rect: D2D_RECT_F,
    labels: &[&str],
    anim_index: f32,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    if labels.is_empty() {
        return Ok(());
    }
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let track_rr = D2D1_ROUNDED_RECT {
            rect,
            radiusX: 6.5,
            radiusY: 6.5,
        };
        let track_b = solid(ctx, colors.seg_track)?;
        ctx.FillRoundedRectangle(&raw const track_rr, &track_b);
        if colors.high_contrast {
            stroke_inset_rounded(ctx, rect, 6.5, colors.control_border, 1.0)?;
        }

        #[allow(clippy::cast_precision_loss)]
        let seg_w = (rect.right - rect.left - 4.0) / (labels.len() as f32);
        let thumb_x = rect.left + 2.0 + anim_index * seg_w;
        let thumb_rect = D2D_RECT_F {
            left: thumb_x,
            top: rect.top + 2.0,
            right: thumb_x + seg_w,
            bottom: rect.bottom - 2.0,
        };
        // 停用（例如由系統高對比控制）時沒有選中的段：不畫滑塊，也不把任何一段標成選取
        let has_selection = anim_index > SEG_NONE + 0.5;
        if has_selection && !colors.high_contrast {
            // 滑塊下方一層極淡的陰影，讓它浮在軌道上（高對比不畫陰影）
            let shadow_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    top: thumb_rect.top + 0.75,
                    bottom: thumb_rect.bottom + 0.75,
                    ..thumb_rect
                },
                radiusX: 5.0,
                radiusY: 5.0,
            };
            let shadow_b = solid(ctx, ColorRgba::new(0.0, 0.0, 0.0, 0.15))?;
            ctx.FillRoundedRectangle(&raw const shadow_rr, &shadow_b);
        }
        if has_selection {
            let thumb_rr = D2D1_ROUNDED_RECT {
                rect: thumb_rect,
                radiusX: 5.0,
                radiusY: 5.0,
            };
            let thumb_b = solid(ctx, colors.seg_thumb)?;
            ctx.FillRoundedRectangle(&raw const thumb_rr, &thumb_b);
            if colors.high_contrast {
                // 選取狀態不只靠顏色：選中段文字改為粗體（滑塊已有軌道外框襯底）
                stroke_inset_rounded(ctx, thumb_rect, 5.0, colors.control_border, 1.0)?;
            }
        }

        draw_segment_dividers(ctx, rect, seg_w, labels.len(), anim_index, colors)?;

        for (i, lbl) in labels.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let lx = rect.left + 2.0 + (i as f32) * seg_w;
            #[allow(clippy::cast_precision_loss)]
            let selected = has_selection && ((i as f32) - anim_index).abs() < 0.5;
            let (text_col, weight) = if colors.high_contrast && selected {
                (colors.selected_text, 700)
            } else {
                (colors.text_primary, 400)
            };
            draw_ui_text(
                ctx,
                dwrite,
                lbl,
                13.0,
                weight,
                D2D_RECT_F {
                    left: lx,
                    top: rect.top,
                    right: lx + seg_w,
                    bottom: rect.bottom,
                },
                text_col,
                1,
            )?;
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
    // 開啟的軌道與強調色同色（`toggle_on` 即強調色本身；高對比為 `COLOR_HIGHLIGHT`）；
    // 綠色只留給「顯示中」狀態圓點
    let on_col = colors.toggle_on;
    let track_col = lerp_color(colors.toggle_off, on_col, clamped);
    let radius = TOGGLE_H * 0.5;
    let track_rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: x,
            top: y,
            right: x + TOGGLE_W,
            bottom: y + TOGGLE_H,
        },
        radiusX: radius,
        radiusY: radius,
    };
    let knob_r = radius - 2.0;
    let knob_x = x + radius + clamped * (TOGGLE_W - TOGGLE_H);
    let knob_y = y + radius;

    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let tb = solid(ctx, track_col)?;
        ctx.FillRoundedRectangle(&raw const track_rr, &tb);

        // 高對比：軌道實線外框、不畫陰影；圓鈕顏色與軌道底色對比（開關狀態另由圓鈕位置表示）
        let knob_col = if colors.high_contrast {
            stroke_inset_rounded(ctx, track_rr.rect, radius, colors.control_border, 1.0)?;
            if clamped >= 0.5 {
                colors.selected_text
            } else {
                colors.text_primary
            }
        } else {
            let shadow_b = solid(ctx, ColorRgba::new(0.0, 0.0, 0.0, 0.18))?;
            let shadow = D2D1_ELLIPSE {
                point: Vector2 {
                    X: knob_x,
                    Y: knob_y + 0.75,
                },
                radiusX: knob_r + 0.25,
                radiusY: knob_r + 0.25,
            };
            ctx.FillEllipse(&raw const shadow, &shadow_b);
            if colors.system_accent && clamped > 0.0 {
                // 系統強調色軌道：0.5 DIP 內緣髮絲（隨開啟程度淡入）
                stroke_inset_rounded(
                    ctx,
                    track_rr.rect,
                    radius,
                    ColorRgba::new(0.0, 0.0, 0.0, 0.10 * clamped),
                    0.5,
                )?;
            }
            lerp_color(colors.knob, colors.knob_on, clamped)
        };

        let knob_b = solid(ctx, knob_col)?;
        let knob = D2D1_ELLIPSE {
            point: Vector2 {
                X: knob_x,
                Y: knob_y,
            },
            radiusX: knob_r,
            radiusY: knob_r,
        };
        ctx.FillEllipse(&raw const knob, &knob_b);
        Ok(())
    }
}

/// 沿 `rect` 內緣描一圈 `width` DIP 的實線圓角框（線條完全落在 `rect` 內）。
unsafe fn stroke_inset_rounded(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    radius: f32,
    color: ColorRgba,
    width: f32,
) -> Result<(), RenderError> {
    let half = width * 0.5;
    let rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: rect.left + half,
            top: rect.top + half,
            right: rect.right - half,
            bottom: rect.bottom - half,
        },
        radiusX: (radius - half).max(0.0),
        radiusY: (radius - half).max(0.0),
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let b = solid(ctx, color)?;
        ctx.DrawRoundedRectangle(&raw const rr, &b, width, None);
    }
    Ok(())
}

/// 控制項下緣的接觸陰影：往下位移 1 DIP、圓角 `radius` 的同形圓角矩形。
unsafe fn draw_control_shadow(
    ctx: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    radius: f32,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    if colors.control_shadow.a < 0.001 {
        return Ok(());
    }
    let rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            top: rect.top + 1.0,
            bottom: rect.bottom + 1.0,
            ..rect
        },
        radiusX: radius,
        radiusY: radius,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let b = solid(ctx, colors.control_shadow)?;
        ctx.FillRoundedRectangle(&raw const rr, &b);
    }
    Ok(())
}

/// 繪製數字增減器：上下兩半相連的小膠囊（上增、下減）；`hovered_half` 為滑鼠所在的那一半。
unsafe fn draw_stepper(
    ctx: &ID2D1DeviceContext,
    stroke: Option<&ID2D1StrokeStyle>,
    rect: D2D_RECT_F,
    hovered_half: Option<D2D_RECT_F>,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: 5.0,
        radiusY: 5.0,
    };
    let mid_x = f32::midpoint(rect.left, rect.right);
    let mid_y = f32::midpoint(rect.top, rect.bottom);
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        draw_control_shadow(ctx, rect, 5.0, colors)?;
        let bg = solid(ctx, colors.control_bg)?;
        ctx.FillRoundedRectangle(&raw const rr, &bg);
        if let Some(half) = hovered_half {
            let hb = solid(ctx, colors.control_hover)?;
            ctx.PushAxisAlignedClip(&raw const half, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            ctx.FillRoundedRectangle(&raw const rr, &hb);
            ctx.PopAxisAlignedClip();
        }
        if colors.high_contrast {
            stroke_inset_rounded(ctx, rect, 5.0, colors.control_border, 1.0)?;
        }
        let line = solid(ctx, colors.hairline)?;
        ctx.DrawLine(
            Vector2 {
                X: rect.left + 3.0,
                Y: mid_y,
            },
            Vector2 {
                X: rect.right - 3.0,
                Y: mid_y,
            },
            &line,
            1.0,
            None,
        );
        let glyph = solid(
            ctx,
            if colors.high_contrast {
                colors.text_primary
            } else {
                scale_alpha(colors.text_primary, 0.8)
            },
        )?;
        // 上下兩個小箭頭
        for dir in [-1.0_f32, 1.0] {
            let tip_y = mid_y + dir * 7.0;
            let base_y = mid_y + dir * 4.0;
            for side in [-1.0_f32, 1.0] {
                ctx.DrawLine(
                    Vector2 {
                        X: mid_x + side * 2.75,
                        Y: base_y,
                    },
                    Vector2 { X: mid_x, Y: tip_y },
                    &glyph,
                    1.5,
                    stroke,
                );
            }
        }
    }
    Ok(())
}

/// 把「更新間隔（分鐘）」這類標籤拆成名稱與單位；沒有括號單位時單位為空。
fn split_label_unit(label: &str) -> (&str, &str) {
    let trimmed = label.trim_end();
    for (open, close) in [('（', '）'), ('(', ')')] {
        if let Some(body) = trimmed.strip_suffix(close) {
            if let Some((name, unit)) = body.rsplit_once(open) {
                if !name.trim().is_empty() && !unit.is_empty() {
                    return (name.trim_end(), unit);
                }
            }
        }
    }
    (trimmed, "")
}

/// 把螢幕摘要（「已偵測 N 個螢幕：主螢幕 1470×875 @ 100%  |  …」）拆成每個螢幕的名稱與規格。
fn screen_rows(summary: &str) -> Vec<(String, String)> {
    let body = summary.split_once('：').map_or(summary, |(_, rest)| rest);
    body.split('|')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once(' ') {
            Some((name, spec)) => (
                name.to_string(),
                spec.replace('×', " × ").replace(" @ ", " · "),
            ),
            None => (part.to_string(), String::new()),
        })
        .collect()
}

/// 管理中心動作區要列出的動作（保留在 `[[actions]]` 中的原始索引）：略過只是快速切換某個設定的動作。
fn manager_action_indices(manifest: &WidgetManifest) -> Vec<(usize, &WidgetActionDecl)> {
    manifest
        .actions
        .iter()
        .enumerate()
        .filter(|(_, act)| act.shown_in_manager())
        .collect()
}

/// 依標籤決定的按鈕寬度。
fn button_width(dwrite: &IDWriteFactory, label: &str) -> f32 {
    (measure_ui_text(dwrite, label, 13.0, 400) + 24.0)
        .ceil()
        .max(CONTROL_H)
}

unsafe fn draw_mac_button(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    rect: D2D_RECT_F,
    label: &str,
    kind: ButtonKind,
    hovered: bool,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    // 膠囊形（圓角 = 高度一半），與小工具內的按鈕、macOS 26 的按鈕外形一致
    let radius = (rect.bottom - rect.top) * 0.5;
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    };
    let (bg_col, text_col) = match kind {
        ButtonKind::Primary => (
            if hovered {
                colors.accent_hover
            } else {
                colors.accent
            },
            colors.accent_text,
        ),
        // 停用：外形與一般按鈕相同（仍看得出是按鈕），只有文字轉淡
        ButtonKind::Disabled => (
            if colors.high_contrast {
                colors.window_bg
            } else {
                scale_alpha(colors.control_bg, 0.8)
            },
            if colors.high_contrast {
                colors.disabled_text
            } else {
                colors.text_muted
            },
        ),
        ButtonKind::Normal | ButtonKind::Destructive => (
            if hovered {
                colors.control_hover
            } else {
                colors.control_bg
            },
            if colors.high_contrast && hovered {
                // 高對比的滑鼠停留提示（COLOR_HOTLIGHT）
                colors.link_text
            } else if kind == ButtonKind::Destructive {
                colors.danger_text
            } else {
                colors.text_primary
            },
        ),
    };

    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if kind != ButtonKind::Primary && kind != ButtonKind::Disabled {
            draw_control_shadow(ctx, rect, radius, colors)?;
        }
        let bg = solid(ctx, bg_col)?;
        ctx.FillRoundedRectangle(&raw const rr, &bg);
        if kind != ButtonKind::Primary || colors.high_contrast {
            // 高對比：強調色按鈕也有實線外框（預設按鈕再加粗，不只靠顏色區分）
            let width = if colors.high_contrast && kind == ButtonKind::Primary {
                2.0
            } else {
                1.0
            };
            let border = if kind == ButtonKind::Disabled {
                if colors.high_contrast {
                    colors.disabled_text
                } else {
                    colors.control_border
                }
            } else {
                colors.control_border
            };
            stroke_inset_rounded(ctx, rect, radius, border, width)?;
        } else if let Some(hairline) = colors.accent_border {
            // 淺色強調色在卡片上看不出按鈕邊界：加髮絲外框（`FP-23`）
            stroke_inset_rounded(ctx, rect, radius, hairline, 0.5)?;
        }
        draw_ui_text(ctx, dwrite, label, 13.0, 400, rect, text_col, 1)
    }
}

/// 以實際字型量測單行文字寬度 (DIP)；失敗時退回保守估算。
fn measure_ui_text(dwrite: &IDWriteFactory, text: &str, size: f32, weight: u16) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let key = text_cache::MeasureKey {
        text: text.to_string(),
        size: size.to_bits(),
        weight,
        width: None,
    };
    if let Some(known) = text_cache::measured(&key) {
        return known;
    }
    let approx: f32 = text
        .chars()
        .map(|c| if c.is_ascii() { size * 0.58 } else { size })
        .sum();
    let wide: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: `wide` 的生命週期涵蓋 `CreateTextLayout` 與 `GetMetrics` 呼叫。
    unsafe {
        let Ok(format) = with_ui_fonts(dwrite, |fonts| {
            fonts.create_format(dwrite, size, soften_weight(weight))
        }) else {
            return approx;
        };
        let Ok(layout) = dwrite.CreateTextLayout(&wide, &format, 4096.0, 64.0) else {
            return approx;
        };
        with_ui_fonts(dwrite, |fonts| {
            fonts.refine_layout(&layout, wide.len(), size, true);
            fonts.soften_cjk_runs(&layout, &wide, weight);
        });
        let mut metrics = windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&raw mut metrics).is_ok() {
            text_cache::keep_measure(key, metrics.widthIncludingTrailingWhitespace);
            metrics.widthIncludingTrailingWhitespace
        } else {
            approx
        }
    }
}

/// 文字在 `width` 寬度內自動換行後的實際行數（以與繪製相同的字型與排版規則量測；失敗時以字寬估算）。
fn measure_wrapped_lines(
    dwrite: &IDWriteFactory,
    text: &str,
    size: f32,
    weight: u16,
    width: f32,
) -> u32 {
    if text.is_empty() {
        return 0;
    }
    let key = text_cache::MeasureKey {
        text: text.to_string(),
        size: size.to_bits(),
        weight,
        width: Some(width.to_bits()),
    };
    if let Some(known) = text_cache::measured(&key) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        return known as u32;
    }
    let estimate = || {
        let w = measure_ui_text(dwrite, text, size, weight);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let lines = (w / width.max(1.0)).ceil().max(1.0) as u32;
        lines
    };
    let wide: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: `wide` 的生命週期涵蓋 `CreateTextLayout` 與 `GetMetrics` 呼叫。
    unsafe {
        let Ok(format) = with_ui_fonts(dwrite, |fonts| {
            fonts.create_format(dwrite, size, soften_weight(weight))
        }) else {
            return estimate();
        };
        let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
        let Ok(layout) = dwrite.CreateTextLayout(&wide, &format, width.max(1.0), 4096.0) else {
            return estimate();
        };
        with_ui_fonts(dwrite, |fonts| {
            fonts.refine_layout(&layout, wide.len(), size, true);
            fonts.soften_cjk_runs(&layout, &wide, weight);
        });
        let mut metrics = windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&raw mut metrics).is_ok() {
            let lines = metrics.lineCount.max(1);
            #[allow(clippy::cast_precision_loss)]
            text_cache::keep_measure(key, lines as f32);
            lines
        } else {
            estimate()
        }
    }
}

thread_local! {
    /// 管理中心共用字體系統（與桌面卡片同一套排印規則；視窗關閉時釋放）。
    static UI_FONTS: std::cell::RefCell<Option<FontSystem>> =
        const { std::cell::RefCell::new(None) };
}

/// 以管理中心共用字體系統執行 `f`（首次使用時延遲建立）。
fn with_ui_fonts<R>(dwrite: &IDWriteFactory, f: impl FnOnce(&FontSystem) -> R) -> R {
    UI_FONTS.with(|cell| {
        let mut slot = cell.borrow_mut();
        f(slot.get_or_insert_with(|| FontSystem::new(dwrite)))
    })
}

/// 釋放管理中心字體系統（視窗關閉後呼叫，維持非常駐 UI 零殘留）。
fn release_ui_fonts() {
    UI_FONTS.with(|cell| {
        cell.borrow_mut().take();
    });
    text_cache::clear();
}

/// 管理中心以 `font_px` 實體像素渲染文字時適用的 GDI 字族（M02-⑤：
/// 原生 `EDIT` 控制項與 D2D 的字族選擇統一）。`scale` 為 px/DIP 比例；
/// 換算回 DIP 後依 `FontSystem::family_for_size` 的 display/text 分流規則回傳字族名。
/// 字體系統尚未建立時回傳 `None`，由呼叫端退回既有字族。
pub(super) fn ui_family_for_font_px(font_px: i32, scale: f32) -> Option<String> {
    // font_px 換算回 DIP：13 DIP 文字一律落在 text 字族（< 20 DIP 門檻）。
    #[allow(clippy::cast_precision_loss)]
    let dip = (font_px.max(1) as f32) / scale.max(0.5);
    UI_FONTS.with(|cell| {
        let guard = cell.try_borrow().ok()?;
        let fonts = guard.as_ref()?;
        Some(fonts.family_for_size(dip).to_string())
    })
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
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        draw_ui_text_in(
            ctx,
            dwrite,
            text,
            TextStyle {
                size,
                weight,
                align,
                wrap: false,
                top: false,
            },
            rect,
            color,
        )
    }
}

/// 同 [`draw_ui_text`]，但文字在 `rect` 寬度內自動換行（超出高度的部分以刪節號收尾）。
unsafe fn draw_ui_paragraph(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    text: &str,
    size: f32,
    rect: D2D_RECT_F,
    color: ColorRgba,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        draw_ui_text_in(
            ctx,
            dwrite,
            text,
            TextStyle {
                size,
                weight: 400,
                align: 0,
                wrap: true,
                top: false,
            },
            rect,
            color,
        )
    }
}

/// 同 [`draw_ui_paragraph`]，但第一行貼齊 `rect` 頂端（多行說明的列高由
/// [`measure_paragraph_lines`] 決定，行數少於預留時不會在上方留空）。
unsafe fn draw_ui_paragraph_top(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    text: &str,
    size: f32,
    rect: D2D_RECT_F,
    color: ColorRgba,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        draw_ui_text_in(
            ctx,
            dwrite,
            text,
            TextStyle {
                size,
                weight: 400,
                align: 0,
                wrap: true,
                top: true,
            },
            rect,
            color,
        )
    }
}

/// 以 `DirectWrite` 量測一段文字在 `width` 內自動換行後的行數（無法量測時以字寬估算）。
fn measure_paragraph_lines(dwrite: &IDWriteFactory, text: &str, size: f32, width: f32) -> u32 {
    if text.is_empty() {
        return 0;
    }
    let estimate = || {
        let total = measure_ui_text(dwrite, text, size, 400);
        // 估算值只用來決定列高，取整後至少一行
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let lines = (total / width.max(1.0)).ceil().max(1.0) as u32;
        lines
    };
    let wide: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: `wide` 的生命週期涵蓋 `CreateTextLayout` 與 `GetMetrics` 呼叫。
    unsafe {
        let Ok(format) = with_ui_fonts(dwrite, |fonts| {
            fonts.create_format(dwrite, size, soften_weight(400))
        }) else {
            return estimate();
        };
        let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
        let Ok(layout) = dwrite.CreateTextLayout(&wide, &format, width.max(1.0), 4096.0) else {
            return estimate();
        };
        with_ui_fonts(dwrite, |fonts| {
            fonts.refine_layout(&layout, wide.len(), size, true);
            fonts.soften_cjk_runs(&layout, &wide, 400);
        });
        let mut metrics = windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&raw mut metrics).is_ok() {
            metrics.lineCount.max(1)
        } else {
            estimate()
        }
    }
}

/// 文字樣式：字級、字重、對齊（0 靠左、1 置中、2 靠右）、是否自動換行，以及是否靠上（預設垂直置中）。
#[derive(Debug, Clone, Copy)]
struct TextStyle {
    size: f32,
    weight: u16,
    align: u8,
    wrap: bool,
    top: bool,
}

unsafe fn draw_ui_text_in(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    text: &str,
    style: TextStyle,
    rect: D2D_RECT_F,
    color: ColorRgba,
) -> Result<(), RenderError> {
    let TextStyle {
        size,
        weight,
        align,
        wrap,
        top,
    } = style;
    if text.is_empty() || retained::culled(&rect) {
        return Ok(());
    }
    let key = text_cache::LayoutKey {
        text: text.to_string(),
        size: size.to_bits(),
        weight,
        align,
        wrap,
        top,
        width: (rect.right - rect.left).max(1.0).to_bits(),
        height: (rect.bottom - rect.top).max(1.0).to_bits(),
    };
    let layout = if let Some(layout) = text_cache::layout(&key) {
        layout
    } else {
        let layout = create_ui_layout(dwrite, text, style, &rect)?;
        text_cache::keep_layout(key, layout.clone());
        layout
    };
    // SAFETY: `ctx` 位於有效的繪製區間（呼叫端保證）；排版物件由快取與這裡共同持有。
    unsafe {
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
    }
    Ok(())
}

/// 依樣式排版一段文字（放不下時以省略號結尾）。
fn create_ui_layout(
    dwrite: &IDWriteFactory,
    text: &str,
    style: TextStyle,
    rect: &D2D_RECT_F,
) -> Result<IDWriteTextLayout, RenderError> {
    let TextStyle {
        size,
        weight,
        align,
        wrap,
        top,
    } = style;
    let wide: Vec<u16> = text.encode_utf16().collect();
    let soft_weight = soften_weight(weight);
    // SAFETY: `wide` 的生命週期涵蓋 `CreateTextLayout`；格式與排版物件由有效的 `dwrite` 建立。
    unsafe {
        let format = with_ui_fonts(dwrite, |fonts| {
            fonts.create_format(dwrite, size, soft_weight)
        })
        .map_err(|e| RenderError::DeviceInit(format!("CreateTextFormat(manager): {e}")))?;
        let _ = format.SetTextAlignment(match align {
            1 => DWRITE_TEXT_ALIGNMENT_CENTER,
            2 => DWRITE_TEXT_ALIGNMENT_TRAILING,
            _ => DWRITE_TEXT_ALIGNMENT_LEADING,
        });
        let _ = format.SetParagraphAlignment(if top {
            windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT_NEAR
        } else {
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER
        });
        if wrap {
            let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
        }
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
        with_ui_fonts(dwrite, |fonts| {
            fonts.refine_layout(&layout, wide.len(), size, true);
            fonts.soften_cjk_runs(&layout, &wide, weight);
        });
        Ok(layout)
    }
}

/// 同意面板的寬度、外距與權限列高（DIP）。
const SHEET_W: f32 = 480.0;
const SHEET_MARGIN_Y: f32 = 34.0;
const SHEET_PAD: f32 = 22.0;
const SHEET_ROW_H: f32 = 42.0;
const SHEET_FOOTER_H: f32 = 56.0;

/// 權限類別的識別色（同意面板每列前的小圓點）。
const fn permission_dot_color(category: deskkit_common::PermissionCategory) -> ColorRgba {
    use deskkit_common::PermissionCategory as C;
    match category {
        C::SystemInfo => ColorRgba::new(0.20, 0.60, 1.0, 1.0),
        C::Network => ColorRgba::new(0.19, 0.74, 0.70, 1.0),
        C::Storage => ColorRgba::new(1.0, 0.62, 0.04, 1.0),
        C::Clipboard => ColorRgba::new(0.69, 0.42, 0.94, 1.0),
        C::ExternalLink => ColorRgba::new(0.37, 0.36, 0.90, 1.0),
        C::HostAction => ColorRgba::new(1.0, 0.27, 0.23, 1.0),
        C::Notification => ColorRgba::new(1.0, 0.80, 0.0, 1.0),
    }
}

/// 同意面板頂部（標題到權限清單之前）的高度。
fn consent_header_height(summary: &ConsentSummary) -> f32 {
    let mut h = 20.0 + 26.0 + 18.0 * 3.0 + 10.0;
    if summary.claims_official_id {
        h += 40.0;
    }
    h + 24.0
}

/// 同意面板的版面（DIP）。
#[derive(Debug, Clone, Copy)]
struct SheetGeom {
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    text_l: f32,
    text_r: f32,
    /// 權限清單可見高度
    list_view: f32,
    /// 權限清單完整高度
    list_full: f32,
}

/// 權限列標題與說明的行高（DIP）。
const SHEET_TITLE_LINE_H: f32 = 18.0;
const SHEET_DETAIL_LINE_H: f32 = 16.0;

/// 實際行數限制在 `1..=max_lines`（超過上限的部分由繪製時的省略號處理）。
fn clamp_lines(lines: u32, max_lines: u8) -> u8 {
    u8::try_from(lines.max(1))
        .unwrap_or(max_lines)
        .min(max_lines)
}

/// 一列權限的高度：標題最多兩行、說明最多三行，列高隨內容增加（不截斷）。
fn consent_row_height(title_lines: u8, detail_lines: u8) -> f32 {
    (6.0 + f32::from(title_lines) * SHEET_TITLE_LINE_H
        + 2.0
        + f32::from(detail_lines) * SHEET_DETAIL_LINE_H
        + 8.0)
        .max(SHEET_ROW_H)
}

/// 權限列的排版（標題與說明的行數、列高）。
#[derive(Debug, Clone, Copy, PartialEq)]
struct ConsentRowLayout {
    title_lines: u8,
    detail_lines: u8,
    height: f32,
}

/// 依實際字寬計算每一列的排版。標題右側有「新增」或「較高風險」標籤時可用寬度較窄。
fn consent_row_layouts(dwrite: &IDWriteFactory, summary: &ConsentSummary) -> Vec<ConsentRowLayout> {
    let text_w = SHEET_W - 2.0 * SHEET_PAD - 14.0;
    summary
        .items
        .iter()
        .map(|item| {
            let tags_w = consent_tags(item)
                .iter()
                .map(|(label, _)| measure_ui_text(dwrite, label, 11.0, 600) + 18.0)
                .sum::<f32>();
            let title_lines = clamp_lines(
                measure_wrapped_lines(dwrite, &item.title, 13.0, 500, text_w - tags_w),
                2,
            );
            let detail_lines = if item.detail.is_empty() {
                0
            } else {
                clamp_lines(
                    measure_wrapped_lines(dwrite, &item.detail, 12.0, 400, text_w),
                    3,
                )
            };
            ConsentRowLayout {
                title_lines,
                detail_lines,
                height: consent_row_height(title_lines, detail_lines),
            }
        })
        .collect()
}

/// 權限列標題右側的標籤：`(文字, 是否為警示)`。
fn consent_tags(item: &deskkit_common::PermissionItem) -> Vec<(&'static str, bool)> {
    let mut tags = Vec::new();
    if item.high_risk {
        tags.push((deskkit_common::consent::HIGH_RISK_MARK, true));
    }
    if item.newly_added {
        tags.push(("新增", false));
    }
    tags
}

impl SheetGeom {
    fn for_summary(
        summary: &ConsentSummary,
        rows: &[ConsentRowLayout],
        win_w: f32,
        win_h: f32,
    ) -> Self {
        let header_h = consent_header_height(summary);
        let list_full: f32 = rows.iter().map(|r| r.height).sum();
        let removed_h = if summary.removed_titles.is_empty() {
            0.0
        } else {
            26.0
        };
        let max_sheet_h = win_h - 2.0 * SHEET_MARGIN_Y;
        let list_view = list_full
            .min(max_sheet_h - header_h - removed_h - SHEET_FOOTER_H - 8.0)
            .max(0.0);
        let sheet_h = header_h + list_view + removed_h + SHEET_FOOTER_H + 8.0;
        let left = (win_w - SHEET_W) * 0.5;
        let top = ((win_h - sheet_h) * 0.5).max(SHEET_MARGIN_Y);
        Self {
            left,
            right: left + SHEET_W,
            top,
            bottom: top + sheet_h,
            text_l: left + SHEET_PAD,
            text_r: left + SHEET_W - SHEET_PAD,
            list_view,
            list_full,
        }
    }
}

/// 繪製安裝同意面板（macOS 風格的工作表：半透明遮罩 + 置中卡片）。
///
/// 「取消」是預設按鈕（強調色、最右側，Enter 與 Esc 皆為取消）；「安裝」是一般按鈕，必須明確點擊。
/// 繪製後點擊範圍只剩面板上的按鈕，底下的設定頁不會誤觸。
unsafe fn paint_consent_sheet(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    colors: &ManagerColors,
    ui: &mut ManagerUiState,
) -> Result<(), RenderError> {
    let Some(view) = ui.consent.clone() else {
        return Ok(());
    };
    let rows = consent_row_layouts(dwrite, &view.summary);
    let geom = SheetGeom::for_summary(
        &view.summary,
        &rows,
        ui.window_width_dip,
        ui.window_height_dip,
    );
    ui.consent_scroll_max = (geom.list_full - geom.list_view).max(0.0);
    ui.consent_scroll = ui.consent_scroll.clamp(0.0, ui.consent_scroll_max);
    let light = matches!(ui.theme, ThemeMode::Light);
    let corner_r = if ui.window_maximized {
        0.0
    } else {
        MANAGER_RADIUS_DIP
    };
    // SAFETY: 呼叫端保證位於有效的 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        paint_sheet_backdrop(
            ctx,
            &geom,
            ui.window_width_dip,
            ui.window_height_dip,
            corner_r,
            light,
            colors,
        )?;
        let y = paint_consent_header(ctx, dwrite, colors, &geom, &view)?;
        let list = ConsentList {
            summary: &view.summary,
            rows: &rows,
            top: y,
        };
        paint_consent_list(ctx, dwrite, colors, &geom, &list, ui)?;
        let (install, cancel) = paint_consent_footer(ctx, dwrite, colors, &geom, ui)?;
        // 螢幕閱讀器：標題、說明與每一列權限（捲出清單範圍的列也提供）
        let heights: Vec<f32> = rows.iter().map(|r| r.height).collect();
        ui.consent_list_view = geom.list_view;
        ui.info_zones = a11y::consent_info_zones(
            &view,
            crate::focus::FocusRect::new(geom.left, geom.top, geom.right, geom.bottom),
            &heights,
            y,
            geom.list_view,
            ui.consent_scroll,
        );
        // 面板開啟期間只接受面板按鈕
        ui.hits.clear();
        ui.hits.push(HitZone {
            id: HitId::ConsentInstall,
            rect: install,
        });
        ui.hits.push(HitZone {
            id: HitId::ConsentCancel,
            rect: cancel,
        });
    }
    Ok(())
}

/// 面板投影向外延伸的範圍（DIP）。
const SHEET_SHADOW_EXTENT: f32 = 28.0;
/// 面板投影的高斯模糊標準差（DIP）。
const SHEET_SHADOW_SIGMA: f32 = 12.0;
/// 面板投影往下的位移（DIP）。
const SHEET_SHADOW_OFFSET_Y: f32 = 6.0;
/// 後備投影的疊層數（每 0.25 DIP 一層）。
const SHEET_SHADOW_STEPS: u16 = 112;
/// 淺色主題投影最濃處的不透明度。
const SHEET_SHADOW_ALPHA_LIGHT: f32 = 0.12;
/// 深色主題投影最濃處的不透明度。
const SHEET_SHADOW_ALPHA_DARK: f32 = 0.30;

/// 平滑投影的疊層（由外而內，`(向外延伸, 不透明度)`）。
///
/// 距離面板邊緣 `d` 處被所有延伸 ≥ `d` 的層覆蓋，疊加後的濃度為
/// `max_alpha × (1 − smoothstep(d / extent))`：由內往外單調變淡、斜率連續，
/// 每一層只多出一點點濃度，所以看不到環紋。
fn smooth_shadow_layers(extent: f32, max_alpha: f32, steps: u16) -> Vec<(f32, f32)> {
    let steps = steps.max(1);
    let coverage = |spread: f32| {
        let t = (spread / extent).clamp(0.0, 1.0);
        max_alpha * (1.0 - t * t * (3.0 - 2.0 * t))
    };
    let mut layers = Vec::with_capacity(usize::from(steps));
    let mut covered = 0.0_f32;
    for k in 1..=steps {
        let spread = extent * f32::from(steps - k) / f32::from(steps);
        let target = coverage(spread);
        // 疊上 alpha = a 後：1 − (1 − covered)(1 − a) = target
        let alpha = 1.0 - (1.0 - target) / (1.0 - covered).max(f32::EPSILON);
        layers.push((spread, alpha.max(0.0)));
        covered = target;
    }
    layers
}

/// 遮罩、投影與面板底色。
unsafe fn paint_sheet_backdrop(
    ctx: &ID2D1DeviceContext,
    geom: &SheetGeom,
    win_w: f32,
    win_h: f32,
    corner_r: f32,
    light: bool,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        if !colors.high_contrast {
            paint_sheet_scrim_and_shadow(ctx, geom, win_w, win_h, corner_r, light)?;
        }
        let sheet_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: geom.left,
                top: geom.top,
                right: geom.right,
                bottom: geom.bottom,
            },
            radiusX: SHEET_RADIUS_DIP,
            radiusY: SHEET_RADIUS_DIP,
        };
        ctx.FillRoundedRectangle(&raw const sheet_rr, &solid(ctx, colors.sheet_bg)?);
        if colors.high_contrast {
            // 高對比：沒有遮罩與投影，面板以 2 DIP 實線框與底下的內容分開
            stroke_inset_rounded(
                ctx,
                sheet_rr.rect,
                SHEET_RADIUS_DIP,
                colors.card_border,
                2.0,
            )?;
            return Ok(());
        }
        // 面板切邊：四周均勻的 1px 髮絲線（與群組卡片同一語彙）
        let edge = if light {
            ColorRgba::new(0.0, 0.0, 0.0, 0.08)
        } else {
            ColorRgba::new(1.0, 1.0, 1.0, 0.10)
        };
        ctx.DrawRoundedRectangle(&raw const sheet_rr, &solid(ctx, edge)?, 1.0, None);
    }
    Ok(())
}

/// 以 Direct2D 陰影效果繪製 `rr` 的高斯模糊投影（往下位移 `offset_y` DIP）。
/// 效果在浮點精度中運算後一次合成，不會像多層半透明疊加那樣在 8 位元目標上累積量化誤差。
/// 無法建立效果時回傳 `false`（呼叫端改用後備畫法）。
unsafe fn draw_gaussian_shadow(
    ctx: &ID2D1DeviceContext,
    rr: &D2D1_ROUNDED_RECT,
    sigma: f32,
    alpha: f32,
    offset_y: f32,
) -> bool {
    // SAFETY: 呼叫端保證位於有效繪製階段；繪製目標暫時切到命令清單，記錄完立刻還原。
    unsafe {
        let Ok(previous) = ctx.GetTarget() else {
            return false;
        };
        let Ok(list) = ctx.CreateCommandList() else {
            return false;
        };
        ctx.SetTarget(&list);
        if let Ok(black) = solid(ctx, ColorRgba::new(0.0, 0.0, 0.0, 1.0)) {
            ctx.FillRoundedRectangle(&raw const *rr, &black);
        }
        ctx.SetTarget(&previous);
        if list.Close().is_err() {
            return false;
        }
        let Ok(effect) = ctx.CreateEffect(&CLSID_D2D1Shadow) else {
            return false;
        };
        effect.SetInput(0, &list, true);
        let color: [f32; 4] = [0.0, 0.0, 0.0, alpha];
        let color_bytes: Vec<u8> = color.iter().flat_map(|c| c.to_le_bytes()).collect();
        let ok = effect
            .SetValue(
                u32::try_from(D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION.0).unwrap_or(0),
                D2D1_PROPERTY_TYPE_UNKNOWN,
                &sigma.to_le_bytes(),
            )
            .is_ok()
            && effect
                .SetValue(
                    u32::try_from(D2D1_SHADOW_PROP_COLOR.0).unwrap_or(1),
                    D2D1_PROPERTY_TYPE_UNKNOWN,
                    &color_bytes,
                )
                .is_ok();
        let Ok(output) = effect.GetOutput() else {
            return false;
        };
        if !ok {
            return false;
        }
        let offset = Vector2 {
            X: 0.0,
            Y: offset_y,
        };
        ctx.DrawImage(
            &output,
            Some(&raw const offset),
            None,
            D2D1_INTERPOLATION_MODE_LINEAR,
            D2D1_COMPOSITE_MODE_SOURCE_OVER,
        );
        true
    }
}

/// 同意面板後方的遮罩與平滑投影（高對比不畫）。
unsafe fn paint_sheet_scrim_and_shadow(
    ctx: &ID2D1DeviceContext,
    geom: &SheetGeom,
    win_w: f32,
    win_h: f32,
    corner_r: f32,
    light: bool,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let scrim = solid(
            ctx,
            ColorRgba::new(0.0, 0.0, 0.0, if light { 0.20 } else { 0.42 }),
        )?;
        let scrim_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: win_w,
                bottom: win_h,
            },
            radiusX: corner_r,
            radiusY: corner_r,
        };
        ctx.FillRoundedRectangle(&raw const scrim_rr, &scrim);
        let max_alpha = if light {
            SHEET_SHADOW_ALPHA_LIGHT
        } else {
            SHEET_SHADOW_ALPHA_DARK
        };
        // 柔和投影：以 Direct2D 陰影效果（高斯模糊，浮點精度運算後一次合成）繪製，濃度平滑單調地變淡
        let sheet_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: geom.left,
                top: geom.top,
                right: geom.right,
                bottom: geom.bottom,
            },
            radiusX: SHEET_RADIUS_DIP,
            radiusY: SHEET_RADIUS_DIP,
        };
        if draw_gaussian_shadow(
            ctx,
            &sheet_rr,
            SHEET_SHADOW_SIGMA,
            max_alpha,
            SHEET_SHADOW_OFFSET_Y,
        ) {
            return Ok(());
        }
        // 後備（效果無法建立時）：每 0.25 DIP 一層、由外而內疊加，累積濃度依平滑曲線單調變化
        for (spread, alpha) in
            smooth_shadow_layers(SHEET_SHADOW_EXTENT, max_alpha, SHEET_SHADOW_STEPS)
        {
            let shadow = solid(ctx, ColorRgba::new(0.0, 0.0, 0.0, alpha))?;
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: geom.left - spread,
                    top: geom.top - spread + SHEET_SHADOW_OFFSET_Y,
                    right: geom.right + spread,
                    bottom: geom.bottom + spread + SHEET_SHADOW_OFFSET_Y,
                },
                radiusX: SHEET_RADIUS_DIP + spread,
                radiusY: SHEET_RADIUS_DIP + spread,
            };
            ctx.FillRoundedRectangle(&raw const rr, &shadow);
        }
    }
    Ok(())
}

/// 同意面板權限清單上方的說明句。
fn consent_section_title(summary: &ConsentSummary) -> String {
    if summary.items.is_empty() {
        "不要求任何權限：只能顯示畫面，無法連網、讀取系統資訊或執行系統動作。".to_string()
    } else if summary.replaces_version.is_some() {
        match summary.added_count() {
            0 => "要求以下權限（與目前版本相比沒有新增）".to_string(),
            n => format!("要求以下權限（比目前版本新增 {n} 項）"),
        }
    } else {
        "要求以下權限".to_string()
    }
}

/// 標題、版本／作者／來源與警告；回傳權限清單的頂端。
unsafe fn paint_consent_header(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    colors: &ManagerColors,
    geom: &SheetGeom,
    view: &ManagerConsentView,
) -> Result<f32, RenderError> {
    let summary = &view.summary;
    let text = |y: f32, h: f32| D2D_RECT_F {
        left: geom.text_l,
        top: y,
        right: geom.text_r,
        bottom: y + h,
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let mut y = geom.top + 20.0;
        draw_ui_text(
            ctx,
            dwrite,
            &a11y::consent_title(view),
            14.0,
            600,
            text(y, 22.0),
            colors.text_primary,
            0,
        )?;
        y += 26.0;
        // 版本、作者、來源三行；社群小工具是版本、來源與怎麼安裝（官方識別碼警告另外以警示色畫在下面）
        let lines = a11y::consent_detail_lines(view);
        for line in lines.iter().take(3) {
            draw_ui_text(
                ctx,
                dwrite,
                line,
                12.0,
                400,
                text(y, 18.0),
                colors.text_secondary,
                0,
            )?;
            y += 18.0;
        }
        y += 10.0;
        if summary.claims_official_id {
            draw_ui_text(
                ctx,
                dwrite,
                OFFICIAL_ID_WARNING,
                12.0,
                500,
                text(y, 36.0),
                colors.danger_text,
                0,
            )?;
            y += 40.0;
        }
        draw_ui_text(
            ctx,
            dwrite,
            &consent_section_title(summary),
            12.0,
            600,
            text(y, 18.0),
            colors.text_secondary,
            0,
        )?;
        Ok(y + 24.0)
    }
}

/// 同意面板的權限清單內容與排版。
struct ConsentList<'a> {
    summary: &'a ConsentSummary,
    rows: &'a [ConsentRowLayout],
    /// 清單頂端
    top: f32,
}

/// 權限清單（超出時可用滾輪捲動，底部有漸層與提示）與「不再需要」一行。
unsafe fn paint_consent_list(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    colors: &ManagerColors,
    geom: &SheetGeom,
    list: &ConsentList<'_>,
    ui: &ManagerUiState,
) -> Result<(), RenderError> {
    let y = list.top;
    let summary = list.summary;
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let list_rect = D2D_RECT_F {
            left: geom.text_l - 8.0,
            top: y,
            right: geom.text_r + 8.0,
            bottom: y + geom.list_view,
        };
        if geom.list_view > 0.0 {
            draw_group_card(ctx, list_rect, colors)?;
            ctx.PushAxisAlignedClip(&raw const list_rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            let hair = solid(ctx, colors.hairline)?;
            let mut row_top = y - ui.consent_scroll;
            for (i, (item, row)) in summary.items.iter().zip(list.rows).enumerate() {
                let row_bottom = row_top + row.height;
                if row_bottom >= list_rect.top && row_top <= list_rect.bottom {
                    paint_consent_row(ctx, dwrite, colors, geom, item, *row, row_top)?;
                    if i + 1 < summary.items.len() {
                        ctx.DrawLine(
                            Vector2 {
                                X: geom.text_l + 14.0,
                                Y: row_bottom - 0.5,
                            },
                            Vector2 {
                                X: geom.text_r,
                                Y: row_bottom - 0.5,
                            },
                            &hair,
                            1.0,
                            None,
                        );
                    }
                }
                row_top = row_bottom;
            }
            ctx.PopAxisAlignedClip();
            if ui.consent_scroll < ui.consent_scroll_max - 1.0 {
                let remaining = ((ui.consent_scroll_max - ui.consent_scroll) / SHEET_ROW_H).ceil();
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let hint = format!(
                    "還有更多權限，向下捲動查看（約 {} 項）",
                    remaining.max(1.0) as u32
                );
                draw_ui_text(
                    ctx,
                    dwrite,
                    &hint,
                    11.0,
                    400,
                    D2D_RECT_F {
                        left: geom.text_l,
                        top: list_rect.bottom + 2.0,
                        right: geom.text_r,
                        bottom: list_rect.bottom + 16.0,
                    },
                    colors.text_secondary,
                    2,
                )?;
            }
        }
        if !summary.removed_titles.is_empty() {
            draw_ui_text(
                ctx,
                dwrite,
                &format!("不再需要：{}", summary.removed_titles.join("、")),
                12.0,
                400,
                D2D_RECT_F {
                    left: geom.text_l,
                    top: list_rect.bottom + 6.0,
                    right: geom.text_r,
                    bottom: list_rect.bottom + 24.0,
                },
                colors.text_secondary,
                0,
            )?;
        }
    }
    Ok(())
}

/// 權限列右上角的標籤（「新增」為強調色、「較高風險」為警示色；右緣對齊 `right`），回傳標籤寬度。
unsafe fn draw_row_tag(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    colors: &ManagerColors,
    (label, warning): (&str, bool),
    right: f32,
    row_top: f32,
) -> Result<f32, RenderError> {
    let tag_w = measure_ui_text(dwrite, label, 11.0, 600) + 10.0;
    let tag = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: right - tag_w,
            top: row_top + 7.0,
            right,
            bottom: row_top + 23.0,
        },
        radiusX: 4.0,
        radiusY: 4.0,
    };
    let (fill, text) = if warning {
        (colors.danger_text, colors.accent_text)
    } else {
        (colors.accent, colors.accent_text)
    };
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        ctx.FillRoundedRectangle(&raw const tag, &solid(ctx, fill)?);
        draw_ui_text(ctx, dwrite, label, 11.0, 600, tag.rect, text, 1)?;
    }
    Ok(tag_w)
}
/// 權限清單的一列：類別色點、白話標題（最多兩行；新增或較高風險時附標籤）與說明（最多三行）。
/// 原始識別字（`cpu.utility` 等）不在面板上顯示，只出現在 `wgt` 終端文字與診斷包。
unsafe fn paint_consent_row(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    colors: &ManagerColors,
    geom: &SheetGeom,
    item: &deskkit_common::PermissionItem,
    row: ConsentRowLayout,
    row_top: f32,
) -> Result<(), RenderError> {
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        let dot = D2D1_ELLIPSE {
            point: Vector2 {
                X: geom.text_l + 4.0,
                Y: row_top + 15.0,
            },
            radiusX: 3.5,
            radiusY: 3.5,
        };
        ctx.FillEllipse(
            &raw const dot,
            &solid(
                ctx,
                if colors.high_contrast {
                    colors.text_primary
                } else {
                    permission_dot_color(item.category)
                },
            )?,
        );
        // 標題：右側依序是「較高風險」「新增」標籤，標題可換到第二行
        let mut title_r = geom.text_r;
        for tag in consent_tags(item).into_iter().rev() {
            let tag_w = draw_row_tag(ctx, dwrite, colors, tag, title_r, row_top)?;
            title_r -= tag_w + 8.0;
        }
        let text_l = geom.text_l + 14.0;
        let title_bottom = row_top + 6.0 + f32::from(row.title_lines) * SHEET_TITLE_LINE_H;
        draw_ui_text_in(
            ctx,
            dwrite,
            &item.title,
            TextStyle {
                size: 13.0,
                weight: 500,
                align: 0,
                wrap: true,
                top: false,
            },
            D2D_RECT_F {
                left: text_l,
                top: row_top + 6.0,
                right: title_r,
                bottom: title_bottom + 2.0,
            },
            if item.high_risk {
                colors.danger_text
            } else {
                colors.text_primary
            },
        )?;
        if row.detail_lines == 0 {
            return Ok(());
        }
        draw_ui_text_in(
            ctx,
            dwrite,
            &item.detail,
            TextStyle {
                size: 12.0,
                weight: 400,
                align: 0,
                wrap: true,
                top: false,
            },
            D2D_RECT_F {
                left: text_l,
                top: title_bottom + 2.0,
                right: geom.text_r,
                bottom: title_bottom + 4.0 + f32::from(row.detail_lines) * SHEET_DETAIL_LINE_H,
            },
            colors.text_secondary,
        )
    }
}
/// 底部按鈕（macOS 慣例）：「取消」在左、「安裝」（更新時為「更新」）在最右側；預設按鈕仍是「取消」（強調色，Enter／Esc 都是取消），
/// 「安裝」為一般按鈕，必須明確點選。回傳 `(安裝, 取消)` 的範圍。
unsafe fn paint_consent_footer(
    ctx: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    colors: &ManagerColors,
    geom: &SheetGeom,
    ui: &ManagerUiState,
) -> Result<(D2D_RECT_F, D2D_RECT_F), RenderError> {
    let btn_y = geom.bottom - SHEET_FOOTER_H + (SHEET_FOOTER_H - CONTROL_H) * 0.5;
    let label = ui
        .consent
        .as_ref()
        .map_or("安裝", |view| view.summary.confirm_label());
    let (install, cancel) = consent_footer_buttons(
        geom.text_r,
        btn_y,
        button_width(dwrite, label).max(76.0),
        button_width(dwrite, "取消").max(76.0),
    );
    // SAFETY: 呼叫端保證位於有效繪製階段。
    unsafe {
        draw_mac_button(
            ctx,
            dwrite,
            install,
            label,
            ButtonKind::Normal,
            ui.hovered == Some(HitId::ConsentInstall),
            colors,
        )?;
        draw_mac_button(
            ctx,
            dwrite,
            cancel,
            "取消",
            ButtonKind::Primary,
            ui.hovered == Some(HitId::ConsentCancel),
            colors,
        )?;
        draw_ui_text(
            ctx,
            dwrite,
            "只安裝你信任的來源",
            12.0,
            400,
            D2D_RECT_F {
                left: geom.text_l,
                top: btn_y,
                right: cancel.left - 12.0,
                bottom: btn_y + CONTROL_H,
            },
            colors.text_muted,
            0,
        )?;
    }
    Ok((install, cancel))
}

/// 同意面板底部兩顆按鈕的位置：「安裝」貼齊右緣，「取消」在它左邊。回傳 `(安裝, 取消)`。
fn consent_footer_buttons(
    right: f32,
    top: f32,
    install_w: f32,
    cancel_w: f32,
) -> (D2D_RECT_F, D2D_RECT_F) {
    let install = D2D_RECT_F {
        left: right - install_w,
        top,
        right,
        bottom: top + CONTROL_H,
    };
    let cancel = D2D_RECT_F {
        left: install.left - 10.0 - cancel_w,
        top,
        right: install.left - 10.0,
        bottom: top + CONTROL_H,
    };
    (install, cancel)
}

/// 側邊欄小工具清單（含分組小標）可捲動的最大距離。
fn compute_max_sidebar_scroll(ui: &ManagerUiState) -> f32 {
    gallery::max_sidebar_scroll(ui.sidebar.height, ui.sidebar_list_view_h())
}

/// 可捲動清單上下緣「還有更多」的提示：一般外觀為漸層淡出到底色，高對比為實線（不靠半透明）。
unsafe fn draw_scroll_hints(
    ctx: &ID2D1DeviceContext,
    area: D2D_RECT_F,
    (more_above, more_below): (bool, bool),
    background: ColorRgba,
    colors: &ManagerColors,
) {
    const FADE_H: f32 = 18.0;
    if colors.high_contrast {
        // 高對比不用漸層也不在清單文字上畫線，直接以裁切界線呈現
        return;
    }
    let D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    } = area;
    for (show, edge, dir) in [(more_above, top, 1.0_f32), (more_below, bottom, -1.0)] {
        if !show {
            continue;
        }
        // SAFETY: 呼叫端保證位於有效繪製階段；筆刷與漸層皆在此建立並立即使用。
        unsafe {
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: to_d2d(background),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: to_d2d(scale_alpha(background, 0.0)),
                },
            ];
            let Ok(sc) = ID2D1RenderTarget::CreateGradientStopCollection(
                ctx,
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            ) else {
                continue;
            };
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 { X: left, Y: edge },
                endPoint: Vector2 {
                    X: left,
                    Y: edge + FADE_H * dir,
                },
            };
            if let Ok(gb) = ctx.CreateLinearGradientBrush(&raw const props, None, &sc) {
                let (t, b) = if dir > 0.0 {
                    (edge, edge + FADE_H)
                } else {
                    (edge - FADE_H, edge)
                };
                ctx.FillRectangle(
                    &D2D_RECT_F {
                        left,
                        top: t,
                        right,
                        bottom: b,
                    },
                    &gb,
                );
            }
        }
    }
}

fn compute_max_content_scroll(ui: &ManagerUiState) -> f32 {
    (ui.content_extent - ui.window_height_dip).max(0.0)
}

/// 繪製覆蓋式捲軸：只在捲動進行中出現，停下後隨捲動慣性一起淡出。
unsafe fn draw_overlay_scrollbar(
    ctx: &ID2D1DeviceContext,
    right_x: f32,
    track_top: f32,
    track_h: f32,
    scroll: &SpringVal,
    max_scroll: f32,
    colors: &ManagerColors,
) -> Result<(), RenderError> {
    let alpha = if colors.high_contrast {
        1.0
    } else {
        ((scroll.current - scroll.target).abs() / 6.0).clamp(0.0, 1.0)
    };
    if max_scroll <= 1.0 || track_h <= 20.0 || alpha < 0.02 {
        return Ok(());
    }
    let ratio = (track_h / (track_h + max_scroll)).clamp(0.12, 0.9);
    let thumb_h = (track_h * ratio).max(28.0);
    let progress = (scroll.current / max_scroll).clamp(0.0, 1.0);
    let thumb_y = track_top + (track_h - thumb_h) * progress;
    let thumb_rect = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: right_x - 5.0,
            top: thumb_y,
            right: right_x,
            bottom: thumb_y + thumb_h,
        },
        radiusX: 2.5,
        radiusY: 2.5,
    };
    let bar_col = if colors.high_contrast {
        colors.text_primary
    } else {
        scale_alpha(colors.text_muted, alpha)
    };
    // SAFETY: 呼叫端確保位於有效 `BeginDraw`/`EndDraw` 區間。
    unsafe {
        let b = solid(ctx, bar_col)?;
        ctx.FillRoundedRectangle(&raw const thumb_rect, &b);
    }
    Ok(())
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
    fn text_buttons_end_their_glyphs_at_the_content_edge() {
        // `G1`：字形右緣＝內容邊緣；點擊範圍可延伸到邊緣之外
        let (hit, glyphs) = text_button_rects(26.3, 500.0, (100.0, 40.0), 8.0);
        assert!((glyphs.right - 500.0).abs() < f32::EPSILON);
        assert!((hit.right - 508.0).abs() < f32::EPSILON);
        assert!(hit.left < glyphs.left + 1.0 && hit.left <= 500.0 - 27.0 - 6.0 + 0.01);
        assert!((hit.bottom - hit.top - CONTROL_H).abs() < f32::EPSILON);
    }

    /// WCAG 2.x 相對亮度。
    fn relative_luminance(c: ColorRgba) -> f32 {
        let lin = |v: f32| {
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }

    fn contrast(a: ColorRgba, b: ColorRgba) -> f32 {
        let (la, lb) = (relative_luminance(a), relative_luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    #[test]
    fn high_contrast_colors_are_opaque_system_colors_with_seven_to_one_text() {
        for palette in [
            HighContrastPalette::high_contrast_black(),
            HighContrastPalette::high_contrast_white(),
        ] {
            let c = ManagerColors::resolve(ThemeMode::HighContrast, false, &palette);
            assert!(c.high_contrast);
            // 除了刻意透明的接觸陰影，所有顏色都不透明（高對比不用半透明）
            for color in [
                c.window_bg,
                c.sidebar_bg,
                c.card_bg,
                c.card_border,
                c.text_primary,
                c.text_secondary,
                c.text_muted,
                c.pill_selected,
                c.seg_thumb,
                c.toggle_on,
                c.control_border,
                c.selected_text,
                c.accent_text,
                c.link_text,
                c.disabled_text,
                c.knob,
                c.sheet_bg,
            ] {
                assert!((color.a - 1.0).abs() < f32::EPSILON);
            }
            assert!(c.control_shadow.a.abs() < f32::EPSILON);
            // 文字與背景、選取文字與選取底色、停用文字與背景、連結與背景：都至少 7:1
            for (fg, bg) in [
                (c.text_primary, c.window_bg),
                (c.text_secondary, c.card_bg),
                (c.selected_text, c.pill_selected),
                (c.accent_text, c.accent),
                (c.disabled_text, c.window_bg),
                (c.link_text, c.window_bg),
                (c.badge_glyph(), c.window_bg),
            ] {
                assert!(contrast(fg, bg) >= 7.0, "{fg:?} on {bg:?}");
            }
            // 停用的控制項：文字與外框都改成停用色
            let disabled = c.disabled_controls();
            assert_eq!(disabled.text_primary, palette.gray_text);
            assert_eq!(disabled.control_border, palette.gray_text);
        }
        // 一般主題不受影響
        let dark = ManagerColors::resolve(
            ThemeMode::Dark,
            false,
            &HighContrastPalette::high_contrast_black(),
        );
        assert!(!dark.high_contrast);
    }

    #[test]
    fn system_color_values_are_read_as_bgr() {
        // COLORREF 是 0x00BBGGRR
        let c = colorref_to_rgba(0x0000_80FF);
        assert!((c.r - 1.0).abs() < 1e-6);
        assert!((c.g - 128.0 / 255.0).abs() < 1e-6);
        assert!(c.b.abs() < 1e-6);
        assert!((c.a - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn failed_rows_reserve_space_for_the_reason_only_when_shown() {
        let manifest = WidgetManifest::from_toml_str(
            "[widget]\nid = \"com.example.a\"\nname = \"A\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n",
        )
        .expect("manifest");
        let mut entry = ManagerWidgetEntry {
            instance_key: manifest.widget.id.clone(),
            instance_index: 1,
            manifest,
            source: PackageSource::UserInstalled,
            enabled: false,
            selected_size: WidgetSize::Small2x2,
            config_values: BTreeMap::new(),
            status_note: None,
            load_failed: false,
            safe_mode_paused: false,
            card_changed_settings: Vec::new(),
            content_tag: String::new(),
            tone_override: None,
            category_id: "other".to_string(),
            font_override: None,
        };
        assert!((installed_row_height(&entry) - ROW_H).abs() < f32::EPSILON);
        entry.load_failed = true;
        entry.enabled = true;
        entry.status_note = Some("小工具的檔案可能已損毀".to_string());
        assert!((installed_row_height(&entry) - (ROW_H + FAILED_REASON_H)).abs() < f32::EPSILON);
        entry.enabled = false;
        assert!((installed_row_height(&entry) - ROW_H).abs() < f32::EPSILON);
    }

    /// 距離 `d`（DIP）處所有延伸 ≥ `d` 的層疊加後的不透明度。
    fn shadow_coverage_at(layers: &[(f32, f32)], d: f32) -> f32 {
        1.0 - layers
            .iter()
            .filter(|(spread, _)| *spread >= d)
            .map(|(_, a)| 1.0 - a)
            .product::<f32>()
    }

    #[test]
    fn sheet_shadow_fades_monotonically_without_visible_steps() {
        for max_alpha in [SHEET_SHADOW_ALPHA_LIGHT, SHEET_SHADOW_ALPHA_DARK] {
            let layers = smooth_shadow_layers(SHEET_SHADOW_EXTENT, max_alpha, SHEET_SHADOW_STEPS);
            assert_eq!(layers.len(), usize::from(SHEET_SHADOW_STEPS));
            assert!(layers.windows(2).all(|w| w[0].0 > w[1].0), "由外而內");
            assert!(layers.iter().all(|(_, a)| (0.0..0.05).contains(a)));
            let at_edge = shadow_coverage_at(&layers, 0.0);
            assert!((at_edge - max_alpha).abs() < 1e-4, "{at_edge}");
            assert!(shadow_coverage_at(&layers, SHEET_SHADOW_EXTENT + 0.1) < 1e-6);
            // 每 0.25 DIP 取樣：由內往外單調變淡，且相鄰取樣差距很小（沒有環紋）
            let mut prev = at_edge;
            let mut d = 0.25;
            while d <= SHEET_SHADOW_EXTENT {
                let c = shadow_coverage_at(&layers, d);
                assert!(c <= prev + 1e-6, "d={d}: {c} > {prev}");
                // 即使疊在純白上，相鄰取樣的差距也不到 2 個 8 位元灰階（2 / 255）
                assert!(prev - c < 2.0 / 255.0, "d={d}: 跳了 {}", prev - c);
                prev = c;
                d += 0.25;
            }
        }
    }

    #[test]
    fn clicks_fire_on_release_inside_the_same_control_only() {
        let a = HitId::WidgetShow(0);
        let b = HitId::NavTab(2);
        // 按下 → 放開（同一個控制項）：觸發
        let mut t = PressTracker::default();
        assert!(t.press(Some(a.clone())));
        assert_eq!(t.shown(), Some(&a));
        assert_eq!(t.release(Some(&a)), Some(a.clone()));
        assert_eq!(t.shown(), None);
        // 按下 → 拖出 → 放開：不觸發；拖出時按下狀態消失、拖回來再出現
        let mut t = PressTracker::default();
        t.press(Some(a.clone()));
        assert!(t.moved(None));
        assert_eq!(t.shown(), None);
        assert!(t.moved(Some(&a)));
        assert_eq!(t.shown(), Some(&a));
        assert!(t.moved(Some(&b)));
        assert_eq!(t.release(None), None);
        // 按 A、在 B 放開：不觸發（A 與 B 都不觸發）
        let mut t = PressTracker::default();
        t.press(Some(a.clone()));
        assert_eq!(t.release(Some(&b)), None);
        // 拖出後再拖回來放開：仍算同一個控制項，觸發
        let mut t = PressTracker::default();
        t.press(Some(a.clone()));
        t.moved(None);
        t.moved(Some(&a));
        assert_eq!(t.release(Some(&a)), Some(a.clone()));
        // 沒按下就放開（例如按在空白處）：不觸發
        let mut t = PressTracker::default();
        assert!(!t.press(None));
        assert_eq!(t.release(Some(&a)), None);
        // 失去擷取：取消，不觸發
        let mut t = PressTracker::default();
        t.press(Some(a.clone()));
        assert!(t.cancel());
        assert_eq!(t.release(Some(&a)), None);
        assert!(!t.cancel());
    }

    #[test]
    fn consent_rows_grow_with_wrapped_lines_and_never_shrink_below_one_line() {
        assert_eq!(clamp_lines(0, 2), 1);
        assert_eq!(clamp_lines(1, 2), 1);
        assert_eq!(clamp_lines(2, 2), 2);
        assert_eq!(clamp_lines(7, 3), 3);
        let one = consent_row_height(1, 1);
        let two_titles = consent_row_height(2, 1);
        let long_detail = consent_row_height(2, 3);
        assert!(one >= SHEET_ROW_H);
        assert!((two_titles - one - SHEET_TITLE_LINE_H).abs() < f32::EPSILON);
        assert!((long_detail - two_titles - 2.0 * SHEET_DETAIL_LINE_H).abs() < f32::EPSILON);
        // 高風險項目在標題右側有標籤（標題可用寬度因此變窄）
        let summary = deskkit_common::build_consent_summary(
            &WidgetManifest::from_toml_str(
                "[widget]\nid = \"com.example.links\"\nname = \"Links\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[permissions]\nopen_uri = true\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n",
            )
            .expect("manifest"),
            None,
        );
        assert_eq!(
            consent_tags(&summary.items[0]),
            [(deskkit_common::consent::HIGH_RISK_MARK, true)]
        );
    }

    #[test]
    fn dpi_change_uses_the_suggested_position_and_exact_dip_size() {
        let current = RECT {
            left: 100,
            top: 80,
            right: 100 + 860,
            bottom: 80 + 600,
        };
        let suggested = RECT {
            left: 2000,
            top: 150,
            right: 2000 + 1291,
            bottom: 150 + 900,
        };
        let layout = dpi_change_layout(
            144,
            1.0,
            Some(suggested),
            current,
            MANAGER_WIDTH_DIP,
            MANAGER_HEIGHT_DIP,
        );
        assert!((layout.scale - 1.5).abs() < f32::EPSILON);
        assert_eq!((layout.x, layout.y), (2000, 150));
        #[allow(clippy::cast_possible_truncation)]
        let expected_w = (MANAGER_WIDTH_DIP * 1.5).round() as i32;
        assert_eq!(layout.width, expected_w);
        // 沒有建議矩形：留在原位；異常的 DPI 視為 100%
        let fallback =
            dpi_change_layout(0, 1.0, None, current, MANAGER_WIDTH_DIP, MANAGER_HEIGHT_DIP);
        assert!((fallback.scale - 1.0).abs() < f32::EPSILON);
        assert_eq!((fallback.x, fallback.y), (100, 80));
        // B1：非預設縮放尺寸（如 1120×720）跨螢幕移動時維持使用者縮放後的 DIP 尺寸
        let wide = dpi_change_layout(144, 1.0, Some(suggested), current, 1120.0, 720.0);
        assert_eq!(wide.width, 1680);
        assert_eq!(wide.height, 1080);
        // FP-23：文字大小 150% 時，換螢幕後仍保留同一個介面倍率（DPI × 文字倍率）
        let zoomed = dpi_change_layout(144, 1.5, Some(suggested), current, 1000.0, 600.0);
        assert!((zoomed.scale - 2.25).abs() < 1e-5);
        assert_eq!((zoomed.width, zoomed.height), (2250, 1350));
    }

    #[test]
    fn text_scale_zoom_keeps_viewport_and_stays_on_screen() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let current = RECT {
            left: 1000,
            top: 500,
            right: 1820,
            bottom: 1080,
        };
        // FP-23：文字大小 150%，DIP 版面不變、像素放大，超出工作區時往左上移
        let layout = zoom_change_layout(1.5, current, work, (820.0, 580.0), false);
        assert_eq!((layout.width, layout.height), (1230, 870));
        assert_eq!((layout.x, layout.y), (690, 170));
        // 最大化：像素矩形不變，只換倍率
        let maxed = zoom_change_layout(1.5, current, work, (820.0, 580.0), true);
        assert_eq!((maxed.x, maxed.width), (1000, 820));
        assert!((maxed.scale - 1.5).abs() < f32::EPSILON);
    }

    #[test]
    fn same_dpi_monitor_move_refits_the_text_scale_zoom() {
        // FP-23 / B1：150% 文字大小，從 1920×1080（100%）拖到 1366×768（100%）筆電。同 DPI 時
        // Windows 不送 `WM_DPICHANGED`；拖移結束偵測到換螢幕後走 `refit_zoom_for_work`
        assert!(monitor_moved(0x1001, 0x2002));
        assert!(!monitor_moved(0x1001, 0x1001));
        assert!(!monitor_moved(0, 0x1001), "first sighting is not a move");
        let big_work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let on_big = refit_zoom_for_work(1.5, 1.0, 1.0, big_work, big_work, (820.0, 580.0), false);
        let (_, big_zoom) = on_big.expect("150% text zooms the big monitor");
        assert!((big_zoom - 1.5).abs() < 1e-5);
        // 拖過去後的視窗：仍是 1230×870 px，底部超出 728 px 的工作區
        let small_work = RECT {
            left: 1920,
            top: 0,
            right: 1920 + 1366,
            bottom: 728,
        };
        let dragged = RECT {
            left: 2000,
            top: 40,
            right: 2000 + 1230,
            bottom: 40 + 870,
        };
        let (layout, zoom) = refit_zoom_for_work(
            1.5,
            1.0,
            big_zoom,
            dragged,
            small_work,
            (820.0, 580.0),
            false,
        )
        .expect("smaller work area lowers the zoom");
        // 倍率降到最小版面（740×480）放得下的值，視窗完整留在新螢幕的工作區內
        assert!((1.0..1.5).contains(&zoom), "{zoom}");
        assert!(layout.x >= small_work.left && layout.x + layout.width <= small_work.right);
        assert!(layout.y >= small_work.top && layout.y + layout.height <= small_work.bottom);
        // 拖回大螢幕：倍率恢復 150%；同一螢幕再觸發一次則不重排
        // 傳入的是使用者選的大小（820×580 DIP），不是在小螢幕上夾小後的大小，所以回到原本的像素大小
        let back = refit_zoom_for_work(1.5, 1.0, zoom, dragged, big_work, (820.0, 580.0), false);
        assert!(
            back.is_some_and(|(l, z)| (z - 1.5).abs() < 1e-5 && (l.width, l.height) == (1230, 870))
        );
        // DPI 變更在借用中被延後重試：介面倍率不變但螢幕 DPI 變了（100% → 150%），仍要重排
        let retried = refit_zoom_for_work(1.0, 1.5, 1.0, dragged, big_work, (820.0, 580.0), false);
        assert!(retried.is_some_and(|(l, _)| (l.scale - 1.5).abs() < 1e-5));
        assert!(
            refit_zoom_for_work(1.5, 1.0, zoom, dragged, small_work, (820.0, 580.0), false)
                .is_none()
        );
    }

    #[test]
    fn dpi_change_to_a_smaller_monitor_refits_the_text_scale_zoom() {
        // FP-23 / C2：150% 文字大小，從 2560×1400 @150% DPI 移到 1366×728 @100% DPI 的螢幕
        let small_work = RECT {
            left: 2560,
            top: 0,
            right: 2560 + 1366,
            bottom: 728,
        };
        let suggested = RECT {
            left: 3000,
            top: 100,
            right: 3000 + 1230,
            bottom: 100 + 870,
        };
        let (layout, zoom) = refit_dpi_change(
            96,
            1.5,
            Some(suggested),
            suggested,
            small_work,
            (820.0, 580.0),
        );
        assert!((1.0..1.5).contains(&zoom), "{zoom}");
        assert!((layout.scale - zoom).abs() < 1e-5);
        assert!(layout.x >= small_work.left && layout.x + layout.width <= small_work.right);
        assert!(layout.y >= small_work.top && layout.y + layout.height <= small_work.bottom);
    }

    #[test]
    fn maximized_zoom_change_rescales_the_restore_rect_from_the_restored_dip_size() {
        // FP-23 / C4：最大化時文字大小 100% → 150%，還原矩形 = 還原大小 × 新倍率，左上角不動
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let normal = RECT {
            left: 200,
            top: 100,
            right: 200 + 820,
            bottom: 100 + 580,
        };
        let rect = zoomed_restore_rect(normal, (820.0, 580.0), 1.5, work);
        assert_eq!((rect.left, rect.top), (200, 100));
        assert_eq!(
            (rect.right - rect.left, rect.bottom - rect.top),
            (1230, 870)
        );
        // 放不下時不超過工作區
        let huge = zoomed_restore_rect(normal, (1600.0, 900.0), 2.0, work);
        assert!(huge.right - huge.left <= 1920 && huge.bottom - huge.top <= 1040);
    }

    #[test]
    fn manager_text_scale_layout_never_squeezes_below_min_layout() {
        for (work, dpi) in [((1920, 1040), 1.0), ((1366, 728), 1.0), ((2560, 1400), 1.5)] {
            for text in [1.0, 1.5, 2.25] {
                let layout = manager_text_scale_layout(text, work, dpi, None);
                assert!(layout.fits, "{work:?} @ {dpi} text {text}: {layout:?}");
                assert!(layout.zoom >= 1.0 && layout.zoom <= text + f32::EPSILON);
                // 放大後的像素版面完整放進工作區
                #[allow(clippy::cast_precision_loss)]
                let fits_px =
                    layout.viewport_dip.1 * layout.zoom * dpi <= (work.1 - 24) as f32 + 0.5;
                assert!(fits_px);
            }
        }
        let full = manager_text_scale_layout(1.5, (1920, 1040), 1.0, None);
        assert!((full.zoom - 1.5).abs() < 1e-5);
        assert_eq!(full.viewport_dip, (MANAGER_WIDTH_DIP, MANAGER_HEIGHT_DIP));
        let small = manager_text_scale_layout(1.5, (1366, 728), 1.0, None);
        assert!(small.zoom < 1.5, "small screens cap the zoom");
    }

    #[test]
    fn reduce_motion_snaps_slides_and_segments_but_keeps_short_toggles() {
        let input = ManagerCenterInput {
            theme: ThemeMode::Dark,
            theme_follows_system: false,
            system_light: false,
            system_high_contrast: false,
            high_contrast_palette: None,
            show_welcome: false,
            initial_widget_id: None,
            pending_consent: None,
            locked: false,
            hidden_all: false,
            sonoma_fade: false,
            accent_follows_system: true,
            update_rate: UpdateRate::default(),
            topology_summary: String::new(),
            health_summary: String::new(),
            wireless_summary: String::new(),
            widgets: Vec::new(),
            available: Vec::new(),
            community: ManagerCommunity::default(),
            autostart: AutostartView::default(),
            widget_tone: WidgetToneConfig::default(),
            custom_categories: Vec::new(),
            widget_font: String::new(),
            imported_fonts: Vec::new(),
            fonts_dir: None,
            window_size_dip: None,
            shelf_size: None,
            stacks: Vec::new(),
            stack_undo: None,
            recovery_notice: None,
            update: ManagerUpdateView::default(),
            notify: ManagerNotifyView::default(),
        };
        let mut ui = ManagerUiState::from_input(&input, true, MANAGER_TAB_GALLERY);
        // 切頁滑入、開關、強調色分段同時在動
        ui.content_slide_y = SpringVal::new(12.0);
        ui.content_slide_y.set(0.0);
        ui.content_alpha = SpringVal::new(0.0);
        ui.content_alpha.set(1.0);
        ui.locked = true;
        ui.accent_follows_system = false;
        ui.active_tab = MANAGER_TAB_APPEARANCE;
        ui.sync_targets();
        ui.snap_motion();
        assert!(ui.content_slide_y.current.abs() < f32::EPSILON);
        assert!((ui.accent_seg_x.current - 1.0).abs() < f32::EPSILON);
        assert!(
            (ui.sidebar_sys_pill_y.current - sidebar_sys_y(MANAGER_TAB_APPEARANCE)).abs()
                < f32::EPSILON
        );
        // 淡入淡出保留：透明度不跳
        assert!(ui.content_alpha.current < 0.5);
        // 開關不跳：以較快的彈簧在約 80 ms 內到位（5 個 16 ms 影格）
        assert!(ui.toggle_locked_anim.current < 0.5);
        for _ in 0..5 {
            ui.toggle_locked_anim.step(0.016, REDUCED_MOTION_OMEGA);
        }
        assert!(
            ui.toggle_locked_anim.current > 0.9,
            "{}",
            ui.toggle_locked_anim.current
        );
    }

    #[test]
    fn system_accent_link_keeps_hover_feedback_without_losing_contrast() {
        // FP-23 / B6：系統強調色時連結懸停仍有回饋，且對比不降
        use deskkit_common::system_prefs::{color_from_argb_bytes as argb, contrast_ratio};
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let c = ManagerColors::base_for_theme(theme, false)
                .with_system_accent(Some(argb(255, 0xFF, 0x8C, 0x00)));
            let card = c.card_bg_opaque();
            let hover = link_hover_color(c.link_text, matches!(theme, ThemeMode::Dark));
            assert_ne!(hover, c.link_text);
            assert!(contrast_ratio(hover, card) >= contrast_ratio(c.link_text, card));
        }
    }

    #[test]
    fn focus_ring_and_search_ring_reach_three_to_one_as_painted() {
        // FP-23 / B2：焦點環與搜尋欄聚焦外框以 90% 畫出，以疊在卡片上的實際顏色計算
        use deskkit_common::system_prefs::{MIN_UI_CONTRAST, color_from_argb_bytes as argb};
        let accents = [
            None,
            Some(argb(255, 0xFF, 0xB9, 0x00)),
            Some(argb(255, 0xFF, 0x8C, 0x00)),
            Some(argb(255, 0x00, 0xCC, 0x6A)),
            Some(argb(255, 0x10, 0x7C, 0x10)),
            Some(argb(255, 0x00, 0x32, 0x78)),
            Some(argb(255, 0x00, 0x78, 0xD4)),
        ];
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            for material in [false, true] {
                for accent in accents {
                    let c =
                        ManagerColors::base_for_theme(theme, material).with_system_accent(accent);
                    let card = c.card_bg_opaque();
                    let a = focus_ring::RING_ALPHA;
                    let painted = ColorRgba::new(
                        c.accent_ui.r * a + card.r * (1.0 - a),
                        c.accent_ui.g * a + card.g * (1.0 - a),
                        c.accent_ui.b * a + card.b * (1.0 - a),
                        1.0,
                    );
                    let ratio = deskkit_common::system_prefs::contrast_ratio(painted, card);
                    assert!(ratio >= MIN_UI_CONTRAST, "{theme:?} {accent:?}: {ratio}");
                }
            }
        }
    }

    #[test]
    fn manager_accent_follows_choice_and_passes_contrast_guard() {
        use deskkit_common::system_prefs::{MIN_TEXT_CONTRAST, MIN_UI_CONTRAST, contrast_ratio};
        let orange = ColorRgba::new(1.0, 140.0 / 255.0, 0.0, 1.0);
        let yellow = ColorRgba::new(1.0, 185.0 / 255.0, 0.0, 1.0);
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            // DeskKit 藍（使用者選擇或讀不到系統色）：調校過的主題配色原封不動
            let base = ManagerColors::base_for_theme(theme, false);
            assert_eq!(base.with_system_accent(None), base);
            for accent in [orange, yellow] {
                let c = base.with_system_accent(Some(accent));
                let card = c.card_bg_opaque();
                // 開關軌道就是強調色本身；守門改在圓鈕對軌道
                assert_eq!(c.toggle_on, c.accent);
                assert!(contrast_ratio(c.knob_on, c.toggle_on) >= MIN_UI_CONTRAST - 0.01);
                assert!(contrast_ratio(c.accent_ui, card) >= MIN_UI_CONTRAST - 0.01);
                assert!(contrast_ratio(c.link_text, card) >= MIN_TEXT_CONTRAST - 0.01);
                // 以實際畫出的（略透明）文字色計算
                let a = c.accent_text.a;
                let painted = ColorRgba::new(
                    c.accent_text.r * a + c.accent.r * (1.0 - a),
                    c.accent_text.g * a + c.accent.g * (1.0 - a),
                    c.accent_text.b * a + c.accent.b * (1.0 - a),
                    1.0,
                );
                assert!(contrast_ratio(painted, c.accent) >= MIN_TEXT_CONTRAST - 0.01);
                assert_eq!(c.pill_selected, c.accent);
                assert_eq!(c.selected_text, c.accent_text);
                assert!(c.accent.r > 0.9, "hue is kept: {:?}", c.accent);
                // 狀態點固定綠色，不跟隨強調色
                assert_eq!(c.status_on, base.status_on);
                assert!(c.status_on.g > 0.7 && c.status_on.r < 0.3);
            }
        }
    }

    #[test]
    fn nchittest_classifies_resize_edges_caption_and_client_cleanly() {
        let (w, h) = (1000.0, 680.0);
        // 四角與四邊縮放感應區
        assert_eq!(
            classify_window_nchittest(2.0, 2.0, w, h, false, false, false),
            HTTOPLEFT
        );
        assert_eq!(
            classify_window_nchittest(998.0, 2.0, w, h, false, false, false),
            HTTOPRIGHT
        );
        assert_eq!(
            classify_window_nchittest(2.0, 678.0, w, h, false, false, false),
            HTBOTTOMLEFT
        );
        assert_eq!(
            classify_window_nchittest(998.0, 678.0, w, h, false, false, false),
            HTBOTTOMRIGHT
        );
        assert_eq!(
            classify_window_nchittest(2.0, 300.0, w, h, false, false, false),
            HTLEFT
        );
        assert_eq!(
            classify_window_nchittest(998.0, 300.0, w, h, false, false, false),
            HTRIGHT
        );
        assert_eq!(
            classify_window_nchittest(400.0, 2.0, w, h, false, false, false),
            HTTOP
        );
        assert_eq!(
            classify_window_nchittest(400.0, 678.0, w, h, false, false, false),
            HTBOTTOM
        );
        // 標題列空白區回 HTCAPTION（支援 Aero Snap）；有互動按鈕（右上角視窗控制鈕等）或同意面板開啟時回 HTCLIENT
        assert_eq!(
            classify_window_nchittest(400.0, 20.0, w, h, false, false, false),
            HTCAPTION
        );
        assert_eq!(
            classify_window_nchittest(w - 8.0, 6.0, w, h, false, true, false),
            HTCLIENT
        );
        assert_eq!(
            classify_window_nchittest(400.0, 20.0, w, h, false, false, true),
            HTCLIENT
        );
        // 最大化時停用縮放邊界；最右上角 (w-1, 0) 命中關閉鈕回 HTCLIENT（Fitts's Law）
        assert_eq!(
            classify_window_nchittest(2.0, 300.0, w, h, true, false, false),
            HTCLIENT
        );
        assert_eq!(
            classify_window_nchittest(w - 1.0, 0.0, w, h, true, true, false),
            HTCLIENT
        );
        // 視窗大小夾緊檢查
        assert_eq!(
            clamp_manager_window_dip(None),
            (MANAGER_WIDTH_DIP, MANAGER_HEIGHT_DIP)
        );
        assert_eq!(
            clamp_manager_window_dip(Some((200.0, 100.0))),
            (MANAGER_MIN_WIDTH_DIP, MANAGER_MIN_HEIGHT_DIP)
        );
        assert_eq!(
            clamp_manager_window_dip(Some((1120.0, 720.0))),
            (1120.0, 720.0)
        );
    }

    #[test]
    fn wndproc_borrow_policy_never_blocks_modal_move_or_resize_loops() {
        use windows::Win32::UI::WindowsAndMessaging::{
            WM_MOVE, WM_MOVING, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCMOUSEMOVE, WM_SETCURSOR,
            WM_SIZING, WM_SYSCOMMAND, WM_WINDOWPOSCHANGING,
        };
        // A15 核心不變量：系統模態拖移／縮放入口訊息絕不可借用 `RefCell<WindowRuntime>`，
        // 否則重入的 `WM_WINDOWPOSCHANGED` / `WM_SIZE` / `WM_EXITSIZEMOVE` 會全部被跳過
        for non_borrowing in [
            WM_NCLBUTTONDOWN,
            WM_NCLBUTTONDBLCLK,
            WM_NCMOUSEMOVE,
            WM_SYSCOMMAND,
            WM_NCCALCSIZE,
            WM_ERASEBKGND,
            WM_MOVE,
            WM_MOVING,
            WM_SIZING,
            WM_WINDOWPOSCHANGING,
            WM_SETCURSOR,
        ] {
            assert!(
                !should_borrow_runtime_for_message(non_borrowing),
                "message 0x{non_borrowing:X} must NOT borrow runtime"
            );
        }
        // 需要同步陰影與重算版面的重入訊息必須在白名單內
        for handled in [
            WM_WINDOWPOSCHANGED,
            WM_SIZE,
            WM_ENTERSIZEMOVE,
            WM_EXITSIZEMOVE,
            WM_GETMINMAXINFO,
            WM_NCHITTEST,
            WM_DPICHANGED,
            WM_DISPLAYCHANGE,
            WM_SYSTEM_PREFS_CHANGED,
        ] {
            assert!(
                should_borrow_runtime_for_message(handled),
                "message 0x{handled:X} must be handled"
            );
        }
    }

    #[test]
    fn shadow_sync_plan_tracks_window_moves_and_hides_when_stale_or_maximized() {
        let initial = RECT {
            left: 100,
            top: 120,
            right: 920,
            bottom: 700,
        };
        let moved = RECT {
            left: 480,
            top: 260,
            right: 1300,
            bottom: 840,
        };
        let margin = 108;
        let normal = ShadowWindowState {
            visible: true,
            minimized: false,
            maximized: false,
            shadow_dirty: false,
        };
        assert_eq!(
            compute_shadow_sync_plan(initial, margin, normal),
            ShadowSyncPlan::ShowAt {
                x: -8,
                y: 12,
                width: 820 + 2 * margin,
                height: 580 + 2 * margin,
            }
        );
        // 視窗移動後陰影必須精準跟隨至新座標，不殘留在舊位置
        assert_eq!(
            compute_shadow_sync_plan(moved, margin, normal),
            ShadowSyncPlan::ShowAt {
                x: 480 - margin,
                y: 260 - margin,
                width: 820 + 2 * margin,
                height: 580 + 2 * margin,
            }
        );
        // 隱藏、最小化、最大化或拖曳縮放中陰影尺寸尚未重繪時，一律隱藏避免殘影
        assert_eq!(
            compute_shadow_sync_plan(
                moved,
                margin,
                ShadowWindowState {
                    visible: false,
                    ..normal
                }
            ),
            ShadowSyncPlan::Hide
        );
        assert_eq!(
            compute_shadow_sync_plan(
                moved,
                margin,
                ShadowWindowState {
                    minimized: true,
                    ..normal
                }
            ),
            ShadowSyncPlan::Hide
        );
        assert_eq!(
            compute_shadow_sync_plan(
                moved,
                margin,
                ShadowWindowState {
                    maximized: true,
                    ..normal
                }
            ),
            ShadowSyncPlan::Hide
        );
        assert_eq!(
            compute_shadow_sync_plan(
                moved,
                margin,
                ShadowWindowState {
                    shadow_dirty: true,
                    ..normal
                }
            ),
            ShadowSyncPlan::Hide
        );
    }

    #[test]
    fn top_right_window_controls_align_with_header_and_respect_resize_and_fitts() {
        for w in [MANAGER_MIN_WIDTH_DIP, MANAGER_WIDTH_DIP, 1280.0] {
            let restored = layout_window_caption_controls(w, 0.0, false);
            // Windows 慣例由左至右：最小化 < 最大化 < 關閉，且位於右上角
            assert!(restored.minimize_visual.right < restored.maximize_visual.left);
            assert!(restored.maximize_visual.right < restored.close_visual.left);
            assert!(restored.minimize_visual.left > SIDEBAR_WIDTH_DIP);
            // 與標題列中心 20.0 DIP 精準對齊
            let cy = f32::midpoint(restored.close_visual.top, restored.close_visual.bottom);
            assert!((cy - 20.0).abs() < 0.01);
            // 非最大化時不侵占 6 DIP 上／右縮放邊界
            assert!(restored.close_hit.top >= RESIZE_BORDER_DIP);
            assert!(restored.close_hit.right <= w - RESIZE_BORDER_DIP);
            // 標題保留區不與最左側最小化按鈕重疊
            assert!(w - CAPTION_CONTROLS_RESERVE_DIP <= restored.minimize_visual.left);

            // 最大化時啟用 Fitts's Law 角落延伸命中區（頂緣 0、右緣貼邊 w）
            let maxed = layout_window_caption_controls(w, 0.0, true);
            assert!((maxed.minimize_hit.top - 0.0).abs() < f32::EPSILON);
            assert!((maxed.maximize_hit.top - 0.0).abs() < f32::EPSILON);
            assert!((maxed.close_hit.top - 0.0).abs() < f32::EPSILON);
            assert!((maxed.close_hit.right - w).abs() < f32::EPSILON);
        }

        // 深／淺／高對比、關閉鈕懸停與按下態色彩檢查（P1-2）
        let dark = ManagerColors::for_theme(ThemeMode::Dark, false);
        let light = ManagerColors::for_theme(ThemeMode::Light, false);
        let hc = ManagerColors::high_contrast(&HighContrastPalette::high_contrast_black());
        let (idle_fill, idle_glyph) = caption_button_colors(
            &dark,
            ThemeMode::Dark,
            CaptionButtonVisualState {
                window_active: true,
                hovered: false,
                pressed: false,
                is_close: false,
            },
        );
        assert!(idle_fill.is_none());
        let (_, inactive_glyph) = caption_button_colors(
            &dark,
            ThemeMode::Dark,
            CaptionButtonVisualState {
                window_active: false,
                hovered: false,
                pressed: false,
                is_close: false,
            },
        );
        assert!(inactive_glyph.a < idle_glyph.a);
        let (close_hover_fill, close_hover_glyph) = caption_button_colors(
            &dark,
            ThemeMode::Dark,
            CaptionButtonVisualState {
                window_active: true,
                hovered: true,
                pressed: false,
                is_close: true,
            },
        );
        let close_hover_fill = close_hover_fill.expect("close hover fill");
        assert!(close_hover_fill.r > 0.8 && close_hover_fill.g < 0.3 && close_hover_glyph.r > 0.95);
        let (close_press_fill, _) = caption_button_colors(
            &dark,
            ThemeMode::Dark,
            CaptionButtonVisualState {
                window_active: true,
                hovered: true,
                pressed: true,
                is_close: true,
            },
        );
        let close_press_fill = close_press_fill.expect("close press fill");
        assert!(close_press_fill.r < close_hover_fill.r, "關閉鈕按下應加深");
        let (light_hover_fill, _) = caption_button_colors(
            &light,
            ThemeMode::Light,
            CaptionButtonVisualState {
                window_active: true,
                hovered: true,
                pressed: false,
                is_close: false,
            },
        );
        assert!(light_hover_fill.is_some());
        let (hc_idle_fill, hc_idle_glyph) = caption_button_colors(
            &hc,
            ThemeMode::Dark,
            CaptionButtonVisualState {
                window_active: true,
                hovered: false,
                pressed: false,
                is_close: false,
            },
        );
        assert!(hc_idle_fill.is_some());
        assert_eq!(hc_idle_glyph, hc.text_primary);
        let (hc_press_fill, hc_press_glyph) = caption_button_colors(
            &hc,
            ThemeMode::Dark,
            CaptionButtonVisualState {
                window_active: true,
                hovered: false,
                pressed: true,
                is_close: true,
            },
        );
        assert_eq!(hc_press_fill, Some(hc.accent));
        assert_eq!(hc_press_glyph, hc.selected_text);
    }

    #[test]
    fn scrolled_title_bar_blocks_clickthrough_and_skips_generic_press_overlay() {
        // P1-1 / P1-2：捲動後的標題列攔截點擊、不穿透底層按鈕，且三鍵跳過通用 pressed_overlay_rect
        let mut ui = ManagerUiState::from_input(
            &ManagerCenterInput {
                theme: ThemeMode::Dark,
                theme_follows_system: true,
                system_light: false,
                system_high_contrast: false,
                high_contrast_palette: None,
                show_welcome: false,
                initial_widget_id: None,
                pending_consent: None,
                locked: false,
                hidden_all: false,
                sonoma_fade: false,
                accent_follows_system: true,
                update_rate: UpdateRate::default(),
                topology_summary: String::new(),
                health_summary: String::new(),
                wireless_summary: String::new(),
                widgets: Vec::new(),
                available: Vec::new(),
                community: ManagerCommunity::default(),
                autostart: AutostartView::default(),
                widget_tone: WidgetToneConfig::default(),
                custom_categories: Vec::new(),
                widget_font: String::new(),
                imported_fonts: Vec::new(),
                fonts_dir: None,
                window_size_dip: None,
                shelf_size: None,
                recovery_notice: None,
                stacks: Vec::new(),
                stack_undo: None,
                update: crate::manager_center::ManagerUpdateView::default(),
                notify: ManagerNotifyView::default(),
            },
            false,
            MANAGER_TAB_APPEARANCE,
        );
        ui.window_maximized = true;
        let layout = layout_window_caption_controls(ui.window_width_dip, 0.0, true);
        let bar = D2D_RECT_F {
            left: SIDEBAR_WIDTH_DIP,
            top: 0.0,
            right: ui.window_width_dip,
            bottom: TITLE_BAR_H,
        };
        ui.title_bar_rect = Some(bar);
        // 捲到標題列底下的按鈕（例如「還原預設」）
        ui.hits.push(HitZone {
            id: HitId::ToneReset(ToneTarget::Global),
            rect: bar,
        });
        ui.hits.push(HitZone {
            id: HitId::MaximizeButton,
            rect: layout.maximize_hit,
        });
        ui.hits.push(HitZone {
            id: HitId::CloseButton,
            rect: layout.close_hit,
        });
        // 點擊最大化與關閉之間 4 DIP 間隙：必須回傳 None，絕不可穿透觸發底層 ToneReset
        let gap_x = f32::midpoint(layout.maximize_hit.right, layout.close_hit.left);
        let gap_y = f32::midpoint(layout.close_visual.top, layout.close_visual.bottom);
        assert_eq!(ui.hit_at(gap_x, gap_y), None);
        assert_eq!(ui.hit_at(bar.left + 80.0, 20.0), None);
        // 點擊關閉鈕角落（Fitts's Law）：精準命中 CloseButton
        assert_eq!(
            ui.hit_at(ui.window_width_dip - 1.0, 0.0),
            Some(HitId::CloseButton)
        );
        // 按下三鍵時 pressed_overlay_rect 必須回傳 None（由專屬視覺矩形繪製，不產生拉伸白框）
        ui.press.press(Some(HitId::CloseButton));
        assert_eq!(pressed_overlay_rect(&ui), None);
    }

    #[test]
    fn consent_footer_puts_cancel_left_and_install_right() {
        let (install, cancel) = consent_footer_buttons(500.0, 10.0, 80.0, 76.0);
        assert!((install.right - 500.0).abs() < f32::EPSILON);
        assert!(cancel.right < install.left);
        assert!((install.left - cancel.right - 10.0).abs() < f32::EPSILON);
    }

    #[test]
    #[allow(clippy::too_many_lines)] // 一次列出所有欄位的示意資料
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
            theme_follows_system: true,
            system_light: false,
            system_high_contrast: false,
            high_contrast_palette: None,
            show_welcome: true,
            initial_widget_id: None,
            pending_consent: None,
            locked: false,
            hidden_all: false,
            sonoma_fade: false,
            accent_follows_system: true,
            update_rate: UpdateRate::default(),
            topology_summary: "已偵測 1 個螢幕：主螢幕 2560×1392 @ 100%".to_string(),
            health_summary: "Handles: 256 · GDI: 0 · USER: 14 · 記憶體: 12.0 MiB（健康）"
                .to_string(),
            wireless_summary: "無線週邊：MX Master 3S 78%".to_string(),
            widgets: vec![ManagerWidgetEntry {
                instance_key: manifest.widget.id.clone(),
                instance_index: 1,
                manifest,
                source: PackageSource::UserInstalled,
                enabled: true,
                selected_size: WidgetSize::Small2x2,
                config_values: values,
                status_note: Some("桌面已無空位，暫未顯示".to_string()),
                load_failed: false,
                safe_mode_paused: false,
                card_changed_settings: Vec::new(),
                content_tag: String::new(),
                tone_override: None,
                category_id: "time".to_string(),
                font_override: None,
            }],
            available: Vec::new(),
            community: ManagerCommunity::default(),
            autostart: AutostartView {
                enabled: true,
                caption: "登入 Windows 後自動開啟 DeskKit".to_string(),
                blocked_by_windows: false,
            },
            widget_tone: WidgetToneConfig::default(),
            custom_categories: Vec::new(),
            widget_font: String::new(),
            imported_fonts: Vec::new(),
            fonts_dir: None,
            window_size_dip: None,
            shelf_size: None,
            recovery_notice: None,
            stacks: Vec::new(),
            stack_undo: None,
            update: crate::manager_center::ManagerUpdateView::default(),
            notify: ManagerNotifyView::default(),
        };
        let out = std::env::temp_dir().join("deskkit_dynamic_manager_test.png");
        // 小工具、外觀（含「登入時自動啟動」開關）、系統（含匯出診斷包）、小工具設定頁
        for tab in [0, 1, 2, 3] {
            render_manager_preview_png(&gpu, &input, tab, 1.5, &out).expect("render tab");
            let bytes = std::fs::read(&out).expect("read png");
            assert!(bytes.len() > 2000);
            assert!(bytes.starts_with(b"\x89PNG"));
        }
        // 安裝同意面板（升級、含新增權限）與系統高對比
        let mut with_consent = input;
        with_consent.system_high_contrast = true;
        let summary = deskkit_common::build_consent_summary(
            &with_consent.widgets[0].manifest,
            Some(&with_consent.widgets[0].manifest),
        );
        with_consent.pending_consent = Some(ManagerConsentView {
            summary,
            source_dir: r"C:\Downloads\clock".to_string(),
            community: None,
        });
        render_manager_preview_png(&gpu, &with_consent, 0, 1.5, &out).expect("render consent");
        assert!(std::fs::read(&out).expect("read png").len() > 2000);
        let _ = std::fs::remove_file(&out);
    }

    #[test]
    fn theme_segments_round_trip_and_auto_keeps_manual_choice() {
        assert_eq!(theme_to_seg_index(true, ThemeMode::Light), 0);
        for (idx, theme) in [
            (1, ThemeMode::Dark),
            (2, ThemeMode::Light),
            (3, ThemeMode::Tinted),
        ] {
            assert_eq!(seg_index_to_theme(idx, ThemeMode::Dark), (false, theme));
            assert_eq!(theme_to_seg_index(false, theme), idx);
        }
        // 選「自動」不會丟掉原本手動選的主題（之後切回手動時沿用）
        assert_eq!(
            seg_index_to_theme(0, ThemeMode::Tinted),
            (true, ThemeMode::Tinted)
        );
        assert_eq!(THEME_SEG_LABELS.len(), 4);
    }

    #[test]
    fn initial_tab_follows_requested_widget_and_empty_state_detection() {
        let manifest = WidgetManifest::from_toml_str(
            "[widget]\nid = \"com.example.a\"\nname = \"A\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n",
        )
        .expect("manifest");
        let entry = |id: &str, enabled: bool| {
            let mut m = manifest.clone();
            m.widget.id = id.to_string();
            ManagerWidgetEntry {
                instance_key: m.widget.id.clone(),
                instance_index: 1,
                manifest: m,
                source: PackageSource::Bundled,
                enabled,
                selected_size: WidgetSize::Small2x2,
                config_values: BTreeMap::new(),
                status_note: None,
                load_failed: false,
                safe_mode_paused: false,
                card_changed_settings: Vec::new(),
                content_tag: String::new(),
                tone_override: None,
                category_id: "other".to_string(),
                font_override: None,
            }
        };
        let widgets = vec![entry("com.example.a", false), entry("com.example.b", false)];
        assert!(no_widget_enabled(&widgets));
        assert!(!no_widget_enabled(&[entry("com.example.c", true)]));
        let input = ManagerCenterInput {
            theme: ThemeMode::Dark,
            theme_follows_system: false,
            system_light: false,
            system_high_contrast: false,
            high_contrast_palette: None,
            show_welcome: false,
            initial_widget_id: Some("com.example.b".to_string()),
            pending_consent: None,
            locked: false,
            hidden_all: false,
            sonoma_fade: false,
            accent_follows_system: true,
            update_rate: UpdateRate::default(),
            topology_summary: String::new(),
            health_summary: String::new(),
            wireless_summary: String::new(),
            widgets,
            available: Vec::new(),
            community: ManagerCommunity::default(),
            autostart: AutostartView::default(),
            widget_tone: WidgetToneConfig::default(),
            custom_categories: Vec::new(),
            widget_font: String::new(),
            imported_fonts: Vec::new(),
            fonts_dir: None,
            window_size_dip: None,
            shelf_size: None,
            recovery_notice: None,
            stacks: Vec::new(),
            stack_undo: None,
            update: crate::manager_center::ManagerUpdateView::default(),
            notify: ManagerNotifyView::default(),
        };
        assert_eq!(initial_tab_for(&input), MANAGER_FIRST_WIDGET_TAB + 1);
        let mut missing = input.clone();
        missing.initial_widget_id = Some("com.example.gone".to_string());
        assert_eq!(initial_tab_for(&missing), MANAGER_TAB_GALLERY);
        // 全部停用後回傳的結果維持全部停用（不再強制啟用第一個）
        let ui = ManagerUiState::from_input(&input, false, 0);
        assert!(ui.to_result().widgets.iter().all(|w| !w.enabled));
    }

    #[test]
    fn manager_class_constant_matches_registered_class_name() {
        // SAFETY: `w!` 產生指向靜態、以 NUL 結尾 UTF-16 字串的指標。
        let registered = unsafe { MANAGER_CLASS.to_string() }.expect("utf16");
        assert_eq!(registered, MANAGER_WINDOW_CLASS_NAME);
    }

    #[test]
    fn task_status_drives_busy_state_banner_and_refresh() {
        // 開始：顯示進行中說明一次
        let (busy, banner, refresh) =
            apply_task_status(None, ManagerTaskStatus::Running("正在安裝…".into()));
        assert_eq!(busy.as_deref(), Some("正在安裝…"));
        assert_eq!(banner.as_deref(), Some("正在安裝…"));
        assert!(!refresh);
        // 持續進行中：不重複設定訊息
        let (busy, banner, _) = apply_task_status(
            Some("正在安裝…"),
            ManagerTaskStatus::Running("正在安裝…".into()),
        );
        assert!(busy.is_some());
        assert!(banner.is_none());
        // 成功完成：解除忙碌、顯示結果並重新索取清單
        let (busy, banner, refresh) = apply_task_status(
            Some("正在安裝…"),
            ManagerTaskStatus::Finished {
                message: "已安裝".into(),
                packages_changed: true,
            },
        );
        assert!(busy.is_none());
        assert_eq!(banner.as_deref(), Some("已安裝"));
        assert!(refresh);
        // 失敗：解除忙碌、顯示原因，清單不變
        let (busy, banner, refresh) = apply_task_status(
            Some("正在安裝…"),
            ManagerTaskStatus::Finished {
                message: "安裝失敗".into(),
                packages_changed: false,
            },
        );
        assert!(busy.is_none());
        assert_eq!(banner.as_deref(), Some("安裝失敗"));
        assert!(!refresh);
        assert_eq!(
            apply_task_status(Some("x"), ManagerTaskStatus::Idle),
            (None, None, false)
        );
    }

    #[test]
    fn undo_banner_persists_until_leaving_page_or_at_least_twenty_seconds() {
        let start = Instant::now();
        let until = start + UNDO_REMOVAL_WINDOW;
        // 1. 停留在原分頁超過 20 秒：仍保留復原橫幅，不讓使用者被計時器催促
        assert!(!should_expire_undo(
            MANAGER_TAB_APPEARANCE,
            false,
            until,
            MANAGER_TAB_APPEARANCE,
            until + Duration::from_secs(60),
        ));
        // 2. 離開原分頁後未滿 20 秒（即使切走再切回）：仍保留復原橫幅
        assert!(!should_expire_undo(
            MANAGER_TAB_APPEARANCE,
            true,
            until,
            MANAGER_TAB_GALLERY,
            start + Duration::from_secs(10),
        ));
        assert!(!should_expire_undo(
            MANAGER_TAB_APPEARANCE,
            true,
            until,
            MANAGER_TAB_APPEARANCE,
            start + Duration::from_secs(12),
        ));
        // 3. 已離開原分頁且滿 20 秒：正常到期收起
        assert!(should_expire_undo(
            MANAGER_TAB_APPEARANCE,
            true,
            until,
            MANAGER_TAB_GALLERY,
            until,
        ));
        assert!(should_expire_undo(
            MANAGER_TAB_APPEARANCE,
            false,
            until,
            MANAGER_TAB_PACKAGES,
            until,
        ));
    }

    #[test]
    fn expired_undo_only_retracts_the_banner_it_set() {
        let input = ManagerCenterInput {
            theme: ThemeMode::Dark,
            theme_follows_system: false,
            system_light: false,
            system_high_contrast: false,
            high_contrast_palette: None,
            show_welcome: false,
            initial_widget_id: None,
            pending_consent: None,
            locked: false,
            hidden_all: false,
            sonoma_fade: false,
            accent_follows_system: true,
            update_rate: UpdateRate::default(),
            topology_summary: String::new(),
            health_summary: String::new(),
            wireless_summary: String::new(),
            widgets: Vec::new(),
            available: Vec::new(),
            community: ManagerCommunity::default(),
            autostart: AutostartView::default(),
            widget_tone: WidgetToneConfig::default(),
            custom_categories: Vec::new(),
            widget_font: String::new(),
            imported_fonts: Vec::new(),
            fonts_dir: None,
            window_size_dip: None,
            shelf_size: None,
            stacks: Vec::new(),
            stack_undo: None,
            recovery_notice: None,
            update: ManagerUpdateView::default(),
            notify: ManagerNotifyView::default(),
        };
        let mut ui = ManagerUiState::from_input(&input, false, MANAGER_TAB_GALLERY);
        // 橫幅仍是這筆復原自己寫的：到期一併收回
        ui.status_banner = Some("已解除安裝「時鐘」".to_string());
        ui.undo_banner = Some("已解除安裝「時鐘」".to_string());
        clear_expired_undo_banner(&mut ui);
        assert!(ui.status_banner.is_none());
        assert!(ui.undo_banner.is_none());
        // 橫幅已被其後的動作改寫：到期時保留新橫幅，只清除來源記錄
        ui.status_banner = Some("已將類別改名為「常用」".to_string());
        ui.undo_banner = Some("已解除安裝「時鐘」".to_string());
        clear_expired_undo_banner(&mut ui);
        assert_eq!(ui.status_banner.as_deref(), Some("已將類別改名為「常用」"));
        assert!(ui.undo_banner.is_none());
    }

    #[test]
    fn floating_toast_absorbs_body_hits_and_keeps_undo_button_clickable() {
        let mut ui = ManagerUiState::from_input(
            &ManagerCenterInput {
                theme: ThemeMode::Dark,
                theme_follows_system: false,
                system_light: false,
                system_high_contrast: false,
                high_contrast_palette: None,
                show_welcome: false,
                initial_widget_id: None,
                pending_consent: None,
                locked: false,
                hidden_all: false,
                sonoma_fade: false,
                accent_follows_system: true,
                update_rate: UpdateRate::default(),
                topology_summary: String::new(),
                health_summary: String::new(),
                wireless_summary: String::new(),
                widgets: Vec::new(),
                available: Vec::new(),
                community: ManagerCommunity::default(),
                autostart: AutostartView::default(),
                widget_tone: WidgetToneConfig::default(),
                custom_categories: Vec::new(),
                widget_font: String::new(),
                imported_fonts: Vec::new(),
                fonts_dir: None,
                window_size_dip: None,
                shelf_size: None,
                recovery_notice: None,
                stacks: Vec::new(),
                stack_undo: None,
                update: crate::manager_center::ManagerUpdateView::default(),
                notify: ManagerNotifyView::default(),
            },
            false,
            MANAGER_TAB_APPEARANCE,
        );
        ui.undo_layout = Some(PendingLayoutUndo {
            until: Instant::now() + UNDO_REMOVAL_WINDOW,
            origin_tab: MANAGER_TAB_APPEARANCE,
            left_origin: false,
        });
        let toast_rect = D2D_RECT_F {
            left: 340.0,
            top: 526.0,
            right: 680.0,
            bottom: 564.0,
        };
        let btn_rect = D2D_RECT_F {
            left: 616.0,
            top: 533.0,
            right: 670.0,
            bottom: 557.0,
        };
        ui.floating_toast_rect = Some(toast_rect);
        // 底層被浮動提示遮住的卡片按鈕
        ui.hits.push(HitZone {
            id: HitId::ToggleAutostart,
            rect: D2D_RECT_F {
                left: 260.0,
                top: 510.0,
                right: 780.0,
                bottom: 570.0,
            },
        });
        // 膠囊內的復原按鈕
        ui.hits.push(HitZone {
            id: HitId::UndoResetLayout,
            rect: btn_rect,
        });

        // 1. 點在膠囊文字區：被浮動膠囊吸收（回傳 None），不會穿透誤觸底層 ToggleAutostart
        assert_eq!(ui.hit_at(450.0, 545.0), None);
        // 2. 點在膠囊內的復原按鈕：正常命中 UndoResetLayout
        assert_eq!(ui.hit_at(640.0, 545.0), Some(HitId::UndoResetLayout));
        // 3. 點在膠囊外側：正常命中底層控制項
        assert_eq!(ui.hit_at(300.0, 545.0), Some(HitId::ToggleAutostart));
    }

    #[test]
    fn sys_nav_labels_are_the_three_primary_faces() {
        // 側邊欄三個主要頁面（`ia.rs`）：索引即分頁編號
        assert_eq!(SYS_NAV_LABELS, ["小工具", "外觀", "系統"]);
        assert_eq!(MANAGER_TAB_GALLERY, 0);
        assert_eq!(MANAGER_TAB_APPEARANCE, 1);
        assert_eq!(MANAGER_TAB_PACKAGES, 2);
        assert_eq!(MANAGER_FIRST_WIDGET_TAB, 3);
    }

    #[test]
    fn collapsible_groups_default_and_toggle_per_group() {
        let mut groups = CollapsedGroups::default();
        // 預設：情境／堆疊／通知收合；已安裝與自訂類別展開
        assert!(groups.collapsed(CollapsibleGroup::Scenes));
        assert!(groups.collapsed(CollapsibleGroup::Stacks));
        assert!(groups.collapsed(CollapsibleGroup::Notify));
        assert!(!groups.collapsed(CollapsibleGroup::Installed));
        assert!(!groups.collapsed(CollapsibleGroup::Categories));
        // 切換只影響指定的群組
        groups.toggle(CollapsibleGroup::Scenes);
        assert!(!groups.collapsed(CollapsibleGroup::Scenes));
        assert!(groups.collapsed(CollapsibleGroup::Stacks));
        groups.toggle(CollapsibleGroup::Scenes);
        assert!(groups.collapsed(CollapsibleGroup::Scenes));
    }

    /// 管理中心測試用的空輸入（無小工具、預設外觀設定）。
    pub(super) fn manager_input_stub() -> ManagerCenterInput {
        ManagerCenterInput {
            theme: ThemeMode::Dark,
            theme_follows_system: false,
            system_light: false,
            system_high_contrast: false,
            high_contrast_palette: None,
            show_welcome: false,
            initial_widget_id: None,
            pending_consent: None,
            locked: false,
            hidden_all: false,
            sonoma_fade: false,
            accent_follows_system: true,
            update_rate: UpdateRate::default(),
            topology_summary: String::new(),
            health_summary: String::new(),
            wireless_summary: String::new(),
            widgets: Vec::new(),
            available: Vec::new(),
            community: ManagerCommunity::default(),
            autostart: AutostartView::default(),
            widget_tone: WidgetToneConfig::default(),
            custom_categories: Vec::new(),
            widget_font: String::new(),
            imported_fonts: Vec::new(),
            fonts_dir: None,
            window_size_dip: None,
            shelf_size: None,
            recovery_notice: None,
            stacks: Vec::new(),
            stack_undo: None,
            update: ManagerUpdateView::default(),
            notify: ManagerNotifyView::default(),
        }
    }

    /// 管理中心視窗的執行期狀態（沒有畫面、不建立任何視窗）。
    fn stub_slot<'a, 'b>(
        gpu: &'a SharedGpuDevice,
        ui: ManagerUiState,
        on_event: &'b mut dyn FnMut(ManagerHostEvent<'_>) -> bool,
    ) -> ManagerWindowSlot<'a, 'b> {
        let edit_colors = Rc::new(EditColorTable::default());
        ManagerWindowSlot {
            edit_colors: Rc::clone(&edit_colors),
            prefs_dirty: Cell::new(false),
            monitor: Cell::new(0),
            pending_zoom_finish: Cell::new(None),
            ticks: modal_ticks::ModalTicks::default(),
            runtime: RefCell::new(WindowRuntime {
                gpu,
                presenter: Presenter::Pending,
                shadow_hwnd: None,
                metrics: HostMetrics {
                    card_width: MANAGER_WIDTH_DIP,
                    card_height: MANAGER_HEIGHT_DIP,
                    margin: SHADOW_MARGIN_DIP,
                    radius: MANAGER_RADIUS_DIP,
                    scale: 1.0,
                },
                ui,
                dpi_scale: 1.0,
                ui_zoom: 1.0,
                zoom_resizing: false,
                on_event,
                edit_colors,
                resizing: false,
                shadow_dirty: false,
                tracking_mouse: false,
                timer_running: false,
                stale_while_hidden: false,
                accepted: false,
                done: false,
                want_material: false,
                shadow_alpha: 0.36,
                uia: None,
                search: None,
                inline_field: None,
                pending_window_cmd: None,
                pending_modal: None,
                thumb_clock: gallery_runtime::ThumbClock::new(Instant::now()),
                retained: retained::RetainedFrame::default(),
                shelf_drag: shelf_drag::ShelfDrag::default(),
            }),
        }
    }

    fn widget_entry_stub() -> ManagerWidgetEntry {
        let manifest = WidgetManifest::from_toml_str(
            "[widget]\nid = \"com.example.a\"\nname = \"A\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n",
        )
        .expect("manifest");
        ManagerWidgetEntry {
            instance_key: manifest.widget.id.clone(),
            instance_index: 1,
            manifest,
            source: PackageSource::UserInstalled,
            enabled: false,
            selected_size: WidgetSize::Small2x2,
            config_values: BTreeMap::new(),
            status_note: None,
            load_failed: false,
            safe_mode_paused: false,
            card_changed_settings: Vec::new(),
            content_tag: String::new(),
            tone_override: None,
            category_id: "other".to_string(),
            font_override: None,
        }
    }

    /// 以真正的視窗程序處理訊息、但從不顯示的管理中心視窗。
    struct HiddenManager(HWND);

    impl HiddenManager {
        fn new(slot: &ManagerWindowSlot<'_, '_>) -> Self {
            register_manager_class();
            // SAFETY: `slot` 由測試持有到視窗銷毀之後；視窗沒有 `WS_VISIBLE`，也從不呼叫 `ShowWindow`。
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    MANAGER_CLASS,
                    w!("DeskKit test"),
                    WS_POPUP,
                    0,
                    0,
                    200,
                    200,
                    None,
                    None,
                    GetModuleHandleW(None).ok().map(Into::into),
                    Some(std::ptr::from_ref(slot).cast()),
                )
            }
            .expect("hidden window");
            Self(hwnd)
        }

        fn send(&self, msg: u32) {
            // SAFETY: 有效視窗；同步送到同一執行緒的視窗程序。
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::SendMessageW(self.0, msg, None, None);
            }
        }

        /// 模擬系統巢狀迴圈：只取訊息與分派，不執行管理中心自己的迴圈。
        fn system_loop(for_ms: u64) {
            let end = Instant::now() + Duration::from_millis(for_ms);
            let mut msg = MSG::default();
            while Instant::now() < end {
                // SAFETY: 標準訊息排空；只處理這個測試執行緒的訊息。
                unsafe {
                    while PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&raw const msg);
                    }
                    let _ = MsgWaitForMultipleObjects(None, false, 5, QS_ALLINPUT);
                }
            }
        }
    }

    impl Drop for HiddenManager {
        fn drop(&mut self) {
            // SAFETY: 先中斷視窗程序對 `slot` 的使用再銷毀視窗。
            unsafe {
                SetWindowLongPtrW(self.0, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.0);
            }
        }
    }

    #[test]
    fn the_desktop_keeps_ticking_inside_the_system_move_and_menu_loops() {
        use windows::Win32::UI::WindowsAndMessaging::{
            WM_ENTERMENULOOP, WM_EXITMENULOOP, WM_MOVING,
        };
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let ui = ManagerUiState::from_input(&manager_input_stub(), false, MANAGER_TAB_PACKAGES);
        let ticks = Cell::new(0_u32);
        let updates = Cell::new(0_u32);
        let mut on_event = |event: ManagerHostEvent<'_>| -> bool {
            match event {
                // 桌面上有動畫
                ManagerHostEvent::DesktopTick => {
                    ticks.set(ticks.get() + 1);
                    true
                }
                ManagerHostEvent::QueryUpdate(..) => {
                    updates.set(updates.get() + 1);
                    false
                }
                _ => false,
            }
        };
        let slot = stub_slot(&gpu, ui, &mut on_event);
        let window = HiddenManager::new(&slot);
        // 平常沒有計時器：巢狀迴圈以外不會多醒來
        HiddenManager::system_loop(60);
        assert_eq!(ticks.get(), 0);

        for (enter, exit) in [
            (WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE),
            (WM_ENTERMENULOOP, WM_EXITMENULOOP),
        ] {
            ticks.set(0);
            updates.set(0);
            window.send(enter);
            HiddenManager::system_loop(400);
            assert!(ticks.get() >= 8, "動畫的節奏，只有 {} 格", ticks.get());
            assert!(updates.get() >= 8, "管理中心自己的狀態也照常處理");
            window.send(exit);
            let after = ticks.get();
            HiddenManager::system_loop(60);
            assert_eq!(ticks.get(), after, "放開後計時器立即移除");
        }

        // 滑鼠訊息塞滿佇列時計時器輪不到：移動訊息本身也推進影格，但不會每則都跑
        window.send(WM_ENTERSIZEMOVE);
        ticks.set(0);
        window.send(WM_MOVING);
        window.send(WM_MOVING);
        assert_eq!(ticks.get(), 1);
        window.send(WM_EXITSIZEMOVE);

        // 影格進行中（借用中）重入：略過，不 panic
        window.send(WM_ENTERSIZEMOVE);
        ticks.set(0);
        {
            let _busy = slot.runtime.borrow_mut();
            window.send(WM_MOVING);
            assert_eq!(ticks.get(), 0);
        }
        window.send(WM_EXITSIZEMOVE);
    }

    #[test]
    fn a_dialog_ticks_only_the_desktop() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let ui = ManagerUiState::from_input(&manager_input_stub(), false, MANAGER_TAB_PACKAGES);
        let ticks = Cell::new(0_u32);
        let polls = Cell::new(0_u32);
        let mut on_event = |event: ManagerHostEvent<'_>| -> bool {
            match event {
                ManagerHostEvent::DesktopTick => ticks.set(ticks.get() + 1),
                ManagerHostEvent::PollDesktopRequest { .. } => polls.set(polls.get() + 1),
                _ => {}
            }
            matches!(event, ManagerHostEvent::DesktopTick)
        };
        let slot = stub_slot(&gpu, ui, &mut on_event);
        let window = HiddenManager::new(&slot);
        slot.ticks.begin(window.0, modal_ticks::ModalLoop::Dialog);
        HiddenManager::system_loop(200);
        slot.ticks.end(window.0);
        assert!(ticks.get() >= 4);
        assert_eq!(polls.get(), 0, "清單等對話框關閉、結果套用之前才更新");
    }

    #[test]
    fn a_dialog_over_a_paused_desktop_ticks_slowly_until_it_is_shown_again() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let ui = ManagerUiState::from_input(&manager_input_stub(), false, MANAGER_TAB_PACKAGES);
        let ticks = Cell::new(0_u32);
        let paused = Cell::new(true);
        let mut on_event = |event: ManagerHostEvent<'_>| -> bool {
            match event {
                ManagerHostEvent::DesktopTick => {
                    ticks.set(ticks.get() + 1);
                    return !paused.get();
                }
                ManagerHostEvent::IdleWait { paused: slot, .. } => *slot = paused.get(),
                _ => {}
            }
            false
        };
        let slot = stub_slot(&gpu, ui, &mut on_event);
        let window = HiddenManager::new(&slot);
        slot.ticks.begin(window.0, modal_ticks::ModalLoop::Dialog);
        HiddenManager::system_loop(500);
        assert_eq!(ticks.get(), 1, "暫停中不以動畫的節奏空轉");
        // 系統匣的「顯示全部」：下一格處理後恢復
        paused.set(false);
        HiddenManager::system_loop(1_000);
        slot.ticks.end(window.0);
        assert!(ticks.get() >= 5, "{}", ticks.get());
    }

    #[test]
    fn rows_follow_their_instance_when_the_desktop_list_changes() {
        let entry = |key: &str| {
            let mut e = widget_entry_stub();
            e.instance_key = key.to_string();
            e
        };
        let old = [entry("a"), entry("a#2"), entry("b")];
        let rows = RowMap::between(&old, &[entry("a"), entry("b")]);
        assert!(!rows.unchanged());
        assert_eq!(
            (rows.row(0), rows.row(1), rows.row(2), rows.row(9)),
            (Some(0), None, Some(1), None)
        );
        // 焦點跟著小工具走，不會變成另一個的「移除」
        assert_eq!(
            rows.focus_key("w2:row:remove").as_deref(),
            Some("w1:row:remove")
        );
        assert_eq!(rows.focus_key("w1:row:remove"), None);
        assert_eq!(rows.focus_key("nav:5").as_deref(), Some("nav:4"));
        assert_eq!(rows.focus_key("nav:1").as_deref(), Some("nav:1"));
        assert_eq!(rows.focus_key("welcome").as_deref(), Some("welcome"));
        assert!(RowMap::between(&old, &old).unchanged());

        // 正在編輯的欄位：同一個小工具繼續，已移除的收起
        let editing = |w_idx| {
            let mut ui =
                ManagerUiState::from_input(&manager_input_stub(), false, MANAGER_TAB_PACKAGES);
            ui.inline_edit = Some(InlineEditState {
                w_idx,
                key: "city".to_string(),
                sensitive: false,
                revealed: false,
                draft: "台北".to_string(),
                field_rect: None,
                scene: None,
            });
            take_transient_interaction(&mut ui)
                .rebase(&rows)
                .inline_edit
                .map(|e| e.w_idx)
        };
        assert_eq!(editing(2), Some(1));
        assert_eq!(editing(1), None);
    }

    /// 桌面上移除、開啟設定與工作表開著時的處理。
    #[test]
    fn desktop_requests_update_the_list_the_undo_and_the_page() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let input = |keys: &[&str]| {
            let mut input = manager_input_stub();
            input.widgets = keys
                .iter()
                .map(|key| {
                    let mut e = widget_entry_stub();
                    e.instance_key = (*key).to_string();
                    e.enabled = true;
                    e
                })
                .collect();
            input
        };
        // 正在看「b」的設定頁時，從桌面移除「a#2」
        let before = input(&["a", "a#2", "b"]);
        let after = input(&["a", "b"]);
        let ui = ManagerUiState::from_input(&before, false, MANAGER_FIRST_WIDGET_TAB + 2);
        let next = RefCell::new(ManagerDesktopRequest {
            refresh: true,
            removed: Some("a#2".to_string()),
            ..ManagerDesktopRequest::default()
        });
        let could_switch = Cell::new(false);
        let mut on_event = |event: ManagerHostEvent<'_>| -> bool {
            match event {
                ManagerHostEvent::PollDesktopRequest {
                    can_switch,
                    request,
                } => {
                    could_switch.set(can_switch);
                    *request = next.take();
                }
                ManagerHostEvent::Refresh(slot) => *slot = Some(after.clone()),
                _ => {}
            }
            false
        };
        let slot = stub_slot(&gpu, ui, &mut on_event);
        let mut rt = slot.runtime.borrow_mut();
        assert_eq!(rt.poll_desktop_request(), (true, false));
        assert!(could_switch.get());
        assert_eq!(rt.ui.widgets.len(), 2);
        assert_eq!(
            rt.ui.active_tab,
            MANAGER_FIRST_WIDGET_TAB + 1,
            "仍在 b 的頁面"
        );
        assert_eq!(
            rt.ui.undo.as_ref().map(|u| u.widget_id.as_str()),
            Some("a#2")
        );
        // 之後送出的變更不含已移除的實例
        assert!(
            rt.ui
                .to_result()
                .widgets
                .iter()
                .all(|w| w.widget_id != "a#2")
        );

        // 沒有事情：不重畫、不改變
        assert_eq!(rt.poll_desktop_request(), (false, false));

        // 選單的「設定」：切到那一頁並帶到前景
        next.replace(ManagerDesktopRequest {
            focus: Some("a".to_string()),
            raise: true,
            ..ManagerDesktopRequest::default()
        });
        assert_eq!(rt.poll_desktop_request(), (true, true));
        assert_eq!(rt.ui.active_tab, MANAGER_FIRST_WIDGET_TAB);

        // 已不存在的小工具：留在原來的頁面
        next.replace(ManagerDesktopRequest {
            focus: Some("gone".to_string()),
            drop_undo: true,
            ..ManagerDesktopRequest::default()
        });
        let _ = rt.poll_desktop_request();
        assert_eq!(rt.ui.active_tab, MANAGER_FIRST_WIDGET_TAB);
        assert!(rt.ui.undo.is_none());
    }

    #[test]
    fn collapsed_groups_survive_refresh_from_host() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let fresh = manager_input_stub();
        let initial_ui = ManagerUiState::from_input(&fresh, false, MANAGER_TAB_PACKAGES);
        let mut on_event = move |event: ManagerHostEvent<'_>| -> bool {
            if let ManagerHostEvent::Refresh(slot) = event {
                *slot = Some(fresh.clone());
            }
            false
        };
        let edit_colors = Rc::new(EditColorTable::default());
        let runtime = WindowRuntime {
            gpu: &gpu,
            presenter: Presenter::Pending,
            shadow_hwnd: None,
            metrics: HostMetrics {
                card_width: MANAGER_WIDTH_DIP,
                card_height: MANAGER_HEIGHT_DIP,
                margin: SHADOW_MARGIN_DIP,
                radius: MANAGER_RADIUS_DIP,
                scale: 1.0,
            },
            ui: initial_ui,
            dpi_scale: 1.0,
            ui_zoom: 1.0,
            zoom_resizing: false,
            on_event: &mut on_event,
            edit_colors: Rc::clone(&edit_colors),
            resizing: false,
            shadow_dirty: false,
            tracking_mouse: false,
            timer_running: false,
            stale_while_hidden: false,
            accepted: false,
            done: false,
            want_material: false,
            shadow_alpha: 0.36,
            uia: None,
            search: None,
            inline_field: None,
            pending_window_cmd: None,
            pending_modal: None,
            thumb_clock: gallery_runtime::ThumbClock::new(Instant::now()),
            retained: retained::RetainedFrame::default(),
            shelf_drag: shelf_drag::ShelfDrag::default(),
        };
        let mut slot = ManagerWindowSlot {
            edit_colors: Rc::clone(&edit_colors),
            prefs_dirty: Cell::new(false),
            monitor: Cell::new(0),
            pending_zoom_finish: Cell::new(None),
            ticks: modal_ticks::ModalTicks::default(),
            runtime: RefCell::new(runtime),
        };
        // 展開「情境」（預設收合），其餘維持預設
        slot.runtime
            .get_mut()
            .ui
            .collapsed
            .toggle(CollapsibleGroup::Scenes);
        slot.runtime.get_mut().refresh_from_host();
        let groups = slot.runtime.into_inner().ui.collapsed;
        assert!(!groups.collapsed(CollapsibleGroup::Scenes));
        assert!(groups.collapsed(CollapsibleGroup::Stacks));
        assert!(groups.collapsed(CollapsibleGroup::Notify));
        assert!(!groups.collapsed(CollapsibleGroup::Installed));
        assert!(!groups.collapsed(CollapsibleGroup::Categories));
    }

    #[test]
    fn stack_undo_banner_expands_the_collapsed_stacks_group() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let fresh = manager_input_stub();
        let ui = ManagerUiState::from_input(&fresh, false, MANAGER_TAB_PACKAGES);
        let mut on_event = move |event: ManagerHostEvent<'_>| -> bool {
            if let ManagerHostEvent::QueryStacks(rev, slot) = event {
                *slot = Some(ManagerStacksUpdate {
                    revision: rev + 1,
                    stacks: Vec::new(),
                    undo: Some(ManagerStackUndo {
                        op_id: 7,
                        position: 0,
                        name: "天氣".to_string(),
                        count: 3,
                    }),
                    notice: None,
                });
            }
            false
        };
        let mut runtime = WindowRuntime {
            gpu: &gpu,
            presenter: Presenter::Pending,
            shadow_hwnd: None,
            metrics: HostMetrics {
                card_width: MANAGER_WIDTH_DIP,
                card_height: MANAGER_HEIGHT_DIP,
                margin: SHADOW_MARGIN_DIP,
                radius: MANAGER_RADIUS_DIP,
                scale: 1.0,
            },
            ui,
            dpi_scale: 1.0,
            ui_zoom: 1.0,
            zoom_resizing: false,
            on_event: &mut on_event,
            edit_colors: Rc::new(EditColorTable::default()),
            resizing: false,
            shadow_dirty: false,
            tracking_mouse: false,
            timer_running: false,
            stale_while_hidden: false,
            accepted: false,
            done: false,
            want_material: false,
            shadow_alpha: 0.36,
            uia: None,
            search: None,
            inline_field: None,
            pending_window_cmd: None,
            pending_modal: None,
            thumb_clock: gallery_runtime::ThumbClock::new(Instant::now()),
            retained: retained::RetainedFrame::default(),
            shelf_drag: shelf_drag::ShelfDrag::default(),
        };
        // 預設「堆疊」收合；宿主回報可復原的解散時橫幅送達，群組隨之展開
        assert!(runtime.ui.collapsed.collapsed(CollapsibleGroup::Stacks));
        assert!(runtime.poll_stacks(Instant::now()));
        assert!(runtime.ui.stack_banner.is_some());
        assert!(!runtime.ui.collapsed.collapsed(CollapsibleGroup::Stacks));
        // 使用者手動收合後，同一橫幅仍在（未到期）不會再強制展開
        runtime.ui.collapsed.toggle(CollapsibleGroup::Stacks);
        let _ = runtime.poll_stacks(Instant::now());
        assert!(runtime.ui.stack_banner.is_some());
        assert!(runtime.ui.collapsed.collapsed(CollapsibleGroup::Stacks));
    }

    #[test]
    fn manager_colors_share_the_desktop_theme_palette() {
        for (theme, mode) in [
            (ThemeMode::Light, ThemeMode::Light),
            (ThemeMode::Dark, ThemeMode::Dark),
        ] {
            let pal = crate::theme::ThemePalette::for_mode(mode);
            let c = ManagerColors::base_for_theme(theme, false);
            // 玻璃圖層與語意文字色與桌面小工具卡片同源（§3.2）
            assert_eq!(c.card_bg, pal.surface_bg);
            assert_eq!(c.card_border, pal.surface_border);
            assert_eq!(c.separator, pal.separator);
            assert_eq!(c.hairline, pal.separator);
            assert_eq!(c.surface_edge_shadow, pal.surface_edge_shadow);
            assert_eq!(c.text_primary, pal.text_primary);
            assert!(!c.high_contrast);
        }
    }

    #[test]
    fn high_contrast_track_disables_glass_layers() {
        for palette in [
            HighContrastPalette::high_contrast_black(),
            HighContrastPalette::high_contrast_white(),
        ] {
            let c = ManagerColors::resolve(ThemeMode::HighContrast, false, &palette);
            assert!(c.high_contrast);
            // 邊緣陰影在高對比下停用（alpha 0，繪製時跳過）
            assert!(c.surface_edge_shadow.a.abs() < f32::EPSILON);
            assert!(c.control_shadow.a.abs() < f32::EPSILON);
        }
    }

    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn radius_hierarchy_is_window_above_sheet_above_card() {
        // 圓角層級：視窗 ＞ 面板 ＞ 卡片（§11.3）
        assert!((CARD_RADIUS_DIP - (MANAGER_RADIUS_DIP - 6.0)).abs() < f32::EPSILON);
        assert!(MANAGER_RADIUS_DIP > SHEET_RADIUS_DIP);
        assert!(SHEET_RADIUS_DIP > CARD_RADIUS_DIP);
    }

    #[test]
    fn entrance_slide_is_ten_dip_at_rest_and_zero_when_settled() {
        let mut ui = ManagerUiState::from_input(&manager_input_stub(), false, MANAGER_TAB_GALLERY);
        ui.entrance.set(0.0);
        ui.entrance.snap();
        let rest = entrance_slide_y(&ui);
        ui.entrance.set(1.0);
        ui.entrance.snap();
        let settled = entrance_slide_y(&ui);
        if deskkit_common::system_prefs::reduce_motion() {
            // 減少動態：只淡入、不滑動
            assert!(rest.abs() < f32::EPSILON);
        } else {
            assert!((rest - 10.0).abs() < f32::EPSILON);
        }
        assert!(settled.abs() < f32::EPSILON);
    }

    #[test]
    fn press_overlay_radius_matches_control_shapes() {
        let row = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: 100.0,
            bottom: 24.0,
        };
        // 搜尋欄：與自繪外框同半徑
        assert_eq!(
            press_overlay_radius(&HitId::GallerySearch, row),
            gallery_paint::SEARCH_RADIUS
        );
        // 類別膠囊：與自繪 pill 同半徑
        assert_eq!(
            press_overlay_radius(&HitId::GalleryAddCategory, row),
            gallery_paint::CAT_PILL_RADIUS
        );
        // 分段控制：膠囊（高度即直徑）
        let seg = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: 60.0,
            bottom: 22.0,
        };
        assert_eq!(
            press_overlay_radius(&HitId::WidgetSizeSeg(0, 1), seg),
            CONTROL_H * 0.5
        );
        // 数字進位器的小方钮
        assert_eq!(
            press_overlay_radius(&HitId::ConfigNumberDec(0, String::new()), row),
            5.0
        );
        // 列級開關：小圓角矩形
        assert_eq!(press_overlay_radius(&HitId::ToggleAutostart, row), 8.0);
        // 圓形色樣：直徑即圓
        let dot = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: 24.0,
            bottom: 26.0,
        };
        assert_eq!(
            press_overlay_radius(&HitId::ToneSwatch(ToneTarget::Global, 0), dot),
            12.0
        );
        // 縮圖卡：與桌面卡片同比例縮小的圓角
        assert_eq!(
            press_overlay_radius(
                &HitId::ShelfCard(0, WidgetLook::default(), WidgetSize::Small2x2),
                row
            ),
            deskkit_common::CARD_CORNER_RADIUS_DIP * gallery::THUMB_SCALE
        );
    }

    #[test]
    fn light_secondary_and_muted_text_meet_contrast_floors_on_cards() {
        let colors = ManagerColors::base_for_theme(ThemeMode::Light, false);
        // 卡片底＝card_bg 合成於 window_bg（與實際繪製相同的合成方式）
        let card = ColorRgba::new(
            colors.card_bg.r * colors.card_bg.a + colors.window_bg.r * (1.0 - colors.card_bg.a),
            colors.card_bg.g * colors.card_bg.a + colors.window_bg.g * (1.0 - colors.card_bg.a),
            colors.card_bg.b * colors.card_bg.a + colors.window_bg.b * (1.0 - colors.card_bg.a),
            1.0,
        );
        // 次要文字須達 WCAG AA；第三級（muted）依 DESIGN_LANGUAGE 色票表用於單位與時間戳，
        // 規格未要求 AA，僅設可讀性下限（Light text_tertiary alpha 0.52 實測約 2.8）。
        for (label, fg, min_ratio) in [
            ("secondary", colors.text_secondary, 4.5),
            ("muted", colors.text_muted, 2.5),
        ] {
            let comp = ColorRgba::new(
                fg.r * fg.a + card.r * (1.0 - fg.a),
                fg.g * fg.a + card.g * (1.0 - fg.a),
                fg.b * fg.a + card.b * (1.0 - fg.a),
                1.0,
            );
            let ratio = contrast(comp, card);
            assert!(
                ratio >= min_ratio,
                "{label} text contrast {ratio:.2} < {min_ratio}"
            );
        }
        // 三層文字階梯：primary > secondary > muted
        assert!(colors.text_primary.a > colors.text_secondary.a);
        assert!(colors.text_secondary.a > colors.text_muted.a);
    }

    #[test]
    fn badge_fill_keeps_white_glyphs_legible() {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let colors = ManagerColors::base_for_theme(theme, false);
            for base in [
                recovery_badge_color(&colors),
                recovery_done_badge_color(&colors),
                colors.accent,
            ] {
                let ratio = crate::theme::wcag_contrast_ratio(
                    ColorRgba::new(1.0, 1.0, 1.0, 1.0),
                    badge_fill(base),
                );
                assert!(ratio >= 3.0, "{theme:?} {base:?}: {ratio}");
            }
        }
    }

    #[test]
    fn dark_text_and_separator_use_quiet_glass_alphas() {
        let colors = ManagerColors::base_for_theme(ThemeMode::Dark, false);
        assert_eq!(colors.text_primary.a, 0.96);
        assert_eq!(colors.text_secondary.a, 0.70);
        assert_eq!(colors.text_muted.a, 0.50);
        assert_eq!(colors.hairline.a, 0.11);
    }

    /// 規格 C：`visible_when` 只影響可見性——欄位值恆留在 `config_values`（隱藏 ≠ 刪除）。
    #[test]
    fn visible_when_filters_visibility_and_preserves_underlying_values() {
        let manifest = WidgetManifest::from_toml_str(
            "[widget]\nid = \"com.deskkit.test-ai\"\nname = \"測試 AI 使用量\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[permissions]\nopen_uri = true\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n\n[[config]]\nkey = \"view_mode\"\nlabel = \"檢視模式\"\ndescription = \"\"\ntype = \"choice\"\ndefault = \"focus\"\n\n[[config.options]]\nvalue = \"focus\"\nlabel = \"專注\"\n\n[[config.options]]\nvalue = \"overview\"\nlabel = \"總覽\"\n\n[[config]]\nkey = \"active_provider\"\nlabel = \"活躍供應商\"\ndescription = \"\"\ntype = \"choice\"\ndefault = \"codex\"\ngroup = \"account\"\nvisible_when = { key = \"view_mode\", equals = \"focus\" }\n\n[[config.options]]\nvalue = \"codex\"\nlabel = \"Codex\"\n\n[[config.options]]\nvalue = \"claude\"\nlabel = \"Claude\"\n",
        )
        .expect("manifest");
        let active = manifest
            .config
            .iter()
            .find(|f| f.key == "active_provider")
            .expect("active_provider 欄位");
        // view_mode = overview → active_provider 隱藏
        let values_overview: BTreeMap<String, String> =
            [("view_mode".to_string(), "overview".to_string())].into();
        assert!(!field_visible_when(&manifest, &values_overview, active));
        // 切回 focus → 恢復可見
        let values_focus: BTreeMap<String, String> =
            [("view_mode".to_string(), "focus".to_string())].into();
        assert!(field_visible_when(&manifest, &values_focus, active));
        // 規格 C：過濾只影響可見性——值快照沒有被新增或刪除任何鍵
        assert_eq!(values_overview.len(), 1);
        assert_eq!(values_focus.len(), 1);
        // 無條件欄位 → 恆為可見
        let plain = manifest
            .config
            .iter()
            .find(|f| f.key == "view_mode")
            .expect("view_mode 欄位");
        assert!(field_visible_when(&manifest, &values_overview, plain));
    }

    /// 規格 D：帳號分組識別——`show_X` 布林欄位與 `active_provider` 屬帳號卡片；
    /// 其餘設定（`view_mode`／`sync_interval_min`）不屬。供應商列推導慣例：`show_X` → 鍵 X。
    #[test]
    fn account_group_identification_separates_provider_rows() {
        let manifest = WidgetManifest::from_toml_str(
            "[widget]\nid = \"com.deskkit.test-ai\"\nname = \"測試 AI 使用量\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[permissions]\nopen_uri = true\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n\n[[config]]\nkey = \"view_mode\"\nlabel = \"檢視模式\"\ndescription = \"\"\ntype = \"choice\"\ndefault = \"focus\"\n\n[[config.options]]\nvalue = \"focus\"\nlabel = \"專注\"\n\n[[config.options]]\nvalue = \"overview\"\nlabel = \"總覽\"\n\n[[config]]\nkey = \"active_provider\"\nlabel = \"活躍供應商\"\ndescription = \"\"\ntype = \"choice\"\ndefault = \"codex\"\ngroup = \"account\"\n\n[[config.options]]\nvalue = \"codex\"\nlabel = \"Codex\"\n\n[[config]]\nkey = \"show_codex\"\nlabel = \"顯示 Codex\"\ndescription = \"\"\ntype = \"bool\"\ndefault = \"true\"\ngroup = \"account\"\n\n[[config]]\nkey = \"show_claude\"\nlabel = \"顯示 Claude\"\ndescription = \"\"\ntype = \"bool\"\ndefault = \"false\"\ngroup = \"account\"\n\n[[config]]\nkey = \"sync_interval_min\"\nlabel = \"更新間隔（分鐘）\"\ndescription = \"\"\ntype = \"number\"\ndefault = \"60\"\n",
        )
        .expect("manifest");
        let account: Vec<&str> = manifest
            .config
            .iter()
            .filter(|f| f.group == "account")
            .map(|f| f.key.as_str())
            .collect();
        assert_eq!(account, ["active_provider", "show_codex", "show_claude"]);
        let generic: Vec<&str> = manifest
            .config
            .iter()
            .filter(|f| f.group != "account")
            .map(|f| f.key.as_str())
            .collect();
        assert!(generic.contains(&"view_mode"));
        assert!(generic.contains(&"sync_interval_min"));
        assert_eq!(
            manifest
                .config
                .iter()
                .find(|f| f.key == "show_codex")
                .map(|f| f.key.strip_prefix("show_")),
            Some(Some("codex"))
        );
    }

    /// 規格 B：揭密列標籤與切換語義——第一次按展開、第二次按收合；
    /// 有色調或字型覆寫時標籤為「自訂」，否則「跟隨全域」。
    #[test]
    fn appearance_status_and_toggle_semantics() {
        assert_eq!(appearance_status(true), "自訂");
        assert_eq!(appearance_status(false), "跟隨全域");
        // 切換語義與 dispatch 臂相同：`if !insert { remove }`
        let mut disclosed: HashSet<usize> = HashSet::new();
        if !disclosed.insert(3) {
            disclosed.remove(&3);
        }
        assert!(disclosed.contains(&3));
        if !disclosed.insert(3) {
            disclosed.remove(&3);
        }
        assert!(!disclosed.contains(&3));
    }

    /// 設定頁測試用的小工具：模式、舊選項、進階設定、條件式欄位與動作各至少一個。
    const FORM_MANIFEST: &str = r#"
[widget]
id = "com.example.form"
name = "表單"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2", "medium_4x2"]
default_size = "small_2x2"

[permissions]
telemetry = []

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000

[[config]]
key = "mode"
label = "模式"
type = "choice"
default = "clock"
options = [
  { value = "clock", label = "時鐘" },
  { value = "world", label = "世界時間" },
  { value = "calendar", label = "行事曆" },
  { value = "countdown", label = "倒數日" },
]

[[config]]
key = "style"
label = "樣式"
description = "選擇卡片的呈現方式"
type = "choice"
default = "ring"
group = "外觀"
options = [
  { value = "ring", label = "圓環" },
  { value = "bar", label = "長條" },
  { value = "dash", label = "儀表板", legacy = true },
]

[[config]]
key = "seconds"
label = "顯示秒數"
description = "每秒更新一次；關閉時每分鐘更新一次，較省電。這段說明刻意寫得很長，長到一行放不下，需要換行才能完整讀完，而且列高必須跟著變高，不能把後面的文字截掉。"
type = "bool"
default = "false"
visible_when = { key = "mode", equals = "clock" }

[[config]]
key = "city"
label = "城市"
type = "text"
default = ""
visible_when = { key = "mode", equals = "world" }

[[config]]
key = "only_old"
label = "只剩一個選項"
type = "choice"
default = "a"
options = [{ value = "a", label = "甲" }, { value = "b", label = "乙", legacy = true }]

[[config]]
key = "warn"
label = "提醒門檻（%）"
type = "number"
default = "20"
min = 5
max = 50
step = 5
tier = "advanced"

[[config]]
key = "token"
label = "權杖"
type = "text"
default = ""
group = "憑證"
tier = "advanced"

[[actions]]
id = "sync"
label = "立即同步"
visible_when = { key = "mode", equals = "calendar" }

[[actions]]
id = "volume"
label = "音量"
drag = true

[[actions]]
id = "refresh"
label = "重新整理"
"#;

    fn form_entry(values: &[(&str, &str)]) -> ManagerWidgetEntry {
        let manifest = WidgetManifest::from_toml_str(FORM_MANIFEST).expect("manifest");
        ManagerWidgetEntry {
            instance_key: manifest.widget.id.clone(),
            instance_index: 1,
            selected_size: manifest.widget.default_size,
            manifest,
            source: PackageSource::Bundled,
            enabled: true,
            config_values: values
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            status_note: None,
            load_failed: false,
            safe_mode_paused: false,
            card_changed_settings: Vec::new(),
            content_tag: String::new(),
            tone_override: None,
            category_id: "other".to_string(),
            font_override: None,
        }
    }

    pub(super) fn form_ui(values: &[(&str, &str)]) -> ManagerUiState {
        let mut input = manager_input_stub();
        input.widgets = vec![form_entry(values)];
        let mut ui = ManagerUiState::from_input(&input, false, MANAGER_FIRST_WIDGET_TAB);
        ui.entrance = SpringVal::new(1.0);
        ui
    }

    fn field<'a>(entry: &'a ManagerWidgetEntry, key: &str) -> &'a WidgetConfigField {
        entry
            .manifest
            .config
            .iter()
            .find(|f| f.key == key)
            .expect("field")
    }

    fn keys<'a>(sections: &[FormSection<'a>]) -> Vec<(&'a str, Vec<&'a str>)> {
        sections
            .iter()
            .map(|s| (s.title, s.fields.iter().map(|f| f.key.as_str()).collect()))
            .collect()
    }

    /// 離屏畫一幀（命中區、無障礙清單與內容高度和實機相同），不輸出圖檔。
    /// 系統匣「管理情境…」：剛開啟管理中心，以及管理中心已開著時，都切到「系統」頁、展開「情境」並捲過去。
    #[test]
    fn managing_scenes_shows_the_open_group_near_the_top() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let scenes_view = || ManagerScenesView {
            revision: 1,
            scenes: (0..6)
                .map(|i| ManagerSceneRow {
                    id: format!("s{i}"),
                    name: format!("情境 {i}"),
                    widget_count: 1,
                    active: i == 0,
                })
                .collect(),
            ..ManagerScenesView::default()
        };
        // 捲動停下來之後，情境的第一列要在畫面上半部
        let check = |rt: &mut WindowRuntime<'_, '_>| {
            for _ in 0..3 {
                paint_offscreen(&gpu, &mut rt.ui);
                rt.ui.content_scroll.snap();
                rt.after_redraw(HWND::default());
                let _ = rt.poll_scenes(Instant::now());
            }
            paint_offscreen(&gpu, &mut rt.ui);
            assert_eq!(rt.ui.active_tab, MANAGER_TAB_PACKAGES);
            assert!(!rt.ui.collapsed.collapsed(CollapsibleGroup::Scenes));
            assert!(!rt.ui.scroll_to_scenes, "只捲一次，之後可以自由捲動");
            let row = hit_rect(&rt.ui, &HitId::SceneSwitch(0)).expect("scene row");
            assert!(
                row.top > 0.0 && row.top < 580.0 / 2.0,
                "第一個情境在 {}",
                row.top
            );
        };

        let mut input = manager_input_stub();
        input.initial_widget_id = Some(MANAGER_FOCUS_SCENES.to_string());
        let opened = ManagerUiState::from_input(&input, false, initial_tab_for(&input));
        let sent = Cell::new(false);
        let mut on_event = |event: ManagerHostEvent<'_>| -> bool {
            if let ManagerHostEvent::QueryScenes(_, slot) = event {
                *slot = (!sent.replace(true)).then(scenes_view);
            }
            false
        };
        {
            let slot = stub_slot(&gpu, opened, &mut on_event);
            check(&mut slot.runtime.borrow_mut());
        }

        // 已經開著，停在小工具庫
        let ui = ManagerUiState::from_input(&manager_input_stub(), false, MANAGER_TAB_GALLERY);
        let (sent, asked) = (Cell::new(false), Cell::new(false));
        let mut on_event = |event: ManagerHostEvent<'_>| -> bool {
            match event {
                ManagerHostEvent::QueryScenes(_, slot) => {
                    *slot = (!sent.replace(true)).then(scenes_view);
                }
                ManagerHostEvent::PollDesktopRequest { request, .. } if !asked.replace(true) => {
                    request.focus = Some(MANAGER_FOCUS_SCENES.to_string());
                }
                _ => {}
            }
            false
        };
        let slot = stub_slot(&gpu, ui, &mut on_event);
        let mut rt = slot.runtime.borrow_mut();
        let _ = rt.poll_scenes(Instant::now());
        assert_eq!(rt.poll_desktop_request(), (true, false));
        check(&mut rt);
    }

    pub(super) fn paint_offscreen(gpu: &SharedGpuDevice, ui: &mut ManagerUiState) {
        // SAFETY: 於測試擁有的裝置建立離屏目標並成對呼叫 `BeginDraw`/`EndDraw`。
        unsafe {
            let ctx = gpu
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .expect("ctx");
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                ..Default::default()
            };
            let size = D2D_SIZE_U {
                width: 820,
                height: 580,
            };
            let target = ctx
                .CreateBitmap(size, None, 0, &raw const props)
                .expect("target");
            ctx.SetTarget(&target);
            ctx.BeginDraw();
            let painted = paint_manager_window(&ctx, gpu, ui, false);
            ctx.EndDraw(None, None).expect("end");
            painted.expect("paint");
        }
    }

    fn hit_rect(ui: &ManagerUiState, id: &HitId) -> Option<D2D_RECT_F> {
        ui.hits.iter().find(|z| &z.id == id).map(|z| z.rect)
    }

    fn with_form_runtime(ui: ManagerUiState, test: impl FnOnce(&mut WindowRuntime<'_, '_>)) {
        with_runtime(ui, &mut |_: ManagerHostEvent<'_>| false, test);
    }

    /// 以指定的宿主回呼執行（不建立視窗；已先畫過一幀）。
    pub(super) fn with_runtime(
        ui: ManagerUiState,
        on_event: &mut dyn FnMut(ManagerHostEvent<'_>) -> bool,
        test: impl FnOnce(&mut WindowRuntime<'_, '_>),
    ) {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let mut runtime = WindowRuntime {
            shelf_drag: shelf_drag::ShelfDrag::default(),
            gpu: &gpu,
            presenter: Presenter::Pending,
            shadow_hwnd: None,
            metrics: HostMetrics {
                card_width: MANAGER_WIDTH_DIP,
                card_height: MANAGER_HEIGHT_DIP,
                margin: SHADOW_MARGIN_DIP,
                radius: MANAGER_RADIUS_DIP,
                scale: 1.0,
            },
            ui,
            dpi_scale: 1.0,
            ui_zoom: 1.0,
            zoom_resizing: false,
            on_event,
            edit_colors: Rc::new(EditColorTable::default()),
            resizing: false,
            shadow_dirty: false,
            tracking_mouse: false,
            timer_running: false,
            stale_while_hidden: false,
            accepted: false,
            done: false,
            want_material: false,
            shadow_alpha: 0.36,
            uia: None,
            search: None,
            inline_field: None,
            pending_window_cmd: None,
            pending_modal: None,
            thumb_clock: gallery_runtime::ThumbClock::new(Instant::now()),
            retained: retained::RetainedFrame::default(),
        };
        paint_offscreen(&gpu, &mut runtime.ui);
        test(&mut runtime);
    }

    fn value<'a>(rt: &'a WindowRuntime<'_, '_>, key: &str) -> Option<&'a str> {
        rt.ui.widgets[0].config_values.get(key).map(String::as_str)
    }

    /// 全域設定：同款小工具的各頁一起改變，不寫進小工具自己的設定。
    #[test]
    fn shared_fields_follow_on_every_page_and_leave_the_widget_settings() {
        const KEY: &str = "host:test";
        let mut ui = form_ui(&[(KEY, "false"), ("mode", "clock")]);
        let mut second = form_entry(&[(KEY, "false")]);
        second.instance_key.push_str("#2");
        ui.widgets.push(second);
        ui.widgets[1]
            .config_values
            .insert(KEY.to_string(), "true".to_string());
        shared_fields::spread(&mut ui.widgets, 1, KEY);
        let result = ui.to_result();
        assert_eq!(result.shared_settings[KEY], "true");
        assert_eq!(ui.widgets[0].config_values[KEY], "true");
        assert_eq!(result.widgets[0].config_values.len(), 1);
        assert!(result.widgets[1].config_values.is_empty());
    }

    #[test]
    fn status_text_never_reaches_the_info_button() {
        let mut ui = form_ui(&[]);
        for message in [
            "已執行「立即更新天氣」",
            "已複製識別碼「com.example.a-very-long-package-name-that-cannot-fit」",
        ] {
            ui.status_banner = Some(message.to_string());
            paint_offscreen(&SharedGpuDevice::new_warp().expect("WARP device"), &mut ui);
            let status = ui
                .info_zones
                .iter()
                .find(|z| z.key == "status")
                .expect("status text");
            let info = ui
                .hits
                .iter()
                .find(|z| matches!(z.id, HitId::WidgetInfoToggle(_)))
                .expect("info button");
            assert!(status.rect.right <= info.rect.left, "{message}");
            assert!(status.rect.right > status.rect.left, "{message}");
        }
    }

    #[test]
    fn form_sections_split_tiers_and_groups_and_hide_what_does_not_apply() {
        let entry = form_entry(&[]);
        let form = form_sections(&entry.manifest, &entry.config_values);
        assert_eq!(form.mode.map(|f| f.key.as_str()), Some("mode"));
        // 只剩一個選項的設定不列出；條件不成立的欄位不列出
        assert_eq!(
            keys(&form.basic),
            [("外觀", vec!["style"]), ("", vec!["seconds"])]
        );
        assert_eq!(
            keys(&form.advanced),
            [("", vec!["warn"]), ("憑證", vec!["token"])]
        );
        // 換模式後即時改變；舊選項是目前的值時該設定重新出現
        let entry = form_entry(&[("mode", "world"), ("only_old", "b")]);
        let form = form_sections(&entry.manifest, &entry.config_values);
        assert_eq!(
            keys(&form.basic),
            [("外觀", vec!["style"]), ("", vec!["city", "only_old"])]
        );
    }

    #[test]
    fn legacy_options_are_listed_only_while_selected() {
        let entry = form_entry(&[]);
        let style = field(&entry, "style");
        assert_eq!(listed_options(style, "ring"), [0, 1]);
        assert_eq!(listed_options(style, "dash"), [0, 1, 2]);
        assert!((choice_segment(style, "dash") - 2.0).abs() < f32::EPSILON);
        // 不認得的值視為預設值
        assert_eq!(current_option(style, "gone"), 0);
        // 分段控制的位置只計入列出的選項
        let mut first_is_old = style.clone();
        first_is_old.options.rotate_right(1);
        assert_eq!(listed_options(&first_is_old, "bar"), [1, 2]);
        assert!((choice_segment(&first_is_old, "bar") - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn short_choices_stay_segmented_and_the_rest_use_the_dropdown() {
        let entry = form_entry(&[]);
        let style = field(&entry, "style");
        assert!(fits_segmented(style, 2, 160.0, 500.0));
        assert!(fits_segmented(style, 3, 240.0, 500.0));
        assert!(!fits_segmented(style, 4, 240.0, 500.0));
        // 標籤太長：即使只有兩項也改用下拉選單，不換行
        assert!(!fits_segmented(style, 2, 320.0, 500.0));
        let explicit = WidgetConfigField {
            presentation: Some(ConfigPresentation::Dropdown),
            ..style.clone()
        };
        assert!(!fits_segmented(&explicit, 2, 160.0, 500.0));
    }

    #[test]
    fn actions_follow_visible_when_and_never_list_drag_actions() {
        let ids = |values: &[(&str, &str)]| -> Vec<String> {
            let entry = form_entry(values);
            visible_actions(&entry.manifest, &entry.config_values)
                .iter()
                .map(|(_, a)| a.id.clone())
                .collect()
        };
        assert_eq!(ids(&[]), ["refresh"]);
        assert_eq!(ids(&[("mode", "calendar")]), ["sync", "refresh"]);
    }

    #[test]
    fn collapsed_advanced_row_reports_customised_settings() {
        let status = |values: &[(&str, &str)]| {
            let entry = form_entry(values);
            let form = form_sections(&entry.manifest, &entry.config_values);
            advanced_status(&form.advanced, &entry.config_values)
        };
        assert_eq!(status(&[]), "");
        // 存著預設值、或只改了常用設定：不算
        assert_eq!(status(&[("warn", "20"), ("style", "bar")]), "");
        assert_eq!(status(&[("warn", "25"), ("token", "x")]), "已自訂 2 項");
    }

    #[test]
    fn advanced_settings_open_per_widget_and_are_remembered_for_the_session() {
        let hwnd = HWND::default();
        let toggle = HitId::WidgetAdvancedToggle(0);
        let warn = HitId::ConfigNumberInc(0, "warn".to_string());
        with_form_runtime(form_ui(&[]), |rt| {
            assert!(hit_rect(&rt.ui, &toggle).is_some());
            assert!(hit_rect(&rt.ui, &warn).is_none());
            rt.handle_click(hwnd, toggle.clone());
            paint_offscreen(rt.gpu, &mut rt.ui);
            assert!(hit_rect(&rt.ui, &warn).is_some());
        });
        // 管理中心重新開啟（同一次執行期間）：仍然展開
        let reopened = form_ui(&[]);
        assert!(reopened.advanced_open.contains("com.example.form"));
        with_form_runtime(reopened, |rt| {
            rt.handle_click(hwnd, toggle.clone());
        });
        assert!(form_ui(&[]).advanced_open.is_empty());
    }

    /// 把 `key` 的各選項依序改用 `pictures`，並宣告為圖磚。
    fn use_tiles(ui: &mut ManagerUiState, key: &str, pictures: &[&str]) {
        let field = ui.widgets[0]
            .manifest
            .config
            .iter_mut()
            .find(|f| f.key == key)
            .expect("field");
        field.presentation = Some(ConfigPresentation::Tiles);
        for (option, picture) in field.options.iter_mut().zip(pictures) {
            option.picture = (*picture).to_string();
        }
    }

    #[test]
    fn tiles_are_radio_buttons_with_labels_and_wrap_inside_the_card() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let mut ui = form_ui(&[]);
        // 沒有圖片的選項也有圖磚（以文字顯示）；不認得的圖片名稱不影響其他選項
        use_tiles(&mut ui, "mode", &["dial", "month_grid", "no_such_picture"]);
        paint_offscreen(&gpu, &mut ui);
        let tile = |i| hit_rect(&ui, &HitId::ConfigChoice(0, "mode".to_string(), i)).expect("tile");
        for i in 0..4 {
            assert!(tile(i).bottom - tile(i).top > CONTROL_H * 2.0);
            for j in 0..i {
                let (a, b) = (tile(i), tile(j));
                assert!(a.left >= b.right || a.top >= b.bottom);
            }
        }
        assert!(hit_rect(&ui, &HitId::ConfigDropdown(0, "mode".to_string())).is_none());
        let item = |i: usize| {
            ui.a11y_items
                .iter()
                .find(|a| a.key == format!("w0:cfg:mode:{i}"))
                .expect("a11y item")
        };
        assert_eq!(
            (item(0).role, item(0).selected),
            (a11y::Role::Radio, Some(true))
        );
        assert_eq!(
            (item(1).name.as_str(), item(1).selected),
            ("世界時間", Some(false))
        );
        // 尺寸是一列「小／中／大」
        let level = ui
            .hits
            .iter()
            .find(|z| matches!(z.id, HitId::WidgetSizeLevel(..)));
        let size = level.expect("size").rect;
        assert!(size.bottom - size.top < CONTROL_H * 2.0);
        // 「顯示內容」緊接在預覽下方，其次是尺寸，再來才是複製與移除
        assert!((0..4).all(|i| tile(i).bottom < size.top));
        // 高度與內容一致
        let last = hit_rect(&ui, &HitId::WidgetUninstall(0)).expect("uninstall");
        assert!(ui.content_extent >= last.bottom && ui.content_extent - last.bottom <= 40.0);
    }

    /// 「關於」面板：權限全部寫得下，面板裡的按鈕優先於底下的內容；捲動內容時收起來。
    #[test]
    fn the_about_panel_holds_every_permission_and_closes_when_the_page_scrolls() {
        let mut ui = form_ui(&[]);
        ui.info_popover = Some(0);
        with_form_runtime(ui, |rt| {
            let copy = hit_rect(&rt.ui, &HitId::WidgetInfoCopyId(0)).expect("copy button");
            let at = (
                f32::midpoint(copy.left, copy.right),
                f32::midpoint(copy.top, copy.bottom),
            );
            assert_eq!(rt.ui.hit_at(at.0, at.1), Some(HitId::WidgetInfoCopyId(0)));
            // 按下面板外面：不可在整頁蓋上一塊按下狀態（曾經畫成一個大半圓）
            let page = hit_rect(&rt.ui, &HitId::WidgetInfoDismiss).expect("outside");
            let outside = (page.left + 4.0, page.top + 4.0);
            assert_eq!(
                rt.ui.hit_at(outside.0, outside.1),
                Some(HitId::WidgetInfoDismiss)
            );
            let _ = rt.ui.press.press(Some(HitId::WidgetInfoDismiss));
            assert!(rt.ui.press.shown().is_some());
            assert!(pressed_overlay_rect(&rt.ui).is_none());
            let _ = rt.ui.press.cancel();
            // 其他一整塊的範圍按下時也不是膠囊
            for zone in &rt.ui.hits {
                let height = zone.rect.bottom - zone.rect.top;
                let radius = press_overlay_radius(&zone.id, zone.rect);
                assert!(height <= CONTROL_H * 2.0 || radius <= 20.0, "{:?}", zone.id);
            }
            rt.wheel_scroll(HWND::default(), false, 32.0);
            assert_eq!(rt.ui.info_popover, None);
        });
    }

    #[test]
    fn tiles_without_any_known_picture_use_the_plain_control() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let mut ui = form_ui(&[]);
        use_tiles(&mut ui, "mode", &["future_art", "", "", ""]);
        use_tiles(&mut ui, "style", &["", "future_art"]);
        paint_offscreen(&gpu, &mut ui);
        assert!(hit_rect(&ui, &HitId::ConfigDropdown(0, "mode".to_string())).is_some());
        let seg = hit_rect(&ui, &HitId::ConfigChoice(0, "style".to_string(), 0)).expect("segment");
        assert!(seg.bottom - seg.top < CONTROL_H * 2.0);
    }

    #[test]
    fn arrows_move_between_wrapped_tile_rows_and_enter_selects() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let mut ui = form_ui(&[]);
        // 7 個選項排成 4 + 3
        let options = &mut ui.widgets[0].manifest.config[0].options;
        for n in 0..3 {
            options.push(deskkit_common::ConfigChoiceOption {
                value: format!("v{n}"),
                label: format!("選項 {n}"),
                legacy: false,
                picture: "dial".to_string(),
                ..Default::default()
            });
        }
        use_tiles(
            &mut ui,
            "mode",
            &["dial", "digits", "clock_split", "clock_large"],
        );
        paint_offscreen(&gpu, &mut ui);
        let hwnd = HWND::default();
        with_form_runtime(ui, |rt| {
            let key = |i: usize| format!("w0:cfg:mode:{i}");
            let focused = |rt: &WindowRuntime| rt.ui.focus.current.clone().expect("focus");
            rt.ui.focus.set(Some(key(0)));
            rt.handle_nav_key(hwnd, NavKey::Next, false);
            assert_eq!(focused(rt), key(1));
            rt.handle_nav_key(hwnd, NavKey::Down, false);
            assert_eq!(focused(rt), key(5));
            // 最後一列再往下：停在原處
            rt.handle_nav_key(hwnd, NavKey::Down, false);
            assert_eq!(focused(rt), key(5));
            rt.handle_nav_key(hwnd, NavKey::Up, false);
            assert_eq!(focused(rt), key(1));
            rt.handle_nav_key(hwnd, NavKey::End, false);
            assert_eq!(focused(rt), key(6));
            rt.handle_nav_key(hwnd, NavKey::Enter, false);
            assert_eq!(
                rt.ui.widgets[0]
                    .config_values
                    .get("mode")
                    .map(String::as_str),
                Some("v2")
            );
        });
    }

    #[test]
    fn a_single_action_joins_the_settings_card_and_internal_state_is_hidden() {
        let mut ui = form_ui(&[]);
        let manifest = &mut ui.widgets[0].manifest;
        manifest
            .config
            .iter_mut()
            .find(|f| f.key == "warn")
            .expect("warn")
            .tier = ConfigTier::Internal;
        let entry = &ui.widgets[0];
        let form = form_sections(&entry.manifest, &entry.config_values);
        assert!(
            form.basic
                .iter()
                .chain(&form.advanced)
                .all(|s| s.fields.iter().all(|f| f.key != "warn"))
        );
        // `card_only` 的動作只在卡片上使用
        let mut manifest = entry.manifest.clone();
        assert_eq!(visible_actions(&manifest, &entry.config_values).len(), 1);
        for action in &mut manifest.actions {
            action.card_only = true;
        }
        assert_eq!(visible_actions(&manifest, &entry.config_values).len(), 0);
    }

    #[test]
    fn official_manifests_use_known_pictures_and_one_line_descriptions() {
        for (name, text) in [
            (
                "alarm",
                include_str!("../../../widgets/widget-alarm/manifest.toml"),
            ),
            (
                "album",
                include_str!("../../../widgets/widget-album/manifest.toml"),
            ),
            (
                "home",
                include_str!("../../../widgets/widget-home/manifest.toml"),
            ),
            (
                "focus",
                include_str!("../../../widgets/widget-focus/manifest.toml"),
            ),
            (
                "io-network",
                include_str!("../../../widgets/widget-io-network/manifest.toml"),
            ),
            (
                "media",
                include_str!("../../../widgets/widget-media/manifest.toml"),
            ),
            (
                "power",
                include_str!("../../../widgets/widget-power/manifest.toml"),
            ),
            (
                "sticky",
                include_str!("../../../widgets/widget-sticky/manifest.toml"),
            ),
            (
                "controls",
                include_str!("../../../widgets/widget-controls/manifest.toml"),
            ),
            (
                "stocks",
                include_str!("../../../widgets/widget-stocks/manifest.toml"),
            ),
            (
                "system-monitor",
                include_str!("../../../widgets/widget-system-monitor/manifest.toml"),
            ),
            (
                "time",
                include_str!("../../../widgets/widget-time/manifest.toml"),
            ),
            (
                "timer",
                include_str!("../../../widgets/widget-timer/manifest.toml"),
            ),
            (
                "weather",
                include_str!("../../../widgets/widget-weather/manifest.toml"),
            ),
        ] {
            let manifest = WidgetManifest::from_toml_str(text).expect(name);
            // 模式的名稱在側邊欄、小工具庫與設定頁都相同
            if let Some(modes) = manifest.config.iter().find(|f| f.key == "mode") {
                assert_eq!(modes.label, "顯示內容", "{name}");
                for option in &modes.options {
                    let variant = deskkit_common::family::registry::variant_by_id(&option.value);
                    assert_eq!(variant.map(|v| v.name), Some(option.label.as_str()));
                }
            }
            for field in &manifest.config {
                let tiles = field.presentation == Some(ConfigPresentation::Tiles);
                for option in &field.options {
                    let known = crate::option_art::picture(&option.picture).is_some();
                    assert_eq!(
                        known,
                        tiles && !option.legacy,
                        "{name}.{} {}",
                        field.key,
                        option.value
                    );
                }
                if tiles {
                    assert!(
                        field.description.chars().count() <= 20,
                        "{name}.{}",
                        field.key
                    );
                }
            }
            assert!(
                manifest.config.iter().filter(|f| f.key == "mode").count() <= 1,
                "{name}: mode appears once"
            );
        }
    }

    #[test]
    fn row_heights_match_what_is_painted() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        for advanced in [false, true] {
            for mode in ["clock", "world", "calendar"] {
                let mut ui = form_ui(&[("mode", mode)]);
                if advanced {
                    ui.advanced_open.insert("com.example.form".to_string());
                }
                paint_offscreen(&gpu, &mut ui);
                // 內容高度剛好包住最後一個控制項（「解除安裝」）
                let last = hit_rect(&ui, &HitId::WidgetUninstall(0)).expect("uninstall");
                assert!(ui.content_extent >= last.bottom, "{mode} {advanced}");
                assert!(ui.content_extent - last.bottom <= 40.0, "{mode} {advanced}");
                // 設定頁的控制項彼此不重疊
                let rows: Vec<&HitZone> = ui
                    .hits
                    .iter()
                    .filter(|z| {
                        matches!(
                            z.id,
                            HitId::ConfigBool(..)
                                | HitId::ConfigDropdown(..)
                                | HitId::ConfigTextEdit(..)
                                | HitId::WidgetAction(..)
                                | HitId::WidgetAdvancedToggle(_)
                                | HitId::WidgetAppearanceToggle(_)
                                | HitId::WidgetUninstall(_)
                        )
                    })
                    .collect();
                for (i, a) in rows.iter().enumerate() {
                    for b in rows.iter().skip(i + 1) {
                        assert!(
                            a.rect.bottom <= b.rect.top + 0.01
                                || b.rect.bottom <= a.rect.top + 0.01,
                            "{:?} {:?}",
                            a.id,
                            b.id
                        );
                    }
                }
            }
        }
        // 長說明換行：列變高，而且每一行都放得進列內
        let mut ui = form_ui(&[]);
        paint_offscreen(&gpu, &mut ui);
        let row = hit_rect(&ui, &HitId::ConfigBool(0, "seconds".to_string())).expect("row");
        assert!(row.bottom - row.top >= described_row_height(2) - 0.01);
        assert!((described_row_height(1) - ROW_H_CAPTION).abs() < f32::EPSILON);
        for lines in 2..6 {
            #[allow(clippy::cast_precision_loss)]
            let text_bottom = 27.0 + lines as f32 * CAPTION_LINE_H;
            assert!(described_row_height(lines) >= text_bottom);
        }
    }

    #[test]
    fn dropdown_opens_picks_and_returns_focus_with_the_keyboard() {
        let hwnd = HWND::default();
        let anchor = "w0:cfg:mode";
        with_form_runtime(form_ui(&[]), |rt| {
            rt.ui.focus.set(Some(anchor.to_string()));
            assert!(rt.handle_nav_key(hwnd, NavKey::Down, false));
            paint_offscreen(rt.gpu, &mut rt.ui);
            assert_eq!(rt.ui.focus.current.as_deref(), Some("menu:clock"));
            // 開啟的那次按鍵不放（自動重複）：不會接著選定
            assert!(rt.handle_nav_key(hwnd, NavKey::Enter, true));
            assert!(rt.ui.menu.is_some());
            rt.handle_nav_key(hwnd, NavKey::Down, false);
            rt.handle_nav_key(hwnd, NavKey::Enter, false);
            assert!(rt.ui.menu.is_none());
            assert_eq!(value(rt, "mode"), Some("world"));
            paint_offscreen(rt.gpu, &mut rt.ui);
            assert_eq!(rt.ui.focus.current.as_deref(), Some(anchor));
            // 欄位隨模式即時換掉
            assert!(hit_rect(&rt.ui, &HitId::ConfigTextEdit(0, "city".into())).is_some());
            assert!(hit_rect(&rt.ui, &HitId::ConfigBool(0, "seconds".into())).is_none());
            // Esc 只關閉選單：設定不變、視窗不關
            rt.activate(hwnd, anchor);
            assert!(rt.ui.menu.is_some());
            rt.handle_nav_key(hwnd, NavKey::End, false);
            rt.handle_nav_key(hwnd, NavKey::Escape, false);
            assert!(rt.ui.menu.is_none() && !rt.done);
            assert_eq!(value(rt, "mode"), Some("world"));
            assert_eq!(rt.ui.focus.current.as_deref(), Some(anchor));
        });
    }

    #[test]
    fn clicking_outside_an_open_menu_only_closes_it() {
        let hwnd = HWND::default();
        let dropdown = HitId::ConfigDropdown(0, "mode".to_string());
        with_form_runtime(form_ui(&[]), |rt| {
            rt.handle_click(hwnd, dropdown.clone());
            paint_offscreen(rt.gpu, &mut rt.ui);
            // 選單外的任何地方（包含關閉鈕與側邊欄）都是「關閉選單」
            for (x, y) in [(40.0, 60.0), (800.0, 20.0), (300.0, 560.0)] {
                assert_eq!(rt.ui.hit_at(x, y), Some(HitId::MenuBackdrop));
            }
            let menu = rt.ui.menu.as_ref().expect("menu");
            let row = menu.row_rect(2).expect("row");
            let (x, y) = (row.left + 20.0, row.top + 10.0);
            assert_eq!(rt.ui.hit_at(x, y), Some(HitId::MenuItem(2)));
            rt.handle_click(hwnd, HitId::MenuBackdrop);
            assert!(rt.ui.menu.is_none());
            assert!(rt.ui.widgets[0].enabled && value(rt, "mode").is_none());
            // 再按一次同一個控制項：開啟後關閉
            rt.handle_click(hwnd, dropdown.clone());
            assert!(rt.ui.menu.is_some());
            rt.handle_click(hwnd, dropdown.clone());
            assert!(rt.ui.menu.is_none());
            // 滾輪在選單外：關閉並讓頁面照常捲動；在選單內：捲動選單
            rt.handle_click(hwnd, dropdown.clone());
            paint_offscreen(rt.gpu, &mut rt.ui);
            assert!(rt.wheel_over_menu(x, y, 32.0));
            assert!(rt.ui.menu.is_some());
            assert!(!rt.wheel_over_menu(40.0, 60.0, 32.0));
            assert!(rt.ui.menu.is_none());
            // 換頁關閉選單
            rt.handle_click(hwnd, dropdown);
            rt.switch_tab(MANAGER_TAB_APPEARANCE);
            assert!(rt.ui.menu.is_none());
        });
    }

    #[test]
    fn open_menu_is_the_top_list_and_the_only_place_for_focus() {
        use a11y::{A11yTree, ContainerKind, MENU_KEY, NodeRole, Role};
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let mut ui = form_ui(&[]);
        let mode = &mut ui.widgets[0].manifest.config[0];
        for n in 4..40 {
            mode.options.push(deskkit_common::ConfigChoiceOption {
                value: format!("v{n}"),
                label: format!("選項 {n}"),
                legacy: false,
                picture: String::new(),
                ..Default::default()
            });
        }
        let mut menu = config_choice_menu(&ui, 0, "mode").expect("menu");
        if let Some(MenuEntry::Item(item)) = menu.entries.get_mut(2) {
            item.disabled = true;
        }
        ui.menu = Some(menu);
        ui.sync_menu_focus();
        paint_offscreen(&gpu, &mut ui);
        let item = |key: &str| {
            ui.a11y_items
                .iter()
                .find(|i| i.key == key)
                .expect("a11y item")
        };
        assert_eq!(item("w0:cfg:mode").expanded, Some(true));
        // 焦點只在選單內；停用的項目看得到但不能選
        assert_eq!(ui.focus.current.as_deref(), Some("menu:clock"));
        assert!(
            a11y::focus_items(&ui.a11y_items)
                .iter()
                .all(|i| i.key.starts_with("menu:"))
        );
        let first = item("menu:clock");
        assert_eq!((first.role, first.selected), (Role::Option, Some(true)));
        assert!(!item("menu:calendar").enabled);
        // 全部選項都在樹中（含捲出範圍的），清單是根節點的最後一個子節點
        let tree = A11yTree::build(&ui.a11y_items, &a11y::tree_context(&ui, 1.0));
        let list = tree.find(MENU_KEY).expect("menu node");
        assert_eq!(tree.nodes[0].children.last(), Some(&list));
        assert_eq!(tree.nodes[list].children.len(), 40);
        assert_eq!(
            tree.nodes[list].role,
            NodeRole::Container(ContainerKind::OptionList)
        );
        assert_eq!(tree.nodes[list].name, "模式");
        assert!(tree.nodes[list].selection_container());
        let bottom = tree.find("menu:v39").expect("last option");
        assert!(tree.nodes[bottom].visible_bounds().is_none());
        assert!(tree.nodes[bottom].selectable());
        // 選單蓋住的位置讀到的是選單項目
        let r = first.rect;
        let hit = tree.hit_test(r.left + 20.0, r.top + 10.0);
        assert_eq!(tree.nodes[hit].key, "menu:clock");
    }

    #[test]
    fn focus_moves_to_a_neighbour_when_its_field_disappears() {
        let gpu = SharedGpuDevice::new_warp().expect("WARP device");
        let mut ui = form_ui(&[]);
        paint_offscreen(&gpu, &mut ui);
        ui.focus.set(Some("w0:cfg:seconds".to_string()));
        paint_offscreen(&gpu, &mut ui);
        assert_eq!(ui.focus.current.as_deref(), Some("w0:cfg:seconds"));
        ui.widgets[0]
            .config_values
            .insert("mode".to_string(), "calendar".to_string());
        paint_offscreen(&gpu, &mut ui);
        let focus = ui.focus.current.clone().expect("focus");
        assert!(focus.starts_with("w0:"), "{focus}");
        // 選掉舊選項後下拉選單變成分段控制：焦點跟到新的控制項
        let mut ui = form_ui(&[("only_old", "b")]);
        ui.widgets[0].manifest.config.retain(|f| f.key != "seconds");
        if let Some(f) = ui.widgets[0]
            .manifest
            .config
            .iter_mut()
            .find(|f| f.key == "style")
        {
            f.options.push(deskkit_common::ConfigChoiceOption {
                value: "older".to_string(),
                label: "更舊的".to_string(),
                legacy: true,
                picture: String::new(),
                ..Default::default()
            });
            f.options.push(deskkit_common::ConfigChoiceOption {
                value: "third".to_string(),
                label: "點陣".to_string(),
                legacy: false,
                picture: String::new(),
                ..Default::default()
            });
        }
        ui.widgets[0]
            .config_values
            .insert("style".to_string(), "older".to_string());
        ui.focus.set(Some("w0:cfg:style".to_string()));
        paint_offscreen(&gpu, &mut ui);
        assert_eq!(ui.focus.current.as_deref(), Some("w0:cfg:style"));
        ui.widgets[0]
            .config_values
            .insert("style".to_string(), "bar".to_string());
        paint_offscreen(&gpu, &mut ui);
        assert_eq!(ui.focus.current.as_deref(), Some("w0:cfg:style:1"));
    }

    #[test]
    fn hidden_or_collapsed_text_fields_stop_editing() {
        let editing = |values: &[(&str, &str)], key: &str| {
            let mut ui = form_ui(values);
            preview_inline_edit(&mut ui, key, MANAGER_FIRST_WIDGET_TAB);
            assert!(ui.inline_edit.is_some());
            ui
        };
        assert!(!inline_edit_hidden(&editing(&[("mode", "world")], "city")));
        assert!(inline_edit_hidden(&editing(&[], "city")));
        let mut ui = editing(&[], "token");
        assert!(inline_edit_hidden(&ui));
        ui.advanced_open.insert("com.example.form".to_string());
        assert!(!inline_edit_hidden(&ui));
    }
}
