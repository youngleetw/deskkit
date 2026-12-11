//! 官方內建小工具：處理序排行（最耗處理器或記憶體的應用程式，同名處理序已合併）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FrameContext, MemoryDetailSnapshot, PerformanceBatch, ProcessSample, SemanticColor, UiNode,
    Widget, WidgetSize,
};

/// 排行依據。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    /// 處理器使用率
    Cpu,
    /// 記憶體用量
    Memory,
}

/// 處理序排行小工具的呈現風格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RankStyle {
    /// 榜首大字加後續清單
    List,
    /// 每一列附比例橫條，長度相對於榜首
    Bars,
}

/// 處理序排行小工具實例狀態。
#[derive(Debug)]
pub struct TopProcessesWidget {
    config_memory: deskkit_sdk::ConfigMemory,
    style: RankStyle,
    top_cpu: Vec<ProcessSample>,
    top_memory: Vec<ProcessSample>,
    process_count: u32,
    thread_count: u32,
    memory_detail: Option<MemoryDetailSnapshot>,
    sort_by: SortBy,
}

/// 可被卡片動作改變的設定鍵：只在設定值與上次收到的不同時才套用（見 `deskkit_sdk::ConfigMemory`），
/// 宿主推送內容沒變的完整設定時，不把卡片上切換過的狀態改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &["sort_by"];

impl Default for TopProcessesWidget {
    fn default() -> Self {
        Self {
            config_memory: deskkit_sdk::ConfigMemory::default(),
            style: RankStyle::List,
            top_cpu: Vec::new(),
            top_memory: Vec::new(),
            process_count: 0,
            thread_count: 0,
            memory_detail: None,
            sort_by: SortBy::Cpu,
        }
    }
}

/// 將位元組數格式化為易讀的記憶體用量（二進位換算，沿用工作管理員的 MB / GB 標示）。
fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    #[allow(clippy::cast_precision_loss)]
    let value = bytes as f64;
    if value >= GIB * 10.0 {
        format!("{:.0} GB", value / GIB)
    } else if value >= GIB {
        format!("{:.1} GB", value / GIB)
    } else {
        format!("{:.0} MB", value / MIB)
    }
}

/// 將處理器佔用格式化為百分比（低於 10% 時保留一位小數）。
fn format_cpu(pct: f32) -> String {
    if pct >= 9.95 {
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

/// 焦點說明的前綴：其後接榜首名稱，說明大數字是哪一個應用程式的用量。
const LEADER_PREFIX: &str = "用量最高：";

/// 焦點大數字：數值與單位分開，單位以約 0.45 倍字級、次要色貼齊數字基線。
///
/// 橫列只能垂直置中，因此在單位上方墊一個等高的空白文字把單位往下推到基線。
fn hero_number(value: &str, size: f32, color: SemanticColor) -> UiNode {
    let number = |content: &str| UiNode::Text {
        content: content.to_string(),
        size,
        weight: 500,
        color,
        tabular_nums: true,
        ellipsis: false,
    };
    let Some((digits, unit)) = value.split_once(' ') else {
        return number(value);
    };
    UiNode::HStack {
        gap: 4.0,
        padding: 0.0,
        children: vec![
            number(digits),
            UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![
                    UiNode::Text {
                        content: String::new(),
                        size: size * 0.346,
                        weight: 400,
                        color: SemanticColor::Secondary,
                        tabular_nums: false,
                        ellipsis: false,
                    },
                    UiNode::Text {
                        content: unit.to_string(),
                        size: (size * 0.45).round(),
                        weight: 500,
                        color: SemanticColor::Secondary,
                        tabular_nums: false,
                        ellipsis: false,
                    },
                ],
            },
            UiNode::Spacer,
        ],
    }
}

impl TopProcessesWidget {
    fn apply_config(&mut self, config: &str) {
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        for line in config.lines() {
            if let Some((key, value)) = line.split_once('=') {
                let value = value.trim().trim_matches('"');
                match key.trim() {
                    "sort_by" => {
                        self.sort_by = match value {
                            "memory" => SortBy::Memory,
                            _ => SortBy::Cpu,
                        };
                    }
                    "display_style" => {
                        self.style = if value == "bars" {
                            RankStyle::Bars
                        } else {
                            RankStyle::List
                        };
                    }
                    _ => {}
                }
            }
        }
    }

    fn entries(&self, sort: SortBy) -> &[ProcessSample] {
        match sort {
            SortBy::Cpu => &self.top_cpu,
            SortBy::Memory => &self.top_memory,
        }
    }

    fn value_text(sort: SortBy, entry: &ProcessSample) -> String {
        match sort {
            SortBy::Cpu => format_cpu(entry.cpu_pct),
            SortBy::Memory => format_bytes(entry.memory_bytes),
        }
    }

    const fn title_text(sort: SortBy) -> &'static str {
        match sort {
            SortBy::Cpu => "處理器用量",
            SortBy::Memory => "記憶體用量",
        }
    }

    fn title(sort: SortBy) -> UiNode {
        UiNode::Text {
            content: Self::title_text(sort).to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 焦點區塊：榜首的數值（大字，單位以小字次要色呈現）與一行標明榜首是誰的說明。
    ///
    /// 小工具拿不到整體處理器使用率與實體記憶體總用量，因此大數字是榜首那一項的用量；
    /// 說明寫出榜首名稱（例：`用量最高：chrome`），其下的清單從第 2 名開始，同一個數字不出現兩次。
    /// `show_instances` 為真時，同名處理序數量（「×12」）以次要色緊接在名稱之後。
    fn focus_block(&self, sort: SortBy, number_size: f32, show_instances: bool) -> Vec<UiNode> {
        let leader = self.entries(sort).first();
        let value = leader.map_or_else(|| "--".to_string(), |e| Self::value_text(sort, e));
        let color = match (sort, leader) {
            (SortBy::Cpu, Some(e)) if e.cpu_pct >= 80.0 => SemanticColor::Danger,
            (SortBy::Cpu, Some(e)) if e.cpu_pct >= 50.0 => SemanticColor::Warning,
            _ => SemanticColor::Primary,
        };
        let caption = |content: String, tabular_nums: bool, ellipsis: bool| UiNode::Text {
            content,
            size: 12.0,
            weight: 400,
            color: SemanticColor::Secondary,
            tabular_nums,
            ellipsis,
        };
        let description = match leader {
            None => caption("等待資料".to_string(), false, true),
            Some(entry) => {
                let name = caption(format!("{LEADER_PREFIX}{}", entry.name), false, true);
                if show_instances && entry.instances > 1 {
                    UiNode::HStack {
                        gap: 4.0,
                        padding: 0.0,
                        children: vec![
                            name,
                            caption(format!("×{}", entry.instances), true, false),
                            UiNode::Spacer,
                        ],
                    }
                } else {
                    name
                }
            }
        };
        vec![hero_number(&value, number_size, color), description]
    }

    /// 單列排行：左側名次（次要色）與名稱（主色、一般字重）、右側數值（次要色）。
    ///
    /// 清單從第 2 名開始（第 1 名就是上方「用量最高：…」那一個），名次寫出來，
    /// 讓人一眼看出榜首不是漏掉、而是在上方。
    fn row(
        sort: SortBy,
        rank: usize,
        entry: &ProcessSample,
        size: f32,
        show_instances: bool,
    ) -> UiNode {
        let rank = UiNode::Text {
            content: rank.to_string(),
            size,
            weight: 400,
            color: SemanticColor::Secondary,
            tabular_nums: true,
            ellipsis: false,
        };
        let name = UiNode::Text {
            content: entry.name.clone(),
            size,
            weight: 400,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        };
        // 同名處理序數量（「×12」）是附註：拆成緊鄰名稱的獨立文字節點並改用次要色
        let label = if show_instances && entry.instances > 1 {
            UiNode::HStack {
                gap: 4.0,
                padding: 0.0,
                children: vec![
                    name,
                    UiNode::Text {
                        content: format!("×{}", entry.instances),
                        size,
                        weight: 400,
                        color: SemanticColor::Secondary,
                        tabular_nums: true,
                        ellipsis: false,
                    },
                ],
            }
        } else {
            name
        };
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                rank,
                label,
                UiNode::Spacer,
                UiNode::Text {
                    content: Self::value_text(sort, entry),
                    size,
                    weight: 400,
                    color: SemanticColor::Secondary,
                    tabular_nums: true,
                    ellipsis: false,
                },
            ],
        }
    }

    /// 排行清單（榜首已由焦點大數字呈現，自第 2 名起最多 `count` 列）。
    fn ranking_rows(
        &self,
        sort: SortBy,
        count: usize,
        size: f32,
        show_instances: bool,
    ) -> Vec<UiNode> {
        self.entries(sort)
            .iter()
            .enumerate()
            .skip(1)
            .take(count)
            .map(|(idx, entry)| Self::row(sort, idx + 1, entry, size, show_instances))
            .collect()
    }

    /// 比例橫條排行（前 `count` 名）。
    ///
    /// 處理器用量本身就是百分比，橫條以 100% 為全長（18% 就畫 18%，不誇大）；
    /// 記憶體沒有自然上限，橫條長度相對於榜首。
    fn bar_rows(&self, sort: SortBy, count: usize) -> Vec<UiNode> {
        let entries = self.entries(sort);
        #[allow(clippy::cast_precision_loss)]
        let magnitude = |e: &ProcessSample| match sort {
            SortBy::Cpu => f64::from(e.cpu_pct),
            SortBy::Memory => e.memory_bytes as f64,
        };
        let leader = match sort {
            SortBy::Cpu => 100.0,
            SortBy::Memory => entries.first().map_or(0.0, magnitude),
        };
        entries
            .iter()
            .take(count)
            .map(|entry| {
                #[allow(clippy::cast_possible_truncation)]
                let ratio = if leader > 0.0 {
                    (magnitude(entry) / leader).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                };
                UiNode::ProgressBar {
                    label: entry.name.clone(),
                    ratio,
                    value_text: Self::value_text(sort, entry),
                    color: match sort {
                        SortBy::Cpu if entry.cpu_pct >= 80.0 => SemanticColor::Danger,
                        SortBy::Cpu if entry.cpu_pct >= 50.0 => SemanticColor::Warning,
                        _ => SemanticColor::Accent,
                    },
                }
            })
            .collect()
    }

    /// 比例橫條風格的單欄版面：標題加前 `count` 名（尚無資料時顯示等待提示）。
    fn bars_column(&self, sort: SortBy, count: usize) -> Vec<UiNode> {
        let mut children = vec![Self::title(sort)];
        let rows = self.bar_rows(sort, count);
        if rows.is_empty() {
            children.push(UiNode::caption("等待資料", 11.0, false));
        } else {
            children.extend(rows);
        }
        children
    }

    fn count_caption(&self) -> String {
        if self.process_count == 0 {
            String::new()
        } else {
            format!(
                "{} 個處理序 · {} 個執行緒",
                group_thousands(self.process_count),
                group_thousands(self.thread_count)
            )
        }
    }

    fn commit_caption(&self) -> Option<String> {
        self.memory_detail.as_ref().map(|m| {
            format!(
                "已配置 {} / {} · 快取 {}",
                format_bytes(m.committed_bytes),
                format_bytes(m.commit_limit_bytes),
                format_bytes(m.cached_bytes)
            )
        })
    }

    fn render_small(&self) -> UiNode {
        let sort = self.sort_by;
        if self.style == RankStyle::Bars {
            return UiNode::VStack {
                gap: 4.0,
                padding: 16.0,
                children: self.bars_column(sort, 3),
            };
        }
        let mut children = vec![Self::title(sort)];
        children.extend(self.focus_block(sort, 34.0, false));
        children.extend(self.ranking_rows(sort, 2, 11.0, false));
        UiNode::VStack {
            gap: 3.0,
            padding: 16.0,
            children,
        }
    }

    fn render_medium(&self) -> UiNode {
        let sort = self.sort_by;
        if self.style == RankStyle::Bars {
            // 兩欄各 3 名：第 1–3 名在左、第 4–6 名在右
            let mut rows = self.bar_rows(sort, 6).into_iter();
            let mut left = vec![Self::title(sort)];
            left.extend(rows.by_ref().take(3));
            let mut right = vec![UiNode::caption(
                if self.process_count == 0 {
                    String::new()
                } else {
                    format!("{} 個處理序", group_thousands(self.process_count))
                },
                11.0,
                true,
            )];
            right.extend(rows);
            return UiNode::HStack {
                gap: 20.0,
                padding: 16.0,
                children: vec![
                    UiNode::VStack {
                        gap: 4.0,
                        padding: 0.0,
                        children: left,
                    },
                    UiNode::VStack {
                        gap: 4.0,
                        padding: 0.0,
                        children: right,
                    },
                ],
            };
        }
        let mut left = vec![Self::title(sort)];
        left.extend(self.focus_block(sort, 38.0, false));
        UiNode::HStack {
            gap: 16.0,
            padding: 16.0,
            children: vec![
                UiNode::VStack {
                    gap: 2.0,
                    padding: 0.0,
                    children: left,
                },
                UiNode::VStack {
                    gap: 7.0,
                    padding: 0.0,
                    children: self.ranking_rows(sort, 5, 12.0, false),
                },
            ],
        }
    }

    /// 單欄完整排行（標題、榜首焦點、自第 2 名起的 `rows` 列清單）。
    fn ranking_column(&self, sort: SortBy, rows: usize) -> Vec<UiNode> {
        if self.style == RankStyle::Bars {
            // 每列橫條 30 DIP：與標題、頁尾說明一起放進 304 DIP 的內容高度，最多 `rows` 列
            let mut children = self.bars_column(sort, rows);
            children.push(UiNode::Spacer);
            return children;
        }
        // 標題、大數字與說明緊貼成一組（包一層橫列：只佔內容高度）；
        // 這一組與清單之間用較大的欄間距隔開，說明屬於上方的大數字、不與清單第一列連成一排
        let mut focus = vec![Self::title(sort)];
        focus.extend(self.focus_block(sort, 40.0, true));
        vec![
            UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![UiNode::VStack {
                    gap: 4.0,
                    padding: 0.0,
                    children: focus,
                }],
            },
            UiNode::VStack {
                gap: 8.0,
                padding: 0.0,
                children: self.ranking_rows(sort, rows, 12.5, true),
            },
        ]
    }

    /// 大尺寸單欄內各區塊（焦點組、清單、頁尾）的間距；比例橫條風格沒有焦點組，維持緊密排列。
    fn column_gap(&self) -> f32 {
        if self.style == RankStyle::Bars {
            4.0
        } else {
            12.0
        }
    }

    fn render_large(&self) -> UiNode {
        let mut children = self.ranking_column(self.sort_by, 7);
        let footer = match self.sort_by {
            SortBy::Cpu => Some(self.count_caption()).filter(|c| !c.is_empty()),
            SortBy::Memory => self.commit_caption(),
        };
        if let Some(footer) = footer {
            children.push(UiNode::caption(footer, 11.0, true));
        }
        UiNode::VStack {
            gap: self.column_gap(),
            padding: 16.0,
            children,
        }
    }

    fn render_xlarge(&self) -> UiNode {
        let mut left = self.ranking_column(SortBy::Cpu, 7);
        let count = self.count_caption();
        if !count.is_empty() {
            left.push(UiNode::caption(count, 11.0, true));
        }
        let mut right = self.ranking_column(SortBy::Memory, 7);
        if let Some(commit) = self.commit_caption() {
            right.push(UiNode::caption(commit, 11.0, true));
        }
        UiNode::HStack {
            gap: 24.0,
            padding: 16.0,
            children: vec![
                UiNode::VStack {
                    gap: self.column_gap(),
                    padding: 0.0,
                    children: left,
                },
                UiNode::VStack {
                    gap: self.column_gap(),
                    padding: 0.0,
                    children: right,
                },
            ],
        }
    }
}

impl Widget for TopProcessesWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.top-processes"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        if action_id == "toggle_sort" {
            self.sort_by = match self.sort_by {
                SortBy::Cpu => SortBy::Memory,
                SortBy::Memory => SortBy::Cpu,
            };
            true
        } else {
            false
        }
    }

    fn on_performance(&mut self, batch: &PerformanceBatch) -> bool {
        let mut dirty = false;
        if let Some(ref processes) = batch.processes {
            // 剛啟動尚無前次基線時處理器榜單為空，此時保留前一份榜單
            if !processes.top_cpu.is_empty() && self.top_cpu != processes.top_cpu {
                self.top_cpu.clone_from(&processes.top_cpu);
                dirty = true;
            }
            if self.top_memory != processes.top_memory {
                self.top_memory.clone_from(&processes.top_memory);
                dirty = true;
            }
            if self.process_count != processes.process_count
                || self.thread_count != processes.thread_count
            {
                self.process_count = processes.process_count;
                self.thread_count = processes.thread_count;
                dirty = true;
            }
        }
        if let Some(ref detail) = batch.memory_detail {
            if self.memory_detail.as_ref() != Some(detail) {
                self.memory_detail = Some(detail.clone());
                dirty = true;
            }
        }
        dirty
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => self.render_medium(),
            WidgetSize::Large4x4 => self.render_large(),
            WidgetSize::XLarge6x4 => self.render_xlarge(),
        }
    }
}

deskkit_sdk::export_widget!(TopProcessesWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{FlatNodeKind, ProcessSnapshot, ThemeMode};

    use super::*;

    fn sample(name: &str, instances: u16, cpu_pct: f32, memory_mib: u64) -> ProcessSample {
        ProcessSample {
            name: name.to_string(),
            instances,
            cpu_pct,
            memory_bytes: memory_mib * 1024 * 1024,
        }
    }

    fn batch() -> PerformanceBatch {
        PerformanceBatch {
            processes: Some(ProcessSnapshot {
                top_cpu: vec![
                    sample("chrome", 23, 18.4, 3200),
                    sample("Code", 12, 6.25, 1800),
                    sample("dwm", 1, 2.1, 140),
                ],
                top_memory: vec![
                    sample("chrome", 23, 18.4, 3200),
                    sample("Code", 12, 6.25, 1800),
                    sample("MsMpEng", 1, 0.3, 410),
                ],
                process_count: 212,
                thread_count: 3140,
            }),
            memory_detail: Some(MemoryDetailSnapshot {
                committed_bytes: 21 * 1024 * 1024 * 1024,
                commit_limit_bytes: 38 * 1024 * 1024 * 1024,
                cached_bytes: 6 * 1024 * 1024 * 1024,
                kernel_paged_bytes: 0,
                kernel_nonpaged_bytes: 0,
            }),
            ..PerformanceBatch::default()
        }
    }

    fn texts(widget: &TopProcessesWidget, size: WidgetSize) -> Vec<String> {
        widget
            .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Text { content, .. } => Some(content),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn formats_values_like_task_manager() {
        assert_eq!(format_cpu(18.4), "18%");
        assert_eq!(format_cpu(6.25), "6.2%");
        assert_eq!(format_bytes(410 * 1024 * 1024), "410 MB");
        assert_eq!(format_bytes(3200 * 1024 * 1024), "3.1 GB");
        assert_eq!(format_bytes(21 * 1024 * 1024 * 1024), "21 GB");
    }

    #[test]
    fn ranks_by_cpu_or_memory_and_redraws_only_on_change() {
        let mut widget = TopProcessesWidget::default();
        assert!(widget.on_init("sort_by = cpu").is_ok());
        assert!(texts(&widget, WidgetSize::Small2x2).contains(&"--".to_string()));

        assert!(widget.on_performance(&batch()));
        // 內容未變時不要求重繪
        assert!(!widget.on_performance(&batch()));

        let small = texts(&widget, WidgetSize::Small2x2);
        assert!(small.contains(&"18%".to_string()));
        assert!(small.contains(&"6.2%".to_string()));
        // 大數字是榜首的用量、說明寫出榜首名稱；清單從第 2 名開始，同一個數字不重複出現
        assert_eq!(small.iter().filter(|t| *t == "18%").count(), 1);
        assert!(small.contains(&"用量最高：chrome".to_string()));
        assert!(!small.contains(&"chrome".to_string()));
        assert!(small.contains(&"Code".to_string()) && small.contains(&"dwm".to_string()));

        assert!(widget.on_action("toggle_sort"));
        let medium = texts(&widget, WidgetSize::Medium4x2);
        assert!(medium.contains(&"記憶體用量".to_string()));
        assert!(medium.contains(&"410 MB".to_string()));
        // 焦點數字的單位拆成獨立的小字，下方說明寫出這個數字屬於哪個應用程式
        assert!(medium.contains(&"3.1".to_string()));
        assert!(medium.contains(&"GB".to_string()));
        assert!(medium.contains(&"用量最高：chrome".to_string()));
        assert!(!medium.contains(&"3.1 GB".to_string()));
        assert!(medium.contains(&"1.8 GB".to_string()));

        // 6x4 同時呈現兩份排行與系統統計
        let xlarge = texts(&widget, WidgetSize::XLarge6x4);
        assert!(xlarge.contains(&"處理器用量".to_string()));
        assert!(xlarge.contains(&"記憶體用量".to_string()));
        // 數量後綴是緊接在名稱之後的獨立節點（次要色）
        let code = xlarge.iter().position(|t| t == "Code");
        assert!(code.is_some());
        assert_eq!(code.map(|i| xlarge[i + 1].as_str()), Some("×12"));
        // 大尺寸同樣由說明標出榜首，同名處理序數量緊接在榜首名稱之後
        let leader = xlarge.iter().position(|t| t == "用量最高：chrome");
        assert!(leader.is_some());
        assert_eq!(leader.map(|i| xlarge[i + 1].as_str()), Some("×23"));
        // 千位數加分隔符
        assert!(
            xlarge.iter().any(|t| t == "212 個處理序 · 3,140 個執行緒"),
            "{xlarge:?}"
        );
        assert_eq!(group_thousands(999), "999");
        assert_eq!(group_thousands(1_931), "1,931");
        assert_eq!(group_thousands(1_234_567), "1,234,567");
        assert!(xlarge.iter().any(|t| t.contains("已配置 21 GB / 38 GB")));
    }

    #[test]
    fn unchanged_config_keeps_the_sort_picked_on_the_card() {
        let mut widget = TopProcessesWidget::default();
        assert!(
            widget
                .on_init("sort_by = cpu\ndisplay_style = list")
                .is_ok()
        );
        assert!(widget.on_action("toggle_sort"));
        assert_eq!(widget.sort_by, SortBy::Memory);
        // 宿主重送內容沒變的設定（背景同步、其他設定改變）：卡片上切換的排序不被改回
        assert!(
            widget
                .on_config_changed("sort_by = cpu\ndisplay_style = bars")
                .is_ok()
        );
        assert_eq!(widget.sort_by, SortBy::Memory);
        assert_eq!(widget.style, RankStyle::Bars);
        // 管理中心真的改了排序：套用
        assert!(
            widget
                .on_config_changed("sort_by = memory\ndisplay_style = bars")
                .is_ok()
        );
        assert!(
            widget
                .on_config_changed("sort_by = cpu\ndisplay_style = bars")
                .is_ok()
        );
        assert_eq!(widget.sort_by, SortBy::Cpu);
    }

    #[test]
    fn caption_names_the_first_entry_and_the_list_continues_from_rank_two() {
        let mut widget = TopProcessesWidget::default();
        assert!(widget.on_init("sort_by = cpu").is_ok());
        assert!(widget.on_performance(&batch()));
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
        ] {
            let t = texts(&widget, size);
            // 說明的名稱就是同一份清單的第 1 名
            let leader = format!("{LEADER_PREFIX}{}", widget.top_cpu[0].name);
            assert!(t.contains(&leader), "{size:?}: {t:?}");
            // 清單第一列標示「2」，緊接著第 2 名的名稱
            let second = t.iter().position(|s| s == "2");
            assert_eq!(
                second.map(|i| t[i + 1].as_str()),
                Some(widget.top_cpu[1].name.as_str()),
                "{size:?}: {t:?}"
            );
        }
    }

    #[test]
    fn bars_style_draws_cpu_as_true_percent_and_memory_against_the_leader() {
        let mut widget = TopProcessesWidget::default();
        assert!(widget.on_init("display_style = bars").is_ok());
        // 尚無資料：顯示等待提示而不是空白卡片
        assert!(texts(&widget, WidgetSize::Small2x2).contains(&"等待資料".to_string()));
        assert!(widget.on_performance(&batch()));

        let bars = |size: WidgetSize| -> Vec<(String, f32)> {
            widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes()
                .into_iter()
                .filter_map(|n| match n.kind {
                    FlatNodeKind::ProgressBar { label, ratio, .. } => Some((label, ratio)),
                    _ => None,
                })
                .collect()
        };
        let small = bars(WidgetSize::Small2x2);
        assert_eq!(small.len(), 3.min(widget.top_cpu.len()));
        // 處理器橫條以 100% 為全長：榜首用多少就畫多少
        assert!((small[0].1 - widget.top_cpu[0].cpu_pct / 100.0).abs() < 1e-4);
        assert!(small.windows(2).all(|pair| pair[0].1 >= pair[1].1));
        assert_eq!(small[0].0, widget.top_cpu[0].name);

        // 6×4 同時列出處理器與記憶體兩份排行；記憶體沒有自然上限，以榜首為基準
        let xlarge = bars(WidgetSize::XLarge6x4);
        let leaders = xlarge
            .iter()
            .filter(|(_, ratio)| (ratio - 1.0).abs() < f32::EPSILON)
            .count();
        assert_eq!(leaders, 1, "{xlarge:?}");
    }
}
