//! 卡面版面：把官方用量排成每個服務一個區塊。
//!
//! 小工具量不到文字的實際高度，因此以字級估算（[`line`]）決定要用多大的字與要省略哪些內容；
//! 估算略偏大，實際排版一定放得下。

use deskkit_sdk::time::LocalDateTime;
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_GAP_DIP, CARD_GAP_TIGHT_DIP, FONT_BODY_MIN_DIP,
    FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP, FlatNodeKind, FlatUiNode, SemanticColor, UiNode,
    WidgetSize,
};

use crate::data::{LiveUsage, PROVIDERS, Provider, ProviderUsage, Quota, Shown, Window};

/// 卡面百分比的語意：「剩餘」（預設）或「已用」；整張卡只用其中一種，不並列另一個數值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricMode {
    Remaining,
    Used,
}

impl MetricMode {
    const fn word(self) -> &'static str {
        match self {
            Self::Remaining => "剩",
            Self::Used => "已用",
        }
    }

    /// 依閱讀模式把「已用 %」轉成（百分比, 進度條顏色）：平時是服務的顏色，
    /// 剩餘低於 20% 轉橘、低於 10% 轉紅。
    pub const fn metric(self, used_pct: u8, base: SemanticColor) -> (u8, SemanticColor) {
        let left = 100u8.saturating_sub(used_pct);
        let color = if left < 10 {
            SemanticColor::Danger
        } else if left < 20 {
            SemanticColor::Warning
        } else {
            base
        };
        match self {
            Self::Remaining => (left, color),
            Self::Used => (used_pct, color),
        }
    }
}

/// 一次繪製需要的資料。
#[derive(Debug, Clone, Copy)]
pub struct View<'a> {
    pub usage: &'a LiveUsage,
    pub mode: MetricMode,
    pub now_ms: u64,
    pub tz_offset_min: Option<i32>,
}

/// 卡片外距 (DIP)：比一般小工具少一階，四個服務與名稱較長的兩欄額度才放得下。
const PADDING: f32 = 12.0;
/// 同一服務的兩欄額度之間 (DIP)。
const CELL_GAP: f32 = 12.0;
/// 差幾 DIP 才放得下兩欄時改用的間距。
const CELL_GAP_TIGHT: f32 = 8.0;
/// 6×4 左右兩欄之間 (DIP)，中間有一條垂直分隔線。
const COLUMN_GAP: f32 = 16.0;
/// 進度條佔用的高度 (DIP)：由 `RangeBar` 節點決定。
const BAR: f32 = 10.0;
/// 安靜列與頁尾的高度 (DIP)：由按鈕的最小高度決定。
const ROW: f32 = 24.0;
/// 區塊、分隔線與彈性間隔之間的距離 (DIP)。
const STACK_GAP: f32 = 1.0;
/// 兩個區塊之間至少佔用的高度：四段 [`STACK_GAP`] 加分隔線。
const SEPARATOR: f32 = STACK_GAP * 4.0 + 1.0;
/// 4×2 精簡列的名稱欄寬度 (DIP)：圖示加「Antigravity」。
const COMPACT_NAME_WIDTH: f32 = 92.0;
/// 一行文字的估計高度。
fn line(size: f32) -> f32 {
    // 每行各自進位，另加字型後援造成的差距
    (size * 1.36).ceil() + 1.0
}

/// 一段文字的估計寬度，以字級為單位：漢字與全形符號一個字寬，其餘取平均。
fn text_ems(text: &str) -> f32 {
    text.chars()
        .map(|c| match c {
            c if c >= '\u{2e80}' => 1.0,
            '\u{200a}' | '·' => 0.2,
            ' ' => 0.26,
            '/' => 0.36,
            '%' => 0.85,
            'f' | 'i' | 'j' | 'l' | 'r' | 't' | 'I' | '-' | '.' => 0.32,
            'A'..='Z' => 0.66,
            _ => 0.56,
        })
        .sum()
}

/// 一組字級。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Scale {
    icon: f32,
    title: f32,
    label: f32,
    value: f32,
    note: f32,
    /// 名稱列與各列額度之間
    gap: f32,
}

impl Scale {
    const HERO: Self = Self::new(22.0, 15.0, 13.0, 30.0, 13.0, 6.0);
    const LARGE: Self = Self::new(22.0, 15.0, 13.0, 20.0, 12.0, 6.0);
    const MEDIUM: Self = Self::new(20.0, 14.0, 12.0, 15.0, 12.0, 5.0);
    const ROOMY: Self = Self {
        gap: 4.0,
        ..Self::NORMAL
    };
    const NORMAL: Self = Self::new(
        18.0,
        FONT_BODY_MIN_DIP,
        FONT_CAPTION_MIN_DIP,
        FONT_SECONDARY_MIN_DIP,
        FONT_CAPTION_MIN_DIP,
        0.0,
    );

    const fn new(icon: f32, title: f32, label: f32, value: f32, note: f32, gap: f32) -> Self {
        Self {
            icon,
            title,
            label,
            value,
            note,
            gap,
        }
    }

    fn head(self) -> f32 {
        self.icon.max(line(self.title))
    }

    fn row(self) -> f32 {
        line(self.value.max(self.label)) + BAR
    }
}

/// 要顯示的一個服務。
#[derive(Debug, Clone, Copy)]
struct Section<'a> {
    provider: Provider,
    usage: &'a ProviderUsage,
    stale: bool,
    /// 最長的額度名稱與百分比文字（以字級為單位的寬度）
    label_ems: f32,
    value_ems: f32,
}

impl<'a> Section<'a> {
    fn new(provider: Provider, usage: &'a ProviderUsage, stale: bool, mode: MetricMode) -> Self {
        let (mut label_ems, mut value_ems) = (0.0_f32, 0.0_f32);
        for quota in &usage.quotas {
            let (pct, _) = mode.metric(quota.used_pct, provider.color);
            let digits = match pct {
                100.. => 3.0,
                10.. => 2.0,
                _ => 1.0,
            };
            label_ems = label_ems.max(text_ems(&quota_label(quota)));
            value_ems = value_ems.max(text_ems(mode.word()) + text_ems(" %") + digits * 0.56);
        }
        Self {
            provider,
            usage,
            stale,
            label_ems,
            value_ems,
        }
    }
}

/// 一列額度（一項或等寬兩項）。
#[derive(Debug, Clone)]
struct Row<'a> {
    quotas: Vec<&'a Quota>,
    /// 是否顯示重置倒數
    notes: bool,
}

impl Row<'_> {
    fn has_reset(&self) -> bool {
        self.quotas.iter().any(|q| q.reset_s.is_some())
    }
}

/// 一個服務區塊的內容。
#[derive(Debug, Clone)]
struct Block<'a> {
    section: Section<'a>,
    width: f32,
    /// 每列幾項
    per_row: usize,
    /// 兩欄之間的距離
    cell_gap: f32,
    rows: Vec<Row<'a>>,
}

impl<'a> Block<'a> {
    fn new(section: Section<'a>, width: f32, scale: Scale) -> Self {
        let needed =
            section.label_ems * scale.label + CARD_GAP_TIGHT_DIP + section.value_ems * scale.value;
        // 有一項放不進半寬，整個服務就改為一列一項，各列對齊
        let cell_gap = [CELL_GAP, CELL_GAP_TIGHT]
            .into_iter()
            .find(|gap| needed <= (width - gap) / 2.0);
        let mut block = Self {
            section,
            width,
            per_row: if cell_gap.is_some() { 2 } else { 1 },
            cell_gap: cell_gap.unwrap_or(CELL_GAP),
            rows: Vec::new(),
        };
        block.arrange(section.usage.quotas.iter().collect());
        block
    }

    fn arrange(&mut self, quotas: Vec<&'a Quota>) {
        self.rows = quotas
            .chunks(self.per_row)
            .map(|pair| {
                let mut row = Row {
                    quotas: pair.to_vec(),
                    notes: false,
                };
                row.notes = row.has_reset();
                row
            })
            .collect();
    }

    fn height(&self, scale: Scale) -> f32 {
        let rows: f32 = self
            .rows
            .iter()
            .map(|row| scale.gap + scale.row() + if row.notes { line(scale.note) } else { 0.0 })
            .sum();
        scale.head() + rows
    }

    /// 收起剩餘最多的一項（最不需要注意的）。
    fn hide_one(&mut self) {
        let mut quotas: Vec<&Quota> = self.rows.iter().flat_map(|r| r.quotas.clone()).collect();
        if let Some(at) = (0..quotas.len()).min_by_key(|&i| quotas[i].used_pct) {
            quotas.remove(at);
        }
        self.arrange(quotas);
        for row in &mut self.rows {
            row.notes = false;
        }
    }
}

/// 一欄內容：服務區塊、安靜列與因放不下而收起的額度數。
#[derive(Debug, Clone)]
struct Column<'a> {
    scale: Scale,
    blocks: Vec<Block<'a>>,
    /// 底部是否有一列安靜列
    quiet: bool,
    hidden: usize,
}

impl<'a> Column<'a> {
    fn new(sections: &[Section<'a>], quiet: bool, width: f32, scale: Scale) -> Self {
        Self {
            scale,
            blocks: sections
                .iter()
                .map(|s| Block::new(*s, width, scale))
                .collect(),
            quiet,
            hidden: 0,
        }
    }

    fn height(&self) -> f32 {
        let blocks: f32 = self.blocks.iter().map(|b| b.height(self.scale)).sum();
        let quiet = usize::from(self.quiet);
        let gaps = (self.blocks.len() + quiet).saturating_sub(1);
        let separators = f32::from(u8::try_from(gaps).unwrap_or(u8::MAX)) * SEPARATOR;
        blocks + separators + if self.quiet { ROW } else { 0.0 }
    }

    /// 精簡到放得進 `budget`：先省略各服務第二列以後的重置倒數，再省略其餘的（都由下往上），
    /// 最後才收起額度。
    fn shrink_to(mut self, budget: f32) -> Self {
        while self.height() > budget {
            let deepest = self
                .blocks
                .iter()
                .enumerate()
                .flat_map(|(b, block)| {
                    let rows = block.rows.iter().enumerate();
                    rows.filter(|(_, row)| row.notes).map(move |(r, _)| (r, b))
                })
                .max();
            if let Some((r, b)) = deepest {
                let rows = &mut self.blocks[b].rows;
                // 一列一項時全部一起省略，不留下只有第一項有倒數
                let from = if rows.iter().all(|row| row.quotas.len() == 1) {
                    0
                } else {
                    r
                };
                for row in &mut rows[from..] {
                    row.notes = false;
                }
                continue;
            }
            let longest = (0..self.blocks.len())
                .max_by_key(|&b| self.blocks[b].rows.len())
                .filter(|&b| self.blocks[b].rows.len() > 1);
            if let Some(b) = longest {
                self.blocks[b].hide_one();
                self.hidden += 1;
            } else if let Some(last) = self.blocks.pop() {
                self.hidden += last.rows.iter().map(|r| r.quotas.len()).sum::<usize>();
            } else {
                break;
            }
        }
        self
    }
}

/// 額度的完整名稱（例：`5 小時`、`Gemini · 每週`）。
fn quota_label(quota: &Quota) -> String {
    match (quota.group.as_str(), quota.window) {
        ("", window) => window.label(),
        // 官方沒有說明時段：只寫群組
        (group, Window::Unknown) => group.to_string(),
        // 極窄空白：半寬欄才放得下「Claude/GPT · 5 小時」
        (group, window) => format!("{group}\u{200a}·\u{200a}{}", window.label()),
    }
}

/// 距離官方重置時間的倒數（例：`2 小時 06 分後重置`、`3 天 11 小時後重置`）；
/// 沒有回報時為 `None`，已過期時為「即將重置」。
pub fn reset_phrase(reset_s: Option<u64>, now_ms: u64) -> Option<String> {
    let remain = reset_s?.saturating_sub(now_ms / 1_000);
    let (days, hours, mins) = (
        remain / 86_400,
        (remain % 86_400) / 3_600,
        (remain % 3_600) / 60,
    );
    Some(if remain == 0 {
        "即將重置".to_string()
    } else if days > 0 && hours == 0 {
        format!("{days} 天後重置")
    } else if days > 0 {
        format!("{days} 天 {hours} 小時後重置")
    } else if hours > 0 {
        format!("{hours} 小時 {mins:02} 分後重置")
    } else {
        format!("{} 分鐘後重置", mins.max(1))
    })
}

/// 只有最大單位的倒數（例：`2 小時後重置`），用於 2×2 的窄欄。
fn short_reset_phrase(reset_s: Option<u64>, now_ms: u64) -> Option<String> {
    let remain = reset_s?.saturating_sub(now_ms / 1_000);
    Some(match remain {
        0 => "即將重置".to_string(),
        s if s >= 86_400 => format!("{} 天後重置", s / 86_400),
        s if s >= 3_600 => format!("{} 小時後重置", s / 3_600),
        s => format!("{} 分鐘後重置", (s / 60).max(1)),
    })
}

/// 每個群組剩餘最少的一項，再依需要注意的程度取前 `max` 項；維持官方的順序。
fn most_urgent(quotas: &[Quota], max: usize) -> Vec<&Quota> {
    let mut picked: Vec<usize> = (0..quotas.len())
        .filter(|&i| {
            let same = |j: usize| quotas[j].group == quotas[i].group;
            quotas[i].group.is_empty()
                || !(0..quotas.len()).any(|j| {
                    same(j)
                        && (quotas[j].used_pct > quotas[i].used_pct
                            || (quotas[j].used_pct == quotas[i].used_pct && j < i))
                })
        })
        .collect();
    picked.sort_by_key(|&i| std::cmp::Reverse(quotas[i].used_pct));
    picked.truncate(max);
    picked.sort_unstable();
    picked.into_iter().map(|i| &quotas[i]).collect()
}

/// 上次更新失敗、卡面仍是上一次結果時的標示。
const STALE_NOTE: &str = "上次結果";
/// 沒有啟用任何服務時的標題。
const OVERVIEW_TITLE: &str = "AI 使用量";

/// 卡面說明用的小字：次要色而非更淡的三級色，淺色主題下也清楚。
fn note(content: impl Into<String>, size: f32) -> UiNode {
    text(content, size, 500, SemanticColor::Secondary, true)
}

fn text(
    content: impl Into<String>,
    size: f32,
    weight: u16,
    color: SemanticColor,
    ellipsis: bool,
) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis,
    }
}

fn hstack(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

fn vstack(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

fn card(padding: f32, gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding,
        children,
    }
}

fn icon_button(action_id: &str, icon: &str) -> UiNode {
    UiNode::Button {
        action_id: action_id.to_string(),
        label: String::new(),
        icon: Some(icon.to_string()),
    }
    .with_size_hint(ROW)
    .with_width(ROW)
}

fn service_icon(provider: Provider, size: f32) -> UiNode {
    UiNode::Image {
        asset_id: format!("icon:{}:primary:plain@{size}", provider.icon),
        corner_radius: 0.0,
    }
}

/// 沒有資料時的灰色單色圖示。
fn muted_icon(provider: Provider, size: f32) -> UiNode {
    UiNode::Image {
        asset_id: format!("icon:{}-mono:tertiary:plain@{size}", provider.icon),
        corner_radius: 0.0,
    }
}

/// 沒有資料時的空底軌：不填色，也不代表 0%。
const fn empty_track() -> UiNode {
    UiNode::RangeBar {
        start: 0.0,
        end: 0.0,
        marker: None,
        start_color: SemanticColor::Tertiary,
        end_color: SemanticColor::Tertiary,
    }
}

fn login_button(provider: Provider) -> UiNode {
    UiNode::Button {
        action_id: provider.login_action.to_string(),
        label: "登入".to_string(),
        icon: None,
    }
}

/// 以分隔線隔開各部分，剩餘高度平均分到分隔線兩側。
fn separated(parts: Vec<UiNode>) -> Vec<UiNode> {
    let mut out = Vec::with_capacity(parts.len() * 4);
    for part in parts {
        if !out.is_empty() {
            out.extend([UiNode::Spacer, UiNode::divider(), UiNode::Spacer]);
        }
        out.push(part);
    }
    out
}

/// 無法顯示數值時的（標題, 說明）。
const fn state_message(shown: Shown<'_>) -> (&'static str, &'static str) {
    match shown {
        Shown::Data { .. } => ("", ""),
        Shown::Syncing => ("更新中…", "正在取得官方用量"),
        Shown::NoData => ("無資料", "尚未取得官方用量"),
        Shown::SignedOut => ("請登入帳號", "登入後顯示官方用量"),
        Shown::Failed => ("無法取得用量", "稍後會自動重試"),
    }
}

/// 沒有啟用任何服務時的卡面。
pub fn empty_card() -> UiNode {
    card(
        CARD_GAP_TIGHT_DIP,
        vec![
            text(OVERVIEW_TITLE, 13.0, 600, SemanticColor::Secondary, true),
            UiNode::Spacer,
            text("未選擇任何服務", 15.0, 600, SemanticColor::Primary, true),
            note("請在設定中啟用服務", FONT_SECONDARY_MIN_DIP),
            UiNode::Spacer,
        ],
    )
}

impl<'a> View<'a> {
    fn sections(&self, data: &[usize]) -> Vec<Section<'a>> {
        data.iter()
            .filter_map(|&idx| match self.usage.shown(idx) {
                Shown::Data { usage, stale } => {
                    Some(Section::new(PROVIDERS[idx], usage, stale, self.mode))
                }
                _ => None,
            })
            .collect()
    }

    /// `剩 58%`／`已用 42%`。
    fn value(&self, pct: u8, size: f32) -> UiNode {
        let content = format!("{} {pct}%", self.mode.word());
        text(content, size, 700, SemanticColor::Primary, false)
    }

    /// 細進度條。起訖同色、由比例倒寫到 0 時，宿主把它畫成單色條並以同色系的淡色當底軌。
    fn bar(pct: u8, color: SemanticColor) -> UiNode {
        UiNode::RangeBar {
            start: f32::from(pct) / 100.0,
            end: 0.0,
            marker: None,
            start_color: color,
            end_color: color,
        }
    }

    /// 一項額度：名稱與百分比、進度條，選配一行說明。
    fn cell(
        &self,
        provider: Provider,
        quota: &Quota,
        label: String,
        below: Option<String>,
        scale: Scale,
    ) -> UiNode {
        let (pct, color) = self.mode.metric(quota.used_pct, provider.color);
        let mut children = vec![
            hstack(
                CARD_GAP_TIGHT_DIP / 2.0,
                vec![
                    note(label, scale.label),
                    UiNode::Spacer,
                    self.value(pct, scale.value),
                ],
            ),
            Self::bar(pct, color),
        ];
        children.extend(below.map(|line| note(line, scale.note)));
        vstack(0.0, children)
    }

    /// 服務圖示、名稱與方案；更新失敗時右側標示為上次結果。寬度不足時方案名稱先省略。
    fn head(section: &Section<'_>, scale: Scale, width: f32, wide: bool) -> UiNode {
        const GAP: f32 = 7.0;
        let provider = section.provider;
        let name = if wide { provider.title } else { provider.short };
        let mut children = vec![
            service_icon(provider, scale.icon),
            text(name, scale.title, 700, SemanticColor::Primary, false),
        ];
        let mut room = width - scale.icon - text_ems(name) * scale.title * 1.05 - GAP * 3.0 - 3.0;
        if section.stale {
            room -= text_ems(STALE_NOTE) * FONT_CAPTION_MIN_DIP + GAP;
        }
        // 連幾個字都放不下時省略方案名稱，不留下只有一兩個字的殘段
        if !section.usage.plan.is_empty() && room >= scale.title * 5.0 {
            let plan = note(section.usage.plan.as_str(), scale.title);
            children.push(plan.with_width_range(None, Some(room)));
        }
        children.push(UiNode::Spacer);
        if section.stale {
            children.push(text(
                STALE_NOTE,
                FONT_CAPTION_MIN_DIP,
                500,
                SemanticColor::Secondary,
                false,
            ));
        }
        hstack(GAP, children)
    }

    /// 一個服務區塊；`spread` 時把剩餘高度分到名稱列與各列額度之間（卡片上只有這個服務時）。
    fn block(&self, block: &Block<'_>, scale: Scale, wide: bool, spread: bool) -> UiNode {
        let mut children = vec![Self::head(&block.section, scale, block.width, wide)];
        for row in &block.rows {
            if spread {
                children.push(UiNode::Spacer);
            }
            let cells: Vec<UiNode> = row
                .quotas
                .iter()
                .map(|quota| {
                    let below = row
                        .notes
                        .then(|| reset_phrase(quota.reset_s, self.now_ms))
                        .flatten();
                    let label = quota_label(quota);
                    self.cell(block.section.provider, quota, label, below, scale)
                })
                .collect();
            children.push(if cells.len() == 1 {
                vstack(0.0, cells)
            } else {
                let shared = cells.into_iter().map(|c| c.with_flex_share(1.0)).collect();
                hstack(block.cell_gap, shared)
            });
        }
        // 每個彈性間隔都多一段間距：減半後總高度與沒有間隔時相同
        let gap = if spread { scale.gap / 2.0 } else { scale.gap };
        vstack(gap, children)
    }

    /// 多個服務共同的狀態：都相同時照寫；有失敗也有還沒取得的，一律是「無資料」。
    fn common_state(&self, idxs: &[usize]) -> Shown<'a> {
        let mut states = idxs.iter().map(|&idx| self.usage.shown(idx));
        let first = states.next().unwrap_or(Shown::NoData);
        if states.all(|state| state == first) {
            first
        } else {
            Shown::NoData
        }
    }

    /// 已登入但沒有資料的服務合併為一列：圖示與狀態，只有一個服務時寫出名稱。
    /// 卡片沒有頁尾的重新整理鈕時由 `refresh` 補上；同步中沒有按鈕。
    fn quiet_row(&self, rest: &[usize], refresh: bool) -> UiNode {
        let state = self.common_state(rest);
        let mut children: Vec<UiNode> = rest
            .iter()
            .map(|&idx| service_icon(PROVIDERS[idx], Scale::NORMAL.icon))
            .collect();
        if let [only] = rest {
            children.push(text(
                PROVIDERS[*only].short,
                FONT_BODY_MIN_DIP,
                600,
                SemanticColor::Secondary,
                true,
            ));
        }
        children.extend([
            UiNode::Spacer,
            text(
                state_message(state).0,
                FONT_CAPTION_MIN_DIP,
                500,
                SemanticColor::Secondary,
                false,
            ),
        ]);
        if refresh && state != Shown::Syncing {
            children.push(icon_button("fetch_now", "refresh:plain"));
        }
        hstack(7.0, children)
    }

    /// 最近一次成功更新的本機時間：`更新於 19:35`；不是今天時加上日期。
    fn updated_text(&self) -> Option<String> {
        let (at, tz) = (self.usage.updated_s?, self.tz_offset_min?);
        let at = LocalDateTime::from_unix_ms(at.saturating_mul(1_000), tz);
        let now = LocalDateTime::from_unix_ms(self.now_ms, tz);
        let time = format!("{:02}:{:02}", at.hour, at.minute);
        Some(if at.epoch_day == now.epoch_day {
            format!("更新於 {time}")
        } else {
            format!("更新於 {}/{} {time}", at.month, at.day)
        })
    }

    /// 頁尾：更新時間、收起的項數與重新整理鈕。
    fn footer(&self, hidden: usize) -> UiNode {
        let mut children = Vec::new();
        children.extend(
            self.updated_text()
                .map(|line| note(line, FONT_SECONDARY_MIN_DIP)),
        );
        if hidden > 0 {
            children.push(note(hidden_text(hidden), FONT_SECONDARY_MIN_DIP));
        }
        children.push(UiNode::Spacer);
        children.push(icon_button("fetch_now", "refresh:plain"));
        hstack(CARD_GAP_DIP, children)
    }

    /// 一欄的節點：服務區塊與安靜列，以分隔線隔開。
    fn column(
        &self,
        column: &Column<'_>,
        rest: &[usize],
        wide: bool,
        refresh: bool,
    ) -> Vec<UiNode> {
        // 並排的兩欄中只有一列的區塊靠上，與另一欄對齊
        let spread = matches!(column.blocks.as_slice(), [only] if wide || only.rows.len() > 1)
            && rest.is_empty();
        let mut parts: Vec<UiNode> = column
            .blocks
            .iter()
            .map(|b| self.block(b, column.scale, wide, spread))
            .collect();
        if !rest.is_empty() {
            parts.push(self.quiet_row(rest, refresh));
        }
        separated(parts)
    }

    /// 由大到小找第一組不必省略任何內容的字級；都放不下時用最小字級並精簡內容。
    fn fit(&self, sections: &[Section<'a>], quiet: bool, width: f32, budget: f32) -> Column<'a> {
        // 大數字只給唯一的一個服務：多個服務並列時字級一致，不搶版面
        let scales: &[Scale] = if sections.len() == 1 {
            &[Scale::HERO, Scale::LARGE, Scale::MEDIUM, Scale::ROOMY]
        } else {
            &[Scale::MEDIUM, Scale::ROOMY]
        };
        scales
            .iter()
            .map(|&scale| Column::new(sections, quiet, width, scale))
            .find(|column| column.height() <= budget)
            .unwrap_or_else(|| Column::new(sections, quiet, width, Scale::NORMAL).shrink_to(budget))
    }

    /// 4×4：所有服務由上而下，底部是更新時間。
    pub fn large(&self, data: &[usize], rest: &[usize]) -> UiNode {
        const INNER: f32 = 336.0 - 2.0 * PADDING;
        let sections = self.sections(data);
        let budget = INNER - ROW - 2.0 * STACK_GAP;
        let column = self.fit(&sections, !rest.is_empty(), INNER, budget);
        let mut children = self.column(&column, rest, true, false);
        children.push(UiNode::Spacer);
        children.push(self.footer(column.hidden));
        card(PADDING, STACK_GAP, children)
    }

    /// 6×4：服務分成高度相近的左右兩欄，沒有資料的服務排在右欄最後；只有一個服務時不分欄。
    pub fn xlarge(&self, data: &[usize], rest: &[usize]) -> UiNode {
        const WIDTH: f32 = 512.0 - 2.0 * PADDING;
        const HEIGHT: f32 = 336.0 - 2.0 * PADDING;
        const HALF: f32 = (WIDTH - 2.0 * COLUMN_GAP - 1.0) / 2.0;
        let sections = self.sections(data);
        let quiet = !rest.is_empty();
        let budget = HEIGHT - ROW - CARD_GAP_TIGHT_DIP;
        if sections.len() == 1 {
            let column = self.fit(&sections, quiet, WIDTH, budget);
            let mut children = self.column(&column, rest, true, false);
            children.push(UiNode::Spacer);
            children.push(self.footer(column.hidden));
            return card(PADDING, STACK_GAP, children);
        }
        let split = (1..sections.len())
            .min_by(|&a, &b| {
                let taller = |at: usize| {
                    let measure = |part: &[Section<'a>], quiet| {
                        Column::new(part, quiet, HALF, Scale::NORMAL).height()
                    };
                    measure(&sections[..at], false).max(measure(&sections[at..], quiet))
                };
                taller(a).total_cmp(&taller(b))
            })
            .unwrap_or(sections.len());
        let mut left = self.fit(&sections[..split], false, HALF, budget);
        let mut right = self.fit(&sections[split..], quiet, HALF, budget);
        // 兩欄字級一致：取較小的一組
        let scale = if (left.scale.value, left.scale.gap) < (right.scale.value, right.scale.gap) {
            left.scale
        } else {
            right.scale
        };
        for (column, part, quiet) in [
            (&mut left, &sections[..split], false),
            (&mut right, &sections[split..], quiet),
        ] {
            if column.scale != scale {
                *column = Column::new(part, quiet, HALF, scale).shrink_to(budget);
            }
        }
        let hidden = left.hidden + right.hidden;
        let stack = |mut children: Vec<UiNode>| {
            children.push(UiNode::Spacer);
            vstack(STACK_GAP, children).with_flex_share(1.0)
        };
        let columns = hstack(
            COLUMN_GAP,
            vec![
                stack(self.column(&left, &[], false, false)),
                UiNode::v_divider(),
                stack(self.column(&right, rest, false, false)),
            ],
        );
        card(CARD_GAP_TIGHT_DIP, vec![columns, self.footer(hidden)])
    }

    /// 4×2：兩個服務以內與大卡片相同的區塊；更多服務時每個服務精簡為一列。
    pub fn medium(&self, data: &[usize], rest: &[usize]) -> UiNode {
        const WIDTH: f32 = 336.0 - 2.0 * PADDING;
        const HEIGHT: f32 = 160.0 - 2.0 * PADDING;
        let quiet = !rest.is_empty();
        if data.len() + usize::from(quiet) <= 2 {
            let sections = self.sections(data);
            let mut column = self.fit(&sections, quiet, WIDTH, HEIGHT);
            if column.hidden > 0 {
                // 收起的項數也要有位置寫
                let budget = HEIGHT - line(FONT_CAPTION_MIN_DIP) - STACK_GAP;
                column = Column::new(&sections, quiet, WIDTH, Scale::NORMAL).shrink_to(budget);
            }
            let mut children = self.column(&column, rest, true, true);
            if children.len() == 1 {
                children.push(UiNode::Spacer);
            }
            if column.hidden > 0 {
                children.push(note(hidden_text(column.hidden), FONT_CAPTION_MIN_DIP));
            }
            return card(PADDING, STACK_GAP, children);
        }
        let sections = self.sections(data);
        let mut rows: Vec<UiNode> = sections.iter().map(|s| self.compact_row(s)).collect();
        if quiet {
            rows.push(self.quiet_row(rest, true));
        }
        // 每列都沒有多餘的寬度：上次結果的標示集中寫在底部一行
        let stale: Vec<&str> = sections
            .iter()
            .filter(|s| s.stale)
            .map(|s| s.provider.short)
            .collect();
        let stale_note = if stale.is_empty() {
            None
        } else if stale.len() == sections.len() {
            Some(STALE_NOTE.to_string())
        } else {
            Some(format!("{STALE_NOTE}：{}", stale.join("、")))
        };
        // 四列已用掉整張卡的高度，不再畫分隔線
        let mut children = if rows.len() > 3 {
            let mut out = Vec::new();
            for row in rows {
                if !out.is_empty() {
                    out.push(UiNode::Spacer);
                }
                out.push(row);
            }
            out
        } else {
            separated(rows)
        };
        if let Some(line) = stale_note {
            children.extend([UiNode::Spacer, note(line, FONT_CAPTION_MIN_DIP)]);
        }
        card(PADDING, 0.0, children)
    }

    /// 4×2 精簡列：圖示與短名稱，右側是最多兩項額度；額度更多時只列剩餘最少的一項與收起的項數。
    fn compact_row(&self, section: &Section<'_>) -> UiNode {
        let provider = section.provider;
        let scale = Scale::NORMAL;
        let name = text(
            provider.short,
            FONT_SECONDARY_MIN_DIP,
            600,
            SemanticColor::Primary,
            true,
        );
        let title = hstack(
            CARD_GAP_TIGHT_DIP,
            vec![service_icon(provider, 16.0), name, UiNode::Spacer],
        );
        let quotas = &section.usage.quotas;
        let picked = if quotas.len() > 2 {
            // 一樣緊時取官方排在前面的
            quotas
                .iter()
                .rev()
                .max_by_key(|q| q.used_pct)
                .into_iter()
                .collect()
        } else {
            quotas.iter().collect::<Vec<_>>()
        };
        let hidden = quotas.len() - picked.len();
        let cells = picked.into_iter().map(|quota| {
            let (pct, color) = self.mode.metric(quota.used_pct, provider.color);
            let mut label = quota_label(quota);
            let mut top = Vec::new();
            if hidden > 0 {
                let more = hidden_text(hidden);
                let used = text_ems(&label) + text_ems(&more) + section.value_ems * 1.1;
                let room = 336.0 - 2.0 * PADDING - COMPACT_NAME_WIDTH - CARD_GAP_COMPACT_DIP - 8.0;
                // 放不下時先省略時段，群組與收起的項數一定寫完整
                if used * scale.label > room && !quota.group.is_empty() {
                    label.clone_from(&quota.group);
                }
                top.push(text(more, scale.label, 500, SemanticColor::Tertiary, false));
            }
            top.insert(0, note(label, scale.label));
            top.extend([UiNode::Spacer, self.value(pct, scale.value)]);
            vstack(
                0.0,
                vec![
                    hstack(if hidden > 0 { 4.0 } else { 2.0 }, top),
                    Self::bar(pct, color),
                ],
            )
            .with_flex_share(1.0)
        });
        let mut children = vec![title.with_width(COMPACT_NAME_WIDTH)];
        children.extend(cells);
        hstack(CARD_GAP_COMPACT_DIP, children)
    }

    /// 2×2：單一服務；最多兩項額度，其餘寫明收起的項數。
    pub fn small(&self, idx: usize, switchable: bool) -> UiNode {
        let provider = PROVIDERS[idx];
        let shown = self.usage.shown(idx);
        let has_data = matches!(shown, Shown::Data { .. });
        let icon = if has_data { service_icon } else { muted_icon };
        let name = text(
            provider.short,
            FONT_BODY_MIN_DIP,
            700,
            SemanticColor::Primary,
            true,
        );
        let mut title = vec![hstack(
            6.0,
            vec![icon(provider, Scale::NORMAL.icon), name, UiNode::Spacer],
        )];
        if switchable {
            title.push(icon_button("next_provider", "chevron_right:plain"));
        }
        let mut children = vec![hstack(0.0, title), UiNode::Spacer];
        match shown {
            Shown::Data { usage, stale } => {
                let picked = most_urgent(&usage.quotas, 2);
                let hidden = usage.quotas.len() - picked.len();
                let scale = if picked.len() == 1 && picked[0].group.is_empty() {
                    Scale {
                        value: 24.0,
                        ..Scale::NORMAL
                    }
                } else {
                    Scale::NORMAL
                };
                for quota in picked {
                    let reset = short_reset_phrase(quota.reset_s, self.now_ms);
                    // 群組與時段並排放不下：時段移到下一行
                    let (label, below) = if quota.group.is_empty() {
                        (quota.window.label(), reset)
                    } else {
                        let window = quota.window.label();
                        let below = match reset {
                            Some(reset) => format!("{window}\u{200a}·\u{200a}{reset}"),
                            None => window,
                        };
                        (quota.group.clone(), Some(below))
                    };
                    children.push(self.cell(provider, quota, label, below, scale));
                    children.push(UiNode::Spacer);
                }
                let mut notes = Vec::new();
                if stale {
                    notes.push(STALE_NOTE.to_string());
                }
                if hidden > 0 {
                    notes.push(hidden_text(hidden));
                }
                if notes.is_empty() {
                    children.pop();
                } else {
                    children.push(note(notes.join(" · "), FONT_CAPTION_MIN_DIP));
                }
            }
            other => {
                let (headline, detail) = state_message(other);
                children.extend([
                    text(headline, 15.0, 600, SemanticColor::Primary, true),
                    note(detail, FONT_CAPTION_MIN_DIP),
                    empty_track(),
                    UiNode::Spacer,
                ]);
                children.extend(match other {
                    Shown::SignedOut => Some(login_button(provider)),
                    Shown::Failed | Shown::NoData => Some(UiNode::Button {
                        action_id: "fetch_now".to_string(),
                        label: "重試".to_string(),
                        icon: None,
                    }),
                    Shown::Data { .. } | Shown::Syncing => None,
                });
            }
        }
        card(PADDING, 0.0, children)
    }

    /// 4×2 以上沒有任何服務有資料：標題寫明狀態，下方是同一套版面的灰色骨架，沒有任何數字。
    /// 未登入時每個服務附「登入」鈕，其餘狀態在標題右側附重新整理鈕。
    pub fn skeleton(&self, idxs: &[usize], size: WidgetSize) -> UiNode {
        let state = self.common_state(idxs);
        let compact = size == WidgetSize::Medium4x2;
        let columns = if size == WidgetSize::XLarge6x4 || (compact && idxs.len() > 2) {
            2
        } else {
            1
        };
        let (headline, detail) = state_message(state);
        let mut heading = vec![text(headline, 15.0, 600, SemanticColor::Primary, false)];
        if !compact || columns == 1 {
            heading.push(note(detail, FONT_SECONDARY_MIN_DIP));
        }
        heading.push(UiNode::Spacer);
        if matches!(state, Shown::Failed | Shown::NoData) {
            heading.push(icon_button("fetch_now", "refresh:plain"));
        }
        let cell = |idx: usize| {
            let provider = PROVIDERS[idx];
            let name = if compact {
                provider.short
            } else {
                provider.name
            };
            let size = if compact {
                FONT_SECONDARY_MIN_DIP
            } else {
                FONT_BODY_MIN_DIP
            };
            let label = vec![
                muted_icon(provider, Scale::NORMAL.icon),
                text(name, size, 600, SemanticColor::Secondary, true),
                UiNode::Spacer,
            ];
            let mut head = vec![hstack(6.0, label)];
            if state == Shown::SignedOut {
                head.push(login_button(provider).with_size_hint(ROW));
            }
            let track = if columns == 1 {
                let half = || empty_track().with_flex_share(1.0);
                hstack(CELL_GAP, vec![half(), half()])
            } else {
                empty_track()
            };
            vstack(CARD_GAP_TIGHT_DIP, vec![hstack(0.0, head), track])
        };
        let rows: Vec<UiNode> = idxs
            .chunks(columns)
            .map(|pair| {
                if columns == 1 {
                    return cell(pair[0]);
                }
                let mut cells: Vec<UiNode> = pair
                    .iter()
                    .map(|&idx| cell(idx).with_flex_share(1.0))
                    .collect();
                if cells.len() < columns {
                    cells.push(vstack(0.0, vec![UiNode::Spacer]).with_flex_share(1.0));
                }
                hstack(COLUMN_GAP, cells)
            })
            .collect();
        let mut children = vec![hstack(CARD_GAP_COMPACT_DIP, heading)];
        for row in rows {
            children.push(UiNode::Spacer);
            if !compact {
                children.extend([UiNode::divider(), UiNode::Spacer]);
            }
            children.push(row);
        }
        if !compact {
            children.push(UiNode::Spacer);
        }
        card(PADDING, 0.0, children)
    }
}

fn hidden_text(count: usize) -> String {
    format!("另有 {count} 項")
}

/// 整理朗讀文字：每條進度條唸出「服務、額度、百分比與重置倒數」一整句，組成它的文字不再各唸一次
/// （卡片摘要會合併重複的片段，分開唸時相同的百分比會消失）；圖示不朗讀，純圖示按鈕補上名稱。
pub fn describe(flat: &mut [FlatUiNode]) {
    let mut service = String::new();
    let mut spoken: Vec<(usize, Option<String>)> = Vec::new();
    for (i, node) in flat.iter().enumerate() {
        match &node.kind {
            FlatNodeKind::Image { asset_id, .. } => {
                service = PROVIDERS
                    .iter()
                    .find(|p| {
                        let rest = asset_id.strip_prefix("icon:");
                        rest.and_then(|name| name.split(':').next()) == Some(p.icon)
                    })
                    .map(|p| p.name.to_string())
                    .unwrap_or_default();
                // 圖示後面沒有名稱時才朗讀
                let named = flat.get(i + 1).is_some_and(|next| {
                    !matches!(next.kind, FlatNodeKind::Image { .. } | FlatNodeKind::Spacer)
                });
                spoken.push((i, (!named).then(|| service.clone())));
            }
            FlatNodeKind::Button {
                action_id, label, ..
            } => {
                let name = match action_id.as_str() {
                    "fetch_now" if label.is_empty() => "重新整理用量".to_string(),
                    "next_provider" => "切換服務".to_string(),
                    id => PROVIDERS
                        .iter()
                        .find(|p| p.login_action == id)
                        .map_or_else(|| label.clone(), |p| format!("登入 {}", p.name)),
                };
                spoken.push((i, Some(name)));
            }
            // 空底軌沒有內容可唸
            FlatNodeKind::RangeBar {
                start_color: SemanticColor::Tertiary,
                ..
            } => spoken.push((i, None)),
            FlatNodeKind::RangeBar { .. } => {
                // 節點依前序排列：同一格的文字緊接在格子的容器之後，直到離開這個子樹
                let cell = node
                    .parent
                    .and_then(|id| usize::try_from(id).ok())
                    .unwrap_or(0);
                let mut words = vec![service.clone()];
                for (j, part) in flat.iter().enumerate().skip(cell + 1) {
                    if part.parent < node.parent {
                        break;
                    }
                    if let FlatNodeKind::Text { content, .. } = &part.kind {
                        words.push(content.replace('\u{200a}', " "));
                        spoken.push((j, None));
                    }
                }
                spoken.push((i, Some(words.join(" ").trim().to_string())));
            }
            _ => {}
        }
    }
    for (i, label) in spoken {
        flat[i].accessible_label = label;
    }
}

/// 以五個內容最多的區塊驗證版面規劃（宿主目前只有四個服務）。
#[cfg(test)]
pub fn assert_five_sections_fit() {
    let quota = |used_pct| Quota {
        group: String::new(),
        window: Window::Seconds(18_000),
        used_pct,
        reset_s: Some(1),
    };
    let usage = ProviderUsage {
        quotas: vec![quota(10), quota(20), quota(30), quota(95)],
        ..ProviderUsage::default()
    };
    let sections = [Section::new(PROVIDERS[0], &usage, false, MetricMode::Remaining); 5];
    for (width, budget) in [(312.0, 286.0), (227.0, 284.0), (312.0, 136.0)] {
        for quiet in [false, true] {
            let column = Column::new(&sections, quiet, width, Scale::NORMAL).shrink_to(budget);
            assert!(column.height() <= budget, "{width}: {}", column.height());
            let visible: Vec<&Quota> = column
                .blocks
                .iter()
                .flat_map(|b| b.rows.iter().flat_map(|r| r.quotas.clone()))
                .collect();
            assert_eq!(visible.len() + column.hidden, 20);
            // 留下的每個區塊都還有最緊的一項
            for block in &column.blocks {
                let mut quotas = block.rows.iter().flat_map(|r| &r.quotas);
                assert!(quotas.any(|q| q.used_pct == 95));
            }
        }
    }
}
