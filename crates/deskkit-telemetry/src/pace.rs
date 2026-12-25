//! 採集的節拍（純邏輯）：每一拍都落在系統時鐘的整拍之後不久，間隔固定。
//!
//! 每秒一拍時對齊整秒，每 0.5 秒時對齊整秒與半秒，每 2 秒時對齊偶數秒。UI 執行緒的整秒喚醒
//! 因此能與遙測合併成一次（`FP-11`）。
//!
//! 頻道是否到期以「第幾拍」（[`Pace::slot`]）計算，不用實際醒來的時間：計時器早或晚幾十毫秒，
//! 不會讓間隔剛好等於週期的頻道漏掉一拍。

#![forbid(unsafe_code)]

use deskkit_common::update_rate::UpdateRate;

/// 採集落在每一個整拍之後的毫秒數（UI 執行緒在整秒後稍等遙測，合併成一次喚醒）。
pub const SECOND_PHASE_MS: u32 = 5;

/// 每一拍允許偏離整拍的範圍（相位 5 ms 加上合併計時器最多 50 ms 的延後，再留一點餘裕）；
/// 超出時重新對齊。必須小於 UI 執行緒等待遙測的時間（75 ms）。
pub const PHASE_TOLERANCE_MS: u32 = 60;

/// Windows 省電模式期間的週期；比每一種更新速度都慢。
const BATTERY_SAVER_PERIOD_MS: u32 = 3_000;

/// 目前的節拍。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pace {
    /// 週期 (ms)
    pub period_ms: u32,
    /// Windows 合併計時器可以延後的時間 (ms)
    pub tolerance_ms: u32,
}

impl Pace {
    /// 使用者選的更新速度；Windows 省電模式開啟時一律放慢。
    #[must_use]
    pub const fn new(rate: UpdateRate, battery_saver: bool) -> Self {
        if battery_saver {
            Self {
                period_ms: BATTERY_SAVER_PERIOD_MS,
                tolerance_ms: 150,
            }
        } else {
            Self {
                period_ms: rate.period_ms(),
                tolerance_ms: 50,
            }
        }
    }

    /// `now` 屬於哪一拍（該拍的 Unix 毫秒）；早到 [`PHASE_TOLERANCE_MS`] 以內算下一拍。
    #[must_use]
    pub const fn slot(self, now_unix_ms: u64) -> u64 {
        let period = self.period_ms as u64;
        (now_unix_ms + PHASE_TOLERANCE_MS as u64) / period * period
    }

    /// 這一拍是否偏離整拍太多，計時器要重新對齊。
    #[must_use]
    pub const fn needs_rephase(self, now_unix_ms: u64) -> bool {
        let slot = self.slot(now_unix_ms);
        now_unix_ms < slot || now_unix_ms - slot > self.latest_ms()
    }

    /// 一拍最晚落在整拍之後多久。
    const fn latest_ms(self) -> u64 {
        // 省電模式的合併範圍比平常大
        (if self.tolerance_ms > 50 {
            SECOND_PHASE_MS + self.tolerance_ms
        } else {
            PHASE_TOLERANCE_MS
        }) as u64
    }

    /// 距離下一個還沒處理的拍的毫秒數；`last_beat` 為最近處理過的一拍（[`Self::slot`]）。
    ///
    /// 不在節拍上重新啟動計時器時（改變更新速度、恢復），即將到來或剛過幾毫秒的那一拍不會漏掉。
    #[must_use]
    pub fn ms_until_next(self, now_unix_ms: u64, last_beat: Option<u64>) -> u32 {
        let period = u64::from(self.period_ms);
        let mut beat = now_unix_ms / period * period;
        // 剛過的一拍還來得及
        if now_unix_ms - beat > u64::from(PHASE_TOLERANCE_MS) {
            beat += period;
        }
        // 時鐘往回調時，上一拍可能在很久以後：不等它
        if let Some(last) = last_beat.filter(|&last| last <= now_unix_ms + period) {
            while beat <= last {
                beat += period;
            }
        }
        let due = beat + u64::from(SECOND_PHASE_MS);
        u32::try_from(due.saturating_sub(now_unix_ms).max(1)).unwrap_or(self.period_ms)
    }

    /// `now` 之後的第一個整秒是否也是一拍。
    #[must_use]
    pub const fn beats_on_next_second(self, now_unix_ms: u64) -> bool {
        ((now_unix_ms / 1_000 + 1) * 1_000) % self.period_ms as u64 == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 1_796_901_472_000;

    /// 可重現的亂數。
    struct Noise(u64);

    impl Noise {
        fn next(&mut self, below: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % below
        }
    }

    /// 照工作執行緒的做法跑一段時間：週期計時器有誤差與漂移，偏離時重新對齊。回傳每一拍醒來的時間。
    fn run(pace: Pace, for_ms: u64, drift_per_tick: i64, jitter: u64) -> Vec<u64> {
        let mut noise = Noise(7);
        let start = START + 123;
        let mut due = start + u64::from(pace.ms_until_next(start, None));
        let mut wakes = Vec::new();
        while due < start + for_ms {
            let now = due + noise.next(jitter);
            wakes.push(now);
            due = if pace.needs_rephase(now) {
                now + u64::from(pace.ms_until_next(now, Some(pace.slot(now))))
            } else {
                due.saturating_add_signed(i64::from(pace.period_ms) + drift_per_tick)
            };
        }
        wakes
    }

    #[test]
    fn ticks_are_even_and_on_the_beat_at_every_rate() {
        for (rate, per_minute) in UpdateRate::ALL.into_iter().zip([30, 60, 120]) {
            let pace = Pace::new(rate, false);
            for drift in [-2, 0, 1, 3] {
                let wakes = run(pace, 600_000, drift, 50);
                let count = wakes.len() as u64;
                assert!(
                    count.abs_diff(per_minute * 10) <= 1,
                    "{rate:?} drift {drift}: {count}"
                );
                for pair in wakes.windows(2) {
                    let slots = [pace.slot(pair[0]), pace.slot(pair[1])];
                    assert_eq!(slots[1] - slots[0], u64::from(pace.period_ms));
                }
                for now in wakes {
                    // 每一拍都在整拍附近，最多多出一次漂移與抖動
                    let late = now.abs_diff(pace.slot(now));
                    assert!(late <= 5 + 60 + 50, "{rate:?}: {late}");
                }
            }
        }
    }

    #[test]
    fn beats_fall_on_whole_and_half_seconds_and_even_seconds() {
        // 節拍上重新對齊：這一拍已經處理過
        let after = |rate, now| {
            let pace = Pace::new(rate, false);
            now + u64::from(pace.ms_until_next(now, Some(pace.slot(now))))
        };
        assert_eq!(after(UpdateRate::Standard, START + 700), START + 1_005);
        assert_eq!(after(UpdateRate::Fast, START + 5), START + 505);
        assert_eq!(after(UpdateRate::Fast, START + 520), START + 1_005);
        assert_eq!(after(UpdateRate::Saver, START + 1_300), START + 2_005);
        // 早到幾毫秒算在這一拍，不會馬上再醒一次
        assert_eq!(after(UpdateRate::Standard, START + 995), START + 2_005);
        // 遲到很久：下一拍仍在整拍
        assert_eq!(after(UpdateRate::Fast, START + 460), START + 1_005);
        assert_eq!(after(UpdateRate::Fast, START + 430), START + 505);
    }

    /// 不在節拍上重新啟動計時器（例如剛改變更新速度）：即將到來與剛過的一拍都不會漏掉。
    #[test]
    fn arming_between_beats_does_not_skip_the_next_one() {
        let pace = Pace::new(UpdateRate::Standard, false);
        let after = |now, last| now + u64::from(pace.ms_until_next(now, last));
        let last = Some(START);
        assert_eq!(after(START + 990, last), START + 1_005);
        assert_eq!(after(START + 941, None), START + 1_005);
        // 整秒剛過、計時器還沒觸發
        assert_eq!(after(START + 1_002, last), START + 1_005);
        assert_eq!(after(START + 1_030, last), START + 1_031);
        // 這一拍已經處理過：等下一拍
        assert_eq!(after(START + 1_030, Some(START + 1_000)), START + 2_005);
        // 時鐘往回調一小時
        assert_eq!(after(START + 300, Some(START + 3_600_000)), START + 1_005);
    }

    #[test]
    fn a_slow_or_late_tick_never_drops_a_channel_that_is_due_every_beat() {
        // 間隔剛好等於週期的頻道：以拍數計算，抖動不會讓它隔拍才到期
        let pace = Pace::new(UpdateRate::Standard, false);
        let mut last = pace.slot(START + 55);
        for second in 1..100_u64 {
            let now = START + second * 1_000 + second * 37 % 60;
            let slot = pace.slot(now);
            assert_eq!(slot - last, 1_000);
            last = slot;
        }
    }

    #[test]
    fn battery_saver_is_slower_than_every_choice() {
        for rate in UpdateRate::ALL {
            let saver = Pace::new(rate, true);
            assert_eq!(saver.period_ms, 3_000);
            assert!(saver.period_ms > rate.period_ms());
            // 合併範圍較大，不因此反覆重新對齊
            assert!(!saver.needs_rephase(saver.slot(START) + 150));
        }
    }

    #[test]
    fn the_ui_only_waits_for_telemetry_on_seconds_that_have_a_beat() {
        let even = START / 2_000 * 2_000;
        let saver = Pace::new(UpdateRate::Saver, false);
        assert!(!saver.beats_on_next_second(even + 10));
        assert!(saver.beats_on_next_second(even + 1_010));
        for rate in [UpdateRate::Standard, UpdateRate::Fast] {
            assert!(Pace::new(rate, false).beats_on_next_second(even + 510));
        }
    }

    #[test]
    fn the_old_quarter_second_timer_gave_uneven_ticks() {
        // 對照：以前的 250 ms 計時器每次偏離整秒就重新對齊，一秒兩拍而且間隔不等
        let mut now = START + 5;
        let mut phases = Vec::new();
        for _ in 0..6 {
            phases.push(now % 1_000);
            now = if now % 1_000 > 60 {
                now / 1_000 * 1_000 + 1_005
            } else {
                now + 250
            };
        }
        assert_eq!(phases, [5, 255, 5, 255, 5, 255]);
    }
}
