//! 場景：一格一個場景，點一下執行。

use deskkit_sdk::{SemanticColor, UiNode, WidgetSize};

use crate::model::Scene;
use crate::overview::running;
use crate::view::{
    GAP, View, blank, button, caption, card, centered, column, device_line, icon, label, panel,
    refresh_button, row,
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

/// 場景現在的名稱、圖示濃淡與按下去要做的事；執行中與沒有網路時不能再按。
fn state<'a>(view: &View, scene: &'a Scene) -> (&'a str, &'static str, Option<String>) {
    if view.waiting.scene.as_deref() == Some(scene.id.as_str()) {
        ("執行中…", "tertiary", None)
    } else if view.is_offline() {
        (&scene.name, "tertiary", None)
    } else {
        let action = Some(format!("scene:{}", scene.id));
        (&scene.name, "primary", action)
    }
}

/// 只有一個場景的小卡片。
fn single(view: &View) -> UiNode {
    let Some(scene) = view.home.scenes.first() else {
        return card(view.size, 0.0, Vec::new());
    };
    let (name, tone, action) = state(view, scene);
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
    let (name, tone, action) = state(view, scene);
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
        lines.push(row(GAP, line.collect()));
    }
    lines.push(UiNode::Spacer);
    lines
}

fn tall(view: &View) -> UiNode {
    let rows = view.home.scenes.iter().take(6).map(|scene| {
        let (name, tone, action) = state(view, scene);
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

/// 開著的裝置；執行場景之後馬上看得到結果。
fn open_now(view: &View, most: usize, width: f32) -> Vec<UiNode> {
    let mut lines = vec![caption("現在開著")];
    lines.extend(
        running(view)
            .take(most)
            .map(|d| device_line(view, d, width)),
    );
    if lines.len() == 1 {
        lines.push(label("沒有裝置開著", 12.0, 500, SemanticColor::Tertiary));
    }
    lines
}

fn large(view: &View) -> UiNode {
    let few = view.home.scenes.len() <= 6;
    let height = if few { 62.0 } else { 64.0 };
    let mut children = vec![title(view), blank(6.0)];
    let mut lines = grid(view, 3, 12, 98.0, height);
    if few {
        // 場景不多時，下半部列出開著的裝置
        lines.retain(|line| *line != UiNode::Spacer);
        children.extend(lines);
        children.push(blank(12.0));
        let two_rows = view.home.scenes.len() > 3;
        let room = if two_rows { 3 } else { 4 };
        children.push(column(7.0, open_now(view, room, view.width())));
        children.push(UiNode::Spacer);
    } else {
        children.extend(lines);
    }
    card(view.size, 0.0, children)
}

fn wide(view: &View) -> UiNode {
    const LEFT: f32 = 304.0;
    const RIGHT: f32 = 151.0;
    let rows = view.home.scenes.len().min(12).div_ceil(3);
    let height = if rows > 3 { 64.0 } else { 80.0 };
    let mut left = vec![caption("場景"), blank(8.0)];
    let mut lines = grid(view, 3, 12, 98.0, height);
    lines.remove(0);
    left.extend(lines);
    let mut right = open_now(view, 6, RIGHT);
    right.push(UiNode::Spacer);
    right.push(row(0.0, vec![UiNode::Spacer, refresh_button(view)]));
    card(
        view.size,
        0.0,
        vec![row(
            12.0,
            vec![
                column(0.0, left).with_width(LEFT),
                UiNode::Divider { vertical: true },
                column(8.0, right).with_width(RIGHT),
            ],
        )],
    )
}
