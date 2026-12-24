//! 處理序排行：最耗處理器或記憶體的應用程式（同名處理序由宿主合併）。

use std::cell::Cell;

use deskkit_sdk::{
    MemoryDetailSnapshot, PerformanceBatch, ProcessSample, SemanticColor, UNKNOWN_PCT, UiNode,
    WidgetSize, known_pct,
};

use crate::shared::{
    Blank, LABEL_SIZE, caption, card, display_bytes, empty_card, fixed_column, flex_column,
    format_bytes, format_pair, hero, meter, number, row, split_card, spread, stack, text, title,
};

/// 處理器用量的警示起點（%）。
const CPU_WARNING_PCT: f32 = 50.0;
const CPU_DANGER_PCT: f32 = 80.0;
/// 最大的版面一份排行列出的名次數。
const MAX_ENTRIES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortBy {
    Cpu,
    Memory,
}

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
    top_cpu: Vec<ProcessSample>,
    top_memory: Vec<ProcessSample>,
    process_count: u32,
    thread_count: u32,
    memory_detail: Option<MemoryDetailSnapshot>,
    /// 上一次繪製的尺寸：看不見的排行與頁尾改變時不重繪
    drawn: Cell<Option<WidgetSize>>,
}

impl Default for Processes {
    fn default() -> Self {
        Self {
            sort_by: SortBy::Cpu,
            style: Style::List,
            top_cpu: Vec::new(),
            top_memory: Vec::new(),
            process_count: 0,
            thread_count: 0,
            memory_detail: None,
            drawn: Cell::new(None),
        }
    }
}

/// 收斂到畫面顯示的精細度，並只留下列得出來的名次。
fn visible_entries(entries: &[ProcessSample]) -> Vec<ProcessSample> {
    entries
        .iter()
        .take(MAX_ENTRIES)
        .map(|e| ProcessSample {
            cpu_pct: match known_pct(e.cpu_pct) {
                Some(pct) if pct >= 9.95 => pct.round(),
                Some(pct) => (pct * 10.0).round() / 10.0,
                None => UNKNOWN_PCT,
            },
            memory_bytes: display_bytes(e.memory_bytes),
            ..e.clone()
        })
        .collect()
}

/// 處理器佔用；還無法計算時為「--」。低於 10% 保留一位小數；極低時寫「<0.1%」，不寫成像是閒置的 0.0%。
fn format_cpu(pct: f32) -> String {
    if known_pct(pct).is_none() {
        "--".to_string()
    } else if pct < 0.05 {
        "<0.1%".to_string()
    } else if pct >= 9.95 {
        format!("{pct:.0}%")
    } else {
        format!("{pct:.1}%")
    }
}

/// 整數加上千分位分隔符（`1931` → `1,931`）。
fn group_thousands(value: u32) -> String {
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn value_text(sort: SortBy, entry: &ProcessSample) -> String {
    match sort {
        SortBy::Cpu => format_cpu(entry.cpu_pct),
        SortBy::Memory => format_bytes(entry.memory_bytes),
    }
}

/// 「--」在內建字型裡特別窄，換成等寬字型會放不下：預留最寬的寬度。
fn fit_missing(node: UiNode, value: &str, size: f32) -> UiNode {
    if value == "--" {
        node.with_width((size * 0.95).ceil())
    } else {
        node
    }
}

fn load_color(sort: SortBy, entry: &ProcessSample, normal: SemanticColor) -> SemanticColor {
    match sort {
        SortBy::Cpu if entry.cpu_pct >= CPU_DANGER_PCT => SemanticColor::Danger,
        SortBy::Cpu if entry.cpu_pct >= CPU_WARNING_PCT => SemanticColor::Warning,
        _ => normal,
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

/// 名稱與同名處理序數量（`chrome ×23`）；只有一個時只寫名稱。
fn name_parts(entry: &ProcessSample, size: f32, weight: u16) -> Vec<UiNode> {
    let mut parts = vec![UiNode::Text {
        content: entry.name.clone(),
        size,
        weight,
        color: SemanticColor::Primary,
        tabular_nums: false,
        ellipsis: true,
    }];
    if entry.instances > 1 {
        parts.push(number(
            format!("×{}", entry.instances),
            LABEL_SIZE,
            400,
            SemanticColor::Tertiary,
        ));
    }
    parts
}

fn list_row(sort: SortBy, entry: &ProcessSample, size: f32, show_instances: bool) -> UiNode {
    let mut children = name_parts(entry, size, 400);
    if !show_instances {
        children.truncate(1);
    }
    children.push(UiNode::Spacer);
    let value = value_text(sort, entry);
    children.push(fit_missing(
        number(value.as_str(), size, 500, SemanticColor::Secondary),
        &value,
        size,
    ));
    row(6.0, children)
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
        self.top_cpu.clear();
        self.top_memory.clear();
        self.process_count = 0;
        self.thread_count = 0;
        self.memory_detail = None;
    }

    /// 是否已有可顯示的讀數。
    #[must_use]
    pub fn has_data(&self) -> bool {
        !self.top_cpu.is_empty() || !self.top_memory.is_empty()
    }

    /// 收下一筆進階效能資料；回傳看得見的內容是否改變。
    pub fn performance(&mut self, batch: &PerformanceBatch) -> bool {
        let size = self.drawn.get();
        let both = size.is_none_or(|s| s == WidgetSize::XLarge6x4);
        let footer = both || size == Some(WidgetSize::Large4x4);
        let shows = |sort| both || self.sort_by == sort;
        let (shows_cpu, shows_memory) = (shows(SortBy::Cpu), shows(SortBy::Memory));
        let mut dirty = false;
        if let Some(processes) = &batch.processes {
            // 剛啟動還沒有前次基線時處理器榜單為空：保留前一份，不閃成空白
            let cpu = visible_entries(&processes.top_cpu);
            if !cpu.is_empty() && cpu != self.top_cpu {
                self.top_cpu = cpu;
                dirty |= shows_cpu;
            }
            let memory = visible_entries(&processes.top_memory);
            if memory != self.top_memory {
                self.top_memory = memory;
                dirty |= shows_memory;
            }
            let counts = (processes.process_count, processes.thread_count);
            if counts != (self.process_count, self.thread_count) {
                (self.process_count, self.thread_count) = counts;
                dirty |= footer && shows_cpu;
            }
        }
        if let Some(detail) = &batch.memory_detail {
            let next = MemoryDetailSnapshot {
                committed_bytes: display_bytes(detail.committed_bytes),
                commit_limit_bytes: display_bytes(detail.commit_limit_bytes),
                ..MemoryDetailSnapshot::default()
            };
            if self.memory_detail.as_ref() != Some(&next) {
                self.memory_detail = Some(next);
                dirty |= footer && shows_memory;
            }
        }
        dirty
    }

    /// 排行項目。
    fn entries(&self, sort: SortBy) -> &[ProcessSample] {
        match sort {
            SortBy::Cpu => &self.top_cpu,
            SortBy::Memory => &self.top_memory,
        }
    }

    const fn heading(sort: SortBy) -> &'static str {
        match sort {
            SortBy::Cpu => "最耗處理器",
            SortBy::Memory => "最耗記憶體",
        }
    }

    /// 前 `count` 名的比例橫條：處理器以 100% 為全長，記憶體沒有上限而以第一名為全長。
    fn bar_rows(sort: SortBy, entries: &[ProcessSample], count: usize) -> Vec<UiNode> {
        #[allow(clippy::cast_precision_loss)]
        let magnitude = |e: &ProcessSample| match sort {
            SortBy::Cpu => f64::from(e.cpu_pct.max(0.0)),
            SortBy::Memory => e.memory_bytes as f64,
        };
        let full = match sort {
            SortBy::Cpu => 100.0,
            SortBy::Memory => entries.first().map_or(1.0, |e| magnitude(e).max(1.0)),
        };
        entries
            .iter()
            .take(count)
            .map(|entry| {
                #[allow(clippy::cast_possible_truncation)]
                let ratio = (magnitude(entry) / full) as f32;
                meter(
                    &entry.name,
                    value_text(sort, entry),
                    ratio,
                    load_color(sort, entry, SemanticColor::Accent),
                    LABEL_SIZE,
                )
            })
            .collect()
    }

    /// 頁尾：處理器排行附處理序與執行緒數，記憶體排行附已配置量。
    fn footer(&self, sort: SortBy) -> Option<UiNode> {
        match sort {
            SortBy::Cpu => (self.process_count > 0).then(|| {
                format!(
                    "{} 個處理序 · {} 個執行緒",
                    group_thousands(self.process_count),
                    group_thousands(self.thread_count)
                )
            }),
            SortBy::Memory => self.memory_detail.as_ref().map(|m| {
                format!(
                    "已配置 {}",
                    format_pair(m.committed_bytes, m.commit_limit_bytes)
                )
            }),
        }
        .map(caption)
    }

    /// 產生版面。
    #[must_use]
    pub fn render(&self, size: WidgetSize, waiting: &str) -> UiNode {
        self.drawn.set(Some(size));
        let sort = self.sort_by;
        let entries = self.entries(sort);
        let Some((leader, rest)) = entries.split_first() else {
            // 6×4 同時列出兩份排行：其中一份先到就先顯示
            if size == WidgetSize::XLarge6x4
                && !(self.top_cpu.is_empty() && self.top_memory.is_empty())
            {
                return self.render_wide(waiting);
            }
            let rows = if size == WidgetSize::Medium4x2 { 4 } else { 6 };
            let blank = Blank::Tracks(&[""; 6][..rows]);
            return empty_card(size, Self::heading(sort), waiting, blank);
        };
        match (size, self.style) {
            (
                WidgetSize::Small2x2
                | WidgetSize::Narrow1x2
                | WidgetSize::Short2x1
                | WidgetSize::Tall2x4,
                Style::List,
            ) => {
                let mut children = vec![
                    title(Self::heading(sort)),
                    text(leader.name.clone(), 15.0, 600, SemanticColor::Primary),
                    hero_value(sort, leader, 30.0),
                    UiNode::Spacer,
                ];
                children.extend(
                    rest.iter()
                        .take(2)
                        .map(|e| list_row(sort, e, LABEL_SIZE, false)),
                );
                card(1.0, children)
            }
            (
                WidgetSize::Small2x2
                | WidgetSize::Narrow1x2
                | WidgetSize::Short2x1
                | WidgetSize::Tall2x4,
                Style::Bars,
            ) => {
                let mut children = vec![title(Self::heading(sort)), UiNode::Spacer];
                children.extend(Self::bar_rows(sort, entries, 3));
                card(3.0, children)
            }
            (WidgetSize::Medium4x2, Style::List) => {
                let left = vec![
                    title(Self::heading(sort)),
                    UiNode::Spacer,
                    row(5.0, name_parts(leader, 15.0, 600)),
                    hero_value(sort, leader, 36.0),
                ];
                let mut right = spread(
                    rest.iter()
                        .take(5)
                        .map(|e| list_row(sort, e, 12.5, true))
                        .collect(),
                );
                if rest.len() < 5 {
                    right.push(UiNode::Spacer);
                }
                split_card(
                    18.0,
                    vec![fixed_column(122.0, 2.0, left), flex_column(2.0, right)],
                )
            }
            (WidgetSize::Medium4x2, Style::Bars) => {
                let mut rows = Self::bar_rows(sort, entries, 6);
                let right = rows.split_off(rows.len().min(3));
                let mut columns = vec![flex_column(2.0, spread(rows))];
                if !right.is_empty() {
                    columns.push(flex_column(2.0, spread(right)));
                }
                card(6.0, vec![title(Self::heading(sort)), row(20.0, columns)])
            }
            (WidgetSize::Large4x4, _) => {
                let children = self.ranking(sort, entries, waiting);
                card(10.0, children)
            }
            (WidgetSize::XLarge6x4, _) => self.render_wide(waiting),
        }
    }

    /// 大尺寸的一份完整排行：第一名在上，其後為清單（或比例橫條），最下為頁尾。
    fn ranking(&self, sort: SortBy, entries: &[ProcessSample], waiting: &str) -> Vec<UiNode> {
        let Some((leader, rest)) = entries.split_first() else {
            return vec![
                title(Self::heading(sort)),
                UiNode::Spacer,
                text(
                    format!("[center]{waiting}"),
                    13.0,
                    400,
                    SemanticColor::Secondary,
                ),
                UiNode::Spacer,
            ];
        };
        let mut children = Vec::with_capacity(8);
        let (rows, full) = if self.style == Style::Bars {
            children.push(title(Self::heading(sort)));
            (Self::bar_rows(sort, entries, 6), 6)
        } else {
            children.push(row(
                10.0,
                vec![
                    flex_column(
                        2.0,
                        vec![
                            title(Self::heading(sort)),
                            row(5.0, name_parts(leader, 16.0, 600)),
                        ],
                    ),
                    hero_value(sort, leader, 34.0),
                ],
            ));
            children.push(UiNode::divider());
            let rows = rest
                .iter()
                .take(7)
                .map(|e| list_row(sort, e, 13.0, true))
                .collect();
            (rows, 7)
        };
        // 滿版時均分高度；項目不足時由上往下排，頁尾仍貼齊底部
        if rows.len() >= full {
            children.push(stack(2.0, spread(rows)));
        } else {
            children.push(stack(10.0, rows));
            children.push(UiNode::Spacer);
        }
        children.extend(self.footer(sort));
        children
    }

    fn render_wide(&self, waiting: &str) -> UiNode {
        let column =
            |sort: SortBy| flex_column(10.0, self.ranking(sort, self.entries(sort), waiting));
        split_card(
            18.0,
            vec![
                column(SortBy::Cpu),
                UiNode::v_divider(),
                column(SortBy::Memory),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiny_cpu_shares_are_not_shown_as_idle() {
        assert_eq!(format_cpu(0.0), "<0.1%");
        // 剛啟動還沒有基線：不寫成閒置
        assert_eq!(format_cpu(UNKNOWN_PCT), "--");
        assert_eq!(format_cpu(0.31), "0.3%");
        assert_eq!(format_cpu(9.96), "10%");
        assert_eq!(group_thousands(3140), "3,140");
        assert_eq!(group_thousands(12), "12");
    }
}
