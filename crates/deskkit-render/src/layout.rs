//! Taffy Flexbox 排版計算與按需髒樹比對（Dirty-Tree Diffing）。

#![forbid(unsafe_code)]

use deskkit_common::UiNode;
use taffy::prelude::*;

use crate::RenderError;

/// 排版完成後的單一可繪製原語矩形（DIP 座標系）。
#[derive(Debug, Clone, PartialEq)]
pub struct DrawPrimitive {
    /// 左上角 X (DIP)
    pub x: f32,
    /// 左上角 Y (DIP)
    pub y: f32,
    /// 寬度 (DIP)
    pub width: f32,
    /// 高度 (DIP)
    pub height: f32,
    /// 對應原語內容
    pub kind: PrimitiveKind,
}

/// 扁平化後的繪圖原語類型。
#[derive(Debug, Clone, PartialEq)]
pub enum PrimitiveKind {
    /// DirectWrite 文字
    Text {
        /// 文字內容
        content: String,
        /// 字體大小 (DIP)
        size: f32,
        /// 是否啟用等寬數字 (`tnum`)
        tabular_nums: bool,
    },
    /// 圓環進度表
    RingGauge {
        /// 標籤
        label: String,
        /// 比例 (`0.0..=1.0`)
        ratio: f32,
        /// 中央文字
        value_text: String,
    },
    /// 即時折線走勢圖
    Sparkline {
        /// 正規化歷史點 (`0.0..=1.0`)
        points: Vec<f32>,
    },
}

/// 單一視窗的按需重繪快取（確保靜止畫面 0 FPS）。
#[derive(Debug, Default)]
pub struct FrameDiffCache {
    last_node: Option<UiNode>,
    last_dims: (u32, u32),
}

impl FrameDiffCache {
    /// 判斷新一幀是否需要重新排版與重繪；若內容與尺寸完全一致則回傳 `false`。
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn needs_redraw(&mut self, node: &UiNode, width_dip: f32, height_dip: f32) -> bool {
        let dims = (width_dip.round() as u32, height_dip.round() as u32);
        let unchanged = self.last_dims == dims && self.last_node.as_ref() == Some(node);
        if unchanged {
            return false;
        }
        self.last_dims = dims;
        self.last_node = Some(node.clone());
        true
    }
}

/// 將宣告式 [`UiNode`] 透過 Taffy 計算成扁平化的 [`DrawPrimitive`] 清單。
///
/// # Errors
/// Taffy 排版樹建構或計算發生異常時回傳 [`RenderError::Layout`]。
pub fn compute_layout(
    root: &UiNode,
    width_dip: f32,
    height_dip: f32,
) -> Result<Vec<DrawPrimitive>, RenderError> {
    let mut tree: TaffyTree<Option<PrimitiveKind>> = TaffyTree::new();
    let root_id = build_taffy_node(&mut tree, root, true)?;

    let available = Size {
        width: AvailableSpace::Definite(width_dip),
        height: AvailableSpace::Definite(height_dip),
    };
    tree.compute_layout(root_id, available)
        .map_err(|e| RenderError::Layout(format!("{e:?}")))?;

    let mut primitives = Vec::new();
    collect_primitives(&tree, root_id, 0.0, 0.0, &mut primitives)?;
    Ok(primitives)
}

#[allow(clippy::too_many_lines)]
fn build_taffy_node(
    tree: &mut TaffyTree<Option<PrimitiveKind>>,
    node: &UiNode,
    is_root: bool,
) -> Result<NodeId, RenderError> {
    match node {
        UiNode::VStack {
            gap,
            padding,
            children,
        } => {
            let child_ids = children
                .iter()
                .map(|c| build_taffy_node(tree, c, false))
                .collect::<Result<Vec<_>, _>>()?;
            let style = Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                flex_grow: if is_root { 0.0 } else { 1.0 },
                size: if is_root {
                    Size {
                        width: percent(1.0_f32),
                        height: percent(1.0_f32),
                    }
                } else {
                    Size::auto()
                },
                gap: Size {
                    width: length(*gap),
                    height: length(*gap),
                },
                padding: Rect::length(*padding),
                ..Style::DEFAULT
            };
            tree.new_with_children(style, &child_ids)
                .map_err(|e| RenderError::Layout(format!("{e:?}")))
        }
        UiNode::HStack {
            gap,
            padding,
            children,
        } => {
            let child_ids = children
                .iter()
                .map(|c| build_taffy_node(tree, c, false))
                .collect::<Result<Vec<_>, _>>()?;
            let style = Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: Some(AlignItems::Center),
                justify_content: Some(JustifyContent::SpaceBetween),
                flex_grow: if is_root { 0.0 } else { 1.0 },
                size: if is_root {
                    Size {
                        width: percent(1.0_f32),
                        height: percent(1.0_f32),
                    }
                } else {
                    Size::auto()
                },
                gap: Size {
                    width: length(*gap),
                    height: length(*gap),
                },
                padding: Rect::length(*padding),
                ..Style::DEFAULT
            };
            tree.new_with_children(style, &child_ids)
                .map_err(|e| RenderError::Layout(format!("{e:?}")))
        }
        UiNode::Text {
            content,
            size,
            tabular_nums,
        } => {
            let style = Style {
                size: Size {
                    width: auto(),
                    height: length((*size * 1.35).max(16.0)),
                },
                flex_shrink: 0.0,
                ..Style::DEFAULT
            };
            tree.new_leaf_with_context(
                style,
                Some(PrimitiveKind::Text {
                    content: content.clone(),
                    size: *size,
                    tabular_nums: *tabular_nums,
                }),
            )
            .map_err(|e| RenderError::Layout(format!("{e:?}")))
        }
        UiNode::RingGauge {
            label,
            ratio,
            value_text,
        } => {
            let style = Style {
                flex_grow: 1.0,
                size: Size {
                    width: auto(),
                    height: percent(1.0_f32),
                },
                min_size: Size {
                    width: length(64.0_f32),
                    height: length(64.0_f32),
                },
                ..Style::DEFAULT
            };
            tree.new_leaf_with_context(
                style,
                Some(PrimitiveKind::RingGauge {
                    label: label.clone(),
                    ratio: ratio.clamp(0.0, 1.0),
                    value_text: value_text.clone(),
                }),
            )
            .map_err(|e| RenderError::Layout(format!("{e:?}")))
        }
        UiNode::Sparkline { points } => {
            let style = Style {
                flex_grow: 1.0,
                min_size: Size {
                    width: length(64.0_f32),
                    height: length(36.0_f32),
                },
                ..Style::DEFAULT
            };
            tree.new_leaf_with_context(
                style,
                Some(PrimitiveKind::Sparkline {
                    points: points.clone(),
                }),
            )
            .map_err(|e| RenderError::Layout(format!("{e:?}")))
        }
    }
}

fn collect_primitives(
    tree: &TaffyTree<Option<PrimitiveKind>>,
    node_id: NodeId,
    offset_x: f32,
    offset_y: f32,
    out: &mut Vec<DrawPrimitive>,
) -> Result<(), RenderError> {
    let layout = tree
        .layout(node_id)
        .map_err(|e| RenderError::Layout(format!("{e:?}")))?;
    let abs_x = offset_x + layout.location.x;
    let abs_y = offset_y + layout.location.y;

    if let Some(Some(kind)) = tree.get_node_context(node_id) {
        out.push(DrawPrimitive {
            x: abs_x,
            y: abs_y,
            width: layout.size.width,
            height: layout.size.height,
            kind: kind.clone(),
        });
    }

    let children = tree
        .children(node_id)
        .map_err(|e| RenderError::Layout(format!("{e:?}")))?;
    for child in children {
        collect_primitives(tree, child, abs_x, abs_y, out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_hstack_ring_gauges_without_overlap() {
        let ui = UiNode::HStack {
            gap: 12.0,
            padding: 16.0,
            children: vec![
                UiNode::RingGauge {
                    label: "CPU".to_string(),
                    ratio: 0.42,
                    value_text: "42%".to_string(),
                },
                UiNode::RingGauge {
                    label: "RAM".to_string(),
                    ratio: 0.65,
                    value_text: "65%".to_string(),
                },
            ],
        };
        let primitives = compute_layout(&ui, 336.0, 160.0).expect("layout succeeds");
        assert_eq!(primitives.len(), 2);
        assert!(primitives[0].x >= 16.0);
        assert!(primitives[0].x + primitives[0].width + 11.5 <= primitives[1].x);
        assert!(primitives[0].height > 100.0);
    }

    #[test]
    fn diff_cache_skips_unchanged_frames() {
        let mut cache = FrameDiffCache::default();
        let frame_a = UiNode::Text {
            content: "12.5%".to_string(),
            size: 16.0,
            tabular_nums: true,
        };
        let frame_b = UiNode::Text {
            content: "14.0%".to_string(),
            size: 16.0,
            tabular_nums: true,
        };

        assert!(cache.needs_redraw(&frame_a, 160.0, 160.0));
        assert!(!cache.needs_redraw(&frame_a, 160.0, 160.0));
        assert!(cache.needs_redraw(&frame_b, 160.0, 160.0));
    }
}
