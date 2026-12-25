//! 待辦清單連結：Google 工作、Microsoft To Do 與 iCloud 提醒事項（CalDAV）的讀取與完成狀態回寫。
//!
//! 宿主動作（由待辦小工具以 `deskkit-action://` 發出）：
//! - `todo/sync`：抓取所有已連結帳號的待辦項目並回寫 `todo_state`；`todo/sync?now` 為使用者按了
//!   「立即更新」，沒存成功的修改不等重試間隔；
//! - `todo/connect?google|microsoft`：以系統瀏覽器進行 `OAuth` 授權碼 + PKCE 連結；
//! - iCloud 提醒事項沒有瀏覽器登入，不再接受新的連結；舊版以 DPAPI 保存的應用程式密碼繼續用於同步，
//!   `todo/disconnect?apple` 刪除它；
//! - `todo/disconnect?google|microsoft|apple`：刪除保存的憑證；
//! - `todo/set_done?<src>~<handle>~<done>`：把單一項目的完成狀態回寫到帳號；
//! - `todo/edit?<src>~<handle>~<done>~<原標題>~<原到期日>~<新標題>~<新到期日>`：修改 Google 或 Microsoft
//!   項目的文字與到期日。先加密記下（[`outbox`]），再送出（[`write_back`]）；失敗的在之後的 `todo/sync` 重試；
//! - `todo/resolve?<src>~<handle>~<retry|mine|drop>`：使用者對沒有存成功的修改的決定。
//!
//! 回寫給小工具的只有項目資料（[`build_state_wire`]）、還沒存好的修改與帳號連結狀態（[`build_account_wire`]）；
//! 權杖、授權碼、用戶端密鑰與 iCloud 密碼不會出現在任何回寫或記錄中。
//!
//! 身分與權限：`sync` 需 Manifest 宣告 `todo.sync`，`connect` / `disconnect` 需 `todo.accounts`，
//! `set_done`、`edit`、`resolve` 需 `todo.write`。帳號憑證依**送出動作的小工具 ID** 分開保存
//! （`secrets/calendar-todo-google--<編碼後 ID>.bin` 等），一個小工具無法讀取、使用或刪除
//! 另一個小工具連結的帳號。iCloud 提醒事項走 CalDAV（無 `OAuth`）：帳密以 DPAPI 保存在
//! `todo-apple--<編碼後 ID>`。
#![forbid(unsafe_code)]

mod outbox;
mod todo_caldav;
mod write_back;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::Sender;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use deskkit_common::refresh;
use deskkit_common::todo_wire::{self, escape, unescape};

use self::outbox::{Choice, Fields, Outbox, Outcome};
use crate::accounts::{self, Account, ConnectTrack, Health};
use crate::calendar::oauth::{self, Provider};
use crate::calendar::time::{civil_from_days, parse_rfc3339};
use crate::http::{self, HttpRequest, percent_encode};
use crate::sync_gate::SyncGate;
use crate::{ActionContext, LiveUpdate, secret_store, spawn_job};

/// 回寫項目資料的設定鍵。
const STATE_KEY: &str = "todo_state";
/// 回寫帳號連結狀態的設定鍵。
const ACCOUNT_KEY: &str = todo_wire::ACCOUNTS_KEY;
/// iCloud 應用程式密碼的憑證名稱前綴（之後接 `--<編碼後的套件 ID>`）。
pub(crate) const APPLE_SECRET_PREFIX: &str = "todo-apple";
/// 卡面清單最多回寫的項目筆數。
const MAX_WIRE_TASKS: usize = 60;
/// 單一帳號在同步時保留的項目上限。
const MAX_FETCH_TASKS: usize = 100;
/// 標題的字元上限。
const MAX_TITLE_CHARS: usize = 80;
/// 可以修改的標題最長幾個字；更長的在服務端修改（與輸入框的上限相同）。
const MAX_EDIT_CHARS: usize = 500;
/// 完整標題的字元上限（Google 工作允許的最大長度）。
const MAX_FULL_TITLE_CHARS: usize = 1_024;
/// 沒有標題的項目顯示的文字。
const UNTITLED: &str = "（無標題）";
/// 修改之後等多久才送出：連續按「加一天」時只送最後的日期。
const SETTLE_DELAY: Duration = Duration::from_millis(1_200);
/// 訊息的字元上限。
const MAX_MESSAGE_CHARS: usize = 60;
/// 單一 HTTP 回應的大小上限（位元組）。
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

const GOOGLE_TASKS_HOST: &str = "tasks.googleapis.com";
const GRAPH_HOST: &str = "graph.microsoft.com";

/// 待辦項目的來源；回寫線路以單字元表示（`g` / `m` / `a`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Src {
    /// Google 工作
    Google,
    /// Microsoft To Do
    Microsoft,
    /// iCloud 提醒事項（CalDAV）
    Apple,
}

impl Src {
    const fn wire_char(self) -> char {
        match self {
            Self::Google => 'g',
            Self::Microsoft => 'm',
            Self::Apple => 'a',
        }
    }
}

/// 連結或中斷動作的目標帳號。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    /// 以 `OAuth` 連結的帳號（Google 工作或 Microsoft To Do）
    Provider(Provider),
    /// iCloud 提醒事項（CalDAV 帳密）
    Apple,
}

/// 解析 `todo/connect?…` 與 `todo/disconnect?…` 的目標參數。
fn target_for(arg: &str) -> Option<Target> {
    match arg.trim().to_ascii_lowercase().as_str() {
        "google" => Some(Target::Provider(Provider::GoogleTasks)),
        "microsoft" => Some(Target::Provider(Provider::MicrosoftTodo)),
        "apple" => Some(Target::Apple),
        _ => None,
    }
}

/// `todo/set_done` 的請求：來源、項目代碼與目標完成狀態。
#[derive(Debug, Clone, PartialEq, Eq)]
struct SetDoneRequest {
    /// 項目來源
    src: Src,
    /// 小工具原樣回傳的項目代碼（`<id>|<extra>`，兩段皆已 percent-encode）
    handle: String,
    /// 目標完成狀態
    done: bool,
}

/// 解析 `todo/set_done?<src>~<handle>~<done>` 的參數；格式錯誤時回傳 `None`。
fn parse_set_done(arg: &str) -> Option<SetDoneRequest> {
    let mut parts = arg.split('~');
    let src = match parts.next()?.trim() {
        "g" => Src::Google,
        "m" => Src::Microsoft,
        "a" => Src::Apple,
        _ => return None,
    };
    let handle = parts.next()?;
    let done = match parts.next()?.trim() {
        "1" => true,
        "0" => false,
        _ => return None,
    };
    if parts.next().is_some() || handle.is_empty() {
        return None;
    }
    Some(SetDoneRequest {
        src,
        handle: handle.to_string(),
        done,
    })
}

/// 完成狀態在各服務的寫法。
const fn status_value(provider: Provider, done: bool) -> &'static str {
    match (done, provider) {
        (true, _) => "completed",
        (false, Provider::MicrosoftTodo) => "notStarted",
        (false, _) => "needsAction",
    }
}

/// 可以修改內容的帳號：iCloud 只能讀取。
const fn editable_provider(src: &str) -> Option<Provider> {
    match src.as_bytes() {
        b"g" => Some(Provider::GoogleTasks),
        b"m" => Some(Provider::MicrosoftTodo),
        _ => None,
    }
}

fn valid_handle(handle: &str) -> bool {
    split_handle(handle).is_some_and(|(list, task)| valid_pct_part(list) && valid_pct_part(task))
}

/// `todo/edit` 的請求。
#[derive(Debug, Clone, PartialEq, Eq)]
struct EditRequest {
    provider: Provider,
    handle: String,
    done: bool,
    /// 使用者修改前看到的內容
    base: Fields,
    /// 使用者要的內容
    mine: Fields,
}

/// 解析 `todo/edit?…` 的參數；格式錯誤、空白或過長的標題、不存在的日期時回傳 `None`。
fn parse_edit(arg: &str) -> Option<EditRequest> {
    let parts: Vec<&str> = arg.split('~').collect();
    let [src, handle, done, base_title, base_due, title, due] = parts[..] else {
        return None;
    };
    let day = |text: &str| match text {
        "" => Some(None),
        text => write_back::parse_day(text).map(|_| Some(text.to_string())),
    };
    let base = Fields {
        title: unescape(base_title),
        due: day(base_due)?,
    };
    let mine = Fields {
        title: clean_title(&unescape(title)),
        due: day(due)?,
    };
    let fits = !mine.title.is_empty()
        && (mine.title == base.title || mine.title.chars().count() <= MAX_EDIT_CHARS);
    (fits && valid_handle(handle)).then_some(EditRequest {
        provider: editable_provider(src)?,
        handle: handle.to_string(),
        done: done == "1",
        base,
        mine,
    })
}

/// 解析 `todo/resolve?<src>~<handle>~<決定>` 的參數。
fn parse_resolve(arg: &str) -> Option<(Provider, &str, Choice)> {
    let parts: Vec<&str> = arg.split('~').collect();
    let [src, handle, choice] = parts[..] else {
        return None;
    };
    let choice = match choice {
        "retry" => Choice::Retry,
        "mine" => Choice::Mine,
        "drop" => Choice::Drop,
        _ => return None,
    };
    valid_handle(handle).then_some((editable_provider(src)?, handle, choice))
}

/// 一個待辦項目（同步結果）。
struct TodoTask {
    /// 來源
    src: Src,
    /// 小工具原樣回傳的項目代碼（`<id>|<extra>`，兩段皆已 percent-encode）
    handle: String,
    /// 是否已完成
    done: bool,
    /// 標題
    title: String,
    /// 到期日（本機時區的 `YYYYMMDD`）
    due: Option<String>,
    /// 重複的工作：不從這裡改日期
    repeats: bool,
}

/// 一個項目的完整標題：換行與連續空白合成一個空白。
fn full_title(item: &serde_json::Value) -> String {
    let title = clean_title(item.get("title").and_then(|v| v.as_str()).unwrap_or(""));
    if title.is_empty() {
        UNTITLED.to_string()
    } else {
        title
    }
}

/// 換行、控制字元與連續空白合成一個空白，並限制長度。
fn clean_title(raw: &str) -> String {
    let mut title = String::new();
    for word in raw.split(|c: char| c.is_whitespace() || c.is_control()) {
        if !word.is_empty() {
            if !title.is_empty() {
                title.push(' ');
            }
            title.push_str(word);
        }
    }
    if let Some((end, _)) = title.char_indices().nth(MAX_FULL_TITLE_CHARS) {
        title.truncate(end);
    }
    title
}

/// Microsoft 項目有重複規則；Google 的 API 不提供這項資訊。
fn repeats(item: &serde_json::Value) -> bool {
    item.get("recurrence").is_some_and(|rule| !rule.is_null())
}

/// `2026-12-25…` 開頭的日期換成 `YYYYMMDD`。
fn compact_date(text: &str) -> Option<String> {
    let date = text.get(..10)?;
    let digits: String = date.split('-').collect();
    (digits.len() == 8 && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

/// UTC 時刻落在本機的哪一天；`offset` 查詢某個 UNIX 毫秒的時差（分鐘）。
fn local_date(unix_secs: i64, offset: impl Fn(u64) -> Option<i32>) -> Option<String> {
    let ms = u64::try_from(unix_secs).ok()?.checked_mul(1_000)?;
    let local = unix_secs + i64::from(offset(ms)?) * 60;
    let (year, month, day) = civil_from_days(local.div_euclid(86_400));
    Some(format!("{year:04}{month:02}{day:02}"))
}

/// Google 工作的到期日：只有日期有意義，時間固定為 UTC 零時。
fn google_due(item: &serde_json::Value) -> Option<String> {
    compact_date(item.get("due")?.as_str()?)
}

/// Microsoft To Do 的到期日：以所選日期零時的 UTC 時刻表示，但零時是設定那天所在的時區，不一定是
/// 這台電腦現在的時區。時區介於 -12 到 +14 小時：UTC 10 點以前只可能是當天的零時，12 點以後只可能是
/// 隔天的零時；兩者都可能的 10 到 12 點才看這台電腦的時區。
fn microsoft_due(item: &serde_json::Value, offset: impl Fn(u64) -> Option<i32>) -> Option<String> {
    let due = item.get("dueDateTime")?;
    let text = due.get("dateTime")?.as_str()?;
    if due.get("timeZone").and_then(|v| v.as_str()) == Some("UTC") {
        let at = parse_rfc3339(&format!("{}Z", text.get(..19)?))?;
        let day = at.div_euclid(86_400) * 86_400;
        return match (at - day) / 60 {
            ..600 => local_date(day, |_| Some(0)),
            721.. => local_date(day + 86_400, |_| Some(0)),
            _ => local_date(at, offset),
        };
    }
    compact_date(text)
}

/// 清洗要回寫給小工具的文字：移除結構字元與控制字元、壓縮空白並限制長度。
fn sanitize(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    let mut pending_space = false;
    for ch in text.chars() {
        let mapped = match ch {
            ';' | '~' => ' ',
            c if c.is_control() || c.is_whitespace() || matches!(c, '\u{2028}' | '\u{2029}') => ' ',
            c => c,
        };
        if mapped == ' ' {
            pending_space = count > 0;
            continue;
        }
        let needed = usize::from(pending_space) + 1;
        if count + needed > max_chars {
            out.push('…');
            break;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(mapped);
        count += needed;
    }
    out
}

/// 組出 `todo_state` 線路字串：
/// `v1;st=<none|ok|partial|err>;at=<UNIX 秒>[;msg=<訊息>][;t=<src>~<handle>~<done>~<title>[~<到期日 YYYYMMDD>];…]`。
///
/// 可以修改的帳號另外附上 `;l=<src>~<handle>~<完整標題>`（清單上的標題被截短或改寫時）與
/// `;r=<src>~<handle>`（重複的工作）；舊版小工具會略過。
fn build_state_wire(tasks: &[TodoTask], status: &str, at: i64, message: Option<&str>) -> String {
    let mut wire = format!("v1;st={status};at={at}");
    if let Some(text) = message {
        let _ = write!(wire, ";msg={}", sanitize(text, MAX_MESSAGE_CHARS));
    }
    for task in tasks.iter().take(MAX_WIRE_TASKS) {
        let done = if task.done { '1' } else { '0' };
        let title = sanitize(&task.title, MAX_TITLE_CHARS);
        let _ = write!(
            wire,
            ";t={src}~{handle}~{done}~{title}",
            src = task.src.wire_char(),
            handle = task.handle,
        );
        if let Some(due) = &task.due {
            let _ = write!(wire, "~{due}");
        }
        if task.src == Src::Apple {
            continue;
        }
        let key = format!("{}~{}", task.src.wire_char(), task.handle);
        if task.title != title {
            let _ = write!(wire, ";l={key}~{}", escape(&task.title));
        }
        if task.repeats {
            let _ = write!(wire, ";r={key}");
        }
    }
    wire
}

/// 組出 `todo_account_state` 線路字串：
/// `v1;g=<none|pending|connected|error>;m=<…>;a=<…>[;at=<UNIX 秒>;msg=<訊息>]`。
fn build_account_wire(
    google: &str,
    microsoft: &str,
    apple: &str,
    message: Option<(i64, &str)>,
) -> String {
    let mut wire = format!("v1;g={google};m={microsoft};a={apple}");
    if let Some((at, text)) = message {
        let _ = write!(wire, ";at={at};msg={}", sanitize(text, MAX_MESSAGE_CHARS));
    }
    wire
}

fn now_utc_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

impl Target {
    const fn account(self) -> Account {
        match self {
            Self::Apple => Account::TodoApple,
            Self::Provider(provider) => Account::from_oauth(provider),
        }
    }
}

/// 一次背景工作所需的設定快照（不含任何權杖）。
struct Job {
    /// 套件 ID：帳號憑證以套件為單位共用（同一套件的多個實例連結同一個帳號）
    widget_id: String,
    /// 實例鍵：結果送回這個實例，同時進行中的同步也以實例為單位去重
    target: String,
    data_dir: PathBuf,
    config: BTreeMap<String, String>,
    tx: Sender<LiveUpdate>,
}

static SYNCING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// `SYNCING` 鍵的 RAII 清理：即使同步在工作執行緒內結束，鍵也會被移除，
/// 否則該小工具之後每次 `sync` 都會提前返回，直到應用程式重新啟動。
struct SyncingGuard(String);

impl Drop for SyncingGuard {
    fn drop(&mut self) {
        SYNCING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|id| id != &self.0);
    }
}

impl Job {
    fn send(&self, key: &str, value: String) {
        let _ = self.tx.send(LiveUpdate {
            widget_id: self.target.clone(),
            key: key.to_string(),
            value,
        });
    }

    /// iCloud 提醒事項密碼的保存名稱（DPAPI 加密）。
    fn apple_secret_name(&self) -> Option<String> {
        apple_secret_name(&self.widget_id)
    }

    fn apple_password(&self) -> Option<String> {
        let name = self.apple_secret_name()?;
        secret_store::load(&self.data_dir, &name)
    }

    fn account_label(connected: bool, failed: bool) -> &'static str {
        if !connected {
            "none"
        } else if failed {
            "error"
        } else {
            "connected"
        }
    }

    /// 三個帳號目前的連結狀態（本機檢查，不連網）。
    fn account_connected(&self) -> [bool; 3] {
        [
            oauth::is_connected(&self.widget_id, Provider::GoogleTasks, &self.data_dir),
            oauth::is_connected(&self.widget_id, Provider::MicrosoftTodo, &self.data_dir),
            match self.apple_secret_name() {
                Some(name) => secret_store::load(&self.data_dir, &name).is_some(),
                None => false,
            },
        ]
    }

    fn send_account(&self, failed: [bool; 3], message: Option<&str>) {
        let connected = self.account_connected();
        let labels: [&str; 3] = [
            Self::account_label(connected[0], failed[0]),
            Self::account_label(connected[1], failed[1]),
            Self::account_label(connected[2], failed[2]),
        ];
        let wire = build_account_wire(
            labels[0],
            labels[1],
            labels[2],
            message.map(|text| (now_utc_secs(), text)),
        );
        self.send(ACCOUNT_KEY, wire);
    }

    /// 連結進行中的提示狀態。
    fn send_pending(&self, provider: Provider, message: &str) {
        let connected = self.account_connected();
        let mut labels = [
            Self::account_label(connected[0], false),
            Self::account_label(connected[1], false),
            Self::account_label(connected[2], false),
        ];
        let slot = usize::from(provider == Provider::MicrosoftTodo);
        labels[slot] = "pending";
        let wire = build_account_wire(
            labels[0],
            labels[1],
            labels[2],
            Some((now_utc_secs(), message)),
        );
        self.send(ACCOUNT_KEY, wire);
    }

    /// 兩個可以修改的帳號的待存修改。
    fn outbox(&self, provider: Provider) -> Option<Outbox> {
        Outbox::new(&self.data_dir, &self.widget_id, provider)
    }

    /// 告訴小工具還有哪些修改沒存好。
    fn publish_edits(&self) {
        let wire = pending_wire(&self.widget_id, &self.data_dir);
        self.send(
            todo_wire::EDITS_KEY,
            wire.unwrap_or_else(|| "v1".to_string()),
        );
    }

    /// 送出現在該送的修改；`token` 每次取得權杖，`transport` 送出請求。
    fn save_edits(
        &self,
        provider: Provider,
        token: &dyn Fn() -> Result<String, String>,
        transport: write_back::Transport<'_>,
        zone: write_back::Zone<'_>,
    ) {
        /// 一次一個：同一筆修改不會同時送出兩次。
        static SAVING: Mutex<()> = Mutex::new(());
        let Some(outbox) = self.outbox(provider) else {
            return;
        };
        let _saving = SAVING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while outbox.has_due(now_utc_secs()) {
            // 先記下登入狀態再取權杖：兩者之間登出或換了帳號，`next` 就不會交出修改
            let epoch = outbox.epoch();
            let token = token();
            let Some(ticket) = outbox.next(epoch, now_utc_secs()) else {
                continue;
            };
            let outcome = token.map_or(Outcome::Failed { retry_after: None }, |token| {
                write_back::save(provider, &ticket.edit, &token, transport, zone)
            });
            outbox.settle(&ticket, outcome, &self.target, now_utc_secs());
        }
        outbox.flush();
    }

    /// 以保存的登入送出修改。
    fn save_edits_online(&self, provider: Provider) {
        write_back::with_local_zone(|zone| {
            self.save_edits(
                provider,
                &|| self.oauth_token(provider),
                &write_back::over_https,
                zone,
            );
        });
    }

    /// 依使用者按下的順序記下修改並立即回報，其餘在背景進行。
    fn start_edit(self, provider: Provider, change: impl FnOnce(&Outbox) -> u64) {
        let Some(outbox) = linked_outbox(&self.widget_id, provider, &self.data_dir) else {
            return self.publish_edits();
        };
        let serial = change(&outbox);
        self.publish_edits();
        spawn_job("todo-edit", move || self.edited(provider, serial));
    }

    /// 使用者剛改了內容或做了決定：立即寫入磁碟，等他停手再送出。
    fn edited(&self, provider: Provider, serial: u64) {
        let Some(outbox) = self.outbox(provider) else {
            return;
        };
        outbox.flush();
        std::thread::sleep(SETTLE_DELAY);
        if outbox.is_latest(serial) {
            self.save_edits_online(provider);
            self.publish_edits();
        }
    }

    /// 使用者按了「立即更新」：每個帳號一輪，連同還沒存好的修改。
    fn sync_by_user(&self) {
        /// 比小工具的最短間隔（10 秒）略短；重新載入的小工具會忘記自己的間隔。
        static PRESSED: SyncGate = SyncGate::new(Duration::from_secs(8));
        if !PRESSED.admit(&self.target) {
            return crate::report_refresh(&self.tx, &self.target, refresh::Outcome::TooSoon);
        }
        let linked = || {
            [Provider::GoogleTasks, Provider::MicrosoftTodo]
                .into_iter()
                .filter_map(|p| Some((p, linked_outbox(&self.widget_id, p, &self.data_dir)?)))
        };
        for (_, outbox) in linked() {
            outbox.retry_now(now_utc_secs());
        }
        if !self.sync() {
            // 沒有成功：使用者可以馬上再試
            PRESSED.release(&self.target);
        }
        // 按下時背景同步已經送過修改、正在抓取：剛排入的修改在這裡送出
        for (provider, outbox) in linked() {
            if outbox.has_due(now_utc_secs()) {
                self.save_edits_online(provider);
                self.publish_edits();
            }
        }
    }

    /// 同步一輪；全部帳號都失敗時為 `false`。已有一輪在進行時不重複，由那一輪回報結果。
    fn sync(&self) -> bool {
        {
            let mut active = SYNCING
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if active.contains(&self.target) {
                return true;
            }
            active.push(self.target.clone());
        }
        let _guard = SyncingGuard(self.target.clone());
        self.sync_now()
    }

    fn sync_now(&self) -> bool {
        let now = now_utc_secs();
        let mut tasks: Vec<TodoTask> = Vec::new();
        let mut attempted = 0_u32;
        let mut failed = 0_u32;
        let mut account_failed = [false; 3];
        let mut health: Vec<(Account, Health)> = Vec::new();

        for (slot, provider) in [Provider::GoogleTasks, Provider::MicrosoftTodo]
            .into_iter()
            .enumerate()
        {
            if !oauth::is_connected(&self.widget_id, provider, &self.data_dir) {
                continue;
            }
            attempted += 1;
            // 先送出還沒存好的修改，接著取回的內容就是最新的
            self.save_edits_online(provider);
            let mark = self.outbox(provider).map(|o| (o.mark(), o));
            let fetched = oauth::client_config(provider, &self.config)
                .map_err(|_| (Health::NeedsSignIn, "需要重新連結".to_string()))
                .and_then(|client| {
                    oauth::access_token(&self.widget_id, provider, &client, &self.data_dir)
                        .map_err(|err| (Health::from_auth(&err), "需要重新連結".to_string()))
                })
                .and_then(|token| {
                    match provider {
                        Provider::MicrosoftTodo => fetch_microsoft_tasks(&token),
                        _ => fetch_google_tasks(&token),
                    }
                    .map_err(|reason| (Health::from_error(&reason), reason))
                });
            let account = Account::from_oauth(provider);
            match fetched {
                Ok(mut found) => {
                    tasks.append(&mut found);
                    health.push((account, Health::Ok));
                    if let Some((mark, outbox)) = mark {
                        outbox.forget_saved(&self.target, mark);
                    }
                }
                Err((state, reason)) => {
                    health.push((account, state));
                    failed += 1;
                    account_failed[slot] = true;
                    tracing::debug!(provider = provider.label(), %reason, "待辦帳號同步失敗");
                }
            }
        }

        if let Some(password) = self.apple_password() {
            attempted += 1;
            if let Some(id) = clean_setting(&self.config, "apple_id") {
                match fetch_apple_tasks(&id, &password) {
                    Ok(mut found) => {
                        tasks.append(&mut found);
                        health.push((Account::TodoApple, Health::Ok));
                    }
                    Err(reason) => {
                        health.push((Account::TodoApple, Health::from_error(&reason)));
                        failed += 1;
                        account_failed[2] = true;
                        tracing::debug!(%reason, "iCloud 提醒事項同步失敗");
                    }
                }
            } else {
                health.push((Account::TodoApple, Health::NeedsSignIn));
                failed += 1;
                account_failed[2] = true;
            }
        }

        accounts::record_sync(&self.widget_id, &health, &[]);
        let message = (failed > 0).then_some("部分帳號連線失敗");
        let status = match (attempted, failed) {
            (0, _) => "none",
            (_, 0) => "ok",
            (a, f) if f >= a => "err",
            _ => "partial",
        };
        self.send(STATE_KEY, build_state_wire(&tasks, status, now, message));
        self.publish_edits();
        self.send_account(account_failed, None);
        crate::report_refresh(
            &self.tx,
            &self.target,
            if status == "err" {
                refresh::Outcome::Failed
            } else {
                refresh::Outcome::Done
            },
        );
        status != "err"
    }

    fn set_done(&self, request: &SetDoneRequest) {
        let result = match request.src {
            Src::Google => self.set_done_oauth(Provider::GoogleTasks, request),
            Src::Microsoft => self.set_done_oauth(Provider::MicrosoftTodo, request),
            Src::Apple => self.set_done_apple(request),
        };
        if let Err(message) = result {
            tracing::debug!(message, "待辦完成狀態回寫失敗");
            self.send_account([false; 3], Some(&message));
        }
    }

    /// Google 工作與 Microsoft To Do 的完成狀態回寫（`PATCH` 單一項目）。
    fn set_done_oauth(&self, provider: Provider, request: &SetDoneRequest) -> Result<(), String> {
        let (host, base) = match provider {
            Provider::MicrosoftTodo => (GRAPH_HOST, "/v1.0/me/todo/lists"),
            _ => (GOOGLE_TASKS_HOST, "/tasks/v1/lists"),
        };
        let Some((list, task)) = split_handle(&request.handle) else {
            return Err("項目代碼格式錯誤".to_string());
        };
        if !valid_pct_part(list) || !valid_pct_part(task) {
            return Err("項目代碼格式錯誤".to_string());
        }
        let path = format!("{base}/{list}/tasks/{task}");
        let status = status_value(provider, request.done);
        let body = format!(r#"{{"status":"{status}"}}"#);
        let token = self.oauth_token(provider)?;
        authorized_patch(host, &path, &token, body.as_bytes())
    }

    /// iCloud 提醒事項的完成狀態回寫：抓取整個行事曆、 flips STATUS 後 PUT 回去。
    fn set_done_apple(&self, request: &SetDoneRequest) -> Result<(), String> {
        let Some((calendar_pct, uid_pct)) = split_handle(&request.handle) else {
            return Err("項目代碼格式錯誤".to_string());
        };
        let Some(apple_id) = clean_setting(&self.config, "apple_id") else {
            return Err("缺少 Apple ID 設定".to_string());
        };
        let Some(password) = self.apple_password() else {
            return Err("iCloud 帳號尚未連結".to_string());
        };
        let Some(calendar_href) = todo_caldav::pct_decode(calendar_pct) else {
            return Err("行事曆代碼解碼失敗".to_string());
        };
        let Some(uid) = todo_caldav::pct_decode(uid_pct) else {
            return Err("項目代碼解碼失敗".to_string());
        };
        let auth = todo_caldav::basic_auth(&apple_id, &password);
        let body = todo_caldav::get_collection(todo_caldav::ICLOUD_HOST, &calendar_href, &auth)?;
        let updated = todo_caldav::flip_status(&body, &uid, request.done)
            .ok_or_else(|| "找不到對應的提醒事項".to_string())?;
        todo_caldav::put_collection(
            todo_caldav::ICLOUD_HOST,
            &calendar_href,
            &auth,
            updated.as_bytes(),
        )
    }

    fn oauth_token(&self, provider: Provider) -> Result<String, String> {
        let client =
            oauth::client_config(provider, &self.config).map_err(|_| "需要重新連結".to_string())?;
        oauth::access_token(&self.widget_id, provider, &client, &self.data_dir)
            .map_err(|_| "需要重新連結".to_string())
    }

    fn connect(&self, provider: Provider, track: ConnectTrack) {
        let client = match oauth::client_config(provider, &self.config) {
            Ok(client) => client,
            Err(message) => {
                track.finish(Err(&message));
                self.send_account([false; 3], Some(&message));
                return;
            }
        };
        let waiting = format!("請在瀏覽器登入 {}", provider.label());
        let on_waiting = || {
            track.waiting();
            self.send_pending(provider, &waiting);
        };
        // 重新登入的可能是另一個帳號：之前留下的修改要使用者確認才會送出
        let outbox = self.outbox(provider);
        if let Some(outbox) = &outbox {
            outbox.begin_change();
        }
        let result = oauth::run_connect(
            &self.widget_id,
            provider,
            &client,
            &self.data_dir,
            &on_waiting,
        );
        if let Some(outbox) = &outbox {
            outbox.end_sign_in(result.is_ok());
        }
        track.finish(result.as_ref().map_err(String::as_str));
        match result {
            Ok(()) => {
                let done = format!("{} 待辦帳號已連結", provider.label());
                self.send_account([false; 3], Some(&done));
                self.sync();
            }
            Err(message) => self.send_account([false; 3], Some(&message)),
        }
    }

    fn disconnect(&self, target: Target, leaving: ConnectTrack) {
        match target {
            Target::Apple => {
                let removed = self.apple_secret_name().map_or(Ok(()), |name| {
                    let copies = crate::credential_files::forget_everywhere(
                        &self.data_dir,
                        APPLE_SECRET_PREFIX,
                        &self.widget_id,
                    );
                    secret_store::delete(&self.data_dir, &name).and(copies)
                });
                accounts::end_disconnect(leaving, &removed);
                let done = match removed {
                    Ok(()) => "iCloud 提醒事項已中斷連結",
                    Err(_) => accounts::DISCONNECT_FAILED,
                };
                self.send_account([false; 3], Some(done));
                self.sync();
            }
            Target::Provider(provider) => {
                let outbox = self.outbox(provider);
                if let Some(outbox) = &outbox {
                    outbox.begin_change();
                }
                let removed = oauth::disconnect(&self.widget_id, provider, &self.data_dir);
                let dropped = outbox.map_or(0, |outbox| outbox.end_sign_out(removed.is_ok()));
                accounts::end_disconnect(leaving, &removed);
                let done = match removed {
                    Ok(()) if dropped > 0 => format!(
                        "{} 待辦帳號已中斷連結，捨棄 {dropped} 項沒存的修改",
                        provider.label()
                    ),
                    Ok(()) => format!("{} 待辦帳號已中斷連結", provider.label()),
                    Err(_) => accounts::DISCONNECT_FAILED.to_string(),
                };
                self.send_account([false; 3], Some(&done));
                self.sync();
            }
        }
    }
}

/// 本機已有連結時的帳號狀態（`todo_account_state` 的值）；都沒有連結時為 `None`。
pub(crate) fn linked_wire(widget_id: &str, data_dir: &Path) -> Option<String> {
    let label = |linked: bool| if linked { "connected" } else { "none" };
    let google = oauth::is_connected(widget_id, Provider::GoogleTasks, data_dir);
    let microsoft = oauth::is_connected(widget_id, Provider::MicrosoftTodo, data_dir);
    let apple = apple_connected(widget_id, data_dir);
    (google || microsoft || apple)
        .then(|| build_account_wire(label(google), label(microsoft), label(apple), None))
}

/// 還沒存回帳號的修改（[`todo_wire::EDITS_KEY`] 的值）；已連結的帳號都沒有時為 `None`。
pub(crate) fn pending_wire(widget_id: &str, data_dir: &Path) -> Option<String> {
    let mut wire = "v1".to_string();
    for provider in [Provider::GoogleTasks, Provider::MicrosoftTodo] {
        if let Some(outbox) = linked_outbox(widget_id, provider, data_dir) {
            outbox.write_wire(&mut wire);
        }
    }
    (wire != "v1").then_some(wire)
}

/// 已連結的帳號還有幾項修改沒存回去。
pub(crate) fn unsaved_edits(widget_id: &str, provider: Provider, data_dir: &Path) -> usize {
    linked_outbox(widget_id, provider, data_dir).map_or(0, |outbox| outbox.unsaved())
}

fn linked_outbox(widget_id: &str, provider: Provider, data_dir: &Path) -> Option<Outbox> {
    let outbox = Outbox::new(data_dir, widget_id, provider)?;
    oauth::is_connected(widget_id, provider, data_dir).then_some(outbox)
}

/// 這個套件每個能修改的帳號各一份待存修改；套件 ID 無效時沒有。
fn outboxes(widget_id: &str, data_dir: &Path) -> impl Iterator<Item = Outbox> {
    [Provider::GoogleTasks, Provider::MicrosoftTodo]
        .into_iter()
        .filter_map(|provider| Outbox::new(data_dir, widget_id, provider))
}

/// 刪除這個套件還沒存回帳號的修改；全部刪除後才恢復送出。
///
/// # Errors
/// 有檔案刪不掉：維持暫停，可以再試一次。
pub(crate) fn forget_edits(widget_id: &str, data_dir: &Path) -> Result<(), String> {
    pause_edits(widget_id, data_dir, true);
    let mut result = Ok(());
    for outbox in outboxes(widget_id, data_dir) {
        // 一個刪不掉時仍繼續刪另一個
        result = result.and(outbox.discard());
    }
    if result.is_ok() {
        pause_edits(widget_id, data_dir, false);
    }
    crate::accounts::touch();
    result
}

/// 這個套件是否有還沒存回帳號的修改（所有帳號）。
pub(crate) fn has_unsaved_edits(widget_id: &str, data_dir: &Path) -> bool {
    outboxes(widget_id, data_dir).any(|outbox| outbox.has_unsaved())
}

/// 暫停或恢復送出這個套件還沒存回帳號的修改。
pub(crate) fn pause_edits(widget_id: &str, data_dir: &Path, paused: bool) {
    for outbox in outboxes(widget_id, data_dir) {
        outbox.pause(paused);
    }
}

pub(crate) fn apple_secret_name(widget_id: &str) -> Option<String> {
    Some(format!(
        "{APPLE_SECRET_PREFIX}--{}",
        oauth::encode_widget_id_suffix(widget_id)?
    ))
}

/// 指定小工具是否已保存 iCloud 提醒事項的密碼（只看有沒有）。
pub(crate) fn apple_connected(widget_id: &str, data_dir: &Path) -> bool {
    apple_secret_name(widget_id).is_some_and(|name| secret_store::load(data_dir, &name).is_some())
}

/// 讀取設定值：去除首尾空白後不得為空，並限制長度。
fn clean_setting(config: &BTreeMap<String, String>, key: &str) -> Option<String> {
    let value = config.get(key)?;
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 512 {
        return None;
    }
    Some(trimmed.to_string())
}

/// 把項目代碼拆成兩段（`<id>|<extra>`）。
fn split_handle(handle: &str) -> Option<(&str, &str)> {
    let (first, rest) = handle.split_once('|')?;
    if rest.is_empty() || rest.contains('|') {
        return None;
    }
    Some((first, rest))
}

/// percent-encode 輸出字元集（`[A-Za-z0-9\-_.~%]`）以外的字元視為偽造的代碼。
fn valid_pct_part(part: &str) -> bool {
    !part.is_empty()
        && part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '%'))
}

/// 帶 Bearer 權杖的 `GET`；錯誤訊息不含回應內容。
fn authorized_get(host: &str, path: &str, token: &str) -> Result<String, String> {
    let bearer = format!("Bearer {token}");
    let headers = [
        ("Authorization", bearer.as_str()),
        ("Accept", "application/json"),
    ];
    let mut request = HttpRequest::get(host, path);
    request.headers = &headers;
    request.max_body_bytes = MAX_BODY_BYTES;
    let response = http::send(&request).map_err(|_| "連線失敗".to_string())?;
    if (200..300).contains(&response.status) {
        Ok(response.body)
    } else {
        Err(format!("HTTP {}", response.status))
    }
}

/// 帶 Bearer 權杖的 `PATCH`（JSON 本文）。
fn authorized_patch(host: &str, path: &str, token: &str, body: &[u8]) -> Result<(), String> {
    let bearer = format!("Bearer {token}");
    let headers = [
        ("Authorization", bearer.as_str()),
        ("Content-Type", "application/json"),
    ];
    let request = HttpRequest {
        method: "PATCH",
        host,
        path,
        headers: &headers,
        body: Some(body),
        max_body_bytes: MAX_BODY_BYTES,
        cancel: None,
    };
    let response = http::send(&request).map_err(|_| "連線失敗".to_string())?;
    if (200..300).contains(&response.status) {
        Ok(())
    } else {
        Err(format!("HTTP {}", response.status))
    }
}

/// 抓取 Google 工作的所有項目；單一清單失敗時跳過該清單。
fn fetch_google_tasks(token: &str) -> Result<Vec<TodoTask>, String> {
    let body = authorized_get(GOOGLE_TASKS_HOST, "/tasks/v1/users/@me/lists", token)?;
    let json: serde_json::Value =
        serde_json::from_str(&body).map_err(|_| "回應格式錯誤".to_string())?;
    let lists: &[serde_json::Value] = json
        .get("items")
        .and_then(|v| v.as_array())
        .map_or(&[], |v| v.as_slice());
    let mut tasks = Vec::new();
    for list in lists.iter().take(5) {
        if tasks.len() >= MAX_FETCH_TASKS {
            break;
        }
        let Some(list_id) = list.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let path = format!("/tasks/v1/lists/{}/tasks", percent_encode(list_id));
        let Ok(body) = authorized_get(GOOGLE_TASKS_HOST, &path, token) else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) else {
            continue;
        };
        let items: &[serde_json::Value] = json
            .get("items")
            .and_then(|v| v.as_array())
            .map_or(&[], |v| v.as_slice());
        for item in items {
            let Some(task_id) = item.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            let done = item.get("status").and_then(|v| v.as_str()) == Some("completed");
            tasks.push(TodoTask {
                src: Src::Google,
                handle: format!("{}|{}", percent_encode(list_id), percent_encode(task_id)),
                done,
                title: full_title(item),
                due: google_due(item),
                repeats: false,
            });
        }
    }
    Ok(tasks)
}

/// 抓取 Microsoft To Do 的所有項目；單一清單失敗時跳過該清單。
fn fetch_microsoft_tasks(token: &str) -> Result<Vec<TodoTask>, String> {
    let body = authorized_get(GRAPH_HOST, "/v1.0/me/todo/lists", token)?;
    let json: serde_json::Value =
        serde_json::from_str(&body).map_err(|_| "回應格式錯誤".to_string())?;
    let lists: &[serde_json::Value] = json
        .get("value")
        .and_then(|v| v.as_array())
        .map_or(&[], |v| v.as_slice());
    let mut tasks = Vec::new();
    for list in lists.iter().take(5) {
        if tasks.len() >= MAX_FETCH_TASKS {
            break;
        }
        let Some(list_id) = list.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let path = format!(
            "/v1.0/me/todo/lists/{}/tasks?$top=50",
            percent_encode(list_id)
        );
        let Ok(body) = authorized_get(GRAPH_HOST, &path, token) else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) else {
            continue;
        };
        let items: &[serde_json::Value] = json
            .get("value")
            .and_then(|v| v.as_array())
            .map_or(&[], |v| v.as_slice());
        for item in items {
            let Some(task_id) = item.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            let done = item.get("status").and_then(|v| v.as_str()) == Some("completed");
            tasks.push(TodoTask {
                src: Src::Microsoft,
                handle: format!("{}|{}", percent_encode(list_id), percent_encode(task_id)),
                done,
                title: full_title(item),
                due: microsoft_due(item, crate::local_time::offset_at),
                repeats: repeats(item),
            });
        }
    }
    Ok(tasks)
}

/// 抓取 iCloud 提醒事項（CalDAV）。
fn fetch_apple_tasks(apple_id: &str, password: &str) -> Result<Vec<TodoTask>, String> {
    let auth = todo_caldav::basic_auth(apple_id, password);
    todo_caldav::fetch_all(todo_caldav::ICLOUD_HOST, &auth)
}

/// 處理屬於本模組的宿主動作；非本模組路徑回傳 `false`。
pub(crate) fn handle(action_path: &str, ctx: &ActionContext<'_>, tx: &Sender<LiveUpdate>) -> bool {
    let Some(rest) = action_path.trim().strip_prefix("todo/") else {
        return false;
    };
    let (verb, arg) = rest.split_once('?').unwrap_or((rest, ""));
    if !matches!(
        verb,
        "sync" | "connect" | "disconnect" | "set_done" | "edit" | "resolve"
    ) {
        return false;
    }
    let required = match verb {
        "sync" => deskkit_common::host_actions::PERM_TODO_SYNC,
        "set_done" | "edit" | "resolve" => deskkit_common::host_actions::PERM_TODO_WRITE,
        _ => deskkit_common::host_actions::PERM_TODO_ACCOUNTS,
    };
    if !ctx.permits(required) {
        return true;
    }
    let job = Job {
        widget_id: ctx.widget_id.to_string(),
        target: ctx.instance_key.to_string(),
        data_dir: ctx.data_dir.to_path_buf(),
        // 用戶端憑證與 iCloud 帳密會決定連線目標與身分：只取宿主核可的連線設定；
        // 只保留本模組用得到的鍵
        config: ctx
            .connection_config
            .iter()
            .filter(|(key, _)| {
                matches!(
                    key.as_str(),
                    "google_client_id"
                        | "google_client_secret"
                        | "ms_client_id"
                        | "apple_id"
                        | "apple_app_password"
                )
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        tx: tx.clone(),
    };
    match verb {
        "sync" if arg == "now" => spawn_job("todo-sync", move || job.sync_by_user()),
        "sync" => spawn_job("todo-sync", move || {
            let _ = job.sync();
        }),
        "connect" => {
            // iCloud 沒有瀏覽器登入：不再接受新的連結（已連結的照常同步）
            if let Some(Target::Provider(provider)) = target_for(arg) {
                let track = ConnectTrack::begin(Account::from_oauth(provider), &job.widget_id);
                spawn_job("todo-connect", move || job.connect(provider, track));
            }
        }
        "disconnect" => {
            if let Some(target) = target_for(arg) {
                let leaving = ConnectTrack::leaving(target.account(), &job.widget_id);
                spawn_job("todo-disconnect", move || job.disconnect(target, leaving));
            }
        }
        "edit" => {
            if let Some(request) = parse_edit(arg) {
                job.start_edit(request.provider, |outbox| {
                    outbox.put(&request.handle, request.done, request.base, request.mine)
                });
            }
        }
        "resolve" => {
            if let Some((provider, handle, choice)) = parse_resolve(arg) {
                job.start_edit(provider, |outbox| outbox.resolve(handle, choice));
            }
        }
        _ => {
            if let Some(request) = parse_set_done(arg) {
                spawn_job("todo-set-done", move || job.set_done(&request));
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_done_parsing() {
        let request = parse_set_done("g~abc123%7Cdef456~1").unwrap();
        assert_eq!(request.src, Src::Google);
        assert_eq!(request.handle, "abc123%7Cdef456");
        assert!(request.done);
        let request = parse_set_done(" m ~ xyz | qwe ~ 0 ").unwrap();
        assert_eq!(request.src, Src::Microsoft);
        assert!(!request.done);
        assert_eq!(parse_set_done("x~abc~1"), None);
        assert_eq!(parse_set_done("g~abc~2"), None);
        assert_eq!(parse_set_done("g~~1"), None);
        assert_eq!(parse_set_done("g~abc~1~extra"), None);
    }

    #[test]
    fn target_mapping() {
        assert!(matches!(
            target_for("google"),
            Some(Target::Provider(Provider::GoogleTasks))
        ));
        assert!(matches!(
            target_for(" Microsoft "),
            Some(Target::Provider(Provider::MicrosoftTodo))
        ));
        assert!(matches!(target_for("apple"), Some(Target::Apple)));
        assert_eq!(target_for("yahoo"), None);
    }

    #[test]
    fn handle_validation() {
        assert_eq!(split_handle("abc|def"), Some(("abc", "def")));
        assert_eq!(split_handle("abc"), None);
        assert_eq!(split_handle("abc|def|ghi"), None);
        assert_eq!(split_handle("abc|"), None);
        assert!(valid_pct_part("abc-123_def.ghi~jkl%2Fx"));
        assert!(!valid_pct_part(""));
        assert!(!valid_pct_part("a b"));
        assert!(!valid_pct_part("a|b"));
    }

    #[test]
    fn state_wire_round_trip() {
        let tasks = [
            TodoTask {
                src: Src::Google,
                handle: "list1%40g|task1".to_string(),
                done: true,
                title: "買牛奶;買麵包".to_string(),
                due: Some("20261225".to_string()),
                repeats: false,
            },
            TodoTask {
                src: Src::Apple,
                handle: "cal%2Fhref|uid1".to_string(),
                done: false,
                title: "約 doctor ~ tomorrow".to_string(),
                due: None,
                repeats: false,
            },
        ];
        let wire = build_state_wire(&tasks, "partial", 1_700_000_000, Some("部分失敗"));
        assert!(wire.starts_with("v1;st=partial;at=1700000000;msg="));
        let records: Vec<&str> = wire
            .split(';')
            .filter(|field| field.starts_with("t="))
            .map(|field| &field[2..])
            .collect();
        assert_eq!(records.len(), 2);
        let first: Vec<&str> = records[0].split('~').collect();
        assert_eq!(first.len(), 5);
        assert_eq!(first[4], "20261225");
        assert_eq!(first[0], "g");
        assert_eq!(first[1], "list1%40g|task1");
        assert_eq!(first[2], "1");
        assert_eq!(first[3], "買牛奶 買麵包");
        let second: Vec<&str> = records[1].split('~').collect();
        assert_eq!(second.len(), 4);
        assert_eq!(second[0], "a");
        assert_eq!(second[2], "0");
        assert_eq!(second[3], "約 doctor tomorrow");
    }

    #[test]
    fn due_dates_are_local_days() {
        let google = serde_json::json!({ "due": "2026-12-25T00:00:00.000Z" });
        assert_eq!(google_due(&google).as_deref(), Some("20261225"));
        // 台北的 12/25 零時是 UTC 的 12/24 16:00
        let graph = serde_json::json!({ "dueDateTime": {
            "dateTime": "2026-12-24T16:00:00.0000000", "timeZone": "UTC"
        } });
        let taipei = |_| Some(480);
        assert_eq!(microsoft_due(&graph, taipei).as_deref(), Some("20261225"));
        let west = serde_json::json!({ "dueDateTime": {
            "dateTime": "2026-12-25T08:00:00.0000000", "timeZone": "UTC"
        } });
        assert_eq!(
            microsoft_due(&west, |_| Some(-480)).as_deref(),
            Some("20261225")
        );
        // 在別的時區設定的（出差、換了時區）：日期不變
        for here in [-480, 0, 60, 480, 780] {
            for task in [&graph, &west] {
                assert_eq!(
                    microsoft_due(task, |_| Some(here)).as_deref(),
                    Some("20261225"),
                    "{here}"
                );
            }
        }
        // UTC 11:00：紐西蘭夏令的隔天零時，或 UTC-11 的當天零時
        let pacific = serde_json::json!({ "dueDateTime": {
            "dateTime": "2026-12-24T11:00:00.0000000", "timeZone": "UTC"
        } });
        let on = |here| microsoft_due(&pacific, |_| Some(here));
        assert_eq!(on(780).as_deref(), Some("20261225"));
        assert_eq!(on(-660).as_deref(), Some("20261224"));
        let named = serde_json::json!({ "dueDateTime": {
            "dateTime": "2026-12-25T00:00:00.0000000", "timeZone": "Asia/Taipei"
        } });
        assert_eq!(microsoft_due(&named, taipei).as_deref(), Some("20261225"));
        for none in [
            serde_json::json!({}),
            serde_json::json!({ "due": "soon", "dueDateTime": { "dateTime": "x" } }),
        ] {
            assert_eq!(google_due(&none), None);
            assert_eq!(microsoft_due(&none, taipei), None);
        }
    }

    #[test]
    fn account_wire_format() {
        let wire = build_account_wire("none", "connected", "pending", Some((42, "測試")));
        assert_eq!(wire, "v1;g=none;m=connected;a=pending;at=42;msg=測試");
        let wire = build_account_wire("none", "none", "none", None);
        assert_eq!(wire, "v1;g=none;m=none;a=none");
    }

    #[test]
    fn each_service_gets_its_own_open_status() {
        assert_eq!(status_value(Provider::GoogleTasks, false), "needsAction");
        assert_eq!(status_value(Provider::MicrosoftTodo, false), "notStarted");
        for provider in [Provider::GoogleTasks, Provider::MicrosoftTodo] {
            assert_eq!(status_value(provider, true), "completed");
        }
    }

    #[test]
    fn sanitize_strips_structure_chars() {
        assert_eq!(sanitize("a;b~c\u{7}d", 80), "a b c d");
        assert_eq!(sanitize("一二三四五六七八九十", 3), "一二三…");
    }
}
