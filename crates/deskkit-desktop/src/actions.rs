//! 受權限控管之宿主系統動作與非常駐標準控制項輸入視窗（剪貼簿、鎖定螢幕、工作管理員、便條輸入框）。
//!
//! 嚴格遵守 `ENGINEERING_STANDARDS.md` 第 4.4 節：
//! - 便條文字輸入框採 Windows 標準 Win32 `EDIT` 控制項，完整支援中文 IME/TSF、游標選取與螢幕閱讀器；
//! - **按需啟動、送出或取消即銷毀（用完即關）**，零常駐記憶體開銷。

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::fmt::Write as _;

use deskkit_common::{FilesystemPermission, WidgetManifest};
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{DEFAULT_GUI_FONT, GetStockObject};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, ES_AUTOHSCROLL, GWLP_USERDATA, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING,
    MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MSG, MessageBoxW, RegisterClassExW, SM_CXSCREEN,
    SM_CYSCREEN, SW_SHOWNORMAL, SendMessageW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow,
    TranslateMessage, WM_CLOSE, WM_COMMAND, WM_NCCREATE, WM_SETFONT, WNDCLASSEXW, WS_BORDER,
    WS_CAPTION, WS_CHILD, WS_EX_CLIENTEDGE, WS_EX_TOPMOST, WS_POPUPWINDOW, WS_SYSMENU, WS_TABSTOP,
    WS_VISIBLE,
};
use windows::core::{HSTRING, PCWSTR, w};

const CF_UNICODETEXT: u32 = 13;
const NOTE_DIALOG_CLASS: PCWSTR = w!("DeskKitTransientNoteDialogClass");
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

/// 以標準使用者權限安全開啟 Windows 工作管理員。
#[must_use]
pub fn open_task_manager() -> bool {
    // SAFETY: 呼叫 `ShellExecuteW` 啟動系統內建 `taskmgr.exe`。
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("taskmgr.exe"),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (res.0 as usize) > 32
}

/// 僅允許安全協定（`https://`、`http://` 或已授權系統動作）開啟外部連結。
#[must_use]
pub fn open_safe_external_uri(uri: &str) -> bool {
    let trimmed = uri.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return false;
    }
    let wide = HSTRING::from(trimmed);
    // SAFETY: 已驗證協定僅限 `http(s)://`，透過 `ShellExecuteW` 交由系統預設瀏覽器開啟。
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

struct NoteDialogState {
    edit_hwnd: HWND,
    submitted: Option<String>,
    done: bool,
}

/// 彈出非常駐 Windows 標準 `EDIT` 輸入視窗（完整支援中文 IME、選取與 Enter/Esc），送出後立即銷毀釋放全部資源。
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn show_note_input_dialog(title: &str) -> Option<String> {
    // SAFETY: 建立獨立模態輸入對話框並在迴圈結束前 `DestroyWindow` 與釋放 `Box<NoteDialogState>`。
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

        let dlg_w = 400;
        let dlg_h = 140;
        let x = (GetSystemMetrics(SM_CXSCREEN) - dlg_w) / 2;
        let y = (GetSystemMetrics(SM_CYSCREEN) - dlg_h) / 2;
        let title_w = HSTRING::from(title);

        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST,
            NOTE_DIALOG_CLASS,
            PCWSTR(title_w.as_ptr()),
            WS_POPUPWINDOW | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            x,
            y,
            dlg_w,
            dlg_h,
            None,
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

        let font = GetStockObject(DEFAULT_GUI_FONT);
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
            16,
            18,
            352,
            28,
            Some(hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(
                ID_EDIT_NOTE as *mut c_void,
            )),
            Some(hinstance.into()),
            None,
        ) {
            let _ = SendMessageW(
                edit,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            (*state_ptr).edit_hwnd = edit;
            let _ = SetFocus(Some(edit));
        }

        if let Ok(ok_btn) = CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            w!("新增 (Enter)"),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    u32::try_from(BS_DEFPUSHBUTTON).unwrap_or(1),
                ),
            184,
            58,
            92,
            30,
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
                Some(WPARAM(font.0 as usize)),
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
            284,
            58,
            84,
            30,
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
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
        }

        let _ = EnableWindow(hwnd, true);
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);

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
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(hwnd);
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

/// 彈出 Windows 11 原生資料夾選擇器，供使用者挑選獨立小工具套件目錄進行安裝或升級。
#[must_use]
pub fn pick_package_folder_dialog() -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    };
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    };

    // SAFETY: 標準 COM `IFileOpenDialog` 資料夾選擇對話框流程，取得之 `PWSTR` 以 `CoTaskMemFree` 釋放。
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
        }
        let _ = dialog.SetTitle(w!(
            "選擇 DeskKit 小工具套件目錄（含 manifest.toml 與 widget.cwasm）"
        ));
        dialog.Show(None).ok()?;
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.0.cast()));
        path_str.map(std::path::PathBuf::from)
    }
}

/// 產生第三方小工具安裝權限確認摘要文字（純函式，供安裝對話框與 `wgt install` 共用）。
#[must_use]
pub fn format_permission_consent_text(manifest: &WidgetManifest) -> String {
    let mut out = String::with_capacity(512);
    let author = if manifest.widget.author.trim().is_empty() {
        "未署名開發者"
    } else {
        manifest.widget.author.trim()
    };
    let _ = writeln!(
        out,
        "即將安裝／升級小工具套件：{} (v{})",
        manifest.widget.name, manifest.widget.version
    );
    let _ = writeln!(out, "套件 ID：{}", manifest.widget.id);
    let _ = writeln!(out, "開發者：{author}");
    let _ = writeln!(out, "\n此套件要求以下沙盒權限：");

    if manifest.permissions.telemetry.is_empty() {
        let _ = writeln!(out, "• 系統遙測：無");
    } else {
        let _ = writeln!(
            out,
            "• 系統遙測：{}",
            manifest.permissions.telemetry.join(", ")
        );
    }

    if manifest.permissions.network_http.is_empty() {
        let _ = writeln!(out, "• 網路連線：完全離線（無白名單網域）");
    } else {
        let _ = writeln!(
            out,
            "• 網路白名單：{}",
            manifest.permissions.network_http.join(", ")
        );
    }

    let fs_label = match manifest.permissions.filesystem {
        FilesystemPermission::None => "禁止本機檔案存取",
        FilesystemPermission::IsolatedData => "僅限該小工具專屬隔離資料目錄（含容量配額）",
    };
    let _ = writeln!(out, "• 檔案系統：{fs_label}");
    let _ = writeln!(
        out,
        "• 剪貼簿寫入：{}",
        if manifest.permissions.clipboard_write {
            "允許"
        } else {
            "禁止"
        }
    );
    let _ = writeln!(
        out,
        "• 開啟連結／系統動作：{}",
        if manifest.permissions.open_uri {
            "允許（經宿主安全檢查）"
        } else {
            "禁止"
        }
    );
    let _ = write!(out, "\n確認信任此來源並授予上述權限？");
    out
}

/// 彈出第三方小工具「權限安裝確認對話框」（對應 `P1-04`、`SC-28`）；預設焦點為「否」，僅使用者明確點選「是」才回傳 `true`。
#[must_use]
pub fn show_permission_consent_dialog(manifest: &WidgetManifest) -> bool {
    let body = format_permission_consent_text(manifest);
    let body_w = HSTRING::from(body);
    let title_w = HSTRING::from("DeskKit 小工具權限確認");
    // SAFETY: 呼叫標準 Win32 `MessageBoxW`，傳入有效 UTF-16 `HSTRING` 指標。
    let choice = unsafe {
        MessageBoxW(
            None,
            PCWSTR(body_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND,
        )
    };
    choice == IDYES
}

#[cfg(test)]
mod tests {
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
        assert!(summary.contains("network.throughput"));
        assert!(summary.contains("api.open-meteo.com"));
        assert!(summary.contains("隔離資料目錄"));
        assert!(summary.contains("剪貼簿寫入：允許"));
    }
}
