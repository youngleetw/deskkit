//! 全部裝置：所有尺寸都是電量低者優先；放不下的台數寫在標題列右側。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_GAP_TIGHT_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode,
    WidgetSize,
};

use super::large::{
    cell_status, multi_large_bars, multi_large_rings, multi_xlarge_bars, multi_xlarge_rings,
};
use super::{Style, columns, concentric, focus};
use crate::shared::{
    Card, Device, PowerData, SLIM_RING_DIP, TITLE, age, bolt, center, centered_icon, column, icon,
    label, row, text_width, wrap_name_anywhere,
};

/// 至少兩台的卡面；`all` 電量低者在前。
pub fn card(data: &PowerData, all: &[Device], style: Style, size: WidgetSize) -> Card {
    // 每一台都是同一個時間的舊讀數：時間寫在標題旁一次就好
    // 大數字的這兩種尺寸以裝置名稱為標題，時間留在各台的狀態
    let named =
        style == Style::Number && matches!(size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4);
    let dated: Vec<Device>;
    let all = match all {
        [first, rest @ ..]
            if !size.is_slim()
                && !named
                && first.age_mins.is_some()
                && rest.iter().all(|dev| dev.age_text() == first.age_text()) =>
        {
            dated = all.iter().cloned().map(Device::dated_in_title).collect();
            &dated
        }
        _ => all,
    };
    match (style, size) {
        (Style::Number, _) => focus::card(data, all, size),
        (Style::Concentric, _) => concentric::card(data, all, size),
        (Style::Columns, _) => columns::card(data, all, size),
        (Style::Bars, WidgetSize::Narrow1x2) => narrow_bars(data, all),
        (Style::Bars, WidgetSize::Short2x1) => short_bars(data, all),
        (Style::Bars, WidgetSize::Small2x2) => small_list(data, all),
        (Style::Bars, WidgetSize::Medium4x2) => medium_list(data, all),
        (Style::Bars, WidgetSize::Tall2x4) => tall_bars(data, all),
        (Style::Bars, WidgetSize::Large4x4) => multi_large_bars(data, all),
        (Style::Bars, WidgetSize::XLarge6x4) => multi_xlarge_bars(data, all),
        (Style::Rings, WidgetSize::Narrow1x2) => narrow_rings(data, all),
        (Style::Rings, WidgetSize::Short2x1) => short_rings(data, all),
        (Style::Rings, WidgetSize::Small2x2) => small_rings(data, all),
        (Style::Rings, WidgetSize::Medium4x2) => medium_rings(data, all),
        (Style::Rings, WidgetSize::Tall2x4) => tall_rings(data, all),
        (Style::Rings, WidgetSize::Large4x4) => multi_large_rings(data, all),
        (Style::Rings, WidgetSize::XLarge6x4) => multi_xlarge_rings(data, all),
    }
}

/// 標題列：有放不下的裝置時寫明台數，最右邊是更新按鈕；更新失敗等說明暫時取代台數。
/// 全部都是同一個時間的舊讀數時，時間緊接在標題後面。
pub(super) fn title(data: &PowerData, devices: &[Device], shown: usize) -> UiNode {
    let dated = devices.first().filter(|dev| dev.age_in_title);
    // 2×2 放不下時間與台數：時間比較重要
    let hidden = match dated {
        Some(_) if shown <= 2 => 0,
        _ => devices.len().saturating_sub(shown),
    };
    let note = data.refresh.note().map_or_else(
        || (hidden > 0).then(|| format!("另有 {hidden} 台")),
        |note| Some(note.to_string()),
    );
    let name = label(TITLE, FONT_BODY_MIN_DIP, 600, SemanticColor::Secondary);
    let mut children = match dated.and_then(|dev| dev.age_mins) {
        Some(mins) => {
            let age = label(
                age(mins),
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Warning,
            );
            vec![name, age.with_flex_share(1.0)]
        }
        None => vec![name.with_flex_share(1.0)],
    };
    children.extend(
        note.map(|text| label(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)),
    );
    children.push(data.refresh.button());
    row(6.0, children)
}

fn grid(columns: usize, gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::Grid {
        columns: u8::try_from(columns).unwrap_or(1),
        gap,
        padding: 0.0,
        children,
    }
}

/// 百分比與充電中的閃電圖示，水平置中。
pub(super) fn centered_percent(
    data: &PowerData,
    dev: &Device,
    size: f32,
    width_dip: f32,
) -> UiNode {
    let size = dev.percent_size(size, width_dip);
    let mut children = vec![UiNode::Spacer, data.percent_node(dev, size)];
    if dev.charging {
        children.push(bolt((size * 0.8).max(FONT_SECONDARY_MIN_DIP)));
    }
    children.push(UiNode::Spacer);
    // 格線儲存格內的橫列以整個格線為寬度基準，包一層直欄才會等於欄寬
    // 1×2 的寬度只剛好放得下「100%」與閃電
    let gap = if width_dip > SLIM_RING_DIP { 2.0 } else { 0.0 };
    column(0.0, vec![row(gap, children)])
}

/// 中央為裝置圖示的圓環列。
pub(super) fn icon_rings(data: &PowerData, devices: &[Device], gap: f32) -> UiNode {
    row(
        gap,
        devices
            .iter()
            .map(|d| data.ring(d, &format!("[{}]", d.icon)).with_flex_share(1.0))
            .collect(),
    )
}

/// 圓環下方的電量；`width_dip` 為整列寬度。
pub(super) fn percent_grid(
    data: &PowerData,
    devices: &[Device],
    gap: f32,
    size: f32,
    width_dip: f32,
) -> UiNode {
    #[allow(clippy::cast_precision_loss)]
    let cell_dip = (width_dip + gap) / devices.len().max(1) as f32 - gap;
    let cells = devices
        .iter()
        .map(|d| centered_percent(data, d, size, cell_dip));
    grid(devices.len(), gap, cells.collect())
}

/// 清單列的裝置名稱。
pub(super) fn device_name(dev: &Device) -> UiNode {
    label(
        dev.name.clone(),
        FONT_BODY_MIN_DIP,
        500,
        SemanticColor::Primary,
    )
}

/// 一組裝置名稱的字級：`width_dip` 放得下每一個名稱時用內文字級，否則一起縮小一級，各列才一致。
pub(super) fn name_size<'a>(devices: impl IntoIterator<Item = &'a Device>, width_dip: f32) -> f32 {
    let fits = |dev: &Device| text_width(&dev.name, FONT_BODY_MIN_DIP) <= width_dip;
    if devices.into_iter().all(fits) {
        FONT_BODY_MIN_DIP
    } else {
        FONT_SECONDARY_MIN_DIP
    }
}

/// 靠右對齊的內容欄：寬度固定，各列的右緣與左側電量條都對齊。
pub(super) fn trailing(content: UiNode, width_dip: f32) -> UiNode {
    row(0.0, vec![UiNode::Spacer, content]).with_width(width_dip)
}

/// 清單的電量欄寬：有「約 N%」時加寬，各列同寬才對齊。
pub(super) fn level_width(devices: &[Device], base_dip: f32) -> f32 {
    if devices.iter().any(Device::is_step) {
        base_dip + 18.0
    } else {
        base_dip
    }
}

/// 靠右對齊的百分比欄，充電中在百分比左側加閃電圖示。
pub(super) fn percent_column(data: &PowerData, dev: &Device, size: f32, width_dip: f32) -> UiNode {
    let size = dev.percent_size(size, width_dip);
    let mut children = vec![UiNode::Spacer];
    if dev.charging {
        children.push(bolt(FONT_SECONDARY_MIN_DIP));
    }
    children.push(data.percent_node(dev, size));
    row(2.0, children).with_width(width_dip)
}

/// 1×2 條列：電量最低的兩台，各為圖示、百分比與電量條，全部置中。沒有標題，圖示就說明了內容。
fn narrow_bars(data: &PowerData, devices: &[Device]) -> Card {
    // 兩台之間的留白是上下緣的兩倍，才看得出是兩組
    devices.iter().take(2).fold(Card::slim(0.0), |card, dev| {
        let percent = dev.percent_size(17.0, SLIM_RING_DIP);
        card.space(1.0)
            .fixed(column(
                1.0,
                vec![
                    centered_icon(dev, 22),
                    row(
                        0.0,
                        vec![
                            UiNode::Spacer,
                            data.percent_node(dev, percent),
                            UiNode::Spacer,
                        ],
                    ),
                    data.bar(dev),
                ],
            ))
            .space(1.0)
    })
}

/// 1×2 圓環：電量最低的兩台，環內為裝置圖示，環下為百分比。
fn narrow_rings(data: &PowerData, devices: &[Device]) -> Card {
    devices
        .iter()
        .take(2)
        .fold(Card::slim(0.0).space(1.0), |card, dev| {
            card.fixed(row(
                0.0,
                vec![
                    UiNode::Spacer,
                    data.ring(dev, &format!("[{}]", dev.icon)).with_width(48.0),
                    UiNode::Spacer,
                ],
            ))
            .fixed(centered_percent(
                data,
                dev,
                FONT_BODY_MIN_DIP,
                SLIM_RING_DIP,
            ))
            .space(1.0)
        })
}

/// 2×1 條列：電量最低的兩台。
fn short_bars(data: &PowerData, devices: &[Device]) -> Card {
    short_lines(data, &devices[..devices.len().min(2)])
        .into_iter()
        .fold(Card::slim(0.0).space(1.0), |card, line| {
            card.fixed(line).space(1.0)
        })
}

/// 140 DIP 以內的裝置列：圖示、電量條、百分比；放不下名稱，圖示就說明了是哪一種。
pub(super) fn short_lines(data: &PowerData, devices: &[Device]) -> Vec<UiNode> {
    // 充電圖示算在電量欄裡：其中一台在充電時各列一起加寬，電量條才會一樣長
    let bolt_dip = if devices.iter().any(|dev| dev.charging) {
        16.0
    } else {
        0.0
    };
    let level_dip = level_width(devices, 38.0) + bolt_dip;
    let line = |dev: &Device| {
        row(
            6.0,
            vec![
                icon(dev.icon, 18),
                data.bar(dev).with_flex_share(1.0),
                percent_column(data, dev, FONT_BODY_MIN_DIP, level_dip),
            ],
        )
    };
    devices.iter().map(line).collect()
}

/// 2×1 圓環：電量最低的三台，環內為裝置圖示，環下為百分比。
fn short_rings(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(3)];
    let rings = shown.iter().map(|dev| {
        column(
            0.0,
            vec![
                row(
                    0.0,
                    vec![
                        UiNode::Spacer,
                        data.ring(dev, &format!("[{}]", dev.icon)).with_width(36.0),
                        UiNode::Spacer,
                    ],
                ),
                centered_percent(data, dev, FONT_SECONDARY_MIN_DIP, 46.0),
            ],
        )
        .with_flex_share(1.0)
    });
    Card::slim(0.0)
        .space(1.0)
        .fixed(row(0.0, rings.collect()))
        .space(1.0)
}

/// 2×4 條列：至多四台，每台為名稱、大數字與狀態、電量條；台數越少數字越大。
fn tall_bars(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(4)];
    let number_size = match shown.len() {
        2 => 34.0,
        3 => 24.0,
        _ => 17.0,
    };
    let blocks = shown.iter().map(|dev| {
        // 電量偏低的本機寫還能用多久，紅色已經表示偏低
        let status = data.low_remaining(dev).unwrap_or_else(|| data.state(dev));
        let mut block = vec![
            row(
                6.0,
                vec![icon(dev.icon, 18), device_name(dev).with_flex_share(1.0)],
            ),
            row(
                4.0,
                vec![
                    data.percent_node(dev, dev.percent_size(number_size, 76.0)),
                    UiNode::Spacer,
                    label(status, FONT_SECONDARY_MIN_DIP, 500, data.status_color(dev)),
                ],
            ),
            data.bar(dev),
        ];
        block.extend(
            dev.parts_line(128.0)
                .map(|line| label(line, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)),
        );
        column(0.0, block)
    });
    stacked_blocks(
        Card::new(0.0).fixed(title(data, devices, shown.len())),
        blocks.collect(),
    )
}

/// 2×4 圓環：兩三台由上往下排，環下為電量與名稱；四台與 4×4 相同，上為圓環、下為名稱清單。
fn tall_rings(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(4)];
    let card = Card::new(0.0).fixed(title(data, devices, shown.len()));
    let (ring_dip, percent_size) = match shown.len() {
        2 => (84.0, 20.0),
        3 => (48.0, 15.0),
        _ => return tall_ring_grid(data, shown, card),
    };
    shown
        .iter()
        .fold(card, |card, dev| {
            let ring = data
                .ring(dev, &format!("[{}]", dev.icon))
                .with_width(ring_dip);
            let ring = row(0.0, vec![UiNode::Spacer, ring, UiNode::Spacer]);
            let (text, color) = brief(data, dev);
            let card = card.space(8.0);
            let card = if ring_dip > SLIM_RING_DIP {
                card.rings(ring, ring_dip)
            } else {
                card.fixed(ring)
            };
            card.fixed(centered_percent(data, dev, percent_size, 128.0))
                .fixed(label(
                    format!("[center]{text}"),
                    FONT_SECONDARY_MIN_DIP,
                    500,
                    color,
                ))
        })
        .space(4.0)
}

/// 2×4 四台：兩列圓環配電量，下方為同順序的名稱清單。
fn tall_ring_grid(data: &PowerData, shown: &[Device], card: Card) -> Card {
    let card = shown.chunks(2).fold(card, |card, pair| {
        let rings = pair
            .iter()
            .map(|d| {
                let ring = data.ring(d, &format!("[{}]", d.icon)).with_width(44.0);
                center(ring).with_flex_share(1.0)
            })
            .collect();
        card.space(6.0)
            .fixed(row(8.0, rings))
            .fixed(percent_grid(data, pair, 8.0, 15.0, 128.0))
    });
    let names = shown
        .iter()
        .map(|dev| name_entry(data, dev, FONT_SECONDARY_MIN_DIP));
    card.space(6.0).fixed(column(1.0, names.collect()))
}

/// 2×4 圖形下方的對照：圖示，旁邊兩行為名稱與狀態。電量已經寫在圖形旁，這裡不重複。
pub(super) fn name_entry(data: &PowerData, dev: &Device, size: f32) -> UiNode {
    let status = label(
        cell_status(data, dev, 104.0),
        FONT_SECONDARY_MIN_DIP,
        500,
        data.status_color(dev),
    );
    let name = label(dev.name.clone(), size, 500, SemanticColor::Primary);
    row(
        6.0,
        vec![
            icon(dev.icon, 18),
            column(0.0, vec![name, status]).with_flex_share(1.0),
        ],
    )
}

/// 窄欄裡的一行說明：裝置名稱；電量偏低的本機改寫還能用多久，舊讀數改寫時間，圖示已經看得出是哪一種。
pub(super) fn brief(data: &PowerData, dev: &Device) -> (String, SemanticColor) {
    data.notice(dev).map_or_else(
        || (dev.name.clone(), SemanticColor::Secondary),
        |text| (text, data.status_color(dev)),
    )
}

/// 同 [`brief`]，但時間在 `width_dip` 內要完整：先省略「剩餘」，再省略空白。
pub(super) fn brief_in(data: &PowerData, dev: &Device, width_dip: f32) -> (String, SemanticColor) {
    let (text, color) = brief(data, dev);
    let fits = |text: &str| text_width(text, FONT_SECONDARY_MIN_DIP) <= width_dip;
    if data.notice(dev).is_none() || fits(&text) {
        return (text, color);
    }
    let short = text.trim_start_matches("剩餘 ");
    let short = if fits(short) {
        short.to_string()
    } else {
        short.replace(' ', "")
    };
    (short, color)
}

/// 2×2 條列：兩台時各為圖示、電量條與百分比，名稱獨佔完整寬度，較長的排成兩行；
/// 三、四台時一台一行，不寫名稱。
fn small_list(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(4)];
    let mut card = Card::new(0.0).fixed(title(data, devices, shown.len()));
    if shown.len() > 2 {
        let lines = shown.iter().zip(short_lines(data, shown));
        return lines
            .fold(card, |card, (dev, line)| {
                card.space(1.0)
                    .fixed(notice_line(data, dev).unwrap_or(line))
            })
            .space(0.4);
    }
    let long = |dev: &Device| text_width(&dev.name, FONT_SECONDARY_MIN_DIP) > 128.0;
    for (dev, level) in shown.iter().zip(short_lines(data, shown)) {
        let second = second_line(data, dev);
        let name = if second.is_some() || shown.iter().all(long) {
            // 下一行要寫時間或左右耳與充電盒，或兩台的名稱都很長：名稱只有一行
            vec![dev.name.clone()]
        } else {
            wrap_name_anywhere(&dev.name, FONT_SECONDARY_MIN_DIP, 128.0)
        };
        let mut lines = vec![level];
        lines.extend(
            name.into_iter()
                .map(|line| label(line, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)),
        );
        lines.extend(second.map(|(text, color)| label(text, FONT_SECONDARY_MIN_DIP, 500, color)));
        card = card.space(1.0).fixed(column(0.0, lines));
    }
    card.space(0.4)
}

/// 只有一行時，剩餘時間或讀取時間取代電量條；沒有這些時為 `None`。
fn notice_line(data: &PowerData, dev: &Device) -> Option<UiNode> {
    data.notice(dev)?;
    let (text, color) = brief_in(data, dev, 60.0);
    Some(row(
        6.0,
        vec![
            icon(dev.icon, 18),
            label(text, FONT_SECONDARY_MIN_DIP, 500, color).with_flex_share(1.0),
            data.percent_node(dev, dev.percent_size(FONT_BODY_MIN_DIP, 44.0)),
        ],
    ))
}

/// 2×2 名稱下方的一行：剩餘時間或讀取時間，其次為耳機各部位的電量。
fn second_line(data: &PowerData, dev: &Device) -> Option<(String, SemanticColor)> {
    data.notice(dev)
        .map(|text| (text, data.status_color(dev)))
        .or_else(|| {
            dev.parts_line(128.0)
                .map(|text| (text, SemanticColor::Secondary))
        })
}

/// 2×2 圓環：環內為圖示，環下寫百分比；三、四台時排成兩列。
fn small_rings(data: &PowerData, devices: &[Device]) -> Card {
    const RING_DIP: f32 = 33.0;
    let shown = &devices[..devices.len().min(4)];
    if shown.len() > 2 {
        let one = |dev: &Device| {
            let ring = data.ring(dev, &format!("[{}]", dev.icon));
            let percent = centered_percent(data, dev, FONT_SECONDARY_MIN_DIP, 60.0);
            column(0.0, vec![center(ring.with_width(RING_DIP)), percent])
        };
        let rows = shown.chunks(2).map(|pair| {
            let mut cells: Vec<UiNode> = pair.iter().map(one).collect();
            // 三台時第四格留白，前三個的位置與四台時相同
            cells.resize_with(2, || column(0.0, Vec::new()));
            let cells = cells.into_iter().map(|cell| cell.with_flex_share(1.0));
            row(8.0, cells.collect())
        });
        let card = Card::new(0.0).fixed(title(data, devices, shown.len()));
        return rows.fold(card, |card, rings| card.space(1.0).fixed(rings));
    }
    let pair = shown
        .iter()
        .map(|d| data.ring(d, &format!("[{}]", d.icon)).with_width(60.0))
        .collect();
    Card::new(CARD_GAP_TIGHT_DIP)
        .fixed(title(data, devices, shown.len()))
        .space(1.0)
        .fixed(row(8.0, pair))
        .fixed(percent_grid(data, shown, 8.0, 15.0, 128.0))
        .space(1.0)
}

/// 4×2 條列：至多四台；兩台時每台兩行並寫出狀態，三台以上一台一行。
fn medium_list(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(4)];
    let rows = if shown.len() == 2 {
        roomy_rows(data, shown)
    } else {
        let level_dip = level_width(shown, 52.0);
        shown
            .iter()
            .map(|dev| medium_row(data, dev, level_dip))
            .collect()
    };
    Card::new(CARD_GAP_TIGHT_DIP)
        .fixed(title(data, devices, shown.len()))
        .grow(column(0.0, rows), 1.0)
}

/// 一行：圖示、名稱、電量條、百分比。
pub(super) fn medium_row(data: &PowerData, dev: &Device, level_dip: f32) -> UiNode {
    // 這一列沒有狀態欄，本機電量偏低時把剩餘時間接在名稱後面
    let name = data
        .low_remaining(dev)
        .map_or_else(|| dev.name.clone(), |text| format!("{} · {text}", dev.name));
    row(
        6.0,
        vec![
            icon(dev.icon, 18),
            label(name, FONT_BODY_MIN_DIP, 500, SemanticColor::Primary).with_flex_share(1.0),
            // 舊讀數以時間取代電量條：名稱很長時也看得到
            dev.age_text().map_or_else(
                || data.bar(dev).with_flex_share(1.0),
                |age| label(age, FONT_SECONDARY_MIN_DIP, 500, data.status_color(dev)),
            ),
            percent_column(data, dev, FONT_BODY_MIN_DIP, level_dip),
        ],
    )
}

/// 兩行清單列的狀態欄最多多寬 (DIP)。
const ROOMY_STATUS_DIP: f32 = 160.0;

/// 每台兩行的清單列；狀態欄各列等寬，電量條才會一樣長。
pub(super) fn roomy_rows(data: &PowerData, devices: &[Device]) -> Vec<UiNode> {
    let status_dip = devices
        .iter()
        .map(|dev| {
            let parts = dev.parts_line(ROOMY_STATUS_DIP);
            let parts = parts.filter(|_| dev.age_mins.is_none());
            let text = parts.unwrap_or_else(|| data.status(dev));
            text_width(&text, FONT_SECONDARY_MIN_DIP)
        })
        .fold(0.0, f32::max)
        .ceil()
        .clamp(48.0, ROOMY_STATUS_DIP);
    devices
        .iter()
        .map(|dev| roomy_row(data, dev, status_dip + 4.0))
        .collect()
}

/// 兩行：名稱與百分比、電量條與狀態。
fn roomy_row(data: &PowerData, dev: &Device, status_dip: f32) -> UiNode {
    let status = data.detail_node(dev, ROOMY_STATUS_DIP);
    let first = row(
        8.0,
        vec![
            device_name(dev).with_flex_share(1.0),
            percent_column(data, dev, 15.0, 68.0),
        ],
    );
    let second = row(
        8.0,
        vec![
            data.bar(dev).with_flex_share(1.0),
            trailing(status, status_dip),
        ],
    );
    row(
        10.0,
        vec![
            icon(dev.icon, 28),
            column(1.0, vec![first, second]).with_flex_share(1.0),
        ],
    )
}

/// 4×2 圓環：一列至多四個圓環，環下為百分比。
fn medium_rings(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(4)];
    Card::new(2.0)
        .fixed(title(data, devices, shown.len()))
        .space(4.0)
        .rings(icon_rings(data, shown, 12.0), 72.0)
        .fixed(percent_grid(data, shown, 12.0, 15.0, 304.0))
}

/// 直向排列的大數字區塊，區塊之間留白相等。
fn stacked_blocks(card: Card, blocks: Vec<UiNode>) -> Card {
    let card = blocks
        .into_iter()
        .fold(card, |card, block| card.space(1.0).fixed(block));
    card.space(0.4)
}

/// 6×4 兩欄清單的一格：名稱、狀態與百分比、電量條。
pub(super) fn compact_block(data: &PowerData, dev: &Device) -> UiNode {
    let status = data.detail_node(dev, 150.0);
    column(
        0.0,
        vec![
            row(
                6.0,
                vec![icon(dev.icon, 18), device_name(dev).with_flex_share(1.0)],
            ),
            row(
                6.0,
                vec![
                    status.with_flex_share(1.0),
                    percent_column(data, dev, FONT_BODY_MIN_DIP, 72.0),
                ],
            ),
            data.bar(dev),
        ],
    )
}
