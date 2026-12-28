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
pub use crate::ai_login::{LocalSource, Quiet};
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
    /// 已連結，正在第一次取得用量
    ReadingUsage,
    /// 已連結
    Linked,
    /// 授權已失效，需要重新登入
    NeedsSignIn,
    /// 已連結，但最近一次更新失敗
    Failed,
    /// 已連結，但服務暫時不提供用量（拒絕或限流）
    NoUsage,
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

    /// 切換用量來源的動作路徑（只有帳號介面能用）。
    fn source_action(self, source: &str) -> Option<String> {
        match self {
            Self::Ai(key) => Some(format!("ai/{source}?{key}")),
            _ => None,
        }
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

    /// 使用者按了「立即更新」時的動作路徑。
    #[must_use]
    pub const fn sync_now_action(self) -> &'static str {
        match self {
            Self::Ai(_) => ai_login::FETCH_NOW,
            _ => self.sync_action(),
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

/// 開啟登入頁之後多久沒有結果，就提示可以怎麼做。
const HINT_AFTER: Duration = Duration::from_secs(60);
/// 開啟管理中心之前多久內的失敗仍然要說明。
const RECENT_NOTICE: Duration = Duration::from_secs(900);

/// 等待使用者在瀏覽器完成登入時的情況。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInWait {
    /// 剛開啟登入頁
    Fresh,
    /// 超過一分鐘沒有結果
    Slow,
    /// 登入頁帶回了錯誤或不能使用的結果；仍在等待
    PageError,
}

/// 登入頁的網址。含有這次登入的識別值：只留在記憶體，也不能印出來。
#[derive(Clone)]
struct PageUrl(String);

impl std::fmt::Debug for PageUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PageUrl")
    }
}

/// AI 登入進行到哪裡。
#[derive(Debug, Clone)]
enum Stage {
    /// 還沒開啟登入頁
    Preparing,
    /// 登入頁已開啟
    Waiting {
        since: Instant,
        wait: SignInWait,
        page: PageUrl,
    },
    /// 已收到授權，正在換取並保存登入資料
    Finishing,
    /// 登入完成，正在第一次取得用量；官方程式進行到第幾步（0：還沒開始）
    Reading { step: u8 },
}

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
    /// 登入失敗：要顯示的原因
    failed: Option<&'static str>,
    stage: Stage,
    /// 要在瀏覽器輸入的裝置代碼
    code: Option<DeviceCode>,
    /// 不是登入，而是第一次從官方程式讀取
    local: bool,
}

#[derive(Debug, Default)]
struct Registry {
    revision: u64,
    phases: BTreeMap<Key, Phase>,
    health: BTreeMap<Key, Health>,
    /// 識別碼、文字與時間
    notices: BTreeMap<Key, (u64, String, Instant)>,
    failed_feeds: BTreeSet<u64>,
    /// 訂閱的行事曆名稱（已整理；只留在記憶體，下次同步會再取得）
    feed_names: BTreeMap<u64, String>,
    /// 各套件完成過的同步次數（行事曆與待辦）
    syncs: BTreeMap<String, u64>,
    ai_busy: bool,
    ai_login: Option<AiLogin>,
    /// 等 AI 模組空出來的登入（識別碼、帳號）；只保留最新的一個
    ai_queued: Option<(u64, Account)>,
    /// 等待中的是從官方程式讀取，不是登入
    ai_queued_local: bool,
    /// 已經為這些帳號的官方程式開啟終端機登入，還沒讀到用量
    ai_terminals: BTreeSet<Account>,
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
    ai_queued: None,
    ai_queued_local: false,
    ai_terminals: BTreeSet::new(),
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
        self.notices
            .insert(key, (self.revision, text.to_string(), Instant::now()));
    }

    /// 跟上 AI 工作的開始與結束（AI 模組只有一個忙碌旗標）。
    fn track_ai(&mut self, busy: bool) {
        if busy != self.ai_busy {
            self.ai_busy = busy;
            self.revision += 1;
        }
        if busy {
            let slow = self
                .ai_login
                .as_mut()
                .and_then(|login| match &mut login.stage {
                    Stage::Waiting { since, wait, .. }
                        if *wait == SignInWait::Fresh && since.elapsed() >= HINT_AFTER =>
                    {
                        Some(wait)
                    }
                    _ => None,
                });
            if let Some(wait) = slow {
                *wait = SignInWait::Slow;
                self.revision += 1;
            }
            return;
        }
        if let Some(login) = self.ai_login.take() {
            self.revision += 1;
            // 重新登入失敗時原本的憑證可能還在：有原因就一定要說明
            let lost = || {
                !login
                    .account
                    .has_credential(&login.package, &login.data_dir)
            };
            let text = login
                .failed
                .or_else(|| lost().then_some("登入沒有完成，請再試一次"));
            if let Some(text) = text.filter(|_| !login.cancelled) {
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
            if matches!(login.stage, Stage::Reading { .. }) {
                return AccountState::ReadingUsage;
            }
            let waiting = matches!(login.stage, Stage::Waiting { .. });
            return if !waiting || (linked && !login.had_credential) {
                AccountState::Connecting
            } else {
                AccountState::WaitingBrowser
            };
        }
        if linked {
            reg.ai_seen.insert(account);
            let last = ai_login::LastFetch::of(provider, data_dir);
            // 從官方程式讀取時沒有「重新登入」：要做什麼寫在 [`detail`]
            let local = ai_login::local_program_in_use(provider, data_dir).is_some();
            match last.status.as_str() {
                "error" if !local && last.usage_denied().is_some() => {
                    return AccountState::NoUsage;
                }
                "error" => Some(Health::Failed),
                "signed_out" if !local => Some(Health::NeedsSignIn),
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
        .map(|(id, text, _)| (*id, text.clone()))
}

/// 這個帳號的說明是不是剛剛才發生：登入時關掉了管理中心，再打開時仍然看得到原因。
#[must_use]
pub fn notice_is_recent(account: Account, package: &str) -> bool {
    registry()
        .notices
        .get(&(account, package.to_string()))
        .is_some_and(|(_, _, at)| at.elapsed() < RECENT_NOTICE)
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

/// 這個 AI 帳號正在等待瀏覽器時的情況；登入頁還沒開啟或已收到授權時為 `None`。
#[must_use]
pub fn sign_in_wait(account: Account) -> Option<SignInWait> {
    let reg = registry();
    let login = reg.ai_login.as_ref().filter(|l| l.account == account)?;
    match &login.stage {
        Stage::Waiting { wait, .. } => Some(*wait),
        Stage::Preparing | Stage::Finishing | Stage::Reading { .. } => None,
    }
}

/// 再開啟一次等待中的登入頁（分頁關掉了或顯示錯誤）；回傳是否有登入頁可以開。
///
/// 開啟的是同一次登入的同一個網址：之前的分頁仍然有效，在哪一個完成都可以。
#[must_use]
pub fn reopen(account: Account) -> bool {
    let mut reg = registry();
    let Some(login) = reg.ai_login.as_mut().filter(|l| l.account == account) else {
        return false;
    };
    let key = (login.account, login.package.clone());
    let Stage::Waiting { since, wait, page } = &mut login.stage else {
        return false;
    };
    *since = Instant::now();
    *wait = SignInWait::Fresh;
    let url = page.0.clone();
    reg.revision += 1;
    drop(reg);
    ai_login::reopen_page(url, move |reason| registry().note(key, reason));
    true
}

/// 開始一次 AI 登入（工作執行緒開始之前）。
pub(crate) fn begin_ai_sign_in(service: &str, package: &str, data_dir: &Path, local: bool) {
    let Some(account) = Account::from_service(service) else {
        return;
    };
    let had_credential = account.has_credential(package, data_dir);
    let mut reg = registry();
    reg.notices.remove(&(account, package.to_string()));
    reg.ai_login = Some(AiLogin {
        account,
        package: package.to_string(),
        data_dir: data_dir.to_path_buf(),
        had_credential,
        cancelled: false,
        failed: None,
        stage: Stage::Preparing,
        code: None,
        local,
    });
    reg.ai_busy = true;
    reg.revision += 1;
}

/// 進行中的 AI 登入進到下一個階段。
fn set_stage(stage: Stage) {
    let mut reg = registry();
    if let Some(login) = reg.ai_login.as_mut() {
        login.stage = stage;
        reg.revision += 1;
    }
}

/// 進行中的 AI 登入已開啟登入頁。
pub(crate) fn ai_page_opened(url: &str) {
    set_stage(Stage::Waiting {
        since: Instant::now(),
        wait: SignInWait::Fresh,
        page: PageUrl(url.to_string()),
    });
}

/// 進行中的 AI 登入已收到授權。
pub(crate) fn ai_finishing() {
    set_stage(Stage::Finishing);
}

/// 登入已完成（或選擇了官方程式），正在第一次取得用量。
pub(crate) fn ai_reading() {
    set_stage(Stage::Reading { step: 0 });
}

/// 正在第一次讀取的官方程式進到下一步。
pub(crate) fn ai_reading_step(now: u8) {
    let mut reg = registry();
    if let Some(Stage::Reading { step }) = reg.ai_login.as_mut().map(|l| &mut l.stage) {
        *step = now;
        reg.revision += 1;
    }
}

/// 官方程式讀到用量了：它已經登入。
pub(crate) fn ai_signed_in(service: &str) {
    if let Some(account) = Account::from_service(service) {
        registry().ai_terminals.remove(&account);
    }
}

/// 剛登入的帳號已經有結果；AI 模組可能還在更新其他服務。
pub(crate) fn ai_sign_in_done() {
    let mut reg = registry();
    if reg.ai_login.take().is_some() {
        reg.revision += 1;
    }
}

/// 登入頁帶回了不能使用的結果。任何本機網頁都能造成這種情況：只改變提示，不結束登入。
pub(crate) fn ai_page_error() {
    let mut reg = registry();
    if let Some(Stage::Waiting { wait, .. }) = reg.ai_login.as_mut().map(|l| &mut l.stage) {
        if *wait != SignInWait::PageError {
            *wait = SignInWait::PageError;
            reg.revision += 1;
        }
    }
}

/// 進行中的 AI 登入是哪個服務（只用於記錄）。
pub(crate) fn ai_sign_in_service() -> &'static str {
    match registry().ai_login.as_ref().map(|l| l.account) {
        Some(Account::Ai(id)) => id,
        _ => "",
    }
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
    /// 不另外登入，改由這台電腦上的官方程式讀取（見 [`local_source`]）
    UseLocal,
    /// 從官方程式改回已保存的瀏覽器登入
    UseBrowser,
    /// 登出
    SignOut,
}

/// 這個帳號可以改用的官方程式；沒有時為 `None`。
/// 有沒有安裝以最近一次 [`find_local_programs`] 的結果為準，不查看其他磁碟。
#[must_use]
pub fn local_source(account: Account, data_dir: &Path) -> Option<LocalSource> {
    match account {
        Account::Ai(id) => ai_login::local_source(id, data_dir),
        _ => None,
    }
}

/// 帳號名稱下方的說明：從哪個官方程式讀取，或沒有用量的原因與可以怎麼做。只有固定文字。
#[must_use]
pub fn detail(account: Account, data_dir: &Path) -> Option<String> {
    let Account::Ai(id) = account else {
        return None;
    };
    let last = ai_login::LastFetch::of(id, data_dir);
    if let Some(program) = ai_login::local_program_in_use(id, data_dir) {
        if last.local_fault(id).is_some() {
            return Some(last.text().to_string());
        }
        return Some(ai_login::usage_line(id, data_dir).map_or_else(
            || format!("使用這台電腦上的 {program}"),
            |line| match ai_login::captured_text(id, data_dir) {
                Some(at) => format!("狀態列 {at}：{line}"),
                None => format!("來自 {program}：{line}"),
            },
        ));
    }
    if ai_login::takes_key(id) && ai_login::sign_in_saved(id, data_dir) {
        let line = ai_login::usage_line(id, data_dir);
        return line
            .map(|line| format!("已儲存金鑰・{line}"))
            .or_else(|| last.usage_denied().map(str::to_string));
    }
    last.usage_denied().map(str::to_string)
}

pub use ai_login::{KeyCheck, KeyState};

/// 檢查使用者貼上的 API 金鑰，可以使用才保存。
pub fn add_key(
    account: Account,
    secret: deskkit_common::SecretText,
    ctx: &crate::ActionContext<'_>,
    tx: &Sender<LiveUpdate>,
) {
    if let Account::Ai(id) = account {
        ai_login::add_key(id, secret, ctx, tx);
    }
}

/// 沒有辦法檢查金鑰（例如卡片已經移除）：在輸入金鑰的畫面說明原因。
pub fn refuse_key(account: Account, text: &str) {
    if let Account::Ai(id) = account {
        ai_login::refuse_key(id, text);
    }
}

/// 在背景重新尋找這台電腦上的官方程式；結果不同時版本號會改變（見 [`revision`]）。
pub fn find_local_programs(data_dir: &Path) {
    ai_login::find_local_programs(data_dir);
}

pub use ai_login::status_line::{
    StatusLinePreview, StatusLineRequest, StatusLineState, StatusLineView,
};

/// 主程式啟動時呼叫一次：開啟了「用 Claude Code 的狀態列更新用量」時，有新的數字就送給卡片。
pub fn start_status_line(data_dir: &Path, tx: &Sender<LiveUpdate>) {
    ai_login::status_line::start(data_dir, tx.clone());
}

/// 「用 Claude Code 的狀態列更新用量」目前的情況；不碰磁碟。
#[must_use]
pub fn status_line() -> StatusLineView {
    ai_login::status_line::view()
}

/// 查看、預覽、開啟或關閉狀態列；在背景執行，結果改變時 [`revision`] 會改變。
pub fn request_status_line(request: StatusLineRequest, data_dir: &Path) {
    ai_login::status_line::request(request, data_dir);
}

/// 這個小工具是否正在使用 Claude Code 的狀態列（解除安裝時會還原）。
#[must_use]
pub fn uses_status_line(package: &str, data_dir: &Path) -> bool {
    package == ai_login::WIDGET_ID && ai_login::status_line::in_use(data_dir)
}

/// 放棄還在檢查的金鑰。
pub fn cancel_key(account: Account) {
    if let Account::Ai(id) = account {
        ai_login::cancel_key(id);
    }
}

/// 最近一次檢查 API 金鑰的結果。
#[must_use]
pub fn key_check() -> Option<KeyCheck> {
    ai_login::key_check()
}

/// 開啟服務建立金鑰的頁面；網址只來自服務目錄。
#[must_use]
pub fn open_key_page(account: Account) -> bool {
    let Account::Ai(id) = account else {
        return false;
    };
    let mut services = account_services::groups().iter().flat_map(|g| g.services);
    let page = services.find(|s| s.id == id).and_then(|s| s.key);
    page.is_some_and(|key| ai_login::open_page(key.page).is_ok())
}

/// 使用者是否選擇從官方程式讀取這個帳號的用量（包含正要開始的第一次讀取）。
#[must_use]
pub fn reads_locally(account: Account, data_dir: &Path) -> bool {
    let starting = || {
        let reg = registry();
        let now = reg.ai_login.as_ref();
        now.is_some_and(|l| l.account == account && l.local)
            || (reg.ai_queued_local && reg.ai_queued.is_some_and(|(_, a)| a == account))
    };
    matches!(account, Account::Ai(id) if ai_login::local_program_in_use(id, data_dir).is_some())
        || starting()
}

/// 從官方程式讀取時，要使用者做的事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalNeed {
    /// 程式還沒登入
    SignIn,
    /// 已經為它開啟終端機，等使用者登入
    Return,
    /// 找不到程式
    Locate,
}

/// 官方程式需要使用者做什麼；讀取中或一切正常時為 `None`。
#[must_use]
pub fn local_need(account: Account, data_dir: &Path) -> Option<LocalNeed> {
    let Account::Ai(id) = account else {
        return None;
    };
    let reg = registry();
    if reg.ai_login.as_ref().is_some_and(|l| l.account == account) {
        return None;
    }
    let opened = reg.ai_terminals.contains(&account);
    drop(reg);
    let _ = ai_login::local_program_in_use(id, data_dir)?;
    match ai_login::LastFetch::of(id, data_dir).local_fault(id)? {
        ai_login::LocalFault::SignedOut if opened => Some(LocalNeed::Return),
        ai_login::LocalFault::SignedOut => Some(LocalNeed::SignIn),
        ai_login::LocalFault::Missing => Some(LocalNeed::Locate),
        _ => None,
    }
}

/// 第一次從官方程式讀取時進行到第幾步 `(目前, 全部)`。
#[must_use]
pub fn local_step(account: Account) -> Option<(u8, u8)> {
    let reg = registry();
    let login = reg.ai_login.as_ref()?;
    match login.stage {
        Stage::Reading { step } if login.account == account && login.local => Some((step, 3)),
        _ => None,
    }
}

/// 在看得到的終端機執行官方程式自己的登入（例如 `codex login`）。`DeskKit` 不讀取那個視窗的任何內容；
/// 使用者登入完再以 [`AiRequest::UseLocal`] 讀取。回傳是否已開啟。
#[must_use]
pub fn open_local_sign_in(account: Account, data_dir: &Path) -> bool {
    let Account::Ai(id) = account else {
        return false;
    };
    let opened = ai_login::open_local_sign_in(id, data_dir);
    if opened {
        let mut reg = registry();
        reg.ai_terminals.insert(account);
        reg.revision += 1;
    }
    opened
}

/// 使用者選了官方程式的檔案；成功時回傳它是哪個帳號的。
///
/// # Errors
/// 不是認得的程式，或無法保存（可以直接顯示的文字）。
pub fn set_local_program(picked: &Path, data_dir: &Path) -> Result<Account, String> {
    ai_login::set_local_program(picked, data_dir).map(Account::Ai)
}

/// 瀏覽器登入是否連續好幾次讀不到用量。
#[must_use]
pub fn keeps_failing(account: Account) -> bool {
    matches!(account, Account::Ai(id) if ai_login::keeps_failing(id))
}

/// 可以貼給協助者的診斷資料；不含帳號、權杖、檔案路徑與程式輸出。
#[must_use]
pub fn ai_diagnostics(data_dir: &Path) -> String {
    ai_login::diagnostics_report(data_dir)
}

/// 這個小工具是否正從使用者安裝的官方程式讀取（解除安裝的說明要提到那些程式不受影響）。
#[must_use]
pub fn uses_local_programs(package: &str, data_dir: &Path) -> bool {
    package == ai_login::WIDGET_ID && ai_login::uses_local_programs(data_dir)
}

/// 這個 AI 帳號有沒有保存瀏覽器登入（正在用官方程式讀取時也看得到）。
#[must_use]
pub fn sign_in_saved(account: Account, data_dir: &Path) -> bool {
    matches!(account, Account::Ai(id) if ai_login::sign_in_saved(id, data_dir))
}

/// 目前不該執行外部程式的原因；由宿主在送出 AI 動作之前更新。
static QUIET: Mutex<Option<Quiet>> = Mutex::new(None);

/// 告訴連結層現在是不是正在玩遊戲或省電：這段期間不執行官方程式（連網更新不受影響）。
pub fn set_quiet(quiet: Option<Quiet>) {
    *QUIET
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = quiet;
}

pub(crate) fn quiet() -> Option<Quiet> {
    *QUIET
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 執行 AI 帳號的登入或登出。
///
/// 登出立即執行，不必等進行中的抓取或登入：它們之後不會把權杖寫回來。登入見 [`queue_sign_in`]。
pub fn dispatch_ai_when_idle(
    account: Account,
    request: AiRequest,
    ctx: &crate::ActionContext<'_>,
    tx: &Sender<LiveUpdate>,
) {
    let (path, accepted) = match request {
        AiRequest::SignOut => (Some(account.disconnect_action()), false),
        AiRequest::SignIn { notice_accepted } => (account.connect_action(), notice_accepted),
        // 使用者剛剛在清單選的；小工具送出的同一個動作不會被接受
        AiRequest::UseLocal => (account.source_action("local"), true),
        AiRequest::UseBrowser => (account.source_action("browser"), true),
    };
    let Some(path) = path.filter(|p| accepted || notice_required(p).is_none()) else {
        return;
    };
    if crate::run_ai(&path, ctx, tx, accepted) == ai_login::Handled::Busy {
        queue_sign_in(account, path, ctx, tx, accepted);
    }
}

/// 這個動作要登入的 AI 帳號；其他動作為 `None`。
pub(crate) fn sign_in_target(action_path: &str) -> Option<Account> {
    let (name, service) = action_path.trim().split_once('?')?;
    Account::from_service(service.trim()).filter(|a| name == "ai/login" && a.is_ai())
}

/// AI 模組正在忙：空出來時立刻開始這個登入。
///
/// 還在等瀏覽器的登入視為已放棄（使用者可能關掉了那個分頁），直接取消讓出位置；正在抓取用量時
/// 等它結束，等不到就留下說明。只有最後一次要求的登入會開始。
pub(crate) fn queue_sign_in(
    account: Account,
    path: String,
    ctx: &crate::ActionContext<'_>,
    tx: &Sender<LiveUpdate>,
    accepted: bool,
) {
    let queued = ConnectTrack::begin(account, ctx.widget_id);
    let turn = {
        let mut reg = registry();
        if let Some(login) = reg
            .ai_login
            .as_mut()
            .filter(|l| matches!(l.stage, Stage::Preparing | Stage::Waiting { .. }))
        {
            login.cancelled = true;
            ai_login::cancel_login();
        }
        reg.revision += 1;
        let turn = (reg.revision, account);
        reg.ai_queued = Some(turn);
        reg.ai_queued_local = path.starts_with("ai/local?");
        turn
    };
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
        // 空出來的那一刻可能又被別的工作搶先：繼續等，直到真的開始、被取代或逾時
        loop {
            if registry().ai_queued != Some(turn) {
                return;
            }
            if !ai_busy() && crate::run_ai(&path, &ctx, &tx, accepted) != ai_login::Handled::Busy {
                break;
            }
            if Instant::now() >= deadline {
                queued.finish(Err("正在更新用量，沒有開始登入，請稍後再試"));
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let mut reg = registry();
        if reg.ai_queued == Some(turn) {
            reg.ai_queued = None;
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
            let mut reg = registry();
            reg.ai_seen.remove(&account);
            reg.ai_terminals.remove(&account);
        }
    }
}

/// 進行中的 AI 登入失敗：結束時顯示這個原因。
pub(crate) fn ai_sign_in_failed(reason: &'static str) {
    if let Some(login) = registry().ai_login.as_mut() {
        login.failed = Some(reason);
    }
}

/// 一次用量更新要說明的原因；成功（`None`）時收起之前的說明。同一個原因只提示一次。
pub(crate) fn ai_fetch_note(service: &str, reason: Option<&str>) {
    let Some(account) = Account::from_service(service) else {
        return;
    };
    let key = (account, ai_login::WIDGET_ID.to_string());
    let mut reg = registry();
    let shown = reg.notices.get(&key).map(|(_, text, _)| text.as_str());
    match reason {
        Some(reason) if shown != Some(reason) => reg.note(key, reason),
        None if shown.is_some_and(|text| {
            text == ai_login::FETCH_REFUSED || ai_login::is_quiet_text(text)
        }) =>
        {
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
        // 還在排隊的登入：不再開始
        let queued = reg.ai_queued.take_if(|(_, a)| *a == account).is_some();
        let Some(login) = reg.ai_login.as_mut().filter(|l| l.account == account) else {
            return queued;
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

/// AI 登入或更新開始之後；登入見 [`begin_ai_sign_in`]，登出見 [`begin_ai_sign_out`]。
pub(crate) fn after_ai_dispatch() {
    let busy = ai_login::busy();
    let mut reg = registry();
    reg.track_ai(busy);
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
