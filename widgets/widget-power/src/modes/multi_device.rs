//! 多裝置總覽：所有尺寸都是電量低者優先；放不下的台數寫在標題列右側。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_GAP_TIGHT_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode,
    WidgetSize,
};

use super::single_device::{Style as DeviceStyle, device_card};
use crate::shared::{
    Card, Device, Notice, PowerData, SLIM_RING_DIP, TITLE, bolt, column, icon, label, parse_bool,
    row, text_width, wrap_name,
};

/// 裝置的排法。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Bars,
    Rings,
}

/// 這個模式的設定。
#[derive(Debug)]
pub struct Settings {
    include_host: bool,
    show_wireless: bool,
    style: Style,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            include_host: true,
            show_wireless: true,
            style: Style::Bars,
        }
    }
}

impl Settings {
    /// 套用一個設定鍵；不屬於這個模式的鍵略過。
    pub fn apply(&mut self, key: &str, value: &str) {
        match key {
            "include_host_battery" => self.include_host = parse_bool(value),
            "show_wireless" => self.show_wireless = parse_bool(value),
            "multi_device_display_style" => {
                self.style = if value == "rings" {
                    Style::Rings
                } else {
                    Style::Bars
                };
            }
            _ => {}
        }
    }

    /// 要顯示的裝置，電量低者優先；電量相同時本機在前，其餘維持宿主的順序。
    fn devices(&self, data: &PowerData) -> Vec<Device> {
        let host = data.host().filter(|_| self.include_host);
        let wireless = data.wireless().filter(|_| self.show_wireless);
        let mut devices: Vec<Device> = host.into_iter().chain(wireless).collect();
        devices.sort_by_key(|d| d.percent);
        devices
    }
}

/// 多裝置總覽模式的卡面。
pub fn render(data: &PowerData, settings: &Settings, size: WidgetSize) -> Card {
    let devices = settings.devices(data);
    match devices.as_slice() {
        [] if data.is_loading() => Notice::loading(data).card(data, size),
        [] if !settings.include_host && !settings.show_wireless => Notice {
            headline: "沒有選擇裝置".to_string(),
            short: &["沒有選擇", "裝置"],
            details: &["請在設定中開啟", "要顯示的裝置"],
        }
        .card(data, size),
        [] => Notice::no_devices().card(data, size),
        [only] => {
            let style = match settings.style {
                Style::Bars if size == WidgetSize::Medium4x2 || size == WidgetSize::Short2x1 => {
                    DeviceStyle::Bar
                }
                _ => DeviceStyle::Ring,
            };
            device_card(data, only, style, size)
        }
        all => match (size, settings.style) {
            (WidgetSize::Narrow1x2, Style::Bars) => narrow_bars(data, all),
            (WidgetSize::Narrow1x2, Style::Rings) => narrow_rings(data, all),
            (WidgetSize::Short2x1, Style::Bars) => short_bars(data, all),
            (WidgetSize::Short2x1, Style::Rings) => short_rings(data, all),
            (WidgetSize::Tall2x4, Style::Bars) => tall_bars(data, all),
            (WidgetSize::Tall2x4, Style::Rings) => tall_rings(data, all),
            (WidgetSize::Small2x2, Style::Bars) => small_list(data, all),
            (WidgetSize::Small2x2, Style::Rings) => small_rings(data, all),
            (WidgetSize::Medium4x2, Style::Bars) => medium_list(data, all),
            (WidgetSize::Medium4x2, Style::Rings) => medium_rings(data, all),
            (WidgetSize::Large4x4, Style::Bars) => large_bars(data, all),
            (WidgetSize::Large4x4, Style::Rings) => large_rings(data, all),
            (WidgetSize::XLarge6x4, Style::Bars) => xlarge_bars(data, all),
            (WidgetSize::XLarge6x4, Style::Rings) => xlarge_rings(data, all),
        },
    }
}

/// 標題列：有放不下的裝置時寫明台數，最右邊是更新按鈕；更新失敗等說明暫時取代台數。
fn title(data: &PowerData, total: usize, shown: usize) -> UiNode {
    let hidden = total.saturating_sub(shown);
    let note = data.refresh.note().map_or_else(
        || (hidden > 0).then(|| format!("另有 {hidden} 台")),
        |note| Some(note.to_string()),
    );
    let mut children =
        vec![label(TITLE, FONT_BODY_MIN_DIP, 600, SemanticColor::Secondary).with_flex_share(1.0)];
    children
        .extend(note.map(|text| label(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Tertiary)));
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
fn centered_percent(data: &PowerData, dev: &Device, size: f32, width_dip: f32) -> UiNode {
    let size = dev.percent_size(size, width_dip);
    let mut children = vec![UiNode::Spacer, data.percent_node(dev, size)];
    if dev.charging {
        children.push(bolt((size * 0.8).max(FONT_SECONDARY_MIN_DIP)));
    }
    children.push(UiNode::Spacer);
    // 格線儲存格內的橫列以整個格線為寬度基準，包一層直欄才會等於欄寬
    column(0.0, vec![row(2.0, children)])
}

/// 中央為裝置圖示的圓環列。
fn icon_rings(data: &PowerData, devices: &[Device], gap: f32) -> UiNode {
    row(
        gap,
        devices
            .iter()
            .map(|d| data.ring(d, &format!("[{}]", d.icon)).with_flex_share(1.0))
            .collect(),
    )
}

/// 圓環下方的電量；`width_dip` 為整列寬度。
fn percent_grid(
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

/// 圓環下方置中的名稱與狀態：`width_dip` 為欄寬，放不下的名稱排成兩行，狀態緊接在名稱之後。
///
/// 每一行是一個格線，各欄的行才會互相對齊。
fn caption_grids(
    data: &PowerData,
    devices: &[Device],
    columns: usize,
    gap: f32,
    width_dip: f32,
    size: f32,
) -> UiNode {
    let captions: Vec<Vec<UiNode>> = devices
        .iter()
        .map(|dev| {
            let mut lines: Vec<UiNode> = wrap_name(&dev.name, size, width_dip)
                .into_iter()
                .map(|line| label(format!("[center]{line}"), size, 500, SemanticColor::Primary))
                .collect();
            lines.extend(data.status_lines(dev).into_iter().map(|line| {
                label(
                    format!("[center]{line}"),
                    FONT_SECONDARY_MIN_DIP,
                    400,
                    data.status_color(dev),
                )
            }));
            lines
        })
        .collect();
    let lines = captions.iter().map(Vec::len).max().unwrap_or(0);
    let grids = (0..lines).map(|line| {
        let cells = captions.iter().map(|caption| {
            caption
                .get(line)
                .cloned()
                .unwrap_or_else(|| column(0.0, Vec::new()))
        });
        grid(columns, gap, cells.collect())
    });
    column(1.0, grids.collect())
}

/// 清單列的裝置名稱。
fn device_name(dev: &Device) -> UiNode {
    label(
        dev.name.clone(),
        FONT_BODY_MIN_DIP,
        500,
        SemanticColor::Primary,
    )
}

/// 靠右對齊的內容欄：寬度固定，各列的右緣與左側電量條都對齊。
fn trailing(content: UiNode, width_dip: f32) -> UiNode {
    row(0.0, vec![UiNode::Spacer, content]).with_width(width_dip)
}

/// 清單的電量欄寬：有「約 N%」時加寬，各列同寬才對齊。
fn level_width(devices: &[Device], base_dip: f32) -> f32 {
    if devices.iter().any(Device::is_step) {
        base_dip + 18.0
    } else {
        base_dip
    }
}

/// 靠右對齊的百分比欄，充電中在百分比左側加閃電圖示。
fn percent_column(data: &PowerData, dev: &Device, size: f32, width_dip: f32) -> UiNode {
    let size = dev.percent_size(size, width_dip);
    let mut children = vec![UiNode::Spacer];
    if dev.charging {
        children.push(bolt(FONT_SECONDARY_MIN_DIP));
    }
    children.push(data.percent_node(dev, size));
    row(2.0, children).with_width(width_dip)
}

/// 1×2 條列：電量最低的兩台，各為圖示、百分比與電量條。沒有標題，圖示就說明了內容。
fn narrow_bars(data: &PowerData, devices: &[Device]) -> Card {
    devices
        .iter()
        .take(2)
        .fold(Card::slim(0.0).space(1.0), |card, dev| {
            let mut top = vec![icon(dev.icon, 22), UiNode::Spacer];
            if dev.charging {
                top.push(bolt(FONT_BODY_MIN_DIP));
            }
            let percent = dev.percent_size(17.0, SLIM_RING_DIP);
            card.fixed(column(
                1.0,
                vec![
                    row(2.0, top),
                    data.percent_node(dev, percent),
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

/// 2×1 條列：電量最低的兩台，一台一行：圖示、電量條、百分比。
fn short_bars(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(2)];
    let level_dip = level_width(shown, 38.0);
    shown.iter().fold(Card::slim(0.0).space(1.0), |card, dev| {
        let mut children = vec![icon(dev.icon, 18), data.bar(dev).with_flex_share(1.0)];
        if dev.charging {
            children.push(bolt(FONT_SECONDARY_MIN_DIP));
        }
        children.push(trailing(
            data.percent_node(dev, dev.percent_size(FONT_BODY_MIN_DIP, level_dip)),
            level_dip,
        ));
        card.fixed(row(6.0, children)).space(1.0)
    })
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
        let status = data
            .low_remaining(dev)
            .unwrap_or_else(|| data.state(dev).to_string());
        column(
            0.0,
            vec![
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
            ],
        )
    });
    stacked_blocks(
        Card::new(0.0).fixed(title(data, devices.len(), shown.len())),
        blocks.collect(),
    )
}

/// 2×4 圓環：至多四台，一台一列：左為圓環，右為百分比、名稱與需要注意的狀態。
fn tall_rings(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(4)];
    let blocks = shown.iter().map(|dev| {
        let notable = data
            .low_remaining(dev)
            .or_else(|| (dev.charging || data.is_low(dev)).then(|| data.state(dev).to_string()));
        let mut info = vec![data.percent_node(dev, dev.percent_size(17.0, 66.0))];
        let name = wrap_name(&dev.name, FONT_SECONDARY_MIN_DIP, 66.0);
        // 圓環高 52 DIP，旁邊放得下百分比加兩行：有狀態時名稱只佔一行
        let name = if notable.is_some() {
            vec![dev.name.clone()]
        } else {
            name
        };
        info.extend(
            name.into_iter()
                .map(|line| label(line, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)),
        );
        info.extend(
            notable.map(|text| label(text, FONT_SECONDARY_MIN_DIP, 500, data.status_color(dev))),
        );
        row(
            10.0,
            vec![
                data.ring(dev, &format!("[{}]", dev.icon))
                    .with_width(SLIM_RING_DIP),
                column(0.0, info).with_flex_share(1.0),
            ],
        )
    });
    stacked_blocks(
        Card::new(0.0).fixed(title(data, devices.len(), shown.len())),
        blocks.collect(),
    )
}

/// 2×2 條列：電量最低的兩台；名稱獨佔完整寬度，較長的排成兩行。
fn small_list(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(2)];
    let names: Vec<Vec<String>> = shown
        .iter()
        .map(|d| wrap_name(&d.name, FONT_SECONDARY_MIN_DIP, 128.0))
        .collect();
    // 兩台的名稱（或名稱加剩餘時間）都要兩行時，百分比縮小一級才放得下
    let two_lines =
        |(dev, name): (&Device, &Vec<String>)| name.len() > 1 || data.low_remaining(dev).is_some();
    let percent_size = if shown.iter().zip(&names).all(two_lines) {
        15.0
    } else {
        17.0
    };
    let mut card = Card::new(0.0).fixed(title(data, devices.len(), shown.len()));
    for (dev, name) in shown.iter().zip(names) {
        let mut top = vec![
            icon(dev.icon, 20),
            data.percent_node(dev, dev.percent_size(percent_size, 82.0)),
        ];
        if dev.charging {
            top.push(bolt(FONT_BODY_MIN_DIP));
        }
        top.push(UiNode::Spacer);
        let mut lines = vec![row(6.0, top)];
        lines.extend(
            name.into_iter()
                .map(|line| label(line, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)),
        );
        lines.extend(
            data.low_remaining(dev)
                .map(|text| label(text, FONT_SECONDARY_MIN_DIP, 500, data.status_color(dev))),
        );
        card = card.space(1.0).fixed(column(0.0, lines));
    }
    card
}

/// 2×2 圓環：電量最低的兩台，環下寫百分比。
fn small_rings(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(2)];
    let pair = shown
        .iter()
        .map(|d| data.ring(d, &format!("[{}]", d.icon)).with_width(60.0))
        .collect();
    Card::new(CARD_GAP_TIGHT_DIP)
        .fixed(title(data, devices.len(), shown.len()))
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
        {
            let level_dip = level_width(shown, 52.0);
            shown
                .iter()
                .map(|dev| medium_row(data, dev, level_dip))
                .collect()
        }
    };
    Card::new(CARD_GAP_TIGHT_DIP)
        .fixed(title(data, devices.len(), shown.len()))
        .grow(column(0.0, rows), 1.0)
}

/// 一行：圖示、名稱、電量條、百分比。
fn medium_row(data: &PowerData, dev: &Device, level_dip: f32) -> UiNode {
    // 這一列沒有狀態欄，本機電量偏低時把剩餘時間接在名稱後面
    let name = data
        .low_remaining(dev)
        .map_or_else(|| dev.name.clone(), |text| format!("{} · {text}", dev.name));
    row(
        6.0,
        vec![
            icon(dev.icon, 18),
            label(name, FONT_BODY_MIN_DIP, 500, SemanticColor::Primary).with_flex_share(1.0),
            data.bar(dev).with_width(44.0),
            percent_column(data, dev, FONT_BODY_MIN_DIP, level_dip),
        ],
    )
}

/// 每台兩行的清單列；狀態欄各列等寬，電量條才會一樣長。
fn roomy_rows(data: &PowerData, devices: &[Device]) -> Vec<UiNode> {
    let status_dip = devices
        .iter()
        .map(|dev| text_width(&data.status(dev), FONT_SECONDARY_MIN_DIP))
        .fold(0.0, f32::max)
        .ceil()
        .clamp(48.0, 160.0);
    devices
        .iter()
        .map(|dev| roomy_row(data, dev, status_dip + 4.0))
        .collect()
}

/// 兩行：名稱與百分比、電量條與狀態。
fn roomy_row(data: &PowerData, dev: &Device, status_dip: f32) -> UiNode {
    let status = data.status_node(dev, FONT_SECONDARY_MIN_DIP);
    let first = row(
        8.0,
        vec![
            device_name(dev).with_flex_share(1.0),
            percent_column(data, dev, 15.0, 60.0),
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
        .fixed(title(data, devices.len(), shown.len()))
        .space(4.0)
        .rings(icon_rings(data, shown, 12.0), 72.0)
        .fixed(percent_grid(data, shown, 12.0, 15.0, 304.0))
}

/// 大尺寸條列的一格：圖示與名稱、大數字、電量條；`wide` 時狀態在名稱右側，否則自成一行。
fn bar_block(data: &PowerData, dev: &Device, number_size: f32, wide: bool) -> UiNode {
    let mut heading = vec![icon(dev.icon, 20), device_name(dev).with_flex_share(1.0)];
    let mut number = vec![data.percent_node(dev, number_size)];
    if dev.charging {
        number.push(bolt((number_size * 0.45).round()));
    }
    number.push(UiNode::Spacer);
    let status = data.status_node(dev, FONT_BODY_MIN_DIP);
    let mut lines = Vec::with_capacity(4);
    if wide {
        heading.push(status);
        lines.extend([row(6.0, heading), row(6.0, number)]);
    } else {
        lines.extend([row(6.0, heading), row(6.0, number), status]);
    }
    lines.push(data.bar(dev));
    column(0.0, lines)
}

/// 直向排列的大數字區塊，區塊之間留白相等。
fn stacked_blocks(card: Card, blocks: Vec<UiNode>) -> Card {
    let card = blocks
        .into_iter()
        .fold(card, |card, block| card.space(1.0).fixed(block));
    card.space(0.4)
}

/// 4×4 條列：兩三台為大數字與全寬電量條；四到六台每台兩行。
fn large_bars(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(6)];
    let card = Card::new(0.0).fixed(title(data, devices.len(), shown.len()));
    let number_size = match shown.len() {
        2 => 48.0,
        3 => 30.0,
        _ => return card.grow(column(0.0, roomy_rows(data, shown)), 1.0),
    };
    let blocks = shown.iter().map(|d| bar_block(data, d, number_size, true));
    stacked_blocks(card, blocks.collect())
}

/// 6×4 條列：兩三台同 4×4 但更寬；四台為 2×2 格；五到八台分兩欄。
fn xlarge_bars(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(8)];
    let card = Card::new(0.0).fixed(title(data, devices.len(), shown.len()));
    let (columns, number_size) = match shown.len() {
        2 => (1, 56.0),
        3 => (1, 32.0),
        4 => (2, 40.0),
        _ => (2, 0.0),
    };
    let cell = |dev: &Device| {
        if number_size > 0.0 {
            bar_block(data, dev, number_size, columns == 1)
        } else {
            compact_block(data, dev)
        }
    };
    if columns == 1 {
        return stacked_blocks(card, shown.iter().map(cell).collect());
    }
    let rows = shown.chunks(columns).map(|pair| {
        let mut cells: Vec<UiNode> = pair.iter().map(|d| cell(d).with_flex_share(1.0)).collect();
        cells.resize_with(columns, || column(0.0, Vec::new()).with_flex_share(1.0));
        row(20.0, cells)
    });
    stacked_blocks(card, rows.collect())
}

/// 6×4 兩欄清單的一格：名稱、狀態與百分比、電量條。
fn compact_block(data: &PowerData, dev: &Device) -> UiNode {
    let status = data.status_node(dev, FONT_SECONDARY_MIN_DIP);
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

/// 4×4 圓環：上為圓環列（至多四個），下為每台一列的名稱與狀態（至多五列）。
///
/// 台數越少圓環越大、清單列越高，任何台數都用滿卡片高度。
fn large_rings(data: &PowerData, devices: &[Device]) -> Card {
    let ringed = &devices[..devices.len().min(4)];
    let listed = &devices[..devices.len().min(5)];
    let (ring, percent_size, row_extra) = match listed.len() {
        2 => (124.0, 22.0, 20.0),
        3 => (92.0, 20.0, 12.0),
        4 => (66.0, 17.0, 7.0),
        _ => (66.0, 15.0, 2.0),
    };
    // 圓環列放不下全部裝置時，清單補上百分比，每一台的電量才都看得到
    let with_percent = devices.len() > ringed.len();
    let level_dip = level_width(listed, 36.0);
    let rows: Vec<UiNode> = listed
        .iter()
        .map(|dev| {
            let mut children = vec![
                icon(dev.icon, 24),
                device_name(dev).with_flex_share(1.0),
                data.status_node(dev, FONT_SECONDARY_MIN_DIP),
            ];
            if with_percent {
                // 充電中已寫在狀態文字，不再加閃電圖示
                children.push(trailing(
                    data.percent_node(dev, FONT_BODY_MIN_DIP),
                    level_dip,
                ));
            }
            row(8.0, children)
        })
        .collect();
    #[allow(clippy::cast_precision_loss)]
    let list_extra = rows.len() as f32 * row_extra;
    Card::new(CARD_GAP_TIGHT_DIP)
        .fixed(title(data, devices.len(), listed.len()))
        .space(8.0)
        .rings(icon_rings(data, ringed, 12.0), ring)
        .fixed(percent_grid(data, ringed, 12.0, percent_size, 304.0))
        .space(10.0)
        .grow(column(0.0, rows), list_extra)
}

/// 6×4 圓環：兩三台為一列大圓環；四台為 2×2 圓環配文字；五到八台為兩列圓環。
fn xlarge_rings(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(8)];
    let card = Card::new(2.0).fixed(title(data, devices.len(), shown.len()));
    match shown.len() {
        count @ (2 | 3) => {
            let gap = 16.0;
            let width = if count == 2 { 232.0 } else { 149.0 };
            card.space(10.0)
                .rings(icon_rings(data, shown, gap), 156.0)
                .space(4.0)
                .fixed(percent_grid(data, shown, gap, 26.0, 480.0))
                .fixed(caption_grids(data, shown, count, gap, width, 15.0))
                .space(10.0)
        }
        4 => shown.chunks(2).fold(card, |card, pair| {
            let tiles = pair.iter().map(|d| tile(data, d)).collect();
            card.space(6.0).grow(row(16.0, tiles), 64.0)
        }),
        count => {
            let columns = count.div_ceil(2);
            let (name_size, width) = if columns == 3 {
                (FONT_BODY_MIN_DIP, 152.0)
            } else {
                (FONT_SECONDARY_MIN_DIP, 111.0)
            };
            shown.chunks(columns).fold(card, |card, line| {
                let mut rings: Vec<UiNode> = line
                    .iter()
                    .map(|d| data.ring(d, &d.percent_text()).with_flex_share(1.0))
                    .collect();
                // 末列不足時以空欄補齊，圓環與下方文字的欄位才會對上
                rings.resize_with(columns, || column(0.0, Vec::new()).with_flex_share(1.0));
                card.space(4.0)
                    .rings(row(12.0, rings), 92.0)
                    .fixed(caption_grids(data, line, columns, 12.0, width, name_size))
            })
        }
    }
}

/// 6×4 四台時的一格：左側圓環，右側名稱與狀態。
fn tile(data: &PowerData, dev: &Device) -> UiNode {
    let mut info: Vec<UiNode> = wrap_name(&dev.name, FONT_BODY_MIN_DIP, 116.0)
        .into_iter()
        .map(|line| label(line, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary))
        .collect();
    let mut status: Vec<UiNode> = data
        .status_lines(dev)
        .into_iter()
        .map(|line| label(line, FONT_SECONDARY_MIN_DIP, 500, data.status_color(dev)))
        .collect();
    if dev.charging {
        status.insert(0, bolt(FONT_SECONDARY_MIN_DIP));
        status.push(UiNode::Spacer);
        status = vec![row(3.0, status)];
    }
    info.extend(status);
    column(
        0.0,
        vec![row(
            12.0,
            vec![
                data.ring(dev, &dev.percent_text()).with_width(104.0),
                column(2.0, info).with_flex_share(1.0),
            ],
        )],
    )
    .with_flex_share(1.0)
}
