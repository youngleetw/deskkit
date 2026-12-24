//! 多裝置總覽：所有尺寸都是電量低者優先；放不下的台數寫在標題列右側。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_GAP_TIGHT_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode,
    WidgetSize,
};

use super::large::{multi_large, multi_xlarge_bars, multi_xlarge_rings};
use super::single_device::{Style as DeviceStyle, device_card};
use crate::shared::{
    Card, Device, Notice, PowerData, SLIM_RING_DIP, TITLE, bolt, centered_icon, column, icon,
    label, parse_bool, row, text_width, with_bolt, wrap_name_anywhere,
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
    pub fn devices(&self, data: &PowerData) -> Vec<Device> {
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
            title: None,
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
            (WidgetSize::Large4x4, style) => multi_large(data, all, style == Style::Rings),
            (WidgetSize::XLarge6x4, Style::Bars) => multi_xlarge_bars(data, all),
            (WidgetSize::XLarge6x4, Style::Rings) => multi_xlarge_rings(data, all),
        },
    }
}

/// 標題列：有放不下的裝置時寫明台數，最右邊是更新按鈕；更新失敗等說明暫時取代台數。
pub(super) fn title(data: &PowerData, total: usize, shown: usize) -> UiNode {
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
        Card::new(0.0).fixed(title(data, devices.len(), shown.len())),
        blocks.collect(),
    )
}

/// 2×4 圓環：兩三台由上往下排，環下為電量與名稱；四台與 4×4 相同，上為圓環、下為名稱清單。
fn tall_rings(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(4)];
    let card = Card::new(0.0).fixed(title(data, devices.len(), shown.len()));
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
            .map(|d| data.ring(d, &format!("[{}]", d.icon)).with_width(60.0))
            .collect();
        card.space(6.0)
            .fixed(row(8.0, rings))
            .fixed(percent_grid(data, pair, 8.0, 15.0, 128.0))
    });
    let names = shown.iter().map(|dev| {
        let (text, color) = brief(data, dev);
        row(
            6.0,
            vec![
                icon(dev.icon, 18),
                label(text, FONT_SECONDARY_MIN_DIP, 500, color).with_flex_share(1.0),
            ],
        )
    });
    card.space(8.0).fixed(column(2.0, names.collect()))
}

/// 窄欄裡的一行說明：裝置名稱；電量偏低的本機改寫還能用多久，舊讀數改寫時間，圖示已經看得出是哪一種。
fn brief(data: &PowerData, dev: &Device) -> (String, SemanticColor) {
    data.notice(dev).map_or_else(
        || (dev.name.clone(), SemanticColor::Secondary),
        |text| (text, data.status_color(dev)),
    )
}

/// 2×2 條列：電量最低的兩台；名稱獨佔完整寬度，較長的排成兩行。
fn small_list(data: &PowerData, devices: &[Device]) -> Card {
    let shown = &devices[..devices.len().min(2)];
    let names: Vec<Vec<String>> = shown
        .iter()
        .map(|d| {
            if d.age_mins.is_some() || d.parts.is_some() {
                // 下一行要寫時間或左右耳與充電盒，名稱只有一行
                vec![d.name.clone()]
            } else {
                wrap_name_anywhere(&d.name, FONT_SECONDARY_MIN_DIP, 128.0)
            }
        })
        .collect();
    // 兩台的名稱（或名稱加剩餘時間）都要兩行時，百分比縮小一級才放得下
    let two_lines =
        |(dev, name): (&Device, &Vec<String>)| name.len() > 1 || second_line(data, dev).is_some();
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
            second_line(data, dev)
                .map(|(text, color)| label(text, FONT_SECONDARY_MIN_DIP, 500, color)),
        );
        card = card.space(1.0).fixed(column(0.0, lines));
    }
    card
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
        let level_dip = level_width(shown, 52.0);
        shown
            .iter()
            .map(|dev| medium_row(data, dev, level_dip))
            .collect()
    };
    Card::new(CARD_GAP_TIGHT_DIP)
        .fixed(title(data, devices.len(), shown.len()))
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
                || data.bar(dev).with_width(44.0),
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
        .fixed(title(data, devices.len(), shown.len()))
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

/// 6×4 四台時的一格：左側圓環，右側名稱與狀態。
pub(super) fn tile(data: &PowerData, dev: &Device) -> UiNode {
    let mut info: Vec<UiNode> = wrap_name_anywhere(&dev.name, FONT_BODY_MIN_DIP, 116.0)
        .into_iter()
        .map(|line| label(line, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary))
        .collect();
    let mut status: Vec<UiNode> = data
        .status_lines(dev)
        .into_iter()
        .map(|line| label(line, FONT_SECONDARY_MIN_DIP, 500, data.status_color(dev)))
        .collect();
    if dev.charging {
        status = status
            .into_iter()
            .map(|line| with_bolt(line, FONT_SECONDARY_MIN_DIP))
            .collect();
    }
    info.extend(status);
    info.extend(
        dev.parts_line(116.0)
            .map(|line| label(line, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)),
    );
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
