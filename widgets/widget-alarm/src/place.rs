//! 把元件放在固定的位置：整張卡片由固定高度的橫帶疊成，橫帶裡的每一欄有固定的左緣與寬度，
//! 所以任何一段文字變長變短、出現或消失，都不會推動別的東西。

#![forbid(unsafe_code)]

use deskkit_sdk::{FlatNodeKind, FlatUiNode, JustifyMode, SemanticColor, UiNode};

/// 橫帶裡的一欄：左緣、寬度，以及由上往下的元件（各自的上緣，相對於橫帶）。
pub struct Cell {
    x: f32,
    w: f32,
    items: Vec<(f32, UiNode)>,
}

/// 一欄多個元件。
#[must_use]
pub fn cells(x: f32, w: f32, items: Vec<(f32, UiNode)>) -> Cell {
    Cell { x, w, items }
}

/// 一欄一個元件。
#[must_use]
pub fn cell(x: f32, y: f32, w: f32, node: UiNode) -> Cell {
    cells(x, w, vec![(y, node)])
}

fn column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 固定高度的留白。
#[must_use]
pub fn space(height: f32) -> UiNode {
    column(
        height,
        vec![column(0.0, Vec::new()), column(0.0, Vec::new())],
    )
}

/// 元件的高度：文字是一行，按鈕是指定的高度。
#[must_use]
pub fn height_of(node: &UiNode) -> f32 {
    match node {
        UiNode::Text { size, content, .. } => {
            // 含中文的行比只有數字的高
            let factor = if content.is_ascii() { 1.335 } else { 1.4 };
            (size * factor).ceil()
        }
        UiNode::ButtonStyled { size_hint, .. } => size_hint.unwrap_or(30.0),
        UiNode::Sized { node, .. } => height_of(node),
        UiNode::HStack { children, .. } => children.iter().map(height_of).fold(0.0, f32::max),
        // 可以點的文字：外面包了一層
        UiNode::VStack { children, .. } => children.iter().map(height_of).sum(),
        UiNode::Divider { .. } => 1.0,
        _ => 0.0,
    }
}

/// 一行文字放在高度 `box_h` 的區域中央時的上緣。
#[must_use]
pub fn middle(box_h: f32, node: &UiNode) -> f32 {
    ((box_h - height_of(node)) / 2.0).max(0.0)
}

/// 固定高度的橫帶；各欄由左到右，不可重疊。
#[must_use]
pub fn band(height: f32, cells: Vec<Cell>) -> UiNode {
    let mut children = Vec::with_capacity(cells.len() * 2 + 1);
    let mut right = 0.0;
    let mut strut = Some(space(height));
    for cell in cells {
        // 第一段間隔同時撐住橫帶的高度
        let gap = (cell.x - right).max(0.0);
        if gap > 0.0 || strut.is_some() {
            let filler = strut.take().unwrap_or_else(|| column(0.0, Vec::new()));
            children.push(filler.with_width(gap));
        }
        let mut stack = Vec::with_capacity(cell.items.len() * 2);
        let mut bottom = 0.0;
        for (y, node) in cell.items {
            if y - bottom > 0.05 {
                stack.push(space(y - bottom));
            }
            bottom = y.max(bottom) + height_of(&node);
            stack.push(node);
        }
        children.push(column(0.0, stack).with_width(cell.w));
        right = cell.x + cell.w;
    }
    if let Some(strut) = strut {
        children.push(strut.with_width(0.0));
    }
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children,
    }
}

/// 由上往下疊的橫帶。
#[must_use]
pub fn stack(padding: f32, bands: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap: 0.0,
        padding,
        children: bands,
    }
}

/// 橫線。
#[must_use]
pub fn rule(x: f32, y: f32, w: f32) -> Cell {
    cell(x, y, w, UiNode::divider())
}

/// 展開成扁平節點；容器一律只佔內容大小。
#[must_use]
pub fn flatten(root: &UiNode) -> Vec<FlatUiNode> {
    let mut flat = root.to_flat_nodes();
    for node in &mut flat {
        if matches!(node.kind, FlatNodeKind::VStack | FlatNodeKind::HStack) {
            node.style.flex_grow = 0.0;
            // 欄位各有自己的左緣，不可分散到整列
            node.style.justify = JustifyMode::Start;
        }
    }
    flat
}

/// 一行文字，放不下時省略。
#[must_use]
pub fn text(content: impl Into<String>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis: true,
    }
}

/// 卡片標題。
#[must_use]
pub fn title(content: &str) -> UiNode {
    text(content, 13.0, 600, SemanticColor::Secondary)
}

/// 12 號說明文字。
#[must_use]
pub fn note(content: impl Into<String>, color: SemanticColor) -> UiNode {
    text(content, 12.0, 500, color)
}

/// 在自己那一欄置中的文字。
#[must_use]
pub fn centered(content: &str, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    text(format!("[center]{content}"), size, weight, color)
}

/// 橫列。
#[must_use]
pub fn row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 靠右的文字。
#[must_use]
pub fn right(node: UiNode) -> UiNode {
    row(0.0, vec![UiNode::Spacer, node])
}

/// 圖示鍵或文字鍵；`icon` 可以只有樣式（例如 `:primary`）。
#[must_use]
pub fn key(action: &str, label: &str, icon: &str, height: f32) -> UiNode {
    UiNode::Button {
        action_id: action.to_string(),
        label: label.to_string(),
        icon: (!icon.is_empty()).then(|| icon.to_string()),
    }
    .with_size_hint(height)
}

/// 放在 (`x`, `y`)、寬 `w` 的鍵。
#[must_use]
pub fn key_at(x: f32, y: f32, w: f32, button: UiNode) -> Cell {
    cell(x, y, w, button.with_width(w))
}

/// 這時沒有作用的鍵留在原地、變淡。
#[must_use]
pub fn enabled(icon: &str, active: bool) -> String {
    if active {
        icon.to_string()
    } else {
        let base = icon.split(':').next().unwrap_or_default();
        format!("{base}:disabled")
    }
}
