//! 儲存空間：各本機磁碟的已使用與可用容量。
//!
//! 圓環與橫條一律畫「已使用」比例；`show_free` 只改變大數字的口徑。

use deskkit_sdk::time::HOST_TZ_CONFIG_KEY;
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_PADDING_DIP, DataWait, DiskVolumeSnapshot, FONT_BODY_MIN_DIP,
    FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP, MaskedTelemetryBatch, SemanticColor, UiNode,
    WidgetSize, host_kv_get, host_kv_set, host_open_uri,
};

use crate::parts::{
    Blank, Cell, HERO_DIP, SLIM_RING_DIP, cells, centered, chart_block, halves, lead, pad, panes,
    rule, slim_card, slim_notice, table_with_actions, text,
};
use crate::shared::{
    SIDE_WIDTH, WIDE_SIDE_WIDTH, big_number, colored, column, detail_row, header, note, row,
    secondary, title,
};
use crate::usage_log::{KV_KEY, NO_CHANGE, UsageLog, change_text};

const FULL_TEXT: &str = "快滿了";
/// 用量達到這個比例起改用提醒色，並寫「快滿了」。
const WARN_PCT: f32 = 85.0;
/// 單一區塊的圓環直徑 (DIP)：不隨卡片放大。
const LEAD_RING_DIP: f32 = 88.0;
/// 6×4 沒有走勢時的圓環直徑 (DIP)。
const WIDE_RING_DIP: f32 = 132.0;
/// 表格最鬆的列距 (DIP)：連同文字約 24 DIP 一列。
const TABLE_GAP_MAX: f32 = 8.0;
/// 2×4 的圓環直徑 (DIP)：留得下四顆磁碟的清單。
const TALL_RING_DIP: f32 = 76.0;
/// 多欄磁碟格中的圓環直徑 (DIP)。
const TILE_RING_DIP: f32 = 48.0;
const MS_PER_DAY: i64 = 86_400_000;
const USED: &str = "已使用";
const FREE: &str = "可用";
const TOTAL: &str = "總容量";
/// 磁碟分段持續缺席多久後標記「無法取得」。
const DEGRADED_AFTER_MS: u64 = 3_000;
/// 小卡片選定的磁碟（掛載點）在 KV 中的鍵；重新啟動後每個實例仍顯示各自的磁碟。
const SELECTED_DRIVE_KEY: &str = "disk_space_drive";
/// 點磁碟的動作識別碼前綴，之後接磁碟機代號。
const OPEN_PREFIX: &str = "open_drive:";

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
    /// 小卡片選定磁碟的掛載點；磁碟暫時消失時保留選擇，畫面先顯示第一顆
    selected: Option<String>,
    show_free: bool,
    style: Style,
    /// 收過至少一次磁碟分段：區分「載入中」與「真的沒有磁碟」
    seen: bool,
    wait: DataWait,
    /// 磁碟分段開始缺席的時間
    missing_since_ms: Option<u64>,
    /// 缺席已久，卡面標示「無法取得資料」
    degraded: bool,
    log: UsageLog,
    /// 本機時區相對 UTC 的分鐘數：「今天」以當地日期計算
    tz_minutes: i32,
    /// 今天與這段期間的變化；數字改變才重繪
    changes: Changes,
    /// 上一次計算變化時的容量：內容相同時不必重算
    measured: Vec<DiskVolumeSnapshot>,
}

/// 卡面上的用量變化（標籤、內容）；還沒有紀錄的項目不列出。
#[derive(Debug, Default, PartialEq, Eq)]
struct Changes {
    /// 全部磁碟
    all: Vec<(String, String)>,
    /// 各磁碟；今天沒有變化時不列，合計已經說明
    each: Vec<Vec<(String, String)>>,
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
    } else if used_pct >= WARN_PCT {
        SemanticColor::Warning
    } else {
        SemanticColor::Accent
    }
}

fn drive_name(vol: &DiskVolumeSnapshot) -> &str {
    vol.mount.trim_end_matches('\\')
}

/// 單顆磁碟卡片的標題。
fn drive_heading(vol: &DiskVolumeSnapshot) -> String {
    format!("磁碟 {}", drive_name(vol))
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

/// 點磁碟時的動作（`open_drive:C`）；不是單一磁碟（例如合計）時為 `None`。
fn open_action(vol: &DiskVolumeSnapshot) -> Option<String> {
    let letter = drive_name(vol).strip_suffix(':')?;
    (letter.len() == 1).then(|| format!("{OPEN_PREFIX}{letter}"))
}

/// 點 `node` 就在檔案總管開啟這顆磁碟。
fn opens(vol: &DiskVolumeSnapshot, node: UiNode) -> UiNode {
    match open_action(vol) {
        Some(action) => node.clickable(action),
        None => node,
    }
}

/// 單行磁碟列。
fn bar(vol: &DiskVolumeSnapshot, value_text: String) -> UiNode {
    let line = UiNode::ProgressBar {
        label: drive_name(vol).to_string(),
        ratio: used_pct(vol) / 100.0,
        value_text,
        color: usage_color(used_pct(vol)),
    };
    opens(vol, line)
}

/// 完整磁碟列：名稱與百分比、比例條、已使用與可用容量。
fn rich_row(vol: &DiskVolumeSnapshot) -> UiNode {
    let children = vec![
        UiNode::ProgressBar {
            label: drive_name(vol).to_string(),
            ratio: used_pct(vol) / 100.0,
            value_text: used_pct_text(vol),
            color: usage_color(used_pct(vol)),
        },
        header(
            note(format!("{USED} {}", format_bytes(vol.used_bytes))),
            Some(note(format!("{FREE} {}", format_bytes(vol.free_bytes)))),
        ),
    ];
    opens(vol, column(4.0, children))
}

fn card(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: CARD_PADDING_DIP,
        children,
    }
}

impl DiskSpace {
    /// 讀回小卡片上次選定的磁碟。
    pub fn restore(&mut self) {
        self.selected = host_kv_get(SELECTED_DRIVE_KEY).filter(|mount| !mount.is_empty());
        self.log = UsageLog::load(&host_kv_get(KV_KEY).unwrap_or_default());
    }

    /// 套用一個設定值。
    pub fn configure(&mut self, key: &str, value: &str) {
        match key {
            HOST_TZ_CONFIG_KEY => {
                if let Ok(minutes) = value.parse::<i32>() {
                    self.tz_minutes = minutes.clamp(-1_440, 1_440);
                }
            }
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

    /// 切換到這個模式：清空即時資料，等待宿主重新採集；選定的磁碟保留。
    pub fn reset_live(&mut self) {
        self.volumes.clear();
        self.seen = false;
        self.wait.restart();
        self.missing_since_ms = None;
        self.degraded = false;
    }

    /// 接收磁碟容量；只有卡面文字會改變時才需要重繪。
    pub fn on_telemetry(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let Some(disk) = &batch.disk else {
            let since = *self.missing_since_ms.get_or_insert(batch.timestamp_ms);
            let degraded = !self.volumes.is_empty()
                && batch.timestamp_ms.saturating_sub(since) >= DEGRADED_AFTER_MS;
            let waited = self.wait.observe(batch.timestamp_ms, self.seen);
            return std::mem::replace(&mut self.degraded, degraded) != degraded || waited;
        };
        self.missing_since_ms = None;
        let recovered = std::mem::take(&mut self.degraded);
        let first = !std::mem::replace(&mut self.seen, true);
        // 宿主重送同一份快照時不必再格式化比較
        let changed = self.volumes != disk.volumes && {
            let shown = |v: &DiskVolumeSnapshot| {
                (
                    [v.used_bytes, v.free_bytes, v.total_bytes].map(format_bytes),
                    used_pct_text(v),
                )
            };
            self.volumes.len() != disk.volumes.len()
                || self
                    .volumes
                    .iter()
                    .zip(&disk.volumes)
                    .any(|(a, b)| a.mount != b.mount || shown(a) != shown(b))
        };
        if changed {
            self.volumes.clone_from(&disk.volumes);
        }
        self.update_changes(batch.timestamp_ms, &disk.volumes) || changed || first || recovered
    }

    /// 記下今天的第一筆，並更新卡面上的變化量；文字改變時回傳 `true`。
    fn update_changes(&mut self, timestamp_ms: u64, volumes: &[DiskVolumeSnapshot]) -> bool {
        // 沒有時間的批次無法分辨日期
        let Some(now) = i64::try_from(timestamp_ms).ok().filter(|ms| *ms > 0) else {
            return false;
        };
        let today = (now + i64::from(self.tz_minutes) * 60_000).div_euclid(MS_PER_DAY);
        if self.log.observe(today, volumes) {
            // 寫入失敗只會少一天的紀錄，不影響目前的畫面
            let _ = host_kv_set(KV_KEY, &self.log.serialize());
        } else if self.measured == volumes {
            return false;
        }
        self.measured.clear();
        self.measured.extend_from_slice(volumes);
        let facts = |volumes: &[DiskVolumeSnapshot]| {
            let today = self.log.today_change(volumes);
            let week = self.log.week_change(volumes);
            let mut facts = Vec::with_capacity(2);
            facts.extend(today.map(|bytes| ("今天".to_string(), change_text(bytes))));
            facts.extend(week.map(|(days, bytes)| (format!("近 {days} 天"), change_text(bytes))));
            facts
        };
        let changes = Changes {
            all: facts(volumes),
            each: volumes
                .iter()
                .map(|vol| {
                    let mut facts = facts(std::slice::from_ref(vol));
                    facts.retain(|(label, text)| label != "今天" || text != NO_CHANGE);
                    facts
                })
                .collect(),
        };
        let redraw = self.changes != changes;
        self.changes = changes;
        redraw
    }

    /// 處理卡片動作。
    pub fn on_action(&mut self, action_id: &str) -> bool {
        if let Some(letter) = action_id.strip_prefix(OPEN_PREFIX) {
            if self
                .volumes
                .iter()
                .any(|vol| open_action(vol).as_deref() == Some(action_id))
            {
                let _ = host_open_uri(&format!("deskkit-action://disk/open?{letter}"));
            }
            return false;
        }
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
            let blank = Blank {
                heading: "儲存空間",
                short: "磁碟",
                symbol: "drive",
            };
            return if self.seen {
                blank.card(size, "沒有本機磁碟", None, SemanticColor::Tertiary)
            } else {
                blank.waiting(size, &self.wait)
            };
        };
        let single = self.volumes.len() == 1;
        let tall = matches!(
            size,
            WidgetSize::Tall2x4 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4
        );
        if tall && single && self.log.trend(&self.volumes).is_none() {
            return self.lone_drive(size, selected);
        }
        match size {
            WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => self.render_slim(size, selected),
            WidgetSize::Small2x2 => match self.style {
                Style::Bars => self.small_bar(selected),
                Style::Grid if !single => self.small_grid(),
                _ => self.render_small(selected),
            },
            WidgetSize::Medium4x2 => match self.style {
                Style::Ring | Style::Grid if single => self.medium_single(selected),
                Style::Grid => self.medium_grid(),
                _ => self.medium_list(),
            },
            WidgetSize::Tall2x4 => match self.style {
                Style::Ring => self.tall_ring(),
                Style::Bars => self.tall_bars(),
                Style::Grid => self.tall_grid(),
            },
            WidgetSize::Large4x4 => match self.style {
                Style::Ring => self.large_ring(),
                Style::Bars => self.large_bars(),
                Style::Grid => self.large_grid(),
            },
            WidgetSize::XLarge6x4 => match self.style {
                Style::Ring => self.wide_ring(),
                Style::Bars => self.wide_bars(),
                Style::Grid => self.wide_grid(),
            },
        }
    }

    /// 標題列。磁碟分段持續缺席時保留舊資料，並在右側提示，不讓使用者把舊數字當成現況；
    /// 其餘情況寫明放不下的磁碟數與快滿的磁碟。
    fn heading(&self, text: &str, hidden: usize) -> UiNode {
        let mut full = self.volumes.iter().filter(|vol| is_full(vol));
        let warning = match (full.next(), full.count()) {
            _ if self.degraded => Some("無法取得資料".to_string()),
            // 只列得出一部分時，快滿的磁碟已經排在最前面
            _ if hidden > 0 => None,
            (Some(_), 0) if self.volumes.len() == 1 => Some(FULL_TEXT.to_string()),
            (Some(vol), 0) => Some(format!("{} {FULL_TEXT}", drive_name(vol))),
            (Some(_), more) => Some(format!("{} 顆{FULL_TEXT}", more + 1)),
            (None, _) => None,
        };
        let trailing = warning.map_or_else(
            || (hidden > 0).then(|| note(format!("另有 {hidden} 顆"))),
            |text| {
                let worst = self.volumes.iter().map(used_pct).fold(0.0, f32::max);
                let ink = if self.degraded {
                    SemanticColor::Warning
                } else {
                    usage_color(worst)
                };
                Some(colored(text, FONT_CAPTION_MIN_DIP, ink))
            },
        );
        header(title(text), trailing)
    }

    /// 畫面上的磁碟與它的索引：依代號排列，放不下全部時快滿的排在前面。
    fn shown(&self, max: usize) -> Vec<(usize, &DiskVolumeSnapshot)> {
        let mut shown: Vec<_> = self.volumes.iter().enumerate().collect();
        if shown.len() > max {
            shown.sort_by_key(|(_, vol)| !is_full(vol));
            shown.truncate(max);
        }
        shown
    }

    /// 2×2 單顆磁碟的標題列。
    fn small_heading(&self, vol: &DiskVolumeSnapshot) -> UiNode {
        if self.degraded {
            // 放不下完整標題與提示，只留磁碟代號
            return self.heading(drive_name(vol), 0);
        }
        let full = is_full(vol)
            .then(|| colored(FULL_TEXT, FONT_CAPTION_MIN_DIP, usage_color(used_pct(vol))));
        header(title(drive_heading(vol)), full)
    }

    fn render_small(&self, vol: &DiskVolumeSnapshot) -> UiNode {
        card(
            CARD_GAP_COMPACT_DIP,
            vec![
                self.small_heading(vol),
                opens(vol, ring(vol, self.capacity_text(vol))),
            ],
        )
    }

    /// 2×2 橫條：容量大數字在上，已使用的比例與橫條在下。
    fn small_bar(&self, vol: &DiskVolumeSnapshot) -> UiNode {
        // 橫條畫的是已使用：大數字是可用時要寫明百分比指的是哪一個
        let share = if self.show_free {
            format!("已用 {}", used_pct_text(vol))
        } else {
            used_pct_text(vol)
        };
        let share = row(
            CARD_GAP_COMPACT_DIP,
            vec![
                secondary(format!("共 {}", format_bytes(vol.total_bytes))),
                UiNode::Spacer,
                text(share, FONT_SECONDARY_MIN_DIP, 600, usage_ink(used_pct(vol))),
            ],
        );
        let body = column(
            0.0,
            vec![
                UiNode::Spacer,
                secondary(self.metric_label()),
                capacity(self.metric(vol), HERO_DIP),
                UiNode::Spacer,
                share,
                pad(3.0),
                plain_bar(vol),
            ],
        );
        card(
            0.0,
            vec![
                self.small_heading(vol),
                opens(vol, body.with_flex_share(1.0)),
            ],
        )
    }

    /// 2×2 各磁碟圓環：兩顆並排，由選定的磁碟開始。
    fn small_grid(&self) -> UiNode {
        const SHOWN: usize = 2;
        let start = self.selected_index();
        let tiles = (0..SHOWN).map(|i| {
            let vol = &self.volumes[(start + i) % self.volumes.len()];
            let tile = column(
                0.0,
                vec![
                    centered(plain_ring(vol).with_width(56.0)),
                    pad(3.0),
                    center(drive_name(vol), SemanticColor::Primary),
                    center(&format_bytes(self.metric(vol)), SemanticColor::Secondary),
                ],
            );
            opens(vol, tile)
        });
        let heading = if self.degraded {
            self.heading("磁碟", 0)
        } else {
            self.counted_heading(SHOWN)
        };
        card(
            0.0,
            vec![heading, UiNode::Spacer, halves(8.0, tiles), UiNode::Spacer],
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
        // 只有一顆磁碟時合計就是它，一樣可以點
        let mount = match self.volumes.as_slice() {
            [only] => only.mount.clone(),
            _ => String::new(),
        };
        DiskVolumeSnapshot {
            mount,
            used_bytes: sum(|v| v.used_bytes),
            total_bytes: sum(|v| v.total_bytes),
            free_bytes: sum(|v| v.free_bytes),
            used_pct: 0.0,
        }
    }

    /// 4×2 只有一顆磁碟：圓環與大數字。
    fn medium_single(&self, vol: &DiskVolumeSnapshot) -> UiNode {
        let other = if self.show_free {
            format!("{USED} {}", format_pair(vol.used_bytes, vol.total_bytes))
        } else {
            format!("{FREE} {}", format_pair(vol.free_bytes, vol.total_bytes))
        };
        let body = row(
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
        );
        card(
            CARD_GAP_COMPACT_DIP,
            vec![
                self.heading(&drive_heading(vol), 0),
                opens(vol, body.with_flex_share(1.0)),
            ],
        )
    }

    /// 4×2 多顆磁碟：合計在左，每顆一條在右。
    fn medium_list(&self) -> UiNode {
        const MAX: usize = 3;
        let all = self.all_disks();
        let bars = self
            .shown(MAX)
            .into_iter()
            .map(|(_, vol)| self.capacity_bar(vol))
            .collect();
        let totals = if self.style == Style::Ring {
            vec![ring(&all, self.capacity_text(&all))]
        } else {
            vec![
                UiNode::Spacer,
                capacity(self.metric(&all), 34.0),
                note(format!(
                    "{} · 共 {}",
                    self.metric_label(),
                    format_bytes(all.total_bytes)
                )),
                UiNode::Spacer,
            ]
        };
        let list = column(
            0.0,
            vec![
                UiNode::Spacer,
                column(CARD_GAP_COMPACT_DIP, bars),
                UiNode::Spacer,
            ],
        );
        let body = row(
            16.0,
            vec![
                column(2.0, totals).with_width(SIDE_WIDTH),
                list.with_flex_share(1.0),
            ],
        );
        card(
            4.0,
            vec![self.counted_heading(MAX), body.with_flex_share(1.0)],
        )
    }

    /// 4×2 清單的一顆磁碟：名稱、容量與比例，下方為比例條。
    fn capacity_bar(&self, vol: &DiskVolumeSnapshot) -> UiNode {
        let pair = format_pair(vol.used_bytes, vol.total_bytes);
        let capacity = if self.volumes.len() == 1 {
            // 已使用與總容量就在左邊的大數字
            let (label, bytes) = self.other_metric(vol);
            format!("{label} {}", format_bytes(bytes))
        } else if self.show_free || pair.matches(' ').count() > 3 {
            // 兩個單位的「871 GB / 1.82 TB」放不進這一行
            format!("{} {}", self.metric_label(), format_bytes(self.metric(vol)))
        } else {
            pair
        };
        let line = UiNode::ProgressBar {
            label: format!("{} {capacity}", drive_name(vol)),
            ratio: used_pct(vol) / 100.0,
            value_text: used_pct_text(vol),
            color: usage_color(used_pct(vol)),
        };
        opens(vol, line)
    }

    /// 4×2 每顆磁碟一個圓環。
    fn medium_grid(&self) -> UiNode {
        const MAX: usize = 3;
        let count = self.volumes.len();
        let rings = self
            .shown(MAX)
            .into_iter()
            .map(|(_, vol)| opens(vol, column(0.0, vec![ring(vol, cell_label(vol, count))])));
        card(
            CARD_GAP_COMPACT_DIP,
            vec![
                self.counted_heading(MAX),
                halves(12.0, rings).with_flex_share(1.0),
            ],
        )
    }

    /// 卡片標題；只有一顆磁碟時以它為標題，放不下時寫另有幾顆。
    fn counted_heading(&self, max: usize) -> UiNode {
        match self.volumes.as_slice() {
            [only] => self.heading(&drive_heading(only), 0),
            volumes => self.heading("儲存空間", volumes.len().saturating_sub(max)),
        }
    }

    /// 1×2 上下兩個圓環，2×1 並排三個；由選定的磁碟開始。
    fn slim_rings(&self, narrow: bool) -> Vec<UiNode> {
        let start = self.selected_index();
        let shown = (0..self.volumes.len().min(if narrow { 2 } else { 3 }))
            .map(|i| &self.volumes[(start + i) % self.volumes.len()]);
        if narrow {
            let mut nodes = vec![UiNode::Spacer];
            for (i, vol) in shown.enumerate() {
                if i > 0 {
                    nodes.push(UiNode::Spacer);
                }
                nodes.push(opens(
                    vol,
                    column(
                        0.0,
                        vec![
                            // 線細一些，圈內才放得下「100%」
                            centered(
                                plain_ring(vol)
                                    .with_value_font_size(FONT_SECONDARY_MIN_DIP)
                                    .with_stroke_width(4.0)
                                    .with_width(46.0),
                            ),
                            center(drive_name(vol), SemanticColor::Primary),
                        ],
                    ),
                ));
            }
            nodes.push(UiNode::Spacer);
            nodes
        } else {
            // 圓環內放不下百分比：寫在下方
            let tiles = shown.map(|vol| {
                let tile = column(
                    0.0,
                    vec![
                        centered(empty_ring(vol).with_width(34.0)),
                        pad(1.0),
                        center(
                            &format!("{} {}", drive_name(vol), used_pct_text(vol)),
                            SemanticColor::Primary,
                        ),
                    ],
                );
                opens(vol, tile)
            });
            vec![UiNode::Spacer, halves(2.0, tiles), UiNode::Spacer]
        }
    }

    /// 1×2 與 2×1：選定的磁碟；各磁碟圓環的風格放得下兩到三顆。
    fn render_slim(&self, size: WidgetSize, vol: &DiskVolumeSnapshot) -> UiNode {
        let narrow = size == WidgetSize::Narrow1x2;
        let name = drive_name(vol);
        let metric = self.metric_label();
        let bytes = format_bytes(self.metric(vol));
        // 快滿時以警示取代口徑的名稱
        let (caption, ink) = if is_full(vol) {
            (FULL_TEXT, usage_color(used_pct(vol)))
        } else {
            (metric, SemanticColor::Secondary)
        };
        if self.degraded {
            return slim_notice(size, name, "無法取得資料", SemanticColor::Warning);
        }
        if self.style == Style::Grid && self.volumes.len() > 1 {
            return slim_card(self.slim_rings(narrow));
        }
        let children = match self.style {
            Style::Bars if narrow => vec![
                UiNode::Spacer,
                center(name, SemanticColor::Secondary),
                centered(text(
                    used_pct_text(vol),
                    20.0,
                    600,
                    usage_ink(used_pct(vol)),
                )),
                plain_bar(vol),
                pad(2.0),
                center(caption, ink),
                center(&bytes, SemanticColor::Primary),
                UiNode::Spacer,
            ],
            Style::Bars => vec![
                UiNode::Spacer,
                row(
                    4.0,
                    vec![
                        secondary(name),
                        UiNode::Spacer,
                        text(used_pct_text(vol), 14.0, 600, usage_ink(used_pct(vol))),
                    ],
                ),
                plain_bar(vol),
                colored(
                    if is_full(vol) {
                        format!("{caption} · {metric} {bytes}")
                    } else {
                        format!("{metric} {bytes}")
                    },
                    FONT_SECONDARY_MIN_DIP,
                    ink,
                ),
                UiNode::Spacer,
            ],
            _ if narrow => vec![
                UiNode::Spacer,
                row(0.0, vec![plain_ring(vol).with_width(SLIM_RING_DIP)]),
                pad(6.0),
                center(name, SemanticColor::Primary),
                pad(4.0),
                center(caption, ink),
                center(&bytes, SemanticColor::Primary),
                UiNode::Spacer,
            ],
            _ => vec![
                UiNode::Spacer,
                row(
                    10.0,
                    vec![
                        plain_ring(vol).with_width(SLIM_RING_DIP),
                        column(
                            1.0,
                            vec![
                                colored(format!("{name} {caption}"), FONT_SECONDARY_MIN_DIP, ink),
                                text(bytes, 17.0, 600, SemanticColor::Primary),
                            ],
                        )
                        .with_flex_share(1.0),
                    ],
                ),
                UiNode::Spacer,
            ],
        };
        // 上下的彈性間隔留在外面：點擊範圍只包住內容
        let mut children = children;
        children.pop();
        children.remove(0);
        slim_card(vec![
            UiNode::Spacer,
            opens(vol, column(0.0, children)),
            UiNode::Spacer,
        ])
    }

    /// 今天與最近幾天的變化；沒有紀錄的項目不列出。
    fn change_facts(&self) -> Vec<(&str, String)> {
        borrowed(&self.changes.all)
    }

    /// 選定的口徑在前，另一個口徑與總容量在後。
    fn capacity_facts(&self, vol: &DiskVolumeSnapshot) -> Vec<(&'static str, String)> {
        let (other, bytes) = self.other_metric(vol);
        vec![
            (self.metric_label(), format_bytes(self.metric(vol))),
            (other, format_bytes(bytes)),
            (TOTAL, format_bytes(vol.total_bytes)),
        ]
    }

    /// 一顆磁碟的容量與變化。
    fn drive_facts(&self, index: usize) -> Vec<(&str, String)> {
        let Some(vol) = self.volumes.get(index) else {
            return Vec::new();
        };
        let mut facts: Vec<(&str, String)> = self.capacity_facts(vol);
        if let Some(changes) = self.changes.each.get(index) {
            facts.extend(borrowed(changes));
        }
        facts
    }

    /// 每天已使用容量的走勢；紀錄還不夠時為 `None`。
    /// `change` 時標題右側寫這段期間的變化。
    fn usage_chart(
        &self,
        volumes: &[DiskVolumeSnapshot],
        title: &str,
        change: bool,
    ) -> Option<UiNode> {
        let trend = self.log.trend(volumes)?;
        Some(chart_block(
            format!("{title}近 {} 天", trend.days),
            change.then(|| change_text(trend.change)),
            UiNode::Sparkline {
                points: trend.points,
                secondary: None,
                auto_scale: false,
                color: SemanticColor::Accent,
            }
            .with_grid_lines(3),
        ))
    }

    /// 全部磁碟的走勢；紀錄還不夠時為 `None`。
    fn total_chart(&self) -> Option<UiNode> {
        self.usage_chart(&self.volumes, "已使用空間 · ", true)
    }

    /// 只有一顆磁碟、還沒有走勢的大卡片：圓環與三項容量填滿卡片，走勢出現後才換版面。
    fn lone_drive(&self, size: WidgetSize, vol: &DiskVolumeSnapshot) -> UiNode {
        let heading = self.counted_heading(1);
        if self.style == Style::Bars {
            let group = opens(vol, self.lone_bar(size, vol));
            return card(0.0, vec![heading, UiNode::Spacer, group, UiNode::Spacer]);
        }
        let big_ring = |dip| lead(ring(vol, String::new()), dip);
        let mut figures: Vec<UiNode> = self
            .capacity_facts(vol)
            .into_iter()
            .map(|(label, value)| figure(label, &value))
            .collect();
        let changes = self.change_facts();
        let body = match size {
            WidgetSize::Tall2x4 => {
                let mut nodes = vec![big_ring(112.0), UiNode::Spacer];
                if changes.is_empty() {
                    nodes.push(column(8.0, figures));
                } else {
                    nodes.extend(tall_rows(self.drive_facts(0)));
                }
                nodes.push(UiNode::Spacer);
                column(0.0, nodes)
            }
            WidgetSize::XLarge6x4 => {
                if !changes.is_empty() {
                    figures.push(cells(&changes, 2));
                }
                let mut values = vec![UiNode::Spacer];
                for (i, node) in figures.into_iter().enumerate() {
                    if i > 0 {
                        values.push(rule());
                    }
                    values.push(node);
                }
                values.push(UiNode::Spacer);
                let ring = vec![UiNode::Spacer, big_ring(176.0), UiNode::Spacer];
                panes(16.0, vec![(0.0, ring), (0.0, values)])
            }
            _ => {
                let mut nodes = vec![
                    UiNode::Spacer,
                    big_ring(144.0),
                    UiNode::Spacer,
                    rule(),
                    pad(4.0),
                    halves(12.0, figures),
                ];
                if !changes.is_empty() {
                    nodes.extend([pad(8.0), cells(&changes, 2)]);
                }
                column(0.0, nodes)
            }
        };
        card(
            CARD_GAP_COMPACT_DIP,
            vec![heading, opens(vol, body.with_flex_share(1.0))],
        )
    }

    /// 同上的橫條風格：大數字、比例條與其餘容量是一組，由呼叫端上下置中。
    fn lone_bar(&self, size: WidgetSize, vol: &DiskVolumeSnapshot) -> UiNode {
        // 橫條畫的是已使用：大數字是可用時要寫明百分比指的是哪一個
        let share = if self.show_free {
            format!("{USED} {}", used_pct_text(vol))
        } else {
            used_pct_text(vol)
        };
        let mut nodes = vec![
            row(
                CARD_GAP_COMPACT_DIP,
                vec![
                    secondary(self.metric_label()),
                    UiNode::Spacer,
                    text(share, FONT_BODY_MIN_DIP, 600, usage_ink(used_pct(vol))),
                ],
            ),
            capacity(self.metric(vol), 34.0),
            pad(8.0),
            plain_bar(vol),
            pad(14.0),
        ];
        let figures = self
            .capacity_facts(vol)
            .into_iter()
            .skip(1)
            .map(|(label, value)| figure(label, &value));
        let changes = self.change_facts();
        let narrow = size == WidgetSize::Tall2x4;
        nodes.push(if narrow {
            column(8.0, figures.collect())
        } else {
            halves(12.0, figures)
        });
        if !changes.is_empty() {
            nodes.push(pad(10.0));
            if narrow {
                nodes.extend(tall_rows(changes));
            } else {
                nodes.push(cells(&changes, 2));
            }
        }
        column(0.0, nodes)
    }

    fn tall_ring(&self) -> UiNode {
        const MAX: usize = 4;
        let all = self.all_disks();
        let mut children = vec![
            self.counted_heading(MAX),
            opens(&all, lead(ring(&all, String::new()), TALL_RING_DIP)),
        ];
        if self.volumes.len() == 1 {
            children.extend(tall_rows(self.drive_facts(0)));
            children.push(rule());
            children.extend(self.short_chart());
            return card(CARD_GAP_COMPACT_DIP, children);
        }
        let mut facts = self.capacity_facts(&all);
        if self.volumes.len() <= 2 {
            facts.extend(self.change_facts());
        } else if self.volumes.len() > 3 {
            facts.truncate(2);
        }
        children.extend(tall_rows(facts));
        children.push(rule());
        let bars = self.shown(MAX).into_iter();
        children.push(column(
            4.0,
            bars.map(|(_, vol)| bar(vol, used_pct_text(vol))).collect(),
        ));
        children.push(UiNode::Spacer);
        card(CARD_GAP_COMPACT_DIP, children)
    }

    /// 2×4 的走勢；一行只有 128 DIP。
    fn short_chart(&self) -> Option<UiNode> {
        self.usage_chart(&self.volumes, "", true)
    }

    fn tall_bars(&self) -> UiNode {
        const MAX: usize = 5;
        let all = self.all_disks();
        let mut children = vec![
            self.counted_heading(MAX),
            secondary(self.metric_label()),
            capacity(self.metric(&all), HERO_DIP),
        ];
        let count = self.volumes.len();
        if count == 1 {
            let mut lead = children.split_off(1);
            lead.push(plain_bar(&all));
            children.push(opens(&all, column(CARD_GAP_COMPACT_DIP, lead)));
            children.extend(tall_rows(self.drive_facts(0).split_off(1)));
            children.push(rule());
            children.extend(self.short_chart());
            return card(CARD_GAP_COMPACT_DIP, children);
        }
        children.push(note(format!("共 {}", format_bytes(all.total_bytes))));
        children.push(rule());
        let mut list = Vec::with_capacity(count.min(MAX));
        for (_, vol) in self.shown(MAX) {
            if count <= 3 {
                let other = self.other_metric(vol);
                let mut nodes = vec![bar(vol, used_pct_text(vol))];
                if count <= 2 {
                    nodes.push(detail_row(
                        self.metric_label(),
                        format_bytes(self.metric(vol)),
                    ));
                }
                nodes.push(detail_row(other.0, format_bytes(other.1)));
                list.push(column(3.0, nodes));
            } else {
                list.push(bar(vol, format_bytes(self.metric(vol))));
            }
        }
        children.push(column(if count > 4 { 4.0 } else { 8.0 }, list));
        card(CARD_GAP_COMPACT_DIP, children)
    }

    fn tall_grid(&self) -> UiNode {
        const MAX: usize = 4;
        let mut children = vec![self.counted_heading(MAX)];
        let count = self.volumes.len();
        for (position, (i, vol)) in self.shown(MAX).into_iter().enumerate() {
            if position > 0 {
                children.push(if count <= 2 { rule() } else { UiNode::Spacer });
            }
            children.push(tile(
                vol,
                vec![
                    name_text(vol),
                    // 圓環右側只有 70 DIP：「612 GB／共 952 GB」兩行
                    secondary(if self.show_free {
                        format!("剩 {}", format_bytes(vol.free_bytes))
                    } else {
                        format_bytes(vol.used_bytes)
                    }),
                    note(format!("共 {}", format_bytes(vol.total_bytes))),
                ],
            ));
            // 磁碟少時每顆多列幾項
            if count <= 2 {
                let skip = usize::from(count == 2);
                let mut facts = self.drive_facts(i);
                facts.remove(2);
                children.extend(tall_rows(facts.split_off(skip)));
            }
        }
        if count == 1 {
            children.push(rule());
            children.extend(self.short_chart());
        } else {
            children.push(UiNode::Spacer);
        }
        card(CARD_GAP_COMPACT_DIP, children)
    }

    /// 圓環（合計）與容量明細並排。
    fn ring_summary(&self, all: &DiskVolumeSnapshot, width: f32) -> UiNode {
        let mut rows = vec![UiNode::Spacer];
        rows.extend(
            // 圓環旁只放得下四列：變化取期間較長的一項
            self.capacity_facts(all)
                .into_iter()
                .chain(self.change_facts().pop())
                .map(|(label, value)| detail_row(label, value)),
        );
        rows.push(UiNode::Spacer);
        opens(
            all,
            beside(ring(all, String::new()), width, column(3.0, rows)),
        )
    }

    /// 一顆磁碟：名稱與比例條，下方為明細；`full` 時數字較大，並有自己的走勢。
    fn drive_block(&self, index: usize, vol: &DiskVolumeSnapshot, full: bool) -> UiNode {
        let mut facts = self.drive_facts(index);
        // 總容量寫在名稱旁
        facts.remove(2);
        if !full {
            facts.truncate(4);
        }
        let mut head = vec![
            name_text(vol),
            note(format!("共 {}", format_bytes(vol.total_bytes))),
            UiNode::Spacer,
        ];
        if is_full(vol) {
            head.push(colored(
                FULL_TEXT,
                FONT_SECONDARY_MIN_DIP,
                usage_color(used_pct(vol)),
            ));
        }
        head.push(text(
            used_pct_text(vol),
            FONT_BODY_MIN_DIP,
            600,
            usage_ink(used_pct(vol)),
        ));
        let chart = self
            .usage_chart(std::slice::from_ref(vol), "", true)
            .filter(|_| full);
        let lone = full && chart.is_none();
        // 有變化時一共四項：排成兩行，大字的「沒有變化」才不會超出
        let airy = lone && facts.len() <= 2;
        let columns = if lone { 2 } else { facts.len().clamp(2, 4) };
        let figures = if airy {
            halves(
                12.0,
                facts
                    .into_iter()
                    .map(|(label, value)| figure(label, &value)),
            )
        } else {
            cells(&facts, columns)
        };
        let mut nodes = vec![row(CARD_GAP_COMPACT_DIP, head), plain_bar(vol), figures];
        let grows = chart.is_some();
        nodes.extend(chart);
        let gap = match (grows, airy) {
            (true, _) => 2.0,
            (_, true) => 10.0,
            _ => 4.0,
        };
        let block = opens(vol, column(gap, nodes));
        if grows {
            block.with_flex_share(1.0)
        } else {
            block
        }
    }

    /// 磁碟清單：越多顆，每顆的內容越精簡。`height` 為可用高度 (DIP)。
    fn drive_list(&self, height: f32) -> (Vec<UiNode>, usize) {
        #[allow(clippy::cast_precision_loss)]
        let count = self.volumes.len() as f32;
        // 高度夠時每顆列出全部明細
        let full = count * 118.0 <= height;
        let roomy = count * 84.0 <= height;
        // 走勢出現之前，兩三顆磁碟平均分配高度，不在下方留一大塊空白
        let even = self.volumes.len() <= 3
            && !self
                .volumes
                .iter()
                .any(|vol| self.log.trend(std::slice::from_ref(vol)).is_some());
        let spread = |nodes: Vec<UiNode>| {
            const ROW_GAP: f32 = 10.0;
            if even {
                return evenly(nodes, roomy, full);
            }
            let mut out = Vec::with_capacity(nodes.len() * 2 + 1);
            for node in nodes {
                if !out.is_empty() {
                    if roomy {
                        out.extend([pad(ROW_GAP), UiNode::divider()]);
                    }
                    out.push(pad(ROW_GAP));
                }
                out.push(node);
            }
            // 列距固定，多出來的高度集中在最下方
            out.push(UiNode::Spacer);
            out
        };
        if count * 74.0 <= height + 6.0 {
            let nodes = self
                .volumes
                .iter()
                .enumerate()
                .map(|(i, vol)| self.drive_block(i, vol, full));
            return (spread(nodes.collect()), self.volumes.len());
        }
        if count * 55.0 <= height + 6.0 {
            return (
                spread(self.volumes.iter().map(rich_row).collect()),
                self.volumes.len(),
            );
        }
        // 每顆一列；欄位與橫條清單的表格相同
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let max = (((height - 18.0) / 21.0) as usize).clamp(1, self.volumes.len());
        // 只有四顆時下方還放得下走勢
        let chart = self
            .usage_chart(&self.volumes, "已使用空間 · ", true)
            .filter(|_| self.volumes.len() == 4);
        #[allow(clippy::cast_precision_loss)]
        let gap = if chart.is_some() {
            3.0
        } else {
            ((height - 18.0) / max as f32 - 16.0).clamp(5.0, TABLE_GAP_MAX)
        };
        // 列數很多時少一欄，節點數才有上限
        let both = max <= 8;
        let (label, other): (_, fn(&DiskVolumeSnapshot) -> u64) = if self.show_free {
            (USED, |vol: &DiskVolumeSnapshot| vol.used_bytes)
        } else {
            (FREE, |vol: &DiskVolumeSnapshot| vol.free_bytes)
        };
        let columns = if both { 5 } else { 4 };
        let shown = self.shown(max);
        let actions: Vec<String> = shown.iter().filter_map(|(_, v)| open_action(v)).collect();
        let rows = shown
            .into_iter()
            .map(|(_, vol)| {
                let mut cells = vec![
                    Cell::Name(drive_name(vol).to_string()),
                    bar_cell(vol),
                    Cell::Value(used_pct_text(vol), usage_ink(used_pct(vol))),
                    Cell::Value(format_bytes(self.metric(vol)), SemanticColor::Primary),
                ];
                if both {
                    cells.push(Cell::Value(
                        format_bytes(other(vol)),
                        SemanticColor::Primary,
                    ));
                }
                cells
            })
            .collect();
        (
            vec![
                table_with_actions(
                    &[-30.0, 1.0, -36.0, -60.0, -60.0][..columns],
                    &["磁碟", "", "比例", self.metric_label(), label][..columns],
                    rows,
                    &actions,
                    gap,
                ),
                pad(4.0),
                chart.unwrap_or(UiNode::Spacer),
            ],
            max,
        )
    }

    fn large_ring(&self) -> UiNode {
        let all = self.all_disks();
        let summary = self.ring_summary(&all, LEAD_RING_DIP);
        let mut children = match self.volumes.as_slice() {
            [_] => {
                let mut nodes = vec![self.counted_heading(1), summary, rule()];
                nodes.extend(self.total_chart());
                return card(CARD_GAP_COMPACT_DIP, nodes);
            }
            _ => vec![summary, rule()],
        };
        let (list, shown) = self.drive_list(163.0);
        children.push(column(0.0, list).with_flex_share(1.0));
        children.insert(0, self.counted_heading(shown));
        card(CARD_GAP_COMPACT_DIP, children)
    }

    /// 欄位齊全的磁碟表；`wide` 時加上總容量與今天的變化。
    fn drive_table(&self, max: usize, wide: bool) -> UiNode {
        let changed = self
            .changes
            .each
            .iter()
            .flatten()
            .any(|(label, _)| label == "今天");
        // 下方還有走勢圖時排緊一些；列數不多時放鬆到 24 DIP 一列
        let gap = match self.volumes.len() {
            ..=4 => 3.0,
            5 | 6 => TABLE_GAP_MAX,
            _ => 5.0,
        };
        let shown = self.shown(max);
        let actions: Vec<String> = shown.iter().filter_map(|(_, v)| open_action(v)).collect();
        let rows = shown
            .into_iter()
            .map(|(i, vol)| {
                let mut cells = vec![
                    Cell::Name(drive_name(vol).to_string()),
                    bar_cell(vol),
                    Cell::Value(used_pct_text(vol), usage_ink(used_pct(vol))),
                    Cell::Value(format_bytes(vol.used_bytes), SemanticColor::Primary),
                    Cell::Value(format_bytes(vol.free_bytes), SemanticColor::Primary),
                ];
                if wide {
                    let change = self.changes.each.get(i).and_then(|facts| {
                        let today = facts.iter().find(|(label, _)| label == "今天");
                        today.map(|(_, text)| text.clone())
                    });
                    cells.push(Cell::Value(
                        format_bytes(vol.total_bytes),
                        SemanticColor::Primary,
                    ));
                    if changed {
                        cells.push(Cell::Value(
                            change.unwrap_or_default(),
                            SemanticColor::Secondary,
                        ));
                    }
                }
                cells
            })
            .collect();
        if wide && !changed {
            table_with_actions(
                &[-30.0, 1.0, -40.0, -62.0, -62.0, -62.0],
                &["磁碟", "", "比例", USED, FREE, TOTAL],
                rows,
                &actions,
                gap,
            )
        } else if wide {
            table_with_actions(
                &[-30.0, 1.0, -40.0, -62.0, -62.0, -62.0, -62.0],
                &["磁碟", "", "比例", USED, FREE, TOTAL, "今天"],
                rows,
                &actions,
                gap,
            )
        } else {
            table_with_actions(
                &[-30.0, 1.0, -36.0, -60.0, -60.0],
                &["磁碟", "", "比例", USED, FREE],
                rows,
                &actions,
                gap,
            )
        }
    }

    /// 合計：大數字在左，總容量與變化在右，下方為合計比例條。
    fn number_summary(&self, all: &DiskVolumeSnapshot) -> Vec<UiNode> {
        // 橫條畫的是已使用：百分比一律跟著「已使用」，不寫在可用的數字上
        let used = format!("{USED} {}", used_pct_text(all));
        let label = if self.show_free { FREE } else { &used };
        let mut facts: Vec<(&str, String)> = self.capacity_facts(all).split_off(1);
        if self.show_free {
            facts[0].0 = &used;
        }
        facts.extend(self.change_facts());
        facts.truncate(3);
        vec![
            row(
                16.0,
                vec![
                    column(
                        1.0,
                        vec![secondary(label), capacity(self.metric(all), HERO_DIP)],
                    )
                    .with_flex_share(1.0),
                    column(
                        3.0,
                        facts
                            .into_iter()
                            .map(|(label, value)| detail_row(label, value))
                            .collect(),
                    )
                    .with_flex_share(1.0),
                ],
            ),
            plain_bar(all),
        ]
    }

    fn large_bars(&self) -> UiNode {
        const MAX: usize = 7;
        let all = self.all_disks();
        let mut children = vec![self.counted_heading(MAX)];
        let summary = column(CARD_GAP_COMPACT_DIP, self.number_summary(&all));
        children.push(opens(&all, summary));
        children.push(rule());
        match (self.volumes.as_slice(), self.total_chart()) {
            ([_], chart) => children.extend(chart),
            (volumes, None) if volumes.len() <= 3 => children.push(self.even_drives(190.0)),
            ([_, _], chart) => {
                children.push(self.bar_columns(16.0));
                children.push(rule());
                children.extend(chart);
            }
            (volumes, chart) => {
                children.push(self.drive_table(MAX, false));
                if let Some(chart) = chart.filter(|_| volumes.len() <= 4) {
                    children.extend([rule(), chart]);
                }
            }
        }
        card(CARD_GAP_COMPACT_DIP, children)
    }

    /// 走勢出現之前，整塊高度給各磁碟的明細。
    fn even_drives(&self, height: f32) -> UiNode {
        column(0.0, self.drive_list(height).0).with_flex_share(1.0)
    }

    /// 全部磁碟的合計，並排三格。
    fn total_cells(&self) -> UiNode {
        let mut facts = self.capacity_facts(&self.all_disks());
        facts[0].0 = if self.show_free {
            "全部可用"
        } else {
            "全部已使用"
        };
        cells(&facts, 3)
    }

    fn large_grid(&self) -> UiNode {
        const MAX: usize = 8;
        let count = self.volumes.len();
        let mut children = vec![self.counted_heading(MAX)];
        if let [only] = self.volumes.as_slice() {
            // 沒有其他磁碟可比較：與總量圓環相同
            children.push(self.ring_summary(only, LEAD_RING_DIP));
            children.push(rule());
            children.extend(self.total_chart());
            return card(CARD_GAP_COMPACT_DIP, children);
        }
        if count == 2 {
            let nodes = vec![self.drive_columns(LEAD_RING_DIP, 4), UiNode::Spacer];
            children.push(column(0.0, nodes).with_flex_share(1.0));
        } else if count == 3 {
            // 兩欄會空一格：改為每顆一列
            let mut rows = Vec::with_capacity(3 * count);
            for (i, vol) in self.volumes.iter().enumerate() {
                if i > 0 {
                    rows.push(UiNode::divider());
                }
                rows.extend([UiNode::Spacer, self.wide_tile(i, vol, 3), UiNode::Spacer]);
            }
            children.push(column(0.0, rows).with_flex_share(1.0));
        } else {
            children.push(UiNode::Spacer);
            for chunk in self.shown(MAX).chunks(2) {
                children.push(halves(16.0, self.tiles(chunk, 2, count <= 6)));
                children.push(UiNode::Spacer);
            }
        }
        if count <= 6 {
            children.push(rule());
            children.push(self.total_cells());
        }
        card(CARD_GAP_COMPACT_DIP, children)
    }

    /// 佔滿一列的磁碟：圓環在左，右側兩行各項並排。
    fn wide_tile(&self, index: usize, vol: &DiskVolumeSnapshot, columns: usize) -> UiNode {
        let mut facts = self.drive_facts(index);
        // 總容量寫在名稱旁；變化取期間較長的一項
        facts.remove(2);
        if facts.len() > 3 {
            facts.remove(2);
        }
        if facts.len() > columns {
            facts.remove(1);
        }
        let mut head = vec![
            name_text(vol),
            note(format!("共 {}", format_bytes(vol.total_bytes))),
            UiNode::Spacer,
        ];
        if is_full(vol) {
            head.push(colored(
                FULL_TEXT,
                FONT_SECONDARY_MIN_DIP,
                usage_color(used_pct(vol)),
            ));
        }
        tile(
            vol,
            vec![
                row(CARD_GAP_COMPACT_DIP, head),
                pad(2.0),
                cells(&facts, columns),
            ],
        )
    }

    /// 每顆磁碟一格：圓環在左，名稱與容量在右；不足 `columns` 格時補空欄。
    fn tiles(
        &self,
        volumes: &[(usize, &DiskVolumeSnapshot)],
        columns: usize,
        total: bool,
    ) -> Vec<UiNode> {
        let mut tiles: Vec<UiNode> = volumes
            .iter()
            .map(|(_, vol)| {
                let mut lines = vec![
                    name_text(vol),
                    secondary(format!(
                        "{} {}",
                        self.metric_label(),
                        format_bytes(self.metric(vol))
                    )),
                ];
                if total {
                    lines.push(note(format!("共 {}", format_bytes(vol.total_bytes))));
                }
                column(0.0, vec![tile(vol, lines)])
            })
            .collect();
        tiles.resize_with(columns, || column(0.0, Vec::new()));
        tiles
    }

    /// 6×4：每顆磁碟與合計各占一欄，以垂直細線分開。
    fn ring_panes(&self) -> UiNode {
        let count = self.volumes.len();
        let pane = |vols: &[DiskVolumeSnapshot],
                    vol: &DiskVolumeSnapshot,
                    name: String,
                    mut facts: Vec<(&str, String)>| {
            let narrow = count > 2;
            let chart = self.usage_chart(vols, "", !narrow);
            let name = if chart.is_some() {
                // 總容量併到名稱旁，讓出高度給走勢
                let (_, total) = facts.remove(2);
                format!("{name} {total}")
            } else {
                name
            };
            // 沒有走勢而且欄寬夠時圓環大一些
            let ring_dip = if narrow || chart.is_some() {
                LEAD_RING_DIP
            } else {
                WIDE_RING_DIP
            };
            let mut nodes = vec![
                lead(ring(vol, String::new()), ring_dip),
                pad(4.0),
                colored(
                    format!("[center]{name}"),
                    FONT_BODY_MIN_DIP,
                    SemanticColor::Primary,
                ),
            ];
            if narrow {
                // 四欄時一欄只有約 100 DIP
                for (label, _) in &mut facts {
                    *label = label.trim_start_matches("近 ");
                }
            }
            nodes.extend(facts_filling(facts, chart));
            (
                0.0,
                vec![opens(vol, column(5.0, nodes).with_flex_share(1.0))],
            )
        };
        let mut columns: Vec<(f32, Vec<UiNode>)> = self
            .volumes
            .iter()
            .enumerate()
            .map(|(i, vol)| {
                let name = drive_name(vol).to_string();
                pane(std::slice::from_ref(vol), vol, name, self.drive_facts(i))
            })
            .collect();
        let all = self.all_disks();
        let mut facts: Vec<(&str, String)> = self.capacity_facts(&all);
        facts.extend(self.change_facts());
        columns.push(pane(&self.volumes, &all, "合計".to_string(), facts));
        panes(16.0, columns)
    }

    /// 兩顆磁碟各占一欄：圓環、名稱與全部明細。
    fn drive_columns(&self, ring_dip: f32, rows: usize) -> UiNode {
        let columns = self.volumes.iter().enumerate().map(|(i, vol)| {
            let mut nodes = vec![
                lead(ring(vol, String::new()), ring_dip),
                colored(
                    format!("[center]{}", drive_name(vol)),
                    FONT_BODY_MIN_DIP,
                    SemanticColor::Primary,
                ),
                pad(2.0),
            ];
            let mut facts = self.drive_facts(i);
            // 兩項變化都有時不列總容量，下緣有合計
            if facts.len() > rows {
                facts.remove(2);
            }
            nodes.extend(
                facts
                    .into_iter()
                    .map(|(label, value)| detail_row(label, value)),
            );
            opens(vol, column(4.0, nodes))
        });
        halves(24.0, columns)
    }

    fn wide_ring(&self) -> UiNode {
        let all = self.all_disks();
        let mut facts: Vec<(&str, String)> = self.capacity_facts(&all);
        facts.extend(self.change_facts());
        let single = self.volumes.len() == 1;
        // 只有一顆時走勢畫在右欄
        let chart = self
            .usage_chart(&self.volumes, "", true)
            .filter(|_| !single);
        // 兩三顆時一眼就看得出來，不必另外寫
        if self.volumes.len() >= 4 && chart.is_none() {
            facts.extend(self.extremes());
        }
        // 沒有走勢時圓環大一些，並與右側平均分配的磁碟一樣上下置中
        let centred = chart.is_none() && self.volumes.len() <= 3;
        let ring_dip = if centred {
            WIDE_RING_DIP
        } else {
            LEAD_RING_DIP
        };
        let mut side = vec![opens(&all, lead(ring(&all, String::new()), ring_dip))];
        if centred {
            side.insert(0, UiNode::Spacer);
            side.push(pad(4.0));
        }
        side.extend(facts_filling(facts, chart));
        let (main, shown) = if single {
            (self.total_chart().into_iter().collect(), 1)
        } else {
            let (list, shown) = self.drive_list(279.0);
            (vec![column(0.0, list).with_flex_share(1.0)], shown)
        };
        card(
            CARD_GAP_COMPACT_DIP,
            vec![
                self.counted_heading(shown),
                panes(16.0, vec![(WIDE_SIDE_WIDTH, side), (0.0, main)]),
            ],
        )
    }

    /// 用得最滿與剩餘空間最多的磁碟。
    fn extremes(&self) -> Vec<(&'static str, String)> {
        let fullest = self
            .volumes
            .iter()
            .max_by(|a, b| used_pct(a).total_cmp(&used_pct(b)));
        let roomiest = self.volumes.iter().max_by_key(|vol| vol.free_bytes);
        let mut facts = Vec::with_capacity(2);
        facts.extend(fullest.map(|vol| {
            (
                "用得最滿",
                format!("{} {}", drive_name(vol), used_pct_text(vol)),
            )
        }));
        facts.extend(roomiest.map(|vol| {
            (
                "可用最多",
                format!("{} {}", drive_name(vol), format_bytes(vol.free_bytes)),
            )
        }));
        facts
    }

    /// 磁碟少時每顆一欄：比例條在上，明細完整列出。
    /// 有走勢時容量寫在名稱旁，讓出高度。
    fn bar_columns(&self, gap: f32) -> UiNode {
        let charted = self.log.trend(&self.volumes).is_some();
        let columns = self.volumes.iter().enumerate().map(|(i, vol)| {
            let mut nodes = vec![
                row(
                    CARD_GAP_COMPACT_DIP,
                    vec![
                        name_text(vol),
                        note(if charted {
                            format_pair(vol.used_bytes, vol.total_bytes)
                        } else {
                            format!("共 {}", format_bytes(vol.total_bytes))
                        }),
                        UiNode::Spacer,
                        text(
                            used_pct_text(vol),
                            FONT_BODY_MIN_DIP,
                            600,
                            usage_ink(used_pct(vol)),
                        ),
                    ],
                ),
                plain_bar(vol),
            ];
            let mut facts = self.drive_facts(i);
            facts.remove(2);
            if charted {
                let week = facts.pop();
                facts = vec![(FREE, format_bytes(vol.free_bytes))];
                facts.extend(week);
            }
            nodes.extend(
                facts
                    .into_iter()
                    .map(|(label, value)| detail_row(label, value)),
            );
            opens(vol, column(4.0, nodes))
        });
        halves(gap, columns)
    }

    fn wide_bars(&self) -> UiNode {
        const MAX: usize = 8;
        let all = self.all_disks();
        let mut figures: Vec<(&str, String)> = self.capacity_facts(&all);
        // 「沒有變化」放大後比旁邊的容量還搶眼：這裡只寫有變化的
        let changes = self.change_facts().into_iter();
        figures.extend(changes.filter(|(_, text)| text != NO_CHANGE));
        let summary = vec![
            halves(
                12.0,
                figures
                    .into_iter()
                    .map(|(label, value)| figure(label, &value)),
            ),
            plain_bar(&all),
        ];
        let mut children = vec![
            self.counted_heading(MAX),
            opens(&all, column(CARD_GAP_COMPACT_DIP, summary)),
            rule(),
        ];
        match (self.volumes.len(), self.total_chart()) {
            (1, chart) => children.extend(chart),
            (2 | 3, None) => children.push(self.even_drives(200.0)),
            (2 | 3, chart) => {
                children.push(self.bar_columns(24.0));
                children.push(rule());
                children.extend(chart);
            }
            (count, chart) => {
                children.push(self.drive_table(MAX, true));
                children.push(chart.filter(|_| count == 4).unwrap_or(UiNode::Spacer));
            }
        }
        card(CARD_GAP_COMPACT_DIP, children)
    }

    fn wide_grid(&self) -> UiNode {
        const MAX: usize = 12;
        let count = self.volumes.len();
        let mut children = vec![self.counted_heading(MAX)];
        match self.volumes.as_slice() {
            [only] => {
                children.push(self.ring_summary(only, LEAD_RING_DIP));
                children.push(rule());
                children.extend(self.total_chart());
            }
            [_, _] | [_, _, _] => {
                children.push(self.ring_panes());
            }
            volumes if count == 4 => {
                let chart = self.total_chart();
                if chart.is_none() {
                    children.push(UiNode::Spacer);
                }
                for (row, pair) in volumes.chunks(2).enumerate() {
                    let tiles = pair
                        .iter()
                        .enumerate()
                        .map(|(i, vol)| column(0.0, vec![self.wide_tile(row * 2 + i, vol, 2)]));
                    children.push(halves(24.0, tiles));
                    children.push(if chart.is_some() {
                        pad(4.0)
                    } else {
                        UiNode::Spacer
                    });
                }
                children.push(rule());
                children.push(self.total_cells());
                if let Some(chart) = chart {
                    children.extend([rule(), chart]);
                }
            }
            _ => {
                let columns = 3;
                children.push(UiNode::Spacer);
                for chunk in self.shown(MAX).chunks(columns) {
                    children.push(halves(16.0, self.tiles(chunk, columns, true)));
                    children.push(UiNode::Spacer);
                }
                if count <= 9 {
                    children.push(rule());
                    let mut facts = self.capacity_facts(&self.all_disks());
                    facts[0].0 = if self.show_free {
                        "全部可用"
                    } else {
                        "全部已使用"
                    };
                    facts.extend(self.extremes().into_iter().take(1));
                    children.push(cells(&facts, 4));
                }
            }
        }
        card(CARD_GAP_COMPACT_DIP, children)
    }
}

/// 列與列之間平均分配多出來的高度；`ruled` 時以細線分開，`centred` 時上下也留白。
fn evenly(nodes: Vec<UiNode>, ruled: bool, centred: bool) -> Vec<UiNode> {
    let mut out = Vec::with_capacity(nodes.len() * 4 + 1);
    if centred {
        out.push(UiNode::Spacer);
    }
    for (i, node) in nodes.into_iter().enumerate() {
        if i > 0 {
            out.push(UiNode::Spacer);
            if ruled {
                out.extend([UiNode::divider(), UiNode::Spacer]);
            }
        }
        out.push(node);
    }
    if centred {
        out.push(UiNode::Spacer);
    }
    out
}

/// 明細與其下的走勢；沒有走勢時明細靠上，留白集中在最下方。
fn facts_filling(facts: Vec<(&str, String)>, chart: Option<UiNode>) -> [UiNode; 2] {
    let rows = facts
        .into_iter()
        .map(|(label, value)| detail_row(label, value))
        .collect();
    [column(4.0, rows), chart.unwrap_or(UiNode::Spacer)]
}

/// 置中的次要字級文字。
fn center(content: &str, color: SemanticColor) -> UiNode {
    colored(format!("[center]{content}"), FONT_SECONDARY_MIN_DIP, color)
}

/// 借用已經排好的（標籤、內容）。
fn borrowed(facts: &[(String, String)]) -> Vec<(&str, String)> {
    let pairs = facts.iter();
    pairs
        .map(|(label, text)| (label.as_str(), text.clone()))
        .collect()
}

/// 名稱在上、20 DIP 的數字在下。
fn figure(label: &str, value: &str) -> UiNode {
    let (number, unit) = value.split_once(' ').unwrap_or((value, ""));
    column(1.0, vec![secondary(label), big_number(number, unit, 20.0)])
}

/// 圓環下方的標籤：放得下時連同可用容量。
fn cell_label(vol: &DiskVolumeSnapshot, count: usize) -> String {
    if count <= 2 {
        format!(
            "{} {FREE} {}",
            drive_name(vol),
            format_bytes(vol.free_bytes)
        )
    } else {
        drive_name(vol).to_string()
    }
}

/// 用量達到提醒界線。
fn is_full(vol: &DiskVolumeSnapshot) -> bool {
    used_pct(vol) >= WARN_PCT
}

/// 用量偏高時才上警示色，平常與內文同色。
fn usage_ink(used_pct: f32) -> SemanticColor {
    match usage_color(used_pct) {
        SemanticColor::Accent => SemanticColor::Primary,
        alert => alert,
    }
}

fn name_text(vol: &DiskVolumeSnapshot) -> UiNode {
    text(
        drive_name(vol),
        FONT_BODY_MIN_DIP,
        600,
        SemanticColor::Primary,
    )
}

/// 只有百分比的圓環。
fn plain_ring(vol: &DiskVolumeSnapshot) -> UiNode {
    UiNode::RingGauge {
        label: String::new(),
        ratio: used_pct(vol) / 100.0,
        value_text: used_pct_text(vol),
        color: usage_color(used_pct(vol)),
    }
}

/// 沒有文字的圓環：百分比寫在旁邊。
fn empty_ring(vol: &DiskVolumeSnapshot) -> UiNode {
    UiNode::RingGauge {
        label: String::new(),
        ratio: used_pct(vol) / 100.0,
        value_text: String::new(),
        color: usage_color(used_pct(vol)),
    }
}

/// 只有比例條。
fn plain_bar(vol: &DiskVolumeSnapshot) -> UiNode {
    UiNode::ProgressBar {
        label: String::new(),
        ratio: used_pct(vol) / 100.0,
        value_text: String::new(),
        color: usage_color(used_pct(vol)),
    }
}

fn bar_cell(vol: &DiskVolumeSnapshot) -> Cell {
    Cell::Bar(used_pct(vol) / 100.0, usage_color(used_pct(vol)))
}

/// 小圓環在左，文字在右。
fn tile(vol: &DiskVolumeSnapshot, lines: Vec<UiNode>) -> UiNode {
    let line = row(
        10.0,
        vec![
            plain_ring(vol).with_width(TILE_RING_DIP),
            column(0.0, lines).with_flex_share(1.0),
        ],
    );
    opens(vol, line)
}

/// 固定直徑的圓環在左，內容在右。
fn beside(ring: UiNode, dip: f32, info: UiNode) -> UiNode {
    row(
        0.0,
        vec![
            column(0.0, vec![ring]).with_width(dip),
            // 間距欄同時撐開高度：這一列至少與圓環一樣高
            column(0.0, vec![pad(dip)]).with_width(16.0),
            info.with_flex_share(1.0),
        ],
    )
}

/// 2×4 的明細列。
fn tall_rows(facts: Vec<(&str, String)>) -> Vec<UiNode> {
    vec![column(
        4.0,
        facts
            .into_iter()
            .map(|(label, value)| detail_row(label, value))
            .collect(),
    )]
}

#[cfg(test)]
mod open_tests {
    use super::*;
    use deskkit_sdk::{DiskSnapshot, FlatNodeKind};

    fn vol(mount: &str) -> DiskVolumeSnapshot {
        DiskVolumeSnapshot {
            mount: mount.to_string(),
            used_bytes: 600 << 30,
            total_bytes: 900 << 30,
            free_bytes: 300 << 30,
            used_pct: 66.0,
        }
    }

    /// 每一種尺寸與風格都能點開列出的磁碟；合計、不是代號的磁碟與空卡片點不了。
    #[test]
    fn every_listed_drive_can_be_opened() {
        for mounts in [
            &["C:\\"][..],
            &["C:\\", "D:\\"],
            &["C:\\", "D:\\", "E:\\", "F:\\", "G:\\"],
        ] {
            for style in ["ring_overview", "bars_list", "minimal_cards"] {
                let mut disk = DiskSpace::default();
                disk.configure("disk_space_display_style", style);
                let covers = |disk: &DiskSpace, size| -> Vec<String> {
                    let nodes = disk.render(size).to_flat_nodes().into_iter();
                    nodes
                        .filter_map(|n| match n.kind {
                            FlatNodeKind::Button { action_id, .. } => Some(action_id),
                            _ => None,
                        })
                        .collect()
                };
                for size in WidgetSize::ALL {
                    assert_eq!(covers(&disk, size), Vec::<String>::new(), "空卡片");
                }
                let _ = disk.on_telemetry(&MaskedTelemetryBatch {
                    disk: Some(DiskSnapshot {
                        volumes: mounts.iter().map(|m| vol(m)).collect(),
                    }),
                    ..MaskedTelemetryBatch::default()
                });
                for size in WidgetSize::ALL {
                    let mut found = covers(&disk, size);
                    let drawn = found.len();
                    found.sort();
                    found.dedup();
                    assert_eq!(found.len(), drawn, "{size:?} {style} 重複");
                    let one = matches!(size, WidgetSize::Small2x2) || size.is_slim();
                    let least = if one { 1 } else { mounts.len().min(3) };
                    assert!(found.len() >= least, "{size:?} {style} {found:?}");
                    assert!(found.iter().all(|id| id.starts_with(OPEN_PREFIX)));
                }
            }
        }
        assert_eq!(open_action(&vol("")), None);
        assert_eq!(open_action(&vol("\\\\server\\share")), None);
    }
}

#[cfg(test)]
mod tests {
    use deskkit_sdk::DiskSnapshot;

    use super::*;
    use crate::test_support::{SIZES, joined, node_count, rings, texts, titled_sizes};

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
                assert!(list[0].1.starts_with("71%"), "{size:?}");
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
        assert_eq!(heading(&mode), "磁碟 D:");
        // 前面插入新磁碟時仍停在 D:
        mode.on_telemetry(&batch(vec![
            vol("B:\\", 1, 10),
            vol("C:\\", 1, 10),
            vol("D:\\", 2, 10),
        ]));
        assert_eq!(heading(&mode), "磁碟 D:");
        // D: 消失時先顯示第一顆，回來後恢復
        mode.on_telemetry(&batch(vec![vol("C:\\", 1, 10)]));
        assert_eq!(heading(&mode), "磁碟 C:");
        assert!(!mode.on_action("next_drive"));
        mode.on_telemetry(&batch(vec![vol("C:\\", 1, 10), vol("D:\\", 2, 10)]));
        assert_eq!(heading(&mode), "磁碟 D:");
    }

    /// 磁碟再多，節點數也有上限；沒列出的一定寫明數量。
    #[test]
    fn hidden_disks_are_always_announced() {
        for count in [1, 3, 8, 20] {
            let mut mode = DiskSpace::default();
            let volumes = many(count);
            mode.on_telemetry(&batch(volumes.clone()));
            for style in ["ring_hero", "bars_list", "minimal_cards"] {
                mode.configure("disk_space_display_style", style);
                for size in SIZES {
                    let node = mode.render(size);
                    assert!(node_count(&node) < 200, "{style} {count} {size:?}");
                    if size.is_slim() || size == WidgetSize::Small2x2 || count == 1 {
                        continue;
                    }
                    let mut all = joined(&node);
                    // 「用得最滿 V: 60%」不算列出了 V:
                    for (label, value) in mode.extremes() {
                        all = all.replacen(&format!("{label}{value}"), "", 1);
                    }
                    let shown = volumes
                        .iter()
                        .filter(|vol| all.contains(drive_name(vol)))
                        .count();
                    let hidden = volumes.len() - shown;
                    assert!(shown > 0);
                    assert_eq!(
                        all.contains(&format!("另有 {hidden} 顆")),
                        hidden > 0,
                        "{style} {count} {size:?} {all}"
                    );
                }
            }
        }
    }

    /// 快滿的磁碟：每個尺寸都有警示色，放不下全部磁碟時也排在前面。
    #[test]
    fn nearly_full_drives_stand_out_everywhere() {
        let mut volumes = many(20);
        volumes[17] = vol("T:\\", 199, 200);
        for style in ["ring_hero", "bars_list", "minimal_cards"] {
            let mut mode = DiskSpace::default();
            mode.configure("disk_space_display_style", style);
            mode.on_telemetry(&batch(vec![vol("C:\\", 199, 200)]));
            for size in SIZES {
                let text = joined(&mode.render(size));
                assert!(text.contains(FULL_TEXT), "{style} {size:?} {text}");
            }
            mode.on_telemetry(&batch(volumes.clone()));
            for size in titled_sizes().filter(|size| *size != WidgetSize::Small2x2) {
                let text = joined(&mode.render(size));
                assert!(text.contains("T:"), "{style} {size:?} {text}");
            }
        }
    }

    /// 剛開始只有現況；隔幾天才出現變化與走勢，而且沒有紀錄時不寫任何變化。
    #[test]
    fn changes_and_trend_appear_only_once_recorded() {
        let mut mode = DiskSpace::default();
        let day = |day: u64, used| {
            let mut sample = batch(vec![vol("C:\\", used, 200), vol("D:\\", 50, 200)]);
            sample.timestamp_ms = (20_000 + day) * 86_400_000 + 43_200_000;
            sample
        };
        mode.on_telemetry(&day(0, 100));
        let text = joined(&mode.render(WidgetSize::Large4x4));
        assert!(!text.contains("近 ") && !text.contains('+'), "{text}");
        for (index, used) in [(1, 104), (2, 103), (3, 110)] {
            mode.on_telemetry(&day(index, used));
        }
        mode.on_telemetry(&day(3, 112));
        for style in ["ring_hero", "bars_list", "minimal_cards"] {
            mode.configure("disk_space_display_style", style);
            let node = mode.render(WidgetSize::XLarge6x4);
            let text = joined(&node);
            assert!(text.contains("近 3 天"), "{style} {text}");
            assert!(text.contains("+12.0 GB"), "{style} {text}");
            assert!(!crate::test_support::charts(&node).is_empty(), "{style}");
        }
    }

    #[test]
    fn loading_empty_and_degraded_states_are_distinct() {
        let mut mode = DiskSpace::default();
        let says = |mode: &DiskSpace, size, message: &str| {
            let node = mode.render(size);
            let ring = rings(&node);
            assert!(ring.iter().all(|(_, value)| value.is_empty()), "{size:?}");
            let all = joined(&node);
            assert!(!all.contains("GB") && !all.contains('%'));
            all.contains(message)
        };
        for size in SIZES {
            assert!(says(&mode, size, "更新中…"), "{size:?}");
        }
        assert!(mode.on_telemetry(&batch(Vec::new())));
        for size in SIZES {
            assert!(says(&mode, size, "沒有本機磁碟"), "{size:?}");
        }

        mode.on_telemetry(&batch(vec![vol("C:\\", 141, 200)]));
        // 4 Hz 的空批次不會提早觸發；持續 3 秒才標示
        let missing = |ms| MaskedTelemetryBatch {
            timestamp_ms: ms,
            ..MaskedTelemetryBatch::default()
        };
        for ms in (10_000..13_000).step_by(250) {
            assert!(!mode.on_telemetry(&missing(ms)));
        }
        assert!(mode.on_telemetry(&missing(13_000)));
        assert!(!mode.on_telemetry(&missing(14_000)));
        for size in titled_sizes() {
            let texts = texts(&mode.render(size));
            assert!(texts.contains(&"無法取得資料".to_string()), "{size:?}");
        }
        // 恢復後提示消失
        assert!(mode.on_telemetry(&batch(vec![vol("C:\\", 141, 200)])));
        assert!(!mode.degraded);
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
