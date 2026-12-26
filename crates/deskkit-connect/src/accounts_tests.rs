use std::path::PathBuf;
use std::sync::mpsc;

use super::*;
use crate::ai_login::JOB_TESTS as AI_TESTS;
use crate::{ActionContext, secret_store};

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
    end_disconnect(ConnectTrack::leaving(account, package), &Ok(()));
    secret_store::delete(&dir, &name).expect("delete");
    assert_eq!(state(account, package, &dir), AccountState::NotLinked);
    // 訂閱網址的失敗只以識別碼回報，成功後清除
    record_sync(package, &[], &[FeedSync::Failed { id: 987_654 }]);
    assert!(failed_feeds().contains(&987_654));
    let done = |name: Option<&str>| FeedSync::Done {
        id: 987_654,
        name: name.map(str::to_string),
    };
    let known = || feed_names().into_iter().find(|(id, _)| *id == 987_654);
    record_sync(package, &[], &[done(Some("工作"))]);
    assert!(!failed_feeds().contains(&987_654));
    assert_eq!(known(), Some((987_654, "工作".to_string())));
    // 下載失敗時保留名稱；成功但沒有名稱時清掉
    record_sync(package, &[], &[FeedSync::Failed { id: 987_654 }]);
    assert!(known().is_some());
    record_sync(package, &[], &[done(None)]);
    assert_eq!(known(), None);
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
    registry().ai_seen.clear();
    let dir = temp("ai");
    let package = "com.deskkit.ai-usage";
    let (a, b) = (Account::Ai("openrouter"), Account::Ai("gemini"));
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
    secret_store::delete(&dir, "ai-openrouter").expect("delete");
    assert_eq!(state(a, package, &dir), AccountState::NeedsSignIn);
    let leaving = begin_ai_sign_out("openrouter", package);
    assert_eq!(state(a, package, &dir), AccountState::SigningOut);
    end_ai_sign_out(leaving, &Ok(()), &dir);
    assert_eq!(state(a, package, &dir), AccountState::NotLinked);
    // 憑證還在就是沒有登出：說明原因，不裝作完成
    secret_store::save(&dir, "ai-openrouter", "{}").expect("save");
    end_ai_sign_out(begin_ai_sign_out("openrouter", package), &Ok(()), &dir);
    let (_, text) = notice(a, package).expect("notice");
    assert_eq!(text, DISCONNECT_FAILED);
    assert_eq!(state(a, package, &dir), AccountState::Linked);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn icloud_cannot_be_linked_any_more_but_keeps_its_state_and_sign_out() {
    let dir = temp("icloud");
    let package = "com.test.icloud";
    let config = BTreeMap::from([
        ("apple_id".to_string(), "someone".to_string()),
        ("apple_app_password".to_string(), "secret".to_string()),
    ]);
    let perms = [deskkit_common::host_actions::PERM_TODO_ACCOUNTS.to_string()];
    let ctx = ActionContext {
        widget_id: package,
        instance_key: package,
        config: &config,
        connection_config: &config,
        data_dir: &dir,
        host_actions: &perms,
    };
    let (tx, rx) = mpsc::channel();
    let account = Account::TodoApple;
    assert!(!account.sign_in_available(&config));
    // 舊的連結動作不再做任何事
    assert!(crate::dispatch("todo/connect?apple", &ctx, &tx));
    assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    assert_eq!(state(account, package, &dir), AccountState::NotLinked);
    assert_eq!(linked_state(package, &dir), None);
    // 以前連結過的照常列出，小工具載入時也知道
    let secret = "todo-apple--com_dtest_dicloud";
    secret_store::save(&dir, secret, "fake").expect("save");
    assert_eq!(state(account, package, &dir), AccountState::Linked);
    assert_eq!(
        linked_state(package, &dir),
        Some((
            "todo_account_state",
            "v1;g=none;m=none;a=connected".to_string()
        ))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn services_without_a_client_are_not_available_but_saved_ids_still_work() {
    let empty = BTreeMap::new();
    let saved = BTreeMap::from([
        ("google_client_id".to_string(), "id".to_string()),
        ("google_client_secret".to_string(), "secret".to_string()),
        ("ms_client_id".to_string(), "id".to_string()),
    ]);
    // 發行流程沒有設定時傳入的是空字串：等於沒有提供
    let provided = |value: Option<&str>| value.is_some_and(|v| !v.trim().is_empty());
    let google = provided(option_env!("DESKKIT_GOOGLE_CLIENT_ID"))
        && provided(option_env!("DESKKIT_GOOGLE_CLIENT_SECRET"));
    let microsoft = provided(option_env!("DESKKIT_MS_CLIENT_ID"));
    for (account, built_in) in [
        (Account::CalendarGoogle, google),
        (Account::TodoMicrosoft, microsoft),
    ] {
        assert_eq!(account.sign_in_available(&empty), built_in);
        assert!(account.sign_in_available(&saved));
    }
    assert!(Account::Ai("codex").sign_in_available(&empty));
    // 行事曆小工具由宿主告知能不能登入
    let any = google || microsoft;
    let state = |package: &str, config| calendar_sign_in_state(package, config).map(|(_, v)| v);
    let built_in = if any { "available" } else { "none" };
    assert_eq!(state("com.deskkit.time", &empty), Some(built_in));
    assert_eq!(state("com.deskkit.time", &saved), Some("available"));
    assert_eq!(state("com.deskkit.focus", &saved), None);
}

/// 目錄裡的每個 AI 服務都有登入流程；要說明的服務只看目錄那一欄。
#[test]
fn ai_services_come_from_the_catalogue() {
    let ai: Vec<_> = Account::all().filter(|a| a.is_ai()).collect();
    assert_ne!(ai.len(), 0);
    for account in ai {
        let Account::Ai(key) = account else { continue };
        assert_eq!(Account::from_service(key), Some(account));
        // 需要自己登錄用戶端的服務，編譯時有提供識別碼才能登入
        let missing = match key {
            "huggingface" => deskkit_common::ai_providers::HUGGINGFACE_CLIENT_ID.is_none(),
            "poe" => deskkit_common::ai_providers::POE_CLIENT_ID.is_none(),
            _ => false,
        };
        assert_eq!(
            account.sign_in_available(&BTreeMap::new()),
            !missing,
            "{key}"
        );
        let path = account.connect_action().expect("login");
        assert_eq!(path, format!("ai/login?{key}"));
        assert_eq!(
            notice_required(&path).is_some(),
            account_services::notice_for(key).is_some() && !missing,
            "{key}"
        );
    }
    assert_eq!(Account::from_service("unknown"), None);
}

#[test]
fn a_device_code_is_shown_only_during_its_own_sign_in() {
    let _serial = AI_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let login = |account| AiLogin {
        account,
        package: "com.deskkit.ai-usage".to_string(),
        data_dir: temp("code"),
        had_credential: false,
        failed: None,
        stage: Stage::Preparing,
        cancelled: false,
        code: None,
        local: false,
    };
    let account = Account::Ai("codex");
    registry().ai_login = Some(login(account));
    show_device_code("bad\ncode", false);
    show_device_code(&"x".repeat(33), false);
    let before = registry().revision;
    // 其他測試可能同時讓 AI 模組結束工作而清掉登入：在同一把鎖內檢查
    {
        let mut reg = registry();
        reg.ai_login = Some(login(account));
    }
    show_device_code(" ABCD-1234 ", true);
    if let Some(code) = device_code(account) {
        assert_eq!(code.text, "ABCD-1234");
        assert!(code.prefilled);
        assert!(registry().revision > before);
    }
    assert_eq!(device_code(Account::Ai("claude")), None);
    registry().ai_login = None;
    assert_eq!(device_code(account), None);
}

#[test]
fn every_account_uses_an_action_path_its_module_accepts() {
    let _serial = AI_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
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
    for account in Account::all() {
        for path in [
            account.connect_action(),
            Some(account.disconnect_action()),
            Some(account.sync_action().to_string()),
        ]
        .into_iter()
        .flatten()
        {
            assert!(crate::dispatch(&path, &ctx, &tx), "{path}");
        }
    }
    // 背景工作結束前不讓下一個測試開始
    while ai_busy() {
        std::thread::sleep(Duration::from_millis(5));
    }
    // iCloud 沒有瀏覽器登入：不再提供連結
    assert_eq!(Account::TodoApple.connect_action(), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 等待瀏覽器的過程：開啟登入頁、一分鐘後的提示、登入頁出錯、收到授權、失敗的原因。
#[test]
fn waiting_shows_a_hint_and_failures_keep_their_reason() {
    let _serial = AI_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = temp("wait");
    let (package, account) = (ai_login::WIDGET_ID, Account::Ai("claude"));
    let job = ai_login::hold_job();
    begin_ai_sign_in("claude", package, &dir, false);
    assert_eq!(state(account, package, &dir), AccountState::Connecting);
    assert_eq!(sign_in_wait(account), None);
    assert!(!reopen(account), "登入頁還沒開啟");
    ai_page_opened("https://example.com/?state=SECRET");
    assert_eq!(state(account, package, &dir), AccountState::WaitingBrowser);
    assert_eq!(sign_in_wait(account), Some(SignInWait::Fresh));
    assert_eq!(sign_in_wait(Account::Ai("codex")), None);
    assert!(!format!("{:?}", registry()).contains("SECRET"));
    // 過了一分鐘：版本號改變一次，畫面才會更新
    let before = revision();
    if let Some(Stage::Waiting { since, .. }) = registry().ai_login.as_mut().map(|l| &mut l.stage) {
        *since = Instant::now().checked_sub(HINT_AFTER).expect("uptime");
    }
    assert!(revision() > before);
    assert_eq!(sign_in_wait(account), Some(SignInWait::Slow));
    assert_eq!(revision(), revision());
    ai_page_error();
    assert_eq!(sign_in_wait(account), Some(SignInWait::PageError));
    ai_finishing();
    assert_eq!(state(account, package, &dir), AccountState::Connecting);
    ai_page_error();
    assert_eq!(sign_in_wait(account), None, "已收到授權：不再受影響");
    // 原本的憑證還在（重新登入）也要說明失敗的原因
    secret_store::save(&dir, "ai-claude", "{}").expect("save");
    ai_sign_in_failed("原因");
    drop(job);
    let _ = revision();
    assert_eq!(notice(account, package).expect("notice").1, "原因");
    assert!(notice_is_recent(account, package));
    assert!(!sign_in_active(true));
    // 用量恢復後收起說明
    ai_fetch_note("claude", Some(ai_login::FETCH_REFUSED));
    let shown = notice(account, package).expect("notice").1;
    assert_eq!(shown, ai_login::FETCH_REFUSED);
    ai_fetch_note("claude", None);
    assert_eq!(notice(account, package), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 關掉瀏覽器後馬上重新登入（同一個或另一個服務）：放棄的登入立刻讓出位置，不留下失敗訊息；
/// 連續要求好幾個時只有最後一個會開始。
#[test]
fn a_new_sign_in_replaces_the_abandoned_one_at_once() {
    let _serial = AI_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = temp("replace");
    let package = ai_login::WIDGET_ID;
    let config = BTreeMap::new();
    // 沒有權限：輪到它時不會真的開啟瀏覽器
    let ctx = ActionContext {
        widget_id: package,
        instance_key: package,
        config: &config,
        connection_config: &config,
        data_dir: &dir,
        host_actions: &[],
    };
    let (tx, _rx) = mpsc::channel();
    let (old, other, last) = (
        Account::Ai("claude"),
        Account::Ai("kimi"),
        Account::Ai("kilo"),
    );
    for next in [old, other] {
        let job = ai_login::hold_job();
        begin_ai_sign_in("claude", package, &dir, false);
        ai_page_opened("https://example.com/");
        let queue = |account: Account| {
            let path = account.connect_action().expect("path");
            queue_sign_in(account, path, &ctx, &tx, true);
        };
        queue(next);
        assert!(registry().ai_login.as_ref().is_some_and(|l| l.cancelled));
        assert!(ai_login::cancel_requested());
        assert_eq!(state(next, package, &dir), AccountState::Connecting);
        queue(last);
        // 登入的執行緒看到取消後結束
        drop(job);
        let started = Instant::now();
        while sign_in_active(true) {
            assert!(started.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(10));
        }
        for account in [old, other, last] {
            assert_eq!(notice(account, package), None);
            assert_eq!(state(account, package, &dir), AccountState::NotLinked);
        }
    }
    // 排隊中的登入也可以取消
    let job = ai_login::hold_job();
    let path = other.connect_action().expect("path");
    assert_eq!(sign_in_target(&path), Some(other));
    assert_eq!(sign_in_target("ai/logout?openrouter"), None);
    queue_sign_in(other, path, &ctx, &tx, true);
    assert!(cancel(other, package));
    assert!(registry().ai_queued.is_none());
    drop(job);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 登入成功之後：先寫正在取得用量，服務不給用量時仍然是已登入，並說明原因。
#[test]
fn a_finished_sign_in_is_never_shown_as_a_failure() {
    let _serial = AI_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = temp("denied");
    let (package, account) = (ai_login::WIDGET_ID, Account::Ai("gemini"));
    let cache = |text: &str| std::fs::write(dir.join("ai-usage.json"), text).expect("cache");
    let job = ai_login::hold_job();
    begin_ai_sign_in("gemini", package, &dir, false);
    ai_page_opened("https://example.com/");
    ai_finishing();
    assert_eq!(state(account, package, &dir), AccountState::Connecting);
    secret_store::save(&dir, "ai-gemini", "{}").expect("save");
    ai_reading();
    assert_eq!(state(account, package, &dir), AccountState::ReadingUsage);
    for (error, reason) in [
        ("要求太頻繁，稍後再試", "服務說要求太頻繁，稍後會再試"),
        ("服務拒絕了 DeskKit 的連線", "服務拒絕了 DeskKit 的連線"),
    ] {
        cache(&format!(
            "{{\"gemini_status\":\"error\",\"gemini_error\":\"{error}\"}}"
        ));
        ai_sign_in_done();
        // 還在更新其他服務時就看得到結果
        assert!(ai_busy());
        assert_eq!(state(account, package, &dir), AccountState::NoUsage);
        assert_eq!(detail(account, &dir).as_deref(), Some(reason));
        assert_eq!(notice(account, package), None);
    }
    // 其他原因只是這次沒有更新；快取檔裡不認得的文字不顯示
    cache("{\"gemini_status\":\"error\",\"gemini_error\":\"SECRET\"}");
    assert_eq!(state(account, package, &dir), AccountState::Failed);
    assert_eq!(detail(account, &dir), None);
    drop(job);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 官方程式：小工具不能自己開始，只有帳號介面的選擇可以；省電或遊戲中不執行並說明原因。
#[test]
fn official_programs_run_only_after_the_user_chooses_them() {
    let _serial = AI_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    registry().ai_seen.clear();
    let dir = temp("local");
    let (package, account) = (ai_login::WIDGET_ID, Account::Ai("gemini"));
    let config = BTreeMap::new();
    let perms = [deskkit_common::host_actions::PERM_AI_USAGE.to_string()];
    let ctx = ActionContext {
        widget_id: package,
        instance_key: package,
        config: &config,
        connection_config: &config,
        data_dir: &dir,
        host_actions: &perms,
    };
    let (tx, rx) = mpsc::channel();
    assert!(crate::dispatch("ai/local?gemini", &ctx, &tx), "路徑認得");
    assert!(!ai_busy() && !sign_in_active(true));
    assert_eq!(state(account, package, &dir), AccountState::NotLinked);
    assert!(rx.try_recv().is_err());
    assert_eq!(local_source(Account::Ai("openrouter"), &dir), None);
    assert_eq!(local_source(Account::CalendarGoogle, &dir), None);
    // 省電模式：不執行，但選擇已經記下來
    set_quiet(Some(Quiet::BatterySaver));
    dispatch_ai_when_idle(account, AiRequest::UseLocal, &ctx, &tx);
    let started = Instant::now();
    while ai_busy() {
        assert!(started.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    set_quiet(None);
    assert_eq!(state(account, package, &dir), AccountState::Linked);
    let (_, text) = notice(account, package).expect("notice");
    assert!(text.contains("省電模式") && text.contains("agy"), "{text}");
    let source = local_source(account, &dir).expect("source");
    assert!(source.enabled && source.name == "agy");
    assert_eq!(
        detail(account, &dir).as_deref(),
        Some("使用這台電腦上的 agy")
    );
    // 失敗的原因寫在帳號下方，並說明要使用者做什麼；沒有「重新登入」
    for (text, need) in [
        ("找不到 agy", Some(LocalNeed::Locate)),
        ("agy 太久沒有回應，稍後會再試", None),
        ("agy 還沒登入", Some(LocalNeed::SignIn)),
    ] {
        let cache = format!("{{\"gemini_status\":\"error\",\"gemini_error\":\"{text}\"}}");
        std::fs::write(dir.join("ai-usage.json"), cache).expect("cache");
        assert_eq!(state(account, package, &dir), AccountState::Failed);
        assert_eq!(detail(account, &dir).as_deref(), Some(text));
        assert_eq!(local_need(account, &dir), need);
    }
    // 已經開了終端機：等使用者回來；讀到用量之後就不再提
    registry().ai_terminals.insert(account);
    assert_eq!(local_need(account, &dir), Some(LocalNeed::Return));
    ai_signed_in("gemini");
    assert_eq!(local_need(account, &dir), Some(LocalNeed::SignIn));
    assert_eq!(local_need(Account::Ai("claude"), &dir), None);
    assert!(!open_local_sign_in(Account::Ai("openrouter"), &dir));
    // 改回瀏覽器登入：登入資料一直都在；兩種來源都由帳號介面切換
    secret_store::save(&dir, "ai-gemini", "damaged").expect("save");
    assert!(reads_locally(account, &dir) && sign_in_saved(account, &dir));
    dispatch_ai_when_idle(account, AiRequest::UseBrowser, &ctx, &tx);
    while ai_busy() {
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!reads_locally(account, &dir) && sign_in_saved(account, &dir));
    // 登出就不再執行
    ai_login::logout("gemini", &dir).expect("logout");
    assert!(!local_source(account, &dir).expect("source").enabled);
    let _ = cancel(account, package);
    registry().ai_seen.remove(&account);
    assert_eq!(state(account, package, &dir), AccountState::NotLinked);
    let _ = std::fs::remove_dir_all(&dir);
}

/// AI 用量送給桌面上每一張 AI 卡片；更新按鈕的結果與其他小工具的資料只給要求的那一張。
#[test]
fn usage_reaches_every_ai_card_and_nothing_else_is_shared() {
    const AI: &str = crate::ai_login::WIDGET_ID;
    let update = |key: &str| crate::LiveUpdate {
        widget_id: AI.to_string(),
        key: key.to_string(),
        value: String::new(),
    };
    let usage = update("ai_live_state");
    assert!(usage.reaches(AI, AI));
    assert!(usage.reaches(AI, "com.deskkit.ai-usage#2"));
    assert!(!usage.reaches("com.deskkit.time", "com.deskkit.time"));
    let told = update(deskkit_common::refresh::RESULT_KEY);
    assert!(told.reaches(AI, AI));
    assert!(!told.reaches(AI, "com.deskkit.ai-usage#2"));
    assert!(!update("stocks_live_state").reaches("com.deskkit.stocks", "com.deskkit.stocks#2"));
}
