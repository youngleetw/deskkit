//! 官方內建小工具：電池與連接設備電量整合套件（macOS 條列與圖示風格；對照 `Wireless-Device-Battery-Monitor`）。
//!
//! - 整合本機筆電電池健康度與免管理員權限多廠牌無線週邊電量（Bluetooth / `HID++` / Razer / `DualSense` / `SteelSeries` / Corsair / `HyperX` / `XInput`）；
//! - 每個尺寸左上角都有標題「電池」；2×2 最多兩台（電量最低者優先）各佔一列：狀態色圓形圖示 + 百分比與完整寬度的裝置名稱、
//!   4×2 為條列（四台以上分兩欄，或一列圓環）、4×4 為圓環網格、6×4 三台以內排成一列放大的圓環（四台以上才換兩列），名稱後接狀態；
//!   連線協定名稱（BLE、`HID++` 等）預設不顯示，僅在 `show_protocol` 開啟時附加；
//!   有幾台裝置就畫幾個圓環，只有完全沒有裝置時才以帶圖示的淡色圓環示意；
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BatteryStyle {
    Bars,
    Rings,
    Compact,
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
    style: BatteryStyle,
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
            style: BatteryStyle::Bars,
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
                    "display_style" => {
                        self.style = match val {
                            "rings" => BatteryStyle::Rings,
                            "compact" => BatteryStyle::Compact,
                            _ => BatteryStyle::Bars,
                        };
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

    /// 裝置明細短句：本機顯示剩餘時間／供電狀態，無線週邊顯示充電／低電量狀態；
    /// 連線協定只在 `show_protocol` 開啟時附加於前（預設不顯示）。沒有可說明的內容時為空字串。
    fn detail_text(&self, dev: &UnifiedDeviceRow) -> String {
        if dev.icon == "laptop" {
            return self.format_remaining();
        }
        let mut parts: Vec<&str> = Vec::with_capacity(2);
        if self.show_protocol && !dev.protocol.is_empty() {
            parts.push(dev.protocol.as_str());
        }
        if dev.charging {
            parts.push("充電中");
        } else if dev.percent <= self.low_battery_warn {
            parts.push("電量偏低");
        }
        parts.join("  ·  ")
    }

    /// 「圖示 名稱」標籤，明細不為空時以「  ·  」接在名稱之後。
    fn name_with_detail(&self, icon: &str, dev: &UnifiedDeviceRow) -> String {
        let detail = self.detail_text(dev);
        if detail.is_empty() {
            format!("[{icon}] {}", dev.name)
        } else {
            format!("[{icon}] {}  ·  {detail}", dev.name)
        }
    }

    /// 迷你圓環：圓心放裝置圖示、圓環下方只顯示百分比（對照 Apple 電池小工具的小尺寸圓環）。
    fn mini_ring(&self, dev: &UnifiedDeviceRow) -> UiNode {
        // 充電中以百分比前的閃電小圖示標示，不加文字，各圓環的標籤長度才會一致。
        // 未充電的裝置同樣帶一個電池小圖示：引擎對「有圖示」與「純文字」標籤的垂直位置不同，
        // 全部採用同一種形式，同一排圓環的百分比基線才會對齊。
        let marker = if dev.charging { "bolt" } else { "battery" };
        UiNode::RingGauge {
            label: format!("[{marker}] {}%", dev.percent),
            ratio: (f32::from(dev.percent) / 100.0).clamp(0.0, 1.0),
            value_text: format!("[{}]", dev.icon),
            color: self.row_color(dev.percent, dev.charging),
        }
    }

    /// 完整圓環：圓心顯示百分比、圓環下方為「圖示 + 裝置名稱」（充電中改以閃電圖示標示）。
    fn full_ring(&self, dev: &UnifiedDeviceRow) -> UiNode {
        UiNode::RingGauge {
            label: if dev.charging {
                format!("[bolt] {}", dev.name)
            } else {
                format!("[{}] {}", dev.icon, dev.name)
            },
            ratio: (f32::from(dev.percent) / 100.0).clamp(0.0, 1.0),
            value_text: format!("{}%", dev.percent),
            color: self.row_color(dev.percent, dev.charging),
        }
    }

    /// 示意圓環：淡色軌道加裝置圖示（只用於完全沒有裝置的空狀態）。
    fn empty_ring(icon: &str) -> UiNode {
        UiNode::RingGauge {
            label: " ".to_string(),
            ratio: 0.0,
            value_text: format!("[{icon}]"),
            color: SemanticColor::Secondary,
        }
    }

    /// 卡片標題「電池」：13 DIP、字重 600、主色純文字，位於左上角。
    fn title() -> UiNode {
        UiNode::Text {
            content: "電池".to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 帶標題的卡面：標題在左上，其下依序排入 `body`。
    fn titled_card(gap: f32, body: Vec<UiNode>) -> UiNode {
        let mut children = Vec::with_capacity(body.len() + 1);
        children.push(Self::title());
        children.extend(body);
        UiNode::VStack {
            gap,
            padding: 16.0,
            children,
        }
    }

    /// 標題下依 `columns` 分列排成等高的圓環網格卡面。
    ///
    /// 以「直欄內多個橫列」組成（每列圓環等寬、各列均分高度）；末列不足時不補空環，
    /// 剩下的圓環自動置中。
    fn ring_card(rings: Vec<UiNode>, columns: usize, gap: f32) -> UiNode {
        Self::titled_card(gap, Self::ring_rows(rings, columns, gap))
    }

    fn ring_rows(rings: Vec<UiNode>, columns: usize, gap: f32) -> Vec<UiNode> {
        let columns = columns.max(1);
        let mut rows = Vec::with_capacity(rings.len().div_ceil(columns));
        let mut current = Vec::with_capacity(columns);
        for ring in rings {
            current.push(ring);
            if current.len() == columns {
                rows.push(UiNode::HStack {
                    gap,
                    padding: 0.0,
                    children: std::mem::take(&mut current),
                });
            }
        }
        if !current.is_empty() {
            rows.push(UiNode::HStack {
                gap,
                padding: 0.0,
                children: current,
            });
        }
        rows
    }

    /// 尚未偵測到任何裝置時的空狀態：帶裝置圖示的淡色空位圓環
    /// （2×2 扣掉標題後只容得下一個，其餘尺寸四個）。
    fn render_empty(size: WidgetSize) -> UiNode {
        let rings = ["laptop", "mouse", "keyboard", "headset"]
            .into_iter()
            .map(Self::empty_ring)
            .collect();
        match size {
            WidgetSize::Small2x2 => Self::ring_card(vec![Self::empty_ring("battery")], 1, 4.0),
            WidgetSize::Large4x4 => Self::ring_card(rings, 2, 8.0),
            WidgetSize::Medium4x2 | WidgetSize::XLarge6x4 => Self::ring_card(rings, 4, 8.0),
        }
    }

    fn detail_bar(&self, dev: &UnifiedDeviceRow, with_detail: bool) -> UiNode {
        let label = if with_detail {
            self.name_with_detail(dev.icon, dev)
        } else {
            format!("[{}] {}", dev.icon, dev.name)
        };
        UiNode::ProgressBar {
            label,
            ratio: (f32::from(dev.percent) / 100.0).clamp(0.0, 1.0),
            value_text: if dev.charging {
                format!("[bolt] {}%", dev.percent)
            } else {
                format!("{}%", dev.percent)
            },
            color: self.row_color(dev.percent, dev.charging),
        }
    }

    /// 6×4 的圓環：圓心顯示百分比，圓環下方一行「圖示 名稱 · 狀態」
    /// （`show_protocol` 開啟時為「圖示 名稱 · 協定 · 狀態」）。
    ///
    /// 狀態直接接在名稱後面：名稱只出現一次，補充資訊緊貼著它所屬的圓環，
    /// 不需要另外一份清單，圓環列也就能用掉整張卡片的高度。
    fn detailed_ring(&self, dev: &UnifiedDeviceRow) -> UiNode {
        let marker = if dev.charging { "bolt" } else { dev.icon };
        UiNode::RingGauge {
            label: self.name_with_detail(marker, dev),
            ratio: (f32::from(dev.percent) / 100.0).clamp(0.0, 1.0),
            value_text: format!("{}%", dev.percent),
            color: self.row_color(dev.percent, dev.charging),
        }
    }

    /// 2×2 的單台橫列：左側 32 DIP 狀態色圓形圖示，右側 15 DIP 百分比與一行裝置名稱。
    ///
    /// 圖示只佔 32 DIP、與文字間距 6 DIP，名稱可用掉右側其餘寬度（約 90 DIP，「Keychron K3 Pro」這類常見長度完整顯示），過長才由引擎以「…」省略。
    /// 狀態不以文字取代名稱：低電量由圖示轉紅表達，充電中在百分比後加綠色閃電圖示。
    fn compact_row(&self, dev: &UnifiedDeviceRow) -> UiNode {
        let tone = match self.row_color(dev.percent, dev.charging) {
            SemanticColor::Danger => "danger",
            SemanticColor::Warning => "warning",
            _ => "success",
        };
        let mut percent_row = vec![UiNode::Text {
            content: format!("{}%", dev.percent),
            size: 15.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: true,
            ellipsis: false,
        }];
        if dev.charging {
            percent_row.push(UiNode::Text {
                content: "[bolt]".to_string(),
                size: 12.0,
                weight: 600,
                color: SemanticColor::Success,
                tabular_nums: false,
                ellipsis: false,
            });
        }
        percent_row.push(UiNode::Spacer);
        UiNode::HStack {
            gap: 6.0,
            padding: 0.0,
            children: vec![
                UiNode::Image {
                    asset_id: format!("icon:{}:{tone}@{COMPACT_ICON_DIP}", dev.icon),
                    corner_radius: 16.0,
                },
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::HStack {
                            gap: 4.0,
                            padding: 0.0,
                            children: percent_row,
                        },
                        UiNode::caption(dev.name.clone(), 11.0, false),
                    ],
                },
            ],
        }
    }

    /// 2×2：標題下，單一裝置為一個大圓環；多台時只顯示電量最低的兩台，各佔一列。
    fn render_small_2x2(&self) -> UiNode {
        let mut rows = self.collect_unified_rows();
        match rows.as_slice() {
            [] => Self::render_empty(WidgetSize::Small2x2),
            [only] => Self::ring_card(vec![self.full_ring(only)], 1, 6.0),
            _ => {
                // 穩定排序：電量相同時維持原本順序（本機在前）
                rows.sort_by_key(|d| d.percent);
                // 標題與兩列之間以彈性間隔均分，末列貼齊下緣內距
                let mut body = Vec::with_capacity(4);
                for dev in rows.iter().take(2) {
                    body.push(UiNode::Spacer);
                    body.push(self.compact_row(dev));
                }
                Self::titled_card(0.0, body)
            }
        }
    }

    /// 4×2 單一裝置的右欄（整組垂直置中）：15 DIP 裝置名稱（純文字，與卡片標題區隔），其下一行狀態。
    fn single_device_info(&self, dev: &UnifiedDeviceRow) -> Vec<UiNode> {
        let mut info = vec![
            UiNode::Spacer,
            UiNode::Text {
                content: dev.name.clone(),
                size: 15.0,
                weight: 600,
                color: SemanticColor::Primary,
                tabular_nums: false,
                ellipsis: true,
            },
        ];
        let detail = self.detail_text(dev);
        if !detail.is_empty() {
            let content = if dev.charging {
                format!("[bolt] {detail}")
            } else {
                detail
            };
            info.push(UiNode::Text {
                content,
                size: 12.0,
                weight: 500,
                color: if dev.icon == "laptop" && !dev.charging {
                    SemanticColor::Secondary
                } else {
                    self.row_color(dev.percent, dev.charging)
                },
                tabular_nums: true,
                ellipsis: true,
            });
        }
        info.push(UiNode::Spacer);
        info
    }

    /// 4×2：標題下為條列（預設）或一列迷你圓環。
    ///
    /// 條列三台以內為單欄；四至六台分成左右兩欄（每欄至多三列），不因標題而少顯示裝置。
    fn render_medium_4x2(&self) -> UiNode {
        let rows = self.collect_unified_rows();
        if rows.is_empty() {
            return Self::render_empty(WidgetSize::Medium4x2);
        }
        if self.style == BatteryStyle::Rings {
            let rings: Vec<UiNode> = rows.iter().take(4).map(|d| self.mini_ring(d)).collect();
            return Self::ring_card(rings, 4, 8.0);
        }
        if let [only] = rows.as_slice() {
            // 單一裝置：左側圓環、右側名稱與明細，避免一條進度條孤懸。
            // 圓環直接放在橫列內，橫列才會撐滿標題以下的高度（圓環隨之放大）
            let body = UiNode::HStack {
                gap: 16.0,
                padding: 0.0,
                children: vec![
                    UiNode::RingGauge {
                        label: String::new(),
                        ratio: (f32::from(only.percent) / 100.0).clamp(0.0, 1.0),
                        value_text: format!("{}%", only.percent),
                        color: self.row_color(only.percent, only.charging),
                    },
                    UiNode::VStack {
                        gap: 3.0,
                        padding: 0.0,
                        children: self.single_device_info(only),
                    },
                ],
            };
            return Self::titled_card(6.0, vec![body]);
        }
        let shown = &rows[..rows.len().min(6)];
        let with_detail = self.show_protocol || shown.len() <= 2;
        let bars = |devices: &[UnifiedDeviceRow]| -> Vec<UiNode> {
            devices
                .iter()
                .map(|d| self.detail_bar(d, with_detail))
                .collect()
        };
        if shown.len() <= 3 {
            // 三列時剛好排滿卡片高度；兩列時放寬列距
            let gap = if shown.len() == 3 { 6.0 } else { 16.0 };
            return Self::titled_card(gap, bars(shown));
        }
        let (left, right) = shown.split_at(shown.len().div_ceil(2));
        let column = |devices: &[UnifiedDeviceRow]| UiNode::VStack {
            gap: 6.0,
            padding: 0.0,
            children: bars(devices),
        };
        Self::titled_card(
            6.0,
            vec![UiNode::HStack {
                gap: 16.0,
                padding: 0.0,
                children: vec![column(left), column(right)],
            }],
        )
    }

    /// 4×4：圓環網格（單台一個大圓環、四台以內兩欄、其餘三欄），每格為圓環 + 名稱 + 百分比。
    fn render_large_4x4(&self) -> UiNode {
        let rows = self.collect_unified_rows();
        if rows.is_empty() {
            return Self::render_empty(WidgetSize::Large4x4);
        }
        let columns = match rows.len() {
            0..=1 => 1_usize,
            2..=4 => 2,
            _ => 3,
        };
        let rings: Vec<UiNode> = rows.iter().take(9).map(|d| self.full_ring(d)).collect();
        Self::ring_card(rings, columns, 8.0)
    }

    /// 6×4：標題下為放大的圓環（主視覺），每個圓環下方一行名稱、協定與狀態。
    ///
    /// 三台以內排成一列等距排開（三台時環徑約 150 DIP，一兩台自然置中）；
    /// 四台以上才分成上下兩列，兩列圓環由列高決定大小，剛好用滿卡片高度。
    fn render_xlarge_6x4(&self) -> UiNode {
        let rows = self.collect_unified_rows();
        if rows.is_empty() {
            return Self::render_empty(WidgetSize::XLarge6x4);
        }
        let shown = &rows[..rows.len().min(8)];
        let columns = if shown.len() <= 3 {
            shown.len()
        } else {
            shown.len().div_ceil(2)
        };
        let rings = shown.iter().map(|d| self.detailed_ring(d)).collect();
        // 上下兩列之間留 16 DIP：下排圓環不貼著上排圓環下方的說明文字
        Self::titled_card(
            if columns == shown.len() { 8.0 } else { 16.0 },
            Self::ring_rows(rings, columns, 8.0),
        )
    }
}

/// 2×2 橫列左側圓形圖示的邊長 (DIP)。
const COMPACT_ICON_DIP: u8 = 32;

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
            WidgetSize::Medium4x2 => self.render_medium_4x2(),
            WidgetSize::Large4x4 => self.render_large_4x4(),
            WidgetSize::XLarge6x4 => self.render_xlarge_6x4(),
        }
    }
}

deskkit_sdk::export_widget!(BatteryWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{BatterySnapshot, FlatNodeKind, ThemeMode};

    use super::*;

    /// 本機（90%）+ 低電量滑鼠 + 充電中的耳機。
    fn sample_batch() -> MaskedTelemetryBatch {
        MaskedTelemetryBatch {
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
        }
    }

    #[test]
    fn renders_unified_macos_battery_list_and_alerts() {
        let mut widget = BatteryWidget::default();
        assert!(widget.on_init("low_battery_warn = 15").is_ok());
        let batch = sample_batch();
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

        // 2x2：三台裝置只顯示電量最低的兩台（12% 滑鼠、15% 耳機），各一列：
        // 狀態色圓形圖示（不用圓環，名稱才有寬度）+ 百分比 + 完整裝置名稱
        let small_ctx = FrameContext::for_size(WidgetSize::Small2x2, ThemeMode::Dark, 1.0);
        let small_nodes = widget.on_render(&small_ctx).to_flat_nodes();
        let icons: Vec<&str> = small_nodes
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Image { asset_id, .. } => Some(asset_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(icons, ["icon:mouse:danger@32", "icon:headset:success@32"]);
        assert!(
            !small_nodes
                .iter()
                .any(|n| matches!(n.kind, FlatNodeKind::RingGauge { .. }))
        );
        // 第一個文字為標題「電池」；百分比為獨立文字，名稱不預先截短（交由引擎省略），
        // 充電中以百分比後的綠色閃電圖示表達（不以狀態文字取代名稱）
        let small_texts: Vec<(&str, f32)> = small_nodes
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Text { content, size, .. } => Some((content.as_str(), *size)),
                _ => None,
            })
            .collect();
        assert_eq!(
            small_texts,
            [
                ("電池", 13.0),
                ("12%", 15.0),
                ("G Pro Superlight", 11.0),
                ("15%", 15.0),
                ("[bolt]", 12.0),
                ("WH-1000XM5", 11.0)
            ]
        );
        assert!(small_nodes.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, color: SemanticColor::Success, .. } if content == "[bolt]"
        )));

        // 4x4 圓環網格：名稱 + 百分比；6x4 另附逐台明細
        let large_ctx = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        let large_nodes = widget.on_render(&large_ctx).to_flat_nodes();
        assert!(large_nodes.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::RingGauge { label, value_text, .. }
                if label == "[bolt] WH-1000XM5" && value_text == "15%"
        )));
    }

    /// 根直欄的第一個子節點為標題「電池」（13 / 600 / 主色、不帶圖示）。
    fn assert_titled(nodes: &[deskkit_sdk::FlatUiNode]) {
        assert!(matches!(
            nodes.iter().find(|n| n.parent == Some(0)).map(|n| &n.kind),
            Some(FlatNodeKind::Text { content, size, weight: 600, color: SemanticColor::Primary, .. })
                if content == "電池" && (*size - 13.0).abs() < 0.01
        ));
    }

    #[test]
    fn every_size_and_state_has_title_and_wide_list_splits_into_columns() {
        let sizes = [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ];
        let render = |widget: &BatteryWidget, size: WidgetSize| {
            widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes()
        };
        // 空狀態、單一裝置、多台裝置都有標題
        let mut widget = BatteryWidget::default();
        for size in sizes {
            assert_titled(&render(&widget, size));
        }
        let mut batch = sample_batch();
        batch.wireless_devices = Some(Vec::new());
        assert!(widget.on_telemetry(&batch));
        for size in sizes {
            assert_titled(&render(&widget, size));
        }
        assert!(widget.on_telemetry(&sample_batch()));
        for size in sizes {
            assert_titled(&render(&widget, size));
        }
        // 4x2 條列：三台為單欄；五台分成左右兩欄（3 + 2），一台都不少
        let bars_of = |nodes: &[deskkit_sdk::FlatUiNode]| {
            nodes
                .iter()
                .filter(|n| matches!(n.kind, FlatNodeKind::ProgressBar { .. }))
                .map(|n| n.parent)
                .collect::<Vec<_>>()
        };
        let three = bars_of(&render(&widget, WidgetSize::Medium4x2));
        assert_eq!(three, [Some(0), Some(0), Some(0)]);
        let mut many = sample_batch();
        if let Some(devices) = many.wireless_devices.as_mut() {
            let extra = devices.clone();
            devices.extend(extra);
        }
        assert!(widget.on_telemetry(&many));
        let five = bars_of(&render(&widget, WidgetSize::Medium4x2));
        assert_eq!(five.len(), 5);
        assert_eq!(five.iter().filter(|p| **p == five[0]).count(), 3);
        assert_eq!(five.iter().filter(|p| **p == five[4]).count(), 2);
        // 6x4 四台以上才換兩列
        let rows: std::collections::BTreeSet<Option<u32>> = render(&widget, WidgetSize::XLarge6x4)
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::RingGauge { .. }))
            .map(|n| n.parent)
            .collect();
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn xlarge_appends_status_and_optional_protocol_to_each_ring_label() {
        let mut widget = BatteryWidget::default();
        assert!(widget.on_init("low_battery_warn = 15").is_ok());
        assert!(widget.on_telemetry(&sample_batch()));
        let xl_ctx = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        let labels_of = |widget: &BatteryWidget| -> Vec<String> {
            widget
                .on_render(&xl_ctx)
                .to_flat_nodes()
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::RingGauge { label, .. } => Some(label.clone()),
                    _ => None,
                })
                .collect()
        };
        // 6x4 沒有另外的清單：狀態接在各圓環下方的名稱之後，名稱只出現一次；協定預設不顯示
        assert_eq!(
            labels_of(&widget),
            vec![
                "[laptop] 本機  ·  剩餘時間：不可用",
                "[mouse] G Pro Superlight  ·  電量偏低",
                "[bolt] WH-1000XM5  ·  充電中",
            ]
        );
        // 任何尺寸預設都不出現協定名稱
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            assert!(widget.on_render(&ctx).to_flat_nodes().iter().all(|n| {
                let text = match &n.kind {
                    FlatNodeKind::Text { content, .. } => content.as_str(),
                    FlatNodeKind::RingGauge { label, .. }
                    | FlatNodeKind::ProgressBar { label, .. } => label.as_str(),
                    _ => "",
                };
                !text.contains("HID++") && !text.contains("Bluetooth")
            }));
        }
        // 開啟 show_protocol 後才附加協定
        assert!(widget.on_config_changed("show_protocol = true").is_ok());
        assert_eq!(
            labels_of(&widget),
            vec![
                "[laptop] 本機  ·  剩餘時間：不可用",
                "[mouse] G Pro Superlight  ·  HID++  ·  電量偏低",
                "[bolt] WH-1000XM5  ·  Bluetooth  ·  充電中",
            ]
        );
        assert!(widget.on_config_changed("show_protocol = false").is_ok());
        // 三台排成同一列（不再是 2 + 1）；唯一的文字節點是左上標題「電池」
        let xl_nodes = widget.on_render(&xl_ctx).to_flat_nodes();
        let ring_parents: Vec<Option<u32>> = xl_nodes
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::RingGauge { .. }))
            .map(|n| n.parent)
            .collect();
        assert_eq!(ring_parents.len(), 3);
        assert!(ring_parents.iter().all(|p| *p == ring_parents[0]));
        assert_titled(&xl_nodes);
        assert_eq!(
            xl_nodes
                .iter()
                .filter(|n| matches!(n.kind, FlatNodeKind::Text { .. }))
                .count(),
            1
        );
        assert!(
            !xl_nodes
                .iter()
                .any(|n| matches!(&n.kind, FlatNodeKind::ProgressBar { .. }))
        );
    }

    #[test]
    fn device_names_are_never_self_truncated_with_ellipsis_in_any_size() {
        let mut widget = BatteryWidget::default();
        let mut batch = sample_batch();
        batch.wireless_devices = Some(vec![
            WirelessDeviceBattery {
                name: "Keychron K3 Pro".into(),
                kind: WirelessDeviceKind::Keyboard,
                percent: 54,
                charging: true,
                protocol: "BLE".into(),
            },
            WirelessDeviceBattery {
                name: "MX Master 3S".into(),
                kind: WirelessDeviceKind::Mouse,
                percent: 78,
                charging: false,
                protocol: "HID++".into(),
            },
            WirelessDeviceBattery {
                name: "AirPods Pro".into(),
                kind: WirelessDeviceKind::Headset,
                percent: 12,
                charging: false,
                protocol: "Bluetooth".into(),
            },
            WirelessDeviceBattery {
                name: "DualSense Edge".into(),
                kind: WirelessDeviceKind::Gamepad,
                percent: 66,
                charging: false,
                protocol: "HID".into(),
            },
        ]);
        widget.on_telemetry(&batch);
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let flat = widget.on_render(&ctx).to_flat_nodes();
            let texts: Vec<&str> = flat
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::Text { content, .. } => Some(content.as_str()),
                    FlatNodeKind::ProgressBar { label, .. }
                    | FlatNodeKind::RingGauge { label, .. } => Some(label.as_str()),
                    _ => None,
                })
                .collect();
            assert!(
                texts.iter().any(|t| t.contains("Keychron K3 Pro")),
                "size={size:?} should keep full Keychron K3 Pro name, got {texts:?}"
            );
            assert!(
                texts.iter().all(|t| !t.contains('…') && !t.contains("...")),
                "size={size:?} must not self-truncate device names, got {texts:?}"
            );
        }
    }
}
