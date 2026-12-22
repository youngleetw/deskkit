//! 儲存空間：各本機磁碟的已使用與可用容量。
//!
//! 圓環與橫條一律畫「已使用」比例；`show_free` 只改變大數字的口徑。

use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_PADDING_DIP, DiskVolumeSnapshot, FONT_BODY_MIN_DIP,
    FONT_CAPTION_MIN_DIP, MaskedTelemetryBatch, SemanticColor, UiNode, WidgetSize, host_kv_get,
    host_kv_set,
};

use crate::shared::{
    SIDE_WIDTH, WIDE_SIDE_WIDTH, big_number, colored, column, detail_row, header, note, row,
    secondary, title,
};

const USED: &str = "已使用";
const FREE: &str = "可用";
/// 磁碟分段連續缺席幾次後標記「無法取得」（宿主約每秒推送一次）。
const DEGRADED_MISSING_STREAK: u32 = 3;
/// 2×2 卡片選定的磁碟（掛載點）在 KV 中的鍵；重新啟動後每個實例仍顯示各自的磁碟。
const SELECTED_DRIVE_KEY: &str = "disk_space_drive";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Style {
    #[default]
    Ring,
    Bars,
    Grid,
}

/// 儲存空間模式的狀態。
#[derive(Debug, Default)]
pub struct DiskSpace {
    volumes: Vec<DiskVolumeSnapshot>,
    /// 2×2 選定磁碟的掛載點；磁碟暫時消失時保留選擇，畫面先顯示第一顆
    selected: Option<String>,
    show_free: bool,
    style: Style,
    /// 收過至少一次磁碟分段：區分「載入中」與「真的沒有磁碟」
    seen: bool,
    missing_streak: u32,
}

/// 容量文字：二進位換算、依 Windows 慣例標示 `GB`／`TB`。
fn format_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    #[allow(clippy::cast_precision_loss)]
    let gib = bytes as f64 / GIB;
    if gib >= 1024.0 {
        format!("{:.2} TB", gib / 1024.0)
    } else {
        format!("{gib:.0} GB")
    }
}

/// 「90 / 99 GB」：兩者單位相同時只標一次。
fn format_pair(part: u64, total: u64) -> String {
    let (part, total) = (format_bytes(part), format_bytes(total));
    match (part.split_once(' '), total.split_once(' ')) {
        (Some((number, unit)), Some((_, total_unit))) if unit == total_unit => {
            format!("{number} / {total}")
        }
        _ => format!("{part} / {total}"),
    }
}

/// 已使用百分比：由卡面顯示的同一組位元組數計算；沒有總容量時才用遙測值。
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn used_pct(vol: &DiskVolumeSnapshot) -> f32 {
    let pct = if vol.total_bytes == 0 {
        vol.used_pct
    } else {
        (vol.used_bytes as f64 / vol.total_bytes as f64 * 100.0) as f32
    };
    pct.clamp(0.0, 100.0)
}

fn used_pct_text(vol: &DiskVolumeSnapshot) -> String {
    format!("{:.0}%", used_pct(vol))
}

fn usage_color(used_pct: f32) -> SemanticColor {
    if used_pct > 95.0 {
        SemanticColor::Danger
    } else if used_pct >= 85.0 {
        SemanticColor::Warning
    } else {
        SemanticColor::Accent
    }
}

fn drive_name(vol: &DiskVolumeSnapshot) -> &str {
    vol.mount.trim_end_matches('\\')
}

/// 單顆磁碟卡片的標題，與檔案總管的稱呼一致（遙測只列出本機固定磁碟）。
fn drive_heading(vol: &DiskVolumeSnapshot) -> String {
    format!("本機磁碟 ({})", drive_name(vol))
}

fn drive_label(vol: &DiskVolumeSnapshot) -> String {
    format!("[drive] {}", drive_name(vol))
}

/// 已使用比例圓環；宿主把「73% 已使用」拆成大字百分比與其下一行小字。
fn ring(vol: &DiskVolumeSnapshot, label: String) -> UiNode {
    UiNode::RingGauge {
        label,
        ratio: used_pct(vol) / 100.0,
        value_text: format!("{} {USED}", used_pct_text(vol)),
        color: usage_color(used_pct(vol)),
    }
}

/// 容量大數字。
fn capacity(bytes: u64, size: f32) -> UiNode {
    let text = format_bytes(bytes);
    let (number, unit) = text.split_once(' ').unwrap_or((text.as_str(), ""));
    big_number(number, unit, size)
}

/// 單行磁碟列。
fn bar(vol: &DiskVolumeSnapshot, value_text: String) -> UiNode {
    UiNode::ProgressBar {
        label: drive_label(vol),
        ratio: used_pct(vol) / 100.0,
        value_text,
        color: usage_color(used_pct(vol)),
    }
}

/// 完整磁碟列：名稱與百分比、比例條、已使用與可用容量。
fn rich_row(vol: &DiskVolumeSnapshot) -> UiNode {
    let children = vec![
        UiNode::ProgressBar {
            label: drive_label(vol),
            ratio: used_pct(vol) / 100.0,
            value_text: used_pct_text(vol),
            color: usage_color(used_pct(vol)),
        },
        header(
            note(format!("{USED} {}", format_bytes(vol.used_bytes))),
            Some(note(format!("{FREE} {}", format_bytes(vol.free_bytes)))),
        ),
    ];
    column(4.0, children)
}

fn card(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: CARD_PADDING_DIP,
        children,
    }
}

impl DiskSpace {
    /// 讀回 2×2 卡片上次選定的磁碟。
    pub fn restore(&mut self) {
        self.selected = host_kv_get(SELECTED_DRIVE_KEY).filter(|mount| !mount.is_empty());
    }

    /// 套用一個設定值。
    pub fn configure(&mut self, key: &str, value: &str) {
        match key {
            "show_free" => self.show_free = matches!(value, "true" | "1"),
            "disk_space_display_style" => {
                self.style = match value {
                    "bars_list" => Style::Bars,
                    "minimal_cards" => Style::Grid,
                    _ => Style::Ring,
                };
            }
            _ => {}
        }
    }

    /// 接收磁碟容量；只有卡面文字會改變時才需要重繪。
    pub fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let was_degraded = self.is_degraded();
        let Some(disk) = &batch.disk else {
            self.missing_streak = self.missing_streak.saturating_add(1);
            return was_degraded != self.is_degraded();
        };
        self.missing_streak = 0;
        let first = !std::mem::replace(&mut self.seen, true);
        let shown = |v: &DiskVolumeSnapshot| {
            (
                v.mount.clone(),
                [v.used_bytes, v.free_bytes, v.total_bytes].map(format_bytes),
                used_pct_text(v),
            )
        };
        let changed = self.volumes.len() != disk.volumes.len()
            || self
                .volumes
                .iter()
                .zip(&disk.volumes)
                .any(|(a, b)| shown(a) != shown(b));
        if changed {
            self.volumes.clone_from(&disk.volumes);
        }
        changed || first || was_degraded
    }

    /// 處理卡片動作。
    pub fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "next_drive" => {
                if self.volumes.len() < 2 {
                    return false;
                }
                let next = (self.selected_index() + 1) % self.volumes.len();
                let mount = self.volumes[next].mount.clone();
                // 寫入失敗只影響下次啟動的預設磁碟，本次切換照常生效
                let _ = host_kv_set(SELECTED_DRIVE_KEY, &mount);
                self.selected = Some(mount);
                true
            }
            "toggle_metric" => {
                self.show_free = !self.show_free;
                true
            }
            "cycle_disk_space_style" => {
                self.style = match self.style {
                    Style::Ring => Style::Bars,
                    Style::Bars => Style::Grid,
                    Style::Grid => Style::Ring,
                };
                true
            }
            _ => false,
        }
    }

    fn is_degraded(&self) -> bool {
        !self.volumes.is_empty() && self.missing_streak >= DEGRADED_MISSING_STREAK
    }

    fn selected_index(&self) -> usize {
        self.selected
            .as_ref()
            .and_then(|mount| self.volumes.iter().position(|v| v.mount == *mount))
            .unwrap_or(0)
    }

    const fn metric_label(&self) -> &'static str {
        if self.show_free { FREE } else { USED }
    }

    const fn metric(&self, vol: &DiskVolumeSnapshot) -> u64 {
        if self.show_free {
            vol.free_bytes
        } else {
            vol.used_bytes
        }
    }

    /// 大數字以外的另一個口徑。
    const fn other_metric(&self, vol: &DiskVolumeSnapshot) -> (&'static str, u64) {
        if self.show_free {
            (USED, vol.used_bytes)
        } else {
            (FREE, vol.free_bytes)
        }
    }

    /// 依尺寸與風格產生版面。
    pub fn render(&self, size: WidgetSize) -> UiNode {
        let Some(selected) = self.volumes.get(self.selected_index()) else {
            return self.render_empty();
        };
        match (size, self.style) {
            (WidgetSize::Small2x2, _) => self.render_small(selected),
            (_, Style::Grid) => self.render_grid(size),
            (_, Style::Ring) if self.volumes.len() == 1 => self.render_single(size, selected),
            _ => self.render_list(size),
        }
    }

    fn render_empty(&self) -> UiNode {
        let (headline, detail) = if self.seen {
            ("尚無磁碟資料", "未找到本機磁碟")
        } else {
            ("等待資料", "正在讀取磁碟容量")
        };
        let centered = |node| row(0.0, vec![UiNode::Spacer, node, UiNode::Spacer]);
        card(
            4.0,
            vec![
                title("儲存空間"),
                UiNode::Spacer,
                centered(secondary(headline)),
                centered(note(detail)),
                UiNode::Spacer,
            ],
        )
    }

    /// 標題列。磁碟分段持續缺席時保留舊資料，並在右側提示，不讓使用者把舊數字當成現況；
    /// 其餘情況在右側標明放不下的磁碟數。
    fn heading(&self, text: &str, hidden: usize) -> UiNode {
        let trailing = if self.is_degraded() {
            Some(colored(
                "無法取得資料",
                FONT_CAPTION_MIN_DIP,
                SemanticColor::Warning,
            ))
        } else {
            (hidden > 0).then(|| note(format!("另有 {hidden} 顆磁碟")))
        };
        header(title(text), trailing)
    }

    fn render_small(&self, vol: &DiskVolumeSnapshot) -> UiNode {
        // 2×2 放不下完整標題與提示，提示出現時只留磁碟代號
        let heading = if self.is_degraded() {
            drive_name(vol).to_string()
        } else {
            drive_heading(vol)
        };
        card(
            CARD_GAP_COMPACT_DIP,
            vec![
                self.heading(&heading, 0),
                ring(vol, self.capacity_text(vol)),
            ],
        )
    }

    /// 依口徑顯示的容量：「可用 340 GB」或「612 / 952 GB」。
    fn capacity_text(&self, vol: &DiskVolumeSnapshot) -> String {
        if self.show_free {
            format!("{FREE} {}", format_bytes(vol.free_bytes))
        } else {
            format_pair(vol.used_bytes, vol.total_bytes)
        }
    }

    /// 全部磁碟的合計。
    fn all_disks(&self) -> DiskVolumeSnapshot {
        let sum = |f: fn(&DiskVolumeSnapshot) -> u64| {
            self.volumes
                .iter()
                .fold(0_u64, |acc, v| acc.saturating_add(f(v)))
        };
        DiskVolumeSnapshot {
            mount: String::new(),
            used_bytes: sum(|v| v.used_bytes),
            total_bytes: sum(|v| v.total_bytes),
            free_bytes: sum(|v| v.free_bytes),
            used_pct: 0.0,
        }
    }

    fn render_single(&self, size: WidgetSize, vol: &DiskVolumeSnapshot) -> UiNode {
        let mut children = vec![self.heading(&drive_heading(vol), 0)];
        match size {
            WidgetSize::Large4x4 => {
                children.push(ring(vol, String::new()));
                children.extend([
                    detail_row(USED, format_bytes(vol.used_bytes)),
                    detail_row(FREE, format_bytes(vol.free_bytes)),
                    detail_row("總容量", format_bytes(vol.total_bytes)),
                ]);
            }
            WidgetSize::XLarge6x4 => {
                let mut info = vec![
                    UiNode::Spacer,
                    colored(
                        self.metric_label(),
                        FONT_BODY_MIN_DIP,
                        SemanticColor::Secondary,
                    ),
                    capacity(self.metric(vol), 52.0),
                    UiNode::divider(),
                ];
                // 大數字已呈現的口徑不在明細重複
                let (label, bytes) = self.other_metric(vol);
                info.push(detail_row(label, format_bytes(bytes)));
                info.push(detail_row("總容量", format_bytes(vol.total_bytes)));
                info.push(UiNode::Spacer);
                children.push(
                    row(
                        24.0,
                        vec![
                            column(0.0, vec![ring(vol, String::new())]).with_flex_share(1.0),
                            column(CARD_GAP_COMPACT_DIP, info).with_flex_share(1.0),
                        ],
                    )
                    .with_flex_share(1.0),
                );
            }
            WidgetSize::Small2x2 | WidgetSize::Medium4x2 => {
                let other = if self.show_free {
                    format!("{USED} {}", format_pair(vol.used_bytes, vol.total_bytes))
                } else {
                    format!("{FREE} {}", format_pair(vol.free_bytes, vol.total_bytes))
                };
                children.push(
                    row(
                        16.0,
                        vec![
                            column(0.0, vec![ring(vol, String::new())]).with_width(112.0),
                            column(
                                2.0,
                                vec![
                                    UiNode::Spacer,
                                    secondary(self.metric_label()),
                                    capacity(self.metric(vol), 34.0),
                                    note(other),
                                    UiNode::Spacer,
                                ],
                            )
                            .with_flex_share(1.0),
                        ],
                    )
                    .with_flex_share(1.0),
                );
            }
        }
        card(CARD_GAP_COMPACT_DIP, children)
    }

    /// 多顆磁碟：合計（圓環或大數字）+ 每顆一列；放不下的磁碟以「另有 n 顆」標明。
    fn render_list(&self, size: WidgetSize) -> UiNode {
        let all = self.all_disks();
        let use_ring = self.style == Style::Ring;
        let count = self.volumes.len();
        // 放得下時每顆顯示完整容量，磁碟較多時改為單行列
        let (rich, compact) = match size {
            WidgetSize::XLarge6x4 => (4, 7),
            WidgetSize::Large4x4 if use_ring => (2, 4),
            WidgetSize::Large4x4 => (3, 5),
            WidgetSize::Small2x2 | WidgetSize::Medium4x2 => (0, 3),
        };
        let rows: Vec<UiNode> = if count <= rich {
            self.volumes.iter().map(rich_row).collect()
        } else {
            self.volumes
                .iter()
                .take(compact)
                .map(|v| {
                    let value = if size == WidgetSize::Medium4x2 {
                        format!("{USED} {}", used_pct_text(v))
                    } else {
                        self.capacity_text(v)
                    };
                    bar(v, value)
                })
                .collect()
        };
        // 列距略大於列內間距，每顆磁碟自成一組
        let rows = column(
            if count <= rich {
                12.0
            } else {
                CARD_GAP_COMPACT_DIP
            },
            rows,
        );
        let hidden = count.saturating_sub(compact.max(rich));
        let heading = self.heading("儲存空間", hidden);
        let total_ring = || ring(&all, self.capacity_text(&all));

        if size == WidgetSize::Large4x4 {
            let mut children = vec![heading];
            if use_ring {
                children.push(total_ring());
            } else {
                children.push(capacity(self.metric(&all), 36.0));
                children.push(secondary(self.summary(&all)));
                children.push(UiNode::Spacer);
            }
            children.push(rows);
            if !use_ring {
                children.push(UiNode::Spacer);
            }
            return card(CARD_GAP_COMPACT_DIP, children);
        }

        let wide = size == WidgetSize::XLarge6x4;
        let totals = if use_ring {
            vec![total_ring()]
        } else if wide {
            let (label, bytes) = self.other_metric(&all);
            vec![
                UiNode::Spacer,
                secondary(self.metric_label()),
                capacity(self.metric(&all), 40.0),
                UiNode::divider(),
                detail_row(label, format_bytes(bytes)),
                detail_row("總容量", format_bytes(all.total_bytes)),
                detail_row("磁碟", format!("{count} 顆")),
                UiNode::Spacer,
            ]
        } else {
            vec![
                UiNode::Spacer,
                capacity(self.metric(&all), 34.0),
                note(self.summary(&all)),
                UiNode::Spacer,
            ]
        };
        let (width, gap, totals_gap) = if wide {
            (WIDE_SIDE_WIDTH, 24.0, CARD_GAP_COMPACT_DIP)
        } else {
            (SIDE_WIDTH, 16.0, 2.0)
        };
        let body = row(
            gap,
            vec![
                column(totals_gap, totals).with_width(width),
                column(0.0, vec![UiNode::Spacer, rows, UiNode::Spacer]).with_flex_share(1.0),
            ],
        );
        card(4.0, vec![heading, body.with_flex_share(1.0)])
    }

    /// 合計大數字的說明「已使用 · 共 2.75 TB」。
    fn summary(&self, all: &DiskVolumeSnapshot) -> String {
        format!(
            "{} · 共 {}",
            self.metric_label(),
            format_bytes(all.total_bytes)
        )
    }

    /// 每顆磁碟一個圓環。
    fn render_grid(&self, size: WidgetSize) -> UiNode {
        let (cols, max) = match size {
            WidgetSize::XLarge6x4 => (3, 6),
            WidgetSize::Large4x4 => (2, 4),
            WidgetSize::Small2x2 | WidgetSize::Medium4x2 => (3, 3),
        };
        let shown: Vec<&DiskVolumeSnapshot> = self.volumes.iter().take(max).collect();
        let hidden = self.volumes.len() - shown.len();
        let mut children = vec![self.heading("儲存空間", hidden)];
        // 磁碟數少於欄數時仍等分整列，圓環置中於各自的欄位
        for chunk in shown.chunks(cols) {
            children.push(
                row(
                    12.0,
                    chunk
                        .iter()
                        .map(|vol| {
                            column(0.0, vec![ring(vol, drive_label(vol))]).with_flex_share(1.0)
                        })
                        .collect(),
                )
                .with_flex_share(1.0),
            );
        }
        card(CARD_GAP_COMPACT_DIP, children)
    }
}

#[cfg(test)]
mod tests {
    use deskkit_sdk::DiskSnapshot;

    use super::*;
    use crate::test_support::{SIZES, bars, rings, texts};

    const GIB: u64 = 1024 * 1024 * 1024;

    fn vol(mount: &str, used: u64, total: u64) -> DiskVolumeSnapshot {
        DiskVolumeSnapshot {
            mount: mount.to_string(),
            used_bytes: used * GIB,
            total_bytes: total * GIB,
            free_bytes: (total - used) * GIB,
            used_pct: 1.0,
        }
    }

    fn batch(volumes: Vec<DiskVolumeSnapshot>) -> MaskedTelemetryBatch {
        MaskedTelemetryBatch {
            disk: Some(DiskSnapshot { volumes }),
            ..MaskedTelemetryBatch::default()
        }
    }

    fn many(n: u64) -> Vec<DiskVolumeSnapshot> {
        ('C'..)
            .zip(0..n)
            .map(|(letter, i)| vol(&format!("{letter}:\\"), 100 + i, 200))
            .collect()
    }

    #[test]
    fn formats_capacity_like_windows() {
        assert_eq!(format_bytes(90 * GIB), "90 GB");
        assert_eq!(format_bytes(1_536 * GIB), "1.50 TB");
        assert_eq!(format_pair(90 * GIB, 99 * GIB), "90 / 99 GB");
        assert_eq!(format_pair(90 * GIB, 1_536 * GIB), "90 GB / 1.50 TB");
    }

    #[test]
    fn ring_always_shows_the_used_ratio_from_the_displayed_bytes() {
        let mut mode = DiskSpace::default();
        assert!(mode.on_telemetry(&batch(vec![vol("C:\\", 142, 200)])));
        for free in ["false", "true"] {
            mode.configure("show_free", free);
            for size in SIZES {
                let list = rings(&mode.render(size));
                assert_eq!(list.len(), 1, "{size:?}");
                assert_eq!(list[0].1, "71% 已使用", "{size:?}");
            }
        }
        assert!(texts(&mode.render(WidgetSize::Medium4x2)).contains(&"58".to_string()));
    }

    #[test]
    fn next_drive_follows_the_mount_point_not_the_position() {
        let mut mode = DiskSpace::default();
        mode.on_telemetry(&batch(vec![vol("C:\\", 1, 10), vol("D:\\", 2, 10)]));
        assert!(mode.on_action("next_drive"));
        let heading = |mode: &DiskSpace| texts(&mode.render(WidgetSize::Small2x2))[0].clone();
        assert_eq!(heading(&mode), "本機磁碟 (D:)");
        // 前面插入新磁碟時仍停在 D:
        mode.on_telemetry(&batch(vec![
            vol("B:\\", 1, 10),
            vol("C:\\", 1, 10),
            vol("D:\\", 2, 10),
        ]));
        assert_eq!(heading(&mode), "本機磁碟 (D:)");
        // D: 消失時先顯示第一顆，回來後恢復
        mode.on_telemetry(&batch(vec![vol("C:\\", 1, 10)]));
        assert_eq!(heading(&mode), "本機磁碟 (C:)");
        assert!(!mode.on_action("next_drive"));
        mode.on_telemetry(&batch(vec![vol("C:\\", 1, 10), vol("D:\\", 2, 10)]));
        assert_eq!(heading(&mode), "本機磁碟 (D:)");
    }

    #[test]
    fn hidden_disks_are_always_announced() {
        let mut mode = DiskSpace::default();
        mode.on_telemetry(&batch(many(12)));
        for style in ["ring_hero", "bars_list", "minimal_cards"] {
            mode.configure("disk_space_display_style", style);
            for size in &SIZES[1..] {
                let node = mode.render(*size);
                let rows = bars(&node).len();
                let shown = if rows > 0 { rows } else { rings(&node).len() };
                assert!(shown > 0 && shown < 12);
                assert!(
                    texts(&node).contains(&format!("另有 {} 顆磁碟", 12 - shown)),
                    "{style} {size:?}"
                );
            }
        }
    }

    #[test]
    fn loading_empty_and_degraded_states_are_distinct() {
        let mut mode = DiskSpace::default();
        assert!(texts(&mode.render(WidgetSize::Small2x2)).contains(&"等待資料".to_string()));
        assert!(mode.on_telemetry(&batch(Vec::new())));
        assert!(texts(&mode.render(WidgetSize::Small2x2)).contains(&"尚無磁碟資料".to_string()));

        mode.on_telemetry(&batch(vec![vol("C:\\", 141, 200)]));
        let missing = MaskedTelemetryBatch::default();
        assert!(!mode.on_telemetry(&missing));
        assert!(!mode.on_telemetry(&missing));
        assert!(mode.on_telemetry(&missing));
        for size in SIZES {
            let texts = texts(&mode.render(size));
            assert!(texts.contains(&"無法取得資料".to_string()), "{size:?}");
        }
        // 恢復後提示消失
        assert!(mode.on_telemetry(&batch(vec![vol("C:\\", 141, 200)])));
        assert!(!mode.is_degraded());
    }

    #[test]
    fn redraws_only_when_visible_text_changes() {
        let mut mode = DiskSpace::default();
        assert!(mode.on_telemetry(&batch(vec![vol("C:\\", 141, 200)])));
        let mut same = vol("C:\\", 141, 200);
        same.used_bytes += 1;
        assert!(!mode.on_telemetry(&batch(vec![same])));
        assert!(mode.on_telemetry(&batch(vec![vol("C:\\", 142, 200)])));
    }

    #[test]
    fn warning_colours_follow_usage() {
        assert_eq!(usage_color(84.9), SemanticColor::Accent);
        assert_eq!(usage_color(85.0), SemanticColor::Warning);
        assert_eq!(usage_color(95.1), SemanticColor::Danger);
    }
}
