//! 官方內建小工具：磁碟活動（即時讀取／寫入速率與實體磁碟使用中的時間比例）。
//!
//! 走勢風格的焦點是讀寫速率（兩者中較大的一項為大字，另一項緊接其下）；
//! 使用中比例在閒置時幾乎恆為 0–1%，退居次要說明與逐磁碟進度條。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    DiskIoDevice, FlatUiNode, FrameContext, PerformanceBatch, RingBuffer, SemanticColor, UiNode,
    Widget, WidgetSize,
};

const HISTORY_LEN: usize = 60;
/// 逐磁碟活動時間進度條的最小可見比例：1–5% 的活動仍畫成一小段橫條，而不是一個圓點。
const MIN_VISIBLE_RATIO: f32 = 0.06;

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

/// 將每秒位元組數格式化為易讀速率（二進位換算，沿用工作管理員的 KB / MB 標示）。
fn format_rate(bytes_per_sec: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    #[allow(clippy::cast_precision_loss)]
    let value = bytes_per_sec as f64;
    if value >= GIB {
        format!("{:.1} GB/s", value / GIB)
    } else if value >= MIB * 100.0 {
        format!("{:.0} MB/s", value / MIB)
    } else if value >= MIB {
        format!("{:.1} MB/s", value / MIB)
    } else if value >= KIB {
        format!("{:.0} KB/s", value / KIB)
    } else {
        "0 KB/s".to_string()
    }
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

    /// 讀取（強調色，與走勢圖主折線同色）。
    fn read_side(&self) -> RateSide {
        RateSide {
            icon: "down",
            marker: SemanticColor::Accent,
            label: "讀取",
            bytes_per_sec: self.total_read(),
        }
    }

    /// 寫入（成功色，與走勢圖次折線同色）。
    fn write_side(&self) -> RateSide {
        RateSide {
            icon: "up",
            marker: SemanticColor::Success,
            label: "寫入",
            bytes_per_sec: self.total_write(),
        }
    }

    /// `(主, 次)`：速率較大的方向為主；相等時讀取為主（閒置時版面不跳動）。
    fn ranked_sides(&self) -> (RateSide, RateSide) {
        let (read, write) = (self.read_side(), self.write_side());
        if write.bytes_per_sec > read.bytes_per_sec {
            (write, read)
        } else {
            (read, write)
        }
    }

    /// 焦點速率上方的標籤列節點：同色箭頭 + 方向名稱（11 DIP 次要色）；尚無資料時為空。
    fn rate_label_parts(&self) -> Vec<UiNode> {
        if !self.has_data {
            return Vec::new();
        }
        let (main, _) = self.ranked_sides();
        vec![
            UiNode::Text {
                content: format!("[{}]", main.icon),
                size: 11.0,
                weight: 600,
                color: main.marker,
                tabular_nums: false,
                ellipsis: false,
            },
            UiNode::caption(main.label, 11.0, false),
        ]
    }

    /// 焦點速率的標籤列（靠左）。
    fn rate_label(&self) -> Option<UiNode> {
        let mut children = self.rate_label_parts();
        if children.is_empty() {
            return None;
        }
        children.push(UiNode::Spacer);
        Some(UiNode::HStack {
            gap: 4.0,
            padding: 0.0,
            children,
        })
    }

    /// 焦點速率（靠左）：大字數值後接單行小字單位，單位貼齊數字基線；與網路狀態的速率寫法一致。
    ///
    /// 尚無資料時只有「--」，不顯示 0。
    fn rate_hero(&self, size: f32) -> UiNode {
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
        let (main, _) = self.ranked_sides();
        let formatted = format_rate(main.bytes_per_sec);
        let (value, unit) = formatted
            .split_once(' ')
            .unwrap_or((formatted.as_str(), ""));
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
            gap: 5.0,
            padding: 0.0,
            children: vec![number(value.to_string()), unit_slot, UiNode::Spacer],
        }
    }

    /// 焦點速率區塊：標籤列在上、數值與單位在下。
    fn rate_block(&self, size: f32) -> Vec<UiNode> {
        let mut block: Vec<UiNode> = self.rate_label().into_iter().collect();
        block.push(self.rate_hero(size));
        block
    }

    /// 另一個方向的速率圖例（尚無資料時為 `None`）。
    fn other_rate(&self, size: f32, fill: bool) -> Option<UiNode> {
        if !self.has_data {
            return None;
        }
        let (_, other) = self.ranked_sides();
        Some(Self::rate_legend(
            other.icon,
            other.marker,
            other.label,
            other.bytes_per_sec,
            size,
            fill,
        ))
    }

    /// 次要說明：最忙碌磁碟的使用中比例（例如 `C: 使用中 1%`）；偏高時才上警示色。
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
            color: SemanticColor::Primary,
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
        Self::rate_legend(
            "down",
            SemanticColor::Accent,
            "讀取",
            self.total_read(),
            size,
            fill,
        )
    }

    /// 寫入速率（圖例標記與走勢圖次折線同為成功色）。
    fn write_rate(&self, size: f32, fill: bool) -> UiNode {
        Self::rate_legend(
            "up",
            SemanticColor::Success,
            "寫入",
            self.total_write(),
            size,
            fill,
        )
    }

    /// 「同色標記 + 標籤 速率」圖例列；`fill` 為真時以彈性間隔佔滿整列並靠左。
    fn rate_legend(
        icon: &str,
        marker: SemanticColor,
        label: &str,
        rate: u64,
        size: f32,
        fill: bool,
    ) -> UiNode {
        let mut children = vec![
            UiNode::Text {
                content: format!("[{icon}]"),
                size,
                weight: 600,
                color: marker,
                tabular_nums: false,
                ellipsis: false,
            },
            UiNode::Text {
                content: format!("{label} {}", format_rate(rate)),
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

    fn throughput_sparkline(&self) -> UiNode {
        UiNode::Sparkline {
            points: self.read_history.to_ordered_vec(),
            secondary: Some(self.write_history.to_ordered_vec()),
            auto_scale: true,
            color: SemanticColor::Accent,
        }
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
        // 焦點是讀寫速率（較大者為大字、另一項緊接其下）；使用中比例以一行文字貼底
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

    /// 最忙碌磁碟的說明文字（例如 `C: 使用中`）。
    fn busiest_caption(&self) -> String {
        self.devices
            .iter()
            .max_by(|a, b| a.active_pct.total_cmp(&b.active_pct))
            .map_or_else(
                || "等待資料".to_string(),
                |d| format!("{} 使用中", display_disk_name(&d.name)),
            )
    }

    fn render_medium(&self) -> UiNode {
        let busiest = self.busiest_caption();
        let ring_style = self.style == DiskStyle::Ring;
        let left = if ring_style {
            self.ring()
        } else {
            // 左欄：讀寫速率成一組在上，使用中比例貼底；右欄整欄留給走勢圖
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
        let mut right_children = if ring_style {
            vec![
                Self::title(),
                UiNode::caption(busiest, 11.0, false),
                self.read_rate(12.0, true),
                self.write_rate(12.0, true),
            ]
        } else {
            Vec::new()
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
            // 標籤列：焦點方向在左、另一個方向的速率在同一列右側；其下為焦點數值與單位。
            // 使用中比例由下方逐磁碟進度條呈現
            let mut labels = self.rate_label_parts();
            labels.push(UiNode::Spacer);
            labels.extend(self.other_rate(11.0, false));
            // 包一層橫列：這一組只佔內容高度，剩餘高度全部留給走勢圖
            children.push(UiNode::HStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![UiNode::VStack {
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::HStack {
                            gap: 4.0,
                            padding: 0.0,
                            children: labels,
                        },
                        self.rate_hero(40.0),
                    ],
                }],
            });
        }
        children.push(self.throughput_sparkline());
        // 逐磁碟使用中比例（0–100% 的比例資料，適合以進度條呈現）
        let mut ranked: Vec<&DiskIoDevice> = self.devices.iter().collect();
        ranked.sort_by(|a, b| b.active_pct.total_cmp(&a.active_pct));
        for dev in ranked.into_iter().take(3) {
            children.push(UiNode::ProgressBar {
                label: format!("[drive] {}", display_disk_name(&dev.name)),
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
        self.devices.clone_from(&snapshot.devices);
        self.has_data = true;
        self.active_history.push(self.peak_active_pct() / 100.0);
        #[allow(clippy::cast_precision_loss)]
        {
            self.read_history.push(self.total_read() as f32);
            self.write_history.push(self.total_write() as f32);
        }
        true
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
        assert_eq!(format_rate(3 * 1024 * 1024 * 1024), "3.0 GB/s");
        assert_eq!(display_disk_name("0 C:"), "C:");
        assert_eq!(display_disk_name("1 D: E:"), "D: E:");
        assert_eq!(display_disk_name("2"), "磁碟 2");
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
            // 焦點是較大的讀取速率：標籤列（箭頭 + 「讀取」）在數值上方，單位單行緊跟數值之後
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
            assert!(texts.contains(&"寫入 3.5 MB/s"));
            // 使用中比例不是大字：小尺寸為一行說明，4×4 由逐磁碟進度條呈現
            assert!(!texts.contains(&"37%"));
            if size != WidgetSize::Large4x4 {
                assert!(texts.contains(&"C: 使用中 37%"));
            }
            assert!(texts.iter().all(|t| !t.contains("活動時間")));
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
        assert_eq!(bars, vec!["[drive] C:", "[drive] D: E:", "[drive] 磁碟 2"]);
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
    }

    #[test]
    fn larger_rate_becomes_the_headline_and_no_data_shows_placeholder() {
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

        // 寫入大於讀取：寫入成為焦點，讀取退為圖例
        let mut io = batch();
        if let Some(snapshot) = io.disk_io.as_mut() {
            snapshot.devices[0].read_bytes_per_sec = 200 * 1024;
        }
        assert!(widget.on_performance(&io));
        let texts = texts_of(&widget);
        let label = texts.iter().position(|t| t == "寫入").unwrap();
        assert_eq!(texts[label - 1], "[up]");
        assert_eq!(texts[label + 1], "3.5");
        assert!(texts.contains(&"讀取 200 KB/s".to_string()));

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
