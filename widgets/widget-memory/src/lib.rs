//! 官方內建小工具：記憶體（實體記憶體使用率、可用量、已配置量與系統快取）。
//!
//! 一張卡片只回答一個問題：「記憶體還夠不夠？」。焦點永遠是使用率，其餘數字退居次要層級。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use std::cell::Cell;

use deskkit_sdk::time::config_pairs;
use deskkit_sdk::{
    FrameContext, MaskedTelemetryBatch, MemoryDetailSnapshot, MemorySnapshot, PerformanceBatch,
    RingBuffer, SemanticColor, UiNode, Widget, WidgetSize,
};

const HISTORY_LEN: usize = 60;
/// 走勢取樣間隔：記憶體變化緩慢，每 30 秒一點、共 30 分鐘才看得出起伏。
const TREND_STEP_MS: u64 = 30_000;
/// 走勢點少於此數時不畫圖：一兩個點只會是一條水平線，看起來像壞掉的圖表。
const TREND_MIN_POINTS: usize = 8;
/// 6×4 圓環風格沒有走勢圖時右欄數據列的間距 (DIP)：13 DIP 字級列高約 17，加上間距約 41 DIP 列距。
const ROOMY_ROW_GAP: f32 = 24.0;

/// 記憶體小工具的呈現風格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemoryStyle {
    /// 圓環：一眼看出佔比
    Ring,
    /// 數字與進度條：最精簡
    Bar,
    /// 30 分鐘走勢：觀察變化
    Trend,
}

/// 記憶體小工具實例狀態。
#[derive(Debug)]
pub struct MemoryWidget {
    memory: Option<MemorySnapshot>,
    detail: Option<MemoryDetailSnapshot>,
    history: RingBuffer<f32, HISTORY_LEN>,
    /// 最近一次寫入走勢點的時間戳
    last_trend_ms: u64,
    /// 最近一次繪製的版面是否包含走勢圖（6×4 任何風格都有）
    trend_visible: Cell<bool>,
    style: MemoryStyle,
    high_threshold: f32,
}

impl Default for MemoryWidget {
    fn default() -> Self {
        Self {
            memory: None,
            detail: None,
            history: RingBuffer::new(),
            last_trend_ms: 0,
            trend_visible: Cell::new(false),
            style: MemoryStyle::Ring,
            high_threshold: 85.0,
        }
    }
}

/// 系統已承諾給應用程式的記憶體量（實體記憶體 + 分頁檔）在卡面上的名稱。
const COMMIT_LABEL: &str = "已配置";
/// 圓環中央百分比的語意標籤（與磁碟小工具相同，寫在環內百分比下方一行）。
const USED_LABEL: &str = "已使用";
/// 圓環旁「已用 / 總量」容量列的標籤：環內已寫「已使用」，環旁改用「用量」避免同一詞出現兩次。
const AMOUNT_LABEL: &str = "用量";

/// 將位元組數格式化為易讀容量（二進位換算、依 Windows 慣例標示 GB / MB）。
fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    #[allow(clippy::cast_precision_loss)]
    let value = bytes as f64;
    if value >= GIB * 100.0 {
        format!("{:.0} GB", value / GIB)
    } else if value >= GIB {
        format!("{:.1} GB", value / GIB)
    } else {
        format!("{:.0} MB", value / MIB)
    }
}

/// 兩個容量共用同一單位時的「已用 / 總量」寫法（例如 `3.9 / 8.0 GB`）。
fn format_pair(used: u64, total: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    #[allow(clippy::cast_precision_loss)]
    let (used_gib, total_gib) = (used as f64 / GIB, total as f64 / GIB);
    if total_gib >= 100.0 {
        format!("{used_gib:.0} / {total_gib:.0} GB")
    } else {
        format!("{used_gib:.1} / {total_gib:.1} GB")
    }
}

fn ratio_of(part: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let ratio = (part as f64 / total as f64) as f32;
    ratio.clamp(0.0, 1.0)
}

impl MemoryWidget {
    fn apply_config(&mut self, config: &str) {
        for (key, value) in config_pairs(config) {
            match key {
                "display_style" => {
                    self.style = match value {
                        "bar" => MemoryStyle::Bar,
                        "trend" => MemoryStyle::Trend,
                        _ => MemoryStyle::Ring,
                    };
                }
                "high_threshold" => {
                    if let Ok(parsed) = value.parse::<f32>() {
                        self.high_threshold = parsed.clamp(50.0, 99.0);
                    }
                }
                _ => {}
            }
        }
    }

    fn used_pct(&self) -> f32 {
        self.memory.as_ref().map_or(0.0, |m| m.used_pct)
    }

    fn level_color(&self) -> SemanticColor {
        let pct = self.used_pct();
        if pct >= self.high_threshold {
            SemanticColor::Danger
        } else if pct >= self.high_threshold - 10.0 {
            SemanticColor::Warning
        } else {
            SemanticColor::Accent
        }
    }

    fn pct_text(&self) -> String {
        if self.memory.is_some() {
            format!("{:.0}%", self.used_pct())
        } else {
            "--".to_string()
        }
    }

    fn pair_text(&self) -> String {
        self.memory.as_ref().map_or_else(
            || "等待資料".to_string(),
            |m| format_pair(m.used_bytes, m.total_bytes),
        )
    }

    fn title() -> UiNode {
        UiNode::Text {
            content: "記憶體".to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 第三層輔助文字（Quiet Glass `Tertiary`）：用量配對、走勢時間範圍等說明文字，
    /// 不與標題和焦點數字爭視覺層級。
    fn tertiary_text(content: impl Into<String>, size: f32, tabular_nums: bool) -> UiNode {
        UiNode::Text {
            content: content.into(),
            size,
            weight: 400,
            color: SemanticColor::Tertiary,
            tabular_nums,
            ellipsis: true,
        }
    }

    fn focus_number(&self, size: f32) -> UiNode {
        // 正常狀態的焦點數字維持主要文字色；只有需要注意時才上色
        let color = match self.level_color() {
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

    /// 使用率圓環：中央為「48% 已使用」（與磁碟小工具一致，宿主把百分比後的說明拆成
    /// 其下一行次要色小字）；尚無資料時只有「--」。
    fn ring(&self) -> UiNode {
        let value_text = if self.memory.is_some() {
            format!("{} {USED_LABEL}", self.pct_text())
        } else {
            self.pct_text()
        };
        UiNode::RingGauge {
            label: String::new(),
            ratio: (self.used_pct() / 100.0).clamp(0.0, 1.0),
            value_text,
            color: self.level_color(),
        }
    }

    fn bar(&self) -> UiNode {
        UiNode::ProgressBar {
            label: String::new(),
            ratio: (self.used_pct() / 100.0).clamp(0.0, 1.0),
            value_text: String::new(),
            color: self.level_color(),
        }
    }

    /// 走勢點：每 30 秒一點的歷史，加上目前讀數作為最右端。
    ///
    /// 走勢圖的縱軸固定為 0–100%（`auto_scale: false`，點值即使用率比例、不依期間範圍放大）：
    /// 使用率 60% 就畫在圖高 60% 處，與圓環、進度條讀數一致。
    fn trend_points(&self) -> Vec<f32> {
        let mut points = self.history.to_ordered_vec();
        if self.memory.is_some() {
            points.push(self.used_pct() / 100.0);
        }
        points.iter().map(|p| p.clamp(0.0, 1.0)).collect()
    }

    /// 走勢圖：資料點足夠才有；不足時整塊不出現（不以「收集中…」佔位），版面讓給其他數據。
    ///
    /// 即使暫時沒有圖也標記「此版面含走勢」，走勢前進時才會重繪、讓圖在資料足夠後出現。
    /// `grid_lines` 為水平參考格線數（2×2 小卡高度有限、減為 2 條；其餘尺寸 3 條）。
    fn trend(&self, grid_lines: u8) -> Option<UiNode> {
        self.trend_visible.set(true);
        let points = self.trend_points();
        if points.len() < TREND_MIN_POINTS {
            return None;
        }
        Some(
            UiNode::Sparkline {
                points,
                secondary: None,
                auto_scale: false,
                color: self.level_color(),
            }
            .with_grid_lines(grid_lines),
        )
    }

    /// 走勢區塊：標籤（實際涵蓋時間）加走勢圖；資料點不足時為空。
    fn trend_section(&self, grid_lines: u8) -> Vec<UiNode> {
        self.trend(grid_lines).map_or_else(Vec::new, |chart| {
            vec![
                Self::tertiary_text(self.trend_caption(), 11.0, false),
                chart,
            ]
        })
    }

    /// 走勢圖實際涵蓋的時間（剛放上桌面時歷史還不滿 30 分鐘，不謊報長度）。
    fn trend_caption(&self) -> String {
        #[allow(clippy::cast_possible_truncation)]
        let minutes = self.history.len() as u64 * TREND_STEP_MS / 60_000;
        if minutes == 0 {
            "走勢".to_string()
        } else {
            format!("過去 {minutes} 分鐘")
        }
    }

    /// 指定字級的「標籤 …… 數值」數據列。
    fn stat_row_sized(label: &str, value: String, size: f32) -> UiNode {
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                UiNode::caption(label, size, false),
                UiNode::Text {
                    content: value,
                    size,
                    weight: 500,
                    color: SemanticColor::Primary,
                    tabular_nums: true,
                    ellipsis: false,
                },
            ],
        }
    }

    /// 次要數據列（依可用空間取前 `limit` 列；沒有資料的項目不出現）。
    /// 版面已用進度條呈現「已配置」時，`include_commit` 傳 `false` 避免重複。
    ///
    /// 只列使用者看得懂的項目（可用、已配置、快取）；核心分頁／非分頁集區是系統內部術語，不上卡面。
    fn stat_rows(&self, limit: usize, include_commit: bool) -> Vec<UiNode> {
        self.stat_rows_sized(limit, include_commit, 11.0)
    }

    /// 同 [`Self::stat_rows`]，可指定字級（6×4 寬鬆版面用 13 DIP）。
    fn stat_rows_sized(&self, limit: usize, include_commit: bool, size: f32) -> Vec<UiNode> {
        let mut rows = Vec::with_capacity(3);
        if let Some(m) = &self.memory {
            rows.push(Self::stat_row_sized(
                "可用",
                format_bytes(m.available_bytes),
                size,
            ));
        }
        if let Some(d) = &self.detail {
            if include_commit {
                rows.push(Self::stat_row_sized(
                    COMMIT_LABEL,
                    format_pair(d.committed_bytes, d.commit_limit_bytes),
                    size,
                ));
            }
            rows.push(Self::stat_row_sized(
                "快取",
                format_bytes(d.cached_bytes),
                size,
            ));
        }
        rows.truncate(limit);
        rows
    }

    fn render_small(&self) -> UiNode {
        let children = match self.style {
            MemoryStyle::Ring => vec![
                Self::title(),
                self.ring(),
                Self::tertiary_text(format!("[center]{}", self.pair_text()), 11.0, true),
            ],
            MemoryStyle::Bar => vec![
                Self::title(),
                self.focus_number(36.0),
                Self::tertiary_text(self.pair_text(), 11.0, true),
                UiNode::Spacer,
                self.bar(),
            ],
            MemoryStyle::Trend => {
                let mut children = vec![
                    Self::title(),
                    self.focus_number(36.0),
                    Self::tertiary_text(self.pair_text(), 11.0, true),
                ];
                children.extend(self.trend(2));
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
        let summary = UiNode::VStack {
            gap: 2.0,
            padding: 0.0,
            children: vec![
                Self::title(),
                self.focus_number(40.0),
                Self::tertiary_text(self.pair_text(), 11.0, true),
            ],
        };
        let children = match self.style {
            // 與其他小工具一致：標題獨佔卡片左上的整寬標題列，其下左圓環、右明細
            // （明細以「用量」起頭，整組對齊圓環垂直置中）
            MemoryStyle::Ring => {
                let mut right = vec![
                    UiNode::Spacer,
                    Self::stat_row_sized(AMOUNT_LABEL, self.pair_text(), 11.0),
                ];
                right.extend(self.stat_rows(3, true));
                right.push(UiNode::Spacer);
                return UiNode::VStack {
                    gap: 8.0,
                    padding: 16.0,
                    children: vec![
                        Self::title(),
                        UiNode::HStack {
                            gap: 16.0,
                            padding: 0.0,
                            children: vec![
                                self.ring(),
                                UiNode::VStack {
                                    gap: 4.0,
                                    padding: 0.0,
                                    children: right,
                                },
                            ],
                        },
                    ],
                };
            }
            // 進度條緊貼在它代表的數字下方，右欄只放次要數據
            MemoryStyle::Bar => vec![
                UiNode::VStack {
                    gap: 2.0,
                    padding: 0.0,
                    children: vec![
                        Self::title(),
                        self.focus_number(40.0),
                        Self::tertiary_text(self.pair_text(), 11.0, true),
                        UiNode::Spacer,
                        self.bar(),
                    ],
                },
                UiNode::VStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: self.stat_rows(3, true),
                },
            ],
            // 走勢圖包在直欄內與左欄等分寬度，避免圖表的最小寬度擠壓焦點數字
            // 走勢資料還不夠時，右欄改放次要數據而不是留白
            MemoryStyle::Trend => {
                let mut chart = self.trend_section(3);
                if chart.is_empty() {
                    chart = self.stat_rows(3, true);
                }
                vec![
                    summary,
                    UiNode::VStack {
                        gap: 8.0,
                        padding: 0.0,
                        children: chart,
                    },
                ]
            }
        };
        UiNode::HStack {
            gap: 16.0,
            padding: 16.0,
            children,
        }
    }

    fn commit_bar(&self) -> Option<UiNode> {
        let d = self.detail.as_ref()?;
        let ratio = ratio_of(d.committed_bytes, d.commit_limit_bytes);
        Some(UiNode::ProgressBar {
            label: COMMIT_LABEL.to_string(),
            ratio,
            value_text: format_pair(d.committed_bytes, d.commit_limit_bytes),
            color: if ratio >= 0.9 {
                SemanticColor::Danger
            } else {
                SemanticColor::Accent
            },
        })
    }

    fn render_large(&self) -> UiNode {
        // 標題列只有標題：總容量已寫在圓環下方的「3.8 / 8.0 GB」，右上角不再重複
        let mut children = vec![Self::title()];
        match self.style {
            MemoryStyle::Ring => children.push(self.ring()),
            MemoryStyle::Bar => {
                children.push(self.focus_number(44.0));
                children.push(Self::tertiary_text(self.pair_text(), 12.0, true));
                children.push(self.bar());
                children.push(UiNode::Spacer);
            }
            MemoryStyle::Trend => {
                children.push(self.focus_number(44.0));
                children.push(Self::tertiary_text(self.pair_text(), 12.0, true));
                children.extend(self.trend(3));
            }
        }
        if self.style == MemoryStyle::Ring {
            children.push(Self::tertiary_text(
                format!("[center]{}", self.pair_text()),
                12.0,
                true,
            ));
        }
        let commit = self.commit_bar();
        let include_commit = self.detail.is_none();
        let stats = self.stat_rows(3, include_commit);
        if let Some(bar) = commit {
            children.push(bar);
        }
        children.extend(stats);
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children,
        }
    }

    fn render_xlarge(&self) -> UiNode {
        let mut right = self.trend_section(3);
        let has_trend = !right.is_empty();
        // 圓環風格且沒有走勢圖：右欄只有數據列，改用寬鬆列距（約 41 DIP）與 13 DIP 字級填滿欄高
        let roomy = self.style == MemoryStyle::Ring && !has_trend;
        let mut left = vec![Self::title()];
        match self.style {
            // 圓環以彈性高度吃滿標題以下的整欄並由繪圖器垂直置中（不再墊空白列）；
            // 用量併入右欄的數據列，圓環下方不再有一行貼底的孤立數字
            MemoryStyle::Ring => {
                left.push(self.ring());
            }
            // 焦點數字緊接標題；有走勢圖時次要數據沉到左欄底部、右欄整欄留給走勢，
            // 走勢資料還不夠時數據改列在右欄（不留一整欄空白）
            MemoryStyle::Bar | MemoryStyle::Trend => {
                left.push(self.focus_number(56.0));
                left.push(Self::tertiary_text(self.pair_text(), 12.0, true));
                if self.style == MemoryStyle::Bar {
                    left.push(self.bar());
                }
                if has_trend {
                    left.push(UiNode::Spacer);
                    left.extend(self.stat_rows(4, false));
                }
            }
        }
        // 6×4 右欄優先顯示「用量」再顯示「已配置」進度條與其他明細（與 4×2 閱讀順序一致，FP-182）
        if self.style == MemoryStyle::Ring {
            let size = if roomy { 13.0 } else { 11.0 };
            right.push(Self::stat_row_sized(AMOUNT_LABEL, self.pair_text(), size));
            if let Some(bar) = self.commit_bar() {
                right.push(bar);
            }
            right.extend(self.stat_rows_sized(4, self.detail.is_none(), size));
        } else {
            if let Some(bar) = self.commit_bar() {
                right.push(bar);
            }
            if !has_trend {
                right.extend(self.stat_rows(4, self.detail.is_none()));
            }
        }
        if !has_trend {
            // 沒有走勢圖撐滿高度時，數據列成一組與左欄等高置中（不貼頂留下半欄空白）
            right.insert(0, UiNode::Spacer);
            right.push(UiNode::Spacer);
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
                    gap: if roomy { ROOMY_ROW_GAP } else { 8.0 },
                    padding: 0.0,
                    children: right,
                },
            ],
        }
    }
}

impl Widget for MemoryWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.memory"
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
        let Some(memory) = batch.memory.as_ref() else {
            return false;
        };
        // 走勢每 30 秒前進一點（以批次時間戳計，不依賴宿主取樣頻率）
        let trend_advanced = self.memory.is_none()
            || batch.timestamp_ms.saturating_sub(self.last_trend_ms) >= TREND_STEP_MS
            || batch.timestamp_ms < self.last_trend_ms;
        if trend_advanced {
            self.history.push((memory.used_pct / 100.0).clamp(0.0, 1.0));
            self.last_trend_ms = batch.timestamp_ms;
        }
        // 只在看得見的數字或警示色改變時重繪；畫面上有走勢圖時，走勢前進也要重繪
        let previous_color = self.level_color();
        let visible_changed = self.memory.as_ref().is_none_or(|prev| {
            format!("{:.0}", prev.used_pct) != format!("{:.0}", memory.used_pct)
                || format_pair(prev.used_bytes, prev.total_bytes)
                    != format_pair(memory.used_bytes, memory.total_bytes)
                || format_bytes(prev.available_bytes) != format_bytes(memory.available_bytes)
        });
        self.memory = Some(memory.clone());
        visible_changed
            || previous_color != self.level_color()
            || (trend_advanced && self.trend_visible.get())
    }

    fn on_performance(&mut self, batch: &PerformanceBatch) -> bool {
        let Some(detail) = batch.memory_detail.as_ref() else {
            return false;
        };
        let changed = self.detail.as_ref() != Some(detail);
        if changed {
            self.detail = Some(detail.clone());
        }
        changed
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        // 由本次版面決定走勢圖是否在畫面上（`trend()` 被呼叫時設為 true）
        self.trend_visible.set(false);
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => self.render_medium(),
            WidgetSize::Large4x4 => self.render_large(),
            WidgetSize::XLarge6x4 => self.render_xlarge(),
        }
    }
}

deskkit_sdk::export_widget!(MemoryWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{FlatNodeKind, ThemeMode};

    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn telemetry(used_gib_tenths: u64) -> MaskedTelemetryBatch {
        let total = 16 * GIB;
        let used = used_gib_tenths * GIB / 10;
        #[allow(clippy::cast_precision_loss)]
        let used_pct = used as f32 / total as f32 * 100.0;
        MaskedTelemetryBatch {
            timestamp_ms: 1_000,
            memory: Some(MemorySnapshot {
                used_bytes: used,
                total_bytes: total,
                available_bytes: total - used,
                used_pct,
            }),
            ..MaskedTelemetryBatch::default()
        }
    }

    fn performance() -> PerformanceBatch {
        PerformanceBatch {
            memory_detail: Some(MemoryDetailSnapshot {
                committed_bytes: 11 * GIB,
                commit_limit_bytes: 24 * GIB,
                cached_bytes: 3 * GIB,
                kernel_paged_bytes: 600 * 1024 * 1024,
                kernel_nonpaged_bytes: 300 * 1024 * 1024,
            }),
            ..PerformanceBatch::default()
        }
    }

    fn texts(widget: &MemoryWidget, size: WidgetSize) -> Vec<String> {
        widget
            .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes()
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Text { content, .. } => Some(content),
                FlatNodeKind::RingGauge { value_text, .. }
                | FlatNodeKind::ProgressBar { value_text, .. } => Some(value_text),
                _ => None,
            })
            .collect()
    }

    /// 4×2 圓環風格：標題是根直欄的第一個子節點（卡片左上整寬標題列），其下一列為「圓環｜明細」。
    #[test]
    fn medium_ring_puts_title_in_top_left_row() {
        let mut widget = MemoryWidget::default();
        assert!(widget.on_init("display_style = ring").is_ok());
        assert!(widget.on_telemetry(&telemetry(54)));
        assert!(widget.on_performance(&performance()));
        let flat = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Medium4x2,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        let root_children: Vec<&FlatNodeKind> = flat
            .iter()
            .filter(|n| n.parent == Some(0))
            .map(|n| &n.kind)
            .collect();
        assert!(matches!(flat[0].kind, FlatNodeKind::VStack));
        assert!(matches!(
            root_children.as_slice(),
            [FlatNodeKind::Text { content, size, .. }, FlatNodeKind::HStack]
                if content == "記憶體" && (*size - 13.0).abs() < f32::EPSILON
        ));
        // 「已使用」只寫在環內百分比下方；環旁的容量列改稱「用量」，不重複同一詞
        let medium = texts(&widget, WidgetSize::Medium4x2);
        assert!(medium.contains(&AMOUNT_LABEL.to_string()), "{medium:?}");
        assert!(!medium.iter().any(|t| t == USED_LABEL), "{medium:?}");
    }

    /// 圓環中央與磁碟小工具一致：「34% 已使用」（各尺寸相同）；尚無資料時只有「--」。
    #[test]
    fn ring_center_reads_percent_used() {
        let mut widget = MemoryWidget::default();
        assert!(texts(&widget, WidgetSize::Large4x4).contains(&"--".to_string()));
        assert!(widget.on_telemetry(&telemetry(54)));
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let ring = widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes()
                .into_iter()
                .find_map(|n| match n.kind {
                    FlatNodeKind::RingGauge { value_text, .. } => Some(value_text),
                    _ => None,
                });
            assert_eq!(ring.as_deref(), Some("34% 已使用"), "{size:?}");
        }
    }

    #[test]
    fn formats_capacities_like_task_manager() {
        assert_eq!(format_bytes(512 * 1024 * 1024), "512 MB");
        assert_eq!(format_bytes(GIB * 39 / 10), "3.9 GB");
        assert_eq!(format_bytes(128 * GIB), "128 GB");
        assert_eq!(format_pair(GIB * 39 / 10, 8 * GIB), "3.9 / 8.0 GB");
        assert_eq!(format_pair(40 * GIB, 128 * GIB), "40 / 128 GB");
        assert!((ratio_of(1, 0)).abs() < f32::EPSILON);
    }

    #[test]
    fn every_style_and_size_shows_usage_without_inventing_data() {
        for style in ["ring", "bar", "trend"] {
            let mut widget = MemoryWidget::default();
            assert!(
                widget
                    .on_init(&format!("display_style = \"{style}\""))
                    .is_ok()
            );
            // 尚無資料時顯示佔位符號而非 0%
            assert!(
                texts(&widget, WidgetSize::Small2x2)
                    .iter()
                    .any(|t| t == "--")
            );
            assert!(widget.on_telemetry(&telemetry(78)));
            assert!(widget.on_performance(&performance()));
            for size in [
                WidgetSize::Small2x2,
                WidgetSize::Medium4x2,
                WidgetSize::Large4x4,
                WidgetSize::XLarge6x4,
            ] {
                let all = texts(&widget, size);
                // 圓環中央為「49% 已使用」（宿主拆成兩行），其他風格為大字「49%」
                assert!(
                    all.iter().any(|t| t == "49%" || t == "49% 已使用"),
                    "{style} {size:?}: {all:?}"
                );
                // 標題列右上角不再寫總容量（與圓環下方的用量重複）
                assert!(
                    !all.iter().any(|t| t.starts_with("共 ")),
                    "{style} {size:?}"
                );
                assert!(
                    all.iter().any(|t| t.contains("7.8 / 16.0 GB")),
                    "{style} {size:?}: {all:?}"
                );
            }
            let large = texts(&widget, WidgetSize::Large4x4);
            assert!(large.iter().any(|t| t == "11.0 / 24.0 GB"));
            // 「已配置」只由進度條呈現一次，清單不重複、也不誤刪「快取」
            assert_eq!(large.iter().filter(|t| *t == COMMIT_LABEL).count(), 0);
            assert!(large.iter().any(|t| t == "快取"), "{style}: {large:?}");
            // 任何尺寸都不出現系統內部術語
            for size in [
                WidgetSize::Small2x2,
                WidgetSize::Medium4x2,
                WidgetSize::Large4x4,
                WidgetSize::XLarge6x4,
            ] {
                let flat = widget
                    .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                    .to_flat_nodes();
                assert!(flat.iter().all(|n| match &n.kind {
                    FlatNodeKind::Text { content, .. } => {
                        !content.contains("集區") && !content.contains("認可")
                    }
                    FlatNodeKind::ProgressBar { label, .. } => !label.contains("認可"),
                    _ => true,
                }));
            }
        }
    }

    #[test]
    fn wide_ring_without_trend_centers_ring_and_spreads_rows() {
        let mut widget = MemoryWidget::default();
        assert!(widget.on_telemetry(&telemetry(78)));
        assert!(widget.on_performance(&performance()));
        let flat = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::XLarge6x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        let columns: Vec<_> = flat
            .iter()
            .filter(|n| n.parent == Some(0) && matches!(n.kind, FlatNodeKind::VStack))
            .collect();
        assert_eq!(columns.len(), 2);
        assert!(
            flat.iter().any(|n| n.parent == Some(0)
                && matches!(n.kind, FlatNodeKind::Divider { vertical: true }))
        );
        // 左欄：標題、圓環（圓環以彈性高度填滿剩餘欄位、由繪圖器垂直置中）
        let left: Vec<_> = flat
            .iter()
            .filter(|n| n.parent == Some(columns[0].id))
            .collect();
        assert_eq!(left.len(), 2);
        assert!(matches!(left[1].kind, FlatNodeKind::RingGauge { .. }));
        // 右欄：上下各一個彈性間隔，數據列以寬鬆列距與 13 DIP 字級置中
        let right: Vec<_> = flat
            .iter()
            .filter(|n| n.parent == Some(columns[1].id))
            .collect();
        assert!((columns[1].style.gap - ROOMY_ROW_GAP).abs() < 0.01);
        assert!(matches!(
            right.first().map(|n| &n.kind),
            Some(FlatNodeKind::Spacer)
        ));
        assert!(matches!(
            right.last().map(|n| &n.kind),
            Some(FlatNodeKind::Spacer)
        ));
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, size, .. }
                if content == "快取" && (*size - 13.0).abs() < 0.01
        )));
    }

    #[test]
    fn redraws_only_when_visible_numbers_change() {
        let mut widget = MemoryWidget::default();
        assert!(widget.on_telemetry(&telemetry(78)));
        // 相同讀數：圓環與進度條風格不需要重繪
        assert!(!widget.on_telemetry(&telemetry(78)));
        assert!(widget.on_telemetry(&telemetry(90)));
        assert!(widget.on_performance(&performance()));
        assert!(!widget.on_performance(&performance()));
    }

    fn has_sparkline(widget: &MemoryWidget, size: WidgetSize) -> bool {
        widget
            .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes()
            .iter()
            .any(|n| matches!(n.kind, FlatNodeKind::Sparkline { .. }))
    }

    fn at(mut batch: MaskedTelemetryBatch, timestamp_ms: u64) -> MaskedTelemetryBatch {
        batch.timestamp_ms = timestamp_ms;
        batch
    }

    #[test]
    fn trend_advances_every_thirty_seconds_wherever_it_is_on_screen() {
        let ctx = |size| FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        let mut widget = MemoryWidget::default();
        assert!(widget.on_telemetry(&at(telemetry(78), 1_000)));
        // 圓環 2×2 沒有走勢圖：走勢前進不需要重繪
        let _ = widget.on_render(&ctx(WidgetSize::Small2x2));
        assert!(!widget.on_telemetry(&at(telemetry(78), 31_000)));
        // 圓環 6×4 右欄有走勢圖：數字不變也要跟著前進
        let _ = widget.on_render(&ctx(WidgetSize::XLarge6x4));
        assert!(!widget.on_telemetry(&at(telemetry(78), 40_000)));
        assert!(widget.on_telemetry(&at(telemetry(78), 61_000)));
        // 走勢點還不夠畫圖：整塊（含標籤）不出現，不以空狀態佔位
        let waiting = texts(&widget, WidgetSize::XLarge6x4);
        assert!(
            !waiting
                .iter()
                .any(|t| t.contains("收集中") || t.contains("走勢") || t.contains("過去")),
            "{waiting:?}"
        );
        assert!(!has_sparkline(&widget, WidgetSize::XLarge6x4));
        for step in 3..8 {
            let _ = widget.on_telemetry(&at(telemetry(78), 1_000 + step * 30_000));
        }
        assert_eq!(widget.trend_caption(), "過去 4 分鐘");
        let ready = texts(&widget, WidgetSize::XLarge6x4);
        assert!(ready.iter().any(|t| t == "過去 4 分鐘"), "{ready:?}");
        assert!(has_sparkline(&widget, WidgetSize::XLarge6x4));
    }

    #[test]
    fn trend_scale_is_fixed_zero_to_hundred_percent() {
        let mut widget = MemoryWidget::default();
        // 48.75% → 51.875%：點值就是使用率比例，不依期間最小／最大值放大
        assert!(widget.on_telemetry(&at(telemetry(78), 1_000)));
        assert!(widget.on_telemetry(&at(telemetry(83), 31_000)));
        let points = widget.trend_points();
        let (first, last) = (points[0], points[points.len() - 1]);
        assert!((first - 0.4875).abs() < 0.001, "{points:?}");
        assert!((last - 0.518_75).abs() < 0.001, "{points:?}");
        assert!(points.iter().all(|p| (0.0..=1.0).contains(p)));
        // 沒有變化時是一條位在使用率高度的水平線（48.75%），而不是置中
        let mut flat = MemoryWidget::default();
        assert!(flat.on_telemetry(&at(telemetry(78), 1_000)));
        assert!(
            flat.trend_points()
                .iter()
                .all(|p| (p - 0.4875).abs() < 0.001)
        );
        // 超出範圍的讀數限制在圖高內
        let mut over = MemoryWidget::default();
        let mut batch = at(telemetry(78), 1_000);
        if let Some(memory) = batch.memory.as_mut() {
            memory.used_pct = 130.0;
        }
        let _ = over.on_telemetry(&batch);
        assert!(over.trend_points().iter().all(|p| (0.0..=1.0).contains(p)));
    }

    #[test]
    fn redraws_when_only_the_warning_color_changes() {
        let mut widget = MemoryWidget::default();
        assert!(widget.on_init("high_threshold = 85").is_ok());
        let pct = |value: f32| {
            let mut batch = telemetry(78);
            if let Some(memory) = batch.memory.as_mut() {
                memory.used_pct = value;
            }
            batch
        };
        assert!(widget.on_telemetry(&pct(84.6)));
        // 84.6% 與 85.0% 都顯示「85%」，但顏色由警告變為危險
        assert!(widget.on_telemetry(&pct(85.0)));
        assert!(!widget.on_telemetry(&pct(85.1)));
    }

    #[test]
    fn warns_as_usage_approaches_threshold() {
        let mut widget = MemoryWidget::default();
        assert!(widget.on_init("high_threshold = 80").is_ok());
        let _ = widget.on_telemetry(&telemetry(80));
        assert_eq!(widget.level_color(), SemanticColor::Accent);
        let _ = widget.on_telemetry(&telemetry(115));
        assert_eq!(widget.level_color(), SemanticColor::Warning);
        let _ = widget.on_telemetry(&telemetry(140));
        assert_eq!(widget.level_color(), SemanticColor::Danger);
    }
}
