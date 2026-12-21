//! 登入視窗：標準 Windows 標題列 + 唯讀網址列 + 官方登入頁。
//!
//! 安全邊界：
//! - **不注入任何腳本**，也不讀取頁面內容或使用者輸入；宿主訊息通道在此模式關閉。
//! - 頂層導覽只允許供應商官方網域與其登入必經的身分提供者；其他一律取消並在視窗上方提示。
//! - 網址列顯示目前網域（不含查詢字串），讓使用者確認自己是在官方網域輸入密碼。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::Path;
use std::time::{Duration, Instant};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_COLOR, COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC, ICoreWebView2,
    ICoreWebView2Controller, ICoreWebView2Controller2,
};
use webview2_com::{
    NavigationStartingEventHandler, NewWindowRequestedEventHandler, SourceChangedEventHandler,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    COLOR_3DFACE, CreateFontIndirectW, DeleteObject, GetSysColorBrush, HFONT, LOGFONTW,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageW, IDC_ARROW, IsWindow, LoadCursorW, MB_ICONWARNING, MB_OK, MSG, MessageBoxW,
    MoveWindow, PostQuitMessage, RegisterClassExW, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOZORDER,
    SendMessageW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_DESTROY, WM_DPICHANGED, WM_MOVE, WM_SETFOCUS, WM_SETFONT, WM_SIZE,
    WNDCLASSEXW, WS_CHILD, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{Interface, PCSTR, PCWSTR, s, w};

use super::{Browser, harden, open_browser, out_string, wide};
use crate::providers::{NavClass, Provider, display_address, split_https};

/// `EDIT` 樣式：水平自動捲動 + 唯讀。
const EDIT_READONLY_STYLE: u32 = 0x0080 | 0x0800;
/// 視窗初始大小（DIP）。
const WINDOW_SIZE_DIP: (i32, i32) = (640, 860);
/// 網址列與提示列高度、邊距（DIP）。
const ADDRESS_ROW_DIP: i32 = 26;
const HINT_ROW_DIP: i32 = 40;
const PADDING_DIP: i32 = 8;
/// 視窗上方的固定提示文字。
const HINT_TEXT: &str = "請確認上方網域為官方網站再輸入帳號密碼；DeskKit 不會讀取你輸入的內容。\nGoogle 登入可能被拒，可改用電子郵件；完成後關閉此視窗即可。";

// ── 深色模式（跟隨系統深淺） ─────────────────────────────────────────────────

/// `PreferredAppMode::AllowDark`：只有自行要求深色的視窗才使用深色主題。
const APP_MODE_ALLOW_DARK: i32 = 1;
/// 已驗證序號入口的 Windows 組建範圍（與宿主 `actions.rs` 相同口徑）。
const DARK_MODE_ORDINAL_BUILDS: std::ops::Range<u32> = 22_000..27_000;

/// `HKEY_CURRENT_USER`（以 `0x80000001` 的帶號整數表示；`HKEY` 是指標寬度的控制代碼）。
const HKEY_CURRENT_USER: isize = -0x7FFF_FFFF;
/// 註冊表讀取旗標：只讀 `REG_DWORD`。
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
/// 註冊表傳回值：成功。
const ERROR_SUCCESS: u32 = 0;
/// 系統應用程式模式的子鍵（與宿主 `autostart.rs` 相同路徑）。
const PERSONALIZE_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
/// 儲存系統應用程式模式的名稱：`AppsUseLightTheme`，`1` 為淺色、`0` 為深色。
const APPS_USE_LIGHT_THEME: &str = "AppsUseLightTheme";

// SAFETY: 與 `winreg.h` 的 `RegGetValueW` 原型逐項相符（`system` 呼叫慣例、`HKEY` 以指標寬度
// 整數表示、NUL 結尾 UTF-16、`LSTATUS` 為 32 位元傳回值）；Windows 11 一律-available。與宿主
// `autostart.rs` 相同做法：避免為了單一函式重編 `windows` crate 的 `Win32_System_Registry`
// feature。宣告本身不執行程式碼；呼叫端另附 `// SAFETY:`。
#[link(name = "advapi32.dll", kind = "raw-dylib", modifiers = "+verbatim")]
unsafe extern "system" {
    fn RegGetValueW(
        hkey: isize,
        sub_key: *const u16,
        key: *const u16,
        flags: u32,
        data_type: *mut u32,
        data: *mut c_void,
        size: *mut u32,
    ) -> u32;
}

// SAFETY: 與 `uxtheme.h` 的 `SetWindowTheme` 原型逐項相符（同上；`windows` crate 僅在
// `Win32_UI_Controls` feature 下提供）。宣告本身不執行程式碼；呼叫端另附 `// SAFETY:`。
#[link(name = "uxtheme.dll", kind = "raw-dylib", modifiers = "+verbatim")]
unsafe extern "system" {
    fn SetWindowTheme(hwnd: *mut c_void, sub_app_name: *const u16, sub_id_list: *const u16) -> i32;
}

/// uxtheme.dll 以序號匯出、未列入 SDK 的入口（與宿主 `actions.rs` 相同用法）：
/// `SetPreferredAppMode`（序號 135）讓行程允許深色控制項，
/// `AllowDarkModeForWindow`（序號 133）讓單一視窗採用深色主題。
type SetPreferredAppModeFn = unsafe extern "system" fn(mode: i32) -> i32;
type AllowDarkModeForWindowFn = unsafe extern "system" fn(hwnd: *mut c_void, allow: u8) -> u8;

/// 真實 Windows 組建版本號的結構（與宿主 `host.rs` 相同排版）。
#[repr(C)]
struct RtlOsVersionInfoW {
    dw_os_version_info_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
    sz_csd_version: [u16; 128],
}

/// 透過 `ntdll!RtlGetVersion` 取得真實 Windows 組建號（不受 Manifest 偽裝影響；與宿主 `host.rs` 相同）。
fn windows_build_number() -> u32 {
    type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32;
    // SAFETY: `ntdll.dll` 永遠載入於 Windows 行程中；`RtlGetVersion` 簽名穩定且正確初始化結構大小。
    unsafe {
        let Ok(ntdll) = GetModuleHandleW(w!("ntdll.dll")) else {
            return 0;
        };
        let Some(proc) = GetProcAddress(ntdll, s!("RtlGetVersion")) else {
            return 0;
        };
        let rtl_get_version: RtlGetVersionFn = std::mem::transmute(proc);
        let mut info = RtlOsVersionInfoW {
            dw_os_version_info_size: u32::try_from(std::mem::size_of::<RtlOsVersionInfoW>())
                .unwrap_or(0),
            dw_major_version: 0,
            dw_minor_version: 0,
            dw_build_number: 0,
            dw_platform_id: 0,
            sz_csd_version: [0; 128],
        };
        if rtl_get_version(&raw mut info) == 0 {
            info.dw_build_number
        } else {
            0
        }
    }
}

/// 解析序號入口（僅解析一次；組建不在範圍內或找不到入口時為 `None`，視窗維持淺色）。
fn dark_mode_ords() -> Option<(SetPreferredAppModeFn, AllowDarkModeForWindowFn)> {
    use std::sync::LazyLock;
    static API: LazyLock<Option<(SetPreferredAppModeFn, AllowDarkModeForWindowFn)>> =
        LazyLock::new(|| {
            if !DARK_MODE_ORDINAL_BUILDS.contains(&windows_build_number()) {
                return None;
            }
            // SAFETY: uxtheme.dll 為系統元件（GUI 行程通常已載入；取得後不釋放）；依序號解析兩個
            // 函式，原型與上方型別別名相符。任一找不到即放棄。
            unsafe {
                let module = GetModuleHandleW(w!("uxtheme.dll"))
                    .or_else(|_| LoadLibraryW(w!("uxtheme.dll")))
                    .ok()?;
                let set_mode = GetProcAddress(module, PCSTR(135 as *const u8))?;
                let allow = GetProcAddress(module, PCSTR(133 as *const u8))?;
                Some((
                    std::mem::transmute::<
                        unsafe extern "system" fn() -> isize,
                        SetPreferredAppModeFn,
                    >(set_mode),
                    std::mem::transmute::<
                        unsafe extern "system" fn() -> isize,
                        AllowDarkModeForWindowFn,
                    >(allow),
                ))
            }
        });
    *API
}

/// 讀取系統應用程式模式是否為深色：深色回傳 `true`（讀不到時視為深色，與宿主
/// `is_system_light_theme` 相同口徑，符合 Windows 11 的預設深色外觀）。
fn system_prefers_dark() -> bool {
    let subkey = wide(PERSONALIZE_SUBKEY);
    let name = wide(APPS_USE_LIGHT_THEME);
    let mut value: u32 = 1;
    let mut len_bytes = u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4);
    // SAFETY: 兩個字串皆以 NUL 結尾且存活至呼叫結束；`value` 為有效的 4 位元組緩衝區；
    // `HKEY_CURRENT_USER` 為常數控制代碼；只讀取 `REG_DWORD`，其他型別回傳錯誤。
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut value).cast::<c_void>(),
            &raw mut len_bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return true;
    }
    value == 0
}

/// 將深色主題套用到登入視窗：視窗與子控制項採用深色（序號 133 + `SetWindowTheme`），
/// 並讓標準標題列轉深色（DWM immersive dark mode）。呼叫前應已呼叫
/// [`system_prefers_dark`] 確認系統為深色，且 [`dark_mode_ords`] 已允許程序深色控制項。
fn apply_dark_to_frame(hwnd: HWND, address: HWND, hint: HWND) {
    let Some((_, allow)) = dark_mode_ords() else {
        return;
    };
    // SAFETY: 入口於已驗證的組建範圍內解析；`hwnd`/`address`/`hint` 為本函式建立的視窗；
    // 主題字串為 `w!` 常數，第二個字串可為空；失敗時控制項維持淺色。此行程短命且只有
    // 單一視窗，關閉後無須還原。
    unsafe {
        let _ = allow(hwnd.0, 1);
        let _ = allow(address.0, 1);
        let _ = allow(hint.0, 1);
        let _ = SetWindowTheme(address.0, w!("DarkMode_CFD").0, std::ptr::null());
        let _ = SetWindowTheme(hint.0, w!("DarkMode_Explorer").0, std::ptr::null());
        let use_dark = 1i32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const use_dark).cast::<c_void>(),
            u32::try_from(std::mem::size_of::<i32>()).unwrap_or(4),
        );
    }
}

struct LoginUi {
    browser: Option<Browser>,
    address: HWND,
    hint: HWND,
    font: HFONT,
}

thread_local! {
    static UI: RefCell<Option<LoginUi>> = const { RefCell::new(None) };
}

fn scale(dip: i32, dpi: u32) -> i32 {
    dip.saturating_mul(i32::try_from(dpi).unwrap_or(96)) / 96
}

fn set_text(hwnd: HWND, text: &str) {
    let text_w = wide(text);
    // SAFETY: `text_w` 以 NUL 結尾且存活至呼叫結束；`hwnd` 無效時 API 只會回傳錯誤。
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(text_w.as_ptr()));
    }
}

/// 取出排版所需的控制代碼（先複製再呼叫 Win32，避免重入時重複借用）。
fn ui_handles() -> Option<(Option<ICoreWebView2Controller>, HWND, HWND)> {
    UI.with(|cell| {
        let guard = cell.try_borrow().ok()?;
        let ui = guard.as_ref()?;
        Some((
            ui.browser.as_ref().map(|b| b.controller.clone()),
            ui.address,
            ui.hint,
        ))
    })
}

/// 依視窗大小排列網址列、提示列與 `WebView`。
fn layout(hwnd: HWND) {
    let Some((controller, address, hint)) = ui_handles() else {
        return;
    };
    let mut rc = RECT::default();
    // SAFETY: `hwnd` 為本執行緒建立的視窗；`rc` 為本地緩衝區；控制器為有效 COM 物件。
    unsafe {
        if GetClientRect(hwnd, &raw mut rc).is_err() {
            return;
        }
        let dpi = GetDpiForWindow(hwnd);
        let pad = scale(PADDING_DIP, dpi);
        let address_h = scale(ADDRESS_ROW_DIP, dpi);
        let hint_h = scale(HINT_ROW_DIP, dpi);
        let inner_w = (rc.right - 2 * pad).max(0);
        let _ = MoveWindow(address, pad, pad, inner_w, address_h, true);
        let _ = MoveWindow(hint, pad, pad + address_h, inner_w, hint_h, true);
        if let Some(controller) = controller {
            let top = (pad * 2 + address_h + hint_h).min(rc.bottom);
            let _ = controller.SetBounds(RECT {
                left: 0,
                top,
                right: rc.right,
                bottom: rc.bottom,
            });
        }
    }
}

fn on_destroy() {
    let ui = UI.with(|cell| cell.try_borrow_mut().ok().and_then(|mut g| g.take()));
    if let Some(ui) = ui {
        // 先關閉控制器（瀏覽器子程序隨之結束），再釋放字型
        drop(ui.browser);
        // SAFETY: `ui.font` 為本模組以 `CreateFontIndirectW` 建立、尚未刪除的字型。
        unsafe {
            let _ = DeleteObject(ui.font.into());
        }
    }
    // SAFETY: 於視窗所屬執行緒要求結束訊息迴圈。
    unsafe {
        PostQuitMessage(0);
    }
}

extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            layout(hwnd);
            LRESULT(0)
        }
        WM_MOVE => {
            if let Some((Some(controller), _, _)) = ui_handles() {
                // SAFETY: 控制器為有效 COM 物件；通知其父視窗位置已改變。
                unsafe {
                    let _ = controller.NotifyParentWindowPositionChanged();
                }
            }
            LRESULT(0)
        }
        WM_SETFOCUS => {
            if let Some((Some(controller), _, _)) = ui_handles() {
                // SAFETY: 控制器為有效 COM 物件；把鍵盤焦點交給網頁內容。
                unsafe {
                    let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                }
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            // SAFETY: 依 Win32 契約，`WM_DPICHANGED` 的 `lparam` 指向系統提供的建議 `RECT`，
            // 於訊息處理期間有效；讀取前先檢查非空。
            unsafe {
                if let Some(suggested) = (lparam.0 as *const RECT).as_ref() {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        suggested.right - suggested.left,
                        suggested.bottom - suggested.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            layout(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            on_destroy();
            LRESULT(0)
        }
        // SAFETY: 其餘訊息原樣交給預設視窗程序。
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn create_child(parent: HWND, class: PCWSTR, style: WINDOW_STYLE, font: HFONT) -> Option<HWND> {
    // SAFETY: `parent` 為有效視窗；`class` 為系統內建類別的靜態字串；字型控制代碼有效。
    unsafe {
        let child = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            0,
            0,
            Some(parent),
            None,
            None,
            None,
        )
        .ok()?;
        let _ = SendMessageW(
            child,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
        Some(child)
    }
}

/// 建立登入視窗外框（標題列、網址列、提示列）並顯示。
fn create_frame(provider: &Provider) -> Result<HWND, String> {
    // 深色模式（跟隨系統深淺）：先讓程序允許深色控制項（在任何視窗建立前，系統顏色與
    // 控制項主題才會解析為深色）；建立完成後再套用到視窗與子控制項。
    let dark = system_prefers_dark();
    if dark && let Some((set_mode, _)) = dark_mode_ords() {
        // SAFETY: 入口於已驗證的組建範圍內解析；`AllowDark` 只允許程序使用深色控制項，
        // 實際是否深色仍由系統深淺決定；此行程短命且只有單一視窗，無須還原。
        unsafe {
            let _ = set_mode(APP_MODE_ALLOW_DARK);
        }
    }
    let title = wide(&format!(
        "DeskKit 帳號登入 — {}（官方網站）",
        provider.display_name
    ));
    // SAFETY: 類別與視窗字串皆以 NUL 結尾且存活至呼叫結束；視窗程序為本模組的 `window_proc`。
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| format!("取得模組失敗: {e}"))?;
        let class = WNDCLASSEXW {
            cbSize: u32::try_from(std::mem::size_of::<WNDCLASSEXW>()).unwrap_or(0),
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: GetSysColorBrush(COLOR_3DFACE),
            lpszClassName: w!("DeskKitLoginWindow"),
            ..Default::default()
        };
        RegisterClassExW(&raw const class);
        let dpi = GetDpiForSystem();
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("DeskKitLoginWindow"),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            scale(WINDOW_SIZE_DIP.0, dpi),
            scale(WINDOW_SIZE_DIP.1, dpi),
            None,
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|e| format!("建立登入視窗失敗: {e}"))?;

        let mut logfont = LOGFONTW {
            lfHeight: -scale(13, GetDpiForWindow(hwnd)),
            lfWeight: 400,
            ..Default::default()
        };
        for (slot, unit) in logfont.lfFaceName.iter_mut().zip("Segoe UI".encode_utf16()) {
            *slot = unit;
        }
        let font = CreateFontIndirectW(&raw const logfont);
        let address = create_child(hwnd, w!("EDIT"), WINDOW_STYLE(EDIT_READONLY_STYLE), font);
        let hint = create_child(hwnd, w!("STATIC"), WINDOW_STYLE(0), font);
        let (Some(address), Some(hint)) = (address, hint) else {
            let _ = DestroyWindow(hwnd);
            return Err("建立網址列失敗".to_string());
        };
        set_text(address, "正在載入官方登入頁…");
        set_text(hint, HINT_TEXT);
        if dark {
            apply_dark_to_frame(hwnd, address, hint);
        }
        UI.with(|cell| {
            *cell.borrow_mut() = Some(LoginUi {
                browser: None,
                address,
                hint,
                font,
            });
        });
        layout(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        Ok(hwnd)
    }
}

/// 註冊導覽白名單與網址列更新（不註冊任何會讀取頁面內容的事件）。
fn register_handlers(
    webview: &ICoreWebView2,
    provider: &'static Provider,
    address: HWND,
    hint: HWND,
) -> Result<(), String> {
    let starting = NavigationStartingEventHandler::create(Box::new(move |_webview, args| {
        let Some(args) = args else {
            return Ok(());
        };
        // SAFETY: `args` 為事件期間有效的 COM 物件；輸出字串由 `out_string` 釋放。
        let uri = out_string(|p| unsafe { args.Uri(p) });
        if provider.classify(&uri) == NavClass::Blocked {
            // SAFETY: 同上；取消前往白名單以外的頂層導覽。
            unsafe {
                let _ = args.SetCancel(true);
            }
            let host = split_https(&uri).map_or_else(|| "非 HTTPS 位址".to_string(), |(h, _)| h);
            set_text(hint, &format!("已阻擋前往非官方網域：{host}"));
        }
        Ok(())
    }));
    let source_changed = SourceChangedEventHandler::create(Box::new(move |webview, _args| {
        if let Some(webview) = webview {
            // SAFETY: `webview` 為事件期間有效的 COM 物件；輸出字串由 `out_string` 釋放。
            let uri = out_string(|p| unsafe { webview.Source(p) });
            set_text(address, &format!("目前網域：{}", display_address(&uri)));
            set_text(hint, HINT_TEXT);
        }
        Ok(())
    }));
    let new_window = NewWindowRequestedEventHandler::create(Box::new(move |webview, args| {
        let (Some(webview), Some(args)) = (webview, args) else {
            return Ok(());
        };
        // SAFETY: `args` / `webview` 為事件期間有效的 COM 物件；不開新視窗，改在原視窗導覽
        // （仍會經過上方的導覽白名單）。
        unsafe {
            let uri = out_string(|p| args.Uri(p));
            let _ = args.SetHandled(true);
            if provider.classify(&uri) != NavClass::Blocked {
                let uri_w = wide(&uri);
                let _ = webview.Navigate(PCWSTR(uri_w.as_ptr()));
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: `webview` 為有效 COM 物件；處理常式的生命週期由 WebView2 以參考計數持有。
    unsafe {
        webview
            .add_NavigationStarting(&starting, &raw mut token)
            .and_then(|()| webview.add_SourceChanged(&source_changed, &raw mut token))
            .and_then(|()| webview.add_NewWindowRequested(&new_window, &raw mut token))
            .map_err(|e| format!("註冊 WebView2 事件失敗: {e}"))
    }
}

/// 在外框內建立 `WebView` 並前往官方登入頁。
fn attach_browser(
    hwnd: HWND,
    provider: &'static Provider,
    profile_dir: &Path,
) -> Result<(), String> {
    let browser = open_browser(profile_dir, hwnd, Instant::now() + Duration::from_secs(20))?;
    harden(&browser.webview, true);
    let Some((_, address, hint)) = ui_handles() else {
        return Err("登入視窗已關閉".to_string());
    };
    register_handlers(&browser.webview, provider, address, hint)?;
    let webview = browser.webview.clone();
    let controller = browser.controller.clone();
    if system_prefers_dark() {
        // 避免登入頁算繪前的白閃：控制器預設背景設為深色（與便條對話框的深色背景同色）。
        // SAFETY: 控制器為有效 COM 物件；轉接 `ICoreWebView2Controller2` 在舊版 Runtime 上
        // 可能失敗，失敗時跳過（維持預設背景）。
        unsafe {
            if let Ok(ctl2) = controller.cast::<ICoreWebView2Controller2>() {
                let _ = ctl2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                    A: 255,
                    R: 0x20,
                    G: 0x20,
                    B: 0x20,
                });
            }
        }
    }
    UI.with(|cell| {
        if let Some(ui) = cell.borrow_mut().as_mut() {
            ui.browser = Some(browser);
        }
    });
    layout(hwnd);
    let url = wide(provider.login_url);
    // SAFETY: 控制器 / `webview` 為有效 COM 物件；`url` 以 NUL 結尾且存活至呼叫結束。
    unsafe {
        let _ = controller.SetIsVisible(true);
        let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        webview
            .Navigate(PCWSTR(url.as_ptr()))
            .map_err(|e| format!("無法前往官方登入頁: {e}"))
    }
}

/// 顯示某供應商的登入視窗，直到使用者關閉為止。
///
/// # Errors
/// 視窗或 `WebView2` 無法建立時回傳錯誤訊息（同時以對話框告知使用者）。
pub fn run(provider: &'static Provider, profile_dir: &Path) -> Result<(), String> {
    let hwnd = create_frame(provider)?;
    if let Err(err) = attach_browser(hwnd, provider, profile_dir) {
        // SAFETY: `hwnd` 可能已被使用者關閉；`IsWindow` 對無效控制代碼安全回傳 FALSE。
        let alive = unsafe { IsWindow(Some(hwnd)).as_bool() };
        if !alive {
            return Ok(());
        }
        let text = wide(&format!("無法開啟登入視窗：{err}"));
        // SAFETY: 字串以 NUL 結尾且存活至呼叫結束；`hwnd` 仍為有效視窗。
        unsafe {
            let _ = MessageBoxW(
                Some(hwnd),
                PCWSTR(text.as_ptr()),
                w!("DeskKit 帳號登入"),
                MB_OK | MB_ICONWARNING,
            );
            let _ = DestroyWindow(hwnd);
        }
        return Err(err);
    }
    let mut msg = MSG::default();
    // SAFETY: 標準訊息迴圈；`msg` 為本地緩衝區，於視窗所屬執行緒執行直到 `WM_QUIT`。
    unsafe {
        while GetMessageW(&raw mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    }
    Ok(())
}
