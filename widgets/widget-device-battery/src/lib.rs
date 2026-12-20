//! 官方內建小工具：單一設備單格電量卡片（Apple Watch / macOS 2×2 單環聚焦設計）。
//!
//! 專注於呈現單一無線週邊（滑鼠、鍵盤、耳機、遊戲手把）或本機筆電電量：卡片左上固定為裝置名稱（純文字標題），
//! 支援依關鍵字鎖定、槽位選擇或自動追蹤最低電量裝置；找不到任何可追蹤裝置時顯示文字空狀態。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FrameContext, MaskedTelemetryBatch, SemanticColor, UiNode, Widget, WidgetSize,
    WirelessDeviceBattery,
};

/// 找不到任何可追蹤裝置時的卡片標題。
const EMPTY_TITLE: &str = "裝置電量";

/// 空狀態的次要色電池圖示（Quiet Glass：`:plain` 單色圖示、無彩色底板，置中於說明上方）。
const EMPTY_ICON: &str = "icon:battery:secondary:plain@32";

/// 空狀態圖示方框的圓角 (DIP)：`:plain` 圖示無底板，與 widget-battery 一致設 0.0。
const EMPTY_ICON_RADIUS: f32 = 0.0;

/// 沒有可顯示裝置的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
enum EmptyReason {
    /// 沒有指定裝置（自動追蹤）且本機沒有電池、也沒有任何無線裝置
    NotChosen,
    /// 已指定裝置（關鍵字或槽位）但找不到；內容為卡面上的裝置稱呼
    NotFound(String),
    /// 指定追蹤本機電池，但這台電腦沒有內建電池
    NoHostBattery,
}

#[derive(Debug, Clone)]
struct SelectedDevice {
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

    fn resolve_target(&self) -> Option<SelectedDevice> {
        // 1. 若使用者設定關鍵字，優先顯示符合的無線裝置（設定說明：「優先顯示那部裝置；
        //    留空時依上方的選擇」）；找不到時依目標模式挑選，全部落空才顯示「找不到」空狀態
        let kw = self.device_keyword.trim().to_ascii_lowercase();
        if !kw.is_empty() {
            if let Some(dev) = self
                .wireless_devices
                .iter()
                .find(|d| d.name.to_ascii_lowercase().contains(&kw))
            {
                return Some(Self::from_wireless(dev));
            }
        }

        // 2. 依目標模式挑選單一設備
        match self.target_mode.as_str() {
            "host" => self.host_percent.map(|pct| SelectedDevice {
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
            name: dev.name.clone(),
            percent: dev.percent,
            charging: dev.charging,
            protocol: dev.protocol.clone(),
        }
    }

    /// 水平置中的單行文字（左右彈性間隔夾住文字）。
    fn centered(text: UiNode) -> UiNode {
        UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::Spacer, text, UiNode::Spacer],
        }
    }

    /// 沒有可顯示裝置的原因（決定空狀態的文案）。
    fn empty_reason(&self) -> EmptyReason {
        let keyword = self.device_keyword.trim();
        if !keyword.is_empty() {
            return EmptyReason::NotFound(keyword.to_string());
        }
        match self.target_mode.as_str() {
            "host" => EmptyReason::NoHostBattery,
            "slot_1" => EmptyReason::NotFound("第 1 台裝置".to_string()),
            "slot_2" => EmptyReason::NotFound("第 2 台裝置".to_string()),
            "slot_3" => EmptyReason::NotFound("第 3 台裝置".to_string()),
            _ => EmptyReason::NotChosen,
        }
    }

    /// 空狀態的（主文字, 次要說明各行）。2×2 寬度只有約 128 DIP，較長的說明拆成兩行，不被截斷。
    fn empty_message(reason: &EmptyReason, size: WidgetSize) -> (String, Vec<&'static str>) {
        let compact = !matches!(size, WidgetSize::Medium4x2);
        match reason {
            EmptyReason::NotChosen => (
                "尚未選擇裝置".to_string(),
                if compact {
                    vec!["可在設定中選擇", "要追蹤的藍牙裝置"]
                } else {
                    vec!["可在設定中選擇要追蹤的藍牙裝置"]
                },
            ),
            EmptyReason::NotFound(name) => (format!("找不到 {name}"), vec!["確認裝置已開機並連線"]),
            EmptyReason::NoHostBattery => {
                ("未偵測到電池".to_string(), vec!["這台電腦沒有內建電池"])
            }
        }
    }

    /// 沒有可顯示的裝置時的空狀態：標題照常，其下剩餘區域置中顯示次要色電池圖示、
    /// 主文字（13 DIP / 600）與次要色說明（見 [`Self::empty_message`]）。
    fn empty_state(&self, size: WidgetSize) -> UiNode {
        let (headline, details) = Self::empty_message(&self.empty_reason(), size);
        let mut children = vec![
            UiNode::Text {
                content: EMPTY_TITLE.to_string(),
                size: 13.0,
                weight: 600,
                color: SemanticColor::Secondary,
                tabular_nums: false,
                ellipsis: true,
            },
            UiNode::Spacer,
            Self::centered(UiNode::Image {
                asset_id: EMPTY_ICON.to_string(),
                corner_radius: EMPTY_ICON_RADIUS,
            }),
            Self::centered(UiNode::Text {
                content: headline,
                size: 13.0,
                weight: 600,
                color: SemanticColor::Primary,
                tabular_nums: false,
                ellipsis: true,
            }),
        ];
        let wide = matches!(size, WidgetSize::Medium4x2);
        // 說明各行之間不另加列距；外包一層橫列，說明只佔內容高度、不參與剩餘高度分配
        // （剩餘高度全部留給上下兩個彈性間隔，整組維持垂直置中）
        children.push(UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: details
                    .into_iter()
                    .map(|line| {
                        Self::centered(UiNode::caption(line, if wide { 12.0 } else { 11.0 }, false))
                    })
                    .collect(),
            }],
        });
        children.push(UiNode::Spacer);
        UiNode::VStack {
            // 2×2 高度只有 128 DIP：列距收為 4 DIP，兩行說明也放得下
            gap: if wide { 6.0 } else { 4.0 },
            padding: 16.0,
            children,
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
            return self.empty_state(ctx.size);
        };
        let color = self.ring_color(&dev);
        let ratio = (f32::from(dev.percent) / 100.0).clamp(0.0, 1.0);
        let value_text = format!("{}%", dev.percent);
        // 標題一律為裝置名稱純文字（不帶圖示），跨尺寸一致
        let title = UiNode::Text {
            content: dev.name.clone(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Secondary,
            tabular_nums: false,
            ellipsis: true,
        };
        // Quiet Glass §7 資訊減法：正常狀態已由電量條／圓環的顏色表達，不再重複「電量正常」字樣；
        // 只有顏色無法完整表達的狀態（充電中、電量偏低）才留下文字。
        let status = if dev.charging {
            "充電中"
        } else if dev.percent <= self.low_battery_warn {
            "電量偏低"
        } else {
            ""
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
                        size: 36.0,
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
        // （充電中帶閃電圖示；正常狀態不顯示字樣，見 [`Self::on_render`] 的 status；
        // 連線協定預設隱藏，開啟 `show_protocol` 才接在狀態之後），
        // 其下一條全寬電量條（顏色與圓環同一門檻），把右欄的寬度用滿
        let mut status_row = Vec::new();
        if !status.is_empty() {
            status_row.push(UiNode::Text {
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
            });
        }
        if self.show_protocol && !dev.protocol.is_empty() {
            status_row.push(UiNode::caption(format!("· {}", dev.protocol), 13.0, false));
        }
        status_row.push(UiNode::Spacer);
        let mut right_column = vec![
            UiNode::Spacer,
            UiNode::Text {
                content: dev.name.clone(),
                size: 13.0,
                weight: 600,
                // Quiet Glass §3.1：裝置名稱屬次要色
                color: SemanticColor::Secondary,
                tabular_nums: false,
                ellipsis: true,
            },
        ];
        // 正常狀態沒有狀態文字時不掛空的 HStack：只含 Spacer 的 HStack 高度為零，
        // 但行內兩個 4 DIP 間距仍會保留，名稱與電量條之間會多出約 8 DIP 死空間。
        if status_row.iter().any(|n| !matches!(n, UiNode::Spacer)) {
            right_column.push(UiNode::HStack {
                gap: 6.0,
                padding: 0.0,
                children: status_row,
            });
        }
        right_column.push(UiNode::ProgressBar {
            label: String::new(),
            ratio,
            value_text: String::new(),
            color,
        });
        right_column.push(UiNode::Spacer);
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
                    children: right_column,
                },
            ],
        }
    }
}

deskkit_sdk::export_widget!(DeviceBatteryWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{FlatNodeKind, ThemeMode, WidgetSize, WirelessDeviceKind};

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
            FlatNodeKind::Text { content, .. } if content == "MX Master 3S"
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
        // 協定名稱預設隱藏；正常狀態不顯示冗餘字樣（Quiet Glass §7）
        assert_eq!(texts_of(&w), vec![("MX Master 3S".to_string(), 13.0, 600)]);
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
        // 正常狀態沒有狀態行（只含 Spacer 的空 HStack 不掛載），右欄只剩上下置中的兩顆。
        assert_eq!(spacers, 2);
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

    /// 空狀態卡面的文字：`(內容, 字級, 語意色)`，依序排列。
    fn empty_texts(w: &DeviceBatteryWidget, size: WidgetSize) -> Vec<(String, f32, SemanticColor)> {
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        let flat = w.on_render(&ctx).to_flat_nodes();
        // 以電池圖示（而非「—」）表示沒有資料
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Image { asset_id, .. } if asset_id == EMPTY_ICON
        )));
        flat.iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Text {
                    content,
                    size,
                    color,
                    ..
                } => Some((content.clone(), *size, *color)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn empty_state_without_a_chosen_device_points_to_settings() {
        let w = DeviceBatteryWidget::default();
        let primary = SemanticColor::Primary;
        let secondary = SemanticColor::Secondary;
        // 2×2：說明拆成兩行，不被截斷
        let tertiary = SemanticColor::Tertiary;
        assert_eq!(
            empty_texts(&w, WidgetSize::Small2x2),
            vec![
                (EMPTY_TITLE.to_string(), 13.0, secondary),
                ("尚未選擇裝置".to_string(), 13.0, primary),
                ("可在設定中選擇".to_string(), 11.0, tertiary),
                ("要追蹤的藍牙裝置".to_string(), 11.0, tertiary),
            ]
        );
        assert_eq!(
            empty_texts(&w, WidgetSize::Medium4x2),
            vec![
                (EMPTY_TITLE.to_string(), 13.0, secondary),
                ("尚未選擇裝置".to_string(), 13.0, primary),
                ("可在設定中選擇要追蹤的藍牙裝置".to_string(), 12.0, tertiary),
            ]
        );
    }

    #[test]
    fn empty_state_names_the_specified_device_that_was_not_found() {
        // 以關鍵字指定、本機沒有電池也沒有任何無線裝置
        let mut w = DeviceBatteryWidget::default();
        assert!(w.on_init("device_keyword =  AirPods ").is_ok());
        for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
            let texts = empty_texts(&w, size);
            assert_eq!(texts[1].0, "找不到 AirPods", "{size:?}");
            assert_eq!(texts[2].0, "確認裝置已開機並連線", "{size:?}");
            assert_eq!(texts[2].2, SemanticColor::Tertiary);
            assert_eq!(texts.len(), 3);
        }
        // 以槽位指定但該槽位沒有裝置
        let mut slot = DeviceBatteryWidget::default();
        assert!(slot.on_init("target_mode = slot_2").is_ok());
        assert_eq!(
            empty_texts(&slot, WidgetSize::Medium4x2)[1].0,
            "找不到 第 2 台裝置"
        );
        // 指定本機電池但這台電腦沒有電池
        let mut host = DeviceBatteryWidget::default();
        assert!(host.on_init("target_mode = host").is_ok());
        let texts = empty_texts(&host, WidgetSize::Small2x2);
        assert_eq!(texts[1].0, "未偵測到電池");
        assert_eq!(texts[2].0, "這台電腦沒有內建電池");
        // 所有尺寸、所有原因的文字都不小於 11 DIP
        for widget in [&w, &slot, &host] {
            for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
                assert!(empty_texts(widget, size).iter().all(|(_, s, _)| *s >= 11.0));
            }
        }
    }

    /// 關鍵字找不到但有其他裝置時，依目標模式改顯示其他裝置（設定說明為「優先顯示」）。
    #[test]
    fn keyword_miss_falls_back_to_target_mode_when_other_devices_exist() {
        let mut w = DeviceBatteryWidget::default();
        assert!(w.on_init("device_keyword = AirPods").is_ok());
        assert!(w.on_telemetry(&MaskedTelemetryBatch {
            wireless_devices: Some(vec![WirelessDeviceBattery {
                name: "MX Master 3S".to_string(),
                kind: WirelessDeviceKind::Mouse,
                percent: 78,
                charging: false,
                protocol: "HID++".to_string(),
            }]),
            ..MaskedTelemetryBatch::default()
        }));
        assert_eq!(
            w.resolve_target().map(|d| d.name),
            Some("MX Master 3S".to_string())
        );
    }
}
