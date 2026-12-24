//! 處理器核心：整體負載、時脈、溫度與每個邏輯處理器的負載。
//!
//! 沒有溫度感測器或逐核心資料時，對應的列與區塊整個不出現，空間讓給走勢圖。

use deskkit_sdk::{MaskedTelemetryBatch, PerformanceBatch, SemanticColor, UiNode, WidgetSize};

use crate::history::{History, Presence};
use crate::shared::{
    Blank, LABEL_SIZE, Levels, bar, caption, card, celsius, chart, clock, display_mhz, empty_card,
    fixed_column, flex_column, header, hero, meter, note, number, percent, read_bool,
    read_threshold, ring, row, split_card, spread, stack, stat_row, text, title, trend_block,
    whole_pct,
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
    /// 宿主回報的整體負載；只在沒有逐核心資料時採用
    reported_pct: Option<f32>,
    /// 各核心負載；全部讀數都收斂到畫面顯示的精細度
    cores: Vec<f32>,
    /// 逐核心資料同一次取樣的平均
    average_pct: f32,
    core_presence: Presence,
    /// 這一批資料是否附有逐核心負載
    cores_arrived: bool,
    now_ms: u64,
    frequency_mhz: u32,
    temperature: Option<f32>,
    history: History,
}

impl Default for Cpu {
    fn default() -> Self {
        Self {
            style: Style::Trend,
            high_load_threshold: 85.0,
            show_temperature: true,
            reported_pct: None,
            cores: Vec::new(),
            average_pct: 0.0,
            core_presence: Presence::default(),
            cores_arrived: false,
            now_ms: 0,
            frequency_mhz: 0,
            temperature: None,
            history: History::seconds(),
        }
    }
}

fn average(cores: &[f32]) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let count = cores.len().max(1) as f32;
    cores.iter().sum::<f32>() / count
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

    /// 模式切換後捨棄舊讀數；走勢依時間戳判斷是否還接得上。
    pub fn suspend(&mut self) {
        self.reported_pct = None;
        self.cores.clear();
        self.core_presence = Presence::default();
        self.cores_arrived = false;
        self.frequency_mhz = 0;
        self.temperature = None;
    }

    /// 目前的整體負載：有逐核心資料時為核心平均，大數字才不會與各核心數值互相矛盾。
    fn total_pct(&self) -> Option<f32> {
        if self.cores.is_empty() {
            self.reported_pct
        } else {
            Some(self.average_pct)
        }
    }

    /// 是否已有可顯示的讀數。
    #[must_use]
    pub const fn has_data(&self) -> bool {
        self.reported_pct.is_some()
    }

    /// 收下一筆遙測；回傳看得見的內容是否改變。
    pub fn telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        self.now_ms = batch.timestamp_ms;
        // 逐核心資料與這一批同時送達但稍後才收下，因此這裡判斷的是上一批
        let arrived = std::mem::take(&mut self.cores_arrived);
        let no_cores = self.core_presence.missing(self.now_ms, arrived);
        let mut dirty = false;
        if no_cores && !self.cores.is_empty() {
            self.cores.clear();
            dirty = true;
        }
        let Some(cpu) = &batch.cpu else {
            return dirty;
        };
        let mhz = display_mhz(cpu.frequency_mhz);
        if mhz > 0 && mhz != self.frequency_mhz {
            self.frequency_mhz = mhz;
            dirty = true;
        }
        let reported = whole_pct(cpu.total_utility_pct);
        if self.cores.is_empty() {
            dirty |= self.reported_pct != Some(reported);
            // 確定沒有逐核心資料才以總量畫走勢，同一條曲線不混用兩種來源
            if no_cores {
                dirty |= self.history.record(self.now_ms, reported);
            }
        }
        self.reported_pct = Some(reported);
        dirty
    }

    /// 收下同一批的進階效能資料；回傳看得見的內容是否改變。
    pub fn performance(&mut self, batch: &PerformanceBatch) -> bool {
        let mut dirty = false;
        if let Some(snapshot) = batch.cpu_cores.as_ref().filter(|s| !s.cores.is_empty()) {
            self.cores_arrived = true;
            let same = self.cores.len() == snapshot.cores.len()
                && self
                    .cores
                    .iter()
                    .zip(&snapshot.cores)
                    .all(|(old, new)| old.to_bits() == whole_pct(new.utility_pct).to_bits());
            let raw: Vec<f32> = snapshot.cores.iter().map(|c| c.utility_pct).collect();
            let average_pct = whole_pct(average(&raw));
            dirty |= !same || average_pct.to_bits() != self.average_pct.to_bits();
            if !same {
                self.cores = raw.into_iter().map(whole_pct).collect();
            }
            self.average_pct = average_pct;
            dirty |= self.history.record(self.now_ms, average_pct);
            if self.frequency_mhz == 0 {
                let mhz = snapshot.cores.iter().map(|c| c.frequency_mhz).max();
                self.frequency_mhz = display_mhz(mhz.unwrap_or(0));
                dirty |= self.frequency_mhz > 0;
            }
        }
        if let Some(zones) = &batch.thermal_zones {
            let hottest = zones
                .iter()
                .map(|z| z.celsius)
                .filter(|c| c.is_finite())
                .reduce(f32::max)
                .map(f32::round);
            dirty |= hottest != self.temperature && self.show_temperature;
            self.temperature = hottest;
        }
        dirty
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
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(idx, pct)| (idx + 1, *pct))
    }

    fn busiest_text(&self) -> Option<String> {
        self.busiest_core()
            .map(|(idx, pct)| format!("核心 {idx} · {}", percent(pct)))
    }

    /// 產生版面。
    #[must_use]
    pub fn render(&self, size: WidgetSize, waiting: &str) -> UiNode {
        self.history.begin_frame(size);
        let Some(pct) = self.total_pct() else {
            let names = &["時脈", "溫度", "最忙"];
            let blank = if self.style == Style::Ring {
                Blank::Ring(names)
            } else {
                Blank::Chart(names)
            };
            return empty_card(size, HEADING, waiting, blank);
        };
        // 讀不到逐核心資料時，逐核心風格改以走勢呈現，不留空白清單
        let style = if self.style == Style::Cores && self.cores.is_empty() {
            Style::Trend
        } else {
            self.style
        };
        match size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => self.render_small(style, pct),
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
        trend_block("", &self.history, self.levels().color(pct), grid_lines)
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
        let cells: Vec<f32> = self.cores.chunks(group).map(average).collect();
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
            .map(|(idx, pct)| {
                meter(
                    &format!("核心 {}", idx + 1),
                    percent(*pct),
                    *pct / 100.0,
                    self.levels().color(*pct),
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
                children.push(chart(&self.history, self.levels().color(pct), 2));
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
