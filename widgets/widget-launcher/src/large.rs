//! 高型與大型卡片（2×4、4×4、6×4）的圖示網格，以及 2×2 以上共用的清單版面。
//!
//! 大卡片不放大圖示，而是放進更多格子：一律由左上角依使用者排的順序填滿等寬的格子。
//! 欄數只在固定的項目數變化（4×4：4 欄變 5 欄；6×4：6 欄變 8 欄），增刪一個項目時不會整片重排。
//! 列數少、下方有空間時，長名稱寫成兩行；項目很少時再寫網址或所在資料夾，但只寫得完整的。
//!
//! 清單的每一列是「種類圖示 + 名稱」的整列按鈕，下方是網址或所在資料夾；順序同樣由使用者
//! 決定，設定可以改成依類型分組。
//!
//! 每次重繪都有運算量上限（沙盒的 fuel），所以分欄只用列高計算，不反覆複製項目。

use deskkit_sdk::launcher::{self, MAX_LAUNCHER_ITEMS, TargetKind};
use deskkit_sdk::tile_icon::tile_height_dip;
use deskkit_sdk::{
    CARD_GAP_COMPACT_DIP, CARD_GAP_TIGHT_DIP, CARD_PADDING_DIP, FONT_CAPTION_MIN_DIP,
    FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize,
};

use crate::{ADD_ACTION_ID, Item, LauncherWidget, MORE_ACTION_ID, Slot};

/// 大卡片的圖示邊長 (DIP)：四列加上間距剛好填滿內容高度；卡片變大時圖示不變大。
const SIDE: u8 = 44;
/// 高型卡片單欄四個圖示磚時的圖示邊長 (DIP)。
const DENSE_SIDE: u8 = 36;
/// 名稱兩側的留白 (DIP)，由宿主繪製圖示磚時扣除。
const LABEL_INSET: f32 = 4.0;
/// 名稱下方每多一行（名稱的第二行、網址或所在資料夾）的高度 (DIP)。
const DETAIL_HEIGHT: f32 = 16.0;
/// 這麼多個項目以內，名稱下方寫網址或所在資料夾。
const MAX_DETAILED_ITEMS: usize = 8;
/// 說明最多幾個字元（目標可以長達 2,048 個，顯示時另以省略號截斷到格寬）。
const MAX_DETAIL_CHARS: usize = 64;
/// 分區小標題連同下方間距的高度 (DIP)。
const HEADING_HEIGHT: f32 = 20.0;
/// 小標題下方的間距 (DIP)。
const HEADING_GAP: f32 = 4.0;
/// 同一欄裡分區與分區的距離 (DIP)。
const SECTION_GAP: f32 = 10.0;
/// 清單一列的按鈕高度 (DIP)。
const ROW_BUTTON_HEIGHT: f32 = 24.0;
/// 清單按鈕裡文字的起點 (DIP)：說明與名稱對齊。
const ROW_TEXT_INSET: f32 = 31.0;
/// 清單按鈕裡圖示的起點 (DIP)：小標題與圖示對齊。
const ROW_ICON_INSET: f32 = 12.0;

/// 項目的種類分區。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Group {
    App,
    Web,
    File,
    Invalid,
}

const GROUPS: [Group; 4] = [Group::App, Group::Web, Group::File, Group::Invalid];

/// 一個分區：小標題與其中的項目（維持使用者排的順序）。
#[derive(Debug)]
pub(crate) struct Section<'a> {
    pub title: &'static str,
    pub slots: Vec<&'a Slot>,
}

impl Slot {
    const fn kind(&self) -> Option<TargetKind> {
        match &self.item {
            Item::Valid(entry) => Some(entry.kind),
            Item::Invalid { .. } => None,
        }
    }

    const fn group(&self) -> Group {
        match self.kind() {
            Some(TargetKind::App) => Group::App,
            Some(TargetKind::Web | TargetKind::Mail) => Group::Web,
            Some(TargetKind::Folder | TargetKind::Document) => Group::File,
            None => Group::Invalid,
        }
    }

    pub(crate) fn is_folder(&self) -> bool {
        self.kind() == Some(TargetKind::Folder)
    }

    /// 清單裡的種類圖示。
    const fn symbol(&self) -> &'static str {
        match self.kind() {
            Some(TargetKind::App) => "monitor",
            Some(TargetKind::Web) => "link",
            Some(TargetKind::Mail) => "envelope",
            Some(TargetKind::Folder) => "folder",
            Some(TargetKind::Document) => "copy",
            None => "close",
        }
    }

    /// 名稱下方的說明：網站的網址、收件地址、資料夾的路徑、App 與文件所在的資料夾；無效項目寫原因。
    pub(crate) fn detail(&self) -> String {
        match &self.item {
            Item::Valid(entry) => target_detail(&entry.target, entry.kind)
                .chars()
                .take(MAX_DETAIL_CHARS)
                .collect(),
            Item::Invalid { error, .. } => error.message_zh().to_string(),
        }
    }
}

/// 目標的簡短寫法（見 [`Slot::detail`]）。
fn target_detail(target: &str, kind: TargetKind) -> String {
    let trim = |text: &str| text.trim_end_matches(['\\', '/']).to_string();
    match kind {
        TargetKind::Web => {
            let rest = target.split_once("://").map_or(target, |(_, rest)| rest);
            let rest = rest.split(['?', '#']).next().unwrap_or_default();
            trim(rest.strip_prefix("www.").unwrap_or(rest))
        }
        TargetKind::Mail => {
            let address = target.split_once(':').map_or(target, |(_, rest)| rest);
            address.split('?').next().unwrap_or_default().to_string()
        }
        TargetKind::Folder => {
            let path = trim(target);
            // `%USERPROFILE%\Downloads`：變數名稱對使用者沒有意義
            match path.strip_prefix('%').and_then(|p| p.split_once("%\\")) {
                Some((_, rest)) => rest.to_string(),
                None => path,
            }
        }
        TargetKind::App | TargetKind::Document => {
            let mut parts = target.rsplit(['\\', '/']).skip(1);
            let parent = parts.next().unwrap_or_default();
            parent.trim_matches('%').to_string()
        }
    }
}

/// 圖示網格的排法。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Plan {
    pub columns: usize,
    /// 最多幾列
    pub rows: usize,
    pub side: u8,
    /// 名稱下方還能寫幾行（0–2）
    pub extra_lines: usize,
    row_gap: f32,
}

impl Plan {
    /// `tiles` 格（含「新增」）在 `height` 高的卡片裡的排法。
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    pub(crate) fn new(card: WidgetSize, tiles: usize, height: f32) -> Self {
        let columns = match (card, tiles) {
            (WidgetSize::XLarge6x4, ..=24) => 6,
            (WidgetSize::XLarge6x4, _) => 8,
            (WidgetSize::Large4x4, ..=16) => 4,
            (WidgetSize::Large4x4, _) => 5,
            (_, ..=4) => 1,
            _ => 2,
        };
        // 單欄四個圖示磚時略為縮小，名稱下方才寫得下說明
        let (side, row_gap) = if columns == 1 && tiles == 4 {
            (DENSE_SIDE, CARD_GAP_TIGHT_DIP)
        } else {
            (SIDE, CARD_PADDING_DIP)
        };
        let cell = tile_height_dip(f32::from(side));
        let rows = ((height + row_gap) / (cell + row_gap)).max(1.0) as usize;
        let used = tiles.div_ceil(columns).clamp(1, rows) as f32;
        let spare = height - used * cell - (used - 1.0) * row_gap;
        let extra_lines = (spare / (used * DETAIL_HEIGHT)).clamp(0.0, 2.0) as usize;
        Self {
            columns,
            rows,
            side,
            extra_lines,
            row_gap,
        }
    }

    pub(crate) const fn capacity(self) -> usize {
        self.columns * self.rows
    }

    /// 名稱與說明可用的寬度 (DIP)。
    #[allow(clippy::cast_precision_loss)]
    fn text_width(self, width: f32) -> f32 {
        let columns = self.columns as f32;
        (width - (columns - 1.0) * CARD_GAP_TIGHT_DIP) / columns - LABEL_INSET
    }
}

/// 一行放不下的名稱在空白或中日韓文字之間折成兩行；沒有可以折的地方（單一長字）時不折。
pub(crate) fn wrap_name(name: &str, width: f32) -> (&str, Option<&str>) {
    let mut used = 0.0;
    let mut split = None;
    let mut before = ' ';
    for (i, c) in name.char_indices() {
        if i > 0 && (c == ' ' || !c.is_ascii() || !before.is_ascii()) {
            split = Some(i);
        }
        used += estimated_width(c.encode_utf8(&mut [0; 4]));
        if used > width {
            return match split {
                Some(at) => (name[..at].trim_end(), Some(name[at..].trim_start())),
                None => (name, None),
            };
        }
        before = c;
    }
    (name, None)
}

/// 名稱與說明的約略寬度 (DIP)，寧可高估：中日韓文字算一個字級，其餘依字母寬窄估計。
fn estimated_width(text: &str) -> f32 {
    text.chars()
        .map(|c| match c {
            'i' | 'j' | 'l' | 't' | 'f' | 'r' | '.' | ':' | '/' | '\\' | '-' => 0.42,
            'm' | 'w' | 'M' | 'W' | '@' | '%' => 0.98,
            c if c.is_ascii_uppercase() => 0.74,
            c if c.is_ascii() => 0.62,
            _ => 1.0,
        })
        .sum::<f32>()
        * FONT_CAPTION_MIN_DIP
}

fn text(content: String, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content,
        size,
        weight,
        color,
        tabular_nums: false,
        ellipsis: true,
    }
}

fn stack(children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap: 0.0,
        padding: 0.0,
        children,
    }
}

/// 可以點的一格（圖示磚或清單列）。
#[derive(Debug, Clone, Copy, PartialEq)]
enum Cell<'a> {
    Item(&'a Slot),
    More(usize),
    Add,
}

/// 清單的一列。
#[derive(Debug, Clone, Copy, PartialEq)]
enum Row<'a> {
    Heading(&'static str),
    Cell(Cell<'a>),
}

impl Row<'_> {
    const fn is_heading(&self) -> bool {
        matches!(self, Self::Heading(_))
    }

    /// 「新增」或「其他」。
    const fn is_action(&self) -> bool {
        matches!(self, Self::Cell(Cell::Add | Cell::More(_)))
    }
}

/// 欄位由分區中間開始時，要在欄頂重複的小標題。
fn continued_title(rows: &[Row<'_>], top: usize) -> Option<&'static str> {
    rows.get(..=top)?
        .iter()
        .rposition(Row::is_heading)
        .filter(|heading| *heading != top)
        .and_then(|heading| match rows[heading] {
            Row::Heading(title) => Some(title),
            Row::Cell(_) => None,
        })
}

/// 分欄版面：分區由上往下排，排滿一欄再換下一欄。
#[derive(Debug, Clone, Copy)]
struct Flow {
    columns: usize,
    /// 項目一列的高度 (DIP)
    item_height: f32,
    /// 只有「新增」或「其他」的一列的高度 (DIP)
    action_height: f32,
    row_gap: f32,
}

impl Flow {
    fn row_height(self, row: &Row<'_>) -> f32 {
        match row {
            Row::Heading(_) => HEADING_HEIGHT,
            Row::Cell(_) if row.is_action() => self.action_height,
            Row::Cell(_) => self.item_height,
        }
    }

    /// 第 `index` 列上方的距離；`top` 為所在欄位的第一列。
    fn gap_above(self, rows: &[Row<'_>], index: usize, top: usize) -> f32 {
        if index == top || rows[index - 1].is_heading() {
            0.0
        } else if rows[index].is_heading()
            || (rows[index].is_action() && continued_title(rows, index).is_some())
        {
            // 「新增」不屬於任何分區，與最後一個分區隔開
            SECTION_GAP
        } else {
            self.row_gap
        }
    }

    /// `start..end` 各列的高度；由欄頂算起時包含重複的小標題。
    fn span_height(self, rows: &[Row<'_>], start: usize, end: usize, top: usize) -> f32 {
        let repeated = if start == top && continued_title(rows, top).is_some() {
            HEADING_HEIGHT
        } else {
            0.0
        };
        let rows: f32 = (start..end)
            .map(|i| self.gap_above(rows, i, top) + self.row_height(&rows[i]))
            .sum();
        repeated + rows
    }

    /// 每欄不超過 `limit` 時各欄結束的位置；欄數不夠時為 `None`。
    ///
    /// `split`：分區可以跨欄（小標題仍與第一列在一起，並在下一欄重複）；`one_each`：每個分區各占一欄。
    fn breaks(
        self,
        rows: &[Row<'_>],
        limit: f32,
        split: bool,
        one_each: bool,
    ) -> Option<Vec<usize>> {
        let mut ends = Vec::new();
        let (mut top, mut used, mut i) = (0, 0.0_f32, 0);
        while i < rows.len() {
            let end = if !split {
                (i + 1..rows.len())
                    .find(|n| rows[*n].is_heading())
                    .unwrap_or(rows.len())
            } else if rows[i].is_heading() {
                (i + 2).min(rows.len())
            } else {
                i + 1
            };
            // 「新增」與「其他」不會單獨落在下一欄的頂端
            let end = if rows.get(end).is_some_and(Row::is_action) {
                end + 1
            } else {
                end
            };
            let over = used + self.span_height(rows, i, end, top) > limit;
            if i > top && (over || (one_each && rows[i].is_heading())) {
                ends.push(i);
                if ends.len() >= self.columns {
                    return None;
                }
                top = i;
                used = 0.0;
            }
            used += self.span_height(rows, i, end, top);
            if used > limit {
                return None;
            }
            i = end;
        }
        ends.push(rows.len());
        Some(ends)
    }

    /// 各欄高度最平均的排法：先試一種一欄，再試分區不拆開，最後才讓分區跨欄。
    fn arrange(self, rows: &[Row<'_>], height: f32) -> Option<Vec<usize>> {
        const STEPS: u8 = 12;
        let balanced = |split: bool| {
            (1..=STEPS).find_map(|step| {
                let limit = height * f32::from(step) / f32::from(STEPS);
                self.breaks(rows, limit, split, false)
            })
        };
        let sections = rows.iter().filter(|r| r.is_heading()).count();
        if sections > 1 {
            self.breaks(rows, height, false, true)
                .or_else(|| balanced(false))
                .or_else(|| balanced(true))
        } else {
            balanced(true)
        }
    }

    /// 依欄位畫出各列，欄與欄之間一條細線。
    fn render(
        self,
        size: WidgetSize,
        rows: &[Row<'_>],
        ends: &[usize],
        draw: impl Fn(&Row<'_>) -> UiNode,
    ) -> UiNode {
        let mut children = Vec::new();
        let mut top = 0;
        for &end in ends {
            if top > 0 {
                children.push(UiNode::Divider { vertical: true });
            }
            let mut column = Vec::new();
            if let Some(title) = continued_title(rows, top) {
                column.push(draw(&Row::Heading(title)));
            }
            for (i, row) in rows.iter().enumerate().take(end).skip(top) {
                let gap = self.gap_above(rows, i, top);
                if gap > 0.0 {
                    column.push(gap_line(gap));
                }
                column.push(draw(row));
            }
            top = end;
            children.push(stack(column).with_flex_share(1.0));
        }
        // 只有一欄時不需要橫列
        let body = if children.len() == 1 {
            children.remove(0)
        } else {
            UiNode::HStack {
                gap: CARD_GAP_COMPACT_DIP,
                padding: 0.0,
                children,
            }
        };
        UiNode::VStack {
            gap: 0.0,
            padding: size.card_padding(),
            children: vec![body],
        }
    }
}

/// 把前 `shown` 個項目排成列，最後接上「新增」或「其他」。
fn list_rows<'a>(
    sections: &[Section<'a>],
    shown: usize,
    last: Option<Cell<'a>>,
    headings: bool,
) -> Vec<Row<'a>> {
    let mut left = shown;
    let mut rows = Vec::new();
    for section in sections {
        let take = section.slots.len().min(left);
        left -= take;
        if take > 0 && headings {
            rows.push(Row::Heading(section.title));
        }
        rows.extend(
            section.slots[..take]
                .iter()
                .map(|slot| Row::Cell(Cell::Item(slot))),
        );
    }
    rows.extend(last.map(Row::Cell));
    rows
}

/// 清單每列的按鈕：整列可點，平時不畫底色。
fn row_button(action_id: String, label: String, icon: &str) -> UiNode {
    UiNode::Button {
        action_id,
        label,
        icon: Some(format!("{icon}:plain")),
    }
    .with_size_hint(ROW_BUTTON_HEIGHT)
}

impl LauncherWidget {
    /// 有項目的分區；小標題只提到實際有的種類。
    pub(crate) fn sections(&self) -> Vec<Section<'_>> {
        GROUPS
            .into_iter()
            .filter_map(|group| {
                let slots: Vec<&Slot> = self.slots.iter().filter(|s| s.group() == group).collect();
                let has = |kind: TargetKind| slots.iter().any(|s| s.kind() == Some(kind));
                let title = match group {
                    Group::App => "App 與捷徑",
                    Group::Web if !has(TargetKind::Mail) => "網站",
                    Group::Web if !has(TargetKind::Web) => "郵件",
                    Group::Web => "網站與郵件",
                    Group::File if !has(TargetKind::Document) => "資料夾",
                    Group::File if !has(TargetKind::Folder) => "文件",
                    Group::File => "資料夾與文件",
                    Group::Invalid => "無法開啟",
                };
                (!slots.is_empty()).then_some(Section { title, slots })
            })
            .collect()
    }

    /// 還沒到上限時的「新增」格。
    fn add_cell(&self) -> Option<Cell<'_>> {
        (self.slots.len() < MAX_LAUNCHER_ITEMS).then_some(Cell::Add)
    }

    /// 圖示網格的排法。
    pub(crate) fn plan(&self, size: WidgetSize, height: f32) -> Plan {
        let tiles = self.slots.len() + usize::from(self.add_cell().is_some());
        Plan::new(size, tiles, height)
    }

    /// 一格：圖示磚，下方依序是名稱的第二行與說明，寫不下的省略。
    fn item_cell(&self, slot: &Slot, monogram: &str, plan: Plan, width: f32) -> UiNode {
        let mut tile = Self::item_tile(slot, plan.side, monogram);
        let mut lines = Vec::new();
        if plan.extra_lines > 0
            && let UiNode::Button { label, .. } = &mut tile
            && let (first, Some(second)) = wrap_name(label, width)
        {
            lines.push((second.to_string(), 500, SemanticColor::Primary));
            *label = first.to_string();
        }
        if self.slots.len() <= MAX_DETAILED_ITEMS && lines.len() < plan.extra_lines {
            let detail = slot.detail();
            if estimated_width(&detail) <= width {
                lines.push((detail, 400, SemanticColor::Tertiary));
            }
        }
        let mut children = vec![tile];
        children.extend(lines.into_iter().map(|(line, weight, color)| {
            text(
                format!("[center]{line}"),
                FONT_CAPTION_MIN_DIP,
                weight,
                color,
            )
        }));
        stack(children)
    }

    /// 2×4、4×4、6×4 的圖示版面：由左上角依使用者的順序填滿等寬的格子。
    pub(crate) fn render_icons(&self, size: WidgetSize, area: (f32, f32)) -> UiNode {
        let plan = self.plan(size, area.1);
        let width = plan.text_width(area.0);
        let capacity = plan.capacity();
        let total = self.slots.len();
        let shown = if total > capacity {
            capacity - 1
        } else {
            total
        };
        let visible = &self.slots[..shown];
        let labels: Vec<&str> = visible.iter().map(Slot::label).collect();
        let mut cells: Vec<UiNode> = visible
            .iter()
            .zip(&launcher::monograms(&labels))
            .map(|(slot, monogram)| self.item_cell(slot, monogram, plan, width))
            .collect();
        if shown < total {
            cells.push(stack(vec![Self::more_tile(total - shown, plan.side)]));
        } else if shown < capacity && self.add_cell().is_some() {
            cells.push(stack(vec![Self::add_tile(plan.side)]));
        }
        let mut rows = Vec::new();
        let mut cells = cells.into_iter().peekable();
        while cells.peek().is_some() {
            let row = cells.by_ref().take(plan.columns).collect();
            rows.push(cell_row(plan.columns, CARD_GAP_TIGHT_DIP, row));
        }
        UiNode::VStack {
            gap: plan.row_gap,
            padding: size.card_padding(),
            children: rows,
        }
    }

    /// 清單的分欄方式；2×2 只有名稱放得下，其他尺寸在名稱下方寫網址或所在資料夾。
    fn list_flow(size: WidgetSize) -> (Flow, bool) {
        let detail = size != WidgetSize::Small2x2;
        let columns = match size {
            WidgetSize::Medium4x2 | WidgetSize::Large4x4 => 2,
            WidgetSize::XLarge6x4 => 3,
            _ => 1,
        };
        let flow = Flow {
            columns,
            item_height: ROW_BUTTON_HEIGHT + if detail { DETAIL_HEIGHT } else { 0.0 },
            action_height: ROW_BUTTON_HEIGHT,
            // 名稱與自己的說明靠近，與下一項分開
            row_gap: if detail { CARD_GAP_TIGHT_DIP } else { 2.0 },
        };
        (flow, detail)
    }

    /// 清單的列與各欄結束的位置；放不下時由後面的項目開始收進「其他 N 個」。
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn list_layout(&self, size: WidgetSize, height: f32) -> (Vec<Row<'_>>, Vec<usize>) {
        let (flow, _) = Self::list_flow(size);
        // 小卡片沒有放小標題的空間，但順序同樣依類型排
        let headings = self.group && matches!(size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4);
        let sections = if self.group {
            self.sections()
        } else {
            vec![Section {
                title: "",
                slots: self.slots.iter().collect(),
            }]
        };
        let total = self.slots.len();
        // 全部放得下但差「新增」一列時不顯示它（右鍵選單與設定都能新增）
        for last in [self.add_cell(), None] {
            let rows = list_rows(&sections, total, last, headings);
            if let Some(ends) = flow.arrange(&rows, height) {
                return (rows, ends);
            }
        }
        // 不算小標題時最多放得下的數量，由此往下找
        let per_column = (height + flow.row_gap) / (flow.item_height + flow.row_gap);
        let most = (per_column as usize * flow.columns).min(total.saturating_sub(1));
        (1..=most)
            .rev()
            .find_map(|shown| {
                let more = Some(Cell::More(total - shown));
                let rows = list_rows(&sections, shown, more, headings);
                let ends = flow.arrange(&rows, height)?;
                Some((rows, ends))
            })
            .unwrap_or_default()
    }

    /// 清單版面。
    pub(crate) fn render_list(&self, size: WidgetSize, height: f32) -> UiNode {
        let (flow, detail) = Self::list_flow(size);
        let (rows, ends) = self.list_layout(size, height);
        flow.render(size, &rows, &ends, |row| match row {
            Row::Heading(title) => inset(ROW_ICON_INSET, heading(title)),
            Row::Cell(cell) => Self::list_row(cell, detail),
        })
    }

    fn list_row(cell: &Cell<'_>, detail: bool) -> UiNode {
        let slot = match cell {
            Cell::More(count) => {
                return row_button(
                    MORE_ACTION_ID.to_string(),
                    format!("其他 {count} 個"),
                    "app_grid",
                );
            }
            Cell::Add => {
                return row_button(ADD_ACTION_ID.to_string(), "新增".to_string(), "plus");
            }
            Cell::Item(slot) => slot,
        };
        let name = match &slot.item {
            Item::Invalid { label: None, .. } => "無效項目",
            _ => slot.label(),
        };
        let open = row_button(
            launcher::open_tile_action(slot.slot),
            name.to_string(),
            slot.symbol(),
        );
        if !detail {
            return open;
        }
        let detail = text(
            slot.detail(),
            FONT_CAPTION_MIN_DIP,
            400,
            SemanticColor::Tertiary,
        );
        stack(vec![open, inset(ROW_TEXT_INSET, detail)])
    }
}

/// 分區小標題，連同下方的間距。
fn heading(title: &str) -> UiNode {
    let title = text(
        title.to_string(),
        FONT_SECONDARY_MIN_DIP,
        600,
        SemanticColor::Secondary,
    );
    stack(vec![title, gap_line(HEADING_GAP)])
}

/// 等寬的一列；不足 `columns` 格時以空格補滿，欄位才會對齊。
fn cell_row(columns: usize, gap: f32, mut cells: Vec<UiNode>) -> UiNode {
    if columns == 1 && cells.len() == 1 {
        return cells.remove(0);
    }
    cells.resize_with(columns.max(cells.len()), || stack(Vec::new()));
    UiNode::HStack {
        gap,
        padding: 0.0,
        children: cells
            .into_iter()
            .map(|cell| cell.with_flex_share(1.0))
            .collect(),
    }
}

/// 固定寬度的左側留白與內容。
fn inset(width: f32, content: UiNode) -> UiNode {
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![
            stack(Vec::new()).with_width(width),
            content.with_flex_share(1.0),
        ],
    }
}

/// 固定高度的空白。
fn gap_line(height: f32) -> UiNode {
    UiNode::VStack {
        gap: 0.0,
        padding: height * 0.5,
        children: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_sdk::Widget;

    fn widget(apps: usize, sites: usize, folders: usize) -> LauncherWidget {
        let lines: Vec<String> = (0..apps)
            .map(|i| format!("App {i} | C:\\Tools\\Box{i}\\app.exe"))
            .chain((0..sites).map(|i| format!("https://site{i}.example/a?b=c")))
            .chain((0..folders).map(|i| format!("D:\\Work{i}\\")))
            .enumerate()
            .map(|(i, line)| format!("item_{}={line}", i + 1))
            .collect();
        let mut w = LauncherWidget::default();
        assert!(w.on_init(&lines.join("\n")).is_ok());
        w
    }

    #[test]
    fn details_are_short_and_readable() {
        for (target, kind, expected) in [
            (
                "https://www.github.com/deskkit/?a=1",
                TargetKind::Web,
                "github.com/deskkit",
            ),
            ("https://notion.so", TargetKind::Web, "notion.so"),
            (
                "mailto:a@example.com?subject=x",
                TargetKind::Mail,
                "a@example.com",
            ),
            ("%USERPROFILE%\\Downloads", TargetKind::Folder, "Downloads"),
            ("D:\\Projects\\", TargetKind::Folder, "D:\\Projects"),
            (
                "C:\\Program Files\\VS Code\\Code.exe",
                TargetKind::App,
                "VS Code",
            ),
            ("D:\\report.pdf", TargetKind::Document, "D:"),
        ] {
            assert_eq!(target_detail(target, kind), expected, "{target}");
        }
    }

    /// 大卡片的欄數只在固定的項目數變化；圖示不隨項目數量變大，也都放得下。
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn density_changes_only_at_fixed_counts() {
        for (size, sparse, step, dense, cells) in [
            (WidgetSize::Tall2x4, 1, 3, 2, 8),
            (WidgetSize::Large4x4, 4, 15, 5, 20),
            (WidgetSize::XLarge6x4, 6, 23, 8, 32),
        ] {
            let height = size.content_dimensions().1;
            for count in 1..=MAX_LAUNCHER_ITEMS {
                let plan = widget(0, count, 0).plan(size, height);
                let columns = if count <= step { sparse } else { dense };
                assert_eq!(plan.columns, columns, "{size:?} {count}");
                assert!(plan.side <= SIDE);
                if count > step {
                    assert_eq!((plan.side, plan.capacity()), (SIDE, cells), "{size:?}");
                } else {
                    assert!(plan.capacity() > count, "{size:?} {count}：新增格也放得下");
                }
                let used = (count + 1).div_ceil(plan.columns).min(plan.rows) as f32;
                let cell =
                    tile_height_dip(f32::from(plan.side)) + plan.extra_lines as f32 * DETAIL_HEIGHT;
                assert!(used * cell + (used - 1.0) * plan.row_gap <= height);
            }
        }
    }

    #[test]
    fn long_names_wrap_between_words() {
        for (name, expected) in [
            ("GitHub", ("GitHub", None)),
            ("Visual Studio Code", ("Visual", Some("Studio Code"))),
            (
                "公司共用行事曆與會議室",
                ("公司共用行事", Some("曆與會議室")),
            ),
            ("工作 Notion", ("工作", Some("Notion"))),
            ("Supercalifragilistic", ("Supercalifragilistic", None)),
        ] {
            assert_eq!(wrap_name(name, 69.0), expected, "{name}");
        }
    }

    /// 網址只在寫得完整時才寫，不出現半截的網址；項目多時只有名稱。
    #[test]
    fn addresses_appear_only_where_they_fit() {
        let texts = |config: &str| -> Vec<String> {
            let mut w = LauncherWidget::default();
            assert!(w.on_init(config).is_ok());
            w.render_icons(WidgetSize::Large4x4, (304.0, 304.0))
                .to_flat_nodes()
                .into_iter()
                .filter_map(|n| match n.kind {
                    deskkit_sdk::FlatNodeKind::Text { content, .. } => Some(content),
                    _ => None,
                })
                .collect()
        };
        let few = "item_1=https://notion.so\nitem_2=行事曆 | https://calendar.example.com/a/b";
        assert_eq!(texts(few), ["[center]notion.so"]);
        let many: Vec<String> = (1..=9)
            .map(|i| format!("item_{i}=A | https://x.com"))
            .collect();
        assert_eq!(texts(&many.join("\n")).len(), 0);
    }

    /// 清單：每一欄都放得下，「新增」與「其他」永遠在最後而且不單獨成欄。
    #[test]
    fn lists_fit_and_end_with_the_action() {
        for counts in [
            (6, 6, 4),
            (1, 0, 0),
            (32, 0, 0),
            (1, 30, 1),
            (0, 8, 8),
            (3, 2, 2),
        ] {
            for group in [false, true] {
                let mut w = widget(counts.0, counts.1, counts.2);
                w.group = group;
                for size in WidgetSize::ALL.into_iter().filter(|s| !s.is_slim()) {
                    let height = size.content_dimensions().1;
                    let (flow, _) = LauncherWidget::list_flow(size);
                    let (rows, ends) = w.list_layout(size, height);
                    let context = format!("{size:?} {counts:?} {group}");
                    assert!(!ends.is_empty() && ends.len() <= flow.columns, "{context}");
                    let mut top = 0;
                    for end in ends {
                        assert!(
                            flow.span_height(&rows, top, end, top) <= height,
                            "{context}"
                        );
                        assert!(end == 1 || !rows[top].is_action(), "{context}");
                        top = end;
                    }
                    let actions = rows.iter().filter(|r| r.is_action()).count();
                    assert_eq!(actions, usize::from(rows[rows.len() - 1].is_action()));
                }
            }
        }
    }

    #[test]
    fn lists_keep_the_users_order_unless_grouped() {
        let config = "item_1=D:\\Work\nitem_2=https://a.com\nitem_3=notepad.exe\nitem_4=D:\\Music";
        let order = |config: &str| {
            let mut w = LauncherWidget::default();
            assert!(w.on_init(config).is_ok());
            let (rows, _) = w.list_layout(WidgetSize::Large4x4, 304.0);
            rows.iter()
                .map(|row| match row {
                    Row::Heading(title) => (*title).to_string(),
                    Row::Cell(Cell::Item(slot)) => slot.slot.to_string(),
                    Row::Cell(_) => "+".to_string(),
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(order(config), "1 2 3 4 +");
        assert_eq!(
            order(&format!("group_by_kind=true\n{config}")),
            "網站 2 資料夾 1 4 無法開啟 3 +"
        );
    }

    /// 跨欄的分區在下一欄重複小標題。
    #[test]
    fn split_sections_repeat_their_heading() {
        let mut w = widget(1, 11, 2);
        w.group = true;
        let (rows, ends) = w.list_layout(WidgetSize::XLarge6x4, 304.0);
        assert_eq!(continued_title(&rows, 0), None);
        assert!(
            ends.iter()
                .any(|end| continued_title(&rows, *end) == Some("網站"))
        );
    }
}
