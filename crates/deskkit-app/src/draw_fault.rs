//! 一張卡片畫不出來時只影響它自己：其他卡片照常更新，它保留上一次的畫面，依退避時間重試有限次。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use deskkit_render::RenderError;

use super::RetryBackoff;

/// 第一次重試前的等待時間；之後每次加倍。
const RETRY_BASE: Duration = Duration::from_secs(1);
/// 兩次嘗試之間最久的間隔。
const RETRY_MAX: Duration = Duration::from_secs(30);
/// 連續失敗這麼多次後不再主動重試，內容改變時才再試。
const RETRY_LIMIT: u32 = 6;

/// 一張卡片的繪製失敗狀態。
pub(super) struct DrawFault {
    retry: RetryBackoff,
    /// 等待期間有新的內容想畫
    wanted: bool,
}

impl Default for DrawFault {
    fn default() -> Self {
        Self {
            retry: RetryBackoff::new(RETRY_BASE, RETRY_MAX),
            wanted: false,
        }
    }
}

impl DrawFault {
    /// 還在等待重試：這一幀不畫，記得有內容要補。
    pub fn blocks(&mut self, now: Instant) -> bool {
        let blocked = self.retry.failures() > 0 && !self.retry.due(now);
        self.wanted |= blocked;
        blocked
    }

    /// 下一次主動重試的時間；沒有失敗或已放棄時為 `None`。
    pub fn next_retry(&self) -> Option<Instant> {
        let failures = self.retry.failures();
        (failures > 0 && (failures < RETRY_LIMIT || self.wanted))
            .then_some(self.retry.next_at)
            .flatten()
    }

    /// 該主動重試了：呼叫端把卡片標成要整張重畫。
    pub fn retry_due(&self, now: Instant) -> bool {
        self.next_retry().is_some_and(|at| now >= at)
    }
}

/// 收下一張卡片的繪製結果；失敗時回傳 `None`，由呼叫端繼續畫下一張。裝置遺失記在 `lost`。
/// 開始失敗、放棄重試與恢復各記錄一次。
pub(super) fn settle<T>(
    result: Result<T, RenderError>,
    fault: &mut DrawFault,
    lost: &mut Option<RenderError>,
    id: &str,
    now: Instant,
) -> Option<T> {
    match result {
        Ok(drawn) => {
            if fault.retry.failures() > 0 {
                tracing::info!(id, "卡片恢復繪製");
                *fault = DrawFault::default();
            }
            Some(drawn)
        }
        Err(err @ RenderError::DeviceLost(_)) => {
            *lost = Some(err);
            None
        }
        Err(err) => {
            let _ = fault.retry.record_failure(now);
            fault.wanted = false;
            match fault.retry.failures() {
                1 => tracing::warn!(id, error = %err, "卡片繪製失敗，保留上一次的畫面，稍後重試"),
                RETRY_LIMIT => {
                    tracing::warn!(id, error = %err, "卡片一直無法繪製，內容改變時才再試");
                }
                _ => {}
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn broken() -> Result<u8, RenderError> {
        Err(RenderError::DeviceInit("BeginDraw".into()))
    }

    #[test]
    fn one_broken_card_does_not_stop_the_others() {
        let now = Instant::now();
        let mut faults = [(); 3].map(|()| DrawFault::default());
        let mut lost = None;
        let drawn: Vec<Option<u8>> = [Ok(1), broken(), Ok(3)]
            .into_iter()
            .zip(&mut faults)
            .map(|(result, fault)| settle(result, fault, &mut lost, "card", now))
            .collect();
        assert_eq!(drawn, [Some(1), None, Some(3)]);
        assert!(lost.is_none(), "不是裝置遺失，不必重建");
        assert_eq!(
            faults.each_ref().map(|f| f.next_retry().is_some()),
            [false, true, false]
        );
        // 裝置遺失照樣交給主迴圈
        let gone = Err::<u8, _>(RenderError::DeviceLost("removed".into()));
        assert_eq!(settle(gone, &mut faults[0], &mut lost, "card", now), None);
        assert!(matches!(lost, Some(RenderError::DeviceLost(_))));
        assert_eq!(faults[0].next_retry(), None);
    }

    #[test]
    fn a_broken_card_is_retried_a_limited_number_of_times() {
        let mut now = Instant::now();
        let (mut fault, mut lost) = (DrawFault::default(), None);
        assert!(!fault.blocks(now) && !fault.retry_due(now));
        let mut tries = 0;
        let _ = settle(broken(), &mut fault, &mut lost, "card", now);
        while let Some(at) = fault.next_retry() {
            assert!(at > now, "不可沒有間隔地重試");
            assert!(!fault.retry_due(now));
            now = at;
            assert!(fault.retry_due(now) && !fault.blocks(now));
            let _ = settle(broken(), &mut fault, &mut lost, "card", now);
            tries += 1;
            assert!(tries < 100);
        }
        assert_eq!(tries, RETRY_LIMIT - 1);
        // 之後有新的內容：再試一次，仍然不行就停
        assert!(fault.blocks(now));
        now = fault.next_retry().expect("有新的內容要補");
        let _ = settle(broken(), &mut fault, &mut lost, "card", now);
        assert_eq!(fault.next_retry(), None);
        // 畫得出來就完全恢復
        assert_eq!(settle(Ok(1), &mut fault, &mut lost, "card", now), Some(1));
        assert!(!fault.blocks(now) && fault.next_retry().is_none());
    }
}
