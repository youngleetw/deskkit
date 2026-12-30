//! 場景：一格一個場景，點一下執行。

use deskkit_sdk::{UiNode, WidgetSize};

use crate::model::{Device, Link, Scene};
use crate::overview::open_now;
use crate::view::{
    GAP, View, blank, button, caption, card, cells, centered, column, device_tile, halves, icon,
    label, panel, refresh_button, row, scene_ask, scene_state, summary,
};

/// 依尺寸排版；`view.home.scenes` 不是空的。
pub fn build(view: &View) -> UiNode {
    match view.size {
        WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => single(view),
        WidgetSize::Small2x2 => card(view.size, 0.0, grid(view, 2, 4, 61.0, 61.0)),
        WidgetSize::Medium4x2 => medium(view),
        WidgetSize::Tall2x4 => tall(view),
        WidgetSize::Large4x4 => large(view),
        WidgetSize::XLarge6x4 => wide(view),
    }
}

/// 4×2：欄數配合場景數，兩排都排滿。
fn medium(view: &View) -> UiNode {
    let count = view.home.scenes.len();
    let (columns, width) = match count {
        1 => (1, 304.0),
        2 | 4 => (2, 149.0),
        3 | 5 | 6 => (3, 98.0),
        _ => (4, 72.0),
    };
    // 只有一排時磚放高
    let height = if count <= 3 { 90.0 } else { 61.0 };
    card(view.size, 0.0, grid(view, columns, 8, width, height))
}

/// 只有一個場景的小卡片。
fn single(view: &View) -> UiNode {
    let Some(scene) = view.home.scenes.first() else {
        return card(view.size, 0.0, Vec::new());
    };
    let now = scene_state(view, scene);
    let disabled = now.action.is_none();
    let key = |side: f32| {
        let icon = if disabled { "play:disabled" } else { "play" };
        button(format!("scene:{}", scene.id), "", Some(icon), 30.0).with_width(side)
    };
    if view.size == WidgetSize::Short2x1 {
        let mut words = vec![label(now.name, 13.0, 500, now.color)];
        if now.ask {
            words.push(scene_ask(false));
        }
        return card(
            view.size,
            0.0,
            vec![
                UiNode::Spacer,
                row(
                    8.0,
                    vec![
                        icon(scene.icon, 20, now.tone),
                        column(0.0, words).with_flex_share(1.0),
                        key(30.0),
                    ],
                ),
                UiNode::Spacer,
            ],
        );
    }
    let mut children = vec![
        blank(10.0),
        centered(icon(scene.icon, 26, now.tone)),
        blank(8.0),
        label(format!("[center]{}", now.name), 12.0, 500, now.color),
    ];
    if now.ask {
        children.push(scene_ask(true));
    }
    children.extend([UiNode::Spacer, key(52.0)]);
    card(view.size, 0.0, children)
}

/// 場景格：圖示在上、名稱在下。
fn tile(view: &View, scene: &Scene, width: f32, height: f32) -> UiNode {
    let now = scene_state(view, scene);
    // 內容高 22 + 4 + 16；多一行「再點一次」時圖示讓出位置，磚的高度不變
    let (side, gap, content) = if now.ask {
        (16, 1.0, 51.0)
    } else {
        (22, 4.0, 43.0)
    };
    let mut children = vec![
        panel(now.action),
        centered(icon(scene.icon, side, now.tone)),
        label(format!("[center]{}", now.name), 12.5, 500, now.color),
    ];
    if now.ask {
        children.push(scene_ask(true));
    }
    UiNode::VStack {
        gap,
        padding: ((height - content) / 2.0).max(4.0),
        children,
    }
    .with_width(width)
}

/// `columns` 欄的格子，最多 `most` 個；上下置中。
fn grid(view: &View, columns: usize, most: usize, width: f32, height: f32) -> Vec<UiNode> {
    let scenes: Vec<&Scene> = view.home.scenes.iter().take(most).collect();
    let mut lines = vec![UiNode::Spacer];
    for (at, line) in scenes.chunks(columns).enumerate() {
        if at > 0 {
            lines.push(blank(GAP));
        }
        let line = line.iter().map(|s| tile(view, s, width, height));
        lines.push(cells(line.collect(), columns));
    }
    lines.push(UiNode::Spacer);
    lines
}

fn tall(view: &View) -> UiNode {
    // 五個以內時每列放高，不在下面留一塊空白
    let height = if view.home.scenes.len() > 5 {
        44.0
    } else {
        56.0
    };
    let rows = view.home.scenes.iter().take(6).map(|scene| {
        let now = scene_state(view, scene);
        let mut words = vec![label(now.name, 13.0, 500, now.color)];
        if now.ask {
            words.push(scene_ask(false));
        }
        // 一行字高 17，兩行高 31；上下補到同樣的列高
        let content = if now.ask { 31.0 } else { 17.0 };
        let margin = (height - 12.0 - content) / 2.0;
        words.insert(0, blank(margin));
        words.push(blank(margin));
        UiNode::HStack {
            gap: 0.0,
            padding: 6.0,
            children: vec![
                panel(now.action),
                blank(6.0),
                icon(scene.icon, 20, now.tone),
                blank(10.0),
                column(0.0, words).with_flex_share(1.0),
            ],
        }
    });
    card(view.size, GAP + 1.0, rows.collect())
}

/// 場景的小標；連不上網路時緊接著說明。
fn title(view: &View, refresh: bool) -> UiNode {
    let mut children = vec![caption("場景")];
    if view.is_offline() {
        let (text, color) = summary(view, 100.0);
        children.push(label(text, 12.0, 500, color));
    }
    children.push(UiNode::Spacer);
    if refresh {
        children.push(refresh_button(view));
    }
    row(8.0, children)
}

/// 4×4：場景在上，六個以內時下半部是開著的裝置，執行之後馬上看得到結果。
fn large(view: &View) -> UiNode {
    let count = view.home.scenes.len();
    let few = count <= 6;
    // 三列時磚放高，剛好填滿卡片；兩列時下面要放得下三台裝置
    let height = match count {
        0..=3 => 62.0,
        4..=6 => 58.0,
        7..=9 => 82.0,
        _ => 64.0,
    };
    let mut children = vec![title(view, true), blank(6.0)];
    let (columns, width) = if count == 4 { (2, 149.0) } else { (3, 98.0) };
    let mut lines = grid(view, columns, 12, width, height);
    if few {
        lines.retain(|line| *line != UiNode::Spacer);
        children.extend(lines);
        children.push(blank(10.0));
        let room = if count > 3 { 3 } else { 4 };
        children.push(column(5.0, open_now(view, room, view.width(), false)));
        children.push(UiNode::Spacer);
    } else {
        children.extend(lines);
    }
    card(view.size, 0.0, children)
}

/// 6×4：左邊是場景與沒有開著的裝置，右邊是開著的裝置。
fn wide(view: &View) -> UiNode {
    const LEFT: f32 = 289.0;
    const RIGHT: f32 = 166.0;
    let count = view.home.scenes.len().min(12);
    let (columns, width) = if count == 4 { (2, 142.0) } else { (3, 93.0) };
    let rows = count.div_ceil(columns);
    let open = |d: &&Device| d.on == Some(true) && d.link == Link::Online;
    let room = if rows < 3 { 6 } else { 3 };
    let rest: Vec<&Device> = view
        .home
        .devices
        .iter()
        .filter(|d| !open(d))
        .take(if rows > 3 { 0 } else { room })
        .collect();
    let height = if rest.is_empty() && rows < 4 {
        80.0
    } else {
        62.0
    };
    let mut left = vec![title(view, false), blank(8.0)];
    let mut lines = grid(view, columns, 12, width, height);
    lines.remove(0);
    left.extend(lines);
    if !rest.is_empty() {
        left.push(caption("其他裝置"));
        for line in rest.chunks(3) {
            left.push(blank(GAP));
            let tiles = line.iter().map(|d| device_tile(view, d, 93.0, false));
            left.push(cells(tiles.collect(), 3));
        }
    }
    let mut right = open_now(view, 6, RIGHT, true);
    right.push(UiNode::Spacer);
    halves(
        view.size,
        column(0.0, left).with_width(LEFT),
        column(5.0, right).with_width(RIGHT),
    )
}
