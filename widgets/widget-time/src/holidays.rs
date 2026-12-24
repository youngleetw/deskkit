//! 臺灣的節日與補假，在本機推算，不連網。
//!
//! 依 2025 年施行的《紀念日及節日實施條例》：放假的節日遇週六在前一個上班日補假、
//! 遇週日在下一個上班日補假；小年夜到初三遇週末則在初三之後依序補假。
//! 農曆資料表到農曆 2100 年為止，之後只剩國曆節日與清明。

use deskkit_sdk::time::{civil_from_days, days_from_civil, weekday_from_days};

use crate::astro::term_on;
use crate::lunar::epoch_day_of_lunar;

/// 國曆放假的節日：`(月, 日, 名稱, 補假用的名稱, 月曆格的兩字)`。
const SOLAR_DAYS: [(u32, u32, &str, &str, &str); 8] = [
    (1, 1, "元旦", "元旦", "元旦"),
    (2, 28, "和平紀念日", "和平日", "和平"),
    (4, 4, "兒童節", "兒童節", "兒童"),
    (5, 1, "勞動節", "勞動節", "勞動"),
    (9, 28, "教師節", "教師節", "教師"),
    (10, 10, "國慶日", "國慶日", "國慶"),
    (10, 25, "光復節", "光復節", "光復"),
    (12, 25, "行憲紀念日", "行憲日", "行憲"),
];
/// 農曆放假的節日（春節另計）。
const LUNAR_DAYS: [(u8, u8, &str, &str); 2] = [(5, 5, "端午節", "端午"), (8, 15, "中秋節", "中秋")];
/// 不放假的農曆節日。
const LUNAR_OBSERVANCES: [(u8, u8, &str, &str); 3] = [
    (1, 15, "元宵節", "元宵"),
    (7, 15, "中元節", "中元"),
    (9, 9, "重陽節", "重陽"),
];

/// 一個節日或補假。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Holiday {
    pub(crate) day: i64,
    pub(crate) name: String,
    /// 月曆格用的兩個字
    pub(crate) short: &'static str,
    /// 清單是否列出（春節連假裡的其他日子只標在月曆上）
    pub(crate) listed: bool,
}

/// 週六為 5、週日為 6。
fn weekday(day: i64) -> u32 {
    weekday_from_days(day)
}

/// 由 `day` 往 `step` 方向找到第一個平日、又不是放假的日子。
fn free_day(day: i64, step: i64, taken: &[i64]) -> i64 {
    let mut day = day + step;
    while weekday(day) >= 5 || taken.contains(&day) {
        day += step;
    }
    day
}

/// 某個國曆年的節日與補假（元旦的補假可能落在前一年的 12 月 31 日）。
fn in_year(year: i64) -> Vec<Holiday> {
    let mut found = Vec::with_capacity(32);
    let mut taken = Vec::with_capacity(24);
    let mut make_up: Vec<(i64, &str)> = Vec::with_capacity(12);
    let holiday = |day, name: &str, short, listed| Holiday {
        day,
        name: name.to_string(),
        short,
        listed,
    };

    if let Some(first) = epoch_day_of_lunar(year, 1, 1) {
        let days = [
            (first - 2, "小年夜", "小年", false),
            (first - 1, "除夕", "除夕", true),
            (first, "春節", "春節", true),
            (first + 1, "春節", "初二", false),
            (first + 2, "春節", "初三", false),
        ];
        for (day, name, short, listed) in days {
            found.push(holiday(day, name, short, listed));
            taken.push(day);
        }
        let mut last = first + 2;
        for _ in days.iter().filter(|(day, ..)| weekday(*day) >= 5) {
            last = free_day(last, 1, &taken);
            taken.push(last);
            found.push(holiday(last, "春節補假", "補假", false));
        }
    }
    for (month, day, name, brief, short) in SOLAR_DAYS {
        let at = days_from_civil(year, month, day);
        found.push(holiday(at, name, short, true));
        taken.push(at);
        make_up.push((at, brief));
    }
    // 清明一定在 4 月 4 日到 6 日之間；與兒童節同一天時另外放一天
    let april = days_from_civil(year, 4, 4);
    if let Some(at) = (april..april + 3).find(|day| term_on(*day) == Some("清明")) {
        found.push(holiday(at, "清明節", "清明", true));
        if !taken.contains(&at) {
            make_up.push((at, "清明節"));
        }
        taken.push(at);
    }
    for (month, day, name, short) in LUNAR_DAYS {
        if let Some(at) = epoch_day_of_lunar(year, month, day) {
            found.push(holiday(at, name, short, true));
            taken.push(at);
            make_up.push((at, name));
        }
    }
    for (month, day, name, short) in LUNAR_OBSERVANCES {
        if let Some(at) = epoch_day_of_lunar(year, month, day) {
            found.push(holiday(at, name, short, true));
        }
    }
    make_up.sort_by_key(|(day, _)| *day);
    for (day, brief) in make_up {
        let step = match weekday(day) {
            5 => -1,
            6 => 1,
            _ => continue,
        };
        let at = free_day(day, step, &taken);
        taken.push(at);
        found.push(holiday(at, &format!("{brief}補假"), "補假", true));
    }
    found
}

/// `from`（含）到 `to`（不含）的節日與補假，依日期排列。
pub(crate) fn between(from: i64, to: i64) -> Vec<Holiday> {
    let (first, ..) = civil_from_days(from);
    // 隔年元旦的補假可能落在今年最後一天
    let (last, ..) = civil_from_days(to);
    let mut found: Vec<Holiday> = (first..=last).flat_map(in_year).collect();
    found.retain(|holiday| (from..to).contains(&holiday.day));
    found.sort_by_key(|holiday| holiday.day);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dates(year: i64, make_up: bool) -> Vec<(u32, u32)> {
        let from = days_from_civil(year, 1, 1);
        let mut dates: Vec<_> = between(from, days_from_civil(year + 1, 1, 1))
            .into_iter()
            .filter(|h| h.name.ends_with("補假") == make_up)
            .map(|h| civil_from_days(h.day))
            .map(|(_, month, day)| (month, day))
            .collect();
        dates.dedup();
        dates
    }

    /// 行政院人事行政總處公布的 2026 與 2027 年補假日。
    #[test]
    fn make_up_days_match_the_published_calendars() {
        assert_eq!(
            dates(2026, true),
            [(2, 20), (2, 27), (4, 3), (4, 6), (10, 9), (10, 26)]
        );
        assert_eq!(
            dates(2027, true),
            [
                (2, 9),
                (2, 10),
                (3, 1),
                (4, 6),
                (4, 30),
                (10, 11),
                (12, 24),
                (12, 31)
            ]
        );
    }

    /// 端午、中秋、清明等日期逐一比對；另含不放假的元宵、中元與重陽。
    #[test]
    fn holidays_match_the_published_calendars() {
        assert_eq!(
            dates(2026, false),
            [
                (1, 1),
                (2, 15),
                (2, 16),
                (2, 17),
                (2, 18),
                (2, 19),
                (2, 28),
                (3, 3),
                (4, 4),
                (4, 5),
                (5, 1),
                (6, 19),
                (8, 27),
                (9, 25),
                (9, 28),
                (10, 10),
                (10, 18),
                (10, 25),
                (12, 25),
            ]
        );
        assert_eq!(
            dates(2027, false),
            [
                (1, 1),
                (2, 4),
                (2, 5),
                (2, 6),
                (2, 7),
                (2, 8),
                (2, 20),
                (2, 28),
                (4, 4),
                (4, 5),
                (5, 1),
                (6, 9),
                (8, 16),
                (9, 15),
                (9, 28),
                (10, 8),
                (10, 10),
                (10, 25),
                (12, 25),
            ]
        );
    }

    /// 農曆資料表之後：國曆節日與清明仍在，農曆節日不再出現（不猜日期）。
    #[test]
    fn only_solar_holidays_remain_after_the_lunar_table() {
        let from = days_from_civil(2102, 1, 1);
        let names: Vec<String> = between(from, from + 365)
            .into_iter()
            .map(|h| h.name)
            .collect();
        assert!(names.iter().any(|name| name == "國慶日"));
        assert!(names.iter().any(|name| name == "清明節"));
        for name in ["春節", "端午節", "中秋節"] {
            assert!(!names.iter().any(|found| found == name), "{name}");
        }
    }
}
