//! 官方內建小工具：磁碟活動（即時讀取／寫入速率與實體磁碟的活動時間比例）。
//!
//! 走勢風格在 2×2 / 4×2 的焦點固定是讀取速率（大字，與走勢圖有面積填色的主折線同一序列），寫入速率緊接其下；
//! 4×4 以上讀取與寫入各一個大數字並列（比照網路狀態 4×4）；速率一律三位有效數字；
//! 方向色依全桌面規則：↓ 讀取為強調藍、↑ 寫入為成功綠（與網路狀態的下載／上傳一致）。
//! 活動時間比例（磁碟忙碌的時間比例，不是容量使用率）在閒置時幾乎恆為 0–1%，
//! 退居次要說明與逐磁碟進度條，並一律寫明「活動時間」，避免與儲存空間的容量百分比混淆。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    DiskIoDevice, FlatUiNode, FrameContext, PerformanceBatch, RingBuffer, SemanticColor, UiNode,
    Widget, WidgetSize,
};

const HISTORY_LEN: usize = 60;
/// 逐磁碟活動時間進度條的最小可見比例：1–5% 的活動仍畫成一小段橫條，而不是一個圓點。
const MIN_VISIBLE_RATIO: f32 = 0.06;
/// 磁碟忙碌時間比例的名稱（與工作管理員「作用時間」同一指標；不寫「使用中」，避免被讀成容量使用率）。
const ACTIVE_TIME: &str = "活動時間";
/// 4×4 以上讀寫並列大數字的字級 (DIP)：與網路狀態 4×4 的下載／上傳大數字相同。
const DUAL_HERO_SIZE: f32 = 36.0;

/// 讀取或寫入其中一個方向的速率與其圖例樣式。
#[derive(Debug, Clone, Copy)]
struct RateSide {
    icon: &'static str,
    marker: SemanticColor,
    label: &'static str,
    bytes_per_sec: u64,
}

/// 磁碟活動小工具的呈現風格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiskStyle {
    /// 活動時間數字與讀寫走勢
    Trend,
    /// 活動時間圓環
    Ring,
}

/// 磁碟活動小工具實例狀態。
#[derive(Debug)]
pub struct DiskActivityWidget {
    style: DiskStyle,
    devices: Vec<DiskIoDevice>,
    has_data: bool,
    active_history: RingBuffer<f32, HISTORY_LEN>,
    read_history: RingBuffer<f32, HISTORY_LEN>,
    write_history: RingBuffer<f32, HISTORY_LEN>,
    high_activity_threshold: f32,
}

impl Default for DiskActivityWidget {
    fn default() -> Self {
        Self {
            style: DiskStyle::Trend,
            devices: Vec::new(),
            has_data: false,
            active_history: RingBuffer::new(),
            read_history: RingBuffer::new(),
            write_history: RingBuffer::new(),
            high_activity_threshold: 80.0,
        }
    }
}

/// 將每秒位元組數拆成 `(數值, 單位)`：二進位換算、沿用工作管理員的 `KB/s` / `MB/s` / `GB/s` 標示，
/// 數值一律三位有效數字（與網路狀態同一規則）。
///
/// 數值四捨五入後達 1000 即改用下一級單位，因此整數部分至多三位。
/// 小於 10 顯示兩位小數（`1.76`、`6.90`）、10–99.9 顯示一位小數（`12.3`）、
/// 100 以上顯示整數（`645`）；恰為 0 時寫 `0`。
fn rate_parts(bytes_per_sec: u64) -> (String, &'static str) {
    const UNITS: [&str; 3] = ["KB/s", "MB/s", "GB/s"];
    #[allow(clippy::cast_precision_loss)]
    let mut scaled = bytes_per_sec as f64 / 1024.0;
    let mut idx = 0;
    while idx + 1 < UNITS.len() && scaled >= 999.5 {
        scaled /= 1024.0;
        idx += 1;
    }
    let number = if scaled <= 0.0 {
        "0".to_string()
    } else if scaled < 9.995 {
        format!("{scaled:.2}")
    } else if scaled < 99.95 {
        format!("{scaled:.1}")
    } else {
        format!("{scaled:.0}")
    };
    (number, UNITS[idx])
}

/// 將每秒位元組數格式化為「數值 單位」速率字串（見 [`rate_parts`]）。
fn format_rate(bytes_per_sec: u64) -> String {
    let (number, unit) = rate_parts(bytes_per_sec);
    format!("{number} {unit}")
}

/// 將 PDH 實體磁碟實例名稱轉為顯示名稱（`"0 C: D:"` → `"C: D:"`；無磁碟機代號時為 `"磁碟 0"`）。
fn display_disk_name(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.split_once(' ') {
        Some((_, letters)) if !letters.trim().is_empty() => letters.trim().to_string(),
        _ => format!("磁碟 {trimmed}"),
    }
}

impl DiskActivityWidget {
    fn apply_config(&mut self, config: &str) {
        for line in config.lines() {
            if let Some((key, value)) = line.split_once('=') {
                let value = value.trim().trim_matches('"');
                match key.trim() {
                    "high_activity_threshold" => {
                        if let Ok(parsed) = value.parse::<f32>() {
                            self.high_activity_threshold = parsed.clamp(50.0, 99.0);
                        }
                    }
                    "display_style" => {
                        self.style = if value == "ring" {
                            DiskStyle::Ring
                        } else {
                            DiskStyle::Trend
                        };
                    }
                    _ => {}
                }
            }
        }
    }

    fn activity_color(&self, pct: f32) -> SemanticColor {
        if pct >= self.high_activity_threshold {
            SemanticColor::Danger
        } else if pct >= (self.high_activity_threshold - 20.0).max(40.0) {
            SemanticColor::Warning
        } else {
            SemanticColor::Accent
        }
    }

    /// 最忙碌磁碟的活動時間比例（整體焦點數字）。
    fn peak_active_pct(&self) -> f32 {
        self.devices
            .iter()
            .map(|d| d.active_pct)
            .fold(0.0_f32, f32::max)
    }

    fn total_read(&self) -> u64 {
        self.devices
            .iter()
            .fold(0u64, |acc, d| acc.saturating_add(d.read_bytes_per_sec))
    }

    fn total_write(&self) -> u64 {
        self.devices
            .iter()
            .fold(0u64, |acc, d| acc.saturating_add(d.write_bytes_per_sec))
    }

    /// ↓ 讀取：強調藍，走勢圖有面積填色的主折線，也是焦點大數字（固定不隨速率大小交換）。
    fn read_side(&self) -> RateSide {
        RateSide {
            icon: "down",
            marker: SemanticColor::Accent,
            label: "讀取",
            bytes_per_sec: self.total_read(),
        }
    }

    /// ↑ 寫入：成功綠，走勢圖的次折線（引擎固定以成功綠繪製次折線）。
    fn write_side(&self) -> RateSide {
        RateSide {
            icon: "up",
            marker: SemanticColor::Success,
            label: "寫入",
            bytes_per_sec: self.total_write(),
        }
    }

    /// 速率上方的標籤列（靠左）：同色箭頭 + 方向名稱（11 DIP 次要色）；尚無資料時為 `None`。
    fn side_label(&self, side: RateSide) -> Option<UiNode> {
        if !self.has_data {
            return None;
        }
        Some(UiNode::HStack {
            gap: 4.0,
            padding: 0.0,
            children: vec![
                UiNode::Text {
                    content: format!("[{}]", side.icon),
                    size: 11.0,
                    weight: 600,
                    color: side.marker,
                    tabular_nums: false,
                    ellipsis: false,
                },
                UiNode::caption(side.label, 11.0, false),
                UiNode::Spacer,
            ],
        })
    }

    /// 焦點速率（讀取）的標籤列。
    fn rate_label(&self) -> Option<UiNode> {
        self.side_label(self.read_side())
    }

    /// 焦點速率（讀取）的大數字與單位（見 [`Self::rate_number`]）。
    fn rate_hero(&self, size: f32) -> UiNode {
        self.rate_number(self.total_read(), size)
    }

    /// 速率大數字（靠左）：大字數值後接單行小字單位，單位貼齊數字基線；與網路狀態的速率寫法一致。
    ///
    /// 數字與單位的間距隨字級等比放大（約 0.15 倍字級、至少 5 DIP）。尚無資料時只有「--」，不顯示 0。
    fn rate_number(&self, bytes_per_sec: u64, size: f32) -> UiNode {
        let number = |content: String| UiNode::Text {
            content,
            size,
            weight: 500,
            color: SemanticColor::Primary,
            tabular_nums: true,
            ellipsis: false,
        };
        if !self.has_data {
            return number("--".to_string());
        }
        let (value, unit) = rate_parts(bytes_per_sec);
        let unit_node = UiNode::caption(unit, (size * 0.45).round().max(11.0), false);
        // 橫列只能垂直置中；字級夠大時在單位上方墊一個空白文字，把單位往下推到數字基線
        let unit_slot = if size >= 33.0 {
            UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![UiNode::caption("", size * 0.346, false), unit_node],
            }
        } else {
            unit_node
        };
        UiNode::HStack {
            gap: (size * 0.15).max(5.0),
            padding: 0.0,
            children: vec![number(value), unit_slot, UiNode::Spacer],
        }
    }

    /// 4×4 以上的讀寫並列區塊：↓ 讀取、↑ 寫入各一欄（兩欄等寬），各自是方向標籤列與
    /// [`DUAL_HERO_SIZE`] 大數字 + 單位（比照網路狀態 4×4 的下載／上傳並列）。
    fn dual_rate_row(&self) -> UiNode {
        let block = |side: RateSide| {
            let mut children: Vec<UiNode> = self.side_label(side).into_iter().collect();
            children.push(self.rate_number(side.bytes_per_sec, DUAL_HERO_SIZE));
            UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children,
            }
        };
        UiNode::HStack {
            gap: 16.0,
            padding: 0.0,
            children: vec![block(self.read_side()), block(self.write_side())],
        }
    }

    /// 焦點速率區塊：標籤列在上、數值與單位在下。
    fn rate_block(&self, size: f32) -> Vec<UiNode> {
        let mut block: Vec<UiNode> = self.rate_label().into_iter().collect();
        block.push(self.rate_hero(size));
        block
    }

    /// 寫入速率圖例（緊接在讀取大數字之下；尚無資料時為 `None`）。
    fn other_rate(&self, size: f32, fill: bool) -> Option<UiNode> {
        self.has_data.then(|| self.write_rate(size, fill))
    }

    /// 次要說明：最忙碌磁碟的活動時間比例（例如 `C: 活動時間 1%`）；偏高時才上警示色。
    fn activity_caption(&self) -> UiNode {
        let pct = self.peak_active_pct();
        let content = if self.has_data {
            format!("{} {}", self.busiest_caption(), self.pct_text())
        } else {
            "等待資料".to_string()
        };
        UiNode::Text {
            content,
            size: 11.0,
            weight: 500,
            color: match self.activity_color(pct) {
                SemanticColor::Accent => SemanticColor::Secondary,
                other => other,
            },
            tabular_nums: true,
            ellipsis: true,
        }
    }

    /// 進度條比例：四捨五入後不為 0% 的活動至少畫出最小可見長度；0% 不畫填色。
    fn bar_ratio(active_pct: f32) -> f32 {
        if active_pct < 0.5 {
            0.0
        } else {
            (active_pct / 100.0).clamp(MIN_VISIBLE_RATIO, 1.0)
        }
    }

    fn title() -> UiNode {
        UiNode::Text {
            content: "磁碟活動".to_string(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Secondary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    fn pct_text(&self) -> String {
        if self.has_data {
            format!("{:.0}%", self.peak_active_pct())
        } else {
            "--".to_string()
        }
    }

    fn ring(&self) -> UiNode {
        let pct = self.peak_active_pct();
        UiNode::RingGauge {
            label: String::new(),
            ratio: (pct / 100.0).clamp(0.0, 1.0),
            value_text: self.pct_text(),
            color: self.activity_color(pct),
        }
    }

    /// 讀取速率（圖例標記與走勢圖主折線同為強調色）。
    fn read_rate(&self, size: f32, fill: bool) -> UiNode {
        Self::rate_legend(self.read_side(), size, fill)
    }

    /// 寫入速率（圖例標記與走勢圖次折線同為成功色）。
    fn write_rate(&self, size: f32, fill: bool) -> UiNode {
        Self::rate_legend(self.write_side(), size, fill)
    }

    /// 「同色標記 + 標籤 速率」圖例列；`fill` 為真時以彈性間隔佔滿整列並靠左。
    fn rate_legend(rate: RateSide, size: f32, fill: bool) -> UiNode {
        let mut children = vec![
            UiNode::Text {
                content: format!("[{}]", rate.icon),
                size,
                weight: 600,
                color: rate.marker,
                tabular_nums: false,
                ellipsis: false,
            },
            UiNode::Text {
                content: format!("{} {}", rate.label, format_rate(rate.bytes_per_sec)),
                size,
                weight: 500,
                color: SemanticColor::Secondary,
                tabular_nums: true,
                ellipsis: true,
            },
        ];
        if fill {
            children.push(UiNode::Spacer);
        }
        UiNode::HStack {
            gap: 4.0,
            padding: 0.0,
            children,
        }
    }

    /// 走勢圖的刻度參考「峰值 x.x MB/s」（11 DIP 次要色）：視窗內讀取與寫入兩序列的最大值，
    /// 也就是依峰值自動縮放的走勢圖頂端代表的速率；尚無資料時為 `None`。
    fn chart_peak_caption(&self) -> Option<UiNode> {
        if !self.has_data {
            return None;
        }
        let peak = self
            .read_history
            .iter()
            .chain(self.write_history.iter())
            .fold(0.0_f32, f32::max);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let bytes = peak.max(0.0).round() as u64;
        Some(UiNode::caption(
            format!("峰值 {}", format_rate(bytes)),
            11.0,
            true,
        ))
    }

    /// 靠右的走勢圖峰值列（放在走勢圖正上方右側）；尚無資料時為 `None`。
    fn chart_peak_row(&self) -> Option<UiNode> {
        self.chart_peak_caption().map(|caption| UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::Spacer, caption],
        })
    }

    /// 讀寫走勢圖：主折線（面積填色、強調藍）固定為讀取，與焦點數值同一序列；
    /// 次折線（成功綠）固定為寫入。速率沒有上限，縱軸維持依峰值自動縮放。
    fn throughput_sparkline(&self) -> UiNode {
        UiNode::Sparkline {
            points: self.read_history.to_ordered_vec(),
            secondary: Some(self.write_history.to_ordered_vec()),
            auto_scale: true,
            color: SemanticColor::Accent,
        }
        .with_grid_lines(3)
    }

    fn render_small(&self) -> UiNode {
        if self.style == DiskStyle::Ring {
            return UiNode::VStack {
                gap: 4.0,
                padding: 16.0,
                children: vec![
                    Self::title(),
                    self.ring(),
                    // 小尺寸放不下讀寫兩個速率；改為說明圓環代表哪一部磁碟
                    UiNode::caption(format!("[center]{}", self.busiest_caption()), 11.0, false),
                ],
            };
        }
        // 焦點是讀取速率（大字），寫入緊接其下；活動時間比例以一行文字貼底
        let mut children = vec![Self::title()];
        // 30 DIP：標題、方向、大數字、另一項速率與貼底說明五列才放得進 2×2 的內容高度
        children.extend(self.rate_block(30.0));
        children.extend(self.other_rate(11.0, true));
        children.push(UiNode::Spacer);
        children.push(self.activity_caption());
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children,
        }
    }

    /// 最忙碌磁碟的說明文字（例如 `C: 活動時間`）。
    fn busiest_caption(&self) -> String {
        self.devices
            .iter()
            .max_by(|a, b| a.active_pct.total_cmp(&b.active_pct))
            .map_or_else(
                || "等待資料".to_string(),
                |d| format!("{} {ACTIVE_TIME}", display_disk_name(&d.name)),
            )
    }

    fn render_medium(&self) -> UiNode {
        let busiest = self.busiest_caption();
        let ring_style = self.style == DiskStyle::Ring;
        let left = if ring_style {
            self.ring()
        } else {
            // 左欄：讀寫速率成一組在上，活動時間比例貼底；右欄整欄留給走勢圖
            let mut children = vec![Self::title()];
            children.extend(self.rate_block(34.0));
            children.extend(self.other_rate(11.0, true));
            children.push(UiNode::Spacer);
            children.push(self.activity_caption());
            UiNode::VStack {
                gap: 2.0,
                padding: 0.0,
                children,
            }
        };
        // 走勢圖依峰值縮放：峰值刻度放在右欄頂端靠右（圓環版與標題同列，走勢版在圖的正上方）
        let mut right_children = if ring_style {
            let mut title_row = vec![Self::title(), UiNode::Spacer];
            title_row.extend(self.chart_peak_caption());
            vec![
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: title_row,
                },
                UiNode::caption(busiest, 11.0, false),
                self.read_rate(12.0, true),
                self.write_rate(12.0, true),
            ]
        } else {
            self.chart_peak_row().into_iter().collect()
        };
        right_children.push(self.throughput_sparkline());
        let right = UiNode::VStack {
            gap: 6.0,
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
        let count = if self.devices.is_empty() {
            "等待資料".to_string()
        } else {
            format!("{} 部實體磁碟", self.devices.len())
        };
        let mut children = vec![UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                Self::title(),
                UiNode::Spacer,
                UiNode::caption(count, 11.0, true),
            ],
        }];
        if self.style == DiskStyle::Ring {
            children.push(self.ring());
            children.push(UiNode::HStack {
                gap: 12.0,
                padding: 0.0,
                children: vec![
                    self.read_rate(12.0, false),
                    UiNode::Spacer,
                    self.write_rate(12.0, false),
                ],
            });
        } else {
            // ↓ 讀取與 ↑ 寫入兩個大數字並列（橫列只佔內容高度，剩餘高度全部留給走勢圖）；
            // 活動時間比例由下方逐磁碟進度條呈現
            children.push(self.dual_rate_row());
        }
        // 走勢圖依峰值縮放：圖的右上方標出峰值作為刻度參考
        children.extend(self.chart_peak_row());
        children.push(self.throughput_sparkline());
        // 逐磁碟活動時間比例（0–100% 的比例資料，適合以進度條呈現）；標籤寫明「活動時間」，
        // 不被讀成容量使用率
        let mut ranked: Vec<&DiskIoDevice> = self.devices.iter().collect();
        ranked.sort_by(|a, b| b.active_pct.total_cmp(&a.active_pct));
        for dev in ranked.into_iter().take(3) {
            children.push(UiNode::ProgressBar {
                label: format!("[drive] {} {ACTIVE_TIME}", display_disk_name(&dev.name)),
                ratio: Self::bar_ratio(dev.active_pct),
                value_text: format!("{:.0}%", dev.active_pct),
                color: self.activity_color(dev.active_pct),
            });
        }
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children,
        }
    }
}

impl Widget for DiskActivityWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.disk-activity"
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
        let Some(ref snapshot) = batch.disk_io else {
            return false;
        };
        // 只在資料有變時才請求重繪：閒置的磁碟每秒送來的快照完全相同，
        // 無條件回傳 true 會讓每秒一次的全量 WASM 渲染白白燒掉；
        // 首筆資料抵達時一定請求一次重繪（從「等待資料」切換為實際內容）。
        let devices_changed = self.devices != snapshot.devices;
        let changed = devices_changed || !self.has_data;
        if devices_changed {
            self.devices.clone_from(&snapshot.devices);
        }
        self.has_data = true;
        // 走勢視窗仍逐秒推進一格（與 GPU 監測小工具相同理由：「60 秒」時軸
        // 必須對應真實時間）；環形緩衝區滿載時覆蓋最舊樣本，不會無限成長。
        self.active_history.push(self.peak_active_pct() / 100.0);
        #[allow(clippy::cast_precision_loss)]
        {
            self.read_history.push(self.total_read() as f32);
            self.write_history.push(self.total_write() as f32);
        }
        changed
    }

    /// 4×2 走勢風格的左欄只佔內容寬度，剩餘寬度全部留給右欄的走勢圖。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        if ctx.size == WidgetSize::Medium4x2 && self.style == DiskStyle::Trend {
            let root = flat.first().map(|n| n.id);
            if let Some(left) = flat.iter_mut().find(|n| n.parent == root && root.is_some()) {
                left.style.flex_grow = 0.0;
            }
        }
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => self.render_medium(),
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => self.render_large(),
        }
    }
}

deskkit_sdk::export_widget!(DiskActivityWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{DiskIoSnapshot, FlatNodeKind, ThemeMode};

    use super::*;

    fn batch() -> PerformanceBatch {
        PerformanceBatch {
            disk_io: Some(DiskIoSnapshot {
                devices: vec![
                    DiskIoDevice {
                        name: "0 C:".to_string(),
                        read_bytes_per_sec: 12 * 1024 * 1024,
                        write_bytes_per_sec: 3 * 1024 * 1024,
                        active_pct: 37.0,
                    },
                    DiskIoDevice {
                        name: "1 D: E:".to_string(),
                        read_bytes_per_sec: 0,
                        write_bytes_per_sec: 512 * 1024,
                        active_pct: 4.0,
                    },
                    DiskIoDevice {
                        name: "2".to_string(),
                        read_bytes_per_sec: 0,
                        write_bytes_per_sec: 0,
                        active_pct: 0.0,
                    },
                ],
            }),
            ..PerformanceBatch::default()
        }
    }

    #[test]
    fn formats_rates_and_disk_names() {
        assert_eq!(format_rate(0), "0 KB/s");
        assert_eq!(format_rate(900 * 1024), "900 KB/s");
        assert_eq!(format_rate(12 * 1024 * 1024), "12.0 MB/s");
        assert_eq!(format_rate(350 * 1024 * 1024), "350 MB/s");
        assert_eq!(format_rate(3 * 1024 * 1024 * 1024), "3.00 GB/s");
        assert_eq!(display_disk_name("0 C:"), "C:");
        assert_eq!(display_disk_name("1 D: E:"), "D: E:");
        assert_eq!(display_disk_name("2"), "磁碟 2");
    }

    /// 吞吐量三位有效數字（與網路狀態同一規則）：< 10 兩位小數、10–99.9 一位小數、
    /// ≥ 100 整數，四捨五入後達 1000 進下一級單位。
    #[test]
    fn rates_use_three_significant_digits() {
        let pair = |n: &str, u: &'static str| (n.to_string(), u);
        assert_eq!(rate_parts(0), pair("0", "KB/s"));
        assert_eq!(rate_parts(512), pair("0.50", "KB/s"));
        assert_eq!(rate_parts(7_066), pair("6.90", "KB/s"));
        assert_eq!(rate_parts(12_636), pair("12.3", "KB/s"));
        assert_eq!(rate_parts(645 * 1024), pair("645", "KB/s"));
        assert_eq!(rate_parts(1_845_494), pair("1.76", "MB/s"));
        assert_eq!(rate_parts(12_400_000), pair("11.8", "MB/s"));
        assert_eq!(rate_parts(350 * 1024 * 1024), pair("350", "MB/s"));
        // 9.996 不寫成四位數的「10.00」；1022 KB/s 不寫成四位數，改以 MB/s 表示
        assert_eq!(rate_parts(10_236), pair("10.0", "KB/s"));
        assert_eq!(rate_parts(1_047_000), pair("1.00", "MB/s"));
        assert_eq!(
            rate_parts(3 * 1024 * 1024 * 1024 + 512 * 1024 * 1024),
            pair("3.50", "GB/s")
        );
        assert_eq!(format_rate(6_900 * 1024), "6.74 MB/s");
    }

    #[test]
    fn renders_peak_activity_and_totals_for_every_size() {
        let mut widget = DiskActivityWidget::default();
        assert!(widget.on_init("high_activity_threshold = 80").is_ok());
        assert!(!widget.on_performance(&PerformanceBatch::default()));
        assert!(widget.on_performance(&batch()));

        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
        ] {
            let flat = widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            let texts: Vec<&str> = flat
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::Text { content, .. } => Some(content.as_str()),
                    _ => None,
                })
                .collect();
            // 焦點是讀取速率：標籤列（箭頭 + 「讀取」）在數值上方，單位單行緊跟數值之後
            let label = texts.iter().position(|t| *t == "讀取");
            let hero = texts.iter().position(|t| *t == "12.0");
            assert!(label.is_some() && hero.is_some(), "{size:?}: {texts:?}");
            assert_eq!(label.map(|i| texts[i - 1]), Some("[down]"));
            assert!(label < hero, "{size:?}: {texts:?}");
            let unit: Vec<&str> = hero
                .map(|i| {
                    texts[i + 1..]
                        .iter()
                        .copied()
                        .filter(|t| !t.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            assert_eq!(unit.first(), Some(&"MB/s"), "{size:?}: {texts:?}");
            // 方向與單位不再疊成兩行：數值所在的橫列裡只有數值與單位
            assert_eq!(texts.iter().filter(|t| **t == "讀取").count(), 1);
            if size == WidgetSize::Large4x4 {
                // 4×4：↓ 讀取與 ↑ 寫入兩個同字級的大數字並列（比照網路狀態 4×4）
                assert_dual_heroes(&flat);
            } else {
                assert!(texts.contains(&"寫入 3.50 MB/s"), "{size:?}: {texts:?}");
            }
            // 活動時間比例不是大字：小尺寸為一行說明，4×4 由逐磁碟進度條呈現；
            // 一律寫明「活動時間」，不寫會被讀成容量使用率的「使用中」
            assert!(!texts.contains(&"37%"));
            if size != WidgetSize::Large4x4 {
                assert!(texts.contains(&"C: 活動時間 37%"), "{size:?}: {texts:?}");
            }
            assert!(texts.iter().all(|t| !t.contains("使用中")));
            // 圖例標記與折線同色：讀取為強調色、寫入為成功色
            for (marker, expected) in [
                ("[down]", SemanticColor::Accent),
                ("[up]", SemanticColor::Success),
            ] {
                assert!(flat.iter().any(|n| matches!(
                    &n.kind,
                    FlatNodeKind::Text { content, color, .. }
                        if content == marker && *color == expected
                )));
            }
        }

        let large = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Large4x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        let bars: Vec<&str> = large
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::ProgressBar { label, .. } => Some(label.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            bars,
            vec![
                "[drive] C: 活動時間",
                "[drive] D: E: 活動時間",
                "[drive] 磁碟 2 活動時間"
            ]
        );
        // 進度條：37% 照實畫；4% 至少畫出最小可見長度；0% 不畫填色
        let ratios: Vec<f32> = large
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::ProgressBar { ratio, .. } => Some(*ratio),
                _ => None,
            })
            .collect();
        assert!((ratios[0] - 0.37).abs() < 0.001);
        assert!((ratios[1] - MIN_VISIBLE_RATIO).abs() < 0.001);
        assert!(ratios[2].abs() < f32::EPSILON);
        assert_peak_caption_marks_chart_scale(&mut widget);
    }

    /// 4×4：「讀取」「寫入」標籤列各在一欄頂端（箭頭為方向色），其下為 36 DIP 大數字，
    /// 兩欄並列於同一橫列；寫入不再是右上角的 11 DIP 小字。
    fn assert_dual_heroes(flat: &[FlatUiNode]) {
        let find = |wanted: &str| {
            flat.iter().find_map(|n| match &n.kind {
                FlatNodeKind::Text { content, size, .. } if content == wanted => {
                    Some((n.parent, *size))
                }
                _ => None,
            })
        };
        let parent_of = |id: Option<u32>| {
            flat.iter()
                .find(|n| Some(n.id) == id)
                .and_then(|n| n.parent)
        };
        let (read_row, read_size) = find("12.0").unwrap_or_default();
        let (write_row, write_size) = find("3.50").unwrap_or_default();
        assert!((read_size - DUAL_HERO_SIZE).abs() < 0.01);
        assert!((write_size - DUAL_HERO_SIZE).abs() < 0.01);
        // 數字列 → 欄 → 並列橫列：兩欄屬於同一橫列
        let read_column = parent_of(read_row);
        let write_column = parent_of(write_row);
        assert_ne!(read_column, write_column);
        assert_eq!(parent_of(read_column), parent_of(write_column));
        assert!(find("寫入").is_some());
        assert!(
            !flat
                .iter()
                .any(|n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content.starts_with("寫入 ")))
        );
    }

    /// 4×2 / 4×4 走勢圖依峰值縮放：右上方以 11 DIP 次要色標出視窗內讀寫兩序列的最大值；
    /// 2×2 沒有走勢圖，也就沒有峰值；尚無資料時不顯示。
    fn assert_peak_caption_marks_chart_scale(widget: &mut DiskActivityWidget) {
        let peak_of = |widget: &DiskActivityWidget, size: WidgetSize| -> Vec<(String, f32)> {
            widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes()
                .into_iter()
                .filter_map(|n| match n.kind {
                    FlatNodeKind::Text {
                        content,
                        size,
                        color: SemanticColor::Tertiary,
                        ..
                    } if content.starts_with("峰值 ") => Some((content, size)),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            peak_of(&DiskActivityWidget::default(), WidgetSize::Large4x4),
            []
        );
        // 前一筆讀取 12 MB/s 為視窗內最大值；之後讀取歸零、寫入 5 MB/s，峰值仍是 12.0 MB/s
        let mut quiet = batch();
        if let Some(snapshot) = quiet.disk_io.as_mut() {
            snapshot.devices[0].read_bytes_per_sec = 0;
            snapshot.devices[0].write_bytes_per_sec = 5 * 1024 * 1024;
        }
        assert!(widget.on_performance(&quiet));
        for style in ["trend", "ring"] {
            assert!(
                widget
                    .on_config_changed(&format!("display_style = {style}"))
                    .is_ok()
            );
            for size in [WidgetSize::Medium4x2, WidgetSize::Large4x4] {
                let peaks = peak_of(&*widget, size);
                assert_eq!(
                    peaks,
                    [("峰值 12.0 MB/s".to_string(), 11.0)],
                    "{style} {size:?}"
                );
            }
            assert_eq!(peak_of(&*widget, WidgetSize::Small2x2), [], "{style}");
        }
    }

    #[test]
    fn read_stays_the_blue_headline_and_no_data_shows_placeholder() {
        let mut widget = DiskActivityWidget::default();
        let texts_of = |widget: &DiskActivityWidget| -> Vec<String> {
            widget
                .on_render(&FrameContext::for_size(
                    WidgetSize::Small2x2,
                    ThemeMode::Dark,
                    1.0,
                ))
                .to_flat_nodes()
                .into_iter()
                .filter_map(|n| match n.kind {
                    FlatNodeKind::Text { content, .. } => Some(content),
                    _ => None,
                })
                .collect()
        };
        // 尚無資料：不顯示 0，也沒有速率圖例
        let waiting = texts_of(&widget);
        assert!(waiting.contains(&"--".to_string()));
        assert!(waiting.contains(&"等待資料".to_string()));
        assert!(!waiting.iter().any(|t| t.contains("KB/s")));

        // 寫入大於讀取：焦點仍是讀取（與有面積填色的主折線同一序列），寫入緊接其下
        let mut io = batch();
        if let Some(snapshot) = io.disk_io.as_mut() {
            snapshot.devices[0].read_bytes_per_sec = 200 * 1024;
        }
        assert!(widget.on_performance(&io));
        let texts = texts_of(&widget);
        let label = texts.iter().position(|t| t == "讀取");
        assert_eq!(label.map(|i| texts[i - 1].as_str()), Some("[down]"));
        assert_eq!(label.map(|i| texts[i + 1].as_str()), Some("200"));
        assert!(texts.contains(&"寫入 3.50 MB/s".to_string()));
        // 方向色固定（全桌面規則）：↓ 讀取藍為主折線、↑ 寫入綠為次折線，不隨速率大小交換
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
        ] {
            let flat = widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            for (marker, expected) in [
                ("[down]", SemanticColor::Accent),
                ("[up]", SemanticColor::Success),
            ] {
                assert!(flat.iter().all(|n| !matches!(
                    &n.kind,
                    FlatNodeKind::Text { content, color, .. }
                        if content == marker && *color != expected
                )));
            }
            if size != WidgetSize::Small2x2 {
                assert!(flat.iter().any(|n| matches!(
                    &n.kind,
                    FlatNodeKind::Sparkline { primary, secondary: Some(secondary), color, .. }
                        if *color == SemanticColor::Accent
                            && primary.last().is_some_and(|v| (v - 204_800.0).abs() < 1.0)
                            && secondary.last().is_some_and(|v| (v - 3_670_016.0).abs() < 1.0)
                )));
            }
        }

        // 4×2 左欄只佔內容寬度，走勢圖取得其餘寬度
        let flat = widget.on_render_flat(&FrameContext::for_size(
            WidgetSize::Medium4x2,
            ThemeMode::Dark,
            1.0,
        ));
        let columns: Vec<f32> = flat
            .iter()
            .filter(|n| n.parent == Some(0))
            .map(|n| n.style.flex_grow)
            .collect();
        assert_eq!(columns.len(), 2);
        assert!(columns[0].abs() < f32::EPSILON && columns[1] > 0.5);
    }

    /// 相同的磁碟快照不重複請求重繪（只在有變時重繪），但三個走勢視窗仍逐秒
    /// 推進，「60 秒」時軸不會因為變更偵測而失真。
    #[test]
    fn identical_disk_snapshot_does_not_request_redraw() {
        let mut widget = DiskActivityWidget::default();
        // 尚無磁碟遙測：不重繪
        assert!(!widget.on_performance(&PerformanceBatch::default()));
        // 首筆資料：從「等待資料」切換為實際內容，請求重繪
        assert!(widget.on_performance(&batch()));
        // 之後兩筆完全相同：不重繪
        assert!(!widget.on_performance(&batch()));
        assert!(!widget.on_performance(&batch()));
        // 走勢仍逐秒記錄：3 個取樣點
        assert_eq!(widget.active_history.len(), 3);
        assert_eq!(widget.read_history.len(), 3);
        assert_eq!(widget.write_history.len(), 3);
        // 活動時間變化的快照再次請求重繪
        let mut busier = batch();
        if let Some(snapshot) = busier.disk_io.as_mut() {
            snapshot.devices[0].active_pct = 91.0;
        }
        assert!(widget.on_performance(&busier));
        assert_eq!(widget.active_history.len(), 4);
    }

    #[test]
    fn ring_style_shows_peak_activity_as_a_gauge() {
        let mut widget = DiskActivityWidget::default();
        assert!(widget.on_init("display_style = ring").is_ok());
        assert!(widget.on_performance(&batch()));
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
        ] {
            let flat = widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            let gauges: Vec<(&str, f32)> = flat
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::RingGauge {
                        value_text, ratio, ..
                    } => Some((value_text.as_str(), *ratio)),
                    _ => None,
                })
                .collect();
            assert_eq!(gauges.len(), 1, "{size:?}");
            assert_eq!(gauges[0].0, "37%");
            assert!((gauges[0].1 - 0.37).abs() < 0.001);
        }
    }
}
