//! 日出日落與月相：兩種以太陽、月亮為主角的風格。
//!
//! 日出日落優先用天氣資料附的時刻；還沒有資料、或資料已過期時，城市在內建的城市表裡就在本機推算。
//! 月相完全在本機推算，不需要天氣資料；月出月落要知道位置，沒有位置就不寫。

use deskkit_sdk::cities::{self, City};
use deskkit_sdk::sky::{
    CIVIL_TWILIGHT_DEG, Moon, Quarter, SYNODIC_DAYS, moon_at, moon_name, moon_times, next_quarter,
    rough_phase, sun_crossing, sun_times,
};
use deskkit_sdk::time::civil_from_days;
use deskkit_sdk::{
    CARD_PADDING_SLIM_DIP, FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP,
    SemanticColor, UiNode, WidgetSize,
};

use super::large::{Pair, clock_text, pair_grid, pair_row, split_columns};
use super::{
    WeatherData, WeatherStyle, WeatherWidget, at_end, at_start, card, centered, column, hourly,
    note_text, spread, weekday_name,
};

/// 太陽位置每隔這麼久才重畫一次（毫秒）：曲線上約移動半個 DIP。
const SUN_STEP_MS: u64 = 5 * 60_000;
/// 月相每隔這麼久才重畫一次（毫秒）。
const MOON_STEP_MS: u64 = 60 * 60_000;
/// 一天的分鐘數。
const DAY_MINUTES: f64 = 1_440.0;
/// 6×4 月相格的欄數與天數。
const MONTH_GRID: (usize, i64) = (6, 30);

fn label(content: impl Into<String>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis: false,
    }
}

fn strong(content: impl Into<String>, size: f32) -> UiNode {
    label(content, size, 600, SemanticColor::Primary)
}

fn note(content: impl Into<String>) -> UiNode {
    note_text(content, FONT_SECONDARY_MIN_DIP, true)
}

fn middle(content: &str, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    label(format!("[center]{content}"), size, weight, color)
}

fn row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

fn slim(children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap: 0.0,
        padding: CARD_PADDING_SLIM_DIP,
        children,
    }
}

fn picture(name: &str, width: f32, height: f32) -> UiNode {
    UiNode::Image {
        asset_id: format!("icon:{name}@{width}x{height}"),
        corner_radius: 0.0,
    }
}

/// `1/22`。
fn month_day(epoch_day: i64) -> String {
    let (_, month, day) = civil_from_days(epoch_day);
    format!("{month}/{day}")
}

fn duration_text(minutes: i64) -> String {
    format!("{} 時 {} 分", minutes / 60, minutes % 60)
}

/// 離下一次日出或日落多久。畫面每五分鐘才重畫一次，只寫大約的時間。
fn until_text(minutes: i64, what: &str) -> String {
    match minutes {
        ..=4 => format!("即將{what}"),
        5..=57 => format!("約 {} 分鐘後{what}", (minutes + 2) / 5 * 5),
        _ => {
            let halves = (minutes + 15) / 30;
            let half = if halves % 2 == 1 { ".5" } else { "" };
            format!("約 {}{half} 小時後{what}", halves / 2)
        }
    }
}

/// 這張卡片所在的地方與現在。
struct Here {
    now_secs: i64,
    /// 當地相對 UTC 的分鐘數
    offset_minutes: i32,
    /// 當地的今天
    today: i64,
    /// 緯度與經度；城市不在表內時為 `None`
    place: Option<(f64, f64)>,
}

impl Here {
    /// 某一天當地午夜的 UNIX 秒。
    fn midnight(&self, day: i64) -> i64 {
        day * 86_400 - i64::from(self.offset_minutes) * 60
    }

    /// UNIX 秒在 `day` 這一天是第幾分鐘（四捨五入）。
    fn minute_of(&self, day: i64, secs: i64) -> Option<u16> {
        u16::try_from((secs - self.midnight(day) + 30).div_euclid(60))
            .ok()
            .filter(|minute| *minute < 1_440)
    }

    fn day_of(&self, secs: i64) -> i64 {
        (secs + i64::from(self.offset_minutes) * 60).div_euclid(86_400)
    }

    /// 本機推算某一天的 `(開始, 結束)`：太陽中心高於 `altitude` 度的時段。
    fn computed(&self, day: i64, altitude: Option<f64>) -> Option<(u16, u16)> {
        let place = self.place?;
        let (from, to) = match altitude {
            Some(altitude) => sun_crossing(day, place, altitude)?,
            None => sun_times(day, place.0, place.1)?,
        };
        Some((self.minute_of(day, from)?, self.minute_of(day, to)?)).filter(|(a, b)| a < b)
    }

    fn southern(&self) -> bool {
        self.place.is_some_and(|(latitude, _)| latitude < 0.0)
    }
}

/// 卡片用的一天。
#[derive(Debug, Clone, Copy)]
struct SunDay {
    day: i64,
    rise: u16,
    set: u16,
}

/// 現在到下一次日出或日落；今天的都過了、又沒有明天的時刻時為 `None`。
fn next_turn(days: &[SunDay], here: &Here) -> Option<String> {
    let turns = days
        .iter()
        .flat_map(|day| [(day.day, day.rise, "日出"), (day.day, day.set, "日落")]);
    turns
        .map(|(day, minute, what)| {
            let at = here.midnight(day) + i64::from(minute) * 60;
            (at - here.now_secs, what)
        })
        .find(|(left, _)| *left > 0)
        .map(|(left, what)| until_text(left / 60, what))
}

impl SunDay {
    fn length(self) -> i64 {
        i64::from(self.set) - i64::from(self.rise)
    }
}

/// 圖形的朗讀說明；不是太陽或月亮的圖形時為 `None`。
pub(super) fn picture_label(asset_id: &str) -> Option<String> {
    if asset_id.starts_with("icon:sun_arc:") {
        return Some("太陽目前在日出日落曲線上的位置".to_string());
    }
    let phase = asset_id.strip_prefix("icon:moon:")?;
    let phase: f64 = phase.split([':', '@']).next()?.parse().ok()?;
    let lit = (1.0 - (phase * std::f64::consts::TAU).cos()) * 50.0;
    Some(format!("月面，照亮 {lit:.0}%"))
}

impl WeatherWidget {
    /// 畫面上的太陽或月亮每隔一段時間才移動一次；其他風格恆為 0。
    pub(super) const fn sky_step(&self, now_ms: u64) -> u64 {
        match self.style {
            WeatherStyle::SunArc => now_ms / SUN_STEP_MS,
            WeatherStyle::Moon => now_ms / MOON_STEP_MS,
            _ => 0,
        }
    }

    fn city_on_the_list(&self) -> Option<&'static City> {
        let name = self
            .data
            .as_ref()
            .map_or(self.city_query.as_str(), |data| data.city.as_str());
        let id = self.city_query.to_lowercase().replace(' ', "_");
        cities::all()
            .find(|city| city.label == name || city.label == self.city_query || city.id == id)
    }

    /// 城市的位置與時區。`None` 表示不知道城市在哪個時區。
    fn here(&self, now_ms: u64) -> (Here, bool) {
        let city = self.city_on_the_list();
        let from_data = self
            .data
            .as_ref()
            .and_then(|data| data.hours.as_ref())
            .map(hourly::Hours::utc_offset_min);
        // 會調整時鐘的城市不猜目前的時差
        let known = from_data.or_else(|| {
            city.filter(|city| city.dst.is_none())
                .map(|city| city.offset_minutes)
        });
        let offset_minutes = known.unwrap_or(self.local_offset_minutes);
        let now_secs = i64::try_from(now_ms / 1_000).unwrap_or(0);
        let mut here = Here {
            now_secs,
            offset_minutes,
            today: 0,
            place: city.map(|city| city.place),
        };
        here.today = here.day_of(now_secs);
        (here, known.is_some())
    }

    /// 本機推算今天的日出與日落；不知道位置或時區時為 `None`。
    pub(super) fn local_sun(&self, now_ms: u64) -> Option<(u16, u16)> {
        let (here, known) = self.here(now_ms);
        here.computed(here.today, None).filter(|_| known)
    }

    /// 今天起 `count` 天的日出與日落；沒有的那一天略過。
    fn sun_days(here: &Here, known: bool, data: Option<&WeatherData>, count: usize) -> Vec<SunDay> {
        let compute = known && here.place.is_some();
        (0..count)
            .filter_map(|index| {
                let day = here.today + i64::try_from(index).unwrap_or(0);
                // 知道位置就在本機推算；清單外的城市才用天氣資料裡的時刻
                let (rise, set) = if compute {
                    here.computed(day, None)?
                } else {
                    data?.daily.get(index)?.sun?
                };
                Some(SunDay { day, rise, set })
            })
            .collect()
    }

    // ---- 日出日落 ----

    /// 日出日落風格；連今天的時刻都不知道時為 `None`，由呼叫端顯示「無資料」。
    #[allow(clippy::too_many_lines)]
    pub(super) fn render_sun(
        &self,
        size: WidgetSize,
        data: Option<&WeatherData>,
        now_ms: u64,
    ) -> Option<UiNode> {
        let (here, known) = self.here(now_ms);
        let days = Self::sun_days(&here, known, data, 10);
        let today = *days.first().filter(|day| day.day == here.today)?;
        let share = |minute: f64| minute / DAY_MINUTES;
        let now = here.now_secs - here.midnight(here.today);
        // 86400 以內的整數
        let now = f64::from(i32::try_from(now.clamp(0, 86_399)).unwrap_or(0)) / 86_400.0;
        let arc = |width: f32, height: f32| {
            let name = format!(
                "sun_arc:{:.4},{:.4},{now:.4}",
                share(f64::from(today.rise)),
                share(f64::from(today.set)),
            );
            picture(&name, width, height)
        };
        let next = next_turn(&days, &here);
        // 2×2 與 2×4 的標題列放不下，另外寫一行
        let narrow = size.dip_dimensions().0 < 200.0;
        let aside = next.clone().filter(|_| !narrow).map(note);
        // 在本機推算時沒有東西要更新，標題列沒有按鈕
        let heading = if known && here.place.is_some() {
            let mut children = vec![self.city_title(), UiNode::Spacer];
            children.extend(aside);
            row(6.0, children)
        } else {
            self.title_row(aside)
        };
        let next =
            next.map(|text| middle(&text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary));
        let (rise, set) = (clock_text(today.rise), clock_text(today.set));
        let block = |name: &str, value: &str| {
            column(
                0.0,
                vec![
                    middle(name, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary),
                    middle(value, 17.0, 600, SemanticColor::Primary),
                ],
            )
        };
        // 兩欄的數值要成雙：正午留給 2×4 的長清單
        let mut facts = Self::sun_facts(&here, known, today);
        if facts.len() % 2 == 1 {
            facts.retain(|(name, _)| name != "正午");
        }
        Some(match size {
            WidgetSize::Narrow1x2 => slim(vec![
                UiNode::Spacer,
                arc(52.0, 38.0),
                UiNode::Spacer,
                block("日出", &rise),
                UiNode::Spacer,
                block("日落", &set),
                UiNode::Spacer,
            ]),
            WidgetSize::Short2x1 => slim(vec![
                UiNode::Spacer,
                row(
                    10.0,
                    vec![
                        arc(62.0, 46.0),
                        column(
                            2.0,
                            vec![
                                pair_row(("日出".to_string(), rise)),
                                pair_row(("日落".to_string(), set)),
                            ],
                        ),
                    ],
                ),
                UiNode::Spacer,
            ]),
            WidgetSize::Small2x2 => {
                let mut children = vec![
                    heading,
                    UiNode::Spacer,
                    arc(128.0, 48.0),
                    UiNode::Spacer,
                    row(
                        0.0,
                        vec![block("日出", &rise), UiNode::Spacer, block("日落", &set)],
                    ),
                ];
                children.extend(next);
                card(0.0, children)
            }
            WidgetSize::Medium4x2 => card(
                0.0,
                vec![
                    heading,
                    UiNode::Spacer,
                    arc(304.0, 64.0),
                    UiNode::Spacer,
                    row(
                        0.0,
                        vec![
                            block("日出", &rise),
                            UiNode::Spacer,
                            block("白天", &duration_text(today.length())),
                            UiNode::Spacer,
                            block("日落", &set),
                        ],
                    ),
                ],
            ),
            WidgetSize::Tall2x4 => {
                let rows = Self::sun_facts(&here, known, today)
                    .into_iter()
                    .map(pair_row)
                    .collect();
                let mut children = vec![heading, arc(128.0, 70.0)];
                children.extend(next);
                children.push(UiNode::divider());
                children.push(column(0.0, spread(rows)).with_flex_share(1.0));
                card(8.0, children)
            }
            WidgetSize::Large4x4 => card(
                8.0,
                vec![
                    heading,
                    arc(304.0, 112.0),
                    pair_grid(facts),
                    UiNode::divider(),
                    column(
                        0.0,
                        vec![UiNode::Spacer, Self::sun_week(&days), UiNode::Spacer],
                    )
                    .with_flex_share(1.0),
                ],
            ),
            WidgetSize::XLarge6x4 => {
                let left = vec![
                    heading,
                    UiNode::Spacer,
                    // 與 4×4 相同的比例，兩種尺寸的弧度一樣
                    arc(272.0, 100.0),
                    UiNode::Spacer,
                    row(
                        0.0,
                        vec![
                            block("日出", &rise),
                            UiNode::Spacer,
                            block("白天", &duration_text(today.length())),
                            UiNode::Spacer,
                            block("日落", &set),
                        ],
                    ),
                    UiNode::Spacer,
                    UiNode::divider(),
                    UiNode::Spacer,
                    pair_grid(
                        Self::sun_facts(&here, known, today)
                            .into_iter()
                            .filter(|(name, _)| !matches!(name.as_str(), "日出" | "日落" | "白天"))
                            .collect(),
                    ),
                ];
                split_columns(left, Self::sun_table(&days, here.today), 272.0)
            }
        })
    }

    /// 今天的幾項時刻；曙暮光與「比昨天」要知道位置才有。
    fn sun_facts(here: &Here, known: bool, today: SunDay) -> Vec<Pair> {
        let pair = |name: &str, value: String| (name.to_string(), value);
        let noon = u16::midpoint(today.rise, today.set);
        let mut facts = vec![
            pair("日出", clock_text(today.rise)),
            pair("日落", clock_text(today.set)),
            pair("正午", clock_text(noon)),
            pair("白天", duration_text(today.length())),
        ];
        if !known {
            return facts;
        }
        if let Some((dawn, dusk)) = here.computed(here.today, Some(CIVIL_TWILIGHT_DEG)) {
            facts.push(pair("天亮", clock_text(dawn)));
            facts.push(pair("天黑", clock_text(dusk)));
        }
        let length = |day: i64| {
            let place = here.place?;
            let (rise, set) = sun_times(day, place.0, place.1)?;
            Some(set - rise)
        };
        if let Some((now, before)) = length(here.today).zip(length(here.today - 1)) {
            let change = now - before;
            let word = if change < 0 { "短" } else { "長" };
            let secs = change.abs();
            facts.push(pair(
                "比昨天",
                if secs < 60 {
                    format!("{word} {secs} 秒")
                } else {
                    format!("{word} {} 分 {} 秒", secs / 60, secs % 60)
                },
            ));
        }
        facts
    }

    /// 七天各一欄：星期、日出、日落。
    fn sun_week(days: &[SunDay]) -> UiNode {
        let cell = |content: &str, weight: u16, color: SemanticColor| {
            middle(content, FONT_SECONDARY_MIN_DIP, weight, color)
        };
        let soft = SemanticColor::Secondary;
        let mut columns =
            vec![column(4.0, vec![note(" "), note("日出"), note("日落")]).with_width(28.0)];
        columns.extend(days.iter().take(7).enumerate().map(|(index, day)| {
            let name = if index == 0 {
                "今天"
            } else {
                weekday_name(day.day)
            };
            column(
                4.0,
                vec![
                    cell(
                        name,
                        600,
                        if index == 0 {
                            SemanticColor::Primary
                        } else {
                            soft
                        },
                    ),
                    cell(&clock_text(day.rise), 500, SemanticColor::Primary),
                    cell(&clock_text(day.set), 500, SemanticColor::Primary),
                ],
            )
            .with_flex_share(1.0)
        }));
        row(2.0, columns)
    }

    /// 6×4 右欄：每天一列，星期、日期、日出、日落。
    fn sun_table(days: &[SunDay], today: i64) -> Vec<UiNode> {
        let cells = |parts: [UiNode; 4]| {
            let [name, date, rise, set] = parts;
            row(
                4.0,
                vec![
                    name.with_width(34.0),
                    date.with_width(36.0),
                    at_end(rise).with_flex_share(1.0),
                    at_end(set).with_flex_share(1.0),
                ],
            )
        };
        let mut rows = vec![cells([note(" "), note(" "), note("日出"), note("日落")])];
        rows.extend(days.iter().map(|day| {
            let is_today = day.day == today;
            let name = if is_today {
                "今天"
            } else {
                weekday_name(day.day)
            };
            cells([
                label(
                    name,
                    FONT_BODY_MIN_DIP,
                    if is_today { 600 } else { 500 },
                    SemanticColor::Primary,
                ),
                note(month_day(day.day)),
                label(
                    clock_text(day.rise),
                    FONT_BODY_MIN_DIP,
                    500,
                    SemanticColor::Primary,
                ),
                label(
                    clock_text(day.set),
                    FONT_BODY_MIN_DIP,
                    500,
                    SemanticColor::Primary,
                ),
            ])
        }));
        spread(rows)
    }

    // ---- 月相 ----

    #[allow(clippy::too_many_lines)]
    pub(super) fn render_moon(&self, size: WidgetSize, now_ms: u64) -> UiNode {
        let (here, _) = self.here(now_ms);
        let now = moon_at(here.now_secs);
        let name = moon_name(here.midnight(here.today));
        #[allow(clippy::cast_possible_truncation)]
        let lit = format!("照亮 {}%", (now.lit * 100.0).round() as i64);
        let disc = |side: f32| Self::moon_picture(now.phase, &here, side);
        let full_day = here.day_of(next_quarter(here.midnight(here.today), Quarter::Full));
        let full = match full_day - here.today {
            0 => "今天滿月".to_string(),
            1 => "明天滿月".to_string(),
            days => format!("滿月還有 {days} 天"),
        };
        match size {
            WidgetSize::Narrow1x2 => slim(vec![
                UiNode::Spacer,
                centered(vec![disc(50.0)]),
                UiNode::Spacer,
                middle(name, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary),
                middle(&lit, FONT_CAPTION_MIN_DIP, 500, SemanticColor::Secondary),
                UiNode::Spacer,
                middle("滿月", FONT_CAPTION_MIN_DIP, 500, SemanticColor::Secondary),
                middle(
                    &month_day(full_day),
                    FONT_SECONDARY_MIN_DIP,
                    600,
                    SemanticColor::Primary,
                ),
                UiNode::Spacer,
            ]),
            WidgetSize::Short2x1 => slim(vec![
                UiNode::Spacer,
                row(
                    12.0,
                    vec![
                        disc(50.0),
                        column(
                            0.0,
                            vec![
                                strong(name, FONT_BODY_MIN_DIP),
                                note(lit),
                                note(format!("滿月 {}", month_day(full_day))),
                            ],
                        ),
                    ],
                ),
                UiNode::Spacer,
            ]),
            WidgetSize::Small2x2 => card(
                0.0,
                vec![
                    centered(vec![disc(92.0)]),
                    UiNode::Spacer,
                    middle(
                        &format!("{name} · {lit}"),
                        FONT_BODY_MIN_DIP,
                        600,
                        SemanticColor::Primary,
                    ),
                    middle(&full, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary),
                ],
            ),
            WidgetSize::Medium4x2 => {
                let mut rows = Self::moon_rise_set(&here);
                rows.push(Self::next_pair(&here, Quarter::Full));
                rows.push(Self::next_pair(&here, Quarter::New));
                let right = vec![
                    row(6.0, vec![strong(name, 20.0), UiNode::Spacer, note(lit)]),
                    UiNode::Spacer,
                    column(3.0, rows.into_iter().map(pair_row).collect()),
                ];
                UiNode::HStack {
                    gap: 20.0,
                    padding: deskkit_sdk::CARD_PADDING_DIP,
                    children: vec![
                        column(0.0, vec![disc(128.0)]).with_width(128.0),
                        column(0.0, right).with_flex_share(1.0),
                    ],
                }
            }
            WidgetSize::Tall2x4 => {
                let heading = column(
                    0.0,
                    vec![
                        middle(name, 17.0, 600, SemanticColor::Primary),
                        middle(&lit, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary),
                    ],
                );
                let quarters = Self::next_quarters(&here);
                card(
                    7.0,
                    vec![
                        centered(vec![disc(124.0)]),
                        heading,
                        UiNode::divider(),
                        column(0.0, spread(quarters)).with_flex_share(1.0),
                    ],
                )
            }
            WidgetSize::Large4x4 => Self::moon_large(&here, now, name, lit),
            WidgetSize::XLarge6x4 => Self::moon_wide(&here, now, name, &lit),
        }
    }

    /// 月面；南半球看到的上下左右相反。
    fn moon_picture(phase: f64, here: &Here, side: f32) -> UiNode {
        let tilt = if here.southern() { ":180" } else { "" };
        picture(&format!("moon:{phase:.3}{tilt}"), side, side)
    }

    fn moon_rise_set(here: &Here) -> Vec<Pair> {
        let Some(place) = here.place else {
            return Vec::new();
        };
        let (rise, set) = moon_times(here.midnight(here.today), place);
        let text = |at: Option<i64>| {
            // 月亮每天晚約 50 分鐘：有些日子沒有月出或月落
            at.and_then(|at| here.minute_of(here.today, at))
                .map_or_else(|| "今天沒有".to_string(), clock_text)
        };
        vec![
            ("月出".to_string(), text(rise)),
            ("月落".to_string(), text(set)),
        ]
    }

    /// `下次滿月 …… 1/22 週五`。
    fn next_pair(here: &Here, quarter: Quarter) -> Pair {
        let day = here.day_of(next_quarter(here.midnight(here.today), quarter));
        let when = if day == here.today {
            "今天".to_string()
        } else {
            format!("{} {}", month_day(day), weekday_name(day))
        };
        let name = quarter.label().trim_end_matches('月');
        let name = match quarter {
            Quarter::Full | Quarter::New => format!("{name}月"),
            _ => name.to_string(),
        };
        (name, when)
    }

    /// 接下來四個主要月相，依日期排列：小月亮、名稱、日期。
    fn next_quarters(here: &Here) -> Vec<UiNode> {
        let mut quarters =
            Quarter::ALL.map(|quarter| (next_quarter(here.now_secs, quarter), quarter));
        quarters.sort_by_key(|(at, _)| *at);
        quarters
            .into_iter()
            .map(|(at, quarter)| {
                row(
                    7.0,
                    vec![
                        Self::moon_picture(quarter.phase(), here, 22.0),
                        label(
                            quarter.label(),
                            FONT_BODY_MIN_DIP,
                            500,
                            SemanticColor::Primary,
                        ),
                        UiNode::Spacer,
                        note(month_day(here.day_of(at))),
                    ],
                )
            })
            .collect()
    }

    /// 上一次朔的時刻。
    fn last_new(here: &Here, now: Moon) -> i64 {
        #[allow(clippy::cast_possible_truncation)]
        let back = ((now.phase * SYNODIC_DAYS + 2.0) * 86_400.0) as i64;
        next_quarter(here.now_secs - back, Quarter::New)
    }

    fn moon_age(here: &Here, now: Moon) -> String {
        #[allow(clippy::cast_precision_loss)]
        let age = (here.now_secs - Self::last_new(here, now)) as f64 / 86_400.0;
        format!("月齡 {age:.1} 天")
    }

    /// 上：大月面，旁邊是名稱與幾個時刻；下：接下來七天。
    fn moon_large(here: &Here, now: Moon, name: &str, lit: String) -> UiNode {
        let mut facts = Self::moon_rise_set(here);
        facts.extend([Quarter::Full, Quarter::New].map(|quarter| {
            let day = here.day_of(next_quarter(here.midnight(here.today), quarter));
            (Self::next_pair(here, quarter).0, month_day(day))
        }));
        let right = vec![
            UiNode::Spacer,
            strong(name, 26.0),
            note(lit),
            note(Self::moon_age(here, now)),
            UiNode::Spacer,
            column(5.0, facts.into_iter().map(pair_row).collect()),
            UiNode::Spacer,
        ];
        let week = (0..7)
            .map(|index| {
                let day = here.today + index;
                let moon = rough_phase(here.midnight(day) + 43_200);
                let (word, color) = if index == 0 {
                    ("今天", SemanticColor::Primary)
                } else {
                    (weekday_name(day), SemanticColor::Secondary)
                };
                column(
                    3.0,
                    vec![
                        centered(vec![Self::moon_picture(moon, here, 38.0)]),
                        middle(word, FONT_SECONDARY_MIN_DIP, 600, color),
                        middle(
                            &month_day(day),
                            FONT_CAPTION_MIN_DIP,
                            500,
                            SemanticColor::Secondary,
                        ),
                    ],
                )
                .with_flex_share(1.0)
            })
            .collect();
        card(
            0.0,
            vec![
                row(
                    20.0,
                    vec![
                        column(0.0, vec![Self::moon_picture(now.phase, here, 180.0)])
                            .with_width(180.0),
                        column(0.0, right).with_flex_share(1.0),
                    ],
                ),
                UiNode::Spacer,
                UiNode::divider(),
                UiNode::Spacer,
                row(0.0, week),
            ],
        )
    }

    /// 左：大月面、名稱與今天的月出月落；右：這一輪的三十天，由朔日開始。
    fn moon_wide(here: &Here, now: Moon, name: &str, lit: &str) -> UiNode {
        let mut left = vec![
            centered(vec![Self::moon_picture(now.phase, here, 204.0)]),
            UiNode::Spacer,
            middle(name, 24.0, 600, SemanticColor::Primary),
            middle(
                &format!("{lit} · {}", Self::moon_age(here, now)),
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Secondary,
            ),
        ];
        let times = Self::moon_rise_set(here);
        if !times.is_empty() {
            let line: Vec<String> = times
                .iter()
                .map(|(name, value)| format!("{name} {value}"))
                .collect();
            left.push(UiNode::Spacer);
            left.push(middle(
                &line.join("　"),
                FONT_BODY_MIN_DIP,
                600,
                SemanticColor::Primary,
            ));
        }
        let first = here.day_of(Self::last_new(here, now));
        let (columns, days) = MONTH_GRID;
        let cells: Vec<UiNode> = (first..first + days)
            .map(|day| {
                let moon = rough_phase(here.midnight(day) + 43_200);
                let (_, month, date) = civil_from_days(day);
                // 第一格與每月 1 日寫出月份
                let text = if day == first || date == 1 {
                    format!("{month}/{date}")
                } else {
                    date.to_string()
                };
                let (weight, color) = if day == here.today {
                    (600, SemanticColor::Accent)
                } else {
                    (500, SemanticColor::Secondary)
                };
                column(
                    1.0,
                    vec![
                        centered(vec![Self::moon_picture(moon, here, 27.0)]),
                        middle(&text, FONT_CAPTION_MIN_DIP, weight, color),
                    ],
                )
                .with_flex_share(1.0)
            })
            .collect();
        let mut rest = cells.into_iter();
        let mut rows = Vec::with_capacity(6);
        loop {
            let line: Vec<UiNode> = rest.by_ref().take(columns).collect();
            if line.is_empty() {
                break;
            }
            rows.push(row(0.0, line));
        }
        let next = row(
            18.0,
            [Quarter::Full, Quarter::New]
                .into_iter()
                .map(|quarter| {
                    column(0.0, vec![pair_row(Self::next_pair(here, quarter))]).with_flex_share(1.0)
                })
                .collect(),
        );
        rows.push(next);
        rows.insert(
            0,
            at_start(note_text("這一輪月相", FONT_SECONDARY_MIN_DIP, false)),
        );
        split_columns(left, spread(rows), 204.0)
    }
}

#[cfg(test)]
mod tests {
    use deskkit_sdk::{FlatNodeKind, FrameContext, ThemeMode, Widget};

    use super::*;

    /// 2026-12-25 12:00（UTC+8）。
    const NOON: u64 = 1_798_171_200_000;

    fn widget(config: &str) -> WeatherWidget {
        let mut w = WeatherWidget::default();
        assert!(w.on_init(config).is_ok());
        w
    }

    /// 某個時刻卡面上的 `(文字, 圖形)`。
    fn shown(w: &WeatherWidget, size: WidgetSize, now_ms: u64) -> (Vec<String>, Vec<String>) {
        let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        ctx.timestamp_ms = now_ms;
        let (mut texts, mut pictures) = (Vec::new(), Vec::new());
        for node in w.on_render_flat(&ctx) {
            match node.kind {
                FlatNodeKind::Text { content, .. } => {
                    texts.push(content.trim_start_matches("[center]").to_string());
                }
                FlatNodeKind::Image { asset_id, .. } => {
                    assert!(node.accessible_label.is_some(), "{asset_id}");
                    pictures.push(asset_id);
                }
                _ => {}
            }
        }
        (texts, pictures)
    }

    /// 還沒有天氣資料時，台北的日出日落在本機推算（美國海軍天文台：6:36、17:11）。
    #[test]
    fn a_known_city_has_sun_times_before_any_data() {
        let w = widget("city = 台北\ndisplay_style = sun_arc");
        for size in WidgetSize::ALL {
            let (texts, _) = shown(&w, size, NOON);
            let near = |all: [&str; 3]| texts.iter().any(|t| all.contains(&t.as_str()));
            assert!(near(["6:35", "6:36", "6:37"]), "{size:?}: {texts:?}");
            assert!(near(["17:10", "17:11", "17:12"]), "{size:?}: {texts:?}");
        }
    }

    /// 不知道城市在哪裡、也沒有資料：說沒有資料，不畫曲線。
    #[test]
    fn an_unknown_city_shows_no_curve() {
        for city in ["不存在的城市", "紐約"] {
            // 紐約會調整時鐘：沒有資料時不猜時差
            let mut w = widget(&format!("city = {city}\ndisplay_style = sun_arc"));
            w.sync_requested = false;
            for size in WidgetSize::ALL {
                let (texts, pictures) = shown(&w, size, NOON);
                assert!(pictures.iter().all(|p| !p.contains("sun_arc")), "{size:?}");
                let says_so = |t: &String| t.contains("沒有天氣資料") || t.contains("沒有資料");
                assert!(texts.iter().any(says_so), "{texts:?}");
            }
        }
    }

    /// 月相不需要天氣資料；知道位置才寫月出月落。
    #[test]
    fn the_moon_needs_no_weather_data() {
        for (city, known) in [("台北", true), ("不存在的城市", false)] {
            let w = widget(&format!("city = {city}\ndisplay_style = moon_real"));
            for size in WidgetSize::ALL {
                let (texts, pictures) = shown(&w, size, NOON);
                assert!(pictures[0].starts_with("icon:moon:0.54"), "{pictures:?}");
                assert!(texts.concat().contains("虧凸月"), "{size:?}: {texts:?}");
                assert!(texts.concat().contains("98%"), "{size:?}: {texts:?}");
            }
            let (texts, _) = shown(&w, WidgetSize::Medium4x2, NOON);
            assert_eq!(texts.contains(&"月出".to_string()), known);
            // 下一次滿月是 2027-01-22（UTC+8 為 20:17）
            assert!(texts.contains(&"1/22 週五".to_string()), "{texts:?}");
        }
    }

    /// 南半球看到的月亮上下左右相反。
    #[test]
    fn the_moon_is_upside_down_in_the_south() {
        let w = widget("city = 雪梨\ndisplay_style = moon_real");
        let (_, pictures) = shown(&w, WidgetSize::Small2x2, NOON);
        assert!(pictures[0].contains(":180@"), "{pictures:?}");
    }

    /// 不增加喚醒；太陽每五分鐘、月亮每小時才重畫一次。
    #[test]
    fn the_sky_is_redrawn_rarely() {
        let minutes = |style: &str, count: u64| {
            let mut w = widget(&format!(
                "city = 台北\ndisplay_style = {style}\n\
                 weather_live_state = 台北|21|20|54|16|0|24|15|今天,0,24,15"
            ));
            let _ = w.on_wakeup(NOON);
            w.sync_requested = false;
            (1..=count)
                .filter(|minute| {
                    let moved = w.on_wakeup(NOON + minute * 60_000);
                    // 測試沒有宿主回應：不讓逾時的重畫混進來
                    w.sync_requested = false;
                    moved
                })
                .count()
        };
        assert_eq!(minutes("sun_arc", 60), 12);
        assert_eq!(minutes("moon_real", 60), 1);
        assert_eq!(minutes("standard", 60), 0);
    }
}
