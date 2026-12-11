//! iCalendar `RRULE` 的解析與逐日展開（日／週／月／年頻率）。
#![forbid(unsafe_code)]

use super::ics::{DtValue, parse_dt};
use super::time::{civil_from_days, days_from_civil, days_in_month, weekday_mon0};

/// 單一規則最多走訪的週期數（防止惡意或錯誤規則造成長時間運算）。
const MAX_PERIODS: u32 = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

/// 已解析的重複規則。星期索引 0 = 週一 … 6 = 週日。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Rule {
    pub(super) freq: Freq,
    pub(super) interval: i64,
    pub(super) count: Option<u32>,
    pub(super) until: Option<DtValue>,
    /// `(序數, 星期)`；序數 0 表示「每個」。
    pub(super) by_day: Vec<(i8, u32)>,
    pub(super) by_month_day: Vec<i8>,
    pub(super) by_month: Vec<u32>,
    pub(super) by_set_pos: Vec<i16>,
    pub(super) wkst: u32,
}

fn weekday_code(code: &str) -> Option<u32> {
    Some(match code {
        "MO" => 0,
        "TU" => 1,
        "WE" => 2,
        "TH" => 3,
        "FR" => 4,
        "SA" => 5,
        "SU" => 6,
        _ => return None,
    })
}

fn parse_by_day(item: &str) -> Option<(i8, u32)> {
    let item = item.trim();
    if !item.is_ascii() || item.len() < 2 {
        return None;
    }
    let (ordinal, code) = item.split_at(item.len() - 2);
    let wd = weekday_code(&code.to_ascii_uppercase())?;
    let nth = if ordinal.is_empty() {
        0
    } else {
        ordinal
            .trim_start_matches('+')
            .parse::<i8>()
            .ok()
            .filter(|n| *n != 0 && (-53..=53).contains(n))?
    };
    Some((nth, wd))
}

fn parse_list<T: std::str::FromStr>(value: &str) -> Vec<T> {
    value
        .split(',')
        .filter_map(|item| item.trim().parse().ok())
        .take(64)
        .collect()
}

/// 解析 `RRULE` 值；頻率不支援（時／分／秒）或格式錯誤時回傳 `None`（視為單次行程）。
pub(super) fn parse_rule(value: &str) -> Option<Rule> {
    let mut freq = None;
    let mut rule = Rule {
        freq: Freq::Daily,
        interval: 1,
        count: None,
        until: None,
        by_day: Vec::new(),
        by_month_day: Vec::new(),
        by_month: Vec::new(),
        by_set_pos: Vec::new(),
        wkst: 0,
    };
    for part in value.trim().split(';') {
        let Some((key, val)) = part.split_once('=') else {
            continue;
        };
        let val = val.trim();
        match key.trim().to_ascii_uppercase().as_str() {
            "FREQ" => {
                freq = Some(match val.to_ascii_uppercase().as_str() {
                    "DAILY" => Freq::Daily,
                    "WEEKLY" => Freq::Weekly,
                    "MONTHLY" => Freq::Monthly,
                    "YEARLY" => Freq::Yearly,
                    _ => return None,
                });
            }
            "INTERVAL" => rule.interval = val.parse::<i64>().ok()?.clamp(1, 10_000),
            "COUNT" => rule.count = Some(val.parse().ok()?),
            "UNTIL" => rule.until = Some(parse_dt(val, None)?),
            "BYDAY" => {
                rule.by_day = val.split(',').filter_map(parse_by_day).take(64).collect();
            }
            "BYMONTHDAY" => {
                rule.by_month_day = parse_list::<i8>(val)
                    .into_iter()
                    .filter(|d| *d != 0 && (-31..=31).contains(d))
                    .collect();
            }
            "BYMONTH" => {
                rule.by_month = parse_list::<u32>(val)
                    .into_iter()
                    .filter(|m| (1..=12).contains(m))
                    .collect();
            }
            "BYSETPOS" => {
                rule.by_set_pos = parse_list::<i16>(val)
                    .into_iter()
                    .filter(|p| *p != 0)
                    .collect();
            }
            "WKST" => rule.wkst = weekday_code(&val.to_ascii_uppercase()).unwrap_or(0),
            _ => {}
        }
    }
    rule.freq = freq?;
    Some(rule)
}

/// 某月「第 nth 個星期 wd」的 epoch 天數（nth 為負表示倒數）。
pub(super) fn nth_weekday_of_month(year: i64, month: u32, nth: i8, wd: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || nth == 0 {
        return None;
    }
    let first = days_from_civil(year, month, 1);
    let dim = i64::from(days_in_month(year, month));
    let first_hit = i64::from((wd + 7 - weekday_mon0(first)) % 7);
    let hits = (dim - first_hit + 6) / 7;
    let index = if nth > 0 {
        i64::from(nth) - 1
    } else {
        hits + i64::from(nth)
    };
    (0..hits)
        .contains(&index)
        .then(|| first + first_hit + index * 7)
}

/// 依 `BYMONTHDAY` / `BYDAY` 產生某個月份的候選日期（已排序、去重）。
fn month_candidates(rule: &Rule, year: i64, month: u32, default_dom: u32) -> Vec<i64> {
    let first = days_from_civil(year, month, 1);
    let dim = i64::from(days_in_month(year, month));
    let mut days = Vec::new();
    if !rule.by_month_day.is_empty() {
        for md in &rule.by_month_day {
            let dom = if *md > 0 {
                i64::from(*md)
            } else {
                dim + i64::from(*md) + 1
            };
            if (1..=dim).contains(&dom) {
                days.push(first + dom - 1);
            }
        }
        if !rule.by_day.is_empty() {
            days.retain(|d| rule.by_day.iter().any(|(_, wd)| *wd == weekday_mon0(*d)));
        }
    } else if !rule.by_day.is_empty() {
        for (nth, wd) in &rule.by_day {
            if *nth == 0 {
                let first_hit = i64::from((wd + 7 - weekday_mon0(first)) % 7);
                days.extend(
                    (0..6)
                        .map(|i| first_hit + i * 7)
                        .filter(|off| *off < dim)
                        .map(|off| first + off),
                );
            } else {
                days.extend(nth_weekday_of_month(year, month, *nth, *wd));
            }
        }
    } else if i64::from(default_dom) <= dim {
        days.push(first + i64::from(default_dom) - 1);
    }
    days.sort_unstable();
    days.dedup();
    days
}

fn apply_set_pos(rule: &Rule, days: Vec<i64>) -> Vec<i64> {
    if rule.by_set_pos.is_empty() {
        return days;
    }
    let len = i64::try_from(days.len()).unwrap_or(0);
    let mut picked: Vec<i64> = rule
        .by_set_pos
        .iter()
        .filter_map(|pos| {
            let index = if *pos > 0 {
                i64::from(*pos) - 1
            } else {
                len + i64::from(*pos)
            };
            usize::try_from(index)
                .ok()
                .and_then(|i| days.get(i))
                .copied()
        })
        .collect();
    picked.sort_unstable();
    picked.dedup();
    picked
}

/// 第 `k` 個週期的（週期起始日, 候選日期）。
fn period(rule: &Rule, start_day: i64, k: i64) -> (i64, Vec<i64>) {
    let (sy, sm, sd) = civil_from_days(start_day);
    let month_ok =
        |day: i64| rule.by_month.is_empty() || rule.by_month.contains(&civil_from_days(day).1);
    match rule.freq {
        Freq::Daily => {
            let day = start_day + k * rule.interval;
            let keep = month_ok(day)
                && (rule.by_day.is_empty()
                    || rule.by_day.iter().any(|(_, wd)| *wd == weekday_mon0(day)));
            (day, if keep { vec![day] } else { Vec::new() })
        }
        Freq::Weekly => {
            let shift = |wd: u32| i64::from((wd + 7 - rule.wkst) % 7);
            let base = start_day - shift(weekday_mon0(start_day)) + k * rule.interval * 7;
            let mut days: Vec<i64> = if rule.by_day.is_empty() {
                vec![base + shift(weekday_mon0(start_day))]
            } else {
                rule.by_day
                    .iter()
                    .map(|(_, wd)| base + shift(*wd))
                    .collect()
            };
            days.retain(|d| month_ok(*d));
            days.sort_unstable();
            days.dedup();
            (base, apply_set_pos(rule, days))
        }
        Freq::Monthly => {
            let index = sy * 12 + i64::from(sm) - 1 + k * rule.interval;
            let year = index.div_euclid(12);
            let month = u32::try_from(index.rem_euclid(12)).unwrap_or(0) + 1;
            let mut days = month_candidates(rule, year, month, sd);
            days.retain(|d| month_ok(*d));
            (days_from_civil(year, month, 1), apply_set_pos(rule, days))
        }
        Freq::Yearly => {
            let year = sy + k * rule.interval;
            let months: &[u32] = if rule.by_month.is_empty() {
                std::slice::from_ref(&sm)
            } else {
                &rule.by_month
            };
            let mut days: Vec<i64> = months
                .iter()
                .flat_map(|month| month_candidates(rule, year, *month, sd))
                .collect();
            days.sort_unstable();
            days.dedup();
            (days_from_civil(year, 1, 1), apply_set_pos(rule, days))
        }
    }
}

/// 沒有 `COUNT` 時可直接跳到視窗附近的起始週期索引。
fn first_period(rule: &Rule, start_day: i64, from_day: i64) -> i64 {
    if rule.count.is_some() || from_day <= start_day {
        return 0;
    }
    let (sy, sm, _) = civil_from_days(start_day);
    let (fy, fm, _) = civil_from_days(from_day);
    let skipped = match rule.freq {
        Freq::Daily => (from_day - start_day) / rule.interval,
        Freq::Weekly => (from_day - start_day) / (rule.interval * 7),
        Freq::Monthly => ((fy - sy) * 12 + i64::from(fm) - i64::from(sm)) / rule.interval,
        Freq::Yearly => (fy - sy) / rule.interval,
    };
    (skipped - 1).max(0)
}

/// 依規則由 `start_day` 起逐一產生發生日期（遞增），只回報 `from_day..=to_day` 內的日期。
///
/// `COUNT` 會計入視窗之前的發生次數；`visit` 回傳 `false` 時（例如超過 `UNTIL`）停止展開。
pub(super) fn expand(
    rule: &Rule,
    start_day: i64,
    from_day: i64,
    to_day: i64,
    visit: &mut dyn FnMut(i64) -> bool,
) {
    let mut produced: u32 = 0;
    let mut k = first_period(rule, start_day, from_day);
    for _ in 0..MAX_PERIODS {
        let (period_start, days) = period(rule, start_day, k);
        if period_start > to_day {
            return;
        }
        for day in days {
            if day < start_day {
                continue;
            }
            if rule.count.is_some_and(|limit| produced >= limit) || day > to_day {
                return;
            }
            produced = produced.saturating_add(1);
            if day >= from_day && !visit(day) {
                return;
            }
        }
        if rule.count.is_some_and(|limit| produced >= limit) {
            return;
        }
        k += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(rule_text: &str, start: (i64, u32, u32), from: i64, to: i64) -> Vec<String> {
        let rule = parse_rule(rule_text).unwrap();
        let mut out = Vec::new();
        expand(
            &rule,
            days_from_civil(start.0, start.1, start.2),
            from,
            to,
            &mut |day| {
                let (y, m, d) = civil_from_days(day);
                out.push(format!("{y:04}-{m:02}-{d:02}"));
                true
            },
        );
        out
    }

    const DEC1: i64 = 20_788; // 2026-12-01
    const DEC31: i64 = 20_818;

    #[test]
    fn parses_rule_parts() {
        let rule = parse_rule("FREQ=WEEKLY;INTERVAL=2;COUNT=5;BYDAY=MO,-1FR,2tu;WKST=SU").unwrap();
        assert_eq!(rule.freq, Freq::Weekly);
        assert_eq!(rule.interval, 2);
        assert_eq!(rule.count, Some(5));
        assert_eq!(rule.by_day, vec![(0, 0), (-1, 4), (2, 1)]);
        assert_eq!(rule.wkst, 6);
        assert!(parse_rule("FREQ=HOURLY").is_none());
        assert!(parse_rule("INTERVAL=2").is_none());
        assert!(parse_rule("FREQ=DAILY;COUNT=abc").is_none());
        assert!(parse_rule("").is_none());
    }

    #[test]
    fn expands_daily_with_interval_and_window_skip() {
        assert_eq!(
            collect("FREQ=DAILY;INTERVAL=10", (2020, 1, 1), DEC1, DEC31),
            // 2020-01-01 + 10n：2026-12-05、15、25
            vec!["2026-12-05", "2026-12-15", "2026-12-25"]
        );
    }

    #[test]
    fn count_includes_occurrences_before_window() {
        assert_eq!(
            collect("FREQ=DAILY;COUNT=5", (2026, 11, 28), DEC1, DEC31),
            vec!["2026-12-01", "2026-12-02"]
        );
        assert_eq!(
            collect("FREQ=DAILY;COUNT=3", (2026, 11, 1), DEC1, DEC31),
            Vec::<String>::new()
        );
    }

    #[test]
    fn expands_weekly_by_day_with_interval() {
        // 2026-12-01 為週二
        assert_eq!(
            collect(
                "FREQ=WEEKLY;BYDAY=TU,TH;INTERVAL=2",
                (2026, 12, 1),
                DEC1,
                DEC31
            ),
            vec![
                "2026-12-01",
                "2026-12-03",
                "2026-12-15",
                "2026-12-17",
                "2026-12-29",
                "2026-12-31"
            ]
        );
        // 沒有 BYDAY 時沿用起始日的星期
        assert_eq!(
            collect("FREQ=WEEKLY", (2026, 11, 4), DEC1, DEC1 + 13),
            vec!["2026-12-02", "2026-12-09"]
        );
    }

    #[test]
    fn weekly_respects_week_start_for_intervals() {
        // RFC 5545 範例：1997-08-05（週二）起，隔週的週二與週日，共 4 次
        let from = days_from_civil(1997, 8, 1);
        let to = days_from_civil(1997, 9, 30);
        assert_eq!(
            collect(
                "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=MO",
                (1997, 8, 5),
                from,
                to
            ),
            vec!["1997-08-05", "1997-08-10", "1997-08-19", "1997-08-24"]
        );
        assert_eq!(
            collect(
                "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU",
                (1997, 8, 5),
                from,
                to
            ),
            vec!["1997-08-05", "1997-08-17", "1997-08-19", "1997-08-31"]
        );
    }

    #[test]
    fn expands_monthly_variants() {
        let to = days_from_civil(2027, 3, 31);
        // 每月 31 日：略過沒有 31 日的月份
        assert_eq!(
            collect("FREQ=MONTHLY", (2026, 10, 31), DEC1, to),
            vec!["2026-12-31", "2027-01-31", "2027-03-31"]
        );
        // 每月第二個週二與最後一個週五
        assert_eq!(
            collect(
                "FREQ=MONTHLY;BYDAY=2TU,-1FR",
                (2026, 12, 1),
                DEC1,
                DEC31 + 31
            ),
            vec!["2026-12-08", "2026-12-25", "2027-01-12", "2027-01-29"]
        );
        // 每月最後一天
        assert_eq!(
            collect("FREQ=MONTHLY;BYMONTHDAY=-1", (2026, 12, 1), DEC1, to),
            vec!["2026-12-31", "2027-01-31", "2027-02-28", "2027-03-31"]
        );
        // 每月最後一個工作日（BYSETPOS）
        assert_eq!(
            collect(
                "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
                (2026, 12, 1),
                DEC1,
                DEC31 + 31
            ),
            vec!["2026-12-31", "2027-01-29"]
        );
    }

    #[test]
    fn expands_yearly_variants() {
        let from = days_from_civil(2026, 1, 1);
        let to = days_from_civil(2030, 12, 31);
        // 2 月 29 日生日只出現在閏年
        assert_eq!(
            collect("FREQ=YEARLY", (2024, 2, 29), from, to),
            vec!["2028-02-29"]
        );
        assert_eq!(
            collect("FREQ=YEARLY;INTERVAL=2", (2025, 12, 25), from, to),
            vec!["2027-12-25", "2029-12-25"]
        );
        // 美國感恩節：11 月第四個週四
        assert_eq!(
            collect(
                "FREQ=YEARLY;BYMONTH=11;BYDAY=4TH",
                (2020, 11, 26),
                from,
                days_from_civil(2027, 12, 31)
            ),
            vec!["2026-11-26", "2027-11-25"]
        );
    }

    #[test]
    fn visit_can_stop_expansion() {
        let rule = parse_rule("FREQ=DAILY").unwrap();
        let mut seen = 0;
        expand(&rule, DEC1, DEC1, DEC31, &mut |_| {
            seen += 1;
            seen < 3
        });
        assert_eq!(seen, 3);
    }

    #[test]
    fn nth_weekday_lookup() {
        // 2026 年 3 月第二個週日為 3 月 8 日；11 月第一個週日為 11 月 1 日
        assert_eq!(
            nth_weekday_of_month(2026, 3, 2, 6),
            Some(days_from_civil(2026, 3, 8))
        );
        assert_eq!(
            nth_weekday_of_month(2026, 11, 1, 6),
            Some(days_from_civil(2026, 11, 1))
        );
        assert_eq!(
            nth_weekday_of_month(2026, 10, -1, 6),
            Some(days_from_civil(2026, 10, 25))
        );
        assert_eq!(nth_weekday_of_month(2026, 2, 5, 0), None);
        assert_eq!(nth_weekday_of_month(2026, 13, 1, 0), None);
    }
}
