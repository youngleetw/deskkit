//! 磁碟活動：即時讀取／寫入速率，以及實體磁碟的活動時間比例。
//!
//! 活動時間是磁碟忙碌的時間比例，不是容量使用率，因此一律寫明「活動時間」。

use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_PADDING_DIP, DataWait, DiskIoDevice, FONT_BODY_MIN_DIP,
    FONT_SECONDARY_MIN_DIP, PerformanceBatch, SemanticColor, UiNode, WidgetSize, known_pct,
};

use crate::parts::{
    Cell, HERO_DIP, SLIM_RING_DIP, centered, centered_row, chart_block, flow_panel, halves,
    heading, lead, live_chart, long_chart, pad, panes, rule, session_rows, slim_card, slim_flows,
    slim_notice, table, text,
};
use crate::shared::{
    FlowHistory, READ, Rate, SIDE_WIDTH, WIDE_SIDE_WIDTH, WRITE, arrow, colored, column,
    detail_row, flow_hero, flow_line, flow_pair, header, note, peak_note, row, secondary,
    side_and_main, title,
};

/// 進度條的最小可見比例：1–5% 的活動仍畫成一小段橫條，而不是一個圓點。
const MIN_VISIBLE_RATIO: f32 = 0.06;
const ACTIVE_TIME: &str = "活動時間";
const TITLE: &str = "磁碟活動";
/// 系統沒有回報的活動時間；前面的不換行空格讓窄字型量測時留有餘裕。
const UNKNOWN: &str = "\u{a0}--";
/// 單顆磁碟的圓環直徑 (DIP)：約為 4×4 的四分之一。
const LEAD_RING_DIP: f32 = 80.0;
/// 6×4 左欄放表格時的寬度 (DIP)：四欄剛好不截斷。
const TABLE_WIDTH: f32 = 236.0;
/// 大卡片最多幾個圓環。
const MAX_RINGS: usize = 6;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Style {
    #[default]
    Trend,
    Ring,
}

/// 活動時間文字；系統沒有回報時為「--」。
fn activity_text(pct: f32) -> String {
    known_pct(pct).map_or_else(|| UNKNOWN.to_string(), |pct| format!("{pct:.0}%"))
}

/// 卡面上會隨批次改變的數值（速率、依忙碌程度排序的磁碟與整數百分比）。
#[derive(Debug, Default, PartialEq, Eq)]
struct Shown {
    rates: Option<(Rate, Rate)>,
    devices: Vec<(String, String)>,
}

/// 磁碟活動模式的狀態。
#[derive(Debug)]
pub struct DiskIo {
    style: Style,
    devices: Vec<DiskIoDevice>,
    has_data: bool,
    wait: DataWait,
    /// 切換模式前的最後一筆資料：宿主重新採集前可能先送來同一筆，不當成現況
    left_behind: Vec<DiskIoDevice>,
    /// 卡面目前的數值；每次收到批次只計算一次，內容改變才重繪
    shown: Shown,
    history: FlowHistory,
    high_activity_threshold: f32,
}

impl Default for DiskIo {
    fn default() -> Self {
        Self {
            style: Style::default(),
            devices: Vec::new(),
            has_data: false,
            wait: DataWait::default(),
            left_behind: Vec::new(),
            shown: Shown::default(),
            history: FlowHistory::default(),
            high_activity_threshold: 80.0,
        }
    }
}

/// PDH 實體磁碟名稱轉為顯示名稱：`"0 C: D:"` → `"C: D:"`，沒有代號時為 `"磁碟 0"`；
/// 三個以上的代號只列第一個與其餘數量，避免把卡片撐滿。
fn display_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some((_, letters)) = trimmed
        .split_once(' ')
        .filter(|(_, letters)| !letters.trim().is_empty())
    else {
        return format!("磁碟 {trimmed}");
    };
    let letters: Vec<&str> = letters.split_whitespace().collect();
    if letters.len() > 2 {
        format!("{} +{}", letters[0], letters.len() - 1)
    } else {
        letters.join(" ")
    }
}

impl DiskIo {
    /// 套用一個設定值。
    pub fn configure(&mut self, key: &str, value: &str) {
        match key {
            "high_activity_threshold" => {
                if let Ok(parsed) = value.parse::<f32>() {
                    self.high_activity_threshold = parsed.clamp(50.0, 99.0);
                }
            }
            "disk_io_display_style" => {
                self.style = if value == "ring" {
                    Style::Ring
                } else {
                    Style::Trend
                };
            }
            _ => {}
        }
    }

    /// 切換到這個模式：清空即時資料，等待宿主重新採集。
    pub fn reset_live(&mut self) {
        self.left_behind = std::mem::take(&mut self.devices);
        self.has_data = false;
        self.wait.restart();
        self.shown = Shown::default();
        self.history.clear();
    }

    /// 每批遙測推進等待的計時；「更新中…」換成「無資料」時回傳 `true`。
    pub fn tick(&mut self, timestamp_ms: u64) -> bool {
        self.wait.observe(timestamp_ms, self.has_data)
    }

    /// 接收磁碟活動快照；卡面數值或走勢改變時回傳 `true`。
    pub fn on_performance(&mut self, batch: &PerformanceBatch, timestamp_ms: u64) -> bool {
        let Some(snapshot) = &batch.disk_io else {
            return false;
        };
        let left_behind = std::mem::take(&mut self.left_behind);
        let busy = |d: &DiskIoDevice| d.read_bytes_per_sec > 0 || d.write_bytes_per_sec > 0;
        if left_behind == snapshot.devices && left_behind.iter().any(busy) {
            return false;
        }
        let first = !std::mem::replace(&mut self.has_data, true);
        if self.devices != snapshot.devices {
            self.devices.clone_from(&snapshot.devices);
        }
        let chart_moved = if self.devices.is_empty() {
            self.history.clear();
            false
        } else {
            // 取卡面顯示的整數百分比：看不出來的變化不重繪
            let level = self
                .ranked()
                .first()
                .and_then(|d| known_pct(d.active_pct))
                .map(|pct| (pct.round() / 100.0).clamp(0.0, 1.0));
            self.history
                .record(timestamp_ms, self.total_read(), self.total_write(), level)
        };
        let shown = Shown {
            rates: Some((self.read(), self.write())),
            devices: self
                .ranked()
                .iter()
                .map(|d| (d.name.clone(), activity_text(d.active_pct)))
                .collect(),
        };
        let changed = self.shown != shown;
        self.shown = shown;
        first || changed || chart_moved
    }

    fn total_read(&self) -> u64 {
        self.devices
            .iter()
            .fold(0, |acc, d| acc.saturating_add(d.read_bytes_per_sec))
    }

    fn total_write(&self) -> u64 {
        self.devices
            .iter()
            .fold(0, |acc, d| acc.saturating_add(d.write_bytes_per_sec))
    }

    fn rate(&self, bytes_per_sec: u64) -> Rate {
        // 尚未收到資料，或系統沒有實體磁碟：都不以 0 冒充
        if self.devices.is_empty() {
            Rate::none()
        } else {
            Rate::bytes(bytes_per_sec)
        }
    }

    fn read(&self) -> Rate {
        self.rate(self.total_read())
    }

    fn write(&self) -> Rate {
        self.rate(self.total_write())
    }

    /// 依活動時間由高至低排序的磁碟。
    fn ranked(&self) -> Vec<&DiskIoDevice> {
        let mut ranked: Vec<&DiskIoDevice> = self.devices.iter().collect();
        ranked.sort_by(|a, b| b.active_pct.total_cmp(&a.active_pct));
        ranked
    }

    /// 沒有磁碟可顯示時的說明：等待第一筆資料，或系統回報沒有實體磁碟。
    const fn empty_label(&self) -> &'static str {
        if self.has_data {
            "沒有實體磁碟"
        } else {
            self.wait.label()
        }
    }

    /// 依卡面顯示的整數百分比判斷，顏色與數字不會互相矛盾。
    fn activity_color(&self, pct: f32) -> SemanticColor {
        let pct = pct.round();
        if pct >= self.high_activity_threshold {
            SemanticColor::Danger
        } else if pct >= (self.high_activity_threshold - 20.0).max(40.0) {
            SemanticColor::Warning
        } else {
            SemanticColor::Accent
        }
    }

    /// 最忙碌磁碟的說明「C: 活動時間 37%」；偏高時才上警示色。
    fn activity_line(&self) -> UiNode {
        let Some(busiest) = self.ranked().first().copied() else {
            return note(self.empty_label());
        };
        colored(
            format!(
                "{} {ACTIVE_TIME} {}",
                display_name(&busiest.name),
                activity_text(busiest.active_pct)
            ),
            FONT_SECONDARY_MIN_DIP,
            match self.activity_color(busiest.active_pct) {
                SemanticColor::Accent => SemanticColor::Tertiary,
                alert => alert,
            },
        )
    }

    /// 最忙碌磁碟的活動時間圓環。
    fn ring(&self) -> UiNode {
        let (pct, value_text, label) = self.ranked().first().map_or_else(
            || (0.0, String::new(), self.empty_label().to_string()),
            |d| {
                (
                    d.active_pct,
                    activity_text(d.active_pct),
                    format!("{} {ACTIVE_TIME}", display_name(&d.name)),
                )
            },
        );
        UiNode::RingGauge {
            label,
            ratio: (pct / 100.0).clamp(0.0, 1.0),
            value_text,
            color: self.activity_color(pct),
        }
    }

    /// 走勢圖依峰值縮放，以「峰值」標出圖頂代表的速率。
    fn peak(&self) -> Option<UiNode> {
        self.history
            .peak()
            .map(|peak| peak_note(&Rate::bytes(peak), self.history.window_secs()))
    }

    fn render_small(&self, heading: UiNode) -> UiNode {
        let mut children = vec![heading];
        if self.style == Style::Ring {
            children.push(self.ring());
        } else {
            children.extend(flow_hero(READ, &self.read(), 28.0));
            children.push(flow_line(WRITE, &self.write()));
            children.push(UiNode::Spacer);
            children.push(self.activity_line());
        }
        UiNode::VStack {
            gap: 3.0,
            padding: CARD_PADDING_DIP,
            children,
        }
    }

    /// 依尺寸產生版面。
    pub fn render(&self, size: WidgetSize) -> UiNode {
        self.history.begin_frame(size);
        let ring = self.style == Style::Ring;
        if size.is_slim() {
            return self.render_slim(size);
        }
        if size == WidgetSize::Small2x2 {
            return self.render_small(title(TITLE));
        }
        let children = match size {
            WidgetSize::Medium4x2 => self.render_medium(),
            _ if self.devices.is_empty() => self.render_empty(size),
            WidgetSize::Tall2x4 if ring => self.tall_ring(),
            WidgetSize::Tall2x4 => self.tall_trend(),
            WidgetSize::Large4x4 if ring => self.large_ring(),
            WidgetSize::Large4x4 => self.large_trend(),
            _ if ring => self.wide_ring(),
            _ => self.wide_trend(),
        };
        UiNode::VStack {
            gap: if size == WidgetSize::Medium4x2 {
                4.0
            } else {
                CARD_GAP_COMPACT_DIP
            },
            padding: CARD_PADDING_DIP,
            children,
        }
    }

    fn render_medium(&self) -> Vec<UiNode> {
        let body = if self.style == Style::Ring {
            side_and_main(
                112.0,
                16.0,
                vec![self.ring()],
                vec![
                    flow_line(READ, &self.read()),
                    flow_line(WRITE, &self.write()),
                    self.history.chart(),
                ],
            )
        } else {
            let mut stats = flow_hero(READ, &self.read(), 32.0);
            stats.push(flow_line(WRITE, &self.write()));
            stats.push(UiNode::Spacer);
            stats.push(self.activity_line());
            side_and_main(SIDE_WIDTH, 16.0, stats, vec![self.history.chart()])
        };
        vec![header(title(TITLE), self.peak()), body]
    }

    fn render_slim(&self, size: WidgetSize) -> UiNode {
        let Some(busiest) = self.ranked().first().copied() else {
            return slim_notice(size, "磁碟", self.empty_label(), SemanticColor::Tertiary);
        };
        if self.style == Style::Trend {
            let flows = [(READ, self.read()), (WRITE, self.write())];
            return slim_flows(size, &flows, Some(self.history.chart()));
        }
        let ring = self.disk_ring(busiest).with_width(SLIM_RING_DIP);
        let name = display_name(&busiest.name);
        if size == WidgetSize::Narrow1x2 {
            let line = |content: &str, color| {
                colored(format!("[center]{content}"), FONT_SECONDARY_MIN_DIP, color)
            };
            return slim_card(vec![
                UiNode::Spacer,
                row(0.0, vec![ring]),
                pad(6.0),
                line(&name, SemanticColor::Primary),
                pad(2.0),
                line(ACTIVE_TIME, SemanticColor::Secondary),
                UiNode::Spacer,
            ]);
        }
        let rate = |flow, rate: &Rate| {
            row(
                4.0,
                vec![arrow(flow, rate), secondary(rate.text()), UiNode::Spacer],
            )
        };
        slim_card(vec![
            UiNode::Spacer,
            row(
                10.0,
                vec![
                    ring,
                    column(
                        1.0,
                        vec![
                            secondary(format!("{name} 活動")),
                            rate(READ, &self.read()),
                            rate(WRITE, &self.write()),
                        ],
                    )
                    .with_flex_share(1.0),
                ],
            ),
            UiNode::Spacer,
        ])
    }

    /// 等待資料或沒有磁碟：保留兩個方向的位置，數值留空。
    fn render_empty(&self, size: WidgetSize) -> Vec<UiNode> {
        let blank = Rate::none();
        let mut children = vec![title(TITLE)];
        if size == WidgetSize::Tall2x4 {
            children.extend(flow_hero(READ, &blank, HERO_DIP));
            children.extend(flow_hero(WRITE, &blank, HERO_DIP));
        } else {
            children.push(flow_pair(
                &[(READ, blank.clone()), (WRITE, blank)],
                HERO_DIP,
            ));
        }
        children.push(FlowHistory::default().chart());
        children.push(secondary(self.empty_label()));
        children
    }

    /// 標題列：右側為統計涵蓋的時間。
    fn session_header(&self) -> UiNode {
        header(title(TITLE), Some(note(self.history.session.span_text())))
    }

    /// 讀取與寫入並排，各附平均、最高與累計。
    fn panels(&self, size: f32) -> [UiNode; 2] {
        [
            flow_panel(
                READ,
                &self.read(),
                size,
                session_rows(&self.history, 0, Rate::bytes),
            ),
            flow_panel(
                WRITE,
                &self.write(),
                size,
                session_rows(&self.history, 1, Rate::bytes),
            ),
        ]
    }

    fn live(&self) -> UiNode {
        live_chart(&self.history, self.history.chart(), Rate::bytes)
    }

    /// 活動時間的走勢；計數器從來沒有回報時改畫速率。
    fn activity_chart(&self) -> UiNode {
        let Some(chart) = self.history.level_chart(SemanticColor::Accent) else {
            return self.live();
        };
        // 有多顆磁碟時，每一格取當時最忙碌的一顆
        let name = if self.devices.len() > 1 {
            "最忙碌磁碟"
        } else {
            ACTIVE_TIME
        };
        chart_block(
            format!("{name} · 過去 {} 秒", self.history.window_secs()),
            self.history
                .level_peak()
                .map(|peak| format!("最高 {:.0}%", peak * 100.0)),
            chart,
        )
    }

    /// 活動時間的顏色：偏高才上警示色，平常與內文同色。
    fn activity_ink(&self, pct: f32) -> SemanticColor {
        match self.activity_color(pct) {
            SemanticColor::Accent => SemanticColor::Primary,
            alert => alert,
        }
    }

    /// 每顆磁碟一列：讀取、寫入與活動時間；放不下時在欄位標題寫總數。
    fn device_table(&self, max: usize) -> UiNode {
        let total = self.devices.len();
        let name = if total > max {
            format!("共 {total} 顆")
        } else {
            "磁碟".to_string()
        };
        let rows = self
            .ranked()
            .into_iter()
            .take(max)
            .map(|dev| {
                vec![
                    Cell::Name(display_name(&dev.name)),
                    Cell::Value(
                        Rate::bytes(dev.read_bytes_per_sec).text(),
                        SemanticColor::Primary,
                    ),
                    Cell::Value(
                        Rate::bytes(dev.write_bytes_per_sec).text(),
                        SemanticColor::Primary,
                    ),
                    Cell::Value(
                        activity_text(dev.active_pct),
                        self.activity_ink(dev.active_pct),
                    ),
                ]
            })
            .collect();
        table(
            &[1.0, 1.1, 1.1, 0.9],
            &[&name, "讀取", "寫入", ACTIVE_TIME],
            rows,
            // 三列以上時把高度留給走勢圖
            if self.devices.len().min(max) > 2 {
                2.0
            } else {
                4.0
            },
        )
    }

    /// 只有圓環與百分比，名稱另外寫。
    fn disk_ring(&self, dev: &DiskIoDevice) -> UiNode {
        UiNode::RingGauge {
            label: String::new(),
            ratio: (dev.active_pct / 100.0).clamp(0.0, 1.0),
            value_text: activity_text(dev.active_pct),
            color: self.activity_color(dev.active_pct),
        }
    }

    /// 圓環、名稱與該磁碟的讀寫速率。
    fn disk_cell(&self, dev: &DiskIoDevice, rates: bool) -> UiNode {
        let mut children = vec![
            centered(self.disk_ring(dev).with_width(SLIM_RING_DIP)),
            pad(2.0),
            colored(
                format!("[center]{}", display_name(&dev.name)),
                FONT_SECONDARY_MIN_DIP,
                SemanticColor::Primary,
            ),
        ];
        if rates {
            for (flow, bytes) in [
                (READ, dev.read_bytes_per_sec),
                (WRITE, dev.write_bytes_per_sec),
            ] {
                let rate = Rate::bytes(bytes);
                children.push(centered_row(vec![
                    arrow(flow, &rate),
                    secondary(rate.text()),
                ]));
            }
        }
        column(1.0, children)
    }

    /// 每顆磁碟一個圓環，排成 `columns` 欄；`max` 為最多幾顆。
    fn disk_rings(&self, columns: usize, max: usize, rates: bool) -> UiNode {
        let ranked = self.ranked();
        let rows = ranked[..ranked.len().min(max)]
            .chunks(columns)
            .map(|chunk| {
                let mut cells: Vec<UiNode> =
                    chunk.iter().map(|dev| self.disk_cell(dev, rates)).collect();
                if ranked.len() > columns {
                    cells.resize_with(columns, || column(0.0, Vec::new()));
                }
                halves(8.0, cells)
            })
            .collect();
        column(10.0, rows)
    }

    /// 只有一顆磁碟：圓環在左，右側為內容。
    fn lead_ring(&self, dev: &DiskIoDevice, beside: Vec<UiNode>) -> UiNode {
        row(
            16.0,
            vec![
                column(0.0, vec![self.disk_ring(dev)]).with_width(LEAD_RING_DIP),
                column(3.0, beside).with_flex_share(1.0),
            ],
        )
    }

    /// 放不下的磁碟數，接在標題後面。
    fn counted_header(&self, max: usize) -> UiNode {
        let hidden = self.devices.len().saturating_sub(max);
        if hidden == 0 {
            self.session_header()
        } else {
            header(title(TITLE), Some(note(format!("另有 {hidden} 顆"))))
        }
    }

    /// 各磁碟的活動時間條（2×4）。
    fn activity_bars(&self, max: usize) -> Vec<UiNode> {
        self.ranked()
            .into_iter()
            .take(max)
            .map(|dev| UiNode::ProgressBar {
                label: display_name(&dev.name),
                ratio: bar_ratio(dev.active_pct),
                value_text: activity_text(dev.active_pct),
                color: self.activity_color(dev.active_pct),
            })
            .collect()
    }

    fn tall_trend(&self) -> Vec<UiNode> {
        const MAX_ROWS: usize = 2;
        let lane = |flow, rate: &Rate, lane| {
            let [_, best, _] = session_rows(&self.history, lane, Rate::bytes);
            flow_panel(flow, rate, 24.0, [best])
        };
        let hidden = self.devices.len().saturating_sub(MAX_ROWS);
        let mut activity = vec![heading(
            ACTIVE_TIME,
            (hidden > 0).then(|| format!("另有 {hidden} 顆")),
        )];
        activity.extend(self.ranked().into_iter().take(MAX_ROWS).map(|dev| {
            row(
                CARD_GAP_COMPACT_DIP,
                vec![
                    secondary(display_name(&dev.name)),
                    UiNode::Spacer,
                    text(
                        activity_text(dev.active_pct),
                        FONT_SECONDARY_MIN_DIP,
                        500,
                        self.activity_ink(dev.active_pct),
                    ),
                ],
            )
        }));
        vec![
            title(TITLE),
            lane(READ, &self.read(), 0),
            lane(WRITE, &self.write(), 1),
            self.history.chart(),
            rule(),
            column(3.0, activity),
        ]
    }

    fn tall_ring(&self) -> Vec<UiNode> {
        const MAX_BARS: usize = 2;
        let ranked = self.ranked();
        let mut children = vec![title(TITLE)];
        if let Some(busiest) = ranked.first() {
            // 要列出其他磁碟時圓環小一些；引擎未指定寬度的圓環至少 64 DIP
            let ring = self.disk_ring(busiest);
            children.push(if ranked.len() > 1 {
                centered(ring.with_width(SLIM_RING_DIP))
            } else {
                lead(ring, LEAD_RING_DIP)
            });
            children.push(colored(
                format!("[center]{} {ACTIVE_TIME}", display_name(&busiest.name)),
                FONT_SECONDARY_MIN_DIP,
                SemanticColor::Secondary,
            ));
        }
        children.push(detail_row("讀取", self.read().text()));
        children.push(detail_row("寫入", self.write().text()));
        children.push(rule());
        if ranked.len() > 1 {
            let hidden = ranked.len().saturating_sub(1 + MAX_BARS);
            children.push(heading(
                "其他磁碟",
                (hidden > 0).then(|| format!("另有 {hidden} 顆")),
            ));
            children.extend(self.activity_bars(1 + MAX_BARS).into_iter().skip(1));
        }
        if ranked.len() < 3 {
            let chart = self
                .history
                .level_chart(SemanticColor::Accent)
                .unwrap_or_else(|| self.history.chart());
            children.push(chart_block(
                format!("過去 {} 秒", self.history.window_secs()),
                None,
                chart,
            ));
        }
        children
    }

    fn large_trend(&self) -> Vec<UiNode> {
        vec![
            self.session_header(),
            halves(20.0, self.panels(HERO_DIP)),
            self.live(),
            rule(),
            self.device_table(3),
        ]
    }

    fn large_ring(&self) -> Vec<UiNode> {
        let ranked = self.ranked();
        let totals = halves(20.0, self.flow_rows());
        match ranked.as_slice() {
            [only] => vec![
                self.session_header(),
                self.lead_ring(
                    only,
                    vec![
                        UiNode::Spacer,
                        text(
                            format!("{} {ACTIVE_TIME}", display_name(&only.name)),
                            FONT_BODY_MIN_DIP,
                            600,
                            SemanticColor::Primary,
                        ),
                        pad(2.0),
                        flow_line(READ, &self.read()),
                        flow_line(WRITE, &self.write()),
                        UiNode::Spacer,
                    ],
                ),
                self.activity_chart(),
                rule(),
                totals,
            ],
            devices if devices.len() <= 3 => vec![
                self.session_header(),
                self.disk_rings(devices.len(), 3, true),
                self.activity_chart(),
                rule(),
                totals,
            ],
            _ => vec![
                self.counted_header(6),
                self.disk_rings(3, 6, false),
                self.activity_chart(),
                rule(),
                halves(
                    20.0,
                    [
                        flow_line(READ, &self.read()),
                        flow_line(WRITE, &self.write()),
                    ],
                ),
            ],
        }
    }

    /// 兩個方向的平均、最高與累計，不含目前速率的大數字。
    fn flow_rows(&self) -> [UiNode; 2] {
        [(READ, self.read(), 0), (WRITE, self.write(), 1)].map(|(flow, rate, lane)| {
            let name = row(
                4.0,
                vec![arrow(flow, &rate), secondary(flow.label), UiNode::Spacer],
            );
            let mut children = vec![name];
            children.extend(
                session_rows(&self.history, lane, Rate::bytes)
                    .into_iter()
                    .map(|(label, value)| detail_row(label, value)),
            );
            column(3.0, children)
        })
    }

    fn wide_trend(&self) -> Vec<UiNode> {
        let [read, write] = self.panels(HERO_DIP);
        let mut main = vec![self.live()];
        main.push(long_chart(&self.history, Rate::bytes).unwrap_or_else(|| self.activity_chart()));
        main.push(rule());
        main.push(self.device_table(4));
        vec![
            self.session_header(),
            panes(
                16.0,
                vec![
                    (
                        WIDE_SIDE_WIDTH,
                        vec![read, UiNode::Spacer, rule(), UiNode::Spacer, write],
                    ),
                    (0.0, main),
                ],
            ),
        ]
    }

    fn wide_ring(&self) -> Vec<UiNode> {
        let ranked = self.ranked();
        let throughput = vec![halves(16.0, self.panels(20.0)), self.live()];
        let left = match ranked.as_slice() {
            [only] => vec![
                self.lead_ring(
                    only,
                    vec![
                        UiNode::Spacer,
                        text(
                            display_name(&only.name),
                            FONT_BODY_MIN_DIP,
                            600,
                            SemanticColor::Primary,
                        ),
                        secondary(ACTIVE_TIME),
                        UiNode::Spacer,
                    ],
                ),
                self.activity_chart(),
            ],
            [_, _] => vec![self.disk_rings(2, 2, true), self.activity_chart()],
            many => {
                // 圓環自成一列，每顆的速率改列在下方的表格
                let columns = many.len().min(MAX_RINGS);
                return vec![
                    self.counted_header(MAX_RINGS),
                    self.disk_rings(columns, MAX_RINGS, false),
                    rule(),
                    panes(
                        16.0,
                        vec![
                            (
                                TABLE_WIDTH,
                                if many.len() <= 3 {
                                    vec![self.device_table(3), self.activity_chart()]
                                } else {
                                    vec![self.device_table(MAX_RINGS), UiNode::Spacer]
                                },
                            ),
                            (0.0, throughput),
                        ],
                    ),
                ];
            }
        };
        vec![
            self.session_header(),
            panes(16.0, vec![(0.0, left), (0.0, throughput)]),
        ]
    }
}

/// 活動時間條的比例：1–5% 仍畫成一小段橫條。
fn bar_ratio(pct: f32) -> f32 {
    if pct < 0.5 {
        0.0
    } else {
        (pct / 100.0).clamp(MIN_VISIBLE_RATIO, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use deskkit_sdk::DiskIoSnapshot;

    use super::*;
    use crate::test_support::{SIZES, bars, is_large, joined, node_count, rings, texts};

    fn device(name: &str, read: u64, write: u64, active_pct: f32) -> DiskIoDevice {
        DiskIoDevice {
            name: name.to_string(),
            read_bytes_per_sec: read,
            write_bytes_per_sec: write,
            active_pct,
        }
    }

    fn batch(active: f32) -> PerformanceBatch {
        const MIB: u64 = 1024 * 1024;
        PerformanceBatch {
            disk_io: Some(DiskIoSnapshot {
                devices: vec![
                    device("1 D: E:", 0, MIB / 2, 4.0),
                    device("0 C:", 12 * MIB, 3 * MIB, active),
                    device("2", 0, 0, 0.0),
                ],
            }),
            ..PerformanceBatch::default()
        }
    }

    #[test]
    fn unknown_activity_is_a_dash_not_zero() {
        for style in ["trend", "ring"] {
            let mut mode = DiskIo::default();
            mode.configure("disk_io_display_style", style);
            let mut unknown = batch(37.0);
            for dev in &mut unknown.disk_io.as_mut().expect("disks").devices {
                dev.active_pct = deskkit_sdk::UNKNOWN_PCT;
            }
            assert!(mode.on_performance(&unknown, 1_000));
            for size in SIZES {
                // 1×2、2×1 的走勢風格只有速率
                if size.is_slim() && style == "trend" {
                    continue;
                }
                let node = mode.render(size);
                let mut shown = texts(&node);
                shown.extend(rings(&node).into_iter().map(|(_, value)| value));
                shown.extend(
                    node.to_flat_nodes()
                        .into_iter()
                        .filter_map(|n| match n.kind {
                            deskkit_sdk::FlatNodeKind::ProgressBar { value_text, .. } => {
                                Some(value_text)
                            }
                            _ => None,
                        }),
                );
                assert!(
                    shown.iter().any(|t| t.ends_with("--")),
                    "{size:?} {shown:?}"
                );
                assert!(!shown.iter().any(|t| t.contains('%')), "{size:?} {shown:?}");
            }
        }
    }

    #[test]
    fn waiting_for_too_long_becomes_no_data() {
        let mut mode = DiskIo::default();
        assert!(!mode.tick(1_000));
        assert!(mode.tick(6_000));
        assert!(texts(&mode.render(WidgetSize::Medium4x2)).contains(&"無資料".to_string()));
    }

    #[test]
    fn disk_names_stay_short() {
        assert_eq!(display_name("0 C:"), "C:");
        assert_eq!(display_name("1 D: E:"), "D: E:");
        assert_eq!(display_name("1 D: E: F: G:"), "D: +3");
        assert_eq!(display_name("2"), "磁碟 2");
    }

    #[test]
    fn trend_shows_both_rates_and_activity_in_every_size() {
        let mut mode = DiskIo::default();
        assert!(!mode.on_performance(&PerformanceBatch::default(), 0));
        assert!(mode.on_performance(&batch(37.0), 1_000));
        for size in SIZES {
            let node = mode.render(size);
            let texts = texts(&node);
            assert!(texts.contains(&"12.0".to_string()), "{size:?} {texts:?}");
            assert!(
                texts.iter().any(|t| t == "3.50" || t == "寫入 3.50 MB/s"),
                "{size:?} {texts:?}"
            );
            // 活動時間一律寫明，不會被讀成容量使用率
            assert!(
                size.is_slim() || texts.iter().any(|t| t.contains(ACTIVE_TIME)),
                "{size:?}"
            );
            assert!(texts.iter().all(|t| !t.contains("使用中")));
        }
    }

    #[test]
    fn device_bars_are_ranked_and_keep_small_activity_visible() {
        let mut mode = DiskIo::default();
        mode.on_performance(&batch(37.0), 1_000);
        mode.configure("disk_io_display_style", "ring");
        let list = bars(&mode.render(WidgetSize::Tall2x4));
        let labels: Vec<&str> = list.iter().map(|(l, _)| l.as_str()).collect();
        // 最忙碌的一顆已經畫成圓環，不在清單中重複
        assert_eq!(labels, ["D: E:", "磁碟 2"]);
        assert!((list[0].1 - MIN_VISIBLE_RATIO).abs() < 0.001);
        assert!(list[1].1.abs() < f32::EPSILON);
    }

    #[test]
    fn large_cards_ring_every_disk_and_small_ones_the_busiest() {
        let mut mode = DiskIo::default();
        mode.configure("disk_io_display_style", "ring");
        mode.on_performance(&batch(37.0), 1_000);
        for size in SIZES {
            let node = mode.render(size);
            let values: Vec<String> = rings(&node).into_iter().map(|(_, value)| value).collect();
            if is_large(size) {
                assert_eq!(values, ["37%", "4%", "0%"], "{size:?}");
            } else {
                assert_eq!(values, ["37%"], "{size:?}");
            }
            assert!(joined(&node).contains("C:"), "{size:?}");
        }
    }

    /// 磁碟再多，節點數也有上限，而且一定寫明總數或沒列出的數量。
    #[test]
    fn many_disks_stay_bounded_and_announced() {
        for style in ["trend", "ring"] {
            for count in [1_u64, 3, 8, 26] {
                let mut mode = DiskIo::default();
                mode.configure("disk_io_display_style", style);
                let devices = (0..count)
                    .map(|i| device(&format!("{i}"), i << 20, 0, 3.0))
                    .collect();
                mode.on_performance(
                    &PerformanceBatch {
                        disk_io: Some(DiskIoSnapshot { devices }),
                        ..PerformanceBatch::default()
                    },
                    1_000,
                );
                for size in SIZES {
                    let node = mode.render(size);
                    assert!(node_count(&node) < 200, "{style} {count} {size:?}");
                    if count >= 8 && (is_large(size) || size == WidgetSize::Tall2x4) {
                        let text = joined(&node);
                        assert!(
                            text.contains("另有") || text.contains(&format!("共 {count} 顆")),
                            "{style} {count} {size:?} {text}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn peak_covers_the_whole_window_and_both_directions() {
        let mut mode = DiskIo::default();
        assert!(
            texts(&mode.render(WidgetSize::Medium4x2))
                .iter()
                .all(|t| !t.contains("峰值"))
        );
        mode.on_performance(&batch(37.0), 1_000);
        let mut quiet = batch(1.0);
        if let Some(io) = quiet.disk_io.as_mut() {
            io.devices[1].read_bytes_per_sec = 0;
        }
        mode.on_performance(&quiet, 2_000);
        assert!(
            texts(&mode.render(WidgetSize::Medium4x2)).contains(&"30 秒峰值 12.0 MB/s".to_string())
        );
    }

    #[test]
    fn waiting_state_shows_no_value_at_all() {
        let mode = DiskIo::default();
        for size in SIZES {
            let node = mode.render(size);
            assert!(joined(&node).contains("更新中…"), "{size:?}");
            for text in texts(&node) {
                assert!(
                    !text.contains(|c: char| c.is_ascii_digit() || c == '-'),
                    "{size:?} {text}"
                );
            }
        }
    }

    #[test]
    fn redraws_only_when_the_card_would_look_different() {
        let mut mode = DiskIo::default();
        assert!(mode.on_performance(&batch(37.0), 1_000));
        // 同一秒的相同資料、卡面看不出的變化：不重繪
        assert!(!mode.on_performance(&batch(37.0), 1_250));
        assert!(!mode.on_performance(&batch(37.2), 1_500));
        assert!(mode.on_performance(&batch(38.0), 1_750));
        // 還沒畫滿時，每秒從右邊多一格
        assert!(mode.on_performance(&batch(38.0), 2_000));
        assert!(mode.on_performance(&batch(38.0), 3_000));
        let mut burst = batch(38.0);
        if let Some(io) = burst.disk_io.as_mut() {
            io.devices[0].write_bytes_per_sec *= 9;
        }
        assert!(mode.on_performance(&burst, 4_000));
        assert!(mode.on_performance(&burst, 5_000));
        assert_eq!(mode.history.len(), 5);
        // 整條畫滿同一個值時，推進一秒也不重繪
        for second in 6..=55 {
            mode.on_performance(&batch(38.0), second * 1_000);
        }
        assert!(!mode.on_performance(&batch(38.0), 56_000));
    }

    #[test]
    fn missing_disk_is_not_reported_as_waiting() {
        let diskless = PerformanceBatch {
            disk_io: Some(DiskIoSnapshot::default()),
            ..PerformanceBatch::default()
        };
        for style in ["trend", "ring"] {
            let mut mode = DiskIo::default();
            mode.configure("disk_io_display_style", style);
            let has = |mode: &DiskIo, size, text: &str| joined(&mode.render(size)).contains(text);
            for size in SIZES {
                assert!(has(&mode, size, "更新中…"), "{style} {size:?}");
            }
            assert!(mode.on_performance(&diskless, 1_000));
            assert!(!mode.on_performance(&diskless, 2_000));
            for size in SIZES {
                assert!(has(&mode, size, "沒有實體磁碟"), "{style} {size:?}");
                assert!(!has(&mode, size, "更新中…"), "{style} {size:?}");
            }
        }
    }

    #[test]
    fn threshold_controls_the_alert_colour() {
        let mut mode = DiskIo::default();
        assert_eq!(mode.activity_color(75.0), SemanticColor::Warning);
        mode.configure("high_activity_threshold", "70");
        assert_eq!(mode.activity_color(75.0), SemanticColor::Danger);
        mode.configure("high_activity_threshold", "bad");
        assert_eq!(mode.activity_color(75.0), SemanticColor::Danger);
    }
}
