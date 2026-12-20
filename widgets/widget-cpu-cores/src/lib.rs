//! 官方內建小工具：處理器核心（每個邏輯處理器的即時負載、目前頻率與 60 秒整體走勢）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    CpuCoreSample, FlatNodeKind, FlatUiNode, FrameContext, MaskedTelemetryBatch, PerformanceBatch,
    RingBuffer, SemanticColor, UiNode, Widget, WidgetSize,
};

const HISTORY_LEN: usize = 60;
/// 4×2 走勢風格逐核心橫條的列間距 (DIP)：4 列 16 DIP 橫條加 3 個間距共 100 DIP，
/// 連同標題列剛好排滿卡片內容高度（128 DIP）。
const MEDIUM_TREND_ROW_GAP: f32 = 12.0;
/// 4×4 與 6×4 走勢風格（頂部列為焦點數字與走勢圖）最多放幾列含編號的逐核心橫條：
/// 頂部列約 88 DIP，其下核心說明列與 4 列 30 DIP 橫條仍留有餘裕。
const LABELLED_ROWS_WITH_TREND: usize = 4;
/// 4×4 與 6×4 走勢風格核心數多時，精簡橫條（每列 16 DIP）最多幾列。
const COMPACT_ROWS_WITH_TREND: usize = 6;
/// 4×4 與 6×4 圓環風格（圓環在上）最多放幾列含編號的逐核心橫條。
const LABELLED_ROWS_WITH_RING: usize = 3;
/// 4×4 與 6×4 卡片的單邊內距 (DIP)。
const DETAIL_PADDING: f32 = 16.0;
/// 4×4 與 6×4 版面的根節點子項間距 (DIP)。
const DETAIL_GAP: f32 = 8.0;

/// 處理器核心小工具的呈現風格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CpuStyle {
    /// 整體負載數字與 60 秒走勢
    Trend,
    /// 整體負載圓環
    Ring,
    /// 逐核心負載優先
    Cores,
}

/// 處理器核心小工具實例狀態。
#[derive(Debug)]
pub struct CpuCoresWidget {
    style: CpuStyle,
    /// 畫面上的整體負載：有逐核心資料時為同一次取樣的各核心平均，否則為宿主回報的總量
    total_pct: f32,
    /// 宿主 `cpu` 遙測回報的總使用率（僅在沒有逐核心資料時採用）
    reported_total_pct: f32,
    /// 走勢最後一點是否取自總量欄位且尚未被同批次的逐核心平均取代
    pending_total_sample: bool,
    has_total: bool,
    frequency_mhz: u32,
    cores: Vec<CpuCoreSample>,
    history: RingBuffer<f32, HISTORY_LEN>,
    max_temperature_c: Option<f32>,
    high_load_threshold: f32,
    show_temperature: bool,
}

impl Default for CpuCoresWidget {
    fn default() -> Self {
        Self {
            style: CpuStyle::Trend,
            total_pct: 0.0,
            reported_total_pct: 0.0,
            pending_total_sample: false,
            has_total: false,
            frequency_mhz: 0,
            cores: Vec::new(),
            history: RingBuffer::new(),
            max_temperature_c: None,
            high_load_threshold: 85.0,
            show_temperature: true,
        }
    }
}

/// 以數字空白（U+2007，與等寬數字同寬）在左側補齊到 `width` 個字元。
fn pad_figures(text: &str, width: usize) -> String {
    let missing = width.saturating_sub(text.chars().count());
    let mut out = "\u{2007}".repeat(missing);
    out.push_str(text);
    out
}

impl CpuCoresWidget {
    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            if let Some((key, value)) = line.split_once('=') {
                let value = value.trim().trim_matches('"');
                match key.trim() {
                    "high_load_threshold" => {
                        if let Ok(parsed) = value.parse::<f32>() {
                            self.high_load_threshold = parsed.clamp(50.0, 99.0);
                        }
                    }
                    "show_temperature" => self.show_temperature = value == "true" || value == "1",
                    "display_style" => {
                        self.style = match value {
                            "ring" => CpuStyle::Ring,
                            "cores" => CpuStyle::Cores,
                            _ => CpuStyle::Trend,
                        };
                    }
                    _ => {}
                }
            }
        }
    }

    fn load_color(&self, pct: f32) -> SemanticColor {
        if pct >= self.high_load_threshold {
            SemanticColor::Danger
        } else if pct >= (self.high_load_threshold - 15.0).max(40.0) {
            SemanticColor::Warning
        } else {
            SemanticColor::Accent
        }
    }

    /// 焦點數字的顏色：平時維持主前景色，僅在警示時變色。
    fn focus_color(&self) -> SemanticColor {
        match self.load_color(self.total_pct) {
            SemanticColor::Accent => SemanticColor::Primary,
            other => other,
        }
    }

    /// 頻率與溫度（有回報時）組成的註解文字；兩者皆無時改為邏輯處理器數。
    fn detail_caption(&self) -> String {
        self.clock_caption().unwrap_or_else(|| self.count_caption())
    }

    /// 頻率與溫度（有回報時）以「 · 」串接；兩者皆無時為 `None`。
    fn clock_caption(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::with_capacity(2);
        if self.frequency_mhz > 0 {
            #[allow(clippy::cast_precision_loss)]
            let ghz = self.frequency_mhz as f32 / 1000.0;
            parts.push(format!("{ghz:.2} GHz"));
        }
        if self.show_temperature {
            if let Some(celsius) = self.max_temperature_c {
                parts.push(format!("{celsius:.0}°C"));
            }
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    fn count_caption(&self) -> String {
        if self.cores.is_empty() {
            "等待資料".to_string()
        } else {
            format!("{} 個邏輯處理器", self.cores.len())
        }
    }

    /// 同一次取樣的各核心平均使用率（無核心資料時為 `None`）。
    fn core_average(cores: &[CpuCoreSample]) -> Option<f32> {
        if cores.is_empty() {
            return None;
        }
        #[allow(clippy::cast_precision_loss)]
        let avg = cores.iter().map(|c| c.utility_pct).sum::<f32>() / cores.len() as f32;
        Some(avg.clamp(0.0, 100.0))
    }

    /// 最忙碌的邏輯處理器（1 起算的編號與負載）。
    fn busiest_core(&self) -> Option<(usize, f32)> {
        self.cores
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.utility_pct.total_cmp(&b.1.utility_pct))
            .map(|(idx, core)| (idx + 1, core.utility_pct))
    }

    /// 將核心負載收斂為最多 `max_cells` 格（核心數超過時相鄰核心取平均）。
    fn load_cells(&self, max_cells: usize) -> Vec<f32> {
        let max_cells = max_cells.max(1);
        let group = self.cores.len().div_ceil(max_cells).max(1);
        self.cores
            .chunks(group)
            .map(|chunk| {
                #[allow(clippy::cast_precision_loss)]
                let avg = chunk.iter().map(|c| c.utility_pct).sum::<f32>() / chunk.len() as f32;
                avg
            })
            .collect()
    }

    /// 將一列儲存格排成等寬欄位（不足的欄位以空欄補齊，確保各列欄寬一致）。
    fn equal_row(mut cells: Vec<UiNode>, columns: usize, gap: f32) -> UiNode {
        while cells.len() < columns {
            cells.push(UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: Vec::new(),
            });
        }
        UiNode::HStack {
            gap,
            padding: 0.0,
            children: cells,
        }
    }

    /// 精簡負載橫條列（依核心順序由左至右、由上至下；核心數超過格數時相鄰核心取平均）。
    ///
    /// 每列左側標示該列第一個核心的編號；一列只有一個核心時右側另附百分比。
    /// 編號與百分比以數字空白補齊到同寬，各列橫條的起點與終點才會對齊。
    fn compact_rows(&self, max_rows: usize, max_columns: usize) -> Vec<UiNode> {
        let max_rows = max_rows.max(1);
        let columns = self
            .cores
            .len()
            .div_ceil(max_rows)
            .clamp(1, max_columns.max(1));
        let capacity = columns * max_rows;
        let cores_per_row = columns * self.cores.len().div_ceil(capacity).max(1);
        let cells = self.load_cells(capacity);
        let row_count = cells.len().div_ceil(columns);
        let last_first = row_count.saturating_sub(1) * cores_per_row + 1;
        let label_width = last_first.to_string().len();
        // 百分比補齊到本次最寬的數值（沒有核心達 100% 時為 3 個字元）：
        // 各列橫條終點對齊，且橫條緊接數值、不留一個空位寬的缺口
        let value_width = cells
            .iter()
            .map(|pct| format!("{pct:.0}%").chars().count())
            .max()
            .unwrap_or(3);
        cells
            .chunks(columns)
            .enumerate()
            .map(|(row_idx, row)| {
                let first = (row_idx * cores_per_row + 1).to_string();
                let mut children = vec![UiNode::caption(
                    pad_figures(&first, label_width),
                    11.0,
                    true,
                )];
                children.extend(row.iter().map(|&pct| UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![UiNode::ProgressBar {
                        label: String::new(),
                        ratio: (pct / 100.0).clamp(0.0, 1.0),
                        value_text: String::new(),
                        color: self.load_color(pct),
                    }],
                }));
                // 最後一列不足欄數時以空欄補齊，維持各列欄寬一致
                for _ in row.len()..columns {
                    children.push(UiNode::VStack {
                        gap: 0.0,
                        padding: 0.0,
                        children: Vec::new(),
                    });
                }
                if let ([pct], 1) = (row, columns) {
                    children.push(UiNode::Text {
                        content: pad_figures(&format!("{pct:.0}%"), value_width),
                        size: 11.0,
                        weight: 500,
                        color: SemanticColor::Primary,
                        tabular_nums: true,
                        ellipsis: false,
                    });
                }
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children,
                }
            })
            .collect()
    }

    /// 含編號與數值的逐核心橫條列（核心數不多時使用）。
    fn labelled_rows(&self, columns: usize) -> Vec<UiNode> {
        let columns = columns.max(1);
        let cells: Vec<UiNode> = self
            .cores
            .iter()
            .enumerate()
            .map(|(idx, core)| UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![UiNode::ProgressBar {
                    label: format!("核心 {}", idx + 1),
                    ratio: (core.utility_pct / 100.0).clamp(0.0, 1.0),
                    value_text: format!("{:.0}%", core.utility_pct),
                    color: self.load_color(core.utility_pct),
                }],
            })
            .collect();
        let mut rows = Vec::with_capacity(cells.len().div_ceil(columns));
        let mut iter = cells.into_iter().peekable();
        while iter.peek().is_some() {
            let row: Vec<UiNode> = iter.by_ref().take(columns).collect();
            rows.push(Self::equal_row(row, columns, 16.0));
        }
        rows
    }

    fn title() -> UiNode {
        UiNode::Text {
            content: "處理器".to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Secondary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    fn focus_number(&self, size: f32) -> UiNode {
        UiNode::Text {
            content: self.pct_text(),
            size,
            weight: 500,
            color: self.focus_color(),
            tabular_nums: true,
            ellipsis: false,
        }
    }

    /// 大尺寸走勢圖：回傳 `(峰值說明列, 走勢圖)`，說明列緊貼圖上緣。
    fn fitted_trend(&self) -> [UiNode; 2] {
        let (peak, chart) = self.fitted_sparkline();
        [
            UiNode::caption(
                // 走勢環每秒推入一點：點數就是實際涵蓋的秒數，不滿環時不謊報 60 秒
                format!("過去 {} 秒 · 峰值 {:.0}%", self.history.len(), peak * 100.0),
                11.0,
                true,
            ),
            chart,
        ]
    }

    /// 固定 0–100% 刻度的走勢圖（`auto_scale: false`，序列為 `0..=1` 比例、不依峰值放大）：
    /// 低使用率就貼近圖底，是誠實的呈現。回傳 `(峰值比例, 走勢圖)`。
    fn fitted_sparkline(&self) -> (f32, UiNode) {
        let history = self.history.to_ordered_vec();
        let peak = history
            .iter()
            .copied()
            .filter(|v| v.is_finite())
            .fold(0.0_f32, f32::max)
            .clamp(0.0, 1.0);
        let chart = UiNode::Sparkline {
            points: history.iter().map(|v| v.clamp(0.0, 1.0)).collect(),
            secondary: None,
            auto_scale: false,
            color: self.load_color(self.total_pct),
        }
        .with_grid_lines(3);
        (peak, chart)
    }

    fn pct_text(&self) -> String {
        if self.has_total || !self.cores.is_empty() {
            format!("{:.0}%", self.total_pct)
        } else {
            "--".to_string()
        }
    }

    fn ring(&self) -> UiNode {
        UiNode::RingGauge {
            label: String::new(),
            ratio: (self.total_pct / 100.0).clamp(0.0, 1.0),
            value_text: self.pct_text(),
            color: self.load_color(self.total_pct),
        }
    }

    /// 標題在左、整體負載在右的單列標頭（逐核心風格使用，把空間留給核心格線）。
    fn compact_header(&self) -> UiNode {
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                Self::title(),
                UiNode::Text {
                    content: self.pct_text(),
                    size: 13.0,
                    weight: 600,
                    color: self.focus_color(),
                    tabular_nums: true,
                    ellipsis: false,
                },
            ],
        }
    }

    fn render_small(&self) -> UiNode {
        let caption = self.busiest_core().map_or_else(
            || self.count_caption(),
            |(idx, pct)| format!("最忙 核心 {idx} · {pct:.0}%"),
        );
        let children = match self.style {
            CpuStyle::Trend => vec![
                Self::title(),
                // 32 DIP：下方走勢圖至少保有 36 DIP 高度而不擠進卡片內距
                self.focus_number(32.0),
                UiNode::caption(caption, 11.0, true),
                // 與 4×4 相同的固定 0–100% 刻度
                self.fitted_sparkline().1,
            ],
            CpuStyle::Ring => vec![
                Self::title(),
                self.ring(),
                UiNode::caption(format!("[center]{}", self.detail_caption()), 11.0, true),
            ],
            CpuStyle::Cores => {
                let mut children = vec![self.compact_header()];
                children.push(UiNode::Spacer);
                children.extend(self.compact_rows(4, 4));
                children.push(UiNode::Spacer);
                children.push(UiNode::caption(caption, 11.0, true));
                children
            }
        };
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children,
        }
    }

    fn render_medium(&self) -> UiNode {
        if self.style == CpuStyle::Cores {
            let mut children = vec![UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: vec![
                    Self::title(),
                    UiNode::caption(
                        format!("{} · {}", self.pct_text(), self.detail_caption()),
                        11.0,
                        true,
                    ),
                ],
            }];
            children.push(UiNode::Spacer);
            children.extend(self.compact_rows(4, 8));
            return UiNode::VStack {
                gap: 8.0,
                padding: 16.0,
                children,
            };
        }
        if self.style == CpuStyle::Trend {
            return self.render_medium_trend();
        }
        let mut right_children = vec![
            Self::title(),
            UiNode::caption(self.detail_caption(), 11.0, true),
        ];
        right_children.extend(self.compact_rows(4, 8));
        let right = UiNode::VStack {
            gap: 6.0,
            padding: 0.0,
            children: right_children,
        };
        UiNode::HStack {
            gap: 16.0,
            padding: 16.0,
            children: vec![self.ring(), right],
        }
    }

    /// 4×2 走勢風格：標題列（右側為邏輯處理器數）橫跨整張卡片，其下左欄是整體負載大數字與頻率、
    /// 右欄整欄都是逐核心橫條。
    ///
    /// 邏輯處理器數放在標題列右側（靠卡片右緣），不再擺在橫條上方：
    /// 橫條左側還有一欄核心編號，放在上方的說明文字左緣會與橫條起點錯開。
    fn render_medium_trend(&self) -> UiNode {
        let header = UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                Self::title(),
                UiNode::Spacer,
                UiNode::caption(self.count_caption(), 11.0, true),
            ],
        };
        // 大數字與頻率成一組，以前後彈性間隔對齊右欄橫條群的垂直中線
        let left = UiNode::VStack {
            gap: 2.0,
            padding: 0.0,
            children: vec![
                UiNode::Spacer,
                self.focus_number(36.0),
                UiNode::caption(self.detail_caption(), 11.0, true),
                UiNode::Spacer,
            ],
        };
        let right = UiNode::VStack {
            gap: MEDIUM_TREND_ROW_GAP,
            padding: 0.0,
            children: self.compact_rows(4, 8),
        };
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children: vec![
                header,
                UiNode::HStack {
                    gap: 16.0,
                    padding: 0.0,
                    children: vec![left, right],
                },
            ],
        }
    }

    /// 逐核心風格的 4×4 與 6×4 版面：整張卡片交給核心清單，不畫走勢。
    ///
    /// 卡片內容高度約 304 DIP。含編號的橫條每列 30 DIP，最多 6 列；
    /// 超過就改用無文字格線（每列 16 DIP，最多 10 列，相鄰核心必要時取平均），
    /// 任何核心數都不會超出卡片。
    fn render_cores_detail(&self, max_columns: usize) -> UiNode {
        const LABELLED_ROWS: usize = 6;
        const COMPACT_ROWS: usize = 10;
        let count = self.cores.len();
        // 欄數取能在 6 列內排完的最小值：4 核心是 4 條全寬橫條，而不是擠成 2×2
        let columns = (1..=max_columns.max(1)).find(|c| count.div_ceil(*c) <= LABELLED_ROWS);
        let busiest = self.busiest_core().map_or_else(String::new, |(idx, pct)| {
            format!("最忙 核心 {idx} · {pct:.0}%")
        });
        let mut children = vec![UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                Self::title(),
                UiNode::Spacer,
                UiNode::caption(self.detail_caption(), 11.0, true),
            ],
        }];
        let rows = match columns {
            Some(columns) => self.labelled_rows(columns),
            None => self.compact_rows(COMPACT_ROWS, 8),
        };
        // 列數少時才放得下大字；列數多時整體負載併入說明列
        let roomy = rows.len() <= 4;
        if roomy {
            children.push(self.focus_number(36.0));
        }
        children.push(UiNode::Spacer);
        children.push(UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                UiNode::caption(
                    if roomy {
                        self.count_caption()
                    } else {
                        format!("{} · {}", self.pct_text(), self.count_caption())
                    },
                    11.0,
                    true,
                ),
                UiNode::Spacer,
                UiNode::caption(busiest, 11.0, true),
            ],
        });
        children.extend(rows);
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children,
        }
    }

    /// 走勢風格 4×4 與 6×4 的逐核心清單。
    ///
    /// 核心數不超過 `max_columns * 4` 時含編號與數值，欄數取能在 4 列內排完的最小值：
    /// 列數多、橫條寬，清單才填得滿頂部列以下的高度（4 核心排成 1×4 全寬橫條）；
    /// 再多就改用每列 16 DIP 的精簡橫條（最多 6 列，相鄰核心必要時取平均）。
    fn trend_rows(&self, max_columns: usize) -> Vec<UiNode> {
        let max_columns = max_columns.max(1);
        if self.cores.len() <= max_columns * LABELLED_ROWS_WITH_TREND {
            let columns = self
                .cores
                .len()
                .div_ceil(LABELLED_ROWS_WITH_TREND)
                .clamp(1, max_columns);
            self.labelled_rows(columns)
        } else {
            self.compact_rows(COMPACT_ROWS_WITH_TREND, 8)
        }
    }

    /// 走勢風格 4×4 與 6×4 的頂部列：左欄為「標題（右接頻率與溫度）、焦點數字、峰值說明」，
    /// 右欄為走勢圖。
    ///
    /// 兩欄皆為直欄，引擎讓兩欄等高：走勢圖撐滿右欄，高度與左欄文字區相同（約 88 DIP），
    /// 固定 0–100% 刻度的低使用率走勢線不再與說明文字隔出一大片空帶。
    /// 左欄只佔內容寬度（`flex_grow` 於 [`Widget::on_render_flat`] 設為 0），其餘寬度給走勢圖。
    fn trend_header(&self) -> UiNode {
        let [peak, chart] = self.fitted_trend();
        let mut title_line = vec![Self::title()];
        if let Some(clock) = self.clock_caption() {
            title_line.push(UiNode::caption(clock, 11.0, true));
        }
        title_line.push(UiNode::Spacer);
        UiNode::HStack {
            gap: 16.0,
            padding: 0.0,
            children: vec![
                UiNode::VStack {
                    gap: 2.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::HStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: title_line,
                        },
                        self.focus_number(36.0),
                        peak,
                    ],
                },
                UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![chart],
                },
            ],
        }
    }

    /// 列與列之間插入彈性間隔：核心格線均分頂部列以下的剩餘高度，卡片不留大片空白帶。
    fn spread_rows(rows: Vec<UiNode>) -> UiNode {
        let mut children = Vec::with_capacity(rows.len() * 2);
        for (idx, row) in rows.into_iter().enumerate() {
            if idx > 0 {
                children.push(UiNode::Spacer);
            }
            children.push(row);
        }
        UiNode::VStack {
            gap: DETAIL_GAP / 2.0,
            padding: 0.0,
            children,
        }
    }

    /// 核心說明列：左為邏輯處理器數，右為最忙核心。
    fn cores_caption_row(&self) -> UiNode {
        let busiest = self.busiest_core().map_or_else(String::new, |(idx, pct)| {
            format!("最忙 核心 {idx} · {pct:.0}%")
        });
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                UiNode::caption(self.count_caption(), 11.0, true),
                UiNode::Spacer,
                UiNode::caption(busiest, 11.0, true),
            ],
        }
    }

    /// 4×4 與 6×4 共用版面。`columns` 為逐核心清單最多欄數。
    ///
    /// - 走勢風格：頂部列左右並排（見 [`Self::trend_header`]），其下核心說明列與逐核心格線上移，
    ///   格線各列以彈性間隔均分剩餘高度；
    /// - 圓環風格：標題列、圓環、核心說明列與逐核心橫條列（核心數不超過 `columns * 3`
    ///   時顯示編號與數值）。
    fn render_detail(&self, columns: usize) -> UiNode {
        match self.style {
            CpuStyle::Cores => self.render_cores_detail(columns),
            CpuStyle::Trend => UiNode::VStack {
                gap: DETAIL_GAP,
                padding: DETAIL_PADDING,
                children: vec![
                    self.trend_header(),
                    self.cores_caption_row(),
                    Self::spread_rows(self.trend_rows(columns)),
                ],
            },
            CpuStyle::Ring => {
                let mut children = vec![
                    UiNode::HStack {
                        gap: 8.0,
                        padding: 0.0,
                        children: vec![
                            Self::title(),
                            UiNode::Spacer,
                            UiNode::caption(self.detail_caption(), 11.0, true),
                        ],
                    },
                    self.ring(),
                    self.cores_caption_row(),
                ];
                if self.cores.len() <= columns * LABELLED_ROWS_WITH_RING {
                    children.extend(self.labelled_rows(columns));
                } else {
                    children.extend(self.compact_rows(4, 8));
                }
                UiNode::VStack {
                    gap: DETAIL_GAP,
                    padding: DETAIL_PADDING,
                    children,
                }
            }
        }
    }
}

impl Widget for CpuCoresWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.cpu-cores"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let Some(ref cpu) = batch.cpu else {
            return false;
        };
        let total = cpu.total_utility_pct.clamp(0.0, 100.0);
        // 只在看得見的數字改變時重繪：idle 機器同一數值每秒抵達，不必每秒重畫整張卡
        // （浮點精確比較是有意的：數值一變就該重繪）
        #[allow(clippy::float_cmp)]
        let changed = total != self.reported_total_pct
            || !self.has_total
            || cpu.frequency_mhz != self.frequency_mhz;
        self.reported_total_pct = total;
        self.has_total = true;
        self.frequency_mhz = cpu.frequency_mhz;
        // 有逐核心資料時，整體負載與走勢一律取同一次取樣的核心平均（見 `on_performance`），
        // 避免大數字與各核心數值來自不同時間點而互相矛盾
        self.pending_total_sample = self.cores.is_empty();
        if self.pending_total_sample {
            self.total_pct = total;
            // 走勢環未滿時每推入一點，圖就多一點、說明列的秒數也跟著變：要重繪
            let growing = self.history.len() < HISTORY_LEN;
            self.history.push(self.total_pct / 100.0);
            if growing {
                return true;
            }
        }
        changed
    }

    fn on_performance(&mut self, batch: &PerformanceBatch) -> bool {
        let mut dirty = false;
        if let Some(ref snapshot) = batch.cpu_cores {
            let avg = Self::core_average(&snapshot.cores);
            // 只在逐核心數值改變、頻率首次出現或走勢變長時重繪：
            // idle 機器數值固定，不必每秒重畫整張卡
            let freq_appeared = self.frequency_mhz == 0
                && snapshot
                    .cores
                    .iter()
                    .map(|c| c.frequency_mhz)
                    .max()
                    .unwrap_or(0)
                    > 0;
            let grew =
                !self.pending_total_sample && avg.is_some() && self.history.len() < HISTORY_LEN;
            let changed = snapshot.cores != self.cores || freq_appeared || grew;
            self.cores.clone_from(&snapshot.cores);
            // 整體負載（大數字、走勢序列與峰值）取同一次取樣的各核心平均，與逐核心數值一致；
            // 沒有逐核心資料時才退回宿主回報的總量
            if let Some(avg) = avg {
                if self.pending_total_sample {
                    // 同一批次稍早以總量欄位推入的走勢點改由核心平均取代
                    let mut kept = self.history.to_ordered_vec();
                    kept.pop();
                    self.history = RingBuffer::new();
                    for value in kept {
                        self.history.push(value);
                    }
                }
                self.total_pct = avg;
                self.history.push(avg / 100.0);
                self.pending_total_sample = false;
            } else if self.has_total {
                self.total_pct = self.reported_total_pct;
            }
            if self.frequency_mhz == 0 {
                self.frequency_mhz = self
                    .cores
                    .iter()
                    .map(|c| c.frequency_mhz)
                    .max()
                    .unwrap_or(0);
            }
            if changed {
                dirty = true;
            }
        }
        if let Some(ref zones) = batch.thermal_zones {
            let hottest = zones.iter().map(|z| z.celsius).reduce(f32::max);
            if hottest != self.max_temperature_c {
                self.max_temperature_c = hottest;
                dirty = true;
            }
        }
        dirty
    }

    /// 4×2（走勢風格）的左欄只佔內容寬度，剩餘寬度全部留給右欄的逐核心橫條。
    ///
    /// 預設兩欄均分剩餘寬度，左欄只有一個大數字卻佔去半張卡片，橫條因此只剩一小段。
    ///
    /// 4×4 與 6×4（走勢風格）頂部列的左欄同樣只佔內容寬度，其餘寬度給走勢圖
    /// （樹狀節點沒有 `flex_grow` 欄位，只能在扁平節點上調整）。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        if self.style != CpuStyle::Trend {
            return flat;
        }
        // 4×2：根節點之下為標題列、兩欄橫列；4×4 / 6×4：第一個橫列即為頂部列。
        // 左欄皆為該橫列的第一個直欄
        let nth_row = match ctx.size {
            WidgetSize::Small2x2 => return flat,
            WidgetSize::Medium4x2 => 1,
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => 0,
        };
        let root = flat.first().map(|n| n.id);
        let columns = flat
            .iter()
            .filter(|n| n.parent == root && matches!(n.kind, FlatNodeKind::HStack))
            .nth(nth_row)
            .map(|n| n.id);
        if let Some(left) = flat
            .iter_mut()
            .find(|n| columns.is_some() && n.parent == columns)
        {
            left.style.flex_grow = 0.0;
        }
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => self.render_medium(),
            WidgetSize::Large4x4 => self.render_detail(2),
            WidgetSize::XLarge6x4 => self.render_detail(4),
        }
    }
}

deskkit_sdk::export_widget!(CpuCoresWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{CpuCoresSnapshot, CpuSnapshot, ThemeMode, ThermalZone};

    use super::*;

    fn cores(count: usize) -> PerformanceBatch {
        PerformanceBatch {
            cpu_cores: Some(CpuCoresSnapshot {
                cores: (0..count)
                    .map(|i| CpuCoreSample {
                        utility_pct: f32::from(u8::try_from(i * 7 % 100).unwrap_or(0)),
                        frequency_mhz: 3600,
                    })
                    .collect(),
            }),
            ..PerformanceBatch::default()
        }
    }

    fn bar_count(node: &UiNode) -> usize {
        node.to_flat_nodes()
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::ProgressBar { .. }))
            .count()
    }

    #[test]
    fn small_trend_uses_fixed_scale_and_medium_gives_bars_the_spare_width() {
        let mut widget = CpuCoresWidget::default();
        for pct in [10.0_f32, 20.0, 15.0] {
            assert!(widget.on_telemetry(&MaskedTelemetryBatch {
                cpu: Some(CpuSnapshot {
                    total_utility_pct: pct,
                    frequency_mhz: 3800,
                    logical_cores: 4,
                }),
                ..MaskedTelemetryBatch::default()
            }));
        }
        assert!(widget.on_performance(&cores(4)));
        // 2×2：與 4×4 相同為固定 0–100% 刻度，20% 就畫在圖高 20% 處（不依峰值放大）
        let small = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Small2x2,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        let points = small
            .iter()
            .find_map(|n| match &n.kind {
                FlatNodeKind::Sparkline { primary, .. } => Some(primary.clone()),
                _ => None,
            })
            .unwrap();
        assert!((points[1] - 0.2).abs() < 0.01, "{points:?}");
        // 4×2：左欄只佔內容寬度，逐核心橫條所在的右欄取得其餘寬度
        let medium = widget.on_render_flat(&FrameContext::for_size(
            WidgetSize::Medium4x2,
            ThemeMode::Dark,
            1.0,
        ));
        let rows: Vec<&FlatUiNode> = medium.iter().filter(|n| n.parent == Some(0)).collect();
        assert_eq!(rows.len(), 2);
        // 標題列橫跨整張卡片：標題在左、邏輯處理器數在右（不再擺在橫條上方、與橫條起點錯開）
        let header: Vec<&str> = medium
            .iter()
            .filter(|n| n.parent == Some(rows[0].id))
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Text { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(header, ["處理器", "4 個邏輯處理器"]);
        let columns: Vec<&FlatUiNode> = medium
            .iter()
            .filter(|n| n.parent == Some(rows[1].id))
            .collect();
        assert_eq!(columns.len(), 2);
        assert!(
            columns[0].style.flex_grow.abs() < f32::EPSILON && columns[1].style.flex_grow > 0.5
        );
        // 右欄只有逐核心橫條列，每一列的起點一致
        assert!(
            medium
                .iter()
                .filter(|n| n.parent == Some(columns[1].id))
                .all(|n| matches!(n.kind, FlatNodeKind::HStack))
        );
    }

    #[test]
    fn renders_every_size_and_buckets_many_cores() {
        let mut widget = CpuCoresWidget::default();
        assert!(widget.on_init("high_load_threshold = 80").is_ok());

        // 尚無資料時顯示佔位而非假數字
        let empty = widget.on_render(&FrameContext::for_size(
            WidgetSize::Small2x2,
            ThemeMode::Dark,
            1.0,
        ));
        assert!(empty.to_flat_nodes().iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, .. } if content == "--"
        )));

        assert!(widget.on_telemetry(&MaskedTelemetryBatch {
            cpu: Some(CpuSnapshot {
                total_utility_pct: 42.0,
                frequency_mhz: 3800,
                logical_cores: 16,
            }),
            ..MaskedTelemetryBatch::default()
        }));
        assert!(widget.on_performance(&cores(16)));

        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let tree = widget.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0));
            let flat = tree.to_flat_nodes();
            // 有逐核心資料時大數字取同一次取樣的核心平均（46.25%），不採 42% 的總量欄位
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::Text { content, .. } if content == "46%"
            )));
            if size != WidgetSize::Small2x2 {
                assert_eq!(bar_count(&tree), 16);
            }
        }

        // 64 個邏輯處理器於 4x2 收斂為最多 32 格
        assert!(widget.on_performance(&cores(64)));
        let medium = widget.on_render(&FrameContext::for_size(
            WidgetSize::Medium4x2,
            ThemeMode::Dark,
            1.0,
        ));
        assert_eq!(bar_count(&medium), 32);
    }

    fn row_labels(widget: &CpuCoresWidget, size: WidgetSize) -> Vec<String> {
        widget
            .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Text { content, size, .. } if (size - 11.0).abs() < 0.01 => {
                    Some(content.replace('\u{2007}', ""))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn compact_bars_carry_core_numbers_and_values() {
        // 4 個核心：4x2 每條橫條左側有編號、右側有百分比
        let mut widget = CpuCoresWidget::default();
        assert!(widget.on_performance(&cores(4)));
        let labels = row_labels(&widget, WidgetSize::Medium4x2);
        for expected in ["1", "2", "3", "4", "0%", "7%", "14%", "21%"] {
            assert!(
                labels.iter().any(|l| l == expected),
                "{expected}: {labels:?}"
            );
        }
        assert_eq!(pad_figures("7%", 4).chars().count(), 4);

        // 16 個核心：每列四條，仍標示該列第一個核心的編號
        assert!(widget.on_performance(&cores(16)));
        let labels = row_labels(&widget, WidgetSize::Medium4x2);
        for expected in ["1", "5", "9", "13"] {
            assert!(
                labels.iter().any(|l| l == expected),
                "{expected}: {labels:?}"
            );
        }
    }

    #[test]
    fn shows_temperature_only_when_reported() {
        let mut widget = CpuCoresWidget::default();
        assert!(widget.on_performance(&cores(4)));
        assert!(!widget.detail_caption().contains('°'));

        // 空清單代表硬體未回報：仍不顯示任何溫度
        let _ = widget.on_performance(&PerformanceBatch {
            thermal_zones: Some(Vec::new()),
            ..PerformanceBatch::default()
        });
        assert!(!widget.detail_caption().contains('°'));

        assert!(widget.on_performance(&PerformanceBatch {
            thermal_zones: Some(vec![
                ThermalZone {
                    name: "TZ00".to_string(),
                    celsius: 48.0,
                },
                ThermalZone {
                    name: "TZ01".to_string(),
                    celsius: 61.4,
                },
            ]),
            ..PerformanceBatch::default()
        }));
        assert!(widget.detail_caption().contains("61°C"));

        assert!(widget.on_config_changed("show_temperature = false").is_ok());
        assert!(!widget.detail_caption().contains('°'));
    }

    fn count_kind(node: &UiNode, pred: &dyn Fn(&UiNode) -> bool) -> usize {
        let own = usize::from(pred(node));
        match node {
            UiNode::VStack { children, .. }
            | UiNode::HStack { children, .. }
            | UiNode::Grid { children, .. } => {
                own + children.iter().map(|c| count_kind(c, pred)).sum::<usize>()
            }
            _ => own,
        }
    }

    #[test]
    fn each_display_style_changes_the_focus_element_at_every_size() {
        let is_ring = |n: &UiNode| matches!(n, UiNode::RingGauge { .. });
        let is_trend =
            |n: &UiNode| matches!(n, UiNode::Sparkline { .. } | UiNode::SparklineStyled { .. });
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let ctx = FrameContext::for_size(size, deskkit_sdk::ThemeMode::Dark, 1.0);
            let mut widget = CpuCoresWidget::default();
            assert!(widget.on_performance(&cores(8)));

            assert!(widget.on_config_changed("display_style = ring").is_ok());
            let ring = widget.on_render(&ctx);
            assert_eq!(count_kind(&ring, &is_ring), 1, "{size:?}");
            assert_eq!(count_kind(&ring, &is_trend), 0, "{size:?}");

            assert!(widget.on_config_changed("display_style = cores").is_ok());
            let grid = widget.on_render(&ctx);
            assert_eq!(count_kind(&grid, &is_ring), 0, "{size:?}");
            // 逐核心風格不畫走勢：和預設風格在每個尺寸都有實質差別
            assert_eq!(count_kind(&grid, &is_trend), 0, "{size:?}");
            // 逐核心風格在任何尺寸都看得到全部 8 個核心
            assert_eq!(bar_count(&grid), 8, "{size:?}");

            // 核心一多，逐核心風格把走勢圖的空間讓給清單
            let mut busy = CpuCoresWidget::default();
            assert!(busy.on_init("display_style = cores").is_ok());
            assert!(busy.on_performance(&cores(32)));
            assert_eq!(count_kind(&busy.on_render(&ctx), &is_trend), 0, "{size:?}");

            // 未知的風格名稱退回預設走勢
            assert!(widget.on_config_changed("display_style = nope").is_ok());
            let mut reference = CpuCoresWidget::default();
            assert!(reference.on_performance(&cores(8)));
            assert_eq!(
                widget.on_render(&ctx).to_flat_nodes(),
                reference.on_render(&ctx).to_flat_nodes(),
                "{size:?}"
            );
        }
    }

    /// 依排版引擎的固定高度估算逐核心風格大尺寸版面的內容高度（DIP）。
    fn estimated_height(root: &UiNode) -> f32 {
        fn has_bar(node: &UiNode, labelled: bool) -> bool {
            match node {
                UiNode::ProgressBar { label, .. } => label.is_empty() != labelled,
                UiNode::VStack { children, .. } | UiNode::HStack { children, .. } => {
                    children.iter().any(|c| has_bar(c, labelled))
                }
                _ => false,
            }
        }
        let UiNode::VStack { children, gap, .. } = root else {
            return f32::MAX;
        };
        let heights: f32 = children
            .iter()
            .map(|child| match child {
                UiNode::Spacer => 0.0,
                UiNode::Text { size, .. } => size * 1.25,
                row if has_bar(row, true) => 30.0,
                row if has_bar(row, false) => 16.0,
                _ => 18.0,
            })
            .sum();
        #[allow(clippy::cast_precision_loss)]
        let gaps = gap * children.len().saturating_sub(1) as f32;
        heights + gaps
    }

    #[test]
    fn cores_style_fits_inside_the_card_for_any_core_count() {
        // 4×4 與 6×4 卡片高 336 DIP，扣掉上下各 16 的內距
        const CONTENT_HEIGHT: f32 = 304.0;
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let ctx = FrameContext::for_size(size, deskkit_sdk::ThemeMode::Dark, 1.0);
            for count in [1, 2, 4, 6, 8, 12, 16, 20, 24, 32, 48, 64, 96, 128] {
                let mut widget = CpuCoresWidget::default();
                assert!(widget.on_init("display_style = cores").is_ok());
                assert!(widget.on_performance(&cores(count)));
                let tree = widget.on_render(&ctx);
                let height = estimated_height(&tree);
                assert!(
                    height <= CONTENT_HEIGHT,
                    "{size:?} {count} cores: {height} DIP"
                );
                // 能含編號列出時一個核心一條；否則格線仍涵蓋全部核心（至多取平均）
                assert!(bar_count(&tree) >= count.min(12), "{size:?} {count}");
            }
        }
    }

    #[test]
    fn trend_style_uses_at_most_four_labelled_rows_on_large_cards() {
        // 頂部列與核心說明列之下最多 4 列含編號橫條，再多改用精簡橫條才不會超出卡片底緣
        for (size, columns) in [(WidgetSize::Large4x4, 2), (WidgetSize::XLarge6x4, 4)] {
            let ctx = FrameContext::for_size(size, deskkit_sdk::ThemeMode::Dark, 1.0);
            for count in [1, 2, 4, 6, 8, 12, 16, 24, 32] {
                let mut widget = CpuCoresWidget::default();
                assert!(widget.on_performance(&cores(count)));
                let flat = widget.on_render(&ctx).to_flat_nodes();
                let labelled = flat
                    .iter()
                    .filter(|n| {
                        matches!(&n.kind, FlatNodeKind::ProgressBar { label, .. } if !label.is_empty())
                    })
                    .count();
                assert!(
                    labelled.div_ceil(columns) <= LABELLED_ROWS_WITH_TREND,
                    "{size:?} {count} cores: {labelled} labelled bars"
                );
                // 核心不多時仍逐一含編號列出
                if count <= columns * LABELLED_ROWS_WITH_TREND {
                    assert_eq!(labelled, count, "{size:?} {count}");
                }
            }
        }
    }

    #[test]
    fn large_trend_chart_uses_fixed_scale_and_is_labelled() {
        let mut widget = CpuCoresWidget::default();
        for pct in [10.0_f32, 40.0, 20.0] {
            widget.total_pct = pct;
            widget.history.push(pct / 100.0);
        }
        let ctx = FrameContext::for_size(WidgetSize::Large4x4, deskkit_sdk::ThemeMode::Dark, 1.0);
        let flat = widget.on_render(&ctx).to_flat_nodes();
        // 頂部列：左欄依序為標題列、焦點數字、峰值說明，右欄只有走勢圖
        let chart_at = flat
            .iter()
            .position(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::Sparkline { .. }))
            .expect("chart");
        let right = flat[chart_at].parent;
        assert_eq!(flat.iter().filter(|n| n.parent == right).count(), 1);
        let top = flat
            .iter()
            .find(|n| Some(n.id) == right)
            .and_then(|n| n.parent);
        assert_eq!(top, Some(1));
        let left = flat.iter().find(|n| n.parent == top).map(|n| n.id);
        let left_items: Vec<&deskkit_sdk::FlatNodeKind> = flat
            .iter()
            .filter(|n| left.is_some() && n.parent == left)
            .map(|n| &n.kind)
            .collect();
        assert_eq!(left_items.len(), 3);
        assert!(matches!(left_items[0], deskkit_sdk::FlatNodeKind::HStack));
        assert!(matches!(
            left_items[1],
            deskkit_sdk::FlatNodeKind::Text { size, .. } if (*size - 36.0).abs() < f32::EPSILON
        ));
        assert!(matches!(
            left_items[2],
            deskkit_sdk::FlatNodeKind::Text { content, .. } if content == "過去 3 秒 · 峰值 40%"
        ));
        let points = match &flat[chart_at].kind {
            deskkit_sdk::FlatNodeKind::Sparkline { primary, .. } => primary.clone(),
            _ => Vec::new(),
        };
        // 固定 0–100% 刻度：峰值 40% 就畫在圖高 40% 處
        assert!((points[1] - 0.4).abs() < 1e-4);
        assert!(points.iter().all(|v| (0.0..=1.0).contains(v)));
        // 9–14% 的小波動貼近圖底，不放大；異常值限制在圖高內
        let mut idle = CpuCoresWidget::default();
        for pct in [9.0_f32, 14.0, 11.0, 250.0] {
            idle.history.push(pct / 100.0);
        }
        let (peak, chart) = idle.fitted_sparkline();
        assert!((peak - 1.0).abs() < 1e-4);
        assert!(matches!(
            chart,
            UiNode::SparklineStyled { ref points, auto_scale: false, grid_lines: 3, .. }
                if (points[1] - 0.14).abs() < 1e-4 && (points[3] - 1.0).abs() < 1e-4
        ));
    }

    #[test]
    fn total_comes_from_the_same_sample_as_the_cores() {
        let mut widget = CpuCoresWidget::default();
        let sample = |pcts: &[f32]| PerformanceBatch {
            cpu_cores: Some(CpuCoresSnapshot {
                cores: pcts
                    .iter()
                    .map(|&utility_pct| CpuCoreSample {
                        utility_pct,
                        frequency_mhz: 3600,
                    })
                    .collect(),
            }),
            ..PerformanceBatch::default()
        };
        let telemetry = |pct: f32| MaskedTelemetryBatch {
            cpu: Some(CpuSnapshot {
                total_utility_pct: pct,
                frequency_mhz: 3800,
                logical_cores: 4,
            }),
            ..MaskedTelemetryBatch::default()
        };
        // 尚無逐核心資料：退回總量欄位
        assert!(widget.on_telemetry(&telemetry(30.0)));
        assert!((widget.total_pct - 30.0).abs() < f32::EPSILON);

        // 同一批次：總量欄位 89%，各核心 13–25%：大數字與走勢都取核心平均 19%
        assert!(widget.on_telemetry(&telemetry(89.0)));
        assert!(widget.on_performance(&sample(&[13.0, 25.0, 17.0, 21.0])));
        assert!((widget.total_pct - 19.0).abs() < 1e-4);
        let history = widget.history.to_ordered_vec();
        assert_eq!(history.len(), 2, "{history:?}");
        assert!((history[1] - 0.19).abs() < 1e-4);
        assert!(history.iter().all(|v| *v < 0.5), "{history:?}");
        assert_eq!(widget.busiest_core(), Some((2, 25.0)));

        // 下一次只有總量欄位抵達：不覆寫核心平均、也不把總量推入走勢
        assert!(widget.on_telemetry(&telemetry(92.0)));
        assert!((widget.total_pct - 19.0).abs() < 1e-4);
        assert_eq!(widget.history.len(), 2);

        // 大數字與峰值說明一致取核心平均
        for size in [WidgetSize::Small2x2, WidgetSize::Large4x4] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let texts: Vec<String> = widget
                .on_render(&ctx)
                .to_flat_nodes()
                .into_iter()
                .filter_map(|n| match n.kind {
                    FlatNodeKind::Text { content, .. } => Some(content),
                    _ => None,
                })
                .collect();
            assert!(texts.iter().any(|t| t == "19%"), "{size:?} {texts:?}");
            assert!(!texts.iter().any(|t| t.contains("89%") || t.contains("92%")));
            assert!(
                texts.iter().any(|t| t.contains("核心 2 · 25%")),
                "{texts:?}"
            );
        }
        assert!(!widget.on_performance(&PerformanceBatch::default()));
    }

    /// 依排版引擎的最小行高估算走勢風格大尺寸版面的內容高度（DIP）：
    /// 頂部列（標題、焦點數字、峰值說明）、核心說明列、逐核心格線（列間至少一個根間距）。
    fn estimated_trend_height(rows: &[UiNode]) -> f32 {
        fn labelled(node: &UiNode) -> bool {
            match node {
                UiNode::ProgressBar { label, .. } => !label.is_empty(),
                UiNode::VStack { children, .. } | UiNode::HStack { children, .. } => {
                    children.iter().any(labelled)
                }
                _ => false,
            }
        }
        let top = 13.0 * 1.25 + 36.0 * 1.25 + 14.0 + 2.0 * 2.0;
        let grid: f32 = rows
            .iter()
            .map(|row| if labelled(row) { 30.0 } else { 16.0 })
            .sum();
        #[allow(clippy::cast_precision_loss)]
        let row_gaps = DETAIL_GAP * rows.len().saturating_sub(1) as f32;
        top + DETAIL_GAP + 14.0 + DETAIL_GAP + grid + row_gaps
    }

    #[test]
    fn large_trend_puts_chart_beside_the_number_and_spreads_the_core_grid() {
        for (size, count, expected_columns, expected_rows) in [
            (WidgetSize::XLarge6x4, 4, 1, 4),
            (WidgetSize::Large4x4, 4, 1, 4),
            (WidgetSize::Large4x4, 8, 2, 4),
            (WidgetSize::XLarge6x4, 16, 4, 4),
        ] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let mut widget = CpuCoresWidget::default();
            assert!(widget.on_performance(&cores(count)));
            let flat = widget.on_render_flat(&ctx);
            let children_of = |pid: u32| -> Vec<&FlatUiNode> {
                flat.iter().filter(|n| n.parent == Some(pid)).collect()
            };
            // 根節點：頂部列、核心說明列、逐核心格線
            let root = children_of(0);
            assert_eq!(root.len(), 3, "{size:?} {count}");
            // 頂部列兩欄：左欄只佔內容寬度，右欄為走勢圖
            let columns = children_of(root[0].id);
            assert_eq!(columns.len(), 2);
            assert!(columns[0].style.flex_grow.abs() < f32::EPSILON);
            assert!(columns[1].style.flex_grow > 0.5);
            assert!(matches!(
                children_of(columns[1].id).first().map(|n| &n.kind),
                Some(FlatNodeKind::Sparkline { .. })
            ));
            // 格線各列之間以彈性間隔均分剩餘高度
            let grid = children_of(root[2].id);
            assert_eq!(grid.len(), expected_rows * 2 - 1, "{size:?} {count}");
            for (idx, item) in grid.iter().enumerate() {
                assert_eq!(matches!(item.kind, FlatNodeKind::Spacer), idx % 2 == 1);
            }
            assert_eq!(
                children_of(grid[0].id).len(),
                expected_columns,
                "{size:?} {count}"
            );
            assert_eq!(bar_count(&widget.on_render(&ctx)), count);
        }

        // 任何核心數都放得進卡片內容高度（336 − 上下內距 16）
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let columns = if size == WidgetSize::Large4x4 { 2 } else { 4 };
            for count in [1, 2, 4, 6, 8, 12, 16, 20, 24, 32, 48, 64, 128] {
                let mut widget = CpuCoresWidget::default();
                assert!(widget.on_performance(&cores(count)));
                let rows = widget.trend_rows(columns);
                let height = estimated_trend_height(&rows);
                assert!(
                    height <= 336.0 - DETAIL_PADDING * 2.0,
                    "{size:?} {count} cores: {height} DIP"
                );
            }
        }
    }
}
