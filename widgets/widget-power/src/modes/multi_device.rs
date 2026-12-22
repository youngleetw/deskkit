//! 多裝置總覽：所有尺寸都是電量低者優先；放不下的台數寫在標題列右側。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_GAP_TIGHT_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode,
    WidgetSize,
};

use super::single_device::{Style as DeviceStyle, device_card};
use crate::shared::{
    Card, Device, Notice, PowerData, TITLE, bolt, column, header, icon, label, parse_bool, row,
    wrap_name,
};

/// 2×2 與 4×2 的排法。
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
        [] if data.is_loading() => Notice::loading().card(size),
        [] if !settings.include_host && !settings.show_wireless => Notice {
            icon: "battery",
            headline: "沒有選擇裝置".to_string(),
            details: &["請在設定中開啟", "要顯示的裝置"],
        }
        .card(size),
        [] => Notice::no_devices().card(size),
        [only] => {
            let style = match settings.style {
                Style::Bars if size == WidgetSize::Medium4x2 => DeviceStyle::Bar,
                _ => DeviceStyle::Ring,
            };
            device_card(data, only, style, size)
        }
        all => match (size, settings.style) {
            (WidgetSize::Small2x2, Style::Bars) => small_list(data, all),
            (WidgetSize::Small2x2, Style::Rings) => small_rings(data, all),
            (WidgetSize::Medium4x2, Style::Bars) => medium_list(data, all),
            (WidgetSize::Medium4x2, Style::Rings) => medium_rings(data, all),
            (WidgetSize::Large4x4, _) => large(data, all),
            (WidgetSize::XLarge6x4, _) => xlarge(data, all),
        },
    }
}

/// 標題列；有放不下的裝置時右側寫明台數。
fn title(total: usize, shown: usize) -> UiNode {
    let hidden = total.saturating_sub(shown);
    header(
        TITLE,
        (hidden > 0).then(|| {
            label(
                format!("另有 {hidden} 台"),
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Tertiary,
            )
        }),
    )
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
fn centered_percent(data: &PowerData, dev: &Device, size: f32) -> UiNode {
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
            .map(|d| data.ring(d, format!("[{}]", d.icon)).with_flex_share(1.0))
            .collect(),
    )
}

fn percent_grid(data: &PowerData, devices: &[Device], gap: f32, size: f32) -> UiNode {
    let cells = devices.iter().map(|d| centered_percent(data, d, size));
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
            lines.push(label(
                format!("[center]{}", data.status(dev)),
                FONT_SECONDARY_MIN_DIP,
                400,
                data.status_color(dev),
            ));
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

/// 靠右對齊的百分比欄，充電中在百分比左側加閃電圖示。
fn percent_column(data: &PowerData, dev: &Device, size: f32, width_dip: f32) -> UiNode {
    let mut children = vec![UiNode::Spacer];
    if dev.charging {
        children.push(bolt(FONT_SECONDARY_MIN_DIP));
    }
    children.push(data.percent_node(dev, size));
    row(2.0, children).with_width(width_dip)
}

/// 2×2 條列：電量最低的兩台；名稱獨佔完整寬度，較長的排成兩行。
fn small_list(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(2)];
    let names: Vec<Vec<String>> = shown
        .iter()
        .map(|d| wrap_name(&d.name, FONT_SECONDARY_MIN_DIP, 128.0))
        .collect();
    // 兩台都要兩行時，百分比縮小一級才放得下
    let percent_size = if names.iter().all(|lines| lines.len() > 1) {
        15.0
    } else {
        17.0
    };
    let mut card = Card::new(0.0).fixed(title(devices.len(), shown.len()));
    for (dev, name) in shown.iter().zip(names) {
        let mut top = vec![icon(dev.icon, 20), data.percent_node(dev, percent_size)];
        if dev.charging {
            top.push(bolt(FONT_BODY_MIN_DIP));
        }
        top.push(UiNode::Spacer);
        let mut lines = vec![row(6.0, top)];
        lines.extend(
            name.into_iter()
                .map(|line| label(line, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)),
        );
        card = card.space(1.0).fixed(column(0.0, lines));
    }
    card
}

/// 2×2 圓環：兩台時環下寫百分比；三台以上為 2×2 圓環格，不足四台以空軌道補齊。
fn small_rings(data: &PowerData, devices: &[Device]) -> Card {
    if devices.len() == 2 {
        let pair = devices
            .iter()
            .map(|d| data.ring(d, format!("[{}]", d.icon)).with_width(60.0))
            .collect();
        return Card::new(CARD_GAP_TIGHT_DIP)
            .fixed(title(2, 2))
            .space(1.0)
            .fixed(row(8.0, pair))
            .fixed(percent_grid(data, devices, 8.0, 15.0))
            .space(1.0);
    }
    let mut rings: Vec<UiNode> = devices
        .iter()
        .take(4)
        .map(|d| data.ring(d, format!("[{}]", d.icon)))
        .collect();
    rings.resize_with(4, || UiNode::RingGauge {
        label: String::new(),
        ratio: 0.0,
        value_text: String::new(),
        color: SemanticColor::Secondary,
    });
    let mut card = Card::new(0.0);
    while !rings.is_empty() {
        let next = rings.split_off(rings.len().min(2));
        let pair = rings.into_iter().map(|r| r.with_width(62.0)).collect();
        card = card.grow(row(4.0, pair), 1.0);
        rings = next;
    }
    card
}

/// 4×2 條列：至多四台；兩台時每台兩行並寫出狀態，三台以上一台一行。
fn medium_list(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(4)];
    let rows = if shown.len() == 2 {
        // 狀態欄兩列等寬，電量條才會一樣長
        let short = shown.iter().all(|d| data.status(d).chars().count() <= 4);
        let status_dip = if short { 52.0 } else { 108.0 };
        shown
            .iter()
            .map(|dev| medium_roomy_row(data, dev, status_dip))
            .collect()
    } else {
        shown.iter().map(|dev| medium_row(data, dev)).collect()
    };
    Card::new(CARD_GAP_TIGHT_DIP)
        .fixed(title(devices.len(), shown.len()))
        .grow(column(0.0, rows), 1.0)
}

/// 一行：圖示、名稱、電量條、百分比。
fn medium_row(data: &PowerData, dev: &Device) -> UiNode {
    row(
        6.0,
        vec![
            icon(dev.icon, 18),
            device_name(dev).with_flex_share(1.0),
            data.bar(dev).with_width(44.0),
            percent_column(data, dev, FONT_BODY_MIN_DIP, 52.0),
        ],
    )
}

/// 兩行：名稱與百分比、電量條與狀態。
fn medium_roomy_row(data: &PowerData, dev: &Device, status_dip: f32) -> UiNode {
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
        .fixed(title(devices.len(), shown.len()))
        .space(4.0)
        .rings(icon_rings(data, shown, 12.0), 72.0)
        .fixed(percent_grid(data, shown, 12.0, 15.0))
}

/// 4×4：上為圓環列（至多四個），下為每台一列的名稱與狀態（至多五列）。
///
/// 台數越少圓環越大、清單列越高，任何台數都用滿卡片高度。
fn large(data: &PowerData, devices: &[Device]) -> Card {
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
                children.push(trailing(data.percent_node(dev, FONT_BODY_MIN_DIP), 36.0));
            }
            row(8.0, children)
        })
        .collect();
    #[allow(clippy::cast_precision_loss)]
    let list_extra = rows.len() as f32 * row_extra;
    Card::new(CARD_GAP_TIGHT_DIP)
        .fixed(title(devices.len(), listed.len()))
        .space(8.0)
        .rings(icon_rings(data, ringed, 12.0), ring)
        .fixed(percent_grid(data, ringed, 12.0, percent_size))
        .space(10.0)
        .grow(column(0.0, rows), list_extra)
}

/// 6×4：兩三台為一列大圓環；四台為 2×2 圓環配文字；五到八台為兩列圓環。
fn xlarge(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(8)];
    let card = Card::new(2.0).fixed(title(devices.len(), shown.len()));
    match shown.len() {
        count @ (2 | 3) => {
            let gap = 16.0;
            let width = if count == 2 { 232.0 } else { 149.0 };
            card.space(10.0)
                .rings(icon_rings(data, shown, gap), 156.0)
                .space(4.0)
                .fixed(percent_grid(data, shown, gap, 26.0))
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
                    .map(|d| data.ring(d, d.percent_text()).with_flex_share(1.0))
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
    let status = data.status_node(dev, FONT_SECONDARY_MIN_DIP);
    let mut info: Vec<UiNode> = wrap_name(&dev.name, FONT_BODY_MIN_DIP, 116.0)
        .into_iter()
        .map(|line| label(line, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary))
        .collect();
    info.push(if dev.charging {
        row(
            3.0,
            vec![bolt(FONT_SECONDARY_MIN_DIP), status, UiNode::Spacer],
        )
    } else {
        status
    });
    column(
        0.0,
        vec![row(
            12.0,
            vec![
                data.ring(dev, dev.percent_text()).with_width(104.0),
                column(2.0, info).with_flex_share(1.0),
            ],
        )],
    )
    .with_flex_share(1.0)
}
