//! 小工具通知（WIT 0.2.1 `notifications`，`FP-34`）在沙盒邊界的檢查，以及交給宿主的介面。
//!
//! 沙盒端只做兩件事：確認 Manifest 宣告了 `notifications = true`，並清理內容（控制字元、長度、id 格式）。
//! 頻率上限、排程配額、使用者開關與實際送出都由宿主的 [`NotifySink`] 決定；它**同步**回答，
//! 小工具因此拿得到 `rate-limited`、`quota-exceeded` 與 `cancel-notification` 的真實結果。
//! 宿主實作只能更新記憶體中的狀態，不可在這裡做阻塞的系統呼叫（送出在主迴圈進行）。

#![forbid(unsafe_code)]

use deskkit_common::WidgetManifest;
use deskkit_common::notify_policy::{Notification, NotifyError, validate_notification_id};

/// 通知的來源小工具。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotifyOrigin<'a> {
    /// 套件 ID
    pub widget_id: &'a str,
    /// 實例鍵（第一個實例即套件 ID，其餘為 `套件 ID#n`）
    pub instance_key: &'a str,
    /// manifest 宣告 `[notifications] style = "alarm"`（只有官方小工具可以）
    pub alarm: bool,
}

/// 宿主端的通知處理（由 `deskkit-app` 實作並以 [`crate::WasmComponentHost::set_notify_sink`] 掛上）。
///
/// 收到的通知都已通過權限檢查與 [`Notification::sanitized`]。使用者關閉通知時應回傳 `Ok(())`
/// 並靜默丟棄，小工具無法藉此偵測使用者的設定。
pub trait NotifySink: Send + Sync {
    /// 立即送出一則通知。
    ///
    /// # Errors
    /// 超出頻率上限時回傳 [`NotifyError::RateLimited`]。
    fn notify(&self, origin: NotifyOrigin<'_>, n: Notification) -> Result<(), NotifyError>;

    /// 加入或覆寫（同實例同 id）一個排程。
    ///
    /// # Errors
    /// 排程配額已滿時回傳 [`NotifyError::QuotaExceeded`]；時間無效時回傳 [`NotifyError::Invalid`]。
    fn schedule(
        &self,
        origin: NotifyOrigin<'_>,
        id: &str,
        at_ms: u64,
        n: Notification,
    ) -> Result<(), NotifyError>;

    /// 取消一個排程；回傳是否真的有取消。
    fn cancel(&self, origin: NotifyOrigin<'_>, id: &str) -> bool;

    /// 取消這個實例的所有排程。
    fn cancel_all(&self, origin: NotifyOrigin<'_>);

    /// 這個實例最近的鬧鐘結果（[`deskkit_common::notify_policy::events_to_wire`] 的格式）；
    /// 附在設定字串後面交給小工具。沒有時為 `None`。
    fn events(&self, instance_key: &str) -> Option<String> {
        let _ = instance_key;
        None
    }
}

/// 沙盒端的權限與內容檢查：通過時回傳清理後的通知。
///
/// # Errors
/// 未宣告權限時回傳 [`NotifyError::PermissionDenied`]；清理後無效時回傳 [`NotifyError::Invalid`]。
pub fn check_notification(
    manifest: &WidgetManifest,
    n: Notification,
) -> Result<Notification, NotifyError> {
    if !manifest.permissions.notifications {
        return Err(NotifyError::PermissionDenied);
    }
    n.sanitized()
}

/// 排程的檢查：權限、id 格式與內容。
///
/// # Errors
/// 同 [`check_notification`]；id 不是 1..=64 個 ASCII 可見字元時回傳 [`NotifyError::Invalid`]。
pub fn check_scheduled(
    manifest: &WidgetManifest,
    id: &str,
    n: Notification,
) -> Result<Notification, NotifyError> {
    let n = check_notification(manifest, n)?;
    validate_notification_id(id)?;
    Ok(n)
}
