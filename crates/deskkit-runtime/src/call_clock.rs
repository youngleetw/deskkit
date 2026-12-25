//! 高頻與低頻回呼的時間上限：算小工具自己用掉的處理器時間，不算它等處理器的時間。
//!
//! 回呼在 UI 執行緒上執行。電腦忙碌時 Windows 會讓這條執行緒停下幾百毫秒，正常只要 0.1 ms 的回呼
//! 因此超過牆鐘期限；中止它沒有好處（停下的時間已經過去，剩下的工作不到 1 ms），卻要重建整個沙盒，
//! 累計幾次還會被當成故障而暫停。所以期限到了先看處理器時間：
//!
//! - 用掉的處理器時間達預算：真的在忙，中止並記為故障；
//! - 還沒用到：延長一個 tick 再看，最多延長 [`MAX_EXTRA_TICKS`] 次。tick 只在小工具執行中才會被檢查，
//!   一次停很久只算一次，恢復後通常立刻做完。
//!
//! 沒有處理器時間可讀時（宿主沒有提供、或讀取失敗）維持只看牆鐘。

#![forbid(unsafe_code)]

use std::time::Duration;

use wasmtime::UpdateDeadline;

/// 讀取目前執行緒到現在為止用掉的處理器時間；讀不到時為 `None`。
pub type ThreadCpuClock = fn() -> Option<Duration>;

/// 處理器時間還沒用完時，最多再延長幾個 tick（每個 100 ms）。加上原本的期限，
/// 高頻回呼最久約 1 秒、低頻回呼約 1.8 秒。
pub(crate) const MAX_EXTRA_TICKS: u32 = 8;

/// 處理器時間沒用完，但延長到上限仍沒做完。
#[derive(Debug, thiserror::Error)]
#[error("the PC was too busy to run the widget")]
pub(crate) struct Stalled;

/// 一次呼叫的處理器時間帳。
#[derive(Debug, Default)]
pub(crate) struct CallClock {
    source: Option<ThreadCpuClock>,
    started: Option<Duration>,
    budget: Duration,
    extended: u32,
}

impl CallClock {
    pub fn new(source: Option<ThreadCpuClock>) -> Self {
        Self {
            source,
            ..Self::default()
        }
    }

    /// 開始一次呼叫；`budget_us` 是這類呼叫可用的處理器時間。
    pub fn begin(&mut self, budget_us: u64) {
        self.started = self.source.and_then(|read| read());
        self.budget = Duration::from_micros(budget_us);
        self.extended = 0;
    }

    /// 這次呼叫到現在用掉的處理器時間。
    pub fn used(&self) -> Option<Duration> {
        let now = self.source.and_then(|read| read())?;
        Some(now.saturating_sub(self.started?))
    }

    /// epoch 期限到了：中止或再給一個 tick。
    pub fn at_deadline(&mut self) -> wasmtime::Result<UpdateDeadline> {
        match self.used() {
            Some(used) if used < self.budget => {
                if self.extended >= MAX_EXTRA_TICKS {
                    return Err(wasmtime::Error::new(Stalled));
                }
                self.extended += 1;
                Ok(UpdateDeadline::Continue(1))
            }
            _ => Ok(UpdateDeadline::Interrupt),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::unnecessary_wraps)] // 型別須與 `ThreadCpuClock` 相同
    fn idle() -> Option<Duration> {
        Some(Duration::from_secs(7))
    }

    #[test]
    fn a_waiting_call_is_extended_a_limited_number_of_times() {
        let mut clock = CallClock::new(Some(idle));
        for _ in 0..2 {
            clock.begin(50_000);
            for _ in 0..MAX_EXTRA_TICKS {
                assert!(matches!(
                    clock.at_deadline(),
                    Ok(UpdateDeadline::Continue(1))
                ));
            }
            assert!(clock.at_deadline().is_err_and(|e| e.is::<Stalled>()));
        }
    }

    #[test]
    fn without_a_cpu_clock_the_wall_clock_deadline_stands() {
        let mut clock = CallClock::new(None);
        clock.begin(50_000);
        assert_eq!(clock.used(), None);
        assert!(matches!(clock.at_deadline(), Ok(UpdateDeadline::Interrupt)));
        // 預算用完也一樣
        let mut clock = CallClock::new(Some(idle));
        clock.begin(0);
        assert!(matches!(clock.at_deadline(), Ok(UpdateDeadline::Interrupt)));
    }
}
