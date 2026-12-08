//! 獨立桌面小工具視窗（`WS_POPUP` + `WS_EX_TOOLWINDOW` + `WS_EX_NOACTIVATE` + Z-Order 鎖底 + DWM Acrylic）。

#![allow(unsafe_code)]

use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_HWNDPARENT, GWLP_USERDATA,
    GetWindowLongPtrW, HWND_BOTTOM, MA_NOACTIVATE, RegisterClassExW, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos, WINDOWPOS, WM_DPICHANGED, WM_MOUSEACTIVATE,
    WM_NCCREATE, WM_WINDOWPOSCHANGING, WNDCLASSEXW, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::DesktopError;
use crate::grid::RectI32;

/// Windows 11 DWM Transient (Acrylic) Backdrop 常數值（對應 `DWMSBT_TRANSIENTWINDOW = 3`）。
const DWMSBT_TRANSIENTWINDOW: u32 = 3;
const WIDGET_WINDOW_CLASS: PCWSTR = w!("DeskKitWidgetWindowClass");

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
}

/// 視窗執行期狀態（存於 `GWLP_USERDATA` 供 `WndProc` 安全存取）。
struct WindowState {
    pin_to_bottom: bool,
    dragging: bool,
    current_dpi: u32,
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
    /// Win32 視窗類別註冊或視窗建立失敗時回傳 [`DesktopError::Win32`]。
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
            // 若類別已註冊，RegisterClassExW 回傳 0 屬正常情況，不視為錯誤
            let _ = RegisterClassExW(&raw const wc);

            let mut ex_style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            if config.use_direct_composition {
                ex_style |= WS_EX_NOREDIRECTIONBITMAP;
            }

            let state = Box::new(WindowState {
                pin_to_bottom: config.pin_to_bottom,
                dragging: false,
                current_dpi: 96,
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
                    return Err(DesktopError::DesktopHostNotFound);
                }
                Err(err) => {
                    drop(Box::from_raw(state_ptr));
                    return Err(DesktopError::Win32(err));
                }
            };

            if let Some(owner) = config.desktop_owner {
                // 設定桌面宿主為 Owner（非 SetParent），保留獨立輸入與透明合成同時提升 Win+D 穩定度
                let _ = SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as isize);
            }

            apply_win11_glass_attributes(hwnd);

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

    /// 切換是否處於拖移狀態（拖移時暫時放寬 `HWND_BOTTOM` 鎖定以利流暢移動）。
    pub fn set_dragging(&mut self, dragging: bool) {
        // SAFETY: `self.state_ptr` 在 `self` 存活期間保證有效且獨佔可變存取。
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).dragging = dragging;
            }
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

/// 套用 Windows 11 圓角與 Acrylic 毛玻璃屬性（於 Windows 10 會安全忽略不報錯）。
unsafe fn apply_win11_glass_attributes(hwnd: HWND) {
    let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
    // SAFETY: 傳遞有效之 stack 變數指標與精確位元組長度給 `DwmSetWindowAttribute`。
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast::<c_void>(),
            u32::try_from(std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>()).unwrap_or(0),
        );

        let backdrop = DWMSBT_TRANSIENTWINDOW;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const backdrop).cast::<c_void>(),
            u32::try_from(std::mem::size_of::<u32>()).unwrap_or(0),
        );
    }
}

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
            // 點擊小工具內部按鈕時絕不搶奪目前應用程式焦點
            WM_MOUSEACTIVATE => LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or(3)),

            // Z-Order 守衛：非拖移狀態下強制壓在所有一般應用程式之下
            WM_WINDOWPOSCHANGING => {
                if !state_ptr.is_null() {
                    let state = &*state_ptr;
                    if state.pin_to_bottom && !state.dragging && lparam.0 != 0 {
                        let wp = &mut *(lparam.0 as *mut WINDOWPOS);
                        wp.hwndInsertAfter = HWND_BOTTOM;
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }

            // Per-Monitor DPI v2 變更時記錄最新 DPI
            WM_DPICHANGED => {
                if !state_ptr.is_null() {
                    let new_dpi = u32::try_from(wparam.0 & 0xFFFF).unwrap_or(96);
                    (*state_ptr).current_dpi = new_dpi;
                }
                LRESULT(0)
            }

            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}
