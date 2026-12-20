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
///
/// GB 一律保留 1 位小數（`19.4 GB`），與記憶體小工具一致；MB 為整數。
fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    #[allow(clippy::cast_precision_loss)]
    let value = bytes as f64;
    if value >= GIB {
        format!("{:.1} GB", value / GIB)
    } else {
        format!("{:.0} MB", value / MIB)
    }
}

/// 將處理器佔用格式化為百分比（低於 10% 時保留一位小數；低於 0.05% 寫「<0.1%」，不寫成像是閒置的 0.0%）。
fn format_cpu(pct: f32) -> String {
    if pct < 0.05 {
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

/// 榜首名稱的字級 (DIP)。
const LEADER_NAME_SIZE: f32 = 15.0;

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
            SortBy::Cpu => "最耗處理器",
            SortBy::Memory => "最耗記憶體",
        }
    }

    fn title(sort: SortBy) -> UiNode {
        UiNode::Text {
            content: Self::title_text(sort).to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Secondary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 焦點區塊：榜首名稱（15 DIP / 600）在上，其下為該應用程式的用量大數字。
    ///
    /// 小工具拿不到整體處理器使用率與實體記憶體總用量；大數字緊貼在榜首名稱之下，
    /// 讀起來是「chrome 18%」，不會被當成整機的處理器用量。其下的清單列出其餘應用程式
    /// （不帶名次），同一個數字不出現兩次。
    /// `show_instances` 為真時，同名處理序數量（「×12」）以次要色緊接在名稱之後。
    fn focus_block(&self, sort: SortBy, number_size: f32, show_instances: bool) -> Vec<UiNode> {
        let leader = self.entries(sort).first();
        let value = leader.map_or_else(|| "--".to_string(), |e| Self::value_text(sort, e));
        let color = match (sort, leader) {
            (SortBy::Cpu, Some(e)) if e.cpu_pct >= 80.0 => SemanticColor::Danger,
            (SortBy::Cpu, Some(e)) if e.cpu_pct >= 50.0 => SemanticColor::Warning,
            _ => SemanticColor::Primary,
        };
        let name = match leader {
            None => UiNode::caption("等待資料", 12.0, false),
            Some(entry) => {
                let name = UiNode::Text {
                    content: entry.name.clone(),
                    size: LEADER_NAME_SIZE,
                    weight: 600,
                    color: SemanticColor::Primary,
                    tabular_nums: false,
                    ellipsis: true,
                };
                if show_instances && entry.instances > 1 {
                    UiNode::HStack {
                        gap: 5.0,
                        padding: 0.0,
                        children: vec![
                            name,
                            UiNode::Text {
                                content: format!("×{}", entry.instances),
                                size: LEADER_NAME_SIZE,
                                weight: 500,
                                color: SemanticColor::Secondary,
                                tabular_nums: true,
                                ellipsis: false,
                            },
                            UiNode::Spacer,
                        ],
                    }
                } else {
                    name
                }
            }
        };
        vec![name, hero_number(&value, number_size, color)]
    }

    /// 單列排行：左側名稱（主色、一般字重）、右側數值（次要色），不帶名次編號。
    ///
    /// 清單接在上方榜首名稱與大數字之後列出其餘應用程式；不寫名次，
    /// 避免清單從「2」開始編號而讓人以為漏了一列。
    fn row(sort: SortBy, entry: &ProcessSample, size: f32, show_instances: bool) -> UiNode {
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

    /// 清單列是否列出：數值無效（非有限值）的處理器樣本不列出；佔用極低的項目照列並寫「<0.1%」，
    /// 讓大尺寸清單維持滿版而不是留下空白。
    fn is_listed(sort: SortBy, entry: &ProcessSample) -> bool {
        sort == SortBy::Memory || entry.cpu_pct.is_finite()
    }

    /// 排行清單（榜首已由焦點的名稱與大數字呈現，其後最多 `count` 列，不帶名次）。
    ///
    /// 佔用極低的處理器項目寫「<0.1%」（見 [`format_cpu`]）。
    fn ranking_rows(
        &self,
        sort: SortBy,
        count: usize,
        size: f32,
        show_instances: bool,
    ) -> Vec<UiNode> {
        self.entries(sort)
            .iter()
            .skip(1)
            .filter(|entry| Self::is_listed(sort, entry))
            .take(count)
            .map(|entry| Self::row(sort, entry, size, show_instances))
            .collect()
    }

    /// 比例橫條排行（前 `count` 名）。
    ///
    /// 處理器用量本身就是百分比，橫條以 100% 為全長（18% 就畫 18%，不誇大）；
    /// 記憶體沒有自然上限，橫條長度相對於榜首（列出條件見 [`Self::is_listed`]）。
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
            .filter(|entry| Self::is_listed(sort, entry))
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
        if self.entries(sort).is_empty() {
            children.push(UiNode::caption("等待資料", 11.0, false));
        } else {
            children.extend(self.bar_rows(sort, count));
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
        children.extend(self.focus_block(sort, 34.0, true));
        children.extend(self.ranking_rows(sort, 2, 11.0, true));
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
        left.extend(self.focus_block(sort, 38.0, true));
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
                    children: self.ranking_rows(sort, 5, 12.0, true),
                },
            ],
        }
    }

    /// 單欄完整排行（標題、榜首焦點、其後 `rows` 列不帶名次的清單）。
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
        // GB 一律保留 1 位小數（與記憶體小工具一致）
        assert_eq!(format_bytes(21 * 1024 * 1024 * 1024), "21.0 GB");
        assert_eq!(format_bytes(19_866 * 1024 * 1024), "19.4 GB");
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
        // 標題說明這是排行；榜首名稱在上、其用量大數字緊接在下；
        // 清單從第 2 名開始，同一個數字不重複出現
        assert_eq!(&small[..4], &["最耗處理器", "chrome", "×23", "18%"]);
        assert_eq!(small.iter().filter(|t| *t == "18%").count(), 1);
        assert_eq!(small.iter().filter(|t| *t == "chrome").count(), 1);
        assert!(small.contains(&"Code".to_string()) && small.contains(&"dwm".to_string()));
        // 2x2 / 4x2 清單列同樣在名稱後附同名處理序數量（與 4x4 一致；單一處理序不附）
        for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
            let t = texts(&widget, size);
            let code = t.iter().position(|s| s == "Code");
            assert_eq!(code.map(|i| t[i + 1].as_str()), Some("×12"), "{size:?}");
            let dwm = t.iter().position(|s| s == "dwm");
            assert!(dwm.is_some_and(|i| !t[i + 1].starts_with('×')), "{size:?}");
        }

        assert!(widget.on_action("toggle_sort"));
        let medium = texts(&widget, WidgetSize::Medium4x2);
        assert!(medium.contains(&"最耗記憶體".to_string()));
        assert!(medium.contains(&"410 MB".to_string()));
        // 焦點數字的單位拆成獨立的小字，上方的名稱寫出這個數字屬於哪個應用程式
        assert!(medium.contains(&"3.1".to_string()));
        assert!(medium.contains(&"GB".to_string()));
        let name = medium.iter().position(|t| t == "chrome");
        let number = medium.iter().position(|t| t == "3.1");
        assert!(name.is_some() && name < number, "{medium:?}");
        assert!(!medium.contains(&"3.1 GB".to_string()));
        assert!(medium.contains(&"1.8 GB".to_string()));

        // 6x4 同時呈現兩份排行與系統統計
        let xlarge = texts(&widget, WidgetSize::XLarge6x4);
        assert!(xlarge.contains(&"最耗處理器".to_string()));
        assert!(xlarge.contains(&"最耗記憶體".to_string()));
        // 數量後綴是緊接在名稱之後的獨立節點（次要色）
        let code = xlarge.iter().position(|t| t == "Code");
        assert!(code.is_some());
        assert_eq!(code.map(|i| xlarge[i + 1].as_str()), Some("×12"));
        // 大尺寸同樣以名稱標出榜首，同名處理序數量緊接在榜首名稱之後
        let leader = xlarge.iter().position(|t| t == "chrome");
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
        assert!(
            xlarge
                .iter()
                .any(|t| t == "已配置 21.0 GB / 38.0 GB · 快取 6.0 GB"),
            "{xlarge:?}"
        );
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
    fn focus_names_the_first_entry_and_the_list_has_no_rank_numbers() {
        let mut widget = TopProcessesWidget::default();
        assert!(widget.on_init("sort_by = cpu").is_ok());
        assert!(widget.on_performance(&batch()));
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
        ] {
            let t = texts(&widget, size);
            // 標題下方的主標就是同一份清單的第 1 名（15 DIP / 600）
            assert_eq!(t.get(1), Some(&widget.top_cpu[0].name), "{size:?}: {t:?}");
            // 清單緊接在大數字之後列出第 2 名起的名稱，不帶「2、3、4…」名次編號
            let second = t.iter().position(|s| *s == widget.top_cpu[1].name);
            assert!(second.is_some(), "{size:?}: {t:?}");
            assert!(
                !t.iter()
                    .any(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())),
                "{size:?}: {t:?}"
            );
        }
    }

    /// 處理器佔用極低的列照列並寫「<0.1%」，不出現看似閒置的「0.0%」。
    #[test]
    fn cpu_rows_below_a_tenth_of_a_percent_read_less_than() {
        let mut widget = TopProcessesWidget::default();
        assert!(widget.on_init("sort_by = cpu").is_ok());
        let mut idle = batch();
        if let Some(p) = idle.processes.as_mut() {
            p.top_cpu.push(sample("svchost", 80, 0.04, 320));
            p.top_cpu.push(sample("explorer", 1, 0.0, 56));
            p.top_memory.push(sample("svchost", 80, 0.0, 320));
        }
        assert!(widget.on_performance(&idle));
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let t = texts(&widget, size);
            assert!(!t.iter().any(|s| s == "0.0%"), "{size:?}: {t:?}");
            assert!(t.iter().any(|s| s == "2.1%"), "{size:?}: {t:?}");
        }
        // 6×4 處理器欄與記憶體欄都列出 svchost，處理器欄寫「<0.1%」
        let xlarge = texts(&widget, WidgetSize::XLarge6x4);
        assert!(xlarge.iter().any(|s| s == "<0.1%"), "{xlarge:?}");
        assert!(xlarge.iter().any(|s| s == "320 MB"));
        // 比例橫條風格：前三名不受影響
        assert!(widget.on_config_changed("display_style = bars").is_ok());
        let values: Vec<String> = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Large4x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::ProgressBar { value_text, .. } => Some(value_text),
                _ => None,
            })
            .collect();
        assert_eq!(values, ["18%", "6.2%", "2.1%", "<0.1%", "<0.1%"]);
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
