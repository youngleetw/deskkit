//! 設定檔與版面儲存失敗的回報：每次失敗都寫 warn 日誌；管理中心的狀態橫幅只提示一次
//! （直到下一次失敗才再提示），不會每個影格重複跳出。

#![forbid(unsafe_code)]

use std::fmt::Display;
use std::sync::Mutex;

/// 尚未提示的失敗（`None` = 沒有新的失敗）。
static PENDING: Mutex<Option<String>> = Mutex::new(None);

/// 管理中心狀態橫幅的文字。
pub const SAVE_FAILED_NOTICE: &str = "有設定或桌面排版無法寫入磁碟，變更可能在重新啟動後遺失。請確認磁碟空間與資料夾權限（詳見日誌）";

/// 尚未提示的其他訊息（例如解除安裝後有資料刪不掉）。
static MESSAGE: Mutex<Option<String>> = Mutex::new(None);

/// 記下一則要告訴使用者的話：管理中心開著時顯示在狀態橫幅，否則由系統匣通知。
pub fn record_message(text: String) {
    *MESSAGE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(text);
}

/// 取出待提示的訊息（只回傳一次）。
#[must_use]
pub fn take_message() -> Option<String> {
    MESSAGE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
}

fn remember(what: String) {
    let mut pending = PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *pending = Some(what);
}

/// 記錄一次小工具設定檔儲存失敗。
pub fn record_config_failure(widget_id: &str, err: &dyn Display) {
    tracing::warn!(widget_id, error = %err, "小工具設定檔儲存失敗");
    remember(format!("config:{widget_id}"));
}

/// 記錄一次桌面版面儲存失敗。
pub fn record_layout_failure(err: &dyn Display) {
    tracing::warn!(error = %err, "桌面排版儲存失敗");
    remember("layout".to_string());
}

/// 取出待提示的橫幅文字（每次失敗只回傳一次）。
#[must_use]
pub fn take_notice() -> Option<&'static str> {
    PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
        .map(|_| SAVE_FAILED_NOTICE)
}

/// 儲存結果的便利處理：失敗時記錄（設定檔）。
pub fn check_config<E: Display>(widget_id: &str, result: Result<(), E>) {
    if let Err(err) = result {
        record_config_failure(widget_id, &err);
    }
}

/// 儲存結果的便利處理：失敗時記錄（版面）。
pub fn check_layout<E: Display>(result: Result<(), E>) {
    if let Err(err) = result {
        record_layout_failure(&err);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_announced_once() {
        let _ = take_notice();
        check_config::<String>("com.example.a", Ok(()));
        assert_eq!(take_notice(), None);
        check_config("com.example.a", Err("disk full"));
        check_layout(Err("disk full"));
        assert_eq!(take_notice(), Some(SAVE_FAILED_NOTICE));
        assert_eq!(take_notice(), None, "同一批失敗只提示一次");
    }
}
