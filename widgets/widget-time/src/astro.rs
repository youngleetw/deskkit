//! 太陽位置：二十四節氣的日期，以及城市的日出與日落（全部在本機推算，不連網）。
//!
//! 節氣採低精度太陽視黃經（誤差約 0.01 度，十餘分鐘以內）；日出日落誤差約一兩分鐘。

use deskkit_sdk::time::civil_from_days;

/// 一天的秒數。
const DAY: f64 = 86_400.0;
/// 節氣以東八區的日期為準。
const TERM_OFFSET_SECS: f64 = 8.0 * 3_600.0;
/// `2000-01-01 12:00 UTC`（J2000）距 UNIX Epoch 的天數。
const J2000_UNIX_DAYS: f64 = 10_957.5;

/// 由春分（黃經 0 度）起，每 15 度一個。
const TERMS: [&str; 24] = [
    "春分", "清明", "穀雨", "立夏", "小滿", "芒種", "夏至", "小暑", "大暑", "立秋", "處暑", "白露",
    "秋分", "寒露", "霜降", "立冬", "小雪", "大雪", "冬至", "小寒", "大寒", "立春", "雨水", "驚蟄",
];

/// 天數轉為浮點數（卡片處理的日期遠小於 2 的 31 次方）。
fn days(epoch_day: i64) -> f64 {
    i32::try_from(epoch_day).map_or(0.0, f64::from)
}

/// 某時刻（UNIX 天數，可含小數）的太陽視黃經，`0.0..360.0`。
fn sun_longitude(unix_days: f64) -> f64 {
    let t = (unix_days - J2000_UNIX_DAYS) / 36_525.0;
    let mean = 36_000.769_83_f64.mul_add(t, 280.466_46);
    let anomaly = 35_999.050_29_f64.mul_add(t, 357.529_11).to_radians();
    let center = 0.004_817_f64.mul_add(-t, 1.914_602) * anomaly.sin()
        + 0.019_993 * (2.0 * anomaly).sin()
        + 0.000_289 * (3.0 * anomaly).sin();
    let node = 1_934.136_f64.mul_add(-t, 125.04).to_radians();
    0.004_78_f64
        .mul_add(-node.sin(), mean + center - 0.005_69)
        .rem_euclid(360.0)
}

/// 當天（東八區）交的節氣；沒有時為 `None`。
pub(crate) fn term_on(epoch_day: i64) -> Option<&'static str> {
    // 節氣只落在每月 3 到 9 日與 18 到 24 日：其餘日子不必算太陽位置
    let (_, _, day) = civil_from_days(epoch_day);
    if !matches!(day, 3..=9 | 18..=24) {
        return None;
    }
    let sector = |day: i64| {
        let longitude = sun_longitude(days(day) - TERM_OFFSET_SECS / DAY);
        // 0 到 23 的整數
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let index = (longitude / 15.0) as usize;
        index % 24
    };
    let end = sector(epoch_day + 1);
    (sector(epoch_day) != end).then_some(TERMS[end])
}

/// 某地某日的日出與日落（UNIX 秒）；永晝或永夜時為 `None`。
pub(crate) fn sun_times(epoch_day: i64, latitude: f64, longitude: f64) -> Option<(i64, i64)> {
    let noon = days(epoch_day) - 10_957.0 - longitude / 360.0;
    let anomaly = 0.985_600_28_f64.mul_add(noon, 357.529_1).to_radians();
    let center =
        1.914_8 * anomaly.sin() + 0.02 * (2.0 * anomaly).sin() + 0.000_3 * (3.0 * anomaly).sin();
    let ecliptic = anomaly + (center + 180.0 + 102.937_2).to_radians();
    let transit = noon + 0.005_3 * anomaly.sin() - 0.006_9 * (2.0 * ecliptic).sin();
    let sin_declination = ecliptic.sin() * 23.439_7_f64.to_radians().sin();
    let cos_declination = sin_declination.asin().cos();
    let latitude = latitude.to_radians();
    // 太陽上緣貼地平線、加上大氣折射：-0.833 度
    let cos_hour = latitude
        .sin()
        .mul_add(-sin_declination, (-0.833_f64).to_radians().sin())
        / (latitude.cos() * cos_declination);
    if !(-1.0..=1.0).contains(&cos_hour) {
        return None;
    }
    let half_day = cos_hour.acos().to_degrees() / 360.0;
    let secs = |at: f64| {
        #[allow(clippy::cast_possible_truncation)]
        let secs = ((at + J2000_UNIX_DAYS) * DAY).round() as i64;
        secs
    };
    Some((secs(transit - half_day), secs(transit + half_day)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_sdk::time::days_from_civil;

    /// 2026 與 2027 年全部節氣，日期取自日本國立天文台曆要項（換算為東八區）。
    #[test]
    fn solar_terms_fall_on_the_published_days() {
        // 由小寒起，每月兩個
        let published = [
            (
                2026,
                [
                    5, 20, 4, 18, 5, 20, 5, 20, 5, 21, 5, 21, 7, 23, 7, 23, 7, 23, 8, 23, 7, 22, 7,
                    22,
                ],
            ),
            (
                2027,
                [
                    5, 20, 4, 19, 6, 21, 5, 20, 6, 21, 6, 21, 7, 23, 8, 23, 8, 23, 8, 23, 7, 22, 7,
                    22,
                ],
            ),
        ];
        for (year, days) in published {
            for (index, day) in (0_u32..).zip(days) {
                let at = days_from_civil(year, index / 2 + 1, day);
                let name = TERMS[(usize::try_from(index).unwrap() + 19) % 24];
                assert_eq!(term_on(at), Some(name), "{year}-{}-{day}", index / 2 + 1);
            }
            let first = days_from_civil(year, 1, 1);
            assert_eq!((first..first + 365).filter_map(term_on).count(), 24);
        }
    }

    #[test]
    fn sunrise_and_sunset_are_within_a_few_minutes() {
        let day = days_from_civil(2026, 12, 24);
        let (rise, set) = sun_times(day, 25.04, 121.56).unwrap();
        let minutes = |secs: i64| (secs + 8 * 3_600 - day * 86_400) / 60;
        // 台北：日出 06:35、日落 17:10
        assert!((minutes(rise) - 395).abs() <= 3, "{}", minutes(rise));
        assert!((minutes(set) - 1_030).abs() <= 3, "{}", minutes(set));
        // 北極圈內的冬至沒有日出
        assert_eq!(sun_times(day, 78.0, 15.0), None);
    }
}
