//! 單筆待辦的編輯：修改文字、設定或清除到期日、刪除（要按兩次）。
//!
//! 帳號項目用同樣的畫面與位置，修改由宿主存回帳號（見 [`super::cloud`]），不能在這裡刪除。
//! 1×2 與 2×1 放不下編輯畫面，點文字直接修改文字。
//!
//! 編輯中的項目以內容（帳號項目以代碼）記住：等輸入視窗的時候清單可能因同步而改變順序。

#![forbid(unsafe_code)]

use deskkit_sdk::time::{civil_from_days, days_from_civil, days_in_month, weekday_from_days};
use deskkit_sdk::{FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, card_prompt_uri, host_open_uri};

use super::{
    ADD_KEY_DIP, Entry, HEADER_LIFT, MAX_ITEM_CHARS, ROOMY_TEXT_SIZE, ROOT_PADDING, Refusal,
    TodoItem, TodoMode, TodoSource, fingerprint, inset,
};
use crate::sections::space;
use crate::shared::{centered_text, column, row, wrap_two};

/// 到期日在保存的一行裡的寫法：` {due:2026-12-25}`，接在文字後面。
const DUE_OPEN: &str = " {due:";
/// 刪除鍵按第一次之後，多久沒有按第二次就取消。
const ARMED_MS: u64 = 6_000;
/// 編輯畫面的按鍵高度 (DIP)。
pub(super) const KEY: f32 = 28.0;
/// 可以設定的最遠到期日（天）。
const MAX_AHEAD: i64 = 3_650;

/// 正在編輯的項目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Editing {
    text: String,
    due: Option<i64>,
    /// 帳號項目的來源與代碼
    cloud: Option<(TodoSource, String)>,
    /// 刪除鍵按過一次
    armed: bool,
    /// 刪除鍵何時恢復；`None` 表示還沒開始計時
    armed_until: Option<u64>,
}

/// 把保存的一行分成文字與到期日。
pub(super) fn split_due(line: &str) -> (&str, Option<i64>) {
    let parsed = line
        .strip_suffix('}')
        .and_then(|rest| rest.rsplit_once(DUE_OPEN))
        .and_then(|(text, date)| Some((text, parse_day(&date.replace('-', ""))?)));
    match parsed {
        Some((text, due)) => (text.trim_end(), Some(due)),
        None => (line, None),
    }
}

/// 保存用的到期日；沒有時為空字串。
pub(super) fn due_suffix(due: Option<i64>) -> String {
    due.map_or_else(String::new, |day| {
        let (y, m, d) = civil_from_days(day);
        format!("{DUE_OPEN}{y:04}-{m:02}-{d:02}}}")
    })
}

/// `YYYYMMDD` 換算成天數。
pub(super) fn parse_day(text: &str) -> Option<i64> {
    if text.len() != 8 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let year = text.get(..4)?.parse().ok()?;
    let month = text.get(4..6)?.parse().ok()?;
    let day = text.get(6..8)?.parse().ok()?;
    ((1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day))
        .then(|| days_from_civil(year, month, day))
}

fn month_day(day: i64) -> String {
    let (_, month, dom) = civil_from_days(day);
    format!("{month}/{dom}")
}

fn weekday(day: i64) -> &'static str {
    ["週一", "週二", "週三", "週四", "週五", "週六", "週日"]
        .get(weekday_from_days(day) as usize)
        .copied()
        .unwrap_or_default()
}

/// 到期日在清單上的短句與顏色；`short` 為窄欄。已完成的項目不必再提醒，不顯示。
pub(super) fn due_label(
    item: &TodoItem,
    today: Option<i64>,
    short: bool,
) -> Option<(String, SemanticColor)> {
    let due = item.due.filter(|_| !item.done)?;
    let Some(today) = today else {
        return Some((month_day(due), SemanticColor::Secondary));
    };
    Some(match due - today {
        late if late < 0 && short => ("逾期".to_string(), SemanticColor::Danger),
        late if late < 0 => (format!("逾期 {} 天", -late), SemanticColor::Danger),
        0 => ("今天".to_string(), SemanticColor::Accent),
        1 => ("明天".to_string(), SemanticColor::Secondary),
        2..=6 => (weekday(due).to_string(), SemanticColor::Secondary),
        _ => {
            let (this, _, _) = civil_from_days(today);
            let (year, _, _) = civil_from_days(due);
            let date = month_day(due);
            let text = if year == this || short {
                date
            } else {
                format!("{year}/{date}")
            };
            (text, SemanticColor::Secondary)
        }
    })
}

/// 到期日文字與前面間距的寬度 (DIP)：全形約 12、半形約 7。
pub(super) fn due_width(label: &str) -> f32 {
    label.chars().fold(8.0, |sum, c| {
        sum + if u32::from(c) >= 0x2E80 { 12.0 } else { 7.0 }
    })
}

/// 逾期與今天到期的排在前面（較早的在前），其餘維持原本的順序。
pub(super) fn urgent_first(entries: &mut [Entry<'_>], today: Option<i64>) {
    if let Some(today) = today {
        entries.sort_by_key(|(_, item)| item.due.filter(|due| *due <= today).unwrap_or(i64::MAX));
    }
}

/// 編輯畫面的按鍵。
pub(super) fn key(action: &str, label: &str, icon: &str, width: f32) -> UiNode {
    UiNode::Button {
        action_id: action.to_string(),
        label: label.to_string(),
        icon: (!icon.is_empty()).then(|| icon.to_string()),
    }
    .with_size_hint(KEY)
    .with_width(width)
}

impl Editing {
    fn new(item: &TodoItem) -> Self {
        Self {
            text: item.text.clone(),
            due: item.due,
            cloud: item.cloud.clone(),
            armed: false,
            armed_until: None,
        }
    }
}

impl TodoMode {
    /// 編輯畫面正在顯示的項目；項目已經不在清單上時為 `None`。
    pub(super) fn editing_index(&self) -> Option<usize> {
        self.find(self.editing.as_ref()?)
    }

    /// 帳號項目比對代碼；本機項目比對內容，到期日也相同的優先。
    fn find(&self, wanted: &Editing) -> Option<usize> {
        let same = |it: &TodoItem| {
            it.cloud == wanted.cloud && (it.cloud.is_some() || it.text == wanted.text)
        };
        self.items
            .iter()
            .position(|it| same(it) && it.due == wanted.due)
            .or_else(|| self.items.iter().position(same))
    }

    /// 處理編輯相關的動作；不是時回傳 `None`。
    pub(super) fn edit_action(&mut self, action_id: &str, payload: Option<&str>) -> Option<bool> {
        if let Some(idx) = action_id.strip_prefix("open:") {
            self.editing = Some(Editing::new(self.item_at(idx)?));
            return Some(true);
        }
        if let Some(idx) = action_id.strip_prefix("rename:") {
            let item = self.item_at(idx).filter(|it| it.text_editable())?;
            self.renaming = Some(Editing::new(item));
            self.ask_text();
            return Some(false);
        }
        if action_id == "edit_item" {
            return Some(payload.is_some_and(|text| self.rename(text)));
        }
        if !action_id.starts_with("edit_") && !action_id.starts_with("due:") {
            return None;
        }
        let idx = self.editing_index();
        let armed = self.editing.as_ref().is_some_and(|e| e.armed);
        if let Some(editing) = &mut self.editing {
            editing.armed = false;
            editing.armed_until = None;
        }
        let Some(idx) = idx else {
            self.editing = None;
            return Some(true);
        };
        match action_id {
            "edit_done" => self.editing = None,
            "edit_text" => {
                if self.items[idx].text_editable() {
                    self.renaming = Some(Editing::new(&self.items[idx]));
                    self.ask_text();
                }
                return Some(armed);
            }
            // 帳號項目不能從這裡刪除：刪了就救不回來
            "edit_delete" if self.items[idx].cloud.is_some() => return Some(false),
            "edit_delete" if armed => {
                let removed = self.items.remove(idx);
                self.forget_completion(&removed);
                self.editing = None;
                self.refused = None;
                self.persist();
            }
            "edit_delete" => {
                if let Some(editing) = &mut self.editing {
                    editing.armed = true;
                }
            }
            _ => return Some(self.set_due(idx, action_id.strip_prefix("due:")?) || armed),
        }
        Some(true)
    }

    fn item_at(&self, idx: &str) -> Option<&TodoItem> {
        self.items.get(idx.parse::<usize>().ok()?)
    }

    /// 把帳號裡已經沒有的項目留在這台電腦；放不下時說明並回傳 `false`。
    pub(super) fn keep_local(&mut self, item: TodoItem) -> bool {
        let line = item.text.len() + due_suffix(item.due).len();
        if !self.has_room_for_bytes(line) {
            self.refused = Some((self.last_timestamp_ms, Refusal::Full));
            return false;
        }
        self.items.insert(0, item);
        self.persist();
        true
    }

    /// 開啟共用的輸入視窗，帶入目前的文字。
    fn ask_text(&self) {
        if let Some(item) = &self.renaming {
            let _ = host_open_uri(&card_prompt_uri("edit_item", &item.text));
        }
    }

    /// 輸入視窗送回的新文字；空白時不改（刪除有自己的按鍵）。
    fn rename(&mut self, raw: &str) -> bool {
        let Some(renaming) = self.renaming.take() else {
            return false;
        };
        let text = raw.lines().map(str::trim).collect::<Vec<_>>().join(" ");
        let text = text.trim();
        let Some(idx) = self.find(&renaming) else {
            return false;
        };
        let old = renaming.text;
        let cloud = self.items[idx].cloud.is_some();
        if text.is_empty() || text == old {
            return false;
        }
        let refusal = if text.chars().nth(MAX_ITEM_CHARS).is_some() {
            Some(Refusal::TooLong)
        } else {
            (!cloud && !self.fits_with(text.len().saturating_sub(old.len())))
                .then_some(Refusal::Full)
        };
        self.refused = refusal.map(|reason| (self.last_timestamp_ms, reason));
        if refusal.is_some() {
            return true;
        }
        if cloud {
            return self.edit_cloud(idx, text, self.items[idx].due);
        }
        // 記過完成的項目改名後，改回未完成或刪除時仍要從那一天扣掉
        let (before, after) = (fingerprint(&old), fingerprint(text));
        for (_, hash) in &mut self.counted {
            if *hash == before {
                *hash = after;
            }
        }
        self.save_counted();
        self.items[idx].text = text.to_string();
        if let Some(editing) = self.editing.as_mut().filter(|e| e.text == old) {
            editing.text = text.to_string();
        }
        self.persist();
        true
    }

    /// 改到期日；回傳是否有變。
    fn set_due(&mut self, idx: usize, change: &str) -> bool {
        let Some(today) = self.clock.today() else {
            return false;
        };
        if !self.items[idx].due_editable() {
            return false;
        }
        let old = self.items[idx].due;
        let step = |days: i64| Some(old.map_or(today, |due| due + days));
        let new = match change {
            "none" => None,
            "today" => Some(today),
            "tomorrow" => Some(today + 1),
            "monday" => Some(next_monday(today)),
            "dec" if old.is_some() => step(-1),
            "inc" => step(1),
            _ => return false,
        };
        let new =
            new.map(|due| due.clamp(today.min(old.unwrap_or(today)) - 366, today + MAX_AHEAD));
        if new == old {
            return false;
        }
        if self.items[idx].cloud.is_some() {
            let text = self.items[idx].text.clone();
            return self.edit_cloud(idx, &text, new);
        }
        if new.is_some() && old.is_none() && !self.fits_with(18) {
            return false;
        }
        self.items[idx].due = new;
        if let Some(editing) = &mut self.editing {
            editing.due = new;
        }
        self.persist();
        true
    }

    /// 刪除鍵按了一次就放著：時間到恢復原狀。回傳畫面是否改變。
    pub(super) fn settle_edit(&mut self, now_ms: u64) -> bool {
        let Some(editing) = self.editing.as_mut().filter(|e| e.armed) else {
            return false;
        };
        let until = *editing.armed_until.get_or_insert(now_ms + ARMED_MS);
        if now_ms < until {
            return false;
        }
        editing.armed = false;
        editing.armed_until = None;
        true
    }

    /// 刪除鍵恢復原狀的時間。
    #[must_use]
    pub fn next_edit_change(&self) -> Option<u64> {
        self.editing.as_ref()?.armed_until
    }

    // ---- 畫面 ----

    /// 標題列：左為標題（刪除鍵按過一次時改為說明），右為「完成」，位置與平時的「+」相同。
    fn edit_header(&self, item: &TodoItem, wide: bool) -> UiNode {
        let armed = self.editing.as_ref().is_some_and(|e| e.armed);
        let (text, color) = if armed {
            ("再按一次刪除".to_string(), SemanticColor::Danger)
        } else {
            Self::edit_title(item, wide)
        };
        let title = UiNode::Text {
            content: text,
            size: 13.0,
            weight: 600,
            color,
            tabular_nums: false,
            ellipsis: true,
        };
        let done = UiNode::Button {
            action_id: "edit_done".to_string(),
            label: String::new(),
            icon: Some("checkmark:primary".to_string()),
        };
        row(
            0.0,
            vec![
                inset(HEADER_LIFT),
                title,
                UiNode::Spacer,
                done.with_width(ADD_KEY_DIP),
                inset(HEADER_LIFT),
            ],
        )
    }

    /// 整張卡片都是編輯畫面，或（4×4、6×4）與清單並列。
    pub(super) fn edit_card(&self, item: &TodoItem, wide: bool, body: UiNode) -> UiNode {
        UiNode::VStack {
            gap: 2.0,
            padding: ROOT_PADDING,
            children: vec![
                self.edit_header(item, wide),
                UiNode::VStack {
                    gap: 0.0,
                    padding: HEADER_LIFT,
                    children: vec![body.with_flex_share(1.0)],
                }
                .with_flex_share(1.0),
            ],
        }
    }

    /// 項目的文字，固定占兩行；點文字也可以修改。
    fn edit_text(item: &TodoItem, width: f32, size: f32) -> UiNode {
        let mut lines = wrap_two(&item.text, size, width);
        // 全形空白：空的那一行與中文一樣高，下面的按鍵不會移動
        lines.resize(2, "\u{3000}".to_string());
        let lines = lines.into_iter().map(|line| UiNode::Text {
            content: line,
            size,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        });
        let text = column(0.0, lines.collect());
        if item.text_editable() {
            text.clickable("edit_text")
        } else {
            text
        }
    }

    /// `[−] 週五 12/25 [+]`。
    fn due_stepper(&self, item: &TodoItem, width: f32) -> UiNode {
        let today = self.clock.today();
        let (text, color) = match (item.due, today) {
            (None, _) => ("沒有到期日".to_string(), SemanticColor::Secondary),
            (Some(due), Some(today)) if due < today => {
                (format!("逾期 {} 天", today - due), SemanticColor::Danger)
            }
            (Some(due), Some(today)) if due == today => {
                (format!("今天 {}", month_day(due)), SemanticColor::Accent)
            }
            (Some(due), _) => (
                format!("{} {}", weekday(due), month_day(due)),
                SemanticColor::Primary,
            ),
        };
        let dec = if item.due.is_some() && item.due_editable() {
            "minus"
        } else {
            "minus:disabled"
        };
        let inc = if item.due_editable() {
            "plus"
        } else {
            "plus:disabled"
        };
        row(
            0.0,
            vec![
                key("due:dec", "", dec, KEY),
                centered_text(text, FONT_SECONDARY_MIN_DIP, 600, color, true)
                    .with_width(width - 2.0 * KEY),
                key("due:inc", "", inc, KEY),
            ],
        )
    }

    /// 選中的日期以強調色表示。
    fn due_chip(&self, item: &TodoItem, change: &str, width: f32) -> UiNode {
        let today = self.clock.today();
        let (label, day) = match change {
            "today" => ("今天", today),
            "tomorrow" => ("明天", today.map(|t| t + 1)),
            _ => ("下週一", today.map(next_monday)),
        };
        let chosen = item.due.is_some() && item.due == day;
        let icon = match (item.due_editable(), chosen) {
            (false, _) => ":disabled",
            (true, true) => ":primary",
            (true, false) => "",
        };
        key(&format!("due:{change}"), label, icon, width)
    }

    fn due_clear(item: &TodoItem, width: f32) -> UiNode {
        let icon = if item.due.is_some() && item.due_editable() {
            ""
        } else {
            ":disabled"
        };
        key("due:none", "清除日期", icon, width)
    }

    fn text_key(item: &TodoItem, width: f32) -> UiNode {
        let icon = if item.text_editable() {
            ""
        } else {
            ":disabled"
        };
        key("edit_text", "修改文字", icon, width)
    }

    pub(super) fn delete_key(&self) -> UiNode {
        let armed = self.editing.as_ref().is_some_and(|e| e.armed);
        let icon = if armed { "trash:danger" } else { "trash:plain" };
        key("edit_delete", "", icon, KEY)
    }

    /// 2×2：文字右邊有一支筆，看得出可以修改。
    pub(super) fn edit_small(&self, idx: usize, item: &TodoItem) -> UiNode {
        let pencil = if item.text_editable() {
            "pencil"
        } else {
            "pencil:disabled"
        };
        column(
            0.0,
            vec![
                row(
                    4.0,
                    vec![
                        Self::edit_text(item, 96.0, 13.0).with_width(96.0),
                        key("edit_text", "", pencil, KEY),
                    ],
                ),
                UiNode::Spacer,
                self.due_stepper(item, 128.0),
                UiNode::Spacer,
                row(
                    0.0,
                    vec![
                        Self::due_clear(item, 72.0),
                        UiNode::Spacer,
                        self.corner_key(idx, item),
                    ],
                ),
            ],
        )
    }

    /// 4×2，也是 4×4 的上半部：左為文字，右為到期日；刪除鍵與其他尺寸一樣在右下角。
    ///
    /// `gap` 為三列日期按鍵的間距；沒有指定時平均分配卡片的高度。
    pub(super) fn edit_medium(&self, idx: usize, item: &TodoItem, gap: Option<f32>) -> UiNode {
        let between = || gap.map_or(UiNode::Spacer, space);
        let left = column(
            0.0,
            vec![
                Self::edit_text(item, 136.0, ROOMY_TEXT_SIZE),
                UiNode::Spacer,
                row(0.0, vec![Self::text_key(item, 84.0), UiNode::Spacer]),
            ],
        );
        let chips = [("today", 42.0), ("tomorrow", 42.0), ("monday", 54.0)]
            .map(|(day, width)| self.due_chip(item, day, width));
        let right = column(
            0.0,
            vec![
                row(5.0, chips.into()),
                between(),
                self.due_stepper(item, 148.0),
                between(),
                row(
                    0.0,
                    vec![
                        Self::due_clear(item, 100.0),
                        UiNode::Spacer,
                        self.corner_key(idx, item),
                    ],
                ),
            ],
        );
        row(20.0, vec![left.with_width(136.0), right.with_width(148.0)])
    }

    /// 2×4 與 6×4 的右欄。
    pub(super) fn edit_tall(&self, idx: usize, item: &TodoItem, width: f32) -> UiNode {
        let half = (width - 6.0) / 2.0;
        let caption = UiNode::caption("到期日", FONT_SECONDARY_MIN_DIP, true);
        column(
            0.0,
            vec![
                Self::edit_text(item, width, ROOMY_TEXT_SIZE),
                space(6.0),
                Self::text_key(item, width),
                space(9.0),
                UiNode::divider(),
                space(7.0),
                caption,
                space(4.0),
                row(
                    6.0,
                    vec![
                        self.due_chip(item, "today", half),
                        self.due_chip(item, "tomorrow", half),
                    ],
                ),
                space(6.0),
                row(
                    6.0,
                    vec![
                        self.due_chip(item, "monday", half),
                        Self::due_clear(item, half),
                    ],
                ),
                space(6.0),
                self.due_stepper(item, width),
                UiNode::Spacer,
                row(0.0, vec![UiNode::Spacer, self.corner_key(idx, item)]),
            ],
        )
    }
}

/// 要使用者決定時寫在標題上方的到期日。
pub(super) fn date_line(due: Option<i64>) -> String {
    due.map_or_else(
        || "沒有到期日".to_string(),
        |day| {
            let (year, month, dom) = civil_from_days(day);
            format!("{year}/{month}/{dom}")
        },
    )
}

/// 交給宿主的到期日（`YYYYMMDD`）；沒有時為空字串。
pub(super) fn compact_day(due: Option<i64>) -> String {
    due.map_or_else(String::new, |day| {
        let (y, m, d) = civil_from_days(day);
        format!("{y:04}{m:02}{d:02}")
    })
}

fn next_monday(today: i64) -> i64 {
    today + 7 - i64::from(weekday_from_days(today))
}

/// 到期日文字放在一列的右側。
pub(super) fn due_node(label: (String, SemanticColor)) -> UiNode {
    UiNode::Text {
        content: label.0,
        size: FONT_SECONDARY_MIN_DIP,
        weight: 500,
        color: label.1,
        tabular_nums: true,
        ellipsis: false,
    }
}

/// 1×2 置中的到期日。
pub(super) fn due_centered(label: &(String, SemanticColor)) -> UiNode {
    centered_text(&label.0, FONT_SECONDARY_MIN_DIP, 600, label.1, true)
}
