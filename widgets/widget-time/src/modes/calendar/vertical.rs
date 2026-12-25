//! 直排農曆：國曆的大字，旁邊是由上到下、由右到左的農曆（年、月日、節日或節氣）。
//!
//! 宿主的文字沒有直排：每個字一個節點往下排。

use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP,
    SemanticColor, UiNode, WidgetSize,
};

use super::{Calendar, Today, day_node, month_name, year_month};
use crate::almanac::{
    DayStyle, date_with_weekday, days_word, moment_line, moment_tiny, month, section,
    weeks_in_month,
};
use crate::astro::term_on;
use crate::holidays;
use crate::lunar::{format_lunar_date, lunar_from_epoch_day};
use crate::shared::{
    caption, card, card_row, centered, centered_caption, centered_row, flexible_text, hstack,
    slim_card, text, vstack, weekday_text,
};

/// 直排各行之間的距離 (DIP)。
const COLUMN_GAP: f32 = 3.0;

/// 今天的農曆文字。
struct Lunar {
    /// `丙午馬年`
    year: String,
    /// `冬月十七`、`閏六月初一`
    day: String,
}

/// 直排一行的欄寬。
fn column_width(size: f32) -> f32 {
    (size * 1.25).ceil()
}

/// 直排的一行：每個字一列。
fn column(content: &str, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    let letters = content
        .chars()
        .map(|letter| text(format!("[center]{letter}"), size, weight, color))
        .collect();
    vstack(0.0, letters).with_width(column_width(size))
}

impl Calendar {
    fn lunar_words(today: &Today) -> Option<Lunar> {
        let full = format_lunar_date(lunar_from_epoch_day(today.date.epoch_day)?);
        let (year, day) = full.split_once(' ')?;
        Some(Lunar {
            year: year.to_string(),
            day: day.to_string(),
        })
    }

    /// 今天的節日或節氣；都不是時為 `None`。
    fn occasion_today(today: &Today) -> Option<String> {
        let day = today.date.epoch_day;
        holidays::between(day, day + 1)
            .into_iter()
            .find(|holiday| holiday.listed)
            .map(|holiday| holiday.name)
            .or_else(|| term_on(day).map(str::to_string))
    }

    /// 直排的農曆，由右往左讀：年在最右邊，接著月日，最左邊是今天的節日或節氣。
    ///
    /// 超出農曆表範圍（2101 年之後）時改為直排的星期。
    fn vertical_lunar(today: &Today, size: f32, small: f32, with_year: bool) -> UiNode {
        let Some(lunar) = Self::lunar_words(today) else {
            let weekday = weekday_text(today.date.epoch_day);
            return column(weekday, size, 600, SemanticColor::Primary);
        };
        let mut columns = Vec::with_capacity(3);
        let mut width = 0.0;
        if let Some(name) = Self::occasion_today(today) {
            columns.push(column(&name, small, 600, SemanticColor::Accent));
            width += column_width(small) + COLUMN_GAP;
        }
        // 閏月多一個字：略縮，仍在同樣的高度裡
        let size = if lunar.day.chars().count() > 4 {
            (size * 0.8).floor()
        } else {
            size
        };
        columns.push(column(&lunar.day, size, 600, SemanticColor::Primary));
        width += column_width(size);
        if with_year {
            columns.push(column(&lunar.year, small, 500, SemanticColor::Secondary));
            width += COLUMN_GAP + column_width(small);
        }
        hstack(COLUMN_GAP, columns).with_width(width)
    }

    /// 三行直排的寬度；今天沒有節日或節氣時是兩行。
    fn vertical_width(today: &Today, size: f32, small: f32) -> f32 {
        let sides: f32 = if Self::occasion_today(today).is_some() {
            2.0
        } else {
            1.0
        };
        sides.mul_add(column_width(small) + COLUMN_GAP, column_width(size))
    }

    /// 星期（紅色）與月份一行。
    fn vertical_heading(today: &Today) -> UiNode {
        hstack(
            5.0,
            vec![
                text(
                    weekday_text(today.date.epoch_day),
                    FONT_BODY_MIN_DIP,
                    600,
                    SemanticColor::Danger,
                ),
                flexible_text(
                    month_name(today.date.month),
                    FONT_BODY_MIN_DIP,
                    600,
                    SemanticColor::Secondary,
                ),
            ],
        )
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn render_vertical(&self, size: WidgetSize, today: &Today) -> UiNode {
        let day = today.date.epoch_day;
        match size {
            WidgetSize::Narrow1x2 => {
                let date = format!("{}/{}", today.date.month, today.date.day);
                slim_card(
                    0.0,
                    vec![
                        centered_row(0.0, vec![Self::vertical_lunar_day(today)]),
                        UiNode::Spacer,
                        centered_caption(&date),
                        centered(
                            weekday_text(day),
                            FONT_SECONDARY_MIN_DIP,
                            600,
                            SemanticColor::Danger,
                        ),
                    ],
                )
            }
            // 橫條放不下直排：改為一行大字
            WidgetSize::Short2x1 => {
                let date = date_with_weekday(day, day);
                let lines = Self::lunar_words(today).map_or_else(
                    || vec![text(&*date, 20.0, 600, SemanticColor::Primary)],
                    |lunar| {
                        vec![
                            text(&*lunar.day, 20.0, 600, SemanticColor::Primary),
                            flexible_text(
                                format!("{date} · {}", lunar.year),
                                FONT_SECONDARY_MIN_DIP,
                                500,
                                SemanticColor::Secondary,
                            ),
                        ]
                    },
                );
                slim_card(0.0, lines)
            }
            WidgetSize::Small2x2 => card_row(
                4.0,
                vec![
                    vstack(
                        0.0,
                        vec![
                            Self::vertical_heading(today),
                            UiNode::Spacer,
                            day_node(today, 62.0),
                            UiNode::Spacer,
                        ],
                    )
                    .with_flex_share(1.0),
                    vstack(
                        0.0,
                        vec![
                            UiNode::Spacer,
                            Self::vertical_lunar_small(today),
                            UiNode::Spacer,
                        ],
                    )
                    .with_width(column_width(19.0) + COLUMN_GAP + column_width(FONT_BODY_MIN_DIP)),
                ],
            ),
            WidgetSize::Medium4x2 => {
                let next = self
                    .upcoming_days(today, 3)
                    .iter()
                    .map(|moment| moment_tiny(moment, day))
                    .collect();
                let mut right = vec![section("接下來"), UiNode::Spacer];
                right.push(vstack(CARD_GAP_COMPACT_DIP, next));
                right.push(UiNode::Spacer);
                card_row(
                    14.0,
                    vec![
                        vstack(
                            0.0,
                            vec![
                                Self::vertical_heading(today),
                                day_node(today, 64.0),
                                UiNode::Spacer,
                                caption(format!("{} 年", today.date.year)),
                            ],
                        )
                        .with_width(88.0),
                        vstack(
                            0.0,
                            vec![
                                UiNode::Spacer,
                                Self::vertical_lunar(today, 22.0, FONT_BODY_MIN_DIP, true),
                                UiNode::Spacer,
                            ],
                        )
                        .with_width(Self::vertical_width(
                            today,
                            22.0,
                            FONT_BODY_MIN_DIP,
                        )),
                        UiNode::v_divider(),
                        vstack(0.0, right).with_flex_share(1.0),
                    ],
                )
            }
            WidgetSize::Tall2x4 => card(
                0.0,
                vec![
                    Self::vertical_heading(today),
                    day_node(today, 72.0),
                    UiNode::Spacer,
                    UiNode::divider(),
                    UiNode::Spacer,
                    centered_row(0.0, vec![Self::vertical_lunar(today, 26.0, 15.0, true)]),
                    UiNode::Spacer,
                    vstack(
                        0.0,
                        self.upcoming_days(today, 1)
                            .iter()
                            .map(|moment| moment_tiny(moment, day))
                            .collect(),
                    ),
                ],
            ),
            WidgetSize::Large4x4 => self.vertical_large(today),
            WidgetSize::XLarge6x4 => self.vertical_wide(today),
        }
    }

    /// 1×2：只排月日，字放大。
    fn vertical_lunar_day(today: &Today) -> UiNode {
        let Some(lunar) = Self::lunar_words(today) else {
            return column(
                weekday_text(today.date.epoch_day),
                22.0,
                600,
                SemanticColor::Primary,
            );
        };
        let size = if lunar.day.chars().count() > 4 {
            15.0
        } else {
            18.0
        };
        column(&lunar.day, size, 600, SemanticColor::Primary)
    }

    /// 2×2：月日與年；是節日或節氣時，年讓位給名稱。
    fn vertical_lunar_small(today: &Today) -> UiNode {
        let occasion = Self::occasion_today(today).is_some();
        Self::vertical_lunar(today, 19.0, FONT_BODY_MIN_DIP, !occasion)
    }

    /// 明天起的節日與節氣。
    fn upcoming_days(&self, today: &Today, count: usize) -> Vec<crate::almanac::Moment> {
        let mut moments = self.occasions(today, count + 1);
        moments.retain(|moment| moment.day > today.date.epoch_day);
        moments.truncate(count);
        moments
    }

    /// 只在今天、初一、十五、節日與節氣的格子下寫農曆的月曆。
    fn sparse_month(&self, today: &Today) -> UiNode {
        month(
            today.date.year,
            today.date.month,
            self.start_monday,
            DayStyle {
                today: today.date.epoch_day,
                notes: true,
                sparse: true,
                min_weeks: 0,
                marked: &|day| self.show_events && self.events.has_mark(day),
            },
        )
    }

    /// 左：月曆與接下來的日子；右：今天的大字與直排農曆。
    fn vertical_large(&self, today: &Today) -> UiNode {
        let day = today.date.epoch_day;
        // 跨六週的月份少列一個日子
        let weeks = weeks_in_month(today.date.year, today.date.month, self.start_monday);
        let left = vec![
            section(&year_month(today)),
            self.sparse_month(today),
            UiNode::Spacer,
        ];
        let next = self
            .upcoming_days(today, if weeks > 5 { 2 } else { 3 })
            .iter()
            .map(|moment| moment_line(moment, day))
            .collect();
        card(
            if weeks > 5 { 3.0 } else { 7.0 },
            vec![
                hstack(
                    14.0,
                    vec![
                        vstack(3.0, left).with_flex_share(1.0),
                        Self::vertical_today(today, 72.0),
                    ],
                ),
                UiNode::divider(),
                vstack(CARD_GAP_COMPACT_DIP, next),
            ],
        )
    }

    /// 今天的一欄：星期、日期，下面直排農曆。
    fn vertical_today(today: &Today, width: f32) -> UiNode {
        vstack(
            0.0,
            vec![
                text(
                    format!("[center]{}", weekday_text(today.date.epoch_day)),
                    FONT_BODY_MIN_DIP,
                    600,
                    SemanticColor::Danger,
                ),
                text(
                    format!("[center]{}", today.date.day),
                    44.0,
                    500,
                    SemanticColor::Primary,
                ),
                UiNode::Spacer,
                centered_row(0.0, vec![Self::vertical_lunar(today, 24.0, 13.0, true)]),
                UiNode::Spacer,
            ],
        )
        .with_width(width)
    }

    /// 左：今天；中：月曆；右：接下來的節日與節氣。
    fn vertical_wide(&self, today: &Today) -> UiNode {
        let day = today.date.epoch_day;
        let middle = vec![section(&year_month(today)), self.sparse_month(today)];
        let next = self
            .upcoming_days(today, 6)
            .iter()
            .map(|moment| {
                vstack(
                    0.0,
                    vec![
                        flexible_text(
                            &*moment.name,
                            FONT_BODY_MIN_DIP,
                            600,
                            SemanticColor::Primary,
                        ),
                        hstack(
                            4.0,
                            vec![
                                text(
                                    date_with_weekday(moment.day, day),
                                    FONT_CAPTION_MIN_DIP,
                                    500,
                                    SemanticColor::Secondary,
                                ),
                                UiNode::Spacer,
                                caption(days_word(moment.day - day)),
                            ],
                        ),
                    ],
                )
            })
            .collect::<Vec<_>>();
        let mut right = vec![section("接下來")];
        for row in next {
            right.push(UiNode::Spacer);
            right.push(row);
        }
        card_row(
            14.0,
            vec![
                Self::vertical_today(today, 76.0),
                UiNode::v_divider(),
                vstack(5.0, middle).with_flex_share(1.0),
                UiNode::v_divider(),
                vstack(0.0, right).with_width(118.0),
            ],
        )
    }
}
