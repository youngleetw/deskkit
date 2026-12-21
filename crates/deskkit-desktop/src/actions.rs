//! 受權限控管之宿主系統動作與非常駐標準控制項輸入視窗（剪貼簿、鎖定螢幕、工作管理員、便條輸入框）。
//!
//! 嚴格遵守 `ENGINEERING_STANDARDS.md` 第 4.4 節：
//! - 便條文字輸入框採 Windows 標準 Win32 `EDIT` 控制項，完整支援中文 IME/TSF、游標選取與螢幕閱讀器；
//! - **按需啟動、送出或取消即銷毀（用完即關）**，零常駐記憶體開銷。

#![allow(unsafe_code)]

use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;

use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, DEFAULT_CHARSET, DEFAULT_GUI_FONT,
    DEFAULT_PITCH, DeleteObject, FF_DONTCARE, FW_NORMAL, GetStockObject, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, ES_AUTOHSCROLL, GWLP_USERDATA, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, KillTimer,
    MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MSG, MessageBoxW, RegisterClassExW,
    SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNORMAL, SendMessageW, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, WM_CLOSE,
    WM_COMMAND, WM_NCCREATE, WM_SETFONT, WM_TIMER, WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_EX_CLIENTEDGE, WS_EX_TOPMOST, WS_POPUPWINDOW, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};
use windows::core::{HSTRING, PCWSTR, w};

const CF_UNICODETEXT: u32 = 13;
pub(crate) const NOTE_DIALOG_CLASS: PCWSTR = w!("DeskKitTransientNoteDialogClass");
/// 便條輸入框視窗的類別名稱（前景判斷用，見 `occlusion::classify_foreground`）。
pub const NOTE_DIALOG_CLASS_NAME: &str = "DeskKitTransientNoteDialogClass";
const ID_EDIT_NOTE: usize = 2001;
const ID_BTN_OK: usize = 1; // IDOK
const ID_BTN_CANCEL: usize = 2; // IDCANCEL
const ID_BTN_BROWSE: usize = 2002;
const ID_BTN_FOLDER: usize = 2003;
const ID_LABEL_ERROR: usize = 2004;
/// `WM_CTLCOLORSTATIC`：靜態文字控制項繪製前向父視窗詢問顏色。
const WM_CTLCOLOREDIT: u32 = 0x0133;
const WM_CTLCOLORBTN: u32 = 0x0135;
const WM_CTLCOLORSTATIC: u32 = 0x0138;
const WM_ERASEBKGND: u32 = 0x0014;
/// `EN_CHANGE`：輸入框的文字改變（`WM_COMMAND` 的高位字）。
const EN_CHANGE: usize = 0x0300;
/// 輸入框下方錯誤原因的文字色（Windows 錯誤紅 `#C42B1C`，`COLORREF` 為 `0x00BBGGRR`）。
const ERROR_TEXT_BGR: u32 = 0x001C_2BC4;
/// 深色模式（Windows 11 深色對話框的配色，`0x00BBGGRR`）：視窗底、輸入框底、文字、次要文字、錯誤文字。
const DARK_WINDOW_BGR: u32 = 0x0020_2020;
const DARK_EDIT_BGR: u32 = 0x002C_2C2C;
const DARK_TEXT_BGR: u32 = 0x00F2_F2F2;
const DARK_GRAY_BGR: u32 = 0x00A0_A0A0;
const DARK_ERROR_BGR: u32 = 0x0061_69FF;

// SAFETY: 與 Windows SDK `uxtheme.h` 的 `SetWindowTheme` 原型相符（`system` 呼叫慣例、`HWND` 與兩個
// 可為空的 NUL 結尾 UTF-16 字串、回傳 `HRESULT`），由 uxtheme.dll 匯出且 Windows 11 一律提供。windows
// crate 只在 `Win32_UI_Controls` 功能下提供它；為一個函式不多編譯整個控制項模組（與 `autostart.rs`
// 相同做法）。宣告本身不執行任何程式碼；呼叫點另有 `// SAFETY:`。
#[link(name = "uxtheme.dll", kind = "raw-dylib", modifiers = "+verbatim")]
unsafe extern "system" {
    fn SetWindowTheme(hwnd: *mut c_void, sub_app_name: *const u16, sub_id_list: *const u16) -> i32;
}
/// 啟動器輸入框等待背景驗證結果的計時器。
const ID_TIMER_VALIDATE: usize = 1;
/// `EM_SETCUEBANNER`：輸入框空白時的提示文字（需要 Common Controls 6，主程式資訊清單已宣告）。
const EM_SETCUEBANNER: u32 = 0x1501;

/// 啟動器輸入框的驗證函式：在背景執行緒呼叫，`Ok` 為要儲存的文字，`Err` 為顯示在輸入框下方的原因。
pub type LaunchValidator = std::sync::Arc<dyn Fn(String) -> Result<String, String> + Send + Sync>;

/// 將文字寫入 Windows 系統剪貼簿（UTF-16 `CF_UNICODETEXT`）。
#[must_use]
pub fn write_clipboard_text(text: &str) -> bool {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    // SAFETY: 依 Windows Clipboard 規範配置 `GMEM_MOVEABLE` 並由系統在 `SetClipboardData` 成功後接管所有權。
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
            let _ = CloseClipboard();
            return false;
        };
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast::<u16>(), wide.len());
        let _ = GlobalUnlock(hmem);

        let ok = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))).is_ok();
        let _ = CloseClipboard();
        let _ = HGLOBAL(hmem.0);
        ok
    }
}

/// 立即鎖定 Windows 工作站（等同 `Win + L`，免管理員權限）。
#[must_use]
pub fn lock_workstation() -> bool {
    // SAFETY: 標準無參數 Win32 API。
    unsafe { LockWorkStation().is_ok() }
}

/// 解析 `%SystemRoot%\System32\taskmgr.exe` 的絕對路徑（避免相對名稱受 `PATH` 或目前目錄劫持）。
#[must_use]
fn system_task_manager_path() -> Option<std::path::PathBuf> {
    let mut buf = [0u16; 260];
    // SAFETY: `buf` 為有效可寫的 UTF-16 緩衝區；`GetSystemDirectoryW` 最多寫入 `buf.len()` 個元素。
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    let sys_dir = if len > 0 && len < buf.len() {
        std::path::PathBuf::from(OsString::from_wide(&buf[..len]))
    } else if let Ok(root) = std::env::var("SystemRoot") {
        std::path::PathBuf::from(root).join("System32")
    } else {
        std::path::PathBuf::from(r"C:\Windows\System32")
    };
    let candidate = sys_dir.join("taskmgr.exe");
    candidate.is_file().then_some(candidate)
}

/// 以標準使用者權限安全開啟 Windows 工作管理員（強制以 `System32` 絕對路徑啟動，防止 PATH 劫持）。
#[must_use]
pub fn open_task_manager() -> bool {
    let Some(path) = system_task_manager_path() else {
        return false;
    };
    let wide = HSTRING::from(path.as_os_str());
    // SAFETY: `wide` 為已驗證存在於系統目錄的絕對路徑（NUL 結尾 UTF-16），存活至 `ShellExecuteW` 返回。
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (res.0 as usize) > 32
}

/// 路徑所在磁碟可供目前使用者使用的剩餘空間（位元組）；無法查詢時回傳 `None`。
#[must_use]
pub fn free_disk_bytes(path: &std::path::Path) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    // 資料夾可能還不存在：往上找到存在的那一層
    let existing = path.ancestors().find(|p| p.exists())?;
    let wide = HSTRING::from(existing.as_os_str());
    let mut free_avail: u64 = 0;
    // SAFETY: `wide` 為有效的 NUL 結尾 UTF-16 路徑，生命週期涵蓋呼叫；輸出指標指向有效的堆疊變數。
    let ok = unsafe {
        GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&raw mut free_avail), None, None).is_ok()
    };
    ok.then_some(free_avail)
}

/// 僅允許 `https://` 外部連結（規則見 [`deskkit_common::host_actions::is_safe_external_uri`]），
/// 交給系統預設瀏覽器開啟；其他協定（含 `http://`、`file:`、`ms-settings:` 等）一律拒絕。
#[must_use]
pub fn open_safe_external_uri(uri: &str) -> bool {
    if !deskkit_common::host_actions::is_safe_external_uri(uri) {
        return false;
    }
    let wide = HSTRING::from(uri.trim());
    // SAFETY: 已驗證為 `https://` 且不含空白與控制字元的連結，透過 `ShellExecuteW` 交由系統預設瀏覽器開啟；
    // `wide` 在呼叫期間存活，指標有效且以 NUL 結尾。
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (res.0 as usize) > 32
}

/// 開啟 Windows「設定 → 應用程式 → 啟動」頁面（固定的 `ms-settings:startupapps`，只供管理中心使用，
/// 小工具無法透過 Host API 觸發）。
#[must_use]
pub fn open_windows_startup_settings() -> bool {
    // SAFETY: 以固定的系統設定 URI 呼叫 `ShellExecuteW`；字串為編譯期常數，以 NUL 結尾。
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("ms-settings:startupapps"),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (res.0 as usize) > 32
}

/// 開啟 Windows「設定 → 系統 → 通知」頁面（固定的 `ms-settings:notifications`，只供管理中心使用，`FP-34`）。
#[must_use]
pub fn open_windows_notification_settings() -> bool {
    // SAFETY: 以固定的系統設定 URI 呼叫 `ShellExecuteW`；字串為編譯期常數，以 NUL 結尾。
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("ms-settings:notifications"),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (res.0 as usize) > 32
}

/// 以檔案總管開啟本機資料夾（只接受已存在的資料夾；用於「開啟日誌資料夾」與匯出診斷包後顯示結果）。
#[must_use]
pub fn open_folder_in_explorer(dir: &std::path::Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let wide = HSTRING::from(dir.as_os_str());
    // SAFETY: `wide` 為已確認存在之資料夾的完整路徑（NUL 結尾 UTF-16），存活至呼叫返回；
    // 以 `explore` 動詞交給檔案總管開啟，不執行任何檔案。
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("explore"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (res.0 as usize) > 32
}

struct NoteDialogState {
    edit_hwnd: HWND,
    submitted: Option<String>,
    done: bool,
    /// 深色模式的筆刷（淺色模式為 `None`，沿用系統預設）
    dark: Option<DarkBrushes>,
    /// 啟動器輸入框的額外狀態（一般輸入框為 `None`）
    launch: Option<LaunchDialogState>,
}

/// 深色模式的視窗底與輸入框底筆刷（輸入框銷毀時釋放）。
struct DarkBrushes {
    window: windows::Win32::Graphics::Gdi::HBRUSH,
    edit: windows::Win32::Graphics::Gdi::HBRUSH,
    /// 輸入框開著期間允許深色控制項（銷毀時還原）
    _app_mode: Option<DarkAppModeScope>,
}

impl DarkBrushes {
    fn new() -> Option<Self> {
        use windows::Win32::Foundation::COLORREF;
        use windows::Win32::Graphics::Gdi::CreateSolidBrush;
        // SAFETY: 建立兩個 GDI 實心筆刷；任何一個失敗時釋放另一個。所有權歸本結構，於 `Drop` 釋放。
        unsafe {
            let window = CreateSolidBrush(COLORREF(DARK_WINDOW_BGR));
            let edit = CreateSolidBrush(COLORREF(DARK_EDIT_BGR));
            if window.is_invalid() || edit.is_invalid() {
                for brush in [window, edit] {
                    if !brush.is_invalid() {
                        let _ = DeleteObject(brush.into());
                    }
                }
                return None;
            }
            Some(Self {
                window,
                edit,
                _app_mode: DarkAppModeScope::enter(),
            })
        }
    }
}

impl Drop for DarkBrushes {
    fn drop(&mut self) {
        // SAFETY: 兩個筆刷由 `new` 建立且只在這裡釋放；輸入框視窗已先銷毀，不再使用它們。
        unsafe {
            let _ = DeleteObject(self.window.into());
            let _ = DeleteObject(self.edit.into());
        }
    }
}

/// uxtheme.dll 以序號匯出、未列入 SDK 的深色模式入口（記事本、檔案總管與許多 Win32 App 都以
/// 同樣方式使用）：`SetPreferredAppMode`（序號 135）決定行程是否允許深色控制項，
/// `AllowDarkModeForWindow`（序號 133）讓單一控制項採用深色主題，
/// `FlushMenuThemes`（序號 136）在更改應用程式模式後刷新選單主題快取。
///
/// - 只在 [`DARK_MODE_ORDINAL_BUILDS`] 範圍內的 Windows 組建上使用，其餘一律不呼叫（按鈕維持淺色）；
/// - 執行期以 `GetProcAddress` 解析，找不到時同樣不呼叫（序號 136 為選填，缺少時只是不刷新）；
/// - C++ `bool` 參數與回傳值以 `u8` 宣告，不把任意位元組當成 Rust `bool`；
/// - `SetPreferredAppMode` 是整個行程的設定：只在深色輸入框開著時（[`DarkAppModeScope`]）或
///   選單顯示期間（[`MenuAppearanceScope`]）設定，關閉時還原，宿主其他 UI 的外觀不受影響。
type SetPreferredAppModeFn = unsafe extern "system" fn(mode: i32) -> i32;
type AllowDarkModeForWindowFn = unsafe extern "system" fn(hwnd: *mut c_void, allow: u8) -> u8;
/// `FlushMenuThemes`（序號 136）：更改 `PreferredAppMode` 後刷新系統的選單主題快取，
/// 否則已建立的選單會沿用舊外觀。
type FlushMenuThemesFn = unsafe extern "system" fn();

/// 已驗證序號入口的 Windows 組建範圍（Windows 11 21H2 的 22000 起；開發機實測 26300）。
const DARK_MODE_ORDINAL_BUILDS: std::ops::Range<u32> = 22_000..27_000;
/// `PreferredAppMode::Default`。
const APP_MODE_DEFAULT: i32 = 0;
/// `PreferredAppMode::AllowDark`：只有自行要求深色的視窗才使用深色主題。
const APP_MODE_ALLOW_DARK: i32 = 1;
/// `PreferredAppMode::ForceDark`：強制深色（系統為淺色時也深色）。
const APP_MODE_FORCE_DARK: i32 = 2;
/// `PreferredAppMode::ForceLight`：強制淺色（系統為深色時也淺色）。
const APP_MODE_FORCE_LIGHT: i32 = 3;
/// `PreferredAppMode` 的最大值（`Max` 之前的 `ForceLight`）。
const APP_MODE_MAX: i32 = 3;

/// 解析好的一組入口。
#[derive(Clone, Copy)]
struct DarkModeApi {
    set_mode: SetPreferredAppModeFn,
    allow: AllowDarkModeForWindowFn,
    /// 選填：某些組建不提供序號 136 時為 `None`，只是不刷新選單主題快取。
    flush: Option<FlushMenuThemesFn>,
}

/// 解析一次的深色模式入口；組建不在範圍內或找不到時為 `None`。只解析，不呼叫。
fn dark_mode_api() -> Option<DarkModeApi> {
    use std::sync::OnceLock;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
    use windows::core::PCSTR;
    static API: OnceLock<Option<DarkModeApi>> = OnceLock::new();
    *API.get_or_init(|| {
        if !DARK_MODE_ORDINAL_BUILDS.contains(&crate::host::query_windows_build_number()) {
            return None;
        }
        // SAFETY: uxtheme.dll 是系統元件（GUI 行程通常已載入，取得後不釋放）；以序號解析兩個
        // 函式，原型與上方型別別名一致（已驗證的組建範圍內未變）。找不到任何一個時放棄。
        unsafe {
            let module = GetModuleHandleW(w!("uxtheme.dll"))
                .or_else(|_| LoadLibraryW(w!("uxtheme.dll")))
                .ok()?;
            let set_mode = GetProcAddress(module, PCSTR(135 as *const u8))?;
            let allow = GetProcAddress(module, PCSTR(133 as *const u8))?;
            let flush = GetProcAddress(module, PCSTR(136 as *const u8));
            Some(DarkModeApi {
                set_mode: std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    SetPreferredAppModeFn,
                >(set_mode),
                allow: std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    AllowDarkModeForWindowFn,
                >(allow),
                flush: flush.map(|f| {
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, FlushMenuThemesFn>(
                        f,
                    )
                }),
            })
        }
    })
}

/// 深色輸入框開著期間讓行程允許深色控制項；結束（輸入框銷毀後）時還原成先前的設定。
struct DarkAppModeScope {
    api: DarkModeApi,
    previous: i32,
}

/// 收斂成合法的 `PreferredAppMode` 值（超出範圍時視為 `Default`）。
fn clamp_app_mode(mode: i32) -> i32 {
    if (APP_MODE_DEFAULT..=APP_MODE_MAX).contains(&mode) {
        mode
    } else {
        APP_MODE_DEFAULT
    }
}

/// 刷新選單主題快取（序號 136 不可用時為 no-op）。
fn flush_menu_themes(api: &DarkModeApi) {
    if let Some(flush) = api.flush {
        // SAFETY: 入口於已驗證的組建範圍內解析；無參數，忽略回傳值。
        unsafe { flush() };
    }
}

impl DarkAppModeScope {
    fn enter() -> Option<Self> {
        let api = dark_mode_api()?;
        // SAFETY: 入口於已驗證的組建範圍內解析；參數為 `PreferredAppMode` 的合法值。
        let previous = unsafe { (api.set_mode)(APP_MODE_ALLOW_DARK) };
        flush_menu_themes(&api);
        Some(Self { api, previous })
    }
}

impl Drop for DarkAppModeScope {
    fn drop(&mut self) {
        // SAFETY: 同 `enter`；還原成合法的 `PreferredAppMode` 值並刷新選單主題快取。
        unsafe {
            let _ = (self.api.set_mode)(clamp_app_mode(self.previous));
        }
        flush_menu_themes(&self.api);
    }
}

/// 行程等級的選單外觀範圍：顯示選單前依想要的 Appearance 把 `PreferredAppMode` 設為
/// `ForceDark`／`ForceLight` 並刷新選單主題快取；結束時還原成先前的設定。
///
/// 標準 Win32 選單由系統依行程的 `PreferredAppMode` 繪製；沒有這個範圍時，選單永遠跟隨
/// 系統配色而忽略應用程式的主題設定。入口不可用（舊組建）時回傳 `None`，選單維持跟隨系統。
pub(crate) struct MenuAppearanceScope {
    api: DarkModeApi,
    previous: i32,
}

impl MenuAppearanceScope {
    /// 依 `dark` 設定行程的選單外觀並返回守衛；入口不可用時為 `None`。
    pub(crate) fn enter(dark: bool) -> Option<Self> {
        let api = dark_mode_api()?;
        let mode = if dark {
            APP_MODE_FORCE_DARK
        } else {
            APP_MODE_FORCE_LIGHT
        };
        // SAFETY: 入口於已驗證的組建範圍內解析；參數為 `PreferredAppMode` 的合法值。
        let previous = unsafe { (api.set_mode)(mode) };
        flush_menu_themes(&api);
        Some(Self { api, previous })
    }
}

impl Drop for MenuAppearanceScope {
    fn drop(&mut self) {
        // SAFETY: 同 `enter`；還原成合法的 `PreferredAppMode` 值並刷新選單主題快取。
        unsafe {
            let _ = (self.api.set_mode)(clamp_app_mode(self.previous));
        }
        flush_menu_themes(&self.api);
    }
}

/// 深色模式下讓控制項使用系統的深色主題（按鈕 `DarkMode_Explorer`、輸入框 `DarkMode_CFD`）。
///
/// # Safety
/// `control` 必須是有效的視窗代碼。
unsafe fn apply_dark_theme(control: HWND, theme: PCWSTR) {
    // SAFETY: 由呼叫端保證 `control` 有效；`theme` 為 `w!` 常值，第二個字串可為空。失敗時（主題
    // 或入口不存在）控制項維持淺色外觀，但仍由 `WM_CTLCOLOR*` 上深色。
    unsafe {
        if let Some(api) = dark_mode_api() {
            let _ = (api.allow)(control.0, 1);
        }
        let _ = SetWindowTheme(control.0, theme.0, std::ptr::null());
    }
}

/// 背景驗證完成時放結果的位置（計時器取出）。
type ValidationSlot = std::sync::Arc<std::sync::Mutex<Option<Result<String, String>>>>;

/// 啟動器輸入框：背景驗證與輸入框下方的原因文字。
struct LaunchDialogState {
    validator: LaunchValidator,
    error_hwnd: HWND,
    ok_hwnd: HWND,
    /// 驗證中：背景執行緒完成後把結果放進來（計時器取出）
    pending: Option<ValidationSlot>,
    /// 下方文字是錯誤原因（以系統紅色顯示）；否則是「正在檢查…」（灰色）
    alert: bool,
}

/// 啟動器「加入啟動器」輸入框：貼上網址或路徑，或以「選擇檔案…」「選擇資料夾…」挑選（選到的完整路徑
/// 填入輸入框，使用者仍可加上「名稱 | 」再送出）。按「加入」後以 `validator` 在背景執行緒驗證
/// （含檔案系統與捷徑檢查，不卡住介面）；不通過時輸入框留著、保留輸入的文字，並在下方說明原因。
/// 通過時回傳 `validator` 給的文字；取消時回傳 `None`。送出或取消後立即銷毀。
#[must_use]
pub fn show_launch_target_dialog(dark_mode: bool, validator: LaunchValidator) -> Option<String> {
    text_input_dialog_impl(
        0,
        deskkit_common::ui_copy::LAUNCHER_ADD_TITLE,
        "",
        deskkit_common::ui_copy::LAUNCHER_ADD_CONFIRM,
        dark_mode,
        Some(validator),
    )
}

/// 彈出非常駐 Windows 標準 `EDIT` 輸入視窗（完整支援中文 IME、選取與 Enter/Esc），送出後立即銷毀釋放全部資源。
/// `dark_mode` 跟隨目前主題（系統或應用程式設定），不再寫死淺色。
#[must_use]
pub fn show_note_input_dialog(title: &str, dark_mode: bool) -> Option<String> {
    show_text_input_dialog(0, title, "", "新增 (Enter)", dark_mode)
}

/// 彈出 DPI 感知的非常駐文字輸入視窗（支援預填文字、自訂送出按鈕文案、父視窗置中與深色標題列），
/// 適用於新增待辦、建立自訂類別或重新命名既有類別；送出或取消後立即銷毀釋放全部資源。
#[must_use]
pub fn show_text_input_dialog(
    owner_hwnd: isize,
    title: &str,
    initial_text: &str,
    confirm_label: &str,
    dark_mode: bool,
) -> Option<String> {
    text_input_dialog_impl(
        owner_hwnd,
        title,
        initial_text,
        confirm_label,
        dark_mode,
        None,
    )
}

/// 文字輸入框本體；`launch` 有值時為啟動器輸入框（選擇檔案／資料夾按鈕、提示文字、背景驗證與
/// 輸入框下方的原因文字）。
#[allow(clippy::too_many_lines)]
fn text_input_dialog_impl(
    owner_hwnd: isize,
    title: &str,
    initial_text: &str,
    confirm_label: &str,
    dark_mode: bool,
    launch: Option<LaunchValidator>,
) -> Option<String> {
    use deskkit_common::ui_copy;
    const EM_SETSEL: u32 = 0x00B1;
    // SAFETY: 建立獨立模態輸入對話框並在迴圈結束前 `DestroyWindow`、釋放自訂字型與 `Box<NoteDialogState>`。
    unsafe {
        let hinstance = GetModuleHandleW(PCWSTR::null()).ok()?;
        let wc = WNDCLASSEXW {
            cbSize: u32::try_from(std::mem::size_of::<WNDCLASSEXW>()).unwrap_or(0),
            lpfnWndProc: Some(note_dialog_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: NOTE_DIALOG_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassExW(&raw const wc);

        let is_launch = launch.is_some();
        let state = Box::new(NoteDialogState {
            edit_hwnd: HWND::default(),
            submitted: None,
            done: false,
            dark: if dark_mode { DarkBrushes::new() } else { None },
            launch: launch.map(|validator| LaunchDialogState {
                validator,
                error_hwnd: HWND::default(),
                ok_hwnd: HWND::default(),
                pending: None,
                alert: false,
            }),
        });
        let state_ptr = Box::into_raw(state);

        let owner = if owner_hwnd != 0 {
            Some(HWND(owner_hwnd as *mut c_void))
        } else {
            None
        };
        let title_w = HSTRING::from(title);

        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST,
            NOTE_DIALOG_CLASS,
            PCWSTR(title_w.as_ptr()),
            WS_POPUPWINDOW | WS_CAPTION | WS_SYSMENU,
            0,
            0,
            400,
            140,
            owner,
            None,
            Some(hinstance.into()),
            Some(state_ptr.cast::<c_void>()),
        ) {
            Ok(h) if !h.0.is_null() => h,
            _ => {
                drop(Box::from_raw(state_ptr));
                return None;
            }
        };

        if dark_mode {
            let enabled: i32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const enabled).cast::<c_void>(),
                u32::try_from(std::mem::size_of::<i32>()).unwrap_or(4),
            );
        }

        let dpi = {
            let d = GetDpiForWindow(hwnd);
            if d == 0 { 96 } else { d }
        };
        let scale = |dip: i32| -> i32 {
            let scaled = (i64::from(dip) * i64::from(dpi) + 48)
                .div_euclid(96)
                .clamp(1, i64::from(i32::MAX));
            i32::try_from(scaled).unwrap_or(dip)
        };

        // 啟動器輸入框較寬、多一行原因文字與兩顆選擇按鈕
        let dlg_w = scale(if is_launch { 470 } else { 420 });
        let dlg_h = scale(if is_launch { 178 } else { 146 });
        let edit_w = if is_launch { 422 } else { 372 };
        let buttons_y = if is_launch { 84 } else { 60 };
        let (ok_x, ok_width, cancel_x, cancel_w_dip) = if is_launch {
            (262, 88, 358, 80)
        } else {
            (194, 98, 300, 88)
        };
        let (x, y) = if let Some(owner_h) = owner {
            let mut rc = RECT::default();
            if GetWindowRect(owner_h, &raw mut rc).is_ok() {
                (
                    rc.left + ((rc.right - rc.left) - dlg_w) / 2,
                    rc.top + ((rc.bottom - rc.top) - dlg_h) / 2,
                )
            } else {
                (
                    (GetSystemMetrics(SM_CXSCREEN) - dlg_w) / 2,
                    (GetSystemMetrics(SM_CYSCREEN) - dlg_h) / 2,
                )
            }
        } else {
            (
                (GetSystemMetrics(SM_CXSCREEN) - dlg_w) / 2,
                (GetSystemMetrics(SM_CYSCREEN) - dlg_h) / 2,
            )
        };
        let _ = SetWindowPos(
            hwnd,
            None,
            x.max(0),
            y.max(0),
            dlg_w,
            dlg_h,
            windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
        );

        let custom_font = CreateFontW(
            -scale(14),
            0,
            0,
            0,
            i32::try_from(FW_NORMAL.0).unwrap_or(400),
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            u32::from(DEFAULT_PITCH.0) | u32::from(FF_DONTCARE.0),
            w!("Segoe UI"),
        );
        let font_handle = if custom_font.0.is_null() {
            GetStockObject(DEFAULT_GUI_FONT).0 as usize
        } else {
            custom_font.0 as usize
        };

        if let Ok(edit) = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            w!("EDIT"),
            PCWSTR::null(),
            WS_CHILD
                | WS_VISIBLE
                | WS_BORDER
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    u32::try_from(ES_AUTOHSCROLL).unwrap_or(0),
                ),
            scale(16),
            scale(18),
            scale(edit_w),
            scale(30),
            Some(hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(
                ID_EDIT_NOTE as *mut c_void,
            )),
            Some(hinstance.into()),
            None,
        ) {
            let _ = SendMessageW(edit, WM_SETFONT, Some(WPARAM(font_handle)), Some(LPARAM(1)));
            if !initial_text.is_empty() {
                let init_w = HSTRING::from(initial_text);
                let _ = SetWindowTextW(edit, PCWSTR(init_w.as_ptr()));
                let _ = SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            }
            if is_launch {
                let cue = HSTRING::from(ui_copy::LAUNCHER_ADD_PLACEHOLDER);
                let _ = SendMessageW(
                    edit,
                    EM_SETCUEBANNER,
                    Some(WPARAM(1)),
                    Some(LPARAM(cue.as_ptr() as isize)),
                );
            }
            if (*state_ptr).dark.is_some() {
                apply_dark_theme(edit, w!("DarkMode_CFD"));
            }
            (*state_ptr).edit_hwnd = edit;
            let _ = SetFocus(Some(edit));
        }

        if let Some(extra) = (*state_ptr).launch.as_mut() {
            if let Ok(label) = CreateWindowExW(
                windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE,
                scale(17),
                scale(54),
                scale(edit_w),
                scale(20),
                Some(hwnd),
                Some(windows::Win32::UI::WindowsAndMessaging::HMENU(
                    ID_LABEL_ERROR as *mut c_void,
                )),
                Some(hinstance.into()),
                None,
            ) {
                let _ = SendMessageW(
                    label,
                    WM_SETFONT,
                    Some(WPARAM(font_handle)),
                    Some(LPARAM(1)),
                );
                extra.error_hwnd = label;
            }
        }

        // 依由左到右的位置建立（Tab 鍵依建立順序移動焦點）：輸入框、選擇檔案、選擇資料夾、加入、取消
        if is_launch {
            for (id, label, x, width) in [
                (ID_BTN_BROWSE, ui_copy::LAUNCHER_BROWSE_LABEL, 16, 106),
                (ID_BTN_FOLDER, ui_copy::LAUNCHER_FOLDER_LABEL, 128, 124),
            ] {
                let label_w = HSTRING::from(label);
                if let Ok(btn) = CreateWindowExW(
                    windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE::default(),
                    w!("BUTTON"),
                    PCWSTR(label_w.as_ptr()),
                    WS_CHILD
                        | WS_VISIBLE
                        | WS_TABSTOP
                        | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                            u32::try_from(BS_PUSHBUTTON).unwrap_or(0),
                        ),
                    scale(x),
                    scale(buttons_y),
                    scale(width),
                    scale(32),
                    Some(hwnd),
                    Some(windows::Win32::UI::WindowsAndMessaging::HMENU(
                        id as *mut c_void,
                    )),
                    Some(hinstance.into()),
                    None,
                ) {
                    let _ =
                        SendMessageW(btn, WM_SETFONT, Some(WPARAM(font_handle)), Some(LPARAM(1)));
                    if (*state_ptr).dark.is_some() {
                        apply_dark_theme(btn, w!("DarkMode_Explorer"));
                    }
                }
            }
        }
        let ok_w = HSTRING::from(confirm_label);
        if let Ok(ok_btn) = CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            PCWSTR(ok_w.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    u32::try_from(BS_DEFPUSHBUTTON).unwrap_or(1),
                ),
            scale(ok_x),
            scale(buttons_y),
            scale(ok_width),
            scale(32),
            Some(hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(
                ID_BTN_OK as *mut c_void,
            )),
            Some(hinstance.into()),
            None,
        ) {
            let _ = SendMessageW(
                ok_btn,
                WM_SETFONT,
                Some(WPARAM(font_handle)),
                Some(LPARAM(1)),
            );
            if (*state_ptr).dark.is_some() {
                apply_dark_theme(ok_btn, w!("DarkMode_Explorer"));
            }
            if let Some(extra) = (*state_ptr).launch.as_mut() {
                extra.ok_hwnd = ok_btn;
            }
        }

        let cancel_w = HSTRING::from(if is_launch {
            ui_copy::LAUNCHER_ADD_CANCEL
        } else {
            "取消 (Esc)"
        });

        if let Ok(cancel_btn) = CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            PCWSTR(cancel_w.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    u32::try_from(BS_PUSHBUTTON).unwrap_or(0),
                ),
            scale(cancel_x),
            scale(buttons_y),
            scale(cancel_w_dip),
            scale(32),
            Some(hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(
                ID_BTN_CANCEL as *mut c_void,
            )),
            Some(hinstance.into()),
            None,
        ) {
            let _ = SendMessageW(
                cancel_btn,
                WM_SETFONT,
                Some(WPARAM(font_handle)),
                Some(LPARAM(1)),
            );
            if (*state_ptr).dark.is_some() {
                apply_dark_theme(cancel_btn, w!("DarkMode_Explorer"));
            }
        }

        if let Some(ow) = owner {
            // 真正停用父視窗避免對話框開啟期間背後可點擊或重覆觸發（P1-1）
            let _ = EnableWindow(ow, false);
        }
        let _ = EnableWindow(hwnd, true);
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        if !(*state_ptr).edit_hwnd.0.is_null() {
            let _ = SetFocus(Some((*state_ptr).edit_hwnd));
        }

        let mut msg = MSG::default();
        while !(*state_ptr).done && GetMessageW(&raw mut msg, None, 0, 0).as_bool() {
            if dialog_key(hwnd, (*state_ptr).edit_hwnd, &msg) {
                continue;
            }
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }

        let result = (*state_ptr).submitted.take();
        if is_launch {
            let _ = KillTimer(Some(hwnd), ID_TIMER_VALIDATE);
        }
        if let Some(ow) = owner {
            let _ = EnableWindow(ow, true);
        }
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
        if !custom_font.0.is_null() {
            let _ = DeleteObject(custom_font.into());
        }
        // 也釋放深色模式的筆刷（視窗已銷毀）
        drop(Box::from_raw(state_ptr));
        result
    }
}

/// 輸入框的鍵盤操作（與系統對話框一致）：Enter 按下焦點所在的按鈕（焦點在輸入框時為「加入」）、
/// Esc 取消，Tab／Shift+Tab 與方向鍵由 `IsDialogMessageW` 在控制項間移動焦點。已處理時回傳 `true`。
///
/// # Safety
/// `dialog` 必須是有效的輸入框視窗，`msg` 為剛由 `GetMessageW` 取得的訊息。
unsafe fn dialog_key(dialog: HWND, edit: HWND, msg: &MSG) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{GetDlgCtrlID, IsChild, IsDialogMessageW};
    const WM_KEYDOWN: u32 = 0x0100;
    const VK_RETURN: usize = 0x0D;
    const VK_ESCAPE: usize = 0x1B;
    // SAFETY: 由呼叫端保證視窗有效；只查詢焦點與控制項識別碼並送出 `WM_COMMAND`。
    unsafe {
        let ours = msg.hwnd == dialog || IsChild(dialog, msg.hwnd).as_bool();
        if !ours {
            return false;
        }
        if msg.message == WM_KEYDOWN && msg.wParam.0 == VK_RETURN {
            let focus = GetFocus();
            let id = if focus != edit && IsChild(dialog, focus).as_bool() {
                usize::try_from(GetDlgCtrlID(focus)).unwrap_or(ID_BTN_OK)
            } else {
                ID_BTN_OK
            };
            let _ = SendMessageW(dialog, WM_COMMAND, Some(WPARAM(id)), Some(LPARAM(0)));
            return true;
        }
        if msg.message == WM_KEYDOWN && msg.wParam.0 == VK_ESCAPE {
            let _ = SendMessageW(
                dialog,
                WM_COMMAND,
                Some(WPARAM(ID_BTN_CANCEL)),
                Some(LPARAM(0)),
            );
            return true;
        }
        IsDialogMessageW(dialog, &raw const *msg).as_bool()
    }
}

unsafe extern "system" fn note_dialog_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 所有指標均先檢查非空並與 `show_note_input_dialog` 生命週期一致。
    unsafe {
        if msg == WM_NCCREATE {
            let cs = lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
            if !cs.is_null() && !(*cs).lpCreateParams.is_null() {
                let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
            }
        }

        let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut NoteDialogState;
        if !state_ptr.is_null() {
            let state = &mut *state_ptr;
            match msg {
                WM_TIMER if wparam.0 == ID_TIMER_VALIDATE => {
                    finish_launch_validation(hwnd, state);
                    return LRESULT(0);
                }
                WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORBTN => {
                    if let Some(brush) = control_colors(hwnd, msg, state, wparam, lparam) {
                        return brush;
                    }
                }
                WM_ERASEBKGND => {
                    if let Some(dark) = &state.dark {
                        let mut rc = RECT::default();
                        let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(
                            hwnd,
                            &raw mut rc,
                        );
                        let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut c_void);
                        let _ = windows::Win32::Graphics::Gdi::FillRect(
                            hdc,
                            &raw const rc,
                            dark.window,
                        );
                        return LRESULT(1);
                    }
                }
                WM_COMMAND => {
                    let cmd_id = wparam.0 & 0xFFFF;
                    // 改了輸入的文字：收起上一次的錯誤原因
                    if cmd_id == ID_EDIT_NOTE && (wparam.0 >> 16) & 0xFFFF == EN_CHANGE {
                        clear_launch_alert(state);
                        return LRESULT(0);
                    }
                    if cmd_id == ID_BTN_OK && state.launch.is_some() {
                        start_launch_validation(hwnd, state);
                        return LRESULT(0);
                    }
                    if cmd_id == ID_BTN_OK {
                        let len = GetWindowTextLengthW(state.edit_hwnd);
                        if len > 0 {
                            let cap = usize::try_from(len).unwrap_or(0).saturating_add(1);
                            let mut buf = vec![0u16; cap];
                            let copied = GetWindowTextW(state.edit_hwnd, &mut buf);
                            let text = String::from_utf16_lossy(
                                &buf[..usize::try_from(copied).unwrap_or(0)],
                            )
                            .trim()
                            .to_string();
                            if !text.is_empty() {
                                state.submitted = Some(text);
                            }
                        }
                        state.done = true;
                        return LRESULT(0);
                    }
                    if cmd_id == ID_BTN_CANCEL {
                        state.done = true;
                        return LRESULT(0);
                    }
                    if cmd_id == ID_BTN_BROWSE || cmd_id == ID_BTN_FOLDER {
                        // 選擇器自己有訊息迴圈、會再次進入本視窗程序：先複製控制項代碼，
                        // 不在選擇器開啟期間持有 `state`
                        let edit = state.edit_hwnd;
                        let error = state.launch.as_ref().map(|l| l.error_hwnd);
                        let picked = if cmd_id == ID_BTN_BROWSE {
                            pick_launch_file_dialog(hwnd)
                        } else {
                            pick_folder_dialog_owned(
                                deskkit_common::ui_copy::LAUNCHER_PICK_FOLDER_TITLE,
                                hwnd.0 as isize,
                            )
                        };
                        if let Some(path) = picked {
                            let path_w = HSTRING::from(path.as_os_str());
                            let _ = SetWindowTextW(edit, PCWSTR(path_w.as_ptr()));
                            if let Some(error) = error {
                                let _ = SetWindowTextW(error, PCWSTR::null());
                            }
                        }
                        let _ = SetFocus(Some(edit));
                        return LRESULT(0);
                    }
                }
                WM_CLOSE => {
                    state.done = true;
                    return LRESULT(0);
                }
                _ => {}
            }
        }

        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// 控制項的配色：
/// - 啟動器輸入框下方的原因文字：錯誤為紅色、檢查中為灰色；
/// - 深色模式：視窗底、輸入框底與文字改用深色配色（淺色模式沿用系統預設）。
///
/// 不需要自訂時回傳 `None`（交給系統預設）。
///
/// # Safety
/// 只能在輸入框的視窗程序內處理 `WM_CTLCOLOR*` 時呼叫（`wparam` 為該控制項的 `HDC`）。
unsafe fn control_colors(
    hwnd: HWND,
    msg: u32,
    state: &NoteDialogState,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::Graphics::Gdi::{
        COLOR_GRAYTEXT, GetSysColor, HDC, SetBkColor, SetTextColor,
    };
    let hdc = HDC(wparam.0 as *mut c_void);
    let label = state
        .launch
        .as_ref()
        .filter(|l| l.error_hwnd.0 == lparam.0 as *mut c_void);
    let dark = state.dark.as_ref();
    // SAFETY: 由呼叫端保證 `wparam` 為系統傳入、繪製期間有效的 `HDC`；回傳的筆刷由輸入框狀態
    // 擁有（深色）或由系統預設處理取得（淺色），存活至輸入框銷毀。
    unsafe {
        let label_color = label.map(|l| match (l.alert, dark.is_some()) {
            (true, true) => COLORREF(DARK_ERROR_BGR),
            (true, false) => COLORREF(ERROR_TEXT_BGR),
            (false, true) => COLORREF(DARK_GRAY_BGR),
            (false, false) => COLORREF(GetSysColor(COLOR_GRAYTEXT)),
        });
        if let Some(brushes) = dark {
            let (bg, brush) = if msg == WM_CTLCOLOREDIT {
                (DARK_EDIT_BGR, brushes.edit)
            } else {
                (DARK_WINDOW_BGR, brushes.window)
            };
            let _ = SetBkColor(hdc, COLORREF(bg));
            let _ = SetTextColor(hdc, label_color.unwrap_or(COLORREF(DARK_TEXT_BGR)));
            return Some(LRESULT(brush.0 as isize));
        }
        let color = label_color?;
        let brush = DefWindowProcW(hwnd, msg, wparam, lparam);
        let _ = SetTextColor(hdc, color);
        Some(brush)
    }
}

/// 使用者改了輸入的文字：收起上一次的錯誤原因（檢查中不動）。
fn clear_launch_alert(state: &mut NoteDialogState) {
    if let Some(extra) = state
        .launch
        .as_mut()
        .filter(|l| l.pending.is_none() && l.alert)
    {
        extra.alert = false;
        // SAFETY: 文字控制項由本輸入框建立，存活至輸入框銷毀。
        unsafe {
            let _ = SetWindowTextW(extra.error_hwnd, PCWSTR::null());
        }
    }
}

/// 讀出輸入框目前的文字（去除前後空白）。
///
/// # Safety
/// `edit` 必須是有效的 `EDIT` 控制項代碼（或空代碼，此時回傳空字串）。
unsafe fn edit_text(edit: HWND) -> String {
    // SAFETY: 由呼叫端保證 `edit` 有效；緩衝區長度為文字長度加一。
    unsafe {
        let len = GetWindowTextLengthW(edit);
        if len <= 0 {
            return String::new();
        }
        let cap = usize::try_from(len).unwrap_or(0).saturating_add(1);
        let mut buf = vec![0u16; cap];
        let copied = GetWindowTextW(edit, &mut buf);
        String::from_utf16_lossy(&buf[..usize::try_from(copied).unwrap_or(0)])
            .trim()
            .to_string()
    }
}

/// 啟動器輸入框按下「加入」：在背景執行緒驗證（檔案系統與捷徑檢查可能很慢），期間停用「加入」並
/// 顯示「正在檢查…」，以計時器取回結果。
///
/// # Safety
/// 只能在輸入框的視窗程序內、以有效的 `hwnd` 與其狀態呼叫。
unsafe fn start_launch_validation(hwnd: HWND, state: &mut NoteDialogState) {
    use deskkit_common::ui_copy;
    // SAFETY: `edit_hwnd` 由本輸入框建立（或為空代碼），存活至輸入框銷毀。
    let text = unsafe { edit_text(state.edit_hwnd) };
    let Some(extra) = state.launch.as_mut() else {
        return;
    };
    if extra.pending.is_some() {
        return;
    }
    // SAFETY: 控制項代碼由本輸入框建立，存活至輸入框銷毀。
    unsafe {
        if text.is_empty() {
            extra.alert = true;
            let msg = HSTRING::from(ui_copy::LAUNCHER_ERR_EMPTY);
            let _ = SetWindowTextW(extra.error_hwnd, PCWSTR(msg.as_ptr()));
            let _ = SetFocus(Some(state.edit_hwnd));
            return;
        }
        let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
        let worker_slot = std::sync::Arc::clone(&slot);
        let validator = std::sync::Arc::clone(&extra.validator);
        let spawned = std::thread::Builder::new()
            .name("deskkit-launcher-validate".to_string())
            .spawn(move || {
                let result = validator(text);
                if let Ok(mut guard) = worker_slot.lock() {
                    *guard = Some(result);
                }
            });
        if spawned.is_err() {
            return;
        }
        extra.pending = Some(slot);
        extra.alert = false;
        let checking = HSTRING::from(ui_copy::LAUNCHER_CHECKING);
        let _ = SetWindowTextW(extra.error_hwnd, PCWSTR(checking.as_ptr()));
        let _ = EnableWindow(extra.ok_hwnd, false);
        let _ = SetTimer(Some(hwnd), ID_TIMER_VALIDATE, 40, None);
    }
}

/// 計時器：驗證完成時收起計時器；通過就關閉輸入框，不通過就在下方說明原因並保留輸入的文字。
///
/// # Safety
/// 只能在輸入框的視窗程序內、以有效的 `hwnd` 與其狀態呼叫。
unsafe fn finish_launch_validation(hwnd: HWND, state: &mut NoteDialogState) {
    let edit = state.edit_hwnd;
    let Some(extra) = state.launch.as_mut() else {
        return;
    };
    let ready = extra
        .pending
        .as_ref()
        .and_then(|slot| slot.lock().ok().and_then(|mut guard| guard.take()));
    let Some(result) = ready else {
        return;
    };
    extra.pending = None;
    // SAFETY: 控制項代碼由本輸入框建立，存活至輸入框銷毀。
    unsafe {
        let _ = KillTimer(Some(hwnd), ID_TIMER_VALIDATE);
        let _ = EnableWindow(extra.ok_hwnd, true);
        match result {
            Ok(value) => {
                state.submitted = Some(value);
                state.done = true;
            }
            Err(reason) => {
                extra.alert = true;
                let msg = HSTRING::from(reason);
                let _ = SetWindowTextW(extra.error_hwnd, PCWSTR(msg.as_ptr()));
                let _ = SetFocus(Some(edit));
            }
        }
    }
}

/// 彈出 Windows 11 原生檔案選擇器，供使用者挑選 `.ttf`/`.otf`/`.ttc` 字型檔免安裝匯入至 DeskKit。
///
/// `owner_hwnd` 為管理中心視窗：對話框以它為擁有者顯示，期間停用擁有者，
/// 避免對話框的訊息迴圈讓管理中心在處理點擊的途中再次進入視窗程序。
#[must_use]
pub fn pick_font_file_dialog(owner_hwnd: isize) -> Option<std::path::PathBuf> {
    pick_single_file_dialog(
        owner_hwnd,
        "匯入字型",
        "TrueType / OpenType 字型檔 (*.ttf;*.otf;*.ttc)",
        "*.ttf;*.otf;*.ttc",
    )
}

/// 彈出原生檔案選擇器挑選 `.dkwidget` 單檔小工具套件（`FP-33`；擁有者規則同 [`pick_font_file_dialog`]）。
#[must_use]
pub fn pick_package_file_dialog(owner_hwnd: isize) -> Option<std::path::PathBuf> {
    pick_single_file_dialog(
        owner_hwnd,
        "安裝小工具套件檔",
        "DeskKit 小工具套件 (*.dkwidget)",
        "*.dkwidget",
    )
}

/// 以 `IFileOpenDialog` 挑選單一檔案（只允許一種檔案類型）。
fn pick_single_file_dialog(
    owner_hwnd: isize,
    title: &str,
    filter_name: &str,
    filter_spec: &str,
) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    };

    let title_w = HSTRING::from(title);
    let name_w = HSTRING::from(filter_name);
    let spec_w = HSTRING::from(filter_spec);
    let owner = (owner_hwnd != 0).then_some(HWND(owner_hwnd as *mut c_void));
    let _com = crate::desktop_icons::ComScopeGuard::enter_sta()?;
    let specs = [COMDLG_FILTERSPEC {
        pszName: PCWSTR(name_w.as_ptr()),
        pszSpec: PCWSTR(spec_w.as_ptr()),
    }];
    // SAFETY: 標準 COM `IFileOpenDialog` 檔案選擇對話框（COM 由 `_com` 初始化並於結束時成對釋放），
    // `specs` 指向的 `name_w`／`spec_w` 與 `title_w` 存活至函式結束，取得之 `PWSTR` 以 `CoTaskMemFree`
    // 釋放；`owner` 為呼叫端傳入的有效視窗代碼或 `None`。
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST);
        }
        let _ = dialog.SetFileTypes(&specs);
        let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));
        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        path_str.map(std::path::PathBuf::from)
    }
}

/// 啟動器「瀏覽…」：挑選 App、捷徑或任何檔案。捷徑（`.lnk`）保留本身而不解析成目標，
/// 日後目標搬家時仍由捷徑決定開啟什麼。
fn pick_launch_file_dialog(owner: HWND) -> Option<std::path::PathBuf> {
    use deskkit_common::ui_copy::{LAUNCHER_FILTER_ALL, LAUNCHER_FILTER_APPS, LAUNCHER_PICK_TITLE};
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NODEREFERENCELINKS, FileOpenDialog,
        IFileOpenDialog, SIGDN_FILESYSPATH,
    };

    let title_w = HSTRING::from(LAUNCHER_PICK_TITLE);
    let apps_w = HSTRING::from(LAUNCHER_FILTER_APPS);
    let all_w = HSTRING::from(LAUNCHER_FILTER_ALL);
    let _com = crate::desktop_icons::ComScopeGuard::enter_sta()?;
    let specs = [
        COMDLG_FILTERSPEC {
            pszName: PCWSTR(apps_w.as_ptr()),
            pszSpec: w!("*.exe;*.lnk"),
        },
        COMDLG_FILTERSPEC {
            pszName: PCWSTR(all_w.as_ptr()),
            pszSpec: w!("*.*"),
        },
    ];
    // SAFETY: 標準 COM `IFileOpenDialog` 檔案選擇對話框（COM 由 `_com` 初始化並於結束時成對釋放），
    // `specs` 引用的 `HSTRING` 與 `title_w` 存活至函式結束，取得之 `PWSTR` 以 `CoTaskMemFree` 釋放；
    // `owner` 為輸入框本身的有效視窗代碼（對話框期間由系統停用）。
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(
                opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_NODEREFERENCELINKS,
            );
        }
        let _ = dialog.SetFileTypes(&specs);
        let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));
        dialog.Show(Some(owner)).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        path_str.map(std::path::PathBuf::from)
    }
}

/// 單一副檔名的檔案類型篩選（`IFileSaveDialog`／`IFileOpenDialog` 用）。
#[derive(Debug, Clone, Copy)]
pub struct FileTypeFilter<'a> {
    /// 顯示名稱（例如「DeskKit 版面 (*.deskkitlayout)」）
    pub label: &'a str,
    /// 副檔名（不含點，例如 `deskkitlayout`）
    pub extension: &'a str,
}

/// 彈出 Windows 11 原生「另存新檔」對話框（`IFileSaveDialog`，`R-27` 版面匯出）；取消時回傳 `None`。
///
/// 預設檔名為 `default_name`；使用者沒有輸入副檔名時自動加上 `filter.extension`，
/// 覆寫既有檔案時由系統詢問確認。
#[must_use]
pub fn save_file_dialog(
    owner_hwnd: isize,
    title: &str,
    default_name: &str,
    filter: FileTypeFilter<'_>,
) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_STRICTFILETYPES, FileSaveDialog,
        IFileSaveDialog, SIGDN_FILESYSPATH,
    };

    let title_w = HSTRING::from(title);
    let name_w = HSTRING::from(default_name);
    let ext_w = HSTRING::from(filter.extension);
    let label_w = HSTRING::from(filter.label);
    let spec_w = HSTRING::from(format!("*.{}", filter.extension));
    let owner = (owner_hwnd != 0).then_some(HWND(owner_hwnd as *mut c_void));
    let _com = crate::desktop_icons::ComScopeGuard::enter_sta()?;
    let specs = [COMDLG_FILTERSPEC {
        pszName: PCWSTR(label_w.as_ptr()),
        pszSpec: PCWSTR(spec_w.as_ptr()),
    }];
    // SAFETY: 標準 COM `IFileSaveDialog` 流程（COM 由 `_com` 成對初始化／釋放）；`specs` 與各 `HSTRING`
    // 存活至函式結束；取得之 `PWSTR` 以 `CoTaskMemFree` 釋放；`owner` 為呼叫端的有效視窗或 `None`。
    unsafe {
        let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL).ok()?;
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog
                .SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT | FOS_STRICTFILETYPES);
        }
        let _ = dialog.SetFileTypes(&specs);
        let _ = dialog.SetDefaultExtension(PCWSTR(ext_w.as_ptr()));
        let _ = dialog.SetFileName(PCWSTR(name_w.as_ptr()));
        let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));
        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        path_str.map(std::path::PathBuf::from)
    }
}

/// 彈出 Windows 11 原生「開啟」對話框挑選單一檔案（`R-27` 版面匯入）；取消時回傳 `None`。
#[must_use]
pub fn pick_file_dialog(
    owner_hwnd: isize,
    title: &str,
    filter: FileTypeFilter<'_>,
) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    };

    let title_w = HSTRING::from(title);
    let label_w = HSTRING::from(filter.label);
    let spec_w = HSTRING::from(format!("*.{}", filter.extension));
    let owner = (owner_hwnd != 0).then_some(HWND(owner_hwnd as *mut c_void));
    let _com = crate::desktop_icons::ComScopeGuard::enter_sta()?;
    let specs = [COMDLG_FILTERSPEC {
        pszName: PCWSTR(label_w.as_ptr()),
        pszSpec: PCWSTR(spec_w.as_ptr()),
    }];
    // SAFETY: 同 [`save_file_dialog`]：COM 成對初始化／釋放，字串與篩選陣列存活至函式結束，
    // `PWSTR` 以 `CoTaskMemFree` 釋放。
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST);
        }
        let _ = dialog.SetFileTypes(&specs);
        let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));
        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        path_str.map(std::path::PathBuf::from)
    }
}

/// 彈出 Windows 11 原生資料夾選擇器，供使用者挑選獨立小工具套件目錄進行安裝或升級。
#[must_use]
pub fn pick_package_folder_dialog() -> Option<std::path::PathBuf> {
    pick_package_folder_dialog_owned(0)
}

/// 彈出以 `owner_hwnd` 為擁有者的原生小工具套件資料夾選擇器（防止背景管理中心被點選重入，對應 P1-1）。
#[must_use]
pub fn pick_package_folder_dialog_owned(owner_hwnd: isize) -> Option<std::path::PathBuf> {
    pick_folder_dialog_owned(
        "選擇 DeskKit 小工具套件目錄（含 manifest.toml 與 widget.wasm）",
        owner_hwnd,
    )
}

/// 彈出 Windows 11 原生資料夾選擇器（標題由呼叫端指定）；取消時回傳 `None`。
#[must_use]
pub fn pick_folder_dialog(title: &str) -> Option<std::path::PathBuf> {
    pick_folder_dialog_owned(title, 0)
}

/// 彈出以 `owner_hwnd` 為擁有者的 Windows 11 原生資料夾選擇器；取消時回傳 `None`。
#[must_use]
pub fn pick_folder_dialog_owned(title: &str, owner_hwnd: isize) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    };

    let title_w = HSTRING::from(title);
    let _com = crate::desktop_icons::ComScopeGuard::enter_sta()?;
    let owner = (owner_hwnd != 0).then_some(HWND(owner_hwnd as *mut c_void));
    // SAFETY: 標準 COM `IFileOpenDialog` 資料夾選擇對話框流程（COM 由 `_com` 成對初始化／釋放），
    // 取得之 `PWSTR` 以 `CoTaskMemFree` 釋放；`title_w` 存活至函式結束。
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
        }
        let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));
        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        path_str.map(std::path::PathBuf::from)
    }
}

/// 產生小工具安裝權限確認摘要文字（實作位於 `deskkit-common`，供管理中心與 `wgt install` 共用）。
pub use deskkit_common::format_permission_consent_text;

/// 顯示錯誤訊息對話框（非常駐、用完即關；用於安裝失敗等需要使用者知道原因的情況）。
pub fn show_error_dialog(title: &str, message: &str) {
    let body_w = HSTRING::from(message);
    let title_w = HSTRING::from(title);
    // SAFETY: 呼叫標準 Win32 `MessageBoxW`，傳入的 `HSTRING` 為以 NUL 結尾的有效 UTF-16 字串，
    // 且存活至呼叫返回；不指定擁有者視窗。
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(body_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONERROR | MB_TOPMOST | MB_SETFOREGROUND,
        );
    }
}

// 安裝同意改由管理中心的自繪面板呈現（`deskkit-render::manager_center`），不再使用系統訊息框。

#[cfg(test)]
mod tests {
    use deskkit_common::WidgetManifest;

    use super::*;

    #[test]
    fn formats_clear_permission_consent_summary() {
        let manifest = WidgetManifest::from_toml_str(
            r#"
[widget]
id = "com.example.weather"
name = "天氣預報"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"
author = "Example Studio"

[permissions]
telemetry = ["network.throughput"]
network_http = ["api.open-meteo.com"]
filesystem = "isolated_data"
clipboard_write = true
open_uri = false

[refresh]
mode = "interval"
preferred_interval_ms = 60000
"#,
        )
        .expect("valid manifest");
        let summary = format_permission_consent_text(&manifest);
        assert!(summary.contains("com.example.weather"));
        assert!(summary.contains("Example Studio"));
        assert!(summary.contains("讀取網路傳輸速度"));
        assert!(summary.contains("api.open-meteo.com"));
        assert!(summary.contains("專屬的資料夾"));
        assert!(summary.contains("把文字複製到剪貼簿"));
    }

    /// 手動預覽：在螢幕上顯示啟動器輸入框約 4 秒（填入一個會被拒絕的路徑並按「加入」，顯示錯誤
    /// 原因），供截圖檢查配色。設定 `DESKKIT_PREVIEW_LIGHT=1` 時為淺色。
    /// `cargo test -p deskkit-desktop launch_dialog_preview -- --ignored`
    #[test]
    #[ignore = "會在螢幕上顯示輸入框"]
    fn launch_dialog_preview() {
        use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetDlgItem, PostMessageW};
        let dark = std::env::var_os("DESKKIT_PREVIEW_LIGHT").is_none();
        let driver = std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(800));
            // SAFETY: 以類別名稱找到本測試開啟的輸入框，只設定文字與投遞訊息（跨執行緒安全）。
            unsafe {
                let Ok(dialog) = FindWindowW(NOTE_DIALOG_CLASS, PCWSTR::null()) else {
                    return;
                };
                if let Ok(edit) = GetDlgItem(Some(dialog), i32::try_from(ID_EDIT_NOTE).unwrap_or(0))
                {
                    let _ = SetWindowTextW(edit, w!(r"D:\Tools\setup.bat"));
                }
                let _ = PostMessageW(Some(dialog), WM_COMMAND, WPARAM(ID_BTN_OK), LPARAM(0));
                std::thread::sleep(std::time::Duration::from_millis(4_000));
                let _ = PostMessageW(Some(dialog), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        });
        let validator: LaunchValidator =
            std::sync::Arc::new(|_| Err(deskkit_common::ui_copy::LAUNCHER_ERR_SCRIPT.to_string()));
        assert!(show_launch_target_dialog(dark, validator).is_none());
        assert!(driver.join().is_ok());
    }
}
