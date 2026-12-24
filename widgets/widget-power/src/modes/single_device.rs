//! 單一裝置：一部裝置的電量為焦點，大尺寸附上該裝置的詳細資訊。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_GAP_TIGHT_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode,
    WidgetSize,
};

use crate::shared::{
    Card, Device, Notice, PowerData, SLIM_RING_DIP, bolt, column, duration_text, header, icon,
    label, number, refresh_header, row, wrap_name, wrap_name_anywhere,
};

/// 要追蹤的裝置。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Target {
    /// 未充電且電量最低的無線裝置，沒有時為本機
    #[default]
    AutoLowest,
    /// 本機電池
    Host,
    /// 第 n 台無線裝置（從 0 起算）
    Slot(usize),
}

/// 電量的呈現方式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Style {
    /// 圓環
    #[default]
    Ring,
    /// 大數字與進度條
    Bar,
}

/// 這個模式的設定。
#[derive(Debug, Default)]
pub struct Settings {
    target: Target,
    keyword: String,
    style: Style,
}

impl Settings {
    /// 套用一個設定鍵；不屬於這個模式的鍵略過。
    pub fn apply(&mut self, key: &str, value: &str) {
        match key {
            "target_mode" => {
                self.target = match value {
                    "host" => Target::Host,
                    "slot_1" => Target::Slot(0),
                    "slot_2" => Target::Slot(1),
                    "slot_3" => Target::Slot(2),
                    _ => Target::AutoLowest,
                };
            }
            "device_keyword" => self.keyword = value.to_string(),
            "single_device_display_style" => {
                self.style = if value == "horizontal_bar" {
                    Style::Bar
                } else {
                    Style::Ring
                };
            }
            _ => {}
        }
    }

    /// 名稱符合關鍵字的裝置優先；沒有關鍵字或找不到時依 `target_mode`。
    fn resolve(&self, data: &PowerData) -> Option<Device> {
        let keyword = self.keyword.to_lowercase();
        if !keyword.is_empty() {
            let named = data
                .wireless()
                .find(|d| d.name.to_lowercase().contains(&keyword));
            if named.is_some() {
                return named;
            }
        }
        match self.target {
            Target::AutoLowest => data
                .wireless()
                .min_by_key(|d| (d.charging, d.percent))
                .or_else(|| data.host()),
            Target::Host => data.host(),
            Target::Slot(index) => data.wireless().nth(index),
        }
    }

    /// 找不到裝置時的說明。
    fn notice(&self, data: &PowerData) -> Notice {
        if data.is_loading() {
            return Notice::loading(data);
        }
        let missing = |name: &str| Notice {
            headline: format!("找不到 {name}"),
            short: &["找不到", "這部裝置"],
            details: &["確認裝置已開機並連線"],
        };
        if !self.keyword.is_empty() {
            return missing(&self.keyword);
        }
        match self.target {
            Target::AutoLowest => Notice::no_devices(),
            Target::Host => Notice {
                headline: "未偵測到電池".to_string(),
                short: &["未偵測到", "電池"],
                details: &["這台電腦沒有內建電池"],
            },
            Target::Slot(index) => missing(&format!("第 {} 台裝置", index + 1)),
        }
    }
}

/// 單一裝置模式的卡面。
pub fn render(data: &PowerData, settings: &Settings, size: WidgetSize) -> Card {
    settings.resolve(data).map_or_else(
        || settings.notice(data).card(data, size),
        |dev| device_card(data, &dev, settings.style, size),
    )
}

/// 一部裝置的卡面（多裝置總覽只有一台時也用這一張）。
pub fn device_card(data: &PowerData, dev: &Device, style: Style, size: WidgetSize) -> Card {
    match (style, size) {
        (style, WidgetSize::Narrow1x2) => narrow_card(data, dev, style),
        (style, WidgetSize::Short2x1) => short_card(data, dev, style),
        (style, WidgetSize::Tall2x4) => tall_card(data, dev, style),
        (Style::Ring, WidgetSize::Small2x2) => Card::new(6.0)
            .fixed(small_ring_title(data, dev))
            .rings(ring_row(data, dev), 104.0),
        (Style::Ring, WidgetSize::Medium4x2) => Card::new(0.0).rings(
            beside_ring(data, dev, 128.0, 17.0, medium_details(data, dev)),
            128.0,
        ),
        (Style::Ring, WidgetSize::Large4x4) => {
            let facts = facts(data, dev);
            #[allow(clippy::cast_precision_loss)]
            let ring = 195.0 - 32.0 * (facts.len().saturating_sub(2) as f32);
            Card::new(CARD_GAP_TIGHT_DIP)
                .fixed(refresh_header(data, dev.name.clone()))
                .space(8.0)
                .rings(
                    row(0.0, vec![big_ring(data, dev, (ring * 0.23).round())]),
                    ring,
                )
                .space(12.0)
                .fixed(fact_list(facts, 6.0))
        }
        (Style::Ring, WidgetSize::XLarge6x4) => Card::new(0.0).rings(
            beside_ring(
                data,
                dev,
                232.0,
                22.0,
                vec![fact_list(facts(data, dev), 12.0)],
            ),
            304.0,
        ),
        (Style::Bar, WidgetSize::Small2x2) => bar_card(data, dev, false),
        (Style::Bar, WidgetSize::Medium4x2) => bar_card(data, dev, true),
        (Style::Bar, WidgetSize::Large4x4 | WidgetSize::XLarge6x4) => {
            let facts = facts(data, dev);
            // 本機最多四項，列距收緊才放得下
            let fact_gap = if facts.len() > 3 { 6.0 } else { 12.0 };
            Card::new(CARD_GAP_TIGHT_DIP)
                .fixed(refresh_header(data, dev.name.clone()))
                .space(12.0)
                .fixed(hero_number(dev, 72.0))
                .space(4.0)
                .fixed(data.bar(dev))
                .space(20.0)
                .fixed(fact_list(facts, fact_gap))
                .space(4.0)
        }
    }
}

/// 1×2：上為圓環（或圖示），下為電量與一行說明；一眼只看一部裝置的電量。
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
    } else if data.is_low(dev) || dev.charging {
        lines.push(caption(data.state(dev).to_string(), data.status_color(dev)));
    }
    let value = row(
        0.0,
        vec![
            UiNode::Spacer,
            data.percent_node(dev, dev.percent_size(20.0, SLIM_RING_DIP)),
            UiNode::Spacer,
        ],
    );
    let card = Card::slim(2.0);
    match style {
        Style::Ring => card
            .space(1.0)
            .fixed(row(
                0.0,
                vec![
                    data.ring(dev, &format!("[{}]", dev.icon))
                        .with_width(SLIM_RING_DIP),
                ],
            ))
            .space(1.0)
            .fixed(value)
            .fixed(column(0.0, lines))
            .space(1.0),
        Style::Bar => card
            .space(1.0)
            .fixed(row(
                0.0,
                vec![UiNode::Spacer, icon(dev.icon, 32), UiNode::Spacer],
            ))
            .space(1.0)
            .fixed(value)
            .fixed(column(0.0, lines))
            .space(1.0)
            .fixed(data.bar(dev)),
    }
}

/// 2×1：左為圓環，右為電量與名稱；大數字樣式改為名稱、電量與一條電量條。
fn short_card(data: &PowerData, dev: &Device, style: Style) -> Card {
    // 電量偏低的本機改寫還能用多久：圖示已經看得出是這台電腦
    let (caption, color) = data.low_remaining(dev).map_or_else(
        || (dev.name.clone(), SemanticColor::Secondary),
        |text| (text, data.status_color(dev)),
    );
    let caption = label(caption, FONT_SECONDARY_MIN_DIP, 500, color);
    let card = Card::slim(0.0).space(1.0);
    match style {
        Style::Ring => {
            let mut value = vec![data.percent_node(dev, dev.percent_size(22.0, 72.0))];
            if dev.charging {
                value.push(bolt(FONT_BODY_MIN_DIP));
            }
            value.push(UiNode::Spacer);
            card.fixed(row(
                10.0,
                vec![
                    data.ring(dev, &format!("[{}]", dev.icon))
                        .with_width(SLIM_RING_DIP),
                    column(0.0, vec![row(4.0, value), caption]).with_flex_share(1.0),
                ],
            ))
            .space(1.0)
        }
        Style::Bar => {
            let mut top = vec![icon(dev.icon, 20), caption.with_flex_share(1.0)];
            if dev.charging {
                top.push(bolt(FONT_SECONDARY_MIN_DIP));
            }
            top.push(data.percent_node(dev, dev.percent_size(17.0, 60.0)));
            card.fixed(row(6.0, top))
                .space(1.0)
                .fixed(data.bar(dev))
                .space(1.0)
        }
    }
}

/// 2×4：與 4×4 相同的內容排成窄欄。
fn tall_card(data: &PowerData, dev: &Device, style: Style) -> Card {
    let mut name = wrap_name_anywhere(&dev.name, FONT_BODY_MIN_DIP, 104.0).into_iter();
    let mut title = vec![refresh_header(data, name.next().unwrap_or_default())];
    title.extend(name.map(|line| header(line, None)));
    let mut facts = facts(data, dev);
    for (name, ..) in &mut facts {
        // 一列只有 128 DIP：名稱縮短，時間才完整
        if *name == REMAINING {
            *name = "剩餘";
        }
    }
    let hero = dev.percent_size(if dev.charging { 40.0 } else { 48.0 }, 128.0);
    let card = Card::new(CARD_GAP_TIGHT_DIP).fixed(column(0.0, title));
    match style {
        Style::Ring => card
            .space(10.0)
            .rings(row(0.0, vec![big_ring(data, dev, 30.0)]), 128.0)
            .space(12.0)
            .fixed(fact_list(facts, 4.0)),
        Style::Bar => card
            .space(16.0)
            .fixed(hero_number(dev, hero))
            .space(4.0)
            .fixed(data.bar(dev))
            .space(24.0)
            .fixed(fact_list(facts, 6.0)),
    }
}

/// 2×2 標題第一行扣掉更新按鈕後的寬度。
const SMALL_TITLE_DIP: f32 = 103.0;

/// 2×2 標題：較長的裝置名稱排成兩行，第一行最右邊是更新按鈕。
fn small_title(data: &PowerData, dev: &Device, badge: Option<UiNode>) -> UiNode {
    let width = if badge.is_some() {
        84.0
    } else {
        SMALL_TITLE_DIP
    };
    let mut lines = wrap_name(&dev.name, FONT_BODY_MIN_DIP, width).into_iter();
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

/// 2×2 圓環的標題：充電中帶閃電圖示，本機電量偏低時第二行寫剩餘時間。
fn small_ring_title(data: &PowerData, dev: &Device) -> UiNode {
    let title = small_title(data, dev, dev.charging.then(|| bolt(FONT_BODY_MIN_DIP)));
    match data.low_remaining(dev) {
        Some(text) => column(
            0.0,
            vec![
                title,
                label(text, FONT_SECONDARY_MIN_DIP, 500, data.status_color(dev)),
            ],
        ),
        None => title,
    }
}

/// 小尺寸的大數字卡面：標題、數字、狀態與進度條，進度條貼齊下緣內距。
fn bar_card(data: &PowerData, dev: &Device, wide: bool) -> Card {
    let card = Card::new(2.0);
    if wide {
        let status = data.status_node(dev, FONT_BODY_MIN_DIP);
        return card
            .fixed(row(
                6.0,
                vec![
                    label(
                        dev.name.clone(),
                        FONT_BODY_MIN_DIP,
                        600,
                        SemanticColor::Secondary,
                    )
                    .with_flex_share(1.0),
                    status,
                    data.refresh.button(),
                ],
            ))
            .space(1.0)
            .fixed(hero_number(dev, 48.0))
            .space(1.0)
            .fixed(data.bar(dev));
    }
    // 寬度只有 128 DIP：不寫連線方式，狀態一段一行
    let status = if dev.host.is_some() {
        data.status_lines(dev)
    } else {
        vec![data.state(dev).to_string()]
    };
    let wrapped = wrap_name(&dev.name, FONT_BODY_MIN_DIP, SMALL_TITLE_DIP).len() > 1;
    let number_size = if wrapped || status.len() > 1 {
        30.0
    } else {
        40.0
    };
    let status = status
        .into_iter()
        .map(|line| label(line, FONT_BODY_MIN_DIP, 500, data.status_color(dev)))
        .collect();
    card.fixed(small_title(data, dev, None))
        .space(1.0)
        .fixed(hero_number(dev, dev.percent_size(number_size, 128.0)))
        .space(1.0)
        .fixed(column(0.0, status))
        .fixed(data.bar(dev))
}

/// 靠左的大數字，充電中在右側帶閃電圖示。
fn hero_number(dev: &Device, size: f32) -> UiNode {
    let mut children = vec![number(dev.percent_text(), size, SemanticColor::Primary)];
    if dev.charging {
        children.push(bolt((size * 0.45).round()));
    }
    children.push(UiNode::Spacer);
    // 間距 4：2×2 充電到「100%」時，數字與閃電圖示仍完整放得下
    row(4.0, children)
}

fn ring_row(data: &PowerData, dev: &Device) -> UiNode {
    row(0.0, vec![data.ring(dev, &dev.percent_text())])
}

fn big_ring(data: &PowerData, dev: &Device, value_size: f32) -> UiNode {
    data.ring(dev, &dev.percent_text())
        .with_value_font_size(value_size)
}

/// 左側圓環、右側名稱與詳細資訊，整組垂直置中。
fn beside_ring(
    data: &PowerData,
    dev: &Device,
    ring_dip: f32,
    name_size: f32,
    details: Vec<UiNode>,
) -> UiNode {
    // 右欄寬：4×2 為 304 − 128 − 18，6×4 為 480 − 232 − 28
    let info_width = if ring_dip > 200.0 { 220.0 } else { 158.0 };
    // 更新按鈕接在名稱第一行的右邊
    let mut lines = wrap_name_anywhere(&dev.name, name_size, info_width - 22.0)
        .into_iter()
        .map(|line| label(line, name_size, 600, SemanticColor::Primary));
    let mut name = vec![row(
        6.0,
        vec![
            lines.next().unwrap_or(UiNode::Spacer).with_flex_share(1.0),
            data.refresh.button(),
        ],
    )];
    name.extend(lines);
    let mut info = vec![column(0.0, name)];
    info.extend(details);
    let gap = if ring_dip > 200.0 { 16.0 } else { 4.0 };
    row(
        if ring_dip > 200.0 { 28.0 } else { 18.0 },
        vec![
            big_ring(data, dev, (ring_dip * 0.23).round()).with_width(ring_dip),
            column(gap, info).with_flex_share(1.0),
        ],
    )
}

/// 4×2 名稱下方的狀態與一行補充。
fn medium_details(data: &PowerData, dev: &Device) -> Vec<UiNode> {
    let mut lines: Vec<UiNode> = data
        .status_lines(dev)
        .into_iter()
        .map(|line| label(line, FONT_BODY_MIN_DIP, 500, data.status_color(dev)))
        .collect();
    if dev.charging {
        lines.insert(0, bolt(FONT_BODY_MIN_DIP));
        lines.push(UiNode::Spacer);
        lines = vec![row(4.0, lines)];
    }
    let extra = dev.host.map_or_else(
        || Some(dev.kind.to_string()),
        |host| host.health_pct.map(|pct| format!("健康度 {pct}%")),
    );
    lines.extend(
        extra.map(|text| label(text, FONT_SECONDARY_MIN_DIP, 400, SemanticColor::Tertiary)),
    );
    lines
}

const REMAINING: &str = "剩餘時間";

/// 詳細資訊（名稱、內容、內容顏色）；系統沒有提供的項目不列出。
fn facts(data: &PowerData, dev: &Device) -> Vec<(&'static str, String, SemanticColor)> {
    let primary = SemanticColor::Primary;
    // 連線方式與剩餘時間在這裡各有一列，狀態列只寫狀態
    let state = data.state(dev);
    let state_color = if data.is_low(dev) {
        SemanticColor::Danger
    } else {
        primary
    };
    let mut list = vec![("狀態", state.to_string(), state_color)];
    if let Some(host) = dev.host {
        if let Some(mins) = host.remaining_mins.filter(|_| !dev.charging) {
            list.push((REMAINING, duration_text(mins), primary));
        }
        if let Some(pct) = host.health_pct {
            list.push(("電池健康度", format!("{pct}%"), primary));
        }
        if let Some(count) = host.cycle_count {
            list.push(("充電循環", format!("{count} 次"), primary));
        }
    } else {
        list.push(("類型", dev.kind.to_string(), primary));
        if data.show_protocol && !dev.protocol.is_empty() {
            list.push(("連線方式", dev.protocol.clone(), primary));
        }
    }
    list
}

/// 左名稱、右內容的資訊列，列與列之間以髮絲線分隔。
fn fact_list(facts: Vec<(&'static str, String, SemanticColor)>, gap: f32) -> UiNode {
    let mut children = Vec::with_capacity(facts.len() * 2);
    for (name, value, color) in facts {
        children.push(UiNode::divider());
        children.push(row(
            8.0,
            vec![
                label(name, FONT_BODY_MIN_DIP, 400, SemanticColor::Secondary),
                UiNode::Spacer,
                label(value, FONT_BODY_MIN_DIP, 500, color),
            ],
        ));
    }
    column(gap, children)
}
