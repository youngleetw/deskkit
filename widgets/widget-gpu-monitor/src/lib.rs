//! 官方內建小工具：顯示卡監測（各類引擎負載、專用與共用記憶體，驅動有回報時顯示溫度）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FrameContext, GpuDetailSnapshot, PerformanceBatch, RingBuffer, SemanticColor, UiNode, Widget,
    WidgetSize,
};

const HISTORY_LEN: usize = 60;
/// 引擎負載列兩組之間的最小間距 (DIP)：左組名稱再長，其數值與右組名稱仍至少隔這麼遠。
const ENGINE_GROUP_GAP: f32 = 24.0;
/// 4×4 / 6×4 說明列＋走勢圖組的伸展係數（上下彈性間隔為 1）：剩餘高度約 45 DIP 時
/// 走勢圖多分到約 19 DIP，加上最小高度 36 DIP 約為 56 DIP。
const TREND_GROUP_GROW: f32 = 1.5;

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

/// 把 `0.0..=1.0` 的使用率序列以固定 0–100% 刻度輸出（搭配 `auto_scale: false`）：
/// 數值不依峰值放大，低使用率就貼近圖底；超出範圍的值限制在圖高內。
fn fit_to_full_scale(points: &[f32]) -> Vec<f32> {
    points.iter().map(|v| v.clamp(0.0, 1.0)).collect()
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
            color: SemanticColor::Secondary,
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

    /// 固定 0–100% 刻度的走勢圖（見 [`fit_to_full_scale`]），大尺寸加水平參考格線。
    fn sparkline(&self, grid_lines: u8) -> UiNode {
        UiNode::Sparkline {
            points: fit_to_full_scale(&self.history.to_ordered_vec()),
            secondary: None,
            auto_scale: false,
            color: self.load_color(self.overall_pct()),
        }
        .with_grid_lines(grid_lines)
    }

    /// 走勢圖上方的說明列：左側標示圖表內容，右側為近 60 秒的峰值與平均使用率
    /// （「峰值」用語與系統使用量的走勢標籤一致，兩者取同一定義的 GPU 使用率）。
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
                format!("峰值 {:.0}% · 平均 {:.0}%", peak * 100.0, mean * 100.0),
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

    /// 卡面引擎列列出的其他引擎（至多兩類）：最忙碌的引擎就是焦點數字本身，不再重複列出；
    /// 名額依序給「3D」與「視訊解碼」，仍不足時才依使用率補其他引擎。
    ///
    /// 一般情況最忙碌的就是 3D，因此呈現為「視訊解碼、複製」這類焦點數字之外的負載；
    /// 其他引擎（例如運算）最忙時則為「3D、視訊解碼」。
    fn headline_engines(detail: &GpuDetailSnapshot) -> Vec<&deskkit_sdk::GpuEngineUsage> {
        let mut picked: Vec<&deskkit_sdk::GpuEngineUsage> = Vec::with_capacity(2);
        let busiest = detail.engines.first();
        let preferred = ["3d", "videodecode"].into_iter().filter_map(|kind| {
            detail
                .engines
                .iter()
                .find(|e| e.kind.eq_ignore_ascii_case(kind))
        });
        for engine in preferred.chain(detail.engines.iter()) {
            let is_busiest = busiest.is_some_and(|b| std::ptr::eq(b, engine));
            if picked.len() < 2 && !is_busiest && !picked.iter().any(|p| std::ptr::eq(*p, engine)) {
                picked.push(engine);
            }
        }
        picked
    }

    /// 引擎負載（一列至多兩組：見 [`Self::headline_engines`]）：每組為「名稱 數值」，數值緊鄰名稱右側。
    ///
    /// 第一組靠左、第二組靠右（右緣與上方「峰值 · 平均」說明列同樣對齊卡片內距右緣），
    /// 兩組之間由彈性間隔撐開：組內間距 6 DIP、組間至少 24 DIP，
    /// 閱讀順序一看就是「視訊解碼 12%」「複製 3%」兩個配對，而不是四個等距的欄位。
    /// 只有最忙碌的引擎（已是焦點數字）時不畫這一列。
    fn engine_columns(&self) -> Option<UiNode> {
        let detail = self.detail.as_ref()?;
        let engines = Self::headline_engines(detail);
        if engines.is_empty() {
            return None;
        }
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
            ],
        };
        let mut children: Vec<UiNode> = Vec::with_capacity(3);
        children.extend(engines.first().copied().map(row));
        // 彈性間隔把第二組推到右緣；橫列間距 24 DIP 保證兩組之間至少隔 24 DIP
        children.push(UiNode::Spacer);
        children.extend(engines.get(1).copied().map(row));
        Some(UiNode::HStack {
            gap: ENGINE_GROUP_GAP / 2.0,
            padding: 0.0,
            children,
        })
    }

    /// 2×2 的記憶體次要說明（例：`記憶體 3.2 / 12.0 GB`）：優先呈現專用記憶體；
    /// 內建顯示卡沒有專用記憶體時改呈現共用記憶體（`共用 …`）；兩者總量皆未知時為 `None`。
    fn small_memory_caption(&self) -> Option<String> {
        let detail = self.detail.as_ref()?;
        let (label, used, total) = if detail.dedicated_total_bytes > 0 {
            (
                "記憶體",
                detail.dedicated_used_bytes,
                detail.dedicated_total_bytes,
            )
        } else {
            ("共用", detail.shared_used_bytes, detail.shared_total_bytes)
        };
        (total > 0).then(|| format!("{label} {}", format_usage(used, total)))
    }

    /// 2×2：標題、焦點數字，其正下方的橫條即為同一個使用率（與焦點數字一致），
    /// 再下為最忙引擎與溫度、記憶體次要小字（文字標明「記憶體」，不另畫無標籤的記憶體橫條）。
    fn render_small(&self) -> UiNode {
        let memory = self.small_memory_caption();
        if self.style == GpuStyle::Ring {
            let caption = memory.unwrap_or_else(|| self.status_caption());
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
        let mut children = vec![self.title(), self.focus_number(36.0)];
        if self.detail.is_some() {
            let pct = self.overall_pct();
            children.push(UiNode::ProgressBar {
                label: String::new(),
                ratio: (pct / 100.0).clamp(0.0, 1.0),
                value_text: String::new(),
                color: self.load_color(pct),
            });
        }
        children.push(UiNode::caption(self.status_caption(), 11.0, true));
        children.extend(memory.map(|text| UiNode::caption(text, 11.0, true)));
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
                    self.focus_number(36.0),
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
            right_children.push(self.sparkline(2));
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
            children.push(
                self.ring()
                    .with_stroke_width(10.5)
                    .with_value_font_size(32.0),
            );
        } else {
            // 標題、主數字、分隔線、帶參考格線的 60 秒走勢圖、分隔線、引擎與記憶體進度條：
            // 取消上下冗餘彈性空白，走勢圖填滿中段高度，層次緊湊
            children.push(self.focus_number(36.0));
            children.push(UiNode::divider());
            children.push(UiNode::VStack {
                gap: 4.0,
                padding: 0.0,
                children: vec![self.trend_caption_row(), self.sparkline(3)],
            });
        }
        let engines = self.engine_columns();
        let bars = self.memory_bars();
        if engines.is_some() || !bars.is_empty() {
            children.push(UiNode::divider());
        }
        children.extend(engines);
        children.extend(bars);
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children,
        }
    }

    /// 6×4 左欄主引擎副標（不含溫度，避免與標題列右上角溫度重複）。
    fn busiest_engine_caption(&self) -> String {
        let Some(detail) = self.detail.as_ref() else {
            return "等待資料".to_string();
        };
        detail.engines.first().map_or_else(
            || "顯示卡負載".to_string(),
            |engine| format!("{} 引擎", engine_display_name(&engine.kind)),
        )
    }

    /// 6×4 專屬雙欄監測面板：左欄為顯卡名稱、溫度、焦點數據（或大圓環）與專用／共用記憶體條；
    /// 右欄以垂直細分隔線區隔，放大呈現帶參考格線的 60 秒走勢圖與次要引擎負載。
    fn render_xlarge(&self) -> UiNode {
        let temperature = self
            .temperature()
            .map_or_else(String::new, |c| format!("[flame] {c:.0}°C"));
        let mut left = vec![UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                self.title(),
                UiNode::Spacer,
                UiNode::caption(temperature, 11.0, true),
            ],
        }];
        if self.style == GpuStyle::Ring {
            left.push(
                self.ring()
                    .with_stroke_width(11.0)
                    .with_value_font_size(34.0),
            );
        } else {
            left.push(self.focus_number(36.0));
            left.push(UiNode::caption(self.busiest_engine_caption(), 12.0, true));
            left.push(UiNode::Spacer);
        }
        let bars = self.memory_bars();
        if !bars.is_empty() {
            left.push(UiNode::divider());
            left.extend(bars);
        }

        let mut right = vec![UiNode::VStack {
            gap: 6.0,
            padding: 0.0,
            children: vec![self.trend_caption_row(), self.sparkline(3)],
        }];
        if let Some(engines) = self.engine_columns() {
            right.push(UiNode::divider());
            right.push(engines);
        }

        UiNode::HStack {
            gap: 16.0,
            padding: 16.0,
            children: vec![
                UiNode::VStack {
                    gap: 8.0,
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
        // 只在快照有變時才請求重繪：閒置的 GPU 送來的快照完全相同（GpuDetail 頻道
        // 至少 1.9 秒才輪詢一次，未更新時宿主重送同一幀），無條件回傳 true 會讓
        // 每分鐘數十倍的全量 WASM 渲染白白燒掉（與處理序排行的 dirty 旗標同一做法；
        // 快照型別已自帶 PartialEq）。
        let changed = self.detail.as_ref() != Some(detail);
        if changed {
            self.detail = Some(detail.clone());
        }
        // 走勢視窗仍逐秒推進一格：「60 秒」時軸必須對應真實時間，
        // 只在有變時記點會把時間刻度拉長；環形緩衝區滿載時覆蓋最舊樣本，不會無限成長。
        self.history.push(self.overall_pct() / 100.0);
        changed
    }

    /// 4×4 走勢樣式：走勢圖組伸展填滿中段；6×4 雙欄面板以 `1.0 : 1.25` 分配左右欄寬度；
    /// 標題列與引擎配對列皆關閉多餘 `flex_grow`，讓「名稱＋數值」緊鄰配對而不被拉成四等分。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<deskkit_sdk::FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        if matches!(ctx.size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4) {
            // 標題列與走勢說明列不垂直膨脹
            for node in &mut flat {
                if node.id != 0 && matches!(node.kind, deskkit_sdk::FlatNodeKind::HStack) {
                    node.style.flex_grow = 0.0;
                }
            }
            // 引擎列內的配對組（`HStack [名稱, 數值]`）改採起點緊靠，確保數值緊接名稱 6 DIP
            let pair_rows: Vec<u32> = flat
                .iter()
                .filter(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::HStack))
                .filter(|n| {
                    n.parent.is_some_and(|pid| {
                        flat.iter()
                            .find(|p| p.id == pid)
                            .is_some_and(|p| matches!(p.kind, deskkit_sdk::FlatNodeKind::HStack))
                    })
                })
                .map(|n| n.id)
                .collect();
            for node in &mut flat {
                if pair_rows.contains(&node.id) {
                    node.style.flex_grow = 0.0;
                    node.style.justify = deskkit_sdk::JustifyMode::Start;
                }
            }
        }
        if ctx.size == WidgetSize::Large4x4 {
            let group = flat.iter().find_map(|n| match n.kind {
                deskkit_sdk::FlatNodeKind::Sparkline { .. } => n.parent,
                _ => None,
            });
            if let Some(node) = flat.iter_mut().find(|n| Some(n.id) == group) {
                node.style.flex_grow = TREND_GROUP_GROW;
            }
        } else if ctx.size == WidgetSize::XLarge6x4 {
            let mut cols = flat.iter_mut().filter(|n| {
                n.parent == Some(0) && matches!(n.kind, deskkit_sdk::FlatNodeKind::VStack)
            });
            if let Some(left) = cols.next() {
                left.style.flex_grow = 1.0;
            }
            if let Some(right) = cols.next() {
                right.style.flex_grow = 1.25;
            }
            let group = flat.iter().find_map(|n| match n.kind {
                deskkit_sdk::FlatNodeKind::Sparkline { .. } => n.parent,
                _ => None,
            });
            if let Some(node) = flat.iter_mut().find(|n| Some(n.id) == group) {
                node.style.flex_grow = 1.0;
            }
        }
        flat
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
    fn trend_axis_is_fixed_zero_to_hundred_percent() {
        // 9–14% 的小波動：原樣畫在圖高 9–14% 處（不依峰值放大），底部固定為 0%
        let calm = fit_to_full_scale(&[0.09, 0.14, 0.11]);
        assert!((calm[0] - 0.09).abs() < 1e-4 && (calm[1] - 0.14).abs() < 1e-4);
        // 峰值 60%：畫在圖高 60%
        let busy = fit_to_full_scale(&[0.30, 0.60]);
        assert!((busy[0] - 0.3).abs() < 1e-4 && (busy[1] - 0.6).abs() < 1e-4);
        // 超出範圍的值：限制在圖高內
        let clipped = fit_to_full_scale(&[-0.2, 1.5]);
        assert!(clipped[0].abs() < 1e-4 && (clipped[1] - 1.0).abs() < 1e-4);
        // 閒置與異常值：不超出圖高
        let idle = fit_to_full_scale(&[0.0, 0.02, f32::NAN]);
        assert!(idle[0].abs() < 1e-4 && (idle[1] - 0.02).abs() < 1e-4);
        assert_eq!(fit_to_full_scale(&[]).len(), 0);

        // 4x4：走勢圖上方有說明列（峰值與平均，用語與系統使用量一致），圖表使用固定刻度的序列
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
            FlatNodeKind::Text { content, .. } if content == "峰值 41% · 平均 41%"
        )));
        assert!(nodes.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Sparkline { primary, .. }
                if primary.len() == 1 && (primary[0] - 0.41).abs() < 0.01
        )));
    }

    /// 相同的 GPU 快照不重複請求重繪（只在有變時重繪），但走勢視窗仍逐秒推進，
    /// 「60 秒」時軸不會因為變更偵測而失真。
    #[test]
    fn identical_gpu_snapshot_does_not_request_redraw() {
        let mut widget = GpuMonitorWidget::default();
        // 首筆快照：從無到有，請求重繪
        assert!(widget.on_performance(&batch(None)));
        // 之後兩筆完全相同：不重繪
        assert!(!widget.on_performance(&batch(None)));
        assert!(!widget.on_performance(&batch(None)));
        // 走勢仍逐秒記錄：3 個取樣點
        assert_eq!(widget.history.len(), 3);
        // 負載變化的快照再次請求重繪
        let mut busier = batch(None);
        if let Some(detail) = busier.gpu_detail.as_mut() {
            detail.engines[0].utilization_pct = 77.0;
        }
        assert!(widget.on_performance(&busier));
        assert_eq!(widget.history.len(), 4);
    }

    #[test]
    fn large_card_lists_two_engines_in_one_row() {
        let mut widget = GpuMonitorWidget::default();
        assert!(widget.on_performance(&batch(None)));
        // 3D 最忙（焦點數字 41%）：引擎列不重複 3D，改列「視訊解碼 12%」「複製 3%」
        let all = texts(&widget, WidgetSize::Large4x4);
        assert!(!all.contains(&"3D".to_string()));
        assert!(all.contains(&"視訊解碼".to_string()) && all.contains(&"複製".to_string()));
        // 每組內數值緊接在名稱之後（中間沒有把數值推到欄尾的彈性間隔），兩組之間溝槽 ≥ 24 DIP
        let flat = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Large4x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        for (name, value) in [("視訊解碼", "12%"), ("複製", "3%")] {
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
        // 兩組之間是彈性間隔（第二組靠右對齊卡片內距右緣），間隔兩側各一份列距合計 ≥ 24 DIP
        let first_group = flat
            .iter()
            .position(
                |n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "視訊解碼"),
            )
            .and_then(|i| flat[i].parent);
        let engine_row = first_group.and_then(|g| flat.iter().find(|n| n.id == g)?.parent);
        let row_children: Vec<&FlatNodeKind> = flat
            .iter()
            .filter(|n| engine_row.is_some() && n.parent == engine_row)
            .map(|n| &n.kind)
            .collect();
        assert!(matches!(
            row_children.as_slice(),
            [
                FlatNodeKind::HStack,
                FlatNodeKind::Spacer,
                FlatNodeKind::HStack
            ]
        ));
        let row_gap = engine_row
            .and_then(|r| flat.iter().find(|n| n.id == r))
            .map_or(0.0, |n| n.style.gap);
        assert!(row_gap * 2.0 >= 24.0);
        // 41% 只出現一次（焦點數字），不在引擎列重複
        assert_eq!(all.iter().filter(|t| *t == "41%").count(), 1);

        // 其他引擎最忙時：它就是焦點數字，引擎列改列 3D 與視訊解碼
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
        assert_eq!(all.iter().filter(|t| *t == "88%").count(), 1);
        assert!(!all.contains(&"運算".to_string()));
        assert!(all.contains(&"3D".to_string()) && all.contains(&"視訊解碼".to_string()));

        // 沒有 3D／視訊解碼引擎時，依使用率補其他引擎（最忙的複製已是焦點數字）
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
        assert!(!all.contains(&"複製".to_string()) && all.contains(&"視訊編碼".to_string()));

        // 只有一類引擎：不畫引擎列
        let mut single = batch(None);
        if let Some(detail) = single.gpu_detail.as_mut() {
            detail.engines.truncate(1);
        }
        assert!(widget.on_performance(&single));
        let all = texts(&widget, WidgetSize::Large4x4);
        assert!(!all.contains(&"3D".to_string()));
        assert_eq!(all.iter().filter(|t| *t == "41%").count(), 1);
    }

    /// 4×4：說明列與走勢圖同一組（說明緊貼圖上方），整組伸展係數讓圖高約 56 DIP。
    #[test]
    fn large_trend_caption_hugs_the_chart() {
        let mut widget = GpuMonitorWidget::default();
        assert!(widget.on_performance(&batch(None)));
        let flat = widget.on_render_flat(&FrameContext::for_size(
            WidgetSize::Large4x4,
            ThemeMode::Dark,
            1.0,
        ));
        let group = flat.iter().find_map(|n| match n.kind {
            FlatNodeKind::Sparkline { .. } => n.parent,
            _ => None,
        });
        let group = flat.iter().find(|n| Some(n.id) == group);
        assert!(group.is_some_and(|g| matches!(g.kind, FlatNodeKind::VStack)
            && (g.style.gap - 4.0).abs() < 0.01
            && (g.style.flex_grow - TREND_GROUP_GROW).abs() < 0.01));
    }

    #[test]
    fn small_bar_matches_the_focus_number_and_memory_is_labelled() {
        let mut widget = GpuMonitorWidget::default();
        assert!(widget.on_performance(&batch(Some(58.0))));
        let flat = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Small2x2,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        // 唯一的橫條緊接在焦點數字之後，比例與焦點數字相同（41%）
        let focus = flat.iter().position(
            |n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "41%"),
        );
        assert!(focus.is_some());
        let bars: Vec<(usize, f32)> = flat
            .iter()
            .enumerate()
            .filter_map(|(i, n)| match n.kind {
                FlatNodeKind::ProgressBar { ratio, .. } => Some((i, ratio)),
                _ => None,
            })
            .collect();
        assert_eq!(bars.len(), 1);
        assert_eq!(Some(bars[0].0), focus.map(|i| i + 1));
        assert!((bars[0].1 - 0.41).abs() < 1e-4);
        // 記憶體改為有標籤的次要小字
        let all = texts(&widget, WidgetSize::Small2x2);
        assert!(all.contains(&"記憶體 3.0 / 12.0 GB".to_string()), "{all:?}");
        assert!(all.contains(&"3D · 58°C".to_string()));

        // 沒有專用記憶體（內建顯示卡）：改標示共用記憶體
        let mut integrated = batch(None);
        if let Some(detail) = integrated.gpu_detail.as_mut() {
            detail.dedicated_total_bytes = 0;
            detail.dedicated_used_bytes = 0;
        }
        assert!(widget.on_performance(&integrated));
        let all = texts(&widget, WidgetSize::Small2x2);
        assert!(all.contains(&"共用 0.5 / 16.0 GB".to_string()), "{all:?}");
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

    #[test]
    fn xlarge_uses_two_column_layout_with_gridlines_and_divider() {
        let mut widget = GpuMonitorWidget::default();
        assert!(widget.on_performance(&batch(Some(62.0))));
        let flat = widget.on_render_flat(&FrameContext::for_size(
            WidgetSize::XLarge6x4,
            ThemeMode::Dark,
            1.0,
        ));
        assert!(matches!(flat[0].kind, FlatNodeKind::HStack));
        assert!(
            flat.iter().any(|n| n.parent == Some(0)
                && matches!(n.kind, FlatNodeKind::Divider { vertical: true }))
        );
        assert!(
            flat.iter()
                .any(|n| matches!(n.kind, FlatNodeKind::Sparkline { grid_lines: 3, .. }))
        );
    }
}
