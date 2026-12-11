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
/// 4×4 與 6×4 走勢風格（含焦點數字與走勢圖）最多放幾列含編號的逐核心橫條。
const LABELLED_ROWS_WITH_TREND: usize = 3;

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
    total_pct: f32,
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
/// 大尺寸走勢圖縱軸的最小滿刻度（比例）：閒置時的細微波動不會被放大成滿版鋸齒。
const TREND_MIN_SCALE: f32 = 0.25;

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

    /// 頻率與溫度（有回報時）組成的註解文字。
    fn detail_caption(&self) -> String {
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
        if parts.is_empty() {
            self.count_caption()
        } else {
            parts.join(" · ")
        }
    }

    fn count_caption(&self) -> String {
        if self.cores.is_empty() {
            "等待資料".to_string()
        } else {
            format!("{} 個邏輯處理器", self.cores.len())
        }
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
            color: SemanticColor::Primary,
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
                format!("過去 60 秒 · 峰值 {:.0}%", peak * 100.0),
                11.0,
                true,
            ),
            chart,
        ]
    }

    /// 縱軸依近 60 秒峰值縮放的走勢圖（滿刻度為峰值 1.15 倍、下限 25%）：
    /// 折線撐滿圖高而不是貼在底部，線下的漸層填色才看得見；回傳 `(峰值比例, 走勢圖)`。
    fn fitted_sparkline(&self) -> (f32, UiNode) {
        let history = self.history.to_ordered_vec();
        let peak = history
            .iter()
            .copied()
            .filter(|v| v.is_finite())
            .fold(0.0_f32, f32::max)
            .clamp(0.0, 1.0);
        let scale = (peak * 1.15).clamp(TREND_MIN_SCALE, 1.0);
        let chart = UiNode::Sparkline {
            points: history
                .iter()
                .map(|v| (v / scale).clamp(0.0, 1.0))
                .collect(),
            secondary: None,
            auto_scale: false,
            color: self.load_color(self.total_pct),
        };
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
                // 與 4×4 相同的峰值縮放：折線不貼底，線下漸層填色清楚可見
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
                self.focus_number(40.0),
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
            children.push(self.focus_number(40.0));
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

    /// 4×4 與 6×4 共用版面：標題列、焦點數字、走勢圖（吸收剩餘高度）、逐核心橫條列。
    /// `columns` 為逐核心清單欄數，核心數不超過 `columns * 3` 時顯示編號與數值。
    fn render_detail(&self, columns: usize) -> UiNode {
        if self.style == CpuStyle::Cores {
            return self.render_cores_detail(columns);
        }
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
        match self.style {
            CpuStyle::Trend => {
                children.push(self.focus_number(40.0));
                children.extend(self.fitted_trend());
            }
            CpuStyle::Ring | CpuStyle::Cores => children.push(self.ring()),
        }
        children.push(UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                UiNode::caption(self.count_caption(), 11.0, true),
                UiNode::Spacer,
                UiNode::caption(busiest, 11.0, true),
            ],
        });
        // 含編號的橫條每列 30 DIP：與焦點數字、走勢圖同在 336 DIP 的卡片上最多放 3 列，
        // 再多就改用每列 16 DIP 的精簡橫條（16 核心在 6×4 排 4 列含編號橫條會超出卡片底緣）
        if self.cores.len() <= columns * LABELLED_ROWS_WITH_TREND {
            children.extend(self.labelled_rows(columns));
        } else {
            children.extend(self.compact_rows(4, 8));
        }
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children,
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
        self.total_pct = cpu.total_utility_pct.clamp(0.0, 100.0);
        self.has_total = true;
        self.frequency_mhz = cpu.frequency_mhz;
        self.history.push(self.total_pct / 100.0);
        true
    }

    fn on_performance(&mut self, batch: &PerformanceBatch) -> bool {
        let mut dirty = false;
        if let Some(ref snapshot) = batch.cpu_cores {
            self.cores.clone_from(&snapshot.cores);
            // 未取得整體使用率時，以各核心平均值作為整體負載
            if !self.has_total && !self.cores.is_empty() {
                #[allow(clippy::cast_precision_loss)]
                let avg =
                    self.cores.iter().map(|c| c.utility_pct).sum::<f32>() / self.cores.len() as f32;
                self.total_pct = avg.clamp(0.0, 100.0);
                self.history.push(self.total_pct / 100.0);
            }
            if self.frequency_mhz == 0 {
                self.frequency_mhz = self
                    .cores
                    .iter()
                    .map(|c| c.frequency_mhz)
                    .max()
                    .unwrap_or(0);
            }
            dirty = true;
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
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        if ctx.size == WidgetSize::Medium4x2 && self.style == CpuStyle::Trend {
            // 根節點之下：標題列、兩欄橫列；左欄是兩欄橫列的第一個直欄
            let root = flat.first().map(|n| n.id);
            let columns = flat
                .iter()
                .filter(|n| n.parent == root && matches!(n.kind, FlatNodeKind::HStack))
                .nth(1)
                .map(|n| n.id);
            if let Some(left) = flat
                .iter_mut()
                .find(|n| columns.is_some() && n.parent == columns)
            {
                left.style.flex_grow = 0.0;
            }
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
    fn small_trend_is_peak_scaled_and_medium_gives_bars_the_spare_width() {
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
        // 2×2：與 4×4 相同以峰值縮放（下限 25% 滿刻度），20% 的峰值畫在圖高 80% 處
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
        assert!((points[1] - 0.8).abs() < 0.01, "{points:?}");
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
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::Text { content, .. } if content == "42%"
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
        let is_trend = |n: &UiNode| matches!(n, UiNode::Sparkline { .. });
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
    fn trend_style_uses_at_most_three_labelled_rows_on_large_cards() {
        // 版面稽核以 16 核心示意資料發現：6×4 排 4 列含編號橫條時最後一列超出卡片底緣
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
    fn large_trend_chart_is_scaled_to_recent_peak_and_labelled() {
        let mut widget = CpuCoresWidget::default();
        for pct in [10.0_f32, 40.0, 20.0] {
            widget.total_pct = pct;
            widget.history.push(pct / 100.0);
        }
        let ctx = FrameContext::for_size(WidgetSize::Large4x4, deskkit_sdk::ThemeMode::Dark, 1.0);
        let flat = widget.on_render(&ctx).to_flat_nodes();
        // 焦點數字、峰值說明、走勢圖依序相鄰（說明緊貼圖上緣）
        let chart_at = flat
            .iter()
            .position(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::Sparkline { .. }))
            .expect("chart");
        assert!(matches!(
            &flat[chart_at - 1].kind,
            deskkit_sdk::FlatNodeKind::Text { content, .. } if content == "過去 60 秒 · 峰值 40%"
        ));
        assert!(matches!(
            &flat[chart_at - 2].kind,
            deskkit_sdk::FlatNodeKind::Text { size, .. } if (*size - 40.0).abs() < f32::EPSILON
        ));
        let points = match &flat[chart_at].kind {
            deskkit_sdk::FlatNodeKind::Sparkline { primary, .. } => primary.clone(),
            _ => Vec::new(),
        };
        // 峰值 40% → 滿刻度 46%，頂點約在圖高 87%
        assert!((points[1] - 0.4 / 0.46).abs() < 1e-4);
        assert!(points.iter().all(|v| (0.0..=1.0).contains(v)));
    }
}
