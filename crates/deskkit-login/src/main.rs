//! `deskkit-login`：`DeskKit` 帳號登入輔助程式（短命的獨立程序）。
//!
//! `DeskKit` 的紅線是「常駐元件禁用 `WebView`」。AI 使用量小工具的帳號同步需要瀏覽器工作階段，
//! 因此把 `WebView2` 完全隔離在這個**用完即結束**的程序：常駐宿主 `deskkit-app` 不連結、
//! 不載入任何 `WebView` 元件，只在使用者開啟功能後以子程序方式啟動本程式。
//!
//! 用法：
//! - `deskkit-login --login <provider>`：開啟可見視窗載入官方登入頁，關閉視窗即結束。
//! - `deskkit-login --fetch [provider…]`：不顯示任何視窗，取得額度後合併寫入 `ai-usage.json`。
//! - `deskkit-login --logout <provider|all>`：清除該供應商的 cookie 或整個 profile。
//! - 選用 `--data-dir <目錄>`：覆寫資料目錄（預設 `%LOCALAPPDATA%\DeskKit`）。
//!
//! cookie / 權杖只存在於 `WebView2` profile（`<資料目錄>\webview-profile`，由 Chromium 以 DPAPI
//! 加密），本程式不匯出、不複製、不記錄；離開 `WebView` 的只有百分比數字與重置時間。
// crate 根層級用 deny（forbid 會讓 `webview` FFI 子模組無法 allow）；純邏輯子模組各自 forbid。
#![deny(unsafe_code)]
#![windows_subsystem = "windows"]

mod providers;
mod script;
mod usage;
mod webview;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use providers::{Provider, SUPPORTED};
use usage::Outcome;

/// 抓取模式的整體期限（含 `WebView2` 啟動）。
const FETCH_BUDGET: Duration = Duration::from_secs(28);
/// 登出模式的整體期限。
const LOGOUT_BUDGET: Duration = Duration::from_secs(20);
/// 看門狗寬限：超過期限這麼久仍未結束就強制結束程序，確保不殘留。
const WATCHDOG_GRACE: Duration = Duration::from_secs(4);

const EXIT_USAGE: u8 = 2;
const EXIT_BUSY: u8 = 3;
const EXIT_FAILED: u8 = 4;
const EXIT_WATCHDOG: u8 = 5;

/// 登出目標。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogoutTarget {
    One(&'static Provider),
    All,
}

/// 解析後的命令。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Command {
    Login(&'static Provider),
    Fetch(Vec<&'static Provider>),
    Logout(LogoutTarget),
}

/// 解析命令列；格式錯誤或供應商未知時回傳 `None`。
fn parse_args(args: &[String]) -> Option<(Option<PathBuf>, Command)> {
    let mut data_dir = None;
    let mut rest = args;
    if let [flag, dir, tail @ ..] = rest {
        if flag == "--data-dir" {
            data_dir = Some(PathBuf::from(dir));
            rest = tail;
        }
    }
    let (mode, operands) = rest.split_first()?;
    let command = match (mode.as_str(), operands) {
        ("--login", [id]) => Command::Login(providers::find(id)?),
        ("--fetch", []) => Command::Fetch(SUPPORTED.to_vec()),
        ("--fetch", ids) => {
            let mut list: Vec<&'static Provider> = Vec::with_capacity(ids.len());
            for id in ids {
                let provider = providers::find(id)?;
                if !list.contains(&provider) {
                    list.push(provider);
                }
            }
            Command::Fetch(list)
        }
        ("--logout", [id]) if id == "all" => Command::Logout(LogoutTarget::All),
        ("--logout", [id]) => Command::Logout(LogoutTarget::One(providers::find(id)?)),
        _ => return None,
    };
    Some((data_dir, command))
}

fn default_data_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(|base| PathBuf::from(base).join("DeskKit"))
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn write_results(data_dir: &Path, results: &[(&Provider, Outcome)]) -> bool {
    match usage::merge_into_file(&data_dir.join("ai-usage.json"), results, now_unix_secs()) {
        Ok(()) => true,
        Err(err) => {
            eprintln!("deskkit-login: {err}");
            false
        }
    }
}

/// 啟動看門狗：超過期限仍未結束時，把未完成的供應商記為逾時後強制結束程序。
fn spawn_watchdog(budget: Duration, data_dir: &Path, providers: &[&'static Provider]) {
    let data_dir = data_dir.to_path_buf();
    let providers = providers.to_vec();
    let spawned = std::thread::Builder::new()
        .name("deskkit-login-watchdog".to_string())
        .spawn(move || {
            std::thread::sleep(budget + WATCHDOG_GRACE);
            let results: Vec<(&Provider, Outcome)> = providers
                .iter()
                .map(|p| (*p, Outcome::Error("watchdog".to_string())))
                .collect();
            let _ = write_results(&data_dir, &results);
            std::process::exit(i32::from(EXIT_WATCHDOG));
        });
    if let Err(err) = spawned {
        eprintln!("deskkit-login: 看門狗啟動失敗: {err}");
    }
}

fn run_fetch(data_dir: &Path, profile_dir: &Path, providers: &[&'static Provider]) -> ExitCode {
    let deadline = Instant::now() + FETCH_BUDGET;
    spawn_watchdog(FETCH_BUDGET, data_dir, providers);
    let results = webview::fetch::run(providers, profile_dir, deadline);
    if write_results(data_dir, &results) {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_FAILED)
    }
}

/// 刪除整個 profile 目錄（瀏覽器子程序可能尚未完全結束，短暫重試）。
fn remove_profile(profile_dir: &Path) -> Result<(), String> {
    let mut last_error = String::new();
    for _ in 0..10 {
        match std::fs::remove_dir_all(profile_dir) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => last_error = err.to_string(),
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(format!("無法刪除 profile 目錄: {last_error}"))
}

fn run_logout(data_dir: &Path, profile_dir: &Path, target: LogoutTarget) -> ExitCode {
    let affected: Vec<&'static Provider> = match target {
        LogoutTarget::All => SUPPORTED.to_vec(),
        LogoutTarget::One(provider) => vec![provider],
    };
    let cleared = match target {
        LogoutTarget::All => remove_profile(profile_dir),
        LogoutTarget::One(_) if !profile_dir.exists() => Ok(()),
        LogoutTarget::One(provider) => {
            spawn_watchdog(LOGOUT_BUDGET, data_dir, &[]);
            let deadline = Instant::now() + LOGOUT_BUDGET;
            webview::logout::clear_provider_cookies(provider, profile_dir, deadline).map(|_| ())
        }
    };
    if let Err(err) = cleared {
        eprintln!("deskkit-login: {err}");
        return ExitCode::from(EXIT_FAILED);
    }
    let results: Vec<(&Provider, Outcome)> =
        affected.iter().map(|p| (*p, Outcome::SignedOut)).collect();
    if write_results(data_dir, &results) {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_FAILED)
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((data_dir_arg, command)) = parse_args(&args) else {
        eprintln!(
            "用法: deskkit-login [--data-dir <目錄>] (--login <provider> | --fetch [provider…] | --logout <provider|all>)"
        );
        return ExitCode::from(EXIT_USAGE);
    };
    let Some(data_dir) = data_dir_arg.or_else(default_data_dir) else {
        eprintln!("deskkit-login: 找不到 LOCALAPPDATA");
        return ExitCode::from(EXIT_FAILED);
    };
    let profile_dir = data_dir.join("webview-profile");
    let Some(_instance) = webview::acquire_single_instance() else {
        eprintln!("deskkit-login: 已有另一個登入 / 同步程序正在執行");
        return ExitCode::from(EXIT_BUSY);
    };
    if let Err(err) = webview::init_process() {
        eprintln!("deskkit-login: {err}");
        return ExitCode::from(EXIT_FAILED);
    }
    match command {
        Command::Login(provider) => match webview::login_window::run(provider, &profile_dir) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("deskkit-login: {err}");
                ExitCode::from(EXIT_FAILED)
            }
        },
        Command::Fetch(providers) => run_fetch(&data_dir, &profile_dir, &providers),
        Command::Logout(target) => run_logout(&data_dir, &profile_dir, target),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use providers::{CLAUDE, CODEX};

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn parses_modes_and_rejects_unknown_providers() {
        assert_eq!(
            parse_args(&args(&["--login", "claude"])),
            Some((None, Command::Login(&CLAUDE)))
        );
        assert_eq!(
            parse_args(&args(&["--fetch"])),
            Some((None, Command::Fetch(vec![&CODEX, &CLAUDE])))
        );
        assert_eq!(
            parse_args(&args(&[
                "--data-dir",
                "C:\\x",
                "--fetch",
                "claude",
                "claude"
            ])),
            Some((Some(PathBuf::from("C:\\x")), Command::Fetch(vec![&CLAUDE])))
        );
        assert_eq!(
            parse_args(&args(&["--logout", "all"])),
            Some((None, Command::Logout(LogoutTarget::All)))
        );
        assert_eq!(
            parse_args(&args(&["--logout", "codex"])),
            Some((None, Command::Logout(LogoutTarget::One(&CODEX))))
        );
        // Cursor / Copilot / Gemini 尚未支援帳號同步
        assert_eq!(parse_args(&args(&["--login", "gemini"])), None);
        assert_eq!(parse_args(&args(&["--fetch", "cursor"])), None);
        assert_eq!(parse_args(&args(&["--login"])), None);
        assert_eq!(parse_args(&args(&["--login", "claude", "extra"])), None);
        assert_eq!(parse_args(&args(&["https://evil.example"])), None);
        assert_eq!(parse_args(&[]), None);
    }
}
