//! 七種尺寸的版面：開關磚與滑桿的位置固定，不因狀態改變。

use deskkit_sdk::{
    CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, FlatNodeKind, FlatUiNode, SemanticColor, UiNode,
    WidgetSize,
};

use crate::state::{ITEMS, Item, Look, Panel};

/// 磚的圓角與內距 (DIP)。整塊可以點的範圍會往外多出左右 6、上下 3，內距讓它剛好留在磚裡。
const TILE_RADIUS: f32 = 14.0;
const TILE_PAD: f32 = 6.0;

/// 整張卡片。
pub fn card(size: WidgetSize, panel: &Panel) -> UiNode {
    let padding = if size.is_slim() {
        CARD_PADDING_SLIM_DIP
    } else {
        CARD_PADDING_DIP
    };
    let children = match size {
        WidgetSize::Narrow1x2 => {
            let pair = if panel.narrow_screen {
                [Item::Dark, Item::Hdr]
            } else {
                [Item::Wifi, Item::Bluetooth]
            };
            vec![
                small_tile(panel, pair[0], (52.0, 66.0)),
                space(8.0),
                small_tile(panel, pair[1], (52.0, 66.0)),
            ]
        }
        WidgetSize::Short2x1 => vec![
            UiNode::Spacer,
            row(4.0, ITEMS.map(|item| key(panel, item)).to_vec()),
            UiNode::Spacer,
        ],
        WidgetSize::Small2x2 => tiles_2x2(panel, (62.0, 62.0)),
        WidgetSize::Medium4x2 => vec![
            row(
                4.0,
                ITEMS
                    .map(|item| small_tile(panel, item, (73.0, 62.0)))
                    .to_vec(),
            ),
            UiNode::Spacer,
            row(
                8.0,
                vec![
                    column(4.0, brightness(panel, false)).with_width(148.0),
                    column(4.0, volume(panel, false)).with_width(148.0),
                ],
            ),
        ],
        WidgetSize::Tall2x4 => {
            let mut out = tiles_2x2(panel, (62.0, 62.0));
            out.push(UiNode::Spacer);
            out.extend(brightness(panel, false));
            out.push(UiNode::Spacer);
            out.extend(volume(panel, false));
            out.push(UiNode::Spacer);
            out.push(mute_key(panel));
            out
        }
        WidgetSize::Large4x4 => large(panel, true),
        WidgetSize::XLarge6x4 => vec![UiNode::HStack {
            gap: 12.0,
            padding: 0.0,
            children: vec![
                column(0.0, large(panel, false)).with_width(304.0),
                UiNode::Divider { vertical: true },
                side(panel).with_flex_share(1.0),
            ],
        }],
    };
    UiNode::VStack {
        gap: 0.0,
        padding,
        children,
    }
}

fn tiles_2x2(panel: &Panel, size: (f32, f32)) -> Vec<UiNode> {
    let line = |a, b| {
        row(
            4.0,
            vec![small_tile(panel, a, size), small_tile(panel, b, size)],
        )
    };
    vec![
        line(ITEMS[0], ITEMS[1]),
        space(4.0),
        line(ITEMS[2], ITEMS[3]),
    ]
}

/// 4×4 的內容，也是 6×4 的左欄。`with_screen`：最後一行寫螢幕的解析度。
fn large(panel: &Panel, with_screen: bool) -> Vec<UiNode> {
    let line = |a, b| row(8.0, vec![wide_tile(panel, a), wide_tile(panel, b)]);
    let mut out = vec![
        line(ITEMS[0], ITEMS[1]),
        space(8.0),
        line(ITEMS[2], ITEMS[3]),
        UiNode::Spacer,
    ];
    out.extend(brightness(panel, true));
    out.push(UiNode::Spacer);
    out.extend(volume(panel, true));
    out.push(UiNode::Spacer);
    let output = panel.output_name().unwrap_or("沒有輸出裝置");
    out.push(row(
        8.0,
        vec![
            column(
                1.0,
                vec![
                    text(output, 12.0, 500, SemanticColor::Secondary),
                    if with_screen {
                        text(&screen_line(panel), 11.5, 400, SemanticColor::Tertiary)
                    } else {
                        text("音訊輸出", 11.5, 400, SemanticColor::Tertiary)
                    },
                ],
            )
            .with_flex_share(1.0),
            mute_key(panel).with_width(76.0),
        ],
    ));
    out
}

/// 6×4 右欄：切換音訊輸出、螢幕與其他設定。
fn side(panel: &Panel) -> UiNode {
    let mut out = vec![heading("音訊輸出"), space(6.0)];
    if panel.outputs.is_empty() {
        out.push(text("沒有輸出裝置", 12.0, 400, SemanticColor::Tertiary));
    }
    for (at, output) in panel.outputs.iter().take(4).enumerate() {
        let (color, weight) = if output.current {
            (SemanticColor::Primary, 600)
        } else {
            (SemanticColor::Secondary, 400)
        };
        let mut cells = vec![text(&output.name, 13.0, weight, color).with_flex_share(1.0)];
        if output.current {
            cells.push(icon("check", "accent", 14));
        } else {
            cells.push(cover(format!("output:{at}")));
        }
        out.push(tall_row(30.0, cells));
    }
    out.push(settings_row("音效設定", "sound"));
    out.push(space(16.0));
    out.push(heading("顯示"));
    out.push(space(4.0));
    out.push(text(&screen_line(panel), 13.0, 500, SemanticColor::Primary));
    out.push(space(6.0));
    out.push(settings_row("顯示器設定", "display"));
    out.push(settings_row("色彩設定", "colors"));
    column(0.0, out)
}

/// 開啟 Windows 設定的一列。
fn settings_row(label: &str, page: &str) -> UiNode {
    tall_row(
        30.0,
        vec![
            text(label, 12.0, 500, SemanticColor::Secondary).with_flex_share(1.0),
            icon("open_out", "tertiary", 12),
            cover(format!("settings:{page}")),
        ],
    )
}

fn screen_line(panel: &Panel) -> String {
    panel.screen.map_or_else(
        || "讀不到螢幕資訊".to_string(),
        |(width, height, hertz)| {
            if hertz > 1 {
                format!("{width} × {height} · {hertz} Hz")
            } else {
                format!("{width} × {height}")
            }
        },
    )
}

/// 亮度：標籤與數值一行，下面是滑桿；沒有內建螢幕時改為開啟設定。
fn brightness(panel: &Panel, big: bool) -> Vec<UiNode> {
    let label = |value: UiNode| {
        row(
            6.0,
            vec![
                icon("brightness", "secondary", 14),
                name("亮度"),
                UiNode::Spacer,
                value,
            ],
        )
    };
    let Some(percent) = panel.brightness else {
        if !panel.known {
            return vec![label(number("—", big)), space(2.0), empty_track()];
        }
        return vec![
            row(
                6.0,
                vec![
                    icon("brightness", "secondary", 14),
                    name("亮度"),
                    UiNode::Spacer,
                    icon("open_out", "tertiary", 12),
                    cover("settings:display".to_string()),
                ],
            ),
            space(2.0),
            tall_row(
                26.0,
                vec![text(
                    "這台螢幕不能在這裡調整",
                    11.5,
                    400,
                    SemanticColor::Tertiary,
                )],
            ),
        ];
    };
    vec![
        label(number(&format!("{percent}%"), big)),
        space(2.0),
        slider("brightness_set", "亮度", percent, SemanticColor::Accent),
    ]
}

fn volume(panel: &Panel, big: bool) -> Vec<UiNode> {
    let (value, bar) = match panel.volume {
        None => ("—".to_string(), empty_track()),
        Some(volume) if volume.muted => (
            "靜音".to_string(),
            slider("volume_set", "音量", 0, SemanticColor::Tertiary),
        ),
        Some(volume) => (
            format!("{}%", volume.percent),
            slider("volume_set", "音量", volume.percent, SemanticColor::Accent),
        ),
    };
    let speaker = if panel.volume.is_some_and(|v| v.muted) {
        "speaker_mute"
    } else {
        "speaker"
    };
    vec![
        row(
            6.0,
            vec![
                icon(speaker, "secondary", 14),
                name("音量"),
                UiNode::Spacer,
                number(&value, big),
            ],
        ),
        space(2.0),
        bar,
    ]
}

fn mute_key(panel: &Panel) -> UiNode {
    let (label, icon) = match panel.volume {
        None => ("靜音", ":disabled"),
        Some(volume) if volume.muted => ("取消靜音", ""),
        Some(_) => ("靜音", ""),
    };
    UiNode::Button {
        action_id: "mute".to_string(),
        label: label.to_string(),
        icon: (!icon.is_empty()).then(|| icon.to_string()),
    }
    .with_size_hint(30.0)
}

/// 直排的磚：圖示與記號在上，名稱與狀態在下。
fn small_tile(panel: &Panel, item: Item, (width, height): (f32, f32)) -> UiNode {
    let look = panel.look(item);
    let mut children = vec![
        row(
            0.0,
            vec![tile_icon(item, look, 18), UiNode::Spacer, mark(item, look)],
        ),
        UiNode::Spacer,
        text(short_label(item, width), 12.0, 500, name_color(look)),
        text(&state_text(item, look), 11.5, 400, state_color(look)),
    ];
    children.extend(press(item, look));
    tile(look, width, height, column(0.0, children))
}

/// 橫排的磚：圖示左，名稱與狀態右。
fn wide_tile(panel: &Panel, item: Item) -> UiNode {
    let look = panel.look(item);
    let mut children = vec![
        space_wide(4.0),
        tile_icon(item, look, 20),
        column(
            1.0,
            vec![
                text(item.name(), 13.0, 600, name_color(look)),
                text(&state_text(item, look), 11.5, 400, state_color(look)),
            ],
        )
        .with_flex_share(1.0),
        mark(item, look),
    ];
    children.extend(press(item, look));
    tile(look, 148.0, 56.0, row(8.0, children))
}

/// 固定大小的磚：開啟時是強調色的底，其他是中性的底；內容四周留同樣的邊。
fn tile(look: Look, width: f32, height: f32, content: UiNode) -> UiNode {
    UiNode::VStack {
        gap: 0.0,
        padding: TILE_PAD,
        children: vec![
            panel_fill(
                if look.is_on() { "accent:solid" } else { "tray" },
                TILE_RADIUS,
            ),
            UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![
                    space_tall(height - 2.0 * TILE_PAD),
                    content.with_flex_share(1.0),
                ],
            },
        ],
    }
    .with_width(width)
}

/// 2×1 的圖示鍵：沒有文字，開啟時是強調色的鍵。
fn key(panel: &Panel, item: Item) -> UiNode {
    let look = panel.look(item);
    let action_id = action_of(item, look);
    let tone = match look {
        Look::Missing | Look::Unknown | Look::Waiting => ":disabled",
        _ if look.is_on() => ":primary",
        _ => "",
    };
    UiNode::Button {
        action_id: action_id.unwrap_or_else(|| format!("none:{}", item.id())),
        label: String::new(),
        icon: Some(format!("{}{tone}", item.icon())),
    }
    .with_size_hint(32.0)
    .with_width(32.0)
}

/// 按下時做什麼；沒有可做的事時為 `None`。
fn action_of(item: Item, look: Look) -> Option<String> {
    match look {
        Look::Unknown | Look::Waiting | Look::Missing => None,
        Look::Locked => Some(format!("settings:{}", item.page())),
        _ if item == Item::Dark => Some(format!("settings:{}", item.page())),
        _ => Some(format!("switch:{}", item.id())),
    }
}

fn press(item: Item, look: Look) -> Option<UiNode> {
    action_of(item, look).map(cover)
}

/// 磚右上角：要到 Windows 設定調整的是向外的箭頭。
fn mark(item: Item, look: Look) -> UiNode {
    if look == Look::Locked || (item == Item::Dark && !matches!(look, Look::Unknown)) {
        return icon("open_out", "tertiary", 12);
    }
    space_wide(0.0)
}

fn tile_icon(item: Item, look: Look, side: u16) -> UiNode {
    let tone = match look {
        _ if look.is_on() => "primary",
        Look::Off | Look::FailedOff | Look::Locked => "secondary",
        _ => "tertiary",
    };
    icon(item.icon(), tone, side)
}

/// 較窄的磚放不下四個字。
fn short_label(item: Item, width: f32) -> &'static str {
    if item == Item::Dark && width < 70.0 {
        "深色"
    } else {
        item.name()
    }
}

/// 狀態文字。
fn state_text(item: Item, look: Look) -> String {
    match look {
        Look::Unknown => "—",
        Look::On => "開啟",
        Look::Off => "關閉",
        Look::Waiting => "切換中…",
        Look::FailedOn | Look::FailedOff => "無法切換",
        Look::Locked => "到設定",
        Look::Missing if item == Item::Hdr => "不支援",
        Look::Missing => "沒有",
    }
    .to_string()
}

const fn name_color(look: Look) -> SemanticColor {
    match look {
        Look::Missing | Look::Unknown => SemanticColor::Tertiary,
        _ => SemanticColor::Primary,
    }
}

const fn state_color(look: Look) -> SemanticColor {
    match look {
        Look::FailedOff => SemanticColor::Warning,
        Look::Missing | Look::Unknown => SemanticColor::Tertiary,
        _ => SemanticColor::Secondary,
    }
}

fn slider(action_id: &str, label: &str, percent: u8, color: SemanticColor) -> UiNode {
    UiNode::Slider {
        action_id: action_id.to_string(),
        label: label.to_string(),
        ratio: f32::from(percent) / 100.0,
        color,
    }
}

/// 沒有數值可調：只有空的軌道，不把滑桿停在 0。
fn empty_track() -> UiNode {
    tall_row(
        26.0,
        vec![
            column(
                0.0,
                vec![UiNode::ProgressBar {
                    label: String::new(),
                    ratio: 0.0,
                    value_text: String::new(),
                    color: SemanticColor::Tertiary,
                }],
            )
            .with_flex_share(1.0),
        ],
    )
}

fn heading(content: &str) -> UiNode {
    text(content, 13.0, 600, SemanticColor::Secondary)
}

fn name(content: &str) -> UiNode {
    text(content, 12.0, 500, SemanticColor::Secondary)
}

fn number(content: &str, big: bool) -> UiNode {
    UiNode::Text {
        content: content.to_string(),
        size: if big { 15.0 } else { 12.0 },
        weight: 600,
        color: SemanticColor::Primary,
        tabular_nums: true,
        ellipsis: false,
    }
}

fn icon(name: &str, tone: &str, side: u16) -> UiNode {
    let plain = if tone.contains(':') { "" } else { ":plain" };
    UiNode::Image {
        asset_id: format!("icon:{name}:{tone}{plain}@{side}"),
        corner_radius: 0.0,
    }
}

fn panel_fill(tone: &str, corner_radius: f32) -> UiNode {
    UiNode::Image {
        asset_id: format!("panel:{tone}"),
        corner_radius,
    }
}

/// 整塊都可以點。
fn cover(action_id: String) -> UiNode {
    UiNode::Button {
        action_id,
        label: String::new(),
        icon: Some("circle:cover".to_string()),
    }
}

const fn column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

const fn row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 固定高度的一列。
fn tall_row(height: f32, mut children: Vec<UiNode>) -> UiNode {
    children.insert(0, space_tall(height));
    row(0.0, children)
}

/// 直欄中固定高度的空白。
const fn space(dip: f32) -> UiNode {
    UiNode::HStack {
        gap: 0.0,
        padding: dip * 0.5,
        children: Vec::new(),
    }
}

/// 把所在的一列撐到固定高度，不占寬度。
fn space_tall(dip: f32) -> UiNode {
    column(0.0, vec![space(dip)]).with_width(0.0)
}

fn space_wide(dip: f32) -> UiNode {
    row(0.0, Vec::new()).with_width(dip)
}

fn text(content: &str, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.to_string(),
        size,
        weight,
        color,
        tabular_nums: false,
        ellipsis: true,
    }
}

/// 扁平化之後的調整：每一列維持自己的高度，剩下的空間只給 `Spacer`；
/// 只有圖示的按鈕加上螢幕閱讀器的名稱與狀態，圖示與色底不念。
pub fn finish(size: WidgetSize, panel: &Panel, nodes: &mut [FlatUiNode]) {
    let root = nodes.first().map(|node| node.id);
    for node in nodes {
        match &node.kind {
            FlatNodeKind::HStack if size == WidgetSize::XLarge6x4 && node.parent == root => {
                node.style.flex_grow = 1.0;
            }
            FlatNodeKind::HStack | FlatNodeKind::VStack if !node.style.flex_basis_zero => {
                node.style.flex_grow = 0.0;
            }
            FlatNodeKind::Image { .. } => node.accessible_label = None,
            FlatNodeKind::Button { action_id, .. } => {
                if let Some(label) = spoken(panel, action_id) {
                    node.accessible_label = Some(label);
                }
            }
            _ => {}
        }
    }
}

fn spoken(panel: &Panel, action_id: &str) -> Option<String> {
    let (verb, rest) = action_id.split_once(':')?;
    match verb {
        "output" => panel
            .outputs
            .get(rest.parse::<usize>().ok()?)
            .map(|output| format!("改用 {}", output.name)),
        "settings" => Some(
            match rest {
                "colors" => "在 Windows 設定調整深色模式",
                "display" => "開啟 Windows 顯示器設定",
                "sound" => "開啟 Windows 音效設定",
                "wifi" => "開啟 Windows 的 Wi-Fi 設定",
                _ => "開啟 Windows 的藍牙設定",
            }
            .to_string(),
        ),
        _ => {
            let item = ITEMS.into_iter().find(|item| item.id() == rest)?;
            Some(format!(
                "{}，{}",
                item.name(),
                state_text(item, panel.look(item))
            ))
        }
    }
}
