//! `1×2` 直條與 `2×1` 橫條：一項指標的名稱、數值與一種圖形，沒有標題列也沒有按鈕。

use deskkit_sdk::{SemanticColor, UiNode, WidgetSize};

use crate::history::History;
use crate::shared::{
    LABEL_SIZE, Levels, SLIM_RING, TITLE_SIZE, bar, centered, chart, fixed_column, flex_column,
    narrow_trend, note, number, ring, row, slim_card, stack, text, title,
};

/// 圖形的種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// 圓環
    Ring,
    /// 橫條
    Bar,
    /// 走勢
    Trend,
}

/// 一項指標。
pub struct Slim<'a> {
    /// 名稱：最多 4 個中文字
    pub name: &'a str,
    /// 目前數值；讀不到時為 `None`
    pub pct: Option<f32>,
    /// 提醒色的門檻
    pub levels: Levels,
    /// 最重要的一兩項細節，每項不超過 52 DIP
    pub details: Vec<String>,
    /// 走勢
    pub history: &'a History,
}

/// 圓環中央數值的字級 (DIP)。
const RING_VALUE: f32 = 14.0;

impl Slim<'_> {
    fn value(&self) -> String {
        self.pct
            .map_or_else(|| "--".to_string(), crate::shared::percent)
    }

    fn color(&self) -> SemanticColor {
        self.levels.color(self.pct.unwrap_or(0.0))
    }

    fn text_color(&self) -> SemanticColor {
        self.levels.text_color(self.pct.unwrap_or(0.0))
    }

    fn ring(&self) -> UiNode {
        ring("", self.pct.unwrap_or(0.0), self.value(), self.color())
            .with_value_font_size(RING_VALUE)
            .with_width(SLIM_RING)
    }

    /// 產生 `1×2` 或 `2×1` 的版面。
    #[must_use]
    pub fn render(&self, size: WidgetSize, look: Look) -> UiNode {
        if size == WidgetSize::Narrow1x2 {
            self.narrow(look)
        } else {
            self.short(look)
        }
    }

    fn narrow(&self, look: Look) -> UiNode {
        let name = centered(self.name, LABEL_SIZE, 600, SemanticColor::Secondary);
        let value = centered(self.value(), 20.0, 600, self.text_color());
        let detail =
            |content: &String| centered(content, LABEL_SIZE, 400, SemanticColor::Secondary);
        match look {
            Look::Ring => {
                let mut children = vec![row(0.0, vec![self.ring()]), name];
                children.extend(self.details.iter().map(detail));
                slim_card(4.0, children)
            }
            Look::Bar => {
                let mut children = vec![
                    name,
                    value,
                    bar(self.pct.unwrap_or(0.0) / 100.0, self.color()),
                ];
                children.extend(self.details.iter().map(detail));
                slim_card(4.0, children)
            }
            Look::Trend => narrow_trend(
                vec![name, value],
                chart(self.history, self.color(), 0),
                self.details.first().map(detail).into_iter().collect(),
            ),
        }
    }

    fn short(&self, look: Look) -> UiNode {
        match look {
            Look::Ring => {
                let mut words = vec![text(self.name, TITLE_SIZE, 600, SemanticColor::Primary)];
                words.extend(self.details.iter().take(2).map(note));
                slim_card(0.0, vec![row(12.0, vec![self.ring(), stack(0.0, words)])])
            }
            Look::Bar => slim_card(
                2.0,
                vec![
                    row(
                        6.0,
                        vec![
                            title(self.name),
                            UiNode::Spacer,
                            number(self.value(), 20.0, 600, self.text_color()),
                        ],
                    ),
                    bar(self.pct.unwrap_or(0.0) / 100.0, self.color()),
                ],
            ),
            Look::Trend => {
                let left = vec![
                    note(self.name),
                    number(self.value(), 20.0, 600, self.text_color()),
                ];
                UiNode::HStack {
                    gap: 10.0,
                    padding: deskkit_sdk::CARD_PADDING_SLIM_DIP,
                    children: vec![
                        fixed_column(54.0, 1.0, left),
                        flex_column(0.0, vec![chart(self.history, self.color(), 0)]),
                    ],
                }
            }
        }
    }
}
