use std::sync::mpsc;
use std::time::{Duration, Instant};

use deskkit_claude_status::record::{Limit, Usage};

use super::*;

/// 狀態與等待的執行緒整個程式只有一份：用到它們的測試一次一個。
static ALONE: Mutex<()> = Mutex::new(());

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().canonicalize().unwrap();
        let dir = dir
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string();
        let dir = PathBuf::from(dir).join(format!("dk-status-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("claude")).unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join(HELPER_EXE), b"").unwrap();
        std::fs::write(dir.join("claude/settings.json"), "{\n  \"a\": 1\n}\n").unwrap();
        Self(dir)
    }

    fn data(&self) -> PathBuf {
        self.0.join("data")
    }

    fn settings(&self) -> PathBuf {
        self.0.join("claude").join("settings.json")
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.settings()).unwrap()
    }

    fn around(&self) -> Surroundings {
        Surroundings {
            settings: Some(self.settings()),
            helper: self.0.join(HELPER_EXE),
            shell: Shell::Bash,
            policies: Vec::new(),
        }
    }

    fn enable(&self) {
        let folder = folder(&self.data());
        let plan = self.around().plan(&folder).ok().unwrap();
        link::apply(&plan, &folder).unwrap();
    }

    /// 小程式收到了這樣的輸入。
    fn capture(&self, five: u32, now: u64) {
        let text = format!(
            r#"{{"rate_limits":{{"five_hour":{{"used_percentage":{five},"resets_at":{}}},
            "seven_day":{{"used_percentage":8.4,"resets_at":{}}}}}}}"#,
            now + 3600,
            now + 90_000
        );
        record::update(&folder(&self.data()), text.as_bytes(), now);
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ask(by_user: bool) -> Ask {
    Ask {
        by_user,
        fresh: false,
        quiet: None,
        at: Instant::now(),
    }
}

#[test]
fn only_complete_recent_and_current_numbers_are_used() {
    let now = 1_800_000_000;
    let limit = |used, resets_at| Some(Limit { used, resets_at });
    let record = |usage, captured_at| Record {
        usage,
        captured_at,
        limits_present: true,
    };
    let both = Usage {
        five_hour: limit(23.5, now + 60),
        seven_day: limit(41.2, now + 9000),
    };
    let used = usable(&record(both, now - 30), now, FRESH).unwrap();
    assert_eq!(
        used.quotas,
        [
            Quota::plain(Window::Seconds(FIVE_HOURS), 24, Some(now + 60)),
            Quota::plain(Window::Seconds(ONE_WEEK), 41, Some(now + 9000)),
        ]
    );
    // 太舊、五小時已經重置、少一項、時間在未來
    assert_eq!(usable(&record(both, now - FRESH - 1), now, FRESH), None);
    assert_eq!(usable(&record(both, now - 30), now + 61, FRESH), None);
    let weekly = Usage {
        five_hour: None,
        ..both
    };
    assert_eq!(usable(&record(weekly, now), now, FRESH), None);
    assert_eq!(usable(&record(both, now + 5), now, FRESH), None);
}

#[test]
fn fresh_numbers_replace_the_background_run_and_keep_their_own_time() {
    let temp = Temp::new("take");
    let data = temp.data();
    local::choose(SERVICE, true, &data).unwrap();
    let at = now_unix() - 120;
    assert!(!take(SERVICE, &data, &ask(false)), "沒有開啟");
    temp.enable();
    assert!(!take(SERVICE, &data, &ask(false)), "還沒有數字");
    temp.capture(37, at);
    assert!(!take("codex", &data, &ask(false)));
    assert!(!take(SERVICE, &data, &ask(true)), "使用者要最新的數字");
    assert!(take(SERVICE, &data, &ask(false)));
    let line = super::super::super::usage_line(SERVICE, &data).unwrap();
    assert_eq!(line, "5 小時剩 63%，每週剩 92%");
    let cache = std::fs::read_to_string(data.join("ai-usage.json")).unwrap();
    let cache: Value = serde_json::from_str(&cache).unwrap();
    assert_eq!(cache["updated_at"], at);
    assert_eq!(cache["claude_captured_at"], at);
    let detail = crate::accounts::detail(crate::accounts::Account::Ai(SERVICE), &data).unwrap();
    assert_eq!(detail, format!("狀態列 {}：{line}", clock_text(at)));
    // 之後用別的方式讀到更新的數字：不拿舊紀錄蓋掉
    let newer = UsageSnapshot::new(
        None,
        vec![Quota::plain(Window::Seconds(FIVE_HOURS), 50, None)],
    );
    super::super::super::record(
        &data,
        SERVICE,
        &super::super::FetchOutcome::Ok(newer.unwrap()),
    );
    assert!(!take(SERVICE, &data, &ask(false)));
}

#[test]
fn a_new_number_reaches_the_cards_without_a_timer() {
    let _alone = lock(&ALONE);
    let temp = Temp::new("watch");
    let data = temp.data();
    local::choose(SERVICE, true, &data).unwrap();
    temp.enable();
    let (tx, rx) = mpsc::channel();
    start(&data, tx);
    temp.capture(12, now_unix());
    let update = rx.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(update.key, "ai_live_state");
    assert!(update.value.contains("18000,12,"), "{}", update.value);
    // 關閉後執行緒自己結束
    handle(StatusLineRequest::Disable, &data, &temp.around());
    let until = Instant::now() + Duration::from_secs(30);
    while *lock(&WATCHING) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!*lock(&WATCHING));
    *lock(&CARDS) = None;
}

#[test]
fn nothing_is_written_until_the_user_confirms() {
    let _alone = lock(&ALONE);
    let temp = Temp::new("confirm");
    let data = temp.data();
    let around = temp.around();
    let before = temp.text();
    handle(StatusLineRequest::Preview, &data, &around);
    assert_eq!(temp.text(), before);
    let preview = view().preview.unwrap();
    assert_eq!(preview.path, temp.settings().display().to_string());
    assert_eq!(preview.before, None);
    assert_eq!(view().state, StatusLineState::Off);
    // 預覽之後被改過：不寫，並說明原因
    std::fs::write(temp.settings(), "{}").unwrap();
    handle(StatusLineRequest::Enable, &data, &around);
    assert_eq!(temp.text(), "{}");
    assert_eq!(view().message, Some(Refusal::ChangedSince.text()));
    // 沒有預覽過：不寫
    handle(StatusLineRequest::Enable, &data, &around);
    assert_eq!(temp.text(), "{}");
    handle(StatusLineRequest::Preview, &data, &around);
    handle(StatusLineRequest::Enable, &data, &around);
    assert_eq!(view().state, StatusLineState::On);
    assert!(temp.text().contains(HELPER_EXE));
    let report = report(&data);
    assert_eq!(
        report,
        "狀態列：已開啟（使用中）\n狀態列最近取得：還沒有\n狀態列最近一次有額度：還沒有執行過\n接著執行原本的狀態列：否\n"
    );
    // 換了 shell：要重新開啟
    let moved = Surroundings {
        shell: Shell::PowerShell,
        ..temp.around()
    };
    handle(StatusLineRequest::Look, &data, &moved);
    assert_eq!(view().state, StatusLineState::Moved);
    std::fs::write(
        temp.settings(),
        r#"{"statusLine":{"type":"command","command":"x"}}"#,
    )
    .unwrap();
    handle(StatusLineRequest::Look, &data, &around);
    assert_eq!(view().state, StatusLineState::Changed);
    // 解除安裝並刪除資料：不動別人的設定，備份一起刪掉
    forget(&data).unwrap();
    assert!(!folder(&data).exists());
    assert!(temp.text().contains("\"x\""));
    assert_eq!(view(), StatusLineView::default());
}

#[test]
fn managed_settings_that_win_are_respected() {
    for (text, blocked) in [
        ("{}", false),
        (r#"{"permissions":{},"disableAllHooks":false}"#, false),
        (r#"{"statusLine":{"type":"command","command":"x"}}"#, true),
        (r#"{"allowManagedHooksOnly":true}"#, true),
        (r#"{"disableAllHooks":true}"#, true),
        (r#"{"settings":{"statusLine":{}}}"#, true),
        ("看不懂", true),
        ("", true),
    ] {
        assert_eq!(overrides(text), blocked, "{text}");
    }
    let temp = Temp::new("managed");
    let dir = temp.0.join("ClaudeCode");
    std::fs::create_dir_all(dir.join("managed-settings.d")).unwrap();
    assert_eq!(managed_files(&dir).len(), 0);
    std::fs::write(dir.join("managed-settings.json"), "{}").unwrap();
    std::fs::write(
        dir.join("managed-settings.d/10.json"),
        r#"{"allowManagedHooksOnly":true}"#,
    )
    .unwrap();
    let around = Surroundings {
        policies: managed_files(&dir),
        ..temp.around()
    };
    assert_eq!(around.policies.len(), 2);
    let refused = around.plan(&folder(&temp.data())).err();
    assert_eq!(refused, Some(Refusal::Managed));
    let remote = Surroundings {
        settings: Some(PathBuf::from(r"\\server\share\settings.json")),
        ..temp.around()
    };
    assert_eq!(
        remote.plan(&folder(&temp.data())).err(),
        Some(Refusal::NotLocal)
    );
}

#[test]
fn the_shell_is_found_the_way_claude_code_does() {
    let none = |_: &str| None::<OsString>;
    let git = [PathBuf::from(r"D:\Tools\Git\cmd")];
    let there =
        |files: &'static [&'static str]| move |p: &Path| files.iter().any(|f| Path::new(f) == p);
    assert_eq!(shell(none, &git, &there(&[])), Shell::PowerShell);
    assert_eq!(
        shell(none, &[], &there(&[r"C:\Program Files\Git\bin\bash.exe"])),
        Shell::Bash
    );
    let portable = there(&[r"D:\Tools\Git\cmd\git.exe", r"D:\Tools\Git\bin\bash.exe"]);
    assert_eq!(shell(none, &git, &portable), Shell::Bash);
    let chosen = |file: &'static str| move |_: &str| Some(OsString::from(file));
    let files = there(&[r"E:\b\bash.exe", r"E:\b\other.exe"]);
    assert_eq!(shell(chosen(r"E:\b\bash.exe"), &[], &files), Shell::Bash);
    assert_eq!(
        shell(chosen(r"E:\b\other.exe"), &[], &files),
        Shell::PowerShell
    );
}
