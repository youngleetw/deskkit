//! 單一裝置：一部裝置的電量為焦點，大尺寸附上該裝置的詳細資訊。

#![forbid(unsafe_code)]

use deskkit_sdk::host_options::DeviceChoice;
use deskkit_sdk::{FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize};

use super::large::{single_large, single_tall, single_xlarge};
use crate::shared::{
    Card, Device, MEDIUM_INFO_DIP, Notice, PowerData, SLIM_RING_DIP, beside_ring, bolt, column,
    duration_text, header, icon, label, refresh_header, row, text_width, with_bolt,
    wrap_name_anywhere,
};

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
#[derive(Debug)]
pub struct Settings {
    target: DeviceChoice,
    /// 舊版的設定：名稱包含這段文字的裝置，優先於 `target`
    keyword: String,
    style: Style,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            target: DeviceChoice::Lowest,
            keyword: String::new(),
            style: Style::default(),
        }
    }
}

impl Settings {
    /// 套用一個設定鍵；不屬於這個模式的鍵略過。
    pub fn apply(&mut self, key: &str, value: &str) {
        match key {
            "target_mode" => self.target = DeviceChoice::parse(value),
            "device_keyword" => self.keyword = value.trim().to_string(),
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

    /// 使用者選的裝置。
    fn choice(&self) -> DeviceChoice {
        if self.keyword.is_empty() {
            self.target.clone()
        } else {
            DeviceChoice::Matching(self.keyword.clone())
        }
    }

    /// 要顯示的裝置；指定的那一部不在時為 `None`，不改成別的裝置。
    fn resolve(&self, data: &PowerData) -> Option<Device> {
        match self.choice() {
            DeviceChoice::Lowest => data
                .wireless()
                .min_by_key(|d| (d.charging, d.percent))
                .or_else(|| data.host()),
            DeviceChoice::Host => data.host(),
            choice => {
                let devices: Vec<Device> = data.wireless().collect();
                let at = choice.position(devices.iter().map(|dev| dev.name.as_str()))?;
                devices.into_iter().nth(at)
            }
        }
    }

    /// 低電量時要通知的裝置：指定了哪一部就只看它；「電量最低的裝置」會換來換去，所以全部都看。
    pub fn watched(&self, data: &PowerData) -> Vec<Device> {
        if self.choice() == DeviceChoice::Lowest {
            return data.host().into_iter().chain(data.wireless()).collect();
        }
        self.resolve(data).into_iter().collect()
    }

    /// 找不到裝置時的說明。
    fn notice(&self, data: &PowerData) -> Notice {
        if data.is_loading() {
            return Notice::loading(data);
        }
        let choice = self.choice();
        match choice {
            DeviceChoice::Lowest => Notice::no_devices(),
            DeviceChoice::Host => Notice {
                headline: "未偵測到電池".to_string(),
                short: &["未偵測到", "電池"],
                details: &["這台電腦沒有內建電池"],
                title: None,
            },
            _ => Notice {
                headline: "這部裝置沒有連線".to_string(),
                short: &["這部裝置", "沒有連線"],
                details: &["確認裝置已開機並連線"],
                title: choice.name(),
            },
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
        (style, WidgetSize::Tall2x4) => single_tall(data, dev, style),
        (Style::Ring, WidgetSize::Small2x2) => Card::new(6.0)
            .fixed(small_ring_title(data, dev))
            .rings(ring_row(data, dev), 104.0),
        (Style::Ring, WidgetSize::Medium4x2) => {
            let title = wrapped_title(data, dev, MEDIUM_INFO_DIP);
            beside_ring(big_ring(data, dev, 29.0), title, medium_details(data, dev))
        }
        (style, WidgetSize::Large4x4) => single_large(data, dev, style),
        (style, WidgetSize::XLarge6x4) => single_xlarge(data, dev, style),
        (Style::Bar, WidgetSize::Small2x2) => bar_card(data, dev, false),
        (Style::Bar, WidgetSize::Medium4x2) => bar_card(data, dev, true),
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
    } else if let Some(age) = dev.age_text() {
        // 一行只放得下四個字多一點：不留空白
        lines.push(caption(age.replace(' ', ""), data.status_color(dev)));
    } else if data.is_low(dev) || dev.charging {
        lines.push(caption(data.state(dev), data.status_color(dev)));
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
    // 電量偏低的本機改寫還能用多久，舊讀數改寫時間：圖示已經看得出是哪一種裝置
    let (caption, color) = data.notice(dev).map_or_else(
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
            // 不放裝置圖示：名稱才完整，左緣也與電量條對齊；閃電放在電量條右邊
            let number = data.percent_node(dev, dev.percent_size(20.0, 52.0));
            let mut level = vec![data.bar(dev).with_flex_share(1.0)];
            if dev.charging {
                level.push(bolt(FONT_BODY_MIN_DIP));
            }
            card.fixed(row(6.0, vec![caption.with_flex_share(1.0), number]))
                .space(1.0)
                .fixed(row(4.0, level))
                .space(1.0)
        }
    }
}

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

/// 2×2 圓環的標題：充電中帶閃電圖示，本機電量偏低時第二行寫剩餘時間。
fn small_ring_title(data: &PowerData, dev: &Device) -> UiNode {
    // 名稱與閃電放不下同一行時，閃電改到第二行的「充電中」旁邊，名稱不必斷行
    let beside_name = text_width(&dev.name, FONT_BODY_MIN_DIP) <= SMALL_TITLE_DIP - 19.0;
    let badge = (dev.charging && beside_name).then(|| bolt(FONT_BODY_MIN_DIP));
    let title = small_title(data, dev, badge);
    let line = |text: String| label(text, FONT_SECONDARY_MIN_DIP, 500, data.status_color(dev));
    let second = if dev.charging && !beside_name {
        with_bolt(line(data.state(dev)), FONT_SECONDARY_MIN_DIP)
    } else if let Some(text) = data.notice(dev) {
        line(text)
    } else {
        return title;
    };
    column(0.0, vec![title, second])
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
            .fixed(match data.parts_row(dev) {
                Some(parts) => row(
                    12.0,
                    vec![
                        // 三個部位佔了右半邊，數字小一級才放得下「100%」與閃電
                        hero_number(data, dev, 40.0).with_flex_share(1.0),
                        parts.with_width(MEDIUM_INFO_DIP),
                    ],
                ),
                None => hero_number(data, dev, 48.0),
            })
            .space(1.0)
            .fixed(data.bar(dev));
    }
    // 寬度只有 128 DIP：不寫連線方式，狀態一段一行
    let status = if dev.host.is_some() {
        data.status_lines(dev)
    } else {
        vec![data.state(dev)]
    };
    let wrapped = wrap_name_anywhere(&dev.name, FONT_BODY_MIN_DIP, SMALL_TITLE_DIP).len() > 1;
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
        .fixed(hero_number(data, dev, dev.percent_size(number_size, 128.0)))
        .space(1.0)
        .fixed(column(0.0, status))
        .fixed(data.bar(dev))
}

/// 靠左的大數字，充電中在右側帶閃電圖示。
pub(super) fn hero_number(data: &PowerData, dev: &Device, size: f32) -> UiNode {
    let mut children = vec![data.percent_node(dev, size)];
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

pub(super) fn big_ring(data: &PowerData, dev: &Device, value_size: f32) -> UiNode {
    data.ring(dev, &dev.percent_text())
        .with_value_font_size(value_size)
}

/// 4×2 名稱下方的狀態與一行補充。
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
    if let Some(parts) = data.parts_row(dev) {
        lines.push(parts);
        return lines;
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
