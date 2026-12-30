//! 卡面版面：把官方用量排成每個服務一個區塊。
//!
//! 小工具量不到文字的實際高度，因此以字級估算（[`line`]）決定要用多大的字與要省略哪些內容；
//! 估算略偏大，實際排版一定放得下。

use crate::history::History;

mod compact;
pub mod facts;
mod large;

use deskkit_sdk::time::LocalDateTime;
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_GAP_DIP, CARD_GAP_TIGHT_DIP, CARD_PADDING_DIP, FONT_BODY_MIN_DIP,
    FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP, FlatNodeKind, FlatUiNode, Refresh, SemanticColor,
    UiNode, WidgetSize, empty_state,
};

use compact::slim_empty;

use crate::data::{
    Balance, LiveStatus, LiveUsage, PROVIDERS, Provider, ProviderUsage, Quota, Shown, Window,
};

/// 卡面百分比的語意：「剩餘」（預設）或「已用」；整張卡只用其中一種，不並列另一個數值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricMode {
    Remaining,
    Used,
}

impl MetricMode {
    /// 表格欄名。
    const fn word_long(self) -> &'static str {
        match self {
            Self::Remaining => "剩餘",
            Self::Used => "已用",
        }
    }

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
    pub history: &'a History,
    pub mode: MetricMode,
    pub now_ms: u64,
    pub tz_offset_min: Option<i32>,
    /// 「立即更新」按鈕的狀態
    pub refresh: &'a Refresh,
}

/// 卡片外距 (DIP)：與其他小工具相同，並排時標題的左緣才會對齊。
const PADDING: f32 = CARD_PADDING_DIP;
/// 內容很多時的上下外距 (DIP)：四個服務的倒數才放得下；左右仍是 [`PADDING`]。
const SNUG_PADDING: f32 = 12.0;
/// 改用 [`SNUG_PADDING`] 多出來的高度 (DIP)。
const SNUG_EXTRA: f32 = 2.0 * (PADDING - SNUG_PADDING);
/// 同一服務的兩欄額度之間 (DIP)。
const CELL_GAP: f32 = 10.0;
/// 額度名稱與百分比之間至少留的距離 (DIP)。
const CELL_AIR: f32 = 4.0;
/// 時段與接在後面的倒數之間 (DIP)。
const RESET_GAP: f32 = 4.0;
/// 6×4 左右兩欄之間 (DIP)，中間有一條垂直分隔線。
const COLUMN_GAP: f32 = 16.0;
/// 進度條佔用的高度 (DIP)：由 `RangeBar` 節點決定。
const BAR: f32 = 10.0;
/// 更新按鈕在一列中佔用的寬度 (DIP)：右側有一部分落在外距裡。
const REFRESH_WIDTH: f32 = 19.0;
/// 安靜列與有翻頁鈕的一列的高度 (DIP)：由按鈕的最小高度決定。
const ROW: f32 = 24.0;
/// 同一個服務上一列的倒數與下一列的名稱之間至少留的距離 (DIP)：貼在一起會像是下一項的標題。
const ROW_BREAK: f32 = 6.0;
/// 區塊、分隔線與彈性間隔之間的距離 (DIP)。
const STACK_GAP: f32 = 1.0;
/// 兩個區塊之間至少佔用的高度：四段 [`STACK_GAP`] 加分隔線。
const SEPARATOR: f32 = STACK_GAP * 4.0 + 1.0;
/// 4×2 精簡列的名稱欄寬度 (DIP)：圖示加「Antigravity」。
const COMPACT_NAME_WIDTH: f32 = 92.0;
/// 不精簡的區塊版面最多容納幾個服務。
const DETAILED_MAX: usize = 4;
/// 6×4 每一欄最多幾個服務區塊（各剩一列額度時的高度）。
const COLUMN_MAX: usize = 5;

/// 卡片目前這一頁要顯示的服務。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// 有資料的服務（依固定順序）
    pub data: Vec<usize>,
    /// 不在這一頁的服務數
    pub others: usize,
}

impl Page {
    /// 一頁放得下時顯示全部；否則分頁，`turned` 超過頁數時從第一頁算起。
    pub fn new(data: &[usize], quiet: bool, size: WidgetSize, turned: usize) -> Self {
        let quiet = usize::from(quiet);
        let max = match size {
            WidgetSize::Small2x2 | WidgetSize::Narrow1x2 | WidgetSize::Short2x1 => 1,
            WidgetSize::Tall2x4 => 6 - quiet,
            // 多於四列時要留一列給頁尾
            WidgetSize::Medium4x2 if data.len() + quiet <= DETAILED_MAX => DETAILED_MAX,
            WidgetSize::Medium4x2 => 3 - quiet,
            WidgetSize::Large4x4 => 8 - quiet,
            WidgetSize::XLarge6x4 => 2 * COLUMN_MAX - quiet,
        };
        let pages = data.len().div_ceil(max).max(1);
        let shown: Vec<usize> = data
            .iter()
            .copied()
            .skip(turned % pages * max)
            .take(max)
            .collect();
        Self {
            others: data.len() - shown.len(),
            data: shown,
        }
    }
}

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
            '\u{200a}' => 0.1,
            '·' => 0.28,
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
    /// 2×4 兩個群組之間：群組名稱離自己的額度近、離上一組遠
    group_gap: f32,
}

impl Scale {
    const HERO: Self = Self::new(22.0, 15.0, 13.0, 30.0, 13.0, 6.0);
    const LARGE: Self = Self::new(22.0, 15.0, 13.0, 20.0, 12.0, 6.0);
    const MEDIUM: Self = Self::new(20.0, 14.0, 12.0, 15.0, 12.0, 5.0);
    /// 省略部分重置倒數時：名稱列與額度之間仍留一點空隙
    const COZY: Self = Self {
        gap: 2.0,
        ..Self::NORMAL
    };
    const ROOMY: Self = Self {
        gap: 4.0,
        ..Self::NORMAL
    };
    /// 只差一點放不下時：群組靠近一些，不收起額度。
    const SNUG: Self = Self {
        group_gap: 5.0,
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
            group_gap: 8.0,
        }
    }

    fn head(self) -> f32 {
        self.icon.max(line(self.title))
    }

    /// 只有餘額的服務：一行文字，沒有進度條。
    fn balance(self) -> f32 {
        self.gap + line(self.value.max(self.label))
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
    /// 最近一次更新是被服務拒絕連線
    refused: bool,
    /// 名稱旁是否標示更新失敗；整張卡都一樣時只在頁尾寫一次
    marked: bool,
    /// 左右兩欄最長的額度名稱與最長的百分比文字（以字級為單位的寬度）
    label_ems: [f32; 2],
    value_ems: f32,
}

impl<'a> Section<'a> {
    fn new(provider: Provider, usage: &'a ProviderUsage, stale: bool, mode: MetricMode) -> Self {
        let refused = usage.status == LiveStatus::Refused;
        let (mut label_ems, mut value_ems) = ([0.0_f32; 2], 0.0_f32);
        for (at, quota) in usage.quotas.iter().enumerate() {
            let (pct, _) = mode.metric(quota.used_pct, provider.color);
            let digits = match pct {
                100.. => 3.0,
                10.. => 2.0,
                _ => 1.0,
            };
            label_ems[at % 2] = label_ems[at % 2].max(text_ems(&quota_label(quota)));
            value_ems = value_ems.max(text_ems(mode.word()) + text_ems(" %") + digits * 0.56);
        }
        Self {
            provider,
            usage,
            stale,
            refused,
            marked: stale,
            label_ems,
            value_ems,
        }
    }

    /// 餘額自成一列（沒有其他額度時）；有額度時寫在名稱列右側。
    fn balance_row(&self) -> bool {
        self.usage.quotas.is_empty() && self.usage.balance.is_some()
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
    /// 每欄一個群組：群組名稱寫在欄首，格子裡只寫時段
    groups: Option<[&'a str; 2]>,
    /// 沒有自己一行的倒數時，放得下就接在時段後面（`每週 · 3 天後`）
    inline: bool,
    rows: Vec<Row<'a>>,
}

impl<'a> Block<'a> {
    fn new(section: Section<'a>, width: f32, scale: Scale) -> Self {
        let labels = (section.label_ems[0] + section.label_ems[1]) * scale.label;
        let values = 2.0 * (section.value_ems * scale.value + CELL_AIR);
        // 兩欄並排放不下，整個服務就改為一列一項，各列對齊
        let fits = labels + values <= width - CELL_GAP;
        let mut block = Self {
            section,
            width,
            per_row: if fits { 2 } else { 1 },
            groups: None,
            inline: false,
            rows: Vec::new(),
        };
        block.arrange(&section.usage.quotas.iter().collect::<Vec<_>>());
        block
    }

    /// 名稱太長而一列一項，但額度剛好是兩個群組各有相同的時段時，改為一欄一個群組。
    fn split_groups(mut self) -> Self {
        let quotas = &self.section.usage.quotas;
        let (first, second) = quotas.split_at(quotas.len() / 2);
        let group_of = |part: &'a [Quota]| {
            let name = part.first()?.group.as_str();
            let same = part.iter().all(|q| q.group == name);
            (same && !name.is_empty()).then_some(name)
        };
        let windows = |part: &[Quota]| part.iter().map(|q| q.window).collect::<Vec<_>>();
        if self.per_row == 1
            && let (Some(a), Some(b)) = (group_of(first), group_of(second))
            && a != b
            && windows(first) == windows(second)
        {
            self.groups = Some([a, b]);
            self.per_row = 2;
            let paired: Vec<&Quota> = first.iter().zip(second).flat_map(<[_; 2]>::from).collect();
            self.arrange(&paired);
        }
        self
    }

    /// 一列的倒數接在時段後面時，每一格都放得下才寫，同一列一致。
    fn inline_resets(&self, row: &Row<'_>, scale: Scale, now_ms: u64) -> Option<Vec<String>> {
        if !self.inline || row.notes || row.quotas.len() != self.per_row.min(row.quotas.len()) {
            return None;
        }
        let columns = f32::from(u8::try_from(row.quotas.len()).unwrap_or(1));
        let cell = (self.width - (columns - 1.0) * CELL_GAP) / columns;
        let room = cell - self.section.value_ems * scale.value - CELL_AIR - RESET_GAP;
        row.quotas
            .iter()
            .map(|quota| {
                let reset = short_reset_phrase(quota.reset_s, now_ms)?;
                let left = reset.strip_suffix("重置")?;
                let ems = text_ems(&self.label(quota)) + text_ems(left);
                (!left.ends_with('即') && ems * scale.label <= room).then(|| left.to_string())
            })
            .collect()
    }

    /// 格子裡的額度名稱。
    fn label(&self, quota: &Quota) -> String {
        if self.groups.is_some() {
            quota.window.label()
        } else {
            quota_label(quota)
        }
    }

    fn arrange(&mut self, quotas: &[&'a Quota]) {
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

    /// 各列額度之間的距離。
    fn row_gap(&self, scale: Scale) -> f32 {
        let below = self.rows.split_last().map_or(&[][..], |(_, rest)| rest);
        if below.iter().any(|row| row.notes) {
            scale.gap.max(ROW_BREAK)
        } else {
            scale.gap
        }
    }

    fn height(&self, scale: Scale) -> f32 {
        let gaps = u8::try_from(self.rows.len().saturating_sub(1)).unwrap_or(u8::MAX);
        let rows: f32 = self
            .rows
            .iter()
            .map(|row| scale.gap + scale.row() + if row.notes { line(scale.note) } else { 0.0 })
            .sum::<f32>()
            + f32::from(gaps) * (self.row_gap(scale) - scale.gap);
        let balance = if self.section.balance_row() {
            scale.balance()
        } else {
            0.0
        };
        let groups = if self.groups.is_some() {
            scale.gap + line(scale.label)
        } else {
            0.0
        };
        scale.head() + groups + rows + balance
    }

    /// 最不需要的重置倒數：剩餘最多的一列（完全沒用到的最先），一樣時取較下方的；
    /// 回傳（這一列用掉的百分比, 列）。
    fn spare_note(&self) -> Option<(u8, usize)> {
        let used = |row: &Row<'_>| row.quotas.iter().map(|q| q.used_pct).max().unwrap_or(0);
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.notes)
            .map(|(at, row)| (used(row), at))
            .min_by_key(|&(used, at)| (used, std::cmp::Reverse(at)))
    }

    /// 省略一列的重置倒數；一列一項時全部一起省略，不留下只有其中一項有倒數。
    fn drop_note(&mut self, at: usize) {
        let single = self.rows.iter().all(|row| row.quotas.len() == 1);
        for (i, row) in self.rows.iter_mut().enumerate() {
            if single || i == at {
                row.notes = false;
            }
        }
    }

    /// 精簡一步；回傳收起的項數，已經不能再精簡時為 `None`。
    fn trim(&mut self) -> Option<usize> {
        if let Some((_, at)) = self.spare_note() {
            self.drop_note(at);
            return Some(0);
        }
        (self.groups.is_some() || self.rows.len() > 1).then(|| self.hide_some())
    }

    /// 分欄時收起剩餘最多的一列；只剩一列時不再分欄，只留剩餘最少的一項。
    fn hide_row(&mut self) -> usize {
        let used = |row: &Row<'_>| row.quotas.iter().map(|q| q.used_pct).max();
        if self.rows.len() > 1 {
            let spare = (0..self.rows.len()).min_by_key(|&at| used(&self.rows[at]));
            return spare.map_or(0, |at| self.rows.remove(at).quotas.len());
        }
        self.groups = None;
        self.per_row = 1;
        self.hide_one();
        1
    }

    /// 收起一部分額度；回傳收起的項數。
    fn hide_some(&mut self) -> usize {
        if self.groups.is_some() {
            return self.hide_row();
        }
        self.hide_one();
        1
    }

    /// 收起剩餘最多的一項（最不需要注意的）。
    fn hide_one(&mut self) {
        let mut quotas: Vec<&Quota> = self.rows.iter().flat_map(|r| r.quotas.clone()).collect();
        if let Some(at) = (0..quotas.len()).min_by_key(|&i| quotas[i].used_pct) {
            quotas.remove(at);
        }
        self.arrange(&quotas);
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

    /// 6×4 的半寬欄：兩個群組、時段相同的服務一欄一個群組。
    fn grouped(sections: &[Section<'a>], quiet: bool, width: f32, scale: Scale) -> Self {
        let mut column = Self::new(sections, quiet, width, scale);
        column.blocks = column.blocks.into_iter().map(Block::split_groups).collect();
        column
    }

    /// 全部不寫自己一行的倒數，改接在時段後面。
    fn with_inline_resets(mut self) -> Self {
        for block in &mut self.blocks {
            block.inline = true;
            for row in &mut block.rows {
                row.notes = false;
            }
        }
        self
    }

    fn height(&self) -> f32 {
        let blocks: f32 = self.blocks.iter().map(|b| b.height(self.scale)).sum();
        let quiet = usize::from(self.quiet);
        let gaps = (self.blocks.len() + quiet).saturating_sub(1);
        let separators = f32::from(u8::try_from(gaps).unwrap_or(u8::MAX)) * SEPARATOR;
        blocks + separators + if self.quiet { ROW } else { 0.0 }
    }

    /// 左右兩欄額度的寬度比例，整欄一致：平時各半；名稱長到兩側都快碰到百分比時，
    /// 依實際需要分配，兩側留一樣的空隙。
    fn shares(&self) -> [f32; 2] {
        let mut needed = [0.0_f32; 2];
        let mut width = 0.0;
        for block in self.blocks.iter().filter(|b| b.per_row == 2) {
            width = block.width - CELL_GAP;
            for row in &block.rows {
                for (side, quota) in row.quotas.iter().enumerate().take(2) {
                    let label = text_ems(&block.label(quota)) * self.scale.label;
                    let value = block.section.value_ems * self.scale.value;
                    needed[side] = needed[side].max(label + value);
                }
            }
        }
        if needed[0].max(needed[1]) + 2.0 * CELL_AIR <= width / 2.0 {
            return [1.0, 1.0];
        }
        let air = (width - needed[0] - needed[1]) / 2.0;
        needed.map(|side| ((side + air) / width.max(1.0)).max(0.1))
    }

    /// 省略重置倒數直到放得進 `budget`（剩餘最多的先省略）；全部省略仍放不下時照樣回傳。
    fn drop_notes_to(mut self, budget: f32) -> Self {
        while self.height() > budget {
            let spare = self
                .blocks
                .iter()
                .enumerate()
                .filter_map(|(b, block)| block.spare_note().map(|(used, at)| (used, b, at)))
                .min_by_key(|&(used, b, at)| (used, std::cmp::Reverse((at, b))));
            let Some((_, b, at)) = spare else {
                break;
            };
            self.blocks[b].drop_note(at);
        }
        self
    }

    /// 精簡到放得進 `budget`：先省略重置倒數，最後才收起額度。
    fn shrink_to(self, budget: f32) -> Self {
        let mut this = self.drop_notes_to(budget);
        while this.height() > budget {
            let longest = (0..this.blocks.len())
                .max_by_key(|&b| this.blocks[b].rows.len())
                .filter(|&b| this.blocks[b].rows.len() > 1);
            if let Some(b) = longest {
                this.hidden += this.blocks[b].hide_some();
            } else if let Some(last) = this.blocks.pop() {
                let quotas = last.rows.iter().map(|r| r.quotas.len()).sum::<usize>();
                this.hidden += quotas + usize::from(last.section.balance_row());
            } else {
                break;
            }
        }
        this
    }
}

/// 服務區塊內剩餘高度的用法。
#[derive(Debug, Clone, Copy, PartialEq)]
enum Spacing {
    /// 靠上，間距固定
    Top,
    /// 分到名稱列與各列額度之間（卡片上只有這個服務時）
    Spread,
}

/// 6×4 左右兩欄：依固定順序分成前後兩段，各自由上往下排，兩欄的高度盡量接近。
#[derive(Debug, Clone)]
struct Grid<'a> {
    left: Column<'a>,
    right: Column<'a>,
}

impl<'a> Grid<'a> {
    /// `inline` 時倒數接在時段後面，不另佔一行。
    fn new(sections: &[Section<'a>], quiet: bool, width: f32, scale: Scale, inline: bool) -> Self {
        let mut left = Column::grouped(sections, false, width, scale);
        if inline {
            left = left.with_inline_resets();
        }
        // 區塊只排一次，由各自的高度決定在哪裡分成兩欄：沙盒的運算量有上限
        let heights: Vec<f32> = left.blocks.iter().map(|b| b.height(scale)).collect();
        let tail = if quiet { ROW + SEPARATOR } else { 0.0 };
        let tallest = |at: usize| {
            let (left, right) = heights.split_at(at);
            let sum = |part: &[f32]| part.iter().map(|height| height + SEPARATOR).sum::<f32>();
            sum(left).max(sum(right) + tail)
        };
        let half = sections.len().div_ceil(2);
        // 有兩排額度的服務佔兩格：另一欄高出太多時，少放一個服務
        let at = [half.saturating_sub(1), half + 1]
            .into_iter()
            .filter(|&at| at > 0 && at <= COLUMN_MAX && at < sections.len())
            .filter(|&at| sections.len() - at + usize::from(quiet) <= COLUMN_MAX)
            .find(|&at| tallest(at) + ROW < tallest(half))
            .unwrap_or(half);
        let blocks = left.blocks.split_off(at);
        let right = Column {
            scale,
            blocks,
            quiet,
            hidden: 0,
        };
        Self { left, right }
    }

    /// 較多的一欄有幾列；安靜列接在右欄的服務之後。
    fn rows(&self) -> usize {
        let right = self.right.blocks.len() + usize::from(self.right.quiet);
        self.left.blocks.len().max(right)
    }

    fn height(&self) -> f32 {
        self.left.height().max(self.right.height())
    }

    /// 較短的一欄把倒數寫成自己一行，用掉兩欄相差的高度；整張卡的高度不變。
    fn fill(mut self) -> Self {
        let limit = self.height();
        for column in [&mut self.left, &mut self.right] {
            let mut noted = column.clone();
            for row in noted.blocks.iter_mut().flat_map(|b| &mut b.rows) {
                row.notes = row.has_reset();
            }
            if noted.height() <= limit {
                *column = noted;
            }
        }
        self
    }

    /// 精簡到放得進 `budget`：每次精簡放不下的那一欄裡最高的一個服務。
    fn shrink_to(mut self, budget: f32) -> Self {
        for column in [&mut self.left, &mut self.right] {
            while column.height() > budget {
                let scale = column.scale;
                let mut tallest: Vec<usize> = (0..column.blocks.len()).collect();
                tallest.sort_by(|&a, &b| {
                    let height = |at: usize| column.blocks[at].height(scale);
                    height(b).total_cmp(&height(a))
                });
                let hidden = tallest.into_iter().find_map(|at| column.blocks[at].trim());
                match hidden {
                    Some(hidden) => column.hidden += hidden,
                    None => break,
                }
            }
        }
        self
    }

    /// 最小字級並精簡內容。服務多到只剩零星幾列放得下重置倒數時，整張卡都不寫，各列一致。
    fn compact(sections: &[Section<'a>], quiet: bool, width: f32, budget: f32) -> Self {
        let mut grid = Self::new(sections, quiet, width, Scale::NORMAL, false);
        if grid.rows() > DETAILED_MAX {
            for block in grid.left.blocks.iter_mut().chain(&mut grid.right.blocks) {
                block.inline = true;
                for row in &mut block.rows {
                    row.notes = false;
                }
            }
        }
        grid.shrink_to(budget)
    }

    /// 由大到小找第一組不必省略任何內容的字級；都放不下時用最小字級並精簡內容。
    fn fit(sections: &[Section<'a>], quiet: bool, width: f32, budget: f32) -> Self {
        Self::whole(sections, quiet, width, budget)
            .unwrap_or_else(|| Self::compact(sections, quiet, width, budget))
    }

    /// 放得下全部額度的排法：倒數各佔一行，或接在時段後面；都放不下時為 `None`。
    fn whole(sections: &[Section<'a>], quiet: bool, width: f32, budget: f32) -> Option<Self> {
        let grids = [Scale::ROOMY, Scale::COZY]
            .into_iter()
            .map(|scale| Self::new(sections, quiet, width, scale, false));
        let inline = Self::new(sections, quiet, width, Scale::NORMAL, true).fill();
        grids.chain([inline]).find(|grid| grid.height() <= budget)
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
/// 服務不接受 `DeskKit` 的連線；完整說明在設定的帳號清單。
const REFUSED_NOTE: &str = "服務拒絕連線";

/// 更新失敗時的標示：被服務拒絕時寫明原因。
const fn stale_note(refused: bool) -> &'static str {
    if refused { REFUSED_NOTE } else { STALE_NOTE }
}

/// 沒有上限的餘額的名稱。
const BALANCE_LABEL: &str = "餘額";
/// 還有另一種幣別的餘額，但這裡只放得下一項。
const BALANCE_LABEL_MORE: &str = "餘額 · 另有 1 項";
/// 同上，窄的卡片。
const BALANCE_LABEL_MORE_SHORT: &str = "餘額 +1";

/// 餘額的名稱：朗讀時接在金額後面的內容；其他文字為 `None`。
fn balance_suffix(label: &str) -> Option<&'static str> {
    match label {
        BALANCE_LABEL => Some(""),
        BALANCE_LABEL_MORE | BALANCE_LABEL_MORE_SHORT => Some("，另有 1 項"),
        _ => None,
    }
}

/// 沒有列出其他幣別的地方，餘額的名稱。
fn balance_label(usage: &ProviderUsage, short: bool) -> &'static str {
    match (usage.has_other_balance(), short) {
        (false, _) => BALANCE_LABEL,
        (true, false) => BALANCE_LABEL_MORE,
        (true, true) => BALANCE_LABEL_MORE_SHORT,
    }
}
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

fn card(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: PADDING,
        children,
    }
}

/// 內容很多的卡面：左右外距不變，上下改用 [`SNUG_PADDING`]。
fn snug_card(gap: f32, children: Vec<UiNode>) -> UiNode {
    const EDGE: f32 = 1.0;
    // 節點只有四邊相同的內距：左右不足的部分由兩個空欄補上
    // 空欄有彈性間隔，整列才會用滿卡片的高度
    let edge = || vstack(0.0, vec![UiNode::Spacer]).with_width(EDGE);
    let body = vstack(gap, children).with_flex_share(1.0);
    UiNode::VStack {
        gap: 0.0,
        padding: SNUG_PADDING,
        children: vec![hstack(
            PADDING - SNUG_PADDING - EDGE,
            vec![edge(), body, edge()],
        )],
    }
}

/// 內容放不下時（`snug`）才減少上下外距。
fn framed(snug: bool, gap: f32, children: Vec<UiNode>) -> UiNode {
    if snug {
        snug_card(gap, children)
    } else {
        card(gap, children)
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

/// 百分比的數字；`bar` 是進度條的顏色。
fn percent(pct: u8, size: f32, bar: SemanticColor) -> UiNode {
    let content = format!("{pct}%");
    text(content, size, 700, figure_color(bar), false)
}

/// 快用完時數字與進度條一起轉紅；平時是一般文字色，不用服務的專屬色。
fn figure_color(bar: SemanticColor) -> SemanticColor {
    if bar == SemanticColor::Danger {
        bar
    } else {
        SemanticColor::Primary
    }
}

fn text_button(action_id: &str, label: &str) -> UiNode {
    UiNode::Button {
        action_id: action_id.to_string(),
        label: label.to_string(),
        icon: None,
    }
}

/// 還沒登入時的下一步：開啟設定頁新增帳號。其他狀態由標題列的更新按鈕重試。
fn state_button(shown: Shown<'_>) -> Option<UiNode> {
    (shown == Shown::SignedOut).then(|| text_button("open_accounts", "新增帳號"))
}

/// 整張卡的標題。
fn overview_title() -> UiNode {
    text(
        OVERVIEW_TITLE,
        FONT_BODY_MIN_DIP,
        600,
        SemanticColor::Secondary,
        true,
    )
}

/// 更新失敗的標示。
fn warning(content: impl Into<String>, ellipsis: bool) -> UiNode {
    text(
        content,
        FONT_SECONDARY_MIN_DIP,
        500,
        SemanticColor::Warning,
        ellipsis,
    )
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
        Shown::NoData | Shown::Absent => ("還沒有用量", "稍後會自動更新"),
        Shown::SignedOut => ("請登入帳號", "登入後顯示官方用量"),
        Shown::Failed => ("無法取得用量", "稍後會自動重試"),
        Shown::Refused => (REFUSED_NOTE, "稍後會自動重試"),
    }
}

/// 沒有啟用任何服務時的卡面。
pub fn empty_card(size: WidgetSize) -> UiNode {
    if size.is_slim() {
        return slim_empty(size);
    }
    card(
        0.0,
        vec![
            overview_title(),
            empty_state(
                size,
                "spark",
                "未選擇任何服務",
                Some("請在設定中啟用服務"),
                None,
            ),
        ],
    )
}

impl<'a> View<'a> {
    fn sections(&self, data: &[usize]) -> Vec<Section<'a>> {
        data.iter()
            .filter_map(|&idx| match self.usage.shown(idx) {
                Shown::Data { usage, stale, .. } => Some(Section::new(
                    self.usage.provider(idx),
                    usage,
                    stale,
                    self.mode,
                )),
                _ => None,
            })
            .collect()
    }

    /// `剩 58%`／`已用 42%`：數字是主角，前面的字較小較淡。
    fn value(&self, pct: u8, size: f32, bar: SemanticColor) -> UiNode {
        hstack(2.0, self.value_parts(pct, size, bar).to_vec())
    }

    /// 直欄裡靠左的 [`Self::value`]。
    fn value_line(&self, pct: u8, size: f32, bar: SemanticColor) -> UiNode {
        let mut parts = self.value_parts(pct, size, bar).to_vec();
        parts.push(UiNode::Spacer);
        hstack(2.0, parts)
    }

    fn value_parts(&self, pct: u8, size: f32, bar: SemanticColor) -> [UiNode; 2] {
        let word = (size * 0.6).round().max(FONT_CAPTION_MIN_DIP);
        [
            text(self.mode.word(), word, 500, SemanticColor::Secondary, false),
            percent(pct, size, bar),
        ]
    }

    /// 更新按鈕放在一列的最右邊，按下之後的說明在它左邊。
    fn with_refresh(&self, mut row: Vec<UiNode>) -> Vec<UiNode> {
        row.extend(self.refresh.note().map(|line| {
            text(
                line,
                FONT_CAPTION_MIN_DIP,
                500,
                SemanticColor::Secondary,
                false,
            )
        }));
        row.push(self.refresh.button());
        row
    }

    /// 多個服務都是同一種舊結果時，各家名稱旁不再標示，回傳寫在頁尾的說明。
    fn shared_mark(sections: &mut [Section<'_>]) -> Option<&'static str> {
        let (first, rest) = sections.split_first()?;
        let same = |s: &Section<'_>| s.stale && s.refused == first.refused;
        if rest.is_empty() || !same(first) || !rest.iter().all(same) {
            return None;
        }
        let mark = stale_note(first.refused);
        for section in sections {
            section.marked = false;
        }
        Some(mark)
    }

    /// 細進度條。起訖同色、由比例倒寫到 0 時，宿主把它畫成單色條並以同色系的淡色當底軌。
    /// 剩 0% 時左端留一小點紅色：只剩淡色的底軌看不出是用完了。
    fn bar(pct: u8, color: SemanticColor) -> UiNode {
        let pct = if color == SemanticColor::Danger {
            pct.max(1)
        } else {
            pct
        };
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
        (label, after): (String, Option<String>),
        below: Option<String>,
        scale: Scale,
    ) -> UiNode {
        let (pct, color) = self.mode.metric(quota.used_pct, provider.color);
        let mut name = vec![note(label, scale.label)];
        // 時段與倒數都是時間：倒數降一級，才分得出哪個是哪個
        name.extend(after.map(|left| text(left, scale.label, 500, SemanticColor::Tertiary, false)));
        let mut children = vec![
            // 中間的彈性間隔兩側各一段：名稱與數值至少相距 2 DIP
            hstack(
                1.0,
                vec![
                    hstack(RESET_GAP, name),
                    UiNode::Spacer,
                    self.value(pct, scale.value, color),
                ],
            ),
            Self::bar(pct, color),
        ];
        children.extend(below.map(|line| note(line, scale.note)));
        vstack(0.0, children)
    }

    /// 服務圖示、名稱與方案；更新失敗時緊接在名稱後面標示。寬度不足時方案名稱先省略。
    fn head(
        &self,
        section: &Section<'_>,
        scale: Scale,
        width: f32,
        wide: bool,
        refresh: bool,
    ) -> UiNode {
        const GAP: f32 = 7.0;
        let provider = section.provider;
        let name = if wide { provider.title } else { provider.short };
        let mut children = vec![
            service_icon(provider, scale.icon),
            text(name, scale.title, 700, SemanticColor::Primary, false),
        ];
        let mut room = width - scale.icon - text_ems(name) * scale.title * 1.05 - GAP * 3.0 - 3.0;
        let balance = section
            .usage
            .balance
            .filter(|_| !section.balance_row())
            .map(|b| format!("{BALANCE_LABEL} {}", b.text()));
        if let Some(line) = &balance {
            room -= text_ems(line) * scale.label * 1.05 + GAP;
        }
        // 按下更新後的說明先於上次結果
        let note_text = self.refresh.note().filter(|_| refresh);
        let mark = (section.marked && note_text.is_none()).then(|| stale_note(section.refused));
        if refresh {
            room -= REFRESH_WIDTH + GAP;
        }
        if let Some(line) = note_text.or(mark) {
            room -= text_ems(line) * FONT_SECONDARY_MIN_DIP + GAP;
        }
        children.extend(mark.map(|line| warning(line, false)));
        // 連幾個字都放不下時省略方案名稱，不留下只有一兩個字的殘段
        if !section.usage.plan.is_empty() && room >= scale.title * 5.0 {
            let full = section.usage.plan.as_str();
            // 短名稱旁邊或放不下時去掉和服務名稱重複的開頭（ChatGPT Plus → Plus），再不行才以省略號結尾
            let short = full.strip_prefix(provider.short).map(str::trim_start);
            let tight = !wide || text_ems(full) * scale.title * 1.05 > room;
            let plan = short.filter(|s| tight && !s.is_empty()).unwrap_or(full);
            let plan = note(plan, scale.title);
            children.push(plan.with_width_range(None, Some(room)));
        }
        children.push(UiNode::Spacer);
        if let Some(line) = balance {
            children.push(text(line, scale.label, 600, SemanticColor::Primary, false));
        }
        if refresh {
            children = self.with_refresh(children);
        }
        hstack(GAP, children)
    }

    /// 沒有上限的餘額：名稱與數量，沒有進度條也沒有百分比。
    fn balance(section: &Section<'_>, scale: Scale, short: bool) -> Option<UiNode> {
        let amount = section.usage.balance?.text();
        Some(hstack(
            1.0,
            vec![
                note(balance_label(section.usage, short), scale.label),
                UiNode::Spacer,
                text(amount, scale.value, 700, SemanticColor::Primary, false),
            ],
        ))
    }

    /// 一個服務區塊。
    fn block(
        &self,
        block: &Block<'_>,
        scale: Scale,
        shares: [f32; 2],
        wide: bool,
        spacing: Spacing,
        refresh: bool,
    ) -> UiNode {
        let mut children = vec![self.head(&block.section, scale, block.width, wide, refresh)];
        if let Some(groups) = block.groups {
            let names = groups.into_iter().zip(shares).map(|(name, share)| {
                let name = text(name, scale.label, 600, SemanticColor::Secondary, true);
                hstack(0.0, vec![name, UiNode::Spacer]).with_flex_share(share)
            });
            if spacing == Spacing::Spread {
                children.push(UiNode::Spacer);
            }
            children.push(hstack(CELL_GAP, names.collect()));
        }
        let mut rows = Vec::with_capacity(block.rows.len());
        for (at, row) in block.rows.iter().enumerate() {
            // 群組名稱緊貼第一列
            if spacing == Spacing::Spread && (at > 0 || block.groups.is_none()) {
                rows.push(UiNode::Spacer);
            }
            let inline = block.inline_resets(row, scale, self.now_ms);
            let cells: Vec<UiNode> = row
                .quotas
                .iter()
                .enumerate()
                .map(|(at, quota)| {
                    let below = row
                        .notes
                        .then(|| reset_phrase(quota.reset_s, self.now_ms))
                        .flatten();
                    let after = inline.as_ref().and_then(|lines| lines.get(at).cloned());
                    let label = (block.label(quota), after);
                    self.cell(block.section.provider, quota, label, below, scale)
                })
                .collect();
            rows.push(if cells.len() == 1 {
                vstack(0.0, cells)
            } else {
                let cells = cells.into_iter().zip(shares);
                let sized = cells.map(|(cell, share)| cell.with_flex_share(share));
                hstack(CELL_GAP, sized.collect())
            });
        }
        if spacing == Spacing::Top && rows.len() > 1 {
            children.push(vstack(block.row_gap(scale), rows));
        } else {
            children.extend(rows);
        }
        if block.section.balance_row() {
            if spacing == Spacing::Spread {
                children.push(UiNode::Spacer);
            }
            children.extend(Self::balance(&block.section, scale, false));
        }
        // 每個彈性間隔都多一段間距：減半後總高度與沒有間隔時相同
        match spacing {
            Spacing::Spread => vstack(scale.gap / 2.0, children),
            Spacing::Top => vstack(scale.gap, children),
        }
    }

    /// 按了更新、還沒有結果時，沒有資料的服務寫「更新中…」。
    const fn effective(&self, shown: Shown<'a>) -> Shown<'a> {
        match shown {
            Shown::Failed | Shown::Refused | Shown::NoData if self.refresh.is_updating() => {
                Shown::Syncing
            }
            other => other,
        }
    }

    /// 多個服務共同的狀態：都相同時照寫；都失敗但原因不同時是「無法取得用量」；
    /// 有失敗也有還沒取得的，一律是「無資料」。
    fn common_state(&self, idxs: &[usize]) -> Shown<'a> {
        let states = || idxs.iter().map(|&idx| self.usage.shown(idx));
        let first = states().next().unwrap_or(Shown::NoData);
        if states().all(|state| state == first) {
            first
        } else if states().all(|state| matches!(state, Shown::Failed | Shown::Refused)) {
            Shown::Failed
        } else {
            Shown::NoData
        }
    }

    /// 已登入但沒有資料的服務合併為一列：圖示與狀態，只有一個服務時寫出名稱。
    fn quiet_row(&self, rest: &[usize]) -> UiNode {
        let state = self.effective(self.common_state(rest));
        // 圖示太多時只列前幾個並寫明數量，狀態文字才放得下；兩位數的數量再少一個圖示
        let icons = match rest.len() {
            all @ ..=5 => all,
            6..=12 => 3,
            _ => 2,
        };
        let mut children: Vec<UiNode> = rest
            .iter()
            .take(icons)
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
        } else if rest.len() > icons {
            let more = others_text(rest.len() - icons);
            children.push(note(more, FONT_CAPTION_MIN_DIP));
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

    /// 頁尾：更新時間（全部都是舊結果時改寫 `mark`）、收起的項數、其他頁的服務數與翻頁鈕。
    fn footer(&self, mark: Option<&str>, hidden: usize, others: usize) -> UiNode {
        const SIZE: f32 = FONT_CAPTION_MIN_DIP;
        let status = mark.map(|line| warning(line, false)).or_else(|| {
            let line = self.updated_text()?;
            Some(text(line, SIZE, 500, SemanticColor::Tertiary, true))
        });
        let mut children: Vec<UiNode> = status.into_iter().collect();
        if hidden > 0 {
            // 同一列可能也寫著收起的服務數：寫明這是額度
            children.push(note(format!("{}額度", hidden_text(hidden)), SIZE));
        }
        if others > 0 {
            children.push(Self::pager(others_text(others)));
        }
        children.push(UiNode::Spacer);
        hstack(CARD_GAP_DIP, children)
    }

    /// 頁尾的高度：沒有翻頁鈕時只有一行字。
    fn footer_height(others: usize) -> f32 {
        if others > 0 {
            ROW
        } else {
            line(FONT_CAPTION_MIN_DIP)
        }
    }

    /// 其他頁的服務數，翻頁鈕緊接在後面。
    fn pager(label: String) -> UiNode {
        hstack(
            0.0,
            vec![
                note(label, FONT_CAPTION_MIN_DIP),
                icon_button("next_page", "chevron_right:plain"),
            ],
        )
    }

    /// 一個服務一列時的標題列：標題、更新失敗的服務、其他頁的服務數與更新按鈕。
    fn title_row(&self, sections: &[Section<'_>], others: usize) -> UiNode {
        let marks: Vec<String> = [(false, STALE_NOTE), (true, REFUSED_NOTE)]
            .into_iter()
            .filter_map(|(refused, mark)| {
                let names: Vec<&str> = sections
                    .iter()
                    .filter(|s| s.stale && s.refused == refused)
                    .map(|s| s.provider.short)
                    .collect();
                if names.is_empty() {
                    None
                } else if names.len() == sections.len() {
                    Some(mark.to_string())
                } else {
                    Some(format!("{mark}：{}", names.join("、")))
                }
            })
            .collect();
        let mut children = vec![overview_title()];
        if !marks.is_empty() {
            children.push(warning(marks.join(" · "), true));
        }
        children.push(UiNode::Spacer);
        if others > 0 {
            children.push(Self::pager(others_text(others)));
        }
        hstack(6.0, self.with_refresh(children))
    }

    /// 一欄的節點：服務區塊與安靜列，以分隔線隔開；`refresh` 時更新按鈕在第一個名稱列。
    fn column(&self, column: &Column<'_>, rest: &[usize], refresh: bool) -> Vec<UiNode> {
        separated(self.column_parts(column, rest, refresh))
    }

    fn column_parts(&self, column: &Column<'_>, rest: &[usize], refresh: bool) -> Vec<UiNode> {
        let shares = column.shares();
        let spacing = if column.blocks.len() == 1 && rest.is_empty() {
            Spacing::Spread
        } else {
            Spacing::Top
        };
        let mut parts: Vec<UiNode> = column
            .blocks
            .iter()
            .enumerate()
            .map(|(at, b)| {
                let refresh = refresh && at == 0;
                self.block(b, column.scale, shares, true, spacing, refresh)
            })
            .collect();
        if !rest.is_empty() {
            parts.push(self.quiet_row(rest));
        }
        parts
    }

    /// 並排的兩欄，各欄的服務以分隔線隔開並用滿同樣的高度。
    fn grid(&self, grid: &Grid<'_>, rest: &[usize]) -> UiNode {
        let columns = [&grid.left, &grid.right].map(|column| {
            let shares = column.shares();
            let blocks = column.blocks.iter();
            let mut parts: Vec<UiNode> = blocks
                .map(|b| self.block(b, column.scale, shares, false, Spacing::Top, false))
                .collect();
            if column.quiet {
                parts.push(self.quiet_row(rest));
            }
            vstack(STACK_GAP, separated(parts)).with_flex_share(1.0)
        });
        hstack(2.0 * COLUMN_GAP, columns.to_vec())
    }

    /// 由大到小找第一組不必省略任何內容的字級；都放不下時用最小字級並精簡內容。
    fn fit(sections: &[Section<'a>], quiet: bool, width: f32, budget: f32) -> Column<'a> {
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
            .or_else(|| {
                // 倒數一起接在時段後面，不留下只有其中一個服務有倒數
                let column = Column::new(sections, quiet, width, Scale::COZY);
                Some(column.with_inline_resets()).filter(|column| column.height() <= budget)
            })
            .unwrap_or_else(|| Column::new(sections, quiet, width, Scale::NORMAL).shrink_to(budget))
    }

    /// 4×2 只有一筆餘額：大字的金額，底部是服務回報的組成。
    fn medium_balance(&self, section: &Section<'_>, balance: Balance, width: f32) -> UiNode {
        let head = self.head(section, Scale::LARGE, width, true, true);
        let mut children = vec![head, UiNode::Spacer, Self::amount(balance, 28.0)];
        if let Some(parts) = Self::balance_parts(section, FONT_SECONDARY_MIN_DIP) {
            children.extend([UiNode::Spacer, parts]);
        }
        children.push(UiNode::Spacer);
        snug_card(0.0, children)
    }

    /// 餘額的名稱與大字的金額。
    fn amount(balance: Balance, size: f32) -> UiNode {
        vstack(
            0.0,
            vec![
                note(BALANCE_LABEL, FONT_SECONDARY_MIN_DIP),
                text(balance.text(), size, 700, SemanticColor::Primary, true),
            ],
        )
    }

    /// 餘額的組成：同一種幣別的兩筆是一條兩段的比例條，左右兩端是各自的名稱與金額。
    fn balance_split(section: &Section<'_>, size: f32) -> Option<UiNode> {
        let [(left, a), (right, b)] = section.usage.parts.as_slice() else {
            return None;
        };
        let share = a.share_with(*b)?.clamp(0.03, 0.97);
        let segment = |color, share: f32| {
            UiNode::ProgressBar {
                label: String::new(),
                ratio: 1.0,
                value_text: String::new(),
                color,
            }
            .with_flex_share(share)
        };
        let amount = |part: &Balance| text(part.text(), size, 600, SemanticColor::Primary, false);
        let ends = |a: UiNode, b: UiNode| hstack(4.0, vec![a, UiNode::Spacer, b]);
        Some(vstack(
            2.0,
            vec![
                hstack(
                    2.0,
                    vec![
                        segment(section.provider.color, share),
                        segment(SemanticColor::Secondary, 1.0 - share),
                    ],
                ),
                ends(note(left.clone(), size), note(right.clone(), size)),
                ends(amount(a), amount(b)),
            ],
        ))
    }

    /// 餘額的組成：畫不出比例時一列一項。
    fn balance_parts(section: &Section<'_>, size: f32) -> Option<UiNode> {
        Self::balance_split(section, size).or_else(|| {
            let parts = &section.usage.parts;
            let rows = parts.iter().map(|(name, part)| {
                hstack(
                    4.0,
                    vec![
                        note(name.clone(), size),
                        UiNode::Spacer,
                        text(part.text(), size, 600, SemanticColor::Primary, false),
                    ],
                )
            });
            (!parts.is_empty()).then(|| vstack(6.0, rows.collect()))
        })
    }

    /// 4×2：兩個服務以內與大卡片相同的區塊；更多服務時每個服務精簡為一列。
    pub fn medium(&self, page: &Page, rest: &[usize]) -> UiNode {
        const WIDTH: f32 = 336.0 - 2.0 * PADDING;
        const HEIGHT: f32 = 160.0 - 2.0 * SNUG_PADDING;
        let quiet = !rest.is_empty();
        let (data, paged) = (page.data.as_slice(), page.others > 0);
        if !paged && data.len() + usize::from(quiet) <= 2 {
            let sections = self.sections(data);
            if let ([only], false) = (sections.as_slice(), quiet)
                && let (true, Some(balance)) = (only.balance_row(), only.usage.balance)
            {
                return self.medium_balance(only, balance, WIDTH);
            }
            let mut column = Self::fit(&sections, quiet, WIDTH, HEIGHT);
            if column.hidden > 0 {
                // 收起的項數也要有位置寫
                let budget = HEIGHT - line(FONT_CAPTION_MIN_DIP) - STACK_GAP;
                column = Column::new(&sections, quiet, WIDTH, Scale::NORMAL).shrink_to(budget);
            }
            let snug = column.height() > HEIGHT - SNUG_EXTRA || column.hidden > 0;
            let mut children = self.column(&column, rest, true);
            if children.len() == 1 {
                children.push(UiNode::Spacer);
            }
            if column.hidden > 0 {
                children.push(note(hidden_text(column.hidden), FONT_CAPTION_MIN_DIP));
            }
            return framed(snug, STACK_GAP, children);
        }
        let sections = self.sections(data);
        let mut rows: Vec<UiNode> = sections
            .iter()
            .map(|s| self.compact_row(s, false, true))
            .collect();
        if quiet {
            rows.push(self.quiet_row(rest));
        }
        let title = self.title_row(&sections, page.others);
        // 四列已用掉整張卡的高度，不再畫分隔線
        if rows.len() > 3 || paged {
            let mut children = vec![title];
            for row in rows {
                children.extend([UiNode::Spacer, row]);
            }
            return snug_card(0.0, children);
        }
        let mut children = vec![title, UiNode::Spacer];
        children.extend(separated(rows));
        card(0.0, children)
    }

    /// 精簡列：圖示與短名稱，右側是最多兩項額度；額度更多時只列剩餘最少的一項與收起的項數。
    /// `notes` 時在進度條下方加上重置倒數；卡片上方已經寫明是剩餘或已用時不必 `worded`。
    fn compact_row(&self, section: &Section<'_>, notes: bool, worded: bool) -> UiNode {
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
        if section.balance_row() {
            let amount = Self::balance(section, scale, false).map(|b| b.with_flex_share(1.0));
            let mut children = vec![title.with_width(COMPACT_NAME_WIDTH)];
            children.extend(amount);
            return hstack(CARD_GAP_COMPACT_DIP, children);
        }
        let quotas = &section.usage.quotas;
        let picked = if section.usage.items() > 2 {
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
        let hidden = section.usage.items() - picked.len();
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
            top.push(UiNode::Spacer);
            top.push(if worded {
                self.value(pct, scale.value, color)
            } else {
                percent(pct, scale.value, color)
            });
            let mut cell = vec![
                hstack(if hidden > 0 { 4.0 } else { 2.0 }, top),
                Self::bar(pct, color),
            ];
            if notes {
                let reset = short_reset_phrase(quota.reset_s, self.now_ms);
                cell.extend(reset.map(|line| note(line, scale.note)));
            }
            vstack(0.0, cell).with_flex_share(1.0)
        });
        let mut children = vec![title.with_width(COMPACT_NAME_WIDTH)];
        children.extend(cells);
        hstack(CARD_GAP_COMPACT_DIP, children)
    }

    /// 其他服務的數量用的顏色：其中一項額度快用完時是它的警示色，不必切換也看得到。
    fn others_color(&self, others: &[usize]) -> SemanticColor {
        let used = others
            .iter()
            .filter_map(|&idx| match self.usage.shown(idx) {
                Shown::Data { usage, .. } => usage.quotas.iter().map(|q| q.used_pct).max(),
                _ => None,
            });
        let most = used.max().unwrap_or(0);
        self.mode.metric(most, SemanticColor::Secondary).1
    }

    /// 2×2 的標題列：圖示、名稱、其他服務的數量與切換鈕，最右邊是更新按鈕。
    fn small_title(&self, provider: Provider, others: &[usize], has_data: bool) -> UiNode {
        let more = (!others.is_empty()).then(|| format!("+{}", others.len()));
        // 名稱較長時依序縮小字級與間距、以省略號結尾：數量與切換鈕固定都在
        let (chevron, gap) = (13.0, 4.0);
        let taken = more.as_ref().map_or(0.0, |more| {
            text_ems(more) * FONT_CAPTION_MIN_DIP + gap + chevron
        });
        let room = 160.0 - 2.0 * PADDING - REFRESH_WIDTH;
        let room = room - Scale::NORMAL.icon - gap - taken;
        // 十個以上的服務一律用小字：切換時名稱才不會忽大忽小
        let fits = others.len() < 10 && text_ems(provider.short) * FONT_BODY_MIN_DIP <= room;
        let (size, weight, icon_dip, chevron, gap) = if fits {
            (FONT_BODY_MIN_DIP, 700, Scale::NORMAL.icon, chevron, gap)
        } else {
            (FONT_CAPTION_MIN_DIP, 600, 16.0, 12.0, 2.0)
        };
        let icon = if has_data { service_icon } else { muted_icon };
        let name = text(provider.short, size, weight, SemanticColor::Primary, true);
        let mut service = vec![icon(provider, icon_dip), name];
        if let Some(more) = more {
            let color = self.others_color(others);
            let weight = if color == SemanticColor::Secondary {
                500
            } else {
                700
            };
            let button = icon_button("next_provider", "chevron_right:plain").with_width(chevron);
            let more = text(more, FONT_CAPTION_MIN_DIP, weight, color, false);
            service.push(hstack(0.0, vec![more, button, UiNode::Spacer]));
        } else {
            service.push(UiNode::Spacer);
        }
        let title = vec![
            hstack(gap, service).with_flex_share(1.0),
            self.refresh.button(),
        ];
        hstack(0.0, title)
    }

    /// 兩項同一種時段又同時重置時，倒數只寫一次。
    fn same_reset(&self, picked: &[&Quota]) -> Option<String> {
        let [a, b] = picked else {
            return None;
        };
        if a.window != b.window || a.reset_s != b.reset_s {
            return None;
        }
        let reset = short_reset_phrase(a.reset_s, self.now_ms)?;
        Some(format!("都是{}\u{200a}·\u{200a}{reset}", a.window.label()))
    }

    /// 2×2：單一服務；最多兩項額度，其餘寫明收起的項數。`others` 是可以切換到的其他服務。
    pub fn small(&self, idx: usize, others: &[usize]) -> UiNode {
        let provider = self.usage.provider(idx);
        let shown = self.effective(self.usage.shown(idx));
        let has_data = matches!(shown, Shown::Data { .. });
        let mut children = vec![self.small_title(provider, others, has_data), UiNode::Spacer];
        match shown {
            Shown::Data {
                usage,
                stale,
                refused,
            } => {
                let picked = most_urgent(&usage.quotas, 2);
                let hidden = usage.quotas.len() - picked.len();
                let balance = usage.balance.map(Balance::text);
                let scale = if picked.len() == 1 && picked[0].group.is_empty() {
                    Scale {
                        value: 24.0,
                        ..Scale::NORMAL
                    }
                } else {
                    Scale::NORMAL
                };
                let same = self.same_reset(&picked);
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
                    let below = below.filter(|_| same.is_none());
                    children.push(self.cell(provider, quota, (label, None), below, scale));
                    children.push(UiNode::Spacer);
                }
                if let Some(line) = same {
                    children.extend([note(line, FONT_CAPTION_MIN_DIP), UiNode::Spacer]);
                }
                let mut notes = Vec::new();
                let updating = self.refresh.note();
                if let Some(line) = updating {
                    notes.push(line.to_string());
                } else if stale {
                    // 2×2 沒有更新時間：放得下時同時寫明是上次的結果
                    let alone = hidden == 0 && (usage.balance.is_none() || usage.quotas.is_empty());
                    if refused && alone {
                        notes.push(STALE_NOTE.to_string());
                    }
                    notes.push(stale_note(refused).to_string());
                }
                match balance {
                    // 只有餘額：與單一額度相同的大字
                    Some(amount) if usage.quotas.is_empty() => {
                        children.extend([
                            note(balance_label(usage, false), Scale::NORMAL.label),
                            text(amount, 24.0, 700, SemanticColor::Primary, true),
                            UiNode::Spacer,
                        ]);
                        let section = Section::new(provider, usage, stale, self.mode);
                        let parts = Self::balance_split(&section, FONT_CAPTION_MIN_DIP);
                        // 底部要寫上次結果時放不下
                        if let Some(parts) = parts.filter(|_| notes.is_empty()) {
                            children.extend([parts, UiNode::Spacer]);
                        }
                    }
                    // 一行只放得下一種說明
                    _ if updating.is_some() => {}
                    Some(amount) if hidden == 0 && !stale => {
                        notes.push(format!("{BALANCE_LABEL} {amount}"));
                    }
                    Some(_) => notes.push(hidden_text(hidden + 1)),
                    None if hidden > 0 => notes.push(hidden_text(hidden)),
                    None => {}
                }
                if notes.is_empty() {
                    // 額度貼齊下緣；只有餘額時置中
                    if !usage.quotas.is_empty() {
                        children.pop();
                    }
                } else if stale && updating.is_none() {
                    children.push(warning(notes.join(" · "), true));
                } else {
                    children.push(note(notes.join(" · "), FONT_CAPTION_MIN_DIP));
                }
            }
            other => {
                let (headline, detail) = state_message(other);
                children.pop();
                children.push(empty_state(
                    WidgetSize::Small2x2,
                    "spark",
                    headline,
                    Some(detail),
                    state_button(other),
                ));
            }
        }
        // 有切換鈕的標題列較高：上緣少一點，名稱才和其他小工具的標題同高
        framed(!others.is_empty(), 0.0, children)
    }

    /// 2×2 以上整張卡都沒有資料：標題列與置中的狀態，沒有任何數字。各尺寸的標題相同。
    /// `linked` 是已連結的服務，沒有時是還沒登入。
    pub fn state_card(&self, linked: &[usize], size: WidgetSize) -> UiNode {
        let state = self.effective(if linked.is_empty() {
            self.usage.overall()
        } else {
            self.common_state(linked)
        });
        let (headline, detail) = state_message(state);
        let mut title = vec![overview_title(), UiNode::Spacer];
        let button = state_button(state);
        // 登入之前沒有東西可以更新
        if button.is_none() {
            title.push(self.refresh.button());
        }
        // 兩格高的卡片放不下按鈕時，上下外距少一點
        let short = matches!(size, WidgetSize::Small2x2 | WidgetSize::Medium4x2);
        framed(
            short && button.is_some(),
            0.0,
            vec![
                hstack(6.0, title),
                empty_state(size, "spark", headline, Some(detail), button),
            ],
        )
    }
}

fn hidden_text(count: usize) -> String {
    format!("另有 {count} 項")
}

/// 不在這一頁的服務數。
fn others_text(count: usize) -> String {
    format!("另有 {count} 個服務")
}

/// 整理朗讀文字：每條進度條唸出「服務、額度、百分比與重置倒數」一整句，組成它的文字不再各唸一次
/// （卡片摘要會合併重複的片段，分開唸時相同的百分比會消失）；圖示不朗讀，純圖示按鈕補上名稱。
pub fn describe(flat: &mut [FlatUiNode], mode: MetricMode) {
    let mut service = String::new();
    // 一欄一個群組時：欄首的群組名稱與節點，以及這個服務已經唸過幾條進度條
    let (mut groups, mut bars): (Vec<(usize, String)>, usize) = (Vec::new(), 0);
    let mut spoken: Vec<(usize, Option<String>)> = Vec::new();
    for (i, node) in flat.iter().enumerate() {
        match &node.kind {
            FlatNodeKind::Image { asset_id, .. } => {
                groups.clear();
                bars = 0;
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
                spoken.push((i, (!named && !service.is_empty()).then(|| service.clone())));
            }
            FlatNodeKind::Button {
                action_id, label, ..
            } => {
                let name = match action_id.as_str() {
                    // 更新按鈕的名稱（立即更新、更新中）由宿主提供
                    "fetch_now" if label.is_empty() => continue,
                    "next_provider" => "切換服務".to_string(),
                    "next_page" => "顯示其他服務".to_string(),
                    _ => label.clone(),
                };
                spoken.push((i, Some(name)));
            }
            // 「餘額」與數量合成一句
            FlatNodeKind::Text { content, .. } if balance_suffix(content).is_some() => {
                let amount = flat.iter().enumerate().skip(i + 1).find_map(|(j, n)| {
                    let FlatNodeKind::Text { content, .. } = &n.kind else {
                        return None;
                    };
                    Some((j, content))
                });
                if let Some((j, amount)) = amount {
                    spoken.push((i, None));
                    let suffix = balance_suffix(content).unwrap_or_default();
                    let line = format!("{service} {BALANCE_LABEL} {amount}{suffix}");
                    spoken.push((j, Some(line.trim().to_string())));
                }
            }
            FlatNodeKind::Text {
                content,
                weight: 600,
                color: SemanticColor::Secondary,
                ..
            } => {
                // 額度之後的名稱是下一個群組
                if bars > 0 {
                    groups.clear();
                    bars = 0;
                }
                groups.push((i, content.clone()));
            }
            // 餘額組成的比例條：旁邊已經有金額
            FlatNodeKind::ProgressBar { .. } => spoken.push((i, None)),
            FlatNodeKind::RangeBar { .. } => {
                // 節點依前序排列：同一格的文字緊接在格子的容器之後，直到離開這個子樹
                // 進度條與百分比在同一列時，名稱列在再上一層
                let index = |id: Option<u32>| id.and_then(|id| usize::try_from(id).ok());
                let mut cell = index(node.parent).unwrap_or(0);
                if matches!(flat[cell].kind, FlatNodeKind::HStack) {
                    cell = index(flat[cell].parent).unwrap_or(0);
                }
                let mut words = vec![service.clone()];
                if let [left, right] = groups.as_slice() {
                    let (at, name) = if bars % 2 == 0 { left } else { right };
                    words.push(name.clone());
                    spoken.push((*at, None));
                } else if let [(at, name)] = groups.as_slice() {
                    words.push(name.clone());
                    spoken.push((*at, None));
                }
                bars += 1;
                for (j, part) in flat.iter().enumerate().skip(cell + 1) {
                    if part.parent < Some(flat[cell].id) {
                        break;
                    }
                    if let FlatNodeKind::Text { content, .. } = &part.kind {
                        let content = content.trim_start_matches("[center]");
                        // 短名稱已經包含在服務名稱裡
                        if !service.starts_with(content) {
                            // 清單只寫數字：朗讀時補上是剩餘或已用
                            if content.ends_with('%')
                                && words.last().is_none_or(|last| last != mode.word())
                            {
                                words.push(mode.word().to_string());
                            }
                            words.push(content.replace('\u{200a}', " "));
                        }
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

/// 以五個內容最多的區塊驗證版面規劃（6×4 一欄的上限）。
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
