//! 網路狀態：目前連線的下載與上傳速度、延遲與區域網路 IP。

use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_PADDING_DIP, FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP,
    MaskedTelemetryBatch, NetworkSnapshot, SemanticColor, UiNode, WidgetSize,
    host_clipboard_write_text,
};

use crate::shared::{
    DOWNLOAD, Flow, FlowHistory, Rate, SIDE_WIDTH, UPLOAD, WIDE_SIDE_WIDTH, colored, column,
    detail_row, flow_hero, flow_line, flow_pair, header, note, peak_note, row, secondary,
    side_and_main, title,
};

/// 複製圓鍵的邊長 (DIP)：宿主純圖示鈕的高度，同寬即為圓形。
const COPY_KEY_DIP: f32 = 30.0;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Style {
    /// 雙線合併走勢
    #[default]
    Merged,
    /// 下載、上傳各一張走勢
    Lanes,
    /// 數字為主
    Stats,
}

/// 網路狀態模式的狀態。
#[derive(Debug, Default)]
pub struct Network {
    /// 最近一筆遙測；`None` 表示尚未收到（與「已斷線」不同）
    net: Option<NetworkSnapshot>,
    peak_rx: u64,
    peak_tx: u64,
    use_bits: bool,
    privacy_mask: bool,
    style: Style,
    history: FlowHistory,
}

impl Network {
    /// 套用一個設定值。
    pub fn configure(&mut self, key: &str, value: &str) {
        let on = matches!(value, "true" | "1");
        match key {
            "decimal_bits" => self.use_bits = on,
            "privacy_mask" => self.privacy_mask = on,
            "network_display_style" => {
                self.style = match value {
                    "speed_gauges" => Style::Lanes,
                    "compact_cards" => Style::Stats,
                    _ => Style::Merged,
                };
            }
            _ => {}
        }
    }

    /// 接收網路遙測；沒有流量且內容未變時不重繪。
    pub fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let Some(net) = &batch.network else {
            return false;
        };
        let (rx, tx) = (net.rx_bytes_per_sec, net.tx_bytes_per_sec);
        // 延遲每次探測都略有跳動，單獨變化時等下一次重繪一起更新
        let changed = self.net.as_ref().is_none_or(|old| {
            old.is_connected != net.is_connected
                || old.rx_bytes_per_sec != rx
                || old.tx_bytes_per_sec != tx
                || old.interface_name != net.interface_name
                || old.local_ipv4 != net.local_ipv4
                || old.wifi_ssid != net.wifi_ssid
        });
        self.net = Some(net.clone());
        self.peak_rx = self.peak_rx.max(rx);
        self.peak_tx = self.peak_tx.max(tx);
        self.history.push(rx, tx);
        changed || self.history.len() <= 2 || rx >= 1024 || tx >= 1024
    }

    /// 處理卡片動作。
    pub fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "toggle_unit" => {
                self.use_bits = !self.use_bits;
                true
            }
            "cycle_network_style" => {
                self.style = match self.style {
                    Style::Merged => Style::Lanes,
                    Style::Lanes => Style::Stats,
                    Style::Stats => Style::Merged,
                };
                true
            }
            "copy_ip" => {
                if let Some(ip) = self.connected().and_then(|n| n.local_ipv4.as_deref()) {
                    // 失敗時卡片沒有可回饋的位置；宿主會記錄原因
                    let _ = host_clipboard_write_text(ip);
                }
                false
            }
            _ => false,
        }
    }

    /// 已連線時的遙測。
    fn connected(&self) -> Option<&NetworkSnapshot> {
        self.net.as_ref().filter(|n| n.is_connected)
    }

    fn rate(&self, bytes_per_sec: u64) -> Rate {
        if self.net.is_none() {
            Rate::waiting()
        } else if self.use_bits {
            Rate::bits(bytes_per_sec)
        } else {
            Rate::bytes(bytes_per_sec)
        }
    }

    fn download(&self) -> Rate {
        self.rate(self.net.as_ref().map_or(0, |n| n.rx_bytes_per_sec))
    }

    fn upload(&self) -> Rate {
        self.rate(self.net.as_ref().map_or(0, |n| n.tx_bytes_per_sec))
    }

    /// 連線名稱：Wi-Fi 名稱或連線類型；隱私模式只顯示類型。
    fn name(&self) -> String {
        let Some(net) = &self.net else {
            return "網路狀態".to_string();
        };
        if !net.is_connected {
            return "未連線".to_string();
        }
        let ssid = net.wifi_ssid.as_deref().filter(|s| !s.is_empty());
        let lower = net.interface_name.to_ascii_lowercase();
        let is_wifi = net.wifi_ssid.is_some()
            || ["wi-fi", "wifi", "wlan", "wireless"]
                .iter()
                .any(|w| lower.contains(w));
        match ssid {
            Some(ssid) if !self.privacy_mask => ssid.to_string(),
            _ if is_wifi => "Wi-Fi".to_string(),
            _ if lower.contains("ethernet") || net.interface_name.contains("乙太") => {
                "乙太網路".to_string()
            }
            _ if net.interface_name.is_empty() => "網路".to_string(),
            _ => net.interface_name.clone(),
        }
    }

    /// 標題列右側：等待中／已斷線的狀態，連線時為走勢圖的峰值刻度。
    fn header(&self) -> UiNode {
        let trailing = match &self.net {
            None => Some(note("等待資料")),
            Some(net) if !net.is_connected => Some(colored(
                "已斷線",
                FONT_CAPTION_MIN_DIP,
                SemanticColor::Danger,
            )),
            Some(_) => self.history.peak().map(|peak| peak_note(&self.rate(peak))),
        };
        header(title(self.name()), trailing)
    }

    fn latency(&self) -> Option<String> {
        self.connected()
            .and_then(|n| n.latency_ms)
            .map(|ms| format!("{ms:.0} ms"))
    }

    fn ip(&self) -> Option<&str> {
        let ip = self.connected()?.local_ipv4.as_deref()?;
        Some(if self.privacy_mask {
            "••••"
        } else {
            ip
        })
    }

    /// 區域網路 IP 與緊鄰的複製鍵；`leading` 為列首文字。
    fn ip_row(&self, leading: Option<UiNode>) -> Option<UiNode> {
        let ip = self.ip()?;
        let mut children: Vec<UiNode> = leading.into_iter().collect();
        children.push(UiNode::Spacer);
        children.push(UiNode::Text {
            content: ip.to_string(),
            size: FONT_SECONDARY_MIN_DIP,
            weight: 500,
            color: SemanticColor::Primary,
            tabular_nums: true,
            ellipsis: false,
        });
        children.push(
            UiNode::Button {
                action_id: "copy_ip".to_string(),
                label: String::new(),
                icon: Some("copy".to_string()),
            }
            .with_width(COPY_KEY_DIP),
        );
        Some(row(CARD_GAP_COMPACT_DIP, children))
    }

    fn latency_note(&self) -> Option<UiNode> {
        self.latency().map(|ms| secondary(format!("延遲 {ms}")))
    }

    /// 4×4 底列：延遲在左、IP 與複製鍵在右；兩者缺一時只顯示另一項。
    fn footer(&self) -> Option<UiNode> {
        self.ip_row(self.latency_note())
            .or_else(|| self.latency_note())
    }

    /// 統計列：兩個方向的最高速率與延遲。
    fn stats(&self) -> Vec<UiNode> {
        let mut rows = vec![
            detail_row("最高下載", self.rate(self.peak_rx).text()),
            detail_row("最高上傳", self.rate(self.peak_tx).text()),
        ];
        rows.extend(self.latency().map(|ms| detail_row("延遲", ms)));
        rows
    }

    /// 上下兩條通道：左為速率（固定寬度），右為共用刻度的走勢圖。
    fn lanes(&self, width: f32, gap: f32, number: f32) -> Vec<UiNode> {
        let sides: [(Flow, Rate, u64); 2] = [
            (DOWNLOAD, self.download(), self.peak_rx),
            (UPLOAD, self.upload(), self.peak_tx),
        ];
        sides
            .into_iter()
            .zip(self.history.lane_charts())
            .map(|((flow, rate, peak), chart)| {
                let mut side = vec![UiNode::Spacer];
                side.extend(flow_hero(flow, &rate, number));
                side.push(note(format!("最高 {}", self.rate(peak).text())));
                side.push(UiNode::Spacer);
                side_and_main(width, gap, side, vec![chart])
            })
            .collect()
    }

    /// 依尺寸與風格產生版面。
    pub fn render(&self, size: WidgetSize) -> UiNode {
        let children = match size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => self.render_medium(),
            WidgetSize::Large4x4 => self.render_large(),
            WidgetSize::XLarge6x4 => self.render_xlarge(),
        };
        UiNode::VStack {
            gap: match size {
                WidgetSize::Small2x2 => 3.0,
                WidgetSize::Medium4x2 => 4.0,
                WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => CARD_GAP_COMPACT_DIP,
            },
            padding: CARD_PADDING_DIP,
            children,
        }
    }

    fn render_small(&self) -> Vec<UiNode> {
        let mut children = vec![title(self.name())];
        children.extend(flow_hero(DOWNLOAD, &self.download(), 28.0));
        children.push(flow_line(UPLOAD, &self.upload()));
        children.push(UiNode::Spacer);
        children.push(match &self.net {
            None => note("等待資料"),
            Some(net) if !net.is_connected => {
                colored("已斷線", FONT_CAPTION_MIN_DIP, SemanticColor::Danger)
            }
            Some(_) => note(self.latency().map_or_else(
                || self.ip().unwrap_or("已連線").to_string(),
                |ms| format!("延遲 {ms}"),
            )),
        });
        children
    }

    fn render_medium(&self) -> Vec<UiNode> {
        let mut children = vec![self.header()];
        match self.style {
            Style::Merged => {
                let mut side = flow_hero(DOWNLOAD, &self.download(), 32.0);
                side.push(flow_line(UPLOAD, &self.upload()));
                side.push(UiNode::Spacer);
                side.extend(self.latency().map(|ms| {
                    colored(
                        format!("延遲 {ms}"),
                        FONT_SECONDARY_MIN_DIP,
                        SemanticColor::Tertiary,
                    )
                }));
                children.push(side_and_main(
                    SIDE_WIDTH,
                    16.0,
                    side,
                    vec![self.history.chart()],
                ));
            }
            Style::Lanes => {
                let rates = [(DOWNLOAD, self.download()), (UPLOAD, self.upload())];
                let lanes = rates
                    .iter()
                    .zip(self.history.lane_charts())
                    .map(|((flow, rate), chart)| {
                        let mut lane = flow_hero(*flow, rate, 28.0);
                        lane.push(chart);
                        column(2.0, lane).with_flex_share(1.0)
                    })
                    .collect();
                children.push(row(16.0, lanes).with_flex_share(1.0));
            }
            Style::Stats => {
                children.push(UiNode::Spacer);
                children.push(flow_pair(
                    &[(DOWNLOAD, self.download()), (UPLOAD, self.upload())],
                    36.0,
                ));
                children.push(UiNode::Spacer);
                children.extend(self.latency().map(|ms| detail_row("延遲", ms)));
            }
        }
        children
    }

    fn render_large(&self) -> Vec<UiNode> {
        let mut children = vec![self.header()];
        if self.style == Style::Lanes {
            children.extend(self.lanes(SIDE_WIDTH, 16.0, 34.0));
            children.extend(self.footer());
            return children;
        }
        children.push(flow_pair(
            &[(DOWNLOAD, self.download()), (UPLOAD, self.upload())],
            36.0,
        ));
        children.push(self.history.chart());
        if self.style == Style::Stats {
            children.extend(self.stats());
            children.extend(self.ip_row(Some(secondary("區域網路 IP"))));
        } else {
            children.extend(self.footer());
        }
        children
    }

    fn render_xlarge(&self) -> Vec<UiNode> {
        let mut children = vec![self.header()];
        if self.style == Style::Lanes {
            children.extend(self.lanes(WIDE_SIDE_WIDTH, 20.0, 40.0));
            children.extend(self.footer());
            return children;
        }
        let mut side = flow_hero(DOWNLOAD, &self.download(), 40.0);
        side.extend(flow_hero(UPLOAD, &self.upload(), 40.0));
        side.push(UiNode::Spacer);
        if self.style == Style::Stats {
            side.push(column(6.0, self.stats()));
        } else {
            side.extend(self.latency().map(|ms| detail_row("延遲", ms)));
        }
        side.extend(self.ip_row(Some(secondary("IP"))));
        children.push(side_and_main(
            WIDE_SIDE_WIDTH,
            20.0,
            side,
            vec![self.history.chart()],
        ));
        children
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{SIZES, buttons, charts, texts};

    fn batch(connected: bool, rx: u64, tx: u64) -> MaskedTelemetryBatch {
        MaskedTelemetryBatch {
            network: Some(NetworkSnapshot {
                interface_name: "Wi-Fi".to_string(),
                is_connected: connected,
                rx_bytes_per_sec: rx,
                tx_bytes_per_sec: tx,
                wifi_ssid: Some("辦公室-5G".to_string()),
                wifi_signal_pct: Some(80),
                latency_ms: Some(9.0),
                local_ipv4: Some("192.168.1.50".to_string()),
            }),
            ..MaskedTelemetryBatch::default()
        }
    }

    const STYLES: [&str; 3] = ["sparkline", "speed_gauges", "compact_cards"];

    #[test]
    fn waiting_disconnected_and_connected_look_different() {
        let mut mode = Network::default();
        let has = |mode: &Network, size, wanted: &str| {
            texts(&mode.render(size)).iter().any(|t| t == wanted)
        };
        for style in STYLES {
            mode.net = None;
            mode.configure("network_display_style", style);
            for size in SIZES {
                assert!(has(&mode, size, "等待資料"), "{style} {size:?}");
                assert!(has(&mode, size, "--"), "{style} {size:?}");
                assert!(!has(&mode, size, "已斷線"));
            }
            mode.on_telemetry(&batch(false, 0, 0));
            for size in SIZES {
                assert!(has(&mode, size, "已斷線"), "{style} {size:?}");
                assert!(has(&mode, size, "未連線"));
                assert_eq!(buttons(&mode.render(size)).len(), 0);
            }
            mode.on_telemetry(&batch(true, 2_000_000, 1_000));
            for size in SIZES {
                assert!(has(&mode, size, "辦公室-5G"), "{style} {size:?}");
                assert!(!has(&mode, size, "已斷線"));
            }
        }
    }

    #[test]
    fn privacy_hides_both_the_address_and_the_wifi_name() {
        let mut mode = Network::default();
        mode.on_telemetry(&batch(true, 2_000_000, 1_000));
        mode.configure("privacy_mask", "true");
        for style in STYLES {
            mode.configure("network_display_style", style);
            for size in SIZES {
                let texts = texts(&mode.render(size));
                assert!(
                    texts
                        .iter()
                        .all(|t| !t.contains("192.168") && !t.contains("辦公室")),
                    "{style} {size:?} {texts:?}"
                );
            }
        }
    }

    #[test]
    fn unit_switch_applies_to_every_number() {
        let mut mode = Network::default();
        mode.on_telemetry(&batch(true, 2_000_000, 500_000));
        assert!(mode.on_action("toggle_unit"));
        for style in STYLES {
            mode.configure("network_display_style", style);
            for size in SIZES {
                let texts = texts(&mode.render(size));
                assert!(texts.iter().any(|t| t.contains("Mbps")), "{texts:?}");
                assert!(texts.iter().all(|t| !t.contains("B/s")), "{texts:?}");
            }
        }
    }

    #[test]
    fn copy_key_sits_next_to_the_address_on_large_cards_only() {
        let mut mode = Network::default();
        mode.on_telemetry(&batch(true, 2_000_000, 1_000));
        for style in STYLES {
            mode.configure("network_display_style", style);
            for size in SIZES {
                let large = matches!(size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4);
                let expected: &[&str] = if large { &["copy_ip"] } else { &[] };
                assert_eq!(buttons(&mode.render(size)), expected, "{style} {size:?}");
            }
        }
    }

    #[test]
    fn separate_charts_share_one_scale() {
        let mut mode = Network::default();
        mode.configure("network_display_style", "speed_gauges");
        mode.on_telemetry(&batch(true, 4_000_000, 1_000_000));
        let list = charts(&mode.render(WidgetSize::Medium4x2));
        assert_eq!(list.len(), 2);
        assert!((list[0][0] / list[1][0] - 4.0).abs() < 0.001);
    }

    #[test]
    fn idle_connection_stops_redrawing() {
        let mut mode = Network::default();
        assert!(mode.on_telemetry(&batch(true, 0, 0)));
        assert!(mode.on_telemetry(&batch(true, 0, 0)));
        assert!(!mode.on_telemetry(&batch(true, 0, 0)));
        assert!(mode.on_telemetry(&batch(true, 5_000, 0)));
        assert!(mode.on_telemetry(&batch(false, 0, 0)));
    }
}
