//! 官方內建小工具：單一設備單格電量卡片（Apple Watch / macOS 2×2 單環聚焦設計）。
//!
//! 專注於呈現單一無線週邊（滑鼠、鍵盤、耳機、遊戲手把）或本機筆電電量：卡片左上固定為「裝置圖示 + 名稱」，
//! 支援依關鍵字鎖定、槽位選擇或自動追蹤最低電量裝置。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FrameContext, MaskedTelemetryBatch, SemanticColor, UiNode, Widget, WidgetSize,
    WirelessDeviceBattery, WirelessDeviceKind,
};

#[derive(Debug, Clone)]
struct SelectedDevice {
    icon: &'static str,
    name: String,
    percent: u8,
    charging: bool,
    protocol: String,
}

/// 單一設備單格 (2×2 / 4×2) 電量顯示小工具。
#[derive(Debug)]
pub struct DeviceBatteryWidget {
    host_percent: Option<u8>,
    host_ac_powered: bool,
    wireless_devices: Vec<WirelessDeviceBattery>,
    target_mode: String,
    device_keyword: String,
    low_battery_warn: u8,
    horizontal_bar: bool,
    /// 是否顯示連線協定名稱（BLE、`HID++` 等）；預設隱藏，與電池總覽小工具的 `show_protocol` 同鍵
    show_protocol: bool,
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
            horizontal_bar: false,
            show_protocol: false,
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
                    "display_style" => {
                        self.horizontal_bar = val == "horizontal_bar";
                    }
                    "show_protocol" => self.show_protocol = val == "true" || val == "1",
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
                    protocol: dev.protocol.clone(),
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
                protocol: if self.host_ac_powered {
                    "AC 供電".to_string()
                } else {
                    "內建電池".to_string()
                },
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
                            protocol: if self.host_ac_powered {
                                "AC 供電".to_string()
                            } else {
                                "內建電池".to_string()
                            },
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
            protocol: dev.protocol.clone(),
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

    #[allow(clippy::too_many_lines)]
    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let Some(dev) = self.resolve_target() else {
            // 尚無可追蹤裝置：僅保留淡色空環與電池圖示
            return UiNode::VStack {
                gap: 0.0,
                padding: 16.0,
                children: vec![UiNode::RingGauge {
                    label: String::new(),
                    ratio: 0.0,
                    value_text: "[battery]".to_string(),
                    color: SemanticColor::Secondary,
                }],
            };
        };
        let color = self.ring_color(&dev);
        let ratio = (f32::from(dev.percent) / 100.0).clamp(0.0, 1.0);
        let value_text = format!("{}%", dev.percent);
        // 標題一律為「裝置圖示 + 名稱」，跨尺寸一致
        let title = UiNode::Text {
            content: format!("[{}] {}", dev.icon, dev.name),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        };
        let status = if dev.charging {
            "充電中"
        } else if dev.percent <= self.low_battery_warn {
            "電量偏低"
        } else {
            "電量正常"
        };
        if !matches!(ctx.size, WidgetSize::Medium4x2) {
            // 2×2：左上裝置名稱 + 其下單一大圓環
            return UiNode::VStack {
                gap: 6.0,
                padding: 16.0,
                children: vec![
                    title,
                    UiNode::RingGauge {
                        label: String::new(),
                        ratio,
                        value_text,
                        color,
                    },
                ],
            };
        }

        if self.horizontal_bar {
            // 4×2 橫式詳情：大數字為焦點，進度條與連線資訊貼底
            return UiNode::VStack {
                gap: 0.0,
                padding: 16.0,
                children: vec![
                    UiNode::HStack {
                        gap: 8.0,
                        padding: 0.0,
                        children: if self.show_protocol {
                            vec![
                                title,
                                UiNode::Spacer,
                                UiNode::caption(dev.protocol, 11.0, false),
                            ]
                        } else {
                            vec![title, UiNode::Spacer]
                        },
                    },
                    UiNode::Text {
                        content: value_text,
                        size: 38.0,
                        weight: 500,
                        color: SemanticColor::Primary,
                        tabular_nums: true,
                        ellipsis: false,
                    },
                    UiNode::Spacer,
                    UiNode::ProgressBar {
                        label: status.to_string(),
                        ratio,
                        value_text: String::new(),
                        color,
                    },
                ],
            };
        }

        // 4×2 圓環（與電池總覽小工具的單一裝置版面一致）：左側圓環內放百分比數字；
        // 右欄佔滿剩餘寬度、整組垂直置中：標題（裝置名稱純文字）、13 DIP 狀態行
        // （充電中帶閃電圖示；連線協定預設隱藏，開啟 `show_protocol` 才接在狀態之後），
        // 其下一條全寬電量條（顏色與圓環同一門檻），把右欄的寬度用滿
        let mut status_row = vec![UiNode::Text {
            content: if dev.charging {
                format!("[bolt] {status}")
            } else {
                status.to_string()
            },
            size: 13.0,
            weight: 500,
            color,
            tabular_nums: false,
            ellipsis: false,
        }];
        if self.show_protocol && !dev.protocol.is_empty() {
            status_row.push(UiNode::caption(format!("· {}", dev.protocol), 13.0, false));
        }
        status_row.push(UiNode::Spacer);
        UiNode::HStack {
            gap: 16.0,
            padding: 16.0,
            children: vec![
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![UiNode::RingGauge {
                        label: String::new(),
                        ratio,
                        value_text,
                        color,
                    }],
                },
                UiNode::VStack {
                    gap: 4.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::Spacer,
                        UiNode::Text {
                            content: dev.name.clone(),
                            size: 13.0,
                            weight: 600,
                            color: SemanticColor::Primary,
                            tabular_nums: false,
                            ellipsis: true,
                        },
                        UiNode::HStack {
                            gap: 6.0,
                            padding: 0.0,
                            children: status_row,
                        },
                        UiNode::ProgressBar {
                            label: String::new(),
                            ratio,
                            value_text: String::new(),
                            color,
                        },
                        UiNode::Spacer,
                    ],
                },
            ],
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
            FlatNodeKind::Text { content, .. } if content == "[mouse] MX Master 3S"
        )));
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::RingGauge { value_text, .. } if value_text == "78%"
        )));

        // 4x2：圓環內為百分比；右欄垂直置中一組：13 DIP 標題（裝置名）、13 DIP 狀態行與全寬電量條
        let wide = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let texts_of = |w: &DeviceBatteryWidget| -> Vec<(String, f32, u16)> {
            w.on_render(&wide)
                .to_flat_nodes()
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::Text {
                        content,
                        size,
                        weight,
                        ..
                    } => Some((content.clone(), *size, *weight)),
                    _ => None,
                })
                .collect()
        };
        // 協定名稱預設隱藏
        assert_eq!(
            texts_of(&w),
            vec![
                ("MX Master 3S".to_string(), 13.0, 600),
                ("電量正常".to_string(), 13.0, 500)
            ]
        );
        let wide_flat = w.on_render(&wide).to_flat_nodes();
        assert!(wide_flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::RingGauge { value_text, .. } if value_text == "78%"
        )));
        // 右欄底部的電量條：純橫條（不重複百分比文字），比例與顏色和圓環一致
        assert!(wide_flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::ProgressBar { label, value_text, ratio, color }
                if label.is_empty()
                    && value_text.is_empty()
                    && (*ratio - 0.78).abs() < 0.001
                    && *color == SemanticColor::Success
        )));
        let spacers = wide_flat
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::Spacer))
            .count();
        assert_eq!(spacers, 3);
        // 兩種 4x2 樣式預設都不出現協定；明確開啟 show_protocol 才顯示
        assert!(
            w.on_config_changed("display_style = horizontal_bar")
                .is_ok()
        );
        assert!(!texts_of(&w).iter().any(|(t, ..)| t.contains("HID++")));
        assert!(
            w.on_config_changed(
                "display_style = ring
show_protocol = true"
            )
            .is_ok()
        );
        assert!(texts_of(&w).iter().any(|(t, ..)| t == "· HID++"));
    }
}
