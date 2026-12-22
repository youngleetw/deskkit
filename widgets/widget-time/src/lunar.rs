//! 公曆轉農曆：日期、閏月、天干地支與生肖（行事曆與時鐘共用）。

/// 公元 2000–2100 年農曆資料表（經 Windows `ChineseLunisolarCalendar` 校驗；每項 4 bytes，零外部依賴）。
///
/// 位元格式：
/// - `bits 0..=3`: 閏月月份（`0` 表示無閏月，`1..=12` 表示閏幾月）
/// - `bits 4..=15`: 正月至臘月之大小月（`bit 15` 為正月，`1`=30 天、`0`=29 天）
/// - `bit 16`: 閏月大小（`1`=30 天、`0`=29 天）
const LUNAR_YEAR_START: i64 = 2000;
/// 農曆 2000 年正月初一對應公曆 `2000-02-05`（UNIX Epoch 第 `10992` 天）。
const LUNAR_BASE_EPOCH_DAY: i64 = 10_992;

const LUNAR_INFO_2000_2100: [u32; 101] = [
    0x0C960, 0x0D954, 0x0D4A0, 0x0DA50, 0x07552, 0x056A0, 0x0ABB7, 0x025D0, 0x092D0, 0x0CAB5,
    0x0A950, 0x0B4A0, 0x0BAA4, 0x0AD50, 0x055D9, 0x04BA0, 0x0A5B0, 0x15176, 0x052B0, 0x0A930,
    0x07954, 0x06AA0, 0x0AD50, 0x05B52, 0x04B60, 0x0A6E6, 0x0A4E0, 0x0D260, 0x0EA65, 0x0D530,
    0x05AA0, 0x076A3, 0x096D0, 0x04AFB, 0x04AD0, 0x0A4D0, 0x1D0B6, 0x0D250, 0x0D520, 0x0DD45,
    0x0B5A0, 0x056D0, 0x055B2, 0x049B0, 0x0A577, 0x0A4B0, 0x0AA50, 0x1B255, 0x06D20, 0x0ADA0,
    0x14B63, 0x09370, 0x049F8, 0x04970, 0x064B0, 0x168A6, 0x0EA50, 0x06B20, 0x1A6C4, 0x0AAE0,
    0x092E0, 0x0D2E3, 0x0C960, 0x0D557, 0x0D4A0, 0x0DA50, 0x05D55, 0x056A0, 0x0A6D0, 0x055D4,
    0x052D0, 0x0A9B8, 0x0A950, 0x0B4A0, 0x0B6A6, 0x0AD50, 0x055A0, 0x0ABA4, 0x0A5B0, 0x052B0,
    0x0B273, 0x06930, 0x07337, 0x06AA0, 0x0AD50, 0x14B55, 0x04B60, 0x0A570, 0x054E4, 0x0D260,
    0x0E968, 0x0D520, 0x0DAA0, 0x16AA6, 0x056D0, 0x04AE0, 0x0A9D4, 0x0A4D0, 0x0D150, 0x0F252,
    0x0D520,
];

const HEAVENLY_STEMS: [&str; 10] = ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
const EARTHLY_BRANCHES: [&str; 12] = [
    "子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥",
];
const ZODIACS: [&str; 12] = [
    "鼠", "牛", "虎", "兔", "龍", "蛇", "馬", "羊", "猴", "雞", "狗", "豬",
];
const LUNAR_MONTH_NAMES: [&str; 12] = [
    "正月", "二月", "三月", "四月", "五月", "六月", "七月", "八月", "九月", "十月", "冬月", "臘月",
];

/// 計算出的農曆日期（年、月、日與是否閏月）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LunarDate {
    /// 農曆年份（例如 `2026`）
    pub(crate) year: i64,
    /// 農曆月份（`1..=12`）
    pub(crate) month: u8,
    /// 農曆日（`1..=30`）
    pub(crate) day: u8,
    /// 是否為閏月
    pub(crate) is_leap: bool,
}

fn lunar_month_days(info: u32, month_1based: u8) -> i64 {
    let shift = 16_u32.saturating_sub(u32::from(month_1based));
    if (info & (1_u32 << shift)) != 0 {
        30
    } else {
        29
    }
}

const fn lunar_leap_month(info: u32) -> u8 {
    (info & 0xF) as u8
}

const fn lunar_leap_days(info: u32) -> i64 {
    if lunar_leap_month(info) == 0 {
        0
    } else if (info & 0x1_0000) != 0 {
        30
    } else {
        29
    }
}

fn lunar_year_days(info: u32) -> i64 {
    let mut sum = 0_i64;
    let mut m = 1_u8;
    while m <= 12 {
        sum += lunar_month_days(info, m);
        m += 1;
    }
    sum + lunar_leap_days(info)
}

/// 由 UNIX Epoch 天數推算農曆日期（支援公曆 2000-02-05 至 2101-01-28）。
pub(crate) fn lunar_from_epoch_day(epoch_day: i64) -> Option<LunarDate> {
    let mut offset = epoch_day - LUNAR_BASE_EPOCH_DAY;
    if offset < 0 {
        return None;
    }

    let mut year_idx = 0_usize;
    while year_idx < LUNAR_INFO_2000_2100.len() {
        let days = lunar_year_days(LUNAR_INFO_2000_2100[year_idx]);
        if offset < days {
            break;
        }
        offset -= days;
        year_idx += 1;
    }

    if year_idx >= LUNAR_INFO_2000_2100.len() {
        return None;
    }

    let info = LUNAR_INFO_2000_2100[year_idx];
    let leap = lunar_leap_month(info);
    let mut month = 1_u8;
    let mut is_leap = false;

    while month <= 12 {
        let mdays = lunar_month_days(info, month);
        if offset < mdays {
            break;
        }
        offset -= mdays;

        if leap == month {
            let ldays = lunar_leap_days(info);
            if offset < ldays {
                is_leap = true;
                break;
            }
            offset -= ldays;
        }
        month += 1;
    }

    let day = u8::try_from(offset + 1).ok()?;
    let year = LUNAR_YEAR_START + i64::try_from(year_idx).ok()?;
    Some(LunarDate {
        year,
        month,
        day,
        is_leap,
    })
}

/// 格式化精簡農曆月日（例如：`冬月初一`、`閏六月初一`，桌面卡片極簡呈現）。
pub(crate) fn format_lunar_short(lunar: LunarDate) -> String {
    let month_name = LUNAR_MONTH_NAMES[usize::from(lunar.month.saturating_sub(1)).min(11)];
    let leap_prefix = if lunar.is_leap { "閏" } else { "" };
    let day_name = format_lunar_day(lunar.day);
    format!("{leap_prefix}{month_name}{day_name}")
}

/// 格式化天干地支紀年、生肖與農曆月日（例如：`丙午馬年 冬月初一`）。
pub(crate) fn format_lunar_date(lunar: LunarDate) -> String {
    let idx = (lunar.year - 4).rem_euclid(60);
    let stem = HEAVENLY_STEMS[usize::try_from(idx % 10).unwrap_or(0)];
    let branch = EARTHLY_BRANCHES[usize::try_from(idx % 12).unwrap_or(0)];
    let zodiac = ZODIACS[usize::try_from(idx % 12).unwrap_or(0)];
    let month_name = LUNAR_MONTH_NAMES[usize::from(lunar.month.saturating_sub(1)).min(11)];
    let leap_prefix = if lunar.is_leap { "閏" } else { "" };
    let day_name = format_lunar_day(lunar.day);
    format!("{stem}{branch}{zodiac}年 {leap_prefix}{month_name}{day_name}")
}

fn format_lunar_day(day: u8) -> &'static str {
    const NAMES: [&str; 30] = [
        "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十", "十一",
        "十二", "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十", "廿一", "廿二",
        "廿三", "廿四", "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
    ];
    NAMES[usize::from(day.saturating_sub(1)).min(29)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_accurate_lunar_dates_and_sexagenary_years() {
        // 2024-02-10 (epoch day 19763) = 甲辰龍年 正月初一
        let l2024 = lunar_from_epoch_day(19_763).expect("2024 lunar");
        assert_eq!(
            l2024,
            LunarDate {
                year: 2024,
                month: 1,
                day: 1,
                is_leap: false,
            }
        );
        assert_eq!(format_lunar_date(l2024), "甲辰龍年 正月初一");

        // 2025-07-25 (epoch day 20294) = 乙巳蛇年 閏六月初一
        let l2025_leap = lunar_from_epoch_day(20_294).expect("2025 leap lunar");
        assert_eq!(
            l2025_leap,
            LunarDate {
                year: 2025,
                month: 6,
                day: 1,
                is_leap: true,
            }
        );
        assert_eq!(format_lunar_date(l2025_leap), "乙巳蛇年 閏六月初一");

        // 2026-12-09 (epoch day 20796) = 丙午馬年 冬月初一
        let l2026 = lunar_from_epoch_day(20_796).expect("2026 lunar");
        assert_eq!(
            l2026,
            LunarDate {
                year: 2026,
                month: 11,
                day: 1,
                is_leap: false,
            }
        );
        assert_eq!(format_lunar_date(l2026), "丙午馬年 冬月初一");
    }
}
