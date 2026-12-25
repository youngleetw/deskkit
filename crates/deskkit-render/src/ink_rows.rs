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

/// 每個項目屬於哪一段（從 0 起連續編號）；`alone` 的項目（圖形、按鈕）自成一段。
pub(crate) fn merge(items: &[(Box4, bool)]) -> (Vec<usize>, usize) {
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
            for (other, (bounds, alone)) in items.iter().enumerate() {
                if of[other] == usize::MAX
                    && !alone
                    && level(&items[at].0, bounds)
                    && apart(&items[at].0, bounds) <= TOGETHER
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
        let walled = walls
            .iter()
            .any(|w| w[0] >= first[2] - 1.0 && w[2] <= next[0] + 1.0 && same_line(first, w));
        // 大標題旁邊的好幾行小字不算同一行
        !walled
            && tall <= low * 2.0
            && match self {
                Self::Row => same_line(a, b) && apart(a, b) <= WIDE_ROW,
                Self::Near => same_line(a, b) && apart(a, b) <= NEAR_ROW,
                Self::Line => level(a, b) && apart(a, b) <= NEAR_ROW,
            }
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
    let mut left = members.to_vec();
    let mut out = Vec::new();
    while let Some(first) = left.first().copied() {
        left.remove(0);
        let (mut group, mut next) = (vec![first], 0);
        while let Some(at) = group.get(next).copied() {
            next += 1;
            left.retain(|other| {
                let with = unit.holds(&bounds[at], &bounds[*other], walls);
                if with {
                    group.push(*other);
                }
                !with
            });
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

/// 同一行的牽制依距離減弱。
fn row_pull(gap: f32) -> f32 {
    let t = ((gap - TOGETHER) / (FAR - TOGETHER)).clamp(0.0, 1.0);
    ROW_PULL.0 + (ROW_PULL.1 - ROW_PULL.0) * t
}

/// 彼此牽制的兩段與程度；`walls` 為直的分隔線，兩邊不算同一行。
fn links(segments: &[Segment], walls: &[Box4]) -> Vec<(usize, usize, f32)> {
    let mut out = Vec::new();
    for (at, a) in segments.iter().enumerate() {
        let a = &a.bounds;
        // 右邊最近的一段，以及正下方最近的幾段
        let mut right: Option<(f32, usize)> = None;
        let mut below: Vec<(f32, usize)> = Vec::new();
        for (other, b) in segments.iter().enumerate() {
            let b = &b.bounds;
            if other == at {
                continue;
            }
            if same_line(a, b) {
                let after = b[0] > a[0] || (b[0] <= a[0] && a[0] <= b[0] && other > at);
                let gap = apart(a, b);
                let walled = walls
                    .iter()
                    .any(|w| w[0] >= a[2] - 1.0 && w[2] <= b[0] + 1.0 && same_line(a, w));
                if after && !walled && right.is_none_or(|(best, _)| gap < best) {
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
fn cut(costs: &[[f32; 2]], links: &[(usize, usize, f32)]) -> Vec<bool> {
    #[allow(clippy::cast_possible_truncation)]
    let units = |v: f32| (v.clamp(0.0, 100.0) * 1000.0).round() as i32;
    let (source, sink) = (costs.len(), costs.len() + 1);
    // 殘餘網路：邊成對存放，`at ^ 1` 是反向邊
    let mut edges: Vec<(usize, i32)> = Vec::new();
    let mut from: Vec<Vec<usize>> = vec![Vec::new(); costs.len() + 2];
    let mut add = |a: usize, b: usize, there: i32, back: i32| {
        from[a].push(edges.len());
        edges.push((b, there));
        from[b].push(edges.len());
        edges.push((a, back));
    };
    for (at, [light, dark]) in costs.iter().enumerate() {
        // 留在來源這一邊的選深墨字：切斷通往匯點的邊付深色的代價
        add(source, at, units(*light), 0);
        add(at, sink, units(*dark), 0);
    }
    for (a, b, pull) in links {
        add(*a, *b, units(*pull), units(*pull));
    }
    loop {
        let mut via: Vec<Option<usize>> = vec![None; from.len()];
        let mut reached = vec![false; from.len()];
        reached[source] = true;
        let mut queue = std::collections::VecDeque::from([source]);
        while let Some(at) = queue.pop_front() {
            for edge in &from[at] {
                let (to, left) = edges[*edge];
                if left > 0 && !reached[to] {
                    reached[to] = true;
                    via[to] = Some(*edge);
                    queue.push_back(to);
                }
            }
        }
        if !reached[sink] {
            return reached[..costs.len()].to_vec();
        }
        let mut path = Vec::new();
        let mut at = sink;
        while let Some(edge) = via[at] {
            path.push(edge);
            at = edges[edge ^ 1].0;
        }
        let flow = path.iter().map(|edge| edges[*edge].1).min().unwrap_or(0);
        if flow <= 0 {
            return reached[..costs.len()].to_vec();
        }
        for edge in path {
            edges[edge].1 -= flow;
            edges[edge ^ 1].1 += flow;
        }
    }
}

/// 每一段屬於哪一片：同色而且彼此牽制的連在一起（同一片的字一樣濃）。
pub(crate) fn patches(segments: &[Segment], walls: &[Box4], inks: &[bool]) -> Vec<usize> {
    let mut of: Vec<usize> = (0..segments.len()).collect();
    let pulled = links(segments, walls);
    let mut changed = true;
    while changed {
        changed = false;
        for (a, b, _) in &pulled {
            if inks[*a] == inks[*b] && of[*a] != of[*b] {
                let least = of[*a].min(of[*b]);
                of[*a] = least;
                of[*b] = least;
                changed = true;
            }
        }
    }
    of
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
