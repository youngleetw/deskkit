//! 等待一個資料夾的內容改變：由 Windows 通知，等待期間不耗用處理器。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_FILE_NAME, FindCloseChangeNotification, FindFirstChangeNotificationW,
    FindNextChangeNotification,
};
use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};
use windows::core::PCWSTR;

struct Watch(HANDLE);

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: 這個代碼由 `FindFirstChangeNotificationW` 取得，只在這裡關閉一次。
        let _ = unsafe { FindCloseChangeNotification(self.0) };
    }
}

/// 資料夾裡有檔案新增、刪除或改名時呼叫 `changed`；它回傳 `false`、資料夾不在或無法等待時結束。
/// 開始等待之後會先呼叫一次，不漏掉之前的改變。
pub(crate) fn each_change(folder: &Path, mut changed: impl FnMut() -> bool) {
    let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `path` 是以 NUL 結尾的字串，在呼叫期間有效。
    let handle = unsafe {
        FindFirstChangeNotificationW(PCWSTR(path.as_ptr()), false, FILE_NOTIFY_CHANGE_FILE_NAME)
    };
    let Ok(handle) = handle else {
        return;
    };
    let watch = Watch(handle);
    while changed() {
        // SAFETY: `watch` 在迴圈期間一直有效，沒有別人關閉它。
        if unsafe { WaitForSingleObject(watch.0, INFINITE) } != WAIT_OBJECT_0 {
            return;
        }
        // 先準備下一次通知再處理這一次：處理期間的改變會立刻再通知
        // SAFETY: 同上。
        if unsafe { FindNextChangeNotification(watch.0) }.is_err() {
            return;
        }
    }
}
