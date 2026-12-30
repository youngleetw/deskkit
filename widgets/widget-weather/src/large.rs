//! 大尺寸的版面：4×4 與 6×4。每種樣式各有自己的編排，不是把小卡放大。
//!
//! - 天氣預報：以每天的溫度區間條為主，加上逐時預報與今天的幾項數值；
//! - 只看氣溫：以 24 小時曲線為主，下方每天一欄；
//! - 詳細數值：紫外線、日落、風、氣壓、濕度、雨量等數值格，加上逐時或每日明細。
//!
//! 露點、風級與紫外線等級由收到的數值換算；沒有收到的項目不佔位置，其餘各區分用空間。

use deskkit_sdk::{
    CARD_PADDING_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize,
};

use super::hourly::{CURVE_HOURS, CurveLayout, STRIP_STEP};
use super::{
    DayForecast, FORECAST_ICON_SIZE, FORECAST_ICON_WIDTH, LARGE_HERO_ICON, LARGE_HERO_TEMP,
    METRIC_ICON_SIZE, MISSING, NO_FORECAST, RAIN_LABEL, RowLayout, TITLE_GAP, WeatherData,
    WeatherStyle, WeatherWidget, at_end, at_start, body_text, card, centered, column,
    forecast_day_label, icon_text, missing_text, note_text, percent_text, rain_cell, spread,
    value_with_unit,
};

/// 分區之間的距離 (DIP)。
const SECTION_GAP: f32 = 5.0;
/// 數值格的數值字級 (DIP)。
const TILE_VALUE_SIZE: f32 = 17.0;
/// 4×4 的預報天數。
const LARGE_DAYS: usize = 6;
/// 4×4 逐時列與 6×4 左欄的格數，每格相隔兩小時。
const STRIP_COLUMNS: usize = 6;
/// 6×4 的預報天數（宿主提供的全部）。
pub(super) const WIDE_DAYS: usize = 10;
/// 6×4 詳細數值右欄的預報天數。
const WIDE_TABLE_DAYS: usize = 6;
/// 6×4 兩欄之間的距離 (DIP)；中間是分隔線。
const WIDE_COLUMN_GAP: f32 = 16.0;
/// 6×4 左欄的寬度 (DIP)：放得下六格逐時預報與兩欄數值。
const WIDE_LEFT: f32 = 214.0;
/// 每日明細表中天氣描述欄的寬度 (DIP)：四個字。
const DESC_COLUMN: f32 = 50.0;

/// 蒲福風級的下限（km/h）與名稱。
const BEAUFORT: [(u16, &str); 13] = [
    (0, "無風"),
    (1, "軟風"),
    (6, "輕風"),
    (12, "微風"),
    (20, "和風"),
    (29, "清風"),
    (39, "強風"),
    (50, "疾風"),
    (62, "大風"),
    (75, "烈風"),
    (89, "狂風"),
    (103, "暴風"),
    (118, "颶風"),
];

/// 風速對應的風級說明，例如「3 級微風」。
pub(super) fn wind_level(kmh: u16) -> String {
    let (level, name) = BEAUFORT
        .iter()
        .enumerate()
        .rev()
        .find(|(_, (from, _))| kmh >= *from)
        .map_or((0, "無風"), |(level, (_, name))| (level, *name));
    format!("{level} 級{name}")
}

/// 風的來向，八個方位。
pub(super) fn wind_direction(degrees: u16) -> &'static str {
    const NAMES: [&str; 8] = [
        "北風",
        "東北風",
        "東風",
        "東南風",
        "南風",
        "西南風",
        "西風",
        "西北風",
    ];
    NAMES[usize::from((degrees % 360 * 2 + 45) / 90) % 8]
}

/// 風速格的說明：「東北風 陣風 31」；兩項都沒有時為 `None`。
fn wind_note(data: &WeatherData) -> Option<String> {
    let gust = data.gust_kmh.map(|v| format!("陣風 {v}"));
    let direction = data.wind_dir_deg.map(|deg| wind_direction(deg).to_string());
    let parts: Vec<String> = direction.into_iter().chain(gust).collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// 世界衛生組織的紫外線等級。
pub(super) const fn uv_level(index: u8) -> &'static str {
    match index {
        0..=2 => "低量",
        3..=5 => "中量",
        6..=7 => "高量",
        8..=10 => "過量",
        _ => "危險",
    }
}

/// 由氣溫與相對濕度換算露點（Magnus 公式，四捨五入到整數 °C）；濕度為 0 時沒有意義。
pub(super) fn dew_point_c(temp_c: i32, humidity_pct: u8) -> Option<i32> {
    const A: f64 = 17.625;
    const B: f64 = 243.04;
    let t = f64::from(temp_c);
    if humidity_pct == 0 || t <= -B {
        return None;
    }
    let gamma = (f64::from(humidity_pct) / 100.0).ln() + A * t / (B + t);
    let dew = B * gamma / (A - gamma);
    #[allow(clippy::cast_possible_truncation)]
    dew.is_finite().then(|| dew.round() as i32)
}

/// 當地午夜起的分鐘數寫成 `17:08`。
pub(super) fn clock_text(minutes: u16) -> String {
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

/// 能見度：一公里以下寫公尺。
fn distance_text(meters: u16) -> String {
    if meters < 1_000 {
        format!("{meters} m")
    } else {
        format!("{} km", (u32::from(meters) + 500) / 1_000)
    }
}

/// 一項數值與一句說明。
pub(super) struct Fact {
    kind: FactKind,
    pub(super) icon: &'static str,
    pub(super) color: SemanticColor,
    pub(super) label: &'static str,
    pub(super) value: String,
    note: String,
}

impl Fact {
    /// 只留名稱與數值。
    pub(super) fn into_pair(self) -> Pair {
        (self.label.to_string(), self.value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FactKind {
    FeelsLike,
    Humidity,
    Rain,
    Wind,
    Uv,
    Sun,
    Pressure,
}

/// 名稱與內容。
pub(super) type Pair = (String, String);

fn value_text(value: String) -> UiNode {
    if value == MISSING {
        return missing_text(FONT_SECONDARY_MIN_DIP, SemanticColor::Primary);
    }
    UiNode::Text {
        content: value,
        size: FONT_SECONDARY_MIN_DIP,
        weight: 600,
        color: SemanticColor::Primary,
        tabular_nums: true,
        ellipsis: false,
    }
}

/// 「名稱 …… 內容」一列。
pub(super) fn pair_row((label, value): Pair) -> UiNode {
    UiNode::HStack {
        gap: TITLE_GAP,
        padding: 0.0,
        children: vec![
            note_text(label, FONT_SECONDARY_MIN_DIP, true),
            UiNode::Spacer,
            value_text(value),
        ],
    }
}

/// 兩欄的「名稱 …… 內容」，由左而右、由上而下。
pub(super) fn pair_grid(items: Vec<Pair>) -> UiNode {
    let mut columns = [Vec::new(), Vec::new()];
    for (index, item) in items.into_iter().enumerate() {
        columns[index % 2].push(pair_row(item));
    }
    UiNode::HStack {
        gap: 18.0,
        padding: 0.0,
        children: columns
            .into_iter()
            .map(|rows| column(5.0, rows).with_flex_share(1.0))
            .collect(),
    }
}

/// 一區內容；`grow` 時取得其餘高度。
struct Section {
    node: UiNode,
    grow: bool,
}

const fn fixed(node: UiNode) -> Section {
    Section { node, grow: false }
}

const fn growing(node: UiNode) -> Section {
    Section { node, grow: true }
}

/// 各區以細分隔線隔開。
fn sections(title: Option<UiNode>, parts: Vec<Section>) -> Vec<UiNode> {
    let mut children = Vec::from_iter(title);
    for (index, Section { node, grow }) in parts.into_iter().enumerate() {
        if index > 0 {
            children.push(UiNode::divider());
        }
        children.push(if grow {
            node.with_flex_share(1.0)
        } else {
            node
        });
    }
    children
}

impl WeatherWidget {
    /// 今天的各項數值，順序固定；宿主沒有提供的不列。
    pub(super) fn facts(&self, data: &WeatherData) -> Vec<Fact> {
        let today = data.daily.first();
        let mut out = Vec::with_capacity(8);
        let mut push = |kind, icon, color, label, value: Option<String>, note: Option<String>| {
            if let Some(value) = value {
                out.push(Fact {
                    kind,
                    icon,
                    color,
                    label,
                    value,
                    note: note.unwrap_or_default(),
                });
            }
        };
        push(
            FactKind::FeelsLike,
            "thermometer",
            SemanticColor::Warning,
            "體感",
            data.feels_like_c.map(|c| self.format_temp(c)),
            data.feels_like_c.map(|c| self.feels_note(data.temp_c, c)),
        );
        push(
            FactKind::Humidity,
            "drop",
            SemanticColor::Water,
            "濕度",
            data.humidity_pct.map(|h| format!("{h}%")),
            data.humidity_pct
                .and_then(|h| dew_point_c(data.temp_c, h))
                .map(|dew| format!("露點 {}", self.format_temp(dew))),
        );
        push(
            FactKind::Rain,
            "umbrella",
            SemanticColor::Water,
            RAIN_LABEL,
            // 只缺今天時寫「--」（未知不是 0%）；每天都沒有時不列
            data.daily
                .iter()
                .any(|day| day.rain_pct.is_some())
                .then(|| percent_text(data.rain_today())),
            today
                .and_then(|d| d.rain_tenths_mm)
                .map(|mm| format!("雨量 {}.{} mm", mm / 10, mm % 10)),
        );
        push(
            FactKind::Wind,
            "breeze",
            SemanticColor::Secondary,
            "風速",
            data.wind_kmh.map(|v| format!("{v} km/h")),
            wind_note(data).or_else(|| data.wind_kmh.map(wind_level)),
        );
        push(
            FactKind::Uv,
            "sun",
            SemanticColor::Warning,
            "紫外線",
            today.and_then(|d| d.uv_index).map(|uv| uv.to_string()),
            today
                .and_then(|d| d.uv_index)
                .map(|uv| uv_level(uv).to_string()),
        );
        let sun = today.and_then(|d| d.sun);
        push(
            FactKind::Sun,
            "moon",
            SemanticColor::Secondary,
            "日落",
            sun.map(|(_, set)| clock_text(set)),
            sun.map(|(rise, _)| format!("日出 {}", clock_text(rise))),
        );
        push(
            FactKind::Pressure,
            "barometer",
            SemanticColor::Secondary,
            "氣壓",
            data.pressure_hpa.map(|v| format!("{v} hPa")),
            data.visibility_m
                .map(|m| format!("能見度 {}", distance_text(m))),
        );
        out
    }

    /// 依 `kinds` 的順序挑出收到的數值。
    pub(super) fn pick_facts(&self, data: &WeatherData, kinds: &[FactKind]) -> Vec<Fact> {
        let mut facts = self.facts(data);
        kinds
            .iter()
            .filter_map(|kind| {
                let at = facts.iter().position(|fact| fact.kind == *kind)?;
                Some(facts.swap_remove(at))
            })
            .collect()
    }

    /// 體感與氣溫差幾度（照畫面上的數字相減，華氏也一致）。
    fn feels_note(&self, temp_c: i32, feels_c: i32) -> String {
        let shown = |c| -> i32 {
            self.format_temp(c)
                .trim_end_matches('°')
                .parse()
                .unwrap_or(c)
        };
        match shown(feels_c) - shown(temp_c) {
            0 => "同氣溫".to_string(),
            d if d > 0 => format!("比氣溫高 {d}°"),
            d => format!("比氣溫低 {}°", -d),
        }
    }

    /// 日出與日落兩行，用在現況右側。
    fn sun_pairs(data: &WeatherData) -> Vec<Pair> {
        data.daily
            .first()
            .and_then(|d| d.sun)
            .map(|(rise, set)| {
                vec![
                    ("日出".to_string(), clock_text(rise)),
                    ("日落".to_string(), clock_text(set)),
                ]
            })
            .unwrap_or_default()
    }

    /// 體感與氣溫描述各一行：今天的高低溫已經在同一張卡片的每日預報裡，不重複。
    fn feels_lines(&self, data: &WeatherData) -> Vec<UiNode> {
        let Some(feels) = data.feels_like_c.filter(|_| !data.daily.is_empty()) else {
            return self.summary_lines(data);
        };
        let mut lines = Vec::from_iter(Self::desc_text(data, FONT_BODY_MIN_DIP));
        lines.push(note_text(
            format!("體感 {}", self.format_temp(feels)),
            FONT_SECONDARY_MIN_DIP,
            true,
        ));
        lines
    }

    /// 描述，下一行是體感與今天的高低溫。
    fn feels_and_range(&self, data: &WeatherData) -> Vec<UiNode> {
        let feels = data
            .feels_like_c
            .map(|c| format!("體感 {}", self.format_temp(c)));
        let range = data.today_high_c.or(data.today_low_c).map(|_| {
            format!(
                "最高 {}  最低 {}",
                self.temp_or_missing(data.today_high_c),
                self.temp_or_missing(data.today_low_c)
            )
        });
        let parts: Vec<String> = feels.into_iter().chain(range).collect();
        let mut lines = Vec::from_iter(Self::desc_text(data, FONT_BODY_MIN_DIP));
        if !parts.is_empty() {
            lines.push(note_text(parts.join(" · "), FONT_SECONDARY_MIN_DIP, true));
        }
        lines
    }

    /// 現況：氣溫、圖示與兩行說明 `lines`；`extras` 在右緣，一項一列、內容靠右對齊。
    fn summary(&self, data: &WeatherData, lines: Vec<UiNode>, extras: Vec<Pair>) -> UiNode {
        let mut children = vec![self.hero_temp(data, LARGE_HERO_TEMP)];
        children.extend(Self::hero_icon_beside(
            data,
            LARGE_HERO_ICON,
            LARGE_HERO_TEMP,
        ));
        children.push(column(2.0, lines));
        if !extras.is_empty() {
            let rows = extras.into_iter().map(|(label, value)| {
                at_end(UiNode::HStack {
                    gap: TITLE_GAP,
                    padding: 0.0,
                    children: vec![
                        note_text(label, FONT_SECONDARY_MIN_DIP, true),
                        value_text(value),
                    ],
                })
            });
            children.push(column(2.0, rows.collect()));
        }
        UiNode::HStack {
            gap: 10.0,
            padding: 0.0,
            children,
        }
    }

    /// 數值格：每格是圖示與名稱、數值、說明三行，一列 `columns` 格。
    fn tiles(facts: Vec<Fact>, columns: usize) -> Vec<UiNode> {
        let mut rows = Vec::new();
        let mut facts = facts.into_iter().peekable();
        while facts.peek().is_some() {
            let mut cells: Vec<UiNode> = facts
                .by_ref()
                .take(columns)
                .map(|fact| {
                    let name = UiNode::HStack {
                        gap: 4.0,
                        padding: 0.0,
                        children: vec![
                            icon_text(fact.icon, fact.color, METRIC_ICON_SIZE),
                            note_text(fact.label, FONT_SECONDARY_MIN_DIP, false),
                        ],
                    };
                    let mut value = value_with_unit(&fact.value, TILE_VALUE_SIZE);
                    value.push(UiNode::Spacer);
                    let mut lines = vec![
                        at_start(name),
                        UiNode::HStack {
                            gap: 0.0,
                            padding: 0.0,
                            children: value,
                        },
                    ];
                    if !fact.note.is_empty() {
                        lines.push(at_start(note_text(fact.note, FONT_SECONDARY_MIN_DIP, true)));
                    }
                    column(0.0, lines).with_flex_share(1.0)
                })
                .collect();
            // 最後一列不滿時補空格，各欄左緣仍對齊
            while cells.len() < columns {
                cells.push(column(0.0, Vec::new()).with_flex_share(1.0));
            }
            rows.push(UiNode::HStack {
                gap: 10.0,
                padding: 0.0,
                children: cells,
            });
        }
        rows
    }

    pub(super) fn day_label(&self, data: &WeatherData, index: usize, now_ms: u64) -> String {
        let label = data.daily.get(index).map_or("", |d| d.label.as_str());
        forecast_day_label(index, label, self.city_today(data, now_ms))
    }

    /// 每天一欄：星期、圖示、最高溫與最低溫。
    fn day_cells(&self, data: &WeatherData, count: usize, now_ms: u64) -> UiNode {
        let cells = data.daily.iter().take(count).enumerate();
        UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: cells
                .map(|(index, day)| {
                    column(
                        1.0,
                        vec![
                            centered(vec![body_text(
                                self.day_label(data, index, now_ms),
                                FONT_BODY_MIN_DIP,
                            )]),
                            centered(vec![Self::day_icon(day)]),
                            centered(vec![body_text(
                                self.temp_or_missing(day.high_c),
                                FONT_BODY_MIN_DIP,
                            )]),
                            centered(vec![note_text(
                                self.temp_or_missing(day.low_c),
                                FONT_BODY_MIN_DIP,
                                true,
                            )]),
                        ],
                    )
                    .with_flex_share(1.0)
                })
                .collect(),
        }
    }

    fn day_icon(day: &DayForecast) -> UiNode {
        Self::wmo_visual(day.wmo_code).map_or_else(
            || note_text(MISSING, FORECAST_ICON_SIZE, false),
            |(icon, _, color)| icon_text(icon, color, FORECAST_ICON_SIZE),
        )
    }

    /// 每日明細表：星期、圖示、描述、降雨機率與高低溫。
    fn day_table(&self, data: &WeatherData, count: usize, now_ms: u64) -> Vec<UiNode> {
        let days: Vec<DayForecast> = data.daily.iter().take(count).cloned().collect();
        let temps = self.padded_temps(&days);
        let rain = days.iter().any(|day| day.rain_pct.is_some());
        days.iter()
            .zip(temps)
            .enumerate()
            .map(|(index, (day, (low, high)))| {
                let mut children = vec![
                    body_text(self.day_label(data, index, now_ms), FONT_BODY_MIN_DIP),
                    Self::day_icon(day).with_width(FORECAST_ICON_WIDTH),
                    note_text(
                        Self::wmo_visual(day.wmo_code).map_or("", |(_, desc, _)| desc),
                        FONT_SECONDARY_MIN_DIP,
                        false,
                    )
                    .with_width(DESC_COLUMN),
                    UiNode::Spacer,
                ];
                if rain {
                    children.push(rain_cell(day.rain_pct));
                }
                children.push(note_text(low, FONT_BODY_MIN_DIP, true));
                children.push(body_text(high, FONT_BODY_MIN_DIP));
                UiNode::HStack {
                    gap: 7.0,
                    padding: 0.0,
                    children,
                }
            })
            .collect()
    }

    fn day_bars(&self, data: &WeatherData, count: usize, now_ms: u64) -> UiNode {
        column(
            0.0,
            spread(self.forecast_rows(data, (0, count), now_ms, RowLayout::RangeBar)),
        )
    }

    /// 4×4。
    pub(super) fn render_large(&self, data: &WeatherData, now_ms: u64) -> UiNode {
        let (width, _) = WidgetSize::Large4x4.content_dimensions();
        let mut parts = Vec::with_capacity(4);
        let mut title_note = Self::rain_note(data);
        match self.style {
            WeatherStyle::Standard | WeatherStyle::SunArc | WeatherStyle::Moon => {
                // 降雨機率已經在逐時列與「今天」那一列；標題列改寫日落，右側只留兩行
                title_note = None;
                let mut extras = Vec::new();
                if self.show_details {
                    title_note = Self::sun_pairs(data).pop().map(|(name, at)| {
                        note_text(format!("{name} {at}"), FONT_SECONDARY_MIN_DIP, true)
                    });
                    let facts = self.pick_facts(data, &[FactKind::Humidity, FactKind::Wind]);
                    extras.extend(facts.into_iter().map(Fact::into_pair));
                }
                parts.push(fixed(self.summary(data, self.feels_lines(data), extras)));
                parts.extend(self.hour_strip(data, STRIP_COLUMNS, now_ms).map(fixed));
                if !data.daily.is_empty() {
                    parts.push(growing(self.day_bars(data, LARGE_DAYS, now_ms)));
                }
            }
            WeatherStyle::Minimal => {
                let extras = Self::sun_pairs(data);
                parts.push(fixed(self.summary(data, self.feels_lines(data), extras)));
                let layout = CurveLayout {
                    width,
                    hours: CURVE_HOURS,
                    marks: 7,
                    icons: true,
                    rain_chart: false,
                };
                let curve = self.day_curve(data, layout, now_ms);
                if curve.is_some() {
                    parts.extend(curve.map(growing));
                    if !data.daily.is_empty() {
                        parts.push(fixed(self.day_cells(data, LARGE_DAYS, now_ms)));
                    }
                } else if !data.daily.is_empty() {
                    parts.push(growing(self.day_bars(data, LARGE_DAYS, now_ms)));
                }
            }
            WeatherStyle::Metrics => {
                title_note = None;
                parts.push(fixed(self.summary(
                    data,
                    self.feels_and_range(data),
                    Vec::new(),
                )));
                let facts = self.pick_facts(
                    data,
                    &[
                        FactKind::Humidity,
                        FactKind::Wind,
                        FactKind::Rain,
                        FactKind::Uv,
                        FactKind::Sun,
                        FactKind::Pressure,
                    ],
                );
                let strip = self.hour_strip(data, STRIP_COLUMNS, now_ms);
                if !facts.is_empty() {
                    let tiles = column(0.0, spread(Self::tiles(facts, 3)));
                    // 有逐時列時由數值格取得其餘高度，否則由每日明細取得
                    parts.push(Section {
                        node: tiles,
                        grow: strip.is_some() || data.daily.is_empty(),
                    });
                }
                if strip.is_some() {
                    parts.extend(strip.map(fixed));
                } else if !data.daily.is_empty() {
                    parts.push(growing(column(
                        0.0,
                        spread(self.day_table(data, LARGE_DAYS, now_ms)),
                    )));
                }
            }
        }
        if data.daily.is_empty() && data.hours.is_none() {
            parts.push(growing(no_forecast()));
        }
        card(
            SECTION_GAP,
            sections(Some(self.title_row(title_note)), parts),
        )
    }

    /// 6×4。
    pub(super) fn render_wide(&self, data: &WeatherData, now_ms: u64) -> UiNode {
        if data.daily.is_empty() && data.hours.is_none() {
            let parts = vec![
                fixed(self.summary(data, self.summary_lines(data), Vec::new())),
                growing(no_forecast()),
            ];
            let title = self.title_row(Self::rain_note(data));
            return card(SECTION_GAP, sections(Some(title), parts));
        }
        match self.style {
            WeatherStyle::Standard | WeatherStyle::SunArc | WeatherStyle::Moon => {
                self.render_wide_standard(data, now_ms)
            }
            WeatherStyle::Minimal => self.render_wide_minimal(data, now_ms),
            WeatherStyle::Metrics => self.render_wide_metrics(data, now_ms),
        }
    }

    /// 6×4 天氣預報：左欄是現況、接下來十小時與今天的數值，右欄是十天的溫度區間條。
    fn render_wide_standard(&self, data: &WeatherData, now_ms: u64) -> UiNode {
        let layout = CurveLayout {
            width: WIDE_LEFT,
            hours: STRIP_STEP * (STRIP_COLUMNS - 1),
            marks: STRIP_COLUMNS,
            icons: true,
            rain_chart: false,
        };
        let curve = self.day_curve(data, layout, now_ms);
        let has_curve = curve.is_some();
        // 右欄的「今天」已經有高低溫與降雨機率：把高度讓給逐時預報
        let listed = has_curve && !data.daily.is_empty() && data.feels_like_c.is_some();
        let mut now = vec![self.hero_row(data, LARGE_HERO_TEMP, 32, false)];
        now.extend(if listed {
            self.feels_lines(data)
        } else {
            self.summary_lines(data)
        });
        let mut parts = vec![fixed(column(2.0, now))];
        parts.extend(curve.map(growing));
        let kinds: &[FactKind] = match (self.show_details, listed) {
            (false, _) => &[],
            (true, true) => &[FactKind::Humidity, FactKind::Wind],
            (true, false) => &[
                FactKind::FeelsLike,
                FactKind::Humidity,
                FactKind::Rain,
                FactKind::Wind,
            ],
        };
        let facts = self.pick_facts(data, kinds);
        if has_curve || facts.is_empty() {
            let mut pairs: Vec<Pair> = facts.into_iter().map(Fact::into_pair).collect();
            pairs.extend(Self::sun_pairs(data));
            if !pairs.is_empty() {
                parts.push(fixed(pair_grid(pairs)));
            }
        } else {
            // 沒有逐時資料：數值格取代曲線的位置
            let mut facts = facts;
            let mut filled = data.clone();
            if let Some(today) = filled.daily.first_mut() {
                // 舊格式沒有日出日落：和日照風格一樣在本機推算
                today.sun = today.sun.or_else(|| self.local_sun(now_ms));
            }
            facts.extend(self.pick_facts(&filled, &[FactKind::Uv, FactKind::Sun]));
            parts.push(growing(Self::tile_block(facts)));
        }
        let caption = format!("{} 日預報", data.daily.len().min(WIDE_DAYS));
        Self::two_columns(
            self.city_row(),
            sections(None, parts),
            self.wide_caption(caption),
            vec![self.day_bars(data, WIDE_DAYS, now_ms).with_flex_share(1.0)],
        )
    }

    /// 6×4 只看氣溫：上半是橫跨全寬的 24 小時曲線，下半每天一欄。
    fn render_wide_minimal(&self, data: &WeatherData, now_ms: u64) -> UiNode {
        let (width, _) = WidgetSize::XLarge6x4.content_dimensions();
        let layout = CurveLayout {
            width,
            hours: CURVE_HOURS,
            marks: 9,
            icons: false,
            rain_chart: true,
        };
        let extras = Self::sun_pairs(data);
        let mut parts = vec![fixed(self.summary(data, self.feels_lines(data), extras))];
        let curve = self.day_curve(data, layout, now_ms);
        if curve.is_some() {
            parts.extend(curve.map(growing));
            if !data.daily.is_empty() {
                parts.push(fixed(self.day_cells(data, WIDE_DAYS, now_ms)));
            }
        } else {
            parts.push(growing(self.day_bars(data, WIDE_DAYS, now_ms)));
        }
        let title = self.title_row(Self::rain_note(data));
        card(SECTION_GAP, sections(Some(title), parts))
    }

    /// 兩欄的數值格：三列時平均分布，較少時靠上、空白留在最下面。
    fn tile_block(facts: Vec<Fact>) -> UiNode {
        let mut rows = Self::tiles(facts, 2);
        if rows.len() > 2 {
            return column(0.0, spread(rows));
        }
        rows.push(UiNode::Spacer);
        column(12.0, rows)
    }

    /// 6×4 詳細數值：左欄六個數值格，右欄 24 小時曲線與每日明細表。
    fn render_wide_metrics(&self, data: &WeatherData, now_ms: u64) -> UiNode {
        let facts = self.pick_facts(
            data,
            &[
                FactKind::Humidity,
                FactKind::Rain,
                FactKind::Uv,
                FactKind::Wind,
                FactKind::Sun,
                FactKind::Pressure,
            ],
        );
        let mut left = vec![self.summary(data, self.feels_lines(data), Vec::new())];
        if !facts.is_empty() {
            left.push(UiNode::divider());
            left.push(Self::tile_block(facts).with_flex_share(1.0));
        }
        let (width, _) = WidgetSize::XLarge6x4.content_dimensions();
        let layout = CurveLayout {
            width: width - WIDE_LEFT - 2.0 * WIDE_COLUMN_GAP - 1.0,
            hours: CURVE_HOURS,
            marks: 7,
            icons: false,
            rain_chart: true,
        };
        let mut parts = Vec::with_capacity(2);
        let curve = self.day_curve(data, layout, now_ms);
        let caption = if curve.is_some() {
            "24 小時".to_string()
        } else {
            format!("{} 日預報", data.daily.len())
        };
        parts.extend(curve.map(growing));
        if !data.daily.is_empty() {
            let rows = self.day_table(data, WIDE_TABLE_DAYS, now_ms);
            parts.push(if parts.is_empty() {
                growing(column(0.0, spread(rows)))
            } else {
                fixed(column(1.0, rows))
            });
        }
        Self::two_columns(
            self.city_row(),
            left,
            self.wide_caption(caption),
            sections(None, parts),
        )
    }

    /// 城市與狀態，沒有按鈕（6×4 的按鈕在右欄）。
    fn city_row(&self) -> UiNode {
        let mut children = vec![self.city_title()];
        children.extend(self.status_node());
        children.push(UiNode::Spacer);
        UiNode::HStack {
            gap: TITLE_GAP,
            padding: 0.0,
            children,
        }
    }

    /// 6×4 右欄的小標與更新按鈕。
    fn wide_caption(&self, text: String) -> UiNode {
        UiNode::HStack {
            gap: TITLE_GAP,
            padding: 0.0,
            children: vec![
                note_text(text, FONT_SECONDARY_MIN_DIP, true),
                UiNode::Spacer,
                self.refresh.button(),
            ],
        }
    }

    /// 6×4 的骨架：左欄｜垂直細分隔線｜右欄。左欄寬度固定，分隔線不隨內容長短移動。
    fn two_columns(
        left_title: UiNode,
        left: Vec<UiNode>,
        right_title: UiNode,
        right: Vec<UiNode>,
    ) -> UiNode {
        let stack = |title, mut body: Vec<UiNode>| {
            body.insert(0, title);
            column(SECTION_GAP, body)
        };
        UiNode::HStack {
            gap: WIDE_COLUMN_GAP,
            padding: CARD_PADDING_DIP,
            children: vec![
                stack(left_title, left).with_width(WIDE_LEFT),
                UiNode::v_divider(),
                stack(right_title, right).with_flex_share(1.0),
            ],
        }
    }
}

/// 6×4 的兩欄骨架，左欄寬度固定。
pub(super) fn split_columns(left: Vec<UiNode>, right: Vec<UiNode>, left_width: f32) -> UiNode {
    UiNode::HStack {
        gap: WIDE_COLUMN_GAP,
        padding: CARD_PADDING_DIP,
        children: vec![
            column(0.0, left).with_width(left_width),
            UiNode::v_divider(),
            column(0.0, right).with_flex_share(1.0),
        ],
    }
}

/// 只收到現況時，其餘空間的說明。
fn no_forecast() -> UiNode {
    column(
        0.0,
        vec![
            UiNode::Spacer,
            centered(vec![note_text(NO_FORECAST, FONT_BODY_MIN_DIP, false)]),
            UiNode::Spacer,
        ],
    )
}
