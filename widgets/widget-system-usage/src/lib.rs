//! 官方內建小工具：系統使用量（CPU / GPU + VRAM / RAM 綜合與單獨顯示＋60 秒平滑歷史走勢曲線）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FrameContext, MaskedTelemetryBatch, RingBuffer, SemanticColor, UiNode, Widget, WidgetSize,
    host_open_uri,
};

const HISTORY_LEN: usize = 60;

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
            high_load_threshold: 85.0,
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
                    "display_mode" => self.display_mode = SystemDisplayMode::from_str_opt(val),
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

    fn load_color(&self, pct: f32) -> SemanticColor {
        let warn_at = (self.high_load_threshold - 15.0).max(40.0);
        if pct >= self.high_load_threshold {
            SemanticColor::Danger
        } else if pct >= warn_at {
            SemanticColor::Warning
        } else {
            SemanticColor::Accent
        }
    }

    /// 處理器明細（如 `3.0 GHz · 16 核心`）；無資料時為空字串。
    fn cpu_detail(&self) -> String {
        let mut parts = Vec::with_capacity(2);
        if self.show_freq && self.cpu_freq_mhz > 0 {
            #[allow(clippy::cast_precision_loss)]
            let ghz = (self.cpu_freq_mhz as f32) / 1000.0;
            parts.push(format!("{ghz:.1} GHz"));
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

    /// GPU 走勢次序列：近 60 秒最大值低於 5% 時不繪製（圖例也不列），
    /// 避免貼底水平線被誤認為座標軸。
    fn gpu_series(&self) -> Option<Vec<f32>> {
        let series = self.gpu_history.to_ordered_vec();
        series
            .iter()
            .any(|v| *v >= GPU_SERIES_MIN_PEAK)
            .then_some(series)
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
    ) -> UiNode {
        let color = self.load_color(pct);
        let pct_text = format!("{pct:.0}%");
        let ring = |label: String| UiNode::RingGauge {
            label,
            ratio: Self::ring_ratio(pct),
            value_text: pct_text.clone(),
            color,
        };
        // 走勢圖帶面積填色：維持強調藍，高負載只讓圓環與進度條變色，不鋪滿一整片警示紅
        let chart = UiNode::Sparkline {
            points: history.to_vec(),
            secondary: None,
            auto_scale: false,
            color: SemanticColor::Accent,
        };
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
                // 走勢圖撐滿右欄：縱軸依近期峰值縮放，標籤緊貼圖上緣並註明峰值
                let (points, _, peak) = fit_series(history, None);
                let mut right = vec![
                    UiNode::caption(trend_caption(peak), 11.0, true),
                    UiNode::Sparkline {
                        points,
                        secondary: None,
                        auto_scale: false,
                        color: SemanticColor::Accent,
                    },
                ];
                right.extend(extra);
                UiNode::HStack {
                    gap: 20.0,
                    padding: 16.0,
                    children: vec![
                        UiNode::VStack {
                            gap: 6.0,
                            padding: 0.0,
                            children: left,
                        },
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
}

impl SystemUsageWidget {
    /// 綜合模式走勢圖（CPU 主折線、GPU 次折線）：縱軸依近期峰值縮放以撐滿圖高。
    fn fitted_chart(&self) -> UiNode {
        let gpu = self.gpu_series();
        let (points, secondary, _) = fit_series(&self.cpu_history.to_ordered_vec(), gpu.as_deref());
        UiNode::Sparkline {
            points,
            secondary,
            auto_scale: false,
            // 面積填色維持強調藍；負載警示只由圓環與進度條變色表達
            color: SemanticColor::Accent,
        }
    }

    /// 走勢圖標頭：時間範圍與峰值在左，右側圖例以「折線同色圓點 + 次要色文字」標示各折線。
    fn trend_header(&self) -> UiNode {
        let gpu = self.gpu_series();
        let (_, _, peak) = fit_series(&self.cpu_history.to_ordered_vec(), gpu.as_deref());
        let mut header = vec![
            UiNode::caption(trend_caption(peak), 11.0, true),
            UiNode::Spacer,
            legend_item("CPU", SemanticColor::Accent),
        ];
        if gpu.is_some() {
            header.push(legend_item("GPU", SemanticColor::Success));
        }
        UiNode::HStack {
            gap: 10.0,
            padding: 0.0,
            children: header,
        }
    }
}

/// 走勢圖縱軸的最小滿刻度（比例）：閒置時的細微波動不會被放大成滿版鋸齒。
const TREND_MIN_SCALE: f32 = 0.25;

/// 將 `0.0..=1.0` 的走勢資料依近期峰值重新縮放，讓折線撐滿走勢圖高度。
///
/// 回傳 `(主折線, 次折線, 峰值比例)`；滿刻度為峰值的 1.15 倍（下限 [`TREND_MIN_SCALE`]、上限 100%）。
fn fit_series(primary: &[f32], secondary: Option<&[f32]>) -> (Vec<f32>, Option<Vec<f32>>, f32) {
    let peak = primary
        .iter()
        .chain(secondary.unwrap_or_default())
        .copied()
        .filter(|v| v.is_finite())
        .fold(0.0_f32, f32::max)
        .clamp(0.0, 1.0);
    let scale = (peak * 1.15).clamp(TREND_MIN_SCALE, 1.0);
    let fit = |series: &[f32]| -> Vec<f32> {
        series.iter().map(|v| (v / scale).clamp(0.0, 1.0)).collect()
    };
    (fit(primary), secondary.map(fit), peak)
}

/// 走勢圖標籤：時間範圍與縱軸所依據的峰值。
fn trend_caption(peak: f32) -> String {
    format!("過去 60 秒 · 峰值 {:.0}%", peak * 100.0)
}

/// GPU 走勢線的最低繪製門檻（比例）：近 60 秒最大值低於此值即視為閒置。
const GPU_SERIES_MIN_PEAK: f32 = 0.05;

/// 圖例色點「●」的字級：字符圓點約為字級的 0.42 倍，14 即約 6 DIP 的色點。
const LEGEND_DOT_SIZE: f32 = 14.0;

/// 走勢圖圖例項目：與折線同色的小圓點（約 6 DIP）+ 次要色文字。
fn legend_item(label: &str, color: SemanticColor) -> UiNode {
    UiNode::HStack {
        gap: 4.0,
        padding: 0.0,
        children: vec![
            UiNode::Text {
                content: "●".to_string(),
                size: LEGEND_DOT_SIZE,
                weight: 600,
                color,
                tabular_nums: false,
                ellipsis: false,
            },
            UiNode::caption(label, 11.0, false),
        ],
    }
}

/// 卡片標題（13 / 600 主文字色）。
fn title_text(content: String) -> UiNode {
    UiNode::Text {
        content,
        size: 13.0,
        weight: 600,
        color: SemanticColor::Primary,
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
        let prev_cpu = self.cpu_pct.round();
        let prev_freq = self.cpu_freq_mhz / 200;
        let prev_graphics = self.gpu_pct.round();
        let prev_ram = self.ram_pct.round();
        let prev_bat = self.battery_pct;

        if let Some(ref cpu) = batch.cpu {
            let raw = cpu.total_utility_pct.clamp(0.0, 100.0);
            self.cpu_pct = if self.cpu_history.is_empty() {
                raw
            } else {
                // 輕量 2 拍 EMA 平滑（仿 macOS 活動監視器，抑制待機 ±1% 抖動同時維持靈敏反應）
                self.cpu_pct * 0.45 + raw * 0.55
            };
            self.cpu_freq_mhz = cpu.frequency_mhz;
            self.cpu_cores = cpu.logical_cores;
            self.cpu_history.push(self.cpu_pct / 100.0);
        }

        if let Some(ref gpu) = batch.gpu {
            self.gpu_available = true;
            let raw = gpu.utilization_pct.clamp(0.0, 100.0);
            self.gpu_pct = if self.gpu_history.is_empty() {
                raw
            } else {
                self.gpu_pct * 0.40 + raw * 0.60
            };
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
            SystemDisplayMode::All => {
                matches!(
                    self.active_size,
                    WidgetSize::Large4x4 | WidgetSize::XLarge6x4
                ) && (batch.cpu.is_some() || batch.gpu.is_some())
            }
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
            || (self.cpu_pct.round() - prev_cpu).abs() >= 1.0
            || (self.cpu_freq_mhz / 200) != prev_freq
            || (self.gpu_pct.round() - prev_graphics).abs() >= 1.0
            || (self.ram_pct.round() - prev_ram).abs() >= 1.0
            || self.battery_pct != prev_bat
            || self.cpu_history.len() <= 2
    }

    #[allow(clippy::too_many_lines)]
    fn on_render(&self, ctx: &FrameContext) -> UiNode {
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
                );
            }
            SystemDisplayMode::All => {}
        }

        let cpu_color = self.load_color(self.cpu_pct);
        let gpu_color = self.load_color(self.gpu_pct);
        let ram_color = self.load_color(self.ram_pct);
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
        let chart = || UiNode::Sparkline {
            points: self.cpu_history.to_ordered_vec(),
            secondary: self.gpu_series(),
            auto_scale: false,
            // 面積填色維持強調藍；負載警示只由圓環與進度條變色表達
            color: SemanticColor::Accent,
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
                            chart(),
                        ],
                    }
                }
            },
            WidgetSize::Large4x4 => {
                let mut children = vec![
                    title_text("系統".to_string()),
                    rings(12.0, 0.0),
                    self.trend_header(),
                    self.fitted_chart(),
                ];
                for (label, value) in [
                    ("處理器", self.cpu_detail()),
                    ("顯示記憶體", self.gpu_detail()),
                    ("記憶體", self.ram_detail()),
                ] {
                    if !value.is_empty() {
                        children.push(detail_row(label, value));
                    }
                }
                UiNode::VStack {
                    gap: 8.0,
                    padding: 16.0,
                    children,
                }
            }
            WidgetSize::XLarge6x4 => {
                // 圓環同欄等寬（圓心對齊），名稱與明細各自對齊所屬圓環垂直置中；
                // 卡片標題在圓環欄頂端，名稱明細欄以同高空白標題列對齊
                let info = |title: &str, detail: String| {
                    let mut children = vec![UiNode::Spacer, title_text(title.to_string())];
                    if !detail.is_empty() {
                        children.push(UiNode::caption(detail, 11.0, true));
                    }
                    children.push(UiNode::Spacer);
                    UiNode::VStack {
                        gap: 2.0,
                        padding: 0.0,
                        children,
                    }
                };
                let rings_col = UiNode::VStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        title_text("系統".to_string()),
                        Self::metric_ring("", self.cpu_pct, cpu_val, cpu_color),
                        Self::metric_ring("", self.gpu_pct, gpu_val, gpu_color),
                        Self::metric_ring("", self.ram_pct, ram_val, ram_color),
                    ],
                };
                let info_col = UiNode::VStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        title_text(String::new()),
                        info("CPU", self.cpu_detail()),
                        info("GPU", self.gpu_detail()),
                        info("記憶體", self.ram_detail()),
                    ],
                };
                // 三欄皆為直欄：等高並頂端對齊（圓環欄｜名稱明細欄｜走勢圖欄）
                UiNode::HStack {
                    gap: 16.0,
                    padding: 16.0,
                    children: vec![
                        rings_col,
                        info_col,
                        // 走勢圖撐滿右欄全高，標籤緊貼圖上緣 8 DIP
                        UiNode::VStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: vec![self.trend_header(), self.fitted_chart()],
                        },
                    ],
                }
            }
        }
    }
}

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
            deskkit_sdk::FlatNodeKind::Text { content, .. } if content == "3.0 GHz · 4 核心"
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

    /// 各尺寸左上標題「系統」；4x4 / 6x4 的圖例為「色點 + 次要色文字」，GPU 閒置（< 5%）時不列 GPU。
    fn assert_gpu_legend_follows_series(
        widget: &mut SystemUsageWidget,
        idle: MaskedTelemetryBatch,
    ) {
        let legend_of = |widget: &SystemUsageWidget, size: WidgetSize| -> (bool, Vec<String>) {
            let flat = widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            let titled = matches!(
                flat.iter().find_map(|n| match &n.kind {
                    deskkit_sdk::FlatNodeKind::Text { content, size, weight, color, .. } =>
                        Some((content.as_str(), *size, *weight, *color)),
                    _ => None,
                }),
                Some(("系統", s, 600, SemanticColor::Primary)) if (s - 13.0).abs() < f32::EPSILON
            );
            let labels = flat
                .windows(2)
                .filter_map(|pair| match (&pair[0].kind, &pair[1].kind) {
                    (
                        deskkit_sdk::FlatNodeKind::Text { content: dot, .. },
                        deskkit_sdk::FlatNodeKind::Text {
                            content,
                            color: SemanticColor::Secondary,
                            ..
                        },
                    ) if dot == "●" => Some(content.clone()),
                    _ => None,
                })
                .collect();
            (titled, labels)
        };
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            assert_eq!(legend_of(widget, size), (true, vec!["CPU".to_string()]));
        }
        // 2x2 / 4x2 同樣以「系統」為第一個文字節點（左上標題），三種 4x2 樣式皆然
        for style in ["rings", "bars", "sparkline_combo"] {
            assert!(
                widget
                    .on_config_changed(&format!("chart_style = {style}"))
                    .is_ok()
            );
            for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
                assert!(legend_of(widget, size).0, "{style} {size:?}");
            }
        }
        let mut busy = idle;
        if let Some(gpu) = busy.gpu.as_mut() {
            gpu.utilization_pct = 40.0;
        }
        let _ = widget.on_telemetry(&busy);
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            assert_eq!(
                legend_of(widget, size),
                (true, vec!["CPU".to_string(), "GPU".to_string()])
            );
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
            // 高負載：圓環轉為警示紅，走勢圖的面積填色仍是強調藍
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::RingGauge {
                    color: SemanticColor::Danger,
                    ..
                }
            )));
            assert!(flat.iter().all(|n| !matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::Sparkline { color, .. }
                    if *color != SemanticColor::Accent
            )));
        }
        assert!((SystemUsageWidget::ring_ratio(0.6) - 0.02).abs() < f32::EPSILON);
        assert!(SystemUsageWidget::ring_ratio(0.0).abs() < f32::EPSILON);
        assert!((SystemUsageWidget::ring_ratio(50.0) - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn trend_series_fits_peak_with_floor_and_labels_it() {
        // 峰值 40%：滿刻度為 46%，折線頂點落在圖高約 87% 處
        let (primary, secondary, peak) = fit_series(&[0.1, 0.4, 0.2], Some(&[0.05, 0.2]));
        assert!((peak - 0.4).abs() < 1e-6);
        assert!((primary[1] - 0.4 / 0.46).abs() < 1e-4);
        assert!((secondary.unwrap()[1] - 0.2 / 0.46).abs() < 1e-4);
        assert_eq!(trend_caption(peak), "過去 60 秒 · 峰值 40%");

        // 閒置：滿刻度不低於 25%，細微波動不被放大成滿版
        let (idle, _, _) = fit_series(&[0.01, 0.02], None);
        assert!((idle[1] - 0.08).abs() < 1e-4);
        // 滿載與異常值：不超出圖高
        let (full, _, peak) = fit_series(&[1.0, f32::NAN, 2.0], None);
        assert!((peak - 1.0).abs() < 1e-6);
        assert!(full.iter().all(|v| v.is_nan() || *v <= 1.0));
    }
}
