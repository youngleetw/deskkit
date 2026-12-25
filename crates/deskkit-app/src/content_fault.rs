//! 小工具這一次沒有交出畫面時：保留上一次的畫面，很快再試一次，不等下一拍遙測。
//! 已暫停執行的小工具不在此重試，由熔斷器的冷卻時間決定。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use super::RetryBackoff;

/// 第一次重試前的等待時間；之後每次加倍。
const RETRY_BASE: Duration = Duration::from_millis(250);
/// 兩次重試之間最久的間隔。
const RETRY_MAX: Duration = Duration::from_secs(30);

/// 一張卡片拿不到內容的狀態。
pub(super) struct ContentFault {
    retry: RetryBackoff,
    paused: bool,
}

impl Default for ContentFault {
    fn default() -> Self {
        Self {
            retry: RetryBackoff::new(RETRY_BASE, RETRY_MAX),
            paused: false,
        }
    }
}

impl ContentFault {
    /// 記錄一次失敗；`paused` 表示小工具已暫停執行。回傳要不要寫進日誌（暫停期間只記一次）。
    pub fn failed(&mut self, paused: bool, now: Instant) -> bool {
        let news = !(paused && self.paused);
        self.paused = paused;
        if paused {
            self.retry.record_success();
        } else {
            let _ = self.retry.record_failure(now);
        }
        news
    }

    /// 小工具又交出畫面了。
    pub fn recovered(&mut self) {
        *self = Self::default();
    }

    /// 下一次主動重試的時間；沒有失敗或已暫停時為 `None`。
    pub fn next_retry(&self) -> Option<Instant> {
        self.retry.next_at
    }

    /// 該再請小工具畫一次了；每次重試只回報一次，之後由卡片的重畫標記記住。
    pub fn take_retry(&mut self, now: Instant) -> bool {
        let due = self.next_retry().is_some_and(|at| now >= at);
        if due {
            self.retry.next_at = None;
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missed_picture_is_asked_for_again_soon_and_less_often_if_it_keeps_failing() {
        let mut now = Instant::now();
        let mut fault = ContentFault::default();
        assert!(!fault.take_retry(now));
        let mut waits = Vec::new();
        for _ in 0..9 {
            assert!(fault.failed(false, now));
            assert!(!fault.take_retry(now), "不可沒有間隔地重試");
            let at = fault.next_retry().expect("會再試");
            waits.push(at.duration_since(now).as_millis());
            now = at;
            assert!(fault.take_retry(now));
            assert_eq!(fault.next_retry(), None, "主迴圈不為同一次重試一直醒來");
        }
        assert_eq!(waits[..3], [250, 500, 1000]);
        assert_eq!(waits[8], 30_000);
        fault.recovered();
        assert_eq!(fault.next_retry(), None);
    }

    #[test]
    fn a_paused_widget_waits_for_the_breaker_and_is_logged_once() {
        let now = Instant::now();
        let mut fault = ContentFault::default();
        assert!(fault.failed(false, now));
        assert!(fault.failed(true, now));
        assert!(!fault.failed(true, now));
        assert_eq!(fault.next_retry(), None);
        fault.recovered();
        assert!(fault.failed(true, now));
    }
}
