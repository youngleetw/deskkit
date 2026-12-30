//! 測試用的節點走訪與走勢圖寬度計算。

use deskkit_sdk::{FlatNodeKind, FlatUiNode, UiNode, WidgetSize};

/// 全部尺寸。
pub const SIZES: [WidgetSize; 7] = WidgetSize::ALL;

/// 有標題列的尺寸（不含 1×2、2×1）。
pub fn titled_sizes() -> impl Iterator<Item = WidgetSize> {
    SIZES.into_iter().filter(|size| !size.is_slim())
}

/// 是否為 4×4 或 6×4。
pub fn is_large(size: WidgetSize) -> bool {
    matches!(size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4)
}

/// 卡面上所有文字（含圓環與進度條）接成一串：1×2 會把一句話分成幾行。
pub fn joined(node: &UiNode) -> String {
    collect(node, |kind| match kind {
        FlatNodeKind::Text { content, .. } => Some(content),
        FlatNodeKind::RingGauge {
            label, value_text, ..
        }
        | FlatNodeKind::ProgressBar {
            label, value_text, ..
        } => Some(label + &value_text),
        _ => None,
    })
    .concat()
    .replace("[center]", "")
}

/// 節點總數。
pub fn node_count(node: &UiNode) -> usize {
    node.to_flat_nodes().len()
}

fn collect<T>(node: &UiNode, pick: impl Fn(FlatNodeKind) -> Option<T>) -> Vec<T> {
    node.to_flat_nodes()
        .into_iter()
        .filter_map(|n| pick(n.kind))
        .collect()
}

/// 所有文字，依繪製順序；圓環與進度條的標籤也算卡面文字。
pub fn texts(node: &UiNode) -> Vec<String> {
    collect(node, |kind| match kind {
        FlatNodeKind::Text { content, .. } => Some(content.replace("[center]", "")),
        FlatNodeKind::RingGauge {
            label, value_text, ..
        } => Some(if value_text == "--" {
            value_text
        } else {
            label
        }),
        _ => None,
    })
}

/// 圓環的（標籤、數值）。
pub fn rings(node: &UiNode) -> Vec<(String, String)> {
    collect(node, |kind| match kind {
        FlatNodeKind::RingGauge {
            label, value_text, ..
        } => Some((label, value_text)),
        _ => None,
    })
}

/// 進度條的（標籤、比例）。
pub fn bars(node: &UiNode) -> Vec<(String, f32)> {
    collect(node, |kind| match kind {
        FlatNodeKind::ProgressBar { label, ratio, .. } => Some((label, ratio)),
        _ => None,
    })
}

/// 走勢圖主線的資料。
pub fn charts(node: &UiNode) -> Vec<Vec<f32>> {
    collect(node, |kind| match kind {
        FlatNodeKind::Sparkline { primary, .. } => Some(primary),
        _ => None,
    })
}

/// 按鈕的動作 ID。
pub fn buttons(node: &UiNode) -> Vec<String> {
    collect(node, |kind| match kind {
        FlatNodeKind::Button { action_id, .. } => Some(action_id),
        _ => None,
    })
}

/// 每張走勢圖的寬度，只由固定寬度與比例推算。
///
/// 任何與走勢圖同列的欄位若寬度取決於內容，回傳錯誤：那樣的版面會隨數值長短抖動。
pub fn chart_widths(flat: &[FlatUiNode], card_width: f32) -> Result<Vec<f32>, String> {
    let index = |id: u32| flat.iter().position(|n| n.id == id);
    let mut out = Vec::new();
    for chart in flat
        .iter()
        .filter(|n| matches!(n.kind, FlatNodeKind::Sparkline { .. }))
    {
        let mut path = vec![chart];
        while let Some(parent) = path
            .last()
            .and_then(|n| n.parent)
            .and_then(index)
            .map(|i| &flat[i])
        {
            path.push(parent);
        }
        path.reverse();
        let mut width = card_width;
        for pair in path.windows(2) {
            let (parent, child) = (pair[0], pair[1]);
            width -= 2.0 * parent.style.padding;
            if !matches!(parent.kind, FlatNodeKind::HStack) {
                continue;
            }
            let columns: Vec<&FlatUiNode> = flat
                .iter()
                .filter(|n| n.parent == Some(parent.id))
                .collect();
            #[allow(clippy::cast_precision_loss)]
            let mut free = width - parent.style.gap * (columns.len() - 1) as f32;
            let mut shares = 0.0;
            for column in &columns {
                if matches!(column.kind, FlatNodeKind::Divider { .. }) {
                    free -= 1.0;
                } else if let Some(fixed) = column.style.width_dip {
                    free -= fixed;
                } else if column.style.flex_basis_zero && column.style.flex_grow > 0.0 {
                    shares += column.style.flex_grow;
                } else {
                    return Err(format!("content-sized column beside a chart: {column:?}"));
                }
            }
            width = child
                .style
                .width_dip
                .unwrap_or(free * child.style.flex_grow / shares);
        }
        out.push(width);
    }
    Ok(out)
}
