//! 官方內建小工具：macOS 風格極簡行事曆（今日紅圓標記、完整七欄月曆格與農曆日期）。
//!
//! 零系統遙測權限需求；僅於跨日或整分喚醒時更新狀態，待機 0% CPU。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{FrameContext, SemanticColor, UiNode, Widget, WidgetSize};

const LUNAR_YEAR_START: i64 = 2000;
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

const MONTH_NAMES_ZH: [&str; 12] = [
    "一月",
    "二月",
    "三月",
    "四月",
    "五月",
    "六月",
    "七月",
    "八月",
    "九月",
    "十月",
    "十一月",
    "十二月",
];

const WEEKDAY_NAMES_ZH: [&str; 7] = ["週日", "週一", "週二", "週三", "週四", "週五", "週六"];

const LUNAR_MONTH_NAMES: [&str; 12] = [
    "正月", "二月", "三月", "四月", "五月", "六月", "七月", "八月", "九月", "十月", "冬月", "臘月",
];

/// macOS 風格行事曆小工具實例狀態。
#[derive(Debug)]
pub struct CalendarWidget {
    last_epoch_day: i64,
    last_timestamp_ms: u64,
    local_offset_minutes: i32,
    start_monday: bool,
    show_lunar: bool,
}

impl Default for CalendarWidget {
    fn default() -> Self {
        Self {
            last_epoch_day: -1,
            last_timestamp_ms: 0,
            local_offset_minutes: 8 * 60,
            start_monday: false,
            show_lunar: true,
        }
    }
}

impl CalendarWidget {
    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "start_monday" => self.start_monday = val == "true" || val == "1",
                    "show_lunar" => self.show_lunar = val == "true" || val == "1",
                    _ => {}
                }
            }
        }
    }

    fn epoch_day_from_ms(&self, timestamp_ms: u64) -> i64 {
        let total_secs = i64::try_from(timestamp_ms / 1_000).unwrap_or(0);
        let shifted = total_secs + i64::from(self.local_offset_minutes) * 60;
        shifted.div_euclid(86_400)
    }

    /// 建構 7 欄月曆網格節點（表頭 7 格 + 當月日期格，今日以 Apple 紅圓徽章 `[today]` 標記）。
    fn build_month_grid(&self, year: i64, month: u32, today: u32, font_size: f32) -> UiNode {
        let headers: [&str; 7] = if self.start_monday {
            ["一", "二", "三", "四", "五", "六", "日"]
        } else {
            ["日", "一", "二", "三", "四", "五", "六"]
        };

        let first_epoch_day = days_from_civil(year, month, 1);
        // 1970-01-01 為週四 (index 4)；0=週日 .. 6=週六
        let first_wd_sun = usize::try_from((first_epoch_day + 4).rem_euclid(7)).unwrap_or(0);
        let leading_blanks = if self.start_monday {
            (first_wd_sun + 6) % 7
        } else {
            first_wd_sun
        };
        let total_days = days_in_month(year, month);

        let mut cells = Vec::with_capacity(49);
        for (col_idx, h) in headers.into_iter().enumerate() {
            let is_weekend = if self.start_monday {
                col_idx >= 5
            } else {
                col_idx == 0 || col_idx == 6
            };
            cells.push(UiNode::Text {
                content: format!("[center] {h}"),
                size: (font_size - 0.5).max(8.5),
                weight: 600,
                color: if is_weekend {
                    SemanticColor::Danger
                } else {
                    SemanticColor::Secondary
                },
                tabular_nums: false,
                ellipsis: false,
            });
        }

        for _ in 0..leading_blanks {
            cells.push(UiNode::Text {
                content: "[center] ".to_string(),
                size: font_size,
                weight: 400,
                color: SemanticColor::Secondary,
                tabular_nums: true,
                ellipsis: false,
            });
        }

        for day in 1..=total_days {
            let col_idx = (leading_blanks + usize::try_from(day - 1).unwrap_or(0)) % 7;
            let is_weekend = if self.start_monday {
                col_idx >= 5
            } else {
                col_idx == 0 || col_idx == 6
            };
            if day == today {
                cells.push(UiNode::Text {
                    content: format!("[today] {day}"),
                    size: font_size,
                    weight: 600,
                    color: SemanticColor::Danger,
                    tabular_nums: true,
                    ellipsis: false,
                });
            } else {
                cells.push(UiNode::Text {
                    content: format!("[center] {day}"),
                    size: font_size,
                    weight: 500,
                    color: if is_weekend {
                        SemanticColor::Secondary
                    } else {
                        SemanticColor::Primary
                    },
                    tabular_nums: true,
                    ellipsis: false,
                });
            }
        }

        UiNode::Grid {
            columns: 7,
            gap: if font_size >= 11.0 { 3.5 } else { 1.0 },
            padding: 0.0,
            children: cells,
        }
    }
}

/// 計算公曆某年某月總天數（精準處理閏年）。
#[must_use]
pub const fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

/// Howard Hinnant 演算法：由 UNIX epoch 天數計算公曆 `(year, month, day)`。
#[must_use]
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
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

/// Howard Hinnant 演算法：由公曆 `(year, month, day)` 計算 UNIX epoch 天數。
#[must_use]
pub const fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let d = day as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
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

fn format_lunar_short_from_epoch(epoch_day: i64) -> String {
    const DAY_NAMES: [&str; 30] = [
        "初一", "初二", "初三", "初四", "初五", "初六", "初七", "初八", "初九", "初十", "十一",
        "十二", "十三", "十四", "十五", "十六", "十七", "十八", "十九", "二十", "廿一", "廿二",
        "廿三", "廿四", "廿五", "廿六", "廿七", "廿八", "廿九", "三十",
    ];
    let mut offset = epoch_day - LUNAR_BASE_EPOCH_DAY;
    if offset < 0 {
        return String::new();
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
        return String::new();
    }
    let _year = LUNAR_YEAR_START + i64::try_from(year_idx).unwrap_or(0);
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
    let day = u8::try_from(offset + 1).unwrap_or(1);
    let month_name = LUNAR_MONTH_NAMES[usize::from(month.saturating_sub(1)).min(11)];
    let leap_prefix = if is_leap { "閏" } else { "" };
    let day_name = DAY_NAMES[usize::from(day.saturating_sub(1)).min(29)];
    format!("{leap_prefix}{month_name}{day_name}")
}

impl Widget for CalendarWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.calendar"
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
        self.last_timestamp_ms = timestamp_ms;
        let day = self.epoch_day_from_ms(timestamp_ms);
        if day == self.last_epoch_day {
            false
        } else {
            self.last_epoch_day = day;
            true
        }
    }

    #[allow(clippy::too_many_lines)]
    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let ts = if ctx.timestamp_ms > 0 {
            ctx.timestamp_ms
        } else {
            self.last_timestamp_ms
        };
        let epoch_day = self.epoch_day_from_ms(ts);
        let (year, month, day) = civil_from_days(epoch_day);
        let weekday_idx = usize::try_from((epoch_day + 4).rem_euclid(7)).unwrap_or(0);
        let weekday_str = WEEKDAY_NAMES_ZH[weekday_idx];
        let month_str = MONTH_NAMES_ZH[usize::try_from(month.saturating_sub(1))
            .unwrap_or(0)
            .min(11)];
        let lunar_str = if self.show_lunar {
            format_lunar_short_from_epoch(epoch_day)
        } else {
            String::new()
        };

        match ctx.size {
            WidgetSize::Small2x2 => {
                let mut rows = vec![
                    UiNode::Text {
                        content: format!("[calendar] {month_str} {weekday_str}"),
                        size: 12.0,
                        weight: 600,
                        color: SemanticColor::Danger,
                        tabular_nums: false,
                        ellipsis: true,
                    },
                    UiNode::Spacer,
                    UiNode::Text {
                        content: format!("{day}"),
                        size: 48.0,
                        weight: 600,
                        color: SemanticColor::Primary,
                        tabular_nums: true,
                        ellipsis: false,
                    },
                ];
                if !lunar_str.is_empty() {
                    rows.push(UiNode::Text {
                        content: format!("[moon] {lunar_str}"),
                        size: 11.0,
                        weight: 500,
                        color: SemanticColor::Secondary,
                        tabular_nums: false,
                        ellipsis: true,
                    });
                }
                UiNode::VStack {
                    gap: 2.0,
                    padding: 16.0,
                    children: rows,
                }
            }
            WidgetSize::Medium4x2 => {
                let mut left_rows = vec![
                    UiNode::Text {
                        content: format!("[calendar] {month_str}"),
                        size: 12.0,
                        weight: 600,
                        color: SemanticColor::Danger,
                        tabular_nums: false,
                        ellipsis: true,
                    },
                    UiNode::Text {
                        content: weekday_str.to_string(),
                        size: 11.0,
                        weight: 500,
                        color: SemanticColor::Secondary,
                        tabular_nums: false,
                        ellipsis: true,
                    },
                    UiNode::Text {
                        content: format!("{day}"),
                        size: 38.0,
                        weight: 600,
                        color: SemanticColor::Primary,
                        tabular_nums: true,
                        ellipsis: false,
                    },
                    UiNode::Spacer,
                ];
                if !lunar_str.is_empty() {
                    left_rows.push(UiNode::Text {
                        content: format!("[moon] {lunar_str}"),
                        size: 10.5,
                        weight: 500,
                        color: SemanticColor::Secondary,
                        tabular_nums: false,
                        ellipsis: true,
                    });
                }

                UiNode::HStack {
                    gap: 10.0,
                    padding: 14.0,
                    children: vec![
                        UiNode::VStack {
                            gap: 2.0,
                            padding: 2.0,
                            children: left_rows,
                        },
                        self.build_month_grid(year, month, day, 9.5),
                    ],
                }
            }
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                let mut header = vec![UiNode::Text {
                    content: format!("[calendar] {year}  {month_str}"),
                    size: 14.5,
                    weight: 600,
                    color: SemanticColor::Danger,
                    tabular_nums: true,
                    ellipsis: true,
                }];
                if !lunar_str.is_empty() {
                    header.push(UiNode::Spacer);
                    header.push(UiNode::Text {
                        content: format!("[moon] {lunar_str}"),
                        size: 12.0,
                        weight: 500,
                        color: SemanticColor::Secondary,
                        tabular_nums: false,
                        ellipsis: true,
                    });
                }
                UiNode::VStack {
                    gap: 10.0,
                    padding: 16.0,
                    children: vec![
                        UiNode::HStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: header,
                        },
                        self.build_month_grid(year, month, day, 12.0),
                    ],
                }
            }
        }
    }
}

deskkit_sdk::export_widget!(CalendarWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{FlatNodeKind, ThemeMode};

    use super::*;

    #[test]
    fn renders_macos_month_grid_with_today_highlight() {
        let mut cal = CalendarWidget::default();
        assert!(
            cal.on_init("start_monday = false\nshow_lunar = true")
                .is_ok()
        );

        // 2026-12-09 09:00 UTC+8 = 2026-12-09 01:00 UTC = 1_796_778_000_000 ms
        let ts = 1_796_778_000_000_u64;
        assert!(cal.on_wakeup(ts));
        assert!(!cal.on_wakeup(ts + 60_000)); // 同日不重繪

        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let flat = cal.on_render(&ctx).to_flat_nodes();
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, color, .. }
                if content == "[today] 9" && *color == SemanticColor::Danger
        )));

        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_from_civil(2026, 12, 9), 20_796);
    }
}
