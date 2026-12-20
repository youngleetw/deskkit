//! 單次小工具呼叫的預算：牆鐘期限、慢呼叫判定，以及 `on-render` 回傳內容的大小上限。
//!
//! 所有回呼都在 UI 執行緒同步執行，因此「成功但很慢」的呼叫和陷阱一樣會讓整個桌面卡頓：
//! 超過硬預算的成功呼叫記為一次故障（計入熔斷視窗），而不是只寫警告。
//!
//! `on-render` 的回傳值由宿主配置記憶體並轉換，因此另有兩層上限：
//! 1. wasmtime 的 hostcall fuel（[`crate::SandboxLimits::max_hostcall_bytes`]）：任何一次從小工具
//!    搬進宿主的資料（`on-render` 回傳值、`kv-set`／`log-*`／`open-uri` 等匯入呼叫的參數）
//!    超過這個位元組數，wasmtime 在配置前就中止該次呼叫；
//! 2. 轉換後的結構檢查（[`check_render_output`]）：節點數、文字總量、單一字串長度與折線點數。
//!
//! 兩者超過都記為一次故障（走熔斷器），不會靜默截斷。

#![forbid(unsafe_code)]

use deskkit_common::{FlatNodeKind, FlatUiNode};

/// 一次 `on-render` 最多可回傳的節點數。官方小工具實測最多 112 個（行事曆；`deskkit-app --dry-run` 會列出）。
pub(crate) const MAX_RENDER_NODES: usize = 512;
/// 一次 `on-render` 回傳的所有字串（文字、標籤、按鈕、無障礙標籤…）加總的位元組上限。
pub(crate) const MAX_RENDER_TEXT_BYTES: usize = 64 * 1024;
/// 一次 `on-render` 回傳的單一字串位元組上限。
pub(crate) const MAX_RENDER_STRING_BYTES: usize = 4 * 1024;
/// 單一折線序列的點數上限（主線與次線各自計算）。
pub(crate) const MAX_SPARKLINE_POINTS: usize = 1024;

/// 呼叫的類別：決定牆鐘期限與慢呼叫預算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallKind {
    /// 高頻回呼（`on-render`、`on-telemetry`、`on-wakeup`、`on-suspend`、`on-resume`）：
    /// 每秒可能被呼叫多次，期限最短
    Frequent,
    /// 低頻回呼（`on-init`、`on-config-changed`、`on-action`）：只在載入、改設定或點擊時發生，
    /// 允許較長的初始化工作
    Occasional,
}

/// 成功呼叫的耗時若超過預算，回傳要記入熔斷器的故障原因。
#[must_use]
pub(crate) fn slow_call_fault(kind: CallKind, elapsed_us: u64, budget_us: u64) -> Option<String> {
    (elapsed_us > budget_us).then(|| {
        let what = match kind {
            CallKind::Frequent => "frequent callback",
            CallKind::Occasional => "occasional callback",
        };
        format!(
            "slow call: {what} took {} ms (budget {} ms) and blocked the UI thread",
            elapsed_us / 1000,
            budget_us / 1000
        )
    })
}

/// 檢查 `on-render` 轉換後的節點清單是否在上限內。
///
/// # Errors
/// 節點數、文字總量、單一字串或折線點數超過上限時回傳原因（英文，供日誌與熔斷器）。
pub fn check_render_output(nodes: &[FlatUiNode]) -> Result<(), String> {
    if nodes.len() > MAX_RENDER_NODES {
        return Err(format!(
            "on-render returned {} nodes; the limit is {MAX_RENDER_NODES}",
            nodes.len()
        ));
    }
    let mut total = 0usize;
    for node in nodes {
        for text in node_strings(node) {
            if text.len() > MAX_RENDER_STRING_BYTES {
                return Err(format!(
                    "on-render returned a {}-byte string; the limit is {MAX_RENDER_STRING_BYTES} bytes",
                    text.len()
                ));
            }
            total += text.len();
        }
        if let FlatNodeKind::Sparkline {
            primary, secondary, ..
        } = &node.kind
        {
            let longest = primary.len().max(secondary.as_ref().map_or(0, Vec::len));
            if longest > MAX_SPARKLINE_POINTS {
                return Err(format!(
                    "on-render returned a sparkline with {longest} points; the limit is {MAX_SPARKLINE_POINTS}"
                ));
            }
        }
    }
    if total > MAX_RENDER_TEXT_BYTES {
        return Err(format!(
            "on-render returned {total} bytes of text; the limit is {MAX_RENDER_TEXT_BYTES} bytes"
        ));
    }
    Ok(())
}

/// 節點內所有字串（不配置新字串）。
fn node_strings(node: &FlatUiNode) -> impl Iterator<Item = &str> {
    let kind: [Option<&str>; 3] = match &node.kind {
        FlatNodeKind::Text { content, .. } => [Some(content), None, None],
        FlatNodeKind::RingGauge {
            label, value_text, ..
        }
        | FlatNodeKind::ArcGauge {
            label, value_text, ..
        }
        | FlatNodeKind::ProgressBar {
            label, value_text, ..
        } => [Some(label), Some(value_text), None],
        FlatNodeKind::Button {
            action_id,
            label,
            icon,
            ..
        } => [Some(action_id), Some(label), icon.as_deref()],
        FlatNodeKind::Image { asset_id, .. } => [Some(asset_id), None, None],
        FlatNodeKind::Slider { action_id, .. } => [Some(action_id), None, None],
        FlatNodeKind::VStack
        | FlatNodeKind::HStack
        | FlatNodeKind::Grid { .. }
        | FlatNodeKind::Spacer
        | FlatNodeKind::Sparkline { .. }
        | FlatNodeKind::RangeBar { .. }
        | FlatNodeKind::Divider { .. }
        | FlatNodeKind::AnalogClock { .. } => [None, None, None],
    };
    kind.into_iter()
        .chain(std::iter::once(node.accessible_label.as_deref()))
        .flatten()
}

/// 一次 `on-render` 回傳內容的摘要（宿主量測與 `--dry-run` 報告用）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenderOutputStats {
    /// 節點數
    pub nodes: usize,
    /// 所有字串加總位元組
    pub text_bytes: usize,
    /// 最長單一字串位元組
    pub longest_string: usize,
}

/// 計算節點清單的摘要。
#[must_use]
pub fn render_output_stats(nodes: &[FlatUiNode]) -> RenderOutputStats {
    let mut stats = RenderOutputStats {
        nodes: nodes.len(),
        ..RenderOutputStats::default()
    };
    for text in nodes.iter().flat_map(node_strings) {
        stats.text_bytes += text.len();
        stats.longest_string = stats.longest_string.max(text.len());
    }
    stats
}

#[cfg(test)]
mod tests {
    use deskkit_common::{SemanticColor, StyleProps};

    use super::*;

    fn node(kind: FlatNodeKind) -> FlatUiNode {
        FlatUiNode {
            id: 0,
            parent: None,
            kind,
            style: StyleProps::default(),
            accessible_label: None,
        }
    }

    fn text(content: &str) -> FlatUiNode {
        node(FlatNodeKind::Text {
            content: content.to_string(),
            size: 12.0,
            weight: 400,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: false,
        })
    }

    #[test]
    fn node_count_is_capped() {
        let ok = vec![node(FlatNodeKind::Spacer); MAX_RENDER_NODES];
        assert_eq!(check_render_output(&ok), Ok(()));
        let over = vec![node(FlatNodeKind::Spacer); MAX_RENDER_NODES + 1];
        assert!(check_render_output(&over).is_err_and(|e| e.contains("nodes")));
    }

    #[test]
    fn single_string_and_total_text_are_capped() {
        let long = "字".repeat(MAX_RENDER_STRING_BYTES / 3 + 1);
        assert!(check_render_output(&[text(&long)]).is_err_and(|e| e.contains("string")));
        // 每個字串都在單一上限內，但加總超過總量上限
        let chunk = "a".repeat(MAX_RENDER_STRING_BYTES);
        let many: Vec<FlatUiNode> = (0..=MAX_RENDER_TEXT_BYTES / MAX_RENDER_STRING_BYTES)
            .map(|_| text(&chunk))
            .collect();
        assert!(check_render_output(&many).is_err_and(|e| e.contains("bytes of text")));
        // 無障礙標籤與按鈕文字也計入
        let mut labelled = node(FlatNodeKind::Button {
            action_id: "a".into(),
            label: "b".into(),
            icon: Some("c".into()),
            size_hint: None,
        });
        labelled.accessible_label = Some("d".repeat(MAX_RENDER_STRING_BYTES + 1));
        assert!(check_render_output(&[labelled.clone()]).is_err());
        labelled.accessible_label = Some("de".into());
        assert_eq!(
            render_output_stats(&[labelled]),
            RenderOutputStats {
                nodes: 1,
                text_bytes: 5,
                longest_string: 2
            }
        );
    }

    #[test]
    fn sparkline_points_are_capped() {
        let spark = |n: usize| {
            node(FlatNodeKind::Sparkline {
                primary: vec![0.0; 2],
                secondary: Some(vec![0.0; n]),
                auto_scale: true,
                color: SemanticColor::Accent,
                grid_lines: 0,
            })
        };
        assert_eq!(check_render_output(&[spark(MAX_SPARKLINE_POINTS)]), Ok(()));
        assert!(check_render_output(&[spark(MAX_SPARKLINE_POINTS + 1)]).is_err());
    }

    #[test]
    fn only_calls_over_budget_are_slow() {
        assert_eq!(slow_call_fault(CallKind::Frequent, 50_000, 50_000), None);
        let reason = slow_call_fault(CallKind::Frequent, 300_000, 50_000).expect("slow");
        assert!(reason.contains("300 ms"), "{reason}");
        assert!(slow_call_fault(CallKind::Occasional, 300_000, 500_000).is_none());
    }
}
