//! 官方內建小工具：音量控制與多輸出裝置混音器（Apple 控制中心風格）。
//!
//! 嚴格受 `manifest.toml` 權限控管：讀取 `audio.volume` + `system.uptime`，
//! 並透過授權 `open_uri` 派發白名單內部音訊控制動作（調整主音量、調整特定輸出裝置音量、
//! 切換系統預設音訊輸出裝置、靜音切換、鎖定螢幕、工作管理員）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FrameContext, MaskedTelemetryBatch, SemanticColor, UiNode, Widget, WidgetSize, host_open_uri,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct MixerDevice {
    id: String,
    name: String,
    volume_pct: u8,
    muted: bool,
    is_default: bool,
}

impl MixerDevice {
    fn icon(&self) -> &'static str {
        if self.muted {
            return "speaker_mute";
        }
        let lower = self.name.to_ascii_lowercase();
        if lower.contains("head")
            || lower.contains("airpods")
            || lower.contains("ear")
            || lower.contains("buds")
            || lower.contains("耳機")
        {
            "headset"
        } else {
            "speaker"
        }
    }
}

/// 音量與多輸出裝置混音器小工具。
#[derive(Debug)]
pub struct QuickActionsWidget {
    volume_pct: Option<u8>,
    muted: bool,
    uptime_secs: u64,
    devices: Vec<MixerDevice>,
    selected_idx: usize,
    volume_step: u8,
    switch_windows_default: bool,
}

impl Default for QuickActionsWidget {
    fn default() -> Self {
        Self {
            volume_pct: None,
            muted: false,
            uptime_secs: 0,
            devices: Vec::new(),
            selected_idx: 0,
            volume_step: 5,
            switch_windows_default: true,
        }
    }
}

impl QuickActionsWidget {
    /// 格式化系統開機運行時間（例如 `已開機 2 天 04:15` 或 `已開機 03 小時 20 分`）。
    #[must_use]
    pub fn format_uptime(secs: u64) -> String {
        let days = secs / 86_400;
        let hours = (secs % 86_400) / 3_600;
        let mins = (secs % 3_600) / 60;
        if days > 0 {
            format!("已開機 {days} 天 {hours:02}:{mins:02}")
        } else {
            format!("已開機 {hours:02} 小時 {mins:02} 分")
        }
    }

    /// 格式化極簡開機時間徽章（例如 `2d 04:15` 或 `6h 00m`）。
    #[must_use]
    pub fn format_uptime_compact(secs: u64) -> String {
        let days = secs / 86_400;
        let hours = (secs % 86_400) / 3_600;
        let mins = (secs % 3_600) / 60;
        if days > 0 {
            format!("{days}d {hours:02}:{mins:02}")
        } else {
            format!("{hours}h {mins:02}m")
        }
    }

    fn apply_config(&mut self, config: &str) {
        let prev_selected_id = self.selected_device().map(|d| d.id.clone());
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "volume_step" => {
                        if let Ok(n) = val.parse::<u8>() {
                            self.volume_step = n.clamp(2, 20);
                        }
                    }
                    "switch_windows_default" => {
                        self.switch_windows_default = val == "true" || val == "1";
                    }
                    "audio_devices_state" => {
                        self.parse_devices_state(val, prev_selected_id.as_deref());
                    }
                    _ => {}
                }
            }
        }
    }

    fn parse_devices_state(&mut self, raw: &str, preserve_id: Option<&str>) {
        let parsed: Vec<MixerDevice> = raw
            .split(';')
            .filter_map(|entry| {
                let mut parts = entry.split('|');
                let id = parts.next()?.trim().to_string();
                let name = parts.next()?.trim().to_string();
                let vol = parts.next()?.trim().parse::<u8>().ok()?.min(100);
                let muted = parts.next()?.trim() == "1";
                let is_default = parts.next().is_some_and(|s| s.trim() == "1");
                if id.is_empty() || name.is_empty() {
                    return None;
                }
                Some(MixerDevice {
                    id,
                    name,
                    volume_pct: vol,
                    muted,
                    is_default,
                })
            })
            .collect();

        if !parsed.is_empty() {
            self.devices = parsed;
            if let Some(pid) = preserve_id {
                if let Some(pos) = self.devices.iter().position(|d| d.id == pid) {
                    self.selected_idx = pos;
                    return;
                }
            }
            self.selected_idx = self.devices.iter().position(|d| d.is_default).unwrap_or(0);
        }
    }

    fn selected_device(&self) -> Option<&MixerDevice> {
        self.devices
            .get(self.selected_idx)
            .or_else(|| self.devices.first())
    }

    fn adjust_device(&mut self, idx: Option<usize>, delta: i8) -> bool {
        if let Some(i) = idx.or((!self.devices.is_empty()).then_some(self.selected_idx)) {
            if let Some(dev) = self.devices.get_mut(i) {
                let next = i16::from(dev.volume_pct)
                    .saturating_add(i16::from(delta))
                    .clamp(0, 100);
                dev.volume_pct = u8::try_from(next).unwrap_or(0);
                if delta > 0 {
                    dev.muted = false;
                }
                let id = dev.id.clone();
                let uri = format!("deskkit-action://audio/device-adjust?{delta}|{id}");
                let _ = host_open_uri(&uri);
                return true;
            }
        }
        if let Some(v) = self.volume_pct {
            let next = i16::from(v).saturating_add(i16::from(delta)).clamp(0, 100);
            self.volume_pct = Some(u8::try_from(next).unwrap_or(0));
            if delta > 0 {
                self.muted = false;
            }
        }
        let uri = format!("deskkit-action://audio/device-adjust?{delta}|");
        let _ = host_open_uri(&uri);
        true
    }

    fn toggle_device_mute(&mut self, idx: Option<usize>) -> bool {
        if let Some(i) = idx.or((!self.devices.is_empty()).then_some(self.selected_idx)) {
            if let Some(dev) = self.devices.get_mut(i) {
                dev.muted = !dev.muted;
                let id = dev.id.clone();
                let _ = host_open_uri(&format!("deskkit-action://audio/device-mute?{id}"));
                return true;
            }
        }
        self.muted = !self.muted;
        let _ = host_open_uri("deskkit-action://audio/toggle-mute");
        true
    }
}

impl Widget for QuickActionsWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.quick-actions"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let mut changed = false;
        if let Some(ref audio) = batch.audio {
            if self.volume_pct != Some(audio.volume_pct) || self.muted != audio.muted {
                self.volume_pct = Some(audio.volume_pct);
                self.muted = audio.muted;
                // 若目前清單中有預設裝置，同步更新其即時音量顯示
                if let Some(def) = self.devices.iter_mut().find(|d| d.is_default) {
                    def.volume_pct = audio.volume_pct;
                    def.muted = audio.muted;
                }
                changed = true;
            }
        }
        if let Some(ref sys) = batch.system {
            if self.uptime_secs / 60 != sys.uptime_secs / 60 || self.uptime_secs == 0 {
                self.uptime_secs = sys.uptime_secs;
                changed = true;
            }
        }
        changed
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        let step = i8::try_from(self.volume_step.clamp(2, 20)).unwrap_or(5);
        if let Some(idx_str) = action_id.strip_prefix("vol_down:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                return self.adjust_device(Some(idx), -step);
            }
        }
        if let Some(idx_str) = action_id.strip_prefix("vol_up:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                return self.adjust_device(Some(idx), step);
            }
        }
        if let Some(idx_str) = action_id.strip_prefix("toggle_mute:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                return self.toggle_device_mute(Some(idx));
            }
        }
        if let Some(idx_str) = action_id.strip_prefix("select_device:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                if let Some(dev) = self.devices.get(idx) {
                    self.selected_idx = idx;
                    if self.switch_windows_default {
                        let _ = host_open_uri(&format!(
                            "deskkit-action://audio/set-default?{}",
                            dev.id
                        ));
                    }
                    return true;
                }
            }
        }

        match action_id {
            "toggle_mute" => self.toggle_device_mute(None),
            "vol_down" => self.adjust_device(None, -step),
            "vol_up" => self.adjust_device(None, step),
            "next_device" => {
                if self.devices.len() > 1 {
                    self.selected_idx = (self.selected_idx + 1) % self.devices.len();
                    if self.switch_windows_default {
                        if let Some(dev) = self.devices.get(self.selected_idx) {
                            let _ = host_open_uri(&format!(
                                "deskkit-action://audio/set-default?{}",
                                dev.id
                            ));
                        }
                    }
                    true
                } else {
                    let _ = host_open_uri("deskkit-action://audio/refresh-devices");
                    false
                }
            }
            "refresh_devices" => {
                let _ = host_open_uri("deskkit-action://audio/refresh-devices");
                false
            }
            "lock_pc" => {
                let _ = host_open_uri("deskkit-action://power/lock");
                false
            }
            "open_taskmgr" => {
                let _ = host_open_uri("deskkit-action://system/taskmgr");
                false
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let active_dev = self.selected_device();
        let (vol_pct, muted, dev_name, speaker_icon) = if let Some(dev) = active_dev {
            (
                Some(dev.volume_pct),
                dev.muted,
                dev.name.clone(),
                dev.icon(),
            )
        } else {
            (
                self.volume_pct,
                self.muted,
                "主輸出".to_string(),
                if self.muted {
                    "speaker_mute"
                } else {
                    "speaker"
                },
            )
        };

        let vol_val = vol_pct.unwrap_or(0);
        let vol_ratio = if muted {
            0.0
        } else {
            f32::from(vol_val) / 100.0
        };
        let vol_color = if muted {
            SemanticColor::Warning
        } else {
            SemanticColor::Accent
        };
        let vol_text = match vol_pct {
            Some(_) if muted => "--".to_string(),
            Some(v) => format!("{v}%"),
            None => "--".to_string(),
        };
        let mute_toggle_icon = if muted { "speaker" } else { "speaker_mute" };
        let uptime_text = format!("[uptime] {}", Self::format_uptime_compact(self.uptime_secs));

        match ctx.size {
            WidgetSize::Small2x2 => UiNode::VStack {
                gap: 8.0,
                padding: 16.0,
                children: vec![
                    UiNode::ProgressBar {
                        label: format!("[{speaker_icon}]"),
                        ratio: vol_ratio,
                        value_text: vol_text,
                        color: vol_color,
                    },
                    UiNode::Spacer,
                    UiNode::Grid {
                        columns: 3,
                        gap: 6.0,
                        padding: 0.0,
                        children: vec![
                            UiNode::Button {
                                action_id: "vol_down".to_string(),
                                label: String::new(),
                                icon: Some("vol_down".to_string()),
                            },
                            UiNode::Button {
                                action_id: "toggle_mute".to_string(),
                                label: String::new(),
                                icon: Some(mute_toggle_icon.to_string()),
                            },
                            UiNode::Button {
                                action_id: "vol_up".to_string(),
                                label: String::new(),
                                icon: Some("vol_up".to_string()),
                            },
                        ],
                    },
                ],
            },
            WidgetSize::Medium4x2 => {
                // 頂部：可點擊切換輸出裝置的膠囊 + 即時百分比
                let device_badge = if self.devices.len() > 1 {
                    format!(
                        "{dev_name} ({}/{})",
                        self.selected_idx + 1,
                        self.devices.len()
                    )
                } else {
                    dev_name
                };
                UiNode::VStack {
                    gap: 8.0,
                    padding: 15.0,
                    children: vec![
                        UiNode::HStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: vec![
                                UiNode::Button {
                                    action_id: "next_device".to_string(),
                                    label: device_badge,
                                    icon: Some(speaker_icon.to_string()),
                                },
                                UiNode::Spacer,
                                UiNode::Text {
                                    content: vol_text,
                                    size: 14.0,
                                    weight: 600,
                                    color: vol_color,
                                    tabular_nums: true,
                                    ellipsis: false,
                                },
                            ],
                        },
                        UiNode::ProgressBar {
                            label: String::new(),
                            ratio: vol_ratio,
                            value_text: String::new(),
                            color: vol_color,
                        },
                        UiNode::Spacer,
                        UiNode::Grid {
                            columns: 3,
                            gap: 10.0,
                            padding: 0.0,
                            children: vec![
                                UiNode::Button {
                                    action_id: "vol_down".to_string(),
                                    label: String::new(),
                                    icon: Some("vol_down".to_string()),
                                },
                                UiNode::Button {
                                    action_id: "toggle_mute".to_string(),
                                    label: String::new(),
                                    icon: Some(mute_toggle_icon.to_string()),
                                },
                                UiNode::Button {
                                    action_id: "vol_up".to_string(),
                                    label: String::new(),
                                    icon: Some("vol_up".to_string()),
                                },
                            ],
                        },
                    ],
                }
            }
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                // 大尺寸多裝置混音器：同時控制多部輸出端點音量與切換預設輸出
                let mut rows = vec![UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::Text {
                            content: "[speaker] 混音器".to_string(),
                            size: 12.5,
                            weight: 600,
                            color: SemanticColor::Accent,
                            tabular_nums: false,
                            ellipsis: true,
                        },
                        UiNode::Spacer,
                        UiNode::caption(uptime_text, 11.0, true),
                    ],
                }];

                if self.devices.is_empty() {
                    rows.push(UiNode::ProgressBar {
                        label: format!("[{speaker_icon}] {dev_name}"),
                        ratio: vol_ratio,
                        value_text: vol_text,
                        color: vol_color,
                    });
                    rows.push(UiNode::Grid {
                        columns: 3,
                        gap: 8.0,
                        padding: 0.0,
                        children: vec![
                            UiNode::Button {
                                action_id: "vol_down".to_string(),
                                label: String::new(),
                                icon: Some("vol_down".to_string()),
                            },
                            UiNode::Button {
                                action_id: "toggle_mute".to_string(),
                                label: String::new(),
                                icon: Some(mute_toggle_icon.to_string()),
                            },
                            UiNode::Button {
                                action_id: "vol_up".to_string(),
                                label: String::new(),
                                icon: Some("vol_up".to_string()),
                            },
                        ],
                    });
                } else {
                    for (idx, dev) in self.devices.iter().take(3).enumerate() {
                        let d_color = if dev.muted {
                            SemanticColor::Warning
                        } else if dev.is_default {
                            SemanticColor::Accent
                        } else {
                            SemanticColor::Success
                        };
                        let d_val = if dev.muted {
                            "--".to_string()
                        } else {
                            format!("{}%", dev.volume_pct)
                        };
                        let d_ratio = if dev.muted {
                            0.0
                        } else {
                            f32::from(dev.volume_pct) / 100.0
                        };
                        let d_mute_icon = if dev.muted { "speaker" } else { "speaker_mute" };
                        rows.push(UiNode::ProgressBar {
                            label: format!("[{}] {}", dev.icon(), dev.name),
                            ratio: d_ratio,
                            value_text: d_val,
                            color: d_color,
                        });
                        rows.push(UiNode::Grid {
                            columns: 3,
                            gap: 6.0,
                            padding: 0.0,
                            children: vec![
                                UiNode::Button {
                                    action_id: format!("vol_down:{idx}"),
                                    label: String::new(),
                                    icon: Some("vol_down".to_string()),
                                },
                                UiNode::Button {
                                    action_id: format!("toggle_mute:{idx}"),
                                    label: String::new(),
                                    icon: Some(d_mute_icon.to_string()),
                                },
                                UiNode::Button {
                                    action_id: format!("vol_up:{idx}"),
                                    label: String::new(),
                                    icon: Some("vol_up".to_string()),
                                },
                            ],
                        });
                    }
                }

                UiNode::VStack {
                    gap: 8.0,
                    padding: 16.0,
                    children: rows,
                }
            }
        }
    }
}

deskkit_sdk::export_widget!(QuickActionsWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{AudioSnapshot, SystemSnapshot, ThemeMode};

    use super::*;

    #[test]
    fn updates_volume_mixer_devices_and_handles_quick_actions() {
        let mut w = QuickActionsWidget::default();
        assert!(
            w.on_init(
                "volume_step = 5\naudio_devices_state = d1|Realtek Audio|70|0|1;d2|AirPods Pro|45|0|0"
            )
            .is_ok()
        );

        let batch = MaskedTelemetryBatch {
            timestamp_ms: 1_000,
            audio: Some(AudioSnapshot {
                volume_pct: 50,
                muted: false,
            }),
            system: Some(SystemSnapshot {
                uptime_secs: 90_060, // 1 day 01:01
            }),
            ..MaskedTelemetryBatch::default()
        };
        assert!(w.on_telemetry(&batch));
        assert!(!w.on_telemetry(&batch));
        assert_eq!(
            QuickActionsWidget::format_uptime(90_060),
            "已開機 1 天 01:01"
        );

        assert!(w.on_action("next_device"));
        assert!(w.on_action("vol_up"));
        assert!(w.on_action("toggle_mute"));
        assert!(w.on_action("vol_down:0"));
        assert!(!w.on_action("lock_pc"));

        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        assert!(matches!(w.on_render(&ctx), UiNode::VStack { .. }));
        let large_ctx = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        assert!(matches!(w.on_render(&large_ctx), UiNode::VStack { .. }));
    }
}
