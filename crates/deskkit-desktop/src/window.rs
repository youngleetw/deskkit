//! 獨立桌面小工具視窗（`WS_POPUP` + `WS_EX_TOOLWINDOW` + `WS_EX_NOACTIVATE` + 圓角外 `HTTRANSPARENT` 透傳 + Z-Order 鎖底 + Per-Monitor DPI v2）。

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::time::Instant;

use deskkit_common::CARD_CORNER_RADIUS_DIP;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_DONOTROUND, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_HWNDPARENT, GWLP_USERDATA, GetClientRect,
    GetCursorPos, GetWindowLongPtrW, GetWindowRect, HTCLIENT, HTTRANSPARENT, HWND_BOTTOM,
    MA_NOACTIVATE, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, ShowWindow, WINDOWPOS,
    WM_CAPTURECHANGED, WM_DPICHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_NCCREATE, WM_NCHITTEST, WM_WINDOWPOSCHANGING, WNDCLASSEXW, WS_CLIPSIBLINGS,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::DesktopError;
use crate::grid::RectI32;

/// Windows 11 DWM Transient (Acrylic) Backdrop 常數值（`DWMSBT_TRANSIENTWINDOW = 3`）。
const DWMSBT_TRANSIENTWINDOW: u32 = 3;
/// Windows 11 關閉系統 Backdrop 常數值（`DWMSBT_NONE = 1`），用於自模糊桌布主方案避免 8px DWM 圓角衝突。
const DWMSBT_NONE: u32 = 1;
const WIDGET_WINDOW_CLASS: PCWSTR = w!("DeskKitWidgetWindowClass");

/// 毛玻璃底層模式（支援 Phase 0 `P0-02` 自模糊桌布 vs DWM Backdrop 實機對照）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackdropMode {
    /// 主方案：關閉 DWM 8px 系統圓角與系統 Acrylic，由 Direct2D 自繪 20 DIP 圓角 + 預先模糊桌布快取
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
    locked: bool,
    pointer_down: bool,
    dragging: bool,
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
    pending_resize: Option<PendingResize>,
    last_click_dip: Option<(f32, f32)>,
}

/// 判斷客戶區座標 `(x, y)` 是否落於圓角矩形內部（純幾何函式，與 `WM_NCHITTEST` 及單元測試共用）。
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

            let mut ex_style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            if config.use_direct_composition {
                ex_style |= WS_EX_NOREDIRECTIONBITMAP;
            }

            let state = Box::new(WindowState {
                pin_to_bottom: config.pin_to_bottom,
                locked: false,
                pointer_down: false,
                dragging: false,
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
                pending_resize: None,
                last_click_dip: None,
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

            let actual_dpi = GetDpiForWindow(hwnd);
            if actual_dpi > 0 {
                (*state_ptr).current_dpi = actual_dpi;
            }

            if let Some(owner) = config.desktop_owner {
                // 設定桌面宿主為 Owner（非 SetParent），保留獨立輸入與透明合成同時維持 Win+D 免疫
                let _ = SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as isize);
            }

            apply_win11_backdrop_attributes(hwnd, config.backdrop_mode);

            if config.pin_to_bottom {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_BOTTOM),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }

            Ok(Self { hwnd, state_ptr })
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

    /// 取得目前視窗螢幕座標矩形（實體像素）。
    #[must_use]
    pub fn screen_rect(&self) -> RectI32 {
        let mut r = RECT::default();
        // SAFETY: `self.hwnd` 有效且傳入有效 `RECT` 指標。
        if unsafe { GetWindowRect(self.hwnd, &raw mut r).is_ok() } {
            RectI32::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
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

    /// 切換是否處於拖移狀態（拖移時暫時放寬 `HWND_BOTTOM` 鎖定以利流暢移動）。
    pub fn set_dragging(&mut self, dragging: bool) {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間保證有效且獨佔可變存取。
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).dragging = dragging;
            }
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
                    (*self.state_ptr).pointer_down = false;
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

    /// 以零重繪方式將小工具視窗移動至指定位置（並依需要重新壓回 `HWND_BOTTOM`）。
    pub fn move_to(&self, rect: RectI32) {
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效。
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).current_win_rect = rect;
            }
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_BOTTOM),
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
        // SAFETY: `self.state_ptr` 在 `self` 存活期間有效。
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).current_dpi = dpi.max(48);
            }
        }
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
                        #[allow(clippy::cast_precision_loss)]
                        let inside = point_inside_rounded_rect(
                            pt.x as f32,
                            pt.y as f32,
                            (rc.right - rc.left) as f32,
                            (rc.bottom - rc.top) as f32,
                            radius_px,
                        );
                        if !inside {
                            return LRESULT(HTTRANSPARENT as isize);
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
                    state.press_client_dip = (f32::from(px_x) / scale, f32::from(px_y) / scale);

                    if state.locked {
                        state.last_click_dip = Some(state.press_client_dip);
                    } else {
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
                        SetCapture(hwnd);
                    }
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
                            if !state.dragging && (dx.abs() > 5 || dy.abs() > 5) {
                                state.dragging = true;
                                state.drag_started = true;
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
                    }
                }
                LRESULT(0)
            }

            WM_LBUTTONUP => {
                if !state_ptr.is_null() {
                    let state = &mut *state_ptr;
                    if state.pointer_down {
                        state.pointer_down = false;
                        let _ = ReleaseCapture();
                        if state.dragging {
                            state.dragging = false;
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
                            // 未超過拖移閾值 -> 派發為精準點擊事件
                            state.last_click_dip = Some(state.press_client_dip);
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
                }
                LRESULT(0)
            }

            // Z-Order 守衛：先檢查 SWP_NOZORDER 避免純位移時重複改寫 Z-Order
            WM_WINDOWPOSCHANGING => {
                if !state_ptr.is_null() && lparam.0 != 0 {
                    let state = &*state_ptr;
                    if state.pin_to_bottom && !state.dragging {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_rect_hit_test_passes_through_transparent_corners() {
        // 160x160 卡片、20 DIP 圓角：四角頂點 (1,1) 與 (158,158) 必在圓角外 -> HTTRANSPARENT
        assert!(!point_inside_rounded_rect(1.0, 1.0, 160.0, 160.0, 20.0));
        assert!(!point_inside_rounded_rect(158.0, 1.0, 160.0, 160.0, 20.0));
        assert!(!point_inside_rounded_rect(1.0, 158.0, 160.0, 160.0, 20.0));
        assert!(!point_inside_rounded_rect(158.0, 158.0, 160.0, 160.0, 20.0));

        // 中心與邊緣直線段內皆命中
        assert!(point_inside_rounded_rect(80.0, 80.0, 160.0, 160.0, 20.0));
        assert!(point_inside_rounded_rect(80.0, 2.0, 160.0, 160.0, 20.0));
        assert!(point_inside_rounded_rect(10.0, 10.0, 160.0, 160.0, 20.0));
    }
}
