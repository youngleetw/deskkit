//! 各模式共用的程式排行：總覽、處理器與記憶體的大卡片，以及程式排行模式本身。
//!
//! 同名處理序由宿主合併。只有畫面上看得到的名次與欄位改變時才要求重繪。

use std::cell::Cell;

use deskkit_sdk::{PerformanceBatch, ProcessSample, SemanticColor, UNKNOWN_PCT, UiNode, known_pct};

use crate::shared::{
    LABEL_SIZE, display_bytes, format_bytes, line_meter, number, right_number, row, section, stack,
};

/// 處理器用量的警示起點（%）。
const CPU_WARNING_PCT: f32 = 50.0;
const CPU_DANGER_PCT: f32 = 80.0;
/// 宿主一份排行最多送來的名次數。
pub const MAX_ENTRIES: usize = 8;
/// 橫條與表格裡數值欄的寬度 (DIP)：容得下「1,023 MB」等級的容量。
const VALUE_WIDTH: f32 = 50.0;

/// 排行依據。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    /// 處理器使用率
    Cpu,
    /// 記憶體用量
    Memory,
}

/// 清單每一列的樣子。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shape {
    /// 名稱與數值
    Names,
    /// 名稱、同名處理序數量與數值
    Counted,
    /// 名稱（指定欄寬）、比例橫條與數值
    Bars(f32),
    /// 名稱、處理器與記憶體兩欄數值；字串為兩欄的標題
    Table([&'static str; 2]),
}

/// 目前畫面上用到的範圍。
#[derive(Debug, Clone, Copy)]
struct Drawn {
    cpu: usize,
    memory: usize,
    /// 每一列同時寫出處理器與記憶體
    both: bool,
    counts: bool,
}

/// 最耗處理器與最耗記憶體的程式。
#[derive(Debug)]
pub struct Ranking {
    cpu: Vec<ProcessSample>,
    memory: Vec<ProcessSample>,
    processes: u32,
    threads: u32,
    drawn: Cell<Drawn>,
}

impl Default for Ranking {
    fn default() -> Self {
        Self {
            cpu: Vec::new(),
            memory: Vec::new(),
            processes: 0,
            threads: 0,
            drawn: Cell::new(Drawn {
                cpu: MAX_ENTRIES,
                memory: MAX_ENTRIES,
                both: true,
                counts: true,
            }),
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
#[must_use]
pub fn group_thousands(value: u32) -> String {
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

/// 依排行依據顯示的數值。
#[must_use]
pub fn value_text(sort: SortBy, entry: &ProcessSample) -> String {
    match sort {
        SortBy::Cpu => format_cpu(entry.cpu_pct),
        SortBy::Memory => format_bytes(entry.memory_bytes),
    }
}

/// 「--」在內建字型裡特別窄，換成等寬字型會放不下：預留最寬的寬度。
#[must_use]
pub fn fit_missing(node: UiNode, value: &str, size: f32) -> UiNode {
    if value == "--" {
        node.with_width((size * 0.95).ceil())
    } else {
        node
    }
}

/// 處理器用量偏高時的提醒色，其餘為 `normal`。
#[must_use]
pub fn load_color(sort: SortBy, entry: &ProcessSample, normal: SemanticColor) -> SemanticColor {
    match sort {
        SortBy::Cpu if entry.cpu_pct >= CPU_DANGER_PCT => SemanticColor::Danger,
        SortBy::Cpu if entry.cpu_pct >= CPU_WARNING_PCT => SemanticColor::Warning,
        _ => normal,
    }
}

/// 名稱；太長時省略。
#[must_use]
pub fn name_text(entry: &ProcessSample, size: f32, weight: u16) -> UiNode {
    UiNode::Text {
        content: entry.name.clone(),
        size,
        weight,
        color: SemanticColor::Primary,
        tabular_nums: false,
        ellipsis: true,
    }
}

/// 名稱與同名處理序數量（`chrome ×23`）；只有一個時只寫名稱。
#[must_use]
pub fn name_parts(entry: &ProcessSample, size: f32, weight: u16) -> Vec<UiNode> {
    let mut parts = vec![name_text(entry, size, weight)];
    if entry.instances > 1 {
        let count = number(
            format!("×{}", entry.instances),
            LABEL_SIZE,
            400,
            SemanticColor::Tertiary,
        );
        // 三位數不設寬度會被很長的名稱擠掉 1 DIP
        parts.push(if entry.instances >= 100 {
            count.with_width(30.0)
        } else {
            count
        });
    }
    parts
}

/// 清單的一列：名稱在左、數值在右。
#[must_use]
pub fn list_row(sort: SortBy, entry: &ProcessSample, size: f32, show_instances: bool) -> UiNode {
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

/// 橫條的長度：處理器以 100% 為全長，記憶體沒有上限而以第一名為全長。
#[must_use]
pub fn bar_ratio(sort: SortBy, entries: &[ProcessSample], entry: &ProcessSample) -> f32 {
    match sort {
        SortBy::Cpu => entry.cpu_pct.max(0.0) / 100.0,
        SortBy::Memory => {
            let full = entries.first().map_or(0, |e| e.memory_bytes);
            crate::shared::ratio_of(entry.memory_bytes, full)
        }
    }
}

fn table_row(sort: SortBy, entry: &ProcessSample) -> UiNode {
    let cell = |column: SortBy| {
        let value = value_text(column, entry);
        let color = if column == sort {
            load_color(column, entry, SemanticColor::Primary)
        } else {
            SemanticColor::Tertiary
        };
        // 排序依據的那一欄加粗，另一欄只作參考
        let weight = if column == sort { 600 } else { 400 };
        right_number(
            fit_missing(
                number(value.as_str(), LABEL_SIZE, weight, color),
                &value,
                LABEL_SIZE,
            ),
            VALUE_WIDTH,
        )
    };
    let mut children = name_parts(entry, LABEL_SIZE, 400);
    children.push(UiNode::Spacer);
    children.push(cell(SortBy::Cpu));
    children.push(cell(SortBy::Memory));
    row(6.0, children)
}

impl Ranking {
    /// 捨棄舊讀數。
    pub fn clear(&mut self) {
        self.cpu.clear();
        self.memory.clear();
        self.processes = 0;
        self.threads = 0;
    }

    /// 兩份排行是否都還沒有資料。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cpu.is_empty() && self.memory.is_empty()
    }

    /// 開始產生新版面：之後取用哪些名次就記下哪些。
    pub fn begin_frame(&self) {
        self.drawn.set(Drawn {
            cpu: 0,
            memory: 0,
            both: false,
            counts: false,
        });
    }

    /// 收下一筆進階效能資料；回傳看得見的內容是否改變。
    pub fn performance(&mut self, batch: &PerformanceBatch) -> bool {
        let Some(snapshot) = &batch.processes else {
            return false;
        };
        let drawn = self.drawn.get();
        let differs = |old: &[ProcessSample], new: &[ProcessSample], sort, count: usize| {
            let (old, new) = (&old[..old.len().min(count)], &new[..new.len().min(count)]);
            old.len() != new.len()
                || old.iter().zip(new).any(|(a, b)| {
                    a.name != b.name
                        || a.instances != b.instances
                        || ((drawn.both || sort == SortBy::Cpu)
                            && a.cpu_pct.to_bits() != b.cpu_pct.to_bits())
                        || ((drawn.both || sort == SortBy::Memory)
                            && a.memory_bytes != b.memory_bytes)
                })
        };
        let knew_cpu = self.knows_cpu();
        let mut dirty = false;
        // 剛啟動還沒有前次基線時處理器榜單為空：保留前一份，不閃成空白
        let cpu = visible_entries(&snapshot.top_cpu);
        if !cpu.is_empty() {
            dirty |= differs(&self.cpu, &cpu, SortBy::Cpu, drawn.cpu);
            self.cpu = cpu;
            // 用量由不知道變為知道時，排行與欄位才出現
            dirty |= knew_cpu != self.knows_cpu();
        }
        let memory = visible_entries(&snapshot.top_memory);
        dirty |= differs(&self.memory, &memory, SortBy::Memory, drawn.memory);
        self.memory = memory;
        let counts = (snapshot.process_count, snapshot.thread_count);
        dirty |= drawn.counts && counts != (self.processes, self.threads);
        (self.processes, self.threads) = counts;
        dirty
    }

    /// 前 `count` 名。
    #[must_use]
    pub fn top(&self, sort: SortBy, count: usize) -> &[ProcessSample] {
        let mut drawn = self.drawn.get();
        let (entries, shown) = match sort {
            SortBy::Cpu => (&self.cpu, &mut drawn.cpu),
            SortBy::Memory => (&self.memory, &mut drawn.memory),
        };
        *shown = count.max(*shown);
        self.drawn.set(drawn);
        &entries[..entries.len().min(count)]
    }

    /// 處理序與執行緒總數；還不知道時為 `None`。
    #[must_use]
    pub fn counts(&self) -> Option<(String, String)> {
        self.drawn.set(Drawn {
            counts: true,
            ..self.drawn.get()
        });
        (self.processes > 0).then(|| {
            (
                group_thousands(self.processes),
                group_thousands(self.threads),
            )
        })
    }

    /// 前 `count` 名，一名一列。
    #[must_use]
    pub fn rows(&self, sort: SortBy, count: usize, shape: Shape) -> Vec<UiNode> {
        if matches!(shape, Shape::Table(_)) {
            self.drawn.set(Drawn {
                both: true,
                ..self.drawn.get()
            });
        }
        let entries = self.top(sort, count);
        entries
            .iter()
            .map(|entry| match shape {
                Shape::Names => list_row(sort, entry, LABEL_SIZE, false),
                Shape::Counted => list_row(sort, entry, LABEL_SIZE, true),
                Shape::Bars(width) => line_meter(
                    name_text(entry, LABEL_SIZE, 400),
                    value_text(sort, entry),
                    bar_ratio(sort, entries, entry),
                    load_color(sort, entry, SemanticColor::Accent),
                    (width, VALUE_WIDTH),
                ),
                Shape::Table(_) => table_row(sort, entry),
            })
            .collect()
    }

    /// 是否知道各程式的處理器用量；剛啟動與讀不到計數器時都不知道。
    #[must_use]
    pub fn knows_cpu(&self) -> bool {
        self.cpu.iter().any(|e| known_pct(e.cpu_pct).is_some())
    }

    /// 有標題的一份排行；還沒有資料時整個區塊不出現，也不列出一整欄「--」。
    #[must_use]
    pub fn block(&self, sort: SortBy, heading: &str, count: usize, shape: Shape) -> Option<UiNode> {
        if sort == SortBy::Cpu && !self.knows_cpu() {
            // 仍記下需要這份排行：讀到用量時才會重繪
            let _ = self.top(sort, count);
            return None;
        }
        self.spaced_block(sort, heading, count, shape, 2.0)
    }

    /// 與 [`Self::block`] 相同，另外指定列距 (DIP)。
    #[must_use]
    pub fn spaced_block(
        &self,
        sort: SortBy,
        heading: &str,
        count: usize,
        shape: Shape,
        gap: f32,
    ) -> Option<UiNode> {
        let rows = self.rows(sort, count, shape);
        if rows.is_empty() {
            return None;
        }
        let head = match shape {
            Shape::Table(names) => {
                let label = |name: &str, column| {
                    let color = if column == sort {
                        SemanticColor::Secondary
                    } else {
                        SemanticColor::Tertiary
                    };
                    right_number(number(name, LABEL_SIZE, 400, color), VALUE_WIDTH)
                };
                row(
                    6.0,
                    vec![
                        section(heading),
                        UiNode::Spacer,
                        label(names[0], SortBy::Cpu),
                        label(names[1], SortBy::Memory),
                    ],
                )
            }
            _ => section(heading),
        };
        let mut children = Vec::with_capacity(rows.len() + 1);
        children.push(head);
        children.extend(rows);
        Some(stack(gap, children))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_sdk::ProcessSnapshot;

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

    /// 只有列出來的名次與欄位改變時才重繪。
    #[test]
    fn hidden_places_do_not_ask_for_a_redraw() {
        let batch = |second_mb: u64, third_pct: f32| {
            let entry = |name: &str, cpu_pct, mb: u64| ProcessSample {
                name: name.to_string(),
                instances: 1,
                cpu_pct,
                memory_bytes: mb * 1024 * 1024,
            };
            PerformanceBatch {
                processes: Some(ProcessSnapshot {
                    top_cpu: vec![
                        entry("a", 40.0, 10),
                        entry("b", 20.0, second_mb),
                        entry("c", third_pct, 10),
                    ],
                    process_count: 3,
                    ..ProcessSnapshot::default()
                }),
                ..PerformanceBatch::default()
            }
        };
        let mut ranking = Ranking::default();
        assert!(ranking.performance(&batch(10, 5.0)));
        ranking.begin_frame();
        assert_eq!(ranking.rows(SortBy::Cpu, 2, Shape::Names).len(), 2);
        assert!(
            !ranking.performance(&batch(500, 6.0)),
            "第三名與記憶體都沒列出"
        );
        let _ = ranking.rows(SortBy::Cpu, 2, Shape::Table(["", ""]));
        assert!(ranking.performance(&batch(900, 6.0)));
        ranking.begin_frame();
        assert!(!ranking.performance(&batch(900, 60.0)));
    }
}
