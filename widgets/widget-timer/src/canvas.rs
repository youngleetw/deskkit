//! 固定位置的版面：內容以矩形擺放，再換成版面引擎認得的直欄與橫列。
//!
//! 版面引擎沒有固定高度的容器，內容一變其他東西就跟著移動。這裡每一塊都先有自己的矩形，
//! 用固定高度的支柱撐出列、固定寬度的欄撐出位置，所以換了文字、階段或列數，其他元素都不動。

#![forbid(unsafe_code)]

use deskkit_sdk::UiNode;

use crate::sections::strut;
use crate::shared::{column, row};

/// 小於這個差距視為同一條線 (DIP)。
const EPS: f32 = 0.05;

/// 內容區座標的矩形 (DIP)。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    /// 左
    pub x: f32,
    /// 上
    pub y: f32,
    /// 寬
    pub w: f32,
    /// 高
    pub h: f32,
}

impl Rect {
    /// 建立矩形。
    #[must_use]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    fn right(&self) -> f32 {
        self.x + self.w
    }

    fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// 擺在矩形裡的一塊內容。
#[derive(Debug, Clone)]
struct Item {
    rect: Rect,
    node: UiNode,
    /// 靠右，寬度依內容
    right: bool,
}

/// 收集矩形與內容，最後換成一棵節點樹。
#[derive(Debug, Clone, Default)]
pub struct Canvas {
    items: Vec<Item>,
}

impl Canvas {
    /// 內容佔滿矩形的寬度，垂直置中。
    pub fn put(&mut self, rect: Rect, node: UiNode) {
        self.items.push(Item {
            rect,
            node,
            right: false,
        });
    }

    /// 內容靠矩形的右緣，垂直置中。
    pub fn put_right(&mut self, rect: Rect, node: UiNode) {
        self.items.push(Item {
            rect,
            node,
            right: true,
        });
    }

    /// 換成內容區寬 `width`、高 `height`，四周留 `padding` 的根節點。
    #[must_use]
    pub fn into_root(self, width: f32, height: f32, padding: f32) -> UiNode {
        let area = Rect::new(0.0, 0.0, width, height);
        UiNode::VStack {
            gap: 0.0,
            padding,
            children: rows(area, self.items),
        }
    }
}

/// 固定寬度的空欄。
fn gap(width: f32) -> UiNode {
    column(0.0, Vec::new()).with_width(width)
}

/// 依起點排序後，把範圍互不重疊的內容分成幾組。
fn split(
    mut items: Vec<Item>,
    start: fn(&Rect) -> f32,
    end: fn(&Rect) -> f32,
) -> Vec<(f32, f32, Vec<Item>)> {
    items.sort_by(|a, b| start(&a.rect).total_cmp(&start(&b.rect)));
    let mut groups: Vec<(f32, f32, Vec<Item>)> = Vec::new();
    for item in items {
        let (from, to) = (start(&item.rect), end(&item.rect));
        match groups.last_mut() {
            Some(last) if from < last.1 - EPS => {
                last.1 = last.1.max(to);
                last.2.push(item);
            }
            _ => groups.push((from, to, vec![item])),
        }
    }
    groups
}

/// 由上往下的各列，加起來正好是 `area` 的高度。
fn rows(area: Rect, items: Vec<Item>) -> Vec<UiNode> {
    let mut out = Vec::new();
    let mut y = area.y;
    for (top, bottom, group) in split(items, |r| r.y, Rect::bottom) {
        if top - y > EPS {
            out.push(strut(top - y));
        }
        out.push(band(Rect::new(area.x, top, area.w, bottom - top), group));
        y = bottom;
    }
    if area.bottom() - y > EPS {
        out.push(strut(area.bottom() - y));
    }
    out
}

/// 高度固定為 `area.h` 的一列，內容由左到右。
fn band(area: Rect, items: Vec<Item>) -> UiNode {
    let groups = split(items, |r| r.x, Rect::right);
    // 每一格都只有一塊同高的內容時，一根支柱就夠
    let simple = groups.iter().all(
        |(_, _, group)| matches!(group.as_slice(), [only] if (only.rect.h - area.h).abs() < EPS),
    );
    let mut cells = Vec::new();
    if simple {
        cells.push(strut(area.h));
    }
    let mut x = area.x;
    for (left, right, group) in groups {
        if left - x > EPS {
            cells.push(gap(left - x));
        }
        let cell = Rect::new(left, area.y, right - left, area.h);
        if simple {
            cells.extend(group.into_iter().map(placed));
        } else {
            cells.push(column(0.0, rows(cell, group)).with_width(cell.w));
        }
        x = right;
    }
    // 橫列會把內容置中：右邊的空白也要佔滿
    if area.right() - x > EPS {
        cells.push(gap(area.right() - x));
    }
    row(0.0, cells)
}

/// 寬度固定的一塊內容。
fn placed(item: Item) -> UiNode {
    let width = item.rect.w;
    if item.right {
        return row(0.0, vec![UiNode::Spacer, item.node]).with_width(width);
    }
    match &item.node {
        // 橫列裡的圓環會把整列撐高，包一層直欄
        UiNode::RingGaugeStyled { .. } => {
            column(0.0, vec![item.node.with_width(width)]).with_width(width)
        }
        _ => item.node.with_width(width),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::{flatten, label};
    use deskkit_render::layout::{ApproxTextMeasurer, compute_layout_flat};
    use deskkit_sdk::SemanticColor;

    /// 高矮不一、左右各自分列的內容都落在指定的矩形上。
    #[test]
    fn items_land_on_their_rectangles() {
        let rects = [
            Rect::new(0.0, 0.0, 60.0, 100.0),
            Rect::new(80.0, 0.0, 40.0, 20.0),
            Rect::new(130.0, 0.0, 20.0, 20.0),
            Rect::new(80.0, 40.0, 70.0, 30.0),
            Rect::new(10.0, 110.0, 140.0, 18.0),
        ];
        let mut canvas = Canvas::default();
        for (index, rect) in rects.iter().enumerate() {
            canvas.put(
                *rect,
                label(index.to_string(), 12.0, 500, SemanticColor::Primary),
            );
        }
        let flat = flatten(&canvas.into_root(150.0, 128.0, 16.0));
        let out = compute_layout_flat(&flat, 182.0, 160.0, &ApproxTextMeasurer);
        let out = out.unwrap_or_default();
        assert_eq!(out.len(), rects.len());
        for rect in rects {
            let center = rect.y + rect.h / 2.0 + 16.0;
            assert!(
                out.iter().any(|p| (p.x - rect.x - 16.0).abs() < 0.6
                    && (p.width - rect.w).abs() < 0.6
                    && (p.y + p.height / 2.0 - center).abs() < 0.6),
                "{rect:?} {out:?}"
            );
        }
    }
}
