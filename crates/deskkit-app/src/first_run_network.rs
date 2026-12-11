//! 首次啟動：使用者關閉歡迎說明（或關閉管理中心）之前，不送出任何背景連網同步。
//!
//! 官方天氣、股價、行事曆、AI 用量小工具會在第一次 `on_wakeup` 要求宿主連網同步（例如天氣連到 Open-Meteo）。
//! 第一次啟動時使用者還沒看到任何說明，所以這些「非使用者點擊」的連網請求先保留（每個小工具每個動詞只留最新一筆），
//! 歡迎說明按「知道了」或管理中心關閉後再一次送出。使用者親手點擊觸發的同步不受影響。

#![forbid(unsafe_code)]

use std::sync::Mutex;

use deskkit_common::HOST_ACTION_SCHEME;
use deskkit_common::host_actions::host_action_verb;
use deskkit_runtime::{HostActionRequest, QueuedHostAction};

/// 會連網的背景同步動詞。
const NETWORK_SYNC_VERBS: [&str; 4] = ["weather/sync", "stocks/sync", "calendar/sync", "ai/fetch"];

/// `Some` = 保留中（內容為保留的請求：小工具 ID 與請求）；`None` = 已放行。
static HELD: Mutex<Option<Vec<(String, QueuedHostAction)>>> = Mutex::new(None);

fn with_held<T>(f: impl FnOnce(&mut Option<Vec<(String, QueuedHostAction)>>) -> T) -> T {
    let mut guard = HELD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&mut guard)
}

/// 開始保留（首次啟動、歡迎說明尚未關閉時呼叫）。
pub fn hold() {
    with_held(|held| {
        held.get_or_insert_with(Vec::new);
    });
}

/// 這個請求是否為背景（非使用者點擊）的連網同步；回傳動詞。
fn background_network_verb(action: &QueuedHostAction) -> Option<&str> {
    if action.user_gesture {
        return None;
    }
    let HostActionRequest::OpenUri(uri) = &action.request else {
        return None;
    };
    let verb = host_action_verb(uri.strip_prefix(HOST_ACTION_SCHEME)?);
    NETWORK_SYNC_VERBS.contains(&verb).then_some(verb)
}

/// 把要保留的請求放進 `held`（同一小工具同一動詞只留最新一筆），回傳現在就可以送出的請求。
fn split_actions(
    held: &mut Vec<(String, QueuedHostAction)>,
    widget_id: &str,
    actions: &[QueuedHostAction],
) -> Vec<QueuedHostAction> {
    let mut now = Vec::with_capacity(actions.len());
    for action in actions {
        match background_network_verb(action) {
            Some(verb) => {
                held.retain(|(id, prev)| {
                    id != widget_id || background_network_verb(prev) != Some(verb)
                });
                held.push((widget_id.to_string(), action.clone()));
            }
            None => now.push(action.clone()),
        }
    }
    now
}

/// 保留中時把背景連網同步留下，回傳現在可以送出的請求；未保留時原樣回傳。
#[must_use]
pub fn filter(widget_id: &str, actions: &[QueuedHostAction]) -> Vec<QueuedHostAction> {
    with_held(|held| match held.as_mut() {
        Some(held) => {
            let now = split_actions(held, widget_id, actions);
            if now.len() != actions.len() {
                tracing::debug!(widget_id, "首次啟動：背景連網同步保留到歡迎說明關閉後");
            }
            now
        }
        None => actions.to_vec(),
    })
}

/// 停止保留並取出保留的請求（之後的請求照常送出）。
#[must_use]
pub fn release() -> Vec<(String, QueuedHostAction)> {
    with_held(Option::take).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queued(uri: &str, user_gesture: bool) -> QueuedHostAction {
        QueuedHostAction {
            request: HostActionRequest::OpenUri(uri.to_string()),
            user_gesture,
        }
    }

    #[test]
    fn background_network_sync_waits_and_only_the_latest_is_kept() {
        let mut held = Vec::new();
        let first = [
            queued("deskkit-action://weather/sync?Taipei", false),
            queued("deskkit-action://notes/save?x", false),
        ];
        let now = split_actions(&mut held, "com.deskkit.weather", &first);
        assert_eq!(now.len(), 1, "本機動作照常送出");
        let second = [queued("deskkit-action://weather/sync?Tokyo", false)];
        assert_eq!(
            split_actions(&mut held, "com.deskkit.weather", &second).len(),
            0
        );
        assert_eq!(held.len(), 1, "同一小工具同一動詞只留最新一筆");
        assert!(matches!(
            &held[0].1.request,
            HostActionRequest::OpenUri(uri) if uri.ends_with("Tokyo")
        ));
        // 使用者親手點擊的同步不保留
        let clicked = [queued("deskkit-action://stocks/sync", true)];
        assert_eq!(
            split_actions(&mut held, "com.deskkit.stocks", &clicked).len(),
            1
        );
        // 外部連結不是背景同步
        let link = [queued("https://example.com", false)];
        assert_eq!(split_actions(&mut held, "com.example.x", &link).len(), 1);
    }

    #[test]
    fn nothing_is_held_unless_holding_and_release_returns_everything_once() {
        let action = [queued("deskkit-action://calendar/sync", false)];
        assert_eq!(filter("com.deskkit.calendar", &action).len(), 1);
        hold();
        assert_eq!(filter("com.deskkit.calendar", &action).len(), 0);
        let released = release();
        assert_eq!(released.len(), 1);
        assert_eq!(released[0].0, "com.deskkit.calendar");
        assert_eq!(release().len(), 0);
        assert_eq!(filter("com.deskkit.calendar", &action).len(), 1);
    }
}
