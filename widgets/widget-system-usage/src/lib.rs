//! 官方內建小工具：系統使用量（CPU / RAM / 電池 / 歷史走勢曲線）。

#![forbid(unsafe_code)]

use std::fmt::Write;

use deskkit_sdk::{FrameContext, TelemetrySnapshot, UiNode, Widget, WidgetSize};

const HISTORY_LEN: usize = 60;

/// 系統使用量小工具實例狀態。
#[derive(Debug)]
pub struct SystemUsageWidget {
    cpu_pct: f32,
    ram_pct: f32,
    ram_used_gb: f32,
    ram_total_gb: f32,
    battery_pct: Option<u8>,
    cpu_history: [f32; HISTORY_LEN],
    history_head: usize,
    history_len: usize,
}

impl Default for SystemUsageWidget {
    fn default() -> Self {
        Self {
            cpu_pct: 0.0,
            ram_pct: 0.0,
            ram_used_gb: 0.0,
            ram_total_gb: 0.0,
            battery_pct: None,
            cpu_history: [0.0; HISTORY_LEN],
            history_head: 0,
            history_len: 0,
        }
    }
}

impl SystemUsageWidget {
    fn push_cpu_sample(&mut self, ratio: f32) {
        self.cpu_history[self.history_head] = ratio.clamp(0.0, 1.0);
        self.history_head = (self.history_head + 1) % HISTORY_LEN;
        if self.history_len < HISTORY_LEN {
            self.history_len += 1;
        }
    }

    fn ordered_history(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.history_len);
        let start = if self.history_len == HISTORY_LEN {
            self.history_head
        } else {
            0
        };
        for i in 0..self.history_len {
            out.push(self.cpu_history[(start + i) % HISTORY_LEN]);
        }
        out
    }
}

impl Widget for SystemUsageWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.system-usage"
    }

    fn on_init(&mut self, _config_json: &str) -> Result<(), String> {
        Ok(())
    }

    fn on_telemetry(&mut self, snapshot: &TelemetrySnapshot) -> bool {
        let prev_cpu = self.cpu_pct.round();
        let prev_ram = self.ram_pct.round();
        let prev_bat = self.battery_pct;

        self.cpu_pct = snapshot.cpu_utility_pct.clamp(0.0, 100.0);
        self.ram_pct = snapshot.mem_used_pct.clamp(0.0, 100.0);
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        {
            const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
            self.ram_used_gb = ((snapshot.mem_used_bytes as f64) / GIB) as f32;
            self.ram_total_gb = ((snapshot.mem_total_bytes as f64) / GIB) as f32;
        }
        self.battery_pct = snapshot.battery_pct;
        self.push_cpu_sample(self.cpu_pct / 100.0);

        (self.cpu_pct.round() - prev_cpu).abs() >= 1.0
            || (self.ram_pct.round() - prev_ram).abs() >= 1.0
            || self.battery_pct != prev_bat
            || self.history_len <= 2
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match ctx.size {
            WidgetSize::Small2x2 => UiNode::VStack {
                gap: 6.0,
                padding: 14.0,
                children: vec![UiNode::RingGauge {
                    label: "CPU".to_string(),
                    ratio: (self.cpu_pct / 100.0).clamp(0.0, 1.0),
                    value_text: format!("{:.0}%", self.cpu_pct),
                }],
            },
            WidgetSize::Medium4x2 => UiNode::HStack {
                gap: 12.0,
                padding: 14.0,
                children: vec![
                    UiNode::RingGauge {
                        label: "CPU".to_string(),
                        ratio: (self.cpu_pct / 100.0).clamp(0.0, 1.0),
                        value_text: format!("{:.0}%", self.cpu_pct),
                    },
                    UiNode::RingGauge {
                        label: "RAM".to_string(),
                        ratio: (self.ram_pct / 100.0).clamp(0.0, 1.0),
                        value_text: format!("{:.0}%", self.ram_pct),
                    },
                ],
            },
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                let mut header =
                    format!("RAM {:.1} / {:.1} GiB", self.ram_used_gb, self.ram_total_gb);
                if let Some(bat) = self.battery_pct {
                    let _ = write!(header, "  •  電池 {bat}%");
                }
                UiNode::VStack {
                    gap: 10.0,
                    padding: 16.0,
                    children: vec![
                        UiNode::Text {
                            content: header,
                            size: 12.0,
                            tabular_nums: true,
                        },
                        UiNode::HStack {
                            gap: 12.0,
                            padding: 0.0,
                            children: vec![
                                UiNode::RingGauge {
                                    label: "CPU".to_string(),
                                    ratio: (self.cpu_pct / 100.0).clamp(0.0, 1.0),
                                    value_text: format!("{:.0}%", self.cpu_pct),
                                },
                                UiNode::RingGauge {
                                    label: "RAM".to_string(),
                                    ratio: (self.ram_pct / 100.0).clamp(0.0, 1.0),
                                    value_text: format!("{:.0}%", self.ram_pct),
                                },
                            ],
                        },
                        UiNode::Sparkline {
                            points: self.ordered_history(),
                        },
                    ],
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use deskkit_sdk::ThemeMode;

    use super::*;

    #[test]
    fn renders_responsive_sizes_and_tracks_dirty_state() {
        let mut widget = SystemUsageWidget::default();
        assert!(widget.on_init("{}").is_ok());

        let snap = TelemetrySnapshot {
            cpu_utility_pct: 37.4,
            mem_used_pct: 61.8,
            mem_used_bytes: 16 * 1024 * 1024 * 1024,
            mem_total_bytes: 32 * 1024 * 1024 * 1024,
            battery_pct: Some(92),
            ..TelemetrySnapshot::default()
        };
        assert!(widget.on_telemetry(&snap));
        assert!(widget.on_telemetry(&snap)); // history_len == 2 triggers initial sparkline
        assert!(!widget.on_telemetry(&snap)); // unchanged values skip redraw

        let ctx_large = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        let ui = widget.on_render(&ctx_large);
        assert!(matches!(ui, UiNode::VStack { .. }));
    }
}
