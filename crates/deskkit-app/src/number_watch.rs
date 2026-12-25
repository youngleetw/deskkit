//! 診斷：卡片上的數字忽然不見時寫一行日誌。
//!
//! 只記數量與小工具的識別碼，不記內容。日誌裡有這一行，表示小工具的內容就沒有數字；畫面上不見卻沒有這一行，
//! 問題在繪製或畫面傳輸。

use std::time::{Duration, Instant};

use deskkit_common::{FlatNodeKind, FlatUiNode};

/// 同一張卡片最多多久寫一次。
const QUIET: Duration = Duration::from_secs(10);

/// 卡片上有數字的文字，以及代表「沒有讀數」的文字各有幾個。
fn counts(nodes: &[FlatUiNode]) -> (usize, usize) {
    let mut found = (0, 0);
    for node in nodes {
        let text = match &node.kind {
            FlatNodeKind::Text { content, .. } => content,
            FlatNodeKind::RingGauge { value_text, .. } => value_text,
            _ => continue,
        };
        found.0 += usize::from(text.bytes().any(|b| b.is_ascii_digit()));
        found.1 += usize::from(text.contains("--"));
    }
    found
}

/// 上一次寫日誌的時間。
#[derive(Debug, Default)]
pub struct NumberWatch(Option<Instant>);

impl NumberWatch {
    /// 內容由 `before` 換成 `after`：數字少了一半以上，或多了「--」時寫一行。
    pub fn check(&mut self, id: &str, before: &[FlatUiNode], after: &[FlatUiNode], now: Instant) {
        let quiet = self
            .0
            .is_some_and(|at| now.saturating_duration_since(at) < QUIET);
        if quiet {
            return;
        }
        let (numbers, missing) = (counts(before), counts(after));
        if lost(numbers, missing) {
            self.0 = Some(now);
            tracing::info!(
                id,
                numbers_before = numbers.0,
                numbers_after = missing.0,
                unknown_before = numbers.1,
                unknown_after = missing.1,
                "卡片內容的數字變少"
            );
        }
    }
}

const fn lost(before: (usize, usize), after: (usize, usize)) -> bool {
    before.0 > 0 && (after.0 * 2 < before.0 || after.1 > before.1)
}

#[cfg(test)]
mod tests {
    use deskkit_common::UiNode;

    use super::*;

    #[test]
    fn only_vanishing_numbers_are_reported() {
        let card = |lines: &[&str]| {
            let children = lines
                .iter()
                .map(|l| UiNode::text(*l, 12.0, false))
                .collect();
            counts(
                &UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children,
                }
                .to_flat_nodes(),
            )
        };
        let full = card(&["處理器", "42%", "記憶體", "61%"]);
        assert_eq!(full, (2, 0));
        assert!(!lost(full, card(&["處理器", "43%", "記憶體", "61%"])));
        assert!(lost(full, card(&["處理器", "--", "記憶體", "61%"])));
        assert!(lost(full, card(&["更新中…"])));
        assert!(!lost(card(&["更新中…"]), full));
    }
}
