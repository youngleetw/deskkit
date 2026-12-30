//! 大數字風格的全部裝置：電量最低的一台用最大的數字，其他裝置縮成旁邊的一小排。

#![forbid(unsafe_code)]

use deskkit_sdk::{FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize};

use super::Style;
use super::large::{cell_status, single_large, single_xlarge};
use super::multi_device::{brief, device_name, name_size, title};
use super::single_device::{fit_size, hero_number};
use crate::shared::{
    Card, Device, PowerData, SLIM_RING_DIP, bolt, center, centered_icon, column, icon, label, row,
    text_width,
};

/// 至少兩台的卡面；`devices` 電量低者在前。
pub fn card(data: &PowerData, devices: &[Device], size: WidgetSize) -> Card {
    let Some((first, others)) = devices.split_first() else {
        return Card::new(0.0);
    };
    let heading = |others| title(data, devices, others + 1);
    match size {
        WidgetSize::Narrow1x2 => narrow(data, first, others),
        WidgetSize::Short2x1 => short(data, first, others),
        WidgetSize::Small2x2 => small(data, first, others, heading),
        WidgetSize::Medium4x2 => medium(data, first, others, heading),
        WidgetSize::Tall2x4 => tall(data, first, others, heading),
        WidgetSize::Large4x4 => single_large(data, first, others, Style::Number),
        WidgetSize::XLarge6x4 => single_xlarge(data, first, others, Style::Number),
    }
}

/// 小字電量的寬度，與圖示靠在一起時使用。
fn percent_dip(dev: &Device) -> f32 {
    (text_width(&dev.percent_text(), FONT_SECONDARY_MIN_DIP) + 5.0).ceil()
}

/// 只有圖示與電量的一格。
fn chip(data: &PowerData, dev: &Device) -> UiNode {
    let mut children = vec![
        icon(dev.icon, 14),
        data.percent_node(dev, FONT_SECONDARY_MIN_DIP)
            .with_width(percent_dip(dev)),
    ];
    // 「100%」已經充飽，放不下時不再畫閃電
    if dev.charging && dev.percent < 100 {
        children.push(bolt(FONT_SECONDARY_MIN_DIP));
    }
    children.push(UiNode::Spacer);
    row(2.0, children).with_flex_share(1.0)
}

/// 最低的那一台是哪一部、狀態如何；`width_dip` 內放不下兩者時只寫名稱（或剩餘時間）。
fn whose(data: &PowerData, dev: &Device) -> UiNode {
    let (text, color) = brief(data, dev);
    label(text, FONT_SECONDARY_MIN_DIP, 500, color)
}

fn narrow(data: &PowerData, first: &Device, others: &[Device]) -> Card {
    let number = data.percent_node(first, fit_size(first, 28.0, SLIM_RING_DIP));
    let card = Card::slim(0.0)
        .space(1.0)
        .fixed(centered_icon(first, 24))
        .fixed(center(number))
        .space(1.0)
        .fixed(UiNode::divider())
        .space(1.0);
    let rest = others.iter().take(3).map(|dev| {
        // 充電中的閃電放不下：完整的「100%」比較重要
        row(
            0.0,
            vec![
                icon(dev.icon, 16),
                UiNode::Spacer,
                data.percent_node(dev, fit_size(dev, FONT_SECONDARY_MIN_DIP, 34.0)),
            ],
        )
    });
    card.fixed(column(3.0, rest.collect())).space(1.0)
}

/// 上為大數字與放得下的其他裝置，下為整張寬的名稱。
fn short(data: &PowerData, first: &Device, others: &[Device]) -> Card {
    const GAP_DIP: f32 = 8.0;
    let size = fit_size(first, 24.0, 76.0);
    let mut number = vec![data.percent_node(first, size)];
    let mut left = 140.0 - text_width(&first.percent_text(), size) - 6.0;
    if first.charging {
        number.push(bolt(FONT_BODY_MIN_DIP));
        left -= 17.0;
    }
    number.push(UiNode::Spacer);
    let mut chips = Vec::new();
    let mut chips_dip = -GAP_DIP;
    for (at, dev) in others.iter().take(2).enumerate() {
        let own = 18.0 + percent_dip(dev);
        left -= own + GAP_DIP;
        // 至少一台：其他裝置才看得出不只這一部
        if at > 0 && left < 0.0 {
            break;
        }
        let percent = data
            .percent_node(dev, FONT_SECONDARY_MIN_DIP)
            .with_width(percent_dip(dev));
        chips.push(row(2.0, vec![icon(dev.icon, 16), percent]).with_width(own));
        chips_dip += own + GAP_DIP;
    }
    // 寬度固定，才會貼齊右緣
    number.push(row(GAP_DIP, chips).with_width(chips_dip));
    Card::slim(0.0)
        .space(1.0)
        .fixed(row(2.0, number))
        .fixed(whose(data, first))
        .space(1.0)
}

fn small(
    data: &PowerData,
    first: &Device,
    others: &[Device],
    heading: impl Fn(usize) -> UiNode,
) -> Card {
    let shown = &others[..others.len().min(2)];
    let chips = shown.iter().map(|dev| chip(data, dev));
    Card::new(0.0)
        .fixed(heading(shown.len()))
        .space(1.0)
        .fixed(hero_number(
            data,
            first,
            fit_size(first, 40.0, if first.charging { 96.0 } else { 128.0 }),
        ))
        .fixed(whose(data, first))
        .space(1.0)
        .fixed(row(8.0, chips.collect()))
}

/// 名稱與電量一行的清單；`width_dip` 為整列寬度。
pub(super) fn rest_rows(data: &PowerData, devices: &[Device], width_dip: f32) -> Vec<UiNode> {
    let taken = devices
        .iter()
        .map(|dev| {
            let bolt = if dev.charging { 19.0 } else { 0.0 };
            text_width(&dev.percent_text(), FONT_BODY_MIN_DIP) + 4.0 + bolt
        })
        .fold(0.0, f32::max);
    let size = name_size(devices, width_dip - 26.0 - taken);
    devices
        .iter()
        .map(|dev| {
            let name = label(dev.name.clone(), size, 500, SemanticColor::Primary);
            let name = data.notice_label(dev).unwrap_or(name);
            let mut children = vec![icon(dev.icon, 18), name.with_flex_share(1.0)];
            if dev.charging {
                children.push(bolt(FONT_SECONDARY_MIN_DIP));
            }
            children.push(data.percent_node(dev, FONT_BODY_MIN_DIP));
            row(4.0, children)
        })
        .collect()
}

/// 每台兩行：名稱獨佔一行，狀態與電量在下一行。
fn rest_entries(data: &PowerData, devices: &[Device]) -> Vec<UiNode> {
    const NAME_DIP: f32 = 104.0;
    let size = name_size(devices, NAME_DIP);
    devices
        .iter()
        .map(|dev| {
            let taken = text_width(&dev.percent_text(), FONT_BODY_MIN_DIP) + 8.0;
            let bolt_dip = if dev.charging { 17.0 } else { 0.0 };
            let status = cell_status(data, dev, NAME_DIP - taken - bolt_dip);
            let status = label(status, FONT_SECONDARY_MIN_DIP, 500, data.status_color(dev));
            let mut second = vec![status.with_flex_share(1.0)];
            if dev.charging {
                second.push(bolt(FONT_SECONDARY_MIN_DIP));
            }
            second.push(data.percent_node(dev, FONT_BODY_MIN_DIP));
            let name = label(dev.name.clone(), size, 500, SemanticColor::Primary);
            row(
                6.0,
                vec![
                    icon(dev.icon, 18),
                    column(0.0, vec![name, row(4.0, second)]).with_flex_share(1.0),
                ],
            )
        })
        .collect()
}

fn medium(
    data: &PowerData,
    first: &Device,
    others: &[Device],
    heading: impl Fn(usize) -> UiNode,
) -> Card {
    // 左欄只留大數字需要的寬度，右欄才放得下名稱
    const LEFT_DIP: f32 = 124.0;
    let shown = &others[..others.len().min(4)];
    let mut under = vec![device_name(first)];
    under.push(data.status_node(first, FONT_SECONDARY_MIN_DIP));
    let width = LEFT_DIP - if first.charging { 28.0 } else { 0.0 };
    let mut left = vec![hero_number(data, first, fit_size(first, 50.0, width))];
    left.extend(under);
    let right = rest_rows(data, shown, 304.0 - LEFT_DIP - 25.0);
    let body = row(
        12.0,
        vec![
            column(0.0, left).with_width(LEFT_DIP),
            UiNode::v_divider(),
            column(if shown.len() > 3 { 4.0 } else { 9.0 }, right).with_flex_share(1.0),
        ],
    );
    Card::new(0.0)
        .fixed(heading(shown.len()))
        .space(1.0)
        .fixed(body)
        .space(1.0)
}

fn tall(
    data: &PowerData,
    first: &Device,
    others: &[Device],
    heading: impl Fn(usize) -> UiNode,
) -> Card {
    let shown = &others[..others.len().min(6)];
    let width = if first.charging { 96.0 } else { 128.0 };
    let mut card = Card::new(0.0)
        .fixed(heading(shown.len()))
        .space(1.0)
        .fixed(row(0.0, vec![icon(first.icon, 28), UiNode::Spacer]))
        .fixed(hero_number(data, first, fit_size(first, 50.0, width)))
        .fixed(label(
            first.name.clone(),
            FONT_BODY_MIN_DIP,
            600,
            SemanticColor::Primary,
        ));
    let mut status = data.status_lines(first);
    status.extend(first.parts_line(128.0));
    for line in status {
        card = card.fixed(label(
            line,
            FONT_SECONDARY_MIN_DIP,
            500,
            data.status_color(first),
        ));
    }
    card = card.space(1.0).fixed(UiNode::divider()).space(1.0);
    // 三台以內寫得下兩行，名稱才有整行的寬度
    let rest = if shown.len() <= 3 {
        column(5.0, rest_entries(data, shown))
    } else {
        let gap = if shown.len() > 4 { 2.0 } else { 7.0 };
        column(gap, rest_rows(data, shown, 128.0))
    };
    card.fixed(rest).space(0.6)
}
