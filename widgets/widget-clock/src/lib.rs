//! 官方內建小工具：時鐘 / 世界時鐘（對照 `MiniDock` 時間與日期功能：24H/12H、秒數切換、農曆與天干地支紀年）。
//!
//! 預設關閉秒數顯示時採 `on_wakeup` 整分喚醒（零不必要重繪），開啟秒數時自動切換每秒更新。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{FrameContext, SemanticColor, UiNode, Widget, WidgetSize};

/// 日光節約時間規則（宿主只給本地時區偏移，城市 DST 需由時間戳自行推算）。
#[derive(Debug, Clone, Copy)]
enum DstRule {
    /// 美國：3 月第二個週日 02:00 本地 → 11 月第一個週日 02:00 本地。
    Us,
    /// 英國：3 月最後一個週日 01:00 UTC → 10 月最後一個週日 02:00 UTC。
    Uk,
}

/// 城市時區設定（相對 UTC 的分鐘偏移；有日光節約的城市以 `dst` 標記規則）。
#[derive(Debug, Clone, Copy)]
struct CityZone {
    label: &'static str,
    offset_minutes: i32,
    dst: Option<DstRule>,
}

const DEFAULT_CITIES: [CityZone; 3] = [
    CityZone {
        label: "台北",
        offset_minutes: 8 * 60,
        dst: None,
    },
    CityZone {
        label: "東京",
        offset_minutes: 9 * 60,
        dst: None,
    },
    CityZone {
        label: "舊金山",
        offset_minutes: -8 * 60,
        dst: Some(DstRule::Us),
    },
];

const WORLD_CITIES_SIX: [CityZone; 6] = [
    CityZone {
        label: "台北",
        offset_minutes: 8 * 60,
        dst: None,
    },
    CityZone {
        label: "東京",
        offset_minutes: 9 * 60,
        dst: None,
    },
    CityZone {
        label: "新加坡",
        offset_minutes: 8 * 60,
        dst: None,
    },
    CityZone {
        label: "倫敦",
        offset_minutes: 0,
        dst: Some(DstRule::Uk),
    },
    CityZone {
        label: "紐約",
        offset_minutes: -5 * 60,
        dst: Some(DstRule::Us),
    },
    CityZone {
        label: "舊金山",
        offset_minutes: -8 * 60,
        dst: Some(DstRule::Us),
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClockStyle {
    Classic,
    WorldClock,
    MinimalGiant,
    EditorialLunar,
    /// 圓形時鐘：完整表盤（分隔環、刻度與時／分／秒指針）由宿主畫師繪製
    AnalogFull,
    /// 指針：極簡表面，僅外環、指針與中心軸，無刻度與數字
    AnalogHands,
    /// 純數字：只有大字體 HH:MM(:SS) 數字，無日期、無農曆、無其他裝飾
    Digits,
}

impl ClockStyle {
    /// 此風格是否一律顯示秒數。類比時鐘風格的秒針恆常顯示（宿主以 live second 加
    /// second/60 讓分針平滑移動），喚醒週期必須照「秒數開啟」處理，不受 `show_seconds`
    /// 設定影響；純數字風格則跟隨 `show_seconds` 設定。
    const fn shows_seconds(self) -> bool {
        matches!(self, ClockStyle::AnalogFull | ClockStyle::AnalogHands)
    }
}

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
    config_memory: deskkit_sdk::ConfigMemory,
    last_timestamp_ms: u64,
    local_offset_minutes: i32,
    use_24h: bool,
    show_seconds: bool,
    show_lunar: bool,
    style: ClockStyle,
}

/// 可被卡片動作改變的設定鍵：只在設定值與上次收到的不同時才套用（見 `deskkit_sdk::ConfigMemory`），
/// 宿主推送內容沒變的完整設定時，不把卡片上切換過的狀態改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &["display_style", "use_24h", "show_seconds", "show_lunar"];

impl Default for ClockWidget {
    fn default() -> Self {
        Self {
            config_memory: deskkit_sdk::ConfigMemory::default(),
            last_timestamp_ms: 0,
            local_offset_minutes: 8 * 60,
            use_24h: true,
            show_seconds: false,
            show_lunar: true,
            style: ClockStyle::Classic,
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

    fn format_date_and_lunar_full(
        timestamp_ms: u64,
        offset_minutes: i32,
    ) -> (String, String, String) {
        let total_secs = i64::try_from(timestamp_ms / 1_000).unwrap_or(0);
        let shifted = total_secs + i64::from(offset_minutes) * 60;
        let days_since_epoch = shifted.div_euclid(86_400);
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
        let (year, month, day) = civil_from_days(days_since_epoch);
        let gregorian = format!("{month:02}/{day:02} {weekday_str}");
        let full_gregorian = format!("{year} 年 {month:02} 月 {day:02} 日 · {weekday_str}");
        let lunar_full =
            lunar_from_epoch_day(days_since_epoch).map_or_else(String::new, format_lunar_date);
        (gregorian, full_gregorian, lunar_full)
    }

    fn apply_config(&mut self, config: &str) {
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "use_24h" => self.use_24h = val == "true" || val == "1",
                    "show_seconds" => self.show_seconds = val == "true" || val == "1",
                    "show_lunar" => self.show_lunar = val == "true" || val == "1",
                    // 宿主提供的本機時區（已含日光節約）；超出合法範圍時維持原值
                    "host_tz_offset_min" => {
                        if let Some(offset) = val
                            .parse::<i32>()
                            .ok()
                            .filter(|m| (-12 * 60..=14 * 60).contains(m))
                        {
                            self.local_offset_minutes = offset;
                        }
                    }
                    "display_style" => {
                        self.style = match val {
                            "world_clock" => ClockStyle::WorldClock,
                            "minimal_giant" => ClockStyle::MinimalGiant,
                            "editorial_lunar" => ClockStyle::EditorialLunar,
                            "analog_full" => ClockStyle::AnalogFull,
                            "analog_hands" => ClockStyle::AnalogHands,
                            "digits" => ClockStyle::Digits,
                            _ => ClockStyle::Classic,
                        };
                    }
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

/// 時間戳在指定時區（相對 UTC 的分鐘偏移）的 UNIX Epoch 日序。
fn epoch_day(timestamp_ms: u64, offset_minutes: i32) -> i64 {
    let total_secs = i64::try_from(timestamp_ms / 1_000).unwrap_or(0);
    (total_secs + i64::from(offset_minutes) * 60).div_euclid(86_400)
}

/// 指定時區偏移下的本地時間時、分、秒分量（時 0..=23、分／秒 0..=59），
/// 供類比時鐘風格使用；防衛性 clamp，確保不超出 `u8` 合法範圍。
fn local_time_parts(timestamp_ms: u64, offset_minutes: i32) -> (u8, u8, u8) {
    let total_secs = i64::try_from(timestamp_ms / 1_000).unwrap_or(0);
    let shifted = total_secs + i64::from(offset_minutes) * 60;
    let secs_in_day = shifted.rem_euclid(86_400);
    (
        u8::try_from((secs_in_day / 3_600).min(23)).unwrap_or(0),
        u8::try_from(((secs_in_day % 3_600) / 60).min(59)).unwrap_or(0),
        u8::try_from((secs_in_day % 60).min(59)).unwrap_or(0),
    )
}

/// 遠端城市相對本地是「昨天」或「明天」；同一天時為 `None`（不標示）。
fn relative_day_word(
    timestamp_ms: u64,
    local_offset: i32,
    remote_offset: i32,
) -> Option<&'static str> {
    match epoch_day(timestamp_ms, remote_offset) - epoch_day(timestamp_ms, local_offset) {
        d if d < 0 => Some("昨天"),
        d if d > 0 => Some("明天"),
        _ => None,
    }
}

/// Howard Hinnant 演算法（正向）：由公曆 `(year, month, day)` 計算 UNIX epoch 天數
/// （`civil_from_days` 的反函數；零依賴、WASM 友善）。
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 146_096 } / 146_097;
    let yoe = u64::try_from(y - era * 400).unwrap_or(0);
    let doy = (153 * u64::from(if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + i64::try_from(doe).unwrap_or(0) - 719_468
}

/// 不早於指定 epoch 日的第一個週日（本檔星期慣例：`(day + 4).rem_euclid(7)`，0 為週日）。
fn first_sunday_on_or_after(day: i64) -> i64 {
    day + (0 - (day + 4).rem_euclid(7)).rem_euclid(7)
}

/// 該年日光節約期間的起訖（UTC 秒）。美國：3 月第二個週日 07:00 UTC（02:00 EST）
/// → 11 月第一個週日 06:00 UTC（02:00 EDT）；英國：3 月最後一個週日 01:00 UTC
/// → 10 月最後一個週日 02:00 UTC。規則僅落在 3–11 月，無跨年問題。
fn dst_window(rule: DstRule, year: i64) -> (i64, i64) {
    match rule {
        DstRule::Us => (
            first_sunday_on_or_after(days_from_civil(year, 3, 8)) * 86_400 + 7 * 3_600,
            first_sunday_on_or_after(days_from_civil(year, 11, 1)) * 86_400 + 6 * 3_600,
        ),
        DstRule::Uk => (
            first_sunday_on_or_after(days_from_civil(year, 3, 25)) * 86_400 + 3_600,
            first_sunday_on_or_after(days_from_civil(year, 10, 25)) * 86_400 + 2 * 3_600,
        ),
    }
}

/// 城市在指定時刻的 UTC 偏移（分鐘）：具 DST 規則的城市於日光節約期間加 60 分鐘。
/// 宿主只提供的本地時區（`host_tz_offset_min`）已含 DST，城市側必須用同一時刻推算，
/// 否則每年約 8 個月會有 3 個城市顯示錯誤一小時。
fn city_offset_at(city: &CityZone, timestamp_ms: u64) -> i32 {
    let Some(rule) = city.dst else {
        return city.offset_minutes;
    };
    let secs = i64::try_from(timestamp_ms / 1_000).unwrap_or(0);
    let (year, _, _) = civil_from_days(secs.div_euclid(86_400));
    let (start, end) = dst_window(rule, year);
    city.offset_minutes + i32::from(secs >= start && secs < end) * 60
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

/// 6x4 世界時鐘列與列之間的間距 (DIP)：列本身約 37 DIP 高，加上間距後列距約 60 DIP。
const XLARGE_ROW_GAP: f32 = 23.0;
/// 6x4 本地時區不在城市表內、需列出五座城市時的較緊列距 (DIP)，整組仍放得進卡高。
const XLARGE_DENSE_ROW_GAP: f32 = 14.0;

/// 6x4 左欄主時間組底部光學補償空白的字級相對於主時間字級的比例（空白行高約 1.35 倍字級，
/// 96 DIP 主時間時約補 24 DIP，抵銷數字上方行距造成的視覺重心偏低）。
const XLARGE_OPTICAL_PAD_RATIO: f32 = 0.19;
/// 純數字風格數字組底部光學補償空白的字級相對於主時間字級的比例（與
/// [`XLARGE_OPTICAL_PAD_RATIO`] 同一原理：抵銷數字上方行距造成的視覺重心偏低；
/// 比例較小是因為純數字組上下各有一個彈性間隔對稱夾持，只需補償行距偏移的一半）。
const DIGITS_OPTICAL_PAD_RATIO: f32 = 0.10;
/// 純數字風格加入光學補償空白行的主時間字級下限 (DIP)：文字節點的行高下限為 14 DIP，
/// 空白行恆定把數字組抬高約 7 DIP；字級較小時數字重心偏移不足 3.5 DIP，補償反而過頭，
/// 故低於此字級不補償（實測資料見 WARP 墨水重心的量測測試）。
const DIGITS_PAD_MIN_HERO_SIZE: f32 = 55.0;
/// 6x4 右欄小標「世界時鐘」與第一列城市之間的距離 (DIP)。
const XLARGE_CAPTION_GAP: f32 = 10.0;

/// 6x4 右欄內容：小標「世界時鐘」與以固定列距緊湊排列的城市列成為一組，
/// 頂端墊一行與左欄標題等高的空白，整組上下各一個彈性間隔：與左欄「主時間 + 日期」組
/// 同樣在標題列以下的內容區垂直置中，兩欄的視覺重心對齊、底部不再留一大段空白。
///
/// 小標與城市列包在只佔內容高度的橫列裡，不參與剩餘高度分配；五座城市時改用較緊的列距。
fn xlarge_world_column(rows: Vec<UiNode>) -> Vec<UiNode> {
    let row_gap = if rows.len() > 4 {
        XLARGE_DENSE_ROW_GAP
    } else {
        XLARGE_ROW_GAP
    };
    vec![
        UiNode::Text {
            content: " ".to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: false,
        },
        UiNode::Spacer,
        UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::VStack {
                gap: XLARGE_CAPTION_GAP,
                padding: 0.0,
                children: vec![
                    UiNode::caption("世界時鐘".to_string(), 13.0, false),
                    UiNode::VStack {
                        gap: row_gap,
                        padding: 0.0,
                        children: rows,
                    },
                ],
            }],
        },
        UiNode::Spacer,
    ]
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
        // 類比時鐘風格一律顯示秒針：宿主的分針角度使用 live second（加 second/60）
        // 平滑移動，若沒有每秒喚醒，分針會每分鐘跳動一次而非平滑移動；因此即使
        // `show_seconds` 設定關閉，類比風格仍強制每秒喚醒。純數字風格則跟隨設定。
        let seconds_on = self.show_seconds || self.style.shows_seconds();
        let unit = if seconds_on { 1_000 } else { 60_000 };
        let prev_tick = self.last_timestamp_ms / unit;
        let next_tick = timestamp_ms / unit;
        self.last_timestamp_ms = timestamp_ms;
        if !seconds_on {
            // 畫面最快每分鐘才變一次：預約下一個整分，在那之前宿主不必再喚醒；
            // 開啟秒數時不預約，宿主預設的每秒喚醒維持每秒更新
            let _ = deskkit_sdk::host_request_wakeup((timestamp_ms / 60_000 + 1) * 60_000);
        }
        prev_tick != next_tick || prev_tick == 0
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "toggle_24h" => {
                self.use_24h = !self.use_24h;
                true
            }
            "cycle_style" => {
                let prev = self.style;
                self.style = match self.style {
                    ClockStyle::Classic => ClockStyle::WorldClock,
                    ClockStyle::WorldClock => ClockStyle::MinimalGiant,
                    ClockStyle::MinimalGiant => ClockStyle::EditorialLunar,
                    ClockStyle::EditorialLunar => ClockStyle::AnalogFull,
                    ClockStyle::AnalogFull => ClockStyle::AnalogHands,
                    ClockStyle::AnalogHands => ClockStyle::Digits,
                    ClockStyle::Digits => ClockStyle::Classic,
                };
                // 從不顯示秒數的風格切入類比風格時，先前可能已預約下一個整分喚醒：
                // 重新預約下一整秒，否則秒針最多靜止 60 秒、分針改為每分鐘跳動
                if self.style.shows_seconds() && !prev.shows_seconds() && !self.show_seconds {
                    let _ = deskkit_sdk::host_request_wakeup(
                        (self.last_timestamp_ms / 1_000 + 1) * 1_000,
                    );
                }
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
        // 類比時鐘風格：表盤、環、刻度與指針全部由宿主畫師繪製，小工具只供給本地
        // 時間分量；秒針恆常顯示，分針由宿主以 second/60 平滑移動，不另建圓環節點
        if matches!(self.style, ClockStyle::AnalogFull | ClockStyle::AnalogHands) {
            let (hour, minute, second) = local_time_parts(ts, self.local_offset_minutes);
            return UiNode::VStack {
                gap: 0.0,
                padding: 16.0,
                children: vec![UiNode::AnalogClock {
                    hour,
                    minute,
                    second,
                    show_seconds: true,
                    minimal_face: self.style == ClockStyle::AnalogHands,
                }],
            };
        }
        let (time_str, suffix) = self.format_time(ts, self.local_offset_minutes, self.show_seconds);
        let (date_str, lunar_str) = self.format_date_and_lunar(ts, self.local_offset_minutes);
        let (_, full_date_str, lunar_full_str) =
            Self::format_date_and_lunar_full(ts, self.local_offset_minutes);
        let (hero_time, hero_suffix) = (time_str, suffix);
        let local_city = WORLD_CITIES_SIX
            .iter()
            .find(|c| city_offset_at(c, ts) == self.local_offset_minutes)
            .map_or("本地", |c| c.label);
        // 其他時區城市（排除與本地同時區者，避免重複顯示同一時間；
        // 比較基準同用 DST 推算，本地處於日光節約時才能正確排除）
        let remote_cities: Vec<CityZone> = WORLD_CITIES_SIX
            .iter()
            .copied()
            .filter(|c| city_offset_at(c, ts) != self.local_offset_minutes)
            .collect();

        // 標題：13 / 600 次要色（Quiet Glass Card Title；彩色標題只留給行事曆）
        let title = UiNode::Text {
            content: local_city.to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Secondary,
            tabular_nums: false,
            ellipsis: true,
        };
        // 焦點時間：Apple 時鐘採細字重；12 小時制的 AM/PM 以小字接在時間後
        let hero_weighted = |size: f32, weight: u16| -> UiNode {
            let time_node = UiNode::Text {
                content: hero_time.clone(),
                size,
                weight,
                color: SemanticColor::Primary,
                tabular_nums: true,
                ellipsis: false,
            };
            if hero_suffix.is_empty() {
                time_node
            } else {
                UiNode::HStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: vec![
                        time_node,
                        UiNode::Text {
                            content: hero_suffix.clone(),
                            size: (size * 0.34).max(11.0),
                            weight: 500,
                            color: SemanticColor::Secondary,
                            tabular_nums: false,
                            ellipsis: false,
                        },
                        UiNode::Spacer,
                    ],
                }
            }
        };
        let hero = |size: f32| hero_weighted(size, if size >= 64.0 { 300 } else { 400 });
        let short_footnote = if lunar_str.is_empty() {
            date_str.clone()
        } else {
            format!("{date_str} · {lunar_str}")
        };
        let long_footnote = if self.show_lunar && !lunar_full_str.is_empty() {
            format!("{full_date_str} · {lunar_full_str}")
        } else {
            full_date_str.clone()
        };

        let city_time = |city: &CityZone| -> String {
            let (hm, sfx) = self.format_time(ts, city_offset_at(city, ts), false);
            if sfx.is_empty() {
                hm
            } else {
                format!("{hm} {sfx}")
            }
        };
        // 2×2 的條列寬度放不下「昨天 · 」前綴，其餘尺寸在遠端與本地不同日時標示
        let show_day = !matches!(ctx.size, WidgetSize::Small2x2);
        let city_diff = |city: &CityZone| -> String {
            let diff_minutes = city_offset_at(city, ts) - self.local_offset_minutes;
            // 以分鐘為單位計算：半小時時區（印度、委內瑞拉等）顯示「.5 小時」不無條件向下取整；
            // 先檢查 0 分，避免 30 分鐘的時差被誤報為「時間相同」
            let hours = if diff_minutes == 0 {
                if city.label == local_city {
                    "本地時間".to_string()
                } else {
                    "時間相同".to_string()
                }
            } else {
                let sign = if diff_minutes > 0 { '+' } else { '−' };
                let abs_minutes = diff_minutes.abs();
                let h = abs_minutes / 60;
                if abs_minutes % 60 == 30 {
                    format!("{sign}{h}.5 小時")
                } else {
                    format!("{sign}{h} 小時")
                }
            };
            match relative_day_word(ts, self.local_offset_minutes, city_offset_at(city, ts)) {
                Some(day) if show_day => format!("{day} · {hours}"),
                _ => hours,
            }
        };
        let city_name = |city: &CityZone, size: f32| UiNode::Text {
            content: city.label.to_string(),
            size,
            weight: 500,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        };
        // 世界時鐘條列：左側「城市 / 時差」、右側時間
        let city_row = |city: &CityZone, time_size: f32| UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![
                        city_name(city, 13.0),
                        UiNode::caption(city_diff(city), 11.0, true),
                    ],
                },
                UiNode::Text {
                    content: city_time(city),
                    size: time_size,
                    weight: 400,
                    color: SemanticColor::Primary,
                    tabular_nums: true,
                    ellipsis: false,
                },
            ],
        };
        // 世界時鐘直式卡：城市 / 時間 / 時差（用於橫向一列並排）
        let city_card = |city: &CityZone, time_size: f32| UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![
                city_name(city, 13.0),
                UiNode::Text {
                    content: city_time(city),
                    size: time_size,
                    weight: 400,
                    color: SemanticColor::Primary,
                    tabular_nums: true,
                    ellipsis: false,
                },
                UiNode::caption(city_diff(city), 11.0, true),
            ],
        };
        // 讓直欄只佔內容高度（不參與剩餘空間分配）的包裝列
        let hug = |children: Vec<UiNode>| UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children,
            }],
        };

        // 極簡巨字風格：只留城市、超大時間與貼底的一行日期
        if self.style == ClockStyle::MinimalGiant {
            let twelve = !hero_suffix.is_empty();
            let (roomy, tight) = match ctx.size {
                WidgetSize::Small2x2 => (44.0, 26.0),
                WidgetSize::Medium4x2 => (64.0, 42.0),
                WidgetSize::Large4x4 => (104.0, 60.0),
                WidgetSize::XLarge6x4 => (96.0, 80.0),
            };
            let hero_size = if self.show_seconds || twelve {
                tight
            } else {
                roomy
            };
            return UiNode::VStack {
                gap: 0.0,
                padding: 16.0,
                children: vec![
                    title,
                    hero(hero_size),
                    UiNode::Spacer,
                    UiNode::caption(
                        if matches!(ctx.size, WidgetSize::Small2x2) {
                            short_footnote
                        } else {
                            long_footnote
                        },
                        11.0,
                        true,
                    ),
                ],
            };
        }

        // 農曆典藏風格：以農曆干支為標題，其下為時間與公曆日期
        if self.style == ClockStyle::EditorialLunar {
            let small = matches!(ctx.size, WidgetSize::Small2x2);
            let twelve = !hero_suffix.is_empty();
            let hero_size = match ctx.size {
                WidgetSize::Small2x2 => {
                    if self.show_seconds || twelve {
                        24.0
                    } else {
                        36.0
                    }
                }
                WidgetSize::Medium4x2 => 44.0,
                WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => 56.0,
            };
            let lunar_title = if lunar_full_str.is_empty() {
                local_city.to_string()
            } else if small && !lunar_str.is_empty() {
                format!("[moon] {lunar_str}")
            } else {
                format!("[moon] {lunar_full_str}")
            };
            let mut items = vec![
                UiNode::Text {
                    content: lunar_title,
                    size: if small { 12.0 } else { 13.0 },
                    weight: 600,
                    color: SemanticColor::Secondary,
                    tabular_nums: false,
                    ellipsis: true,
                },
                hero(hero_size),
                UiNode::Spacer,
            ];
            if matches!(ctx.size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4) {
                let shown = if matches!(ctx.size, WidgetSize::Large4x4) {
                    3
                } else {
                    remote_cities.len()
                };
                items.push(UiNode::HStack {
                    gap: 12.0,
                    padding: 0.0,
                    children: remote_cities
                        .iter()
                        .take(shown)
                        .map(|c| city_card(c, if self.use_24h { 22.0 } else { 18.0 }))
                        .collect(),
                });
                items.push(UiNode::Spacer);
            }
            items.push(UiNode::caption(
                if small { date_str } else { full_date_str },
                11.0,
                true,
            ));
            return UiNode::VStack {
                gap: 0.0,
                padding: 16.0,
                children: items,
            };
        }

        // 純數字風格：只剩大字體 HH:MM(:SS) 數字（12 小時制時 AM/PM 以小字接在數字後，
        // 沿用既有慣例），無城市標題、無日期、無農曆；字級與字重沿用極簡大字風格慣例。
        // 水平：數字組置於兩側彈性間距的橫列中——兩個間距各自吸收一半剩餘空間、列間距與
        // 內部間距互相抵銷，24 小時制單一數字與 12 小時制「數字 + AM/PM」都恰好整體落在
        // 卡片中線（故不外包 `hero` 的尾端間距橫列：尾端間距會把整組推離中線）。
        // 垂直：字級夠大時（≥ [`DIGITS_PAD_MIN_HERO_SIZE`]）在組底墊一行等比例空白，抵銷數字
        // 上方行距造成的視覺重心偏低（同 6x4 經典風格 [`XLARGE_OPTICAL_PAD_RATIO`] 的原理）。
        // 文字節點的行高下限為 14 DIP，空白行恆定把數字組抬高約 7 DIP：字級較小、重心偏移
        // 不足 3.5 DIP 時補償反而會把數字推到中線之上，故 Small2x2 與 4x2 緊湊字級不補償。
        if self.style == ClockStyle::Digits {
            let twelve = !hero_suffix.is_empty();
            let (roomy, tight) = match ctx.size {
                WidgetSize::Small2x2 => (44.0, 26.0),
                WidgetSize::Medium4x2 => (64.0, 42.0),
                WidgetSize::Large4x4 => (104.0, 60.0),
                WidgetSize::XLarge6x4 => (96.0, 80.0),
            };
            let hero_size = if self.show_seconds || twelve {
                tight
            } else {
                roomy
            };
            let mut center_row = vec![
                UiNode::Spacer,
                UiNode::Text {
                    content: hero_time.clone(),
                    size: hero_size,
                    weight: if hero_size >= 64.0 { 300 } else { 400 },
                    color: SemanticColor::Primary,
                    tabular_nums: true,
                    ellipsis: false,
                },
            ];
            if twelve {
                center_row.push(UiNode::Text {
                    content: hero_suffix.clone(),
                    size: (hero_size * 0.34).max(11.0),
                    weight: 500,
                    color: SemanticColor::Secondary,
                    tabular_nums: false,
                    ellipsis: false,
                });
            }
            center_row.push(UiNode::Spacer);
            let mut children = vec![
                UiNode::Spacer,
                UiNode::HStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: center_row,
                },
            ];
            if hero_size >= DIGITS_PAD_MIN_HERO_SIZE {
                children.push(UiNode::Text {
                    content: " ".to_string(),
                    size: (hero_size * DIGITS_OPTICAL_PAD_RATIO).round(),
                    weight: 400,
                    color: SemanticColor::Secondary,
                    tabular_nums: false,
                    ellipsis: false,
                });
            }
            children.push(UiNode::Spacer);
            return UiNode::VStack {
                gap: 0.0,
                padding: 16.0,
                children,
            };
        }

        let world = self.style == ClockStyle::WorldClock;
        match ctx.size {
            WidgetSize::Small2x2 => {
                if world {
                    // 三座城市條列，無標題
                    return UiNode::VStack {
                        gap: 10.0,
                        padding: 16.0,
                        children: DEFAULT_CITIES.iter().map(|c| city_row(c, 17.0)).collect(),
                    };
                }
                // 48 DIP：「23:59」約 107 DIP 寬，放得進 128 DIP 內容寬。時間前後各一個彈性間隔，
                // 置中於標題與貼底日期之間，上下留白平衡，不把空白全堆在時間與日期之間
                let hero_size = if self.show_seconds || !hero_suffix.is_empty() {
                    26.0
                } else {
                    48.0
                };
                UiNode::VStack {
                    gap: 0.0,
                    padding: 16.0,
                    children: vec![
                        title,
                        UiNode::Spacer,
                        hero(hero_size),
                        UiNode::Spacer,
                        UiNode::caption(short_footnote, 11.0, true),
                    ],
                }
            }
            WidgetSize::Medium4x2 => {
                if world {
                    // 三座城市並排，日期貼底
                    return UiNode::VStack {
                        gap: 0.0,
                        padding: 16.0,
                        children: vec![
                            UiNode::HStack {
                                gap: 12.0,
                                padding: 0.0,
                                children: DEFAULT_CITIES
                                    .iter()
                                    .map(|c| city_card(c, if self.use_24h { 28.0 } else { 18.0 }))
                                    .collect(),
                            },
                            UiNode::Spacer,
                            UiNode::caption(long_footnote, 11.0, true),
                        ],
                    };
                }
                let hero_size = if self.show_seconds || !hero_suffix.is_empty() {
                    32.0
                } else {
                    44.0
                };
                // 左：本地時間焦點；右：三座其他時區城市
                UiNode::HStack {
                    gap: 16.0,
                    padding: 16.0,
                    children: vec![
                        UiNode::VStack {
                            gap: 0.0,
                            padding: 0.0,
                            children: vec![
                                title,
                                hero(hero_size),
                                UiNode::Spacer,
                                UiNode::caption(short_footnote, 11.0, true),
                            ],
                        },
                        UiNode::VStack {
                            gap: 7.0,
                            padding: 0.0,
                            children: remote_cities
                                .iter()
                                .take(3)
                                .map(|c| city_row(c, 17.0))
                                .collect(),
                        },
                    ],
                }
            }
            WidgetSize::Large4x4 => {
                if world {
                    // 六座城市條列排滿卡片
                    return UiNode::VStack {
                        gap: 17.0,
                        padding: 16.0,
                        children: WORLD_CITIES_SIX.iter().map(|c| city_row(c, 22.0)).collect(),
                    };
                }
                let hero_size = if self.show_seconds || !hero_suffix.is_empty() {
                    40.0
                } else {
                    52.0
                };
                let mut children = vec![hug(vec![
                    title,
                    hero(hero_size),
                    UiNode::caption(long_footnote, 11.0, true),
                ])];
                children.extend(remote_cities.iter().take(4).map(|c| city_row(c, 22.0)));
                UiNode::VStack {
                    gap: 15.0,
                    padding: 16.0,
                    children,
                }
            }
            WidgetSize::XLarge6x4 => {
                // 焦點時間用到引擎字級上限 96；12 小時制或顯示秒數時縮小，整行不超出左欄。
                // 96 DIP 的 Display 字型在 300 字重下筆畫過細，6x4 改用 400
                let hero_size = if self.show_seconds {
                    64.0
                } else if hero_suffix.is_empty() {
                    96.0
                } else {
                    80.0
                };
                let (date_part, weekday_part) = full_date_str
                    .split_once(" · ")
                    .unwrap_or((full_date_str.as_str(), ""));
                let date_line = if weekday_part.is_empty() {
                    date_part.to_string()
                } else {
                    format!("{weekday_part} · {date_part}")
                };
                // 左欄：標題固定在左上（與其他卡片同一位置）；主時間 + 日期／農曆在其下的剩餘高度垂直置中
                let mut focus = vec![
                    title,
                    UiNode::Spacer,
                    hero_weighted(hero_size, 400),
                    UiNode::Text {
                        content: date_line,
                        size: 15.0,
                        weight: 500,
                        color: SemanticColor::Primary,
                        tabular_nums: true,
                        ellipsis: true,
                    },
                ];
                if self.show_lunar && !lunar_full_str.is_empty() {
                    focus.push(UiNode::caption(lunar_full_str.clone(), 13.0, false));
                }
                // 主時間文字框在數字上方留有約 0.3 倍字級的行距：組底墊一行等比例的空白，
                // 讓「數字頂端到日期／農曆底端」的視覺重心落在內容區中線，與右欄置中的清單對齊
                focus.push(UiNode::Text {
                    content: " ".to_string(),
                    size: (hero_size * XLARGE_OPTICAL_PAD_RATIO).round(),
                    weight: 400,
                    color: SemanticColor::Secondary,
                    tabular_nums: false,
                    ellipsis: false,
                });
                focus.push(UiNode::Spacer);
                // 右欄：小標「世界時鐘」與世界時鐘直列（城市 + 時差在左、時間在右）以固定列距
                // 緊湊成一組（每列約 60 DIP），與左欄同樣在標題列以下的內容區垂直置中
                // （見 [`xlarge_world_column`]），不再均分整個卡高
                let time_size = if self.use_24h { 28.0 } else { 20.0 };
                let world_rows = xlarge_world_column(
                    remote_cities
                        .iter()
                        .take(5)
                        .map(|c| city_row(c, time_size))
                        .collect(),
                );
                UiNode::HStack {
                    gap: 28.0,
                    padding: 16.0,
                    children: vec![
                        UiNode::VStack {
                            gap: 2.0,
                            padding: 0.0,
                            children: focus,
                        },
                        UiNode::VStack {
                            gap: 0.0,
                            padding: 0.0,
                            children: world_rows,
                        },
                    ],
                }
            }
        }
    }
}

deskkit_sdk::export_widget!(ClockWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{FlatNodeKind, FlatUiNode, ThemeMode};

    use super::*;

    #[test]
    fn unchanged_config_keeps_toggles_made_on_the_card() {
        let mut clock = ClockWidget::default();
        let config = "use_24h = true\nshow_seconds = false\nhost_tz_offset_min = 480";
        assert!(clock.on_init(config).is_ok());
        // 卡片已無秒數切換動作（管理中心以布林設定編輯）：直接模擬設定生效後的狀態
        clock.show_seconds = true;
        // 宿主重送同樣的設定（時區或其他設定改變）：已開啟的秒數不被關掉
        assert!(
            clock
                .on_config_changed("use_24h = true\nshow_seconds = false\nhost_tz_offset_min = 540")
                .is_ok()
        );
        assert!(clock.show_seconds);
        // 管理中心真的改了這個設定：照新值套用
        assert!(
            clock
                .on_config_changed("use_24h = true\nshow_seconds = true\nhost_tz_offset_min = 540")
                .is_ok()
        );
        assert!(
            clock
                .on_config_changed("use_24h = true\nshow_seconds = false\nhost_tz_offset_min = 540")
                .is_ok()
        );
        assert!(!clock.show_seconds);
    }

    #[test]
    fn formats_utc8_time_and_toggles_24h_and_seconds() {
        let mut clock = ClockWidget::default();
        // 2026-12-09 00:00:00 UTC+8 = 2026-12-08 16:00:00 UTC = 1_796_745_600_000 ms
        let ts_ms = 1_796_745_600_000_u64;
        assert!(clock.on_wakeup(ts_ms));
        assert!(!clock.on_wakeup(ts_ms + 15_000)); // 預設關閉秒數，同分鐘不重繪

        // 卡片已無秒數切換動作：直接設定欄位模擬管理中心生效後的狀態
        clock.show_seconds = true;
        assert!(clock.on_wakeup(ts_ms + 16_000)); // 開啟秒數後每秒重繪

        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let ui = clock.on_render(&ctx);
        assert!(matches!(ui, UiNode::HStack { .. }));
        let flat = ui.to_flat_nodes();
        // 標題為 13 / 600 主色，卡面不使用強調色文字；焦點時間為細字重
        assert!(flat.iter().all(|n| !matches!(
            &n.kind,
            FlatNodeKind::Text { color, .. } if *color == SemanticColor::Accent
        )));
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, size, weight, color, .. }
                if content == "台北"
                    && (*size - 13.0).abs() < 0.01
                    && *weight == 600
                    && *color == SemanticColor::Secondary
        )));
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, weight, .. }
                if content == "00:00:16" && (300..=400).contains(weight)
        )));
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, .. } if content == "+1 小時"
        )));
        assert!(clock.on_action("toggle_24h"));

        // 6x4：未顯示秒數時焦點時間使用引擎字級上限 96、標準字重（300 在此字級筆畫過細）
        let mut wide_clock = ClockWidget::default();
        assert!(wide_clock.on_wakeup(ts_ms));
        let wide = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        let wide_flat = wide_clock.on_render(&wide).to_flat_nodes();
        assert!(wide_flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, size, weight, .. }
                if content == "00:00" && (*size - 96.0).abs() < 0.01 && *weight == 400
        )));
        // 左右兩欄：左欄標題在左上，主時間 + 日期在其下以兩個彈性間隔垂直置中；
        // 右欄：小標（與左欄標題同列）+ 四列世界時鐘緊湊成一組（固定列距、不均分整個卡高），欄底留彈性間隔
        assert!(matches!(wide_flat[0].kind, FlatNodeKind::HStack));
        let columns: Vec<u32> = wide_flat
            .iter()
            .filter(|n| n.parent == Some(0))
            .map(|n| n.id)
            .collect();
        assert_eq!(columns.len(), 2);
        let kinds_of = |parent: u32| -> Vec<&FlatNodeKind> {
            wide_flat
                .iter()
                .filter(|n| n.parent == Some(parent))
                .map(|n| &n.kind)
                .collect()
        };
        let left = kinds_of(columns[0]);
        assert!(matches!(
            left.as_slice(),
            [
                FlatNodeKind::Text { size, .. },
                FlatNodeKind::Spacer,
                FlatNodeKind::Text { .. },
                ..,
                FlatNodeKind::Spacer,
            ] if (*size - 13.0).abs() < 0.01
        ));
        assert_xlarge_world_group(&wide_flat, columns[1]);
        assert_xlarge_dense_rows_when_local_zone_is_unlisted(ts_ms);
    }

    /// 6×4 右欄：頂端一行與標題等高的空白，其下「小標 + 城市列」一組以上下兩個彈性間隔
    /// 在標題列以下的內容區垂直置中（與左欄同一區域、視覺重心對齊）。
    fn assert_xlarge_world_group(wide_flat: &[deskkit_sdk::FlatUiNode], column: u32) {
        let kinds_of = |parent: u32| -> Vec<&FlatNodeKind> {
            wide_flat
                .iter()
                .filter(|n| n.parent == Some(parent))
                .map(|n| &n.kind)
                .collect()
        };
        let right = kinds_of(column);
        assert!(matches!(
            right.as_slice(),
            [
                FlatNodeKind::Text { content, size, .. },
                FlatNodeKind::Spacer,
                FlatNodeKind::HStack,
                FlatNodeKind::Spacer
            ] if content.trim().is_empty() && (*size - 13.0).abs() < 0.01
        ));
        // 小標與清單包在只佔內容高度的橫列裡：四列之間只有固定列距，沒有任何彈性間隔
        let wrapper = wide_flat
            .iter()
            .find(|n| n.parent == Some(column) && matches!(n.kind, FlatNodeKind::HStack));
        let group = wrapper.and_then(|w| {
            wide_flat
                .iter()
                .find(|n| n.parent == Some(w.id) && matches!(n.kind, FlatNodeKind::VStack))
        });
        assert!(group.is_some_and(|g| (g.style.gap - XLARGE_CAPTION_GAP).abs() < 0.01));
        let group_kids = group.map(|g| kinds_of(g.id)).unwrap_or_default();
        assert!(matches!(
            group_kids.as_slice(),
            [FlatNodeKind::Text { content, size, .. }, FlatNodeKind::VStack]
                if content == "世界時鐘" && (*size - 13.0).abs() < 0.01
        ));
        let list = group.and_then(|g| {
            wide_flat
                .iter()
                .find(|n| n.parent == Some(g.id) && matches!(n.kind, FlatNodeKind::VStack))
        });
        let rows = list.map(|l| kinds_of(l.id)).unwrap_or_default();
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|kind| matches!(kind, FlatNodeKind::HStack)));
        assert!(list.is_some_and(|l| (l.style.gap - XLARGE_ROW_GAP).abs() < 0.01));
    }

    /// 本地時區不在城市表內（如 UTC+3）時列出五座城市：改用較緊的列距，仍是一組、不均分卡高。
    fn assert_xlarge_dense_rows_when_local_zone_is_unlisted(ts_ms: u64) {
        let mut clock = ClockWidget::default();
        clock.apply_config("host_tz_offset_min = 180");
        assert!(clock.on_wakeup(ts_ms));
        let flat = clock
            .on_render(&FrameContext::for_size(
                WidgetSize::XLarge6x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        let list = flat.iter().find(|n| {
            matches!(n.kind, FlatNodeKind::VStack)
                && (n.style.gap - XLARGE_DENSE_ROW_GAP).abs() < 0.01
        });
        let rows = list.map_or(0, |l| {
            flat.iter()
                .filter(|n| n.parent == Some(l.id) && matches!(n.kind, FlatNodeKind::HStack))
                .count()
        });
        assert_eq!(rows, 5);
        assert!(
            !flat
                .iter()
                .any(|n| list.is_some_and(|l| n.parent == Some(l.id))
                    && matches!(n.kind, FlatNodeKind::Spacer))
        );
    }

    /// 世界時鐘：遠端與本地不同日時，時差那一行前面標示「昨天」／「明天」；同日不標。
    #[test]
    fn world_clock_marks_remote_cities_on_another_day() {
        let diff_texts = |ts_ms: u64, size: WidgetSize| -> Vec<String> {
            let mut clock = ClockWidget::default();
            assert!(clock.on_init("host_tz_offset_min = 480").is_ok());
            let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            ctx.timestamp_ms = ts_ms;
            clock
                .on_render(&ctx)
                .to_flat_nodes()
                .into_iter()
                .filter_map(|n| match n.kind {
                    FlatNodeKind::Text { content, .. } if content.contains("小時") => {
                        Some(content)
                    }
                    _ => None,
                })
                .collect()
        };
        // 台北 2026-12-18 15:29（UTC 07:29）：東京同日、倫敦同日 07:29、紐約 02:29 同日、舊金山前一天 23:29
        let afternoon = (20_805_u64 * 86_400 + 7 * 3_600 + 29 * 60) * 1_000;
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            assert_eq!(
                diff_texts(afternoon, size),
                ["+1 小時", "−8 小時", "−13 小時", "昨天 · −16 小時"],
                "{size:?}"
            );
        }
        // 台北 23:30（UTC 15:30）：東京已是隔天 00:30
        let late = (20_805_u64 * 86_400 + 15 * 3_600 + 30 * 60) * 1_000;
        let texts = diff_texts(late, WidgetSize::Large4x4);
        assert_eq!(texts.first().map(String::as_str), Some("明天 · +1 小時"));
        assert!(texts.iter().skip(1).all(|t| !t.contains("天")), "{texts:?}");
        assert_eq!(relative_day_word(late, 480, 480), None);
        assert_eq!(relative_day_word(late, 480, 540), Some("明天"));
        assert_eq!(relative_day_word(afternoon, 480, -480), Some("昨天"));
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

    #[test]
    fn follows_host_timezone_instead_of_assuming_utc8() {
        // 2026-12-10 11:56 UTC
        let ts_ms = (20_797_u64 * 86_400 + 11 * 3_600 + 56 * 60) * 1_000;
        let hero = |config: &str| -> Vec<String> {
            let mut clock = ClockWidget::default();
            assert!(clock.on_init(config).is_ok());
            let _ = clock.on_wakeup(ts_ms);
            let mut ctx = FrameContext::for_size(WidgetSize::Small2x2, ThemeMode::Dark, 1.0);
            ctx.timestamp_ms = ts_ms;
            clock
                .on_render(&ctx)
                .to_flat_nodes()
                .into_iter()
                .filter_map(|n| match n.kind {
                    FlatNodeKind::Text { content, .. } => Some(content),
                    _ => None,
                })
                .collect()
        };
        assert!(hero("host_tz_offset_min=480").contains(&"19:56".to_string()));
        assert!(hero("host_tz_offset_min=-300").contains(&"06:56".to_string()));
        // 印度標準時間為 UTC+5:30；不在內建城市清單時標題顯示「本地」
        let india = hero("host_tz_offset_min=330");
        assert!(india.contains(&"17:26".to_string()), "{india:?}");
        assert!(india.contains(&"本地".to_string()), "{india:?}");
        // 不合法的偏移不採用，維持預設
        assert!(hero("host_tz_offset_min=99999").contains(&"19:56".to_string()));
    }

    #[test]
    fn date_lines_use_one_space_around_every_separator() {
        // 2026-12-18 08:01 UTC（台北 16:01，週五，丙午馬年冬月初十）
        let ts_ms = (20_805_u64 * 86_400 + 8 * 3_600 + 60) * 1_000;
        for style in [
            "standard",
            "world_clock",
            "minimal_giant",
            "editorial_lunar",
        ] {
            let mut clock = ClockWidget::default();
            let config =
                format!("host_tz_offset_min = 480\nshow_lunar = true\ndisplay_style = {style}");
            assert!(clock.on_init(&config).is_ok());
            for size in [
                WidgetSize::Small2x2,
                WidgetSize::Medium4x2,
                WidgetSize::Large4x4,
                WidgetSize::XLarge6x4,
            ] {
                let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
                ctx.timestamp_ms = ts_ms;
                let texts: Vec<String> = clock
                    .on_render(&ctx)
                    .to_flat_nodes()
                    .into_iter()
                    .filter_map(|n| match n.kind {
                        FlatNodeKind::Text { content, .. } => Some(content),
                        _ => None,
                    })
                    .collect();
                // 分隔符「·」前後各只有一個半形空格（不會出現「日 · 週五  ·  丙午」的雙空格）
                assert!(
                    texts
                        .iter()
                        .all(|t| !t.contains("  ·") && !t.contains("·  ")),
                    "{style} {size:?}: {texts:?}"
                );
                if size == WidgetSize::Large4x4 && style == "standard" {
                    assert!(
                        texts.iter().any(|t| t.contains("日 · 週五 · ")),
                        "{texts:?}"
                    );
                }
            }
        }
    }

    /// 類比時鐘風格：小工具只建立一個 `AnalogClock` 節點（環、刻度與指針由宿主繪製，
    /// 不另建節點），時分秒為本地時區分量且秒針恆常顯示。
    #[test]
    fn analog_styles_render_single_clock_node_with_local_time() {
        // 2026-12-10 11:56:00 UTC = 台北 19:56:00
        let ts_ms = (20_797_u64 * 86_400 + 11 * 3_600 + 56 * 60) * 1_000;
        let flat_nodes = |style: &str| -> Vec<deskkit_sdk::FlatUiNode> {
            let mut clock = ClockWidget::default();
            assert!(
                clock
                    .on_init(&format!(
                        "host_tz_offset_min = 480\ndisplay_style = {style}"
                    ))
                    .is_ok()
            );
            assert!(clock.on_wakeup(ts_ms));
            clock
                .on_render(&FrameContext::for_size(
                    WidgetSize::Medium4x2,
                    ThemeMode::Dark,
                    1.0,
                ))
                .to_flat_nodes()
        };
        for (style, minimal_face) in [("analog_full", false), ("analog_hands", true)] {
            let flat = flat_nodes(style);
            assert_eq!(
                flat.iter()
                    .filter(|n| matches!(n.kind, FlatNodeKind::AnalogClock { .. }))
                    .count(),
                1,
                "{style}"
            );
            // 圓環與刻度由宿主畫師繪製：卡面沒有任何文字或額外裝飾節點
            assert!(
                !flat
                    .iter()
                    .any(|n| matches!(n.kind, FlatNodeKind::Text { .. })),
                "{style}"
            );
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::AnalogClock {
                    hour,
                    minute,
                    second,
                    show_seconds,
                    minimal_face: face,
                } if *hour == 19 && *minute == 56 && *second == 0 && *show_seconds
                    && *face == minimal_face
            )));
        }
    }

    /// 新增風格設定值的解析；未知值回落經典風格。
    #[test]
    fn new_style_config_values_map_to_styles() {
        let mut clock = ClockWidget::default();
        for (value, expected) in [
            ("analog_full", ClockStyle::AnalogFull),
            ("analog_hands", ClockStyle::AnalogHands),
            ("digits", ClockStyle::Digits),
        ] {
            assert!(
                clock
                    .on_config_changed(&format!("display_style = {value}"))
                    .is_ok()
            );
            assert_eq!(clock.style, expected, "{value}");
        }
        assert!(clock.on_config_changed("display_style = nope").is_ok());
        assert_eq!(clock.style, ClockStyle::Classic);
    }

    /// `cycle_style` 依序輪替所有選項（含三個新風格）後回到起點。
    #[test]
    fn cycle_style_visits_every_option_including_new_styles() {
        let mut clock = ClockWidget::default();
        assert_eq!(clock.style, ClockStyle::Classic);
        let mut seen = vec![clock.style];
        for _ in 0..6 {
            assert!(clock.on_action("cycle_style"));
            seen.push(clock.style);
        }
        assert_eq!(
            seen,
            [
                ClockStyle::Classic,
                ClockStyle::WorldClock,
                ClockStyle::MinimalGiant,
                ClockStyle::EditorialLunar,
                ClockStyle::AnalogFull,
                ClockStyle::AnalogHands,
                ClockStyle::Digits,
            ]
        );
        assert!(clock.on_action("cycle_style"));
        assert_eq!(clock.style, ClockStyle::Classic);
    }

    /// 喚醒週期：類比時鐘風格即使 `show_seconds` 關閉也強制每秒喚醒（宿主分針角度
    /// 使用 live second 平滑移動）；純數字風格跟隨 `show_seconds` 設定。
    #[test]
    fn wakeup_cadence_follows_style_not_only_seconds_setting() {
        let ts = 1_796_745_600_000_u64; // 整秒邊界
        for style in ["analog_full", "analog_hands"] {
            let mut clock = ClockWidget::default();
            assert!(
                clock
                    .on_init(&format!("display_style = {style}\nshow_seconds = false"))
                    .is_ok()
            );
            assert!(clock.on_wakeup(ts), "{style}");
            assert!(!clock.on_wakeup(ts + 999), "{style}：同一秒內不重繪");
            assert!(clock.on_wakeup(ts + 1_000), "{style}：每秒重繪");
        }
        // 對照組：經典風格關閉秒數時每分鐘喚醒
        let mut classic = ClockWidget::default();
        assert!(
            classic
                .on_init("display_style = classic\nshow_seconds = false")
                .is_ok()
        );
        assert!(classic.on_wakeup(ts));
        assert!(!classic.on_wakeup(ts + 1_000), "經典風格每分鐘");
        assert!(classic.on_wakeup(ts + 60_000), "下一個整分");
        // 純數字風格跟隨 `show_seconds` 設定
        let mut digits = ClockWidget::default();
        assert!(
            digits
                .on_init("display_style = digits\nshow_seconds = false")
                .is_ok()
        );
        assert!(digits.on_wakeup(ts));
        assert!(!digits.on_wakeup(ts + 1_000), "關閉秒數每分鐘");
        let mut digits_sec = ClockWidget::default();
        assert!(
            digits_sec
                .on_init("display_style = digits\nshow_seconds = true")
                .is_ok()
        );
        assert!(digits_sec.on_wakeup(ts));
        assert!(digits_sec.on_wakeup(ts + 1_000), "開啟秒數每秒");
    }

    /// 本地時間分量在任何時區偏移下都在合法範圍內（防衛性 clamp）。
    #[test]
    fn local_time_parts_stay_within_u8_ranges() {
        let ts = (20_797_u64 * 86_400 + 11 * 3_600 + 56 * 60 + 30) * 1_000;
        for offset in [-12 * 60, -5 * 60, 0, 330, 480, 14 * 60] {
            let (hour, minute, second) = local_time_parts(ts, offset);
            assert!(hour <= 23 && minute <= 59 && second <= 59, "{offset}");
        }
    }

    /// 純數字風格：只剩大字體數字（12 小時制時 AM/PM 以小字接在數字後），無城市標題、
    /// 無日期、無農曆；數字組兩側各一個彈性間距水平置中，組底墊一行空白作垂直光學補償。
    #[test]
    fn digits_style_renders_only_the_time_digits() {
        // 2026-12-10 11:56:00 UTC = 台北 19:56:00
        let ts_ms = (20_797_u64 * 86_400 + 11 * 3_600 + 56 * 60) * 1_000;
        let flat = |config: &str| -> Vec<FlatUiNode> {
            let mut clock = ClockWidget::default();
            assert!(clock.on_init(config).is_ok());
            assert!(clock.on_wakeup(ts_ms));
            clock
                .on_render(&FrameContext::for_size(
                    WidgetSize::Medium4x2,
                    ThemeMode::Dark,
                    1.0,
                ))
                .to_flat_nodes()
        };
        let texts = |config: &str| -> Vec<String> {
            flat(config)
                .into_iter()
                .filter_map(|n| match n.kind {
                    // 光學補償空白行的內容是純空白，不屬於數字
                    FlatNodeKind::Text { content, .. } if !content.trim().is_empty() => {
                        Some(content)
                    }
                    _ => None,
                })
                .collect()
        };
        // 24 小時制：只剩數字
        assert_eq!(
            texts("host_tz_offset_min = 480\ndisplay_style = digits"),
            ["19:56"]
        );
        // 12 小時制：AM/PM 接在數字後（沿用既有慣例）
        assert_eq!(
            texts("host_tz_offset_min = 480\ndisplay_style = digits\nuse_24h = false"),
            ["07:56", "PM"]
        );
        // 開啟秒數：HH:MM:SS
        assert_eq!(
            texts("host_tz_offset_min = 480\ndisplay_style = digits\nshow_seconds = true"),
            ["19:56:00"]
        );

        // 置中結構：根直列依序為「彈性間距、置中橫列、（大字級時的光學補償空白行）、彈性間距」；
        // 橫列在數字組（12 小時制為數字與 AM/PM 兩則小字）兩側各有一個彈性間距。
        // 4x2 24 小時制字級 64 ≥ [`DIGITS_PAD_MIN_HERO_SIZE`]：根直列含補償空白行共四個子節點
        let nodes = flat("host_tz_offset_min = 480\ndisplay_style = digits");
        let children_of = |parent: u32| -> Vec<&FlatUiNode> {
            nodes.iter().filter(|n| n.parent == Some(parent)).collect()
        };
        let root_children = children_of(0);
        assert_eq!(
            root_children.len(),
            4,
            "根直列：間距、橫列、補償空白行、間距"
        );
        assert!(matches!(root_children[0].kind, FlatNodeKind::Spacer));
        assert!(matches!(root_children[1].kind, FlatNodeKind::HStack));
        assert!(matches!(
            &root_children[2].kind,
            FlatNodeKind::Text { content, .. } if content.trim().is_empty()
        ));
        assert!(matches!(root_children[3].kind, FlatNodeKind::Spacer));
        let row_children = children_of(root_children[1].id);
        assert_eq!(row_children.len(), 3, "橫列：間距、數字、間距");
        assert!(matches!(row_children[0].kind, FlatNodeKind::Spacer));
        assert!(matches!(row_children[2].kind, FlatNodeKind::Spacer));
        assert!(matches!(
            &row_children[1].kind,
            FlatNodeKind::Text { content, .. } if content == "19:56"
        ));

        // 4x2 12 小時制字級 42 < [`DIGITS_PAD_MIN_HERO_SIZE`]：無補償空白行，根直列僅三個子節點
        let nodes = flat("host_tz_offset_min = 480\ndisplay_style = digits\nuse_24h = false");
        let root_children = nodes
            .iter()
            .filter(|n| n.parent == Some(0))
            .collect::<Vec<_>>();
        assert_eq!(
            root_children.len(),
            3,
            "根直列：間距、橫列、間距（小字級無補償空白行）"
        );
        assert!(matches!(root_children[0].kind, FlatNodeKind::Spacer));
        assert!(matches!(root_children[1].kind, FlatNodeKind::HStack));
        assert!(matches!(root_children[2].kind, FlatNodeKind::Spacer));
        let row_children = nodes
            .iter()
            .filter(|n| n.parent == Some(root_children[1].id))
            .collect::<Vec<_>>();
        assert_eq!(row_children.len(), 4, "橫列：間距、數字、AM/PM、間距");
        assert!(matches!(row_children[0].kind, FlatNodeKind::Spacer));
        assert!(matches!(row_children[3].kind, FlatNodeKind::Spacer));
        assert!(matches!(
            &row_children[1].kind,
            FlatNodeKind::Text { content, .. } if content == "07:56"
        ));
        assert!(matches!(
            &row_children[2].kind,
            FlatNodeKind::Text { content, .. } if content == "PM"
        ));
    }
}
