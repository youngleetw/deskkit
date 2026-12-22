use std::path::PathBuf;

use super::*;

const TIME: &str = "com.deskkit.time";
const AI: &str = "com.deskkit.ai-usage";

/// 連結層的登入進度整個程式共用一份：會登入的測試與檢查「沒有帳號」的測試輪流執行。
static LINK_STATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 暫存資料夾：`configs/` 與 `secrets/`、快取檔都在裡面，不接觸使用者的資料。
fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "deskkit-account-desk-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("configs")).expect("dir");
    dir
}

/// 官方行事曆套件的登錄表（`.cwasm` 是假的：這裡不執行小工具）。
fn official_registry(dir: &Path) -> PackageRegistry {
    let manifest =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../widgets/widget-time/manifest.toml");
    let package = dir.join("bundled").join(TIME);
    std::fs::create_dir_all(&package).expect("dir");
    std::fs::copy(manifest, package.join("manifest.toml")).expect("manifest");
    std::fs::write(package.join("widget.cwasm"), "cwasm").expect("cwasm");
    let registry = PackageRegistry::discover(&[(dir.join("bundled"), PackageSource::Bundled)]);
    assert!(registry.get(TIME).is_some());
    registry
}

fn command(
    package: &str,
    service: Option<&str>,
    action: ManagerAccountAction,
) -> ManagerAccountCommand {
    ManagerAccountCommand {
        instance_key: package.to_string(),
        package: package.to_string(),
        service: service.map(str::to_string),
        action,
    }
}

#[test]
fn every_catalogued_service_maps_to_its_own_account() {
    let mut seen = std::collections::BTreeSet::new();
    for group in account_services::groups() {
        let (_, ai) = sync_path(group.package).expect("sync");
        for service in group.services {
            let account = account_of(service.id).expect(service.id);
            assert!(seen.insert(account), "{}", service.id);
            assert_eq!(account.is_ai(), ai);
            // 只有瀏覽器登入而且等待迴圈能中斷的帳號才提供取消
            assert_eq!(account.can_cancel(), !ai && !service.ask_every_time);
        }
    }
    assert_eq!(seen.len(), Account::ALL.len());
    assert_eq!(account_of("unknown"), None);
}

#[test]
fn stored_credentials_and_cache_changes_reach_the_manager() {
    let _turn = LINK_STATE.lock();
    let dir = temp("view");
    let configs = dir.join("configs");
    let registry = official_registry(&dir);
    let (tx, _rx) = mpsc::channel();
    let env = AccountEnv {
        widgets: &[],
        registry: &registry,
        configs_dir: &configs,
        tx: &tx,
    };
    let mut desk = AccountDesk::default();
    let (version, view) = desk.query(0, &env).expect("first view");
    assert!(view.statuses.is_empty() && view.notice.is_none());
    // 沒有變化：不再回傳內容
    assert!(desk.query(version, &env).is_none());
    // 用量快取檔改變（卡片自己的定時更新）：下一次檢查就重讀；沒有憑證仍然不算已連結
    std::fs::write(dir.join("ai-usage.json"), "{\"claude_status\":\"ok\"}").expect("cache");
    desk.refresh(&env, Instant::now() + CACHE_CHECK_GAP);
    assert!(desk.query(version, &env).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_sign_in_explains_what_is_missing_and_clears_on_the_next_action() {
    let _turn = LINK_STATE.lock();
    let dir = temp("notice");
    let configs = dir.join("configs");
    let registry = official_registry(&dir);
    let (tx, rx) = mpsc::channel();
    let env = AccountEnv {
        widgets: &[],
        registry: &registry,
        configs_dir: &configs,
        tx: &tx,
    };
    let mut desk = AccountDesk::default();
    let _ = desk.query(0, &env);
    // 沒有填用戶端 ID：連結層不會開瀏覽器，直接回報原因
    desk.command(
        &command(
            TIME,
            Some("calendar_microsoft"),
            ManagerAccountAction::SignIn,
        ),
        &env,
    );
    rx.recv_timeout(Duration::from_secs(20)).expect("reply");
    std::thread::sleep(Duration::from_millis(100));
    let (_, view) = desk.query(0, &env).expect("view");
    let notice = view.notice.expect("notice");
    assert_eq!(notice.failed_service.as_deref(), Some("calendar_microsoft"));
    assert!(notice.text.contains("應用程式 ID"), "{}", notice.text);
    desk.command(&command(TIME, None, ManagerAccountAction::Sync), &env);
    let (_, view) = desk.query(0, &env).expect("view");
    assert_eq!(view.notice, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_real_changes_get_a_new_version() {
    let mut desk = AccountDesk::default();
    desk.set_view(ManagerAccountsView::default());
    let version = desk.version;
    desk.set_view(ManagerAccountsView::default());
    assert_eq!(desk.version, version);
    let notice = desk.new_notice(AI, None, "說明".to_string());
    desk.show_notice(Some(notice.clone()));
    assert_eq!(desk.version, version + 1);
    let next = desk.new_notice(AI, None, "說明".to_string());
    assert!(next.id > notice.id);
}

#[test]
fn a_requested_update_ends_when_the_link_layer_reports_or_times_out() {
    let now = Instant::now();
    let mut syncing = Syncing {
        package: "com.test.never-synced".to_string(),
        ai: false,
        count: 0,
        until: now + SYNC_TIMEOUT,
    };
    assert!(!syncing.done(now));
    assert!(syncing.done(now + SYNC_TIMEOUT));
    // 沒有 AI 工作在執行：已經做完了
    syncing.ai = true;
    assert!(syncing.done(now));
}
