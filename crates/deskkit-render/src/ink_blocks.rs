//! 透明卡片上的文字區塊：版面樹裡看起來是一組的內容（一檔股票、一欄額度、一列預報、一個圓環與標籤）
//! 共用同一種字色，每一組各自依後方的桌布選亮字或深字。
//!
//! 分組只看版面結構與排版結果，不認識任何小工具；新的小工具自動適用。

#![forbid(unsafe_code)]

use deskkit_common::{FlatNodeKind, FlatUiNode};

use crate::layout::{DrawPrimitive, leaf_node_order};

/// 橫列裡的一欄高於這個值（DIP）就自成一組；較矮的是同一列文字的左右兩端，不分開。
const TALL: f32 = 56.0;

/// 同一組裡，左右相隔超過這個距離（DIP）、上下也不相連的文字各自成組：一列左端的名稱與右端的價格
/// 可以不同色；價格與正下方的漲跌、數字與單位仍是同一組。
const APART_X: f32 = 16.0;
/// 上下相隔不超過這個距離（DIP）而且左右重疊的算相連。
const APART_Y: f32 = 20.0;

/// 同一欄的邊緣最多相差多少（DIP）。
const ALIGNED: f32 = 2.0;
/// 同一欄的高度最多相差幾倍。
const ALIKE: f32 = 1.4;
/// 同一欄相鄰兩項最多相隔幾倍高；再遠的只是剛好對齊，不是同一個清單。
const NEXT: f32 = 1.5;

/// 每個原語屬於哪一組（從 0 起連續編號），以及每一組第一個內容節點的 id（辨認同一組用）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Blocks {
    pub of: Vec<usize>,
    pub ids: Vec<u32>,
}

struct Tree<'a> {
    nodes: &'a [FlatUiNode],
    primitives: &'a [DrawPrimitive],
    children: Vec<Vec<usize>>,
    /// 節點對應的原語
    leaf: Vec<Option<usize>>,
    out: Blocks,
}

fn is_container(kind: &FlatNodeKind) -> bool {
    matches!(
        kind,
        FlatNodeKind::VStack | FlatNodeKind::HStack | FlatNodeKind::Grid { .. }
    )
}

/// 自己就是一個主要圖形：圓環、進度條（含單色的細比例條）、走勢圖、時鐘。
fn is_figure(kind: &FlatNodeKind) -> bool {
    matches!(
        kind,
        FlatNodeKind::RingGauge { .. }
            | FlatNodeKind::ArcGauge { .. }
            | FlatNodeKind::AnalogClock { .. }
            | FlatNodeKind::ProgressBar { .. }
            | FlatNodeKind::Sparkline { .. }
    ) || matches!(kind, FlatNodeKind::RangeBar { end, .. } if *end <= 0.0)
}

impl Tree<'_> {
    fn leaves(&self, idx: usize, out: &mut Vec<usize>) {
        out.extend(self.leaf[idx]);
        for &child in &self.children[idx] {
            self.leaves(child, out);
        }
    }

    fn height(&self, idx: usize) -> f32 {
        let mut leaves = Vec::new();
        self.leaves(idx, &mut leaves);
        let (mut top, mut bottom) = (f32::MAX, f32::MIN);
        for p in leaves.into_iter().filter_map(|i| self.primitives.get(i)) {
            top = top.min(p.y);
            bottom = bottom.max(p.y + p.height);
        }
        (bottom - top).max(0.0)
    }

    fn has_figure(&self, idx: usize) -> bool {
        is_figure(&self.nodes[idx].kind) || self.children[idx].iter().any(|c| self.has_figure(*c))
    }

    /// 兩個節點的結構相同（清單的相鄰兩列）。
    fn alike(&self, a: usize, b: usize) -> bool {
        let kind = |i: usize| std::mem::discriminant(&self.nodes[i].kind);
        let (left, right) = (&self.children[a], &self.children[b]);
        kind(a) == kind(b)
            && left.len() == right.len()
            && left.iter().zip(right).all(|(a, b)| kind(*a) == kind(*b))
    }

    /// 直欄裡相鄰且結構相同的容器：清單。只有兩行文字那麼高的是同一項的兩行，不拆開。
    fn is_list(&self, idx: usize) -> bool {
        let rows: Vec<usize> = self.children[idx]
            .iter()
            .copied()
            .filter(|c| {
                !matches!(
                    self.nodes[*c].kind,
                    FlatNodeKind::Spacer | FlatNodeKind::Divider { .. }
                )
            })
            .collect();
        matches!(self.nodes[idx].kind, FlatNodeKind::VStack)
            && rows
                .windows(2)
                .any(|w| is_container(&self.nodes[w[0]].kind) && self.alike(w[0], w[1]))
            && self.height(idx) > TALL
    }

    /// 這個容器要拆成好幾組。
    fn divides(&self, idx: usize) -> bool {
        let children = &self.children[idx];
        match self.nodes[idx].kind {
            FlatNodeKind::VStack => self.is_list(idx) || children.iter().any(|c| self.divides(*c)),
            FlatNodeKind::HStack => {
                children
                    .iter()
                    .filter(|c| self.has_figure(**c) || self.height(**c) > TALL)
                    .count()
                    >= 2
                    || children.iter().any(|c| self.divides(*c))
            }
            // 圖示、圓環、卡片各自一組；整片都是文字的（月曆）維持一組
            FlatNodeKind::Grid { .. } => children.iter().any(|c| {
                let kind = &self.nodes[*c].kind;
                is_container(kind) || is_figure(kind) || matches!(kind, FlatNodeKind::Button { .. })
            }),
            _ => false,
        }
    }

    fn open(&mut self, idx: usize) -> usize {
        self.out.ids.push(self.nodes[idx].id);
        self.out.ids.len() - 1
    }

    fn put(&mut self, idx: usize, block: usize) {
        let mut leaves = Vec::new();
        self.leaves(idx, &mut leaves);
        for leaf in leaves {
            if let Some(slot) = self.out.of.get_mut(leaf) {
                *slot = block;
            }
        }
    }

    fn assign(&mut self, idx: usize) {
        if !self.divides(idx) {
            let block = self.open(idx);
            self.put(idx, block);
            return;
        }
        let children = self.children[idx].clone();
        let list = self.is_list(idx);
        // 直欄裡沒有要拆的連續幾行是同一組；清單的每一列、橫列與網格的每一格各自一組
        let mut run: Option<usize> = None;
        for child in children {
            let kind = &self.nodes[child].kind;
            if matches!(kind, FlatNodeKind::Spacer) {
                continue;
            }
            if matches!(kind, FlatNodeKind::Divider { .. }) {
                let block = self.out.ids.len().checked_sub(1);
                let block = block.unwrap_or_else(|| self.open(child));
                self.put(child, block);
                run = None;
                continue;
            }
            let joins = matches!(self.nodes[idx].kind, FlatNodeKind::VStack)
                && !self.divides(child)
                && !(list && is_container(kind));
            if joins {
                let block = run.unwrap_or_else(|| self.open(child));
                self.put(child, block);
                run = Some(block);
            } else {
                self.assign(child);
                run = None;
            }
        }
    }
}

/// 兩個原語是否相連。
fn touches(a: &DrawPrimitive, b: &DrawPrimitive) -> bool {
    let gap = |a0: f32, a1: f32, b0: f32, b1: f32| (b0 - a1).max(a0 - b1);
    let x = gap(a.x, a.x + a.width, b.x, b.x + b.width);
    let y = gap(a.y, a.y + a.height, b.y, b.y + b.height);
    (y < -1.0 && x <= APART_X) || (x < -1.0 && y <= APART_Y)
}

/// 把每一組裡不相連的部分再拆開。
fn separate(found: &mut Blocks, primitives: &[DrawPrimitive], ids: &[u32]) {
    let mut out = Blocks {
        of: vec![usize::MAX; primitives.len()],
        ids: Vec::new(),
    };
    for first in 0..primitives.len() {
        if out.of[first] != usize::MAX {
            continue;
        }
        let block = out.ids.len();
        out.ids.push(ids.get(first).copied().unwrap_or(0));
        out.of[first] = block;
        let mut open = vec![first];
        while let Some(at) = open.pop() {
            for other in 0..primitives.len() {
                if out.of[other] == usize::MAX
                    && found.of[other] == found.of[first]
                    && touches(&primitives[at], &primitives[other])
                {
                    out.of[other] = block;
                    open.push(other);
                }
            }
        }
    }
    *found = out;
}

/// 把卡片內容分組；節點不成樹時整張卡片為一組。
pub(crate) fn group(nodes: &[FlatUiNode], primitives: &[DrawPrimitive]) -> Blocks {
    let order = leaf_node_order(nodes);
    let root = nodes.iter().position(|n| n.parent.is_none());
    let (Some(root), true) = (root, order.len() == primitives.len()) else {
        return Blocks {
            of: vec![0; primitives.len()],
            ids: vec![0],
        };
    };
    let index: std::collections::HashMap<u32, usize> =
        nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
    let mut tree = Tree {
        nodes,
        primitives,
        children: vec![Vec::new(); nodes.len()],
        leaf: vec![None; nodes.len()],
        out: Blocks {
            of: vec![0; primitives.len()],
            ids: Vec::new(),
        },
    };
    for (i, node) in nodes.iter().enumerate() {
        if let Some(parent) = node.parent.and_then(|p| index.get(&p)).filter(|p| **p != i) {
            tree.children[*parent].push(i);
        }
    }
    for (primitive, node) in order.iter().enumerate() {
        tree.leaf[*node] = Some(primitive);
    }
    tree.assign(root);
    let leaf_ids: Vec<u32> = order.iter().map(|node| nodes[*node].id).collect();
    let mut found = tree.out;
    separate(&mut found, primitives, &leaf_ids);
    if found.ids.is_empty() {
        found.ids.push(nodes[root].id);
    }
    found
}

/// 一組內容的外框：左、上、右、下。
fn bounds(part: &[DrawPrimitive]) -> Option<[f32; 4]> {
    part.iter()
        .map(|p| [p.x, p.y, p.x + p.width, p.y + p.height])
        .reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        })
}

/// 把重複的內容歸成一欄（由上到下）：左緣或右緣對齊、高度相近、上下相鄰。
///
/// `captions` 之後的是圓環下方的標籤，同一列的歸在一起。不屬於任何一欄的各自成一欄。
pub(crate) fn columns(parts: &[Vec<DrawPrimitive>], captions: usize) -> Vec<Vec<usize>> {
    let boxes: Vec<Option<[f32; 4]>> = parts.iter().map(|part| bounds(part)).collect();
    let near = |a: f32, b: f32| (a - b).abs() <= ALIGNED;
    let alike = |a: usize, b: usize| {
        let (Some(x), Some(y)) = (boxes[a], boxes[b]) else {
            return false;
        };
        if a >= captions || b >= captions {
            return a >= captions && b >= captions && near(x[1], y[1]);
        }
        let (h, k) = (x[3] - x[1], y[3] - y[1]);
        (near(x[0], y[0]) || near(x[2], y[2]))
            && h.max(k) <= h.min(k) * ALIKE
            && (x[3] <= y[1] + 1.0 || y[3] <= x[1] + 1.0)
            && (y[1] - x[3]).max(x[1] - y[3]) <= h.max(k) * NEXT
    };
    let mut order: Vec<usize> = (0..parts.len()).collect();
    let top = |at: &usize| boxes[*at].map_or(0.0, |b| b[1]);
    order.sort_by(|a, b| top(a).total_cmp(&top(b)));
    let mut out: Vec<Vec<usize>> = Vec::new();
    for at in order {
        match out
            .iter_mut()
            .find(|column| alike(column[column.len() - 1], at))
        {
            Some(column) => column.push(at),
            None => out.push(vec![at]),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{ApproxTextMeasurer, LayoutEngine};
    use deskkit_common::{SemanticColor, UiNode};

    fn text(content: &str) -> UiNode {
        UiNode::Text {
            content: content.into(),
            size: 13.0,
            weight: 400,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: false,
        }
    }

    fn column(children: Vec<UiNode>) -> UiNode {
        UiNode::VStack {
            gap: 2.0,
            padding: 0.0,
            children,
        }
    }

    fn row(children: Vec<UiNode>) -> UiNode {
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children,
        }
    }

    fn bar() -> UiNode {
        UiNode::ProgressBar {
            label: String::new(),
            ratio: 0.5,
            value_text: String::new(),
            color: SemanticColor::Accent,
        }
    }

    /// 依文字內容列出每一組。
    fn blocks(root: &UiNode, height: f32) -> Vec<Vec<String>> {
        let nodes = root.to_flat_nodes();
        let mut engine = LayoutEngine::default();
        let primitives = engine
            .compute_flat_uncached(&nodes, 336.0, height, &ApproxTextMeasurer)
            .expect("layout");
        let found = group(&nodes, &primitives);
        let mut out = vec![Vec::new(); found.ids.len()];
        for (p, block) in primitives.iter().zip(found.of) {
            if let crate::layout::PrimitiveKind::Text { content, .. } = &p.kind {
                out[block].push(content.clone());
            }
        }
        out
    }

    #[test]
    fn each_row_of_a_list_is_its_own_block() {
        let stock = |code: &str| {
            row(vec![
                column(vec![text(code), text("name")]),
                column(vec![text("price"), text("change")]),
            ])
        };
        let found = blocks(&column(vec![stock("A"), stock("B"), stock("C")]), 336.0);
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!(found[0], ["A", "name", "price", "change"]);
    }

    #[test]
    fn the_two_ends_of_a_row_are_separate_but_price_and_change_stay_together() {
        let stock = |code: &str| {
            column(vec![
                row(vec![text(code), UiNode::Spacer, text("price")]),
                row(vec![text("name"), UiNode::Spacer, text("change")]),
            ])
        };
        let found = blocks(
            &column(vec![
                stock("A"),
                UiNode::Spacer,
                stock("B"),
                UiNode::Spacer,
                stock("C"),
            ]),
            150.0,
        );
        // 左端的代號與名稱、右端的價格與漲跌，每一檔各兩組
        assert_eq!(found.len(), 6, "{found:?}");
        assert_eq!(found[2], ["B", "name"]);
        assert_eq!(found[3], ["price", "change"]);
    }

    #[test]
    fn repeated_rows_form_columns() {
        let part = |x: f32, y: f32, width: f32, height: f32| {
            vec![DrawPrimitive {
                x,
                y,
                width,
                height,
                kind: crate::layout::PrimitiveKind::Divider { vertical: false },
            }]
        };
        let found = columns(
            &[
                part(10.0, 10.0, 90.0, 120.0), // 主要的一檔
                part(180.0, 10.0, 40.0, 30.0), // 名稱
                part(270.0, 10.0, 50.0, 30.0), // 價格（靠右）
                part(180.0, 60.0, 60.0, 30.0),
                part(280.0, 60.0, 40.0, 30.0),
                part(30.0, 140.0, 20.0, 13.0), // 圓環標籤
                part(130.0, 140.0, 22.0, 13.0),
            ],
            5,
        );
        assert_eq!(found, [vec![0], vec![1, 3], vec![2, 4], vec![5, 6]]);
    }

    #[test]
    fn side_by_side_columns_with_figures_are_separate_blocks() {
        let quota = |name: &str| column(vec![row(vec![text(name), text("82%")]), bar()]);
        let found = blocks(
            &column(vec![
                row(vec![text("icon"), text("title"), UiNode::Spacer]),
                row(vec![quota("5h"), quota("week")]),
            ]),
            80.0,
        );
        assert_eq!(
            found,
            [
                vec!["icon", "title"],
                vec!["5h", "82%"],
                vec!["week", "82%"]
            ]
        );
    }

    #[test]
    fn a_plain_card_stays_one_block() {
        let found = blocks(
            &column(vec![text("city"), text("10:30"), text("date")]),
            80.0,
        );
        assert_eq!(found, [["city", "10:30", "date"]]);
    }
}
