//! 官方內建小工具：單一設備單格電量卡片（Apple Watch / macOS 2×2 單環聚焦設計）。
//!
//! 專注於呈現單一無線週邊（滑鼠、鍵盤、耳機、遊戲手把）或本機筆電電量，
//! 支援依關鍵字鎖定、槽位選擇或自動追蹤最低電量裝置。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FrameContext, MaskedTelemetryBatch, SemanticColor, UiNode, Widget, WirelessDeviceBattery,
    WirelessDeviceKind,
};

#[derive(Debug, Clone)]
struct SelectedDevice {
    icon: &'static str,
    name: String,
    percent: u8,
    charging: bool,
}

/// 單一設備單格 (2×2) 電量顯示小工具。
#[derive(Debug)]
pub struct DeviceBatteryWidget {
    host_percent: Option<u8>,
    host_ac_powered: bool,
    wireless_devices: Vec<WirelessDeviceBattery>,
    target_mode: String,
    device_keyword: String,
    low_battery_warn: u8,
}

impl Default for DeviceBatteryWidget {
    fn default() -> Self {
        Self {
            host_percent: None,
            host_ac_powered: true,
            wireless_devices: Vec::new(),
            target_mode: "auto_lowest".to_string(),
            device_keyword: String::new(),
            low_battery_warn: 15,
        }
    }
}

impl DeviceBatteryWidget {
    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "target_mode" => self.target_mode = val.to_string(),
                    "device_keyword" => self.device_keyword = val.to_string(),
                    "low_battery_warn" => {
                        if let Ok(n) = val.parse::<u8>() {
                            self.low_battery_warn = n.clamp(5, 40);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    const fn kind_icon(kind: WirelessDeviceKind) -> &'static str {
        match kind {
            WirelessDeviceKind::Mouse => "mouse",
            WirelessDeviceKind::Keyboard => "keyboard",
            WirelessDeviceKind::Headset => "headset",
            WirelessDeviceKind::Gamepad => "gamepad",
            WirelessDeviceKind::Other => "battery",
        }
    }

    fn resolve_target(&self) -> Option<SelectedDevice> {
        // 1. 若使用者設定關鍵字鎖定，優先精準匹配該無線裝置
        let kw = self.device_keyword.trim().to_ascii_lowercase();
        if !kw.is_empty() {
            if let Some(dev) = self
                .wireless_devices
                .iter()
                .find(|d| d.name.to_ascii_lowercase().contains(&kw))
            {
                return Some(SelectedDevice {
                    icon: Self::kind_icon(dev.kind),
                    name: dev.name.clone(),
                    percent: dev.percent,
                    charging: dev.charging,
                });
            }
        }

        // 2. 依目標模式挑選單一設備
        match self.target_mode.as_str() {
            "host" => self.host_percent.map(|pct| SelectedDevice {
                icon: if self.host_ac_powered {
                    "bolt"
                } else {
                    "laptop"
                },
                name: "PC".to_string(),
                percent: pct,
                charging: self.host_ac_powered,
            }),
            "slot_1" => self.wireless_devices.first().map(Self::from_wireless),
            "slot_2" => self.wireless_devices.get(1).map(Self::from_wireless),
            "slot_3" => self.wireless_devices.get(2).map(Self::from_wireless),
            _ => {
                // auto_lowest：優先顯示未充電最低電量無線裝置，否則本機電池
                self.wireless_devices
                    .iter()
                    .min_by_key(|d| (d.charging, d.percent))
                    .map(Self::from_wireless)
                    .or_else(|| {
                        self.host_percent.map(|pct| SelectedDevice {
                            icon: if self.host_ac_powered {
                                "bolt"
                            } else {
                                "laptop"
                            },
                            name: "PC".to_string(),
                            percent: pct,
                            charging: self.host_ac_powered,
                        })
                    })
            }
        }
    }

    fn from_wireless(dev: &WirelessDeviceBattery) -> SelectedDevice {
        SelectedDevice {
            icon: Self::kind_icon(dev.kind),
            name: dev.name.clone(),
            percent: dev.percent,
            charging: dev.charging,
        }
    }

    const fn ring_color(&self, dev: &SelectedDevice) -> SemanticColor {
        if dev.charging {
            SemanticColor::Success
        } else if dev.percent <= self.low_battery_warn {
            SemanticColor::Danger
        } else if dev.percent <= 30 {
            SemanticColor::Warning
        } else {
            SemanticColor::Success
        }
    }
}

impl Widget for DeviceBatteryWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.device-battery"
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
        if let Some(ref bat) = batch.battery {
            if self.host_percent != bat.percent || self.host_ac_powered != bat.ac_powered {
                self.host_percent = bat.percent;
                self.host_ac_powered = bat.ac_powered;
                changed = true;
            }
        }
        if let Some(ref wireless) = batch.wireless_devices {
            if self.wireless_devices != *wireless {
                self.wireless_devices.clone_from(wireless);
                changed = true;
            }
        }
        changed
    }

    fn on_render(&self, _ctx: &FrameContext) -> UiNode {
        if let Some(dev) = self.resolve_target() {
            let color = self.ring_color(&dev);
            let value_text = format!("{}%", dev.percent);
            let label = if dev.charging {
                format!("[bolt] {}", dev.name)
            } else {
                format!("[{}] {}", dev.icon, dev.name)
            };
            UiNode::VStack {
                gap: 4.0,
                padding: 14.0,
                children: vec![UiNode::RingGauge {
                    label,
                    ratio: (f32::from(dev.percent) / 100.0).clamp(0.0, 1.0),
                    value_text,
                    color,
                }],
            }
        } else {
            UiNode::VStack {
                gap: 4.0,
                padding: 14.0,
                children: vec![UiNode::RingGauge {
                    label: "AC".to_string(),
                    ratio: 1.0,
                    value_text: "[bolt]".to_string(),
                    color: SemanticColor::Success,
                }],
            }
        }
    }
}

deskkit_sdk::export_widget!(DeviceBatteryWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{FlatNodeKind, ThemeMode, WidgetSize};

    use super::*;

    #[test]
    fn locks_onto_single_device_by_keyword_or_slot() {
        let mut w = DeviceBatteryWidget::default();
        assert!(w.on_init("device_keyword = MX Master").is_ok());

        let batch = MaskedTelemetryBatch {
            timestamp_ms: 1_000,
            wireless_devices: Some(vec![
                WirelessDeviceBattery {
                    name: "AirPods Pro".to_string(),
                    kind: WirelessDeviceKind::Headset,
                    percent: 12,
                    charging: false,
                    protocol: "BLE".to_string(),
                },
                WirelessDeviceBattery {
                    name: "MX Master 3S".to_string(),
                    kind: WirelessDeviceKind::Mouse,
                    percent: 78,
                    charging: false,
                    protocol: "HID++".to_string(),
                },
            ]),
            ..MaskedTelemetryBatch::default()
        };
        assert!(w.on_telemetry(&batch));

        let ctx = FrameContext::for_size(WidgetSize::Small2x2, ThemeMode::Dark, 1.0);
        let flat = w.on_render(&ctx).to_flat_nodes();
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::RingGauge { label, value_text, .. }
                if label == "[mouse] MX Master 3S" && value_text == "78%"
        )));
    }
}
