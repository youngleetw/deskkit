//! 處理器核心：整體負載、時脈、溫度與每個邏輯處理器的負載。
//!
//! 沒有溫度感測器或逐核心資料時，對應的列與區塊整個不出現，空間讓給走勢圖。

use deskkit_sdk::{
    CpuCoreSample, MaskedTelemetryBatch, PerformanceBatch, SemanticColor, UiNode, WidgetSize,
};

use crate::shared::{
    History, LABEL_SIZE, Levels, WAITING, bar, caption, card, celsius, chart, clock, empty_card,
    fixed_column, flex_column, header, hero, meter, note, number, percent, read_bool,
    read_threshold, ring, row, seconds_span, split_card, spread, stack, stat_row, text, title,
    trend_block,
};

const HEADING: &str = "處理器";
/// 橫條格線一列最多幾條：再多就看不出長短。
const MAX_GRID_COLUMNS: usize = 8;
/// 含編號與數值的核心清單最多幾列。
const LABELLED_ROWS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Trend,
    Ring,
    Cores,
}

/// 處理器模式的狀態。
#[derive(Debug)]
pub struct Cpu {
    style: Style,
    high_load_threshold: f32,
    show_temperature: bool,
    /// 畫面上的整體負載：有逐核心資料時為同一次取樣的平均，否則為宿主回報的總量
    total_pct: Option<f32>,
    /// 走勢最後一點取自總量，等待同批次的逐核心平均取代
    pending_total_sample: bool,
    frequency_mhz: u32,
    cores: Vec<CpuCoreSample>,
    temperature: Option<f32>,
    history: History,
}

impl Default for Cpu {
    fn default() -> Self {
        Self {
            style: Style::Trend,
            high_load_threshold: 85.0,
            show_temperature: true,
            total_pct: None,
            pending_total_sample: false,
            frequency_mhz: 0,
            cores: Vec::new(),
            temperature: None,
            history: History::new(),
        }
    }
}

fn core_average(cores: &[CpuCoreSample]) -> Option<f32> {
    if cores.is_empty() {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let average = cores.iter().map(|c| c.utility_pct).sum::<f32>() / cores.len() as f32;
    Some(average.clamp(0.0, 100.0))
}

impl Cpu {
    /// 套用一筆設定。
    pub fn apply(&mut self, key: &str, value: &str) {
        match key {
            "cpu_display_style" => {
                self.style = match value {
                    "ring" => Style::Ring,
                    "cores" => Style::Cores,
                    _ => Style::Trend,
                };
            }
            "cpu_high_load_threshold" => read_threshold(value, &mut self.high_load_threshold),
            "cpu_show_temperature" => self.show_temperature = read_bool(value),
            _ => {}
        }
    }

    /// 收下一筆遙測。
    pub fn telemetry(&mut self, batch: &MaskedTelemetryBatch) {
        let Some(cpu) = &batch.cpu else {
            return;
        };
        if cpu.frequency_mhz > 0 {
            self.frequency_mhz = cpu.frequency_mhz;
        }
        // 有逐核心資料時整體負載一律取核心平均，大數字才不會與各核心數值互相矛盾
        self.pending_total_sample = self.cores.is_empty();
        if self.pending_total_sample {
            let total = cpu.total_utility_pct.clamp(0.0, 100.0);
            self.total_pct = Some(total);
            self.history.push(total / 100.0);
        }
    }

    /// 收下一筆進階效能資料。
    pub fn performance(&mut self, batch: &PerformanceBatch) {
        if let Some(snapshot) = &batch.cpu_cores {
            self.cores.clone_from(&snapshot.cores);
            if let Some(average) = core_average(&self.cores) {
                if self.pending_total_sample {
                    // 同一批次稍早以總量推入的走勢點改由核心平均取代
                    let mut kept = self.history.to_ordered_vec();
                    kept.pop();
                    self.history = History::new();
                    for value in kept {
                        self.history.push(value);
                    }
                    self.pending_total_sample = false;
                }
                self.total_pct = Some(average);
                self.history.push(average / 100.0);
            }
            if self.frequency_mhz == 0 {
                self.frequency_mhz = self
                    .cores
                    .iter()
                    .map(|c| c.frequency_mhz)
                    .max()
                    .unwrap_or(0);
            }
        }
        if let Some(zones) = &batch.thermal_zones {
            self.temperature = zones
                .iter()
                .map(|z| z.celsius)
                .filter(|c| c.is_finite())
                .reduce(f32::max);
        }
    }

    fn levels(&self) -> Levels {
        Levels {
            danger: self.high_load_threshold,
            warning: (self.high_load_threshold - 15.0).max(40.0),
        }
    }

    fn temperature_text(&self) -> Option<String> {
        self.temperature
            .filter(|_| self.show_temperature)
            .map(celsius)
    }

    /// 時脈與溫度（`3.80 GHz · 52°C`）；兩者都沒有時為 `None`。
    fn detail(&self) -> Option<String> {
        let parts: Vec<String> = clock(self.frequency_mhz)
            .into_iter()
            .chain(self.temperature_text())
            .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// 最忙碌的邏輯處理器（1 起算的編號與負載）。
    fn busiest_core(&self) -> Option<(usize, f32)> {
        self.cores
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.utility_pct.total_cmp(&b.1.utility_pct))
            .map(|(idx, core)| (idx + 1, core.utility_pct))
    }

    fn busiest_text(&self) -> Option<String> {
        self.busiest_core()
            .map(|(idx, pct)| format!("核心 {idx} · {}", percent(pct)))
    }

    /// 產生版面。
    #[must_use]
    pub fn render(&self, size: WidgetSize) -> UiNode {
        let Some(pct) = self.total_pct else {
            return empty_card(HEADING, WAITING);
        };
        // 讀不到逐核心資料時，逐核心風格改以走勢呈現，不留空白清單
        let style = if self.style == Style::Cores && self.cores.is_empty() {
            Style::Trend
        } else {
            self.style
        };
        match size {
            WidgetSize::Small2x2 => self.render_small(style, pct),
            WidgetSize::Medium4x2 => self.render_medium(style, pct),
            WidgetSize::Large4x4 => self.render_large(style, pct),
            WidgetSize::XLarge6x4 => self.render_wide(style, pct),
        }
    }

    fn focus(&self, pct: f32, size: f32) -> UiNode {
        hero(percent(pct), size, self.levels().text_color(pct))
    }

    fn ring(&self, pct: f32) -> UiNode {
        ring("", pct, percent(pct), self.levels().color(pct))
    }

    fn trend(&self, pct: f32, grid_lines: u8) -> UiNode {
        trend_block(
            seconds_span(self.history.len()),
            &self.history.to_ordered_vec(),
            self.levels().color(pct),
            grid_lines,
        )
    }

    /// 時脈、溫度、最忙核心與核心數（沒有資料的項目不出現）。
    fn stats(&self, size: f32) -> Vec<UiNode> {
        let count = (!self.cores.is_empty()).then(|| self.cores.len().to_string());
        [
            ("時脈", clock(self.frequency_mhz)),
            ("溫度", self.temperature_text()),
            ("最忙", self.busiest_text()),
            ("邏輯處理器", count),
        ]
        .into_iter()
        .filter_map(|(label, value)| value.map(|v| stat_row(label, v, size)))
        .collect()
    }

    /// 各核心負載的橫條格線：由左至右、由上至下；核心多於格數時相鄰核心取平均。
    fn core_grid(&self, rows: usize, max_columns: usize) -> Vec<UiNode> {
        if self.cores.is_empty() {
            return Vec::new();
        }
        let rows = rows.max(1);
        let columns = self
            .cores
            .len()
            .div_ceil(rows)
            .clamp(1, max_columns.clamp(1, MAX_GRID_COLUMNS));
        let group = self.cores.len().div_ceil(columns * rows).max(1);
        let cells: Vec<f32> = self.cores.chunks(group).filter_map(core_average).collect();
        cells
            .chunks(columns)
            .map(|line| {
                Self::cell_row(
                    line.iter()
                        .map(|pct| bar(pct / 100.0, self.levels().color(*pct)))
                        .collect(),
                    columns,
                    8.0,
                )
            })
            .collect()
    }

    /// 一列等寬儲存格；最後一列不足的位置以空欄補齊，各列欄寬一致。
    fn cell_row(cells: Vec<UiNode>, columns: usize, gap: f32) -> UiNode {
        let missing = columns.saturating_sub(cells.len());
        let mut out: Vec<UiNode> = cells
            .into_iter()
            .map(|cell| flex_column(0.0, vec![cell]))
            .collect();
        out.extend((0..missing).map(|_| flex_column(0.0, Vec::new())));
        row(gap, out)
    }

    /// 含編號與數值的核心清單；放不進 [`LABELLED_ROWS`] 列時改用橫條格線。
    fn core_list(&self, max_columns: usize) -> Vec<UiNode> {
        let columns = self.cores.len().div_ceil(LABELLED_ROWS).max(1);
        if columns > max_columns {
            return self.core_grid(10, MAX_GRID_COLUMNS);
        }
        let cells: Vec<UiNode> = self
            .cores
            .iter()
            .enumerate()
            .map(|(idx, core)| {
                meter(
                    &format!("核心 {}", idx + 1),
                    percent(core.utility_pct),
                    core.utility_pct / 100.0,
                    self.levels().color(core.utility_pct),
                    LABEL_SIZE,
                )
            })
            .collect();
        let mut cells = cells.into_iter().peekable();
        let mut rows = Vec::with_capacity(LABELLED_ROWS);
        while cells.peek().is_some() {
            rows.push(Self::cell_row(
                cells.by_ref().take(columns).collect(),
                columns,
                16.0,
            ));
        }
        rows
    }

    /// 核心區塊：說明列加橫條格線；沒有逐核心資料時為空。
    fn core_section(&self, rows: usize) -> Vec<UiNode> {
        if self.cores.is_empty() {
            return Vec::new();
        }
        let mut heading = vec![
            caption(format!("{} 個邏輯處理器", self.cores.len())),
            UiNode::Spacer,
        ];
        heading.extend(self.busiest_text().map(|t| caption(format!("最忙 {t}"))));
        let mut children = vec![row(8.0, heading)];
        children.extend(self.core_grid(rows, MAX_GRID_COLUMNS));
        vec![stack(5.0, children)]
    }

    fn render_small(&self, style: Style, pct: f32) -> UiNode {
        match style {
            Style::Trend => {
                let mut children = vec![title(HEADING), self.focus(pct, 34.0)];
                children.extend(self.detail().map(note));
                children.push(chart(
                    &self.history.to_ordered_vec(),
                    self.levels().color(pct),
                    2,
                ));
                card(3.0, children)
            }
            Style::Ring => {
                let mut children = vec![title(HEADING), self.ring(pct)];
                children.extend(self.detail().map(|d| {
                    text(
                        format!("[center]{d}"),
                        LABEL_SIZE,
                        400,
                        SemanticColor::Secondary,
                    )
                }));
                card(4.0, children)
            }
            Style::Cores => {
                let mut children = vec![
                    row(
                        8.0,
                        vec![
                            title(HEADING),
                            UiNode::Spacer,
                            number(percent(pct), 17.0, 600, self.levels().text_color(pct)),
                        ],
                    ),
                    UiNode::Spacer,
                ];
                children.extend(self.core_grid(4, 4));
                children.push(UiNode::Spacer);
                children.extend(self.busiest_text().map(|t| note(format!("最忙 {t}"))));
                card(3.0, children)
            }
        }
    }

    fn render_medium(&self, style: Style, pct: f32) -> UiNode {
        match style {
            Style::Trend => {
                let mut left = vec![title(HEADING), self.focus(pct, 40.0), UiNode::Spacer];
                left.extend(clock(self.frequency_mhz).map(note));
                left.extend(self.temperature_text().map(note));
                split_card(
                    18.0,
                    vec![
                        fixed_column(100.0, 2.0, left),
                        flex_column(0.0, vec![self.trend(pct, 3)]),
                    ],
                )
            }
            Style::Ring => {
                let mut right = vec![title(HEADING), UiNode::Spacer];
                right.extend(self.stats(LABEL_SIZE));
                right.push(UiNode::Spacer);
                split_card(
                    20.0,
                    vec![
                        fixed_column(120.0, 0.0, vec![self.ring(pct)]),
                        flex_column(6.0, right),
                    ],
                )
            }
            Style::Cores => {
                let mut children = vec![
                    row(
                        10.0,
                        vec![
                            title(HEADING),
                            note(self.detail().unwrap_or_default()),
                            UiNode::Spacer,
                            number(percent(pct), 20.0, 600, self.levels().text_color(pct)),
                        ],
                    ),
                    UiNode::Spacer,
                ];
                children.extend(self.core_grid(4, MAX_GRID_COLUMNS));
                card(6.0, children)
            }
        }
    }

    fn render_large(&self, style: Style, pct: f32) -> UiNode {
        let mut children = Vec::with_capacity(8);
        match style {
            Style::Trend => {
                children.push(header(HEADING, self.detail()));
                children.push(self.focus(pct, 46.0));
                children.push(self.trend(pct, 3));
            }
            Style::Ring => {
                children.push(header(HEADING, self.detail()));
                children.push(self.ring(pct).with_value_font_size(34.0));
            }
            Style::Cores => return self.render_core_list(pct, 3),
        }
        let cores = self.core_section(4);
        if !cores.is_empty() {
            children.push(UiNode::divider());
            children.extend(cores);
        }
        card(8.0, children)
    }

    /// 逐核心風格的大尺寸：標題與整體負載在上，其下整片都是核心清單。
    fn render_core_list(&self, pct: f32, max_columns: usize) -> UiNode {
        let mut heading = vec![title(HEADING)];
        heading.extend(self.detail().map(note));
        let mut children = vec![
            row(12.0, vec![flex_column(3.0, heading), self.focus(pct, 34.0)]),
            UiNode::divider(),
        ];
        children.push(stack(2.0, spread(self.core_list(max_columns))));
        card(10.0, children)
    }

    fn render_wide(&self, style: Style, pct: f32) -> UiNode {
        if style == Style::Cores {
            return self.render_core_list(pct, 4);
        }
        let mut left = vec![title(HEADING)];
        let mut right = Vec::new();
        if style == Style::Trend {
            left.push(self.focus(pct, 54.0));
            left.push(UiNode::Spacer);
            left.push(stack(9.0, self.stats(LABEL_SIZE)));
            right.push(self.trend(pct, 3));
        } else {
            left.push(self.ring(pct).with_value_font_size(38.0));
            if self.cores.is_empty() {
                // 沒有核心格線可放：右欄改以走勢填滿
                right.push(self.trend(pct, 3));
                right.push(UiNode::divider());
            } else {
                right.push(UiNode::Spacer);
            }
            right.push(stack(14.0, self.stats(13.0)));
            if !self.cores.is_empty() {
                right.push(UiNode::Spacer);
            }
        }
        if !self.cores.is_empty() {
            right.push(UiNode::divider());
            right.push(stack(
                6.0,
                self.core_grid(if style == Style::Trend { 4 } else { 6 }, 6),
            ));
        }
        split_card(
            18.0,
            vec![
                fixed_column(176.0, 6.0, left),
                UiNode::v_divider(),
                flex_column(12.0, right),
            ],
        )
    }
}
