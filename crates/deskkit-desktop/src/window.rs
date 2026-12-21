//! 獨立桌面小工具視窗（`WS_POPUP` + `WS_EX_TOOLWINDOW` + `WS_EX_NOACTIVATE` + 圓角外 `HTTRANSPARENT` 透傳 + Z-Order 鎖底 + Per-Monitor DPI v2）。

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::time::Instant;

use deskkit_common::{CARD_CORNER_RADIUS_DIP, CARD_SHADOW_OUTSET_DIP};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_DONOTROUND, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::IRawElementProviderSimple;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWL_EXSTYLE, GWLP_HWNDPARENT, GWLP_USERDATA,
    GetClientRect, GetCursorPos, GetWindowLongPtrW, GetWindowRect, HTCLIENT, HTTRANSPARENT,
    HWND_BOTTOM, HWND_TOPMOST, MA_NOACTIVATE, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, WINDOW_EX_STYLE, WINDOWPOS, WM_CAPTURECHANGED, WM_DPICHANGED, WM_GETOBJECT,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCCREATE, WM_NCHITTEST, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_WINDOWPOSCHANGING, WNDCLASSEXW,
    WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::DesktopError;
use crate::grid::RectI32;
use crate::uia::{self, AccessibleButton, WM_APP_WIDGET_INVOKE, WidgetA11yRef};

/// Windows 11 DWM Transient (Acrylic) Backdrop 常數值（`DWMSBT_TRANSIENTWINDOW = 3`）。
const DWMSBT_TRANSIENTWINDOW: u32 = 3;
/// Windows 11 關閉系統 Backdrop 常數值（`DWMSBT_NONE = 1`），用於自模糊桌布主方案避免 8px DWM 圓角衝突。
const DWMSBT_NONE: u32 = 1;
pub(crate) const WIDGET_WINDOW_CLASS: PCWSTR = w!("DeskKitWidgetWindowClass");
/// 小工具卡片視窗的類別名稱（前景判斷用，見 `occlusion::classify_foreground`）。
pub const WIDGET_WINDOW_CLASS_NAME: &str = "DeskKitWidgetWindowClass";
/// 卡片視窗的基本延伸樣式（DirectComposition 模式另加 `WS_EX_NOREDIRECTIONBITMAP`）。
///
/// `WS_EX_TOOLWINDOW` 讓卡片不出現在工作列與 Alt+Tab，也不被虛擬桌面當成 App 視窗追蹤，
/// 因此會顯示在每一個虛擬桌面（`SC-08`）；拿掉它會同時破壞 `Win+D` 免疫，見 `virtual_desktop.rs` 的回歸測試。
pub(crate) const CARD_BASE_EX_STYLE: WINDOW_EX_STYLE =
    WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0);
/// Win32 `WM_MOUSELEAVE` (`0x02A3`)：游標離開小工具視窗客戶區時由 `TrackMouseEvent(TME_LEAVE)` 投遞。
const WM_MOUSELEAVE: u32 = 0x02A3;

/// 毛玻璃底層模式（支援 Phase 0 `P0-02` 自模糊桌布 vs DWM Backdrop 實機對照）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackdropMode {
    /// 主方案：關閉 DWM 8px 系統圓角與系統 Acrylic，由 Direct2D 自繪 24 DIP（`CARD_CORNER_RADIUS_DIP`）Apple Squircle 圓角 + 預先模糊桌布快取
    #[default]
    SelfBlurredWallpaper,
    /// 對照方案：啟用 Windows 11 DWM `DWMSBT_TRANSIENTWINDOW` 系統毛玻璃
    DwmAcrylic,
}

/// 視窗建立與行為配置。
#[derive(Debug, Clone, Copy)]
pub struct WidgetWindowConfig {
    /// 初始螢幕座標與像素尺寸
    pub bounds: RectI32,
    /// 選配的桌面宿主 Owner（用於 `Win+D` 免疫，指向 `Progman` 或 `SHELLDLL_DefView` 宿主）
    pub desktop_owner: Option<HWND>,
    /// 是否啟用 `WS_EX_NOREDIRECTIONBITMAP`（DirectComposition 合成模式必備）
    pub use_direct_composition: bool,
    /// 是否鎖定於桌面底層（Z-Order Guard）
    pub pin_to_bottom: bool,
    /// 毛玻璃渲染模式
    pub backdrop_mode: BackdropMode,
}

/// DPI 變更後待渲染層同步的視窗尺寸與縮放比。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PendingResize {
    /// 新實體像素寬度
    pub width_px: u32,
    /// 新實體像素高度
    pub height_px: u32,
    /// 新 DPI 縮放比例（`dpi / 96.0`）
    pub dpi_scale: f32,
}

/// 視窗執行期狀態（存於 `GWLP_USERDATA` 供 `WndProc` 安全存取）。
#[allow(clippy::struct_excessive_bools)]
struct WindowState {
    pin_to_bottom: bool,
    peeking: bool,
    locked: bool,
    pointer_down: bool,
    dragging: bool,
    tracking_hover: bool,
    hover_changed: bool,
    hover_client_dip: Option<(f32, f32)>,
    press_changed: bool,
    pressed_client_dip: Option<(f32, f32)>,
    pending_wheel_delta: i16,
    press_screen_x: i32,
    press_screen_y: i32,
    press_win_x: i32,
    press_win_y: i32,
    current_win_rect: RectI32,
    last_drag_sample_at: Option<Instant>,
    drag_vx: f32,
    drag_vy: f32,
    release_velocity: (f32, f32),
    press_client_dip: (f32, f32),
    drag_started: bool,
    drag_finished: bool,
    current_dpi: u32,
    /// 卡片四周透明外擴邊（實體像素；隨 DPI 更新）
    outset_px: i32,
    pending_resize: Option<PendingResize>,
    last_click_dip: Option<(f32, f32)>,
    /// 卡片本體以外也要接收滑鼠的區域（卡片座標 DIP：左, 上, 右, 下），例如卡片外側的堆疊頁碼
    extra_hit_dip: Option<(f32, f32, f32, f32)>,
    /// 在卡片本體按下右鍵後放開的螢幕座標（實體像素），等待宿主顯示右鍵選單
    context_menu_at: Option<(i32, i32)>,
    /// 卡片取得鍵盤焦點時按了 Ctrl+Z（`FP-91`），等待宿主取走
    undo_key: bool,
    /// UI Automation 共用快照（卡片名稱與按鈕）
    a11y: WidgetA11yRef,
    /// 已交給 UI Automation 的根提供者（視窗銷毀前中斷）
    uia_root: Option<IRawElementProviderSimple>,
}

/// Apple 連續曲率圓角（Squircle）延伸倍率與三段三次貝茲係數（單位：圓角半徑 `r`），
/// 與 `deskkit-render/src/painter.rs::squircle_geometry` 保持完全同源。
const SQUIRCLE_EXTENT: f32 = 1.528_665;
/// 第一段貝茲（邊緣切點至轉角主弧）之短軸終點；此區間 `x(t) = SQUIRCLE_SEG0_END_X * t^3` 具閉式反函數。
const SQUIRCLE_SEG0_END_X: f32 = 0.074_911;
/// 第一段貝茲沿長軸之四個控制點（`t = 0..=1` 單調遞減，自 `SQUIRCLE_EXTENT` 至 `0.631_494`）。
const SQUIRCLE_SEG0_Y: [f32; 4] = [SQUIRCLE_EXTENT, 1.088_493, 0.868_407, 0.631_494];
/// 第二段貝茲（轉角主弧）之四個軸向控制點（對稱軸互為反向序列）。
const SQUIRCLE_SEG1_X: [f32; 4] = [0.074_911, 0.169_060, 0.372_824, 0.631_494];
const SQUIRCLE_SEG1_Y: [f32; 4] = [0.631_494, 0.372_824, 0.169_060, 0.074_911];
/// 第二段貝茲於對角線 `t = 0.5` 之座標：`0.125*(p0+p3) + 0.375*(p1+p2)`。
const SQUIRCLE_DIAGONAL: f32 = 0.125 * (SQUIRCLE_SEG1_X[0] + SQUIRCLE_SEG1_X[3])
    + 0.375 * (SQUIRCLE_SEG1_X[1] + SQUIRCLE_SEG1_X[2]);

#[inline]
fn eval_cubic(p: [f32; 4], t: f32) -> f32 {
    let u = 1.0 - t;
    let uu = u * u;
    let tt = t * t;
    uu * u * p[0] + 3.0 * uu * t * p[1] + 3.0 * u * tt * p[2] + tt * t * p[3]
}

#[inline]
fn eval_cubic_deriv(p: [f32; 4], t: f32) -> f32 {
    let u = 1.0 - t;
    3.0 * (u * u * (p[1] - p[0]) + 2.0 * u * t * (p[2] - p[1]) + t * t * (p[3] - p[2]))
}

/// 判斷卡片座標 `(x, y)` 是否落於 Apple 連續曲率圓角（Squircle）內部（無分配純幾何函式，與 `WM_NCHITTEST` 及單元測試共用）。
///
/// 幾何邊界與 `deskkit-render/src/painter.rs::squircle_geometry`（`SQUIRCLE_EXTENT = 1.528_665` 與三段三次貝茲係數）完全對齊：
/// 落於四角圓角外的透明角落點 100% 回傳 `false`，`WM_NCHITTEST` 據此回傳 `HTTRANSPARENT` 透傳給桌面圖標。
#[must_use]
#[allow(clippy::many_single_char_names)] // 沿用貝茲幾何標準符號（x y r u v t nx ny）
pub fn point_inside_squircle(x: f32, y: f32, width: f32, height: f32, radius: f32) -> bool {
    if !(0.0..width).contains(&x) || !(0.0..height).contains(&y) {
        return false;
    }
    if radius <= 0.0 {
        return true;
    }
    let r = radius.min(width.min(height) * 0.5 / SQUIRCLE_EXTENT);
    if r <= 0.0 {
        return true;
    }

    // 摺疊至最近角落，取得至相鄰兩邊的垂直距離
    let dx = x.min(width - x);
    let dy = y.min(height - y);
    let extent = SQUIRCLE_EXTENT * r;
    if dx >= extent || dy >= extent {
        return true;
    }

    // 歸一化並依對角線對稱摺疊使 `0 <= u <= v < SQUIRCLE_EXTENT`
    let nx = dx / r;
    let ny = dy / r;
    let (u, v) = if nx <= ny { (nx, ny) } else { (ny, nx) };

    // 邊界曲線單調遞減且在 (SQUIRCLE_DIAGONAL, SQUIRCLE_DIAGONAL) 跨過對角線；
    // 當 `u >= SQUIRCLE_DIAGONAL` 且 `v >= u` 時必在曲線內側。
    if u >= SQUIRCLE_DIAGONAL {
        return true;
    }

    let boundary_v = if u <= SQUIRCLE_SEG0_END_X {
        // 第一段 `x(t) = SQUIRCLE_SEG0_END_X * t^3`，直接閉式開立方根求精確參數 `t`
        let t = (u / SQUIRCLE_SEG0_END_X).clamp(0.0, 1.0).cbrt();
        eval_cubic(SQUIRCLE_SEG0_Y, t)
    } else {
        // 第二段前半 `t in [0, 0.5]`，`x(t)` 嚴格單調遞增且導數恆 >= 0.282；
        // 4 次牛頓迭代即收斂至 f32 機器精度（< 1e-6）。
        let mut t = 0.5 * (u - SQUIRCLE_SEG0_END_X) / (SQUIRCLE_DIAGONAL - SQUIRCLE_SEG0_END_X);
        for _ in 0..4 {
            let err = eval_cubic(SQUIRCLE_SEG1_X, t) - u;
            let deriv = eval_cubic_deriv(SQUIRCLE_SEG1_X, t);
            t = (t - err / deriv).clamp(0.0, 0.5);
        }
        eval_cubic(SQUIRCLE_SEG1_Y, t)
    };

    v >= boundary_v
}

/// 判斷客戶區座標 `(x, y)` 是否落於標準圓弧圓角矩形內部（純幾何函式，與 Direct2D `CreateRoundedRectangleGeometry` 一致，供桌面輕量提示膠囊等使用）。
///
/// 落於四個圓角外的透明角落點回傳 `false`，`WM_NCHITTEST` 將據此回傳 `HTTRANSPARENT` 透傳給桌面圖標。
#[must_use]
pub fn point_inside_rounded_rect(x: f32, y: f32, width: f32, height: f32, radius: f32) -> bool {
    if x < 0.0 || y < 0.0 || x >= width || y >= height {
        return false;
    }
    let r = radius.clamp(0.0, (width * 0.5).min(height * 0.5));
    if r <= 0.0 {
        return true;
    }

    let dx = if x < r {
        r - x
    } else if x > width - r {
        x - (width - r)
    } else {
        0.0
    };

    let dy = if y < r {
        r - y
    } else if y > height - r {
        y - (height - r)
    } else {
        0.0
    };

    dx * dx + dy * dy <= r * r
}

/// 獨立桌面小工具視窗之 RAII 封裝；離開作用域時自動 `DestroyWindow`。
pub struct WidgetWindow {
    hwnd: HWND,
    state_ptr: *mut WindowState,
}

impl WidgetWindow {
    /// 建立一個隱藏狀態的獨立桌面小工具視窗（尚未 `ShowWindow`，待首幀渲染完畢再顯示避免閃白）。
    ///
    /// # Errors
    /// Win32 視窗類別註冊或視窗建立失敗時回傳 [`DesktopError`]。
    pub fn create(config: WidgetWindowConfig) -> Result<Self, DesktopError> {
        // SAFETY: 所有 Win32 結構皆已零初始化並填入有效指標與常數；`state_ptr` 生命週期由 `Self::drop` 嚴格管理。
        unsafe {
            let hinstance = GetModuleHandleW(PCWSTR::null())?;

            let wc = WNDCLASSEXW {
                cbSize: u32::try_from(std::mem::size_of::<WNDCLASSEXW>()).unwrap_or(0),
                lpfnWndProc: Some(widget_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: WIDGET_WINDOW_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&raw const wc);

            let mut ex_style = CARD_BASE_EX_STYLE;
            if config.use_direct_composition {
                ex_style |= WS_EX_NOREDIRECTIONBITMAP;
            }

            let state = Box::new(WindowState {
                pin_to_bottom: config.pin_to_bottom,
                peeking: false,
                locked: false,
                pointer_down: false,
                dragging: false,
                tracking_hover: false,
                hover_changed: false,
                hover_client_dip: None,
                press_changed: false,
                pressed_client_dip: None,
                pending_wheel_delta: 0,
                press_screen_x: 0,
                press_screen_y: 0,
                press_win_x: config.bounds.x,
                press_win_y: config.bounds.y,
                current_win_rect: config.bounds,
                last_drag_sample_at: None,
                drag_vx: 0.0,
                drag_vy: 0.0,
                release_velocity: (0.0, 0.0),
                press_client_dip: (0.0, 0.0),
                drag_started: false,
                drag_finished: false,
                current_dpi: 96,
                outset_px: 0,
                pending_resize: None,
                last_click_dip: None,
                extra_hit_dip: None,
                context_menu_at: None,
                undo_key: false,
                a11y: uia::new_shared(HWND(std::ptr::null_mut())),
                uia_root: None,
            });
            let state_ptr = Box::into_raw(state);

            let hwnd = CreateWindowExW(
                ex_style,
                WIDGET_WINDOW_CLASS,
                w!("DeskKit Widget"),
                WS_POPUP | WS_CLIPSIBLINGS,
                config.bounds.x,
                config.bounds.y,
                config.bounds.width,
                config.bounds.height,
                None,
                None,
                Some(hinstance.into()),
                Some(state_ptr.cast::<c_void>()),
            );

            let hwnd = match hwnd {
                Ok(handle) if !handle.0.is_null() => handle,
                Ok(_) => {
                    drop(Box::from_raw(state_ptr));
                    return Err(DesktopError::WindowCreationFailed);
                }
                Err(err) => {
                    drop(Box::from_raw(state_ptr));
                    return Err(DesktopError::Win32(err));
                }
            };

            // 無障礙快照需要真正的視窗控制代碼（換算按鈕的螢幕座標、投遞 Invoke 訊息）
            (*state_ptr).a11y = uia::new_shared(hwnd);
            let actual_dpi = GetDpiForWindow(hwnd);
            if actual_dpi > 0 {
                (*state_ptr).current_dpi = actual_dpi;
            }
            // 視窗比卡片四周各大一圈透明外擴邊（投影與拿起放大的繪製空間）
            (*state_ptr).outset_px = shadow_outset_px((*state_ptr).current_dpi);

            if let Some(owner) = config.desktop_owner {
                // 設定桌面宿主為 Owner（非 SetParent），保留獨立輸入與透明合成同時維持 Win+D 免疫
                let _ = SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as isize);
            }

            apply_win11_backdrop_attributes(hwnd, config.backdrop_mode);

            // `move_to` 會一併把視窗置於 Z 序底層；不另外呼叫一次 `SetWindowPos`
            //（每次置底約 20 ms，冷啟動時每個小工具省下一半的視窗建立時間）。
            let window = Self { hwnd, state_ptr };
            window.move_to(config.bounds);
            Ok(window)
        }
    }

    /// 取得底層 Win32 `HWND`。
    #[must_use]
    pub const fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 以不搶焦點方式顯示視窗（應於首幀 GPU Surface 提交後呼叫，零閃白）。
    pub fn show_no_activate(&self) {
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效。
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
    }

    /// 隱藏視窗（供直播/截圖全域隱藏快捷鍵使用）。
    pub fn hide(&self) {
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效。
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// 取得卡片四周透明外擴邊（實體像素）。
    #[must_use]
    pub fn outset_px(&self) -> i32 {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效。
        unsafe {
            if self.state_ptr.is_null() {
                0
            } else {
                (*self.state_ptr).outset_px
            }
        }
    }

    /// 取得繪圖表面（含外擴邊之完整視窗）的實體像素尺寸。
    #[must_use]
    pub fn surface_size_px(&self) -> (u32, u32) {
        let card = self.screen_rect();
        let outset = self.outset_px();
        (
            u32::try_from(card.width + 2 * outset).unwrap_or(1).max(1),
            u32::try_from(card.height + 2 * outset).unwrap_or(1).max(1),
        )
    }

    /// 取得卡片本體的螢幕座標矩形（實體像素；不含投影外擴邊）。
    #[must_use]
    pub fn screen_rect(&self) -> RectI32 {
        let mut r = RECT::default();
        let o = self.outset_px();
        // SAFETY: `self.hwnd` 有效且傳入有效 `RECT` 指標。
        if unsafe { GetWindowRect(self.hwnd, &raw mut r).is_ok() } {
            RectI32::new(
                r.left + o,
                r.top + o,
                r.right - r.left - 2 * o,
                r.bottom - r.top - 2 * o,
            )
        } else {
            RectI32::new(0, 0, 0, 0)
        }
    }

    /// 取得目前 DPI 縮放比例（`1.0` = 96 DPI）。
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn dpi_scale(&self) -> f32 {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效。
        let dpi = unsafe {
            if self.state_ptr.is_null() {
                96
            } else {
                (*self.state_ptr).current_dpi
            }
        };
        (dpi as f32 / 96.0).max(0.5)
    }

    /// 取出並清除最近一次 `WM_DPICHANGED` 待同步的 Surface Resize 請求。
    pub fn take_pending_resize(&mut self) -> Option<PendingResize> {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間保證有效且由 UI 執行緒獨佔存取。
        unsafe {
            if self.state_ptr.is_null() {
                None
            } else {
                (*self.state_ptr).pending_resize.take()
            }
        }
    }

    /// 取出並清除最近一次滑鼠左鍵點擊之客戶區 DIP 座標（供按鈕點擊動作派發）。
    pub fn take_last_click_dip(&mut self) -> Option<(f32, f32)> {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間保證有效。
        unsafe {
            if self.state_ptr.is_null() {
                None
            } else {
                (*self.state_ptr).last_click_dip.take()
            }
        }
    }

    /// 取出並清除待顯示的右鍵選單位置（螢幕實體像素）。
    ///
    /// 只有在卡片本體上按右鍵才會產生：圓角外與投影外擴邊在 `WM_NCHITTEST` 已回傳 `HTTRANSPARENT`，
    /// 右鍵訊息會直接送到桌面，不會進入本視窗。
    pub fn take_context_menu_request(&mut self) -> Option<(i32, i32)> {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且由 UI 執行緒獨佔存取。
        unsafe {
            if self.state_ptr.is_null() {
                None
            } else {
                (*self.state_ptr).context_menu_at.take()
            }
        }
    }

    /// 取出「卡片有鍵盤焦點時按了 Ctrl+Z」（`FP-91`；宿主據此復原上一個堆疊操作）。
    pub fn take_undo_key(&mut self) -> bool {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且由 UI 執行緒獨佔存取。
        unsafe { !self.state_ptr.is_null() && std::mem::take(&mut (*self.state_ptr).undo_key) }
    }

    /// 檢查並取出滑鼠懸停狀態變更（`Some(Some((x, y)))` = 游標停於卡片內 DIP 座標，`Some(None)` = 離開卡片，`None` = 無變動）。
    pub fn take_hover_change(&mut self) -> Option<Option<(f32, f32)>> {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且由 UI 執行緒獨佔存取。
        unsafe {
            if self.state_ptr.is_null() || !(*self.state_ptr).hover_changed {
                None
            } else {
                (*self.state_ptr).hover_changed = false;
                Some((*self.state_ptr).hover_client_dip)
            }
        }
    }

    /// 檢查並取出滑鼠按壓狀態變更（`Some(Some((x, y)))` = 於卡片內 DIP 座標按下，
    /// `Some(None)` = 已放開、轉為拖移或被取消，`None` = 無變動），供按鈕按壓視覺回饋使用。
    pub fn take_press_change(&mut self) -> Option<Option<(f32, f32)>> {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且由 UI 執行緒獨佔存取。
        unsafe {
            if self.state_ptr.is_null() || !(*self.state_ptr).press_changed {
                None
            } else {
                (*self.state_ptr).press_changed = false;
                Some((*self.state_ptr).pressed_client_dip)
            }
        }
    }

    /// 取出並清空累計之滑鼠滾輪增量（供 Smart Stack 同格小工具切換使用）。
    pub fn take_wheel_delta(&mut self) -> i16 {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且由 UI 執行緒獨佔存取。
        unsafe {
            if self.state_ptr.is_null() {
                0
            } else {
                std::mem::take(&mut (*self.state_ptr).pending_wheel_delta)
            }
        }
    }

    /// 切換「快速偷看（Peek）」浮現於最上層或退回桌面底層（對應 `SC-09`）。
    pub fn set_peek_topmost(&mut self, peek: bool) {
        // SAFETY: `self.hwnd` 與 `self.state_ptr` 於 `Self` 存活期間有效。
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).peeking = peek;
            }
            let z_after = if peek { HWND_TOPMOST } else { HWND_BOTTOM };
            let _ = SetWindowPos(
                self.hwnd,
                Some(z_after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    /// 設定卡片本體以外也接收滑鼠的區域（卡片座標 DIP：左, 上, 右, 下；`None` 取消）。
    /// 只在需要時（例如堆疊頁碼顯示中）設定，其餘時間外擴邊一律透傳給桌面。
    pub fn set_extra_hit_rect_dip(&mut self, rect: Option<(f32, f32, f32, f32)>) {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間保證有效且獨佔可變存取。
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).extra_hit_dip = rect;
            }
        }
    }

    /// 切換是否處於拖移狀態（拖移時暫時放寬 `HWND_BOTTOM` 鎖定以利流暢移動）。
    pub fn set_dragging(&mut self, dragging: bool) {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間保證有效且獨佔可變存取。
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).dragging = dragging;
            }
        }
    }

    /// 將此小工具視窗壓回桌面底層（非 Peek 模式下位於所有一般應用程式之下）。
    pub fn send_to_bottom(&self) {
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效。
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    /// Peek 模式下將正在拖移的視窗置於同層最前，確保不會滑到其他偷看中的卡片底下。
    pub fn raise_in_peek(&self) {
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效。
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    /// 設定是否鎖定佈局（鎖定時禁止滑鼠拖移，保留所有按鈕點擊互動）。
    pub fn set_locked(&mut self, locked: bool) {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間保證有效。
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).locked = locked;
                if locked {
                    (*self.state_ptr).dragging = false;
                }
            }
        }
    }

    /// 檢查並清除「使用者剛開始拖移」標記（供宿主即時重新掃描桌面圖示與其他小工具禁區）。
    pub fn take_drag_started(&mut self) -> bool {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間保證有效。
        unsafe {
            if self.state_ptr.is_null() {
                false
            } else {
                std::mem::take(&mut (*self.state_ptr).drag_started)
            }
        }
    }

    /// 游標此刻是否在這個視窗的矩形內（含投影外擴邊）。用來複核懸停狀態：
    /// 卡片外的額外點擊區不能只靠 `WM_MOUSELEAVE`（拖移後可能沒有重新登記）。
    #[must_use]
    pub fn cursor_over_window(&self) -> bool {
        let mut pt = POINT::default();
        let mut r = RECT::default();
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效；兩個輸出參數都是本函式的區域變數。
        unsafe {
            GetCursorPos(&raw mut pt).is_ok()
                && GetWindowRect(self.hwnd, &raw mut r).is_ok()
                && pt.x >= r.left
                && pt.x < r.right
                && pt.y >= r.top
                && pt.y < r.bottom
        }
    }

    /// 查詢小工具目前是否正由使用者拖移中。
    #[must_use]
    pub fn is_dragging(&self) -> bool {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間保證有效。
        unsafe { !self.state_ptr.is_null() && (*self.state_ptr).dragging }
    }

    /// 取出使用者放開拖移當下的手勢慣性速度 `(vx, vy)` (px/s)，供彈簧滑移銜接自然慣性。
    pub fn take_drag_release_velocity(&mut self) -> (f32, f32) {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間保證有效。
        unsafe {
            if self.state_ptr.is_null() {
                (0.0, 0.0)
            } else {
                std::mem::take(&mut (*self.state_ptr).release_velocity)
            }
        }
    }

    /// 保留相容性介面（拖移期間允許自由覆蓋滑動，放開滑鼠後自動平滑移至最近空區）。
    pub fn set_exclusion_rects(&mut self, _rects: Vec<RectI32>) {}

    /// 檢查並清除「使用者剛完成拖移放開滑鼠」標記（供宿主進行網格磁吸與原子化存檔）。
    pub fn take_drag_finished(&mut self) -> bool {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間保證有效。
        unsafe {
            if self.state_ptr.is_null() {
                false
            } else {
                std::mem::take(&mut (*self.state_ptr).drag_finished)
            }
        }
    }

    /// 以零重繪方式將卡片移動至指定矩形（卡片座標；非 Peek 模式壓回 `HWND_BOTTOM`，Peek 模式維持 `HWND_TOPMOST`）。
    pub fn move_to(&self, rect: RectI32) {
        let o = self.outset_px();
        let rect = RectI32::new(
            rect.x - o,
            rect.y - o,
            rect.width + 2 * o,
            rect.height + 2 * o,
        );
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效。
        unsafe {
            let z_after = if !self.state_ptr.is_null() && (*self.state_ptr).peeking {
                HWND_TOPMOST
            } else {
                HWND_BOTTOM
            };
            if !self.state_ptr.is_null() {
                (*self.state_ptr).current_win_rect = rect;
            }
            let _ = SetWindowPos(
                self.hwnd,
                Some(z_after),
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                SWP_NOACTIVATE,
            );
        }
    }

    /// 供彈簧平滑滑移使用：僅更新視窗座標 `(x, y)`，零重繪且不修改尺寸或 Z-Order。
    pub fn glide_to_pos(&self, x: i32, y: i32) {
        let o = self.outset_px();
        let (x, y) = (x - o, y - o);
        // SAFETY: `self.hwnd` 與 `self.state_ptr` 於 `Self` 存活期間有效。
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).current_win_rect.x = x;
                (*self.state_ptr).current_win_rect.y = y;
            }
            let _ = SetWindowPos(
                self.hwnd,
                None,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }

    /// 同步視窗最新邏輯 DPI（用於跨不同縮放比螢幕拖移或解析度切換後的自適應同步）。
    pub fn set_dpi(&mut self, dpi: u32) {
        let dpi = dpi.max(48);
        let next_outset = shadow_outset_px(dpi);
        if next_outset != self.outset_px() {
            // 外擴邊隨 DPI 改變：以卡片矩形為基準重新套用視窗範圍，維持卡片位置不動
            let card = self.screen_rect();
            // SAFETY: `self.state_ptr` 在 `self` 存活期間有效。
            unsafe {
                if !self.state_ptr.is_null() {
                    (*self.state_ptr).outset_px = next_outset;
                }
            }
            if card.width > 0 && card.height > 0 {
                self.move_to(card);
            }
        }
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效。
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).current_dpi = dpi;
            }
        }
    }

    /// 更新此小工具視窗供 Windows UI Automation 螢幕閱讀器朗讀的識別碼與摘要文字。
    pub fn set_accessible_info(&mut self, widget_id: &str, summary: &str) {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且由 UI 執行緒獨佔存取。
        unsafe {
            if !self.state_ptr.is_null() {
                uia::set_info(&(*self.state_ptr).a11y, widget_id, summary);
            }
        }
    }

    /// 更新卡片上可點擊按鈕的清單（卡片 DIP 座標，與 `hit_test_action` 相同），供螢幕閱讀器列出與「按下」。
    ///
    /// 只影響 UI Automation；滑鼠命中測試（含圓角外 `HTTRANSPARENT`）完全不變。
    pub fn set_accessible_buttons(&mut self, buttons: Vec<AccessibleButton>) {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效且由 UI 執行緒獨佔存取。
        unsafe {
            if self.state_ptr.is_null() {
                return;
            }
            let state = &mut *self.state_ptr;
            #[allow(clippy::cast_precision_loss)]
            let scale = (state.current_dpi as f32 / 96.0).max(0.5);
            uia::set_geometry(&state.a11y, scale, state.outset_px);
            if uia::set_buttons(&state.a11y, buttons) {
                uia::notify_buttons_changed(state.uia_root.as_ref());
            }
        }
    }

    /// 目前實際生效的延伸樣式（`GWL_EXSTYLE`，供虛擬桌面自我檢查使用）。
    #[must_use]
    // 延伸樣式只佔低 32 位：截斷即保留低 32 位（不因高位元而整個變成 0）
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn ex_style(&self) -> u32 {
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效；唯讀查詢視窗樣式。
        let raw = unsafe { GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) };
        raw as u32
    }

    /// 是否設有 Owner 視窗（`GWLP_HWNDPARENT`；正常情況為桌面宿主）。
    #[must_use]
    pub fn has_owner(&self) -> bool {
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效；唯讀查詢 Owner 控制代碼。
        unsafe { GetWindowLongPtrW(self.hwnd, GWLP_HWNDPARENT) != 0 }
    }

    /// 於 `explorer.exe` 重啟後重新掛載桌面宿主 Owner 並維持底層 Z-Order。
    pub fn reattach_desktop_owner(&self, owner: HWND) {
        // SAFETY: `self.hwnd` 有效，`owner` 來自最新 `locate_desktop_shell()`。
        unsafe {
            let _ = SetWindowLongPtrW(self.hwnd, GWLP_HWNDPARENT, owner.0 as isize);
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

impl Drop for WidgetWindow {
    fn drop(&mut self) {
        // SAFETY: 先清除 `GWLP_USERDATA` 再銷毀視窗，最後釋放 `Box<WindowState>`，防止 `WM_DESTROY` 存取已釋放記憶體。
        unsafe {
            if !self.hwnd.0.is_null() {
                // 先中斷 UI Automation 提供者（之後的查詢回傳「元素已不存在」）
                if !self.state_ptr.is_null() {
                    let state = &mut *self.state_ptr;
                    uia::disconnect(self.hwnd, &state.a11y, state.uia_root.take());
                }
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            if !self.state_ptr.is_null() {
                drop(Box::from_raw(self.state_ptr));
                self.state_ptr = std::ptr::null_mut();
            }
        }
    }
}

/// 依所選毛玻璃方案設定 Windows 11 DWM 圓角與 Backdrop 屬性。
unsafe fn apply_win11_backdrop_attributes(hwnd: HWND, mode: BackdropMode) {
    let (corner, backdrop): (DWM_WINDOW_CORNER_PREFERENCE, u32) = match mode {
        BackdropMode::SelfBlurredWallpaper => (DWMWCP_DONOTROUND, DWMSBT_NONE),
        BackdropMode::DwmAcrylic => (DWMWCP_ROUND, DWMSBT_TRANSIENTWINDOW),
    };
    // SAFETY: 傳遞有效之 stack 變數指標與精確位元組長度給 `DwmSetWindowAttribute`。
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast::<c_void>(),
            u32::try_from(std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>()).unwrap_or(0),
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const backdrop).cast::<c_void>(),
            u32::try_from(std::mem::size_of::<u32>()).unwrap_or(0),
        );
    }
}

/// 依 DPI 換算卡片投影外擴邊（實體像素）。
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn shadow_outset_px(dpi: u32) -> i32 {
    (CARD_SHADOW_OUTSET_DIP * (dpi as f32 / 96.0)).round() as i32
}

/// 點擊容許位移（實體像素）：放開點超出此範圍即視為取消點擊。
const CLICK_SLOP_PX: i32 = 12;

#[allow(clippy::too_many_lines)]
unsafe extern "system" fn widget_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 所有指標均先驗證非空，且與 `WidgetWindow` 生命週期一致。
    unsafe {
        if msg == WM_NCCREATE {
            let cs = lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
            if !cs.is_null() && !(*cs).lpCreateParams.is_null() {
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
            }
        }

        let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;

        match msg {
            // Windows UI Automation：將扁平 UI 樹無障礙標籤回傳給 Narrator / NVDA
            WM_GETOBJECT => {
                if !state_ptr.is_null() {
                    let state = &mut *state_ptr;
                    if let Some(res) = uia::handle_wm_getobject(
                        hwnd,
                        wparam,
                        lparam,
                        &state.a11y,
                        &mut state.uia_root,
                    ) {
                        return res;
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }

            // 螢幕閱讀器「按下」卡片上的按鈕：換成在按鈕中心點擊一下，之後與滑鼠點擊同一條路徑
            WM_APP_WIDGET_INVOKE => {
                if !state_ptr.is_null() {
                    let state = &mut *state_ptr;
                    if let Some(center) = uia::invoke_target(&state.a11y, wparam, lparam) {
                        state.last_click_dip = Some(center);
                    }
                }
                LRESULT(0)
            }

            // 點擊小工具內部按鈕時絕不搶奪目前前景應用程式焦點
            WM_MOUSEACTIVATE => LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or(3)),

            // 圓角外透明區域 100% 透傳（回傳 HTTRANSPARENT），絕不攔截桌面圖標點擊與框選
            WM_NCHITTEST => {
                #[allow(clippy::cast_possible_truncation)]
                let screen_x = (lparam.0 & 0xFFFF) as i16;
                #[allow(clippy::cast_possible_truncation)]
                let screen_y = ((lparam.0 >> 16) & 0xFFFF) as i16;
                let mut pt = POINT {
                    x: i32::from(screen_x),
                    y: i32::from(screen_y),
                };
                if ScreenToClient(hwnd, &raw mut pt).as_bool() {
                    let mut rc = RECT::default();
                    if GetClientRect(hwnd, &raw mut rc).is_ok() {
                        let dpi = if state_ptr.is_null() {
                            96
                        } else {
                            (*state_ptr).current_dpi
                        };
                        #[allow(clippy::cast_precision_loss)]
                        let radius_px = CARD_CORNER_RADIUS_DIP * (dpi as f32 / 96.0);
                        // 命中測試僅認卡片本體（Apple Squircle 連續曲率圓角）；投影外擴邊與圓角外透明區一律透傳。
                        // 以像素中心 `(pt - o) + 0.5` 對齊 Direct2D 光柵化座標，確保四角完全對稱。
                        let o = if state_ptr.is_null() {
                            0
                        } else {
                            (*state_ptr).outset_px
                        };
                        #[allow(clippy::cast_precision_loss)]
                        let inside = point_inside_squircle(
                            (pt.x - o) as f32 + 0.5,
                            (pt.y - o) as f32 + 0.5,
                            (rc.right - rc.left - 2 * o) as f32,
                            (rc.bottom - rc.top - 2 * o) as f32,
                            radius_px,
                        );
                        if !inside {
                            #[allow(clippy::cast_precision_loss)]
                            let extra = !state_ptr.is_null()
                                && (*state_ptr).extra_hit_dip.is_some_and(|(l, t, r, b)| {
                                    let scale = (dpi as f32 / 96.0).max(0.5);
                                    let x = (pt.x - o) as f32 / scale;
                                    let y = (pt.y - o) as f32 / scale;
                                    x >= l && x <= r && y >= t && y <= b
                                });
                            if !extra {
                                return LRESULT(HTTRANSPARENT as isize);
                            }
                        }
                        return LRESULT(isize::try_from(HTCLIENT).unwrap_or(1));
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }

            // 記錄按下位置以區分「按鈕點擊（位移 <= 6px）」與「平滑自由拖移（位移 > 6px）」
            WM_LBUTTONDOWN => {
                if !state_ptr.is_null() {
                    let state = &mut *state_ptr;
                    #[allow(clippy::cast_possible_truncation)]
                    let px_x = (lparam.0 & 0xFFFF) as i16;
                    #[allow(clippy::cast_possible_truncation)]
                    let px_y = ((lparam.0 >> 16) & 0xFFFF) as i16;
                    #[allow(clippy::cast_precision_loss)]
                    let scale = (state.current_dpi as f32 / 96.0).max(0.5);
                    #[allow(clippy::cast_precision_loss)]
                    let o = state.outset_px as f32;
                    state.press_client_dip =
                        ((f32::from(px_x) - o) / scale, (f32::from(px_y) - o) / scale);

                    // 鎖定與否皆於「放開」時才派發點擊（按下僅呈現按壓回饋），鎖定時僅停用拖移
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&raw mut pt);
                    let mut wr = RECT::default();
                    let _ = GetWindowRect(hwnd, &raw mut wr);
                    state.pointer_down = true;
                    state.dragging = false;
                    state.press_screen_x = pt.x;
                    state.press_screen_y = pt.y;
                    state.press_win_x = wr.left;
                    state.press_win_y = wr.top;
                    state.current_win_rect =
                        RectI32::new(wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top);
                    state.last_drag_sample_at = Some(Instant::now());
                    state.drag_vx = 0.0;
                    state.drag_vy = 0.0;
                    state.release_velocity = (0.0, 0.0);
                    state.pressed_client_dip = Some(state.press_client_dip);
                    state.press_changed = true;
                    SetCapture(hwnd);
                }
                LRESULT(0)
            }

            // 自由零阻力跟手拖移：可暫時浮於原有圖示或卡片上方（無隱形牆卡頓），放開滑鼠後自動彈簧滑入最近空區
            WM_MOUSEMOVE => {
                if !state_ptr.is_null() {
                    let state = &mut *state_ptr;
                    if state.pointer_down && !state.locked {
                        let mut pt = POINT::default();
                        if GetCursorPos(&raw mut pt).is_ok() {
                            let dx = pt.x - state.press_screen_x;
                            let dy = pt.y - state.press_screen_y;
                            // 拖移門檻以 DIP 定義（5 DIP），高 DPI 螢幕換算成實體像素
                            let drag_slop =
                                5 * i32::try_from(state.current_dpi).unwrap_or(96).max(96) / 96;
                            let (dx, dy) = if !state.dragging
                                && (dx.abs() > drag_slop || dy.abs() > drag_slop)
                            {
                                state.dragging = true;
                                state.drag_started = true;
                                // 以越過門檻的當下為拖移基準點，避免視窗瞬間補上累積位移而跳動
                                state.press_screen_x = pt.x;
                                state.press_screen_y = pt.y;
                                (0, 0)
                            } else {
                                (dx, dy)
                            };
                            if state.dragging && state.pressed_client_dip.is_some() {
                                // 轉為拖移後取消按鈕按壓回饋
                                state.pressed_client_dip = None;
                                state.press_changed = true;
                            }
                            if state.dragging {
                                let next_x = state.press_win_x + dx;
                                let next_y = state.press_win_y + dy;
                                if next_x != state.current_win_rect.x
                                    || next_y != state.current_win_rect.y
                                {
                                    let now = Instant::now();
                                    if let Some(prev_at) = state.last_drag_sample_at {
                                        let dt = now
                                            .saturating_duration_since(prev_at)
                                            .as_secs_f32()
                                            .clamp(0.002, 0.08);
                                        #[allow(clippy::cast_precision_loss)]
                                        let ivx = ((next_x - state.current_win_rect.x) as f32 / dt)
                                            .clamp(-2400.0, 2400.0);
                                        #[allow(clippy::cast_precision_loss)]
                                        let ivy = ((next_y - state.current_win_rect.y) as f32 / dt)
                                            .clamp(-2400.0, 2400.0);
                                        state.drag_vx = state.drag_vx * 0.55 + ivx * 0.45;
                                        state.drag_vy = state.drag_vy * 0.55 + ivy * 0.45;
                                    }
                                    state.last_drag_sample_at = Some(now);
                                    state.current_win_rect.x = next_x;
                                    state.current_win_rect.y = next_y;
                                    let _ = SetWindowPos(
                                        hwnd,
                                        None,
                                        next_x,
                                        next_y,
                                        0,
                                        0,
                                        SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                                    );
                                }
                            }
                        }
                    } else if !state.pointer_down {
                        // 非拖移期間追蹤按鈕懸停回饋（僅於移動時更新並向系統申請 WM_MOUSELEAVE）
                        if !state.tracking_hover {
                            let mut tme = TRACKMOUSEEVENT {
                                cbSize: u32::try_from(std::mem::size_of::<TRACKMOUSEEVENT>())
                                    .unwrap_or(0),
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            if TrackMouseEvent(&raw mut tme).is_ok() {
                                state.tracking_hover = true;
                            }
                        }
                        #[allow(clippy::cast_possible_truncation)]
                        let px_x = (lparam.0 & 0xFFFF) as i16;
                        #[allow(clippy::cast_possible_truncation)]
                        let px_y = ((lparam.0 >> 16) & 0xFFFF) as i16;
                        #[allow(clippy::cast_precision_loss)]
                        let scale = (state.current_dpi as f32 / 96.0).max(0.5);
                        #[allow(clippy::cast_precision_loss)]
                        let o = state.outset_px as f32;
                        let next_dip =
                            ((f32::from(px_x) - o) / scale, (f32::from(px_y) - o) / scale);
                        state.hover_client_dip = Some(next_dip);
                        state.hover_changed = true;
                    }
                }
                LRESULT(0)
            }

            WM_MOUSELEAVE => {
                if !state_ptr.is_null() {
                    let state = &mut *state_ptr;
                    state.tracking_hover = false;
                    if state.hover_client_dip.take().is_some() {
                        state.hover_changed = true;
                    }
                }
                LRESULT(0)
            }

            WM_MOUSEWHEEL => {
                if !state_ptr.is_null() {
                    let state = &mut *state_ptr;
                    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                    let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
                    state.pending_wheel_delta = state.pending_wheel_delta.saturating_add(delta);
                }
                LRESULT(0)
            }

            WM_LBUTTONUP => {
                if !state_ptr.is_null() {
                    let state = &mut *state_ptr;
                    if state.pointer_down {
                        state.pointer_down = false;
                        if state.pressed_client_dip.take().is_some() {
                            state.press_changed = true;
                        }
                        // `ReleaseCapture` 會同步送出 `WM_CAPTURECHANGED`：先取出並清除拖移旗標，
                        // 否則該訊息會搶先結束拖移，導致慣性初速歸零並把拖移誤判為點擊
                        let was_dragging = state.dragging;
                        state.dragging = false;
                        let _ = ReleaseCapture();
                        if was_dragging {
                            // 若放開前滑鼠已停頓 > 80ms 則歸零初速，否則承接自然手勢慣性
                            let pointer_paused = state
                                .last_drag_sample_at
                                .is_none_or(|t| t.elapsed().as_millis() > 80);
                            state.release_velocity = if pointer_paused {
                                (0.0, 0.0)
                            } else {
                                (state.drag_vx * 0.35, state.drag_vy * 0.35)
                            };
                            state.drag_finished = true;
                        } else {
                            // 未轉為拖移 -> 派發點擊；但放開點須仍在按下點附近
                            // （鎖定模式不會進入拖移，按住後滑開再放開視為取消，與系統按鈕行為一致）
                            let mut up = POINT::default();
                            // 容許距離以 DIP 定義，高 DPI 螢幕上換算成實體像素
                            let click_slop = CLICK_SLOP_PX
                                * i32::try_from(state.current_dpi).unwrap_or(96).max(96)
                                / 96;
                            let near_press = GetCursorPos(&raw mut up).is_ok()
                                && (up.x - state.press_screen_x).abs() <= click_slop
                                && (up.y - state.press_screen_y).abs() <= click_slop;
                            if near_press {
                                state.last_click_dip = Some(state.press_client_dip);
                            }
                        }
                    }
                }
                LRESULT(0)
            }

            // 卡片有鍵盤焦點（右鍵選單關閉後）時的 Ctrl+Z：交給宿主復原上一個堆疊操作（`FP-91`）
            WM_KEYDOWN if crate::undo_key::undo_chord_pressed(wparam) => {
                if !state_ptr.is_null() {
                    (*state_ptr).undo_key = true;
                }
                LRESULT(0)
            }

            // 右鍵：只在卡片本體才會收到（圓角外與外擴邊已透傳給桌面）。按下時不做事，放開時記錄位置，
            // 由宿主在下一輪顯示右鍵選單；拖移中不處理。回傳 0 而不交給 DefWindowProcW，避免產生 WM_CONTEXTMENU。
            WM_RBUTTONDOWN => LRESULT(0),
            WM_RBUTTONUP => {
                if !state_ptr.is_null() {
                    let state = &mut *state_ptr;
                    if !state.pointer_down && !state.dragging {
                        let mut pt = POINT::default();
                        if GetCursorPos(&raw mut pt).is_ok() {
                            state.context_menu_at = Some((pt.x, pt.y));
                        }
                    }
                }
                LRESULT(0)
            }

            WM_CAPTURECHANGED => {
                if !state_ptr.is_null() {
                    let state = &mut *state_ptr;
                    if state.dragging {
                        state.dragging = false;
                        state.drag_finished = true;
                    }
                    state.pointer_down = false;
                    if state.pressed_client_dip.take().is_some() {
                        state.press_changed = true;
                    }
                }
                LRESULT(0)
            }

            // Z-Order 守衛：先檢查 SWP_NOZORDER 避免純位移時重複改寫 Z-Order
            WM_WINDOWPOSCHANGING => {
                if !state_ptr.is_null() && lparam.0 != 0 {
                    let state = &*state_ptr;
                    if state.pin_to_bottom && !state.dragging && !state.peeking {
                        let wp = &mut *(lparam.0 as *mut WINDOWPOS);
                        if (wp.flags.0 & SWP_NOZORDER.0) == 0 {
                            wp.hwndInsertAfter = HWND_BOTTOM;
                        }
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }

            // Per-Monitor DPI v2：依系統建議 RECT 調整視窗並標記待重建 Surface
            WM_DPICHANGED => {
                if !state_ptr.is_null() {
                    let new_dpi = u32::try_from(wparam.0 & 0xFFFF).unwrap_or(96).max(48);
                    (*state_ptr).current_dpi = new_dpi;
                    (*state_ptr).outset_px = shadow_outset_px(new_dpi);
                    if lparam.0 != 0 {
                        let suggested = *(lparam.0 as *const RECT);
                        let w = (suggested.right - suggested.left).max(1);
                        let h = (suggested.bottom - suggested.top).max(1);
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            suggested.left,
                            suggested.top,
                            w,
                            h,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                        #[allow(clippy::cast_precision_loss)]
                        let dpi_scale = (new_dpi as f32 / 96.0).max(0.5);
                        (*state_ptr).pending_resize = Some(PendingResize {
                            width_px: u32::try_from(w).unwrap_or(1),
                            height_px: u32::try_from(h).unwrap_or(1),
                            dpi_scale,
                        });
                    }
                }
                LRESULT(0)
            }

            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// 拖移開始／結束時的確定性 Z-Order 調整動作（純資料指令，便於單元測試驗證疊放不變式）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragZOrderOp {
    /// 將指定索引的小工具視窗壓至桌面底層（`HWND_BOTTOM`）
    SendWidgetToBottom(usize),
    /// Peek 模式下將指定索引的小工具視窗置於同層最前（`HWND_TOPMOST`）
    RaiseWidgetInPeek(usize),
    /// 將落點預覽框固定插在被拖移卡片的正下方（`SetWindowPos(preview, dragged_hwnd, ...)`）
    PlacePreviewAfterDragged(usize),
    /// 將落點預覽框壓回桌面底層（`HWND_BOTTOM`）
    SendPreviewToBottom,
}

/// 規劃「開始拖移第 `dragged_idx` 張卡片」時的確定性 Z-Order 序列：
///
/// - **一般模式（`!peeking`）**：先將被拖移卡片壓至底層（保證低於所有一般應用程式），
///   再將落點預覽框緊插於被拖移卡片正下方，最後將其餘 DeskKit 卡片逐一壓至更底層。
///   最終由上而下疊放順序必為：`一般應用程式 > 被拖移卡片 > 落點預覽框 > 其他 DeskKit 卡片`。
/// - **Peek 模式（`peeking`）**：將被拖移卡片提至 `HWND_TOPMOST` 同層最前，再將預覽框緊插其正下方。
#[must_use]
pub fn plan_drag_start_z_order(
    widget_count: usize,
    dragged_idx: usize,
    peeking: bool,
) -> Vec<DragZOrderOp> {
    if dragged_idx >= widget_count {
        return Vec::new();
    }
    let mut ops = Vec::with_capacity(widget_count + 1);
    if peeking {
        ops.push(DragZOrderOp::RaiseWidgetInPeek(dragged_idx));
        ops.push(DragZOrderOp::PlacePreviewAfterDragged(dragged_idx));
    } else {
        ops.push(DragZOrderOp::SendWidgetToBottom(dragged_idx));
        ops.push(DragZOrderOp::PlacePreviewAfterDragged(dragged_idx));
        for idx in 0..widget_count {
            if idx != dragged_idx {
                ops.push(DragZOrderOp::SendWidgetToBottom(idx));
            }
        }
    }
    ops
}

/// 規劃「結束拖移並落定」時的 Z-Order 還原序列（一般模式將卡片與預覽框一併壓回底層）。
#[must_use]
pub fn plan_drag_end_z_order(dragged_idx: usize, peeking: bool) -> Vec<DragZOrderOp> {
    if peeking {
        vec![DragZOrderOp::SendPreviewToBottom]
    } else {
        vec![
            DragZOrderOp::SendWidgetToBottom(dragged_idx),
            DragZOrderOp::SendPreviewToBottom,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_rect_hit_test_passes_through_transparent_corners() {
        // 160x160、24 DIP（CARD_CORNER_RADIUS_DIP）圓弧圓角：四角頂點必在圓角外 -> HTTRANSPARENT
        let r = CARD_CORNER_RADIUS_DIP;
        assert!(!point_inside_rounded_rect(1.0, 1.0, 160.0, 160.0, r));
        assert!(!point_inside_rounded_rect(158.0, 1.0, 160.0, 160.0, r));
        assert!(!point_inside_rounded_rect(1.0, 158.0, 160.0, 160.0, r));
        assert!(!point_inside_rounded_rect(158.0, 158.0, 160.0, 160.0, r));

        // 中心與邊緣直線段內皆命中
        assert!(point_inside_rounded_rect(80.0, 80.0, 160.0, 160.0, r));
        assert!(point_inside_rounded_rect(80.0, 2.0, 160.0, 160.0, r));
        assert!(point_inside_rounded_rect(10.0, 10.0, 160.0, 160.0, r));
    }

    #[test]
    fn squircle_hit_test_passes_through_transparent_corners_and_matches_card_interior() {
        let (w, h, r) = (160.0_f32, 160.0_f32, CARD_CORNER_RADIUS_DIP);

        // 中心點與四邊內側直線段必命中
        assert!(point_inside_squircle(80.0, 80.0, w, h, r));
        assert!(point_inside_squircle(80.0, 0.5, w, h, r));
        assert!(point_inside_squircle(80.0, 159.5, w, h, r));
        assert!(point_inside_squircle(0.5, 80.0, w, h, r));
        assert!(point_inside_squircle(159.5, 80.0, w, h, r));

        // 四個角落最外緣透明像素（含 (0,0)、(0.5,0.5)、(1,1)、(4,4)、(6.5,6.5) 及四面對稱點）
        // 100% 回傳 false -> WM_NCHITTEST 回傳 HTTRANSPARENT
        for &(cx, cy) in &[(0.0, 0.0), (0.5, 0.5), (1.0, 1.0), (4.0, 4.0), (6.5, 6.5)] {
            assert!(
                !point_inside_squircle(cx, cy, w, h, r),
                "top-left ({cx}, {cy}) should pass through"
            );
            assert!(
                !point_inside_squircle(w - cx - 0.001, cy, w, h, r),
                "top-right mirror of ({cx}, {cy}) should pass through"
            );
            assert!(
                !point_inside_squircle(cx, h - cy - 0.001, w, h, r),
                "bottom-left mirror of ({cx}, {cy}) should pass through"
            );
            assert!(
                !point_inside_squircle(w - cx - 0.001, h - cy - 0.001, w, h, r),
                "bottom-right mirror of ({cx}, {cy}) should pass through"
            );
        }

        // Squircle 轉角內部（對角線交點為 SQUIRCLE_DIAGONAL * 24 ≈ 6.996 DIP）
        for &(cx, cy) in &[(7.5, 7.5), (10.0, 10.0), (24.0, 24.0), (4.0, 16.0)] {
            assert!(
                point_inside_squircle(cx, cy, w, h, r),
                "top-left ({cx}, {cy}) should hit"
            );
            assert!(
                point_inside_squircle(w - cx, cy, w, h, r),
                "top-right ({cx}, {cy}) should hit"
            );
            assert!(
                point_inside_squircle(cx, h - cy, w, h, r),
                "bottom-left ({cx}, {cy}) should hit"
            );
            assert!(
                point_inside_squircle(w - cx, h - cy, w, h, r),
                "bottom-right ({cx}, {cy}) should hit"
            );
        }

        // 超出矩形邊界一律透傳
        assert!(!point_inside_squircle(-0.5, 80.0, w, h, r));
        assert!(!point_inside_squircle(80.0, -0.5, w, h, r));
        assert!(!point_inside_squircle(w, 80.0, w, h, r));
        assert!(!point_inside_squircle(80.0, h, w, h, r));
    }

    #[test]
    fn squircle_hit_test_rejects_transparent_crescent_that_circular_arc_misclassified() {
        let (w, h, r) = (160.0_f32, 160.0_f32, CARD_CORNER_RADIUS_DIP);
        // Apple Squircle 於 1.528665*r（≈36.69 DIP）即提早向內彎曲，
        // 下列像素在純圓弧內側但位於 painter.rs Squircle 外側透明區：必須透傳
        for &(x, y) in &[(0.25, 22.0), (1.5, 16.0), (0.05, 28.0)] {
            assert!(
                point_inside_rounded_rect(x, y, w, h, r),
                "sanity: ({x}, {y}) lies inside pure circular arc"
            );
            assert!(
                !point_inside_squircle(x, y, w, h, r),
                "({x}, {y}) lies outside Apple Squircle and must return HTTRANSPARENT"
            );
            // 交換 x/y（對稱軸另一側）同樣須透傳
            assert!(
                !point_inside_squircle(y, x, w, h, r),
                "({y}, {x}) symmetric crescent must return HTTRANSPARENT"
            );
        }
    }

    #[test]
    fn squircle_hit_test_matches_painter_bezier_boundary_across_all_three_segments() {
        let (w, h, r) = (320.0_f32, 160.0_f32, CARD_CORNER_RADIUS_DIP * 1.5);
        // 直接依 painter.rs 三段貝茲公式取樣邊界點，驗證內偏/外偏 0.05 px 精準翻轉
        let segs = [
            ([0.0, 0.0, 0.0, SQUIRCLE_SEG0_END_X], SQUIRCLE_SEG0_Y),
            (SQUIRCLE_SEG1_X, SQUIRCLE_SEG1_Y),
            (
                [0.631_494, 0.868_407, 1.088_493, SQUIRCLE_EXTENT],
                [SQUIRCLE_SEG0_END_X, 0.0, 0.0, 0.0],
            ),
        ];
        let eps = 0.05_f32;
        for (px, py) in segs {
            for step in 1..10_u8 {
                let t = f32::from(step) / 10.0;
                let bx = eval_cubic(px, t) * r;
                let by = eval_cubic(py, t) * r;
                // 向卡片內部偏移必命中、向角落外側偏移必透傳
                assert!(
                    point_inside_squircle(bx + eps, by + eps, w, h, r),
                    "inward sample ({bx}, {by}) t={t} must hit"
                );
                assert!(
                    !point_inside_squircle((bx - eps).max(0.0), (by - eps).max(0.0), w, h, r),
                    "outward sample ({bx}, {by}) t={t} must pass through"
                );
                // 驗證右下角對稱鏡射
                assert!(
                    point_inside_squircle(w - (bx + eps), h - (by + eps), w, h, r),
                    "bottom-right inward ({bx}, {by}) t={t} must hit"
                );
                assert!(
                    !point_inside_squircle(
                        w - (bx - eps).max(0.001),
                        h - (by - eps).max(0.001),
                        w,
                        h,
                        r
                    ),
                    "bottom-right outward ({bx}, {by}) t={t} must pass through"
                );
            }
        }
    }

    #[test]
    fn squircle_hit_test_handles_degenerate_and_clamped_radii() {
        // 半徑 0：退化為完整矩形
        assert!(point_inside_squircle(0.0, 0.0, 100.0, 100.0, 0.0));
        assert!(!point_inside_squircle(100.0, 50.0, 100.0, 100.0, 0.0));
        // 零尺寸：永不命中
        assert!(!point_inside_squircle(0.0, 0.0, 0.0, 100.0, 24.0));
        assert!(!point_inside_squircle(0.0, 0.0, 100.0, 0.0, 24.0));
        // 超大半徑應自動夾限於 min(w, h) * 0.5 / SQUIRCLE_EXTENT（與 painter.rs 一致）
        assert!(point_inside_squircle(50.0, 50.0, 100.0, 100.0, 200.0));
        assert!(!point_inside_squircle(1.0, 1.0, 100.0, 100.0, 200.0));
    }

    #[test]
    fn drag_start_z_order_places_dragged_above_preview_and_siblings_below_normal_apps() {
        // 模擬視窗堆疊（index 0 = 最上層，尾端 = 最底層）：
        // 初始：一般 App 在最上層，後面是 3 張卡片與落點預覽框（故意把預覽框放最上面測試重排）
        let mut stack = vec!["app", "preview", "w2", "w1", "w0"];
        let apply = |stack: &mut Vec<&str>, op: DragZOrderOp| match op {
            DragZOrderOp::SendWidgetToBottom(i) => {
                let name = ["w0", "w1", "w2"][i];
                stack.retain(|&s| s != name);
                stack.push(name);
            }
            DragZOrderOp::RaiseWidgetInPeek(i) => {
                let name = ["w0", "w1", "w2"][i];
                stack.retain(|&s| s != name);
                stack.insert(0, name);
            }
            DragZOrderOp::PlacePreviewAfterDragged(i) => {
                let name = ["w0", "w1", "w2"][i];
                stack.retain(|&s| s != "preview");
                if let Some(pos) = stack.iter().position(|&s| s == name) {
                    stack.insert(pos + 1, "preview");
                }
            }
            DragZOrderOp::SendPreviewToBottom => {
                stack.retain(|&s| s != "preview");
                stack.push("preview");
            }
        };

        for op in plan_drag_start_z_order(3, 0, false) {
            apply(&mut stack, op);
        }
        // 一般 App 必仍在最上層，接著依序為被拖移卡片 w0 → 預覽框 → 其他卡片
        assert_eq!(stack[0], "app");
        assert_eq!(stack[1], "w0");
        assert_eq!(stack[2], "preview");
        assert_eq!(&stack[3..], &["w1", "w2"]);

        for op in plan_drag_end_z_order(0, false) {
            apply(&mut stack, op);
        }
        assert_eq!(stack[0], "app");
        assert_eq!(stack.last(), Some(&"preview"));

        // Peek 模式：被拖移卡片提至最上層，預覽框緊接其正下方
        assert_eq!(
            plan_drag_start_z_order(3, 1, true),
            vec![
                DragZOrderOp::RaiseWidgetInPeek(1),
                DragZOrderOp::PlacePreviewAfterDragged(1),
            ]
        );
        assert_eq!(plan_drag_start_z_order(2, 5, false), Vec::new());
    }
}
