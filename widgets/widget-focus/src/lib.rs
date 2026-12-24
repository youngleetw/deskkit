//! 整合小工具 `com.deskkit.focus`：待辦清單（`todo`）與專注番茄鐘（`pomodoro`）。
//!
//! 兩種模式的狀態同時存在，`mode` 只決定畫哪一個：切到待辦時，計時中的番茄鐘照樣依結束時間點推進，
//! 宿主保存的「專注結束」提醒因此仍與計時一致；切回來也看得到正確的剩餘時間。
//! 使用者資料沿用舊套件的格式：待辦為 KV `notes_v1` 與宿主的筆記行，計時狀態為 KV `pomodoro_state`。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

pub mod history;
pub mod modes;
mod sections;
pub mod shared;

use deskkit_sdk::{FlatUiNode, FrameContext, UiNode, Widget, host_request_wakeup};

use modes::{pomodoro::PomodoroMode, todo::TodoMode};
use shared::{FocusMode, PACKAGE_ID, split_config};

/// 待辦模式兩次喚醒的間隔（宿主允許延後的上限）。
const IDLE_WAKEUP_MS: u64 = 60_000;

/// 專注與待辦小工具。
#[derive(Debug, Default)]
pub struct FocusWidget {
    mode: FocusMode,
    todo: TodoMode,
    pomodoro: PomodoroMode,
}

impl FocusWidget {
    /// 目前顯示的模式。
    #[must_use]
    pub const fn mode(&self) -> FocusMode {
        self.mode
    }

    /// 是否為番茄鐘的動作；其餘動作都屬於待辦清單。
    fn is_timer_action(action_id: &str) -> bool {
        matches!(action_id, "start_pause" | "reset" | "switch_phase")
    }

    /// 待辦模式不需要每秒喚醒：延後一分鐘，背景仍在計時的話最晚在結束時間點醒來。
    /// 番茄鐘模式回傳 `None`，維持宿主預設的每秒喚醒。
    fn deferred_wakeup(&self, now_ms: u64) -> Option<u64> {
        if self.mode == FocusMode::Pomodoro {
            return None;
        }
        let idle = now_ms.saturating_add(IDLE_WAKEUP_MS);
        Some(self.pomodoro.end_ms().map_or(idle, |end| end.min(idle)))
    }
}

impl Widget for FocusWidget {
    fn id(&self) -> &'static str {
        PACKAGE_ID
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        // 模式與計時只看設定行：待辦內容不能切換模式或停掉計時
        let settings = split_config(config).settings;
        self.mode = FocusMode::from_config(&settings).unwrap_or_default();
        self.todo.on_init(config)?;
        self.pomodoro.on_init(&settings)
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        let settings = split_config(config).settings;
        if let Some(mode) = FocusMode::from_config(&settings) {
            self.mode = mode;
        }
        self.todo.on_config_changed(config)?;
        self.pomodoro.on_config_changed(&settings)
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        // 計時不論是否顯示都要推進；待辦的雲端同步只在顯示時進行
        let timer_changed = self.pomodoro.on_wakeup(timestamp_ms);
        let changed = match self.mode {
            FocusMode::Todo => self.todo.on_wakeup(timestamp_ms),
            FocusMode::Pomodoro => {
                self.todo.track_time(timestamp_ms);
                timer_changed
            }
        };
        if let Some(at_ms) = self.deferred_wakeup(timestamp_ms) {
            let _ = host_request_wakeup(at_ms);
        }
        changed
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        self.on_action_with_payload(action_id, None)
    }

    /// 動作依識別碼交給所屬的模式（管理中心在任一模式都能新增待辦或重置計時），
    /// 只有影響到目前畫面時才要求重繪。
    fn on_action_with_payload(&mut self, action_id: &str, payload: Option<&str>) -> bool {
        if Self::is_timer_action(action_id) {
            let changed = self.pomodoro.on_action(action_id);
            changed && self.mode == FocusMode::Pomodoro
        } else {
            // 番茄鐘的大尺寸也列出待辦，內容變了就要重畫
            self.todo.on_action_with_payload(action_id, payload)
        }
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match self.mode {
            FocusMode::Todo => self.todo.on_render(ctx),
            FocusMode::Pomodoro => self.pomodoro.render_with(ctx, &self.todo),
        }
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        match self.mode {
            FocusMode::Todo => self.todo.on_render_flat(ctx),
            FocusMode::Pomodoro => shared::flatten(&self.pomodoro.render_with(ctx, &self.todo)),
        }
    }
}

deskkit_sdk::export_widget!(FocusWidget);

#[cfg(test)]
mod tests;
