//! 同心圓風格的全部裝置：一台一圈，圈與清單以顏色對照。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_GAP_TIGHT_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode,
    WidgetSize,
};

use super::graphs::{
    MAX_RINGS, Ringed, legend_chip, legend_entry, legend_rows, nested, ringed, tinted_icon,
};
use super::large::{
    BODY_DIP, HEADING_DIP, LINE_DIP, RULE_DIP, cells, counts, grid_rows, lines, overview_facts,
    row_count, rows_in, rule, section, split, trend_hint, trend_line, used_text,
};
use super::multi_device::{name_entry, name_size, title};
use super::single_device::fit_size;
use crate::shared::{
    Card, Device, MEDIUM_INFO_DIP, PowerData, SLIM_RING_DIP, beside_graph, beside_ring, center,
    column, label, row,
};

/// 一台兩行的對照清單，一列的高度 (DIP)。
const ENTRY_DIP: f32 = 35.0;

/// 至少兩台的卡面；`devices` 電量低者在前。
pub fn card(data: &PowerData, devices: &[Device], size: WidgetSize) -> Card {
    // 2×1 旁邊只有三行高
    let limit = if size == WidgetSize::Short2x1 {
        3
    } else {
        MAX_RINGS
    };
    let rings = ringed(data, &devices[..devices.len().min(limit)]);
    let heading = title(data, devices, rings.len());
    match size {
        WidgetSize::Narrow1x2 => narrow(data, &rings),
        WidgetSize::Short2x1 => short(data, &rings),
        WidgetSize::Small2x2 => small(data, &rings, heading),
        WidgetSize::Medium4x2 => medium(data, &rings, heading),
        WidgetSize::Tall2x4 => tall(data, devices, &rings, heading),
        WidgetSize::Large4x4 => large(data, devices, &rings, heading),
        WidgetSize::XLarge6x4 => xlarge(data, devices, &rings, heading),
    }
}

fn chips(data: &PowerData, rings: &[Ringed], gap: f32) -> UiNode {
    column(
        gap,
        rings.iter().map(|ring| legend_chip(data, ring)).collect(),
    )
}

/// 一台兩行的對照清單。
fn entries(data: &PowerData, rings: &[Ringed], width_dip: f32, gap: f32) -> UiNode {
    // 圖示與間距之後剩下的寬度
    let size = name_size(rings.iter().map(|(dev, _)| dev), width_dip - 32.0);
    let entry = |ring| legend_entry(data, ring, width_dip, size);
    column(gap, rings.iter().map(entry).collect())
}

fn narrow(data: &PowerData, rings: &[Ringed]) -> Card {
    // 充電中的閃電放不下：完整的「100%」比較重要
    let rows = rings.iter().map(|(dev, color)| {
        let size = fit_size(dev, FONT_SECONDARY_MIN_DIP, 34.0);
        row(
            0.0,
            vec![
                tinted_icon(dev, *color, FONT_SECONDARY_MIN_DIP),
                UiNode::Spacer,
                data.percent_node(dev, size),
            ],
        )
    });
    Card::slim(0.0)
        .space(1.0)
        .fixed(center(nested(rings, SLIM_RING_DIP)))
        .space(1.0)
        .fixed(column(
            if rings.len() > 3 { 1.0 } else { 4.0 },
            rows.collect(),
        ))
        .space(1.0)
}

fn short(data: &PowerData, rings: &[Ringed]) -> Card {
    Card::slim(0.0)
        .space(1.0)
        .fixed(row(
            12.0,
            vec![
                nested(rings, SLIM_RING_DIP),
                chips(data, rings, if rings.len() > 2 { 1.0 } else { 6.0 }).with_flex_share(1.0),
            ],
        ))
        .space(1.0)
}

fn small(data: &PowerData, rings: &[Ringed], heading: UiNode) -> Card {
    // 圓環在上、兩欄對照在下：放在旁邊時最寬的「100%」會把圓環擠得很小
    let side = if rings.len() > 2 { 68.0 } else { 82.0 };
    let chips = rings.iter().map(|ring| legend_chip(data, ring)).collect();
    Card::new(0.0)
        .fixed(heading)
        .space(1.0)
        .fixed(center(nested(rings, side)))
        .space(1.0)
        .fixed(grid_rows(chips, 2, 10.0, 1.0))
}

fn medium(data: &PowerData, rings: &[Ringed], heading: UiNode) -> Card {
    const SIDE_DIP: f32 = 116.0;
    if rings.len() == 2 {
        // 兩台時寫得下狀態
        let details = vec![entries(data, rings, MEDIUM_INFO_DIP, 10.0)];
        return beside_ring(nested(rings, 128.0), vec![heading], details);
    }
    // 三台以上一台一行：圓環小一點，名稱才放得下
    let rows = legend_rows(data, rings, MEDIUM_INFO_DIP + 128.0 - SIDE_DIP);
    let details = vec![column(if rings.len() > 3 { 5.0 } else { 9.0 }, rows)];
    beside_graph(nested(rings, SIDE_DIP), SIDE_DIP, vec![heading], details)
}

fn tall(data: &PowerData, devices: &[Device], rings: &[Ringed], heading: UiNode) -> Card {
    let (side, gap) = match rings.len() {
        2 => (128.0, 6.0),
        3 => (120.0, 7.0),
        _ => (106.0, ENTRY_GAP_DIP),
    };
    let card = Card::new(0.0)
        .fixed(heading)
        .space(1.0)
        .fixed(center(nested(rings, side)))
        .space(1.0)
        .fixed(entries(data, rings, 128.0, gap));
    if rings.len() == 2 {
        rule(card).fixed(lines(counts(data, devices), 1, 3))
    } else {
        card
    }
}

/// 對照清單各台之間 (DIP)：大於一台之內的行距，才看得出哪兩行是一組。
const ENTRY_GAP_DIP: f32 = 4.0;

/// 每一圈自己的走勢，與圈同色，每列兩張；至多 `limit` 張，沒有走勢的不畫。
fn ring_trends(card: Card, data: &PowerData, rings: &[Ringed], limit: usize) -> Card {
    let tile = |(dev, color): &Ringed| {
        let trend = data.trend(dev)?;
        let note =
            |text: String| label(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary);
        let mut below = vec![note(format!("近 {} 小時", trend.hours)).with_flex_share(1.0)];
        below.extend(used_text(&trend).map(note));
        let name = label(dev.name.clone(), FONT_SECONDARY_MIN_DIP, 600, *color);
        let tile = Card::new(3.0)
            .fixed(name)
            .grow(trend_line(trend, *color), 6.0)
            .fixed(row(4.0, below));
        Some(tile.into_column().with_flex_share(1.0))
    };
    let mut tiles = rings.iter().filter_map(tile).take(limit).peekable();
    let mut card = card;
    while tiles.peek().is_some() {
        let pair = tiles.by_ref().take(2).collect();
        card = rule(card).grow(row(16.0, pair), 6.0);
    }
    card
}

fn large(data: &PowerData, devices: &[Device], rings: &[Ringed], heading: UiNode) -> Card {
    let (name, facts) = overview_facts(data, devices);
    let has_trend = rings.iter().any(|(dev, _)| data.trend(dev).is_some());
    // 沒有走勢也沒有本機電池時，多出來的高度給圓環
    let (side, extra) = if has_trend || name.is_some() {
        (if rings.len() > 3 { 128.0 } else { 140.0 }, 0.0)
    } else {
        (148.0, 9.0)
    };
    let gap = match rings.len() {
        2 => 14.0,
        3 => 8.0,
        _ => ENTRY_GAP_DIP,
    };
    let list = entries(data, rings, 304.0 - side - 16.0, gap + extra);
    let card = Card::new(0.0)
        .fixed(heading)
        .pad(CARD_GAP_TIGHT_DIP)
        .fixed(row(
            16.0,
            vec![nested(rings, side), list.with_flex_share(1.0)],
        ));
    if has_trend {
        return ring_trends(card, data, rings, 2);
    }
    match name {
        Some(name) => section(rule(card), name, cells(facts, 3, 2)),
        None => rule(card).fixed(cells(facts, 3, 1)),
    }
}

fn xlarge(data: &PowerData, devices: &[Device], rings: &[Ringed], heading: UiNode) -> Card {
    const LEFT_DIP: f32 = 200.0;
    const RING_DIP: f32 = 128.0;
    let card = Card::new(0.0).fixed(heading).pad(CARD_GAP_TIGHT_DIP);
    let (name, facts) = overview_facts(data, devices);
    let has_host = name.is_some();
    let left = rule(Card::new(0.0).fixed(center(nested(rings, RING_DIP))));
    let left = match (name, devices.first()) {
        (Some(name), _) => {
            let rows = rows_in(
                BODY_DIP - RING_DIP - RULE_DIP - HEADING_DIP - 3.0,
                LINE_DIP,
                facts.len(),
            );
            section(left, name, lines(facts, 1, rows))
        }
        (None, Some(lowest)) => {
            let entry = name_entry(data, lowest, FONT_BODY_MIN_DIP);
            rule(section(left, "剩餘最少", entry)).fixed(lines(facts, 1, 3))
        }
        (None, None) => left,
    };
    let count = row_count(rings.len());
    let mut gap = if rings.len() > 3 { ENTRY_GAP_DIP } else { 8.0 };
    let has_trend = rings.iter().any(|(dev, _)| data.trend(dev).is_some());
    if has_trend {
        let right = Card::new(0.0).fixed(entries(data, rings, 247.0, gap));
        return split(card, left, ring_trends(right, data, rings, 2), LEFT_DIP);
    }
    // 只有清單、台數與一行說明：各台平均排開
    let mut space = BODY_DIP - count * (ENTRY_DIP + gap) - RULE_DIP - LINE_DIP;
    if has_host {
        space -= RULE_DIP + 40.0;
    }
    gap += (space / (count - 1.0).max(1.0)).clamp(0.0, 16.0);
    let mut right = Card::new(0.0).fixed(entries(data, rings, 247.0, gap));
    if has_host {
        right = rule(right).fixed(cells(counts(data, devices), 3, 1));
    }
    let right = rule(right.space(400.0)).fixed(trend_hint(data, devices));
    split(card, left, right, LEFT_DIP)
}
