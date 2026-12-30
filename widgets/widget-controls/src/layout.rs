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
                20.0,
                vec![
                    column(0.0, brightness(panel)).with_width(142.0),
                    column(0.0, volume(panel)).with_width(142.0),
                ],
            ),
        ],
        WidgetSize::Tall2x4 => {
            let mut out = tiles_2x2(panel, (62.0, 62.0));
            out.push(UiNode::Spacer);
            out.extend(brightness(panel));
            out.push(UiNode::Spacer);
            out.extend(volume(panel));
            out.push(UiNode::Spacer);
            out.push(mute_key(panel));
            out
        }
        WidgetSize::Large4x4 => {
            let mut out = large(panel, 56.0, UiNode::Spacer);
            out.push(UiNode::Spacer);
            out.push(output_row(panel));
            out.push(screen_row(panel));
            out
        }
        WidgetSize::XLarge6x4 => vec![UiNode::HStack {
            gap: 12.0,
            padding: 0.0,
            children: vec![
                column(0.0, large(panel, 88.0, UiNode::Spacer)).with_width(304.0),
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

/// 四塊磚與兩條滑桿：4×4 的上半，也是 6×4 的左欄。`between` 是兩條滑桿的間距。
fn large(panel: &Panel, tile: f32, between: UiNode) -> Vec<UiNode> {
    let line = |a, b| {
        row(
            8.0,
            vec![wide_tile(panel, a, tile), wide_tile(panel, b, tile)],
        )
    };
    let mut out = vec![
        line(ITEMS[0], ITEMS[1]),
        space(8.0),
        line(ITEMS[2], ITEMS[3]),
        UiNode::Spacer,
    ];
    let bright = brightness_value(panel);
    out.push(value_row(Vec::new(), "亮度", bright.1));
    out.push(slider_row(
        round(28.0, icon("brightness", "secondary", 14), None),
        bright.0,
    ));
    out.push(between);
    let (bar, value) = volume_value(panel);
    out.push(value_row(Vec::new(), "音量", value));
    let tone = if panel.volume.is_none() {
        ":disabled"
    } else {
        ""
    };
    let mute = UiNode::Button {
        action_id: "mute".to_string(),
        label: String::new(),
        icon: Some(format!("{}{tone}", speaker(panel))),
    }
    .with_size_hint(28.0);
    out.push(slider_row(mute, bar));
    out
}

/// 圓形的中性底，圖示在正中間；有 `press` 時整個圓可以點。
fn round(side: f32, symbol: UiNode, press: Option<UiNode>) -> UiNode {
    /// 蓋住整塊的按鍵左右與上下會往外多出這些 (DIP)，先縮進才剛好是整個圓。
    const BLEED: (f32, f32) = (6.0, 3.0);
    let mut cells = vec![
        space_tall(side - 2.0 * BLEED.1),
        UiNode::Spacer,
        symbol,
        UiNode::Spacer,
    ];
    cells.extend(press);
    let inset = || space_wide(BLEED.0);
    column(
        0.0,
        vec![
            panel_fill("tray", side * 0.5),
            space(BLEED.1),
            row(
                0.0,
                vec![inset(), row(0.0, cells).with_flex_share(1.0), inset()],
            ),
            space(BLEED.1),
        ],
    )
    .with_width(side)
}

/// 滑桿左邊是 28 DIP 的圓底圖示或圓鍵。
fn slider_row(lead: UiNode, bar: UiNode) -> UiNode {
    let bar = column(0.0, vec![bar]).with_flex_share(1.0);
    tall_row(28.0, vec![row(10.0, vec![lead.with_width(28.0), bar])])
}

/// 4×4 底部：目前的輸出裝置，點了開啟音效設定。
fn output_row(panel: &Panel) -> UiNode {
    let current = panel.outputs.iter().find(|output| output.current);
    info_row(
        current.map_or("speaker", |output| output.icon),
        "輸出",
        current.map_or(no_output(panel), |output| &output.name),
        "sound",
    )
}

/// 清單是空的：真的沒有裝置，或還沒收到宿主的狀態。
const fn no_output(panel: &Panel) -> &'static str {
    if panel.known {
        "沒有輸出裝置"
    } else {
        "--"
    }
}

/// 4×4 底部：螢幕的解析度與更新率，點了開啟顯示器設定。
fn screen_row(panel: &Panel) -> UiNode {
    info_row("monitor", "螢幕", &screen_line(panel), "display")
}

fn info_row(symbol: &str, label: &str, value: &str, page: &str) -> UiNode {
    let cells = row(
        6.0,
        vec![
            icon(symbol, "secondary", 14),
            name(label),
            UiNode::Spacer,
            if value == "--" {
                unread()
            } else {
                text(value, 12.0, 500, SemanticColor::Primary)
            },
            icon("open_out", "tertiary", 12),
        ],
    );
    tall_row(26.0, vec![cells, cover(format!("settings:{page}"))])
}

/// 6×4 右欄最多列出幾台輸出裝置。
const SIDE_OUTPUTS: usize = 4;

/// 6×4 右欄：上面切換音訊輸出，螢幕貼齊下緣；每一列同高，由卡片高度平均分到。
fn side(panel: &Panel) -> UiNode {
    /// 扣掉兩個小標題、分隔線與間距後，留給各列的高度 (DIP)。
    const ROWS_DIP: f32 = 238.0;
    /// 裝置以外的列：音效設定、解析度、更新率、顯示器設定。
    const OTHER_ROWS: usize = 4;
    let lines = panel.outputs.len().clamp(1, SIDE_OUTPUTS) + OTHER_ROWS;
    let height = (ROWS_DIP / f32::from(u8::try_from(lines).unwrap_or(u8::MAX))).min(36.0);
    let mut out = vec![heading("音訊輸出"), space(6.0)];
    if panel.outputs.is_empty() {
        out.push(tall_row(
            height,
            vec![
                text(no_output(panel), 12.0, 400, SemanticColor::Secondary),
                UiNode::Spacer,
            ],
        ));
    }
    for (at, output) in panel.outputs.iter().take(SIDE_OUTPUTS).enumerate() {
        let weight = if output.current { 600 } else { 400 };
        let mut cells = vec![
            icon(output.icon, "secondary", 14),
            text(&output.name, 13.0, weight, SemanticColor::Primary).with_flex_share(1.0),
        ];
        if output.current {
            cells.push(icon("check", "accent", 14));
        }
        let mut line = vec![row(8.0, cells)];
        if !output.current {
            line.push(cover(format!("output:{at}")));
        }
        out.push(tall_row(height, line));
    }
    out.push(settings_row("音效設定", "sound", height));
    out.push(UiNode::Spacer);
    out.push(UiNode::Divider { vertical: false });
    out.push(space(8.0));
    out.push(heading("螢幕"));
    out.push(space(6.0));
    let (pixels, hertz) = screen_facts(panel);
    out.push(fact_row("解析度", pixels, height));
    out.push(fact_row("更新率", hertz, height));
    out.push(settings_row("顯示器設定", "display", height));
    column(0.0, out)
}

/// 說明在左、數值靠右的一列；讀不到時寫「--」。
fn fact_row(label: &str, value: Option<String>, height: f32) -> UiNode {
    let value = value.map_or_else(unread, |value| number(&value, SemanticColor::Primary));
    tall_row(
        height,
        vec![row(6.0, vec![name(label), UiNode::Spacer, value])],
    )
}

/// 開啟 Windows 設定的一列。
fn settings_row(label: &str, page: &str, height: f32) -> UiNode {
    tall_row(
        height,
        vec![
            text(label, 12.0, 500, SemanticColor::Secondary).with_flex_share(1.0),
            icon("open_out", "tertiary", 12),
            cover(format!("settings:{page}")),
        ],
    )
}

/// 螢幕的解析度與更新率；讀不到的為 `None`。
fn screen_facts(panel: &Panel) -> (Option<String>, Option<String>) {
    let Some((width, height, hertz)) = panel.screen else {
        return (None, None);
    };
    (
        Some(format!("{width} × {height}")),
        (hertz > 1).then(|| format!("{hertz} Hz")),
    )
}

fn screen_line(panel: &Panel) -> String {
    match screen_facts(panel) {
        (Some(pixels), Some(hertz)) => format!("{pixels} · {hertz}"),
        (Some(pixels), None) => pixels,
        _ => "--".to_string(),
    }
}

/// 滑桿上方的一行：圖示（大卡片畫在滑桿左邊，這裡不放）、名稱與數值。
fn value_row(lead: Vec<UiNode>, label: &str, value: UiNode) -> UiNode {
    let mut cells = lead;
    cells.extend([name(label), UiNode::Spacer, value]);
    row(6.0, cells)
}

/// 亮度的滑桿與數值；沒有內建螢幕時改為開啟設定。
fn brightness_value(panel: &Panel) -> (UiNode, UiNode) {
    match panel.brightness {
        Some(percent) => (
            slider("brightness_set", "亮度", percent, SemanticColor::Accent),
            number(&format!("{percent}%"), SemanticColor::Primary),
        ),
        None if !panel.known => (empty_track(), unread()),
        None => (
            tall_row(
                26.0,
                vec![
                    text("這台螢幕不能在這裡調整", 11.5, 400, SemanticColor::Tertiary),
                    UiNode::Spacer,
                    cover("settings:display".to_string()),
                ],
            ),
            icon("open_out", "tertiary", 12),
        ),
    }
}

/// 音量的滑桿與數值：靜音時仍停在原本的音量，只換成淡色。
fn volume_value(panel: &Panel) -> (UiNode, UiNode) {
    let Some(volume) = panel.volume else {
        return (empty_track(), unread());
    };
    let (bar, ink) = if volume.muted {
        (SemanticColor::Tertiary, SemanticColor::Secondary)
    } else {
        (SemanticColor::Accent, SemanticColor::Primary)
    };
    (
        slider("volume_set", "音量", volume.percent, bar),
        number(&format!("{}%", volume.percent), ink),
    )
}

fn speaker(panel: &Panel) -> &'static str {
    if panel.volume.is_some_and(|v| v.muted) {
        "speaker_mute"
    } else {
        "speaker"
    }
}

fn brightness(panel: &Panel) -> Vec<UiNode> {
    let (bar, value) = brightness_value(panel);
    let lead = vec![icon("brightness", "secondary", 14)];
    vec![value_row(lead, "亮度", value), space(2.0), bar]
}

/// 音量：喇叭與名稱可以點，切換靜音。
fn volume(panel: &Panel) -> Vec<UiNode> {
    let (bar, value) = volume_value(panel);
    let mut lead = vec![icon(speaker(panel), "secondary", 14), name("音量")];
    lead.extend(panel.volume.map(|_| cover("mute".to_string())));
    vec![
        row(6.0, vec![row(6.0, lead), UiNode::Spacer, value]),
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
        text(short_label(item, width), 12.0, 600, name_color(look)),
        text(
            &short_state(item, look, width),
            11.5,
            state_weight(item, look),
            state_color(item, look),
        ),
    ];
    children.extend(press(item, look));
    tile(filled(item, look), width, height, column(0.0, children))
}

/// 橫排的磚：圖示左，名稱與狀態右。
fn wide_tile(panel: &Panel, item: Item, height: f32) -> UiNode {
    let look = panel.look(item);
    let mut children = vec![
        space_wide(4.0),
        tile_icon(item, look, 20),
        column(
            1.0,
            vec![
                text(item.name(), 13.0, 600, name_color(look)),
                text(
                    &state_text(item, look),
                    11.5,
                    state_weight(item, look),
                    state_color(item, look),
                ),
            ],
        )
        .with_flex_share(1.0),
        mark(item, look),
    ];
    children.extend(press(item, look));
    tile(filled(item, look), 148.0, height, row(8.0, children))
}

/// 強調色的底只給按了會直接切換的項目；深色模式的磚是通往設定的捷徑，維持中性的底。
fn filled(item: Item, look: Look) -> bool {
    look.is_on() && item != Item::Dark
}

/// 底色維持中性的項目開啟時，改由圖示與狀態文字用強調色，才分得出開與關。
fn lit_ink(item: Item, look: Look) -> bool {
    look.is_on() && !filled(item, look)
}

/// 固定大小的磚：開啟時是強調色的底，其他是中性的底；內容四周留同樣的邊。
fn tile(filled: bool, width: f32, height: f32, content: UiNode) -> UiNode {
    UiNode::VStack {
        gap: 0.0,
        padding: TILE_PAD,
        children: vec![
            panel_fill(if filled { "accent:solid" } else { "tray" }, TILE_RADIUS),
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

/// 2×1 的圖示鍵：沒有文字，開啟時是強調色的鍵；切換失敗時下面有一小條警告色。
fn key(panel: &Panel, item: Item) -> UiNode {
    /// 鍵下方留給記號的高度 (DIP)；上方留一樣高，鍵才在卡片正中間。
    const MARK_ROOM: f32 = 10.0;
    let look = panel.look(item);
    let action_id = action_of(item, look);
    let tone = match look {
        Look::Missing | Look::Unknown | Look::Waiting => ":disabled",
        _ if filled(item, look) => ":primary",
        _ => "",
    };
    let button = if item == Item::Dark && matches!(look, Look::On | Look::Off) {
        // 一般的鍵只有一種圖示顏色，分不出開與關
        round(32.0, tile_icon(item, look, 18), action_id.map(cover))
    } else {
        UiNode::Button {
            action_id: action_id.unwrap_or_else(|| format!("none:{}", item.id())),
            label: String::new(),
            icon: Some(format!("{}{tone}", item.icon())),
        }
        .with_size_hint(32.0)
    };
    let mark = if look.failed() {
        // `[col]`：一小塊實心的顏色，高是字級的 1.25 倍
        let bar = text("[col]", 4.0, 400, SemanticColor::Warning).with_width(12.0);
        vec![space_tall(MARK_ROOM), UiNode::Spacer, bar, UiNode::Spacer]
    } else {
        vec![space_tall(MARK_ROOM)]
    };
    column(0.0, vec![space(MARK_ROOM), button, row(0.0, mark)]).with_width(32.0)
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

/// 磚右上角：要到 Windows 設定調整的是向外的箭頭，切換失敗是驚嘆號。
fn mark(item: Item, look: Look) -> UiNode {
    if look.failed() {
        return text("!", 12.0, 700, state_color(item, look)).with_width(8.0);
    }
    if look == Look::Locked || (item == Item::Dark && !matches!(look, Look::Unknown)) {
        return icon("open_out", "tertiary", 12);
    }
    space_wide(0.0)
}

fn tile_icon(item: Item, look: Look, side: u16) -> UiNode {
    let tone = match look {
        _ if lit_ink(item, look) => "accent",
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

/// 1×2 的磚只放得下三個字。
fn short_state(item: Item, look: Look, width: f32) -> String {
    match look {
        Look::Waiting if width < 60.0 => "切換中".to_string(),
        Look::FailedOn | Look::FailedOff if width < 60.0 => "失敗".to_string(),
        _ => state_text(item, look),
    }
}

/// 狀態文字。
fn state_text(item: Item, look: Look) -> String {
    match look {
        Look::Unknown => "--",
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

fn state_color(item: Item, look: Look) -> SemanticColor {
    match look {
        _ if lit_ink(item, look) => SemanticColor::Accent,
        Look::FailedOff => SemanticColor::Warning,
        // 藍底上的警告色看不清楚，用最亮的字
        Look::FailedOn => SemanticColor::Primary,
        Look::Missing | Look::Unknown => SemanticColor::Tertiary,
        _ => SemanticColor::Secondary,
    }
}

fn state_weight(item: Item, look: Look) -> u16 {
    if look.failed() || lit_ink(item, look) {
        600
    } else {
        400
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
                vec![
                    UiNode::Spacer,
                    UiNode::ProgressBar {
                        label: String::new(),
                        ratio: 0.0,
                        value_text: String::new(),
                        color: SemanticColor::Tertiary,
                    },
                    UiNode::Spacer,
                ],
            )
            .with_flex_share(1.0),
        ],
    )
}

fn heading(content: &str) -> UiNode {
    text(content, 13.0, 600, SemanticColor::Secondary)
}

fn name(content: &str) -> UiNode {
    text(content, 12.0, 600, SemanticColor::Secondary)
}

/// 還讀不到的數值。
fn unread() -> UiNode {
    text("--", 12.0, 600, SemanticColor::Secondary).with_width(14.0)
}

fn number(content: &str, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.to_string(),
        size: 12.0,
        weight: 600,
        color,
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

/// 固定高度的一列；裡面的橫列佔滿寬度。
fn tall_row(height: f32, mut children: Vec<UiNode>) -> UiNode {
    for child in &mut children {
        if matches!(child, UiNode::HStack { .. }) {
            let content = std::mem::replace(child, UiNode::Spacer);
            *child = content.with_flex_share(1.0);
        }
    }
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
                if action_id == "mute" {
                    let muted = panel.volume.is_some_and(|v| v.muted);
                    node.accessible_label =
                        Some(if muted { "取消靜音" } else { "靜音" }.to_string());
                } else if let Some(label) = spoken(panel, action_id) {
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
