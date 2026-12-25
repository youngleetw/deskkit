//! 待辦高四格的版面（2×4、4×4、6×4）：未完成與已完成分區、完成進度、今天與最近 7 天的完成數。
//!
//! 項目多時每列 24 DIP 緊密排列；項目少時長標題排成兩行，空出來的高度留給最近 7 天的紀錄。

use super::edit::{due_label, due_node, due_width};
use super::{
    AccountLink, CHECK_GAP, COMPACT_TEXT_SIZE, Entry, HEADER_LIFT, NotesStyle, ROOMY_TEXT_SIZE,
    ROOT_PADDING, TEXT_INDENT, TodoMode, TodoSource,
};
use crate::history::Day;
use crate::sections::{
    chart_height, facts, heading, label, ratio, space, stack, value, week_columns,
};
use crate::shared::{column, row, shown_text, wrap_point, wrap_two};
use deskkit_sdk::{FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize};

/// 標題列以下可用的高度 (DIP)。
const BODY_HEIGHT: f32 = 268.0;
/// 緊密排列時的列高 (DIP)：等於勾選鈕的點擊範圍。
const DENSE_ROW: f32 = 24.0;
/// 標題排成兩行時的列高 (DIP)。
const DENSE_ROW_WRAPPED: f32 = 36.0;
/// 小標題連同其下間距的高度 (DIP)。
const HEADING: f32 = 18.0;
/// 區塊之間的分隔線連同上下間距的高度 (DIP)。
const BREAK: f32 = 13.0;
/// 純進度條的高度 (DIP)。
const BAR: f32 = 16.0;
/// 2×4 雲端狀態列的高度 (DIP)；其他尺寸寫在標題列。
const CLOUD: f32 = 18.0;
/// 項目不多時的寬鬆列高 (DIP)：與排成兩行的列相同，有標題變長或加上標示時其他列不會移動。
const ROOMY_ROW: f32 = DENSE_ROW_WRAPPED;
/// 最近 7 天直條圖的直條高度 (DIP)。
const CHART: f32 = 36.0;
/// 標題列進度條的寬度 (DIP)。
const HEADER_BAR: f32 = 96.0;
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
/// 6×4 左右兩欄的寬度 (DIP)。
const WIDE_LEFT: f32 = 296.0;
const WIDE_RIGHT: f32 = 151.0;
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
enum RowShape {
    /// 13 DIP 一行
    Dense,
    /// 15 DIP 一行，列距較寬
    Roomy,
    /// 13 DIP，超過這個寬度時排成兩行；列高至少為後面的值
    Wrap(f32, f32),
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

    /// 前 `count` 個未完成的項目，可以直接勾選（番茄鐘的「待辦」區）。
    #[must_use]
    pub fn open_rows(&self, count: usize) -> Vec<UiNode> {
        let open = self.items.iter().enumerate().filter(|(_, it)| !it.done);
        open.take(count)
            .map(|entry| self.dense_row(entry, RowShape::Dense, false, true))
            .collect()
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
        if narrow {
            if let Some(text) = status {
                height -= CLOUD;
                body.push(UiNode::caption(text, FONT_SECONDARY_MIN_DIP, false));
            }
        } else {
            title_note = status;
        }
        // 6×4 的進度寫在標題列，清單用整張卡片的寬度；「焦點」以圓環表示
        let wide = size == WidgetSize::XLarge6x4 && !self.items.is_empty();
        let progress = (wide && self.style != NotesStyle::FocusTop)
            .then(|| self.progress_row(Some(HEADER_BAR)));
        body.push(if self.items.is_empty() {
            self.resting(Self::empty_list(), size)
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
                self.header(title_note, progress),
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

    fn done_count(&self) -> usize {
        self.items.len() - self.open_count()
    }

    fn done_ratio(&self) -> f32 {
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

    /// 進度條，右側為「已完成 / 全部」；沒有指定寬度時填滿整列。
    fn progress_row(&self, width: Option<f32>) -> UiNode {
        let bar = UiNode::ProgressBar {
            label: String::new(),
            ratio: self.done_ratio(),
            value_text: String::new(),
            color: self.done_color(),
        };
        let count = value(
            format!("{} / {}", self.done_count(), self.items.len()),
            FONT_SECONDARY_MIN_DIP,
            600,
            SemanticColor::Primary,
        );
        let bar = match width {
            Some(width) => bar.with_width(width),
            None => bar.with_flex_share(1.0),
        };
        row(10.0, vec![bar, count])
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
        } else if matches!(shape, RowShape::Roomy) {
            (500, SemanticColor::Primary)
        } else {
            // 緊密的清單用一般字重，整片才不會太重
            (400, SemanticColor::Primary)
        };
        let (size, height, lines) = match shape {
            RowShape::Dense => (
                COMPACT_TEXT_SIZE,
                DENSE_ROW,
                vec![shown_text(&item.text).into()],
            ),
            RowShape::Roomy => (
                ROOMY_TEXT_SIZE,
                ROOMY_ROW,
                vec![shown_text(&item.text).into()],
            ),
            RowShape::Wrap(width, height) => (
                COMPACT_TEXT_SIZE,
                height,
                wrap_two(&item.text, COMPACT_TEXT_SIZE, width),
            ),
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

    /// 把幾區清單排進一欄；放得下全部項目時，用剩餘的高度把過長的標題排成兩行。
    fn blocks(&self, blocks: Vec<Block<'_>>, width: f32, height: f32, source: bool) -> UiNode {
        #[allow(clippy::cast_precision_loss)]
        let breaks = blocks.len().saturating_sub(1) as f32 * BREAK;
        #[allow(clippy::cast_precision_loss)]
        let headings = blocks.len() as f32 * HEADING;
        let used: f32 = blocks.iter().map(|b| rows_height(b.shown())).sum();
        let spare = height - used - breaks - headings;
        let complete = blocks.iter().all(|b| b.shown() == b.entries.len());
        let short = width < NARROW_LIST;
        let today = self.clock.today();
        let layout = |entry: &Entry<'_>| {
            let tag = source && entry.1.cloud.is_some();
            let text = width - TEXT_INDENT - if tag { 62.0 } else { 0.0 };
            // 列高只看到期日：儲存狀態出現或消失時，其他列不會移動
            let due = due_label(entry.1, today, short).map_or(0.0, |(text, _)| due_width(&text));
            (tag, text - due, text - entry.1.tags_width(today, short))
        };
        let fits = |entry: &Entry<'_>, size: f32| {
            wrap_point(&entry.1.text, size, layout(entry).1).is_none()
        };
        let entries = || blocks.iter().flat_map(|b| &b.entries);
        // 只在全部放得下時才量：一百項長標題逐項量測會用掉大半的沙盒額度
        let long = || {
            entries()
                .filter(|entry| !fits(entry, COMPACT_TEXT_SIZE))
                .count()
        };
        let count = entries().count();
        #[allow(clippy::cast_precision_loss)]
        let needs = |rows: usize, extra: f32| rows as f32 * extra <= spare;
        // 項目不多時每列一樣寬鬆，寫不下大字的標題改為兩行小字；
        // 項目多時緊密排列，放不下的標題全部都能排成兩行時才換行
        let roomy = complete && needs(count, ROOMY_ROW - DENSE_ROW);
        let wrap = complete && needs(long(), DENSE_ROW_WRAPPED - DENSE_ROW);
        let mut children = Vec::new();
        for (index, block) in blocks.into_iter().enumerate() {
            if index > 0 {
                children.extend([space(6.0), UiNode::divider(), space(6.0)]);
            }
            let hidden = block.entries.len() - block.shown();
            let more = (hidden > 0).then(|| format!("還有 {hidden} 項"));
            children.push(heading(block.name.clone(), more.or(block.note.clone())));
            let rows = block.entries.iter().take(block.shown()).map(|entry| {
                let (tag, _, text_width) = layout(entry);
                let large = wrap_point(&entry.1.text, ROOMY_TEXT_SIZE, text_width).is_none();
                let shape = if roomy && large {
                    RowShape::Roomy
                } else if roomy {
                    RowShape::Wrap(text_width, ROOMY_ROW)
                } else if wrap && !fits(entry, COMPACT_TEXT_SIZE) {
                    RowShape::Wrap(text_width, DENSE_ROW)
                } else {
                    RowShape::Dense
                };
                self.dense_row(*entry, shape, tag, short)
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
                name: format!("待完成 {}", pending.len()),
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

    /// 清單的一欄版面：完成進度（6×4 寫在標題列），其下為未完成與已完成，放得下時附最近 7 天。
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
        let mut children = Vec::new();
        if size != WidgetSize::XLarge6x4 {
            children.extend([self.progress_row(None), space(4.0)]);
            height -= BAR + 6.0;
        }
        let chart = chart_height(CHART) + BREAK;
        let week = self
            .week()
            .filter(|_| Self::natural_height(pending, done) + chart <= height);
        if week.is_some() {
            height -= chart;
        }
        let note = self.today_note(week.is_some());
        children.push(self.blocks(
            Self::open_and_done(pending, done, height, note),
            width,
            height,
            !narrow && self.mixed_sources(),
        ));
        if let Some(week) = week {
            children.extend([UiNode::Spacer, UiNode::divider(), space(6.0)]);
            children.push(week.titled_chart(narrow));
        }
        column(0.0, children).with_flex_share(1.0)
    }

    /// 全部列出（每項一行）需要的高度。
    fn natural_height(pending: &[Entry<'_>], done: &[Entry<'_>]) -> f32 {
        let both = !pending.is_empty() && !done.is_empty();
        rows_height(pending.len() + done.len()) + HEADING + if both { HEADING + BREAK } else { 0.0 }
    }

    /// 清單 6×4：一欄放得下時用整張卡片的寬度；放不下時左為未完成，右為已完成與最近 7 天。
    fn list_wide(&self, pending: &[Entry<'_>], done: &[Entry<'_>], height: f32) -> UiNode {
        if pending.is_empty() || done.is_empty() || Self::natural_height(pending, done) <= height {
            return self.list_column(WidgetSize::XLarge6x4, pending, done, height);
        }
        let open = Block {
            name: format!("待完成 {}", pending.len()),
            note: None,
            entries: pending.to_vec(),
            rows: rows_in(height - HEADING),
        };
        let week = self.week();
        let chart = week.as_ref().map_or(0.0, |_| chart_height(CHART) + BREAK);
        let done = Self::done_block(done, rows_in(height - HEADING - chart), None);
        let mut right = vec![self.blocks(vec![done], WIDE_RIGHT, 0.0, false)];
        right.extend(week.map(|week| week.titled_chart(true)));
        side_by_side(
            self.blocks(vec![open], WIDE_LEFT, height, self.mixed_sources())
                .with_width(WIDE_LEFT),
            stack(right).with_width(WIDE_RIGHT),
        )
    }

    /// 連結雲端帳號時，各來源還有幾項未完成。
    fn sources(&self) -> Option<UiNode> {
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
        Some(column(
            3.0,
            vec![heading("待完成來源", None), facts(3.0, rows)],
        ))
    }

    /// 雙欄 4×4、6×4：上為進度（6×4 寫在標題列），左欄未完成、右欄接續與已完成。
    fn board(
        &self,
        size: WidgetSize,
        pending: &[Entry<'_>],
        done: &[Entry<'_>],
        height: f32,
    ) -> UiNode {
        let wide = size == WidgetSize::XLarge6x4;
        let width = if wide { 223.0 } else { 135.0 };
        let mut list_height = if wide { height } else { height - BAR - BREAK };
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
                name: format!("待完成 {}", pending.len()),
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
        let lists = row(
            16.0,
            vec![
                self.blocks(left, width, list_height, tagged)
                    .with_flex_share(1.0),
                UiNode::v_divider(),
                self.blocks(right, width, list_height, tagged)
                    .with_flex_share(1.0),
            ],
        );
        let mut children = Vec::new();
        if !wide {
            children.extend([self.progress_row(None), space(6.0)]);
            children.extend([UiNode::divider(), space(6.0)]);
        }
        children.push(lists.with_flex_share(1.0));
        if let Some(week) = week {
            children.extend([space(6.0), UiNode::divider(), space(6.0)]);
            children.push(week.titled_chart(false));
        }
        column(0.0, children).with_flex_share(1.0)
    }

    /// 進度圓環，中央為待完成的數量。
    fn focus_ring(&self) -> UiNode {
        UiNode::RingGauge {
            label: String::new(),
            ratio: self.done_ratio(),
            value_text: self.open_count().to_string(),
            color: SemanticColor::Accent,
        }
        .with_value_font_size(24.0)
        .with_stroke_width(7.0)
    }

    /// 「焦點」的明細：圓環已寫出待完成的數量；`all` 時連同最近 7 天。
    fn focus_facts(&self, all: bool) -> Vec<(&'static str, String)> {
        let mut rows = vec![(
            "已完成",
            format!("{} / {}", self.done_count(), self.items.len()),
        )];
        if let Some(week) = self.week() {
            rows.push(("今天完成", format!("{} 項", week.today)));
            if all {
                rows.push(("近 7 天", format!("{} 項", week.total)));
                rows.push(("連續", format!("{} 天", week.streak)));
            }
        }
        rows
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

    /// 「下一項」與其後的清單，放得下時附最近 7 天。
    fn focus_list(
        &self,
        size: WidgetSize,
        pending: &[Entry<'_>],
        width: f32,
        height: f32,
    ) -> Vec<UiNode> {
        let Some((first, rest)) = pending.split_first() else {
            return vec![Self::finished_hint()];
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
        let week = self.week().filter(|_| needed + week_height <= left);
        if week.is_some() {
            left -= week_height;
        }
        let budget = left - BREAK;
        if let Some(block) = more_block("接下來", rest, rows_in(budget - HEADING)) {
            let tagged = !narrow && self.mixed_sources();
            parts.push(self.blocks(vec![block], width, budget, tagged));
        }
        parts.extend(week.map(|week| match size {
            WidgetSize::Tall2x4 => week.titled_chart(true),
            // 今天的數量已在圓環旁
            WidgetSize::Large4x4 => {
                week.chart(CHART, "最近 7 天完成", Some(format!("{} 項", week.total)))
            }
            _ => week.chart(CHART, "最近 7 天完成", None),
        }));
        parts
    }

    /// 焦點 2×4、4×4：圓環與明細，其下為下一項與接下來的項目。
    fn focus_column(&self, size: WidgetSize, pending: &[Entry<'_>], height: f32) -> UiNode {
        let ring = column(0.0, vec![self.focus_ring()]);
        let (width, top) = if size == WidgetSize::Tall2x4 {
            let text = column(
                0.0,
                vec![
                    UiNode::Spacer,
                    label("待完成", 12.0, 500, SemanticColor::Secondary),
                    value(
                        format!("{} / {}", self.done_count(), self.items.len()),
                        ROOMY_TEXT_SIZE,
                        600,
                        SemanticColor::Primary,
                    ),
                    label("已完成", 12.0, 500, SemanticColor::Secondary),
                    UiNode::Spacer,
                ],
            );
            let text = text.with_flex_share(1.0);
            (128.0, row(10.0, vec![ring.with_width(64.0), text]))
        } else {
            let mut lines = vec![label(
                "待完成",
                ROOMY_TEXT_SIZE,
                600,
                SemanticColor::Primary,
            )];
            lines.push(facts(2.0, self.focus_facts(false)));
            let text = column(4.0, lines).with_flex_share(1.0);
            (304.0, row(18.0, vec![ring.with_width(64.0), text]))
        };
        let mut parts = vec![top];
        parts.extend(self.focus_list(size, pending, width, height - 64.0 - BREAK));
        stack(parts).with_flex_share(1.0)
    }

    /// 焦點 6×4：左為圓環與明細，右為下一項、接下來的項目與最近 7 天。
    fn focus_wide(&self, pending: &[Entry<'_>], height: f32) -> UiNode {
        let mut side = vec![
            row(
                10.0,
                vec![
                    column(0.0, vec![self.focus_ring()]).with_width(76.0),
                    column(
                        0.0,
                        vec![
                            space(30.0),
                            label("待完成", COMPACT_TEXT_SIZE, 600, SemanticColor::Primary),
                            space(30.0),
                        ],
                    )
                    .with_flex_share(1.0),
                ],
            ),
            facts(6.0, self.focus_facts(true)),
        ];
        side.extend(self.sources());
        let side = stack(side);
        let width = 480.0 - FOCUS_SIDE - 33.0;
        let main = stack(self.focus_list(WidgetSize::XLarge6x4, pending, width, height));
        side_by_side(side.with_width(FOCUS_SIDE), main.with_width(width))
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

/// 6×4 左右兩欄，中間以細線區隔。
fn side_by_side(left: UiNode, right: UiNode) -> UiNode {
    row(16.0, vec![left, UiNode::v_divider(), right]).with_flex_share(1.0)
}
