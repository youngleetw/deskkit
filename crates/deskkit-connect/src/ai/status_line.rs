//! 用 Claude Code 官方的狀態列（`statusLine`）取得 Claude 的用量。
//!
//! 使用者在 AI 用量的設定頁按下「開啟」並確認之後，才會修改 Claude Code 的 `settings.json`，而且只改
//! `statusLine`；怎麼修改、還原與執行見 `deskkit-claude-status`。這裡負責：
//!
//! - 能不能開啟（管理設定、連結、shell 的種類）與開啟前要給使用者看的內容；
//! - 讀取小程式寫下的用量，夠新就直接使用，不必在背景打開 Claude Code；
//! - 紀錄檔改變時通知卡片：等 Windows 的資料夾變更通知，不另外計時。
//!
//! 記錄、診斷資料與畫面都不含 `settings.json` 的其他內容；使用者原本的指令只在確認的對話框出現。
#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, MutexGuard, PoisonError};

use deskkit_claude_status::command::Shell;
use deskkit_claude_status::link::{self, Plan, State, Status, Undone};
use deskkit_claude_status::record::{self, Record};
use deskkit_claude_status::settings_file::Refusal;
use deskkit_claude_status::{FOLDER, HELPER_EXE, folder, now_unix, settings_path};
use serde_json::Value;

use super::super::{FIVE_HOURS, ONE_WEEK, Quota, UsageSnapshot, Window, percent};
use super::local::{self, Ask};
use crate::LiveUpdate;
use crate::{claude_policies, drives, folder_watch, user_path};

/// 使用狀態列的服務。
pub(crate) const SERVICE: &str = "claude";
/// 背景更新時，多久以內的紀錄算新：和卡片定時更新的間隔相同，不會比原來的方式更舊。
const FRESH: u64 = 15 * 60;
/// 使用者按「立即更新」時，多久以內的紀錄可以直接用。
const FRESH_WHEN_ASKED: u64 = 60;
/// 管理設定檔的大小上限。
const MAX_POLICY: u64 = 1024 * 1024;

// ── 讀取用量 ─────────────────────────────────────────────────────────────────

/// 紀錄現在能不能用：兩個時段都有、都還沒重置，而且夠新。重置之後要等到新的數字，不會當成 0%。
fn usable(record: &Record, now: u64, max_age: u64) -> Option<UsageSnapshot> {
    let age = now.checked_sub(record.captured_at)?;
    if age > max_age {
        return None;
    }
    let current = record.usage.current(now);
    let quota = |limit: record::Limit, seconds| {
        Some(Quota::plain(
            Window::Seconds(seconds),
            percent(limit.used)?,
            Some(limit.resets_at),
        ))
    };
    UsageSnapshot::new(
        None,
        vec![
            quota(current.five_hour?, FIVE_HOURS)?,
            quota(current.seven_day?, ONE_WEEK)?,
        ],
    )
}

/// 有夠新的紀錄時寫進用量快取，回傳 `true`：這次不必執行 Claude Code。
pub(crate) fn take(service: &str, data_dir: &Path, ask: &Ask) -> bool {
    if service != SERVICE {
        return false;
    }
    let max_age = if ask.by_user { FRESH_WHEN_ASKED } else { FRESH };
    let taken = use_record(data_dir, max_age);
    if taken {
        crate::accounts::ai_signed_in(SERVICE);
        crate::accounts::ai_fetch_note(SERVICE, None);
    }
    taken
}

fn use_record(data_dir: &Path, max_age: u64) -> bool {
    let folder = folder(data_dir);
    if !link::state_path(&folder).is_file() {
        return false;
    }
    let Some(record) = record::read(&folder) else {
        return false;
    };
    let Some(snapshot) = usable(&record, now_unix(), max_age) else {
        return false;
    };
    // 後來用別的方式讀過更新的數字：不拿舊的蓋掉
    if super::super::read_at(SERVICE, data_dir).is_some_and(|at| at > record.captured_at) {
        return false;
    }
    super::super::record_captured(data_dir, SERVICE, snapshot, record.captured_at);
    true
}

// ── 通知卡片 ─────────────────────────────────────────────────────────────────

/// 卡片更新的通道與資料夾（主程式啟動時設定）。
static CARDS: Mutex<Option<(Sender<LiveUpdate>, PathBuf)>> = Mutex::new(None);
/// 正在等待變更通知的執行緒。
static WATCHING: Mutex<bool> = Mutex::new(false);

/// 主程式啟動時呼叫一次；已經開啟這個功能時開始等待變更通知。
pub(crate) fn start(data_dir: &Path, tx: Sender<LiveUpdate>) {
    *lock(&CARDS) = Some((tx, data_dir.to_path_buf()));
    watch();
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 開啟中而且還沒有在等待時，開始等待。關閉時會刪除狀態檔，等待的執行緒因此醒來並結束。
fn watch() {
    let Some((tx, data_dir)) = lock(&CARDS).clone() else {
        return;
    };
    let mut watching = lock(&WATCHING);
    if *watching || !link::state_path(&folder(&data_dir)).is_file() {
        return;
    }
    *watching = crate::try_spawn_job("claude-status-line", move || {
        let folder = folder(&data_dir);
        // 開始時就有的紀錄也送一次：可能是 DeskKit 沒有執行的期間取得的
        let mut last = None;
        folder_watch::each_change(&folder, || {
            if !link::state_path(&folder).is_file() {
                // 在鎖裡再看一次：剛好又開啟時繼續等待
                let mut watching = lock(&WATCHING);
                *watching = link::state_path(&folder).is_file();
                return *watching;
            }
            let now = record::read(&folder).map(|r| r.captured_at);
            if now.is_some() && now != last {
                last = now;
                if local::enabled(SERVICE, &data_dir) && use_record(&data_dir, FRESH) {
                    super::super::republish(&tx, super::super::WIDGET_ID, &data_dir);
                }
                crate::accounts::touch();
            }
            true
        });
        *lock(&WATCHING) = false;
    });
}

// ── 開啟、關閉與目前的狀態 ───────────────────────────────────────────────────

/// 設定頁顯示的狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusLineState {
    /// 沒有開啟
    #[default]
    Off,
    /// 使用中
    On,
    /// 開啟之後，狀態列被別人改過；`DeskKit` 沒有更動它
    Changed,
    /// `DeskKit` 換了位置，或 Claude Code 改用另一種 shell：要關閉後重新開啟
    Moved,
}

/// 確認之前要給使用者看的更動。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusLinePreview {
    /// 識別碼（新的一定比較大）
    pub id: u64,
    /// 要改的設定檔
    pub path: String,
    /// 目前的狀態列指令；沒有時為 `None`
    pub before: Option<String>,
    /// 小程式的位置
    pub helper: String,
}

/// 設定頁要顯示的內容。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusLineView {
    /// 目前的狀態
    pub state: StatusLineState,
    /// 最近一次取得用量的時間（當地時間）
    pub captured: Option<String>,
    /// 上一次操作的結果或沒有成功的原因
    pub message: Option<&'static str>,
    /// 等使用者確認的更動
    pub preview: Option<StatusLinePreview>,
}

#[derive(Default)]
struct Desk {
    view: StatusLineView,
    plan: Option<Plan>,
    seq: u64,
}

static DESK: Mutex<Option<Desk>> = Mutex::new(None);
/// 一次只做一件事（讀寫 `settings.json` 不能交錯）。
static WORK: Mutex<()> = Mutex::new(());

/// 目前的內容；不碰磁碟，可以在介面執行緒呼叫。
pub(crate) fn view() -> StatusLineView {
    lock(&DESK)
        .as_ref()
        .map(|d| d.view.clone())
        .unwrap_or_default()
}

fn change(edit: impl FnOnce(&mut Desk)) {
    let mut desk = lock(&DESK);
    let desk = desk.get_or_insert_with(Desk::default);
    let before = desk.view.clone();
    edit(desk);
    if desk.view != before {
        crate::accounts::touch();
    }
}

/// 使用者的操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusLineRequest {
    /// 重新查看狀態
    Look,
    /// 準備更動，給使用者確認；不寫任何東西
    Preview,
    /// 使用者按了確認：寫入剛剛看過的更動
    Enable,
    /// 關閉並還原
    Disable,
}

/// 在背景執行緒處理；結果改變時通知帳號清單。
pub(crate) fn request(request: StatusLineRequest, data_dir: &Path) {
    let data_dir = data_dir.to_path_buf();
    crate::spawn_job("claude-status-line-setup", move || {
        handle(request, &data_dir, &Surroundings::real());
    });
}

fn handle(request: StatusLineRequest, data_dir: &Path, around: &Surroundings) {
    let _turn = lock(&WORK);
    let folder = folder(data_dir);
    match request {
        StatusLineRequest::Look => {}
        StatusLineRequest::Preview => match around.plan(&folder) {
            Ok(plan) => change(|desk| {
                desk.seq += 1;
                desk.view.message = None;
                desk.view.preview = Some(StatusLinePreview {
                    id: desk.seq,
                    path: plan.settings.display().to_string(),
                    before: plan.before.clone(),
                    helper: around.helper.display().to_string(),
                });
                desk.plan = Some(plan);
            }),
            Err(refusal) => {
                tracing::info!(reason = ?refusal, "Claude Code 狀態列沒有開啟");
                change(|desk| {
                    desk.view.message = Some(refusal.text());
                    desk.view.preview = None;
                });
            }
        },
        StatusLineRequest::Enable => {
            let plan = lock(&DESK).as_mut().and_then(|d| d.plan.take());
            // 預覽之後管理設定可能改變
            let result = plan.map(|plan| {
                around
                    .refusal(&plan.settings)
                    .map_or_else(|| link::apply(&plan, &folder), Err)
            });
            if let Some(Err(refusal)) = result {
                tracing::info!(reason = ?refusal, "Claude Code 狀態列沒有開啟");
            }
            change(|desk| {
                desk.view.preview = None;
                desk.view.message = result.and_then(Result::err).map(Refusal::text);
            });
            watch();
        }
        StatusLineRequest::Disable => {
            let message = match link::undo(&folder, None) {
                Ok(Undone::LeftAlone) => {
                    Some("已關閉。狀態列後來被改過，所以保留目前的內容，沒有還原。")
                }
                Ok(Undone::Nothing | Undone::Restored) => None,
                Err(refusal) => {
                    tracing::info!(reason = ?refusal, "Claude Code 狀態列沒有還原");
                    Some(refusal.text())
                }
            };
            change(|desk| {
                desk.view.preview = None;
                desk.view.message = message;
            });
        }
    }
    let state = state(&folder, around);
    let captured = record::read(&folder)
        .filter(|r| r.captured_at > 0 && state != StatusLineState::Off)
        .map(|r| clock_text(r.captured_at));
    change(|desk| {
        desk.view.state = state;
        desk.view.captured = captured;
    });
}

fn state(folder: &Path, around: &Surroundings) -> StatusLineState {
    match (link::status(folder), link::state(folder)) {
        (Status::Changed, _) => StatusLineState::Changed,
        (Status::On, Some(State { helper, shell, .. }))
            if !helper.is_file() || shell != around.shell =>
        {
            StatusLineState::Moved
        }
        (Status::On, _) => StatusLineState::On,
        (Status::Off, _) => StatusLineState::Off,
    }
}

/// 解除安裝小工具並刪除資料：還原狀態列，再刪除這個功能的資料夾（包含備份）。
///
/// # Errors
/// 現在不能還原，或有檔案刪不掉；內容留著，之後可以再試。
pub(crate) fn forget(data_dir: &Path) -> Result<(), String> {
    let _turn = lock(&WORK);
    let folder = folder(data_dir);
    if !folder.exists() {
        return Ok(());
    }
    match link::undo(&folder, None) {
        Ok(Undone::LeftAlone) => {
            tracing::info!("Claude Code 的狀態列後來被改過，沒有還原");
        }
        Ok(_) => {}
        Err(refusal) => return Err(refusal.text().to_string()),
    }
    change(|desk| *desk = Desk::default());
    std::fs::remove_dir_all(&folder).map_err(|e| format!("{FOLDER} 沒有刪除: {}", e.kind()))
}

/// 目前有沒有開啟（包含後來被改過的）。
pub(crate) fn in_use(data_dir: &Path) -> bool {
    link::state_path(&folder(data_dir)).is_file()
}

/// 當地時間：今天只寫時刻，其他日子加上日期。
pub(crate) fn clock_text(unix: u64) -> String {
    let local = |unix: u64| {
        let offset = crate::local_time::offset_at(unix.saturating_mul(1000)).unwrap_or(0);
        i64::try_from(unix).unwrap_or(0) + i64::from(offset) * 60
    };
    let (at, now) = (local(unix), local(now_unix()));
    let (hour, minute) = (at.rem_euclid(86_400) / 3600, at.rem_euclid(3600) / 60);
    let days = now.div_euclid(86_400) - at.div_euclid(86_400);
    match days {
        0 => format!("{hour:02}:{minute:02}"),
        1 => format!("昨天 {hour:02}:{minute:02}"),
        _ => format!("{days} 天前"),
    }
}

/// 「複製診斷資料」裡的幾行：只有是或否、時間與種類。
pub(super) fn report(data_dir: &Path) -> String {
    let folder = folder(data_dir);
    let yes = |on: bool| if on { "是" } else { "否" };
    let Some(state) = link::state(&folder) else {
        return "狀態列：沒有開啟\n".to_string();
    };
    let status = match link::status(&folder) {
        Status::On => "使用中",
        Status::Changed => "後來被改過",
        Status::Off => "已不在設定檔裡",
    };
    let record = record::read(&folder);
    let age = record.filter(|r| r.captured_at > 0).map_or_else(
        || "還沒有".to_string(),
        |r| {
            let minutes = now_unix().saturating_sub(r.captured_at) / 60;
            format!("{minutes} 分鐘前")
        },
    );
    format!(
        "狀態列：已開啟（{status}）\n狀態列最近取得：{age}\n狀態列最近一次有額度：{}\n接著執行原本的狀態列：{}\n",
        record.map_or("還沒有執行過", |r| yes(r.limits_present)),
        yes(state.original_command.is_some()),
    )
}

// ── 這台電腦的情況 ───────────────────────────────────────────────────────────

/// 開啟時需要知道的位置與設定；測試以暫存資料夾代替。
struct Surroundings {
    settings: Option<PathBuf>,
    helper: PathBuf,
    shell: Shell,
    /// 管理設定的 JSON 文字
    policies: Vec<String>,
}

impl Surroundings {
    fn real() -> Self {
        let env = |name: &str| std::env::var_os(name);
        let settings = settings_path(env);
        let helper = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.join(HELPER_EXE)))
            .unwrap_or_default();
        let mut policies = claude_policies::registry();
        let managed = env("ProgramFiles").map(|dir| PathBuf::from(dir).join("ClaudeCode"));
        policies.extend(managed.iter().flat_map(|dir| managed_files(dir)));
        // 由組織的伺服器下發、Claude Code 自己留下的副本
        let cached = settings
            .as_ref()
            .and_then(|s| policy_file(&s.with_file_name("remote-settings.json")));
        policies.extend(cached);
        Self {
            settings,
            helper,
            shell: shell(env, &user_path::folders(), &|path| {
                drives::on_fixed_drive(path) && path.is_file()
            }),
            policies,
        }
    }

    /// 和檔案內容無關、不能更動的原因。
    fn refusal(&self, settings: &Path) -> Option<Refusal> {
        if !drives::on_fixed_drive(settings) {
            Some(Refusal::NotLocal)
        } else if !self.helper.is_file() {
            Some(Refusal::NoHelper)
        } else if self.policies.iter().any(|text| overrides(text)) {
            Some(Refusal::Managed)
        } else {
            None
        }
    }

    fn plan(&self, folder: &Path) -> Result<Plan, Refusal> {
        let settings = self.settings.as_deref().ok_or(Refusal::NoFolder)?;
        if let Some(refusal) = self.refusal(settings) {
            return Err(refusal);
        }
        link::plan(settings, folder, &self.helper, self.shell)
    }
}

fn policy_file(path: &Path) -> Option<String> {
    let about = std::fs::metadata(path).ok()?;
    if !about.is_file() {
        return None;
    }
    // 太大或讀不到：不能確定裡面沒有狀態列的設定
    let text = (about.len() <= MAX_POLICY)
        .then(|| std::fs::read_to_string(path).ok())
        .flatten();
    Some(text.unwrap_or_default())
}

/// 官方文件列出的管理設定檔：`managed-settings.json` 與 `managed-settings.d\*.json`。
fn managed_files(dir: &Path) -> Vec<String> {
    let mut paths = vec![dir.join("managed-settings.json")];
    let more = std::fs::read_dir(dir.join("managed-settings.d"));
    paths.extend(
        more.into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|p| {
                p.extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            })
            .take(64),
    );
    paths.iter().filter_map(|p| policy_file(p)).collect()
}

/// 管理設定會不會蓋過或停用使用者的狀態列；看不懂的一律當成會。
fn overrides(text: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
        return true;
    };
    let blocks = |v: &Value| {
        v.get("statusLine").is_some_and(|s| !s.is_null())
            || ["allowManagedHooksOnly", "disableAllHooks"]
                .iter()
                .any(|key| v.get(key) == Some(&Value::Bool(true)))
    };
    blocks(&value) || value.get("settings").is_some_and(blocks)
}

/// Claude Code 執行狀態列的 shell：找得到 Git Bash 就用它，否則用 `PowerShell`（官方文件）。
fn shell(
    env: impl Fn(&str) -> Option<OsString>,
    path: &[PathBuf],
    exists: &dyn Fn(&Path) -> bool,
) -> Shell {
    let chosen = env("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from);
    let chosen = chosen.filter(|p| {
        p.file_stem()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("bash") || n.eq_ignore_ascii_case("sh"))
    });
    // `…\Git\cmd\git.exe` 或 `…\Git\bin\git.exe` 旁邊的 `…\Git\bin\bash.exe`
    let beside_git = path
        .iter()
        .filter(|dir| exists(&dir.join("git.exe")))
        .filter_map(|dir| Some(dir.parent()?.join("bin").join("bash.exe")));
    let usual = [r"C:\Program Files", r"C:\Program Files (x86)"]
        .map(|root| Path::new(root).join("Git").join("bin").join("bash.exe"));
    if chosen
        .into_iter()
        .chain(usual)
        .chain(beside_git)
        .any(|p| exists(&p))
    {
        Shell::Bash
    } else {
        Shell::PowerShell
    }
}

#[cfg(test)]
#[path = "status_line_tests.rs"]
mod tests;
