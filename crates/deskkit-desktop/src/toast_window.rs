//! 桌面輕量提示視窗（`FP-69`；`FP-68` 也用它）：卡片旁的小型圓角提示，內容由 `deskkit-render` 以
//! Direct2D 畫到 `IDCompositionSurface`（與小工具卡片同一條管線，不用 `WebView2`）。
//!
//! - **不影響桌面圖示**：只是一個小視窗（不是全螢幕覆蓋層）；`WM_NCHITTEST` 只在圓角本體內回傳
//!   `HTCLIENT`，投影外擴邊與圓角外一律 `HTTRANSPARENT`，點擊與框選照常交給桌面。
//! - `WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`：不出現在工作列、點擊時不搶焦點。
//! - 擁有者為桌面宿主（與小工具相同）：「顯示桌面」不會把它收起來。
//! - 視窗只回報懸停、按下、拖曳與放開的位置；點到哪個按鈕、拖曳是否關閉由宿主以共用的版面與純函式
//!   判斷（`FP-105`）。拖曳時由宿主移動視窗（[`ToastWindow::move_to`]），不重畫內容。
//! - 無障礙（`FP-91`）：與卡片共用 `uia` 的提供者——根節點是即時區域（名稱為提示文字），「復原」是可
//!   Invoke 的按鈕；顯示時以 [`ToastWindow::announce`] 朗讀。提示是 `WS_EX_NOACTIVATE`，平常不會取得
//!   鍵盤焦點：Ctrl+Z 由卡片（右鍵選單關閉後是前景）轉給宿主；這裡的 `WM_KEYDOWN` 只是保險。

#![allow(unsafe_code)]

use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::IRawElementProviderSimple;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GW_HWNDPREV, GWL_EXSTYLE, GWLP_HWNDPARENT,
    GWLP_USERDATA, GetCursorPos, GetWindow, GetWindowLongPtrW, GetWindowRect, HTCLIENT,
    HTTRANSPARENT, HWND_BOTTOM, HWND_TOP, HWND_TOPMOST, MA_NOACTIVATE, RegisterClassExW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WINDOW_EX_STYLE, WINDOWPOS, WM_CAPTURECHANGED,
    WM_GETOBJECT, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_NCCREATE, WM_NCHITTEST, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_WINDOWPOSCHANGING, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::DesktopError;
use crate::grid::RectI32;
use crate::uia::{self, AccessibleButton, WM_APP_WIDGET_INVOKE, WidgetA11yRef};
use crate::window::point_inside_rounded_rect;

/// UI Automation 中提示的識別碼。
const TOAST_AUTOMATION_ID: &str = "deskkit.toast";
/// 「復原」按鈕的動作識別碼（UI Automation `AutomationId` 為 `deskkit.toast:undo`）。
const TOAST_ACTION_ID: &str = "undo";

pub(crate) const TOAST_WINDOW_CLASS: PCWSTR = w!("DeskKitToastWindowClass");
/// 桌面輕量提示視窗的類別名稱（前景判斷用，見 `occlusion::classify_foreground`）。
pub const TOAST_WINDOW_CLASS_NAME: &str = "DeskKitToastWindowClass";
/// Win32 `WM_MOUSELEAVE` (`0x02A3`)。
const WM_MOUSELEAVE: u32 = 0x02A3;

/// 提示本體的形狀（視窗客戶區座標，實體像素）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToastShape {
    /// 本體在客戶區中的矩形（四周是投影外擴邊）
    pub body: RectI32,
    /// 圓角半徑（實體像素）
    pub radius_px: f32,
}

/// 提示的 Z 順序（[`toast_z_policy`] 的結果）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToastZ {
    /// 插在這個視窗之後（＝緊貼在卡片之上）
    After(HWND),
    /// `HWND_TOP`：一般視窗中最上面＝緊貼在卡片之上（卡片本身已是一般視窗中最上面的，上面只有
    /// 置頂視窗或沒有視窗；`HWND_TOP` 不會越過置頂視窗）
    TopOfNormal,
    /// `HWND_BOTTOM`：卡片層（桌面上沒有可依附的卡片；卡片平時都壓在最底層）
    Bottom,
}

/// 提示的 Z 順序政策（純函式）。小工具卡片平時壓在最底層（`HWND_BOTTOM`，見 `window.rs` 的
/// `pin_to_bottom`），提示要與卡片同層：
/// - 有卡片（`card`）時緊貼在它之上：`above_card` 為卡片上面那個視窗（已略過提示本身）與它是否置頂；
///   上面是置頂視窗或沒有視窗時，卡片本身已是一般視窗中最上面的，用 `HWND_TOP`（＝緊貼在卡片之上；
///   `HWND_NOTOPMOST` 對已非置頂的視窗不移動）。只有這個情況用 `HWND_TOP`，**絕不用 `HWND_TOPMOST`**；
///   其他情況插在卡片上面那個視窗之後，提示不會越過其他程式；
/// - 沒有卡片時放在最底層（卡片層）。
///
/// Peek 模式（卡片暫時置頂）時宿主不顯示提示，切換時收起，因此這裡不處理置頂。
#[must_use]
pub(crate) fn toast_z_policy(card: Option<HWND>, above_card: Option<(HWND, bool)>) -> ToastZ {
    match (card, above_card) {
        (None, _) => ToastZ::Bottom,
        (Some(_), Some((prev, false))) if !prev.0.is_null() => ToastZ::After(prev),
        (Some(_), _) => ToastZ::TopOfNormal,
    }
}

/// 依 [`toast_z_policy`] 求出 `SetWindowPos` 的 `hWndInsertAfter`。
///
/// # Safety
/// `toast` 必須是有效視窗。
unsafe fn insert_after(toast: HWND, card: Option<HWND>) -> HWND {
    let above = card.and_then(|c| {
        // SAFETY: `GetWindow` 只讀取視窗清單；`c` 失效時回傳錯誤。
        let mut prev = unsafe { GetWindow(c, GW_HWNDPREV) }.ok();
        if prev == Some(toast) {
            // 提示已緊貼在卡片之上：看提示上面那個視窗（插在它之後＝不動）
            // SAFETY: 同上。
            prev = unsafe { GetWindow(toast, GW_HWNDPREV) }.ok();
        }
        // SAFETY: `is_topmost` 只讀取延伸樣式。
        prev.filter(|p| !p.0.is_null())
            .map(|p| (p, unsafe { is_topmost(p) }))
    });
    match toast_z_policy(card, above) {
        ToastZ::After(prev) => prev,
        ToastZ::TopOfNormal => HWND_TOP,
        ToastZ::Bottom => HWND_BOTTOM,
    }
}

/// Z 順序守衛（純函式）：不是我們自己（`place`／`restack`）發起、要把提示提到 `HWND_TOP` 或
/// `HWND_TOPMOST` 的 Z 順序變更一律擋下（只取消 Z 順序部分，位置與大小照常）。比照卡片的
/// `pin_to_bottom` 守衛（`window.rs`）。`raises` 為 `hwndInsertAfter` 是否為 `HWND_TOP`／`HWND_TOPMOST`。
#[must_use]
pub(crate) fn toast_rejects_z_change(allow_z: bool, changes_z: bool, raises: bool) -> bool {
    !allow_z && changes_z && raises
}

/// 視窗是否置頂（`WS_EX_TOPMOST`）。
///
/// # Safety
/// `hwnd` 可為任何值；失效時 `GetWindowLongPtrW` 回傳 0。
unsafe fn is_topmost(hwnd: HWND) -> bool {
    // SAFETY: 唯讀查詢延伸樣式。
    let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
    let ex = ex as u32;
    ex & WS_EX_TOPMOST.0 != 0
}

/// 客戶區座標 `(x, y)` 是否落在提示本體的圓角矩形內（`WM_NCHITTEST` 與單元測試共用）。
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub(crate) fn toast_body_contains(shape: ToastShape, x: i32, y: i32) -> bool {
    point_inside_rounded_rect(
        (x - shape.body.x) as f32 + 0.5,
        (y - shape.body.y) as f32 + 0.5,
        shape.body.width as f32,
        shape.body.height as f32,
        shape.radius_px,
    )
}

/// 視窗執行期狀態（存於 `GWLP_USERDATA`）。
#[allow(clippy::struct_excessive_bools)]
struct ToastState {
    shape: ToastShape,
    tracking: bool,
    /// 游標位置（本體座標，實體像素）
    hover: Option<(i32, i32)>,
    pressed: bool,
    /// 按下時游標的螢幕座標（拖曳量 = 目前游標 − 這裡）
    press_screen: Option<(i32, i32)>,
    /// 放開的結果，等待宿主取走
    release: Option<ToastPointerRelease>,
    /// 螢幕閱讀器「按下」了「復原」，等待宿主取走
    invoked: bool,
    /// 提示有鍵盤焦點時按了 Ctrl+Z，等待宿主取走
    undo_key: bool,
    /// 正在由 `place`／`restack` 調整 Z 順序（守衛放行）
    allow_z: bool,
    /// UI Automation 共用快照（提示文字與「復原」按鈕）
    a11y: WidgetA11yRef,
    /// 已交給 UI Automation 的根提供者（視窗銷毀前中斷）
    uia_root: Option<IRawElementProviderSimple>,
}

/// 在提示本體上按下後放開（`FP-105`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToastPointerRelease {
    /// 放開的位置（本體座標，實體像素）
    pub at: (i32, i32),
    /// 放開的位置是否仍在本體內（按住後滑出本體再放開不算點擊，與系統按鈕相同）
    pub inside: bool,
    /// 按下到放開游標移動的距離（實體像素）
    pub travel: (i32, i32),
}

/// 提示視窗的延伸樣式：與卡片同為工具視窗（不進工作列、Alt+Tab，顯示在每一個虛擬桌面）。
pub(crate) const TOAST_EX_STYLE: WINDOW_EX_STYLE =
    WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_NOREDIRECTIONBITMAP.0);

/// 桌面輕量提示視窗（RAII：離開作用域時銷毀視窗）。
pub struct ToastWindow {
    hwnd: HWND,
    state_ptr: *mut ToastState,
}

impl ToastWindow {
    /// 建立隱藏狀態的提示視窗。`owner` 為桌面宿主視窗（與小工具相同）。
    ///
    /// # Errors
    /// 視窗建立失敗時回傳 [`DesktopError`]。
    pub fn create(owner: Option<HWND>) -> Result<Self, DesktopError> {
        // SAFETY: Win32 結構皆已初始化；`state_ptr` 的生命週期由 `Drop` 管理（先清除
        // `GWLP_USERDATA` 再釋放），視窗程序只在指標非空時存取。
        unsafe {
            let hinstance = GetModuleHandleW(PCWSTR::null())?;
            let wc = WNDCLASSEXW {
                cbSize: u32::try_from(std::mem::size_of::<WNDCLASSEXW>()).unwrap_or(0),
                lpfnWndProc: Some(toast_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: TOAST_WINDOW_CLASS,
                ..Default::default()
            };
            let _ = RegisterClassExW(&raw const wc);
            let state_ptr = Box::into_raw(Box::new(ToastState {
                shape: ToastShape {
                    body: RectI32::new(0, 0, 1, 1),
                    radius_px: 0.0,
                },
                tracking: false,
                hover: None,
                pressed: false,
                press_screen: None,
                release: None,
                invoked: false,
                undo_key: false,
                allow_z: false,
                a11y: uia::new_shared(HWND(std::ptr::null_mut())),
                uia_root: None,
            }));
            let hwnd = CreateWindowExW(
                TOAST_EX_STYLE,
                TOAST_WINDOW_CLASS,
                w!("DeskKit Toast"),
                WS_POPUP,
                0,
                0,
                1,
                1,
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
            if let Some(owner) = owner {
                let _ = SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as isize);
            }
            (*state_ptr).a11y = uia::new_shared(hwnd);
            uia::set_live(&(*state_ptr).a11y, true);
            Ok(Self { hwnd, state_ptr })
        }
    }

    /// 改掛到新的桌面宿主 Owner（`explorer.exe` 重啟後）；不改變 Z 順序（由 [`Self::restack`] 負責）。
    pub fn set_owner(&self, owner: HWND) {
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效，`owner` 來自最新 `locate_desktop_shell()`。
        unsafe {
            let _ = SetWindowLongPtrW(self.hwnd, GWLP_HWNDPARENT, owner.0 as isize);
        }
    }

    /// 底層 `HWND`（建立 `IDCompositionSurface` 用）。
    #[must_use]
    pub const fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 視窗目前的 DPI 縮放比。
    #[must_use]
    pub fn dpi_scale(&self) -> f32 {
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效。
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        #[allow(clippy::cast_precision_loss)]
        let scale = dpi.max(48) as f32 / 96.0;
        scale
    }

    /// 移到 `rect`（螢幕座標，含投影外擴邊）並設定本體形狀，Z 順序緊貼在 `above` 卡片之上
    /// （見 [`Self::restack`]）。
    pub fn place(&mut self, rect: RectI32, shape: ToastShape, above: Option<HWND>) {
        // SAFETY: `self.state_ptr` 與 `self.hwnd` 於 `Self` 存活期間有效。
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).shape = shape;
            }
            // 緊接在 `SetWindowPos` 之前重新查詢卡片上面的視窗
            let after = insert_after(self.hwnd, above);
            self.set_allow_z(true);
            let _ = SetWindowPos(
                self.hwnd,
                Some(after),
                rect.x,
                rect.y,
                rect.width.max(1),
                rect.height.max(1),
                SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
            self.set_allow_z(false);
        }
    }

    /// 把提示放在 `above` 卡片的正上方（不置頂）：插在「卡片上面那個視窗」之後，提示與卡片一起被
    /// 其他程式的視窗蓋住，不會浮在管理中心或其他程式之上。`SWP_NOOWNERZORDER`：只動提示本身，
    /// 不把擁有者（桌面宿主）與同一擁有者的小工具一起帶到上層。沒有卡片時放在卡片層（最底層），見 [`toast_z_policy`]。
    pub fn restack(&self, above: Option<HWND>) {
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效；`above` 失效時 `GetWindow` 回傳錯誤，改用卡片層（`HWND_BOTTOM`）。
        unsafe {
            // 緊接在 `SetWindowPos` 之前重新查詢卡片上面的視窗
            let after = insert_after(self.hwnd, above);
            self.set_allow_z(true);
            let _ = SetWindowPos(
                self.hwnd,
                Some(after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
            self.set_allow_z(false);
        }
    }

    /// 開關 Z 順序守衛的放行（`SetWindowPos` 在同一執行緒同步送出 `WM_WINDOWPOSCHANGING`）。
    fn set_allow_z(&self, allow: bool) {
        // SAFETY: `self.state_ptr` 於 `Self` 存活期間有效；只在 UI 執行緒存取。
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).allow_z = allow;
            }
        }
    }

    /// 以不搶焦點的方式顯示（第一幀提交後呼叫），並再次貼到卡片正上方。
    pub fn show(&self, above: Option<HWND>) {
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效。
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        }
        self.restack(above);
    }

    /// 移動到 `(x, y)`（螢幕座標，含投影外擴邊；拖曳與彈回時），不改變大小與 Z 順序。
    pub fn move_to(&self, x: i32, y: i32) {
        // SAFETY: `self.hwnd` 於 `Self` 存活期間有效。
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }

    /// 隱藏並清除懸停、按下與尚未取走的放開、Invoke 與按鍵。
    pub fn hide(&mut self) {
        // SAFETY: `self.hwnd` 與 `self.state_ptr` 於 `Self` 存活期間有效。
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            if !self.state_ptr.is_null() {
                let state = &mut *self.state_ptr;
                if state.pressed {
                    let _ = ReleaseCapture();
                }
                state.hover = None;
                state.pressed = false;
                state.press_screen = None;
                state.release = None;
                state.invoked = false;
                state.undo_key = false;
                // 收起後不再對輔助技術提供這則提示（舊的 Invoke 失效）
                if uia::reset(&state.a11y) {
                    uia::notify_buttons_changed(state.uia_root.as_ref());
                }
            }
        }
    }

    /// 設定 UI Automation 的內容（顯示新的提示時）：根節點名稱為提示文字，有動作時加上一個可 Invoke
    /// 的按鈕（`action` = (名稱, 左, 上, 寬, 高)，本體座標 DIP）。`scale` 為 DPI 縮放、`outset_px` 為投影外擴邊。
    pub fn set_accessible(
        &mut self,
        name: &str,
        action: Option<(&str, f32, f32, f32, f32)>,
        scale: f32,
        outset_px: i32,
    ) {
        // SAFETY: `self.state_ptr` 於 `Self` 存活期間有效；只在 UI 執行緒存取。
        let state = unsafe {
            if self.state_ptr.is_null() {
                return;
            }
            &mut *self.state_ptr
        };
        // 每則提示一個新的世代：上一則提示尚未處理的 Invoke 不會按到這一則的「復原」
        uia::reset(&state.a11y);
        uia::set_info(&state.a11y, TOAST_AUTOMATION_ID, name);
        uia::set_geometry(&state.a11y, scale, outset_px);
        let buttons = action
            .map(|(label, x, y, width, height)| AccessibleButton {
                action_id: TOAST_ACTION_ID.to_string(),
                name: label.to_string(),
                x,
                y,
                width,
                height,
            })
            .into_iter()
            .collect();
        if uia::set_buttons(&state.a11y, buttons) {
            uia::notify_buttons_changed(state.uia_root.as_ref());
        }
    }

    /// 請螢幕閱讀器朗讀 `text`（提示顯示時；沒有輔助技術在聽時不做事）。
    pub fn announce(&mut self, text: &str) {
        // SAFETY: `self.state_ptr` 於 `Self` 存活期間有效；只在 UI 執行緒存取。
        unsafe {
            if !self.state_ptr.is_null() {
                let state = &mut *self.state_ptr;
                uia::announce(&state.a11y, &mut state.uia_root, text);
            }
        }
    }

    /// 按住本體時游標移動的距離（實體像素；沒有按住時 `None`）。
    #[must_use]
    pub fn drag_px(&self) -> Option<(i32, i32)> {
        let mut pt = POINT::default();
        // SAFETY: `self.state_ptr` 於 `Self` 存活期間有效；輸出參數為區域變數。
        unsafe {
            if self.state_ptr.is_null() {
                return None;
            }
            let state = &*self.state_ptr;
            let (px, py) = state.press_screen.filter(|_| state.pressed)?;
            GetCursorPos(&raw mut pt).ok()?;
            Some((pt.x - px, pt.y - py))
        }
    }

    /// 取走一次放開（`FP-105`）。
    pub fn take_release(&mut self) -> Option<ToastPointerRelease> {
        // SAFETY: `self.state_ptr` 於 `Self` 存活期間有效。
        unsafe {
            if self.state_ptr.is_null() {
                None
            } else {
                (*self.state_ptr).release.take()
            }
        }
    }

    /// 取走「螢幕閱讀器按下了『復原』」（`FP-91`）。
    pub fn take_invoke(&mut self) -> bool {
        // SAFETY: `self.state_ptr` 於 `Self` 存活期間有效。
        unsafe { !self.state_ptr.is_null() && std::mem::take(&mut (*self.state_ptr).invoked) }
    }

    /// 取走「提示有鍵盤焦點時按了 Ctrl+Z」（`FP-91`）。
    pub fn take_undo_key(&mut self) -> bool {
        // SAFETY: `self.state_ptr` 於 `Self` 存活期間有效。
        unsafe { !self.state_ptr.is_null() && std::mem::take(&mut (*self.state_ptr).undo_key) }
    }

    /// 游標在本體上的位置（本體座標，實體像素）。以游標實際位置複核：沒有收到 `WM_MOUSELEAVE`
    /// （例如視窗剛被移走）時不會一直以為游標還在上面而停止倒數。
    #[must_use]
    pub fn hover_px(&mut self) -> Option<(i32, i32)> {
        let mut pt = POINT::default();
        let mut r = RECT::default();
        // SAFETY: `self.hwnd` 與 `self.state_ptr` 於 `Self` 存活期間有效；輸出參數為區域變數。
        unsafe {
            if self.state_ptr.is_null() {
                return None;
            }
            let state = &mut *self.state_ptr;
            state.hover?;
            let inside = GetCursorPos(&raw mut pt).is_ok()
                && GetWindowRect(self.hwnd, &raw mut r).is_ok()
                && toast_body_contains(state.shape, pt.x - r.left, pt.y - r.top);
            if !inside {
                state.hover = None;
                return None;
            }
            Some((
                pt.x - r.left - state.shape.body.x,
                pt.y - r.top - state.shape.body.y,
            ))
        }
    }

    /// 目前是否按住本體。
    #[must_use]
    pub fn is_pressed(&self) -> bool {
        // SAFETY: `self.state_ptr` 於 `Self` 存活期間有效。
        unsafe { !self.state_ptr.is_null() && (*self.state_ptr).pressed }
    }
}

impl Drop for ToastWindow {
    fn drop(&mut self) {
        // SAFETY: 先中斷 UI Automation 提供者、清除 `GWLP_USERDATA` 再銷毀視窗，最後釋放狀態，
        // 視窗程序不會存取已釋放的記憶體。
        unsafe {
            if !self.state_ptr.is_null() {
                let state = &mut *self.state_ptr;
                uia::disconnect(self.hwnd, &state.a11y, state.uia_root.take());
            }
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

/// `lParam` 中的客戶區座標。
#[allow(clippy::cast_possible_truncation)]
fn client_point(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as i16;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16;
    (i32::from(x), i32::from(y))
}

/// 在本體上按下：記下游標的螢幕座標並捕捉滑鼠（拖曳量以螢幕座標計算，視窗移動也不受影響）。
///
/// # Safety
/// `hwnd` 必須是提示視窗；在視窗程序中呼叫。
unsafe fn on_press(hwnd: HWND, state: &mut ToastState) {
    state.pressed = true;
    let mut pt = POINT::default();
    // SAFETY: 輸出參數為區域變數；`hwnd` 由呼叫端保證有效。
    unsafe {
        state.press_screen = GetCursorPos(&raw mut pt).is_ok().then_some((pt.x, pt.y));
        SetCapture(hwnd);
    }
}

/// 放開：記下位置、是否仍在本體內與游標移動量，交給宿主判斷點擊、關閉或彈回（`FP-105`）。
fn on_release(state: &mut ToastState, lparam: LPARAM) {
    if !state.pressed {
        return;
    }
    state.pressed = false;
    let (x, y) = client_point(lparam);
    let mut pt = POINT::default();
    // SAFETY: 輸出參數為區域變數。
    let cursor = unsafe { GetCursorPos(&raw mut pt) }.is_ok();
    let travel = match state.press_screen.take() {
        Some((px, py)) if cursor => (pt.x - px, pt.y - py),
        _ => (0, 0),
    };
    state.release = Some(ToastPointerRelease {
        at: (x - state.shape.body.x, y - state.shape.body.y),
        inside: toast_body_contains(state.shape, x, y),
        travel,
    });
    // SAFETY: 釋放本執行緒的滑鼠捕捉（`WM_CAPTURECHANGED` 同步送回，狀態已更新）。
    let _ = unsafe { ReleaseCapture() };
}

unsafe extern "system" fn toast_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 狀態指標先檢查非空；它在 `ToastWindow` 存活期間有效，銷毀前已清除。
    unsafe {
        if msg == WM_NCCREATE {
            let cs = lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
            if !cs.is_null() && !(*cs).lpCreateParams.is_null() {
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
            }
        }
        let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ToastState;
        if state_ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let state = &mut *state_ptr;
        match msg {
            WM_MOUSEACTIVATE => LRESULT(isize::try_from(MA_NOACTIVATE).unwrap_or(3)),
            // 只有圓角本體接收滑鼠；投影外擴邊與圓角外一律透傳給桌面
            WM_NCHITTEST => {
                let (sx, sy) = client_point(lparam);
                let mut pt = POINT { x: sx, y: sy };
                if ScreenToClient(hwnd, &raw mut pt).as_bool()
                    && toast_body_contains(state.shape, pt.x, pt.y)
                {
                    LRESULT(isize::try_from(HTCLIENT).unwrap_or(1))
                } else {
                    LRESULT(HTTRANSPARENT as isize)
                }
            }
            WM_MOUSEMOVE => {
                if !state.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: u32::try_from(std::mem::size_of::<TRACKMOUSEEVENT>()).unwrap_or(0),
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    state.tracking = TrackMouseEvent(&raw mut tme).is_ok();
                }
                let (x, y) = client_point(lparam);
                state.hover = Some((x - state.shape.body.x, y - state.shape.body.y));
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                state.tracking = false;
                state.hover = None;
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                on_press(hwnd, state);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                on_release(state, lparam);
                LRESULT(0)
            }
            // 拖曳中失去捕捉（例如系統對話框）：視為取消，宿主讓提示彈回原位
            WM_CAPTURECHANGED => {
                state.pressed = false;
                state.press_screen = None;
                LRESULT(0)
            }
            WM_GETOBJECT => {
                uia::handle_wm_getobject(hwnd, wparam, lparam, &state.a11y, &mut state.uia_root)
                    .unwrap_or_else(|| DefWindowProcW(hwnd, msg, wparam, lparam))
            }
            // 螢幕閱讀器「按下」了「復原」（世代不符時不做事）
            WM_APP_WIDGET_INVOKE => {
                if uia::invoke_target(&state.a11y, wparam, lparam).is_some() {
                    state.invoked = true;
                }
                LRESULT(0)
            }
            WM_KEYDOWN if crate::undo_key::undo_chord_pressed(wparam) => {
                state.undo_key = true;
                LRESULT(0)
            }
            // 右鍵不產生系統選單
            WM_RBUTTONDOWN | WM_RBUTTONUP => LRESULT(0),
            // Z 順序守衛：別人（例如系統或其他程式）要把提示提到最上層或置頂時只取消 Z 順序部分
            WM_WINDOWPOSCHANGING => {
                if lparam.0 != 0 {
                    let wp = &mut *(lparam.0 as *mut WINDOWPOS);
                    let changes_z = (wp.flags.0 & SWP_NOZORDER.0) == 0;
                    let raises =
                        wp.hwndInsertAfter == HWND_TOP || wp.hwndInsertAfter == HWND_TOPMOST;
                    if toast_rejects_z_change(state.allow_z, changes_z, raises) {
                        wp.flags |= SWP_NOZORDER;
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_toast_stays_in_the_card_layer() {
        let h = |v: usize| HWND(std::ptr::without_provenance_mut(v));
        let card = h(0x10);
        // 卡片上面是一般視窗：緊貼在卡片之上（插在那個視窗之後）
        assert_eq!(
            toast_z_policy(Some(card), Some((h(0x20), false))),
            ToastZ::After(h(0x20))
        );
        // 卡片上面是置頂視窗或沒有視窗：一般視窗中最上面（不置頂）
        assert_eq!(
            toast_z_policy(Some(card), Some((h(0x20), true))),
            ToastZ::TopOfNormal
        );
        assert_eq!(toast_z_policy(Some(card), None), ToastZ::TopOfNormal);
        // 沒有卡片：卡片層（最底層），不浮在其他程式之上
        assert_eq!(toast_z_policy(None, None), ToastZ::Bottom);
    }

    #[test]
    fn only_our_own_restack_may_raise_the_toast() {
        // 別人要把提示提到最上層／置頂：擋下
        assert!(toast_rejects_z_change(false, true, true));
        // 我們自己的 `place`／`restack`：放行
        assert!(!toast_rejects_z_change(true, true, true));
        // 純位移或插到某個視窗之後：不干涉
        assert!(!toast_rejects_z_change(false, false, true));
        assert!(!toast_rejects_z_change(false, true, false));
    }

    #[test]
    fn only_the_rounded_body_receives_the_mouse() {
        // 150% 縮放：34 DIP 高的膠囊（51 px，半徑 25.5 px），四周 21 px 投影外擴邊
        let shape = ToastShape {
            body: RectI32::new(21, 21, 240, 51),
            radius_px: 25.5,
        };
        assert!(toast_body_contains(shape, 141, 46), "正中");
        assert!(!toast_body_contains(shape, 10, 46), "投影外擴邊透傳");
        assert!(!toast_body_contains(shape, 22, 22), "圓角外透傳");
        assert!(toast_body_contains(shape, 21 + 25, 22), "上緣直線段");
        assert!(!toast_body_contains(shape, 21 + 240, 46), "右緣外");
    }
}
