//! 顯示卡：整體負載、各類引擎與專用／共用記憶體。
//!
//! 驅動沒有回報溫度、引擎或記憶體總量時，對應的項目不出現；
//! 完全讀不到顯示卡時顯示一行說明，而不是一張全是 0 的卡片。

use deskkit_sdk::{
    GpuDetailSnapshot, GpuEngineUsage, MaskedTelemetryBatch, PerformanceBatch, SemanticColor,
    UiNode, WidgetSize, known_pct,
};

use crate::gap::GpuGap;
use crate::history::{History, MAX_GAP_MS, Presence, visible_slots};
use crate::shared::{
    Fact, LABEL_SIZE, LARGE_HERO, Levels, card, celsius, chart, display_bytes, empty_card,
    fact_rows, fixed_column, flex_column, format_bytes, format_pair, hero, line_meter, meter, note,
    percent, plain_trend, ratio_of, read_bool, read_threshold, ring, ring_summary, row, section,
    section_card, section_column, short_adapter_name, side_column, split_card, stack, stat_row,
    summary, text, title, trend_block, whole_pct,
};
use crate::slim::{Look, Slim};

const HEADING: &str = "顯示卡";
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Trend,
    Ring,
}

/// 顯示卡模式的狀態。
#[derive(Debug)]
pub struct Gpu {
    style: Style,
    high_load_threshold: f32,
    show_temperature: bool,
    detail: Option<GpuDetailSnapshot>,
    /// 最近一次收到細項的時間
    detail_ms: u64,
    /// 短暫缺漏的項目沿用的讀數
    gap: GpuGap,
    history: History,
    /// 視訊記憶體的佔用（專用記憶體；內建顯示卡為共用記憶體）
    memory_history: History,
    presence: Presence,
    /// 這一批資料是否附有顯示卡細項
    arrived: bool,
    missing: bool,
    now_ms: u64,
}

impl Default for Gpu {
    fn default() -> Self {
        Self {
            style: Style::Trend,
            high_load_threshold: 85.0,
            show_temperature: true,
            detail: None,
            detail_ms: 0,
            gap: GpuGap::default(),
            history: History::recent(),
            memory_history: History::recent(),
            presence: Presence::default(),
            arrived: false,
            missing: false,
            now_ms: 0,
        }
    }
}

/// 將 Windows GPU 引擎類型轉為顯示名稱（未知類型保留原名）。
fn engine_name(kind: &str) -> String {
    let lower = kind.to_ascii_lowercase();
    let known = match lower.as_str() {
        "3d" => "3D",
        "copy" => "複製",
        "videodecode" => "視訊解碼",
        "videoencode" => "視訊編碼",
        "videoprocessing" => "視訊處理",
        "cuda" => "CUDA",
        "overlay" | "legacy overlay" => "覆疊",
        "security" => "安全性",
        "vr" => "虛擬實境",
        _ if lower.starts_with("compute") => "運算",
        _ if lower.starts_with("high priority 3d") => "高優先 3D",
        _ if lower.starts_with("high priority compute") => "高優先運算",
        _ => kind,
    };
    known.to_string()
}

/// 最忙的幾個引擎，一個一行；總覽只看顯示卡時也使用。
#[must_use]
pub fn engine_lines(engines: &[GpuEngineUsage], limit: usize, levels: Levels) -> Vec<UiNode> {
    engines
        .iter()
        .take(limit)
        .map(|e| {
            line_meter(
                note(engine_name(&e.kind)),
                percent(e.utilization_pct),
                e.utilization_pct / 100.0,
                levels.color(e.utilization_pct),
                (62.0, 34.0),
            )
        })
        .collect()
}

/// 最忙的幾個引擎，只有名稱與數值；窄欄使用。
#[must_use]
pub fn engine_rows(engines: &[GpuEngineUsage], limit: usize) -> Vec<UiNode> {
    engines
        .iter()
        .take(limit)
        .map(|e| {
            stat_row(
                &engine_name(&e.kind),
                percent(e.utilization_pct),
                LABEL_SIZE,
            )
        })
        .collect()
}

/// 整體負載：最忙碌引擎的使用率（與工作管理員總覽一致）；讀不到任何引擎時為 `None`。
fn overall_pct(d: &GpuDetailSnapshot) -> Option<f32> {
    d.engines.first().and_then(|e| known_pct(e.utilization_pct))
}

impl Gpu {
    /// 套用一筆設定。
    pub fn apply(&mut self, key: &str, value: &str) {
        match key {
            "gpu_display_style" => {
                self.style = if value == "ring" {
                    Style::Ring
                } else {
                    Style::Trend
                };
            }
            "gpu_high_load_threshold" => read_threshold(value, &mut self.high_load_threshold),
            "gpu_show_temperature" => self.show_temperature = read_bool(value),
            _ => {}
        }
    }

    /// 模式切換後捨棄舊讀數；走勢依時間戳判斷是否還接得上。
    pub fn suspend(&mut self) {
        self.detail = None;
        self.gap = GpuGap::default();
        self.presence = Presence::default();
        self.arrived = false;
        self.missing = false;
    }

    /// 是否已有可顯示的讀數。
    #[must_use]
    pub const fn has_data(&self) -> bool {
        self.detail.is_some()
    }

    /// 每批資料先到這裡：顯示卡消失時宿主可能完全不送進階資料，只能由時間判斷。
    /// 回傳看得見的內容是否改變。
    pub fn telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        self.now_ms = batch.timestamp_ms;
        let arrived = std::mem::take(&mut self.arrived);
        let missing = self.presence.missing(self.now_ms, arrived);
        let changed = missing != self.missing;
        self.missing = missing;
        if missing {
            self.forget();
        }
        changed
    }

    /// 真的沒有顯示卡資料了：不留下舊的數字與曲線。
    fn forget(&mut self) {
        self.detail = None;
        self.gap = GpuGap::default();
        self.history.clear();
        self.memory_history.clear();
    }

    /// 這一批沒有細項：短暫的缺漏沿用上一批，走勢照常前進；隔太久的不當成現在的讀數。
    fn hold(&mut self) -> bool {
        let Some(detail) = self.detail.take() else {
            return false;
        };
        if self.now_ms.abs_diff(self.detail_ms) >= MAX_GAP_MS {
            self.forget();
            return true;
        }
        let scrolled = self.record(&detail);
        self.detail = Some(detail);
        scrolled
    }

    /// 把負載與記憶體佔用記進走勢；回傳畫面上的走勢是否改變。
    fn record(&mut self, d: &GpuDetailSnapshot) -> bool {
        let mut scrolled = overall_pct(d).is_some_and(|pct| self.history.record(self.now_ms, pct));
        if let Some((_, used, total)) = Self::memory_pools(d).first() {
            let pct = whole_pct(ratio_of(*used, *total) * 100.0);
            scrolled |= self.memory_history.record(self.now_ms, pct);
        }
        scrolled
    }

    /// 收下同一批的進階效能資料；回傳看得見的內容是否改變。
    pub fn performance(&mut self, batch: &PerformanceBatch) -> bool {
        let Some(detail) = &batch.gpu_detail else {
            return self.hold();
        };
        self.arrived = true;
        self.missing = false;
        self.detail_ms = self.now_ms;
        let mut next = detail.clone();
        self.gap.bridge(self.now_ms, &mut next);
        for engine in &mut next.engines {
            engine.utilization_pct = whole_pct(engine.utilization_pct);
        }
        next.dedicated_used_bytes = display_bytes(next.dedicated_used_bytes);
        next.shared_used_bytes = display_bytes(next.shared_used_bytes);
        next.temperature_c = next
            .temperature_c
            .filter(|c| self.show_temperature && c.is_finite())
            .map(f32::round);
        let scrolled = self.record(&next);
        let changed = self.detail.as_ref() != Some(&next);
        self.detail = Some(next);
        changed || scrolled
    }

    fn levels(&self) -> Levels {
        Levels {
            danger: self.high_load_threshold,
            warning: (self.high_load_threshold - 15.0).max(40.0),
        }
    }

    fn temperature(&self, d: &GpuDetailSnapshot) -> Option<String> {
        d.temperature_c
            .filter(|_| self.show_temperature)
            .map(celsius)
    }

    /// 最忙碌的引擎與溫度（`3D · 58°C`）。
    fn status(&self, d: &GpuDetailSnapshot) -> Option<String> {
        let parts: Vec<String> = d
            .engines
            .first()
            .map(|e| engine_name(&e.kind))
            .into_iter()
            .chain(self.temperature(d))
            .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// 專用與共用記憶體（總量未知的項目不列出）。
    fn memory_pools(d: &GpuDetailSnapshot) -> Vec<(&'static str, u64, u64)> {
        [
            (
                "專用記憶體",
                d.dedicated_used_bytes,
                d.dedicated_total_bytes,
            ),
            ("共用記憶體", d.shared_used_bytes, d.shared_total_bytes),
        ]
        .into_iter()
        .filter(|(_, _, total)| *total > 0)
        .collect()
    }

    fn meters(&self, d: &GpuDetailSnapshot, limit: usize) -> Vec<UiNode> {
        Self::memory_pools(d)
            .into_iter()
            .take(limit)
            .map(|(label, used, total)| {
                let ratio = ratio_of(used, total);
                meter(
                    label,
                    format_pair(used, total),
                    ratio,
                    self.levels().color(ratio * 100.0),
                    LABEL_SIZE,
                )
            })
            .collect()
    }

    /// 窄版面的記憶體說明（`記憶體 3.2 / 12.0 GB`）；內建顯示卡改列共用記憶體。
    fn memory_note(d: &GpuDetailSnapshot) -> Option<String> {
        Self::memory_pools(d)
            .first()
            .map(|(_, used, total)| format!("記憶體 {}", format_pair(*used, *total)))
    }

    fn trend(&self, color: SemanticColor) -> UiNode {
        trend_block("", &self.history, color, 3)
    }

    /// 產生版面。
    #[must_use]
    pub fn render(&self, size: WidgetSize, waiting: &str) -> UiNode {
        self.history.begin_frame(size);
        self.memory_history.begin_frame(size);
        let Some(d) = &self.detail else {
            let message = if self.missing {
                "沒有顯示卡"
            } else {
                waiting
            };
            return empty_card(size, HEADING, "gpu", message);
        };
        let load = overall_pct(d);
        let pct = load.unwrap_or(0.0);
        let color = self.levels().color(pct);
        match size {
            WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => self.render_slim(size, d),
            WidgetSize::Small2x2 => {
                let name = short_adapter_name(&d.adapter_name);
                let mut children = vec![title(name), self.focus(d, 34.0)];
                let memory = Self::memory_note(d).or_else(|| self.status(d));
                if self.style == Style::Ring {
                    children.extend(memory.map(|t| {
                        text(format!("[center]{t}"), 11.5, 400, SemanticColor::Secondary)
                    }));
                } else {
                    children.extend(memory.map(|t| text(t, 11.5, 400, SemanticColor::Secondary)));
                    children.push(chart(&self.history, color, 2));
                }
                card(3.0, children)
            }
            WidgetSize::Medium4x2 => {
                let name = short_adapter_name(&d.adapter_name);
                self.render_medium(d, name, color, self.focus(d, 40.0))
            }
            WidgetSize::Tall2x4 => self.render_tall(d, color),
            WidgetSize::Large4x4 => self.render_large(d, color),
            WidgetSize::XLarge6x4 => match self.style {
                Style::Trend => self.wide_trend(d, color),
                Style::Ring => self.wide_ring(d, color),
            },
        }
    }

    /// 整體負載：走勢風格為大數字，圓環風格為圓環。
    fn focus(&self, d: &GpuDetailSnapshot, number_size: f32) -> UiNode {
        let load = overall_pct(d);
        let pct = load.unwrap_or(0.0);
        let value = load.map_or_else(|| "--".to_string(), percent);
        match self.style {
            Style::Trend => hero(value, number_size, self.levels().text_color(pct)),
            Style::Ring => ring("", pct, value, self.levels().color(pct)),
        }
    }

    fn render_slim(&self, size: WidgetSize, d: &GpuDetailSnapshot) -> UiNode {
        let used = Self::memory_pools(d)
            .first()
            .map(|(_, used, _)| format_bytes(*used));
        Slim {
            name: HEADING,
            pct: overall_pct(d),
            levels: self.levels(),
            details: self.temperature(d).into_iter().chain(used).collect(),
            history: &self.history,
        }
        .render(
            size,
            match self.style {
                Style::Trend => Look::Trend,
                Style::Ring => Look::Ring,
            },
        )
    }

    /// 細節，重要的在前；沒有資料的項目不出現。
    fn facts(&self, d: &GpuDetailSnapshot) -> Vec<Fact> {
        let mut facts: Vec<Fact> = Vec::with_capacity(6);
        facts.extend(self.temperature(d).map(|t| ("溫度", t)));
        facts.extend(d.engines.first().map(|e| ("最忙", engine_name(&e.kind))));
        if !self.history.is_empty() {
            facts.push(("平均", percent(self.history.average())));
            facts.push(("峰值", percent(self.history.peak())));
        }
        facts
    }

    /// 視訊記憶體的細節：已用、可用與總量。
    fn pool_facts(used: u64, total: u64) -> Vec<Fact> {
        vec![
            ("已使用", format_bytes(used)),
            ("可用", format_bytes(total.saturating_sub(used))),
            ("總量", format_bytes(total)),
        ]
    }

    /// 各類引擎一類一行，依使用率由高至低。
    fn engine_lines(&self, d: &GpuDetailSnapshot, limit: usize) -> Vec<UiNode> {
        engine_lines(&d.engines, limit, self.levels())
    }

    /// 專用與共用記憶體，一種一行。
    fn pool_lines(&self, d: &GpuDetailSnapshot) -> Vec<UiNode> {
        Self::memory_pools(d)
            .into_iter()
            .map(|(label, used, total)| {
                let ratio = ratio_of(used, total);
                line_meter(
                    note(label),
                    format_pair(used, total),
                    ratio,
                    self.levels().color(ratio * 100.0),
                    (62.0, 88.0),
                )
            })
            .collect()
    }

    /// 有內容才成為一個區塊。
    fn block(heading: Option<&str>, mut lines: Vec<UiNode>) -> Option<UiNode> {
        if lines.is_empty() {
            return None;
        }
        if let Some(heading) = heading {
            lines.insert(0, section(heading));
        }
        Some(stack(2.0, lines))
    }

    fn memory_color(&self, d: &GpuDetailSnapshot) -> SemanticColor {
        Self::memory_pools(d)
            .first()
            .map_or(SemanticColor::Accent, |(_, used, total)| {
                self.levels().color(ratio_of(*used, *total) * 100.0)
            })
    }

    /// 2×4：負載、引擎與記憶體由上而下。
    fn render_tall(&self, d: &GpuDetailSnapshot, color: SemanticColor) -> UiNode {
        let name = title(short_adapter_name(&d.adapter_name));
        let mut facts = self.facts(d);
        let mut blocks = Vec::with_capacity(4);
        if self.style == Style::Trend {
            blocks.push(stack(
                2.0,
                vec![
                    name,
                    self.focus(d, LARGE_HERO),
                    plain_trend("", &self.history, color),
                ],
            ));
            facts.truncate(1);
        } else {
            blocks.push(stack(6.0, vec![name, self.focus(d, 0.0)]));
        }
        // 圓環風格列出溫度、平均與峰值；走勢風格把高度留給曲線
        facts.retain(|(label, _)| *label != "最忙");
        let mut rows = fact_rows(facts);
        rows.extend(engine_rows(&d.engines, 3));
        blocks.extend(Self::block(None, rows));
        let pools = Self::memory_pools(d)
            .into_iter()
            .map(|(label, used, total)| {
                let ratio = ratio_of(used, total);
                meter(
                    label,
                    format_bytes(used),
                    ratio,
                    self.levels().color(ratio * 100.0),
                    LABEL_SIZE,
                )
            })
            .collect();
        blocks.extend(Self::block(None, pools));
        section_card(blocks)
    }

    fn render_large(&self, d: &GpuDetailSnapshot, color: SemanticColor) -> UiNode {
        let name = title(short_adapter_name(&d.adapter_name));
        let mut facts = self.facts(d);
        let mut blocks = Vec::with_capacity(4);
        if self.style == Style::Trend {
            facts.truncate(3);
            blocks.push(summary(name, self.focus(d, LARGE_HERO), facts));
            blocks.push(self.trend(color));
        } else {
            // 最忙的引擎就是引擎清單的第一行
            facts.retain(|(label, _)| !matches!(*label, "最忙" | "平均"));
            facts.extend(
                Self::memory_pools(d)
                    .into_iter()
                    .map(|(label, used, _)| (label, format_bytes(used))),
            );
            blocks.push(stack(8.0, vec![name, self.two_rings(d, facts)]));
            blocks.push(self.two_trends(d, color));
        }
        if self.style == Style::Trend {
            blocks.extend(Self::block(Some("引擎"), self.engine_lines(d, 3)));
            blocks.extend(Self::block(None, self.pool_lines(d)));
        } else {
            blocks.extend(Self::block(Some("引擎"), self.engine_lines(d, 4)));
        }
        section_card(blocks)
    }

    /// 負載與視訊記憶體各一個圓環，細節在右。
    fn two_rings(&self, d: &GpuDetailSnapshot, facts: Vec<Fact>) -> UiNode {
        let Some((_, used, total)) = Self::memory_pools(d).first().copied() else {
            return ring_summary(self.focus(d, 0.0), facts);
        };
        let pct = whole_pct(ratio_of(used, total) * 100.0);
        let captioned = |ring: UiNode, label: &str| {
            fixed_column(
                76.0,
                2.0,
                vec![
                    ring,
                    text(
                        format!("[center]{label}"),
                        LABEL_SIZE,
                        400,
                        SemanticColor::Secondary,
                    ),
                ],
            )
        };
        let memory = ring("", pct, percent(pct), self.levels().color(pct));
        row(
            16.0,
            vec![
                captioned(self.focus(d, 0.0), "負載"),
                captioned(memory, "記憶體"),
                flex_column(4.0, fact_rows(facts)),
            ],
        )
    }

    /// 負載與視訊記憶體的走勢並排；沒有記憶體資料時只有負載。
    fn two_trends(&self, d: &GpuDetailSnapshot, color: SemanticColor) -> UiNode {
        if Self::memory_pools(d).is_empty() {
            return self.trend(color);
        }
        let slots = visible_slots(WidgetSize::Small2x2);
        self.history.show_last(slots);
        self.memory_history.show_last(slots);
        row(
            16.0,
            vec![
                flex_column(0.0, vec![plain_trend("負載 · ", &self.history, color)]),
                flex_column(
                    0.0,
                    vec![plain_trend(
                        "記憶體 · ",
                        &self.memory_history,
                        self.memory_color(d),
                    )],
                ),
            ],
        )
    }

    /// 6×4 走勢：左欄為負載、細節與記憶體，右欄為負載與記憶體的走勢及各引擎。
    fn wide_trend(&self, d: &GpuDetailSnapshot, color: SemanticColor) -> UiNode {
        let left = side_column(
            stack(
                0.0,
                vec![
                    title(short_adapter_name(&d.adapter_name)),
                    self.focus(d, LARGE_HERO),
                ],
            ),
            self.facts(d),
            Self::block(None, self.meters(d, 2)),
        );
        let mut right = vec![trend_block("負載 · ", &self.history, color, 3)];
        if !Self::memory_pools(d).is_empty() {
            right.push(trend_block(
                "記憶體 · ",
                &self.memory_history,
                self.memory_color(d),
                2,
            ));
        }
        right.extend(Self::block(Some("引擎"), self.engine_lines(d, 4)));
        split_card(
            16.0,
            vec![
                left.with_width(170.0),
                UiNode::v_divider(),
                section_column(right).with_flex_share(1.0),
            ],
        )
    }

    /// 第一種以外的記憶體，每項一行，與引擎清單的列高相同。
    fn other_pool(&self, d: &GpuDetailSnapshot) -> Vec<UiNode> {
        let Some((label, used, total)) = Self::memory_pools(d).get(1).copied() else {
            return Vec::new();
        };
        let pct = whole_pct(ratio_of(used, total) * 100.0);
        let color = self.levels().color(pct);
        let mut lines = vec![line_meter(
            note(label),
            percent(pct),
            pct / 100.0,
            color,
            (62.0, 34.0),
        )];
        lines.extend(fact_rows(Self::pool_facts(used, total)));
        lines
    }

    /// 6×4 圓環：左半是負載與引擎，右半是視訊記憶體，兩邊排法相同。
    fn wide_ring(&self, d: &GpuDetailSnapshot, color: SemanticColor) -> UiNode {
        let Some((label, used, total)) = Self::memory_pools(d).first().copied() else {
            // 不知道記憶體容量時沒有右半邊可排
            return self.wide_trend(d, color);
        };
        let slots = visible_slots(WidgetSize::Medium4x2);
        self.history.show_last(slots);
        self.memory_history.show_last(slots);
        // 兩邊的列數補成一樣多：圓環、走勢與最下方的清單才會左右對齊
        let mut load_facts = self.facts(d);
        let mut pool_facts = Self::pool_facts(used, total);
        pool_facts.push(("平均", percent(self.memory_history.average())));
        let fact_count = load_facts.len().max(pool_facts.len());
        for facts in [&mut load_facts, &mut pool_facts] {
            facts.resize_with(fact_count, || (" ", " ".to_string()));
        }
        let mut engines = self.engine_lines(d, 4);
        let mut others = self.other_pool(d);
        let line_count = engines.len().max(others.len());
        for lines in [&mut engines, &mut others] {
            if !lines.is_empty() {
                lines.resize_with(line_count, || note(" "));
            }
        }
        let mut left = vec![
            stack(
                8.0,
                vec![
                    title(short_adapter_name(&d.adapter_name)),
                    ring_summary(self.focus(d, 0.0), load_facts),
                ],
            ),
            trend_block("負載 · ", &self.history, color, 2),
        ];
        left.extend(Self::block(None, engines));
        let left = section_column(left);
        let pct = whole_pct(ratio_of(used, total) * 100.0);
        let memory_ring = ring("", pct, percent(pct), self.levels().color(pct));
        let mut right = vec![
            stack(
                8.0,
                vec![title(label), ring_summary(memory_ring, pool_facts)],
            ),
            trend_block("記憶體 · ", &self.memory_history, self.memory_color(d), 2),
        ];
        right.extend(Self::block(None, others));
        split_card(
            16.0,
            vec![
                left.with_flex_share(1.0),
                UiNode::v_divider(),
                section_column(right).with_flex_share(1.0),
            ],
        )
    }

    fn render_medium(
        &self,
        d: &GpuDetailSnapshot,
        name: String,
        color: SemanticColor,
        focus: UiNode,
    ) -> UiNode {
        if self.style == Style::Trend {
            let mut left = vec![title(name), focus, UiNode::Spacer];
            left.extend(self.status(d).map(note));
            let mut right = vec![self.trend(color)];
            right.extend(self.meters(d, 1));
            return split_card(
                18.0,
                vec![fixed_column(112.0, 2.0, left), flex_column(6.0, right)],
            );
        }
        let mut right = vec![title(name), UiNode::Spacer];
        if let Some(engine) = d.engines.first() {
            right.push(stat_row("最忙引擎", engine_name(&engine.kind), LABEL_SIZE));
        }
        right.extend(self.temperature(d).map(|t| stat_row("溫度", t, LABEL_SIZE)));
        right.extend(
            Self::memory_pools(d)
                .into_iter()
                .map(|(label, used, total)| {
                    // 專用記憶體看佔比，共用記憶體只看用量
                    let value = if label.starts_with("專用") {
                        format_pair(used, total)
                    } else {
                        format_bytes(used)
                    };
                    stat_row(label, value, LABEL_SIZE)
                }),
        );
        right.push(UiNode::Spacer);
        split_card(
            20.0,
            vec![
                fixed_column(120.0, 0.0, vec![focus]),
                flex_column(6.0, right),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 驅動沒有回報任何引擎：負載是「--」，走勢也不記成 0。
    #[test]
    fn unknown_load_is_a_dash_and_leaves_the_trend_empty() {
        assert_eq!(overall_pct(&GpuDetailSnapshot::default()), None);
        let mut gpu = Gpu::default();
        gpu.performance(&PerformanceBatch {
            gpu_detail: Some(GpuDetailSnapshot {
                adapter_name: "RTX 4070".to_string(),
                ..GpuDetailSnapshot::default()
            }),
            ..PerformanceBatch::default()
        });
        assert_eq!(gpu.history.points().len(), 0);
        // 圓環的數值不是文字節點，直接看整個版面的內容
        let shown = format!(
            "{:?}",
            gpu.render(WidgetSize::Medium4x2, "").to_flat_nodes()
        );
        assert!(shown.contains("--") && !shown.contains("\"0%"), "{shown}");
        let large = format!("{:?}", gpu.render(WidgetSize::Large4x4, "").to_flat_nodes());
        assert!(!large.contains("峰值"), "{large}");
    }

    #[test]
    fn engine_names_are_translated_and_unknown_ones_kept() {
        assert_eq!(engine_name("VideoDecode"), "視訊解碼");
        assert_eq!(engine_name("Compute_1"), "運算");
        assert_eq!(engine_name("Mystery"), "Mystery");
    }
}
