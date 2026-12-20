//! 官方內建小工具：磁碟儲存空間（對照 `MiniDock` 資源監視器磁碟模組；對應 `BW-03`）。
//!
//! 採 30 秒低頻 `disk.space` 遙測推送；已使用超過 95% 標記 `Danger`、85% 以上標記 `Warning`。
//!
//! 五狀態（`DESIGN_SYSTEM` §11）：遙測未到顯示「等待資料」（載入中）；宿主回報空清單顯示
//! 「尚無磁碟資料」並說明原因（空）；磁碟分段連續缺席達 [`DEGRADED_MISSING_STREAK`] 次時
//! 保留舊資料並標記「無法取得磁碟資料」（錯誤降級）。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    DiskVolumeSnapshot, FrameContext, MaskedTelemetryBatch, SemanticColor, UiNode, Widget,
    WidgetSize,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum StorageStyle {
    #[default]
    RingHero,
    BarsList,
    MinimalCards,
}

/// 沒有磁碟可顯示的原因：決定空狀態的文案（見 `DESIGN_SYSTEM` §11「載入中」與「空」是不同狀態）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StorageEmptyReason {
    /// 第一批磁碟遙測尚未送達（載入中）。
    AwaitingTelemetry,
    /// 宿主已回報磁碟清單，但清單內沒有任何本機固定磁碟（真的沒有資料）。
    NoVolumes,
}

/// 磁碟儲存空間小工具實例狀態。
#[derive(Debug, Default)]
pub struct StorageWidget {
    config_memory: deskkit_sdk::ConfigMemory,
    volumes: Vec<DiskVolumeSnapshot>,
    selected_idx: usize,
    show_free_space: bool,
    style: StorageStyle,
    /// 已收過至少一次磁碟遙測分段：區分「載入中」（尚未收到）與「空」（收到但清單是空的）。
    disk_seen: bool,
    /// 磁碟遙測分段連續缺席次數：達 [`DEGRADED_MISSING_STREAK`] 時顯示降級提示。
    disk_missing_streak: u32,
}

/// 可被卡片動作改變的設定鍵：只在設定值與上次收到的不同時才套用（見 `deskkit_sdk::ConfigMemory`），
/// 宿主推送內容沒變的完整設定時，不把卡片上切換過的狀態改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &["show_free", "display_style"];

/// 圓環中央百分比的語意標籤：各尺寸的圓環一律畫已使用比例，以此寫在環內百分比下方一行。
const USED_LABEL: &str = "已使用";

/// 磁碟遙測分段連續缺席的門檻次數：超過時保留舊資料並標記「無法取得」（`DESIGN_SYSTEM` §11「錯誤降級」）。
/// 宿主約每秒推送一次遙測，磁碟分段自首拍即存在、缺席計數以秒計：
/// 3 次約 3 秒，足以區分短暫缺席與資料源故障（生產環境實質上不可達，純屬防禦）。
const DEGRADED_MISSING_STREAK: u32 = 3;

impl StorageWidget {
    /// 依磁碟已使用百分比判定語意警示色（超過 95% 紅、85% 至 95% 橘、其餘強調色）。
    #[must_use]
    pub const fn usage_color(used_pct: f32) -> SemanticColor {
        if used_pct > 95.0 {
            SemanticColor::Danger
        } else if used_pct >= 85.0 {
            SemanticColor::Warning
        } else {
            SemanticColor::Accent
        }
    }

    /// 格式化容量為人類可讀單位（二進位換算、依 Windows 慣例標示 `GB` / `TB`）。
    #[must_use]
    pub fn format_bytes(bytes: u64) -> String {
        const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
        const TIB: f64 = GIB * 1024.0;
        #[allow(clippy::cast_precision_loss)]
        let b = bytes as f64;
        if b >= TIB {
            format!("{:.2} TB", b / TIB)
        } else {
            format!("{:.0} GB", b / GIB)
        }
    }

    fn selected_volume(&self) -> Option<&DiskVolumeSnapshot> {
        if self.volumes.is_empty() {
            None
        } else {
            let idx = self.selected_idx % self.volumes.len();
            self.volumes.get(idx)
        }
    }

    /// 沒有磁碟可顯示的原因（見 [`StorageEmptyReason`]）：未收過磁碟分段為載入中，
    /// 收過但清單是空的為真的沒有資料。
    fn empty_reason(&self) -> StorageEmptyReason {
        if self.disk_seen {
            StorageEmptyReason::NoVolumes
        } else {
            StorageEmptyReason::AwaitingTelemetry
        }
    }

    /// 磁碟遙測是否已連續缺席達降級門檻（舊資料保留、卡面加警示提示）。
    fn is_degraded(&self) -> bool {
        !self.volumes.is_empty() && self.disk_missing_streak >= DEGRADED_MISSING_STREAK
    }
    fn apply_config(&mut self, config: &str) {
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "show_free" => self.show_free_space = val == "true" || val == "1",
                    "display_style" => {
                        self.style = match val {
                            "bars_list" => StorageStyle::BarsList,
                            "minimal_cards" => StorageStyle::MinimalCards,
                            _ => StorageStyle::RingHero,
                        };
                    }
                    _ => {}
                }
            }
        }
    }
}

impl Widget for StorageWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.storage"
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
        let Some(disk) = &batch.disk else {
            // 磁碟分段缺席：累計連續缺席次數；只有跨越降級門檻的這一次才需要重繪
            let was_degraded = self.is_degraded();
            self.disk_missing_streak = self.disk_missing_streak.saturating_add(1);
            return was_degraded != self.is_degraded();
        };
        let was_degraded = self.is_degraded();
        self.disk_missing_streak = 0;
        // 第一次收到磁碟分段（哪怕清單是空的）：空狀態文案從「等待資料」換成實際狀態
        let first_disk = !self.disk_seen;
        self.disk_seen = true;
        // 重繪閘門對齊顯示粒度：卡面以 GB／TB 整數與整數百分比呈現，0.5 pct 死區在大容量
        // 磁碟上（0.5% 動輒數 GB）會讓可見文字落後一拍；比對格式化後的字串與顯示同粒度，
        // 可見內容有任何變化都會重繪，數值不變時仍然不重繪。
        let changed = self.volumes.len() != disk.volumes.len()
            || self.volumes.iter().zip(&disk.volumes).any(|(a, b)| {
                a.mount != b.mount
                    || Self::format_bytes(a.used_bytes) != Self::format_bytes(b.used_bytes)
                    || Self::format_bytes(a.free_bytes) != Self::format_bytes(b.free_bytes)
                    || Self::format_bytes(a.total_bytes) != Self::format_bytes(b.total_bytes)
                    || Self::used_pct_text(a) != Self::used_pct_text(b)
            });
        if changed {
            self.volumes.clone_from(&disk.volumes);
            if !self.volumes.is_empty() {
                self.selected_idx %= self.volumes.len();
            }
        }
        // 內容沒變但空狀態文案或降級提示有變時，畫面仍有變化 → 需要重繪
        changed || first_disk || was_degraded
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "next_drive" => {
                if self.volumes.len() > 1 {
                    self.selected_idx = (self.selected_idx + 1) % self.volumes.len();
                    true
                } else {
                    false
                }
            }
            "toggle_metric" => {
                self.show_free_space = !self.show_free_space;
                true
            }
            "cycle_style" => {
                self.style = match self.style {
                    StorageStyle::RingHero => StorageStyle::BarsList,
                    StorageStyle::BarsList => StorageStyle::MinimalCards,
                    StorageStyle::MinimalCards => StorageStyle::RingHero,
                };
                true
            }
            _ => false,
        }
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        if self.volumes.is_empty() {
            return self.render_empty_state(ctx.size);
        }

        let layout = match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                if self.style == StorageStyle::MinimalCards {
                    self.render_ring_grid(ctx.size)
                } else if self.volumes.len() == 1 {
                    // 僅一顆磁碟時清單沒有可列的內容，一律以圓環 + 明細呈現
                    self.render_single(ctx.size, &self.volumes[0])
                } else {
                    self.render_list(ctx.size)
                }
            }
        };
        self.with_degraded_notice(layout)
    }
}

/// 卡片標題（13 / 600 主文字色）。
fn title_text(content: impl Into<String>) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size: 13.0,
        weight: 600,
        color: SemanticColor::Secondary,
        tabular_nums: false,
        ellipsis: true,
    }
}

/// 焦點大數字：數字為主色，單位以約 0.45 倍字級、次要色貼在數字右側並對齊基線。
///
/// 橫列只能垂直置中，因此單位上方墊一個空白文字，把單位往下推到與數字同一條基線。
fn hero_value(bytes: u64, size: f32) -> UiNode {
    let formatted = StorageWidget::format_bytes(bytes);
    let (number, unit) = formatted
        .split_once(' ')
        .unwrap_or((formatted.as_str(), ""));
    let unit_size = (size * 0.45).round();
    UiNode::HStack {
        gap: 4.0,
        padding: 0.0,
        children: vec![
            UiNode::Text {
                content: number.to_string(),
                size,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: true,
                ellipsis: false,
            },
            UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![
                    UiNode::caption("", (size - unit_size) * 0.63, false),
                    UiNode::Text {
                        content: unit.to_string(),
                        size: unit_size,
                        weight: 500,
                        color: SemanticColor::Secondary,
                        tabular_nums: false,
                        ellipsis: false,
                    },
                ],
            },
        ],
    }
}

/// 圓環下方標籤的字級 (DIP)（宿主繪製圓環標籤所用字級）。
const RING_LABEL_SIZE: f32 = 11.5;
/// 2×2 圓環下方標籤可用的寬度 (DIP)：內容寬 128 DIP，留一點餘裕。
const SMALL_RING_LABEL_WIDTH: f32 = 124.0;

/// 估算文字寬度 (DIP)：全形字約 1 個字級寬，空白與間隔點約 0.3、數字約 0.56、英文字母約 0.62。
fn estimated_width(text: &str, size: f32) -> f32 {
    text.chars()
        .map(|c| match c {
            ' ' | '·' | '.' | '/' => 0.3,
            '0'..='9' => 0.56,
            c if c.is_ascii() => 0.62,
            _ => 1.0,
        })
        .sum::<f32>()
        * size
}

/// 水平置中的單行節點（左右彈性間隔夾住內容）：空狀態的說明文字用。
fn centered(node: UiNode) -> UiNode {
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![UiNode::Spacer, node, UiNode::Spacer],
    }
}

/// 只佔內容高度的直欄：包在橫列內，不參與父直欄的剩餘空間分配。
fn hug_column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![UiNode::VStack {
            gap,
            padding: 0.0,
            children,
        }],
    }
}

/// 「部分 / 總量」寫法：兩者單位相同時只標一次（`90 / 99 GB`）。
fn format_pair(part: u64, total: u64) -> String {
    let part_text = StorageWidget::format_bytes(part);
    let total_text = StorageWidget::format_bytes(total);
    match (part_text.split_once(' '), total_text.split_once(' ')) {
        (Some((number, unit)), Some((_, total_unit))) if unit == total_unit => {
            format!("{number} / {total_text}")
        }
        _ => format!("{part_text} / {total_text}"),
    }
}

/// 「標籤 …… 數值」明細列（12 DIP）。
fn detail_row(label: &str, value: String) -> UiNode {
    detail_row_sized(label, value, 12.0)
}

/// 指定字級的「標籤 …… 數值」明細列。
fn detail_row_sized(label: &str, value: String, size: f32) -> UiNode {
    UiNode::HStack {
        gap: 8.0,
        padding: 0.0,
        children: vec![
            UiNode::caption(label, size, false),
            UiNode::Spacer,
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

/// 磁碟代號（`C:`）：清單列與圓環格線用。
fn drive_name(vol: &DiskVolumeSnapshot) -> String {
    vol.mount.trim_end_matches('\\').to_string()
}

/// 單顆磁碟卡片的標題（`本機磁碟 (C:)`，與檔案總管對固定磁碟的稱呼一致；不帶圖示）。
///
/// 遙測只列出本機固定磁碟，因此一律稱「本機磁碟」。
fn drive_heading(vol: &DiskVolumeSnapshot) -> String {
    format!("本機磁碟 ({})", drive_name(vol))
}

/// 清單列／圓環格線中的磁碟名稱（帶磁碟圖示）。
fn drive_title(vol: &DiskVolumeSnapshot) -> String {
    format!("[drive] {}", drive_name(vol))
}

impl StorageWidget {
    /// 空／載入中狀態的文案：`(標題, 說明)`，兩行皆為次要色。
    ///
    /// 2×2 內容寬只有 128 DIP，說明文字一律控制在單行以內（全形字約 1 個字級寬）。
    fn empty_message(reason: StorageEmptyReason) -> (&'static str, &'static str) {
        match reason {
            StorageEmptyReason::AwaitingTelemetry => ("等待資料", "磁碟容量遙測尚未送達"),
            StorageEmptyReason::NoVolumes => ("尚無磁碟資料", "系統未回報任何本機磁碟"),
        }
    }

    /// 空／載入中狀態（見 [`Self::empty_reason`]）：標題照常，其下剩餘區域垂直置中顯示
    /// 兩行次要色說明（2×2 為 11 DIP、其餘 12 DIP）；等待狀態與 widget-weather 一致，
    /// 不以主色標題冒充資料。四個尺寸同一版面結構，不用 0 或裸「--」冒充資料。
    fn render_empty_state(&self, size: WidgetSize) -> UiNode {
        let (headline, detail) = Self::empty_message(self.empty_reason());
        let detail_size = if matches!(size, WidgetSize::Small2x2) {
            11.0
        } else {
            12.0
        };
        UiNode::VStack {
            gap: 6.0,
            padding: 16.0,
            children: vec![
                title_text("儲存空間"),
                UiNode::Spacer,
                centered(UiNode::caption(headline, detail_size, false)),
                centered(UiNode::caption(detail, detail_size, false)),
                UiNode::Spacer,
            ],
        }
    }

    /// 降級提示列：磁碟遙測連續缺席達門檻時，保留舊資料並標記「無法取得」（警示色）。
    fn degraded_notice(&self) -> Option<UiNode> {
        if !self.is_degraded() {
            return None;
        }
        Some(UiNode::Text {
            content: "無法取得磁碟資料".to_string(),
            size: 11.0,
            weight: 500,
            color: SemanticColor::Warning,
            tabular_nums: false,
            ellipsis: true,
        })
    }

    /// 把降級提示列疊在原有版面頂端：外層統一承載 16 DIP 內距，原版面自身的內距歸零，
    /// 避免雙層內距疊成 32 DIP；無提示時原樣回傳。
    fn with_degraded_notice(&self, layout: UiNode) -> UiNode {
        let Some(notice) = self.degraded_notice() else {
            return layout;
        };
        let inner = match layout {
            UiNode::VStack { gap, children, .. } => UiNode::VStack {
                gap,
                padding: 0.0,
                children,
            },
            UiNode::HStack { gap, children, .. } => UiNode::HStack {
                gap,
                padding: 0.0,
                children,
            },
            other => other,
        };
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children: vec![notice, inner],
        }
    }

    /// 目前文字口徑名稱（預設「已使用」，可切換為「可用」）；圓環與橫條一律畫已使用比例。
    const fn metric_label(&self) -> &'static str {
        if self.show_free_space {
            "可用"
        } else {
            "已使用"
        }
    }

    /// 依目前口徑回傳單顆磁碟的位元組數。
    const fn metric_bytes(&self, vol: &DiskVolumeSnapshot) -> u64 {
        if self.show_free_space {
            vol.free_bytes
        } else {
            vol.used_bytes
        }
    }

    /// 已使用百分比（`0.0..=100.0`）：一律由 `used_bytes / total_bytes` 計算，
    /// 與卡面上的容量文字出自同一組數字（遙測的 `used_pct` 可能與位元組數有捨入或時間差）；
    /// 總容量為 0 時才退回遙測的 `used_pct`。
    fn used_pct(vol: &DiskVolumeSnapshot) -> f32 {
        if vol.total_bytes == 0 {
            return vol.used_pct.clamp(0.0, 100.0);
        }
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let pct = (vol.used_bytes as f64 / vol.total_bytes as f64 * 100.0) as f32;
        pct.clamp(0.0, 100.0)
    }

    /// 已使用比例（`0.0..=1.0`）：圓環與橫條的唯一語意，不隨文字口徑改變。
    fn used_ratio(vol: &DiskVolumeSnapshot) -> f32 {
        Self::used_pct(vol) / 100.0
    }

    /// 依已使用比例決定的語意色（見 [`Self::usage_color`]）。
    fn used_color(vol: &DiskVolumeSnapshot) -> SemanticColor {
        Self::usage_color(Self::used_pct(vol))
    }

    fn used_pct_text(vol: &DiskVolumeSnapshot) -> String {
        format!("{:.0}%", Self::used_pct(vol))
    }

    /// 圓環中央文字「73% 已使用」：宿主把「數值 單位」拆成大字百分比與其下一行次要色小字，
    /// 各尺寸的「已使用」因此都在環內同一位置。
    fn ring_value_text(vol: &DiskVolumeSnapshot) -> String {
        format!("{} {USED_LABEL}", Self::used_pct_text(vol))
    }

    /// 「9 GB 可用」／「90 GB 已使用」：依目前口徑帶標籤的容量文字。
    fn metric_caption(&self, vol: &DiskVolumeSnapshot) -> String {
        format!(
            "{} {}",
            Self::format_bytes(self.metric_bytes(vol)),
            self.metric_label()
        )
    }

    /// 2×2 圓環下方的說明（「已使用」已寫在環內百分比下方，環下不再重複）。
    ///
    /// 口徑為已使用時寫「141 / 199 GB」；
    /// 口徑為可用時寫「可用 58 GB · 共 199 GB」，放不下就只寫「可用 58 GB」。
    fn ring_caption(&self, vol: &DiskVolumeSnapshot) -> String {
        if !self.show_free_space {
            return format_pair(vol.used_bytes, vol.total_bytes);
        }
        let free = format!("可用 {}", Self::format_bytes(vol.free_bytes));
        let full = format!("{free} · 共 {}", Self::format_bytes(vol.total_bytes));
        if estimated_width(&full, RING_LABEL_SIZE) <= SMALL_RING_LABEL_WIDTH {
            full
        } else {
            free
        }
    }

    /// 2×2 圓環：環內為百分比與其下一行「已使用」（同其他尺寸），
    /// 容量說明在圓環下方（見 [`Self::ring_caption`]）。
    fn small_ring(&self, vol: &DiskVolumeSnapshot) -> UiNode {
        Self::ring(vol, self.ring_caption(vol))
    }

    /// 與主數字互補的一行說明（主數字為可用時補「已使用 90 / 99 GB」，反之補可用）。
    fn complement_caption(&self, vol: &DiskVolumeSnapshot) -> String {
        if self.show_free_space {
            format!("已使用 {}", format_pair(vol.used_bytes, vol.total_bytes))
        } else {
            format!("可用 {}", format_pair(vol.free_bytes, vol.total_bytes))
        }
    }

    /// 全部磁碟合計之 `(口徑位元組, 總容量, 口徑比例)`。
    fn totals(&self) -> (u64, u64, f32) {
        let total: u64 = self.volumes.iter().map(|v| v.total_bytes).sum();
        let metric: u64 = self.volumes.iter().map(|v| self.metric_bytes(v)).sum();
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let ratio = if total == 0 {
            0.0
        } else {
            ((metric as f64) / (total as f64)) as f32
        };
        (metric, total, ratio.clamp(0.0, 1.0))
    }

    /// 已使用比例圓環：中央為已使用百分比，其下一行次要色「已使用」（見 [`Self::ring_value_text`]）；
    /// `label` 為環下說明（空字串時不佔環下標籤列）。
    fn ring(vol: &DiskVolumeSnapshot, label: String) -> UiNode {
        UiNode::RingGauge {
            label,
            ratio: Self::used_ratio(vol),
            value_text: Self::ring_value_text(vol),
            color: Self::used_color(vol),
        }
    }

    fn render_small(&self) -> UiNode {
        let vol = self.selected_volume().unwrap_or(&self.volumes[0]);
        UiNode::VStack {
            // 標題橫跨圓環上方，間距略大於一般列距，圓環頂端才不會貼著標題
            gap: 8.0,
            padding: 16.0,
            children: vec![title_text(drive_heading(vol)), self.small_ring(vol)],
        }
    }

    /// 單顆磁碟：圓環 + 大數字 + 明細列（各尺寸同一組元素，越大越完整）。
    fn render_single(&self, size: WidgetSize, vol: &DiskVolumeSnapshot) -> UiNode {
        let details = vec![
            detail_row("已使用", Self::format_bytes(vol.used_bytes)),
            detail_row("可用", Self::format_bytes(vol.free_bytes)),
            detail_row("總容量", Self::format_bytes(vol.total_bytes)),
        ];
        // 圓環一律畫已使用比例：各尺寸都把「已使用」寫在環內百分比下方（宿主把「數值 單位」
        // 拆成兩行），旁邊的大數字即使是可用容量也不會被誤讀成環內的數字；環下不再另起一行
        let used_ring = || Self::ring(vol, String::new());
        match size {
            WidgetSize::Large4x4 => {
                let mut children = vec![title_text(drive_heading(vol)), used_ring()];
                children.extend(details);
                UiNode::VStack {
                    gap: 8.0,
                    padding: 16.0,
                    children,
                }
            }
            WidgetSize::XLarge6x4 => {
                // 標題在卡片左上（圓環欄頂端），圓環下方墊一行與標題等高的空白，
                // 圓環因此落在卡片垂直中線上；右欄「口徑標籤、大數字與明細」貼成一組，
                // 上下各一個彈性間隔，同樣置中於卡片中線。已使用比例只由左側圓環表達，
                // 不再另畫一條重複的比例條。明細不重複大數字的口徑，只列另一項與總容量
                let other = if self.show_free_space {
                    detail_row_sized("已使用", Self::format_bytes(vol.used_bytes), 13.0)
                } else {
                    detail_row_sized("可用", Self::format_bytes(vol.free_bytes), 13.0)
                };
                let total = detail_row_sized("總容量", Self::format_bytes(vol.total_bytes), 13.0);
                let info = vec![
                    UiNode::Spacer,
                    // 標籤在數值正上方，兩者緊貼成一組
                    hug_column(
                        0.0,
                        vec![
                            UiNode::caption(self.metric_label(), 13.0, false),
                            hero_value(self.metric_bytes(vol), 56.0),
                        ],
                    ),
                    hug_column(10.0, vec![other, total]),
                    UiNode::Spacer,
                ];
                UiNode::HStack {
                    gap: 20.0,
                    padding: 16.0,
                    children: vec![
                        UiNode::VStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: vec![
                                title_text(drive_heading(vol)),
                                used_ring(),
                                title_text(" "),
                            ],
                        },
                        UiNode::VStack {
                            gap: 14.0,
                            padding: 0.0,
                            children: info,
                        },
                    ],
                }
            }
            // 與其他小工具一致：標題獨佔卡片左上的整寬標題列，其下左圓環、右明細（整組垂直置中）
            WidgetSize::Small2x2 | WidgetSize::Medium4x2 => UiNode::VStack {
                gap: 8.0,
                padding: 16.0,
                children: vec![
                    title_text(drive_heading(vol)),
                    UiNode::HStack {
                        gap: 16.0,
                        padding: 0.0,
                        children: vec![
                            used_ring(),
                            UiNode::VStack {
                                gap: 2.0,
                                padding: 0.0,
                                children: vec![
                                    UiNode::Spacer,
                                    hero_value(self.metric_bytes(vol), 34.0),
                                    UiNode::caption(self.metric_label(), 12.0, false),
                                    UiNode::caption(self.complement_caption(vol), 11.0, true),
                                    UiNode::Spacer,
                                ],
                            },
                        ],
                    },
                ],
            },
        }
    }

    /// 精簡磁碟列：名稱、口徑容量／總量與比例條。
    fn compact_row(&self, vol: &DiskVolumeSnapshot) -> UiNode {
        let value_text = if self.show_free_space {
            self.metric_caption(vol)
        } else {
            format!(
                "{} / {}",
                Self::format_bytes(vol.used_bytes),
                Self::format_bytes(vol.total_bytes)
            )
        };
        UiNode::ProgressBar {
            label: drive_title(vol),
            ratio: Self::used_ratio(vol),
            value_text,
            color: Self::used_color(vol),
        }
    }

    /// 完整磁碟列：名稱 + 已使用百分比、已使用比例條、已使用／可用明細。
    fn rich_row(vol: &DiskVolumeSnapshot) -> UiNode {
        UiNode::VStack {
            gap: 2.0,
            padding: 0.0,
            children: vec![
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        title_text(drive_title(vol)),
                        UiNode::Spacer,
                        UiNode::Text {
                            content: Self::used_pct_text(vol),
                            size: 13.0,
                            weight: 600,
                            color: SemanticColor::Primary,
                            tabular_nums: true,
                            ellipsis: false,
                        },
                    ],
                },
                UiNode::ProgressBar {
                    label: String::new(),
                    ratio: Self::used_ratio(vol),
                    value_text: String::new(),
                    color: Self::used_color(vol),
                },
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::caption(
                            format!("已使用 {}", Self::format_bytes(vol.used_bytes)),
                            11.0,
                            true,
                        ),
                        UiNode::Spacer,
                        UiNode::caption(
                            format!("可用 {}", Self::format_bytes(vol.free_bytes)),
                            11.0,
                            true,
                        ),
                    ],
                },
            ],
        }
    }

    /// 多顆磁碟清單：合計大數字為焦點，每顆磁碟一列。
    fn render_list(&self, size: WidgetSize) -> UiNode {
        let (metric, total, _) = self.totals();
        let total_caption = format!("{} · 共 {}", self.metric_label(), Self::format_bytes(total));
        let count = self.volumes.len();

        match size {
            WidgetSize::Large4x4 => {
                let mut children = vec![title_text("儲存空間")];
                if count <= 3 {
                    children.push(hero_value(metric, 34.0));
                    children.push(UiNode::caption(total_caption, 12.0, true));
                    for vol in &self.volumes {
                        children.push(Self::rich_row(vol));
                    }
                } else {
                    children.push(UiNode::caption(
                        format!("{} {total_caption}", Self::format_bytes(metric)),
                        12.0,
                        true,
                    ));
                    for vol in self.volumes.iter().take(7) {
                        children.push(self.compact_row(vol));
                    }
                }
                UiNode::VStack {
                    gap: if count <= 3 { 8.0 } else { 6.0 },
                    padding: 16.0,
                    children,
                }
            }
            WidgetSize::XLarge6x4 => {
                let rows: Vec<UiNode> = if count <= 4 {
                    self.volumes.iter().map(Self::rich_row).collect()
                } else {
                    self.volumes
                        .iter()
                        .take(8)
                        .map(|v| self.compact_row(v))
                        .collect()
                };
                let free_all: u64 = self.volumes.iter().map(|v| v.free_bytes).sum();
                let used_all: u64 = self.volumes.iter().map(|v| v.used_bytes).sum();
                UiNode::HStack {
                    gap: 20.0,
                    padding: 16.0,
                    children: vec![
                        UiNode::VStack {
                            gap: 4.0,
                            padding: 0.0,
                            children: vec![
                                title_text("儲存空間"),
                                hero_value(metric, 40.0),
                                UiNode::caption(total_caption, 12.0, true),
                                UiNode::Spacer,
                                detail_row("已使用", Self::format_bytes(used_all)),
                                detail_row("可用", Self::format_bytes(free_all)),
                                detail_row("磁碟", format!("{count} 顆")),
                            ],
                        },
                        UiNode::VStack {
                            gap: if count <= 4 { 12.0 } else { 6.0 },
                            padding: 0.0,
                            children: rows,
                        },
                    ],
                }
            }
            WidgetSize::Small2x2 | WidgetSize::Medium4x2 => {
                // 右欄較窄：數值只放百分比（明寫「已使用」，與左側可用容量大數字不混淆），
                // 避免名稱與容量互相擠壓裁切
                let rows: Vec<UiNode> = self
                    .volumes
                    .iter()
                    .take(3)
                    .map(|vol| UiNode::ProgressBar {
                        label: drive_title(vol),
                        ratio: Self::used_ratio(vol),
                        value_text: format!("{USED_LABEL} {}", Self::used_pct_text(vol)),
                        color: Self::used_color(vol),
                    })
                    .collect();
                UiNode::HStack {
                    gap: 16.0,
                    padding: 16.0,
                    children: vec![
                        UiNode::VStack {
                            gap: 2.0,
                            padding: 0.0,
                            children: vec![
                                title_text("儲存空間"),
                                hero_value(metric, 34.0),
                                UiNode::caption(total_caption, 11.0, true),
                            ],
                        },
                        UiNode::VStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: rows,
                        },
                    ],
                }
            }
        }
    }

    /// 圓環格線樣式：每顆磁碟一個圓環。
    fn render_ring_grid(&self, size: WidgetSize) -> UiNode {
        let (cols, max_items) = match size {
            WidgetSize::XLarge6x4 => (3_usize, 6),
            WidgetSize::Large4x4 => (2, 4),
            WidgetSize::Small2x2 | WidgetSize::Medium4x2 => (2, 2),
        };
        let cards: Vec<UiNode> = self
            .volumes
            .iter()
            .take(max_items)
            // 「已使用」已在環內百分比下方，環下只標磁碟名稱
            .map(|vol| Self::ring(vol, drive_title(vol)))
            .collect();
        // 以等高的橫列排圓環（每列至多 `cols` 個），磁碟數較少時圓環自然放大
        let mut rows: Vec<UiNode> = Vec::new();
        let mut iter = cards.into_iter().peekable();
        while iter.peek().is_some() {
            rows.push(UiNode::HStack {
                gap: 10.0,
                padding: 0.0,
                children: iter.by_ref().take(cols).collect(),
            });
        }
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children: rows,
        }
    }
}

deskkit_sdk::export_widget!(StorageWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::{DiskSnapshot, ThemeMode};

    use super::*;

    #[test]
    fn renders_volumes_and_cycles_drives() {
        let mut widget = StorageWidget::default();
        assert!(widget.on_init("").is_ok());

        let gib = 1024_u64 * 1024 * 1024;
        let batch = MaskedTelemetryBatch {
            timestamp_ms: 1_000,
            disk: Some(DiskSnapshot {
                volumes: vec![
                    DiskVolumeSnapshot {
                        mount: "C:\\".to_string(),
                        used_bytes: 380 * gib,
                        total_bytes: 512 * gib,
                        free_bytes: 132 * gib,
                        used_pct: 74.2,
                    },
                    DiskVolumeSnapshot {
                        mount: "D:\\".to_string(),
                        used_bytes: 950 * gib,
                        total_bytes: 1024 * gib,
                        free_bytes: 74 * gib,
                        used_pct: 92.8,
                    },
                ],
            }),
            ..MaskedTelemetryBatch::default()
        };

        assert!(widget.on_telemetry(&batch));
        assert!(!widget.on_telemetry(&batch)); // 數值未變動不重繪
        // 門檻：< 85% 強調色、85–95% 警告、> 95% 危險（91% 不是整圈純紅）
        assert_eq!(StorageWidget::usage_color(96.0), SemanticColor::Danger);
        assert_eq!(StorageWidget::usage_color(95.0), SemanticColor::Warning);
        assert_eq!(StorageWidget::usage_color(92.8), SemanticColor::Warning);
        assert_eq!(StorageWidget::usage_color(85.0), SemanticColor::Warning);
        assert_eq!(StorageWidget::usage_color(82.0), SemanticColor::Accent);
        assert_eq!(StorageWidget::usage_color(50.0), SemanticColor::Accent);
        assert_eq!(format_pair(90 * gib, 99 * gib), "90 / 99 GB");
        assert_eq!(format_pair(90 * gib, 2048 * gib), "90 GB / 2.00 TB");

        assert!(widget.on_action("next_drive"));
        assert!(widget.on_action("toggle_metric"));

        // 切換為「可用」口徑後只改文字；圓環與橫條仍一律畫已使用比例（C: 74%、D: 93%）
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let flat = widget.on_render(&ctx).to_flat_nodes();
            assert!(!flat.is_empty(), "size {size:?} must render nodes");
            for node in &flat {
                match &node.kind {
                    deskkit_sdk::FlatNodeKind::RingGauge { ratio, .. }
                    | deskkit_sdk::FlatNodeKind::ProgressBar { ratio, .. } => {
                        assert!(*ratio > 0.5, "size {size:?} 比例元件應為已使用: {ratio}");
                    }
                    _ => {}
                }
            }
        }

        // 多顆磁碟的大尺寸卡片需逐顆列出
        let large = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        let flat = widget.on_render(&large).to_flat_nodes();
        for mount in ["C:", "D:"] {
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::Text { content, .. } if content.contains(mount)
            )));
        }

        // 大數字拆成「數字 + 小字級次要色單位」
        let wide = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        let wide_flat = widget.on_render(&wide).to_flat_nodes();
        assert!(wide_flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, size, color, .. }
                if content == "GB" && (*size - 18.0).abs() < 0.01
                    && *color == SemanticColor::Secondary
        )));
        assert!(wide_flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, size, .. }
                if content == "206" && (*size - 40.0).abs() < 0.01
        )));
    }

    #[test]
    fn single_volume_ring_always_shows_used_ratio() {
        let gib = 1024_u64 * 1024 * 1024;
        // 單顆磁碟的小卡片：數值必須帶口徑標籤
        let mut single = StorageWidget::default();
        let one = MaskedTelemetryBatch {
            timestamp_ms: 1_000,
            disk: Some(DiskSnapshot {
                volumes: vec![DiskVolumeSnapshot {
                    mount: "C:\\".to_string(),
                    used_bytes: 69 * gib,
                    total_bytes: 100 * gib,
                    free_bytes: 31 * gib,
                    used_pct: 69.0,
                }],
            }),
            ..MaskedTelemetryBatch::default()
        };
        assert!(single.on_telemetry(&one));
        let small = FrameContext::for_size(WidgetSize::Small2x2, ThemeMode::Dark, 1.0);
        // 2×2：「已使用」與其他尺寸一樣寫在環內百分比下方，環下只寫容量（不重複「已使用」）
        assert!(
            single
                .on_render(&small)
                .to_flat_nodes()
                .iter()
                .any(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::RingGauge { label, value_text, .. }
                        if label == "69 / 100 GB" && value_text == "69% 已使用"
                ))
        );
        let tib = gib * 1024;
        let huge = DiskVolumeSnapshot {
            mount: "D:\\".to_string(),
            used_bytes: tib * 31 / 2,
            total_bytes: tib * 16 - gib * 10,
            free_bytes: tib / 2 - gib * 10,
            used_pct: 97.0,
        };
        assert_eq!(single.ring_caption(&huge), "15.50 / 15.99 TB");

        // 切換為「可用」口徑：圓環仍為已使用 69%，環下改寫可用容量與總容量
        assert!(single.on_action("toggle_metric"));
        assert!(
            single
                .on_render(&small)
                .to_flat_nodes()
                .iter()
                .any(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::RingGauge { label, value_text, ratio, .. }
                        if label == "可用 31 GB · 共 100 GB"
                            && value_text == "69% 已使用"
                            && *ratio > 0.68
                ))
        );
        // 放不下總容量時只寫可用容量
        assert!(
            estimated_width("可用 31 GB · 共 100 GB", RING_LABEL_SIZE) <= SMALL_RING_LABEL_WIDTH
        );
        assert!(
            estimated_width("可用 1.85 TB · 共 15.99 TB", RING_LABEL_SIZE) > SMALL_RING_LABEL_WIDTH
        );
        // 較大尺寸：大數字是可用容量；「已使用」一律寫在環內百分比下方，環外沒有重複的標籤
        for size in [
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let flat = single
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            assert!(
                flat.iter().any(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::RingGauge { label, value_text, .. }
                        if label.is_empty() && value_text == "69% 已使用"
                )),
                "{size:?}"
            );
        }
    }

    /// 百分比一律由 `used_bytes / total_bytes` 計算，與卡面的容量文字一致：
    /// 遙測寫 73%，但 144 / 199 GB 實為 72.4%，卡面顯示 72%；總容量為 0 時才退回遙測值。
    #[test]
    fn percent_is_derived_from_the_same_bytes_as_the_captions() {
        let gib = 1024_u64 * 1024 * 1024;
        let vol = |used: u64, total: u64, pct: f32| DiskVolumeSnapshot {
            mount: "C:\\".to_string(),
            used_bytes: used,
            total_bytes: total,
            free_bytes: total.saturating_sub(used),
            used_pct: pct,
        };
        let mismatched = vol(144 * gib, 199 * gib, 73.0);
        assert_eq!(StorageWidget::used_pct_text(&mismatched), "72%");
        assert!((StorageWidget::used_ratio(&mismatched) - 144.0 / 199.0).abs() < 1e-4);
        let unknown = vol(0, 0, 41.0);
        assert_eq!(StorageWidget::used_pct_text(&unknown), "41%");
        // 顏色門檻同樣依位元組計算：遙測 84% 但實為 86% 時為警告色
        let near = vol(86 * gib, 100 * gib, 84.0);
        assert_eq!(StorageWidget::used_color(&near), SemanticColor::Warning);

        let mut widget = StorageWidget::default();
        assert!(widget.on_init("").is_ok());
        assert!(widget.on_telemetry(&MaskedTelemetryBatch {
            timestamp_ms: 1_000,
            disk: Some(DiskSnapshot {
                volumes: vec![mismatched],
            }),
            ..MaskedTelemetryBatch::default()
        }));
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            for style in ["ring_hero", "minimal_cards"] {
                assert!(
                    widget
                        .on_config_changed(&format!("display_style = {style}"))
                        .is_ok()
                );
                let flat = widget
                    .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                    .to_flat_nodes();
                let values: Vec<&str> = flat
                    .iter()
                    .filter_map(|n| match &n.kind {
                        deskkit_sdk::FlatNodeKind::RingGauge { value_text, .. } => {
                            Some(value_text.as_str())
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(values, ["72% 已使用"], "{size:?} {style}");
            }
        }
    }

    #[test]
    fn medium_single_volume_puts_title_in_top_left_row() {
        let gib = 1024_u64 * 1024 * 1024;
        let mut widget = StorageWidget::default();
        assert!(widget.on_init("").is_ok());
        assert!(widget.on_telemetry(&MaskedTelemetryBatch {
            timestamp_ms: 1_000,
            disk: Some(DiskSnapshot {
                volumes: vec![DiskVolumeSnapshot {
                    mount: "C:\\".to_string(),
                    used_bytes: 143 * gib,
                    total_bytes: 199 * gib,
                    free_bytes: 56 * gib,
                    used_pct: 72.0,
                }],
            }),
            ..MaskedTelemetryBatch::default()
        }));
        let flat = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Medium4x2,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        // 根直欄：[標題, 橫列[圓環, 明細直欄]]
        let root_children: Vec<_> = flat.iter().filter(|n| n.parent == Some(0)).collect();
        assert!(matches!(flat[0].kind, deskkit_sdk::FlatNodeKind::VStack));
        assert_eq!(root_children.len(), 2);
        assert!(matches!(
            &root_children[0].kind,
            deskkit_sdk::FlatNodeKind::Text { content, size, weight: 600, .. }
                if content == "本機磁碟 (C:)" && (*size - 13.0).abs() < 0.01
        ));
        let row = root_children[1].id;
        let row_children: Vec<_> = flat.iter().filter(|n| n.parent == Some(row)).collect();
        assert!(matches!(
            row_children.as_slice(),
            [ring, column]
                if matches!(ring.kind, deskkit_sdk::FlatNodeKind::RingGauge { .. })
                    && matches!(column.kind, deskkit_sdk::FlatNodeKind::VStack)
        ));
    }

    #[test]
    fn wide_single_volume_puts_title_top_left_and_skips_duplicate_detail() {
        let gib = 1024_u64 * 1024 * 1024;
        let mut widget = StorageWidget::default();
        assert!(widget.on_init("").is_ok());
        let one = MaskedTelemetryBatch {
            timestamp_ms: 1_000,
            disk: Some(DiskSnapshot {
                volumes: vec![DiskVolumeSnapshot {
                    mount: "C:\\".to_string(),
                    used_bytes: 89 * gib,
                    total_bytes: 99 * gib,
                    free_bytes: 10 * gib,
                    used_pct: 90.0,
                }],
            }),
            ..MaskedTelemetryBatch::default()
        };
        assert!(widget.on_telemetry(&one));
        let wide = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        let flat = widget.on_render(&wide).to_flat_nodes();
        // 標題是左欄（第一個直欄）的第一個子節點，其下為圓環
        let left = flat
            .iter()
            .find(|n| n.parent == Some(0))
            .map(|n| n.id)
            .expect("left column");
        let left_children: Vec<_> = flat.iter().filter(|n| n.parent == Some(left)).collect();
        assert!(matches!(
            &left_children[0].kind,
            deskkit_sdk::FlatNodeKind::Text { content, .. } if content == "本機磁碟 (C:)"
        ));
        assert!(matches!(
            left_children[1].kind,
            deskkit_sdk::FlatNodeKind::RingGauge { .. }
        ));
        // 口徑標籤緊接在大數字之前（標籤在數值上方）
        let texts: Vec<&str> = flat
            .iter()
            .filter_map(|n| match &n.kind {
                deskkit_sdk::FlatNodeKind::Text { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        let label_at = texts.iter().position(|t| *t == widget.metric_label());
        let number_at = texts.iter().position(|t| *t == "89" || *t == "10");
        assert!(label_at.is_some() && label_at < number_at, "{texts:?}");
        // 大數字的口徑名稱只出現一次（不在明細列重複），另一項與總容量各一列
        let count = |text: &str| {
            flat.iter()
                .filter(|n| {
                    matches!(
                        &n.kind,
                        deskkit_sdk::FlatNodeKind::Text { content, .. } if content == text
                    )
                })
                .count()
        };
        let (hero, other) = if widget.show_free_space {
            ("可用", "已使用")
        } else {
            ("已使用", "可用")
        };
        assert_eq!((count(hero), count(other), count("總容量")), (1, 1, 1));
        // 已使用比例只由圓環表達（90% 為警告色），右欄不再有重複的比例條，也沒有摘要行
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::RingGauge { ratio, color, .. }
                if (*ratio - 89.0 / 99.0).abs() < 0.001 && *color == SemanticColor::Warning
        )));
        assert!(
            !flat
                .iter()
                .any(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::ProgressBar { .. }))
        );
        assert!(
            flat.iter().all(|n| !matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::Text { content, .. } if content.contains('·')
            )),
            "{texts:?}"
        );
    }

    /// 卡面上的全部文字內容（斷言空／降級狀態文案用）。
    fn text_contents(widget: &StorageWidget, size: WidgetSize) -> Vec<String> {
        widget
            .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .to_flat_nodes()
            .iter()
            .filter_map(|n| match &n.kind {
                deskkit_sdk::FlatNodeKind::Text { content, .. } => Some(content.clone()),
                _ => None,
            })
            .collect()
    }

    /// 五狀態「載入中」：第一批遙測未到時四個尺寸都是完整版面——標題＋置中的
    /// 「等待資料」說明，不用裸「--」冒充資料。
    #[test]
    fn loading_state_explains_waiting_before_first_telemetry() {
        let widget = StorageWidget::default();
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let texts = text_contents(&widget, size);
            assert!(texts.iter().any(|t| t == "儲存空間"), "{size:?} {texts:?}");
            assert!(texts.iter().any(|t| t == "等待資料"), "{size:?} {texts:?}");
            assert!(
                texts.iter().any(|t| t == "磁碟容量遙測尚未送達"),
                "{size:?} {texts:?}"
            );
            assert!(!texts.iter().any(|t| t == "--"), "{size:?} {texts:?}");
        }
    }

    /// 五狀態「空」：宿主回報空磁碟清單（資料真的到了但沒有磁碟）時，文案換成
    /// 「尚無磁碟資料」並說明原因——與「等待資料」（載入中）是不同狀態；
    /// 第一次收到分段需要重繪，之後同樣的空清單不重繪。
    #[test]
    fn empty_volume_list_explains_no_disks() {
        let mut widget = StorageWidget::default();
        assert!(widget.on_init("").is_ok());
        let empty_batch = || MaskedTelemetryBatch {
            timestamp_ms: 1_000,
            disk: Some(DiskSnapshot {
                volumes: Vec::new(),
            }),
            ..MaskedTelemetryBatch::default()
        };
        // 空狀態文案從「等待資料」換掉 → 需要重繪
        assert!(widget.on_telemetry(&empty_batch()));
        // 同樣的空清單再來一次：內容沒變不重繪
        assert!(!widget.on_telemetry(&empty_batch()));

        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let texts = text_contents(&widget, size);
            assert!(
                texts.iter().any(|t| t == "尚無磁碟資料"),
                "{size:?} {texts:?}"
            );
            assert!(
                texts.iter().any(|t| t == "系統未回報任何本機磁碟"),
                "{size:?} {texts:?}"
            );
            assert!(!texts.iter().any(|t| t == "等待資料"), "{size:?} {texts:?}");
        }
    }

    /// 有資料後正常：載入狀態消失，圓環與磁碟名稱如實出現。
    #[test]
    fn data_after_loading_renders_normally() {
        let gib = 1024_u64 * 1024 * 1024;
        let mut widget = StorageWidget::default();
        assert!(widget.on_init("").is_ok());
        // 載入狀態下先確認是「等待資料」
        assert!(
            text_contents(&widget, WidgetSize::Small2x2)
                .iter()
                .any(|t| t == "等待資料")
        );
        assert!(widget.on_telemetry(&MaskedTelemetryBatch {
            timestamp_ms: 1_000,
            disk: Some(DiskSnapshot {
                volumes: vec![DiskVolumeSnapshot {
                    mount: "C:\\".to_string(),
                    used_bytes: 69 * gib,
                    total_bytes: 100 * gib,
                    free_bytes: 31 * gib,
                    used_pct: 69.0,
                }],
            }),
            ..MaskedTelemetryBatch::default()
        }));
        let texts = text_contents(&widget, WidgetSize::Small2x2);
        assert!(texts.iter().any(|t| t == "本機磁碟 (C:)"), "{texts:?}");
        assert!(!texts.iter().any(|t| t == "等待資料"), "{texts:?}");
        assert!(
            widget
                .on_render(&FrameContext::for_size(
                    WidgetSize::Small2x2,
                    ThemeMode::Dark,
                    1.0
                ))
                .to_flat_nodes()
                .iter()
                .any(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::RingGauge { value_text, .. }
                        if value_text == "69% 已使用"
                ))
        );
    }

    /// 五狀態「錯誤降級」：磁碟分段連續缺席達 [`DEGRADED_MISSING_STREAK`] 次時，
    /// 保留舊資料並標記「無法取得磁碟資料」（警示色）；門檻前與門檻後的重複缺席不重繪，
    /// 跨越門檻與分段恢復（內容沒變、提示消失）各重繪一次。
    #[test]
    fn degraded_notice_after_repeatedly_missing_disk_telemetry() {
        let gib = 1024_u64 * 1024 * 1024;
        let mut widget = StorageWidget::default();
        assert!(widget.on_init("").is_ok());
        assert!(widget.on_telemetry(&MaskedTelemetryBatch {
            timestamp_ms: 1_000,
            disk: Some(DiskSnapshot {
                volumes: vec![DiskVolumeSnapshot {
                    mount: "C:\\".to_string(),
                    used_bytes: 69 * gib,
                    total_bytes: 100 * gib,
                    free_bytes: 31 * gib,
                    used_pct: 69.0,
                }],
            }),
            ..MaskedTelemetryBatch::default()
        }));
        let missing = |at: u64| MaskedTelemetryBatch {
            timestamp_ms: at,
            disk: None,
            ..MaskedTelemetryBatch::default()
        };
        // 門檻前：畫面沒變，不重繪
        assert!(!widget.on_telemetry(&missing(31_000)));
        assert!(!widget.on_telemetry(&missing(61_000)));
        let flat = widget
            .on_render(&FrameContext::for_size(
                WidgetSize::Small2x2,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        assert!(
            !flat.iter().any(|n| matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::Text { content, .. }
                    if content == "無法取得磁碟資料"
            )),
            "門檻前不應出現降級提示"
        );
        // 第 3 次缺席跨越門檻：重繪，舊資料保留＋警示色提示
        //（四個尺寸都套用，同時覆蓋直欄與橫欄版面頂端疊提示兩條路徑）
        assert!(widget.on_telemetry(&missing(91_000)));
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let flat = widget
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            assert!(
                flat.iter().any(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::Text { content, color, .. }
                        if content == "無法取得磁碟資料" && *color == SemanticColor::Warning
                )),
                "{size:?} 降級提示應為警示色"
            );
            assert!(
                flat.iter().any(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::RingGauge { value_text, .. }
                        if value_text == "69% 已使用"
                )),
                "{size:?} 舊資料應保留"
            );
        }
        // 門檻後的重複缺席不重繪
        assert!(!widget.on_telemetry(&missing(121_000)));
        // 分段恢復且內容沒變：提示消失 → 重繪一次
        assert!(widget.on_telemetry(&MaskedTelemetryBatch {
            timestamp_ms: 151_000,
            disk: Some(DiskSnapshot {
                volumes: vec![DiskVolumeSnapshot {
                    mount: "C:\\".to_string(),
                    used_bytes: 69 * gib,
                    total_bytes: 100 * gib,
                    free_bytes: 31 * gib,
                    used_pct: 69.0,
                }],
            }),
            ..MaskedTelemetryBatch::default()
        }));
        let texts = text_contents(&widget, WidgetSize::Small2x2);
        assert!(!texts.iter().any(|t| t == "無法取得磁碟資料"), "{texts:?}");
    }
}
