//! 時鐘與農曆模式：本地時間、世界時鐘、農曆與類比表盤。
//!
//! 關閉秒數時每個整分才喚醒一次；開啟秒數或使用有秒針的風格時每秒更新。

mod dials;
mod large;

use std::cell::RefCell;
use std::fmt::Write as _;

use deskkit_sdk::cities::{self, City, DstRule};
use deskkit_sdk::time::{
    LocalDateTime, civil_from_days, config_pairs, days_from_civil, weekday_from_days,
};
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_PADDING_SLIM_DIP, ConfigMemory, FONT_BODY_MIN_DIP,
    FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize,
};

use crate::almanac::{Moment, fact, moment_tiny};
use crate::lunar::{format_lunar_date, format_lunar_short, lunar_from_epoch_day};
use crate::shared::{
    Env, MINUTE_MS, baseline_pad, caption, card, card_row, centered, centered_caption,
    centered_row, flexible_text, hstack, is_on, middle_column, slim_card, subtitle, text, title,
    vstack, weekday_text,
};

/// `cities` 設定的預設值（同 `manifest.toml`）。清單沒有動過時照原本的規則挑城市，
/// 舊卡片升級後顯示的城市不變；使用者改過清單後一律依清單的順序。
const DEFAULT_CITIES: &str = "taipei,tokyo,san_francisco,singapore,london,new_york,\
                              sydney,paris,dubai,new_delhi,chicago,honolulu";
/// 清單沒動過時的順序：前六座為原本的城市，其餘補在大卡片。
const ORIGINAL_ORDER: [&str; 12] = [
    "taipei",
    "tokyo",
    "singapore",
    "london",
    "new_york",
    "san_francisco",
    "sydney",
    "paris",
    "dubai",
    "new_delhi",
    "chicago",
    "honolulu",
];
/// 小卡片列出的城市，以及可以代表本機時區的城市，只取前六座。
const ORIGINAL_MAIN: usize = 6;
/// 清單沒動過時，2×2（前三座）與 4×2 世界時鐘的城市。
const ORIGINAL_COMPACT: [&str; 4] = ["taipei", "tokyo", "san_francisco", "london"];

fn cities_by_id<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<&'static City> {
    ids.into_iter()
        .filter_map(|id| cities::find(id.trim()))
        .collect()
}

/// 代表本機時區的城市。只看原本的六座：使用者挑的城市不代表他人在那裡。
fn city_of_offset(now_ms: u64, offset_minutes: i32) -> Option<&'static City> {
    ORIGINAL_ORDER[..ORIGINAL_MAIN]
        .iter()
        .filter_map(|id| cities::find(id))
        .find(|city| city_offset_at(city, now_ms) == offset_minutes)
}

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
    /// 中央數字，外圈刻度走到目前的分
    DialDigits,
    /// 方形錶面，四個數字
    DialSquare,
    /// 沒有外框的指針
    DialSimple,
    BigDigits,
    WorldDials,
}

/// 風格與設定值，依輪替順序排列。
const STYLES: [(&str, Style); 12] = [
    ("classic", Style::Classic),
    ("world_clock", Style::WorldClock),
    ("minimal_giant", Style::MinimalGiant),
    ("editorial_lunar", Style::EditorialLunar),
    ("analog_full", Style::AnalogFull),
    ("analog_hands", Style::AnalogHands),
    ("digits", Style::Digits),
    ("dial_digits", Style::DialDigits),
    ("dial_square", Style::DialSquare),
    ("dial_simple", Style::DialSimple),
    ("big_digits", Style::BigDigits),
    ("world_dials", Style::WorldDials),
];

/// 「農曆」4×2 左欄的寬度 (DIP)：放得下 `丙午馬年 冬月十六` 與完整日期。
const EDITORIAL_COLUMN_DIP: f32 = 148.0;

/// 大字下方光學補償空白的字級比例：抵銷數字上方行距造成的視覺重心偏低。
const OPTICAL_PAD_RATIO: f32 = 0.10;
/// 補償空白行高下限為 14 DIP，字級低於此值時補償反而過頭。
const OPTICAL_PAD_MIN_HERO_DIP: f32 = 55.0;

/// 時鐘模式的狀態。
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // 各自對應一個設定
pub(crate) struct Clock {
    memory: ConfigMemory,
    use_24h: bool,
    show_seconds: bool,
    /// 有指針的新錶面畫不畫秒針
    second_hand: bool,
    show_lunar: bool,
    style: Style,
    /// 使用者排過的城市；`None` 為沒有動過清單
    cities: Option<Vec<&'static City>>,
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
    /// 目前的節氣；沒有時為空字串
    term: Option<&'static str>,
    /// 接下來的節氣與節日，共 [`large::MAX_OCCASIONS`] 個
    occasions: Option<Vec<Moment>>,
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
            second_hand: true,
            show_lunar: true,
            style: Style::Classic,
            cities: None,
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
                "show_second_hand" => self.second_hand = is_on(value),
                "cities" => {
                    self.cities = (value != DEFAULT_CITIES).then(|| cities_by_id(value.split(',')));
                }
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
    ///
    /// 有指針的新錶面看「顯示秒針」；一張卡片有好幾面錶時，同一次更新一起走。
    pub(crate) const fn ticks_every_second(&self) -> bool {
        match self.style {
            Style::AnalogFull | Style::AnalogHands => true,
            Style::DialSquare | Style::DialSimple | Style::WorldDials => self.second_hand,
            _ => self.show_seconds,
        }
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

    /// 12 小時制寫成「下午 1:48」的風格；原有的風格維持 `01:48 PM`。
    const fn chinese_half(&self) -> bool {
        matches!(
            self.style,
            Style::DialDigits
                | Style::DialSquare
                | Style::DialSimple
                | Style::BigDigits
                | Style::WorldDials
        )
    }

    /// 某時區的時間寫成一段文字，不含秒。
    fn time_text(&self, now_ms: u64, offset_minutes: i32) -> String {
        match self.format_time(now_ms, offset_minutes, false) {
            (time, Some(half)) if self.chinese_half() => format!("{half} {time}"),
            (time, Some(half)) => format!("{time} {half}"),
            (time, None) => time,
        }
    }

    /// 某時區的 `(時間, 上下午)`；24 小時制時後者為 `None`。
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
            let half = match (at.hour >= 12, self.chinese_half()) {
                (true, true) => "下午",
                (false, true) => "上午",
                (true, false) => "PM",
                (false, false) => "AM",
            };
            (hour, Some(half))
        };
        let mut time = if suffix.is_some() && self.chinese_half() {
            format!("{hour}:{:02}", at.minute)
        } else {
            format!("{hour:02}:{:02}", at.minute)
        };
        if seconds {
            let _ = write!(time, ":{:02}", at.second);
        }
        (time, suffix)
    }

    pub(crate) fn render(&self, size: WidgetSize, env: Env) -> UiNode {
        let face = Face::new(self, size, env);
        match self.style {
            Style::DialDigits | Style::DialSquare | Style::DialSimple => return face.dial_card(),
            Style::BigDigits => return face.big_card(),
            Style::WorldDials => return face.world_dials(),
            _ => {}
        }
        if matches!(size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4) {
            return face.large();
        }
        match self.style {
            Style::WorldClock => face.world(),
            Style::MinimalGiant => face.giant(),
            Style::EditorialLunar => face.editorial(),
            Style::AnalogFull => face.analog(),
            Style::AnalogHands if size.is_slim() => face.slim_hands(),
            // 高型放得下兩面、橫式三面：本地與其他時區
            Style::AnalogHands if size == WidgetSize::Tall2x4 => face.faces(1, 2),
            Style::AnalogHands if size == WidgetSize::Medium4x2 => face.faces(3, 1),
            Style::AnalogHands => card(0.0, vec![dial(env, true)]),
            Style::Digits => face.digits(),
            _ => face.classic(),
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
            local_label: city_of_offset(env.now_ms, env.offset_minutes)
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

    /// 本地時間以外的城市，依清單的順序。
    ///
    /// 清單沒動過時，與本地相同時區的城市不重複列出；使用者自己挑的只略過本地那一座。
    fn remote_cities(&self) -> Vec<&'static City> {
        let Some(chosen) = &self.clock.cities else {
            let mut main = cities_by_id(ORIGINAL_ORDER[..ORIGINAL_MAIN].iter().copied());
            main.retain(|c| city_offset_at(c, self.env.now_ms) != self.env.offset_minutes);
            return main;
        };
        let mut remote = chosen.clone();
        remote.retain(|c| c.label != self.local_label);
        remote
    }

    /// 世界時鐘的城市：本地的在最前面，其餘依清單的順序；清單裡沒有本地的城市時不補上。
    fn world_cities(&self, count: usize) -> Vec<&'static City> {
        let mut cities = match &self.clock.cities {
            Some(chosen) => chosen.clone(),
            None if count <= ORIGINAL_COMPACT.len() => cities_by_id(ORIGINAL_COMPACT),
            None => cities_by_id(ORIGINAL_ORDER),
        };
        let here = |c: &&City| city_offset_at(c, self.env.now_ms) == self.env.offset_minutes;
        let local = cities
            .iter()
            .position(|c| c.label == self.local_label)
            .or_else(|| cities.iter().position(here));
        if let Some(index) = local {
            cities[..=index].rotate_right(1);
        }
        cities.truncate(count);
        cities
    }

    /// 只放得下兩座的世界時鐘：本地時間不必重複，留給另外兩個時區；不夠時才放本地。
    fn two_cities(&self) -> Vec<&'static City> {
        let mut two = match &self.clock.cities {
            Some(_) => self.remote_cities(),
            None => cities_by_id(ORIGINAL_COMPACT[1..].iter().copied()),
        };
        if two.len() < 2 {
            two = self.world_cities(2);
        }
        two.truncate(2);
        two
    }

    /// 「指針」的窄卡：本地與第一個城市。兩面錶要寫名稱才分得出來；沒有城市時只有一面。
    fn slim_hands(&self) -> UiNode {
        let local = slim_dial(self.env);
        let Some(city) = self.cities(1).first().copied() else {
            // 表盤的版面框比圓大一圈：放在橫列裡才會在卡片正中央
            return UiNode::HStack {
                gap: 0.0,
                padding: CARD_PADDING_SLIM_DIP,
                children: vec![UiNode::Spacer, local, UiNode::Spacer],
            };
        };
        let name =
            |label: &str| centered(label, FONT_SECONDARY_MIN_DIP, 600, SemanticColor::Primary);
        let remote = |side: f32| centered_row(0.0, vec![self.city_hands(city).with_width(side)]);
        if self.size == WidgetSize::Narrow1x2 {
            return slim_card(
                0.0,
                vec![
                    centered_row(0.0, vec![local]),
                    name(self.local_label),
                    UiNode::Spacer,
                    remote(SLIM_DIAL_DIP),
                    name(city.label),
                ],
            );
        }
        // 橫條：本地的大錶在左，城市的小錶與名稱在右
        UiNode::HStack {
            gap: 12.0,
            padding: CARD_PADDING_SLIM_DIP,
            children: vec![
                local,
                middle_column(0.0, vec![remote(34.0), name(city.label)]).with_flex_share(1.0),
            ],
        }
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
        self.clock
            .time_text(self.env.now_ms, city_offset_at(city, self.env.now_ms))
    }

    /// 城市相對本地是「昨天」或「明天」。
    fn day_word(&self, city: &City) -> Option<&'static str> {
        relative_day_word(
            self.env.now_ms,
            self.env.offset_minutes,
            city_offset_at(city, self.env.now_ms),
        )
    }

    /// 與本地的時差，不寫是哪一天。
    fn hour_diff(&self, city: &City) -> String {
        let diff = city_offset_at(city, self.env.now_ms) - self.env.offset_minutes;
        if diff == 0 {
            return if city.label == self.local_label {
                "本地時間".to_string()
            } else {
                "時間相同".to_string()
            };
        }
        let sign = if diff > 0 { '+' } else { '−' };
        let whole = diff.abs() / 60;
        match diff.abs() % 60 {
            0 => format!("{sign}{whole} 小時"),
            30 => format!("{sign}{whole}.5 小時"),
            rest => format!("{sign}{whole} 時 {rest} 分"),
        }
    }

    /// 與本地的時差；不同日時加上「昨天／明天」（窄卡只寫「昨天／明天」）。
    fn city_diff(&self, city: &City) -> String {
        let hours = self.hour_diff(city);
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
            // 12 小時制的時間較寬：讓出間距，五個字的城市才放得下
            if self.suffix.is_some() {
                4.0
            } else {
                CARD_GAP_COMPACT_DIP
            },
            vec![
                vstack(0.0, vec![city_name(city), caption(self.city_diff(city))]),
                text(self.city_time(city), time_size, 400, SemanticColor::Primary),
            ],
        )
    }

    /// 4×2 直式並排的城市：名稱、時間、時差，各欄等寬。
    ///
    /// 四座時一欄只有 70 DIP：AM/PM 縮成小字接在時間後，不同日的城市只寫「昨天／明天」。
    fn city_cards(&self, cities: &[&City]) -> UiNode {
        let twelve = !self.clock.use_24h;
        let four = cities.len() > 3;
        let size = match (cities.len(), twelve) {
            (4.., true) => 20.0,
            (4.., false) => 27.0,
            (3, true) => 19.0,
            (3, false) => 32.0,
            (2, true) => 28.0,
            (2, false) => 44.0,
            _ => 48.0,
        };
        let card = |city: &&City| {
            let offset = city_offset_at(city, self.env.now_ms);
            let time = match self.clock.format_time(self.env.now_ms, offset, false) {
                (digits, Some(suffix)) if four => hstack(
                    2.0,
                    vec![
                        text(digits, size, 400, SemanticColor::Primary),
                        vstack(
                            0.0,
                            vec![
                                UiNode::caption(
                                    "",
                                    baseline_pad(size, FONT_CAPTION_MIN_DIP),
                                    false,
                                ),
                                text(suffix, FONT_CAPTION_MIN_DIP, 500, SemanticColor::Secondary),
                            ],
                        ),
                        UiNode::Spacer,
                    ],
                ),
                _ => text(self.city_time(city), size, 400, SemanticColor::Primary),
            };
            let diff = match self.day_word(city) {
                Some(day) if four => day.to_string(),
                _ => self.city_diff(city),
            };
            let gap = if cities.len() > 2 { 4.0 } else { 0.0 };
            vstack(gap, vec![city_name(city), time, caption(diff)]).with_flex_share(1.0)
        };
        hstack(
            if four { 8.0 } else { 12.0 },
            cities.iter().map(card).collect(),
        )
    }

    // ---- 風格 ----

    fn classic(&self) -> UiNode {
        // 沒有城市可列：時間放大，不留半張空白
        if matches!(self.size, WidgetSize::Medium4x2 | WidgetSize::Tall2x4)
            && self.remote_cities().is_empty()
        {
            return self.giant();
        }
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
                    subtitle(&*self.short_date),
                ];
                children.extend(self.lunar_short.as_deref().map(caption));
                card(0.0, children)
            }
            WidgetSize::Medium4x2 => {
                let mut left = vec![
                    title(self.local_label),
                    self.hero(self.pick((48.0, 34.0, 44.0, 28.0))),
                    UiNode::Spacer,
                    subtitle(&*self.short_date),
                ];
                left.extend(self.lunar_short.as_deref().map(caption));
                let time_size = if self.clock.use_24h { 18.0 } else { 16.0 };
                let mut right = Vec::with_capacity(5);
                for city in self.remote_cities().into_iter().take(3) {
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
            subtitle(&*self.short_date),
        ];
        top.extend(self.lunar_short.as_deref().map(caption));
        let mut children = vec![vstack(0.0, top), UiNode::Spacer, UiNode::divider()];
        for city in self.remote_cities().into_iter().take(4) {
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

    /// 直欄裡平均分散的幾列：上下也留相同的空白。
    fn spaced(rows: Vec<UiNode>) -> Vec<UiNode> {
        let mut children = Vec::with_capacity(rows.len() * 2 + 1);
        children.push(UiNode::Spacer);
        for row in rows {
            children.push(row);
            children.push(UiNode::Spacer);
        }
        children
    }

    /// 2×2 只有一座城市：與「經典」相同，時間放大。
    fn only_city(&self, city: &City) -> UiNode {
        let size = if self.clock.use_24h { 46.0 } else { 26.0 };
        card(
            0.0,
            vec![
                title(city.label),
                UiNode::Spacer,
                text(self.city_time(city), size, 400, SemanticColor::Primary),
                UiNode::Spacer,
                caption(self.city_diff(city)),
            ],
        )
    }

    fn world(&self) -> UiNode {
        let twelve = !self.clock.use_24h;
        let slots = match self.size {
            WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => 2,
            WidgetSize::Small2x2 => 3,
            WidgetSize::Medium4x2 => 4,
            WidgetSize::Tall2x4 => 6,
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => return self.large(),
        };
        let shown = if slots == 2 {
            self.two_cities()
        } else {
            self.world_cities(slots)
        };
        // 一座城市也沒選：至少還有本地時間
        if shown.is_empty() {
            return self.classic();
        }
        let full = shown.len() == slots;
        let row = |size: f32| -> Vec<UiNode> {
            shown.iter().map(|city| self.city_row(city, size)).collect()
        };
        match self.size {
            WidgetSize::Narrow1x2 => slim_card(
                0.0,
                shown
                    .iter()
                    .enumerate()
                    .flat_map(|(index, city)| {
                        let gap = (index > 0).then_some(UiNode::Spacer);
                        gap.into_iter().chain([self.narrow_city(city)])
                    })
                    .collect(),
            ),
            WidgetSize::Short2x1 => slim_card(
                2.0,
                shown.iter().map(|city| self.short_city(city)).collect(),
            ),
            // 上、中、下留一樣的空白，不集中成一條空帶
            WidgetSize::Medium4x2 => card(
                0.0,
                Self::spaced(vec![self.city_cards(&shown), caption(self.long_footnote())]),
            ),
            WidgetSize::Small2x2 if shown.len() == 1 => self.only_city(shown[0]),
            _ if full => {
                let mut rows = Vec::with_capacity(slots * 2);
                for row in row(self.narrow_time_size()) {
                    if !rows.is_empty() {
                        rows.push(UiNode::Spacer);
                    }
                    rows.push(row);
                }
                card(0.0, rows)
            }
            WidgetSize::Tall2x4 => {
                let rows = if shown.len() <= 3 {
                    let size = if twelve { 24.0 } else { 34.0 };
                    let block = |city: &&City| {
                        vstack(
                            0.0,
                            vec![
                                city_name(city),
                                text(self.city_time(city), size, 400, SemanticColor::Primary),
                                caption(self.city_diff(city)),
                            ],
                        )
                    };
                    shown.iter().map(block).collect()
                } else {
                    row(self.narrow_time_size())
                };
                let mut children = Self::spread(Vec::new(), rows);
                children.push(UiNode::Spacer);
                children.push(UiNode::divider());
                children.push(caption(&*self.short_date));
                children.extend(self.lunar_short.as_deref().map(caption));
                card(6.0, children)
            }
            _ => card(0.0, Self::spaced(row(self.narrow_time_size()))),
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
                children.push(subtitle(format!("[center]{}", self.short_date)));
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
                    subtitle(format!("[center]{}", self.long_footnote())),
                ],
            );
        }
        let mut children = vec![
            title(self.local_label),
            UiNode::Spacer,
            self.hero(self.giant_size()),
            UiNode::Spacer,
        ];
        children.push(subtitle(&*self.short_date));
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
            WidgetSize::Medium4x2 => (56.0, 38.0, 46.0, 31.0),
            _ => (44.0, 30.0, 36.0, 24.0),
        });
        let children = vec![
            heading,
            UiNode::Spacer,
            self.hero(size),
            UiNode::Spacer,
            subtitle(date),
        ];
        if small {
            return card(0.0, children);
        }
        let facts = self
            .lunar_facts()
            .into_iter()
            .map(|(label, value)| fact(&label, value))
            .collect();
        card_row(
            14.0,
            vec![
                vstack(0.0, children).with_width(EDITORIAL_COLUMN_DIP),
                UiNode::v_divider(),
                middle_column(10.0, facts).with_flex_share(1.0),
            ],
        )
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
        let mut children = vec![dial(self.env, false), vstack(2.0, date)];
        children.push(UiNode::divider());
        let cities = self.remote_cities();
        for city in cities.iter().take(2) {
            children.push(self.city_row(city, self.narrow_time_size()));
        }
        children.extend(self.tiny_occasions(4_usize.saturating_sub(2 * cities.len())));
        card(12.0, children)
    }

    /// 窄欄沒有城市可列時，改放接下來的節氣與節日；`count` 為 0 時沒有。
    fn tiny_occasions(&self, count: usize) -> Option<UiNode> {
        let today = self.now().epoch_day;
        (count > 0).then(|| {
            vstack(
                7.0,
                self.moments(count)
                    .iter()
                    .map(|moment| moment_tiny(moment, today))
                    .collect(),
            )
        })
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
        let remote = self.remote_cities();
        for city in remote.iter().take(cities) {
            right.push(UiNode::Spacer);
            right.push(self.city_row(city, time_size));
        }
        if remote.is_empty() {
            right.push(UiNode::Spacer);
            right.extend(self.tiny_occasions(3));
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

/// 該年兩次調整時鐘的時刻（UTC 秒）；`standard_offset` 為標準時間的偏移分鐘。
///
/// 北半球在兩者之間是日光節約時間，南半球相反（見 [`is_southern`]）。
fn dst_window(rule: DstRule, year: i64, standard_offset: i32) -> (i64, i64) {
    let at = |month, day, hour: i64| first_sunday_from(year, month, day) * 86_400 + hour * 3_600;
    let shift = i64::from(standard_offset) * 60;
    match rule {
        // 結束時還在日光節約時間：當地 02:00 是標準時間 01:00
        DstRule::NorthAmerica => (at(3, 8, 2) - shift, at(11, 1, 1) - shift),
        DstRule::Europe => (at(3, 25, 1), at(10, 25, 1)),
        DstRule::Australia => (at(4, 1, 2) - shift, at(10, 1, 2) - shift),
        DstRule::NewZealand => (at(4, 1, 2) - shift, at(9, 24, 2) - shift),
    }
}

const fn is_southern(rule: DstRule) -> bool {
    matches!(rule, DstRule::Australia | DstRule::NewZealand)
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
    let summer = inside != is_southern(rule);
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

    /// 節點裡的圖形識別碼。
    fn scenes(config: &str, size: WidgetSize, at: Env) -> Vec<String> {
        clock(config)
            .render(size, at)
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Image { asset_id, .. } => Some(asset_id),
                _ => None,
            })
            .collect()
    }

    /// 有指針的新錶面預設有秒針，關掉後每分鐘才動一次；數字的風格看「顯示秒數」。
    #[test]
    fn new_faces_move_every_second_only_with_a_second_hand_or_seconds() {
        let at = env(NOW_MS + 7_000, 480);
        for (style, key, on_by_default) in [
            ("dial_square", "show_second_hand", true),
            ("dial_simple", "show_second_hand", true),
            ("world_dials", "show_second_hand", true),
            ("dial_digits", "show_seconds", false),
            ("big_digits", "show_seconds", false),
        ] {
            let base = format!("clock_display_style = {style}");
            assert_eq!(clock(&base).ticks_every_second(), on_by_default, "{style}");
            for on in [true, false] {
                let config = format!("{base}\n{key} = {on}");
                assert_eq!(clock(&config).ticks_every_second(), on, "{style}");
                for size in WidgetSize::ALL {
                    for id in scenes(&config, size, at) {
                        let moving = id.contains(".07");
                        // 刻度數字的小錶面放不下秒的刻度
                        let too_small = style == "dial_digits" && !id.contains("@1");
                        let dial = id.starts_with("icon:dial_");
                        let tick = on && (!too_small || id.contains("@212"));
                        assert!(!dial || moving == tick, "{style} {on} {size:?} {id}");
                    }
                }
            }
        }
    }

    /// 台北 19:56：台北與東京是夜晚，倫敦 11:56 是白天。
    #[test]
    fn world_dials_mark_the_cities_where_it_is_night() {
        let shown = scenes(
            "clock_display_style = world_dials\nshow_second_hand = false\ncities = taipei,tokyo,london",
            WidgetSize::Medium4x2,
            env(NOW_MS, 480),
        );
        assert_eq!(
            shown,
            [
                "icon:dial_simple:19.56:night@68x68",
                "icon:dial_simple:20.56:night@68x68",
                "icon:dial_simple:11.56:day@68x68",
            ]
        );
    }

    /// 倫敦（冬天）的 9 到 18 點是台北的 17 點到隔天 2 點：分成兩段。
    #[test]
    fn office_hours_wrap_around_local_midnight() {
        let shown = scenes(
            "clock_display_style = world_dials\ncities = tokyo,london",
            WidgetSize::XLarge6x4,
            env(NOW_MS, 480),
        );
        let bars: Vec<&String> = shown.iter().filter(|id| id.contains("day_bar")).collect();
        assert_eq!(bars.len(), 2);
        assert!(bars[0].contains(",0.3333-0.7083@"), "{bars:?}");
        assert!(bars[1].contains(",0-0.0833,0.7083-1@"), "{bars:?}");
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

    /// 新的風格把 12 小時制寫成「下午 1:48」；小錶面放不下時由旁邊的文字寫出上下午。
    #[test]
    fn new_faces_write_the_half_of_the_day_in_chinese() {
        for size in WidgetSize::ALL {
            for style in ["dial_digits", "dial_square", "dial_simple", "big_digits"] {
                let config = format!("clock_display_style = {style}\nuse_24h = false");
                let at = env(NOW_MS, 480);
                let all = texts(&config, size, at).join("|");
                assert!(!all.contains("PM") && !all.contains("AM"), "{style}: {all}");
                let faces = scenes(&config, size, at).join("|");
                // 只有一面錶的 2×2 與窄直條是指針，跟一般時鐘一樣不寫上下午
                let hands_only = matches!(style, "dial_square" | "dial_simple")
                    && matches!(size, WidgetSize::Small2x2 | WidgetSize::Narrow1x2);
                assert!(
                    hands_only || all.contains("下午") || faces.contains(":pm"),
                    "{style} {size:?}: {all}"
                );
            }
        }
        let square = texts(
            "clock_display_style = dial_square\nuse_24h = false",
            WidgetSize::Medium4x2,
            env(NOW_MS, 480),
        );
        assert_eq!(square[0], "下午 7:56");
    }

    /// 世界錶面 1×2 只有 52 DIP 寬：最長的時間、上下午與時差各占一行，不能被省略。
    #[test]
    fn narrow_world_dial_shows_the_whole_time() {
        for city in ["honolulu", "san_francisco", "kathmandu", "auckland"] {
            for hour in 0..24 {
                let config =
                    format!("clock_display_style = world_dials\nuse_24h = false\ncities = {city}");
                let at = env(NOW_MS + hour * 3_600_000, 480);
                let all = texts(&config, WidgetSize::Narrow1x2, at);
                assert_eq!(all.len(), 4, "{all:?}");
                assert!(all[1].contains(':'), "{all:?}");
                assert!(all[2] == "上午" || all[2] == "下午", "{all:?}");
                // 時間 13 級，其餘 12 級
                assert!(crate::events::text_units(&all[1]) * 13 <= 5_200, "{all:?}");
                for note in &all[2..] {
                    assert!(crate::events::text_units(note) * 12 <= 5_200, "{all:?}");
                }
            }
        }
    }

    /// 只有 6×4 錶面右欄那麼寬（約 219 DIP）的城市列：五個字的城市也放得下時差與時間。
    #[test]
    fn compact_city_lines_never_cut_the_difference() {
        for use_24h in [true, false] {
            for hour in 0..24 {
                let c = clock(&format!(
                    "clock_display_style = dial_simple\nuse_24h = {use_24h}"
                ));
                let at = env(NOW_MS + hour * 3_600_000 + 2 * 60_000, 480);
                let face = Face::new(&c, WidgetSize::XLarge6x4, at);
                for city in cities::all() {
                    let line = visible_texts(&face.short_city_line(city));
                    assert_eq!(line.len(), 3, "{line:?}");
                    let (diff, time) = (&line[1], &line[2]);
                    let gap = if use_24h { 8 } else { 4 };
                    let time_size = if use_24h { 17 } else { 14 };
                    let units = crate::events::text_units;
                    let need = 8_400 + units(diff) * 12 + units(time) * time_size + 300 * gap;
                    assert!(need <= 21_900, "{need} {line:?}");
                }
            }
        }
    }

    /// 4×4 的八座城市：每格兩行，列與列之間才有空間；時差與「昨天」都還在。
    #[test]
    fn eight_cities_use_two_lines_each() {
        let c = clock("clock_display_style = world_clock");
        let node = c.render(WidgetSize::Large4x4, env(NOW_MS, 480));
        let children = |node: &UiNode| match node {
            UiNode::HStack { children, .. } | UiNode::VStack { children, .. } => children.clone(),
            UiNode::Sized { node, .. } => match &**node {
                UiNode::VStack { children, .. } => children.clone(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        };
        let rows: Vec<_> = children(&node)
            .iter()
            .map(children)
            .filter(|row| !row.is_empty())
            .collect();
        assert_eq!(rows.len(), 4);
        for cell in rows.iter().flatten() {
            assert_eq!(children(cell).len(), 2, "{cell:?}");
        }
        let all = texts(
            "clock_display_style = world_clock",
            WidgetSize::Large4x4,
            env(NOW_MS, 480),
        );
        for expected in ["本地", "−16 小時", "+3 小時"] {
            assert!(all.iter().any(|t| t == expected), "{all:?}");
        }
    }

    fn city(id: &str) -> &'static City {
        cities::find(id).expect("city")
    }

    /// `2026-03-08 07:00` UTC。
    fn utc(year: i64, month: u32, day: u32, hour: i64, minute: i64) -> i64 {
        days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60
    }

    fn offset(id: &str, secs: i64) -> i32 {
        city_offset_at(city(id), u64::try_from(secs).unwrap_or(0) * 1_000)
    }

    /// 每種規則在 2026 與 2027 年的切換時刻，與 Windows 時區資料（2026-12 讀出）逐一核對：
    /// 切換前一秒是舊時間，那一刻起是新時間。
    #[test]
    fn clocks_change_at_the_published_moments() {
        for (id, changes) in [
            (
                "new_york",
                [
                    (utc(2026, 3, 8, 7, 0), -240),
                    (utc(2026, 11, 1, 6, 0), -300),
                    (utc(2027, 3, 14, 7, 0), -240),
                    (utc(2027, 11, 7, 6, 0), -300),
                ],
            ),
            (
                "chicago",
                [
                    (utc(2026, 3, 8, 8, 0), -300),
                    (utc(2026, 11, 1, 7, 0), -360),
                    (utc(2027, 3, 14, 8, 0), -300),
                    (utc(2027, 11, 7, 7, 0), -360),
                ],
            ),
            (
                "denver",
                [
                    (utc(2026, 3, 8, 9, 0), -360),
                    (utc(2026, 11, 1, 8, 0), -420),
                    (utc(2027, 3, 14, 9, 0), -360),
                    (utc(2027, 11, 7, 8, 0), -420),
                ],
            ),
            (
                "seattle",
                [
                    (utc(2026, 3, 8, 10, 0), -420),
                    (utc(2026, 11, 1, 9, 0), -480),
                    (utc(2027, 3, 14, 10, 0), -420),
                    (utc(2027, 11, 7, 9, 0), -480),
                ],
            ),
            (
                "london",
                [
                    (utc(2026, 3, 29, 1, 0), 60),
                    (utc(2026, 10, 25, 1, 0), 0),
                    (utc(2027, 3, 28, 1, 0), 60),
                    (utc(2027, 10, 31, 1, 0), 0),
                ],
            ),
            (
                "berlin",
                [
                    (utc(2026, 3, 29, 1, 0), 120),
                    (utc(2026, 10, 25, 1, 0), 60),
                    (utc(2027, 3, 28, 1, 0), 120),
                    (utc(2027, 10, 31, 1, 0), 60),
                ],
            ),
            (
                "helsinki",
                [
                    (utc(2026, 3, 29, 1, 0), 180),
                    (utc(2026, 10, 25, 1, 0), 120),
                    (utc(2027, 3, 28, 1, 0), 180),
                    (utc(2027, 10, 31, 1, 0), 120),
                ],
            ),
            (
                "sydney",
                [
                    (utc(2026, 4, 4, 16, 0), 600),
                    (utc(2026, 10, 3, 16, 0), 660),
                    (utc(2027, 4, 3, 16, 0), 600),
                    (utc(2027, 10, 2, 16, 0), 660),
                ],
            ),
            (
                "adelaide",
                [
                    (utc(2026, 4, 4, 16, 30), 570),
                    (utc(2026, 10, 3, 16, 30), 630),
                    (utc(2027, 4, 3, 16, 30), 570),
                    (utc(2027, 10, 2, 16, 30), 630),
                ],
            ),
            (
                "auckland",
                [
                    (utc(2026, 4, 4, 14, 0), 720),
                    (utc(2026, 9, 26, 14, 0), 780),
                    (utc(2027, 4, 3, 14, 0), 720),
                    (utc(2027, 9, 25, 14, 0), 780),
                ],
            ),
        ] {
            // 四次切換依序交替，第一次之前等於第二次之後
            let mut before = changes[1].1;
            for (at, after) in changes {
                assert_eq!(offset(id, at - 1), before, "{id} {at}");
                assert_eq!(offset(id, at), after, "{id} {at}");
                before = after;
            }
            // 跨年時不變
            assert_eq!(offset(id, utc(2027, 1, 1, 0, 0)), changes[1].1, "{id}");
        }
    }

    /// 同一種規則的城市都在自己的當地時間切換；沒有規則的城市整年不變。
    #[test]
    fn every_city_follows_its_own_rule_all_year() {
        for c in cities::all() {
            let all: Vec<i32> = (0..365)
                .map(|day| offset(c.id, utc(2027, 1, 1, 12, 0) + day * 86_400))
                .collect();
            let summer = all.iter().filter(|m| **m == c.offset_minutes + 60).count();
            let standard = all.iter().filter(|m| **m == c.offset_minutes).count();
            assert_eq!(summer + standard, 365, "{}", c.id);
            let expected = match c.dst {
                None => 0,
                Some(DstRule::NorthAmerica) => 238,
                Some(DstRule::Europe) => 217,
                Some(DstRule::Australia) => 183,
                Some(DstRule::NewZealand) => 190,
            };
            assert!(summer.abs_diff(expected) <= 1, "{} {summer}", c.id);
        }
        // 2026 年起不再調整的城市：冬天與夏天相同
        for (id, minutes) in [("vancouver", -420), ("calgary", -360), ("phoenix", -420)] {
            assert_eq!(offset(id, utc(2026, 12, 15, 0, 0)), minutes);
            assert_eq!(offset(id, utc(2027, 7, 15, 0, 0)), minutes);
        }
    }

    /// 升級前就在桌面上的卡片：清單沒動過，每種尺寸與風格的內容都與沒有這個設定時相同。
    #[test]
    fn an_untouched_list_keeps_the_cities_shown_before() {
        let manifest = include_str!("../../manifest.toml");
        assert!(manifest.contains(&format!("default = \"{DEFAULT_CITIES}\"")));
        for size in ALL_SIZES {
            for (style, _) in STYLES {
                let style = format!("clock_display_style = {style}");
                let with_default = format!("{style}\ncities = {DEFAULT_CITIES}");
                let at = env(NOW_MS, 480);
                assert_eq!(texts(&style, size, at), texts(&with_default, size, at));
            }
        }
        let names = |size, style: &str| -> Vec<String> {
            texts(
                &format!("clock_display_style = {style}"),
                size,
                env(NOW_MS, 480),
            )
            .into_iter()
            .map(|t| t.rsplit(' ').next().unwrap_or_default().to_string())
            .filter(|t| cities::all().any(|c| c.label == t))
            .collect()
        };
        let original = ["台北", "東京", "新加坡", "倫敦", "紐約", "舊金山"];
        assert_eq!(names(WidgetSize::Tall2x4, "world_clock"), original);
        assert_eq!(
            names(WidgetSize::Small2x2, "world_clock"),
            ["台北", "東京", "舊金山"]
        );
        assert_eq!(
            names(WidgetSize::Short2x1, "world_clock"),
            ["東京", "舊金山"]
        );
        assert_eq!(
            names(WidgetSize::Medium4x2, "classic"),
            ["台北", "東京", "倫敦", "紐約"]
        );
        assert_eq!(
            names(WidgetSize::Medium4x2, "world_clock"),
            ["台北", "東京", "舊金山", "倫敦"]
        );
        let large = names(WidgetSize::Large4x4, "world_clock");
        assert_eq!(large[..6], original);
        assert_eq!(large[6..], ["雪梨", "巴黎"]);
        assert_eq!(names(WidgetSize::XLarge6x4, "world_clock").len(), 9);
    }

    /// 本地在最前面，其餘照使用者排的順序，前面的城市先放上小卡片。只放得下兩座時不列本地。
    #[test]
    fn chosen_cities_fill_every_size_in_the_chosen_order() {
        let list = "seoul,vancouver,singapore,taipei,london,mumbai,auckland,oslo,chicago,rome";
        let shown = |size, style: &str| {
            let all = texts(
                &format!("clock_display_style = {style}\ncities = {list}"),
                size,
                env(NOW_MS, 480),
            );
            all.iter()
                .map(|t| t.rsplit(' ').next().unwrap_or_default().to_string())
                .filter(|t| cities::all().any(|c| c.label == t))
                .collect::<Vec<_>>()
        };
        let mut order: Vec<&str> = list.split(',').map(|id| city(id).label).collect();
        for size in [WidgetSize::Narrow1x2, WidgetSize::Short2x1] {
            assert_eq!(shown(size, "world_clock"), order[..2], "{size:?}");
        }
        order.retain(|name| *name != "台北");
        order.insert(0, "台北");
        for (size, count) in [
            (WidgetSize::Small2x2, 3),
            (WidgetSize::Medium4x2, 4),
            (WidgetSize::Tall2x4, 6),
            (WidgetSize::Large4x4, 8),
            (WidgetSize::XLarge6x4, 9),
        ] {
            assert_eq!(shown(size, "world_clock"), order[..count], "{size:?}");
        }
        // 其他風格：本地已經是主時間，不重複；同時區但自己挑的城市照樣列出
        assert_eq!(
            shown(WidgetSize::Medium4x2, "classic"),
            ["台北", "首爾", "溫哥華", "新加坡"]
        );
    }

    /// 只選一兩座或全部移除：每種尺寸都還有本地或所選城市的時間。
    #[test]
    fn a_short_or_empty_list_still_makes_a_card() {
        for list in [
            "",
            "mumbai",
            "taipei",
            "oslo,taipei",
            "oslo,rome,seoul,chicago",
        ] {
            for size in ALL_SIZES {
                for (style, _) in STYLES {
                    let config = format!("clock_display_style = {style}\ncities = {list}");
                    let node = clock(&config).render(size, env(NOW_MS, 480));
                    let dial = node.to_flat_nodes().iter().any(|n| match &n.kind {
                        FlatNodeKind::AnalogClock { .. } => true,
                        FlatNodeKind::Image { asset_id, .. } => asset_id.starts_with("icon:dial_"),
                        _ => false,
                    });
                    assert!(
                        dial || visible_texts(&node).join("|").contains(":56")
                            || visible_texts(&node).join("|").contains(":26")
                            || visible_texts(&node).contains(&"56".to_string()),
                        "{list} {style} {size:?}"
                    );
                }
            }
        }
        // 加德滿都與台北差 2 小時 15 分
        let all = texts(
            "clock_display_style = world_clock\ncities = kathmandu",
            WidgetSize::Medium4x2,
            env(NOW_MS, 480),
        );
        assert!(all.contains(&"−2 時 15 分".to_string()), "{all:?}");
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
            // UTC+5:45 沒有代表的城市
            assert!(shown(345).is_empty(), "{style}");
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
                // 只有指針的 2×2 只有表盤；有兩面以上表盤時各自寫出城市
                let many = size != WidgetSize::Small2x2;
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

    /// 只有指針：每秒更新的只有本地那一面，其他城市在同一分鐘內不變。
    #[test]
    fn only_the_local_hands_move_every_second() {
        let faces = |config: &str, size, second: u64| {
            clock(&format!("clock_display_style = analog_hands\n{config}"))
                .render(size, env(NOW_MS + second * 1_000, 480))
                .to_flat_nodes()
                .into_iter()
                .filter(|n| matches!(n.kind, FlatNodeKind::AnalogClock { .. }))
                .map(|n| n.kind)
                .collect::<Vec<_>>()
        };
        // 新加坡與本地同時區，也不走秒針
        for config in ["", "cities = taipei,singapore,tokyo"] {
            for size in ALL_SIZES {
                let (before, after) = (faces(config, size, 1), faces(config, size, 2));
                assert_eq!(before.len() > 1, size != WidgetSize::Small2x2, "{size:?}");
                let moved = before.iter().zip(&after).filter(|(a, b)| a != b).count();
                assert_eq!(moved, 1, "{config} {size:?}");
            }
        }
        // 沒有城市：窄卡只有本地一面
        assert_eq!(faces("cities = taipei", WidgetSize::Short2x1, 1).len(), 1);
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
        c.almanac.borrow_mut().occasions = Some(vec![Moment {
            name: "記下的".to_string(),
            day: 20_800,
        }]);
        assert!(shown(NOW_MS + 1_000).iter().any(|t| t == "記下的"));
        assert!(!shown(NOW_MS + 86_400_000).iter().any(|t| t == "記下的"));
    }
}
