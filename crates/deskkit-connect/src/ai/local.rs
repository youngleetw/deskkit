//! 從使用者自己安裝並登入的官方命令列程式讀取用量（有哪些程式見 [`super::programs`]）。
//!
//! 只有使用者在帳號清單按了「顯示用量」之後才會執行；`DeskKit` 不讀取這些程式的登入資料，
//! 也不改它們的設定（Claude Code 讀取畫面時會自己記下對空白資料夾的信任，見 [`super::claude_screen`]）。執行的規則見 [`crate::local_program`]。
//!
//! - `agy usage --json`：Antigravity CLI 1.5.22 起提供；1.5.28 起缺少的剩餘量會省略而不是寫成 0，
//!   並有 `agy login --status`（已登入時結束代碼為 0）。出處：官方儲存庫 `google-antigravity/antigravity-cli`
//!   的 CHANGELOG。
//! - `claude -p "/usage" --output-format stream-json`：Agent SDK 參考文件的 `SDKUsageReport`
//!   （標示為實驗性質），附在一則 `assistant` 訊息上，不會執行模型。另外關閉使用者的 hooks 與 MCP
//!   伺服器（只影響這一次執行）。`claude auth status` 已登入時結束代碼為 0。
//!   有些登入方式只在互動畫面顯示額度：這時改在看不見的主控台讀取它的 `/usage` 畫面（見
//!   [`super::claude_screen`]），並記住這個版本，之後直接讀畫面。
//! - `codex app-server`：官方儲存庫 `openai/codex` 的 `codex-rs/app-server/README.md`；只讀取帳號與額度，
//!   不開始任何對話（見 [`super::codex_talk`]）。
//!
//! 輸出只取額度的時段、比例與重置時間；其他內容（可能有帳號資料）不記錄、不顯示、不保存。
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use super::super::{FetchOutcome, UsageSnapshot};
use super::claude_screen;
use super::codex_talk;
use super::diagnostics::{self, Step};
use super::programs::{Install, Reading, Surroundings};
pub(crate) use super::programs::{Program, all, program};
use super::reports::Report;
use super::reset_time::Clock;
use crate::local_program::{self, Chat, Finished, Launch, Permit, RunFault};
use crate::secret_store;

/// 選擇從官方程式讀取的服務（只有識別碼）。
const CHOICE_FILE: &str = "ai-local-sources.json";
/// 使用者自己選的程式位置（服務識別碼 → 路徑）。
const PLACES_FILE: &str = "ai-local-programs.json";
/// 官方程式的空白工作資料夾。
const WORK_DIR: &str = "ai-local-work";
/// 讀取用量畫面時的資料夾（在 [`WORK_DIR`] 底下）：只給這件事用，永遠是空的。
const SCREEN_DIR: &str = "usage-screen";
/// 一次讀取（包含檢查登入）最多花多久。
const TIME_LIMIT: Duration = Duration::from_secs(60);
/// 讀取用量畫面最多花多久（另外計算）。
const SCREEN_LIMIT: Duration = Duration::from_secs(60);
/// 背景更新的最短間隔；少的 5 秒是為了不讓同樣每 15 分鐘一次的卡片計時誤差跳過一輪。
const BACKGROUND_GAP: Duration = Duration::from_secs(15 * 60 - 5);
/// 「立即更新」的最短間隔。
const ASKED_GAP: Duration = Duration::from_secs(60);

/// 沒有讀到用量的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trouble {
    Missing,
    SignedOut,
    TooOld,
    /// 沒有回報用量
    NoUsage,
    /// 方案有用量，但官方程式不提供數字
    Hidden,
    /// 以 API 金鑰等方式登入，沒有方案用量
    NoPlan,
    /// 看得到用量畫面，但上面沒有方案額度
    NoLimits,
    /// 有畫面在等使用者回答；`DeskKit` 不代為回答
    NeedsAnswer,
    /// 要信任的是上層的整個 Git 儲存庫，不是我們的資料夾
    Repository,
    /// 不認得的畫面
    Unfamiliar,
    Busy,
    Slow,
    Unreadable,
    Failed,
    /// 執行途中被 [`forget`] 結束：不留紀錄
    Stopped,
}

impl Trouble {
    const SHOWN: [Self; 14] = [
        Self::Missing,
        Self::SignedOut,
        Self::TooOld,
        Self::NoUsage,
        Self::Hidden,
        Self::NoPlan,
        Self::NoLimits,
        Self::NeedsAnswer,
        Self::Repository,
        Self::Unfamiliar,
        Self::Busy,
        Self::Slow,
        Self::Unreadable,
        Self::Failed,
    ];

    /// 給使用者看的固定文字。
    pub(super) fn text(self, program: &Program) -> String {
        let name = program.name;
        match self {
            Self::Missing => format!("找不到 {name}"),
            Self::SignedOut => format!("{name} 還沒登入"),
            Self::TooOld => format!("{name} 版本太舊，請先更新"),
            Self::NoUsage => format!("{name} 沒有回報用量，稍後會再試"),
            Self::Hidden => format!("{name} 沒有提供這個方案的用量數字"),
            Self::NoPlan => format!("{name} 不是用訂閱方案登入，沒有用量可以顯示"),
            Self::NoLimits => format!("{name} 的用量畫面沒有顯示方案額度"),
            Self::NeedsAnswer => {
                format!("{name} 有問題等你回答，請在終端機打開它一次，再回來更新")
            }
            Self::Repository => {
                format!("{name} 要信任上層的整個 Git 儲存庫，DeskKit 不會代為同意")
            }
            Self::Unfamiliar => format!("不認得 {name} 的畫面，請先確認它能正常打開"),
            Self::Busy => format!("服務請 {name} 稍後再試，之後會自動更新"),
            Self::Slow => format!("{name} 太久沒有回應，稍後會再試"),
            Self::Unreadable => format!("看不懂 {name} 的回應，稍後會再試"),
            Self::Failed => format!("{name} 沒有順利完成，稍後會再試"),
            Self::Stopped => String::new(),
        }
    }

    /// 只檢查了安裝或登入、還沒有向服務要用量：使用者處理完可以馬上再試。
    const fn retry_now(self) -> bool {
        matches!(
            self,
            Self::Missing | Self::SignedOut | Self::TooOld | Self::NeedsAnswer | Self::Repository
        )
    }
}

/// 暫時不執行外部程式的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quiet {
    /// 正在玩遊戲
    Game,
    /// Windows 省電模式
    BatterySaver,
}

impl Quiet {
    const ALL: [Self; 2] = [Self::Game, Self::BatterySaver];

    fn text(self, program: &Program) -> String {
        let name = program.name;
        match self {
            Self::Game => format!("遊戲進行中不會執行 {name}，結束後會自動更新"),
            Self::BatterySaver => format!("省電模式開啟時不會執行 {name}，關閉後會自動更新"),
        }
    }
}

/// 這次讀取的情況。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ask {
    /// 使用者要求的（「立即更新」或剛剛選擇這個來源）
    pub(crate) by_user: bool,
    /// 剛剛登入或剛剛選擇這個來源
    pub(crate) fresh: bool,
    pub(crate) quiet: Option<Quiet>,
    /// 提出要求的時間
    pub(crate) at: Instant,
}

/// 保存過的說明文字是哪一種原因；其他內容（例如被改過的快取檔）不顯示。
pub(crate) fn known_trouble(service: &str, text: &str) -> Option<Trouble> {
    let program = program(service)?;
    Trouble::SHOWN
        .into_iter()
        .find(|trouble| trouble.text(program) == text)
}

/// 是不是「暫時不執行」的說明（恢復更新後收起）。
pub(crate) fn is_quiet_text(text: &str) -> bool {
    all()
        .iter()
        .any(|p| Quiet::ALL.iter().any(|q| q.text(p) == text))
}

// ── 程式的位置 ───────────────────────────────────────────────────────────────

fn chosen_places(data_dir: &Path) -> BTreeMap<String, PathBuf> {
    std::fs::read_to_string(data_dir.join(PLACES_FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// 這台電腦上的位置與安裝方式。只看檔案在不在，不執行；會查看磁碟，只在背景執行緒呼叫。
pub(crate) fn locate(program: &Program, data_dir: &Path) -> Option<(PathBuf, Install)> {
    let places = chosen_places(data_dir);
    let chosen = places.get(program.service).map(PathBuf::as_path);
    program.find(chosen, &Surroundings::real())
}

type Places = BTreeMap<&'static str, (PathBuf, Install)>;

/// 最近一次尋找的結果與它的資料夾。
static FOUND: Mutex<Option<(PathBuf, Places)>> = Mutex::new(None);
/// 正在尋找。
static SEARCHING: AtomicBool = AtomicBool::new(false);

fn found_places() -> std::sync::MutexGuard<'static, Option<(PathBuf, Places)>> {
    FOUND.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 在背景執行緒重新尋找全部程式；結果改變時通知帳號清單。上一次還沒結束時不重複開始。
pub(crate) fn search(data_dir: &Path) {
    struct Turn;
    impl Drop for Turn {
        fn drop(&mut self) {
            SEARCHING.store(false, Ordering::SeqCst);
        }
    }
    if SEARCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    // 執行緒沒有建立時也會放開
    let turn = Turn;
    let data_dir = data_dir.to_path_buf();
    crate::spawn_job("find-programs", move || {
        let _turn = turn;
        if search_now(&data_dir) {
            crate::accounts::touch();
        }
    });
}

/// 尋找全部程式並記下結果；回傳是否和上次不同。
pub(super) fn search_now(data_dir: &Path) -> bool {
    let places = all()
        .iter()
        .filter_map(|p| Some((p.service, locate(p, data_dir)?)))
        .collect();
    let now = Some((data_dir.to_path_buf(), places));
    let mut found = found_places();
    let changed = *found != now;
    *found = now;
    changed
}

/// 最近一次找到的位置；不查看磁碟，可以在介面執行緒呼叫。
pub(crate) fn last_found(program: &Program, data_dir: &Path) -> Option<(PathBuf, Install)> {
    let found = found_places();
    let (dir, places) = found.as_ref()?;
    (dir == data_dir)
        .then(|| places.get(program.service).cloned())
        .flatten()
}

/// 使用者選了程式檔案：認得是哪一個就記下位置，並回傳服務識別碼。
///
/// # Errors
/// 不是認得的程式，或無法保存。
pub(crate) fn set_place(picked: &Path, data_dir: &Path) -> Result<&'static str, String> {
    let found = all().iter().find_map(|p| Some((p, p.accept(picked)?)));
    let Some((program, exe)) = found else {
        let names: Vec<&str> = all().iter().map(|p| p.name).collect();
        return Err(format!("這不是可以使用的 {}", names.join("、")));
    };
    let _turn = CHOICES.lock().unwrap_or_else(PoisonError::into_inner);
    if is_removed(program.service, data_dir) {
        return Err(REMOVED.to_string());
    }
    let mut places = chosen_places(data_dir);
    places.insert(program.service.to_string(), exe.clone());
    save(data_dir, PLACES_FILE, &places)?;
    if let Some((_, found)) = found_places().as_mut().filter(|(dir, _)| dir == data_dir) {
        found.insert(program.service, (exe, Install::Chosen));
    }
    Ok(program.service)
}

/// 在看得到的終端機執行官方程式自己的登入；回傳是否已開啟。
pub(crate) fn open_sign_in(program: &Program, data_dir: &Path) -> bool {
    last_found(program, data_dir)
        .is_some_and(|(exe, _)| local_program::open_terminal(&exe, program.login).is_ok())
}

// ── 使用者的選擇 ─────────────────────────────────────────────────────────────

static CHOICES: Mutex<()> = Mutex::new(());

const REMOVED: &str = "「AI 用量」已經解除安裝";

/// 小工具已經解除安裝：晚到的選擇不能把檔案寫回來。
fn is_removed(service: &str, data_dir: &Path) -> bool {
    secret_store::is_closed(data_dir, &super::secret_name(service))
}

fn save(data_dir: &Path, name: &str, value: &impl serde::Serialize) -> Result<(), String> {
    let text = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    deskkit_common::atomic_file::write_atomic(&data_dir.join(name), &text, false)
        .map(|_| ())
        .map_err(|e| format!("設定沒有保存: {e}"))
}

fn chosen(data_dir: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(data_dir.join(CHOICE_FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// 使用者是否選擇從官方程式讀取這個服務的用量。
pub(crate) fn enabled(service: &str, data_dir: &Path) -> bool {
    program(service).is_some() && chosen(data_dir).contains(service)
}

/// 有沒有任何服務正在使用官方程式。
pub(crate) fn any_enabled(data_dir: &Path) -> bool {
    chosen(data_dir).iter().any(|id| program(id).is_some())
}

/// 開始或停止使用官方程式；沒有改變時不寫檔。
pub(crate) fn choose(service: &str, on: bool, data_dir: &Path) -> Result<(), String> {
    if program(service).is_none() {
        return Ok(());
    }
    let _turn = CHOICES.lock().unwrap_or_else(PoisonError::into_inner);
    if is_removed(service, data_dir) {
        return Err(REMOVED.to_string());
    }
    let mut all = chosen(data_dir);
    let changed = if on {
        all.insert(service.to_string())
    } else {
        all.remove(service)
    };
    if !changed {
        return Ok(());
    }
    save(data_dir, CHOICE_FILE, &all)
}

/// 清除這個來源在 `DeskKit` 資料夾裡的全部內容（解除安裝「AI 用量」時使用）：
/// 使用者的選擇、選過的程式位置與工作資料夾；還在執行的程式先結束。官方程式自己的檔案與登入不碰。
///
/// # Errors
/// 有東西刪不掉；可以再呼叫一次。
pub(crate) fn forget(data_dir: &Path) -> Result<(), String> {
    let _turn = CHOICES.lock().unwrap_or_else(PoisonError::into_inner);
    let mut files = Ok(());
    for name in [CHOICE_FILE, PLACES_FILE] {
        let file = data_dir.join(name);
        let tmp = deskkit_common::atomic_file::sibling_with_suffix(&file, ".tmp");
        files = files.and(secret_store::remove(&tmp));
        files = files.and(secret_store::remove(&file));
    }
    let folder = local_program::stop_and_remove(&data_dir.join(WORK_DIR))
        .map_err(|e| format!("工作資料夾沒有刪除: {}", e.kind()));
    files.and(folder)
}

// ── 讀取 ─────────────────────────────────────────────────────────────────────

/// 上一次執行是什麼時候要求的。
static LAST_RUN: Mutex<BTreeMap<&'static str, Instant>> = Mutex::new(BTreeMap::new());

fn too_soon(last: Option<Instant>, ask: &Ask) -> bool {
    let gap = if ask.by_user {
        ASKED_GAP
    } else {
        BACKGROUND_GAP
    };
    last.is_some_and(|last| ask.at.saturating_duration_since(last) < gap)
}

/// 執行程式的方式；測試以固定的回覆代替。
pub(super) trait Runner {
    /// 執行到結束。
    fn run(&self, args: &[&str], limit: Duration) -> Result<Finished, RunFault>;
    /// 以標準輸入輸出交談。
    fn converse(
        &self,
        args: &[&str],
        limit: Duration,
        talk: &mut dyn FnMut(&mut dyn Chat) -> Result<(), RunFault>,
    ) -> Result<(), RunFault>;
    /// 打開用量畫面。
    fn usage_screen(&self, program: &Program) -> Result<UsageSnapshot, Trouble>;
}

/// 真正執行官方程式。
struct RealRunner<'a> {
    exe: &'a Path,
    work_dir: &'a Path,
    permit: Permit,
}

impl Runner for RealRunner<'_> {
    fn run(&self, args: &[&str], limit: Duration) -> Result<Finished, RunFault> {
        local_program::run(self.exe, args, self.work_dir, limit, self.permit)
    }

    fn converse(
        &self,
        args: &[&str],
        limit: Duration,
        talk: &mut dyn FnMut(&mut dyn Chat) -> Result<(), RunFault>,
    ) -> Result<(), RunFault> {
        local_program::converse(self.exe, args, self.work_dir, limit, self.permit, talk)
    }

    fn usage_screen(&self, program: &Program) -> Result<UsageSnapshot, Trouble> {
        let folder = self.work_dir.join(SCREEN_DIR);
        let ours = claude_screen::own_folder(&folder);
        let mut result = Err(Trouble::Failed);
        local_program::on_screen(
            &Launch {
                exe: self.exe,
                args: claude_screen::ARGUMENTS,
                environment: claude_screen::ENVIRONMENT,
                work_dir: &folder,
            },
            SCREEN_LIMIT,
            self.permit,
            &mut |terminal| {
                result = claude_screen::read(
                    program.service,
                    terminal,
                    ours.as_deref().map_err(|stop| *stop),
                    claude_screen::PACE,
                    &Clock::this_computer(),
                )?;
                Ok(())
            },
        )
        .map_err(trouble_of)?;
        result
    }
}

/// 執行官方程式並讀取用量。只在背景執行緒呼叫。
pub(crate) fn fetch(program: &'static Program, data_dir: &Path, ask: &Ask) -> FetchOutcome {
    if let Some(quiet) = ask.quiet {
        if ask.by_user {
            crate::accounts::ai_fetch_note(program.service, Some(&quiet.text(program)));
        }
        return FetchOutcome::Later;
    }
    {
        let mut last = LAST_RUN.lock().unwrap_or_else(PoisonError::into_inner);
        if too_soon(last.get(program.service).copied(), ask) {
            return FetchOutcome::Later;
        }
        last.insert(program.service, ask.at);
    }
    let started = Instant::now();
    let work_dir = data_dir.join(WORK_DIR);
    let permit = Permit::now();
    // 等待期間使用者可能已經改變選擇，或解除安裝了小工具
    if !enabled(program.service, data_dir) {
        return FetchOutcome::Later;
    }
    let found = locate(program, data_dir);
    diagnostics::program_started(program.service, found.as_ref().map(|(_, install)| *install));
    let result = match &found {
        Some((exe, _)) => {
            let runner = RealRunner {
                exe,
                work_dir: &work_dir,
                permit,
            };
            read(program, exe, &runner)
        }
        None => Err(Trouble::Missing),
    };
    let elapsed = started.elapsed();
    diagnostics::program_done(program.service, elapsed, result.as_ref().err().copied());
    tracing::info!(
        provider = program.service,
        seconds = elapsed.as_secs(),
        ok = result.is_ok(),
        "已執行官方程式讀取用量"
    );
    if result.as_ref().is_err_and(|t| t.retry_now()) {
        let mut last = LAST_RUN.lock().unwrap_or_else(PoisonError::into_inner);
        last.remove(program.service);
    }
    match result {
        // 瀏覽器登入的資料保留：使用者之後可以改回去
        Ok(snapshot) => {
            crate::accounts::ai_signed_in(program.service);
            FetchOutcome::Ok(snapshot)
        }
        // 已經不需要結果：不寫任何紀錄
        Err(Trouble::Stopped) => FetchOutcome::Later,
        Err(trouble) => FetchOutcome::Err(trouble.text(program)),
    }
}

/// 檢查版本與登入，再讀取用量；全部加起來不超過 [`TIME_LIMIT`]。
fn read(program: &Program, exe: &Path, runner: &dyn Runner) -> Result<UsageSnapshot, Trouble> {
    let deadline = Instant::now() + TIME_LIMIT;
    let left = || deadline.saturating_duration_since(Instant::now());
    let run = |step: Step, args: &[&str]| {
        diagnostics::at(program.service, step);
        let done = runner.run(args, left()).map_err(trouble_of)?;
        diagnostics::exit_code(program.service, done.code);
        Ok::<_, Trouble>(done)
    };
    check_version(program, exe, &run)?;
    let report = match &program.reading {
        Reading::Commands {
            status,
            usage,
            parse,
            screen,
        } => {
            if !status.is_empty() {
                let signed_in = run(Step::SignIn, status)?.success;
                diagnostics::signed_in(program.service, signed_in);
                if !signed_in {
                    return Err(Trouble::SignedOut);
                }
            }
            let stamp = stamp(exe).filter(|_| *screen);
            let only_on_screen = || {
                ONLY_ON_SCREEN
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
            };
            if stamp.as_ref().is_some_and(|s| only_on_screen().contains(s)) {
                diagnostics::at(program.service, Step::Usage);
                return runner.usage_screen(program);
            }
            let done = run(Step::Usage, usage)?;
            match parse(&String::from_utf8_lossy(&done.stdout)) {
                Report::Unreadable if !done.success => return Err(Trouble::Failed),
                // 輸出沒有額度，但它自己的畫面可能有
                Report::Nothing | Report::Hidden if *screen => {
                    only_on_screen().extend(stamp);
                    return runner.usage_screen(program);
                }
                report => report,
            }
        }
        Reading::Talk { args } => {
            let mut report = Err(Trouble::Failed);
            let ended = runner.converse(args, left(), &mut |chat| {
                report = codex_talk::ask(program.service, chat)?;
                Ok(())
            });
            ended.map_err(trouble_of)?;
            report?
        }
    };
    match report {
        Report::Usage(snapshot) => Ok(snapshot),
        Report::SignedOut => {
            diagnostics::signed_in(program.service, false);
            Err(Trouble::SignedOut)
        }
        Report::Nothing => Err(Trouble::NoUsage),
        Report::Hidden => Err(Trouble::Hidden),
        Report::Busy => Err(Trouble::Busy),
        Report::Unreadable => Err(Trouble::Unreadable),
    }
}

const fn trouble_of(fault: RunFault) -> Trouble {
    match fault {
        RunFault::TimedOut => Trouble::Slow,
        RunFault::TooMuchOutput => Trouble::Unreadable,
        RunFault::CannotStart => Trouble::Failed,
        RunFault::Stopped => Trouble::Stopped,
    }
}

/// 檢查過的執行檔（路徑、大小、修改時間）與版本：檔案沒有更換就不必再問。
type Stamp = (PathBuf, u64, Option<SystemTime>);
/// 執行一步並取得輸出。
type RunStep<'a> = dyn Fn(Step, &[&str]) -> Result<Finished, Trouble> + 'a;
static CHECKED: Mutex<BTreeMap<Stamp, [u32; 3]>> = Mutex::new(BTreeMap::new());
/// 指令輸出沒有額度、只能讀用量畫面的執行檔：之後直接讀畫面，不必每次先試。
static ONLY_ON_SCREEN: Mutex<BTreeSet<Stamp>> = Mutex::new(BTreeSet::new());

fn stamp(exe: &Path) -> Option<Stamp> {
    let about = std::fs::metadata(exe).ok()?;
    Some((exe.to_path_buf(), about.len(), about.modified().ok()))
}

/// 有最低版本的程式一定要看得懂版本；其他程式的版本只用於診斷，問不到就繼續。
fn check_version(program: &Program, exe: &Path, run: &RunStep<'_>) -> Result<(), Trouble> {
    let stamp = stamp(exe);
    let checked = || CHECKED.lock().unwrap_or_else(PoisonError::into_inner);
    let known = stamp.as_ref().and_then(|s| checked().get(s).copied());
    let version = if known.is_some() {
        known
    } else {
        let done = run(Step::Version, &["--version"])?;
        parse_version(&String::from_utf8_lossy(&done.stdout))
    };
    if let Some(version) = version {
        diagnostics::version(program.service, version);
        if let Some(stamp) = stamp {
            checked().insert(stamp, version);
        }
    }
    match (program.min_version, version) {
        (Some(_), None) => Err(Trouble::Unreadable),
        (Some(min), Some(version)) if version < min => Err(Trouble::TooOld),
        _ => Ok(()),
    }
}

/// 輸出第一行裡的版本：三個數字（`1.6.4`、`codex-cli 0.55.0`、`2.1.358 (Claude Code)`）。
pub(super) fn parse_version(text: &str) -> Option<[u32; 3]> {
    let words = text.lines().find(|line| !line.trim().is_empty())?;
    words.split_whitespace().find_map(|word| {
        let mut parts = word.split('.').map(|part| {
            // `0.55.0-alpha.1` 之類的測試版：只看前面的數字
            let digits = part.split(['-', '+']).next().unwrap_or_default();
            digits.parse::<u32>().ok()
        });
        Some([parts.next()??, parts.next()??, parts.next()??])
    })
}

#[cfg(test)]
#[path = "local_tests.rs"]
mod tests;
