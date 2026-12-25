//! 網路狀態：目前連線的下載與上傳速度、延遲與區域網路 IP。

use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_PADDING_DIP, DataWait, FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP,
    FONT_SECONDARY_MIN_DIP, MaskedTelemetryBatch, NetworkSnapshot, SemanticColor, UiNode,
    WidgetSize, host_clipboard_write_text,
};

use crate::parts::{
    HERO_DIP, cells, chart_block, flow_panel, halves, heading, inline_cells, live_chart,
    long_chart, pad, panes, rule, session_rows, slim_flows, slim_notice, text,
};
use crate::shared::{
    DOWNLOAD, Flow, FlowHistory, Rate, SIDE_WIDTH, UPLOAD, WIDE_SIDE_WIDTH, colored, column,
    detail_row, flow_hero, flow_line, flow_pair, header, note, peak_note, row, secondary,
    side_and_main, title,
};

mod quality;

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
    /// 到路由器的延遲與有沒有回應
    Quality,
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
    use_bits: bool,
    privacy_mask: bool,
    style: Style,
    /// 宿主量到的連線品質
    link: quality::Link,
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
            "net_quality_state" => self.link = quality::Link::parse(value),
            "network_display_style" => {
                self.style = match value {
                    "speed_gauges" => Style::Lanes,
                    "compact_cards" => Style::Stats,
                    "quality" => Style::Quality,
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
        let chart_moved = self.history.record(batch.timestamp_ms, rx, tx, None);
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
                    Style::Stats | Style::Quality => Style::Merged,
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
        let name = column(0.0, vec![title(self.name())]).with_flex_share(1.0);
        let mut children = vec![name];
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

    /// 依尺寸與風格產生版面。
    pub fn render(&self, size: WidgetSize) -> UiNode {
        self.history.begin_frame(size);
        if self.style == Style::Quality {
            return self.render_quality(size);
        }
        if size.is_slim() {
            return self.render_slim(size);
        }
        let children = match size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => self.render_medium(),
            _ if self.connected().is_none() => self.render_offline(size),
            WidgetSize::Tall2x4 => self.render_tall(),
            WidgetSize::Large4x4 => self.render_large(),
            _ => self.render_xlarge(),
        };
        UiNode::VStack {
            gap: match size {
                WidgetSize::Small2x2 => 3.0,
                WidgetSize::Medium4x2 => 4.0,
                _ => CARD_GAP_COMPACT_DIP,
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
            Style::Merged | Style::Quality => {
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
                let [down, up] = self.flows();
                let halves_of = [down, up]
                    .into_iter()
                    .enumerate()
                    .map(|(lane, (flow, rate))| {
                        let rows = self.connected().map(|_| {
                            let [_, best, total] = self.session_rows(lane);
                            [best, total]
                        });
                        flow_panel(flow, &rate, HERO_DIP, rows.into_iter().flatten())
                    });
                children.push(halves(20.0, halves_of));
                children.push(UiNode::Spacer);
            }
        }
        children
    }

    fn render_slim(&self, size: WidgetSize) -> UiNode {
        match &self.net {
            None => slim_notice(size, "網路", self.wait.label(), SemanticColor::Tertiary),
            Some(net) if !net.is_connected => {
                slim_notice(size, "網路", "已斷線", SemanticColor::Danger)
            }
            Some(_) => {
                // 引擎的走勢圖至少 36 DIP 高，放不下兩張：分開走勢在這兩個尺寸也合併成一張
                let chart = (self.style != Style::Stats).then(|| self.chart());
                slim_flows(size, &self.flows(), chart)
            }
        }
    }

    /// 等待中或斷線：保留兩個方向的位置，數值留空；狀態寫在標題右側。
    fn render_offline(&self, size: WidgetSize) -> Vec<UiNode> {
        let mut children = vec![self.header()];
        if size == WidgetSize::Tall2x4 {
            for (flow, rate) in &self.flows() {
                children.extend(flow_hero(*flow, rate, HERO_DIP));
            }
        } else {
            children.push(flow_pair(&self.flows(), HERO_DIP));
        }
        children.push(self.chart());
        children
    }

    fn flows(&self) -> [(Flow, Rate); 2] {
        [(DOWNLOAD, self.download()), (UPLOAD, self.upload())]
    }

    fn session_rows(&self, lane: usize) -> [(&'static str, String); 3] {
        session_rows(&self.history, lane, |bytes| self.rate(bytes))
    }

    /// 兩個方向，各附平均、最高與累計。
    fn panels(&self, size: f32) -> [UiNode; 2] {
        let [down, up] = self.flows();
        [
            flow_panel(down.0, &down.1, size, self.session_rows(0)),
            flow_panel(up.0, &up.1, size, self.session_rows(1)),
        ]
    }

    fn live(&self) -> UiNode {
        live_chart(&self.history, self.chart(), |bytes| self.rate(bytes))
    }

    /// 標題列：右側為統計涵蓋的時間。
    fn session_header(&self) -> UiNode {
        header(
            title(self.name()),
            Some(note(self.history.session.span_text())),
        )
    }

    /// 連線細節（不含 IP）；系統沒有提供、或標題已經寫明的項目不列出。
    fn link_facts(&self) -> Vec<(&'static str, String)> {
        let Some(net) = self.connected() else {
            return Vec::new();
        };
        let mut facts = Vec::with_capacity(3);
        // 標題已經寫「乙太網路」時，「Ethernet」只是同一件事的英文
        let restates = net.interface_name == self.name()
            || net.interface_name.eq_ignore_ascii_case("ethernet");
        if !net.interface_name.is_empty() && !restates {
            facts.push(("網路介面", net.interface_name.clone()));
        }
        facts.extend(net.wifi_signal_pct.map(|pct| ("訊號", format!("{pct}%"))));
        facts.extend(self.latency().map(|ms| ("延遲", ms)));
        facts
    }

    /// 區域網路 IP 與緊鄰的複製鍵。
    fn ip_row(&self) -> Option<UiNode> {
        let ip = self.ip()?;
        Some(row(
            CARD_GAP_COMPACT_DIP,
            vec![
                secondary("區域網路 IP"),
                UiNode::Spacer,
                text(ip, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Primary),
                copy_key(),
            ],
        ))
    }

    /// 連線細節區：短的項目並排，IP 自成一列。整區都沒有資料時不畫。
    fn link_section(&self) -> Vec<UiNode> {
        let facts = self.link_facts();
        let mut section = Vec::new();
        if !facts.is_empty() {
            section.push(match facts.len() {
                // 名稱可能很長：與短的數值分開兩列
                1 | 3 => column(4.0, facts.into_iter().map(long_row).collect()),
                _ => halves(20.0, facts.into_iter().map(long_row)),
            });
        }
        section.extend(self.ip_row());
        if !section.is_empty() {
            section.insert(0, rule());
        }
        section
    }

    fn render_tall(&self) -> Vec<UiNode> {
        let [down, up] = self.flows();
        let mut children = vec![title(self.name())];
        match self.style {
            Style::Merged | Style::Quality => {
                for (lane, (flow, rate)) in [down, up].iter().enumerate() {
                    let [_, best, total] = self.session_rows(lane);
                    children.push(flow_panel(*flow, rate, 24.0, [best, total]));
                }
                children.push(self.chart());
                children.push(self.status_line());
            }
            Style::Lanes => {
                let lanes = [down, up].into_iter().zip(self.lane_charts());
                for (lane, ((flow, rate), chart)) in lanes.enumerate() {
                    if lane > 0 {
                        children.push(rule());
                    }
                    let [_, best, _] = self.session_rows(lane);
                    let mut nodes = flow_hero(flow, &rate, 24.0);
                    nodes.push(chart);
                    nodes.push(detail_row(best.0, best.1));
                    children.push(column(3.0, nodes).with_flex_share(1.0));
                }
            }
            Style::Stats => {
                let mut facts = self.link_facts();
                facts.truncate(1);
                for (lane, (flow, rate)) in [down, up].iter().enumerate() {
                    let rows = self.session_rows(lane).into_iter().skip(1);
                    children.push(flow_panel(*flow, rate, 24.0, rows));
                    children.push(rule());
                }
                children.extend(facts.into_iter().map(|(label, value)| {
                    // 一列只有 128 DIP
                    let label = if label == "網路介面" {
                        "介面"
                    } else {
                        label
                    };
                    long_row((label, value))
                }));
                children.push(self.status_line());
                children.push(UiNode::Spacer);
            }
        }
        children
    }

    fn render_large(&self) -> Vec<UiNode> {
        let mut children = vec![self.session_header()];
        match self.style {
            Style::Merged | Style::Quality => {
                children.push(halves(20.0, self.panels(HERO_DIP)));
                children.push(self.live());
            }
            Style::Lanes => {
                let lanes = self.flows().into_iter().zip(self.lane_charts());
                for (lane, ((flow, rate), chart)) in lanes.enumerate() {
                    if lane > 0 {
                        children.push(rule());
                    }
                    let mut side = vec![UiNode::Spacer];
                    side.extend(flow_hero(flow, &rate, HERO_DIP));
                    side.push(UiNode::Spacer);
                    children.push(side_and_main(SIDE_WIDTH, 16.0, side, vec![chart]));
                    children.push(inline_cells(self.session_rows(lane)));
                }
            }
            Style::Stats => {
                let halves_of = [0, 1].map(|lane| self.period_panel(lane, false));
                children.push(halves(20.0, halves_of).with_flex_share(1.0));
            }
        }
        children.extend(self.link_section());
        children
    }

    /// 只有數字的一欄：目前速率，以及同一個方向在各段時間的最高與平均。
    /// `long` 時（6×4）高度夠再列過去 15 分鐘。
    fn period_panel(&self, lane: usize, long: bool) -> UiNode {
        let [down, up] = self.flows();
        let (flow, rate) = if lane == 0 { down } else { up };
        let history = &self.history;
        let mut children = vec![column(3.0, flow_hero(flow, &rate, HERO_DIP))];
        let mut period = |name: String, best: u64, average: u64, total: Option<String>| {
            let mut rows = vec![
                heading(name, None),
                detail_row("最高", self.rate(best).text()),
                detail_row("平均", self.rate(average).text()),
            ];
            rows.extend(total.map(|text| detail_row("累計", text)));
            children.push(UiNode::Spacer);
            children.push(column(3.0, rows));
        };
        if let Some((best, average)) = history.lane_peak(lane).zip(history.lane_average(lane)) {
            period(
                format!("過去 {} 秒", history.window_secs()),
                best,
                average,
                None,
            );
        }
        if let Some((best, average)) = history.session.long_stats(lane).filter(|_| long) {
            period("過去 15 分鐘".to_string(), best, average, None);
        }
        period(
            "全部記錄".to_string(),
            history.session.peak(lane),
            history.session.average(lane),
            Some(history.session.total_text(lane)),
        );
        column(if long { 0.0 } else { 2.0 }, children)
    }

    fn render_xlarge(&self) -> Vec<UiNode> {
        let body = match self.style {
            Style::Merged | Style::Quality => {
                let [down, up] = self.panels(HERO_DIP);
                let mut main = vec![self.live()];
                main.extend(long_chart(&self.history, |bytes| self.rate(bytes)));
                main.extend(self.link_section());
                vec![
                    (
                        WIDE_SIDE_WIDTH,
                        vec![down, UiNode::Spacer, rule(), UiNode::Spacer, up],
                    ),
                    (0.0, main),
                ]
            }
            Style::Lanes => self
                .flows()
                .into_iter()
                .zip(self.lane_charts())
                .enumerate()
                .map(|(lane, ((flow, rate), chart))| {
                    let mut children = flow_hero(flow, &rate, HERO_DIP);
                    children.push(chart_block(
                        format!("過去 {} 秒", self.history.window_secs()),
                        self.history
                            .lane_peak(lane)
                            .map(|peak| format!("峰值 {}", self.rate(peak).text())),
                        chart,
                    ));
                    children.push(cells(&self.session_rows(lane), 3));
                    (0.0, children)
                })
                .collect(),
            Style::Stats => {
                let mut link = vec![heading("連線", None)];
                let mut facts = self.link_facts();
                facts.push(("合計用量", self.history.session.sum_text()));
                link.push(cells(&facts, 1));
                if let Some(ip) = self.ip() {
                    link.push(row(
                        4.0,
                        vec![
                            column(
                                1.0,
                                vec![
                                    secondary("區域網路 IP"),
                                    text(ip, FONT_BODY_MIN_DIP, 600, SemanticColor::Primary),
                                ],
                            ),
                            UiNode::Spacer,
                            copy_key(),
                        ],
                    ));
                }
                link.push(UiNode::Spacer);
                vec![
                    (0.0, vec![self.period_panel(0, true).with_flex_share(1.0)]),
                    (0.0, vec![self.period_panel(1, true).with_flex_share(1.0)]),
                    (0.0, link),
                ]
            }
        };
        let mut children = vec![self.session_header(), panes(16.0, body)];
        if self.style == Style::Lanes {
            children.extend(self.link_strip());
        }
        children
    }

    /// 6×4 底部一列：連線細節與 IP 並排。
    fn link_strip(&self) -> Vec<UiNode> {
        let facts = self.link_facts();
        let mut nodes = Vec::new();
        for (label, value) in facts {
            nodes.push(secondary(label));
            nodes.push(colored(
                value,
                FONT_SECONDARY_MIN_DIP,
                SemanticColor::Primary,
            ));
            nodes.push(pad(12.0));
        }
        nodes.push(UiNode::Spacer);
        if let Some(ip) = self.ip() {
            nodes.push(secondary("區域網路 IP"));
            nodes.push(text(
                ip,
                FONT_SECONDARY_MIN_DIP,
                500,
                SemanticColor::Primary,
            ));
            nodes.push(copy_key());
        }
        if nodes.len() == 1 {
            return Vec::new();
        }
        vec![rule(), row(CARD_GAP_COMPACT_DIP, nodes)]
    }
}

/// 內容可能很長的「名稱 …… 內容」列：放不下時以省略號收尾。
fn long_row((label, value): (&'static str, String)) -> UiNode {
    row(
        CARD_GAP_COMPACT_DIP,
        vec![
            text(label, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary),
            UiNode::Spacer,
            colored(value, FONT_SECONDARY_MIN_DIP, SemanticColor::Primary),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{SIZES, buttons, charts, is_large, joined, texts, titled_sizes};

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
        let has = |mode: &Network, size, wanted: &str| joined(&mode.render(size)).contains(wanted);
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
                assert!(size.is_slim() || has(&mode, size, "未連線"));
                assert_no_values(&mode, size);
                assert_eq!(buttons(&mode.render(size)).len(), 0);
            }
            mode.on_telemetry(&batch(true, 2_000_000, 1_000));
            assert!(!mode.blank_chart());
            for size in SIZES {
                assert!(
                    size.is_slim() || has(&mode, size, "辦公室-5G"),
                    "{style} {size:?}"
                );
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
                let large = is_large(size);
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
            net.wifi_signal_pct = None;
        }
        mode.on_telemetry(&sample);
        for style in STYLES {
            mode.configure("network_display_style", style);
            for size in titled_sizes() {
                let texts = texts(&mode.render(size));
                assert!(
                    texts
                        .iter()
                        .all(|t| !t.contains("延遲") && !t.contains("訊號")),
                    "{texts:?}"
                );
                let lanes = style == "speed_gauges"
                    && matches!(size, WidgetSize::Medium4x2 | WidgetSize::Tall2x4);
                assert!(
                    lanes || texts.iter().any(|t| t == "192.168.1.50"),
                    "{style} {size:?} {texts:?}"
                );
            }
        }
        mode.configure("network_display_style", "compact_cards");
        let texts = texts(&mode.render(WidgetSize::Medium4x2));
        for wanted in ["1.91 MB/s", "488 KB/s"] {
            assert!(texts.iter().any(|t| t == wanted), "{texts:?}");
        }
    }
}
