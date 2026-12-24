//! 小工具自己記下的每日紀錄：專注分鐘與番茄數、完成的待辦數。
//!
//! 只記錄小工具運作期間真正發生的事，從空白開始；沒有紀錄的日子就是 0，不推測過去。

#![forbid(unsafe_code)]

use std::fmt::Write as _;

use deskkit_sdk::time::{LocalDateTime, weekday_from_days};

/// 保留幾天的紀錄：足夠計算最近 7 天與連續天數，KV 不會無限變大。
const KEEP_DAYS: i64 = 60;

/// 一天的紀錄。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Day {
    /// 當地日期（由 UNIX Epoch 起算的天數）
    pub day: i64,
    /// 專注分鐘數（待辦不使用，為 0）
    pub minutes: u32,
    /// 完成的番茄或待辦數
    pub count: u32,
}

/// 依日期排序的每日紀錄。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DayLog {
    days: Vec<Day>,
}

impl DayLog {
    /// 解析 KV 內容（`v1;<天>:<分鐘>:<數量>;…`）；看不懂的項目略過。
    #[must_use]
    pub fn from_wire(raw: &str) -> Self {
        let mut log = Self::default();
        let Some(rest) = raw.trim().strip_prefix("v1") else {
            return log;
        };
        for entry in rest.split(';') {
            let mut parts = entry.split(':');
            let day = parts.next().and_then(|p| p.trim().parse::<i64>().ok());
            let minutes = parts.next().and_then(|p| p.trim().parse::<u32>().ok());
            let count = parts.next().and_then(|p| p.trim().parse::<u32>().ok());
            if let (Some(day), Some(minutes), Some(count)) = (day, minutes, count) {
                log.days.push(Day {
                    day,
                    minutes,
                    count,
                });
            }
        }
        log.days.sort_by_key(|d| d.day);
        log.days.dedup_by_key(|d| d.day);
        log
    }

    /// 寫入 KV 的內容。
    #[must_use]
    pub fn to_wire(&self) -> String {
        self.days.iter().fold("v1".to_string(), |mut out, d| {
            let _ = write!(out, ";{}:{}:{}", d.day, d.minutes, d.count);
            out
        })
    }

    /// 在 `day` 加上一次完成；`minutes` 為這次的專注分鐘數。
    pub fn add(&mut self, day: i64, minutes: u32) {
        let entry = self.entry(day);
        entry.minutes = entry.minutes.saturating_add(minutes);
        entry.count = entry.count.saturating_add(1);
        self.forget_farthest(day);
    }

    /// 超過 [`KEEP_DAYS`] 筆時移除離 `day` 最遠的。
    ///
    /// 不以日期判斷新舊：系統時間調錯過一次時，正確的紀錄看起來都像很久以前（或還沒到）。
    fn forget_farthest(&mut self, day: i64) {
        while i64::try_from(self.days.len()).is_ok_and(|len| len > KEEP_DAYS) {
            let distance = |d: Option<&Day>| d.map_or(0, |d| d.day.abs_diff(day));
            if distance(self.days.last()) > distance(self.days.first()) {
                self.days.pop();
            } else {
                self.days.remove(0);
            }
        }
    }

    /// 取消 `day` 的一次完成（把勾掉的待辦改回未完成）。
    pub fn undo(&mut self, day: i64) {
        if let Some(entry) = self.days.iter_mut().find(|d| d.day == day) {
            entry.count = entry.count.saturating_sub(1);
        }
        self.days.retain(|d| d.count > 0);
    }

    fn entry(&mut self, day: i64) -> &mut Day {
        let at = self.days.partition_point(|d| d.day < day);
        if self.days.get(at).is_none_or(|d| d.day != day) {
            self.days.insert(
                at,
                Day {
                    day,
                    ..Day::default()
                },
            );
        }
        &mut self.days[at]
    }

    /// `day` 的紀錄；沒有時為 0。
    #[must_use]
    pub fn on(&self, day: i64) -> Day {
        let found = self.days.iter().find(|d| d.day == day).copied();
        found.unwrap_or(Day {
            day,
            ..Day::default()
        })
    }

    /// 到 `today` 為止的 7 天，由舊到新。
    #[must_use]
    pub fn week(&self, today: i64) -> [Day; 7] {
        [6, 5, 4, 3, 2, 1, 0].map(|back| self.on(today - back))
    }

    /// 連續有完成紀錄的天數；今天還沒有完成時從昨天算起。
    #[must_use]
    pub fn streak(&self, today: i64) -> u32 {
        let start = if self.on(today).count > 0 {
            today
        } else {
            today - 1
        };
        (0..KEEP_DAYS)
            .take_while(|back| self.on(start - back).count > 0)
            .fold(0, |days, _| days + 1)
    }
}

/// 目前時間與本機時區。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Clock {
    /// 最近一次喚醒的時間（UNIX ms）；還沒喚醒過為 `None`
    pub now_ms: Option<u64>,
    /// 相對 UTC 的分鐘偏移（宿主提供）
    pub offset_min: Option<i32>,
}

impl Clock {
    /// 更新目前時間；換日時回傳 `true`（今天與最近 7 天要重畫）。
    pub fn tick(&mut self, now_ms: u64) -> bool {
        let before = self.today();
        self.now_ms = Some(now_ms);
        before.is_some_and(|day| self.today() != Some(day))
    }

    /// 某個時間點的當地日期；宿主還沒提供時區時以 UTC 計。
    #[must_use]
    pub fn day_of(&self, at_ms: u64) -> i64 {
        LocalDateTime::from_unix_ms(at_ms, self.offset_min.unwrap_or(0)).epoch_day
    }

    /// 今天的當地日期。
    #[must_use]
    pub fn today(&self) -> Option<i64> {
        self.now_ms.map(|now| self.day_of(now))
    }

    /// 某個時間點的當地時刻（`14:32`）；不知道時區就不寫。
    #[must_use]
    pub fn time_text(&self, at_ms: u64) -> Option<String> {
        let local = LocalDateTime::from_unix_ms(at_ms, self.offset_min?);
        Some(format!("{:02}:{:02}", local.hour, local.minute))
    }
}

/// 星期的單字（`一`…`日`）。
#[must_use]
pub fn weekday_char(day: i64) -> &'static str {
    const NAMES: [&str; 7] = ["一", "二", "三", "四", "五", "六", "日"];
    let index = usize::try_from(weekday_from_days(day)).unwrap_or(0);
    NAMES[index % NAMES.len()]
}

/// 分鐘數的寫法：未滿一小時為「45 分鐘」，其餘為「1 小時 35 分」。
#[must_use]
pub fn minutes_text(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} 分鐘"),
        (h, 0) => format!("{h} 小時"),
        (h, m) => format!("{h} 小時 {m} 分"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_round_trips_and_ignores_garbage() {
        let mut log = DayLog::default();
        log.add(100, 25);
        log.add(100, 30);
        log.add(101, 25);
        assert_eq!(log.to_wire(), "v1;100:55:2;101:25:1");
        assert_eq!(DayLog::from_wire(&log.to_wire()), log);
        assert_eq!(DayLog::from_wire("garbage"), DayLog::default());
        assert_eq!(DayLog::from_wire("v1;x:1:1;100:55:2;").on(100).count, 2);
    }

    #[test]
    fn week_streak_and_undo() {
        let mut log = DayLog::default();
        for day in [95, 98, 99] {
            log.add(day, 25);
        }
        // 今天還沒有完成：連續天數從昨天算起，沒有紀錄的日子是 0
        assert_eq!(log.streak(100), 2);
        assert_eq!(log.week(100).map(|d| d.count), [0, 1, 0, 0, 1, 1, 0]);
        log.add(100, 25);
        assert_eq!(log.streak(100), 3);
        log.undo(100);
        assert_eq!(log.on(100).count, 0);
    }

    /// 只留固定筆數；系統時間調到很久以後再調回來，之前的紀錄都還在。
    #[test]
    fn a_wrong_clock_does_not_wipe_the_log() {
        let mut log = DayLog::default();
        for day in 0..100 {
            log.add(day, 25);
        }
        assert_eq!(log.days.len(), 60);
        assert_eq!((log.on(39).count, log.on(40).count), (0, 1));
        let week = log.week(99);
        for wrong in [40_000, -9_000] {
            log.add(wrong, 25);
            assert_eq!(log.week(99), week);
        }
        // 時間正確後，先移除離今天最遠的錯誤日期
        log.add(100, 25);
        assert_eq!((log.days.len(), log.streak(100)), (60, 60));
        assert_eq!(log.on(40_000).count, 0);
    }

    #[test]
    fn clock_uses_the_local_day() {
        let mut clock = Clock {
            now_ms: None,
            offset_min: Some(480),
        };
        // UTC 15:59:00 = 台北 23:59，一分鐘後換日
        assert!(!clock.tick(57_540_000));
        assert_eq!(clock.today(), Some(0));
        assert!(clock.tick(57_600_000));
        assert_eq!(clock.today(), Some(1));
        assert_eq!(clock.time_text(57_540_000).as_deref(), Some("23:59"));
        assert_eq!(weekday_char(0), "四");
        assert_eq!(minutes_text(45), "45 分鐘");
        assert_eq!(minutes_text(120), "2 小時");
        assert_eq!(minutes_text(95), "1 小時 35 分");
    }
}
