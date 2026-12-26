use std::path::PathBuf;

use super::*;

const TIME: &str = "com.deskkit.time";
const FOCUS: &str = "com.deskkit.focus";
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

/// 官方行事曆與待辦套件的登錄表（`.cwasm` 是假的：這裡不執行小工具）。
fn official_registry(dir: &Path) -> PackageRegistry {
    let widgets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../widgets");
    for (id, folder) in [(TIME, "widget-time"), (FOCUS, "widget-focus")] {
        let package = dir.join("bundled").join(id);
        std::fs::create_dir_all(&package).expect("dir");
        std::fs::copy(
            widgets.join(folder).join("manifest.toml"),
            package.join("manifest.toml"),
        )
        .expect("manifest");
        std::fs::write(package.join("widget.cwasm"), "cwasm").expect("cwasm");
    }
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
        path: None,
        secret: None,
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
            // AI 服務一律有路徑；貼上金鑰與只有官方程式的服務由連結層拒絕
            assert_eq!(account.connect_action().is_some(), ai || service.sign_in);
            // 說明的表格與連結層的關卡看的是同一份資料
            let required = account
                .connect_action()
                .and_then(|p| link::notice_required(&p));
            // 這個版本沒有登入流程的服務，連結層直接拒絕，不必說明
            let available = account.sign_in_available(&std::collections::BTreeMap::new());
            let expected = service.notice.map(|_| service.id);
            assert_eq!(required, expected.filter(|_| !ai || available));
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
    for path in ["ai/login?openrouter", "ai/fetch", "todo/sync"] {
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

/// 設定檔裡 `key` 的原始值（含引號）。
fn stored(folder: &Path, name: &str, key: &str) -> Option<String> {
    let raw = std::fs::read_to_string(folder.join(name)).expect(name);
    raw.lines()
        .find_map(|line| line.strip_prefix(&format!("{key} = ")).map(str::to_string))
}

fn is_encrypted(value: Option<String>) -> bool {
    value.is_some_and(|v| v.starts_with("\"dpapi:v1:"))
}

/// 以官方設定存兩次（`.bak` 裡也有機密），再複製一個；回傳設定、複製品的實例鍵與資料夾。
fn saved_and_duplicated(
    dir: &Path,
    registry: &PackageRegistry,
    package: &str,
    settings: &[(&str, &str)],
) -> (
    BTreeMap<String, String>,
    String,
    crate::removal::RemovalPaths,
) {
    use crate::instances::{InstanceAdder, ReservedKeys};
    let configs = dir.join("configs");
    let paths = crate::removal::RemovalPaths {
        user_packages_dir: dir.join("packages"),
        configs_dir: configs.clone(),
        data_root: dir.join("widget-data"),
        trust_path: dir.join("trust.json"),
    };
    let manifest = &registry.get(package).expect("package").manifest;
    let mut values = manifest.default_config_map();
    for (key, value) in settings {
        values.insert((*key).to_string(), (*value).to_string());
    }
    crate::save_widget_config_dpapi(&configs, package, &values).expect("save");
    values.insert("test_marker".to_string(), "second".to_string());
    crate::save_widget_config_dpapi(&configs, package, &values).expect("save");
    let mut persisted = deskkit_desktop::PersistedLayout {
        enabled_widgets: vec![package.to_string()],
        ..Default::default()
    };
    let copy = InstanceAdder {
        registry,
        paths: &paths,
        reserved: ReservedKeys::collect(&[package.to_string()], &[], &paths),
    }
    .duplicate(&mut persisted, package)
    .expect("copy");
    (values, copy, paths)
}

/// 複製行事曆會帶走訂閱與使用者自己的 Google 用戶端，保護與原本相同。中斷 Google 帳號不影響它們
/// （沒有地方可以重新輸入），解除安裝才全部刪除。
#[test]
fn a_copied_calendar_keeps_its_own_google_client_until_uninstalled() {
    let _turn = LINK_STATE.lock();
    let dir = temp("client");
    let configs = dir.join("configs");
    let registry = official_registry(&dir);
    let feed = "https://example.com/private-feed.ics";
    let settings = [
        ("google_client_id", "id-1.apps"),
        ("google_client_secret", "shh-secret"),
        ("ics_url", feed),
    ];
    let (_, copy, paths) = saved_and_duplicated(&dir, &registry, TIME, &settings);
    let manifest = &registry.get(TIME).expect("package").manifest;
    let files = [
        format!("{TIME}.toml"),
        format!("{TIME}.toml.bak"),
        format!("{copy}.toml"),
    ];
    for name in &files {
        for key in ["google_client_secret", "ics_url"] {
            assert!(is_encrypted(stored(&configs, name, key)), "{name} {key}");
        }
    }
    clear_for_action(&configs, TIME, "calendar/disconnect?google");
    for key in [TIME, copy.as_str()] {
        let left = load_widget_config_dpapi(&configs, manifest, key);
        for (name, value) in settings {
            assert_eq!(left[name], value, "{key} {name}");
        }
        assert!(Account::CalendarGoogle.sign_in_available(&left), "{key}");
    }
    crate::removal::purge_widget_user_data(TIME, &paths);
    let left: Vec<_> = std::fs::read_dir(&configs)
        .expect("configs")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(left.is_empty(), "{left:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 中斷 iCloud：複製品、`.bak`、移除後保留的與整併備份裡的帳號密碼都清空，其他設定與小工具不受影響。
#[test]
fn disconnecting_clears_the_saved_password_in_every_copy() {
    let _turn = LINK_STATE.lock();
    let dir = temp("copies");
    let configs = dir.join("configs");
    let registry = official_registry(&dir);
    let settings = [
        ("apple_id", "me@example.com"),
        ("apple_app_password", "abcd-secret"),
        ("google_client_secret", "shh-secret"),
    ];
    let (values, copy, _) = saved_and_duplicated(&dir, &registry, FOCUS, &settings);
    let backup = dir.join("backups/before-widget-merge-1/configs");
    let superseded = dir.join("backups/before-widget-merge-1/superseded/abc/configs");
    let source = configs.join(format!("{FOCUS}.toml"));
    let kept = "com.deskkit.focus#7.toml";
    let other = "com.example.other.toml";
    for (folder, name) in [
        (&configs, kept),
        (&backup, "com.deskkit.notes-todo.toml"),
        (&superseded, "com.deskkit.focus.toml"),
        (&configs, other),
    ] {
        std::fs::create_dir_all(folder).expect("dir");
        std::fs::copy(&source, folder.join(name)).expect("copy");
    }
    let (main, bak, copied) = (
        format!("{FOCUS}.toml"),
        format!("{FOCUS}.toml.bak"),
        format!("{copy}.toml"),
    );
    let all = [
        (&configs, main.as_str()),
        (&configs, bak.as_str()),
        (&configs, copied.as_str()),
        (&configs, kept),
        (&backup, "com.deskkit.notes-todo.toml"),
        (&superseded, "com.deskkit.focus.toml"),
    ];
    let password = |folder: &Path, name: &str| stored(folder, name, "apple_app_password");
    // 中斷別的帳號不影響
    clear_for_action(&configs, FOCUS, "todo/disconnect?google");
    for (folder, name) in all {
        assert!(is_encrypted(password(folder, name)), "{name}");
    }
    clear_for_action(&configs, FOCUS, "todo/disconnect?apple");
    for (folder, name) in all {
        for key in ["apple_id", "apple_app_password"] {
            assert_eq!(stored(folder, name, key).as_deref(), Some("\"\""), "{name}");
        }
        assert!(
            is_encrypted(stored(folder, name, "google_client_secret")),
            "{name}"
        );
    }
    assert!(is_encrypted(password(&configs, other)));

    // 設定頁不知道剛才的清除，送回舊值時不會寫回去
    let mut stale = values.clone();
    keep_cleared(&configs, &copy, &mut stale);
    assert!(stale["apple_id"].is_empty() && stale["apple_app_password"].is_empty());
    assert_eq!(stale["google_client_secret"], "shh-secret");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 整併還沒收尾時不改動備份（內容要用來確認與補回）；先記下來，收尾後的啟動再清除。
#[test]
fn unfinished_migration_backups_are_cleared_after_it_finishes() {
    let _turn = LINK_STATE.lock();
    let dir = temp("unfinished");
    let backup = dir.join("backups/b1/configs");
    std::fs::create_dir_all(&backup).expect("dir");
    let values = BTreeMap::from([("apple_app_password".to_string(), "s".to_string())]);
    crate::save_widget_config_dpapi(&backup, "com.deskkit.notes-todo", &values).expect("save");
    let name = "com.deskkit.notes-todo.toml";
    let before = std::fs::read(backup.join(name)).expect("backup");
    let journal = dir.join(crate::package_migration::JOURNAL_FILE);
    let folder = journal.parent().expect("parent");
    std::fs::create_dir_all(folder).expect("dir");
    std::fs::write(&journal, "{}").expect("journal");
    for _ in 0..2 {
        clear_for_action(&dir.join("configs"), FOCUS, "todo/disconnect?apple");
    }
    // 下次啟動仍未收尾：維持原樣，繼續等
    finish_deferred(&dir);
    assert_eq!(std::fs::read(backup.join(name)).expect("backup"), before);
    std::fs::remove_file(&journal).expect("journal");
    finish_deferred(&dir);
    assert_eq!(
        stored(&backup, name, "apple_app_password").as_deref(),
        Some("\"\"")
    );
    assert!(!folder.exists(), "清除後不留下記錄");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 只有使用者點擊的更新才算「立即更新」；小工具自己寫的標記不算，其他動作不變。
#[test]
fn only_a_click_counts_as_an_update_now() {
    let uri = |text: &str| HostActionRequest::OpenUri(text.to_string());
    let plain = "deskkit-action://ai/fetch";
    let now = "deskkit-action://ai/fetch?now";
    for asked in [plain, now] {
        assert_eq!(mark_user_fetch(&uri(asked), true), uri(now));
        assert_eq!(mark_user_fetch(&uri(asked), false), uri(plain));
    }
    for other in [
        "deskkit-action://ai/login?kimi",
        "https://example.com/ai/fetch",
    ] {
        assert_eq!(mark_user_fetch(&uri(other), true), uri(other));
    }
    assert_eq!(sync_path(AI), Some(("ai/fetch?now", true)));
    assert_eq!(sync_path(TIME), Some(("calendar/sync", false)));
}

/// 卡片在輸入金鑰的途中被移除：說明原因，不會停在「正在檢查」。
#[test]
fn a_key_for_a_card_that_is_gone_is_refused() {
    let _turn = LINK_STATE.lock();
    let dir = temp("key-gone");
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
    let before = link::key_check().map_or(0, |c| c.id);
    let mut add = command(AI, Some("deepseek"), ManagerAccountAction::AddKey);
    add.secret = Some(deskkit_common::SecretText::new("sk-KEYSECRET".to_string()));
    desk.command(&add, &env);
    let (_, view) = desk.query(0, &env).expect("view");
    let check = view.key_check.expect("answer");
    assert!(check.id > before && check.service == "deepseek");
    assert!(matches!(check.state, ManagerKeyState::Refused(text) if !text.contains("KEYSECRET")));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 情境與匯出的版面檔都不含金鑰：它只在憑證資料夾裡；就算有人把它寫進設定檔，也不會被帶走。
#[test]
fn scenes_and_exported_layouts_never_contain_a_key() {
    use crate::scenes::{CaptureEnv, capture_desktop};
    use deskkit_desktop::layout_bundle::{self, BundleAppearance};
    const KEY: &str = "sk-KEYSECRET0123456789";
    let dir = temp("key-export");
    let configs = dir.join("configs");
    let package = dir.join("bundled").join(AI);
    std::fs::create_dir_all(&package).expect("dir");
    let widget = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../widgets/widget-ai-usage");
    let manifest = package.join("manifest.toml");
    std::fs::copy(widget.join("manifest.toml"), manifest).expect("manifest");
    std::fs::write(package.join("widget.cwasm"), "cwasm").expect("cwasm");
    let registry = PackageRegistry::discover(&[(dir.join("bundled"), PackageSource::Bundled)]);
    assert!(registry.get(AI).is_some());
    std::fs::create_dir_all(dir.join("secrets")).expect("dir");
    std::fs::write(dir.join("secrets/ai-deepseek.bin"), KEY).expect("secret");
    // 不該出現的內容：每一種寫法都放進設定檔
    let values = [
        ("show_deepseek", "false"),
        ("api_key", KEY),
        ("deepseek_key", KEY),
    ];
    let values = values.map(|(k, v)| (k.to_string(), v.to_string())).into();
    deskkit_common::widget_config::save_widget_config(&configs, AI, &values).expect("config");
    let persisted = deskkit_desktop::PersistedLayout {
        enabled_widgets: vec![AI.to_string()],
        ..deskkit_desktop::PersistedLayout::default()
    };
    let env = CaptureEnv {
        persisted: &persisted,
        monitor_fp: "one",
        monitors: &[],
        widgets: &[],
        registry: &registry,
        configs_dir: &configs,
    };
    let scene = capture_desktop(&env, None);
    // 一般的設定有帶走，所以確實讀過設定檔
    let kept = scene.instances[0].config.get("show_deepseek");
    assert_eq!(kept.map(String::as_str), Some("false"));
    let saved = serde_json::to_string(&scene).expect("scene");
    let look = BundleAppearance::from_layout(&persisted);
    let bundle = layout_bundle::build_bundle("x", "1.0.0", scene, look);
    let exported = serde_json::to_string(&bundle).expect("bundle");
    for text in [saved, exported] {
        assert!(
            !text.contains("KEYSECRET") && !text.contains("secrets"),
            "{text}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
