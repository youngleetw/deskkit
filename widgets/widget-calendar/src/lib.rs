//! 官方內建小工具：macOS 風格極簡行事曆（今日紅圓標記、完整七欄月曆格與農曆日期）。
//!
//! 零系統遙測權限需求；僅於跨日或整分喚醒時更新狀態，待機 0% CPU。
//!
//! 近期行程（ICS 訂閱、Google 日曆、Microsoft 365）由宿主背景執行緒抓取：小工具以
//! `deskkit-action://calendar/sync` 要求同步，宿主把結果回寫到 `calendar_events_state`。
//! 帳號連結／中斷連結由管理中心的小工具動作按鈕觸發（卡面不放登入按鈕）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

mod events;

use deskkit_sdk::{
    FlatUiNode, FrameContext, SemanticColor, UiNode, Widget, WidgetSize, host_open_uri,
};

use crate::events::{AccountState, EventRow, EventsState, SyncStatus, fit, text_units, wrap};

/// 定期重新同步行程的間隔（毫秒）。
const RESYNC_INTERVAL_MS: u64 = 15 * 60 * 1_000;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CalendarStyle {
    AppleSplit,
    MonthGrid,
    LunarFocus,
}

/// macOS 風格行事曆小工具實例狀態。
#[derive(Debug)]
pub struct CalendarWidget {
    config_memory: deskkit_sdk::ConfigMemory,
    last_epoch_day: i64,
    last_timestamp_ms: u64,
    local_offset_minutes: i32,
    start_monday: bool,
    show_lunar: bool,
    style: CalendarStyle,
    show_events: bool,
    events: EventsState,
    account: AccountState,
    /// 行程來源設定的指紋（變更時重新同步）
    source_fingerprint: u64,
    last_sync_ms: u64,
    /// 上次喚醒時卡面行程區的可見狀態（變更時才重繪）
    visible_signature: (usize, bool),
}

/// 可被卡片動作改變的設定鍵：只在設定值與上次收到的不同時才套用（見 `deskkit_sdk::ConfigMemory`），
/// 宿主推送內容沒變的完整設定時，不把卡片上切換過的狀態改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &["display_style"];

/// 行程區的版面預算（寬度單位為百分之一 em，見 [`events::fit`]）。
///
/// 沙盒內無法量測字型，而排版引擎的欄寬會隨內容伸縮；預先把文字截到預算內，
/// 才能保證過長的標題不會擠壓旁邊的大日期與月曆。
#[derive(Debug, Clone, Copy)]
struct PanelSpec {
    max_rows: usize,
    /// 兩行式（標題 + 時間／地點）或單行式（標題 + 靠右時間）
    two_line: bool,
    /// 標題寬度預算（單行式為整列預算，扣除時間後才是標題）
    title_units: u32,
    /// 第二行（時間／地點）寬度預算
    detail_units: u32,
    /// 狀態訊息每行寬度預算與最多行數
    message_units: u32,
    message_lines: usize,
}

const PANEL_MEDIUM: PanelSpec = PanelSpec {
    max_rows: 3,
    two_line: true,
    title_units: 1_180,
    detail_units: 1_380,
    message_units: 1_400,
    message_lines: 3,
};
// 4x4 大日期下方獨立一行（整張卡片寬）：最多一筆行程（12 DIP），把高度留給月曆
const PANEL_LARGE: PanelSpec = PanelSpec {
    max_rows: 1,
    two_line: false,
    title_units: 2_200,
    detail_units: 0,
    message_units: 2_400,
    message_lines: 2,
};
// 6x4 左欄只佔內容寬度（見 `on_render_flat`），其餘寬度讓給右側兩個月曆；
// 標題預算因此收窄，第二行維持放得下「時間 · 地點」的預算
const PANEL_XLARGE: PanelSpec = PanelSpec {
    max_rows: 4,
    two_line: true,
    title_units: 1_000,
    detail_units: 1_300,
    message_units: 1_350,
    message_lines: 3,
};
/// 月曆網格的呈現方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GridTone {
    /// 只列當月日期，前後月份的格子留白
    Plain,
    /// 以前後月份日期（次要灰）補滿首尾兩週
    WithAdjacent,
    /// 降低對比的次月月格：當月日期改用次要色，且不列前後月份日期（否則兩者無從分辨）
    Dimmed,
}

/// 6x4 三欄（今日焦點、當月、次月）之間的間距 (DIP)。
const XLARGE_COLUMN_GAP: f32 = 16.0;
/// 4x4 今日焦點、行程列與月曆三段之間的間距 (DIP)。
const LARGE_SECTION_GAP: f32 = 7.0;

/// 渲染當下的本機日期與時間。
#[derive(Debug, Clone, Copy)]
struct Today {
    epoch_day: i64,
    year: i64,
    month: u32,
    day: u32,
    minute: u16,
    unix_secs: i64,
}

impl Default for CalendarWidget {
    fn default() -> Self {
        Self {
            config_memory: deskkit_sdk::ConfigMemory::default(),
            last_epoch_day: -1,
            last_timestamp_ms: 0,
            local_offset_minutes: 8 * 60,
            start_monday: false,
            show_lunar: true,
            style: CalendarStyle::AppleSplit,
            show_events: true,
            events: EventsState::default(),
            account: AccountState::default(),
            source_fingerprint: 0,
            last_sync_ms: 0,
            visible_signature: (0, false),
        }
    }
}

impl CalendarWidget {
    fn apply_config(&mut self, config: &str) {
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        // FNV-1a：只用來偵測來源設定是否變更，不保存設定內容
        let mut fingerprint: u64 = 0xcbf2_9ce4_8422_2325;
        let mut mix = |text: &str| {
            for byte in text.bytes().chain(std::iter::once(0xff)) {
                fingerprint = (fingerprint ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        };
        let was_showing = self.show_events;
        for line in config.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let val = v.trim();
            match k.trim() {
                "start_monday" => self.start_monday = val == "true" || val == "1",
                "show_lunar" => self.show_lunar = val == "true" || val == "1",
                "show_events" => self.show_events = val == "true" || val == "1",
                "display_style" => {
                    self.style = match val {
                        "month_grid" => CalendarStyle::MonthGrid,
                        "lunar_focus" => CalendarStyle::LunarFocus,
                        _ => CalendarStyle::AppleSplit,
                    };
                }
                key
                @ ("ics_url" | "google_client_id" | "google_client_secret" | "ms_client_id") => {
                    mix(key);
                    mix(val);
                }
                "calendar_events_state" => self.apply_events_state(val),
                "calendar_account_state" => self.account.apply(val),
                _ => {}
            }
        }
        let changed = fingerprint != self.source_fingerprint;
        self.source_fingerprint = fingerprint;
        if self.show_events && (changed || !was_showing) {
            self.request_sync();
        }
    }

    fn apply_events_state(&mut self, wire: &str) {
        let Some(parsed) = EventsState::parse(wire) else {
            return;
        };
        if let Some(tz) = parsed.tz_minutes {
            self.local_offset_minutes = tz;
        }
        if parsed.status == SyncStatus::Failed {
            self.events.merge_failed(&parsed);
        } else {
            self.events = parsed;
        }
    }

    fn request_sync(&mut self) {
        self.last_sync_ms = self.last_timestamp_ms;
        let _ = host_open_uri("deskkit-action://calendar/sync");
    }

    fn today_at(&self, timestamp_ms: u64) -> Today {
        let unix_secs = i64::try_from(timestamp_ms / 1_000).unwrap_or(0);
        let local_secs = unix_secs + i64::from(self.local_offset_minutes) * 60;
        let epoch_day = local_secs.div_euclid(86_400);
        let (year, month, day) = civil_from_days(epoch_day);
        Today {
            epoch_day,
            year,
            month,
            day,
            minute: u16::try_from(local_secs.rem_euclid(86_400) / 60).unwrap_or(0),
            unix_secs,
        }
    }

    /// 行程區目前的可見狀態：（尚未結束的行程數, 是否有狀態訊息）。
    fn signature_at(&self, today: &Today) -> (usize, bool) {
        (
            self.events.upcoming(today.epoch_day, today.minute).len(),
            self.account.fresh_message(today.unix_secs).is_some(),
        )
    }

    /// 行程區沒有行程可列時的簡短文字。
    fn empty_text(&self) -> &'static str {
        if self.events.status == SyncStatus::Failed {
            "無法更新行程"
        } else if self.account.google_error || self.account.microsoft_error {
            "帳號需要重新連結"
        } else {
            "沒有行程"
        }
    }

    /// 行程區內容：狀態訊息優先，其次行程列，最後是「沒有行程」。
    fn events_panel(&self, today: &Today, spec: PanelSpec) -> Vec<UiNode> {
        if let Some(message) = self.account.fresh_message(today.unix_secs) {
            // 折行後的訊息自成一組，行距比行程列緊
            return vec![UiNode::VStack {
                gap: 1.0,
                padding: 0.0,
                children: wrap(message, spec.message_units, spec.message_lines)
                    .into_iter()
                    .map(|line| UiNode::caption(line, 11.0, false))
                    .collect(),
            }];
        }
        let rows = self.events.upcoming(today.epoch_day, today.minute);
        if rows.is_empty() {
            return vec![UiNode::caption(self.empty_text(), 11.0, false)];
        }
        rows.into_iter()
            .take(spec.max_rows)
            .map(|row| {
                if spec.two_line {
                    event_row_two_line(row, today.epoch_day, spec)
                } else {
                    event_row_compact(row, today.epoch_day, spec)
                }
            })
            .collect()
    }

    /// 該月 1 日之前需要補的格數（依每週起始日）。
    fn leading_blanks(&self, year: i64, month: u32) -> usize {
        // 1970-01-01 為週四 (index 4)；0=週日 .. 6=週六
        let first_wd_sun =
            usize::try_from((days_from_civil(year, month, 1) + 4).rem_euclid(7)).unwrap_or(0);
        if self.start_monday {
            (first_wd_sun + 6) % 7
        } else {
            first_wd_sun
        }
    }

    /// 該月實際需要的週列數（4–6）；不含整列都是次月日期的多餘列。
    fn weeks_needed(&self, year: i64, month: u32) -> usize {
        let days = usize::try_from(days_in_month(year, month)).unwrap_or(31);
        (self.leading_blanks(year, month) + days).div_ceil(7)
    }

    /// 建構 7 欄月曆網格節點（表頭 7 格 + 日期格，今日以 Apple 紅圓徽章 `[today]` 標記）。
    ///
    /// - 顯示行程時，當月有行程的日期以 `[dot]` 在數字下方加小圓點；
    /// - 當月日期一律主前景色（週末不降階），僅「非本月」日期使用次要灰；
    /// - `tone` 決定是否以前後月份日期補滿首尾兩列，以及整個月格是否降低對比（見 [`GridTone`]）；
    /// - `fixed_weeks` 可指定最少週數（雙月並排時兩個月共用同一組列高與基線）；
    ///   超出該月實際所需週數的列整列都是次月日期，一律留白不顯示。
    fn build_month_grid(
        &self,
        year: i64,
        month: u32,
        today: u32,
        font_size: f32,
        tone: GridTone,
        fixed_weeks: Option<usize>,
    ) -> UiNode {
        let show_adjacent = tone == GridTone::WithAdjacent;
        let (day_color, day_weight) = if tone == GridTone::Dimmed {
            (SemanticColor::Secondary, 400)
        } else {
            (SemanticColor::Primary, 500)
        };
        let headers: [&str; 7] = if self.start_monday {
            ["一", "二", "三", "四", "五", "六", "日"]
        } else {
            ["日", "一", "二", "三", "四", "五", "六"]
        };

        let first_epoch_day = days_from_civil(year, month, 1);
        let leading_blanks = self.leading_blanks(year, month);
        let total_days = days_in_month(year, month);
        let total_days_usize = usize::try_from(total_days).unwrap_or(31);
        let own_weeks = self.weeks_needed(year, month);
        let weeks = fixed_weeks.unwrap_or(0).max(own_weeks);
        let (prev_year, prev_month) = if month == 1 {
            (year - 1, 12)
        } else {
            (year, month - 1)
        };
        let prev_total = days_in_month(prev_year, prev_month);

        let day_cell = |content: String, color: SemanticColor, weight: u16| UiNode::Text {
            content,
            size: font_size,
            weight,
            color,
            tabular_nums: true,
            ellipsis: false,
        };

        let mut cells = Vec::with_capacity(7 * (weeks + 1));
        for h in headers {
            cells.push(UiNode::Text {
                content: format!("[center] {h}"),
                size: (font_size - 1.0).max(9.0),
                weight: 600,
                color: SemanticColor::Secondary,
                tabular_nums: false,
                ellipsis: false,
            });
        }

        for slot in 0..leading_blanks {
            let content = if show_adjacent {
                let offset = u32::try_from(leading_blanks - slot - 1).unwrap_or(0);
                format!("[center] {}", prev_total.saturating_sub(offset))
            } else {
                "[center] ".to_string()
            };
            cells.push(day_cell(content, SemanticColor::Secondary, 400));
        }

        for day in 1..=total_days {
            if day == today {
                cells.push(day_cell(
                    format!("[today] {day}"),
                    SemanticColor::Danger,
                    600,
                ));
            } else {
                let marked =
                    self.show_events && self.events.has_mark(first_epoch_day + i64::from(day) - 1);
                let tag = if marked { "[dot]" } else { "[center]" };
                cells.push(day_cell(format!("{tag} {day}"), day_color, day_weight));
            }
        }

        let trailing = (weeks * 7).saturating_sub(leading_blanks + total_days_usize);
        // 只補滿該月最後一週；之後整列都是次月日期的列留白
        let own_trailing = (own_weeks * 7).saturating_sub(leading_blanks + total_days_usize);
        for next_day in 1..=trailing {
            let content = if show_adjacent && next_day <= own_trailing {
                format!("[center] {next_day}")
            } else {
                "[center] ".to_string()
            };
            cells.push(day_cell(content, SemanticColor::Secondary, 400));
        }

        UiNode::Grid {
            columns: 7,
            gap: if font_size >= 11.0 { 3.0 } else { 1.0 },
            padding: 0.0,
            children: cells,
        }
    }

    /// 今日焦點上半（跨尺寸一致）：紅色星期小字，緊貼其下的大日期。
    fn weekday_node(weekday_str: &str) -> UiNode {
        UiNode::Text {
            content: weekday_str.to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Danger,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 今日焦點下半：大日期數字（Regular 字重）。
    fn day_node(day: u32, size: f32) -> UiNode {
        UiNode::Text {
            content: format!("{day}"),
            size,
            weight: 400,
            color: SemanticColor::Primary,
            tabular_nums: true,
            ellipsis: false,
        }
    }

    /// 月份標題（13 / 600；當月為主色，`dimmed` 的次月為次要色。彩色標題只留給今日焦點的星期）。
    fn month_title(text: &str, dimmed: bool) -> UiNode {
        UiNode::Text {
            content: text.to_string(),
            size: 13.0,
            weight: 600,
            color: if dimmed {
                SemanticColor::Secondary
            } else {
                SemanticColor::Primary
            },
            tabular_nums: true,
            ellipsis: true,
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

/// 兩行式行程列（彩色細直條 + 標題 + 時間／地點），用於 4x2 與 6x4。
fn event_row_two_line(row: &EventRow, today: i64, spec: PanelSpec) -> UiNode {
    let mut detail = row.time_label(today);
    if !row.location.is_empty() {
        detail.push_str("  ·  ");
        detail.push_str(&row.location);
    }
    UiNode::HStack {
        gap: 7.0,
        padding: 0.0,
        children: vec![
            event_bar(row, 22.0),
            UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![
                    event_title(&fit(&row.title, spec.title_units)),
                    UiNode::caption(fit(&detail, spec.detail_units), 11.0, true),
                ],
            },
        ],
    }
}

/// 單行式行程列（彩色細直條 + 標題 + 靠右時間），用於 4x4 日期旁的窄區。
fn event_row_compact(row: &EventRow, today: i64, spec: PanelSpec) -> UiNode {
    let label = row.time_label(today);
    // 時間與標題同為 12 DIP；整列預算扣掉時間與間距後才是標題可用寬度
    let title_units = spec.title_units.saturating_sub(text_units(&label) + 100);
    UiNode::HStack {
        gap: 7.0,
        padding: 0.0,
        children: vec![
            event_bar(row, 10.0),
            event_title(&fit(&row.title, title_units)),
            UiNode::Spacer,
            UiNode::Text {
                content: label,
                size: 12.0,
                weight: 500,
                color: SemanticColor::Secondary,
                tabular_nums: true,
                ellipsis: false,
            },
        ],
    }
}

/// 行程來源色的細直條（宿主以 `[bar]` 標記繪製；高度由字級決定）。
fn event_bar(row: &EventRow, size: f32) -> UiNode {
    UiNode::Text {
        content: "[bar]".to_string(),
        size,
        weight: 400,
        color: row.color(),
        tabular_nums: false,
        ellipsis: false,
    }
}

fn event_title(title: &str) -> UiNode {
    UiNode::Text {
        content: title.to_string(),
        size: 12.0,
        weight: 600,
        color: SemanticColor::Primary,
        tabular_nums: false,
        ellipsis: true,
    }
}

fn month_name(month: u32) -> &'static str {
    MONTH_NAMES_ZH[usize::try_from(month.saturating_sub(1))
        .unwrap_or(0)
        .min(11)]
}

impl CalendarWidget {
    fn lunar_text(&self, today: &Today) -> String {
        if self.show_lunar {
            format_lunar_short_from_epoch(today.epoch_day)
        } else {
            String::new()
        }
    }

    /// 貼底的次要資訊：月份（＋農曆）。
    fn footnote(&self, today: &Today) -> String {
        let lunar = self.lunar_text(today);
        if lunar.is_empty() {
            month_name(today.month).to_string()
        } else {
            format!("{}  ·  {lunar}", month_name(today.month))
        }
    }

    /// 6x4 左欄貼底的一行：年月（＋農曆），例如 `2026 年 12 月  ·  冬月初二`。
    fn year_month_line(&self, today: &Today) -> String {
        let lunar = self.lunar_text(today);
        if lunar.is_empty() {
            format!("{} 年 {} 月", today.year, today.month)
        } else {
            format!("{} 年 {} 月  ·  {lunar}", today.year, today.month)
        }
    }

    /// 6x4 左欄的行程是否多到足以均分整欄高度（三筆以上，且沒有狀態訊息佔用行程區）。
    fn spreads_events(&self, today: &Today) -> bool {
        self.account.fresh_message(today.unix_secs).is_none()
            && self.events.upcoming(today.epoch_day, today.minute).len() >= 3
    }

    fn weekday_text(today: &Today) -> &'static str {
        WEEKDAY_NAMES_ZH[usize::try_from((today.epoch_day + 4).rem_euclid(7)).unwrap_or(0)]
    }

    fn render_small(&self, today: &Today) -> UiNode {
        UiNode::VStack {
            gap: 0.0,
            padding: 16.0,
            children: vec![
                Self::weekday_node(Self::weekday_text(today)),
                Self::day_node(today.day, 44.0),
                UiNode::Spacer,
                UiNode::caption(self.footnote(today), 11.0, false),
            ],
        }
    }

    fn render_medium_month_grid(&self, today: &Today) -> UiNode {
        let lunar = self.lunar_text(today);
        let weekday = Self::weekday_text(today);
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children: vec![
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        Self::month_title(month_name(today.month), false),
                        UiNode::Spacer,
                        UiNode::caption(
                            if lunar.is_empty() {
                                weekday.to_string()
                            } else {
                                format!("{weekday}  ·  {lunar}")
                            },
                            11.0,
                            false,
                        ),
                    ],
                },
                self.build_month_grid(
                    today.year,
                    today.month,
                    today.day,
                    10.0,
                    GridTone::Plain,
                    None,
                ),
            ],
        }
    }

    fn render_medium_lunar_focus(&self, today: &Today) -> UiNode {
        let lunar = self.lunar_text(today);
        let mut hero_row = vec![Self::day_node(today.day, 44.0)];
        if !lunar.is_empty() {
            hero_row.push(UiNode::Spacer);
            hero_row.push(UiNode::Text {
                content: format!("[moon] {lunar}"),
                size: 17.0,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: false,
                ellipsis: true,
            });
        }
        UiNode::VStack {
            gap: 0.0,
            padding: 16.0,
            children: vec![
                Self::weekday_node(Self::weekday_text(today)),
                UiNode::HStack {
                    gap: 12.0,
                    padding: 0.0,
                    children: hero_row,
                },
                UiNode::Spacer,
                UiNode::caption(format!("{} 年 {} 月", today.year, today.month), 11.0, true),
            ],
        }
    }

    /// 4x2 右欄是否改為今日／明日行程清單（否則維持月曆）。
    fn medium_shows_agenda(&self, today: &Today) -> bool {
        self.show_events
            && (self.account.fresh_message(today.unix_secs).is_some()
                || self
                    .events
                    .upcoming(today.epoch_day, today.minute)
                    .first()
                    .is_some_and(|row| row.day <= today.epoch_day + 1))
    }

    fn render_medium(&self, today: &Today) -> UiNode {
        match self.style {
            CalendarStyle::MonthGrid => return self.render_medium_month_grid(today),
            CalendarStyle::LunarFocus => return self.render_medium_lunar_focus(today),
            CalendarStyle::AppleSplit => {}
        }
        let right = if self.medium_shows_agenda(today) {
            let mut rows = self.events_panel(today, PANEL_MEDIUM);
            rows.push(UiNode::Spacer);
            UiNode::VStack {
                gap: 7.0,
                padding: 0.0,
                children: rows,
            }
        } else {
            UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![self.build_month_grid(
                    today.year,
                    today.month,
                    today.day,
                    10.0,
                    GridTone::Plain,
                    None,
                )],
            }
        };
        UiNode::HStack {
            gap: 12.0,
            padding: 16.0,
            children: vec![
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![
                        Self::weekday_node(Self::weekday_text(today)),
                        Self::day_node(today.day, 40.0),
                        UiNode::Spacer,
                        UiNode::caption(self.footnote(today), 11.0, false),
                    ],
                },
                right,
            ],
        }
    }

    fn render_large(&self, today: &Today) -> UiNode {
        // 三段（今日焦點｜行程列｜月曆）之間各留 [`LARGE_SECTION_GAP`]：行程列上下都有留白，
        // 不夾擠在大日期與星期表頭之間；月曆列高相應縮小（五週時約 34 DIP）。
        // 今日焦點包在橫列內只佔內容高度，星期與大日期維持緊貼
        let mut children = vec![UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![
                    UiNode::HStack {
                        gap: 8.0,
                        padding: 0.0,
                        children: vec![
                            Self::weekday_node(Self::weekday_text(today)),
                            UiNode::Spacer,
                            UiNode::caption(self.footnote(today), 11.0, false),
                        ],
                    },
                    Self::day_node(today.day, 40.0),
                ],
            }],
        }];
        if self.show_events {
            // 接下來的行程在大日期下方獨立一行（不與日期擠在同一列）。
            // 包在橫列內只佔內容高度，剩餘高度全部留給月曆
            children.push(UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![UiNode::VStack {
                    gap: 5.0,
                    padding: 0.0,
                    children: self.events_panel(today, PANEL_LARGE),
                }],
            });
        }
        children.push(self.build_month_grid(
            today.year,
            today.month,
            today.day,
            13.0,
            GridTone::WithAdjacent,
            None,
        ));
        UiNode::VStack {
            gap: LARGE_SECTION_GAP,
            padding: 16.0,
            children,
        }
    }

    fn render_xlarge(&self, today: &Today) -> UiNode {
        let (next_year, next_month) = if today.month == 12 {
            (today.year + 1, 1)
        } else {
            (today.year, today.month + 1)
        };
        // 三欄：今日焦點（＋接下來的行程）+ 當月 + 次月（整體降低對比）。
        // 兩個月格共用較大的列數以對齊上緣與每一列的基線；各自判斷實際所需週數，
        // 整列都是次月日期的多餘列留白不顯示
        let weeks = Some(
            self.weeks_needed(today.year, today.month)
                .max(self.weeks_needed(next_year, next_month)),
        );
        let month_column = |title: UiNode, grid: UiNode| UiNode::VStack {
            gap: 6.0,
            padding: 0.0,
            children: vec![title, grid],
        };
        let mut focus = vec![
            Self::weekday_node(Self::weekday_text(today)),
            Self::day_node(today.day, 44.0),
        ];
        if self.show_events {
            let panel = self.events_panel(today, PANEL_XLARGE);
            if self.spreads_events(today) {
                // 三筆以上：日期、各筆行程與底部日期列之間以等量間隔均分整欄高度
                for row in panel {
                    focus.push(UiNode::Spacer);
                    focus.push(row);
                }
            } else {
                // 一兩筆行程或狀態訊息：緊接在日期下方成一組，不拆散到整欄
                focus.push(UiNode::VStack {
                    gap: 10.0,
                    padding: 0.0,
                    children: panel,
                });
            }
        }
        focus.push(UiNode::Spacer);
        focus.push(UiNode::caption(self.year_month_line(today), 11.0, true));
        UiNode::HStack {
            gap: XLARGE_COLUMN_GAP,
            padding: 16.0,
            children: vec![
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: focus,
                },
                month_column(
                    Self::month_title(month_name(today.month), false),
                    self.build_month_grid(
                        today.year,
                        today.month,
                        today.day,
                        12.0,
                        GridTone::WithAdjacent,
                        weeks,
                    ),
                ),
                month_column(
                    Self::month_title(month_name(next_month), true),
                    self.build_month_grid(next_year, next_month, 0, 12.0, GridTone::Dimmed, weeks),
                ),
            ],
        }
    }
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
        if self.show_events {
            if self.last_sync_ms == 0 {
                // 初始化時已要求過同步：從第一次喚醒起算下一輪
                self.last_sync_ms = timestamp_ms;
            } else if timestamp_ms.saturating_sub(self.last_sync_ms) >= RESYNC_INTERVAL_MS {
                self.request_sync();
            }
        }
        let today = self.today_at(timestamp_ms);
        let signature = self.signature_at(&today);
        let agenda_changed = self.show_events && signature != self.visible_signature;
        self.visible_signature = signature;
        if today.epoch_day == self.last_epoch_day {
            agenda_changed
        } else {
            self.last_epoch_day = today.epoch_day;
            true
        }
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        let host_action = match action_id {
            "cycle_style" => {
                self.style = match self.style {
                    CalendarStyle::AppleSplit => CalendarStyle::MonthGrid,
                    CalendarStyle::MonthGrid => CalendarStyle::LunarFocus,
                    CalendarStyle::LunarFocus => CalendarStyle::AppleSplit,
                };
                return true;
            }
            "sync_calendar" => {
                self.request_sync();
                return true;
            }
            "connect_google" => "calendar/connect?google",
            "connect_microsoft" => "calendar/connect?microsoft",
            "disconnect_google" => "calendar/disconnect?google",
            "disconnect_microsoft" => "calendar/disconnect?microsoft",
            _ => return false,
        };
        let _ = host_open_uri(&format!("deskkit-action://{host_action}"));
        true
    }

    /// 6x4 的今日焦點欄只佔內容寬度，剩餘寬度由兩個月曆均分。
    ///
    /// 預設三欄會均分剩餘寬度，月曆每格因此過窄（兩位數日期幾乎相連）；
    /// 把左欄的伸展係數設為 0，月曆每格才有足夠的左右留白。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        if ctx.size == WidgetSize::XLarge6x4 {
            let root = flat.first().map(|n| n.id);
            if let Some(focus) = flat.iter_mut().find(|n| n.parent == root && root.is_some()) {
                focus.style.flex_grow = 0.0;
            }
        }
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let ts = if ctx.timestamp_ms > 0 {
            ctx.timestamp_ms
        } else {
            self.last_timestamp_ms
        };
        let today = self.today_at(ts);
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(&today),
            WidgetSize::Medium4x2 => self.render_medium(&today),
            WidgetSize::Large4x4 => self.render_large(&today),
            WidgetSize::XLarge6x4 => self.render_xlarge(&today),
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

        // 當月週末不降階為次要灰；4x2 不顯示非本月日期
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, color, .. }
                if content == "[center] 12" && *color == SemanticColor::Primary
        )));
        // 今日焦點：紅色星期小字 + 大日期
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, color, .. }
                if content == "週三" && *color == SemanticColor::Danger
        )));

        // 6x4 雙月：2027 年 1 月需要 6 週，12 月跟著排 6 週以共用基線（各 7 表頭 + 42 格）
        let xl = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        let xl_flat = cal.on_render(&xl).to_flat_nodes();
        let grid_ids: Vec<u32> = xl_flat
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::Grid { columns: 7 }))
            .map(|n| n.id)
            .collect();
        assert_eq!(grid_ids.len(), 2);
        for gid in grid_ids {
            assert_eq!(xl_flat.iter().filter(|n| n.parent == Some(gid)).count(), 49);
        }
        assert!(xl_flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, color, .. }
                if content == "[center] 30" && *color == SemanticColor::Secondary
        )));
        assert_xlarge_month_grids_trim_and_dim(&xl_flat);
        assert!(
            !xl_flat
                .iter()
                .any(|n| matches!(&n.kind, FlatNodeKind::ProgressBar { .. }))
        );

        // 2026 年 9、10 月都只需要 5 週：不再多出整列都是次月日期的第六列
        // 2026-09-15 09:00 UTC+8
        let september = (days_from_civil(2026, 9, 15) * 86_400 + 3_600) * 1_000;
        let mut xl_sep = xl;
        xl_sep.timestamp_ms = u64::try_from(september).unwrap_or(0);
        let sep_flat = cal.on_render(&xl_sep).to_flat_nodes();
        let sep_grids: Vec<u32> = sep_flat
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::Grid { columns: 7 }))
            .map(|n| n.id)
            .collect();
        assert_eq!(sep_grids.len(), 2);
        for gid in sep_grids {
            assert_eq!(
                sep_flat.iter().filter(|n| n.parent == Some(gid)).count(),
                42
            );
        }
        assert_eq!(cal.weeks_needed(2026, 9), 5);
        assert_eq!(cal.weeks_needed(2026, 12), 5);
        assert_eq!(cal.weeks_needed(2027, 1), 6);
        assert_eq!(cal.weeks_needed(2026, 2), 4);

        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_from_civil(2026, 12, 9), 20_796);
    }

    /// 6x4（2026 年 12 月 + 2027 年 1 月）：12 月只需 5 週，第六列（整列都是 1 月日期）留白；
    /// 次月月格整體降低對比（月份標題與日期皆為次要色），且不列前後月份日期。
    fn assert_xlarge_month_grids_trim_and_dim(xl_flat: &[deskkit_sdk::FlatUiNode]) {
        let grid_ids: Vec<u32> = xl_flat
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::Grid { columns: 7 }))
            .map(|n| n.id)
            .collect();
        let cells = |gid: u32| -> Vec<(&str, SemanticColor)> {
            xl_flat
                .iter()
                .filter(|n| n.parent == Some(gid))
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::Text { content, color, .. } => Some((content.as_str(), *color)),
                    _ => None,
                })
                .collect()
        };
        let current = cells(grid_ids[0]);
        // 12 月最後一週補到 1/2，其後的第六列七格全部留白
        assert_eq!(current[7 + 33], ("[center] 1", SemanticColor::Secondary));
        assert_eq!(current[7 + 34], ("[center] 2", SemanticColor::Secondary));
        assert!(
            current[7 + 35..]
                .iter()
                .all(|(text, _)| text.trim() == "[center]")
        );
        let next = cells(grid_ids[1]);
        // 1 月 1 日為週五：前五格留白（不列 12 月日期），當月日期皆為次要色
        assert!(
            next[7..12]
                .iter()
                .all(|(text, _)| text.trim() == "[center]")
        );
        assert_eq!(next[12], ("[center] 1", SemanticColor::Secondary));
        assert!(
            next.iter()
                .all(|(_, color)| *color == SemanticColor::Secondary)
        );
        for (title, color) in [
            ("十二月", SemanticColor::Primary),
            ("一月", SemanticColor::Secondary),
        ] {
            assert!(xl_flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::Text { content, size, color: c, .. }
                    if content == title && (*size - 13.0).abs() < 0.01 && *c == color
            )));
        }
    }

    /// 2026-12-09 09:00（UTC+8）
    const TS: u64 = 1_796_778_000_000;
    const EVENTS: &str = "calendar_events_state = v1;tz=480;at=1796778000;st=ok;\
marks=20261201:00000000110000000000010;ev=20261209|1400|1530|g|設計評審|3F 會議室;\
ev=20261210|A||i|繳信用卡費|;ev=20261210|1000|1030|m|牙醫回診|;ev=20261222|A||i|冬至|";

    fn texts(cal: &CalendarWidget, size: WidgetSize) -> Vec<(String, SemanticColor)> {
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        cal.on_render(&ctx)
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Text { content, color, .. } => Some((content, color)),
                _ => None,
            })
            .collect()
    }

    fn has(texts: &[(String, SemanticColor)], needle: &str) -> bool {
        texts.iter().any(|(content, _)| content == needle)
    }

    fn with_events() -> CalendarWidget {
        let mut cal = CalendarWidget::default();
        assert!(
            cal.on_init("show_events = true\nics_url = https://example.com/a.ics")
                .is_ok()
        );
        assert!(cal.on_wakeup(TS));
        assert!(cal.on_config_changed(EVENTS).is_ok());
        cal
    }

    #[test]
    fn medium_switches_to_agenda_when_events_are_near() {
        let cal = with_events();
        let medium = texts(&cal, WidgetSize::Medium4x2);
        // 右欄改為行程清單：彩色直條 + 標題 + 時間／地點；月曆格不再出現
        assert!(has(&medium, "設計評審"));
        assert!(has(&medium, "14:00–15:30  ·  3F 會議室"));
        assert!(has(&medium, "明天"));
        assert!(has(&medium, "明天 10:00–10:30"));
        assert!(!has(&medium, "冬至"));
        assert!(!has(&medium, "[today] 9"));
        let bars: Vec<SemanticColor> = medium
            .iter()
            .filter(|(content, _)| content == "[bar]")
            .map(|(_, color)| *color)
            .collect();
        assert_eq!(
            bars,
            vec![
                SemanticColor::Accent,
                SemanticColor::Warning,
                SemanticColor::Success
            ]
        );
        // 其他樣式不受影響
        let mut grid = with_events();
        assert!(grid.on_config_changed("display_style = month_grid").is_ok());
        assert!(has(&texts(&grid, WidgetSize::Medium4x2), "[today] 9"));
    }

    #[test]
    fn medium_keeps_month_grid_without_near_events() {
        let mut cal = CalendarWidget::default();
        assert!(cal.on_init("show_events = true").is_ok());
        assert!(cal.on_wakeup(TS));
        assert!(
            cal.on_config_changed(
                "calendar_events_state = v1;tz=480;st=ok;marks=20261201:0;ev=20261222|A||i|冬至|"
            )
            .is_ok()
        );
        let medium = texts(&cal, WidgetSize::Medium4x2);
        assert!(has(&medium, "[today] 9"));
        assert!(!has(&medium, "冬至"));
    }

    #[test]
    fn large_sizes_list_upcoming_events_and_mark_days() {
        let cal = with_events();
        let large = texts(&cal, WidgetSize::Large4x4);
        assert!(has(&large, "設計評審"));
        assert!(has(&large, "14:00–15:30"));
        // 4x4 最多一筆行程，位於大日期下方獨立一行（與日期不同列）
        let large_ctx = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        let large_flat = cal.on_render(&large_ctx).to_flat_nodes();
        let is_text = |n: &&deskkit_sdk::FlatUiNode, text: &str| {
            matches!(
                &n.kind,
                FlatNodeKind::Text { content, .. } if content == text
            )
        };
        let day = large_flat.iter().find(|n| is_text(n, "9")).unwrap();
        let event = large_flat.iter().find(|n| is_text(n, "設計評審")).unwrap();
        assert_ne!(event.parent, day.parent);
        // 今日焦點、行程列、月曆是根直欄的三段，段與段之間留白（行程列上下都有空隙）
        let sections: Vec<&FlatNodeKind> = large_flat
            .iter()
            .filter(|n| n.parent == Some(0))
            .map(|n| &n.kind)
            .collect();
        assert!(matches!(
            sections.as_slice(),
            [
                FlatNodeKind::HStack,
                FlatNodeKind::HStack,
                FlatNodeKind::Grid { columns: 7 }
            ]
        ));
        assert!((large_flat[0].style.gap - LARGE_SECTION_GAP).abs() < 0.01);
        assert!(event.id > day.id);
        assert!(!has(&large, "繳信用卡費"));
        assert!(!has(&large, "牙醫回診"));
        // 有行程的日期加小圓點；今天維持紅圓徽章
        assert!(has(&large, "[dot] 10"));
        assert!(has(&large, "[dot] 22"));
        assert!(has(&large, "[today] 9"));
        assert!(has(&large, "[center] 11"));

        let xl = texts(&cal, WidgetSize::XLarge6x4);
        for title in ["設計評審", "繳信用卡費", "牙醫回診", "冬至"] {
            assert!(has(&xl, title), "{title}");
        }
        assert!(has(&xl, "12/22 週二"));
        // 左欄底部的年、月與農曆併成一行（不再是貼底的兩行）
        assert!(has(&xl, "2026 年 12 月  ·  冬月初一"));
        assert!(!has(&xl, "2026 年"));
        // 四筆行程與上方日期、下方日期列之間各有一個等量的彈性間隔
        let ctx = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        let spacers = cal
            .on_render(&ctx)
            .to_flat_nodes()
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::Spacer))
            .count();
        assert_eq!(spacers, 5);
        // 今日焦點欄只佔內容寬度，剩餘寬度由兩個月曆均分
        let xl_flat = cal.on_render_flat(&ctx);
        let columns: Vec<f32> = xl_flat
            .iter()
            .filter(|n| n.parent == Some(0))
            .map(|n| n.style.flex_grow)
            .collect();
        assert_eq!(columns.len(), 3);
        assert!(columns[0].abs() < f32::EPSILON);
        assert!(columns[1] > 0.5 && columns[2] > 0.5);
        // 2x2 不顯示行程
        assert!(!has(&texts(&cal, WidgetSize::Small2x2), "設計評審"));
    }

    #[test]
    fn shows_short_placeholder_and_respects_toggle() {
        let mut cal = CalendarWidget::default();
        assert!(cal.on_init("show_events = true").is_ok());
        assert!(cal.on_wakeup(TS));
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            assert!(has(&texts(&cal, size), "沒有行程"));
        }
        assert!(
            cal.on_config_changed("calendar_events_state = v1;tz=480;st=err;marks=20261201:0")
                .is_ok()
        );
        assert!(has(&texts(&cal, WidgetSize::Large4x4), "無法更新行程"));
        assert!(
            cal.on_config_changed(
                "calendar_events_state = v1;tz=480;st=ok;marks=20261201:0\n\
                 calendar_account_state = v1;g=error;m=none"
            )
            .is_ok()
        );
        assert!(has(&texts(&cal, WidgetSize::Large4x4), "帳號需要重新連結"));

        let mut off = with_events();
        assert!(off.on_config_changed("show_events = false").is_ok());
        for size in [
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let rendered = texts(&off, size);
            assert!(!has(&rendered, "設計評審"));
            assert!(!has(&rendered, "沒有行程"));
            assert!(!rendered.iter().any(|(c, _)| c.starts_with("[dot]")));
        }
    }

    #[test]
    fn status_message_is_transient_and_events_expire() {
        let mut cal = with_events();
        assert!(
            cal.on_config_changed(
                "calendar_account_state = v1;g=pending;m=none;at=1796778000;msg=請在瀏覽器完成 Google 授權"
            )
            .is_ok()
        );
        for size in [WidgetSize::XLarge6x4, WidgetSize::Large4x4] {
            assert!(has(&texts(&cal, size), "請在瀏覽器完成 Google 授權"));
        }
        // 過長的訊息在窄欄折行，不撐寬版面
        let mut wide = with_events();
        assert!(
            wide.on_config_changed(
                "calendar_account_state = v1;g=none;m=none;at=1796778000;msg=授權伺服器拒絕了用戶端設定，請檢查 ID 與密鑰"
            )
            .is_ok()
        );
        let lines = texts(&wide, WidgetSize::XLarge6x4);
        assert!(has(&lines, "授權伺服器拒絕了用戶端設定"));
        assert!(lines.iter().all(|(c, _)| text_units(c) <= 1_400));
        assert!(!has(&texts(&cal, WidgetSize::XLarge6x4), "設計評審"));
        // 訊息出現、過期與行程結束時，喚醒才要求重繪
        assert!(cal.on_wakeup(TS + 60_000));
        assert!(!cal.on_wakeup(TS + 120_000));
        assert!(cal.on_wakeup(TS + 180_000));
        assert!(has(&texts(&cal, WidgetSize::XLarge6x4), "設計評審"));
        assert!(!cal.on_wakeup(TS + 240_000));
        // 15:30 後設計評審已結束
        assert!(cal.on_wakeup(TS + 6 * 3_600_000 + 30 * 60_000));
        assert!(!has(&texts(&cal, WidgetSize::XLarge6x4), "設計評審"));
    }

    #[test]
    fn host_time_zone_overrides_default_offset() {
        let mut cal = CalendarWidget::default();
        assert!(cal.on_init("show_events = true").is_ok());
        // 2026-12-09 01:00 UTC：在 UTC-8 仍是 12 月 8 日
        assert!(
            cal.on_config_changed("calendar_events_state = v1;tz=-480;st=none;marks=20261201:0")
                .is_ok()
        );
        assert!(cal.on_wakeup(TS));
        assert!(has(&texts(&cal, WidgetSize::Small2x2), "8"));
    }

    #[test]
    fn manifest_actions_map_to_host_actions() {
        let mut cal = CalendarWidget::default();
        for action in [
            "cycle_style",
            "sync_calendar",
            "connect_google",
            "connect_microsoft",
            "disconnect_google",
            "disconnect_microsoft",
        ] {
            assert!(cal.on_action(action), "{action}");
        }
        assert!(!cal.on_action("connect_yahoo"));
    }
    #[test]
    fn long_titles_are_cut_to_the_layout_budget() {
        let mut cal = CalendarWidget::default();
        assert!(cal.on_init("show_events = true").is_ok());
        assert!(cal.on_wakeup(TS));
        let long_title = "非常".repeat(30);
        let wire = format!(
            "calendar_events_state = v1;tz=480;st=ok;marks=20261201:0;\
             ev=20261209|1400|1530|g|{long_title}|{long_title}"
        );
        assert!(cal.on_config_changed(&wire).is_ok());
        for (size, title_budget) in [
            (WidgetSize::Medium4x2, PANEL_MEDIUM.title_units),
            (WidgetSize::Large4x4, PANEL_LARGE.title_units),
            (WidgetSize::XLarge6x4, PANEL_XLARGE.title_units),
        ] {
            let rendered = texts(&cal, size);
            let (title, _) = rendered
                .iter()
                .find(|(content, _)| content.starts_with("非常"))
                .unwrap();
            assert!(title.ends_with('…'), "{size:?}");
            assert!(text_units(title) <= title_budget, "{size:?}");
            assert!(!has(&rendered, &long_title));
            assert!(rendered.iter().all(|(c, _)| text_units(c) <= 1_900));
        }
    }
}
