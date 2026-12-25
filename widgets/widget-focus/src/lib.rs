//! 待辦小工具 `com.deskkit.focus`：待辦清單。
//!
//! 套件 ID 沿用「專注與待辦」：番茄鐘已搬到「計時」（`com.deskkit.timer`），由宿主在啟動時搬移。搬移前
//! 留下的設定（`mode`、`phase`、`work_minutes`…）仍可能出現在宿主的設定字串裡，一律略過；`mode` 是
//! 番茄鐘時（搬移被擱置，或由舊備份還原）照樣畫待辦。
//! 使用者資料沿用舊待辦便條的格式：KV `notes_v1` 與宿主的筆記行。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

pub mod history;
pub mod modes;
mod sections;
pub mod shared;

use deskkit_sdk::{FlatUiNode, FrameContext, UiNode, Widget, host_request_wakeup};

use modes::todo::TodoMode;
use shared::PACKAGE_ID;

/// 兩次喚醒的間隔（宿主允許延後的上限）。
const IDLE_WAKEUP_MS: u64 = 60_000;

/// 待辦小工具。
#[derive(Debug, Default)]
pub struct FocusWidget {
    todo: TodoMode,
}

impl Widget for FocusWidget {
    fn id(&self) -> &'static str {
        PACKAGE_ID
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.todo.on_init(config)
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.todo.on_config_changed(config)
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        let changed = self.todo.on_wakeup(timestamp_ms);
        // 待辦不需要每秒喚醒；刪除鍵按過一次時要早一點醒來恢復原狀
        let idle = timestamp_ms.saturating_add(IDLE_WAKEUP_MS);
        let next = self.todo.next_edit_change().map_or(idle, |at| at.min(idle));
        let _ = host_request_wakeup(next);
        changed
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        self.on_action_with_payload(action_id, None)
    }

    fn on_action_with_payload(&mut self, action_id: &str, payload: Option<&str>) -> bool {
        self.todo.on_action_with_payload(action_id, payload)
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        self.todo.on_render(ctx)
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        self.todo.on_render_flat(ctx)
    }
}

deskkit_sdk::export_widget!(FocusWidget);

#[cfg(test)]
mod tests;
