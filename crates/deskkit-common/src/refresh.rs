//! 「立即更新」：宿主告訴小工具這次更新的結果，以及共用的說法。
//!
//! 小工具在卡片上放更新按鈕（SDK 的 `Refresh`），`manifest.toml` 以 `refresh = true` 標出對應的
//! `[[actions]]`；宿主把結果寫進設定鍵 [`RESULT_KEY`]，經 `on-config-changed` 送回同一個實例。

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicU64, Ordering};

/// 按鈕、右鍵選單與報讀共用的名稱。
pub const LABEL: &str = "立即更新";
/// 更新進行中的按鈕名稱。
pub const LABEL_BUSY: &str = "更新中";
/// 更新結果的設定鍵（由宿主寫入，小工具不必在 `[[config]]` 宣告）。
pub const RESULT_KEY: &str = "refresh_result";

/// 一次「立即更新」的結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// 已取得最新資料
    Done,
    /// 沒有取得資料（離線、逾時、服務沒有回應）
    Failed,
    /// 剛更新過，服務的最短間隔還沒到，這次沒有連線
    TooSoon,
    /// 正在做別的事（例如登入），這次沒有連線
    Busy,
}

impl Outcome {
    const fn name(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Failed => "failed",
            Self::TooSoon => "too-soon",
            Self::Busy => "busy",
        }
    }

    /// 寫進 [`RESULT_KEY`] 的內容；開頭的序號讓連續兩次相同的結果也分得出來。
    #[must_use]
    pub fn to_wire(self, now_ms: u64) -> String {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        format!("{now_ms}-{seq}|{}", self.name())
    }

    /// 讀取 [`RESULT_KEY`] 的內容；看不懂時為 `None`。
    #[must_use]
    pub fn from_wire(raw: &str) -> Option<Self> {
        let (_, name) = raw.trim().split_once('|')?;
        [Self::Done, Self::Failed, Self::TooSoon, Self::Busy]
            .into_iter()
            .find(|outcome| outcome.name() == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn results_round_trip_and_repeats_differ() {
        for outcome in [
            Outcome::Done,
            Outcome::Failed,
            Outcome::TooSoon,
            Outcome::Busy,
        ] {
            let wire = outcome.to_wire(5);
            assert_eq!(Outcome::from_wire(&wire), Some(outcome));
            assert_ne!(wire, outcome.to_wire(5));
        }
        for bad in ["", "done", "1|", "1|其他"] {
            assert_eq!(Outcome::from_wire(bad), None);
        }
    }
}
