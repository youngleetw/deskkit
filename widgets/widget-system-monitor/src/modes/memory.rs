//! 記憶體：使用率、可用量、已配置量與系統快取。
//!
//! 焦點永遠是使用率；走勢在 `4×2` 為 5 分鐘、大尺寸為 30 分鐘，從第一筆資料就開始畫，說明列寫明實際涵蓋的時間。

use deskkit_sdk::{
    MaskedTelemetryBatch, MemoryDetailSnapshot, MemorySnapshot, PerformanceBatch, SemanticColor,
    UiNode, WidgetSize,
};

use crate::history::History;
use crate::ranking::{Ranking, Shape, SortBy};
use crate::shared::{
    Blank, Fact, LABEL_SIZE, LARGE_HERO, Levels, bar, card, chart, display_bytes, empty_card,
    fact_rows, fact_tiles, fixed_column, flex_column, format_bytes, format_pair, header, hero,
    line_meter, meter, note, number, percent, plain_trend, ratio_of, read_threshold, ring,
    ring_summary, row, section_card, section_column, side_column, split_card, stack, stat_row,
    summary, text, title, trend_block, whole_pct,
};
use crate::slim::{Look, Slim};

const HEADING: &str = "記憶體";
/// 系統已承諾給應用程式的記憶體量（實體記憶體加分頁檔）。
const COMMIT_LABEL: &str = "已配置";
/// Windows 系統核心使用的分頁與非分頁集區。
const KERNEL_LABEL: &str = "系統核心";
const TOP_HEADING: &str = "最耗記憶體";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    Ring,
    Bar,
    Trend,
}

/// 記憶體模式的狀態。
#[derive(Debug)]
pub struct Memory {
    style: Style,
    high_threshold: f32,
    latest: Option<MemorySnapshot>,
    detail: Option<MemoryDetailSnapshot>,
    /// 小尺寸的走勢
    history: History,
    /// 大尺寸的走勢
    long_history: History,
    ranking: Ranking,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            style: Style::Ring,
            high_threshold: 85.0,
            latest: None,
            detail: None,
            history: History::minutes(),
            long_history: History::half_hour(),
            ranking: Ranking::default(),
        }
    }
}

impl Memory {
    /// 套用一筆設定。
    pub fn apply(&mut self, key: &str, value: &str) {
        match key {
            "memory_display_style" => {
                self.style = match value {
                    "bar" => Style::Bar,
                    "trend" => Style::Trend,
                    _ => Style::Ring,
                };
            }
            "high_threshold" => read_threshold(value, &mut self.high_threshold),
            _ => {}
        }
    }

    /// 模式切換後捨棄舊讀數；走勢依時間戳判斷是否還接得上。
    pub fn suspend(&mut self) {
        self.latest = None;
        self.detail = None;
        self.ranking.clear();
    }

    /// 是否已有可顯示的讀數。
    #[must_use]
    pub const fn has_data(&self) -> bool {
        self.latest.is_some()
    }

    /// 收下一筆遙測；回傳看得見的內容是否改變。
    pub fn telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let Some(memory) = &batch.memory else {
            return false;
        };
        let next = MemorySnapshot {
            used_pct: whole_pct(memory.used_pct),
            used_bytes: display_bytes(memory.used_bytes),
            available_bytes: display_bytes(memory.available_bytes),
            ..memory.clone()
        };
        let scrolled = self.history.record(batch.timestamp_ms, next.used_pct)
            | self.long_history.record(batch.timestamp_ms, next.used_pct);
        let changed = self.latest.as_ref() != Some(&next);
        self.latest = Some(next);
        changed || scrolled
    }

    /// 收下同一批的進階效能資料；回傳看得見的內容是否改變。
    pub fn performance(&mut self, batch: &PerformanceBatch) -> bool {
        let ranked = self.ranking.performance(batch);
        let Some(detail) = &batch.memory_detail else {
            return ranked;
        };
        let next = MemoryDetailSnapshot {
            committed_bytes: display_bytes(detail.committed_bytes),
            commit_limit_bytes: display_bytes(detail.commit_limit_bytes),
            cached_bytes: display_bytes(detail.cached_bytes),
            // 畫面只寫兩者的合計
            kernel_paged_bytes: display_bytes(
                detail
                    .kernel_paged_bytes
                    .saturating_add(detail.kernel_nonpaged_bytes),
            ),
            kernel_nonpaged_bytes: 0,
        };
        let changed = self.detail.as_ref() != Some(&next);
        self.detail = Some(next);
        changed || ranked
    }

    fn levels(&self) -> Levels {
        Levels {
            danger: self.high_threshold,
            warning: self.high_threshold - 10.0,
        }
    }

    fn trend(&self, m: &MemorySnapshot, history: &History) -> UiNode {
        trend_block("", history, self.levels().color(m.used_pct), 3)
    }

    fn focus(&self, m: &MemorySnapshot, size: f32) -> UiNode {
        hero(
            percent(m.used_pct),
            size,
            self.levels().text_color(m.used_pct),
        )
    }

    fn ring(&self, m: &MemorySnapshot) -> UiNode {
        ring(
            "",
            m.used_pct,
            percent(m.used_pct),
            self.levels().color(m.used_pct),
        )
    }

    fn usage_bar(&self, m: &MemorySnapshot) -> UiNode {
        bar(m.used_pct / 100.0, self.levels().color(m.used_pct))
    }

    fn pair(m: &MemorySnapshot) -> String {
        format_pair(m.used_bytes, m.total_bytes)
    }

    /// 可用、已配置與快取（沒有資料的項目不出現）。
    fn stats(&self, m: &MemorySnapshot, size: f32) -> Vec<UiNode> {
        let mut rows = vec![stat_row("可用", format_bytes(m.available_bytes), size)];
        if let Some(d) = &self.detail {
            rows.push(stat_row(
                COMMIT_LABEL,
                format_pair(d.committed_bytes, d.commit_limit_bytes),
                size,
            ));
            rows.push(stat_row("快取", format_bytes(d.cached_bytes), size));
        }
        rows
    }

    /// 細節，重要的在前；沒有資料的項目不出現。
    fn facts(&self, m: &MemorySnapshot) -> Vec<Fact> {
        let mut facts: Vec<Fact> = vec![
            ("已使用", format_bytes(m.used_bytes)),
            ("可用", format_bytes(m.available_bytes)),
        ];
        if let Some(d) = &self.detail {
            facts.push(("快取", format_bytes(d.cached_bytes)));
            facts.push((COMMIT_LABEL, format_bytes(d.committed_bytes)));
            if d.kernel_paged_bytes > 0 {
                facts.push((KERNEL_LABEL, format_bytes(d.kernel_paged_bytes)));
            }
            // 認可上限是實體記憶體加分頁檔
            let page_file = d.commit_limit_bytes.saturating_sub(m.total_bytes);
            if page_file >= 100 * 1024 * 1024 {
                facts.push(("分頁檔", format_bytes(page_file)));
            }
        }
        facts.push(("總量", format_bytes(m.total_bytes)));
        facts
    }

    /// 取出指定的幾項細節。
    fn facts_of(&self, m: &MemorySnapshot, wanted: &[&str]) -> Vec<Fact> {
        let mut facts = self.facts(m);
        facts.retain(|(label, _)| wanted.contains(label));
        facts
    }

    /// 組成：已配置佔上限、快取與系統核心佔實體記憶體的比例，一項一行。
    fn share_lines(&self, m: &MemorySnapshot, value_width: f32) -> Vec<UiNode> {
        self.shares(m)
            .into_iter()
            .map(|(label, value, ratio, color)| {
                line_meter(note(label), value, ratio, color, (50.0, value_width))
            })
            .collect()
    }

    fn shares(&self, m: &MemorySnapshot) -> Vec<(&'static str, String, f32, SemanticColor)> {
        let Some(d) = &self.detail else {
            return Vec::new();
        };
        let committed = ratio_of(d.committed_bytes, d.commit_limit_bytes);
        let mut out = vec![
            (
                COMMIT_LABEL,
                format_pair(d.committed_bytes, d.commit_limit_bytes),
                committed,
                if committed >= 0.9 {
                    SemanticColor::Danger
                } else {
                    SemanticColor::Accent
                },
            ),
            (
                "快取",
                format_bytes(d.cached_bytes),
                ratio_of(d.cached_bytes, m.total_bytes),
                SemanticColor::Accent,
            ),
        ];
        if d.kernel_paged_bytes > 0 {
            out.push((
                KERNEL_LABEL,
                format_bytes(d.kernel_paged_bytes),
                ratio_of(d.kernel_paged_bytes, m.total_bytes),
                SemanticColor::Accent,
            ));
        }
        out
    }

    fn top(&self, count: usize, shape: Shape) -> Option<UiNode> {
        self.ranking
            .block(SortBy::Memory, TOP_HEADING, count, shape)
    }

    /// 產生版面。
    #[must_use]
    pub fn render(&self, size: WidgetSize, waiting: &str) -> UiNode {
        self.history.begin_frame(size);
        self.long_history.begin_frame(size);
        self.ranking.begin_frame();
        let Some(m) = &self.latest else {
            let names = &["可用", COMMIT_LABEL, "快取"];
            let blank = match self.style {
                Style::Ring => Blank::Ring(names),
                Style::Trend => Blank::Chart(names),
                Style::Bar => Blank::Tracks(&[""]),
            };
            return empty_card(size, HEADING, waiting, blank);
        };
        match size {
            WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => self.render_slim(size, m),
            WidgetSize::Small2x2 => self.render_small(m),
            WidgetSize::Tall2x4 => self.render_tall(m),
            WidgetSize::Medium4x2 => self.render_medium(m),
            WidgetSize::Large4x4 => self.render_large(m),
            WidgetSize::XLarge6x4 => self.render_wide(m),
        }
    }

    fn render_small(&self, m: &MemorySnapshot) -> UiNode {
        if self.style == Style::Ring {
            return card(
                4.0,
                vec![
                    title(HEADING),
                    self.ring(m),
                    text(
                        format!("[center]{}", Self::pair(m)),
                        LABEL_SIZE,
                        400,
                        SemanticColor::Secondary,
                    ),
                ],
            );
        }
        if self.style == Style::Trend {
            return card(
                3.0,
                vec![
                    title(HEADING),
                    self.focus(m, 34.0),
                    note(Self::pair(m)),
                    chart(&self.history, self.levels().color(m.used_pct), 2),
                ],
            );
        }
        card(
            3.0,
            vec![
                title(HEADING),
                self.focus(m, 40.0),
                UiNode::Spacer,
                self.usage_bar(m),
                note(Self::pair(m)),
            ],
        )
    }

    fn render_medium(&self, m: &MemorySnapshot) -> UiNode {
        match self.style {
            Style::Ring => {
                let mut right = vec![
                    title(HEADING),
                    UiNode::Spacer,
                    stat_row("用量", Self::pair(m), LABEL_SIZE),
                ];
                right.extend(self.stats(m, LABEL_SIZE));
                right.push(UiNode::Spacer);
                split_card(
                    20.0,
                    vec![
                        fixed_column(120.0, 0.0, vec![self.ring(m)]),
                        flex_column(6.0, right),
                    ],
                )
            }
            Style::Bar => card(
                3.0,
                vec![
                    header(HEADING, Some(Self::pair(m))),
                    self.focus(m, 30.0),
                    self.usage_bar(m),
                    UiNode::Spacer,
                    self.tiles(m),
                ],
            ),
            Style::Trend => {
                let left = vec![
                    title(HEADING),
                    self.focus(m, 40.0),
                    UiNode::Spacer,
                    note(Self::pair(m)),
                ];
                split_card(
                    18.0,
                    vec![
                        fixed_column(100.0, 2.0, left),
                        flex_column(0.0, vec![self.trend(m, &self.history)]),
                    ],
                )
            }
        }
    }

    /// 4×2 橫條風格底部的三格明細：標籤在上、數值在下。
    fn tiles(&self, m: &MemorySnapshot) -> UiNode {
        let mut items = vec![("可用", format_bytes(m.available_bytes))];
        if let Some(d) = &self.detail {
            items.push((COMMIT_LABEL, format_bytes(d.committed_bytes)));
            items.push(("快取", format_bytes(d.cached_bytes)));
        }
        row(
            12.0,
            items
                .into_iter()
                .map(|(label, value)| {
                    flex_column(
                        0.0,
                        vec![
                            text(label, 11.5, 400, SemanticColor::Secondary),
                            number(value, 13.0, 600, SemanticColor::Primary),
                        ],
                    )
                })
                .collect(),
        )
    }

    fn render_slim(&self, size: WidgetSize, m: &MemorySnapshot) -> UiNode {
        Slim {
            name: HEADING,
            pct: Some(m.used_pct),
            levels: self.levels(),
            details: vec![format_bytes(m.used_bytes)],
            history: &self.history,
        }
        .render(
            size,
            match self.style {
                Style::Ring => Look::Ring,
                Style::Bar => Look::Bar,
                Style::Trend => Look::Trend,
            },
        )
    }

    /// 2×4：使用率與圖形、細節、最耗記憶體的程式由上而下。
    fn render_tall(&self, m: &MemorySnapshot) -> UiNode {
        let blocks = match self.style {
            Style::Ring => vec![
                stack(6.0, vec![title(HEADING), self.ring(m)]),
                stack(
                    2.0,
                    fact_rows(self.facts_of(m, &["已使用", "可用", "快取", COMMIT_LABEL])),
                ),
            ],
            Style::Bar => {
                let shares = self
                    .shares(m)
                    .into_iter()
                    .map(|(label, value, ratio, color)| {
                        // 窄欄放不下「已用 / 上限」，比例由橫條表示
                        let value = match &self.detail {
                            Some(d) if label == COMMIT_LABEL => format_bytes(d.committed_bytes),
                            _ => value,
                        };
                        meter(label, value, ratio, color, LABEL_SIZE)
                    })
                    .collect();
                vec![
                    stack(
                        2.0,
                        vec![
                            title(HEADING),
                            self.focus(m, LARGE_HERO),
                            self.usage_bar(m),
                            note(Self::pair(m)),
                        ],
                    ),
                    stack(0.0, shares),
                ]
            }
            Style::Trend => vec![
                stack(
                    2.0,
                    vec![
                        title(HEADING),
                        self.focus(m, LARGE_HERO),
                        note(Self::pair(m)),
                        plain_trend("", &self.history, self.levels().color(m.used_pct)),
                    ],
                ),
                stack(
                    2.0,
                    fact_rows(self.facts_of(m, &["可用", "快取", COMMIT_LABEL])),
                ),
            ],
        };
        let mut blocks = blocks;
        if self.style == Style::Bar && self.detail.is_none() {
            blocks.truncate(1);
        }
        blocks.extend(self.top(3, Shape::Names));
        section_card(blocks)
    }

    fn render_large(&self, m: &MemorySnapshot) -> UiNode {
        let mut blocks = Vec::with_capacity(4);
        match self.style {
            Style::Ring => {
                let facts =
                    self.facts_of(m, &["已使用", "可用", "快取", COMMIT_LABEL, KERNEL_LABEL]);
                blocks.push(stack(
                    8.0,
                    vec![
                        header(HEADING, Some(Self::pair(m))),
                        ring_summary(self.ring(m), facts),
                    ],
                ));
                blocks.push(self.trend(m, &self.long_history));
                blocks.extend(self.top(4, Shape::Bars(96.0)));
            }
            Style::Bar => {
                blocks.push(self.bar_summary(m));
                if self.detail.is_some() {
                    blocks.push(stack(2.0, self.share_lines(m, 88.0)));
                }
                blocks.push(fact_tiles(self.facts_of(m, &["可用", "分頁檔", "總量"]), 3));
                blocks.extend(self.top(3, Shape::Counted));
            }
            Style::Trend => {
                blocks.push(summary(
                    title(HEADING),
                    self.focus(m, LARGE_HERO),
                    self.facts_of(m, &["已使用", "可用", "快取"]),
                ));
                blocks.push(self.trend(m, &self.long_history));
                let tiles = self.facts_of(m, &[COMMIT_LABEL, KERNEL_LABEL, "分頁檔"]);
                if !tiles.is_empty() {
                    blocks.push(fact_tiles(tiles, 3));
                }
                blocks.extend(self.top(3, Shape::Counted));
            }
        }
        section_card(blocks)
    }

    /// 標題、使用率與全寬橫條。
    fn bar_summary(&self, m: &MemorySnapshot) -> UiNode {
        stack(
            0.0,
            vec![
                header(HEADING, Some(Self::pair(m))),
                self.focus(m, LARGE_HERO),
                self.usage_bar(m),
            ],
        )
    }

    fn render_wide(&self, m: &MemorySnapshot) -> UiNode {
        match self.style {
            Style::Ring => self.wide_ring(m),
            Style::Bar => self.wide_bar(m),
            Style::Trend => self.wide_trend(m),
        }
    }

    /// 6×4 圓環：左欄為使用率與所有細節，右欄為走勢與排行。
    fn wide_ring(&self, m: &MemorySnapshot) -> UiNode {
        let mut facts = self.facts(m);
        if !self.long_history.is_empty() {
            facts.push(("平均", percent(self.long_history.average())));
            facts.push(("峰值", percent(self.long_history.peak())));
        }
        let left = side_column(stack(6.0, vec![title(HEADING), self.ring(m)]), facts, None);
        let mut right = vec![self.trend(m, &self.long_history)];
        right.extend(self.top(8, Shape::Bars(96.0)));
        split_card(
            16.0,
            vec![
                left.with_width(150.0),
                UiNode::v_divider(),
                section_column(right).with_flex_share(1.0),
            ],
        )
    }

    /// 6×4 橫條：全寬的使用率在上，下方左為組成、右為排行。
    fn wide_bar(&self, m: &MemorySnapshot) -> UiNode {
        let mut left = Vec::with_capacity(2);
        if self.detail.is_some() {
            left.push(stack(4.0, self.share_lines(m, 88.0)));
        }
        left.push(fact_tiles(
            {
                let mut facts = self.facts_of(m, &["已使用", "可用", "分頁檔", "總量"]);
                if !self.long_history.is_empty() {
                    facts.push(("平均", percent(self.long_history.average())));
                    facts.push(("峰值", percent(self.long_history.peak())));
                }
                facts
            },
            3,
        ));
        let mut columns = vec![section_column(left).with_flex_share(1.0)];
        let shape = if self.ranking.knows_cpu() {
            Shape::Table(["處理器", "記憶體"])
        } else {
            Shape::Counted
        };
        if let Some(top) = self.top(8, shape) {
            columns.push(UiNode::v_divider());
            columns.push(top.with_flex_share(1.0));
        }
        section_card(vec![self.bar_summary(m), row(16.0, columns)])
    }

    /// 6×4 走勢：全寬走勢在上，下方三欄為用量、系統配置與排行。
    fn wide_trend(&self, m: &MemorySnapshot) -> UiNode {
        let top = row(
            16.0,
            vec![
                fixed_column(
                    112.0,
                    2.0,
                    vec![
                        title(HEADING),
                        self.focus(m, LARGE_HERO),
                        note(Self::pair(m)),
                    ],
                ),
                flex_column(0.0, vec![self.trend(m, &self.long_history)]),
            ],
        );
        let mut usage = self.facts(m);
        usage.push(("平均", percent(self.long_history.average())));
        usage.push(("峰值", percent(self.long_history.peak())));
        let mut columns = vec![flex_column(2.0, fact_rows(usage))];
        if let Some(top) = self.top(8, Shape::Counted) {
            columns.push(UiNode::v_divider());
            columns.push(top.with_flex_share(1.0));
        }
        section_card(vec![top, row(16.0, columns)])
    }
}
