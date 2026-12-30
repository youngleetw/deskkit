//! 單一裝置：主要數值、滑桿、選項與其他讀數。

use deskkit_sdk::time::LocalDateTime;
use deskkit_sdk::{SemanticColor, UiNode, WidgetSize};

use crate::model::{Control, ControlKind, Device, Link, Range};
use crate::overview;
use crate::view::{
    GAP, View, blank, button, caption, caption_with_refresh, card, cells, column, device_line,
    device_name, device_strip, device_tile, halves, icon, label, panel, power_switch,
    refresh_button, row, status, text_width, tone, value,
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
    let choice = |c: &Control| matches!(c.kind, ControlKind::Choice { .. });
    main_range(device).or_else(|| adjustable(device).find(|(_, c)| choice(c)))
}

/// 第一個滑桿。
fn main_range(device: &Device) -> Option<(usize, &Control)> {
    adjustable(device).find(|(_, c)| matches!(c.kind, ControlKind::Range(_)))
}

/// 大數值是哪一個控制項：滑桿優先；選項自己已經標出選了哪一個，有讀數時大數值讓給讀數。
fn hero_control(device: &Device) -> Option<(usize, &Control)> {
    main_range(device).or_else(|| {
        let bare = device.readings().next().is_none();
        main_control(device).filter(|_| bare)
    })
}

/// 大數值寫的是第一個讀數。
fn reads_first(device: &Device) -> bool {
    device.link == Link::Online
        && device.on != Some(false)
        && hero_control(device).is_none_or(|(_, c)| c.text().is_none())
}

/// 大數值沒有寫到的讀數。
fn other_readings(device: &Device) -> impl Iterator<Item = (&str, &str)> {
    device.readings().skip(usize::from(reads_first(device)))
}

/// 在線、只有讀數的裝置：每個讀數都是主角。
fn is_gauge(device: &Device) -> bool {
    device.link == Link::Online && device.is_sensor() && device.readings().next().is_some()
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
    if let Some((_, control)) = hero_control(device) {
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

/// 大數值就是這個控制項。
fn is_main(device: &Device, at: usize) -> bool {
    hero_control(device).is_some_and(|(n, _)| n == at)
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
    let name = device_name(view, device, view.width() - 40.0, size, false);
    row(
        6.0,
        vec![
            label(name, size, 600, SemanticColor::Primary).with_flex_share(1.0),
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

/// 一個大讀數，名稱在下面。
fn gauge(text: &str, name: &str, size: f32, width: f32) -> UiNode {
    column(
        0.0,
        vec![
            hero_text(text, size, width),
            label(name, 12.0, 500, SemanticColor::Secondary),
        ],
    )
}

/// 「名稱 …… 數值」一列。
fn reading_row((name, text): (&str, &str)) -> UiNode {
    row(
        6.0,
        vec![
            label(name, 12.0, 500, SemanticColor::Secondary),
            UiNode::Spacer,
            value(text, 12.5, 600, SemanticColor::Primary),
        ],
    )
}

/// 並排、一樣高的底板；高度依內容。
fn side_by_side(mut boards: Vec<UiNode>) -> UiNode {
    let gap = if boards.len() == 1 {
        // 只有兩欄以上的橫列會把每一欄拉到一樣高
        boards.push(column(0.0, Vec::new()).with_width(0.0));
        0.0
    } else {
        GAP
    };
    row(gap, boards)
}

/// 感測器的大卡片：一個讀數一塊底板；`fill` 時只有一排的底板撐滿剩下的高度，
/// 讀數在正中央；兩排以上靠上排列。
fn gauge_panels(device: &Device, columns: usize, width: f32, digits: f32, fill: bool) -> UiNode {
    let all: Vec<(&str, &str)> = device.readings().take(columns.max(2) * 2).collect();
    let fill = fill && all.len() <= columns;
    #[allow(clippy::cast_precision_loss)] // 最多三欄
    let each = ((width - GAP * (columns as f32 - 1.0)) / columns as f32).floor();
    let rows = all.chunks(columns).map(|line| {
        let mut tiles: Vec<UiNode> = line
            .iter()
            .map(|(name, text)| {
                let reading = gauge(text, name, digits, each - 24.0);
                let children = if fill {
                    vec![panel(None), UiNode::Spacer, reading, UiNode::Spacer]
                } else {
                    vec![panel(None), reading]
                };
                UiNode::VStack {
                    gap: 0.0,
                    padding: if fill { 16.0 } else { 12.0 },
                    children,
                }
                .with_width(each)
            })
            .collect();
        while tiles.len() < columns {
            tiles.push(column(0.0, Vec::new()).with_width(each));
        }
        let line = side_by_side(tiles);
        if fill {
            line.with_flex_share(1.0)
        } else {
            line
        }
    });
    let panels = column(GAP, rows.collect());
    if fill {
        panels.with_flex_share(1.0)
    } else {
        panels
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
    let title = device_name(view, device, LEFT, 13.0, !device.room.is_empty());
    let mut left = vec![
        label(title, 13.0, 600, SemanticColor::Primary),
        label(room, 12.0, 500, SemanticColor::Secondary),
        UiNode::Spacer,
        hero_text(&big, 34.0, LEFT),
        note(view, device, &name, LEFT),
    ];
    let main = main_range(device).filter(|_| device.link != Link::TokenInvalid);
    if let Some((at, control)) = main {
        // 主要的滑桿緊接在它的數值下面，右欄留給其他控制項
        left.push(block_below_hero(view, device, (at, control), LEFT));
    }
    let left = column(0.0, left).with_width(LEFT);
    let mut right = Vec::new();
    if device.link == Link::TokenInvalid {
        right.push(row(0.0, vec![UiNode::Spacer, power_switch(view, device)]));
        right.push(UiNode::Spacer);
        right.push(rejoin(device));
    } else if is_gauge(device) {
        right.push(UiNode::Spacer);
        let rest: Vec<(&str, &str)> = other_readings(device).take(4).collect();
        if let [(name, text)] = rest.as_slice() {
            right.push(gauge(text, name, 34.0, RIGHT));
        } else {
            for reading in rest {
                right.push(blank(4.0));
                right.push(reading_row(reading));
            }
        }
    } else {
        // 開關在右上角，第一個讀數在它左邊
        let reading = other_readings(device).next();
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
            .filter(|(at, _)| main.is_none_or(|(n, _)| n != *at))
            .take(2)
            .map(|control| block(view, device, control, RIGHT))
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
        vec![row(20.0, vec![left, column(0.0, right).with_width(RIGHT)]).with_flex_share(1.0)],
    )
}

fn tall(view: &View, device: &Device) -> UiNode {
    let width = view.width();
    if is_gauge(device) {
        return tall_gauge(view, device);
    }
    let (big, name) = hero(view, device);
    let mut children = vec![
        name_row(view, device, 13.0),
        blank(6.0),
        hero_text(&big, 38.0, width),
        note(view, device, &name, width),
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
    let few = blocks.len() < 2 && keys.is_empty();
    let room = match blocks.len() {
        _ if stacked => 0,
        0 => 5,
        1 => 4,
        2 => 2,
        _ => 0,
    };
    // 大數值不是控制項時，下面的第一組控制和它分開
    let apart = led_by_main(device)
        .first()
        .is_some_and(|(at, _)| !is_main(device, *at));
    children.push(if apart { UiNode::Spacer } else { blank(4.0) });
    for block in blocks {
        children.push(block);
        children.push(UiNode::Spacer);
    }
    for reading in other_readings(device).take(room) {
        children.push(reading_row(reading));
        children.push(blank(4.0));
    }
    if few {
        // 只有一組控制的裝置：下面放其他裝置
        if children.last() != Some(&UiNode::Spacer) {
            children.push(UiNode::Spacer);
        }
        children.extend(neighbour_strips(view, device));
    } else if keys.is_empty() {
        // 最後一組貼齊下緣
        trim_end(&mut children);
    } else if children.last() != Some(&UiNode::Spacer) {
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

/// 去掉最後面的彈性空白。
fn trim_end(children: &mut Vec<UiNode>) {
    if children.last() == Some(&UiNode::Spacer) {
        children.pop();
    }
}

/// 2×4 的感測器：讀數由上而下，下面是其他裝置。
fn tall_gauge(view: &View, device: &Device) -> UiNode {
    let width = view.width();
    let mut children = vec![name_row(view, device, 13.0)];
    let more = neighbour_strips(view, device);
    let most = if more.is_empty() { 4 } else { 2 };
    for (name, text) in device.readings().take(most) {
        children.push(blank(8.0));
        children.push(gauge(text, name, 34.0, width));
    }
    children.push(UiNode::Spacer);
    children.extend(more);
    card(view.size, 0.0, children)
}

/// 2×4 最下面的兩台其他裝置。
fn neighbour_strips(view: &View, device: &Device) -> Vec<UiNode> {
    let (list, near) = neighbours(view, device);
    if list.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![caption(neighbour_title(&list, near, 2))];
    for other in list.iter().take(2) {
        lines.push(blank(4.0));
        lines.push(device_strip(view, other, view.width()));
    }
    lines
}

/// 其他裝置的小標：列出來的 `shown` 台都在同一個房間時寫明。
fn neighbour_title(list: &[&Device], near: usize, shown: usize) -> &'static str {
    if near >= list.len().min(shown) {
        "同一個房間"
    } else {
        "其他裝置"
    }
}

/// 其他裝置：同一個房間的在前。回傳清單與同一個房間的台數。
fn neighbours<'a>(view: &View<'a>, device: &Device) -> (Vec<&'a Device>, usize) {
    let others = view.home.devices.iter().filter(|d| d.id != device.id);
    let (mut list, rest): (Vec<_>, Vec<_>) = others.partition(|d| d.room == device.room);
    let near = list.len();
    list.extend(rest);
    (list, near)
}

/// 4×4 下方的 `lines` 排其他裝置，一排三台，點一下就能切換。
fn neighbour_rows(view: &View, device: &Device, lines: usize) -> Vec<UiNode> {
    let (list, near) = neighbours(view, device);
    if list.is_empty() {
        return Vec::new();
    }
    let most = lines * 3;
    let mut children = vec![caption(neighbour_title(&list, near, most))];
    for (at, line) in list[..list.len().min(most)].chunks(3).enumerate() {
        children.push(blank(if at == 0 { 6.0 } else { GAP }));
        let tiles = line.iter().map(|d| device_tile(view, d, 98.0, false));
        children.push(cells(tiles.collect(), 3));
    }
    children
}

/// 大卡片的第一列：圖示、名稱、房間與開關；`refresh` 時最右邊是重新整理鍵。
fn large_title(view: &View, device: &Device, name: &str, width: f32, refresh: bool) -> UiNode {
    let grouped = !device.room.is_empty() && device.link != Link::TokenInvalid;
    let place = if grouped { &device.room } else { name };
    let inner = width - if refresh { 116.0 } else { 82.0 };
    let title = device_name(view, device, inner, 15.0, grouped);
    let mut children = vec![
        icon(device.icon, 28, tone(view, device)),
        column(
            1.0,
            vec![
                label(title, 15.0, 600, SemanticColor::Primary),
                note(view, device, place, inner),
            ],
        )
        .with_flex_share(1.0),
        power_switch(view, device),
    ];
    if refresh {
        children.push(refresh_button(view));
    }
    row(10.0, children)
}

/// 4×4 感測器的標題以下：讀數的底板與其他裝置。
fn gauge_body(view: &View, device: &Device, width: f32, more: Vec<UiNode>) -> Vec<UiNode> {
    let mut children = Vec::with_capacity(more.len() + 4);
    let columns = device.readings().count().min(2);
    children.push(blank(10.0));
    if more.is_empty() && view.size == WidgetSize::Large4x4 {
        // 只有這一台：底板撐滿卡片
        children.push(gauge_panels(device, columns, width, 36.0, true));
        return children;
    }
    // 兩排底板再加其他裝置時數字小一級，四個讀數才放得下
    let crowded = device.readings().count() > 2 && !more.is_empty();
    let digits = if crowded { 26.0 } else { 34.0 };
    children.push(gauge_panels(device, columns, width, digits, false));
    if !more.is_empty() {
        children.push(blank(14.0));
        children.extend(more);
    }
    children.push(UiNode::Spacer);
    children
}

/// 4×4 的內容，也是 6×4 的左欄：控制項越多，越少空間留給大數值。
fn large(view: &View, device: &Device, width: f32) -> Vec<UiNode> {
    let (big, name) = hero(view, device);
    let mut children = vec![large_title(view, device, &name, width, false)];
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
    // 6×4 的右欄已經有其他裝置了
    let more = if view.size == WidgetSize::Large4x4 {
        // 感測器沒有控制項，只有一排讀數時多放一排其他裝置
        let roomy = is_gauge(device) && device.readings().count() <= 2;
        neighbour_rows(view, device, 1 + usize::from(roomy))
    } else {
        Vec::new()
    };
    if is_gauge(device) {
        children.extend(gauge_body(view, device, width, more));
        return children;
    }
    let keys = action_keys(view, device, 3);
    // 三組以上的控制時沒有大數值，讀數全部列在下面
    let with_hero = |most: usize| adjustable(device).take(most).count() < 3;
    let skipped = usize::from(reads_first(device) && with_hero(5));
    let readings: Vec<(&str, &str)> = device.readings().skip(skipped).take(3).collect();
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
            vec![column(
                0.0,
                vec![
                    hero_text(&big, 40.0, width),
                    value(name, 12.0, 500, SemanticColor::Secondary),
                ],
            )],
        ));
        children.push(UiNode::Spacer);
    }
    for block in blocks {
        children.push(block);
        children.push(UiNode::Spacer);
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
    // 標題、大數值、每組控制、讀數與動作鍵大約的高度；放得下時最下面放其他裝置
    let height = |shown: bool, dip: u16| if shown { dip } else { 0 };
    let used = 38
        + height(count < 3, 62)
        + u16::try_from(count).unwrap_or(0) * 46
        + height(!readings.is_empty(), 36)
        + height(!keys.is_empty(), 38);
    if !keys.is_empty() {
        children.push(blank(8.0));
        children.push(row(6.0, keys));
    }
    if used <= 195 && !more.is_empty() {
        if children.last() != Some(&UiNode::Spacer) {
            children.push(UiNode::Spacer);
        }
        children.extend(more);
    }
    // 最後一組貼齊下緣
    trim_end(&mut children);
    children
}

/// 6×4、家裡只有這一台：不分出空的右欄，兩塊底板各放一半的內容。
fn alone(view: &View, device: &Device) -> UiNode {
    const HALF: f32 = 237.0;
    const PADDING: f32 = 14.0;
    let width = view.width();
    let (big, name) = hero(view, device);
    let mut children = vec![large_title(view, device, &name, width, true), blank(12.0)];
    if is_gauge(device) {
        let columns = device.readings().count().clamp(1, 3);
        children.push(gauge_panels(device, columns, width, 44.0, true));
        return card(view.size, 0.0, children);
    }
    let mut blocks = led_by_main(device).into_iter().peekable();
    let main = blocks.next_if(|(at, _)| is_main(device, *at));
    let inner = HALF - 2.0 * PADDING;
    let mut right: Vec<UiNode> = blocks
        .take(4)
        .map(|control| block(view, device, control, inner))
        .collect();
    let room = 5_usize.saturating_sub(right.len());
    right.extend(other_readings(device).take(room).map(reading_row));
    let inner = if right.is_empty() {
        width - 2.0 * PADDING
    } else {
        inner
    };
    // 底板撐滿卡片：主角一組在正中央，動作鍵貼著下緣
    let mut left = vec![
        UiNode::Spacer,
        hero_text(&big, 44.0, inner),
        value(name, 12.0, 500, SemanticColor::Secondary),
    ];
    if let Some(control) = main {
        left.push(blank(14.0));
        left.push(block_below_hero(view, device, control, inner));
    }
    left.push(UiNode::Spacer);
    let keys = action_keys(view, device, 2);
    if !keys.is_empty() {
        left.push(blank(12.0));
        left.push(row(6.0, keys));
    }
    let board = |mut content: Vec<UiNode>, width: f32| {
        content.insert(0, panel(None));
        UiNode::VStack {
            gap: 0.0,
            padding: PADDING,
            children: content,
        }
        .with_width(width)
    };
    let mut boards = Vec::with_capacity(2);
    if right.is_empty() {
        boards.push(board(left, width));
    } else {
        // 幾組控制平分底板的高度
        let mut stack = Vec::with_capacity(right.len() * 2 + 1);
        for block in right {
            stack.extend([UiNode::Spacer, block]);
        }
        stack.push(UiNode::Spacer);
        boards.push(board(left, HALF));
        boards.push(board(stack, HALF));
    }
    children.push(side_by_side(boards).with_flex_share(1.0));
    card(view.size, 0.0, children)
}

/// 6×4：左邊是這台裝置，右邊是同一個房間與家裡其他的裝置。
fn wide(view: &View, device: &Device) -> UiNode {
    const LEFT: f32 = 289.0;
    const RIGHT: f32 = 166.0;
    const MOST: usize = 6;
    let (list, near) = neighbours(view, device);
    if list.is_empty() && device.link != Link::TokenInvalid {
        return alone(view, device);
    }
    let title = if near > 0 {
        "同一個房間"
    } else {
        "其他裝置"
    };
    let mut right = vec![caption_with_refresh(view, title)];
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
