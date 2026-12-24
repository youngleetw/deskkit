//! 高四格卡片的明細區塊：小標題、統計格、這一組的時間軸與最近 7 天的直條圖，都畫在固定的矩形上。

#![forbid(unsafe_code)]

use deskkit_sdk::{FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode};

use crate::canvas::{Canvas, Rect};
use crate::frame::centered;
use crate::history::{Day, weekday_char};
use crate::shared::{column, label, ratio, row, value};

/// 直條的寬度 (DIP)。
const BAR_DIP: f32 = 8.0;
/// 最矮的直條 (DIP)：有紀錄的日子一定看得見。
const MIN_BAR_DIP: f32 = 4.0;

/// 固定高度的留白，不佔寬度。
#[must_use]
pub fn strut(height: f32) -> UiNode {
    let edge = || column(0.0, Vec::new());
    column(height.max(0.0), vec![edge(), edge()])
}

/// 區塊的小標題：名稱在左，補充在右；高 17。
pub fn heading(
    c: &mut Canvas,
    (x, y, width): (f32, f32, f32),
    name: impl Into<String>,
    extra: Option<String>,
) {
    let mut cells = vec![
        label(name, FONT_SECONDARY_MIN_DIP, 600, SemanticColor::Secondary),
        UiNode::Spacer,
    ];
    cells.extend(extra.map(|t| value(t, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)));
    c.put(Rect::new(x, y, width, 17.0), row(6.0, cells));
}

/// 水平細線。
pub fn rule(c: &mut Canvas, x: f32, y: f32, width: f32) {
    c.put(Rect::new(x, y, width, 1.0), UiNode::divider());
}

/// 等寬的一列統計：數值在上，名稱在下；高 40。
pub fn stats(c: &mut Canvas, (x, y, width): (f32, f32, f32), items: &[(String, &'static str)]) {
    #[allow(clippy::cast_precision_loss)]
    let cell = (width / items.len().max(1) as f32).floor();
    let mut left = x;
    for (text, name) in items {
        c.put(
            Rect::new(left, y, cell, 23.0),
            value(text.clone(), 17.0, 600, SemanticColor::Primary),
        );
        c.put(
            Rect::new(left, y + 23.0, cell, 17.0),
            label(*name, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary),
        );
        left += cell;
    }
}

/// 四段時間軸，依各段的比例填滿；`y` 為細條的中線。
pub fn timeline(c: &mut Canvas, x: f32, y: f32, width: f32, parts: [f32; 4]) {
    let segments = parts.map(|part| {
        UiNode::ProgressBar {
            label: String::new(),
            ratio: part,
            value_text: String::new(),
            color: SemanticColor::Accent,
        }
        .with_flex_share(1.0)
    });
    c.put(
        Rect::new(x, y - 8.0, width, 16.0),
        row(4.0, segments.into()),
    );
}

/// 最近 7 天的直條圖：最多的一天為 `height` 高，今天以強調色標示，下方為星期。
/// 沒有紀錄的日子不畫直條。總高為 `height + 22`。
pub fn week_chart(
    c: &mut Canvas,
    (x, y, width): (f32, f32, f32),
    height: f32,
    week: &[Day; 7],
    amount: impl Fn(&Day) -> u32,
) {
    let best = week.iter().map(&amount).max().unwrap_or(0);
    let base = y + height;
    let cell = width / 7.0;
    let mut middle = x + cell * 0.5;
    for (index, day) in week.iter().enumerate() {
        let today = index == week.len() - 1;
        // 落在整數像素上，每根一樣寬、邊緣一樣清楚
        let center = middle.round();
        let done = amount(day);
        if done > 0 {
            let tall = (ratio(done, best) * height).round().max(MIN_BAR_DIP);
            let color = if today {
                SemanticColor::Accent
            } else {
                SemanticColor::Tertiary
            };
            // `[col]` 高為字級的 1.25 倍，上下各留 1 DIP
            c.put(
                Rect::new(
                    center - BAR_DIP * 0.5,
                    base - tall - 1.0,
                    BAR_DIP,
                    tall + 2.0,
                ),
                value("[col]", (tall + 2.0) / 1.25, 400, color),
            );
        }
        let (weight, color) = if today {
            (600, SemanticColor::Primary)
        } else {
            (500, SemanticColor::Secondary)
        };
        c.put(
            Rect::new(center - 9.0, base + 5.0, 18.0, 17.0),
            centered(weekday_char(day.day), FONT_SECONDARY_MIN_DIP, weight, color),
        );
        middle += cell;
    }
    rule(c, x, base + 1.0, width);
}
