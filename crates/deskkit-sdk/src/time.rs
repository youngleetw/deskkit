//! 小工具共用的曆法與本機時間工具（純整數運算，零外部依賴，可於 `wasm32-wasip2` 沙盒內使用）。
//!
//! 沙盒內沒有時區資料庫；宣告 `[refresh] local_time = true` 的小工具會在設定字串收到
//! [`HOST_TZ_CONFIG_KEY`]（本機相對 UTC 的分鐘偏移，已含日光節約），以 [`parse_host_tz`] 取出後
//! 交給 [`LocalDateTime::from_unix_ms`] 換算當地時間。
#![forbid(unsafe_code)]

/// 宿主附加於設定字串的本機時區鍵名。
pub const HOST_TZ_CONFIG_KEY: &str = "host_tz_offset_min";

/// 逐行解析 `key = value` 設定字串，回傳去除空白與外層引號後的鍵值對。
pub fn config_pairs(config: &str) -> impl Iterator<Item = (&str, &str)> {
    config.lines().filter_map(|line| {
        let (key, value) = line.split_once('=')?;
        Some((key.trim(), value.trim().trim_matches('"')))
    })
}

/// 自設定字串取出宿主提供的本機時區偏移（分鐘）；未提供或超出合法範圍時為 `None`。
///
/// 同一按鑰出現多次時取**最後一個**匹配：宿主把最新值附加在設定字串尾端，
/// 因此宿主值優先於小工具自身設定中的舊值或壞值。
#[must_use]
pub fn parse_host_tz(config: &str) -> Option<i32> {
    config_pairs(config)
        .filter(|(key, _)| *key == HOST_TZ_CONFIG_KEY)
        .last()
        .and_then(|(_, value)| value.parse::<i32>().ok())
        .filter(|minutes| (-12 * 60..=14 * 60).contains(minutes))
}

/// 由 UNIX Epoch 起算的天數換算公曆 `(年, 月, 日)`。
#[must_use]
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year,
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

/// 公曆 `(年, 月, 日)` 換算為由 UNIX Epoch 起算的天數。
#[must_use]
pub const fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = month as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 是否為閏年。
#[must_use]
pub const fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// 指定年月的天數；月份不合法時回傳 `30`。
#[must_use]
pub const fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 30,
    }
}

/// 星期索引：`0` 為週一，`6` 為週日。
#[must_use]
pub fn weekday_from_days(epoch_day: i64) -> u32 {
    // 1970-01-01 為週四
    u32::try_from((epoch_day + 3).rem_euclid(7)).unwrap_or(0)
}

/// 解析 `YYYY-MM-DD`（亦接受 `/` 或 `.` 分隔）為由 UNIX Epoch 起算的天數；日期不存在時為 `None`。
#[must_use]
pub fn parse_date(text: &str) -> Option<i64> {
    let mut parts = text.trim().split(['-', '/', '.']);
    let year = parts.next()?.trim().parse::<i64>().ok()?;
    let month = parts.next()?.trim().parse::<u32>().ok()?;
    let day = parts.next()?.trim().parse::<u32>().ok()?;
    if parts.next().is_some()
        || !(1900..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
    {
        return None;
    }
    Some(days_from_civil(year, month, day))
}

/// 已換算為當地時區的日期時間。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalDateTime {
    /// 由 UNIX Epoch 起算的當地天數
    pub epoch_day: i64,
    /// 公曆年
    pub year: i64,
    /// 月 (`1..=12`)
    pub month: u32,
    /// 日 (`1..=31`)
    pub day: u32,
    /// 時 (`0..=23`)
    pub hour: u32,
    /// 分 (`0..=59`)
    pub minute: u32,
    /// 秒 (`0..=59`)
    pub second: u32,
    /// 星期索引（`0` 為週一，`6` 為週日）
    pub weekday: u32,
}

impl LocalDateTime {
    /// 由 UNIX 毫秒時間戳與時區偏移（分鐘）建立當地日期時間。
    #[must_use]
    pub fn from_unix_ms(timestamp_ms: u64, offset_minutes: i32) -> Self {
        let local_secs =
            i64::try_from(timestamp_ms / 1_000).unwrap_or(0) + i64::from(offset_minutes) * 60;
        let epoch_day = local_secs.div_euclid(86_400);
        let secs_of_day = u32::try_from(local_secs.rem_euclid(86_400)).unwrap_or(0);
        let (year, month, day) = civil_from_days(epoch_day);
        Self {
            epoch_day,
            year,
            month,
            day,
            hour: secs_of_day / 3_600,
            minute: secs_of_day % 3_600 / 60,
            second: secs_of_day % 60,
            weekday: weekday_from_days(epoch_day),
        }
    }

    /// 當日已經過的秒數。
    #[must_use]
    pub const fn seconds_of_day(&self) -> u32 {
        self.hour * 3_600 + self.minute * 60 + self.second
    }

    /// 當年的第幾天（`1` 起算）。
    #[must_use]
    pub fn day_of_year(&self) -> u32 {
        u32::try_from(self.epoch_day - days_from_civil(self.year, 1, 1) + 1).unwrap_or(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trips_across_eras_and_leap_days() {
        for (y, m, d) in [
            (1970, 1, 1),
            (2000, 2, 29),
            (2024, 2, 29),
            (2026, 12, 10),
            (2100, 3, 1),
        ] {
            assert_eq!(civil_from_days(days_from_civil(y, m, d)), (y, m, d));
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2026, 12, 10), 20_797);
    }

    #[test]
    fn local_time_applies_offset_and_weekday() {
        // 2026-12-10 11:56:07 UTC = 台北 19:56:07（週四）
        let ms = (20_797 * 86_400 + 11 * 3_600 + 56 * 60 + 7) * 1_000;
        let taipei = LocalDateTime::from_unix_ms(ms, 8 * 60);
        assert_eq!((taipei.year, taipei.month, taipei.day), (2026, 12, 10));
        assert_eq!((taipei.hour, taipei.minute, taipei.second), (19, 56, 7));
        assert_eq!(taipei.weekday, 3);
        assert_eq!(taipei.day_of_year(), 344);
        // 同一瞬間於舊金山仍是清晨，於東京已過 20 點；跨日換算不出錯
        assert_eq!(LocalDateTime::from_unix_ms(ms, -8 * 60).hour, 3);
        let kiritimati = LocalDateTime::from_unix_ms(ms, 14 * 60);
        assert_eq!((kiritimati.day, kiritimati.hour), (11, 1));
    }

    #[test]
    fn parses_dates_and_host_timezone() {
        assert_eq!(parse_date("2026-12-10"), Some(20_797));
        assert_eq!(parse_date(" 2026/12/10 "), Some(20_797));
        assert_eq!(parse_date("2026-02-30"), None);
        assert_eq!(parse_date("2026-13-01"), None);
        assert_eq!(parse_date("next friday"), None);
        assert_eq!(parse_host_tz("a = 1\nhost_tz_offset_min=-480"), Some(-480));
        assert_eq!(parse_host_tz("host_tz_offset_min=9999"), None);
        assert_eq!(parse_host_tz("style = \"ring\""), None);
        // 宿主附加值在尾端：最後一個匹配優先，舊值或壞值被覆蓋
        assert_eq!(
            parse_host_tz("host_tz_offset_min=9999\nhost_tz_offset_min=-480"),
            Some(-480)
        );
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2100, 2), 28);
    }
}
