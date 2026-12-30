//! 一部裝置：它的電量為焦點，大尺寸附上這部裝置的詳細資訊與其他裝置。

#![forbid(unsafe_code)]

use deskkit_sdk::{FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize};

use super::Style;
use super::graphs::{beside, cell, nested_one};
use super::large::{medium_facts, side_facts, single_large, single_tall, single_xlarge};
use crate::shared::{
    Card, Device, MEDIUM_INFO_DIP, PowerData, SLIM_RING_DIP, beside_graph, beside_ring, bolt,
    center, column, duration_text, gap, header, icon, label, refresh_header, row, text_width,
    with_bolt, wrap_name_anywhere,
};

/// 一部裝置的卡面；`others` 只有大尺寸才列出。
pub fn card(
    data: &PowerData,
    dev: &Device,
    others: &[Device],
    style: Style,
    size: WidgetSize,
) -> Card {
    match size {
        WidgetSize::Narrow1x2 => narrow_card(data, dev, style),
        WidgetSize::Short2x1 => short_card(data, dev, style),
        WidgetSize::Small2x2 => small_card(data, dev, style),
        WidgetSize::Medium4x2 => medium_card(data, dev, style),
        WidgetSize::Tall2x4 => single_tall(data, dev, others, style),
        WidgetSize::Large4x4 => single_large(data, dev, others, style),
        WidgetSize::XLarge6x4 => single_xlarge(data, dev, others, style),
    }
}

/// 電量文字在 `width_dip` 內能用的最大字級。
pub(super) fn fit_size(dev: &Device, max: f32, width_dip: f32) -> f32 {
    // 百分號比一般數字寬
    let em = text_width(&dev.percent_text(), 1.0) + 0.45;
    max.min((width_dip / em).floor())
        .max(FONT_SECONDARY_MIN_DIP)
}

/// 一格寬的小圓環：中央為百分比；「約 100%」放不下，中央改為裝置圖示。
fn slim_ring(data: &PowerData, dev: &Device) -> UiNode {
    if dev.is_step() {
        data.ring(dev, &format!("[{}]", dev.icon))
    } else {
        big_ring(data, dev, fit_size(dev, 15.0, SLIM_RING_DIP - 14.0))
    }
    .with_width(SLIM_RING_DIP)
}

/// 1×2：上為圖形，下為電量與一行說明；一眼只看一部裝置的電量。
fn narrow_card(data: &PowerData, dev: &Device, style: Style) -> Card {
    // 52 DIP 寬放不下裝置名稱：寫類型，圖示已經分得出是哪一種
    let kind = if dev.host.is_some() {
        "本機"
    } else {
        dev.kind
    };
    let caption = |text: String, color| {
        label(
            format!("[center]{text}"),
            FONT_SECONDARY_MIN_DIP,
            500,
            color,
        )
    };
    let mut lines = vec![caption(kind.to_string(), SemanticColor::Secondary)];
    // 平常不寫「已連線」；電量偏低與充電中才有第二行，本機寫還能用多久
    if let Some(mins) = dev
        .host
        .and_then(|host| host.remaining_mins)
        .filter(|_| data.is_low(dev))
    {
        lines.push(caption(duration_text(mins), data.status_color(dev)));
    } else if let Some(age) = dev.age_text() {
        // 一行只放得下四個字多一點：不留空白
        lines.push(caption(age.replace(' ', ""), data.status_color(dev)));
    } else if data.is_low(dev) || dev.charging {
        lines.push(caption(data.state(dev), data.status_color(dev)));
    }
    let lines = column(0.0, lines);
    let value = |max| center(data.percent_node(dev, fit_size(dev, max, SLIM_RING_DIP)));
    let card = Card::slim(2.0).space(1.0);
    match style {
        Style::Bars => card
            .fixed(center(icon(dev.icon, 32)))
            .space(1.0)
            .fixed(value(20.0))
            .fixed(data.bar(dev))
            .fixed(lines),
        Style::Rings => {
            let ring = center(slim_ring(data, dev));
            let card = if dev.is_step() {
                card.fixed(ring).space(1.0).fixed(value(20.0))
            } else {
                card.fixed(center(icon(dev.icon, 26)))
                    .space(0.6)
                    .fixed(ring)
                    .space(0.6)
            };
            card.fixed(lines)
        }
        Style::Concentric => card
            .fixed(center(nested_one(data, dev, SLIM_RING_DIP, false)))
            .space(1.0)
            .fixed(value(20.0))
            .fixed(lines),
        Style::Columns => card
            .fixed(center(cell(data, dev, 30.0, 66.0)))
            .space(0.6)
            .fixed(value(17.0))
            .fixed(lines),
        Style::Number => card
            .fixed(center(icon(dev.icon, 24)))
            .space(0.4)
            .fixed(value(28.0))
            .fixed(lines),
    }
    .space(1.0)
}

/// 2×1：圖形在左，電量與名稱在右；清單為名稱、電量與一條電量條，大數字只有文字。
fn short_card(data: &PowerData, dev: &Device, style: Style) -> Card {
    // 電量偏低的本機改寫還能用多久，舊讀數改寫時間：圖示已經看得出是哪一種裝置
    let (caption, color) = data.notice(dev).map_or_else(
        || (dev.name.clone(), SemanticColor::Secondary),
        |text| (text, data.status_color(dev)),
    );
    let caption = |weight| label(caption.clone(), FONT_SECONDARY_MIN_DIP, weight, color);
    let number = |size, width| {
        let mut value = vec![data.percent_node(dev, fit_size(dev, size, width))];
        if dev.charging {
            value.push(bolt(FONT_BODY_MIN_DIP));
        }
        value.push(UiNode::Spacer);
        row(4.0, value)
    };
    let beside = |graph: UiNode, info: Vec<UiNode>| {
        row(10.0, vec![graph, column(0.0, info).with_flex_share(1.0)])
    };
    let card = Card::slim(0.0).space(1.0);
    match style {
        Style::Bars => {
            // 不放裝置圖示：名稱才完整，左緣也與電量條對齊；閃電放在電量條右邊
            let number = data.percent_node(dev, dev.percent_size(20.0, 52.0));
            let mut level = vec![data.bar(dev).with_flex_share(1.0)];
            if dev.charging {
                level.push(bolt(FONT_BODY_MIN_DIP));
            }
            card.fixed(row(6.0, vec![caption(500).with_flex_share(1.0), number]))
                .space(1.0)
                .fixed(row(4.0, level))
        }
        Style::Rings => {
            let top = if dev.is_step() {
                number(22.0, 58.0)
            } else {
                let mut top = vec![icon(dev.icon, 20)];
                if dev.charging {
                    top.push(bolt(FONT_BODY_MIN_DIP));
                }
                top.push(UiNode::Spacer);
                row(4.0, top)
            };
            card.fixed(beside(slim_ring(data, dev), vec![top, caption(500)]))
        }
        Style::Concentric => card.fixed(beside(
            nested_one(data, dev, SLIM_RING_DIP, false),
            vec![number(22.0, 58.0), caption(500)],
        )),
        Style::Columns => card.fixed(beside(
            cell(data, dev, 26.0, SLIM_RING_DIP),
            vec![number(22.0, 84.0), caption(500)],
        )),
        Style::Number => card.fixed(row(
            8.0,
            vec![
                column(0.0, vec![number(24.0, 84.0), caption(500)]).with_flex_share(1.0),
                icon(dev.icon, 32),
            ],
        )),
    }
    .space(1.0)
}

/// 2×2。
fn small_card(data: &PowerData, dev: &Device, style: Style) -> Card {
    match style {
        Style::Bars | Style::Number => small_text_card(data, dev, style),
        Style::Rings => {
            let mut ring = data.ring(dev, &dev.percent_text());
            if dev.is_step() {
                ring = ring.with_stroke_width(STEP_STROKE_DIP);
            }
            let ring = row(0.0, vec![ring]);
            let long = text_width(&dev.name, FONT_BODY_MIN_DIP) > SMALL_TITLE_DIP;
            let card = Card::new(if long { 4.0 } else { 6.0 }).fixed(small_title(data, dev, None));
            match small_status(data, dev) {
                // 名稱兩行時圖形再小一點
                Some(status) => card
                    .rings(ring, if long { 80.0 } else { 86.0 })
                    .fixed(status),
                None => card.rings(ring, 104.0),
            }
        }
        Style::Concentric => {
            // 標題或狀態每多一行，圖形就讓出一行的高度
            let name = wrap_name_anywhere(&dev.name, FONT_BODY_MIN_DIP, SMALL_TITLE_DIP).len() - 1;
            let status = small_status(data, dev);
            let side = [82.0, 64.0, 50.0][(name + usize::from(status.is_some())).min(2)];
            let card = Card::new(0.0)
                .fixed(small_title(data, dev, None))
                .space(1.0)
                .fixed(center(nested_one(data, dev, side, false)))
                .space(0.6)
                .fixed(center(data.percent_node(dev, 17.0)));
            match status {
                Some(status) => card.fixed(status),
                None => card,
            }
        }
        Style::Columns => {
            let mut info = vec![data.percent_node(dev, fit_size(dev, 26.0, 76.0))];
            let lines = if dev.host.is_some() {
                data.status_lines(dev)
            } else {
                vec![data.state(dev)]
            };
            info.extend(lines.into_iter().flat_map(|line| {
                wrap_name_anywhere(&line, FONT_SECONDARY_MIN_DIP, 76.0)
                    .into_iter()
                    .map(|line| label(line, FONT_SECONDARY_MIN_DIP, 500, data.status_color(dev)))
            }));
            let wrapped =
                wrap_name_anywhere(&dev.name, FONT_BODY_MIN_DIP, SMALL_TITLE_DIP).len() > 1;
            let height = if wrapped { 82.0 } else { 98.0 };
            Card::new(0.0)
                .fixed(small_title(data, dev, None))
                .space(1.0)
                .fixed(row(
                    12.0,
                    vec![
                        cell(data, dev, 40.0, height),
                        column(2.0, info).with_flex_share(1.0),
                    ],
                ))
        }
    }
}

/// 2×2 的清單與大數字：清單為圖示、電量與電量條，大數字只有數字與狀態。
fn small_text_card(data: &PowerData, dev: &Device, style: Style) -> Card {
    // 寬度只有 128 DIP：不寫連線方式，狀態一段一行
    let status = if dev.host.is_some() {
        data.status_lines(dev)
    } else {
        vec![data.state(dev)]
    };
    let lines = status.len();
    let status = status
        .into_iter()
        .map(|line| label(line, FONT_BODY_MIN_DIP, 500, data.status_color(dev)))
        .collect();
    let status = column(0.0, status);
    let card = Card::new(2.0)
        .fixed(small_title(data, dev, None))
        .space(1.0);
    if style == Style::Number {
        let width = if dev.charging { 100.0 } else { 128.0 };
        let name = wrap_name_anywhere(&dev.name, FONT_BODY_MIN_DIP, SMALL_TITLE_DIP).len();
        let size = if name + lines > 2 { 40.0 } else { 50.0 };
        return card
            .fixed(hero_number(data, dev, fit_size(dev, size, width)))
            .space(0.2)
            .fixed(status)
            .space(0.4);
    }
    let mut level = vec![icon(dev.icon, 28), UiNode::Spacer];
    if dev.charging {
        level.push(bolt(15.0));
    }
    level.push(data.percent_node(dev, fit_size(dev, 24.0, 76.0)));
    card.fixed(row(4.0, level))
        .fixed(data.bar(dev))
        .space(1.0)
        .fixed(status)
}

/// 4×2。
fn medium_card(data: &PowerData, dev: &Device, style: Style) -> Card {
    let title = |width_dip| wrapped_title(data, dev, width_dip);
    match style {
        Style::Rings => beside_ring(
            big_ring(data, dev, 29.0),
            title(MEDIUM_INFO_DIP),
            medium_details(data, dev),
        ),
        Style::Concentric => beside_ring(
            nested_one(data, dev, 128.0, true),
            title(MEDIUM_INFO_DIP),
            beside(data, dev, 29.0, true),
        ),
        Style::Columns => {
            let facts = side_facts(data, dev, SIDE_FACTS_DIP, 3, false);
            let size = if facts.is_some() { 28.0 } else { 34.0 };
            let mut details = beside(data, dev, size, false);
            if let Some(facts) = facts {
                let level = column(2.0, details).with_flex_share(1.0);
                details = vec![row(14.0, vec![level, facts.with_width(SIDE_FACTS_DIP)])];
            }
            beside_graph(
                cell(data, dev, 56.0, 128.0),
                56.0,
                title(304.0 - 56.0 - 18.0),
                details,
            )
        }
        Style::Bars => {
            let state = label(
                data.status(dev),
                FONT_BODY_MIN_DIP,
                500,
                data.status_color(dev),
            );
            let mut level = vec![icon(dev.icon, 32), state.with_flex_share(1.0)];
            if dev.charging {
                level.push(bolt(17.0));
            }
            level.push(data.percent_node(dev, 28.0));
            let below = data.parts_row(dev, false);
            Card::new(2.0)
                .fixed(refresh_header(data, dev.name.clone(), 304.0))
                .space(1.0)
                .fixed(row(8.0, level))
                .fixed(data.bar(dev))
                .space(1.0)
                .fixed(below.unwrap_or_else(|| medium_facts(data, dev)))
        }
        Style::Number => {
            let status = data.status_node(dev, FONT_BODY_MIN_DIP);
            let card = Card::new(0.0)
                .fixed(refresh_header(data, dev.name.clone(), 304.0))
                .space(1.0);
            match data.parts_row(dev, false) {
                Some(parts) => card.fixed(row(
                    12.0,
                    vec![
                        // 三個部位佔了右半邊，數字小一級才放得下「100%」與閃電
                        hero_number(data, dev, fit_size(dev, 44.0, 106.0)).with_flex_share(1.0),
                        parts.with_width(MEDIUM_INFO_DIP),
                    ],
                )),
                None => card.fixed(row(
                    12.0,
                    vec![
                        hero_number(data, dev, fit_size(dev, 64.0, 190.0)).with_flex_share(1.0),
                        icon(dev.icon, 56),
                    ],
                )),
            }
            .space(0.4)
            .fixed(status)
            .space(0.6)
        }
    }
}

/// 4×2 直條右側的細節欄 (DIP)。
const SIDE_FACTS_DIP: f32 = 110.0;

/// 標題列；較長的裝置名稱排成兩行，更新按鈕在第一行最右邊。
pub(super) fn wrapped_title(data: &PowerData, dev: &Device, width_dip: f32) -> Vec<UiNode> {
    let mut name = wrap_name_anywhere(&dev.name, FONT_BODY_MIN_DIP, width_dip - 24.0).into_iter();
    let first = name.next().unwrap_or_default();
    let mut lines = vec![refresh_header(data, first, width_dip)];
    lines.extend(name.map(|line| header(line, None)));
    lines
}

/// 2×2 標題第一行扣掉更新按鈕後的寬度。
const SMALL_TITLE_DIP: f32 = 103.0;

/// 2×2 標題：較長的裝置名稱排成兩行，第一行最右邊是更新按鈕。
fn small_title(data: &PowerData, dev: &Device, badge: Option<UiNode>) -> UiNode {
    let mut lines = wrap_name_anywhere(&dev.name, FONT_BODY_MIN_DIP, SMALL_TITLE_DIP).into_iter();
    let mut first = vec![
        label(
            lines.next().unwrap_or_default(),
            FONT_BODY_MIN_DIP,
            600,
            SemanticColor::Secondary,
        )
        .with_flex_share(1.0),
    ];
    first.extend(badge);
    first.push(data.refresh.button());
    let mut rows = vec![row(6.0, first)];
    rows.extend(lines.map(|line| header(line, None)));
    column(0.0, rows)
}

/// 2×2 圖形下方的一行：剩餘時間、讀取時間或充電中；平常沒有。
fn small_status(data: &PowerData, dev: &Device) -> Option<UiNode> {
    let text = data
        .notice(dev)
        .or_else(|| dev.charging.then(|| data.state(dev)))?;
    let mut line = vec![
        UiNode::Spacer,
        label(text, FONT_SECONDARY_MIN_DIP, 500, data.status_color(dev)),
    ];
    if dev.charging {
        line.push(bolt(FONT_SECONDARY_MIN_DIP));
    }
    line.push(UiNode::Spacer);
    Some(row(4.0, line))
}

/// 靠左的大數字，充電中在右側帶閃電圖示。
pub(super) fn hero_number(data: &PowerData, dev: &Device, size: f32) -> UiNode {
    let mut children = vec![data.percent_node(dev, size)];
    if dev.charging {
        children.push(bolt((size * 0.45).round().max(FONT_SECONDARY_MIN_DIP)));
    }
    children.push(UiNode::Spacer);
    // 間距 4：2×2 充電到「100%」時，數字與閃電圖示仍完整放得下
    row(4.0, children)
}

/// 「約 100%」在 64 DIP 的圓環裡要完整：線寬收細一點。
pub(super) const STEP_STROKE_DIP: f32 = 5.0;

pub(super) fn big_ring(data: &PowerData, dev: &Device, value_size: f32) -> UiNode {
    data.ring(dev, &dev.percent_text())
        .with_value_font_size(value_size)
}

/// 4×2 名稱下方的狀態與細節。
fn medium_details(data: &PowerData, dev: &Device) -> Vec<UiNode> {
    let mut lines: Vec<UiNode> = data
        .status_lines(dev)
        .into_iter()
        .map(|line| {
            let color = if data.is_low(dev) {
                SemanticColor::Danger
            } else {
                SemanticColor::Primary
            };
            label(line, 15.0, 600, color)
        })
        .collect();
    if dev.charging {
        lines = lines
            .into_iter()
            .map(|line| with_bolt(line, FONT_BODY_MIN_DIP))
            .collect();
    }
    // 名稱或狀態有兩行時細節少一行，才不會擠在一起
    let title = wrap_name_anywhere(&dev.name, FONT_BODY_MIN_DIP, MEDIUM_INFO_DIP - 24.0).len();
    let rows = if title + lines.len() > 2 { 2 } else { 3 };
    if let Some(parts) = data.parts_row(dev, false) {
        lines.push(parts);
    } else if let Some(facts) = side_facts(data, dev, MEDIUM_INFO_DIP, rows, true) {
        lines.extend([gap(5.0), facts]);
    }
    lines
}
