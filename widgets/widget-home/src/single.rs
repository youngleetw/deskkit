//! 單一裝置：主要數值、滑桿、選項與其他讀數。

use deskkit_sdk::time::LocalDateTime;
use deskkit_sdk::{SemanticColor, UiNode, WidgetSize};

use crate::model::{Control, ControlKind, Device, Link, Range};
use crate::overview;
use crate::view::{
    View, blank, button, caption, card, cells, column, device_line, device_tile, halves, icon,
    label, power_switch, refresh_button, row, status, text_width, tone, value,
};

/// 依尺寸排版。
pub fn build(view: &View, device: &Device) -> UiNode {
    match view.size {
        WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => overview::single(view, Some(device)),
        WidgetSize::Small2x2 => small(view, device),
        WidgetSize::Medium4x2 => medium(view, device),
        WidgetSize::Tall2x4 => tall(view, device),
        WidgetSize::Large4x4 => card(view.size, 0.0, large(view, device, view.width())),
        WidgetSize::XLarge6x4 => wide(view, device),
    }
}

/// 可以調整的控制項與它在清單裡的位置，順序由宿主決定。
fn adjustable(device: &Device) -> impl Iterator<Item = (usize, &Control)> {
    device.controls().iter().enumerate().filter(|(_, c)| {
        matches!(
            c.kind,
            ControlKind::Range(_) | ControlKind::Choice { .. } | ControlKind::Toggle(_)
        )
    })
}

/// 主要的控制項：第一個滑桿，沒有就第一組選項。
fn main_control(device: &Device) -> Option<(usize, &Control)> {
    let range = |c: &Control| matches!(c.kind, ControlKind::Range(_));
    let choice = |c: &Control| matches!(c.kind, ControlKind::Choice { .. });
    adjustable(device)
        .find(|(_, c)| range(c))
        .or_else(|| adjustable(device).find(|(_, c)| choice(c)))
}

/// 最大的那個數值與它的名稱。離線時不把舊的數值當成現在的。
fn hero(view: &View, device: &Device) -> (String, String) {
    match device.link {
        Link::Offline => {
            let seen = device.seen_ms.map_or_else(String::new, |at| {
                let then = LocalDateTime::from_unix_ms(at, view.offset_min);
                let now = LocalDateTime::from_unix_ms(view.now_ms, view.offset_min);
                if (then.month, then.day) == (now.month, now.day) {
                    format!("上次看到 {:02}:{:02}", then.hour, then.minute)
                } else {
                    format!("上次看到 {}/{}", then.month, then.day)
                }
            });
            return ("離線".to_string(), seen);
        }
        Link::Checking => return ("確認中…".to_string(), String::new()),
        Link::TokenInvalid => return ("失效".to_string(), "需要重新加入".to_string()),
        Link::Online => {}
    }
    if device.on == Some(false) {
        return ("關".to_string(), "電源".to_string());
    }
    if let Some((_, control)) = main_control(device) {
        if let Some(text) = control.text() {
            return (text, control.label.clone());
        }
    }
    if let Some((name, text)) = device.readings().next() {
        return (text.to_string(), name.to_string());
    }
    let power = match device.on {
        Some(true) => "開",
        _ => "在線",
    };
    (power.to_string(), "狀態".to_string())
}

/// 主要數值的一行字：放不下時縮小字級。
fn hero_text(text: &str, size: f32, width: f32) -> UiNode {
    let size = (width / text_width(text, 1.0)).floor().clamp(20.0, size);
    value(text, size, 500, SemanticColor::Primary)
}

/// 第二行的說明：等待、失敗與需要處理的狀態優先，其次是數值的名稱。
fn note(view: &View, device: &Device, name: &str, width: f32) -> UiNode {
    let troubled = view.is_busy(device) || device.ask || !device.error.is_empty();
    if view.is_offline() {
        return label("沒有連上網路", 12.0, 500, SemanticColor::Warning);
    }
    if device.link == Link::Online && troubled {
        let (text, color) = status(view, device, width);
        return label(text, 12.0, 500, color);
    }
    let color = if device.link == Link::TokenInvalid {
        SemanticColor::Warning
    } else {
        SemanticColor::Secondary
    };
    value(name, 12.0, 500, color)
}

/// 能不能調整：等待中的裝置仍可以拖滑桿，宿主只送最新的一筆。
fn can_adjust(view: &View, device: &Device) -> bool {
    !view.is_offline() && device.link == Link::Online
}

/// 滑桿；等待中時停在使用者放開的位置並變成灰色，確認之後才換回強調色。
fn slider(view: &View, device: &Device, at: usize, control: &Control, range: &Range) -> UiNode {
    let waiting = view.waiting.of(&device.id, Some(&control.key));
    let live = range.value.map_or(0.0, |v| range.ratio(v));
    if !can_adjust(view, device) {
        // 不能調整時只畫軌道，不留一顆拖不動的旋鈕
        return UiNode::ProgressBar {
            label: String::new(),
            ratio: live,
            value_text: String::new(),
            color: SemanticColor::Tertiary,
        };
    }
    let color = if waiting.is_some() || device.busy || device.on == Some(false) {
        SemanticColor::Tertiary
    } else {
        SemanticColor::Accent
    };
    let verb = if control.warmth { "warmth" } else { "range" };
    UiNode::Slider {
        action_id: format!("{verb}_{at}"),
        label: control.label.clone(),
        ratio: waiting.and_then(|p| p.ratio).unwrap_or(live),
        color,
    }
}

/// 目前的值；等待中時寫「60% → 80%」。
fn change_text(view: &View, device: &Device, control: &Control) -> String {
    let now = control.text().unwrap_or_else(|| "--".to_string());
    match view.waiting.of(&device.id, Some(&control.key)) {
        Some(change) if change.target != now => format!("{now} → {}", change.target),
        _ => now,
    }
}

/// 一組選項：放得下時每個選項一顆膠囊，放不下時用左右鍵切換。
fn options(view: &View, device: &Device, at: usize, control: &Control, width: f32) -> UiNode {
    let ControlKind::Choice {
        value: now,
        options,
    } = &control.kind
    else {
        return blank(0.0);
    };
    let ready = can_adjust(view, device);
    let gap = 5.0;
    #[allow(clippy::cast_precision_loss)] // 最多 16 個選項
    let count = options.len() as f32;
    let each = (width - gap * (count - 1.0)) / count;
    let fits = options
        .iter()
        .all(|(_, name)| text_width(name, 12.0) + 14.0 <= each);
    if fits {
        let keys = options.iter().enumerate().map(|(n, (v, name))| {
            let icon = match (ready, now.as_deref() == Some(v.as_str())) {
                (false, _) => Some(":disabled"),
                (true, true) => Some(":primary"),
                (true, false) => None,
            };
            button(format!("choice_{at}_{n}"), name, icon, 28.0).with_width(each.floor())
        });
        return row(gap, keys.collect());
    }
    let current = options
        .iter()
        .position(|(v, _)| now.as_deref() == Some(v.as_str()));
    let count = options.len();
    let step = |icon: &str, to: usize| {
        let icon = format!("{icon}{}", if ready { "" } else { ":disabled" });
        button(format!("choice_{at}_{to}"), "", Some(&icon), 28.0).with_width(32.0)
    };
    let (before, after) = current.map_or((count - 1, 0), |n| {
        ((n + count - 1) % count, (n + 1) % count)
    });
    // 等待中的變化寫在標題或說明，這裡一律是目前的選項
    let shown = control.text().unwrap_or_else(|| "--".to_string());
    row(
        4.0,
        vec![
            step("chevron_left", before),
            value(
                format!("[center]{shown}"),
                13.0,
                500,
                SemanticColor::Primary,
            )
            .with_width(width - 72.0),
            step("chevron_right", after),
        ],
    )
}

/// 控制項的一行標題：名稱在左，數值靠右。
fn control_head(view: &View, device: &Device, control: &Control, with_value: bool) -> UiNode {
    let mut children = vec![
        label(&control.label, 12.0, 500, SemanticColor::Secondary),
        UiNode::Spacer,
    ];
    if with_value {
        let color = if device.link == Link::Online {
            SemanticColor::Primary
        } else {
            SemanticColor::Tertiary
        };
        children.push(value(change_text(view, device, control), 12.5, 600, color));
    } else {
        // 留著那一行的高度，數值出現時其他內容不會移動
        children.push(value(" ", 12.5, 600, SemanticColor::Primary));
    }
    row(8.0, children)
}

/// 主要的控制項。
fn is_main(device: &Device, at: usize) -> bool {
    main_control(device).is_some_and(|(n, _)| n == at)
}

/// 大數值現在寫著這個控制項的值，不必再寫一次；關著與離線時大數值寫的是狀態。
fn is_in_hero(device: &Device, at: usize) -> bool {
    device.link == Link::Online && device.on != Some(false) && is_main(device, at)
}

/// 緊接在大數值下面的控制項清單：主要的那一個一定在最前面。
fn led_by_main(device: &Device) -> Vec<(usize, &Control)> {
    let mut list: Vec<_> = adjustable(device).collect();
    list.sort_by_key(|(at, _)| !is_main(device, *at));
    list
}

/// 接在大數值下面的一組控制：主要的那一個只畫滑桿或選項，名稱與值就在上面；
/// 不論開著或關著都一樣，按鍵才不會移動。
fn block_below_hero(
    view: &View,
    device: &Device,
    (at, control): (usize, &Control),
    width: f32,
) -> UiNode {
    match &control.kind {
        _ if !is_main(device, at) => block(view, device, (at, control), width),
        ControlKind::Range(range) => slider(view, device, at, control, range),
        _ => options(view, device, at, control, width),
    }
}

/// 一組控制：標題與下面的滑桿、選項或開關。
fn block(view: &View, device: &Device, (at, control): (usize, &Control), width: f32) -> UiNode {
    match &control.kind {
        ControlKind::Range(range) => column(
            0.0,
            vec![
                control_head(view, device, control, true),
                slider(view, device, at, control, range),
            ],
        ),
        ControlKind::Choice { .. } => {
            let waiting = view.waiting.of(&device.id, Some(&control.key)).is_some();
            column(
                4.0,
                vec![
                    control_head(view, device, control, waiting),
                    options(view, device, at, control, width),
                ],
            )
        }
        ControlKind::Toggle(on) => {
            let waiting = view.waiting.of(&device.id, Some(&control.key)).is_some();
            let name = if *on == Some(true) {
                "switch_on"
            } else {
                "switch_off"
            };
            let ready = can_adjust(view, device) && !waiting;
            let icon = format!("{name}:plain{}", if ready { "" } else { ":disabled" });
            row(
                8.0,
                vec![
                    label(&control.label, 12.0, 500, SemanticColor::Secondary),
                    UiNode::Spacer,
                    button(format!("toggle_{at}"), "", Some(&icon), 28.0).with_width(34.0),
                ],
            )
        }
        ControlKind::Action | ControlKind::Reading(_) => blank(0.0),
    }
}

/// 按一下就執行的動作鍵，最多 `most` 顆。
fn action_keys(view: &View, device: &Device, most: usize) -> Vec<UiNode> {
    let ready = view.is_ready(device);
    device
        .controls()
        .iter()
        .enumerate()
        .filter(|(_, c)| c.kind == ControlKind::Action)
        .take(most)
        .map(|(at, c)| {
            let icon = (!ready).then_some(":disabled");
            button(format!("run_{at}"), &c.label, icon, 30.0).with_flex_share(1.0)
        })
        .collect()
}

/// 需要重新加入的裝置：操作的位置換成一顆鍵。
fn rejoin(device: &Device) -> UiNode {
    button(
        format!("manage:{}", device.id),
        "重新加入…",
        Some(":primary"),
        30.0,
    )
}

/// 名稱與開關。
fn name_row(view: &View, device: &Device, size: f32) -> UiNode {
    row(
        6.0,
        vec![
            label(&device.name, size, 600, SemanticColor::Primary).with_flex_share(1.0),
            power_switch(view, device),
        ],
    )
}

fn small(view: &View, device: &Device) -> UiNode {
    let (big, name) = hero(view, device);
    let mut children = vec![
        name_row(view, device, 13.0),
        UiNode::Spacer,
        hero_text(&big, 32.0, view.width()),
        note(view, device, &name, view.width()),
        UiNode::Spacer,
    ];
    if device.link == Link::TokenInvalid {
        children.push(rejoin(device));
    } else if let Some((at, control)) = main_control(device) {
        children.push(match &control.kind {
            ControlKind::Range(range) => slider(view, device, at, control, range),
            _ => options(view, device, at, control, view.width()),
        });
    } else {
        let keys = action_keys(view, device, 1);
        if !keys.is_empty() {
            children.push(row(5.0, keys));
        }
    }
    card(view.size, 0.0, children)
}

/// 大數值旁邊的一組控制：大數值已經寫著的值只在等待中時寫出變化。
fn block_by_hero(
    view: &View,
    device: &Device,
    (at, control): (usize, &Control),
    width: f32,
) -> UiNode {
    match &control.kind {
        ControlKind::Range(range) if is_in_hero(device, at) => {
            let waiting = view.waiting.of(&device.id, Some(&control.key)).is_some();
            let head = control_head(view, device, control, waiting);
            column(0.0, vec![head, slider(view, device, at, control, range)])
        }
        _ => block(view, device, (at, control), width),
    }
}

fn medium(view: &View, device: &Device) -> UiNode {
    const LEFT: f32 = 122.0;
    const RIGHT: f32 = 162.0;
    let (big, name) = hero(view, device);
    let room = if device.room.is_empty() {
        " "
    } else {
        &device.room
    };
    let left = column(
        0.0,
        vec![
            label(&device.name, 13.0, 600, SemanticColor::Primary),
            label(room, 12.0, 500, SemanticColor::Secondary),
            UiNode::Spacer,
            hero_text(&big, 34.0, LEFT),
            note(view, device, &name, LEFT),
        ],
    )
    .with_width(LEFT);
    let mut right = Vec::new();
    if device.link == Link::TokenInvalid {
        right.push(row(0.0, vec![UiNode::Spacer, power_switch(view, device)]));
        right.push(UiNode::Spacer);
        right.push(rejoin(device));
    } else {
        // 開關在右上角，第一個讀數在它左邊
        let reading = device.readings().next();
        right.push(row(
            8.0,
            vec![
                value(
                    reading.map_or(String::new(), |(name, text)| format!("{name} {text}")),
                    12.0,
                    500,
                    SemanticColor::Secondary,
                )
                .with_flex_share(1.0),
                power_switch(view, device),
            ],
        ));
        right.push(UiNode::Spacer);
        let blocks: Vec<UiNode> = adjustable(device)
            .take(2)
            .map(|control| block_by_hero(view, device, control, RIGHT))
            .collect();
        let few = blocks.len() < 2;
        right.extend(blocks);
        if few {
            let keys = action_keys(view, device, 2);
            if !keys.is_empty() {
                right.push(blank(6.0));
                right.push(row(5.0, keys));
            }
        }
    }
    card(
        view.size,
        0.0,
        vec![row(20.0, vec![left, column(0.0, right).with_width(RIGHT)])],
    )
}

fn tall(view: &View, device: &Device) -> UiNode {
    let width = view.width();
    let (big, name) = hero(view, device);
    let mut children = vec![
        name_row(view, device, 13.0),
        blank(6.0),
        hero_text(&big, 38.0, width),
        note(view, device, &name, width),
        blank(4.0),
    ];
    if device.link == Link::TokenInvalid {
        children.push(UiNode::Spacer);
        children.push(rejoin(device));
        return card(view.size, 0.0, children);
    }
    let keys = action_keys(view, device, 2);
    // 名稱太長、兩顆並排放不下時改成上下兩顆，讀數讓出位置
    let long = device
        .controls()
        .iter()
        .filter(|c| c.kind == ControlKind::Action)
        .take(keys.len())
        .any(|c| text_width(&c.label, 12.0) + 14.0 > (width - 5.0) / 2.0);
    let stacked = long && keys.len() > 1;
    let blocks: Vec<UiNode> = led_by_main(device)
        .into_iter()
        .take(if keys.is_empty() { 3 } else { 2 })
        .map(|control| block_below_hero(view, device, control, width))
        .collect();
    let room = match blocks.len() {
        _ if stacked => 0,
        0 => 5,
        1 => 4,
        2 => 2,
        _ => 0,
    };
    for block in blocks {
        children.push(block);
        children.push(UiNode::Spacer);
    }
    for (name, text) in device.readings().take(room) {
        children.push(row(
            6.0,
            vec![
                label(name, 12.0, 500, SemanticColor::Secondary),
                UiNode::Spacer,
                value(text, 12.5, 600, SemanticColor::Primary),
            ],
        ));
        children.push(blank(4.0));
    }
    if children.last() != Some(&UiNode::Spacer) {
        children.push(UiNode::Spacer);
    }
    if stacked {
        let keys = keys.into_iter().map(|key| row(0.0, vec![key]));
        children.push(column(5.0, keys.collect()));
    } else if !keys.is_empty() {
        children.push(row(5.0, keys));
    }
    card(view.size, 0.0, children)
}

/// 其他裝置：同一個房間的在前。回傳清單與同一個房間的台數。
fn neighbours<'a>(view: &View<'a>, device: &Device) -> (Vec<&'a Device>, usize) {
    let others = view.home.devices.iter().filter(|d| d.id != device.id);
    let (mut list, rest): (Vec<_>, Vec<_>) = others.partition(|d| d.room == device.room);
    let near = list.len();
    list.extend(rest);
    (list, near)
}

/// 4×4 最下面的一排：三台其他裝置，點一下就能切換。
fn neighbour_row(view: &View, device: &Device) -> Vec<UiNode> {
    let (list, near) = neighbours(view, device);
    if list.is_empty() {
        return Vec::new();
    }
    let title = if near >= list.len().min(3) {
        "同一個房間"
    } else {
        "其他裝置"
    };
    let tiles = list.iter().take(3).map(|d| device_tile(view, d, 98.0));
    vec![caption(title), blank(6.0), cells(tiles.collect(), 3)]
}

/// 4×4 的內容，也是 6×4 的左欄：控制項越多，越少空間留給大數值。
fn large(view: &View, device: &Device, width: f32) -> Vec<UiNode> {
    let (big, name) = hero(view, device);
    let place = if device.room.is_empty() || device.link == Link::TokenInvalid {
        name.clone()
    } else {
        device.room.clone()
    };
    let mut children = vec![row(
        10.0,
        vec![
            icon(device.icon, 28, tone(view, device)),
            column(
                1.0,
                vec![
                    label(&device.name, 15.0, 600, SemanticColor::Primary),
                    note(view, device, &place, width - 90.0),
                ],
            )
            .with_flex_share(1.0),
            power_switch(view, device),
        ],
    )];
    if device.link == Link::TokenInvalid {
        children.extend([
            UiNode::Spacer,
            label(
                "[center]這台裝置的 Token 已經失效",
                13.0,
                500,
                SemanticColor::Secondary,
            ),
            UiNode::Spacer,
            rejoin(device),
        ]);
        return children;
    }
    let keys = action_keys(view, device, 3);
    let readings: Vec<(&str, &str)> = device.readings().take(3).collect();
    let most = 5 - usize::from(!keys.is_empty()) - usize::from(!readings.is_empty());
    let count = adjustable(device).take(most).count();
    let blocks: Vec<UiNode> = if count < 3 {
        let list = led_by_main(device).into_iter().take(most);
        list.map(|control| block_below_hero(view, device, control, width))
            .collect()
    } else {
        let list = adjustable(device).take(most);
        list.map(|control| block(view, device, control, width))
            .collect()
    };
    children.push(UiNode::Spacer);
    if count < 3 {
        children.push(row(
            8.0,
            vec![
                hero_text(&big, 40.0, width - 100.0),
                UiNode::Spacer,
                value(name, 12.0, 500, SemanticColor::Secondary),
            ],
        ));
        children.push(UiNode::Spacer);
    }
    for block in blocks {
        children.push(block);
        children.push(UiNode::Spacer);
    }
    // 控制項不多時，4×4 的最下面放其他裝置；6×4 的右欄已經有了
    if view.size == WidgetSize::Large4x4 && count <= 3 && readings.is_empty() && keys.is_empty() {
        children.extend(neighbour_row(view, device));
    }
    if !readings.is_empty() {
        let cells = readings.iter().map(|(name, text)| {
            column(
                1.0,
                vec![
                    value(*text, 15.0, 600, SemanticColor::Primary),
                    label(*name, 12.0, 500, SemanticColor::Secondary),
                ],
            )
            .with_flex_share(1.0)
        });
        children.push(row(8.0, cells.collect()));
    }
    if !keys.is_empty() {
        children.push(blank(8.0));
        children.push(row(6.0, keys));
    }
    children
}

/// 6×4：左邊是這台裝置，右邊是同一個房間與家裡其他的裝置。
fn wide(view: &View, device: &Device) -> UiNode {
    const LEFT: f32 = 289.0;
    const RIGHT: f32 = 166.0;
    const MOST: usize = 6;
    let (list, near) = neighbours(view, device);
    let title = if near > 0 {
        "同一個房間"
    } else {
        "其他裝置"
    };
    let mut right = vec![row(
        0.0,
        vec![caption(title), UiNode::Spacer, refresh_button(view)],
    )];
    for (at, other) in list.iter().take(MOST).enumerate() {
        if near > 0 && at == near {
            right.push(caption("其他房間"));
        }
        right.push(device_line(view, other, RIGHT));
    }
    if list.is_empty() {
        right.push(label("沒有其他裝置", 12.0, 500, SemanticColor::Tertiary));
    }
    right.push(UiNode::Spacer);
    halves(
        view.size,
        column(0.0, large(view, device, LEFT)).with_width(LEFT),
        column(6.0, right).with_width(RIGHT),
    )
}
