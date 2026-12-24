//! 時鐘的 4×4 與 6×4：主時間只佔一角，其餘放其他時區、日期、農曆與日出日落。

use deskkit_sdk::{CARD_GAP_COMPACT_DIP, FONT_BODY_MIN_DIP, SemanticColor, UiNode, WidgetSize};

use super::{CITIES, City, DayCache, Face, MORE_CITIES, Style, city_offset_at, dial};
use crate::almanac::{
    DayStyle, current_term, fact, ganzhi_year, holidays_from, iso_week, moment_line, month,
    moon_phase, section, terms_from, tile, week,
};
use crate::astro::sun_times;
use crate::lunar::{format_lunar_short, lunar_from_epoch_day};
use crate::shared::{
    caption, card, card_row, flexible_text, hstack, text, title, vstack, weekday_text,
};
use deskkit_sdk::time::{LocalDateTime, days_from_civil};

/// 任一版面最多列出幾個節日與節氣。
pub(super) const MAX_OCCASIONS: usize = 4;

/// 分區之間的間距（細線上下各一份）。
const GAP: f32 = 9.0;

const NO_MARKS: &dyn Fn(i64) -> bool = &|_| false;

impl Face<'_> {
    pub(super) fn large(&self) -> UiNode {
        let wide = self.size == WidgetSize::XLarge6x4;
        match (self.clock.style, wide) {
            (Style::Classic, false) => self.classic_large(),
            (Style::Classic, true) => self.classic_wide(),
            (Style::WorldClock, false) => self.world_grid(2, 8),
            (Style::WorldClock, true) => self.world_grid(3, 9),
            (Style::MinimalGiant, false) => self.giant_large(),
            (Style::MinimalGiant, true) => self.giant_wide(),
            (Style::EditorialLunar, false) => self.lunar_large(),
            (Style::EditorialLunar, true) => self.lunar_wide(),
            (Style::AnalogFull, false) => self.analog_large(),
            (Style::AnalogFull, true) => self.analog_wide(),
            (Style::AnalogHands, false) => self.faces(2, 2),
            (Style::AnalogHands, true) => self.faces(3, 2),
            (Style::Digits, false) => self.figures_large(),
            (Style::Digits, true) => self.figures_wide(),
        }
    }

    // ---- 資料 ----

    fn now(&self) -> LocalDateTime {
        LocalDateTime::from_unix_ms(self.env.now_ms, self.env.offset_minutes)
    }

    /// 今天已經推算過的就沿用，否則以 `make` 推算並記下。
    fn once_a_day<T: Clone>(
        &self,
        slot: impl FnOnce(&mut DayCache) -> &mut Option<T>,
        make: impl FnOnce() -> T,
    ) -> T {
        let today = Some(self.now().epoch_day);
        let mut cache = self.clock.almanac.take();
        if cache.day != today {
            cache = DayCache {
                day: today,
                ..DayCache::default()
            };
        }
        let value = slot(&mut cache).get_or_insert_with(make).clone();
        self.clock.almanac.replace(cache);
        value
    }

    fn term(&self) -> Option<&'static str> {
        let make = || current_term(self.now().epoch_day).unwrap_or_default();
        Some(self.once_a_day(|c| &mut c.term, make)).filter(|term| !term.is_empty())
    }

    /// 本機時區對應的城市；不在城市表內時為 `None`。
    fn local_city(&self) -> Option<&'static City> {
        CITIES.iter().find(|city| city.label == self.local_label)
    }

    /// 其他時區的城市：原本的六座維持原來的順序，空位再依序補上其他城市。
    fn cities(&self, count: usize, same_zone: bool) -> Vec<&'static City> {
        CITIES
            .iter()
            .chain(&MORE_CITIES)
            .filter(|city| {
                city.label != self.local_label
                    && (same_zone
                        || city_offset_at(city, self.env.now_ms) != self.env.offset_minutes)
            })
            .take(count)
            .collect()
    }

    /// 某城市當地今天的日出與日落 `(UNIX 秒, UNIX 秒)`。
    fn sun(&self, city: &City) -> Option<(i64, i64)> {
        let local =
            LocalDateTime::from_unix_ms(self.env.now_ms, city_offset_at(city, self.env.now_ms));
        sun_times(local.epoch_day, city.place.0, city.place.1)
    }

    /// 白天為太陽、夜晚為月亮。
    fn sky(&self, city: &City) -> &'static str {
        let now = i64::try_from(self.env.now_ms / 1_000).unwrap_or(0);
        match self.sun(city) {
            Some((rise, set)) if !(rise..set).contains(&now) => "[moon]",
            _ => "[sun]",
        }
    }

    /// 城市當地的 `06:35`。
    fn clock_at(&self, city: &City, unix_secs: i64) -> String {
        let ms = u64::try_from(unix_secs).unwrap_or(0) * 1_000;
        let (time, suffix) =
            self.clock
                .format_time(ms, city_offset_at(city, self.env.now_ms), false);
        match suffix {
            Some(suffix) => format!("{time} {suffix}"),
            None => time,
        }
    }

    /// 日出、日落與白晝。只知道時區、不知道使用者的位置：算的是該時區代表城市，
    /// 標籤一律寫出城市名；時區沒有對應的城市時不顯示。
    fn sun_facts(&self) -> Vec<(String, String)> {
        let Some(city) = self.local_city() else {
            return Vec::new();
        };
        let Some((rise, set)) = self.sun(city) else {
            return Vec::new();
        };
        let minutes = (set - rise) / 60;
        vec![
            (format!("{}日出", city.label), self.clock_at(city, rise)),
            (format!("{}日落", city.label), self.clock_at(city, set)),
            (
                format!("{}白晝", city.label),
                format!("{} 時 {} 分", minutes / 60, minutes % 60),
            ),
        ]
    }

    /// 日期旁的資訊；農曆依設定顯示。
    fn day_facts(&self) -> Vec<(String, String)> {
        let now = self.now();
        let mut facts = Vec::with_capacity(8);
        if let Some(lunar) = &self.lunar_short {
            facts.push(("農曆".to_string(), lunar.clone()));
            facts.extend(
                self.term()
                    .map(|term| ("節氣".to_string(), term.to_string())),
            );
        }
        facts.push((
            "週數".to_string(),
            format!("第 {} 週", iso_week(now.epoch_day)),
        ));
        facts.push(("今年".to_string(), format!("第 {} 天", now.day_of_year())));
        facts
    }

    fn fact_column(facts: Vec<(String, String)>) -> UiNode {
        vstack(
            5.0,
            facts
                .into_iter()
                .map(|(label, value)| fact(&label, value))
                .collect(),
        )
    }

    // ---- 積木 ----

    fn heading(&self) -> String {
        self.local_city().map_or_else(
            || self.local_label.to_string(),
            |city| format!("{} {}", self.sky(city), city.label),
        )
    }

    fn city_label(&self, city: &City) -> UiNode {
        flexible_text(
            format!("{} {}", self.sky(city), city.label),
            FONT_BODY_MIN_DIP,
            600,
            SemanticColor::Primary,
        )
    }

    /// 一座城市一行：晝夜與名稱、時差、時間。
    fn city_line(&self, city: &City) -> UiNode {
        hstack(
            CARD_GAP_COMPACT_DIP,
            vec![
                self.city_label(city),
                UiNode::Spacer,
                caption(self.city_diff(city)),
                text(
                    self.city_time(city),
                    if self.clock.use_24h { 17.0 } else { 15.0 },
                    500,
                    SemanticColor::Primary,
                ),
            ],
        )
    }

    /// 一座城市一塊：名稱、時間、時差。
    fn city_block(&self, city: &City, size: f32) -> UiNode {
        vstack(
            0.0,
            vec![
                self.city_label(city),
                text(self.city_time(city), size, 400, SemanticColor::Primary),
                caption(self.city_diff(city)),
            ],
        )
        .with_flex_share(1.0)
    }

    /// 把 `nodes` 平均分散在剩餘高度。
    fn spread(mut children: Vec<UiNode>, nodes: Vec<UiNode>) -> Vec<UiNode> {
        for (index, node) in nodes.into_iter().enumerate() {
            if index > 0 {
                children.push(UiNode::Spacer);
            }
            children.push(node);
        }
        children
    }

    fn next_week(&self, notes: bool) -> UiNode {
        let today = self.now().epoch_day;
        let make = || {
            week(
                today,
                DayStyle {
                    today,
                    notes,
                    min_weeks: 0,
                    marked: NO_MARKS,
                },
            )
        };
        self.once_a_day(|c| &mut c.week[usize::from(notes)], make)
    }

    // ---- 經典 ----

    /// 上：時間與今天的資訊；下：六座城市，一座一行。
    fn classic_large(&self) -> UiNode {
        let mut facts = self.day_facts();
        // 12 小時制多了 AM/PM，窄欄放不下日出的時間
        if self.clock.use_24h {
            facts.extend(self.sun_facts().into_iter().take(2));
        }
        facts.truncate(5);
        let top = hstack(
            18.0,
            vec![
                vstack(
                    0.0,
                    vec![
                        title(self.heading()),
                        self.hero(self.pick((56.0, 38.0, 46.0, 30.0))),
                        caption(format!("{} · {}", self.long_date, self.weekday)),
                    ],
                )
                .with_flex_share(1.0),
                Self::fact_column(facts).with_width(108.0),
            ],
        );
        let lines = self
            .cities(6, false)
            .into_iter()
            .map(|city| self.city_line(city))
            .collect();
        card(GAP, vec![top, UiNode::divider(), vstack(6.0, lines)])
    }

    /// 左：時間、今天的資訊；右：九座城市。
    fn classic_wide(&self) -> UiNode {
        let mut left = vec![
            vstack(
                0.0,
                vec![
                    title(self.heading()),
                    self.hero(self.pick((60.0, 42.0, 48.0, 32.0))),
                    text(
                        format!("{} · {}", self.long_date, self.weekday),
                        FONT_BODY_MIN_DIP,
                        600,
                        SemanticColor::Primary,
                    ),
                ],
            ),
            UiNode::divider(),
        ];
        let mut facts = self.day_facts();
        facts.extend(self.sun_facts());
        left.push(vstack(
            8.0,
            facts
                .into_iter()
                .map(|(label, value)| fact(&label, value))
                .collect(),
        ));
        let rows = self
            .cities(9, false)
            .into_iter()
            .map(|city| self.city_line(city))
            .collect();
        let right = Self::spread(vec![section("世界時鐘"), UiNode::Spacer], rows);
        card_row(
            20.0,
            vec![
                vstack(GAP, left).with_width(186.0),
                UiNode::v_divider(),
                vstack(0.0, right).with_flex_share(1.0),
            ],
        )
    }

    // ---- 世界時鐘 ----

    /// 城市方格：本地在第一格，其餘依城市清單的順序；6×4 每格另有當地的日出與日落。
    fn world_grid(&self, columns: usize, count: usize) -> UiNode {
        let wide = columns > 2;
        let mut cities: Vec<&City> = self.local_city().into_iter().collect();
        cities.extend(self.cities(count - cities.len(), true));
        let size = match (wide, self.clock.use_24h) {
            (true, true) => 30.0,
            (false, true) => 27.0,
            (_, false) => 21.0,
        };
        let rows = cities
            .chunks(columns)
            .map(|row| {
                let blocks = row
                    .iter()
                    .map(|city| {
                        let mut lines = vec![
                            self.city_label(city),
                            text(self.city_time(city), size, 400, SemanticColor::Primary),
                            caption(self.city_diff(city)),
                        ];
                        if wide {
                            lines.extend(self.sun(city).map(|(rise, set)| {
                                caption(format!(
                                    "日照 {}–{}",
                                    self.clock_at(city, rise),
                                    self.clock_at(city, set)
                                ))
                            }));
                        }
                        vstack(0.0, lines).with_flex_share(1.0)
                    })
                    .collect();
                hstack(16.0, blocks)
            })
            .collect();
        card(0.0, Self::spread(Vec::new(), rows))
    }

    // ---- 大字 ----

    /// 時間與日期、接下來七天、三座城市。
    fn giant_large(&self) -> UiNode {
        let mut row = vec![UiNode::Spacer];
        row.extend(self.hero_parts(self.giant_size()));
        row.push(UiNode::Spacer);
        card(
            GAP,
            vec![
                vstack(
                    0.0,
                    vec![
                        hstack(6.0, row),
                        caption(format!("[center]{}", self.long_footnote())),
                    ],
                ),
                UiNode::divider(),
                self.next_week(self.clock.show_lunar),
                UiNode::divider(),
                self.city_columns(3),
                UiNode::divider(),
                vstack(0.0, self.occasions(1)),
            ],
        )
    }

    fn city_columns(&self, count: usize) -> UiNode {
        let size = if self.clock.use_24h { 22.0 } else { 17.0 };
        hstack(
            12.0,
            self.cities(count, false)
                .into_iter()
                .map(|city| self.city_block(city, size))
                .collect(),
        )
    }

    /// 上：時間與今天的資訊；下：接下來七天、節日與節氣，以及五座城市。
    fn giant_wide(&self) -> UiNode {
        let mut facts = self.day_facts();
        facts.extend(self.sun_facts());
        facts.truncate(5);
        let top = hstack(
            24.0,
            vec![
                vstack(
                    0.0,
                    vec![self.hero(self.giant_size()), caption(self.long_footnote())],
                )
                .with_flex_share(1.0),
                Self::fact_column(facts).with_width(150.0),
            ],
        );
        let mut left = vec![self.next_week(self.clock.show_lunar)];
        left.extend(self.occasions(if self.clock.show_lunar { 3 } else { 4 }));
        let zones = self
            .cities(5, false)
            .into_iter()
            .map(|city| self.city_line(city))
            .collect();
        card(
            12.0,
            vec![
                top,
                UiNode::divider(),
                hstack(
                    24.0,
                    vec![
                        vstack(CARD_GAP_COMPACT_DIP, left).with_width(226.0),
                        vstack(CARD_GAP_COMPACT_DIP, zones).with_flex_share(1.0),
                    ],
                ),
            ],
        )
    }

    // ---- 農曆 ----

    fn lunar_heading(&self) -> Vec<UiNode> {
        let today = self.now().epoch_day;
        let day = lunar_from_epoch_day(today)
            .map_or_else(|| self.local_label.to_string(), format_lunar_short);
        let mut nodes = vec![flexible_text(
            format!("[moon] {day}"),
            20.0,
            600,
            SemanticColor::Primary,
        )];
        nodes.extend(ganzhi_year(today).map(caption));
        nodes
    }

    fn lunar_facts(&self) -> Vec<(String, String)> {
        let today = self.now().epoch_day;
        let mut facts = Vec::with_capacity(4);
        facts.extend(moon_phase(today).map(|phase| ("月相".to_string(), phase.to_string())));
        facts.extend(
            self.term()
                .map(|term| ("節氣".to_string(), term.to_string())),
        );
        facts.push(("週數".to_string(), format!("第 {} 週", iso_week(today))));
        facts.push((
            "今年".to_string(),
            format!("第 {} 天", self.now().day_of_year()),
        ));
        facts
    }

    /// 接下來的節氣與節日，依日期排列，至多 [`MAX_OCCASIONS`] 個。
    fn occasions(&self, count: usize) -> Vec<UiNode> {
        let mut lines = self.once_a_day(
            |c| &mut c.occasions,
            || self.compute_occasions(MAX_OCCASIONS),
        );
        lines.truncate(count);
        lines
    }

    fn compute_occasions(&self, count: usize) -> Vec<UiNode> {
        let today = self.now().epoch_day;
        let mut moments = terms_from(today + 1, count);
        // 清明同時是節氣與節日：只留節日那一筆
        moments.retain(|term| term.name != "清明");
        moments.extend(holidays_from(today, count));
        moments.sort_by_key(|moment| moment.day);
        moments.truncate(count);
        moments
            .iter()
            .map(|moment| moment_line(moment, today))
            .collect()
    }

    /// 上：農曆日與時間、月相與節氣；中：帶農曆的七天；下：接下來的節日與節氣。
    fn lunar_large(&self) -> UiNode {
        let mut left = self.lunar_heading();
        left.push(self.hero(self.pick((44.0, 36.0, 38.0, 28.0))));
        left.push(caption(format!("{} · {}", self.long_date, self.weekday)));
        let mut children = vec![
            hstack(
                18.0,
                vec![
                    vstack(0.0, left).with_flex_share(1.0),
                    Self::fact_column(self.lunar_facts()).with_width(108.0),
                ],
            ),
            UiNode::divider(),
            self.next_week(true),
            UiNode::divider(),
        ];
        children.extend(self.occasions(4));
        card(7.0, children)
    }

    /// 左：農曆日、時間、月相與接下來的節日；右：帶農曆的整個月。
    fn lunar_wide(&self) -> UiNode {
        let now = self.now();
        let mut left = self.lunar_heading();
        left.push(self.hero(self.pick((40.0, 34.0, 36.0, 27.0))));
        left.push(caption(format!("{} · {}", self.long_date, self.weekday)));
        let mut children = vec![
            vstack(0.0, left),
            UiNode::divider(),
            Self::fact_column(self.lunar_facts().into_iter().take(3).collect()),
            UiNode::divider(),
        ];
        children.extend(self.occasions(4));
        card_row(
            16.0,
            vec![
                vstack(6.0, children).with_width(196.0),
                UiNode::v_divider(),
                vstack(
                    CARD_GAP_COMPACT_DIP,
                    vec![
                        section(&format!("{} 年 {} 月", now.year, now.month)),
                        self.once_a_day(
                            |c| &mut c.month,
                            || {
                                let style = DayStyle {
                                    today: now.epoch_day,
                                    notes: true,
                                    min_weeks: 0,
                                    marked: NO_MARKS,
                                };
                                month(now.year, now.month, false, style)
                            },
                        ),
                    ],
                )
                .with_flex_share(1.0),
            ],
        )
    }

    // ---- 圓形時鐘 ----

    /// 上：表盤與今天的資訊；下：五座城市。
    fn analog_large(&self) -> UiNode {
        let mut right = vec![flexible_text(
            &*self.short_date,
            17.0,
            600,
            SemanticColor::Primary,
        )];
        let mut facts = self.day_facts();
        facts.extend(self.sun_facts().into_iter().take(2));
        facts.truncate(5);
        right.extend(facts.into_iter().map(|(label, value)| fact(&label, value)));
        let lines = self
            .cities(5, false)
            .into_iter()
            .map(|city| self.city_line(city))
            .collect();
        let children = vec![
            hstack(
                20.0,
                vec![
                    vstack(0.0, vec![dial(self.env, false).with_width(DIAL_LARGE)])
                        .with_width(DIAL_LARGE),
                    vstack(5.0, right).with_flex_share(1.0),
                ],
            ),
            UiNode::divider(),
            vstack(GAP, lines),
        ];
        card(GAP, children)
    }

    /// 左：表盤與日期；右：八座城市與今天的日出日落。
    fn analog_wide(&self) -> UiNode {
        let mut left = vec![
            dial(self.env, false),
            vstack(
                2.0,
                vec![
                    text(
                        format!("[center]{}", self.short_date),
                        17.0,
                        600,
                        SemanticColor::Primary,
                    ),
                    caption(format!(
                        "[center]{}",
                        self.shown_lunar_full().unwrap_or(&self.long_date)
                    )),
                ],
            ),
            UiNode::divider(),
        ];
        let mut facts = self.sun_facts();
        facts.push((
            "週數".to_string(),
            format!("第 {} 週", iso_week(self.now().epoch_day)),
        ));
        left.push(Self::fact_column(facts));
        let size = if self.clock.use_24h { 24.0 } else { 19.0 };
        let rows = self
            .cities(8, false)
            .chunks(2)
            .map(|pair| {
                hstack(
                    16.0,
                    pair.iter()
                        .map(|city| self.city_block(city, size))
                        .collect(),
                )
            })
            .collect();
        card_row(
            20.0,
            vec![
                vstack(10.0, left).with_width(164.0),
                UiNode::v_divider(),
                vstack(0.0, Self::spread(Vec::new(), rows)).with_flex_share(1.0),
            ],
        )
    }

    // ---- 只有指針 ----

    /// 2×4：上下兩面表盤，下面那面是第一個不同時區的城市。
    pub(super) fn two_faces(&self) -> UiNode {
        self.faces(1, 2)
    }

    /// 多面表盤並排：本地在第一格，其餘依城市清單的順序；名稱與時差在表盤下方。
    fn faces(&self, columns: usize, rows: usize) -> UiNode {
        let zones = self.cities(columns * rows - 1, false);
        let mut faces = vec![(self.env, self.local_label, self.weekday.to_string())];
        faces.extend(zones.into_iter().map(|city| {
            let mut env = self.env;
            env.offset_minutes = city_offset_at(city, self.env.now_ms);
            (env, city.label, self.city_diff(city))
        }));
        // 逐列排列：第 n 欄取第 n、n + 欄數 … 面
        let column = |start: usize| {
            let mut children = Vec::with_capacity(rows * 2);
            for (env, name, note) in faces.iter().skip(start).step_by(columns) {
                children.push(dial(*env, true));
                children.push(vstack(
                    0.0,
                    vec![
                        text(
                            format!("[center]{name}"),
                            FONT_BODY_MIN_DIP,
                            600,
                            SemanticColor::Primary,
                        ),
                        caption(format!("[center]{note}")),
                    ],
                ));
            }
            vstack(6.0, children).with_flex_share(1.0)
        };
        if columns == 1 {
            let mut children = Vec::with_capacity(4);
            for (env, name, note) in &faces {
                children.push(dial(*env, true));
                children.push(caption(format!("[center]{name} · {note}")));
            }
            return card(6.0, children);
        }
        card_row(16.0, (0..columns).map(column).collect())
    }

    // ---- 只有數字 ----

    /// 今天的六個數字；不知道城市時沒有日出與日落，剩四個。
    fn figures(&self) -> Vec<(String, String)> {
        let now = self.now();
        let left = days_from_civil(now.year + 1, 1, 1) - now.epoch_day;
        let mut figures = vec![
            ("日期".to_string(), self.month_day.clone()),
            ("星期".to_string(), weekday_text(now.epoch_day).to_string()),
            ("週數".to_string(), iso_week(now.epoch_day).to_string()),
        ];
        figures.extend(self.sun_facts().into_iter().take(2));
        figures.push(("今年還剩".to_string(), format!("{left} 天")));
        figures
    }

    /// `columns` 欄的數字方格。
    fn figure_grid(&self, columns: usize, gap: f32) -> UiNode {
        let size = if self.clock.use_24h { 24.0 } else { 18.0 };
        vstack(
            gap,
            self.figures()
                .chunks(columns)
                .map(|row| {
                    let mut tiles: Vec<UiNode> = row
                        .iter()
                        .map(|(label, value)| tile(label, &**value, size).with_flex_share(1.0))
                        .collect();
                    while tiles.len() < columns {
                        tiles.push(vstack(0.0, Vec::new()).with_flex_share(1.0));
                    }
                    hstack(16.0, tiles)
                })
                .collect(),
        )
    }

    /// 上：時間；下：兩列三欄的數字。
    fn figures_large(&self) -> UiNode {
        let mut row = vec![UiNode::Spacer];
        row.extend(self.hero_parts(self.giant_size()));
        row.push(UiNode::Spacer);
        card(
            20.0,
            vec![
                UiNode::Spacer,
                hstack(6.0, row),
                UiNode::divider(),
                self.figure_grid(3, 20.0),
                UiNode::Spacer,
            ],
        )
    }

    /// 左：時間；右：三列兩欄的數字。
    fn figures_wide(&self) -> UiNode {
        let size = self.pick((80.0, 54.0, 66.0, 44.0));
        card_row(
            24.0,
            vec![
                vstack(0.0, vec![UiNode::Spacer, self.hero(size), UiNode::Spacer])
                    .with_width(236.0),
                UiNode::v_divider(),
                vstack(
                    0.0,
                    vec![UiNode::Spacer, self.figure_grid(2, 28.0), UiNode::Spacer],
                )
                .with_flex_share(1.0),
            ],
        )
    }
}

/// 4×4 表盤直徑 (DIP)。
const DIAL_LARGE: f32 = 124.0;
