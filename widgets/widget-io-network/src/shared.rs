//! 三種模式共用的格式化、文字層級、速率字塊與走勢圖。
//!
//! 版面規則：走勢圖旁的欄位一律固定寬度，或與走勢圖同以比例分寬，數值長短不會推動圖形。

use std::cell::Cell;
use std::collections::VecDeque;

use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP,
    NO_SAMPLE, SemanticColor, UiNode, WidgetSize,
};

/// 保存的秒數（每秒一格），也是最寬的走勢圖的點數。
pub const HISTORY_LEN: usize = 45;
/// 4×2 走勢圖左側數據欄的寬度 (DIP)：放得下 34 DIP 的四字元速率與單位。
pub const SIDE_WIDTH: f32 = 128.0;
/// 6×4 左側數據欄的寬度 (DIP)。
pub const WIDE_SIDE_WIDTH: f32 = 176.0;

/// 一個資料流方向：讀取／下載與寫入／上傳共用同一套方向色。
#[derive(Debug, Clone, Copy)]
pub struct Flow {
    /// 箭頭圖示
    pub icon: &'static str,
    /// 箭頭與走勢線的顏色（箭頭即走勢圖的圖例）
    pub color: SemanticColor,
    /// 名稱
    pub label: &'static str,
}

/// ↓ 讀取。
pub const READ: Flow = inbound("讀取");
/// ↑ 寫入。
pub const WRITE: Flow = outbound("寫入");
/// ↓ 下載。
pub const DOWNLOAD: Flow = inbound("下載");
/// ↑ 上傳。
pub const UPLOAD: Flow = outbound("上傳");

const fn inbound(label: &'static str) -> Flow {
    Flow {
        icon: "[down]",
        color: SemanticColor::Accent,
        label,
    }
}

const fn outbound(label: &'static str) -> Flow {
    Flow {
        icon: "[up]",
        color: SemanticColor::Success,
        label,
    }
}

/// 拆成數值與單位的速率。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rate {
    /// 三位有效數字的數值（至多四個字元）；沒有資料時為空字串
    pub number: String,
    /// 單位；沒有資料時為空字串
    pub unit: &'static str,
}

impl Rate {
    /// 沒有資料：數值留空，不以 0 或符號代替。
    pub const fn none() -> Self {
        Self {
            number: String::new(),
            unit: "",
        }
    }

    /// 沒有資料。
    pub fn is_none(&self) -> bool {
        self.number.is_empty()
    }

    /// 位元組速率：以 1024 進位，沿用 Windows 的 `KB/s`／`MB/s`／`GB/s` 標示。
    pub fn bytes(bytes_per_sec: u64) -> Self {
        #[allow(clippy::cast_precision_loss)]
        Self::three_digits(bytes_per_sec as f64, 1024.0, &["KB/s", "MB/s", "GB/s"])
    }

    /// 位元速率：以 1000 進位的 `Kbps`／`Mbps`／`Gbps`。
    pub fn bits(bytes_per_sec: u64) -> Self {
        #[allow(clippy::cast_precision_loss)]
        Self::three_digits(
            bytes_per_sec as f64 * 8.0,
            1000.0,
            &["Kbps", "Mbps", "Gbps"],
        )
    }

    /// 三位有效數字：小於 10 兩位小數、小於 100 一位小數、其餘整數；達 1000 進下一級單位。
    fn three_digits(value: f64, base: f64, units: &[&'static str]) -> Self {
        let mut scaled = value / base;
        let mut idx = 0;
        while idx + 1 < units.len() && scaled >= 999.5 {
            scaled /= base;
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
        Self {
            number,
            unit: units[idx],
        }
    }

    /// 單行寫法「1.76 MB/s」。
    pub fn text(&self) -> String {
        if self.unit.is_empty() {
            self.number.clone()
        } else {
            format!("{} {}", self.number, self.unit)
        }
    }
}

/// 時鐘小幅回撥（校時）時仍併入目前這一秒的容許秒數；超過視為時間重設。
const CLOCK_STEP_TOLERANCE_SECS: u64 = 5;

/// 這個尺寸的走勢圖有幾秒：每一格約 6–8 DIP，線條不擠在一起，窄的圖也較快畫滿。
fn visible_secs(size: WidgetSize) -> usize {
    let (width, height) = size.dip_dimensions();
    if width < 200.0 {
        20
    } else if width < 400.0 && height < 200.0 {
        // 左側有數據欄，圖只占約六成寬
        30
    } else {
        HISTORY_LEN
    }
}

/// 較長的走勢每 20 秒一格，共 15 分鐘；點數與即時走勢的最寬版面相同。
const SPAN_MS: u64 = 20_000;
const SPANS_LEN: usize = 45;
/// 累積 3 分鐘才顯示較長的統計：只有一兩點的走勢看不出東西。
const MIN_SPANS: usize = 9;
/// 兩筆之間超過這個時間（睡眠、全螢幕暫停）就不計入累計，因為不知道中間的流量。
const MAX_GAP_MS: u64 = 5_000;

/// 20 秒內兩個方向的平均與最高速率。
#[derive(Debug, Clone, Copy)]
struct Span {
    average: [f32; 2],
    peak: [f32; 2],
}

/// 開始顯示以來的統計：平均、最高、累計，以及過去 15 分鐘的走勢。
#[derive(Debug, Default)]
pub struct Session {
    last_ms: Option<u64>,
    /// 有資料的時間
    elapsed_ms: u64,
    /// 累計位元組；以速率乘以時間得出
    total: [f64; 2],
    peak: [u64; 2],
    now: [u64; 2],
    /// 已經過完的每 20 秒
    spans: VecDeque<Span>,
    /// 目前這一格的最高速率
    span_peak: [u64; 2],
    /// 目前這一格開始時的 `elapsed_ms` 與 `total`
    span_start: (u64, [f64; 2]),
    /// 上次的記錄時間與累計文字
    told: (u64, [String; 2]),
}

impl Session {
    /// 記錄一筆；累計或記錄時間的文字改變時回傳 `true`。
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    fn record(&mut self, timestamp_ms: u64, inbound: u64, outbound: u64) -> bool {
        self.now = [inbound, outbound];
        for (lane, rate) in self.now.into_iter().enumerate() {
            self.peak[lane] = self.peak[lane].max(rate);
            self.span_peak[lane] = self.span_peak[lane].max(rate);
        }
        let step = self
            .last_ms
            .replace(timestamp_ms)
            .map_or(0, |last| timestamp_ms.saturating_sub(last));
        if step == 0 {
            return false;
        }
        if step > MAX_GAP_MS {
            // 走勢圖的時間軸是連續的：中斷之後從頭累積
            self.spans.clear();
            self.span_start = (self.elapsed_ms, self.total);
            self.span_peak = self.now;
            return false;
        }
        self.elapsed_ms += step;
        for (total, rate) in self.total.iter_mut().zip(self.now) {
            *total += rate as f64 * step as f64 / 1_000.0;
        }
        let (since_ms, since) = self.span_start;
        let span = self.elapsed_ms - since_ms;
        if span >= SPAN_MS {
            if self.spans.len() == SPANS_LEN {
                self.spans.pop_front();
            }
            let average = |i: usize| ((self.total[i] - since[i]) * 1_000.0 / span as f64) as f32;
            self.spans.push_back(Span {
                average: [average(0), average(1)],
                peak: self.span_peak.map(|rate| rate as f32),
            });
            self.span_start = (self.elapsed_ms, self.total);
            self.span_peak = self.now;
        }
        let told = (
            self.elapsed_ms / 60_000,
            [self.total_text(0), self.total_text(1)],
        );
        let changed = self.told != told;
        self.told = told;
        changed
    }

    /// 開始顯示以來的最高速率。
    pub const fn peak(&self, lane: usize) -> u64 {
        self.peak[lane]
    }

    /// 開始顯示以來的平均速率。
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    pub fn average(&self, lane: usize) -> u64 {
        if self.elapsed_ms == 0 {
            self.now[lane]
        } else {
            (self.total[lane] * 1_000.0 / self.elapsed_ms as f64).round() as u64
        }
    }

    /// 開始顯示以來的累計「1.20 GB」。
    pub fn total_text(&self, lane: usize) -> String {
        amount(self.total[lane])
    }

    /// 「記錄 1 小時 12 分」：平均、最高與累計涵蓋的時間。不到一分鐘時走勢圖上已經寫明，不重複。
    pub fn span_text(&self) -> Option<String> {
        Some(match self.elapsed_ms / 60_000 {
            0 => return None,
            minutes @ 1..60 => format!("記錄 {minutes} 分鐘"),
            minutes if minutes < 24 * 60 => {
                format!("記錄 {} 小時 {} 分", minutes / 60, minutes % 60)
            }
            minutes => format!("記錄 {} 天 {} 小時", minutes / 1_440, minutes % 1_440 / 60),
        })
    }

    /// 過去 15 分鐘每 20 秒的最高速率，最後一點是還沒過完的這一格；
    /// 因此不會低於旁邊 45 秒走勢的峰值。累積不到 3 分鐘時為 `None`。
    #[allow(clippy::cast_precision_loss)]
    fn long_peaks(&self, lane: usize) -> Option<Vec<f32>> {
        if self.spans.len() < MIN_SPANS {
            return None;
        }
        let past = self.spans.iter().map(|span| span.peak[lane]);
        let skip = (self.spans.len() + 1).saturating_sub(SPANS_LEN);
        let now = self.span_peak[lane] as f32;
        Some(past.skip(skip).chain([now]).collect())
    }

    /// 過去 15 分鐘的走勢與其中的最高值；累積不到 3 分鐘時為 `None`。
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn long_chart(&self) -> Option<(UiNode, u64)> {
        let lanes = [self.long_peaks(0)?, self.long_peaks(1)?];
        let top = lanes.iter().flatten().copied().fold(0.0, f32::max);
        let [points, secondary] = lanes.map(|rates| {
            let mut line = vec![NO_SAMPLE; SPANS_LEN.saturating_sub(rates.len())];
            line.extend(rates);
            line
        });
        let chart = UiNode::Sparkline {
            points,
            secondary: Some(secondary),
            auto_scale: true,
            color: SemanticColor::Accent,
        }
        .with_grid_lines(3);
        Some((chart, top.round() as u64))
    }

    /// 過去 15 分鐘一個方向的（最高、平均）；累積不到 3 分鐘時為 `None`。
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub fn long_stats(&self, lane: usize) -> Option<(u64, u64)> {
        let top = self.long_peaks(lane)?.into_iter().fold(0.0, f32::max);
        let sum: f32 = self.spans.iter().map(|span| span.average[lane]).sum();
        let average = sum / self.spans.len() as f32;
        Some((top.round() as u64, average.round() as u64))
    }
}

/// 傳輸量「1.20 GB」：以 1024 進位，三位有效數字。
fn amount(bytes: f64) -> String {
    let rate = Rate::three_digits(bytes, 1024.0, &["KB", "MB", "GB", "TB"]);
    format!("{} {}", rate.number, rate.unit)
}

/// 走勢圖的一格：該秒內的最高值。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Slot {
    inbound: f32,
    outbound: f32,
    /// 忙碌程度 (0–1)；沒有讀數時為 `None`
    level: Option<f32>,
}

/// 兩個方向最近的速率歷史：每秒一格，與批次到達的頻率無關。
#[derive(Debug)]
pub struct FlowHistory {
    slots: VecDeque<Slot>,
    /// 最後一格的時間（Unix 秒）
    last_sec: u64,
    /// 目前的版面顯示最近幾秒；峰值也只計這幾秒
    visible: Cell<usize>,
    /// 目前的版面有累計與記錄時間：這些文字改變時也要重繪
    detailed: Cell<bool>,
    /// 開始顯示以來的統計
    pub session: Session,
}

impl Default for FlowHistory {
    fn default() -> Self {
        Self {
            slots: VecDeque::new(),
            last_sec: 0,
            visible: Cell::new(HISTORY_LEN),
            detailed: Cell::new(false),
            session: Session::default(),
        }
    }
}

impl FlowHistory {
    /// 記錄一筆速率；走勢圖形狀或統計文字因此改變時回傳 `true`。
    ///
    /// 遙測速率是自上次採樣以來的平均值，所以中間缺漏的秒數以這一筆補上；
    /// 缺漏達整個視窗時重新開始。
    #[allow(clippy::cast_precision_loss)]
    pub fn record(
        &mut self,
        timestamp_ms: u64,
        inbound: u64,
        outbound: u64,
        level: Option<f32>,
    ) -> bool {
        let told = self.session.record(timestamp_ms, inbound, outbound) && self.detailed.get();
        let sec = timestamp_ms / 1000;
        let value = Slot {
            inbound: inbound as f32,
            outbound: outbound as f32,
            level,
        };
        let elapsed = sec.saturating_sub(self.last_sec);
        if elapsed >= HISTORY_LEN as u64 || self.last_sec > sec + CLOCK_STEP_TOLERANCE_SECS {
            self.slots.clear();
        } else if elapsed == 0 {
            if let Some(slot) = self.slots.back_mut() {
                let raised = Slot {
                    inbound: slot.inbound.max(value.inbound),
                    outbound: slot.outbound.max(value.outbound),
                    level: match (slot.level, level) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    },
                };
                return std::mem::replace(slot, raised) != raised || told;
            }
        }
        let was_flat = self.looks_flat();
        let missing = if self.slots.is_empty() { 1 } else { elapsed };
        for _ in 0..missing {
            if self.slots.len() == HISTORY_LEN {
                self.slots.pop_front();
            }
            self.slots.push_back(value);
        }
        self.last_sec = sec;
        !(was_flat && self.looks_flat()) || told
    }

    /// 清空歷史。
    pub fn clear(&mut self) {
        self.slots.clear();
        self.session = Session::default();
    }

    /// 已涵蓋的秒數。
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// 開始產生這個尺寸的版面。
    pub fn begin_frame(&self, size: WidgetSize) {
        self.visible.set(visible_secs(size));
        self.detailed.set(matches!(
            size,
            WidgetSize::Tall2x4
                | WidgetSize::Medium4x2
                | WidgetSize::Large4x4
                | WidgetSize::XLarge6x4
        ));
    }

    /// 走勢圖與峰值涵蓋的秒數。
    pub fn window_secs(&self) -> usize {
        self.visible.get()
    }

    /// 畫面上的格子（由舊到新）。
    fn shown(&self) -> impl Iterator<Item = &Slot> {
        let hidden = self.slots.len().saturating_sub(self.visible.get());
        self.slots.iter().skip(hidden)
    }

    /// 已經畫滿而且兩條線都是水平線：再推進一格畫面也不會變。
    fn looks_flat(&self) -> bool {
        self.slots.len() >= self.visible.get()
            && self
                .slots
                .back()
                .is_some_and(|last| self.shown().all(|slot| slot == last))
    }

    /// 固定點數的一條線：還沒發生的時間在前面補 [`NO_SAMPLE`]，新的資料由右邊滑進來。
    /// 補的點不列入 [`Self::peak`]；沒有任何讀數時為空（只畫格線）。
    fn line(&self, pick: impl Fn(&Slot) -> f32) -> Vec<f32> {
        if self.slots.is_empty() {
            return Vec::new();
        }
        let padding = self.visible.get().saturating_sub(self.slots.len());
        std::iter::repeat_n(NO_SAMPLE, padding)
            .chain(self.shown().map(pick))
            .collect()
    }

    fn max(&self) -> f32 {
        self.shown().fold(0.0_f32, |acc, slot| {
            acc.max(slot.inbound).max(slot.outbound)
        })
    }

    /// 畫面上這段期間兩個方向的最大速率，也就是走勢圖頂端代表的速率；尚無資料時為 `None`。
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn peak(&self) -> Option<u64> {
        (!self.slots.is_empty()).then(|| self.max().round() as u64)
    }

    /// 一個方向在畫面上這段期間的最大速率。
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn lane_peak(&self, lane: usize) -> Option<u64> {
        self.shown()
            .map(|slot| [slot.inbound, slot.outbound][lane.min(1)])
            .reduce(f32::max)
            .map(|peak| peak.round() as u64)
    }

    /// 一個方向在畫面上這段期間的平均速率。
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub fn lane_average(&self, lane: usize) -> Option<u64> {
        let count = self.shown().count();
        let sum: f32 = self
            .shown()
            .map(|slot| [slot.inbound, slot.outbound][lane.min(1)])
            .sum();
        (count > 0).then(|| (sum / count as f32).round() as u64)
    }

    /// 雙線走勢圖：主線為讀取／下載，次線為寫入／上傳。
    pub fn chart(&self) -> UiNode {
        UiNode::Sparkline {
            points: self.line(|slot| slot.inbound),
            secondary: Some(self.line(|slot| slot.outbound)),
            auto_scale: true,
            color: SemanticColor::Accent,
        }
        .with_grid_lines(3)
    }

    /// 忙碌程度的走勢圖，縱軸固定為 0–100%；從來沒有讀數時為 `None`。
    pub fn level_chart(&self, color: SemanticColor) -> Option<UiNode> {
        self.shown().find_map(|slot| slot.level)?;
        let mut last = NO_SAMPLE;
        let mut points = self.line(|_| NO_SAMPLE);
        let start = points.len() - self.shown().count();
        for (point, slot) in points.iter_mut().skip(start).zip(self.shown()) {
            // 中途沒有回報的一格沿用上一次的讀數
            last = slot.level.unwrap_or(last);
            *point = last;
        }
        Some(
            UiNode::Sparkline {
                points,
                secondary: None,
                auto_scale: false,
                color,
            }
            .with_grid_lines(3),
        )
    }

    /// 畫面上這段期間的最高忙碌程度 (0–1)。
    pub fn level_peak(&self) -> Option<f32> {
        self.shown().filter_map(|slot| slot.level).reduce(f32::max)
    }

    /// 兩張分開的走勢圖（讀取／下載在前），共用同一刻度：版面只寫一個峰值時用。
    pub fn lane_charts(&self) -> [UiNode; 2] {
        self.lanes([self.max(); 2])
    }

    /// 兩張分開的走勢圖，各用自己的刻度：旁邊各自寫明最高速度，較慢的一方才看得出起伏。
    pub fn own_scale_charts(&self) -> [UiNode; 2] {
        let peak = |pick: fn(&Slot) -> f32| self.shown().map(pick).fold(0.0, f32::max);
        self.lanes([peak(|slot| slot.inbound), peak(|slot| slot.outbound)])
    }

    fn lanes(&self, peaks: [f32; 2]) -> [UiNode; 2] {
        // 頂端保留 15% 留白，與引擎自動縮放一致
        let [first, second] = peaks.map(|peak| (peak * 1.15).max(0.001));
        let lane = |pick: fn(&Slot) -> f32, top: f32, color| {
            UiNode::Sparkline {
                points: self.line(|slot| (pick(slot) / top).clamp(0.0, 1.0)),
                secondary: None,
                auto_scale: false,
                color,
            }
            // 還沒有任何讀數時以格線保留圖的位置
            .with_grid_lines(if self.slots.is_empty() { 3 } else { 0 })
        };
        [
            lane(|slot| slot.inbound, first, SemanticColor::Accent),
            lane(|slot| slot.outbound, second, SemanticColor::Success),
        ]
    }
}

/// 卡片標題。
pub fn title(content: impl Into<String>) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size: FONT_BODY_MIN_DIP,
        weight: 600,
        color: SemanticColor::Secondary,
        tabular_nums: false,
        ellipsis: true,
    }
}

/// 次要說明 (12 DIP)。
pub fn secondary(content: impl Into<String>) -> UiNode {
    colored(content, FONT_SECONDARY_MIN_DIP, SemanticColor::Secondary)
}

/// 輔助標註 (11.5 DIP)。
pub fn note(content: impl Into<String>) -> UiNode {
    UiNode::caption(content, FONT_CAPTION_MIN_DIP, true)
}

/// 走勢圖頂端代表的速率與它涵蓋的秒數；數字不可截斷，寬度不足時由標題省略。
pub fn peak_note(peak: &Rate, secs: usize) -> UiNode {
    UiNode::Text {
        content: format!("過去 {secs} 秒 · 峰值 {}", peak.text()),
        size: FONT_CAPTION_MIN_DIP,
        weight: 500,
        color: SemanticColor::Tertiary,
        tabular_nums: true,
        ellipsis: false,
    }
}

/// 指定字級與顏色的單行文字。
pub fn colored(content: impl Into<String>, size: f32, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight: 500,
        color,
        tabular_nums: true,
        ellipsis: true,
    }
}

/// 直欄（無內距）。
pub fn column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 橫列（無內距，內容垂直置中）。
pub fn row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 標題列：左為標題，右為選填的標註；標題太長時由標題省略，標註保持完整。
pub fn header(title_node: UiNode, trailing: Option<UiNode>) -> UiNode {
    let mut children = vec![column(0.0, vec![title_node]).with_flex_share(1.0)];
    children.extend(trailing);
    row(CARD_GAP_COMPACT_DIP, children)
}

/// 「標籤 …… 數值」明細列。
pub fn detail_row(label: &str, value: impl Into<String>) -> UiNode {
    let mut value = value.into();
    if value == "--" {
        // 「--」在內建字型裡特別窄：加上不換行空格，換成等寬字型時才放得下
        value.insert(0, '\u{a0}');
    }
    row(
        CARD_GAP_COMPACT_DIP,
        vec![
            secondary(label),
            UiNode::Spacer,
            UiNode::Text {
                content: value,
                size: FONT_SECONDARY_MIN_DIP,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: true,
                ellipsis: false,
            },
        ],
    )
}

/// 大數字與單位：單位約 0.45 倍字級，貼齊數字基線。
///
/// 橫列只能垂直置中，因此在單位上方墊一段留白，把它推到數字的基線。
pub fn big_number(number: &str, unit: &str, size: f32) -> UiNode {
    let mut children = number_and_unit(number, unit, size, None);
    children.push(UiNode::Spacer);
    row((size * 0.14).max(4.0), children)
}

/// [`big_number`] 的數字與單位，不含靠左的彈性間隔。
/// `unit_width` 為單位的固定欄寬，單位在其中靠右：表格裡的大數字才對得齊下方各列的右緣。
pub fn number_and_unit(
    number: &str,
    unit: &str,
    size: f32,
    unit_width: Option<f32>,
) -> Vec<UiNode> {
    let unit_size = (size * 0.45).round().max(FONT_SECONDARY_MIN_DIP);
    // 基線約在行中央下方 0.35 倍字級：置中後兩者的落差要以兩倍的留白補上
    let lift = UiNode::VStack {
        gap: 0.0,
        padding: 0.35 * (size - unit_size),
        children: Vec::new(),
    };
    let unit_text = colored(unit, unit_size, SemanticColor::Secondary);
    let unit_slot = match unit_width {
        Some(width) => {
            let line = row(0.0, vec![UiNode::Spacer, unit_text]);
            column(0.0, vec![lift, line]).with_width(width)
        }
        None => column(0.0, vec![lift, unit_text]),
    };
    let number_node = UiNode::Text {
        content: number.to_string(),
        size,
        weight: 500,
        color: SemanticColor::Primary,
        tabular_nums: true,
        ellipsis: false,
    };
    let mut children = vec![if number == "--" {
        number_node.with_width((size * 0.95).ceil())
    } else {
        number_node
    }];
    if !unit.is_empty() {
        children.push(unit_slot);
    }
    children
}

/// 方向箭頭；沒有資料時為三級灰。
pub fn arrow(flow: Flow, rate: &Rate) -> UiNode {
    UiNode::Text {
        content: flow.icon.to_string(),
        size: FONT_SECONDARY_MIN_DIP,
        weight: 600,
        color: if rate.is_none() {
            SemanticColor::Tertiary
        } else {
            flow.color
        },
        tabular_nums: false,
        ellipsis: false,
    }
}

/// 一個方向的焦點速率：標籤列在上、大數字在下（兩個節點，直接放進直欄）。
pub fn flow_hero(flow: Flow, rate: &Rate, size: f32) -> Vec<UiNode> {
    vec![
        row(
            4.0,
            vec![arrow(flow, rate), secondary(flow.label), UiNode::Spacer],
        ),
        big_number(&rate.number, rate.unit, size),
    ]
}

/// 一個方向的焦點速率，箭頭與數字同一列；放不下名稱列的小卡片使用。
pub fn flow_line_hero(flow: Flow, rate: &Rate, size: f32) -> UiNode {
    row(
        5.0,
        vec![arrow(flow, rate), big_number(&rate.number, rate.unit, size)],
    )
}

/// 一個方向的單行速率「↑ 寫入 3.50 MB/s」。
pub fn flow_line(flow: Flow, rate: &Rate) -> UiNode {
    row(
        4.0,
        vec![
            arrow(flow, rate),
            secondary(format!("{} {}", flow.label, rate.text()).trim_end()),
            UiNode::Spacer,
        ],
    )
}

/// 固定寬度的數據欄 + 佔滿其餘寬度的內容；整列填滿剩餘高度。
pub fn side_and_main(width: f32, gap: f32, side: Vec<UiNode>, main: Vec<UiNode>) -> UiNode {
    row(
        gap,
        vec![
            column(2.0, side).with_width(width),
            column(CARD_GAP_COMPACT_DIP, main).with_flex_share(1.0),
        ],
    )
    // 在直欄中只影響高度分配：讓這一列取得標題以外的全部高度
    .with_flex_share(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 累計、平均與最高只算有資料的時間；中斷的時間不補。
    #[test]
    fn session_counts_only_the_time_with_data() {
        let mut session = Session::default();
        for second in 0..=10 {
            session.record(second * 1_000, 1_000, 100);
        }
        // 中斷一小時後恢復
        session.record(3_610_000, 4_000, 0);
        assert_eq!(session.elapsed_ms, 10_000);
        assert_eq!(session.peak(0), 4_000);
        assert_eq!([session.average(0), session.average(1)], [1_000, 100]);
    }

    /// 三段更新速度與 Windows 省電模式（每 3 秒）：累計、平均、記錄時間與走勢長度都相同。
    #[test]
    fn every_update_rate_counts_the_same_time_and_bytes() {
        for period_ms in [500, 1_000, 2_000, 3_000_u64] {
            let mut flow = FlowHistory::default();
            for beat in 0..=60_000 / period_ms {
                flow.record(1_000_000 + beat * period_ms, 1_000, 100, None);
            }
            assert_eq!(flow.session.elapsed_ms, 60_000, "{period_ms}");
            assert!((flow.session.total[0] - 60_000.0).abs() < 1.0);
            assert_eq!(flow.session.average(0), 1_000);
            assert_eq!(flow.slots.len(), HISTORY_LEN);

            let mut short = FlowHistory::default();
            for beat in 0..=12_000 / period_ms {
                short.record(1_000_000 + beat * period_ms, 1_000, 100, None);
            }
            assert_eq!(short.slots.len(), 13, "{period_ms}");
        }
    }

    /// 累積滿 3 分鐘才有較長的走勢；點數固定，前面沒有資料的部分留白。
    #[test]
    fn long_chart_waits_for_three_minutes() {
        let mut session = Session::default();
        for second in 0..175 {
            session.record(second * 1_000, 500, 5);
        }
        assert!(session.long_chart().is_none() && session.long_stats(0).is_none());
        for second in 175..=1_200 {
            session.record(second * 1_000, 500, 5);
        }
        assert_eq!(session.spans.len(), SPANS_LEN);
        assert_eq!(session.long_stats(0), Some((500, 500)));
        // 短暫的高峰立刻算進最高值，不會低於 45 秒走勢的峰值
        session.record(1_201_000, 9_000, 5);
        assert_eq!(session.long_stats(0), Some((9_000, 500)));
        let (chart, top) = session.long_chart().expect("long enough");
        assert_eq!(top, 9_000);
        assert_eq!(crate::test_support::charts(&chart)[0].len(), SPANS_LEN);
    }
}
