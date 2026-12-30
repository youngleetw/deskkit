//! 處理器核心：整體負載、時脈、溫度與每個邏輯核心的負載。
//!
//! 沒有溫度感測器或逐核心資料時，對應的列與區塊整個不出現，空間讓給走勢圖。

use std::cell::Cell;

use deskkit_sdk::{MaskedTelemetryBatch, PerformanceBatch, SemanticColor, UiNode, WidgetSize};

use crate::history::{History, Presence};
use crate::ranking::{Ranking, Shape, SortBy};
use crate::shared::{
    Fact, LABEL_SIZE, LARGE_HERO, LIST_GAP, Levels, RING_DIP, bar, caption, card, celsius, chart,
    clock, display_mhz, empty_card, equal_rows, fact_rows, fact_tiles, fixed_column, flex_column,
    hero, line_meter, note, number, percent, plain_trend, read_bool, read_threshold, right_number,
    ring, ring_summary, row, section_card, section_column, side_column, split_card, stack,
    stat_row, summary, text, title, trend_block, whole_pct,
};
use crate::slim::{Look, Slim};

const HEADING: &str = "處理器";
const TOP_HEADING: &str = "最耗處理器";
/// 橫條格線一列最多幾條：再多就看不出長短。
const MAX_GRID_COLUMNS: usize = 8;
/// 含編號與數值的核心清單一欄最多幾列。
const CORE_LINES: usize = 8;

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
    /// 各核心的時脈 (MHz)；讀不到時為 0
    core_mhz: Vec<u32>,
    /// 逐核心資料同一次取樣的平均
    average_pct: f32,
    core_presence: Presence,
    /// 這一批資料是否附有逐核心負載
    cores_arrived: bool,
    now_ms: u64,
    frequency_mhz: u32,
    temperature: Option<f32>,
    history: History,
    ranking: Ranking,
    /// 上一次繪製的版面是否畫出各核心：沒有畫出時，核心之間的變化不必重繪
    cores_drawn: Cell<bool>,
    /// 同上，各核心的時脈
    clocks_drawn: Cell<bool>,
}

impl Default for Cpu {
    fn default() -> Self {
        Self {
            style: Style::Trend,
            high_load_threshold: 85.0,
            show_temperature: true,
            reported_pct: None,
            cores: Vec::new(),
            core_mhz: Vec::new(),
            average_pct: 0.0,
            core_presence: Presence::default(),
            cores_arrived: false,
            now_ms: 0,
            frequency_mhz: 0,
            temperature: None,
            history: History::recent(),
            ranking: Ranking::default(),
            cores_drawn: Cell::new(true),
            clocks_drawn: Cell::new(true),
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
        self.ranking.clear();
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
        let mut dirty = self.ranking.performance(batch);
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
            let shown = self.cores_drawn.get() || self.cores.is_empty();
            dirty |= (!same && shown) || average_pct.to_bits() != self.average_pct.to_bits();
            if !same {
                self.cores = raw.into_iter().map(whole_pct).collect();
            }
            self.average_pct = average_pct;
            let clocks = snapshot.cores.iter().map(|c| display_mhz(c.frequency_mhz));
            if !clocks.clone().eq(self.core_mhz.iter().copied()) {
                self.core_mhz = clocks.collect();
                dirty |= self.clocks_drawn.get();
            }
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

    /// 最忙碌的邏輯核心（1 起算的編號與負載）。
    fn busiest_core(&self) -> Option<(usize, f32)> {
        self.cores_drawn.set(true);
        self.cores
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(idx, pct)| (idx + 1, *pct))
    }

    fn busiest_text(&self) -> Option<String> {
        self.busiest_core()
            .map(|(idx, pct)| format!("{idx} 號 · {}", percent(pct)))
    }

    /// 產生版面。
    #[must_use]
    pub fn render(&self, size: WidgetSize, waiting: &str) -> UiNode {
        self.history.begin_frame(size);
        self.ranking.begin_frame();
        self.cores_drawn.set(false);
        self.clocks_drawn.set(false);
        let Some(pct) = self.total_pct() else {
            return empty_card(size, HEADING, "cpu", waiting);
        };
        // 讀不到逐核心資料時，逐核心風格改以走勢呈現，不留空白清單
        let style = if self.style == Style::Cores && self.cores.is_empty() {
            Style::Trend
        } else {
            self.style
        };
        match size {
            WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => self.render_slim(size, style, pct),
            WidgetSize::Small2x2 => self.render_small(style, pct),
            WidgetSize::Tall2x4 => self.render_tall(style, pct),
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
            ("邏輯核心", count),
        ]
        .into_iter()
        .filter_map(|(label, value)| value.map(|v| stat_row(label, v, size)))
        .collect()
    }

    /// 各核心負載的橫條格線：由左至右、由上至下；核心多於格數時相鄰核心取平均。
    fn core_grid(&self, rows: usize, max_columns: usize) -> Vec<UiNode> {
        self.cores_drawn.set(true);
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
        let bars = cells
            .iter()
            .map(|pct| bar(pct / 100.0, self.levels().color(*pct)))
            .collect();
        equal_rows(bars, columns, 8.0)
    }

    /// 每條橫條代表幾個邏輯核心（格數不夠時相鄰的取平均）。
    fn grid_group(&self, cells: usize) -> usize {
        self.cores.len().div_ceil(cells).max(1)
    }

    /// 逐核心清單排成 `columns` 欄，由上至下、再由左至右，每列附編號。
    fn core_lines(&self, columns: usize, shows_clock: bool, gap: f32) -> UiNode {
        self.cores_drawn.set(true);
        self.clocks_drawn.set(shows_clock);
        let columns = columns.max(1);
        let per_column = self.cores.len().div_ceil(columns).max(1);
        let line = |idx: usize, pct: f32| {
            let color = self.levels().color(pct);
            let index = text(
                (idx + 1).to_string(),
                LABEL_SIZE,
                400,
                SemanticColor::Tertiary,
            );
            let mut line = line_meter(index, percent(pct), pct / 100.0, color, (16.0, 32.0));
            let mhz = self.core_mhz.get(idx).copied().unwrap_or(0);
            if let (UiNode::HStack { children, .. }, true) = (&mut line, shows_clock) {
                children.push(right_number(
                    number(
                        clock(mhz).unwrap_or_default(),
                        LABEL_SIZE,
                        400,
                        SemanticColor::Secondary,
                    ),
                    56.0,
                ));
            }
            line
        };
        let mut out: Vec<UiNode> = self
            .cores
            .chunks(per_column)
            .enumerate()
            .map(|(column, cores)| {
                let first = column * per_column;
                let lines = cores
                    .iter()
                    .enumerate()
                    .map(|(at, pct)| line(first + at, *pct))
                    .collect();
                flex_column(gap, lines)
            })
            .collect();
        while out.len() < columns {
            out.push(flex_column(0.0, vec![caption(" ")]));
        }
        row(14.0, out)
    }

    /// 核心區塊：說明列加兩列橫條格線；沒有逐核心資料時為 `None`。
    fn core_section(&self) -> Option<UiNode> {
        const ROWS: usize = 2;
        if self.cores.is_empty() {
            return None;
        }
        let group = self.grid_group(ROWS * MAX_GRID_COLUMNS);
        let mut heading = vec![section_label(self.cores.len(), group), UiNode::Spacer];
        heading.extend(self.busiest_text().map(|t| caption(format!("最忙 {t}"))));
        let mut children = vec![row(8.0, heading)];
        children.extend(self.core_grid(ROWS, MAX_GRID_COLUMNS));
        Some(stack(2.0, children))
    }

    /// 細節，重要的在前；沒有資料的項目不出現。
    fn facts(&self) -> Vec<Fact> {
        let mut facts: Vec<Fact> = Vec::with_capacity(9);
        facts.extend(clock(self.frequency_mhz).map(|v| ("時脈", v)));
        facts.extend(self.temperature_text().map(|v| ("溫度", v)));
        if !self.history.is_empty() {
            facts.push(("平均", percent(self.history.average())));
            facts.push(("峰值", percent(self.history.peak())));
        }
        facts.extend(self.busiest_text().map(|v| ("最忙", v)));
        if !self.cores.is_empty() {
            facts.push(("邏輯核心", self.cores.len().to_string()));
        }
        if let Some((processes, threads)) = self.ranking.counts() {
            facts.push(("處理序", processes));
            facts.push(("執行緒", threads));
        }
        facts
    }

    fn top(&self, count: usize, shape: Shape) -> Option<UiNode> {
        self.ranking.block(SortBy::Cpu, TOP_HEADING, count, shape)
    }

    /// 同 [`Self::top`] 的名稱與數值，另外指定列距；不知道用量時不出現。
    fn spaced_top(&self, count: usize, gap: f32) -> Option<UiNode> {
        // 仍記下需要這份排行：讀到用量時才會重繪
        let block = self
            .ranking
            .spaced_block(SortBy::Cpu, TOP_HEADING, count, Shape::Names, gap);
        block.filter(|_| self.ranking.knows_cpu())
    }

    fn render_slim(&self, size: WidgetSize, style: Style, pct: f32) -> UiNode {
        if style == Style::Cores {
            return self.slim_cores(size, pct);
        }
        let look = if style == Style::Ring {
            Look::Ring
        } else {
            Look::Trend
        };
        Slim {
            name: HEADING,
            pct: Some(pct),
            levels: self.levels(),
            details: clock(self.frequency_mhz)
                .into_iter()
                .chain(self.temperature_text())
                .collect(),
            history: &self.history,
        }
        .render(size, look)
    }

    /// 直條與橫條的逐核心風格：整體負載加一小片橫條格線。
    fn slim_cores(&self, size: WidgetSize, pct: f32) -> UiNode {
        let color = self.levels().text_color(pct);
        let padding = deskkit_sdk::CARD_PADDING_SLIM_DIP;
        if size == WidgetSize::Narrow1x2 {
            let mut children = vec![
                text(
                    format!("[center]{HEADING}"),
                    LABEL_SIZE,
                    600,
                    SemanticColor::Secondary,
                ),
                text(format!("[center]{}", percent(pct)), 20.0, 600, color),
                UiNode::Spacer,
            ];
            children.extend(self.core_grid(5, 2));
            children.push(UiNode::Spacer);
            return UiNode::VStack {
                gap: 1.0,
                padding,
                children,
            };
        }
        UiNode::HStack {
            gap: 10.0,
            padding,
            children: vec![
                fixed_column(
                    54.0,
                    1.0,
                    vec![note(HEADING), number(percent(pct), 20.0, 600, color)],
                ),
                flex_column(1.0, self.core_grid(3, 3)),
            ],
        }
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
                            UiNode::Spacer,
                            number(percent(pct), 20.0, 600, self.levels().text_color(pct)),
                        ],
                    ),
                    UiNode::Spacer,
                ];
                children.extend(self.core_grid(4, MAX_GRID_COLUMNS));
                children.push(UiNode::Spacer);
                let mut foot: Vec<UiNode> = self.detail().map(note).into_iter().collect();
                foot.push(UiNode::Spacer);
                foot.extend(self.busiest_text().map(|t| note(format!("最忙 {t}"))));
                children.push(row(10.0, foot));
                card(2.0, children)
            }
        }
    }

    fn heading_and_value(&self, pct: f32) -> Vec<UiNode> {
        vec![title(HEADING), self.focus(pct, LARGE_HERO)]
    }

    /// 2×4：由上而下是整體負載、圖形、細節與排行。
    fn render_tall(&self, style: Style, pct: f32) -> UiNode {
        let mut facts = self.facts();
        let mut blocks = Vec::with_capacity(4);
        match style {
            Style::Trend => {
                let mut top = self.heading_and_value(pct);
                top.push(plain_trend("", &self.history, self.levels().color(pct)));
                blocks.push(stack(2.0, top));
                facts.retain(|(label, _)| !matches!(*label, "平均" | "處理序" | "執行緒"));
                facts.truncate(4);
            }
            Style::Ring => {
                blocks.push(stack(6.0, vec![title(HEADING), self.ring(pct)]));
                facts.truncate(5);
            }
            Style::Cores => {
                blocks.push(self.tall_cores(pct));
                facts.clear();
                if self.cores.len() <= CORE_LINES {
                    blocks.push(plain_trend("", &self.history, self.levels().color(pct)));
                }
            }
        }
        if !facts.is_empty() {
            blocks.push(stack(2.0, fact_rows(facts)));
        }
        let places = match self.cores.len() {
            _ if style != Style::Cores => 3,
            0..=12 => 2,
            _ => 3,
        };
        match self.top(places, Shape::Names) {
            Some(top) => blocks.push(top),
            None if style != Style::Trend => blocks.push(self.without_ranking(style, pct)),
            None => {}
        }
        section_card(blocks)
    }

    /// 2×4 讀不到程式排行時，那塊高度改放的內容：圓環風格為走勢，逐核心風格為三項統計。
    fn without_ranking(&self, style: Style, pct: f32) -> UiNode {
        if style == Style::Ring {
            return plain_trend("", &self.history, self.levels().color(pct));
        }
        let mut facts = self.facts();
        facts.retain(|(label, _)| matches!(*label, "平均" | "峰值" | "最忙"));
        stack(2.0, fact_rows(facts))
    }

    fn tall_cores(&self, pct: f32) -> UiNode {
        let mut children = vec![row(
            8.0,
            vec![
                title(HEADING),
                UiNode::Spacer,
                number(percent(pct), 17.0, 600, self.levels().text_color(pct)),
            ],
        )];
        if self.cores.len() <= CORE_LINES {
            children.extend(self.detail().map(note));
        }
        if self.cores.len() <= 12 {
            children.push(self.core_lines(1, false, 1.0));
        } else {
            children.push(stack(0.0, self.core_grid(12, 3)));
        }
        stack(3.0, children)
    }

    fn render_large(&self, style: Style, pct: f32) -> UiNode {
        let mut facts = self.facts();
        let blocks = match style {
            Style::Trend => {
                facts.retain(|(label, _)| {
                    !matches!(*label, "峰值" | "最忙" | "邏輯核心" | "執行緒")
                });
                facts.truncate(3);
                let mut blocks = vec![
                    summary(title(HEADING), self.focus(pct, LARGE_HERO), facts),
                    self.trend(pct, 3),
                ];
                blocks.extend(self.core_section());
                blocks.extend(self.top(2, Shape::Counted));
                blocks
            }
            Style::Ring => {
                // 最忙核心與核心數寫在核心區塊
                facts.retain(|(label, _)| !matches!(*label, "最忙" | "邏輯核心"));
                facts.truncate(5);
                let mut blocks = vec![stack(
                    8.0,
                    vec![title(HEADING), ring_summary(self.ring(pct), facts)],
                )];
                blocks.extend(self.core_section());
                blocks.push(
                    self.top(4, Shape::Bars(96.0))
                        .unwrap_or_else(|| self.trend(pct, 3)),
                );
                blocks
            }
            Style::Cores => {
                let columns = self.cores.len().div_ceil(CORE_LINES);
                let cores = stack(8.0, vec![self.core_header(pct), self.all_cores(columns, 2)]);
                if let Some(top) = self.top(self.places_below(columns), Shape::Names) {
                    let trend = flex_column(0.0, vec![self.narrow_trend(pct)]);
                    vec![cores, row(16.0, vec![trend, top.with_flex_share(1.0)])]
                } else {
                    // 讀不到程式排行：走勢改為全寬，下方補上統計
                    facts.retain(|(label, _)| !matches!(*label, "時脈" | "溫度"));
                    vec![cores, self.trend(pct, 3), fact_tiles(facts, 3)]
                }
            }
        };
        section_card(blocks)
    }

    /// 半張卡片寬的走勢圖：點數與 `2×2` 相同。
    fn narrow_trend(&self, pct: f32) -> UiNode {
        self.history
            .show_last(crate::history::visible_slots(WidgetSize::Small2x2));
        trend_block("", &self.history, self.levels().color(pct), 2)
    }

    /// 逐核心風格的標頭：時脈與溫度同列，整體負載靠右。
    fn core_header(&self, pct: f32) -> UiNode {
        let mut children = vec![title(HEADING)];
        children.extend(self.detail().map(note));
        children.push(UiNode::Spacer);
        children.push(number(
            percent(pct),
            20.0,
            600,
            self.levels().text_color(pct),
        ));
        row(10.0, children)
    }

    /// 核心清單下方的排行列幾名：核心清單越短，留給排行的高度越多。
    fn places_below(&self, columns: usize) -> usize {
        let lines = self.cores.len().div_ceil(columns.max(2)).min(CORE_LINES);
        13_usize.saturating_sub(lines).clamp(3, 7)
    }

    /// 每一個核心：放得下時一核一行並寫出數值，再多則為橫條格線。
    fn all_cores(&self, columns: usize, max_columns: usize) -> UiNode {
        if columns <= max_columns {
            // 欄數至少兩欄，四核心也不會只剩左半邊一條長清單
            self.core_lines(columns.max(2), max_columns > 2 && columns <= 2, 1.0)
        } else {
            stack(0.0, self.core_grid(CORE_LINES, MAX_GRID_COLUMNS))
        }
    }

    fn render_wide(&self, style: Style, pct: f32) -> UiNode {
        match style {
            Style::Trend => self.wide_trend(pct),
            Style::Ring => self.wide_ring(pct),
            Style::Cores => self.wide_cores(pct),
        }
    }

    /// 6×4 走勢：左欄為整體負載與所有細節，右欄為走勢、核心與排行。
    fn wide_trend(&self, pct: f32) -> UiNode {
        let left = side_column(stack(0.0, self.heading_and_value(pct)), self.facts(), None);
        let mut right = vec![self.trend(pct, 3)];
        right.extend(self.core_section());
        right.extend(self.top(4, Shape::Counted));
        split_card(
            16.0,
            vec![
                left.with_width(164.0),
                UiNode::v_divider(),
                section_column(right).with_flex_share(1.0),
            ],
        )
    }

    /// 6×4 圓環：左欄為整體負載與細節，右側是每一個核心與排行並列。
    /// 走勢放在高度較多的一欄：核心清單很長時在左欄，否則在清單下方。
    fn wide_ring(&self, pct: f32) -> UiNode {
        let count = self.cores.len();
        let per_column = if count > 12 { count.div_ceil(2) } else { count };
        let crowded = per_column > CORE_LINES;
        let gap = if crowded { 7.0 } else { 1.0 };
        let mut lists = Vec::with_capacity(2);
        if count > 0 {
            let (cores, group) = match count {
                0..=12 => (self.core_lines(1, false, gap), 1),
                13..=24 => (self.core_lines(2, false, gap), 1),
                _ => (stack(gap, self.core_grid(12, 6)), self.grid_group(72)),
            };
            lists.push(stack(2.0, vec![section_label(count, group), cores]).with_flex_share(1.3));
        }
        let mut facts = self.facts();
        let left = if crowded {
            let system = |label: &str| matches!(label, "處理序" | "執行緒");
            let totals: Vec<Fact> = facts.iter().filter(|f| system(f.0)).cloned().collect();
            // 核心數寫在清單標題，峰值寫在走勢上方，兩項總數移到排行下方
            facts.retain(|(label, _)| !system(label) && !matches!(*label, "邏輯核心" | "峰值"));
            if let Some(top) = self.spaced_top(8, gap) {
                let mut blocks = vec![top];
                if !totals.is_empty() {
                    blocks.push(stack(LIST_GAP, fact_rows(totals)));
                }
                lists.push(section_column(blocks).with_flex_share(1.0));
            }
            section_column(vec![
                stack(
                    6.0,
                    vec![
                        title(HEADING),
                        row(
                            0.0,
                            vec![
                                UiNode::Spacer,
                                fixed_column(RING_DIP, 0.0, vec![self.ring(pct)]),
                                UiNode::Spacer,
                            ],
                        ),
                    ],
                ),
                stack(LIST_GAP, fact_rows(facts)),
                self.narrow_trend(pct),
            ])
        } else {
            lists.extend(
                self.top(8, Shape::Names)
                    .map(|top| top.with_flex_share(1.0)),
            );
            let focus = stack(6.0, vec![title(HEADING), self.ring(pct)]);
            side_column(focus, facts, None)
        };
        let mut right = Vec::with_capacity(2);
        if !lists.is_empty() {
            right.push(row(18.0, lists));
        }
        if !crowded {
            right.push(self.trend(pct, 2));
        }
        split_card(
            16.0,
            vec![
                left.with_width(150.0),
                UiNode::v_divider(),
                section_column(right).with_flex_share(1.0),
            ],
        )
    }

    /// 6×4 逐核心：上方是所有核心（16 個以內附各自的時脈），下方為走勢、細節與排行三欄。
    fn wide_cores(&self, pct: f32) -> UiNode {
        let columns = self.cores.len().div_ceil(CORE_LINES);
        let mut facts = self.facts();
        facts.retain(|(label, _)| !matches!(*label, "時脈" | "溫度"));
        let mut bottom = vec![
            flex_column(0.0, vec![self.narrow_trend(pct)]),
            flex_column(2.0, fact_rows(facts)),
        ];
        bottom.extend(
            self.top(self.places_below(columns), Shape::Names)
                .map(|b| b.with_flex_share(1.0)),
        );
        section_card(vec![
            stack(8.0, vec![self.core_header(pct), self.all_cores(columns, 4)]),
            row(20.0, bottom),
        ])
    }
}

/// 核心區塊的說明：幾個邏輯核心；相鄰的合併成一條時一併寫明。
fn section_label(cores: usize, group: usize) -> UiNode {
    caption(if group > 1 {
        format!("{cores} 個邏輯核心 · {group} 個一條")
    } else {
        format!("{cores} 個邏輯核心")
    })
}
