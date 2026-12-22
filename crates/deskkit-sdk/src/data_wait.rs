//! 沒有資料時的共用說法：還在等待寫「更新中…」，等了一段時間仍沒有就寫「無資料」。
#![forbid(unsafe_code)]

/// 還在等待第一筆資料。
pub const UPDATING_TEXT: &str = "更新中…";
/// 等待結束仍沒有資料。
pub const NO_DATA_TEXT: &str = "無資料";
/// 從收到第一個批次起算，等待多久才算沒有資料。
const WAIT_MS: u64 = 5_000;

/// 小工具等待第一筆資料的計時：時間由宿主送來的遙測批次推進。
#[derive(Debug, Clone, Default)]
pub struct DataWait {
    since_ms: Option<u64>,
    expired: bool,
}

impl DataWait {
    /// 記下這一批的時間與卡片目前有沒有資料；說法改變而需要重繪時回傳 `true`。
    pub fn observe(&mut self, now_ms: u64, has_data: bool) -> bool {
        if has_data {
            *self = Self::default();
            return false;
        }
        // 系統時間被往回調時從新的時間起算
        let since = self.since_ms.map_or(now_ms, |since| since.min(now_ms));
        self.since_ms = Some(since);
        let expired = self.expired || now_ms - since >= WAIT_MS;
        std::mem::replace(&mut self.expired, expired) != expired
    }

    /// 重新開始等待（例如切換模式之後）。
    pub fn restart(&mut self) {
        *self = Self::default();
    }

    /// 目前該顯示的說法。
    #[must_use]
    pub const fn label(&self) -> &'static str {
        if self.expired {
            NO_DATA_TEXT
        } else {
            UPDATING_TEXT
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_turns_into_no_data_once_and_restarts_with_fresh_data() {
        let mut wait = DataWait::default();
        assert_eq!(wait.label(), UPDATING_TEXT);
        assert!(!wait.observe(10_000, false));
        assert!(!wait.observe(14_999, false));
        assert_eq!(wait.label(), UPDATING_TEXT);
        assert!(wait.observe(15_000, false));
        assert!(!wait.observe(16_000, false));
        assert_eq!(wait.label(), NO_DATA_TEXT);
        // 有資料後重新起算
        assert!(!wait.observe(17_000, true));
        assert!(!wait.observe(18_000, false));
        assert_eq!(wait.label(), UPDATING_TEXT);
        // 系統時間往回調：不會溢位，也不會立刻當成等完了
        assert!(!wait.observe(1_000, false));
        assert_eq!(wait.label(), UPDATING_TEXT);
    }
}
