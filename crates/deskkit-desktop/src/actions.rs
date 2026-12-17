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
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, MB_ICONERROR, MB_OK,
    MB_SETFOREGROUND, MB_TOPMOST, MSG, MessageBoxW, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN,
    SW_SHOWNORMAL, SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, ShowWindow, TranslateMessage, WM_CLOSE, WM_COMMAND, WM_NCCREATE, WM_SETFONT,
    WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_EX_CLIENTEDGE, WS_EX_TOPMOST, WS_POPUPWINDOW,
    WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};
use windows::core::{HSTRING, PCWSTR, w};

const CF_UNICODETEXT: u32 = 13;
pub(crate) const NOTE_DIALOG_CLASS: PCWSTR = w!("DeskKitTransientNoteDialogClass");
/// 便條輸入框視窗的類別名稱（前景判斷用，見 `occlusion::classify_foreground`）。
pub const NOTE_DIALOG_CLASS_NAME: &str = "DeskKitTransientNoteDialogClass";
const ID_EDIT_NOTE: usize = 2001;
const ID_BTN_OK: usize = 1; // IDOK
const ID_BTN_CANCEL: usize = 2; // IDCANCEL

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
}

/// 彈出非常駐 Windows 標準 `EDIT` 輸入視窗（完整支援中文 IME、選取與 Enter/Esc），送出後立即銷毀釋放全部資源。
#[must_use]
pub fn show_note_input_dialog(title: &str) -> Option<String> {
    show_text_input_dialog(0, title, "", "新增 (Enter)", false)
}

/// 彈出 DPI 感知的非常駐文字輸入視窗（支援預填文字、自訂送出按鈕文案、父視窗置中與深色標題列），
/// 適用於新增待辦、建立自訂類別或重新命名既有類別；送出或取消後立即銷毀釋放全部資源。
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn show_text_input_dialog(
    owner_hwnd: isize,
    title: &str,
    initial_text: &str,
    confirm_label: &str,
    dark_mode: bool,
) -> Option<String> {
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

        let state = Box::new(NoteDialogState {
            edit_hwnd: HWND::default(),
            submitted: None,
            done: false,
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

        let dlg_w = scale(420);
        let dlg_h = scale(146);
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
            scale(372),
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
            (*state_ptr).edit_hwnd = edit;
            let _ = SetFocus(Some(edit));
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
            scale(194),
            scale(60),
            scale(98),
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
        }

        if let Ok(cancel_btn) = CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            w!("取消 (Esc)"),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    u32::try_from(BS_PUSHBUTTON).unwrap_or(0),
                ),
            scale(300),
            scale(60),
            scale(88),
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
            // 支援在 EDIT 控制項中直接按 Enter 送出、Esc 取消
            const WM_KEYDOWN: u32 = 0x0100;
            const VK_RETURN: usize = 0x0D;
            const VK_ESCAPE: usize = 0x1B;
            if msg.message == WM_KEYDOWN && msg.wParam.0 == VK_RETURN {
                let _ = SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(ID_BTN_OK)), Some(LPARAM(0)));
                continue;
            }
            if msg.message == WM_KEYDOWN && msg.wParam.0 == VK_ESCAPE {
                let _ = SendMessageW(
                    hwnd,
                    WM_COMMAND,
                    Some(WPARAM(ID_BTN_CANCEL)),
                    Some(LPARAM(0)),
                );
                continue;
            }
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }

        let result = (*state_ptr).submitted.take();
        if let Some(ow) = owner {
            let _ = EnableWindow(ow, true);
        }
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
        if !custom_font.0.is_null() {
            let _ = DeleteObject(custom_font.into());
        }
        drop(Box::from_raw(state_ptr));
        result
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
                WM_COMMAND => {
                    let cmd_id = wparam.0 & 0xFFFF;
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
}
