//! 小工具通知（`FP-34`）的宿主端：頻率上限、宿主保存的排程、使用者開關、送出與點擊。
//!
//! - **同步回答小工具**：[`NotifyCenter`] 以 [`deskkit_runtime::NotifySink`] 掛在沙盒宿主上，
//!   `notify` / `schedule-notification` / `cancel-notification` 在呼叫當下就得到真實結果
//!   （`rate-limited`、`quota-exceeded`、是否真的取消）；這裡只更新記憶體中的狀態與待送清單。
//! - **排程不需要小工具活著**：排程存在 `notifications.json`（版面檔旁、原子寫入），由主迴圈到期送出。
//!   被收進堆疊、暫存逾時卸載、程式重新啟動都不影響。主迴圈只把最近的到期時間併入既有的等待時間，
//!   沒有排程時不多醒一次。
//! - **補發**：啟動後先等約 5 秒；睡眠醒來或時鐘往前跳時，逾時的不送、晚到的每個小工具只補發一則。
//! - **送出**：Windows 通知中心（[`SystemToast`]）為主，失敗時改用系統匣通知；全螢幕、簡報或忙碌時
//!   系統匣通知先保留到狀態解除（或逾時）。兩者都不可用時只記錄一次。
//! - **署名**：一律由宿主加上「DeskKit · 小工具名稱」，小工具無法冒充其他程式。

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use deskkit_common::notify_policy::{
    Admit, ClickAction, MAX_BODY_CHARS, Notification, NotifyError, NotifyLimiter, NotifySchedule,
    NotifyStore, ScheduleChangeBudget, ScheduledNotification, StoreLoad, Urgency, sanitize_text,
};
use deskkit_common::ui_copy;
use deskkit_desktop::{
    PauseReason, SystemToast, SystemTrayHost, ToastAvailability, ToastRequest, ToastSetting,
    query_fullscreen_pause_state,
};
use deskkit_render::{
    MANAGER_TAB_APPEARANCE, ManagerCenterInput, ManagerNotifyRow, ManagerNotifySystem,
    ManagerNotifyView, ManagerPreviewOverlay,
};
use deskkit_runtime::{NotifyOrigin, NotifySink, WasmComponentHost};

use super::{
    ActiveWidget, CARD_SHADOW_OUTSET_DIP, ComponentFrameContext, HighContrastPalette,
    InstalledWidgetPackage, OffscreenRenderer, PackageRegistry, PersistedLayout, RenderPacket,
    SharedGpuDevice, StackRequest, ThemeMode, WallpaperBlurCache, WidgetToneConfig,
    load_package_sandbox, preview_theme_tag,
};
use crate::instances::desktop_name;
use crate::smart_stack;

mod alarm_host;
mod clock_host;

pub(super) use alarm_host::AlarmTargets;

/// 啟動後多久才送出保存的排程（讓桌面先穩定，補發不會和啟動畫面擠在一起）。
const STARTUP_HOLD_MS: u64 = 5_000;
/// 排程變更後多久才寫檔（合併短時間內的多次變更，避免每次喚醒都寫一次磁碟）。
const SAVE_DEBOUNCE_MS: u64 = 2_000;
/// 記住多少則已送出的通知（點擊目標與送出失敗時的系統匣備援）。
const RECENT_DELIVERIES: usize = 32;
/// 幾則通知合成一則時最多列出幾個。
const LISTED_IN_ONE: usize = 3;
/// 通知設定檔名（版面檔旁）。
pub(super) const NOTIFY_FILE_NAME: &str = "notifications.json";

/// 待送出的一則通知。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Outgoing {
    /// 實例鍵
    pub instance_key: String,
    /// 通知內容
    pub notification: Notification,
    /// 到期的鬧鐘（結果要回報給小工具）；一般通知為 `None`
    pub alarm: Option<ScheduledNotification>,
    /// 跳出橫幅但不出聲
    pub silent: bool,
}

/// 規則、排程與待送清單（純資料；檔案寫入由 [`Notifier`] 負責）。
#[derive(Debug)]
pub(super) struct NotifyCenter {
    store: NotifyStore,
    schedule: NotifySchedule,
    limiter: NotifyLimiter,
    change_budget: ScheduleChangeBudget,
    outbox: Vec<Outgoing>,
    /// 這個時間之前不送出排程（啟動穩定期）
    hold_until_ms: u64,
    /// 第一筆尚未寫入的變更發生的時間
    dirty_since_ms: Option<u64>,
    /// 尚未寫入的變更包含已送出或逾時移除的排程：不等合併，下一次 [`Self::take_save`] 就寫
    save_now: bool,
    /// 設定檔讀不懂、全域開關被保守地關閉：管理中心提示，使用者切換全域開關後消失
    reset_notice: bool,
    /// 響鈴中的鬧鐘與要交給小工具的結果
    alarms: alarm_host::AlarmDesk,
}

impl NotifyCenter {
    /// 由保存的內容建立；`now_ms` 起算啟動穩定期。
    pub(super) fn new(mut store: NotifyStore, now_ms: u64) -> Self {
        let schedule = NotifySchedule::from_entries(std::mem::take(&mut store.scheduled));
        Self {
            store,
            schedule,
            limiter: NotifyLimiter::default(),
            change_budget: ScheduleChangeBudget::default(),
            outbox: Vec::new(),
            hold_until_ms: now_ms.saturating_add(STARTUP_HOLD_MS),
            dirty_since_ms: None,
            save_now: false,
            reset_notice: false,
            alarms: alarm_host::AlarmDesk::default(),
        }
    }

    /// 記下有變更要寫入（寫入時間由 [`Self::take_save`] 合併）。
    fn mark_dirty(&mut self, now_ms: u64) {
        self.dirty_since_ms.get_or_insert(now_ms);
    }

    /// 變更累積滿 [`SAVE_DEBOUNCE_MS`]（或時鐘往回調）時，取出要寫入的內容；
    /// 已送出或逾時移除的排程不等合併（否則程式在合併期間被強制結束，重新啟動會再送一次）。
    pub(super) fn take_save(&mut self, now_ms: u64) -> Option<NotifyStore> {
        let since = self.dirty_since_ms?;
        if !self.save_now && now_ms >= since && now_ms - since < SAVE_DEBOUNCE_MS {
            return None;
        }
        self.dirty_since_ms = None;
        self.save_now = false;
        Some(self.to_store())
    }

    /// 小工具要求排程：內容一模一樣時什麼都不做（不計額度、不寫檔）；變更才扣額度。
    fn schedule_entry(
        &mut self,
        entry: ScheduledNotification,
        now_ms: u64,
    ) -> Result<(), NotifyError> {
        if self.schedule.contains(&entry) || self.store.already_sent(&entry) {
            return Ok(());
        }
        // 鬧鐘一次重排好幾天份：不扣額度（只有官方小工具能用，數量另有上限）
        if !entry.alarm && !self.change_budget.try_charge(entry.widget_id(), now_ms) {
            return Err(NotifyError::RateLimited);
        }
        self.schedule.upsert(entry, now_ms)?;
        self.mark_dirty(now_ms);
        Ok(())
    }

    /// 取消一個排程（不計額度：拒絕取消會讓已暫停的計時照樣提醒）。
    fn cancel_entry(&mut self, instance_key: &str, id: &str, now_ms: u64) -> bool {
        let cancelled = self.schedule.cancel(instance_key, id);
        if cancelled {
            self.mark_dirty(now_ms);
        }
        cancelled
    }

    /// 取消一個實例的全部排程。
    fn cancel_instance_entries(&mut self, instance_key: &str, now_ms: u64) {
        if self.schedule.cancel_instance(instance_key) > 0 {
            self.mark_dirty(now_ms);
        }
    }

    /// 要寫入檔案的內容。
    pub(super) fn to_store(&self) -> NotifyStore {
        NotifyStore {
            scheduled: self.schedule.entries().to_vec(),
            ..self.store.clone()
        }
    }

    /// 使用者是否關閉了這個小工具（或全部）的通知。
    fn is_muted(&self, widget_id: &str) -> bool {
        let muted = |id: &str| !self.store.allows(id);
        // 還沒整併的舊小工具：開關可能已併到新的套件
        muted(widget_id)
            || deskkit_common::family::migration::renamed_legacy(widget_id)
                .is_some_and(|legacy| muted(legacy.package_id))
    }

    fn send_now(
        &mut self,
        instance_key: &str,
        n: Notification,
        now_ms: u64,
    ) -> Result<(), NotifyError> {
        let widget_id = deskkit_common::package_of(instance_key);
        if self.is_muted(widget_id) {
            // 使用者關閉了通知：照樣回報成功，小工具無法藉此偵測設定
            return Ok(());
        }
        match self.limiter.admit(widget_id, &n, now_ms)? {
            Admit::Deliver => self.outbox.push(Outgoing {
                instance_key: instance_key.to_string(),
                notification: n,
                alarm: None,
                silent: false,
            }),
            Admit::Duplicate => {
                tracing::debug!(widget_id, "60 秒內已送過相同內容的通知，略過");
            }
        }
        Ok(())
    }

    /// `blocked` 為 Windows 關閉了 DeskKit 的通知。被關閉（Windows 或 DeskKit 的開關）的不算通知過：
    /// 重新打開後的下一次讀數仍偏低就會通知。
    fn low_battery(
        &mut self,
        run: impl FnOnce(&mut Vec<String>, &mut dyn FnMut(&str, Notification) -> bool),
        blocked: bool,
        now_ms: u64,
    ) {
        let mut sent = self.store.low_battery.clone();
        run(&mut sent, &mut |key, n| {
            !blocked
                && !self.is_muted(deskkit_common::package_of(key))
                && self.send_now(key, n, now_ms).is_ok()
        });
        if sent != self.store.low_battery {
            self.store.low_battery = sent;
            self.mark_dirty(now_ms);
            // 送出之後才寫檔會重複通知：不等合併
            self.save_now = true;
        }
    }

    /// 送出到期的排程（啟動穩定期內不送）。回傳是否改變了排程。
    pub(super) fn poll(&mut self, now_ms: u64) -> bool {
        // 系統時間往回調：穩定期最多就是這麼長，不會等到時間追上為止
        self.hold_until_ms = self
            .hold_until_ms
            .min(now_ms.saturating_add(STARTUP_HOLD_MS));
        if now_ms < self.hold_until_ms || self.schedule.next_due_ms().is_none_or(|due| due > now_ms)
        {
            return false;
        }
        let due = self.schedule.take_due(now_ms);
        if due.expired + due.coalesced > 0 {
            tracing::info!(
                expired = due.expired,
                coalesced = due.coalesced,
                "略過逾時或重複的補發通知"
            );
        }
        for entry in due.missed {
            self.alarm_dropped(&entry, now_ms);
        }
        let mut shared: Vec<ScheduledNotification> = Vec::new();
        for entry in due.fire {
            if entry.alarm {
                if self.may_ring(&entry, now_ms) {
                    self.outbox.push(Outgoing {
                        instance_key: entry.instance_key.clone(),
                        notification: entry.notification.clone(),
                        alarm: Some(entry),
                        silent: false,
                    });
                }
                continue;
            }
            if entry.is_shared() {
                // 兩張卡片預約了同一則：先到期的送出，其餘略過
                let twin = |e: &ScheduledNotification| {
                    e.id == entry.id && e.widget_id() == entry.widget_id()
                };
                if !self.store.already_sent(&entry) && !shared.iter().any(twin) {
                    shared.push(entry);
                }
                continue;
            }
            let ScheduledNotification {
                instance_key,
                notification,
                ..
            } = entry;
            if let Err(err) = self.send_now(&instance_key, notification, now_ms) {
                tracing::info!(instance = %instance_key, reason = %err, "排程通知超出頻率上限，未送出");
            }
        }
        self.send_shared(shared, now_ms);
        self.mark_dirty(now_ms);
        self.save_now = true;
        true
    }

    /// 送出共用的提醒：同時到期的合成一則（只用一次額度）。真的被接受才記為已送出，
    /// 超出頻率上限的稍後再試，直到過期。
    fn send_shared(&mut self, mut waiting: Vec<ScheduledNotification>, now_ms: u64) {
        while let Some(first) = waiting.first() {
            let widget_id = first.widget_id().to_string();
            let instance_key = first.instance_key.clone();
            let (group, rest): (Vec<_>, Vec<_>) = waiting
                .into_iter()
                .partition(|e| e.widget_id() == widget_id);
            waiting = rest;
            match self.send_now(&instance_key, combined(&group), now_ms) {
                Ok(()) => {
                    for entry in &group {
                        self.store.mark_sent(entry, now_ms);
                    }
                }
                Err(err) => {
                    tracing::info!(widget_id, count = group.len(), reason = %err, "提醒超出頻率上限，稍後再試");
                    for entry in group.into_iter().filter_map(|e| e.postponed(now_ms)) {
                        self.schedule.put_back(entry);
                    }
                }
            }
        }
    }

    /// 只保留 `keep(實例鍵)` 的排程（小工具移除、解除安裝、更新後不再要求通知權限）。
    pub(super) fn retain(&mut self, keep: impl Fn(&str) -> bool, now_ms: u64) {
        let removed = self.schedule.retain_instances(keep);
        if removed > 0 {
            tracing::info!(removed, "已清除不再適用的通知排程");
            self.mark_dirty(now_ms);
        }
    }

    /// 取出待送清單。
    pub(super) fn take_outbox(&mut self) -> Vec<Outgoing> {
        std::mem::take(&mut self.outbox)
    }

    /// 最近需要醒來處理的時間（UNIX ms）。
    pub(super) fn next_wake_ms(&self) -> Option<u64> {
        if !self.outbox.is_empty() {
            return Some(0);
        }
        let due = self
            .schedule
            .next_due_ms()
            .map(|due| due.max(self.hold_until_ms));
        let save = self.dirty_since_ms.map(|since| {
            if self.save_now {
                since
            } else {
                since.saturating_add(SAVE_DEBOUNCE_MS)
            }
        });
        due.into_iter()
            .chain(save)
            .chain(self.alarm_wake_ms())
            .min()
    }

    /// 開關（`widget_id` 為 `None` 時為全域開關）。
    pub(super) fn set_enabled(&mut self, widget_id: Option<&str>, enabled: bool) {
        match widget_id {
            None => {
                self.store.global_enabled = enabled;
                self.reset_notice = false;
            }
            Some(id) => {
                if enabled {
                    self.store.per_widget.remove(id);
                } else {
                    self.store.per_widget.insert(id.to_string(), false);
                }
            }
        }
    }

    /// 目前的開關。
    pub(super) const fn store(&self) -> &NotifyStore {
        &self.store
    }
}

/// 幾則同時到期的提醒要送出的內容；只有一則時原樣送出。
fn combined(group: &[ScheduledNotification]) -> Notification {
    if let [only] = group {
        return only.notification.clone();
    }
    let expires = group.iter().map(|e| e.notification.expires_ms()).min();
    Notification {
        title: ui_copy::REMINDERS_TITLE.replace("{count}", &group.len().to_string()),
        body: list_of(group),
        urgency: Urgency::Normal,
        on_click: ClickAction::RevealWidget,
        expires_after_secs: expires.and_then(|ms| u32::try_from(ms / 1_000).ok()),
    }
}

/// 幾則通知合成一則時的內文：「標題 內文；標題 內文；…等 N 個」。
fn list_of(entries: &[ScheduledNotification]) -> String {
    let mut lines: Vec<String> = entries
        .iter()
        .take(LISTED_IN_ONE)
        .map(|entry| {
            let n = &entry.notification;
            if n.body.is_empty() || n.body == ui_copy::ALARM_NO_LABEL {
                n.title.clone()
            } else {
                format!("{} {}", n.title, n.body)
            }
        })
        .collect();
    if entries.len() > LISTED_IN_ONE {
        lines.push(ui_copy::NOTIFY_MORE.replace("{count}", &entries.len().to_string()));
    }
    sanitize_text(&lines.join("；"), MAX_BODY_CHARS)
}

/// 掛在沙盒宿主上的同步通知處理。
#[derive(Clone)]
pub(super) struct CenterHandle(Arc<Mutex<NotifyCenter>>);

impl CenterHandle {
    fn lock(&self) -> MutexGuard<'_, NotifyCenter> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl NotifySink for CenterHandle {
    fn notify(&self, origin: NotifyOrigin<'_>, n: Notification) -> Result<(), NotifyError> {
        self.lock()
            .send_now(origin.instance_key, n, crate::current_unix_ms())
    }

    fn schedule(
        &self,
        origin: NotifyOrigin<'_>,
        id: &str,
        at_ms: u64,
        n: Notification,
    ) -> Result<(), NotifyError> {
        self.lock().schedule_entry(
            ScheduledNotification {
                instance_key: origin.instance_key.to_string(),
                id: id.to_string(),
                at_ms,
                notification: n,
                alarm: origin.alarm,
                sealed: None,
            },
            crate::current_unix_ms(),
        )
    }

    fn cancel(&self, origin: NotifyOrigin<'_>, id: &str) -> bool {
        let now_ms = crate::current_unix_ms();
        let mut center = self.lock();
        center.stop_from_card(origin.instance_key, Some(id), now_ms);
        center.cancel_entry(origin.instance_key, id, now_ms)
    }

    fn cancel_all(&self, origin: NotifyOrigin<'_>) {
        let now_ms = crate::current_unix_ms();
        let mut center = self.lock();
        center.stop_from_card(origin.instance_key, None, now_ms);
        center.cancel_instance_entries(origin.instance_key, now_ms);
    }

    fn events(&self, instance_key: &str) -> Option<String> {
        let center = self.lock();
        let events = center.store.events.get(instance_key)?;
        Some(deskkit_common::notify_policy::events_to_wire(events))
    }
}

/// 已送出的通知（點擊目標與送出失敗時改用系統匣）。
#[derive(Debug, Clone)]
struct Delivered {
    token: u64,
    instance_key: String,
    on_click: ClickAction,
    title: String,
    body: String,
    expires_at_ms: u64,
    alarm: bool,
    silent: bool,
}

/// 主迴圈擁有的通知送出器。
pub(super) struct Notifier {
    center: CenterHandle,
    path: PathBuf,
    toast: SystemToast,
    recent: VecDeque<Delivered>,
    /// 全螢幕或簡報中、等待改用系統匣送出的通知
    held_balloons: Vec<Delivered>,
    clicks: Vec<u64>,
    next_token: u64,
    warned_no_channel: bool,
    /// 上次查詢下一次時差變動的時間
    zone_checked_ms: u64,
    /// 時區與系統時間的變動
    clock: clock_host::ClockWatch,
    /// 前景是不是全螢幕遊戲（只在鬧鐘到期或有鬧鐘被留住時查詢）
    games: deskkit_desktop::GameCheck,
}

/// 這次主迴圈處理通知所需的桌面狀態。
pub(super) struct NotifyTick<'a> {
    pub now_ms: u64,
    pub registry: &'a PackageRegistry,
    pub persisted: &'a PersistedLayout,
    pub configs_dir: &'a Path,
    pub tray: Option<&'a mut SystemTrayHost>,
}

impl Notifier {
    /// 讀取 `notifications.json`、掛上沙盒宿主並啟動系統通知執行緒。
    pub(super) fn start(wasm_host: &WasmComponentHost, layout_path: &Path, now_ms: u64) -> Self {
        let path = layout_path.with_file_name(NOTIFY_FILE_NAME);
        let (store, reset_notice, renamed) = load_store(&path);
        let mut fresh = NotifyCenter::new(store, now_ms);
        fresh.reset_notice = reset_notice;
        fresh.recover_interrupted(now_ms);
        if renamed {
            fresh.mark_dirty(now_ms);
        }
        if reset_notice {
            // 立即寫回讀得懂的內容（原檔已備份）：提示只出現這一次，下次啟動不再重複
            save_store(&path, &fresh.to_store());
        }
        let center = CenterHandle(Arc::new(Mutex::new(fresh)));
        wasm_host.set_notify_sink(Arc::new(center.clone()));
        let icon = layout_path.with_file_name("deskkit-notify.ico");
        Self {
            center,
            path,
            toast: SystemToast::spawn(Some(icon)),
            recent: VecDeque::with_capacity(RECENT_DELIVERIES),
            held_balloons: Vec::new(),
            clicks: Vec::new(),
            next_token: 1,
            warned_no_channel: false,
            zone_checked_ms: 0,
            clock: clock_host::ClockWatch::default(),
            games: deskkit_desktop::GameCheck::default(),
        }
    }

    /// 主迴圈（與管理中心開啟期間的桌面影格）每次呼叫：清除不再適用的排程、送出到期與待送的通知。
    pub(super) fn tick(&mut self, ctx: NotifyTick<'_>) {
        let NotifyTick {
            now_ms,
            registry,
            persisted,
            configs_dir,
            mut tray,
        } = ctx;
        let outgoing = {
            let mut center = self.center.lock();
            if !center.schedule.is_empty() {
                center.retain(|key| keeps_schedule(key, persisted, registry), now_ms);
            }
            if center.has_alarm_state() {
                center.retain_alarms(|key| keeps_schedule(key, persisted, registry), now_ms);
            }
            center.expire_ringing(now_ms);
            center.poll(now_ms);
            center.hold_during_games(
                |key| Self::quiet_in_games(registry, configs_dir, key),
                || self.games.is_playing(),
                now_ms,
            );
            if let Some(store) = center.take_save(now_ms) {
                self.save(&store);
            }
            center.take_outbox()
        };
        for out in outgoing {
            let name = desktop_name(registry, persisted, configs_dir, &out.instance_key);
            let alarm = out
                .alarm
                .is_some()
                .then(|| Self::alarm_style(registry, configs_dir, &out.instance_key));
            self.deliver(out, &name, alarm, now_ms, tray.as_deref_mut());
        }
        for token in self.toast.take_failures() {
            if let Some(d) = self.recent.iter().find(|d| d.token == token).cloned() {
                if d.alarm {
                    if !self.show_balloon(&d, tray.as_deref_mut()) {
                        self.alarm_failed(&d, now_ms);
                    }
                } else {
                    self.balloon(d, tray.as_deref_mut());
                }
            }
        }
        self.release_held_balloons(now_ms, tray);
        self.take_replies(now_ms, registry, configs_dir);
        self.hide_answered();
    }

    fn save(&self, store: &NotifyStore) {
        save_store(&self.path, store);
    }

    fn deliver(
        &mut self,
        out: Outgoing,
        name: &str,
        alarm: Option<deskkit_desktop::system_toast::ToastAlarm>,
        now_ms: u64,
        tray: Option<&mut SystemTrayHost>,
    ) {
        let token = self.next_token;
        self.next_token += 1;
        let silent = out.silent
            || (alarm.is_none() && silent_in_game(&out.instance_key, || self.games.is_playing()));
        let n = out.notification;
        let delivered = Delivered {
            token,
            instance_key: out.instance_key,
            on_click: n.on_click,
            title: n.title.clone(),
            body: n.body.clone(),
            expires_at_ms: now_ms.saturating_add(n.expires_ms()),
            alarm: alarm.is_some(),
            silent,
        };
        if self.recent.len() >= RECENT_DELIVERIES {
            self.recent.pop_front();
        }
        self.recent.push_back(delivered.clone());
        let request = ToastRequest {
            token,
            title: n.title,
            body: n.body,
            attribution: ui_copy::NOTIFY_ATTRIBUTION.replace("{name}", name),
            passive: n.urgency == Urgency::Passive,
            silent,
            expires_at_ms: delivered.expires_at_ms,
            tag: out.alarm.as_ref().map_or_else(
                || toast_tag(&delivered.instance_key),
                |entry| alarm_host::alarm_tag(&entry.instance_key, &entry.id),
            ),
            alarm,
        };
        if let Some(entry) = out.alarm {
            // Windows 關閉了通知時不會出現也不會出聲：老實記為沒有響
            let shown = self.toast.setting() != ToastSetting::Blocked
                && (self.toast.show(request) || self.show_balloon(&delivered, tray));
            self.alarm_delivered(entry, token, shown, now_ms);
        } else if !self.toast.show(request) {
            self.balloon(delivered, tray);
        }
    }

    /// 改用系統匣通知；全螢幕、簡報或忙碌時先保留。
    fn balloon(&mut self, d: Delivered, tray: Option<&mut SystemTrayHost>) {
        if query_fullscreen_pause_state() != PauseReason::Active {
            self.held_balloons.push(d);
            return;
        }
        self.show_balloon(&d, tray);
    }

    /// 回傳是否真的交給了系統匣。
    fn show_balloon(&mut self, d: &Delivered, tray: Option<&mut SystemTrayHost>) -> bool {
        let shown = tray.is_some_and(|t| {
            let body = if d.body.is_empty() {
                d.title.clone()
            } else {
                d.body.clone()
            };
            t.show_notification_for(&d.title, &body, d.silent, Some(d.token))
        });
        if !shown && !self.warned_no_channel {
            self.warned_no_channel = true;
            tracing::warn!("Windows 通知與系統匣通知都無法使用，小工具通知未送出");
        }
        shown
    }

    fn release_held_balloons(&mut self, now_ms: u64, mut tray: Option<&mut SystemTrayHost>) {
        if self.held_balloons.is_empty() {
            return;
        }
        self.held_balloons.retain(|d| d.expires_at_ms > now_ms);
        if query_fullscreen_pause_state() != PauseReason::Active {
            return;
        }
        for d in std::mem::take(&mut self.held_balloons) {
            self.show_balloon(&d, tray.as_deref_mut());
        }
    }

    /// 以宿主保存的紀錄判斷低電量通知（見 [`crate::low_battery`]）；`run` 收到已通知過的裝置與送出的方法。
    pub(super) fn low_battery(
        &self,
        run: impl FnOnce(&mut Vec<String>, &mut dyn FnMut(&str, Notification) -> bool),
    ) {
        let now_ms = crate::current_unix_ms();
        let blocked = self.toast.setting() == ToastSetting::Blocked;
        let mut center = self.center.lock();
        center.low_battery(run, blocked, now_ms);
    }

    /// 主迴圈最多等多久就要回來處理通知；沒有排程時為 `None`（不多醒一次）。
    pub(super) fn wait_ms(&self, now_ms: u64) -> Option<u32> {
        let due = self.center.lock().next_wake_ms()?;
        Some(
            u32::try_from(due.saturating_sub(now_ms))
                .unwrap_or(u32::MAX)
                .max(1),
        )
    }

    /// 系統匣通知被點擊（[`deskkit_desktop::TrayCommand::NotificationClicked`]）。
    pub(super) fn tray_clicked(&mut self, token: u64) {
        self.clicks.push(token);
        self.tray_answer(token);
    }

    /// 取出使用者點擊的通知：(實例鍵, 點擊動作)。
    pub(super) fn take_clicks(&mut self) -> Vec<(String, ClickAction)> {
        let clicks = std::mem::take(&mut self.clicks);
        clicks
            .into_iter()
            .filter_map(|token| {
                self.recent
                    .iter()
                    .find(|d| d.token == token)
                    .map(|d| (d.instance_key.clone(), d.on_click))
            })
            .collect()
    }

    /// 管理中心「通知」群組的內容。
    pub(super) fn manager_view(&self, registry: &PackageRegistry) -> ManagerNotifyView {
        let center = self.center.lock();
        let store = center.store();
        let mut rows: Vec<ManagerNotifyRow> = registry
            .all()
            .into_iter()
            .filter(|p| p.manifest.permissions.notifications)
            .map(|p| notify_row(&p.manifest, store.widget_enabled(p.id())))
            .collect();
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        // Windows 關閉了通知才是「不會出現」；WinRT 不可用時系統匣通知照常提醒
        let system = if self.toast.setting() == ToastSetting::Blocked {
            ManagerNotifySystem::Blocked
        } else if self.toast.availability() == ToastAvailability::Unavailable {
            ManagerNotifySystem::TrayFallback
        } else {
            ManagerNotifySystem::Allowed
        };
        ManagerNotifyView {
            global_enabled: store.global_enabled,
            system,
            rows,
            reset_notice: center.reset_notice,
        }
    }

    /// 管理中心切換開關（立即生效並寫入）。
    pub(super) fn set_enabled(&self, widget_id: Option<&str>, enabled: bool) {
        let mut center = self.center.lock();
        center.set_enabled(widget_id, enabled);
        // 開關立即寫入（連同尚未寫入的排程變更）
        center.dirty_since_ms = None;
        self.save(&center.to_store());
    }

    /// 重新讀取 Windows 的通知設定（開啟管理中心時；結果非同步更新）。
    pub(super) fn refresh_system_setting(&self) {
        self.toast.refresh_setting();
    }
}

/// 通知中心的標籤：同一實例的新通知取代舊的。實例鍵超過 64 字元（Windows 的上限）時改用雜湊。
fn toast_tag(instance_key: &str) -> String {
    if instance_key.len() <= 64 {
        return instance_key.to_string();
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(instance_key, &mut hasher);
    format!("{:016x}", std::hash::Hasher::finish(&hasher))
}

impl Notifier {
    /// 立即寫入還在合併等待中的排程變更（結束、登出與關機時，與版面和情境一起寫入；
    /// `WM_ENDSESSION` 之後 Windows 可能直接終止程式，不能只靠 `Drop`）。
    /// 還在響的鬧鐘也一併收掉（程式結束後沒有人能停止它）。
    pub(super) fn flush(&self) {
        self.silence();
        flush_pending(&mut self.center.lock(), &self.path);
    }
}

impl Drop for Notifier {
    /// 結束時寫入還在合併等待中的排程變更（正常情況下 [`Notifier::flush`] 已寫完，這裡不會再寫）。
    fn drop(&mut self) {
        self.flush();
    }
}

/// 不等合併、立即寫入尚未寫入的變更；回傳是否寫了檔。
fn flush_pending(center: &mut NotifyCenter, path: &Path) -> bool {
    let Some(store) = center.take_save(u64::MAX) else {
        return false;
    };
    save_store(path, &store);
    true
}

/// 玩全螢幕遊戲時通知照樣顯示、但不出聲的套件：行程與倒數日的提醒、低電量通知。
const SILENT_IN_GAMES: [&str; 2] = ["com.deskkit.time", "com.deskkit.power"];

/// 這則通知是否因為正在玩遊戲而不出聲。只在真的要送出這些套件的通知時才查詢前景程式。
fn silent_in_game(instance_key: &str, playing: impl FnOnce() -> bool) -> bool {
    SILENT_IN_GAMES.contains(&deskkit_common::package_of(instance_key)) && playing()
}

fn save_store(path: &Path, store: &NotifyStore) {
    // 行程名稱、地點與標籤以帳號資料的方式加密（Windows DPAPI）：重新啟動後仍寫得出完整的提醒
    let json = store
        .sealed(&deskkit_desktop::dpapi::WindowsDpapiCipher)
        .to_json();
    if let Err(err) = deskkit_common::atomic_file::write_atomic(path, json.as_bytes(), false) {
        tracing::warn!(error = %err, "寫入通知設定失敗");
    }
}

/// 讀取 `notifications.json`。檔案損壞或版本較新時先備份成 `.bad`（之後的寫入會覆寫原檔），
/// 並沿用 [`NotifyStore::load_json`] 的保守結果（讀不懂時全域開關視為關閉）。
/// 第二個值表示全域開關因此被關閉，管理中心要提示使用者（不讓通知無聲無息地停掉）；第三個值表示
/// 內容在這裡才換成整併後的鍵（整併時檔案寫不進去）、或還有未加密的文字，需要寫回。
fn load_store(path: &Path) -> (NotifyStore, bool, bool) {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return (NotifyStore::default(), false, false);
    };
    let data_dir = path.parent().unwrap_or(path);
    let renamed = crate::package_migration::rename_pending_notifications(data_dir, &raw);
    let was_renamed = renamed.is_some();
    let raw = renamed.unwrap_or(raw);
    let (mut store, state) = NotifyStore::load_json(&raw);
    let plain = store.unseal(
        &deskkit_desktop::dpapi::WindowsDpapiCipher,
        ui_copy::REMINDER_FALLBACK_TITLE,
    );
    let reset_notice = state != StoreLoad::Intact && !store.global_enabled;
    if state != StoreLoad::Intact {
        let backup = path.with_extension("json.bad");
        let copied = std::fs::copy(path, &backup);
        tracing::warn!(
            ?state,
            global_enabled = store.global_enabled,
            backup = %backup.display(),
            backed_up = copied.is_ok(),
            "通知設定檔損壞或版本較新：已備份，保留讀得懂的開關"
        );
    }
    (store, reset_notice, was_renamed || plain)
}

/// 使用者點了通知：`reveal-widget` 在桌面上顯示它（堆疊中換到它並輕輕提示一下）；
/// 卡片被其他程式蓋住、已不在桌面上或要求 `open-settings` 時，回傳要在管理中心開啟的實例鍵。
pub(super) fn handle_click(
    widgets: &mut [ActiveWidget],
    persisted: &PersistedLayout,
    hidden_all: bool,
    instance_key: &str,
    action: ClickAction,
) -> Option<String> {
    match action {
        ClickAction::None => None,
        ClickAction::OpenSettings => Some(instance_key.to_string()),
        ClickAction::RevealWidget => {
            if hidden_all {
                return Some(instance_key.to_string());
            }
            let stacks = &persisted.smart_stacks;
            let members: Vec<String> = smart_stack::stack_index_of(stacks, instance_key)
                .map_or_else(
                    || vec![instance_key.to_string()],
                    |i| stacks[i].widget_ids.clone(),
                );
            let Some(w) = widgets
                .iter_mut()
                .find(|w| members.iter().any(|k| k == w.id()))
            else {
                return Some(instance_key.to_string());
            };
            if deskkit_desktop::foreground_cover(w.window.screen_rect())
                == deskkit_desktop::ForegroundCover::OtherApp
            {
                return Some(instance_key.to_string());
            }
            if w.id() != instance_key {
                // 與點頁碼圓點相同的換成員路徑（轉場、暫存成員沿用）
                w.stack.request = Some(StackRequest::Show(instance_key.to_string()));
            }
            w.animator.start_attention_pulse();
            w.dirty = true;
            None
        }
    }
}

/// 管理中心「通知」群組的一列：說明取自清單的 `notifications_usage`（安裝時已驗證；仍清理並限長）。
pub(super) fn notify_row(
    manifest: &deskkit_common::WidgetManifest,
    enabled: bool,
) -> ManagerNotifyRow {
    ManagerNotifyRow {
        widget_id: manifest.widget.id.clone(),
        name: manifest.widget.name.clone(),
        caption: manifest
            .permissions
            .notifications_usage
            .as_deref()
            .map(|usage| {
                deskkit_common::notify_policy::sanitize_text(
                    usage,
                    deskkit_common::MAX_NOTIFICATIONS_USAGE_CHARS,
                )
            })
            .unwrap_or_default(),
        enabled,
    }
}

/// `--render-preview`：番茄鐘專注結束後的卡片（深色、淺色、高對比黑）。提醒由宿主排程送出；
/// 卡片切到休息階段等待開始，標題顯示「專注完成」與下一步。
#[allow(clippy::too_many_arguments)]
pub(super) fn render_pomodoro_finished_preview(
    gpu: &SharedGpuDevice,
    offscreen: &mut OffscreenRenderer,
    wasm_host: &WasmComponentHost,
    pkg: &InstalledWidgetPackage,
    configs_dir: &Path,
    wallpaper: Option<&WallpaperBlurCache>,
    out_dir: &Path,
    now_ms: u64,
) -> anyhow::Result<()> {
    let default_size = pkg.manifest.widget.default_size;
    let (mut finished, _) = load_package_sandbox(wasm_host, pkg, pkg.id(), configs_dir)?;
    if pkg.id() == "com.deskkit.timer" {
        let _ = finished.on_config_changed("mode = pomodoro");
    }
    let _ = finished.on_action("start_pause", None);
    let _ = finished.on_wakeup(now_ms);
    let _ = finished.on_wakeup(now_ms + 3_600_000);
    for (theme, palette) in [
        (ThemeMode::Dark, None),
        (ThemeMode::Light, None),
        (
            ThemeMode::HighContrast,
            Some(HighContrastPalette::high_contrast_black()),
        ),
    ] {
        let (w_dip, h_dip) = default_size.dip_dimensions();
        let (nodes, _) = finished.on_render(ComponentFrameContext {
            size: default_size,
            width_dip: w_dip,
            height_dip: h_dip,
            dpi_scale: 1.5,
            theme,
            accent_rgba: 0x0A84_FFFF,
            timestamp_ms: now_ms + 3_600_000,
        })?;
        let packet = RenderPacket {
            width_dip: w_dip,
            height_dip: h_dip,
            dpi_scale: 1.5,
            theme,
            screen_origin_px: (360, 290),
            nodes: nodes.into(),
            opacity: 1.0,
            sonoma_fade: 0.0,
            stack: deskkit_render::StackVisual::default(),
            scale: 1.0,
            outset_dip: CARD_SHADOW_OUTSET_DIP,
            lift: 0.0,
            button_states: Vec::new(),
            high_contrast: palette,
            tone: WidgetToneConfig::default(),
            font_family: None,
            tile_images: None,
            photos: None,
            cover: None,
            card_hover: 0.0,
        };
        let backdrop = palette.map_or(wallpaper, |_| None);
        let frame = offscreen.render_to_frame(gpu, &packet, backdrop)?;
        frame.save_png(&out_dir.join("variants").join(format!(
            "com_deskkit_pomodoro_finished_{}.png",
            preview_theme_tag(theme)
        )))?;
    }
    Ok(())
}

/// 「外觀與螢幕」捲到「通知」群組標題貼近頂端的位置（預覽圖用；堆疊清單清空後的版面）。
const PREVIEW_NOTIFY_SCROLL: f32 = 1_050.0;

/// `--render-preview` 的「通知」群組六種狀態：全部允許、設定檔讀不懂而先關閉（提示）、全域關閉
/// （各列淡化）、Windows 關閉了通知（各列淡化）、改用系統匣通知、沒有會傳送通知的小工具。
pub(super) fn preview_states(
    base: &ManagerCenterInput,
) -> Vec<(
    ManagerCenterInput,
    ManagerPreviewOverlay,
    usize,
    &'static str,
)> {
    let rows: Vec<ManagerNotifyRow> = base
        .widgets
        .iter()
        .filter(|e| e.is_primary_instance() && e.manifest.permissions.notifications)
        .map(|e| notify_row(&e.manifest, true))
        .collect();
    let with = |view: ManagerNotifyView| {
        let mut input = base.clone();
        input.stacks = Vec::new();
        input.notify = view;
        input
    };
    let overlay = ManagerPreviewOverlay {
        content_scroll: PREVIEW_NOTIFY_SCROLL,
        ..ManagerPreviewOverlay::default()
    };
    let mut mixed = rows.clone();
    if let Some(last) = mixed.last_mut() {
        last.enabled = false;
    }
    [
        (
            ManagerNotifyView {
                global_enabled: true,
                system: ManagerNotifySystem::Allowed,
                rows: mixed,
                reset_notice: false,
            },
            "manager_notify_on",
        ),
        (
            ManagerNotifyView {
                global_enabled: false,
                system: ManagerNotifySystem::Allowed,
                rows: rows.clone(),
                reset_notice: true,
            },
            "manager_notify_reset",
        ),
        (
            ManagerNotifyView {
                global_enabled: false,
                system: ManagerNotifySystem::Allowed,
                rows: rows.clone(),
                reset_notice: false,
            },
            "manager_notify_global_off",
        ),
        (
            ManagerNotifyView {
                global_enabled: true,
                system: ManagerNotifySystem::Blocked,
                rows: rows.clone(),
                reset_notice: false,
            },
            "manager_notify_blocked",
        ),
        (
            ManagerNotifyView {
                global_enabled: true,
                system: ManagerNotifySystem::TrayFallback,
                rows,
                reset_notice: false,
            },
            "manager_notify_fallback",
        ),
        (ManagerNotifyView::default(), "manager_notify_empty"),
    ]
    .into_iter()
    .map(|(view, name)| (with(view), overlay.clone(), MANAGER_TAB_APPEARANCE, name))
    .collect()
}

/// 這個實例的提醒是否還要保留：小工具在桌面上，且套件仍有通知權限。停用中（含整併後保留資料）的
/// 小工具不提醒。
fn keeps_schedule(key: &str, persisted: &PersistedLayout, registry: &PackageRegistry) -> bool {
    persisted.enabled_widgets.iter().any(|k| k == key)
        && registry.get(deskkit_common::package_of(key)).map_or_else(
            // 舊套件還沒整併成功（下次啟動會再試）：提醒要跟著搬，不可先刪
            || deskkit_common::family::migration::renamed_legacy(key).is_some(),
            |p| p.manifest.permissions.notifications,
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只有行程與低電量通知會問有沒有在玩遊戲；其他小工具不受影響，也不多查一次。
    #[test]
    fn event_and_battery_notices_are_silent_during_a_game() {
        for key in [
            "com.deskkit.time",
            "com.deskkit.time#2",
            "com.deskkit.power",
        ] {
            assert!(silent_in_game(key, || true), "{key}");
            assert!(!silent_in_game(key, || false), "{key}");
        }
        assert!(!silent_in_game("com.deskkit.timer", || {
            unreachable!("不必查詢前景程式")
        }));
    }

    /// 通知被關閉時沒有人看到：不算通知過，重新打開後才通知那一次。
    #[test]
    fn a_muted_low_battery_notice_does_not_count_as_announced() {
        let t0 = crate::current_unix_ms();
        let h = handle(t0);
        let announce = |blocked: bool| {
            let mut accepted = false;
            h.lock().low_battery(
                |_, notify| accepted = notify("com.deskkit.power", note("滑鼠電量偏低")),
                blocked,
                t0,
            );
            (accepted, h.lock().take_outbox().len())
        };
        h.lock().set_enabled(Some("com.deskkit.power"), false);
        assert_eq!(announce(false), (false, 0));
        h.lock().set_enabled(Some("com.deskkit.power"), true);
        h.lock().set_enabled(None, false);
        assert_eq!(announce(false), (false, 0));
        h.lock().set_enabled(None, true);
        assert_eq!(announce(true), (false, 0), "Windows 關閉了通知");
        assert_eq!(announce(false), (true, 1));
    }

    /// 通知過的裝置立即寫檔，重新啟動後仍然記得。
    #[test]
    fn announced_low_batteries_are_remembered_across_restarts() {
        let t0 = crate::current_unix_ms();
        let h = handle(t0);
        h.lock().low_battery(
            |sent, notify| {
                assert!(notify("com.deskkit.power", note("滑鼠電量偏低")));
                sent.push("mouse|A".to_string());
            },
            false,
            t0,
        );
        assert_eq!(h.lock().take_outbox().len(), 1);
        let saved = h.lock().take_save(t0).expect("立即寫入").to_json();
        let (store, state) = NotifyStore::load_json(&saved);
        assert_eq!(state, StoreLoad::Intact);
        NotifyCenter::new(store, t0).low_battery(
            |sent, _| assert_eq!(*sent, ["mouse|A".to_string()]),
            false,
            t0,
        );
        // 沒有改變就不寫檔
        h.lock().low_battery(|_, _| {}, false, t0);
        assert!(h.lock().take_save(t0 + 60_000).is_none());
    }

    #[test]
    fn schedules_of_widgets_waiting_for_migration_are_kept() {
        let registry = PackageRegistry::default();
        let persisted = PersistedLayout {
            enabled_widgets: vec!["com.deskkit.pomodoro#2".into(), "com.example.gone".into()],
            ..PersistedLayout::default()
        };
        let keeps = |key: &str| keeps_schedule(key, &persisted, &registry);
        assert!(keeps("com.deskkit.pomodoro#2"));
        assert!(!keeps("com.deskkit.pomodoro"), "不在桌面上");
        assert!(!keeps("com.example.gone"), "套件已移除");
    }

    /// 開關已併到新的套件之後，還沒整併的舊小工具的提醒同樣遵守它。
    #[test]
    fn a_waiting_widget_follows_the_switch_of_its_merged_package() {
        let t0 = crate::current_unix_ms();
        let h = handle(t0);
        h.lock().set_enabled(Some("com.deskkit.timer"), false);
        assert_eq!(
            h.lock().send_now("com.deskkit.pomodoro", note("a"), t0),
            Ok(())
        );
        assert_eq!(h.lock().take_outbox().len(), 0);
        h.lock().set_enabled(Some("com.deskkit.timer"), true);
        assert_eq!(
            h.lock().send_now("com.deskkit.pomodoro", note("a"), t0),
            Ok(())
        );
        assert_eq!(h.lock().take_outbox().len(), 1);
    }

    /// 整併時提醒檔被鎖住、寫不進去：這次啟動就以新的鍵載入，新的小工具重新預約同一則提醒
    /// 只會響一次，也不會以舊的套件 ID 署名。
    #[test]
    fn a_reminder_rings_once_when_the_file_could_not_be_rewritten() {
        let dir = std::env::temp_dir().join(format!(
            "deskkit-notify-merge-{}-{}",
            std::process::id(),
            crate::current_unix_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(NOTIFY_FILE_NAME);
        let old = NotifyStore {
            scheduled: vec![entry("phase-end", 1_900_000_000_000, "專注結束")],
            ..NotifyStore::default()
        };
        save_store(&path, &old);
        let layout = PersistedLayout {
            enabled_widgets: vec!["com.deskkit.pomodoro".into()],
            ..PersistedLayout::default()
        };
        deskkit_desktop::save_layout_atomic(&dir.join("layout.json"), &layout).unwrap();
        // 只允許別人讀取：無法取代
        let lock = std::os::windows::fs::OpenOptionsExt::share_mode(
            std::fs::OpenOptions::new().read(true),
            1,
        )
        .open(&path)
        .unwrap();
        assert!(matches!(
            crate::package_migration::run(&crate::package_migration::Options {
                data_dir: &dir,
                held: &crate::package_migration::Held::default(),
                first_run_order: &[],
                now: std::time::SystemTime::now(),
                utc_offset_minutes: 480,
                clean_up: crate::package_migration::CleanUp::OnLaterLaunch,
                free_bytes: None,
            }),
            Ok(crate::package_migration::Outcome::Migrated(_))
        ));
        drop(lock);
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("com.deskkit.pomodoro"), "{raw}");

        let (store, _, renamed) = load_store(&path);
        assert!(renamed);
        assert_eq!(store.scheduled.len(), 1);
        let waiting = store.scheduled[0].clone();
        assert_eq!(waiting.instance_key, "com.deskkit.timer");
        let t0 = waiting.at_ms - 60_000;
        let h = CenterHandle(Arc::new(Mutex::new(NotifyCenter::new(store, t0))));
        // 新的小工具啟動後依自己的狀態重新預約（時間差了幾毫秒）
        assert!(
            h.lock()
                .schedule_entry(
                    ScheduledNotification {
                        at_ms: waiting.at_ms + 5,
                        ..waiting.clone()
                    },
                    t0
                )
                .is_ok()
        );
        assert!(h.lock().poll(waiting.at_ms + 5));
        let out = h.lock().take_outbox();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].instance_key, "com.deskkit.timer");
        assert!(!h.lock().poll(waiting.at_ms + 60_000));

        // 新的鍵已寫回、檔案裡卻還有舊鍵的同一則：只留新的
        let renewed = ScheduledNotification {
            at_ms: waiting.at_ms + 7,
            ..waiting.clone()
        };
        let both = NotifyStore {
            scheduled: vec![renewed, old.scheduled[0].clone()],
            ..NotifyStore::default()
        };
        save_store(&path, &both);
        let (store, _, _) = load_store(&path);
        assert_eq!(store.scheduled.len(), 1);
        assert_eq!(store.scheduled[0].at_ms, waiting.at_ms + 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 兩張行事曆卡片提醒同一場行程：不同的提前時間也只送最早的一則，重新啟動後也不再送。
    #[test]
    fn copies_of_a_card_send_a_shared_reminder_once() {
        let t0 = crate::current_unix_ms() + STARTUP_HOLD_MS + 1;
        let h = handle(0);
        let shared = |copy: &str, at_ms: u64| ScheduledNotification {
            instance_key: copy.to_string(),
            id: "shared:event-1".to_string(),
            at_ms,
            notification: note("會議"),
            alarm: false,
            sealed: None,
        };
        let (first, second) = ("com.deskkit.time", "com.deskkit.time#2");
        assert_eq!(h.lock().schedule_entry(shared(first, t0), t0), Ok(()));
        assert_eq!(
            h.lock().schedule_entry(shared(second, t0 + 300_000), t0),
            Ok(())
        );
        assert!(h.lock().poll(t0));
        assert_eq!(h.lock().take_outbox().len(), 1);
        assert!(h.lock().poll(t0 + 300_000));
        assert_eq!(h.lock().take_outbox().len(), 0);
        // 重新啟動、卡片重新預約
        let store = NotifyStore::from_json(&h.lock().to_store().to_json());
        let h = CenterHandle(Arc::new(Mutex::new(NotifyCenter::new(store, 0))));
        assert_eq!(
            h.lock().schedule_entry(shared(second, t0 + 400_000), t0),
            Ok(())
        );
        assert!(!h.lock().poll(t0 + 400_000));
        // 別的小工具用了相同的 id 不受影響
        let other = shared("com.example.other", t0 + 400_000);
        assert_eq!(h.lock().schedule_entry(other, t0), Ok(()));
        assert!(h.lock().poll(t0 + 400_000));
        assert_eq!(h.lock().take_outbox().len(), 1);
    }

    fn event(i: usize, at_ms: u64) -> ScheduledNotification {
        ScheduledNotification {
            instance_key: "com.deskkit.time".to_string(),
            id: format!("shared:event-{i}"),
            at_ms,
            notification: Notification {
                body: "14:00 開始".to_string(),
                urgency: Urgency::Normal,
                ..note(&format!("會議{i}"))
            },
            alarm: false,
            sealed: None,
        }
    }

    #[test]
    fn four_events_that_start_together_are_all_announced() {
        let t0 = crate::current_unix_ms() + STARTUP_HOLD_MS + 1;
        let mut c = NotifyCenter::new(NotifyStore::default(), 0);
        for i in 1..=4 {
            assert_eq!(c.schedule_entry(event(i, t0), t0 - 1), Ok(()));
        }
        assert!(c.poll(t0));
        let out = c.take_outbox();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].notification.title, "4 個提醒");
        assert_eq!(
            out[0].notification.body,
            "會議1 14:00 開始；會議2 14:00 開始；會議3 14:00 開始；…等 4 個"
        );
        assert!((1..=4).all(|i| c.store.already_sent(&event(i, t0))));
    }

    /// 超出頻率上限的提醒不算已送出：稍後再試，直到過期。
    #[test]
    fn a_reminder_over_the_limit_is_tried_again() {
        let t0 = crate::current_unix_ms() + STARTUP_HOLD_MS + 1;
        let mut c = NotifyCenter::new(NotifyStore::default(), 0);
        for i in 1..=4 {
            let at = t0 + i as u64 * 1_000;
            assert_eq!(c.schedule_entry(event(i, at), t0), Ok(()));
            assert!(c.poll(at));
        }
        assert_eq!(c.take_outbox().len(), 3);
        assert!(!c.store.already_sent(&event(4, t0)));
        let mut now = t0 + 4_000;
        let mut sent = 0;
        for _ in 0..8 {
            now += deskkit_common::notify_policy::RETRY_MS;
            c.poll(now);
            sent += c.take_outbox().len();
        }
        assert_eq!(sent, 1);
        assert!(c.store.already_sent(&event(4, t0)) && c.schedule.is_empty());
    }

    /// 行程名稱與地點不以明文留在磁碟上；重新啟動後提醒仍是完整的。
    #[test]
    fn reminder_texts_are_protected_on_disk() {
        let dir = std::env::temp_dir().join(format!(
            "deskkit-notify-sealed-{}-{}",
            std::process::id(),
            crate::current_unix_ms()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(NOTIFY_FILE_NAME);
        let store = NotifyStore {
            scheduled: vec![event(1, 1_900_000_000_000)],
            ..NotifyStore::default()
        };
        save_store(&path, &store);
        let raw = std::fs::read_to_string(&path).expect("written");
        assert!(!raw.contains("會議") && !raw.contains("14:00"), "{raw}");
        assert_eq!(load_store(&path), (store.clone(), false, false));
        // 舊版寫下的明文：讀得出來，並要求寫回
        std::fs::write(&path, store.to_json()).expect("plain");
        assert_eq!(load_store(&path), (store.clone(), false, true));
        // 換了電腦或使用者而解不開：仍然提醒
        let broken = raw.replace("dpapi", "other");
        std::fs::write(&path, broken).expect("broken");
        let (read, _, _) = load_store(&path);
        assert_eq!(read.scheduled[0].notification.title, "提醒");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn note(title: &str) -> Notification {
        Notification {
            title: title.to_string(),
            body: String::new(),
            urgency: Urgency::TimeSensitive,
            on_click: ClickAction::RevealWidget,
            expires_after_secs: Some(600),
        }
    }

    fn handle(now_ms: u64) -> CenterHandle {
        CenterHandle(Arc::new(Mutex::new(NotifyCenter::new(
            NotifyStore::default(),
            now_ms,
        ))))
    }

    fn origin(key: &str) -> NotifyOrigin<'_> {
        NotifyOrigin {
            widget_id: deskkit_common::package_of(key),
            instance_key: key,
            alarm: false,
        }
    }

    #[test]
    fn switches_take_effect_immediately_and_hide_the_setting_from_widgets() {
        let t0 = crate::current_unix_ms();
        let h = handle(t0);
        h.lock().set_enabled(Some("com.deskkit.pomodoro"), false);
        assert_eq!(
            h.lock().send_now("com.deskkit.pomodoro", note("a"), t0),
            Ok(())
        );
        assert_eq!(h.lock().take_outbox().len(), 0);
        h.lock().set_enabled(Some("com.deskkit.pomodoro"), true);
        h.lock().set_enabled(None, false);
        assert_eq!(
            h.lock().send_now("com.deskkit.pomodoro#2", note("b"), t0),
            Ok(())
        );
        assert_eq!(h.lock().take_outbox().len(), 0);
        h.lock().set_enabled(None, true);
        assert_eq!(
            h.lock().send_now("com.deskkit.pomodoro#2", note("c"), t0),
            Ok(())
        );
        assert_eq!(h.lock().take_outbox().len(), 1);
        let saved = h.lock().to_store();
        assert!(saved.global_enabled && saved.per_widget.is_empty());
    }

    #[test]
    fn schedules_wait_for_the_startup_hold_then_fire_exactly_once() {
        let t0 = crate::current_unix_ms();
        let h = handle(t0);
        assert!(
            h.schedule(
                origin("com.deskkit.pomodoro"),
                "phase-end",
                t0 + 1_000,
                note("專注結束")
            )
            .is_ok()
        );
        // 排程變更合併寫檔（2 秒）比啟動穩定期（5 秒）早到期：先寫檔，再等穩定期
        assert!(h.lock().next_wake_ms() < Some(t0 + STARTUP_HOLD_MS));
        assert!(h.lock().take_save(u64::MAX).is_some());
        assert_eq!(h.lock().next_wake_ms(), Some(t0 + STARTUP_HOLD_MS));
        assert!(!h.lock().poll(t0 + 2_000), "startup hold");
        assert!(h.lock().poll(t0 + STARTUP_HOLD_MS));
        let out = h.lock().take_outbox();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].instance_key, "com.deskkit.pomodoro");
        assert!(!h.lock().poll(t0 + STARTUP_HOLD_MS + 1_000));
        assert!(h.lock().take_save(u64::MAX).is_some(), "fired entry saved");
        assert_eq!(
            h.lock().next_wake_ms(),
            None,
            "nothing scheduled: no wakeups"
        );
    }

    #[test]
    fn exit_flush_writes_a_debounced_schedule_at_once() {
        let t0 = crate::current_unix_ms();
        let h = handle(t0);
        assert!(
            h.schedule(
                origin("com.deskkit.pomodoro"),
                "phase-end",
                t0 + 60_000,
                note("專注結束")
            )
            .is_ok()
        );
        // 還在 2 秒合併期間：一般的寫檔時機不會寫。排程以真實時鐘記錄變更時間，
        // 這裡也要取當下時間；用 `t0` 推算可能早於變更時間，會被當成時鐘往回調而立即寫檔
        assert!(h.lock().take_save(crate::current_unix_ms()).is_none());
        let dir =
            std::env::temp_dir().join(format!("deskkit-notify-flush-{}-{t0}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join(NOTIFY_FILE_NAME);
        assert!(flush_pending(&mut h.lock(), &path), "結束時立即寫入");
        let raw = std::fs::read_to_string(&path).expect("written");
        assert!(!raw.contains("專注結束"), "文字不以明文保存：{raw}");
        let (saved, _, _) = load_store(&path);
        assert_eq!(saved.to_json(), h.lock().to_store().to_json());
        assert!(raw.contains("phase-end"));
        assert!(!flush_pending(&mut h.lock(), &path), "沒有變更時不再寫");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_inside_the_expiry_window_replays_from_the_saved_file() {
        let t0 = crate::current_unix_ms();
        let h = handle(t0);
        assert!(
            h.schedule(
                origin("com.deskkit.pomodoro"),
                "phase-end",
                t0 + 60_000,
                note("專注結束")
            )
            .is_ok()
        );
        let raw = h.lock().to_store().to_json();
        // 程式在到期前結束、到期後 3 分鐘重新啟動
        let restarted = CenterHandle(Arc::new(Mutex::new(NotifyCenter::new(
            NotifyStore::from_json(&raw),
            t0 + 240_000,
        ))));
        assert!(restarted.lock().poll(t0 + 240_000 + STARTUP_HOLD_MS));
        assert_eq!(restarted.lock().take_outbox().len(), 1);
        // 超過逾時（600 秒）才重新啟動：不補發
        let late = CenterHandle(Arc::new(Mutex::new(NotifyCenter::new(
            NotifyStore::from_json(&raw),
            t0 + 3_600_000,
        ))));
        assert!(late.lock().poll(t0 + 3_600_000 + STARTUP_HOLD_MS));
        assert_eq!(late.lock().take_outbox().len(), 0);
    }

    #[test]
    fn sink_reports_quota_and_cancel_results_synchronously() {
        let t0 = crate::current_unix_ms();
        let h = handle(t0);
        for i in 0..8 {
            assert!(
                h.schedule(
                    origin("com.deskkit.countdown"),
                    &format!("d{i}"),
                    t0 + 10_000,
                    note("x")
                )
                .is_ok()
            );
        }
        assert_eq!(
            h.schedule(
                origin("com.deskkit.countdown"),
                "d8",
                t0 + 10_000,
                note("x")
            ),
            Err(NotifyError::QuotaExceeded)
        );
        assert!(h.cancel(origin("com.deskkit.countdown"), "d0"));
        assert!(!h.cancel(origin("com.deskkit.countdown"), "d0"));
        h.cancel_all(origin("com.deskkit.countdown"));
        assert!(h.lock().take_save(u64::MAX).is_some());
        assert_eq!(h.lock().next_wake_ms(), None);
        // 立即通知同樣走頻率上限
        for i in 0..3 {
            assert!(
                h.notify(origin("com.deskkit.timer"), note(&format!("n{i}")))
                    .is_ok()
            );
        }
        assert_eq!(
            h.notify(origin("com.deskkit.timer"), note("n3")),
            Err(NotifyError::RateLimited)
        );
    }

    #[test]
    fn countdown_reminder_missed_while_off_fires_once_after_a_restart_at_ten() {
        // 目標日 09:00 的提醒（逾時 86400 秒），電腦 09:00 關著、10:00 開機
        let nine = 1_800_000_000_000;
        let mut c = NotifyCenter::new(NotifyStore::default(), nine - 3_600_000);
        let reminder = Notification {
            title: "發表會就是今天".into(),
            body: "你倒數的日子到了。".into(),
            urgency: Urgency::Normal,
            on_click: ClickAction::RevealWidget,
            expires_after_secs: Some(86_400),
        };
        let saved = ScheduledNotification {
            instance_key: "com.deskkit.countdown".into(),
            id: "target-day".into(),
            at_ms: nine,
            notification: reminder,
            alarm: false,
            sealed: None,
        };
        assert!(c.schedule_entry(saved, nine - 3_600_000).is_ok());
        let raw = c.to_store().to_json();
        let ten = nine + 3_600_000;
        let mut restarted = NotifyCenter::new(NotifyStore::from_json(&raw), ten);
        // 小工具重新載入時不碰這一則（見倒數日的測試），啟動穩定期過後宿主補發一次
        assert!(!restarted.poll(ten + 1_000));
        assert!(restarted.poll(ten + STARTUP_HOLD_MS));
        let out = restarted.take_outbox();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].notification.title, "發表會就是今天");
        assert!(!restarted.poll(ten + 60_000));
        assert_eq!(restarted.take_outbox(), Vec::new(), "exactly once");
    }

    fn entry(id: &str, at_ms: u64, title: &str) -> ScheduledNotification {
        ScheduledNotification {
            instance_key: "com.deskkit.pomodoro".to_string(),
            id: id.to_string(),
            at_ms,
            notification: note(title),
            alarm: false,
            sealed: None,
        }
    }

    #[test]
    fn fired_entries_are_saved_at_once_so_a_hard_kill_cannot_replay_them() {
        let t0 = 1_800_000_000_000;
        let mut c = NotifyCenter::new(NotifyStore::default(), t0);
        assert!(
            c.schedule_entry(entry("phase-end", t0 + 10_000, "a"), t0)
                .is_ok()
        );
        assert!(c.take_save(t0 + SAVE_DEBOUNCE_MS).is_some());
        let fire = t0 + 10_000;
        assert!(c.poll(fire));
        assert_eq!(c.take_outbox().len(), 1);
        // 送出的同一輪就寫入（不等合併）：此時被強制結束，重新啟動也不會再送一次
        assert_eq!(c.next_wake_ms(), Some(fire));
        let saved = c.take_save(fire);
        assert!(saved.is_some_and(|s| s.scheduled.is_empty()));
        // 小工具造成的變更照常合併
        assert!(
            c.schedule_entry(entry("phase-end", fire + 60_000, "b"), fire)
                .is_ok()
        );
        assert_eq!(c.take_save(fire + 1), None);
    }

    #[test]
    fn unreadable_settings_turn_notifications_off_with_a_one_time_notice() {
        let dir = std::env::temp_dir().join(format!(
            "deskkit-notify-reset-{}-{}",
            std::process::id(),
            crate::current_unix_ms()
        ));
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let path = dir.join(NOTIFY_FILE_NAME);
        assert!(std::fs::write(&path, "").is_ok());
        let (store, notice, _) = load_store(&path);
        assert!(notice && !store.global_enabled);
        assert!(path.with_extension("json.bad").exists());
        // 使用者自己關掉的不提示
        let off = NotifyStore {
            global_enabled: false,
            ..NotifyStore::default()
        };
        save_store(&path, &off);
        assert_eq!(load_store(&path), (off, false, false));
        assert!(std::fs::remove_file(&path).is_ok());
        assert_eq!(
            load_store(&path),
            (NotifyStore::default(), false, false),
            "missing file"
        );
        // 切換全域開關後提示消失
        let mut c = NotifyCenter::new(store, 0);
        c.reset_notice = true;
        c.set_enabled(Some("com.deskkit.pomodoro"), false);
        assert!(c.reset_notice);
        c.set_enabled(None, true);
        assert!(!c.reset_notice);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeated_identical_schedules_are_free_and_saves_are_debounced() {
        let t0 = 1_800_000_000_000;
        let mut c = NotifyCenter::new(NotifyStore::default(), t0);
        assert_eq!(c.take_save(t0), None, "nothing changed");
        assert!(
            c.schedule_entry(entry("phase-end", t0 + 60_000, "a"), t0)
                .is_ok()
        );
        // 合併等待期間不寫，主迴圈在到期時醒來寫一次
        assert_eq!(c.take_save(t0 + SAVE_DEBOUNCE_MS - 1), None);
        assert_eq!(c.next_wake_ms(), Some(t0 + SAVE_DEBOUNCE_MS));
        // 每秒一次的相同排程：不扣額度、不寫檔
        for s in 1..=120 {
            assert!(
                c.schedule_entry(entry("phase-end", t0 + 60_000, "a"), t0 + s * 1_000)
                    .is_ok()
            );
            if s == 1 {
                assert!(c.take_save(t0 + SAVE_DEBOUNCE_MS).is_some());
            }
        }
        assert_eq!(
            c.take_save(t0 + 200_000),
            None,
            "identical reschedules never write"
        );
        // 一秒內多次變更只寫一次
        for i in 0..5 {
            assert!(
                c.schedule_entry(entry("phase-end", t0 + 90_000 + i, "a"), t0 + 300_000 + i)
                    .is_ok()
            );
        }
        assert!(c.cancel_entry("com.deskkit.pomodoro", "phase-end", t0 + 300_500));
        assert!(!c.cancel_entry("com.deskkit.pomodoro", "phase-end", t0 + 300_600));
        assert_eq!(c.take_save(t0 + 301_000), None);
        let saved = c.take_save(t0 + 300_000 + SAVE_DEBOUNCE_MS);
        assert!(saved.is_some_and(|s| s.scheduled.is_empty()));
        assert_eq!(c.take_save(t0 + 400_000), None);
        assert_eq!(c.next_wake_ms(), None, "nothing pending: no wakeups");
    }

    #[test]
    fn schedule_churn_runs_out_of_budget_but_cancels_always_work() {
        let t0 = 1_800_000_000_000;
        let mut c = NotifyCenter::new(NotifyStore::default(), t0);
        let mut granted = 0;
        for s in 0..60u64 {
            match c.schedule_entry(entry("tick", t0 + 600_000 + s, "a"), t0 + s * 100) {
                Ok(()) => granted += 1,
                Err(err) => assert_eq!(err, NotifyError::RateLimited),
            }
        }
        assert_eq!(granted, 20);
        assert!(c.cancel_entry("com.deskkit.pomodoro", "tick", t0 + 6_000));
        // 額度用完時取消仍然有效；15 秒後可以再排
        assert!(
            c.schedule_entry(entry("tick", t0 + 700_000, "a"), t0 + 21_000)
                .is_ok()
        );
    }

    #[test]
    fn removed_or_unpermitted_instances_lose_their_schedules() {
        let t0 = crate::current_unix_ms();
        let h = handle(t0);
        assert!(
            h.schedule(origin("com.deskkit.pomodoro"), "a", t0 + 10_000, note("x"))
                .is_ok()
        );
        assert!(
            h.schedule(
                origin("com.deskkit.pomodoro#2"),
                "a",
                t0 + 10_000,
                note("x")
            )
            .is_ok()
        );
        h.lock().retain(|k| k == "com.deskkit.pomodoro", t0);
        let saved = h.lock().to_store();
        assert_eq!(saved.scheduled.len(), 1);
        assert_eq!(saved.scheduled[0].instance_key, "com.deskkit.pomodoro");
    }
}
