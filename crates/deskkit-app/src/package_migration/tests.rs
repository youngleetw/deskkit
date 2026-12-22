//! 端對端測試：在暫存資料夾建立與真實格式相同的舊設定，整併後以「使用者看到的內容」逐一比對，
//! 並在每一個改動磁碟的步驟之前中斷。

use std::cell::Cell;
use std::io;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;

use deskkit_common::atomic_file::write_atomic;
use deskkit_common::notify_policy::NotifyStore;
use deskkit_common::{WidgetManifest, WidgetSize, WidgetToneConfig};
use deskkit_desktop::layout_bundle::{BundleInstance, BundleMonitor, SceneContent};
use deskkit_desktop::scene_store::{Scene, load_scenes, save_scenes};
use deskkit_desktop::{SmartStackGroup, WidgetPlacement, load_layout, save_layout_atomic};

use super::*;

/// 內容標記：設定裡不認得的鍵必須原樣保留，測試也用它認出「同一個」小工具。
const MARK: &str = "zz_marker";
const SECRET_TEXT: &str = "dpapi:v1:AQAAANCMnd8BFdERjHoAwE/Cl+sBAAAA";
const TODO_TEXT: &str = "買牛奶給阿姨";

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("deskkit-mig-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, rel: &str, bytes: impl AsRef<[u8]>) {
        let path = self.0.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn layout(&self) -> PersistedLayout {
        load_layout(&self.0.join(LAYOUT_FILE))
    }

    fn save(&self, layout: &PersistedLayout) {
        save_layout_atomic(&self.0.join(LAYOUT_FILE), layout).unwrap();
    }

    fn config(&self, key: &str) -> StoredConfig {
        match read_stored_config(&self.0.join(CONFIGS_DIR), key).unwrap() {
            StoredConfigFile::Readable(config) => config,
            StoredConfigFile::Missing => StoredConfig::default(),
            StoredConfigFile::Unreadable => unreachable!("{key} unreadable"),
        }
    }

    /// 全部檔案的內容雜湊（`skip` 開頭的除外）。
    fn digest(&self, skip: &[&str]) -> BTreeMap<String, String> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    let rel = path.strip_prefix(root).unwrap().to_string_lossy();
                    out.insert(
                        rel.replace('\\', "/"),
                        sha256_hex(&fs::read(&path).unwrap()),
                    );
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.0, &self.0, &mut out);
        out.retain(|rel, _| !skip.iter().any(|s| rel.starts_with(s)));
        out
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn is_tmp(rel: &str) -> bool {
    Path::new(rel).extension().is_some_and(|ext| ext == "tmp")
}

fn id(name: &str) -> String {
    format!("com.deskkit.{name}")
}

fn legacy_manifest(package: &str) -> Option<WidgetManifest> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../deskkit-common/tests/fixtures/legacy-manifests")
        .join(format!("{package}.toml"));
    let raw = fs::read_to_string(path).ok()?;
    Some(WidgetManifest::from_toml_str(&raw).unwrap())
}

fn write_config(dir: &TempDir, key: &str) {
    let mut config = StoredConfig::default();
    if let Some(manifest) = legacy_manifest(package_of(key)) {
        config.values = manifest.default_config_map().into_iter().collect();
        // 每個實例的值都不同：搬錯實例就比對得出來
        for (name, value) in &mut config.values {
            if value.is_empty() {
                *value = if name.contains("secret") || name.contains("password") {
                    format!("{SECRET_TEXT}{}", sha256_hex(key.as_bytes()))
                } else {
                    format!("{key}:{name}")
                };
                config.user_set.insert(name.clone());
            }
        }
    }
    if key.contains("notes-todo") {
        let raw = format!("[ ] {TODO_TEXT}\n[x] {key} \"引號\" \\ 'x'\n");
        config.values.insert("notes_raw".into(), raw);
    }
    config.values.insert(MARK.into(), key.into());
    let bytes = stored_config_bytes(&config).unwrap();
    dir.write(&format!("configs/{key}.toml"), &bytes);
    dir.write(&format!("configs/{key}.toml.bak"), &bytes);
}

fn placement(key: &str, n: i32, device: &str) -> WidgetPlacement {
    WidgetPlacement {
        stem: key.into(),
        size: WidgetSize::Medium4x2,
        monitor_device: device.into(),
        grid_col: n % 7,
        grid_row: n * 2,
    }
}

/// 建立舊設定。`full` 為全部 22 個套件；否則是涵蓋每一種資料的小型組合（用於逐步中斷）。
#[allow(clippy::too_many_lines)]
fn build(tag: &str, full: bool) -> TempDir {
    let dir = TempDir::new(tag);
    let mut enabled: Vec<String> = if full {
        LEGACY_MIGRATION_MAP
            .iter()
            .rev()
            .map(|l| l.legacy_id.to_string())
            .filter(|k| *k != id("countdown") && *k != id("quick-actions"))
            .collect()
    } else {
        ["clock", "notes-todo", "disk-activity", "weather"]
            .map(id)
            .into()
    };
    if full {
        for extra in [
            "clock#2",
            "notes-todo#2",
            "memory#3",
            "weather#2",
            "countdown#2",
        ] {
            enabled.push(id(extra));
        }
    }
    enabled.push(id("pomodoro#2"));
    enabled.push("com.example.third".into());

    // 停用的倒數日（設定與提醒狀態要保留）、只在情境中的行事曆、已移除待清除的實例
    let mut with_config = enabled.clone();
    with_config.extend([id("countdown"), id("calendar#2"), id("battery#4")]);
    // 從未改過設定的小工具沒有設定檔
    with_config.retain(|k| *k != id("disk-activity"));
    for key in &with_config {
        write_config(&dir, key);
    }
    for key in &with_config {
        let kv = match package_of(key).trim_start_matches("com.deskkit.") {
            "notes-todo" => format!("{{\"notes_v1\":\"[ ] {TODO_TEXT} {key}\"}}"),
            "pomodoro" => "{\"pomodoro_state\":\"v1;running;1790000000000;work;2\"}".into(),
            "countdown" => "{\"reminder_state\":\"v1;2026-12-31;pending\"}".into(),
            _ => continue,
        };
        dir.write(&format!("widget-data/{key}/kv.json"), &kv);
        dir.write(&format!("widget-data/{key}/kv.json.bak"), &kv);
        dir.write(&format!("widget-data/{key}/files/附件/a.txt"), key);
    }
    dir.write(
        "configs/com.deskkit.clock.toml.corrupt-1700000000",
        "舊的損毀檔",
    );

    for (kind, owner) in [
        ("calendar-google", "calendar"),
        ("calendar-microsoft", "calendar"),
        ("todo-google", "notes-todo"),
        ("todo-microsoft", "notes-todo"),
        ("todo-apple", "notes-todo"),
    ] {
        let name = format!("secrets/{kind}--com_ddeskkit_d{owner}.bin");
        dir.write(&name, [&[0u8, 159, 146, 150][..], kind.as_bytes()].concat());
    }
    dir.write("secrets/ai-login.bin", b"unrelated");
    dir.write("packages/com.example.third/manifest.toml", b"third");
    dir.write("trust.json", b"{\"trusted\":[]}");
    dir.write("deskkit.log", b"log");

    let mut layout = PersistedLayout {
        enabled_widgets: enabled.clone(),
        onboarding_completed: true,
        locked: true,
        ..PersistedLayout::default()
    };
    for (n, key) in (0i32..).zip(&enabled) {
        layout
            .monitor_layouts
            .entry("fp-single".into())
            .or_default()
            .push(placement(key, n, ""));
        if n % 2 == 0 {
            layout
                .monitor_layouts
                .entry("fp-dual".into())
                .or_default()
                .push(placement(key, n + 40, r"\\.\DISPLAY2"));
        }
    }
    let countdown = id("countdown");
    layout
        .dormant_placements
        .insert(countdown.clone(), placement(&countdown, 11, ""));
    layout
        .widget_sizes
        .insert(id("notes-todo"), WidgetSize::Large4x4);
    // 管理中心替沒用過的套件記下的尺寸：不算使用者的資料
    layout
        .widget_sizes
        .insert(id("quick-actions"), WidgetSize::Medium4x2);
    layout.widget_tones.insert(
        id("notes-todo"),
        WidgetToneConfig {
            enabled: true,
            hue_deg: 210,
            ..WidgetToneConfig::default()
        },
    );
    layout
        .widget_fonts
        .insert(id("pomodoro#2"), "Noto Sans TC".into());
    layout
        .widget_categories
        .insert(id("notes-todo"), "custom:1".into());
    layout.custom_categories = vec![deskkit_common::CustomCategory {
        id: "custom:1".into(),
        name: "我的分類".into(),
        color_hue: 30,
    }];
    layout.removed_bundled = vec![id("quick-actions")];
    layout.smart_stacks = vec![SmartStackGroup {
        stack_id: "stack-1".into(),
        widget_ids: vec![id("pomodoro#2"), id("disk-activity"), id("weather")],
        active_index: 1,
        auto_rotate: true,
    }];
    dir.save(&layout);
    // 舊的版面備份仍是舊鍵
    for n in 1..=3 {
        fs::copy(
            dir.0.join(LAYOUT_FILE),
            dir.0.join(format!("layout.json.bak.{n}")),
        )
        .unwrap();
    }

    let scene = |n: i32, keys: &[&str]| Scene {
        id: format!("scene-{n}"),
        name: format!("情境{n}"),
        content: SceneContent {
            monitors: vec![BundleMonitor {
                ref_id: 0,
                primary: true,
                cols: 12,
                rows: 8,
                origin_dip: [0, 0],
            }],
            instances: (0i32..)
                .zip(keys)
                .map(|(col, key)| BundleInstance {
                    key: id(key),
                    package_version: "1.0.0".into(),
                    name: "舊名稱".into(),
                    size: WidgetSize::Medium4x2,
                    monitor_ref: 0,
                    col,
                    row: n,
                    config: BTreeMap::from([
                        (MARK.to_string(), id(key)),
                        ("display_style".to_string(), format!("style-{key}")),
                    ]),
                    tone: None,
                    font: Some("Noto Sans TC".into()),
                    category: None,
                })
                .collect(),
            stacks: vec![SmartStackGroup {
                stack_id: "s1".into(),
                widget_ids: keys.iter().take(2).map(|k| id(k)).collect(),
                active_index: 1,
                auto_rotate: false,
            }],
        },
    };
    let scenes = SceneFile {
        active: Some("scene-1".into()),
        scenes: vec![
            scene(1, &["clock", "calendar#2", "weather"]),
            scene(2, &["notes-todo", "pomodoro#2"]),
        ],
        ..SceneFile::default()
    };
    save_scenes(&dir.0.join("scenes.json"), &scenes).unwrap();
    fs::copy(dir.0.join("scenes.json"), dir.0.join("scenes.json.bak")).unwrap();

    let schedule = |key: &str, name: &str, at: u64| {
        serde_json::json!({
            "instance_key": id(key), "id": name, "at_ms": at,
            "notification": {"title": format!("提醒 {key}"), "body": ""}
        })
    };
    let store = serde_json::json!({
        "version": 1, "global_enabled": true,
        "per_widget": {id("countdown"): false, "com.example.third": false},
        "scheduled": [
            schedule("pomodoro#2", "phase-end", 1_790_000_000_000),
            schedule("countdown", "target-day", 1_798_000_000_000),
        ],
        "future_field": {"keep": true}
    });
    dir.write(NOTIFICATIONS_FILE, serde_json::to_vec(&store).unwrap());
    dir
}

/// 一個小工具在使用者眼中的全部內容（與實例鍵無關）。
#[derive(Debug, Clone, PartialEq, Default)]
struct Seen {
    config: StoredConfig,
    data: BTreeMap<String, String>,
    corrupt: Vec<String>,
    order: Option<usize>,
    size: Option<WidgetSize>,
    tone: Option<WidgetToneConfig>,
    font: Option<String>,
    places: BTreeMap<String, String>,
    stack: Option<(String, usize, usize, bool)>,
    schedules: Vec<(String, u64, String)>,
}

#[derive(Debug, PartialEq)]
struct World {
    widgets: BTreeMap<String, Seen>,
    scenes: Vec<String>,
    credentials: BTreeSet<(String, String)>,
    locked: bool,
}

/// 以設定中的標記認出小工具；沒有設定檔的以模式對回舊套件。
fn identity(key: &str, config: &StoredConfig) -> String {
    config.values.get(MARK).cloned().unwrap_or_else(|| {
        LEGACY_MIGRATION_MAP
            .iter()
            .find(|l| {
                l.legacy_id == key
                    || (l.package_id == package_of(key)
                        && config.values.get("mode").is_some_and(|m| m == l.mode))
            })
            .map_or_else(|| key.to_string(), |l| l.legacy_id.to_string())
    })
}

/// 讀出整個資料夾的意義；舊設定先以對照表換算成新格式，因此整併前後可以直接比較。
#[allow(clippy::too_many_lines)]
fn world(dir: &TempDir) -> World {
    let layout = dir.layout();
    let store: NotifyStore =
        NotifyStore::load_json(&fs::read_to_string(dir.0.join(NOTIFICATIONS_FILE)).unwrap()).0;
    let scenes = load_scenes(&dir.0.join("scenes.json"));
    let mut keys: BTreeSet<String> = scan_disk(&dir.0).unwrap().live;
    keys.extend(layout_keys(&layout).into_iter().map(str::to_string));
    keys.remove(&id("battery#4"));
    let mut names = BTreeMap::new();
    let mut widgets = BTreeMap::new();
    for key in keys {
        let mut config = dir.config(&key);
        let name = identity(&key, &config);
        names.insert(key.clone(), name.clone());
        let legacy = renamed_legacy(&key);
        if let Some(legacy) = legacy {
            legacy.migrate_config(&mut config);
        }
        let root = format!("widget-data/{key}");
        let mut seen = Seen {
            config,
            order: layout.enabled_widgets.iter().position(|k| *k == key),
            size: layout
                .widget_sizes
                .get(&key)
                .copied()
                .or_else(|| legacy.map(|l| l.legacy_size)),
            tone: layout.widget_tones.get(&key).copied(),
            font: layout.widget_fonts.get(&key).cloned(),
            ..Seen::default()
        };
        for rel in list_files(&dir.0, &root).unwrap() {
            let sha = sha256_hex(&fs::read(dir.0.join(&rel)).unwrap());
            seen.data.insert(rel[root.len()..].to_string(), sha);
        }
        for rel in config_files_of(&dir.0, &key).unwrap() {
            if rel.contains(".corrupt-") {
                seen.corrupt
                    .push(fs::read_to_string(dir.0.join(rel)).unwrap());
            }
        }
        let at = |p: &WidgetPlacement| {
            format!(
                "{:?} {} {} {}",
                p.size, p.monitor_device, p.grid_col, p.grid_row
            )
        };
        for (fp, places) in &layout.monitor_layouts {
            for p in places.iter().filter(|p| p.stem == key) {
                seen.places.insert(fp.clone(), at(p));
            }
        }
        if let Some(p) = layout.dormant_placements.get(&key) {
            assert_eq!(p.stem, key);
            seen.places.insert("dormant".into(), at(p));
        }
        for s in &layout.smart_stacks {
            if let Some(i) = s.widget_ids.iter().position(|k| *k == key) {
                seen.stack = Some((s.stack_id.clone(), i, s.active_index, s.auto_rotate));
            }
        }
        for s in store.scheduled.iter().filter(|s| s.instance_key == key) {
            seen.schedules
                .push((s.id.clone(), s.at_ms, s.notification.title.clone()));
        }
        assert!(widgets.insert(name.clone(), seen).is_none(), "重複：{name}");
    }
    let scenes = scenes
        .scenes
        .iter()
        .map(|scene| {
            let mut text = scene.name.clone();
            for inst in &scene.content.instances {
                let mut config = StoredConfig {
                    values: inst.config.clone(),
                    user_set: BTreeSet::new(),
                };
                if let Some(legacy) = renamed_legacy(&inst.key) {
                    legacy.migrate_config(&mut config);
                }
                // 情境中的鍵必須指向同一個小工具的設定與資料
                if let Some(name) = names.get(&inst.key) {
                    assert_eq!(config.values.get(MARK), Some(name));
                }
                let stacked = scene.content.stacks[0]
                    .widget_ids
                    .iter()
                    .position(|k| *k == inst.key);
                let _ = write!(
                    text,
                    "|{:?} {} {} {:?} {stacked:?} {:?}",
                    config.values, inst.col, inst.row, inst.size, inst.font
                );
            }
            text
        })
        .collect();
    let credentials = list_files(&dir.0, SECRETS_DIR)
        .unwrap()
        .into_iter()
        .filter(|rel| !is_tmp(rel))
        .map(|rel| {
            let kind = rel.split("--").next().unwrap_or_default().to_string();
            (kind, sha256_hex(&fs::read(dir.0.join(&rel)).unwrap()))
        })
        .collect();
    World {
        widgets,
        scenes,
        credentials,
        locked: layout.locked,
    }
}

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_790_000_000)
}

fn launch(dir: &TempDir, clean_up: CleanUp, hook: StepHook<'_>) -> Result<Outcome> {
    run_with_hook(
        &Options {
            data_dir: &dir.0,
            held: &Held::new(),
            first_run_order: &["com.deskkit.clock"],
            now: now(),
            utc_offset_minutes: 480,
            clean_up,
        },
        hook,
    )
}

const OK: StepHook<'static> = &|_| Ok(());

fn migrated(outcome: Outcome) -> Summary {
    match outcome {
        Outcome::Migrated(summary) => summary,
        other => unreachable!("{other:?}"),
    }
}

/// 整併完成後不可再有任何舊鍵或暫存檔；已移除待清除的實例不搬也不刪。
fn assert_clean(dir: &TempDir) {
    for rel in dir.digest(&["backups/"]).keys() {
        assert!(!is_tmp(rel), "{rel}");
        assert!(!rel.starts_with(JOURNAL_DIR), "{rel}");
        for legacy in LEGACY_MIGRATION_MAP.iter().filter(|l| l.is_renamed()) {
            let token = legacy.legacy_id.replace('.', "_d");
            assert!(!rel.contains(&format!("--{token}.bin")), "{rel}");
            if rel.contains("battery#4") {
                continue;
            }
            assert!(
                !rel.contains(&format!("/{}.toml", legacy.legacy_id)),
                "{rel}"
            );
            assert!(!rel.contains(&format!("/{}#", legacy.legacy_id)), "{rel}");
            assert!(!rel.contains(&format!("/{}/", legacy.legacy_id)), "{rel}");
        }
    }
    for name in [
        "layout.json",
        "layout.json.bak.1",
        "layout.json.bak.2",
        "layout.json.bak.3",
        "scenes.json",
        "scenes.json.bak",
        NOTIFICATIONS_FILE,
    ] {
        let text = fs::read_to_string(dir.0.join(name)).unwrap();
        // 標記是設定內容，不是鍵
        for legacy in LEGACY_MIGRATION_MAP.iter().filter(|l| l.is_renamed()) {
            for line in text.lines().filter(|l| !l.contains(MARK)) {
                assert!(
                    !line.contains(&format!("\"{}\"", legacy.legacy_id))
                        && !line.contains(&format!("\"{}#", legacy.legacy_id)),
                    "{name}: {line}"
                );
            }
        }
    }
}

#[test]
fn 全部套件整併後內容與位置完全相同() {
    let dir = build("full", true);
    let before = world(&dir);
    let files = dir.digest(&[]);
    let summary = migrated(launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap());
    assert_eq!(summary.credentials, 5);
    assert_eq!(summary.scenes, 2);
    assert_eq!(summary.warnings, Vec::<String>::new());

    // 第一次啟動只新增副本：舊設定檔、資料與憑證原封不動（更新還原舊版時仍可用）
    let after_files = dir.digest(&[]);
    for (rel, sha) in &files {
        if ["configs/", "widget-data/", "secrets/", "packages/"]
            .iter()
            .any(|p| rel.starts_with(p))
        {
            assert_eq!(after_files.get(rel), Some(sha), "{rel}");
        }
    }
    let protected = protected_keys(&dir.0);
    assert!(protected.contains(&id("notes-todo#2")) && protected.contains(&id("focus")));

    // 更新仍可能還原：不刪除舊檔案
    assert_eq!(
        launch(&dir, CleanUp::Keep, OK).unwrap(),
        Outcome::Resumed { cleaned: false }
    );
    assert_eq!(dir.digest(&[]), after_files);
    assert_eq!(
        launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
        Outcome::Resumed { cleaned: true }
    );
    assert_eq!(world(&dir), before);
    assert_clean(&dir);
    assert_eq!(protected_keys(&dir.0), Vec::<String>::new());

    // 不屬於整併的檔案不動
    let done = dir.digest(&[]);
    for rel in [
        "trust.json",
        "secrets/ai-login.bin",
        "packages/com.example.third/manifest.toml",
        "configs/com.example.third.toml",
        "configs/com.deskkit.weather.toml",
        "configs/com.deskkit.battery#4.toml",
    ] {
        assert_eq!(done.get(rel), files.get(rel), "{rel}");
    }
    // 再執行一次：什麼都不做
    assert_eq!(
        launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
        Outcome::NotNeeded
    );
    assert_eq!(dir.digest(&[]), done);
}

#[test]
fn 換鍵後的細節() {
    let dir = build("detail", true);
    let old_config = fs::read_to_string(dir.0.join("configs/com.deskkit.calendar.toml")).unwrap();
    assert!(old_config.contains(SECRET_TEXT));
    let summary = migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    let new_key = |old: &str| {
        let item = summary.moved.iter().find(|m| m.old_key == id(old)).unwrap();
        (item.new_key.clone(), item.mode, item.enabled)
    };
    let layout = dir.layout();
    // 加密值逐字相同，使用者輸入過的標記跟著改名的鍵走
    let calendar = dir.config(&new_key("calendar").0);
    let secret = format!("{SECRET_TEXT}{}", sha256_hex(id("calendar").as_bytes()));
    assert_eq!(calendar.values.get("google_client_secret"), Some(&secret));
    assert!(calendar.user_set.contains("google_client_secret"));

    // 停用的倒數日：仍停用、設定保留、清除流程不會刪它，尺寸維持舊的預設值
    let (countdown, mode, enabled) = new_key("countdown");
    assert_eq!((mode, enabled), ("countdown", false));
    assert!(layout.retained_instances.contains(&countdown));
    assert_eq!(layout.widget_sizes[&countdown], WidgetSize::Small2x2);
    let removal = crate::removal::RemovalPaths {
        user_packages_dir: dir.0.join("packages"),
        configs_dir: dir.0.join(CONFIGS_DIR),
        data_root: dir.0.join(WIDGET_DATA_DIR),
        trust_path: dir.0.join("trust.json"),
    };
    let scenes = load_scenes(&dir.0.join("scenes.json"));
    let mut keep = layout.enabled_widgets.clone();
    keep.extend(layout.retained_instances.clone());
    keep.extend(
        scenes
            .scenes
            .iter()
            .flat_map(|s| &s.content.instances)
            .map(|i| i.key.clone()),
    );
    assert_eq!(
        crate::removal::sweep_removed_instances(&keep, &removal),
        vec![id("battery#4")]
    );
    assert!(dir.config(&countdown).values.contains_key(MARK));
    assert!(
        dir.0
            .join(format!("widget-data/{countdown}/kv.json"))
            .exists()
    );

    // 再新增同一種小工具：找回停用的那一個
    assert_eq!(
        retained_instance_for_mode(&layout, &removal.configs_dir, &id("time"), "countdown"),
        Some(countdown.clone())
    );
    assert_eq!(
        retained_instance_for_mode(&layout, &removal.configs_dir, &id("time"), "clock"),
        None,
        "啟用中的不算"
    );

    // 只移除其中一個舊小工具：整合套件仍可用；只記了尺寸的不產生實例
    assert_eq!(layout.removed_bundled, Vec::<String>::new());
    assert!(
        !summary
            .moved
            .iter()
            .any(|m| m.old_key == id("quick-actions"))
    );
    assert_eq!(
        layout
            .widget_categories
            .get(&id("focus"))
            .map(String::as_str),
        Some("custom:1")
    );

    let raw = fs::read_to_string(dir.0.join(NOTIFICATIONS_FILE)).unwrap();
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        value["per_widget"][id("time")],
        false,
        "不重新開啟關掉的通知"
    );
    assert_eq!(value["per_widget"]["com.example.third"], false);
    assert_eq!(value["future_field"]["keep"], true);
    assert_eq!(value["scheduled"].as_array().unwrap().len(), 2);

    // 保留清單：沒有檔案的項目會被忘掉
    let mut pruned = layout.clone();
    assert!(!prune_retained(&mut pruned, &dir.0));
    pruned.retained_instances.push(id("focus#77"));
    assert!(prune_retained(&mut pruned, &dir.0));
    assert_eq!(pruned.retained_instances, layout.retained_instances);
}

#[test]
fn 備份可以完整還原且不含明文憑證() {
    let dir = build("backup", true);
    let before = dir.digest(&["deskkit.log", "packages/"]);
    let summary = migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    let name = summary.backup.file_name().unwrap().to_string_lossy();
    assert_eq!(name, "before-widget-merge-2026-09-21-221320");
    let backup = TempDir::new("backup-copy");
    for rel in list_files(&summary.backup, ".").unwrap() {
        backup.write(&rel, fs::read(summary.backup.join(&rel)).unwrap());
    }
    assert_eq!(backup.digest(&[BACKUP_README, BACKUP_MANIFEST]), before);
    let readme = fs::read_to_string(summary.backup.join(BACKUP_README)).unwrap();
    assert!(readme.contains("如何還原") && readme.contains("secrets"));
    assert!(!readme.contains(TODO_TEXT));

    // 照說明還原後就是原本的設定，而且可以再整併一次（保留兩份備份）
    let restored = TempDir::new("restored");
    for rel in before.keys() {
        restored.write(rel, fs::read(summary.backup.join(rel)).unwrap());
    }
    let world_before = world(&restored);
    migrated(launch(&restored, CleanUp::Now, OK).unwrap());
    assert_eq!(world(&restored), world_before);
}

/// 在第 `at` 步失敗；`dead` 時之後的每一步也失敗（行程已結束）。
fn failing(at: usize, dead: bool) -> impl Fn(&str) -> io::Result<()> {
    let count = Cell::new(0);
    move |_| {
        let n = count.get();
        count.set(n + 1);
        if n == at || (dead && n > at) {
            return Err(io::Error::other("injected"));
        }
        Ok(())
    }
}

fn user_files(dir: &TempDir) -> BTreeMap<String, String> {
    dir.digest(&["backups/", JOURNAL_DIR])
}

fn interrupt_every_step(full: bool, first: CleanUp) {
    let template = build("steps", full);
    let expected = world(&template);
    let originals = user_files(&template);
    let copy = |tag: &str| {
        let dir = TempDir::new(tag);
        for rel in originals.keys() {
            dir.write(rel, fs::read(template.0.join(rel)).unwrap());
        }
        dir
    };
    let count = Cell::new(0);
    let dry = copy("count");
    migrated(
        launch(&dry, first, &|_| {
            count.set(count.get() + 1);
            Ok(())
        })
        .unwrap(),
    );
    let steps: usize = count.get();
    assert!(steps > 60, "{steps}");
    println!("interrupting {steps} steps twice ({first:?}, full={full})");
    let check = |at: usize, dead: bool| {
        let dir = copy("step");
        let result = launch(&dir, first, &failing(at, dead));
        let committed = dir.layout().package_migration.is_some();
        if committed {
            assert!(result.is_ok(), "已提交就不是失敗：{at} {result:?}");
        } else {
            // 退回：原本的每個檔案都還在且內容不變（允許版面備份輪替、允許殘留新檔）
            let current = user_files(&dir);
            for (rel, sha) in &originals {
                if !rel.starts_with("layout.json.bak") {
                    assert_eq!(current.get(rel), Some(sha), "step {at} dead={dead} {rel}");
                }
            }
            assert_eq!(dir.layout(), template.layout());
            if !dead {
                assert!(result.is_err());
            }
        }
        // 之後的啟動一定能完成
        for _ in 0..3 {
            launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap();
        }
        assert_eq!(world(&dir), expected, "step {at} dead={dead}");
        assert_clean(&dir);
        assert_eq!(
            launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
            Outcome::NotNeeded
        );
        let leftovers: Vec<String> = list_files(&dir.0, BACKUPS_DIR)
            .unwrap()
            .into_iter()
            .filter(|rel| rel.contains(PARTIAL_SUFFIX) || rel.contains("superseded"))
            .collect();
        assert_eq!(leftovers, Vec::<String>::new(), "step {at} dead={dead}");
        assert_eq!(
            fs::read_dir(dir.0.join(BACKUPS_DIR)).unwrap().count(),
            1,
            "同樣的內容只備份一次：step {at} dead={dead}"
        );
    };
    // 大部分時間在等落盤：分給幾個執行緒，互不共用資料夾
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                loop {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    if n >= steps * 2 {
                        break;
                    }
                    check(n / 2, n % 2 == 0);
                }
            });
        }
    });
}

#[test]
fn 任何一步中斷後下次啟動都能完成() {
    interrupt_every_step(false, CleanUp::Now);
}

/// 完整資料的逐步中斷（數分鐘）：`cargo test -p deskkit-app interrupted_full -- --ignored`。
#[test]
#[ignore = "slow: interrupts every step of the full 22-package fixture"]
fn interrupted_full() {
    interrupt_every_step(true, CleanUp::Now);
}

/// 更新失敗還原舊版：版面回到更新前，使用者在新版改過的內容不會被無聲刪除。
#[test]
fn 更新還原後再次整併() {
    let dir = build("rollback", false);
    let expected = world(&dir);
    let old_layout = fs::read(dir.0.join(LAYOUT_FILE)).unwrap();
    let old_scenes = fs::read(dir.0.join("scenes.json")).unwrap();
    let old_notifications = fs::read(dir.0.join(NOTIFICATIONS_FILE)).unwrap();
    let summary = migrated(launch(&dir, CleanUp::Keep, OK).unwrap());
    let todo = &summary
        .moved
        .iter()
        .find(|m| m.old_key == id("notes-todo"))
        .unwrap()
        .new_key;
    dir.write(
        &format!("widget-data/{todo}/kv.json"),
        "{\"notes_v1\":\"新版寫的\"}",
    );
    // 快照還原最上層的檔案；`widget-data` 與 `secrets` 不在快照中
    dir.write(LAYOUT_FILE, old_layout);
    dir.write("scenes.json", old_scenes);
    dir.write(NOTIFICATIONS_FILE, old_notifications);
    migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    assert_eq!(world(&dir), expected);
    let kept: Vec<String> = list_files(&dir.0, BACKUPS_DIR)
        .unwrap()
        .into_iter()
        .filter(|rel| rel.contains("superseded"))
        .collect();
    assert_eq!(kept.len(), 1, "{kept:?}");
    let text = fs::read_to_string(dir.0.join(&kept[0])).unwrap();
    assert!(text.contains("新版寫的"));
}

/// 整併後曾用舊版開啟並存檔：版面少了編號與保留清單，仍認得出已整併過並補回。
#[test]
fn 舊版存檔後不會重複整併() {
    let dir = build("downgrade", false);
    let expected = world(&dir);
    migrated(launch(&dir, CleanUp::Keep, OK).unwrap());
    let mut layout = dir.layout();
    let retained = std::mem::take(&mut layout.retained_instances);
    assert_ne!(retained, Vec::<String>::new());
    layout.package_migration = None;
    dir.save(&layout);
    assert_eq!(
        launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
        Outcome::Resumed { cleaned: true }
    );
    assert_eq!(dir.layout().retained_instances, retained);
    assert_eq!(world(&dir), expected);
    assert_clean(&dir);
}

#[test]
fn 全新安裝與較新的版面不改動任何檔案() {
    let empty = TempDir::new("fresh");
    assert_eq!(
        launch(&empty, CleanUp::Now, OK).unwrap(),
        Outcome::LayoutUnavailable
    );
    assert_eq!(empty.digest(&[]), BTreeMap::new());

    // 新版的起始組合
    let fresh = TempDir::new("starter");
    fresh.save(&PersistedLayout {
        enabled_widgets: vec![id("time"), id("system-monitor"), id("weather")],
        onboarding_completed: true,
        ..PersistedLayout::default()
    });
    write_config(&fresh, &id("time"));
    let before = fresh.digest(&[]);
    assert_eq!(
        launch(&fresh, CleanUp::Now, OK).unwrap(),
        Outcome::NotNeeded
    );
    assert_eq!(fresh.digest(&[]), before);
    assert!(!fresh.0.join(BACKUPS_DIR).exists());

    // 較新的版面，即使備份是讀得懂的舊版
    let newer = build("newer", false);
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(newer.0.join(LAYOUT_FILE)).unwrap()).unwrap();
    value["schema_version"] = 99.into();
    newer.write(LAYOUT_FILE, serde_json::to_vec(&value).unwrap());
    let before = newer.digest(&[]);
    assert_eq!(
        launch(&newer, CleanUp::Now, OK).unwrap(),
        Outcome::LayoutUnavailable
    );
    assert_eq!(newer.digest(&[]), before);
}

#[test]
fn 已有新套件的實例時接在後面() {
    let dir = build("merged", false);
    let mut layout = dir.layout();
    layout.enabled_widgets.push(id("focus"));
    dir.save(&layout);
    write_config(&dir, &id("focus"));
    dir.write("configs/com.deskkit.time#2.toml.bak", "殘留");
    let focus = fs::read(dir.0.join("configs/com.deskkit.focus.toml")).unwrap();
    let before = world(&dir);
    let summary = migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    assert!(summary.moved.iter().all(|m| m.new_key != id("focus")));
    // 有殘留檔案的序號也不使用
    assert!(summary.moved.iter().all(|m| m.new_key != id("time#2")));
    assert_eq!(
        fs::read(dir.0.join("configs/com.deskkit.focus.toml")).unwrap(),
        focus
    );
    assert_eq!(world(&dir), before);
}

#[test]
fn 保留中的套件完全不動() {
    let dir = build("held", false);
    let held: Held = [id("notes-todo")].into();
    let before = dir.digest(&[]);
    let options = Options {
        data_dir: &dir.0,
        held: &held,
        first_run_order: &[],
        now: now(),
        utc_offset_minutes: 0,
        clean_up: CleanUp::Now,
    };
    let summary = migrated(run(&options).unwrap());
    assert!(!summary.moved.iter().any(|m| m.old_key == id("notes-todo")));
    let after = dir.digest(&["backups/"]);
    for (rel, sha) in before.iter().filter(|(rel, _)| rel.contains("notes-todo")) {
        assert_eq!(after.get(rel), Some(sha), "{rel}");
    }
    let layout = dir.layout();
    assert!(layout.enabled_widgets.contains(&id("notes-todo")));
    assert_eq!(layout.widget_sizes[&id("notes-todo")], WidgetSize::Large4x4);
    assert!(layout.widget_categories.contains_key(&id("notes-todo")));
    assert_eq!(run(&options).unwrap(), Outcome::NotNeeded);
    // 新套件可用之後再整併其餘的
    migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    assert_clean(&dir);

    // 註冊表是空的（找不到任何套件）：全部保留
    assert_eq!(held_packages(&PackageRegistry::default()).len(), 18);
}

/// 使用者已從 `DeskKit` 移除（隱藏）的舊小工具不因整併而回到桌面，內容仍保留。
#[test]
fn 已移除的舊小工具不會重新出現() {
    let dir = build("hidden", false);
    let mut layout = dir.layout();
    layout
        .removed_bundled
        .extend([id("notes-todo"), id("pomodoro")]);
    dir.save(&layout);
    let summary = migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    let layout = dir.layout();
    assert_eq!(layout.removed_bundled, vec![id("focus")]);
    for old in ["notes-todo", "pomodoro#2"] {
        let item = summary.moved.iter().find(|m| m.old_key == id(old)).unwrap();
        assert!(!item.enabled && !layout.enabled_widgets.contains(&item.new_key));
        assert_eq!(dir.config(&item.new_key).values[MARK], id(old));
        assert!(item.new_key == id("focus") || layout.retained_instances.contains(&item.new_key));
    }
}

#[test]
fn 早期名稱與損毀的設定檔() {
    let dir = TempDir::new("stems");
    let mut layout = PersistedLayout {
        enabled_widgets: vec!["widget_system_usage".into(), "widget_notes".into()],
        onboarding_completed: true,
        ..PersistedLayout::default()
    };
    layout.monitor_layouts.insert(
        "fp".into(),
        vec![
            placement("widget_notes", 3, ""),
            placement("widget_system_usage", 5, ""),
        ],
    );
    layout
        .widget_sizes
        .insert("widget_notes".into(), WidgetSize::Large4x4);
    dir.save(&layout);
    dir.write("configs/com.deskkit.notes-todo.toml", "壞掉的 = = 內容");
    let summary = migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    assert_eq!(summary.warnings.len(), 1);
    let layout = dir.layout();
    assert_eq!(
        layout.enabled_widgets,
        vec![id("system-monitor"), id("focus")]
    );
    assert_eq!(layout.monitor_layouts["fp"][0].stem, id("focus"));
    assert_eq!(layout.widget_sizes[&id("focus")], WidgetSize::Large4x4);
    assert_eq!(dir.config(&id("focus")).values["mode"], "todo");
    assert_eq!(
        fs::read_to_string(dir.0.join("configs/com.deskkit.focus.toml.corrupt-0")).unwrap(),
        "壞掉的 = = 內容"
    );
}

/// 只剩帳號憑證（小工具已從桌面移除）時也會搬。
#[test]
fn 只有憑證時也會搬移() {
    let dir = TempDir::new("tokens");
    dir.save(&PersistedLayout {
        onboarding_completed: true,
        ..PersistedLayout::default()
    });
    dir.write("secrets/calendar-google.bin", b"token");
    let summary = migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    assert_eq!((summary.credentials, summary.moved.len()), (1, 0));
    assert_eq!(
        list_files(&dir.0, SECRETS_DIR).unwrap(),
        vec!["secrets/calendar-google--com_ddeskkit_dtime.bin"]
    );
}

#[test]
fn 被竄改的日誌不會用來刪除檔案() {
    let dir = build("journal", false);
    let victim = TempDir::new("victim");
    victim.write("a.txt", b"keep");
    let mut journal = serde_json::json!({
        "version": 1, "id": "x", "backup": "backups/b", "keys": {}, "held": [], "retained": [],
        "created": [{"rel": "secrets/../../a.txt", "sha256": ""}], "old": []
    });
    let expected = world(&dir);
    for rel in [
        "secrets/../../a.txt",
        "C:/a.txt",
        "secrets\\..\\a.txt",
        "/a",
        "",
    ] {
        journal["created"][0]["rel"] = rel.into();
        let parsed: Journal = serde_json::from_value(journal.clone()).unwrap();
        assert!(!journal_paths_are_safe(&parsed), "{rel}");
    }
    dir.write(JOURNAL_FILE, serde_json::to_vec(&journal).unwrap());
    migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    assert_eq!(world(&dir), expected);
    assert!(victim.0.join("a.txt").exists());
    assert_eq!(list_files(&dir.0, JOURNAL_DIR).unwrap().len(), 1, "另存");
}

#[test]
fn 複本試跑的摘要不含私人內容並拒絕正在使用的資料夾() {
    let dir = build("cli", true);
    let live = TempDir::new("live");
    let options = CopyOptions {
        first_run_order: &[],
        now: now(),
        utc_offset_minutes: 0,
    };
    let expected = world(&dir);
    assert!(run_on_copy(&dir.0, &dir.0, &options).is_err());
    let inner = dir.0.join("configs");
    assert!(run_on_copy(&inner, &dir.0, &options).is_err());
    assert!(run_on_copy(&dir.0.join("nope"), &live.0, &options).is_err());
    assert_eq!(world(&dir), expected);
    let text = run_on_copy(&dir.0, &live.0, &options).unwrap();
    assert!(text.contains("com.deskkit.notes-todo#2 -> com.deskkit.focus"));
    for private in [TODO_TEXT, "dpapi", "情境1", "calendar-google", "提醒"] {
        assert!(!text.contains(private), "{private}");
    }
    assert_eq!(world(&dir), expected);
    assert_eq!(live.digest(&[]), BTreeMap::new());
    assert!(
        run_on_copy(&dir.0, &live.0, &options)
            .unwrap()
            .contains("沒有需要整併")
    );
}

/// 寫入前目標已存在時不覆寫。
#[test]
fn 絕不覆寫既有檔案() {
    let dir = TempDir::new("nooverwrite");
    write_atomic(&dir.0.join("a.toml"), b"mine", false).unwrap();
    let disk = Disk {
        root: &dir.0,
        hook: OK,
    };
    assert!(disk.write_new("a.toml", b"other").is_err());
    assert_eq!(fs::read(dir.0.join("a.toml")).unwrap(), b"mine");
}
