//! 「複製診斷資料」：每個服務最近一次取得用量的經過，只留在記憶體。
//!
//! 欄位都是固定的種類、數字與固定的主機名稱：帳號、權杖、檔案路徑與程式輸出放不進來。
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::local::{self, Trouble};
use super::programs::Install;

/// 讀取的步驟。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Version,
    SignIn,
    Usage,
}

impl Step {
    const fn number(self) -> u8 {
        match self {
            Self::Version => 1,
            Self::SignIn => 2,
            Self::Usage => 3,
        }
    }

    const fn text(self) -> &'static str {
        match self {
            Self::Version => "確認版本",
            Self::SignIn => "確認登入",
            Self::Usage => "讀取用量",
        }
    }
}

/// 操作用量畫面時最後認得的階段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    Starting,
    /// 詢問是否信任資料夾
    Trust,
    Login,
    /// 其他等使用者回答的畫面
    Question,
    Unknown,
    Prompt,
    Typed,
    Panel,
    Limits,
}

impl Stage {
    const fn text(self) -> &'static str {
        match self {
            Self::Starting => "啟動中",
            Self::Trust => "詢問是否信任資料夾",
            Self::Login => "登入畫面",
            Self::Question => "等使用者回答的畫面",
            Self::Unknown => "不認得的畫面",
            Self::Prompt => "輸入列",
            Self::Typed => "已輸入 /usage",
            Self::Panel => "用量畫面",
            Self::Limits => "方案額度",
        }
    }
}

/// 信任資料夾的問題沒有回答的原因：固定的種類，選項只有數量。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrustStop {
    /// 我們的資料夾不是空的
    NotEmpty,
    /// 資料夾是連結，或無法確認
    NotOurs,
    OtherFolder,
    /// 畫面要信任的是上層的整個 Git 儲存庫
    Repository,
    Options {
        marks: usize,
        yes: usize,
    },
    NotMoving,
}

impl TrustStop {
    fn text(self) -> String {
        match self {
            Self::NotEmpty => "我們的資料夾不是空的".to_string(),
            Self::NotOurs => "無法確認我們的資料夾".to_string(),
            Self::OtherFolder => "資料夾不同".to_string(),
            Self::Repository => "要信任的是上層的儲存庫".to_string(),
            Self::Options { marks, yes } => {
                format!("看不懂選項（選取標記 {marks} 個，「是」{yes} 個）")
            }
            Self::NotMoving => "選項沒有移動".to_string(),
        }
    }
}

/// 從官方程式讀取的經過。
#[derive(Debug, Clone, Default)]
struct ProgramRun {
    install: Option<Install>,
    version: Option<[u32; 3]>,
    signed_in: Option<bool>,
    exit_code: Option<i32>,
    step: Option<Step>,
    /// 改讀用量畫面時：最後認得的階段，以及有沒有看到百分比
    screen: Option<(Stage, bool)>,
    /// 沒有回答信任問題的原因
    trust: Option<TrustStop>,
    /// 花了多久與結果；執行中為 `None`
    done: Option<(Duration, Option<Trouble>)>,
}

/// 瀏覽器登入最近一次的請求。
#[derive(Debug, Clone)]
struct HttpRun {
    /// 主機與端點路徑（已去掉可能是識別碼的部分）
    endpoint: String,
    /// 狀態碼；沒有收到回應時為 `None`
    status: Option<u32>,
    retry_after: Option<u64>,
}

#[derive(Debug, Clone, Default)]
struct Entry {
    program: Option<ProgramRun>,
    http: Option<HttpRun>,
    /// 瀏覽器登入沒有完成的原因（固定文字）
    sign_in_failed: Option<&'static str>,
    /// 瀏覽器登入連續幾次讀不到用量
    failures: u32,
    at: Option<Instant>,
}

static ENTRIES: Mutex<BTreeMap<&'static str, Entry>> = Mutex::new(BTreeMap::new());

fn entries() -> MutexGuard<'static, BTreeMap<&'static str, Entry>> {
    ENTRIES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn change(service: &'static str, edit: impl FnOnce(&mut Entry)) {
    let mut all = entries();
    let entry = all.entry(service).or_default();
    entry.at = Some(Instant::now());
    edit(entry);
}

fn change_run(service: &'static str, edit: impl FnOnce(&mut ProgramRun)) {
    change(service, |entry| {
        edit(entry.program.get_or_insert_with(ProgramRun::default));
    });
}

pub(super) fn program_started(service: &'static str, install: Option<Install>) {
    change(service, |entry| {
        entry.program = Some(ProgramRun {
            install,
            ..ProgramRun::default()
        });
    });
}

/// 進到下一步；帳號清單的進度也一起更新。
pub(super) fn at(service: &'static str, step: Step) {
    change_run(service, |run| {
        run.step = Some(step);
        run.exit_code = None;
    });
    crate::accounts::ai_reading_step(step.number());
}

/// 用量畫面進行到哪一個階段。
pub(super) fn stage(service: &'static str, stage: Stage) {
    change_run(service, |run| {
        run.screen = Some((stage, run.screen.is_some_and(|(_, saw)| saw)));
    });
}

pub(super) fn trust_stopped(service: &'static str, stop: TrustStop) {
    change_run(service, |run| run.trust = Some(stop));
}

pub(super) fn saw_percentages(service: &'static str) {
    change_run(service, |run| {
        if let Some((_, saw)) = &mut run.screen {
            *saw = true;
        }
    });
}

pub(super) fn version(service: &'static str, version: [u32; 3]) {
    change_run(service, |run| run.version = Some(version));
}

pub(super) fn signed_in(service: &'static str, yes: bool) {
    change_run(service, |run| run.signed_in = Some(yes));
}

pub(super) fn exit_code(service: &'static str, code: Option<i32>) {
    change_run(service, |run| run.exit_code = code);
}

pub(super) fn program_done(service: &'static str, took: Duration, trouble: Option<Trouble>) {
    change_run(service, |run| run.done = Some((took, trouble)));
}

/// 瀏覽器登入沒有完成。
pub(crate) fn sign_in_failed(service: &'static str, reason: &'static str) {
    change(service, |entry| entry.sign_in_failed = Some(reason));
}

/// 瀏覽器登入讀取用量的結果。
pub(crate) fn browser_result(service: &'static str, ok: bool) {
    change(service, |entry| {
        if ok {
            entry.sign_in_failed = None;
            entry.failures = 0;
        } else {
            entry.failures = entry.failures.saturating_add(1);
        }
    });
}

/// 瀏覽器登入連續讀不到用量（一次可能只是網路不穩）。
pub(crate) fn keeps_failing(service: &str) -> bool {
    entries().get(service).is_some_and(|e| e.failures >= 2)
}

thread_local! {
    /// 這個執行緒正在處理的服務：記下請求時才知道是誰的。
    static CURRENT: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// 這個執行緒接下來的請求屬於 `service`；回傳值被丟棄時恢復。
pub(crate) fn working_on(service: &'static str) -> impl Drop {
    struct Restore(Option<&'static str>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.set(self.0);
        }
    }
    Restore(CURRENT.replace(Some(service)))
}

/// 記下一次請求；`reply` 為狀態碼與要求等待的時間。
pub(super) fn request(host: &str, path: &str, reply: Option<(u32, Option<Duration>)>) {
    let Some(service) = CURRENT.get() else {
        return;
    };
    let endpoint = format!("{host}{}", clean_path(path));
    change(service, |entry| {
        entry.http = Some(HttpRun {
            endpoint,
            status: reply.map(|(status, _)| status),
            retry_after: reply.and_then(|(_, wait)| wait).map(|w| w.as_secs()),
        });
    });
}

/// 端點路徑，不含查詢字串；像識別碼的一段（有版本號以外的數字、很長或有特殊字元）換成 `…`。
fn clean_path(path: &str) -> String {
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let clean = |part: &str| {
        // `v1`、`v1internal`：版本號
        let rest = part.strip_prefix('v').map_or(part, |rest| {
            rest.trim_start_matches(|c: char| c.is_ascii_digit())
        });
        let digits = rest.contains(|c: char| c.is_ascii_digit());
        let plain = part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'));
        if plain && !digits && part.len() <= 40 {
            part.to_string()
        } else {
            "…".to_string()
        }
    };
    path.split('/').map(clean).collect::<Vec<_>>().join("/")
}

/// 可以貼給協助者的文字。
pub(crate) fn report(data_dir: &Path) -> String {
    let all = entries().clone();
    let mut out = format!("DeskKit {} AI 用量診斷資料\n", env!("CARGO_PKG_VERSION"));
    for service in super::super::provider_ids() {
        let entry = all.get(service).cloned().unwrap_or_default();
        let program = local::program(service);
        let saved = super::super::sign_in_saved(service, data_dir);
        // 沒有官方程式、也沒有登入過的服務不列
        if program.is_none() && !saved && entry.at.is_none() {
            continue;
        }
        let _ = writeln!(out, "\n[{service}]");
        let local = local::enabled(service, data_dir);
        let source = match (local, saved) {
            (true, true) => "官方程式（另外保存了瀏覽器登入）",
            (true, false) => "官方程式",
            (false, true) => "瀏覽器登入",
            (false, false) => "沒有使用",
        };
        let _ = writeln!(out, "來源：{source}");
        if let Some(program) = program {
            let found = local::last_found(program, data_dir);
            let found = found.map_or("找不到", |(_, install)| install.text());
            let _ = writeln!(out, "{}：{found}", program.name);
            if let Some(run) = &entry.program {
                write_run(&mut out, run);
            }
            if service == super::status_line::SERVICE {
                out.push_str(&super::status_line::report(data_dir));
            }
        }
        if let Some(reason) = entry.sign_in_failed {
            let _ = writeln!(out, "瀏覽器登入沒有完成：{reason}");
        }
        if let Some(http) = &entry.http {
            let status = http
                .status
                .map_or_else(|| "沒有回應".to_string(), |s| format!("HTTP {s}"));
            let _ = write!(out, "最近的連線：{status} {}", http.endpoint);
            if let Some(wait) = http.retry_after {
                let _ = write!(out, "，Retry-After {wait} 秒");
            }
            out.push('\n');
        }
        if entry.failures > 0 {
            let _ = writeln!(out, "連續讀不到用量：{} 次", entry.failures);
        }
        if let Some(at) = entry.at {
            let _ = writeln!(out, "時間：{} 分鐘前", at.elapsed().as_secs() / 60);
        }
    }
    out
}

fn write_run(out: &mut String, run: &ProgramRun) {
    if let Some(install) = run.install {
        let _ = writeln!(out, "上次使用：{}", install.text());
    }
    if let Some([a, b, c]) = run.version {
        let _ = writeln!(out, "版本：{a}.{b}.{c}");
    }
    if let Some(yes) = run.signed_in {
        let _ = writeln!(out, "已登入：{}", if yes { "是" } else { "否" });
    }
    if let Some(code) = run.exit_code {
        let _ = writeln!(out, "結束代碼：{code}");
    }
    if run.step == Some(Step::Usage) {
        let way = if run.screen.is_some() {
            "用量畫面"
        } else {
            "指令輸出"
        };
        let _ = writeln!(out, "讀取方式：{way}");
    }
    if let Some((stage, saw)) = run.screen {
        let _ = writeln!(out, "畫面停在：{}", stage.text());
        if let Some(stop) = run.trust {
            let _ = writeln!(out, "沒有回答的原因：{}", stop.text());
        }
        let _ = writeln!(out, "看到百分比：{}", if saw { "是" } else { "否" });
    }
    let step = run.step.map_or("尋找程式", Step::text);
    let _ = match run.done {
        None => writeln!(out, "結果：還在執行（{step}）"),
        Some((took, None)) => writeln!(out, "結果：成功，{:.1} 秒", took.as_secs_f32()),
        Some((took, Some(trouble))) => writeln!(
            out,
            "結果：停在「{step}」（{trouble:?}），{:.1} 秒",
            took.as_secs_f32()
        ),
    };
}

#[cfg(test)]
#[path = "diagnostics_tests.rs"]
pub(super) mod tests;
