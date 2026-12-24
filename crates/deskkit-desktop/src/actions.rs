//! 受權限控管之宿主系統動作與非常駐標準控制項輸入視窗（剪貼簿、鎖定螢幕、工作管理員、便條輸入框）。
//!
//! 嚴格遵守 `ENGINEERING_STANDARDS.md` 第 4.4 節：
//! - 便條文字輸入框採 Windows 標準 Win32 `EDIT` 控制項，完整支援中文 IME/TSF、游標選取與螢幕閱讀器；
//! - **按需啟動、送出或取消即銷毀（用完即關）**，零常駐記憶體開銷。

#![allow(unsafe_code)]

use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;

use windows::Win32::Foundation::{
    COLORREF, GlobalFree, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateRoundRectRgn,
    CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_GUI_FONT, DEFAULT_PITCH, DT_CENTER, DT_END_ELLIPSIS,
    DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FF_DONTCARE, FW_NORMAL,
    FW_SEMIBOLD, FillRect, FrameRect, GetStockObject, HFONT, InvalidateRect, MapWindowPoints,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, SelectClipRgn, SelectObject, SetBkMode, SetTextColor,
    SetWindowRgn, TRANSPARENT,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_OWNERDRAW, CallWindowProcW, CreateWindowExW, DefWindowProcW,
    DestroyWindow, DispatchMessageW, ES_AUTOHSCROLL, GWLP_USERDATA, GWLP_WNDPROC, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    KillTimer, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MSG, MessageBoxW,
    RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNORMAL, SendMessageW, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage,
    WM_CLOSE, WM_COMMAND, WM_DRAWITEM, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE,
    WM_PAINT, WM_SETFONT, WM_TIMER, WNDCLASSEXW, WNDPROC, WS_CHILD, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUPWINDOW, WS_TABSTOP, WS_VISIBLE,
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
/// 自繪標題列的圓形關閉鈕（✕）：點擊即關閉輸入框。
const ID_BTN_CLOSE: usize = 2005;
/// `WM_CTLCOLORSTATIC`：靜態文字控制項繪製前向父視窗詢問顏色。
const WM_CTLCOLOREDIT: u32 = 0x0133;
const WM_CTLCOLORBTN: u32 = 0x0135;
const WM_CTLCOLORSTATIC: u32 = 0x0138;
const WM_ERASEBKGND: u32 = 0x0014;
/// `EN_CHANGE`：輸入框的文字改變（`WM_COMMAND` 的高位字）。
const EN_CHANGE: usize = 0x0300;
/// 輸入框下方錯誤原因的文字色（專案 danger 色 `#FF3B30`，`COLORREF` 為 `0x00BBGGRR`）。
const ERROR_TEXT_BGR: u32 = 0x0030_3BFF;
/// 淺色模式面板配色（對應 `deskkit-render` 主題：表面 0.985/0.988/0.995、文字 0.88 黑，`0x00BBGGRR`）。
const PANEL_LIGHT_BGR: u32 = 0x00FE_FCFB;
const EDIT_LIGHT_BGR: u32 = 0x00FF_FFFF;
const TEXT_LIGHT_BGR: u32 = 0x001E_1E1E;
/// 深色模式面板配色（對應主題：表面 0.11/0.114/0.128、輸入框底加亮、文字 0.96 白）。
const DARK_WINDOW_BGR: u32 = 0x0021_1D1C;
const DARK_EDIT_BGR: u32 = 0x0032_2E2D;
const DARK_TEXT_BGR: u32 = 0x00F7_F5F5;
const DARK_GRAY_BGR: u32 = 0x00A0_A0A0;
const DARK_ERROR_BGR: u32 = 0x0061_69FF;
/// 強調色按鈕（淺色 `#007AFF`、深色 `#0A84FF`）：Hover 加亮 15%、Pressed 加深 15%。
const ACCENT_LIGHT_BGR: u32 = 0x00FF_7A00;
const ACCENT_LIGHT_HOVER_BGR: u32 = 0x00FF_8E26;
const ACCENT_LIGHT_PRESSED_BGR: u32 = 0x00D9_6800;
const ACCENT_DARK_BGR: u32 = 0x00FF_840A;
const ACCENT_DARK_HOVER_BGR: u32 = 0x00FF_962F;
const ACCENT_DARK_PRESSED_BGR: u32 = 0x00D9_7009;
/// 次要按鈕配色（專案 `button_bg`：淺色為深灰 12% 疊加表面色、深色為白 12%／20%／30% 疊加表面色）。
const BUTTON_LIGHT_BGR: u32 = 0x00EF_ECEB;
const BUTTON_LIGHT_HOVER_BGR: u32 = 0x00E2_DEDE;
const BUTTON_LIGHT_PRESSED_BGR: u32 = 0x00D6_D1D0;
const BUTTON_DARK_BGR: u32 = 0x003C_3837;
const BUTTON_DARK_HOVER_BGR: u32 = 0x004E_4A49;
const BUTTON_DARK_PRESSED_BGR: u32 = 0x0064_6160;
/// 輸入框髮絲邊框（1 DIP）：`surface_border` 白 α=0.82（淺）／0.18（深）疊加面板色
/// （對應 `DESIGN_SYSTEM.md`，`0x00BBGGRR`）。
const BORDER_LIGHT_BGR: u32 = 0x00FF_FFFE;
const BORDER_DARK_BGR: u32 = 0x0049_4645;
/// 對話框視窗圓角半徑（DIP，與管理中心面板一致）。
const DIALOG_CORNER_RADIUS_DIP: i32 = 16;
/// 按鈕圓角半徑（DIP）。
const BUTTON_CORNER_RADIUS_DIP: i32 = 8;
/// `WM_MOUSELEAVE`（Hover 追蹤）：windows crate 僅在 `Win32_UI_Controls` 提供此常值，在此本地定義。
const WM_MOUSELEAVE_LOCAL: u32 = 675;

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

    // SAFETY: 依 Windows Clipboard 規範配置 `GMEM_MOVEABLE`；`SetClipboardData` 成功後由系統接管所有權，
    // 失敗時（含 `GlobalLock` 失敗）仍由本函式擁有，以 `GlobalFree` 歸還。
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
            let _ = GlobalFree(Some(hmem));
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast::<u16>(), wide.len());
        let _ = GlobalUnlock(hmem);

        let ok = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))).is_ok();
        let _ = CloseClipboard();
        if !ok {
            // SetClipboardData 失敗時系統未接管，仍由應用端擁有，需自行釋放。
            let _ = GlobalFree(Some(hmem));
        }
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
    /// 深色模式的筆刷（淺色模式為 `None`，改用 [`LightBrushes`]）
    dark: Option<DarkBrushes>,
    /// 淺色模式的面板筆刷（深色模式為 `None`）
    light: Option<LightBrushes>,
    /// 自繪按鈕狀態（建立順序；對話框銷毀後釋放，見 [`create_dialog_button`]）
    buttons: Vec<*mut ButtonPaint>,
    /// 自繪標題列的字型（建立視窗後依 DPI 建立；預設空控制代碼，輸入框銷毀時一併釋放）
    title_font: HFONT,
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

/// 淺色模式的面板筆刷（與 [`DarkBrushes`] 相對；輸入框銷毀時釋放）。
struct LightBrushes {
    window: windows::Win32::Graphics::Gdi::HBRUSH,
    edit: windows::Win32::Graphics::Gdi::HBRUSH,
}

impl LightBrushes {
    fn new() -> Option<Self> {
        // SAFETY: 建立兩個 GDI 實心筆刷；任何一個失敗時釋放另一個。所有權歸本結構，於 `Drop` 釋放。
        unsafe {
            let window = CreateSolidBrush(COLORREF(PANEL_LIGHT_BGR));
            let edit = CreateSolidBrush(COLORREF(EDIT_LIGHT_BGR));
            if window.is_invalid() || edit.is_invalid() {
                for brush in [window, edit] {
                    if !brush.is_invalid() {
                        let _ = DeleteObject(brush.into());
                    }
                }
                return None;
            }
            Some(Self { window, edit })
        }
    }
}

impl Drop for LightBrushes {
    fn drop(&mut self) {
        // SAFETY: 兩個筆刷由 `new` 建立且只在這裡釋放；輸入框視窗已先銷毀，不再使用它們。
        unsafe {
            let _ = DeleteObject(self.window.into());
            let _ = DeleteObject(self.edit.into());
        }
    }
}

/// `DRAWITEMSTRUCT` 的本地版面鏡像：windows crate 只在 `Win32_UI_Controls` 功能下提供原結構，
/// 此處以相同欄位順序宣告（x64 對齊由 `repr(C)` 處理），僅供解析 `WM_DRAWITEM`。
#[repr(C)]
struct RawDrawItemStruct {
    ctl_type: u32,
    ctl_id: u32,
    item_id: u32,
    item_action: u32,
    item_state: u32,
    hwnd_item: HWND,
    h_dc: windows::Win32::Graphics::Gdi::HDC,
    rc_item: RECT,
    item_data: usize,
}

/// 自繪按鈕的繪製與互動狀態（Hover／Pressed 由按鈕子視窗程序追蹤；與對話框同生命期）。
struct ButtonPaint {
    /// 按鈕控制項 ID（對照 `WM_DRAWITEM` 的 `CtlID`）
    ctrl_id: usize,
    /// 強調色樣式（確定鈕）或次要樣式（取消、選擇檔案、選擇資料夾）
    accent: bool,
    hovered: bool,
    pressed: bool,
    /// 按鈕文字（UTF-16，以 0 結尾）
    text_w: Vec<u16>,
    /// 按鈕文字字型（由對話框擁有，此處僅借用；對話框銷毀前不釋放）
    font: HFONT,
    /// 按鈕圓角半徑（像素）
    radius: i32,
    /// 子視窗程序替換前的原始程序（轉發訊息用）
    orig_proc: WNDPROC,
}

/// 按鈕子視窗程序：追蹤 Hover／Pressed 並要求重繪，其餘訊息轉發給原始程序。
///
/// # Safety
/// `hwnd` 必須是已建立、且 `GWLP_USERDATA` 存放有效 [`ButtonPaint`] 指標的按鈕。
unsafe extern "system" fn button_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 由呼叫端保證 `hwnd` 有效；`msg` 等參數由系統傳入。
    unsafe {
        let paint_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ButtonPaint;
        if paint_ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let paint = &mut *paint_ptr;
        match msg {
            WM_MOUSEMOVE if !paint.hovered => {
                paint.hovered = true;
                let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                    cbSize: u32::try_from(std::mem::size_of::<TRACKMOUSEEVENT>()).unwrap_or(0),
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                });
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            WM_MOUSELEAVE_LOCAL if paint.hovered => {
                paint.hovered = false;
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            WM_LBUTTONDOWN if !paint.pressed => {
                paint.pressed = true;
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            WM_LBUTTONUP if paint.pressed => {
                paint.pressed = false;
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            _ => {}
        }
        CallWindowProcW(paint.orig_proc, hwnd, msg, wparam, lparam)
    }
}

/// 處理 `WM_DRAWITEM`：以專案配色繪製自繪按鈕（圓角填滿＋置中文字）。已處理時回傳 `true`。
///
/// # Safety
/// `lparam` 必須是父視窗收到的 `WM_DRAWITEM` 的 `DRAWITEMSTRUCT` 指標；`state.buttons` 中的
/// 每個指標必須有效（與對話框同生命期）。
unsafe fn draw_owner_button(state: &mut NoteDialogState, lparam: LPARAM) -> bool {
    // SAFETY: 由呼叫端保證 `lparam` 非空且指向完整的 `DRAWITEMSTRUCT`；欄位版面與 SDK 相符。
    let dis_ptr = lparam.0 as *const RawDrawItemStruct;
    if dis_ptr.is_null() {
        return false;
    }
    // SAFETY: 上一行已確認非空；結構內容由系統填妥。
    let dis = unsafe { &*dis_ptr };
    let ctrl_id = usize::try_from(dis.ctl_id).unwrap_or(usize::MAX);
    let Some(idx) = state.buttons.iter().position(|entry| {
        // SAFETY: `state.buttons` 的每個元素都是建立時 `Box::into_raw` 的指標。
        !entry.is_null() && unsafe { (*(*entry)).ctrl_id } == ctrl_id
    }) else {
        return false;
    };
    // SAFETY: `idx` 來自 `state.buttons`；指標有效。
    let paint = unsafe { &mut *state.buttons[idx] };
    let dark = state.dark.is_some();
    let (bg, fg) = if paint.accent {
        let base = if dark {
            ACCENT_DARK_BGR
        } else {
            ACCENT_LIGHT_BGR
        };
        let hover = if dark {
            ACCENT_DARK_HOVER_BGR
        } else {
            ACCENT_LIGHT_HOVER_BGR
        };
        let pressed = if dark {
            ACCENT_DARK_PRESSED_BGR
        } else {
            ACCENT_LIGHT_PRESSED_BGR
        };
        let bg = if paint.pressed {
            pressed
        } else if paint.hovered {
            hover
        } else {
            base
        };
        (bg, 0x00FF_FFFF)
    } else {
        let base = if dark {
            BUTTON_DARK_BGR
        } else {
            BUTTON_LIGHT_BGR
        };
        let hover = if dark {
            BUTTON_DARK_HOVER_BGR
        } else {
            BUTTON_LIGHT_HOVER_BGR
        };
        let pressed = if dark {
            BUTTON_DARK_PRESSED_BGR
        } else {
            BUTTON_LIGHT_PRESSED_BGR
        };
        let bg = if paint.pressed {
            pressed
        } else if paint.hovered {
            hover
        } else {
            base
        };
        (bg, if dark { DARK_TEXT_BGR } else { TEXT_LIGHT_BGR })
    };
    let hdc = dis.h_dc;
    let mut rc = dis.rc_item;
    let radius = paint.radius.max(2);
    // SAFETY: 圓角裁切後填滿背景，再還原裁切並釋放路徑與筆刷；`hdc` 由系統傳入、繪製期間有效。
    let region =
        unsafe { CreateRoundRectRgn(rc.left, rc.top, rc.right + 1, rc.bottom + 1, radius, radius) };
    let clipped = !region.is_invalid();
    if clipped {
        let _ = unsafe { SelectClipRgn(hdc, Some(region)) };
    }
    let brush = unsafe { CreateSolidBrush(COLORREF(bg)) };
    if !brush.is_invalid() {
        let _ = unsafe { FillRect(hdc, &raw const rc, brush) };
        let _ = unsafe { DeleteObject(brush.into()) };
    }
    if clipped {
        let _ = unsafe { SelectClipRgn(hdc, None) };
        let _ = unsafe { DeleteObject(region.into()) };
    }
    let _ = unsafe { SetTextColor(hdc, COLORREF(fg)) };
    let _ = unsafe { SetBkMode(hdc, TRANSPARENT) };
    let old_font = unsafe { SelectObject(hdc, paint.font.into()) };
    let mut text = paint.text_w.clone();
    let _ = unsafe {
        DrawTextW(
            hdc,
            &mut text,
            &raw mut rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        )
    };
    let _ = unsafe { SelectObject(hdc, old_font) };
    true
}

/// 將 `SetWindowLongPtrW` 回傳的原始視窗程序指標轉回 [`WNDPROC`]。
///
/// # Safety
/// 由呼叫端保證 `prev` 為有效的視窗程序指標或 0。
unsafe fn wndproc_from_raw(prev: isize) -> WNDPROC {
    if prev == 0 {
        None
    } else {
        // SAFETY: 函式指標與 `isize` 同寬；來源為 `SetWindowLongPtrW` 的傳回值。
        Some(unsafe {
            std::mem::transmute::<
                isize,
                unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
            >(prev)
        })
    }
}

/// 建立自繪按鈕（圓角、Hover／Pressed 回饋、專案配色）：建立控制項、掛上子視窗程序、
/// 登記 [`ButtonPaint`] 狀態。位置與大小由呼叫端以像素傳入。
///
/// # Safety
/// `parent` 必須是有效的父視窗；`state` 必須與對話框同生命期。
#[allow(clippy::too_many_arguments)]
unsafe fn create_dialog_button(
    parent: HWND,
    hinstance: HINSTANCE,
    id: usize,
    label: &str,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    radius: i32,
    font: HFONT,
    accent: bool,
    default: bool,
    state: &mut NoteDialogState,
) -> Option<HWND> {
    let label_w = HSTRING::from(label);
    let button_style = WS_CHILD
        | WS_VISIBLE
        | WS_TABSTOP
        | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
            u32::try_from(BS_OWNERDRAW).unwrap_or(11)
                | if default {
                    u32::try_from(BS_DEFPUSHBUTTON).unwrap_or(1)
                } else {
                    0
                },
        );
    // SAFETY: 由呼叫端保證 `parent`、`hinstance` 有效；建立失敗時回傳 `None`。
    let btn = unsafe {
        CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            PCWSTR(label_w.as_ptr()),
            button_style,
            x,
            y,
            width,
            height,
            Some(parent),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(
                id as *mut c_void,
            )),
            Some(hinstance),
            None,
        )
        .ok()?
    };
    // SAFETY: `btn` 為剛建立的控制項；`font` 由對話框擁有，於對話框銷毀前不釋放。
    unsafe {
        let _ = SendMessageW(
            btn,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
    let mut text_w: Vec<u16> = label.encode_utf16().collect();
    text_w.push(0);
    // SAFETY: 替換按鈕的視窗程序以追蹤 Hover／Pressed；原程序存入狀態供轉發。
    let prev = unsafe {
        SetWindowLongPtrW(
            btn,
            GWLP_WNDPROC,
            (button_subclass_proc as *const c_void) as isize,
        )
    };
    // SAFETY: `prev` 為上一個視窗程序的合法指標；`Box` 的堆上記憶體由對話框釋放。
    let boxed = unsafe {
        Box::new(ButtonPaint {
            ctrl_id: id,
            accent,
            hovered: false,
            pressed: false,
            text_w,
            font,
            radius,
            orig_proc: wndproc_from_raw(prev),
        })
    };
    // SAFETY: `Box::into_raw` 的指標存入按鈕的 `GWLP_USERDATA` 與 `state.buttons`，
    // 由對話框於銷毀後釋放。
    let ptr = Box::into_raw(boxed);
    unsafe {
        SetWindowLongPtrW(btn, GWLP_USERDATA, ptr as isize);
    }
    state.buttons.push(ptr);
    Some(btn)
}

/// uxtheme.dll 以序號匯出、未列入 SDK 的深色模式入口（記事本、檔案總管與許多 Win32 App 都以
/// 同樣方式使用）：`SetPreferredAppMode`（序號 135）決定行程是否允許深色控制項，
/// `AllowDarkModeForWindow`（序號 133）讓單一控制項採用深色主題。
///
/// - 只在 [`DARK_MODE_ORDINAL_BUILDS`] 範圍內的 Windows 組建上使用，其餘一律不呼叫（按鈕維持淺色）；
/// - 執行期以 `GetProcAddress` 解析，找不到時同樣不呼叫；
/// - C++ `bool` 參數與回傳值以 `u8` 宣告，不把任意位元組當成 Rust `bool`；
/// - `SetPreferredAppMode` 是整個行程的設定：只在深色輸入框開著時設為 `AllowDark`，關閉時還原
///   （[`DarkAppModeScope`]），宿主其他選單的外觀不受影響。
type SetPreferredAppModeFn = unsafe extern "system" fn(mode: i32) -> i32;
type AllowDarkModeForWindowFn = unsafe extern "system" fn(hwnd: *mut c_void, allow: u8) -> u8;

/// 已驗證序號入口的 Windows 組建範圍（Windows 11 21H2 的 22000 起；開發機實測 26300）。
const DARK_MODE_ORDINAL_BUILDS: std::ops::Range<u32> = 22_000..27_000;
/// `PreferredAppMode::Default`。
const APP_MODE_DEFAULT: i32 = 0;
/// `PreferredAppMode::AllowDark`：只有自行要求深色的視窗才使用深色主題。
const APP_MODE_ALLOW_DARK: i32 = 1;
/// `PreferredAppMode` 的最大值（`Max` 之前的 `ForceLight`）。
const APP_MODE_MAX: i32 = 3;

/// 解析好的兩個入口。
#[derive(Clone, Copy)]
struct DarkModeApi {
    set_mode: SetPreferredAppModeFn,
    allow: AllowDarkModeForWindowFn,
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
            Some(DarkModeApi {
                set_mode: std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    SetPreferredAppModeFn,
                >(set_mode),
                allow: std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    AllowDarkModeForWindowFn,
                >(allow),
            })
        }
    })
}

/// 深色輸入框開著期間讓行程允許深色控制項；最後一個輸入框銷毀後還原成先前的設定。
/// 輸入框可能同時在不同執行緒上開著（卡片與管理中心各一個），所以計數，不能各自還原。
struct DarkAppModeScope {
    api: DarkModeApi,
}

/// 開著的深色輸入框數，以及第一個開啟前的 `PreferredAppMode`。
static DARK_APP_MODE: std::sync::Mutex<(u32, i32)> = std::sync::Mutex::new((0, APP_MODE_DEFAULT));

/// 開始使用：第一個時才需要改設定。
const fn dark_scope_enter(state: &mut (u32, i32)) -> bool {
    state.0 += 1;
    state.0 == 1
}

/// 結束使用：最後一個時回傳要還原的設定。
fn dark_scope_leave(state: &mut (u32, i32)) -> Option<i32> {
    state.0 = state.0.saturating_sub(1);
    (state.0 == 0).then(|| {
        if (APP_MODE_DEFAULT..=APP_MODE_MAX).contains(&state.1) {
            state.1
        } else {
            APP_MODE_DEFAULT
        }
    })
}

impl DarkAppModeScope {
    fn enter() -> Option<Self> {
        let api = dark_mode_api()?;
        let mut state = DARK_APP_MODE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if dark_scope_enter(&mut state) {
            // SAFETY: 入口於已驗證的組建範圍內解析；參數為 `PreferredAppMode` 的合法值。
            state.1 = unsafe { (api.set_mode)(APP_MODE_ALLOW_DARK) };
        }
        Some(Self { api })
    }
}

impl Drop for DarkAppModeScope {
    fn drop(&mut self) {
        let mut state = DARK_APP_MODE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(restore) = dark_scope_leave(&mut state) {
            // SAFETY: 同 `enter`；還原成合法的 `PreferredAppMode` 值。
            unsafe {
                let _ = (self.api.set_mode)(restore);
            }
        }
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

/// 輸入框的文字；`placeholder` 為輸入框空白時的提示（空字串＝不提示）。
pub(crate) struct DialogText<'a> {
    pub title: &'a str,
    pub initial: &'a str,
    pub confirm: &'a str,
    pub cancel: &'a str,
    pub placeholder: &'a str,
}

impl DialogText<'static> {
    /// 新增待辦（便條卡面「+」）。
    pub(crate) const NOTE: Self = Self {
        title: deskkit_common::ui_copy::NOTE_ADD_TITLE,
        initial: "",
        confirm: deskkit_common::ui_copy::NOTE_ADD_CONFIRM,
        cancel: deskkit_common::ui_copy::NOTE_ADD_CANCEL,
        placeholder: deskkit_common::ui_copy::NOTE_ADD_PLACEHOLDER,
    };

    /// 加入啟動器：貼上網址或路徑，或以「選擇檔案…」「選擇資料夾…」挑選（選到的完整路徑填入輸入框，
    /// 使用者仍可加上「名稱 | 」再送出）。按「加入」後以 [`LaunchValidator`] 在背景執行緒驗證
    /// （含檔案系統與捷徑檢查，不卡住介面）；不通過時輸入框留著、保留輸入的文字，並在下方說明原因。
    pub(crate) const LAUNCHER: Self = Self {
        title: deskkit_common::ui_copy::LAUNCHER_ADD_TITLE,
        initial: "",
        confirm: deskkit_common::ui_copy::LAUNCHER_ADD_CONFIRM,
        cancel: deskkit_common::ui_copy::LAUNCHER_ADD_CANCEL,
        placeholder: deskkit_common::ui_copy::LAUNCHER_ADD_PLACEHOLDER,
    };
}

impl<'a> DialogText<'a> {
    pub(crate) const fn plain(title: &'a str, initial: &'a str, confirm: &'a str) -> Self {
        Self {
            title,
            initial,
            confirm,
            cancel: deskkit_common::ui_copy::LABEL_CANCEL,
            placeholder: "",
        }
    }
}

/// 輸入框由誰顯示。
#[derive(Clone, Copy)]
pub(crate) enum DialogPlace<'a> {
    /// 在 UI 執行緒上，以這個視窗為擁有者並在期間停用它（0 = 沒有擁有者）
    Owned(isize),
    /// 在專用執行緒上（[`crate::text_dialog`]）：只置中在這個視窗上，不影響它
    OwnThread {
        center_on: isize,
        link: &'a crate::text_dialog::DialogLink,
    },
}

/// 管理中心的文字輸入框（DPI 感知、預填文字、自訂送出按鈕、深色模式）：以 `owner_hwnd` 為擁有者，
/// 送出或取消後立即銷毀。會等到使用者完成才返回，期間由管理中心以計時器推進桌面；桌面卡片與系統匣
/// 一律改用 [`crate::text_dialog::open_text_dialog`]。
#[must_use]
pub fn show_text_input_dialog(
    owner_hwnd: isize,
    title: &str,
    initial_text: &str,
    confirm_label: &str,
    dark_mode: bool,
) -> Option<String> {
    text_input_dialog_impl(
        DialogPlace::Owned(owner_hwnd),
        &DialogText::plain(title, initial_text, confirm_label),
        dark_mode,
        None,
    )
}

/// 文字輸入框本體；`launch` 有值時為啟動器輸入框（選擇檔案／資料夾按鈕、背景驗證與輸入框下方的原因文字）。
#[allow(clippy::too_many_lines)]
pub(crate) fn text_input_dialog_impl(
    place: DialogPlace<'_>,
    text: &DialogText<'_>,
    dark_mode: bool,
    launch: Option<LaunchValidator>,
) -> Option<String> {
    use deskkit_common::ui_copy;
    const EM_SETSEL: u32 = 0x00B1;
    let DialogText {
        title,
        initial: initial_text,
        confirm: confirm_label,
        cancel: cancel_label,
        placeholder,
    } = *text;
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
            light: if dark_mode { None } else { LightBrushes::new() },
            buttons: Vec::new(),
            title_font: HFONT::default(),
            launch: launch.map(|validator| LaunchDialogState {
                validator,
                error_hwnd: HWND::default(),
                ok_hwnd: HWND::default(),
                pending: None,
                alert: false,
            }),
        });
        let state_ptr = Box::into_raw(state);

        let as_window = |hwnd: isize| (hwnd != 0).then_some(HWND(hwnd as *mut c_void));
        let (owner, anchor, link) = match place {
            DialogPlace::Owned(hwnd) => (as_window(hwnd), as_window(hwnd), None),
            DialogPlace::OwnThread { center_on, link } => (None, as_window(center_on), Some(link)),
        };
        let title_w = HSTRING::from(title);

        let hwnd = match CreateWindowExW(
            // 沒有擁有者時會多一個工作列按鈕：專用執行緒上的輸入框一律在最上層，不需要
            if link.is_some() {
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW
            } else {
                WS_EX_TOPMOST
            },
            NOTE_DIALOG_CLASS,
            PCWSTR(title_w.as_ptr()),
            WS_POPUPWINDOW,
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

        // 啟動器輸入框較寬、多一行原因文字與兩顆選擇按鈕；無標準標題列，頂部為 44 DIP 自繪標題區
        let dlg_w = scale(if is_launch { 470 } else { 420 });
        let dlg_h = scale(if is_launch { 164 } else { 144 });
        let edit_w = if is_launch { 422 } else { 372 };
        let buttons_y = if is_launch { 116 } else { 96 };
        let (ok_x, ok_width, cancel_x, cancel_w_dip) = if is_launch {
            (262, 88, 358, 80)
        } else {
            (194, 98, 300, 88)
        };
        let (x, y) = if let Some(owner_h) = anchor {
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
        // 圓角視窗區域（與管理中心面板一致的 16 DIP 圓角；GDI 裁切，子控制項不受影響）
        let corner = scale(DIALOG_CORNER_RADIUS_DIP);
        let region = CreateRoundRectRgn(0, 0, dlg_w + 1, dlg_h + 1, corner, corner);
        if !region.is_invalid() {
            let _ = SetWindowRgn(hwnd, Some(region), true);
        }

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
        // 自繪按鈕使用與輸入框相同的字型（系統預設字型不於清理時釋放）
        let button_font = if custom_font.0.is_null() {
            HFONT(GetStockObject(DEFAULT_GUI_FONT).0)
        } else {
            custom_font
        };

        // 自繪標題列字型：Segoe UI semi-bold 15 DIP（`WM_PAINT` 使用；輸入框銷毀時一併釋放）
        let title_font = CreateFontW(
            -scale(15),
            0,
            0,
            0,
            i32::try_from(FW_SEMIBOLD.0).unwrap_or(600),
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
        (*state_ptr).title_font = title_font;

        // 扁平輸入框：無系統凹陷邊（`WS_EX_CLIENTEDGE`）與系統框線（`WS_BORDER`），
        // 1 DIP 髮絲邊框由對話框 `WM_PAINT` 繪製（見 `draw_dialog_chrome`）
        if let Ok(edit) = CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE::default(),
            w!("EDIT"),
            PCWSTR::null(),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    u32::try_from(ES_AUTOHSCROLL).unwrap_or(0),
                ),
            scale(16),
            scale(52),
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
            if !placeholder.is_empty() {
                let cue = HSTRING::from(placeholder);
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
                scale(88),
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
                let _ = create_dialog_button(
                    hwnd,
                    hinstance.into(),
                    id,
                    label,
                    scale(x),
                    scale(buttons_y),
                    scale(width),
                    scale(32),
                    scale(BUTTON_CORNER_RADIUS_DIP),
                    button_font,
                    false,
                    false,
                    &mut *state_ptr,
                );
            }
        }
        if let Some(ok_btn) = create_dialog_button(
            hwnd,
            hinstance.into(),
            ID_BTN_OK,
            confirm_label,
            scale(ok_x),
            scale(buttons_y),
            scale(ok_width),
            scale(32),
            scale(BUTTON_CORNER_RADIUS_DIP),
            button_font,
            true,
            true,
            &mut *state_ptr,
        ) {
            if let Some(extra) = (*state_ptr).launch.as_mut() {
                extra.ok_hwnd = ok_btn;
            }
        }

        let _ = create_dialog_button(
            hwnd,
            hinstance.into(),
            ID_BTN_CANCEL,
            cancel_label,
            scale(cancel_x),
            scale(buttons_y),
            scale(cancel_w_dip),
            scale(32),
            scale(BUTTON_CORNER_RADIUS_DIP),
            button_font,
            false,
            false,
            &mut *state_ptr,
        );

        // 自繪標題列的圓形關閉鈕（✕）：與其他按鈕同款式樣，點擊即關閉輸入框（替代標準標題列的 ✕）
        let _ = create_dialog_button(
            hwnd,
            hinstance.into(),
            ID_BTN_CLOSE,
            "✕",
            dlg_w - scale(16) - scale(30),
            scale(7),
            scale(30),
            scale(30),
            scale(15),
            button_font,
            false,
            false,
            &mut *state_ptr,
        );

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

        if let Some(link) = link {
            link.opened(hwnd);
        }
        let mut msg = MSG::default();
        let mut last_focus = GetFocus();
        while !(*state_ptr).done && GetMessageW(&raw mut msg, None, 0, 0).as_bool() {
            if !dialog_key(hwnd, (*state_ptr).edit_hwnd, &msg) {
                let _ = TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }
            // 焦點改變時重繪輸入框髮絲邊框（取得焦點＝強調色框、失去焦點＝surface_border）
            let focus = GetFocus();
            if focus != last_focus {
                last_focus = focus;
                let edit = (*state_ptr).edit_hwnd;
                let mut erc = RECT::default();
                if !edit.0.is_null() && GetWindowRect(edit, &raw mut erc).is_ok() {
                    // 輸入框兩對角轉至父視窗客戶座標（螢幕座標＝`None` 來源）；髮絲框擴張一圈 1 DIP
                    let mut pts = [
                        POINT {
                            x: erc.left,
                            y: erc.top,
                        },
                        POINT {
                            x: erc.right,
                            y: erc.bottom,
                        },
                    ];
                    let _ = MapWindowPoints(None, Some(hwnd), &mut pts);
                    let crec = RECT {
                        left: pts[0].x - 1,
                        top: pts[0].y - 1,
                        right: pts[1].x + 1,
                        bottom: pts[1].y + 1,
                    };
                    let _ = InvalidateRect(Some(hwnd), Some(&raw const crec), false);
                }
            }
        }

        if let Some(link) = link {
            link.closing();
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
        // 釋放自繪按鈕狀態（按鈕已隨視窗銷毀；字型於下方釋放）
        let title_font = (*state_ptr).title_font;
        for ptr in std::mem::take(&mut (*state_ptr).buttons) {
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
            }
        }
        if !custom_font.0.is_null() {
            let _ = DeleteObject(custom_font.into());
        }
        if !title_font.0.is_null() {
            let _ = DeleteObject(title_font.into());
        }
        // 也釋放深色／淺色模式的筆刷（視窗已銷毀）
        drop(Box::from_raw(state_ptr));
        result
    }
}

/// 輸入框的鍵盤操作（與系統對話框一致）：Enter 按下焦點所在的按鈕（焦點在輸入框時為「加入」）、
/// Esc 取消，Tab／Shift+Tab 與方向鍵由 `IsDialogMessageW` 在控制項間移動焦點。已處理時回傳 `true`。
/// IME 組字中（注音／倉頡）時 Enter／Esc 交還標準處理，讓 IME 先完成組字。
///
/// # Safety
/// `dialog` 必須是有效的輸入框視窗，`msg` 為剛由 `GetMessageW` 取得的訊息。
unsafe fn dialog_key(dialog: HWND, edit: HWND, msg: &MSG) -> bool {
    use windows::Win32::UI::Input::Ime::{
        GCS_COMPSTR, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{GetDlgCtrlID, IsChild, IsDialogMessageW};
    const WM_KEYDOWN: u32 = 0x0100;
    const VK_RETURN: usize = 0x0D;
    const VK_ESCAPE: usize = 0x1B;
    // SAFETY: 由呼叫端保證視窗有效；只查詢焦點與控制項識別碼並送出 `WM_COMMAND`；
    // `himc` 由 `ImmGetContext` 取得並在同區塊以 `ImmReleaseContext` 釋放配對。
    unsafe {
        let ours = msg.hwnd == dialog || IsChild(dialog, msg.hwnd).as_bool();
        if !ours {
            return false;
        }
        // IME 組字中（注音／倉頡）：Enter／Esc 是組字確認／取消鍵，攔截會使 EDIT
        // 不轉金鑰給 IME（跳過 ImmGenerateMessage），組字字元來不及提交到輸入欄；
        // 此時交還標準處理（TranslateMessage＋DispatchMessage → EDIT → IME）。
        let composing = if msg.message == WM_KEYDOWN
            && (msg.wParam.0 == VK_RETURN || msg.wParam.0 == VK_ESCAPE)
        {
            let himc = ImmGetContext(edit);
            let valid = !himc.is_invalid();
            let composing = valid && ImmGetCompositionStringW(himc, GCS_COMPSTR, None, 0) > 0;
            if valid {
                let _ = ImmReleaseContext(edit, himc);
            }
            composing
        } else {
            false
        };
        if msg.message == WM_KEYDOWN && msg.wParam.0 == VK_RETURN {
            if composing {
                return false;
            }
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
            if composing {
                return false;
            }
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
    // SAFETY: 所有指標均先檢查非空並與 `text_input_dialog_impl` 生命週期一致。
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
                    let brush = state
                        .dark
                        .as_ref()
                        .map(|dark| dark.window)
                        .or_else(|| state.light.as_ref().map(|light| light.window));
                    if let Some(brush) = brush {
                        let mut rc = RECT::default();
                        let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(
                            hwnd,
                            &raw mut rc,
                        );
                        let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut c_void);
                        let _ = windows::Win32::Graphics::Gdi::FillRect(hdc, &raw const rc, brush);
                        return LRESULT(1);
                    }
                }
                WM_DRAWITEM => {
                    if draw_owner_button(state, lparam) {
                        return LRESULT(0);
                    }
                }
                WM_PAINT => {
                    if draw_dialog_chrome(hwnd, state) {
                        return LRESULT(0);
                    }
                }
                WM_COMMAND => {
                    if let Some(result) = handle_dialog_command(hwnd, state, wparam) {
                        return result;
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

/// 對話框的自繪裝飾：標題文字（頂部自繪標題區，無標準標題列）與輸入框 1 DIP 髮絲邊框
/// （取得焦點＝強調色框、失去焦點＝`surface_border`）。由 [`note_dialog_wnd_proc`] 的
/// `WM_PAINT` 呼叫；視窗背景已由 `WM_ERASEBKGND` 以面板筆刷填滿。
///
/// # Safety
/// `hwnd` 必須是有效的輸入框視窗；`state` 必須與對話框同生命期。
unsafe fn draw_dialog_chrome(hwnd: HWND, state: &NoteDialogState) -> bool {
    // SAFETY: `BeginPaint`／`EndPaint` 成對取得並驗證更新區域；GDI 選入物件於繪製後還原、筆刷用畢釋放。
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &raw mut ps);
        let dark = state.dark.is_some();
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
        // 標題文字：Segoe UI semi-bold、置於頂部標題區；文字取自視窗名稱
        //（`CreateWindowExW` 仍保留名稱，即使沒有標準標題列）
        if !state.title_font.0.is_null() {
            let len = GetWindowTextLengthW(hwnd);
            if len > 0 {
                let cap = usize::try_from(len).unwrap_or(0).saturating_add(1);
                let mut buf = vec![0u16; cap];
                let copied = GetWindowTextW(hwnd, &mut buf);
                let mut wr = RECT::default();
                let title_right = if GetWindowRect(hwnd, &raw mut wr).is_ok() {
                    (wr.right - wr.left) - scale(56)
                } else {
                    scale(364)
                };
                let mut rc = RECT {
                    left: scale(16),
                    top: scale(8),
                    right: title_right.max(scale(16)),
                    bottom: scale(36),
                };
                let _ = SetTextColor(
                    hdc,
                    COLORREF(if dark { DARK_TEXT_BGR } else { TEXT_LIGHT_BGR }),
                );
                let _ = SetBkMode(hdc, TRANSPARENT);
                let old_font = SelectObject(hdc, state.title_font.into());
                let _ = DrawTextW(
                    hdc,
                    &mut buf[..usize::try_from(copied).unwrap_or(0)],
                    &raw mut rc,
                    DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                );
                let _ = SelectObject(hdc, old_font);
            }
        }
        // 輸入框髮絲邊框：畫在輸入框外圍一圈 1 DIP（子控制項重繪不會蓋到）；取得焦點時改用強調色
        let edit = state.edit_hwnd;
        if !edit.0.is_null() {
            let mut erc = RECT::default();
            if GetWindowRect(edit, &raw mut erc).is_ok() {
                // 輸入框兩對角轉至父視窗客戶座標（螢幕座標＝`None` 來源）；髮絲框畫在輸入框外圍一圈
                let mut pts = [
                    POINT {
                        x: erc.left,
                        y: erc.top,
                    },
                    POINT {
                        x: erc.right,
                        y: erc.bottom,
                    },
                ];
                let _ = MapWindowPoints(None, Some(hwnd), &mut pts);
                let crec = RECT {
                    left: pts[0].x - 1,
                    top: pts[0].y - 1,
                    right: pts[1].x + 1,
                    bottom: pts[1].y + 1,
                };
                let color = if GetFocus() == edit {
                    if dark {
                        ACCENT_DARK_BGR
                    } else {
                        ACCENT_LIGHT_BGR
                    }
                } else if dark {
                    BORDER_DARK_BGR
                } else {
                    BORDER_LIGHT_BGR
                };
                let brush = CreateSolidBrush(COLORREF(color));
                if !brush.is_invalid() {
                    let _ = FrameRect(hdc, &raw const crec, brush);
                    let _ = DeleteObject(brush.into());
                }
            }
        }
        let _ = EndPaint(hwnd, &raw const ps);
        true
    }
}

/// 處理對話框的 `WM_COMMAND`：已處理的命令回傳 `LRESULT`，未辨識的命令代碼回傳
/// `None`（交給 [`DefWindowProcW`]）。
///
/// # Safety
/// `state` 必須與對話框同生命期；僅在 [`note_dialog_wnd_proc`] 內呼叫。
unsafe fn handle_dialog_command(
    hwnd: HWND,
    state: &mut NoteDialogState,
    wparam: WPARAM,
) -> Option<LRESULT> {
    // SAFETY: Win32 控制項呼叫；`state` 由呼叫端保證有效。
    unsafe {
        let cmd_id = wparam.0 & 0xFFFF;
        // 改了輸入的文字：收起上一次的錯誤原因
        if cmd_id == ID_EDIT_NOTE && (wparam.0 >> 16) & 0xFFFF == EN_CHANGE {
            clear_launch_alert(state);
            return Some(LRESULT(0));
        }
        if cmd_id == ID_BTN_OK && state.launch.is_some() {
            start_launch_validation(hwnd, state);
            return Some(LRESULT(0));
        }
        if cmd_id == ID_BTN_OK {
            let len = GetWindowTextLengthW(state.edit_hwnd);
            if len > 0 {
                let cap = usize::try_from(len).unwrap_or(0).saturating_add(1);
                let mut buf = vec![0u16; cap];
                let copied = GetWindowTextW(state.edit_hwnd, &mut buf);
                let text = String::from_utf16_lossy(&buf[..usize::try_from(copied).unwrap_or(0)])
                    .trim()
                    .to_string();
                if !text.is_empty() {
                    state.submitted = Some(text);
                }
            }
            state.done = true;
            return Some(LRESULT(0));
        }
        if cmd_id == ID_BTN_CANCEL {
            state.done = true;
            return Some(LRESULT(0));
        }
        if cmd_id == ID_BTN_CLOSE {
            state.done = true;
            return Some(LRESULT(0));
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
            return Some(LRESULT(0));
        }
        None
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
        if let Some(brushes) = state.light.as_ref() {
            let (bg, brush) = if msg == WM_CTLCOLOREDIT {
                (EDIT_LIGHT_BGR, brushes.edit)
            } else {
                (PANEL_LIGHT_BGR, brushes.window)
            };
            let _ = SetBkColor(hdc, COLORREF(bg));
            let _ = SetTextColor(hdc, label_color.unwrap_or(COLORREF(TEXT_LIGHT_BGR)));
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

/// 管理中心的啟動器清單挑選目標：`folder` 為 `true` 時選資料夾，否則選 App、捷徑或檔案
/// （捷徑保留本身）；取消時回傳 `None`。
#[must_use]
pub fn pick_launch_target_dialog(owner_hwnd: isize, folder: bool) -> Option<std::path::PathBuf> {
    if folder {
        let title = deskkit_common::ui_copy::LAUNCHER_PICK_FOLDER_TITLE;
        pick_folder_dialog_owned(title, owner_hwnd)
    } else {
        pick_launch_file_dialog(HWND(owner_hwnd as *mut c_void))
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

/// 彈出以 `owner_hwnd` 為擁有者的原生小工具套件資料夾選擇器（防止背景管理中心被點選重入，對應 P1-1）。
#[must_use]
pub fn pick_package_folder_dialog_owned(owner_hwnd: isize) -> Option<std::path::PathBuf> {
    pick_folder_dialog_owned(
        "選擇 DeskKit 小工具套件目錄（含 manifest.toml 與 widget.wasm）",
        owner_hwnd,
    )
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
    use deskkit_common::{WidgetManifest, format_permission_consent_text};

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

    #[test]
    fn overlapping_dark_dialogs_restore_the_original_mode_once() {
        let mut state = (0, APP_MODE_DEFAULT);
        assert!(dark_scope_enter(&mut state));
        state.1 = 3;
        assert!(
            !dark_scope_enter(&mut state),
            "第二個不重設，也不記成新的原值"
        );
        assert_eq!(dark_scope_leave(&mut state), None);
        assert_eq!(dark_scope_leave(&mut state), Some(3));
        // 系統回傳不認得的值
        assert!(dark_scope_enter(&mut state));
        state.1 = 99;
        assert_eq!(dark_scope_leave(&mut state), Some(APP_MODE_DEFAULT));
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
        assert!(
            text_input_dialog_impl(
                DialogPlace::Owned(0),
                &DialogText::LAUNCHER,
                dark,
                Some(validator)
            )
            .is_none()
        );
        assert!(driver.join().is_ok());
    }

    /// 手動預覽：在螢幕上顯示待辦輸入框約 4 秒（深色、空白輸入框顯示提示文字），供截圖檢查
    /// 自繪標題列、✕ 關閉鈕與輸入框髮絲邊框。設定 `DESKKIT_PREVIEW_LIGHT=1` 時為淺色。
    /// `cargo test -p deskkit-desktop note_dialog_preview -- --ignored`
    #[test]
    #[ignore = "會在螢幕上顯示輸入框"]
    fn note_dialog_preview() {
        use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
        let dark = std::env::var_os("DESKKIT_PREVIEW_LIGHT").is_none();
        let driver = std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(800));
            // SAFETY: 以類別名稱找到本測試開啟的輸入框，只投遞關閉訊息（跨執行緒安全）。
            unsafe {
                let Ok(dialog) = FindWindowW(NOTE_DIALOG_CLASS, PCWSTR::null()) else {
                    return;
                };
                std::thread::sleep(std::time::Duration::from_millis(4_000));
                let _ = PostMessageW(Some(dialog), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        });
        assert!(
            text_input_dialog_impl(DialogPlace::Owned(0), &DialogText::NOTE, dark, None).is_none()
        );
        assert!(driver.join().is_ok());
    }
}
