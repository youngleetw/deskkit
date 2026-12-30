//! 同心圓與直條兩種圖形，以及同心圓旁邊用顏色對照的裝置清單。
//!
//! 圖形由宿主繪製（`nested:`、`cell:`，見 `deskkit-render` 的 `live_art`），這裡只寫百分比與顏色。

#![forbid(unsafe_code)]

use deskkit_sdk::{FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, Hue, SemanticColor, UiNode};

use super::multi_device::name_size;
use super::single_device::fit_size;
use crate::shared::{
    Device, PowerData, RING_TINTS, bolt, center, column, icon, label, row, text_width, with_bolt,
};

/// 同心圓最多幾圈。
pub const MAX_RINGS: usize = RING_TINTS.len();

/// 宿主圖形的顏色名稱。
const fn tone(color: SemanticColor) -> &'static str {
    match color {
        SemanticColor::Warning => "warning",
        SemanticColor::Danger => "danger",
        SemanticColor::Tertiary => "tertiary",
        SemanticColor::Hue(Hue::Sky) => "sky",
        SemanticColor::Hue(Hue::Violet) => "violet",
        SemanticColor::Hue(Hue::Pink) => "pink",
        _ => "success",
    }
}

fn image(asset_id: String) -> UiNode {
    UiNode::Image {
        asset_id,
        corner_radius: 0.0,
    }
}

/// 一圈：裝置與它的顏色。
pub type Ringed = (Device, SemanticColor);

/// 同心圓的各圈，由外到內：順序與清單相同，電量低者在前；顏色依宿主的順序分配，電量高低變動時才不會跟著換人。
/// 電量偏低時圈、圖示與數字一起變紅，舊讀數變淡；好幾台同時偏低時由順序對回清單。
pub fn ringed(data: &PowerData, devices: &[Device]) -> Vec<Ringed> {
    let shown = &devices[..devices.len().min(MAX_RINGS)];
    let order: Vec<String> = data
        .host()
        .into_iter()
        .chain(data.wireless())
        .map(|dev| dev.name)
        .collect();
    let mut places: Vec<(usize, &Device)> = shown.iter().enumerate().collect();
    places.sort_by_key(|(_, dev)| order.iter().position(|name| *name == dev.name));
    let mut rings: Vec<(usize, Ringed)> = places
        .into_iter()
        .zip(RING_TINTS)
        .map(|((at, dev), tint)| {
            let color = match data.level_color(dev) {
                color @ (SemanticColor::Tertiary | SemanticColor::Danger) => color,
                _ => tint,
            };
            (at, (dev.clone(), color))
        })
        .collect();
    rings.sort_by_key(|(at, _)| *at);
    rings.into_iter().map(|(_, ring)| ring).collect()
}

/// 各圈的同心圓。
pub fn nested(rings: &[Ringed], side_dip: f32) -> UiNode {
    let rings: Vec<String> = rings
        .iter()
        .map(|(dev, color)| format!("{}-{}", dev.fill_pct, tone(*color)))
        .collect();
    image(format!("nested:{}@{side_dip}", rings.join(".")))
}

/// 本機電池健康度那一圈的顏色。
pub const HEALTH_TINT: SemanticColor = SemanticColor::Hue(Hue::Sky);

/// 只有一台的同心圓，中央放圖示。`parts` 時旁邊寫得下對照：分開回報的耳機為左耳、右耳、充電盒三圈，
/// 本機為電量與健康度兩圈。
pub fn nested_one(data: &PowerData, dev: &Device, side_dip: f32, parts: bool) -> UiNode {
    match &dev.parts {
        Some(all) if parts => {
            let rings: Vec<String> = all
                .iter()
                .zip(data.part_tints(dev, all))
                .map(|(part, color)| format!("{}-{}", part.percent.unwrap_or(0), tone(color)))
                .collect();
            image(format!("nested:{}@{side_dip}", rings.join(".")))
        }
        _ => {
            let health = dev.host.and_then(|host| host.health_pct).filter(|_| parts);
            let health = health.map_or_else(String::new, |pct| {
                format!(".{}-{}", pct.min(100), tone(HEALTH_TINT))
            });
            image(format!(
                "nested:{}-{}{health}:{}@{side_dip}",
                dev.fill_pct,
                tone(data.level_color(dev)),
                dev.icon
            ))
        }
    }
}

/// 直條：直立的電池，充電中另有閃電。
pub fn cell(data: &PowerData, dev: &Device, width_dip: f32, height_dip: f32) -> UiNode {
    let icon = if dev.charging { ":bolt" } else { "" };
    image(format!(
        "cell:{}-{}{icon}@{width_dip:.0}x{height_dip:.0}",
        dev.fill_pct,
        tone(data.level_color(dev))
    ))
}

/// 一欄：上方的電量、直條與下方的說明，水平置中，與其他欄平分寬度；`cell_dip` 為這一欄的寬度。
/// `beside_icon` 時裝置圖示在電量左邊。
pub fn cell_column(
    data: &PowerData,
    dev: &Device,
    (cell_dip, height_dip): (f32, f32),
    percent_size: f32,
    beside_icon: bool,
    below: Vec<UiNode>,
) -> UiNode {
    let percent_dip = cell_dip - if beside_icon { 28.0 } else { 0.0 };
    let percent = data.percent_node(dev, fit_size(dev, percent_size, percent_dip));
    let mut top = vec![UiNode::Spacer, percent, UiNode::Spacer];
    if beside_icon {
        top.insert(1, icon(dev.icon, 16));
    }
    let width_dip = (cell_dip - 8.0)
        .clamp(16.0, 40.0)
        .min(height_dip * 0.66)
        .round();
    let mut nodes = vec![
        row(if beside_icon { 4.0 } else { 0.0 }, top),
        center(cell(data, dev, width_dip, height_dip)),
    ];
    nodes.extend(below);
    column(3.0, nodes).with_flex_share(1.0)
}

/// 與圈同色的裝置圖示。
pub fn tinted_icon(dev: &Device, color: SemanticColor, size: f32) -> UiNode {
    UiNode::Text {
        content: format!("[{}]", dev.icon),
        size,
        weight: 600,
        color,
        tabular_nums: false,
        ellipsis: false,
    }
    .with_width((size * 1.3).ceil())
}

/// 對照清單，一台一列：同色圖示、名稱、電量；`width_dip` 為整列寬度。
pub fn legend_rows(data: &PowerData, rings: &[Ringed], width_dip: f32) -> Vec<UiNode> {
    let percent_dip = |dev: &Device| text_width(&dev.percent_text(), FONT_BODY_MIN_DIP) + 4.0;
    let taken = rings
        .iter()
        .map(|(dev, _)| percent_dip(dev) + if dev.charging { 19.0 } else { 0.0 })
        .fold(0.0, f32::max);
    let size = name_size(rings.iter().map(|(dev, _)| dev), width_dip - 27.0 - taken);
    let line = |(dev, color): &Ringed| {
        let name = label(dev.name.clone(), size, 500, SemanticColor::Primary);
        let mut children = vec![
            tinted_icon(dev, *color, 14.0),
            data.notice_label(dev).unwrap_or(name).with_flex_share(1.0),
        ];
        if dev.charging {
            children.push(bolt(FONT_SECONDARY_MIN_DIP));
        }
        children.push(data.percent_node(dev, FONT_BODY_MIN_DIP));
        row(4.0, children)
    };
    rings.iter().map(line).collect()
}

/// 對照清單的兩行：名稱獨佔一行，電量與狀態（或耳機各部位的電量）在下一行；`width_dip` 為整列寬度，
/// `size` 為名稱的字級。
pub fn legend_entry(data: &PowerData, (dev, color): &Ringed, width_dip: f32, size: f32) -> UiNode {
    let percent = data.percent_node(dev, FONT_BODY_MIN_DIP);
    let left = width_dip - 32.0 - text_width(&dev.percent_text(), FONT_BODY_MIN_DIP) - 10.0;
    let detail = super::large::cell_status(data, dev, left);
    // 下一行寫不下剩餘時間或讀取時間時改寫在名稱的位置，圖示已經看得出是哪一種
    let fits = text_width(&detail, FONT_SECONDARY_MIN_DIP) <= left;
    let (first, detail) = if fits {
        ((dev.name.clone(), SemanticColor::Primary), detail)
    } else {
        ((detail, data.status_color(dev)), dev.kind.to_string())
    };
    let color_of = data.status_color(dev);
    let mut second = vec![
        percent.with_width((text_width(&dev.percent_text(), FONT_BODY_MIN_DIP) + 6.0).ceil()),
        label(detail, FONT_SECONDARY_MIN_DIP, 500, color_of),
    ];
    if dev.charging {
        second.push(bolt(FONT_SECONDARY_MIN_DIP));
    }
    second.push(UiNode::Spacer);
    row(
        8.0,
        vec![
            tinted_icon(dev, *color, 17.0),
            column(
                0.0,
                vec![label(first.0, size, 500, first.1), row(4.0, second)],
            )
            .with_flex_share(1.0),
        ],
    )
}

/// 只有同色圖示與電量的一格，放在小尺寸；兩者靠在一起，才不會看成隔壁那一台的。
pub fn legend_chip(data: &PowerData, (dev, color): &Ringed) -> UiNode {
    let size = fit_size(dev, FONT_SECONDARY_MIN_DIP, 44.0);
    let percent_dip = (text_width(&dev.percent_text(), size) + 4.0).ceil();
    let mut children = vec![
        tinted_icon(dev, *color, FONT_SECONDARY_MIN_DIP),
        data.percent_node(dev, size).with_width(percent_dip),
    ];
    // 「100%」已經充飽，窄欄放不下時不再畫閃電
    if dev.charging && dev.percent < 100 {
        children.push(bolt(FONT_SECONDARY_MIN_DIP));
    }
    children.push(UiNode::Spacer);
    row(2.0, children)
}

/// 一部裝置的圖形旁邊：電量與狀態一行，下方為補充或耳機各部位（`tinted` 為同心圓，文字與圈同色）。
pub fn beside(data: &PowerData, dev: &Device, percent_size: f32, tinted: bool) -> Vec<UiNode> {
    let percent = data.percent_node(dev, dev.percent_size(percent_size, 100.0));
    let state = label(
        data.state(dev),
        FONT_BODY_MIN_DIP,
        600,
        data.status_color(dev),
    );
    let first = if dev.charging {
        with_bolt(percent, (percent_size * 0.6).round())
    } else {
        percent
    };
    if let Some(parts) = data.parts_row(dev, tinted) {
        return vec![
            row(
                6.0,
                vec![column(0.0, vec![first]).with_flex_share(1.0), state],
            ),
            parts,
        ];
    }
    let mut lines = vec![first, state];
    let note = match dev.host {
        Some(host) => host
            .remaining_mins
            .filter(|_| !dev.charging)
            .map(|mins| format!("剩餘 {}", crate::shared::duration_text(mins))),
        None => Some(dev.kind.to_string()),
    };
    lines.extend(
        note.map(|text| label(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)),
    );
    let health = dev.host.and_then(|host| host.health_pct);
    lines.extend(health.filter(|_| tinted).map(|pct| {
        let text = format!("健康度 {pct}%");
        label(text, FONT_SECONDARY_MIN_DIP, 600, HEALTH_TINT)
    }));
    lines
}
