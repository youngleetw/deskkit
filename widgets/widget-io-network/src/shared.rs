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
        Self::three_digits(bytes_per_sec as f64, 1024.0, ["KB/s", "MB/s", "GB/s"])
    }

    /// 位元速率：以 1000 進位的 `Kbps`／`Mbps`／`Gbps`。
    pub fn bits(bytes_per_sec: u64) -> Self {
        #[allow(clippy::cast_precision_loss)]
        Self::three_digits(bytes_per_sec as f64 * 8.0, 1000.0, ["Kbps", "Mbps", "Gbps"])
    }

    /// 三位有效數字：小於 10 兩位小數、小於 100 一位小數、其餘整數；達 1000 進下一級單位。
    fn three_digits(value: f64, base: f64, units: [&'static str; 3]) -> Self {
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

/// 兩個方向最近的速率歷史：每秒一格，與批次到達的頻率無關。
#[derive(Debug)]
pub struct FlowHistory {
    /// 每格為（讀取／下載、寫入／上傳）在該秒內的最高速率
    slots: VecDeque<(f32, f32)>,
    /// 最後一格的時間（Unix 秒）
    last_sec: u64,
    /// 目前的版面顯示最近幾秒；峰值也只計這幾秒
    visible: Cell<usize>,
}

impl Default for FlowHistory {
    fn default() -> Self {
        Self {
            slots: VecDeque::new(),
            last_sec: 0,
            visible: Cell::new(HISTORY_LEN),
        }
    }
}

impl FlowHistory {
    /// 記錄一筆速率；走勢圖形狀因此改變時回傳 `true`。
    ///
    /// 遙測速率是自上次採樣以來的平均值，所以中間缺漏的秒數以這一筆補上；
    /// 缺漏達整個視窗時重新開始。
    #[allow(clippy::cast_precision_loss)]
    pub fn record(&mut self, timestamp_ms: u64, inbound: u64, outbound: u64) -> bool {
        let sec = timestamp_ms / 1000;
        let value = (inbound as f32, outbound as f32);
        let elapsed = sec.saturating_sub(self.last_sec);
        if elapsed >= HISTORY_LEN as u64 || self.last_sec > sec + CLOCK_STEP_TOLERANCE_SECS {
            self.slots.clear();
        } else if elapsed == 0 {
            if let Some(slot) = self.slots.back_mut() {
                let raised = (slot.0.max(value.0), slot.1.max(value.1));
                return std::mem::replace(slot, raised) != raised;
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
        !(was_flat && self.looks_flat())
    }

    /// 清空歷史。
    pub fn clear(&mut self) {
        self.slots.clear();
    }

    /// 已涵蓋的秒數。
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// 開始產生這個尺寸的版面。
    pub fn begin_frame(&self, size: WidgetSize) {
        self.visible.set(visible_secs(size));
    }

    /// 走勢圖與峰值涵蓋的秒數。
    pub fn window_secs(&self) -> usize {
        self.visible.get()
    }

    /// 畫面上的格子（由舊到新）。
    fn shown(&self) -> impl Iterator<Item = &(f32, f32)> {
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
    fn line(&self, pick: impl Fn(&(f32, f32)) -> f32) -> Vec<f32> {
        if self.slots.is_empty() {
            return Vec::new();
        }
        let padding = self.visible.get().saturating_sub(self.slots.len());
        std::iter::repeat_n(NO_SAMPLE, padding)
            .chain(self.shown().map(pick))
            .collect()
    }

    fn max(&self) -> f32 {
        self.shown()
            .fold(0.0_f32, |acc, slot| acc.max(slot.0).max(slot.1))
    }

    /// 畫面上這段期間兩個方向的最大速率，也就是走勢圖頂端代表的速率；尚無資料時為 `None`。
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn peak(&self) -> Option<u64> {
        (!self.slots.is_empty()).then(|| self.max().round() as u64)
    }

    /// 雙線走勢圖：主線為讀取／下載，次線為寫入／上傳。
    pub fn chart(&self) -> UiNode {
        UiNode::Sparkline {
            points: self.line(|slot| slot.0),
            secondary: Some(self.line(|slot| slot.1)),
            auto_scale: true,
            color: SemanticColor::Accent,
        }
        .with_grid_lines(3)
    }

    /// 兩張分開的走勢圖（讀取／下載在前），共用同一刻度，較小的一方不會看起來同樣達到峰值。
    pub fn lane_charts(&self) -> [UiNode; 2] {
        // 頂端保留 15% 留白，與引擎自動縮放一致
        let top = (self.max() * 1.15).max(0.001);
        let lane = |pick: fn(&(f32, f32)) -> f32, color| {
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
            lane(|slot| slot.0, SemanticColor::Accent),
            lane(|slot| slot.1, SemanticColor::Success),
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
        content: format!("{secs} 秒峰值 {}", peak.text()),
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

/// 標題列：左為標題，右為選填的標註。
pub fn header(title_node: UiNode, trailing: Option<UiNode>) -> UiNode {
    let mut children = vec![title_node, UiNode::Spacer];
    children.extend(trailing);
    row(CARD_GAP_COMPACT_DIP, children)
}

/// 「標籤 …… 數值」明細列。
pub fn detail_row(label: &str, value: impl Into<String>) -> UiNode {
    row(
        CARD_GAP_COMPACT_DIP,
        vec![
            secondary(label),
            UiNode::Spacer,
            UiNode::Text {
                content: value.into(),
                size: FONT_SECONDARY_MIN_DIP,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: true,
                ellipsis: false,
            },
        ],
    )
}

/// 等寬統計格：標籤在上、數值在下；`trailing` 為兩行文字右側的按鈕，不影響數值與其他格對齊。
pub fn stat_cell(
    label: &str,
    value: impl Into<String>,
    size: f32,
    trailing: Option<UiNode>,
) -> UiNode {
    let value = UiNode::Text {
        content: value.into(),
        size,
        weight: 600,
        color: SemanticColor::Primary,
        tabular_nums: true,
        ellipsis: false,
    };
    let mut line = vec![column(2.0, vec![secondary(label), value])];
    line.extend(trailing);
    line.push(UiNode::Spacer);
    row(4.0, line).with_flex_share(1.0)
}

/// 大數字與單位：單位約 0.45 倍字級，貼齊數字基線。
///
/// 橫列只能垂直置中，因此在單位上方墊一個空白文字把它推到基線；小字級時落差不明顯，省略。
pub fn big_number(number: &str, unit: &str, size: f32) -> UiNode {
    let unit_size = (size * 0.45).round().max(FONT_SECONDARY_MIN_DIP);
    let unit_node = colored(unit, unit_size, SemanticColor::Secondary);
    let unit_slot = if size >= 28.0 {
        column(
            0.0,
            vec![UiNode::caption("", size * 0.346, false), unit_node],
        )
    } else {
        unit_node
    };
    let number_node = UiNode::Text {
        content: number.to_string(),
        size,
        weight: 500,
        color: SemanticColor::Primary,
        tabular_nums: true,
        ellipsis: false,
    };
    let mut children = vec![number_node];
    if !unit.is_empty() {
        children.push(unit_slot);
    }
    children.push(UiNode::Spacer);
    row((size * 0.14).max(4.0), children)
}

/// 方向箭頭；沒有資料時為三級灰。
fn arrow(flow: Flow, rate: &Rate) -> UiNode {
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

/// 兩個方向並列的焦點速率（兩欄等寬、同字級）。
pub fn flow_pair(flows: &[(Flow, Rate); 2], size: f32) -> UiNode {
    row(
        16.0,
        flows
            .iter()
            .map(|(flow, rate)| column(0.0, flow_hero(*flow, rate, size)).with_flex_share(1.0))
            .collect(),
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
