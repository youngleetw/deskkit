//! 待辦模式（`todo`）：本機待辦與雲端待辦清單。
//!
//! - 桌面卡片採 Apple 提醒事項式純列（圓形勾選圖示 + 文字），可直接點擊勾選/取消完成；已完成項目以次要色呈現
//! - 新增待辦：卡面標題列「+」鈕開啟宿主輸入框（錨定卡片、非常駐、支援中文 IME）；「清除已完成」在卡面直接執行

#![forbid(unsafe_code)]

mod cloud;
mod edit;
mod large;

use std::fmt::Write as _;

use deskkit_sdk::{
    CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, FONT_SECONDARY_MIN_DIP, FlatUiNode, FrameContext,
    Refresh, SemanticColor, UiNode, Widget, WidgetSize, empty_state, host_kv_get, host_kv_set,
    host_open_uri, host_request_wakeup, refresh,
    time::parse_host_tz,
    todo_wire::{EDITS_KEY, unescape},
};

use self::cloud::{CloudEdit, Stage, find_task, parse_edits};
use self::edit::{Editing, due_centered, due_node, due_suffix, due_width, parse_day, split_due};
use crate::history::{Clock, DayLog};
use crate::shared::{
    PACKAGE_ID, card_title, centered, centered_text, column, flatten, row, shown_text,
    split_config, wrap_two,
};

/// 本機待辦在隔離 KV 中的鍵名（沿用舊待辦便條）。
pub const NOTES_KV_KEY: &str = "notes_v1";
/// 最多記住幾個完成的項目是哪一天的；超過時先忘記最早記下的。
const MAX_COUNTED: usize = 400;
/// 每天完成數在隔離 KV 中的鍵名。
pub const LOG_KV_KEY: &str = "todo_history";
/// 記過完成的項目與日期在隔離 KV 中的鍵名。
pub const COUNTED_KV_KEY: &str = "todo_counted";
/// 已連結雲端帳號時，兩次背景同步的最短間隔。
const SYNC_INTERVAL_MS: u64 = 60_000;
/// 使用者按「立即更新」的最短間隔（與行事曆相同）。
const REFRESH_GAP_MS: u64 = 10_000;

/// 本機待辦的項目上限；到達上限時拒絕新增，不動既有的項目。
const MAX_LOCAL_ITEMS: usize = 100;
/// 整份本機清單的長度上限（位元組）：宿主拒收超過 16 KiB 的儲存動作（含動作名稱），
/// 沒存進設定的變更會在下次啟動時被舊內容蓋掉。
const MAX_LIST_BYTES: usize = 16_000;
/// 新的一項最多幾個字；已經存著的長項目照常保留。
const MAX_ITEM_CHARS: usize = 500;
/// 拒絕新增的說明在卡片上停留的時間（毫秒）。
const FULL_NOTICE_MS: u64 = 120_000;
/// 清單已滿而拒絕新增時的說明。
const FULL_NOTICE: &str = "清單已滿，這一項沒有加入";
/// 文字過長而拒絕新增時的說明。
const LONG_NOTICE: &str = "超過 500 字，沒有加入";

/// 標題列「+」鈕（卡面唯一的新增入口）的動作識別碼。
const ADD_ACTION: &str = "prompt_add";
/// 小尺寸（高兩格）單欄最多列數。
const SHORT_ROWS: usize = 3;
/// 列數寬鬆時的項目字級 (DIP)。
const ROOMY_TEXT_SIZE: f32 = 15.0;
/// 列數緊湊時的項目字級 (DIP)。
const COMPACT_TEXT_SIZE: f32 = 13.0;
/// 小尺寸的列距 (DIP)。
const SHORT_ROW_GAP: f32 = 3.0;
/// 勾選圈與文字的間距 (DIP)。
const CHECK_GAP: f32 = 8.0;
/// 文字起點與列左緣的距離 (DIP)：24 DIP 勾選圈加上間距。
const TEXT_INDENT: f32 = 24.0 + CHECK_GAP;
/// 卡片內距 (DIP)：標題、清單與卡片四邊的距離。
const CARD_PADDING: f32 = CARD_PADDING_DIP;
/// 「+」鈕高出標題文字的一半 (DIP)：28 DIP 圓鍵與約 18 DIP 高的標題置中時的上下差。
const HEADER_LIFT: f32 = 5.0;
/// 根直欄的內距 (DIP)：比卡片內距少 [`HEADER_LIFT`]，讓 28 DIP 高的「+」鈕
/// 能與標題垂直置中，而標題仍落在左上內距線上。
const ROOT_PADDING: f32 = CARD_PADDING - HEADER_LIFT;
/// 標題列右上「+」圓鍵的邊長 (DIP)。
const ADD_KEY_DIP: f32 = 28.0;
/// 標題列的說明超過這個寬度時改用剩下的寬度 (DIP)。
const HEADER_NOTE_WIDTH: f32 = 180.0;
/// 更新按鈕與「+」的間距 (DIP)。
const REFRESH_GAP: f32 = 6.0;
/// 更新按鈕連同間距在標題列佔的寬度 (DIP)。
const REFRESH_SPACE: f32 = refresh::REFRESH_BUTTON_DIP + REFRESH_GAP;
/// 4×2 左側摘要欄寬 (DIP)。
const MEDIUM_SUMMARY_WIDTH: f32 = 84.0;
/// 1×2 的內容寬 (DIP)。
const NARROW_WIDTH: f32 = 52.0;
/// 2×1「焦點」中間文字欄的寬度 (DIP)：扣除圓環、勾選圈與兩個間距。
const SHORT_TEXT_WIDTH: f32 = 62.0;
/// 1×2 與 2×1「焦點」圓環與數量的說明字級 (DIP)：兩行標題之外剛好再放一行。
const SLIM_NOTE_SIZE: f32 = 11.5;
/// 2×1「焦點」圓環與「已完成」的欄寬 (DIP)。
const SHORT_RING: f32 = 38.0;
/// 「焦點」在 2×2 與 4×2 的待完成數字級 (DIP)。
const FOCUS_COUNT_SIZES: [f32; 2] = [20.0, 40.0];
/// 卡片標題：清單名稱（狀態改由標題列右側的完成數與清單下方的完成提示表達）。
const TITLE: &str = "待辦事項";
/// 宿主回寫項目資料的設定鍵（`deskkit-connect` 的 todo 模組）。
const STATE_KEY: &str = "todo_state";
/// 顯示風格的設定鍵。
const LAYOUT_KEY: &str = "todo_layout";
/// 宿主回寫帳號連結狀態的設定鍵。
const ACCOUNT_KEY: &str = "todo_account_state";

/// 拒絕新增的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// 清單已滿
    Full,
    /// 這一項超過 [`MAX_ITEM_CHARS`]
    TooLong,
}

/// 帳號狀態訊息的顯示期限（秒），與行事曆小工具的 `MESSAGE_TTL_SECS` 一致。
const ACCOUNT_MESSAGE_TTL_SECS: i64 = 150;

/// 雲端待辦項目的來源（線路格式以單字元 `g` / `m` / `a` 表示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TodoSource {
    /// Google 工作
    Google,
    /// Microsoft To Do
    Microsoft,
    /// iCloud 提醒事項（CalDAV）
    Apple,
}

impl TodoSource {
    /// 線路格式中的單字元。
    const fn wire_char(self) -> char {
        match self {
            Self::Google => 'g',
            Self::Microsoft => 'm',
            Self::Apple => 'a',
        }
    }

    /// 解析線路格式中的單字元；無效值回傳 `None`。
    const fn from_wire_char(c: char) -> Option<Self> {
        match c {
            'g' => Some(Self::Google),
            'm' => Some(Self::Microsoft),
            'a' => Some(Self::Apple),
            _ => None,
        }
    }

    /// 卡面顯示用的名稱。
    const fn label(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::Microsoft => "Microsoft",
            Self::Apple => "iCloud",
        }
    }
}

/// 帳號連結狀態（`todo_account_state` 的 `g=` / `m=` / `a=` 欄位）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum AccountLink {
    /// 未連結
    #[default]
    None,
    /// 授權進行中
    Pending,
    /// 已連結
    Connected,
    /// 連結錯誤
    Error,
}

/// 三個帳號的連結狀態。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct AccountLinks {
    /// Google 工作
    google: AccountLink,
    /// Microsoft To Do
    microsoft: AccountLink,
    /// iCloud 提醒事項
    apple: AccountLink,
    /// 宿主附帶的帳號狀態訊息（連結、中斷或勾選結果）
    message: Option<String>,
    /// 訊息時間戳（Unix 秒，宿主時鐘）
    message_at: i64,
}

impl AccountLinks {
    /// 是否至少有一個帳號已連結。
    fn any_connected(&self) -> bool {
        matches!(self.google, AccountLink::Connected)
            || matches!(self.microsoft, AccountLink::Connected)
            || matches!(self.apple, AccountLink::Connected)
    }

    /// 是否有登入中的帳號；上一次連線失敗的也算，之後要能再試。
    fn any_linked(&self) -> bool {
        self.any_connected()
            || [self.google, self.microsoft, self.apple].contains(&AccountLink::Error)
    }
}

/// 最近一次同步的結果狀態（`todo_state` 的 `st=` 欄位）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SyncStatus {
    /// 尚未同步
    #[default]
    None,
    /// 全部成功
    Ok,
    /// 部分成功
    Partial,
    /// 失敗
    Err,
}

/// 單一雲端待辦項目（`todo_state` 的 `t=` 項目）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct CloudTask {
    /// 來源帳號
    src: TodoSource,
    /// 項目代碼（完成狀態回寫時原樣交還宿主）
    handle: String,
    /// 是否已完成
    done: bool,
    /// 標題
    title: String,
    /// 到期日（由 UNIX Epoch 起算的天數）
    due: Option<i64>,
    /// 重複的工作：不從這裡改日期
    repeats: bool,
}

/// 雲端同步狀態（`todo_state` 線路的內容）。
#[derive(Debug, Clone, Default)]
struct CloudSync {
    /// 最近一次同步的結果狀態
    status: SyncStatus,
    /// 卡面顯示的狀態訊息
    message: Option<String>,
    /// 雲端待辦項目
    tasks: Vec<CloudTask>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TodoItem {
    done: bool,
    text: String,
    /// 到期日（由 UNIX Epoch 起算的天數，本機時區）
    due: Option<i64>,
    /// 雲端來源與項目代碼（`None` ＝本機項目，不回寫任何帳號）。
    cloud: Option<(TodoSource, String)>,
    /// 還沒存回帳號（或剛存好）的修改
    stage: Option<Stage>,
    /// 重複的工作：不從這裡改日期
    repeats: bool,
}

/// 清單的一項：原始索引（勾選動作使用）與內容。
type Entry<'a> = (usize, &'a TodoItem);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotesStyle {
    /// 清單：每個尺寸都是一欄
    Checklist,
    /// 雙欄：4×2 以上左右兩欄；2×2 放不下，與清單相同
    CompactGrid,
    /// 焦點：待完成的數量與較大的未完成項目，不列已完成的項目
    FocusTop,
}

impl NotesStyle {
    /// 從 `todo_layout` 設定取得；不認得的值為清單。
    fn from_setting(value: &str) -> Self {
        match value {
            "grid" => Self::CompactGrid,
            "focus" => Self::FocusTop,
            _ => Self::Checklist,
        }
    }
}

/// 快速便條與待辦清單小工具。
#[derive(Debug)]
pub struct TodoMode {
    items: Vec<TodoItem>,
    style: NotesStyle,
    /// 最近一次套用的顯示風格設定；設定沒有變時保留卡片上切換過的樣式
    layout_setting: Option<NotesStyle>,
    /// 三個帳號的連結狀態（宿主以 `todo_account_state` 回寫）。
    accounts: AccountLinks,
    /// 雲端同步狀態（宿主以 `todo_state` 回寫）。
    cloud: CloudSync,
    /// 上次套用的 `todo_state`：沒有變就不重新套用，剛勾選的狀態不會被舊內容蓋回去
    cloud_wire: String,
    /// 還沒存回帳號的修改（宿主以 [`EDITS_KEY`] 回寫）
    edits: Vec<CloudEdit>,
    /// 最近一次喚醒的時間戳（毫秒，宿主時鐘）；帳號訊息 TTL 以此為準。
    last_timestamp_ms: u64,
    /// 拒絕新增的時間與原因
    refused: Option<(u64, Refusal)>,
    /// 目前時間與本機時區
    clock: Clock,
    /// 每天完成的待辦數
    log: DayLog,
    /// 記過完成的項目（日期、項目的雜湊）：改回未完成或刪除時才知道要從哪一天扣掉
    counted: Vec<(i64, u64)>,
    /// 最近一次要求雲端同步的時間（毫秒）；尚未要求過時為 `None`。
    last_sync_ms: Option<u64>,
    /// 標題列的「立即更新」按鈕
    refresh: Refresh,
    /// 卡片上正在編輯的項目
    editing: Option<Editing>,
    /// 輸入視窗正在修改哪一項
    renaming: Option<Editing>,
}

impl Default for TodoMode {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            style: NotesStyle::Checklist,
            layout_setting: None,
            accounts: AccountLinks::default(),
            cloud: CloudSync::default(),
            cloud_wire: String::new(),
            edits: Vec::new(),
            last_timestamp_ms: 0,
            refused: None,
            clock: Clock::default(),
            log: DayLog::default(),
            counted: Vec::new(),
            last_sync_ms: None,
            refresh: Refresh::new("sync_todo", REFRESH_GAP_MS),
            editing: None,
            renaming: None,
        }
    }
}

impl TodoMode {
    /// 清除已完成項目。整理清單，不是取消完成：每天的紀錄保留，只忘記項目與日期的對應。
    fn clear_done(&mut self) -> bool {
        let cleared: Vec<(bool, String)> = self
            .items
            .iter()
            .filter(|it| it.done)
            .map(|it| (it.cloud.is_some(), it.key()))
            .collect();
        if cleared.is_empty() {
            return false;
        }
        self.items.retain(|it| !it.done);
        // 雲端項目下次同步會再出現，仍要認得
        for (_, key) in cleared.iter().filter(|(cloud, _)| !cloud) {
            let _ = self.take_counted(key);
        }
        self.save_counted();
        self.refused = None;
        self.persist();
        true
    }

    /// 序列化為簡潔純文字清單（`[x] ...` / `[ ] ...`，有到期日的接 ` {due:2026-12-25}`）供宿主 KV 與佈局檔原子持久化；
    /// 只含本機項目（雲端項目由 `todo_state` 同步維護，不寫入筆記）。
    #[must_use]
    pub fn serialize_items(&self) -> String {
        self.items
            .iter()
            .filter(|it| it.cloud.is_none())
            .map(|it| {
                let mark = if it.done { "[x]" } else { "[ ]" };
                format!("{mark} {}{}", it.text, due_suffix(it.due))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// 將筆記內容行解析為本機項目（`[x]` / `[X]` 前綴為已完成）。
    ///
    /// 全部保留：下一次儲存會寫回整份清單，在這裡截斷就等於刪除使用者的待辦。
    fn parse_note_lines(lines: &[&str]) -> Vec<TodoItem> {
        lines
            .iter()
            .copied()
            .filter(|l| !l.is_empty())
            .map(|line| {
                let (done, rest) = if let Some(rest) = line
                    .strip_prefix("[x] ")
                    .or_else(|| line.strip_prefix("[X] "))
                {
                    (true, rest.trim())
                } else {
                    (false, line.strip_prefix("[ ] ").map_or(line, str::trim))
                };
                let (text, due) = split_due(rest);
                TodoItem {
                    done,
                    text: text.to_string(),
                    due,
                    cloud: None,
                    stage: None,
                    repeats: false,
                }
            })
            .collect()
    }

    /// 套用設定字串：分隔筆記內容行、`todo_state`、`todo_account_state` 與其他
    /// Manifest 設定行，再重建清單（本機項目在前、雲端項目在後）。
    fn apply_config(&mut self, config: &str) {
        let split = split_config(config);
        if let Some(offset) = parse_host_tz(&split.settings) {
            self.clock.offset_min = Some(offset);
        }
        for (key, value) in split
            .settings
            .lines()
            .filter_map(|line| line.split_once('='))
        {
            match key.trim() {
                STATE_KEY if self.cloud_wire == value => {}
                STATE_KEY => {
                    self.cloud_wire = value.to_string();
                    let next = Self::parse_cloud_state(value.trim());
                    let changes = Self::cloud_changes(&self.cloud.tasks, &self.items, &next.tasks);
                    self.cloud = next;
                    for (key, done) in changes {
                        self.record_done(&key, done);
                    }
                }
                EDITS_KEY => self.edits = parse_edits(value.trim()),
                refresh::RESULT_KEY => self.refresh.apply_result(Some(value.trim())),
                ACCOUNT_KEY => self.accounts = Self::parse_account_links(value.trim()),
                LAYOUT_KEY => {
                    let layout = NotesStyle::from_setting(value.trim());
                    if self.layout_setting != Some(layout) {
                        self.layout_setting = Some(layout);
                        self.style = layout;
                    }
                }
                // 其他設定（舊版的帳號設定、番茄鐘設定等）：卡面忽略
                _ => {}
            }
        }
        // 沒有待辦內容時保留既有的本機項目
        if let Some(lines) = split.notes {
            self.items = Self::parse_note_lines(&lines);
        }
        self.rebuild_cloud();
    }

    /// 解析帳號連結狀態線路（`todo_account_state`）。
    fn parse_account_links(wire: &str) -> AccountLinks {
        let mut links = AccountLinks::default();
        for field in wire.split(';') {
            if let Some(rest) = field.strip_prefix("at=") {
                links.message_at = rest.trim().parse().unwrap_or(0);
                continue;
            }
            if let Some(rest) = field.strip_prefix("msg=") {
                let text = rest.trim();
                if !text.is_empty() {
                    links.message = Some(text.to_string());
                }
                continue;
            }
            let (target, value) = if let Some(v) = field.strip_prefix("g=") {
                (&mut links.google, v)
            } else if let Some(v) = field.strip_prefix("m=") {
                (&mut links.microsoft, v)
            } else if let Some(v) = field.strip_prefix("a=") {
                (&mut links.apple, v)
            } else {
                continue;
            };
            *target = match value.trim() {
                "connected" => AccountLink::Connected,
                "pending" => AccountLink::Pending,
                "error" => AccountLink::Error,
                _ => AccountLink::None,
            };
        }
        links
    }

    /// 解析項目資料線路（`todo_state`）：同步狀態、訊息與雲端待辦項目。
    fn parse_cloud_state(wire: &str) -> CloudSync {
        let mut cloud = CloudSync::default();
        for field in wire.split(';') {
            if let Some(rest) = field.strip_prefix("st=") {
                cloud.status = match rest.trim() {
                    "ok" => SyncStatus::Ok,
                    "partial" => SyncStatus::Partial,
                    "err" => SyncStatus::Err,
                    _ => SyncStatus::None,
                };
            } else if let Some(rest) = field.strip_prefix("msg=") {
                let text = rest.trim();
                if !text.is_empty() {
                    cloud.message = Some(text.to_string());
                }
            } else if let Some(rest) = field.strip_prefix("t=") {
                if let Some(task) = Self::parse_cloud_task(rest) {
                    cloud.tasks.push(task);
                }
            } else if let Some(rest) = field.strip_prefix("l=") {
                if let Some((task, title)) = find_task(&mut cloud.tasks, rest) {
                    task.title = unescape(title);
                }
            } else if let Some(rest) = field.strip_prefix("r=") {
                if let Some((task, _)) = find_task(&mut cloud.tasks, rest) {
                    task.repeats = true;
                }
            }
        }
        cloud
    }

    /// 解析單一 `t=<src>~<handle>~<done>~<title>[~<到期日>]` 雲端待辦項目。
    fn parse_cloud_task(entry: &str) -> Option<CloudTask> {
        let mut parts = entry.splitn(5, '~');
        let src = parts
            .next()?
            .chars()
            .next()
            .and_then(TodoSource::from_wire_char)?;
        let handle = parts.next()?;
        if handle.is_empty() {
            return None;
        }
        let done = match parts.next()?.trim() {
            "1" => true,
            "0" => false,
            _ => return None,
        };
        Some(CloudTask {
            src,
            handle: handle.to_string(),
            done,
            title: parts.next().unwrap_or("").trim().to_string(),
            due: parts.next().and_then(|day| parse_day(day.trim())),
            repeats: false,
        })
    }

    /// 以 KV 保存的內容取代本機項目；空字串代表使用者已清空清單。
    pub fn restore_items(&mut self, saved: &str) {
        let lines: Vec<&str> = saved.lines().map(str::trim).collect();
        self.items = Self::parse_note_lines(&lines);
    }

    /// 是否該要求雲端同步：已連結帳號（上次失敗的也再試），且距離上次要求至少 [`SYNC_INTERVAL_MS`]。
    fn sync_due(&mut self, now_ms: u64) -> bool {
        let due = self.accounts.any_linked()
            && self
                .last_sync_ms
                .is_none_or(|last| now_ms.saturating_sub(last) >= SYNC_INTERVAL_MS);
        if due {
            self.last_sync_ms = Some(now_ms);
        }
        due
    }

    fn persist(&self) {
        let payload = self.serialize_items();
        let _ = host_kv_set(NOTES_KV_KEY, &payload);
        let _ = host_open_uri(&format!("deskkit-action://notes/save\n{payload}"));
    }

    /// 圓形勾選鈕。
    fn check_key(idx: usize, item: &TodoItem) -> UiNode {
        UiNode::Button {
            action_id: format!("toggle:{idx}"),
            label: String::new(),
            icon: Some(if item.done { "check" } else { "circle" }.to_string()),
        }
    }

    /// 單列待辦：圓形勾選圖示鈕 + 純文字（已完成項目以次要色呈現）。
    ///
    /// 到期日寫在右側；`short` 為窄欄。點文字開啟編輯畫面；iCloud 項目在那裡只能查看。
    fn item_row(&self, idx: usize, item: &TodoItem, size: f32, short: bool) -> UiNode {
        let text = UiNode::Text {
            content: shown_text(&item.text).into(),
            size,
            weight: if item.done { 400 } else { 500 },
            color: if item.done {
                SemanticColor::Secondary
            } else {
                SemanticColor::Primary
            },
            tabular_nums: false,
            ellipsis: true,
        };
        let mut cells = vec![text.with_flex_share(1.0)];
        cells.extend(
            item.tags(self.clock.today(), short)
                .into_iter()
                .map(due_node),
        );
        row(
            CHECK_GAP,
            vec![
                Self::check_key(idx, item),
                // 文字取用勾選圈以外的寬度，過長時由排版引擎省略，不擠壓勾選圈
                Self::opens("open", idx, item, row(6.0, cells)).with_flex_share(1.0),
            ],
        )
    }

    /// 點文字開啟編輯畫面（`open`）或直接修改文字（`rename`）；不能修改文字的項目沒有後者。
    fn opens(verb: &str, idx: usize, item: &TodoItem, node: UiNode) -> UiNode {
        if verb == "rename" && !item.text_editable() {
            return node;
        }
        node.clickable(format!("{verb}:{idx}"))
    }

    /// 將前 `cap` 個項目轉為一欄的列節點；總數寫在標題或摘要裡，放不下的不另外占一列。
    fn column_rows(
        &self,
        entries: &[Entry<'_>],
        cap: usize,
        size: f32,
        short: bool,
    ) -> Vec<UiNode> {
        entries
            .iter()
            .take(cap)
            .map(|(idx, item)| self.item_row(*idx, item, size, short))
            .collect()
    }

    /// 高兩格的卡片可放的列數：雲端訊息或更新結果佔去一列。
    fn short_rows(&self, size: WidgetSize) -> usize {
        if self.cloud_message().is_some() || self.small_refresh_note(size).is_some() {
            SHORT_ROWS - 1
        } else {
            SHORT_ROWS
        }
    }

    /// 待完成數的大數字與說明（「焦點」樣式）。
    fn summary(pending_count: usize, size: f32) -> [UiNode; 2] {
        [
            UiNode::Text {
                content: pending_count.to_string(),
                size,
                weight: 500,
                color: SemanticColor::Accent,
                tabular_nums: true,
                ellipsis: false,
            },
            UiNode::Text {
                content: "項待辦".to_string(),
                size: 13.0,
                weight: 500,
                color: SemanticColor::Secondary,
                tabular_nums: false,
                ellipsis: true,
            },
        ]
    }

    /// 沒有未完成的項目：勾勾圖示與一行說明，於剩餘空間垂直置中。
    fn finished_hint() -> UiNode {
        column(
            8.0,
            vec![
                UiNode::Spacer,
                centered(UiNode::Image {
                    asset_id: "icon:check:success@40".to_string(),
                    corner_radius: 20.0,
                }),
                centered(UiNode::Text {
                    content: "全部完成".to_string(),
                    size: 15.0,
                    weight: 500,
                    color: SemanticColor::Secondary,
                    tabular_nums: false,
                    ellipsis: true,
                }),
                UiNode::Spacer,
            ],
        )
        .with_flex_share(1.0)
    }

    /// 清單裡一項都沒有。
    fn empty_list(size: WidgetSize) -> UiNode {
        empty_state(size, "checklist", "還沒有待辦", Some("按＋新增"), None)
    }

    /// 仍在顯示期限內的帳號狀態訊息（期限與行事曆小工具相同）。
    fn fresh_account_message(&self) -> Option<&str> {
        let text = self.accounts.message.as_deref()?;
        if text.is_empty() {
            return None;
        }
        let now = i64::try_from(self.last_timestamp_ms / 1_000).unwrap_or(0);
        let floor = now.saturating_sub(ACCOUNT_MESSAGE_TTL_SECS);
        (self.accounts.message_at >= floor).then_some(text)
    }

    /// 需要使用者知道的雲端訊息：同步結果、帳號狀態或同步失敗。
    fn cloud_message(&self) -> Option<&str> {
        match self.refused {
            Some((_, Refusal::Full)) => return Some(FULL_NOTICE),
            Some((_, Refusal::TooLong)) => return Some(LONG_NOTICE),
            None => {}
        }
        self.cloud
            .message
            .as_deref()
            .filter(|m| !m.is_empty())
            .or_else(|| self.fresh_account_message())
            .or_else(|| {
                (self.cloud.status == SyncStatus::Err && !self.accounts.any_connected())
                    .then_some("雲端同步失敗")
            })
    }

    /// 「立即更新」進行中與沒有成功時的短句。
    fn refresh_note(&self) -> Option<&'static str> {
        self.refresh.note().filter(|_| self.accounts.any_linked())
    }

    /// 2×2 的標題列只放得下按鈕：進行中由轉動的圖示表示，沒有更新時才另外寫一行。
    fn small_refresh_note(&self, size: WidgetSize) -> Option<&'static str> {
        self.refresh_note()
            .filter(|_| size == WidgetSize::Small2x2 && !self.refresh.is_updating())
    }

    /// 卡片下一次自己會改變的時間（刪除鍵恢復、更新結果收起）。
    #[must_use]
    pub fn next_change(&self) -> Option<u64> {
        [self.next_edit_change(), self.refresh.next_wakeup()]
            .into_iter()
            .flatten()
            .min()
    }

    /// 使用者按了「立即更新」：更新中或太快再按時不送出，只說明。
    fn press_refresh(&mut self) {
        let send = self.refresh.request();
        self.wake_for_refresh();
        if send {
            // 這一次就是這一分鐘的同步：下一次喚醒不再要求
            self.last_sync_ms = Some(self.last_timestamp_ms);
            let _ = host_open_uri("deskkit-action://todo/sync?now");
        }
    }

    /// 更新的結果說明只停留幾秒：到時醒來收起。
    fn wake_for_refresh(&self) {
        if let Some(at) = self.refresh.next_wakeup() {
            let _ = host_request_wakeup(at);
        }
    }

    /// 大尺寸的雲端狀態：有訊息時顯示訊息，否則列出已連結的帳號。
    fn cloud_status(&self) -> Option<String> {
        if let Some(message) = self.cloud_message() {
            return Some(message.to_string());
        }
        let connected = [
            (self.accounts.google, TodoSource::Google),
            (self.accounts.microsoft, TodoSource::Microsoft),
            (self.accounts.apple, TodoSource::Apple),
        ]
        .into_iter()
        .filter(|(link, _)| *link == AccountLink::Connected)
        .map(|(_, src)| src.label())
        .collect::<Vec<_>>();
        (!connected.is_empty()).then(|| connected.join("、"))
    }

    /// 較窄的雲端狀態：寫不下 `most` 個以上的帳號名稱，改寫帳號數。
    fn column_cloud_status(&self, most: usize) -> Option<String> {
        let links = [
            self.accounts.google,
            self.accounts.microsoft,
            self.accounts.apple,
        ];
        let connected = links.iter().filter(|l| **l == AccountLink::Connected);
        match connected.count() {
            count if count >= most && self.cloud_message().is_none() => {
                Some(format!("{count} 個帳號"))
            }
            _ => self.cloud_status(),
        }
    }

    /// 1×2 與 2×1 的雲端異常短句：完整說明寫在較大的尺寸。
    fn slim_alert(&self) -> Option<&'static str> {
        let accounts = &self.accounts;
        if let Some((_, reason)) = self.refused {
            Some(match reason {
                Refusal::Full => "清單已滿",
                Refusal::TooLong => "文字太長",
            })
        } else if matches!(self.cloud.status, SyncStatus::Err | SyncStatus::Partial) {
            Some("同步失敗")
        } else if [accounts.google, accounts.microsoft, accounts.apple]
            .contains(&AccountLink::Error)
        {
            Some("連結失敗")
        } else {
            None
        }
    }

    /// 標題列：標題、`note`（雲端狀態）、`progress`（完成進度）、更新按鈕與「+」圓鍵垂直置中，左右各縮排 [`HEADER_LIFT`]，兩端落在卡片內距線上。
    fn header(&self, title: &str, note: Option<String>, progress: Option<UiNode>) -> UiNode {
        let refreshable = self.accounts.any_linked();
        let mut children = vec![inset(HEADER_LIFT), card_title(title)];
        // 太長的說明只能用剩下的寬度，不擠壓標題
        let long = note.as_deref().is_some_and(|note| {
            due_width(note) > HEADER_NOTE_WIDTH - if refreshable { REFRESH_SPACE } else { 0.0 }
        });
        if !long {
            children.push(UiNode::Spacer);
        }
        if let Some(note) = note {
            children.push(inset(12.0));
            let note = UiNode::caption(note, FONT_SECONDARY_MIN_DIP, false);
            children.push(if long {
                note.with_flex_share(1.0)
            } else {
                note
            });
            children.push(inset(10.0));
        }
        if let Some(progress) = progress {
            children.extend([inset(6.0), progress, inset(8.0)]);
        }
        if refreshable {
            children.extend([self.refresh.button(), inset(REFRESH_GAP)]);
        }
        children.push(
            UiNode::Button {
                action_id: ADD_ACTION.to_string(),
                label: String::new(),
                icon: Some("plus".to_string()),
            }
            .with_width(ADD_KEY_DIP),
        );
        children.push(inset(HEADER_LIFT));
        row(0.0, children)
    }

    /// 待完成的數量與說明排成一行（「焦點」樣式的 2×2 與 4×4）。
    fn summary_line(pending_count: usize, size: f32) -> UiNode {
        let mut children: Vec<UiNode> = Self::summary(pending_count, size).into();
        children.push(UiNode::Spacer);
        row(6.0, children)
    }

    /// 4×2 左右等寬兩欄，數量盡量相等（奇數時左欄多一項）；放不下的只計入標題的數量。
    fn two_columns(&self, entries: &[Entry<'_>]) -> UiNode {
        let size = WidgetSize::Medium4x2;
        let split = entries.len().div_ceil(2).min(self.short_rows(size));
        let (left, right) = entries.split_at(split);
        let list = |side| {
            self.short_list(size, side, COMPACT_TEXT_SIZE, true)
                .with_flex_share(1.0)
        };
        row(16.0, vec![list(left), list(right)]).with_flex_share(1.0)
    }

    /// 記下或取消今天的一次完成；還不知道現在時間時不記，前幾天完成的項目改回未完成也不影響今天。
    fn record_done(&mut self, key: &str, done: bool) {
        let Some(today) = self.clock.today() else {
            return;
        };
        let entry = (today, fingerprint(key));
        if done {
            self.counted.push(entry);
            self.log.add(today, 0);
            // 紀錄已經不留的日子不必再記
            let log = &self.log;
            self.counted.retain(|(day, _)| log.on(*day).count > 0);
            let extra = self.counted.len().saturating_sub(MAX_COUNTED);
            self.counted.drain(..extra);
        } else if let Some(at) = self.counted.iter().position(|seen| *seen == entry) {
            self.counted.remove(at);
            self.log.undo(today);
        } else {
            // 前幾天完成的：那天的紀錄照舊，之後與這一項無關
            let _ = self.take_counted(key);
            self.save_counted();
            return;
        }
        let _ = host_kv_set(LOG_KV_KEY, &self.log.to_wire());
        self.save_counted();
    }

    /// 取出 `key` 最近一次完成的日期；不知道時為 `None`。
    fn take_counted(&mut self, key: &str) -> Option<i64> {
        let hash = fingerprint(key);
        let (at, _) = self
            .counted
            .iter()
            .enumerate()
            .filter(|(_, (_, seen))| *seen == hash)
            .max_by_key(|(_, (day, _))| *day)?;
        Some(self.counted.remove(at).0)
    }

    /// 刪除了一個項目：已完成的從它完成的那一天扣掉。
    ///
    /// 不知道是哪一天的（舊版沒有記下，或加入時就已完成）不猜，紀錄不變。
    fn forget_completion(&mut self, removed: &TodoItem) {
        if !removed.done {
            return;
        }
        if let Some(day) = self.take_counted(&removed.key()) {
            self.log.undo(day);
            let _ = host_kv_set(LOG_KV_KEY, &self.log.to_wire());
            self.save_counted();
        }
    }

    fn save_counted(&self) {
        let _ = host_kv_set(COUNTED_KV_KEY, &self.counted_wire());
    }

    /// 記過完成的項目：`v1;<天>:<雜湊>;…`。
    fn counted_wire(&self) -> String {
        self.counted
            .iter()
            .fold("v1".to_string(), |mut out, (day, hash)| {
                let _ = write!(out, ";{day}:{hash:x}");
                out
            })
    }

    /// 讀回記過完成的項目：重新啟動後改回未完成再勾選，不會重複計算。
    fn restore_counted(&mut self, raw: &str) {
        self.counted = raw
            .strip_prefix("v1;")
            .into_iter()
            .flat_map(|rest| rest.split(';'))
            .filter_map(|entry| {
                let (day, hash) = entry.split_once(':')?;
                Some((day.parse().ok()?, u64::from_str_radix(hash, 16).ok()?))
            })
            .collect();
    }

    /// 雲端項目在別的地方完成或改回未完成：比較同步前後同一個項目的狀態。
    fn cloud_changes(
        before: &[CloudTask],
        items: &[TodoItem],
        after: &[CloudTask],
    ) -> Vec<(String, bool)> {
        let known = |task: &CloudTask| {
            // 卡片上剛勾選的狀態優先：同步回來的結果相同時不重複計算
            let on_card = items.iter().find(|it| {
                it.cloud
                    .as_ref()
                    .is_some_and(|(src, handle)| *src == task.src && *handle == task.handle)
            });
            let synced = before
                .iter()
                .find(|old| old.src == task.src && old.handle == task.handle);
            on_card.map(|it| it.done).or(synced.map(|old| old.done))
        };
        after
            .iter()
            .filter(|task| known(task).is_some_and(|was| was != task.done))
            .map(|task| (cloud_key(task.src, &task.handle), task.done))
            .collect()
    }

    /// 清單再多 `extra` 個位元組是否還存得下。
    fn fits_with(&self, extra: usize) -> bool {
        self.serialize_items().len() + extra <= MAX_LIST_BYTES
    }

    /// 是否還能新增一項；上限只計本機項目，雲端待辦不佔名額。
    fn has_room_for(&self, text: &str) -> bool {
        self.has_room_for_bytes(text.len())
    }

    fn has_room_for_bytes(&self, len: usize) -> bool {
        let local = self.items.iter().filter(|it| it.cloud.is_none()).count();
        local < MAX_LOCAL_ITEMS && self.fits_with("\n[ ] ".len() + len)
    }

    /// 目前項目總數。
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// 是否無任何便條項目。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

impl Widget for TodoMode {
    fn id(&self) -> &'static str {
        PACKAGE_ID
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        // 先還原 KV，設定裡有筆記行時再以設定為準
        if let Some(saved) = host_kv_get(NOTES_KV_KEY) {
            self.restore_items(&saved);
        }
        if let Some(saved) = host_kv_get(LOG_KV_KEY) {
            self.log = DayLog::from_wire(&saved);
        }
        if let Some(saved) = host_kv_get(COUNTED_KV_KEY) {
            self.restore_counted(&saved);
        }
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        if config.trim().is_empty() {
            self.items.clear();
            self.accounts = AccountLinks::default();
            self.cloud = CloudSync::default();
            self.cloud_wire.clear();
            self.edits.clear();
        } else {
            self.apply_config(config);
        }
        self.wake_for_refresh();
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        let had_message = self.fresh_account_message().is_some() || self.refused.is_some();
        self.last_timestamp_ms = timestamp_ms;
        let new_day = self.clock.tick(timestamp_ms);
        let settled = self.settle_edit(timestamp_ms);
        let refreshed = self.refresh.observe(timestamp_ms);
        if self.sync_due(timestamp_ms) {
            let _ = host_open_uri("deskkit-action://todo/sync");
        }
        self.refused = self
            .refused
            .filter(|(at, _)| timestamp_ms.saturating_sub(*at) < FULL_NOTICE_MS);
        // 訊息到期時重繪一次，換回一般的同步狀態
        new_day
            || settled
            || refreshed
            || had_message != (self.fresh_account_message().is_some() || self.refused.is_some())
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        self.on_action_with_payload(action_id, None)
    }

    fn on_action_with_payload(&mut self, action_id: &str, payload: Option<&str>) -> bool {
        if action_id == ADD_ACTION {
            let _ = host_open_uri("deskkit-action://notes/add");
            return false;
        }
        if let Some(changed) = self.edit_action(action_id, payload) {
            return changed;
        }
        if let Some(changed) = self.cloud_choice(action_id) {
            return changed;
        }
        if action_id == "sync_todo" {
            self.press_refresh();
            return true;
        }
        // 帳號管理動作：轉交宿主處理（見 `deskkit-connect` 的 todo 模組）
        let host_action = match action_id {
            "connect_google" => Some("todo/connect?google"),
            "disconnect_google" => Some("todo/disconnect?google"),
            "connect_microsoft" => Some("todo/connect?microsoft"),
            "disconnect_microsoft" => Some("todo/disconnect?microsoft"),
            "disconnect_apple" => Some("todo/disconnect?apple"),
            _ => None,
        };
        if let Some(path) = host_action {
            let _ = host_open_uri(&format!("deskkit-action://{path}"));
            return true;
        }
        if action_id == "add_item" || action_id == "add_note" {
            // 待辦以一行一項保存，貼上的多行文字合成一行
            let text = payload.map(|raw| raw.lines().map(str::trim).collect::<Vec<_>>().join(" "));
            if let Some(text) = text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                // 太長或滿了就拒絕新的一項並在卡片上說明，不截短內容，也不擠掉既有的項目
                let refusal = if text.chars().nth(MAX_ITEM_CHARS).is_some() {
                    Some(Refusal::TooLong)
                } else {
                    (!self.has_room_for(text)).then_some(Refusal::Full)
                };
                self.refused = refusal.map(|reason| (self.last_timestamp_ms, reason));
                if refusal.is_some() {
                    return true;
                }
                self.items.insert(
                    0,
                    TodoItem {
                        done: false,
                        text: text.to_string(),
                        due: None,
                        cloud: None,
                        stage: None,
                        repeats: false,
                    },
                );
                self.persist();
                return true;
            }
            return false;
        }
        if action_id == "cycle_style" {
            self.style = match self.style {
                NotesStyle::Checklist => NotesStyle::CompactGrid,
                NotesStyle::CompactGrid => NotesStyle::FocusTop,
                NotesStyle::FocusTop => NotesStyle::Checklist,
            };
            return true;
        }
        if action_id == "clear_done" {
            return self.clear_done();
        }
        if let Some(idx_str) = action_id.strip_prefix("toggle:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                if let Some(item) = self.items.get_mut(idx) {
                    item.done = !item.done;
                    let done = item.done;
                    let key = item.key();
                    let target = item
                        .cloud
                        .as_ref()
                        .map(|(src, handle)| (src.wire_char(), handle.clone()));
                    if let Some((c, handle)) = target {
                        // 雲端項目：本地樂觀翻轉，並把完成狀態回寫到帳號
                        let mark = if done { '1' } else { '0' };
                        self.mark_done(&handle, done);
                        let _ = host_open_uri(&format!(
                            "deskkit-action://todo/set_done?{c}~{handle}~{mark}"
                        ));
                    } else {
                        // 本機項目：持久化到宿主 KV
                        self.persist();
                    }
                    self.record_done(&key, done);
                    return true;
                }
            }
        }
        false
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        flatten(&self.on_render(ctx))
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        // 未完成在前、已完成在後（保留原始索引供勾選動作使用）
        let mut pending: Vec<Entry<'_>> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| !it.done)
            .collect();
        edit::urgent_first(&mut pending, self.clock.today());
        let done: Vec<Entry<'_>> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.done)
            .collect();
        let ordered: Vec<Entry<'_>> = if self.style == NotesStyle::FocusTop {
            pending.clone()
        } else {
            pending.iter().chain(done.iter()).copied().collect()
        };

        if ctx.size.is_slim() {
            return self
                .slim_decision(ctx.size == WidgetSize::Narrow1x2)
                .unwrap_or_else(|| self.render_slim(ctx.size, &pending));
        }

        let editing = self.editing_index();
        if let Some((idx, item)) = editing.and_then(|idx| Some((idx, self.items.get(idx)?))) {
            let body = self.edit_body(ctx.size, (idx, item), &pending, &done);
            let wide = !matches!(ctx.size, WidgetSize::Small2x2 | WidgetSize::Tall2x4);
            return self.edit_card(item, wide, body);
        }

        if matches!(
            ctx.size,
            WidgetSize::Tall2x4 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4
        ) {
            return self.render_tall(ctx.size, &pending, &done);
        }

        // 根直欄內距比卡片內距少 `HEADER_LIFT`；清單主體再包一層同量內距補回。
        // 高兩格的卡片把空間留給待辦，只在有訊息時才佔用一行
        let small_note = self.small_refresh_note(ctx.size);
        let line = |text: &str| UiNode::caption(text, FONT_SECONDARY_MIN_DIP, false);
        let list = self.body(ctx.size, &ordered, pending.len());
        let body = match (self.cloud_message(), small_note) {
            (Some(text), note) => vec![line(note.unwrap_or(text)), list],
            // 寫在最下面：上面的項目與勾選圈不移動
            (None, Some(note)) => vec![list.with_flex_share(1.0), line(note)],
            (None, None) => vec![list],
        };
        let header_note = (ctx.size == WidgetSize::Medium4x2)
            .then(|| self.refresh_note().map(str::to_string))
            .flatten();
        // 4×2 只列得出三項，完成了多少要另外寫；有訊息時讓出位置
        let progress = (ctx.size == WidgetSize::Medium4x2 && header_note.is_none())
            .then(|| self.header_progress(ctx.size))
            .flatten();
        // 清單的標題就是待完成的數量，三列都留給項目；「焦點」的數量寫在內容裡
        let title = match (self.style, pending.len()) {
            _ if self.items.is_empty() => TITLE.to_string(),
            (NotesStyle::FocusTop, _) => TITLE.to_string(),
            (_, 0) => "全部完成".to_string(),
            (_, count) => format!("{count} 項待辦"),
        };
        UiNode::VStack {
            gap: 2.0,
            padding: ROOT_PADDING,
            children: vec![
                self.header(&title, header_note, progress),
                UiNode::VStack {
                    gap: SHORT_ROW_GAP,
                    padding: HEADER_LIFT,
                    children: body,
                }
                .with_flex_share(1.0),
            ],
        }
    }
}

impl TodoMode {
    /// 依尺寸與樣式排出清單主體（`ordered` 為依樣式排序、篩選後要列出的項目）。
    fn body(&self, size: WidgetSize, ordered: &[Entry<'_>], pending_count: usize) -> UiNode {
        if self.items.is_empty() {
            return Self::empty_list(size);
        }
        if ordered.is_empty() {
            return Self::finished_hint();
        }
        match (self.style, size) {
            (NotesStyle::FocusTop, _) => self.focus_body(size, ordered, pending_count),
            // 兩格寬的卡片放不下兩欄，與清單相同
            (NotesStyle::CompactGrid, WidgetSize::Medium4x2) => self.two_columns(ordered),
            _ => self.short_list(
                size,
                ordered,
                COMPACT_TEXT_SIZE,
                size == WidgetSize::Small2x2,
            ),
        }
    }

    /// 1×2 與 2×1：待完成的數量，加上可以直接勾選的下一項；沒有未完成的項目時可以新增。
    fn render_slim(&self, size: WidgetSize, pending: &[Entry<'_>]) -> UiNode {
        let narrow = size == WidgetSize::Narrow1x2;
        let children = match pending.first() {
            None => self.slim_rest(narrow),
            Some((idx, item)) if narrow => self.narrow_next(*idx, item, pending.len()),
            Some((idx, item)) => self.short_next(*idx, item, pending.len()),
        };
        // 2×1 的「清單」是上下兩列，其餘依卡片的方向排列
        let stacked = narrow || (!pending.is_empty() && self.style != NotesStyle::FocusTop);
        if stacked {
            UiNode::VStack {
                gap: if narrow { 0.0 } else { 2.0 },
                padding: CARD_PADDING_SLIM_DIP,
                children,
            }
        } else {
            UiNode::HStack {
                gap: CHECK_GAP,
                padding: CARD_PADDING_SLIM_DIP,
                children,
            }
        }
    }

    /// 1×2 與 2×1 沒有未完成的項目：圖示、一行說明與「+」鈕。
    fn slim_rest(&self, narrow: bool) -> Vec<UiNode> {
        let (icon, text) = if self.items.is_empty() {
            ("icon:checklist:secondary:plain@28", "沒有待辦")
        } else {
            ("icon:check:success@36", "全部完成")
        };
        let icon = UiNode::Image {
            asset_id: icon.to_string(),
            corner_radius: if self.items.is_empty() { 0.0 } else { 18.0 },
        };
        let add = UiNode::Button {
            action_id: ADD_ACTION.to_string(),
            label: String::new(),
            icon: Some("plus".to_string()),
        }
        .with_width(ADD_KEY_DIP);
        let line = |content: &str, color| UiNode::Text {
            content: content.to_string(),
            size: if narrow {
                FONT_SECONDARY_MIN_DIP
            } else {
                COMPACT_TEXT_SIZE
            },
            weight: 500,
            color,
            tabular_nums: false,
            ellipsis: true,
        };
        let mut lines = vec![line(text, SemanticColor::Secondary)];
        lines.extend(
            self.slim_alert()
                .map(|alert| line(alert, SemanticColor::Warning)),
        );
        if narrow {
            let mut children = vec![UiNode::Spacer, centered(icon), inset_height(8.0)];
            children.extend(lines.into_iter().map(centered));
            children.extend([UiNode::Spacer, centered(add)]);
            children
        } else {
            vec![icon, column(1.0, lines).with_flex_share(1.0), add]
        }
    }

    /// 完成進度的小圓環：弧與中央的「1/3」都是已完成的比例，下面寫明「已完成」
    /// （1×2 與 2×1 的「焦點」）。
    fn done_ring(&self, diameter: f32) -> UiNode {
        const STROKE: f32 = 4.0;
        let ring = self.progress_ring(diameter, STROKE, 14.0);
        let caption = centered_text(
            "已完成",
            SLIM_NOTE_SIZE,
            500,
            SemanticColor::Secondary,
            false,
        );
        column(0.0, vec![centered(ring), caption])
    }

    /// 已完成比例的圓環，中央為「已完成/全部」；寫不下時改為百分比。
    fn progress_ring(&self, diameter: f32, stroke: f32, size: f32) -> UiNode {
        const SMALLEST: f32 = 11.5;
        let ratio = self.done_ratio();
        let inner = diameter - 2.0 * stroke - 3.0;
        let fit = |text: &str| {
            let ems: f32 = text
                .chars()
                .map(|c| if c == '/' { 0.4 } else { 0.58 })
                .sum();
            (inner / ems).min(size)
        };
        let mut text = format!("{}/{}", self.done_count(), self.items.len());
        if fit(&text) < SMALLEST {
            text = format!("{:.0}%", ratio * 100.0);
        }
        let size = fit(&text).max(SMALLEST);
        let ring = UiNode::RingGauge {
            label: String::new(),
            ratio,
            value_text: text,
            color: SemanticColor::Accent,
        }
        .with_value_font_size(size)
        .with_stroke_width(stroke)
        .with_width(diameter);
        // 圓環會跟著剩下的高度伸展，直欄不會
        column(0.0, vec![ring]).with_width(diameter)
    }

    /// 1×2 與 2×1 自己占一行的標示：不和標題搶寬度，逾期寫得出幾天。
    fn own_line_due(&self, item: &TodoItem) -> Option<(String, SemanticColor)> {
        let today = self.clock.today();
        let (text, color) = item.tags(today, true).into_iter().next()?;
        let late = today.zip(item.due).map_or(0, |(today, due)| today - due);
        if color == SemanticColor::Danger && late > 0 {
            return Some((format!("逾 {late} 天"), color));
        }
        Some((text, color))
    }

    /// 1×2：上為待完成的數量（「焦點」為圓環），中間為下一項，最下面為勾選圈。
    fn narrow_next(&self, idx: usize, item: &TodoItem, pending_count: usize) -> Vec<UiNode> {
        let caption =
            |text: &str, color| centered_text(text, FONT_SECONDARY_MIN_DIP, 500, color, false);
        let alert = self
            .slim_alert()
            .map(|text| caption(text, SemanticColor::Warning));
        let focus = self.style == NotesStyle::FocusTop;
        let due = self.own_line_due(item);
        let mut lines = wrap_two(&item.text, COMPACT_TEXT_SIZE, NARROW_WIDTH);
        // 到期日占去第二行
        if due.is_some() {
            lines = vec![shown_text(&item.text).into()];
        }
        let mut children = if focus {
            vec![self.done_ring(44.0)]
        } else {
            vec![centered_text(
                pending_count.to_string(),
                28.0,
                600,
                SemanticColor::Primary,
                false,
            )]
        };
        if focus {
            children.push(UiNode::Spacer);
            children.extend(alert);
        } else {
            children.push(alert.unwrap_or_else(|| caption("項待辦", SemanticColor::Secondary)));
            children.extend([UiNode::Spacer, UiNode::divider(), UiNode::Spacer]);
        }
        let mut next: Vec<UiNode> = lines
            .into_iter()
            .map(|line| centered_text(line, COMPACT_TEXT_SIZE, 500, SemanticColor::Primary, true))
            .collect();
        next.extend(due.as_ref().map(due_centered));
        children.push(Self::opens("rename", idx, item, column(0.0, next)));
        children.push(UiNode::Spacer);
        children.push(centered(Self::check_key(idx, item).with_size_hint(24.0)));
        children
    }

    /// 2×1：「焦點」為圓環、下一項與勾選圈；其他樣式為數量一列、下一項一列。
    fn short_next(&self, idx: usize, item: &TodoItem, pending_count: usize) -> Vec<UiNode> {
        let alert = self.slim_alert();
        let text = |content: String, size: f32, weight: u16, color| UiNode::Text {
            content,
            size,
            weight,
            color,
            tabular_nums: true,
            ellipsis: true,
        };
        if self.style == NotesStyle::FocusTop {
            let due = self.own_line_due(item);
            // 到期日或異常占去第二行；還剩幾項由圓環的「1/3」就看得出來
            let mut lines = if due.is_some() || alert.is_some() {
                vec![shown_text(&item.text).into()]
            } else {
                wrap_two(&item.text, COMPACT_TEXT_SIZE, SHORT_TEXT_WIDTH)
            }
            .into_iter()
            .map(|line| text(line, COMPACT_TEXT_SIZE, 500, SemanticColor::Primary))
            .collect::<Vec<_>>();
            lines.extend(due.map(due_node));
            lines.extend(alert.map(|alert| {
                text(
                    alert.to_string(),
                    SLIM_NOTE_SIZE,
                    500,
                    SemanticColor::Warning,
                )
            }));
            let lines = Self::opens("rename", idx, item, column(0.0, lines));
            return vec![
                self.done_ring(36.0).with_width(SHORT_RING),
                lines.with_flex_share(1.0),
                Self::check_key(idx, item),
            ];
        }
        let (label, color) = alert.map_or(("項待辦", SemanticColor::Secondary), |alert| {
            (alert, SemanticColor::Warning)
        });
        vec![
            row(
                4.0,
                vec![
                    text(pending_count.to_string(), 15.0, 600, SemanticColor::Primary),
                    text(label.to_string(), FONT_SECONDARY_MIN_DIP, 500, color),
                    UiNode::Spacer,
                ],
            ),
            self.slim_row(idx, item),
        ]
    }

    /// 2×1 的下一項；點文字直接修改。
    fn slim_row(&self, idx: usize, item: &TodoItem) -> UiNode {
        let mut cells = vec![
            UiNode::Text {
                content: shown_text(&item.text).into(),
                size: COMPACT_TEXT_SIZE,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: false,
                ellipsis: true,
            }
            .with_flex_share(1.0),
        ];
        cells.extend(
            item.tags(self.clock.today(), true)
                .into_iter()
                .map(due_node),
        );
        row(
            CHECK_GAP,
            vec![
                Self::check_key(idx, item),
                Self::opens("rename", idx, item, row(6.0, cells)).with_flex_share(1.0),
            ],
        )
    }

    /// 高兩格的卡片的一欄清單。
    fn short_list(
        &self,
        size: WidgetSize,
        entries: &[Entry<'_>],
        text_size: f32,
        short: bool,
    ) -> UiNode {
        column(
            SHORT_ROW_GAP,
            self.column_rows(entries, self.short_rows(size), text_size, short),
        )
    }

    /// 高兩格的「焦點」：待完成的數量，加上字級較大的未完成項目。
    fn focus_body(&self, size: WidgetSize, ordered: &[Entry<'_>], pending_count: usize) -> UiNode {
        let [small, medium] = FOCUS_COUNT_SIZES;
        if size == WidgetSize::Medium4x2 {
            return row(
                16.0,
                vec![
                    column(0.0, Self::summary(pending_count, medium).into())
                        .with_width(MEDIUM_SUMMARY_WIDTH),
                    self.short_list(size, ordered, ROOMY_TEXT_SIZE, false)
                        .with_flex_share(1.0),
                ],
            );
        }
        let rows = self.short_rows(size) - 1;
        let mut children = vec![Self::summary_line(pending_count, small)];
        children.extend(self.column_rows(ordered, rows, ROOMY_TEXT_SIZE, true));
        column(SHORT_ROW_GAP, children)
    }
}

/// 雲端項目的識別字串：帳號與項目代號。
fn cloud_key(src: TodoSource, handle: &str) -> String {
    format!("{}~{handle}", src.wire_char())
}

/// 識別字串的雜湊（FNV-1a）：長標題不必整段存進 KV。
fn fingerprint(key: &str) -> u64 {
    key.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

impl TodoItem {
    /// 同一個項目的識別字串：雲端項目為帳號與代號，本機項目為內容。
    fn key(&self) -> String {
        self.cloud.as_ref().map_or_else(
            || self.text.clone(),
            |(src, handle)| cloud_key(*src, handle),
        )
    }
}

/// 固定寬度的留白。
fn inset(width_dip: f32) -> UiNode {
    column(0.0, Vec::new()).with_width(width_dip)
}

/// 固定高度的留白。
fn inset_height(height_dip: f32) -> UiNode {
    UiNode::VStack {
        gap: 0.0,
        padding: height_dip / 2.0,
        children: Vec::new(),
    }
}

#[cfg(test)]
mod tests;
