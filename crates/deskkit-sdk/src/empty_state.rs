//! 沒有內容時的置中說明：圖示、一句話、補充說明與下一步，16 個小工具共用同一種排法。
#![forbid(unsafe_code)]

use deskkit_common::{SemanticColor, UiNode, WidgetSize};

/// 2×2 以上的空狀態（不含標題列）；一格寬或一格高的卡片由小工具自己排。
///
/// `symbol` 為主程式的圖示名稱；`detail` 說明原因或會怎麼處理；`action` 為下一步的按鈕。
#[must_use]
pub fn empty_state(
    size: WidgetSize,
    symbol: &str,
    title: &str,
    detail: Option<&str>,
    action: Option<UiNode>,
) -> UiNode {
    let (icon, title_size, detail_size) = match size {
        WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => (36, 15.0, 13.0),
        WidgetSize::Tall2x4 => (28, 13.0, 12.0),
        _ => (24, 13.0, 12.0),
    };
    let line = |text: &str, size: f32, weight: u16, color: SemanticColor| UiNode::Text {
        content: format!("[center]{text}"),
        size,
        weight,
        color,
        tabular_nums: false,
        ellipsis: true,
    };
    let centered = |node: UiNode| UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![UiNode::Spacer, node, UiNode::Spacer],
    };
    let mut children = vec![
        UiNode::Spacer,
        centered(UiNode::Image {
            asset_id: format!("icon:{symbol}:secondary:plain@{icon}"),
            corner_radius: 0.0,
        }),
        line(title, title_size, 600, SemanticColor::Primary),
    ];
    if let Some(detail) = detail {
        children.push(line(detail, detail_size, 400, SemanticColor::Secondary));
    }
    if let Some(action) = action {
        children.push(centered(action));
    }
    children.push(UiNode::Spacer);
    UiNode::VStack {
        gap: 6.0,
        padding: 0.0,
        children,
    }
    .with_flex_share(1.0)
}
