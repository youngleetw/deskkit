//! 官方內建小工具：網路狀態（即時上下傳速度 / 雙線自適應曲線 / 單位切換 / 直播隱私模式）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FrameContext, MaskedTelemetryBatch, RingBuffer, SemanticColor, UiNode, Widget, WidgetSize,
    host_clipboard_write_text,
};

const HISTORY_LEN: usize = 40;

/// 網速顯示單位（二進位 `KiB/s` / `MiB/s` 或十進位 `Kbps` / `Mbps`，杜絕單位混淆）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeedUnit {
    /// 二進位位元組速率 (`B/s`, `KiB/s`, `MiB/s`)
    BinaryBytesPerSec,
    /// 十進位位元速率 (`Kbps`, `Mbps`)
    DecimalBitsPerSec,
}

/// 網路狀態小工具實例狀態。
#[derive(Debug)]
pub struct NetworkStatusWidget {
    interface_name: String,
    connected: bool,
    rx_bytes_per_sec: u64,
    tx_bytes_per_sec: u64,
    local_ipv4: Option<String>,
    latency_ms: Option<f32>,
    unit: SpeedUnit,
    privacy_mask: bool,
    rx_history: RingBuffer<f32, HISTORY_LEN>,
    tx_history: RingBuffer<f32, HISTORY_LEN>,
}

impl Default for NetworkStatusWidget {
    fn default() -> Self {
        Self {
            interface_name: String::from("偵測中"),
            connected: false,
            rx_bytes_per_sec: 0,
            tx_bytes_per_sec: 0,
            local_ipv4: None,
            latency_ms: None,
            unit: SpeedUnit::BinaryBytesPerSec,
            privacy_mask: false,
            rx_history: RingBuffer::new(),
            tx_history: RingBuffer::new(),
        }
    }
}

impl NetworkStatusWidget {
    /// 依目前單位模式格式化網速（清楚區分二進位 `KiB/s`/`MiB/s` 與十進位 `Kbps`/`Mbps`）。
    #[must_use]
    pub fn format_speed(&self, bytes_per_sec: u64) -> String {
        #[allow(clippy::cast_precision_loss)]
        match self.unit {
            SpeedUnit::BinaryBytesPerSec => {
                let bps = bytes_per_sec as f64;
                if bps >= 1024.0 * 1024.0 {
                    format!("{:.2} MiB/s", bps / (1024.0 * 1024.0))
                } else {
                    format!("{:.0} KiB/s", bps / 1024.0)
                }
            }
            SpeedUnit::DecimalBitsPerSec => {
                let bits = (bytes_per_sec as f64) * 8.0;
                if bits >= 1_000_000.0 {
                    format!("{:.2} Mbps", bits / 1_000_000.0)
                } else {
                    format!("{:.0} Kbps", bits / 1_000.0)
                }
            }
        }
    }
    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "decimal_bits" => {
                        self.unit = if val == "true" || val == "1" {
                            SpeedUnit::DecimalBitsPerSec
                        } else {
                            SpeedUnit::BinaryBytesPerSec
                        };
                    }
                    "privacy_mask" => self.privacy_mask = val == "true" || val == "1",
                    _ => {}
                }
            }
        }
    }
}

impl Widget for NetworkStatusWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.network-status"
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
        let Some(ref net) = batch.network else {
            return false;
        };

        let changed = self.connected != net.is_connected
            || self.rx_bytes_per_sec != net.rx_bytes_per_sec
            || self.tx_bytes_per_sec != net.tx_bytes_per_sec
            || self.interface_name != net.interface_name
            || self.local_ipv4 != net.local_ipv4;

        self.connected = net.is_connected;
        self.rx_bytes_per_sec = net.rx_bytes_per_sec;
        self.tx_bytes_per_sec = net.tx_bytes_per_sec;
        self.local_ipv4.clone_from(&net.local_ipv4);
        self.latency_ms = net.latency_ms;
        if !net.interface_name.is_empty() {
            self.interface_name.clone_from(&net.interface_name);
        }

        #[allow(clippy::cast_precision_loss)]
        {
            self.rx_history.push(net.rx_bytes_per_sec as f32);
            self.tx_history.push(net.tx_bytes_per_sec as f32);
        }

        // 僅在狀態變動或有非零流量推動曲線時才標記 dirty，靜止 0 KiB/s 時維持 0 FPS 省電
        changed
            || self.rx_history.len() <= 2
            || self.rx_bytes_per_sec >= 1024
            || self.tx_bytes_per_sec >= 1024
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "toggle_unit" => {
                self.unit = match self.unit {
                    SpeedUnit::BinaryBytesPerSec => SpeedUnit::DecimalBitsPerSec,
                    SpeedUnit::DecimalBitsPerSec => SpeedUnit::BinaryBytesPerSec,
                };
                true
            }
            "toggle_privacy" => {
                self.privacy_mask = !self.privacy_mask;
                true
            }
            "copy_ip" => {
                if let Some(ref ip) = self.local_ipv4 {
                    let _ = host_clipboard_write_text(ip);
                }
                false
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let status_color = if self.connected {
            SemanticColor::Success
        } else {
            SemanticColor::Danger
        };
        let lower = self.interface_name.to_ascii_lowercase();
        let net_icon = if lower.contains("wi-fi")
            || lower.contains("wifi")
            || lower.contains("wlan")
            || lower.contains("wireless")
        {
            "wifi"
        } else {
            "ethernet"
        };

        let iface_label = if !self.connected {
            format!("[{net_icon}] --")
        } else if self.privacy_mask {
            format!("[{net_icon}] ••••")
        } else if let Some(ref ip) = self.local_ipv4 {
            format!("[{net_icon}] {ip}")
        } else {
            format!("[{net_icon}]")
        };

        let rx_text = self.format_speed(self.rx_bytes_per_sec);
        let tx_text = self.format_speed(self.tx_bytes_per_sec);

        match ctx.size {
            WidgetSize::Small2x2 => UiNode::VStack {
                gap: 6.0,
                padding: 16.0,
                children: vec![
                    UiNode::Text {
                        content: iface_label,
                        size: 11.5,
                        weight: 600,
                        color: status_color,
                        tabular_nums: true,
                        ellipsis: true,
                    },
                    UiNode::Spacer,
                    UiNode::Text {
                        content: format!("[down] {rx_text}"),
                        size: 16.5,
                        weight: 600,
                        color: SemanticColor::Primary,
                        tabular_nums: true,
                        ellipsis: true,
                    },
                    UiNode::Text {
                        content: format!("[up] {tx_text}"),
                        size: 13.5,
                        weight: 500,
                        color: SemanticColor::Success,
                        tabular_nums: true,
                        ellipsis: true,
                    },
                ],
            },
            // macOS 極致簡約設計：以圓潤圖示與雙線流暢走勢取代冗長標籤
            WidgetSize::Medium4x2 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                UiNode::VStack {
                    gap: 6.0,
                    padding: 16.0,
                    children: vec![
                        UiNode::Text {
                            content: iface_label,
                            size: 11.5,
                            weight: 600,
                            color: status_color,
                            tabular_nums: true,
                            ellipsis: true,
                        },
                        UiNode::HStack {
                            gap: 14.0,
                            padding: 0.0,
                            children: vec![
                                UiNode::Text {
                                    content: format!("[down] {rx_text}"),
                                    size: 17.5,
                                    weight: 600,
                                    color: SemanticColor::Primary,
                                    tabular_nums: true,
                                    ellipsis: true,
                                },
                                UiNode::Spacer,
                                UiNode::Text {
                                    content: format!("[up] {tx_text}"),
                                    size: 15.0,
                                    weight: 500,
                                    color: SemanticColor::Success,
                                    tabular_nums: true,
                                    ellipsis: true,
                                },
                            ],
                        },
                        UiNode::Sparkline {
                            points: self.rx_history.to_ordered_vec(),
                            secondary: Some(self.tx_history.to_ordered_vec()),
                            auto_scale: true,
                            color: SemanticColor::Accent,
                        },
                    ],
                }
            }
        }
    }
}

deskkit_sdk::export_widget!(NetworkStatusWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{NetworkSnapshot, ThemeMode};

    use super::*;

    #[test]
    fn formats_units_and_toggles_privacy_mode() {
        let mut widget = NetworkStatusWidget::default();
        let batch = MaskedTelemetryBatch {
            timestamp_ms: 1000,
            network: Some(NetworkSnapshot {
                interface_name: "Wi-Fi".to_string(),
                is_connected: true,
                rx_bytes_per_sec: 2 * 1024 * 1024,
                tx_bytes_per_sec: 512 * 1024,
                wifi_ssid: None,
                wifi_signal_pct: None,
                latency_ms: Some(12.0),
                local_ipv4: Some("192.168.1.50".to_string()),
            }),
            ..MaskedTelemetryBatch::default()
        };
        assert!(widget.on_telemetry(&batch));
        assert_eq!(widget.format_speed(2 * 1024 * 1024), "2.00 MiB/s");

        assert!(widget.on_action("toggle_unit"));
        assert_eq!(widget.format_speed(1_000_000), "8.00 Mbps");

        assert!(widget.on_action("toggle_privacy"));
        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let ui = widget.on_render(&ctx);
        if let UiNode::VStack { children, .. } = ui {
            if let UiNode::Text { content, .. } = &children[0] {
                assert!(content.contains("••••"));
            }
        }
    }
}
