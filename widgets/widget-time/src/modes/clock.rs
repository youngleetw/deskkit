//! 時鐘與農曆模式：本地時間、世界時鐘、農曆與類比表盤。
//!
//! 關閉秒數時每個整分才喚醒一次；開啟秒數或使用有秒針的風格時每秒更新。

use std::fmt::Write as _;

use deskkit_sdk::time::{
    LocalDateTime, civil_from_days, config_pairs, days_from_civil, weekday_from_days,
};
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, ConfigMemory, FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP, SemanticColor,
    UiNode, WidgetSize,
};

use crate::lunar::{format_lunar_date, format_lunar_short, lunar_from_epoch_day};
use crate::shared::{
    Env, MINUTE_MS, baseline_pad, caption, card, card_row, flexible_text, hstack, is_on, text,
    title, vstack, weekday_text,
};

/// 日光節約時間規則（宿主只給本地時區偏移，其他城市由時間戳自行推算）。
#[derive(Debug, Clone, Copy)]
enum DstRule {
    /// 美國：3 月第二個週日 02:00 本地 → 11 月第一個週日 02:00 本地。
    Us,
    /// 英國：3 月最後一個週日 01:00 UTC → 10 月最後一個週日 01:00 UTC。
    Uk,
}

/// 城市時區（相對 UTC 的標準時間偏移分鐘）。
#[derive(Debug, Clone, Copy)]
struct City {
    label: &'static str,
    offset_minutes: i32,
    dst: Option<DstRule>,
}

const fn city(label: &'static str, hours: i32, dst: Option<DstRule>) -> City {
    City {
        label,
        offset_minutes: hours * 60,
        dst,
    }
}

const CITIES: [City; 6] = [
    city("台北", 8, None),
    city("東京", 9, None),
    city("新加坡", 8, None),
    city("倫敦", 0, Some(DstRule::Uk)),
    city("紐約", -5, Some(DstRule::Us)),
    city("舊金山", -8, Some(DstRule::Us)),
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
        match self.style {
            Style::Classic => face.classic(),
            Style::WorldClock => face.world(),
            Style::MinimalGiant => face.giant(),
            Style::EditorialLunar => face.editorial(),
            Style::AnalogFull => face.analog(),
            // 「指針」刻意只有表盤：任何尺寸都不加文字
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

/// 一次渲染所需的文字與時間。
struct Face<'a> {
    clock: &'a Clock,
    size: WidgetSize,
    env: Env,
    time: String,
    suffix: Option<&'static str>,
    /// `12/09 週三`
    short_date: String,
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

    /// 佔滿卡寬的主時間字級（極簡大字與純數字共用；96 為引擎字級上限）。
    const fn giant_size(&self) -> f32 {
        self.pick(match self.size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => (44.0, 30.0, 34.0, 24.0),
            WidgetSize::Medium4x2 => (64.0, 60.0, 64.0, 54.0),
            WidgetSize::Large4x4 => (96.0, 72.0, 84.0, 56.0),
            WidgetSize::XLarge6x4 => (96.0, 96.0, 96.0, 88.0),
        })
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

    /// 與本地的時差；不同日時加上「昨天／明天」（窄卡放不下則省略）。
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
        let narrow = match self.size {
            WidgetSize::Small2x2 => true,
            WidgetSize::Medium4x2 => self.suffix.is_some(),
            _ => false,
        };
        match relative_day_word(self.env.now_ms, self.env.offset_minutes, remote) {
            Some(day) if !narrow => format!("{day} · {hours}"),
            _ => hours,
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
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => {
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
            WidgetSize::Large4x4 => {
                let mut children = vec![vstack(
                    0.0,
                    vec![
                        title(self.local_label),
                        self.hero(self.pick((60.0, 56.0, 56.0, 52.0))),
                        caption(self.long_footnote()),
                    ],
                )];
                for city in self.remote_cities().take(4) {
                    children.push(UiNode::Spacer);
                    children.push(self.city_row(city, 22.0));
                }
                card(0.0, children)
            }
            WidgetSize::XLarge6x4 => self.classic_xlarge(),
        }
    }

    fn classic_xlarge(&self) -> UiNode {
        let hero = self.pick((94.0, 62.0, 76.0, 52.0));
        let mut left = vec![
            title(self.local_label),
            UiNode::Spacer,
            self.hero(hero),
            text(
                format!("{} · {}", self.weekday, self.long_date),
                15.0,
                500,
                SemanticColor::Primary,
            ),
        ];
        left.extend(
            self.shown_lunar_full()
                .map(|lunar| text(lunar, FONT_BODY_MIN_DIP, 500, SemanticColor::Secondary)),
        );
        left.push(optical_pad(hero * 2.0));
        left.push(UiNode::Spacer);

        let time_size = if self.clock.use_24h { 28.0 } else { 20.0 };
        let mut right = vec![title("世界時鐘")];
        for city in self.remote_cities().take(5) {
            right.push(UiNode::Spacer);
            right.push(self.city_row(city, time_size));
        }
        card_row(
            28.0,
            vec![
                vstack(2.0, left).with_width(242.0),
                vstack(0.0, right).with_flex_share(1.0),
            ],
        )
    }

    fn world(&self) -> UiNode {
        let twelve = !self.clock.use_24h;
        match self.size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => {
                let size = if twelve { 14.0 } else { 18.0 };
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
            WidgetSize::Large4x4 => {
                let mut rows = Vec::with_capacity(11);
                for city in &CITIES {
                    if !rows.is_empty() {
                        rows.push(UiNode::Spacer);
                    }
                    rows.push(self.city_row(city, 24.0));
                }
                card(0.0, rows)
            }
            WidgetSize::XLarge6x4 => {
                let size = if twelve { 28.0 } else { 46.0 };
                card(
                    0.0,
                    vec![
                        title("世界時鐘"),
                        UiNode::Spacer,
                        self.city_cards(&CITIES[..3], size),
                        UiNode::Spacer,
                        self.city_cards(&CITIES[3..], size),
                        UiNode::Spacer,
                        caption(self.long_footnote()),
                    ],
                )
            }
        }
    }

    fn giant(&self) -> UiNode {
        // 4×4 與 6×4 的時間填不滿卡寬：三行都置中，兩側留白才平均
        if matches!(self.size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4) {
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
        if self.size == WidgetSize::Small2x2 {
            children.push(caption(&*self.short_date));
            children.extend(self.lunar_short.as_deref().map(caption));
        } else {
            children.push(caption(self.long_footnote()));
        }
        card(0.0, children)
    }

    fn editorial(&self) -> UiNode {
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
        let size = match self.size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => self.pick((44.0, 30.0, 36.0, 24.0)),
            WidgetSize::Medium4x2 => self.pick((56.0, 52.0, 56.0, 48.0)),
            WidgetSize::Large4x4 => self.pick((84.0, 68.0, 76.0, 56.0)),
            WidgetSize::XLarge6x4 => self.pick((96.0, 88.0, 88.0, 76.0)),
        };
        let mut children = vec![heading, UiNode::Spacer, self.hero(size), UiNode::Spacer];
        let shown = match self.size {
            WidgetSize::Large4x4 => 3,
            WidgetSize::XLarge6x4 => 4,
            _ => 0,
        };
        if shown > 0 {
            let cities: Vec<City> = self.remote_cities().take(shown).copied().collect();
            children.push(self.city_cards(&cities, if self.clock.use_24h { 24.0 } else { 18.0 }));
            children.push(UiNode::Spacer);
        }
        children.push(caption(date));
        card(0.0, children)
    }

    /// 圓形時鐘：正方形尺寸由表盤填滿；橫式尺寸左為表盤，右為日期、農曆與其他城市。
    fn analog(&self) -> UiNode {
        let (dial_width, gap, date_size, cities, time_size) = match self.size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4
            | WidgetSize::Large4x4 => {
                return card(0.0, vec![dial(self.env, false)]);
            }
            WidgetSize::Medium4x2 => (128.0, 20.0, 17.0, 2, 18.0),
            WidgetSize::XLarge6x4 => (276.0, 28.0, 20.0, 4, 22.0),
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
        let size = self.giant_size();
        let mut row = vec![UiNode::Spacer];
        row.extend(self.hero_parts(size));
        row.push(UiNode::Spacer);
        let mut children = vec![UiNode::Spacer, hstack(6.0, row)];
        if size >= OPTICAL_PAD_MIN_HERO_DIP {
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

/// 該年日光節約期間的起訖（UTC 秒）；美國為東部時間 02:00 的近似，與太平洋時間相差 3 小時以內。
fn dst_window(rule: DstRule, year: i64) -> (i64, i64) {
    let at = |month, day, hour: i64| first_sunday_from(year, month, day) * 86_400 + hour * 3_600;
    match rule {
        DstRule::Us => (at(3, 8, 7), at(11, 1, 6)),
        DstRule::Uk => (at(3, 25, 1), at(10, 25, 1)),
    }
}

/// 城市在指定時刻的 UTC 偏移（分鐘，含日光節約）。
fn city_offset_at(city: &City, now_ms: u64) -> i32 {
    let Some(rule) = city.dst else {
        return city.offset_minutes;
    };
    let secs = i64::try_from(now_ms / 1_000).unwrap_or(0);
    let (year, _, _) = civil_from_days(secs.div_euclid(86_400));
    let (start, end) = dst_window(rule, year);
    city.offset_minutes + if (start..end).contains(&secs) { 60 } else { 0 }
}

#[cfg(test)]
mod tests {
    use deskkit_sdk::FlatNodeKind;

    use super::*;
    use crate::shared::visible_texts;

    const ALL_SIZES: [WidgetSize; 4] = [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ];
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
            assert_eq!(
                diffs(afternoon, size),
                ["+1 小時", "−8 小時", "−13 小時", "昨天 · −16 小時"]
            );
        }
        // 台北 23:30：東京已是隔天
        let late = (20_805_u64 * 86_400 + 15 * 3_600 + 30 * 60) * 1_000;
        assert_eq!(diffs(late, WidgetSize::Large4x4)[0], "明天 · +1 小時");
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
                                if minimal_face == minimal
                        )
                    })
                    .count();
                assert_eq!(dials, 1, "{style} {size:?}");
                // 指針風格與正方形尺寸只有表盤；橫式的圓形時鐘旁有日期、農曆與城市
                let wide = matches!(size, WidgetSize::Medium4x2 | WidgetSize::XLarge6x4);
                assert_eq!(
                    visible_texts(&node).is_empty(),
                    minimal || !wide,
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
}
