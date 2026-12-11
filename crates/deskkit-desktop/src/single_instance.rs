//! 主程式單一實例保護（`R-07`）。
//!
//! 常駐模式以工作階段範圍（`Local\`）的具名 mutex 保證同一位使用者只有一個 `DeskKit` 在桌面上執行，
//! 避免出現兩套小工具視窗並同時寫入 `layout.json`。第二個實例不會默默退出：它找到既有實例的系統匣
//! 控制視窗，張貼註冊訊息 [`ACTIVATE_MESSAGE_NAME`]，既有實例收到後開啟（或帶到前景）管理中心。
//!
//! mutex 只用來判斷「是否已有實例」：不需要擁有它，行程結束時系統自動關閉控制代碼並銷毀物件，
//! 因此安裝腳本以 `Stop-Process` 結束舊版後，新版立即就能取得。

#![allow(unsafe_code)]

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, LPARAM, WPARAM,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, PostMessageW,
    RegisterWindowMessageW,
};
use windows::core::{HSTRING, PCWSTR};

use crate::DesktopError;

/// 常駐模式使用的具名 mutex（`Local\` = 僅限目前登入工作階段）。
///
/// 開發版與安裝版共用同一個名稱：兩者寫入同一份 `%LOCALAPPDATA%\DeskKit\layout.json`，必須互斥。
pub const SINGLE_INSTANCE_MUTEX_NAME: &str = "Local\\DeskKit.SingleInstance";

/// 第二個實例通知既有實例「開啟管理中心」所用的註冊視窗訊息名稱。
pub const ACTIVATE_MESSAGE_NAME: &str = "DeskKit.ActivateRunningInstance";

/// `deskkit-app --quit`（安裝／解除安裝腳本使用）請既有實例「正常結束」所用的註冊視窗訊息名稱：
/// 既有實例收到後寫入所有小工具 KV、佈局與設定，完成等待中的移除，再結束。
pub const QUIT_MESSAGE_NAME: &str = "DeskKit.QuitRunningInstance";

/// 持有期間代表本行程是唯一的常駐實例；`Drop` 時關閉 mutex 控制代碼。
#[derive(Debug)]
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        // SAFETY: `handle` 由 `CreateMutexW` 成功取得且只在此關閉一次。
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

/// 嘗試成為唯一實例的結果。
#[derive(Debug)]
pub enum InstanceClaim {
    /// 本行程是第一個實例；保留此守衛直到結束
    Primary(SingleInstanceGuard),
    /// 已有其他實例持有同名 mutex
    AlreadyRunning,
}

/// 以具名 mutex 判斷本行程是否為唯一實例。
///
/// # Errors
/// `CreateMutexW` 失敗（例如名稱被其他型別的核心物件佔用）時回傳 [`DesktopError`]。
pub fn claim_single_instance(mutex_name: &str) -> Result<InstanceClaim, DesktopError> {
    let name = HSTRING::from(mutex_name);
    // SAFETY: `name` 為以 NUL 結尾的 UTF-16 字串並存活至呼叫返回；不傳安全性描述元（預設 ACL）。
    // `CreateMutexW` 成功時，緊接著讀取的 `GetLastError` 反映的就是這次呼叫（同名物件已存在時為
    // `ERROR_ALREADY_EXISTS`，此時仍會回傳指向既有物件的有效控制代碼，必須關閉）。
    unsafe {
        let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr()))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            return Ok(InstanceClaim::AlreadyRunning);
        }
        Ok(InstanceClaim::Primary(SingleInstanceGuard { handle }))
    }
}

/// 「開啟管理中心」註冊訊息的識別碼（同一工作階段內所有行程取得的值相同；失敗時為 0）。
#[must_use]
pub fn activation_message_id() -> u32 {
    let name = HSTRING::from(ACTIVATE_MESSAGE_NAME);
    // SAFETY: 傳入以 NUL 結尾、存活至呼叫返回的 UTF-16 字串。
    unsafe { RegisterWindowMessageW(PCWSTR(name.as_ptr())) }
}

/// 「正常結束」註冊訊息的識別碼（失敗時為 0）。
#[must_use]
pub fn quit_message_id() -> u32 {
    let name = HSTRING::from(QUIT_MESSAGE_NAME);
    // SAFETY: 傳入以 NUL 結尾、存活至呼叫返回的 UTF-16 字串。
    unsafe { RegisterWindowMessageW(PCWSTR(name.as_ptr())) }
}

/// 通知既有實例開啟管理中心：尋找其系統匣控制視窗並張貼 [`ACTIVATE_MESSAGE_NAME`]。
///
/// 既有實例可能還在啟動中（尚未建立系統匣視窗），因此最多等待 `timeout`。成功張貼回傳 `true`。
#[must_use]
pub fn notify_running_instance(timeout: Duration) -> bool {
    notify_window_class(
        crate::tray::TRAY_WINDOW_CLASS_NAME,
        activation_message_id(),
        timeout,
    )
}

/// 請既有實例正常結束：張貼 [`QUIT_MESSAGE_NAME`] 給它的系統匣控制視窗。成功張貼回傳 `true`。
#[must_use]
pub fn request_running_instance_quit(timeout: Duration) -> bool {
    notify_window_class(
        crate::tray::TRAY_WINDOW_CLASS_NAME,
        quit_message_id(),
        timeout,
    )
}

/// 等待持有 `mutex_name` 的既有實例結束（同名 mutex 不再存在）；`timeout` 內結束回傳 `true`。
#[must_use]
pub fn wait_for_instance_exit(mutex_name: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        // 取得成功代表已沒有其他行程持有；守衛立即丟棄，不影響之後啟動的新實例
        if let Ok(InstanceClaim::Primary(guard)) = claim_single_instance(mutex_name) {
            drop(guard);
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 找到指定視窗類別的頂層視窗並張貼 `message`（拆出類別名稱以便測試）。
fn notify_window_class(class_name: &str, message: u32, timeout: Duration) -> bool {
    if message == 0 {
        return false;
    }
    let class = HSTRING::from(class_name);
    let deadline = Instant::now() + timeout;
    loop {
        // SAFETY: `class` 存活至呼叫返回；`FindWindowW` 只讀取字串。找到的視窗屬於其他行程，
        // 只對它張貼訊息（不解參考任何指標）；`pid` 為本函式的區域變數。
        let posted = unsafe {
            match FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) {
                Ok(hwnd) if !hwnd.0.is_null() => {
                    let mut pid = 0u32;
                    let _ = GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
                    // 使用者剛啟動本行程，本行程擁有前景權限；轉交給既有實例，讓它能把管理中心帶到前景
                    if pid != 0 {
                        let _ = AllowSetForegroundWindow(pid);
                    }
                    PostMessageW(Some(hwnd), message, WPARAM(0), LPARAM(0)).is_ok()
                }
                _ => false,
            }
        };
        if posted {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_claim_of_the_same_name_reports_already_running_until_released() {
        let name = format!("Local\\DeskKit.SingleInstance.Test.{}", std::process::id());
        let first = claim_single_instance(&name).expect("first claim");
        assert!(matches!(first, InstanceClaim::Primary(_)));
        let second = claim_single_instance(&name).expect("second claim");
        assert!(matches!(second, InstanceClaim::AlreadyRunning));
        drop(first);
        // 第一個實例結束（控制代碼關閉）後即可重新取得
        let third = claim_single_instance(&name).expect("third claim");
        assert!(matches!(third, InstanceClaim::Primary(_)));
    }

    #[test]
    fn production_name_is_session_local() {
        assert!(SINGLE_INSTANCE_MUTEX_NAME.starts_with("Local\\"));
    }

    #[test]
    fn activation_message_is_registered_and_stable() {
        let a = activation_message_id();
        assert!(a >= 0xC000, "registered messages live in 0xC000..=0xFFFF");
        assert_eq!(a, activation_message_id());
    }

    #[test]
    fn notify_gives_up_when_no_instance_window_exists() {
        let started = Instant::now();
        assert!(!notify_window_class(
            "DeskKitNoSuchWindowClassForTests",
            activation_message_id(),
            Duration::from_millis(250)
        ));
        assert!(started.elapsed() >= Duration::from_millis(200));
    }

    #[test]
    fn quit_message_is_distinct_and_waiting_ends_when_the_instance_releases() {
        let quit = quit_message_id();
        assert!(quit >= 0xC000);
        assert_ne!(quit, activation_message_id());

        let name = format!(
            "Local\\DeskKit.SingleInstance.QuitTest.{}",
            std::process::id()
        );
        let held = claim_single_instance(&name).expect("claim");
        // 仍有實例持有：逾時回報 false
        assert!(!wait_for_instance_exit(&name, Duration::from_millis(250)));
        drop(held);
        assert!(wait_for_instance_exit(&name, Duration::from_secs(2)));
    }
}
