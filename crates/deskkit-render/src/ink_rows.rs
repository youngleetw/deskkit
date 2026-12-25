//! 透明卡片上哪些內容共用同一種字色：先把同一行相鄰的內容併成一段，再替每一段選亮字或深字。
//!
//! 每一段各自看後方的桌布；同一行的幾段、上下相鄰的兩段彼此牽制，差別不大時選一樣的，
//! 真的看不清楚才各選各的。只看排版結果，不認識任何小工具。

#![forbid(unsafe_code)]

/// 左、上、右、下（DIP）。
pub(crate) type Box4 = [f32; 4];

/// 同一行裡左右相隔不超過這個距離（DIP）的是同一段（名稱與圖示、一到日七個字）。
const TOGETHER: f32 = 16.0;
/// 左右最多隔這麼遠（DIP）仍讀成同一行；很難讀時改用較近的距離。
const WIDE_ROW: f32 = 140.0;
const NEAR_ROW: f32 = 40.0;
/// 同一行再遠的兩段：到這個距離（DIP）為止，牽制逐漸減弱。
const FAR: f32 = 140.0;
/// 同一行兩段的牽制：緊鄰、很遠。
const ROW_PULL: (f32, f32) = (1.6, 1.2);
/// 上下兩行的牽制：同一項的兩行、清單的相鄰兩列、隔開的兩塊。
const LINE_PULL: [(f32, f32); 3] = [(4.0, 0.7), (16.0, 0.4), (40.0, 0.13)];
/// 上一次的選擇有這麼多優勢：拖移與換桌布時不會來回換。
const HOLD: f32 = 0.16;
/// 差不多時跟著整張卡片：中等亮度的桌布上，一張卡片裡不會深淺交雜。
const CARD: f32 = 0.35;

/// 上下兩行最多隔開較矮一行的這個比例，仍讀成同一塊（歌名與歌手、一首歌的幾行歌詞）。
const STACKED: f32 = 0.45;
/// 同一塊的左緣最多相差多少（DIP）；中心相差的上限是它的兩倍。
const EDGE: f32 = 2.0;
/// 圓環與正下方第一行說明最多隔多遠（DIP）。
const UNDER_RING: f32 = 10.0;

/// 一段內容。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Segment {
    pub bounds: Box4,
    /// 用白字、深墨字各有多難讀（`0.0` 為清楚）
    pub cost: [f32; 2],
}

fn overlap(a0: f32, a1: f32, b0: f32, b1: f32) -> f32 {
    a1.min(b1) - a0.max(b0)
}

/// 上下重疊超過較矮一方的一半：同一行。
fn same_line(a: &Box4, b: &Box4) -> bool {
    let shorter = (a[3] - a[1]).min(b[3] - b[1]);
    overlap(a[1], a[3], b[1], b[3]) >= shorter * 0.5
}

/// 同一行，而且上下的中心相近：旁邊疊著兩行小字的大字不把那兩行連成一段。
fn level(a: &Box4, b: &Box4) -> bool {
    let taller = (a[3] - a[1]).max(b[3] - b[1]);
    same_line(a, b) && ((a[1] + a[3] - b[1] - b[3]) * 0.5).abs() <= taller * 0.28
}

/// 左右相隔多遠；重疊時為負。
fn apart(a: &Box4, b: &Box4) -> f32 {
    -overlap(a[0], a[2], b[0], b[2])
}

/// 依上緣排好的範圍：找上下相近的項目時不必看整張卡片。
struct ByTop<'a> {
    bounds: &'a [Box4],
    order: Vec<usize>,
    tallest: f32,
}

impl<'a> ByTop<'a> {
    fn new(bounds: &'a [Box4], members: impl Iterator<Item = usize>) -> Self {
        let mut order: Vec<usize> = members.collect();
        order.sort_by(|a, b| bounds[*a][1].total_cmp(&bounds[*b][1]));
        let tallest = order
            .iter()
            .map(|at| bounds[*at][3] - bounds[*at][1])
            .fold(0.0, f32::max);
        Self {
            bounds,
            order,
            tallest,
        }
    }

    /// 可能與 `b` 上下重疊，或上緣在它下方 `more` 以內的項目（包含它自己）。
    fn near(&self, b: &Box4, more: f32) -> &[usize] {
        let first = self
            .order
            .partition_point(|at| self.bounds[*at][1] < b[1] - self.tallest);
        let end = self
            .order
            .partition_point(|at| self.bounds[*at][1] <= b[3] + more);
        &self.order[first..end.max(first)]
    }
}

/// 每個項目屬於哪一段（從 0 起連續編號）；`alone` 的項目（圖形、按鈕）自成一段。
pub(crate) fn merge(items: &[(Box4, bool)]) -> (Vec<usize>, usize) {
    let bounds: Vec<Box4> = items.iter().map(|(bounds, _)| *bounds).collect();
    let lines = ByTop::new(&bounds, (0..items.len()).filter(|at| !items[*at].1));
    let mut of = vec![usize::MAX; items.len()];
    let mut count = 0;
    for first in 0..items.len() {
        if of[first] != usize::MAX {
            continue;
        }
        of[first] = count;
        let mut open = vec![first];
        while let Some(at) = open.pop() {
            if items[at].1 {
                continue;
            }
            for &other in lines.near(&bounds[at], 0.0) {
                if of[other] == usize::MAX
                    && apart(&bounds[at], &bounds[other]) <= TOGETHER
                    && level(&bounds[at], &bounds[other])
                {
                    of[other] = count;
                    open.push(other);
                }
            }
        }
        count += 1;
    }
    (of, count)
}

/// 讀起來一體的一行（一個鬧鐘的時間、名稱與星期；表格的一列）：整行用同一種字色。
///
/// 由寬到窄三種分法，[`rows`] 依序試：整行、左右相近的、同一條基線上相近的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unit {
    Row,
    Near,
    Line,
}

impl Unit {
    fn holds(self, a: &Box4, b: &Box4, walls: &[Box4]) -> bool {
        let (first, next) = if a[0] <= b[0] { (a, b) } else { (b, a) };
        let (tall, low) = (
            (a[3] - a[1]).max(b[3] - b[1]),
            (a[3] - a[1]).min(b[3] - b[1]),
        );
        let walled = || {
            walls
                .iter()
                .any(|w| w[0] >= first[2] - 1.0 && w[2] <= next[0] + 1.0 && same_line(first, w))
        };
        // 大標題旁邊的好幾行小字不算同一行
        tall <= low * 2.0
            && match self {
                Self::Row => same_line(a, b) && apart(a, b) <= WIDE_ROW,
                Self::Near => same_line(a, b) && apart(a, b) <= NEAR_ROW,
                Self::Line => level(a, b) && apart(a, b) <= NEAR_ROW,
            }
            && !walled()
    }

    const fn narrower(self) -> Option<Self> {
        match self {
            Self::Row => Some(Self::Near),
            Self::Near => Some(Self::Line),
            Self::Line => None,
        }
    }
}

/// 把 `members` 分成幾群：群裡的每一段都經由相鄰的段落連在一起。
fn groups(members: &[usize], bounds: &[Box4], walls: &[Box4], unit: Unit) -> Vec<Vec<usize>> {
    let lines = ByTop::new(bounds, members.iter().copied());
    let mut taken = vec![false; bounds.len()];
    let mut out = Vec::new();
    for first in members {
        if std::mem::replace(&mut taken[*first], true) {
            continue;
        }
        let (mut group, mut next) = (vec![*first], 0);
        while let Some(at) = group.get(next).copied() {
            next += 1;
            for &other in lines.near(&bounds[at], 0.0) {
                if !taken[other] && unit.holds(&bounds[at], &bounds[other], walls) {
                    taken[other] = true;
                    group.push(other);
                }
            }
        }
        out.push(group);
    }
    out
}

/// 每一行包含哪些段落。`joins` 為 `false` 的（圓環、走勢圖、開關）各自一群。
///
/// `only` 為幾段內容是不是只能用某一種字色。一行裡有的只能用白字、有的只能用深墨字，才把它拆開；
/// 否則整行用哪一種字色都有一段會消失。
pub(crate) fn rows(
    bounds: &[Box4],
    walls: &[Box4],
    joins: &[bool],
    only: &dyn Fn(&[usize]) -> Option<bool>,
) -> Vec<Vec<usize>> {
    let (text, alone): (Vec<usize>, Vec<usize>) = (0..bounds.len()).partition(|at| joins[*at]);
    let mut out: Vec<Vec<usize>> = alone.into_iter().map(|at| vec![at]).collect();
    let mut open: Vec<(Vec<usize>, Unit)> = groups(&text, bounds, walls, Unit::Row)
        .into_iter()
        .map(|group| (group, Unit::Row))
        .collect();
    while let Some((group, unit)) = open.pop() {
        let Some(unit) = unit.narrower().filter(|_| group.len() > 1) else {
            out.push(group);
            continue;
        };
        let parts = groups(&group, bounds, walls, unit);
        let needs = |dark: bool| parts.iter().any(|part| only(part) == Some(dark));
        if needs(false) && needs(true) {
            open.extend(parts.into_iter().map(|part| (part, unit)));
        } else if unit == Unit::Near {
            // 左右不衝突：再看上下兩行
            open.push((group, unit));
        } else {
            out.push(group);
        }
    }
    out
}

/// 圓環（或弧形）與它自己的說明：疊在裡面的字，以及正下方置中、不比圓環寬的幾行，由上往下。
pub(crate) fn captions_of(ring: &Box4, texts: &[(usize, Box4)]) -> Vec<usize> {
    let centered = |b: &Box4| (b[0] + b[2] - ring[0] - ring[2]).abs() <= EDGE * 2.0;
    let mut lines: Vec<&(usize, Box4)> = texts
        .iter()
        .filter(|(_, b)| centered(b) && b[0] >= ring[0] - EDGE && b[2] <= ring[2] + EDGE)
        .collect();
    lines.sort_by(|(i, a), (k, b)| a[1].total_cmp(&b[1]).then(i.cmp(k)));
    let mut out = Vec::new();
    let mut bottom = ring[3] + UNDER_RING;
    for (at, b) in lines {
        if b[3] > ring[1] && b[1] <= bottom {
            out.push(*at);
            bottom = bottom.max(b[3] + (b[3] - b[1]) * STACKED);
        }
    }
    out
}

/// 上下疊在一起、左緣或中心對齊的兩行：同一塊文字。近的排前面。
pub(crate) fn stacked(lines: &[(usize, Box4)]) -> Vec<(usize, usize)> {
    let mut out: Vec<(f32, usize, usize)> = Vec::new();
    for (at, a) in lines {
        for (other, b) in lines {
            let gap = b[1] - a[3];
            let shorter = (a[3] - a[1]).min(b[3] - b[1]);
            let aligned =
                (a[0] - b[0]).abs() <= EDGE || (a[0] + a[2] - b[0] - b[2]).abs() <= EDGE * 2.0;
            if b[1] > a[1] && !same_line(a, b) && gap <= shorter * STACKED && aligned {
                out.push((gap, *at, *other));
            }
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    out.into_iter().map(|(_, a, b)| (a, b)).collect()
}

/// 把 `pairs` 連在一起的列（共 `count` 列）歸成一塊；傳回兩列以上的塊。
pub(crate) fn unite(count: usize, pairs: &[(usize, usize)]) -> Vec<Vec<usize>> {
    let mut of: Vec<usize> = (0..count).collect();
    for &(a, b) in pairs {
        let (to, from) = (of[a].min(of[b]), of[a].max(of[b]));
        for slot in &mut of {
            if *slot == from {
                *slot = to;
            }
        }
    }
    let mut out = vec![Vec::new(); count];
    for (row, to) in of.into_iter().enumerate() {
        out[to].push(row);
    }
    out.retain(|block: &Vec<usize>| block.len() > 1);
    out
}

/// 同一塊裡字色不同時改成一致：要換色的每一列換過去都不能比原本難讀（`no_worse(列, 深墨字)`），
/// 做不到就維持分開。兩種都可以時用卡片的字色。
pub(crate) fn agree(
    inks: &mut [bool],
    block: &[usize],
    card: bool,
    no_worse: &dyn Fn(usize, bool) -> bool,
) {
    if block.windows(2).all(|two| inks[two[0]] == inks[two[1]]) {
        return;
    }
    let fits = |ink: &bool| {
        block
            .iter()
            .all(|row| inks[*row] == *ink || no_worse(*row, *ink))
    };
    if let Some(ink) = [card, !card].into_iter().find(fits) {
        for row in block {
            inks[*row] = ink;
        }
    }
}

/// 同一行的牽制依距離減弱。
fn row_pull(gap: f32) -> f32 {
    let t = ((gap - TOGETHER) / (FAR - TOGETHER)).clamp(0.0, 1.0);
    ROW_PULL.0 + (ROW_PULL.1 - ROW_PULL.0) * t
}

/// 彼此牽制的兩段與程度；`walls` 為直的分隔線，兩邊不算同一行。
fn links(segments: &[Segment], walls: &[Box4]) -> Vec<(usize, usize, f32)> {
    let bounds: Vec<Box4> = segments.iter().map(|s| s.bounds).collect();
    let lines = ByTop::new(&bounds, 0..bounds.len());
    // 再往下的一定太遠，不牽制
    let reach = LINE_PULL.iter().map(|(most, _)| *most).fold(0.0, f32::max);
    let mut out = Vec::new();
    for (at, a) in bounds.iter().enumerate() {
        // 右邊最近的一段，以及正下方最近的幾段
        let mut right: Option<(f32, usize)> = None;
        let mut below: Vec<(f32, usize)> = Vec::new();
        for &other in lines.near(a, reach) {
            let b = &bounds[other];
            if other == at {
                continue;
            }
            if same_line(a, b) {
                let after = b[0] > a[0] || (b[0] <= a[0] && a[0] <= b[0] && other > at);
                let gap = apart(a, b);
                let closer = right.is_none_or(|(best, before)| {
                    gap < best || (gap <= best && best <= gap && other < before)
                });
                let walled = || {
                    walls
                        .iter()
                        .any(|w| w[0] >= a[2] - 1.0 && w[2] <= b[0] + 1.0 && same_line(a, w))
                };
                if after && closer && !walled() {
                    right = Some((gap, other));
                }
            } else if b[1] > a[1] && overlap(a[0], a[2], b[0], b[2]) > 0.0 {
                below.push(((b[1] - a[3]).max(0.0), other));
            }
        }
        if let Some((gap, other)) = right {
            out.push((at, other, row_pull(gap)));
        }
        let nearest = below.iter().map(|(gap, _)| *gap).fold(f32::MAX, f32::min);
        for (gap, other) in below {
            if gap <= nearest + 4.0 {
                if let Some((_, pull)) = LINE_PULL.iter().find(|(most, _)| gap <= *most) {
                    out.push((at, other, *pull));
                }
            }
        }
    }
    out
}

/// 每一段的字色（`true` 為深墨字）：難讀程度與牽制的總和最小，結果唯一而且不受順序影響。
///
/// `settle` 是跟著整張卡片的額外理由（卡片底色越濃越不需要換）；`held` 為上一次的結果。
pub(crate) fn choose(
    segments: &[Segment],
    walls: &[Box4],
    card: bool,
    settle: f32,
    held: Option<&[bool]>,
) -> Vec<bool> {
    let costs: Vec<[f32; 2]> = segments
        .iter()
        .enumerate()
        .map(|(at, s)| {
            let mut cost = s.cost;
            cost[usize::from(!card)] += CARD + settle;
            if let Some(before) = held.and_then(|h| h.get(at)) {
                cost[usize::from(!*before)] += HOLD;
            }
            cost
        })
        .collect();
    cut(&costs, &links(segments, walls))
}

/// 兩種顏色的最小切割：`costs` 為選白、選深的代價，`links` 兩端不同色時各加上牽制。
///
/// 選深墨字的是來源仍到得了的那一邊，與找到最大流量的順序無關，結果唯一。
fn cut(costs: &[[f32; 2]], links: &[(usize, usize, f32)]) -> Vec<bool> {
    #[allow(clippy::cast_possible_truncation)]
    let units = |v: f32| (v.clamp(0.0, 100.0) * 1000.0).round() as i32;
    let mut net = Net::new(costs.len() + 2);
    let (source, sink) = (costs.len(), costs.len() + 1);
    for (at, [light, dark]) in costs.iter().enumerate() {
        // 留在來源這一邊的選深墨字：切斷通往匯點的邊付深色的代價。直接流過去的部分先扣掉
        let (light, dark) = (units(*light), units(*dark));
        let through = light.min(dark);
        net.add(source, at, light - through, 0);
        net.add(at, sink, dark - through, 0);
    }
    for (a, b, pull) in links {
        net.add(*a, *b, units(*pull), units(*pull));
    }
    loop {
        let far = net.levels(source);
        if far[sink] == u32::MAX {
            return far[..costs.len()].iter().map(|d| *d != u32::MAX).collect();
        }
        net.fill(source, sink, &far);
    }
}

/// 殘餘網路：邊成對存放，`at ^ 1` 是反向邊。
struct Net {
    edges: Vec<(usize, i32)>,
    from: Vec<Vec<usize>>,
}

impl Net {
    fn new(nodes: usize) -> Self {
        Self {
            edges: Vec::new(),
            from: vec![Vec::new(); nodes],
        }
    }

    fn add(&mut self, a: usize, b: usize, there: i32, back: i32) {
        self.from[a].push(self.edges.len());
        self.edges.push((b, there));
        self.from[b].push(self.edges.len());
        self.edges.push((a, back));
    }

    /// 每個節點離 `source` 幾條還有餘量的邊；到不了的為 `u32::MAX`。
    fn levels(&self, source: usize) -> Vec<u32> {
        let mut far = vec![u32::MAX; self.from.len()];
        far[source] = 0;
        let mut queue = std::collections::VecDeque::from([source]);
        while let Some(at) = queue.pop_front() {
            for edge in &self.from[at] {
                let (to, left) = self.edges[*edge];
                if left > 0 && far[to] == u32::MAX {
                    far[to] = far[at] + 1;
                    queue.push_back(to);
                }
            }
        }
        far
    }

    /// 把同樣長度的最短路徑一次全部用滿；走不通的邊不再試。
    fn fill(&mut self, source: usize, sink: usize, far: &[u32]) {
        let mut tried = vec![0_usize; self.from.len()];
        let mut path: Vec<usize> = Vec::new();
        let mut at = source;
        loop {
            if at == sink {
                let flow = path.iter().map(|e| self.edges[*e].1).min().unwrap_or(0);
                for edge in &path {
                    self.edges[*edge].1 -= flow;
                    self.edges[*edge ^ 1].1 += flow;
                }
                // 從第一條用完的邊接著找
                let full = path.iter().position(|e| self.edges[*e].1 <= 0).unwrap_or(0);
                at = path.get(full).map_or(source, |e| self.edges[*e ^ 1].0);
                path.truncate(full);
            } else if let Some(edge) = self.from[at].get(tried[at]).copied() {
                let (to, left) = self.edges[edge];
                if left > 0 && far[to] == far[at].saturating_add(1) {
                    path.push(edge);
                    at = to;
                } else {
                    tried[at] += 1;
                }
            } else if let Some(edge) = path.pop() {
                at = self.edges[edge ^ 1].0;
                tried[at] += 1;
            } else {
                return;
            }
        }
    }
}

/// 把 `pairs` 連在一起的項目併成一群，傳回每一項所屬那一群裡編號最小的一項。
pub(crate) fn joined(count: usize, pairs: impl Iterator<Item = (usize, usize)>) -> Vec<usize> {
    fn root(of: &mut [usize], mut at: usize) -> usize {
        while of[at] != at {
            of[at] = of[of[at]];
            at = of[at];
        }
        at
    }
    let mut of: Vec<usize> = (0..count).collect();
    for (a, b) in pairs {
        let (a, b) = (root(&mut of, a), root(&mut of, b));
        of[a.max(b)] = a.min(b);
    }
    (0..count).map(|at| root(&mut of, at)).collect()
}

/// 每一段屬於哪一片：同色而且彼此牽制的連在一起（同一片的字一樣濃）。
pub(crate) fn patches(segments: &[Segment], walls: &[Box4], inks: &[bool]) -> Vec<usize> {
    let same = links(segments, walls).into_iter();
    let same = same.filter(|(a, b, _)| inks[*a] == inks[*b]);
    joined(segments.len(), same.map(|(a, b, _)| (a, b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, y: f32, width: f32, height: f32) -> Box4 {
        [x, y, x + width, y + height]
    }

    fn seg(bounds: Box4, light: f32, dark: f32) -> Segment {
        Segment {
            bounds,
            cost: [light, dark],
        }
    }

    #[test]
    fn neighbours_on_a_line_are_one_segment_and_figures_stand_alone() {
        let mut items: Vec<(Box4, bool)> = (0..7_u8)
            .map(|i| (at(f32::from(i) * 15.0, 20.0, 12.0, 14.0), false))
            .collect();
        items.push((at(0.0, 2.0, 40.0, 16.0), false)); // 上一行
        items.push((at(150.0, 18.0, 34.0, 20.0), true)); // 開關
        items.push((at(190.0, 20.0, 20.0, 14.0), false)); // 緊鄰開關，但開關自成一段
        let (of, count) = merge(&items);
        assert_eq!(&of[..7], &[0; 7]);
        assert_eq!(&of[7..], &[1, 2, 3]);
        assert_eq!(count, 4);
        // 大字右邊疊著名稱與星期兩行：三段各看各的；數值與較小的單位仍是一段
        let stacked = [
            (at(0.0, 0.0, 66.0, 25.0), false),
            (at(70.0, -6.0, 40.0, 16.0), false),
            (at(70.0, 14.0, 130.0, 16.0), false),
        ];
        assert_eq!(merge(&stacked).1, 3);
        let unit = [
            (at(0.0, 0.0, 60.0, 34.0), false),
            (at(64.0, 14.0, 30.0, 17.0), false),
        ];
        assert_eq!(merge(&unit).1, 1);
    }

    /// 一個鬧鐘：左邊時間、右邊疊著名稱與星期，再過去一個選單。
    #[test]
    fn a_row_is_one_unit_unless_its_parts_need_opposite_inks() {
        let alarm = [
            at(0.0, 4.0, 50.0, 25.0),
            at(76.0, 0.0, 30.0, 16.0),
            at(76.0, 18.0, 120.0, 16.0),
            at(300.0, 8.0, 16.0, 16.0),
            // 下一列
            at(0.0, 45.0, 50.0, 25.0),
        ];
        let joins = [true; 5];
        let any = |_: &[usize]| None;
        assert_eq!(rows(&alarm, &[], &joins, &any).len(), 2 + 1);
        // 名稱只能用白字、星期只能用深墨字：拆成三行，左右仍不拆
        let needs = |group: &[usize]| match group {
            [1] => Some(false),
            [2] => Some(true),
            _ => None,
        };
        let mut split = rows(&alarm, &[], &joins, &needs);
        split.sort();
        assert_eq!(split, [vec![0], vec![1], vec![2], vec![3], vec![4]]);
        // 圓環、開關與分隔線另一邊的不併入；大標題旁邊的小字也不併入
        let wall = at(60.0, -5.0, 1.0, 90.0);
        assert_eq!(rows(&alarm[..3], &[wall], &joins, &any).len(), 3);
        assert_eq!(rows(&alarm[..3], &[], &[true, false, true], &any).len(), 2);
        let hero = [at(0.0, 0.0, 80.0, 50.0), at(90.0, 2.0, 40.0, 16.0)];
        assert_eq!(rows(&hero, &[], &joins, &any).len(), 2);
    }

    /// 圓環、環下的名稱與數字是同一塊；旁邊另一個圓環的說明、隔得遠的字不算。
    #[test]
    fn a_ring_keeps_its_own_captions() {
        let ring = at(10.0, 10.0, 70.0, 70.0);
        let texts = [
            (3, at(20.0, 102.0, 50.0, 15.0)),
            (1, at(30.0, 84.0, 30.0, 17.0)),
            (0, at(35.0, 38.0, 20.0, 14.0)),
            (5, at(110.0, 84.0, 30.0, 17.0)),
            (6, at(30.0, 150.0, 30.0, 15.0)),
        ];
        assert_eq!(captions_of(&ring, &texts), [0, 1, 3]);
    }

    #[test]
    fn stacked_lines_are_one_block() {
        let lines = [
            (0, at(10.0, 10.0, 90.0, 24.0)),
            (1, at(10.0, 36.0, 60.0, 17.0)),
            // 隔開的下一塊；縮排的另一行
            (2, at(10.0, 80.0, 60.0, 17.0)),
            (3, at(40.0, 99.0, 90.0, 17.0)),
        ];
        let pairs = stacked(&lines);
        assert_eq!(pairs, [(0, 1)]);
        assert_eq!(unite(4, &pairs), [vec![0, 1]]);
        assert_eq!(unite(4, &[(2, 3), (1, 2)]), [vec![1, 2, 3]]);
    }

    #[test]
    fn a_block_shares_one_ink_only_when_nothing_gets_harder_to_read() {
        let mut inks = [false, true, true];
        // 第一列換成深墨字會變差、第二列換成白字也會變差：維持分開
        agree(&mut inks, &[0, 1], false, &|_, _| false);
        assert_eq!(inks, [false, true, true]);
        // 只有換成深墨字不會變差
        agree(&mut inks, &[0, 1], false, &|_, dark| dark);
        assert_eq!(inks, [true, true, true]);
        inks[0] = false;
        agree(&mut inks, &[0, 1, 2], false, &|_, _| true);
        assert_eq!(inks, [false; 3]);
    }

    /// 清單由亮處往下進入暗處：上半深字、下半白字，中間只換一次。
    #[test]
    fn rows_follow_the_wallpaper_from_top_to_bottom() {
        let rows: Vec<Segment> = (0..7_u8)
            .flat_map(|i| {
                let y = f32::from(i) * 35.0;
                let (light, dark) = if i < 3 { (1.2, 0.0) } else { (0.0, 1.2) };
                [
                    seg(at(0.0, y, 40.0, 20.0), light, dark),
                    seg(at(74.0, y, 90.0, 14.0), light, dark),
                    // 右端的開關在交界上，兩種差不多：跟著同一行
                    seg(at(220.0, y, 30.0, 18.0), 0.2, 0.2),
                ]
            })
            .collect();
        for card in [false, true] {
            let inks = choose(&rows, &[], card, 0.0, None);
            for (i, row) in inks.chunks(3).enumerate() {
                assert_eq!(row, [i < 3; 3], "{card} {i}");
            }
        }
    }

    #[test]
    fn a_small_difference_never_splits_neighbours_but_an_unreadable_end_does() {
        let row = |light: f32, dark: f32| {
            [
                seg(at(0.0, 0.0, 60.0, 14.0), 0.0, 1.6),
                seg(at(90.0, 0.0, 60.0, 14.0), light, dark),
            ]
        };
        assert_eq!(
            choose(&row(0.5, 0.1), &[], false, 0.0, None),
            [false, false]
        );
        assert_eq!(choose(&row(3.0, 0.0), &[], false, 0.0, None), [false, true]);
        // 直的分隔線兩邊各看各的
        let wall = at(75.0, -10.0, 1.0, 60.0);
        assert_eq!(
            choose(&row(0.5, 0.1), &[wall], false, 0.0, None),
            [false, true]
        );
    }

    #[test]
    fn the_choice_stays_when_the_difference_is_tiny() {
        let one = |light: f32, dark: f32| [seg(at(0.0, 0.0, 60.0, 14.0), light, dark)];
        assert_eq!(choose(&one(0.60, 0.20), &[], false, 0.0, None), [true]);
        assert_eq!(
            choose(&one(0.60, 0.20), &[], false, 0.0, Some(&[false])),
            [false]
        );
        assert_eq!(
            choose(&one(0.80, 0.20), &[], false, 0.0, Some(&[false])),
            [true]
        );
        // 卡片已經有底色：不換
        assert_eq!(choose(&one(0.80, 0.20), &[], false, 1.5, None), [false]);
        assert_eq!(choose(&[], &[], true, 0.0, None), [] as [bool; 0]);
    }

    /// 依上緣縮小範圍後，與逐對比較全部項目的結果相同。
    #[test]
    fn looking_only_nearby_finds_the_same_links() {
        let mut seed = 11_u32;
        let mut next = |most: u16| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            f32::from(u16::try_from(seed >> 16 & 0x7fff).unwrap_or(0) % most)
        };
        for round in 0..40 {
            let all: Vec<Segment> = (0..60)
                .map(|_| {
                    let tall = if next(9) < 1.0 { 90.0 } else { 6.0 + next(20) };
                    seg(at(next(400), next(300), 8.0 + next(90), tall), 0.0, 0.0)
                })
                .collect();
            let walls: Vec<Box4> = (0..round % 4)
                .map(|_| at(next(400), next(200), 1.0, 40.0 + next(80)))
                .collect();
            let mut found = links(&all, &walls);
            let mut expected = Vec::new();
            for (i, a) in all.iter().enumerate() {
                let a = &a.bounds;
                let mut right: Option<(f32, usize)> = None;
                let mut below = Vec::new();
                for (k, b) in all.iter().enumerate().filter(|(k, _)| *k != i) {
                    let b = &b.bounds;
                    if same_line(a, b) {
                        let after = b[0] > a[0] || (b[0] >= a[0] && k > i);
                        let walled = walls
                            .iter()
                            .any(|w| w[0] >= a[2] - 1.0 && w[2] <= b[0] + 1.0 && same_line(a, w));
                        let gap = apart(a, b);
                        if after && !walled && right.is_none_or(|(best, _)| gap < best) {
                            right = Some((gap, k));
                        }
                    } else if b[1] > a[1] && overlap(a[0], a[2], b[0], b[2]) > 0.0 {
                        below.push(((b[1] - a[3]).max(0.0), k));
                    }
                }
                expected.extend(right.map(|(gap, k)| (i, k, row_pull(gap))));
                let nearest = below.iter().map(|(gap, _)| *gap).fold(f32::MAX, f32::min);
                for (gap, k) in below.into_iter().filter(|(gap, _)| *gap <= nearest + 4.0) {
                    let pull = LINE_PULL.iter().find(|(most, _)| gap <= *most);
                    expected.extend(pull.map(|(_, pull)| (i, k, *pull)));
                }
            }
            let order = |a: &(usize, usize, f32), b: &(usize, usize, f32)| {
                (a.0, a.1).cmp(&(b.0, b.1)).then(a.2.total_cmp(&b.2))
            };
            found.sort_by(order);
            expected.sort_by(order);
            assert_eq!(found, expected);
        }
    }

    /// 與逐一列舉的最佳結果相同。
    #[test]
    fn the_cut_finds_the_cheapest_assignment() {
        let mut seed = 7_u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            f32::from(u16::try_from(seed >> 16 & 0x7f).unwrap_or(0)) / 64.0
        };
        for _ in 0..60 {
            let costs: Vec<[f32; 2]> = (0..7).map(|_| [next(), next()]).collect();
            let mut links: Vec<(usize, usize, f32)> = (0..6).map(|i| (i, i + 1, next())).collect();
            links.extend([(0, 3, next()), (2, 6, next())]);
            let total = |dark: &dyn Fn(usize) -> bool| {
                let own: f32 = costs
                    .iter()
                    .enumerate()
                    .map(|(i, c)| c[usize::from(dark(i))])
                    .sum();
                let pull = links.iter().filter(|(a, b, _)| dark(*a) != dark(*b));
                own + pull.map(|(.., pull)| pull).sum::<f32>()
            };
            let best = (0..128_u32)
                .map(|bits| total(&|i| bits >> i & 1 == 1))
                .fold(f32::MAX, f32::min);
            let found = cut(&costs, &links);
            assert!((total(&|i| found[i]) - best).abs() < 0.02);
        }
    }

    #[test]
    fn one_patch_per_connected_colour() {
        let rows: Vec<Segment> = (0..4_u8)
            .map(|i| seg(at(0.0, f32::from(i) * 20.0, 60.0, 14.0), 0.0, 0.0))
            .collect();
        let found = patches(&rows, &[], &[true, true, false, false]);
        assert_eq!(found[0], found[1]);
        assert_eq!(found[2], found[3]);
        assert_ne!(found[0], found[2]);
    }
}
