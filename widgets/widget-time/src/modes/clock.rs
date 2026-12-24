//! 時鐘與農曆模式：本地時間、世界時鐘、農曆與類比表盤。
//!
//! 關閉秒數時每個整分才喚醒一次；開啟秒數或使用有秒針的風格時每秒更新。

mod large;

use std::cell::RefCell;
use std::fmt::Write as _;

use deskkit_sdk::time::{
    LocalDateTime, civil_from_days, config_pairs, days_from_civil, weekday_from_days,
};
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_PADDING_SLIM_DIP, ConfigMemory, FONT_BODY_MIN_DIP,
    FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize,
};

use crate::lunar::{format_lunar_date, format_lunar_short, lunar_from_epoch_day};
use crate::shared::{
    Env, MINUTE_MS, baseline_pad, caption, card, card_row, centered, centered_caption,
    centered_row, flexible_text, hstack, is_on, middle_column, slim_card, text, title, vstack,
    weekday_text,
};

/// 日光節約時間規則（宿主只給本地時區偏移，其他城市由時間戳自行推算）。
#[derive(Debug, Clone, Copy)]
enum DstRule {
    /// 美國：3 月第二個週日 02:00 本地 → 11 月第一個週日 02:00 本地。
    Us,
    /// 英國：3 月最後一個週日 01:00 UTC → 10 月最後一個週日 01:00 UTC。
    Uk,
    /// 澳洲東南部：10 月第一個週日 → 隔年 4 月第一個週日（雪梨當地 02:00／03:00）。
    Au,
}

/// 城市時區（相對 UTC 的標準時間偏移分鐘）。
#[derive(Debug, Clone, Copy)]
struct City {
    label: &'static str,
    offset_minutes: i32,
    dst: Option<DstRule>,
    /// 緯度與經度（推算日出日落，決定白天或夜晚的圖示）
    place: (f64, f64),
}

const fn city(
    label: &'static str,
    offset_minutes: i32,
    dst: Option<DstRule>,
    place: (f64, f64),
) -> City {
    City {
        label,
        offset_minutes,
        dst,
        place,
    }
}

const CITIES: [City; 6] = [
    city("台北", 480, None, (25.04, 121.56)),
    city("東京", 540, None, (35.68, 139.69)),
    city("新加坡", 480, None, (1.35, 103.82)),
    city("倫敦", 0, Some(DstRule::Uk), (51.51, -0.13)),
    city("紐約", -300, Some(DstRule::Us), (40.71, -74.01)),
    city("舊金山", -480, Some(DstRule::Us), (37.77, -122.42)),
];

/// 4×4 與 6×4 另外列出的城市。
const MORE_CITIES: [City; 6] = [
    city("雪梨", 600, Some(DstRule::Au), (-33.87, 151.21)),
    // 歐盟與英國在同一刻切換日光節約時間
    city("巴黎", 60, Some(DstRule::Uk), (48.86, 2.35)),
    city("杜拜", 240, None, (25.20, 55.27)),
    city("新德里", 330, None, (28.61, 77.21)),
    city("芝加哥", -360, Some(DstRule::Us), (41.88, -87.63)),
    city("檀香山", -600, None, (21.31, -157.86)),
];

/// 2×2 與 4×2 世界時鐘只放得下三座城市。
const COMPACT_CITIES: [City; 3] = [CITIES[0], CITIES[1], CITIES[5]];

/// 可被卡片動作改變的設定鍵（見 [`ConfigMemory`]）。
const ACTION_MIRRORED_KEYS: &[&str] = &["clock_display_style", "use_24h"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Classic,
    WorldClock,
    MinimalGiant,
    EditorialLunar,
    AnalogFull,
    AnalogHands,
    Digits,
}

/// 風格與設定值，依輪替順序排列。
const STYLES: [(&str, Style); 7] = [
    ("classic", Style::Classic),
    ("world_clock", Style::WorldClock),
    ("minimal_giant", Style::MinimalGiant),
    ("editorial_lunar", Style::EditorialLunar),
    ("analog_full", Style::AnalogFull),
    ("analog_hands", Style::AnalogHands),
    ("digits", Style::Digits),
];

/// 大字下方光學補償空白的字級比例：抵銷數字上方行距造成的視覺重心偏低。
const OPTICAL_PAD_RATIO: f32 = 0.10;
/// 補償空白行高下限為 14 DIP，字級低於此值時補償反而過頭。
const OPTICAL_PAD_MIN_HERO_DIP: f32 = 55.0;

/// 時鐘模式的狀態。
#[derive(Debug)]
pub(crate) struct Clock {
    memory: ConfigMemory,
    use_24h: bool,
    show_seconds: bool,
    show_lunar: bool,
    style: Style,
    last_tick: Option<u64>,
    /// 今天的曆書區塊（大尺寸）
    almanac: RefCell<DayCache>,
}

/// 一天只會變一次的區塊：節日、節氣與農曆要逐日推算，顯示秒數時不能每秒重算。
///
/// 換日（含時區改變造成的）整份作廢；其餘會影響內容的設定各有自己的欄位。
#[derive(Debug, Default)]
struct DayCache {
    day: Option<i64>,
    /// 目前的節氣
    term: Option<Option<&'static str>>,
    /// 接下來的節氣與節日，共 [`large::MAX_OCCASIONS`] 行
    occasions: Option<Vec<UiNode>>,
    /// 接下來七天，`[沒有小字, 有小字]`
    week: [Option<UiNode>; 2],
    /// 帶農曆的整個月
    month: Option<UiNode>,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            memory: ConfigMemory::default(),
            use_24h: true,
            show_seconds: false,
            show_lunar: true,
            style: Style::Classic,
            last_tick: None,
            almanac: RefCell::default(),
        }
    }
}

impl Clock {
    pub(crate) fn configure(&mut self, config: &str) {
        let config = self.memory.changed_only(config, ACTION_MIRRORED_KEYS);
        for (key, value) in config_pairs(&config) {
            match key {
                "use_24h" => self.use_24h = is_on(value),
                "show_seconds" => self.show_seconds = is_on(value),
                "clock_show_lunar" => self.show_lunar = is_on(value),
                "clock_display_style" => {
                    self.style = STYLES
                        .iter()
                        .find(|(name, _)| *name == value)
                        .map_or(Style::Classic, |(_, style)| *style);
                }
                _ => {}
            }
        }
    }

    /// 畫面是否每秒都會變：開啟秒數，或類比風格（秒針恆常顯示、分針隨秒平滑移動）。
    pub(crate) const fn ticks_every_second(&self) -> bool {
        self.show_seconds || matches!(self.style, Style::AnalogFull | Style::AnalogHands)
    }

    pub(crate) fn wakeup(&mut self, env: Env) -> bool {
        let unit = if self.ticks_every_second() {
            1_000
        } else {
            MINUTE_MS
        };
        // 以毫秒記住刻度起點：切換秒數時兩種單位不會混淆
        let tick = Some(env.now_ms / unit * unit);
        let changed = self.last_tick != tick;
        self.last_tick = tick;
        changed
    }

    pub(crate) fn action(&mut self, action_id: &str) -> bool {
        match action_id {
            "toggle_24h" => self.use_24h = !self.use_24h,
            "cycle_clock_style" => {
                let index = STYLES
                    .iter()
                    .position(|(_, style)| *style == self.style)
                    .unwrap_or(0);
                self.style = STYLES[(index + 1) % STYLES.len()].1;
            }
            _ => return false,
        }
        true
    }

    /// 某時區的 `(時間, AM/PM)`；24 小時制時後者為 `None`。
    fn format_time(
        &self,
        now_ms: u64,
        offset_minutes: i32,
        seconds: bool,
    ) -> (String, Option<&'static str>) {
        let at = LocalDateTime::from_unix_ms(now_ms, offset_minutes);
        let (hour, suffix) = if self.use_24h {
            (at.hour, None)
        } else {
            let hour = if at.hour % 12 == 0 { 12 } else { at.hour % 12 };
            (hour, Some(if at.hour >= 12 { "PM" } else { "AM" }))
        };
        let mut time = format!("{hour:02}:{:02}", at.minute);
        if seconds {
            let _ = write!(time, ":{:02}", at.second);
        }
        (time, suffix)
    }

    pub(crate) fn render(&self, size: WidgetSize, env: Env) -> UiNode {
        let face = Face::new(self, size, env);
        if matches!(size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4) {
            return face.large();
        }
        match self.style {
            Style::Classic => face.classic(),
            Style::WorldClock => face.world(),
            Style::MinimalGiant => face.giant(),
            Style::EditorialLunar => face.editorial(),
            Style::AnalogFull => face.analog(),
            // 「指針」刻意只有表盤：小尺寸不加文字
            Style::AnalogHands if size.is_slim() => {
                // 表盤的版面框比圓大一圈：放在橫列裡才會在卡片正中央
                UiNode::HStack {
                    gap: 0.0,
                    padding: CARD_PADDING_SLIM_DIP,
                    children: vec![UiNode::Spacer, slim_dial(env), UiNode::Spacer],
                }
            }
            // 高型放得下兩面：本地與另一個時區
            Style::AnalogHands if size == WidgetSize::Tall2x4 => face.two_faces(),
            Style::AnalogHands => card(0.0, vec![dial(env, true)]),
            Style::Digits => face.digits(),
        }
    }
}

/// 類比表盤：環、刻度與指針由宿主繪製，小工具只提供本地時間分量。
fn dial(env: Env, minimal_face: bool) -> UiNode {
    let now = LocalDateTime::from_unix_ms(env.now_ms, env.offset_minutes);
    let part = |value: u32| u8::try_from(value).unwrap_or(0);
    UiNode::AnalogClock {
        hour: part(now.hour),
        minute: part(now.minute),
        second: part(now.second),
        show_seconds: true,
        minimal_face,
    }
}

/// `1×2` 與 `2×1` 的表盤直徑 (DIP)。
const SLIM_DIAL_DIP: f32 = 52.0;

/// 窄卡的小表盤：1 到 12 的數字在這個大小讀不清楚，只留外環與指針。
fn slim_dial(env: Env) -> UiNode {
    dial(env, true).with_width(SLIM_DIAL_DIP)
}

/// 一次渲染所需的文字與時間。
struct Face<'a> {
    clock: &'a Clock,
    size: WidgetSize,
    env: Env,
    time: String,
    suffix: Option<&'static str>,
    /// `12/09 週三`
    short_date: String,
    /// `12/09`
    month_day: String,
    /// `2026 年 12 月 09 日`
    long_date: String,
    weekday: &'static str,
    /// `冬月初一`（關閉農曆時為 `None`）
    lunar_short: Option<String>,
    /// `丙午馬年 冬月初一`（與設定無關；農曆風格一律顯示）
    lunar_full: Option<String>,
    local_label: &'static str,
}

impl<'a> Face<'a> {
    fn new(clock: &'a Clock, size: WidgetSize, env: Env) -> Self {
        let now = LocalDateTime::from_unix_ms(env.now_ms, env.offset_minutes);
        let (time, suffix) = clock.format_time(env.now_ms, env.offset_minutes, clock.show_seconds);
        let weekday = weekday_text(now.epoch_day);
        let lunar = lunar_from_epoch_day(now.epoch_day);
        Self {
            clock,
            size,
            env,
            time,
            suffix,
            short_date: format!("{:02}/{:02} {weekday}", now.month, now.day),
            month_day: format!("{:02}/{:02}", now.month, now.day),
            long_date: format!("{} 年 {:02} 月 {:02} 日", now.year, now.month, now.day),
            weekday,
            lunar_short: lunar.filter(|_| clock.show_lunar).map(format_lunar_short),
            lunar_full: lunar.map(format_lunar_date),
            local_label: CITIES
                .iter()
                .find(|c| city_offset_at(c, env.now_ms) == env.offset_minutes)
                .map_or("本地", |c| c.label),
        }
    }

    fn shown_lunar_full(&self) -> Option<&str> {
        self.lunar_full.as_deref().filter(|_| self.clock.show_lunar)
    }

    /// 完整日期一行：`2026 年 12 月 09 日 · 週三`（＋干支農曆）。
    fn long_footnote(&self) -> String {
        let date = format!("{} · {}", self.long_date, self.weekday);
        self.shown_lunar_full()
            .map_or_else(|| date.clone(), |lunar| format!("{date} · {lunar}"))
    }

    /// 與本地不同時區的城市（同時區者不重複列出）。
    fn remote_cities(&self) -> impl Iterator<Item = &'static City> + '_ {
        CITIES
            .iter()
            .filter(|c| city_offset_at(c, self.env.now_ms) != self.env.offset_minutes)
    }

    // ---- 主時間 ----

    /// 依內容長度（秒數、AM/PM）挑選字級：`(時分, 時分秒, 時分 PM, 時分秒 PM)`。
    const fn pick(&self, sizes: (f32, f32, f32, f32)) -> f32 {
        match (self.clock.show_seconds, self.suffix.is_some()) {
            (false, false) => sizes.0,
            (true, false) => sizes.1,
            (false, true) => sizes.2,
            (true, true) => sizes.3,
        }
    }

    /// 「大字」的主時間字級：上下各有一行文字（96 為引擎字級上限）。
    const fn giant_size(&self) -> f32 {
        self.pick(match self.size {
            WidgetSize::Medium4x2 => (68.0, 66.0, 68.0, 58.0),
            WidgetSize::Large4x4 => (64.0, 60.0, 60.0, 50.0),
            WidgetSize::XLarge6x4 => (80.0, 66.0, 72.0, 54.0),
            WidgetSize::Short2x1 => (38.0, 31.0, 33.0, 24.0),
            // 直立排列的尺寸不使用這個字級
            WidgetSize::Small2x2 | WidgetSize::Narrow1x2 | WidgetSize::Tall2x4 => {
                (44.0, 30.0, 34.0, 24.0)
            }
        })
    }

    /// 「只有數字」的字級：卡片上沒有別的字，4×2 可以用到整個高度。
    const fn digits_size(&self) -> f32 {
        match self.size {
            WidgetSize::Medium4x2 => self.pick((96.0, 68.0, 84.0, 58.0)),
            _ => self.giant_size(),
        }
    }

    fn hero_parts(&self, size: f32) -> Vec<UiNode> {
        // 細筆畫是「極簡大字」與「純數字」的特色；其餘風格用標準字重，遠看才清楚
        let thin = matches!(self.clock.style, Style::MinimalGiant | Style::Digits);
        let weight = if thin && size >= 64.0 { 300 } else { 400 };
        let mut parts = vec![text(&*self.time, size, weight, SemanticColor::Primary)];
        parts.extend(self.suffix.map(|suffix| {
            let suffix_size = (size * 0.34).max(FONT_CAPTION_MIN_DIP);
            // 橫列只能垂直置中：上方墊空白把 AM/PM 推到數字的基線；固定欄寬讓置中版面不偏移
            vstack(
                0.0,
                vec![
                    UiNode::caption("", baseline_pad(size, suffix_size), false),
                    text(suffix, suffix_size, 500, SemanticColor::Secondary),
                ],
            )
            .with_width(suffix_size * 1.75)
        }));
        parts
    }

    /// 直立排列的時間：時、分（、秒）各一行，置中。`sizes` 為 `(時分, 時分秒)` 的字級。
    fn stacked(&self, sizes: (f32, f32)) -> Vec<UiNode> {
        let size = if self.clock.show_seconds {
            sizes.1
        } else {
            sizes.0
        };
        let thin = matches!(self.clock.style, Style::MinimalGiant | Style::Digits);
        let weight = if thin && size >= 64.0 { 300 } else { 400 };
        self.time
            .split(':')
            .enumerate()
            .map(|(line, part)| {
                // 秒數一直在變：用次要色，時與分才是主角
                let color = if line == 2 {
                    SemanticColor::Secondary
                } else {
                    SemanticColor::Primary
                };
                text(format!("[center]{part}"), size, weight, color)
            })
            .collect()
    }

    /// 窄卡的 AM/PM 一行（24 小時制時沒有）。
    fn suffix_line(&self) -> Option<UiNode> {
        self.suffix.map(centered_caption)
    }

    fn hero(&self, size: f32) -> UiNode {
        let mut parts = self.hero_parts(size);
        parts.push(UiNode::Spacer);
        hstack(6.0, parts)
    }

    // ---- 城市 ----

    fn city_time(&self, city: &City) -> String {
        let offset = city_offset_at(city, self.env.now_ms);
        match self.clock.format_time(self.env.now_ms, offset, false) {
            (time, Some(suffix)) => format!("{time} {suffix}"),
            (time, None) => time,
        }
    }

    /// 城市相對本地是「昨天」或「明天」。
    fn day_word(&self, city: &City) -> Option<&'static str> {
        relative_day_word(
            self.env.now_ms,
            self.env.offset_minutes,
            city_offset_at(city, self.env.now_ms),
        )
    }

    /// 與本地的時差；不同日時加上「昨天／明天」（窄卡只寫「昨天／明天」）。
    fn city_diff(&self, city: &City) -> String {
        let remote = city_offset_at(city, self.env.now_ms);
        let hours = if remote == self.env.offset_minutes {
            if city.label == self.local_label {
                "本地時間".to_string()
            } else {
                "時間相同".to_string()
            }
        } else {
            let diff = remote - self.env.offset_minutes;
            let sign = if diff > 0 { '+' } else { '−' };
            let half = if diff.abs() % 60 == 30 { ".5" } else { "" };
            format!("{sign}{}{half} 小時", diff.abs() / 60)
        };
        // 窄欄放不下兩者：時間已經寫在旁邊，「昨天／明天」比時差重要
        let narrow = match self.size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => true,
            WidgetSize::Medium4x2 => self.suffix.is_some(),
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => false,
        };
        match self.day_word(city) {
            Some(day) if narrow => day.to_string(),
            Some(day) => format!("{day} · {hours}"),
            None => hours,
        }
    }

    /// 條列：左為城市與時差，右為時間。
    fn city_row(&self, city: &City, time_size: f32) -> UiNode {
        hstack(
            CARD_GAP_COMPACT_DIP,
            vec![
                vstack(0.0, vec![city_name(city), caption(self.city_diff(city))]),
                text(self.city_time(city), time_size, 400, SemanticColor::Primary),
            ],
        )
    }

    /// 直式：城市、時間、時差（橫向並排，各欄等寬）。
    fn city_card(&self, city: &City, time_size: f32) -> UiNode {
        vstack(
            0.0,
            vec![
                city_name(city),
                text(self.city_time(city), time_size, 400, SemanticColor::Primary),
                caption(self.city_diff(city)),
            ],
        )
        .with_flex_share(1.0)
    }

    fn city_cards(&self, cities: &[City], time_size: f32) -> UiNode {
        hstack(
            12.0,
            cities
                .iter()
                .map(|c| self.city_card(c, time_size))
                .collect(),
        )
    }

    // ---- 風格 ----

    fn classic(&self) -> UiNode {
        match self.size {
            WidgetSize::Narrow1x2 => self.narrow_digits(
                Some(centered_caption(self.local_label)),
                (30.0, 24.0),
                &[&self.month_day, self.weekday],
            ),
            WidgetSize::Short2x1 => self.classic_short(),
            WidgetSize::Tall2x4 => self.classic_tall(),
            WidgetSize::Small2x2 => {
                let mut children = vec![
                    title(self.local_label),
                    UiNode::Spacer,
                    self.hero(self.pick((46.0, 30.0, 36.0, 24.0))),
                    UiNode::Spacer,
                    caption(&*self.short_date),
                ];
                children.extend(self.lunar_short.as_deref().map(caption));
                card(0.0, children)
            }
            WidgetSize::Medium4x2 => {
                let mut left = vec![
                    title(self.local_label),
                    self.hero(self.pick((48.0, 34.0, 44.0, 28.0))),
                    UiNode::Spacer,
                    caption(&*self.short_date),
                ];
                left.extend(self.lunar_short.as_deref().map(caption));
                let time_size = if self.clock.use_24h { 18.0 } else { 16.0 };
                let mut right = Vec::with_capacity(5);
                for city in self.remote_cities().take(3) {
                    if !right.is_empty() {
                        right.push(UiNode::Spacer);
                    }
                    right.push(self.city_row(city, time_size));
                }
                card_row(
                    16.0,
                    vec![
                        vstack(0.0, left).with_width(142.0),
                        vstack(0.0, right).with_flex_share(1.0),
                    ],
                )
            }
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => self.large(),
        }
    }

    /// 1×2：選用的第一行、直立的時間，最後是放得下的說明。
    ///
    /// 12 小時制以 AM/PM 取代第一行；顯示秒數時多一行數字，說明只留第一行。
    fn narrow_digits(&self, heading: Option<UiNode>, sizes: (f32, f32), notes: &[&str]) -> UiNode {
        let mut children = Vec::with_capacity(8);
        children.extend(self.suffix_line().or(heading));
        children.push(UiNode::Spacer);
        children.extend(self.stacked(sizes));
        children.push(UiNode::Spacer);
        let shown = if self.clock.show_seconds {
            1
        } else {
            notes.len()
        };
        children.extend(notes.iter().take(shown).map(|note| centered_caption(note)));
        slim_card(0.0, children)
    }

    /// 2×1：左為時間，右為星期與日期（12 小時制時改為 AM/PM 與星期）。
    fn classic_short(&self) -> UiNode {
        let size = if self.clock.show_seconds { 23.0 } else { 34.0 };
        let (first, second) = match self.suffix {
            Some(suffix) => (suffix, self.weekday),
            None => (self.weekday, &*self.month_day),
        };
        UiNode::HStack {
            gap: 8.0,
            padding: CARD_PADDING_SLIM_DIP,
            children: vec![
                text(&*self.time, size, 400, SemanticColor::Primary),
                UiNode::Spacer,
                vstack(
                    0.0,
                    vec![
                        text(first, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary),
                        caption(second),
                    ],
                ),
            ],
        }
    }

    /// 2×4：上為本地時間與日期，下為其他城市。
    fn classic_tall(&self) -> UiNode {
        let mut top = vec![
            title(self.local_label),
            self.hero(self.pick((46.0, 30.0, 36.0, 24.0))),
            caption(&*self.short_date),
        ];
        top.extend(self.lunar_short.as_deref().map(caption));
        let mut children = vec![vstack(0.0, top), UiNode::Spacer, UiNode::divider()];
        for city in self.remote_cities().take(4) {
            children.push(UiNode::Spacer);
            children.push(self.city_row(city, self.narrow_time_size()));
        }
        card(0.0, children)
    }

    /// 128 DIP 寬的城市列裡，時間的字級。
    const fn narrow_time_size(&self) -> f32 {
        if self.clock.use_24h { 18.0 } else { 14.0 }
    }

    /// 1×2 世界時鐘的一塊：城市、時間、與本地的時差（12 小時制時為 AM/PM）。
    fn narrow_city(&self, city: &City) -> UiNode {
        let offset = city_offset_at(city, self.env.now_ms);
        let (time, suffix) = self.clock.format_time(self.env.now_ms, offset, false);
        let below = match (suffix, self.day_word(city)) {
            (Some(suffix), Some(day)) => format!("{day} {suffix}"),
            (Some(suffix), None) => suffix.to_string(),
            (None, _) => self.city_diff(city),
        };
        vstack(
            0.0,
            vec![
                centered(
                    city.label,
                    FONT_SECONDARY_MIN_DIP,
                    600,
                    SemanticColor::Primary,
                ),
                text(format!("[center]{time}"), 18.0, 500, SemanticColor::Primary),
                centered(&below, FONT_CAPTION_MIN_DIP, 500, SemanticColor::Secondary),
            ],
        )
    }

    /// 2×1 世界時鐘的一列：城市、（不同日時）昨天／明天、時間。
    fn short_city(&self, city: &City) -> UiNode {
        let size = if self.clock.use_24h { 17.0 } else { 14.0 };
        let mut row = vec![city_name(city)];
        row.extend(self.day_word(city).map(caption));
        row.push(UiNode::Spacer);
        row.push(text(
            self.city_time(city),
            size,
            500,
            SemanticColor::Primary,
        ));
        hstack(5.0, row)
    }

    fn world(&self) -> UiNode {
        let twelve = !self.clock.use_24h;
        match self.size {
            // 放得下兩座：本地時間不必重複，留給另外兩個時區
            WidgetSize::Narrow1x2 => slim_card(
                0.0,
                vec![
                    self.narrow_city(&COMPACT_CITIES[1]),
                    UiNode::Spacer,
                    self.narrow_city(&COMPACT_CITIES[2]),
                ],
            ),
            WidgetSize::Short2x1 => slim_card(
                2.0,
                COMPACT_CITIES[1..]
                    .iter()
                    .map(|city| self.short_city(city))
                    .collect(),
            ),
            WidgetSize::Tall2x4 => {
                let mut rows = Vec::with_capacity(11);
                for city in &CITIES {
                    if !rows.is_empty() {
                        rows.push(UiNode::Spacer);
                    }
                    rows.push(self.city_row(city, self.narrow_time_size()));
                }
                card(0.0, rows)
            }
            WidgetSize::Small2x2 => {
                let size = self.narrow_time_size();
                let mut rows = Vec::with_capacity(5);
                for city in &COMPACT_CITIES {
                    if !rows.is_empty() {
                        rows.push(UiNode::Spacer);
                    }
                    rows.push(self.city_row(city, size));
                }
                card(0.0, rows)
            }
            WidgetSize::Medium4x2 => card(
                0.0,
                vec![
                    self.city_cards(&COMPACT_CITIES, if twelve { 19.0 } else { 32.0 }),
                    UiNode::Spacer,
                    caption(self.long_footnote()),
                ],
            ),
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => self.large(),
        }
    }

    fn giant(&self) -> UiNode {
        match self.size {
            WidgetSize::Narrow1x2 => {
                return self.narrow_digits(
                    None,
                    if self.suffix.is_some() {
                        (36.0, 26.0)
                    } else {
                        (42.0, 30.0)
                    },
                    &[&self.month_day],
                );
            }
            // 一行的高度只放得下時間
            WidgetSize::Short2x1 => return self.digits(),
            WidgetSize::Tall2x4 => {
                let mut children = vec![
                    title(self.suffix.map_or_else(
                        || format!("[center]{}", self.local_label),
                        |suffix| format!("[center]{} · {suffix}", self.local_label),
                    )),
                    UiNode::Spacer,
                ];
                children.extend(self.stacked((86.0, 60.0)));
                children.push(UiNode::Spacer);
                children.push(caption(format!("[center]{}", self.short_date)));
                children.extend(
                    self.lunar_short
                        .as_deref()
                        .map(|lunar| caption(format!("[center]{lunar}"))),
                );
                return card(0.0, children);
            }
            _ => {}
        }
        // 橫式的時間填不滿卡寬：三行都置中，兩側留白才平均
        if self.size != WidgetSize::Small2x2 {
            let mut row = vec![UiNode::Spacer];
            row.extend(self.hero_parts(self.giant_size()));
            row.push(UiNode::Spacer);
            return card(
                0.0,
                vec![
                    title(format!("[center]{}", self.local_label)),
                    UiNode::Spacer,
                    hstack(6.0, row),
                    UiNode::Spacer,
                    caption(format!("[center]{}", self.long_footnote())),
                ],
            );
        }
        let mut children = vec![
            title(self.local_label),
            UiNode::Spacer,
            self.hero(self.giant_size()),
            UiNode::Spacer,
        ];
        children.push(caption(&*self.short_date));
        children.extend(self.lunar_short.as_deref().map(caption));
        card(0.0, children)
    }

    /// 農曆日 `冬月十六`；超出農曆表範圍（2101 年之後）時為 `None`。
    fn lunar_day(&self) -> Option<&str> {
        let full = self.lunar_full.as_deref()?;
        Some(full.split_once(' ').map_or(full, |(_, day)| day))
    }

    fn editorial_narrow(&self) -> UiNode {
        let heading = self.lunar_day().map_or_else(
            || centered_caption(self.local_label),
            |day| {
                vstack(
                    0.0,
                    vec![
                        centered_row(0.0, vec![text("[moon]", 16.0, 500, SemanticColor::Primary)]),
                        centered(day, FONT_SECONDARY_MIN_DIP, 600, SemanticColor::Primary),
                    ],
                )
            },
        );
        let mut children = vec![heading, UiNode::Spacer];
        children.extend(self.stacked((29.0, 21.0)));
        children.push(UiNode::Spacer);
        children.push(centered_caption(self.suffix.unwrap_or(self.weekday)));
        slim_card(0.0, children)
    }

    fn editorial_short(&self) -> UiNode {
        let below = self.lunar_day().map_or_else(
            || self.short_date.clone(),
            |day| format!("[moon] {day} · {}", self.weekday),
        );
        slim_card(
            0.0,
            vec![
                self.hero(25.0),
                flexible_text(below, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary),
            ],
        )
    }

    /// 2×4：農曆、直立的時間、日期，全部置中。
    fn editorial_tall(&self) -> UiNode {
        let heading = self.lunar_day().map_or_else(
            || self.local_label.to_string(),
            |day| format!("[moon] {day}"),
        );
        let mut top = vec![centered_row(
            0.0,
            vec![text(heading, 17.0, 600, SemanticColor::Primary)],
        )];
        let center = |line: &str| caption(format!("[center]{line}"));
        top.extend(
            self.lunar_full
                .as_deref()
                .and_then(|full| full.split_once(' '))
                .map(|(year, _)| center(year)),
        );
        let mut children = vec![vstack(2.0, top), UiNode::Spacer];
        children.extend(self.stacked((72.0, 52.0)));
        children.push(UiNode::Spacer);
        children.push(center(&self.long_date));
        children.push(center(&self.suffix.map_or_else(
            || self.weekday.to_string(),
            |suffix| format!("{} · {suffix}", self.weekday),
        )));
        card(0.0, children)
    }

    fn editorial(&self) -> UiNode {
        match self.size {
            WidgetSize::Narrow1x2 => return self.editorial_narrow(),
            WidgetSize::Short2x1 => return self.editorial_short(),
            WidgetSize::Tall2x4 => return self.editorial_tall(),
            _ => {}
        }
        let small = self.size == WidgetSize::Small2x2;
        // 超出農曆表範圍（2101 年之後）時退回城市名稱；2×2 只放得下月日
        let heading = self.lunar_full.as_deref().map_or_else(
            || self.local_label.to_string(),
            |full| {
                let shown = if small {
                    full.split_once(' ').map_or(full, |(_, day)| day)
                } else {
                    full
                };
                format!("[moon] {shown}")
            },
        );
        let heading = flexible_text(heading, 15.0, 600, SemanticColor::Primary);
        let date = if small {
            self.short_date.clone()
        } else {
            format!("{} · {}", self.long_date, self.weekday)
        };
        let size = self.pick(match self.size {
            WidgetSize::Medium4x2 => (56.0, 52.0, 56.0, 48.0),
            _ => (44.0, 30.0, 36.0, 24.0),
        });
        let mut children = vec![heading, UiNode::Spacer, self.hero(size), UiNode::Spacer];
        children.push(caption(date));
        card(0.0, children)
    }

    fn analog_narrow(&self) -> UiNode {
        let mut children = vec![
            slim_dial(self.env),
            UiNode::Spacer,
            centered(self.weekday, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary),
            centered_caption(&self.month_day),
        ];
        children.extend(self.lunar_short.as_deref().map(centered_caption));
        slim_card(0.0, children)
    }

    fn analog_short(&self) -> UiNode {
        let mut right = vec![flexible_text(
            &*self.short_date,
            FONT_BODY_MIN_DIP,
            600,
            SemanticColor::Primary,
        )];
        right.extend(self.lunar_short.as_deref().map(caption));
        UiNode::HStack {
            gap: 12.0,
            padding: CARD_PADDING_SLIM_DIP,
            children: vec![
                slim_dial(self.env),
                middle_column(0.0, right).with_flex_share(1.0),
            ],
        }
    }

    /// 2×4：表盤在上（填滿卡寬），日期與兩座城市在下。
    fn analog_tall(&self) -> UiNode {
        let mut date = vec![flexible_text(
            &*self.short_date,
            17.0,
            600,
            SemanticColor::Primary,
        )];
        date.extend(self.shown_lunar_full().map(caption));
        let mut children = vec![dial(self.env, false), vstack(2.0, date), UiNode::divider()];
        children.extend(
            self.remote_cities()
                .take(2)
                .map(|city| self.city_row(city, self.narrow_time_size())),
        );
        card(12.0, children)
    }

    /// 圓形時鐘：正方形尺寸由表盤填滿；橫式尺寸左為表盤，右為日期、農曆與其他城市。
    fn analog(&self) -> UiNode {
        let (dial_width, gap, date_size, cities, time_size) = match self.size {
            WidgetSize::Narrow1x2 => return self.analog_narrow(),
            WidgetSize::Short2x1 => return self.analog_short(),
            WidgetSize::Tall2x4 => return self.analog_tall(),
            WidgetSize::Small2x2 => return card(0.0, vec![dial(self.env, false)]),
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => return self.large(),
            WidgetSize::Medium4x2 => (128.0, 20.0, 17.0, 2, 18.0),
        };
        // 右欄較窄：12 小時制的時間多了 AM/PM，字級略縮
        let time_size = if self.clock.use_24h {
            time_size
        } else {
            time_size - 2.0
        };
        let mut right = vec![flexible_text(
            &*self.short_date,
            date_size,
            600,
            SemanticColor::Primary,
        )];
        right.extend(self.shown_lunar_full().map(caption));
        for city in self.remote_cities().take(cities) {
            right.push(UiNode::Spacer);
            right.push(self.city_row(city, time_size));
        }
        card_row(
            gap,
            vec![
                // 兩欄都是直欄時才會撐滿卡高，右欄上下緣與表盤對齊
                vstack(0.0, vec![dial(self.env, false)]).with_width(dial_width),
                vstack(0.0, right).with_flex_share(1.0),
            ],
        )
    }

    /// 純數字：只有時間，整組在卡片正中央（12 小時制的 AM/PM 接在數字後）。
    fn digits(&self) -> UiNode {
        match self.size {
            WidgetSize::Narrow1x2 => {
                let mut children = self.stacked((42.0, 30.0));
                children.extend(self.suffix_line());
                return slim_card(0.0, children);
            }
            WidgetSize::Tall2x4 => {
                let mut children = vec![UiNode::Spacer];
                children.extend(self.stacked((94.0, 70.0)));
                children.extend(
                    self.suffix
                        .map(|suffix| centered(suffix, 17.0, 500, SemanticColor::Secondary)),
                );
                children.push(UiNode::Spacer);
                return card(0.0, children);
            }
            WidgetSize::Short2x1 => {
                let mut row = self.hero_parts(self.giant_size());
                // 字已佔滿橫條的高度：不需要大字的光學補償
                row.insert(0, UiNode::Spacer);
                row.push(UiNode::Spacer);
                return slim_card(0.0, vec![hstack(6.0, row)]);
            }
            _ => {}
        }
        let size = self.digits_size();
        let mut row = vec![UiNode::Spacer];
        row.extend(self.hero_parts(size));
        row.push(UiNode::Spacer);
        let mut children = vec![UiNode::Spacer, hstack(6.0, row)];
        // 4×2 的最大字級已用滿卡高，沒有空間再墊
        let fills_height = self.size == WidgetSize::Medium4x2 && size > 80.0;
        if size >= OPTICAL_PAD_MIN_HERO_DIP && !fills_height {
            children.push(optical_pad(size));
        }
        children.push(UiNode::Spacer);
        card(0.0, children)
    }
}

/// 大字組底部的光學補償空白行。
fn optical_pad(hero_size: f32) -> UiNode {
    text(
        " ",
        (hero_size * OPTICAL_PAD_RATIO)
            .round()
            .max(FONT_CAPTION_MIN_DIP),
        400,
        SemanticColor::Secondary,
    )
}

fn city_name(city: &City) -> UiNode {
    flexible_text(city.label, FONT_BODY_MIN_DIP, 500, SemanticColor::Primary)
}

/// 遠端城市相對本地是「昨天」或「明天」；同一天時為 `None`。
fn relative_day_word(now_ms: u64, local_offset: i32, remote_offset: i32) -> Option<&'static str> {
    let day = |offset| LocalDateTime::from_unix_ms(now_ms, offset).epoch_day;
    match day(remote_offset) - day(local_offset) {
        d if d < 0 => Some("昨天"),
        d if d > 0 => Some("明天"),
        _ => None,
    }
}

/// 不早於指定日的第一個週日。
fn first_sunday_from(year: i64, month: u32, day: u32) -> i64 {
    let start = days_from_civil(year, month, day);
    start + i64::from(6 - weekday_from_days(start).min(6))
}

/// 該年日光節約期間的起訖（UTC 秒）；`standard_offset` 為標準時間的偏移分鐘：
/// 美國各時區在自己當地的 02:00 切換。
fn dst_window(rule: DstRule, year: i64, standard_offset: i32) -> (i64, i64) {
    let at = |month, day, hour: i64| first_sunday_from(year, month, day) * 86_400 + hour * 3_600;
    match rule {
        DstRule::Us => {
            let shift = i64::from(standard_offset) * 60;
            // 結束時還在日光節約時間：當地 02:00 是標準時間 01:00
            (at(3, 8, 2) - shift, at(11, 1, 1) - shift)
        }
        DstRule::Uk => (at(3, 25, 1), at(10, 25, 1)),
        // 南半球：這段期間是標準時間（前一天 16:00 UTC 切換）
        DstRule::Au => (at(4, 1, -8), at(10, 1, -8)),
    }
}

/// 城市在指定時刻的 UTC 偏移（分鐘，含日光節約）。
fn city_offset_at(city: &City, now_ms: u64) -> i32 {
    let Some(rule) = city.dst else {
        return city.offset_minutes;
    };
    let secs = i64::try_from(now_ms / 1_000).unwrap_or(0);
    let (year, _, _) = civil_from_days(secs.div_euclid(86_400));
    let (start, end) = dst_window(rule, year, city.offset_minutes);
    let inside = (start..end).contains(&secs);
    let summer = inside != matches!(rule, DstRule::Au);
    city.offset_minutes + if summer { 60 } else { 0 }
}

#[cfg(test)]
mod tests {
    use deskkit_sdk::FlatNodeKind;

    use super::*;
    use crate::shared::visible_texts;

    const ALL_SIZES: [WidgetSize; 7] = WidgetSize::ALL;
    /// 2026-12-10 19:56 台北時間。
    const NOW_MS: u64 = (20_797 * 86_400 + 11 * 3_600 + 56 * 60) * 1_000;

    const fn env(now_ms: u64, offset_minutes: i32) -> Env {
        Env {
            now_ms,
            offset_minutes,
        }
    }

    fn clock(config: &str) -> Clock {
        let mut c = Clock::default();
        c.configure(config);
        c
    }

    fn texts(config: &str, size: WidgetSize, at: Env) -> Vec<String> {
        visible_texts(&clock(config).render(size, at))
    }

    #[test]
    fn unchanged_config_keeps_toggles_made_on_the_card() {
        let mut c = clock("use_24h = true");
        assert!(c.action("toggle_24h"));
        c.configure("use_24h = true\nshow_seconds = false");
        assert!(!c.use_24h);
        c.configure("use_24h = false");
        c.configure("use_24h = true");
        assert!(c.use_24h);
        assert!(!c.action("sync_calendar"));
    }

    #[test]
    fn follows_host_timezone_and_names_the_local_city() {
        let small = |offset| texts("", WidgetSize::Small2x2, env(NOW_MS, offset));
        assert_eq!(small(480), ["台北", "19:56", "12/10 週四", "冬月初二"]);
        assert_eq!(small(-300)[..2], ["紐約", "06:56"]);
        // 不在城市表內的時區（印度 UTC+5:30）標題為「本地」
        assert_eq!(small(330)[..2], ["本地", "17:26"]);
    }

    #[test]
    fn twelve_hour_clock_and_seconds() {
        let at = env(NOW_MS, 480);
        let digits = |extra: &str| {
            texts(
                &format!("clock_display_style = digits\n{extra}"),
                WidgetSize::Medium4x2,
                at,
            )
        };
        assert_eq!(digits(""), ["19:56"]);
        assert_eq!(digits("use_24h = false"), ["07:56", "PM"]);
        assert_eq!(digits("show_seconds = true"), ["19:56:00"]);
        let midnight = env(NOW_MS + (4 * 3_600 + 4 * 60) * 1_000, 480);
        assert_eq!(
            texts(
                "clock_display_style = digits\nuse_24h = false",
                WidgetSize::Medium4x2,
                midnight
            ),
            ["12:00", "AM"]
        );
    }

    /// 遠端與本地不同日時，時差前面標示「昨天」／「明天」；同日不標。
    #[test]
    fn world_clock_marks_remote_cities_on_another_day() {
        let diffs = |now_ms, size| -> Vec<String> {
            texts("", size, env(now_ms, 480))
                .into_iter()
                .filter(|t| t.contains("小時"))
                .collect()
        };
        // 台北 2026-12-18 15:29：舊金山是前一天 23:29
        let afternoon = (20_805_u64 * 86_400 + 7 * 3_600 + 29 * 60) * 1_000;
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            // 原本的四座城市在前，加入的城市只補在後面
            let all = diffs(afternoon, size);
            assert_eq!(
                all[..4],
                ["+1 小時", "−8 小時", "−13 小時", "昨天 · −16 小時"]
            );
            assert!(all.len() > 4, "{all:?}");
        }
        // 窄卡放不下兩者：只寫「昨天」
        for (size, style) in [
            (WidgetSize::Tall2x4, "classic"),
            (WidgetSize::Tall2x4, "world_clock"),
            (WidgetSize::Small2x2, "world_clock"),
            (WidgetSize::Narrow1x2, "world_clock"),
            (WidgetSize::Short2x1, "world_clock"),
        ] {
            let config = format!("clock_display_style = {style}");
            let shown = texts(&config, size, env(afternoon, 480));
            assert!(shown.contains(&"昨天".to_string()), "{size:?}: {shown:?}");
        }
        // 台北 23:30：東京已是隔天
        let late = (20_805_u64 * 86_400 + 15 * 3_600 + 30 * 60) * 1_000;
        assert_eq!(diffs(late, WidgetSize::Large4x4)[0], "明天 · +1 小時");
    }

    /// 窄卡把時間拆成幾行或改放 AM/PM：每種設定都還看得到時、分、秒與上下午。
    #[test]
    fn new_sizes_show_the_whole_time_in_every_style() {
        for size in [
            WidgetSize::Narrow1x2,
            WidgetSize::Short2x1,
            WidgetSize::Tall2x4,
        ] {
            for style in ["classic", "minimal_giant", "editorial_lunar", "digits"] {
                let config =
                    format!("clock_display_style = {style}\nuse_24h = false\nshow_seconds = true");
                let all = texts(&config, size, env(NOW_MS + 42_000, 480)).join("|");
                for part in ["07", "56", "42", "PM"] {
                    assert!(all.contains(part), "{style} {size:?} {part}: {all}");
                }
            }
        }
    }

    #[test]
    fn daylight_saving_shifts_only_the_cities_that_use_it() {
        let at = |month, day| {
            u64::try_from(days_from_civil(2026, month, day) * 86_400 + 43_200).unwrap_or(0) * 1_000
        };
        let offsets = |now_ms| CITIES.map(|c| city_offset_at(&c, now_ms) / 60);
        assert_eq!(offsets(at(1, 15)), [8, 9, 8, 0, -5, -8]);
        assert_eq!(offsets(at(7, 15)), [8, 9, 8, 1, -4, -7]);
        // 2026 年美國 3/8 起、11/1 止；英國 3/29 起、10/25 止
        assert_eq!(offsets(at(3, 7))[3..], [0, -5, -8]);
        assert_eq!(offsets(at(3, 8))[3..], [0, -4, -7]);
        assert_eq!(offsets(at(3, 29))[3..], [1, -4, -7]);
        assert_eq!(offsets(at(10, 25))[3..], [0, -4, -7]);
        assert_eq!(offsets(at(11, 1))[3..], [0, -5, -8]);
    }

    /// 日出日落只在時區有對應城市時顯示，而且一定寫出是哪個城市。
    #[test]
    fn sunrise_names_the_city_or_is_left_out() {
        for style in ["classic", "analog_full", "digits"] {
            let config = format!("clock_display_style = {style}");
            let shown = |offset| {
                texts(&config, WidgetSize::XLarge6x4, env(NOW_MS, offset))
                    .into_iter()
                    .filter(|t| t.contains("日出") || t.contains("日落"))
                    .collect::<Vec<_>>()
            };
            assert_eq!(shown(480), ["台北日出", "台北日落"], "{style}");
            // UTC+5:45（加德滿都）不在城市表內
            assert!(shown(345).is_empty(), "{style}");
        }
    }

    /// 澳洲的夏令時間跨過新年。
    #[test]
    fn sydney_is_on_summer_time_over_the_new_year() {
        let sydney = &MORE_CITIES[0];
        for (month, day, hours) in [
            (1, 10, 11),
            (4, 4, 11),
            (4, 6, 10),
            (10, 3, 10),
            (10, 5, 11),
        ] {
            let day = deskkit_sdk::time::days_from_civil(2026, month, day);
            let now_ms = u64::try_from(day).unwrap() * 86_400_000;
            assert_eq!(city_offset_at(sydney, now_ms), hours * 60, "{month}/{day}");
        }
    }

    #[test]
    fn analog_styles_render_one_dial_with_local_time() {
        for (style, minimal) in [("analog_full", false), ("analog_hands", true)] {
            for size in ALL_SIZES {
                let node =
                    clock(&format!("clock_display_style = {style}")).render(size, env(NOW_MS, 480));
                let dials = node
                    .to_flat_nodes()
                    .into_iter()
                    .filter(|n| {
                        matches!(
                            n.kind,
                            FlatNodeKind::AnalogClock { hour: 19, minute: 56, second: 0, show_seconds: true, minimal_face }
                                if minimal_face == (minimal || size.is_slim())
                        )
                    })
                    .count();
                assert_eq!(dials, 1, "{style} {size:?}");
                // 只有指針的小尺寸與 2×2 只有表盤；有兩面以上表盤時各自寫出城市
                let many = matches!(
                    size,
                    WidgetSize::Tall2x4 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4
                );
                assert_eq!(
                    visible_texts(&node).is_empty(),
                    (minimal && !many) || size == WidgetSize::Small2x2,
                    "{style} {size:?}"
                );
            }
        }
        let side = |extra: &str| {
            texts(
                &format!("clock_display_style = analog_full\n{extra}"),
                WidgetSize::Medium4x2,
                env(NOW_MS, 480),
            )
        };
        assert_eq!(
            side(""),
            [
                "12/10 週四",
                "丙午馬年 冬月初二",
                "東京",
                "+1 小時",
                "20:56",
                "倫敦",
                "−8 小時",
                "11:56"
            ]
        );
        assert!(!side("clock_show_lunar = false").join("|").contains("冬月"));
    }

    #[test]
    fn cycle_style_visits_every_option_and_unknown_values_fall_back() {
        let mut c = Clock::default();
        for (_, expected) in STYLES.iter().skip(1).chain(&STYLES[..1]) {
            assert!(c.action("cycle_clock_style"));
            assert_eq!(c.style, *expected);
        }
        assert_eq!(clock("clock_display_style = nope").style, Style::Classic);
    }

    #[test]
    fn redraw_cadence_follows_seconds_and_style() {
        let redraws = |config: &str| {
            let mut c = clock(config);
            let at = |ms: u64| env(1_796_745_600_000 + ms, 480);
            [0, 999, 1_000, 60_000].map(|ms| c.wakeup(at(ms)))
        };
        assert_eq!(redraws(""), [true, false, false, true]);
        for config in [
            "show_seconds = true",
            "clock_display_style = analog_full",
            "clock_display_style = analog_hands",
        ] {
            assert_eq!(redraws(config), [true, false, true, true], "{config}");
            assert!(clock(config).ticks_every_second());
        }
        assert!(!clock("clock_display_style = digits").ticks_every_second());
    }

    #[test]
    fn hiding_the_lunar_date_removes_it_from_every_size() {
        for size in ALL_SIZES {
            for style in ["classic", "world_clock", "minimal_giant"] {
                let config = format!("clock_display_style = {style}\nclock_show_lunar = false");
                let all = texts(&config, size, env(NOW_MS, 480)).join("|");
                assert!(!all.contains("冬月"), "{style} {size:?}: {all}");
                assert!(!all.contains("  ·") && !all.contains("·  "), "{all}");
            }
        }
    }

    /// 美國各時區在自己當地的 02:00 切換，不跟著東部時間。
    #[test]
    fn us_cities_switch_at_their_own_two_oclock() {
        let zone = |label: &str| {
            let mut all = CITIES.iter().chain(&MORE_CITIES);
            *all.find(|c| c.label == label).expect("city")
        };
        let at = |month, day, minutes: i64| {
            let secs = days_from_civil(2026, month, day) * 86_400 + minutes * 60;
            u64::try_from(secs).unwrap_or(0) * 1_000
        };
        for (label, standard) in [("紐約", -300), ("芝加哥", -360), ("舊金山", -480)] {
            let city = zone(label);
            let utc = |local: i32, offset: i32| i64::from(local - offset);
            // 2026-03-08 當地 01:59 → 03:00，2026-11-01 當地 01:59（日光節約）→ 01:00
            let spring = utc(120, standard);
            assert_eq!(city_offset_at(&city, at(3, 8, spring - 1)), standard);
            assert_eq!(city_offset_at(&city, at(3, 8, spring)), standard + 60);
            let autumn = utc(120, standard + 60);
            assert_eq!(city_offset_at(&city, at(11, 1, autumn - 1)), standard + 60);
            assert_eq!(city_offset_at(&city, at(11, 1, autumn)), standard);
        }
    }

    /// 顯示秒數時曆書區塊一天只推算一次；換日或時區改變後的內容與重新推算的相同。
    #[test]
    fn the_almanac_is_computed_once_a_day() {
        let large = [WidgetSize::Large4x4, WidgetSize::XLarge6x4];
        for (name, _) in STYLES {
            for lunar in [true, false] {
                let config = format!(
                    "clock_display_style = {name}\nshow_seconds = true\nclock_show_lunar = {lunar}"
                );
                let kept = clock(&config);
                for step in [0, 1_000, 5 * 3_600_000, 86_400_000] {
                    for offset in [480, -300] {
                        for size in large {
                            let at = env(NOW_MS + step, offset);
                            assert_eq!(kept.render(size, at), clock(&config).render(size, at));
                        }
                    }
                }
            }
        }
        // 同一天的下一秒沿用記下的內容，隔天才重新推算
        let c = clock("clock_display_style = editorial_lunar\nshow_seconds = true");
        let shown = |at: u64| visible_texts(&c.render(WidgetSize::Large4x4, env(at, 480)));
        let _ = shown(NOW_MS);
        c.almanac.borrow_mut().occasions = Some(vec![caption("記下的")]);
        assert!(shown(NOW_MS + 1_000).iter().any(|t| t == "記下的"));
        assert!(!shown(NOW_MS + 86_400_000).iter().any(|t| t == "記下的"));
    }
}
