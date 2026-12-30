//! 待辦高四格的版面（2×4、4×4、6×4）：未完成與已完成分區、完成進度、今天與最近 7 天的完成數。
//!
//! 項目多時每列 24 DIP 緊密排列；項目少時長標題排成兩行，空出來的高度留給最近 7 天的紀錄。

use super::edit::{due_label, due_node, due_width};
use super::{
    AccountLink, CHECK_GAP, COMPACT_TEXT_SIZE, Entry, HEADER_LIFT, NotesStyle, ROOMY_TEXT_SIZE,
    ROOT_PADDING, TEXT_INDENT, TITLE, TodoMode, TodoSource,
};
use crate::history::Day;
use crate::sections::{
    chart_height, facts, heading, label, ratio, space, stack, value, week_columns,
};
use crate::shared::{column, row, shown_text, wrap_point, wrap_two};
use deskkit_sdk::{FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize};

/// 標題列以下可用的高度 (DIP)。
const BODY_HEIGHT: f32 = 270.0;
/// 緊密排列時的列高 (DIP)：等於勾選鈕的點擊範圍。
const DENSE_ROW: f32 = 24.0;
/// 13 DIP 的標題排成兩行時的列高 (DIP)。
const DENSE_ROW_WRAPPED: f32 = 36.0;
/// 15 DIP 的標題排成兩行時的列高 (DIP)。
const ROOMY_ROW_WRAPPED: f32 = 40.0;
/// 小標題連同其下間距的高度 (DIP)。
const HEADING: f32 = 18.0;
/// 區塊之間的分隔線連同上下間距的高度 (DIP)。
const BREAK: f32 = 13.0;
/// 2×4 雲端狀態列的高度 (DIP)；其他尺寸寫在標題列。
const CLOUD: f32 = 22.0;
/// 高度夠時的列高 (DIP)；不為了填滿卡片再拉大。
const ROOMY_ROW: f32 = 30.0;
/// 至多這麼多項時用 15 DIP。
const LARGE_TEXT_ITEMS: usize = 5;
/// 最近 7 天直條圖的直條高度 (DIP)。
const CHART: f32 = 36.0;
/// 標題列進度條的寬度 (DIP)：4×2 與 4×4、6×4。2×4 放不下，只寫數字。
const HEADER_BARS: [f32; 2] = [72.0, 96.0];
/// 已完成的項目至少保留的列數：剛勾掉的項目看得到、可以改回來。
const MIN_DONE_ROWS: usize = 2;
/// 雙欄中，未完成超過此數時平均分到兩欄。
const BOARD_SPLIT: usize = 5;
/// 比這個窄的清單只寫「逾期」，不寫幾天 (DIP)。
const NARROW_LIST: f32 = 200.0;
/// 編輯畫面在 4×4 上半部的高度 (DIP)。
const EDIT_HEIGHT: f32 = 104.0;
/// 4×4 編輯畫面三列日期按鍵的間距 (DIP)：三列各 28 DIP。
const EDIT_GAP: f32 = 10.0;
/// 各來源數量的列高 (DIP)。
const SOURCE_ROW: f32 = 21.0;
/// 6×4 左右兩欄的寬度 (DIP)。
const WIDE_LEFT: f32 = 296.0;
const WIDE_RIGHT: f32 = 151.0;
/// 6×4 待辦很少、已完成較多時兩欄各半的寬度 (DIP)。
const WIDE_HALF: f32 = 223.5;
/// 待辦至多這麼多項時可以改為各半。
const FEW_OPEN: usize = 3;
/// 「焦點」圓環的直徑 (DIP)。
const RING: f32 = 64.0;
/// 6×4「焦點」的左欄寬 (DIP)。
const FOCUS_SIDE: f32 = 151.0;

/// 一區清單：小標題、項目與放不下時的說明。
struct Block<'a> {
    name: String,
    note: Option<String>,
    entries: Vec<Entry<'a>>,
    /// 放得下的列數
    rows: usize,
}

impl Block<'_> {
    fn shown(&self) -> usize {
        self.rows.min(self.entries.len())
    }
}

/// 最近 7 天的完成數。
struct Week {
    days: [Day; 7],
    today: u32,
    total: u32,
    streak: u32,
}

impl Week {
    /// 直條圖與小標題。
    fn chart(&self, height: f32, name: &str, note: Option<String>) -> UiNode {
        week_columns(&self.days, |d| d.count, height, heading(name, note))
    }

    /// 小標題寫出今天與這 7 天的數量，不必另外列數字。
    fn titled_chart(&self, narrow: bool) -> UiNode {
        let (today, total) = (self.today, self.total);
        if narrow {
            let note = format!("7 天 {total} 項");
            self.chart(CHART, &format!("今天 {today} 項"), Some(note))
        } else {
            let note = format!("近 7 天 {total} 項，連續 {} 天", self.streak);
            self.chart(CHART, &format!("今天完成 {today} 項"), Some(note))
        }
    }
}

/// 一列待辦的排法。
#[derive(Clone, Copy)]
struct RowShape {
    size: f32,
    height: f32,
    /// 超過這個寬度時排成兩行；`None` 為一行
    wrap: Option<f32>,
}

/// 一欄清單共用的字級與列高。
#[derive(Clone, Copy)]
struct ListStyle {
    size: f32,
    height: f32,
    /// 放不下的標題排成兩行
    wrap: bool,
}

impl ListStyle {
    /// 並排的兩欄用同一種字級與列高：取較小的；換行與否各欄自己決定，列高變小時一定還放得下。
    fn beside(self, other: Self) -> Self {
        Self {
            size: self.size.min(other.size),
            height: self.height.min(other.height),
            wrap: self.wrap,
        }
    }
}

/// 高度內可放的列數。
fn rows_in(height: f32) -> usize {
    // 高度為正且遠小於 usize 的範圍
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rows = (height.max(0.0) / DENSE_ROW) as usize;
    rows
}

fn rows_height(rows: usize) -> f32 {
    #[allow(clippy::cast_precision_loss)]
    let height = rows as f32 * DENSE_ROW;
    height
}

impl TodoMode {
    /// 未完成的項目數。
    #[must_use]
    pub fn open_count(&self) -> usize {
        self.items.iter().filter(|it| !it.done).count()
    }

    /// 高四格的整張卡片。
    pub(super) fn render_tall(
        &self,
        size: WidgetSize,
        pending: &[Entry<'_>],
        done: &[Entry<'_>],
    ) -> UiNode {
        // 寬的卡片把雲端狀態寫在標題列，2×4 才另外占一列
        let status = self.tall_status(size);
        let narrow = size == WidgetSize::Tall2x4;
        let mut height = BODY_HEIGHT;
        let mut body = Vec::new();
        let mut title_note = None;
        // 清單的進度寫在標題列；「焦點」以圓環表示。較長的訊息先用掉這個位置
        let message = self.cloud_message().is_some() || self.refresh_note().is_some();
        let mut progress = self
            .header_progress(size)
            .filter(|_| size == WidgetSize::XLarge6x4 || !message);
        if narrow {
            if let Some(text) = status {
                height -= CLOUD;
                let text = UiNode::caption(text, FONT_SECONDARY_MIN_DIP, false);
                // 標題列已有更新按鈕，進度改放在這一列
                body.push(match progress.take() {
                    Some(count) => row(6.0, vec![text, UiNode::Spacer, count]),
                    None => text,
                });
                body.push(space(2.0));
            } else if self.accounts.any_linked() {
                progress = None;
            }
        } else {
            title_note = status;
        }
        body.push(if self.items.is_empty() {
            self.resting(Self::empty_list(size), size)
        } else if self.style == NotesStyle::FocusTop && pending.is_empty() {
            self.resting(Self::finished_hint(), size)
        } else {
            match (self.style, size) {
                (NotesStyle::FocusTop, WidgetSize::XLarge6x4) => self.focus_wide(pending, height),
                (NotesStyle::FocusTop, _) => self.focus_column(size, pending, height),
                (NotesStyle::CompactGrid, WidgetSize::Large4x4 | WidgetSize::XLarge6x4) => {
                    self.board(size, pending, done, height)
                }
                (_, WidgetSize::XLarge6x4) => self.list_wide(pending, done, height),
                _ => self.list_column(size, pending, done, height),
            }
        });
        UiNode::VStack {
            gap: 4.0,
            padding: ROOT_PADDING,
            children: vec![
                self.header(TITLE, title_note, progress),
                UiNode::VStack {
                    gap: 2.0,
                    padding: HEADER_LIFT,
                    children: body,
                }
                .with_flex_share(1.0),
            ],
        }
    }

    /// 編輯時：2×2、4×2 與 2×4 整張都是編輯畫面；4×4 在清單上方、6×4 在清單右側。
    pub(super) fn edit_body(
        &self,
        size: WidgetSize,
        (idx, item): Entry<'_>,
        pending: &[Entry<'_>],
        done: &[Entry<'_>],
    ) -> UiNode {
        // 要使用者決定的修改在同一個位置改為兩個選擇
        let editor = |width: f32| {
            self.decision(idx, item, size, width)
                .unwrap_or_else(|| match size {
                    WidgetSize::Small2x2 => self.edit_small(idx, item),
                    WidgetSize::Tall2x4 | WidgetSize::XLarge6x4 => self.edit_tall(idx, item, width),
                    WidgetSize::Large4x4 => self.edit_medium(idx, item, Some(EDIT_GAP)),
                    _ => self.edit_medium(idx, item, None),
                })
        };
        match size {
            WidgetSize::Small2x2 | WidgetSize::Tall2x4 => return editor(128.0),
            WidgetSize::Medium4x2 => return editor(304.0),
            _ => {}
        }
        let (width, height) = if size == WidgetSize::Large4x4 {
            (304.0, BODY_HEIGHT - EDIT_HEIGHT - BREAK)
        } else {
            (WIDE_LEFT, BODY_HEIGHT)
        };
        let blocks = Self::open_and_done(pending, done, height, None);
        let list = self.blocks(blocks, width, height, self.mixed_sources());
        if size == WidgetSize::Large4x4 {
            return stack(vec![editor(304.0).with_size_hint(EDIT_HEIGHT), list]);
        }
        side_by_side(
            list.with_width(WIDE_LEFT),
            editor(WIDE_RIGHT).with_width(WIDE_RIGHT),
        )
    }

    fn tall_status(&self, size: WidgetSize) -> Option<String> {
        if let Some(note) = self.refresh_note() {
            return Some(note.to_string());
        }
        // 標題列還有更新按鈕：6×4 寫不下三個帳號的名稱，其他尺寸寫不下兩個
        self.column_cloud_status(if size == WidgetSize::XLarge6x4 { 3 } else { 2 })
    }

    /// 沒有未完成的項目：置中的說明，其下為最近 7 天的完成數。
    fn resting(&self, hint: UiNode, size: WidgetSize) -> UiNode {
        let mut children = vec![hint];
        if let Some(week) = self.week() {
            children.push(UiNode::divider());
            children.push(week.titled_chart(size == WidgetSize::Tall2x4));
        }
        column(8.0, children).with_flex_share(1.0)
    }

    /// 最近 7 天的完成數；一項都沒有時為 `None`（不畫空的圖表）。
    fn week(&self) -> Option<Week> {
        let today = self.clock.today()?;
        let days = self.log.week(today);
        let total = days.iter().map(|d| d.count).sum();
        (total > 0).then(|| Week {
            days,
            today: self.log.on(today).count,
            total,
            streak: self.log.streak(today),
        })
    }

    pub(super) fn done_count(&self) -> usize {
        self.items.len() - self.open_count()
    }

    pub(super) fn done_ratio(&self) -> f32 {
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        ratio(count(self.done_count()), count(self.items.len()))
    }

    fn done_color(&self) -> SemanticColor {
        if self.open_count() == 0 {
            SemanticColor::Success
        } else {
            SemanticColor::Accent
        }
    }

    /// 標題列的完成進度：進度條與「已完成／全部」；「焦點」以圓環表示，不在標題列。
    pub(super) fn header_progress(&self, size: WidgetSize) -> Option<UiNode> {
        if self.items.is_empty() || self.style == NotesStyle::FocusTop {
            return None;
        }
        let count = value(
            format!("{}/{}", self.done_count(), self.items.len()),
            FONT_SECONDARY_MIN_DIP,
            500,
            SemanticColor::Secondary,
        );
        let [medium, large] = HEADER_BARS;
        let width = match size {
            WidgetSize::Tall2x4 => return Some(count),
            WidgetSize::XLarge6x4 => large,
            _ => medium,
        };
        let bar = UiNode::ProgressBar {
            label: String::new(),
            ratio: self.done_ratio(),
            value_text: String::new(),
            color: self.done_color(),
        };
        Some(row(8.0, vec![bar.with_width(width), count]))
    }

    /// 項目是否來自兩個以上的雲端帳號；只有一個時標題列已經寫出是哪一個，每一列不再重複。
    fn mixed_sources(&self) -> bool {
        let mut sources = self
            .items
            .iter()
            .filter_map(|it| Some(it.cloud.as_ref()?.0));
        sources
            .next()
            .is_some_and(|first| sources.any(|src| src != first))
    }

    /// 清單的一列；`source` 為是否在右側寫出帳號。
    fn dense_row(
        &self,
        (idx, item): Entry<'_>,
        shape: RowShape,
        source: bool,
        short: bool,
    ) -> UiNode {
        let (weight, color) = if item.done {
            (400, SemanticColor::Secondary)
        } else if shape.size > COMPACT_TEXT_SIZE {
            (500, SemanticColor::Primary)
        } else {
            // 緊密的清單用一般字重，整片才不會太重
            (400, SemanticColor::Primary)
        };
        let RowShape { size, height, wrap } = shape;
        let lines = match wrap {
            Some(width) => wrap_two(&item.text, size, width),
            None => vec![shown_text(&item.text).into()],
        };
        let lines = lines
            .into_iter()
            .map(|line| label(line, size, weight, color));
        let text = column(0.0, lines.collect());
        let mut cells = vec![text.with_flex_share(1.0)];
        cells.extend(
            item.tags(self.clock.today(), short)
                .into_iter()
                .map(due_node),
        );
        if let Some((src, _)) = item.cloud.as_ref().filter(|_| source) {
            cells.push(value(
                src.label(),
                FONT_SECONDARY_MIN_DIP,
                400,
                SemanticColor::Tertiary,
            ));
        }
        row(
            CHECK_GAP,
            vec![
                Self::check_key(idx, item).with_size_hint(height),
                Self::opens("open", idx, item, row(8.0, cells)).with_flex_share(1.0),
            ],
        )
    }

    /// 一項的 `(是否寫出帳號, 只扣掉到期日的文字寬, 扣掉所有標示的文字寬)`。
    fn text_widths(&self, item: &super::TodoItem, width: f32, source: bool) -> (bool, f32, f32) {
        let short = width < NARROW_LIST;
        let today = self.clock.today();
        let tag = source && item.cloud.is_some();
        let text = width - TEXT_INDENT - if tag { 62.0 } else { 0.0 };
        // 列高只看到期日：儲存狀態出現或消失時，其他列不會移動
        let due = due_label(item, today, short).map_or(0.0, |(text, _)| due_width(&text));
        (tag, text - due, text - item.tags_width(today, short))
    }

    /// 這一欄放得下的最寬鬆的排法。
    fn list_style(&self, blocks: &[Block<'_>], width: f32, height: f32, source: bool) -> ListStyle {
        #[allow(clippy::cast_precision_loss)]
        let breaks = blocks.len().saturating_sub(1) as f32 * BREAK;
        #[allow(clippy::cast_precision_loss)]
        let headings = blocks.len() as f32 * HEADING;
        let used: f32 = blocks.iter().map(|b| rows_height(b.shown())).sum();
        let spare = height - used - breaks - headings;
        let complete = blocks.iter().all(|b| b.shown() == b.entries.len());
        let fits = |entry: &Entry<'_>, size: f32| {
            wrap_point(
                &entry.1.text,
                size,
                self.text_widths(entry.1, width, source).1,
            )
            .is_none()
        };
        let entries = || blocks.iter().flat_map(|b| &b.entries);
        let count = entries().count();
        #[allow(clippy::cast_precision_loss)]
        let needs = |rows: usize, extra: f32| rows as f32 * extra <= spare;
        // 只在全部放得下時才量：一百項長標題逐項量測會用掉大半的沙盒額度
        let long = |size| entries().filter(|entry| !fits(entry, size)).count();
        // 高度夠時列高固定 30，項目少時用大字，寫不下的標題排成兩行；
        // 不夠時緊密排列，放不下的標題全部都能排成兩行時才換行
        #[allow(clippy::cast_precision_loss)]
        let base = count as f32 * (ROOMY_ROW - DENSE_ROW);
        #[allow(clippy::cast_precision_loss)]
        let roomy = |size, wrapped: f32| {
            let extra = |rows: usize| rows as f32 * (wrapped - ROOMY_ROW);
            complete && base <= spare && base + extra(long(size)) <= spare
        };
        let (size, height, wrap) = if count <= LARGE_TEXT_ITEMS
            && roomy(ROOMY_TEXT_SIZE, ROOMY_ROW_WRAPPED)
        {
            (ROOMY_TEXT_SIZE, ROOMY_ROW, true)
        } else if roomy(COMPACT_TEXT_SIZE, DENSE_ROW_WRAPPED) {
            (COMPACT_TEXT_SIZE, ROOMY_ROW, true)
        } else {
            let wrap = complete && needs(long(COMPACT_TEXT_SIZE), DENSE_ROW_WRAPPED - DENSE_ROW);
            (COMPACT_TEXT_SIZE, DENSE_ROW, wrap)
        };
        ListStyle { size, height, wrap }
    }

    /// 把幾區清單依高度選出的排法排進一欄。
    fn blocks(&self, blocks: Vec<Block<'_>>, width: f32, height: f32, source: bool) -> UiNode {
        let style = self.list_style(&blocks, width, height, source);
        self.styled_blocks(blocks, width, style, source)
    }

    fn styled_blocks(
        &self,
        blocks: Vec<Block<'_>>,
        width: f32,
        style: ListStyle,
        source: bool,
    ) -> UiNode {
        let mut children = Vec::new();
        for (index, block) in blocks.into_iter().enumerate() {
            if index > 0 {
                children.extend([space(6.0), UiNode::divider(), space(6.0)]);
            }
            let hidden = block.entries.len() - block.shown();
            let more = (hidden > 0).then(|| format!("還有 {hidden} 項"));
            children.push(heading(block.name.clone(), more.or(block.note.clone())));
            let rows = block.entries.iter().take(block.shown()).map(|entry| {
                let (tag, _, text_width) = self.text_widths(entry.1, width, source);
                let shape = RowShape {
                    size: style.size,
                    height: style.height,
                    wrap: style.wrap.then_some(text_width),
                };
                self.dense_row(*entry, shape, tag, width < NARROW_LIST)
            });
            children.push(column(0.0, rows.collect()));
        }
        column(0.0, children)
    }

    /// 未完成與已完成兩區；`note` 為已完成區右側的補充。
    fn open_and_done<'a>(
        pending: &[Entry<'a>],
        done: &[Entry<'a>],
        height: f32,
        note: Option<String>,
    ) -> Vec<Block<'a>> {
        let both = !pending.is_empty() && !done.is_empty();
        let rows = rows_in(height - HEADING - if both { HEADING + BREAK } else { 0.0 });
        let done_rows = done
            .len()
            .min(MIN_DONE_ROWS.max(rows.saturating_sub(pending.len())));
        let mut blocks = Vec::new();
        if !pending.is_empty() {
            blocks.push(Block {
                name: format!("待辦 {}", pending.len()),
                note: None,
                entries: pending.to_vec(),
                rows: rows - done_rows.min(rows),
            });
        }
        if !done.is_empty() {
            blocks.push(Self::done_block(done, done_rows, note));
        }
        blocks
    }

    fn done_block<'a>(done: &[Entry<'a>], rows: usize, note: Option<String>) -> Block<'a> {
        Block {
            name: format!("已完成 {}", done.len()),
            note,
            entries: done.to_vec(),
            rows,
        }
    }

    /// 放不下直條圖時，已完成區右側的「今天 N 項」。
    fn today_note(&self, chart_shown: bool) -> Option<String> {
        let week = self.week().filter(|week| !chart_shown && week.today > 0)?;
        Some(format!("今天 {} 項", week.today))
    }

    /// 清單的一欄版面：未完成與已完成，放得下時附最近 7 天。
    fn list_column(
        &self,
        size: WidgetSize,
        pending: &[Entry<'_>],
        done: &[Entry<'_>],
        mut height: f32,
    ) -> UiNode {
        let width = match size {
            WidgetSize::Tall2x4 => 128.0,
            WidgetSize::XLarge6x4 => 480.0,
            _ => 304.0,
        };
        let narrow = size == WidgetSize::Tall2x4;
        let chart = chart_height(CHART) + BREAK;
        let week = self
            .week()
            .filter(|_| Self::natural_height(pending, done) + chart <= height);
        if week.is_some() {
            height -= chart;
        }
        let note = self.today_note(week.is_some());
        let list = self.blocks(
            Self::open_and_done(pending, done, height, note),
            width,
            height,
            !narrow && self.mixed_sources(),
        );
        above_chart(list, week.map(|week| week.titled_chart(narrow)))
    }

    /// 全部列出（每項一行）需要的高度。
    fn natural_height(pending: &[Entry<'_>], done: &[Entry<'_>]) -> f32 {
        let both = !pending.is_empty() && !done.is_empty();
        rows_height(pending.len() + done.len()) + HEADING + if both { HEADING + BREAK } else { 0.0 }
    }

    /// 清單 6×4：左為未完成，右為已完成、各來源的數量與最近 7 天；右邊沒有內容時用整張卡片的寬度。
    fn list_wide(&self, pending: &[Entry<'_>], done: &[Entry<'_>], height: f32) -> UiNode {
        let week = self.week();
        let sources = self.sources();
        if pending.is_empty() || (done.is_empty() && week.is_none() && sources.is_none()) {
            return self.list_column(WidgetSize::XLarge6x4, pending, done, height);
        }
        let open = vec![Block {
            name: format!("待辦 {}", pending.len()),
            note: None,
            entries: pending.to_vec(),
            rows: rows_in(height - HEADING),
        }];
        let mut left = height;
        if week.is_some() {
            left -= chart_height(CHART) + BREAK;
        }
        if let Some((_, tall)) = &sources {
            left -= tall + BREAK;
        }
        let tagged = self.mixed_sources();
        // 待辦的標題兩行內寫得完：變窄後不能看不到全文
        let whole = |size: f32| {
            pending.iter().all(|entry| {
                let width = self.text_widths(entry.1, WIDE_HALF, tagged).2;
                let lines = wrap_two(&entry.1.text, size, width);
                lines
                    .last()
                    .is_none_or(|last| wrap_point(last, size, width).is_none())
            })
        };
        let halves =
            pending.len() <= FEW_OPEN && done.len() > pending.len() && whole(COMPACT_TEXT_SIZE);
        let (open_width, side_width) = if halves {
            (WIDE_HALF, WIDE_HALF)
        } else {
            (WIDE_LEFT, WIDE_RIGHT)
        };
        let mut open_style = self.list_style(&open, open_width, height, tagged);
        if halves && !whole(ROOMY_TEXT_SIZE) {
            open_style.size = COMPACT_TEXT_SIZE;
        }
        let mut right = Vec::new();
        if !done.is_empty() {
            let done = vec![Self::done_block(done, rows_in(left - HEADING), None)];
            let mut own = self.list_style(&done, side_width, left, false);
            // 各半時夠寬，已完成的一項一行，不讓做完的事比待辦高
            own.wrap &= !halves;
            open_style = open_style.beside(own);
            right.push(self.styled_blocks(done, side_width, own.beside(open_style), false));
        }
        right.extend(sources.map(|(node, _)| node));
        side_by_side(
            self.styled_blocks(open, open_width, open_style, tagged)
                .with_width(open_width),
            above_chart(stack(right), week.map(|week| week.titled_chart(true)))
                .with_width(side_width),
        )
    }

    /// 連結雲端帳號時，各來源還有幾項未完成，連同這一塊的高度。
    fn sources(&self) -> Option<(UiNode, f32)> {
        let links = [
            (self.accounts.google, TodoSource::Google),
            (self.accounts.microsoft, TodoSource::Microsoft),
            (self.accounts.apple, TodoSource::Apple),
        ];
        let connected: Vec<TodoSource> = links
            .into_iter()
            .filter(|(link, _)| *link == AccountLink::Connected)
            .map(|(_, src)| src)
            .collect();
        if connected.is_empty() {
            return None;
        }
        let open = |src: Option<TodoSource>| {
            let of =
                |it: &&super::TodoItem| !it.done && it.cloud.as_ref().map(|(src, _)| *src) == src;
            format!("{} 項", self.items.iter().filter(of).count())
        };
        let mut rows = vec![("這台電腦", open(None))];
        rows.extend(
            connected
                .into_iter()
                .map(|src| (src.label(), open(Some(src)))),
        );
        let height = HEADING + f32::from(u8::try_from(rows.len()).unwrap_or(4)) * SOURCE_ROW;
        Some((
            column(3.0, vec![heading("待辦來源", None), facts(3.0, rows)]),
            height,
        ))
    }

    /// 雙欄 4×4、6×4：左欄未完成、右欄接續與已完成。
    fn board(
        &self,
        size: WidgetSize,
        pending: &[Entry<'_>],
        done: &[Entry<'_>],
        height: f32,
    ) -> UiNode {
        let wide = size == WidgetSize::XLarge6x4;
        let width = if wide { 223.0 } else { 135.0 };
        let mut list_height = height;
        let cap = rows_in(list_height - HEADING);
        // 未完成的平均分到兩欄，右欄放不下的移到左欄；只有幾項而且有已完成的項目時，左右各放一種
        let split = if done.is_empty() || pending.len() > BOARD_SPLIT {
            let right = if done.is_empty() {
                cap
            } else {
                rows_in(list_height - 2.0 * HEADING - BREAK).saturating_sub(MIN_DONE_ROWS)
            };
            let half = pending.len().div_ceil(2);
            half.max(pending.len().saturating_sub(right)).min(cap)
        } else {
            pending.len()
        };
        let (left, mut right) = if pending.is_empty() {
            let (first, rest) = done.split_at(done.len().div_ceil(2).min(cap));
            let mut left = Self::done_block(first, cap, None);
            left.name = format!("已完成 {}", done.len());
            (
                vec![left],
                more_block("其餘已完成", rest, cap).into_iter().collect(),
            )
        } else {
            let (first, rest) = pending.split_at(split);
            let left = Block {
                name: format!("待辦 {}", pending.len()),
                note: None,
                entries: first.to_vec(),
                rows: cap,
            };
            let mut right = Vec::new();
            if done.is_empty() {
                right.extend(more_block("接下來", rest, cap));
            } else if rest.is_empty() {
                right.push(Self::done_block(done, cap, None));
            } else {
                let rows = rows_in(list_height - 2.0 * HEADING - BREAK);
                let done_rows = done
                    .len()
                    .min(MIN_DONE_ROWS.max(rows.saturating_sub(rest.len())));
                right.extend(more_block("接下來", rest, rows - done_rows.min(rows)));
                right.push(Self::done_block(done, done_rows, None));
            }
            (vec![left], right)
        };
        let tallest = [&left, &right]
            .map(|side| side.iter().map(Block::shown).sum::<usize>())
            .into_iter()
            .max()
            .unwrap_or(0);
        let chart = chart_height(CHART) + BREAK;
        let week = self
            .week()
            .filter(|_| rows_height(tallest) + HEADING + chart <= list_height);
        if week.is_some() {
            list_height -= chart;
        }
        if let Some(block) = right.last_mut().filter(|_| !done.is_empty()) {
            block.note = self.today_note(week.is_some());
        }
        let tagged = wide && self.mixed_sources();
        let styles = [&left, &right].map(|side| self.list_style(side, width, list_height, tagged));
        let lists = row(
            16.0,
            vec![
                self.styled_blocks(left, width, styles[0].beside(styles[1]), tagged)
                    .with_flex_share(1.0),
                UiNode::v_divider(),
                self.styled_blocks(right, width, styles[1].beside(styles[0]), tagged)
                    .with_flex_share(1.0),
            ],
        );
        above_chart(
            lists.with_flex_share(1.0),
            week.map(|week| week.titled_chart(false)),
        )
    }

    /// 圓環（直徑 `diameter`）與右側的說明：弧和中央的數字都是已完成，下面是還沒完成的數量。
    fn focus_summary(&self, diameter: f32, gap: f32, today: bool) -> UiNode {
        let note =
            |text: String| label(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary);
        let today = self.week().filter(|_| today).map(|week| week.today);
        // 上下的留白固定，和圓環一樣高時垂直置中
        let mut lines = vec![
            space(if today.is_some() { 4.0 } else { 13.0 }),
            label("已完成", COMPACT_TEXT_SIZE, 600, SemanticColor::Primary),
            space(3.0),
            note(format!("{} 項待辦", self.open_count())),
        ];
        if let Some(count) = today {
            lines.push(space(2.0));
            lines.push(note(format!("今天完成 {count} 項")));
        }
        row(
            gap,
            vec![
                self.progress_ring(diameter, 7.0, 20.0),
                column(0.0, lines).with_flex_share(1.0),
            ],
        )
    }

    /// 下一項：較大的字，至多兩行，寫出來自哪個帳號。
    fn next_item(&self, (idx, item): Entry<'_>, width: f32) -> UiNode {
        let mut lines: Vec<UiNode> = wrap_two(&item.text, ROOMY_TEXT_SIZE, width - TEXT_INDENT)
            .into_iter()
            .map(|line| label(line, ROOMY_TEXT_SIZE, 600, SemanticColor::Primary))
            .collect();
        // 帳號、儲存狀態與到期日寫在同一行
        let tags = item.tags(self.clock.today(), false);
        let color = tags.first().map_or(SemanticColor::Secondary, |(_, c)| *c);
        let source = item.cloud.as_ref().map(|(src, _)| src.label().to_string());
        let note: Vec<String> = source
            .into_iter()
            .chain(tags.into_iter().map(|(text, _)| text))
            .collect();
        if !note.is_empty() {
            lines.push(label(note.join(" · "), FONT_SECONDARY_MIN_DIP, 500, color));
        }
        column(
            2.0,
            vec![
                heading("下一項", None),
                row(
                    8.0,
                    vec![
                        Self::check_key(idx, item).with_size_hint(DENSE_ROW),
                        Self::opens("open", idx, item, column(0.0, lines)).with_flex_share(1.0),
                    ],
                ),
            ],
        )
    }

    /// [`Self::next_item`] 的高度上限。
    fn next_height((_, item): Entry<'_>, width: f32) -> f32 {
        let wrapped = wrap_point(&item.text, ROOMY_TEXT_SIZE, width - TEXT_INDENT).is_some();
        let text = if wrapped { 40.0 } else { 24.0 };
        HEADING
            + 2.0
            + text
            + if item.cloud.is_some() || item.due.is_some() {
                16.0
            } else {
                0.0
            }
    }

    /// 「下一項」與其後的清單，以及放得下時最近 7 天的直條圖。
    fn focus_list(
        &self,
        size: WidgetSize,
        pending: &[Entry<'_>],
        width: f32,
        height: f32,
    ) -> (Vec<UiNode>, Option<UiNode>) {
        let Some((first, rest)) = pending.split_first() else {
            return (vec![Self::finished_hint()], None);
        };
        let mut left = height - Self::next_height(*first, width);
        let mut parts = vec![self.next_item(*first, width)];
        let narrow = size == WidgetSize::Tall2x4;
        let week_height = BREAK + chart_height(CHART);
        let needed = if rest.is_empty() {
            0.0
        } else {
            BREAK + HEADING + rows_height(rest.len())
        };
        // 6×4 的直條圖在左欄的圓環下面
        let week = self
            .week()
            .filter(|_| size != WidgetSize::XLarge6x4 && needed + week_height <= left);
        if week.is_some() {
            left -= week_height;
        }
        let budget = left - BREAK;
        if let Some(block) = more_block("接下來", rest, rows_in(budget - HEADING)) {
            let tagged = !narrow && self.mixed_sources();
            parts.push(self.blocks(vec![block], width, budget, tagged));
        }
        let chart = week.map(|week| {
            if narrow {
                week.titled_chart(true)
            } else {
                // 今天的數量已在圓環旁
                week.chart(CHART, "最近 7 天完成", Some(format!("{} 項", week.total)))
            }
        });
        (parts, chart)
    }

    /// 焦點 2×4、4×4：圓環與說明，其下為下一項與接下來的項目。
    fn focus_column(&self, size: WidgetSize, pending: &[Entry<'_>], height: f32) -> UiNode {
        let narrow = size == WidgetSize::Tall2x4;
        let (width, gap) = if narrow { (128.0, 10.0) } else { (304.0, 14.0) };
        let mut parts = vec![self.focus_summary(RING, gap, !narrow)];
        let (list, chart) = self.focus_list(size, pending, width, height - RING - BREAK);
        parts.extend(list);
        above_chart(stack(parts), chart)
    }

    /// 焦點 6×4：左為圓環、最近 7 天與各來源的數量，右為下一項與接下來的項目。
    fn focus_wide(&self, pending: &[Entry<'_>], height: f32) -> UiNode {
        let sources = self.sources();
        // 三個帳號都連結時高度剛好，直條矮一些
        let bars = if sources.is_some() { 20.0 } else { CHART };
        let mut side = vec![self.focus_summary(RING, 12.0, false)];
        side.extend(self.week().map(|week| {
            let note = format!("7 天 {} 項", week.total);
            week.chart(bars, &format!("今天 {} 項", week.today), Some(note))
        }));
        side.extend(sources.map(|(node, _)| node));
        let width = 480.0 - FOCUS_SIDE - 33.0;
        let (list, _) = self.focus_list(WidgetSize::XLarge6x4, pending, width, height);
        side_by_side(
            stack(side).with_width(FOCUS_SIDE),
            stack(list).with_width(width),
        )
    }
}

/// 接續的項目；沒有時為 `None`，不留空的小標題。
fn more_block<'a>(name: &str, entries: &[Entry<'a>], rows: usize) -> Option<Block<'a>> {
    (!entries.is_empty()).then(|| Block {
        name: name.to_string(),
        note: None,
        entries: entries.to_vec(),
        rows,
    })
}

/// 內容在上，最近 7 天的直條圖固定在最下面。
fn above_chart(top: UiNode, chart: Option<UiNode>) -> UiNode {
    let mut children = vec![top];
    if let Some(chart) = chart {
        children.extend([UiNode::Spacer, UiNode::divider(), space(6.0), chart]);
    }
    column(0.0, children).with_flex_share(1.0)
}

/// 6×4 左右兩欄，中間以細線區隔。
fn side_by_side(left: UiNode, right: UiNode) -> UiNode {
    row(16.0, vec![left, UiNode::v_divider(), right]).with_flex_share(1.0)
}
