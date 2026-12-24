//! 日期與時間（`com.deskkit.time`）：行事曆、時鐘與農曆、倒數日、時間進度。
//!
//! 同一時間只有一種模式的狀態存在（[`Active`]）：切換模式就以收到的設定重新建立，
//! 前一個模式的風格、行程與預約都不會留到下一個模式。
//!
//! - 只有行事曆模式會請宿主同步行程；其他模式的喚醒與動作都不會觸發 `calendar/*`。
//! - 只有倒數日模式會預約通知；離開時（包含未載入期間被切走）清掉宿主保存的提醒。
//! - 喚醒頻率由目前模式決定：時鐘顯示秒數時每秒，其餘一律預約下一個整分。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

mod almanac;
mod astro;
mod events;
mod holidays;
mod lunar;
mod modes;
mod shared;

use deskkit_sdk::time::{config_pairs, parse_host_tz};
use deskkit_sdk::{
    FlatNodeKind, FlatUiNode, FrameContext, UiNode, Widget, host_cancel_all_notifications,
    host_kv_get, host_kv_set, host_open_uri, host_request_wakeup,
};
use modes::calendar::Calendar;
use modes::clock::Clock;
use modes::countdown::{Countdown, REMINDER_STATE_KV_KEY};
use modes::progress::Progress;
use shared::Env;

/// 顯示模式（順序與設定值同 `manifest.toml` 的 `mode` 選項）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Calendar,
    Clock,
    Countdown,
    Progress,
}

impl Mode {
    /// 未知的值退回第一個模式。
    fn from_key(key: &str) -> Self {
        match key {
            "clock" => Self::Clock,
            "countdown" => Self::Countdown,
            "progress" => Self::Progress,
            _ => Self::Calendar,
        }
    }
}

/// 目前模式的狀態。
#[derive(Debug)]
enum Active {
    Calendar(Box<Calendar>),
    Clock(Clock),
    Countdown(Box<Countdown>),
    Progress(Progress),
}

impl Active {
    fn new(mode: Mode) -> Self {
        match mode {
            Mode::Calendar => Self::Calendar(Box::default()),
            Mode::Clock => Self::Clock(Clock::default()),
            Mode::Countdown => Self::Countdown(Box::default()),
            Mode::Progress => Self::Progress(Progress::default()),
        }
    }

    const fn mode(&self) -> Mode {
        match self {
            Self::Calendar(_) => Mode::Calendar,
            Self::Clock(_) => Mode::Clock,
            Self::Countdown(_) => Mode::Countdown,
            Self::Progress(_) => Mode::Progress,
        }
    }

    /// 下一次需要喚醒的時間；`None` 表示維持宿主預設的每秒喚醒。
    const fn next_wakeup(&self, now_ms: u64) -> Option<u64> {
        match self {
            Self::Clock(clock) if clock.ticks_every_second() => None,
            Self::Calendar(calendar) => {
                let minute = shared::next_minute(now_ms);
                Some(match calendar.next_refresh_change() {
                    Some(at) if at < minute => at,
                    _ => minute,
                })
            }
            _ => Some(shared::next_minute(now_ms)),
        }
    }
}

/// 日期與時間小工具實例狀態。
#[derive(Debug)]
pub struct TimeWidget {
    active: Active,
    last_timestamp_ms: u64,
    local_offset_minutes: i32,
    /// 宿主是否給過本機時區；給過之後不再採用行程資料附帶的時區（可能是旅行前的舊值）
    host_tz_known: bool,
    /// 宿主可能還保存著倒數日的提醒，下次喚醒時清掉
    stale_reminder: bool,
}

impl Default for TimeWidget {
    fn default() -> Self {
        Self {
            active: Active::new(Mode::Calendar),
            last_timestamp_ms: 0,
            local_offset_minutes: 8 * 60,
            host_tz_known: false,
            stale_reminder: false,
        }
    }
}

impl TimeWidget {
    /// 套用宿主推送的設定。`reminder_state` 是宿主 KV 裡的倒數日提醒狀態，只在建立模式時讀取。
    fn apply_config(
        &mut self,
        config: &str,
        initial: bool,
        reminder_state: impl FnOnce() -> Option<String>,
    ) {
        if let Some(offset) = parse_host_tz(config) {
            self.local_offset_minutes = offset;
            self.host_tz_known = true;
        }
        // 宿主回寫同步結果時只附那一個鍵：沒有 `mode` 就維持目前模式
        let requested = config_pairs(config)
            .filter(|(key, _)| *key == "mode")
            .last()
            .map(|(_, value)| Mode::from_key(value));
        let current = self.active.mode();
        let mode = requested.unwrap_or(if initial { Mode::Calendar } else { current });
        if !initial && mode == current {
            self.configure_active(config, None);
            return;
        }
        let countdown = mode == Mode::Countdown;
        let saved = if initial || countdown {
            reminder_state()
        } else {
            None
        };
        // 離開倒數日（或上次載入時還是倒數日）：宿主可能還保存著提醒
        self.stale_reminder = !countdown
            && ((!initial && current == Mode::Countdown)
                || saved.as_deref().is_some_and(|raw| !raw.is_empty()));
        self.active = Active::new(mode);
        self.configure_active(
            config,
            countdown.then_some(saved.as_deref().unwrap_or_default()),
        );
    }

    /// 把設定交給目前模式；`restored` 只有剛進入倒數日時才有值。
    fn configure_active(&mut self, config: &str, restored: Option<&str>) {
        let offset = self.local_offset_minutes;
        match &mut self.active {
            Active::Calendar(calendar) => {
                if calendar.configure(config) {
                    calendar.mark_synced(self.last_timestamp_ms);
                    request_calendar_sync();
                }
                // 更新的結果說明只停留幾秒：到時醒來收起
                if let Some(at) = calendar.next_refresh_change() {
                    let _ = host_request_wakeup(at);
                }
                if let Some(tz) = calendar.wire_tz().filter(|_| !self.host_tz_known) {
                    self.local_offset_minutes = tz;
                }
            }
            Active::Clock(clock) => clock.configure(config),
            Active::Countdown(countdown) => {
                countdown.configure(config, offset);
                if let Some(raw) = restored {
                    countdown.restore_reminder_state(Some(raw));
                }
            }
            Active::Progress(progress) => progress.configure(config),
        }
    }

    const fn env(&self, now_ms: u64) -> Env {
        Env {
            now_ms,
            offset_minutes: self.local_offset_minutes,
        }
    }
}

fn request_calendar_sync() {
    let _ = host_open_uri("deskkit-action://calendar/sync");
}

impl Widget for TimeWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.time"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config, true, || host_kv_get(REMINDER_STATE_KV_KEY));
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config, false, || host_kv_get(REMINDER_STATE_KV_KEY));
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        self.last_timestamp_ms = timestamp_ms;
        if self.stale_reminder {
            host_cancel_all_notifications();
            // 清空失敗時下次載入會再清一次，不影響目前模式
            self.stale_reminder = host_kv_set(REMINDER_STATE_KV_KEY, "").is_err();
        }
        if let Some(at_ms) = self.active.next_wakeup(timestamp_ms) {
            let _ = host_request_wakeup(at_ms);
        }
        let env = self.env(timestamp_ms);
        match &mut self.active {
            Active::Calendar(calendar) => {
                if calendar.sync_due(timestamp_ms) {
                    calendar.mark_synced(timestamp_ms);
                    request_calendar_sync();
                }
                calendar.wakeup(env)
            }
            Active::Clock(clock) => clock.wakeup(env),
            Active::Countdown(countdown) => countdown.wakeup(env),
            Active::Progress(progress) => progress.wakeup(env),
        }
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match &mut self.active {
            Active::Calendar(calendar) => {
                if action_id == "cycle_calendar_style" {
                    calendar.cycle_style();
                    return true;
                }
                let Some(verb) = modes::calendar::host_action(action_id) else {
                    return false;
                };
                if action_id == "sync_calendar" {
                    let send = calendar.request_refresh();
                    if let Some(at) = calendar.next_refresh_change() {
                        let _ = host_request_wakeup(at);
                    }
                    if !send {
                        return true;
                    }
                    calendar.mark_synced(self.last_timestamp_ms);
                }
                let _ = host_open_uri(&format!("deskkit-action://{verb}"));
                true
            }
            Active::Clock(clock) => {
                let was_ticking = clock.ticks_every_second();
                let handled = clock.action(action_id);
                // 切入有秒針的風格時，先前可能已預約下一個整分：改約下一整秒，秒針才不會停住
                if clock.ticks_every_second() && !was_ticking {
                    let _ = host_request_wakeup((self.last_timestamp_ms / 1_000 + 1) * 1_000);
                }
                handled
            }
            Active::Countdown(countdown) => {
                action_id == "cycle_countdown_style" && countdown.cycle_style()
            }
            Active::Progress(progress) => {
                action_id == "cycle_progress_style" && progress.cycle_style()
            }
        }
    }

    /// 直欄裡的橫列與直欄只佔內容高度：剩餘高度全部留給月曆格、圓環與彈性間隔，
    /// 標題列才會貼齊頂端，行程列也不會被拉開。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut nodes = self.on_render(ctx).to_flat_nodes();
        let columns: Vec<u32> = nodes
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::VStack))
            .map(|n| n.id)
            .collect();
        for node in &mut nodes {
            if matches!(node.kind, FlatNodeKind::HStack | FlatNodeKind::VStack)
                && node.parent.is_some_and(|id| columns.contains(&id))
            {
                node.style.flex_grow = 0.0;
            }
        }
        nodes
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let env = self.env(if ctx.timestamp_ms > 0 {
            ctx.timestamp_ms
        } else {
            self.last_timestamp_ms
        });
        match &self.active {
            Active::Calendar(calendar) => calendar.render(ctx.size, env),
            Active::Clock(clock) => clock.render(ctx.size, env),
            Active::Countdown(countdown) => countdown.render(ctx.size, env),
            Active::Progress(progress) => progress.render(ctx.size, env),
        }
    }
}

deskkit_sdk::export_widget!(TimeWidget);

#[cfg(test)]
mod tests;
