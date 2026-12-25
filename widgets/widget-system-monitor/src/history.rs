//! 依時間分格的走勢紀錄。
//!
//! 宿主依「更新速度」每 0.5～2 秒推送一批資料、間隔也不固定，因此以批次時間戳分格：一格永遠代表固定的時間，
//! 「過去 N 秒」與峰值才與畫面上的曲線相符，不受推送頻率影響。

use std::cell::Cell;
use std::collections::VecDeque;

use deskkit_sdk::{NO_SAMPLE, SlotClock, WidgetSize};

/// 保存的格數，也是最寬的走勢圖的點數。
const MAX_SLOTS: usize = 45;
/// 超過這段時間沒有資料就重新起算：中間發生什麼並不知道，不把前後兩段接成一條線。
pub const MAX_GAP_MS: u64 = 5_000;

/// 這個尺寸的走勢圖有幾點：每一格約 6–8 DIP，線條不擠在一起，窄的圖也較快畫滿。
#[must_use]
pub fn visible_slots(size: WidgetSize) -> usize {
    let (width, height) = size.dip_dimensions();
    if width < 200.0 {
        20
    } else if width < 400.0 && height < 200.0 {
        // 左側有數據欄，圖只占約六成寬
        30
    } else {
        MAX_SLOTS
    }
}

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
    clock: SlotClock,
    step_ms: u64,
    /// 第一筆讀數的時間
    first_ms: u64,
    /// 目前的版面畫出最近幾格；峰值與涵蓋時間也只計這幾格
    visible: Cell<usize>,
    /// 上一次繪製的版面是否畫出這條走勢
    drawn: Cell<bool>,
}

impl History {
    /// 每秒一格：依尺寸顯示最近 20–45 秒。
    pub const fn seconds() -> Self {
        Self::with_step(1_000)
    }

    /// 每 10 秒一格：給變化較慢的指標，`4×2` 為 5 分鐘。格長從頭到尾不變，曲線才能一直等速往左移。
    pub const fn minutes() -> Self {
        Self::with_step(10_000)
    }

    /// 每 40 秒一格、最長 30 分鐘：給大尺寸看長時間的變化。
    pub const fn half_hour() -> Self {
        Self::with_step(40_000)
    }

    const fn with_step(step_ms: u64) -> Self {
        Self {
            slots: VecDeque::new(),
            clock: SlotClock::new(),
            step_ms,
            first_ms: 0,
            visible: Cell::new(MAX_SLOTS),
            drawn: Cell::new(true),
        }
    }

    /// 記下一筆讀數；回傳畫面上的走勢是否因此改變（沒有畫出走勢時一律為 `false`）。
    pub fn record(&mut self, now_ms: u64, pct: f32) -> bool {
        let last_ms = self.clock.last_ms();
        let restart = self.slots.is_empty()
            || now_ms + 1_000 < last_ms
            || now_ms.saturating_sub(last_ms) > MAX_GAP_MS.max(self.step_ms * 2);
        let covered = self.covered();
        let changed = if restart {
            self.slots.clear();
            self.clock.restart(now_ms);
            self.first_ms = now_ms;
            self.slots.push_back(Slot {
                last: pct,
                max: pct,
            });
            true
        } else {
            let steps = self.clock.advance(now_ms, self.step_ms);
            self.extend_by(steps, pct)
        };
        (changed || covered != self.covered()) && self.drawn.get()
    }

    /// 往前推 `steps` 格並寫入讀數。短暫沒有資料的格子沿用前一個讀數。
    fn extend_by(&mut self, steps: u64, pct: f32) -> bool {
        let fresh = Slot {
            last: pct,
            max: pct,
        };
        if steps == 0 {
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
        // 往前推一格後畫面仍然一樣：畫滿而且整條都是同一個值
        let same = self.shown().all(|s| *s == fresh);
        let changed = !(same && self.slots.len() >= self.visible.get());
        let last = self.slots.back().map_or(pct, |s| s.last);
        for step in 1..=steps {
            if self.slots.len() == MAX_SLOTS {
                self.slots.pop_front();
            }
            self.slots.push_back(if step == steps {
                fresh
            } else {
                Slot { last, max: last }
            });
        }
        changed
    }

    /// 清除所有讀數。
    pub fn clear(&mut self) {
        self.slots.clear();
    }

    /// 開始產生新版面：還沒有人畫出這條走勢；顯示的格數依尺寸而定。
    pub fn begin_frame(&self, size: WidgetSize) {
        self.drawn.set(false);
        self.visible.set(visible_slots(size));
    }

    /// 大尺寸裡的窄圖不必擠進 45 點：改畫最近 `slots` 格。同一個版面每次都給相同的值，
    /// 點數才固定；要在讀取峰值、涵蓋時間與 [`Self::points`] 之前呼叫。
    pub fn show_last(&self, slots: usize) {
        self.visible.set(slots.clamp(2, MAX_SLOTS));
    }

    /// 是否還沒有任何讀數。
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// 畫面上的格子（由舊到新）。
    fn shown(&self) -> impl Iterator<Item = &Slot> {
        let hidden = self.slots.len().saturating_sub(self.visible.get());
        self.slots.iter().skip(hidden)
    }

    /// 走勢圖的點（`0.0..=1.0`，由舊到新）；呼叫即表示這個版面畫出走勢。
    ///
    /// 一有讀數，點數就固定：還沒發生的時間在前面補 [`NO_SAMPLE`]，新的資料由右邊滑進來，
    /// 曲線不會忽然拉長或變形。補的點不是讀數，不列入 [`Self::peak`] 與 [`Self::span`]。
    /// 沒有任何讀數時為空（只畫格線）。
    pub fn points(&self) -> Vec<f32> {
        self.drawn.set(true);
        if self.slots.is_empty() {
            return Vec::new();
        }
        let padding = self.visible.get().saturating_sub(self.slots.len());
        std::iter::repeat_n(NO_SAMPLE, padding)
            .chain(self.shown().map(|s| s.last / 100.0))
            .collect()
    }

    /// 畫面上這段期間的最高讀數（%），含同一格內被後續讀數蓋過的高點。
    ///
    /// 呼叫即表示這個版面寫出由走勢算出的數字，走勢改變時要重繪。
    pub fn peak(&self) -> f32 {
        self.drawn.set(true);
        self.shown().map(|s| s.max).fold(0.0, f32::max)
    }

    /// 畫面上這段期間的平均（%，整數）；與 [`Self::peak`] 一樣視為畫出走勢。
    pub fn average(&self) -> f32 {
        self.drawn.set(true);
        let (sum, count) = self.shown().fold((0.0_f32, 0.0_f32), |(sum, count), s| {
            (sum + s.last, count + 1.0)
        });
        if count > 0.0 {
            (sum / count).round()
        } else {
            0.0
        }
    }

    /// 標籤上的涵蓋秒數；兩分鐘以上只算到整分鐘。
    fn covered(&self) -> u64 {
        let window = self.visible.get() as u64 * self.step_ms / 1_000;
        let elapsed = self.clock.last_ms().saturating_sub(self.first_ms) / 1_000 + 1;
        let seconds = elapsed.min(window);
        if seconds < 120 {
            seconds
        } else {
            seconds / 60 * 60
        }
    }

    /// 走勢實際涵蓋的時間（`過去 24 秒`、`過去 5 分鐘`）。
    pub fn span(&self) -> String {
        let seconds = self.covered();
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

    /// 前面補 0 到固定點數的走勢。
    fn padded(tail: &[f32]) -> Vec<f32> {
        let mut points = vec![NO_SAMPLE; MAX_SLOTS - tail.len()];
        points.extend_from_slice(tail);
        points
    }

    #[test]
    fn four_batches_a_second_still_mean_seconds() {
        let mut history = History::seconds();
        for quarter in 0..40_u64 {
            history.record(START + quarter * 250, 10.0);
        }
        assert_eq!((history.slots.len(), history.points().len()), (10, 45));
        assert_eq!(history.span(), "過去 10 秒");
        for quarter in 40..400_u64 {
            history.record(START + quarter * 250, 10.0);
        }
        assert_eq!(history.span(), "過去 45 秒");
        assert_eq!(history.points().len(), 45);
    }

    /// 三段更新速度與 Windows 省電模式（每 3 秒）：同一段時間都畫成一樣長的曲線。
    #[test]
    fn every_update_rate_draws_the_same_time_axis() {
        for period_ms in [500, 1_000, 2_000, 3_000_u64] {
            let mut history = History::seconds();
            let mut at = 0;
            while at <= 30_000 {
                // 每一拍都會晚到幾十毫秒
                history.record(START + at + (at / 7) % 60, 25.0);
                at += period_ms;
            }
            assert_eq!(history.points(), padded(&[0.25; 31]), "{period_ms}");
            assert_eq!(history.span(), "過去 31 秒", "{period_ms}");
        }
    }

    /// 同一秒內先衝高再回落：曲線與目前數字一致，峰值仍記得最高點，離開畫面後才忘記。
    #[test]
    fn peaks_are_the_highest_reading_and_expire_with_time() {
        let mut history = History::seconds();
        history.record(START, 95.0);
        history.record(START + 250, 20.0);
        assert_eq!(history.points(), padded(&[0.2]));
        assert!((history.peak() - 95.0).abs() < f32::EPSILON);
        for second in 1..45 {
            history.record(START + second * 1_000, 20.0);
        }
        assert!((history.peak() - 95.0).abs() < f32::EPSILON);
        history.record(START + 45_000, 20.0);
        assert!((history.peak() - 20.0).abs() < f32::EPSILON);
    }

    #[test]
    fn irregular_batches_keep_the_time_axis() {
        let mut history = History::seconds();
        for (offset, pct) in [(0, 10.0), (900, 20.0), (1_100, 30.0), (4_050, 40.0)] {
            history.record(START + offset, pct);
        }
        // 0.9 秒那一拍只是早到，算第 1 秒；第 2、3 秒沒有資料，沿用第 1 秒的讀數
        assert_eq!(history.points(), padded(&[0.1, 0.3, 0.3, 0.3, 0.4]));
        assert_eq!(history.span(), "過去 5 秒");
    }

    #[test]
    fn a_long_gap_or_a_clock_change_starts_over() {
        let mut history = History::seconds();
        history.record(START, 90.0);
        history.record(START + 1_000, 90.0);
        history.record(START + 20_000, 10.0);
        assert_eq!(history.points(), padded(&[0.1]));
        assert!((history.peak() - 10.0).abs() < f32::EPSILON);
        history.record(START - 60_000, 30.0);
        assert_eq!(history.points(), padded(&[0.3]));
        assert_eq!(history.span(), "過去 1 秒");
    }

    /// 前面補的 0 只是畫面上的留白：不是讀數，不影響峰值與涵蓋時間，也不會自己要求重畫。
    #[test]
    fn padding_is_not_a_reading() {
        let mut history = History::minutes();
        history.begin_frame(WidgetSize::Medium4x2);
        assert!(history.points().is_empty(), "沒有讀數時不畫線");
        for second in 0..25_u64 {
            history.record(START + second * 1_000, 40.0);
        }
        let points = history.points();
        assert_eq!(points.len(), 30);
        let blank = points.iter().filter(|p| p.is_sign_negative()).count();
        assert!((26..=28).contains(&blank), "{blank}");
        assert!((history.peak() - 40.0).abs() < f32::EPSILON);
        assert_eq!(history.span(), "過去 25 秒");
        for second in 25..400_u64 {
            history.record(START + second * 1_000, 40.0);
        }
        assert_eq!(history.span(), "過去 5 分鐘");
    }

    /// 峰值與涵蓋時間只計畫面上看得到的那一段。
    #[test]
    fn labels_match_the_visible_window() {
        let mut history = History::seconds();
        history.record(START, 90.0);
        for second in 1..40_u64 {
            history.record(START + second * 1_000, 30.0);
        }
        for (size, slots, span, peak) in [
            (WidgetSize::Small2x2, 20, "過去 20 秒", 30.0),
            (WidgetSize::Medium4x2, 30, "過去 30 秒", 30.0),
            (WidgetSize::Large4x4, 45, "過去 40 秒", 90.0),
        ] {
            history.begin_frame(size);
            assert_eq!(history.points().len(), slots, "{size:?}");
            assert_eq!(history.span(), span);
            assert!((history.peak() - peak).abs() < f32::EPSILON);
        }
    }

    /// 每多一格，整條曲線就往左移剛好一點，點數不變。
    #[test]
    fn every_new_slot_shifts_the_curve_by_one_point() {
        let mut history = History::seconds();
        history.record(START, 10.0);
        let mut last = history.points();
        for (second, pct) in (1..90_u64).zip([20.0, 70.0, 30.0, 55.0].into_iter().cycle()) {
            history.record(START + second * 1_000, pct);
            let now = history.points();
            assert_eq!(now[..MAX_SLOTS - 1], last[1..], "第 {second} 秒");
            last = now;
        }
    }

    /// 每拍落在整秒附近、早晚幾十毫秒：仍然每拍剛好一格，不會一次兩格、下一次不動。
    #[test]
    fn beats_near_a_whole_second_shift_the_curve_by_one_point() {
        let mut history = History::seconds();
        history.record(START - 20, 10.0);
        let mut last = history.points();
        for beat in 1..200_u32 {
            let late = [0, 40, 0, 15][beat as usize % 4];
            #[allow(clippy::cast_precision_loss)]
            history.record(
                START - 20 + u64::from(beat) * 1_000 + late,
                (beat % 97) as f32,
            );
            let now = history.points();
            assert_eq!(now[..MAX_SLOTS - 1], last[1..], "第 {beat} 拍");
            last = now;
        }
    }

    #[test]
    fn only_a_visible_change_asks_for_a_redraw() {
        let mut history = History::seconds();
        for second in 0..45 {
            assert!(history.record(START + second * 1_000, 10.0));
        }
        assert!(!history.record(START + 45_000, 10.0), "整條都一樣");
        assert!(history.record(START + 45_250, 12.0));
        assert!(!history.record(START + 45_500, 12.0));
        assert!(history.record(START + 46_000, 12.0), "起伏往左移一格");
        for second in 47..=100 {
            history.record(START + second * 1_000, 12.0);
        }
        let _ = history.record(START + 100_250, 99.0);
        for second in 101..=144 {
            history.record(START + second * 1_000, 12.0);
        }
        assert!(history.record(START + 145_000, 12.0), "高點離開畫面");
        assert!(!history.record(START + 146_000, 12.0));
        history.begin_frame(WidgetSize::Large4x4);
        assert!(!history.record(START + 147_000, 50.0), "版面沒有畫走勢");
    }

    /// 平均只計看得到的讀數，補的點不算；只寫出平均或峰值的版面同樣要隨走勢重繪。
    #[test]
    fn averages_ignore_padding_and_keep_the_card_live() {
        let mut history = History::seconds();
        for (second, pct) in (0..4_u64).zip([90.0, 20.0, 30.0, 40.0]) {
            history.record(START + second * 1_000, pct);
        }
        history.begin_frame(WidgetSize::Large4x4);
        assert!((history.average() - 45.0).abs() < f32::EPSILON);
        assert!(history.record(START + 3_250, 60.0), "平均會跟著變");
        history.show_last(2);
        assert!((history.average() - 45.0).abs() < f32::EPSILON);
        assert_eq!(history.points().len(), 2);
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
