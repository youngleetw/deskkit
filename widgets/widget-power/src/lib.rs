//! 官方小工具「裝置電量」（`com.deskkit.power`）：本機電池與無線週邊的電量。
//!
//! 內容只有一種，由兩個設定決定樣子：「顯示裝置」（全部、電量最低的或指定的一部）與「顯示風格」
//! （清單、圓環、同心圓、直條、大數字）。以前分成兩種內容時的設定由宿主在讀取時換成這兩個
//! （`deskkit_common::host_options::upgrade`）。
//!
//! 低電量通知由宿主依這張卡片的設定送出（`low_battery_notify`、`low_battery_warn`），卡片看不到時也有效。
//!
//! 各種風格共用同一份遙測資料、配色門檻與狀態字詞（[`shared`]），沒有各自的執行狀態。

// `export_widget!` 產生的 WIT 膠合程式含 `unsafe`，只有編成元件時放行；各模組另外一律 forbid。
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

mod history;
mod modes;
mod shared;
#[cfg(test)]
mod tests;

use deskkit_sdk::host_options::DEVICES_WAITING_KEY;
use deskkit_sdk::{
    FlatUiNode, FrameContext, MaskedTelemetryBatch, UiNode, Widget, host_kv_get, host_open_uri,
    refresh,
};

use history::History;
use modes::Settings;
use shared::{Card, PowerData};

/// 管理中心預覽與離屏稽核的示意電量紀錄：`preview_state = battery_history|<一部裝置的紀錄>`。
///
/// 桌面上的設定檔沒有這個鍵；收到之後不再把紀錄寫進 KV。
const PREVIEW_KEY: &str = "preview_state";

/// 「裝置電量」小工具。
#[derive(Debug, Default)]
pub struct PowerWidget {
    data: PowerData,
    settings: Settings,
}

impl PowerWidget {
    /// 套用設定；沒有出現在 `config` 的鍵維持目前的值（宿主可能只送出變更的鍵）。
    fn apply_config(&mut self, config: &str) {
        for (key, value) in config.lines().filter_map(|line| line.split_once('=')) {
            let (key, value) = (key.trim(), value.trim());
            match key {
                "low_battery_warn" => {
                    if let Ok(percent) = value.parse::<u8>() {
                        self.data.low_battery_warn = percent.clamp(5, 40);
                    }
                }
                refresh::RESULT_KEY => self.data.refresh.apply_result(Some(value)),
                PREVIEW_KEY => {
                    if let Some((history::KV_KEY, line)) = value.split_once('|') {
                        self.data.preview_history(line);
                    }
                }
                DEVICES_WAITING_KEY => self.data.waiting = value.parse().unwrap_or(0),
                "show_protocol" => self.data.show_protocol = shared::parse_bool(value),
                _ => self.settings.apply(key, value),
            }
        }
    }

    fn card(&self, ctx: &FrameContext) -> Card {
        modes::render(&self.data, &self.settings, ctx.size)
    }
}

impl Widget for PowerWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.power"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        if let Some(raw) = host_kv_get(history::KV_KEY) {
            self.data.history = History::load(&raw);
        }
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "refresh" => {
                if self.data.refresh.request() {
                    let _ = host_open_uri("deskkit-action://devices/refresh");
                }
                true
            }
            "copy_report" => {
                let _ = host_open_uri("deskkit-action://devices/copy-report");
                false
            }
            shared::SETTINGS_ACTION => {
                let _ = host_open_uri("deskkit-action://devices/settings");
                false
            }
            _ => false,
        }
    }

    fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        self.data.update(batch)
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        self.card(ctx).into_node()
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        self.card(ctx).into_flat()
    }
}

deskkit_sdk::export_widget!(PowerWidget);
