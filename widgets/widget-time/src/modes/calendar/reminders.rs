//! 行程開始前的提醒：把接下來的行程交給宿主預約通知。
//!
//! - 預約由宿主保存，卡片被收進堆疊或程式重新啟動都照樣提醒；這裡只在行程、設定或時區改變時調整。
//! - 每則以「哪一天幾點、叫什麼」的雜湊當 id：行程改期或取消後 id 不再出現，舊的提醒就取消。
//!   id 帶有 [`SHARED_ID_PREFIX`]，兩張行事曆卡片預約同一場時宿主只送一次。
//! - 沒有拿到完整的行程（更新中、來源暫時連不上）時不取消任何提醒。
//! - 全天行程沒有開始時間，不提醒；設定或行程出現時提醒時間已過的也不補。

use std::fmt::Write as _;

use deskkit_sdk::{
    ClickAction, MAX_PENDING_PER_INSTANCE, Notification, SHARED_ID_PREFIX, Urgency,
    host_cancel_notification, host_kv_set, host_schedule_notification,
};

use deskkit_sdk::time::Zone;

use super::mix;
use crate::events::{EventRow, EventsState, SyncStatus};
use crate::shared::{Env, MINUTE_MS};

/// 已預約的提醒（`id:送出時間`，逗號分隔）；只有雜湊，沒有行程名稱。
pub(crate) const EVENT_REMINDERS_KV_KEY: &str = "event_reminders";
/// 可選的提前時間（分鐘；同 `manifest.toml` 的 `event_reminder`）。
const LEADS: [(&str, u16); 3] = [("5", 5), ("10", 10), ("30", 30)];

/// 一則已交給宿主的提醒。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Planned {
    id: String,
    at_ms: u64,
}

/// 行程提醒的狀態。
#[derive(Debug, Default)]
pub(crate) struct EventReminders {
    /// 提前幾分鐘；`None` 為關閉
    lead: Option<u16>,
    /// 下一次時差變動（日光節約）：之後的行程用變動後的時差換算
    next_change: Option<(u64, i32)>,
    planned: Vec<Planned>,
    /// 最近一次寫進宿主 KV 的內容
    saved: String,
}

impl EventReminders {
    pub(crate) fn set_lead(&mut self, value: &str) {
        self.lead = LEADS
            .iter()
            .find(|(key, _)| *key == value)
            .map(|(_, minutes)| *minutes);
    }

    pub(crate) const fn set_next_change(&mut self, next: Option<(u64, i32)>) {
        self.next_change = next;
    }

    pub(crate) const fn is_on(&self) -> bool {
        self.lead.is_some()
    }

    /// 載入時：宿主還保存著哪些提醒。
    pub(crate) fn restore(&mut self, raw: &str) {
        self.planned = raw
            .split(',')
            .filter_map(|item| {
                let (id, at) = item.rsplit_once(':')?;
                Some(Planned {
                    id: id.to_string(),
                    at_ms: at.parse().ok()?,
                })
            })
            .take(MAX_PENDING_PER_INSTANCE)
            .collect();
        self.saved = raw.to_string();
    }

    /// 讓宿主保存的提醒與目前的行程一致；沒有差別時不跨越沙盒邊界。
    pub(crate) fn sync(&mut self, events: &EventsState, env: Env) {
        // 時間到了的由宿主送出，不必也不能再取消
        self.planned.retain(|p| p.at_ms > env.now_ms);
        let mut wanted = self.wanted(events, env);
        let complete = matches!(events.status, SyncStatus::Ok | SyncStatus::NoSource);
        if self.is_on() && !complete {
            // 只拿到一部分行程：不在這次結果裡的可能只是沒有讀到
            let kept: Vec<Planned> = self
                .planned
                .iter()
                .filter(|old| wanted.iter().all(|(w, _)| w.id != old.id))
                .cloned()
                .collect();
            wanted.truncate(MAX_PENDING_PER_INSTANCE.saturating_sub(kept.len()));
            wanted.extend(kept.into_iter().map(|old| (old, None)));
        }
        self.planned.retain(|old| {
            let keep = wanted.iter().any(|(w, _)| w.id == old.id);
            if !keep {
                let _ = host_cancel_notification(&old.id);
            }
            keep
        });
        for (plan, notification) in wanted {
            let Some(notification) = notification.filter(|_| !self.planned.contains(&plan)) else {
                continue;
            };
            // 宿主暫時不收（變更太頻繁）：不記為已預約，下一分鐘再試
            if host_schedule_notification(&plan.id, plan.at_ms, &notification).is_ok() {
                self.planned.retain(|old| old.id != plan.id);
                self.planned.push(plan);
            }
        }
        self.persist();
    }

    /// 接下來幾場行程的提醒，最早的在前。
    fn wanted(&self, events: &EventsState, env: Env) -> Vec<(Planned, Option<Notification>)> {
        let Some(lead) = self.lead else {
            return Vec::new();
        };
        let zone = Zone {
            offset: env.offset_minutes,
            next: self.next_change,
        };
        let mut all: Vec<(Planned, Option<Notification>)> = events
            .rows()
            .iter()
            .filter_map(|row| {
                let start = row.start?;
                let (hour, minute) = (start / 60, start % 60);
                let starts_at = zone.at(
                    row.day,
                    u8::try_from(hour).ok()?,
                    u8::try_from(minute).ok()?,
                );
                let at_ms = starts_at.checked_sub(u64::from(lead) * MINUTE_MS)?;
                (at_ms > env.now_ms).then(|| {
                    let id = event_id(row, start);
                    (Planned { id, at_ms }, Some(message(row, start, lead)))
                })
            })
            .collect();
        all.sort_by_key(|(plan, _)| plan.at_ms);
        all.dedup_by(|a, b| a.0.id == b.0.id);
        all.truncate(MAX_PENDING_PER_INSTANCE);
        all
    }

    fn persist(&mut self) {
        let mut state = String::new();
        for plan in &self.planned {
            let gap = if state.is_empty() { "" } else { "," };
            let _ = write!(state, "{gap}{}:{}", plan.id, plan.at_ms);
        }
        if state != self.saved && host_kv_set(EVENT_REMINDERS_KV_KEY, &state).is_ok() {
            self.saved = state;
        }
    }
}

/// 同一場行程在每張卡片上都是同一個 id：不含來源，兩個帳號都有的行程也只提醒一次。
fn event_id(row: &EventRow, start: u16) -> String {
    let seed = 0xcbf2_9ce4_8422_2325_u64;
    let hash = mix(mix(seed, &format!("{}@{start}", row.day)), &row.title);
    format!("{SHARED_ID_PREFIX}event-{hash:016x}")
}

fn message(row: &EventRow, start: u16, lead: u16) -> Notification {
    let mut body = format!("{}:{:02} 開始", start / 60, start % 60);
    if !row.location.is_empty() {
        let _ = write!(body, " · {}", row.location);
    }
    Notification {
        title: row.title.clone(),
        body,
        urgency: Urgency::Normal,
        on_click: ClickAction::RevealWidget,
        // 晚送出時最多到行程開始為止
        expires_after_secs: Some(u32::from(lead) * 60),
    }
}

#[cfg(test)]
mod tests {
    use deskkit_sdk::notify_stub::{NotifyCall, pending_notification_ids, take_notify_calls};

    use super::*;

    /// 2026-12-09 09:00 台北時間。
    const NOW: u64 = 1_796_778_000_000;
    const HOUR: u64 = 3_600_000;

    const fn env(now_ms: u64) -> Env {
        Env {
            now_ms,
            offset_minutes: 480,
        }
    }

    fn events(status: &str, rows: &str) -> EventsState {
        EventsState::parse(&format!("v1;tz=480;st={status};marks=20261201:0{rows}")).expect("wire")
    }

    fn on(lead: &str) -> EventReminders {
        let mut r = EventReminders::default();
        r.set_lead(lead);
        r
    }

    fn scheduled(calls: &[NotifyCall]) -> Vec<(u64, String, String)> {
        calls
            .iter()
            .filter_map(|c| match c {
                NotifyCall::Schedule {
                    at_ms,
                    notification,
                    ..
                } => Some((
                    *at_ms,
                    notification.title.clone(),
                    notification.body.clone(),
                )),
                _ => None,
            })
            .collect()
    }

    const REVIEW: &str = ";ev=20261209|1400|1530|g|設計評審|3F 會議室";

    #[test]
    fn off_by_default_and_all_day_or_started_events_never_remind() {
        let mut off = EventReminders::default();
        off.sync(&events("ok", REVIEW), env(NOW));
        off.set_lead("off");
        off.sync(&events("ok", REVIEW), env(NOW));
        assert_eq!(take_notify_calls(), []);
        let mut r = on("10");
        r.sync(
            &events(
                "ok",
                ";ev=20261209|A||i|冬至|;ev=20261209|0830|1000|g|已開始|;ev=20261209|0905|1000|g|來不及|",
            ),
            env(NOW),
        );
        assert_eq!(take_notify_calls(), []);
    }

    #[test]
    fn reminds_the_chosen_minutes_before_and_only_once() {
        let mut r = on("10");
        r.sync(&events("ok", REVIEW), env(NOW));
        let at = NOW + 5 * HOUR - 10 * MINUTE_MS;
        assert_eq!(
            scheduled(&take_notify_calls()),
            [(
                at,
                "設計評審".to_string(),
                "14:00 開始 · 3F 會議室".to_string()
            )]
        );
        // 之後每分鐘檢查：沒有改變就什麼都不做；時間過了也不重新預約、不取消
        for now in [NOW + MINUTE_MS, at, at + MINUTE_MS] {
            r.sync(&events("ok", REVIEW), env(now));
        }
        assert_eq!(take_notify_calls(), []);
        // 改提前時間：同一個 id 換時間
        let mut r = on("10");
        r.sync(&events("ok", REVIEW), env(NOW));
        r.set_lead("30");
        r.sync(&events("ok", REVIEW), env(NOW));
        assert_eq!(pending_notification_ids().len(), 1);
        let _ = take_notify_calls();
        r.set_lead("off");
        r.sync(&events("ok", REVIEW), env(NOW));
        assert_eq!(take_notify_calls().len(), 1);
        assert_eq!(pending_notification_ids(), Vec::<String>::new());
    }

    #[test]
    fn a_moved_or_cancelled_event_drops_its_old_reminder() {
        let mut r = on("5");
        r.sync(&events("ok", REVIEW), env(NOW));
        let old = pending_notification_ids();
        let moved = ";ev=20261209|1600|1730|g|設計評審|3F 會議室";
        // 更新中、連不上：舊的留著
        for status in ["err", "loading", "partial"] {
            r.sync(&events(status, ""), env(NOW + MINUTE_MS));
            assert_eq!(pending_notification_ids(), old, "{status}");
        }
        r.sync(&events("ok", moved), env(NOW + MINUTE_MS));
        let new = pending_notification_ids();
        assert!(new.len() == 1 && new != old);
        r.sync(&events("ok", ""), env(NOW + MINUTE_MS));
        assert_eq!(pending_notification_ids(), Vec::<String>::new());
        // 移除最後一個來源
        r.sync(&events("ok", REVIEW), env(NOW + MINUTE_MS));
        r.sync(&events("none", ""), env(NOW + MINUTE_MS));
        assert_eq!(pending_notification_ids(), Vec::<String>::new());
    }

    #[test]
    fn a_reloaded_card_keeps_or_cancels_what_the_host_still_holds() {
        let mut first = on("10");
        first.sync(&events("ok", REVIEW), env(NOW));
        let saved = first.saved.clone();
        assert!(!saved.contains("設計"), "名稱不寫進狀態");
        let _ = take_notify_calls();
        let mut same = on("10");
        same.restore(&saved);
        same.sync(&events("ok", REVIEW), env(NOW));
        assert_eq!(take_notify_calls(), []);
        let mut gone = on("10");
        gone.restore(&saved);
        // 剛載入還沒有行程：先不動
        gone.sync(&EventsState::default(), env(NOW));
        assert_eq!(take_notify_calls(), []);
        gone.sync(&events("ok", ""), env(NOW));
        assert_eq!(pending_notification_ids(), Vec::<String>::new());
    }

    #[test]
    fn plans_the_next_eight_and_uses_the_same_id_on_every_card() {
        let mut rows = String::new();
        for hour in 10..22 {
            let _ = write!(rows, ";ev=20261209|{hour}00||g|會議 {hour}|");
        }
        let mut r = on("5");
        r.sync(&events("ok", &rows), env(NOW));
        assert_eq!(pending_notification_ids().len(), MAX_PENDING_PER_INSTANCE);
        // 第一場提醒過後補上第九場
        r.sync(&events("ok", &rows), env(NOW + HOUR));
        let calls = scheduled(&take_notify_calls());
        assert_eq!(calls.last().map(|c| c.1.as_str()), Some("會議 18"));
        let row =
            |source| events("ok", &format!(";ev=20261209|1400||{source}|晨會|")).rows()[0].clone();
        assert_eq!(event_id(&row("g"), 840), event_id(&row("m"), 840));
        assert_ne!(event_id(&row("g"), 840), event_id(&row("g"), 841));
        assert!(event_id(&row("g"), 840).starts_with(SHARED_ID_PREFIX));
    }

    /// 日光節約開始後的行程用變動後的時差換算，不會晚一小時提醒。
    #[test]
    fn events_after_a_daylight_saving_switch_use_the_later_offset() {
        // 12/10 01:00 UTC 起由 +60 變成 +120
        let change = NOW + 24 * HOUR;
        let mut r = on("10");
        r.set_next_change(Some((change, 120)));
        r.sync(
            &events("ok", ";ev=20261209|1400||g|之前|;ev=20261210|1400||g|之後|"),
            Env {
                now_ms: NOW,
                offset_minutes: 60,
            },
        );
        let at: Vec<u64> = scheduled(&take_notify_calls())
            .iter()
            .map(|c| c.0)
            .collect();
        let lead = 10 * MINUTE_MS;
        // NOW 是 01:00 UTC：之前 13:00 UTC、之後 12:00 UTC
        assert_eq!(at, [NOW + 12 * HOUR - lead, change + 11 * HOUR - lead]);
    }

    /// 提醒時間以絕對時刻送給宿主：時區改變後同一場行程重新換算。
    #[test]
    fn a_new_time_zone_moves_the_reminder() {
        let mut r = on("10");
        r.sync(&events("ok", REVIEW), env(NOW));
        let _ = take_notify_calls();
        r.sync(
            &events("ok", REVIEW),
            Env {
                now_ms: NOW,
                offset_minutes: 540,
            },
        );
        let calls = scheduled(&take_notify_calls());
        assert_eq!(calls[0].0, NOW + 4 * HOUR - 10 * MINUTE_MS);
        assert_eq!(pending_notification_ids().len(), 1);
    }
}
