//! 經既有動作路徑登出（獨立的測試程序：AI 帳號的工作整個程式同時只有一個，與單元測試分開才不會互搶）。

// 測試用的輔助函式也用 `expect`
#![allow(clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use deskkit_connect::ActionContext;
use deskkit_connect::accounts::{self, Account, AccountState, AiRequest};

/// 小工具送出的登入動作不會開始這兩個服務的登入，也不會被當成正在登入。
fn refused_without_the_notice(
    ctx: &ActionContext<'_>,
    tx: &mpsc::Sender<deskkit_connect::LiveUpdate>,
    rx: &mpsc::Receiver<deskkit_connect::LiveUpdate>,
) {
    for (path, account, service) in [
        ("ai/login?claude", Account::Ai("claude"), "claude"),
        ("ai/login?gemini", Account::Ai("gemini"), "gemini"),
        (" ai/login? claude ", Account::Ai("claude"), "claude"),
    ] {
        assert_eq!(accounts::notice_required(path), Some(service));
        assert!(deskkit_connect::dispatch(path, ctx, tx), "路徑仍然認得");
        let refused = AiRequest::SignIn {
            notice_accepted: false,
        };
        accounts::dispatch_ai_when_idle(account, refused, ctx, tx);
        assert!(!accounts::ai_busy(), "{path}");
        assert!(!accounts::sign_in_active(true), "{path}");
    }
    assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    // 其他服務、更新與登出不需要說明
    for path in [
        "ai/login?codex",
        "ai/login?openrouter",
        "ai/fetch",
        "ai/logout?claude",
    ] {
        assert_eq!(accounts::notice_required(path), None, "{path}");
    }
}

/// 目錄裡的每一個 AI 服務：登出後，憑證與整併備份裡的副本都不在了，其他服務的不受影響。
fn every_ai_service_is_signed_out_everywhere(
    ctx: &ActionContext<'_>,
    tx: &mpsc::Sender<deskkit_connect::LiveUpdate>,
    rx: &mpsc::Receiver<deskkit_connect::LiveUpdate>,
) {
    let services: Vec<&str> = deskkit_common::account_services::groups()
        .iter()
        .filter(|g| g.package == ctx.widget_id)
        .flat_map(|g| g.services)
        .map(|s| s.id)
        .collect();
    assert!(services.len() >= 4, "{services:?}");
    let path = |base: &str, service: &str| {
        ctx.data_dir
            .join(base)
            .join("secrets")
            .join(format!("ai-{service}.bin"))
    };
    let bases = ["", "backups/b1", "backups/b1/superseded/abc", "backups/b2"];
    for base in bases {
        for service in &services {
            std::fs::create_dir_all(path(base, service).parent().expect("parent")).expect("dir");
            std::fs::write(path(base, service), "fake").expect("file");
        }
    }
    for (done, service) in services.iter().enumerate() {
        let account = Account::from_service(service).expect("account");
        while rx.try_recv().is_ok() {}
        accounts::dispatch_ai_when_idle(account, AiRequest::SignOut, ctx, tx);
        rx.recv_timeout(Duration::from_secs(20)).expect("update");
        let deadline = Instant::now() + Duration::from_secs(20);
        while accounts::ai_busy() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        for base in bases {
            assert!(!path(base, service).exists(), "{base}/{service}");
            for other in &services[done + 1..] {
                assert!(path(base, other).exists(), "{base}/{other}");
            }
        }
    }
}

#[test]
fn signing_out_removes_only_that_credential() {
    let dir = std::env::temp_dir().join(format!("deskkit-sign-out-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let secrets = dir.join("secrets");
    std::fs::create_dir_all(&secrets).expect("dir");
    // 假的密文：只看檔案有沒有被刪除
    for name in ["ai-claude.bin", "ai-openrouter.bin"] {
        std::fs::write(secrets.join(name), "fake").expect("file");
    }
    let package = "com.deskkit.ai-usage";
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
    accounts::dispatch_ai_when_idle(Account::Ai("claude"), AiRequest::SignOut, &ctx, &tx);
    rx.recv_timeout(Duration::from_secs(20)).expect("update");
    let deadline = Instant::now() + Duration::from_secs(20);
    while accounts::ai_busy() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = accounts::revision();
    refused_without_the_notice(&ctx, &tx, &rx);
    assert_eq!(
        accounts::state(Account::Ai("claude"), package, &dir),
        AccountState::NotLinked
    );
    assert!(!secrets.join("ai-claude.bin").exists());
    assert!(secrets.join("ai-openrouter.bin").exists());
    every_ai_service_is_signed_out_everywhere(&ctx, &tx, &rx);
    let _ = std::fs::remove_dir_all(&dir);
}
