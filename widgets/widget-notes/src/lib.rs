//! 官方內建小工具：快速便條與待辦清單（對照 `MiniDock` 速記與待辦工具；對應 `BW-08`）。
//!
//! - 桌面卡片採 Apple 提醒事項式純列（圓形勾選圖示 + 文字），可直接點擊勾選/取消完成；已完成項目以次要色呈現
//! - 新增待辦：卡面標題列「+」鈕開啟宿主輸入框（錨定卡片、非常駐、支援中文 IME）；「清除已完成」在卡面直接執行

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    FlatNodeKind, FlatUiNode, FrameContext, SemanticColor, UiNode, Widget, WidgetSize, host_kv_set,
    host_open_uri,
};

/// 雙欄並排時單欄文字可用寬度（全形字數）：4×2 / 4×4 半欄約 144 DIP，
/// 扣除 24 DIP 勾選圈與 8 DIP 間距後約可容納 8 個全形字。
const NARROW_BUDGET: f32 = 8.0;
/// 4×4 / 6×4 單欄最多顯示的列數。
const TALL_ROWS: usize = 7;
/// 7 列（單欄上限）或雙欄並排時的列間距 (DIP)。
const TALL_ROW_GAP: f32 = 8.0;
/// 採用寬鬆列距與底部完成進度條的最多列數。
const ROOMY_ROWS: usize = 5;
/// 標題列「+」鈕（卡面唯一的新增入口）的動作識別碼。
const ADD_ACTION: &str = "prompt_add";
/// 6×4 項目數不超過此值時維持單欄，超過才分為左右兩欄。
const WIDE_SINGLE_COLUMN_MAX: usize = 5;
/// 6×4 雙欄時單欄最多列數。
const WIDE_COLUMN_ROWS: usize = 6;
/// 6×4 半欄約 232 DIP、15 DIP 字級時的單欄文字可用寬度（全形字數）。
const WIDE_BUDGET: f32 = 12.5;
/// 列數寬鬆時的項目字級 (DIP)。
const ROOMY_TEXT_SIZE: f32 = 15.0;
/// 列數緊湊時的項目字級 (DIP)。
const COMPACT_TEXT_SIZE: f32 = 13.0;
/// 4×4 / 6×4 標題列與清單之間的間距 (DIP)。
const TALL_HEADER_GAP: f32 = 8.0;
/// 卡片內距 (DIP)：標題、清單與卡片四邊的距離。
const CARD_PADDING: f32 = 16.0;
/// 根直欄的內距 (DIP)：比卡片內距少 [`HEADER_LIFT`]，讓 30 DIP 高的「+」鈕
/// 能與 13 DIP 標題垂直置中，而標題仍落在左上 16 DIP 內距處。
const ROOT_PADDING: f32 = CARD_PADDING - HEADER_LIFT;
/// 「+」鈕高出標題文字的一半 (DIP)：30 DIP 圓鍵與約 18 DIP 高的標題置中時的上下差。
const HEADER_LIFT: f32 = 6.0;
/// 標題列右上「+」圓鍵的邊長 (DIP)：宿主純圖示鈕的最小寬度，與高度相同即為圓形。
const ADD_KEY_DIP: f32 = 30.0;
/// 標題區（含右側完成數）與「+」圓鍵之間的間距 (DIP)。
const ADD_KEY_GAP: f32 = 8.0;
/// 卡片標題：清單名稱（狀態改由標題列右側的完成數與清單下方的完成提示表達）。
const TITLE: &str = "待辦事項";
/// 宿主回寫項目資料的設定鍵（`deskkit-connect` 的 todo 模組）。
const STATE_PREFIX: &str = "todo_state=";
/// 宿主回寫帳號連結狀態的設定鍵。
const ACCOUNT_PREFIX: &str = "todo_account_state=";

/// 帳號狀態訊息的顯示期限（秒），與行事曆小工具的 `MESSAGE_TTL_SECS` 一致。
const ACCOUNT_MESSAGE_TTL_SECS: i64 = 150;

/// 其他 Manifest 設定鍵（由宿主讀取；卡面忽略）。
const CONFIG_KEYS: [&str; 5] = [
    "google_client_id",
    "google_client_secret",
    "ms_client_id",
    "apple_id",
    "apple_app_password",
];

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
    Checklist,
    CompactGrid,
    FocusTop,
}

/// 快速便條與待辦清單小工具。
#[derive(Debug)]
pub struct NotesWidget {
    items: Vec<TodoItem>,
    style: NotesStyle,
    /// 三個帳號的連結狀態（宿主以 `todo_account_state` 回寫）。
    accounts: AccountLinks,
    /// 雲端同步狀態（宿主以 `todo_state` 回寫）。
    cloud: CloudSync,
    /// 最近一次喚醒的時間戳（毫秒，宿主時鐘）；帳號訊息 TTL 以此為準。
    last_timestamp_ms: u64,
}

impl Default for NotesWidget {
    fn default() -> Self {
        Self {
            items: vec![
                TodoItem {
                    done: false,
                    text: "點擊完成項目".to_string(),
                    cloud: None,
                },
                TodoItem {
                    done: false,
                    text: "拖移磁吸對齊".to_string(),
                    cloud: None,
                },
                TodoItem {
                    done: true,
                    text: "Win+D 桌面常駐".to_string(),
                    cloud: None,
                },
            ],
            style: NotesStyle::Checklist,
            accounts: AccountLinks::default(),
            cloud: CloudSync::default(),
            last_timestamp_ms: 0,
        }
    }
}

impl NotesWidget {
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

    /// 將筆記內容行解析為本機項目（最多 12 筆；`[x]` / `[X]` 前綴為已完成）。
    fn parse_note_lines(lines: &[&str]) -> Vec<TodoItem> {
        lines
            .iter()
            .copied()
            .filter(|l| !l.is_empty())
            .take(12)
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
        let mut note_lines: Vec<&str> = Vec::new();
        let mut state: Option<&str> = None;
        let mut accounts: Option<&str> = None;
        for line in config.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix(STATE_PREFIX) {
                state = Some(rest);
            } else if let Some(rest) = trimmed.strip_prefix(ACCOUNT_PREFIX) {
                accounts = Some(rest);
            } else if Self::is_config_line(trimmed) {
                // 其他 Manifest 設定（用戶端 ID、App 密碼等）：由宿主讀取，卡面忽略
            } else {
                note_lines.push(trimmed);
            }
        }
        if let Some(wire) = accounts {
            self.accounts = Self::parse_account_links(wire);
        }
        if let Some(wire) = state {
            self.cloud = Self::parse_cloud_state(wire);
        }
        let parsed = Self::parse_note_lines(&note_lines);
        let mut items: Vec<TodoItem> = if parsed.is_empty() {
            // 無筆記行：保留既有本機項目（與舊版 `load_from_lines` 行為一致）
            self.items
                .iter()
                .filter(|it| it.cloud.is_none())
                .cloned()
                .collect()
        } else {
            parsed
        };
        items.extend(self.cloud.tasks.iter().map(|task| TodoItem {
            done: task.done,
            text: task.title.clone(),
            cloud: Some((task.src, task.handle.clone())),
        }));
        self.items = items;
    }

    /// 判斷是否為 Manifest 設定行（`key=value`，鍵名在 [`CONFIG_KEYS`] 內）。
    fn is_config_line(line: &str) -> bool {
        line.split_once('=')
            .is_some_and(|(key, _)| CONFIG_KEYS.contains(&key.trim()))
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

    fn persist(&self) {
        let payload = self.serialize_items();
        let _ = host_kv_set("notes_v1", &payload);
        let _ = host_open_uri(&format!("deskkit-action://notes/save\n{payload}"));
    }

    /// 單列待辦：圓形勾選圖示鈕 + 純文字（已完成項目以次要色呈現）。
    ///
    /// `text_budget` 為雙欄並排時單欄可用的文字寬度（以全形字數計）；超過時預先截短，
    /// 讓左右欄的內容寬度都不超過半張卡片，右欄才不會被左欄的長文字擠壓。
    fn item_row(idx: usize, item: &TodoItem, text_budget: Option<f32>, size: f32) -> UiNode {
        let content = text_budget.map_or_else(
            || item.text.clone(),
            |budget| Self::truncate_to_width(&item.text, budget),
        );
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                UiNode::Button {
                    action_id: format!("toggle:{idx}"),
                    label: String::new(),
                    icon: Some(if item.done { "check" } else { "circle" }.to_string()),
                },
                // 文字放在單欄格線內：只取用勾選鈕以外的剩餘寬度，過長時自行省略而不擠壓勾選鈕
                UiNode::Grid {
                    columns: 1,
                    gap: 0.0,
                    padding: 0.0,
                    children: vec![UiNode::Text {
                        content,
                        size,
                        weight: if item.done { 400 } else { 500 },
                        color: if item.done {
                            SemanticColor::Secondary
                        } else {
                            SemanticColor::Primary
                        },
                        tabular_nums: false,
                        ellipsis: true,
                    }],
                },
            ],
        }
    }

    /// 依估算字寬（全形字 1、半形字約 0.56）將文字截短至 `budget` 個全形字寬，超出時以「…」結尾。
    fn truncate_to_width(text: &str, budget: f32) -> String {
        let width_of = |ch: char| if ch.is_ascii() { 0.56_f32 } else { 1.0_f32 };
        let total: f32 = text.chars().map(width_of).sum();
        if total <= budget {
            return text.to_string();
        }
        let mut used = 1.0_f32;
        let mut out = String::new();
        for ch in text.chars() {
            used += width_of(ch);
            if used > budget {
                break;
            }
            out.push(ch);
        }
        out.push('…');
        out
    }

    /// 將項目轉為一欄的列節點；超過 `cap` 列時最後一列改為「+N」提示。
    fn column_rows(
        entries: &[(usize, &TodoItem)],
        cap: usize,
        text_budget: Option<f32>,
        size: f32,
    ) -> Vec<UiNode> {
        let mut rows = Vec::with_capacity(cap + 1);
        let shown = if entries.len() > cap {
            cap.saturating_sub(1)
        } else {
            entries.len()
        };
        for (idx, item) in entries.iter().take(shown) {
            rows.push(Self::item_row(*idx, item, text_budget, size));
        }
        if entries.len() > shown {
            rows.push(UiNode::caption(
                format!("+{}", entries.len() - shown),
                11.0,
                true,
            ));
        }
        rows
    }

    /// 單欄清單（頂對齊）。
    fn list_column(entries: &[(usize, &TodoItem)], cap: usize, gap: f32, size: f32) -> UiNode {
        UiNode::VStack {
            gap,
            padding: 0.0,
            children: Self::column_rows(entries, cap, None, size),
        }
    }

    /// 單欄清單附帶細分隔線（Apple 提醒事項風格）。
    fn divided_rows(
        entries: &[(usize, &TodoItem)],
        cap: usize,
        text_budget: Option<f32>,
        size: f32,
    ) -> Vec<UiNode> {
        let raw = Self::column_rows(entries, cap, text_budget, size);
        let mut out = Vec::with_capacity(raw.len().saturating_mul(2));
        for (idx, row) in raw.into_iter().enumerate() {
            if idx > 0 {
                out.push(UiNode::divider());
            }
            out.push(row);
        }
        out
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

    /// 4×4 單欄清單：項目間以 Apple 提醒事項細分隔線區隔；項目少（≤ 5 項）時於底部放完成進度條
    /// 收束版面，避免下半部大片留白（不加「新增項目」佔位列或假空狀態插圖）。
    fn tall_list(&self, entries: &[(usize, &TodoItem)], cap: usize, no_items: bool) -> UiNode {
        if entries.is_empty() {
            return Self::finished_hint(no_items);
        }
        let size = Self::tall_text_size(entries.len());
        let rows = Self::divided_rows(entries, cap, None, size);
        let gap = if entries.len() <= ROOMY_ROWS {
            8.0
        } else if entries.len() == ROOMY_ROWS + 1 {
            5.0
        } else {
            3.0
        };
        let mut children = vec![UiNode::VStack {
            gap,
            padding: 0.0,
            children: rows,
        }];
        if entries.len() <= ROOMY_ROWS {
            if let Some(bar) = self.progress_bar() {
                children.push(UiNode::Spacer);
                children.push(UiNode::divider());
                children.push(bar);
            }
        }
        UiNode::VStack {
            gap: 8.0,
            padding: 0.0,
            children,
        }
    }

    /// 6×4 雙欄摘要版面（項目 ≤ 6 項）：左欄顯示醒目待完成大數字與完成進度條，
    /// 中間以垂直細分隔線區隔，右欄為帶細分隔線的互動待辦清單（Apple 提醒事項大卡構圖）。
    fn wide_summary_body(
        &self,
        entries: &[(usize, &TodoItem)],
        pending_count: usize,
        no_items: bool,
    ) -> UiNode {
        let hero_color = if !no_items && pending_count == 0 {
            SemanticColor::Success
        } else if pending_count > 0 {
            SemanticColor::Accent
        } else {
            SemanticColor::Secondary
        };
        let subtitle = if no_items {
            "尚無待辦"
        } else if pending_count == 0 {
            "全數勾選"
        } else {
            "項待完成"
        };
        let mut left = vec![
            UiNode::Text {
                content: pending_count.to_string(),
                size: 48.0,
                weight: 400,
                color: hero_color,
                tabular_nums: true,
                ellipsis: false,
            },
            UiNode::caption(subtitle, 13.0, false),
            UiNode::Spacer,
        ];
        if let Some(bar) = self.progress_bar() {
            left.push(UiNode::divider());
            left.push(bar);
        }
        let right = if entries.is_empty() {
            Self::finished_hint(no_items)
        } else {
            let size = Self::tall_text_size(entries.len());
            let gap = if entries.len() <= 4 { 10.0 } else { 6.0 };
            UiNode::VStack {
                gap,
                padding: 0.0,
                children: Self::divided_rows(entries, WIDE_COLUMN_ROWS, None, size),
            }
        };
        UiNode::HStack {
            gap: 16.0,
            padding: 0.0,
            children: vec![
                UiNode::VStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: left,
                },
                UiNode::v_divider(),
                right,
            ],
        }
    }

    /// 水平置中的單一節點（左右彈性間隔夾住）。
    fn centered(node: UiNode) -> UiNode {
        UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![UiNode::Spacer, node, UiNode::Spacer],
        }
    }

    /// 空狀態提示：勾勾圖示與一行 15 DIP 次要色說明，於剩餘空間垂直置中。
    ///
    /// 包在唯一會伸展的直欄內，前後彈性間隔把圖示與說明夾在剩餘空間正中央。
    fn finished_hint(empty: bool) -> UiNode {
        UiNode::VStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                UiNode::Spacer,
                Self::centered(UiNode::Image {
                    asset_id: "icon:check:success@40".to_string(),
                    corner_radius: 20.0,
                }),
                Self::centered(UiNode::Text {
                    content: if empty {
                        "沒有待辦事項"
                    } else {
                        "全部完成"
                    }
                    .to_string(),
                    size: 15.0,
                    weight: 500,
                    color: SemanticColor::Secondary,
                    tabular_nums: false,
                    ellipsis: true,
                }),
                UiNode::Spacer,
            ],
        }
    }

    /// 左右兩欄並排（兩欄皆為直欄，等高並頂端對齊，中間可附垂直細分隔線）。
    fn two_columns(left: Vec<UiNode>, right: Vec<UiNode>, gap: f32, divided: bool) -> UiNode {
        let mut children = vec![UiNode::VStack {
            gap,
            padding: 0.0,
            children: left,
        }];
        if divided {
            children.push(UiNode::v_divider());
        }
        children.push(UiNode::VStack {
            gap,
            padding: 0.0,
            children: right,
        });
        UiNode::HStack {
            gap: if divided { 14.0 } else { 16.0 },
            padding: 0.0,
            children,
        }
    }

    /// 4×4 / 6×4 的項目字級：項目不超過 5 筆時放大為 15 DIP。
    fn tall_text_size(rows: usize) -> f32 {
        if rows <= WIDE_SINGLE_COLUMN_MAX {
            ROOMY_TEXT_SIZE
        } else {
            COMPACT_TEXT_SIZE
        }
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

    /// 雲端同步狀態列（11 DIP）：有已連結帳號或狀態訊息時顯示。
    fn cloud_caption(&self) -> Option<UiNode> {
        if let Some(message) = self.cloud.message.as_deref().filter(|m| !m.is_empty()) {
            return Some(UiNode::caption(message, 11.0, false));
        }
        if let Some(message) = self.fresh_account_message() {
            return Some(UiNode::caption(message, 11.0, false));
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
        if connected.is_empty() {
            return (self.cloud.status == SyncStatus::Err).then_some(UiNode::caption(
                "雲端同步失敗",
                11.0,
                false,
            ));
        }
        Some(UiNode::caption(
            format!("雲端同步：{}", connected.join("、")),
            11.0,
            false,
        ))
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

    /// 標題列：`[左緣留白, 標題區, 間距, 「+」圓鍵, 右緣留白]` 五格單欄格線（垂直置中）。
    ///
    /// 格線在橫列中只依伸展係數分配寬度，`on_render_flat` 依卡片寬度設定五格的係數
    /// （見 [`Self::header_shares`]），讓「+」鈕所在格恰為 [`ADD_KEY_DIP`] 寬而呈圓形，
    /// 左右留白格把標題與「+」鈕推回 16 DIP 內距線上。
    fn header(title_area: Vec<UiNode>) -> UiNode {
        let cell = |children: Vec<UiNode>| UiNode::Grid {
            columns: 1,
            gap: 0.0,
            padding: 0.0,
            children,
        };
        UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: vec![
                cell(Vec::new()),
                cell(vec![UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: title_area,
                }]),
                cell(Vec::new()),
                cell(vec![UiNode::Button {
                    action_id: ADD_ACTION.to_string(),
                    label: String::new(),
                    icon: Some("plus".to_string()),
                }]),
                cell(Vec::new()),
            ],
        }
    }

    /// 標題列五格的伸展係數（格寬與係數成正比，總和即標題列寬度 DIP）。
    fn header_shares(card_width: f32) -> [f32; 5] {
        let row = (card_width - 2.0 * ROOT_PADDING).max(0.0);
        [
            HEADER_LIFT,
            (row - 2.0 * HEADER_LIFT - ADD_KEY_GAP - ADD_KEY_DIP).max(1.0),
            ADD_KEY_GAP,
            ADD_KEY_DIP,
            HEADER_LIFT,
        ]
    }

    /// 依序流入左右兩欄（左欄先排滿 `left_rows` 列後接右欄；右欄放不下時以「+N」提示）。
    fn flow_two_columns(
        entries: &[(usize, &TodoItem)],
        left_rows: usize,
        gap: f32,
        text_budget: f32,
        size: f32,
        divided: bool,
    ) -> UiNode {
        let split = entries.len().min(left_rows);
        let right = Self::column_rows(&entries[split..], left_rows, Some(text_budget), size);
        Self::two_columns(
            Self::column_rows(&entries[..split], left_rows, Some(text_budget), size),
            right,
            gap,
            divided,
        )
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

impl Widget for NotesWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.notes-todo"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        // 與 on_config_changed 對稱：一律套用設定（筆記行＋雲端狀態線路），
        // 否則使用者清空待辦後，預設示範內容會在重新載入時復活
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
        self.last_timestamp_ms = timestamp_ms;
        // 有已連結帳號時，每次喚醒要求背景同步（宿主端節流機制會擋掉重複請求）
        if self.accounts.any_connected() {
            let _ = host_open_uri("deskkit-action://todo/sync");
        }
        false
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
            "connect_apple" => Some("todo/connect?apple"),
            "disconnect_apple" => Some("todo/disconnect?apple"),
            _ => None,
        };
        if let Some(path) = host_action {
            let _ = host_open_uri(&format!("deskkit-action://{path}"));
            return true;
        }
        if action_id == "add_item" || action_id == "add_note" {
            if let Some(text) = payload.map(str::trim).filter(|s| !s.is_empty()) {
                // 上限只針對本機項目：避免新的本機項目把雲端待辦擠出清單。
                if self.items.iter().filter(|it| it.cloud.is_none()).count() >= 12 {
                    if let Some(pos) = self.items.iter().rposition(|it| it.cloud.is_none()) {
                        self.items.remove(pos);
                    }
                }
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

    /// 標題列五格依卡片寬度分配：「+」鈕收成 30 DIP 圓鍵、與標題垂直置中，
    /// 標題與「+」鈕都落在 16 DIP 內距線上（見 [`NotesWidget::header`]）；
    /// 6×4 摘要雙欄模式則以 `0.62 : 1.0` 分配左欄摘要與右欄清單寬度。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        let root = flat.first().map(|n| n.id);
        let header = flat
            .iter()
            .find(|n| root.is_some() && n.parent == root && matches!(n.kind, FlatNodeKind::HStack))
            .map(|n| n.id);
        // 標題列維持 30 DIP 固定內容高度，絕不與清單主體搶佔垂直空間
        if let Some(hdr_id) = header {
            if let Some(hdr) = flat.iter_mut().find(|n| n.id == hdr_id) {
                hdr.style.flex_grow = 0.0;
            }
        }
        let mut shares = Self::header_shares(ctx.width_dip).into_iter();
        for cell in flat
            .iter_mut()
            .filter(|n| header.is_some() && n.parent == header)
        {
            if let Some(share) = shares.next() {
                cell.style.flex_grow = share;
            }
        }
        // 6×4 摘要雙欄模式（項目 ≤ 6 項）：左摘要欄 0.62、右清單欄 1.0
        if ctx.size == WidgetSize::XLarge6x4 {
            let body_wrapper = flat
                .iter()
                .find(|n| {
                    root.is_some() && n.parent == root && matches!(n.kind, FlatNodeKind::VStack)
                })
                .map(|n| n.id);
            let split_row = flat
                .iter()
                .find(|n| {
                    body_wrapper.is_some()
                        && n.parent == body_wrapper
                        && matches!(n.kind, FlatNodeKind::HStack)
                })
                .map(|n| n.id);
            if let Some(row_id) = split_row {
                if let Some(row) = flat.iter_mut().find(|n| n.id == row_id) {
                    row.style.flex_grow = 1.0;
                }
                let has_progress = flat
                    .iter()
                    .any(|n| matches!(n.kind, FlatNodeKind::ProgressBar { .. }));
                let is_summary = has_progress
                    || flat.iter().any(
                        |n| matches!(&n.kind, FlatNodeKind::Text { size, .. } if *size >= 40.0),
                    );
                if is_summary {
                    let mut cols = flat.iter_mut().filter(|n| {
                        n.parent == Some(row_id) && matches!(n.kind, FlatNodeKind::VStack)
                    });
                    if let Some(left) = cols.next() {
                        left.style.flex_grow = 0.62;
                    }
                    if let Some(right) = cols.next() {
                        right.style.flex_grow = 1.0;
                    }
                }
            }
        }
        flat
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

        let mut title_area = vec![
            UiNode::Text {
                content: TITLE.to_string(),
                size: 13.0,
                weight: 600,
                color: SemanticColor::Secondary,
                tabular_nums: false,
                ellipsis: true,
            },
            UiNode::Spacer,
        ];
        let tall = matches!(ctx.size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4);
        let xlarge_summary = ctx.size == WidgetSize::XLarge6x4 && ordered.len() <= WIDE_COLUMN_ROWS;
        // 4×4 或 6×4 長清單雙欄模式於標題列右側顯示完成數；6×4 摘要雙欄模式左欄已有巨字與進度條，不重複顯示
        if tall && !xlarge_summary && !done.is_empty() {
            title_area.push(Self::done_caption(done.len()));
        }

        // 根直欄內距比卡片內距少 `HEADER_LIFT`（讓「+」鈕與標題置中）；
        // 清單主體再包一層同量內距的直欄，四邊仍落在 16 DIP 內距線上
        let mut body_children = Vec::with_capacity(3);
        // 雲端同步狀態列（有已連結帳號或狀態訊息時才出現）
        if let Some(caption) = self.cloud_caption() {
            body_children.push(caption);
        }
        if tall {
            body_children.push(UiNode::divider());
        }
        body_children.push(self.body(ctx.size, &ordered, pending.len()));
        UiNode::VStack {
            gap: if tall { 4.0 } else { 2.0 },
            padding: ROOT_PADDING,
            children: vec![
                Self::header(title_area),
                UiNode::VStack {
                    gap: if tall { TALL_HEADER_GAP } else { 0.0 },
                    padding: HEADER_LIFT,
                    children: body_children,
                },
            ],
        }
    }
}

impl NotesWidget {
    /// 依尺寸與樣式排出清單主體（`ordered` 為依樣式排序、篩選後要列出的項目）。
    fn body(
        &self,
        size: WidgetSize,
        ordered: &[(usize, &TodoItem)],
        pending_count: usize,
    ) -> UiNode {
        let grid_style = self.style == NotesStyle::CompactGrid;
        let no_items = self.items.is_empty();
        let count = ordered.len();
        // 2×2 / 4×2 空清單：一行次要色說明，卡面不留白
        if self.items.is_empty() && matches!(size, WidgetSize::Small2x2 | WidgetSize::Medium4x2) {
            return UiNode::VStack {
                gap: 0.0,
                padding: 0.0,
                children: vec![UiNode::caption("沒有待辦事項", 13.0, false)],
            };
        }
        match size {
            WidgetSize::Small2x2 => Self::list_column(ordered, 3, 2.0, COMPACT_TEXT_SIZE),
            WidgetSize::Medium4x2 => {
                if grid_style || count > 3 {
                    Self::flow_two_columns(ordered, 3, 2.0, NARROW_BUDGET, COMPACT_TEXT_SIZE, false)
                } else {
                    Self::list_column(ordered, 3, 2.0, COMPACT_TEXT_SIZE)
                }
            }
            WidgetSize::Large4x4 => {
                if grid_style {
                    Self::flow_two_columns(
                        ordered,
                        TALL_ROWS,
                        TALL_ROW_GAP,
                        NARROW_BUDGET,
                        COMPACT_TEXT_SIZE,
                        true,
                    )
                } else {
                    // 由上往下排並以細分隔線區隔；項目少時於底緣收束完成進度條
                    self.tall_list(ordered, TALL_ROWS, no_items)
                }
            }
            WidgetSize::XLarge6x4 => {
                if count <= WIDE_COLUMN_ROWS {
                    // 項目 ≤ 6：Apple 提醒事項雙欄摘要版面（左大數字＋進度條｜右互動清單）
                    self.wide_summary_body(ordered, pending_count, no_items)
                } else {
                    // 項目多（7–12 項）：全寬雙欄＋垂直細分隔線，一次列出全部項目
                    let left_rows = count
                        .div_ceil(2)
                        .clamp(WIDE_SINGLE_COLUMN_MAX, WIDE_COLUMN_ROWS);
                    Self::flow_two_columns(
                        ordered,
                        left_rows,
                        TALL_ROW_GAP,
                        WIDE_BUDGET,
                        ROOMY_TEXT_SIZE,
                        true,
                    )
                }
            }
        }
    }
}

deskkit_sdk::export_widget!(NotesWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::ThemeMode;

    use super::*;

    #[test]
    fn adds_toggles_and_clears_notes_items() {
        let mut w = NotesWidget::default();
        assert!(w.on_init("[ ] 買牛奶\n[x] 寄信").is_ok());
        assert_eq!(w.len(), 2);

        assert!(w.on_action_with_payload("add_item", Some("完成 DeskKit 壓測")));
        assert_eq!(w.len(), 3);

        assert!(w.on_action("toggle:0"));
        assert!(w.on_action("clear_done"));
        assert_eq!(w.len(), 1);
        assert!(w.serialize_items().contains("買牛奶"));

        let ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
        assert!(matches!(w.on_render(&ctx), UiNode::VStack { .. }));
    }

    fn texts(flat: &[deskkit_sdk::FlatUiNode]) -> Vec<(String, SemanticColor)> {
        flat.iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Text { content, color, .. } => Some((content.clone(), *color)),
                _ => None,
            })
            .collect()
    }

    fn actions(flat: &[deskkit_sdk::FlatUiNode]) -> Vec<String> {
        flat.iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Button { action_id, .. } => Some(action_id.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn renders_plain_rows_with_overflow_hint_and_state_columns() {
        let mut w = NotesWidget::default();
        assert!(
            w.on_init("[x] 寄信\n[ ] 買牛奶\n[ ] 繳電費\n[ ] 訂車票\n[ ] 回覆郵件")
                .is_ok()
        );

        // 2x2：未完成優先，只放得下兩列時以「+N」提示其餘項目
        let small = FrameContext::for_size(WidgetSize::Small2x2, ThemeMode::Dark, 1.0);
        let flat = w.on_render(&small).to_flat_nodes();
        let small_texts = texts(&flat);
        // 標題固定為清單名稱（Quiet Glass §3.1 卡片標題次要色），不以狀態語當標題
        assert_eq!(
            small_texts[0],
            (TITLE.to_string(), SemanticColor::Secondary)
        );
        assert!(small_texts.contains(&("+3".to_string(), SemanticColor::Tertiary)));
        assert_eq!(actions(&flat), ["prompt_add", "toggle:1", "toggle:2"]);
        // 勾選鈕為純圖示，文字是獨立的純文字節點
        assert!(flat.iter().all(|n| match &n.kind {
            FlatNodeKind::Button {
                action_id,
                label,
                icon,
                ..
            } => action_id == "prompt_add" || (label.is_empty() && icon.is_some()),
            _ => true,
        }));

        // 6x4：6 項以內採雙欄摘要版面（左大數字＋進度條｜右互動清單），未完成在前、已完成（次要色）在後
        let xl = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        let xl_flat = w.on_render(&xl).to_flat_nodes();
        let xl_texts = texts(&xl_flat);
        assert!(xl_texts.contains(&("寄信".to_string(), SemanticColor::Secondary)));
        assert!(xl_texts.contains(&("買牛奶".to_string(), SemanticColor::Primary)));
        assert!(
            xl_flat
                .iter()
                .any(|n| matches!(n.kind, FlatNodeKind::Divider { vertical: true }))
        );
        assert!(
            xl_flat
                .iter()
                .any(|n| matches!(n.kind, FlatNodeKind::ProgressBar { .. }))
        );
        assert_eq!(
            actions(&xl_flat),
            [
                "prompt_add",
                "toggle:1",
                "toggle:2",
                "toggle:3",
                "toggle:4",
                "toggle:0"
            ]
        );
        // 新增入口只有標題列的「+」鈕（不再於清單末尾重複「新增項目」鈕）
        assert!(!xl_flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Button { label, .. } if label == "新增項目"
        )));
        // 仍有未完成項目時不顯示完成提示
        assert!(!xl_texts.iter().any(|(t, _)| t == "全部完成"));

        // 雙欄並排時過長文字預先截短，避免擠壓另一欄
        assert_eq!(NotesWidget::truncate_to_width("買牛奶", 6.5), "買牛奶");
        assert_eq!(
            NotesWidget::truncate_to_width("預約牙醫回診時間並確認保險", 6.5),
            "預約牙醫回…"
        );
    }

    /// 清單主體外層補內距的直欄（根節點下的直欄）。
    fn body_wrapper(flat: &[deskkit_sdk::FlatUiNode]) -> Option<u32> {
        flat.iter()
            .find(|n| matches!(n.kind, FlatNodeKind::VStack) && n.parent == Some(0))
            .map(|n| n.id)
    }

    /// 清單欄（根節點與外層補內距直欄以外的直欄）及其列數。
    fn columns_of(flat: &[deskkit_sdk::FlatUiNode]) -> Vec<usize> {
        let wrapper = body_wrapper(flat);
        flat.iter()
            .filter(|n| {
                matches!(n.kind, FlatNodeKind::VStack)
                    && n.parent.is_some()
                    && Some(n.id) != wrapper
            })
            .map(|col| flat.iter().filter(|n| n.parent == Some(col.id)).count())
            .collect()
    }

    #[test]
    fn tall_sizes_use_dividers_progress_bar_and_show_done_count_in_header() {
        let mut w = NotesWidget::default();
        assert!(w.on_init("[x] 寄信\n[x] 買牛奶\n[x] 繳電費").is_ok());

        // 4x4：標題列右側顯示「3 項已完成」（標題之後、「+」鈕之前）；
        // 6x4 摘要雙欄模式：由左欄大字與進度條呈現完成狀態，標題列不再重複顯示
        let large_flat = w
            .on_render(&FrameContext::for_size(
                WidgetSize::Large4x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        let all_large = texts(&large_flat);
        assert_eq!(
            all_large[1],
            ("3 項已完成".to_string(), SemanticColor::Secondary)
        );
        let done_idx = large_flat.iter().position(
            |n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "3 項已完成"),
        );
        let plus_idx = large_flat.iter().position(
            |n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == "prompt_add"),
        );
        assert!(done_idx < plus_idx);
        let parent_of = |idx: Option<usize>| {
            idx.and_then(|i| large_flat[i].parent)
                .and_then(|pid| large_flat.iter().find(|n| n.id == pid))
        };
        let title_cell = parent_of(done_idx).and_then(|row| row.parent);
        let plus_cell = parent_of(plus_idx).map(|cell| cell.id);
        let header_of = |cell: Option<u32>| {
            large_flat
                .iter()
                .find(|n| Some(n.id) == cell)
                .and_then(|n| n.parent)
        };
        assert!(header_of(title_cell).is_some());
        assert_eq!(header_of(title_cell), header_of(plus_cell));

        let xl_flat = w
            .on_render(&FrameContext::for_size(
                WidgetSize::XLarge6x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        assert!(!texts(&xl_flat).iter().any(|(t, _)| t == "3 項已完成"));

        for flat in [large_flat, xl_flat] {
            let all = texts(&flat);
            // 帶細分隔線與完成進度條收束版面，不出現空狀態插圖
            assert!(
                flat.iter()
                    .any(|n| matches!(n.kind, FlatNodeKind::Divider { .. }))
            );
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::ProgressBar { value_text, .. } if value_text == "3 / 3"
            )));
            assert!(!all.iter().any(|(t, _)| t.starts_with("全部完成")));
            assert!(
                !flat
                    .iter()
                    .any(|n| matches!(&n.kind, FlatNodeKind::Image { .. }))
            );
            assert_eq!(
                actions(&flat).iter().filter(|a| *a == "prompt_add").count(),
                1
            );
        }
    }

    #[test]
    fn tall_sizes_tighten_rows_and_split_columns_when_long() {
        let mut w = NotesWidget::default();
        let seven = (1..=7)
            .map(|i| format!("[ ] 項目 {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(w.on_init(&seven).is_ok());
        let large = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        let large_flat = w.on_render(&large).to_flat_nodes();
        assert_eq!(
            actions(&large_flat)
                .iter()
                .filter(|a| a.starts_with("toggle:"))
                .count(),
            7
        );
        assert_eq!(
            actions(&large_flat)
                .iter()
                .filter(|a| *a == "prompt_add")
                .count(),
            1
        );

        // 6x4 超過 6 項才切為全寬雙欄清單（每欄最多 6 列）
        let xl = FrameContext::for_size(WidgetSize::XLarge6x4, ThemeMode::Dark, 1.0);
        assert!(w.on_init(&seven).is_ok());
        let xl_seven = w.on_render(&xl).to_flat_nodes();
        assert_eq!(columns_of(&xl_seven), [5, 2]);
        let twelve = (1..=12)
            .map(|i| format!("[ ] 項目 {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(w.on_init(&twelve).is_ok());
        assert_eq!(columns_of(&w.on_render(&xl).to_flat_nodes()), [6, 6]);
    }

    #[test]
    fn listed_items_never_show_the_finished_state() {
        let shows_finished = |w: &NotesWidget, size: WidgetSize| {
            let flat = w
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            texts(&flat).iter().any(|(t, _)| t.starts_with("全部完成"))
                || flat
                    .iter()
                    .any(|n| matches!(&n.kind, FlatNodeKind::Image { .. }))
        };
        let mut w = NotesWidget::default();
        // 清單有項目時（不論是否全部完成）各尺寸都只列清單，不顯示完成插圖或摘要
        for lines in [
            "[x] 寄信\n[x] 買牛奶",
            "[x] 一\n[x] 二\n[x] 三\n[x] 四",
            "[x] 寄信\n[ ] 買牛奶",
        ] {
            assert!(w.on_init(lines).is_ok());
            for size in [
                WidgetSize::Small2x2,
                WidgetSize::Medium4x2,
                WidgetSize::Large4x4,
                WidgetSize::XLarge6x4,
            ] {
                assert!(!shows_finished(&w, size), "{lines:?} {size:?}");
            }
        }

        // 2x2 / 4x2 不顯示完成數
        assert!(w.on_init("[x] 寄信").is_ok());
        let small = FrameContext::for_size(WidgetSize::Small2x2, ThemeMode::Dark, 1.0);
        assert!(
            texts(&w.on_render(&small).to_flat_nodes())
                .iter()
                .all(|(t, _)| !t.ends_with("項已完成"))
        );
    }

    #[test]
    fn empty_state_illustration_only_when_nothing_is_listed() {
        let mut w = NotesWidget::default();
        assert!(w.on_init("[x] 寄信\n[x] 買牛奶").is_ok());
        // 「只看未完成」樣式下全部完成：清單沒有可列出的項目，卡片中央顯示「全部完成」
        assert!(w.on_action("cycle_style"));
        assert!(w.on_action("cycle_style"));
        assert_eq!(w.style, NotesStyle::FocusTop);
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let flat = w
                .on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .to_flat_nodes();
            let all = texts(&flat);
            assert!(all.iter().any(|(t, _)| t == "全部完成"), "{size:?}");
            assert!(!all.iter().any(|(t, _)| t == "寄信"), "{size:?}");
        }
        // 清單為空：插圖與「沒有待辦事項」
        let mut empty = NotesWidget::default();
        assert!(empty.on_config_changed("").is_ok());
        let flat = empty
            .on_render(&FrameContext::for_size(
                WidgetSize::Large4x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes();
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Image { asset_id, .. } if asset_id.starts_with("icon:check")
        )));
        assert!(texts(&flat).iter().any(|(t, _)| t == "沒有待辦事項"));
    }

    #[test]
    fn empty_list_says_so_at_every_size() {
        // 空清單：大尺寸顯示「沒有待辦事項」，小尺寸也有一行說明
        let mut empty = NotesWidget::default();
        assert!(empty.on_config_changed("").is_ok());
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let all = texts(&empty.on_render(&ctx).to_flat_nodes());
            assert_eq!(all[0].0, TITLE);
            assert!(all.iter().any(|(t, _)| t == "沒有待辦事項"), "{size:?}");
        }
    }

    #[test]
    fn medium_never_emits_rows_that_do_not_fit_and_header_is_top_aligned() {
        // 4x2 內容高度 128 DIP：標題列 30 + 三列（28 DIP 列高、2 DIP 間距）剛好放滿，
        // 第四列與「新增項目」鈕都放不下，不得輸出任何節點
        for count in 0..=12_usize {
            let mut w = NotesWidget::default();
            let lines = (1..=count)
                .map(|i| format!("[ ] 項目 {i}"))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(w.on_config_changed(&lines).is_ok());
            assert_eq!(w.len(), count);
            for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
                let flat = w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Light, 1.0));
                // 根節點之下只有標題列與清單主體
                let top: Vec<_> = flat.iter().filter(|n| n.parent == Some(0)).collect();
                assert_eq!(top.len(), 2, "{size:?} {count}");
                // 標題列垂直置中：「+」鈕所在格恰為 30 DIP 寬（圓鍵），五格係數總和即列寬
                assert!(matches!(top[0].kind, FlatNodeKind::HStack));
                assert_eq!(top[0].style.align, deskkit_sdk::AlignMode::Center);
                let shares: Vec<f32> = flat
                    .iter()
                    .filter(|n| n.parent == Some(top[0].id))
                    .map(|n| n.style.flex_grow)
                    .collect();
                assert_eq!(shares.len(), 5);
                assert!((shares[3] - ADD_KEY_DIP).abs() < 0.01);
                let row_width = FrameContext::for_size(size, ThemeMode::Light, 1.0).width_dip
                    - 2.0 * ROOT_PADDING;
                assert!((shares.iter().sum::<f32>() - row_width).abs() < 0.01);
                // 根直欄內距 + 清單外層內距 = 16 DIP 卡片內距
                assert!((flat[0].style.padding + top[1].style.padding - CARD_PADDING).abs() < 0.01);
                // 每一欄最多三列；卡面上除了標題列的「+」之外沒有其他新增鈕
                assert!(columns_of(&flat).iter().all(|rows| *rows <= 3));
                assert!(
                    flat.iter()
                        .filter(|n| matches!(n.kind, FlatNodeKind::Button { .. }))
                        .all(|n| matches!(
                            &n.kind,
                            FlatNodeKind::Button { action_id, label, .. }
                                if label.is_empty()
                                    && (action_id == ADD_ACTION || action_id.starts_with("toggle:"))
                        ))
                );
                let toggles = flat
                    .iter()
                    .filter(|n| matches!(
                        &n.kind,
                        FlatNodeKind::Button { action_id, .. } if action_id.starts_with("toggle:")
                    ))
                    .count();
                let limit = if size == WidgetSize::Medium4x2 { 6 } else { 3 };
                assert!(toggles <= limit, "{size:?} {count}: {toggles}");
            }
        }
    }

    #[test]
    fn cloud_items_merge_after_local_and_toggle_writes_back() {
        let mut w = NotesWidget::default();
        let config = concat!(
            "[ ] 買牛奶\n",
            "todo_account_state=v1;g=connected;m=pending;a=none\n",
            "todo_state=v1;st=ok;at=1700000000;t=g~abc123~0~買蛋;t=m~xyz789~1~寄信",
        );
        assert!(w.on_init(config).is_ok());
        // 本機項目在前、雲端項目在後；雲端項目的完成狀態以線路為準
        assert_eq!(w.len(), 3);
        assert_eq!(w.items[0].text, "買牛奶");
        assert!(w.items[0].cloud.is_none());
        assert_eq!(w.items[1].text, "買蛋");
        assert_eq!(
            w.items[1].cloud,
            Some((TodoSource::Google, "abc123".to_string()))
        );
        assert!(!w.items[1].done);
        assert!(w.items[2].done);
        // 帳號連結狀態解析
        assert_eq!(w.accounts.google, AccountLink::Connected);
        assert_eq!(w.accounts.microsoft, AccountLink::Pending);
        assert_eq!(w.accounts.apple, AccountLink::None);
        // 雲端項目勾選：本地翻轉完成狀態（回寫由 host_open_uri 發出）
        assert!(w.on_action("toggle:1"));
        assert!(w.items[1].done);
        // 雲端項目不寫入筆記持久化內容
        assert!(w.serialize_items().contains("買牛奶"));
        assert!(!w.serialize_items().contains("買蛋"));
        // 其他 Manifest 設定行不影響清單內容
        let mut w2 = NotesWidget::default();
        assert!(
            w2.on_init("[ ] 買牛奶\ngoogle_client_id=abc.apps.googleusercontent.com\napple_id=someone@icloud.com\n")
                .is_ok()
        );
        assert_eq!(w2.len(), 1);
        assert_eq!(w2.items[0].text, "買牛奶");
    }

    #[test]
    fn cloud_caption_shows_message_or_connected_accounts() {
        let render_large = |w: &NotesWidget| {
            w.on_render(&FrameContext::for_size(
                WidgetSize::Large4x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes()
        };
        // 同步訊息優先顯示
        let mut w = NotesWidget::default();
        assert!(
            w.on_init("[ ] 買牛奶\ntodo_state=v1;st=err;msg=同步失敗，請稍後再試\n")
                .is_ok()
        );
        assert!(
            texts(&render_large(&w))
                .iter()
                .any(|(t, _)| t == "同步失敗，請稍後再試")
        );
        // 無訊息但有已連結帳號：顯示來源清單
        let mut w2 = NotesWidget::default();
        assert!(
            w2.on_init("[ ] 買牛奶\ntodo_account_state=v1;g=connected;m=none;a=connected\n")
                .is_ok()
        );
        assert!(
            texts(&render_large(&w2))
                .iter()
                .any(|(t, _)| t == "雲端同步：Google、iCloud")
        );
        // 無任何雲端狀態：不顯示狀態列
        let mut w3 = NotesWidget::default();
        assert!(w3.on_init("[ ] 買牛奶").is_ok());
        assert!(
            !texts(&render_large(&w3))
                .iter()
                .any(|(t, _)| t.starts_with("雲端同步"))
        );
    }

    #[test]
    fn account_message_rendered_until_ttl_expires() {
        let render = |w: &NotesWidget| {
            w.on_render(&FrameContext::for_size(
                WidgetSize::Large4x4,
                ThemeMode::Dark,
                1.0,
            ))
            .to_flat_nodes()
        };
        // 新的帳號訊息優先顯示（例如憑證保存失敗的原因）
        let mut w = NotesWidget::default();
        assert!(w
            .on_init(
                "[ ] 買牛奶\ntodo_account_state=v1;g=connected;a=connected;at=1000;msg=iCloud 憑證保存失敗\n"
            )
            .is_ok());
        w.last_timestamp_ms = 1_010_000; // 訊息後 10 秒
        assert!(
            texts(&render(&w))
                .iter()
                .any(|(t, _)| t == "iCloud 憑證保存失敗")
        );
        // 超過 TTL（150 秒）後退回已連結帳號清單
        w.last_timestamp_ms = 1_200_000;
        let shown = texts(&render(&w));
        assert!(!shown.iter().any(|(t, _)| t == "iCloud 憑證保存失敗"));
        assert!(shown.iter().any(|(t, _)| t == "雲端同步：Google、iCloud"));
        // 下一次沒有附訊息的狀態推送：舊訊息失效
        let mut w2 = NotesWidget::default();
        assert!(
            w2.on_init("[ ] 買牛奶\ntodo_account_state=v1;g=connected;at=1000;msg=需要重新連結\n")
                .is_ok()
        );
        w2.last_timestamp_ms = 1_000_000;
        assert!(texts(&render(&w2)).iter().any(|(t, _)| t == "需要重新連結"));
        assert!(
            w2.on_config_changed("todo_account_state=v1;g=connected\n")
                .is_ok()
        );
        assert!(!texts(&render(&w2)).iter().any(|(t, _)| t == "需要重新連結"));
    }

    #[test]
    fn todo_host_actions_forward_to_host() {
        let mut w = NotesWidget::default();
        assert!(w.on_action("sync_todo"));
        assert!(w.on_action("connect_google"));
        assert!(w.on_action("disconnect_google"));
        assert!(w.on_action("connect_microsoft"));
        assert!(w.on_action("disconnect_microsoft"));
        assert!(w.on_action("connect_apple"));
        assert!(w.on_action("disconnect_apple"));
        assert!(!w.on_action("unknown_action"));
    }
}
