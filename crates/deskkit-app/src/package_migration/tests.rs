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

use deskkit_common::family::migration::renamed_legacy;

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
        fn walk(root: &Path, dir: &Path, skip: &[&str], out: &mut BTreeMap<String, String>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, skip, out);
                } else {
                    let rel = path.strip_prefix(root).unwrap().to_string_lossy();
                    let rel = rel.replace('\\', "/");
                    if !skip.iter().any(|s| rel.starts_with(s)) {
                        out.insert(rel, sha256_hex(&fs::read(&path).unwrap()));
                    }
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.0, &self.0, skip, &mut out);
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
                    local_keys: BTreeSet::new(),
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
            held: &Held::default(),
            first_run_order: &["com.deskkit.clock"],
            now: now(),
            utc_offset_minutes: 480,
            clean_up,
            free_bytes: Some(1 << 40),
        },
        hook,
    )
}

const OK: StepHook<'static> = &|_| Ok(());

fn resumed(cleaned: bool) -> Outcome {
    Outcome::Resumed {
        cleaned,
        waiting: Vec::new(),
    }
}

/// 留在原處的小工具：（鍵、擋住它的檔案、是否被佔用）。
fn held_by(dir: &TempDir, waiting: &[HeldWidget]) -> Vec<(String, Option<(String, bool)>)> {
    let rel = |issue: &FileIssue| {
        let rel = issue.path.strip_prefix(&dir.0).unwrap();
        (rel.to_string_lossy().replace('\\', "/"), issue.in_use)
    };
    waiting
        .iter()
        .map(|w| (w.key.clone(), w.issue.as_ref().map(rel)))
        .collect()
}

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
    assert_eq!(launch(&dir, CleanUp::Keep, OK).unwrap(), resumed(false));
    assert_eq!(dir.digest(&[]), after_files);
    assert_eq!(
        launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
        resumed(true)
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
    let mut swept_layout = layout.clone();
    let day = 24 * 60 * 60 * 1_000;
    for at in 1..=10 {
        let swept =
            crate::removal::sweep_removed_instances(&keep, &mut swept_layout, &removal, at * day);
        assert_eq!(swept.is_empty(), at < 10);
        assert!(swept.iter().all(|key| *key == id("battery#4")));
    }
    assert!(dir.config(&countdown).values.contains_key(MARK));
    assert!(
        dir.0
            .join(format!("widget-data/{countdown}/kv.json"))
            .exists()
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
    // 只是推斷：先補回編號，不在同一次啟動刪除任何舊檔案
    let files = user_files(&dir);
    assert_eq!(
        launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
        resumed(false)
    );
    assert_eq!(dir.layout().retained_instances, retained);
    for rel in files.keys() {
        assert!(dir.0.join(rel).exists(), "{rel}");
    }
    assert_eq!(
        launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
        resumed(true)
    );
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
    let held = Held {
        packages: [id("notes-todo")].into(),
        ..Held::default()
    };
    let before = dir.digest(&[]);
    let options = Options {
        data_dir: &dir.0,
        held: &held,
        first_run_order: &[],
        now: now(),
        utc_offset_minutes: 0,
        clean_up: CleanUp::Now,
        free_bytes: None,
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

    // 註冊表是空的（找不到任何套件）：全部保留（18 個舊套件，加上有模式要分出去的「待辦」）
    assert_eq!(
        held_packages(&PackageRegistry::default()).packages.len(),
        19
    );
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
    assert_eq!(layout.removed_bundled, vec![id("focus"), id("timer")]);
    for old in ["notes-todo", "pomodoro#2"] {
        let item = summary.moved.iter().find(|m| m.old_key == id(old)).unwrap();
        assert!(!item.enabled && !layout.enabled_widgets.contains(&item.new_key));
        assert_eq!(dir.config(&item.new_key).values[MARK], id(old));
        let primary = package_of(&item.new_key) == item.new_key;
        assert!(primary || layout.retained_instances.contains(&item.new_key));
    }
}

/// 舊的媒體小工具都移除過，但桌面上已有新的「媒體」：整併後不可消失。
#[test]
fn 使用中的整合套件不會被隱藏() {
    let dir = TempDir::new("in-use");
    dir.save(&PersistedLayout {
        enabled_widgets: vec![id("media")],
        removed_bundled: vec![id("media-player"), id("quick-actions")],
        onboarding_completed: true,
        ..PersistedLayout::default()
    });
    migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    let layout = dir.layout();
    assert_eq!(layout.enabled_widgets, [id("media")]);
    assert_eq!(layout.removed_bundled, Vec::<String>::new());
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
        "version": 1, "id": "x", "backup": "backups/b", "keys": {},
        "held": {"packages": [], "keys": []}, "retained": [],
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

/// （舊套件、新套件、模式、每個設定的（舊鍵、值、新鍵））
type ExpectedRow = (
    &'static str,
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str, &'static str)],
);

/// 改名的設定鍵與新的模式：手寫的對照，不由 `migrate_config` 推算。每個值都與預設值不同。
const EXPECTED: &[ExpectedRow] = &[
    (
        "system-usage",
        "system-monitor",
        "overview",
        &[
            ("display_mode", "cpu", "display_mode"),
            ("chart_style", "sparkline_combo", "chart_style"),
            ("show_freq", "false", "show_freq"),
            ("high_load_threshold", "71", "overview_high_load_threshold"),
        ],
    ),
    (
        "cpu-cores",
        "system-monitor",
        "cpu",
        &[
            ("high_load_threshold", "72", "cpu_high_load_threshold"),
            ("show_temperature", "false", "cpu_show_temperature"),
            ("display_style", "cores", "cpu_display_style"),
        ],
    ),
    (
        "memory",
        "system-monitor",
        "memory",
        &[
            ("display_style", "trend", "memory_display_style"),
            ("high_threshold", "73", "high_threshold"),
        ],
    ),
    (
        "gpu-monitor",
        "system-monitor",
        "gpu",
        &[
            ("high_load_threshold", "74", "gpu_high_load_threshold"),
            ("show_temperature", "false", "gpu_show_temperature"),
            ("display_style", "ring", "gpu_display_style"),
        ],
    ),
    (
        "top-processes",
        "system-monitor",
        "processes",
        &[
            ("sort_by", "memory", "sort_by"),
            ("display_style", "bars", "processes_display_style"),
        ],
    ),
    (
        "storage",
        "io-network",
        "disk-space",
        &[
            ("show_free", "true", "show_free"),
            ("display_style", "bars_list", "disk_space_display_style"),
        ],
    ),
    (
        "disk-activity",
        "io-network",
        "disk-io",
        &[
            ("high_activity_threshold", "61", "high_activity_threshold"),
            ("display_style", "ring", "disk_io_display_style"),
        ],
    ),
    (
        "network-status",
        "io-network",
        "network",
        &[
            ("decimal_bits", "true", "decimal_bits"),
            ("privacy_mask", "true", "privacy_mask"),
            ("display_style", "speed_gauges", "network_display_style"),
        ],
    ),
    (
        "battery",
        "power",
        "multi-device",
        &[
            ("include_host_battery", "false", "include_host_battery"),
            ("show_wireless", "false", "show_wireless"),
            ("show_protocol", "true", "show_protocol"),
            ("low_battery_warn", "22", "low_battery_warn"),
            ("display_style", "rings", "multi_device_display_style"),
        ],
    ),
    (
        "device-battery",
        "power",
        "single-device",
        &[
            ("target_mode", "slot_2", "target_mode"),
            ("device_keyword", "滑鼠", "device_keyword"),
            ("low_battery_warn", "23", "low_battery_warn"),
            (
                "display_style",
                "horizontal_bar",
                "single_device_display_style",
            ),
            ("show_protocol", "true", "show_protocol"),
        ],
    ),
    (
        "calendar",
        "time",
        "calendar",
        &[
            ("start_monday", "true", "start_monday"),
            ("show_lunar", "false", "calendar_show_lunar"),
            ("display_style", "month_grid", "calendar_display_style"),
            ("show_events", "false", "show_events"),
            ("ics_url", "dpapi:v1:ics", "ics_url"),
            ("google_client_id", "gid", "google_client_id"),
            (
                "google_client_secret",
                "dpapi:v1:gs",
                "google_client_secret",
            ),
            ("ms_client_id", "mid", "ms_client_id"),
        ],
    ),
    (
        "clock",
        "time",
        "clock",
        &[
            ("use_24h", "false", "use_24h"),
            ("show_seconds", "true", "show_seconds"),
            ("show_lunar", "false", "clock_show_lunar"),
            ("display_style", "analog_hands", "clock_display_style"),
        ],
    ),
    (
        "countdown",
        "time",
        "countdown",
        &[
            ("title", "旅行", "title"),
            ("target_date", "2027-01-02", "target_date"),
            ("repeat_yearly", "true", "repeat_yearly"),
            ("display_style", "precise", "countdown_display_style"),
        ],
    ),
    (
        "time-progress",
        "time",
        "progress",
        &[
            ("display_style", "rings", "progress_display_style"),
            ("focus_scope", "month", "focus_scope"),
            ("start_monday", "true", "start_monday"),
        ],
    ),
    (
        "notes-todo",
        "focus",
        "todo",
        &[
            ("google_client_id", "gid", "google_client_id"),
            (
                "google_client_secret",
                "dpapi:v1:gs",
                "google_client_secret",
            ),
            ("ms_client_id", "mid", "ms_client_id"),
            ("apple_id", "a@example.com", "apple_id"),
            ("apple_app_password", "dpapi:v1:pw", "apple_app_password"),
        ],
    ),
    (
        "pomodoro",
        "timer",
        "pomodoro",
        &[
            ("phase", "long_break", "phase"),
            ("work_minutes", "50", "work_minutes"),
            ("display_style", "dashboard", "display_style"),
        ],
    ),
    (
        "media-player",
        "media",
        "now-playing",
        &[
            ("display_style", "studio", "display_style"),
            ("show_source_app", "false", "show_source_app"),
            ("show_timeline", "false", "show_timeline"),
            ("audio_devices_state", "x", "audio_devices_state"),
        ],
    ),
    (
        "quick-actions",
        "media",
        "volume-mixer",
        &[("volume_step", "10", "volume_step")],
    ),
];

/// 逐一整併每個舊套件，結果必須與手寫的對照完全相同，而且是新 Manifest 認得的鍵與選項。
#[test]
fn 改名的設定與手寫的對照一致() {
    assert_eq!(EXPECTED.len(), 18);
    for (old, new, mode, keys) in EXPECTED {
        let legacy = legacy_manifest(&id(old)).unwrap();
        let mut covered: Vec<&str> = keys.iter().map(|(key, _, _)| *key).collect();
        covered.sort_unstable();
        let mut declared: Vec<&str> = legacy.config.iter().map(|f| f.key.as_str()).collect();
        declared.sort_unstable();
        assert_eq!(covered, declared, "{old}：對照表要涵蓋每一個設定");

        let dir = TempDir::new("table");
        dir.save(&PersistedLayout {
            enabled_widgets: vec![id(old)],
            onboarding_completed: true,
            ..PersistedLayout::default()
        });
        let config = StoredConfig {
            values: keys
                .iter()
                .map(|(key, value, _)| ((*key).to_string(), (*value).to_string()))
                .collect(),
            user_set: keys.iter().map(|(key, _, _)| (*key).to_string()).collect(),
        };
        dir.write(
            &format!("configs/{}.toml", id(old)),
            stored_config_bytes(&config).unwrap(),
        );
        migrated(launch(&dir, CleanUp::Now, OK).unwrap());
        let mut expected: BTreeMap<String, String> = keys
            .iter()
            .map(|(_, value, key)| ((*key).to_string(), (*value).to_string()))
            .collect();
        let user_set: BTreeSet<String> = expected.keys().cloned().collect();
        expected.insert("mode".to_string(), (*mode).to_string());
        assert_eq!(dir.layout().enabled_widgets, [id(new)]);
        let result = dir.config(&id(new));
        assert_eq!(result.values, expected, "{old}");
        assert_eq!(result.user_set, user_set, "{old}");

        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../widgets/widget-{new}/manifest.toml"));
        let manifest = WidgetManifest::from_toml_str(&fs::read_to_string(path).unwrap()).unwrap();
        for (key, value) in &expected {
            let field = manifest.config.iter().find(|f| f.key == *key);
            if field.is_none() && key == "mode" && ["focus", "power"].contains(new) {
                // 待辦與裝置電量只有一種內容，不宣告模式；電量的舊模式在讀取時換成新的設定
                continue;
            }
            let field = field.unwrap_or_else(|| unreachable!("{new} 沒有設定 {key}"));
            assert!(
                field.options.is_empty() || field.options.iter().any(|o| o.value == *value),
                "{new}.{key} 沒有選項 {value}"
            );
        }
    }
}

/// 以指定的共用模式開著檔案（0：別人不能讀寫；1：別人只能讀）。
fn open_shared(path: &Path, share: u32) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt as _;
    fs::OpenOptions::new()
        .read(true)
        .share_mode(share)
        .open(path)
        .unwrap()
}

fn backups(dir: &TempDir) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir.0.join(BACKUPS_DIR)) else {
        return Vec::new();
    };
    entries
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

/// 與整併無關的檔案讀不到、名稱奇怪或太大：略過並列在說明裡，不影響整併。
#[test]
fn 無關的檔案不會擋住整併() {
    use std::os::windows::ffi::OsStringExt as _;

    let dir = build("foreign", false);
    dir.write("widget-data/com.example.third/kv.json", b"{}");
    dir.write(
        "widget-data/com.example.third/big/cache.db",
        vec![7_u8; 5 << 20],
    );
    dir.write("foreign.json", b"{}");
    dir.write("configs/com.example.third.toml.bak", b"locked");
    fs::create_dir_all(dir.0.join("configs/com.deskkit.disk-activity.toml")).unwrap();
    let odd = std::ffi::OsString::from_wide(&[0xD800, u16::from(b'x')]);
    fs::write(dir.0.join(CONFIGS_DIR).join(odd), b"x").unwrap();
    let expected = world(&dir);
    let locked = open_shared(&dir.0.join("foreign.json"), 0);
    let locked_config = open_shared(&dir.0.join("configs/com.example.third.toml.bak"), 0);
    let summary = migrated(launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap());
    assert_eq!(summary.unreadable, Vec::new());
    let text = describe(&Outcome::Migrated(summary.clone()));
    assert!(text.contains("沒有放進備份"), "{text}");
    let readme = fs::read_to_string(summary.backup.join(BACKUP_README)).unwrap();
    assert!(readme.contains(BACKUP_SKIPPED) && !readme.contains("foreign.json"));
    let list = fs::read_to_string(summary.backup.join(BACKUP_SKIPPED)).unwrap();
    for name in [
        "- foreign.json\r\n",
        "- configs/com.example.third.toml.bak\r\n",
        "- widget-data/com.example.third\r\n",
    ] {
        assert!(list.contains(name), "{name}: {list}");
    }
    assert!(readme.contains("備份之後的改變") && readme.contains("中斷某個帳號的連結"));
    drop((locked, locked_config));
    assert_eq!(
        launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
        resumed(true)
    );
    assert_eq!(world(&dir), expected);
}

/// 一個小工具的設定被鎖住：只留下它（仍在啟用清單），其餘照常；讀得到之後再搬，不需要備份兩次。
#[test]
fn 讀不到的小工具單獨保留() {
    let dir = build("bad-instance", false);
    let expected = world(&dir);
    let clock = dir.0.join("configs/com.deskkit.clock.toml");
    let kv = dir.0.join("widget-data/com.deskkit.pomodoro#2/kv.json");
    let locks = (open_shared(&clock, 0), open_shared(&kv, 0));
    let summary = migrated(launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap());
    let locked = |rel: &str| Some((rel.to_string(), true));
    let expected_waiting = vec![
        (id("clock"), locked("configs/com.deskkit.clock.toml")),
        (
            id("pomodoro#2"),
            locked("widget-data/com.deskkit.pomodoro#2/kv.json"),
        ),
    ];
    assert_eq!(held_by(&dir, &summary.unreadable), expected_waiting);
    let layout = dir.layout();
    assert!(layout.enabled_widgets.contains(&id("clock")));
    assert!(layout.enabled_widgets.contains(&id("focus")));
    // 收尾那一次與之後仍讀不到：每次都回報，不再備份、不改動任何檔案
    let count = backups(&dir).len();
    match launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap() {
        Outcome::Resumed {
            cleaned: true,
            waiting,
        } => assert_eq!(held_by(&dir, &waiting), expected_waiting),
        other => unreachable!("{other:?}"),
    }
    let files = dir.digest(&["configs/com.deskkit.clock.toml", "widget-data/"]);
    match launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap() {
        Outcome::Waiting(waiting) => assert_eq!(held_by(&dir, &waiting), expected_waiting),
        other => unreachable!("{other:?}"),
    }
    assert_eq!(
        dir.digest(&["configs/com.deskkit.clock.toml", "widget-data/"]),
        files
    );
    assert_eq!(backups(&dir).len(), count);
    drop(locks);
    migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    let after = world(&dir);
    assert_eq!(after.widgets, expected.widgets);
    assert_eq!(after.credentials, expected.credentials);
    assert_clean(&dir);
}

/// 收尾被擋住時照樣回報留下的小工具；擋住的原因解除後，同一次啟動就把它搬走，但它的舊檔案要到
/// 再下一次啟動才刪除。
#[test]
fn 收尾完成的那次啟動就搬走留下的小工具() {
    let dir = build("retry", false);
    let expected = world(&dir);
    let clock_rel = "configs/com.deskkit.clock.toml";
    let clock = open_shared(&dir.0.join(clock_rel), 0);
    let scenes = open_shared(&dir.0.join("scenes.json"), 1);
    let first = migrated(launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap());
    assert!(!first.finished_previous);
    let waiting = |clean_up: CleanUp| match launch(&dir, clean_up, OK).unwrap() {
        Outcome::Resumed {
            cleaned: false,
            waiting,
        } => held_by(&dir, &waiting),
        other => unreachable!("{other:?}"),
    };
    let own = Some((clock_rel.to_string(), true));
    assert_eq!(waiting(CleanUp::OnLaterLaunch), [(id("clock"), own)]);
    drop(clock);
    // 自己的檔案已經讀得到：說明擋住收尾的是哪個檔案
    let held = waiting(CleanUp::OnLaterLaunch);
    assert_eq!(held.len(), 1);
    assert_eq!(
        held[0].1.as_ref().map(|(rel, _)| rel.as_str()),
        Some("scenes.json")
    );
    drop(scenes);
    // 更新仍可能還原：只是等待，不怪任何檔案
    assert_eq!(waiting(CleanUp::Keep), [(id("clock"), None)]);
    assert!(dir.0.join("configs/com.deskkit.notes-todo.toml").exists());

    let second = migrated(launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap());
    assert!(second.finished_previous);
    assert_eq!(second.moved.len(), 1);
    assert_eq!(second.moved[0].old_key, id("clock"));
    let text = describe(&Outcome::Migrated(second.clone()));
    assert!(text.contains("舊檔案已刪除") && text.contains("整併完成"));
    assert!(!dir.0.join("configs/com.deskkit.notes-todo.toml").exists());
    assert!(dir.0.join(clock_rel).exists(), "剛整併的舊檔案不可刪除");
    assert!(second.backup.join(clock_rel).exists());
    assert_eq!(
        launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
        resumed(true)
    );
    let after = world(&dir);
    assert_eq!(after.widgets.len(), expected.widgets.len());
    assert_eq!(after.credentials, expected.credentials);
    assert_clean(&dir);
    assert_eq!(
        launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
        Outcome::NotNeeded
    );
}

/// 使用者移除（隱藏）的小工具這次讀不到：之後搬移時仍然隱藏，等待期間不重複整併。
#[test]
fn 隱藏又讀不到的小工具之後仍然隱藏() {
    let dir = build("hidden-held", false);
    let mut layout = dir.layout();
    let marker = dir.config(&id("clock")).values.get(MARK).cloned();
    assert!(marker.is_some());
    layout.removed_bundled = vec![id("clock")];
    dir.save(&layout);
    let lock = open_shared(&dir.0.join("configs/com.deskkit.clock.toml"), 0);
    migrated(launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap());
    assert_eq!(dir.layout().removed_bundled, [id("clock")]);
    launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap();
    assert!(matches!(
        launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
        Outcome::Waiting(_)
    ));
    drop(lock);
    let summary = migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    assert_eq!(summary.moved.len(), 1);
    assert!(!summary.moved[0].enabled, "不可重新出現在桌面上");
    let layout = dir.layout();
    let new_key = &summary.moved[0].new_key;
    assert_eq!(layout.removed_bundled, Vec::<String>::new());
    assert!(!layout.enabled_widgets.contains(new_key));
    assert!(package_of(new_key) == new_key || layout.retained_instances.contains(new_key));
    assert_eq!(dir.config(new_key).values.get(MARK).cloned(), marker);
}

/// 收尾會改寫的檔案一定在備份裡，不受數量上限影響；略過的項目全部列出。
#[test]
fn 會改寫的檔案一定備份且略過的全部列出() {
    let dir = build("caps", false);
    for n in 0..450 {
        dir.write(&format!("configs/com.example.x{n}.toml"), b"user_set=[]\n");
    }
    let names = [
        "layout.json",
        "layout.json.bak.1",
        "layout.json.bak.2",
        "layout.json.bak.3",
        "scenes.json",
        "scenes.json.bak",
        NOTIFICATIONS_FILE,
    ];
    let before = names.map(|name| fs::read(dir.0.join(name)).unwrap());
    let summary = migrated(launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap());
    for (name, bytes) in names.iter().zip(&before) {
        assert_eq!(
            &fs::read(summary.backup.join(name)).unwrap(),
            bytes,
            "{name}"
        );
    }
    let list = fs::read_to_string(summary.backup.join(BACKUP_SKIPPED)).unwrap();
    let listed = list.lines().filter(|l| l.starts_with("- ")).count();
    assert!(listed >= 150, "{listed}");
    for n in 0..450 {
        let rel = format!("configs/com.example.x{n}.toml");
        assert!(
            summary.backup.join(&rel).exists() || list.contains(&format!("- {rel}\r\n")),
            "{rel}"
        );
    }
}

/// 不是被佔用、而是一直讀不到的檔案：指出是哪一個。
#[test]
fn 一直讀不到的檔案會指出路徑() {
    use std::os::windows::ffi::OsStringExt as _;

    let dir = build("odd-name", false);
    let data = dir.0.join("widget-data/com.deskkit.clock");
    fs::create_dir_all(&data).unwrap();
    let odd = std::ffi::OsString::from_wide(&[0xD800, u16::from(b'x')]);
    fs::write(data.join(odd), b"x").unwrap();
    let summary = migrated(launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap());
    let held = held_by(&dir, &summary.unreadable);
    assert_eq!(held.len(), 1);
    let (rel, in_use) = held[0].1.clone().unwrap();
    assert!(rel.starts_with("widget-data/com.deskkit.clock/") && !in_use);
    assert!(describe(&Outcome::Migrated(summary)).contains("無法讀取"));
}

/// 唯讀的版面、備份與舊設定檔照樣整併。
#[test]
fn 唯讀的檔案不會擋住整併() {
    let dir = build("readonly", false);
    let expected = world(&dir);
    for rel in [
        "layout.json",
        "layout.json.bak.2",
        "scenes.json",
        NOTIFICATIONS_FILE,
        "configs/com.deskkit.clock.toml",
        "widget-data/com.deskkit.notes-todo/kv.json",
        "secrets/todo-google--com_ddeskkit_dnotes-todo.bin",
    ] {
        let path = dir.0.join(rel);
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions).unwrap();
    }
    let summary = migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    assert_eq!(summary.warnings, Vec::<String>::new());
    assert_eq!(world(&dir), expected);
    assert_clean(&dir);
}

/// 版面一直寫不進去：每次失敗都清掉自己的備份；磁碟空間不足時什麼都不寫。
#[test]
fn 重複失敗不會堆積備份() {
    let dir = build("pile", false);
    let originals = user_files(&dir);
    let expected = world(&dir);
    for n in 0..3 {
        let mut layout = dir.layout();
        layout.manager_window_dip = Some([900 + n, 600]);
        dir.save(&layout);
        let lock = open_shared(&dir.0.join(LAYOUT_FILE), 1);
        assert!(launch(&dir, CleanUp::OnLaterLaunch, OK).is_err());
        drop(lock);
        assert_eq!(backups(&dir), Vec::<String>::new());
        assert!(!dir.0.join(JOURNAL_DIR).exists());
    }
    // 行程在備份定案後結束：下次啟動換成新的備份，不留兩份
    let dead_at_layout = |name: &str| {
        if name == "commit layout" {
            DEAD.with(|d| d.set(true));
        }
        if DEAD.with(Cell::get) {
            return Err(io::Error::other("dead"));
        }
        Ok(())
    };
    thread_local!(static DEAD: Cell<bool> = const { Cell::new(false) });
    assert!(launch(&dir, CleanUp::OnLaterLaunch, &dead_at_layout).is_err());
    assert_eq!(backups(&dir).len(), 1);
    let mut layout = dir.layout();
    layout.manager_window_dip = Some([800, 600]);
    dir.save(&layout);

    let full_disk = run(&Options {
        data_dir: &dir.0,
        held: &Held::default(),
        first_run_order: &[],
        now: now(),
        utc_offset_minutes: 0,
        clean_up: CleanUp::Now,
        free_bytes: Some(1 << 20),
    })
    .unwrap_err();
    assert!(
        full_disk
            .downcast_ref::<NotEnoughSpace>()
            .unwrap()
            .needed_mb
            >= 16
    );
    let settings = |files: BTreeMap<String, String>| -> BTreeMap<String, String> {
        files
            .into_iter()
            .filter(|(rel, _)| !rel.starts_with("layout.json"))
            .collect()
    };
    assert_eq!(settings(user_files(&dir)), settings(originals));
    assert_eq!(backups(&dir), Vec::<String>::new());
    migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    assert_eq!(backups(&dir).len(), 1);
    assert_eq!(world(&dir), expected);
}

/// 日誌還沒提交、使用者自己放了同一種新小工具：不可猜成「已整併」而刪掉舊資料。
#[test]
fn 猜測不會造成刪除() {
    let dir = build("guess", false);
    let mut layout = dir.layout();
    layout.enabled_widgets = vec![id("weather")];
    dir.save(&layout);
    let old = fs::read(dir.0.join("widget-data/com.deskkit.notes-todo/kv.json")).unwrap();
    // 寫下日誌後、寫出副本前結束
    let count = Cell::new(false);
    let hook = |name: &str| {
        if name == "commit backup" {
            count.set(true);
        }
        if count.get() {
            return Err(io::Error::other("dead"));
        }
        Ok(())
    };
    assert!(launch(&dir, CleanUp::OnLaterLaunch, &hook).is_err());
    assert!(dir.0.join(JOURNAL_FILE).exists());
    layout.enabled_widgets.push(id("focus"));
    dir.save(&layout);
    write_config(&dir, &id("focus"));
    let mine = fs::read(dir.0.join("configs/com.deskkit.focus.toml")).unwrap();
    for _ in 0..3 {
        launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap();
        assert_eq!(
            fs::read(dir.0.join("configs/com.deskkit.focus.toml")).unwrap(),
            mine
        );
    }
    let layout = dir.layout();
    let todo = layout
        .retained_instances
        .iter()
        .find(|key| dir.config(key).values.get(MARK) == Some(&id("notes-todo")))
        .unwrap();
    assert_eq!(
        fs::read(dir.0.join(format!("widget-data/{todo}/kv.json"))).unwrap(),
        old
    );
}

/// 刪除舊檔案之前：新的副本不見了就補回，備份壞了就重寫；補不回來時舊檔案與日誌都留著。
#[test]
fn 刪除前確認副本與備份() {
    let dir = build("verify", false);
    let expected = world(&dir);
    let summary = migrated(launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap());
    let new_key = |old: &str| {
        let item = summary.moved.iter().find(|m| m.old_key == id(old));
        item.unwrap().new_key.clone()
    };
    let (todo, clock) = (new_key("notes-todo"), new_key("clock"));
    for rel in [
        format!("widget-data/{todo}/kv.json"),
        format!("widget-data/{todo}/files/附件/a.txt"),
        format!("configs/{clock}.toml"),
        format!("configs/{clock}.toml.bak"),
        "secrets/calendar-google--com_ddeskkit_dtime.bin".to_string(),
    ] {
        fs::remove_file(dir.0.join(rel)).unwrap();
    }
    let saved = summary
        .backup
        .join("widget-data/com.deskkit.notes-todo/kv.json");
    fs::write(&saved, "壞掉").unwrap();
    fs::remove_dir_all(summary.backup.join("configs")).unwrap();
    assert_eq!(
        launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
        resumed(true)
    );
    assert_eq!(world(&dir), expected);
    assert!(fs::read_to_string(&saved).unwrap().contains(TODO_TEXT));
    assert!(
        summary
            .backup
            .join("configs/com.deskkit.clock.toml")
            .exists()
    );
    assert_clean(&dir);

    // 補不回來：不刪除，也不影響其他小工具
    let dir = build("verify-stop", false);
    let summary = migrated(launch(&dir, CleanUp::Keep, OK).unwrap());
    let todo = &summary
        .moved
        .iter()
        .find(|m| m.old_key == id("notes-todo"))
        .unwrap()
        .new_key;
    fs::remove_file(dir.0.join(format!("widget-data/{todo}/files/附件/a.txt"))).unwrap();
    let old = dir
        .0
        .join("widget-data/com.deskkit.notes-todo/files/附件/a.txt");
    fs::write(&old, "{\"notes_v1\":\"又改過\"}").unwrap();
    fs::remove_dir_all(&summary.backup).unwrap();
    assert_eq!(
        launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
        resumed(false)
    );
    assert!(fs::read_to_string(&old).unwrap().contains("又改過"));
    assert!(dir.0.join(JOURNAL_FILE).exists());
    assert!(!dir.0.join("configs/com.deskkit.clock.toml").exists());
}

/// 收尾的步驟互不相依：情境檔被鎖住時，提醒照樣換鍵。
#[test]
fn 情境寫不進去時提醒仍會換鍵() {
    let dir = build("finish", false);
    let expected = world(&dir);
    let lock = open_shared(&dir.0.join("scenes.json"), 1);
    let summary = migrated(launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap());
    assert_eq!(summary.warnings.len(), 1);
    let raw = fs::read_to_string(dir.0.join(NOTIFICATIONS_FILE)).unwrap();
    assert!(!raw.contains("com.deskkit.pomodoro") && raw.contains("com.deskkit.timer"));
    assert!(
        fs::read_to_string(dir.0.join("scenes.json.bak"))
            .unwrap()
            .contains("com.deskkit.focus")
    );
    assert_eq!(
        pending_renames(&dir.0).get(&id("notes-todo")),
        summary
            .moved
            .iter()
            .find(|m| m.old_key == id("notes-todo"))
            .map(|m| &m.new_key)
    );
    // 仍寫不進去：不刪除任何舊檔案
    assert_eq!(
        launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
        resumed(false)
    );
    assert!(dir.0.join("configs/com.deskkit.clock.toml").exists());
    drop(lock);
    launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap();
    assert_eq!(world(&dir), expected);
    assert_clean(&dir);
}

/// 新鍵底下有以前留下的過期提醒：搬過去的（未來的）那一則留下。整併後新的小工具自己重新預約的則以
/// 新的為準，收尾重做也一樣。
#[test]
fn 過期的提醒不會蓋過搬過去的提醒() {
    let dir = build("stale-reminder", false);
    let mut layout = dir.layout();
    layout
        .enabled_widgets
        .retain(|key| !key.contains("pomodoro") && !key.contains("notes-todo"));
    layout.enabled_widgets.push(id("pomodoro"));
    dir.save(&layout);
    let note = |entries: &[(&str, &str, i64)]| {
        let scheduled: Vec<_> = entries
            .iter()
            .map(|(key, name, at)| {
                serde_json::json!({"instance_key": id(key), "id": name, "at_ms": at,
                    "notification": {"title": "t", "body": ""}})
            })
            .collect();
        let store = serde_json::json!({"version": 1, "global_enabled": true,
            "per_widget": {}, "scheduled": scheduled});
        dir.write(NOTIFICATIONS_FILE, store.to_string());
    };
    let scheduled = || -> Vec<(String, String, i64)> {
        let raw = fs::read_to_string(dir.0.join(NOTIFICATIONS_FILE)).unwrap();
        let store: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let entries = store["scheduled"].as_array().unwrap();
        entries
            .iter()
            .map(|e| {
                let text = |f: &str| e[f].as_str().unwrap().to_string();
                (
                    text("instance_key"),
                    text("id"),
                    e["at_ms"].as_i64().unwrap(),
                )
            })
            .collect()
    };
    let future = 2_000_000_000_000;
    // 不確定會配到第幾個：每一個可能的新鍵都放一則過期的
    let mut before = vec![("pomodoro", "phase-end", future)];
    before.extend(["timer", "timer#2", "timer#3", "timer#4"].map(|key| (key, "phase-end", 5)));
    note(&before);
    // 情境檔寫不進去：收尾未完成，下次啟動會重做
    let lock = open_shared(&dir.0.join("scenes.json"), 1);
    let summary = migrated(launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap());
    let new_key = summary
        .moved
        .iter()
        .find(|m| m.old_key == id("pomodoro"))
        .map(|m| m.new_key.clone())
        .unwrap();
    let phase = |key: &str| -> Vec<i64> {
        scheduled()
            .into_iter()
            .filter(|(k, name, _)| k == key && name == "phase-end")
            .map(|(_, _, at)| at)
            .collect()
    };
    assert_eq!(phase(&new_key), [future]);
    // 新的小工具重新預約，檔案裡又有舊鍵的（舊版寫入）：收尾時以新的為準
    let short = new_key.strip_prefix("com.deskkit.").unwrap().to_string();
    note(&[
        (&short, "phase-end", future + 7),
        ("pomodoro", "phase-end", future),
    ]);
    drop(lock);
    launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap();
    assert_eq!(
        scheduled(),
        [(new_key, "phase-end".to_string(), future + 7)]
    );
}

/// 一個步驟裡有好幾次檔案動作的，停在動作之間：版面寫入（暫存檔、備份輪替）與版面備份更新。
#[test]
fn 步驟做到一半中斷() {
    type Partial = fn(&Path);
    let write_tmp: Partial = |root| {
        fs::write(root.join("layout.json.tmp"), b"{ half").unwrap();
    };
    let rotate_two: Partial = |root| {
        fs::rename(
            root.join("layout.json.bak.2"),
            root.join("layout.json.bak.3"),
        )
        .unwrap();
        fs::write(root.join("layout.json.tmp"), b"{}").unwrap();
    };
    let rotate_all: Partial = |root| {
        fs::rename(
            root.join("layout.json.bak.2"),
            root.join("layout.json.bak.3"),
        )
        .unwrap();
        fs::rename(
            root.join("layout.json.bak.1"),
            root.join("layout.json.bak.2"),
        )
        .unwrap();
        fs::copy(root.join("layout.json"), root.join("layout.json.bak.1")).unwrap();
    };
    let refresh_one: Partial = |root| {
        fs::copy(root.join("layout.json"), root.join("layout.json.bak.1")).unwrap();
        fs::write(root.join("layout.json.bak.2.tmp"), b"{ half").unwrap();
    };
    let refresh_two: Partial = |root| {
        fs::copy(root.join("layout.json"), root.join("layout.json.bak.1")).unwrap();
        fs::copy(root.join("layout.json"), root.join("layout.json.bak.2")).unwrap();
    };
    for (step, partial) in [
        ("commit layout", write_tmp),
        ("commit layout", rotate_two),
        ("commit layout", rotate_all),
        ("refresh layout backups", refresh_one),
        ("refresh layout backups", refresh_two),
    ] {
        let dir = build("half", false);
        let expected = world(&dir);
        let dead = Cell::new(false);
        let _ = launch(&dir, CleanUp::OnLaterLaunch, &|name: &str| {
            if name == step && !dead.replace(true) {
                partial(&dir.0);
            }
            if dead.get() {
                return Err(io::Error::other("dead"));
            }
            Ok(())
        });
        assert!(dead.get(), "{step}");
        for _ in 0..3 {
            launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap();
        }
        assert_eq!(world(&dir), expected, "{step}");
        // 輪替到一半中斷會少一份版面備份，之後的儲存才補上
        for n in 1..=3 {
            let path = dir.0.join(format!("layout.json.bak.{n}"));
            if !path.exists() {
                fs::copy(dir.0.join(LAYOUT_FILE), path).unwrap();
            }
        }
        let _ = fs::remove_file(dir.0.join("layout.json.tmp"));
        assert_clean(&dir);
        assert_eq!(backups(&dir).len(), 1, "{step}");
    }
}

/// 整併前匯出的版面檔：舊鍵對到本機同一種小工具，不佔用別種模式的鍵。
#[test]
fn 匯入舊版匯出的版面檔() {
    let dir = build("import", false);
    let old = load_scenes(&dir.0.join("scenes.json"));
    migrated(launch(&dir, CleanUp::Now, OK).unwrap());
    let mine = load_scenes(&dir.0.join("scenes.json"));
    // 自己匯出過的：與這台電腦整併的結果相同
    for (old, mine) in old.scenes.iter().zip(&mine.scenes) {
        let mut content = old.content.clone();
        migrate_imported(&mut content, &dir.0, &[]);
        let keys = |c: &SceneContent| -> Vec<String> {
            c.instances.iter().map(|i| i.key.clone()).collect()
        };
        assert_eq!(keys(&content), keys(&mine.content));
        assert_eq!(content.stacks, mine.content.stacks);
        assert_eq!(
            content.instances[0].config,
            mine.content.instances[0].config
        );
    }

    // 別人的電腦：本機的 `focus` 是待辦、桌面上還有剛加入的 `focus#2`
    let local = TempDir::new("import-local");
    let todo = StoredConfig {
        values: [("mode".to_string(), "todo".to_string())].into(),
        ..StoredConfig::default()
    };
    local.write(
        "configs/com.deskkit.focus.toml",
        stored_config_bytes(&todo).unwrap(),
    );
    let mut content = old.scenes[1].content.clone();
    content.instances[1].key = id("pomodoro");
    content.stacks[0].widget_ids[1] = id("pomodoro");
    migrate_imported(&mut content, &local.0, &[id("focus#2")]);
    assert_eq!(content.instances[0].key, id("focus"));
    assert_eq!(content.instances[1].key, id("timer"));
    assert_eq!(content.instances[1].config["mode"], "pomodoro");
    assert_eq!(content.stacks[0].widget_ids, [id("focus"), id("timer")]);
    // 已是新格式：不動
    let same = content.clone();
    migrate_imported(&mut content, &local.0, &[]);
    assert_eq!(content, same);
}

/// 「專注與待辦」裡的番茄鐘搬到「計時」（`MODE_SPLITS`）。
mod mode_split {
    use super::*;

    const RUNNING: &str = "v1;0;1;900;1790000900000;2";
    const LOG: &str = "v1;2026-12-24:4:100";
    const END_MS: u64 = 1_790_000_900_000;

    fn put(dir: &TempDir, key: &str, mode: Option<&str>, notes: &str) {
        let mut config = StoredConfig::default();
        for (name, value) in [
            ("display_style", "bar_minimal"),
            ("phase", "short_break"),
            ("work_minutes", "40"),
            ("todo_layout", "grid"),
            ("google_client_secret", SECRET_TEXT),
            (MARK, key),
        ] {
            config.values.insert(name.into(), value.into());
        }
        config.user_set.insert("work_minutes".into());
        if let Some(mode) = mode {
            config.values.insert("mode".into(), mode.into());
        }
        let bytes = stored_config_bytes(&config).unwrap();
        dir.write(&format!("configs/{key}.toml"), &bytes);
        dir.write(&format!("configs/{key}.toml.bak"), &bytes);
        let kv = BTreeMap::from([
            ("notes_v1", notes),
            ("pomodoro_state", RUNNING),
            ("pomodoro_history", LOG),
        ]);
        dir.write(
            &format!("widget-data/{key}/kv.json"),
            serde_json::to_vec(&kv).unwrap(),
        );
    }

    fn kv(dir: &TempDir, key: &str, name: &str) -> Option<String> {
        let raw = fs::read(dir.0.join(format!("widget-data/{key}/kv.json"))).ok()?;
        serde_json::from_slice::<BTreeMap<String, String>>(&raw)
            .unwrap()
            .remove(name)
    }

    fn value(dir: &TempDir, key: &str, name: &str) -> Option<String> {
        dir.config(key).values.remove(name)
    }

    fn scene(items: &[(&str, &str)]) -> Scene {
        Scene {
            id: "scene-1".into(),
            name: "工作".into(),
            content: SceneContent {
                monitors: vec![BundleMonitor {
                    ref_id: 0,
                    primary: true,
                    cols: 12,
                    rows: 8,
                    origin_dip: [0, 0],
                }],
                instances: (0i32..)
                    .zip(items)
                    .map(|(col, (key, mode))| BundleInstance {
                        key: id(key),
                        package_version: "1.0.0".into(),
                        name: "卡片".into(),
                        size: WidgetSize::Medium4x2,
                        monitor_ref: 0,
                        col,
                        row: 0,
                        config: BTreeMap::from([
                            ("mode".to_string(), (*mode).to_string()),
                            ("todo_layout".to_string(), "grid".to_string()),
                        ]),
                        local_keys: BTreeSet::new(),
                        tone: None,
                        font: None,
                        category: Some("custom:1".into()),
                    })
                    .collect(),
                stacks: vec![SmartStackGroup {
                    stack_id: "s1".into(),
                    widget_ids: items.iter().map(|(key, _)| id(key)).collect(),
                    active_index: 0,
                    auto_rotate: false,
                }],
            },
        }
    }

    /// 桌面上：待辦、沒有內容的番茄鐘 `#2`、藏著待辦的番茄鐘 `#3`；`#4` 是已移除的番茄鐘。
    /// 情境：`#3` 用到待辦，第一張待辦卡片在情境裡是番茄鐘。
    fn build_split(tag: &str) -> TempDir {
        let dir = TempDir::new(tag);
        put(&dir, &id("focus"), Some("todo"), "[ ] 桌面上的待辦");
        put(&dir, &id("focus#2"), Some("pomodoro"), "");
        put(&dir, &id("focus#3"), Some("pomodoro"), "[ ] 買牛奶");
        put(&dir, &id("focus#4"), Some("pomodoro"), "");
        put(&dir, &id("focus#5"), None, "[ ] 從未改過設定");
        let on = ["focus#2", "focus", "focus#3", "focus#5"].map(id);
        let mut layout = PersistedLayout {
            enabled_widgets: on.to_vec(),
            onboarding_completed: true,
            removed_bundled: vec![id("media")],
            ..PersistedLayout::default()
        };
        for (n, key) in (0i32..).zip(&on) {
            layout
                .monitor_layouts
                .entry("fp".into())
                .or_default()
                .push(placement(key, n, ""));
        }
        layout
            .widget_sizes
            .insert(id("focus#2"), WidgetSize::Large4x4);
        layout
            .widget_fonts
            .insert(id("focus#2"), "Noto Sans TC".into());
        layout
            .widget_categories
            .insert(id("focus"), "custom:1".into());
        layout.custom_categories = vec![deskkit_common::CustomCategory {
            id: "custom:1".into(),
            name: "我的分類".into(),
            color_hue: 30,
        }];
        layout.smart_stacks = vec![SmartStackGroup {
            stack_id: "stack-1".into(),
            widget_ids: vec![id("focus#5"), id("focus#2")],
            active_index: 1,
            auto_rotate: true,
        }];
        dir.save(&layout);
        save_scenes(
            &dir.0.join("scenes.json"),
            &SceneFile {
                scenes: vec![scene(&[
                    ("focus", "pomodoro"),
                    ("focus#2", "pomodoro"),
                    ("focus#3", "todo"),
                ])],
                ..SceneFile::default()
            },
        )
        .unwrap();
        let store = serde_json::json!({
            "version": 1, "global_enabled": true,
            "per_widget": {id("focus"): false},
            "scheduled": [{
                "instance_key": id("focus#2"), "id": "phase-end", "at_ms": END_MS,
                "notification": {"title": "專注結束", "body": ""}
            }],
        });
        dir.write(NOTIFICATIONS_FILE, serde_json::to_vec(&store).unwrap());
        dir.write("secrets/todo-google--com_ddeskkit_dfocus.bin", b"token");
        dir
    }

    #[allow(clippy::too_many_lines)]
    /// 分家完成後使用者看到的內容。`cleaned`：舊檔案已經可以刪除。
    fn assert_split(dir: &TempDir, cleaned: bool) {
        let layout = dir.layout();
        assert_eq!(
            layout.enabled_widgets,
            ["timer", "focus", "timer#2", "focus#5"].map(id)
        );
        // 搬走的：設定、執行中的倒數與紀錄都在；待辦與帳號的設定不帶走
        for (key, old) in [("timer", "focus#2"), ("timer#2", "focus#3")] {
            let key = id(key);
            for (name, wanted) in [
                ("mode", "pomodoro"),
                ("display_style", "bar_minimal"),
                ("phase", "short_break"),
                ("work_minutes", "40"),
                (MARK, &id(old)),
            ] {
                assert_eq!(
                    value(dir, &key, name).as_deref(),
                    Some(wanted),
                    "{key} {name}"
                );
            }
            assert_eq!(value(dir, &key, "todo_layout"), None);
            assert_eq!(value(dir, &key, "google_client_secret"), None);
            assert!(dir.config(&key).user_set.contains("work_minutes"));
            assert_eq!(kv(dir, &key, "pomodoro_state").as_deref(), Some(RUNNING));
            assert_eq!(kv(dir, &key, "pomodoro_history").as_deref(), Some(LOG));
        }
        // 位置、尺寸、字型、堆疊
        let places = &layout.monitor_layouts["fp"];
        let col_of = |key: &str| {
            places
                .iter()
                .find(|p| p.stem == id(key))
                .map(|p| p.grid_col)
        };
        assert_eq!(
            ["timer", "focus", "timer#2", "focus#5"].map(col_of),
            [Some(0), Some(1), Some(2), Some(3)]
        );
        assert_eq!(layout.widget_sizes[&id("timer")], WidgetSize::Large4x4);
        assert_eq!(layout.widget_sizes[&id("timer#2")], WidgetSize::Medium4x2);
        assert_eq!(layout.widget_fonts[&id("timer")], "Noto Sans TC");
        assert_eq!(
            layout.smart_stacks[0].widget_ids,
            [id("focus#5"), id("timer")]
        );
        // 以套件記錄的資料：複製，來源不變
        for package in ["focus", "timer"] {
            assert_eq!(layout.widget_categories[&id(package)], "custom:1");
        }
        assert_eq!(layout.removed_bundled, [id("media")]);
        assert!(
            dir.0
                .join("secrets/todo-google--com_ddeskkit_dfocus.bin")
                .exists()
        );
        // 待辦卡片原封不動
        for (key, notes, mode) in [
            ("focus", "[ ] 桌面上的待辦", Some("todo")),
            ("focus#5", "[ ] 從未改過設定", None),
        ] {
            assert_eq!(kv(dir, &id(key), "notes_v1").as_deref(), Some(notes));
            assert_eq!(value(dir, &id(key), "mode").as_deref(), mode);
            assert_eq!(value(dir, &id(key), "todo_layout").as_deref(), Some("grid"));
        }
        // 藏在番茄鐘裡的待辦：停用但保留，成為待辦
        assert_eq!(
            kv(dir, &id("focus#3"), "notes_v1").as_deref(),
            Some("[ ] 買牛奶")
        );
        assert!(layout.retained_instances.contains(&id("focus#3")));
        assert_eq!(value(dir, &id("focus#3"), "mode").as_deref(), Some("todo"));
        // 沒有內容的舊鍵清掉
        assert_eq!(
            dir.0.join("widget-data").join(id("focus#2")).exists(),
            !cleaned
        );
        assert_eq!(
            dir.0
                .join("configs")
                .join(format!("{}.toml", id("focus#2")))
                .exists(),
            !cleaned
        );
        // 情境：每個項目依自己存的模式
        let scenes = load_scenes(&dir.0.join("scenes.json"));
        let content = &scenes.scenes[0].content;
        let keys: Vec<&str> = content.instances.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys, ["timer#3", "timer", "focus#3"].map(id));
        assert_eq!(content.stacks[0].widget_ids, keys);
        assert!(!content.instances[0].config.contains_key("todo_layout"));
        assert!(content.instances[2].config.contains_key("todo_layout"));
        assert!(
            content
                .instances
                .iter()
                .all(|i| i.category.as_deref() == Some("custom:1"))
        );
        assert_eq!(
            kv(dir, &id("timer#3"), "pomodoro_state").as_deref(),
            Some(RUNNING)
        );
        assert_eq!(
            value(dir, &id("timer#3"), "mode").as_deref(),
            Some("pomodoro")
        );
        // 提醒跟著走，只有一則；通知開關複製
        let raw = fs::read_to_string(dir.0.join(NOTIFICATIONS_FILE)).unwrap();
        let store = NotifyStore::load_json(&raw).0;
        let scheduled: Vec<(&str, u64)> = store
            .scheduled
            .iter()
            .map(|s| (s.instance_key.as_str(), s.at_ms))
            .collect();
        assert_eq!(scheduled, [(id("timer").as_str(), END_MS)]);
        assert!(!store.allows(&id("timer")) && !store.allows(&id("focus")));
    }

    #[test]
    fn a_pomodoro_moves_with_everything_and_todo_cards_stay() {
        let dir = build_split("split");
        assert!(matches!(
            launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
            Outcome::Migrated(_)
        ));
        assert_split(&dir, false);
        // 收尾之前，新舊鍵都不可分給別的小工具
        let reserved = protected_keys(&dir.0);
        assert!(reserved.contains(&id("focus#2")) && reserved.contains(&id("timer")));
        assert_eq!(
            launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
            resumed(true)
        );
        assert_split(&dir, true);
        // 之後的啟動不再有任何變動
        let before = dir.digest(&[]);
        for _ in 0..2 {
            assert_eq!(
                launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
                Outcome::NotNeeded
            );
        }
        assert_eq!(dir.digest(&[]), before);
        let backup = fs::read_dir(dir.0.join(BACKUPS_DIR)).unwrap().count();
        assert_eq!(backup, 1);
    }

    /// 在任何一個改動磁碟的步驟之前中斷，再啟動兩次的結果都與一次完成相同。
    #[test]
    fn an_interrupted_split_ends_the_same() {
        let steps = AtomicUsize::new(0);
        let count: StepHook<'_> = &|_| {
            steps.fetch_add(1, Ordering::Relaxed);
            Ok(())
        };
        let dir = build_split("split-count");
        launch(&dir, CleanUp::Now, count).unwrap();
        assert_split(&dir, true);
        let total = steps.load(Ordering::Relaxed);
        assert!(total > 10, "{total}");
        for stop in 0..total {
            let dir = build_split("split-stop");
            let left = Cell::new(stop);
            let hook: StepHook<'_> = &|_| {
                if left.get() == 0 {
                    return Err(io::Error::other("中斷"));
                }
                left.set(left.get() - 1);
                Ok(())
            };
            let _ = launch(&dir, CleanUp::Now, hook);
            launch(&dir, CleanUp::Now, OK).unwrap();
            launch(&dir, CleanUp::Now, OK).unwrap();
            assert_split(&dir, true);
        }
    }

    /// 收尾之前使用者又把待辦放在同一個鍵上：收尾不可刪掉它，也不可再把它當成番茄鐘搬走。
    #[test]
    fn a_new_todo_on_an_old_key_survives_the_clean_up() {
        for still_on_desktop in [true, false] {
            let dir = TempDir::new("split-reuse");
            put(&dir, &id("focus"), Some("pomodoro"), "");
            dir.save(&PersistedLayout {
                enabled_widgets: vec![id("focus")],
                onboarding_completed: true,
                ..PersistedLayout::default()
            });
            launch(&dir, CleanUp::Keep, OK).unwrap();
            let mut layout = dir.layout();
            assert_eq!(layout.enabled_widgets, [id("timer")]);
            if still_on_desktop {
                layout.enabled_widgets.push(id("focus"));
                dir.save(&layout);
            }
            let notes = BTreeMap::from([("notes_v1", "[ ] 新的待辦")]);
            dir.write(
                &format!("widget-data/{}/kv.json", id("focus")),
                serde_json::to_vec(&notes).unwrap(),
            );
            assert_eq!(
                launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
                resumed(true)
            );
            assert_eq!(
                launch(&dir, CleanUp::OnLaterLaunch, OK).unwrap(),
                Outcome::NotNeeded
            );
            assert_eq!(
                kv(&dir, &id("focus"), "notes_v1").as_deref(),
                Some("[ ] 新的待辦")
            );
            assert_eq!(value(&dir, &id("focus"), "mode").as_deref(), Some("todo"));
            assert_eq!(dir.layout().enabled_widgets, layout.enabled_widgets);
        }
    }

    /// 新套件不在（安裝不完整）：番茄鐘卡片留在原處，什麼都不改。
    #[test]
    fn a_missing_timer_package_leaves_everything_alone() {
        let dir = build_split("split-held");
        let before = dir.digest(&[]);
        let held = held_packages(&PackageRegistry::default());
        assert!(held.packages.contains(&id("focus")));
        let outcome = run(&Options {
            data_dir: &dir.0,
            held: &held,
            first_run_order: &[],
            now: now(),
            utc_offset_minutes: 480,
            clean_up: CleanUp::OnLaterLaunch,
            free_bytes: None,
        })
        .unwrap();
        assert_eq!(outcome, Outcome::NotNeeded);
        assert_eq!(dir.digest(&[]), before);
    }

    /// 匯入由分家前的版本匯出的版面：番茄鐘項目變成計時，待辦項目不變。
    #[test]
    fn imported_layouts_follow_the_same_rule() {
        let dir = TempDir::new("split-import");
        let mut content = scene(&[("focus", "todo"), ("focus#2", "pomodoro")]).content;
        migrate_imported(&mut content, &dir.0, &[id("focus")]);
        let keys: Vec<&str> = content.instances.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys, ["focus", "timer"].map(id));
        assert_eq!(content.stacks[0].widget_ids, keys);
    }
}
