//! 行事曆連結（`calendar` 模組）所需的少量 Win32 呼叫：密碼學亂數、系統預設瀏覽器與本地時區換算。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::PCWSTR;

/// 以系統密碼學亂數產生器填滿緩衝區。
pub(crate) fn fill_random(buf: &mut [u8]) -> Result<(), String> {
    // SAFETY: `buf` 為有效可寫切片，長度由 windows crate 依切片長度傳入；
    // 使用系統預設 RNG 時演算法控制代碼必須為空。
    let status = unsafe { BCryptGenRandom(None, buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if status.is_ok() {
        Ok(())
    } else {
        Err("系統亂數產生器無法使用".to_string())
    }
}

/// 以系統預設瀏覽器開啟 HTTPS 網址（拒絕其他通訊協定，避免被當成本機指令執行）。
pub(crate) fn open_in_browser(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") || url.chars().any(|c| c.is_control() || c == '"') {
        return Err("拒絕開啟非 HTTPS 網址".to_string());
    }
    let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    let target: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: 兩個 UTF-16 緩衝區皆以 NUL 結尾且存活至呼叫結束；其餘參數為空指標。
    let instance = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW 回傳值大於 32 表示成功。
    if instance.0 as usize > 32 {
        Ok(())
    } else {
        Err("無法開啟系統預設瀏覽器".to_string())
    }
}

/// 公曆日期時間欄位（年, 月, 日, 時, 分）。
pub(crate) type CivilMinute = (i64, u32, u32, u32, u32);

/// 把 UTC 的公曆日期時間換算成本機時區（含日光節約）的公曆日期時間；失敗時回傳 `None`。
pub(crate) fn utc_to_local_civil(utc: CivilMinute) -> Option<CivilMinute> {
    let (year, month, day, hour, minute) = utc;
    let universal = SYSTEMTIME {
        wYear: u16::try_from(year).ok()?,
        wMonth: u16::try_from(month).ok()?,
        wDayOfWeek: 0,
        wDay: u16::try_from(day).ok()?,
        wHour: u16::try_from(hour).ok()?,
        wMinute: u16::try_from(minute).ok()?,
        wSecond: 0,
        wMilliseconds: 0,
    };
    let mut local = SYSTEMTIME::default();
    // SAFETY: 兩個 SYSTEMTIME 指標皆指向存活於本函式堆疊的有效結構；時區參數為空表示使用目前時區。
    unsafe { SystemTimeToTzSpecificLocalTime(None, &raw const universal, &raw mut local) }.ok()?;
    Some((
        i64::from(local.wYear),
        u32::from(local.wMonth),
        u32::from(local.wDay),
        u32::from(local.wHour),
        u32::from(local.wMinute),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_bytes_are_filled_and_differ() {
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        assert_eq!(fill_random(&mut a), Ok(()));
        assert_eq!(fill_random(&mut b), Ok(()));
        assert_ne!(a, b);
        assert_ne!(a, [0u8; 32]);
    }

    #[test]
    fn browser_launch_rejects_non_https_targets() {
        assert!(open_in_browser("file:///C:/Windows/System32/calc.exe").is_err());
        assert!(open_in_browser("http://example.com/").is_err());
        assert!(open_in_browser("C:\\Windows\\System32\\calc.exe").is_err());
    }

    #[test]
    fn converts_utc_fields_to_local_fields() {
        let local = utc_to_local_civil((2026, 12, 9, 1, 0));
        assert!(local.is_some_and(|(year, month, ..)| year == 2026 && month == 12));
        assert_eq!(utc_to_local_civil((70_000, 1, 1, 0, 0)), None);
    }
}
