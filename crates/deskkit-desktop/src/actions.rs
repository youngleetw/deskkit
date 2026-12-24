//! 受權限控管之宿主系統動作（剪貼簿、鎖定螢幕、工作管理員）與系統的檔案、資料夾選擇視窗。
//!
//! 文字輸入框由 `deskkit-render` 的面板顯示（`manager_center/sheet.rs`）。

#![allow(unsafe_code)]

use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW, SW_SHOWNORMAL,
};
use windows::core::{HSTRING, PCWSTR, w};

const CF_UNICODETEXT: u32 = 13;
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
