//! 帳號連結的唯讀狀態（給管理中心的「帳號」清單）。
//!
//! 「已連結」只看憑證是否真的存在，健康狀態只看最近一次同步的結果；這裡不回傳權杖、信箱或網址。
//! 連結與同步由各模組照常執行，只在開始、等待瀏覽器與結束時回報到這份登錄表；讀取端以
//! [`revision`] 判斷有沒有變化，不必每次都讀檔。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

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
    /// ChatGPT／Codex
    AiCodex,
    /// Claude
    AiClaude,
    /// Google Antigravity（鍵名沿用 `gemini`）
    AiGemini,
    /// `OpenRouter`
    AiOpenRouter,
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
    /// 全部帳號。
    pub const ALL: [Self; 9] = [
        Self::CalendarGoogle,
        Self::CalendarMicrosoft,
        Self::TodoGoogle,
        Self::TodoMicrosoft,
        Self::TodoApple,
        Self::AiCodex,
        Self::AiClaude,
        Self::AiGemini,
        Self::AiOpenRouter,
    ];

    /// 開始登入的宿主動作路徑（與卡片按鈕相同）。
    #[must_use]
    pub const fn connect_action(self) -> &'static str {
        match self {
            Self::CalendarGoogle => "calendar/connect?google",
            Self::CalendarMicrosoft => "calendar/connect?microsoft",
            Self::TodoGoogle => "todo/connect?google",
            Self::TodoMicrosoft => "todo/connect?microsoft",
            Self::TodoApple => "todo/connect?apple",
            Self::AiCodex => "ai/login?codex",
            Self::AiClaude => "ai/login?claude",
            Self::AiGemini => "ai/login?gemini",
            Self::AiOpenRouter => "ai/login?openrouter",
        }
    }

    /// 登出／中斷連結的宿主動作路徑。
    #[must_use]
    pub const fn disconnect_action(self) -> &'static str {
        match self {
            Self::CalendarGoogle => "calendar/disconnect?google",
            Self::CalendarMicrosoft => "calendar/disconnect?microsoft",
            Self::TodoGoogle => "todo/disconnect?google",
            Self::TodoMicrosoft => "todo/disconnect?microsoft",
            Self::TodoApple => "todo/disconnect?apple",
            Self::AiCodex => "ai/logout?codex",
            Self::AiClaude => "ai/logout?claude",
            Self::AiGemini => "ai/logout?gemini",
            Self::AiOpenRouter => "ai/logout?openrouter",
        }
    }

    /// 立即更新的宿主動作路徑。
    #[must_use]
    pub const fn sync_action(self) -> &'static str {
        match self {
            Self::CalendarGoogle | Self::CalendarMicrosoft => "calendar/sync",
            Self::TodoGoogle | Self::TodoMicrosoft | Self::TodoApple => "todo/sync",
            Self::AiCodex | Self::AiClaude | Self::AiGemini | Self::AiOpenRouter => "ai/fetch",
        }
    }

    /// AI 用量的供應商鍵；其他帳號為 `None`。
    const fn ai_key(self) -> Option<&'static str> {
        match self {
            Self::AiCodex => Some("codex"),
            Self::AiClaude => Some("claude"),
            Self::AiGemini => Some("gemini"),
            Self::AiOpenRouter => Some("openrouter"),
            _ => None,
        }
    }

    /// 是否為 AI 用量帳號（登入、登出與抓取一次只能進行一項）。
    #[must_use]
    pub const fn is_ai(self) -> bool {
        self.ai_key().is_some()
    }

    /// 等待瀏覽器時能不能真的取消（AI 登入的等待迴圈沒有取消點）。
    #[must_use]
    pub const fn can_cancel(self) -> bool {
        matches!(
            self,
            Self::CalendarGoogle | Self::CalendarMicrosoft | Self::TodoGoogle | Self::TodoMicrosoft
        )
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
            Self::AiCodex | Self::AiClaude | Self::AiGemini | Self::AiOpenRouter => self
                .ai_key()
                .is_some_and(|key| ai_login::has_credential(key, data_dir)),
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
    /// 等 AI 模組空出來才登出
    QueuedLeave,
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
}

#[derive(Debug, Default)]
struct Registry {
    revision: u64,
    phases: BTreeMap<Key, Phase>,
    health: BTreeMap<Key, Health>,
    notices: BTreeMap<Key, (u64, String)>,
    failed_feeds: BTreeSet<u64>,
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
        let before = self.phases.len();
        self.phases
            .retain(|(account, _), phase| !(account.is_ai() && *phase == Phase::Leaving));
        self.revision += u64::from(self.phases.len() != before);
        if let Some(login) = self.ai_login.take() {
            self.revision += 1;
            if !login
                .account
                .has_credential(&login.package, &login.data_dir)
            {
                self.note((login.account, login.package), "登入沒有完成，請再試一次");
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
        Some(Phase::Leaving | Phase::QueuedLeave) => return AccountState::SigningOut,
        None => {}
    }
    let health = if let Some(provider) = account.ai_key() {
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

/// 執行 AI 帳號的登入或登出；用量抓取正在進行時先等它結束（直接派發會被略過）。
pub fn dispatch_ai_when_idle(
    account: Account,
    sign_out: bool,
    ctx: &crate::ActionContext<'_>,
    tx: &Sender<LiveUpdate>,
) {
    let path = if sign_out {
        account.disconnect_action()
    } else {
        account.connect_action()
    };
    if !ai_busy() {
        let _ = crate::dispatch(path, ctx, tx);
        return;
    }
    let queued = ConnectTrack::start(
        account,
        ctx.widget_id,
        if sign_out {
            Phase::QueuedLeave
        } else {
            Phase::Connecting
        },
    );
    let (package, instance) = (ctx.widget_id.to_string(), ctx.instance_key.to_string());
    let (config, connection) = (ctx.config.clone(), ctx.connection_config.clone());
    let (data_dir, perms) = (ctx.data_dir.to_path_buf(), ctx.host_actions.to_vec());
    let tx = tx.clone();
    crate::spawn_job("ai-queued", move || {
        let deadline = Instant::now() + QUEUE_TIMEOUT;
        while ai_busy() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        drop(queued);
        let ctx = crate::ActionContext {
            widget_id: &package,
            instance_key: &instance,
            config: &config,
            connection_config: &connection,
            data_dir: &data_dir,
            host_actions: &perms,
        };
        let _ = crate::dispatch(path, &ctx, &tx);
    });
}

/// 取消等待中的瀏覽器登入；回傳是否真的有東西可以取消。
#[must_use]
pub fn cancel(account: Account, package: &str) -> bool {
    let waiting = registry()
        .phases
        .get(&(account, package.to_string()))
        .is_some_and(|phase| *phase == Phase::Waiting);
    if waiting && account.can_cancel() {
        oauth::cancel_flow();
        return true;
    }
    false
}

/// 重新送出 AI 用量快取給一個實例（帳號由另一個實例變更之後）。
pub fn republish_ai(instance_key: &str, data_dir: &Path, tx: &Sender<LiveUpdate>) {
    ai_login::republish(tx, instance_key, data_dir);
}

/// 記下即將派發的 AI 動作：登入中的是哪個帳號、哪些帳號原本有憑證。
/// 回傳目前是否閒置（閒置時動作會被受理，接著呼叫 [`after_ai_dispatch`]）。
pub(crate) fn before_ai_dispatch(path: &str, data_dir: &Path) -> bool {
    if !path.trim_start().starts_with("ai/") {
        return false;
    }
    let busy = ai_login::busy();
    let linked: Vec<Account> = Account::ALL
        .into_iter()
        .filter(|a| a.is_ai() && a.has_credential("", data_dir))
        .collect();
    let mut reg = registry();
    reg.track_ai(busy);
    reg.ai_seen.extend(linked);
    !busy
}

/// AI 動作受理之後。
pub(crate) fn after_ai_dispatch(path: &str, package: &str, data_dir: &Path) {
    let path = path.trim();
    let mut reg = registry();
    if let Some(account) = Account::ALL
        .into_iter()
        .find(|a| a.is_ai() && a.connect_action() == path)
    {
        reg.notices.remove(&(account, package.to_string()));
        reg.ai_login = Some(AiLogin {
            account,
            package: package.to_string(),
            data_dir: data_dir.to_path_buf(),
            had_credential: account.has_credential(package, data_dir),
        });
    } else {
        // 使用者自己登出：不是授權失效
        for account in Account::ALL.into_iter().filter(|a| a.is_ai()) {
            if path == "ai/logout?all" || account.disconnect_action() == path {
                reg.ai_seen.remove(&account);
                reg.notices.remove(&(account, package.to_string()));
                reg.phases
                    .insert((account, package.to_string()), Phase::Leaving);
            }
        }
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

/// 使用者中斷連結：清除健康狀態與舊訊息。
pub(crate) fn record_disconnect(account: Account, package: &str) {
    let key = (account, package.to_string());
    let mut reg = registry();
    reg.health.remove(&key);
    reg.notices.remove(&key);
    reg.revision += 1;
}

/// 一次同步完成：各帳號的結果與各訂閱網址是否成功。
pub(crate) fn record_sync(package: &str, accounts: &[(Account, Health)], feeds: &[(u64, bool)]) {
    let mut reg = registry();
    for (account, health) in accounts {
        reg.health.insert((*account, package.to_string()), *health);
    }
    for (feed, ok) in feeds {
        if *ok {
            reg.failed_feeds.remove(feed);
        } else {
            reg.failed_feeds.insert(*feed);
        }
    }
    *reg.syncs.entry(package.to_string()).or_default() += 1;
    reg.revision += 1;
}

#[cfg(test)]
#[path = "accounts_tests.rs"]
mod tests;
