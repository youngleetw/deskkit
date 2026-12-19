//! 官方內建小工具：電池與連接設備電量整合套件（macOS 條列與圖示風格；對照 `Wireless-Device-Battery-Monitor`）。
//!
//! - 整合本機筆電電池電量、充電狀態與剩餘時間，以及免管理員權限多廠牌無線週邊電量（Bluetooth / `HID++` / Razer / `DualSense` / `SteelSeries` / Corsair / `HyperX` / `XInput`）；
//! - 每個尺寸左上角都有標題「電池」；所有尺寸一律電量低者優先排序；
//!   2×2 最多兩台各佔一列：狀態色圓形圖示 + 百分比與完整寬度的裝置名稱、
//!   4×2 為條列（四台以上分兩欄，或一列圓環）；
//!   4×4 兩台以上比照 Apple 大型「電池」小工具：上排一列圖示圓環（至多四個，環下百分比），
//!   下方每台裝置一列（圖示 + 名稱、右側狀態文字，與 6×4 狀態行同規則；百分比只在環下）；
//!   6×4 兩至三台為一列大圖示圓環，每個圓環正下方是百分比、裝置名稱與一行說明
//!   （充電中／已充飽／電量偏低／剩餘時間／已連線，不寫連線協定），
//!   四台以上為兩列圓環網格（名稱後接狀態）；
//!   連線協定名稱（BLE、`HID++` 等）在其他版面預設不顯示，僅在 `show_protocol` 開啟時附加；
//!   有幾台裝置就畫幾個圓環（4×4 圓環列至多四個、清單至多五列），只有完全沒有裝置時才以帶圖示的淡色圓環示意；
//!   各尺寸超出顯示容量時不悄悄省略：末列下方以一行次要色「+N 台」告知還有幾台未列出；
//! - 任何未充電裝置低於等於門檻值自動轉為 `SemanticColor::Danger` 紅色警示，絕不虛構數據。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FlatNodeKind, FlatUiNode, FrameContext, MaskedTelemetryBatch, SemanticColor, UiNode, Widget,
    WidgetSize, WirelessDeviceBattery, WirelessDeviceKind, host_open_uri,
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
                            _ => BatteryStyle::Bars,
                        };
                    }
                    _ => {}
                }
            }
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
                    // 內建電池沒有連線協定：供電與剩餘時間已由本機分支的明細文字表達
                    //（見 `status_text`），此欄留空。
                    protocol: String::new(),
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
        // 所有尺寸統一「電量低者優先」；穩定排序：電量相同時維持原本順序（本機在前）
        rows.sort_by_key(|d| d.percent);
        rows
    }

    /// 裝置明細短句：本機顯示剩餘時間／供電狀態，無線週邊顯示充電／低電量狀態；
    /// 連線協定只在 `show_protocol` 開啟時附加於前（預設不顯示）。沒有可說明的內容時為空字串。
    fn detail_text(&self, dev: &UnifiedDeviceRow) -> String {
        self.status_text(dev, true)
    }

    /// 同 [`Self::detail_text`]；`charging_word` 為假時無線週邊充電中不寫「充電中」
    /// （呼叫端已以閃電圖示標示充電）。
    fn status_text(&self, dev: &UnifiedDeviceRow, charging_word: bool) -> String {
        if dev.icon == "laptop" {
            return self.format_remaining();
        }
        let mut parts: Vec<&str> = Vec::with_capacity(2);
        if self.show_protocol && !dev.protocol.is_empty() {
            parts.push(dev.protocol.as_str());
        }
        if dev.charging {
            if charging_word {
                parts.push("充電中");
            }
        } else if dev.percent <= self.low_battery_warn {
            parts.push("電量偏低");
        }
        parts.join(" · ")
    }

    /// 「圖示 名稱」標籤，明細不為空時以「 · 」接在名稱之後。
    fn name_with_detail(&self, icon: &str, dev: &UnifiedDeviceRow) -> String {
        let detail = self.detail_text(dev);
        if detail.is_empty() {
            format!("[{icon}] {}", dev.name)
        } else {
            format!("[{icon}] {} · {detail}", dev.name)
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

    /// 是否為「等待資料」載入狀態：首筆遙測尚未到達（`has_sample` 為 false）
    /// 且也沒有任何無線週邊資料。首筆樣本到達後（含桌機無電池的回報，
    /// `percent` 為 `None`）即脫離載入狀態，依資料轉為正常或空狀態
    /// （見 [`Self::render_empty`]，該狀態代表這台電腦沒有電池硬體）。
    fn is_loading(&self) -> bool {
        !self.has_sample && self.wireless_devices.is_empty()
    }

    /// 載入狀態的佔位圓環：淡色軌道、圓心「--」（資料未到，不用 0 冒充，
    /// 與記憶體／CPU 小工具的「等待資料」模式一致）。
    fn loading_ring() -> UiNode {
        UiNode::RingGauge {
            label: " ".to_string(),
            ratio: 0.0,
            value_text: "--".to_string(),
            color: SemanticColor::Secondary,
        }
    }

    /// 水平置中的單行內容（左右彈性間隔夾住，剩餘高度不分配給它）。
    fn centered(content: UiNode) -> UiNode {
        UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::Spacer, content, UiNode::Spacer],
        }
    }

    /// 「等待資料」載入狀態（首筆遙測前）：與空狀態明確區分——
    /// 圓環圓心為「--」而非裝置圖示，其下另有一行次要色「等待資料」說明；
    /// 圓環網格佈局與 [`Self::render_empty`] 相同（2×2 一個、4×4 兩列、其餘一列四個）。
    fn render_loading(size: WidgetSize) -> UiNode {
        let (count, columns, gap) = match size {
            WidgetSize::Small2x2 => (1usize, 1usize, 4.0f32),
            WidgetSize::Large4x4 => (LARGE_MAX_RINGS, 2, 8.0),
            WidgetSize::Medium4x2 | WidgetSize::XLarge6x4 => (LARGE_MAX_RINGS, 4, 8.0),
        };
        let mut body = Self::ring_rows(
            std::iter::repeat_with(Self::loading_ring)
                .take(count)
                .collect(),
            columns,
            gap,
        );
        let caption_size = if matches!(size, WidgetSize::Small2x2) {
            11.0
        } else {
            12.0
        };
        body.push(Self::centered(UiNode::caption(
            "等待資料",
            caption_size,
            false,
        )));
        Self::titled_card(gap, body)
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
    /// 無線週邊充電中以名稱前的閃電圖示標示（同 4×4），不再重複「充電中」文字，
    /// 圓環間距加大後標籤仍放得下完整名稱。
    fn detailed_ring(&self, dev: &UnifiedDeviceRow) -> UiNode {
        let marker = if dev.charging { "bolt" } else { dev.icon };
        let detail = self.status_text(dev, false);
        UiNode::RingGauge {
            label: if detail.is_empty() {
                format!("[{marker}] {}", dev.name)
            } else {
                format!("[{marker}] {} · {detail}", dev.name)
            },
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
        let tone = self.tone(dev);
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
    ///
    /// 超過兩台時不悄悄省略：末列下方緊貼一行 11 DIP 次要色「+N 台」，告知還有幾台未列出。
    fn render_small_2x2(&self) -> UiNode {
        let rows = self.collect_unified_rows();
        match rows.as_slice() {
            [] => Self::render_empty(WidgetSize::Small2x2),
            [only] => Self::ring_card(vec![self.full_ring(only)], 1, 6.0),
            _ => {
                // 標題與兩列之間以彈性間隔均分，末列（含「+N 台」）貼齊下緣內距
                let hidden = rows.len().saturating_sub(SMALL_MAX_ROWS);
                let mut body = Vec::with_capacity(SMALL_MAX_ROWS * 2);
                for (index, dev) in rows.iter().take(SMALL_MAX_ROWS).enumerate() {
                    body.push(UiNode::Spacer);
                    if index + 1 == SMALL_MAX_ROWS && hidden > 0 {
                        body.push(UiNode::VStack {
                            gap: 2.0,
                            padding: 0.0,
                            children: vec![
                                self.compact_row(dev),
                                UiNode::caption(format!("+{hidden} 台"), OVERFLOW_NOTE_SIZE, true),
                            ],
                        });
                    } else {
                        body.push(self.compact_row(dev));
                    }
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
            // 四台以上不悄悄省略：圓環列下方緊貼一行次要色「+N 台」（與 2×2 相同慣例）
            let hidden = rows.len().saturating_sub(4);
            let mut body = Self::ring_rows(
                rows.iter().take(4).map(|d| self.mini_ring(d)).collect(),
                4,
                8.0,
            );
            if hidden > 0 {
                body.push(Self::centered(UiNode::caption(
                    format!("+{hidden} 台"),
                    OVERFLOW_NOTE_SIZE,
                    true,
                )));
            }
            return Self::titled_card(8.0, body);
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
        // 六台以上不悄悄省略：兩欄下方緊貼一行次要色「+N 台」（與 2×2 相同慣例）
        let mut body = vec![UiNode::HStack {
            gap: 16.0,
            padding: 0.0,
            children: vec![column(left), column(right)],
        }];
        let hidden = rows.len().saturating_sub(shown.len());
        if hidden > 0 {
            body.push(Self::centered(UiNode::caption(
                format!("+{hidden} 台"),
                OVERFLOW_NOTE_SIZE,
                true,
            )));
        }
        Self::titled_card(6.0, body)
    }

    /// 圖示圓環：圓心只放裝置圖示、不帶標籤（百分比在圓環正下方的文字格線）。
    fn icon_ring(&self, dev: &UnifiedDeviceRow) -> UiNode {
        UiNode::RingGauge {
            label: String::new(),
            ratio: (f32::from(dev.percent) / 100.0).clamp(0.0, 1.0),
            value_text: format!("[{}]", dev.icon),
            color: self.row_color(dev.percent, dev.charging),
        }
    }

    /// 百分比文字（`size` DIP / 600）：未充電且電量偏低時為警示紅，其餘為主文字色。
    fn percent_text(&self, dev: &UnifiedDeviceRow, size: f32) -> UiNode {
        let low = !dev.charging && dev.percent <= self.low_battery_warn;
        UiNode::Text {
            content: format!("{}%", dev.percent),
            size,
            weight: 600,
            color: if low {
                SemanticColor::Danger
            } else {
                SemanticColor::Primary
            },
            tabular_nums: true,
            ellipsis: false,
        }
    }

    /// 綠色閃電圖示（充電中標記）。
    fn bolt(size: f32) -> UiNode {
        UiNode::Text {
            content: "[bolt]".to_string(),
            size,
            weight: 600,
            color: SemanticColor::Success,
            tabular_nums: false,
            ellipsis: false,
        }
    }

    /// 圓環下方置中的百分比（見 [`Self::percent_text`]），充電中在百分比後加綠色閃電圖示。
    ///
    /// 包一層直欄：橫列直接當格線儲存格時寬度以整個格線為準，會把第一欄撐滿整列。
    fn centered_percent(&self, dev: &UnifiedDeviceRow, size: f32) -> UiNode {
        let mut children = vec![UiNode::Spacer, self.percent_text(dev, size)];
        if dev.charging {
            children.push(Self::bolt((size * 0.76).round()));
        }
        children.push(UiNode::Spacer);
        UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::HStack {
                gap: 3.0,
                padding: 0.0,
                children,
            }],
        }
    }

    /// 6×4 兩至三台版面圓環下方的第二行說明（4×4 清單列右側的狀態文字也用同一套規則），
    /// 只使用已有的資料、不寫連線協定等工程用語：
    /// 充電中為「充電中」（電量 100% 時為「已充飽」）、電量偏低為「電量偏低」；
    /// 其餘本機有系統回報的剩餘時間時顯示「剩餘 X 小時 Y 分」（沒有時為空字串，不虛構），
    /// 無線週邊顯示「已連線」。
    fn trio_detail(&self, dev: &UnifiedDeviceRow) -> String {
        let host = dev.icon == "laptop";
        if dev.charging {
            return if dev.percent == 100 {
                "已充飽".to_string()
            } else {
                "充電中".to_string()
            };
        }
        if dev.percent <= self.low_battery_warn {
            return "電量偏低".to_string();
        }
        if host {
            return match self.remaining_secs {
                Some(secs) if secs >= 60 => self.format_remaining(),
                _ => String::new(),
            };
        }
        "已連線".to_string()
    }

    /// 圓環下方的置中裝置名稱（12 DIP 次要色）。
    fn trio_name_text(dev: &UnifiedDeviceRow) -> UiNode {
        UiNode::Text {
            content: format!("[center]{}", dev.name),
            size: TRIO_NAME_SIZE,
            weight: 500,
            color: SemanticColor::Secondary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 6×4 名稱下方的置中說明行（11 DIP 次要色，見 [`Self::trio_detail`]；沒有說明時為空行）。
    fn trio_detail_text(&self, dev: &UnifiedDeviceRow) -> UiNode {
        UiNode::Text {
            content: format!("[center]{}", self.trio_detail(dev)),
            size: TRIO_DETAIL_SIZE,
            weight: 500,
            color: SemanticColor::Secondary,
            tabular_nums: true,
            ellipsis: true,
        }
    }

    /// 6×4 兩至三台（對照 Apple「電池」小工具）：每台一個大圖示圓環，
    /// 圓環正下方是百分比、裝置名稱（12 DIP 次要色、置中，放不下由引擎以省略號截斷）與一行狀態說明，
    /// 不再另列一份重複的清單。由左至右電量低者優先。
    ///
    /// 圓環列與文字格線分開排：圓環列的各圓環等寬，文字格線以同樣的欄數與欄距等分寬度，
    /// 兩者欄位中心一致。百分比、名稱、說明分別是格線的三列（不疊在同一儲存格）：
    /// 格線儲存格垂直置中，三行若同格，中文與英文行高不同會讓各欄百分比高低不一。
    /// 圓環直徑與整組垂直置中由 [`BatteryWidget::trio_ring_grow`] 調整伸展係數達成。
    fn render_ring_trio(&self, devices: &[UnifiedDeviceRow]) -> UiNode {
        let ring_row = UiNode::HStack {
            gap: XLARGE_TRIO_GAP,
            padding: 0.0,
            children: devices.iter().map(|d| self.icon_ring(d)).collect(),
        };
        // 百分比、名稱、說明各佔格線一列：每一行各自對齊，不受同格其他行的行高影響
        let cells: Vec<UiNode> = devices
            .iter()
            .map(|d| self.centered_percent(d, TRIO_PERCENT_SIZE))
            .chain(devices.iter().map(Self::trio_name_text))
            .chain(devices.iter().map(|d| self.trio_detail_text(d)))
            .collect();
        let labels = UiNode::Grid {
            columns: u8::try_from(devices.len()).unwrap_or(3),
            gap: XLARGE_TRIO_GAP,
            padding: 0.0,
            children: cells,
        };
        UiNode::VStack {
            gap: TRIO_STACK_GAP,
            padding: CARD_PADDING,
            children: vec![
                Self::title(),
                UiNode::Spacer,
                ring_row,
                labels,
                UiNode::Spacer,
            ],
        }
    }

    /// 6×4 兩至三台版面的圓環直徑 (DIP)：一列三環的欄寬，上限 [`TRIO_RING_MAX_DIP`]。
    fn trio_ring_diameter() -> f32 {
        let (width, _) = WidgetSize::XLarge6x4.dip_dimensions();
        let column = (width - 2.0 * CARD_PADDING - 2.0 * XLARGE_TRIO_GAP) / 3.0;
        column.min(TRIO_RING_MAX_DIP)
    }

    /// 6×4 兩至三台版面圓環列相對於上下彈性間隔的伸展係數；其他版面為 `None`。
    ///
    /// 版面引擎沒有固定尺寸，圓環大小由所在列的高度決定：圓環列基礎高度為圓環最小高度
    /// [`RING_MIN_DIP`]，多出的高度依伸展係數分給圓環列與上下兩個彈性間隔。
    /// 圓環列需要多 `extra = 直徑 − 64`，其餘平分給上下間隔（整組垂直置中），
    /// 因此係數為 `2 × extra / (剩餘高度 − extra)`。文字高度以行高約 1.35 倍字級估算，
    /// 誤差只會以約六分之一的比例影響圓環直徑。
    fn trio_ring_grow(&self, size: WidgetSize) -> Option<f32> {
        if size != WidgetSize::XLarge6x4 || !(2..=3).contains(&self.collect_unified_rows().len()) {
            return None;
        }
        let (_, height) = size.dip_dimensions();
        let free = height
            - 2.0 * CARD_PADDING
            - 13.0 * LINE_HEIGHT
            - RING_MIN_DIP
            - Self::trio_text_height()
            - 4.0 * TRIO_STACK_GAP;
        let extra = (Self::trio_ring_diameter() - RING_MIN_DIP).max(0.0);
        Some(if free > extra {
            2.0 * extra / (free - extra)
        } else {
            SPACER_GROW
        })
    }

    /// 6×4 兩至三台版面圓環下方文字的估計高度 (DIP)：百分比、名稱與說明三行
    /// （格線的三列，列距 [`XLARGE_TRIO_GAP`]）。
    fn trio_text_height() -> f32 {
        (TRIO_PERCENT_SIZE + TRIO_NAME_SIZE + TRIO_DETAIL_SIZE) * LINE_HEIGHT
            + 2.0 * XLARGE_TRIO_GAP
    }

    /// 4×4 清單列左側圖示的狀態色調（與 2×2 橫列圖示相同的語意）。
    fn tone(&self, dev: &UnifiedDeviceRow) -> &'static str {
        match self.row_color(dev.percent, dev.charging) {
            SemanticColor::Danger => "danger",
            SemanticColor::Warning => "warning",
            _ => "success",
        }
    }

    /// 4×4 清單的一列（列高 [`LARGE_ROW_ICON_DIP`]，列距 [`LARGE_ROW_GAP`]，列距即列間分隔）：
    /// 左為狀態色圓形裝置圖示與 13 DIP 裝置名稱（放不下由引擎以省略號截斷），
    /// 右為 12 DIP 狀態文字（與 6×4 狀態行同一套規則與字詞，見 [`Self::trio_detail`]）：
    /// 百分比已寫在上排圓環下方，清單不再重複。電量偏低依 [`Self::row_color`] 上警示色，
    /// 其餘為次要色；沒有可說明的狀態時（本機沒有系統回報的剩餘時間）右側留空。
    fn large_list_row(&self, dev: &UnifiedDeviceRow) -> UiNode {
        let status = self.trio_detail(dev);
        let low = !dev.charging && dev.percent <= self.low_battery_warn;
        let mut children = vec![
            UiNode::Image {
                asset_id: format!("icon:{}:{}@{LARGE_ROW_ICON_DIP}", dev.icon, self.tone(dev)),
                corner_radius: f32::from(LARGE_ROW_ICON_DIP) / 2.0,
            },
            UiNode::Text {
                content: dev.name.clone(),
                size: LARGE_ROW_TEXT_SIZE,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: false,
                ellipsis: true,
            },
            UiNode::Spacer,
        ];
        if !status.is_empty() {
            children.push(UiNode::Text {
                content: status,
                size: LARGE_ROW_STATUS_SIZE,
                weight: 500,
                color: if low {
                    self.row_color(dev.percent, dev.charging)
                } else {
                    SemanticColor::Secondary
                },
                tabular_nums: true,
                ellipsis: false,
            });
        }
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children,
        }
    }

    /// 4×4 兩台以上（比照 Apple 大型「電池」小工具）：標題下一列圖示圓環（至多
    /// [`LARGE_MAX_RINGS`] 個，圓心為裝置圖示、正下方為百分比），其下每台裝置一列清單
    /// （至多 [`LARGE_MAX_ROWS`] 列，見 [`Self::large_list_row`]）。皆為電量低者優先。
    ///
    /// 圓環列與百分比格線的欄數、欄距相同，欄位中心一致；圓環以引擎最小高度 64 DIP 繪製
    /// （直徑約 62 DIP）。標題下、圓環組與清單之間、清單下各一個彈性間隔，
    /// 由 `on_render_flat` 依 [`Self::large_spacer_grows`] 設定伸展係數：剩餘高度分給三個間隔，
    /// 三段留白（含卡片底緣內距）相等，圓環列與清單只佔內容高度，整體撐滿卡片。
    fn render_large_list(&self, rows: &[UnifiedDeviceRow]) -> UiNode {
        let ringed = &rows[..rows.len().min(LARGE_MAX_RINGS)];
        let ring_row = UiNode::HStack {
            gap: LARGE_RING_GAP,
            padding: 0.0,
            children: ringed.iter().map(|d| self.icon_ring(d)).collect(),
        };
        let percents = UiNode::Grid {
            columns: u8::try_from(ringed.len()).unwrap_or(4),
            gap: LARGE_RING_GAP,
            padding: 0.0,
            children: ringed
                .iter()
                .map(|d| self.centered_percent(d, LARGE_RING_PERCENT_SIZE))
                .collect(),
        };
        // 五列以上不悄悄省略：清單下方緊貼一行次要色「+N 台」（與 2×2 相同慣例）
        let mut list_children: Vec<UiNode> = rows
            .iter()
            .take(LARGE_MAX_ROWS)
            .map(|d| self.large_list_row(d))
            .collect();
        let hidden = rows.len().saturating_sub(LARGE_MAX_ROWS);
        if hidden > 0 {
            list_children.push(UiNode::caption(
                format!("+{hidden} 台"),
                OVERFLOW_NOTE_SIZE,
                true,
            ));
        }
        let list = UiNode::VStack {
            gap: LARGE_ROW_GAP,
            padding: 0.0,
            children: list_children,
        };
        UiNode::VStack {
            gap: LARGE_STACK_GAP,
            padding: CARD_PADDING,
            children: vec![
                Self::title(),
                UiNode::Spacer,
                ring_row,
                percents,
                UiNode::Spacer,
                list,
                UiNode::Spacer,
            ],
        }
    }

    /// 4×4 兩台以上版面根直欄三個彈性間隔（標題下、圓環組與清單之間、清單下）的伸展係數。
    ///
    /// 卡片底緣除了彈性間隔還有 [`CARD_PADDING`] 內距，標題下方則只有列距：三個間隔等分時，
    /// 內容整組比置中位置偏上約 12 DIP。改為讓「標題→圓環」「百分比→清單」「清單→卡片底緣」
    /// 三段留白相等：標題下與中間的間隔各比清單下的間隔多
    /// `CARD_PADDING − LARGE_STACK_GAP − LARGE_OPTICAL_INSET`（標題字形下方與圓環外緣本身另有留白）。
    /// 各係數與目標高度成正比（皆乘上 [`SPACER_GROW`]，遠大於其他子節點的 1）；
    /// 文字高度以 [`LINE_HEIGHT`] 估算，誤差依比例分攤到三段，不影響三段大致相等。
    fn large_spacer_grows(&self) -> [f32; 3] {
        let total = self.collect_unified_rows().len();
        #[allow(clippy::cast_precision_loss)]
        let rows = total.clamp(1, LARGE_MAX_ROWS) as f32;
        let mut list = rows * f32::from(LARGE_ROW_ICON_DIP) + (rows - 1.0) * LARGE_ROW_GAP;
        if total > LARGE_MAX_ROWS {
            // 溢位「+N 台」說明行（字級 OVERFLOW_NOTE_SIZE）與一個列距也佔內容高度
            list += LARGE_ROW_GAP + OVERFLOW_NOTE_SIZE * LINE_HEIGHT;
        }
        let (_, height) = WidgetSize::Large4x4.dip_dimensions();
        let free = height
            - 2.0 * CARD_PADDING
            - 13.0 * LINE_HEIGHT
            - RING_MIN_DIP
            - LARGE_RING_PERCENT_SIZE * LINE_HEIGHT
            - list
            - 6.0 * LARGE_STACK_GAP;
        let offset = CARD_PADDING - LARGE_STACK_GAP - LARGE_OPTICAL_INSET;
        let bottom = ((free - 2.0 * offset) / 3.0).max(0.0);
        let upper = ((free - bottom) / 2.0).max(1.0);
        [upper, upper, bottom].map(|dip| dip * SPACER_GROW)
    }

    /// 4×4：沒有裝置時為示意空環、單台一個大圓環；兩台以上為圓環列 + 清單
    /// （見 [`Self::render_large_list`]）。
    fn render_large_4x4(&self) -> UiNode {
        let rows = self.collect_unified_rows();
        match rows.as_slice() {
            [] => Self::render_empty(WidgetSize::Large4x4),
            [only] => Self::ring_card(vec![self.full_ring(only)], 1, 8.0),
            _ => self.render_large_list(&rows),
        }
    }

    /// 6×4：兩至三台為圖示圓環 + 下方百分比與名稱（見 [`Self::render_ring_trio`]）；
    /// 單台為一個帶名稱與狀態的大圓環；四台以上分成上下兩列圓環
    /// （每個圓環下方一行名稱、協定與狀態），由列高決定大小、用滿卡片高度。
    fn render_xlarge_6x4(&self) -> UiNode {
        let rows = self.collect_unified_rows();
        if rows.is_empty() {
            return Self::render_empty(WidgetSize::XLarge6x4);
        }
        if (2..=3).contains(&rows.len()) {
            return self.render_ring_trio(&rows);
        }
        let shown = &rows[..rows.len().min(8)];
        let columns = if shown.len() <= 3 {
            shown.len()
        } else {
            shown.len().div_ceil(2)
        };
        let rings = shown.iter().map(|d| self.detailed_ring(d)).collect();
        // 圓環之間留 20 DIP，彼此不擠在一起；上下兩列之間留 16 DIP：下排圓環不貼著上排圓環下方的說明文字。
        // 圓環列吸收標題以下的全部高度，而圓環與其下名稱整組畫在列高正中，
        // 因此整組在標題下方的剩餘區域內垂直置中
        // 八台以上不悄悄省略：圓環列下方緊貼一行次要色「+N 台」（與 2×2 相同慣例）
        let mut body = Self::ring_rows(rings, columns, XLARGE_RING_GAP);
        let hidden = rows.len().saturating_sub(8);
        if hidden > 0 {
            body.push(Self::centered(UiNode::caption(
                format!("+{hidden} 台"),
                OVERFLOW_NOTE_SIZE,
                true,
            )));
        }
        Self::titled_card(if columns == shown.len() { 8.0 } else { 16.0 }, body)
    }
}

/// 卡片內距 (DIP)。
const CARD_PADDING: f32 = 16.0;

/// 溢位「+N 台」說明行的字級 (DIP)：各尺寸超出顯示容量時，末列下方以此告知未列出的裝置數。
const OVERFLOW_NOTE_SIZE: f32 = 11.0;

/// 6×4 兩至三台版面圓環之間、文字格線欄與列之間的間距 (DIP)。
const XLARGE_TRIO_GAP: f32 = 2.0;

/// 6×4 兩至三台版面的圓環直徑上限 (DIP)。
const TRIO_RING_MAX_DIP: f32 = 120.0;

/// 6×4 兩至三台版面圓環下方百分比的字級 (DIP)。
const TRIO_PERCENT_SIZE: f32 = 17.0;

/// 6×4 兩至三台版面裝置名稱的字級 (DIP)。
const TRIO_NAME_SIZE: f32 = 12.0;

/// 6×4 兩至三台版面名稱下方說明行的字級 (DIP)。
const TRIO_DETAIL_SIZE: f32 = 11.0;

/// 6×4 兩至三台版面根直欄的列距 (DIP)：標題、圓環列與文字之間。
const TRIO_STACK_GAP: f32 = 6.0;

/// 彈性間隔的伸展係數：遠大於圓環列、文字格線與清單的 1，
/// 剩餘高度幾乎全部由彈性間隔（與 6×4 兩至三台的圓環列）分配，文字緊貼圓環下方。
const SPACER_GROW: f32 = 1_000.0;

/// 4×4 圓環列最多的圓環數。
const LARGE_MAX_RINGS: usize = 4;

/// 4×4 清單最多的列數：五列（含列距約 164 DIP）加上標題與圓環組，仍放得進 304 DIP 內容高度。
const LARGE_MAX_ROWS: usize = 5;

/// 4×4 圓環之間（以及百分比格線欄之間）的間距 (DIP)：
/// 內容寬 304 DIP 排四個圓環時每欄恰為 64 DIP（引擎圓環最小寬度）。
const LARGE_RING_GAP: f32 = 16.0;

/// 4×4 圓環下方百分比的字級 (DIP)。
const LARGE_RING_PERCENT_SIZE: f32 = 15.0;

/// 4×4 清單列左側圓形圖示的邊長 (DIP)，也就是清單的列高。
const LARGE_ROW_ICON_DIP: u8 = 28;

/// 4×4 清單列之間的間距 (DIP)：列高 28 + 列距 6，列距約 34 DIP。
const LARGE_ROW_GAP: f32 = 6.0;

/// 4×4 清單列的名稱字級 (DIP)。
const LARGE_ROW_TEXT_SIZE: f32 = 13.0;

/// 4×4 清單列右側狀態文字的字級 (DIP)。
const LARGE_ROW_STATUS_SIZE: f32 = 12.0;

/// 4×4 兩台以上版面根直欄的列距 (DIP)。
const LARGE_STACK_GAP: f32 = 4.0;

/// 4×4 標題與圓環列之間看得見的額外留白 (DIP)：標題字形下方的行距約 3 DIP、
/// 圓環外緣距版面方框約 1 DIP；計算上下留白相等時從標題下的間隔扣除。
const LARGE_OPTICAL_INSET: f32 = 4.0;

/// 版面引擎給圓環的最小高度 (DIP)。
const RING_MIN_DIP: f32 = 64.0;

/// 估算文字列高用的行高倍數（相對字級）。
const LINE_HEIGHT: f32 = 1.35;

/// 6×4 圓環之間的水平間距 (DIP)。
const XLARGE_RING_GAP: f32 = 20.0;

/// 2×2 橫列左側圓形圖示的邊長 (DIP)。
const COMPACT_ICON_DIP: u8 = 32;

/// 2×2 最多列出的裝置數；其餘以末列下方的「+N 台」次要小字告知。
const SMALL_MAX_ROWS: usize = 2;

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
            {
                changed = true;
            }

            self.has_sample = true;
            self.percent = bat.percent;
            self.ac_powered = bat.ac_powered;
            self.battery_saver = bat.battery_saver;
            self.remaining_secs = bat.remaining_secs;
        }

        if let Some(ref wireless) = batch.wireless_devices {
            if self.wireless_devices != *wireless {
                self.wireless_devices.clone_from(wireless);
                changed = true;
            }
        }

        changed
    }

    /// 6×4 兩至三台：上下彈性間隔與圓環列套用 [`BatteryWidget::trio_ring_grow`] 的伸展係數，
    /// 圓環達到目標直徑、整組在標題下方垂直置中，文字格線不分配剩餘高度（緊貼圓環下方）。
    /// 4×4 兩台以上：根直欄的彈性間隔伸展係數依 [`BatteryWidget::large_spacer_grows`] 設定，
    /// 整組內容上下留白相等；圓環列（維持 64 DIP 最小高度）、百分比格線與清單只佔內容高度。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        let ring_grow = self.trio_ring_grow(ctx.size);
        let large_grows = (ctx.size == WidgetSize::Large4x4
            && self.collect_unified_rows().len() >= 2)
            .then(|| self.large_spacer_grows());
        if ring_grow.is_none() && large_grows.is_none() {
            return flat;
        }
        let root = flat.first().map(|n| n.id);
        let mut spacer_index = 0;
        for node in flat
            .iter_mut()
            .filter(|n| root.is_some() && n.parent == root)
        {
            match node.kind {
                FlatNodeKind::Spacer => {
                    node.style.flex_grow = large_grows
                        .and_then(|grows| grows.get(spacer_index).copied())
                        .unwrap_or(SPACER_GROW);
                    spacer_index += 1;
                }
                FlatNodeKind::HStack => {
                    if let Some(grow) = ring_grow {
                        node.style.flex_grow = grow * SPACER_GROW;
                    }
                }
                _ => {}
            }
        }
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        // 首筆遙測前為「等待資料」載入狀態（見 [`BatteryWidget::is_loading`]）
        if self.is_loading() {
            return Self::render_loading(ctx.size);
        }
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
                ("WH-1000XM5", 11.0),
                // 第三台（90% 本機）不悄悄省略：末列下方以次要小字告知
                ("+1 台", 11.0)
            ]
        );
        assert!(small_nodes.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, color: SemanticColor::Success, .. } if content == "[bolt]"
        )));

        // 4x4 三台（比照 Apple 大型電池小工具）：上排三個圖示圓環（不帶標籤）、環下百分比，
        // 下方每台一列「圖示 + 名稱 …… 狀態」（電量低者優先；百分比只在環下，不重複）
        let large_ctx = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        let large_nodes = widget.on_render_flat(&large_ctx);
        let rings: Vec<(&str, &str, Option<u32>)> = large_nodes
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::RingGauge {
                    label, value_text, ..
                } => Some((label.as_str(), value_text.as_str(), n.parent)),
                _ => None,
            })
            .collect();
        assert_eq!(rings.len(), 3);
        assert!(rings.iter().all(|r| r.0.is_empty() && r.2 == rings[0].2));
        assert_eq!(
            rings.iter().map(|r| r.1).collect::<Vec<_>>(),
            ["[mouse]", "[headset]", "[laptop]"]
        );
        assert_eq!(
            texts_of(&large_nodes),
            [
                "電池",
                "12%",
                "15%",
                "[bolt]",
                "90%",
                "G Pro Superlight",
                "電量偏低",
                "WH-1000XM5",
                "充電中",
                "本機"
            ]
        );
        assert_large_list_styles(&large_nodes, 3);
    }

    /// 4×4 兩台以上：圓環列與百分比格線欄數相同（`rings` 個）；清單列左側為 28 DIP 狀態色圓形圖示，
    /// 名稱 13 DIP 主色可省略號截斷、右側 12 DIP 狀態文字（電量偏低為警示紅、其餘次要色）；
    /// 根直欄的彈性間隔伸展係數遠大於其他子節點（剩餘高度分給間隔，上下留白相等）。
    fn assert_large_list_styles(nodes: &[deskkit_sdk::FlatUiNode], rings: usize) {
        let style_of = |wanted: &str, size: f32| {
            nodes.iter().find_map(|n| match &n.kind {
                FlatNodeKind::Text {
                    content,
                    size: s,
                    weight,
                    color,
                    ellipsis,
                    ..
                } if content == wanted && (*s - size).abs() < 0.01 => {
                    Some((*weight, *color, *ellipsis))
                }
                _ => None,
            })
        };
        assert_eq!(
            style_of("12%", LARGE_RING_PERCENT_SIZE),
            Some((600, SemanticColor::Danger, false))
        );
        // 清單右側為 12 DIP 狀態文字（百分比只在環下）：電量偏低為警示色，其餘次要色
        assert_eq!(
            style_of("電量偏低", LARGE_ROW_STATUS_SIZE),
            Some((500, SemanticColor::Danger, false))
        );
        assert_eq!(
            style_of("充電中", LARGE_ROW_STATUS_SIZE),
            Some((500, SemanticColor::Secondary, false))
        );
        assert_eq!(style_of("12%", LARGE_ROW_TEXT_SIZE), None);
        assert_eq!(
            style_of("G Pro Superlight", LARGE_ROW_TEXT_SIZE),
            Some((500, SemanticColor::Primary, true))
        );
        let icons: Vec<&str> = nodes
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Image { asset_id, .. } => Some(asset_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            &icons[..2],
            ["icon:mouse:danger@28", "icon:headset:success@28"]
        );
        let ring_count = nodes
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::RingGauge { .. }))
            .count();
        assert_eq!(ring_count, rings);
        assert!(nodes.iter().any(|n| matches!(
            n.kind,
            FlatNodeKind::Grid { columns } if usize::from(columns) == rings
        )));
        // 根直欄：標題、間隔、圓環列、百分比格線、間隔、清單、間隔
        let kids: Vec<(&str, f32)> = nodes
            .iter()
            .filter(|n| n.parent == Some(0))
            .map(|n| {
                let kind = match n.kind {
                    FlatNodeKind::Spacer => "S",
                    FlatNodeKind::HStack => "R",
                    FlatNodeKind::Grid { .. } => "G",
                    FlatNodeKind::VStack => "L",
                    _ => "T",
                };
                (kind, n.style.flex_grow)
            })
            .collect();
        assert_eq!(
            kids.iter().map(|k| k.0).collect::<Vec<_>>(),
            ["T", "S", "R", "G", "S", "L", "S"]
        );
        assert!(
            kids.iter()
                .all(|k| if k.0 == "S" { k.1 > 1.0 } else { k.1 <= 1.0 })
        );
        // 標題下與中間的間隔等長，清單下的間隔較短（卡片底緣另有 16 DIP 內距，
        // 標題字形下方與圓環外緣另有約 4 DIP 留白）：「標題→圓環」與「清單→卡片底緣」留白相等
        let spacers: Vec<f32> = kids.iter().filter(|k| k.0 == "S").map(|k| k.1).collect();
        assert!((spacers[0] - spacers[1]).abs() < 0.01, "{spacers:?}");
        let offset = (spacers[0] - spacers[2]) / SPACER_GROW;
        assert!(
            (offset - (CARD_PADDING - LARGE_STACK_GAP - LARGE_OPTICAL_INSET)).abs() < 0.01,
            "{spacers:?}"
        );
    }

    /// 兩至三台版面：百分比 17 / 600（低電量紅、其餘主色），閃電為綠色，
    /// 名稱 12 DIP 次要色且可省略號截斷；文字格線欄數與圓環數相同。
    fn assert_trio_styles(nodes: &[deskkit_sdk::FlatUiNode]) {
        let style_of = |wanted: &str| {
            nodes.iter().find_map(|n| match &n.kind {
                FlatNodeKind::Text {
                    content,
                    size,
                    weight,
                    color,
                    ellipsis,
                    ..
                } if content == wanted => Some((*size, *weight, *color, *ellipsis)),
                _ => None,
            })
        };
        assert_eq!(
            style_of("12%"),
            Some((17.0, 600, SemanticColor::Danger, false))
        );
        assert_eq!(
            style_of("15%"),
            Some((17.0, 600, SemanticColor::Primary, false))
        );
        assert_eq!(
            style_of("[bolt]").map(|s| s.2),
            Some(SemanticColor::Success)
        );
        assert_eq!(
            style_of("[center]WH-1000XM5"),
            Some((12.0, 500, SemanticColor::Secondary, true))
        );
        let rings = nodes
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::RingGauge { .. }))
            .count();
        assert!(nodes.iter().any(|n| matches!(
            n.kind,
            FlatNodeKind::Grid { columns } if usize::from(columns) == rings
        )));
    }

    /// 自訂低電量門檻會改變紅警條件：進度條顏色以 `low_battery_warn` 為準，
    /// 而不是渲染路徑外的固定常數。
    #[test]
    fn low_battery_warn_threshold_changes_danger_color() {
        let mut widget = BatteryWidget::default();
        // 預設門檻 15：20% 未充電是警示色，不是紅警
        assert_eq!(widget.row_color(20, false), SemanticColor::Warning);
        assert!(widget.on_config_changed("low_battery_warn = 25").is_ok());
        assert_eq!(widget.row_color(20, false), SemanticColor::Danger);
        assert_eq!(widget.row_color(25, false), SemanticColor::Danger); // 等於門檻仍紅警
        assert_eq!(widget.row_color(26, false), SemanticColor::Warning); // 超過門檻回到警示色
        // 充電中一律綠色，不受門檻影響
        assert_eq!(widget.row_color(10, true), SemanticColor::Success);
    }

    /// `include_host_battery = false` 隱藏本機電池列、`show_wireless = false` 隱藏無線裝置列。
    #[test]
    fn host_battery_and_wireless_toggles_hide_rows() {
        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let bar_labels = |widget: &BatteryWidget| -> Vec<String> {
            widget
                .on_render(&ctx)
                .to_flat_nodes()
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::ProgressBar { label, .. } => Some(label.clone()),
                    _ => None,
                })
                .collect()
        };

        // 預設：本機 + 兩台無線裝置各一列
        let mut widget = BatteryWidget::default();
        assert!(widget.on_telemetry(&sample_batch()));
        let labels = bar_labels(&widget);
        assert_eq!(labels.len(), 3);
        assert!(labels.iter().any(|l| l.contains("本機")));
        assert!(labels.iter().any(|l| l.contains("G Pro Superlight")));
        assert!(labels.iter().any(|l| l.contains("WH-1000XM5")));

        // 關掉本機電池：只剩兩台無線裝置
        assert!(
            widget
                .on_config_changed("include_host_battery = false")
                .is_ok()
        );
        let labels = bar_labels(&widget);
        assert_eq!(labels.len(), 2);
        assert!(!labels.iter().any(|l| l.contains("本機")));

        // 關掉無線裝置：只剩本機單一裝置（圓環 + 名稱版面，沒有進度條）
        let mut only_host = BatteryWidget::default();
        assert!(only_host.on_telemetry(&sample_batch()));
        assert!(only_host.on_config_changed("show_wireless = false").is_ok());
        let nodes = only_host.on_render(&ctx).to_flat_nodes();
        assert!(nodes.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, .. } if content == "本機"
        )));
        assert!(
            !nodes
                .iter()
                .any(|n| matches!(&n.kind, FlatNodeKind::ProgressBar { .. }))
        );
    }

    /// 各尺寸超出顯示容量時不悄悄省略：末列下方以一行次要色「+N 台」
    /// 告知還有幾台未列出（2×2 兩台、4×2 六台／圓環四台、4×4 清單五列、6×4 八個圓環）。
    #[test]
    fn overflow_shows_plus_n_caption_at_every_size() {
        let mut widget = BatteryWidget::default();
        let devices: Vec<WirelessDeviceBattery> = (1u8..=9)
            .map(|i| WirelessDeviceBattery {
                name: format!("Mouse {i}"),
                kind: WirelessDeviceKind::Mouse,
                percent: 90 - i,
                charging: false,
                protocol: "HID++".to_string(),
            })
            .collect();
        let mut batch = sample_batch();
        batch.battery = None; // 只留九台無線裝置
        batch.wireless_devices = Some(devices);
        assert!(widget.on_telemetry(&batch));

        // 2×2：兩列 + 「+7 台」
        let nodes = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Small2x2,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        assert!(texts_of(&nodes).contains(&"+7 台"));

        // 4×2 條列：六列進度條 + 「+3 台」
        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let nodes = widget.on_render(&ctx).to_flat_nodes();
        assert_eq!(
            nodes
                .iter()
                .filter(|n| matches!(&n.kind, FlatNodeKind::ProgressBar { .. }))
                .count(),
            6
        );
        assert!(texts_of(&nodes).contains(&"+3 台"));

        // 4×4：清單五列 + 「+4 台」
        let nodes = widget.on_render_flat(&FrameContext::for_size(
            WidgetSize::Large4x4,
            ThemeMode::Dark,
            1.0,
        ));
        assert!(texts_of(&nodes).contains(&"+4 台"));

        // 6×4：八個圓環 + 「+1 台」
        let nodes = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::XLarge6x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        assert_eq!(
            nodes
                .iter()
                .filter(|n| matches!(&n.kind, FlatNodeKind::RingGauge { .. }))
                .count(),
            8
        );
        assert!(texts_of(&nodes).contains(&"+1 台"));

        // 4×2 圓環風格：四個圓環 + 「+5 台」
        assert!(widget.on_config_changed("display_style = rings").is_ok());
        let nodes = widget.on_render(&ctx).to_flat_nodes();
        assert_eq!(
            nodes
                .iter()
                .filter(|n| matches!(&n.kind, FlatNodeKind::RingGauge { .. }))
                .count(),
            4
        );
        assert!(texts_of(&nodes).contains(&"+5 台"));
    }

    /// 依序取出所有文字節點內容。
    fn texts_of(nodes: &[deskkit_sdk::FlatUiNode]) -> Vec<&str> {
        nodes
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Text { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn two_devices_use_ring_row_and_list_on_large() {
        let large_ctx = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        // 只剩兩台時同樣為圓環列 + 環下百分比 + 每台一列清單
        let mut pair = sample_batch();
        pair.battery = None;
        let mut two = BatteryWidget::default();
        assert!(two.on_telemetry(&pair));
        let pair_nodes = two.on_render_flat(&large_ctx);
        assert_eq!(
            texts_of(&pair_nodes),
            [
                "電池",
                "12%",
                "15%",
                "[bolt]",
                "G Pro Superlight",
                "電量偏低",
                "WH-1000XM5",
                "充電中"
            ]
        );
        assert_large_list_styles(&pair_nodes, 2);

        // 六台：圓環列至多四個、清單至多五列；單台仍為一個大圓環
        let mut six = sample_batch();
        if let Some(devices) = six.wireless_devices.as_mut() {
            let extra = devices.clone();
            devices.extend(extra.clone());
            devices.push(extra[0].clone());
        }
        assert!(two.on_telemetry(&six));
        let six_nodes = two.on_render_flat(&large_ctx);
        let count = |pred: &dyn Fn(&FlatNodeKind) -> bool| {
            six_nodes.iter().filter(|n| pred(&n.kind)).count()
        };
        assert_eq!(count(&|k| matches!(k, FlatNodeKind::RingGauge { .. })), 4);
        assert_eq!(count(&|k| matches!(k, FlatNodeKind::Image { .. })), 5);
        let mut one = sample_batch();
        one.wireless_devices = Some(Vec::new());
        assert!(two.on_telemetry(&one));
        let one_nodes = two.on_render_flat(&large_ctx);
        assert!(one_nodes.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::RingGauge { value_text, .. } if value_text == "90%"
        )));
        assert!(
            !one_nodes
                .iter()
                .any(|n| matches!(n.kind, FlatNodeKind::Image { .. }))
        );
    }

    /// 6×4 兩至三台：圓環直徑上限 120 DIP；圓環列的伸展係數
    /// 讓圓環列多出「直徑 − 64」的高度，其餘由上下彈性間隔平分（整組垂直置中）。
    #[test]
    fn ring_trio_targets_width_based_diameter_and_centres_vertically() {
        let diameter = BatteryWidget::trio_ring_diameter();
        assert!((diameter - 120.0).abs() < 0.01, "{diameter}");

        let mut widget = BatteryWidget::default();
        assert!(widget.on_telemetry(&sample_batch()));
        let size = WidgetSize::XLarge6x4;
        let flat = widget.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0));
        let grows: Vec<(&str, f32)> = flat
            .iter()
            .filter(|n| n.parent == Some(0))
            .filter_map(|n| match n.kind {
                FlatNodeKind::Spacer => Some(("S", n.style.flex_grow)),
                FlatNodeKind::HStack => Some(("R", n.style.flex_grow)),
                FlatNodeKind::Grid { .. } => Some(("G", n.style.flex_grow)),
                _ => None,
            })
            .collect();
        let kinds: Vec<&str> = grows.iter().map(|g| g.0).collect();
        assert_eq!(kinds, ["S", "R", "G", "S"]);
        // 依伸展係數分配剩餘高度：圓環列多出的高度 = 直徑 − 圓環最小高度
        let (_, height) = size.dip_dimensions();
        let free = height
            - 32.0
            - 13.0 * LINE_HEIGHT
            - RING_MIN_DIP
            - BatteryWidget::trio_text_height()
            - 4.0 * TRIO_STACK_GAP;
        let total: f32 = grows.iter().map(|g| g.1).sum();
        let ring_extra = free * grows[1].1 / total;
        assert!(
            (RING_MIN_DIP + ring_extra - diameter).abs() < 0.5,
            "{}",
            RING_MIN_DIP + ring_extra
        );
        // 上下彈性間隔相同：整組垂直置中
        assert!((grows[0].1 - grows[3].1).abs() < f32::EPSILON);
        // 其他台數與尺寸不調整（4×4 改為圓環列 + 清單，見 `assert_large_list_styles`）
        assert_eq!(widget.trio_ring_grow(WidgetSize::Medium4x2), None);
        assert_eq!(widget.trio_ring_grow(WidgetSize::Large4x4), None);
        let mut five = sample_batch();
        if let Some(devices) = five.wireless_devices.as_mut() {
            let extra = devices.clone();
            devices.extend(extra);
        }
        assert!(widget.on_telemetry(&five));
        assert_eq!(widget.trio_ring_grow(WidgetSize::XLarge6x4), None);
    }

    #[test]
    fn every_size_lists_lowest_battery_first() {
        let mut widget = BatteryWidget::default();
        assert!(widget.on_telemetry(&sample_batch()));
        // 4x2 條列：12% 滑鼠、15% 耳機、90% 本機
        let wide = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Medium4x2,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        let bar_values: Vec<&str> = wide
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::ProgressBar { value_text, .. } => Some(value_text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(bar_values, ["12%", "[bolt] 15%", "90%"]);
        // 4x2 圓環、6x4 圓環同樣由低到高
        let ring_ratios = |widget: &BatteryWidget, size: WidgetSize| -> Vec<f32> {
            widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes()
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::RingGauge { ratio, .. } => Some(*ratio),
                    _ => None,
                })
                .collect()
        };
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let ratios = ring_ratios(&widget, size);
            assert_eq!(ratios.len(), 3);
            assert!(
                ratios.windows(2).all(|w| w[0] <= w[1]),
                "{size:?}: {ratios:?}"
            );
        }
        assert!(widget.on_config_changed("display_style = rings").is_ok());
        let ratios = ring_ratios(&widget, WidgetSize::Medium4x2);
        assert!(ratios.windows(2).all(|w| w[0] <= w[1]), "{ratios:?}");
        // 2x2：前兩台為 12% 與 15%
        let small = texts_of(
            &widget
                .on_render(&FrameContext::for_size(
                    WidgetSize::Small2x2,
                    ThemeMode::Dark,
                    1.0,
                ))
                .to_flat_nodes(),
        )
        .into_iter()
        .filter(|t| t.ends_with('%'))
        .map(str::to_string)
        .collect::<Vec<_>>();
        assert_eq!(small, ["12%", "15%"]);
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
    fn xlarge_lists_status_and_optional_protocol() {
        let mut widget = BatteryWidget::default();
        assert!(widget.on_init("low_battery_warn = 15").is_ok());
        assert!(widget.on_telemetry(&sample_batch()));
        let xl_ctx = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        // 6x4 三台：圖示圓環列，每個圓環下方是百分比、名稱與一行說明
        // （低電量「電量偏低」、充電中「充電中」；本機沒有剩餘時間時留空，不虛構）；
        // 三行各為文字格線的一列（依序為所有百分比、所有名稱、所有說明）
        let xl_nodes = widget.on_render_flat(&xl_ctx);
        assert_eq!(
            texts_of(&xl_nodes),
            [
                "電池",
                "12%",
                "15%",
                "[bolt]",
                "90%",
                "[center]G Pro Superlight",
                "[center]WH-1000XM5",
                "[center]本機",
                "[center]電量偏低",
                "[center]充電中",
                "[center]"
            ]
        );
        assert!(xl_nodes.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, size, color: SemanticColor::Secondary, .. }
                if content == "[center]電量偏低" && (*size - 11.0).abs() < 0.01
        )));
        assert_trio_styles(&xl_nodes);
        let ring_parents: Vec<Option<u32>> = xl_nodes
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::RingGauge { .. }))
            .map(|n| n.parent)
            .collect();
        assert_eq!(ring_parents.len(), 3);
        assert!(ring_parents.iter().all(|p| *p == ring_parents[0]));
        assert_titled(&xl_nodes);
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
        // 開啟 show_protocol 後，4x2 條列的標籤才附加協定
        assert!(widget.on_config_changed("show_protocol = true").is_ok());
        let wide = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Medium4x2,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        let bar_labels: Vec<&str> = wide
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::ProgressBar { label, .. } => Some(label.as_str()),
                _ => None,
            })
            .collect();
        assert!(bar_labels.contains(&"[mouse] G Pro Superlight · HID++ · 電量偏低"));
        assert!(bar_labels.contains(&"[headset] WH-1000XM5 · Bluetooth · 充電中"));

        // 四台以上：兩列圓環，狀態接在各圓環下方的名稱之後
        assert!(widget.on_config_changed("show_protocol = false").is_ok());
        let mut four = sample_batch();
        if let Some(devices) = four.wireless_devices.as_mut() {
            devices.push(WirelessDeviceBattery {
                name: "MX Keys".to_string(),
                kind: WirelessDeviceKind::Keyboard,
                percent: 60,
                charging: false,
                protocol: "BLE".to_string(),
            });
        }
        assert!(widget.on_telemetry(&four));
        let labels: Vec<String> = widget
            .on_render(&xl_ctx)
            .to_flat_nodes()
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::RingGauge { label, .. } => Some(label.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            labels,
            vec![
                "[mouse] G Pro Superlight · 電量偏低",
                "[bolt] WH-1000XM5",
                "[keyboard] MX Keys",
                "[laptop] 本機 · 剩餘時間：不可用",
            ]
        );
    }

    /// 6×4 兩至三台的說明行：一般電量的無線週邊顯示「已連線」（不寫連線協定），
    /// 本機有系統回報的剩餘時間才顯示，充電中且 100% 為「已充飽」；4×4 清單列右側同一套字詞。
    #[test]
    fn xlarge_trio_detail_line_says_connected_and_remaining_time() {
        let mut widget = BatteryWidget::default();
        let mut batch = sample_batch();
        batch.battery = Some(BatterySnapshot {
            percent: Some(80),
            ac_powered: false,
            remaining_secs: Some(2 * 3_600 + 5 * 60),
            ..BatterySnapshot::default()
        });
        batch.wireless_devices = Some(vec![
            WirelessDeviceBattery {
                name: "AirPods Pro".into(),
                kind: WirelessDeviceKind::Headset,
                percent: 60,
                charging: false,
                protocol: "BLE".into(),
            },
            WirelessDeviceBattery {
                name: "MX Master 3S".into(),
                kind: WirelessDeviceKind::Mouse,
                percent: 70,
                charging: false,
                protocol: "HID++".into(),
            },
        ]);
        assert!(widget.on_telemetry(&batch));
        let xl = widget.on_render_flat(&FrameContext::for_size(
            WidgetSize::XLarge6x4,
            ThemeMode::Dark,
            1.0,
        ));
        let details: Vec<&str> = texts_of(&xl)
            .into_iter()
            .filter(|t| t.starts_with("[center]") && !t.contains("AirPods"))
            .filter(|t| !t.contains("MX Master") && !t.contains("本機"))
            .collect();
        assert_eq!(
            details,
            [
                "[center]已連線",
                "[center]已連線",
                "[center]剩餘 2 小時 5 分"
            ]
        );
        // 充電中且 100% 為「已充飽」
        let mut full = batch.clone();
        if let Some(devices) = full.wireless_devices.as_mut() {
            devices[0].percent = 100;
            devices[0].charging = true;
        }
        assert!(widget.on_telemetry(&full));
        let xl = widget.on_render_flat(&FrameContext::for_size(
            WidgetSize::XLarge6x4,
            ThemeMode::Dark,
            1.0,
        ));
        assert!(texts_of(&xl).contains(&"[center]已充飽"));
        // 4×4 清單列右側為同一套狀態文字（百分比只在環下，不重複）
        let large = widget.on_render_flat(&FrameContext::for_size(
            WidgetSize::Large4x4,
            ThemeMode::Dark,
            1.0,
        ));
        assert_eq!(
            texts_of(&large),
            [
                "電池",
                "70%",
                "80%",
                "100%",
                "[bolt]",
                "MX Master 3S",
                "已連線",
                "本機",
                "剩餘 2 小時 5 分",
                "AirPods Pro",
                "已充飽"
            ]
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

    const ALL_SIZES: [WidgetSize; 4] = [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ];

    fn render_texts(nodes: &[deskkit_sdk::FlatUiNode]) -> Vec<String> {
        nodes
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Text { content, .. } => Some(content.clone()),
                _ => None,
            })
            .collect()
    }

    /// 初始狀態（首筆遙測前）：四個尺寸都是「等待資料」載入狀態——
    /// 次要色說明文字 + 圓心「--」的佔位圓環，不以 0 或空值冒充，
    /// 且與空狀態（裝置圖示佔位圓環、無說明文字）明確區分。
    #[test]
    fn initial_state_is_loading_until_first_telemetry() {
        let widget = BatteryWidget::default();
        for size in ALL_SIZES {
            let nodes = widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            assert_titled(&nodes);
            let texts = render_texts(&nodes);
            assert!(
                texts.iter().any(|t| t == "等待資料"),
                "size={size:?} should show loading caption, got {texts:?}"
            );
            let rings: Vec<&str> = nodes
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::RingGauge { value_text, .. } => Some(value_text.as_str()),
                    _ => None,
                })
                .collect();
            assert!(
                rings.iter().all(|v| *v == "--"),
                "size={size:?} loading rings must show '--', got {rings:?}"
            );
            assert!(
                !rings.is_empty(),
                "size={size:?} loading should have placeholder rings"
            );
        }
    }

    /// 首筆樣本到達後：四個尺寸恢復正常版面，「等待資料」消失、
    /// 顯示實際電量百分比（2×2 只列電量最低的兩台，故以該兩台的百分比驗證）。
    #[test]
    fn normal_render_after_first_telemetry_sample() {
        let mut widget = BatteryWidget::default();
        assert!(widget.on_telemetry(&sample_batch()));
        for size in ALL_SIZES {
            let nodes = widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            assert_titled(&nodes);
            let texts = render_texts(&nodes);
            assert!(
                !texts.iter().any(|t| t == "等待資料"),
                "size={size:?} should not still be loading, got {texts:?}"
            );
            assert!(
                !nodes.iter().any(|n| matches!(
                    &n.kind,
                    FlatNodeKind::RingGauge { value_text, .. } if value_text == "--"
                )),
                "size={size:?} should not still show loading rings"
            );
            // sample_batch：本機 90%、滑鼠 12%、耳機 15%；任何尺寸都應出現實際百分比
            let mut percents: Vec<String> =
                texts.iter().filter(|t| t.ends_with('%')).cloned().collect();
            percents.extend(nodes.iter().filter_map(|n| match &n.kind {
                FlatNodeKind::RingGauge { value_text, .. }
                | FlatNodeKind::ProgressBar { value_text, .. }
                    if value_text.ends_with('%') =>
                {
                    Some(value_text.clone())
                }
                _ => None,
            }));
            assert!(
                percents
                    .iter()
                    .any(|p| p == "12%" || p == "15%" || p == "90%"),
                "size={size:?} should show real battery percents, got {texts:?}"
            );
        }
    }

    /// 遙測到達但這台電腦沒有電池（桌機 `percent: None`）且無無線週邊：
    /// 空狀態（裝置圖示佔位圓環、無「等待資料」），與載入狀態明確區分。
    #[test]
    fn empty_state_when_telemetry_arrives_without_battery() {
        let mut widget = BatteryWidget::default();
        let batch = MaskedTelemetryBatch {
            battery: Some(BatterySnapshot {
                percent: None,
                ..BatterySnapshot::default()
            }),
            wireless_devices: Some(Vec::new()),
            ..MaskedTelemetryBatch::default()
        };
        assert!(widget.on_telemetry(&batch));
        for size in ALL_SIZES {
            let nodes = widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            assert_titled(&nodes);
            let texts = render_texts(&nodes);
            assert!(
                !texts.iter().any(|t| t == "等待資料"),
                "size={size:?} should not be loading once telemetry arrived, got {texts:?}"
            );
            let rings: Vec<&str> = nodes
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::RingGauge { value_text, .. } => Some(value_text.as_str()),
                    _ => None,
                })
                .collect();
            assert!(
                !rings.contains(&"--"),
                "size={size:?} should not show loading rings, got {rings:?}"
            );
            assert!(
                rings.iter().any(|v| v.starts_with('[')),
                "size={size:?} should show empty-state device rings, got {rings:?}"
            );
        }
    }
}
