//! 錶面、大數字與類比世界時鐘。錶面由宿主依 `時.分[.秒]` 畫出，這裡只決定大小與旁邊寫什麼。
//!
//! 指針錶面旁邊補數位時間；「刻度數字」的中央已經是數字，旁邊改寫星期與日期。

use deskkit_sdk::time::LocalDateTime;
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_PADDING_SLIM_DIP, FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP,
    FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize,
};

use super::{City, Face, SLIM_DIAL_DIP, Style, city_name, city_offset_at};
use crate::almanac::section;
use crate::shared::{
    caption, card, card_row, centered, centered_caption, centered_row, flexible_text, hstack,
    middle_column, scene, slim_card, text, title, vstack,
};

/// 當地幾點到幾點算白天（淺色錶面）。
const DAYTIME: std::ops::Range<u32> = 6..18;
/// 對照表的上班時段（當地的分鐘）。
const OFFICE_MINUTES: (i32, i32) = (9 * 60, 18 * 60);
const DAY_MINUTES: i32 = 24 * 60;
/// 大數字旁邊那一欄的寬度 (DIP)。
const SIDE_COLUMN_DIP: f32 = 52.0;

impl Face<'_> {
    /// 某時區的錶面。
    ///
    /// `night` 只有世界時鐘的城市才有值：夜晚是深色錶面、白天是淺色錶面。
    fn face(&self, side: f32, offset_minutes: i32, night: Option<bool>) -> UiNode {
        let now = LocalDateTime::from_unix_ms(self.env.now_ms, offset_minutes);
        let name = match self.clock.style {
            Style::DialDigits => "dial_digits",
            Style::DialSquare => "dial_square",
            _ => "dial_simple",
        };
        let mut id = format!("{name}:{}.{:02}", now.hour, now.minute);
        // 刻度數字的小錶面分不清是分還是秒的刻度，只走分
        let seconds = if self.clock.style == Style::DialDigits {
            self.clock.show_seconds && side > SLIM_DIAL_DIP + 10.0 && night.is_none()
        } else {
            self.clock.second_hand
        };
        if seconds {
            id = format!("{id}.{:02}", now.second);
        }
        if self.clock.style == Style::DialDigits && !self.clock.use_24h {
            id.push_str(if now.hour >= 12 { ":pm" } else { ":am" });
        }
        id.push_str(match night {
            Some(true) => ":night",
            Some(false) => ":day",
            None => "",
        });
        scene(&id, side, side)
    }

    fn local_face(&self, side: f32) -> UiNode {
        centered_row(0.0, vec![self.face(side, self.env.offset_minutes, None)])
    }

    /// 錶面中央就是數字：旁邊不必再寫一次時間。
    fn face_has_digits(&self) -> bool {
        self.clock.style == Style::DialDigits
    }

    /// 錶面旁的主文字：數位時間，或（中央已有數字時）星期。
    fn beside(&self, size: f32) -> UiNode {
        if self.face_has_digits() {
            return text(self.weekday, size, 500, SemanticColor::Primary);
        }
        // 12 小時制多了「下午」
        let size = if self.clock.use_24h { size } else { size * 0.8 };
        text(self.time_label(), size, 500, SemanticColor::Primary)
    }

    /// 錶面旁的日期：主文字已經是星期時只寫月日。
    fn beside_date(&self) -> &str {
        if self.face_has_digits() {
            &self.month_day
        } else {
            &self.short_date
        }
    }

    /// `[sun] 台北 06:38–17:11`；不知道城市時為 `None`。
    fn sun_line(&self) -> Option<String> {
        let city = self.local_city()?;
        let (rise, set) = self.sun(city)?;
        Some(format!(
            "{}日照 {}–{}",
            city.label,
            self.clock_at(city, rise),
            self.clock_at(city, set)
        ))
    }

    // ---- 錶面 ----

    pub(super) fn dial_card(&self) -> UiNode {
        match self.size {
            WidgetSize::Narrow1x2 => {
                let mut children = vec![self.local_face(SLIM_DIAL_DIP), UiNode::Spacer];
                children.push(centered(
                    self.weekday,
                    FONT_BODY_MIN_DIP,
                    600,
                    SemanticColor::Primary,
                ));
                children.push(centered_caption(&self.month_day));
                let half = self.half_beside(self.env.offset_minutes);
                children.extend(half.or(self.lunar_short.as_deref()).map(centered_caption));
                slim_card(0.0, children)
            }
            WidgetSize::Short2x1 => UiNode::HStack {
                gap: 10.0,
                padding: CARD_PADDING_SLIM_DIP,
                children: vec![
                    self.face(SLIM_DIAL_DIP, self.env.offset_minutes, None),
                    middle_column(0.0, {
                        let half = self.half_beside(self.env.offset_minutes);
                        let date = half.map_or_else(
                            || self.beside_date().to_string(),
                            |half| format!("{} {half}", self.beside_date()),
                        );
                        vec![self.beside(17.0), caption(date)]
                    })
                    .with_flex_share(1.0),
                ],
            },
            WidgetSize::Small2x2 => card(0.0, vec![self.local_face(128.0)]),
            WidgetSize::Medium4x2 => {
                let mut right = vec![self.beside(30.0), title(self.beside_date())];
                right.extend(self.shown_lunar_full().map(caption));
                right.push(UiNode::Spacer);
                right.extend(
                    self.cities(1).into_iter().map(|city| {
                        self.city_row(city, if self.clock.use_24h { 18.0 } else { 15.0 })
                    }),
                );
                if self.cities(1).is_empty() {
                    right.extend(self.tiny_occasions(2));
                }
                card_row(
                    20.0,
                    vec![
                        vstack(0.0, vec![self.local_face(128.0)]).with_width(128.0),
                        vstack(0.0, right).with_flex_share(1.0),
                    ],
                )
            }
            WidgetSize::Tall2x4 => {
                let mut below = vec![self.beside(24.0), title(self.beside_date())];
                below.extend(self.shown_lunar_full().map(caption));
                let mut children = vec![
                    self.local_face(128.0),
                    vstack(0.0, below),
                    UiNode::divider(),
                ];
                let size = self.narrow_time_size();
                let cities = self.cities(2);
                children.extend(cities.iter().map(|city| self.city_row(city, size)));
                // 一座城市的高度約等於兩個節日
                children.extend(self.tiny_occasions(3_usize.saturating_sub(2 * cities.len())));
                card(8.0, children)
            }
            WidgetSize::Large4x4 => self.dial_large(),
            WidgetSize::XLarge6x4 => self.dial_wide(),
        }
    }

    /// 上：錶面與今天的資訊；下：四座城市各一面小錶。
    fn dial_large(&self) -> UiNode {
        let mut right = vec![vstack(
            0.0,
            vec![self.beside(24.0), title(self.beside_date())],
        )];
        let mut facts = self.day_facts();
        // 日出與日落要成對
        facts.retain(|(name, _)| name != "今年");
        facts.extend(self.sun_facts());
        facts.truncate(5);
        right.push(Self::fact_column(facts));
        let mut children = vec![
            hstack(
                16.0,
                vec![
                    vstack(0.0, vec![self.local_face(168.0)]).with_width(168.0),
                    middle_column(8.0, right).with_flex_share(1.0),
                ],
            ),
            UiNode::divider(),
        ];
        let cities = self.cities(4);
        if cities.len() >= 3 {
            children.push(self.small_faces(&cities, 58.0));
        } else {
            // 城市太少：這一帶改放接下來七天
            children.push(self.next_week(self.clock.show_lunar));
            children.push(vstack(CARD_GAP_COMPACT_DIP, self.occasions(2)));
        }
        card(if cities.len() >= 3 { 9.0 } else { 6.0 }, children)
    }

    /// 一列小錶面：錶面、城市、時差。
    fn small_faces(&self, cities: &[&City], side: f32) -> UiNode {
        hstack(
            6.0,
            cities
                .iter()
                .map(|city| {
                    let offset = city_offset_at(city, self.env.now_ms);
                    let below = match (self.half_beside(offset), self.day_word(city)) {
                        (Some(half), Some(day)) => format!("{day} {half}"),
                        (Some(half), None) => half.to_string(),
                        _ => self.short_diff(city),
                    };
                    vstack(
                        1.0,
                        vec![
                            centered_row(0.0, vec![self.city_face(city, side)]),
                            centered(
                                city.label,
                                FONT_SECONDARY_MIN_DIP,
                                600,
                                SemanticColor::Primary,
                            ),
                            centered(&below, FONT_CAPTION_MIN_DIP, 500, SemanticColor::Secondary),
                        ],
                    )
                    .with_flex_share(1.0)
                })
                .collect(),
        )
    }

    /// 左：錶面與日期；右：這個月與其他城市。
    fn dial_wide(&self) -> UiNode {
        let center = |line: &str, size: f32, weight: u16, color: SemanticColor| {
            text(format!("[center]{line}"), size, weight, color)
        };
        let mut left = vec![UiNode::Spacer, self.local_face(212.0), UiNode::Spacer];
        let heading = if self.face_has_digits() {
            self.short_date.clone()
        } else {
            format!("{} · {}", self.short_date, self.time_label())
        };
        left.push(center(&heading, 17.0, 600, SemanticColor::Primary));
        left.extend(
            self.shown_lunar_full()
                .map(|lunar| center(lunar, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)),
        );
        left.extend(
            self.sun_line()
                .map(|line| center(&line, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)),
        );
        card_row(
            20.0,
            vec![
                vstack(2.0, left).with_width(220.0),
                UiNode::v_divider(),
                self.month_and_cities(true).with_flex_share(1.0),
            ],
        )
    }

    /// 本地時間一段文字，不含秒。
    fn time_label(&self) -> String {
        self.clock
            .time_text(self.env.now_ms, self.env.offset_minutes)
    }

    /// 小錶面放不下「下午」，要由旁邊的文字寫出來。
    fn half_beside(&self, offset_minutes: i32) -> Option<&'static str> {
        if !self.face_has_digits() {
            return None;
        }
        self.clock
            .format_time(self.env.now_ms, offset_minutes, false)
            .1
    }

    /// 6×4 右欄：這個月的月曆，下面幾座城市。欄較窄時不寫時差（`with_diff` 為 `false`）。
    fn month_and_cities(&self, with_diff: bool) -> UiNode {
        let now = self.now();
        let grid = self.plain_month();
        let mut children = vec![section(&format!("{} 年 {} 月", now.year, now.month)), grid];
        children.push(UiNode::divider());
        // 跨六週的月份少一列高度
        let room = if crate::almanac::weeks_in_month(now.year, now.month, false) > 5 {
            3
        } else {
            4
        };
        let cities = self.cities(room);
        if cities.is_empty() && with_diff {
            children.push(vstack(CARD_GAP_COMPACT_DIP, self.occasions(room)));
        } else if cities.is_empty() {
            // 較窄的欄放不下節日的日期，而且左欄已經列出節日
            let mut facts = self.day_facts();
            facts.extend(self.sun_facts());
            children.push(Self::fact_column(
                facts.split_off(facts.len().saturating_sub(room)),
            ));
        } else {
            children.push(vstack(
                CARD_GAP_COMPACT_DIP,
                cities
                    .iter()
                    .map(|city| {
                        if with_diff {
                            self.short_city_line(city)
                        } else {
                            self.plain_city_line(city)
                        }
                    })
                    .collect(),
            ));
        }
        vstack(CARD_GAP_COMPACT_DIP, children)
    }

    /// 一座城市一行：名稱與時間。
    fn plain_city_line(&self, city: &City) -> UiNode {
        hstack(
            4.0,
            vec![
                city_name(city),
                UiNode::Spacer,
                text(self.city_time(city), 15.0, 500, SemanticColor::Primary),
            ],
        )
    }

    /// 窄欄用的時差：不同日時只寫「昨天／明天」，否則 `+8 小時`。
    pub(super) fn short_diff(&self, city: &City) -> String {
        if let Some(day) = self.day_word(city) {
            return day.to_string();
        }
        self.short_hours(city)
    }

    /// 只有時差的短寫法，不寫是哪一天。
    pub(super) fn short_hours(&self, city: &City) -> String {
        let diff = city_offset_at(city, self.env.now_ms) - self.env.offset_minutes;
        if diff == 0 {
            return if city.label == self.local_label {
                "本地".to_string()
            } else {
                "同時".to_string()
            };
        }
        let sign = if diff > 0 { '+' } else { '−' };
        let hours = diff.abs() / 60;
        match diff.abs() % 60 {
            0 => format!("{sign}{hours} 小時"),
            30 => format!("{sign}{hours}.5 小時"),
            // 差一刻鐘的時區不能四捨五入成小數
            rest => format!("{sign}{hours}:{rest:02}"),
        }
    }

    // ---- 大數字 ----

    /// 時與分：分用次要色，不靠彩色也分得開。
    fn figure(&self, index: usize, size: f32) -> UiNode {
        let part = self.time.split(':').nth(index).unwrap_or_default();
        let color = if index == 0 {
            SemanticColor::Primary
        } else {
            SemanticColor::Secondary
        };
        text(part, size, 600, color)
    }

    /// 並排的 `時:分`。
    fn figures_in_row(&self, size: f32) -> UiNode {
        hstack(
            0.0,
            vec![
                self.figure(0, size),
                text(":", size, 600, SemanticColor::Tertiary),
                self.figure(1, size),
            ],
        )
    }

    /// 數字旁的補充：秒數與 「下午」；都沒有時為空。
    fn figure_extras(&self) -> Vec<UiNode> {
        let mut extras = Vec::with_capacity(2);
        extras.extend(
            self.suffix
                .map(|suffix| text(suffix, FONT_BODY_MIN_DIP, 600, SemanticColor::Secondary)),
        );
        if self.clock.show_seconds {
            let second = self.time.split(':').nth(2).unwrap_or_default();
            extras.push(text(second, 20.0, 600, SemanticColor::Secondary));
        }
        extras
    }

    pub(super) fn big_card(&self) -> UiNode {
        match self.size {
            WidgetSize::Narrow1x2 => {
                let size = if self.clock.show_seconds { 32.0 } else { 40.0 };
                let mut children: Vec<UiNode> = (0..2)
                    .map(|index| centered_row(0.0, vec![self.figure(index, size)]))
                    .collect();
                if self.clock.show_seconds {
                    let second = self.time.split(':').nth(2).unwrap_or_default();
                    children.push(centered(second, 17.0, 600, SemanticColor::Secondary));
                }
                children.push(centered_caption(self.suffix.unwrap_or(self.weekday)));
                slim_card(0.0, children)
            }
            WidgetSize::Short2x1 => {
                let mut side = self.figure_extras();
                side.truncate(1);
                if side.is_empty() {
                    side.push(caption(self.weekday));
                }
                slim_card(
                    0.0,
                    vec![hstack(
                        4.0,
                        vec![self.figures_in_row(38.0), UiNode::Spacer, vstack(0.0, side)],
                    )],
                )
            }
            WidgetSize::Small2x2 => {
                // 一行字的框比數字高很多，上下疊放只能到 48：時在左上、分在右下錯開，
                // 數字才夠大，四個角也都有內容
                const FIGURE: f32 = 58.0;
                let mut left = vec![self.figure(0, FIGURE), UiNode::Spacer];
                let extras = self.figure_extras();
                if extras.is_empty() {
                    left.extend(self.lunar_short.as_deref().map(caption));
                }
                left.extend(extras);
                let at_right = |node| hstack(0.0, vec![UiNode::Spacer, node]);
                let weekday = text(self.weekday, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary);
                let right = vec![
                    at_right(weekday),
                    at_right(caption(&*self.month_day)),
                    UiNode::Spacer,
                    self.figure(1, FIGURE),
                ];
                card_row(
                    0.0,
                    vec![
                        vstack(0.0, left).with_flex_share(1.0),
                        vstack(0.0, right).with_flex_share(1.0),
                    ],
                )
            }
            WidgetSize::Medium4x2 => card_row(0.0, self.figures_and_date(true)),
            WidgetSize::Tall2x4 => {
                let mut children = vec![hstack(
                    0.0,
                    vec![
                        vstack(0.0, vec![self.figure(0, 76.0), self.figure(1, 76.0)]),
                        UiNode::Spacer,
                        vstack(0.0, self.figure_extras()),
                    ],
                )];
                let mut date = vec![title(&*self.short_date)];
                date.extend(self.lunar_short.as_deref().map(caption));
                children.push(vstack(0.0, date));
                children.push(UiNode::divider());
                let size = self.narrow_time_size();
                let cities = self.cities(1);
                children.extend(cities.iter().map(|city| self.city_row(city, size)));
                children.extend(self.tiny_occasions(2 - 2 * cities.len()));
                card(6.0, children)
            }
            WidgetSize::Large4x4 => self.big_large(),
            WidgetSize::XLarge6x4 => self.big_wide(),
        }
    }

    /// 橫式的大數字；右邊一欄上面是秒數或上下午，下面是日期。
    fn figures_and_date(&self, lunar: bool) -> Vec<UiNode> {
        let mut side = self.figure_extras();
        side.push(UiNode::Spacer);
        side.push(text(
            self.weekday,
            FONT_BODY_MIN_DIP,
            600,
            SemanticColor::Primary,
        ));
        side.push(caption(&*self.month_day));
        side.extend(self.lunar_short.as_deref().filter(|_| lunar).map(caption));
        vec![
            vstack(
                0.0,
                vec![hstack(0.0, vec![self.figures_in_row(96.0), UiNode::Spacer])],
            )
            .with_flex_share(1.0),
            vstack(0.0, side).with_width(SIDE_COLUMN_DIP),
        ]
    }

    /// 上：同 4×2 的大數字與日期；下：左欄是今天的資訊，右欄是其他城市與節日。
    fn big_large(&self) -> UiNode {
        let mut facts = self.day_facts();
        facts.extend(self.sun_facts());
        facts.truncate(6);
        let cities = self.cities(3);
        let moments = if cities.is_empty() {
            super::large::MAX_OCCASIONS
        } else {
            2
        };
        let mut right: Vec<UiNode> = cities
            .into_iter()
            .map(|city| self.plain_city_line(city))
            .collect();
        if !right.is_empty() {
            right.push(UiNode::divider());
        }
        right.extend(self.tiny_occasions(moments));
        card(
            13.0,
            vec![
                hstack(0.0, self.figures_and_date(false)),
                UiNode::divider(),
                hstack(
                    14.0,
                    vec![
                        middle_column(0.0, vec![Self::fact_column(facts)]).with_flex_share(1.0),
                        UiNode::v_divider(),
                        middle_column(7.0, right).with_flex_share(1.0),
                    ],
                ),
            ],
        )
    }

    /// 左：一整行大數字、日期與接下來七天；右：這個月與其他城市。
    fn big_wide(&self) -> UiNode {
        let mut row = vec![self.figures_in_row(96.0), UiNode::Spacer];
        row.push(vstack(0.0, self.figure_extras()));
        let left = vec![
            hstack(0.0, row),
            title(self.long_footnote_short()),
            UiNode::Spacer,
            UiNode::divider(),
            UiNode::Spacer,
            self.next_week(self.clock.show_lunar),
            UiNode::Spacer,
            vstack(CARD_GAP_COMPACT_DIP, self.occasions(2)),
        ];
        card_row(
            16.0,
            vec![
                vstack(0.0, left).with_width(272.0),
                UiNode::v_divider(),
                self.month_and_cities(false).with_flex_share(1.0),
            ],
        )
    }

    /// `12/25 週五 · 丙午馬年 冬月十七`。
    fn long_footnote_short(&self) -> String {
        self.shown_lunar_full().map_or_else(
            || self.short_date.clone(),
            |lunar| format!("{} · {lunar}", self.short_date),
        )
    }

    // ---- 類比世界時鐘 ----

    /// 某城市的錶面；白天淺色、夜晚深色。
    fn city_face(&self, city: &City, side: f32) -> UiNode {
        let offset = city_offset_at(city, self.env.now_ms);
        let hour = LocalDateTime::from_unix_ms(self.env.now_ms, offset).hour;
        self.face(side, offset, Some(!DAYTIME.contains(&hour)))
    }

    pub(super) fn world_dials(&self) -> UiNode {
        let (slots, side) = match self.size {
            WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => (1, SLIM_DIAL_DIP),
            // 錶面縮小一點：城市名才不會貼到下一列的錶面
            WidgetSize::Small2x2 => (4, 42.0),
            WidgetSize::Medium4x2 => (4, 68.0),
            WidgetSize::Tall2x4 => (4, 58.0),
            WidgetSize::Large4x4 => (6, 92.0),
            // 欄較窄：錶面之間留出與 4×4 相同的距離
            WidgetSize::XLarge6x4 => (6, 84.0),
        };
        let mut cities = if slots == 1 {
            self.two_cities()
        } else {
            self.grid_cities(slots)
        };
        cities.truncate(slots);
        // 12 小時制的「上午」比數字高：橫條三行的字略縮才放得下
        let line = if self.clock.use_24h {
            FONT_BODY_MIN_DIP
        } else {
            FONT_SECONDARY_MIN_DIP
        };
        // 一座城市也沒選：至少還有本地的錶面
        let Some(first) = cities.first() else {
            return self.dial_card();
        };
        match self.size {
            WidgetSize::Narrow1x2 => {
                let offset = city_offset_at(first, self.env.now_ms);
                let (time, half) = self.clock.format_time(self.env.now_ms, offset, false);
                let mut children = vec![
                    centered_row(0.0, vec![self.city_face(first, side)]),
                    UiNode::Spacer,
                    centered(first.label, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary),
                    text(
                        format!("[center]{time}"),
                        FONT_BODY_MIN_DIP,
                        600,
                        SemanticColor::Primary,
                    ),
                ];
                // 「下午 11:30」比卡片寬：上下午另起一行
                children.extend(half.map(centered_caption));
                children.push(centered_caption(&self.short_diff(first)));
                slim_card(0.0, children)
            }
            WidgetSize::Short2x1 => UiNode::HStack {
                gap: 10.0,
                padding: CARD_PADDING_SLIM_DIP,
                children: vec![
                    self.city_face(first, side),
                    middle_column(
                        0.0,
                        vec![
                            flexible_text(first.label, line, 500, SemanticColor::Primary),
                            text(self.city_time(first), line, 600, SemanticColor::Primary),
                            caption(self.short_diff(first)),
                        ],
                    )
                    .with_flex_share(1.0),
                ],
            },
            WidgetSize::Tall2x4 => {
                let rows = cities
                    .iter()
                    .map(|city| {
                        hstack(
                            10.0,
                            vec![
                                self.city_face(city, side),
                                vstack(
                                    0.0,
                                    vec![
                                        city_name(city),
                                        text(
                                            self.city_time(city),
                                            if self.clock.use_24h { 17.0 } else { 12.0 },
                                            600,
                                            SemanticColor::Primary,
                                        ),
                                        caption(self.short_diff(city)),
                                    ],
                                )
                                .with_flex_share(1.0),
                            ],
                        )
                    })
                    .collect();
                card(0.0, Self::spread(Vec::new(), rows))
            }
            WidgetSize::Small2x2 => card(0.0, self.dial_rows(&cities, 2, side, 1)),
            WidgetSize::Medium4x2 => card(0.0, self.dial_rows(&cities, 4, side, 3)),
            WidgetSize::Large4x4 => card(0.0, self.dial_rows(&cities, 3, side, 3)),
            WidgetSize::XLarge6x4 => card_row(
                16.0,
                vec![
                    vstack(0.0, self.dial_rows(&cities, 3, side, 3)).with_width(282.0),
                    UiNode::v_divider(),
                    self.office_hours(&cities).with_flex_share(1.0),
                ],
            ),
        }
    }

    /// 錶面排成 `columns` 欄；下方寫名稱、時間、時差的前 `lines` 行。空格留白，位置不補。
    fn dial_rows(&self, cities: &[&City], columns: usize, side: f32, lines: usize) -> Vec<UiNode> {
        let rows = cities
            .chunks(columns)
            .map(|row| {
                let mut blocks: Vec<UiNode> = row
                    .iter()
                    .map(|city| {
                        let small = lines == 1;
                        let name_size = if small {
                            FONT_CAPTION_MIN_DIP
                        } else {
                            FONT_BODY_MIN_DIP
                        };
                        let mut block = vec![
                            centered_row(0.0, vec![self.city_face(city, side)]),
                            centered(city.label, name_size, 600, SemanticColor::Primary),
                            centered(
                                &self.city_time(city),
                                FONT_SECONDARY_MIN_DIP,
                                600,
                                SemanticColor::Primary,
                            ),
                            centered(
                                &self.short_diff(city),
                                FONT_CAPTION_MIN_DIP,
                                500,
                                SemanticColor::Secondary,
                            ),
                        ];
                        block.truncate(lines + 1);
                        vstack(0.0, block).with_flex_share(1.0)
                    })
                    .collect();
                while blocks.len() < columns {
                    blocks.push(vstack(0.0, Vec::new()).with_flex_share(1.0));
                }
                hstack(4.0, blocks)
            })
            .collect();
        Self::spread(Vec::new(), rows)
    }

    /// 各地的上班時段落在本地的幾點：一座城市一條，直線是現在。
    fn office_hours(&self, cities: &[&City]) -> UiNode {
        let now = self.now();
        let minute = i32::try_from(now.seconds_of_day() / 60).unwrap_or(0);
        let share = |minutes: i32| f64::from(minutes) / f64::from(DAY_MINUTES);
        let rows = cities
            .iter()
            .map(|city| {
                let shift = self.env.offset_minutes - city_offset_at(city, self.env.now_ms);
                let from = (OFFICE_MINUTES.0 + shift).rem_euclid(DAY_MINUTES);
                let to = (OFFICE_MINUTES.1 + shift).rem_euclid(DAY_MINUTES);
                let spans = if from < to {
                    format!("{:.4}-{:.4}", share(from), share(to))
                } else if to == 0 {
                    format!("{:.4}-1", share(from))
                } else {
                    // 跨過本地午夜：分成兩段
                    format!("0-{:.4},{:.4}-1", share(to), share(from))
                };
                let hour = |at: i32| format!("{:02}:{:02}", at / 60, at % 60);
                vstack(
                    3.0,
                    vec![
                        hstack(
                            4.0,
                            vec![
                                city_name(city),
                                UiNode::Spacer,
                                caption(format!("{}–{}", hour(from), hour(to))),
                            ],
                        ),
                        scene(
                            &format!("day_bar:{:.4},{spans}", share(minute)),
                            165.0,
                            14.0,
                        ),
                    ],
                )
            })
            .collect();
        let heading = vstack(
            0.0,
            vec![section("各地 9 到 18 點"), caption("換算成本地時間")],
        );
        vstack(0.0, Self::spread(vec![heading, UiNode::Spacer], rows))
    }
}
