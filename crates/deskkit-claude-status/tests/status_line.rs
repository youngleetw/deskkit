//! 以真正的小程式、Git Bash 與 `PowerShell` 執行寫進 `settings.json` 的指令。只使用暫存資料夾。
#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use deskkit_claude_status::command::Shell;
use deskkit_claude_status::link::{self, Status, Undone};
use deskkit_claude_status::settings_file::Refusal;
use deskkit_claude_status::{folder, now_unix, record};

/// 名稱含空白、單引號與中文的暫存資料夾。
struct Place(PathBuf);

impl Place {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir()
            .canonicalize()
            .map(|p| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\")))
            .unwrap()
            .join(format!(
                "dk status O'Neil 測試 {name} {}",
                std::process::id()
            ));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["claude", "local/DeskKit", "app"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::copy(
            env!("CARGO_BIN_EXE_deskkit-claude-status"),
            root.join("app/deskkit-claude-status.exe"),
        )
        .unwrap();
        Self(root)
    }

    fn helper(&self) -> PathBuf {
        self.0.join("app").join("deskkit-claude-status.exe")
    }

    fn settings(&self) -> PathBuf {
        self.0.join("claude").join("settings.json")
    }

    fn folder(&self) -> PathBuf {
        folder(&self.0.join("local").join("DeskKit"))
    }

    fn write(&self, text: &str) {
        std::fs::write(self.settings(), text).unwrap();
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.settings()).unwrap()
    }

    fn enable(&self, shell: Shell) -> Result<(), Refusal> {
        let plan = link::plan(&self.settings(), &self.folder(), &self.helper(), shell)?;
        link::apply(&plan, &self.folder())
    }

    fn written_command(&self) -> String {
        let value: serde_json::Value = serde_json::from_str(&self.text()).unwrap();
        value["statusLine"]["command"].as_str().unwrap().to_string()
    }

    fn run(&self, shell: Shell, command: &str, input: &[u8]) -> Option<Output> {
        let mut program = match shell {
            Shell::Bash => {
                let bash = Path::new(r"C:\Program Files\Git\bin\bash.exe");
                if !bash.is_file() {
                    eprintln!("沒有 Git Bash，略過");
                    return None;
                }
                let mut program = Command::new(bash);
                program.args(["-c", command]);
                program
            }
            Shell::PowerShell => {
                let mut program = Command::new("powershell.exe");
                program.args(["-NoProfile", "-NonInteractive", "-Command", command]);
                program
            }
        };
        let mut child = program
            .env("LOCALAPPDATA", self.0.join("local"))
            .env("CLAUDE_CONFIG_DIR", self.0.join("claude"))
            .env("HOME", &self.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // 一邊送輸入一邊讀輸出；原本的指令也可能不讀輸入就結束
        let mut stdin = child.stdin.take().unwrap();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let _ = stdin.write_all(input);
            });
            Some(child.wait_with_output().unwrap())
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn input(used: f64) -> Vec<u8> {
    let now = now_unix();
    format!(
        "{{\"cwd\":\"C:\\\\王\",\"model\":{{\"display_name\":\"測試 é\"}},\"rate_limits\":{{\
         \"five_hour\":{{\"used_percentage\":{used},\"resets_at\":{}}},\
         \"seven_day\":{{\"used_percentage\":41.2,\"resets_at\":{}}}}}}}\n",
        now + 3600,
        now + 90_000
    )
    .into_bytes()
}

fn captured(place: &Place) -> Option<f64> {
    record::read(&place.folder())?
        .usage
        .five_hour
        .map(|l| l.used)
}

#[test]
fn without_a_status_line_the_helper_prints_nothing_and_records_the_limits() {
    for shell in [Shell::Bash, Shell::PowerShell] {
        let place = Place::new(&format!("none-{shell:?}"));
        place.write("{\n  \"theme\": \"dark\"\n}\n");
        place.enable(shell).unwrap();
        let Some(out) = place.run(shell, &place.written_command(), &input(23.5)) else {
            continue;
        };
        assert_eq!(out.status.code(), Some(0));
        assert_eq!((out.stdout.len(), out.stderr.len()), (0, 0));
        assert_eq!(captured(&place), Some(23.5));
        let saved = std::fs::read_to_string(record::path(&place.folder())).unwrap();
        assert!(!saved.contains("cwd") && !saved.contains('王'), "{saved}");
        assert_eq!(link::undo(&place.folder(), None), Ok(Undone::Restored));
        assert_eq!(place.text(), "{\n  \"theme\": \"dark\"\n}\n");
        // 關閉之後不再記錄
        let helper = place.helper();
        assert!(!record::path(&place.folder()).exists());
        let command = format!(
            "'{}'",
            helper
                .to_string_lossy()
                .replace('\\', "/")
                .replace('\'', r"'\''")
        );
        if shell == Shell::Bash {
            place.run(shell, &command, &input(50.0));
            assert!(!record::path(&place.folder()).exists());
        }
    }
}

/// 兩種 shell 各自的狀態列指令：回傳輸入的位元組、固定的中文與引號，並以 7 結束。
const BASH_ORIGINAL: &str =
    "cat; printf '%s' \"王 \\\"引號\\\" \\$HOME '單'\"; echo \"$BASH_VERSION\" # 結尾的註解";

#[test]
fn an_existing_status_line_looks_exactly_the_same_in_git_bash() {
    let place = Place::new("bash");
    for original in [
        BASH_ORIGINAL,
        "cat; exit 7",
        "printf 沒有讀輸入",
        "read -r line; echo \"${#line}\"; echo 錯誤 >&2; false",
    ] {
        let status_line = serde_json::json!({
            "type": "command", "command": original, "padding": 2, "refreshInterval": 5, "future": [1]
        });
        let before = serde_json::json!({"a": 1, "statusLine": status_line, "z": 2}).to_string();
        place.write(&before);
        place.enable(Shell::Bash).unwrap();
        let value: serde_json::Value = serde_json::from_str(&place.text()).unwrap();
        assert_eq!(value["statusLine"]["padding"], 2);
        assert_eq!(value["statusLine"]["refreshInterval"], 5);
        assert_eq!(value["statusLine"]["future"][0], 1);
        // 超過解析上限的輸入也要原封不動
        for data in [input(30.0), vec![b'x'; 700_000]] {
            let Some(plain) = place.run(Shell::Bash, original, &data) else {
                return;
            };
            let ours = place
                .run(Shell::Bash, &place.written_command(), &data)
                .unwrap();
            assert_eq!(plain.stdout, ours.stdout, "{original}");
            assert_eq!(plain.stderr, ours.stderr, "{original}");
            assert_eq!(plain.status.code(), ours.status.code(), "{original}");
        }
        assert_eq!(captured(&place), Some(30.0), "{original}");
        // 小程式不見了：原本的狀態列照樣顯示
        std::fs::rename(place.helper(), place.0.join("app/moved.exe")).unwrap();
        // 內容有目前的時間：兩次要用同一份
        let data = input(1.0);
        let plain = place.run(Shell::Bash, original, &data).unwrap();
        let ours = place
            .run(Shell::Bash, &place.written_command(), &data)
            .unwrap();
        assert_eq!(plain.stdout, ours.stdout, "{original}");
        assert_eq!(plain.status.code(), ours.status.code(), "{original}");
        std::fs::rename(place.0.join("app/moved.exe"), place.helper()).unwrap();
        assert_eq!(link::undo(&place.folder(), None), Ok(Undone::Restored));
        assert_eq!(place.text(), before);
    }
}

#[test]
fn an_existing_status_line_looks_exactly_the_same_in_powershell() {
    let place = Place::new("powershell");
    for original in [
        "$d = [Console]::In.ReadToEnd() | ConvertFrom-Json; Write-Host \"[$($d.rate_limits.five_hour.used_percentage)] 'q' 王\"; exit 7",
        "Write-Output \"a\\b\"; Write-Output '單''引號' # 註解",
        "findstr /n rate",
    ] {
        place.write(
            &serde_json::json!({"statusLine": {"type": "command", "command": original}})
                .to_string(),
        );
        place.enable(Shell::PowerShell).unwrap();
        let data = input(31.0);
        let plain = place.run(Shell::PowerShell, original, &data).unwrap();
        let ours = place
            .run(Shell::PowerShell, &place.written_command(), &data)
            .unwrap();
        let shown = |o: &Output| String::from_utf8_lossy(&o.stdout).to_string();
        assert_eq!(
            plain.stdout,
            ours.stdout,
            "{} / {}",
            shown(&plain),
            shown(&ours)
        );
        assert!(!plain.stdout.is_empty(), "{original}");
        assert_eq!(plain.status.code(), ours.status.code(), "{original}");
        assert_eq!(captured(&place), Some(31.0));
        std::fs::rename(place.helper(), place.0.join("app/moved.exe")).unwrap();
        let ours = place
            .run(Shell::PowerShell, &place.written_command(), &data)
            .unwrap();
        assert_eq!(plain.stdout, ours.stdout, "{original}");
        std::fs::rename(place.0.join("app/moved.exe"), place.helper()).unwrap();
        link::undo(&place.folder(), None).unwrap();
    }
}

#[test]
fn a_status_line_changed_by_someone_else_is_left_alone() {
    let place = Place::new("changed");
    place.write("{}");
    place.enable(Shell::Bash).unwrap();
    assert_eq!(link::status(&place.folder()), Status::On);
    // 只是重新排版不算改過
    let value: serde_json::Value = serde_json::from_str(&place.text()).unwrap();
    place.write(&serde_json::to_string(&value).unwrap());
    assert_eq!(link::status(&place.folder()), Status::On);
    let theirs = r#"{"statusLine":{"type":"command","command":"theirs"}}"#;
    place.write(theirs);
    assert_eq!(link::status(&place.folder()), Status::Changed);
    let run = Command::new(place.helper())
        .arg("--restore")
        .arg(place.folder().parent().unwrap())
        .env("CLAUDE_CONFIG_DIR", place.0.join("claude"))
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(3));
    assert_eq!(place.text(), theirs);
    assert_eq!(link::status(&place.folder()), Status::Off);
}

#[test]
fn the_uninstaller_restores_even_when_the_state_file_is_gone() {
    let place = Place::new("lost");
    let before = r#"{"statusLine":{"type":"command","command":"echo 王","padding":1}}"#;
    place.write(before);
    place.enable(Shell::Bash).unwrap();
    std::fs::remove_dir_all(place.folder()).unwrap();
    // 再次開啟時不會多包一層
    let again = link::plan(
        &place.settings(),
        &place.folder(),
        &place.helper(),
        Shell::Bash,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(again.before.as_deref(), Some("echo 王"));
    let run = Command::new(place.helper())
        .arg("--restore")
        .env("LOCALAPPDATA", place.0.join("local"))
        .env("CLAUDE_CONFIG_DIR", place.0.join("claude"))
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(0));
    assert_eq!(place.text(), before);
}

#[test]
fn files_that_cannot_be_changed_safely_are_refused_and_untouched() {
    let place = Place::new("refused");
    let try_plan = || {
        link::plan(
            &place.settings(),
            &place.folder(),
            &place.helper(),
            Shell::Bash,
        )
        .err()
    };
    for (text, expected) in [
        ("{ // 註解\n}", Refusal::Invalid),
        (r#"{"disableAllHooks":true}"#, Refusal::Disabled),
        (r#"{"statusLine":"x"}"#, Refusal::Unknown),
        (
            r#"{"statusLine":{"type":"other","command":"x"}}"#,
            Refusal::Unknown,
        ),
    ] {
        place.write(text);
        assert_eq!(try_plan(), Some(expected));
        assert_eq!(place.text(), text);
    }
    place.write("{}");
    let mut permissions = std::fs::metadata(place.settings()).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(place.settings(), permissions.clone()).unwrap();
    assert_eq!(try_plan(), Some(Refusal::ReadOnly));
    #[allow(clippy::permissions_set_readonly_false)] // 只有 Windows
    permissions.set_readonly(false);
    std::fs::set_permissions(place.settings(), permissions).unwrap();
    // 預覽之後被改過
    let plan = link::plan(
        &place.settings(),
        &place.folder(),
        &place.helper(),
        Shell::Bash,
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    place.write("{ }");
    assert_eq!(
        link::apply(&plan, &place.folder()),
        Err(Refusal::ChangedSince)
    );
    assert_eq!(place.text(), "{ }");
    assert_eq!(link::status(&place.folder()), Status::Off);
    // 資料夾是接合點（建立它不需要系統管理員）
    let junction = place.0.join("junction");
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&junction)
        .arg(place.0.join("claude"))
        .output()
        .unwrap();
    assert!(made.status.success());
    let linked = link::plan(
        &junction.join("settings.json"),
        &place.folder(),
        &place.helper(),
        Shell::Bash,
    );
    assert_eq!(linked.err(), Some(Refusal::Linked));
    std::fs::remove_dir(&junction).unwrap();
}

#[test]
fn a_file_we_created_is_removed_again_and_backups_are_few() {
    let place = Place::new("created");
    place.enable(Shell::Bash).unwrap();
    assert!(place.settings().is_file());
    assert_eq!(link::undo(&place.folder(), None), Ok(Undone::Restored));
    assert!(!place.settings().exists());
    place.write("{\"secret\": 1}");
    for _ in 0..4 {
        place.enable(Shell::Bash).unwrap();
        assert_eq!(link::undo(&place.folder(), None), Ok(Undone::Restored));
    }
    let backups: Vec<_> = std::fs::read_dir(place.folder().join("backups"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(backups.len(), 4);
    let leftovers = std::fs::read_dir(place.0.join("claude")).unwrap().count();
    assert_eq!(leftovers, 1, "只剩 settings.json");
}

#[test]
fn many_sessions_at_once_leave_one_complete_record() {
    let place = Place::new("many");
    place.write("{}");
    place.enable(Shell::Bash).unwrap();
    let runs: Vec<_> = (0..12)
        .map(|n| {
            let mut child = Command::new(place.helper())
                .env("LOCALAPPDATA", place.0.join("local"))
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(&input(f64::from(n)))
                .unwrap();
            child
        })
        .collect();
    for mut run in runs {
        assert!(run.wait().unwrap().success());
    }
    assert!(captured(&place).is_some());
    assert!(!place.folder().join("usage.json.tmp").exists());
}
