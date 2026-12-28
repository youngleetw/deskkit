//! 管理中心「帳號」清單的宿主端：把連結層的狀態整理成畫面用的資料，並執行使用者的操作。
//!
//! 登入、同步與登出都走連結層既有的動作路徑（與卡片上的按鈕相同），權杖不會離開連結層。
//! 管理中心開啟期間每輪都會詢問：只有連結層的版本號或用量快取檔改變時才重新讀取狀態。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant, SystemTime};

use deskkit_common::WidgetManifest;
use deskkit_common::account_services::{self, AccountGroup};
use deskkit_common::package::{PackageRegistry, PackageSource};
use deskkit_connect::accounts::{
    self as link, Account, AccountState, AiRequest, LocalNeed, Quiet, SignInWait,
    StatusLineRequest, StatusLineState,
};
use deskkit_connect::{ActionContext, LiveUpdate};
use deskkit_render::{
    ManagerAccountAction, ManagerAccountCommand, ManagerAccountNotice, ManagerAccountOffers,
    ManagerAccountPage, ManagerAccountState, ManagerAccountStatus, ManagerAccountsView,
    ManagerKeyCheck, ManagerKeyState, ManagerLocalNeed, ManagerLocalSource, ManagerSignInWait,
    ManagerStatusLine, ManagerStatusLinePreview, ManagerStatusLineState,
};
use deskkit_runtime::HostActionRequest;

use super::{ActiveWidget, load_widget_config_dpapi};

/// 多久看一次用量快取檔有沒有改變（卡片自己的定時更新）。
const CACHE_CHECK_GAP: Duration = Duration::from_secs(1);
/// 多久看一次官方程式裝好了沒（只查看磁碟，不執行；在背景執行緒）。
const PROGRAM_CHECK_GAP: Duration = Duration::from_secs(30);
/// 「立即更新」最多顯示多久的「連線中」。
const SYNC_TIMEOUT: Duration = Duration::from_secs(45);
/// 等待登入或登出完成、再更新其他卡片的上限。
const FOLLOW_UP_TIMEOUT: Duration = Duration::from_secs(660);

/// 服務識別碼對應的帳號（識別碼見 [`account_services`]）。
fn account_of(service: &str) -> Option<Account> {
    Account::from_service(service)
}

/// 套件的更新動作與它是否為 AI 用量。
fn sync_path(package: &str) -> Option<(&'static str, bool)> {
    let group = group(package)?;
    let account = account_of(group.services.first()?.id)?;
    Some((account.sync_now_action(), account.is_ai()))
}

fn group(package: &str) -> Option<&'static AccountGroup> {
    account_services::groups()
        .iter()
        .find(|g| g.package == package)
}

/// 卡片要求開啟的帳號頁。
#[derive(Debug, Clone, PartialEq, Eq)]
struct PageRequest {
    instance_key: String,
    page: Page,
}

/// 等待設定頁處理的要求（只留最新一筆；設定頁開啟後由 [`AccountDesk::query`] 取走）。
static PAGE_REQUEST: Mutex<Option<PageRequest>> = Mutex::new(None);

fn page_request() -> MutexGuard<'static, Option<PageRequest>> {
    PAGE_REQUEST.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 「新增帳號」：開啟這張卡片的設定頁。
const ADD_ACCOUNT_ACTION: &str = "ai/accounts";

/// 設定頁要顯示的內容。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    /// 「新增帳號」選單
    Add,
    /// 這個服務的登入前說明
    Notice(&'static str),
}

/// 這個動作要改由設定頁處理時，要顯示的內容。
fn page_for(action_path: &str) -> Option<Page> {
    if action_path.trim() == ADD_ACCOUNT_ACTION {
        return Some(Page::Add);
    }
    link::notice_required(action_path).map(Page::Notice)
}

/// 小工具送出的動作要先說明風險，或是要新增帳號時，改為要求開啟設定頁並回傳 `true`。
///
/// 只能在權限與「使用者點擊」檢查之後呼叫。這裡不會開始登入；連結層也不接受小工具直接開始這類登入。
pub fn open_page_for(widget: &ActiveWidget, action_path: &str) -> bool {
    let Some(page) = page_for(action_path) else {
        return false;
    };
    request_page(widget.id(), widget.package_id(), page);
    true
}

fn request_page(instance_key: &str, package: &str, page: Page) {
    // 只有官方的 AI 用量小工具有這個清單
    if group(package).is_some_and(|g| g.services.iter().any(|s| s.notice.is_some())) {
        *page_request() = Some(PageRequest {
            instance_key: instance_key.to_string(),
            page,
        });
    }
}

/// 有等待中的要求時，要開啟設定頁的實例。要求留給設定頁自己取走。
pub fn requested_page() -> Option<String> {
    page_request().as_ref().map(|r| r.instance_key.clone())
}

/// 告訴行事曆小工具這個版本能不能登入（桌面卡片與設定頁預覽共用）。
pub fn apply_sign_in_state(values: &mut BTreeMap<String, String>, manifest: &WidgetManifest) {
    if let Some((key, value)) = link::calendar_sign_in_state(&manifest.widget.id, values) {
        values.insert(key.to_string(), value.to_string());
    }
}

/// 載入設定時補上「能不能登入」與「已有連結的帳號」：小工具據此決定提示文字與要不要定期同步。
pub fn apply_linked_state(
    values: &mut BTreeMap<String, String>,
    manifest: &WidgetManifest,
    configs_dir: &Path,
) {
    if account_services::group_for(manifest).is_none() {
        return;
    }
    apply_sign_in_state(values, manifest);
    if let Some((key, value)) = configs_dir
        .parent()
        .and_then(|dir| link::linked_state(&manifest.widget.id, dir))
    {
        values.insert(key.to_string(), value);
    }
    let unsaved = configs_dir
        .parent()
        .and_then(|dir| link::unsaved_edits_state(&manifest.widget.id, dir));
    if let Some((key, value)) = unsaved {
        values.insert(key.to_string(), value);
    }
}

const fn view_state(state: AccountState) -> ManagerAccountState {
    match state {
        AccountState::NotLinked => ManagerAccountState::NotLinked,
        AccountState::Connecting => ManagerAccountState::Connecting,
        AccountState::WaitingBrowser => ManagerAccountState::WaitingBrowser,
        AccountState::ReadingUsage => ManagerAccountState::ReadingUsage,
        AccountState::Linked => ManagerAccountState::Linked,
        AccountState::NeedsSignIn => ManagerAccountState::NeedsSignIn,
        AccountState::Failed => ManagerAccountState::Failed,
        AccountState::NoUsage => ManagerAccountState::NoUsage,
        AccountState::SigningOut => ManagerAccountState::SigningOut,
    }
}

const fn view_wait(wait: SignInWait) -> ManagerSignInWait {
    match wait {
        SignInWait::Fresh => ManagerSignInWait::Fresh,
        SignInWait::Slow => ManagerSignInWait::Slow,
        SignInWait::PageError => ManagerSignInWait::PageError,
    }
}

const fn view_need(need: LocalNeed) -> ManagerLocalNeed {
    match need {
        LocalNeed::SignIn => ManagerLocalNeed::SignIn,
        LocalNeed::Return => ManagerLocalNeed::Return,
        LocalNeed::Locate => ManagerLocalNeed::Locate,
    }
}

/// Windows 省電模式目前是否開啟（主迴圈收到新的電池資料時更新）。
static BATTERY_SAVER: AtomicBool = AtomicBool::new(false);

pub fn set_battery_saver(on: bool) {
    BATTERY_SAVER.store(on, Ordering::Relaxed);
}

/// 送出 AI 動作之前：告訴連結層現在能不能執行官方程式（遊戲與省電時不能）。
pub fn update_quiet(action_path: &str) {
    if !action_path.trim_start().starts_with("ai/") {
        return;
    }
    link::set_quiet(if BATTERY_SAVER.load(Ordering::Relaxed) {
        Some(Quiet::BatterySaver)
    } else if deskkit_desktop::GameCheck::default().is_playing() {
        Some(Quiet::Game)
    } else {
        None
    });
}

/// 使用者點了卡片上的「立即更新」才算使用者要求的更新；小工具自己寫的不算。
pub fn mark_user_fetch(request: &HostActionRequest, user_gesture: bool) -> HostActionRequest {
    let HostActionRequest::OpenUri(uri) = request else {
        return request.clone();
    };
    let is_fetch = uri
        .strip_prefix(deskkit_common::HOST_ACTION_SCHEME)
        .is_some_and(|path| deskkit_common::host_actions::host_action_verb(path) == "ai/fetch");
    if !is_fetch {
        return request.clone();
    }
    let suffix = if user_gesture { "?now" } else { "" };
    let scheme = deskkit_common::HOST_ACTION_SCHEME;
    HostActionRequest::OpenUri(format!("{scheme}ai/fetch{suffix}"))
}

/// 執行操作需要的宿主狀態。
pub struct AccountEnv<'a> {
    pub widgets: &'a [ActiveWidget],
    pub registry: &'a PackageRegistry,
    pub configs_dir: &'a Path,
    pub tx: &'a mpsc::Sender<LiveUpdate>,
}

/// 一個實例的設定快照（可能沒有在桌面上）。
struct Instance {
    package: String,
    key: String,
    config: BTreeMap<String, String>,
    connection: BTreeMap<String, String>,
    host_actions: Vec<String>,
}

impl AccountEnv<'_> {
    fn data_dir(&self) -> Option<&Path> {
        self.configs_dir.parent()
    }

    fn instance(&self, package: &str, key: &str) -> Option<Instance> {
        let pkg = self.registry.get(package)?;
        let active = self.widgets.iter().find(|w| w.id() == key);
        let config = active.map_or_else(
            || load_widget_config_dpapi(self.configs_dir, &pkg.manifest, key),
            |w| w.config_values.clone(),
        );
        Some(self.snapshot(
            package,
            key,
            config,
            pkg.source,
            &pkg.manifest.permissions.host_actions,
        ))
    }

    fn snapshot(
        &self,
        package: &str,
        key: &str,
        config: BTreeMap<String, String>,
        source: PackageSource,
        host_actions: &[String],
    ) -> Instance {
        // 會拿去連線或當憑證的設定：與卡片送出動作時相同的規則
        let connection = deskkit_common::widget_config::connection_settings(
            &config,
            &deskkit_common::widget_config::user_set_keys(self.configs_dir, key),
            source,
        );
        Instance {
            package: package.to_string(),
            key: key.to_string(),
            config,
            connection,
            host_actions: host_actions.to_vec(),
        }
    }

    /// 各實例可以登入的服務（沒有內建也沒有存過用戶端的服務不提供）。
    fn offers(&self) -> Vec<ManagerAccountOffers> {
        let mut out = Vec::new();
        for group in account_services::groups() {
            // 還沒放到桌面上的套件以套件 ID 的設定為準
            let mut keys = self.siblings(group.package, group.package);
            keys.push(group.package.to_string());
            for key in keys {
                let Some(instance) = self.instance(group.package, &key) else {
                    continue;
                };
                let services = group
                    .services
                    .iter()
                    .filter(|s| s.sign_in)
                    .filter(|s| {
                        account_of(s.id).is_some_and(|a| a.sign_in_available(&instance.connection))
                    })
                    .map(|s| s.id.to_string())
                    .collect();
                out.push(ManagerAccountOffers {
                    instance_key: key,
                    services,
                });
            }
        }
        out
    }

    /// 桌面上同一個套件的其他實例。
    fn siblings(&self, package: &str, except: &str) -> Vec<String> {
        self.widgets
            .iter()
            .filter(|w| w.package_id() == package && w.id() != except)
            .map(|w| w.id().to_string())
            .collect()
    }
}

fn view_key_check(check: link::KeyCheck) -> ManagerKeyCheck {
    ManagerKeyCheck {
        id: check.id,
        service: check.service.to_string(),
        state: match check.state {
            link::KeyState::Checking => ManagerKeyState::Checking,
            link::KeyState::Added => ManagerKeyState::Added,
            link::KeyState::Refused(text) => ManagerKeyState::Refused(text),
        },
    }
}

/// 「用 Claude Code 的狀態列更新用量」要顯示的內容。
fn status_line() -> ManagerStatusLine {
    let line = link::status_line();
    ManagerStatusLine {
        state: match line.state {
            StatusLineState::Off => ManagerStatusLineState::Off,
            StatusLineState::On => ManagerStatusLineState::On,
            StatusLineState::Changed => ManagerStatusLineState::Changed,
            StatusLineState::Moved => ManagerStatusLineState::Moved,
        },
        captured: line.captured,
        message: line.message.map(str::to_string),
        preview: line.preview.map(|p| ManagerStatusLinePreview {
            id: p.id,
            path: p.path,
            before: p.before,
            helper: p.helper,
        }),
    }
}

/// 狀態列的操作：在背景執行，結果改變時連結層的版本號會改變。
const fn status_line_request(action: ManagerAccountAction) -> Option<StatusLineRequest> {
    match action {
        ManagerAccountAction::StatusLinePreview => Some(StatusLineRequest::Preview),
        ManagerAccountAction::StatusLineEnable => Some(StatusLineRequest::Enable),
        ManagerAccountAction::StatusLineDisable => Some(StatusLineRequest::Disable),
        _ => None,
    }
}

/// 可以改從官方程式讀取的服務。
fn local_sources(data_dir: &Path) -> Vec<ManagerLocalSource> {
    let services = account_services::groups().iter().flat_map(|g| g.services);
    services
        .filter_map(|s| {
            let source = link::local_source(account_of(s.id)?, data_dir)?;
            Some(ManagerLocalSource {
                service: s.id.to_string(),
                program: source.name.to_string(),
                found: source.found,
            })
        })
        .collect()
}

impl Instance {
    fn with_context<T>(&self, data_dir: &Path, run: impl FnOnce(&ActionContext<'_>) -> T) -> T {
        run(&ActionContext {
            widget_id: &self.package,
            instance_key: &self.key,
            config: &self.config,
            connection_config: &self.connection,
            data_dir,
            host_actions: &self.host_actions,
        })
    }
}

/// 使用者要求的更新：完成前顯示「連線中」。
struct Syncing {
    package: String,
    ai: bool,
    /// 開始時已完成的同步次數
    count: u64,
    until: Instant,
}

impl Syncing {
    fn done(&self, now: Instant) -> bool {
        now >= self.until
            || if self.ai {
                !link::ai_busy()
            } else {
                link::sync_count(&self.package) > self.count
            }
    }
}

/// 登入或登出完成後，讓同一個套件的其他卡片也跟著更新（帳號以套件為單位共用）。
struct FollowUp {
    account: Account,
    package: String,
    origin: String,
    until: Instant,
}

/// 帳號清單的宿主端狀態（管理中心開啟期間存在）。
#[derive(Default)]
pub struct AccountDesk {
    version: u64,
    view: ManagerAccountsView,
    source: Option<u64>,
    /// 已經讀取過一次
    loaded: bool,
    cache_stamp: Option<SystemTime>,
    cache_checked: Option<Instant>,
    syncing: Vec<Syncing>,
    follow_ups: Vec<FollowUp>,
    /// 已經處理過的登入失敗訊息
    link_notices: BTreeMap<Account, u64>,
    notice_seq: u64,
    /// 這台電腦上的官方程式與上次查看的時間
    local: Vec<ManagerLocalSource>,
    local_checked: Option<Instant>,
    /// 讀取 `offers` 時桌面上的實例
    instances: Vec<String>,
}

impl AccountDesk {
    /// 帳號狀態；與管理中心看過的版本相同時為 `None`。
    pub fn query(
        &mut self,
        known: u64,
        env: &AccountEnv<'_>,
    ) -> Option<(u64, ManagerAccountsView)> {
        if let Some(request) = page_request().take() {
            self.open_page(&request);
        }
        self.refresh(env, Instant::now());
        (self.version != known).then(|| (self.version, self.view.clone()))
    }

    /// 請設定頁切換到這個實例，並顯示登入前的說明或「新增帳號」選單。
    fn open_page(&mut self, request: &PageRequest) {
        self.notice_seq += 1;
        let view = ManagerAccountsView {
            page: Some(ManagerAccountPage {
                id: self.notice_seq,
                instance_key: request.instance_key.clone(),
                service: match request.page {
                    Page::Add => None,
                    Page::Notice(service) => Some(service.to_string()),
                },
            }),
            ..self.view.clone()
        };
        self.set_view(view);
    }

    fn refresh(&mut self, env: &AccountEnv<'_>, now: Instant) {
        let Some(data_dir) = env.data_dir() else {
            return;
        };
        let source = link::revision();
        let mut stale = self.source != Some(source);
        if self
            .cache_checked
            .is_none_or(|at| now.saturating_duration_since(at) >= CACHE_CHECK_GAP)
        {
            self.cache_checked = Some(now);
            let stamp = std::fs::metadata(data_dir.join("ai-usage.json"))
                .and_then(|m| m.modified())
                .ok();
            stale |= stamp != self.cache_stamp;
            self.cache_stamp = stamp;
        }
        if self
            .local_checked
            .is_none_or(|at| now.saturating_duration_since(at) >= PROGRAM_CHECK_GAP)
        {
            self.local_checked = Some(now);
            // 在背景執行緒尋找；結果不同時連結層的版本號會改變
            link::find_local_programs(data_dir);
            link::request_status_line(StatusLineRequest::Look, data_dir);
        }
        if stale {
            let local = local_sources(data_dir);
            self.local = local;
        }
        let instances: Vec<String> = env.widgets.iter().map(|w| w.id().to_string()).collect();
        if instances != self.instances {
            self.instances = instances;
            stale = true;
        }
        let running = self.syncing.len();
        self.syncing.retain(|s| !s.done(now));
        stale |= self.syncing.len() != running;
        if !stale {
            return;
        }
        let first = !std::mem::replace(&mut self.loaded, true);
        self.source = Some(source);
        self.rebuild(env, data_dir, first);
        self.follow_up(env, data_dir, now);
    }

    /// 重新讀取全部帳號的狀態；內容真的改變時才換版本。
    fn rebuild(&mut self, env: &AccountEnv<'_>, data_dir: &Path, first: bool) {
        let mut statuses = Vec::new();
        let mut signing_in = Vec::new();
        let mut notice = self.view.notice.clone();
        for group in account_services::groups() {
            for service in group.services {
                let Some(account) = account_of(service.id) else {
                    continue;
                };
                let state = view_state(link::state(account, group.package, data_dir));
                if state != ManagerAccountState::NotLinked {
                    statuses.push(ManagerAccountStatus {
                        package: group.package.to_string(),
                        service: service.id.to_string(),
                        state,
                        code: link::device_code(account),
                        wait: link::sign_in_wait(account).map(view_wait),
                        detail: link::detail(account, data_dir),
                        local: link::reads_locally(account, data_dir),
                        signed_in: link::sign_in_saved(account, data_dir),
                        unsaved: link::unsaved_edits(account, group.package, data_dir),
                        need: link::local_need(account, data_dir).map(view_need),
                        step: link::local_step(account),
                        failing: link::keeps_failing(account),
                    });
                }
                let latest = link::notice(account, group.package);
                let seen = self.link_notices.get(&account).copied();
                match &latest {
                    Some((id, text)) if seen != Some(*id) => {
                        self.link_notices.insert(account, *id);
                        // 開啟管理中心之前的失敗不再提起；剛剛才發生的 AI 登入結果例外，
                        // 使用者可能在瀏覽器登入時關掉了管理中心
                        let recent =
                            || account.is_ai() && link::notice_is_recent(account, group.package);
                        if !first || recent() {
                            notice = Some(self.new_notice(
                                group.package,
                                Some(service.id),
                                format!("{}：{text}", service.name),
                            ));
                        }
                    }
                    None if seen.is_some() => {
                        self.link_notices.remove(&account);
                        notice = notice.filter(|n| n.failed_service.as_deref() != Some(service.id));
                    }
                    _ => {}
                }
            }
            let ai = sync_path(group.package).is_some_and(|(_, ai)| ai);
            if link::sign_in_active(ai) {
                signing_in.push(group.package.to_string());
            }
        }
        let view = ManagerAccountsView {
            statuses,
            failed_feeds: link::failed_feeds(),
            feed_names: link::feed_names(),
            syncing: self.syncing.iter().map(|s| s.package.clone()).collect(),
            signing_in,
            notice,
            offers: env.offers(),
            local: self.local.clone(),
            page: self.view.page.clone(),
            diagnostics_copied: self.view.diagnostics_copied,
            key_check: link::key_check().map(view_key_check),
            status_line: status_line(),
        };
        self.set_view(view);
    }

    fn set_view(&mut self, view: ManagerAccountsView) {
        if self.version == 0 || view != self.view {
            self.version += 1;
            self.view = view;
        }
    }

    fn new_notice(
        &mut self,
        package: &str,
        failed_service: Option<&str>,
        text: String,
    ) -> ManagerAccountNotice {
        self.notice_seq += 1;
        ManagerAccountNotice {
            id: self.notice_seq,
            package: package.to_string(),
            failed_service: failed_service.map(str::to_string),
            text,
        }
    }

    fn show_notice(&mut self, notice: Option<ManagerAccountNotice>) {
        let view = ManagerAccountsView {
            notice,
            ..self.view.clone()
        };
        self.set_view(view);
    }

    /// 已完成的登入與登出：同一個套件的其他卡片重新取得資料。
    fn follow_up(&mut self, env: &AccountEnv<'_>, data_dir: &Path, now: Instant) {
        self.follow_ups.retain(|f| {
            let busy = matches!(
                link::state(f.account, &f.package, data_dir),
                AccountState::Connecting | AccountState::WaitingBrowser | AccountState::SigningOut
            );
            let checking = link::key_check()
                .is_some_and(|c| c.state == link::KeyState::Checking && f.account.is_ai());
            if busy || checking {
                return now < f.until;
            }
            for key in env.siblings(&f.package, &f.origin) {
                if f.account.is_ai() {
                    link::republish_ai(&key, data_dir, env.tx);
                } else if let Some(instance) = env.instance(&f.package, &key) {
                    let _ = instance.with_context(data_dir, |ctx| {
                        deskkit_connect::dispatch(f.account.sync_action(), ctx, env.tx)
                    });
                }
            }
            false
        });
    }

    /// 執行使用者的操作。
    pub fn command(&mut self, command: &ManagerAccountCommand, env: &AccountEnv<'_>) {
        let Some(data_dir) = env.data_dir() else {
            return;
        };
        if let Some(request) = status_line_request(command.action) {
            link::request_status_line(request, data_dir);
            return;
        }
        let account = command.service.as_deref().and_then(account_of);
        // 新的操作：上一則說明已經看過了
        self.view.diagnostics_copied = false;
        self.show_notice(None);
        match (command.action, account) {
            (ManagerAccountAction::Sync, _) => self.sync(command, env, data_dir),
            (ManagerAccountAction::Cancel, Some(account)) => {
                let _ = link::cancel(account, &command.package);
            }
            (ManagerAccountAction::Reopen, Some(account)) => {
                let _ = link::reopen(account);
            }
            (ManagerAccountAction::SignIn { notice_accepted }, Some(account)) => {
                let unread = account
                    .connect_action()
                    .and_then(|path| link::notice_required(&path));
                if let Some(service) = unread.filter(|_| !notice_accepted) {
                    // 還沒看過說明：先顯示，不開始登入
                    self.open_page(&PageRequest {
                        instance_key: command.instance_key.clone(),
                        page: Page::Notice(service),
                    });
                } else {
                    let request = AiRequest::SignIn { notice_accepted };
                    self.sign(account, request, command, env, data_dir);
                }
            }
            (ManagerAccountAction::UseLocal | ManagerAccountAction::Recheck, Some(account)) => {
                self.sign(account, AiRequest::UseLocal, command, env, data_dir);
            }
            (ManagerAccountAction::UseBrowser, Some(account)) => {
                self.sign(account, AiRequest::UseBrowser, command, env, data_dir);
            }
            (ManagerAccountAction::OpenTerminal, Some(account)) => {
                if !link::open_local_sign_in(account, data_dir) {
                    let service = command.service.as_deref();
                    let text = "終端機沒有開啟，請自己打開終端機執行官方的登入。";
                    let notice = self.new_notice(&command.package, service, text.to_string());
                    self.show_notice(Some(notice));
                }
            }
            (ManagerAccountAction::PickProgram, _) => {
                if let Some(picked) = &command.path {
                    self.use_program(picked, command, env, data_dir);
                }
            }
            (ManagerAccountAction::CopyDiagnostics, _) => self.copy_diagnostics(data_dir),
            (ManagerAccountAction::CopyCode, Some(account)) => {
                if let Some(code) = link::device_code(account) {
                    let _ = super::write_clipboard_text(&code.text);
                }
            }
            (ManagerAccountAction::SignOut, Some(account)) => {
                self.sign(account, AiRequest::SignOut, command, env, data_dir);
            }
            (ManagerAccountAction::AddKey, Some(account)) => {
                let instance = env.instance(&command.package, &command.instance_key);
                if instance.is_none() || command.secret.is_none() {
                    link::refuse_key(
                        account,
                        "沒有開始檢查：這個小工具已經移除，請關閉後再試一次。",
                    );
                }
                if let (Some(secret), Some(instance)) = (command.secret.clone(), instance) {
                    update_quiet("ai/");
                    instance.with_context(data_dir, |ctx| {
                        link::add_key(account, secret, ctx, env.tx);
                    });
                    self.follow_ups.push(FollowUp {
                        account,
                        package: command.package.clone(),
                        origin: command.instance_key.clone(),
                        until: Instant::now() + FOLLOW_UP_TIMEOUT,
                    });
                }
            }
            (ManagerAccountAction::CancelKey, Some(account)) => link::cancel_key(account),
            (ManagerAccountAction::OpenKeyPage, Some(account)) => {
                if !link::open_key_page(account) {
                    let service = command.service.as_deref();
                    let text = "瀏覽器沒有開啟，請自己到服務的網站建立金鑰。";
                    let notice = self.new_notice(&command.package, service, text.to_string());
                    self.show_notice(Some(notice));
                }
            }
            (_, _) => {}
        }
        // 立刻反映結果，不等下一次檢查
        self.source = None;
        self.refresh(env, Instant::now());
    }

    fn copy_diagnostics(&mut self, data_dir: &Path) {
        let copied = super::write_clipboard_text(&link::ai_diagnostics(data_dir));
        let view = ManagerAccountsView {
            diagnostics_copied: copied,
            ..self.view.clone()
        };
        self.set_view(view);
    }

    /// 使用者選了程式檔案：認得的就直接讀取用量。
    fn use_program(
        &mut self,
        picked: &Path,
        command: &ManagerAccountCommand,
        env: &AccountEnv<'_>,
        data_dir: &Path,
    ) {
        self.local_checked = None;
        match link::set_local_program(picked, data_dir) {
            Ok(account) => self.sign(account, AiRequest::UseLocal, command, env, data_dir),
            Err(text) => {
                let service = command.service.as_deref();
                let notice = self.new_notice(&command.package, service, text);
                self.show_notice(Some(notice));
            }
        }
    }

    fn sign(
        &mut self,
        account: Account,
        request: AiRequest,
        command: &ManagerAccountCommand,
        env: &AccountEnv<'_>,
        data_dir: &Path,
    ) {
        let sign_out = request == AiRequest::SignOut;
        let Some(instance) = env.instance(&command.package, &command.instance_key) else {
            return;
        };
        instance.with_context(data_dir, |ctx| {
            if account.is_ai() {
                update_quiet("ai/");
                link::dispatch_ai_when_idle(account, request, ctx, env.tx);
            } else {
                let path = if sign_out {
                    Some(account.disconnect_action())
                } else {
                    account.connect_action()
                };
                if let Some(path) = path {
                    let _ = deskkit_connect::dispatch(&path, ctx, env.tx);
                }
            }
        });
        if sign_out {
            clear_for_action(
                env.configs_dir,
                &command.package,
                &account.disconnect_action(),
            );
        }
        self.follow_ups.push(FollowUp {
            account,
            package: command.package.clone(),
            origin: command.instance_key.clone(),
            until: Instant::now() + FOLLOW_UP_TIMEOUT,
        });
    }

    fn sync(&mut self, command: &ManagerAccountCommand, env: &AccountEnv<'_>, data_dir: &Path) {
        let package = command.package.as_str();
        let Some((path, ai)) = sync_path(package) else {
            return;
        };
        if ai && !link::ai_busy() {
            let wait = link::ai_fetch_wait_secs();
            if wait > 0 {
                let text = format!("剛剛更新過，{wait} 秒後可以再更新。");
                let notice = self.new_notice(package, None, text);
                self.show_notice(Some(notice));
                return;
            }
        }
        update_quiet(path);
        let count = link::sync_count(package);
        if let Some(instance) = env.instance(package, &command.instance_key) {
            let _ =
                instance.with_context(data_dir, |ctx| deskkit_connect::dispatch(path, ctx, env.tx));
            self.syncing.retain(|s| s.package != package);
            self.syncing.push(Syncing {
                package: package.to_string(),
                ai,
                count,
                until: Instant::now() + SYNC_TIMEOUT,
            });
        }
    }
}

mod saved_login;
pub use saved_login::{apply_cleared, clear_for_action, finish_deferred, keep_cleared};

mod preview;
pub use preview::render_previews;

#[cfg(test)]
mod tests;
