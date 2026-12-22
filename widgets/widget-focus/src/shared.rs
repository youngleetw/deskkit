//! 兩種模式共用的識別碼、模式判斷與文字節點。

#![forbid(unsafe_code)]

use deskkit_sdk::{FlatNodeKind, FlatUiNode, SemanticColor, UiNode};

/// 套件識別碼。
pub const PACKAGE_ID: &str = "com.deskkit.focus";

/// 目前顯示的模式（`mode` 設定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusMode {
    /// 待辦清單（預設）
    #[default]
    Todo,
    /// 專注番茄鐘
    Pomodoro,
}

impl FocusMode {
    /// 從設定字串取出模式：沒有 `mode` 行時回傳 `None`（宿主只推送部分設定時維持原模式），
    /// 無法辨識的值一律視為第一個模式。
    #[must_use]
    pub fn from_config(config: &str) -> Option<Self> {
        config
            .lines()
            .filter_map(|line| line.split_once('='))
            .find(|(key, _)| key.trim() == "mode")
            .map(|(_, value)| match value.trim() {
                "pomodoro" => Self::Pomodoro,
                _ => Self::Todo,
            })
    }
}

/// 卡片標題（13 / 600 次要色，過長時省略）。
#[must_use]
pub fn card_title(text: &str) -> UiNode {
    UiNode::Text {
        content: text.to_string(),
        size: 13.0,
        weight: 600,
        color: SemanticColor::Secondary,
        tabular_nums: false,
        ellipsis: true,
    }
}

/// 展開成扁平節點，並讓所有橫列與直欄只佔內容大小。
///
/// 引擎預設讓每個巢狀容器平分剩餘空間，列距會隨項目多寡忽大忽小；這裡改為只有 `Spacer`
/// 與明確以 `with_flex_share` 指定份數的容器才伸展。
#[must_use]
pub fn flatten(root: &UiNode) -> Vec<FlatUiNode> {
    let mut flat = root.to_flat_nodes();
    for node in &mut flat {
        let container = matches!(node.kind, FlatNodeKind::VStack | FlatNodeKind::HStack);
        if container && !node.style.flex_basis_zero {
            node.style.flex_grow = 0.0;
        }
    }
    flat
}

/// 直欄。
#[must_use]
pub fn column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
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

/// 水平置中的單一節點。
#[must_use]
pub fn centered(node: UiNode) -> UiNode {
    row(0.0, vec![UiNode::Spacer, node, UiNode::Spacer])
}
