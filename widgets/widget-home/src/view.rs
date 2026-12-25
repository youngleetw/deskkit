//! 三種風格共用的版面元件：裝置磚、裝置列、標題、頁尾與空白畫面。

use deskkit_sdk::{
    CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, FlatNodeKind, FlatUiNode, SemanticColor, UiNode,
    WidgetSize,
};

use crate::model::{Device, Home, Link, Scene, Status, Waiting};

/// 格與格的間距。
pub const GAP: f32 = 5.0;
/// 標題。
const TITLE: &str = "家庭";

/// 畫面需要的全部資料。
#[derive(Clone, Copy)]
pub struct View<'a> {
    /// 尺寸
    pub size: WidgetSize,
    /// 宿主的狀態
    pub home: &'a Home,
    /// 還沒確認的變更
    pub waiting: &'a Waiting,
    /// 目前這一頁（從 0 開始，畫面會自己取餘數）
    pub page: usize,
    /// 正在重新整理
    pub refreshing: bool,
    /// 現在（UNIX ms）
    pub now_ms: u64,
    /// 本地時區
    pub offset_min: i32,
}

impl View<'_> {
    /// 內容區的寬度。
    pub fn width(&self) -> f32 {
        let pad = if matches!(self.size, WidgetSize::Narrow1x2 | WidgetSize::Short2x1) {
            CARD_PADDING_SLIM_DIP
        } else {
            CARD_PADDING_DIP
        };
        self.size.dip_dimensions().0 - 2.0 * pad
    }

    /// 沒有網路時全部停用，位置不變。
    pub fn is_offline(&self) -> bool {
        self.home.status == Status::NetworkOff
    }

    /// 這台裝置正在等結果。
    pub fn is_busy(&self, device: &Device) -> bool {
        device.busy || self.waiting.has(&device.id)
    }

    /// 裝置現在能不能操作。
    pub fn is_ready(&self, device: &Device) -> bool {
        !self.is_offline() && device.link == Link::Online && !self.is_busy(device)
    }
}

/// 一段文字；太長時省略。
pub fn label(text: impl Into<String>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: text.into(),
        size,
        weight,
        color,
        tabular_nums: false,
        ellipsis: true,
    }
}

/// 會變的數值：等寬數字。
pub fn value(text: impl Into<String>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: text.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis: true,
    }
}

/// 橫列。
pub fn row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 直欄。
pub fn column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 卡片的根直欄。
pub fn card(size: WidgetSize, gap: f32, children: Vec<UiNode>) -> UiNode {
    let padding = if matches!(size, WidgetSize::Narrow1x2 | WidgetSize::Short2x1) {
        CARD_PADDING_SLIM_DIP
    } else {
        CARD_PADDING_DIP
    };
    UiNode::VStack {
        gap,
        padding,
        children,
    }
}

/// 水平置中。
pub fn centered(node: UiNode) -> UiNode {
    row(0.0, vec![UiNode::Spacer, node, UiNode::Spacer])
}

/// 高度固定的空白。
pub fn blank(height: f32) -> UiNode {
    UiNode::VStack {
        gap: 0.0,
        padding: height / 2.0,
        children: Vec::new(),
    }
}

/// 沒有底色的圖示。
pub fn icon(name: &str, side: u16, tone: &str) -> UiNode {
    UiNode::Image {
        asset_id: format!("icon:{name}:{tone}:plain@{side}"),
        corner_radius: 0.0,
    }
}

/// 按鍵。
pub fn button(action: impl Into<String>, text: &str, icon: Option<&str>, height: f32) -> UiNode {
    UiNode::Button {
        action_id: action.into(),
        label: text.to_string(),
        icon: icon.map(str::to_string),
    }
    .with_size_hint(height)
}

/// 一格的底板；`action` 為 `None` 時不能點。
pub fn panel(action: Option<String>) -> UiNode {
    let icon = if action.is_some() {
        "panel:cover"
    } else {
        "panel_off:cover"
    };
    UiNode::Button {
        action_id: action.unwrap_or_default(),
        label: String::new(),
        icon: Some(icon.to_string()),
    }
}

/// 單行文字的估計寬度（DIP），略寬於實際。
pub fn text_width(text: &str, size: f32) -> f32 {
    let ems: f32 = text
        .chars()
        .map(|c| match c {
            '°' | '.' | ' ' | '·' | ':' => 0.36,
            '…' | '%' => 0.9,
            _ if c.is_ascii() => 0.6,
            _ => 1.0,
        })
        .sum();
    ems * size
}

/// 由長到短的幾種寫法裡，第一個放得下的。
fn fitting<'a>(texts: &[&'a str], width: f32, size: f32) -> &'a str {
    texts
        .iter()
        .find(|text| text_width(text, size) <= width)
        .or(texts.last())
        .copied()
        .unwrap_or_default()
}

/// 裝置目前的狀態，寫成放得進 `width` 的一句話。
pub fn status(view: &View, device: &Device, width: f32) -> (String, SemanticColor) {
    let pick = |texts: &[&str]| fitting(texts, width, 12.0).to_string();
    let quiet = SemanticColor::Tertiary;
    match device.link {
        Link::Offline => return (pick(&["離線"]), quiet),
        Link::Checking => return (pick(&["確認中…", "…"]), quiet),
        Link::TokenInvalid => {
            return (
                pick(&["需要重新加入", "重新加入", "失效"]),
                SemanticColor::Warning,
            );
        }
        Link::Online => {}
    }
    if view.is_busy(device) {
        let switching = view.waiting.of(&device.id, None).is_some();
        let words = if switching {
            "切換中…"
        } else {
            "設定中…"
        };
        return (pick(&[words, "…"]), quiet);
    }
    if !device.error.is_empty() {
        return (pick(&[&device.error, "失敗"]), SemanticColor::Warning);
    }
    let calm = SemanticColor::Secondary;
    match device.on {
        Some(true) => {
            let level = device.level().unwrap_or_default();
            let full = format!("開 · {level}");
            if level.is_empty() {
                ("開".to_string(), calm)
            } else {
                (pick(&[&full, &level, "開"]), calm)
            }
        }
        Some(false) => ("關".to_string(), calm),
        None => {
            let all: Vec<&str> = device.readings().map(|(_, text)| text).take(2).collect();
            let level = device.level().unwrap_or_default();
            match all.as_slice() {
                [] if level.is_empty() => (String::new(), calm),
                [] => (level, calm),
                [first, ..] => (pick(&[&all.join(" · "), first]), calm),
            }
        }
    }
}

/// 圖示的濃淡：開著或有讀數時清楚，關著、離線與等待時變淡。
pub fn tone(view: &View, device: &Device) -> &'static str {
    let lit = device.on != Some(false) && device.link == Link::Online && !view.is_offline();
    if lit && !view.is_busy(device) {
        "primary"
    } else {
        "tertiary"
    }
}

/// 點一格裝置要做的事；沒有開關、正在等結果或離線時不能點。
fn tap(view: &View, device: &Device) -> Option<String> {
    if view.is_offline() {
        return None;
    }
    if device.link == Link::TokenInvalid {
        return Some(format!("manage:{}", device.id));
    }
    (view.is_ready(device) && device.on.is_some()).then(|| format!("power:{}", device.id))
}

/// 裝置磚：上排圖示與狀態，下排名稱。
pub fn device_tile(view: &View, device: &Device, width: f32) -> UiNode {
    let (text, color) = status(view, device, width - 14.0 - 18.0 - 4.0);
    UiNode::VStack {
        gap: 1.0,
        padding: 7.0,
        children: vec![
            panel(tap(view, device)),
            row(
                4.0,
                vec![
                    icon(device.icon, 17, tone(view, device)),
                    UiNode::Spacer,
                    value(text, 12.0, 500, color),
                ],
            ),
            label(&device.name, 12.5, 500, name_color(view, device)),
        ],
    }
    .with_width(width)
}

fn name_color(view: &View, device: &Device) -> SemanticColor {
    if view.is_offline() || device.link == Link::Offline {
        SemanticColor::Secondary
    } else {
        SemanticColor::Primary
    }
}

/// 直式卡片的一列：圖示在左，名稱與狀態兩行，整列是一顆鍵。
pub fn device_strip(view: &View, device: &Device, width: f32) -> UiNode {
    let (text, color) = status(view, device, width - 16.0 - 20.0 - 8.0);
    UiNode::HStack {
        gap: 8.0,
        padding: 6.0,
        children: vec![
            panel(tap(view, device)),
            icon(device.icon, 20, tone(view, device)),
            column(
                0.0,
                vec![
                    label(&device.name, 13.0, 500, name_color(view, device)),
                    value(text, 12.0, 500, color),
                ],
            )
            .with_flex_share(1.0),
        ],
    }
}

/// 右欄的一列：名稱、狀態與開關，沒有底板。
pub fn device_line(view: &View, device: &Device, width: f32) -> UiNode {
    let (text, color) = status(view, device, width - 20.0 - 16.0 - 44.0);
    row(
        8.0,
        vec![
            icon(device.icon, 18, tone(view, device)),
            column(
                0.0,
                vec![
                    label(&device.name, 13.0, 500, name_color(view, device)),
                    value(text, 12.0, 500, color),
                ],
            )
            .with_flex_share(1.0),
            power_switch(view, device),
        ],
    )
}

/// 電源開關。等待時停在原來的位置並變淡，確認之後才移動；沒有開關的裝置留白。
pub fn power_switch(view: &View, device: &Device) -> UiNode {
    let Some(on) = device.on else {
        return blank(24.0).with_width(34.0);
    };
    let state = if on { "switch_on" } else { "switch_off" };
    let ready = view.is_ready(device);
    let icon = format!("{state}{}", if ready { "" } else { ":disabled" });
    button(format!("power:{}", device.id), "", Some(&icon), 28.0).with_width(34.0)
}

/// 標題右邊的摘要：網路與尋找中的狀態優先，其次是開著與離線的台數。
pub fn summary(view: &View, width: f32) -> (String, SemanticColor) {
    match view.home.status {
        Status::NetworkOff => {
            let text = fitting(&["沒有連上網路", "沒有網路"], width, 12.0);
            return (text.to_string(), SemanticColor::Warning);
        }
        Status::Scanning => {
            let text = fitting(&["尋找裝置中…", "尋找中…"], width, 12.0);
            return (text.to_string(), SemanticColor::Tertiary);
        }
        _ => {}
    }
    let count =
        |wanted: fn(&Device) -> bool| view.home.devices.iter().filter(|d| wanted(d)).count();
    let on = count(|d| d.on == Some(true) && d.link == Link::Online);
    let away = count(|d| d.link == Link::Offline);
    let opened = if on == 0 {
        "全部關閉".to_string()
    } else {
        format!("{on} 台開啟")
    };
    let full = if away == 0 {
        opened.clone()
    } else {
        format!("{opened} · {away} 台離線")
    };
    let text = fitting(&[&full, &opened], width, 12.0);
    (text.to_string(), SemanticColor::Secondary)
}

/// 標題列。
pub fn header(view: &View, width: f32) -> UiNode {
    let (text, color) = summary(view, width - 40.0);
    row(
        8.0,
        vec![
            label(TITLE, 13.0, 600, SemanticColor::Secondary),
            UiNode::Spacer,
            value(text, 12.0, 500, color),
        ],
    )
}

/// 小標。
pub fn caption(text: &str) -> UiNode {
    label(text, 12.0, 600, SemanticColor::Secondary)
}

/// 重新整理鍵。
pub fn refresh_button(view: &View) -> UiNode {
    let icon = if view.refreshing {
        "refresh:busy"
    } else {
        "refresh:quiet"
    };
    button("refresh", "", Some(icon), 24.0)
}

/// 換頁鍵：兩顆鍵的位置固定，中間是頁碼。
pub fn pager(page: usize, pages: usize) -> UiNode {
    row(
        2.0,
        vec![
            button(
                format!("page:{}", (page + pages - 1) % pages),
                "",
                Some("chevron_left:plain"),
                28.0,
            )
            .with_width(28.0),
            value(
                format!("[center]{}/{pages}", page + 1),
                12.0,
                500,
                SemanticColor::Secondary,
            )
            .with_width(28.0),
            button(
                format!("page:{}", (page + 1) % pages),
                "",
                Some("chevron_right:plain"),
                28.0,
            )
            .with_width(28.0),
        ],
    )
}

/// 場景膠囊：圖示與名稱。
pub fn scene_pill(view: &View, scene: &Scene, width: f32, height: f32) -> UiNode {
    let (text, disabled) = if view.waiting.scene.as_deref() == Some(scene.id.as_str()) {
        ("執行中…", true)
    } else {
        (scene.name.as_str(), view.is_offline())
    };
    let icon = format!("{}{}", scene.icon, if disabled { ":disabled" } else { "" });
    button(format!("scene:{}", scene.id), text, Some(&icon), height).with_width(width)
}

/// 沒有內容時的說明與一顆鍵。
pub fn empty(size: WidgetSize, symbol: &str, text: &str, action: &str, words: &str) -> UiNode {
    let add = |text: &str, height: f32| button(action, text, Some(":primary"), height);
    match size {
        WidgetSize::Narrow1x2 => card(
            size,
            0.0,
            vec![
                UiNode::Spacer,
                centered(icon(symbol, 26, "secondary")),
                UiNode::Spacer,
                add(words.get(..6).unwrap_or(words), 30.0),
            ],
        ),
        WidgetSize::Short2x1 => card(
            size,
            0.0,
            vec![
                UiNode::Spacer,
                row(
                    8.0,
                    vec![
                        icon(symbol, 24, "secondary"),
                        UiNode::Spacer,
                        add(words, 30.0),
                    ],
                ),
                UiNode::Spacer,
            ],
        ),
        _ => card(
            size,
            8.0,
            vec![
                UiNode::Spacer,
                centered(icon(symbol, 28, "secondary")),
                label(
                    format!("[center]{text}"),
                    13.0,
                    500,
                    SemanticColor::Secondary,
                ),
                UiNode::Spacer,
                centered(add(words, 30.0)),
            ],
        ),
    }
}

/// 攤平：每一列維持自己的高度，剩下的空間只給 `Spacer`；沒有文字的鍵加上朗讀名稱。
pub fn flatten(root: &UiNode, home: Option<&Home>) -> Vec<FlatUiNode> {
    let mut nodes = root.to_flat_nodes();
    for node in &mut nodes {
        if matches!(node.kind, FlatNodeKind::HStack | FlatNodeKind::VStack)
            && !node.style.flex_basis_zero
        {
            node.style.flex_grow = 0.0;
        }
        let FlatNodeKind::Button {
            action_id, label, ..
        } = &node.kind
        else {
            continue;
        };
        if label.is_empty() {
            node.accessible_label = spoken(action_id, home);
        }
    }
    nodes
}

/// 沒有文字的鍵念出來的名稱。
fn spoken(action: &str, home: Option<&Home>) -> Option<String> {
    let (verb, id) = action.split_once(':').unwrap_or((action, ""));
    Some(match verb {
        "refresh" => "重新整理".to_string(),
        "page" => format!("第 {} 頁", id.parse::<usize>().ok()? + 1),
        "power" => {
            let device = home?.device(id)?;
            let state = if device.on == Some(true) {
                "開"
            } else {
                "關"
            };
            format!("{}，{state}", device.name)
        }
        "manage" => format!("{}，需要重新加入", home?.device(id)?.name),
        "scene" => home?.scenes.iter().find(|s| s.id == id)?.name.clone(),
        _ => return None,
    })
}
