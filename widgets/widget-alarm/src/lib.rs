//! 小工具 `com.deskkit.alarm`：鬧鐘。
//!
//! 卡片只負責清單、編輯與排程；時間到了由宿主響鈴（Windows 通知），結果以 `notify_events` 交回來。
//! 電腦睡眠或關機時不會響，錯過的會老實標出來。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

pub mod edit;
pub mod first_time;
pub mod list;
pub mod model;
pub mod place;
pub mod ringing;

#[cfg(test)]
mod tests;

use std::cell::Cell;

use deskkit_sdk::time::{HOST_TZ_CONFIG_KEY, config_pairs};
use deskkit_sdk::time_text::parse_clock;
use deskkit_sdk::{
    CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, FlatNodeKind, FlatUiNode, FrameContext,
    NOTIFY_EVENTS_CONFIG_KEY, UiNode, Widget, WidgetSize, card_prompt_uri,
    host_cancel_notification, host_kv_get, host_kv_set, host_open_uri, host_request_wakeup,
    host_schedule_notification, parse_notify_events,
};

use list::View;
use model::{Book, EVERY_DAY, WEEKEND, WORKDAYS, Zone};

/// 套件識別碼。
pub const PACKAGE_ID: &str = "com.deskkit.alarm";

/// 示意畫面的內容（只由管理中心的預覽與版面稽核推送；不保存、不排程）：
/// 以 `|` 分隔的鬧鐘，後面可接 `@ring=<id>`、`@snooze=<id>`、`@missed=<id>`、`@asleep=<id>`、`@game=<id>`、`@unanswered=<id>`、
/// `@edit=<id>`、`@armed=<id>`。
const PREVIEW_KEY: &str = "alarm_preview_state";
/// 宿主附加的下一次時差變動。
const TZ_NEXT_KEY: &str = "host_tz_next";
const KV_ALARMS: &str = "alarms_v1";
const KV_STATE: &str = "alarm_state_v1";

const MINUTE_MS: u64 = 60_000;
/// 按了垃圾桶之後多久內再按一次才刪除。
const ARMED_MS: u64 = 3_000;
/// 暫時說明、翻到別的鬧鐘後多久恢復。
const REVERT_MS: u64 = 60_000;

const HINT: (&str, &str) = ("電腦睡眠或關機時不會響", "睡眠時不會響");
const FULL: (&str, &str) = ("最多 8 個鬧鐘", "最多 8 個鬧鐘");

/// 一段時間後恢復的狀態；到期時間在下一次喚醒時才知道（點擊時宿主不提供時間）。
#[derive(Debug, Clone, Copy)]
struct Timed<T> {
    value: T,
    until: Option<u64>,
}

impl<T> Timed<T> {
    const fn new(value: T) -> Self {
        Self { value, until: None }
    }
}

/// 起算或檢查到期；回傳是否剛好到期（已清除）。
fn expire<T>(slot: &mut Option<Timed<T>>, now: u64, keep_ms: u64) -> bool {
    let Some(timed) = slot else { return false };
    let until = *timed.until.get_or_insert(now + keep_ms);
    // 系統時間往回調時不會卡住
    let over = until <= now || until > now + keep_ms;
    if over {
        *slot = None;
    }
    over
}

/// 鬧鐘小工具。
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // 各自獨立的旗標，不構成狀態機
pub struct AlarmWidget {
    book: Book,
    zone: Zone,
    now: u64,
    use_24h: bool,
    snooze_minutes: u64,
    /// 正在編輯哪一個
    editing: Option<u32>,
    /// 對話框送回來的時間要套用到哪一個
    prompt_target: Option<u32>,
    armed: Option<Timed<u32>>,
    cursor: Option<Timed<u32>>,
    page: Option<Timed<usize>>,
    flash: Option<Timed<(&'static str, &'static str)>>,
    /// 按了「稍後」、等下一次喚醒才知道時間的
    snoozing: Vec<model::Ring>,
    /// 清單有變動，下一次喚醒重新排程
    replan: bool,
    /// 有變動要保存
    unsaved: bool,
    /// 示意內容：只在記憶體，不保存也不排程
    preview: Option<String>,
    preview_stale: bool,
    /// 目前尺寸一頁幾列（繪製時記下，翻頁時使用）
    rows: Cell<usize>,
}

impl Default for AlarmWidget {
    fn default() -> Self {
        Self {
            book: Book::default(),
            zone: Zone::default(),
            now: 0,
            use_24h: true,
            snooze_minutes: 10,
            editing: None,
            prompt_target: None,
            armed: None,
            cursor: None,
            page: None,
            flash: None,
            snoozing: Vec::new(),
            replan: true,
            unsaved: false,
            preview: None,
            preview_stale: false,
            rows: Cell::new(3),
        }
    }
}

impl AlarmWidget {
    fn apply_config(&mut self, config: &str) {
        let mut zone = self.zone;
        for (key, value) in config_pairs(config) {
            match key {
                "use_24h" => {
                    let on = value != "false";
                    // 通知標題的時間寫法跟著改
                    self.replan |= on != self.use_24h;
                    self.use_24h = on;
                }
                "snooze_minutes" => {
                    if let Some(minutes) = value.parse().ok().filter(|m| (1..=60).contains(m)) {
                        self.snooze_minutes = minutes;
                    }
                }
                HOST_TZ_CONFIG_KEY => zone.offset = value.parse().unwrap_or(zone.offset),
                TZ_NEXT_KEY => {
                    zone.next = value
                        .split_once(';')
                        .and_then(|(at, after)| Some((at.parse().ok()?, after.parse().ok()?)));
                }
                NOTIFY_EVENTS_CONFIG_KEY if self.preview.is_none() => {
                    if self.book.apply(&parse_notify_events(value)) {
                        self.replan = true;
                        self.unsaved = true;
                    }
                }
                PREVIEW_KEY if self.preview.as_deref() != Some(value) => {
                    self.preview = Some(value.to_string());
                    self.preview_stale = true;
                }
                _ => {}
            }
        }
        if zone != self.zone {
            self.zone = zone;
            self.replan = true;
        }
    }

    /// 套用示意內容（要知道現在幾點才能擺出「正在響」等狀態）。
    fn stage_preview(&mut self) {
        let Some(wire) = &self.preview else { return };
        let mut parts = wire.split('@');
        self.book = Book::with_alarms(model::parse_alarms(parts.next().unwrap_or_default()));
        (self.editing, self.armed) = (None, None);
        for scene in parts {
            let Some((name, id)) = scene.trim_matches('|').split_once('=') else {
                continue;
            };
            let Ok(id) = id.trim().parse() else { continue };
            match name {
                "edit" => self.editing = Some(id),
                "armed" => {
                    self.editing = Some(id);
                    self.armed = Some(Timed::new(id));
                }
                _ => self.book.stage(name, id, self.now, self.zone),
            }
        }
        self.preview_stale = false;
    }

    fn view(&self, now: u64) -> View<'_> {
        View {
            book: &self.book,
            zone: self.zone,
            now,
            use_24h: self.use_24h,
            cursor: self.cursor.map(|c| c.value),
            page: self.page.map(|p| p.value),
            flash: self.flash.map(|f| f.value),
            snooze_minutes: self.snooze_minutes,
        }
    }

    /// 清單或鬧鐘有改：下一次喚醒重排並保存。
    fn changed(&mut self) {
        self.replan = true;
        self.unsaved = true;
    }

    fn edit(&mut self, id: u32, change: impl FnOnce(&mut model::Alarm)) {
        self.book.edit(id, change);
        self.armed = None;
        self.changed();
    }

    /// 開啟對話框；`target` 為 `None` 時新增。
    fn open_prompt(&mut self, target: Option<u32>) {
        self.prompt_target = target;
        let uri = match target.and_then(|id| self.book.get(id)) {
            Some(alarm) => {
                let text = format!("{:02}:{:02} {}", alarm.hour, alarm.minute, alarm.label);
                card_prompt_uri("edit_time", text.trim_end())
            }
            None => card_prompt_uri("add_alarm", ""),
        };
        let _ = host_open_uri(&uri);
    }

    fn add(&mut self, hour: u8, minute: u8, label: &str) -> Option<u32> {
        let id = self.book.add(hour, minute, label);
        if id.is_none() {
            self.flash = Some(Timed::new(FULL));
        } else {
            self.cursor = None;
            self.page = None;
            self.changed();
        }
        id
    }

    /// 停止正在響的全部；`again` 為真時過幾分鐘再響一次。
    fn answer(&mut self, again: bool) {
        for ring in self.book.take_ringing() {
            // 宿主收掉畫面上的通知並停止鈴聲
            if self.preview.is_none() {
                let _ = host_cancel_notification(&ring.id);
            }
            if again {
                self.snoozing.push(ring);
            } else {
                self.book.finish(&ring);
            }
        }
        self.changed();
    }

    /// 編輯畫面的鍵；不是編輯動作時回傳 `false`。
    fn edit_action(&mut self, id: u32, action: &str) -> bool {
        match action {
            "hour_dec" => self.edit(id, |a| a.hour = (a.hour + 23) % 24),
            "hour_inc" => self.edit(id, |a| a.hour = (a.hour + 1) % 24),
            // 每次 5 分、循環且不進位到時；精確到分用對話框
            "min_dec" => self.edit(id, |a| {
                a.minute = if a.minute % 5 == 0 {
                    (a.minute + 55) % 60
                } else {
                    a.minute / 5 * 5
                };
            }),
            "min_inc" => self.edit(id, |a| a.minute = (a.minute / 5 * 5 + 5) % 60),
            "repeat" => self.edit(id, |a| {
                a.days = match a.days {
                    0 => EVERY_DAY,
                    EVERY_DAY => WORKDAYS,
                    WORKDAYS => WEEKEND,
                    _ => 0,
                };
            }),
            "relabel" => self.open_prompt(Some(id)),
            "done" => {
                self.editing = None;
                self.armed = None;
            }
            "delete" if self.armed.is_some_and(|a| a.value == id) => {
                self.book.remove(id);
                for ring in self.book.take_orphans() {
                    if self.preview.is_none() {
                        let _ = host_cancel_notification(&ring.id);
                    }
                }
                self.editing = None;
                self.armed = None;
                self.cursor = None;
                self.changed();
            }
            "delete" => self.armed = Some(Timed::new(id)),
            _ => {
                let day = action
                    .strip_prefix("day:")
                    .and_then(|d| d.parse::<u8>().ok());
                let Some(day) = day.filter(|d| *d < 7) else {
                    return false;
                };
                self.edit(id, |a| a.days ^= 1 << day);
            }
        }
        true
    }

    fn turn_page(&mut self, step: impl FnOnce(usize, usize) -> usize) {
        let (_, page, pages) = self.view(self.now).page_of(self.rows.get().max(1));
        self.page = Some(Timed::new(step(page, pages)));
    }

    fn list_action(&mut self, action: &str) -> bool {
        let shown = self.view(self.now).focus().map(|a| a.id);
        match action {
            "add" => self.editing = self.add(7, 0, ""),
            "prompt_add" => self.open_prompt(None),
            "toggle_next" => {
                let Some(id) = shown else { return false };
                self.edit(id, |a| a.on = !a.on);
                // 關掉之後先停在同一個，按錯了可以馬上再打開
                self.cursor = Some(Timed::new(id));
            }
            "view_next" => {
                let Some(id) = shown else { return false };
                self.book.clear_note(id);
                self.unsaved = true;
                let alarms = self.book.alarms();
                let at = alarms.iter().position(|a| a.id == id).unwrap_or(0);
                let next = alarms[(at + 1) % alarms.len()].id;
                self.cursor = Some(Timed::new(next));
            }
            "edit_shown" => {
                self.editing = shown;
                self.note_seen(shown);
            }
            "edit_next" => {
                let next = self.book.next(self.now, self.zone).map(|(a, _)| a.id);
                self.open_prompt(next.or(shown));
            }
            "page_prev" => self.turn_page(|page, _| page.saturating_sub(1)),
            "page_next" => self.turn_page(|page, pages| (page + 1).min(pages - 1)),
            "page_cycle" => self.turn_page(|page, pages| (page + 1) % pages),
            "disable_all" => {
                if !self.book.disable_all() {
                    return false;
                }
                self.changed();
            }
            _ if action.starts_with("suggest:") => return self.accept(action),
            "snooze" => self.answer(true),
            "dismiss" => self.answer(false),
            _ => {
                let Some((verb, id)) = action.split_once(':') else {
                    return false;
                };
                let Some(id) = id.parse().ok().filter(|id| self.book.get(*id).is_some()) else {
                    return false;
                };
                match verb {
                    "toggle" => self.edit(id, |a| a.on = !a.on),
                    "seen" => self.note_seen(Some(id)),
                    "edit" => {
                        self.editing = Some(id);
                        self.note_seen(Some(id));
                    }
                    _ => return false,
                }
            }
        }
        true
    }

    /// 按了還沒有鬧鐘時的建議：新增並打開編輯。連按兩下只算一次。
    fn accept(&mut self, action: &str) -> bool {
        let index = action.rsplit(':').next().and_then(|i| i.parse().ok());
        let suggestion = index.and_then(|i: usize| first_time::SUGGESTIONS.get(i));
        let Some((hour, minute, days)) = suggestion.filter(|_| self.book.alarms().is_empty())
        else {
            return false;
        };
        let Some(id) = self.add(*hour, *minute, "") else {
            return false;
        };
        self.edit(id, |a| a.days = *days);
        self.editing = Some(id);
        true
    }

    fn note_seen(&mut self, id: Option<u32>) {
        if let Some(id) = id.filter(|id| self.book.note(*id).is_some()) {
            self.book.clear_note(id);
            self.unsaved = true;
        }
    }

    /// 對話框送回來的文字（宿主已驗證過格式，這裡用同一個函式讀）。
    fn prompt_answer(&mut self, action: &str, text: &str) -> bool {
        let Ok(clock) = parse_clock(text) else {
            return false;
        };
        let hour = u8::try_from(clock.minute_of_day / 60).unwrap_or(0);
        let minute = u8::try_from(clock.minute_of_day % 60).unwrap_or(0);
        if action == "add_alarm" {
            self.add(hour, minute, &clock.label);
            return true;
        }
        let Some(id) = self
            .prompt_target
            .take()
            .filter(|id| self.book.get(*id).is_some())
        else {
            return false;
        };
        self.edit(id, |a| {
            (a.hour, a.minute) = (hour, minute);
            a.label = model::clean_label(&clock.label);
        });
        true
    }

    /// 重新排好最近的幾次響鈴；宿主暫時不接受時下一次喚醒再試。
    fn reschedule(&mut self) {
        let change = self.book.replan(self.now, self.zone);
        self.replan = false;
        self.unsaved = true;
        for id in &change.cancel {
            let _ = host_cancel_notification(id);
        }
        for ring in &change.schedule {
            let first = ring.alarms.first().and_then(|id| self.book.get(*id));
            let Some(first) = first else { continue };
            let time = self.view(self.now).clock_text(first.hour, first.minute);
            let content = self.book.notification(ring, &time);
            if host_schedule_notification(&ring.id, ring.at, &content).is_err() {
                self.replan = true;
            }
        }
    }

    fn save(&mut self) {
        let saved = host_kv_set(KV_ALARMS, &self.book.alarms_text())
            .and_then(|()| host_kv_set(KV_STATE, &self.book.state_text()));
        self.unsaved = saved.is_err();
    }

    /// 第一次有鬧鐘時，在清單上顯示一次「睡眠或關機時不會響」。
    fn show_hint_once(&mut self) {
        let due = !self.book.hint_shown
            && self.editing.is_none()
            && self.flash.is_none()
            && !self.book.alarms().is_empty();
        if due {
            self.book.hint_shown = true;
            self.unsaved = true;
            self.flash = Some(Timed::new(HINT));
        }
    }

    fn spoken(&self, action: &str) -> Option<String> {
        let (verb, id) = action.split_once(':').unwrap_or((action, ""));
        let shown = || self.view(self.now).focus();
        let alarm = match verb {
            "toggle" | "edit" => self.book.get(id.parse().ok()?),
            "toggle_next" | "edit_shown" => shown(),
            _ => None,
        };
        let named = |verb: &str| {
            let a = alarm?;
            let time = self.view(self.now).clock_text(a.hour, a.minute);
            Some(format!("{verb} {time} {}", a.label).trim_end().to_string())
        };
        match verb {
            "toggle" | "toggle_next" => named(if alarm?.on {
                "關閉鬧鐘"
            } else {
                "開啟鬧鐘"
            }),
            "edit" | "edit_shown" => named("編輯鬧鐘"),
            "suggest" => {
                let suggestion = first_time::SUGGESTIONS.get(id.parse::<usize>().ok()?)?;
                let words = first_time::words(&self.view(self.now), *suggestion);
                Some(format!("建議：新增 {words}的鬧鐘"))
            }
            "add" | "prompt_add" => Some("新增鬧鐘".to_string()),
            "view_next" => Some("看下一個鬧鐘".to_string()),
            "seen" => Some("清除標示".to_string()),
            "relabel" => Some("輸入時間與標籤".to_string()),
            "delete" if self.armed.is_some() => Some("再按一次刪除鬧鐘".to_string()),
            "delete" => Some("刪除鬧鐘".to_string()),
            "done" => Some("完成".to_string()),
            "dismiss" => Some("關閉響鈴".to_string()),
            "snooze" => Some(format!("稍後 {} 分鐘再響", self.snooze_minutes)),
            "hour_dec" => Some("減一小時".to_string()),
            "hour_inc" => Some("加一小時".to_string()),
            "min_dec" => Some("減五分鐘".to_string()),
            "min_inc" => Some("加五分鐘".to_string()),
            "page_prev" => Some("上一頁".to_string()),
            "page_next" | "page_cycle" => Some("下一頁".to_string()),
            _ => None,
        }
    }
}

impl Widget for AlarmWidget {
    fn id(&self) -> &'static str {
        PACKAGE_ID
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.book = Book::load(
            &host_kv_get(KV_ALARMS).unwrap_or_default(),
            &host_kv_get(KV_STATE).unwrap_or_default(),
        );
        self.replan = true;
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        let before = std::mem::replace(&mut self.now, timestamp_ms);
        let now = timestamp_ms;
        let mut dirty = before / MINUTE_MS != now / MINUTE_MS
            && (before == 0 || !self.book.alarms().is_empty());
        if self.preview_stale {
            self.stage_preview();
            dirty = true;
        }
        for ring in std::mem::take(&mut self.snoozing) {
            self.book.snooze(ring, now, self.snooze_minutes);
            self.changed();
        }
        if self.preview.is_none() {
            let settled = self.book.settle(now);
            if self.book.explain_misses(before, now) || settled {
                self.changed();
            }
        }
        self.show_hint_once();
        dirty |= self.replan || self.unsaved || self.flash.is_some_and(|f| f.until.is_none());
        dirty |= expire(&mut self.armed, now, ARMED_MS);
        dirty |= expire(&mut self.cursor, now, REVERT_MS);
        dirty |= expire(&mut self.page, now, REVERT_MS);
        dirty |= expire(&mut self.flash, now, REVERT_MS);
        if self.preview.is_none() {
            if self.replan {
                self.reschedule();
            }
            if self.unsaved {
                self.save();
            }
        }
        let next_minute = (now / MINUTE_MS + 1) * MINUTE_MS;
        let armed = self.armed.and_then(|a| a.until);
        let _ = host_request_wakeup(armed.map_or(next_minute, |at| at.min(next_minute)));
        dirty
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        self.on_action_with_payload(action_id, None)
    }

    fn on_action_with_payload(&mut self, action_id: &str, payload: Option<&str>) -> bool {
        match (action_id, payload) {
            ("add_alarm" | "edit_time", Some(text)) => return self.prompt_answer(action_id, text),
            ("add_alarm" | "edit_time", None) => return false,
            _ => {}
        }
        if let Some(id) = self.editing {
            if self.edit_action(id, action_id) {
                return true;
            }
        }
        self.list_action(action_id)
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let padding = match ctx.size {
            WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => CARD_PADDING_SLIM_DIP,
            _ => CARD_PADDING_DIP,
        };
        let now = if self.now == 0 {
            ctx.timestamp_ms
        } else {
            self.now
        };
        let view = self.view(now);
        self.rows.set(list::rows_of(ctx.size));
        if let Some(ring) = self.book.ringing() {
            if let Some(first) = ring.alarms.iter().find_map(|id| self.book.get(*id)) {
                return ringing::render(&view, ring, first, ctx.size, padding);
            }
        }
        let slim = matches!(ctx.size, WidgetSize::Narrow1x2 | WidgetSize::Short2x1);
        match self.editing.and_then(|id| self.book.get(id)) {
            Some(alarm) if !slim => {
                edit::render(&view, alarm, self.armed.is_some(), ctx.size, padding)
            }
            _ => list::render(&view, ctx.size, padding),
        }
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut nodes = place::flatten(&self.on_render(ctx));
        for node in &mut nodes {
            if let FlatNodeKind::Button { action_id, .. } = &node.kind {
                node.accessible_label = self.spoken(action_id);
            }
        }
        nodes
    }
}

deskkit_sdk::export_widget!(AlarmWidget);
