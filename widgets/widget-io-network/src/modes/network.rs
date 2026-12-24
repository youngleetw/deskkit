//! 網路狀態：目前連線的下載與上傳速度、延遲與區域網路 IP。

use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_PADDING_DIP, DataWait, FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP,
    MaskedTelemetryBatch, NetworkSnapshot, SemanticColor, UiNode, WidgetSize,
    host_clipboard_write_text,
};

use crate::shared::{
    DOWNLOAD, Flow, FlowHistory, Rate, SIDE_WIDTH, UPLOAD, WIDE_SIDE_WIDTH, colored, column,
    detail_row, flow_hero, flow_line, flow_pair, header, note, peak_note, row, secondary,
    side_and_main, stat_cell, title,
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

/// 卡面上會隨批次改變的數值。
#[derive(Debug, PartialEq, Eq)]
struct Shown {
    name: String,
    connected: bool,
    rates: (Rate, Rate),
    latency: Option<String>,
    ip: Option<String>,
}

/// 網路狀態模式的狀態。
///
/// 目前的採集器不提供延遲與 Wi-Fi 名稱，因此每個版面在缺少這兩項時都必須完整；
/// 有值時才補上。
#[derive(Debug, Default)]
pub struct Network {
    /// 最近一筆遙測；`None` 表示尚未收到（與「已斷線」不同）
    net: Option<NetworkSnapshot>,
    /// 等待首筆資料的計時
    wait: DataWait,
    /// 切換模式前的最後一筆資料：宿主重新採集前可能先送來同一筆，不當成現況
    left_behind: Option<NetworkSnapshot>,
    /// 卡面目前的數值；每次收到批次只計算一次，內容改變才重繪
    shown: Option<Shown>,
    peak_rx: u64,
    peak_tx: u64,
    use_bits: bool,
    privacy_mask: bool,
    style: Style,
    history: FlowHistory,
}

/// 複製 IP 的圓鍵。
fn copy_key() -> UiNode {
    UiNode::Button {
        action_id: "copy_ip".to_string(),
        label: String::new(),
        icon: Some("copy".to_string()),
    }
    .with_width(COPY_KEY_DIP)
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

    /// 切換到這個模式：清空即時資料，等待宿主重新採集。
    pub fn reset_live(&mut self) {
        self.left_behind = self.net.take();
        self.wait.restart();
        self.shown = None;
        self.peak_rx = 0;
        self.peak_tx = 0;
        self.history.clear();
    }

    /// 接收網路遙測；卡面數值或走勢改變時回傳 `true`。
    pub fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let Some(net) = &batch.network else {
            return self.wait.observe(batch.timestamp_ms, self.net.is_some());
        };
        let (rx, tx) = (net.rx_bytes_per_sec, net.tx_bytes_per_sec);
        let left_behind = self.left_behind.take();
        if left_behind.as_ref() == Some(net) && (rx > 0 || tx > 0) {
            return false;
        }
        if self.net.as_ref() != Some(net) {
            self.net = Some(net.clone());
        }
        self.peak_rx = self.peak_rx.max(rx);
        self.peak_tx = self.peak_tx.max(tx);
        let chart_moved = self.history.record(batch.timestamp_ms, rx, tx);
        let shown = Some(Shown {
            name: self.name(),
            connected: net.is_connected,
            rates: (self.download(), self.upload()),
            latency: self.latency(),
            ip: self.ip().map(str::to_string),
        });
        let changed = self.shown != shown;
        self.shown = shown;
        changed || chart_moved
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
            Rate::none()
        } else if self.use_bits {
            Rate::bits(bytes_per_sec)
        } else {
            Rate::bytes(bytes_per_sec)
        }
    }

    /// 目前的下載速率；沒有連線時沒有速率可言，不寫成 0。
    fn download(&self) -> Rate {
        self.connected()
            .map_or_else(Rate::none, |n| self.rate(n.rx_bytes_per_sec))
    }

    fn upload(&self) -> Rate {
        self.connected()
            .map_or_else(Rate::none, |n| self.rate(n.tx_bytes_per_sec))
    }

    /// 自開始顯示以來的最高速率；從未連線時沒有。
    fn best_rate(&self, peak: u64) -> Rate {
        if peak == 0 && self.connected().is_none() {
            Rate::none()
        } else {
            self.rate(peak)
        }
    }

    /// 沒有連線、最近也沒有任何流量：走勢圖留白，不畫一條代表 0 的線。
    fn blank_chart(&self) -> bool {
        self.connected().is_none() && self.history.peak().is_none_or(|peak| peak == 0)
    }

    fn chart(&self) -> UiNode {
        if self.blank_chart() {
            FlowHistory::default().chart()
        } else {
            self.history.chart()
        }
    }

    fn lane_charts(&self) -> [UiNode; 2] {
        if self.blank_chart() {
            FlowHistory::default().lane_charts()
        } else {
            self.history.lane_charts()
        }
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
        self.header_with(None)
    }

    /// 標題列；`extra` 排在右側標註之前。
    fn header_with(&self, extra: Option<UiNode>) -> UiNode {
        let trailing = match &self.net {
            None => Some(note(self.wait.label())),
            Some(net) if !net.is_connected => Some(colored(
                "已斷線",
                FONT_CAPTION_MIN_DIP,
                SemanticColor::Danger,
            )),
            Some(_) => self
                .history
                .peak()
                .map(|peak| peak_note(&self.rate(peak), self.history.window_secs())),
        };
        let mut children = vec![title(self.name()), UiNode::Spacer];
        children.extend(extra);
        children.extend(trailing);
        row(12.0, children)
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
        children.push(copy_key());
        Some(row(CARD_GAP_COMPACT_DIP, children))
    }

    fn latency_note(&self) -> Option<UiNode> {
        self.latency().map(|ms| secondary(format!("延遲 {ms}")))
    }

    /// 4×4 底列：IP 與複製鍵在右，左側為延遲；沒有延遲時標明右側是什麼。
    fn footer(&self) -> Option<UiNode> {
        let leading = self
            .latency_note()
            .unwrap_or_else(|| secondary("區域網路 IP"));
        self.ip_row(Some(leading)).or_else(|| self.latency_note())
    }

    /// 小卡片最後一行：延遲，沒有時為 IP；隱私模式只說明已連線。
    fn status_line(&self) -> UiNode {
        let text = match &self.net {
            None => self.wait.label().to_string(),
            Some(net) if !net.is_connected => {
                return colored("已斷線", FONT_SECONDARY_MIN_DIP, SemanticColor::Danger);
            }
            Some(net) => self.latency().map_or_else(
                || {
                    net.local_ipv4
                        .clone()
                        .filter(|_| !self.privacy_mask)
                        .unwrap_or_else(|| "已連線".to_string())
                },
                |ms| format!("延遲 {ms}"),
            ),
        };
        colored(text, FONT_SECONDARY_MIN_DIP, SemanticColor::Tertiary)
    }

    /// 自開始顯示以來的最高速率。
    fn best(&self, peak: u64) -> UiNode {
        note(format!("最高 {}", self.best_rate(peak).text()).trim_end())
    }

    /// 兩個方向並列，各附最高速率。
    fn pair_with_best(&self, size: f32) -> UiNode {
        let half = |flow, rate: &Rate, peak| {
            let mut children = flow_hero(flow, rate, size);
            children.push(self.best(peak));
            column(2.0, children).with_flex_share(1.0)
        };
        row(
            16.0,
            vec![
                half(DOWNLOAD, &self.download(), self.peak_rx),
                half(UPLOAD, &self.upload(), self.peak_tx),
            ],
        )
    }

    /// 統計列：兩個方向的最高速率與延遲。
    fn stats(&self) -> Vec<UiNode> {
        let mut rows = vec![
            detail_row("最高下載", self.best_rate(self.peak_rx).text()),
            detail_row("最高上傳", self.best_rate(self.peak_tx).text()),
        ];
        rows.extend(self.latency().map(|ms| detail_row("延遲", ms)));
        rows
    }

    /// 6×4 底部固定三格、各占三分之一：每格都放得下最長的 IP 與複製鍵（延遲改列在標題列）。
    fn stat_cells(&self) -> UiNode {
        // 15 位數的 IP 加上複製鍵不超過一格
        let size = 14.0;
        let ip = self.ip();
        let missing = if self.connected().is_some() { "--" } else { "" };
        row(
            12.0,
            vec![
                stat_cell("最高下載", self.best_rate(self.peak_rx).text(), size, None),
                stat_cell("最高上傳", self.best_rate(self.peak_tx).text(), size, None),
                stat_cell(
                    "區域網路 IP",
                    ip.unwrap_or(missing),
                    size,
                    ip.map(|_| copy_key()),
                ),
            ],
        )
    }

    /// 上下兩條通道：左為速率（固定寬度），右為共用刻度的走勢圖。
    fn lanes(&self, width: f32, gap: f32, number: f32) -> Vec<UiNode> {
        let sides: [(Flow, Rate, u64); 2] = [
            (DOWNLOAD, self.download(), self.peak_rx),
            (UPLOAD, self.upload(), self.peak_tx),
        ];
        sides
            .into_iter()
            .zip(self.lane_charts())
            .map(|((flow, rate, peak), chart)| {
                let mut side = vec![UiNode::Spacer];
                side.extend(flow_hero(flow, &rate, number));
                side.push(self.best(peak));
                side.push(UiNode::Spacer);
                side_and_main(width, gap, side, vec![chart])
            })
            .collect()
    }

    /// 依尺寸與風格產生版面。
    pub fn render(&self, size: WidgetSize) -> UiNode {
        self.history.begin_frame(size);
        let children = match size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => self.render_small(),
            WidgetSize::Medium4x2 => self.render_medium(),
            WidgetSize::Large4x4 => self.render_large(),
            WidgetSize::XLarge6x4 => self.render_xlarge(),
        };
        UiNode::VStack {
            gap: match size {
                WidgetSize::Small2x2
                | WidgetSize::Narrow1x2
                | WidgetSize::Short2x1
                | WidgetSize::Tall2x4 => 3.0,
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
        children.push(self.status_line());
        children
    }

    fn render_medium(&self) -> Vec<UiNode> {
        // 統計摘要沒有走勢圖，不需要圖頂刻度：標題右側改放位址或延遲
        let heading = match self.connected() {
            Some(_) if self.style == Style::Stats => {
                header(title(self.name()), Some(self.status_line()))
            }
            _ => self.header(),
        };
        let mut children = vec![heading];
        match self.style {
            Style::Merged => {
                let mut side = flow_hero(DOWNLOAD, &self.download(), 32.0);
                side.push(flow_line(UPLOAD, &self.upload()));
                side.push(UiNode::Spacer);
                // 等待中與斷線已寫在標題右側
                if self.connected().is_some() {
                    side.push(self.status_line());
                }
                children.push(side_and_main(SIDE_WIDTH, 16.0, side, vec![self.chart()]));
            }
            Style::Lanes => {
                let rates = [(DOWNLOAD, self.download()), (UPLOAD, self.upload())];
                let lanes = rates
                    .iter()
                    .zip(self.lane_charts())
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
                children.push(self.pair_with_best(38.0));
                children.push(UiNode::Spacer);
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
        children.push(self.chart());
        if self.style == Style::Stats {
            children.extend(self.stats());
            children.extend(self.ip_row(Some(secondary("區域網路 IP"))));
        } else {
            children.extend(self.footer());
        }
        children
    }

    fn render_xlarge(&self) -> Vec<UiNode> {
        let latency = self.latency_note().filter(|_| self.style == Style::Stats);
        let mut children = vec![self.header_with(latency)];
        if self.style == Style::Lanes {
            children.extend(self.lanes(WIDE_SIDE_WIDTH, 20.0, 40.0));
            children.extend(self.footer());
            return children;
        }
        if self.style == Style::Stats {
            children.push(flow_pair(
                &[(DOWNLOAD, self.download()), (UPLOAD, self.upload())],
                52.0,
            ));
            children.push(self.chart());
            children.push(self.stat_cells());
            return children;
        }
        let mut side = flow_hero(DOWNLOAD, &self.download(), 40.0);
        side.push(self.best(self.peak_rx));
        side.push(UiNode::Spacer);
        side.extend(flow_hero(UPLOAD, &self.upload(), 40.0));
        side.push(self.best(self.peak_tx));
        side.push(UiNode::Spacer);
        side.extend(self.latency().map(|ms| detail_row("延遲", ms)));
        side.extend(self.ip_row(Some(secondary("IP"))));
        children.push(side_and_main(
            WIDE_SIDE_WIDTH,
            20.0,
            side,
            vec![self.chart()],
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
            timestamp_ms: 1_000,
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

    fn assert_no_values(mode: &Network, size: WidgetSize) {
        for text in texts(&mode.render(size)) {
            assert!(
                !text.contains(|c: char| c.is_ascii_digit() || c == '-'),
                "{size:?} {text}"
            );
        }
    }

    #[test]
    fn waiting_disconnected_and_connected_look_different() {
        let has = |mode: &Network, size, wanted: &str| {
            texts(&mode.render(size)).iter().any(|t| t == wanted)
        };
        for style in STYLES {
            let mut mode = Network::default();
            mode.configure("network_display_style", style);
            for size in SIZES {
                assert!(has(&mode, size, "更新中…"), "{style} {size:?}");
                assert_no_values(&mode, size);
                assert!(!has(&mode, size, "已斷線"));
            }
            mode.on_telemetry(&batch(false, 0, 0));
            assert!(mode.blank_chart(), "斷線時不畫代表 0 的線");
            for size in SIZES {
                assert!(has(&mode, size, "已斷線"), "{style} {size:?}");
                assert!(has(&mode, size, "未連線"));
                assert_no_values(&mode, size);
                assert_eq!(buttons(&mode.render(size)).len(), 0);
            }
            mode.on_telemetry(&batch(true, 2_000_000, 1_000));
            assert!(!mode.blank_chart());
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

    /// 6×4 統計格：未連線、最短與最長的數值都是三欄，份數相同。
    #[test]
    fn stat_columns_share_the_width_equally() {
        let mut fastest = batch(true, 12_400_000_000, 11_100_000_000);
        let mut no_address = batch(true, 1, 0);
        if let (Some(fast), Some(none)) = (&mut fastest.network, &mut no_address.network) {
            fast.local_ipv4 = Some("192.168.100.200".to_string());
            none.local_ipv4 = None;
        }
        for sample in [batch(false, 0, 0), no_address, fastest] {
            let mut mode = Network::default();
            mode.on_telemetry(&sample);
            let shares: Vec<Option<f32>> = match mode.stat_cells() {
                UiNode::HStack { children, .. } => children
                    .iter()
                    .map(|cell| match cell {
                        UiNode::Sized { width, .. } => width.flex_share,
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            assert_eq!(shares, [Some(1.0); 3]);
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
        assert!((list[0][29] / list[1][29] - 4.0).abs() < 0.001);
    }

    #[test]
    fn redraws_only_when_the_card_would_look_different() {
        let mut mode = Network::default();
        let mut send = |ms, connected, rx| {
            let mut batch = batch(connected, rx, 0);
            batch.timestamp_ms = ms;
            mode.on_telemetry(&batch)
        };
        assert!(send(1_000, true, 0));
        assert!(!send(1_250, true, 0));
        // 還沒畫滿時每秒多一格；畫滿而且一直是 0 時不重繪
        assert!(send(2_000, true, 0));
        for second in 3..46 {
            send(second * 1_000, true, 0);
        }
        assert!(!send(46_000, true, 0));
        assert!(send(46_250, true, 5_000));
        // 有起伏的走勢每秒推進一格
        assert!(send(47_000, true, 5_000));
        assert!(!send(47_250, true, 5_000));
        assert!(send(47_500, false, 0));
    }

    /// 正式採集器從不提供延遲：每個版面都要有內容，而且不出現空的延遲欄。
    #[test]
    fn layouts_are_complete_without_latency() {
        let mut mode = Network::default();
        let mut sample = batch(true, 2_000_000, 500_000);
        if let Some(net) = sample.network.as_mut() {
            net.latency_ms = None;
            net.wifi_ssid = None;
        }
        mode.on_telemetry(&sample);
        for style in STYLES {
            mode.configure("network_display_style", style);
            for size in SIZES {
                let texts = texts(&mode.render(size));
                assert!(texts.iter().all(|t| !t.contains("延遲")), "{texts:?}");
                let lanes_medium = style == "speed_gauges" && size == WidgetSize::Medium4x2;
                assert!(
                    lanes_medium || texts.iter().any(|t| t == "192.168.1.50"),
                    "{style} {size:?} {texts:?}"
                );
            }
        }
        mode.configure("network_display_style", "compact_cards");
        let texts = texts(&mode.render(WidgetSize::Medium4x2));
        for wanted in ["最高 1.91 MB/s", "最高 488 KB/s"] {
            assert!(texts.iter().any(|t| t == wanted), "{texts:?}");
        }
    }
}
