//! 官方內建小工具：電池與連接設備電量整合套件（macOS 條列與圖示風格；對照 `Wireless-Device-Battery-Monitor`）。
//!
//! - 整合本機筆電電池健康度與免管理員權限多廠牌無線週邊電量（Bluetooth / `HID++` / Razer / `DualSense` / `SteelSeries` / Corsair / `HyperX` / `XInput`）；
//! - 4×2 / 4×4 採 macOS Batteries 條列＋圓潤裝置圖示呈現，2×2 聚焦最需關注之單環儀表；
//! - 任何未充電裝置低於等於門檻值自動轉為 `SemanticColor::Danger` 紅色警示，絕不虛構數據。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FrameContext, MaskedTelemetryBatch, SemanticColor, UiNode, Widget, WidgetSize,
    WirelessDeviceBattery, WirelessDeviceKind, host_open_uri,
};

/// 低電量紅色警示門檻百分比（未充電且 `<= 15%`）。
pub const WIRELESS_LOW_BATTERY_PCT: u8 = 15;

#[derive(Debug, Clone)]
struct UnifiedDeviceRow {
    icon: &'static str,
    name: String,
    percent: u8,
    charging: bool,
    protocol: String,
}

/// 電池與連接設備電量整合小工具。
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct BatteryWidget {
    has_sample: bool,
    percent: Option<u8>,
    ac_powered: bool,
    battery_saver: bool,
    remaining_secs: Option<u32>,
    designed_capacity_mwh: Option<u32>,
    full_charged_capacity_mwh: Option<u32>,
    health_pct: Option<u8>,
    cycle_count: Option<u32>,
    wireless_devices: Vec<WirelessDeviceBattery>,
    include_host_battery: bool,
    show_wireless: bool,
    show_protocol: bool,
    low_battery_warn: u8,
}

impl Default for BatteryWidget {
    fn default() -> Self {
        Self {
            has_sample: false,
            percent: None,
            ac_powered: false,
            battery_saver: false,
            remaining_secs: None,
            designed_capacity_mwh: None,
            full_charged_capacity_mwh: None,
            health_pct: None,
            cycle_count: None,
            wireless_devices: Vec::new(),
            include_host_battery: true,
            show_wireless: true,
            show_protocol: false,
            low_battery_warn: WIRELESS_LOW_BATTERY_PCT,
        }
    }
}

impl BatteryWidget {
    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "include_host_battery" => {
                        self.include_host_battery = val == "true" || val == "1";
                    }
                    "show_wireless" => self.show_wireless = val == "true" || val == "1",
                    "show_protocol" => self.show_protocol = val == "true" || val == "1",
                    "low_battery_warn" => {
                        if let Ok(parsed) = val.parse::<u8>() {
                            self.low_battery_warn = parsed.clamp(5, 40);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// 依本機電量與充電狀態決定語意顏色。
    #[must_use]
    pub const fn status_color(&self) -> SemanticColor {
        if self.ac_powered {
            SemanticColor::Success
        } else if let Some(pct) = self.percent {
            if pct <= WIRELESS_LOW_BATTERY_PCT {
                SemanticColor::Danger
            } else if pct <= 30 || self.battery_saver {
                SemanticColor::Warning
            } else {
                SemanticColor::Success
            }
        } else {
            SemanticColor::Secondary
        }
    }

    /// 依單一無線週邊電量與充電狀態決定語意顏色（未充電且 `<= 15%` 自動紅警）。
    #[must_use]
    pub const fn wireless_status_color(device: &WirelessDeviceBattery) -> SemanticColor {
        if device.charging {
            SemanticColor::Success
        } else if device.percent <= WIRELESS_LOW_BATTERY_PCT {
            SemanticColor::Danger
        } else if device.percent <= 30 {
            SemanticColor::Warning
        } else {
            SemanticColor::Success
        }
    }

    /// 取得無線週邊類型的圓潤向量圖示名稱。
    #[must_use]
    pub const fn wireless_kind_icon(kind: WirelessDeviceKind) -> &'static str {
        match kind {
            WirelessDeviceKind::Mouse => "mouse",
            WirelessDeviceKind::Keyboard => "keyboard",
            WirelessDeviceKind::Headset => "headset",
            WirelessDeviceKind::Gamepad => "gamepad",
            WirelessDeviceKind::Other => "battery",
        }
    }

    /// 取得無線週邊類型的簡短中文標籤。
    #[must_use]
    pub const fn wireless_kind_label(kind: WirelessDeviceKind) -> &'static str {
        match kind {
            WirelessDeviceKind::Mouse => "滑鼠",
            WirelessDeviceKind::Keyboard => "鍵盤",
            WirelessDeviceKind::Headset => "耳機",
            WirelessDeviceKind::Gamepad => "手把",
            WirelessDeviceKind::Other => "週邊",
        }
    }

    /// 取得最需要關注的無線週邊（優先低電量未充電裝置，否則取最低電量裝置）。
    #[must_use]
    pub fn primary_wireless_device(&self) -> Option<&WirelessDeviceBattery> {
        if !self.show_wireless {
            return None;
        }
        self.wireless_devices
            .iter()
            .filter(|d| !d.charging && d.percent <= self.low_battery_warn)
            .min_by_key(|d| d.percent)
            .or_else(|| {
                self.wireless_devices
                    .iter()
                    .min_by_key(|d| (d.percent, d.charging))
            })
    }

    /// 格式化預估剩餘時間（無硬體數據時誠實標示狀態）。
    #[must_use]
    pub fn format_remaining(&self) -> String {
        if self.percent.is_none() {
            return "無內建電池".to_string();
        }
        if self.ac_powered {
            return if self.percent == Some(100) {
                "已充飽 (AC 供電)".to_string()
            } else {
                "充電中 (AC 供電)".to_string()
            };
        }
        match self.remaining_secs {
            Some(secs) if secs >= 60 => {
                let hours = secs / 3_600;
                let mins = (secs % 3_600) / 60;
                if hours > 0 {
                    format!("剩餘 {hours} 小時 {mins} 分")
                } else {
                    format!("剩餘 {mins} 分鐘")
                }
            }
            _ => "剩餘時間：不可用".to_string(),
        }
    }

    /// 格式化硬體電池健康度摘要（無硬體資訊時誠實標示「不可用」，絕不虛構數值）。
    #[must_use]
    pub fn format_health_summary(&self) -> String {
        if self.percent.is_none() {
            return "健康度：無電池".to_string();
        }
        match (self.health_pct, self.cycle_count) {
            (Some(h), Some(c)) => format!("健康度 {h}%  •  循環 {c} 次"),
            (Some(h), None) => format!("健康度 {h}%  •  循環：不可用"),
            (None, _) => "健康度：不可用".to_string(),
        }
    }

    /// 格式化無線週邊電量數值文字（充電中附加 `[bolt]` 向量閃電前綴）。
    #[must_use]
    pub fn format_wireless_percent(device: &WirelessDeviceBattery) -> String {
        if device.charging {
            format!("[bolt] {}%", device.percent)
        } else {
            format!("{}%", device.percent)
        }
    }

    fn row_color(&self, percent: u8, charging: bool) -> SemanticColor {
        if charging {
            SemanticColor::Success
        } else if percent <= self.low_battery_warn {
            SemanticColor::Danger
        } else if percent <= 30 {
            SemanticColor::Warning
        } else {
            SemanticColor::Success
        }
    }

    fn collect_unified_rows(&self) -> Vec<UnifiedDeviceRow> {
        let mut rows = Vec::with_capacity(self.wireless_devices.len() + 1);
        if self.include_host_battery {
            if let Some(pct) = self.percent {
                rows.push(UnifiedDeviceRow {
                    icon: "laptop",
                    name: "本機".to_string(),
                    percent: pct,
                    charging: self.ac_powered,
                    protocol: if self.ac_powered {
                        "AC".to_string()
                    } else {
                        "Battery".to_string()
                    },
                });
            }
        }
        if self.show_wireless {
            for dev in &self.wireless_devices {
                rows.push(UnifiedDeviceRow {
                    icon: Self::wireless_kind_icon(dev.kind),
                    name: dev.name.clone(),
                    percent: dev.percent,
                    charging: dev.charging,
                    protocol: dev.protocol.clone(),
                });
            }
        }
        rows
    }

    fn format_remaining_compact(&self) -> String {
        if self.percent.is_none() {
            return "AC".to_string();
        }
        if self.ac_powered {
            return "[bolt] AC".to_string();
        }
        match self.remaining_secs {
            Some(secs) if secs >= 60 => {
                let hours = secs / 3_600;
                let mins = (secs % 3_600) / 60;
                if hours > 0 {
                    format!("{hours}h {mins:02}m")
                } else {
                    format!("{mins}m")
                }
            }
            _ => "--".to_string(),
        }
    }

    fn render_small_2x2(&self) -> UiNode {
        if let Some(pct) = self.percent {
            let label = if self.ac_powered {
                "[bolt]"
            } else {
                "[laptop]"
            };
            let badge = self.primary_wireless_device().map_or_else(
                || UiNode::caption(self.format_remaining_compact(), 11.0, true),
                |dev| {
                    let icon = Self::wireless_kind_icon(dev.kind);
                    let is_danger = !dev.charging && dev.percent <= self.low_battery_warn;
                    UiNode::Text {
                        content: format!("[{icon}] {}%", dev.percent),
                        size: 11.0,
                        weight: if is_danger { 600 } else { 500 },
                        color: if is_danger {
                            SemanticColor::Danger
                        } else if dev.charging {
                            SemanticColor::Success
                        } else {
                            SemanticColor::Secondary
                        },
                        tabular_nums: true,
                        ellipsis: true,
                    }
                },
            );
            return UiNode::VStack {
                gap: 4.0,
                padding: 14.0,
                children: vec![
                    UiNode::RingGauge {
                        label: label.to_string(),
                        ratio: (f32::from(pct) / 100.0).clamp(0.0, 1.0),
                        value_text: format!("{pct}%"),
                        color: self.status_color(),
                    },
                    badge,
                ],
            };
        }
        if let Some(dev) = self.primary_wireless_device() {
            let icon = Self::wireless_kind_icon(dev.kind);
            return UiNode::VStack {
                gap: 4.0,
                padding: 14.0,
                children: vec![UiNode::RingGauge {
                    label: format!("[{icon}] {}", dev.name),
                    ratio: (f32::from(dev.percent) / 100.0).clamp(0.0, 1.0),
                    value_text: format!("{}%", dev.percent),
                    color: self.row_color(dev.percent, dev.charging),
                }],
            };
        }
        UiNode::VStack {
            gap: 4.0,
            padding: 14.0,
            children: vec![UiNode::RingGauge {
                label: "AC".to_string(),
                ratio: 1.0,
                value_text: if self.ac_powered || !self.has_sample {
                    "[bolt]".to_string()
                } else {
                    "--".to_string()
                },
                color: if self.ac_powered || !self.has_sample {
                    SemanticColor::Success
                } else {
                    SemanticColor::Secondary
                },
            }],
        }
    }

    #[allow(clippy::too_many_lines)]
    fn render_list_wide(&self, size: WidgetSize) -> UiNode {
        let rows = self.collect_unified_rows();
        let max_items = match size {
            WidgetSize::Small2x2 | WidgetSize::Medium4x2 => 3,
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => 7,
        };

        if rows.is_empty() {
            return UiNode::VStack {
                gap: 8.0,
                padding: 16.0,
                children: vec![
                    UiNode::HStack {
                        gap: 8.0,
                        padding: 0.0,
                        children: vec![
                            UiNode::Text {
                                content: "[devices] 0".to_string(),
                                size: 12.0,
                                weight: 600,
                                color: SemanticColor::Success,
                                tabular_nums: true,
                                ellipsis: true,
                            },
                            UiNode::Spacer,
                            UiNode::Text {
                                content: "[bolt] AC".to_string(),
                                size: 11.5,
                                weight: 600,
                                color: SemanticColor::Success,
                                tabular_nums: false,
                                ellipsis: true,
                            },
                        ],
                    },
                    UiNode::Spacer,
                    UiNode::HStack {
                        gap: 10.0,
                        padding: 0.0,
                        children: vec![
                            UiNode::Image {
                                asset_id: "icon:mouse:secondary".to_string(),
                                corner_radius: 8.0,
                            },
                            UiNode::Image {
                                asset_id: "icon:keyboard:secondary".to_string(),
                                corner_radius: 8.0,
                            },
                            UiNode::Image {
                                asset_id: "icon:headset:secondary".to_string(),
                                corner_radius: 8.0,
                            },
                            UiNode::Image {
                                asset_id: "icon:gamepad:secondary".to_string(),
                                corner_radius: 8.0,
                            },
                        ],
                    },
                    UiNode::Spacer,
                ],
            };
        }

        let low_count = rows
            .iter()
            .filter(|r| !r.charging && r.percent <= self.low_battery_warn)
            .count();

        let mut header_items = vec![UiNode::Text {
            content: format!("[devices] {}", rows.len()),
            size: 12.0,
            weight: 600,
            color: SemanticColor::Success,
            tabular_nums: true,
            ellipsis: true,
        }];
        if low_count > 0 {
            header_items.push(UiNode::Spacer);
            header_items.push(UiNode::Text {
                content: format!("[battery] {low_count}!"),
                size: 11.0,
                weight: 600,
                color: SemanticColor::Danger,
                tabular_nums: true,
                ellipsis: true,
            });
        } else if self.ac_powered && self.percent.is_none() {
            header_items.push(UiNode::Spacer);
            header_items.push(UiNode::Text {
                content: "[bolt] AC".to_string(),
                size: 11.0,
                weight: 600,
                color: SemanticColor::Secondary,
                tabular_nums: false,
                ellipsis: true,
            });
        }

        let mut children = Vec::with_capacity(max_items + 2);
        children.push(UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: header_items,
        });

        for dev in rows.iter().take(max_items) {
            let label = if self.show_protocol {
                format!("[{}] {}  {}", dev.icon, dev.name, dev.protocol)
            } else {
                format!("[{}] {}", dev.icon, dev.name)
            };
            let value_text = if dev.charging {
                format!("[bolt] {}%", dev.percent)
            } else {
                format!("{}%", dev.percent)
            };
            children.push(UiNode::ProgressBar {
                label,
                ratio: (f32::from(dev.percent) / 100.0).clamp(0.0, 1.0),
                value_text,
                color: self.row_color(dev.percent, dev.charging),
            });
        }

        UiNode::VStack {
            gap: 6.0,
            padding: 15.0,
            children,
        }
    }
}

impl Widget for BatteryWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.battery"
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
        if action_id == "copy_report" {
            let _ = host_open_uri("deskkit-action://devices/copy-report");
        }
        false
    }

    fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let mut changed = false;

        if let Some(ref bat) = batch.battery {
            let prev_min = self.remaining_secs.map(|s| s / 60);
            let next_min = bat.remaining_secs.map(|s| s / 60);

            if !self.has_sample
                || self.percent != bat.percent
                || self.ac_powered != bat.ac_powered
                || self.battery_saver != bat.battery_saver
                || prev_min != next_min
                || self.health_pct != bat.health_pct
                || self.cycle_count != bat.cycle_count
            {
                changed = true;
            }

            self.has_sample = true;
            self.percent = bat.percent;
            self.ac_powered = bat.ac_powered;
            self.battery_saver = bat.battery_saver;
            self.remaining_secs = bat.remaining_secs;
            self.designed_capacity_mwh = bat.designed_capacity_mwh;
            self.full_charged_capacity_mwh = bat.full_charged_capacity_mwh;
            self.health_pct = bat.health_pct;
            self.cycle_count = bat.cycle_count;
        }

        if let Some(ref wireless) = batch.wireless_devices {
            if self.wireless_devices != *wireless {
                self.wireless_devices.clone_from(wireless);
                changed = true;
            }
        }

        changed
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small_2x2(),
            WidgetSize::Medium4x2 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                self.render_list_wide(ctx.size)
            }
        }
    }
}

deskkit_sdk::export_widget!(BatteryWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{BatterySnapshot, FlatNodeKind, ThemeMode};

    use super::*;

    #[test]
    fn renders_unified_macos_battery_list_and_alerts() {
        let mut widget = BatteryWidget::default();
        assert!(widget.on_init("low_battery_warn = 15").is_ok());

        let batch = MaskedTelemetryBatch {
            timestamp_ms: 4_000,
            battery: Some(BatterySnapshot {
                percent: Some(90),
                ac_powered: false,
                ..BatterySnapshot::default()
            }),
            wireless_devices: Some(vec![
                WirelessDeviceBattery {
                    name: "G Pro Superlight".to_string(),
                    kind: WirelessDeviceKind::Mouse,
                    percent: 12,
                    charging: false,
                    protocol: "HID++".to_string(),
                },
                WirelessDeviceBattery {
                    name: "WH-1000XM5".to_string(),
                    kind: WirelessDeviceKind::Headset,
                    percent: 15,
                    charging: true,
                    protocol: "Bluetooth".to_string(),
                },
            ]),
            ..MaskedTelemetryBatch::default()
        };

        assert!(widget.on_telemetry(&batch));
        assert!(!widget.on_telemetry(&batch));

        // 4x2 macOS 條列：本機 + 滑鼠紅警 + 耳機充電綠閃電
        let wide_ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let wide_nodes = widget.on_render(&wide_ctx).to_flat_nodes();
        assert!(wide_nodes.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::ProgressBar { label, value_text, color, .. }
                if label == "[mouse] G Pro Superlight"
                    && value_text == "12%"
                    && *color == SemanticColor::Danger
        )));
        assert!(wide_nodes.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::ProgressBar { label, value_text, color, .. }
                if label == "[headset] WH-1000XM5"
                    && value_text == "[bolt] 15%"
                    && *color == SemanticColor::Success
        )));
    }
}
