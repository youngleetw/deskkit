//! 整合小工具 `com.deskkit.media`：媒體正在播放（`now-playing`）與音量混音器（`volume-mixer`）。
//!
//! 兩種模式各自保有狀態，並同時接收裝置清單與宿主送來的遙測。混音器模式不採集播放會話
//! （`telemetry_by_mode`），切回正在播放時由下一次遙測補上曲目。

// `export_widget!` 在 `wasm-component` 下會產生 WIT 綁定的 FFI 程式碼，其餘組建一律禁止 unsafe
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

pub mod modes;
pub mod outputs;
pub mod panel;
pub mod shared;

use deskkit_sdk::{
    FlatUiNode, FrameContext, MaskedTelemetryBatch, UiNode, Widget, host_request_wakeup,
};

use modes::{
    now_playing::{IDLE_WAKE_MS, NowPlayingMode},
    volume_mixer::VolumeMixerMode,
};
use shared::{MediaMode, PACKAGE_ID};

/// 媒體與音效小工具。
#[derive(Debug, Default)]
pub struct MediaWidget {
    mode: MediaMode,
    now_playing: NowPlayingMode,
    mixer: VolumeMixerMode,
}

impl MediaWidget {
    /// 目前顯示的模式。
    #[must_use]
    pub const fn mode(&self) -> MediaMode {
        self.mode
    }

    /// 動作所屬的模式：播放控制與系統捷徑固定屬於一方，音量類動作屬於目前顯示的模式。
    fn owner_of(&self, action_id: &str) -> MediaMode {
        match action_id {
            "play_pause" | "prev" | "next" | "media_seek" | "pick_lyrics" => MediaMode::NowPlaying,
            "refresh_devices" | "open_taskmgr" | "lock_pc" => MediaMode::VolumeMixer,
            _ => self.mode,
        }
    }
}

impl Widget for MediaWidget {
    fn id(&self) -> &'static str {
        PACKAGE_ID
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.mode = MediaMode::from_config(config).unwrap_or_default();
        self.now_playing
            .set_hidden(self.mode != MediaMode::NowPlaying);
        self.now_playing.on_init(config)?;
        self.mixer.on_init(config)
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        if let Some(mode) = MediaMode::from_config(config) {
            if mode != self.mode {
                self.now_playing.close_outputs();
                self.mixer.close_outputs();
            }
            self.mode = mode;
            self.now_playing.set_hidden(mode != MediaMode::NowPlaying);
        }
        self.now_playing.on_config_changed(config)?;
        self.mixer.on_config_changed(config)
    }

    fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let playing_changed = self.now_playing.on_telemetry(batch);
        let mixer_changed = self.mixer.on_telemetry(batch);
        match self.mode {
            MediaMode::NowPlaying => playing_changed,
            MediaMode::VolumeMixer => mixer_changed,
        }
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        match self.mode {
            MediaMode::NowPlaying => self.now_playing.on_wakeup(timestamp_ms),
            MediaMode::VolumeMixer => {
                let _ = host_request_wakeup(timestamp_ms.saturating_add(IDLE_WAKE_MS));
                false
            }
        }
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        self.on_action_with_payload(action_id, None)
    }

    fn on_action_with_payload(&mut self, action_id: &str, payload: Option<&str>) -> bool {
        let owner = self.owner_of(action_id);
        let changed = match owner {
            MediaMode::NowPlaying => self.now_playing.on_action_with_payload(action_id, payload),
            MediaMode::VolumeMixer => self.mixer.on_action_with_payload(action_id, payload),
        };
        changed && owner == self.mode
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match self.mode {
            MediaMode::NowPlaying => self.now_playing.on_render(ctx),
            MediaMode::VolumeMixer => self.mixer.on_render(ctx),
        }
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        match self.mode {
            MediaMode::NowPlaying => self.now_playing.on_render_flat(ctx),
            MediaMode::VolumeMixer => self.mixer.on_render_flat(ctx),
        }
    }
}

deskkit_sdk::export_widget!(MediaWidget);

#[cfg(test)]
mod tests;
