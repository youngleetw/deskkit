//! 系統總覽：處理器、顯示卡與記憶體的使用率，或只看其中一項。
//!
//! 沒有顯示卡資料的電腦只列出處理器與記憶體，版面依項目數重新分配，不留空位。

use deskkit_sdk::{MaskedTelemetryBatch, MemorySnapshot, SemanticColor, UiNode, WidgetSize};

use crate::shared::{
    History, Levels, TITLE_SIZE, WAITING, bar, caption, card, chart, clock, empty_card,
    fixed_column, flex_column, format_pair, header, hero, meter, note, number, peak_pct, percent,
    read_bool, read_threshold, ring, row, seconds_span, short_adapter_name, split_card, spread,
    stack, text, title, trend_block,
};

/// 偏高負載起點（%）。
const WARNING_PCT: f32 = 80.0;
/// 4×2 曲線版面左側數值欄寬 (DIP)。
const STATS_WIDTH: f32 = 92.0;
/// 4×4 每列名稱與明細欄寬 (DIP)：容得下「5.25 GHz · 128 核心」。
const INFO_WIDTH: f32 = 124.0;
/// 6×4 每列名稱與明細欄寬 (DIP)。
const WIDE_INFO_WIDTH: f32 = 140.0;
/// 6×4 每列大數字欄寬 (DIP)：容得下 30 DIP 的「100%」。
const VALUE_WIDTH: f32 = 84.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    All,
    Cpu,
    Gpu,
    Ram,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChartStyle {
    Rings,
    Bars,
    Trend,
}

/// 單一指標在畫面上需要的內容。
struct Metric {
    /// 簡稱（圓環與窄版面）
    short: &'static str,
    /// 全名
    name: String,
    /// 時脈、容量等明細
    detail: String,
    pct: f32,
    points: Vec<f32>,
}

/// 系統總覽模式的狀態。
#[derive(Debug)]
pub struct Overview {
    shown: Shown,
    style: ChartStyle,
    show_freq: bool,
    high_load_threshold: f32,
    cpu: Option<(f32, u32, u16)>,
    gpu: Option<deskkit_sdk::GpuSnapshot>,
    memory: Option<MemorySnapshot>,
    cpu_history: History,
    gpu_history: History,
    ram_history: History,
}

impl Default for Overview {
    fn default() -> Self {
        Self {
            shown: Shown::All,
            style: ChartStyle::Rings,
            show_freq: true,
            high_load_threshold: 90.0,
            cpu: None,
            gpu: None,
            memory: None,
            cpu_history: History::new(),
            gpu_history: History::new(),
            ram_history: History::new(),
        }
    }
}

impl Overview {
    /// 套用一筆設定。
    pub fn apply(&mut self, key: &str, value: &str) {
        match key {
            "display_mode" => {
                self.shown = match value {
                    "cpu" => Shown::Cpu,
                    "gpu" => Shown::Gpu,
                    "ram" => Shown::Ram,
                    _ => Shown::All,
                };
            }
            "chart_style" => {
                self.style = match value {
                    "bars" => ChartStyle::Bars,
                    "sparkline_combo" => ChartStyle::Trend,
                    _ => ChartStyle::Rings,
                };
            }
            "show_freq" => self.show_freq = read_bool(value),
            "overview_high_load_threshold" => read_threshold(value, &mut self.high_load_threshold),
            _ => {}
        }
    }

    /// 執行卡片動作；回傳是否已處理。
    pub fn action(&mut self, action_id: &str) -> bool {
        match action_id {
            "cycle_mode" => {
                self.shown = match self.shown {
                    Shown::All => Shown::Cpu,
                    Shown::Cpu => Shown::Gpu,
                    Shown::Gpu => Shown::Ram,
                    Shown::Ram => Shown::All,
                };
                true
            }
            "cycle_chart" => {
                self.style = match self.style {
                    ChartStyle::Rings => ChartStyle::Bars,
                    ChartStyle::Bars => ChartStyle::Trend,
                    ChartStyle::Trend => ChartStyle::Rings,
                };
                true
            }
            _ => false,
        }
    }

    /// 收下一筆遙測。
    pub fn telemetry(&mut self, batch: &MaskedTelemetryBatch) {
        if let Some(cpu) = &batch.cpu {
            let pct = cpu.total_utility_pct.clamp(0.0, 100.0);
            self.cpu = Some((pct, cpu.frequency_mhz, cpu.logical_cores));
            self.cpu_history.push(pct / 100.0);
        }
        if let Some(gpu) = &batch.gpu {
            self.gpu_history
                .push((gpu.utilization_pct / 100.0).clamp(0.0, 1.0));
            self.gpu = Some(gpu.clone());
        }
        if let Some(memory) = &batch.memory {
            self.ram_history
                .push((memory.used_pct / 100.0).clamp(0.0, 1.0));
            self.memory = Some(memory.clone());
        }
    }

    fn levels(&self) -> Levels {
        Levels {
            danger: self.high_load_threshold,
            warning: WARNING_PCT,
        }
    }

    fn cpu_metric(&self) -> Option<Metric> {
        let (pct, mhz, cores) = self.cpu?;
        let mut parts = Vec::with_capacity(2);
        if self.show_freq {
            parts.extend(clock(mhz));
        }
        if cores > 0 {
            parts.push(format!("{cores} 核心"));
        }
        Some(Metric {
            short: "CPU",
            name: "處理器".to_string(),
            detail: parts.join(" · "),
            pct,
            points: self.cpu_history.to_ordered_vec(),
        })
    }

    fn gpu_metric(&self) -> Option<Metric> {
        let gpu = self.gpu.as_ref()?;
        Some(Metric {
            short: "GPU",
            name: short_adapter_name(&gpu.adapter_name),
            detail: if gpu.vram_total_bytes > 0 {
                format_pair(gpu.vram_used_bytes, gpu.vram_total_bytes)
            } else {
                String::new()
            },
            pct: gpu.utilization_pct.clamp(0.0, 100.0),
            points: self.gpu_history.to_ordered_vec(),
        })
    }

    fn ram_metric(&self) -> Option<Metric> {
        let memory = self.memory.as_ref()?;
        Some(Metric {
            short: "RAM",
            name: "記憶體".to_string(),
            detail: if memory.total_bytes > 0 {
                format_pair(memory.used_bytes, memory.total_bytes)
            } else {
                String::new()
            },
            pct: memory.used_pct.clamp(0.0, 100.0),
            points: self.ram_history.to_ordered_vec(),
        })
    }

    /// 產生版面。
    #[must_use]
    pub fn render(&self, size: WidgetSize) -> UiNode {
        let (heading, metric) = match self.shown {
            Shown::All => {
                let metrics: Vec<Metric> =
                    [self.cpu_metric(), self.gpu_metric(), self.ram_metric()]
                        .into_iter()
                        .flatten()
                        .collect();
                return if metrics.is_empty() {
                    empty_card("系統", WAITING)
                } else {
                    self.render_all(size, &metrics)
                };
            }
            Shown::Cpu => ("處理器", self.cpu_metric()),
            Shown::Gpu => ("顯示卡", self.gpu_metric()),
            Shown::Ram => ("記憶體", self.ram_metric()),
        };
        match metric {
            Some(metric) => self.render_single(size, &metric),
            // 其他指標都到了，只有顯示卡沒有：這台電腦沒有可讀的顯示卡資料
            None if self.shown == Shown::Gpu && self.cpu.is_some() => {
                empty_card(heading, "未偵測到顯示卡")
            }
            None => empty_card(heading, WAITING),
        }
    }

    fn metric_ring(&self, label: &str, m: &Metric) -> UiNode {
        ring(label, m.pct, percent(m.pct), self.levels().color(m.pct))
    }

    fn metric_bar(&self, m: &Metric) -> UiNode {
        bar(m.pct / 100.0, self.levels().color(m.pct))
    }

    fn metric_hero(&self, m: &Metric, size: f32) -> UiNode {
        hero(percent(m.pct), size, self.levels().text_color(m.pct))
    }

    fn render_all(&self, size: WidgetSize, metrics: &[Metric]) -> UiNode {
        match (size, self.style) {
            (WidgetSize::Small2x2, ChartStyle::Trend) => self.small_trend(metrics),
            (WidgetSize::Small2x2, _) => {
                let text_size = if metrics.len() > 2 { TITLE_SIZE } else { 15.0 };
                let rows = metrics
                    .iter()
                    .map(|m| {
                        meter(
                            m.short,
                            percent(m.pct),
                            m.pct / 100.0,
                            self.levels().color(m.pct),
                            text_size,
                        )
                    })
                    .collect();
                card(0.0, Self::balanced(rows, metrics.len()))
            }
            (WidgetSize::Medium4x2, ChartStyle::Rings) => {
                split_card(20.0, self.ring_columns(metrics))
            }
            (WidgetSize::Medium4x2, ChartStyle::Bars) => {
                let rows = metrics.iter().map(|m| self.detailed_meter(m)).collect();
                card(0.0, Self::balanced(rows, metrics.len()))
            }
            (WidgetSize::Medium4x2, ChartStyle::Trend) => self.medium_trend(metrics),
            (WidgetSize::Large4x4, ChartStyle::Rings) => self.large_rings(metrics),
            (WidgetSize::Large4x4, ChartStyle::Bars) => {
                Self::metric_rows(metrics, |m| self.large_bar_row(m))
            }
            (WidgetSize::Large4x4, ChartStyle::Trend) => Self::metric_rows(metrics, |m| {
                row(
                    16.0,
                    vec![
                        Self::centered(INFO_WIDTH, self.info_with_value(m)),
                        Self::chart_column(m),
                    ],
                )
            }),
            (WidgetSize::XLarge6x4, style) => {
                Self::metric_rows(metrics, |m| self.wide_row(m, style, metrics.len()))
            }
        }
    }

    /// 項目少於三個時上下也留彈性間隔，內容不會被推到卡片兩端。
    fn balanced(rows: Vec<UiNode>, count: usize) -> Vec<UiNode> {
        let mut out = spread(rows);
        if count < 3 {
            out.insert(0, UiNode::Spacer);
            out.push(UiNode::Spacer);
        }
        out
    }

    fn ring_columns(&self, metrics: &[Metric]) -> Vec<UiNode> {
        metrics
            .iter()
            .map(|m| flex_column(0.0, vec![self.metric_ring(m.short, m)]))
            .collect()
    }

    /// 2×2 曲線：處理器數字與走勢，其餘指標併為底部一列。
    fn small_trend(&self, metrics: &[Metric]) -> UiNode {
        let Some((first, rest)) = metrics.split_first() else {
            return empty_card("系統", WAITING);
        };
        let mut children = vec![
            title(first.short),
            self.metric_hero(first, 32.0),
            chart(&first.points, SemanticColor::Accent, 2),
        ];
        if !rest.is_empty() {
            children.push(row(
                4.0,
                spread(
                    rest.iter()
                        .map(|m| note(format!("{} {}", m.short, percent(m.pct))))
                        .collect(),
                ),
            ));
        }
        card(3.0, children)
    }

    /// 4×2 條狀：名稱、明細與數值同列，其下為全寬橫條。
    fn detailed_meter(&self, m: &Metric) -> UiNode {
        stack(
            0.0,
            vec![
                row(
                    8.0,
                    vec![
                        number(m.short, TITLE_SIZE, 600, SemanticColor::Primary),
                        note(m.detail.clone()),
                        UiNode::Spacer,
                        number(
                            percent(m.pct),
                            TITLE_SIZE,
                            600,
                            self.levels().text_color(m.pct),
                        ),
                    ],
                ),
                self.metric_bar(m),
            ],
        )
    }

    /// 4×2 曲線：左側為各指標目前數值，右側為第一個指標的走勢。
    fn medium_trend(&self, metrics: &[Metric]) -> UiNode {
        let stats = metrics
            .iter()
            .map(|m| {
                row(
                    6.0,
                    vec![
                        note(m.short),
                        UiNode::Spacer,
                        number(percent(m.pct), 18.0, 600, self.levels().text_color(m.pct)),
                    ],
                )
            })
            .collect();
        let mut columns = vec![fixed_column(
            STATS_WIDTH,
            0.0,
            Self::balanced(stats, metrics.len()),
        )];
        if let Some(first) = metrics.first() {
            columns.push(flex_column(0.0, vec![Self::labelled_trend(first, 3)]));
        }
        split_card(20.0, columns)
    }

    fn labelled_trend(m: &Metric, grid_lines: u8) -> UiNode {
        trend_block(
            format!("{} · {}", m.short, seconds_span(m.points.len())),
            &m.points,
            SemanticColor::Accent,
            grid_lines,
        )
    }

    /// 4×4 圓環：圓環列、處理器走勢、各指標明細。
    fn large_rings(&self, metrics: &[Metric]) -> UiNode {
        let mut children =
            vec![stack(0.0, vec![row(16.0, self.ring_columns(metrics))]).with_flex_share(3.0)];
        if let Some(first) = metrics.first() {
            children.push(UiNode::divider());
            children.push(Self::labelled_trend(first, 3));
        }
        let details: Vec<UiNode> = metrics
            .iter()
            .filter(|m| !m.detail.is_empty())
            .map(|m| {
                let label = if m.short == "GPU" {
                    "顯示記憶體"
                } else {
                    m.name.as_str()
                };
                crate::shared::stat_row(label, m.detail.clone(), 12.5)
            })
            .collect();
        if !details.is_empty() {
            children.push(UiNode::divider());
            children.push(stack(7.0, details));
        }
        card(10.0, children)
    }

    /// 每個指標一列，列與列之間以細分隔線區隔。
    fn metric_rows(metrics: &[Metric], build: impl Fn(&Metric) -> UiNode) -> UiNode {
        let mut children = Vec::with_capacity(metrics.len() * 2);
        for (idx, m) in metrics.iter().enumerate() {
            if idx > 0 {
                children.push(UiNode::divider());
            }
            children.push(build(m));
        }
        card(10.0, children)
    }

    fn centered(width: f32, mut children: Vec<UiNode>) -> UiNode {
        children.insert(0, UiNode::Spacer);
        children.push(UiNode::Spacer);
        fixed_column(width, 2.0, children)
    }

    fn info(m: &Metric) -> Vec<UiNode> {
        let mut out = vec![text(m.name.clone(), 15.0, 600, SemanticColor::Primary)];
        if !m.detail.is_empty() {
            out.push(note(m.detail.clone()));
        }
        out
    }

    fn info_with_value(&self, m: &Metric) -> Vec<UiNode> {
        let mut out = vec![title(m.name.clone()), self.metric_hero(m, 28.0)];
        if !m.detail.is_empty() {
            out.push(note(m.detail.clone()));
        }
        out
    }

    fn chart_column(m: &Metric) -> UiNode {
        flex_column(0.0, vec![chart(&m.points, SemanticColor::Accent, 2)])
    }

    /// 4×4 條狀的一列：名稱與明細在左、大數字在右，其下為全寬橫條。
    fn large_bar_row(&self, m: &Metric) -> UiNode {
        stack(
            4.0,
            vec![
                UiNode::Spacer,
                row(
                    12.0,
                    vec![flex_column(2.0, Self::info(m)), self.metric_hero(m, 30.0)],
                ),
                self.metric_bar(m),
                UiNode::Spacer,
            ],
        )
    }

    /// 6×4 的一列：圖形、名稱與明細、走勢（或橫條）三欄，各欄寬度固定。
    fn wide_row(&self, m: &Metric, style: ChartStyle, count: usize) -> UiNode {
        let mut info = Self::info(m);
        let columns = match style {
            ChartStyle::Rings => {
                info.push(caption(format!("峰值 {}", percent(peak_pct(&m.points)))));
                let ring_width = if count > 2 { 88.0 } else { 116.0 };
                vec![
                    fixed_column(ring_width, 0.0, vec![self.metric_ring("", m)]),
                    Self::centered(WIDE_INFO_WIDTH, info),
                    Self::chart_column(m),
                ]
            }
            ChartStyle::Bars => vec![
                Self::centered(WIDE_INFO_WIDTH, info),
                flex_column(
                    0.0,
                    vec![UiNode::Spacer, self.metric_bar(m), UiNode::Spacer],
                ),
                self.value_column(m),
            ],
            ChartStyle::Trend => vec![
                Self::centered(WIDE_INFO_WIDTH, info),
                self.value_column(m),
                Self::chart_column(m),
            ],
        };
        row(18.0, columns)
    }

    /// 靠右對齊的大數字欄。
    fn value_column(&self, m: &Metric) -> UiNode {
        Self::centered(
            VALUE_WIDTH,
            vec![row(0.0, vec![UiNode::Spacer, self.metric_hero(m, 30.0)])],
        )
    }

    fn centered_detail(m: &Metric) -> Option<UiNode> {
        (!m.detail.is_empty()).then(|| note(format!("[center]{}", m.detail)))
    }

    /// 單一指標：依風格以圓環、橫條或大數字為主角，配上該指標自己的走勢。
    fn render_single(&self, size: WidgetSize, m: &Metric) -> UiNode {
        let detail = || (!m.detail.is_empty()).then(|| note(m.detail.clone()));
        let trend = |grid| {
            trend_block(
                seconds_span(m.points.len()),
                &m.points,
                SemanticColor::Accent,
                grid,
            )
        };
        let focus = |number_size: f32| -> Vec<UiNode> {
            match self.style {
                ChartStyle::Rings => vec![self.metric_ring("", m)],
                ChartStyle::Bars => vec![self.metric_hero(m, number_size), self.metric_bar(m)],
                ChartStyle::Trend => vec![self.metric_hero(m, number_size)],
            }
        };
        match size {
            WidgetSize::Small2x2 => {
                let mut children = vec![title(m.name.clone())];
                match self.style {
                    ChartStyle::Rings => {
                        children.push(self.metric_ring("", m));
                        children.extend(Self::centered_detail(m));
                    }
                    ChartStyle::Bars => {
                        children.push(self.metric_hero(m, 38.0));
                        children.push(UiNode::Spacer);
                        children.push(self.metric_bar(m));
                        children.extend(detail());
                    }
                    ChartStyle::Trend => {
                        children.push(self.metric_hero(m, 34.0));
                        children.extend(detail());
                        children.push(chart(&m.points, SemanticColor::Accent, 2));
                    }
                }
                card(3.0, children)
            }
            WidgetSize::Medium4x2 => {
                let left = if self.style == ChartStyle::Rings {
                    vec![self.metric_ring("", m)]
                } else {
                    let mut left = vec![title(m.name.clone())];
                    left.extend(focus(38.0));
                    left.extend(detail());
                    left
                };
                let mut right = Vec::new();
                if self.style == ChartStyle::Rings {
                    right.push(title(m.name.clone()));
                    right.extend(detail());
                }
                right.push(trend(2));
                split_card(
                    18.0,
                    vec![fixed_column(INFO_WIDTH, 3.0, left), flex_column(6.0, right)],
                )
            }
            WidgetSize::Large4x4 => {
                let mut children = vec![header(m.name.clone(), Some(m.detail.clone()))];
                if self.style == ChartStyle::Rings {
                    children.push(stack(0.0, focus(0.0)).with_flex_share(2.0));
                } else {
                    children.extend(focus(46.0));
                }
                children.push(trend(3));
                card(10.0, children)
            }
            WidgetSize::XLarge6x4 => {
                let mut left = vec![title(m.name.clone())];
                left.extend(focus(52.0));
                if self.style == ChartStyle::Rings {
                    left.extend(Self::centered_detail(m));
                } else {
                    left.extend(detail());
                    left.push(UiNode::Spacer);
                }
                split_card(
                    18.0,
                    vec![
                        fixed_column(176.0, 6.0, left),
                        UiNode::v_divider(),
                        flex_column(0.0, vec![trend(3)]),
                    ],
                )
            }
        }
    }
}
