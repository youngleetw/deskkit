//! 高四格卡片共用的區塊：小標題、統計格與最近 7 天的直條圖。

#![forbid(unsafe_code)]

use deskkit_sdk::{FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode};

use crate::history::{Day, weekday_char};
use crate::shared::{centered_text, column, row};

/// 直條的寬度 (DIP)：一條 `[bar]` 的固定寬度。
///
/// 並排幾條可以更寬，但邊緣落在像素之間時會露出接縫，圓頭也讓頂端不平；一條則在任何縮放比例都平整。
const BAR_DIP: f32 = 3.0;
/// 最矮的直條 (DIP)：引擎的 `[bar]` 至少這麼高，數量很少的日子以此代表。
const MIN_COLUMN_DIP: f32 = 12.0;

/// 直條圖連同小標題與星期的高度；`height` 為最高的直條。
#[must_use]
pub fn chart_height(height: f32) -> f32 {
    height + 40.0
}

/// 一行文字；放不下時由引擎省略。
#[must_use]
pub fn label(content: impl Into<String>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis: true,
    }
}

/// 不可省略的數值。
#[must_use]
pub fn value(content: impl Into<String>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis: false,
    }
}

/// 區塊的小標題：名稱在左，補充在右。
#[must_use]
pub fn heading(name: impl Into<String>, note: Option<String>) -> UiNode {
    let mut children = vec![
        label(name, FONT_SECONDARY_MIN_DIP, 600, SemanticColor::Secondary),
        UiNode::Spacer,
    ];
    children.extend(
        note.map(|text| value(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)),
    );
    row(6.0, children)
}

/// 以細線分隔、間距平均的區塊。
#[must_use]
pub fn divided(blocks: Vec<UiNode>) -> UiNode {
    let mut children = Vec::with_capacity(blocks.len() * 4);
    for (index, block) in blocks.into_iter().enumerate() {
        if index > 0 {
            children.extend([UiNode::Spacer, UiNode::divider(), UiNode::Spacer]);
        }
        children.push(block);
    }
    column(0.0, children).with_flex_share(1.0)
}

/// 以細線分隔、固定間距、由上往下排的區塊。
#[must_use]
pub fn stack(blocks: Vec<UiNode>) -> UiNode {
    let mut children = Vec::with_capacity(blocks.len() * 4);
    for (index, block) in blocks.into_iter().enumerate() {
        if index > 0 {
            children.extend([space(6.0), UiNode::divider(), space(6.0)]);
        }
        children.push(block);
    }
    column(0.0, children)
}

/// 固定高度的留白，不佔寬度。
#[must_use]
pub fn space(height_dip: f32) -> UiNode {
    let edge = || column(0.0, Vec::new());
    column(height_dip.max(0.0), vec![edge(), edge()])
}

/// 一格統計：數值在上，名稱在下。
#[must_use]
pub fn stat(text: impl Into<String>, name: &str) -> UiNode {
    column(
        0.0,
        vec![
            value(text, 17.0, 600, SemanticColor::Primary),
            label(name, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary),
        ],
    )
    .with_flex_share(1.0)
}

/// 最近 7 天的直條圖：高度為當天的數量（以最多的一天為滿格），今天以強調色標示，下方為星期。
///
/// 沒有紀錄的日子不畫直條。
#[must_use]
pub fn week_columns(
    week: &[Day; 7],
    amount: impl Fn(&Day) -> u32,
    height: f32,
    title: UiNode,
) -> UiNode {
    let best = week.iter().map(&amount).max().unwrap_or(0);
    let last = week.len() - 1;
    let mut columns = Vec::with_capacity(week.len());
    let mut names = Vec::with_capacity(week.len());
    for (index, day) in week.iter().enumerate() {
        let today = index == last;
        let done = amount(day);
        let bar = if done == 0 {
            space(height + 2.0)
        } else {
            let tall = (ratio(done, best) * height).max(MIN_COLUMN_DIP);
            let color = if today {
                SemanticColor::Accent
            } else {
                SemanticColor::Tertiary
            };
            column(
                0.0,
                vec![
                    space(height - tall),
                    row(
                        0.0,
                        vec![UiNode::Spacer, solid_bar(tall, color), UiNode::Spacer],
                    ),
                ],
            )
        };
        columns.push(bar.with_flex_share(1.0));
        let (weight, color) = if today {
            (600, SemanticColor::Primary)
        } else {
            (500, SemanticColor::Secondary)
        };
        names.push(
            centered_text(
                weekday_char(day.day),
                FONT_SECONDARY_MIN_DIP,
                weight,
                color,
                false,
            )
            .with_flex_share(1.0),
        );
    }
    column(
        0.0,
        vec![
            title,
            space(4.0),
            row(0.0, columns),
            UiNode::divider(),
            space(2.0),
            row(0.0, names),
        ],
    )
}

/// 一根 `height` 高的直條。
fn solid_bar(height: f32, color: SemanticColor) -> UiNode {
    // 引擎的 `[bar]` 高為字級的 1.25 倍，上下各留 1 DIP
    let bar = value("[bar]", (height + 2.0) / 1.25, 400, color);
    column(0.0, vec![bar]).with_width(BAR_DIP)
}

/// 名稱在左、數值靠右的多列資料。
#[must_use]
pub fn facts(gap: f32, rows: Vec<(&'static str, String)>) -> UiNode {
    let rows = rows.into_iter().map(|(name, text)| {
        row(
            6.0,
            vec![
                label(name, FONT_BODY_MIN_DIP, 500, SemanticColor::Secondary),
                UiNode::Spacer,
                value(text, FONT_BODY_MIN_DIP, 500, SemanticColor::Primary),
            ],
        )
    });
    column(gap, rows.collect())
}

/// 比例；上限為 0 時為 0。
#[must_use]
pub fn ratio(part: u32, whole: u32) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let ratio = part as f32 / whole.max(1) as f32;
    ratio.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_sdk::FlatNodeKind;

    /// 每天只有一條 `[bar]`：任何縮放比例都是平整的一塊，不會有接縫。
    #[test]
    fn week_columns_are_single_flat_bars() {
        let week: [Day; 7] = std::array::from_fn(|i| Day {
            day: 20_000 + i64::try_from(i).unwrap_or(0),
            count: 3,
            ..Day::default()
        });
        let flat = week_columns(&week, |d| d.count, 36.0, UiNode::Spacer).to_flat_nodes();
        let bars: Vec<SemanticColor> = flat
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Text { content, color, .. } if content == "[bar]" => Some(*color),
                _ => None,
            })
            .collect();
        assert_eq!(bars.len(), 7);
        assert_eq!(bars[6], SemanticColor::Accent);
        assert!(bars[..6].iter().all(|c| *c == SemanticColor::Tertiary));
    }
}
