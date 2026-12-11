//! 官方內建小工具：顯示卡監測（各類引擎負載、專用與共用記憶體，驅動有回報時顯示溫度）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FrameContext, GpuDetailSnapshot, PerformanceBatch, RingBuffer, SemanticColor, UiNode, Widget,
    WidgetSize,
};

const HISTORY_LEN: usize = 60;

/// 顯示卡監測小工具的呈現風格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GpuStyle {
    /// 整體負載數字與 60 秒走勢
    Trend,
    /// 整體負載圓環
    Ring,
}

/// 顯示卡監測小工具實例狀態。
#[derive(Debug)]
pub struct GpuMonitorWidget {
    style: GpuStyle,
    detail: Option<GpuDetailSnapshot>,
    history: RingBuffer<f32, HISTORY_LEN>,
    high_load_threshold: f32,
    show_temperature: bool,
}

impl Default for GpuMonitorWidget {
    fn default() -> Self {
        Self {
            style: GpuStyle::Trend,
            detail: None,
            history: RingBuffer::new(),
            high_load_threshold: 85.0,
            show_temperature: true,
        }
    }
}

/// 以 GB 為單位格式化「已用 / 總量」（二進位換算，沿用工作管理員標示）。
fn format_usage(used: u64, total: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    #[allow(clippy::cast_precision_loss)]
    let (used, total) = (used as f64 / GIB, total as f64 / GIB);
    if total > 0.05 {
        format!("{used:.1} / {total:.1} GB")
    } else {
        format!("{used:.1} GB")
    }
}

/// 將 Windows GPU 引擎類型名稱轉為繁體中文顯示名稱（未知類型保留原名）。
fn engine_display_name(kind: &str) -> String {
    let lower = kind.to_ascii_lowercase();
    let known = match lower.as_str() {
        "3d" => "3D",
        "copy" => "複製",
        "videodecode" => "視訊解碼",
        "videoencode" => "視訊編碼",
        "videoprocessing" => "視訊處理",
        "cuda" => "CUDA",
        "overlay" | "legacy overlay" => "覆疊",
        "security" => "安全性",
        "vr" => "虛擬實境",
        _ if lower.starts_with("compute") => "運算",
        _ if lower.starts_with("high priority 3d") => "高優先 3D",
        _ if lower.starts_with("high priority compute") => "高優先運算",
        _ => "",
    };
    if known.is_empty() {
        kind.to_string()
    } else {
        known.to_string()
    }
}

/// 走勢圖縱軸的最小跨度：20 個百分點（序列值為 `0.0..=1.0` 的比例）。
const MIN_TREND_SPAN: f32 = 0.20;

/// 把 `0.0..=1.0` 的使用率序列依資料範圍重新映射到 `0.0..=1.0`。
///
/// 縱軸範圍取資料的最小值到最大值、上下各留一成邊距，跨度不足 20 個百分點時以資料中點
/// 為中心補足，並限制在 0%–100% 之內；因此平穩的負載仍看得出起伏，又不會把雜訊放大成劇烈波動。
fn scale_to_data_range(points: &[f32]) -> Vec<f32> {
    let finite = || points.iter().copied().filter(|v| v.is_finite());
    let low = finite().fold(f32::INFINITY, f32::min);
    let high = finite().fold(f32::NEG_INFINITY, f32::max);
    if low > high {
        return points.to_vec();
    }
    let half = ((high - low) * 0.6).max(MIN_TREND_SPAN * 0.5);
    let mid = f32::midpoint(low, high);
    let (mut bottom, mut top) = (mid - half, mid + half);
    if bottom < 0.0 {
        top -= bottom;
        bottom = 0.0;
    }
    if top > 1.0 {
        bottom = (bottom - (top - 1.0)).max(0.0);
        top = 1.0;
    }
    let span = (top - bottom).max(f32::EPSILON);
    points
        .iter()
        .map(|v| ((v - bottom) / span).clamp(0.0, 1.0))
        .collect()
}

impl GpuMonitorWidget {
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
                        self.style = if value == "ring" {
                            GpuStyle::Ring
                        } else {
                            GpuStyle::Trend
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

    /// 整體負載：最忙碌引擎類型的使用率（與工作管理員總覽一致）。
    fn overall_pct(&self) -> f32 {
        self.detail
            .as_ref()
            .and_then(|d| d.engines.first())
            .map_or(0.0, |e| e.utilization_pct)
    }

    fn temperature(&self) -> Option<f32> {
        if self.show_temperature {
            self.detail.as_ref().and_then(|d| d.temperature_c)
        } else {
            None
        }
    }

    fn title(&self) -> UiNode {
        let name = self
            .detail
            .as_ref()
            .map(|d| d.adapter_name.trim())
            .filter(|n| !n.is_empty() && *n != "GPU")
            .unwrap_or("顯示卡");
        UiNode::Text {
            content: name.to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    fn pct_text(&self) -> String {
        if self.detail.is_some() {
            format!("{:.0}%", self.overall_pct())
        } else {
            "--".to_string()
        }
    }

    fn ring(&self) -> UiNode {
        let pct = self.overall_pct();
        UiNode::RingGauge {
            label: String::new(),
            ratio: (pct / 100.0).clamp(0.0, 1.0),
            value_text: self.pct_text(),
            color: self.load_color(pct),
        }
    }

    fn focus_number(&self, size: f32) -> UiNode {
        let pct = self.overall_pct();
        let color = match self.load_color(pct) {
            SemanticColor::Accent => SemanticColor::Primary,
            other => other,
        };
        UiNode::Text {
            content: self.pct_text(),
            size,
            weight: 500,
            color,
            tabular_nums: true,
            ellipsis: false,
        }
    }

    /// 最忙碌引擎名稱與溫度（有回報時）組成的註解。
    fn status_caption(&self) -> String {
        let Some(detail) = self.detail.as_ref() else {
            return "等待資料".to_string();
        };
        let mut parts: Vec<String> = Vec::with_capacity(2);
        if let Some(engine) = detail.engines.first() {
            parts.push(engine_display_name(&engine.kind));
        }
        if let Some(celsius) = self.temperature() {
            parts.push(format!("{celsius:.0}°C"));
        }
        parts.join(" · ")
    }

    fn sparkline(&self) -> UiNode {
        UiNode::Sparkline {
            points: self.history.to_ordered_vec(),
            secondary: None,
            auto_scale: false,
            color: self.load_color(self.overall_pct()),
        }
    }

    /// 縱軸依資料範圍縮放的走勢圖（4x4 / 6x4）：負載平穩時折線不再貼成一條近乎水平的線。
    fn ranged_sparkline(&self) -> UiNode {
        UiNode::Sparkline {
            points: scale_to_data_range(&self.history.to_ordered_vec()),
            secondary: None,
            auto_scale: false,
            color: self.load_color(self.overall_pct()),
        }
    }

    /// 走勢圖上方的說明列：左側標示圖表內容，右側為近 60 秒的最高與平均使用率。
    fn trend_caption_row(&self) -> UiNode {
        let points = self.history.to_ordered_vec();
        let mut children = vec![
            UiNode::caption("使用率 · 60 秒", 11.0, true),
            UiNode::Spacer,
        ];
        if !points.is_empty() {
            let peak = points.iter().copied().fold(0.0_f32, f32::max);
            #[allow(clippy::cast_precision_loss)]
            let mean = points.iter().sum::<f32>() / points.len() as f32;
            children.push(UiNode::caption(
                format!("最高 {:.0}% · 平均 {:.0}%", peak * 100.0, mean * 100.0),
                11.0,
                true,
            ));
        }
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children,
        }
    }

    /// 專用／共用記憶體進度條（總量未知時不顯示該條，避免無意義的空條）。
    fn memory_bars(&self) -> Vec<UiNode> {
        let Some(detail) = self.detail.as_ref() else {
            return Vec::new();
        };
        let mut bars = Vec::with_capacity(2);
        for (label, used, total) in [
            (
                "專用記憶體",
                detail.dedicated_used_bytes,
                detail.dedicated_total_bytes,
            ),
            (
                "共用記憶體",
                detail.shared_used_bytes,
                detail.shared_total_bytes,
            ),
        ] {
            if total == 0 {
                continue;
            }
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let ratio = (used as f64 / total as f64).clamp(0.0, 1.0) as f32;
            bars.push(UiNode::ProgressBar {
                label: label.to_string(),
                ratio,
                value_text: format_usage(used, total),
                color: self.load_color(ratio * 100.0),
            });
        }
        bars
    }

    /// 卡面上列出的兩類引擎：最忙碌的引擎（焦點數字的來源）一定在內，
    /// 其餘名額依序給「3D」與「視訊解碼」，仍不足時才補其他引擎。
    ///
    /// 一般情況最忙碌的就是 3D，因此呈現為「3D、視訊解碼」；
    /// 其他引擎（例如運算）最忙時則為「運算、3D」，焦點數字不會對不上任何一格。
    fn headline_engines(detail: &GpuDetailSnapshot) -> Vec<&deskkit_sdk::GpuEngineUsage> {
        let mut picked: Vec<&deskkit_sdk::GpuEngineUsage> = Vec::with_capacity(2);
        let preferred = ["3d", "videodecode"].into_iter().filter_map(|kind| {
            detail
                .engines
                .iter()
                .find(|e| e.kind.eq_ignore_ascii_case(kind))
        });
        for engine in detail
            .engines
            .first()
            .into_iter()
            .chain(preferred)
            .chain(detail.engines.iter())
        {
            if picked.len() < 2 && !picked.iter().any(|p| std::ptr::eq(*p, engine)) {
                picked.push(engine);
            }
        }
        picked
    }

    /// 引擎負載（一列兩組：見 [`Self::headline_engines`]）：每組為「名稱 數值」，數值緊鄰名稱右側。
    ///
    /// 兩組各佔半張卡片並靠左，第二組從卡片中線起排：組內間距 6 DIP、組間留白遠大於 24 DIP，
    /// 閱讀順序一看就是「3D 31%」「視訊解碼 12%」兩個配對，而不是四個等距的欄位。
    /// 只留一列，把高度還給走勢圖；等寬欄由兩欄格線提供，格線包在橫列內才不會在直欄中搶佔走勢圖的高度。
    fn engine_columns(&self) -> Option<UiNode> {
        let detail = self.detail.as_ref()?;
        if detail.engines.is_empty() {
            return None;
        }
        let engines = Self::headline_engines(detail);
        let row = |engine: &deskkit_sdk::GpuEngineUsage| UiNode::HStack {
            gap: 6.0,
            padding: 0.0,
            children: vec![
                UiNode::Text {
                    content: engine_display_name(&engine.kind),
                    size: 12.0,
                    weight: 400,
                    color: SemanticColor::Secondary,
                    tabular_nums: false,
                    ellipsis: true,
                },
                UiNode::Text {
                    content: format!("{:.0}%", engine.utilization_pct),
                    size: 12.0,
                    weight: 500,
                    color: SemanticColor::Primary,
                    tabular_nums: true,
                    ellipsis: false,
                },
                UiNode::Spacer,
            ],
        };
        let column = |index: usize| UiNode::VStack {
            gap: 8.0,
            padding: 0.0,
            children: engines.get(index).copied().map(row).into_iter().collect(),
        };
        Some(UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::Grid {
                columns: 2,
                // 溝槽 24 DIP：即使左組名稱很長，其數值與右組名稱之間仍至少隔 24 DIP
                gap: 24.0,
                padding: 0.0,
                children: vec![column(0), column(1)],
            }],
        })
    }

    fn render_small(&self) -> UiNode {
        // 優先呈現專用記憶體；內建顯示卡沒有專用記憶體時改呈現共用記憶體
        let (used, total) = self.detail.as_ref().map_or((0, 0), |d| {
            if d.dedicated_total_bytes > 0 {
                (d.dedicated_used_bytes, d.dedicated_total_bytes)
            } else {
                (d.shared_used_bytes, d.shared_total_bytes)
            }
        });
        if self.style == GpuStyle::Ring {
            let caption = if total > 0 {
                format_usage(used, total)
            } else {
                self.status_caption()
            };
            return UiNode::VStack {
                gap: 4.0,
                padding: 16.0,
                children: vec![
                    self.title(),
                    self.ring(),
                    UiNode::caption(format!("[center]{caption}"), 11.0, true),
                ],
            };
        }
        let mut children = vec![
            self.title(),
            self.focus_number(36.0),
            UiNode::caption(self.status_caption(), 11.0, true),
        ];
        if total > 0 {
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let ratio = (used as f64 / total as f64).clamp(0.0, 1.0) as f32;
            children.push(UiNode::caption(format_usage(used, total), 11.0, true));
            children.push(UiNode::ProgressBar {
                label: String::new(),
                ratio,
                value_text: String::new(),
                color: self.load_color(ratio * 100.0),
            });
        }
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children,
        }
    }

    fn render_medium(&self) -> UiNode {
        let ring_style = self.style == GpuStyle::Ring;
        let left = if ring_style {
            self.ring()
        } else {
            UiNode::VStack {
                gap: 2.0,
                padding: 0.0,
                children: vec![
                    self.title(),
                    self.focus_number(40.0),
                    UiNode::caption(self.status_caption(), 11.0, true),
                ],
            }
        };
        let mut right_children = if ring_style {
            vec![
                self.title(),
                UiNode::caption(self.status_caption(), 11.0, true),
                UiNode::Spacer,
            ]
        } else {
            Vec::new()
        };
        right_children.extend(self.memory_bars());
        if !ring_style {
            // 走勢圖上方標示它畫的是什麼與目前值，不讓折線孤懸在欄底
            right_children.push(UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: vec![
                    UiNode::caption("使用率 · 60 秒", 11.0, true),
                    UiNode::Spacer,
                    UiNode::Text {
                        content: self.pct_text(),
                        size: 11.0,
                        weight: 500,
                        color: SemanticColor::Primary,
                        tabular_nums: true,
                        ellipsis: false,
                    },
                ],
            });
            right_children.push(self.sparkline());
        }
        let right = UiNode::VStack {
            gap: if ring_style { 6.0 } else { 4.0 },
            padding: 0.0,
            children: right_children,
        };
        UiNode::HStack {
            gap: 16.0,
            padding: 16.0,
            children: vec![left, right],
        }
    }

    fn render_large(&self) -> UiNode {
        let temperature = self
            .temperature()
            .map_or_else(String::new, |c| format!("[flame] {c:.0}°C"));
        let mut children = vec![UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                self.title(),
                UiNode::Spacer,
                UiNode::caption(temperature, 11.0, true),
            ],
        }];
        if self.style == GpuStyle::Ring {
            children.push(self.ring());
        } else {
            children.push(self.focus_number(40.0));
            // 說明列佔去一列高度，圖區因此縮小、下方表格上移
            children.push(self.trend_caption_row());
            children.push(self.ranged_sparkline());
        }
        children.extend(self.engine_columns());
        children.extend(self.memory_bars());
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children,
        }
    }
}

impl Widget for GpuMonitorWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.gpu-monitor"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_performance(&mut self, batch: &PerformanceBatch) -> bool {
        let Some(ref detail) = batch.gpu_detail else {
            return false;
        };
        self.detail = Some(detail.clone());
        self.history.push(self.overall_pct() / 100.0);
        true
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => self.render_medium(),
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => self.render_large(),
        }
    }
}

deskkit_sdk::export_widget!(GpuMonitorWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{FlatNodeKind, GpuEngineUsage, ThemeMode};

    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn batch(temperature_c: Option<f32>) -> PerformanceBatch {
        PerformanceBatch {
            gpu_detail: Some(GpuDetailSnapshot {
                adapter_name: "RTX 4070".to_string(),
                engines: vec![
                    GpuEngineUsage {
                        kind: "3D".to_string(),
                        utilization_pct: 41.0,
                    },
                    GpuEngineUsage {
                        kind: "VideoDecode".to_string(),
                        utilization_pct: 12.0,
                    },
                    GpuEngineUsage {
                        kind: "Copy".to_string(),
                        utilization_pct: 3.0,
                    },
                ],
                dedicated_used_bytes: 3 * GIB,
                dedicated_total_bytes: 12 * GIB,
                shared_used_bytes: GIB / 2,
                shared_total_bytes: 16 * GIB,
                temperature_c,
            }),
            ..PerformanceBatch::default()
        }
    }

    fn texts(widget: &GpuMonitorWidget, size: WidgetSize) -> Vec<String> {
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
    fn localizes_engine_names_and_formats_memory() {
        assert_eq!(engine_display_name("3D"), "3D");
        assert_eq!(engine_display_name("VideoDecode"), "視訊解碼");
        assert_eq!(engine_display_name("Compute_0"), "運算");
        assert_eq!(engine_display_name("Mystery"), "Mystery");
        assert_eq!(format_usage(3 * GIB, 12 * GIB), "3.0 / 12.0 GB");
        assert_eq!(format_usage(GIB / 2, 0), "0.5 GB");
    }

    #[test]
    fn shows_temperature_only_when_driver_reports_it() {
        let mut widget = GpuMonitorWidget::default();
        assert!(texts(&widget, WidgetSize::Small2x2).contains(&"--".to_string()));

        assert!(widget.on_performance(&batch(None)));
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
        ] {
            let all = texts(&widget, size);
            assert!(all.contains(&"41%".to_string()));
            assert!(all.contains(&"RTX 4070".to_string()));
            assert!(all.iter().all(|t| !t.contains('°')));
        }

        assert!(widget.on_performance(&batch(Some(63.4))));
        assert!(
            texts(&widget, WidgetSize::Medium4x2)
                .iter()
                .any(|t| t == "3D · 63°C")
        );
        assert!(
            texts(&widget, WidgetSize::Large4x4)
                .iter()
                .any(|t| t.contains("63°C"))
        );

        assert!(widget.on_config_changed("show_temperature = false").is_ok());
        assert!(
            texts(&widget, WidgetSize::Large4x4)
                .iter()
                .all(|t| !t.contains('°'))
        );
    }

    #[test]
    fn trend_axis_follows_data_range_with_minimum_span() {
        // 平穩負載（30%–34%）：跨度補足為 20 個百分點（22%–42%），折線落在圖區中段
        let flat = scale_to_data_range(&[0.30, 0.34, 0.32]);
        assert!((flat[0] - 0.4).abs() < 0.01 && (flat[1] - 0.6).abs() < 0.01);
        // 起伏大（10%–90%）：範圍 2%–98%，上下各留邊距
        let wide = scale_to_data_range(&[0.10, 0.90]);
        assert!(wide[0] > 0.05 && wide[0] < 0.12 && wide[1] > 0.88 && wide[1] < 0.95);
        // 貼近 0% 時範圍不會低於 0%
        let idle = scale_to_data_range(&[0.0, 0.02]);
        assert!(idle[0].abs() < 0.001 && (idle[1] - 0.1).abs() < 0.01);
        assert_eq!(scale_to_data_range(&[]).len(), 0);

        // 4x4：走勢圖上方有說明列（最高與平均），圖表使用依範圍縮放後的序列
        let mut widget = GpuMonitorWidget::default();
        assert!(widget.on_performance(&batch(None)));
        let nodes = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Large4x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        assert!(nodes.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, .. } if content == "最高 41% · 平均 41%"
        )));
        assert!(nodes.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Sparkline { primary, .. }
                if primary.len() == 1 && (primary[0] - 0.5).abs() < 0.01
        )));
    }

    #[test]
    fn large_card_lists_two_engines_in_one_row() {
        let mut widget = GpuMonitorWidget::default();
        assert!(widget.on_performance(&batch(None)));
        // 3D 最忙：一列兩組「3D 41%」「視訊解碼 12%」，其餘引擎不列（高度還給走勢圖）
        let all = texts(&widget, WidgetSize::Large4x4);
        assert!(all.contains(&"3D".to_string()) && all.contains(&"視訊解碼".to_string()));
        // 每組內數值緊接在名稱之後（中間沒有把數值推到欄尾的彈性間隔），兩組之間溝槽 ≥ 24 DIP
        let flat = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Large4x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        for (name, value) in [("3D", "41%"), ("視訊解碼", "12%")] {
            let label = flat.iter().position(
                |n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == name),
            );
            assert!(label.is_some(), "{name}");
            let next = label.and_then(|i| flat.get(i + 1));
            assert!(
                next.is_some_and(|n| n.parent == label.and_then(|i| flat[i].parent)
                    && matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == value)),
                "{name}"
            );
        }
        assert!(flat.iter().any(
            |n| matches!(n.kind, FlatNodeKind::Grid { columns: 2 }) && n.style.gap >= 24.0
        ));
        assert!(!all.contains(&"複製".to_string()));

        // 其他引擎最忙時：它（焦點數字的來源）一定列出，另一格給 3D
        let mut compute = batch(None);
        if let Some(detail) = compute.gpu_detail.as_mut() {
            detail.engines.insert(
                0,
                GpuEngineUsage {
                    kind: "Compute_0".to_string(),
                    utilization_pct: 88.0,
                },
            );
        }
        assert!(widget.on_performance(&compute));
        let all = texts(&widget, WidgetSize::Large4x4);
        assert!(all.contains(&"88%".to_string()));
        assert!(all.contains(&"運算".to_string()) && all.contains(&"3D".to_string()));
        assert!(!all.contains(&"視訊解碼".to_string()));

        // 沒有 3D／視訊解碼引擎時，依使用率補滿兩格
        let mut other = batch(None);
        if let Some(detail) = other.gpu_detail.as_mut() {
            detail.engines = vec![
                GpuEngineUsage {
                    kind: "Copy".to_string(),
                    utilization_pct: 9.0,
                },
                GpuEngineUsage {
                    kind: "VideoEncode".to_string(),
                    utilization_pct: 2.0,
                },
            ];
        }
        assert!(widget.on_performance(&other));
        let all = texts(&widget, WidgetSize::Large4x4);
        assert!(all.contains(&"複製".to_string()) && all.contains(&"視訊編碼".to_string()));
    }

    #[test]
    fn ring_style_replaces_trend_with_a_single_gauge() {
        let mut widget = GpuMonitorWidget::default();
        assert!(widget.on_init("display_style = ring").is_ok());
        assert!(widget.on_performance(&batch(Some(58.0))));
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
        ] {
            let flat = widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            let rings = flat
                .iter()
                .filter(|n| matches!(n.kind, FlatNodeKind::RingGauge { .. }))
                .count();
            let trends = flat
                .iter()
                .filter(|n| matches!(n.kind, FlatNodeKind::Sparkline { .. }))
                .count();
            assert_eq!((rings, trends), (1, 0), "{size:?}");
        }
    }
}
