//! 用真正的看不見的主控台執行一個假的 Claude Code：就是這個測試程式自己，只跑 [`fake_program`]。

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{PoisonError, mpsc};

use super::super::super::{FIVE_HOURS, ONE_WEEK, Window};
use super::*;
use crate::local_program::{self, Launch, Permit};
use crate::pseudo_console;

const RULE: usize = 158;
const COST: &str =
    "  Session\r\n  Estimated cost:         $0.0000\r\n  Total code changes:     0 lines added\r\n";
const TABS: &str = "  Settings  Status   Config   Usage   Stats\r\n\r\n";
/// 使用者截圖上的文字。
const LIMITS: &str = "  Current session \u{b7} 2x\r\n  \u{2588}\u{2588}\u{258c}\u{2591}\u{2591}\u{2591}\u{2591}\u{2591} 5% used\r\n  Resets 6:20am (Asia/Taipei) \u{b7} 4h 38m of 5h\r\n\r\n  Current week (all models) \u{b7} 2x\r\n  \u{2588}\u{2588}\u{2588}\u{2591}\u{2591}\u{2591} 24% used\r\n  Resets Dec 31, 1pm (Asia/Taipei) \u{b7} day 3 of 7\r\n\r\n  Current week (Opus)\r\n  \u{2588} 77% used\r\n\r\n  Up to 2x usage until Jan 3, 4pm PT \u{b7} Terms apply: https://example.com/2x\r\n  Other limits and usage credits aren't shown for this sign-in.\r\n\r\n  What's contributing to your usage?\r\n  Scanning local sessions\u{2026}\r\n  91% used by subagents\r\n";

/// 台北 2026-12-29 05:58。
fn clock() -> Clock {
    Clock {
        now: super::super::super::days_from_civil(2026, 12, 29) * 86_400 - 2 * 3600 - 120,
        offset_at: |_| Some(480),
    }
}

fn quick() -> Pace {
    Pace {
        settle: Duration::from_millis(150),
        unknown: Duration::from_secs(6),
        again: Duration::from_secs(2),
        both: Duration::from_millis(400),
        fewer: Duration::from_millis(2500),
    }
}

/// 假程式的畫面與鍵盤。
struct Fake {
    keys: mpsc::Receiver<u8>,
    log: std::fs::File,
}

/// 名稱以此結尾的情境：像從圖形介面啟動時一樣，選取標記是 `>`。
const PLAIN: &str = "-plain";

fn draw(text: &str) {
    let scene = std::env::var("DESKKIT_FAKE_SCENE").unwrap_or_default();
    let mark = if scene.ends_with(PLAIN) {
        ">"
    } else {
        "\u{276f}"
    };
    let text = text.replace('\u{276f}', mark);
    print!("\u{1b}[2J\u{1b}[H{text}");
    std::io::stdout().flush().expect("flush");
}

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// 歡迎文字與輸入列，選單在輸入列下面。
fn prompt_line(plan: &str, typed: &str, menu: &str) {
    let rule = "\u{2500}".repeat(RULE);
    let text = format!(
        " \u{2590}\u{259b}\u{2588}\u{2588}\u{2588}\u{259c}\u{258c} Claude Code v2.1.358\r\n Opus \u{b7} {plan}\r\n\r\n{rule}\r\n\u{276f}\u{a0}{typed}\r\n{rule}\r\n{menu}"
    );
    draw(&text);
}

impl Fake {
    fn key(&mut self) -> u8 {
        let key = self.keys.recv().expect("key");
        self.log.write_all(&[key]).expect("log");
        self.log.flush().expect("log");
        if key == 3 {
            std::process::exit(0);
        }
        key
    }

    /// 等使用者輸入一個指令並按 Enter。
    fn command(&mut self, plan: &str, change: fn(&str) -> String) -> String {
        let mut typed = String::new();
        prompt_line(plan, "", "  \u{23f5}\u{23f5} auto mode on");
        loop {
            match self.key() {
                b'\r' => return typed,
                key => typed.push(char::from(key)),
            }
            let menu = "  \u{276f} /usage          Show session cost, plan usage\r\n    /usage-credits  Configure usage credits";
            prompt_line(plan, &change(&typed), menu);
        }
    }
}

/// 不是測試：被 [`visit`] 在看不見的主控台裡當成 Claude Code 執行。
#[test]
#[ignore = "由其他測試在看不見的主控台裡執行"]
fn fake_program() {
    let Ok(scene) = std::env::var("DESKKIT_FAKE_SCENE") else {
        return;
    };
    pseudo_console::read_keys_at_once();
    let (tx, keys) = mpsc::channel();
    std::thread::spawn(move || {
        for key in std::io::stdin().lock().bytes().map_while(Result::ok) {
            if tx.send(key).is_err() {
                return;
            }
        }
    });
    let log = std::env::var("DESKKIT_FAKE_LOG").expect("log");
    let mut fake = Fake {
        keys,
        log: std::fs::File::create(log).expect("log"),
    };
    let same: fn(&str) -> String = str::to_string;
    let folder = std::env::current_dir().expect("folder");
    let folder = folder.display().to_string();
    let scene = scene.trim_end_matches(PLAIN);
    match scene {
        "limits" | "trust" => {
            draw("");
            pause(600);
            if scene == "trust" {
                trust(&mut fake, &folder);
            }
            assert_eq!(fake.command("Claude Max", same), "/usage");
            draw(&format!("{TABS}  Loading usage data\u{2026}"));
            pause(900);
            // 先出現舊的數字，再只改寫數字那一格
            draw(&format!("{TABS}{}", LIMITS.replace("24%", "23%")));
            pause(150);
            print!("\u{1b}[8;9H\u{1b}[1P\u{1b}[8;9H");
            draw(&format!("{TABS}{LIMITS}"));
            print!("\u{1b}[?25l\u{1b}[1;1H\u{1b}[2K{}", TABS.trim_end());
            std::io::stdout().flush().expect("flush");
            while fake.key() != 0x1b {}
            assert_eq!(fake.command("Claude Max", same), "");
        }
        "repository" | "two-marks" | "stuck" => odd_trust(scene, &folder),
        "other-folder" => trust(&mut fake, r"C:\Users\someone\project"),
        "login" => {
            draw(" Select login method:\r\n\r\n \u{276f} 1. Claude account\r\n   2. API");
        }
        "theme" => {
            draw(" Let's get started.\r\n Choose the text style\r\n \u{276f} Auto\r\n   Dark");
        }
        "terms" => {
            draw(" We've updated our Consumer Terms\r\n \u{276f} Accept\r\n   Not now");
        }
        "unknown" => {
            draw(" Something new \u{2014} 42% used\r\n \u{276f} Go");
        }
        "hang" => {
            draw("");
            // 連 Ctrl+C 也不理會
            pause(60_000);
        }
        "crash" => {
            prompt_line("Claude Max", "", "");
            pause(100);
            std::process::exit(3);
        }
        "flood" => loop {
            print!("{}", "flood ".repeat(4000));
        },
        "changed-text" => {
            fake.command("Claude Max", |typed| format!("C:/Git{typed}"));
        }
        "wrong-menu" => {
            let mut typed = String::new();
            loop {
                let menu = "    /usage          Show\r\n  \u{276f} /usage-credits  Configure";
                prompt_line("Claude Max", &typed, menu);
                typed.push(char::from(fake.key()));
            }
        }
        "costs-only" | "costs-only-plan" => {
            let plan = if scene == "costs-only" {
                "API Usage Billing"
            } else {
                "Claude Max"
            };
            fake.command(plan, same);
            draw(&format!("{TABS}{COST}"));
        }
        "failed" => {
            fake.command("Claude Max", same);
            draw(&format!(
                "{TABS}  Failed to load usage data: rate_limit_error\r\n{COST}"
            ));
        }
        _ => {}
    }
    loop {
        fake.key();
    }
}

/// 不能回答的信任問題；按鍵沒有作用。
fn odd_trust(scene: &str, folder: &str) {
    let above = Path::new(folder).parent().expect("parent");
    let above = above.display().to_string().replace('\\', "/");
    let (what, path, yes_mark) = match scene {
        "repository" => ("repository", above.as_str(), " "),
        "two-marks" => ("folder", folder, ">"),
        _ => ("folder", folder, " "),
    };
    draw(&format!(
        " Trust this {what}?\r\n {path}\r\n\r\n > No, exit\r\n {yes_mark} Yes, I trust this {what}"
    ));
}

/// 信任問題：一開始停在「否」。
fn trust(fake: &mut Fake, folder: &str) {
    let rule = "\u{2500}".repeat(RULE);
    let mut yes = false;
    loop {
        let (no_mark, yes_mark) = if yes {
            (" ", "\u{276f}")
        } else {
            ("\u{276f}", " ")
        };
        draw(&format!(
            "{rule}\r\n Trust this folder?\r\n\r\n {folder}\r\n\r\n Files here can run code without asking.\r\n\r\n {no_mark} No, exit\r\n {yes_mark} Yes, I trust this folder\r\n\r\n enter to confirm \u{b7} esc to cancel"
        ));
        match fake.key() {
            b'\r' if yes => return,
            b'\r' => std::process::exit(1),
            b'B' => yes = true,
            b'A' => yes = false,
            _ => {}
        }
    }
}

/// 結果與程式收到的按鍵（不含最後離開用的 Ctrl+C）。
fn visit(scene: &str, limit: Duration) -> (Step<UsageSnapshot>, String) {
    let (result, keys, _) = visit_and_report(scene, limit);
    (result, keys)
}

/// 另外回傳診斷資料。
fn visit_and_report(scene: &str, limit: Duration) -> (Step<UsageSnapshot>, String, String) {
    // 診斷資料是全部測試共用的：從開始到讀出來都不讓別的測試寫
    let _mine = diagnostics::tests::TESTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    diagnostics::program_started("claude", None);
    let _turn = local_program::TESTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let temp = std::fs::canonicalize(std::env::temp_dir()).expect("temp");
    let temp = temp.to_str().expect("text");
    let temp = PathBuf::from(temp.strip_prefix(r"\\?\").unwrap_or(temp));
    let dir = temp.join(format!("deskkit-screen-{scene}-{}", std::process::id()));
    let log = temp.join(format!(
        "deskkit-screen-{scene}-{}.keys",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let folder = own_folder(&dir).expect("our folder");
    let exe = std::env::current_exe().expect("exe");
    let name = concat!(module_path!(), "::fake_program");
    let name = name.split_once("::").expect("crate").1;
    let environment = [
        ("DESKKIT_FAKE_SCENE", scene),
        ("DESKKIT_FAKE_LOG", log.to_str().expect("log")),
    ];
    let mut result = Ok(Err(Trouble::Failed));
    // 拿到鎖之後才計時：不把等其他測試的時間算進去
    let started = Instant::now();
    let ran = local_program::on_screen(
        &Launch {
            exe: &exe,
            args: &["--exact", name, "--ignored", "--nocapture"],
            environment: &environment,
            work_dir: &dir,
        },
        limit,
        Permit::now(),
        &mut |terminal| {
            result = Ok(read("claude", terminal, Ok(&folder), quick(), &clock())?);
            Ok(())
        },
    );
    assert!(
        started.elapsed() < limit + Duration::from_secs(20),
        "{scene}"
    );
    // 執行中的程式的工作資料夾刪不掉：刪得掉就代表它已經結束。電腦忙碌時系統會晚一點才放開
    let ended = Instant::now();
    while let Err(error) = std::fs::remove_dir(&dir) {
        assert!(
            ended.elapsed() < Duration::from_secs(10),
            "the program has not ended: {error}"
        );
        pause(50);
    }
    let keys = std::fs::read_to_string(&log).unwrap_or_default();
    let _ = std::fs::remove_file(&log);
    let report = diagnostics::report(&dir);
    (ran.and(result), keys.replace('\u{3}', ""), report)
}

const ENOUGH: Duration = Duration::from_secs(40);

fn trouble(scene: &str) -> (Option<Trouble>, String) {
    let (result, keys) = visit(scene, ENOUGH);
    (result.expect(scene).err(), keys)
}

#[test]
fn limits_are_read_once_they_settle() {
    for (scene, keys) in [
        ("limits", "/usage\r\u{1b}"),
        // 選項先移到「是」才按 Enter
        ("trust", "\u{1b}[B\r/usage\r\u{1b}"),
        ("trust-plain", "\u{1b}[B\r/usage\r\u{1b}"),
    ] {
        let (result, pressed) = visit(scene, ENOUGH);
        let usage = result.expect(scene).expect(scene);
        // 電腦忙碌時畫面更新得慢，方向鍵可能多按一次；Enter 仍然只在停在「是」時按一次
        let mut pressed = pressed;
        while pressed.contains("\u{1b}[B\u{1b}[B") {
            pressed = pressed.replace("\u{1b}[B\u{1b}[B", "\u{1b}[B");
        }
        assert_eq!(pressed, keys, "{scene}");
        let quotas: Vec<_> = usage.quotas.iter().map(|q| (q.window, q.used)).collect();
        assert_eq!(
            quotas,
            [
                (Window::Seconds(FIVE_HOURS), 5),
                (Window::Seconds(ONE_WEEK), 24)
            ]
        );
        let now = u64::try_from(clock().now).expect("now");
        let resets: Vec<_> = usage.quotas.iter().map(|q| q.reset).collect();
        // 22 分鐘後，以及兩天又 7 小時 2 分鐘後
        assert_eq!(
            resets,
            [Some(now + 22 * 60), Some(now + 2 * 86_400 + 7 * 3600 + 120)]
        );
    }
}

/// 任何要使用者回答的畫面：什麼都不輸入就離開。
#[test]
fn nothing_is_typed_on_other_screens() {
    for (scene, reason) in [
        ("other-folder", Trouble::NeedsAnswer),
        ("login", Trouble::SignedOut),
        ("theme", Trouble::NeedsAnswer),
        ("terms", Trouble::NeedsAnswer),
        ("unknown", Trouble::Unfamiliar),
        ("crash", Trouble::Failed),
    ] {
        assert_eq!(trouble(scene), (Some(reason), String::new()), "{scene}");
    }
}

/// 信任問題沒有回答時：沒有按 Enter，診斷資料寫出固定的原因，不含路徑。
#[test]
fn the_reason_for_not_trusting_is_kept() {
    for (scene, trouble_is, reason) in [
        ("repository", Trouble::Repository, "要信任的是上層的儲存庫"),
        ("other-folder", Trouble::NeedsAnswer, "資料夾不同"),
        (
            "two-marks",
            Trouble::NeedsAnswer,
            "看不懂選項（選取標記 2 個，「是」1 個）",
        ),
        ("stuck", Trouble::NeedsAnswer, "選項沒有移動"),
    ] {
        let (result, keys, text) = visit_and_report(scene, ENOUGH);
        assert_eq!(result.expect(scene).err(), Some(trouble_is), "{scene}");
        assert!(!keys.contains('\r'), "{scene}");
        let line = format!("畫面停在：詢問是否信任資料夾\n沒有回答的原因：{reason}\n");
        assert!(text.contains(&line), "{scene}: {text}");
        assert!(!text.contains("deskkit-screen"), "{text}");
    }
}

/// 輸入列不是剛好 `/usage`，或選單停在別的指令：不按 Enter，不會有東西送給模型。
#[test]
fn enter_is_only_pressed_on_the_exact_command() {
    for scene in ["changed-text", "wrong-menu"] {
        let (reason, keys) = trouble(scene);
        assert_eq!(reason, Some(Trouble::Unfamiliar), "{scene}");
        assert_eq!(keys, "/usage", "{scene}");
    }
}

#[test]
fn a_screen_without_limits_says_so() {
    for (scene, reason) in [
        ("costs-only", Trouble::NoPlan),
        ("costs-only-plan", Trouble::NoLimits),
        ("failed", Trouble::Busy),
    ] {
        assert_eq!(trouble(scene).0, Some(reason), "{scene}");
    }
}

#[test]
fn a_stuck_or_noisy_program_is_ended() {
    let (result, _) = visit("hang", Duration::from_secs(3));
    assert_eq!(result, Err(RunFault::TimedOut));
    // 輸出到上限，或一直不是認得的畫面：看哪一個先發生
    let (result, keys) = visit("flood", Duration::from_secs(60));
    assert!(matches!(
        result,
        Err(RunFault::TooMuchOutput) | Ok(Err(Trouble::Unfamiliar))
    ));
    assert_eq!(keys, "");
}

#[test]
fn only_our_own_empty_folder_counts() {
    let dir = std::env::temp_dir().join(format!("deskkit-own-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let real = own_folder(&dir);
    // 暫存資料夾使用短檔名時無法確認
    if let Ok(real) = real {
        assert!(real.eq_ignore_ascii_case(dir.to_str().expect("text")));
    }
    std::fs::write(dir.join("CLAUDE.md"), "x").expect("file");
    assert!(own_folder(&dir).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn trust_questions_are_read_in_every_known_layout() {
    const OURS: &str = r"C:\Users\me\AppData\Local\DeskKit\ai-local-work\usage-screen";
    let ask = |text: String| {
        let lines: Vec<String> = text.lines().map(ToString::to_string).collect();
        assert_eq!(recognise(&lines), View::Trust, "{text}");
        trust_choice(&lines, OURS)
    };
    let (yes, no) = ("Yes, I trust this folder", "No, exit");
    for (options, choice) in [
        (format!("\u{276f} 1. {yes}\n  2. {no}"), (4, 4)),
        (format!("  {yes}\n\u{276f} {no}"), (4, 5)),
        (format!("> {no}\n  Cancel\n  Other\n  {yes}"), (7, 4)),
    ] {
        let text = format!("Accessing workspace:\n\n {OURS}\n\n{options}\n\nQuick safety check:");
        // 選項的列數不變，路徑、段落與標記在別處都不影響
        assert_eq!(ask(text.clone()), Ok(choice));
        let noisy = text.replace("Accessing workspace:", "~/.claude/settings.json runs hooks")
            + "\n\n> \n~/other\nC:/x/y is mentioned here";
        assert_eq!(ask(noisy), Ok(choice));
    }
    let with = |above: &str| ask(format!("Trust this folder?\n{above}\n\n> {no}\n  {yes}\n"));
    assert!(with(&OURS.replace('\\', "/").to_uppercase()).is_ok());
    // 太長折成兩列
    let (first, second) = OURS.split_at(30);
    assert!(with(&format!(" {first}\n {second}")).is_ok());
    assert!(
        with(&format!(
            "{OURS}\nSee ~/.claude and D:\\x\n~/.claude/settings.json has a hook"
        ))
        .is_ok()
    );
    for (above, stop) in [
        (format!("{OURS}\n\nD:\\other"), TrustStop::OtherFolder),
        (format!("{OURS}\\sub"), TrustStop::OtherFolder),
        (r"C:\Us".to_string(), TrustStop::OtherFolder),
        (String::new(), TrustStop::OtherFolder),
        (format!("in {OURS} now"), TrustStop::OtherFolder),
        ("C:/Users/me".to_string(), TrustStop::Repository),
        (format!("C:/Users/me\n\n{OURS}"), TrustStop::Repository),
    ] {
        assert_eq!(with(&above), Err(stop), "{above}");
    }
    let odd = |options: &str| ask(format!("Trust this folder?\n\n{OURS}\n\n{options}"));
    let stop = |marks, yes| Err(TrustStop::Options { marks, yes });
    assert_eq!(odd(&format!("> {no}\n> {yes}")), stop(2, 1));
    assert_eq!(odd(&format!("  {no}\n  {yes}\n\n> ")), stop(0, 1));
    assert_eq!(odd(&format!("> {yes}\n  {yes}")), stop(1, 2));
    assert_eq!(odd("> Allow\n  Deny"), stop(0, 0));
}

#[test]
fn the_menu_and_input_line_are_recognised() {
    let rule = "\u{2500}".repeat(40);
    let screen = |input: &str, menu: &str| {
        [&rule, input, &rule, menu]
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    };
    let hint = screen("\u{276f} Try \"fix lint errors\"", "  ? for shortcuts");
    assert_eq!(prompt(&hint).as_deref(), Some(""));
    assert_eq!((recognise(&hint), suggestion(&hint)), (View::Ready, None));
    let typed = screen("\u{276f} /usage", "  /usage   Show\n");
    assert_eq!(prompt(&typed).as_deref(), Some("/usage"));
    assert_eq!(suggestion(&typed), Some("/usage"));
    // 對話紀錄裡的「❯ /usage」不是輸入列
    assert_eq!(prompt(&["\u{276f} /usage".to_string()]), None);
    assert!(loading("Loading usage data\u{2026}"));
    assert!(!loading(
        "5% used\nWhat's contributing to your usage?\nLoading"
    ));
}
