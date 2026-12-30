//! 電量紀錄：小工具自己從收到的讀數記下來，最多保留 24 小時。
//!
//! 只記實際讀到的電量；電腦關機或裝置沒有連線的時段留空，不補推測值。剛加入桌面時沒有任何紀錄。

#![forbid(unsafe_code)]

use std::collections::VecDeque;

/// 保存紀錄的鍵。
pub const KV_KEY: &str = "battery_history";

/// 一格的長度：15 分鐘。
const SLOT_MS: u64 = 15 * 60 * 1_000;
/// 一小時的格數。
const SLOTS_PER_HOUR: usize = 4;
/// 保留 24 小時。
const MAX_SLOTS: usize = 24 * SLOTS_PER_HOUR;
/// 最多記錄幾部裝置；超過時移除最久沒有出現的。
const MAX_TRACKS: usize = 12;
/// 前後兩筆讀數相隔不超過幾格時才連成一條線（1 小時）；更久的空檔（睡眠、關機、沒有連線）
/// 中間發生什麼無從得知，走勢圖從空檔之後重新開始。
const MAX_JOIN_SLOTS: usize = SLOTS_PER_HOUR;
/// 系統時間往回調多少格以內當作校時（1 小時），紀錄直接跟著平移。
const SMALL_STEP_SLOTS: u64 = 4;
/// 往回調得更多時，過了幾格仍是這個時間才採信（30 分鐘）。
const SETTLE_SLOTS: u64 = 2;
/// 讀數跨越幾格才畫圖（45 分鐘）。
const MIN_CHART_SLOTS: usize = 4;

/// 保存時代表「充電中」的位元與「沒有讀數」的值。
const CHARGING: u8 = 0x80;
const NO_READING: u8 = 0x7f;

/// 一格的讀數。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Level {
    percent: u8,
    charging: bool,
}

/// 一部裝置的紀錄。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Track {
    key: String,
    /// 最後一格的編號（UNIX 時間 ÷ 15 分鐘）
    last_slot: u64,
    /// 由舊到新，最後一個屬於 `last_slot`；沒有讀數的時段為 `None`
    levels: VecDeque<Option<Level>>,
}

/// 畫面用的摘要。
#[derive(Debug, Clone, PartialEq)]
pub struct Trend {
    /// 折線的點 (0–1)，由舊到新
    pub points: Vec<f32>,
    /// 第一個點距離現在幾小時
    pub hours: usize,
    /// 這段時間用掉的百分點（只計算沒有充電時的下降）
    pub used_pct: u32,
}

/// 這段時間的最高與最低相差不到幾個百分點，就算沒有變化。
const FLAT_PCT: u8 = 2;

impl Trend {
    /// 電量幾乎沒有變化時的最低與最高百分比：畫出來只是一條水平線，改用一行字說明。
    pub fn steady(&self) -> Option<(u8, u8)> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let percents = self.points.iter().map(|p| (p * 100.0).round() as u8);
        let (low, high) = percents.fold((u8::MAX, 0), |(low, high), p| (low.min(p), high.max(p)));
        (high >= low && high - low < FLAT_PCT).then_some((low, high))
    }
}

/// 上次充電是什麼時候。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastCharge {
    /// 幾小時前（0 為不到一小時）
    HoursAgo(u64),
    /// 在沒有讀數的空檔裡充過電，只知道是幾小時以內
    WithinHours(u64),
}

/// 所有裝置的電量紀錄。
#[derive(Debug, Default)]
pub struct History {
    tracks: Vec<Track>,
    now_slot: u64,
    /// 系統時間比紀錄早很多時，第一次看到這個時間是哪一格；確定之前不記錄
    behind_since: Option<u64>,
}

impl History {
    /// 讀回保存的內容；看不懂的行略過。
    pub fn load(raw: &str) -> Self {
        Self {
            tracks: raw
                .lines()
                .filter_map(parse_track)
                .take(MAX_TRACKS)
                .collect(),
            now_slot: 0,
            behind_since: None,
        }
    }

    /// 保存用的文字：一行一部裝置，`名稱⇥最後一格⇥讀數`。
    ///
    /// 一格固定兩個字元，不經過格式化：滿載時（12 部 × 96 格）仍遠低於宿主單次呼叫的運算上限。
    pub fn serialize(&self) -> String {
        let mut out = String::new();
        for track in &self.tracks {
            out.reserve(track.key.len() + 24 + track.levels.len() * 2);
            out.push_str(&track.key);
            out.push('\t');
            out.push_str(&track.last_slot.to_string());
            out.push('\t');
            for level in &track.levels {
                let byte = level.map_or(NO_READING, |level| {
                    level.percent | if level.charging { CHARGING } else { 0 }
                });
                out.push(char::from(b'A' + (byte >> 4)));
                out.push(char::from(b'A' + (byte & 0x0f)));
            }
            out.push('\n');
        }
        out
    }

    /// 放進一部裝置的示意紀錄（一行 [`Self::serialize`] 的格式），取代同名的紀錄。
    pub fn preview(&mut self, line: &str) {
        if let Some(track) = parse_track(line) {
            self.tracks.retain(|other| other.key != track.key);
            self.tracks.push(track);
        }
    }

    /// 前進到 `now_ms`；換到新的一格時回傳 `true`，此時才需要保存與重畫。
    pub fn advance(&mut self, now_ms: u64) -> bool {
        let slot = now_ms / SLOT_MS;
        let moved = slot != self.now_slot;
        self.now_slot = slot;
        self.follow_clock(slot);
        moved
    }

    /// 系統時間往回調時保留紀錄：小幅校時直接平移；差很多時先暫停記錄（開機後還沒對時的
    /// 錯誤時間很快會改回來），過一陣子仍是這個時間才平移到現在。
    fn follow_clock(&mut self, slot: u64) {
        let newest = self.tracks.iter().map(|track| track.last_slot).max();
        let ahead = newest.unwrap_or(0).saturating_sub(slot);
        if ahead == 0 {
            self.behind_since = None;
            return;
        }
        let since = self.behind_since.filter(|since| *since <= slot);
        if ahead > SMALL_STEP_SLOTS && since.is_none_or(|since| slot - since < SETTLE_SLOTS) {
            self.behind_since = since.or(Some(slot));
            return;
        }
        self.behind_since = None;
        for track in &mut self.tracks {
            track.last_slot = track.last_slot.saturating_sub(ahead);
        }
    }

    /// 記下一筆讀數；同一格以最後一筆為準。
    pub fn record(&mut self, name: &str, percent: u8, charging: bool) {
        let key: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
        if key.is_empty() || self.now_slot == 0 || self.behind_since.is_some() {
            return;
        }
        let level = Some(Level {
            percent: percent.min(100),
            charging,
        });
        let slot = self.now_slot;
        let index = self.tracks.iter().position(|track| track.key == key);
        let Some(track) = index.and_then(|i| self.tracks.get_mut(i)) else {
            if self.tracks.len() >= MAX_TRACKS {
                let oldest = (0..self.tracks.len()).min_by_key(|&i| self.tracks[i].last_slot);
                if let Some(oldest) = oldest {
                    self.tracks.remove(oldest);
                }
            }
            self.tracks.push(Track {
                key,
                last_slot: slot,
                levels: VecDeque::from([level]),
            });
            return;
        };
        let gap = usize::try_from(slot.saturating_sub(track.last_slot)).unwrap_or(MAX_SLOTS);
        if gap >= MAX_SLOTS {
            track.levels.clear();
        } else if gap == 0 {
            track.levels.pop_back();
        } else {
            track.levels.extend(std::iter::repeat_n(None, gap - 1));
        }
        track.levels.push_back(level);
        while track.levels.len() > MAX_SLOTS {
            track.levels.pop_front();
        }
        track.last_slot = slot;
    }

    fn track(&self, name: &str) -> Option<&Track> {
        self.tracks.iter().find(|track| track.key == name)
    }

    /// 一部裝置的走勢；讀數太少時為 `None`。
    pub fn trend(&self, name: &str) -> Option<Trend> {
        let track = self.track(name)?;
        let levels = recent_stretch(&track.levels);
        let known = levels.iter().flatten().count();
        if levels.len() < MIN_CHART_SLOTS || known < MIN_CHART_SLOTS / 2 {
            return None;
        }
        // 短暫的空檔以前後兩筆讀數之間的直線相連
        let mut last = levels.first().copied().flatten()?;
        let mut points = Vec::with_capacity(levels.len());
        let mut used_pct = 0;
        let mut missing = 0_u8;
        for level in &levels {
            let Some(level) = level else {
                missing = missing.saturating_add(1);
                continue;
            };
            if !level.charging {
                used_pct += u32::from(last.percent.saturating_sub(level.percent));
            }
            let (from, to) = (f32::from(last.percent), f32::from(level.percent));
            let steps = f32::from(missing) + 1.0;
            points
                .extend((1..=missing).map(|n| (from + (to - from) * f32::from(n) / steps) / 100.0));
            points.push(to / 100.0);
            missing = 0;
            last = *level;
        }
        Some(Trend {
            hours: ((levels.len() + 1) / SLOTS_PER_HOUR).max(1),
            points,
            used_pct,
        })
    }

    /// 上次充電的時間；紀錄中沒有充電過時為 `None`。
    ///
    /// 前後兩筆讀數上升至少 `clear_rise` 個百分點也算充過電：電腦睡眠時充電不會有「充電中」的讀數。
    /// 門檻由裝置的讀數精確程度決定，讀數本身的跳動不算。
    pub fn last_charge(&self, name: &str, clear_rise: u8) -> Option<LastCharge> {
        let track = self.track(name)?;
        let hours = |back: usize| {
            let back = u64::try_from(back).unwrap_or(0);
            (back + self.now_slot.saturating_sub(track.last_slot)) * SLOT_MS / 3_600_000
        };
        let mut newer: Option<(usize, Level)> = None;
        let readings = track.levels.iter().rev().enumerate();
        for (back, level) in readings.filter_map(|(back, level)| Some((back, (*level)?))) {
            if let Some((after, next)) = newer {
                if next.percent >= level.percent.saturating_add(clear_rise) {
                    // 相鄰兩格：時間已經夠準確
                    let exact = back - after == 1 || hours(back) == hours(after);
                    return Some(if exact {
                        LastCharge::HoursAgo(hours(after))
                    } else {
                        LastCharge::WithinHours(hours(back + SLOTS_PER_HOUR - 1))
                    });
                }
            }
            if level.charging {
                return Some(LastCharge::HoursAgo(hours(back)));
            }
            newer = Some((back, level));
        }
        None
    }
}

/// 最近一段連續的讀數，開頭一定有讀數：前面隔著超過 [`MAX_JOIN_SLOTS`] 空檔的不算。
fn recent_stretch(levels: &VecDeque<Option<Level>>) -> Vec<Option<Level>> {
    let mut start = levels.len();
    for (index, level) in levels.iter().enumerate().rev() {
        if level.is_some() {
            start = index;
        } else if start - index >= MAX_JOIN_SLOTS {
            break;
        }
    }
    levels.iter().skip(start).copied().collect()
}

fn parse_track(line: &str) -> Option<Track> {
    let mut parts = line.split('\t');
    let key = parts.next().filter(|key| !key.is_empty())?.to_string();
    let last_slot = parts.next()?.parse().ok()?;
    let mut levels: VecDeque<Option<Level>> = parts
        .next()?
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let nibble = |i: usize| {
                pair.get(i)
                    .and_then(|byte| byte.checked_sub(b'A'))
                    .filter(|nibble| *nibble < 16)
            };
            let byte = nibble(0)? << 4 | nibble(1)?;
            let percent = byte & !CHARGING;
            (percent <= 100).then_some(Level {
                percent,
                charging: byte & CHARGING != 0,
            })
        })
        .collect();
    while levels.len() > MAX_SLOTS {
        levels.pop_front();
    }
    Some(Track {
        key,
        last_slot,
        levels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const START_MS: u64 = 1_796_869_800_000;

    fn at(history: &mut History, slot: u64, percent: u8, charging: bool) -> bool {
        let moved = history.advance(START_MS + slot * SLOT_MS);
        history.record("本機", percent, charging);
        moved
    }

    #[test]
    fn nothing_is_drawn_before_there_are_real_readings() {
        let mut history = History::default();
        assert_eq!(history.trend("本機"), None);
        for slot in 0..3 {
            at(&mut history, slot, 80, false);
        }
        assert_eq!(history.trend("本機"), None);
        at(&mut history, 3, 79, false);
        let trend = history.trend("本機").expect("trend");
        assert_eq!((trend.points.len(), trend.hours, trend.used_pct), (4, 1, 1));
        assert_eq!(history.trend("滑鼠"), None);
    }

    #[test]
    fn usage_ignores_charging_and_gaps_survive_a_round_trip() {
        let mut history = History::default();
        at(&mut history, 0, 50, false);
        at(&mut history, 1, 45, false);
        at(&mut history, 2, 60, true);
        // 關機兩小時
        at(&mut history, 10, 55, false);
        assert_eq!(
            history.last_charge("本機", 5),
            Some(LastCharge::HoursAgo(2))
        );
        // 關機期間沒有讀數：走勢不接續，累積夠了才再畫
        assert_eq!(history.trend("本機"), None);
        for (slot, percent) in [(11, 54), (14, 48), (15, 47)] {
            at(&mut history, slot, percent, false);
        }
        let trend = history.trend("本機").expect("trend");
        assert_eq!((trend.hours, trend.used_pct), (1, 8));
        let percents: Vec<f32> = trend.points.iter().map(|p| (p * 100.0).round()).collect();
        assert_eq!(percents, [55.0, 54.0, 52.0, 50.0, 48.0, 47.0]);
        let raw = history.serialize();
        assert!(
            raw.ends_with("\tDCCNLMHPHPHPHPHPHPHPDHDGHPHPDACP\n"),
            "{raw}"
        );
        let mut loaded = History::load(&raw);
        loaded.advance(START_MS + 15 * SLOT_MS);
        assert_eq!(loaded.trend("本機"), Some(trend));
        assert_eq!(History::load("亂碼\nA\tx\t1").tracks, []);
    }

    #[test]
    fn only_a_day_and_a_few_devices_are_kept() {
        let mut history = History::default();
        for slot in 0..200 {
            assert!(at(&mut history, slot, 50, false));
            assert!(!at(&mut history, slot, 49, false));
        }
        assert_eq!(history.tracks[0].levels.len(), MAX_SLOTS);
        for i in 0..40 {
            history.record(&format!("D{i}"), 50, false);
        }
        assert_eq!(history.tracks.len(), MAX_TRACKS);
        assert!(history.serialize().len() < 3_000);
        // 隔了一天以上：舊的走勢不再接續
        at(&mut history, 400, 30, false);
        assert_eq!(history.trend("本機"), None);
    }

    /// 電腦睡眠時充的電沒有「充電中」的讀數：由明顯上升的電量得知，只寫幾小時以內。
    #[test]
    fn a_charge_during_sleep_is_found_without_claiming_an_hour() {
        let mut history = History::default();
        at(&mut history, 0, 60, true);
        at(&mut history, 4, 30, false);
        // 睡眠 8 小時後電量變多，再過 2 小時
        at(&mut history, 36, 95, false);
        at(&mut history, 44, 80, false);
        let charge = |h: &History, rise| h.last_charge("本機", rise);
        assert_eq!(charge(&history, 5), Some(LastCharge::WithinHours(10)));
        // 之後真的看到充電就以它為準
        at(&mut history, 45, 82, true);
        at(&mut history, 50, 81, false);
        assert_eq!(charge(&history, 5), Some(LastCharge::HoursAgo(1)));

        // 每 10% 一格的裝置上下跳一格不是充電
        let mut history = History::default();
        for (slot, percent) in [(0, 70), (20, 80), (40, 70), (60, 80)] {
            at(&mut history, slot, percent, false);
        }
        assert_eq!(charge(&history, 20), None);
        at(&mut history, 80, 100, false);
        assert_eq!(charge(&history, 20), Some(LastCharge::WithinHours(5)));
        // 相鄰兩筆讀數：時間夠準確
        at(&mut history, 81, 60, false);
        at(&mut history, 82, 90, false);
        assert_eq!(charge(&history, 20), Some(LastCharge::HoursAgo(0)));
    }

    /// 時鐘往回調不清掉紀錄：小幅校時接著記；開機時的錯誤時間改回來之後照舊。
    #[test]
    fn a_clock_step_back_keeps_the_history() {
        let mut history = History::default();
        for slot in 100..108 {
            at(&mut history, slot, 80, false);
        }
        // 往回 30 分鐘：接在最後一筆
        at(&mut history, 105, 79, false);
        assert_eq!(history.tracks[0].levels.len(), 8);
        at(&mut history, 106, 78, false);
        let before = history.serialize();
        assert_eq!(history.tracks[0].levels.len(), 9);

        // 時間錯成很久以前，十五分鐘後改回來
        let year = 365 * 96;
        for wrong in [0, 1] {
            history.advance(START_MS - (year - wrong) * SLOT_MS);
            history.record("本機", 10, false);
            assert_eq!(history.serialize(), before);
        }
        at(&mut history, 107, 77, false);
        assert_eq!(history.tracks[0].levels.len(), 10);
        assert_eq!(history.trend("本機").map(|t| t.used_pct), Some(3));

        // 一直停在較早的時間（之前的時間才是錯的）：半小時後接著記
        for slot in 0..4 {
            at(&mut history, slot, 70, false);
        }
        assert_eq!(history.tracks[0].levels.len(), 11);
        assert!(history.trend("本機").is_some());
    }
}
