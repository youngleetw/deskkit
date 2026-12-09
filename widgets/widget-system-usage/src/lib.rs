//! 官方內建小工具：系統使用量（CPU / GPU + VRAM / RAM 綜合與單獨顯示＋60 秒平滑歷史走勢曲線）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use std::fmt::Write;

use deskkit_sdk::{
    FrameContext, MaskedTelemetryBatch, RingBuffer, SemanticColor, UiNode, Widget, WidgetSize,
    host_open_uri,
};

const HISTORY_LEN: usize = 60;

/// 系統使用量顯示模式（綜合三指標，或單獨顯示 CPU／GPU／RAM）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemDisplayMode {
    /// 綜合顯示 CPU、GPU 與 RAM
    All,
    /// 僅顯示 CPU
    CpuOnly,
    /// 僅顯示 GPU 與 VRAM
    GpuOnly,
    /// 僅顯示 RAM
    RamOnly,
}

impl SystemDisplayMode {
    fn from_str_opt(s: &str) -> Self {
        match s.trim() {
            "cpu" => Self::CpuOnly,
            "gpu" => Self::GpuOnly,
            "ram" => Self::RamOnly,
            _ => Self::All,
        }
    }

    const fn next(self) -> Self {
        match self {
            Self::All => Self::CpuOnly,
            Self::CpuOnly => Self::GpuOnly,
            Self::GpuOnly => Self::RamOnly,
            Self::RamOnly => Self::All,
        }
    }
}

/// 系統使用量小工具實例狀態。
#[derive(Debug)]
pub struct SystemUsageWidget {
    cpu_pct: f32,
    cpu_freq_mhz: u32,
    cpu_cores: u16,
    gpu_pct: f32,
    gpu_available: bool,
    gpu_vram_used_gib: f32,
    gpu_vram_total_gib: f32,
    gpu_name: String,
    ram_pct: f32,
    ram_used_gib: f32,
    ram_total_gib: f32,
    ram_avail_gib: f32,
    battery_pct: Option<u8>,
    ac_powered: bool,
    cpu_history: RingBuffer<f32, HISTORY_LEN>,
    gpu_history: RingBuffer<f32, HISTORY_LEN>,
    ram_history: RingBuffer<f32, HISTORY_LEN>,
    active_size: WidgetSize,
    display_mode: SystemDisplayMode,
    show_freq: bool,
    high_load_threshold: f32,
}

impl Default for SystemUsageWidget {
    fn default() -> Self {
        Self {
            cpu_pct: 0.0,
            cpu_freq_mhz: 0,
            cpu_cores: 0,
            gpu_pct: 0.0,
            gpu_available: false,
            gpu_vram_used_gib: 0.0,
            gpu_vram_total_gib: 0.0,
            gpu_name: "GPU".to_string(),
            ram_pct: 0.0,
            ram_used_gib: 0.0,
            ram_total_gib: 0.0,
            ram_avail_gib: 0.0,
            battery_pct: None,
            ac_powered: true,
            cpu_history: RingBuffer::new(),
            gpu_history: RingBuffer::new(),
            ram_history: RingBuffer::new(),
            active_size: WidgetSize::Medium4x2,
            display_mode: SystemDisplayMode::All,
            show_freq: true,
            high_load_threshold: 85.0,
        }
    }
}

impl SystemUsageWidget {
    /// 設定目前顯示尺寸（供 `on_telemetry` 精準判斷 Sparkline 是否需每 tick 標記 dirty）。
    pub const fn set_active_size(&mut self, size: WidgetSize) {
        self.active_size = size;
    }

    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "display_mode" => self.display_mode = SystemDisplayMode::from_str_opt(val),
                    "show_freq" => self.show_freq = val == "true" || val == "1",
                    "high_load_threshold" => {
                        if let Ok(parsed) = val.parse::<f32>() {
                            self.high_load_threshold = parsed.clamp(50.0, 99.0);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn load_color(&self, pct: f32) -> SemanticColor {
        let warn_at = (self.high_load_threshold - 15.0).max(40.0);
        if pct >= self.high_load_threshold {
            SemanticColor::Danger
        } else if pct >= warn_at {
            SemanticColor::Warning
        } else {
            SemanticColor::Accent
        }
    }

    fn cpu_badge(&self) -> String {
        if self.show_freq && self.cpu_freq_mhz > 0 {
            #[allow(clippy::cast_precision_loss)]
            let ghz = (self.cpu_freq_mhz as f32) / 1000.0;
            format!("[cpu] {ghz:.1}G")
        } else {
            "[cpu] CPU".to_string()
        }
    }

    fn gpu_badge(&self) -> String {
        if self.show_freq && self.gpu_vram_total_gib > 0.1 {
            format!(
                "[gpu] {:.1}/{:.0}G",
                self.gpu_vram_used_gib, self.gpu_vram_total_gib
            )
        } else if self.show_freq && !self.gpu_name.is_empty() {
            format!("[gpu] {}", self.gpu_name)
        } else {
            "[gpu] GPU".to_string()
        }
    }

    fn ram_badge(&self) -> String {
        if self.ram_total_gib > 0.1 {
            format!("[ram] {:.1}/{:.0}G", self.ram_used_gib, self.ram_total_gib)
        } else {
            "[ram] RAM".to_string()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_single_metric(
        &self,
        size: WidgetSize,
        icon_tag: &str,
        title_badge: String,
        sub_meta: String,
        pct: f32,
        history: &[f32],
        extra_bar: Option<(String, f32, String)>,
    ) -> UiNode {
        let color = self.load_color(pct);
        let pct_text = format!("{pct:.0}%");
        let ratio = (pct / 100.0).clamp(0.0, 1.0);

        match size {
            WidgetSize::Small2x2 => UiNode::VStack {
                gap: 4.0,
                padding: 14.0,
                children: vec![UiNode::RingGauge {
                    label: title_badge,
                    ratio,
                    value_text: pct_text,
                    color,
                }],
            },
            WidgetSize::Medium4x2 => UiNode::VStack {
                gap: 6.0,
                padding: 15.0,
                children: vec![
                    UiNode::HStack {
                        gap: 8.0,
                        padding: 0.0,
                        children: vec![
                            UiNode::Text {
                                content: title_badge,
                                size: 12.0,
                                weight: 600,
                                color,
                                tabular_nums: true,
                                ellipsis: true,
                            },
                            UiNode::Spacer,
                            UiNode::caption(sub_meta, 11.0, true),
                        ],
                    },
                    UiNode::HStack {
                        gap: 12.0,
                        padding: 0.0,
                        children: vec![
                            UiNode::RingGauge {
                                label: icon_tag.to_string(),
                                ratio,
                                value_text: pct_text,
                                color,
                            },
                            UiNode::Sparkline {
                                points: history.to_vec(),
                                secondary: None,
                                auto_scale: false,
                                color,
                            },
                        ],
                    },
                ],
            },
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                let mut children = vec![
                    UiNode::HStack {
                        gap: 8.0,
                        padding: 0.0,
                        children: vec![
                            UiNode::Text {
                                content: title_badge,
                                size: 12.5,
                                weight: 600,
                                color,
                                tabular_nums: true,
                                ellipsis: true,
                            },
                            UiNode::Spacer,
                            UiNode::caption(sub_meta, 11.5, true),
                        ],
                    },
                    UiNode::RingGauge {
                        label: icon_tag.to_string(),
                        ratio,
                        value_text: pct_text,
                        color,
                    },
                ];
                if let Some((bar_label, bar_ratio, bar_val)) = extra_bar {
                    children.push(UiNode::ProgressBar {
                        label: bar_label,
                        ratio: bar_ratio.clamp(0.0, 1.0),
                        value_text: bar_val,
                        color,
                    });
                }
                children.push(UiNode::Sparkline {
                    points: history.to_vec(),
                    secondary: None,
                    auto_scale: false,
                    color,
                });
                UiNode::VStack {
                    gap: 8.0,
                    padding: 16.0,
                    children,
                }
            }
        }
    }
}

impl Widget for SystemUsageWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.system-usage"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "cycle_mode" => {
                self.display_mode = self.display_mode.next();
                true
            }
            "open_taskmgr" => {
                let _ = host_open_uri("deskkit-action://system/taskmgr");
                false
            }
            _ => false,
        }
    }

    fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let prev_cpu = self.cpu_pct.round();
        let prev_freq = self.cpu_freq_mhz / 200;
        let prev_graphics = self.gpu_pct.round();
        let prev_ram = self.ram_pct.round();
        let prev_bat = self.battery_pct;

        if let Some(ref cpu) = batch.cpu {
            let raw = cpu.total_utility_pct.clamp(0.0, 100.0);
            self.cpu_pct = if self.cpu_history.is_empty() {
                raw
            } else {
                // 輕量 2 拍 EMA 平滑（仿 macOS 活動監視器，抑制待機 ±1% 抖動同時維持靈敏反應）
                self.cpu_pct * 0.45 + raw * 0.55
            };
            self.cpu_freq_mhz = cpu.frequency_mhz;
            self.cpu_cores = cpu.logical_cores;
            self.cpu_history.push(self.cpu_pct / 100.0);
        }

        if let Some(ref gpu) = batch.gpu {
            self.gpu_available = true;
            let raw = gpu.utilization_pct.clamp(0.0, 100.0);
            self.gpu_pct = if self.gpu_history.is_empty() {
                raw
            } else {
                self.gpu_pct * 0.40 + raw * 0.60
            };
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            {
                const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
                self.gpu_vram_used_gib = ((gpu.vram_used_bytes as f64) / GIB) as f32;
                self.gpu_vram_total_gib = ((gpu.vram_total_bytes as f64) / GIB) as f32;
            }
            if !gpu.adapter_name.is_empty() {
                self.gpu_name.clone_from(&gpu.adapter_name);
            }
            self.gpu_history.push(self.gpu_pct / 100.0);
        }

        if let Some(ref mem) = batch.memory {
            self.ram_pct = mem.used_pct.clamp(0.0, 100.0);
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            {
                const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
                self.ram_used_gib = ((mem.used_bytes as f64) / GIB) as f32;
                self.ram_total_gib = ((mem.total_bytes as f64) / GIB) as f32;
                self.ram_avail_gib = ((mem.available_bytes as f64) / GIB) as f32;
            }
            self.ram_history.push(self.ram_pct / 100.0);
        }

        if let Some(ref bat) = batch.battery {
            self.battery_pct = bat.percent;
            self.ac_powered = bat.ac_powered;
        }

        let has_scrolling_sparkline = match self.display_mode {
            SystemDisplayMode::All => {
                matches!(
                    self.active_size,
                    WidgetSize::Large4x4 | WidgetSize::XLarge6x4
                ) && (batch.cpu.is_some() || batch.gpu.is_some())
            }
            SystemDisplayMode::CpuOnly => {
                !matches!(self.active_size, WidgetSize::Small2x2) && batch.cpu.is_some()
            }
            SystemDisplayMode::GpuOnly => {
                !matches!(self.active_size, WidgetSize::Small2x2) && batch.gpu.is_some()
            }
            SystemDisplayMode::RamOnly => {
                !matches!(self.active_size, WidgetSize::Small2x2) && batch.memory.is_some()
            }
        };

        has_scrolling_sparkline
            || (self.cpu_pct.round() - prev_cpu).abs() >= 1.0
            || (self.cpu_freq_mhz / 200) != prev_freq
            || (self.gpu_pct.round() - prev_graphics).abs() >= 1.0
            || (self.ram_pct.round() - prev_ram).abs() >= 1.0
            || self.battery_pct != prev_bat
            || self.cpu_history.len() <= 2
    }

    #[allow(clippy::too_many_lines)]
    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match self.display_mode {
            SystemDisplayMode::CpuOnly => {
                let sub = if self.cpu_cores > 0 {
                    format!("{}T", self.cpu_cores)
                } else {
                    String::new()
                };
                return self.render_single_metric(
                    ctx.size,
                    "[cpu]",
                    self.cpu_badge(),
                    sub,
                    self.cpu_pct,
                    &self.cpu_history.to_ordered_vec(),
                    None,
                );
            }
            SystemDisplayMode::GpuOnly => {
                let title = if self.show_freq && !self.gpu_name.is_empty() {
                    format!("[gpu] {}", self.gpu_name)
                } else {
                    "[gpu] GPU".to_string()
                };
                let vram_meta = if self.gpu_vram_total_gib > 0.1 {
                    format!(
                        "{:.1}/{:.0}G",
                        self.gpu_vram_used_gib, self.gpu_vram_total_gib
                    )
                } else {
                    String::new()
                };
                let vram_bar = (self.gpu_vram_total_gib > 0.1).then(|| {
                    (
                        "VRAM".to_string(),
                        self.gpu_vram_used_gib / self.gpu_vram_total_gib.max(0.1),
                        vram_meta.clone(),
                    )
                });
                return self.render_single_metric(
                    ctx.size,
                    "[gpu]",
                    title,
                    vram_meta,
                    self.gpu_pct,
                    &self.gpu_history.to_ordered_vec(),
                    vram_bar,
                );
            }
            SystemDisplayMode::RamOnly => {
                let avail_meta = if self.ram_total_gib > 0.1 {
                    format!("餘 {:.1}G", self.ram_avail_gib)
                } else {
                    String::new()
                };
                let ram_bar = (self.ram_total_gib > 0.1).then(|| {
                    (
                        "[ram] 已使用".to_string(),
                        self.ram_pct / 100.0,
                        format!("{:.1}/{:.0}G", self.ram_used_gib, self.ram_total_gib),
                    )
                });
                return self.render_single_metric(
                    ctx.size,
                    "[ram]",
                    self.ram_badge(),
                    avail_meta,
                    self.ram_pct,
                    &self.ram_history.to_ordered_vec(),
                    ram_bar,
                );
            }
            SystemDisplayMode::All => {}
        }

        let cpu_color = self.load_color(self.cpu_pct);
        let gpu_color = self.load_color(self.gpu_pct);
        let ram_color = self.load_color(self.ram_pct);
        let gpu_val_text = if self.gpu_available {
            format!("{:.0}%", self.gpu_pct)
        } else {
            "--".to_string()
        };

        match ctx.size {
            WidgetSize::Small2x2 => UiNode::VStack {
                gap: 7.0,
                padding: 14.0,
                children: vec![
                    UiNode::ProgressBar {
                        label: "[cpu] CPU".to_string(),
                        ratio: (self.cpu_pct / 100.0).clamp(0.0, 1.0),
                        value_text: format!("{:.0}%", self.cpu_pct),
                        color: cpu_color,
                    },
                    UiNode::ProgressBar {
                        label: "[gpu] GPU".to_string(),
                        ratio: (self.gpu_pct / 100.0).clamp(0.0, 1.0),
                        value_text: gpu_val_text,
                        color: gpu_color,
                    },
                    UiNode::ProgressBar {
                        label: "[ram] RAM".to_string(),
                        ratio: (self.ram_pct / 100.0).clamp(0.0, 1.0),
                        value_text: format!("{:.0}%", self.ram_pct),
                        color: ram_color,
                    },
                ],
            },
            WidgetSize::Medium4x2 => {
                let mut header_items = Vec::with_capacity(4);
                if self.show_freq {
                    header_items.push(UiNode::Text {
                        content: self.cpu_badge(),
                        size: 11.0,
                        weight: 600,
                        color: cpu_color,
                        tabular_nums: true,
                        ellipsis: true,
                    });
                }
                header_items.push(UiNode::Spacer);
                if self.show_freq && self.gpu_vram_total_gib > 0.1 {
                    header_items.push(UiNode::caption(self.gpu_badge(), 10.5, true));
                }
                header_items.push(UiNode::caption(self.ram_badge(), 10.5, true));
                UiNode::VStack {
                    gap: 4.0,
                    padding: 14.0,
                    children: vec![
                        UiNode::HStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: header_items,
                        },
                        UiNode::HStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: vec![
                                UiNode::RingGauge {
                                    label: "[cpu]".to_string(),
                                    ratio: (self.cpu_pct / 100.0).clamp(0.0, 1.0),
                                    value_text: format!("{:.0}%", self.cpu_pct),
                                    color: cpu_color,
                                },
                                UiNode::RingGauge {
                                    label: "[gpu]".to_string(),
                                    ratio: (self.gpu_pct / 100.0).clamp(0.0, 1.0),
                                    value_text: gpu_val_text,
                                    color: gpu_color,
                                },
                                UiNode::RingGauge {
                                    label: "[ram]".to_string(),
                                    ratio: (self.ram_pct / 100.0).clamp(0.0, 1.0),
                                    value_text: format!("{:.0}%", self.ram_pct),
                                    color: ram_color,
                                },
                            ],
                        },
                    ],
                }
            }
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                let mut header_items = vec![
                    UiNode::Text {
                        content: self.cpu_badge(),
                        size: 11.5,
                        weight: 600,
                        color: cpu_color,
                        tabular_nums: true,
                        ellipsis: true,
                    },
                    UiNode::Spacer,
                ];
                if self.gpu_vram_total_gib > 0.1 {
                    header_items.push(UiNode::caption(self.gpu_badge(), 11.0, true));
                }
                let mut ram_meta = self.ram_badge();
                if self.gpu_vram_total_gib <= 0.1 {
                    if let Some(bat) = self.battery_pct {
                        let _ = write!(ram_meta, "  •  {bat}%");
                    }
                }
                header_items.push(UiNode::caption(ram_meta, 11.0, true));
                let gpu_sec =
                    (!self.gpu_history.is_empty()).then(|| self.gpu_history.to_ordered_vec());
                UiNode::VStack {
                    gap: 8.0,
                    padding: 15.0,
                    children: vec![
                        UiNode::HStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: header_items,
                        },
                        UiNode::HStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: vec![
                                UiNode::RingGauge {
                                    label: "[cpu]".to_string(),
                                    ratio: (self.cpu_pct / 100.0).clamp(0.0, 1.0),
                                    value_text: format!("{:.0}%", self.cpu_pct),
                                    color: cpu_color,
                                },
                                UiNode::RingGauge {
                                    label: "[gpu]".to_string(),
                                    ratio: (self.gpu_pct / 100.0).clamp(0.0, 1.0),
                                    value_text: gpu_val_text,
                                    color: gpu_color,
                                },
                                UiNode::RingGauge {
                                    label: "[ram]".to_string(),
                                    ratio: (self.ram_pct / 100.0).clamp(0.0, 1.0),
                                    value_text: format!("{:.0}%", self.ram_pct),
                                    color: ram_color,
                                },
                            ],
                        },
                        UiNode::Sparkline {
                            points: self.cpu_history.to_ordered_vec(),
                            secondary: gpu_sec,
                            auto_scale: false,
                            color: cpu_color,
                        },
                    ],
                }
            }
        }
    }
}

deskkit_sdk::export_widget!(SystemUsageWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{BatterySnapshot, CpuSnapshot, GpuSnapshot, MemorySnapshot, ThemeMode};

    use super::*;

    #[test]
    fn renders_responsive_sizes_with_gpu_and_single_modes() {
        let mut widget = SystemUsageWidget::default();
        assert!(widget.on_init("display_mode = all").is_ok());

        let batch = MaskedTelemetryBatch {
            timestamp_ms: 1000,
            cpu: Some(CpuSnapshot {
                total_utility_pct: 37.4,
                frequency_mhz: 3800,
                logical_cores: 16,
            }),
            memory: Some(MemorySnapshot {
                used_bytes: 16 * 1024 * 1024 * 1024,
                total_bytes: 32 * 1024 * 1024 * 1024,
                available_bytes: 16 * 1024 * 1024 * 1024,
                used_pct: 50.0,
            }),
            gpu: Some(GpuSnapshot {
                utilization_pct: 28.0,
                vram_used_bytes: 3 * 1024 * 1024 * 1024,
                vram_total_bytes: 8 * 1024 * 1024 * 1024,
                adapter_name: "RTX 4070".to_string(),
            }),
            network: None,
            battery: Some(BatterySnapshot {
                percent: Some(92),
                ac_powered: true,
                battery_saver: false,
                remaining_secs: None,
                ..BatterySnapshot::default()
            }),
            disk: None,
            audio: None,
            system: None,
            wireless_devices: None,
        };

        widget.set_active_size(WidgetSize::Medium4x2);
        assert!(widget.on_telemetry(&batch));
        assert!(widget.on_telemetry(&batch));
        assert!(!widget.on_telemetry(&batch));

        // 切換至單獨 GPU 模式應立即重繪並僅渲染 GPU 儀表與走勢
        assert!(widget.on_config_changed("display_mode = gpu").is_ok());
        let ctx_med = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let flat = widget.on_render(&ctx_med).to_flat_nodes();
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::RingGauge { label, .. } if label == "[gpu]"
        )));

        // 循環切換模式：GPU -> RAM -> All -> CPU
        assert!(widget.on_action("cycle_mode"));
        assert_eq!(widget.display_mode, SystemDisplayMode::RamOnly);
        assert!(widget.on_action("cycle_mode"));
        assert_eq!(widget.display_mode, SystemDisplayMode::All);
    }
}
