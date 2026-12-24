//! 待辦模式（`todo`）：本機待辦與雲端待辦清單。
//!
//! - 桌面卡片採 Apple 提醒事項式純列（圓形勾選圖示 + 文字），可直接點擊勾選/取消完成；已完成項目以次要色呈現
//! - 新增待辦：卡面標題列「+」鈕開啟宿主輸入框（錨定卡片、非常駐、支援中文 IME）；「清除已完成」在卡面直接執行

#![forbid(unsafe_code)]

use deskkit_sdk::{
    CARD_PADDING_DIP, FONT_SECONDARY_MIN_DIP, FlatUiNode, FrameContext, SemanticColor, UiNode,
    Widget, WidgetSize, host_kv_get, host_kv_set, host_open_uri,
};

use crate::shared::{PACKAGE_ID, card_title, centered, column, flatten, row, split_config};

/// 本機待辦在隔離 KV 中的鍵名（沿用舊待辦便條）。
pub const NOTES_KV_KEY: &str = "notes_v1";
/// 已連結雲端帳號時，兩次背景同步的最短間隔。
const SYNC_INTERVAL_MS: u64 = 60_000;

/// 本機待辦的項目上限；到達上限時拒絕新增，不動既有的項目。
const MAX_LOCAL_ITEMS: usize = 100;
/// 整份本機清單的長度上限（位元組）：宿主拒收超過 16 KiB 的儲存動作（含動作名稱），
/// 沒存進設定的變更會在下次啟動時被舊內容蓋掉。
const MAX_LIST_BYTES: usize = 16_000;
/// 「清單已滿」說明在卡片上停留的時間（毫秒）。
const FULL_NOTICE_MS: u64 = 120_000;
/// 拒絕新增時的說明。
const FULL_NOTICE: &str = "清單已滿，這一項沒有加入";

/// 標題列「+」鈕（卡面唯一的新增入口）的動作識別碼。
const ADD_ACTION: &str = "prompt_add";
/// 小尺寸（高兩格）單欄最多列數。
const SHORT_ROWS: usize = 3;
/// 4×4 與 6×4 單欄最多列數。
const TALL_ROWS: usize = 7;
/// 6×4 摘要欄旁與左右兩欄時，每欄最多列數。
const WIDE_COLUMN_ROWS: usize = 6;
/// 項目不超過此數時採寬鬆字級，4×4 並在底部顯示完成進度。
const ROOMY_ROWS: usize = 5;
/// 列數寬鬆時的項目字級 (DIP)。
const ROOMY_TEXT_SIZE: f32 = 15.0;
/// 列數緊湊時的項目字級 (DIP)。
const COMPACT_TEXT_SIZE: f32 = 13.0;
/// 一列待辦的高度 (DIP)：勾選鈕的點擊範圍。
const ROW_HEIGHT: f32 = 30.0;
/// 小尺寸的列距 (DIP)。
const SHORT_ROW_GAP: f32 = 3.0;
/// 大尺寸列與分隔線之間的最大間距 (DIP)：列距約 51 DIP，再寬就不像同一份清單。
const MAX_ROW_GAP: f32 = 10.0;
/// 大尺寸標題列以下可用的清單高度 (DIP)。
const TALL_LIST_HEIGHT: f32 = 256.0;
/// 完成進度區（分隔線、進度條與間距）的高度 (DIP)。
const PROGRESS_HEIGHT: f32 = 55.0;
/// 雲端狀態列連同間距的高度 (DIP)。
const CLOUD_HEIGHT: f32 = 24.0;
/// 勾選圈與文字的間距 (DIP)。
const CHECK_GAP: f32 = 8.0;
/// 文字起點與列左緣的距離 (DIP)：24 DIP 勾選圈加上間距。
const TEXT_INDENT: f32 = 24.0 + CHECK_GAP;
/// 卡片內距 (DIP)：標題、清單與卡片四邊的距離。
const CARD_PADDING: f32 = CARD_PADDING_DIP;
/// 「+」鈕高出標題文字的一半 (DIP)：30 DIP 圓鍵與約 18 DIP 高的標題置中時的上下差。
const HEADER_LIFT: f32 = 6.0;
/// 根直欄的內距 (DIP)：比卡片內距少 [`HEADER_LIFT`]，讓 30 DIP 高的「+」鈕
/// 能與標題垂直置中，而標題仍落在左上內距線上。
const ROOT_PADDING: f32 = CARD_PADDING - HEADER_LIFT;
/// 標題列右上「+」圓鍵的邊長 (DIP)。
const ADD_KEY_DIP: f32 = 30.0;
/// 4×2 左側摘要欄寬 (DIP)。
const MEDIUM_SUMMARY_WIDTH: f32 = 84.0;
/// 6×4 左側摘要欄寬 (DIP)。
const WIDE_SUMMARY_WIDTH: f32 = 156.0;
/// 4×4 清單寬 (DIP)。
const LARGE_LIST_WIDTH: f32 = 304.0;
/// 6×4 單欄清單寬 (DIP)。
const XLARGE_LIST_WIDTH: f32 = 480.0;
/// 「焦點」在 2×2、4×2 與 4×4 的待完成數字級 (DIP)。
const FOCUS_COUNT_SIZES: [f32; 3] = [20.0, 40.0, 32.0];
/// 6×4 左右兩欄清單的欄寬 (DIP)：內容寬 480 扣除兩個 16 DIP 欄距與分隔線後均分。
const WIDE_COLUMN_WIDTH: f32 = 223.5;
/// 卡片標題：清單名稱（狀態改由標題列右側的完成數與清單下方的完成提示表達）。
const TITLE: &str = "待辦事項";
/// 宿主回寫項目資料的設定鍵（`deskkit-connect` 的 todo 模組）。
const STATE_KEY: &str = "todo_state";
/// 顯示風格的設定鍵。
const LAYOUT_KEY: &str = "todo_layout";
/// 宿主回寫帳號連結狀態的設定鍵。
const ACCOUNT_KEY: &str = "todo_account_state";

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
    /// 雲端來源與項目代碼（`None` ＝本機項目，不回寫任何帳號）。
    cloud: Option<(TodoSource, String)>,
}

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
    /// 最近一次喚醒的時間戳（毫秒，宿主時鐘）；帳號訊息 TTL 以此為準。
    last_timestamp_ms: u64,
    /// 因清單已滿而拒絕新增的時間
    refused_at_ms: Option<u64>,
    /// 最近一次要求雲端同步的時間（毫秒）；尚未要求過時為 `None`。
    last_sync_ms: Option<u64>,
}

impl Default for TodoMode {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            style: NotesStyle::Checklist,
            layout_setting: None,
            accounts: AccountLinks::default(),
            cloud: CloudSync::default(),
            last_timestamp_ms: 0,
            refused_at_ms: None,
            last_sync_ms: None,
        }
    }
}

impl TodoMode {
    /// 序列化為簡潔純文字清單（`[x] ...` / `[ ] ...`）供宿主 KV 與佈局檔原子持久化；
    /// 只含本機項目（雲端項目由 `todo_state` 同步維護，不寫入筆記）。
    #[must_use]
    pub fn serialize_items(&self) -> String {
        self.items
            .iter()
            .filter(|it| it.cloud.is_none())
            .map(|it| {
                let mark = if it.done { "[x]" } else { "[ ]" };
                format!("{mark} {}", it.text)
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
                if let Some(rest) = line
                    .strip_prefix("[x] ")
                    .or_else(|| line.strip_prefix("[X] "))
                {
                    TodoItem {
                        done: true,
                        text: rest.trim().to_string(),
                        cloud: None,
                    }
                } else if let Some(rest) = line.strip_prefix("[ ] ") {
                    TodoItem {
                        done: false,
                        text: rest.trim().to_string(),
                        cloud: None,
                    }
                } else {
                    TodoItem {
                        done: false,
                        text: line.to_string(),
                        cloud: None,
                    }
                }
            })
            .collect()
    }

    /// 套用設定字串：分隔筆記內容行、`todo_state`、`todo_account_state` 與其他
    /// Manifest 設定行，再重建清單（本機項目在前、雲端項目在後）。
    fn apply_config(&mut self, config: &str) {
        let split = split_config(config);
        for (key, value) in split
            .settings
            .lines()
            .filter_map(|line| line.split_once('='))
        {
            match key.trim() {
                STATE_KEY => self.cloud = Self::parse_cloud_state(value.trim()),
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
        let mut items = match split.notes {
            Some(lines) => Self::parse_note_lines(&lines),
            // 沒有待辦內容：保留既有的本機項目
            None => self
                .items
                .iter()
                .filter(|it| it.cloud.is_none())
                .cloned()
                .collect(),
        };
        items.extend(self.cloud.tasks.iter().map(|task| TodoItem {
            done: task.done,
            text: task.title.clone(),
            cloud: Some((task.src, task.handle.clone())),
        }));
        self.items = items;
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
            }
        }
        cloud
    }

    /// 解析單一 `t=<src>~<handle>~<done>~<title>` 雲端待辦項目。
    fn parse_cloud_task(entry: &str) -> Option<CloudTask> {
        let mut parts = entry.splitn(4, '~');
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
        })
    }

    /// 以 KV 保存的內容取代本機項目；空字串代表使用者已清空清單。
    pub fn restore_items(&mut self, saved: &str) {
        let lines: Vec<&str> = saved.lines().map(str::trim).collect();
        self.items = Self::parse_note_lines(&lines);
    }

    /// 是否該要求雲端同步：已連結帳號，且距離上次要求至少 [`SYNC_INTERVAL_MS`]。
    fn sync_due(&mut self, now_ms: u64) -> bool {
        let due = self.accounts.any_connected()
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

    /// 單列待辦：圓形勾選圖示鈕 + 純文字（已完成項目以次要色呈現）。
    fn item_row(idx: usize, item: &TodoItem, size: f32) -> UiNode {
        row(
            CHECK_GAP,
            vec![
                UiNode::Button {
                    action_id: format!("toggle:{idx}"),
                    label: String::new(),
                    icon: Some(if item.done { "check" } else { "circle" }.to_string()),
                },
                // 文字取用勾選圈以外的寬度，過長時由排版引擎省略，不擠壓勾選圈
                UiNode::Text {
                    content: item.text.clone(),
                    size,
                    weight: if item.done { 400 } else { 500 },
                    color: if item.done {
                        SemanticColor::Secondary
                    } else {
                        SemanticColor::Primary
                    },
                    tabular_nums: false,
                    ellipsis: true,
                }
                .with_flex_share(1.0),
            ],
        )
    }

    /// 將項目轉為一欄的列節點；超過 `cap` 列時最後一列改為「還有 N 項」，與項目文字對齊。
    fn column_rows(entries: &[(usize, &TodoItem)], cap: usize, size: f32) -> Vec<UiNode> {
        let shown = if entries.len() > cap {
            cap.saturating_sub(1)
        } else {
            entries.len()
        };
        let mut rows: Vec<UiNode> = entries
            .iter()
            .take(shown)
            .map(|(idx, item)| Self::item_row(*idx, item, size))
            .collect();
        if entries.len() > shown {
            rows.push(row(
                0.0,
                vec![
                    inset(TEXT_INDENT),
                    UiNode::caption(
                        format!("還有 {} 項", entries.len() - shown),
                        FONT_SECONDARY_MIN_DIP,
                        true,
                    ),
                    UiNode::Spacer,
                ],
            ));
        }
        rows
    }

    /// 高兩格的卡片可放的列數：雲端訊息佔去一列。
    fn short_rows(&self) -> usize {
        if self.cloud_message().is_some() {
            SHORT_ROWS - 1
        } else {
            SHORT_ROWS
        }
    }

    /// 大尺寸清單可用的高度：扣除雲端狀態列。
    fn tall_list_height(&self) -> f32 {
        if self.cloud_status().is_some() {
            TALL_LIST_HEIGHT - CLOUD_HEIGHT
        } else {
            TALL_LIST_HEIGHT
        }
    }

    /// 大尺寸單欄最多列數：有雲端狀態列時少一列。
    fn tall_rows(&self, cap: usize) -> usize {
        if self.cloud_status().is_some() {
            cap - 1
        } else {
            cap
        }
    }

    /// 帶細分隔線的清單。列高固定，列距由可用高度決定但不超過 [`MAX_ROW_GAP`]：
    /// 項目少時不會被拉散，項目多時平均收緊。
    fn divided_list(entries: &[(usize, &TodoItem)], cap: usize, size: f32, height: f32) -> UiNode {
        let rows = Self::column_rows(entries, cap, size);
        let gap = row_gap(rows.len(), height);
        let mut children = Vec::with_capacity(rows.len() * 2);
        for (idx, node) in rows.into_iter().enumerate() {
            if idx > 0 {
                children.push(UiNode::divider());
            }
            children.push(node);
        }
        column(gap, children)
    }

    /// 完成進度條（大尺寸卡片底部或左側摘要用；清單為空時不顯示）。
    fn progress_bar(&self) -> Option<UiNode> {
        let total = self.items.len();
        if total == 0 {
            return None;
        }
        let done = self.items.iter().filter(|it| it.done).count();
        #[allow(clippy::cast_precision_loss)]
        let ratio = (done as f32 / total as f32).clamp(0.0, 1.0);
        Some(UiNode::ProgressBar {
            label: "完成進度".to_string(),
            ratio,
            value_text: format!("{done} / {total}"),
            color: if done == total {
                SemanticColor::Success
            } else {
                SemanticColor::Accent
            },
        })
    }

    /// 4×4 與 6×4 的單欄清單：項目不多時於底部放完成進度，收束版面。
    fn tall_list(&self, entries: &[(usize, &TodoItem)], width_dip: f32) -> UiNode {
        let size = tall_text_size(entries, entries.len(), width_dip);
        let height = self.tall_list_height();
        let progress = (entries.len() <= self.tall_rows(ROOMY_ROWS))
            .then(|| self.progress_bar())
            .flatten();
        let Some(bar) = progress else {
            return Self::divided_list(entries, self.tall_rows(TALL_ROWS), size, height);
        };
        column(
            8.0,
            vec![
                Self::divided_list(entries, ROOMY_ROWS, size, height - PROGRESS_HEIGHT),
                UiNode::Spacer,
                UiNode::divider(),
                bar,
            ],
        )
        .with_flex_share(1.0)
    }

    /// 待完成數的大數字與說明（「焦點」樣式）。
    fn summary(pending_count: usize, size: f32) -> [UiNode; 2] {
        let (color, label) = if pending_count == 0 {
            (SemanticColor::Success, "全部完成")
        } else {
            (SemanticColor::Accent, "項待完成")
        };
        [
            UiNode::Text {
                content: pending_count.to_string(),
                size,
                weight: 500,
                color,
                tabular_nums: true,
                ellipsis: false,
            },
            UiNode::Text {
                content: label.to_string(),
                size: 13.0,
                weight: 500,
                color: SemanticColor::Secondary,
                tabular_nums: false,
                ellipsis: true,
            },
        ]
    }

    /// 6×4：左欄為待完成數與完成進度，右欄為互動清單，中間以細線區隔。
    fn wide_summary_body(&self, entries: &[(usize, &TodoItem)], pending_count: usize) -> UiNode {
        let mut left: Vec<UiNode> = Self::summary(pending_count, 56.0).into();
        left.push(UiNode::Spacer);
        left.extend(self.progress_bar());
        let right = if entries.is_empty() {
            Self::finished_hint()
        } else {
            Self::divided_list(
                entries,
                self.tall_rows(WIDE_COLUMN_ROWS),
                ROOMY_TEXT_SIZE,
                self.tall_list_height(),
            )
            .with_flex_share(1.0)
        };
        row(
            20.0,
            vec![
                column(2.0, left).with_width(WIDE_SUMMARY_WIDTH),
                UiNode::v_divider(),
                right,
            ],
        )
        .with_flex_share(1.0)
    }

    /// 空狀態提示：勾勾圖示與一行說明，於剩餘空間垂直置中。
    fn finished_hint() -> UiNode {
        Self::hint(
            UiNode::Image {
                asset_id: "icon:check:success@40".to_string(),
                corner_radius: 20.0,
            },
            "全部完成",
        )
    }

    /// 清單裡一項都沒有：灰色圖示與一行說明；沒有項目就沒有進度可畫。
    fn empty_list() -> UiNode {
        Self::hint(
            UiNode::Image {
                asset_id: "icon:checklist:secondary:plain@30".to_string(),
                corner_radius: 0.0,
            },
            "沒有待辦事項",
        )
    }

    /// 置中的圖示與一行說明。
    fn hint(icon: UiNode, text: &str) -> UiNode {
        column(
            8.0,
            vec![
                UiNode::Spacer,
                centered(icon),
                centered(UiNode::Text {
                    content: text.to_string(),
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
        if self.refused_at_ms.is_some() {
            return Some(FULL_NOTICE);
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
        (!connected.is_empty()).then(|| format!("雲端同步：{}", connected.join("、")))
    }

    /// 標題列右側「N 項已完成」說明（12 DIP 次要色，與標題同列垂直置中）。
    fn done_caption(done: usize) -> UiNode {
        UiNode::Text {
            content: format!("{done} 項已完成"),
            size: 12.0,
            weight: 400,
            color: SemanticColor::Secondary,
            tabular_nums: true,
            ellipsis: false,
        }
    }

    /// 標題列：標題與「+」圓鍵垂直置中，左右各縮排 [`HEADER_LIFT`]，兩端落在卡片內距線上。
    fn header(done: Option<usize>) -> UiNode {
        let mut children = vec![inset(HEADER_LIFT), card_title(TITLE), UiNode::Spacer];
        if let Some(done) = done {
            children.push(Self::done_caption(done));
            children.push(inset(10.0));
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

    /// 左右等寬兩欄，數量盡量相等（奇數時左欄多一項）；每欄最多 `cap` 列，
    /// 右欄放不下時顯示「還有 N 項」。
    fn two_columns(
        entries: &[(usize, &TodoItem)],
        cap: usize,
        size: f32,
        list: impl Fn(&[(usize, &TodoItem)], f32) -> UiNode,
        divided: bool,
    ) -> UiNode {
        let (left, right) = entries.split_at(entries.len().div_ceil(2).min(cap));
        let mut children = vec![list(left, size).with_flex_share(1.0)];
        if divided {
            children.push(UiNode::v_divider());
        }
        children.push(list(right, size).with_flex_share(1.0));
        row(16.0, children).with_flex_share(1.0)
    }

    /// 是否還能新增一項；上限只計本機項目，雲端待辦不佔名額。
    fn has_room_for(&self, text: &str) -> bool {
        let local = self.items.iter().filter(|it| it.cloud.is_none()).count();
        let bytes = self.serialize_items().len() + "\n[ ] ".len() + text.len();
        local < MAX_LOCAL_ITEMS && bytes <= MAX_LIST_BYTES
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
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        if config.trim().is_empty() {
            self.items.clear();
            self.accounts = AccountLinks::default();
            self.cloud = CloudSync::default();
        } else {
            self.apply_config(config);
        }
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        let had_message = self.fresh_account_message().is_some() || self.refused_at_ms.is_some();
        self.last_timestamp_ms = timestamp_ms;
        if self.sync_due(timestamp_ms) {
            let _ = host_open_uri("deskkit-action://todo/sync");
        }
        self.refused_at_ms = self
            .refused_at_ms
            .filter(|at| timestamp_ms.saturating_sub(*at) < FULL_NOTICE_MS);
        // 訊息到期時重繪一次，換回一般的同步狀態
        had_message != (self.fresh_account_message().is_some() || self.refused_at_ms.is_some())
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        self.on_action_with_payload(action_id, None)
    }

    fn on_action_with_payload(&mut self, action_id: &str, payload: Option<&str>) -> bool {
        if action_id == ADD_ACTION {
            let _ = host_open_uri("deskkit-action://notes/add");
            return false;
        }
        // 雲端同步與帳號管理動作：轉交宿主處理（見 `deskkit-connect` 的 todo 模組）
        let host_action = match action_id {
            "sync_todo" => Some("todo/sync"),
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
                // 滿了就拒絕新的一項並在卡片上說明，絕不擠掉既有的項目
                if !self.has_room_for(text) {
                    self.refused_at_ms = Some(self.last_timestamp_ms);
                    return true;
                }
                self.refused_at_ms = None;
                self.items.insert(
                    0,
                    TodoItem {
                        done: false,
                        text: text.to_string(),
                        cloud: None,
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
            let before = self.items.len();
            self.items.retain(|it| !it.done);
            if self.items.len() != before {
                self.refused_at_ms = None;
                self.persist();
                return true;
            }
            return false;
        }
        if let Some(idx_str) = action_id.strip_prefix("toggle:") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                if let Some(item) = self.items.get_mut(idx) {
                    item.done = !item.done;
                    let target = item
                        .cloud
                        .as_ref()
                        .map(|(src, handle)| (src.wire_char(), handle.clone()));
                    if let Some((c, handle)) = target {
                        // 雲端項目：本地樂觀翻轉，並把完成狀態回寫到帳號
                        let mark = if item.done { '1' } else { '0' };
                        let _ = host_open_uri(&format!(
                            "deskkit-action://todo/set_done?{c}~{handle}~{mark}"
                        ));
                    } else {
                        // 本機項目：持久化到宿主 KV
                        self.persist();
                    }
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
        let pending: Vec<(usize, &TodoItem)> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| !it.done)
            .collect();
        let done: Vec<(usize, &TodoItem)> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.done)
            .collect();
        let ordered: Vec<(usize, &TodoItem)> = if self.style == NotesStyle::FocusTop {
            pending.clone()
        } else {
            pending.iter().chain(done.iter()).copied().collect()
        };

        let tall = matches!(ctx.size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4);
        // 大尺寸在標題列顯示完成數；6×4「焦點」的摘要欄已有進度條
        let summary = ctx.size == WidgetSize::XLarge6x4 && self.style == NotesStyle::FocusTop;
        let done_count = (tall && !summary && !done.is_empty()).then_some(done.len());

        // 根直欄內距比卡片內距少 `HEADER_LIFT`；清單主體再包一層同量內距補回
        let mut body = Vec::with_capacity(3);
        if tall {
            body.push(UiNode::divider());
        }
        // 小尺寸把空間留給待辦，只在有訊息時才佔用一行
        let status = if tall {
            self.cloud_status()
        } else {
            self.cloud_message().map(str::to_string)
        };
        body.extend(status.map(|text| UiNode::caption(text, FONT_SECONDARY_MIN_DIP, false)));
        body.push(self.body(ctx.size, &ordered, pending.len()));
        UiNode::VStack {
            gap: if tall { 8.0 } else { 2.0 },
            padding: ROOT_PADDING,
            children: vec![
                Self::header(done_count),
                UiNode::VStack {
                    gap: if tall { 9.0 } else { SHORT_ROW_GAP },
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
    fn body(
        &self,
        size: WidgetSize,
        ordered: &[(usize, &TodoItem)],
        pending_count: usize,
    ) -> UiNode {
        match size {
            WidgetSize::Small2x2 | WidgetSize::Medium4x2 if ordered.is_empty() => {
                let text = if self.items.is_empty() {
                    "沒有待辦事項"
                } else {
                    "全部完成"
                };
                UiNode::Text {
                    content: text.to_string(),
                    size: COMPACT_TEXT_SIZE,
                    weight: 500,
                    color: SemanticColor::Secondary,
                    tabular_nums: false,
                    ellipsis: true,
                }
            }
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 if self.items.is_empty() => {
                Self::empty_list()
            }
            _ => match self.style {
                NotesStyle::Checklist => self.list_body(size, ordered),
                NotesStyle::CompactGrid => self.grid_body(size, ordered),
                NotesStyle::FocusTop => self.focus_body(size, ordered, pending_count),
            },
        }
    }

    /// 高兩格的卡片的一欄清單。
    fn short_list(&self, entries: &[(usize, &TodoItem)], text_size: f32) -> UiNode {
        column(
            SHORT_ROW_GAP,
            Self::column_rows(entries, self.short_rows(), text_size),
        )
    }

    /// 清單：每個尺寸都是一欄。
    fn list_body(&self, size: WidgetSize, ordered: &[(usize, &TodoItem)]) -> UiNode {
        match size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4
            | WidgetSize::Medium4x2 => self.short_list(ordered, COMPACT_TEXT_SIZE),
            WidgetSize::Large4x4 => self.tall_list(ordered, LARGE_LIST_WIDTH),
            WidgetSize::XLarge6x4 => self.tall_list(ordered, XLARGE_LIST_WIDTH),
        }
    }

    /// 雙欄：左右兩欄；2×2 的寬度放不下兩欄，與清單相同。
    fn grid_body(&self, size: WidgetSize, ordered: &[(usize, &TodoItem)]) -> UiNode {
        let (cap, text_size) = match size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => return self.list_body(size, ordered),
            WidgetSize::Medium4x2 => {
                let list = |entries: &[(usize, &TodoItem)], text_size: f32| {
                    self.short_list(entries, text_size)
                };
                let rows = self.short_rows();
                return Self::two_columns(ordered, rows, COMPACT_TEXT_SIZE, list, false);
            }
            WidgetSize::Large4x4 => (self.tall_rows(TALL_ROWS), COMPACT_TEXT_SIZE),
            WidgetSize::XLarge6x4 => (
                self.tall_rows(WIDE_COLUMN_ROWS),
                tall_text_size(ordered, ordered.len().div_ceil(2), WIDE_COLUMN_WIDTH),
            ),
        };
        let height = self.tall_list_height();
        let list = |entries: &[(usize, &TodoItem)], text_size: f32| {
            Self::divided_list(entries, cap, text_size, height)
        };
        Self::two_columns(ordered, cap, text_size, list, true)
    }

    /// 焦點：待完成的數量，加上字級較大的未完成項目。
    fn focus_body(
        &self,
        size: WidgetSize,
        ordered: &[(usize, &TodoItem)],
        pending_count: usize,
    ) -> UiNode {
        let [small, medium, large] = FOCUS_COUNT_SIZES;
        match size {
            // 數量已寫在上面，放不下的項目不必再占一列說明
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => {
                let rows = ordered.len().min(self.short_rows() - 1);
                let mut children = vec![Self::summary_line(pending_count, small)];
                children.extend(Self::column_rows(&ordered[..rows], rows, ROOMY_TEXT_SIZE));
                column(SHORT_ROW_GAP, children)
            }
            WidgetSize::Medium4x2 => row(
                16.0,
                vec![
                    column(0.0, Self::summary(pending_count, medium).into())
                        .with_width(MEDIUM_SUMMARY_WIDTH),
                    self.short_list(ordered, ROOMY_TEXT_SIZE)
                        .with_flex_share(1.0),
                ],
            ),
            WidgetSize::Large4x4 if ordered.is_empty() => Self::finished_hint(),
            WidgetSize::Large4x4 => column(
                8.0,
                vec![
                    Self::summary_line(pending_count, large),
                    Self::divided_list(
                        ordered,
                        self.tall_rows(ROOMY_ROWS),
                        ROOMY_TEXT_SIZE,
                        self.tall_list_height() - PROGRESS_HEIGHT,
                    ),
                ],
            ),
            WidgetSize::XLarge6x4 => self.wide_summary_body(ordered, pending_count),
        }
    }
}

/// 固定寬度的留白。
fn inset(width_dip: f32) -> UiNode {
    column(0.0, Vec::new()).with_width(width_dip)
}

/// 大尺寸的項目字級：項目少、且每一項都放得進 `width_dip` 時放大。
/// 字寬以全形 1.02 em、半形 0.6 em 估算，略寬於實際。
fn tall_text_size(entries: &[(usize, &TodoItem)], rows: usize, width_dip: f32) -> f32 {
    let fits = |text: &str| {
        let ems: f32 = text
            .chars()
            .map(|ch| if ch.is_ascii() { 0.6 } else { 1.02 })
            .sum();
        ems * ROOMY_TEXT_SIZE <= width_dip - TEXT_INDENT
    };
    if rows <= ROOMY_ROWS && entries.iter().all(|(_, item)| fits(&item.text)) {
        ROOMY_TEXT_SIZE
    } else {
        COMPACT_TEXT_SIZE
    }
}

/// `rows` 列（列間各一條分隔線）放進 `height` 時，列與分隔線之間的間距。
fn row_gap(rows: usize, height: f32) -> f32 {
    let Some(breaks) = rows.checked_sub(1).filter(|n| *n > 0) else {
        return 0.0;
    };
    #[allow(clippy::cast_precision_loss)]
    let (rows, breaks) = (rows as f32, breaks as f32);
    ((height - rows * ROW_HEIGHT - breaks) / (2.0 * breaks)).clamp(2.0, MAX_ROW_GAP)
}

#[cfg(test)]
mod tests;
