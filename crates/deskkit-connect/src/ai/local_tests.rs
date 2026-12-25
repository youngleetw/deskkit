use std::cell::RefCell;

use super::*;
use crate::ai_login::{MAX_QUOTAS, has_credential, save_credential};

/// `agy usage --json`（1.6.4）的實際格式；帳號與對話的內容已換掉。
const AGY: &str = r#"{
  "conversation_id": "SECRET", "status": "SUCCESS", "response": "SECRET", "num_turns": 0,
  "usage": {"input_tokens": 99, "output_tokens": 98, "total_tokens": 97},
  "command": {"name": "usage", "data": {"description": "SECRET", "groups": [
    {"name": "Gemini Models", "description": "Models within this group: …", "buckets": [
      {"id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly",
       "remaining_fraction": 0.9894004464149475, "reset_time": "2027-01-01T10:11:46Z"},
      {"id": "gemini-5h", "name": "Five Hour Limit Remaining", "window": "5h",
       "remaining_fraction": 0.25, "reset_time": "2026-12-25T15:11:46Z"}]},
    {"name": "Claude and GPT models", "buckets": [
      {"id": "3p-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 1},
      {"id": "3p-5h", "name": "Five Hour Limit Remaining", "window": "5h"}]}
  ]}}
}"#;

/// Agent SDK 參考文件的 `SDKUsageReport`，附在 `assistant` 訊息上。
const CLAUDE: &str = concat!(
    r#"{"type":"system","subtype":"init","session_id":"SECRET"}"#,
    "\n",
    r#"{"type":"assistant","message":{"content":[{"type":"text","text":"SECRET"}]},"usage_report":{"session":{"total_cost_usd":0},"rate_limits":{"limits":[{"kind":"session","group":"session","percent":37.4,"resets_at":"2026-12-25T15:00:00+00:00","severity":"normal","is_active":true},{"kind":"weekly_all","group":"weekly","percent":8,"resets_at":null,"severity":"normal","is_active":false},{"kind":"weekly_scoped","group":"weekly","percent":90,"resets_at":null,"severity":"warning","is_active":false}],"extra_usage":null}}}"#,
    "\n",
    r#"{"type":"result","subtype":"success","is_error":false,"result":"SECRET"}"#,
    "\n",
);

fn quota(group: &str, seconds: u64, used: u8, reset: Option<u64>) -> Quota {
    Quota {
        group: group.to_string(),
        window: Window::Seconds(seconds),
        used,
        reset,
    }
}

fn usage(quotas: Vec<Quota>) -> Report {
    Report::Usage(UsageSnapshot::new(None, quotas).expect("quotas"))
}

/// `agy` 回報的是剩餘；沒有寫剩餘量的那一項是不知道，不是用完。
#[test]
fn agy_reports_what_is_left_and_missing_is_unknown() {
    assert_eq!(
        parse_agy(AGY),
        usage(vec![
            quota("Gemini", ONE_WEEK, 1, Some(1_798_798_306)),
            quota("Gemini", FIVE_HOURS, 75, Some(1_798_211_506)),
            quota("Claude/GPT", ONE_WEEK, 0, None),
        ])
    );
    let with = |bucket: &str| {
        parse_agy(&format!(
            r#"{{"command":{{"name":"usage","data":{{"groups":[{{"name":"Gemini Models","buckets":[{bucket}]}}]}}}}}}"#
        ))
    };
    for bucket in [
        r#"{"window":"5h","remaining_fraction":1.5}"#,
        r#"{"window":"5h","remaining_fraction":-0.1}"#,
        r#"{"window":"5h","remaining_fraction":"0.5"}"#,
        r#"{"window":"5h","remaining_amount":0}"#,
        r#"{"window":"yearly","remaining_fraction":0.5}"#,
        r#"{"remaining_fraction":0.5}"#,
        "",
    ] {
        assert_eq!(with(bucket), Report::Nothing, "{bucket}");
    }
    let odd_reset = r#"{"window":"5h","remaining_fraction":0,"reset_time":"soon"}"#;
    assert_eq!(
        with(odd_reset),
        usage(vec![quota("Gemini", FIVE_HOURS, 100, None)])
    );
    for text in [
        "",
        "not json",
        "[]",
        r#"{"command":{"name":"models","data":{"groups":[]}}}"#,
        r#"{"command":{"name":"usage","data":{}}}"#,
    ] {
        assert_eq!(parse_agy(text), Report::Unreadable, "{text}");
    }
    // 群組再多也只留前幾項
    let many = (0..20)
        .map(|i| {
            format!(r#"{{"name":"G{i}","buckets":[{{"window":"5h","remaining_fraction":1}}]}}"#)
        })
        .collect::<Vec<_>>()
        .join(",");
    let many = format!(r#"{{"command":{{"name":"usage","data":{{"groups":[{many}]}}}}}}"#);
    let count = match parse_agy(&many) {
        Report::Usage(snapshot) => snapshot.quotas.len(),
        _ => 0,
    };
    assert_eq!(count, MAX_QUOTAS);
}

/// Claude Code 回報的是已用；單一模型的額度不是整體額度。
#[test]
fn claude_code_usage_comes_from_the_structured_report() {
    assert_eq!(
        parse_claude_code(CLAUDE),
        usage(vec![
            quota("", FIVE_HOURS, 37, Some(1_798_210_800)),
            quota("", ONE_WEEK, 8, None),
        ])
    );
    let answer = |assistant: &str| {
        parse_claude_code(&format!(
            "{{\"type\":\"assistant\",{assistant}}}\n{{\"type\":\"result\"}}\n"
        ))
    };
    // 只有文字（API 金鑰、舊版）、沒有額度
    for text in [
        r#""message":{"content":[]}"#,
        r#""usage_report":{"rate_limits":null}"#,
        r#""usage_report":{"rate_limits":{"limits":null}}"#,
        r#""usage_report":{"rate_limits":{"limits":[]}}"#,
    ] {
        assert_eq!(answer(text), Report::Nothing, "{text}");
    }
    assert_eq!(
        answer(r#""error":"authentication_failed","message":{}"#),
        Report::SignedOut
    );
    for text in ["", "Not json\n", "{\"type\":\"system\"}\n"] {
        assert_eq!(parse_claude_code(text), Report::Unreadable, "{text}");
    }
}

/// 一次執行：參數與回覆。
type Step = (&'static str, Result<(bool, &'static str), RunFault>);

/// 依序以固定的結果代替官方程式；回傳結果與實際執行的參數。
fn play(service: &str, exe: &Path, steps: &[Step]) -> (Result<UsageSnapshot, &'static str>, usize) {
    let left = RefCell::new(steps.iter());
    let result = read(program(service).expect("program"), exe, &|args, limit| {
        assert!(limit <= TIME_LIMIT);
        let (expected, reply) = left.borrow_mut().next().expect("no more runs");
        assert!(args.join(" ").starts_with(expected), "{args:?}");
        reply.map(|(success, text)| Finished {
            success,
            stdout: text.as_bytes().to_vec(),
        })
    });
    let unused = left.borrow().len();
    let result = result.map_err(|trouble| match trouble {
        Trouble::Text(text) => text,
        Trouble::Stopped => "stopped",
    });
    (result, unused)
}

#[test]
fn sign_in_is_checked_before_asking_for_usage() {
    let exe = std::env::temp_dir().join(format!("deskkit-local-{}.exe", std::process::id()));
    std::fs::write(&exe, "MZ").expect("exe");
    let (agy, claude) = (program("gemini").unwrap(), program("claude").unwrap());
    let old: Step = ("--version", Ok((true, "1.5.27\r\n")));
    let new: Step = ("--version", Ok((true, "1.6.4\n")));
    let fault = |steps: &[Step]| play("gemini", &exe, steps);
    // 太舊或看不懂版本：不再執行別的指令
    assert_eq!(fault(&[old]), (Err(agy.too_old), 0));
    let odd: Step = ("--version", Ok((true, "agy dev")));
    assert_eq!(fault(&[odd]), (Err(agy.unreadable), 0));
    // 沒登入：不問用量，也不會打開瀏覽器
    let out: Step = ("login --status", Ok((false, "")));
    assert_eq!(fault(&[new, out]), (Err(agy.signed_out), 0));
    // 同一個檔案的版本只問一次
    let signed: Step = ("login --status", Ok((true, "SECRET")));
    let (result, unused) = fault(&[signed, ("usage --json", Ok((true, AGY)))]);
    assert_eq!((result.map(|s| s.quotas.len()), unused), (Ok(3), 0));
    for (reply, text) in [
        (Err(RunFault::TimedOut), agy.slow),
        (Err(RunFault::TooMuchOutput), agy.unreadable),
        (Err(RunFault::CannotStart), agy.failed),
        (Err(RunFault::Stopped), "stopped"),
        (Ok((true, "?")), agy.unreadable),
        (Ok((false, "?")), agy.failed),
    ] {
        assert_eq!(fault(&[signed, ("usage", reply)]), (Err(text), 0));
    }
    // 檔案更新後重新檢查
    std::fs::write(&exe, "MZ newer").expect("exe");
    assert_eq!(fault(&[old]), (Err(agy.too_old), 0));

    let (result, unused) = play(
        "claude",
        &exe,
        &[
            ("auth status", Ok((true, "SECRET"))),
            ("-p /usage --output-format stream-json", Ok((true, CLAUDE))),
        ],
    );
    assert_eq!((result.map(|s| s.quotas.len()), unused), (Ok(2), 0));
    assert_eq!(
        play("claude", &exe, &[("auth status", Ok((false, "")))]),
        (Err(claude.signed_out), 0)
    );
    let _ = std::fs::remove_file(&exe);
}

#[test]
fn versions_are_three_numbers() {
    assert_eq!(parse_version(" 1.5.28\r\n"), Some([1, 5, 28]));
    for text in ["", "1.6", "1.6.4.1", "v1.6.4", "1.6.4-beta"] {
        assert_eq!(parse_version(text), None, "{text}");
    }
    assert!([1, 10, 0] > MIN_AGY && [1, 5, 9] < MIN_AGY);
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
    choose("codex", true, &dir).expect("ignored");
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
    assert_eq!(known_text("gemini", agy.signed_out), Some(agy.signed_out));
    assert_eq!(known_text("claude", agy.signed_out), None);
    assert_eq!(known_text("gemini", "SECRET"), None);
    assert!(is_quiet_text(agy.in_game) && !is_quiet_text(agy.missing));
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
    forget(&data).expect("forget");
    assert!(!enabled("gemini", &data) && !data.join(WORK_DIR).exists());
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
    let exe = agy.locate().expect("installed");
    let dir = std::env::temp_dir().join(format!("deskkit-local-real-{}", std::process::id()));
    let started = Instant::now();
    let snapshot = read(agy, &exe, &|args, left| {
        local_program::run(&exe, args, &dir, left, local_program::Permit::now())
    });
    println!("{:?} {snapshot:?}", started.elapsed());
    assert!(snapshot.is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}
