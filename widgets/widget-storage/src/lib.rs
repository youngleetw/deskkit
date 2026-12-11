//! 官方內建小工具：磁碟儲存空間（對照 `MiniDock` 資源監視器磁碟模組；對應 `BW-03`）。
//!
//! 採 30 秒低頻 `disk.space` 遙測推送；已使用超過 95% 標記 `Danger`、85% 以上標記 `Warning`。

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
                gap: 6.0,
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
                    // 僅一顆磁碟時清單沒有可列的內容，一律以圓環 + 明細呈現
                    self.render_single(ctx.size, &self.volumes[0])
                } else {
                    self.render_list(ctx.size)
                }
            }
        }
    }
}

/// 卡片標題（13 / 600 主文字色）。
fn title_text(content: impl Into<String>) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size: 13.0,
        weight: 600,
        color: SemanticColor::Primary,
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

    /// 已使用比例（`0.0..=1.0`）：圓環與橫條的唯一語意，不隨文字口徑改變。
    fn used_ratio(vol: &DiskVolumeSnapshot) -> f32 {
        (vol.used_pct / 100.0).clamp(0.0, 1.0)
    }

    fn used_pct_text(vol: &DiskVolumeSnapshot) -> String {
        format!("{:.0}%", Self::used_ratio(vol) * 100.0)
    }

    /// 「已使用 93%  ·  可用 7%」：兩個百分比取自同一筆已使用比例，相加恆為 100%。
    fn usage_summary(vol: &DiskVolumeSnapshot) -> String {
        let used = (Self::used_ratio(vol) * 100.0).round();
        format!("已使用 {used:.0}%  ·  可用 {:.0}%", 100.0 - used)
    }

    /// 「9 GB 可用」／「90 GB 已使用」：依目前口徑帶標籤的容量文字。
    fn metric_caption(&self, vol: &DiskVolumeSnapshot) -> String {
        format!(
            "{} {}",
            Self::format_bytes(self.metric_bytes(vol)),
            self.metric_label()
        )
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

    /// 已使用比例圓環（中央為已使用百分比）。
    fn ring(vol: &DiskVolumeSnapshot, label: String) -> UiNode {
        UiNode::RingGauge {
            label,
            ratio: Self::used_ratio(vol),
            value_text: Self::used_pct_text(vol),
            color: Self::usage_color(vol.used_pct),
        }
    }

    fn render_small(&self) -> UiNode {
        let vol = self.selected_volume().unwrap_or(&self.volumes[0]);
        UiNode::VStack {
            // 標題橫跨圓環上方，間距略大於一般列距，圓環頂端才不會貼著標題
            gap: 8.0,
            padding: 16.0,
            children: vec![
                title_text(drive_heading(vol)),
                Self::ring(vol, self.metric_caption(vol)),
            ],
        }
    }

    /// 單顆磁碟：圓環 + 大數字 + 明細列（各尺寸同一組元素，越大越完整）。
    fn render_single(&self, size: WidgetSize, vol: &DiskVolumeSnapshot) -> UiNode {
        let details = vec![
            detail_row("已使用", Self::format_bytes(vol.used_bytes)),
            detail_row("可用", Self::format_bytes(vol.free_bytes)),
            detail_row("總容量", Self::format_bytes(vol.total_bytes)),
        ];
        let ring_column = UiNode::VStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![Self::ring(vol, String::new())],
        };
        match size {
            WidgetSize::Large4x4 => {
                // 圓環下不再附口徑說明：明細列已列出已使用／可用／總容量
                let mut children = vec![
                    title_text(drive_heading(vol)),
                    Self::ring(vol, String::new()),
                ];
                children.extend(details);
                UiNode::VStack {
                    gap: 8.0,
                    padding: 16.0,
                    children,
                }
            }
            WidgetSize::XLarge6x4 => {
                // 標題在卡片左上（圓環欄頂端），圓環下方墊一行與標題等高的空白，
                // 圓環因此落在卡片垂直中線上；右欄「口徑標籤、大數字、明細、已使用比例條與摘要」
                // 貼成一組，上下各一個彈性間隔，同樣置中於卡片中線，右欄不留大塊空白。
                // 明細不重複大數字的口徑，只列另一項與總容量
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
                    // 全寬的已使用比例條（顏色依既有門檻），條下為實際百分比摘要
                    hug_column(
                        2.0,
                        vec![
                            UiNode::ProgressBar {
                                label: String::new(),
                                ratio: Self::used_ratio(vol),
                                value_text: String::new(),
                                color: Self::usage_color(vol.used_pct),
                            },
                            UiNode::caption(Self::usage_summary(vol), 12.0, true),
                        ],
                    ),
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
                                Self::ring(vol, String::new()),
                                title_text(" "),
                            ],
                        },
                        UiNode::VStack {
                            gap: 8.0,
                            padding: 0.0,
                            children: info,
                        },
                    ],
                }
            }
            WidgetSize::Small2x2 | WidgetSize::Medium4x2 => UiNode::HStack {
                gap: 16.0,
                padding: 16.0,
                children: vec![
                    ring_column,
                    UiNode::VStack {
                        gap: 2.0,
                        padding: 0.0,
                        children: vec![
                            title_text(drive_heading(vol)),
                            hero_value(self.metric_bytes(vol), 34.0),
                            UiNode::caption(self.metric_label(), 12.0, false),
                            UiNode::Spacer,
                            UiNode::caption(self.complement_caption(vol), 11.0, true),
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
            color: Self::usage_color(vol.used_pct),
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
                    color: Self::usage_color(vol.used_pct),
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
                // 右欄較窄：數值只放百分比，避免名稱與容量互相擠壓裁切
                let rows: Vec<UiNode> = self
                    .volumes
                    .iter()
                    .take(3)
                    .map(|vol| UiNode::ProgressBar {
                        label: drive_title(vol),
                        ratio: Self::used_ratio(vol),
                        value_text: Self::used_pct_text(vol),
                        color: Self::usage_color(vol.used_pct),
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
        assert!(
            single
                .on_render(&small)
                .to_flat_nodes()
                .iter()
                .any(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::RingGauge { label, value_text, .. }
                        if label == "69 GB 已使用" && value_text == "69%"
                ))
        );

        // 切換為「可用」口徑：圓環仍為已使用 69%，只有文字改為可用容量
        assert!(single.on_action("toggle_metric"));
        assert!(
            single
                .on_render(&small)
                .to_flat_nodes()
                .iter()
                .any(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::RingGauge { label, value_text, ratio, .. }
                        if label == "31 GB 可用" && value_text == "69%" && *ratio > 0.68
                ))
        );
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
        // 右欄底部：一條已使用比例條（90% 為警告色）與實際百分比摘要
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::ProgressBar { label, ratio, color, .. }
                if label.is_empty()
                    && (*ratio - 0.9).abs() < 0.001
                    && *color == SemanticColor::Warning
        )));
        assert_eq!(count("已使用 90%  ·  可用 10%"), 1);
    }
}
