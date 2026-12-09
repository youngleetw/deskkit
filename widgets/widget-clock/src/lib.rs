//! 官方內建小工具：時鐘 / 世界時鐘（對照 `MiniDock` 時間與日期功能：24H/12H、秒數切換、農曆與天干地支紀年）。
//!
//! 預設關閉秒數顯示時採 `on_wakeup` 整分喚醒（零不必要重繪），開啟秒數時自動切換每秒更新。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{FrameContext, SemanticColor, UiNode, Widget, WidgetSize};

/// 城市時區設定（相對 UTC 的分鐘偏移）。
#[derive(Debug, Clone, Copy)]
struct CityZone {
    label: &'static str,
    offset_minutes: i32,
}

const DEFAULT_CITIES: [CityZone; 3] = [
    CityZone {
        label: "台北",
        offset_minutes: 8 * 60,
    },
    CityZone {
        label: "東京",
        offset_minutes: 9 * 60,
    },
    CityZone {
        label: "舊金山",
        offset_minutes: -8 * 60,
    },
];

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

/// 時鐘 / 世界時鐘小工具狀態。
#[derive(Debug)]
pub struct ClockWidget {
    last_timestamp_ms: u64,
    local_offset_minutes: i32,
    use_24h: bool,
    show_seconds: bool,
    show_lunar: bool,
}

impl Default for ClockWidget {
    fn default() -> Self {
        Self {
            last_timestamp_ms: 0,
            local_offset_minutes: 8 * 60,
            use_24h: true,
            show_seconds: false,
            show_lunar: true,
        }
    }
}

impl ClockWidget {
    fn format_time(
        &self,
        timestamp_ms: u64,
        offset_minutes: i32,
        include_seconds: bool,
    ) -> (String, String) {
        let total_secs = i64::try_from(timestamp_ms / 1_000).unwrap_or(0);
        let shifted = total_secs + i64::from(offset_minutes) * 60;
        let secs_in_day = shifted.rem_euclid(86_400);
        let hour24 = secs_in_day / 3_600;
        let minute = (secs_in_day % 3_600) / 60;
        let second = secs_in_day % 60;

        if self.use_24h {
            let text = if include_seconds {
                format!("{hour24:02}:{minute:02}:{second:02}")
            } else {
                format!("{hour24:02}:{minute:02}")
            };
            (text, String::new())
        } else {
            let suffix = if hour24 >= 12 { "PM" } else { "AM" };
            let h12 = match hour24 % 12 {
                0 => 12,
                h => h,
            };
            let text = if include_seconds {
                format!("{h12:02}:{minute:02}:{second:02}")
            } else {
                format!("{h12:02}:{minute:02}")
            };
            (text, suffix.to_string())
        }
    }

    fn format_date_and_lunar(&self, timestamp_ms: u64, offset_minutes: i32) -> (String, String) {
        let total_secs = i64::try_from(timestamp_ms / 1_000).unwrap_or(0);
        let shifted = total_secs + i64::from(offset_minutes) * 60;
        let days_since_epoch = shifted.div_euclid(86_400);
        // 1970-01-01 為星期四 (index 4)
        let weekday = (days_since_epoch + 4).rem_euclid(7);
        let weekday_str = match weekday {
            0 => "週日",
            1 => "週一",
            2 => "週二",
            3 => "週三",
            4 => "週四",
            5 => "週五",
            _ => "週六",
        };
        let (_year, month, day) = civil_from_days(days_since_epoch);
        let gregorian = format!("{month:02}/{day:02} {weekday_str}");
        let lunar = if self.show_lunar {
            lunar_from_epoch_day(days_since_epoch).map_or_else(String::new, format_lunar_short)
        } else {
            String::new()
        };
        (gregorian, lunar)
    }

    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "use_24h" => self.use_24h = val == "true" || val == "1",
                    "show_seconds" => self.show_seconds = val == "true" || val == "1",
                    "show_lunar" => self.show_lunar = val == "true" || val == "1",
                    _ => {}
                }
            }
        }
    }
}

/// 計算出的農曆日期（年、月、日與是否閏月）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LunarDate {
    /// 農曆年份（例如 `2026`）
    pub year: i64,
    /// 農曆月份（`1..=12`）
    pub month: u8,
    /// 農曆日（`1..=30`）
    pub day: u8,
    /// 是否為閏月
    pub is_leap: bool,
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
#[must_use]
pub fn lunar_from_epoch_day(epoch_day: i64) -> Option<LunarDate> {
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
#[must_use]
pub fn format_lunar_short(lunar: LunarDate) -> String {
    let month_name = LUNAR_MONTH_NAMES[usize::from(lunar.month.saturating_sub(1)).min(11)];
    let leap_prefix = if lunar.is_leap { "閏" } else { "" };
    let day_name = format_lunar_day(lunar.day);
    format!("{leap_prefix}{month_name}{day_name}")
}

/// 格式化天干地支紀年、生肖與農曆月日（例如：`丙午馬年 冬月初一`）。
#[must_use]
pub fn format_lunar_date(lunar: LunarDate) -> String {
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

/// Howard Hinnant 演算法：由 UNIX epoch 天數計算公曆 `(year, month, day)`（零依賴、WASM 友善）。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = u64::try_from(z - era * 146_097).unwrap_or(0);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = i64::try_from(yoe).unwrap_or(0) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (
        year,
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

impl Widget for ClockWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.clock"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        let unit = if self.show_seconds { 1_000 } else { 60_000 };
        let prev_tick = self.last_timestamp_ms / unit;
        let next_tick = timestamp_ms / unit;
        self.last_timestamp_ms = timestamp_ms;
        prev_tick != next_tick || prev_tick == 0
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "toggle_24h" => {
                self.use_24h = !self.use_24h;
                true
            }
            "toggle_seconds" => {
                self.show_seconds = !self.show_seconds;
                true
            }
            "toggle_lunar" => {
                self.show_lunar = !self.show_lunar;
                true
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let ts = if ctx.timestamp_ms > 0 {
            ctx.timestamp_ms
        } else {
            self.last_timestamp_ms
        };
        let (time_str, suffix) = self.format_time(ts, self.local_offset_minutes, self.show_seconds);
        let (date_str, lunar_str) = self.format_date_and_lunar(ts, self.local_offset_minutes);

        match ctx.size {
            WidgetSize::Small2x2 => {
                // macOS 極致簡約設計：圓潤數字為主視覺，搭配極簡時鐘與月相向量圖示
                let mut rows = vec![
                    UiNode::Text {
                        content: "[clock] 台北".to_string(),
                        size: 12.0,
                        weight: 600,
                        color: SemanticColor::Accent,
                        tabular_nums: false,
                        ellipsis: true,
                    },
                    UiNode::Spacer,
                    UiNode::Text {
                        content: if suffix.is_empty() {
                            time_str
                        } else {
                            format!("{time_str} {suffix}")
                        },
                        size: if self.show_seconds { 23.5 } else { 36.0 },
                        weight: 600,
                        color: SemanticColor::Primary,
                        tabular_nums: true,
                        ellipsis: false,
                    },
                    UiNode::caption(date_str, 11.5, true),
                ];
                if !lunar_str.is_empty() {
                    rows.push(UiNode::Text {
                        content: format!("[moon] {lunar_str}"),
                        size: 11.0,
                        weight: 500,
                        color: SemanticColor::Accent,
                        tabular_nums: false,
                        ellipsis: true,
                    });
                }
                UiNode::VStack {
                    gap: 3.0,
                    padding: 16.0,
                    children: rows,
                }
            }
            WidgetSize::Medium4x2 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                let city_cards = DEFAULT_CITIES
                    .iter()
                    .map(|city| {
                        let (hm, sfx) =
                            self.format_time(ts, city.offset_minutes, self.show_seconds);
                        let display = if sfx.is_empty() {
                            hm
                        } else {
                            format!("{hm} {sfx}")
                        };
                        let diff_hours = (city.offset_minutes - self.local_offset_minutes) / 60;
                        let diff_label = match diff_hours.cmp(&0) {
                            std::cmp::Ordering::Equal => "●".to_string(),
                            std::cmp::Ordering::Greater => format!("+{diff_hours}h"),
                            std::cmp::Ordering::Less => format!("{diff_hours}h"),
                        };
                        UiNode::VStack {
                            gap: 4.0,
                            padding: 4.0,
                            children: vec![
                                UiNode::Text {
                                    content: city.label.to_string(),
                                    size: 12.0,
                                    weight: 600,
                                    color: if diff_hours == 0 {
                                        SemanticColor::Accent
                                    } else {
                                        SemanticColor::Secondary
                                    },
                                    tabular_nums: false,
                                    ellipsis: true,
                                },
                                UiNode::Text {
                                    content: display,
                                    size: if self.show_seconds { 19.5 } else { 25.0 },
                                    weight: 600,
                                    color: SemanticColor::Primary,
                                    tabular_nums: true,
                                    ellipsis: false,
                                },
                                UiNode::Text {
                                    content: diff_label,
                                    size: 10.5,
                                    weight: 500,
                                    color: if diff_hours == 0 {
                                        SemanticColor::Accent
                                    } else {
                                        SemanticColor::Secondary
                                    },
                                    tabular_nums: true,
                                    ellipsis: true,
                                },
                            ],
                        }
                    })
                    .collect();

                let mut header_children = vec![UiNode::Text {
                    content: format!("[clock] {date_str}"),
                    size: 11.5,
                    weight: 600,
                    color: SemanticColor::Secondary,
                    tabular_nums: true,
                    ellipsis: true,
                }];
                if !lunar_str.is_empty() {
                    header_children.push(UiNode::Spacer);
                    header_children.push(UiNode::Text {
                        content: format!("[moon] {lunar_str}"),
                        size: 11.5,
                        weight: 500,
                        color: SemanticColor::Accent,
                        tabular_nums: false,
                        ellipsis: true,
                    });
                }

                UiNode::VStack {
                    gap: 6.0,
                    padding: 16.0,
                    children: vec![
                        UiNode::HStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: header_children,
                        },
                        UiNode::Spacer,
                        UiNode::Grid {
                            columns: 3,
                            gap: 8.0,
                            padding: 0.0,
                            children: city_cards,
                        },
                        UiNode::Spacer,
                    ],
                }
            }
        }
    }
}

deskkit_sdk::export_widget!(ClockWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::ThemeMode;

    use super::*;

    #[test]
    fn formats_utc8_time_and_toggles_24h_and_seconds() {
        let mut clock = ClockWidget::default();
        // 2026-12-09 00:00:00 UTC+8 = 2026-12-08 16:00:00 UTC = 1_796_745_600_000 ms
        let ts_ms = 1_796_745_600_000_u64;
        assert!(clock.on_wakeup(ts_ms));
        assert!(!clock.on_wakeup(ts_ms + 15_000)); // 預設關閉秒數，同分鐘不重繪

        assert!(clock.on_action("toggle_seconds"));
        assert!(clock.on_wakeup(ts_ms + 16_000)); // 開啟秒數後每秒重繪

        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let ui = clock.on_render(&ctx);
        assert!(matches!(ui, UiNode::VStack { .. }));
        assert!(clock.on_action("toggle_24h"));
        assert!(clock.on_action("toggle_lunar"));
    }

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
