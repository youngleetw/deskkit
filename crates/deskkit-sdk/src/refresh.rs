//! 卡片上的「立即更新」按鈕：取得外部資訊的小工具共用的狀態、外觀與說法。
//!
//! ```ignore
//! const REFRESH_GAP_MS: u64 = 20_000;
//! refresh: Refresh::new("refresh", REFRESH_GAP_MS),
//!
//! // on_action（右鍵選單與管理中心的「立即更新」也走這裡）
//! "refresh" => {
//!     if self.refresh.request() { self.request_sync(); }
//!     true
//! }
//! // on_config_changed：宿主送回的結果
//! self.refresh.apply_result(config.get(refresh::RESULT_KEY).map(String::as_str));
//! // on_wakeup / on_telemetry：說明到時收起、宿主沒有回應時結束
//! dirty |= self.refresh.observe(now_ms);
//! // on_render：標題列或頁尾列的最後一個
//! children.push(self.refresh.button());
//! ```
#![forbid(unsafe_code)]

pub use deskkit_common::refresh::{LABEL, Outcome, RESULT_KEY};

use deskkit_common::UiNode;

/// 按鈕的點擊範圍（DIP）；圖形約 14 DIP。
pub const REFRESH_BUTTON_DIP: f32 = 24.0;
/// 宿主沒有回應時，最久多久算更新失敗。
const TIMEOUT_MS: u64 = 25_000;
/// 結果說明停留多久。
const NOTE_MS: u64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    /// 開始的時間
    Updating(u64),
    /// 結果與發生的時間
    Ended(Outcome, u64),
}

/// 一顆「立即更新」按鈕的狀態。
#[derive(Debug, Clone)]
pub struct Refresh {
    action_id: &'static str,
    gap_ms: u64,
    state: State,
    /// 上一次真的送出要求的時間
    requested_ms: Option<u64>,
    last_result: String,
}

fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl Refresh {
    /// `action_id` 為 `manifest.toml` 中 `refresh = true` 的動作；`gap_ms` 為兩次要求的最短間隔
    /// （與資料來源的限制一致，至少 5 秒）。
    #[must_use]
    pub const fn new(action_id: &'static str, gap_ms: u64) -> Self {
        Self {
            action_id,
            gap_ms: if gap_ms < 5_000 { 5_000 } else { gap_ms },
            state: State::Idle,
            requested_ms: None,
            last_result: String::new(),
        }
    }

    /// 使用者按了更新。回傳 `true` 時由小工具送出要求；更新中或太快再按時為 `false`。
    /// 兩種情況 `on_action` 都要回傳 `true`（卡片會改變）。
    pub fn request(&mut self) -> bool {
        self.request_at(unix_now_ms())
    }

    /// [`Self::request`]，由呼叫端提供時間（測試用）。
    pub fn request_at(&mut self, now_ms: u64) -> bool {
        self.observe(now_ms);
        if matches!(self.state, State::Updating(_)) {
            return false;
        }
        // 上次失敗時可以馬上再試；系統時間往回調時不會一直擋著
        let failed = matches!(self.state, State::Ended(Outcome::Failed, _));
        if !failed
            && self
                .requested_ms
                .is_some_and(|at| at <= now_ms && now_ms - at < self.gap_ms)
        {
            self.state = State::Ended(Outcome::TooSoon, now_ms);
            return false;
        }
        self.requested_ms = Some(now_ms);
        self.state = State::Updating(now_ms);
        true
    }

    /// 讀取宿主寫入 [`RESULT_KEY`] 的結果；同一筆結果只算一次，沒有在更新時忽略。
    pub fn apply_result(&mut self, raw: Option<&str>) {
        let raw = raw.unwrap_or_default();
        if raw == self.last_result {
            return;
        }
        raw.clone_into(&mut self.last_result);
        if let Some(outcome) = Outcome::from_wire(raw) {
            self.finish(outcome);
        }
    }

    /// 結束這次更新（資料不經宿主回報、小工具自己知道結果時使用）；沒有在更新時不做任何事。
    pub fn finish(&mut self, outcome: Outcome) {
        self.finish_at(outcome, unix_now_ms());
    }

    fn finish_at(&mut self, outcome: Outcome, now_ms: u64) {
        if matches!(self.state, State::Updating(_)) {
            self.state = State::Ended(outcome, now_ms);
        }
    }

    /// 是否正在更新。
    #[must_use]
    pub const fn is_updating(&self) -> bool {
        matches!(self.state, State::Updating(_))
    }

    /// 這次更新開始的時間（UNIX ms）；沒有在更新時為 `None`。
    #[must_use]
    pub const fn started_ms(&self) -> Option<u64> {
        match self.state {
            State::Updating(at) => Some(at),
            _ => None,
        }
    }

    /// 推進時間：宿主太久沒有回應算失敗，說明到時收起。需要重繪時回傳 `true`。
    pub fn observe(&mut self, now_ms: u64) -> bool {
        // 遙測批次的時間可能比點擊早一點；早很多才是系統時間被往回調
        let past = |at: u64, limit: u64| {
            now_ms.saturating_sub(at) >= limit || at.saturating_sub(now_ms) >= TIMEOUT_MS
        };
        let next = match self.state {
            State::Updating(at) if past(at, TIMEOUT_MS) => State::Ended(Outcome::Failed, now_ms),
            State::Ended(_, at) if past(at, NOTE_MS) => State::Idle,
            same => same,
        };
        let changed = next != self.state;
        self.state = next;
        changed
    }

    /// `[refresh].mode = "on_wakeup"` 的小工具下一次該醒來的時間：與自己的預約取較早的一個。
    #[must_use]
    pub const fn next_wakeup(&self) -> Option<u64> {
        match self.state {
            State::Idle => None,
            State::Updating(at) => Some(at + TIMEOUT_MS),
            State::Ended(_, at) => Some(at + NOTE_MS),
        }
    }

    /// 放在更新時間、來源等次要文字位置的短句；平時與更新成功時為 `None`，維持原本的文字
    /// （成功由按鈕上的勾號表示）。
    #[must_use]
    pub const fn note(&self) -> Option<&'static str> {
        match self.state {
            State::Updating(_) => Some(crate::data_wait::UPDATING_TEXT),
            State::Ended(Outcome::Failed, _) => Some("更新失敗"),
            State::Ended(Outcome::TooSoon, _) => Some("剛更新過"),
            State::Ended(Outcome::Busy, _) => Some("請稍後再試"),
            State::Idle | State::Ended(Outcome::Done, _) => None,
        }
    }

    /// 更新按鈕：放在標題列（或沒有標題時的頁尾列）的最右邊。
    #[must_use]
    pub fn button(&self) -> UiNode {
        let icon = match self.state {
            State::Updating(_) => "refresh:busy",
            State::Ended(Outcome::Done, _) => "refresh:done",
            _ => "refresh:quiet",
        };
        UiNode::Button {
            action_id: self.action_id.to_string(),
            label: String::new(),
            icon: Some(icon.to_string()),
        }
        .with_size_hint(REFRESH_BUTTON_DIP)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 1_000_000;

    fn icon(refresh: &Refresh) -> String {
        refresh
            .button()
            .to_flat_nodes()
            .into_iter()
            .find_map(|node| match node.kind {
                deskkit_common::FlatNodeKind::Button { icon, .. } => icon,
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn a_click_updates_once_and_ends_with_the_host_result() {
        let mut r = Refresh::new("refresh", 20_000);
        assert_eq!((icon(&r).as_str(), r.note()), ("refresh:quiet", None));
        assert!(r.request_at(T));
        assert!(!r.request_at(T + 100), "更新中不重複要求");
        assert_eq!(
            (icon(&r).as_str(), r.note()),
            ("refresh:busy", Some("更新中…"))
        );
        let done = Outcome::Done.to_wire(1);
        r.apply_result(Some(&done));
        assert_eq!((icon(&r).as_str(), r.note()), ("refresh:done", None));
        assert!(!r.is_updating());
    }

    #[test]
    fn repeated_clicks_wait_for_the_interval_but_a_failure_can_retry() {
        let mut r = Refresh::new("refresh", 20_000);
        assert!(r.request_at(T));
        r.finish_at(Outcome::Done, T + 500);
        assert!(!r.request_at(T + 10_000));
        assert_eq!(r.note(), Some("剛更新過"));
        assert!(r.request_at(T + 20_000));
        r.finish_at(Outcome::Failed, T + 21_000);
        assert_eq!(r.note(), Some("更新失敗"));
        assert!(r.request_at(T + 22_000));
        // 系統時間往回調：不會卡在更新中，也不會一直擋著
        assert!(r.observe(5));
        assert!(r.request_at(6));
    }

    #[test]
    fn silence_becomes_a_failure_and_notes_go_away() {
        let mut r = Refresh::new("refresh", 0);
        assert!(r.request_at(T));
        assert_eq!(r.next_wakeup(), Some(T + TIMEOUT_MS));
        assert!(!r.observe(T - 1_000), "點擊前取樣的批次不算逾時");
        assert!(!r.observe(T + TIMEOUT_MS - 1));
        assert!(r.observe(T + TIMEOUT_MS));
        assert_eq!(r.note(), Some("更新失敗"));
        assert!(r.observe(T + TIMEOUT_MS + NOTE_MS));
        assert_eq!((r.note(), r.next_wakeup()), (None, None));
    }

    #[test]
    fn old_results_and_results_of_background_syncs_are_ignored() {
        let mut r = Refresh::new("refresh", 0);
        let old = Outcome::Failed.to_wire(1);
        r.apply_result(Some(&old));
        assert_eq!(r.note(), None);
        assert!(r.request_at(T));
        // 其他設定改變時，宿主會再送一次同樣的舊結果
        r.apply_result(Some(&old));
        assert!(r.is_updating());
        r.apply_result(None);
        assert!(r.is_updating());
        r.apply_result(Some(&Outcome::Busy.to_wire(2)));
        assert_eq!(r.note(), Some("請稍後再試"));
    }
}
