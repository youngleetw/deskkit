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
            assert_eq!(account.connect_action().is_some(), service.sign_in);
            // 說明的表格與連結層的關卡看的是同一份資料
            let required = account
                .connect_action()
                .and_then(|p| link::notice_required(&p));
            assert_eq!(required, service.notice.map(|_| service.id));
        }
    }
    assert_eq!(seen.len(), Account::all().count());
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
    // 這個版本沒有用戶端：連結層不會開瀏覽器，直接回報原因
    if Account::CalendarMicrosoft.sign_in_available(&BTreeMap::new()) {
        return; // 有內建用戶端的建置會真的開啟瀏覽器
    }
    desk.command(
        &command(
            TIME,
            Some("calendar_microsoft"),
            ManagerAccountAction::SignIn {
                notice_accepted: false,
            },
        ),
        &env,
    );
    rx.recv_timeout(Duration::from_secs(20)).expect("reply");
    std::thread::sleep(Duration::from_millis(100));
    let (_, view) = desk.query(0, &env).expect("view");
    let notice = view.notice.expect("notice");
    assert_eq!(notice.failed_service.as_deref(), Some("calendar_microsoft"));
    assert!(notice.text.contains("沒有提供"), "{}", notice.text);
    desk.command(&command(TIME, None, ManagerAccountAction::Sync), &env);
    let (_, view) = desk.query(0, &env).expect("view");
    assert_eq!(view.notice, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn risky_sign_ins_only_open_the_page_until_the_user_continues() {
    let _turn = LINK_STATE.lock();
    let dir = temp("gate");
    let configs = dir.join("configs");
    let registry = official_registry(&dir);
    let (tx, rx) = mpsc::channel();
    let env = AccountEnv {
        widgets: &[],
        registry: &registry,
        configs_dir: &configs,
        tx: &tx,
    };
    for service in ["claude", "gemini"] {
        // 卡片上的按鈕：只留下「開啟設定頁」的要求
        let path = format!("ai/login?{service}");
        assert_eq!(page_for(&path), Some(Page::Notice(service)));
        request_page("com.deskkit.ai-usage#2", AI, page_for(&path).expect("page"));
        assert_eq!(requested_page().as_deref(), Some("com.deskkit.ai-usage#2"));
        let mut desk = AccountDesk::default();
        let (version, view) = desk.query(0, &env).expect("view");
        let page = view.page.expect("page");
        assert_eq!(page.instance_key, "com.deskkit.ai-usage#2");
        assert_eq!(page.service.as_deref(), Some(service));
        assert_eq!(requested_page(), None, "只處理一次");
        assert!(desk.query(version, &env).is_none());
        // 設定頁沒有附上「已看過說明」：同樣只顯示說明
        let unread = ManagerAccountAction::SignIn {
            notice_accepted: false,
        };
        desk.command(&command(AI, Some(service), unread), &env);
        let (_, view) = desk.query(version, &env).expect("view");
        assert!(view.page.expect("page").id > page.id);
        assert!(view.signing_in.is_empty() && view.statuses.is_empty());
        assert!(!link::ai_busy());
    }
    assert!(rx.try_recv().is_err());
    // 其他服務與動作照舊
    for path in [
        "ai/login?codex",
        "ai/login?openrouter",
        "ai/fetch",
        "todo/sync",
    ] {
        assert_eq!(page_for(path), None, "{path}");
    }
    // 「新增帳號」按鈕；其他套件不能開啟
    assert_eq!(page_for("ai/accounts"), Some(Page::Add));
    request_page(TIME, TIME, Page::Add);
    assert_eq!(requested_page(), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn services_are_offered_only_with_a_client() {
    let _turn = LINK_STATE.lock();
    let dir = temp("offers");
    let configs = dir.join("configs");
    let registry = official_registry(&dir);
    let (tx, _rx) = mpsc::channel();
    let env = AccountEnv {
        widgets: &[],
        registry: &registry,
        configs_dir: &configs,
        tx: &tx,
    };
    let offered = || env.offers().into_iter().find(|o| o.instance_key == TIME);
    let built_in = Account::CalendarGoogle.sign_in_available(&BTreeMap::new());
    let google = |o: &ManagerAccountOffers| o.services.iter().any(|s| s == "calendar_google");
    assert_eq!(offered().as_ref().map(google), Some(built_in));
    // 舊版填過的值繼續有效
    let saved = BTreeMap::from([
        ("google_client_id".to_string(), "id".to_string()),
        ("google_client_secret".to_string(), "secret".to_string()),
    ]);
    crate::save_widget_config_dpapi(&configs, TIME, &saved).expect("save");
    assert_eq!(offered().as_ref().map(google), Some(true));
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

/// 複製有訂閱與 Google 用戶端密鑰的行事曆，再中斷連結：複製品的保護與原本相同，密鑰從每一份清除。
#[test]
#[allow(clippy::too_many_lines)]
fn disconnecting_clears_the_secret_in_every_copy() {
    use crate::instances::{InstanceAdder, ReservedKeys};
    use crate::removal::RemovalPaths;

    let _turn = LINK_STATE.lock();
    let dir = temp("copies");
    let configs = dir.join("configs");
    let registry = official_registry(&dir);
    let paths = RemovalPaths {
        user_packages_dir: dir.join("packages"),
        configs_dir: configs.clone(),
        data_root: dir.join("widget-data"),
        trust_path: dir.join("trust.json"),
    };
    let mut persisted = deskkit_desktop::PersistedLayout {
        enabled_widgets: vec![TIME.to_string()],
        ..Default::default()
    };
    let feed = "https://example.com/private-feed.ics";
    let manifest = registry.get(TIME).expect("package").manifest.clone();
    let mut values = manifest.default_config_map();
    for (key, value) in [
        ("google_client_id", "id-1.apps"),
        ("google_client_secret", "shh-secret"),
        ("ics_url", feed),
    ] {
        values.insert(key.to_string(), value.to_string());
    }
    // 存兩次：`.bak` 裡也有密鑰
    crate::save_widget_config_dpapi(&configs, TIME, &values).expect("save");
    values.insert("show_events".to_string(), "false".to_string());
    crate::save_widget_config_dpapi(&configs, TIME, &values).expect("save");

    let copy = InstanceAdder {
        registry: &registry,
        paths: &paths,
        reserved: ReservedKeys::collect(&[TIME.to_string()], &[], &paths),
    }
    .duplicate(&mut persisted, TIME)
    .expect("copy");
    let load = |configs: &Path, key: &str| load_widget_config_dpapi(configs, &manifest, key);
    let raw = |configs: &Path, name: &str| std::fs::read_to_string(configs.join(name)).expect(name);
    assert_eq!(load(&configs, &copy), load(&configs, TIME));
    assert_eq!(load(&configs, &copy)["ics_url"], feed);

    // 移除後保留的實例、整併備份裡的舊套件，以及不相干的小工具
    let backup = dir.join("backups/before-widget-merge-1/configs");
    let superseded = dir.join("backups/before-widget-merge-1/superseded/abc/configs");
    let source = configs.join(format!("{TIME}.toml"));
    for (folder, name) in [
        (&configs, "com.deskkit.time#7.toml"),
        (&backup, "com.deskkit.calendar.toml"),
        (&superseded, "com.deskkit.time.toml"),
        (&configs, "com.example.other.toml"),
    ] {
        std::fs::create_dir_all(folder).expect("dir");
        std::fs::copy(&source, folder.join(name)).expect("copy");
    }
    let bak = format!("{TIME}.toml.bak");
    let copy_file = format!("{copy}.toml");
    let all = [
        (&configs, "com.deskkit.time.toml"),
        (&configs, bak.as_str()),
        (&configs, copy_file.as_str()),
        (&configs, "com.deskkit.time#7.toml"),
        (&backup, "com.deskkit.calendar.toml"),
        (&superseded, "com.deskkit.time.toml"),
    ];
    let stored_secret = |folder: &Path, name: &str| {
        raw(folder, name)
            .lines()
            .find_map(|line| line.strip_prefix("google_client_secret = "))
            .map(str::to_string)
    };
    for (folder, name) in all {
        let text = raw(folder, name);
        assert!(
            !text.contains("shh-secret") && !text.contains("private-feed"),
            "{name}"
        );
        assert!(
            stored_secret(folder, name).is_some_and(|s| s.starts_with("\"dpapi:v1:")),
            "{name}"
        );
    }

    // 中斷別的帳號不影響；中斷 Google 後每一份都清空，訂閱留著
    clear_for_action(&configs, TIME, "calendar/disconnect?microsoft");
    assert_eq!(load(&configs, &copy)["google_client_secret"], "shh-secret");
    clear_for_action(&configs, TIME, "calendar/disconnect?google");
    for (folder, name) in all {
        assert_eq!(
            stored_secret(folder, name).as_deref(),
            Some("\"\""),
            "{name}"
        );
    }
    for key in [TIME, copy.as_str()] {
        let left = load(&configs, key);
        assert_eq!(left["ics_url"], feed);
        assert_eq!(left["google_client_id"], "id-1.apps");
        assert_eq!(left["show_events"], "false");
    }
    assert!(stored_secret(&configs, "com.example.other.toml").is_some_and(|s| s.len() > 4));

    // 設定頁不知道剛才的清除，送回舊值時不會寫回去
    let mut stale = values.clone();
    keep_cleared(&configs, &copy, &mut stale);
    assert_eq!(stale["google_client_secret"], "");
    assert_eq!(stale["ics_url"], feed);

    // 解除安裝：每一份設定都刪除
    crate::removal::purge_widget_user_data(TIME, &paths);
    let left: Vec<_> = std::fs::read_dir(&configs)
        .expect("configs")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(TIME))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 整併還沒收尾時不改動備份（內容要用來確認與補回）。
#[test]
fn unfinished_migration_backups_are_left_alone() {
    let _turn = LINK_STATE.lock();
    let dir = temp("unfinished");
    let backup = dir.join("backups/b1/configs");
    std::fs::create_dir_all(&backup).expect("dir");
    let values = BTreeMap::from([("google_client_secret".to_string(), "s".to_string())]);
    crate::save_widget_config_dpapi(&backup, "com.deskkit.calendar", &values).expect("save");
    let file = backup.join("com.deskkit.calendar.toml");
    let before = std::fs::read(&file).expect("backup");
    let journal = dir.join(crate::package_migration::JOURNAL_FILE);
    std::fs::create_dir_all(journal.parent().expect("parent")).expect("dir");
    std::fs::write(&journal, "{}").expect("journal");
    clear_for_action(&dir.join("configs"), TIME, "calendar/disconnect?google");
    assert_eq!(std::fs::read(&file).expect("backup"), before);
    std::fs::remove_file(&journal).expect("journal");
    clear_for_action(&dir.join("configs"), TIME, "calendar/disconnect?google");
    assert_ne!(std::fs::read(&file).expect("backup"), before);
    let _ = std::fs::remove_dir_all(&dir);
}
