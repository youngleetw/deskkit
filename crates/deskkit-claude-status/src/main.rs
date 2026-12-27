//! Claude Code 更新狀態列時執行的小程式；用法見 [`deskkit_claude_status::command`]。
//!
//! - 沒有參數：讀取標準輸入並更新用量紀錄，不輸出任何文字。
//! - `--pass`：同時把標準輸入原封不動寫到標準輸出。
//! - `--then <PowerShell 資料夾>`：以原本的狀態列指令執行，結束代碼相同。
//! - `--restore [資料夾]`：解除安裝時還原狀態列。結束代碼 0 是完成或不需要，3 是被別人改過、沒有更動，
//!   4 是沒有成功。
//!
//! 任何錯誤都不顯示，也不影響 Claude Code。
#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::io::{ErrorKind, Read, Write};
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use deskkit_claude_status::link::{self, Undone};
use deskkit_claude_status::{command, folder, now_unix, record};

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next();
    let data = data_dir();
    match mode.as_ref().and_then(|m| m.to_str()) {
        Some(command::PASS) => {
            let input = pass_on(Some(std::io::stdout()));
            save(data.as_deref(), &input);
            ExitCode::SUCCESS
        }
        Some(command::THEN) => then(data.as_deref(), args.next()),
        Some("--restore") => restore(args.next().map(PathBuf::from).or(data)),
        _ => {
            let input = pass_on(None::<std::io::Stdout>);
            save(data.as_deref(), &input);
            ExitCode::SUCCESS
        }
    }
}

fn data_dir() -> Option<PathBuf> {
    let root = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
    let root = PathBuf::from(root);
    root.is_absolute().then(|| root.join("DeskKit"))
}

/// 讀完標準輸入並往後傳；回傳開頭的一段（超過解析上限時為空的）。
///
/// 後面的程式不讀輸入就結束時停止傳送，但仍讀完。
fn pass_on(mut to: Option<impl Write>) -> Vec<u8> {
    let mut input = std::io::stdin().lock();
    let mut kept = Vec::new();
    let mut too_long = false;
    let mut buffer = vec![0_u8; 32 * 1024];
    loop {
        let read = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let part = buffer.get(..read).unwrap_or_default();
        if let Some(out) = &mut to {
            if out.write_all(part).and_then(|()| out.flush()).is_err() {
                to = None;
            }
        }
        too_long |= kept.len() + part.len() > record::MAX_INPUT;
        if !too_long {
            kept.extend_from_slice(part);
        } else if to.is_none() {
            break;
        }
    }
    if too_long { Vec::new() } else { kept }
}

fn save(data: Option<&Path>, input: &[u8]) {
    if let Some(data) = data.filter(|_| !input.is_empty()) {
        record::update(&folder(data), input, now_unix());
    }
}

/// 以同一個 `PowerShell` 執行原本的指令。
fn then(data: Option<&Path>, home: Option<OsString>) -> ExitCode {
    let original = data
        .and_then(|data| link::state(&folder(data)))
        .and_then(|state| state.original_command);
    let (Some(original), Some(home)) = (original, home) else {
        return ExitCode::SUCCESS;
    };
    let home = PathBuf::from(home);
    let modern = home.join("pwsh.exe");
    let exe = if modern.is_file() {
        modern
    } else {
        home.join("powershell.exe")
    };
    let child = Command::new(exe)
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .raw_arg(quoted(&original))
        .stdin(Stdio::piped())
        .spawn();
    let Ok(mut child) = child else {
        return ExitCode::FAILURE;
    };
    let input = pass_on(child.stdin.take());
    save(data, &input);
    match child.wait().ok().and_then(|status| status.code()) {
        // Windows 的結束代碼是 32 位元，`ExitCode` 只放得下 8 位元
        Some(code) => std::process::exit(code),
        None => ExitCode::FAILURE,
    }
}

/// 一個 Windows 命令列參數，永遠加引號（`CommandLineToArgvW` 的規則）。
fn quoted(text: &str) -> String {
    let mut out = String::from('"');
    let mut slashes = 0;
    for c in text.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        let count = if c == '"' { slashes * 2 + 1 } else { slashes };
        out.extend(std::iter::repeat_n('\\', count));
        slashes = 0;
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

fn restore(data: Option<PathBuf>) -> ExitCode {
    let Some(data) = data else {
        return ExitCode::from(4);
    };
    match link::undo(&folder(&data), settings_path().as_deref()) {
        Ok(Undone::Nothing | Undone::Restored) => ExitCode::SUCCESS,
        Ok(Undone::LeftAlone) => ExitCode::from(3),
        Err(_) => ExitCode::from(4),
    }
}

fn settings_path() -> Option<PathBuf> {
    deskkit_claude_status::settings_path(|name| std::env::var_os(name))
}

#[cfg(test)]
mod tests {
    use super::quoted;

    #[test]
    fn arguments_are_quoted_the_windows_way() {
        for (text, expected) in [
            ("a b", r#""a b""#),
            (r#"echo "x""#, r#""echo \"x\"""#),
            (r"C:\a\", r#""C:\a\\""#),
            (r#"a\"b"#, r#""a\\\"b""#),
        ] {
            assert_eq!(quoted(text), expected);
        }
    }
}
