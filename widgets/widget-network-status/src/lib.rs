//! 官方內建小工具：網路狀態（即時上下傳速度 / 雙線自適應曲線 / 單位切換 / 直播隱私模式）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    AlignMode, FlatNodeKind, FlatUiNode, FrameContext, MaskedTelemetryBatch, RingBuffer,
    SemanticColor, UiNode, Widget, WidgetSize, host_clipboard_write_text,
};

const HISTORY_LEN: usize = 40;

/// 網速顯示單位（位元組速率 `KB/s` / `MB/s` 或位元速率 `Kbps` / `Mbps`）。
///
/// 位元組速率沿用 Windows 慣例：以 1024 為進位計算，標籤顯示為 `KB/s` / `MB/s`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeedUnit {
    /// 位元組速率 (`KB/s`, `MB/s`；以 1024 進位計算)
    BinaryBytesPerSec,
    /// 十進位位元速率 (`Kbps`, `Mbps`)
    DecimalBitsPerSec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NetworkStyle {
    Sparkline,
    SpeedGauges,
    CompactCards,
}

/// 網路狀態小工具實例狀態。
#[derive(Debug)]
pub struct NetworkStatusWidget {
    config_memory: deskkit_sdk::ConfigMemory,
    interface_name: String,
    connected: bool,
    rx_bytes_per_sec: u64,
    tx_bytes_per_sec: u64,
    peak_rx_bps: u64,
    peak_tx_bps: u64,
    local_ipv4: Option<String>,
    wifi_ssid: Option<String>,
    latency_ms: Option<f32>,
    unit: SpeedUnit,
    style: NetworkStyle,
    privacy_mask: bool,
    rx_history: RingBuffer<f32, HISTORY_LEN>,
    tx_history: RingBuffer<f32, HISTORY_LEN>,
}

/// 可被卡片動作改變的設定鍵：只在設定值與上次收到的不同時才套用（見 `deskkit_sdk::ConfigMemory`），
/// 宿主推送內容沒變的完整設定時，不把卡片上切換過的狀態改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &["display_style", "decimal_bits", "privacy_mask"];

impl Default for NetworkStatusWidget {
    fn default() -> Self {
        Self {
            config_memory: deskkit_sdk::ConfigMemory::default(),
            interface_name: String::from("偵測中"),
            connected: false,
            rx_bytes_per_sec: 0,
            tx_bytes_per_sec: 0,
            peak_rx_bps: 0,
            peak_tx_bps: 0,
            local_ipv4: None,
            wifi_ssid: None,
            latency_ms: None,
            unit: SpeedUnit::BinaryBytesPerSec,
            style: NetworkStyle::Sparkline,
            privacy_mask: false,
            rx_history: RingBuffer::new(),
            tx_history: RingBuffer::new(),
        }
    }
}

impl NetworkStatusWidget {
    /// 依目前單位模式格式化網速（位元組速率 `KB/s`/`MB/s` 或位元速率 `Kbps`/`Mbps`）。
    #[must_use]
    pub fn format_speed(&self, bytes_per_sec: u64) -> String {
        #[allow(clippy::cast_precision_loss)]
        match self.unit {
            SpeedUnit::BinaryBytesPerSec => {
                let bps = bytes_per_sec as f64;
                if bps >= 1024.0 * 1024.0 {
                    format!("{:.2} MB/s", bps / (1024.0 * 1024.0))
                } else {
                    format!("{:.0} KB/s", bps / 1024.0)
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

    /// 大數字用的精簡速率 `(數值, 單位)`：數值至多 4 個字元（如 `1.76`、`14.8`、`113`），
    /// 確保焦點數字在最小卡片也不會溢出。
    fn compact_speed(&self, bytes_per_sec: u64) -> (String, &'static str) {
        #[allow(clippy::cast_precision_loss)]
        let (value, unit) = match self.unit {
            SpeedUnit::BinaryBytesPerSec => {
                let bps = bytes_per_sec as f64;
                if bps >= 1024.0 * 1024.0 {
                    (bps / (1024.0 * 1024.0), "MB/s")
                } else {
                    (bps / 1024.0, "KB/s")
                }
            }
            SpeedUnit::DecimalBitsPerSec => {
                let bits = (bytes_per_sec as f64) * 8.0;
                if bits >= 1_000_000.0 {
                    (bits / 1_000_000.0, "Mbps")
                } else {
                    (bits / 1_000.0, "Kbps")
                }
            }
        };
        let is_small_unit = matches!(unit, "KB/s" | "Kbps");
        let number = if is_small_unit || value >= 99.95 {
            format!("{value:.0}")
        } else if value >= 9.995 {
            format!("{value:.1}")
        } else {
            format!("{value:.2}")
        };
        (number, unit)
    }

    fn apply_config(&mut self, config: &str) {
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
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
                    "display_style" => {
                        self.style = match val {
                            "speed_gauges" => NetworkStyle::SpeedGauges,
                            "compact_cards" => NetworkStyle::CompactCards,
                            _ => NetworkStyle::Sparkline,
                        };
                    }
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
            || self.local_ipv4 != net.local_ipv4
            || self.wifi_ssid != net.wifi_ssid;

        self.connected = net.is_connected;
        self.rx_bytes_per_sec = net.rx_bytes_per_sec;
        self.tx_bytes_per_sec = net.tx_bytes_per_sec;
        self.peak_rx_bps = self.peak_rx_bps.max(net.rx_bytes_per_sec);
        self.peak_tx_bps = self.peak_tx_bps.max(net.tx_bytes_per_sec);
        self.local_ipv4.clone_from(&net.local_ipv4);
        self.wifi_ssid.clone_from(&net.wifi_ssid);
        self.latency_ms = net.latency_ms;
        if !net.interface_name.is_empty() {
            self.interface_name.clone_from(&net.interface_name);
        }

        #[allow(clippy::cast_precision_loss)]
        {
            self.rx_history.push(net.rx_bytes_per_sec as f32);
            self.tx_history.push(net.tx_bytes_per_sec as f32);
        }

        // 僅在狀態變動或有非零流量推動曲線時才標記 dirty，靜止 0 KB/s 時維持 0 FPS 省電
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
            "cycle_style" => {
                self.style = match self.style {
                    NetworkStyle::Sparkline => NetworkStyle::SpeedGauges,
                    NetworkStyle::SpeedGauges => NetworkStyle::CompactCards,
                    NetworkStyle::CompactCards => NetworkStyle::Sparkline,
                };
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

    /// 含按鈕的標題列改為頂端對齊：標題文字不被按鈕高度往下推，與其他卡片的標題同高。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        top_align_header_rows(&mut flat);
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => match self.style {
                NetworkStyle::Sparkline => self.render_medium(),
                NetworkStyle::SpeedGauges => self.render_medium_gauges(),
                NetworkStyle::CompactCards => self.render_medium_cards(),
            },
            WidgetSize::Large4x4 => self.render_large(),
            WidgetSize::XLarge6x4 => self.render_xlarge(),
        }
    }
}

/// 速率大數字：數值後接約 0.45 倍字級、次要色的單位。
///
/// 橫列只能垂直置中；字級夠大時在單位上方墊一個空白文字，把單位往下推到數字基線。
fn speed_number(number: String, unit: &str, size: f32) -> UiNode {
    let unit_node = UiNode::caption(unit, (size * 0.45).round().max(11.0), false);
    let unit_slot = if size >= 33.0 {
        UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::caption("", size * 0.346, false), unit_node],
        }
    } else {
        unit_node
    };
    UiNode::HStack {
        gap: 5.0,
        padding: 0.0,
        children: vec![
            UiNode::Text {
                content: number,
                size,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: true,
                ellipsis: false,
            },
            unit_slot,
            UiNode::Spacer,
        ],
    }
}

/// 把卡片第一列的標題列（複製鈕或 6×4 左欄墊高空白所在的橫列）改為頂端對齊。
///
/// 橫列預設垂直置中：列內有 30 DIP 高的按鈕時，17 DIP 高的標題會被往下推約 6.5 DIP，
/// 與沒有按鈕的卡片標題不在同一高度。
fn top_align_header_rows(flat: &mut [FlatUiNode]) {
    let header_rows: Vec<u32> = flat
        .iter()
        .filter(|n| {
            matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == "copy_ip")
                || matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == TITLE_PAD)
        })
        .filter_map(|n| n.parent)
        .collect();
    for node in flat.iter_mut() {
        if header_rows.contains(&node.id) && matches!(node.kind, FlatNodeKind::HStack) {
            node.style.align = AlignMode::Start;
        }
    }
}

/// 6×4 左欄標題列尾端的空白：與右欄按鈕等高，左右兩欄首列因此等高。
const TITLE_PAD: &str = " ";

/// 把 11 DIP 小字墊成與 13 DIP 標題同高的一格：標題列頂端對齊時，小字仍與標題文字垂直置中。
fn title_line(node: UiNode) -> UiNode {
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![node, UiNode::caption("", 13.0, false)],
    }
}

/// 純圖示膠囊按鈕。
fn symbol_button(action_id: &str, icon: &str) -> UiNode {
    UiNode::Button {
        action_id: action_id.to_string(),
        label: String::new(),
        icon: Some(icon.to_string()),
    }
}

/// 「標籤 …… 數值」純數字列（峰值與延遲沒有上限語意，不使用進度條）。
fn stat_row(label: &str, value: String) -> UiNode {
    UiNode::HStack {
        gap: 8.0,
        padding: 0.0,
        children: vec![
            UiNode::caption(label, 12.0, false),
            UiNode::Spacer,
            UiNode::Text {
                content: value,
                size: 12.0,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: true,
                ellipsis: false,
            },
        ],
    }
}

impl NetworkStatusWidget {
    /// 標題：連線類型或 Wi-Fi 名稱（純文字、不帶前置圖示，也不以 IP 位址作為標題）。
    fn title_node(&self) -> UiNode {
        let lower = self.interface_name.to_ascii_lowercase();
        let is_wifi = self.wifi_ssid.is_some()
            || lower.contains("wi-fi")
            || lower.contains("wifi")
            || lower.contains("wlan")
            || lower.contains("wireless");
        let name = if !self.connected {
            "未連線".to_string()
        } else if let Some(ssid) = self.wifi_ssid.as_deref().filter(|s| !s.is_empty()) {
            ssid.to_string()
        } else if is_wifi {
            "Wi-Fi".to_string()
        } else if lower.contains("ethernet") || self.interface_name.contains("乙太") {
            "乙太網路".to_string()
        } else {
            self.interface_name.clone()
        };
        UiNode::Text {
            content: name,
            size: 13.0,
            weight: 600,
            color: if self.connected {
                SemanticColor::Primary
            } else {
                SemanticColor::Secondary
            },
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 次要小字：本機 IP（隱私模式下遮蔽）；未連線或無位址時回傳 `None`。
    fn ip_caption(&self) -> Option<UiNode> {
        if !self.connected {
            return None;
        }
        let ip = self.local_ipv4.as_deref()?;
        let shown = if self.privacy_mask {
            "••••"
        } else {
            ip
        };
        Some(UiNode::caption(shown, 11.0, true))
    }

    fn header_row(&self) -> UiNode {
        let mut children = vec![self.title_node(), UiNode::Spacer];
        children.extend(self.ip_caption());
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children,
        }
    }

    /// 速率區塊：小字標籤在上，下方為大數字 + 小字單位。
    fn speed_block(label: &str, (number, unit): (String, &str), number_size: f32) -> UiNode {
        UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![
                UiNode::caption(label, 11.0, false),
                speed_number(number, unit, number_size),
            ],
        }
    }

    /// 下載與上傳並列的速率列：兩欄等寬、同字級，數字落在同一條基線上。
    fn speeds_row(&self, number_size: f32) -> UiNode {
        UiNode::HStack {
            gap: 16.0,
            padding: 0.0,
            children: vec![
                Self::speed_block(
                    "[down] 下載",
                    self.compact_speed(self.rx_bytes_per_sec),
                    number_size,
                ),
                Self::speed_block(
                    "[up] 上傳",
                    self.compact_speed(self.tx_bytes_per_sec),
                    number_size,
                ),
            ],
        }
    }

    fn chart(&self) -> UiNode {
        UiNode::Sparkline {
            points: self.rx_history.to_ordered_vec(),
            secondary: Some(self.tx_history.to_ordered_vec()),
            auto_scale: true,
            color: SemanticColor::Accent,
        }
    }

    fn stat_rows(&self) -> Vec<UiNode> {
        let mut rows = vec![
            stat_row("下載峰值", self.format_speed(self.peak_rx_bps)),
            stat_row("上傳峰值", self.format_speed(self.peak_tx_bps)),
        ];
        if let Some(ms) = self.latency_ms {
            rows.push(stat_row("延遲", format!("{ms:.0} ms")));
        }
        rows
    }

    fn render_small(&self) -> UiNode {
        let (rx_number, rx_unit) = self.compact_speed(self.rx_bytes_per_sec);
        let (tx_number, tx_unit) = self.compact_speed(self.tx_bytes_per_sec);
        UiNode::VStack {
            gap: 2.0,
            padding: 16.0,
            children: vec![
                self.title_node(),
                UiNode::Spacer,
                UiNode::caption("[down] 下載", 11.0, false),
                speed_number(rx_number, rx_unit, 34.0),
                UiNode::caption(format!("[up] {tx_number} {tx_unit}"), 12.0, true),
            ],
        }
    }

    fn render_medium(&self) -> UiNode {
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children: vec![self.header_row(), self.speeds_row(34.0), self.chart()],
        }
    }

    /// 「速度圓環」樣式（4×2）：流量沒有上限，圓環的滿刻度會誤導，
    /// 因此改為下載、上傳各一欄的「大數字 + 迷你走勢線」，與 4×4 / 6×4 的呈現一致。
    fn render_medium_gauges(&self) -> UiNode {
        let lane = |label: &str, bps: u64, history: Vec<f32>, color: SemanticColor| {
            let (number, unit) = self.compact_speed(bps);
            UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![
                    UiNode::caption(label, 11.0, false),
                    speed_number(number, unit, 28.0),
                    UiNode::Sparkline {
                        points: history,
                        secondary: None,
                        auto_scale: true,
                        color,
                    },
                ],
            }
        };
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children: vec![
                self.header_row(),
                UiNode::HStack {
                    gap: 16.0,
                    padding: 0.0,
                    children: vec![
                        lane(
                            "[down] 下載",
                            self.rx_bytes_per_sec,
                            self.rx_history.to_ordered_vec(),
                            SemanticColor::Accent,
                        ),
                        lane(
                            "[up] 上傳",
                            self.tx_bytes_per_sec,
                            self.tx_history.to_ordered_vec(),
                            SemanticColor::Success,
                        ),
                    ],
                },
            ],
        }
    }

    /// 精簡數字樣式：速率與峰值皆為純數字。
    fn render_medium_cards(&self) -> UiNode {
        let mut children = vec![self.header_row(), self.speeds_row(32.0), UiNode::Spacer];
        children.extend(self.stat_rows().into_iter().take(2));
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children,
        }
    }

    fn render_large(&self) -> UiNode {
        // 標題列右側為 IP 位址與複製鈕（與 6x4 一致），複製鈕不孤懸於卡片底部
        let mut header = vec![self.title_node(), UiNode::Spacer];
        header.extend(self.ip_caption().map(title_line));
        header.push(symbol_button("copy_ip", "copy"));
        let mut children = vec![
            UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: header,
            },
            // 下載、上傳同為 36 DIP：四位數加單位（如「1022 KB/s」）仍放得進半張卡片
            self.speeds_row(36.0),
            self.chart(),
        ];
        children.extend(self.stat_rows());
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children,
        }
    }

    fn render_xlarge(&self) -> UiNode {
        // 速率區塊包一層橫列：只佔內容高度
        let block = |label: &str, speed: (String, &'static str), size: f32| UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![Self::speed_block(label, speed, size)],
        };
        // 左欄：標題（墊一個與右上按鈕等高的空白，使左右兩欄首列等高）、
        // 下載與上傳兩組上下緊排（組間距 16 DIP），峰值統計貼齊欄底
        let mut stats = vec![UiNode::Spacer];
        stats.extend(self.stat_rows());
        let left = vec![
            UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![
                    self.title_node(),
                    UiNode::Spacer,
                    UiNode::caption(TITLE_PAD, 22.0, false),
                ],
            },
            block(
                "[down] 下載",
                self.compact_speed(self.rx_bytes_per_sec),
                52.0,
            ),
            block("[up] 上傳", self.compact_speed(self.tx_bytes_per_sec), 34.0),
            UiNode::VStack {
                gap: 6.0,
                padding: 0.0,
                children: stats,
            },
        ];

        // 右欄：標題列右側為 IP 位址與複製鈕（與 4x2 / 4x4 的標題列一致），其下走勢圖撐滿全高
        let mut header = vec![UiNode::Spacer];
        header.extend(self.ip_caption().map(title_line));
        header.push(symbol_button("copy_ip", "copy"));
        let right = vec![
            UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: header,
            },
            self.chart(),
        ];
        UiNode::HStack {
            gap: 20.0,
            padding: 16.0,
            children: vec![
                UiNode::VStack {
                    gap: 16.0,
                    padding: 0.0,
                    children: left,
                },
                UiNode::VStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: right,
                },
            ],
        }
    }
}

deskkit_sdk::export_widget!(NetworkStatusWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{NetworkSnapshot, ThemeMode};

    use super::*;

    fn assert_wide_header_holds_ip(flat: &[deskkit_sdk::FlatUiNode]) {
        // 6x4：IP 位址在右欄標題列（緊鄰複製鈕），不夾在左欄標題與「下載」之間
        let parent_of = |pred: &dyn Fn(&deskkit_sdk::FlatNodeKind) -> bool| {
            flat.iter().find(|n| pred(&n.kind)).and_then(|n| n.parent)
        };
        let ip_row = parent_of(&|k| {
            matches!(k, deskkit_sdk::FlatNodeKind::Text { content, size, .. }
                if (*size - 11.0).abs() < 0.01
                    && (content.contains('.') || content.contains('•'))
                    && !content.contains('/'))
        });
        // IP 小字包在與標題同高的一格內，該格與複製鈕同在標題列
        let ip_row = ip_row
            .and_then(|slot| flat.iter().find(|n| n.id == slot))
            .and_then(|slot| slot.parent);
        let copy_row = parent_of(&|k| matches!(k, deskkit_sdk::FlatNodeKind::Button { .. }));
        let download_block = parent_of(
            &|k| matches!(k, deskkit_sdk::FlatNodeKind::Text { content, .. } if content == "[down] 下載"),
        );
        assert!(copy_row.is_some());
        assert_eq!(ip_row, copy_row);
        assert_ne!(ip_row, download_block);
    }

    fn assert_medium_styles_never_use_rings(widget: &mut NetworkStatusWidget, ctx: &FrameContext) {
        // 4x2 任何樣式都不使用圓環（流量無上限）；「速度圓環」樣式為兩欄大數字 + 迷你走勢線
        for style in ["sparkline", "speed_gauges", "compact_cards"] {
            assert!(
                widget
                    .on_config_changed(&format!("display_style = {style}"))
                    .is_ok()
            );
            let flat = widget.on_render(ctx).to_flat_nodes();
            assert!(!flat.iter().any(|n| matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::RingGauge { .. }
                    | deskkit_sdk::FlatNodeKind::ArcGauge { .. }
            )));
            let sparks = flat
                .iter()
                .filter(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::Sparkline { .. }))
                .count();
            assert_eq!(
                sparks,
                match style {
                    "sparkline" => 1,
                    "speed_gauges" => 2,
                    _ => 0,
                },
                "{style}"
            );
        }
        assert!(
            widget
                .on_config_changed("display_style = sparkline")
                .is_ok()
        );
    }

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
        assert_eq!(widget.format_speed(2 * 1024 * 1024), "2.00 MB/s");

        assert!(widget.on_action("toggle_unit"));
        assert_eq!(widget.format_speed(1_000_000), "8.00 Mbps");

        // 焦點大數字至多 4 個字元，極端速率在 2x2 也不溢出
        assert_eq!(
            widget.compact_speed(1_000_000),
            ("8.00".to_string(), "Mbps")
        );
        assert_eq!(
            widget.compact_speed(14_000_000),
            ("112".to_string(), "Mbps")
        );
        assert!(widget.on_action("toggle_unit"));
        assert_eq!(
            widget.compact_speed(118 * 1024 * 1024),
            ("118".to_string(), "MB/s")
        );
        assert_eq!(
            widget.compact_speed(12 * 1024 * 1024 + 512 * 1024),
            ("12.5".to_string(), "MB/s")
        );
        assert_eq!(
            widget.compact_speed(1_047_000),
            ("1022".to_string(), "KB/s")
        );

        // 標題為連線類型，IP 僅為次要小字（13 以下、次要色）
        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let flat = widget.on_render(&ctx).to_flat_nodes();
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, weight: 600, .. } if content == "Wi-Fi"
        )));
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, color: SemanticColor::Secondary, .. }
                if content == "192.168.1.50"
        )));

        // 隱私模式：所有尺寸皆不得出現 IP 位址
        assert!(widget.on_action("toggle_privacy"));
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let flat = widget.on_render(&ctx).to_flat_nodes();
            assert!(!flat.iter().any(|n| matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::Text { content, .. } if content.contains("192.168")
            )));
        }
        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        assert!(
            widget
                .on_render(&ctx)
                .to_flat_nodes()
                .iter()
                .any(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::Text { content, .. } if content.contains("••••")
                ))
        );

        assert_medium_styles_never_use_rings(&mut widget, &ctx);

        // 大尺寸卡面只留一顆複製 IP 鈕（單位與隱私切換改由設定與動作觸發），且峰值不以進度條呈現
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let buttons: Vec<String> = widget
                .on_render(&ctx)
                .to_flat_nodes()
                .into_iter()
                .filter_map(|n| match n.kind {
                    deskkit_sdk::FlatNodeKind::Button { action_id, .. } => Some(action_id),
                    _ => None,
                })
                .collect();
            assert_eq!(buttons, ["copy_ip"], "{size:?}");
        }
        let ctx = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        let flat = widget.on_render(&ctx).to_flat_nodes();
        assert!(
            !flat
                .iter()
                .any(|n| matches!(&n.kind, deskkit_sdk::FlatNodeKind::ProgressBar { .. }))
        );

        assert_wide_header_holds_ip(&flat);
    }

    #[test]
    fn download_and_upload_share_one_size_and_header_is_top_aligned() {
        let mut widget = NetworkStatusWidget::default();
        assert!(widget.on_telemetry(&MaskedTelemetryBatch {
            timestamp_ms: 1000,
            network: Some(NetworkSnapshot {
                interface_name: "Ethernet".to_string(),
                is_connected: true,
                rx_bytes_per_sec: 2 * 1024 * 1024,
                tx_bytes_per_sec: 512 * 1024,
                wifi_ssid: None,
                wifi_signal_pct: None,
                latency_ms: None,
                local_ipv4: Some("192.168.1.50".to_string()),
            }),
            ..MaskedTelemetryBatch::default()
        }));
        // 4x2 / 4x4：下載與上傳的數值同字級（單位亦同），並列在同一列
        for size in [WidgetSize::Medium4x2, WidgetSize::Large4x4] {
            let flat = widget.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0));
            let size_of = |wanted: &str| {
                flat.iter().find_map(|n| match &n.kind {
                    FlatNodeKind::Text { content, size, .. } if content == wanted => Some(*size),
                    _ => None,
                })
            };
            let (down, up) = (size_of("2.00"), size_of("512"));
            assert!(down.is_some() && down == up, "{size:?}: {down:?} {up:?}");
            assert_eq!(size_of("MB/s"), size_of("KB/s"), "{size:?}");
        }
        // 4x4 / 6x4：含複製鈕的標題列頂端對齊，標題不被按鈕高度往下推
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let flat = widget.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0));
            let title_row = flat
                .iter()
                .find(|n| matches!(&n.kind, FlatNodeKind::Text { weight: 600, .. }))
                .and_then(|n| n.parent)
                .and_then(|id| flat.iter().find(|n| n.id == id));
            assert!(
                title_row.is_some_and(|n| n.style.align == AlignMode::Start),
                "{size:?}"
            );
            let button_row = flat
                .iter()
                .find(|n| matches!(n.kind, FlatNodeKind::Button { .. }))
                .and_then(|n| n.parent)
                .and_then(|id| flat.iter().find(|n| n.id == id));
            assert!(
                button_row.is_some_and(|n| n.style.align == AlignMode::Start),
                "{size:?}"
            );
        }
    }
}
