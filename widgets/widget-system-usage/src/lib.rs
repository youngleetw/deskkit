//! 官方內建小工具：系統使用量（CPU / GPU + VRAM / RAM 綜合與單獨顯示＋60 秒平滑歷史走勢曲線）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FlatUiNode, FrameContext, MaskedTelemetryBatch, RingBuffer, SemanticColor, UiNode, Widget,
    WidgetSize, host_open_uri,
};

const HISTORY_LEN: usize = 60;
/// CPU 的基本色：圓環、進度條與走勢圖（強調藍）。
const CPU_COLOR: SemanticColor = SemanticColor::Accent;
/// GPU 的基本色：與 CPU 同為強調藍，三個指標只靠標籤區分（綠色保留給「充電／正常」等語意）。
const GPU_COLOR: SemanticColor = SemanticColor::Accent;
/// 記憶體的基本色：強調藍。
const RAM_COLOR: SemanticColor = SemanticColor::Accent;
/// 未設定時的高負載門檻（%）：達到此值圓環與進度條轉為警示紅。
const DEFAULT_HIGH_LOAD_THRESHOLD: f32 = 90.0;
/// 偏高負載門檻（%）：達到此值（且未達高負載門檻）時圓環與進度條轉為警告橘。
const WARNING_LOAD_PCT: f32 = 80.0;
/// 載入狀態的佔位文字：收到第一筆遙測前內容區顯示它（`DESIGN_SYSTEM` §11「載入中」：不得用 0 或空值冒充）。
const WAITING_LABEL: &str = "等待資料";

/// 系統使用量顯示模式（綜合三指標，或單獨顯示 CPU／GPU／RAM）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemDisplayMode {
    /// 綜合顯示 CPU、GPU 與 RAM
    All,
    /// 僅顯示 CPU
    CpuOnly,
    /// 僅顯示 GPU 與 VRAM
    GpuOnly,
    /// 僅顯示 RAM
    RamOnly,
}

impl SystemDisplayMode {
    fn from_str_opt(s: &str) -> Self {
        match s.trim() {
            "cpu" => Self::CpuOnly,
            "gpu" => Self::GpuOnly,
            "ram" => Self::RamOnly,
            _ => Self::All,
        }
    }

    const fn next(self) -> Self {
        match self {
            Self::All => Self::CpuOnly,
            Self::CpuOnly => Self::GpuOnly,
            Self::GpuOnly => Self::RamOnly,
            Self::RamOnly => Self::All,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChartStyle {
    Rings,
    Bars,
    SparklineCombo,
}

/// 系統使用量小工具實例狀態。
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)]
pub struct SystemUsageWidget {
    config_memory: deskkit_sdk::ConfigMemory,
    cpu_pct: f32,
    cpu_freq_mhz: u32,
    cpu_cores: u16,
    gpu_pct: f32,
    gpu_available: bool,
    gpu_vram_used_gib: f32,
    gpu_vram_total_gib: f32,
    gpu_name: String,
    ram_pct: f32,
    ram_used_gib: f32,
    ram_total_gib: f32,
    ram_avail_gib: f32,
    battery_pct: Option<u8>,
    ac_powered: bool,
    cpu_history: RingBuffer<f32, HISTORY_LEN>,
    gpu_history: RingBuffer<f32, HISTORY_LEN>,
    ram_history: RingBuffer<f32, HISTORY_LEN>,
    active_size: WidgetSize,
    display_mode: SystemDisplayMode,
    chart_style: ChartStyle,
    show_freq: bool,
    high_load_threshold: f32,
    /// 是否已收到至少一筆「目前顯示模式」指標的遙測；`false` 為載入狀態。
    /// 模式切換時以 [`Self::mode_indicator_seen`] 重評（守則 12：無硬體的模式不以 0% 冒充）。
    data_received: bool,
    /// 是否收過 CPU 遙測（模式切換重評用）
    cpu_seen: bool,
    /// 是否收過記憶體遙測（模式切換重評用）
    ram_seen: bool,
}

/// 可被卡片動作改變的設定鍵：只在設定值與上次收到的不同時才套用（見 `deskkit_sdk::ConfigMemory`），
/// 宿主推送內容沒變的完整設定時，不把卡片上切換過的狀態改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &["display_mode", "chart_style"];

impl Default for SystemUsageWidget {
    fn default() -> Self {
        Self {
            config_memory: deskkit_sdk::ConfigMemory::default(),
            cpu_pct: 0.0,
            cpu_freq_mhz: 0,
            cpu_cores: 0,
            gpu_pct: 0.0,
            gpu_available: false,
            gpu_vram_used_gib: 0.0,
            gpu_vram_total_gib: 0.0,
            gpu_name: "GPU".to_string(),
            cpu_seen: false,
            ram_seen: false,
            ram_pct: 0.0,
            ram_used_gib: 0.0,
            ram_total_gib: 0.0,
            ram_avail_gib: 0.0,
            battery_pct: None,
            ac_powered: true,
            cpu_history: RingBuffer::new(),
            gpu_history: RingBuffer::new(),
            ram_history: RingBuffer::new(),
            active_size: WidgetSize::Medium4x2,
            display_mode: SystemDisplayMode::All,
            chart_style: ChartStyle::Rings,
            show_freq: true,
            high_load_threshold: DEFAULT_HIGH_LOAD_THRESHOLD,
            data_received: false,
        }
    }
}

impl SystemUsageWidget {
    /// 設定目前顯示尺寸（供 `on_telemetry` 精準判斷 Sparkline 是否需每 tick 標記 dirty）。
    pub const fn set_active_size(&mut self, size: WidgetSize) {
        self.active_size = size;
    }

    fn apply_config(&mut self, config: &str) {
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "display_mode" => {
                        self.display_mode = SystemDisplayMode::from_str_opt(val);
                        // 模式切換：以快取指標在場性重評鎖存（最終評審 P2）——
                        // 新模式指標已有遙測則立即恢復渲染，無硬體則留在「等待資料」
                        self.data_received = self.mode_indicator_seen();
                    }
                    "chart_style" => {
                        self.chart_style = match val {
                            "bars" => ChartStyle::Bars,
                            "sparkline_combo" => ChartStyle::SparklineCombo,
                            _ => ChartStyle::Rings,
                        };
                    }
                    "show_freq" => self.show_freq = val == "true" || val == "1",
                    "high_load_threshold" => {
                        if let Ok(parsed) = val.parse::<f32>() {
                            self.high_load_threshold = parsed.clamp(50.0, 99.0);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// 圓環與進度條的語意色：平時為基本色（強調藍），達 80% 轉警告橘，達高負載門檻轉警示紅。
    /// 門檻設定在 80% 以下時以設定為準：達門檻即為紅色，不出現橘色階段。
    fn metric_color(&self, pct: f32, base: SemanticColor) -> SemanticColor {
        if pct >= self.high_load_threshold {
            SemanticColor::Danger
        } else if pct >= WARNING_LOAD_PCT {
            SemanticColor::Warning
        } else {
            base
        }
    }

    /// 處理器明細（如 `2.97 GHz · 16 核心`；時脈固定兩位小數，與「處理器核心」一致）；無資料時為空字串。
    fn cpu_detail(&self) -> String {
        let mut parts = Vec::with_capacity(2);
        if self.show_freq && self.cpu_freq_mhz > 0 {
            #[allow(clippy::cast_precision_loss)]
            let ghz = (self.cpu_freq_mhz as f32) / 1000.0;
            parts.push(format!("{ghz:.2} GHz"));
        }
        if self.cpu_cores > 0 {
            parts.push(format!("{} 核心", self.cpu_cores));
        }
        parts.join(" · ")
    }

    /// 顯示記憶體用量（如 `0.5 / 4.0 GB`）；無 VRAM 資料時回傳顯示卡名稱。
    fn gpu_detail(&self) -> String {
        if self.gpu_vram_total_gib > 0.1 {
            format!(
                "{:.1} / {:.1} GB",
                self.gpu_vram_used_gib, self.gpu_vram_total_gib
            )
        } else if self.gpu_available {
            self.gpu_name.clone()
        } else {
            String::new()
        }
    }

    /// 記憶體用量（如 `3.6 / 8.0 GB`；以 1024 進位計算、沿用 Windows 的 GB 標示）；無資料時為空字串。
    fn ram_detail(&self) -> String {
        if self.ram_total_gib > 0.1 {
            format!("{:.1} / {:.1} GB", self.ram_used_gib, self.ram_total_gib)
        } else {
            String::new()
        }
    }

    /// 圓環比例：有負載時至少畫出 2% 的弧，避免極低比例只剩一顆圓點。
    fn ring_ratio(pct: f32) -> f32 {
        if pct > 0.0 {
            (pct / 100.0).clamp(0.02, 1.0)
        } else {
            0.0
        }
    }

    fn metric_ring(label: &str, pct: f32, value_text: String, color: SemanticColor) -> UiNode {
        UiNode::RingGauge {
            label: label.to_string(),
            ratio: Self::ring_ratio(pct),
            value_text,
            color,
        }
    }

    fn metric_bar(label: &str, pct: f32, value_text: String, color: SemanticColor) -> UiNode {
        UiNode::ProgressBar {
            label: label.to_string(),
            ratio: (pct / 100.0).clamp(0.0, 1.0),
            value_text,
            color,
        }
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn render_single_metric(
        &self,
        size: WidgetSize,
        short_title: &str,
        title: String,
        sub_meta: String,
        pct: f32,
        history: &[f32],
        extra_bar: Option<(String, f32, String)>,
        base: SemanticColor,
    ) -> UiNode {
        let color = self.metric_color(pct, base);
        let pct_text = format!("{pct:.0}%");
        let ring = |label: String| UiNode::RingGauge {
            label,
            ratio: Self::ring_ratio(pct),
            value_text: pct_text.clone(),
            color,
        };
        // 走勢圖帶面積填色與水平參考格線：維持基本色，高負載只讓圓環與進度條變色
        let chart = UiNode::Sparkline {
            points: fit_series(history).0,
            secondary: None,
            auto_scale: false,
            color: base,
        }
        .with_grid_lines(
            if matches!(size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4) {
                3
            } else {
                2
            },
        );
        let extra = extra_bar.map(|(bar_label, bar_ratio, bar_val)| UiNode::ProgressBar {
            label: bar_label,
            ratio: bar_ratio.clamp(0.0, 1.0),
            value_text: bar_val,
            color,
        });

        match size {
            // 標題在左上，其下單一圓環（名稱已是標題，圓環下不再重複）
            WidgetSize::Small2x2 => UiNode::VStack {
                gap: 6.0,
                padding: 16.0,
                children: vec![title_text(short_title.to_string()), ring(String::new())],
            },
            // 與其他小工具的 4x2 一致：左圓環、右側標題 + 明細 + 走勢圖（兩欄等高）
            WidgetSize::Medium4x2 => UiNode::HStack {
                gap: 16.0,
                padding: 16.0,
                children: vec![
                    UiNode::VStack {
                        gap: 0.0,
                        padding: 0.0,
                        children: vec![ring(String::new())],
                    },
                    UiNode::VStack {
                        gap: 2.0,
                        padding: 0.0,
                        children: vec![
                            title_text(short_title.to_string()),
                            UiNode::caption(sub_meta, 11.0, true),
                            chart,
                        ],
                    },
                ],
            },
            WidgetSize::Large4x4 => {
                let mut header = vec![title_text(title), UiNode::Spacer];
                // 已有明細條時不在標題列重複同一組數字
                if extra.is_none() {
                    header.push(UiNode::caption(sub_meta, 11.0, true));
                }
                let mut children = vec![
                    UiNode::HStack {
                        gap: 8.0,
                        padding: 0.0,
                        children: header,
                    },
                    // 圓環置於橫列內，與下方走勢圖均分剩餘高度
                    UiNode::HStack {
                        gap: 0.0,
                        padding: 0.0,
                        children: vec![ring(String::new())],
                    },
                    chart,
                ];
                children.extend(extra);
                UiNode::VStack {
                    gap: 10.0,
                    padding: 16.0,
                    children,
                }
            }
            WidgetSize::XLarge6x4 => {
                let mut left = vec![title_text(title)];
                if extra.is_none() && !sub_meta.is_empty() {
                    left.push(UiNode::caption(sub_meta, 11.0, true));
                }
                left.push(ring(String::new()));
                // 走勢圖撐滿右欄：縱軸固定 0–100%，標籤緊貼圖上緣並註明近 60 秒峰值
                let (points, peak) = fit_series(history);
                let mut right = vec![
                    UiNode::caption(trend_caption(short_title, peak), 11.0, true),
                    UiNode::Sparkline {
                        points,
                        secondary: None,
                        auto_scale: false,
                        color: base,
                    }
                    .with_grid_lines(3),
                ];
                right.extend(extra);
                UiNode::HStack {
                    gap: 16.0,
                    padding: 16.0,
                    children: vec![
                        UiNode::VStack {
                            gap: 6.0,
                            padding: 0.0,
                            children: left,
                        },
                        UiNode::v_divider(),
                        UiNode::VStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: right,
                        },
                    ],
                }
            }
        }
    }

    /// 載入狀態（`DESIGN_SYSTEM` §11「載入中」）：收到第一筆遙測前，保留各尺寸的卡片標題與版面骨架，
    /// 內容區以「等待資料」說明與「--」佔位取代數值，不用 0% 冒充系統閒置。
    #[allow(clippy::too_many_lines)]
    fn render_loading(&self, size: WidgetSize) -> UiNode {
        let title = match self.display_mode {
            SystemDisplayMode::All => "系統",
            SystemDisplayMode::CpuOnly => "CPU",
            SystemDisplayMode::GpuOnly => "GPU",
            SystemDisplayMode::RamOnly => "記憶體",
        };
        let waiting = || UiNode::caption(WAITING_LABEL, 11.0, false);
        // 佔位圓環：無負載色階（還沒收到資料），數值以「--」呈現（與「記憶體」「顯示卡監測」同寫法）
        let placeholder_ring = |label: &str| UiNode::RingGauge {
            label: label.to_string(),
            ratio: 0.0,
            value_text: "--".to_string(),
            color: CPU_COLOR,
        };
        let empty_chart = UiNode::Sparkline {
            points: Vec::new(),
            secondary: None,
            auto_scale: false,
            color: CPU_COLOR,
        }
        .with_grid_lines(3);
        match size {
            // 2×2：標題在上，內容區一行「等待資料」
            WidgetSize::Small2x2 => UiNode::VStack {
                gap: 6.0,
                padding: 16.0,
                children: vec![title_text(title.to_string()), waiting()],
            },
            // 4×2 綜合模式：標題 + 三顆佔位圓環（與圓環樣式的正常版面同骨架）
            WidgetSize::Medium4x2 if self.display_mode == SystemDisplayMode::All => {
                UiNode::VStack {
                    gap: 6.0,
                    padding: 16.0,
                    children: vec![
                        title_text(title.to_string()),
                        waiting(),
                        UiNode::HStack {
                            gap: 12.0,
                            padding: 0.0,
                            children: vec![
                                placeholder_ring("CPU"),
                                placeholder_ring("GPU"),
                                placeholder_ring("RAM"),
                            ],
                        },
                    ],
                }
            }
            // 4×2 其餘模式：左欄佔位圓環、右欄標題與「等待資料」（與單一指標版面同骨架）
            WidgetSize::Medium4x2 => UiNode::HStack {
                gap: 16.0,
                padding: 16.0,
                children: vec![
                    UiNode::VStack {
                        gap: 0.0,
                        padding: 0.0,
                        children: vec![placeholder_ring("")],
                    },
                    UiNode::VStack {
                        gap: 2.0,
                        padding: 0.0,
                        children: vec![title_text(title.to_string()), waiting()],
                    },
                ],
            },
            // 4×4 綜合模式：標題 + 三顆佔位圓環 + 空走勢圖（圓環列與走勢圖的骨架與正常版面一致）
            WidgetSize::Large4x4 if self.display_mode == SystemDisplayMode::All => UiNode::VStack {
                gap: 8.0,
                padding: 16.0,
                children: vec![
                    title_text(title.to_string()),
                    waiting(),
                    UiNode::HStack {
                        gap: 12.0,
                        padding: 0.0,
                        children: vec![
                            placeholder_ring("CPU"),
                            placeholder_ring("GPU"),
                            placeholder_ring("RAM"),
                        ],
                    },
                    UiNode::divider(),
                    UiNode::VStack {
                        gap: 4.0,
                        padding: 0.0,
                        children: vec![self.trend_header(), empty_chart],
                    },
                ],
            },
            // 4×4 其餘模式：標題列（右側「等待資料」）+ 佔位圓環 + 空走勢圖
            WidgetSize::Large4x4 => UiNode::VStack {
                gap: 10.0,
                padding: 16.0,
                children: vec![
                    UiNode::HStack {
                        gap: 8.0,
                        padding: 0.0,
                        children: vec![
                            title_text(title.to_string()),
                            UiNode::Spacer,
                            UiNode::caption(WAITING_LABEL, 11.0, true),
                        ],
                    },
                    UiNode::HStack {
                        gap: 0.0,
                        padding: 0.0,
                        children: vec![placeholder_ring("")],
                    },
                    empty_chart,
                ],
            },
            // 6×4 綜合模式：與正常版面同為三欄（圓環、名稱明細、走勢圖），數值與明細以佔位呈現
            WidgetSize::XLarge6x4 if self.display_mode == SystemDisplayMode::All => self
                .render_all_xlarge([
                    (
                        "CPU",
                        WAITING_LABEL.to_string(),
                        0.0,
                        "--".to_string(),
                        CPU_COLOR,
                        Vec::new(),
                    ),
                    (
                        "GPU",
                        WAITING_LABEL.to_string(),
                        0.0,
                        "--".to_string(),
                        GPU_COLOR,
                        Vec::new(),
                    ),
                    (
                        "記憶體",
                        WAITING_LABEL.to_string(),
                        0.0,
                        "--".to_string(),
                        RAM_COLOR,
                        Vec::new(),
                    ),
                ]),
            // 6×4 其餘模式：左欄標題、「等待資料」與佔位圓環，右欄空走勢圖
            WidgetSize::XLarge6x4 => UiNode::HStack {
                gap: 16.0,
                padding: 16.0,
                children: vec![
                    UiNode::VStack {
                        gap: 6.0,
                        padding: 0.0,
                        children: vec![
                            title_text(title.to_string()),
                            waiting(),
                            placeholder_ring(""),
                        ],
                    },
                    UiNode::v_divider(),
                    UiNode::VStack {
                        gap: 8.0,
                        padding: 0.0,
                        children: vec![empty_chart],
                    },
                ],
            },
        }
    }
}

impl SystemUsageWidget {
    /// 目前顯示模式的指標是否已有遙測（以快取在場性判斷；模式切換時重評 `data_received` 用）。
    fn mode_indicator_seen(&self) -> bool {
        match self.display_mode {
            SystemDisplayMode::CpuOnly => self.cpu_seen,
            SystemDisplayMode::GpuOnly => self.gpu_available,
            SystemDisplayMode::RamOnly => self.ram_seen,
            SystemDisplayMode::All => self.cpu_seen || self.gpu_available || self.ram_seen,
        }
    }

    /// 綜合模式走勢圖：只畫 CPU 一條線（縱軸固定 0–100%），由 [`Self::trend_header`] 標明「CPU · 60 秒」。
    ///
    /// 不畫雙線：引擎把次折線固定畫成綠色，與「GPU 不用綠色」的配色衝突，兩條同色線又無法區分。
    fn cpu_chart(&self) -> UiNode {
        UiNode::Sparkline {
            points: fit_series(&self.cpu_history.to_ordered_vec()).0,
            secondary: None,
            auto_scale: false,
            // 面積填色維持 CPU 基本色；負載警示只由圓環與進度條變色表達
            color: CPU_COLOR,
        }
        .with_grid_lines(3)
    }

    /// 走勢圖標頭：左側「CPU · 60 秒」寫明這條線是哪個指標，右側為近 60 秒峰值。
    fn trend_header(&self) -> UiNode {
        let history = self.cpu_history.to_ordered_vec();
        let mut header = vec![
            UiNode::caption(CPU_TREND_LABEL, 11.0, false),
            UiNode::Spacer,
        ];
        if !history.is_empty() {
            header.push(UiNode::caption(
                format!("峰值 {:.0}%", series_peak(&history) * 100.0),
                11.0,
                true,
            ));
        }
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: header,
        }
    }
}

/// 綜合模式走勢圖的標籤：寫明這條線是 CPU、涵蓋近 60 秒。
const CPU_TREND_LABEL: &str = "CPU · 60 秒";

/// 將 `0.0..=1.0` 的使用率比例以固定 0–100% 刻度輸出（搭配 `auto_scale: false`）：
/// 低使用率就貼近圖底，不放大成佔滿圖高的起伏。
///
/// 回傳 `(折線資料, 近 60 秒峰值比例)`。
fn fit_series(values: &[f32]) -> (Vec<f32>, f32) {
    let points = values.iter().map(|v| v.clamp(0.0, 1.0)).collect();
    (points, series_peak(values))
}

/// 序列中的最大有限值（比例，限制於 `0.0..=1.0`）。
fn series_peak(values: &[f32]) -> f32 {
    values
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(0.0_f32, f32::max)
        .clamp(0.0, 1.0)
}

/// 走勢圖標籤：時間範圍與近 60 秒峰值，並寫明是哪個指標的峰值（如「CPU 峰值 43%」）。
fn trend_caption(metric: &str, peak: f32) -> String {
    // 英文縮寫與「峰值」之間留空格；中文名稱（如「記憶體」）直接相連
    let sep = if metric.is_ascii() { " " } else { "" };
    format!("過去 60 秒 · {metric}{sep}峰值 {:.0}%", peak * 100.0)
}

/// 卡片標題（13 / 600 主文字色）。
fn title_text(content: String) -> UiNode {
    UiNode::Text {
        content,
        size: 13.0,
        weight: 600,
        color: SemanticColor::Secondary,
        tabular_nums: false,
        ellipsis: true,
    }
}

/// 「標籤 …… 數值」明細列（純文字標籤，不帶前置圖示）。
fn detail_row(label: &str, value: String) -> UiNode {
    UiNode::HStack {
        gap: 8.0,
        padding: 0.0,
        children: vec![
            UiNode::caption(label, 12.0, false),
            UiNode::Spacer,
            UiNode::Text {
                content: value,
                size: 12.0,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: true,
                ellipsis: false,
            },
        ],
    }
}

impl Widget for SystemUsageWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.system-usage"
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
        match action_id {
            "cycle_mode" => {
                self.display_mode = self.display_mode.next();
                // 模式切換：以快取指標在場性重評鎖存，避免舊模式的資料讓新模式以 0% 冒充（最終評審 P2）
                self.data_received = self.mode_indicator_seen();
                true
            }
            "cycle_chart" => {
                self.chart_style = match self.chart_style {
                    ChartStyle::Rings => ChartStyle::Bars,
                    ChartStyle::Bars => ChartStyle::SparklineCombo,
                    ChartStyle::SparklineCombo => ChartStyle::Rings,
                };
                true
            }
            "open_taskmgr" => {
                let _ = host_open_uri("deskkit-action://system/taskmgr");
                false
            }
            _ => false,
        }
    }

    fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        // 首筆「含目前顯示模式指標」的遙測：離開載入狀態，必須重繪一次。
        // 依顯示模式過濾：無 GPU 硬體的機器送 gpu=None，若用「任一指標」判斷，
        // GpuOnly 模式會以 0% 冒充「沒有資料」（守則 12：無硬體不要顯示 0）；
        // 模式指標一直缺席就留在「等待資料」，比假 0% 誠實。
        let first_data = !self.data_received
            && match self.display_mode {
                SystemDisplayMode::CpuOnly => batch.cpu.is_some(),
                SystemDisplayMode::GpuOnly => batch.gpu.is_some(),
                SystemDisplayMode::RamOnly => batch.memory.is_some(),
                SystemDisplayMode::All => {
                    batch.cpu.is_some() || batch.gpu.is_some() || batch.memory.is_some()
                }
            };
        self.data_received |= first_data;

        let prev_cpu = self.cpu_pct.round();
        let prev_freq = self.cpu_freq_mhz / 200;
        let prev_graphics = self.gpu_pct.round();
        let prev_ram = self.ram_pct.round();
        let prev_bat = self.battery_pct;

        if let Some(ref cpu) = batch.cpu {
            self.cpu_seen = true;
            // 不做平滑：直接顯示宿主回報的最新總量取樣（本小工具沒有逐核心資料權限，一律用總量），
            // 與「處理器核心」在無逐核心資料時的主數字同一定義；走勢圖與 60 秒峰值也用同一序列，
            // 峰值不會低於畫面上出現過的數字（同 GPU、記憶體）
            self.cpu_pct = cpu.total_utility_pct.clamp(0.0, 100.0);
            self.cpu_freq_mhz = cpu.frequency_mhz;
            self.cpu_cores = cpu.logical_cores;
            self.cpu_history.push(self.cpu_pct / 100.0);
        }

        if let Some(ref gpu) = batch.gpu {
            self.gpu_available = true;
            // 不做平滑：與「顯示卡監測」的主數字同一定義（最忙碌引擎類型的使用率、同一筆樣本），
            // 兩個小工具並排時數字與 60 秒峰值完全一致
            self.gpu_pct = gpu.utilization_pct.clamp(0.0, 100.0);
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            {
                const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
                self.gpu_vram_used_gib = ((gpu.vram_used_bytes as f64) / GIB) as f32;
                self.gpu_vram_total_gib = ((gpu.vram_total_bytes as f64) / GIB) as f32;
            }
            if !gpu.adapter_name.is_empty() {
                self.gpu_name.clone_from(&gpu.adapter_name);
            }
            self.gpu_history.push(self.gpu_pct / 100.0);
        }

        if let Some(ref mem) = batch.memory {
            self.ram_seen = true;
            self.ram_pct = mem.used_pct.clamp(0.0, 100.0);
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            {
                const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
                self.ram_used_gib = ((mem.used_bytes as f64) / GIB) as f32;
                self.ram_total_gib = ((mem.total_bytes as f64) / GIB) as f32;
                self.ram_avail_gib = ((mem.available_bytes as f64) / GIB) as f32;
            }
            self.ram_history.push(self.ram_pct / 100.0);
        }

        if let Some(ref bat) = batch.battery {
            self.battery_pct = bat.percent;
            self.ac_powered = bat.ac_powered;
        }

        let has_scrolling_sparkline = match self.display_mode {
            SystemDisplayMode::All => match self.active_size {
                WidgetSize::Large4x4 => batch.cpu.is_some(),
                WidgetSize::Medium4x2 => {
                    self.chart_style == ChartStyle::SparklineCombo && batch.cpu.is_some()
                }
                WidgetSize::XLarge6x4 => {
                    batch.cpu.is_some() || batch.gpu.is_some() || batch.memory.is_some()
                }
                WidgetSize::Small2x2 => false,
            },
            SystemDisplayMode::CpuOnly => {
                !matches!(self.active_size, WidgetSize::Small2x2) && batch.cpu.is_some()
            }
            SystemDisplayMode::GpuOnly => {
                !matches!(self.active_size, WidgetSize::Small2x2) && batch.gpu.is_some()
            }
            SystemDisplayMode::RamOnly => {
                !matches!(self.active_size, WidgetSize::Small2x2) && batch.memory.is_some()
            }
        };

        has_scrolling_sparkline
            || first_data
            || (self.cpu_pct.round() - prev_cpu).abs() >= 1.0
            || (self.cpu_freq_mhz / 200) != prev_freq
            || (self.gpu_pct.round() - prev_graphics).abs() >= 1.0
            || (self.ram_pct.round() - prev_ram).abs() >= 1.0
            || self.battery_pct != prev_bat
            || self.cpu_history.len() <= 2
    }

    /// 6×4 綜合模式：走勢圖欄的伸展係數設為 [`XLARGE_CHART_GROW`]，圓環欄與名稱明細欄維持 1，
    /// 多出的寬度主要留給走勢圖（三欄預設等分，走勢圖只剩三分之一寬）。
    /// 4×4 綜合模式：圓環列的伸展係數設為 [`LARGE_RINGS_GROW`]，走勢圖維持約 44 DIP 的矮圖。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        if ctx.size == WidgetSize::Large4x4 && self.display_mode == SystemDisplayMode::All {
            let ring_row = flat.iter().find_map(|n| match n.kind {
                deskkit_sdk::FlatNodeKind::RingGauge { .. } => n.parent,
                _ => None,
            });
            if let Some(row) = flat.iter_mut().find(|n| Some(n.id) == ring_row) {
                row.style.flex_grow = LARGE_RINGS_GROW;
            }
        }
        if ctx.size == WidgetSize::XLarge6x4 && self.display_mode == SystemDisplayMode::All {
            let root = flat.first().map(|n| n.id);
            if let Some(chart_col) = flat
                .iter_mut()
                .filter(|n| root.is_some() && n.parent == root)
                .nth(2)
            {
                chart_col.style.flex_grow = XLARGE_CHART_GROW;
            }
        }
        flat
    }

    #[allow(clippy::too_many_lines)]
    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        // 五狀態「載入中」：收到第一筆遙測前以各尺寸的等待版面呈現，不用 0% 冒充資料
        if !self.data_received {
            return self.render_loading(ctx.size);
        }
        match self.display_mode {
            SystemDisplayMode::CpuOnly => {
                return self.render_single_metric(
                    ctx.size,
                    "CPU",
                    "CPU".to_string(),
                    self.cpu_detail(),
                    self.cpu_pct,
                    &self.cpu_history.to_ordered_vec(),
                    None,
                    CPU_COLOR,
                );
            }
            SystemDisplayMode::GpuOnly => {
                let title = if self.show_freq && !self.gpu_name.is_empty() {
                    self.gpu_name.clone()
                } else {
                    "GPU".to_string()
                };
                let has_vram = self.gpu_vram_total_gib > 0.1;
                let vram_bar = has_vram.then(|| {
                    (
                        "顯示記憶體".to_string(),
                        self.gpu_vram_used_gib / self.gpu_vram_total_gib.max(0.1),
                        self.gpu_detail(),
                    )
                });
                return self.render_single_metric(
                    ctx.size,
                    "GPU",
                    title,
                    if has_vram {
                        self.gpu_detail()
                    } else {
                        String::new()
                    },
                    self.gpu_pct,
                    &self.gpu_history.to_ordered_vec(),
                    vram_bar,
                    GPU_COLOR,
                );
            }
            SystemDisplayMode::RamOnly => {
                let has_ram = self.ram_total_gib > 0.1;
                let ram_bar = has_ram.then(|| {
                    (
                        "已使用".to_string(),
                        self.ram_pct / 100.0,
                        self.ram_detail(),
                    )
                });
                return self.render_single_metric(
                    ctx.size,
                    "記憶體",
                    "記憶體".to_string(),
                    if has_ram {
                        format!("可用 {:.1} GB", self.ram_avail_gib)
                    } else {
                        String::new()
                    },
                    self.ram_pct,
                    &self.ram_history.to_ordered_vec(),
                    ram_bar,
                    RAM_COLOR,
                );
            }
            SystemDisplayMode::All => {}
        }

        let cpu_color = self.metric_color(self.cpu_pct, CPU_COLOR);
        let gpu_color = self.metric_color(self.gpu_pct, GPU_COLOR);
        let ram_color = self.metric_color(self.ram_pct, RAM_COLOR);
        let cpu_val = format!("{:.0}%", self.cpu_pct);
        let ram_val = format!("{:.0}%", self.ram_pct);
        let gpu_val = if self.gpu_available {
            format!("{:.0}%", self.gpu_pct)
        } else {
            "--".to_string()
        };
        // 三個指標的標籤只用文字：GPU 與 RAM 的行內圖示輪廓太像，小尺寸分不出來
        let rings = |gap: f32, padding: f32| UiNode::HStack {
            gap,
            padding,
            children: vec![
                Self::metric_ring("CPU", self.cpu_pct, cpu_val.clone(), cpu_color),
                Self::metric_ring("GPU", self.gpu_pct, gpu_val.clone(), gpu_color),
                Self::metric_ring("RAM", self.ram_pct, ram_val.clone(), ram_color),
            ],
        };
        // 標題「系統」在左上；三條進度條連同標題以 6 DIP 列距剛好排滿 2x2 卡高
        let bars = || UiNode::VStack {
            gap: 6.0,
            padding: 16.0,
            children: vec![
                title_text("系統".to_string()),
                Self::metric_bar("CPU", self.cpu_pct, cpu_val.clone(), cpu_color),
                Self::metric_bar("GPU", self.gpu_pct, gpu_val.clone(), gpu_color),
                Self::metric_bar("RAM", self.ram_pct, ram_val.clone(), ram_color),
            ],
        };
        match ctx.size {
            WidgetSize::Small2x2 => bars(),
            WidgetSize::Medium4x2 => match self.chart_style {
                ChartStyle::Rings => UiNode::VStack {
                    gap: 6.0,
                    padding: 16.0,
                    children: vec![title_text("系統".to_string()), rings(12.0, 0.0)],
                },
                ChartStyle::Bars => bars(),
                ChartStyle::SparklineCombo => {
                    let stat = |content: String| UiNode::Text {
                        content,
                        size: 13.0,
                        weight: 600,
                        color: SemanticColor::Primary,
                        tabular_nums: true,
                        ellipsis: false,
                    };
                    // 數值列之下標明走勢圖只畫 CPU，不讓人誤以為是三個指標的合計
                    UiNode::VStack {
                        gap: 6.0,
                        padding: 16.0,
                        children: vec![
                            title_text("系統".to_string()),
                            UiNode::HStack {
                                gap: 14.0,
                                padding: 0.0,
                                children: vec![
                                    stat(format!("CPU {cpu_val}")),
                                    stat(format!("GPU {gpu_val}")),
                                    stat(format!("RAM {ram_val}")),
                                    UiNode::Spacer,
                                ],
                            },
                            self.trend_header(),
                            self.cpu_chart(),
                        ],
                    }
                }
            },
            WidgetSize::Large4x4 => {
                // 說明列緊貼走勢圖上方（同一直欄、4 DIP 列距）；走勢圖固定 0–100% 刻度，
                // `on_render_flat` 讓圓環列取走大部分剩餘高度，走勢圖只維持約 42 DIP，
                // 不再在說明列與折線之間留下一大段空帶
                let mut children = vec![
                    title_text("系統".to_string()),
                    rings(12.0, 0.0),
                    UiNode::divider(),
                    UiNode::VStack {
                        gap: 4.0,
                        padding: 0.0,
                        children: vec![self.trend_header(), self.cpu_chart()],
                    },
                ];
                let detail_rows: Vec<UiNode> = [
                    ("處理器", self.cpu_detail()),
                    ("顯示記憶體", self.gpu_detail()),
                    ("記憶體", self.ram_detail()),
                ]
                .into_iter()
                .filter(|(_, value)| !value.is_empty())
                .map(|(label, value)| detail_row(label, value))
                .collect();
                if !detail_rows.is_empty() {
                    children.push(UiNode::divider());
                    children.extend(detail_rows);
                }
                UiNode::VStack {
                    gap: 8.0,
                    padding: 16.0,
                    children,
                }
            }
            WidgetSize::XLarge6x4 => self.render_all_xlarge([
                (
                    "CPU",
                    self.cpu_detail(),
                    self.cpu_pct,
                    cpu_val,
                    CPU_COLOR,
                    self.cpu_history.to_ordered_vec(),
                ),
                (
                    "GPU",
                    self.gpu_detail(),
                    self.gpu_pct,
                    gpu_val,
                    GPU_COLOR,
                    self.gpu_history.to_ordered_vec(),
                ),
                (
                    "記憶體",
                    self.ram_detail(),
                    self.ram_pct,
                    ram_val,
                    RAM_COLOR,
                    self.ram_history.to_ordered_vec(),
                ),
            ]),
        }
    }
}

/// 6×4 綜合模式單一指標列的內容：`(名稱, 明細, 目前百分比, 圓環數值文字, 識別色, 60 秒走勢)`。
type XlargeRow = (&'static str, String, f32, String, SemanticColor, Vec<f32>);

impl SystemUsageWidget {
    /// 6×4 綜合模式：CPU／GPU／記憶體各佔一列，每列為「圓環｜名稱、明細與 60 秒峰值｜該指標自己的走勢圖」。
    ///
    /// 三欄皆為直欄（等高並頂端對齊），各欄第一格為同高的標題列，其下三格等高，
    /// 因此每條走勢圖與所屬圓環、名稱同列並垂直置中，不會出現「CPU 折線畫在記憶體列旁」的錯位。
    /// 各走勢圖縱軸固定 0–100%（見 [`fit_series`]），填色維持基本色。
    fn render_all_xlarge(&self, rows: [XlargeRow; 3]) -> UiNode {
        let mut rings_col = vec![title_text("系統".to_string())];
        let mut info_col = vec![title_text(String::new())];
        let mut chart_col = vec![title_text(String::new())];
        for (name, detail, pct, value_text, base, history) in rows {
            rings_col.push(Self::metric_ring(
                "",
                pct,
                value_text,
                self.metric_color(pct, base),
            ));
            let (points, peak) = fit_series(&history);
            let mut info = vec![UiNode::Spacer, title_text(name.to_string())];
            if !detail.is_empty() {
                info.push(UiNode::caption(detail, 11.0, true));
            }
            if !history.is_empty() {
                info.push(UiNode::caption(
                    format!("60 秒峰值 {:.0}%", peak * 100.0),
                    11.0,
                    true,
                ));
            }
            info.push(UiNode::Spacer);
            info_col.push(UiNode::VStack {
                gap: 2.0,
                padding: 0.0,
                children: info,
            });
            // 走勢圖四周內縮，與上下列的走勢圖分開，不連成一整片
            chart_col.push(UiNode::VStack {
                gap: 0.0,
                padding: XLARGE_CHART_INSET,
                children: vec![
                    UiNode::Sparkline {
                        points,
                        secondary: None,
                        auto_scale: false,
                        color: base,
                    }
                    .with_grid_lines(2),
                ],
            });
        }
        let column = |children: Vec<UiNode>| UiNode::VStack {
            gap: 8.0,
            padding: 0.0,
            children,
        };
        UiNode::HStack {
            gap: 16.0,
            padding: 16.0,
            children: vec![column(rings_col), column(info_col), column(chart_col)],
        }
    }
}

/// 6×4 每列走勢圖四周的內縮 (DIP)。
const XLARGE_CHART_INSET: f32 = 10.0;
/// 6×4 走勢圖欄的伸展係數（圓環欄與名稱明細欄為 1）。
const XLARGE_CHART_GROW: f32 = 4.0;
/// 4×4 圓環列的伸展係數（說明列＋走勢圖直欄為 1）：剩餘高度（約 90 DIP）幾乎都給圓環列，
/// 走勢圖只比最小高度 36 DIP 多出約 6 DIP（約 42 DIP），刻度固定 0–100% 時不留大段空帶。
const LARGE_RINGS_GROW: f32 = 14.0;

deskkit_sdk::export_widget!(SystemUsageWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{BatterySnapshot, CpuSnapshot, GpuSnapshot, MemorySnapshot, ThemeMode};

    use super::*;

    #[test]
    fn renders_responsive_sizes_with_gpu_and_single_modes() {
        let mut widget = SystemUsageWidget::default();
        assert!(widget.on_init("display_mode = all").is_ok());

        let batch = MaskedTelemetryBatch {
            timestamp_ms: 1000,
            cpu: Some(CpuSnapshot {
                total_utility_pct: 37.4,
                frequency_mhz: 3800,
                logical_cores: 16,
            }),
            memory: Some(MemorySnapshot {
                used_bytes: 16 * 1024 * 1024 * 1024,
                total_bytes: 32 * 1024 * 1024 * 1024,
                available_bytes: 16 * 1024 * 1024 * 1024,
                used_pct: 50.0,
            }),
            gpu: Some(GpuSnapshot {
                utilization_pct: 28.0,
                vram_used_bytes: 3 * 1024 * 1024 * 1024,
                vram_total_bytes: 8 * 1024 * 1024 * 1024,
                adapter_name: "RTX 4070".to_string(),
            }),
            network: None,
            battery: Some(BatterySnapshot {
                percent: Some(92),
                ac_powered: true,
                battery_saver: false,
                remaining_secs: None,
                ..BatterySnapshot::default()
            }),
            disk: None,
            audio: None,
            system: None,
            wireless_devices: None,
            media: None,
        };

        widget.set_active_size(WidgetSize::Medium4x2);
        assert!(widget.on_telemetry(&batch));
        assert!(widget.on_telemetry(&batch));
        assert!(!widget.on_telemetry(&batch));

        // 切換至單獨 GPU 模式應立即重繪並僅渲染 GPU 儀表與走勢
        assert!(widget.on_config_changed("display_mode = gpu").is_ok());
        let ctx_med = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        let flat = widget.on_render(&ctx_med).to_flat_nodes();
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, .. } if content == "GPU"
        )));
        let ctx_large = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        assert!(
            widget
                .on_render(&ctx_large)
                .to_flat_nodes()
                .iter()
                .any(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::Text { content, .. } if content == "RTX 4070"
                ))
        );
        assert!(
            flat.iter()
                .any(|n| matches!(&n.kind, deskkit_sdk::FlatNodeKind::RingGauge { .. }))
        );
        // 顯示記憶體以完整單位呈現，不使用「3.0/8G」式縮寫
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, .. } if content == "3.0 / 8.0 GB"
        )));

        // 循環切換模式：GPU -> RAM -> All -> CPU
        assert!(widget.on_action("cycle_mode"));
        assert_eq!(widget.display_mode, SystemDisplayMode::RamOnly);
        assert!(widget.on_action("cycle_mode"));
        assert_eq!(widget.display_mode, SystemDisplayMode::All);
    }

    #[test]
    fn all_mode_uses_full_units_and_hides_idle_gpu_series() {
        let mut widget = SystemUsageWidget::default();
        assert!(widget.on_init("display_mode = all").is_ok());
        let batch = MaskedTelemetryBatch {
            timestamp_ms: 1000,
            cpu: Some(CpuSnapshot {
                total_utility_pct: 37.4,
                frequency_mhz: 3000,
                logical_cores: 4,
            }),
            memory: Some(MemorySnapshot {
                used_bytes: 4 * 1024 * 1024 * 1024,
                total_bytes: 8 * 1024 * 1024 * 1024,
                available_bytes: 4 * 1024 * 1024 * 1024,
                used_pct: 50.0,
            }),
            gpu: Some(GpuSnapshot {
                utilization_pct: 0.4,
                vram_used_bytes: 0,
                vram_total_bytes: 4 * 1024 * 1024 * 1024,
                adapter_name: "GPU".to_string(),
            }),
            ..MaskedTelemetryBatch::default()
        };
        for _ in 0..4 {
            let _ = widget.on_telemetry(&batch);
        }

        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let flat = widget.on_render(&ctx).to_flat_nodes();
            assert!(flat.len() >= 3, "size {size:?} 應輸出完整版面");
            for node in &flat {
                match &node.kind {
                    // 不得再出現「3.0G」「0.0/4G」等密碼式縮寫
                    deskkit_sdk::FlatNodeKind::Text { content, .. } => {
                        assert!(!content.ends_with('G'), "縮寫單位: {content}");
                    }
                    // GPU 近零時不畫次序列
                    deskkit_sdk::FlatNodeKind::Sparkline { secondary, .. } => {
                        assert!(secondary.is_none());
                    }
                    _ => {}
                }
            }
        }

        let large = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        let flat = widget.on_render(&large).to_flat_nodes();
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, .. } if content == "3.00 GHz · 4 核心"
        )));
        assert_gpu_legend_follows_series(&mut widget, batch);

        // 6x4 卡面不放任何按鈕；模式切換與工作管理員動作仍然有效
        let xl = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        for _ in 0..2 {
            let flat = widget.on_render(&xl).to_flat_nodes();
            assert!(
                !flat
                    .iter()
                    .any(|n| matches!(&n.kind, deskkit_sdk::FlatNodeKind::Button { .. }))
            );
            assert!(widget.on_action("cycle_mode"));
        }
        assert!(!widget.on_action("open_taskmgr"));
    }

    /// 各尺寸左上標題「系統」；綜合模式的走勢圖一律單線（GPU 忙碌時也不畫綠色次折線）、不列圖例色點，
    /// 4x4 與 4x2 走勢樣式以「CPU · 60 秒」標明這條線是 CPU。
    fn assert_gpu_legend_follows_series(
        widget: &mut SystemUsageWidget,
        idle: MaskedTelemetryBatch,
    ) {
        // `(左上標題正確, 有「CPU · 60 秒」標籤, 有圖例色點, 有雙線走勢圖)`
        let inspect = |widget: &SystemUsageWidget, size: WidgetSize| -> (bool, bool, bool, bool) {
            let flat = widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            let titled = matches!(
                flat.iter().find_map(|n| match &n.kind {
                    deskkit_sdk::FlatNodeKind::Text { content, size, weight, color, .. } =>
                        Some((content.as_str(), *size, *weight, *color)),
                    _ => None,
                }),
                Some(("系統", s, 600, SemanticColor::Secondary)) if (s - 13.0).abs() < f32::EPSILON
            );
            let has_text = |needle: &str| {
                flat.iter().any(|n| {
                    matches!(&n.kind, deskkit_sdk::FlatNodeKind::Text { content, .. } if content == needle)
                })
            };
            let dual = flat.iter().any(|n| {
                matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::Sparkline {
                        secondary: Some(_),
                        ..
                    }
                )
            });
            (titled, has_text(CPU_TREND_LABEL), has_text("●"), dual)
        };
        let mut busy = idle;
        if let Some(gpu) = busy.gpu.as_mut() {
            gpu.utilization_pct = 40.0;
        }
        let _ = widget.on_telemetry(&busy);
        assert_eq!(
            inspect(widget, WidgetSize::Large4x4),
            (true, true, false, false)
        );
        // 6×4 每列各自一張走勢圖，不需要圖例
        assert_eq!(
            inspect(widget, WidgetSize::XLarge6x4),
            (true, false, false, false)
        );
        // 2x2 / 4x2 同樣以「系統」為第一個文字節點（左上標題），三種 4x2 樣式皆然
        for style in ["rings", "bars", "sparkline_combo"] {
            assert!(
                widget
                    .on_config_changed(&format!("chart_style = {style}"))
                    .is_ok()
            );
            for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
                let (titled, labelled, dot, dual) = inspect(widget, size);
                assert!(titled && !dot && !dual, "{style} {size:?}");
                let expects_chart = style == "sparkline_combo" && size == WidgetSize::Medium4x2;
                assert_eq!(labelled, expects_chart, "{style} {size:?}");
            }
        }
    }

    #[test]
    fn trend_fill_stays_accent_and_tiny_ratios_keep_a_visible_arc() {
        let mut widget = SystemUsageWidget::default();
        let batch = MaskedTelemetryBatch {
            timestamp_ms: 1000,
            cpu: Some(CpuSnapshot {
                total_utility_pct: 97.0,
                frequency_mhz: 3000,
                logical_cores: 4,
            }),
            gpu: Some(GpuSnapshot {
                utilization_pct: 0.6,
                vram_used_bytes: 0,
                vram_total_bytes: 4 * 1024 * 1024 * 1024,
                adapter_name: "GPU".to_string(),
            }),
            ..MaskedTelemetryBatch::default()
        };
        let _ = widget.on_telemetry(&batch);
        for mode in ["all", "cpu"] {
            assert!(
                widget
                    .on_config_changed(&format!("display_mode = {mode}"))
                    .is_ok()
            );
            let xl = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
            let flat = widget.on_render(&xl).to_flat_nodes();
            // 高負載：圓環轉為警示紅，CPU 走勢圖的面積填色仍是強調藍（不鋪一片警示紅）
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::RingGauge {
                    color: SemanticColor::Danger,
                    ..
                }
            )));
            let chart_colors: Vec<SemanticColor> = flat
                .iter()
                .filter_map(|n| match &n.kind {
                    deskkit_sdk::FlatNodeKind::Sparkline { color, .. } => Some(*color),
                    _ => None,
                })
                .collect();
            let expected = if mode == "all" {
                vec![CPU_COLOR, GPU_COLOR, RAM_COLOR]
            } else {
                vec![CPU_COLOR]
            };
            assert_eq!(chart_colors, expected, "{mode}");
        }
        // 三階：80% 以下強調藍、80% 起警告橘、達高負載門檻（預設 90%）警示紅
        let mut fresh = SystemUsageWidget::default();
        for (pct, expected) in [
            (40.0, SemanticColor::Accent),
            (79.0, SemanticColor::Accent),
            (80.0, SemanticColor::Warning),
            (89.0, SemanticColor::Warning),
            (90.0, SemanticColor::Danger),
        ] {
            assert_eq!(fresh.metric_color(pct, CPU_COLOR), expected, "{pct}");
        }
        // 門檻設定低於 80% 時以設定為準：達門檻直接轉紅，不經過橘色
        assert!(fresh.on_config_changed("high_load_threshold = 70").is_ok());
        for (pct, expected) in [
            (69.0, SemanticColor::Accent),
            (70.0, SemanticColor::Danger),
            (85.0, SemanticColor::Danger),
        ] {
            assert_eq!(fresh.metric_color(pct, GPU_COLOR), expected, "{pct}");
        }
        // 門檻設在 95% 時，80–94% 為橘色
        assert!(fresh.on_config_changed("high_load_threshold = 95").is_ok());
        assert_eq!(fresh.metric_color(92.0, RAM_COLOR), SemanticColor::Warning);
        assert_eq!(fresh.metric_color(95.0, RAM_COLOR), SemanticColor::Danger);
        assert!((SystemUsageWidget::ring_ratio(0.6) - 0.02).abs() < f32::EPSILON);
        assert!(SystemUsageWidget::ring_ratio(0.0).abs() < f32::EPSILON);
        assert!((SystemUsageWidget::ring_ratio(50.0) - 0.5).abs() < f32::EPSILON);
    }

    /// GPU 取原始值（與顯示卡監測同一定義、不做平滑）；三個圓環同為強調藍（GPU 不用綠色），
    /// 4x4 走勢圖只畫 CPU 並標明「CPU · 60 秒」與 CPU 的峰值。
    #[test]
    fn gpu_matches_monitor_and_rings_follow_legend_colors() {
        let mut widget = SystemUsageWidget::default();
        let mut batch = MaskedTelemetryBatch {
            timestamp_ms: 1000,
            cpu: Some(CpuSnapshot {
                total_utility_pct: 16.0,
                frequency_mhz: 3000,
                logical_cores: 4,
            }),
            gpu: Some(GpuSnapshot {
                utilization_pct: 45.0,
                vram_used_bytes: 0,
                vram_total_bytes: 4 * 1024 * 1024 * 1024,
                adapter_name: "GPU".to_string(),
            }),
            ..MaskedTelemetryBatch::default()
        };
        let _ = widget.on_telemetry(&batch);
        if let Some(gpu) = batch.gpu.as_mut() {
            gpu.utilization_pct = 31.0;
        }
        if let Some(cpu) = batch.cpu.as_mut() {
            cpu.total_utility_pct = 35.0;
        }
        let _ = widget.on_telemetry(&batch);
        assert!((widget.gpu_pct - 31.0).abs() < f32::EPSILON);
        // CPU 同樣不平滑：主數字為最新一筆總量取樣
        assert!((widget.cpu_pct - 35.0).abs() < f32::EPSILON);
        if let Some(cpu) = batch.cpu.as_mut() {
            cpu.total_utility_pct = 16.0;
        }
        let _ = widget.on_telemetry(&batch);
        assert!((widget.cpu_pct - 16.0).abs() < f32::EPSILON);

        let large = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        let flat = widget.on_render(&large).to_flat_nodes();
        let ring_colors: Vec<(String, SemanticColor)> = flat
            .iter()
            .filter_map(|n| match &n.kind {
                deskkit_sdk::FlatNodeKind::RingGauge { label, color, .. } => {
                    Some((label.clone(), *color))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            ring_colors,
            vec![
                ("CPU".to_string(), SemanticColor::Accent),
                ("GPU".to_string(), SemanticColor::Accent),
                ("RAM".to_string(), SemanticColor::Accent),
            ]
        );
        let texts: Vec<&str> = flat
            .iter()
            .filter_map(|n| match &n.kind {
                deskkit_sdk::FlatNodeKind::Text { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&CPU_TREND_LABEL), "{texts:?}");
        assert!(texts.contains(&"峰值 35%"), "{texts:?}");
        assert!(
            !flat.iter().any(|n| matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::Text {
                    color: SemanticColor::Success,
                    ..
                } | deskkit_sdk::FlatNodeKind::RingGauge {
                    color: SemanticColor::Success,
                    ..
                } | deskkit_sdk::FlatNodeKind::Sparkline {
                    secondary: Some(_),
                    ..
                }
            )),
            "綜合模式不得出現綠色或雙線"
        );
    }

    /// 6×4 綜合模式：每個指標一列，走勢圖與自己的圓環同一列（三欄的第 n 格互相對齊），
    /// 每張走勢圖縱軸固定 0–100%（數值不經放大）。
    #[test]
    fn xlarge_charts_sit_in_the_row_of_their_own_metric() {
        let mut widget = SystemUsageWidget::default();
        for (cpu, gpu) in [(9.0_f32, 30.0_f32), (14.0, 45.0), (11.0, 31.0)] {
            let _ = widget.on_telemetry(&MaskedTelemetryBatch {
                cpu: Some(CpuSnapshot {
                    total_utility_pct: cpu,
                    frequency_mhz: 3000,
                    logical_cores: 4,
                }),
                gpu: Some(GpuSnapshot {
                    utilization_pct: gpu,
                    vram_used_bytes: 0,
                    vram_total_bytes: 4 * 1024 * 1024 * 1024,
                    adapter_name: "GPU".to_string(),
                }),
                memory: Some(MemorySnapshot {
                    used_bytes: 4 * 1024 * 1024 * 1024,
                    total_bytes: 8 * 1024 * 1024 * 1024,
                    available_bytes: 4 * 1024 * 1024 * 1024,
                    used_pct: 50.0,
                }),
                ..MaskedTelemetryBatch::default()
            });
        }
        let flat = widget.on_render_flat(&FrameContext::for_size(
            WidgetSize::XLarge6x4,
            ThemeMode::Dark,
            1.0,
        ));
        let children_of = |id: u32| -> Vec<&deskkit_sdk::FlatUiNode> {
            flat.iter().filter(|n| n.parent == Some(id)).collect()
        };
        let columns = children_of(0);
        assert_eq!(columns.len(), 3);
        // 多出的寬度主要留給走勢圖欄
        let grows: Vec<f32> = columns.iter().map(|c| c.style.flex_grow).collect();
        assert_eq!(grows, vec![1.0, 1.0, XLARGE_CHART_GROW]);
        let rings = children_of(columns[0].id);
        let charts = children_of(columns[2].id);
        assert_eq!(rings.len(), 4);
        assert_eq!(charts.len(), 4);
        for row in 1..4 {
            assert!(matches!(
                rings[row].kind,
                deskkit_sdk::FlatNodeKind::RingGauge { .. }
            ));
            let chart = children_of(charts[row].id);
            assert!(matches!(
                chart.as_slice(),
                [n] if matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::Sparkline { secondary: None, auto_scale: false, .. }
                )
            ));
        }
        let peaks: Vec<f32> = flat
            .iter()
            .filter_map(|n| match &n.kind {
                deskkit_sdk::FlatNodeKind::Sparkline { primary, .. } => {
                    Some(primary.iter().copied().fold(0.0_f32, f32::max))
                }
                _ => None,
            })
            .collect();
        // 固定 0–100%：CPU 不平滑，峰值 14% 就畫在圖高 14% 處，GPU 45%、記憶體 50%
        assert_eq!(peaks.len(), 3);
        for (got, want) in peaks.iter().zip([0.14_f32, 0.45, 0.5]) {
            assert!((got - want).abs() < 1e-4, "{peaks:?}");
        }
        let texts: Vec<&str> = flat
            .iter()
            .filter_map(|n| match &n.kind {
                deskkit_sdk::FlatNodeKind::Text { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"60 秒峰值 45%"), "{texts:?}");
        assert!(texts.contains(&"60 秒峰值 50%"), "{texts:?}");
    }

    /// 4×4 綜合模式：說明列與走勢圖同在一個直欄（說明緊貼圖上方），
    /// 圓環列取走大部分剩餘高度，走勢圖維持矮圖。
    #[test]
    fn large_trend_caption_hugs_a_short_chart() {
        let widget = SystemUsageWidget::default();
        let flat = widget.on_render_flat(&FrameContext::for_size(
            WidgetSize::Large4x4,
            ThemeMode::Dark,
            1.0,
        ));
        let chart_parent = flat.iter().find_map(|n| match n.kind {
            deskkit_sdk::FlatNodeKind::Sparkline { .. } => n.parent,
            _ => None,
        });
        let group = flat.iter().find(|n| Some(n.id) == chart_parent);
        assert!(
            group.is_some_and(|g| matches!(g.kind, deskkit_sdk::FlatNodeKind::VStack)
                && (g.style.gap - 4.0).abs() < 0.01)
        );
        let ring_row = flat.iter().find_map(|n| match n.kind {
            deskkit_sdk::FlatNodeKind::RingGauge { .. } => n.parent,
            _ => None,
        });
        assert!(
            flat.iter()
                .find(|n| Some(n.id) == ring_row)
                .is_some_and(|r| (r.style.flex_grow - LARGE_RINGS_GROW).abs() < 0.01)
        );
    }

    #[test]
    fn trend_series_uses_fixed_full_scale_and_labels_peak() {
        // 固定 0–100%：數值原樣輸出，不依峰值放大
        let (points, peak) = fit_series(&[0.1, 0.4, 0.2]);
        assert!((peak - 0.4).abs() < 1e-6);
        for (got, want) in points.iter().zip([0.1_f32, 0.4, 0.2]) {
            assert!((got - want).abs() < 1e-6, "{points:?}");
        }
        assert_eq!(trend_caption("CPU", peak), "過去 60 秒 · CPU 峰值 40%");
        assert_eq!(trend_caption("記憶體", 0.5), "過去 60 秒 · 記憶體峰值 50%");

        // 閒置：細微波動貼近圖底
        let (idle, _) = fit_series(&[0.01, 0.02]);
        assert!((idle[1] - 0.02).abs() < 1e-6);
        // 滿載與異常值：不超出圖高
        let (full, peak) = fit_series(&[1.0, f32::NAN, 2.0, -0.5]);
        assert!((peak - 1.0).abs() < 1e-6);
        assert!(full.iter().all(|v| v.is_nan() || (0.0..=1.0).contains(v)));

        // 單一指標模式的走勢圖同樣不放大
        let mut widget = SystemUsageWidget::default();
        assert!(widget.on_init("display_mode = cpu").is_ok());
        let _ = widget.on_telemetry(&MaskedTelemetryBatch {
            cpu: Some(CpuSnapshot {
                total_utility_pct: 12.0,
                frequency_mhz: 3000,
                logical_cores: 4,
            }),
            ..MaskedTelemetryBatch::default()
        });
        for size in [
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let flat = widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::Sparkline { primary, auto_scale: false, .. }
                    if primary.len() == 1 && (primary[0] - 0.12).abs() < 1e-4
            )));
        }
    }

    /// 時脈在所有尺寸都固定兩位小數（2970 MHz 顯示「2.97 GHz」而非四捨五入成「3.0 GHz」），
    /// 與「處理器核心」小工具同一寫法。
    #[test]
    fn cpu_frequency_always_shows_two_decimals() {
        let mut widget = SystemUsageWidget::default();
        assert!(widget.on_init("").is_ok());
        let _ = widget.on_telemetry(&MaskedTelemetryBatch {
            cpu: Some(CpuSnapshot {
                total_utility_pct: 20.0,
                frequency_mhz: 2970,
                logical_cores: 8,
            }),
            ..MaskedTelemetryBatch::default()
        });
        assert_eq!(widget.cpu_detail(), "2.97 GHz · 8 核心");
        let mut shown = 0;
        for mode in ["all", "cpu"] {
            assert!(
                widget
                    .on_config_changed(&format!("display_mode = {mode}"))
                    .is_ok()
            );
            for size in [
                WidgetSize::Small2x2,
                WidgetSize::Medium4x2,
                WidgetSize::Large4x4,
                WidgetSize::XLarge6x4,
            ] {
                let texts = widget
                    .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                    .to_flat_nodes()
                    .into_iter()
                    .filter_map(|node| match node.kind {
                        deskkit_sdk::FlatNodeKind::Text { content, .. }
                            if content.contains("GHz") =>
                        {
                            Some(content)
                        }
                        _ => None,
                    });
                for content in texts {
                    assert!(content.contains("2.97 GHz"), "{mode} {size:?}: {content}");
                    shown += 1;
                }
            }
        }
        assert!(shown > 0);
        widget.cpu_freq_mhz = 3_000;
        assert_eq!(widget.cpu_detail(), "3.00 GHz · 8 核心");
    }

    fn rendered_texts(widget: &SystemUsageWidget, size: WidgetSize) -> Vec<String> {
        widget
            .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|node| match node.kind {
                deskkit_sdk::FlatNodeKind::Text { content, .. } => Some(content),
                _ => None,
            })
            .collect()
    }

    /// 五狀態「載入中」：首筆遙測前，每個顯示模式 × 每個尺寸都保留標題並顯示「等待資料」，
    /// 不以 0% 冒充資料；只含電源的批次不算首筆遙測，仍留在載入狀態。
    #[test]
    fn loading_state_shows_waiting_caption_until_first_telemetry() {
        let expected_title = |mode: &str| match mode {
            "cpu" => "CPU",
            "gpu" => "GPU",
            "ram" => "記憶體",
            _ => "系統",
        };
        for mode in ["all", "cpu", "gpu", "ram"] {
            let mut widget = SystemUsageWidget::default();
            assert!(widget.on_init(&format!("display_mode = {mode}")).is_ok());
            for size in [
                WidgetSize::Small2x2,
                WidgetSize::Medium4x2,
                WidgetSize::Large4x4,
                WidgetSize::XLarge6x4,
            ] {
                let texts = rendered_texts(&widget, size);
                assert!(
                    texts.iter().any(|t| t == WAITING_LABEL),
                    "{mode} {size:?} 應為載入中: {texts:?}"
                );
                assert!(
                    texts.iter().any(|t| t == expected_title(mode)),
                    "{mode} {size:?} 應保留標題: {texts:?}"
                );
                assert!(
                    !texts.iter().any(|t| t == "0%"),
                    "{mode} {size:?} 不得以 0% 冒充資料: {texts:?}"
                );
            }
        }

        // 只含電源的批次沒有顯示中的指標：不離開載入狀態
        let mut battery_only = SystemUsageWidget::default();
        let _ = battery_only.on_telemetry(&MaskedTelemetryBatch {
            battery: Some(BatterySnapshot {
                percent: Some(80),
                ac_powered: true,
                ..BatterySnapshot::default()
            }),
            ..MaskedTelemetryBatch::default()
        });
        assert!(
            rendered_texts(&battery_only, WidgetSize::Small2x2)
                .iter()
                .any(|t| t == WAITING_LABEL)
        );
    }

    /// 首筆遙測後離開載入狀態並顯示實際數值；載入 → 正常的過渡強制重繪一次，
    /// 暖機之後內容沒變不再重繪（保留原有 dirty-gating）。
    #[test]
    fn first_telemetry_leaves_loading_and_unchanged_content_does_not_redraw() {
        let mut widget = SystemUsageWidget::default();
        assert!(widget.on_init("display_mode = all").is_ok());
        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        assert!(
            rendered_texts(&widget, WidgetSize::Medium4x2)
                .iter()
                .any(|t| t == WAITING_LABEL)
        );

        let batch = MaskedTelemetryBatch {
            timestamp_ms: 1000,
            cpu: Some(CpuSnapshot {
                total_utility_pct: 37.4,
                frequency_mhz: 3800,
                logical_cores: 16,
            }),
            ..MaskedTelemetryBatch::default()
        };
        assert!(widget.on_telemetry(&batch), "首筆遙測應觸發重繪");
        let texts = rendered_texts(&widget, WidgetSize::Medium4x2);
        assert!(
            !texts.iter().any(|t| t == WAITING_LABEL),
            "首筆遙測後應恢復正常渲染: {texts:?}"
        );
        // 綜合模式 4×2 預設為圓環樣式：百分比畫在圓環數值上（不是文字節點）
        let ring_values: Vec<String> = widget
            .on_render(&ctx)
            .to_flat_nodes()
            .into_iter()
            .filter_map(|node| match node.kind {
                deskkit_sdk::FlatNodeKind::RingGauge { value_text, .. } => Some(value_text),
                _ => None,
            })
            .collect();
        assert!(ring_values.iter().any(|v| v == "37%"), "{ring_values:?}");

        // 暖機期（第二筆取樣）仍重繪；其後內容沒變不得重繪
        assert!(widget.on_telemetry(&batch));
        assert!(!widget.on_telemetry(&batch));
        assert!(!widget.on_telemetry(&batch), "內容沒變不得重繪");
    }

    /// `GpuOnly` 模式回歸測試（評審 `Finding 1`）：無 GPU 硬體的機器送 gpu=None，
    /// 只含 CPU 的遙測不得讓 `GpuOnly` 離開載入狀態（否則圓環以 0% 冒充資料）；
    /// GPU 遙測到達後才離開載入並顯示實際數值。
    #[test]
    fn gpu_only_mode_stays_loading_without_gpu_hardware() {
        let mut widget = SystemUsageWidget::default();
        assert!(widget.on_init("display_mode = gpu").is_ok());

        // 只含 CPU 的批次（無 GPU 硬體的宿主回報形態）：仍留在「等待資料」
        let cpu_only = MaskedTelemetryBatch {
            timestamp_ms: 1000,
            cpu: Some(CpuSnapshot {
                total_utility_pct: 37.4,
                frequency_mhz: 3800,
                logical_cores: 16,
            }),
            ..MaskedTelemetryBatch::default()
        };
        widget.on_telemetry(&cpu_only);
        let texts = rendered_texts(&widget, WidgetSize::Medium4x2);
        assert!(
            texts.iter().any(|t| t == WAITING_LABEL),
            "GpuOnly 無 GPU 遙測時應留在載入狀態: {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t == "0%"),
            "GpuOnly 不得以 0% 冒充資料: {texts:?}"
        );

        // GPU 遙測到達：離開載入狀態並顯示實際數值
        let gpu_batch = MaskedTelemetryBatch {
            timestamp_ms: 2000,
            gpu: Some(GpuSnapshot {
                utilization_pct: 42.0,
                vram_used_bytes: 4 * 1024 * 1024 * 1024,
                vram_total_bytes: 8 * 1024 * 1024 * 1024,
                adapter_name: "Test GPU".to_string(),
            }),
            ..MaskedTelemetryBatch::default()
        };
        assert!(widget.on_telemetry(&gpu_batch), "GPU 首筆遙測應觸發重繪");
        let texts = rendered_texts(&widget, WidgetSize::Medium4x2);
        assert!(
            !texts.iter().any(|t| t == WAITING_LABEL),
            "GPU 遙測到達後應恢復正常渲染: {texts:?}"
        );
    }

    /// 模式切換鎖存回歸測試（最終評審 P2）：`All` 模式已收過 CPU 遙測
    /// （`data_received` 已鎖存）後 cycle 到 `GpuOnly`，鎖存必須重設並依新模式
    /// 指標重評——無 GPU 硬體的機器應回到「等待資料」，而非以假 0% 冒充。
    #[test]
    fn cycle_mode_after_data_received_reevaluates_latch() {
        let mut widget = SystemUsageWidget::default();
        // All 模式＋只含 CPU 的遙測：離開等待狀態、正常渲染
        let cpu_only = MaskedTelemetryBatch {
            timestamp_ms: 1000,
            cpu: Some(CpuSnapshot {
                total_utility_pct: 37.4,
                frequency_mhz: 3800,
                logical_cores: 16,
            }),
            ..MaskedTelemetryBatch::default()
        };
        widget.on_telemetry(&cpu_only);
        let texts = rendered_texts(&widget, WidgetSize::Medium4x2);
        assert!(
            !texts.iter().any(|t| t == WAITING_LABEL),
            "All 模式有 CPU 遙測時應離開等待狀態: {texts:?}"
        );

        // All → CpuOnly → GpuOnly：兩個切換點都重設鎖存；無 GPU 遙測應回到等待
        assert!(widget.on_action("cycle_mode"));
        assert!(widget.on_action("cycle_mode"));
        let texts = rendered_texts(&widget, WidgetSize::Medium4x2);
        assert!(
            texts.iter().any(|t| t == WAITING_LABEL),
            "cycle 到 GpuOnly 後無 GPU 硬體應回到等待狀態: {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t == "0%"),
            "GpuOnly 不得以 0% 冒充資料: {texts:?}"
        );

        // 新模式為 GpuOnly 時送 CPU 遙測：仍留在等待（指標不在目前模式內）
        widget.on_telemetry(&cpu_only);
        let texts = rendered_texts(&widget, WidgetSize::Medium4x2);
        assert!(
            texts.iter().any(|t| t == WAITING_LABEL),
            "GpuOnly 模式收到 CPU 遙測不應離開等待狀態: {texts:?}"
        );
    }
}
