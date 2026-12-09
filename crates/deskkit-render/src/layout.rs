//! Taffy Flexbox/Grid 排版計算（支援 DirectWrite 真實文字量測、`TaffyTree` 重用快取與 WIT 0.2 扁平節點 Diff）。

#![forbid(unsafe_code)]

use std::collections::HashMap;

use deskkit_common::{AlignMode, FlatNodeKind, FlatUiNode, JustifyMode, SemanticColor, UiNode};
use taffy::prelude::*;

use crate::RenderError;

/// 文字寬高量測介面（實機與 WARP 使用 DirectWrite `IDWriteTextLayout::GetMetrics`；純單元測試可使用 [`ApproxTextMeasurer`]）。
pub trait TextMeasurer {
    /// 量測文字於給定字級、字重與選配最大寬度下的實際邏輯寬高 `(width_dip, height_dip)`。
    fn measure_text(
        &self,
        content: &str,
        size: f32,
        weight: u16,
        tabular_nums: bool,
        max_width: Option<f32>,
    ) -> (f32, f32);
}

/// 無 COM 依賴的估算文字量測器（用於純邏輯單元測試與無 GPU 環境）。
#[derive(Debug, Default, Clone, Copy)]
pub struct ApproxTextMeasurer;

impl TextMeasurer for ApproxTextMeasurer {
    fn measure_text(
        &self,
        content: &str,
        size: f32,
        _weight: u16,
        _tabular_nums: bool,
        max_width: Option<f32>,
    ) -> (f32, f32) {
        let mut width = 0.0_f32;
        for ch in content.chars() {
            // CJK 全形字元約 1.0em，ASCII 約 0.58em
            width += if ch.is_ascii() {
                size * 0.58
            } else {
                size * 1.02
            };
        }
        let clamped_w = match max_width {
            Some(mw) if mw.is_finite() => width.min(mw),
            _ => width,
        };
        (clamped_w.max(1.0), (size * 1.35).max(15.0))
    }
}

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

/// 扁平化後的繪圖原語類型（完整覆蓋 WIT 0.2 所有 UI 原語）。
#[derive(Debug, Clone, PartialEq)]
pub enum PrimitiveKind {
    /// DirectWrite 文字
    Text {
        /// 文字內容
        content: String,
        /// 字體大小 (DIP)
        size: f32,
        /// 字重 (400..=700)
        weight: u16,
        /// 語意色
        color: SemanticColor,
        /// 是否啟用等寬數字 (`tnum`)
        tabular_nums: bool,
        /// 超寬時省略號截斷
        ellipsis: bool,
    },
    /// 完整圓環進度表
    RingGauge {
        /// 標籤
        label: String,
        /// 比例 (`0.0..=1.0`)
        ratio: f32,
        /// 中央文字
        value_text: String,
        /// 語意色
        color: SemanticColor,
    },
    /// 開口弧形儀表（240 度弧線）
    ArcGauge {
        /// 標籤
        label: String,
        /// 比例 (`0.0..=1.0`)
        ratio: f32,
        /// 中央文字
        value_text: String,
        /// 語意色
        color: SemanticColor,
    },
    /// 橫條進度條
    ProgressBar {
        /// 標籤
        label: String,
        /// 比例 (`0.0..=1.0`)
        ratio: f32,
        /// 右側數值文字
        value_text: String,
        /// 語意色
        color: SemanticColor,
    },
    /// 即時折線走勢圖（支援雙線與 Y 軸自動縮放）
    Sparkline {
        /// 主序列
        primary: Vec<f32>,
        /// 選配次序列
        secondary: Option<Vec<f32>>,
        /// 是否自動縮放 Y 軸
        auto_scale: bool,
        /// 語意色
        color: SemanticColor,
    },
    /// 互動膠囊按鈕
    Button {
        /// 動作 ID
        action_id: String,
        /// 按鈕文字
        label: String,
        /// 選配圖示名稱
        icon: Option<String>,
    },
    /// 圖片佔位 / 封面
    Image {
        /// 資源 ID
        asset_id: String,
        /// 圓角半徑 (DIP)
        corner_radius: f32,
    },
}

/// 單一視窗的按需重繪快取（支援 WIT 0.2 扁平節點 Diff，確保靜止畫面 0 FPS）。
#[derive(Debug, Default)]
pub struct FrameDiffCache {
    last_nodes: Option<Vec<FlatUiNode>>,
    last_dims: (u32, u32),
}

impl FrameDiffCache {
    /// 判斷扁平化節點與尺寸是否與上一幀相同；相同則回傳 `false` 跳過重繪。
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn needs_redraw_flat(
        &mut self,
        nodes: &[FlatUiNode],
        width_dip: f32,
        height_dip: f32,
    ) -> bool {
        let dims = (width_dip.round() as u32, height_dip.round() as u32);
        let unchanged =
            self.last_dims == dims && self.last_nodes.as_deref().is_some_and(|prev| prev == nodes);
        if unchanged {
            return false;
        }
        self.last_dims = dims;
        self.last_nodes = Some(nodes.to_vec());
        true
    }

    /// 判斷樹狀 [`UiNode`] 是否需要重繪。
    #[must_use]
    pub fn needs_redraw(&mut self, node: &UiNode, width_dip: f32, height_dip: f32) -> bool {
        let flat = node.to_flat_nodes();
        self.needs_redraw_flat(&flat, width_dip, height_dip)
    }
}

/// 可重用 `TaffyTree` 排版引擎（每幀呼叫 `clear()` 重用內部緩衝，零反覆配置）。
pub struct LayoutEngine {
    tree: TaffyTree<Option<PrimitiveKind>>,
}

impl Default for LayoutEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl LayoutEngine {
    /// 建立可重用排版引擎。
    #[must_use]
    pub fn new() -> Self {
        Self {
            tree: TaffyTree::with_capacity(64),
        }
    }

    /// 以指定 [`TextMeasurer`] 計算 WIT 0.2 扁平節點陣列之精準排版結果。
    ///
    /// # Errors
    /// 若節點為空、缺少根節點或 Taffy 計算異常則回傳 [`RenderError::Layout`]。
    pub fn compute_flat(
        &mut self,
        nodes: &[FlatUiNode],
        width_dip: f32,
        height_dip: f32,
        measurer: &dyn TextMeasurer,
    ) -> Result<Vec<DrawPrimitive>, RenderError> {
        if nodes.is_empty() {
            return Ok(Vec::new());
        }

        self.tree.clear();

        // 建立父子索引映射
        let mut children_by_parent: HashMap<u32, Vec<usize>> = HashMap::new();
        let mut root_idx: Option<usize> = None;

        for (idx, node) in nodes.iter().enumerate() {
            if let Some(pid) = node.parent {
                children_by_parent.entry(pid).or_default().push(idx);
            } else if root_idx.is_none() {
                root_idx = Some(idx);
            }
        }

        let root_index = root_idx
            .ok_or_else(|| RenderError::Layout("flat UI node list has no root node".into()))?;

        let root_id = self.build_flat_subtree(nodes, root_index, &children_by_parent, true)?;

        let available = Size {
            width: AvailableSpace::Definite(width_dip),
            height: AvailableSpace::Definite(height_dip),
        };

        self.tree
            .compute_layout_with_measure(
                root_id,
                available,
                |known_dimensions, available_space, _node_id, node_context, _style| {
                    let ctx_ref = node_context.and_then(|c| c.as_ref());
                    measure_leaf_context(known_dimensions, available_space, ctx_ref, measurer)
                },
            )
            .map_err(|e| RenderError::Layout(format!("{e:?}")))?;

        let mut primitives = Vec::with_capacity(nodes.len());
        collect_primitives(&self.tree, root_id, 0.0, 0.0, &mut primitives)?;
        Ok(primitives)
    }

    #[allow(clippy::too_many_lines)]
    fn build_flat_subtree(
        &mut self,
        nodes: &[FlatUiNode],
        idx: usize,
        children_by_parent: &HashMap<u32, Vec<usize>>,
        is_root: bool,
    ) -> Result<NodeId, RenderError> {
        let node = &nodes[idx];
        let child_indices = children_by_parent
            .get(&node.id)
            .map_or(&[][..], Vec::as_slice);

        match &node.kind {
            FlatNodeKind::VStack => {
                let mut child_ids = Vec::with_capacity(child_indices.len());
                for &ci in child_indices {
                    child_ids.push(self.build_flat_subtree(
                        nodes,
                        ci,
                        children_by_parent,
                        false,
                    )?);
                }
                let style = Style {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Column,
                    align_items: Some(map_align(node.style.align)),
                    justify_content: Some(map_justify(node.style.justify)),
                    flex_grow: if is_root { 0.0 } else { node.style.flex_grow },
                    size: if is_root {
                        Size {
                            width: percent(1.0_f32),
                            height: percent(1.0_f32),
                        }
                    } else {
                        Size::auto()
                    },
                    gap: Size {
                        width: length(node.style.gap),
                        height: length(node.style.gap),
                    },
                    padding: Rect::length(node.style.padding),
                    ..Style::DEFAULT
                };
                self.tree
                    .new_with_children(style, &child_ids)
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::HStack => {
                let mut child_ids = Vec::with_capacity(child_indices.len());
                for &ci in child_indices {
                    child_ids.push(self.build_flat_subtree(
                        nodes,
                        ci,
                        children_by_parent,
                        false,
                    )?);
                }
                // 判斷此 HStack 是否包含需垂直伸展的儀表元素
                let has_expanding_child = child_indices.iter().any(|&ci| {
                    matches!(
                        nodes[ci].kind,
                        FlatNodeKind::RingGauge { .. }
                            | FlatNodeKind::ArcGauge { .. }
                            | FlatNodeKind::Sparkline { .. }
                    )
                });
                let style = Style {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    align_items: Some(map_align(node.style.align)),
                    justify_content: Some(map_justify(node.style.justify)),
                    flex_grow: if is_root {
                        0.0
                    } else if has_expanding_child {
                        node.style.flex_grow.max(1.0)
                    } else {
                        0.0
                    },
                    flex_shrink: 0.0,
                    size: if is_root {
                        Size {
                            width: percent(1.0_f32),
                            height: percent(1.0_f32),
                        }
                    } else {
                        Size {
                            width: percent(1.0_f32),
                            height: auto(),
                        }
                    },
                    gap: Size {
                        width: length(node.style.gap),
                        height: length(node.style.gap),
                    },
                    padding: Rect::length(node.style.padding),
                    ..Style::DEFAULT
                };
                self.tree
                    .new_with_children(style, &child_ids)
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::Grid { columns } => {
                let mut child_ids = Vec::with_capacity(child_indices.len());
                for &ci in child_indices {
                    child_ids.push(self.build_flat_subtree(
                        nodes,
                        ci,
                        children_by_parent,
                        false,
                    )?);
                }
                let cols = usize::from((*columns).max(1));
                let style = Style {
                    display: Display::Grid,
                    grid_template_columns: vec![fr(1.0_f32); cols],
                    flex_grow: if is_root {
                        0.0
                    } else {
                        node.style.flex_grow.max(1.0)
                    },
                    size: if is_root {
                        Size {
                            width: percent(1.0_f32),
                            height: percent(1.0_f32),
                        }
                    } else {
                        Size {
                            width: percent(1.0_f32),
                            height: auto(),
                        }
                    },
                    gap: Size {
                        width: length(node.style.gap),
                        height: length(node.style.gap),
                    },
                    padding: Rect::length(node.style.padding),
                    ..Style::DEFAULT
                };
                self.tree
                    .new_with_children(style, &child_ids)
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::Spacer => {
                let style = Style {
                    flex_grow: node.style.flex_grow.max(1.0),
                    ..Style::DEFAULT
                };
                self.tree
                    .new_leaf_with_context(style, None)
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::Text {
                content,
                size,
                weight,
                color,
                tabular_nums,
                ellipsis,
            } => {
                let style = Style {
                    size: Size::auto(),
                    flex_shrink: 1.0,
                    min_size: Size {
                        width: length(0.0_f32),
                        height: length((*size * 1.25).max(14.0)),
                    },
                    ..Style::DEFAULT
                };
                self.tree
                    .new_leaf_with_context(
                        style,
                        Some(PrimitiveKind::Text {
                            content: content.clone(),
                            size: *size,
                            weight: *weight,
                            color: *color,
                            tabular_nums: *tabular_nums,
                            ellipsis: *ellipsis,
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::RingGauge {
                label,
                ratio,
                value_text,
                color,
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
                self.tree
                    .new_leaf_with_context(
                        style,
                        Some(PrimitiveKind::RingGauge {
                            label: label.clone(),
                            ratio: ratio.clamp(0.0, 1.0),
                            value_text: value_text.clone(),
                            color: *color,
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::ArcGauge {
                label,
                ratio,
                value_text,
                color,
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
                self.tree
                    .new_leaf_with_context(
                        style,
                        Some(PrimitiveKind::ArcGauge {
                            label: label.clone(),
                            ratio: ratio.clamp(0.0, 1.0),
                            value_text: value_text.clone(),
                            color: *color,
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::ProgressBar {
                label,
                ratio,
                value_text,
                color,
            } => {
                let bar_height = if label.is_empty() && value_text.is_empty() {
                    16.0_f32
                } else {
                    30.0_f32
                };
                let style = Style {
                    size: Size {
                        width: percent(1.0_f32),
                        height: length(bar_height),
                    },
                    flex_shrink: 0.0,
                    ..Style::DEFAULT
                };
                self.tree
                    .new_leaf_with_context(
                        style,
                        Some(PrimitiveKind::ProgressBar {
                            label: label.clone(),
                            ratio: ratio.clamp(0.0, 1.0),
                            value_text: value_text.clone(),
                            color: *color,
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::Sparkline {
                primary,
                secondary,
                auto_scale,
                color,
            } => {
                let style = Style {
                    flex_grow: 1.0,
                    size: Size {
                        width: percent(1.0_f32),
                        height: auto(),
                    },
                    min_size: Size {
                        width: length(64.0_f32),
                        height: length(36.0_f32),
                    },
                    ..Style::DEFAULT
                };
                self.tree
                    .new_leaf_with_context(
                        style,
                        Some(PrimitiveKind::Sparkline {
                            primary: primary.clone(),
                            secondary: secondary.clone(),
                            auto_scale: *auto_scale,
                            color: *color,
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::Button {
                action_id,
                label,
                icon,
            } => {
                let style = Style {
                    size: Size::auto(),
                    flex_shrink: 0.0,
                    min_size: Size {
                        width: length(36.0_f32),
                        height: length(26.0_f32),
                    },
                    ..Style::DEFAULT
                };
                self.tree
                    .new_leaf_with_context(
                        style,
                        Some(PrimitiveKind::Button {
                            action_id: action_id.clone(),
                            label: label.clone(),
                            icon: icon.clone(),
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
            FlatNodeKind::Image {
                asset_id,
                corner_radius,
            } => {
                let dim = if asset_id.starts_with("icon:") {
                    28.0_f32
                } else {
                    48.0_f32
                };
                let style = Style {
                    size: Size {
                        width: length(dim),
                        height: length(dim),
                    },
                    flex_shrink: 0.0,
                    ..Style::DEFAULT
                };
                self.tree
                    .new_leaf_with_context(
                        style,
                        Some(PrimitiveKind::Image {
                            asset_id: asset_id.clone(),
                            corner_radius: *corner_radius,
                        }),
                    )
                    .map_err(|e| RenderError::Layout(format!("{e:?}")))
            }
        }
    }
}

fn measure_leaf_context(
    known_dimensions: Size<Option<f32>>,
    available_space: Size<AvailableSpace>,
    node_context: Option<&PrimitiveKind>,
    measurer: &dyn TextMeasurer,
) -> Size<f32> {
    let max_width = match known_dimensions.width {
        Some(w) => Some(w),
        None => match available_space.width {
            AvailableSpace::Definite(w) => Some(w),
            AvailableSpace::MinContent | AvailableSpace::MaxContent => None,
        },
    };

    if let Some(kind) = node_context {
        match kind {
            PrimitiveKind::Text {
                content,
                size,
                weight,
                tabular_nums,
                ..
            } => {
                let (w, h) =
                    measurer.measure_text(content, *size, *weight, *tabular_nums, max_width);
                return Size {
                    width: known_dimensions.width.unwrap_or(w),
                    height: known_dimensions.height.unwrap_or(h),
                };
            }
            PrimitiveKind::Button { label, icon, .. } => {
                if label.is_empty() && icon.is_some() {
                    return Size {
                        width: known_dimensions.width.unwrap_or(48.0),
                        height: known_dimensions.height.unwrap_or(30.0),
                    };
                }
                let (tw, th) = measurer.measure_text(label, 11.5, 500, false, max_width);
                let icon_extra = if icon.is_some() { 30.0 } else { 0.0 };
                return Size {
                    width: known_dimensions
                        .width
                        .unwrap_or((tw + icon_extra + 22.0).max(40.0)),
                    height: known_dimensions.height.unwrap_or((th + 8.0).max(26.0)),
                };
            }
            _ => {}
        }
    }

    Size {
        width: known_dimensions.width.unwrap_or(0.0),
        height: known_dimensions.height.unwrap_or(0.0),
    }
}

const fn map_align(mode: AlignMode) -> AlignItems {
    match mode {
        AlignMode::Start => AlignItems::FlexStart,
        AlignMode::Center => AlignItems::Center,
        AlignMode::End => AlignItems::FlexEnd,
        AlignMode::Stretch => AlignItems::Stretch,
    }
}

const fn map_justify(mode: JustifyMode) -> JustifyContent {
    match mode {
        JustifyMode::Start => JustifyContent::FlexStart,
        JustifyMode::Center => JustifyContent::Center,
        JustifyMode::End => JustifyContent::FlexEnd,
        JustifyMode::SpaceBetween => JustifyContent::SpaceBetween,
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

/// 依點擊座標 `(x_dip, y_dip)` 在排版原語中查找命中的互動按鈕 `action_id`。
#[must_use]
pub fn hit_test_action(primitives: &[DrawPrimitive], x_dip: f32, y_dip: f32) -> Option<&str> {
    for prim in primitives.iter().rev() {
        if let PrimitiveKind::Button { action_id, .. } = &prim.kind {
            if x_dip >= prim.x
                && x_dip <= prim.x + prim.width
                && y_dip >= prim.y
                && y_dip <= prim.y + prim.height
            {
                return Some(action_id.as_str());
            }
        }
    }
    None
}

/// 便捷函式：以估算量測器計算樹狀 [`UiNode`] 排版。
///
/// # Errors
/// 排版失敗時回傳 [`RenderError::Layout`]。
pub fn compute_layout(
    root: &UiNode,
    width_dip: f32,
    height_dip: f32,
) -> Result<Vec<DrawPrimitive>, RenderError> {
    let flat = root.to_flat_nodes();
    compute_layout_flat(&flat, width_dip, height_dip, &ApproxTextMeasurer)
}

/// 便捷函式：以指定 [`TextMeasurer`] 計算 WIT 0.2 扁平節點排版。
///
/// # Errors
/// 排版失敗時回傳 [`RenderError::Layout`]。
pub fn compute_layout_flat(
    nodes: &[FlatUiNode],
    width_dip: f32,
    height_dip: f32,
    measurer: &dyn TextMeasurer,
) -> Result<Vec<DrawPrimitive>, RenderError> {
    let mut engine = LayoutEngine::new();
    engine.compute_flat(nodes, width_dip, height_dip, measurer)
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
                    color: SemanticColor::Accent,
                },
                UiNode::RingGauge {
                    label: "RAM".to_string(),
                    ratio: 0.65,
                    value_text: "65%".to_string(),
                    color: SemanticColor::Accent,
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
    fn hstack_text_never_collapses_to_zero_width() {
        let ui = UiNode::HStack {
            gap: 8.0,
            padding: 14.0,
            children: vec![
                UiNode::text("Wi-Fi", 12.0, false),
                UiNode::Button {
                    action_id: "toggle_unit".to_string(),
                    label: "MiB/s".to_string(),
                    icon: None,
                },
            ],
        };
        let primitives = compute_layout(&ui, 336.0, 160.0).expect("layout succeeds");
        assert_eq!(primitives.len(), 2);
        assert!(
            primitives[0].width > 20.0,
            "text width collapsed: {}",
            primitives[0].width
        );
        assert!(
            primitives[1].width >= 40.0,
            "button width collapsed: {}",
            primitives[1].width
        );
        assert_eq!(
            hit_test_action(&primitives, primitives[1].x + 5.0, primitives[1].y + 5.0),
            Some("toggle_unit")
        );
    }

    #[test]
    fn diff_cache_skips_unchanged_frames() {
        let mut cache = FrameDiffCache::default();
        let frame_a = UiNode::text("12.5%", 16.0, true);
        let frame_b = UiNode::text("14.0%", 16.0, true);

        assert!(cache.needs_redraw(&frame_a, 160.0, 160.0));
        assert!(!cache.needs_redraw(&frame_a, 160.0, 160.0));
        assert!(cache.needs_redraw(&frame_b, 160.0, 160.0));
    }
}
