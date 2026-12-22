//! 經既有動作路徑登出（獨立的測試程序：AI 帳號的工作整個程式同時只有一個，與單元測試分開才不會互搶）。

use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use deskkit_connect::ActionContext;
use deskkit_connect::accounts::{self, Account, AccountState};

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
    accounts::dispatch_ai_when_idle(Account::AiClaude, true, &ctx, &tx);
    rx.recv_timeout(Duration::from_secs(20)).expect("update");
    let deadline = Instant::now() + Duration::from_secs(20);
    while accounts::ai_busy() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = accounts::revision();
    assert_eq!(
        accounts::state(Account::AiClaude, package, &dir),
        AccountState::NotLinked
    );
    assert!(!secrets.join("ai-claude.bin").exists());
    assert!(secrets.join("ai-openrouter.bin").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
