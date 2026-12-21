//! 官方內建小工具：磁碟儲存空間（對照 `MiniDock` 資源監視器磁碟模組；對應 `BW-03`）。
//!
//! 採 30 秒低頻 `disk.space` 遙測推送；已使用超過 95% 標記 `Danger`、85% 以上標記 `Warning`。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    DiskVolumeSnapshot, FrameContext, MaskedTelemetryBatch, SemanticColor, UiNode, Widget,
    WidgetSize, clean_hardware_name,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum StorageStyle {
    #[default]
    RingHero,
    BarsList,
    MinimalCards,
}

/// 磁碟儲存空間小工具實例狀態。
#[derive(Debug, Default)]
pub struct StorageWidget {
    config_memory: deskkit_sdk::ConfigMemory,
    volumes: Vec<DiskVolumeSnapshot>,
    selected_idx: usize,
    show_free_space: bool,
    style: StorageStyle,
}

/// 可被卡片動作改變的設定鍵：只在設定值與上次收到的不同時才套用（見 `deskkit_sdk::ConfigMemory`），
/// 宿主推送內容沒變的完整設定時，不把卡片上切換過的狀態改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &["show_free", "display_style"];

/// 圓環中央百分比的語意標籤：各尺寸的圓環一律畫已使用比例，以此寫在環內百分比下方一行。
const USED_LABEL: &str = "已使用";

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
        let Some(ref disk) = batch.disk else {
            return false;
        };
        let changed = self.volumes.len() != disk.volumes.len()
            || self
                .volumes
                .iter()
                .zip(&disk.volumes)
                .any(|(a, b)| a.mount != b.mount || (a.used_pct - b.used_pct).abs() >= 0.5);
        if changed {
            self.volumes.clone_from(&disk.volumes);
            if !self.volumes.is_empty() {
                self.selected_idx %= self.volumes.len();
            }
        }
        changed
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
            return UiNode::VStack {
                gap: 8.0,
                padding: 16.0,
                children: vec![
                    title_text("儲存空間"),
                    UiNode::Spacer,
                    UiNode::caption("--", 13.0, true),
                ],
            };
        }

        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => {
                if self.style == StorageStyle::MinimalCards {
                    self.render_ring_grid(ctx.size)
                } else if self.volumes.len() == 1 {
                    // 僅一顆磁碟時清單沒有可列的內容：圓環樣式以圓環 + 明細呈現，
                    // 條列樣式以比例條呈現，兩種樣式對單顆磁碟不再長得一樣
                    if self.style == StorageStyle::BarsList {
                        self.render_single_bars(ctx.size, &self.volumes[0])
                    } else {
                        self.render_single(ctx.size, &self.volumes[0])
                    }
                } else {
                    self.render_list(ctx.size)
                }
            }
        }
    }
}

/// 卡片標題（13 / 600 次要色）。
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

/// 焦點大數字：數字為主色，單位以約 0.45 倍字級、第三層文字色貼在數字右側。
fn hero_value(bytes: u64, size: f32) -> UiNode {
    let formatted = StorageWidget::format_bytes(bytes);
    let (number, unit) = formatted
        .split_once(' ')
        .unwrap_or((formatted.as_str(), ""));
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
            UiNode::metric_unit(unit.to_string(), (size * 0.45).round()),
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

/// 明細列標籤：與數值同字級、降為第三層文字色。
fn detail_label(content: &str, size: f32) -> UiNode {
    UiNode::Text {
        content: content.to_string(),
        size,
        weight: 500,
        color: SemanticColor::Tertiary,
        tabular_nums: false,
        ellipsis: true,
    }
}

/// 指定字級的「標籤 …… 數值」明細列。
fn detail_row_sized(label: &str, value: String, size: f32) -> UiNode {
    UiNode::HStack {
        gap: 8.0,
        padding: 0.0,
        children: vec![
            detail_label(label, size),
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

/// 單顆磁碟卡片的標題（`本機磁碟 C:`，與檔案總管對固定磁碟的稱呼一致；不帶圖示）。
///
/// 遙測只列出本機固定磁碟，因此一律稱「本機磁碟」；連線／驅動程式贅詞由
/// `clean_hardware_name` 清洗。
fn drive_heading(vol: &DiskVolumeSnapshot) -> String {
    clean_hardware_name(&format!("本機磁碟 {}", drive_name(vol)))
}

/// 清單列中的磁碟名稱標籤：第三層文字色、超寬時以省略號截斷。
fn drive_label(vol: &DiskVolumeSnapshot) -> UiNode {
    UiNode::Text {
        content: drive_name(vol),
        size: 11.0,
        weight: 500,
        color: SemanticColor::Tertiary,
        tabular_nums: false,
        ellipsis: true,
    }
}

impl StorageWidget {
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
                // 標題在卡片左上（圓環欄頂端），圓環撐滿其下全部高度；右欄大數字與明細
                // 貼成一組，上下各一個彈性間隔，置中於卡片中線。已使用比例只由左側圓環表達，
                // 不再另畫一條重複的比例條；大數字的口徑不另立標籤（「已使用」已寫在環內
                // 百分比下方），明細只列另一項與總容量
                let other = if self.show_free_space {
                    detail_row_sized("已使用", Self::format_bytes(vol.used_bytes), 13.0)
                } else {
                    detail_row_sized("可用", Self::format_bytes(vol.free_bytes), 13.0)
                };
                let total = detail_row_sized("總容量", Self::format_bytes(vol.total_bytes), 13.0);
                let info = vec![
                    UiNode::Spacer,
                    hero_value(self.metric_bytes(vol), 56.0),
                    hug_column(8.0, vec![other, total]),
                    UiNode::Spacer,
                ];
                UiNode::HStack {
                    gap: 20.0,
                    padding: 16.0,
                    children: vec![
                        UiNode::VStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: vec![title_text(drive_heading(vol)), used_ring()],
                        },
                        UiNode::VStack {
                            gap: 16.0,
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
                                gap: 4.0,
                                padding: 0.0,
                                children: vec![
                                    UiNode::Spacer,
                                    hero_value(self.metric_bytes(vol), 34.0),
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

    /// 單顆磁碟・條列樣式：與圓環樣式明確不同——大數字＋口徑標籤＋細比例條，不畫圓環；
    /// 大尺寸補上互補項與總容量明細。
    fn render_single_bars(&self, size: WidgetSize, vol: &DiskVolumeSnapshot) -> UiNode {
        let hero_size = if size == WidgetSize::Medium4x2 {
            34.0
        } else {
            40.0
        };
        let mut children = vec![
            title_text(drive_heading(vol)),
            hero_value(self.metric_bytes(vol), hero_size),
            UiNode::caption(self.metric_label(), 12.0, true),
            // 細比例條一律畫已使用比例（與圓環樣式同一語意），條右只寫百分比
            UiNode::ProgressBar {
                label: String::new(),
                ratio: Self::used_ratio(vol),
                value_text: Self::used_pct_text(vol),
                color: Self::used_color(vol),
            },
        ];
        if !matches!(size, WidgetSize::Medium4x2) {
            let other = if self.show_free_space {
                detail_row("已使用", Self::format_bytes(vol.used_bytes))
            } else {
                detail_row("可用", Self::format_bytes(vol.free_bytes))
            };
            children.push(other);
            children.push(detail_row("總容量", Self::format_bytes(vol.total_bytes)));
        }
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children,
        }
    }

    /// 精簡磁碟列：第三層名稱標籤＋等寬數值一列，其下細比例條。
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
        UiNode::VStack {
            gap: 4.0,
            padding: 0.0,
            children: vec![
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        drive_label(vol),
                        UiNode::Spacer,
                        UiNode::Text {
                            content: value_text,
                            size: 11.0,
                            weight: 500,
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
            ],
        }
    }

    /// 完整磁碟列：第三層名稱標籤＋已使用百分比、細比例條、第三層已使用／可用明細。
    fn rich_row(vol: &DiskVolumeSnapshot) -> UiNode {
        UiNode::VStack {
            gap: 4.0,
            padding: 0.0,
            children: vec![
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: vec![
                        drive_label(vol),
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
                        UiNode::Text {
                            content: format!("已使用 {}", Self::format_bytes(vol.used_bytes)),
                            size: 11.0,
                            weight: 500,
                            color: SemanticColor::Tertiary,
                            tabular_nums: true,
                            ellipsis: true,
                        },
                        UiNode::Spacer,
                        UiNode::Text {
                            content: format!("可用 {}", Self::format_bytes(vol.free_bytes)),
                            size: 11.0,
                            weight: 500,
                            color: SemanticColor::Tertiary,
                            tabular_nums: true,
                            ellipsis: true,
                        },
                    ],
                },
            ],
        }
    }

    /// 寬版清單：左欄為合計大數字與明細列，右欄每顆磁碟一列。
    ///
    /// 明細列不重複大數字的口徑：與 hero 相同的那一項移除，只留互補項與磁碟數。
    fn render_list_wide(&self, metric: u64, total_caption: String, count: usize) -> UiNode {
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
        let mut details = vec![
            detail_row("已使用", Self::format_bytes(used_all)),
            detail_row("可用", Self::format_bytes(free_all)),
            detail_row("磁碟", format!("{count} 顆")),
        ];
        details.remove(usize::from(self.show_free_space));
        let mut left = vec![
            title_text("儲存空間"),
            hero_value(metric, 40.0),
            UiNode::caption(total_caption, 12.0, true),
            UiNode::Spacer,
        ];
        left.extend(details);
        UiNode::HStack {
            gap: 20.0,
            padding: 16.0,
            children: vec![
                UiNode::VStack {
                    gap: 4.0,
                    padding: 0.0,
                    children: left,
                },
                UiNode::VStack {
                    gap: if count <= 4 { 12.0 } else { 8.0 },
                    padding: 0.0,
                    children: rows,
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
                    gap: 8.0,
                    padding: 16.0,
                    children,
                }
            }
            WidgetSize::XLarge6x4 => self.render_list_wide(metric, total_caption, count),
            WidgetSize::Small2x2 | WidgetSize::Medium4x2 => {
                // 右欄較窄：每列為「第三層名稱標籤＋已使用百分比」一列、其下細比例條
                // （明寫「已使用」，與左側可用容量大數字不混淆），避免名稱與容量互相擠壓裁切
                let rows: Vec<UiNode> = self
                    .volumes
                    .iter()
                    .take(3)
                    .map(|vol| UiNode::VStack {
                        gap: 4.0,
                        padding: 0.0,
                        children: vec![
                            UiNode::HStack {
                                gap: 8.0,
                                padding: 0.0,
                                children: vec![
                                    drive_label(vol),
                                    UiNode::Spacer,
                                    UiNode::Text {
                                        content: format!(
                                            "{USED_LABEL} {}",
                                            Self::used_pct_text(vol)
                                        ),
                                        size: 11.0,
                                        weight: 500,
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
                        ],
                    })
                    .collect();
                UiNode::HStack {
                    gap: 16.0,
                    padding: 16.0,
                    children: vec![
                        UiNode::VStack {
                            gap: 4.0,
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
            .map(|vol| Self::ring(vol, drive_name(vol)))
            .collect();
        // 以等高的橫列排圓環（每列至多 `cols` 個），磁碟數較少時圓環自然放大
        let mut rows: Vec<UiNode> = Vec::new();
        let mut iter = cards.into_iter().peekable();
        while iter.peek().is_some() {
            rows.push(UiNode::HStack {
                gap: 12.0,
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

        // 大數字拆成「數字 + 小字級第三層色單位」
        let wide = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        let wide_flat = widget.on_render(&wide).to_flat_nodes();
        assert!(wide_flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, size, color, .. }
                if content == "GB" && (*size - 18.0).abs() < 0.01
                    && *color == SemanticColor::Tertiary
        )));
        assert!(wide_flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, size, .. }
                if content == "206" && (*size - 40.0).abs() < 0.01
        )));
    }

    /// 單顆磁碟的條列樣式不畫圓環：大數字＋口徑標籤＋細比例條（一律已使用比例），
    /// 與圓環樣式明確不同。
    #[test]
    fn bars_list_single_volume_replaces_ring_with_bar() {
        let gib = 1024_u64 * 1024 * 1024;
        let mut widget = StorageWidget::default();
        assert!(widget.on_init("display_style = bars_list").is_ok());
        assert!(widget.on_telemetry(&MaskedTelemetryBatch {
            timestamp_ms: 1_000,
            disk: Some(DiskSnapshot {
                volumes: vec![DiskVolumeSnapshot {
                    mount: "C:\\".to_string(),
                    used_bytes: 144 * gib,
                    total_bytes: 199 * gib,
                    free_bytes: 55 * gib,
                    used_pct: 72.0,
                }],
            }),
            ..MaskedTelemetryBatch::default()
        }));
        for size in [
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
                    deskkit_sdk::FlatNodeKind::ProgressBar {
                        ratio,
                        value_text,
                        ..
                    } if value_text == "72%" && (*ratio - 144.0 / 199.0).abs() < 1e-4
                )),
                "{size:?}"
            );
            assert!(
                !flat
                    .iter()
                    .any(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::RingGauge { .. })),
                "{size:?}"
            );
        }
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
                if content == "本機磁碟 C:" && (*size - 13.0).abs() < 0.01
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
            deskkit_sdk::FlatNodeKind::Text { content, .. } if content == "本機磁碟 C:"
        ));
        assert!(matches!(
            left_children[1].kind,
            deskkit_sdk::FlatNodeKind::RingGauge { .. }
        ));
        // 大數字的口徑不再另立標籤：「已使用」只寫在環內百分比下方，右欄只有數字與明細
        let texts: Vec<&str> = flat
            .iter()
            .filter_map(|n| match &n.kind {
                deskkit_sdk::FlatNodeKind::Text { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        let number_at = texts.iter().position(|t| *t == "89" || *t == "10");
        assert!(number_at.is_some(), "{texts:?}");
        assert!(!texts.contains(&widget.metric_label()), "{texts:?}");
        // 明細只列與大數字互補的一項與總容量，各一列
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
        assert_eq!((count(hero), count(other), count("總容量")), (0, 1, 1));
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
}
