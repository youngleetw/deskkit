//! 行事曆用的純日期時間運算（公曆換算、RFC 3339 解析與格式化）。
#![forbid(unsafe_code)]

/// 由公曆 `(年, 月, 日)` 計算 UNIX epoch 天數（Howard Hinnant 演算法）。
pub(crate) const fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let d = day as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 由 UNIX epoch 天數計算公曆 `(年, 月, 日)`。
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(m <= 2);
    (
        year,
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

/// 公曆某年某月的天數。
pub(crate) const fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

/// 星期索引：0 = 週一 … 6 = 週日。
pub(crate) fn weekday_mon0(day: i64) -> u32 {
    u32::try_from((day + 3).rem_euclid(7)).unwrap_or(0)
}

/// 檢查並組成 epoch 天數；月或日超出範圍時回傳 `None`。
pub(crate) fn checked_day(year: i64, month: u32, day: u32) -> Option<i64> {
    let valid = (1..=9_999).contains(&year)
        && (1..=12).contains(&month)
        && day >= 1
        && day <= days_in_month(year, month);
    valid.then(|| days_from_civil(year, month, day))
}

/// 把 epoch 天數格式化為 `YYYYMMDD`。
pub(crate) fn compact_date(day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    format!("{y:04}{m:02}{d:02}")
}

/// 把 UNIX 秒格式化為 RFC 3339 UTC（`YYYY-MM-DDTHH:MM:SSZ`）。
pub(crate) fn format_rfc3339_utc(secs: i64) -> String {
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

/// 查詢某個 UTC 時刻（UNIX 秒）在本機時區的 UTC 偏移（分鐘，含日光節約）。失敗時回傳 0。
pub(crate) fn local_offset_minutes(utc_secs: i64) -> i32 {
    let day = utc_secs.div_euclid(86_400);
    let minute_of_day = utc_secs.rem_euclid(86_400) / 60;
    let (year, month, dom) = civil_from_days(day);
    let fields = (
        year,
        month,
        dom,
        u32::try_from(minute_of_day / 60).unwrap_or(0),
        u32::try_from(minute_of_day % 60).unwrap_or(0),
    );
    let Some((ly, lm, ld, lh, lmin)) = crate::calendar_sys::utc_to_local_civil(fields) else {
        return 0;
    };
    let local_minutes = days_from_civil(ly, lm, ld) * 1_440 + i64::from(lh) * 60 + i64::from(lmin);
    i32::try_from(local_minutes - (day * 1_440 + minute_of_day))
        .ok()
        .filter(|offset| (-14 * 60..=14 * 60).contains(offset))
        .unwrap_or(0)
}

fn digits(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// 解析 `YYYY-MM-DD` 為 epoch 天數。
pub(crate) fn parse_iso_date(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.len() != 10 || !text.is_ascii() {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    checked_day(
        i64::from(digits(text.get(0..4)?)?),
        digits(text.get(5..7)?)?,
        digits(text.get(8..10)?)?,
    )
}

/// 解析 RFC 3339 日期時間為 UNIX 秒。
///
/// 接受 `Z`、`±HH:MM` 與小數秒；沒有時區標記時視為 UTC（Microsoft Graph 搭配
/// `Prefer: outlook.timezone="UTC"` 的回應格式）。
pub(crate) fn parse_rfc3339(text: &str) -> Option<i64> {
    let text = text.trim();
    if !text.is_ascii() || text.len() < 19 {
        return None;
    }
    let day = parse_iso_date(text.get(0..10)?)?;
    if !matches!(text.as_bytes().get(10), Some(b'T' | b't' | b' ')) {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes.get(13) != Some(&b':') || bytes.get(16) != Some(&b':') {
        return None;
    }
    let hour = digits(text.get(11..13)?)?;
    let minute = digits(text.get(14..16)?)?;
    let second = digits(text.get(17..19)?)?;
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut rest = text.get(19..)?;
    if let Some(frac) = rest.strip_prefix('.') {
        let end = frac
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(frac.len());
        rest = frac.get(end..)?;
    }
    let offset_secs = match rest {
        "" | "Z" | "z" => 0,
        _ => {
            let sign = match rest.as_bytes().first() {
                Some(b'+') => 1,
                Some(b'-') => -1,
                _ => return None,
            };
            if rest.len() != 6 || rest.as_bytes().get(3) != Some(&b':') {
                return None;
            }
            let oh = i64::from(digits(rest.get(1..3)?)?);
            let om = i64::from(digits(rest.get(4..6)?)?);
            sign * (oh * 3_600 + om * 60)
        }
    };
    Some(
        day * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second)
            - offset_secs,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trips() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2026, 12, 9), 20_796);
        assert_eq!(civil_from_days(20_796), (2026, 12, 9));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        for day in [-800_000_i64, -1, 0, 59, 11_016, 20_796, 60_000] {
            let (y, m, d) = civil_from_days(day);
            assert_eq!(days_from_civil(y, m, d), day);
        }
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2100, 2), 28);
        assert_eq!(checked_day(2026, 2, 30), None);
        assert_eq!(checked_day(2026, 13, 1), None);
    }

    #[test]
    fn weekday_index_is_monday_based() {
        // 1970-01-01 為週四；2026-12-09 為週三
        assert_eq!(weekday_mon0(0), 3);
        assert_eq!(weekday_mon0(20_796), 2);
        assert_eq!(weekday_mon0(-1), 2);
    }

    #[test]
    fn local_offset_is_a_plausible_zone_offset() {
        let offset = local_offset_minutes(1_796_778_000);
        assert!((-14 * 60..=14 * 60).contains(&offset));
        assert_eq!(offset % 15, 0);
    }

    #[test]
    fn formats_dates() {
        assert_eq!(compact_date(20_796), "20261209");
        assert_eq!(format_rfc3339_utc(1_796_778_000), "2026-12-09T01:00:00Z");
    }

    #[test]
    fn parses_rfc3339_variants() {
        assert_eq!(parse_rfc3339("2026-12-09T01:00:00Z"), Some(1_796_778_000));
        assert_eq!(
            parse_rfc3339("2026-12-09T09:00:00+08:00"),
            Some(1_796_778_000)
        );
        assert_eq!(
            parse_rfc3339("2026-12-08T20:00:00.123-05:00"),
            Some(1_796_778_000)
        );
        assert_eq!(
            parse_rfc3339("2026-12-09T01:00:00.0000000"),
            Some(1_796_778_000)
        );
        assert_eq!(parse_rfc3339("2026-12-09"), None);
        assert_eq!(parse_rfc3339("2026-12-09T25:00:00Z"), None);
        assert_eq!(parse_rfc3339("2026-12-09T01:00:00+0800"), None);
        assert_eq!(parse_rfc3339("二〇二六-12-09T01:00:00Z"), None);
        assert_eq!(parse_iso_date("2026-12-09"), Some(20_796));
        assert_eq!(parse_iso_date("2026-02-30"), None);
    }
}
