//! 四種模式共用的時間環境、設定解析與版面積木。

use deskkit_sdk::time::weekday_from_days;
use deskkit_sdk::{CARD_PADDING_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP};
use deskkit_sdk::{SemanticColor, UiNode};

/// 一分鐘的毫秒數。
pub(crate) const MINUTE_MS: u64 = 60_000;

const WEEKDAYS: [&str; 7] = ["週一", "週二", "週三", "週四", "週五", "週六", "週日"];

/// 渲染或喚醒當下的時間環境。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Env {
    /// UNIX 毫秒
    pub(crate) now_ms: u64,
    /// 本機時區偏移（分鐘，已含日光節約）
    pub(crate) offset_minutes: i32,
}

/// 下一個整分（畫面最快每分鐘才變一次的模式用它預約喚醒）。
pub(crate) const fn next_minute(now_ms: u64) -> u64 {
    (now_ms / MINUTE_MS + 1) * MINUTE_MS
}

/// 布林設定：只有明確為 `true` / `1` 才算開啟。
pub(crate) fn is_on(value: &str) -> bool {
    value == "true" || value == "1"
}

/// 由 epoch 天數取得「週一」…「週日」。
pub(crate) fn weekday_text(epoch_day: i64) -> &'static str {
    WEEKDAYS[weekday_from_days(epoch_day) as usize % 7]
}

/// 固定不截斷的文字。
pub(crate) fn text(
    content: impl Into<String>,
    size: f32,
    weight: u16,
    color: SemanticColor,
) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis: false,
    }
}

/// 內容長度不受控的文字：放不下時以省略號結尾。
pub(crate) fn flexible_text(
    content: impl Into<String>,
    size: f32,
    weight: u16,
    color: SemanticColor,
) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis: true,
    }
}

/// 卡片標題：13 / 600 次要色。
pub(crate) fn title(content: impl Into<String>) -> UiNode {
    flexible_text(content, FONT_BODY_MIN_DIP, 600, SemanticColor::Secondary)
}

/// 次要說明：12 DIP。
pub(crate) fn caption(content: impl Into<String>) -> UiNode {
    UiNode::caption(content, FONT_SECONDARY_MIN_DIP, true)
}

pub(crate) const fn vstack(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

pub(crate) const fn hstack(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 直式卡片根節點。
pub(crate) const fn card(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: CARD_PADDING_DIP,
        children,
    }
}

/// 橫式（多欄）卡片根節點。
pub(crate) const fn card_row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: CARD_PADDING_DIP,
        children,
    }
}

/// 讓 `unit` 字級的單位與 `number` 字級的數字落在同一條基線時，單位上方空白文字的字級。
///
/// 橫列內兩者垂直置中；文字框高約 1.33 倍字級、基線約在 1.079 倍處，
/// 解「墊高 + 單位」直欄置中後單位基線 = 數字基線，得墊高字級約為 0.6226 ×（數字 − 單位）。
pub(crate) fn baseline_pad(number: f32, unit: f32) -> f32 {
    ((number - unit) * 0.6226).max(0.0)
}

/// 測試用：攤平後的可見文字（含儀表與進度條的數值）。
#[cfg(test)]
pub(crate) fn visible_texts(node: &UiNode) -> Vec<String> {
    use deskkit_sdk::FlatNodeKind;
    node.to_flat_nodes()
        .into_iter()
        .filter_map(|n| match n.kind {
            FlatNodeKind::Text { content, .. } if content.trim().is_empty() => None,
            FlatNodeKind::Text { content, .. } => Some(content),
            FlatNodeKind::RingGauge {
                label, value_text, ..
            }
            | FlatNodeKind::ProgressBar {
                label, value_text, ..
            } if !value_text.is_empty() => Some(format!("{label} {value_text}").trim().to_string()),
            _ => None,
        })
        .collect()
}
