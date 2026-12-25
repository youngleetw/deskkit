//! 小工具 `com.deskkit.controls`：快速控制。
//!
//! 狀態全部由宿主讀取後送來，小工具只在使用者按下時請宿主切換；設定與匯入的版面不會觸發任何動作。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

mod layout;
mod state;
#[cfg(test)]
mod tests;

use deskkit_sdk::time::config_pairs;
use deskkit_sdk::{FlatUiNode, FrameContext, MaskedTelemetryBatch, UiNode, Widget, host_open_uri};

use state::{Item, Look, Panel, Volume};

/// 套件識別碼。
pub const PACKAGE_ID: &str = "com.deskkit.controls";
/// 宿主送來的狀態。
const STATE_KEY: &str = "controls_state";
/// 音訊輸出裝置（與「媒體與音效」相同的格式）。
const DEVICES_KEY: &str = "audio_devices_state";

/// 快速控制小工具。
#[derive(Debug, Default)]
pub struct ControlsWidget {
    panel: Panel,
}

impl ControlsWidget {
    fn read(&mut self, config: &str) {
        for (key, value) in config_pairs(config) {
            match key {
                STATE_KEY => self.panel.read_state(value),
                DEVICES_KEY => self.panel.read_devices(value),
                "narrow_keys" => self.panel.narrow_screen = value == "screen",
                _ => {}
            }
        }
    }
}

fn ask(path: &str) {
    let _ = host_open_uri(&format!("deskkit-action://{path}"));
}

/// 拖曳或點擊的位置 `pos:<rx>:<ry>` 換成百分比。
fn percent_of(payload: Option<&str>) -> Option<u8> {
    let (rx, _) = payload?.strip_prefix("pos:")?.split_once(':')?;
    let rx = rx.parse::<f32>().ok().filter(|rx| rx.is_finite())?;
    #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
    let percent = (rx.clamp(0.0, 1.0) * 100.0).round() as u8;
    Some(percent)
}

impl Widget for ControlsWidget {
    fn id(&self) -> &'static str {
        PACKAGE_ID
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.read(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.read(config);
        Ok(())
    }

    fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let volume = batch.audio.as_ref().map(|audio| Volume {
            percent: audio.volume_pct.min(100),
            muted: audio.muted,
        });
        let changed = self.panel.volume != volume;
        self.panel.volume = volume;
        changed
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        self.on_action_with_payload(action_id, None)
    }

    fn on_action_with_payload(&mut self, action_id: &str, payload: Option<&str>) -> bool {
        match action_id {
            "brightness_set" => {
                let (Some(percent), Some(now)) = (percent_of(payload), self.panel.brightness)
                else {
                    return false;
                };
                if percent == now {
                    return false;
                }
                self.panel.brightness = Some(percent);
                ask(&format!("controls/brightness?{percent}"));
                true
            }
            "volume_set" => {
                let (Some(percent), Some(volume)) = (percent_of(payload), &mut self.panel.volume)
                else {
                    return false;
                };
                if volume.percent == percent && !volume.muted {
                    return false;
                }
                if volume.muted {
                    ask("audio/toggle-mute");
                }
                *volume = Volume {
                    percent,
                    muted: false,
                };
                ask(&format!("audio/set-volume?{percent}"));
                true
            }
            "mute" => {
                let Some(volume) = &mut self.panel.volume else {
                    return false;
                };
                volume.muted = !volume.muted;
                ask("audio/toggle-mute");
                true
            }
            _ => self.press(action_id),
        }
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        layout::card(ctx.size, &self.panel)
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut nodes = self.on_render(ctx).to_flat_nodes();
        layout::finish(ctx.size, &self.panel, &mut nodes);
        nodes
    }
}

impl ControlsWidget {
    fn press(&mut self, action_id: &str) -> bool {
        if let Some(page) = action_id.strip_prefix("settings:") {
            if ["colors", "display", "wifi", "bluetooth", "sound"].contains(&page) {
                ask(&format!("controls/settings?{page}"));
            }
            return false;
        }
        if let Some(at) = action_id
            .strip_prefix("output:")
            .and_then(|at| at.parse::<usize>().ok())
        {
            let Some(output) = self.panel.outputs.get(at).filter(|o| !o.current) else {
                return false;
            };
            ask(&format!("audio/set-default?{}", output.id));
            return false;
        }
        let Some(item) = action_id.strip_prefix("switch:").and_then(Item::from_id) else {
            return false;
        };
        // 要切成什麼寫在動作裡；真正的狀態等宿主回報
        let on = match self.panel.look(item) {
            Look::On | Look::FailedOn => "off",
            Look::Off | Look::FailedOff => "on",
            _ => return false,
        };
        ask(&format!("controls/switch?{}={on}", item.id()));
        self.panel.wait(item);
        true
    }
}

deskkit_sdk::export_widget!(ControlsWidget);
