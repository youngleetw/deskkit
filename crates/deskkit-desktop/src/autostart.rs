//! 登入時自動啟動（`R-08`）：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的 `DeskKit` 值。
//!
//! - 值的內容為目前執行檔的完整路徑並加上引號（`"C:\…\deskkit-app.exe"`），與 `scripts/install.ps1 -Autostart`
//!   寫入的格式相同；`scripts/uninstall.ps1` 移除同一個值。
//! - 狀態**一律從登錄檔讀回**，不另存一份：管理中心每次開啟或切換後都以 [`query_autostart`] 取得實際狀態。
//! - 只寫入目前使用者（`HKCU`）的設定，不需要系統管理員權限。
//!
//! 登錄檔 API 以 `raw-dylib` 直接自 `advapi32.dll` 匯入（與 `windows` crate 的匯入方式相同），
//! 避免為了三個函式重新建置整個 `windows` crate 的 `Win32_System_Registry` 功能。

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::path::Path;

use windows::core::HRESULT;

use crate::DesktopError;

/// 自動啟動值所在的子機碼（位於 `HKEY_CURRENT_USER` 之下）。
pub const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// 自動啟動值名稱（與安裝腳本相同）。
pub const AUTOSTART_VALUE_NAME: &str = "DeskKit";

/// `HKEY_CURRENT_USER`（`0x80000001` 以有號整數表示）。
const HKEY_CURRENT_USER: isize = -0x7FFF_FFFF;
const REG_SZ: u32 = 1;
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
const RRF_RT_REG_EXPAND_SZ: u32 = 0x0000_0004;
const RRF_NOEXPAND: u32 = 0x1000_0000;
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_MORE_DATA: u32 = 234;

// SAFETY: 以下宣告與 Windows SDK `winreg.h` 的原型逐一相符（`stdcall`/`system` 呼叫慣例、
// `HKEY` 以指標寬度整數表示、字串為以 NUL 結尾的 UTF-16、`LSTATUS` 為 32 位元回傳值），
// 由 advapi32.dll 匯出且 Windows 11 一律提供。宣告本身不執行任何程式碼；每個呼叫點另有
// `// SAFETY:` 說明其指標與緩衝區長度的有效性。
#[link(name = "advapi32.dll", kind = "raw-dylib", modifiers = "+verbatim")]
unsafe extern "system" {
    fn RegGetValueW(
        hkey: isize,
        sub_key: *const u16,
        value: *const u16,
        flags: u32,
        value_type: *mut u32,
        data: *mut c_void,
        data_len: *mut u32,
    ) -> u32;
    fn RegSetKeyValueW(
        hkey: isize,
        sub_key: *const u16,
        value_name: *const u16,
        value_type: u32,
        data: *const c_void,
        data_len: u32,
    ) -> u32;
    fn RegDeleteKeyValueW(hkey: isize, sub_key: *const u16, value_name: *const u16) -> u32;
}

// 只供測試清除自己建立的暫存子機碼。
// SAFETY: 與 `winreg.h` 的 `RegDeleteTreeW` 原型相符（`HKEY` 以指標寬度整數表示、子機碼為
// NUL 結尾 UTF-16、回傳 `LSTATUS`）；僅在測試中以測試自建的暫存子機碼呼叫。
#[cfg(test)]
#[link(name = "advapi32.dll", kind = "raw-dylib", modifiers = "+verbatim")]
unsafe extern "system" {
    fn RegDeleteTreeW(hkey: isize, sub_key: *const u16) -> u32;
    fn RegDeleteKeyW(hkey: isize, sub_key: *const u16) -> u32;
}

/// `HKEY_CURRENT_USER` 下的一個字串值位置（正式使用 [`Self::current_user_run`]；測試可改用暫存子機碼）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryValueLocation {
    /// `HKEY_CURRENT_USER` 之下的子機碼
    pub subkey: String,
    /// 值名稱
    pub value_name: String,
}

impl RegistryValueLocation {
    /// `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的 `DeskKit` 值。
    #[must_use]
    pub fn current_user_run() -> Self {
        Self {
            subkey: RUN_SUBKEY.to_string(),
            value_name: AUTOSTART_VALUE_NAME.to_string(),
        }
    }
}

/// 自動啟動目前的實際狀態（由登錄檔讀回）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutostartState {
    /// 沒有 `DeskKit` 值
    Disabled,
    /// 有值且指向目前的執行檔
    Enabled,
    /// 有值，但指向別的位置（例如另一份安裝）；內容為該值的原文
    OtherLocation(String),
}

impl AutostartState {
    /// 開關是否顯示為「開啟」：只有指向目前執行檔才算（指向別處時，開啟開關會改寫成目前路徑）。
    #[must_use]
    pub const fn is_enabled_here(&self) -> bool {
        matches!(self, Self::Enabled)
    }
}

/// 自動啟動值的內容：加上引號的完整執行檔路徑。
#[must_use]
pub fn autostart_command(exe: &Path) -> String {
    format!("\"{}\"", display_path(exe))
}

/// 去除 Windows 擴充長度前綴（`\\?\`），讓寫入的路徑與使用者看到的一致。
fn display_path(path: &Path) -> String {
    let text = path.display().to_string();
    text.strip_prefix(r"\\?\")
        .map_or(text.clone(), str::to_string)
}

/// 取出命令列中的執行檔路徑：有引號時取第一對引號內的內容；沒有引號時取到 `.exe` 為止（否則整段）。
#[must_use]
pub fn command_executable(command: &str) -> &str {
    let trimmed = command.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        return rest.split('"').next().unwrap_or(rest).trim();
    }
    let lower = trimmed.to_ascii_lowercase();
    lower
        .find(".exe")
        .map_or(trimmed, |idx| &trimmed[..idx + ".exe".len()])
}

fn normalize_path_text(text: &str) -> String {
    let unified = text.trim().replace('/', "\\");
    let stripped = unified.strip_prefix(r"\\?\").unwrap_or(&unified);
    stripped.to_lowercase()
}

/// 依登錄檔中的值（`None` 表示不存在）與目前執行檔判斷狀態。路徑比對不分大小寫、斜線方向。
#[must_use]
pub fn classify_autostart(value: Option<&str>, exe: &Path) -> AutostartState {
    match value {
        None => AutostartState::Disabled,
        Some(raw) if raw.trim().is_empty() => AutostartState::Disabled,
        Some(raw) => {
            if normalize_path_text(command_executable(raw))
                == normalize_path_text(&display_path(exe))
            {
                AutostartState::Enabled
            } else {
                AutostartState::OtherLocation(raw.to_string())
            }
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn win32_error(code: u32) -> DesktopError {
    DesktopError::Win32(windows::core::Error::from_hresult(HRESULT::from_win32(
        code,
    )))
}

/// 讀取字串值；不存在時回傳 `Ok(None)`。
///
/// # Errors
/// 登錄檔讀取失敗（不含「不存在」）時回傳 [`DesktopError`]。
pub fn read_registry_string(loc: &RegistryValueLocation) -> Result<Option<String>, DesktopError> {
    let subkey = wide(&loc.subkey);
    let name = wide(&loc.value_name);
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
    let mut buf: Vec<u16> = vec![0; 260];
    // 值可能在兩次呼叫之間變長，因此以 ERROR_MORE_DATA 重試（有上限）
    for _ in 0..4 {
        let mut len_bytes = u32::try_from(buf.len() * 2).unwrap_or(u32::MAX);
        // SAFETY: `subkey`、`name` 為以 NUL 結尾的 UTF-16 緩衝區並存活至呼叫返回；
        // `buf` 的實際容量（位元組）以 `len_bytes` 傳入，API 不會寫出這個範圍；`value_type` 傳空指標表示不需要。
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                name.as_ptr(),
                flags,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast::<c_void>(),
                &raw mut len_bytes,
            )
        };
        match status {
            ERROR_SUCCESS => {
                let units = (len_bytes as usize / 2).min(buf.len());
                let text = String::from_utf16_lossy(&buf[..units]);
                return Ok(Some(text.trim_end_matches('\0').to_string()));
            }
            ERROR_FILE_NOT_FOUND => return Ok(None),
            ERROR_MORE_DATA => {
                buf = vec![0; (len_bytes as usize / 2) + 1];
            }
            other => return Err(win32_error(other)),
        }
    }
    Err(win32_error(ERROR_MORE_DATA))
}

/// 讀取 `REG_DWORD` 值；不存在或讀取失敗時回傳 `None`。
#[must_use]
pub fn read_registry_dword(loc: &RegistryValueLocation) -> Option<u32> {
    let subkey = wide(&loc.subkey);
    let name = wide(&loc.value_name);
    let mut value: u32 = 0;
    let mut len_bytes = u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4);
    // SAFETY: `subkey`、`name` 為以 NUL 結尾的 UTF-16 緩衝區並存活至呼叫返回；`value` 為 4 位元組
    // 且以 `len_bytes = 4` 傳入，`RRF_RT_REG_DWORD` 保證 API 只寫入 4 位元組；`value_type` 傳空指標。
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
    (status == ERROR_SUCCESS).then_some(value)
}

/// Windows「選擇您的應用程式模式」所在的子機碼（`AppsUseLightTheme`：`1` 淺色、`0` 深色）。
pub const PERSONALIZE_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

/// 系統的應用程式模式是否為淺色（讀不到時視為深色，與 Windows 11 預設的 DeskKit 深色外觀一致）。
#[must_use]
pub fn is_system_light_theme() -> bool {
    read_registry_dword(&RegistryValueLocation {
        subkey: PERSONALIZE_SUBKEY.to_string(),
        value_name: "AppsUseLightTheme".to_string(),
    })
    .is_some_and(|v| v != 0)
}

/// 寫入（或覆寫）字串值；子機碼不存在時一併建立。
///
/// # Errors
/// 登錄檔寫入失敗時回傳 [`DesktopError`]。
pub fn write_registry_string(loc: &RegistryValueLocation, value: &str) -> Result<(), DesktopError> {
    let subkey = wide(&loc.subkey);
    let name = wide(&loc.value_name);
    let data = wide(value);
    let len_bytes = u32::try_from(data.len() * 2).map_err(|_| win32_error(87))?;
    // SAFETY: 三個緩衝區皆以 NUL 結尾並存活至呼叫返回；`data` 的位元組長度（含結尾 NUL，`REG_SZ` 要求）
    // 正確傳入，API 只讀取這個範圍。
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            data.as_ptr().cast::<c_void>(),
            len_bytes,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(win32_error(status))
    }
}

/// 刪除字串值；本來就不存在時視為成功。
///
/// # Errors
/// 登錄檔刪除失敗時回傳 [`DesktopError`]。
pub fn delete_registry_value(loc: &RegistryValueLocation) -> Result<(), DesktopError> {
    let subkey = wide(&loc.subkey);
    let name = wide(&loc.value_name);
    // SAFETY: 兩個緩衝區皆以 NUL 結尾並存活至呼叫返回。
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, subkey.as_ptr(), name.as_ptr()) };
    match status {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        other => Err(win32_error(other)),
    }
}

/// Windows「設定 → 應用程式 → 啟動」與工作管理員「啟動應用程式」記錄啟用狀態的子機碼。
///
/// 這是**未公開文件**的格式，DeskKit 只讀不寫：值名稱為啟動項名稱（`DeskKit`），型別 `REG_BINARY`、
/// 長 12 位元組；廣為人知的行為是第一個位元組為偶數（`02`、`06`）表示啟用、奇數（`03`、`07`）表示被使用者停用。
pub const STARTUP_APPROVED_RUN_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
/// `StartupApproved\Run` 值的長度（位元組）。
const STARTUP_APPROVED_LEN: usize = 12;
const RRF_RT_REG_BINARY: u32 = 0x0000_0008;
#[cfg(test)]
const REG_BINARY: u32 = 3;

impl RegistryValueLocation {
    /// `HKCU\…\Explorer\StartupApproved\Run` 的 `DeskKit` 值（只讀）。
    #[must_use]
    pub fn startup_approved_run() -> Self {
        Self {
            subkey: STARTUP_APPROVED_RUN_SUBKEY.to_string(),
            value_name: AUTOSTART_VALUE_NAME.to_string(),
        }
    }
}

/// Windows 啟動設定中的狀態（與 `Run` 機碼的值是兩件事：`Run` 有值，仍可能被使用者在 Windows 中停用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupApproval {
    /// 沒有紀錄（或格式不符）：Windows 不會阻擋
    NotSet,
    /// 有紀錄且為啟用
    Enabled,
    /// 使用者在 Windows 的啟動設定中停用了 DeskKit
    DisabledByUser,
}

/// 依 `StartupApproved\Run` 值的內容判斷狀態（值不存在或長度不是 12 位元組時視為 [`StartupApproval::NotSet`]）。
#[must_use]
pub fn classify_startup_approval(data: Option<&[u8]>) -> StartupApproval {
    match data {
        Some(bytes) if bytes.len() == STARTUP_APPROVED_LEN => {
            if bytes[0] % 2 == 1 {
                StartupApproval::DisabledByUser
            } else {
                StartupApproval::Enabled
            }
        }
        _ => StartupApproval::NotSet,
    }
}

/// 讀取 `REG_BINARY` 值（最多 `max_len` 位元組）；不存在、型別不符、過長或讀取失敗時回傳 `None`。
#[must_use]
pub fn read_registry_binary(loc: &RegistryValueLocation, max_len: usize) -> Option<Vec<u8>> {
    let subkey = wide(&loc.subkey);
    let name = wide(&loc.value_name);
    let mut buf = vec![0u8; max_len.max(1)];
    let mut len_bytes = u32::try_from(buf.len()).unwrap_or(u32::MAX);
    // SAFETY: `subkey`、`name` 為以 NUL 結尾的 UTF-16 緩衝區並存活至呼叫返回；`buf` 的實際容量以
    // `len_bytes` 傳入，API 不會寫出這個範圍（較長的值回傳 ERROR_MORE_DATA 而不寫入）；`value_type` 傳空指標。
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_BINARY,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast::<c_void>(),
            &raw mut len_bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    buf.truncate((len_bytes as usize).min(buf.len()));
    Some(buf)
}

/// 讀取 DeskKit 在 Windows 啟動設定中的狀態（只讀；讀不到一律視為 [`StartupApproval::NotSet`]）。
#[must_use]
pub fn query_startup_approval(loc: &RegistryValueLocation) -> StartupApproval {
    // 多讀一個位元組，才分得出「剛好 12」與「更長」
    classify_startup_approval(read_registry_binary(loc, STARTUP_APPROVED_LEN + 1).as_deref())
}

/// 寫入 `REG_BINARY` 值（只供測試在暫存子機碼模擬 Windows 的紀錄；正式程式碼不寫這個未公開格式）。
#[cfg(test)]
fn write_registry_binary(loc: &RegistryValueLocation, data: &[u8]) -> u32 {
    let subkey = wide(&loc.subkey);
    let name = wide(&loc.value_name);
    let len = u32::try_from(data.len()).unwrap_or(0);
    // SAFETY: 兩個字串緩衝區以 NUL 結尾並存活至呼叫返回；`data` 的長度正確傳入，API 只讀取這個範圍。
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            REG_BINARY,
            data.as_ptr().cast::<c_void>(),
            len,
        )
    }
}

/// 讀取目前的自動啟動狀態。
///
/// # Errors
/// 登錄檔讀取失敗時回傳 [`DesktopError`]。
pub fn query_autostart(
    loc: &RegistryValueLocation,
    exe: &Path,
) -> Result<AutostartState, DesktopError> {
    Ok(classify_autostart(
        read_registry_string(loc)?.as_deref(),
        exe,
    ))
}

/// 開啟或關閉自動啟動，並**從登錄檔讀回**實際結果。
///
/// 開啟：寫入 `"<exe>"`（指向別處的舊值會被改寫為目前路徑）。關閉：刪除值。
///
/// # Errors
/// 登錄檔寫入、刪除或讀回失敗時回傳 [`DesktopError`]。
pub fn set_autostart(
    loc: &RegistryValueLocation,
    exe: &Path,
    enabled: bool,
) -> Result<AutostartState, DesktopError> {
    if enabled {
        write_registry_string(loc, &autostart_command(exe))?;
    } else {
        delete_registry_value(loc)?;
    }
    query_autostart(loc, exe)
}

/// 刪除 `HKEY_CURRENT_USER` 下整個子機碼（只供測試清除自己建立的暫存子機碼）。
#[cfg(test)]
fn delete_subkey_tree(subkey: &str) -> u32 {
    let subkey = wide(subkey);
    // SAFETY: 緩衝區以 NUL 結尾並存活至呼叫返回。
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, subkey.as_ptr()) }
}

/// 刪除 `HKEY_CURRENT_USER` 下的空子機碼（還有子機碼時失敗、不影響其他測試；只供測試清除共用的父機碼）。
#[cfg(test)]
fn delete_empty_subkey(subkey: &str) -> u32 {
    let subkey = wide(subkey);
    // SAFETY: 緩衝區以 NUL 結尾並存活至呼叫返回；`RegDeleteKeyW` 不會刪除仍有子機碼的機碼。
    unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, subkey.as_ptr()) }
}

/// 測試共用的暫存父機碼（`HKCU\Software\DeskKitTests`）。
#[cfg(test)]
const TEST_PARENT_SUBKEY: &str = r"Software\DeskKitTests";

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn command_is_the_quoted_full_executable_path() {
        let exe = PathBuf::from(r"C:\Users\me\AppData\Local\Programs\DeskKit\deskkit-app.exe");
        assert_eq!(
            autostart_command(&exe),
            r#""C:\Users\me\AppData\Local\Programs\DeskKit\deskkit-app.exe""#
        );
        assert_eq!(
            autostart_command(Path::new(r"\\?\C:\Program Files\DeskKit\deskkit-app.exe")),
            r#""C:\Program Files\DeskKit\deskkit-app.exe""#
        );
    }

    #[test]
    fn extracts_executable_from_quoted_and_unquoted_commands() {
        assert_eq!(
            command_executable(r#""C:\Program Files\DeskKit\deskkit-app.exe" --open-manager"#),
            r"C:\Program Files\DeskKit\deskkit-app.exe"
        );
        assert_eq!(
            command_executable(r"C:\Program Files\DeskKit\deskkit-app.exe --x"),
            r"C:\Program Files\DeskKit\deskkit-app.exe"
        );
        assert_eq!(command_executable("  plain  "), "plain");
    }

    #[test]
    fn classifies_registry_value_against_current_executable() {
        let exe = PathBuf::from(r"C:\Apps\DeskKit\deskkit-app.exe");
        assert_eq!(classify_autostart(None, &exe), AutostartState::Disabled);
        assert_eq!(
            classify_autostart(Some("  "), &exe),
            AutostartState::Disabled
        );
        assert_eq!(
            classify_autostart(Some(r#""c:/apps/deskkit/DESKKIT-APP.EXE""#), &exe),
            AutostartState::Enabled
        );
        assert!(classify_autostart(Some(&autostart_command(&exe)), &exe).is_enabled_here());
        let other = classify_autostart(Some(r#""D:\Old\deskkit-app.exe""#), &exe);
        assert_eq!(
            other,
            AutostartState::OtherLocation(r#""D:\Old\deskkit-app.exe""#.to_string())
        );
        assert!(!other.is_enabled_here());
    }

    #[test]
    fn production_location_is_the_current_user_run_key() {
        let loc = RegistryValueLocation::current_user_run();
        assert_eq!(loc.subkey, r"Software\Microsoft\Windows\CurrentVersion\Run");
        assert_eq!(loc.value_name, "DeskKit");
    }

    /// 在暫存子機碼（不是真正的 Run 機碼）上完整走過開啟、改寫、關閉與讀回，最後刪除整個暫存子機碼。
    #[test]
    fn set_and_query_round_trip_through_the_registry() {
        let subkey = format!(r"Software\DeskKitTests\Autostart{}", std::process::id());
        let loc = RegistryValueLocation {
            subkey: subkey.clone(),
            value_name: AUTOSTART_VALUE_NAME.to_string(),
        };
        let exe = PathBuf::from(r"C:\Apps\DeskKit\deskkit-app.exe");

        assert_eq!(
            query_autostart(&loc, &exe).expect("query"),
            AutostartState::Disabled
        );
        assert_eq!(
            set_autostart(&loc, &exe, true).expect("enable"),
            AutostartState::Enabled
        );
        assert_eq!(
            read_registry_string(&loc).expect("read").as_deref(),
            Some(r#""C:\Apps\DeskKit\deskkit-app.exe""#)
        );
        // 指向別處的值：開啟時改寫為目前路徑
        write_registry_string(&loc, r#""D:\Old\deskkit-app.exe""#).expect("write other");
        // 型別不符（字串值）時 DWORD 讀取回傳 None，不會讀出垃圾值
        assert_eq!(read_registry_dword(&loc), None);
        assert!(matches!(
            query_autostart(&loc, &exe).expect("query"),
            AutostartState::OtherLocation(_)
        ));
        assert_eq!(
            set_autostart(&loc, &exe, true).expect("re-enable"),
            AutostartState::Enabled
        );
        assert_eq!(
            set_autostart(&loc, &exe, false).expect("disable"),
            AutostartState::Disabled
        );
        // 已關閉時再關閉一次也成功
        assert_eq!(
            set_autostart(&loc, &exe, false).expect("disable twice"),
            AutostartState::Disabled
        );
        assert_eq!(read_registry_string(&loc).expect("read"), None);

        assert_eq!(delete_subkey_tree(&subkey), ERROR_SUCCESS);
        // 父機碼只在已經空了時刪除（其他測試可能同時使用自己的子機碼）
        let _ = delete_empty_subkey(TEST_PARENT_SUBKEY);
        assert_eq!(
            read_registry_string(&loc).expect("read after cleanup"),
            None
        );
    }

    #[test]
    fn startup_approval_classifies_the_first_byte_and_rejects_bad_lengths() {
        let mut enabled = [0u8; 12];
        enabled[0] = 0x02;
        assert_eq!(
            classify_startup_approval(Some(&enabled)),
            StartupApproval::Enabled
        );
        enabled[0] = 0x06;
        assert_eq!(
            classify_startup_approval(Some(&enabled)),
            StartupApproval::Enabled
        );
        for odd in [0x03u8, 0x07] {
            let mut disabled = [0u8; 12];
            disabled[0] = odd;
            assert_eq!(
                classify_startup_approval(Some(&disabled)),
                StartupApproval::DisabledByUser
            );
        }
        assert_eq!(classify_startup_approval(None), StartupApproval::NotSet);
        assert_eq!(
            classify_startup_approval(Some(&[0x03; 11])),
            StartupApproval::NotSet
        );
        assert_eq!(
            classify_startup_approval(Some(&[0x03; 13])),
            StartupApproval::NotSet
        );
        let production = RegistryValueLocation::startup_approved_run();
        assert_eq!(production.subkey, STARTUP_APPROVED_RUN_SUBKEY);
        assert_eq!(production.value_name, AUTOSTART_VALUE_NAME);
    }

    /// 在暫存子機碼（不是真正的 `StartupApproved` 機碼）模擬三種狀態並讀回，最後刪除暫存子機碼並確認。
    #[test]
    fn startup_approval_reads_three_states_from_the_registry() {
        let subkey = format!(
            r"{TEST_PARENT_SUBKEY}\StartupApproved{}",
            std::process::id()
        );
        let loc = RegistryValueLocation {
            subkey: subkey.clone(),
            value_name: AUTOSTART_VALUE_NAME.to_string(),
        };
        // 未設定：子機碼與值都不存在
        assert_eq!(query_startup_approval(&loc), StartupApproval::NotSet);

        let mut value = [0u8; 12];
        value[0] = 0x02;
        assert_eq!(write_registry_binary(&loc, &value), ERROR_SUCCESS);
        assert_eq!(query_startup_approval(&loc), StartupApproval::Enabled);

        value[0] = 0x03;
        assert_eq!(write_registry_binary(&loc, &value), ERROR_SUCCESS);
        assert_eq!(
            query_startup_approval(&loc),
            StartupApproval::DisabledByUser
        );

        // 長度不符（較長）：視為未停用
        assert_eq!(write_registry_binary(&loc, &[0x03; 16]), ERROR_SUCCESS);
        assert_eq!(query_startup_approval(&loc), StartupApproval::NotSet);
        // 型別不符（字串值）：視為未停用
        write_registry_string(&loc, "x").expect("write string");
        assert_eq!(query_startup_approval(&loc), StartupApproval::NotSet);

        assert_eq!(delete_subkey_tree(&subkey), ERROR_SUCCESS);
        let _ = delete_empty_subkey(TEST_PARENT_SUBKEY);
        assert_eq!(read_registry_binary(&loc, 16), None);
    }
}
