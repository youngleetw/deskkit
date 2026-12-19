//! AI 使用量小工具的官方用量同步：啟動獨立的 `deskkit-login.exe`（唯一載入 `WebView2` 的短命程序）。
//!
//! 這是 AI 使用量小工具唯一的資料來源：沒有手動輸入、也不讀取其他工具產生的本機檔案。
//!
//! 宿主本身**不載入任何 `WebView` 元件**，也不接觸 cookie / 權杖：這裡只負責以子程序方式啟動
//! 登入輔助程式、等待它結束，再把它寫入 `ai-usage.json` 的百分比與狀態回寫給小工具。
//!
//! 受理的宿主動作（僅限 `com.deskkit.ai-usage` 發出）：
//! - `ai/login?<provider>`：開啟官方登入視窗；關閉後立即抓取一次。
//! - `ai/logout?<provider|all>`：清除該供應商的 cookie 或整個 profile。
//! - `ai/fetch`：背景抓取設定中顯示的供應商（`show_<provider>`，預設全部；間隔不得短於一分鐘）。
#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::{ActionContext, LiveUpdate, spawn_job};

/// 唯一允許發出帳號動作的小工具。
const WIDGET_ID: &str = "com.deskkit.ai-usage";
/// 登入輔助程式檔名（需與宿主執行檔位於同一目錄）。
const HELPER_EXE: &str = "deskkit-login.exe";
/// 支援官方登入同步的供應商。
const PROVIDERS: [&str; 2] = ["codex", "claude"];
/// 回寫給小工具的設定鍵。
const LIVE_KEY: &str = "ai_live_state";
/// 宿主端的抓取頻率下限（小工具端預設間隔更長；這裡防止沙盒內的小工具過度要求）。
const MIN_FETCH_GAP: Duration = Duration::from_secs(60);
/// 背景程序的最長存活時間（輔助程式自身有 30 秒內的期限；這是最後防線）。
const KILL_AFTER: Duration = Duration::from_secs(45);
/// 輔助程式回報「已有另一個執行個體」的結束代碼。
const EXIT_BUSY: i32 = 3;

/// 同一時間只允許一個登入 / 抓取程序。
static HELPER_BUSY: AtomicBool = AtomicBool::new(false);
/// 上一次開始抓取的時間。
static LAST_FETCH: Mutex<Option<Instant>> = Mutex::new(None);

/// 佔用旗標的 RAII 守衛：工作結束（或執行緒建立失敗）時自動釋放。
struct BusyGuard;

impl BusyGuard {
    fn acquire() -> Option<Self> {
        (!HELPER_BUSY.swap(true, Ordering::SeqCst)).then_some(Self)
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        HELPER_BUSY.store(false, Ordering::SeqCst);
    }
}

/// 解析後的帳號動作。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Job {
    Login(&'static str),
    Logout(&'static str),
    Fetch(Vec<&'static str>),
}

fn known_provider(id: &str) -> Option<&'static str> {
    PROVIDERS.iter().copied().find(|p| *p == id)
}

fn is_on(ctx: &ActionContext<'_>, key: &str, default: bool) -> bool {
    ctx.config
        .get(key)
        .map_or(default, |v| matches!(v.trim(), "on" | "true" | "1" | "yes"))
}

/// 動作路徑的解析結果。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Parsed {
    /// 不是本模組的路徑
    NotMine,
    /// 受理但不執行（來源、參數或設定不符）
    Rejected,
    /// 要執行的工作
    Run(Job),
}

/// 把動作路徑解析成工作。
fn parse_job(action_path: &str, ctx: &ActionContext<'_>) -> Parsed {
    let path = action_path.trim();
    let (name, arg) = path.split_once('?').unwrap_or((path, ""));
    let arg = arg.trim();
    let job = match name {
        "ai/login" => known_provider(arg).map(Job::Login),
        "ai/logout" if arg == "all" => Some(Job::Logout("all")),
        "ai/logout" => known_provider(arg).map(Job::Logout),
        "ai/fetch" => {
            let enabled: Vec<&'static str> = PROVIDERS
                .iter()
                .copied()
                .filter(|p| is_on(ctx, &format!("show_{p}"), true))
                .collect();
            (!enabled.is_empty()).then_some(Job::Fetch(enabled))
        }
        _ => return Parsed::NotMine,
    };
    // 帳號動作只受理官方 AI 用量小工具，且其 Manifest 必須宣告 `ai.usage`
    match job {
        Some(job)
            if ctx.widget_id == WIDGET_ID
                && ctx.permits(deskkit_common::host_actions::PERM_AI_USAGE) =>
        {
            Parsed::Run(job)
        }
        _ => Parsed::Rejected,
    }
}

fn helper_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let candidate = exe.parent()?.join(HELPER_EXE);
    candidate.is_file().then_some(candidate)
}

/// 啟動輔助程式並等待結束；回傳結束代碼（無法啟動、被終止或逾時強制結束時為 `None`）。
fn run_helper(
    helper: &Path,
    data_dir: &Path,
    args: &[&str],
    kill_after: Option<Duration>,
) -> Option<i32> {
    let mut child = Command::new(helper)
        .arg("--data-dir")
        .arg(data_dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| tracing::debug!(error = %err, "無法啟動 deskkit-login"))
        .ok()?;
    let Some(limit) = kill_after else {
        return child.wait().ok().and_then(|status| status.code());
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.code(),
            Ok(None) if started.elapsed() < limit => {
                std::thread::sleep(Duration::from_millis(200));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn host_status_of(exit_code: Option<i32>) -> &'static str {
    match exit_code {
        Some(0) => "ok",
        Some(EXIT_BUSY) => "busy",
        _ => "failed",
    }
}

fn number_field(obj: Option<&serde_json::Map<String, Value>>, key: &str, max: u64) -> String {
    obj.and_then(|o| o.get(key))
        .and_then(Value::as_u64)
        .filter(|n| *n <= max)
        .map_or_else(String::new, |n| n.to_string())
}

/// 把 `ai-usage.json` 的內容轉成回寫給小工具的線路格式（只含狀態、百分比與時間）。
///
/// 格式：`v1|<宿主狀態>|<更新時間>|<供應商>,<狀態>,<5h 已用>,<每週已用>,<5h 重置>,<每週重置>|…`；
/// 缺少的欄位留空，狀態僅可能是 `ok` / `signed_out` / `error` / `unknown`。
#[must_use]
pub fn build_live_state(usage_json: &str, host_status: &str) -> String {
    let parsed: Option<Value> = serde_json::from_str(usage_json).ok();
    let obj = parsed.as_ref().and_then(Value::as_object);
    let mut out = format!(
        "v1|{host_status}|{}",
        number_field(obj, "updated_at", u64::MAX)
    );
    for provider in PROVIDERS {
        let status = obj
            .and_then(|o| o.get(&format!("{provider}_status")))
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "ok" | "signed_out" | "error"))
            .unwrap_or("unknown");
        let field =
            |suffix: &str, max: u64| number_field(obj, &format!("{provider}_{suffix}"), max);
        let _ = write!(
            out,
            "|{provider},{status},{},{},{},{}",
            field("session", 100),
            field("weekly", 100),
            field("session_resets_at", u64::MAX),
            field("weekly_resets_at", u64::MAX),
        );
    }
    out
}

fn publish(tx: &Sender<LiveUpdate>, widget_id: &str, data_dir: &Path, host_status: &str) {
    let raw = std::fs::read_to_string(data_dir.join("ai-usage.json")).unwrap_or_default();
    let _ = tx.send(LiveUpdate {
        widget_id: widget_id.to_string(),
        key: LIVE_KEY.to_string(),
        value: build_live_state(&raw, host_status),
    });
}

/// 宿主端頻率下限：距離上次抓取不足 [`MIN_FETCH_GAP`] 時回傳 `false`。
fn fetch_allowed_now() -> bool {
    let Ok(mut last) = LAST_FETCH.lock() else {
        return false;
    };
    if last.is_some_and(|at| at.elapsed() < MIN_FETCH_GAP) {
        return false;
    }
    *last = Some(Instant::now());
    true
}

fn run_job(job: &Job, helper: &Path, data_dir: &Path) -> &'static str {
    match job {
        Job::Login(provider) => {
            let login = run_helper(helper, data_dir, &["--login", provider], None);
            if login == Some(0) {
                host_status_of(run_helper(
                    helper,
                    data_dir,
                    &["--fetch", provider],
                    Some(KILL_AFTER),
                ))
            } else {
                host_status_of(login)
            }
        }
        Job::Logout(target) => host_status_of(run_helper(
            helper,
            data_dir,
            &["--logout", target],
            Some(KILL_AFTER),
        )),
        Job::Fetch(providers) => {
            let mut args = vec!["--fetch"];
            args.extend(providers.iter().copied());
            host_status_of(run_helper(helper, data_dir, &args, Some(KILL_AFTER)))
        }
    }
}

/// 處理屬於本模組的宿主動作；非本模組路徑回傳 `false`。
pub(crate) fn handle(action_path: &str, ctx: &ActionContext<'_>, tx: &Sender<LiveUpdate>) -> bool {
    let job = match parse_job(action_path, ctx) {
        Parsed::NotMine => return false,
        Parsed::Rejected => {
            tracing::debug!(path = %action_path.trim(), "帳號動作未執行（來源、參數或設定不符）");
            return true;
        }
        Parsed::Run(job) => job,
    };
    let Some(helper) = helper_path() else {
        tracing::debug!("找不到 deskkit-login.exe（需與宿主執行檔位於同一目錄）");
        publish(tx, ctx.instance_key, ctx.data_dir, "helper_missing");
        return true;
    };
    // 先取得忙碌權、再蓋 60 秒節流戳記：否則工作因 helper 忙碌被擱置時，
    // 節流視窗已被浪費，下一次真正能執行的抓取還得再等 60 秒
    let Some(guard) = BusyGuard::acquire() else {
        return true;
    };
    if matches!(job, Job::Fetch(_)) && !fetch_allowed_now() {
        return true;
    }
    let widget_id = ctx.instance_key.to_string();
    let data_dir = ctx.data_dir.to_path_buf();
    let tx = tx.clone();
    spawn_job("ai-login", move || {
        let _guard = guard;
        let host_status = run_job(&job, &helper, &data_dir);
        publish(&tx, &widget_id, &data_dir, host_status);
    });
    true
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::mpsc;

    use super::*;

    fn config(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    static GRANTED: std::sync::LazyLock<Vec<String>> =
        std::sync::LazyLock::new(|| vec![deskkit_common::host_actions::PERM_AI_USAGE.to_string()]);

    fn ctx<'a>(widget_id: &'a str, config: &'a BTreeMap<String, String>) -> ActionContext<'a> {
        ActionContext {
            widget_id,
            instance_key: widget_id,
            config,
            connection_config: config,
            data_dir: Path::new("."),
            host_actions: &GRANTED,
        }
    }

    #[test]
    fn rejects_account_actions_without_ai_usage_permission() {
        let cfg = config(&[]);
        let denied = ActionContext {
            widget_id: WIDGET_ID,
            instance_key: WIDGET_ID,
            config: &cfg,
            connection_config: &cfg,
            data_dir: Path::new("."),
            host_actions: &[],
        };
        // 即使 ID 相同，Manifest 未宣告 ai.usage 也不執行
        assert_eq!(parse_job("ai/login?claude", &denied), Parsed::Rejected);
        assert_eq!(parse_job("ai/fetch", &denied), Parsed::Rejected);
        let (tx, rx) = mpsc::channel();
        assert!(handle("ai/fetch", &denied, &tx));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn parses_only_own_paths_and_known_providers() {
        let on = config(&[("show_codex", "false")]);
        let defaults = config(&[]);
        let none = config(&[("show_codex", "false"), ("show_claude", "false")]);
        let c = ctx(WIDGET_ID, &on);
        assert_eq!(parse_job("ai/sync", &c), Parsed::NotMine);
        assert_eq!(parse_job("stocks/sync", &c), Parsed::NotMine);
        assert_eq!(
            parse_job("ai/login?claude", &c),
            Parsed::Run(Job::Login("claude"))
        );
        assert_eq!(parse_job("ai/login?gemini", &c), Parsed::Rejected);
        assert_eq!(parse_job("ai/login?--logout", &c), Parsed::Rejected);
        assert_eq!(
            parse_job(" ai/logout?all ", &c),
            Parsed::Run(Job::Logout("all"))
        );
        assert_eq!(
            parse_job("ai/fetch", &c),
            Parsed::Run(Job::Fetch(vec!["claude"]))
        );
        // 預設同步全部支援的供應商（登入是唯一的資料來源，沒有需要另外開啟的開關）
        assert_eq!(
            parse_job("ai/fetch", &ctx(WIDGET_ID, &defaults)),
            Parsed::Run(Job::Fetch(vec!["codex", "claude"]))
        );
        // 設定中全部隱藏時不抓取
        assert_eq!(
            parse_job("ai/fetch", &ctx(WIDGET_ID, &none)),
            Parsed::Rejected
        );
        // 其他小工具不得發出帳號動作
        assert_eq!(
            parse_job("ai/login?claude", &ctx("com.example.other", &on)),
            Parsed::Rejected
        );
    }

    #[test]
    fn live_state_contains_only_status_numbers_and_times() {
        let raw = r#"{
            "updated_at": 1767000000,
            "codex_status": "ok", "codex_session": 17, "codex_weekly": 63,
            "codex_session_resets_at": 1767322800,
            "claude_status": "signed_out", "claude_session": 420,
            "claude_error": "<script>", "cursor_session": 5
        }"#;
        assert_eq!(
            build_live_state(raw, "ok"),
            "v1|ok|1767000000|codex,ok,17,63,1767322800,|claude,signed_out,,,,"
        );
        assert_eq!(
            build_live_state("", "helper_missing"),
            "v1|helper_missing||codex,unknown,,,,|claude,unknown,,,,"
        );
        assert_eq!(
            build_live_state(r#"{"claude_status": "weird|,\n"}"#, "failed"),
            "v1|failed||codex,unknown,,,,|claude,unknown,,,,"
        );
    }

    #[test]
    fn handle_ignores_foreign_paths_and_reports_missing_helper() {
        let cfg = config(&[]);
        let hidden = config(&[("show_codex", "false"), ("show_claude", "false")]);
        let (tx, rx) = mpsc::channel();
        assert!(!handle("ai/sync", &ctx(WIDGET_ID, &cfg), &tx));
        assert!(handle("ai/fetch", &ctx(WIDGET_ID, &hidden), &tx));
        assert!(rx.try_recv().is_err());
        // 測試執行檔旁沒有 deskkit-login.exe：必須回報清楚狀態而不是默默失敗
        assert!(helper_path().is_none());
        assert!(handle("ai/fetch", &ctx(WIDGET_ID, &cfg), &tx));
        assert!(
            rx.try_recv()
                .is_ok_and(|u| u.value.starts_with("v1|helper_missing|"))
        );
        assert!(handle("ai/login?claude", &ctx(WIDGET_ID, &cfg), &tx));
        let update = rx.try_recv().unwrap();
        assert_eq!(update.widget_id, WIDGET_ID);
        assert_eq!(update.key, LIVE_KEY);
        assert!(update.value.starts_with("v1|helper_missing|"));
    }

    #[test]
    fn exit_codes_map_to_host_status() {
        assert_eq!(host_status_of(Some(0)), "ok");
        assert_eq!(host_status_of(Some(3)), "busy");
        assert_eq!(host_status_of(Some(4)), "failed");
        assert_eq!(host_status_of(None), "failed");
    }
}
