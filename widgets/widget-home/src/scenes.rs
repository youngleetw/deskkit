//! 場景：一格一個場景，點一下執行。

use deskkit_sdk::{SemanticColor, UiNode, WidgetSize};

use crate::model::{Device, Link, Scene};
use crate::overview::open_now;
use crate::view::{
    GAP, View, blank, button, caption, card, cells, centered, column, device_tile, halves, icon,
    label, panel, refresh_button, row, scene_state,
};

/// 依尺寸排版；`view.home.scenes` 不是空的。
pub fn build(view: &View) -> UiNode {
    match view.size {
        WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => single(view),
        WidgetSize::Small2x2 => card(view.size, 0.0, grid(view, 2, 4, 61.0, 61.0)),
        WidgetSize::Medium4x2 => card(view.size, 0.0, grid(view, 4, 8, 72.0, 61.0)),
        WidgetSize::Tall2x4 => tall(view),
        WidgetSize::Large4x4 => large(view),
        WidgetSize::XLarge6x4 => wide(view),
    }
}

/// 只有一個場景的小卡片。
fn single(view: &View) -> UiNode {
    let Some(scene) = view.home.scenes.first() else {
        return card(view.size, 0.0, Vec::new());
    };
    let (name, tone, action) = scene_state(view, scene);
    let disabled = action.is_none();
    let key = |side: f32| {
        let icon = if disabled { "play:disabled" } else { "play" };
        button(format!("scene:{}", scene.id), "", Some(icon), 30.0).with_width(side)
    };
    if view.size == WidgetSize::Short2x1 {
        return card(
            view.size,
            0.0,
            vec![
                UiNode::Spacer,
                row(
                    8.0,
                    vec![
                        icon(scene.icon, 20, tone),
                        label(name, 13.0, 500, SemanticColor::Primary).with_flex_share(1.0),
                        key(30.0),
                    ],
                ),
                UiNode::Spacer,
            ],
        );
    }
    card(
        view.size,
        0.0,
        vec![
            blank(10.0),
            centered(icon(scene.icon, 26, tone)),
            blank(8.0),
            label(format!("[center]{name}"), 12.0, 500, SemanticColor::Primary),
            UiNode::Spacer,
            key(52.0),
        ],
    )
}

/// 場景格：圖示在上、名稱在下。
fn tile(view: &View, scene: &Scene, width: f32, height: f32) -> UiNode {
    let (name, tone, action) = scene_state(view, scene);
    // 內容高 22 + 4 + 16
    let padding = ((height - 43.0) / 2.0).max(4.0);
    UiNode::VStack {
        gap: 4.0,
        padding,
        children: vec![
            panel(action),
            centered(icon(scene.icon, 22, tone)),
            label(format!("[center]{name}"), 12.5, 500, SemanticColor::Primary),
        ],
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
    let rows = view.home.scenes.iter().take(6).map(|scene| {
        let (name, tone, action) = scene_state(view, scene);
        UiNode::HStack {
            gap: 10.0,
            padding: 12.0,
            children: vec![
                panel(action),
                icon(scene.icon, 20, tone),
                label(name, 13.0, 500, SemanticColor::Primary).with_flex_share(1.0),
            ],
        }
    });
    card(view.size, GAP + 1.0, rows.collect())
}

/// 場景的小標與重新整理鍵。
fn title(view: &View) -> UiNode {
    row(
        0.0,
        vec![caption("場景"), UiNode::Spacer, refresh_button(view)],
    )
}

/// 4×4：場景在上，六個以內時下半部是開著的裝置，執行之後馬上看得到結果。
fn large(view: &View) -> UiNode {
    let count = view.home.scenes.len();
    let few = count <= 6;
    let height = if few { 62.0 } else { 64.0 };
    let mut children = vec![title(view), blank(6.0)];
    let mut lines = grid(view, 3, 12, 98.0, height);
    if few {
        lines.retain(|line| *line != UiNode::Spacer);
        children.extend(lines);
        children.push(blank(12.0));
        let room = if count > 3 { 2 } else { 4 };
        children.push(column(7.0, open_now(view, room, view.width())));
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
    let rows = view.home.scenes.len().min(12).div_ceil(3);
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
    let mut left = vec![caption("場景"), blank(8.0)];
    let mut lines = grid(view, 3, 12, 93.0, height);
    lines.remove(0);
    left.extend(lines);
    if !rest.is_empty() {
        left.push(caption("其他裝置"));
        for line in rest.chunks(3) {
            left.push(blank(GAP));
            let tiles = line.iter().map(|d| device_tile(view, d, 93.0));
            left.push(cells(tiles.collect(), 3));
        }
    }
    let mut right = open_now(view, 6, RIGHT);
    right.push(UiNode::Spacer);
    right.push(row(0.0, vec![UiNode::Spacer, refresh_button(view)]));
    halves(
        view.size,
        column(0.0, left).with_width(LEFT),
        column(5.0, right).with_width(RIGHT),
    )
}
