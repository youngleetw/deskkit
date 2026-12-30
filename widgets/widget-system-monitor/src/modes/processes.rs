//! 處理序排行：最耗處理器或記憶體的應用程式（同名處理序由宿主合併）。

use std::cell::Cell;

use deskkit_sdk::{
    MaskedTelemetryBatch, MemoryDetailSnapshot, PerformanceBatch, ProcessSample, SemanticColor,
    UiNode, WidgetSize,
};

use crate::ranking::{
    MAX_ENTRIES, Ranking, Shape, SortBy, fit_missing, list_row, load_color, name_parts, name_text,
    value_text,
};
use crate::shared::{
    Fact, LABEL_SIZE, bar, caption, card, centered, display_bytes, empty_card, fact_rows,
    fact_tiles, fixed_column, flex_column, format_bytes, format_pair, hero, meter, note, ratio_of,
    row, section_card, slim_card, split_card, spread, stack, text, title,
};

/// 系統已承諾給應用程式的記憶體。
const COMMITTED: &str = "已配置記憶體";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Style {
    List,
    Bars,
}

/// 處理序排行模式的狀態。
#[derive(Debug)]
pub struct Processes {
    sort_by: SortBy,
    style: Style,
    ranking: Ranking,
    memory_detail: Option<MemoryDetailSnapshot>,
    /// 上一次繪製的版面是否寫出已配置的記憶體
    memory_drawn: Cell<bool>,
}

impl Default for Processes {
    fn default() -> Self {
        Self {
            sort_by: SortBy::Cpu,
            style: Style::List,
            ranking: Ranking::default(),
            memory_detail: None,
            memory_drawn: Cell::new(true),
        }
    }
}

/// 焦點大數字：容量的單位以較小的次要色字貼齊數字基線。
fn hero_value(sort: SortBy, entry: &ProcessSample, size: f32) -> UiNode {
    let value = value_text(sort, entry);
    let color = load_color(sort, entry, SemanticColor::Primary);
    let Some((digits, unit)) = value.split_once(' ') else {
        return fit_missing(hero(value.as_str(), size, color), &value, size);
    };
    let plain = |content: &str, size: f32| UiNode::Text {
        content: content.to_string(),
        size,
        weight: 500,
        color: SemanticColor::Secondary,
        tabular_nums: false,
        ellipsis: false,
    };
    // 橫列只能垂直置中：單位上方墊一個空白文字，把單位往下推到數字基線
    row(
        4.0,
        vec![
            hero(digits, size, color),
            stack(
                0.0,
                vec![
                    plain("", size * 0.346),
                    plain(unit, (size * 0.45).round().max(12.0)),
                ],
            ),
        ],
    )
}

impl Processes {
    /// 套用一筆設定。
    pub fn apply(&mut self, key: &str, value: &str) {
        match key {
            "sort_by" => {
                self.sort_by = if value == "memory" {
                    SortBy::Memory
                } else {
                    SortBy::Cpu
                };
            }
            "processes_display_style" => {
                self.style = if value == "bars" {
                    Style::Bars
                } else {
                    Style::List
                };
            }
            _ => {}
        }
    }

    /// 執行卡片動作；回傳是否已處理。
    pub fn action(&mut self, action_id: &str) -> bool {
        if action_id != "toggle_sort" {
            return false;
        }
        self.sort_by = match self.sort_by {
            SortBy::Cpu => SortBy::Memory,
            SortBy::Memory => SortBy::Cpu,
        };
        true
    }

    /// 模式切換後捨棄舊讀數。
    pub fn suspend(&mut self) {
        self.ranking.clear();
        self.memory_detail = None;
    }

    /// 是否已有可顯示的讀數。
    #[must_use]
    pub fn has_data(&self) -> bool {
        !self.ranking.is_empty()
    }

    /// 收下已使用的記憶體；回傳看得見的內容是否改變。
    pub fn telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        batch
            .memory
            .as_ref()
            .is_some_and(|memory| self.ranking.set_memory_used(memory.used_bytes))
    }

    /// 收下一筆進階效能資料；回傳看得見的內容是否改變。
    pub fn performance(&mut self, batch: &PerformanceBatch) -> bool {
        let mut dirty = self.ranking.performance(batch);
        if let Some(detail) = &batch.memory_detail {
            let next = MemoryDetailSnapshot {
                committed_bytes: display_bytes(detail.committed_bytes),
                commit_limit_bytes: display_bytes(detail.commit_limit_bytes),
                ..MemoryDetailSnapshot::default()
            };
            if self.memory_detail.as_ref() != Some(&next) {
                self.memory_detail = Some(next);
                dirty |= self.memory_drawn.get();
            }
        }
        dirty
    }

    const fn heading(sort: SortBy) -> &'static str {
        match sort {
            SortBy::Cpu => "最耗處理器",
            SortBy::Memory => "最耗記憶體",
        }
    }

    /// 1×2 一行放得下的標題。
    const fn brief_heading(sort: SortBy) -> &'static str {
        match sort {
            SortBy::Cpu => "處理器",
            SortBy::Memory => "記憶體",
        }
    }

    const fn other(sort: SortBy) -> SortBy {
        match sort {
            SortBy::Cpu => SortBy::Memory,
            SortBy::Memory => SortBy::Cpu,
        }
    }

    /// 前 `count` 名的比例橫條。
    fn bar_rows(&self, sort: SortBy, entries: &[ProcessSample], count: usize) -> Vec<UiNode> {
        entries
            .iter()
            .take(count)
            .map(|entry| {
                meter(
                    &entry.name,
                    value_text(sort, entry),
                    self.ranking.bar_ratio(sort, entry),
                    load_color(sort, entry, SemanticColor::Accent),
                    LABEL_SIZE,
                )
            })
            .collect()
    }

    /// 全系統的合計：處理序、執行緒與已配置的記憶體。
    fn totals(&self, pair: bool, threads: bool) -> Vec<Fact> {
        self.memory_drawn.set(true);
        let mut facts: Vec<Fact> = Vec::with_capacity(3);
        facts.extend(self.ranking.process_count().map(|count| ("處理序", count)));
        if threads {
            facts.extend(self.ranking.counts().map(|(_, count)| ("執行緒", count)));
        }
        facts.extend(self.memory_detail.as_ref().map(|m| {
            let value = if pair {
                format_pair(m.committed_bytes, m.commit_limit_bytes)
            } else {
                format_bytes(m.committed_bytes)
            };
            (COMMITTED, value)
        }));
        facts
    }

    /// 產生版面。
    #[must_use]
    pub fn render(&self, size: WidgetSize, waiting: &str) -> UiNode {
        self.ranking.begin_frame();
        self.memory_drawn.set(false);
        let sort = self.sort_by;
        let count = match size {
            WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => 2,
            WidgetSize::Small2x2 => 3,
            WidgetSize::Medium4x2 => 6,
            WidgetSize::Tall2x4 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => MAX_ENTRIES,
        };
        let entries = self.ranking.top(sort, count);
        let Some((leader, rest)) = entries.split_first() else {
            // 6×4 同時列出兩份排行：其中一份先到就先顯示
            if size == WidgetSize::XLarge6x4 && !self.ranking.is_empty() {
                return self.render_wide(waiting);
            }
            let heading = if size == WidgetSize::Narrow1x2 {
                Self::brief_heading(sort)
            } else {
                Self::heading(sort)
            };
            return empty_card(size, heading, "processes", waiting);
        };
        match (size, self.style) {
            (WidgetSize::Narrow1x2, _) => self.render_narrow(entries),
            (WidgetSize::Short2x1, _) => self.render_short(entries),
            (WidgetSize::Tall2x4, _) => self.render_tall(entries),
            (WidgetSize::Small2x2, Style::List) => {
                let mut children = vec![
                    title(Self::heading(sort)),
                    text(leader.name.clone(), 15.0, 600, SemanticColor::Primary),
                    hero_value(sort, leader, 30.0),
                    UiNode::Spacer,
                ];
                children.extend(rest.iter().map(|e| list_row(sort, e, LABEL_SIZE, false)));
                card(1.0, children)
            }
            (WidgetSize::Small2x2, Style::Bars) => {
                let mut children = vec![title(Self::heading(sort)), UiNode::Spacer];
                children.extend(self.bar_rows(sort, entries, 3));
                card(3.0, children)
            }
            (WidgetSize::Medium4x2, Style::List) => {
                let mut left = vec![
                    title(Self::heading(sort)),
                    row(5.0, name_parts(leader, 15.0, 600)),
                    hero_value(sort, leader, 34.0),
                    UiNode::Spacer,
                ];
                left.extend(
                    self.ranking
                        .process_count()
                        .map(|count| note(format!("{count} 個處理序"))),
                );
                let mut right =
                    spread(rest.iter().map(|e| list_row(sort, e, 12.5, true)).collect());
                if rest.len() < 5 {
                    right.push(UiNode::Spacer);
                }
                split_card(
                    18.0,
                    vec![fixed_column(122.0, 2.0, left), flex_column(2.0, right)],
                )
            }
            (WidgetSize::Medium4x2, Style::Bars) => {
                let mut rows = self.bar_rows(sort, entries, 6);
                let right = rows.split_off(rows.len().min(3));
                let mut columns = vec![flex_column(2.0, spread(rows))];
                if !right.is_empty() {
                    columns.push(flex_column(2.0, spread(right)));
                }
                card(6.0, vec![title(Self::heading(sort)), row(20.0, columns)])
            }
            (WidgetSize::Large4x4, Style::List) => self.large_list(sort),
            (WidgetSize::Large4x4, Style::Bars) => self.large_bars(waiting),
            (WidgetSize::XLarge6x4, _) => self.render_wide(waiting),
        }
    }

    /// 直條放排序依據與前兩名：名稱與數值，橫條風格再加上比例。
    fn render_narrow(&self, entries: &[ProcessSample]) -> UiNode {
        let sort = self.sort_by;
        // 「1,023 MB」等級的容量在 52 DIP 裡只放得下較小的字
        let size = if sort == SortBy::Cpu { 17.0 } else { 13.0 };
        let mut children = Vec::with_capacity(5);
        children.push(centered(
            Self::brief_heading(sort),
            LABEL_SIZE,
            600,
            SemanticColor::Secondary,
        ));
        for entry in entries {
            children.push(UiNode::Spacer);
            let mut block = vec![
                centered(&entry.name, LABEL_SIZE, 400, SemanticColor::Secondary),
                centered(
                    value_text(sort, entry),
                    size,
                    600,
                    load_color(sort, entry, SemanticColor::Primary),
                ),
            ];
            if self.style == Style::Bars {
                block.push(bar(
                    self.ranking.bar_ratio(sort, entry),
                    load_color(sort, entry, SemanticColor::Accent),
                ));
            }
            children.push(stack(1.0, block));
        }
        slim_card(2.0, children)
    }

    /// 橫條放標題與前兩名，一名一行。
    fn render_short(&self, entries: &[ProcessSample]) -> UiNode {
        let sort = self.sort_by;
        let rows = entries.iter().map(|entry| {
            if self.style == Style::List {
                return list_row(sort, entry, LABEL_SIZE, false);
            }
            crate::shared::line_meter(
                name_text(entry, LABEL_SIZE, 400),
                value_text(sort, entry),
                self.ranking.bar_ratio(sort, entry),
                load_color(sort, entry, SemanticColor::Accent),
                (46.0, 46.0),
            )
        });
        let mut children = vec![title(Self::heading(sort))];
        children.extend(rows);
        slim_card(0.0, children)
    }

    /// 2×4：整份排行與全系統合計；清單風格再列出另一種排行的前兩名。
    fn render_tall(&self, entries: &[ProcessSample]) -> UiNode {
        let sort = self.sort_by;
        let mut children = vec![title(Self::heading(sort))];
        if self.style == Style::List {
            children.extend(entries.iter().map(|e| list_row(sort, e, LABEL_SIZE, false)));
        } else {
            children.extend(self.bar_rows(sort, entries, 7));
        }
        let gap = if self.style == Style::List { 2.0 } else { 1.0 };
        let mut blocks = vec![stack(gap, children)];
        if self.style == Style::List {
            let other = Self::other(sort);
            blocks.extend(
                self.ranking
                    .block(other, Self::heading(other), 2, Shape::Names),
            );
        }
        // 橫條一名兩行：合計只留處理序與已配置
        let mut totals = self.totals(false, self.style == Style::List);
        for fact in &mut totals {
            if fact.0 == COMMITTED {
                fact.0 = "已配置";
            }
        }
        if !totals.is_empty() {
            blocks.push(stack(2.0, fact_rows(totals)));
        }
        section_card(blocks)
    }

    /// 4×4 清單：前 8 名同時列出處理器與記憶體，下方是另一種排行的前三名與全系統合計。
    fn large_list(&self, sort: SortBy) -> UiNode {
        const COLUMNS: [&str; 2] = ["處理器", "記憶體"];
        let other = Self::other(sort);
        let mut blocks = Vec::with_capacity(3);
        blocks.extend(self.ranking.spaced_block(
            sort,
            Self::heading(sort),
            MAX_ENTRIES,
            Shape::Table(COLUMNS),
            2.0,
        ));
        blocks.extend(
            self.ranking
                .block(other, Self::heading(other), 3, Shape::Counted),
        );
        let totals = self.totals(false, true);
        if !totals.is_empty() {
            blocks.push(fact_tiles(totals, 3));
        }
        section_card(blocks)
    }

    /// 兩份排行都列出時的先後：設定的排序依據在前。
    const fn order(&self) -> [SortBy; 2] {
        match self.sort_by {
            SortBy::Cpu => [SortBy::Cpu, SortBy::Memory],
            SortBy::Memory => [SortBy::Memory, SortBy::Cpu],
        }
    }

    /// 4×4 橫條：兩種排行各六名，最下為全系統合計。
    fn large_bars(&self, waiting: &str) -> UiNode {
        let mut blocks: Vec<UiNode> = self
            .order()
            .into_iter()
            .map(|sort| self.list_or_waiting(sort, (6, 2.0), Shape::Bars(110.0), waiting))
            .collect();
        blocks.extend(self.footer());
        section_card(blocks)
    }

    fn footer(&self) -> Option<UiNode> {
        self.ranking.counts().map(|(processes, threads)| {
            caption(format!("{processes} 個處理序 · {threads} 個執行緒"))
        })
    }

    /// 一份排行；還沒有資料時以一行說明代替。
    fn list_or_waiting(
        &self,
        sort: SortBy,
        (count, gap): (usize, f32),
        shape: Shape,
        waiting: &str,
    ) -> UiNode {
        let heading = Self::heading(sort);
        self.ranking
            .spaced_block(sort, heading, count, shape, gap)
            .unwrap_or_else(|| stack(4.0, vec![crate::shared::section(heading), note(waiting)]))
    }

    /// 6×4：兩份排行並列，下方是全系統合計。
    fn render_wide(&self, waiting: &str) -> UiNode {
        let shape = match self.style {
            Style::List => Shape::Mini,
            Style::Bars => Shape::Bars(84.0),
        };
        let gap = if self.style == Style::List {
            12.0
        } else {
            10.0
        };
        let list = |sort| {
            self.list_or_waiting(sort, (MAX_ENTRIES, gap), shape, waiting)
                .with_flex_share(1.0)
        };
        let [first, second] = self.order().map(list);
        let lists = row(16.0, vec![first, UiNode::v_divider(), second]);
        let mut blocks = vec![lists];
        let mut totals = self.totals(true, true);
        let commit = self
            .memory_detail
            .as_ref()
            .filter(|_| self.style == Style::Bars);
        if let Some(m) = commit {
            // 橫條風格把已配置的記憶體畫成一條，名稱與數值就在橫條上方
            totals.retain(|(label, _)| *label != COMMITTED);
            let ratio = ratio_of(m.committed_bytes, m.commit_limit_bytes);
            let color = if ratio >= 0.9 {
                SemanticColor::Danger
            } else {
                SemanticColor::Accent
            };
            let value = format_pair(m.committed_bytes, m.commit_limit_bytes);
            let mut bottom = Vec::with_capacity(2);
            if !totals.is_empty() {
                bottom.push(fact_tiles(totals, 2).with_flex_share(1.0));
            }
            bottom.push(meter(COMMITTED, value, ratio, color, LABEL_SIZE).with_flex_share(1.0));
            // 與上方兩份排行的欄寬對齊
            blocks.push(row(33.0, bottom));
        } else if !totals.is_empty() {
            blocks.push(fact_tiles(totals, 3));
        }
        section_card(blocks)
    }
}
