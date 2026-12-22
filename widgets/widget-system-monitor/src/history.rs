//! 依時間分格的走勢紀錄。
//!
//! 宿主每秒推送 2–4 批資料、間隔也不固定，因此以批次時間戳分格：一格永遠代表固定的時間，
//! 「過去 N 秒」與峰值才與畫面上的曲線相符，不受推送頻率影響。

use std::cell::Cell;
use std::collections::VecDeque;

/// 走勢最多的格數。
const MAX_SLOTS: usize = 60;
/// 超過這段時間沒有資料就重新起算：中間發生什麼並不知道，不把前後兩段接成一條線。
const MAX_GAP_MS: u64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Slot {
    /// 這一格最後一筆讀數
    last: f32,
    /// 這一格的最高讀數
    max: f32,
}

/// 一項指標的走勢，值為 0–100 的整數百分比。
#[derive(Debug)]
pub struct History {
    slots: VecDeque<Slot>,
    /// 最新一格的時間編號（時間戳除以格長）
    newest: u64,
    step_ms: u64,
    max_step_ms: u64,
    last_ms: u64,
    /// 上一次繪製的版面是否畫出這條走勢
    drawn: Cell<bool>,
}

impl History {
    /// 每秒一格、最長 60 秒。
    pub const fn seconds() -> Self {
        Self::with_steps(1_000, 1_000)
    }

    /// 最長 30 分鐘：從約 2 秒一格開始，每次滿格就把兩格併成一格，直到 30 秒一格。
    /// 剛開始就看得到曲線，不必等上好幾分鐘。
    pub const fn half_hour() -> Self {
        Self::with_steps(1_875, 30_000)
    }

    const fn with_steps(step_ms: u64, max_step_ms: u64) -> Self {
        Self {
            slots: VecDeque::new(),
            newest: 0,
            step_ms,
            max_step_ms,
            last_ms: 0,
            drawn: Cell::new(true),
        }
    }

    /// 記下一筆讀數；回傳畫面上的走勢是否因此改變（沒有畫出走勢時一律為 `false`）。
    pub fn record(&mut self, now_ms: u64, pct: f32) -> bool {
        let slot = now_ms / self.step_ms;
        let gap = now_ms.saturating_sub(self.last_ms);
        let restart =
            self.slots.is_empty() || slot < self.newest || gap > MAX_GAP_MS.max(self.step_ms * 2);
        self.last_ms = now_ms;
        let changed = if restart {
            self.slots.clear();
            self.newest = slot;
            self.slots.push_back(Slot {
                last: pct,
                max: pct,
            });
            true
        } else {
            self.extend_to(slot, pct)
        };
        self.compact();
        changed && self.drawn.get()
    }

    /// 補齊到 `slot` 並寫入讀數。短暫沒有資料的格子沿用前一個讀數。
    fn extend_to(&mut self, slot: u64, pct: f32) -> bool {
        let fresh = Slot {
            last: pct,
            max: pct,
        };
        if slot == self.newest {
            let Some(newest) = self.slots.back_mut() else {
                return false;
            };
            let next = Slot {
                last: pct,
                max: newest.max.max(pct),
            };
            let changed = *newest != next;
            *newest = next;
            return changed;
        }
        // 滿格且整條都是同一個值：往前推一格，畫面仍然一樣
        let changed = self.slots.len() < MAX_SLOTS || self.slots.iter().any(|s| *s != fresh);
        let last = self.slots.back().map_or(pct, |s| s.last);
        while self.newest < slot {
            if self.slots.len() == MAX_SLOTS {
                self.slots.pop_front();
            }
            self.newest += 1;
            self.slots.push_back(if self.newest == slot {
                fresh
            } else {
                Slot { last, max: last }
            });
        }
        changed
    }

    /// 滿格時把相鄰兩格併成一格、格長加倍，直到最長格長。
    fn compact(&mut self) {
        while self.slots.len() >= MAX_SLOTS && self.step_ms < self.max_step_ms {
            let first = self.newest + 1 - self.slots.len() as u64;
            let mut merged: VecDeque<Slot> = VecDeque::with_capacity(MAX_SLOTS);
            let mut current = None;
            for (index, slot) in (first..).zip(&self.slots) {
                match merged.back_mut() {
                    Some(back) if current == Some(index / 2) => {
                        back.last = slot.last;
                        back.max = back.max.max(slot.max);
                    }
                    _ => merged.push_back(*slot),
                }
                current = Some(index / 2);
            }
            self.slots = merged;
            self.newest /= 2;
            self.step_ms *= 2;
        }
    }

    /// 清除所有讀數。
    pub fn clear(&mut self) {
        self.slots.clear();
    }

    /// 開始產生新版面：還沒有人畫出這條走勢。
    pub fn begin_frame(&self) {
        self.drawn.set(false);
    }

    /// 走勢圖的點（`0.0..=1.0`，由舊到新）；呼叫即表示這個版面畫出走勢。
    pub fn points(&self) -> Vec<f32> {
        self.drawn.set(true);
        self.slots.iter().map(|s| s.last / 100.0).collect()
    }

    /// 期間的最高讀數（%），含同一格內被後續讀數蓋過的高點。
    pub fn peak(&self) -> f32 {
        self.slots.iter().map(|s| s.max).fold(0.0, f32::max)
    }

    /// 走勢實際涵蓋的時間（`過去 24 秒`、`過去 30 分鐘`）。
    pub fn span(&self) -> String {
        let seconds = (self.slots.len() as u64 * self.step_ms).div_ceil(1_000);
        if seconds < 120 {
            format!("過去 {seconds} 秒")
        } else {
            format!("過去 {} 分鐘", seconds / 60)
        }
    }
}

/// 持續沒有資料多久才算真的沒有：啟動初期與偶爾漏一拍不算。
#[derive(Debug, Default)]
pub struct Presence {
    since_ms: Option<u64>,
}

impl Presence {
    /// 記下這一批有沒有資料；回傳是否已可判定為沒有。
    pub fn missing(&mut self, now_ms: u64, present: bool) -> bool {
        match self.since_ms {
            Some(since) if !present && now_ms >= since => now_ms - since >= MAX_GAP_MS,
            _ => {
                self.since_ms = Some(now_ms);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 1_796_901_472_000;

    #[test]
    fn four_batches_a_second_still_mean_seconds() {
        let mut history = History::seconds();
        for quarter in 0..40_u64 {
            history.record(START + quarter * 250, 10.0);
        }
        assert_eq!(history.points().len(), 10);
        assert_eq!(history.span(), "過去 10 秒");
        for quarter in 40..400_u64 {
            history.record(START + quarter * 250, 10.0);
        }
        assert_eq!(history.span(), "過去 60 秒");
        assert_eq!(history.points().len(), 60);
    }

    /// 同一秒內先衝高再回落：曲線與目前數字一致，峰值仍記得最高點，60 秒後才離開。
    #[test]
    fn peaks_are_the_highest_reading_and_expire_with_time() {
        let mut history = History::seconds();
        history.record(START, 95.0);
        history.record(START + 250, 20.0);
        assert_eq!(history.points(), vec![0.2]);
        assert!((history.peak() - 95.0).abs() < f32::EPSILON);
        for second in 1..60 {
            history.record(START + second * 1_000, 20.0);
        }
        assert!((history.peak() - 95.0).abs() < f32::EPSILON);
        history.record(START + 60_000, 20.0);
        assert!((history.peak() - 20.0).abs() < f32::EPSILON);
    }

    #[test]
    fn irregular_batches_keep_the_time_axis() {
        let mut history = History::seconds();
        for (offset, pct) in [(0, 10.0), (900, 20.0), (1_100, 30.0), (4_050, 40.0)] {
            history.record(START + offset, pct);
        }
        // 第 2、3 秒沒有資料，沿用第 1 秒的讀數
        assert_eq!(history.points(), vec![0.2, 0.3, 0.3, 0.3, 0.4]);
        assert_eq!(history.span(), "過去 5 秒");
    }

    #[test]
    fn a_long_gap_or_a_clock_change_starts_over() {
        let mut history = History::seconds();
        history.record(START, 90.0);
        history.record(START + 1_000, 90.0);
        history.record(START + 20_000, 10.0);
        assert_eq!(history.points(), vec![0.1]);
        assert!((history.peak() - 10.0).abs() < f32::EPSILON);
        history.record(START - 60_000, 30.0);
        assert_eq!(history.points(), vec![0.3]);
        assert_eq!(history.span(), "過去 1 秒");
    }

    /// 半小時走勢：幾秒內就有曲線，任何時候標示的時間都等於真正經過的時間。
    #[test]
    fn the_half_hour_trend_starts_at_once_and_reports_true_spans() {
        let mut history = History::half_hour();
        history.record(START, 77.0);
        for second in 1..=3_600_u64 {
            history.record(START + second * 1_000, 50.0);
            let covered = history.slots.len() as u64 * history.step_ms / 1_000;
            let expected = (second + 1).min(1_800);
            assert!(
                covered.abs_diff(expected) <= 2 * history.step_ms.div_ceil(1_000),
                "第 {second} 秒標示 {covered} 秒"
            );
            if second == 10 {
                assert!(history.points().len() >= 5);
            }
            if second == 1_000 {
                assert!((history.peak() - 77.0).abs() < f32::EPSILON);
            }
        }
        assert_eq!(history.span(), "過去 30 分鐘");
        assert_eq!(history.points().len(), 60);
        assert!((history.peak() - 50.0).abs() < f32::EPSILON);
    }

    #[test]
    fn only_a_visible_change_asks_for_a_redraw() {
        let mut history = History::seconds();
        for second in 0..60 {
            assert!(history.record(START + second * 1_000, 10.0));
        }
        assert!(!history.record(START + 60_000, 10.0), "整條都一樣");
        assert!(history.record(START + 60_250, 12.0));
        assert!(!history.record(START + 60_500, 12.0));
        assert!(history.record(START + 61_000, 12.0), "起伏往左移一格");
        for second in 62..=121 {
            history.record(START + second * 1_000, 12.0);
        }
        let _ = history.record(START + 121_250, 99.0);
        for second in 122..=180 {
            history.record(START + second * 1_000, 12.0);
        }
        assert!(history.record(START + 181_000, 12.0), "高點離開畫面");
        assert!(!history.record(START + 182_000, 12.0));
        history.begin_frame();
        assert!(!history.record(START + 183_000, 50.0), "版面沒有畫走勢");
    }

    #[test]
    fn data_is_missing_only_after_a_while() {
        let mut presence = Presence::default();
        assert!(!presence.missing(START, false));
        assert!(!presence.missing(START + 4_000, false));
        assert!(presence.missing(START + 5_000, false));
        assert!(!presence.missing(START + 6_000, true));
        assert!(!presence.missing(START + 7_000, false));
    }
}
