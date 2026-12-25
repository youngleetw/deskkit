//! 小工具 `com.deskkit.timer`：倒數計時、碼錶與番茄鐘。
//!
//! 三種模式的狀態同時存在，`mode` 只決定畫哪一個：切換模式時，正在跑的計時照樣依時間點推進，
//! 結束提醒由宿主保存的排程送出；切回來看到的是正確的時間。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

pub mod canvas;
pub mod frame;
pub mod history;
pub mod modes;
pub mod sections;
pub mod shared;

use std::cell::Cell;

use deskkit_sdk::time::{parse_clock_step, parse_host_tz};
use deskkit_sdk::{FlatUiNode, FrameContext, UiNode, Widget, WidgetSize, host_request_wakeup};

use history::{Clock, DayLog};
use modes::countdown::{self, Countdown};
use modes::pomodoro::{self, PomodoroMode};
use modes::stopwatch::{self, Stopwatch};
use shared::{PACKAGE_ID, Style, TimerKind, flatten, setting};

/// 沒有東西在跑時兩次喚醒的間隔（宿主允許延後的上限）。
const IDLE_WAKEUP_MS: u64 = 60_000;

/// 示意狀態的設定鍵。
const PREVIEW_KEY: &str = "preview_state";

/// 計時小工具。
#[derive(Debug)]
pub struct TimerWidget {
    /// 已經套用的系統時間調整量（見 [`parse_clock_step`]）
    clock_step_ms: i64,
    mode: TimerKind,
    style: Style,
    /// 結束時是否通知
    notify: bool,
    clock: Clock,
    countdown: Countdown,
    stopwatch: Stopwatch,
    pomodoro: PomodoroMode,
    /// 最近一次排版的尺寸：不顯示秒數的尺寸不必每秒喚醒
    shown_size: Cell<WidgetSize>,
}

impl Default for TimerWidget {
    fn default() -> Self {
        Self {
            clock_step_ms: 0,
            mode: TimerKind::default(),
            style: Style::default(),
            notify: true,
            clock: Clock::default(),
            countdown: Countdown::default(),
            stopwatch: Stopwatch::default(),
            pomodoro: PomodoroMode::default(),
            shown_size: Cell::new(WidgetSize::Medium4x2),
        }
    }
}

impl TimerWidget {
    /// 目前顯示的模式。
    #[must_use]
    pub const fn mode(&self) -> TimerKind {
        self.mode
    }

    /// 三種模式共用的設定；沒有出現的鍵維持原狀（宿主可能只推送部分設定）。
    fn apply_shared(&mut self, config: &str) {
        if let Some(offset) = parse_host_tz(config) {
            self.clock.offset_min = Some(offset);
        }
        if let Some(mode) = setting(config, "mode") {
            self.mode = match mode {
                "stopwatch" => TimerKind::Stopwatch,
                "pomodoro" => TimerKind::Pomodoro,
                _ => TimerKind::Countdown,
            };
        }
        if let Some(style) = setting(config, "display_style") {
            self.style = if style == "bar_minimal" {
                Style::Number
            } else {
                Style::Ring
            };
        }
        if let Some(notify) = setting(config, "notify") {
            let notify = notify != "false";
            if self.notify && !notify {
                self.countdown.cancel_reminder();
                self.pomodoro.cancel_reminder();
            }
            self.notify = notify;
        }
    }

    /// 管理中心預覽與離屏稽核的示意狀態：`preview_state = <KV 鍵名>|<內容>`。
    ///
    /// 桌面上的設定檔沒有這個鍵；示意狀態不寫進 KV。
    fn apply_preview(&mut self, config: &str) {
        for (_, state) in config
            .lines()
            .filter_map(|line| line.split_once('='))
            .filter(|(key, _)| key.trim() == PREVIEW_KEY)
        {
            let Some((key, wire)) = state.trim().split_once('|') else {
                continue;
            };
            match key {
                countdown::STATE_KV_KEY => {
                    let _ = self.countdown.restore(wire);
                }
                countdown::LOG_KV_KEY => self.countdown.set_log(DayLog::from_wire(wire)),
                stopwatch::STATE_KV_KEY => {
                    let _ = self.stopwatch.restore(wire);
                }
                pomodoro::STATE_KV_KEY => {
                    let _ = self.pomodoro.restore_state(wire);
                }
                pomodoro::LOG_KV_KEY => self.pomodoro.set_log(DayLog::from_wire(wire)),
                _ => {}
            }
        }
    }

    /// 下一次需要醒來的時間；`None` 表示維持宿主預設的每秒喚醒。
    fn next_wakeup(&self, now_ms: u64) -> Option<u64> {
        let size = self.shown_size.get();
        let (running, secs) = match self.mode {
            TimerKind::Countdown => (self.countdown.is_running(), self.countdown.remaining_secs()),
            TimerKind::Pomodoro => (self.pomodoro.is_running(), self.pomodoro.remaining_secs()),
            TimerKind::Stopwatch => (
                self.stopwatch.is_running(),
                u32::try_from(self.stopwatch.elapsed_ms() / 1_000).unwrap_or(u32::MAX),
            ),
        };
        let by_minute = frame::hides_seconds(size, secs);
        if running && !by_minute {
            return None;
        }
        let ends = [self.countdown.end_ms(), self.pomodoro.end_ms()];
        let mut next = now_ms.saturating_add(IDLE_WAKEUP_MS);
        if running {
            // 「時:分」：分鐘數改變的那一刻才醒來
            let turn = match self.mode {
                TimerKind::Stopwatch => self.stopwatch.next_minute_ms(),
                TimerKind::Countdown | TimerKind::Pomodoro => {
                    now_ms.saturating_add(u64::from(secs % 60 + 1) * 1_000)
                }
            };
            next = next.min(turn);
        }
        Some(ends.into_iter().flatten().fold(next, u64::min))
    }
}

impl Widget for TimerWidget {
    fn id(&self) -> &'static str {
        PACKAGE_ID
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.clock_step_ms = parse_clock_step(config).unwrap_or(0);
        self.apply_shared(config);
        self.countdown.init(config);
        self.stopwatch.init();
        self.pomodoro.init(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        if let Some(total) = parse_clock_step(config) {
            let step = total.saturating_sub(self.clock_step_ms);
            self.clock_step_ms = total;
            if step != 0 {
                self.countdown.shift_clock(step);
                self.stopwatch.shift_clock(step);
                self.pomodoro.shift_clock(step);
            }
        }
        self.apply_shared(config);
        self.countdown.apply_config(config);
        self.pomodoro.apply_config(config);
        self.apply_preview(config);
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        let new_day = self.clock.tick(timestamp_ms);
        // 不論是否顯示都要推進；只有看得到的那一個改變才重繪
        let countdown = self
            .countdown
            .on_wakeup(timestamp_ms, &self.clock, self.notify);
        let stopwatch = self.stopwatch.on_wakeup(timestamp_ms);
        let pomodoro = self
            .pomodoro
            .on_wakeup(timestamp_ms, &self.clock, self.notify);
        if let Some(at_ms) = self.next_wakeup(timestamp_ms) {
            let _ = host_request_wakeup(at_ms);
        }
        let changed = match self.mode {
            TimerKind::Countdown => countdown,
            TimerKind::Stopwatch => stopwatch,
            TimerKind::Pomodoro => pomodoro,
        };
        changed || new_day
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        self.on_action_with_payload(action_id, None)
    }

    fn on_action_with_payload(&mut self, action_id: &str, payload: Option<&str>) -> bool {
        match self.mode {
            TimerKind::Countdown => self.countdown.on_action(action_id, payload),
            TimerKind::Stopwatch => self.stopwatch.on_action(action_id),
            TimerKind::Pomodoro => self.pomodoro.on_action(action_id),
        }
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        self.shown_size.set(ctx.size);
        match self.mode {
            TimerKind::Countdown => self.countdown.render(ctx.size, self.style, &self.clock),
            TimerKind::Stopwatch => self.stopwatch.render(ctx.size),
            TimerKind::Pomodoro => self.pomodoro.render(ctx.size, self.style, &self.clock),
        }
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        flatten(&self.on_render(ctx))
    }
}

deskkit_sdk::export_widget!(TimerWidget);

#[cfg(test)]
mod tests;
