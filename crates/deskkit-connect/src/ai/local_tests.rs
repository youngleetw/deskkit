use std::cell::RefCell;

use super::*;
use crate::ai_login::{has_credential, save_credential};

const AGY: &str = include_str!("fixtures/agy_usage.json");
const CLAUDE: &str = include_str!("fixtures/claude_usage.jsonl");

/// 一次執行：參數與回覆。交談時每一則送出的訊息也是一次，參數是方法名稱。
type Reply = Result<(bool, &'static str), RunFault>;
type Turn = (&'static str, Reply);

/// 依序以固定的結果代替官方程式。
pub(super) struct Script(RefCell<Vec<Turn>>);

impl Script {
    fn answer(&self, asked: &str) -> Reply {
        let mut left = self.0.borrow_mut();
        assert!(!left.is_empty(), "不該再執行 {asked}");
        let (expected, reply) = left.remove(0);
        assert!(asked.starts_with(expected), "{asked} / {expected}");
        reply
    }
}

impl Runner for Script {
    fn run(&self, args: &[&str], limit: Duration) -> Result<Finished, RunFault> {
        assert!(limit <= TIME_LIMIT);
        self.answer(&args.join(" "))
            .map(|(success, text)| Finished {
                success,
                code: Some(i32::from(!success)),
                stdout: text.as_bytes().to_vec(),
            })
    }

    fn converse(
        &self,
        args: &[&str],
        limit: Duration,
        talk: &mut dyn FnMut(&mut dyn Chat) -> Result<(), RunFault>,
    ) -> Result<(), RunFault> {
        assert!(limit <= TIME_LIMIT);
        self.answer(&args.join(" "))?;
        talk(&mut Lines {
            script: self,
            waiting: Vec::new(),
        })
    }

    fn usage_screen(&self, _: &Program) -> Result<UsageSnapshot, Trouble> {
        let (ok, _) = self.answer("[screen]").map_err(trouble_of)?;
        let quota =
            super::super::super::Quota::plain(super::super::super::Window::Unknown, 5, None);
        ok.then(|| UsageSnapshot::new(None, vec![quota]))
            .flatten()
            .ok_or(Trouble::NoLimits)
    }
}

/// 一行一則的回覆：送出要求時由腳本決定回答；第一則之前先夾帶通知與對方的要求。
struct Lines<'a> {
    script: &'a Script,
    waiting: Vec<Option<String>>,
}

impl Chat for Lines<'_> {
    fn send(&mut self, line: &str) -> Result<(), RunFault> {
        let sent: serde_json::Value = serde_json::from_str(line).expect("json");
        let method = sent["method"].as_str().expect("method").to_string();
        let Some(id) = sent["id"].as_u64() else {
            assert_eq!(method, "initialized");
            return Ok(());
        };
        let (answered, text) = self.script.answer(&method)?;
        self.waiting = vec![
            Some(r#"{"method":"account/updated","params":{"id":"SECRET"}}"#.to_string()),
            Some("not json".to_string()),
            Some(format!(
                r#"{{"id":{id},"method":"item/approve","params":{{}}}}"#
            )),
            answered.then(|| format!(r#"{{"id":{id},{text}}}"#)),
        ];
        Ok(())
    }

    fn next(&mut self) -> Result<Option<String>, RunFault> {
        Ok(self.waiting.remove(0))
    }
}

/// 結果與沒有用到的回覆數。
fn play(service: &str, exe: &Path, turns: &[Turn]) -> (Result<UsageSnapshot, Trouble>, usize) {
    let script = Script(RefCell::new(turns.to_vec()));
    let _turn = super::super::diagnostics::tests::TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let result = read(program(service).expect("program"), exe, &script);
    let unused = script.0.borrow().len();
    (result, unused)
}

/// 每次都是新的檔案：版本會重新檢查。
fn fake_exe(name: &str) -> PathBuf {
    let exe = std::env::temp_dir().join(format!("deskkit-{name}-{}.exe", std::process::id()));
    std::fs::write(&exe, "MZ").expect("exe");
    exe
}

#[test]
fn sign_in_is_checked_before_asking_for_usage() {
    let exe = fake_exe("local");
    let old: Turn = ("--version", Ok((true, "1.5.27\r\n")));
    let new: Turn = ("--version", Ok((true, "1.6.4\n")));
    let fault = |turns: &[Turn]| {
        let (result, unused) = play("gemini", &exe, turns);
        (result.err(), unused)
    };
    // 太舊或看不懂版本：不再執行別的指令
    assert_eq!(fault(&[old]), (Some(Trouble::TooOld), 0));
    std::fs::write(&exe, "MZ odd").expect("exe");
    let odd: Turn = ("--version", Ok((true, "agy dev")));
    assert_eq!(fault(&[odd]), (Some(Trouble::Unreadable), 0));
    // 沒登入：不問用量，也不會打開瀏覽器
    let out: Turn = ("login --status", Ok((false, "")));
    assert_eq!(fault(&[new, out]), (Some(Trouble::SignedOut), 0));
    // 同一個檔案的版本只問一次
    let signed: Turn = ("login --status", Ok((true, "SECRET")));
    let turns = [signed, ("usage --json", Ok((true, AGY)))];
    let (result, unused) = play("gemini", &exe, &turns);
    assert_eq!((result.map(|s| s.quotas.len()), unused), (Ok(3), 0));
    for (reply, trouble) in [
        (Err(RunFault::TimedOut), Trouble::Slow),
        (Err(RunFault::TooMuchOutput), Trouble::Unreadable),
        (Err(RunFault::CannotStart), Trouble::Failed),
        (Err(RunFault::Stopped), Trouble::Stopped),
        (Ok((true, "?")), Trouble::Unreadable),
        (Ok((false, "?")), Trouble::Failed),
    ] {
        assert_eq!(fault(&[signed, ("usage", reply)]), (Some(trouble), 0));
    }
    // 檔案更新後重新檢查
    std::fs::write(&exe, "MZ newer").expect("exe");
    assert_eq!(fault(&[old]), (Some(Trouble::TooOld), 0));
    let _ = std::fs::remove_file(&exe);
}

#[test]
fn claude_code_is_asked_after_its_sign_in() {
    let exe = fake_exe("claude");
    // 太舊或看不懂版本：不執行別的指令，它可能會被當成要送給模型的問題
    let odd: Turn = ("--version", Ok((true, "dev")));
    let result = play("claude", &exe, &[odd]);
    assert_eq!(result, (Err(Trouble::Unreadable), 0));
    let old: Turn = ("--version", Ok((true, "2.1.40 (Claude Code)")));
    let result = play("claude", &exe, &[old]);
    assert_eq!(result, (Err(Trouble::TooOld), 0));
    std::fs::write(&exe, "MZ newer").expect("exe");
    let version: Turn = ("--version", Ok((true, "2.1.358 (Claude Code)")));
    let signed: Turn = ("auth status", Ok((true, "SECRET")));
    let ask = "-p /usage --output-format stream-json";
    let turns = [version, signed, (ask, Ok((true, CLAUDE)))];
    let (result, unused) = play("claude", &exe, &turns);
    assert_eq!((result.map(|s| s.quotas.len()), unused), (Ok(2), 0));
    let out: Turn = ("auth status", Ok((false, "")));
    let result = play("claude", &exe, &[out]);
    assert_eq!(result, (Err(Trouble::SignedOut), 0));
    // 有登入，但輸出裡沒有數字：改讀用量畫面
    let plan = r#"{"type":"result","result":"You are currently using your subscription to power your Claude Code usage"}"#;
    let screen: Turn = ("[screen]", Ok((true, "")));
    let turns = [signed, (ask, Ok((true, plan))), screen];
    let (result, unused) = play("claude", &exe, &turns);
    assert_eq!((result.map(|s| s.quotas.len()), unused), (Ok(1), 0));
    // 記得這個檔案只在畫面上顯示：不再先試指令，畫面也沒有時如實說明
    let empty: Turn = ("[screen]", Ok((false, "")));
    let result = play("claude", &exe, &[signed, empty]);
    assert_eq!(result, (Err(Trouble::NoLimits), 0));
    // 換了版本就重新試指令；只有花費、沒有額度的回覆也改讀畫面
    std::fs::write(&exe, "MZ newest").expect("exe");
    let cost = r#"{"type":"result","result":"Estimated cost: $0.0000\nUsage: 0 input, 0 output"}"#;
    let turns = [version, signed, (ask, Ok((true, cost))), screen];
    let (result, unused) = play("claude", &exe, &turns);
    assert_eq!((result.map(|s| s.quotas.len()), unused), (Ok(1), 0));
    let _ = std::fs::remove_file(&exe);
}

/// Codex：只問帳號與額度；通知與對方的要求都不理會，也不開始對話。
#[test]
fn codex_is_only_asked_for_the_account_and_limits() {
    const START: Turn = ("-s read-only -a never app-server", Ok((true, "")));
    const HELLO: Turn = (
        "initialize",
        Ok((true, r#""result":{"userAgent":"deskkit/0.55.0 (SECRET)"}"#)),
    );
    const PLAN: Turn = (
        "account/read",
        Ok((
            true,
            r#""result":{"account":{"type":"chatgpt","email":"SECRET","planType":"plus"},"requiresOpenaiAuth":true}"#,
        )),
    );
    let exe = fake_exe("codex");
    let version: Turn = ("--version", Ok((true, "codex-cli 0.55.0-alpha.1")));
    let limits =
        r#""result":{"rateLimits":{"primary":{"usedPercent":18,"windowDurationMins":300}}}"#;
    let limits: Turn = ("account/rateLimits/read", Ok((true, limits)));
    let (result, unused) = play("codex", &exe, &[version, START, HELLO, PLAN, limits]);
    assert_eq!((result.map(|s| s.quotas.len()), unused), (Ok(1), 0));
    let account = |text: &'static str| ("account/read", Ok((true, text)));
    let refused = |text: &'static str| ("account/rateLimits/read", Ok((true, text)));
    for (turns, trouble) in [
        (vec![("-s", Err(RunFault::TimedOut))], Trouble::Slow),
        // 舊版不認得 app-server：沒有回答就結束
        (
            vec![START, ("initialize", Ok((false, "")))],
            Trouble::TooOld,
        ),
        (
            vec![
                START,
                HELLO,
                account(r#""result":{"account":null,"requiresOpenaiAuth":true}"#),
            ],
            Trouble::SignedOut,
        ),
        (
            vec![
                START,
                HELLO,
                account(r#""result":{"account":{"type":"apiKey"}}"#),
            ],
            Trouble::NoPlan,
        ),
        (
            vec![
                START,
                HELLO,
                account(r#""result":{"account":null,"requiresOpenaiAuth":false}"#),
            ],
            Trouble::NoPlan,
        ),
        (
            vec![
                START,
                HELLO,
                PLAN,
                refused(
                    r#""error":{"code":-32600,"message":"SECRET","data":{"reason":"usageUnavailable"}}"#,
                ),
            ],
            Trouble::NoUsage,
        ),
        (
            vec![
                START,
                HELLO,
                PLAN,
                refused(r#""error":{"message":"HTTP 401"}"#),
            ],
            Trouble::SignedOut,
        ),
        (
            vec![
                START,
                HELLO,
                PLAN,
                ("account/rateLimits/read", Ok((false, ""))),
            ],
            Trouble::Failed,
        ),
    ] {
        assert_eq!(play("codex", &exe, &turns), (Err(trouble), 0));
    }
    let _ = std::fs::remove_file(&exe);
}

/// 真的啟動一個假的 app-server：訊息、回答與結束都經過標準輸入輸出。
#[test]
fn a_fake_app_server_is_read_through_its_pipes() {
    let _turn = local_program::TESTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let dir = std::env::temp_dir().join(format!("deskkit-codex-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    // `set /p` 會一次讀掉管線裡的好幾行，所以收到第一個要求後就把三個回答都寫出來
    let script = "@set /p a=\r\n@echo {\"id\":1,\"result\":{}}\r\n\
        @echo {\"id\":2,\"result\":{\"account\":{\"type\":\"chatgpt\"}}}\r\n\
        @echo {\"id\":3,\"result\":{\"rateLimits\":{\"primary\":{\"usedPercent\":7}}}}\r\n";
    std::fs::write(dir.join("fake.cmd"), script).expect("script");
    let root = std::env::var_os("SystemRoot").expect("windows");
    let cmd = Path::new(&root).join("System32\\cmd.exe");
    let mut report = None;
    let args = ["/d", "/c", r".\fake.cmd"];
    let limit = Duration::from_secs(20);
    local_program::converse(&cmd, &args, &dir, limit, Permit::now(), &mut |chat| {
        report = Some(codex_talk::ask("codex", chat)?);
        Ok(())
    })
    .expect("conversation");
    assert!(matches!(report, Some(Ok(Report::Usage(_)))));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn versions_are_three_numbers() {
    for (text, version) in [
        (" 1.5.28\r\n", Some([1, 5, 28])),
        ("codex-cli 0.55.0-alpha.1", Some([0, 55, 0])),
        ("2.1.358 (Claude Code)", Some([2, 1, 358])),
        ("\nagy 1.6.4\n9.9.9", Some([1, 6, 4])),
        ("", None),
        ("1.6", None),
        ("version unknown\n1.2.3", None),
    ] {
        assert_eq!(parse_version(text), version, "{text}");
    }
}

/// 背景每 15 分鐘最多一次，使用者要求時至少隔 60 秒。
#[test]
fn runs_are_spaced_out() {
    let last = Instant::now();
    let ask = |seconds, by_user| Ask {
        by_user,
        fresh: false,
        quiet: None,
        at: last + Duration::from_secs(seconds),
    };
    assert!(!too_soon(None, &ask(0, false)));
    for (seconds, by_user, wait) in [
        (59, true, true),
        (60, true, false),
        (61, false, true),
        (880, false, true),
        (900, false, false),
    ] {
        assert_eq!(too_soon(Some(last), &ask(seconds, by_user)), wait);
    }
}

#[test]
fn the_choice_is_kept_per_service_and_shown_texts_are_fixed() {
    let dir = std::env::temp_dir().join(format!("deskkit-local-choice-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    assert!(!enabled("gemini", &dir) && !has_credential("gemini", &dir));
    choose("gemini", true, &dir).expect("save");
    choose("openrouter", true, &dir).expect("ignored");
    assert!(enabled("gemini", &dir) && has_credential("gemini", &dir));
    assert!(!enabled("claude", &dir) && !enabled("codex", &dir));
    choose("gemini", false, &dir).expect("save");
    assert!(!enabled("gemini", &dir));
    std::fs::write(dir.join(CHOICE_FILE), "broken").expect("write");
    assert!(!enabled("gemini", &dir));
    // 省電模式中不執行，也不影響登入資料
    save_credential(&dir, "ai-gemini", &"x").expect("save");
    let ask = Ask {
        by_user: false,
        fresh: false,
        quiet: Some(Quiet::Game),
        at: Instant::now(),
    };
    let agy = program("gemini").unwrap();
    assert!(matches!(fetch(agy, &dir, &ask), FetchOutcome::Later));
    assert!(has_credential("gemini", &dir));
    for trouble in Trouble::SHOWN {
        let text = trouble.text(agy);
        assert_eq!(known_trouble("gemini", &text), Some(trouble));
        assert_eq!(known_trouble("claude", &text), None);
        assert!(!is_quiet_text(&text));
    }
    assert_eq!(known_trouble("gemini", "SECRET"), None);
    assert!(is_quiet_text(&Quiet::Game.text(agy)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 清除全部內容：選擇與工作資料夾都刪除；連結只移除本身，別的資料不碰。
#[test]
fn forgetting_removes_only_our_own_files() {
    let _turn = local_program::TESTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let dir = std::env::temp_dir().join(format!("deskkit-local-forget-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let outside = dir.join("outside");
    let data = dir.join("data");
    for sub in [&outside, &data.join(WORK_DIR)] {
        std::fs::create_dir_all(sub).expect("dir");
    }
    std::fs::write(outside.join("keep.txt"), "keep").expect("write");
    std::fs::write(data.join("other.json"), "keep").expect("write");
    std::fs::write(data.join(WORK_DIR).join("left.txt"), "x").expect("write");
    let link = |at: &Path| {
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .args([at, &outside])
            .output()
            .expect("cmd");
        assert!(made.status.success());
    };
    link(&data.join(WORK_DIR).join("inner"));
    choose("gemini", true, &data).expect("save");
    let exe = dir.join("agy.exe");
    std::fs::write(&exe, "MZ").expect("exe");
    assert_eq!(set_place(&exe, &data), Ok("gemini"));
    let (found, install) = locate(program("gemini").unwrap(), &data).expect("found");
    assert_eq!((found, install), (exe.clone(), Install::Chosen));
    // 介面只看背景尋找的結果，不自己查看磁碟
    search_now(&data);
    let shown = |data: &Path| last_found(program("gemini").unwrap(), data).map(|(p, _)| p);
    assert_eq!(shown(&data), Some(exe.clone()));
    assert_eq!(shown(&outside), None, "別的資料夾");
    std::fs::rename(&exe, dir.join("moved.exe")).expect("rename");
    assert_eq!(shown(&data), Some(exe.clone()));
    assert!(search_now(&data));
    assert_ne!(shown(&data), Some(exe.clone()));
    std::fs::rename(dir.join("moved.exe"), &exe).expect("rename");
    assert!(set_place(&outside.join("keep.txt"), &data).is_err());
    forget(&data).expect("forget");
    assert!(!enabled("gemini", &data) && !data.join(WORK_DIR).exists());
    assert!(!data.join(PLACES_FILE).exists() && exe.exists());
    // 工作資料夾本身是連結
    link(&data.join(WORK_DIR));
    forget(&data).expect("forget");
    assert!(std::fs::symlink_metadata(data.join(WORK_DIR)).is_err());
    forget(&data).expect("nothing left");
    assert!(outside.join("keep.txt").exists() && data.join("other.json").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// 對實際安裝的 `agy` 執行一次；只印出額度，不印出帳號。手動執行：
/// `cargo test -p deskkit-connect -- --ignored real_agy --nocapture`
#[test]
#[ignore = "會執行使用者安裝的 agy"]
fn real_agy_answers_the_parser() {
    let agy = program("gemini").unwrap();
    let dir = std::env::temp_dir().join(format!("deskkit-local-real-{}", std::process::id()));
    let (exe, install) = locate(agy, &dir).expect("installed");
    let started = Instant::now();
    let runner = RealRunner {
        exe: &exe,
        work_dir: &dir,
        permit: Permit::now(),
    };
    let snapshot = read(agy, &exe, &runner);
    println!("{install:?} {:?} {snapshot:?}", started.elapsed());
    assert!(snapshot.is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}
