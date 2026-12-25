//! 帳號待辦的修改：馬上顯示使用者要的內容並標示還沒存好，由宿主存回帳號後才算完成。
//!
//! 送出、重試與保存都在宿主；這裡只畫宿主回報的狀態（[`EDITS_KEY`]），並把使用者的修改與決定交給宿主。
//! iCloud 只能查看。

#![forbid(unsafe_code)]

use deskkit_sdk::todo_wire::{escape, unescape};
use deskkit_sdk::{FONT_SECONDARY_MIN_DIP, SemanticColor, UiNode, WidgetSize, host_open_uri};

use super::edit::{KEY, compact_day, date_line, due_label, due_width, key, parse_day};
use super::{
    CARD_PADDING_SLIM_DIP, COMPACT_TEXT_SIZE, CloudTask, NARROW_WIDTH, ROOMY_TEXT_SIZE, TodoItem,
    TodoMode, TodoSource, inset_height,
};
use crate::sections::{label, space};
use crate::shared::{centered_text, column, row, shown_text, wrap_two};

/// 可以修改的標題最長幾個字：輸入框帶不進更長的內容，直接確定就會截短它。
const MAX_EDIT_CHARS: usize = 500;

/// 一筆修改目前的狀態（宿主以單字元回報）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// 正在存
    Waiting,
    /// 剛存好
    Saved,
    /// 沒有存成功，宿主會再試
    Failed,
    /// 服務不接受
    Refused,
    /// 重複的工作不能從這裡改日期
    Repeats,
    /// 重新登入之後要確認
    Held,
    /// 帳號裡的內容也被改過
    Conflict,
    /// 帳號裡已經沒有這一項
    Gone,
}

impl Stage {
    fn from_wire(text: &str) -> Option<Self> {
        Some(match text {
            "p" => Self::Waiting,
            "s" => Self::Saved,
            "f" => Self::Failed,
            "x" => Self::Refused,
            "r" => Self::Repeats,
            "h" => Self::Held,
            "c" => Self::Conflict,
            "g" => Self::Gone,
            _ => return None,
        })
    }

    /// 要使用者決定才能繼續。
    pub(super) const fn needs_decision(self) -> bool {
        matches!(
            self,
            Self::Refused | Self::Repeats | Self::Held | Self::Conflict | Self::Gone
        )
    }
}

/// 一筆還沒完成（或剛完成）的修改。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CloudEdit {
    src: TodoSource,
    handle: String,
    stage: Stage,
    done: bool,
    /// 改了標題、改了到期日
    changed: (bool, bool),
    title: String,
    due: Option<i64>,
    /// 帳號裡目前的內容（只有衝突時才有）
    theirs: Option<(String, Option<i64>)>,
}

/// 解析宿主回報的修改。
pub(super) fn parse_edits(wire: &str) -> Vec<CloudEdit> {
    let parse = |entry: &str| {
        let parts: Vec<&str> = entry.split('~').collect();
        let (own, theirs) = parts.split_at_checked(7)?;
        let [src, handle, stage, done, changed, title, due] = own else {
            return None;
        };
        Some(CloudEdit {
            src: TodoSource::from_wire_char(src.chars().next()?)?,
            handle: (*handle).to_string(),
            stage: Stage::from_wire(stage)?,
            done: *done == "1",
            changed: (changed.contains('t'), changed.contains('d')),
            title: unescape(title),
            due: parse_day(due),
            theirs: match theirs {
                [title, due] => Some((unescape(title), parse_day(due))),
                _ => None,
            },
        })
    };
    wire.split(';')
        .filter_map(|field| parse(field.strip_prefix("e=")?))
        .collect()
}

/// 解析 `<src>~<handle>[~<內容>]`，找到清單上的那一項。
pub(super) fn find_task<'a, 'b>(
    tasks: &'a mut [CloudTask],
    entry: &'b str,
) -> Option<(&'a mut CloudTask, &'b str)> {
    let mut parts = entry.splitn(3, '~');
    let src = TodoSource::from_wire_char(parts.next()?.chars().next()?)?;
    let handle = parts.next()?;
    let task = tasks
        .iter_mut()
        .find(|t| t.src == src && t.handle == handle)?;
    Some((task, parts.next().unwrap_or("")))
}

/// 建議的選擇在左邊；重複的工作再試一次通常還是不行，不以強調色鼓勵。
const fn suggests_left(stage: Stage) -> bool {
    !matches!(stage, Stage::Repeats)
}

/// 使用者決定時的兩個選擇：短標籤（窄卡片）、完整標籤與動作。
struct Choices {
    /// 標題列的說明：窄卡片與寬卡片
    title: [&'static str; 2],
    /// 完整的一句話
    why: String,
    left: Choice,
    right: Choice,
}

struct Choice {
    short: &'static str,
    long: &'static str,
    action: &'static str,
}

const fn choice(short: &'static str, long: &'static str, action: &'static str) -> Choice {
    Choice {
        short,
        long,
        action,
    }
}

fn choices(stage: Stage, src: TodoSource) -> Option<Choices> {
    let name = src.label();
    let discard = choice("捨棄", "捨棄修改", "cloud_drop");
    Some(match stage {
        Stage::Conflict => Choices {
            title: ["帳號裡也改過", "帳號裡的內容也改過，要用哪一個？"],
            why: format!("{name} 上的內容也改過，要用哪一個？"),
            left: choice("用我的", "用我改的", "cloud_mine"),
            right: choice("用帳號", "用帳號的", "cloud_drop"),
        },
        Stage::Gone => Choices {
            title: ["帳號裡沒有了", "帳號裡已經沒有這一項"],
            why: format!("{name} 上已經刪除或搬走這一項"),
            left: choice("留本機", "留在本機", "cloud_keep"),
            right: discard,
        },
        Stage::Refused => Choices {
            title: ["帳號不接受", "帳號不接受這個修改"],
            why: format!("{name} 不接受這個修改"),
            left: choice("再試", "再試一次", "cloud_retry"),
            right: discard,
        },
        Stage::Repeats => Choices {
            title: ["日期不能改", "重複的工作要到 Microsoft To Do 改日期"],
            why: "重複的工作要到 Microsoft To Do 改日期".to_string(),
            left: choice("再試", "再試一次", "cloud_retry"),
            right: discard,
        },
        Stage::Held => Choices {
            title: ["還沒存好", "重新登入前的修改還沒存，要存嗎？"],
            why: format!("重新登入 {name} 前的修改還沒存"),
            left: choice("存上去", "存到帳號", "cloud_retry"),
            right: discard,
        },
        _ => return None,
    })
}

impl TodoItem {
    /// 能不能在這裡修改文字。
    pub(super) fn text_editable(&self) -> bool {
        match &self.cloud {
            None => true,
            Some((TodoSource::Apple, _)) => false,
            Some(_) => self.text.chars().nth(MAX_EDIT_CHARS).is_none(),
        }
    }

    /// 能不能在這裡修改到期日。
    pub(super) fn due_editable(&self) -> bool {
        !self.repeats && !matches!(self.cloud, Some((TodoSource::Apple, _)))
    }

    /// 清單上的標示：還沒存好的狀態與到期日；`short` 為窄欄，只留最重要的一個。
    pub(super) fn tags(&self, today: Option<i64>, short: bool) -> Vec<(String, SemanticColor)> {
        let state = match self.stage {
            None | Some(Stage::Saved) => None,
            Some(Stage::Waiting) => Some(("儲存中", SemanticColor::Secondary)),
            Some(Stage::Failed) => Some(("未存好", SemanticColor::Warning)),
            Some(_) => Some(("待確認", SemanticColor::Warning)),
        };
        let mut tags: Vec<_> = state
            .map(|(text, color)| (text.to_string(), color))
            .into_iter()
            .chain(due_label(self, today, short))
            .collect();
        if short {
            tags.truncate(1);
        }
        tags
    }

    /// 標示與前面間距的總寬度 (DIP)。
    pub(super) fn tags_width(&self, today: Option<i64>, short: bool) -> f32 {
        let tags = self.tags(today, short);
        tags.iter().map(|(text, _)| due_width(text)).sum()
    }
}

/// 一份內容：來源、文字與到期日
fn version(name: &str, text: &str, due: Option<i64>, width: f32, rows: usize) -> UiNode {
    let size = if rows > 1 {
        ROOMY_TEXT_SIZE
    } else {
        COMPACT_TEXT_SIZE
    };
    let mut lines = if rows > 1 {
        wrap_two(text, size, width)
    } else {
        vec![shown_text(text).into()]
    };
    lines.resize(rows, "\u{3000}".to_string());
    let mut nodes = vec![label(
        format!("{name} · {}", date_line(due)),
        FONT_SECONDARY_MIN_DIP,
        500,
        SemanticColor::Secondary,
    )];
    nodes.extend(
        lines
            .into_iter()
            .map(|line| label(line, size, 600, SemanticColor::Primary)),
    );
    column(0.0, nodes)
}

/// 並排的其中一個選擇：上為內容，下為按鍵。
fn choice_column(body: UiNode, key: UiNode, width: f32) -> UiNode {
    column(0.0, vec![body, UiNode::Spacer, key]).with_width(width)
}

impl TodoMode {
    /// 依帳號的內容與還沒存好的修改重建清單上的雲端項目（接在本機項目之後）。
    pub(super) fn rebuild_cloud(&mut self) {
        self.items.retain(|it| it.cloud.is_none());
        let same =
            |edit: &CloudEdit, task: &CloudTask| edit.src == task.src && edit.handle == task.handle;
        for task in &self.cloud.tasks {
            let mut item = TodoItem {
                done: task.done,
                text: task.title.clone(),
                due: task.due,
                cloud: Some((task.src, task.handle.clone())),
                stage: None,
                repeats: task.repeats,
            };
            if let Some(edit) = self.edits.iter().find(|edit| same(edit, task)) {
                item.stage = Some(edit.stage);
                if edit.changed.0 {
                    item.text.clone_from(&edit.title);
                }
                if edit.changed.1 {
                    item.due = edit.due;
                }
            }
            self.items.push(item);
        }
        // 帳號裡找不到或還沒取回的項目：使用者打的內容仍要看得到
        for edit in &self.edits {
            if edit.stage != Stage::Saved && !self.cloud.tasks.iter().any(|t| same(edit, t)) {
                self.items.push(TodoItem {
                    done: edit.done,
                    text: edit.title.clone(),
                    due: edit.due,
                    cloud: Some((edit.src, edit.handle.clone())),
                    stage: Some(edit.stage),
                    repeats: false,
                });
            }
        }
    }

    /// 勾選後保存的副本也跟著改：重建清單時不會變回原狀。
    pub(super) fn mark_done(&mut self, handle: &str, done: bool) {
        for task in self.cloud.tasks.iter_mut().filter(|t| t.handle == handle) {
            task.done = done;
        }
        for edit in self.edits.iter_mut().filter(|e| e.handle == handle) {
            edit.done = done;
        }
    }

    /// 修改一個帳號項目：立即顯示並交給宿主保存。
    pub(super) fn edit_cloud(&mut self, idx: usize, text: &str, due: Option<i64>) -> bool {
        let Some(item) = self.items.get(idx) else {
            return false;
        };
        let Some((src, handle)) = item.cloud.clone() else {
            return false;
        };
        if item.stage.is_some_and(Stage::needs_decision) {
            return false;
        }
        let done = item.done;
        // 宿主拿修改前看到的內容與服務比對，才知道有沒有別人改過
        let task = self
            .cloud
            .tasks
            .iter()
            .find(|t| t.src == src && t.handle == handle);
        let base = task.map_or((item.text.as_str(), item.due), |t| (&t.title, t.due));
        // 與宿主讀回的標題寫法相同：連續空白合成一個
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let changed = (base.0 != text, base.1 != due);
        let _ = host_open_uri(&format!(
            "deskkit-action://todo/edit?{}~{handle}~{}~{}~{}~{}~{}",
            src.wire_char(),
            u8::from(done),
            escape(base.0),
            compact_day(base.1),
            escape(&text),
            compact_day(due),
        ));
        let edit = CloudEdit {
            src,
            handle,
            stage: Stage::Waiting,
            done,
            changed,
            title: text,
            due,
            theirs: None,
        };
        self.edits
            .retain(|e| e.src != edit.src || e.handle != edit.handle);
        self.edits.push(edit);
        self.rebuild_cloud();
        true
    }

    /// 使用者對沒有存成功的修改的決定；不是這類動作時為 `None`。
    pub(super) fn cloud_choice(&mut self, action_id: &str) -> Option<bool> {
        let (action, idx) = action_id.split_once(':')?;
        let choice = match action {
            "cloud_retry" => "retry",
            "cloud_mine" => "mine",
            "cloud_drop" | "cloud_keep" => "drop",
            _ => return None,
        };
        let Some(item) = idx.parse().ok().and_then(|idx: usize| self.items.get(idx)) else {
            return Some(false);
        };
        let (Some((src, handle)), Some(_)) = (item.cloud.clone(), item.stage) else {
            return Some(false);
        };
        if action == "cloud_keep" {
            let kept = TodoItem {
                cloud: None,
                stage: None,
                repeats: false,
                ..item.clone()
            };
            // 本機清單滿了：不能先捨棄再發現存不下
            if !self.keep_local(kept) {
                return Some(true);
            }
        }
        let _ = host_open_uri(&format!(
            "deskkit-action://todo/resolve?{}~{handle}~{choice}",
            src.wire_char()
        ));
        let mine = |e: &CloudEdit| e.src == src && e.handle == handle;
        if choice == "drop" {
            // 使用者選了帳號的內容：下次同步之前先顯示它
            let theirs = self.edits.iter().find(|e| mine(e));
            let theirs = theirs.and_then(|e| e.theirs.clone());
            let gone = self.edits.iter().any(|e| mine(e) && e.stage == Stage::Gone);
            let same = |t: &CloudTask| t.src == src && t.handle == handle;
            if let Some((title, due)) = theirs {
                for task in self.cloud.tasks.iter_mut().filter(|t| same(t)) {
                    (task.title, task.due) = (title.clone(), due);
                }
            }
            if gone {
                self.cloud.tasks.retain(|t| !same(t));
            }
            self.edits.retain(|e| !mine(e));
            self.editing = None;
        } else {
            for edit in self.edits.iter_mut().filter(|e| mine(e)) {
                edit.stage = Stage::Waiting;
            }
        }
        self.rebuild_cloud();
        Some(true)
    }

    /// 編輯畫面標題列的說明；`wide` 為寬的卡片。
    pub(super) fn edit_title(item: &TodoItem, wide: bool) -> (String, SemanticColor) {
        let Some((src, _)) = &item.cloud else {
            return ("編輯待辦".to_string(), SemanticColor::Secondary);
        };
        let name = src.label();
        let (short, long, color) = match item.stage {
            _ if *src == TodoSource::Apple => (
                "只能查看",
                "iCloud 待辦只能查看，請到提醒事項修改".to_string(),
                SemanticColor::Secondary,
            ),
            Some(Stage::Waiting) => (
                "儲存中",
                format!("正在存到 {name}"),
                SemanticColor::Secondary,
            ),
            Some(Stage::Saved) => ("已存好", format!("已存到 {name}"), SemanticColor::Success),
            Some(Stage::Failed) => (
                "還沒存好",
                format!("還沒存到 {name}，稍後會再試"),
                SemanticColor::Warning,
            ),
            Some(stage) => {
                let title = choices(stage, *src).map_or(["", ""], |c| c.title);
                (title[0], title[1].to_string(), SemanticColor::Warning)
            }
            None if item.repeats => (
                "日期不能改",
                "重複的工作要到 Microsoft To Do 改日期".to_string(),
                SemanticColor::Secondary,
            ),
            None if !item.text_editable() => (
                "文字太長",
                format!("文字太長，請到 {name} 修改"),
                SemanticColor::Secondary,
            ),
            None => (
                "編輯待辦",
                format!("編輯 {name} 待辦"),
                SemanticColor::Secondary,
            ),
        };
        let text = if wide { long } else { short.to_string() };
        (text, color)
    }

    /// 刪除鍵的位置：帳號項目沒有刪除，沒存好時在這裡重試。
    pub(super) fn corner_key(&self, idx: usize, item: &TodoItem) -> UiNode {
        if item.cloud.is_none() {
            return self.delete_key();
        }
        if item.stage == Some(Stage::Failed) {
            return key(&format!("cloud_retry:{idx}"), "", "refresh", KEY);
        }
        column(0.0, vec![inset_height(KEY)]).with_width(KEY)
    }

    /// 帳號裡目前的內容。
    fn theirs(&self, item: &TodoItem) -> Option<(&str, Option<i64>)> {
        let (src, handle) = item.cloud.as_ref()?;
        let edit = self
            .edits
            .iter()
            .find(|e| e.src == *src && e.handle == *handle)?;
        edit.theirs
            .as_ref()
            .map(|(title, due)| (title.as_str(), *due))
    }

    /// 要使用者決定的畫面；不需要時為 `None`。`size` 決定版面，4×4 用 4×2 的、6×4 用 2×4 的。
    pub(super) fn decision(
        &self,
        idx: usize,
        item: &TodoItem,
        size: WidgetSize,
        width: f32,
    ) -> Option<UiNode> {
        let stage = item.stage.filter(|stage| stage.needs_decision())?;
        let (src, _) = item.cloud.as_ref()?;
        let choices = choices(stage, *src)?;
        let theirs = self.theirs(item);
        let button = |c: &Choice, primary: bool, width: f32| {
            let text = if width < 80.0 { c.short } else { c.long };
            let icon = if primary { ":primary" } else { "" };
            key(&format!("{}:{idx}", c.action), text, icon, width)
        };
        let mine = |width, rows| version("我的", &item.text, item.due, width, rows);
        let other = |width, rows| theirs.map(|(text, due)| version("帳號", text, due, width, rows));
        Some(match size {
            WidgetSize::Small2x2 => {
                let half = (width - 6.0) / 2.0;
                let mut children = vec![mine(width, 1)];
                if let Some(other) = other(width, 1) {
                    children.extend([space(1.0), other]);
                }
                children.push(UiNode::Spacer);
                children.push(row(
                    6.0,
                    vec![
                        button(&choices.left, suggests_left(stage), half),
                        button(&choices.right, !suggests_left(stage), half),
                    ],
                ));
                column(0.0, children)
            }
            WidgetSize::Tall2x4 | WidgetSize::XLarge6x4 => {
                let mut children: Vec<UiNode> =
                    wrap_two(&choices.why, FONT_SECONDARY_MIN_DIP, width)
                        .into_iter()
                        .map(|line| {
                            label(line, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)
                        })
                        .collect();
                children.extend([
                    space(8.0),
                    UiNode::divider(),
                    space(8.0),
                    mine(width, 2),
                    space(6.0),
                    button(&choices.left, suggests_left(stage), width),
                    space(8.0),
                    UiNode::divider(),
                    space(8.0),
                ]);
                if let Some(other) = other(width, 2) {
                    children.extend([other, space(6.0)]);
                }
                children.extend([
                    button(&choices.right, !suggests_left(stage), width),
                    UiNode::Spacer,
                ]);
                column(0.0, children)
            }
            _ => {
                let half = (width - 20.0) / 2.0;
                let empty = || column(0.0, Vec::new());
                row(
                    20.0,
                    vec![
                        choice_column(
                            mine(half, 2),
                            button(&choices.left, suggests_left(stage), half),
                            half,
                        ),
                        choice_column(
                            other(half, 2).unwrap_or_else(empty),
                            button(&choices.right, !suggests_left(stage), half),
                            half,
                        ),
                    ],
                )
            }
        })
    }

    /// 1×2 與 2×1：有修改要使用者決定時，整張卡片改為說明與兩個選擇。
    pub(super) fn slim_decision(&self, narrow: bool) -> Option<UiNode> {
        let asking = |it: &TodoItem| it.stage.is_some_and(Stage::needs_decision);
        let (idx, item) = self.items.iter().enumerate().find(|(_, it)| asking(it))?;
        let stage = item.stage?;
        let choices = choices(stage, item.cloud.as_ref()?.0)?;
        let button = |c: &Choice, primary: bool, width: f32| {
            let icon = if primary { ":primary" } else { "" };
            key(&format!("{}:{idx}", c.action), c.short, icon, width)
        };
        let title = choices.title[0];
        let children = if narrow {
            let line = |text: String, size, color| centered_text(text, size, 500, color, true);
            let mut lines: Vec<UiNode> = wrap_two(title, FONT_SECONDARY_MIN_DIP, NARROW_WIDTH)
                .into_iter()
                .map(|t| line(t, FONT_SECONDARY_MIN_DIP, SemanticColor::Warning))
                .collect();
            lines.push(UiNode::Spacer);
            lines.extend(
                wrap_two(&item.text, COMPACT_TEXT_SIZE, NARROW_WIDTH)
                    .into_iter()
                    .map(|t| line(t, COMPACT_TEXT_SIZE, SemanticColor::Primary)),
            );
            lines.extend([
                UiNode::Spacer,
                button(&choices.left, suggests_left(stage), NARROW_WIDTH),
                space(4.0),
                button(&choices.right, !suggests_left(stage), NARROW_WIDTH),
            ]);
            lines
        } else {
            vec![
                row(
                    6.0,
                    vec![
                        label(
                            shown_text(&item.text),
                            COMPACT_TEXT_SIZE,
                            500,
                            SemanticColor::Primary,
                        )
                        .with_flex_share(1.0),
                        UiNode::Text {
                            content: title.to_string(),
                            size: FONT_SECONDARY_MIN_DIP,
                            weight: 500,
                            color: SemanticColor::Warning,
                            tabular_nums: false,
                            ellipsis: false,
                        },
                    ],
                ),
                UiNode::Spacer,
                row(
                    6.0,
                    vec![
                        button(&choices.left, suggests_left(stage), 61.0),
                        button(&choices.right, !suggests_left(stage), 61.0),
                    ],
                ),
            ]
        };
        Some(UiNode::VStack {
            gap: 0.0,
            padding: CARD_PADDING_SLIM_DIP,
            children,
        })
    }
}
