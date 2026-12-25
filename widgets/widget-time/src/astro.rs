//! 二十四節氣的日期（在本機推算，不連網）；太陽的位置取自 [`deskkit_sdk::sky`]。
//!
//! 節氣採低精度太陽視黃經（誤差約 0.01 度，十餘分鐘以內）。

use deskkit_sdk::sky::sun_longitude;
use deskkit_sdk::time::civil_from_days;

/// 一天的秒數。
const DAY: f64 = 86_400.0;
/// 節氣以東八區的日期為準。
const TERM_OFFSET_SECS: f64 = 8.0 * 3_600.0;
/// 由春分（黃經 0 度）起，每 15 度一個。
const TERMS: [&str; 24] = [
    "春分", "清明", "穀雨", "立夏", "小滿", "芒種", "夏至", "小暑", "大暑", "立秋", "處暑", "白露",
    "秋分", "寒露", "霜降", "立冬", "小雪", "大雪", "冬至", "小寒", "大寒", "立春", "雨水", "驚蟄",
];

/// 天數轉為浮點數（卡片處理的日期遠小於 2 的 31 次方）。
fn days(epoch_day: i64) -> f64 {
    i32::try_from(epoch_day).map_or(0.0, f64::from)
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

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_sdk::sky::sun_times;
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
