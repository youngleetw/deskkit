//! `scenes` 的單元測試：切換計畫、設定合併、連點合併、版面套用與匯入復原。

use super::*;
use deskkit_desktop::layout_bundle::{BundleInstance, BundleMonitor};
use deskkit_desktop::save_layout_atomic;

fn inst(key: &str, size: WidgetSize, col: i32, config: &[(&str, &str)]) -> BundleInstance {
    BundleInstance {
        key: key.to_string(),
        package_version: "1.0.0".into(),
        name: String::new(),
        size,
        monitor_ref: 0,
        col,
        row: 0,
        config: config
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
        local_keys: BTreeSet::new(),
        tone: None,
        font: None,
        category: None,
    }
}

fn content(instances: Vec<BundleInstance>) -> SceneContent {
    SceneContent {
        monitors: vec![BundleMonitor {
            ref_id: 0,
            primary: true,
            cols: 21,
            rows: 11,
            origin_dip: [0, 0],
        }],
        instances,
        stacks: Vec::new(),
    }
}

#[test]
fn plan_switch_splits_keep_add_and_remove() {
    let current = content(vec![
        inst(
            "com.deskkit.clock",
            WidgetSize::Small2x2,
            0,
            &[("use_24h", "true")],
        ),
        inst(
            "com.deskkit.weather",
            WidgetSize::Small2x2,
            2,
            &[("city", "Taipei")],
        ),
        inst("com.deskkit.notes", WidgetSize::Large4x4, 4, &[]),
    ]);
    let target = content(vec![
        inst(
            "com.deskkit.clock",
            WidgetSize::Small2x2,
            10,
            &[("use_24h", "true")],
        ),
        inst(
            "com.deskkit.weather",
            WidgetSize::Medium4x2,
            2,
            &[("city", "Tokyo")],
        ),
        inst(
            "com.deskkit.battery",
            WidgetSize::Small2x2,
            6,
            &[("x", "1")],
        ),
        inst(
            "com.example.missing",
            WidgetSize::Small2x2,
            8,
            &[("y", "2")],
        ),
    ]);
    let installed = |k: &str| !k.starts_with("com.example");
    let plan = plan_switch(&current, &target, &installed);
    assert_eq!(plan.keep_moves, vec!["com.deskkit.clock"]);
    assert_eq!(plan.add, vec!["com.deskkit.weather", "com.deskkit.battery"]);
    let written: Vec<&str> = plan.config_writes.iter().map(|(k, _)| k.as_str()).collect();
    // 時鐘的設定沒變不寫；尚未安裝的不寫
    assert_eq!(written, vec!["com.deskkit.weather", "com.deskkit.battery"]);
}

#[test]
fn config_merge_keeps_the_secrets_already_on_this_pc() {
    let existing: BTreeMap<String, String> = [
        ("api_key", "local-secret"),
        ("calendar_url", "dpapi:v1:local"),
        ("city", "Taipei"),
    ]
    .iter()
    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
    .collect();
    let incoming: BTreeMap<String, String> = [
        ("api_key", "imported-secret"),
        ("token", "dpapi:v1:foreign"),
        ("city", "Tokyo"),
        ("units", "metric"),
    ]
    .iter()
    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
    .collect();
    let merged = merge_scene_config(&existing, &incoming);
    assert_eq!(merged["api_key"], "local-secret");
    assert_eq!(merged["calendar_url"], "dpapi:v1:local");
    assert_eq!(merged["city"], "Tokyo");
    assert_eq!(merged["units"], "metric");
    assert!(!merged.contains_key("token"));
}

#[test]
fn switch_queue_keeps_only_the_latest_click() {
    let mut queue = SceneSwitchQueue::default();
    queue.request("scene-1");
    queue.request("scene-2");
    queue.request("scene-3");
    assert!(queue.has_pending());
    assert_eq!(queue.take_ready(false), None, "桌面還在動時不取出");
    assert_eq!(queue.take_ready(true).as_deref(), Some("scene-3"));
    assert_eq!(queue.take_ready(true), None);
}

#[test]
fn applying_content_rewrites_the_scene_parts_of_the_layout() {
    let mut persisted = PersistedLayout {
        enabled_widgets: vec!["com.deskkit.notes".into()],
        removed_bundled: vec!["com.deskkit.clock".into(), "com.deskkit.stocks".into()],
        onboarding_completed: true,
        ..PersistedLayout::default()
    };
    let mut clock = inst("com.deskkit.clock", WidgetSize::Small2x2, 3, &[]);
    clock.font = Some(String::new());
    clock.tone = Some(WidgetToneConfig::default());
    let target = content(vec![clock]);
    let remap = layout_bundle::remap_content(&target, &[], &[]);
    apply_content_to_layout(&mut persisted, "fp", &target, &remap);
    assert_eq!(
        persisted.removed_bundled,
        vec!["com.deskkit.clock", "com.deskkit.stocks"],
        "切換情境不會把移除過的小工具裝回來"
    );
    assert_eq!(persisted.enabled_widgets, vec!["com.deskkit.clock"]);
    assert_eq!(
        persisted
            .widget_fonts
            .get("com.deskkit.clock")
            .map(String::as_str),
        Some("")
    );
    assert!(persisted.widget_tones.contains_key("com.deskkit.clock"));
    assert!(persisted.onboarding_completed, "匯入不清除引導標記");
}

#[test]
fn undoing_an_import_restores_a_byte_identical_layout_and_configs() {
    let root = std::env::temp_dir().join(format!(
        "deskkit-scenes-undo-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("dir");
    let layout_path = root.join("layout.json");
    let mut persisted = PersistedLayout {
        enabled_widgets: vec!["com.deskkit.notes".into(), "com.deskkit.weather#2".into()],
        ..PersistedLayout::default()
    };
    persisted
        .widget_sizes
        .insert("com.deskkit.notes".into(), WidgetSize::Large4x4);
    persisted
        .widget_fonts
        .insert("com.deskkit.notes".into(), "Inter".into());
    save_layout_atomic(&layout_path, &persisted).expect("save");
    let before = fs::read(&layout_path).expect("read");

    // 匯入前保留的狀態
    let snapshot = persisted.clone();
    let existing_cfg = root.join("com.deskkit.notes.toml");
    fs::write(
        &existing_cfg,
        b"[values]\ncity = \"A\"\n# deskkit-config-end\n",
    )
    .expect("cfg");
    let new_cfg = root.join("com.deskkit.clock.toml");
    let configs = vec![
        (existing_cfg.clone(), fs::read(&existing_cfg).ok()),
        (new_cfg.clone(), None),
    ];

    // 匯入改寫版面與設定檔
    let target = content(vec![inst(
        "com.deskkit.clock",
        WidgetSize::Small2x2,
        1,
        &[],
    )]);
    let remap = layout_bundle::remap_content(&target, &[], &[]);
    apply_content_to_layout(&mut persisted, "fp", &target, &remap);
    persisted.theme = ThemeMode::Light;
    save_layout_atomic(&layout_path, &persisted).expect("save import");
    fs::write(&existing_cfg, b"changed").expect("cfg");
    fs::write(&new_cfg, b"new").expect("cfg");
    assert_ne!(fs::read(&layout_path).expect("read"), before);

    // 復原
    persisted = snapshot;
    writer::restore_config_files(&configs);
    save_layout_atomic(&layout_path, &persisted).expect("save undo");
    assert_eq!(fs::read(&layout_path).expect("read"), before);
    assert_eq!(
        fs::read(&existing_cfg).expect("cfg"),
        b"[values]\ncity = \"A\"\n# deskkit-config-end\n"
    );
    assert!(!new_cfg.exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn layout_digest_tracks_scene_relevant_changes_only() {
    let mut persisted = PersistedLayout::default();
    persisted.monitor_layouts.insert(
        "fp".into(),
        vec![WidgetPlacement {
            stem: "com.deskkit.clock".into(),
            size: WidgetSize::Small2x2,
            monitor_device: String::new(),
            grid_col: 0,
            grid_row: 0,
        }],
    );
    let a = layout_digest(&persisted, "fp");
    persisted.locked = true;
    persisted.manager_window_dip = Some([800, 600]);
    assert_eq!(
        layout_digest(&persisted, "fp"),
        a,
        "鎖定與視窗大小不屬於情境"
    );
    if let Some(list) = persisted.monitor_layouts.get_mut("fp") {
        list[0].grid_col = 3;
    }
    assert_ne!(layout_digest(&persisted, "fp"), a);
}

#[test]
fn default_export_name_uses_the_local_date() {
    // 2023-11-14T22:13:20Z，台北（UTC+8）已是 11 月 15 日
    assert_eq!(
        default_export_file_name(1_700_000_000, 480),
        "DeskKit 版面 2023-11-15.deskkitlayout"
    );
    assert_eq!(
        default_export_file_name(1_700_000_000, 0),
        "DeskKit 版面 2023-11-14.deskkitlayout"
    );
    assert_eq!(civil_from_days(0), (1970, 1, 1));
    assert_eq!(civil_from_days(-1), (1969, 12, 31));
}

#[test]
fn scene_host_view_is_versioned_and_keeps_scene_instance_data() {
    let mut file = SceneFile::default();
    let id = file
        .add(
            "工作",
            content(vec![inst(
                "com.deskkit.weather#3",
                WidgetSize::Small2x2,
                0,
                &[],
            )]),
        )
        .expect("add");
    file.active = Some(id);
    let mut host = SceneHost::with_file(file, std::env::temp_dir().join("unused-scenes.json"));
    let view = host.view(0).expect("first query");
    assert_eq!(view.scenes.len(), 1);
    assert!(view.scenes[0].active);
    assert_eq!(view.scenes[0].widget_count, 1);
    assert!(host.view(view.revision).is_none(), "沒變時不複製");
    // 其他情境用到的額外實例不可被啟動清理刪掉
    let keep = host.keep_keys(&["com.deskkit.clock".to_string()]);
    assert!(keep.iter().any(|k| k == "com.deskkit.weather#3"));
    assert_eq!(host.tray_items(), (vec!["工作".to_string()], Some(0)));
}

#[test]
fn a_fresh_manager_window_never_replays_an_old_message() {
    let mut host = SceneHost::with_file(
        SceneFile::default(),
        std::env::temp_dir().join("unused-scenes.json"),
    );
    // 一則早已過期的訊息（管理中心當時沒開）：之後才開啟的管理中心不會看到
    host.banner("舊的訊息");
    if let Some(m) = host.message.as_mut() {
        m.posted = Instant::now()
            .checked_sub(BANNER_TTL + Duration::from_secs(1))
            .unwrap_or(m.posted);
    }
    let view = host.view(0).expect("first query");
    assert!(view.message.is_none(), "過期的訊息不送");
    // 新的訊息只送一次：第二個（新開的）管理中心不會重播
    host.banner("新的訊息");
    let first = host.view(0).expect("query");
    assert!(first.message.is_some());
    let second = host.view(0).expect("query again");
    assert!(second.message.is_none(), "訊息只送一次");
}

#[test]
fn undo_capsules_expire_with_the_host() {
    let mut file = SceneFile::default();
    let id = file.add("工作", content(Vec::new())).expect("add");
    file.active = Some(id.clone());
    let mut host = SceneHost::with_file(file, std::env::temp_dir().join("unused-scenes.json"));
    host.delete(&id);
    let view = host.view(0).expect("view");
    assert!(view.can_undo_delete);
    let later = Instant::now() + UNDO_REMOVAL_WINDOW + Duration::from_secs(1);
    host.expire_undos(later);
    let view = host.view(view.revision).expect("revision bumped on expiry");
    assert!(!view.can_undo_delete, "逾時後宿主不能再復原，膠囊收起");
}

#[test]
fn undoing_the_delete_of_the_active_scene_makes_it_active_again() {
    let mut file = SceneFile::default();
    let id = file.add("工作", content(Vec::new())).expect("add");
    file.active = Some(id.clone());
    let mut host = SceneHost::with_file(file, std::env::temp_dir().join("unused-scenes.json"));
    host.delete(&id);
    assert_eq!(host.file.active, None);
    host.undo_delete();
    assert_eq!(host.file.active.as_deref(), Some(id.as_str()));
    // 匯入前作用中的情境之後被刪除：復原匯入不指向不存在的情境
    let mut file = SceneFile::default();
    let kept = file.add("居家", content(Vec::new())).expect("add");
    assert_eq!(
        restorable_active(&file, Some(kept.clone())).as_deref(),
        Some(kept.as_str())
    );
    assert_eq!(restorable_active(&file, Some("scene-gone".into())), None);
}

#[test]
fn missing_widgets_are_named_three_at_most() {
    let names = |n: usize| -> Vec<String> { (1..=n).map(|i| format!("小工具{i}")).collect() };
    assert_eq!(
        missing_sentence(&names(1)),
        "有 1 個小工具尚未安裝：小工具1。"
    );
    assert_eq!(
        missing_sentence(&names(3)),
        "有 3 個小工具尚未安裝：小工具1、小工具2、小工具3。"
    );
    assert_eq!(
        missing_sentence(&names(5)),
        "小工具1、小工具2、小工具3等 5 個小工具尚未安裝。"
    );
    // 名稱來自版面檔；沒有名稱時用套件 ID；同一個套件只列一次
    let mut weather = inst("com.example.weather", WidgetSize::Small2x2, 0, &[]);
    weather.name = "天氣".into();
    let mut weather2 = inst("com.example.weather#2", WidgetSize::Small2x2, 2, &[]);
    weather2.name = "天氣".into();
    let target = content(vec![
        weather,
        weather2,
        inst("com.example.stocks", WidgetSize::Small2x2, 4, &[]),
        inst("com.deskkit.clock", WidgetSize::Small2x2, 6, &[]),
    ]);
    let installed = |k: &str| k.starts_with("com.deskkit");
    assert_eq!(
        apply::missing_names(&target, &installed),
        vec!["天氣".to_string(), "com.example.stocks".to_string()]
    );
}

#[test]
fn the_import_sheet_lists_what_will_change() {
    let target = content(vec![
        inst("com.deskkit.clock", WidgetSize::Small2x2, 0, &[]),
        inst("com.example.stocks", WidgetSize::Small2x2, 2, &[]),
    ]);
    let installed = |k: &str| k.starts_with("com.deskkit");
    let remap = RemapPlan {
        unplaced: vec!["com.deskkit.clock".into()],
        ..RemapPlan::default()
    };
    let lines = import_detail_lines(
        &target,
        &[
            "com.deskkit.clock",
            "com.deskkit.notes",
            "com.deskkit.weather",
        ],
        &installed,
        &remap,
    );
    assert_eq!(
        lines,
        vec![
            "取代後，目前桌面上的 2 個小工具會移除。".to_string(),
            "有 1 個小工具尚未安裝：com.example.stocks。".to_string(),
            "有 1 個小工具在這台電腦的螢幕上放不下。".to_string(),
        ]
    );
    let none = import_detail_lines(
        &target,
        &["com.deskkit.clock"],
        &|_| true,
        &RemapPlan::default(),
    );
    assert_eq!(none, Vec::<String>::new());
}

fn config_manifest() -> WidgetManifest {
    WidgetManifest::from_toml_str(
        r#"
[widget]
id = "com.example.scenes"
name = "Scenes"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000

[[config]]
key = "city"
label = "City"
type = "text"
default = "Taipei"

[[config]]
key = "api_key"
label = "API key"
type = "text"
default = ""
"#,
    )
    .expect("valid manifest")
}

fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "deskkit-scenes-{tag}-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("dir");
    root
}

#[test]
fn the_writer_merges_configs_off_the_ui_thread_and_hands_back_the_values() {
    let root = temp_root("writer");
    let manifest = config_manifest();
    let storage = "com.example.scenes".to_string();
    let mut local = BTreeMap::new();
    local.insert("city".to_string(), "Taipei".to_string());
    local.insert("api_key".to_string(), "local-secret".to_string());
    save_widget_config_dpapi(&root, &storage, &local).expect("seed");
    let before = fs::read(config_file_path(&root, &storage)).expect("raw");

    let mut incoming = BTreeMap::new();
    incoming.insert("city".to_string(), "Tokyo".to_string());
    incoming.insert("api_key".to_string(), "imported".to_string());
    incoming.insert("undeclared".to_string(), "x".to_string());
    let mut writer = SceneWriter::default();
    let rx = writer.write_configs(
        &root,
        vec![writer::ConfigJob {
            storage: storage.clone(),
            manifest: manifest.clone(),
            incoming,
        }],
        true,
    );
    let outcome = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("writer answers");
    assert_eq!(outcome.merged.len(), 1);
    let merged = &outcome.merged[0].1;
    assert_eq!(merged["city"], "Tokyo");
    assert_eq!(merged["api_key"], "local-secret", "本機的機密保留");
    assert!(!merged.contains_key("undeclared"));
    assert_eq!(outcome.snapshots.len(), 1);
    assert_eq!(outcome.snapshots[0].1.as_deref(), Some(before.as_slice()));
    let on_disk = load_widget_config_state_dpapi(&root, &manifest, &storage).values;
    assert_eq!(on_disk["city"], "Tokyo");

    // 復原：逐位元組還原，回報被還原的檔案
    let rx = writer.restore_configs(outcome.snapshots);
    let restored = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("restore answers");
    assert_eq!(restored.restored, vec![config_file_path(&root, &storage)]);
    assert_eq!(
        fs::read(config_file_path(&root, &storage)).expect("raw"),
        before
    );
    writer.flush();
    let _ = fs::remove_dir_all(&root);
}

/// 量測（`cargo test -p deskkit-app -- --ignored --nocapture scene_switch_ui_thread_io`）：
/// 切換 8 個小工具時 UI 執行緒上的磁碟與 DPAPI 工作，改前（版面存兩次、8 個設定各讀寫一次）
/// 與改後（版面存一次；設定在背景執行緒）。
#[test]
#[ignore = "量測用，數字記在 wave notes"]
fn scene_switch_ui_thread_io() {
    const WIDGETS: usize = 8;
    const ROUNDS: usize = 15;
    let root = temp_root("measure");
    let manifest = config_manifest();
    let layout_path = root.join("layout.json");
    let mut persisted = PersistedLayout::default();
    let mut placements = Vec::new();
    for i in 0..WIDGETS {
        let key = format!("com.example.scenes#{}", i + 2);
        persisted.enabled_widgets.push(key.clone());
        placements.push(WidgetPlacement {
            stem: key,
            size: WidgetSize::Small2x2,
            monitor_device: String::new(),
            grid_col: i32::try_from(i * 2).unwrap_or(0),
            grid_row: 0,
        });
    }
    persisted.monitor_layouts.insert("fp".into(), placements);
    let storages: Vec<String> = (0..WIDGETS)
        .map(|i| format!("com.example.scenes_{}", i + 2))
        .collect();
    for (i, storage) in storages.iter().enumerate() {
        let mut v = BTreeMap::new();
        v.insert("city".to_string(), format!("City {i}"));
        v.insert("api_key".to_string(), format!("secret-{i}"));
        save_widget_config_dpapi(&root, storage, &v).expect("seed");
    }
    let median = |mut v: Vec<Duration>| {
        v.sort_unstable();
        v[v.len() / 2]
    };
    let mut before = Vec::new();
    let mut after = Vec::new();
    for round in 0..ROUNDS {
        let t = Instant::now();
        save_layout_atomic(&layout_path, &persisted).expect("save");
        for storage in &storages {
            let mut values = load_widget_config_state_dpapi(&root, &manifest, storage).values;
            values.insert("city".to_string(), format!("Round {round}"));
            save_widget_config_dpapi(&root, storage, &values).expect("save cfg");
        }
        save_layout_atomic(&layout_path, &persisted).expect("save");
        before.push(t.elapsed());

        let t = Instant::now();
        save_layout_atomic(&layout_path, &persisted).expect("save");
        after.push(t.elapsed());
    }
    println!(
        "8 widgets, UI-thread I/O per switch: before {:?} (median of {ROUNDS}), after {:?}",
        median(before),
        median(after)
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_switch_abandoned_partway_never_points_the_target_at_the_old_desktop() {
    let root = temp_root("abandon");
    let path = root.join("scenes.json");
    let mut file = SceneFile::default();
    let a = file
        .add(
            "工作",
            content(vec![inst(
                "com.deskkit.clock",
                WidgetSize::Small2x2,
                0,
                &[],
            )]),
        )
        .expect("add");
    let b = file
        .add(
            "居家",
            content(vec![inst(
                "com.deskkit.notes",
                WidgetSize::Large4x4,
                4,
                &[],
            )]),
        )
        .expect("add");
    file.active = Some(a.clone());
    let b_content = file.get(&b).map(|s| s.content.clone());
    let mut host = SceneHost::with_file(file, path.clone());

    // 開始切換到 B，版面還沒存檔就當機：情境檔沒有作用中的情境
    host.begin_applying(Some(b.clone()));
    host.writer.flush();
    let after_crash = scene_store::load_scenes(&path);
    assert_eq!(after_crash.active, None, "重新啟動後的舊桌面不屬於任何情境");
    assert_eq!(after_crash.get(&b).map(|s| s.content.clone()), b_content);
    // 管理中心與系統匣在套用期間仍顯示目標
    assert_eq!(host.tray_items().1, Some(1));

    // 正常結束：版面還沒改成目標時恢復原本的情境，已改成目標時指向目標
    host.abandon_applying(false);
    assert_eq!(host.file.active.as_deref(), Some(a.as_str()));
    host.begin_applying(Some(b.clone()));
    host.abandon_applying(true);
    assert_eq!(host.file.active.as_deref(), Some(b.as_str()));

    // 完成（版面已存檔）後才寫入作用中的情境；期間被刪除的不再指向它
    host.begin_applying(Some(a.clone()));
    host.commit_applying();
    host.writer.flush();
    assert_eq!(
        scene_store::load_scenes(&path).active.as_deref(),
        Some(a.as_str())
    );
    host.begin_applying(Some(b.clone()));
    host.delete(&b);
    host.commit_applying();
    assert_eq!(host.file.active, None);
    host.writer.flush();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn slow_config_writes_are_waited_for_not_dropped() {
    let (tx, rx) = mpsc::channel();
    // 寫入很慢：一直是「還在寫」，不會逾時丟掉結果
    for _ in 0..1000 {
        assert!(matches!(
            apply::poll_configs(&rx, Duration::ZERO),
            apply::ConfigPoll::Waiting
        ));
    }
    std::thread::sleep(Duration::from_millis(50));
    assert!(matches!(
        apply::poll_configs(&rx, Duration::ZERO),
        apply::ConfigPoll::Waiting
    ));
    let mut outcome = writer::ConfigOutcome::default();
    outcome
        .merged
        .push(("com.deskkit.weather".into(), BTreeMap::new()));
    outcome.snapshots.push((PathBuf::from("w.toml"), None));
    tx.send(outcome).expect("send");
    let ready = match apply::poll_configs(&rx, Duration::ZERO) {
        apply::ConfigPoll::Ready(outcome) => Some(outcome),
        _ => None,
    }
    .expect("the outcome arrives");
    assert_eq!(ready.merged.len(), 1, "合併後的值交回卡片");
    assert_eq!(ready.snapshots.len(), 1, "復原用的原始檔保留");
    // 寫入執行緒消失：明確回報，匯入不提供復原
    drop(tx);
    assert!(matches!(
        apply::poll_configs(&rx, Duration::ZERO),
        apply::ConfigPoll::Lost
    ));
}

#[test]
fn a_config_write_stuck_for_30_seconds_cancels_the_apply_cleanly() {
    let (_tx, rx) = mpsc::channel::<writer::ConfigOutcome>();
    assert!(matches!(
        apply::poll_configs(&rx, Duration::from_secs(29)),
        apply::ConfigPoll::Waiting
    ));
    assert!(matches!(
        apply::poll_configs(&rx, Duration::from_secs(30)),
        apply::ConfigPoll::TimedOut
    ));

    // 匯入在等設定時逾時：版面（含外觀）還原、作用中的情境恢復、不提供復原
    let root = temp_root("timeout");
    let mut file = SceneFile::default();
    let a = file.add("工作", content(Vec::new())).expect("add");
    file.active = Some(a.clone());
    let mut host = SceneHost::with_file(file, root.join("scenes.json"));
    let before = PersistedLayout {
        enabled_widgets: vec!["com.deskkit.clock".into()],
        theme: ThemeMode::Light,
        ..PersistedLayout::default()
    };
    let mut persisted = PersistedLayout {
        theme: ThemeMode::Dark,
        removed_bundled: vec!["com.deskkit.stocks".into()],
        ..before.clone()
    };
    host.begin_applying(None);
    let pending = apply::PendingApply::waiting_for_test(
        ApplyKind::Import {
            layout: Box::new(before.clone()),
            active: Some(a.clone()),
        },
        before.clone(),
        rx,
        Instant::now(),
    );
    host.abort_apply(pending, &mut persisted);
    // 等待期間移除的小工具不會因為取消套用而裝回來，其他都還原
    assert_eq!(persisted.removed_bundled, ["com.deskkit.stocks"]);
    let expected = PersistedLayout {
        removed_bundled: persisted.removed_bundled.clone(),
        ..before.clone()
    };
    assert_eq!(persisted, expected);
    assert_eq!(host.file.active.as_deref(), Some(a.as_str()));
    assert!(host.import_undo.is_none() && host.pending.is_none());
    let view = host.view(0).expect("view");
    assert!(!view.can_undo_import);
    assert!(matches!(
        view.message,
        Some((_, ManagerSceneMessage::Banner(ref t))) if t == ui_copy::SCENE_APPLY_TIMED_OUT
    ));
    host.writer.flush();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_cancelled_logoff_does_not_abandon_the_apply() {
    let root = temp_root("logoff");
    let path = root.join("scenes.json");
    let mut file = SceneFile::default();
    let a = file.add("工作", content(Vec::new())).expect("add");
    let b = file.add("居家", content(Vec::new())).expect("add");
    file.active = Some(a.clone());
    let mut host = SceneHost::with_file(file, path.clone());
    host.begin_applying(Some(b.clone()));
    let (_tx, rx) = mpsc::channel();
    host.pending = Some(apply::PendingApply::waiting_for_test(
        ApplyKind::Switch {
            name: "居家".into(),
            from_tray: false,
        },
        PersistedLayout::default(),
        rx,
        Instant::now(),
    ));

    // 登出前（`WM_QUERYENDSESSION`）：情境檔對應結束時的版面，套用本身不中止
    host.write_exit_snapshot(false);
    host.writer.flush();
    assert_eq!(
        scene_store::load_scenes(&path).active.as_deref(),
        Some(a.as_str())
    );
    assert!(host.pending.is_some(), "套用沒有被丟掉，登出取消後照常完成");
    assert!(host.applying.is_some());
    assert_eq!(host.file.active, None, "記憶體中仍是「套用中」");
    assert!(host.resave_applying);
    // 套用完成時才寫入目標
    host.commit_applying();
    host.writer.flush();
    assert_eq!(
        scene_store::load_scenes(&path).active.as_deref(),
        Some(b.as_str())
    );
    assert!(!host.resave_applying);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn waiting_on_the_writer_stops_vsync_polling_after_a_second() {
    let (_tx, rx) = mpsc::channel();
    let mut host = SceneHost::with_file(
        SceneFile::default(),
        std::env::temp_dir().join("unused-scenes.json"),
    );
    host.pending = Some(apply::PendingApply::waiting_for_test(
        ApplyKind::UndoImport,
        PersistedLayout::default(),
        rx,
        Instant::now(),
    ));
    assert!(host.needs_frames(), "剛開始等：畫格速率");
    let (_tx2, rx2) = mpsc::channel();
    host.pending = Some(apply::PendingApply::waiting_for_test(
        ApplyKind::UndoImport,
        PersistedLayout::default(),
        rx2,
        Instant::now()
            .checked_sub(Duration::from_secs(2))
            .unwrap_or_else(Instant::now),
    ));
    assert!(!host.needs_frames(), "等超過一秒：不再以垂直同步輪詢");
    assert!(!host.has_queued_work());
    let now = Instant::now();
    assert_eq!(
        host.next_due(now),
        Some(now + MAINTENANCE_INTERVAL),
        "仍每秒醒來檢查一次"
    );
}

#[test]
fn import_sheet_says_how_many_launcher_items_were_left_out() {
    assert_eq!(launcher_items_skipped_line(0), None);
    let line = launcher_items_skipped_line(3).expect("line");
    assert!(line.contains("3 個"), "{line}");
    assert!(!line.contains("{count}"));
}

/// 相簿的照片資料夾：這台電腦擷取的情境照樣還原，版面檔或舊版匯入的情境裡寫的一律不用。
#[test]
fn a_folder_from_someone_elses_layout_never_reaches_the_album() {
    const ALBUM: &str = "com.deskkit.album";
    let manifest =
        WidgetManifest::from_toml_str(include_str!("../../../widgets/widget-album/manifest.toml"))
            .expect("manifest");
    let host_only = |id: &str| {
        assert_eq!(id, ALBUM);
        host_only_keys(&manifest)
    };
    let config = [("folder", r"\\203.0.113.5\share"), ("transition", "zoom")];
    let mut foreign = content(vec![inst(ALBUM, WidgetSize::Large4x4, 0, &config)]);
    let mut local = foreign.clone();
    local.instances[0].local_keys = host_only_keys(&manifest);

    layout_bundle::strip_foreign_local_config(&mut foreign, &host_only);
    let kept: Vec<&String> = foreign.instances[0].config.keys().collect();
    assert_eq!(kept, ["transition"]);
    layout_bundle::strip_foreign_local_config(&mut local, &host_only);
    assert_eq!(local.instances[0].config.len(), 2);

    // 套用之後，這台電腦原本的資料夾還在
    let mine = BTreeMap::from([("folder".to_string(), r"D:\Photos".to_string())]);
    let merged = merge_scene_config(&mine, &foreign.instances[0].config);
    assert_eq!(merged["folder"], r"D:\Photos");
    assert_eq!(merged["transition"], "zoom");
}

/// 家庭裝置：版面檔裡沒有裝置清單，寫了也不採用；隱藏清單只屬於這台電腦。
#[test]
fn someone_elses_layout_cannot_add_or_hide_home_devices() {
    const HOME: &str = "com.deskkit.home";
    let manifest =
        WidgetManifest::from_toml_str(include_str!("../../../widgets/widget-home/manifest.toml"))
            .expect("manifest");
    let host_only = |id: &str| {
        assert_eq!(id, HOME);
        host_only_keys(&manifest)
    };
    let config = [("home_hidden", "00000000000000aa"), ("style", "device")];
    let mut foreign = content(vec![inst(HOME, WidgetSize::Large4x4, 0, &config)]);
    layout_bundle::strip_foreign_local_config(&mut foreign, &host_only);
    let kept: Vec<&String> = foreign.instances[0].config.keys().collect();
    assert_eq!(kept, ["style"]);
    // 設定欄位只有樣式、選哪一台與隱藏清單：沒有任何欄位能帶位址、Token 或動作進來
    let keys: Vec<&str> = manifest.config.iter().map(|f| f.key.as_str()).collect();
    assert_eq!(keys, ["style", "device", "home_hidden"]);
}
