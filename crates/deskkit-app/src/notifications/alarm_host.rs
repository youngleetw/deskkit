//! 鬧鐘的宿主部分：響鈴中的鬧鐘、稍後提醒、沒有回應，以及把結果交回小工具。
//!
//! 小工具只負責排程（manifest `[notifications] style = "alarm"`）；響了之後由這裡處理，所以卡片收在
//! 堆疊裡沒有載入、或通知上的按鈕被按下時，結果都不會漏掉。這裡不播放聲音，鈴聲由 Windows 通知負責。

use std::collections::{BTreeSet, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};
use std::path::Path;

use deskkit_common::notify_policy::{
    ALARM_RING_MS, ClickAction, LATE_GRACE_MS, MAX_BODY_CHARS, Notification, NotifyOutcome,
    ScheduledNotification, Urgency, sanitize_text,
};
use deskkit_common::{AlarmButton, ui_copy};
use deskkit_desktop::system_toast::{AlarmSound, ToastAlarm, ToastReply};
use deskkit_runtime::WasmComponentHost;

use super::{Delivered, Notifier, NotifyCenter, Outgoing};
use crate::{ActiveWidget, PackageRegistry, PersistedLayout, load_package_sandbox};

/// 設定讀不到或不合理時的稍後提醒分鐘數。
const DEFAULT_SNOOZE_MINUTES: u64 = 10;
/// 有鬧鐘被遊戲留住時，多久看一次遊戲結束了沒有（與全螢幕時的喚醒間隔相同）。
const GAME_CHECK_MS: u64 = 500;
/// 遊戲結束後的通知在通知中心留多久。
const HELD_NOTICE_SECS: u32 = 12 * 3_600;
/// 遊戲結束後的通知最多列出幾個鬧鐘。
const HELD_LISTED: usize = 3;

/// 一個正在響的鬧鐘。
#[derive(Debug, Clone)]
struct Ringing {
    entry: ScheduledNotification,
    /// 對應的 Windows 通知
    token: u64,
    /// 到這個時間還沒有人理會就收掉
    until_ms: u64,
}

/// 響鈴中的鬧鐘與待辦事項（純資料）。
#[derive(Debug, Default)]
pub(super) struct AlarmDesk {
    ringing: Vec<Ringing>,
    /// 要從畫面上收掉的通知標籤
    hide: Vec<String>,
    /// 有新結果、要交給小工具的實例
    changed: BTreeSet<String>,
    /// 剛開始響的實例（卡片輕輕提示一次）
    rung: BTreeSet<String>,
    /// 玩遊戲時到期、沒有響的鬧鐘：遊戲結束後用一則通知說明
    held: Vec<ScheduledNotification>,
    /// 上次查詢遊戲的時間
    game_checked_ms: u64,
}

impl NotifyCenter {
    /// 到期的鬧鐘能不能響；不能時記下「沒有響」並回傳 `false`。
    pub(super) fn may_ring(&mut self, entry: &ScheduledNotification, now_ms: u64) -> bool {
        let widget_id = entry.widget_id();
        let allowed =
            self.store.allows(widget_id) && self.limiter.admit_alarm(widget_id, now_ms).is_ok();
        if !allowed {
            self.alarm_dropped(entry, now_ms);
        }
        allowed
    }

    /// 記下沒有響的鬧鐘。
    pub(super) fn alarm_dropped(&mut self, entry: &ScheduledNotification, now_ms: u64) {
        tracing::info!(instance = %entry.instance_key, "鬧鐘沒有響：逾時、超出上限或通知已關閉");
        self.record(entry, NotifyOutcome::Dropped, entry.at_ms, now_ms);
    }

    /// 玩全螢幕遊戲時到期的鬧鐘不響，遊戲結束後用一則無聲的通知說明（不補響）。
    ///
    /// 沒有響的結果立刻記下並存檔：之後結束 `DeskKit`、睡眠或當機，卡片上都有標示。
    /// `playing` 只在有鬧鐘到期、或有鬧鐘被留住時才會呼叫，每次最多一次。
    pub(super) fn hold_during_games(
        &mut self,
        quiet: impl Fn(&str) -> bool,
        playing: impl FnOnce() -> bool,
        now_ms: u64,
    ) {
        let (due, others): (Vec<Outgoing>, Vec<Outgoing>) = std::mem::take(&mut self.outbox)
            .into_iter()
            .partition(|o| o.alarm.is_some() && quiet(&o.instance_key));
        self.outbox = others;
        let waited = now_ms.abs_diff(self.alarms.game_checked_ms) >= GAME_CHECK_MS;
        if due.is_empty() && (self.alarms.held.is_empty() || !waited) {
            return;
        }
        self.alarms.game_checked_ms = now_ms;
        if !playing() {
            self.outbox.extend(due);
            self.explain_held();
            return;
        }
        for entry in due.into_iter().filter_map(|o| o.alarm) {
            tracing::info!(instance = %entry.instance_key, "鬧鐘沒有響：正在玩全螢幕遊戲");
            self.record(&entry, NotifyOutcome::InGame, entry.at_ms, now_ms);
            self.alarms.held.push(entry);
        }
    }

    /// 遊戲結束了：被留住的鬧鐘合成一則通知。
    fn explain_held(&mut self) {
        let mut held = std::mem::take(&mut self.alarms.held);
        held.retain(|entry| self.store.allows(entry.widget_id()));
        let Some(first) = held.first() else {
            return;
        };
        let count = held.len().to_string();
        let mut lines: Vec<String> = held
            .iter()
            .take(HELD_LISTED)
            .map(|entry| {
                let n = &entry.notification;
                if n.body.is_empty() || n.body == ui_copy::ALARM_NO_LABEL {
                    n.title.clone()
                } else {
                    format!("{} {}", n.title, n.body)
                }
            })
            .collect();
        if held.len() > HELD_LISTED {
            lines.push(ui_copy::ALARM_HELD_MORE.replace("{count}", &count));
        }
        self.outbox.push(Outgoing {
            instance_key: first.instance_key.clone(),
            notification: Notification {
                title: ui_copy::ALARM_HELD_TITLE.replace("{count}", &count),
                body: sanitize_text(&lines.join("；"), MAX_BODY_CHARS),
                urgency: Urgency::Normal,
                on_click: ClickAction::RevealWidget,
                expires_after_secs: Some(HELD_NOTICE_SECS),
            },
            alarm: None,
            silent: true,
        });
    }

    /// 鬧鐘的通知已經送出。
    fn alarm_shown(&mut self, entry: ScheduledNotification, token: u64, now_ms: u64) {
        let outcome = if now_ms.saturating_sub(entry.at_ms) > LATE_GRACE_MS {
            NotifyOutcome::Late
        } else {
            NotifyOutcome::Fired
        };
        self.record(&entry, outcome, entry.at_ms, now_ms);
        self.alarms.rung.insert(entry.instance_key.clone());
        self.alarms
            .ringing
            .retain(|r| (&r.entry.instance_key, &r.entry.id) != (&entry.instance_key, &entry.id));
        self.alarms.ringing.push(Ringing {
            entry,
            token,
            until_ms: now_ms.saturating_add(ALARM_RING_MS),
        });
    }

    fn record(
        &mut self,
        entry: &ScheduledNotification,
        outcome: NotifyOutcome,
        at_ms: u64,
        now_ms: u64,
    ) {
        self.store
            .record(&entry.instance_key, &entry.id, outcome, at_ms, now_ms);
        self.alarms.changed.insert(entry.instance_key.clone());
        self.mark_dirty(now_ms);
        // 結果和排程同時寫入：此時被強制結束，重新啟動也不會少一筆或再響一次
        self.save_now = true;
    }

    fn ringing_key(&self, token: u64) -> Option<&str> {
        let r = self.alarms.ringing.iter().find(|r| r.token == token)?;
        Some(&r.entry.instance_key)
    }

    /// 使用者（或 Windows）處理了一則響鈴中的通知；回傳是否真的有在響。
    fn answer(&mut self, token: u64, reply: ToastReply, snooze_minutes: u64, now_ms: u64) -> bool {
        let Some(at) = self.alarms.ringing.iter().position(|r| r.token == token) else {
            return false;
        };
        let mut entry = self.alarms.ringing.remove(at).entry;
        self.alarms
            .hide
            .push(alarm_tag(&entry.instance_key, &entry.id));
        match reply {
            ToastReply::Snooze => {
                entry.at_ms = now_ms.saturating_add(snooze_minutes * 60_000);
                self.record(&entry, NotifyOutcome::Snoozed, entry.at_ms, now_ms);
                self.schedule.put_back(entry);
            }
            ToastReply::Dismiss | ToastReply::Open => {
                self.record(&entry, NotifyOutcome::Dismissed, entry.at_ms, now_ms);
            }
            ToastReply::TimedOut => {
                self.record(&entry, NotifyOutcome::Unanswered, entry.at_ms, now_ms);
            }
        }
        true
    }

    /// 小工具自己取消（卡片上按了「關閉」或「稍後」）：收掉通知並停止鈴聲。
    pub(super) fn stop_from_card(&mut self, instance_key: &str, id: Option<&str>, now_ms: u64) {
        let mine = |r: &Ringing| {
            r.entry.instance_key == instance_key && id.is_none_or(|id| r.entry.id == id)
        };
        let (stopped, kept) = std::mem::take(&mut self.alarms.ringing)
            .into_iter()
            .partition(mine);
        self.alarms.ringing = kept;
        let stopped: Vec<Ringing> = stopped;
        for r in stopped {
            self.alarms
                .hide
                .push(alarm_tag(&r.entry.instance_key, &r.entry.id));
            self.record(&r.entry, NotifyOutcome::Dismissed, r.entry.at_ms, now_ms);
        }
    }

    /// 響太久沒有人理會的收掉。
    pub(super) fn expire_ringing(&mut self, now_ms: u64) {
        let latest = now_ms.saturating_add(ALARM_RING_MS);
        for r in &mut self.alarms.ringing {
            // 系統時間往回調時不可以響更久
            r.until_ms = r.until_ms.min(latest);
        }
        let due: Vec<u64> = self
            .alarms
            .ringing
            .iter()
            .filter(|r| r.until_ms <= now_ms)
            .map(|r| r.token)
            .collect();
        for token in due {
            self.answer(token, ToastReply::TimedOut, 0, now_ms);
        }
    }

    /// 程式要結束了：通知上的按鈕不再有作用，全部收掉並記為沒有回應。
    fn stop_all_ringing(&mut self, now_ms: u64) {
        let tokens: Vec<u64> = self.alarms.ringing.iter().map(|r| r.token).collect();
        for token in tokens {
            self.answer(token, ToastReply::TimedOut, 0, now_ms);
        }
    }

    /// 只保留 `keep(實例鍵)` 的結果與響鈴。
    pub(super) fn retain_alarms(&mut self, keep: impl Fn(&str) -> bool, now_ms: u64) {
        let before = self.store.events.len();
        self.store.events.retain(|key, _| keep(key));
        if self.store.events.len() != before {
            self.mark_dirty(now_ms);
        }
        let hide = &mut self.alarms.hide;
        self.alarms.ringing.retain(|r| {
            let kept = keep(&r.entry.instance_key);
            if !kept {
                hide.push(alarm_tag(&r.entry.instance_key, &r.entry.id));
            }
            kept
        });
        self.alarms.changed.retain(|key| keep(key));
        self.alarms.rung.retain(|key| keep(key));
        self.alarms.held.retain(|entry| keep(&entry.instance_key));
    }

    /// 上次結束時還在響的：補記為沒有回應。
    pub(super) fn recover_interrupted(&mut self, now_ms: u64) {
        let keys = self.store.close_interrupted(now_ms);
        if !keys.is_empty() {
            self.alarms.changed.extend(keys);
            self.mark_dirty(now_ms);
        }
    }

    pub(super) fn has_alarm_state(&self) -> bool {
        !(self.store.events.is_empty()
            && self.alarms.ringing.is_empty()
            && self.alarms.held.is_empty())
    }

    pub(super) fn alarm_wake_ms(&self) -> Option<u64> {
        if !(self.alarms.hide.is_empty() && self.alarms.changed.is_empty()) {
            return Some(0);
        }
        let held = (!self.alarms.held.is_empty())
            .then(|| self.alarms.game_checked_ms.saturating_add(GAME_CHECK_MS));
        let ringing = self.alarms.ringing.iter().map(|r| r.until_ms);
        ringing.chain(held).min()
    }
}

/// 通知中心的標籤：同一個實例的兩個鬧鐘各有自己的通知。
pub(super) fn alarm_tag(instance_key: &str, id: &str) -> String {
    let hash = |text: &str| {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        hasher.finish()
    };
    format!("{:016x}:{:016x}", hash(instance_key), hash(id))
}

/// 把新結果交給小工具所需的桌面狀態。
pub(crate) struct AlarmTargets<'a> {
    pub now_ms: u64,
    pub widgets: &'a mut [ActiveWidget],
    pub persisted: &'a PersistedLayout,
    pub registry: &'a PackageRegistry,
    pub wasm_host: &'a WasmComponentHost,
    pub configs_dir: &'a Path,
}

impl Notifier {
    /// 讀取一個實例的設定值；`pick` 決定要哪一個鍵。
    fn alarm_setting(
        registry: &PackageRegistry,
        configs_dir: &Path,
        instance_key: &str,
        pick: impl Fn(&deskkit_common::ManifestNotificationsSection) -> &str,
    ) -> Option<String> {
        let manifest = &registry
            .get(deskkit_common::package_of(instance_key))?
            .manifest;
        let key = pick(manifest.notifications.as_ref()?);
        crate::load_widget_config_dpapi(configs_dir, manifest, instance_key).remove(key)
    }

    /// 這個鬧鐘是否設定成玩遊戲時不響；讀不到設定時照常響。
    pub(super) fn quiet_in_games(
        registry: &PackageRegistry,
        configs_dir: &Path,
        instance_key: &str,
    ) -> bool {
        Self::alarm_setting(registry, configs_dir, instance_key, |n| &n.games_setting)
            .is_some_and(|value| value.trim() == "true")
    }

    /// 鬧鐘通知的按鈕與聲音。
    pub(super) fn alarm_style(
        registry: &PackageRegistry,
        configs_dir: &Path,
        instance_key: &str,
    ) -> ToastAlarm {
        let buttons = registry
            .get(deskkit_common::package_of(instance_key))
            .and_then(|p| p.manifest.notifications.as_ref())
            .map(|n| n.actions.clone())
            .unwrap_or_default();
        let label =
            |button: AlarmButton, text: &str| buttons.contains(&button).then(|| text.to_string());
        let sound = Self::alarm_setting(registry, configs_dir, instance_key, |n| &n.sound_setting);
        ToastAlarm {
            snooze: label(AlarmButton::Snooze, ui_copy::ALARM_SNOOZE),
            dismiss: label(AlarmButton::Dismiss, ui_copy::ALARM_DISMISS),
            sound: match sound.as_deref() {
                Some("chime") => AlarmSound::Chime,
                Some("silent") => AlarmSound::Silent,
                _ => AlarmSound::Loop,
            },
        }
    }

    /// 通知送出後記下結果；`shown` 為 `false` 時（Windows 關閉了通知、沒有任何管道）記為沒有響。
    pub(super) fn alarm_delivered(
        &self,
        entry: ScheduledNotification,
        token: u64,
        shown: bool,
        now_ms: u64,
    ) {
        let mut center = self.center.lock();
        if shown {
            center.alarm_shown(entry, token, now_ms);
        } else {
            center.alarm_dropped(&entry, now_ms);
        }
    }

    /// 稍後才知道通知沒有送出去，系統匣也無法使用：改記為沒有響。
    pub(super) fn alarm_failed(&self, d: &Delivered, now_ms: u64) {
        let mut center = self.center.lock();
        let Some(at) = center
            .alarms
            .ringing
            .iter()
            .position(|r| r.token == d.token)
        else {
            return;
        };
        let entry = center.alarms.ringing.remove(at).entry;
        center.alarm_dropped(&entry, now_ms);
    }

    /// 處理使用者對通知的回應；點了通知本身的另外排進點擊清單（讓桌面帶到那張卡片）。
    pub(super) fn take_replies(
        &mut self,
        now_ms: u64,
        registry: &PackageRegistry,
        configs_dir: &Path,
    ) {
        for (token, reply) in self.toast.take_replies() {
            if reply == ToastReply::Open {
                self.clicks.push(token);
            }
            let mut center = self.center.lock();
            let minutes = match (reply, center.ringing_key(token)) {
                (ToastReply::Snooze, Some(key)) => {
                    Self::alarm_setting(registry, configs_dir, key, |n| &n.snooze_setting)
                        .and_then(|v| v.trim().parse::<u64>().ok())
                        .filter(|m| (1..=60).contains(m))
                        .unwrap_or(DEFAULT_SNOOZE_MINUTES)
                }
                _ => 0,
            };
            center.answer(token, reply, minutes, now_ms);
        }
    }

    /// 系統匣通知被點擊：等同點了通知本身。
    pub(super) fn tray_answer(&self, token: u64) {
        self.center
            .lock()
            .answer(token, ToastReply::Open, 0, crate::current_unix_ms());
    }

    /// 收掉已經處理過的通知。
    pub(super) fn hide_answered(&self) {
        let tags = std::mem::take(&mut self.center.lock().alarms.hide);
        for tag in tags {
            self.toast.hide(tag);
        }
    }

    /// 程式要結束（或 Windows 要登出）：收掉還在響的鬧鐘。
    pub(super) fn silence(&self) {
        self.center
            .lock()
            .stop_all_ringing(crate::current_unix_ms());
        self.hide_answered();
    }

    /// 比對時區；變動時重排所有鬧鐘（包含收在堆疊裡、沒有載入的），回傳是否變動。
    ///
    /// 日光節約的下一次變動也在這裡更新，鬧鐘據此事先排好變動之後的時間。
    pub(crate) fn sync_time_zone(
        &mut self,
        persisted: &PersistedLayout,
        registry: &PackageRegistry,
    ) -> bool {
        let moved = deskkit_runtime::set_host_utc_offset_minutes(
            deskkit_connect::local_utc_offset_minutes(),
        );
        let now_ms = crate::current_unix_ms();
        let ahead = if moved || now_ms.abs_diff(self.zone_checked_ms) >= 6 * 3_600_000 {
            self.zone_checked_ms = now_ms;
            deskkit_runtime::set_host_next_utc_change(deskkit_connect::next_utc_offset_change(
                now_ms,
            ))
        } else {
            false
        };
        if moved || ahead {
            let alarms = persisted.enabled_widgets.iter().filter(|key| {
                registry
                    .get(deskkit_common::package_of(key))
                    .is_some_and(|p| p.manifest.rings_like_an_alarm())
            });
            self.center.lock().alarms.changed.extend(alarms.cloned());
        }
        moved
    }

    /// 把新的結果交給小工具並讓它排下一次：桌面上的卡片、暫存的堆疊成員，或暫時載入沒有顯示的成員。
    pub(crate) fn push_alarm_results(&mut self, to: &mut AlarmTargets<'_>) {
        let (changed, rung) = {
            let mut center = self.center.lock();
            if center.alarms.changed.is_empty() {
                return;
            }
            (
                std::mem::take(&mut center.alarms.changed),
                std::mem::take(&mut center.alarms.rung),
            )
        };
        for key in changed {
            if let Some(w) = to.widgets.iter_mut().find(|w| w.id() == key) {
                let kv = crate::serialize_config_kv(&w.config_values);
                let _ = w.sandbox.on_config_changed(&kv);
                let _ = w.sandbox.on_wakeup(to.now_ms);
                w.next_wakeup_due_ms = 0;
                w.dirty = true;
                if rung.contains(&key) {
                    w.animator.start_attention_pulse();
                }
                continue;
            }
            if crate::stack_desktop::wake_parked(to.widgets, &key, to.now_ms) {
                continue;
            }
            if !to.persisted.enabled_widgets.contains(&key) {
                continue;
            }
            let Some(pkg) = to.registry.get(deskkit_common::package_of(&key)) else {
                continue;
            };
            match load_package_sandbox(to.wasm_host, pkg, &key, to.configs_dir) {
                Ok((mut sandbox, _)) => {
                    let _ = sandbox.on_wakeup(to.now_ms);
                    sandbox.flush_storage();
                }
                Err(err) => {
                    tracing::warn!(instance = %key, error = %err, "無法載入鬧鐘以排下一次響鈴");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_common::notify_policy::NotifyStore;

    const KEY: &str = "com.deskkit.alarm";
    const T0: u64 = 1_800_000_000_000;
    /// 超過合併寫檔的等待時間。
    const SAVE_WAIT: u64 = 10_000;

    fn alarm(id: &str, at_ms: u64) -> ScheduledNotification {
        ScheduledNotification {
            instance_key: KEY.to_string(),
            id: id.to_string(),
            at_ms,
            notification: Notification {
                title: "鬧鐘 07:30".to_string(),
                body: "起床".to_string(),
                urgency: Urgency::TimeSensitive,
                on_click: ClickAction::RevealWidget,
                expires_after_secs: Some(300),
            },
            alarm: true,
        }
    }

    /// 啟動穩定期已過的通知中心。
    fn center() -> NotifyCenter {
        NotifyCenter::new(NotifyStore::default(), T0 - 60_000)
    }

    /// 送出到期的鬧鐘（假的通知管道，不出聲）；識別碼從 `first` 起算。
    fn ring(c: &mut NotifyCenter, now_ms: u64, first: u64) -> usize {
        c.poll(now_ms);
        let out = c.take_outbox();
        let count = out.len();
        for (token, o) in (first..).zip(out) {
            c.alarm_shown(o.alarm.expect("alarm"), token, now_ms);
        }
        count
    }

    fn outcomes(c: &NotifyCenter) -> Vec<(String, NotifyOutcome, u64)> {
        let events = c.store.events.get(KEY).cloned().unwrap_or_default();
        events
            .into_iter()
            .map(|e| (e.id, e.outcome, e.at_ms))
            .collect()
    }

    #[test]
    fn four_alarms_within_five_minutes_all_ring() {
        let mut c = center();
        for i in 0..4 {
            let entry = alarm(&format!("a{i}"), T0 + i * 60_000);
            assert!(c.schedule_entry(entry, T0 - 1).is_ok());
        }
        for i in 0..4 {
            assert_eq!(ring(&mut c, T0 + i * 60_000, i), 1, "{i}");
        }
        assert!(outcomes(&c).iter().all(|e| e.1 == NotifyOutcome::Fired));
        assert_eq!(c.alarms.ringing.len(), 4);
    }

    #[test]
    fn snoozing_moves_the_same_alarm_and_rings_again() {
        let mut c = center();
        c.schedule_entry(alarm("a", T0), T0 - 1).expect("schedule");
        assert_eq!(ring(&mut c, T0, 1), 1);
        assert!(c.answer(1, ToastReply::Snooze, 10, T0 + 5_000));
        let again = T0 + 605_000;
        assert_eq!(c.schedule.next_due_ms(), Some(again));
        assert_eq!(c.alarms.hide, [alarm_tag(KEY, "a")]);
        assert_eq!(ring(&mut c, again, 2), 1);
        assert!(c.answer(2, ToastReply::Dismiss, 0, again + 1_000));
        // 同一則通知稍後又送來「已關閉」：沒有作用
        assert!(!c.answer(2, ToastReply::Dismiss, 0, again + 2_000));
        let got = outcomes(&c);
        let kinds: Vec<_> = got.iter().map(|e| e.1).collect();
        assert_eq!(
            kinds,
            [
                NotifyOutcome::Fired,
                NotifyOutcome::Snoozed,
                NotifyOutcome::Fired,
                NotifyOutcome::Dismissed
            ]
        );
        assert_eq!(got[1].2, again);
        assert!(c.schedule.is_empty());
    }

    #[test]
    fn ringing_ends_by_itself_after_five_minutes() {
        let mut c = center();
        c.schedule_entry(alarm("a", T0), T0 - 1).expect("schedule");
        ring(&mut c, T0, 1);
        c.alarms.changed.clear();
        assert!(c.take_save(T0).is_some());
        assert_eq!(c.next_wake_ms(), Some(T0 + ALARM_RING_MS), "不多醒一次");
        c.expire_ringing(T0 + ALARM_RING_MS - 1);
        assert_eq!(c.alarms.ringing.len(), 1);
        c.expire_ringing(T0 + ALARM_RING_MS);
        assert!(c.alarms.ringing.is_empty());
        assert_eq!(
            outcomes(&c).last().map(|e| e.1),
            Some(NotifyOutcome::Unanswered)
        );
        assert_eq!(c.next_wake_ms(), Some(0), "要收掉通知並告訴小工具");
    }

    #[test]
    fn waking_up_late_rings_or_reports_the_miss() {
        for (late_ms, expected) in [
            (4 * 60_000, NotifyOutcome::Late),
            (6 * 60_000, NotifyOutcome::Dropped),
            (30_000, NotifyOutcome::Fired),
        ] {
            let mut c = center();
            c.schedule_entry(alarm("a", T0), T0 - 1).expect("schedule");
            ring(&mut c, T0 + late_ms, 1);
            assert_eq!(outcomes(&c), [("a".to_string(), expected, T0)], "{late_ms}");
        }
    }

    /// 到期時正在玩遊戲（替身）：回傳真的會響的數量。
    fn ring_with(c: &mut NotifyCenter, now_ms: u64, quiet: bool, playing: bool) -> usize {
        c.poll(now_ms);
        c.hold_during_games(|_| quiet, || playing, now_ms);
        c.outbox.iter().filter(|o| o.alarm.is_some()).count()
    }

    #[test]
    fn two_alarms_during_a_game_give_one_silent_notice_afterwards() {
        let mut c = center();
        c.schedule_entry(alarm("a", T0), T0 - 1).expect("schedule");
        let mut second = alarm("b", T0 + 60_000);
        second.notification.title = "鬧鐘 07:31".to_string();
        second.notification.body = ui_copy::ALARM_NO_LABEL.to_string();
        c.schedule_entry(second, T0 - 1).expect("schedule");
        for at in [T0, T0 + 60_000] {
            assert_eq!(ring_with(&mut c, at, true, true), 0);
            assert_eq!(c.outbox, [], "遊戲上面沒有通知");
        }
        let kinds: Vec<_> = outcomes(&c).iter().map(|e| e.1).collect();
        assert_eq!(kinds, [NotifyOutcome::InGame, NotifyOutcome::InGame]);
        // 還在玩：什麼都不送；結束後只有一則，不出聲也不補響
        c.hold_during_games(|_| true, || true, T0 + 120_000);
        assert_eq!(c.outbox, []);
        c.hold_during_games(|_| true, || false, T0 + 121_000);
        let out = c.take_outbox();
        assert_eq!(out.len(), 1);
        assert!(out[0].silent && out[0].alarm.is_none());
        assert_eq!(out[0].notification.title, "玩遊戲時有 2 個鬧鐘沒有響");
        assert_eq!(out[0].notification.body, "鬧鐘 07:30 起床；鬧鐘 07:31");
        c.hold_during_games(|_| true, || false, T0 + 122_000);
        assert_eq!(c.outbox, [], "只說一次");
        assert!(c.schedule.is_empty());
    }

    #[test]
    fn many_held_alarms_are_summed_up() {
        let mut c = center();
        for i in 0..5 {
            let entry = alarm(&format!("a{i}"), T0);
            c.schedule_entry(entry, T0 - 1).expect("schedule");
        }
        ring_with(&mut c, T0, true, true);
        let held = c.alarms.held.len();
        c.hold_during_games(|_| true, || false, T0 + 1_000);
        let out = c.take_outbox();
        assert!(held > HELD_LISTED, "{held}");
        assert!(
            out[0]
                .notification
                .body
                .ends_with(&format!("；…等 {held} 個"))
        );
    }

    #[test]
    fn without_a_game_or_with_the_switch_off_the_alarm_rings() {
        for (quiet, playing) in [(true, false), (false, true), (false, false)] {
            let mut c = center();
            c.schedule_entry(alarm("a", T0), T0 - 1).expect("schedule");
            assert_eq!(ring_with(&mut c, T0, quiet, playing), 1);
            assert!(c.alarms.held.is_empty());
        }
    }

    #[test]
    fn a_snoozed_alarm_is_held_back_too() {
        let mut c = center();
        c.schedule_entry(alarm("a", T0), T0 - 1).expect("schedule");
        ring(&mut c, T0, 1);
        c.answer(1, ToastReply::Snooze, 10, T0 + 5_000);
        let again = T0 + 605_000;
        assert_eq!(ring_with(&mut c, again, true, true), 0);
        let last = outcomes(&c).pop().map(|e| (e.1, e.2));
        assert_eq!(last, Some((NotifyOutcome::InGame, again)));
    }

    #[test]
    fn a_game_that_starts_while_an_alarm_rings_does_not_stop_it() {
        let mut c = center();
        c.schedule_entry(alarm("a", T0), T0 - 1).expect("schedule");
        ring(&mut c, T0, 1);
        c.hold_during_games(|_| true, || true, T0 + 1_000);
        assert_eq!(c.alarms.ringing.len(), 1);
        assert!(c.alarms.hide.is_empty() && c.alarms.held.is_empty());
    }

    #[test]
    fn a_restart_while_held_back_keeps_the_mark_and_does_not_ring() {
        let mut c = center();
        c.schedule_entry(alarm("a", T0), T0 - 1).expect("schedule");
        ring_with(&mut c, T0, true, true);
        let raw = c.take_save(T0).expect("saved at once").to_json();
        let start = T0 + 60_000;
        let mut next = NotifyCenter::new(NotifyStore::from_json(&raw), start);
        next.recover_interrupted(start);
        assert_eq!(ring(&mut next, start + 5_000, 1), 0);
        assert_eq!(outcomes(&next), [("a".into(), NotifyOutcome::InGame, T0)]);
    }

    #[test]
    fn games_are_only_looked_for_when_an_alarm_needs_it() {
        let calls = std::cell::Cell::new(0);
        let ask = |playing: bool| {
            calls.set(calls.get() + 1);
            playing
        };
        let mut c = center();
        c.schedule_entry(alarm("a", T0), T0 - 1).expect("schedule");
        let _ = c.take_save(T0 + SAVE_WAIT);
        assert_eq!(c.next_wake_ms(), Some(T0), "只等鬧鐘本身");
        c.hold_during_games(|_| true, || ask(true), T0 - 1);
        assert_eq!(calls.get(), 0);
        c.poll(T0);
        c.hold_during_games(|_| true, || ask(true), T0);
        assert_eq!(calls.get(), 1);
        c.alarms.changed.clear();
        let _ = c.take_save(T0);
        assert_eq!(c.next_wake_ms(), Some(T0 + GAME_CHECK_MS));
        c.hold_during_games(|_| true, || ask(true), T0 + 100);
        assert_eq!(calls.get(), 1, "還沒到下一次查詢");
        c.hold_during_games(|_| true, || ask(false), T0 + GAME_CHECK_MS);
        assert_eq!(calls.get(), 2);
        c.take_outbox();
        assert_eq!(c.next_wake_ms(), None, "結束後不再醒來");
    }

    #[test]
    fn a_removed_card_or_muted_widget_gets_no_notice() {
        for removed in [true, false] {
            let mut c = center();
            c.schedule_entry(alarm("a", T0), T0 - 1).expect("schedule");
            ring_with(&mut c, T0, true, true);
            if removed {
                c.retain_alarms(|_| false, T0);
            } else {
                c.set_enabled(None, false);
            }
            c.hold_during_games(|_| true, || false, T0 + 1_000);
            assert_eq!(c.outbox, []);
        }
    }

    #[test]
    fn an_alarm_missed_while_deskkit_was_closed_is_reported_after_the_start() {
        let mut c = center();
        c.schedule_entry(alarm("a", T0), T0 - 1).expect("schedule");
        let raw = c.to_store().to_json();
        let start = T0 + 3_600_000;
        let mut next = NotifyCenter::new(NotifyStore::from_json(&raw), start);
        assert_eq!(ring(&mut next, start + 5_000, 1), 0);
        assert_eq!(outcomes(&next)[0].1, NotifyOutcome::Dropped);
        assert!(next.alarms.changed.contains(KEY));
    }

    #[test]
    fn switched_off_notifications_do_not_ring_and_say_so() {
        let mut c = center();
        c.set_enabled(Some(KEY), false);
        c.schedule_entry(alarm("a", T0), T0 - 1).expect("schedule");
        assert_eq!(ring(&mut c, T0, 1), 0);
        assert_eq!(outcomes(&c)[0].1, NotifyOutcome::Dropped);
    }

    #[test]
    fn the_card_stops_the_ringing_and_exit_leaves_nothing_on_screen() {
        let mut c = center();
        for id in ["a", "b"] {
            c.schedule_entry(alarm(id, T0), T0 - 1).expect("schedule");
        }
        assert_eq!(ring(&mut c, T0, 1), 2);
        c.stop_from_card(KEY, Some("a"), T0 + 1_000);
        assert_eq!(c.alarms.hide, [alarm_tag(KEY, "a")]);
        c.stop_all_ringing(T0 + 2_000);
        assert_eq!(c.alarms.hide.len(), 2);
        assert!(c.alarms.ringing.is_empty());
        assert_ne!(alarm_tag(KEY, "a"), alarm_tag(KEY, "b"));
        assert!(alarm_tag(KEY, "a").len() <= 64);
    }

    #[test]
    fn removed_cards_stop_ringing_and_lose_their_results() {
        let mut c = center();
        c.schedule_entry(alarm("a", T0), T0 - 1).expect("schedule");
        ring(&mut c, T0, 1);
        assert!(c.has_alarm_state());
        c.retain_alarms(|_| false, T0);
        assert!(!c.has_alarm_state() && c.alarms.changed.is_empty());
        assert_eq!(c.alarms.hide.len(), 1);
    }

    #[test]
    fn a_ring_cut_off_by_a_crash_is_reported_on_the_next_start() {
        let mut c = center();
        c.schedule_entry(alarm("a", T0), T0 - 1).expect("schedule");
        ring(&mut c, T0, 1);
        let raw = c.take_save(T0).expect("saved at once").to_json();
        let mut next = NotifyCenter::new(NotifyStore::from_json(&raw), T0 + 60_000);
        next.recover_interrupted(T0 + 60_000);
        assert_eq!(
            outcomes(&next).last().map(|e| e.1),
            Some(NotifyOutcome::Unanswered)
        );
        assert!(next.alarms.changed.contains(KEY));
    }
}
