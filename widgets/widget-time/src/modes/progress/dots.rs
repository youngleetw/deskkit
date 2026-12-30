//! 一年點陣：一天一個點（閏年 366 個），過去的實心、今天用強調色、還沒到的淡色。
//!
//! 窄卡放不下一年的點：1×2 改為七天一點，2×1 改為一個月一點。

use deskkit_sdk::time::{LocalDateTime, is_leap_year};
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_PADDING_SLIM_DIP, FONT_BODY_MIN_DIP, SemanticColor, UiNode,
    WidgetSize,
};

use super::{LARGE_SCOPES, Progress, Scope};
use crate::almanac::{fact, section, tile};
use crate::shared::{
    caption, card, card_row, centered, centered_caption, centered_row, hstack, middle_column,
    scene, slim_card, text, title, vstack,
};

/// 圖形裡的一格代表多久。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    /// 一天一點，`(欄, 列)`
    Day(u32, u32),
    /// 一天一點，一列一個月；是否在列首寫月份
    MonthRows(bool),
    /// 七天一點，5 欄 × 11 列
    Week,
    /// 一個月一點，6 欄 × 2 列
    Month,
}

/// 目前的一年畫成點陣。
fn dots(now: &LocalDateTime, unit: Unit, width: f32, height: f32) -> UiNode {
    let total = if is_leap_year(now.year) { 366 } else { 365 };
    let past = now.day_of_year().saturating_sub(1);
    let name = match unit {
        Unit::Day(columns, rows) => format!("{columns}.{rows}.{past}.{total}"),
        Unit::MonthRows(labels) => {
            let labels = if labels { ":labels" } else { "" };
            format!("31.12.{past}.{total}:months{labels}")
        }
        Unit::Week => format!("5.11.{}.53", past / 7),
        Unit::Month => format!("6.2.{}.12", now.month.saturating_sub(1)),
    };
    scene(&format!("year_dots:{name}"), width, height)
}

impl Progress {
    pub(super) fn year_dots(&self, size: WidgetSize, now: &LocalDateTime) -> UiNode {
        let year = self.of(Scope::Year, now);
        let percent = format!("{}%", year.percent());
        let remaining = Scope::Year.remaining_text(year);
        let ordinal = format!("第 {} 天", now.day_of_year());
        match size {
            WidgetSize::Narrow1x2 => slim_card(
                0.0,
                vec![
                    centered_row(0.0, vec![dots(now, Unit::Week, 46.0, 96.0)]),
                    UiNode::Spacer,
                    centered(&percent, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary),
                    centered_caption(&Scope::Year.short_remaining(year)),
                ],
            ),
            WidgetSize::Short2x1 => UiNode::HStack {
                gap: 10.0,
                padding: CARD_PADDING_SLIM_DIP,
                children: vec![
                    middle_column(0.0, vec![dots(now, Unit::Month, 72.0, 24.0)]).with_width(72.0),
                    middle_column(
                        0.0,
                        vec![
                            text(percent, 17.0, 600, SemanticColor::Primary),
                            caption(Scope::Year.short_remaining(year)),
                        ],
                    )
                    .with_flex_share(1.0),
                ],
            },
            WidgetSize::Small2x2 => card(
                0.0,
                vec![
                    dots(now, Unit::Day(23, 16), 128.0, 98.0),
                    UiNode::Spacer,
                    hstack(
                        CARD_GAP_COMPACT_DIP,
                        vec![
                            text(percent, 17.0, 600, SemanticColor::Primary),
                            UiNode::Spacer,
                            caption(remaining),
                        ],
                    ),
                ],
            ),
            WidgetSize::Medium4x2 => card(
                0.0,
                vec![
                    hstack(
                        CARD_GAP_COMPACT_DIP,
                        vec![
                            title(format!("{} 年", now.year)),
                            UiNode::Spacer,
                            caption(format!("{ordinal} · {remaining}")),
                            text(percent, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary),
                        ],
                    ),
                    UiNode::Spacer,
                    dots(now, Unit::MonthRows(false), 304.0, 102.0),
                ],
            ),
            WidgetSize::Tall2x4 => card(
                0.0,
                vec![
                    title(format!("{} 年", now.year)),
                    UiNode::Spacer,
                    dots(now, Unit::Day(16, 23), 128.0, 186.0),
                    UiNode::Spacer,
                    text(percent, 34.0, 500, SemanticColor::Primary),
                    caption(format!("{ordinal} · {}", Scope::Year.short_remaining(year))),
                ],
            ),
            WidgetSize::Large4x4 => self.year_large(now),
            WidgetSize::XLarge6x4 => self.year_wide(now),
        }
    }

    /// 三格數字：過了多少、第幾天、還剩幾天。
    fn year_tiles(&self, now: &LocalDateTime) -> UiNode {
        let year = self.of(Scope::Year, now);
        let (amount, unit) = Scope::Year.remaining(year);
        let tiles = [
            ("今年過了", format!("{}%", year.percent())),
            ("今天是", format!("第 {} 天", now.day_of_year())),
            ("還剩", format!("{amount} {unit}")),
        ];
        hstack(
            12.0,
            tiles
                .into_iter()
                .map(|(label, value)| tile(label, value, 20.0).with_flex_share(1.0))
                .collect(),
        )
    }

    /// 上：一列一個月；下：三格數字、這個月與這一週。
    fn year_large(&self, now: &LocalDateTime) -> UiNode {
        let bar = |scope: Scope| Self::detailed_bar(scope, self.of(scope, now));
        card(
            0.0,
            vec![
                title(format!("{} 年", now.year)),
                UiNode::Spacer,
                dots(now, Unit::MonthRows(true), 304.0, 140.0),
                UiNode::Spacer,
                UiNode::divider(),
                UiNode::Spacer,
                self.year_tiles(now),
                UiNode::Spacer,
                vstack(
                    CARD_GAP_COMPACT_DIP,
                    vec![bar(Scope::Month), bar(Scope::Week)],
                ),
            ],
        )
    }

    /// 左：點陣與三格數字；右：其餘範圍與日期的資訊。
    fn year_wide(&self, now: &LocalDateTime) -> UiNode {
        let left = vec![
            title(format!("{} 年", now.year)),
            UiNode::Spacer,
            dots(now, Unit::MonthRows(true), 304.0, 208.0),
            UiNode::Spacer,
            self.year_tiles(now),
        ];
        let mut right = vec![section("其他範圍")];
        for scope in LARGE_SCOPES.into_iter().filter(|s| *s != Scope::Year) {
            let progress = self.of(scope, now);
            right.push(UiNode::Spacer);
            right.push(Self::secondary_bar(scope, progress));
            right.push(caption(scope.remaining_text(progress)));
        }
        right.push(UiNode::Spacer);
        right.push(UiNode::divider());
        right.push(UiNode::Spacer);
        right.push(vstack(
            5.0,
            Self::facts(now)
                .into_iter()
                .skip(1)
                .take(3)
                .map(|(label, value)| fact(label, value))
                .collect(),
        ));
        card_row(
            16.0,
            vec![
                vstack(0.0, left).with_width(304.0),
                UiNode::v_divider(),
                vstack(0.0, right).with_flex_share(1.0),
            ],
        )
    }
}
