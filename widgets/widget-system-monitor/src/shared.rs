//! 五個模式共用的排版零件、數字格式與警示色階。
//!
//! 走勢圖一律經 [`trend_block`] 或 [`chart`] 建立，旁邊的欄位一律以 [`fixed_column`]
//! 或 [`flex_column`] 建立：欄寬不看內容長度，數值從 9% 變成 100% 時走勢圖不會移動。

use deskkit_sdk::{
    CARD_PADDING_DIP, FONT_CAPTION_MIN_DIP, FlatNodeKind, FlatUiNode, JustifyMode, SemanticColor,
    UiNode, WidgetSize,
};

use crate::history::History;

/// 標題字級 (DIP)。
pub const TITLE_SIZE: f32 = 13.0;
/// 標籤與數值列的字級 (DIP)。
pub const LABEL_SIZE: f32 = 12.0;

/// 警示門檻：達 `danger` 為紅色、達 `warning` 為橘色，其餘為強調色。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Levels {
    /// 警示紅的起點（%）
    pub danger: f32,
    /// 警告橘的起點（%）
    pub warning: f32,
}

impl Levels {
    /// 圖表與進度條的顏色。
    #[must_use]
    pub fn color(self, pct: f32) -> SemanticColor {
        if pct >= self.danger {
            SemanticColor::Danger
        } else if pct >= self.warning {
            SemanticColor::Warning
        } else {
            SemanticColor::Accent
        }
    }

    /// 焦點數字的顏色：正常時為主要文字色，需要注意時才上色。
    #[must_use]
    pub fn text_color(self, pct: f32) -> SemanticColor {
        match self.color(pct) {
            SemanticColor::Accent => SemanticColor::Primary,
            other => other,
        }
    }
}

/// 解析 50–99 的門檻設定；無法解析時維持原值。
pub fn read_threshold(value: &str, target: &mut f32) {
    if let Ok(parsed) = value.parse::<f32>() {
        if parsed.is_finite() {
            *target = parsed.clamp(50.0, 99.0);
        }
    }
}

/// 解析布林設定。
#[must_use]
pub fn read_bool(value: &str) -> bool {
    value == "true" || value == "1"
}

/// 整數百分比（`40%`）。
#[must_use]
pub fn percent(pct: f32) -> String {
    format!("{:.0}%", pct.clamp(0.0, 100.0))
}

/// 時脈（`3.80 GHz`）；未知時為 `None`。
#[must_use]
pub fn clock(mhz: u32) -> Option<String> {
    (mhz > 0).then(|| format!("{:.2} GHz", f64::from(mhz) / 1000.0))
}

/// 攝氏溫度（`52°C`）。
#[must_use]
pub fn celsius(value: f32) -> String {
    format!("{value:.0}°C")
}

const MIB: f64 = 1024.0 * 1024.0;
const GIB: f64 = MIB * 1024.0;
/// 進位後會顯示成「1.0 GB」「100 GB」的起點：在這之前換單位，不出現「1024 MB」「100.0 GB」。
const GB_FROM: f64 = MIB * 1023.5;
const WHOLE_GB_FROM: f64 = GIB * 99.95;

/// 收斂到畫面顯示的精細度（GB 一位小數、MB 整數）：看不見的差異不算改變。
#[must_use]
pub fn display_bytes(bytes: u64) -> u64 {
    #[allow(clippy::cast_precision_loss)]
    let value = bytes as f64;
    let unit = if value >= WHOLE_GB_FROM {
        GIB
    } else if value >= GB_FROM {
        GIB / 10.0
    } else {
        MIB
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rounded = ((value / unit).round() * unit).ceil() as u64;
    rounded
}

/// 收斂到整數百分比；無效數值視為 0。
#[must_use]
pub fn whole_pct(pct: f32) -> f32 {
    if pct.is_finite() {
        pct.clamp(0.0, 100.0).round()
    } else {
        0.0
    }
}

/// 時脈收斂到畫面顯示的 0.01 GHz。
#[must_use]
pub const fn display_mhz(mhz: u32) -> u32 {
    mhz.saturating_add(5) / 10 * 10
}

/// 易讀容量（二進位換算，依 Windows 慣例標示 GB / MB）。
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let value = bytes as f64;
    if value >= WHOLE_GB_FROM {
        format!("{:.0} GB", value / GIB)
    } else if value >= GB_FROM {
        format!("{:.1} GB", value / GIB)
    } else {
        format!("{:.0} MB", value / MIB)
    }
}

/// 共用單位的「已用 / 總量」（`19.2 / 32.0 GB`；總量達 100 GB 時不帶小數）。
#[must_use]
pub fn format_pair(used: u64, total: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let (used, total) = (used as f64 / GIB, total as f64 / GIB);
    if total >= 100.0 {
        format!("{used:.0} / {total:.0} GB")
    } else {
        format!("{used:.1} / {total:.1} GB")
    }
}

/// `part / total` 的比例；總量為 0 時為 0。
#[must_use]
pub fn ratio_of(part: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let ratio = (part as f64 / total as f64) as f32;
    ratio.clamp(0.0, 1.0)
}

/// 卡片標題用的顯示卡短名：去掉廠商與商標字樣，窄卡片才放得下型號。
#[must_use]
pub fn short_adapter_name(raw: &str) -> String {
    let mut name = raw.replace("(R)", "").replace("(TM)", "");
    for prefix in ["NVIDIA ", "GeForce ", "AMD ", "Intel "] {
        if let Some(rest) = name.trim_start().strip_prefix(prefix) {
            name = rest.to_string();
        }
    }
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = name.strip_suffix(" GPU").unwrap_or(&name);
    if name.is_empty() || name == "GPU" || name.starts_with("Microsoft Basic") {
        "顯示卡".to_string()
    } else {
        name.to_string()
    }
}

/// 比例四捨五入到整數百分比：圖形與旁邊的數字一致，看不見的細微變動也不會觸發重繪。
fn whole_percent(ratio: f32) -> f32 {
    if ratio.is_finite() {
        (ratio.clamp(0.0, 1.0) * 100.0).round() / 100.0
    } else {
        0.0
    }
}

/// 完整指定樣式的文字。
#[must_use]
pub fn text(content: impl Into<String>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis: true,
    }
}

/// 不省略的等寬數值。
#[must_use]
pub fn number(content: impl Into<String>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis: false,
    }
}

/// 卡片標題。
#[must_use]
pub fn title(content: impl Into<String>) -> UiNode {
    text(content, TITLE_SIZE, 600, SemanticColor::Secondary)
}

/// 焦點大數字。
#[must_use]
pub fn hero(content: impl Into<String>, size: f32, color: SemanticColor) -> UiNode {
    number(content, size, 500, color)
}

/// 輔助說明。
#[must_use]
pub fn note(content: impl Into<String>) -> UiNode {
    text(content, LABEL_SIZE, 400, SemanticColor::Secondary)
}

/// 圖表說明等最低層級的文字。
#[must_use]
pub fn caption(content: impl Into<String>) -> UiNode {
    text(content, FONT_CAPTION_MIN_DIP, 500, SemanticColor::Tertiary)
}

/// 直欄。
#[must_use]
pub fn stack(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 橫列。
#[must_use]
pub fn row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 固定寬度的直欄。
#[must_use]
pub fn fixed_column(width: f32, gap: f32, children: Vec<UiNode>) -> UiNode {
    stack(gap, children).with_width(width)
}

/// 平分剩餘寬度的直欄（不看內容長度）。
#[must_use]
pub fn flex_column(gap: f32, children: Vec<UiNode>) -> UiNode {
    stack(gap, children).with_flex_share(1.0)
}

/// 整張卡片：由上而下。
#[must_use]
pub fn card(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: CARD_PADDING_DIP,
        children,
    }
}

/// 整張卡片：左右分欄。
#[must_use]
pub fn split_card(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: CARD_PADDING_DIP,
        children,
    }
}

/// 沒有資料時卡片保留的骨架；字串是照常顯示、但沒有數值的項目名稱。
#[derive(Debug, Clone, Copy)]
pub enum Blank<'a> {
    /// 空的圓環
    Ring(&'a [&'a str]),
    /// 每個項目一個空的圓環
    Rings(&'a [&'a str]),
    /// 只有格線的走勢圖
    Chart(&'a [&'a str]),
    /// 每個項目一條空的軌道（名稱可為空字串）
    Tracks(&'a [&'a str]),
}

/// 沒有資料時說明文字的字級 (DIP)。
const MESSAGE_SIZE: f32 = 15.0;

/// 走勢圖位置的空格線。
fn blank_grid() -> UiNode {
    UiNode::Sparkline {
        points: Vec::new(),
        secondary: None,
        auto_scale: false,
        color: SemanticColor::Tertiary,
    }
    .with_grid_lines(3)
}

fn blank_ring(label: &str) -> UiNode {
    ring(label, 0.0, String::new(), SemanticColor::Tertiary)
}

/// 每個項目一個空的圓環，等寬並排。
fn blank_rings(names: &[&str]) -> UiNode {
    row(
        16.0,
        names
            .iter()
            .map(|name| flex_column(0.0, vec![blank_ring(name)]))
            .collect(),
    )
}

/// 一條空的軌道；有名稱時在左側。
fn blank_track(name: &str) -> UiNode {
    let empty = flex_column(0.0, vec![bar(0.0, SemanticColor::Tertiary)]);
    if name.is_empty() {
        row(0.0, vec![empty])
    } else {
        row(
            8.0,
            vec![stack(0.0, vec![note(name)]).with_width(32.0), empty],
        )
    }
}

/// 只有名稱、沒有數值的項目列。
fn blank_labels(names: &[&str]) -> Vec<UiNode> {
    names
        .iter()
        .map(|name| stat_row(name, String::new(), LABEL_SIZE))
        .collect()
}

/// 沒有可顯示的資料時的卡片：與有資料時相同的骨架（標題、空的圖形、項目名稱）加一行說明，沒有任何數值。
#[must_use]
pub fn empty_card(size: WidgetSize, heading: &str, message: &str, blank: Blank<'_>) -> UiNode {
    let says = |prefix: &str, size| {
        text(
            format!("{prefix}{message}"),
            size,
            500,
            SemanticColor::Secondary,
        )
    };
    let track = |name: &&str| blank_track(name);
    let (names, graphic) = match blank {
        Blank::Ring(names) => (names, blank_ring("")),
        Blank::Rings(names) => (&[][..], blank_rings(names)),
        Blank::Chart(names) => (names, blank_grid()),
        Blank::Tracks(names) => (
            &[][..],
            stack(4.0, spread(names.iter().map(track).collect())),
        ),
    };
    match (size, blank) {
        (
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4,
            Blank::Ring(_),
        ) => card(
            4.0,
            vec![title(heading), graphic, says("[center]", TITLE_SIZE)],
        ),
        (
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4,
            Blank::Rings(names),
        ) => empty_card(size, heading, message, Blank::Tracks(names)),
        (
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4,
            Blank::Tracks(names),
        ) => {
            let mut children = vec![title(heading), says("", MESSAGE_SIZE), UiNode::Spacer];
            children.extend(names.iter().take(3).map(track));
            card(4.0, children)
        }
        (WidgetSize::Medium4x2, Blank::Ring(_)) => {
            let mut right = vec![title(heading), says("", MESSAGE_SIZE), UiNode::Spacer];
            right.extend(blank_labels(names));
            split_card(
                20.0,
                vec![
                    fixed_column(120.0, 0.0, vec![graphic]),
                    flex_column(6.0, right),
                ],
            )
        }
        (WidgetSize::Medium4x2, Blank::Rings(_)) => card(
            6.0,
            vec![
                row(
                    8.0,
                    vec![title(heading), UiNode::Spacer, says("", TITLE_SIZE)],
                ),
                stack(0.0, vec![graphic]),
            ],
        ),
        (
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4,
            Blank::Chart(_),
        ) => card(4.0, vec![title(heading), says("", MESSAGE_SIZE), graphic]),
        (WidgetSize::Medium4x2, _) => split_card(
            18.0,
            vec![
                fixed_column(122.0, 4.0, vec![title(heading), says("", MESSAGE_SIZE)]),
                flex_column(0.0, vec![graphic]),
            ],
        ),
        (WidgetSize::Large4x4, _) => {
            let mut children = vec![title(heading), says("", MESSAGE_SIZE), graphic];
            if !names.is_empty() {
                children.push(UiNode::divider());
                children.push(stack(7.0, blank_labels(names)));
            }
            card(10.0, children)
        }
        (WidgetSize::XLarge6x4, _) => {
            let mut left = vec![title(heading), says("", MESSAGE_SIZE), UiNode::Spacer];
            left.extend(blank_labels(names));
            split_card(
                18.0,
                vec![
                    fixed_column(186.0, 8.0, left),
                    UiNode::v_divider(),
                    flex_column(0.0, vec![graphic]),
                ],
            )
        }
    }
}

/// 標題在左、說明在右的標頭列；沒有說明時只有標題。
#[must_use]
pub fn header(heading: impl Into<String>, detail: Option<String>) -> UiNode {
    match detail.filter(|d| !d.is_empty()) {
        Some(detail) => row(
            8.0,
            vec![
                title(heading),
                UiNode::Spacer,
                number(detail, LABEL_SIZE, 500, SemanticColor::Secondary),
            ],
        ),
        None => title(heading),
    }
}

/// 「標籤 …… 數值」列。
#[must_use]
pub fn stat_row(label: &str, value: impl Into<String>, size: f32) -> UiNode {
    row(
        8.0,
        vec![
            text(label, size, 400, SemanticColor::Secondary),
            UiNode::Spacer,
            number(value, size, 500, SemanticColor::Primary),
        ],
    )
}

/// 只有圖形的橫條。
#[must_use]
pub fn bar(ratio: f32, color: SemanticColor) -> UiNode {
    UiNode::ProgressBar {
        label: String::new(),
        ratio: whole_percent(ratio),
        value_text: String::new(),
        color,
    }
}

/// 「標籤 …… 數值」加橫條。
#[must_use]
pub fn meter(
    label: &str,
    value: impl Into<String>,
    ratio: f32,
    color: SemanticColor,
    size: f32,
) -> UiNode {
    stack(0.0, vec![stat_row(label, value, size), bar(ratio, color)])
}

/// 使用率圓環。有負載時至少畫出 2% 的弧，避免只剩一顆圓點。
#[must_use]
pub fn ring(label: &str, pct: f32, value_text: String, color: SemanticColor) -> UiNode {
    let ratio = whole_percent(pct / 100.0);
    UiNode::RingGauge {
        label: label.to_string(),
        ratio: if ratio > 0.0 { ratio.max(0.02) } else { 0.0 },
        value_text,
        color,
    }
}

/// 固定 0–100% 刻度的走勢圖：低使用率就貼近圖底，不依峰值放大。
#[must_use]
pub fn chart(history: &History, color: SemanticColor, grid_lines: u8) -> UiNode {
    let mut points = history.points();
    // 只有第一筆讀數時畫成水平線，而不是角落的一顆圓點
    if let [only] = points[..] {
        points.push(only);
    }
    UiNode::Sparkline {
        points,
        secondary: None,
        auto_scale: false,
        color,
    }
    .with_grid_lines(grid_lines)
}

/// 走勢區塊：說明列（實際涵蓋時間與峰值）緊貼走勢圖上緣，走勢圖填滿其餘高度。
#[must_use]
pub fn trend_block(
    prefix: &str,
    history: &History,
    color: SemanticColor,
    grid_lines: u8,
) -> UiNode {
    // 還沒有任何讀數時沒有涵蓋時間與峰值可寫，只保留說明列的高度
    let (span, peak) = if history.points().is_empty() {
        (" ".to_string(), " ".to_string())
    } else {
        (
            format!("{prefix}{}", history.span()),
            format!("峰值 {}", percent(history.peak())),
        )
    };
    stack(
        4.0,
        vec![
            row(8.0, vec![caption(span), UiNode::Spacer, caption(peak)]),
            chart(history, color, grid_lines),
        ],
    )
}

/// 列與列之間插入彈性間隔，均分剩餘高度。
#[must_use]
pub fn spread(rows: Vec<UiNode>) -> Vec<UiNode> {
    let mut out = Vec::with_capacity(rows.len() * 2);
    for (idx, node) in rows.into_iter().enumerate() {
        if idx > 0 {
            out.push(UiNode::Spacer);
        }
        out.push(node);
    }
    out
}

/// 直欄中只含文字與橫條的區塊維持自然高度，剩餘高度全部留給圓環、走勢圖與彈性間隔。
///
/// 樹狀節點的容器預設都會伸展，不處理的話標題列與數據列會各自撐高，擠壓走勢圖。
/// 橫列一律由左排起、需要靠右時以彈性間隔推開；橫列中的橫列（數字加單位）只佔內容寬度。
pub fn settle_rows(nodes: &mut [FlatUiNode]) {
    let is_column =
        |nodes: &[FlatUiNode], idx: usize| matches!(nodes[idx].kind, FlatNodeKind::VStack);
    let parent_of =
        |nodes: &[FlatUiNode], idx: usize| nodes[idx].parent.and_then(|p| usize::try_from(p).ok());
    let mut stretches = vec![false; nodes.len()];
    // 子節點一定排在父節點之後：由後往前走一趟即可把伸展需求傳到最外層
    for idx in (0..nodes.len()).rev() {
        let parent = parent_of(nodes, idx).filter(|p| *p < idx);
        stretches[idx] |= match nodes[idx].kind {
            FlatNodeKind::RingGauge { .. } | FlatNodeKind::Sparkline { .. } => true,
            FlatNodeKind::Spacer => parent.is_some_and(|p| is_column(nodes, p)),
            _ => false,
        };
        if let (Some(p), true) = (parent, stretches[idx]) {
            stretches[p] = true;
        }
    }
    for (idx, stretch) in stretches.iter().enumerate() {
        let is_row = matches!(nodes[idx].kind, FlatNodeKind::HStack);
        if !is_row && !is_column(nodes, idx) {
            continue;
        }
        if is_row {
            nodes[idx].style.justify = JustifyMode::Start;
        }
        let Some(parent) = parent_of(nodes, idx).filter(|p| *p < idx) else {
            continue;
        };
        let natural = if is_column(nodes, parent) {
            !stretch
        } else {
            is_row && !nodes[idx].style.flex_basis_zero
        };
        if natural {
            nodes[idx].style.flex_grow = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn capacity_formats_follow_windows_units() {
        assert_eq!(format_bytes(512 * 1024 * 1024), "512 MB");
        assert_eq!(format_bytes(12 * GB + GB / 2), "12.5 GB");
        assert_eq!(format_bytes(128 * GB), "128 GB");
        assert_eq!(format_pair(4 * GB, 8 * GB), "4.0 / 8.0 GB");
        assert_eq!(format_pair(60 * GB, 128 * GB), "60 / 128 GB");
        assert!(ratio_of(5, 0).abs() < f32::EPSILON);
        assert_eq!(clock(2970).as_deref(), Some("2.97 GHz"));
        assert_eq!(clock(0), None);
    }

    /// 收斂後的數值必須顯示成相同的文字，否則畫面會與實際值不符。
    #[test]
    fn display_rounding_never_changes_the_text() {
        for step in 0..4_000_u64 {
            let bytes = step * 37 * 1024 * 1024 + step * 977;
            assert_eq!(format_bytes(display_bytes(bytes)), format_bytes(bytes));
        }
        for bytes in [GB - 1, GB - 600 * 1024, 100 * GB - 1, 100 * GB] {
            assert_eq!(format_bytes(display_bytes(bytes)), format_bytes(bytes));
        }
        assert_eq!(clock(display_mhz(3_796)), clock(3_796));
    }

    #[test]
    fn adapter_names_drop_vendor_noise_but_keep_the_model() {
        for (raw, short) in [
            ("NVIDIA GeForce RTX 4070 Laptop GPU", "RTX 4070 Laptop"),
            ("AMD Radeon(TM) Graphics", "Radeon Graphics"),
            ("Intel(R) UHD Graphics 770", "UHD Graphics 770"),
            ("RTX 4070", "RTX 4070"),
            ("Microsoft Basic Render Driver", "顯示卡"),
            ("GPU", "顯示卡"),
            ("  ", "顯示卡"),
        ] {
            assert_eq!(short_adapter_name(raw), short, "{raw}");
        }
    }

    #[test]
    fn thresholds_reject_bad_values_and_stay_in_range() {
        let mut value = 85.0;
        read_threshold("abc", &mut value);
        read_threshold("NaN", &mut value);
        assert!((value - 85.0).abs() < f32::EPSILON);
        read_threshold("10", &mut value);
        assert!((value - 50.0).abs() < f32::EPSILON);
    }

    #[test]
    fn text_rows_keep_their_height_and_charts_take_the_rest() {
        let tree = card(
            4.0,
            vec![
                header("標題", Some("右側".to_string())),
                trend_block("", &History::seconds(), SemanticColor::Accent, 2),
                meter("甲", "1", 0.5, SemanticColor::Accent, LABEL_SIZE),
            ],
        );
        let mut flat = tree.to_flat_nodes();
        settle_rows(&mut flat);
        let grow: Vec<f32> = flat
            .iter()
            .filter(|n| n.parent == Some(0))
            .map(|n| n.style.flex_grow)
            .collect();
        assert_eq!(grow, vec![0.0, 1.0, 0.0]);
    }
}
