//! 走勢圖的分格時鐘。

/// 早到這麼多毫秒仍算下一格。
const EARLY_MS: u64 = 200;

/// 把不固定間隔的讀數分到等長的格子，並決定走勢圖要往左移幾格。
///
/// 格子從第一筆讀數起算，不對齊整秒：對齊整秒時，每秒一次的讀數只要落在整秒附近，早晚幾毫秒就會
/// 有時跳過一格、有時同一格來兩筆，曲線一次移兩格、下一次不動。讀數的間隔和格子差不多時，
/// 格子也慢慢跟著讀數的時間走，累積的誤差才不會走到格子的交界。
#[derive(Debug, Clone, Copy, Default)]
pub struct SlotClock {
    /// 最新一格開始的時間
    at_ms: u64,
    last_ms: u64,
}

impl SlotClock {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            at_ms: 0,
            last_ms: 0,
        }
    }

    /// 重新起算：這一刻是第一格。
    pub const fn restart(&mut self, now_ms: u64) {
        self.at_ms = now_ms;
        self.last_ms = now_ms;
    }

    /// 上一筆讀數的時間。
    #[must_use]
    pub const fn last_ms(&self) -> u64 {
        self.last_ms
    }

    /// 記下一筆讀數；回傳要新增幾格，`0` 表示仍在最新一格。
    pub fn advance(&mut self, now_ms: u64, step_ms: u64) -> u64 {
        let since = now_ms.saturating_sub(self.last_ms);
        self.last_ms = now_ms;
        let steps = (now_ms + EARLY_MS).saturating_sub(self.at_ms) / step_ms.max(1);
        self.at_ms += steps * step_ms;
        // 一格有好幾筆時不需要跟著走，跟著走反而會改變格子的長度
        if steps > 0 && since * 4 >= step_ms * 3 {
            if now_ms >= self.at_ms {
                self.at_ms += (now_ms - self.at_ms) / 4;
            } else {
                self.at_ms -= (self.at_ms - now_ms) / 4;
            }
        }
        steps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 1_796_901_471_990;

    /// 每一拍早晚幾十毫秒，或整體慢一點：都剛好一格。
    #[test]
    fn beats_near_a_whole_second_always_move_one_slot() {
        for period in [990, 1_000, 1_013, 1_030] {
            let mut clock = SlotClock::new();
            clock.restart(START);
            for beat in 1..600_u64 {
                let late = [0, 35, 5, 90, 0, 20][usize::try_from(beat % 6).unwrap_or(0)];
                let steps = clock.advance(START + beat * period + late, 1_000);
                assert_eq!(steps, 1, "{period} {beat}");
            }
        }
    }

    #[test]
    fn faster_beats_share_a_slot_and_missed_beats_leave_room() {
        let mut clock = SlotClock::new();
        clock.restart(START);
        let steps: u64 = (1..=120)
            .map(|half| clock.advance(START + half * 500, 1_000))
            .sum();
        assert_eq!(steps, 60);
        assert_eq!(clock.advance(START + 63_000, 1_000), 3);
        assert_eq!(clock.advance(START + 62_000, 1_000), 0, "校時回撥");
        let mut long = SlotClock::new();
        long.restart(START);
        let steps: u64 = (1..=400)
            .map(|second| long.advance(START + second * 1_000, 40_000))
            .sum();
        assert_eq!(steps, 10);
    }
}
