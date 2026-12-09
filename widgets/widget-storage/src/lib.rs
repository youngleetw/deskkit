//! 官方內建小工具：磁碟儲存空間（對照 `MiniDock` 資源監視器磁碟模組；對應 `BW-03`）。
//!
//! 採 30 秒低頻 `disk.space` 遙測推送；低於 10% 剩餘空間自動標記 `Danger`、低於 20% 標記 `Warning`。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    DiskVolumeSnapshot, FrameContext, MaskedTelemetryBatch, SemanticColor, UiNode, Widget,
    WidgetSize,
};

/// 磁碟儲存空間小工具實例狀態。
#[derive(Debug, Default)]
pub struct StorageWidget {
    volumes: Vec<DiskVolumeSnapshot>,
    selected_idx: usize,
    show_free_space: bool,
}

impl StorageWidget {
    /// 依磁碟已使用百分比判定語意警示色（>90% 紅、>80% 黃、其餘強調色）。
    #[must_use]
    pub const fn usage_color(used_pct: f32) -> SemanticColor {
        if used_pct >= 90.0 {
            SemanticColor::Danger
        } else if used_pct >= 80.0 {
            SemanticColor::Warning
        } else {
            SemanticColor::Accent
        }
    }

    /// 格式化容量為人類可讀二進位單位（`GiB` / `TiB`）。
    #[must_use]
    pub fn format_bytes(bytes: u64) -> String {
        const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
        const TIB: f64 = GIB * 1024.0;
        #[allow(clippy::cast_precision_loss)]
        let b = bytes as f64;
        if b >= TIB {
            format!("{:.2} TiB", b / TIB)
        } else {
            format!("{:.0} GiB", b / GIB)
        }
    }

    fn selected_volume(&self) -> Option<&DiskVolumeSnapshot> {
        if self.volumes.is_empty() {
            None
        } else {
            let idx = self.selected_idx % self.volumes.len();
            self.volumes.get(idx)
        }
    }
    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim() == "show_free" {
                    let val = v.trim();
                    self.show_free_space = val == "true" || val == "1";
                }
            }
        }
    }
}

impl Widget for StorageWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.storage"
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
        let Some(ref disk) = batch.disk else {
            return false;
        };
        let changed = self.volumes.len() != disk.volumes.len()
            || self
                .volumes
                .iter()
                .zip(&disk.volumes)
                .any(|(a, b)| a.mount != b.mount || (a.used_pct - b.used_pct).abs() >= 0.5);
        if changed {
            self.volumes.clone_from(&disk.volumes);
            if !self.volumes.is_empty() {
                self.selected_idx %= self.volumes.len();
            }
        }
        changed
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "next_drive" => {
                if self.volumes.len() > 1 {
                    self.selected_idx = (self.selected_idx + 1) % self.volumes.len();
                    true
                } else {
                    false
                }
            }
            "toggle_metric" => {
                self.show_free_space = !self.show_free_space;
                true
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        if self.volumes.is_empty() {
            return UiNode::VStack {
                gap: 6.0,
                padding: 16.0,
                children: vec![
                    UiNode::Text {
                        content: "[drive]".to_string(),
                        size: 14.0,
                        weight: 600,
                        color: SemanticColor::Accent,
                        tabular_nums: false,
                        ellipsis: false,
                    },
                    UiNode::Spacer,
                    UiNode::caption("--", 14.0, true),
                    UiNode::Spacer,
                ],
            };
        }

        match ctx.size {
            WidgetSize::Small2x2 => {
                let vol = self.selected_volume().unwrap_or(&self.volumes[0]);
                let color = Self::usage_color(vol.used_pct);
                let drive_tag = vol.mount.trim_end_matches('\\');
                let subtitle = if self.show_free_space {
                    Self::format_bytes(vol.free_bytes)
                } else {
                    format!(
                        "{} / {}",
                        Self::format_bytes(vol.used_bytes),
                        Self::format_bytes(vol.total_bytes)
                    )
                };

                UiNode::VStack {
                    gap: 4.0,
                    padding: 14.0,
                    children: vec![
                        UiNode::RingGauge {
                            label: format!("[drive] {drive_tag}"),
                            ratio: (vol.used_pct / 100.0).clamp(0.0, 1.0),
                            value_text: format!("{:.0}%", vol.used_pct),
                            color,
                        },
                        UiNode::caption(subtitle, 11.0, true),
                    ],
                }
            }
            WidgetSize::Medium4x2 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                // 單磁碟區時採用 macOS 視覺圓環 + 大字餘量設計，以圖形取代冗長說明文字
                if self.volumes.len() == 1 {
                    let vol = &self.volumes[0];
                    let color = Self::usage_color(vol.used_pct);
                    let drive_tag = vol.mount.trim_end_matches('\\');
                    let hero_val = if self.show_free_space {
                        Self::format_bytes(vol.free_bytes)
                    } else {
                        Self::format_bytes(vol.used_bytes)
                    };
                    let detail = if self.show_free_space {
                        format!(
                            "{} / {}",
                            Self::format_bytes(vol.used_bytes),
                            Self::format_bytes(vol.total_bytes)
                        )
                    } else {
                        format!("/ {}", Self::format_bytes(vol.total_bytes))
                    };
                    return UiNode::VStack {
                        gap: 0.0,
                        padding: 16.0,
                        children: vec![UiNode::HStack {
                            gap: 16.0,
                            padding: 0.0,
                            children: vec![
                                UiNode::RingGauge {
                                    label: format!("[drive] {drive_tag}"),
                                    ratio: (vol.used_pct / 100.0).clamp(0.0, 1.0),
                                    value_text: format!("{:.0}%", vol.used_pct),
                                    color,
                                },
                                UiNode::VStack {
                                    gap: 6.0,
                                    padding: 2.0,
                                    children: vec![
                                        UiNode::Text {
                                            content: format!("[drive] {drive_tag}"),
                                            size: 12.0,
                                            weight: 600,
                                            color,
                                            tabular_nums: false,
                                            ellipsis: true,
                                        },
                                        UiNode::Text {
                                            content: hero_val,
                                            size: 24.0,
                                            weight: 600,
                                            color: SemanticColor::Primary,
                                            tabular_nums: true,
                                            ellipsis: true,
                                        },
                                        UiNode::Spacer,
                                        UiNode::ProgressBar {
                                            label: String::new(),
                                            ratio: (vol.used_pct / 100.0).clamp(0.0, 1.0),
                                            value_text: detail,
                                            color,
                                        },
                                    ],
                                },
                            ],
                        }],
                    };
                }

                let max_items = if matches!(ctx.size, WidgetSize::Medium4x2) {
                    3
                } else {
                    6
                };

                let free_all: u64 = self.volumes.iter().map(|v| v.free_bytes).sum();
                let mut children = vec![UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::Text {
                            content: "[drive]".to_string(),
                            size: 13.0,
                            weight: 600,
                            color: SemanticColor::Accent,
                            tabular_nums: false,
                            ellipsis: false,
                        },
                        UiNode::Spacer,
                        UiNode::caption(Self::format_bytes(free_all), 11.5, true),
                    ],
                }];

                for vol in self.volumes.iter().take(max_items) {
                    let drive_tag = vol.mount.trim_end_matches('\\');
                    let value_text = if self.show_free_space {
                        Self::format_bytes(vol.free_bytes)
                    } else {
                        format!(
                            "{} / {}",
                            Self::format_bytes(vol.used_bytes),
                            Self::format_bytes(vol.total_bytes)
                        )
                    };
                    children.push(UiNode::ProgressBar {
                        label: format!("[drive] {drive_tag}"),
                        ratio: (vol.used_pct / 100.0).clamp(0.0, 1.0),
                        value_text,
                        color: Self::usage_color(vol.used_pct),
                    });
                }

                UiNode::VStack {
                    gap: 8.0,
                    padding: 16.0,
                    children,
                }
            }
        }
    }
}

deskkit_sdk::export_widget!(StorageWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{DiskSnapshot, ThemeMode};

    use super::*;

    #[test]
    fn renders_volumes_and_cycles_drives() {
        let mut widget = StorageWidget::default();
        assert!(widget.on_init("").is_ok());

        let gib = 1024_u64 * 1024 * 1024;
        let batch = MaskedTelemetryBatch {
            timestamp_ms: 1_000,
            disk: Some(DiskSnapshot {
                volumes: vec![
                    DiskVolumeSnapshot {
                        mount: "C:\\".to_string(),
                        used_bytes: 380 * gib,
                        total_bytes: 512 * gib,
                        free_bytes: 132 * gib,
                        used_pct: 74.2,
                    },
                    DiskVolumeSnapshot {
                        mount: "D:\\".to_string(),
                        used_bytes: 950 * gib,
                        total_bytes: 1024 * gib,
                        free_bytes: 74 * gib,
                        used_pct: 92.8,
                    },
                ],
            }),
            ..MaskedTelemetryBatch::default()
        };

        assert!(widget.on_telemetry(&batch));
        assert!(!widget.on_telemetry(&batch)); // 數值未變動不重繪
        assert_eq!(StorageWidget::usage_color(92.8), SemanticColor::Danger);
        assert_eq!(StorageWidget::usage_color(82.0), SemanticColor::Warning);
        assert_eq!(StorageWidget::usage_color(50.0), SemanticColor::Accent);

        assert!(widget.on_action("next_drive"));
        assert!(widget.on_action("toggle_metric"));

        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let ui = widget.on_render(&ctx);
        assert!(matches!(ui, UiNode::VStack { .. }));
    }
}
