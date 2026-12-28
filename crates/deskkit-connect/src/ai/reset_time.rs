//! 用量畫面上的重置時間：「Resets 6:20am (Asia/Taipei) · 4h 38m of 5h」、「Resets Dec 31, 1pm (…) · day 3 of 7」。
//!
//! 畫面用這台電腦的時區寫時間，沒有年份，也可能沒有日期；換算後不在這段額度的範圍內就當成不知道。
#![forbid(unsafe_code)]

use super::super::days_from_civil;

const DAY: i64 = 86_400;
/// 顯示的時間取整到分鐘或小時，允許的誤差（秒）。
const SLACK: i64 = 15 * 60;
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// 現在的時間與這台電腦的時差。
pub(super) struct Clock {
    /// 現在（Unix 秒）
    pub(super) now: i64,
    /// 某個時間點（Unix 毫秒）的時差（分鐘，東正西負）
    pub(super) offset_at: fn(u64) -> Option<i32>,
}

impl Clock {
    pub(super) fn this_computer() -> Self {
        Self {
            now: super::super::now_unix(),
            offset_at: crate::local_time::offset_at,
        }
    }

    fn offset(&self, unix: i64) -> Option<i64> {
        let ms = u64::try_from(unix).ok()?.checked_mul(1000)?;
        (self.offset_at)(ms).map(|minutes| i64::from(minutes) * 60)
    }

    /// 這台電腦的日期與時間（從 1970 年起算的秒）換算成 Unix 秒。
    fn unix(&self, local: i64) -> Option<i64> {
        // 第二次以算出的時間查時差：日光節約時間切換前後才會不同
        let first = local - self.offset(local)?;
        Some(local - self.offset(first)?)
    }
}

/// 一行小寫文字裡的重置時間；`window` 是這段額度的秒數。
pub(super) fn parse(line: &str, window: u64, clock: &Clock) -> Option<u64> {
    let window = i64::try_from(window).ok()?;
    let (_, rest) = line.split_once("resets ")?;
    let when = rest.split(['(', '\u{b7}']).next()?.trim();
    // 分隔點後面是這段時間已經過了多久
    let gone = rest
        .rsplit_once('\u{b7}')
        .and_then(|(_, tail)| elapsed(tail, window));
    let fits = |at: i64| at > clock.now && at <= clock.now + window + SLACK;
    let Some(times) = moments(when, clock) else {
        // 看不懂時間：用經過的時間推算
        return gone
            .map(|gone| clock.now + window - gone)
            .filter(|at| fits(*at))
            .and_then(|at| u64::try_from(at).ok());
    };
    let at = times.into_iter().find(|at| fits(*at))?;
    // 兩種寫法對不起來（例如程式用的時區和這台電腦不同）：寧可不顯示
    let agrees = gone.is_none_or(|gone| {
        let left = at - clock.now;
        (left - (window - gone)).abs() <= SLACK || (left - gone).abs() <= SLACK
    });
    u64::try_from(at).ok().filter(|_| agrees)
}

/// `4h 38m of 5h`：只看得懂時與分，而且總長要和這段額度相同。
fn elapsed(tail: &str, window: i64) -> Option<i64> {
    let (gone, whole) = tail.trim().split_once(" of ")?;
    let gone = duration(gone)?;
    (duration(whole)? == window && gone <= window).then_some(gone)
}

fn duration(text: &str) -> Option<i64> {
    let mut total = 0;
    let mut any = false;
    for word in text.split_whitespace() {
        let (digits, unit) = word.split_at_checked(word.len().checked_sub(1)?)?;
        let count: i64 = digits.parse().ok().filter(|n| (0..=9999).contains(n))?;
        total += count
            * match unit {
                "d" => DAY,
                "h" => 3600,
                "m" => 60,
                "s" => 1,
                _ => return None,
            };
        any = true;
    }
    any.then_some(total)
}

/// 文字可能代表的時間點（沒有年份或日期時各有兩個）。
fn moments(when: &str, clock: &Clock) -> Option<Vec<i64>> {
    let local_now = clock.now + clock.offset(clock.now)?;
    let today = local_now.div_euclid(DAY);
    let mut month = None;
    let mut day = None;
    let mut year = None;
    let mut time = None;
    let mut words = when
        .split([' ', ',', '\u{a0}', '\u{202f}'])
        .filter(|w| !w.is_empty() && *w != "at")
        .peekable();
    while let Some(word) = words.next() {
        if let Some(at) = MONTHS.iter().position(|m| word.starts_with(m)) {
            month = u32::try_from(at + 1).ok();
        } else if month.is_some() && day.is_none() {
            day = Some(word.parse::<u32>().ok().filter(|d| (1..=31).contains(d))?);
        } else if day.is_some() && year.is_none() && word.len() == 4 && !word.contains(':') {
            // 1000 以上的四位數是年份；時間一定有冒號或 am、pm
            match word.parse::<i64>() {
                Ok(n) => year = Some(n),
                Err(_) => time = Some(hour_and_minute(word, None)?),
            }
        } else {
            let half = words.next_if(|w| matches!(*w, "am" | "pm"));
            if time.replace(hour_and_minute(word, half)?).is_some() {
                return None;
            }
        }
    }
    let time = time?;
    let days = match (month, day) {
        (Some(month), Some(day)) => {
            let years = if let Some(year) = year {
                vec![year]
            } else {
                // 今天是哪一年：由一月一日倒推
                let guess = 1970 + today.div_euclid(366);
                (guess..guess + 3).collect()
            };
            years
                .into_iter()
                .map(|year| days_from_civil(year, month, day))
                .collect()
        }
        (None, None) => vec![today, today + 1],
        _ => return None,
    };
    days.into_iter()
        .map(|day| clock.unix(day * DAY + time))
        .collect()
}

/// `6:20am`、`1pm`、`18:20`（從午夜起算的秒數）。
fn hour_and_minute(word: &str, half: Option<&str>) -> Option<i64> {
    let (digits, half) = if let Some(digits) = word.strip_suffix("am") {
        (digits, Some("am"))
    } else if let Some(digits) = word.strip_suffix("pm") {
        (digits, Some("pm"))
    } else {
        (word, half)
    };
    let (hour, minute) = match digits.split_once(':') {
        Some((hour, minute)) if minute.len() == 2 => (hour, minute.parse::<i64>().ok()?),
        Some(_) => return None,
        // 只有一個數字又沒有上下午：看不出是時間
        None => (half.map(|_| digits)?, 0),
    };
    let hour: i64 = hour.parse().ok()?;
    let hour = match half {
        Some(half) if (1..=12).contains(&hour) => hour % 12 + if half == "pm" { 12 } else { 0 },
        None if (0..24).contains(&hour) => hour,
        _ => return None,
    };
    (0..60)
        .contains(&minute)
        .then_some(hour * 3600 + minute * 60)
}

#[cfg(test)]
mod tests {
    use super::super::super::{FIVE_HOURS, ONE_WEEK};
    use super::*;

    /// 台北 2026-12-29 的某個時間。
    fn taipei(hour: i64, minute: i64) -> Clock {
        Clock {
            now: days_from_civil(2026, 12, 29) * DAY + (hour - 8) * 3600 + minute * 60,
            offset_at: |_| Some(480),
        }
    }

    fn local(year: i64, month: u32, day: u32, hour: i64, minute: i64) -> Option<u64> {
        let at = days_from_civil(year, month, day) * DAY + (hour - 8) * 3600 + minute * 60;
        u64::try_from(at).ok()
    }

    #[test]
    fn session_times_are_the_next_such_time_within_five_hours() {
        let parse = |line, clock: &Clock| parse(line, FIVE_HOURS, clock);
        let line = "resets 6:20am (asia/taipei) \u{b7} 4h 38m of 5h";
        assert_eq!(parse(line, &taipei(5, 58)), local(2026, 12, 29, 6, 20));
        // 剩餘的寫法也對得起來
        assert_eq!(parse(line, &taipei(1, 42)), local(2026, 12, 29, 6, 20));
        // 對不起來、已經過去或太久以後
        assert_eq!(parse(line, &taipei(4, 0)), None);
        assert_eq!(parse(line, &taipei(7, 0)), None);
        // 跨過午夜
        let clock = taipei(22, 30);
        for (line, minute) in [
            ("resets 1am (asia/taipei)", 0),
            ("resets 1:05 am", 5),
            ("resets 01:05", 5),
        ] {
            assert_eq!(
                parse(line, &clock),
                local(2026, 12, 30, 1, minute),
                "{line}"
            );
        }
        // 時間看不懂時由經過的時間推算
        let line = "resets soon \u{b7} 4h 38m of 5h";
        assert_eq!(parse(line, &clock), local(2026, 12, 29, 22, 52));
        for line in [
            "resets 6",
            "resets 25:00",
            "resets 13pm",
            "resets",
            "2x",
            "resets 1am 2am",
        ] {
            assert_eq!(parse(line, &clock), None, "{line}");
        }
    }

    #[test]
    fn weekly_times_have_a_date_and_may_be_next_year() {
        let clock = taipei(5, 58);
        let parse = |line| parse(line, ONE_WEEK, &clock);
        for (line, at) in [
            (
                "resets dec 31, 1pm (asia/taipei) \u{b7} day 3 of 7",
                local(2026, 12, 31, 13, 0),
            ),
            ("resets jan 3 at 4:30pm", local(2027, 1, 3, 16, 30)),
            ("resets jan 3, 2027, 16:30", local(2027, 1, 3, 16, 30)),
            // 超過七天、已經過去、不完整
            ("resets jan 9, 1pm", None),
            ("resets dec 20, 1pm", None),
            ("resets dec 31", None),
            ("resets dec, 1pm", None),
            ("resets dec 99, 1pm", None),
        ] {
            assert_eq!(parse(line), at, "{line}");
        }
    }

    #[test]
    fn daylight_saving_changes_are_followed() {
        // 2027-03-14 10:00 UTC 起由 UTC-8 變成 UTC-7
        const CHANGE: i64 = 1_805_018_400;
        assert_eq!(CHANGE, days_from_civil(2027, 3, 14) * DAY + 10 * 3600);
        let clock = Clock {
            now: CHANGE - 3600,
            offset_at: |ms| Some(if ms < 1_805_018_400_000 { -480 } else { -420 }),
        };
        let at = parse("resets 5am", FIVE_HOURS, &clock);
        assert_eq!(at, u64::try_from(CHANGE + 2 * 3600).ok());
    }
}
