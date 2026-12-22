use std::path::PathBuf;
use std::sync::mpsc;

use super::*;
use crate::{ActionContext, secret_store};

/// AI 帳號的忙碌旗標與登錄表是整個程序共用的。
static AI_TESTS: Mutex<()> = Mutex::new(());

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("deskkit-accounts-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

#[test]
fn existing_credentials_show_as_linked_without_a_sync() {
    let dir = temp("linked");
    let package = "com.test.linked";
    for account in [
        Account::CalendarGoogle,
        Account::CalendarMicrosoft,
        Account::TodoGoogle,
        Account::TodoMicrosoft,
        Account::TodoApple,
    ] {
        assert_eq!(state(account, package, &dir), AccountState::NotLinked);
    }
    for (name, account) in [
        (
            Provider::Google.secret_name(package),
            Account::CalendarGoogle,
        ),
        (
            Provider::MicrosoftTodo.secret_name(package),
            Account::TodoMicrosoft,
        ),
        (
            Some("todo-apple--com_dtest_dlinked".to_string()),
            Account::TodoApple,
        ),
    ] {
        secret_store::save(&dir, &name.expect("name"), "fake").expect("save");
        assert_eq!(state(account, package, &dir), AccountState::Linked);
        // 另一個套件看不到這個帳號
        assert_eq!(
            state(account, "com.test.other", &dir),
            AccountState::NotLinked
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sync_results_and_disconnect_drive_the_state() {
    let dir = temp("health");
    let package = "com.test.health";
    let account = Account::CalendarGoogle;
    let name = Provider::Google.secret_name(package).expect("name");
    secret_store::save(&dir, &name, "fake").expect("save");
    let (before, count) = (revision(), sync_count(package));
    for (health, expected) in [
        (Health::Failed, AccountState::Failed),
        (Health::NeedsSignIn, AccountState::NeedsSignIn),
        (Health::Ok, AccountState::Linked),
    ] {
        record_sync(package, &[(account, health)], &[]);
        assert_eq!(state(account, package, &dir), expected);
    }
    assert!(revision() > before);
    assert_eq!(sync_count(package), count + 3);
    record_sync(package, &[(account, Health::Failed)], &[]);
    record_disconnect(account, package);
    secret_store::delete(&dir, &name);
    assert_eq!(state(account, package, &dir), AccountState::NotLinked);
    // 訂閱網址的失敗只以識別碼回報，成功後清除
    record_sync(package, &[], &[(987_654, false)]);
    assert!(failed_feeds().contains(&987_654));
    record_sync(package, &[], &[(987_654, true)]);
    assert!(!failed_feeds().contains(&987_654));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn connect_progress_failure_and_cancel_are_reported() {
    let dir = temp("connect");
    let package = "com.test.connect";
    let account = Account::TodoMicrosoft;
    let track = ConnectTrack::begin(account, package);
    assert_eq!(state(account, package, &dir), AccountState::Connecting);
    assert!(!cancel(account, package), "還沒開瀏覽器時沒有東西可以取消");
    track.waiting();
    assert_eq!(state(account, package, &dir), AccountState::WaitingBrowser);
    assert!(sign_in_active(false));
    track.finish(Err("授權被拒絕或已取消"));
    assert_eq!(state(account, package, &dir), AccountState::NotLinked);
    let (_, text) = notice(account, package).expect("notice");
    assert_eq!(text, "授權被拒絕或已取消");
    // 使用者自己取消：不留訊息
    ConnectTrack::begin(account, package).finish(Err(oauth::FLOW_CANCELLED));
    assert_eq!(notice(account, package), None);
    // 伺服器狀態碼換成看得懂的說明
    for (reason, part) in [("HTTP 401", "不正確"), ("HTTP 503", "稍後再試")] {
        ConnectTrack::begin(account, package).finish(Err(reason));
        let (_, text) = notice(account, package).expect("notice");
        assert!(text.contains(part) && !text.contains("HTTP"), "{text}");
    }
    // 提早返回也會結束「連線中」
    drop(ConnectTrack::begin(account, package));
    assert_eq!(state(account, package, &dir), AccountState::NotLinked);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ai_state_follows_the_credential_and_the_last_fetch() {
    let _serial = AI_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = temp("ai");
    let package = "com.deskkit.ai-usage";
    let (a, b) = (Account::AiOpenRouter, Account::AiGemini);
    assert_eq!(state(a, package, &dir), AccountState::NotLinked);
    secret_store::save(&dir, "ai-openrouter", "{}").expect("save");
    assert_eq!(state(a, package, &dir), AccountState::Linked);
    for (status, expected) in [
        ("ok", AccountState::Linked),
        ("error", AccountState::Failed),
        ("signed_out", AccountState::NeedsSignIn),
    ] {
        let json = format!("{{\"openrouter_status\":\"{status}\",\"future\":[1]}}");
        std::fs::write(dir.join("ai-usage.json"), json).expect("cache");
        assert_eq!(state(a, package, &dir), expected, "{status}");
    }
    // 快取說 ok，但沒有憑證：不能顯示成已連結
    std::fs::write(dir.join("ai-usage.json"), "{\"gemini_status\":\"ok\"}").expect("cache");
    assert_eq!(state(b, package, &dir), AccountState::NotLinked);
    // 憑證在同步時被伺服器作廢而刪除：需要重新登入；使用者登出則是沒有連結
    secret_store::delete(&dir, "ai-openrouter");
    assert_eq!(state(a, package, &dir), AccountState::NeedsSignIn);
    after_ai_dispatch("ai/logout?openrouter", package, &dir);
    // 「登出中」等 AI 模組空出來才結束；其他測試可能正好在用
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let _ = revision();
        if state(a, package, &dir) == AccountState::NotLinked || Instant::now() > deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(state(a, package, &dir), AccountState::NotLinked);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn every_account_uses_an_action_path_its_module_accepts() {
    let dir = temp("paths");
    let config = BTreeMap::new();
    let (tx, _rx) = mpsc::channel();
    // 沒有任何權限：路徑被認得、但不執行
    let ctx = ActionContext {
        widget_id: "com.test.paths",
        instance_key: "com.test.paths",
        config: &config,
        connection_config: &config,
        data_dir: &dir,
        host_actions: &[],
    };
    for account in Account::ALL {
        for path in [
            account.connect_action(),
            account.disconnect_action(),
            account.sync_action(),
        ] {
            assert!(crate::dispatch(path, &ctx, &tx), "{path}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
