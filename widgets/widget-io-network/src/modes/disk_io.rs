//! 磁碟活動：即時讀取／寫入速率，以及實體磁碟的活動時間比例。
//!
//! 活動時間是磁碟忙碌的時間比例，不是容量使用率，因此一律寫明「活動時間」。

use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_PADDING_DIP, DataWait, DiskIoDevice, FONT_SECONDARY_MIN_DIP,
    PerformanceBatch, SemanticColor, UiNode, WidgetSize, known_pct,
};

use crate::shared::{
    FlowHistory, READ, Rate, SIDE_WIDTH, WIDE_SIDE_WIDTH, WRITE, colored, column, flow_hero,
    flow_line, flow_pair, header, note, peak_note, row, secondary, side_and_main, title,
};

/// 進度條的最小可見比例：1–5% 的活動仍畫成一小段橫條，而不是一個圓點。
const MIN_VISIBLE_RATIO: f32 = 0.06;
const ACTIVE_TIME: &str = "活動時間";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Style {
    #[default]
    Trend,
    Ring,
}

/// 活動時間文字；系統沒有回報時為「--」。
fn activity_text(pct: f32) -> String {
    known_pct(pct).map_or_else(|| "--".to_string(), |pct| format!("{pct:.0}%"))
}

/// 卡面上會隨批次改變的數值（速率、依忙碌程度排序的磁碟與整數百分比）。
#[derive(Debug, Default, PartialEq, Eq)]
struct Shown {
    rates: Option<(Rate, Rate)>,
    devices: Vec<(String, String)>,
}

/// 磁碟活動模式的狀態。
#[derive(Debug)]
pub struct DiskIo {
    style: Style,
    devices: Vec<DiskIoDevice>,
    has_data: bool,
    wait: DataWait,
    /// 切換模式前的最後一筆資料：宿主重新採集前可能先送來同一筆，不當成現況
    left_behind: Vec<DiskIoDevice>,
    /// 卡面目前的數值；每次收到批次只計算一次，內容改變才重繪
    shown: Shown,
    history: FlowHistory,
    high_activity_threshold: f32,
}

impl Default for DiskIo {
    fn default() -> Self {
        Self {
            style: Style::default(),
            devices: Vec::new(),
            has_data: false,
            wait: DataWait::default(),
            left_behind: Vec::new(),
            shown: Shown::default(),
            history: FlowHistory::default(),
            high_activity_threshold: 80.0,
        }
    }
}

/// PDH 實體磁碟名稱轉為顯示名稱：`"0 C: D:"` → `"C: D:"`，沒有代號時為 `"磁碟 0"`；
/// 三個以上的代號只列第一個與其餘數量，避免把卡片撐滿。
fn display_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let Some((_, letters)) = trimmed
        .split_once(' ')
        .filter(|(_, letters)| !letters.trim().is_empty())
    else {
        return format!("磁碟 {trimmed}");
    };
    let letters: Vec<&str> = letters.split_whitespace().collect();
    if letters.len() > 2 {
        format!("{} +{}", letters[0], letters.len() - 1)
    } else {
        letters.join(" ")
    }
}

impl DiskIo {
    /// 套用一個設定值。
    pub fn configure(&mut self, key: &str, value: &str) {
        match key {
            "high_activity_threshold" => {
                if let Ok(parsed) = value.parse::<f32>() {
                    self.high_activity_threshold = parsed.clamp(50.0, 99.0);
                }
            }
            "disk_io_display_style" => {
                self.style = if value == "ring" {
                    Style::Ring
                } else {
                    Style::Trend
                };
            }
            _ => {}
        }
    }

    /// 切換到這個模式：清空即時資料，等待宿主重新採集。
    pub fn reset_live(&mut self) {
        self.left_behind = std::mem::take(&mut self.devices);
        self.has_data = false;
        self.wait.restart();
        self.shown = Shown::default();
        self.history.clear();
    }

    /// 每批遙測推進等待的計時；「更新中…」換成「無資料」時回傳 `true`。
    pub fn tick(&mut self, timestamp_ms: u64) -> bool {
        self.wait.observe(timestamp_ms, self.has_data)
    }

    /// 接收磁碟活動快照；卡面數值或走勢改變時回傳 `true`。
    pub fn on_performance(&mut self, batch: &PerformanceBatch, timestamp_ms: u64) -> bool {
        let Some(snapshot) = &batch.disk_io else {
            return false;
        };
        let left_behind = std::mem::take(&mut self.left_behind);
        let busy = |d: &DiskIoDevice| d.read_bytes_per_sec > 0 || d.write_bytes_per_sec > 0;
        if left_behind == snapshot.devices && left_behind.iter().any(busy) {
            return false;
        }
        let first = !std::mem::replace(&mut self.has_data, true);
        if self.devices != snapshot.devices {
            self.devices.clone_from(&snapshot.devices);
        }
        let chart_moved = if self.devices.is_empty() {
            self.history.clear();
            false
        } else {
            self.history
                .record(timestamp_ms, self.total_read(), self.total_write())
        };
        let shown = Shown {
            rates: Some((self.read(), self.write())),
            devices: self
                .ranked()
                .iter()
                .map(|d| (d.name.clone(), activity_text(d.active_pct)))
                .collect(),
        };
        let changed = self.shown != shown;
        self.shown = shown;
        first || changed || chart_moved
    }

    fn total_read(&self) -> u64 {
        self.devices
            .iter()
            .fold(0, |acc, d| acc.saturating_add(d.read_bytes_per_sec))
    }

    fn total_write(&self) -> u64 {
        self.devices
            .iter()
            .fold(0, |acc, d| acc.saturating_add(d.write_bytes_per_sec))
    }

    fn rate(&self, bytes_per_sec: u64) -> Rate {
        // 尚未收到資料，或系統沒有實體磁碟：都不以 0 冒充
        if self.devices.is_empty() {
            Rate::none()
        } else {
            Rate::bytes(bytes_per_sec)
        }
    }

    fn read(&self) -> Rate {
        self.rate(self.total_read())
    }

    fn write(&self) -> Rate {
        self.rate(self.total_write())
    }

    /// 依活動時間由高至低排序的磁碟。
    fn ranked(&self) -> Vec<&DiskIoDevice> {
        let mut ranked: Vec<&DiskIoDevice> = self.devices.iter().collect();
        ranked.sort_by(|a, b| b.active_pct.total_cmp(&a.active_pct));
        ranked
    }

    /// 沒有磁碟可顯示時的說明：等待第一筆資料，或系統回報沒有實體磁碟。
    const fn empty_label(&self) -> &'static str {
        if self.has_data {
            "沒有實體磁碟"
        } else {
            self.wait.label()
        }
    }

    /// 依卡面顯示的整數百分比判斷，顏色與數字不會互相矛盾。
    fn activity_color(&self, pct: f32) -> SemanticColor {
        let pct = pct.round();
        if pct >= self.high_activity_threshold {
            SemanticColor::Danger
        } else if pct >= (self.high_activity_threshold - 20.0).max(40.0) {
            SemanticColor::Warning
        } else {
            SemanticColor::Accent
        }
    }

    /// 最忙碌磁碟的說明「C: 活動時間 37%」；偏高時才上警示色。
    fn activity_line(&self) -> UiNode {
        let Some(busiest) = self.ranked().first().copied() else {
            return note(self.empty_label());
        };
        colored(
            format!(
                "{} {ACTIVE_TIME} {}",
                display_name(&busiest.name),
                activity_text(busiest.active_pct)
            ),
            FONT_SECONDARY_MIN_DIP,
            match self.activity_color(busiest.active_pct) {
                SemanticColor::Accent => SemanticColor::Tertiary,
                alert => alert,
            },
        )
    }

    /// 最忙碌磁碟的活動時間圓環。
    fn ring(&self) -> UiNode {
        let (pct, value_text, label) = self.ranked().first().map_or_else(
            || (0.0, String::new(), self.empty_label().to_string()),
            |d| {
                (
                    d.active_pct,
                    activity_text(d.active_pct),
                    format!("{} {ACTIVE_TIME}", display_name(&d.name)),
                )
            },
        );
        UiNode::RingGauge {
            label,
            ratio: (pct / 100.0).clamp(0.0, 1.0),
            value_text,
            color: self.activity_color(pct),
        }
    }

    /// 走勢圖依峰值縮放，以「峰值」標出圖頂代表的速率。
    fn peak(&self) -> Option<UiNode> {
        self.history
            .peak()
            .map(|peak| peak_note(&Rate::bytes(peak), self.history.window_secs()))
    }

    /// 逐磁碟活動時間（標題 + 每顆一條）；`skip` 略過已由圓環呈現的磁碟。
    fn device_bars(&self, skip: usize, max: usize) -> Vec<UiNode> {
        let bars: Vec<UiNode> = self
            .ranked()
            .into_iter()
            .skip(skip)
            .take(max)
            .map(|dev| UiNode::ProgressBar {
                label: format!("[drive] {}", display_name(&dev.name)),
                ratio: if dev.active_pct < 0.5 {
                    0.0
                } else {
                    (dev.active_pct / 100.0).clamp(MIN_VISIBLE_RATIO, 1.0)
                },
                value_text: activity_text(dev.active_pct),
                color: self.activity_color(dev.active_pct),
            })
            .collect();
        if bars.is_empty() {
            return if self.devices.is_empty() && skip == 0 {
                vec![note(self.empty_label())]
            } else {
                bars
            };
        }
        let heading = if skip == 0 {
            ACTIVE_TIME
        } else {
            "其他磁碟活動時間"
        };
        std::iter::once(secondary(heading)).chain(bars).collect()
    }

    fn render_small(&self, heading: UiNode) -> UiNode {
        let mut children = vec![heading];
        if self.style == Style::Ring {
            children.push(self.ring());
        } else {
            children.extend(flow_hero(READ, &self.read(), 28.0));
            children.push(flow_line(WRITE, &self.write()));
            children.push(UiNode::Spacer);
            children.push(self.activity_line());
        }
        UiNode::VStack {
            gap: 3.0,
            padding: CARD_PADDING_DIP,
            children,
        }
    }

    /// 依尺寸產生版面。
    pub fn render(&self, size: WidgetSize) -> UiNode {
        self.history.begin_frame(size);
        let ring = self.style == Style::Ring;
        let heading = title("磁碟活動");
        if size == WidgetSize::Small2x2 {
            return self.render_small(heading);
        }
        let mut children = vec![header(heading, self.peak())];
        match (size, ring) {
            (WidgetSize::Large4x4, false) => {
                children.push(flow_pair(
                    &[(READ, self.read()), (WRITE, self.write())],
                    36.0,
                ));
                children.push(self.history.chart());
                children.extend(self.device_bars(0, 3));
            }
            (WidgetSize::Large4x4, true) => {
                let mut rates = vec![UiNode::Spacer];
                rates.extend(flow_hero(READ, &self.read(), 30.0));
                rates.extend(flow_hero(WRITE, &self.write(), 30.0));
                rates.push(UiNode::Spacer);
                children.push(
                    row(
                        16.0,
                        vec![
                            column(0.0, vec![self.ring()]).with_flex_share(1.0),
                            column(2.0, rates).with_flex_share(1.0),
                        ],
                    )
                    .with_flex_share(1.0),
                );
                children.push(self.history.chart());
                children.extend(self.device_bars(1, 2));
            }
            (WidgetSize::XLarge6x4, false) => {
                let mut stats = flow_hero(READ, &self.read(), 40.0);
                stats.extend(flow_hero(WRITE, &self.write(), 40.0));
                stats.push(UiNode::Spacer);
                let bars = self.device_bars(0, 3);
                if !bars.is_empty() {
                    stats.push(column(6.0, bars));
                }
                children.push(side_and_main(
                    WIDE_SIDE_WIDTH,
                    20.0,
                    stats,
                    vec![self.history.chart()],
                ));
            }
            (WidgetSize::XLarge6x4, true) => {
                let stats = vec![self.ring()];
                let mut main = vec![
                    flow_pair(&[(READ, self.read()), (WRITE, self.write())], 36.0),
                    self.history.chart(),
                ];
                main.extend(self.device_bars(1, 3));
                children.push(side_and_main(WIDE_SIDE_WIDTH, 20.0, stats, main));
            }
            (_, false) => {
                let mut stats = flow_hero(READ, &self.read(), 32.0);
                stats.push(flow_line(WRITE, &self.write()));
                stats.push(UiNode::Spacer);
                stats.push(self.activity_line());
                children.push(side_and_main(
                    SIDE_WIDTH,
                    16.0,
                    stats,
                    vec![self.history.chart()],
                ));
            }
            (_, true) => children.push(side_and_main(
                112.0,
                16.0,
                vec![self.ring()],
                vec![
                    flow_line(READ, &self.read()),
                    flow_line(WRITE, &self.write()),
                    self.history.chart(),
                ],
            )),
        }
        UiNode::VStack {
            gap: if size == WidgetSize::Medium4x2 {
                4.0
            } else {
                CARD_GAP_COMPACT_DIP
            },
            padding: CARD_PADDING_DIP,
            children,
        }
    }
}

#[cfg(test)]
mod tests {
    use deskkit_sdk::DiskIoSnapshot;

    use super::*;
    use crate::test_support::{SIZES, bars, rings, texts};

    fn device(name: &str, read: u64, write: u64, active_pct: f32) -> DiskIoDevice {
        DiskIoDevice {
            name: name.to_string(),
            read_bytes_per_sec: read,
            write_bytes_per_sec: write,
            active_pct,
        }
    }

    fn batch(active: f32) -> PerformanceBatch {
        const MIB: u64 = 1024 * 1024;
        PerformanceBatch {
            disk_io: Some(DiskIoSnapshot {
                devices: vec![
                    device("1 D: E:", 0, MIB / 2, 4.0),
                    device("0 C:", 12 * MIB, 3 * MIB, active),
                    device("2", 0, 0, 0.0),
                ],
            }),
            ..PerformanceBatch::default()
        }
    }

    #[test]
    fn unknown_activity_is_a_dash_not_zero() {
        for style in ["trend", "ring"] {
            let mut mode = DiskIo::default();
            mode.configure("disk_io_display_style", style);
            let mut unknown = batch(37.0);
            for dev in &mut unknown.disk_io.as_mut().expect("disks").devices {
                dev.active_pct = deskkit_sdk::UNKNOWN_PCT;
            }
            assert!(mode.on_performance(&unknown, 1_000));
            for size in SIZES {
                let node = mode.render(size);
                let mut shown = texts(&node);
                shown.extend(rings(&node).into_iter().map(|(_, value)| value));
                shown.extend(
                    node.to_flat_nodes()
                        .into_iter()
                        .filter_map(|n| match n.kind {
                            deskkit_sdk::FlatNodeKind::ProgressBar { value_text, .. } => {
                                Some(value_text)
                            }
                            _ => None,
                        }),
                );
                assert!(
                    shown.iter().any(|t| t.ends_with("--")),
                    "{size:?} {shown:?}"
                );
                assert!(!shown.iter().any(|t| t.contains('%')), "{size:?} {shown:?}");
            }
        }
    }

    #[test]
    fn waiting_for_too_long_becomes_no_data() {
        let mut mode = DiskIo::default();
        assert!(!mode.tick(1_000));
        assert!(mode.tick(6_000));
        assert!(texts(&mode.render(WidgetSize::Medium4x2)).contains(&"無資料".to_string()));
    }

    #[test]
    fn disk_names_stay_short() {
        assert_eq!(display_name("0 C:"), "C:");
        assert_eq!(display_name("1 D: E:"), "D: E:");
        assert_eq!(display_name("1 D: E: F: G:"), "D: +3");
        assert_eq!(display_name("2"), "磁碟 2");
    }

    #[test]
    fn trend_shows_both_rates_and_activity_in_every_size() {
        let mut mode = DiskIo::default();
        assert!(!mode.on_performance(&PerformanceBatch::default(), 0));
        assert!(mode.on_performance(&batch(37.0), 1_000));
        for size in SIZES {
            let node = mode.render(size);
            let texts = texts(&node);
            assert!(texts.contains(&"12.0".to_string()), "{size:?} {texts:?}");
            assert!(
                texts.iter().any(|t| t == "3.50" || t == "寫入 3.50 MB/s"),
                "{size:?} {texts:?}"
            );
            // 活動時間一律寫明，不會被讀成容量使用率
            assert!(texts.iter().any(|t| t.contains(ACTIVE_TIME)), "{size:?}");
            assert!(texts.iter().all(|t| !t.contains("使用中")));
        }
    }

    #[test]
    fn device_bars_are_ranked_and_keep_small_activity_visible() {
        let mut mode = DiskIo::default();
        mode.on_performance(&batch(37.0), 1_000);
        let list = bars(&mode.render(WidgetSize::Large4x4));
        let labels: Vec<&str> = list.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["[drive] C:", "[drive] D: E:", "[drive] 磁碟 2"]);
        assert!((list[0].1 - 0.37).abs() < 0.001);
        assert!((list[1].1 - MIN_VISIBLE_RATIO).abs() < 0.001);
        assert!(list[2].1.abs() < f32::EPSILON);
    }

    #[test]
    fn ring_style_never_repeats_the_ringed_disk_in_the_bars() {
        let mut mode = DiskIo::default();
        mode.configure("disk_io_display_style", "ring");
        mode.on_performance(&batch(37.0), 1_000);
        for size in SIZES {
            let node = mode.render(size);
            assert_eq!(
                rings(&node),
                [("C: 活動時間".to_string(), "37%".to_string())],
                "{size:?}"
            );
            assert!(bars(&node).iter().all(|(l, _)| l != "[drive] C:"));
        }
    }

    #[test]
    fn peak_covers_the_whole_window_and_both_directions() {
        let mut mode = DiskIo::default();
        assert!(
            texts(&mode.render(WidgetSize::Medium4x2))
                .iter()
                .all(|t| !t.contains("峰值"))
        );
        mode.on_performance(&batch(37.0), 1_000);
        let mut quiet = batch(1.0);
        if let Some(io) = quiet.disk_io.as_mut() {
            io.devices[1].read_bytes_per_sec = 0;
        }
        mode.on_performance(&quiet, 2_000);
        assert!(
            texts(&mode.render(WidgetSize::Medium4x2)).contains(&"30 秒峰值 12.0 MB/s".to_string())
        );
    }

    #[test]
    fn waiting_state_shows_no_value_at_all() {
        let mode = DiskIo::default();
        for size in SIZES {
            let texts = texts(&mode.render(size));
            assert!(texts.contains(&"更新中…".to_string()), "{size:?}");
            for text in texts {
                assert!(
                    !text.contains(|c: char| c.is_ascii_digit() || c == '-'),
                    "{size:?} {text}"
                );
            }
        }
    }

    #[test]
    fn redraws_only_when_the_card_would_look_different() {
        let mut mode = DiskIo::default();
        assert!(mode.on_performance(&batch(37.0), 1_000));
        // 同一秒的相同資料、卡面看不出的變化：不重繪
        assert!(!mode.on_performance(&batch(37.0), 1_250));
        assert!(!mode.on_performance(&batch(37.2), 1_500));
        assert!(mode.on_performance(&batch(38.0), 1_750));
        // 還沒畫滿時，每秒從右邊多一格
        assert!(mode.on_performance(&batch(38.0), 2_000));
        assert!(mode.on_performance(&batch(38.0), 3_000));
        let mut burst = batch(38.0);
        if let Some(io) = burst.disk_io.as_mut() {
            io.devices[0].write_bytes_per_sec *= 9;
        }
        assert!(mode.on_performance(&burst, 4_000));
        assert!(mode.on_performance(&burst, 5_000));
        assert_eq!(mode.history.len(), 5);
        // 整條畫滿同一個值時，推進一秒也不重繪
        for second in 6..=55 {
            mode.on_performance(&batch(38.0), second * 1_000);
        }
        assert!(!mode.on_performance(&batch(38.0), 56_000));
    }

    #[test]
    fn missing_disk_is_not_reported_as_waiting() {
        let diskless = PerformanceBatch {
            disk_io: Some(DiskIoSnapshot::default()),
            ..PerformanceBatch::default()
        };
        for style in ["trend", "ring"] {
            let mut mode = DiskIo::default();
            mode.configure("disk_io_display_style", style);
            let has = |mode: &DiskIo, size, text: &str| {
                let node = mode.render(size);
                texts(&node).iter().any(|t| t == text)
                    || rings(&node).iter().any(|(label, _)| label == text)
            };
            for size in SIZES {
                assert!(has(&mode, size, "更新中…"), "{style} {size:?}");
            }
            assert!(mode.on_performance(&diskless, 1_000));
            assert!(!mode.on_performance(&diskless, 2_000));
            for size in SIZES {
                assert!(has(&mode, size, "沒有實體磁碟"), "{style} {size:?}");
                assert!(!has(&mode, size, "更新中…"), "{style} {size:?}");
            }
        }
    }

    #[test]
    fn threshold_controls_the_alert_colour() {
        let mut mode = DiskIo::default();
        assert_eq!(mode.activity_color(75.0), SemanticColor::Warning);
        mode.configure("high_activity_threshold", "70");
        assert_eq!(mode.activity_color(75.0), SemanticColor::Danger);
        mode.configure("high_activity_threshold", "bad");
        assert_eq!(mode.activity_color(75.0), SemanticColor::Danger);
    }
}
