//! 從使用者自己安裝並登入的官方命令列程式讀取用量：Google Antigravity 的 `agy` 與 Claude Code。
//!
//! 只有使用者在帳號清單選了「使用這台電腦上的…」之後才會執行；`DeskKit` 不讀取這些程式的登入資料，
//! 也不改它們的設定。執行的規則見 [`crate::local_program`]。
//!
//! - `agy usage --json`：Antigravity CLI 1.5.22 起提供；1.5.28 起缺少的剩餘量會省略而不是寫成 0，
//!   並有 `agy login --status`（已登入時結束代碼為 0）。出處：官方儲存庫 `google-antigravity/antigravity-cli`
//!   的 CHANGELOG。
//! - `claude -p "/usage" --output-format stream-json`：Agent SDK 參考文件的 `SDKUsageReport`
//!   （標示為實驗性質），附在一則 `assistant` 訊息上，不會執行模型。另外關閉使用者的 hooks 與 MCP
//!   伺服器（只影響這一次執行）。`claude auth status` 已登入時結束代碼為 0。
//!
//! 輸出只取額度的時段、比例與重置時間；其他內容（可能有帳號資料）不記錄、不顯示、不保存。
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use super::super::{
    FIVE_HOURS, FetchOutcome, ONE_WEEK, Quota, UsageSnapshot, Window, antigravity_group,
    parse_claude_usage, parse_iso8601_unix, percent,
};
use crate::local_program::{self, Finished, RunFault};
use crate::secret_store;

/// 選擇從官方程式讀取的服務（只有識別碼）。
const CHOICE_FILE: &str = "ai-local-sources.json";
/// 官方程式的空白工作資料夾。
const WORK_DIR: &str = "ai-local-work";
/// 一次讀取（包含檢查登入）最多花多久。
const TIME_LIMIT: Duration = Duration::from_secs(60);
/// 背景更新的最短間隔；少的 5 秒是為了不讓同樣每 15 分鐘一次的卡片計時誤差跳過一輪。
const BACKGROUND_GAP: Duration = Duration::from_secs(15 * 60 - 5);
/// 「立即更新」的最短間隔。
const ASKED_GAP: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Agy,
    ClaudeCode,
}

/// 一個可以讀取用量的官方程式。
#[derive(Debug)]
pub(crate) struct Program {
    kind: Kind,
    /// 服務識別碼
    service: &'static str,
    /// 顯示名稱
    pub(crate) name: &'static str,
    exe: &'static str,
    missing: &'static str,
    signed_out: &'static str,
    too_old: &'static str,
    no_usage: &'static str,
    slow: &'static str,
    unreadable: &'static str,
    failed: &'static str,
    in_game: &'static str,
    saving_power: &'static str,
}

static PROGRAMS: [Program; 2] = [
    Program {
        kind: Kind::Agy,
        service: "gemini",
        name: "agy",
        exe: "agy.exe",
        missing: "找不到 agy，請先安裝 Antigravity CLI",
        signed_out: "agy 還沒登入，請在終端機執行 agy login",
        too_old: "agy 版本太舊，請更新到 1.5.28 以上",
        no_usage: "agy 沒有回報用量，稍後會再試",
        slow: "agy 太久沒有回應，稍後會再試",
        unreadable: "看不懂 agy 的回應，稍後會再試",
        failed: "agy 沒有順利完成，稍後會再試",
        in_game: "遊戲進行中不會執行 agy，結束後會自動更新",
        saving_power: "省電模式開啟時不會執行 agy，關閉後會自動更新",
    },
    Program {
        kind: Kind::ClaudeCode,
        service: "claude",
        name: "Claude Code",
        exe: "claude.exe",
        missing: "找不到 Claude Code，請先安裝",
        signed_out: "Claude Code 還沒登入，請在終端機執行 claude 登入",
        too_old: "Claude Code 版本太舊，請先更新",
        no_usage: "Claude Code 沒有回報用量，請更新它並用 Claude 訂閱登入",
        slow: "Claude Code 太久沒有回應，稍後會再試",
        unreadable: "看不懂 Claude Code 的回應，稍後會再試",
        failed: "Claude Code 沒有順利完成，稍後會再試",
        in_game: "遊戲進行中不會執行 Claude Code，結束後會自動更新",
        saving_power: "省電模式開啟時不會執行 Claude Code，關閉後會自動更新",
    },
];

/// 暫時不執行外部程式的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quiet {
    /// 正在玩遊戲
    Game,
    /// Windows 省電模式
    BatterySaver,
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

/// 這個服務可以用的官方程式。
pub(crate) fn program(service: &str) -> Option<&'static Program> {
    PROGRAMS.iter().find(|p| p.service == service)
}

impl Program {
    const fn quiet_text(&self, quiet: Quiet) -> &'static str {
        match quiet {
            Quiet::Game => self.in_game,
            Quiet::BatterySaver => self.saving_power,
        }
    }

    /// 已知的安裝位置（官方安裝程式的預設路徑）。
    fn known_places(&self) -> Vec<PathBuf> {
        let under = |var: &str, rest: &str| {
            std::env::var_os(var).map(|base| Path::new(&base).join(rest).join(self.exe))
        };
        match self.kind {
            Kind::Agy => under("LOCALAPPDATA", r"agy\bin"),
            Kind::ClaudeCode => under("USERPROFILE", r".local\bin"),
        }
        .into_iter()
        .collect()
    }

    /// 這台電腦上的位置。
    pub(crate) fn locate(&self) -> Option<PathBuf> {
        let path: Option<OsString> = std::env::var_os("PATH");
        local_program::find(&self.known_places(), path.as_deref(), self.exe)
    }
}

/// 保存過的說明文字是不是這裡的固定文字；其他內容（例如被改過的快取檔）不顯示。
pub(crate) fn known_text(service: &str, text: &str) -> Option<&'static str> {
    let p = program(service)?;
    [
        p.missing,
        p.signed_out,
        p.too_old,
        p.no_usage,
        p.slow,
        p.unreadable,
        p.failed,
    ]
    .into_iter()
    .find(|known| *known == text)
}

/// 是不是「暫時不執行」的說明（恢復更新後收起）。
pub(crate) fn is_quiet_text(text: &str) -> bool {
    PROGRAMS
        .iter()
        .any(|p| text == p.in_game || text == p.saving_power)
}

// ── 使用者的選擇 ─────────────────────────────────────────────────────────────

static CHOICES: Mutex<()> = Mutex::new(());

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
    // 小工具已經解除安裝：晚到的選擇不能把檔案寫回來
    if secret_store::is_closed(data_dir, &super::secret_name(service)) {
        return Err("「AI 用量」已經解除安裝".to_string());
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
    let text = serde_json::to_vec(&all).map_err(|e| e.to_string())?;
    deskkit_common::atomic_file::write_atomic(&data_dir.join(CHOICE_FILE), &text, false)
        .map(|_| ())
        .map_err(|e| format!("設定沒有保存: {e}"))
}

/// 清除這個來源在 `DeskKit` 資料夾裡的全部內容（解除安裝「AI 用量」時使用）：
/// 使用者的選擇與工作資料夾；還在執行的程式先結束。官方程式自己的檔案與登入不碰。
///
/// # Errors
/// 有東西刪不掉；可以再呼叫一次。
pub(crate) fn forget(data_dir: &Path) -> Result<(), String> {
    let _turn = CHOICES.lock().unwrap_or_else(PoisonError::into_inner);
    let choice = data_dir.join(CHOICE_FILE);
    let tmp = deskkit_common::atomic_file::sibling_with_suffix(&choice, ".tmp");
    let files = secret_store::remove(&tmp).and(secret_store::remove(&choice));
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

/// 執行官方程式並讀取用量。只在背景執行緒呼叫。
pub(crate) fn fetch(program: &'static Program, data_dir: &Path, ask: &Ask) -> FetchOutcome {
    if let Some(quiet) = ask.quiet {
        if ask.by_user {
            crate::accounts::ai_fetch_note(program.service, Some(program.quiet_text(quiet)));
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
    let permit = local_program::Permit::now();
    // 等待期間使用者可能已經改變選擇，或解除安裝了小工具
    if !enabled(program.service, data_dir) {
        return FetchOutcome::Later;
    }
    let result = match program.locate() {
        Some(exe) => read(program, &exe, &|args, left| {
            local_program::run(&exe, args, &work_dir, left, permit)
        }),
        None => Err(Trouble::Text(program.missing)),
    };
    let seconds = started.elapsed().as_secs();
    tracing::info!(
        provider = program.service,
        seconds,
        ok = result.is_ok(),
        "已執行官方程式讀取用量"
    );
    match result {
        // 瀏覽器登入的資料保留：使用者之後可以改回去
        Ok(snapshot) => FetchOutcome::Ok(snapshot),
        Err(Trouble::Text(text)) => FetchOutcome::Err(text.to_string()),
        // 已經不需要結果：不寫任何紀錄
        Err(Trouble::Stopped) => FetchOutcome::Later,
    }
}

/// 沒有讀到用量的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trouble {
    /// 給使用者看的固定文字
    Text(&'static str),
    /// 執行途中被 [`forget`] 結束
    Stopped,
}

impl From<&'static str> for Trouble {
    fn from(text: &'static str) -> Self {
        Self::Text(text)
    }
}

type Run<'a> = &'a dyn Fn(&[&str], Duration) -> Result<Finished, RunFault>;

/// 檢查版本與登入，再讀取用量；全部加起來不超過 [`TIME_LIMIT`]。
fn read(program: &Program, exe: &Path, run: Run<'_>) -> Result<UsageSnapshot, Trouble> {
    let deadline = Instant::now() + TIME_LIMIT;
    let step = |args: &[&str]| {
        run(args, deadline.saturating_duration_since(Instant::now())).map_err(|fault| match fault {
            RunFault::TimedOut => Trouble::Text(program.slow),
            RunFault::TooMuchOutput => Trouble::Text(program.unreadable),
            RunFault::CannotStart => Trouble::Text(program.failed),
            RunFault::Stopped => Trouble::Stopped,
        })
    };
    let (status, usage): (&[&str], &[&str]) = match program.kind {
        Kind::Agy => {
            // 舊版不認得 `login --status`，可能改為開始登入：先確認版本
            check_version(program, exe, &step)?;
            (&["login", "--status"], &["usage", "--json"])
        }
        Kind::ClaudeCode => (
            &["auth", "status"],
            &[
                "-p",
                "/usage",
                "--output-format",
                "stream-json",
                "--verbose",
                "--no-session-persistence",
                "--strict-mcp-config",
                "--settings",
                r#"{"disableAllHooks":true}"#,
            ],
        ),
    };
    if !step(status)?.success {
        return Err(program.signed_out.into());
    }
    let done = step(usage)?;
    let text = String::from_utf8_lossy(&done.stdout);
    let parsed = match program.kind {
        Kind::Agy => parse_agy(&text),
        Kind::ClaudeCode => parse_claude_code(&text),
    };
    match parsed {
        Report::Usage(snapshot) => Ok(snapshot),
        Report::SignedOut => Err(program.signed_out.into()),
        Report::Nothing => Err(program.no_usage.into()),
        Report::Unreadable if done.success => Err(program.unreadable.into()),
        Report::Unreadable => Err(program.failed.into()),
    }
}

/// `agy` 的最低版本：之前的版本把沒有資料的剩餘量寫成 0。
const MIN_AGY: [u32; 3] = [1, 5, 28];

/// 檢查過的執行檔（路徑、大小、修改時間）：檔案沒有更換就不必再問版本。
type Stamp = (PathBuf, u64, Option<SystemTime>);
static CHECKED: Mutex<Option<Stamp>> = Mutex::new(None);

fn check_version(
    program: &Program,
    exe: &Path,
    step: &dyn Fn(&[&str]) -> Result<Finished, Trouble>,
) -> Result<(), Trouble> {
    let stamp = std::fs::metadata(exe)
        .ok()
        .map(|m| (exe.to_path_buf(), m.len(), m.modified().ok()));
    let checked = || CHECKED.lock().unwrap_or_else(PoisonError::into_inner);
    if stamp.is_some() && *checked() == stamp {
        return Ok(());
    }
    let done = step(&["--version"])?;
    let version = parse_version(&String::from_utf8_lossy(&done.stdout));
    match version {
        Some(version) if version >= MIN_AGY => {
            *checked() = stamp;
            Ok(())
        }
        Some(_) => Err(program.too_old.into()),
        None => Err(program.unreadable.into()),
    }
}

/// 只有三個數字的版本（`1.6.4`）。
fn parse_version(text: &str) -> Option<[u32; 3]> {
    let mut parts = text.trim().split('.').map(str::parse::<u32>);
    let version = [
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    ];
    parts.next().is_none().then_some(version)
}

/// 程式輸出的內容。
#[derive(Debug, PartialEq, Eq)]
enum Report {
    Usage(UsageSnapshot),
    SignedOut,
    /// 看得懂，但沒有任何可用的額度
    Nothing,
    Unreadable,
}

impl Report {
    fn from_quotas(snapshot: Option<UsageSnapshot>) -> Self {
        snapshot.map_or(Self::Nothing, Self::Usage)
    }
}

/// `agy usage --json`：只看 `command.data.groups`；同一份 JSON 的 `usage` 是權杖數，與額度無關。
/// 剩餘比例缺少或不合理就是不知道，略過那一項，不當成 0。
fn parse_agy(text: &str) -> Report {
    let parsed = serde_json::from_str::<Value>(text).ok();
    let groups = parsed
        .as_ref()
        .filter(|v| v.pointer("/command/name").and_then(Value::as_str) == Some("usage"))
        .and_then(|v| v.pointer("/command/data/groups"))
        .and_then(Value::as_array);
    let Some(groups) = groups else {
        return Report::Unreadable;
    };
    let mut quotas: Vec<Quota> = Vec::new();
    for group in groups {
        let buckets = group.get("buckets").and_then(Value::as_array);
        for bucket in buckets.into_iter().flatten() {
            let window = match bucket.get("window").and_then(Value::as_str) {
                Some("5h") => Window::Seconds(FIVE_HOURS),
                Some("weekly") => Window::Seconds(ONE_WEEK),
                _ => continue,
            };
            let used = bucket
                .get("remaining_fraction")
                .and_then(Value::as_f64)
                .filter(|left| (0.0..=1.0).contains(left))
                .and_then(|left| percent((1.0 - left) * 100.0));
            let Some(used) = used else { continue };
            let label = antigravity_group(group, bucket);
            if quotas
                .iter()
                .any(|q| q.group == label && q.window == window)
            {
                continue;
            }
            quotas.push(Quota {
                group: label,
                window,
                used,
                reset: bucket
                    .get("reset_time")
                    .and_then(Value::as_str)
                    .and_then(parse_iso8601_unix),
            });
        }
    }
    Report::from_quotas(UsageSnapshot::new(None, quotas))
}

/// Claude Code 的串流輸出：一行一個 JSON，用量在某一則 `assistant` 訊息的 `usage_report`。
fn parse_claude_code(text: &str) -> Report {
    let mut understood = false;
    for line in text.lines() {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let kind = message.get("type").and_then(Value::as_str);
        understood |= kind == Some("result");
        if kind != Some("assistant") {
            continue;
        }
        let error = message.get("error").and_then(Value::as_str);
        if matches!(
            error,
            Some("authentication_failed" | "oauth_org_not_allowed")
        ) {
            return Report::SignedOut;
        }
        if let Some(report) = message.get("usage_report").filter(|r| r.is_object()) {
            let limits = report
                .get("rate_limits")
                .filter(|r| r.get("limits").is_some_and(Value::is_array));
            return Report::from_quotas(limits.and_then(|r| parse_claude_usage(&r.to_string())));
        }
    }
    if understood {
        Report::Nothing
    } else {
        Report::Unreadable
    }
}

#[cfg(test)]
#[path = "local_tests.rs"]
mod tests;
