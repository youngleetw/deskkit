//! 系統總覽：處理器、顯示卡與記憶體的使用率，或只看其中一項。
//!
//! 沒有顯示卡資料的電腦只列出處理器與記憶體，版面依項目數重新分配，不留空位。

use std::cell::Cell;

use deskkit_sdk::{
    FONT_CAPTION_MIN_DIP, GpuEngineUsage, MaskedTelemetryBatch, PerformanceBatch, SemanticColor,
    UiNode, WidgetSize,
};

use crate::gap::GpuGap;
use crate::history::{History, Presence, visible_slots};
use crate::modes::gpu::{engine_lines, engine_rows};
use crate::ranking::{Ranking, Shape, SortBy};
use crate::shared::{
    Blank, Fact, LABEL_SIZE, LARGE_HERO, Levels, SLIM_RING, TITLE_SIZE, bar, brief_model, card,
    centered, chart, clock, display_bytes, display_mhz, empty_card, fact_rows, fixed_column,
    flex_column, format_bytes, format_pair, header, hero, line_meter, meter, narrow_trend, note,
    number, percent, plain_trend, ratio_of, read_bool, read_threshold, ring, ring_summary, row,
    section, section_card, section_column, short_adapter_name, side_column, slim_card, split_card,
    spread, stack, summary, text, title, trend_block, whole_pct,
};
use crate::slim::{Look, Slim};

mod four;

const HEADING: &str = "系統";
const TOP_CPU: &str = "最耗 CPU";
const TOP_RAM: &str = "最耗 RAM";
/// 最多列出幾個顯示卡引擎。
const MAX_ENGINES: usize = 4;
/// 偏高負載起點（%）。
const WARNING_PCT: f32 = 80.0;
/// 4×2 曲線版面左側數值欄寬 (DIP)。
const STATS_WIDTH: f32 = 92.0;
/// 4×2 單一指標左欄寬 (DIP)：容得下「5.25 GHz · 128 核心」。
const INFO_WIDTH: f32 = 124.0;
/// 4×4 走勢每列左欄寬 (DIP)：容得下「127 / 128 GB」與「19.2 / 32.0 GB」。
const ROW_INFO_WIDTH: f32 = 96.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    All,
    Cpu,
    Gpu,
    Ram,
}

impl Metric<'_> {
    fn long_detail(&self) -> String {
        if self.long_detail.is_empty() {
            self.detail.clone()
        } else {
            self.long_detail.clone()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChartStyle {
    Rings,
    Bars,
    Trend,
    /// 處理器、記憶體、顯示卡與磁碟四個圓環
    Four,
}

/// 單一指標在畫面上需要的內容。
struct Metric<'a> {
    /// 名稱：整個模式一律用 CPU／GPU／RAM
    name: &'static str,
    /// 時脈、容量等明細，不超過 96 DIP
    detail: String,
    /// 寬的位置用的明細；空字串表示與 `detail` 相同
    long_detail: String,
    /// 同樣的明細拆成短句，每句不超過 68 DIP
    short: Vec<String>,
    /// 大尺寸列出的細節
    facts: Vec<Fact>,
    pct: f32,
    history: &'a History,
}

/// 目前讀數；一律收斂到畫面顯示的精細度，兩份相等就代表看起來一樣。
#[derive(Debug, Clone, PartialEq, Default)]
struct Reading {
    pct: f32,
    /// 已用與總容量
    used: u64,
    total: u64,
    /// 處理器時脈與核心數
    mhz: u32,
    cores: u16,
    /// 顯示卡名稱（沒有專用記憶體時才顯示）
    adapter: String,
}

/// 系統總覽模式的狀態。
#[derive(Debug)]
pub struct Overview {
    shown: Shown,
    style: ChartStyle,
    show_freq: bool,
    high_load_threshold: f32,
    cpu: Option<Reading>,
    gpu: Option<Reading>,
    ram: Option<Reading>,
    /// 系統磁碟的用量（只有四環風格收得到）
    disk: Option<Reading>,
    gpu_presence: Presence,
    gpu_missing: bool,
    /// 上一次繪製的版面有沒有時脈、容量等明細
    details_drawn: Cell<bool>,
    cpu_history: History,
    gpu_history: History,
    ram_history: History,
    disk_history: History,
    ranking: Ranking,
    /// 最近一批的時間
    now_ms: u64,
    /// 顯示卡細項短暫缺漏時沿用的讀數
    gpu_gap: GpuGap,
    /// 視訊記憶體的已用與總量；總量 0 為未知
    vram: (u64, u64),
    /// 最近一筆顯示卡使用率的時間
    gpu_ms: u64,
    /// 視訊記憶體佔用的走勢
    vram_history: History,
    /// 顯示卡各引擎的使用率，忙碌的在前（只看顯示卡時列出）
    engines: Vec<GpuEngineUsage>,
    engines_drawn: Cell<bool>,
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
            ram: None,
            disk: None,
            gpu_presence: Presence::default(),
            gpu_missing: false,
            details_drawn: Cell::new(true),
            cpu_history: History::seconds(),
            gpu_history: History::seconds(),
            ram_history: History::seconds(),
            disk_history: History::seconds(),
            ranking: Ranking::default(),
            now_ms: 0,
            gpu_gap: GpuGap::default(),
            vram: (0, 0),
            gpu_ms: 0,
            vram_history: History::seconds(),
            engines: Vec::new(),
            engines_drawn: Cell::new(true),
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
                    "rings4" => ChartStyle::Four,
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
                    ChartStyle::Trend | ChartStyle::Four => ChartStyle::Rings,
                };
                true
            }
            _ => false,
        }
    }

    /// 模式切換後捨棄舊讀數；走勢依時間戳判斷是否還接得上。
    pub fn suspend(&mut self) {
        self.cpu = None;
        self.gpu = None;
        self.vram = (0, 0);
        self.ram = None;
        self.disk = None;
        self.gpu_presence = Presence::default();
        self.gpu_missing = false;
        self.ranking.clear();
        self.engines.clear();
        self.gpu_gap = GpuGap::default();
    }

    /// 收下同一批的進階效能資料（程式排行）；回傳看得見的內容是否改變。
    pub fn performance(&mut self, batch: &PerformanceBatch) -> bool {
        let mut dirty = self.ranking.performance(batch);
        // 整台電腦的視訊記憶體用量只有細項才有；沒有細項時是未知，不拿摘要裡的數字充當
        let mut detail = batch.gpu_detail.clone().unwrap_or_default();
        self.gpu_gap.bridge(self.now_ms, &mut detail);
        dirty |= self.set_vram((
            display_bytes(detail.dedicated_used_bytes),
            detail.dedicated_total_bytes,
        ));
        let mut next = detail.engines;
        next.truncate(MAX_ENGINES);
        for engine in &mut next {
            engine.utilization_pct = whole_pct(engine.utilization_pct);
        }
        if self.engines != next {
            self.engines = next;
            dirty |= self.engines_drawn.get();
        }
        dirty
    }

    /// 視訊記憶體的（已用、總量），總量 0 為未知；與同一批的使用率一起記錄。
    fn set_vram(&mut self, vram: (u64, u64)) -> bool {
        self.vram = vram;
        let Some(gpu) = self.gpu.as_mut() else {
            return false;
        };
        let changed = (gpu.used, gpu.total) != vram;
        (gpu.used, gpu.total) = vram;
        if vram.1 > 0 && self.gpu_ms > 0 {
            // 捲動與改變都已由負載與用量判斷
            let pct = whole_pct(ratio_of(vram.0, vram.1) * 100.0);
            self.vram_history.record(self.gpu_ms, pct);
        }
        changed && self.details_drawn.get() && matches!(self.shown, Shown::All | Shown::Gpu)
    }

    /// 是否已有可顯示的讀數。
    #[must_use]
    pub const fn has_data(&self) -> bool {
        match self.shown {
            Shown::All => self.cpu.is_some() || self.gpu.is_some() || self.ram.is_some(),
            Shown::Cpu => self.cpu.is_some(),
            Shown::Gpu => self.gpu.is_some(),
            Shown::Ram => self.ram.is_some(),
        }
    }

    /// 收下一筆遙測；回傳看得見的內容是否改變。
    pub fn telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let now = batch.timestamp_ms;
        self.now_ms = now;
        let details = self.details_drawn.get();
        let mut dirty = false;
        let mut update = |slot: &mut Option<Reading>, history: &mut History, next: Reading, on| {
            let same = slot.as_ref().is_some_and(|old| {
                if details {
                    *old == next
                } else {
                    old.pct.to_bits() == next.pct.to_bits()
                }
            });
            let scrolled = history.record(now, next.pct);
            *slot = Some(next);
            dirty |= on && (!same || scrolled);
        };
        let shows = |which| self.shown == Shown::All || self.shown == which;
        if let Some(cpu) = &batch.cpu {
            let next = Reading {
                pct: whole_pct(cpu.total_utility_pct),
                mhz: if self.show_freq {
                    display_mhz(cpu.frequency_mhz)
                } else {
                    0
                },
                cores: cpu.logical_cores,
                ..Reading::default()
            };
            let on = shows(Shown::Cpu);
            update(&mut self.cpu, &mut self.cpu_history, next, on);
        }
        if let Some(gpu) = &batch.gpu {
            let next = Reading {
                pct: whole_pct(gpu.utilization_pct),
                // 同一批的細項稍後送達（[`Self::performance`]），先沿用上一批的用量
                used: self.vram.0,
                total: self.vram.1,
                adapter: gpu.adapter_name.clone(),
                ..Reading::default()
            };
            self.gpu_ms = now;
            let on = shows(Shown::Gpu);
            update(&mut self.gpu, &mut self.gpu_history, next, on);
        }
        if let Some(memory) = &batch.memory {
            let next = Reading {
                pct: whole_pct(memory.used_pct),
                used: display_bytes(memory.used_bytes),
                total: memory.total_bytes,
                ..Reading::default()
            };
            let on = shows(Shown::Ram);
            update(&mut self.ram, &mut self.ram_history, next, on);
        }
        // 磁碟不是每一批都有（約半分鐘一次）；沒有的那幾批沿用上一次的用量
        if let Some(volume) = batch.disk.as_ref().and_then(|d| d.volumes.first()) {
            let next = Reading {
                pct: whole_pct(volume.used_pct),
                used: display_bytes(volume.used_bytes),
                total: volume.total_bytes,
                ..Reading::default()
            };
            let changed = self.disk.as_ref() != Some(&next);
            self.disk = Some(next);
            dirty |= changed && self.shown == Shown::All && self.style == ChartStyle::Four;
        }
        // 顯示卡被移除或停用：不再顯示最後一次的讀數
        let missing = self.gpu_presence.missing(now, batch.gpu.is_some());
        if missing != self.gpu_missing {
            self.gpu_missing = missing;
            dirty |= matches!(self.shown, Shown::All | Shown::Gpu);
        }
        if missing && self.gpu.take().is_some() {
            self.vram = (0, 0);
            self.gpu_history.clear();
            self.vram_history.clear();
            self.engines.clear();
            self.gpu_gap = GpuGap::default();
        }
        if let (None, Some(gpu)) = (&batch.gpu, &self.gpu) {
            // 短暫讀不到：數字不變，走勢照常前進，下一筆到時才不會一次移兩格
            self.gpu_ms = now;
            dirty |= self.gpu_history.record(now, gpu.pct)
                && matches!(self.shown, Shown::All | Shown::Gpu);
        }
        dirty
    }

    fn levels(&self) -> Levels {
        Levels {
            danger: self.high_load_threshold,
            warning: WARNING_PCT,
        }
    }

    fn cpu_metric(&self) -> Option<Metric<'_>> {
        let cpu = self.cpu.as_ref()?;
        let speed = clock(cpu.mhz).filter(|_| self.show_freq);
        let count = (cpu.cores > 0).then(|| format!("{} 個邏輯核心", cpu.cores));
        let mut facts: Vec<Fact> = Vec::with_capacity(2);
        facts.extend(speed.clone().map(|v| ("時脈", v)));
        if cpu.cores > 0 {
            facts.push(("邏輯核心", cpu.cores.to_string()));
        }
        Some(Metric {
            name: "CPU",
            // 窄的位置放不下處理器數量；不顯示時脈時改寫峰值，不留空行
            detail: speed
                .clone()
                .unwrap_or_else(|| format!("峰值 {}", percent(self.cpu_history.peak()))),
            long_detail: speed
                .iter()
                .cloned()
                .chain(count)
                .collect::<Vec<_>>()
                .join(" · "),
            short: speed.into_iter().collect(),
            facts,
            pct: cpu.pct,
            history: &self.cpu_history,
        })
    }

    fn gpu_metric(&self) -> Option<Metric<'_>> {
        let gpu = self.gpu.as_ref()?;
        let model = short_adapter_name(&gpu.adapter);
        let known_model = (model != "顯示卡").then_some(model);
        let (detail, short, mut facts) = if gpu.total > 0 {
            (
                format_pair(gpu.used, gpu.total),
                vec![
                    format_bytes(gpu.used),
                    format!("共 {}", format_bytes(gpu.total)),
                ],
                vec![("VRAM", format_pair(gpu.used, gpu.total))],
            )
        } else {
            let name = known_model.clone().unwrap_or_default();
            (name.clone(), vec![name], Vec::new())
        };
        facts.extend(known_model.map(|name| ("型號", brief_model(&name))));
        Some(Metric {
            name: "GPU",
            detail,
            long_detail: String::new(),
            short: short.into_iter().filter(|t| !t.is_empty()).collect(),
            facts,
            pct: gpu.pct,
            history: &self.gpu_history,
        })
    }

    fn ram_metric(&self) -> Option<Metric<'_>> {
        let ram = self.ram.as_ref()?;
        let known = ram.total > 0;
        let free = ram.total.saturating_sub(ram.used);
        Some(Metric {
            name: "RAM",
            detail: if known {
                format_pair(ram.used, ram.total)
            } else {
                String::new()
            },
            long_detail: String::new(),
            short: if known {
                vec![
                    format_bytes(ram.used),
                    format!("共 {}", format_bytes(ram.total)),
                ]
            } else {
                Vec::new()
            },
            facts: if known {
                vec![
                    ("用量", format_pair(ram.used, ram.total)),
                    ("可用", format_bytes(free)),
                ]
            } else {
                Vec::new()
            },
            pct: ram.pct,
            history: &self.ram_history,
        })
    }

    /// 產生版面。
    #[must_use]
    pub fn render(&self, size: WidgetSize, waiting: &str) -> UiNode {
        for history in [
            &self.cpu_history,
            &self.gpu_history,
            &self.vram_history,
            &self.ram_history,
        ] {
            history.begin_frame(size);
        }
        self.ranking.begin_frame();
        self.engines_drawn.set(false);
        self.details_drawn.set(match size {
            _ if self.shown != Shown::All => true,
            WidgetSize::Narrow1x2 | WidgetSize::Short2x1 | WidgetSize::Small2x2 => false,
            WidgetSize::Medium4x2 => matches!(self.style, ChartStyle::Bars | ChartStyle::Four),
            WidgetSize::Tall2x4 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => true,
        });
        let (heading, metric) = match self.shown {
            Shown::All if self.is_four() => {
                let metrics: Vec<Metric> = [
                    self.cpu_metric(),
                    self.ram_metric(),
                    self.gpu_metric(),
                    self.disk_metric(),
                ]
                .into_iter()
                .flatten()
                .collect();
                return if self.has_data() {
                    self.render_four(size, &metrics)
                } else {
                    self.empty_all(size, waiting)
                };
            }
            Shown::All => {
                let metrics: Vec<Metric> =
                    [self.cpu_metric(), self.gpu_metric(), self.ram_metric()]
                        .into_iter()
                        .flatten()
                        .collect();
                return if metrics.is_empty() {
                    self.empty_all(size, waiting)
                } else {
                    self.render_all(size, &metrics)
                };
            }
            Shown::Cpu => ("CPU", self.cpu_metric()),
            Shown::Gpu => ("GPU", self.gpu_metric()),
            Shown::Ram => ("RAM", self.ram_metric()),
        };
        match metric {
            Some(metric) => self.render_single(size, &metric),
            None if self.shown == Shown::Gpu && self.gpu_missing => {
                empty_card(size, heading, "未偵測到顯示卡", self.empty_single())
            }
            None => empty_card(size, heading, waiting, self.empty_single()),
        }
    }

    /// 還沒有任何讀數時的總覽。
    fn empty_all(&self, size: WidgetSize, waiting: &str) -> UiNode {
        if self.is_four() {
            let names = &["CPU", "RAM", "GPU", four::DISK];
            return empty_card(size, HEADING, waiting, Blank::Rings(names));
        }
        let names = &["CPU", "GPU", "RAM"];
        let blank = match self.style {
            ChartStyle::Rings | ChartStyle::Four => Blank::Rings(names),
            ChartStyle::Bars => Blank::Tracks(names),
            ChartStyle::Trend => Blank::Chart(names),
        };
        empty_card(size, HEADING, waiting, blank)
    }

    /// 只看一項、而那一項沒有資料時的骨架。
    const fn empty_single(&self) -> Blank<'static> {
        match self.style {
            ChartStyle::Rings | ChartStyle::Four => Blank::Ring(&[]),
            ChartStyle::Bars => Blank::Tracks(&[""]),
            ChartStyle::Trend => Blank::Chart(&[]),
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
            (WidgetSize::Narrow1x2, _) => self.narrow_all(metrics),
            (WidgetSize::Short2x1, _) => self.short_all(metrics),
            (WidgetSize::Small2x2, ChartStyle::Trend) => self.small_trend(metrics),
            (WidgetSize::Small2x2, ChartStyle::Rings | ChartStyle::Four) => {
                self.small_rings(metrics)
            }
            (WidgetSize::Small2x2, ChartStyle::Bars) => {
                let text_size = if metrics.len() > 2 { TITLE_SIZE } else { 15.0 };
                let rows = metrics
                    .iter()
                    .map(|m| {
                        meter(
                            m.name,
                            percent(m.pct),
                            m.pct / 100.0,
                            self.levels().color(m.pct),
                            text_size,
                        )
                    })
                    .collect();
                card(0.0, Self::balanced(rows, metrics.len()))
            }
            (WidgetSize::Medium4x2, ChartStyle::Rings | ChartStyle::Four) => {
                split_card(20.0, self.ring_columns(metrics))
            }
            (WidgetSize::Medium4x2, ChartStyle::Bars) => {
                let rows = metrics.iter().map(|m| self.detailed_meter(m)).collect();
                card(0.0, Self::balanced(rows, metrics.len()))
            }
            (WidgetSize::Medium4x2, ChartStyle::Trend) => self.medium_trend(metrics),
            (WidgetSize::Tall2x4, _) => self.tall_all(metrics),
            (WidgetSize::Large4x4, ChartStyle::Rings | ChartStyle::Four) => {
                self.large_rings(metrics)
            }
            (WidgetSize::Large4x4, ChartStyle::Bars) => self.large_bars(metrics),
            (WidgetSize::Large4x4, ChartStyle::Trend) => self.large_trends(metrics),
            (WidgetSize::XLarge6x4, ChartStyle::Rings | ChartStyle::Four) => {
                self.wide_rings(metrics)
            }
            (WidgetSize::XLarge6x4, ChartStyle::Bars) => self.wide_bars(metrics),
            (WidgetSize::XLarge6x4, ChartStyle::Trend) => self.wide_trends(metrics),
        }
    }

    /// 小圓環，中央為數值或名稱。線細一些，文字與圓環之間至少留 3 DIP。
    fn valued_ring(&self, m: &Metric, content: String, diameter: f32) -> UiNode {
        ring("", m.pct, content, self.levels().color(m.pct))
            .with_value_font_size(FONT_CAPTION_MIN_DIP)
            .with_stroke_width(3.0)
            .with_width(diameter)
    }

    /// 直條放兩項：第一項與記憶體（清單的最後一項）。
    fn narrow_all(&self, metrics: &[Metric]) -> UiNode {
        let block = |m: &Metric| {
            let value = centered(percent(m.pct), 17.0, 600, self.levels().text_color(m.pct));
            let name = centered(m.name, LABEL_SIZE, 600, SemanticColor::Secondary);
            match self.style {
                ChartStyle::Rings | ChartStyle::Four => vec![
                    row(
                        0.0,
                        vec![
                            UiNode::Spacer,
                            self.valued_ring(m, percent(m.pct), 48.0),
                            UiNode::Spacer,
                        ],
                    ),
                    name,
                ],
                ChartStyle::Bars => vec![name, value, self.metric_bar(m)],
                ChartStyle::Trend => vec![name, value],
            }
        };
        let Some((first, rest)) = metrics.split_first() else {
            return self.empty_all(WidgetSize::Narrow1x2, deskkit_sdk::NO_DATA_TEXT);
        };
        let last = rest.last().map(block);
        if self.style == ChartStyle::Trend {
            return narrow_trend(
                block(first),
                chart(first.history, self.levels().color(first.pct), 0),
                last.unwrap_or_default(),
            );
        }
        let mut children = vec![stack(1.0, block(first))];
        if let Some(last) = last {
            children.push(UiNode::Spacer);
            children.push(stack(1.0, last));
        }
        slim_card(2.0, children)
    }

    /// 橫條：三個小圓環、三列橫條，或處理器的走勢。
    fn short_all(&self, metrics: &[Metric]) -> UiNode {
        match self.style {
            ChartStyle::Rings | ChartStyle::Four => {
                let rings = metrics
                    .iter()
                    .map(|m| {
                        // 內徑放得下「99%」；滿的時候才省略單位
                        let value = percent(m.pct);
                        let value = if value == "100%" {
                            "100".to_string()
                        } else {
                            value
                        };
                        let name = centered(m.name, LABEL_SIZE, 600, SemanticColor::Secondary);
                        fixed_column(36.0, 1.0, vec![self.valued_ring(m, value, 36.0), name])
                    })
                    .collect();
                let mut children = spread(rings);
                if metrics.len() < 3 {
                    // 兩個圓環靠中間，不貼在兩端
                    children.insert(0, UiNode::Spacer);
                    children.push(UiNode::Spacer);
                }
                slim_card(0.0, vec![row(8.0, children)])
            }
            ChartStyle::Bars => slim_card(1.0, self.meter_lines(metrics)),
            ChartStyle::Trend => match metrics.first() {
                Some(m) => self.slim(WidgetSize::Short2x1, m),
                None => self.empty_all(WidgetSize::Short2x1, deskkit_sdk::NO_DATA_TEXT),
            },
        }
    }

    fn slim(&self, size: WidgetSize, m: &Metric) -> UiNode {
        Slim {
            name: m.name,
            pct: Some(m.pct),
            levels: self.levels(),
            details: m.short.iter().take(1).cloned().collect(),
            history: m.history,
        }
        .render(
            size,
            match self.style {
                ChartStyle::Rings | ChartStyle::Four => Look::Ring,
                ChartStyle::Bars => Look::Bar,
                ChartStyle::Trend => Look::Trend,
            },
        )
    }

    /// 每項一行的名稱、橫條與數值。
    fn meter_lines(&self, metrics: &[Metric]) -> Vec<UiNode> {
        metrics
            .iter()
            .map(|m| {
                line_meter(
                    text(m.name, LABEL_SIZE, 600, SemanticColor::Secondary),
                    percent(m.pct),
                    m.pct / 100.0,
                    self.levels().color(m.pct),
                    (30.0, 32.0),
                )
            })
            .collect()
    }

    /// 2×2 圓環：每項一列，小圓環裡寫名稱、右側為數值。
    fn small_rings(&self, metrics: &[Metric]) -> UiNode {
        let diameter = if metrics.len() > 2 { 42.0 } else { 50.0 };
        let rows = metrics
            .iter()
            .map(|m| {
                row(
                    0.0,
                    vec![
                        self.valued_ring(m, m.name.to_string(), diameter),
                        UiNode::Spacer,
                        number(percent(m.pct), 22.0, 600, self.levels().text_color(m.pct)),
                    ],
                )
            })
            .collect();
        card(0.0, Self::balanced(rows, metrics.len()))
    }

    /// 2×4：每項一塊，圓環與橫條風格下方再列出最耗處理器的程式。
    fn tall_all(&self, metrics: &[Metric]) -> UiNode {
        let value =
            |m: &Metric, size| number(percent(m.pct), size, 600, self.levels().text_color(m.pct));
        let named =
            |m: &Metric, size| row(6.0, vec![title(m.name), UiNode::Spacer, value(m, size)]);
        let blocks: Vec<UiNode> = metrics
            .iter()
            .map(|m| match self.style {
                ChartStyle::Rings | ChartStyle::Four => {
                    let mut words = vec![title(m.name)];
                    words.extend(m.short.iter().map(note));
                    if m.short.len() < 2 {
                        words.push(note(format!("峰值 {}", percent(m.history.peak()))));
                    }
                    row(
                        10.0,
                        vec![
                            fixed_column(
                                SLIM_RING,
                                0.0,
                                vec![
                                    self.metric_ring("", m)
                                        .with_value_font_size(14.0)
                                        .with_width(SLIM_RING),
                                ],
                            ),
                            flex_column(0.0, words),
                        ],
                    )
                }
                ChartStyle::Bars => {
                    let mut lines = vec![named(m, 15.0), self.metric_bar(m)];
                    if !m.detail.is_empty() {
                        lines.push(note(m.detail.clone()));
                    }
                    stack(0.0, lines)
                }
                ChartStyle::Trend => {
                    let mut lines = vec![
                        named(m, 17.0),
                        chart(m.history, self.levels().color(m.pct), 2),
                    ];
                    if !m.detail.is_empty() {
                        lines.push(note(m.detail.clone()));
                    }
                    stack(2.0, lines)
                }
            })
            .collect();
        if self.style == ChartStyle::Trend {
            return section_card(blocks);
        }
        let mut parts = vec![stack(if metrics.len() > 2 { 8.0 } else { 14.0 }, blocks)];
        let places = if metrics.len() > 2 { 4 } else { 6 };
        parts.extend(self.top(SortBy::Cpu, places, Shape::Names));
        section_card(parts)
    }

    fn top(&self, sort: SortBy, count: usize, shape: Shape) -> Option<UiNode> {
        let heading = match sort {
            SortBy::Cpu => TOP_CPU,
            SortBy::Memory => TOP_RAM,
        };
        self.ranking.block(sort, heading, count, shape)
    }

    /// 最耗處理器與最耗記憶體並排；還沒有排行時不出現。
    fn both_tops(&self, count: usize, shape: Shape, gap: f32) -> Option<UiNode> {
        let lists: Vec<UiNode> = [SortBy::Cpu, SortBy::Memory]
            .into_iter()
            .filter_map(|sort| self.top(sort, count, shape))
            .map(|block| block.with_flex_share(1.0))
            .collect();
        (!lists.is_empty()).then(|| row(gap, lists))
    }

    /// 大卡片的標題列：處理序與執行緒總數靠右。
    fn heading_row(&self) -> UiNode {
        header(
            HEADING,
            self.ranking
                .counts()
                .map(|(processes, threads)| format!("{processes} 個處理序 · {threads} 個執行緒")),
        )
    }

    /// 平均與峰值。
    fn trend_facts(m: &Metric) -> [Fact; 2] {
        [
            ("平均", percent(m.history.average())),
            ("峰值", percent(m.history.peak())),
        ]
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
            .map(|m| flex_column(0.0, vec![self.metric_ring(m.name, m)]))
            .collect()
    }

    /// 2×2 曲線：處理器數字與走勢，其餘指標併為底部一列。
    fn small_trend(&self, metrics: &[Metric]) -> UiNode {
        let Some((first, rest)) = metrics.split_first() else {
            return self.empty_all(WidgetSize::Small2x2, deskkit_sdk::NO_DATA_TEXT);
        };
        let mut children = vec![
            title(first.name),
            self.metric_hero(first, 32.0),
            chart(first.history, SemanticColor::Accent, 2),
        ];
        if !rest.is_empty() {
            children.push(row(
                4.0,
                spread(
                    rest.iter()
                        .map(|m| note(format!("{} {}", m.name, percent(m.pct))))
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
                        number(m.name, TITLE_SIZE, 600, SemanticColor::Primary),
                        note(m.long_detail()),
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
                        note(m.name),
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
            &format!("{} · ", m.name),
            m.history,
            SemanticColor::Accent,
            grid_lines,
        )
    }

    /// 4×4 圓環：圓環列附容量與時脈、兩張走勢、兩份排行。
    fn large_rings(&self, metrics: &[Metric]) -> UiNode {
        let rings = metrics
            .iter()
            .map(|m| {
                let mut column = vec![
                    row(
                        0.0,
                        vec![
                            UiNode::Spacer,
                            fixed_column(66.0, 0.0, vec![self.metric_ring("", m)]),
                            UiNode::Spacer,
                        ],
                    ),
                    centered(m.name, TITLE_SIZE, 600, SemanticColor::Primary),
                ];
                let detail = Some(&m.detail);
                column.extend(
                    detail
                        .filter(|d| !d.is_empty())
                        .map(|d| centered(d, FONT_CAPTION_MIN_DIP, 400, SemanticColor::Secondary)),
                );
                flex_column(1.0, column)
            })
            .collect();
        let slots = visible_slots(WidgetSize::Small2x2);
        let trends = metrics
            .iter()
            .take(2)
            .map(|m| {
                m.history.show_last(slots);
                let color = self.levels().color(m.pct);
                flex_column(
                    0.0,
                    vec![plain_trend(&format!("{} · ", m.name), m.history, color)],
                )
            })
            .collect();
        let mut blocks = vec![
            stack(8.0, vec![self.heading_row(), row(8.0, rings)]),
            row(16.0, trends),
        ];
        blocks.extend(self.both_tops(3, Shape::Names, 16.0));
        section_card(blocks)
    }

    /// 一項指標：名稱與數值、全寬橫條，其下為明細與峰值。
    fn bar_block(&self, m: &Metric) -> UiNode {
        stack(
            0.0,
            vec![
                row(
                    8.0,
                    vec![
                        text(m.name, TITLE_SIZE, 600, SemanticColor::Primary),
                        UiNode::Spacer,
                        number(percent(m.pct), 15.0, 600, self.levels().text_color(m.pct)),
                    ],
                ),
                self.metric_bar(m),
                row(
                    8.0,
                    vec![
                        note(m.long_detail()),
                        UiNode::Spacer,
                        note(format!("峰值 {}", percent(m.history.peak()))),
                    ],
                ),
            ],
        )
    }

    /// 4×4 橫條：三項用量，下方是同時列出 CPU 與 RAM 的程式表。
    fn large_bars(&self, metrics: &[Metric]) -> UiNode {
        let blocks = metrics.iter().map(|m| self.bar_block(m)).collect();
        let mut parts = vec![stack(8.0, vec![self.heading_row(), stack(6.0, blocks)])];
        let places = if metrics.len() > 2 { 4 } else { 7 };
        parts.extend(
            self.top(SortBy::Cpu, places, Shape::Table(["CPU", "RAM"]))
                .or_else(|| self.top(SortBy::Memory, places, Shape::Counted)),
        );
        section_card(parts)
    }

    /// 4×4 走勢：每項一張走勢圖，最下方為兩份排行的前幾名。
    fn large_trends(&self, metrics: &[Metric]) -> UiNode {
        let slots = visible_slots(WidgetSize::Medium4x2);
        let mut blocks: Vec<UiNode> = metrics
            .iter()
            .map(|m| {
                m.history.show_last(slots);
                row(
                    14.0,
                    vec![
                        fixed_column(ROW_INFO_WIDTH, 0.0, self.info_with_value(m, 24.0)),
                        flex_column(0.0, vec![chart(m.history, self.levels().color(m.pct), 2)]),
                    ],
                )
            })
            .collect();
        blocks.extend(self.both_tops(2, Shape::Names, 16.0));
        section_card(blocks)
    }

    fn info_with_value(&self, m: &Metric, size: f32) -> Vec<UiNode> {
        let mut out = vec![title(m.name), self.metric_hero(m, size)];
        if !m.detail.is_empty() {
            out.push(note(m.detail.clone()));
        }
        out
    }

    /// 6×4 圓環：每項一整欄，由上而下為圓環、細節、走勢與最耗的程式（顯示卡為引擎）。
    fn wide_rings(&self, metrics: &[Metric]) -> UiNode {
        let slots = visible_slots(WidgetSize::Small2x2);
        let mut columns = Vec::with_capacity(5);
        for m in metrics {
            m.history.show_last(slots);
            let color = self.levels().color(m.pct);
            let mut blocks = vec![
                stack(
                    4.0,
                    vec![
                        text(m.name, TITLE_SIZE, 600, SemanticColor::Primary),
                        row(
                            0.0,
                            vec![
                                UiNode::Spacer,
                                fixed_column(76.0, 0.0, vec![self.metric_ring("", m)]),
                                UiNode::Spacer,
                            ],
                        ),
                    ],
                ),
                stack(1.0, fact_rows(m.facts.clone())),
                trend_block("", m.history, color, 2),
            ];
            match m.name {
                "CPU" => blocks.extend(self.top(SortBy::Cpu, 2, Shape::Names)),
                "RAM" => blocks.extend(self.top(SortBy::Memory, 2, Shape::Names)),
                _ => blocks.extend(self.busiest_engines(2)),
            }
            if !columns.is_empty() {
                columns.push(UiNode::v_divider());
            }
            columns.push(section_column(blocks).with_flex_share(1.0));
        }
        card(8.0, vec![self.heading_row(), row(14.0, columns)])
    }

    /// 6×4 橫條：左欄為三項用量與各自的細節，右欄為兩份排行。
    fn wide_bars(&self, metrics: &[Metric]) -> UiNode {
        let blocks = metrics
            .iter()
            .map(|m| {
                let mut lines = vec![
                    row(
                        8.0,
                        vec![
                            text(m.name, TITLE_SIZE, 600, SemanticColor::Primary),
                            UiNode::Spacer,
                            number(percent(m.pct), 17.0, 600, self.levels().text_color(m.pct)),
                        ],
                    ),
                    self.metric_bar(m),
                ];
                // 左為這一項的細節，右為走勢的平均與峰值，一行兩項
                let mut own = m
                    .facts
                    .iter()
                    .map(|(label, value)| format!("{label} {value}"));
                lines.extend(Self::trend_facts(m).into_iter().map(|(label, value)| {
                    row(
                        8.0,
                        vec![
                            note(own.next().unwrap_or_else(|| " ".to_string())),
                            UiNode::Spacer,
                            note(format!("{label} {value}")),
                        ],
                    )
                }));
                stack(0.0, lines)
            })
            .collect();
        let mut columns = vec![section_column(blocks).with_flex_share(1.0)];
        let lists: Vec<UiNode> = [SortBy::Cpu, SortBy::Memory]
            .into_iter()
            .filter_map(|sort| self.top(sort, 6, Shape::Bars(84.0)))
            .collect();
        if !lists.is_empty() {
            columns.push(UiNode::v_divider());
            columns.push(section_column(lists).with_flex_share(1.0));
        }
        split_card(16.0, columns)
    }

    /// 6×4 走勢：每項一列，名稱與數值、走勢、細節三欄；最下方為兩份排行。
    fn wide_trends(&self, metrics: &[Metric]) -> UiNode {
        let mut blocks: Vec<UiNode> = metrics
            .iter()
            .map(|m| {
                let mut facts: Vec<Fact> = m
                    .facts
                    .iter()
                    .filter(|(label, _)| matches!(*label, "邏輯核心" | "型號" | "可用"))
                    .cloned()
                    .collect();
                facts.extend(Self::trend_facts(m));
                row(
                    16.0,
                    vec![
                        fixed_column(ROW_INFO_WIDTH, 0.0, self.info_with_value(m, 24.0)),
                        flex_column(0.0, vec![chart(m.history, self.levels().color(m.pct), 2)]),
                        fixed_column(136.0, 2.0, fact_rows(facts)),
                    ],
                )
            })
            .collect();
        blocks.extend(self.both_tops(2, Shape::Counted, 24.0));
        section_card(blocks)
    }

    fn centered_detail(m: &Metric) -> Option<UiNode> {
        (!m.detail.is_empty()).then(|| note(format!("[center]{}", m.detail)))
    }

    /// 單一指標：依風格以圓環、橫條或大數字為主角，配上該指標自己的走勢。
    fn render_single(&self, size: WidgetSize, m: &Metric) -> UiNode {
        let detail = || (!m.detail.is_empty()).then(|| note(m.detail.clone()));
        let trend = |grid| trend_block("", m.history, SemanticColor::Accent, grid);
        let focus = |number_size: f32| -> Vec<UiNode> {
            match self.style {
                ChartStyle::Rings | ChartStyle::Four => vec![self.metric_ring("", m)],
                ChartStyle::Bars => vec![self.metric_hero(m, number_size), self.metric_bar(m)],
                ChartStyle::Trend => vec![self.metric_hero(m, number_size)],
            }
        };
        match size {
            WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => self.slim(size, m),
            WidgetSize::Tall2x4 => self.tall_single(m),
            WidgetSize::Small2x2 => {
                let mut children = vec![title(m.name)];
                match self.style {
                    ChartStyle::Rings | ChartStyle::Four => {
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
                        children.push(chart(m.history, SemanticColor::Accent, 2));
                    }
                }
                card(3.0, children)
            }
            WidgetSize::Medium4x2 => {
                let left = if matches!(self.style, ChartStyle::Rings | ChartStyle::Four) {
                    vec![self.metric_ring("", m)]
                } else {
                    let mut left = vec![title(m.name)];
                    left.extend(focus(38.0));
                    left.extend(detail());
                    left
                };
                let mut right = Vec::new();
                if matches!(self.style, ChartStyle::Rings | ChartStyle::Four) {
                    right.push(title(m.name));
                    right.extend(detail());
                }
                right.push(trend(2));
                split_card(
                    18.0,
                    vec![fixed_column(INFO_WIDTH, 3.0, left), flex_column(6.0, right)],
                )
            }
            WidgetSize::Large4x4 => self.large_single(m),
            WidgetSize::XLarge6x4 => self.wide_single(m),
        }
    }

    /// 只看一項時的焦點：圓環，或大數字（橫條風格再加一條橫條）。
    fn single_focus(&self, m: &Metric) -> UiNode {
        match self.style {
            ChartStyle::Rings | ChartStyle::Four => self.metric_ring("", m),
            ChartStyle::Bars => stack(
                0.0,
                vec![self.metric_hero(m, LARGE_HERO), self.metric_bar(m)],
            ),
            ChartStyle::Trend => self.metric_hero(m, LARGE_HERO),
        }
    }

    fn single_facts(m: &Metric) -> Vec<Fact> {
        let mut facts = m.facts.clone();
        facts.extend(Self::trend_facts(m));
        facts
    }

    /// 只看一項的版面裡與這一項最相關的清單：處理器與記憶體是程式排行。
    fn related(&self, m: &Metric, count: usize, shape: Shape) -> Option<UiNode> {
        match m.name {
            "CPU" => self.top(SortBy::Cpu, count, shape),
            "RAM" => self.top(SortBy::Memory, count, shape),
            // 顯示卡沒有自己的程式排行：改列引擎
            _ => self.engine_block(count.min(MAX_ENGINES)),
        }
    }

    /// 顯示卡最忙的幾個引擎；沒有這項資料時不出現。
    fn engine_block(&self, count: usize) -> Option<UiNode> {
        self.engines_drawn.set(true);
        let mut lines = engine_lines(&self.engines, count, self.levels());
        if lines.is_empty() {
            return None;
        }
        lines.insert(0, section("引擎"));
        Some(stack(2.0, lines))
    }

    /// 窄欄的引擎清單：橫條太短看不出比例，只寫數值。
    fn busiest_engines(&self, count: usize) -> Option<UiNode> {
        self.engines_drawn.set(true);
        let mut lines = engine_rows(&self.engines, count);
        if lines.is_empty() {
            return None;
        }
        lines.insert(0, section("引擎"));
        Some(stack(2.0, lines))
    }

    /// 視訊記憶體的走勢；只有顯示卡，而且知道總容量時才有。
    fn vram_trend(&self, m: &Metric) -> Option<(&History, SemanticColor)> {
        let gpu = self.gpu.as_ref().filter(|_| m.name == "GPU")?;
        let pct = whole_pct(ratio_of(gpu.used, gpu.total) * 100.0);
        (gpu.total > 0).then(|| (&self.vram_history, self.levels().color(pct)))
    }

    fn tall_single(&self, m: &Metric) -> UiNode {
        let mut blocks = vec![
            stack(4.0, vec![title(m.name), self.single_focus(m)]),
            plain_trend("", m.history, self.levels().color(m.pct)),
        ];
        // 「用量 127 / 128 GB」比窄欄寬：改寫已用量
        let mut facts = Self::single_facts(m);
        facts.retain(|(label, _)| *label != "平均");
        for fact in &mut facts {
            if let ("用量" | "VRAM", Some(used)) = (fact.0, m.short.first()) {
                fact.1.clone_from(used);
            }
        }
        blocks.push(stack(2.0, fact_rows(facts)));
        if m.name == "GPU" {
            blocks.extend(self.busiest_engines(2));
        } else {
            blocks.extend(self.related(m, 2, Shape::Names));
        }
        section_card(blocks)
    }

    fn large_single(&self, m: &Metric) -> UiNode {
        let facts = Self::single_facts(m);
        let top = if matches!(self.style, ChartStyle::Rings | ChartStyle::Four) {
            stack(
                8.0,
                vec![title(m.name), ring_summary(self.single_focus(m), facts)],
            )
        } else {
            summary(title(m.name), self.single_focus(m), facts)
        };
        let color = self.levels().color(m.pct);
        let trend = if let Some((vram, vram_color)) = self.vram_trend(m) {
            let slots = visible_slots(WidgetSize::Small2x2);
            m.history.show_last(slots);
            vram.show_last(slots);
            row(
                16.0,
                vec![
                    flex_column(0.0, vec![plain_trend("負載 · ", m.history, color)]),
                    flex_column(0.0, vec![plain_trend("VRAM · ", vram, vram_color)]),
                ],
            )
        } else {
            trend_block("", m.history, color, 3)
        };
        let mut blocks = vec![top, trend];
        blocks.extend(self.related(m, 4, Shape::Counted));
        section_card(blocks)
    }

    fn wide_single(&self, m: &Metric) -> UiNode {
        let mut facts = Self::single_facts(m);
        if let Some((processes, threads)) = self.ranking.counts() {
            facts.extend([("處理序", processes), ("執行緒", threads)]);
        }
        let left = side_column(
            stack(4.0, vec![title(m.name), self.single_focus(m)]),
            facts,
            None,
        );
        let color = self.levels().color(m.pct);
        let mut right = Vec::with_capacity(3);
        if let Some((vram, vram_color)) = self.vram_trend(m) {
            right.push(trend_block("負載 · ", m.history, color, 2));
            right.push(trend_block("VRAM · ", vram, vram_color, 2));
        } else {
            right.push(trend_block("", m.history, color, 3));
        }
        right.extend(self.related(m, 8, Shape::Counted));
        split_card(
            16.0,
            vec![
                left.with_width(160.0),
                UiNode::v_divider(),
                section_column(right).with_flex_share(1.0),
            ],
        )
    }
}
