//! 官方內建小工具：網路狀態（即時上下傳速度 / 活躍網卡 / 單位切換 / 直播隱私模式）。

#![forbid(unsafe_code)]

use deskkit_sdk::{FrameContext, TelemetrySnapshot, UiNode, Widget, WidgetSize};

const HISTORY_LEN: usize = 40;

/// 網速顯示單位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeedUnit {
    /// Bytes per second (`KB/s`, `MB/s`)
    BytesPerSec,
    /// Bits per second (`Kbps`, `Mbps`)
    BitsPerSec,
}

/// 網路狀態小工具實例狀態。
#[derive(Debug)]
pub struct NetworkStatusWidget {
    interface_name: String,
    connected: bool,
    rx_bytes_per_sec: u64,
    tx_bytes_per_sec: u64,
    unit: SpeedUnit,
    privacy_mask: bool,
    rx_history: [f32; HISTORY_LEN],
    history_head: usize,
    history_len: usize,
}

impl Default for NetworkStatusWidget {
    fn default() -> Self {
        Self {
            interface_name: String::from("偵測中"),
            connected: false,
            rx_bytes_per_sec: 0,
            tx_bytes_per_sec: 0,
            unit: SpeedUnit::BytesPerSec,
            privacy_mask: false,
            rx_history: [0.0; HISTORY_LEN],
            history_head: 0,
            history_len: 0,
        }
    }
}

impl NetworkStatusWidget {
    fn format_speed(&self, bytes_per_sec: u64) -> String {
        #[allow(clippy::cast_precision_loss)]
        match self.unit {
            SpeedUnit::BytesPerSec => {
                let bps = bytes_per_sec as f64;
                if bps >= 1024.0 * 1024.0 {
                    format!("{:.2} MB/s", bps / (1024.0 * 1024.0))
                } else {
                    format!("{:.0} KB/s", bps / 1024.0)
                }
            }
            SpeedUnit::BitsPerSec => {
                let bits = (bytes_per_sec as f64) * 8.0;
                if bits >= 1_000_000.0 {
                    format!("{:.2} Mbps", bits / 1_000_000.0)
                } else {
                    format!("{:.0} Kbps", bits / 1_000.0)
                }
            }
        }
    }

    fn push_rx_sample(&mut self, bytes_per_sec: u64) {
        // 以 10 MB/s 為常態滿刻度進行正規化（後續可改自適應峰值）
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let norm = ((bytes_per_sec as f64) / (10.0 * 1024.0 * 1024.0)).clamp(0.0, 1.0) as f32;
        self.rx_history[self.history_head] = norm;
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
            out.push(self.rx_history[(start + i) % HISTORY_LEN]);
        }
        out
    }
}

impl Widget for NetworkStatusWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.network-status"
    }

    fn on_init(&mut self, _config_json: &str) -> Result<(), String> {
        Ok(())
    }

    fn on_telemetry(&mut self, snapshot: &TelemetrySnapshot) -> bool {
        let changed = self.connected != snapshot.net_connected
            || self.rx_bytes_per_sec != snapshot.net_rx_bytes_per_sec
            || self.tx_bytes_per_sec != snapshot.net_tx_bytes_per_sec
            || self.interface_name != snapshot.net_interface_name;

        self.connected = snapshot.net_connected;
        self.rx_bytes_per_sec = snapshot.net_rx_bytes_per_sec;
        self.tx_bytes_per_sec = snapshot.net_tx_bytes_per_sec;
        if !snapshot.net_interface_name.is_empty() {
            self.interface_name.clone_from(&snapshot.net_interface_name);
        }
        self.push_rx_sample(snapshot.net_rx_bytes_per_sec);

        changed || self.history_len <= 2
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "toggle_unit" => {
                self.unit = match self.unit {
                    SpeedUnit::BytesPerSec => SpeedUnit::BitsPerSec,
                    SpeedUnit::BitsPerSec => SpeedUnit::BytesPerSec,
                };
                true
            }
            "toggle_privacy" => {
                self.privacy_mask = !self.privacy_mask;
                true
            }
            _ => false,
        }
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let iface_label = if !self.connected {
            "已離線".to_string()
        } else if self.privacy_mask {
            "已連線（隱私隱藏）".to_string()
        } else {
            format!("● {}", self.interface_name)
        };

        let rx_text = self.format_speed(self.rx_bytes_per_sec);
        let tx_text = self.format_speed(self.tx_bytes_per_sec);

        match ctx.size {
            WidgetSize::Small2x2 => UiNode::VStack {
                gap: 6.0,
                padding: 14.0,
                children: vec![
                    UiNode::Text {
                        content: iface_label,
                        size: 12.0,
                        tabular_nums: false,
                    },
                    UiNode::Text {
                        content: format!("↓ {rx_text}"),
                        size: 15.0,
                        tabular_nums: true,
                    },
                    UiNode::Text {
                        content: format!("↑ {tx_text}"),
                        size: 14.0,
                        tabular_nums: true,
                    },
                ],
            },
            WidgetSize::Medium4x2 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                UiNode::VStack {
                    gap: 8.0,
                    padding: 14.0,
                    children: vec![
                        UiNode::Text {
                            content: iface_label,
                            size: 12.0,
                            tabular_nums: false,
                        },
                        UiNode::Text {
                            content: format!("↓ {rx_text}   ↑ {tx_text}"),
                            size: 16.0,
                            tabular_nums: true,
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
    fn formats_units_and_toggles_privacy_mode() {
        let mut widget = NetworkStatusWidget::default();
        let snap = TelemetrySnapshot {
            net_interface_name: "Wi-Fi".to_string(),
            net_connected: true,
            net_rx_bytes_per_sec: 2 * 1024 * 1024,
            net_tx_bytes_per_sec: 512 * 1024,
            ..TelemetrySnapshot::default()
        };
        assert!(widget.on_telemetry(&snap));
        assert_eq!(widget.format_speed(2 * 1024 * 1024), "2.00 MB/s");

        assert!(widget.on_action("toggle_unit"));
        assert_eq!(widget.format_speed(1_000_000), "8.00 Mbps");

        assert!(widget.on_action("toggle_privacy"));
        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let ui = widget.on_render(&ctx);
        if let UiNode::VStack { children, .. } = ui {
            if let UiNode::Text { content, .. } = &children[0] {
                assert!(content.contains("隱私"));
            }
        }
    }
}
