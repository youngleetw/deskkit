//! 帳號連結的唯讀狀態（給管理中心的「帳號」清單）。
//!
//! 「已連結」只看憑證是否真的存在，健康狀態只看最近一次同步的結果；這裡不回傳權杖、信箱或網址。
//! 連結與同步由各模組照常執行，只在開始、等待瀏覽器與結束時回報到這份登錄表；讀取端以
//! [`revision`] 判斷有沒有變化，不必每次都讀檔。
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use deskkit_common::account_services::{self, DeviceCode};

use crate::LiveUpdate;
use crate::ai_login;
use crate::calendar::oauth::{self, AuthError, Provider};
use crate::todo;

/// 一種可以連結的帳號。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Account {
    /// Google 日曆
    CalendarGoogle,
    /// Microsoft 365 行事曆
    CalendarMicrosoft,
    /// Google 工作
    TodoGoogle,
    /// Microsoft To Do
    TodoMicrosoft,
    /// iCloud 提醒事項
    TodoApple,
    /// AI 用量的服務（識別碼與供應商鍵相同，由 [`account_services`] 的目錄決定）
    Ai(&'static str),
}

/// 帳號目前的狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountState {
    /// 沒有連結
    NotLinked,
    /// 正在連線（準備登入、換取權杖或驗證密碼）
    Connecting,
    /// 等待使用者在瀏覽器完成登入
    WaitingBrowser,
    /// 已連結
    Linked,
    /// 授權已失效，需要重新登入
    NeedsSignIn,
    /// 已連結，但最近一次更新失敗
    Failed,
    /// 正在登出
    SigningOut,
}

impl Account {
    /// 目錄中全部服務的帳號（新增 AI 服務只要在目錄加一筆）。
    pub fn all() -> impl Iterator<Item = Self> {
        account_services::groups()
            .iter()
            .flat_map(|g| g.services)
            .filter_map(|s| Self::from_service(s.id))
    }

    /// 目錄裡的服務識別碼對應的帳號。
    #[must_use]
    pub fn from_service(id: &str) -> Option<Self> {
        Some(match id {
            "calendar_google" => Self::CalendarGoogle,
            "calendar_microsoft" => Self::CalendarMicrosoft,
            "todo_google" => Self::TodoGoogle,
            "todo_microsoft" => Self::TodoMicrosoft,
            "todo_apple" => Self::TodoApple,
            _ => {
                let group = account_services::groups()
                    .iter()
                    .find(|g| g.package == ai_login::WIDGET_ID)?;
                Self::Ai(group.service(id)?.id)
            }
        })
    }

    /// 開始登入的宿主動作路徑（與卡片按鈕相同）；沒有瀏覽器登入的帳號為 `None`。
    #[must_use]
    pub fn connect_action(self) -> Option<String> {
        let path = match self {
            Self::CalendarGoogle => "calendar/connect?google",
            Self::CalendarMicrosoft => "calendar/connect?microsoft",
            Self::TodoGoogle => "todo/connect?google",
            Self::TodoMicrosoft => "todo/connect?microsoft",
            Self::TodoApple => return None,
            Self::Ai(key) => return Some(format!("ai/login?{key}")),
        };
        Some(path.to_string())
    }

    /// 登出／中斷連結的宿主動作路徑。
    #[must_use]
    pub fn disconnect_action(self) -> String {
        let path = match self {
            Self::CalendarGoogle => "calendar/disconnect?google",
            Self::CalendarMicrosoft => "calendar/disconnect?microsoft",
            Self::TodoGoogle => "todo/disconnect?google",
            Self::TodoMicrosoft => "todo/disconnect?microsoft",
            Self::TodoApple => "todo/disconnect?apple",
            Self::Ai(key) => return format!("ai/logout?{key}"),
        };
        path.to_string()
    }

    /// 立即更新的宿主動作路徑。
    #[must_use]
    pub const fn sync_action(self) -> &'static str {
        match self {
            Self::CalendarGoogle | Self::CalendarMicrosoft => "calendar/sync",
            Self::TodoGoogle | Self::TodoMicrosoft | Self::TodoApple => "todo/sync",
            Self::Ai(_) => "ai/fetch",
        }
    }

    /// 是否為 AI 用量帳號（登入、登出與抓取一次只能進行一項）。
    #[must_use]
    pub const fn is_ai(self) -> bool {
        matches!(self, Self::Ai(_))
    }

    /// 使用這份設定時能不能登入：行事曆與待辦需要內建（或舊設定留下）的用戶端。
    #[must_use]
    pub fn sign_in_available(self, connection_config: &BTreeMap<String, String>) -> bool {
        let provider = match self {
            Self::CalendarGoogle => Provider::Google,
            Self::CalendarMicrosoft => Provider::Microsoft,
            Self::TodoGoogle => Provider::GoogleTasks,
            Self::TodoMicrosoft => Provider::MicrosoftTodo,
            Self::TodoApple => return false,
            Self::Ai(key) => return ai_login::supports(key),
        };
        oauth::client_config(provider, connection_config).is_ok()
    }

    pub(crate) const fn from_oauth(provider: Provider) -> Self {
        match provider {
            Provider::Google => Self::CalendarGoogle,
            Provider::Microsoft => Self::CalendarMicrosoft,
            Provider::GoogleTasks => Self::TodoGoogle,
            Provider::MicrosoftTodo => Self::TodoMicrosoft,
        }
    }

    /// 本機是否存有這個帳號的憑證（只看有沒有）。
    fn has_credential(self, package: &str, data_dir: &Path) -> bool {
        match self {
            Self::CalendarGoogle => oauth::is_connected(package, Provider::Google, data_dir),
            Self::CalendarMicrosoft => oauth::is_connected(package, Provider::Microsoft, data_dir),
            Self::TodoGoogle => oauth::is_connected(package, Provider::GoogleTasks, data_dir),
            Self::TodoMicrosoft => oauth::is_connected(package, Provider::MicrosoftTodo, data_dir),
            Self::TodoApple => todo::apple_connected(package, data_dir),
            Self::Ai(key) => ai_login::has_credential(key, data_dir),
        }
    }
}

/// 一次同步對某個帳號的結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Health {
    Ok,
    NeedsSignIn,
    Failed,
}

impl Health {
    pub(crate) const fn from_auth(err: &AuthError) -> Self {
        match err {
            AuthError::NeedsReconnect | AuthError::NotConnected => Self::NeedsSignIn,
            AuthError::Unavailable => Self::Failed,
        }
    }

    /// 由固定格式的錯誤（`HTTP 401`）判斷：憑證被拒絕才需要重新登入。
    pub(crate) fn from_error(reason: &str) -> Self {
        if is_auth_status(reason) {
            Self::NeedsSignIn
        } else {
            Self::Failed
        }
    }
}

fn is_auth_status(reason: &str) -> bool {
    matches!(reason, "HTTP 401" | "HTTP 403")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Connecting,
    Waiting,
    /// 正在登出
    Leaving,
}

type Key = (Account, String);

/// 等待 AI 模組空出來的上限（比登入的等待上限長）。
const QUEUE_TIMEOUT: Duration = Duration::from_secs(660);

/// 進行中的 AI 登入。
#[derive(Debug, Clone)]
struct AiLogin {
    account: Account,
    package: String,
    data_dir: PathBuf,
    /// 開始前是否已有憑證（重新登入）
    had_credential: bool,
    /// 使用者取消了：不算失敗
    cancelled: bool,
    /// 服務拒絕了這次登入：要顯示的原因
    refused: Option<&'static str>,
    /// 要在瀏覽器輸入的裝置代碼
    code: Option<DeviceCode>,
}

#[derive(Debug, Default)]
struct Registry {
    revision: u64,
    phases: BTreeMap<Key, Phase>,
    health: BTreeMap<Key, Health>,
    notices: BTreeMap<Key, (u64, String)>,
    failed_feeds: BTreeSet<u64>,
    /// 訂閱的行事曆名稱（已整理；只留在記憶體，下次同步會再取得）
    feed_names: BTreeMap<u64, String>,
    /// 各套件完成過的同步次數（行事曆與待辦）
    syncs: BTreeMap<String, u64>,
    ai_busy: bool,
    ai_login: Option<AiLogin>,
    /// 這次執行期間見過憑證的 AI 帳號：憑證後來不見又不是使用者登出，就是授權失效
    ai_seen: BTreeSet<Account>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    revision: 0,
    phases: BTreeMap::new(),
    health: BTreeMap::new(),
    notices: BTreeMap::new(),
    failed_feeds: BTreeSet::new(),
    feed_names: BTreeMap::new(),
    syncs: BTreeMap::new(),
    ai_busy: false,
    ai_login: None,
    ai_seen: BTreeSet::new(),
});

fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Registry {
    fn note(&mut self, key: Key, text: &str) {
        self.revision += 1;
        self.notices.insert(key, (self.revision, text.to_string()));
    }

    /// 跟上 AI 工作的開始與結束（AI 模組只有一個忙碌旗標）。
    fn track_ai(&mut self, busy: bool) {
        if busy != self.ai_busy {
            self.ai_busy = busy;
            self.revision += 1;
        }
        if busy {
            return;
        }
        if let Some(login) = self.ai_login.take() {
            self.revision += 1;
            if !login.cancelled
                && !login
                    .account
                    .has_credential(&login.package, &login.data_dir)
            {
                let text = login.refused.unwrap_or("登入沒有完成，請再試一次");
                self.note((login.account, login.package), text);
            }
        }
    }
}

/// 狀態版本號：任何連結、同步或登出讓狀態可能改變時遞增。
#[must_use]
pub fn revision() -> u64 {
    let busy = ai_login::busy();
    let mut reg = registry();
    reg.track_ai(busy);
    reg.revision
}

/// 指定套件的一個帳號目前的狀態（會讀憑證檔；版本號沒變時不必重讀）。
#[must_use]
pub fn state(account: Account, package: &str, data_dir: &Path) -> AccountState {
    let _ = revision();
    let linked = account.has_credential(package, data_dir);
    let mut reg = registry();
    let key = (account, package.to_string());
    match reg.phases.get(&key) {
        Some(Phase::Waiting) => return AccountState::WaitingBrowser,
        Some(Phase::Connecting) => return AccountState::Connecting,
        Some(Phase::Leaving) => return AccountState::SigningOut,
        None => {}
    }
    let health = if let Account::Ai(provider) = account {
        if let Some(login) = reg.ai_login.as_ref().filter(|l| l.account == account) {
            // 憑證剛寫入：登入已完成，正在抓第一次用量
            return if linked && !login.had_credential {
                AccountState::Connecting
            } else {
                AccountState::WaitingBrowser
            };
        }
        if linked {
            reg.ai_seen.insert(account);
            match ai_login::cached_status(provider, data_dir).as_deref() {
                Some("error") => Some(Health::Failed),
                Some("signed_out") => Some(Health::NeedsSignIn),
                _ => None,
            }
        } else if reg.ai_seen.contains(&account) {
            return AccountState::NeedsSignIn;
        } else {
            None
        }
    } else {
        reg.health.get(&key).copied()
    };
    match (linked, health) {
        (false, _) => AccountState::NotLinked,
        (true, None | Some(Health::Ok)) => AccountState::Linked,
        (true, Some(Health::NeedsSignIn)) => AccountState::NeedsSignIn,
        (true, Some(Health::Failed)) => AccountState::Failed,
    }
}

/// 最近一次登入失敗的說明（識別碼、可直接顯示的文字）；開始新的登入或登出後清除。
#[must_use]
pub fn notice(account: Account, package: &str) -> Option<(u64, String)> {
    registry()
        .notices
        .get(&(account, package.to_string()))
        .cloned()
}

/// 最近一次下載失敗的行事曆訂閱（[`deskkit_common::ics_sources::fingerprint`]）。
#[must_use]
pub fn failed_feeds() -> Vec<u64> {
    registry().failed_feeds.iter().copied().collect()
}

/// 已知的訂閱行事曆名稱（識別碼、可以直接顯示的名稱）。
#[must_use]
pub fn feed_names() -> Vec<(u64, String)> {
    let reg = registry();
    reg.feed_names
        .iter()
        .map(|(id, name)| (*id, name.clone()))
        .collect()
}

/// 暫停（`true`）或恢復（`false`）送出待辦小工具還沒存回帳號的修改：移除小工具後、還可以復原的期間使用。
///
/// 修改都保留，恢復後由下一次同步送出；已經送到一半的不會中斷。只在記憶體：程式重新啟動後不再暫停，
/// 要在小工具載入前決定復原或刪除。[`discard_unsaved_todo_edits`] 成功後自動恢復。
pub fn pause_todo_edits(package: &str, data_dir: &Path, paused: bool) {
    todo::pause_edits(package, data_dir, paused);
}

/// 刪除待辦小工具還沒存回帳號的修改（所有帳號），保留登入；之後不會再送出。
///
/// 它們依套件加密保存在 `secrets`，不在小工具自己的資料裡：刪除小工具的資料時要另外呼叫。
///
/// # Errors
/// 有檔案刪不掉（例如被其他程式鎖住）：這個套件維持暫停送出，可以再呼叫一次。暫停只在記憶體，
/// 重新啟動後要在小工具載入前再試。
pub fn discard_unsaved_todo_edits(package: &str, data_dir: &Path) -> Result<(), String> {
    todo::forget_edits(package, data_dir)
}

/// 套件是否有還沒存回帳號的待辦修改（所有帳號）；檔案讀不到時也算有。只讀取，不送出也不更動。
#[must_use]
pub fn has_unsaved_todo_edits(package: &str, data_dir: &Path) -> bool {
    todo::has_unsaved_edits(package, data_dir)
}

/// 指定套件完成過幾次同步（判斷「立即更新」做完了沒）。
#[must_use]
pub fn sync_count(package: &str) -> u64 {
    registry().syncs.get(package).copied().unwrap_or(0)
}

/// AI 用量是否有登入、登出或抓取正在進行（此時新的 AI 動作不會被受理）。
#[must_use]
pub fn ai_busy() -> bool {
    ai_login::busy()
}

/// AI 用量還要幾秒才能再抓一次（0＝現在就可以）。
#[must_use]
pub fn ai_fetch_wait_secs() -> u64 {
    ai_login::fetch_wait_secs()
}

/// 進行中的 AI 登入改用裝置代碼時，由登入流程回報要顯示的代碼（只顯示與複製，不需要輸入）。
///
/// 只收可列印的 ASCII，最多 32 個字元；其他內容不顯示。代碼隨這次登入結束而消失。
pub(crate) fn show_device_code(code: &str, prefilled: bool) {
    let code = code.trim();
    let valid = !code.is_empty() && code.len() <= 32 && code.chars().all(|c| c.is_ascii_graphic());
    let mut reg = registry();
    if let Some(login) = reg.ai_login.as_mut().filter(|_| valid) {
        login.code = Some(DeviceCode {
            text: code.to_string(),
            prefilled,
        });
        reg.revision += 1;
    }
}

/// 這個帳號正在等待使用者到瀏覽器輸入或核對的代碼。
#[must_use]
pub fn device_code(account: Account) -> Option<DeviceCode> {
    let reg = registry();
    let login = reg.ai_login.as_ref().filter(|l| l.account == account)?;
    login.code.clone()
}

/// 是否有登入正在進行：AI 帳號之間、行事曆與待辦帳號之間，同一時間都只能登入一個。
#[must_use]
pub fn sign_in_active(ai: bool) -> bool {
    let _ = revision();
    let reg = registry();
    let connecting = |((account, _), phase): (&Key, &Phase)| {
        account.is_ai() == ai && matches!(phase, Phase::Connecting | Phase::Waiting)
    };
    reg.phases.iter().any(connecting) || (ai && reg.ai_login.is_some())
}

/// 小工具送出的動作要登入需要先說明的服務時，回傳那個服務的識別碼：連結層不會執行它，
/// 宿主應改為開啟設定頁並顯示說明。
#[must_use]
pub fn notice_required(action_path: &str) -> Option<&'static str> {
    ai_login::notice_required(action_path)
}

/// 帳號介面要求的 AI 帳號操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiRequest {
    /// 登入
    SignIn {
        /// 使用者剛剛看過登入前的說明並選擇繼續（不需要說明的服務不看這個值）
        notice_accepted: bool,
    },
    /// 登出
    SignOut,
}

/// 執行 AI 帳號的登入或登出。
///
/// 登出立即執行，不必等進行中的抓取或登入：它們之後不會把權杖寫回來。登入則要等 AI 模組空出來；
/// 等不到時留下說明，不會無聲無息地消失。
pub fn dispatch_ai_when_idle(
    account: Account,
    request: AiRequest,
    ctx: &crate::ActionContext<'_>,
    tx: &Sender<LiveUpdate>,
) {
    let (path, accepted) = match request {
        AiRequest::SignOut => (Some(account.disconnect_action()), false),
        AiRequest::SignIn { notice_accepted } => (account.connect_action(), notice_accepted),
    };
    let Some(path) = path.filter(|p| accepted || notice_required(p).is_none()) else {
        return;
    };
    if crate::run_ai(&path, ctx, tx, accepted) != ai_login::Handled::Busy {
        return;
    }
    let queued = ConnectTrack::begin(account, ctx.widget_id);
    let (package, instance) = (ctx.widget_id.to_string(), ctx.instance_key.to_string());
    let (config, connection) = (ctx.config.clone(), ctx.connection_config.clone());
    let (data_dir, perms) = (ctx.data_dir.to_path_buf(), ctx.host_actions.to_vec());
    let tx = tx.clone();
    crate::spawn_job("ai-queued", move || {
        let deadline = Instant::now() + QUEUE_TIMEOUT;
        let ctx = crate::ActionContext {
            widget_id: &package,
            instance_key: &instance,
            config: &config,
            connection_config: &connection,
            data_dir: &data_dir,
            host_actions: &perms,
        };
        // 空出來的那一刻可能又被別的工作搶先：繼續等，直到真的開始或逾時
        while ai_busy() || crate::run_ai(&path, &ctx, &tx, accepted) == ai_login::Handled::Busy {
            if Instant::now() >= deadline {
                queued.finish(Err("正在更新用量，沒有開始登入，請稍後再試"));
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
}

/// 登出或中斷連結沒有完成時的說明。
pub(crate) const DISCONNECT_FAILED: &str = "登入資料刪不掉，沒有完成登出，請再試一次";

/// 開始登出 AI 帳號（`target` 是服務識別碼或 `all`）；結束時交給 [`end_ai_sign_out`]。
pub(crate) fn begin_ai_sign_out(target: &str, package: &str) -> Vec<ConnectTrack> {
    Account::all()
        .filter(|a| matches!(a, Account::Ai(id) if target == "all" || *id == target))
        .map(|account| {
            // 正在登入同一個帳號：一併取消
            let _ = cancel(account, package);
            ConnectTrack::leaving(account, package)
        })
        .collect()
}

/// AI 帳號登出結束。使用者自己登出的不算授權失效；沒有完成的留下說明。
pub(crate) fn end_ai_sign_out(
    tracks: Vec<ConnectTrack>,
    result: &Result<(), String>,
    data_dir: &Path,
) {
    // 只登出一個服務時，備份裡的副本刪不掉也算沒有完成
    let failed = result.is_err() && tracks.len() == 1;
    for track in tracks {
        let (account, package) = track.0.clone();
        if failed || account.has_credential(&package, data_dir) {
            track.finish(Err(DISCONNECT_FAILED));
        } else {
            registry().ai_seen.remove(&account);
        }
    }
}

/// 進行中的 AI 登入被服務拒絕：結束時顯示這個原因。
pub(crate) fn ai_sign_in_refused(reason: &'static str) {
    if let Some(login) = registry().ai_login.as_mut() {
        login.refused = Some(reason);
    }
}

/// 一次用量更新是否被服務拒絕（`reason`）；同一個原因只提示一次。
pub(crate) fn ai_fetch_refused(service: &str, reason: Option<&'static str>) {
    let Some(account) = Account::from_service(service) else {
        return;
    };
    let key = (account, ai_login::WIDGET_ID.to_string());
    let mut reg = registry();
    let shown = reg.notices.get(&key).map(|(_, text)| text.as_str());
    match reason {
        Some(reason) if shown != Some(reason) => reg.note(key, reason),
        None if shown == Some(ai_login::FETCH_REFUSED) => {
            reg.notices.remove(&key);
            reg.revision += 1;
        }
        _ => {}
    }
}

/// 取消等待中的瀏覽器登入；回傳是否真的有東西可以取消。
#[must_use]
pub fn cancel(account: Account, package: &str) -> bool {
    let mut reg = registry();
    if account.is_ai() {
        let Some(login) = reg.ai_login.as_mut().filter(|l| l.account == account) else {
            return false;
        };
        login.cancelled = true;
        ai_login::cancel_login();
        return true;
    }
    let waiting = reg.phases.get(&(account, package.to_string())) == Some(&Phase::Waiting);
    if waiting {
        oauth::cancel_flow();
    }
    waiting
}

/// 小工具解除安裝：不再記得它的帳號狀態。憑證不見是因為解除安裝，不是授權失效。
pub(crate) fn forget_package(package: &str) {
    let mut reg = registry();
    reg.health.retain(|(_, owner), _| owner != package);
    if package == ai_login::WIDGET_ID {
        reg.ai_seen.clear();
    }
    drop(reg);
    forget_notices(package);
}

/// 清掉這個小工具留下的登入訊息。
pub(crate) fn forget_notices(package: &str) {
    let mut reg = registry();
    reg.notices.retain(|(_, owner), _| owner != package);
    reg.revision += 1;
}

/// 帳號清單顯示的內容可能改變了。
pub(crate) fn touch() {
    registry().revision += 1;
}

/// 這個帳號有幾項待辦修改還沒存回去：登出會捨棄它們，要先告訴使用者。
#[must_use]
pub fn unsaved_edits(account: Account, package: &str, data_dir: &Path) -> usize {
    match account {
        Account::TodoGoogle => todo::unsaved_edits(package, Provider::GoogleTasks, data_dir),
        Account::TodoMicrosoft => todo::unsaved_edits(package, Provider::MicrosoftTodo, data_dir),
        _ => 0,
    }
}

/// 小工具載入時要知道的、還沒存回帳號的待辦修改（設定鍵、值）；沒有時為 `None`。
#[must_use]
pub fn unsaved_edits_state(package: &str, data_dir: &Path) -> Option<(&'static str, String)> {
    todo::pending_wire(package, data_dir).map(|wire| (deskkit_common::todo_wire::EDITS_KEY, wire))
}

/// 小工具載入時就要知道的帳號狀態（設定鍵、值）：本機已有連結的行事曆或待辦帳號。
///
/// 行事曆與待辦小工具看這個值決定要不要定期同步；沒有連結時為 `None`。
#[must_use]
pub fn linked_state(package: &str, data_dir: &Path) -> Option<(&'static str, String)> {
    let calendar = || {
        Some((
            "calendar_account_state",
            crate::calendar::linked_wire(package, data_dir)?,
        ))
    };
    let todo = || Some(("todo_account_state", todo::linked_wire(package, data_dir)?));
    calendar().or_else(todo)
}

/// 行事曆小工具要知道的一件事（設定鍵、值）：這個版本能不能登入 Google 或 Microsoft。
///
/// 小工具在沒有連結時據此顯示「請登入帳號」或「未連結行事曆」。不是行事曆套件時為 `None`。
#[must_use]
pub fn calendar_sign_in_state(
    package: &str,
    connection_config: &BTreeMap<String, String>,
) -> Option<(&'static str, &'static str)> {
    let group = account_services::groups()
        .iter()
        .find(|g| g.package == package)?;
    let calendars: Vec<Account> = group
        .services
        .iter()
        .filter_map(|s| Account::from_service(s.id))
        .filter(|a| matches!(a, Account::CalendarGoogle | Account::CalendarMicrosoft))
        .collect();
    if calendars.is_empty() {
        return None;
    }
    let available = calendars
        .iter()
        .any(|a| a.sign_in_available(connection_config));
    Some((
        "calendar_sign_in_state",
        if available { "available" } else { "none" },
    ))
}

/// 重新送出 AI 用量快取給一個實例（帳號由另一個實例變更之後）。
pub fn republish_ai(instance_key: &str, data_dir: &Path, tx: &Sender<LiveUpdate>) {
    ai_login::republish(tx, instance_key, data_dir);
}

/// 記下即將派發的 AI 動作之前哪些帳號有憑證。
pub(crate) fn before_ai_dispatch(path: &str, data_dir: &Path) {
    if !path.trim_start().starts_with("ai/") {
        return;
    }
    let busy = ai_login::busy();
    let linked: Vec<Account> = Account::all()
        .filter(|a| a.is_ai() && a.has_credential("", data_dir))
        .collect();
    let mut reg = registry();
    reg.track_ai(busy);
    reg.ai_seen.extend(linked);
}

/// 要排隊的 AI 動作（登入或更新）開始之後；登出見 [`begin_ai_sign_out`]。
pub(crate) fn after_ai_dispatch(path: &str, package: &str, data_dir: &Path) {
    let path = path.trim();
    let mut reg = registry();
    if let Some(account) =
        Account::all().find(|a| a.is_ai() && a.connect_action().as_deref() == Some(path))
    {
        reg.notices.remove(&(account, package.to_string()));
        reg.ai_login = Some(AiLogin {
            account,
            package: package.to_string(),
            data_dir: data_dir.to_path_buf(),
            had_credential: account.has_credential(package, data_dir),
            cancelled: false,
            refused: None,
            code: None,
        });
    }
    reg.ai_busy = true;
    reg.revision += 1;
}

/// 一次連結流程的 RAII 記錄：結束（含提早返回）時清除「連線中」。
pub(crate) struct ConnectTrack(Key);

impl ConnectTrack {
    pub(crate) fn begin(account: Account, package: &str) -> Self {
        Self::start(account, package, Phase::Connecting)
    }

    /// 開始登出（撤銷授權可能要連網）。
    pub(crate) fn leaving(account: Account, package: &str) -> Self {
        Self::start(account, package, Phase::Leaving)
    }

    fn start(account: Account, package: &str, phase: Phase) -> Self {
        let key = (account, package.to_string());
        let mut reg = registry();
        reg.phases.insert(key.clone(), phase);
        reg.notices.remove(&key);
        reg.revision += 1;
        Self(key)
    }

    /// 已開啟瀏覽器，等待使用者。
    pub(crate) fn waiting(&self) {
        let mut reg = registry();
        reg.phases.insert(self.0.clone(), Phase::Waiting);
        reg.revision += 1;
    }

    /// 流程結束。使用者自己取消不算失敗，不留訊息。
    pub(crate) fn finish(self, result: Result<&(), &str>) {
        let mut reg = registry();
        match result {
            Ok(()) => {
                reg.health.insert(self.0.clone(), Health::Ok);
            }
            Err(oauth::FLOW_CANCELLED) => {}
            Err(reason) => {
                let text = if is_auth_status(reason) {
                    "帳號或密碼不正確，請再確認一次"
                } else if reason.contains("HTTP") {
                    "服務暫時無法使用，請稍後再試"
                } else {
                    reason
                };
                reg.note(self.0.clone(), text);
            }
        }
    }
}

impl Drop for ConnectTrack {
    fn drop(&mut self) {
        let mut reg = registry();
        reg.phases.remove(&self.0);
        reg.revision += 1;
    }
}

/// 使用者中斷連結結束：清除健康狀態與舊訊息；沒有完成時留下說明。
pub(crate) fn end_disconnect(leaving: ConnectTrack, removed: &Result<(), String>) {
    if removed.is_err() {
        leaving.finish(Err(DISCONNECT_FAILED));
        return;
    }
    let mut reg = registry();
    reg.health.remove(&leaving.0);
    reg.notices.remove(&leaving.0);
    drop(reg);
    drop(leaving);
}

/// 一個訂閱網址的下載結果（識別碼見 [`deskkit_common::ics_sources::fingerprint`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FeedSync {
    /// 成功；`name` 為可以顯示的行事曆名稱
    Done { id: u64, name: Option<String> },
    /// 失敗：保留之前知道的名稱
    Failed { id: u64 },
}

/// 一次同步完成：各帳號的結果與各訂閱網址是否成功。
pub(crate) fn record_sync(package: &str, accounts: &[(Account, Health)], feeds: &[FeedSync]) {
    let mut reg = registry();
    for (account, health) in accounts {
        reg.health.insert((*account, package.to_string()), *health);
    }
    for feed in feeds {
        match feed {
            FeedSync::Done { id, name } => {
                reg.failed_feeds.remove(id);
                match name {
                    Some(name) => reg.feed_names.insert(*id, name.clone()),
                    None => reg.feed_names.remove(id),
                };
            }
            FeedSync::Failed { id } => {
                reg.failed_feeds.insert(*id);
            }
        }
    }
    *reg.syncs.entry(package.to_string()).or_default() += 1;
    reg.revision += 1;
}

#[cfg(test)]
#[path = "accounts_tests.rs"]
mod tests;
