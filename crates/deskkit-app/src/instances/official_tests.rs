//! 以正式的整合套件 Manifest 驗證：加入小工具時找回同一種、不動別種；啟動時的整併與清除順序。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use deskkit_common::family::registry::MODE_CONFIG_KEY;
use deskkit_desktop::layout_bundle::{BundleInstance, BundleMonitor, SceneContent};
use deskkit_desktop::scene_store::{Scene, SceneFile, load_scenes, save_scenes};
use deskkit_desktop::{load_layout, save_layout_atomic};
use deskkit_render::ManagerInstanceAdd;

use super::*;
use crate::{
    StartupInstances, migration_clean_up, package_migration, reserved_keys, scenes,
    settle_instances,
};

const MERGED: [&str; 7] = [
    "system-monitor",
    "io-network",
    "power",
    "time",
    "focus",
    "timer",
    "media",
];

struct World {
    root: PathBuf,
    paths: RemovalPaths,
    registry: PackageRegistry,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl World {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("deskkit-slots-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let widgets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../widgets");
        for name in MERGED {
            let dir = root.join("bundled").join(id(name));
            fs::create_dir_all(&dir).unwrap();
            fs::copy(
                widgets.join(format!("widget-{name}/manifest.toml")),
                dir.join("manifest.toml"),
            )
            .unwrap();
            fs::write(dir.join("widget.cwasm"), b"stub").unwrap();
            fs::write(dir.join("widget.wasm"), b"stub").unwrap();
        }
        let registry = PackageRegistry::discover(&search_dirs(&root));
        assert_eq!(registry.all().len(), MERGED.len());
        let paths = RemovalPaths {
            user_packages_dir: root.join("packages"),
            configs_dir: root.join("configs"),
            data_root: root.join("widget-data"),
            trust_path: root.join("trust.json"),
        };
        fs::create_dir_all(&paths.configs_dir).unwrap();
        Self {
            root,
            paths,
            registry,
        }
    }

    /// 使用者用過的實例：設定檔與資料。
    fn used(&self, key: &str, mode: &str) {
        fs::write(
            self.paths.configs_dir.join(format!("{key}.toml")),
            format!("[values]\nmode = \"{mode}\"\nmine = \"{key}\"\n"),
        )
        .unwrap();
        let data = self.paths.data_root.join(key);
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("kv.json"), format!("{{\"notes_v1\":\"{key}\"}}")).unwrap();
    }

    fn content(&self, key: &str) -> (Option<String>, Option<String>) {
        (
            fs::read_to_string(self.paths.configs_dir.join(format!("{key}.toml"))).ok(),
            fs::read_to_string(self.paths.data_root.join(key).join("kv.json")).ok(),
        )
    }

    fn mode(&self, key: &str) -> Option<String> {
        let pkg = self.registry.get(package_of(key)).unwrap();
        let values =
            load_instance_config_state(&self.paths.configs_dir, &pkg.manifest, key, None).values;
        manager_instance_mode(&pkg.manifest, &values)
    }

    fn adder(&self, layout: &PersistedLayout) -> InstanceAdder<'_> {
        let scenes = scenes::SceneHost::load_from(&self.root);
        InstanceAdder {
            registry: &self.registry,
            paths: &self.paths,
            reserved: reserved_keys(layout, &scenes, &self.root, &self.paths),
        }
    }

    fn add(&self, layout: &mut PersistedLayout, package: &str, mode: &str) -> Option<String> {
        let manifest = &self.registry.get(package)?.manifest;
        let size = manifest.widget.default_size;
        // 只有一種內容的套件（待辦）加入時不帶模式，與小工具庫相同
        let has_modes = manager_instance_mode(manifest, &BTreeMap::new()).is_some();
        let adder = self.adder(layout);
        adder.add(
            layout,
            &ManagerInstanceAdd {
                package: package.to_string(),
                size,
                look: deskkit_common::widget_look::WidgetLook::of_mode(has_modes.then_some(mode)),
                copy_of: None,
            },
        )
    }

    fn startup<'a>(
        &'a self,
        dirs: &'a [(PathBuf, PackageSource)],
        layout_path: &'a Path,
    ) -> StartupInstances<'a> {
        StartupInstances {
            search_dirs: dirs,
            data_dir: &self.root,
            layout_path,
            removal_paths: &self.paths,
            layout_loaded: true,
            migrate: true,
        }
    }
}

fn id(name: &str) -> String {
    format!("com.deskkit.{name}")
}

fn search_dirs(root: &Path) -> Vec<(PathBuf, PackageSource)> {
    vec![(root.join("bundled"), PackageSource::Bundled)]
}

fn scene_with(keys: &[&str]) -> SceneFile {
    SceneFile {
        scenes: vec![Scene {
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
                    .zip(keys)
                    .map(|(col, key)| BundleInstance {
                        key: (*key).to_string(),
                        package_version: "1.0.0".into(),
                        name: "名稱".into(),
                        size: WidgetSize::Medium4x2,
                        monitor_ref: 0,
                        col,
                        row: 0,
                        config: BTreeMap::new(),
                        local_keys: BTreeSet::new(),
                        tone: None,
                        font: None,
                        category: None,
                    })
                    .collect(),
                stacks: Vec::new(),
            },
        }],
        ..SceneFile::default()
    }
}

/// 每個整合套件、每兩種模式、兩種先後順序：停用的主實例與保留的 `#2` 各自由同一種模式找回，
/// 加入另一種模式時不佔用、不改動它們。
#[test]
fn a_disabled_widget_comes_back_only_for_its_own_mode_in_either_order() {
    let mut checked = 0;
    for name in MERGED {
        let package = id(name);
        let world = World::new("order");
        let manifest = world.registry.get(&package).unwrap().manifest.clone();
        // 待辦只有一種內容，不必比對模式
        let Some(field) = manifest
            .config
            .iter()
            .find(|field| field.key == MODE_CONFIG_KEY)
        else {
            continue;
        };
        let modes: Vec<String> = field
            .options
            .iter()
            .map(|option| option.value.clone())
            .collect();
        let second = format!("{package}#2");
        for first_mode in &modes {
            for other in modes.iter().filter(|m| *m != first_mode) {
                // 使用者的真實狀況：主實例停用、`#2` 是保留的另一種模式
                for order in [[first_mode, other], [other, first_mode]] {
                    world.used(&package, first_mode);
                    world.used(&second, other);
                    let before = (world.content(&package), world.content(&second));
                    let mut layout = PersistedLayout {
                        retained_instances: vec![second.clone()],
                        ..PersistedLayout::default()
                    };
                    for mode in order {
                        let key = world.add(&mut layout, &package, mode).unwrap();
                        let expected = if mode == first_mode {
                            &package
                        } else {
                            &second
                        };
                        assert_eq!(&key, expected, "{mode}");
                        assert_eq!(
                            (world.content(&package), world.content(&second)),
                            before,
                            "{package} {order:?}"
                        );
                    }
                    // 兩個都在桌面上了：再加入就是新的一個，原本的不動
                    let third = world.add(&mut layout, &package, first_mode).unwrap();
                    assert_eq!(third, format!("{package}#3"));
                    assert_eq!(world.mode(&third).as_ref(), Some(first_mode));
                    assert_eq!((world.content(&package), world.content(&second)), before);
                    removal::purge_instance_data(&third, &world.paths);
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 2 * (5 * 4 + 3 * 2 + 2 + 4 * 3 + 3 * 2 + 2));
}

/// 沒有保留的同一種小工具：停用的正在播放仍留著，新的音量拿到自己的序號，正在播放之後照樣找得回來。
#[test]
fn another_mode_gets_its_own_key_and_a_blank_primary_is_used_first() {
    let world = World::new("blank");
    let media = id("media");
    world.used(&media, "now-playing");
    let playing = world.content(&media);
    let mut layout = PersistedLayout::default();
    let volume = world.add(&mut layout, &media, "volume-mixer").unwrap();
    assert_eq!(volume, format!("{media}#2"));
    assert_eq!(world.mode(&volume).as_deref(), Some("volume-mixer"));
    assert_eq!(world.content(&media), playing);
    assert_eq!(
        world.add(&mut layout, &media, "now-playing"),
        Some(media.clone())
    );
    assert_eq!(world.content(&media), playing);

    // 設定檔沒有寫出模式（一直是預設模式）也認得出來
    let time = id("time");
    fs::create_dir_all(world.paths.data_root.join(&time)).unwrap();
    assert_eq!(
        world.add(&mut layout, &time, "clock"),
        Some(format!("{time}#2"))
    );
    assert_eq!(world.add(&mut layout, &time, "calendar"), Some(time));

    // 從未用過：直接用第一個實例，並寫入模式
    let power = id("power");
    assert_eq!(
        world.add(&mut layout, &power, "single-device"),
        Some(power.clone())
    );
    assert_eq!(world.mode(&power).as_deref(), Some("single-device"));
    assert_eq!(
        world.mode("com.deskkit.media").as_deref(),
        Some("now-playing")
    );
}

/// 只在情境中的 `#2`、整併還沒收尾的鍵與保留清單：加入與複製都避開，清除本身也拒絕。
#[test]
fn instances_that_only_live_in_a_scene_are_never_reused_or_purged() {
    let world = World::new("scene");
    let media = id("media");
    let (scene_only, pending, retained) = (
        format!("{media}#2"),
        format!("{media}#3"),
        format!("{media}#4"),
    );
    for key in [&media, &scene_only, &pending, &retained] {
        world.used(key, "now-playing");
    }
    save_scenes(&world.root.join("scenes.json"), &scene_with(&[&scene_only])).unwrap();
    fs::create_dir_all(world.root.join("package-migration")).unwrap();
    fs::write(
        world.root.join("package-migration/journal.json"),
        format!(
            "{{\"version\":1,\"id\":\"x\",\"backup\":\"backups/b\",\"keys\":\
             {{\"com.deskkit.notes-todo#9\":\"{pending}\"}},\"held\":{{\"packages\":[],\"keys\":[]}},\
             \"retained\":[],\"created\":[],\"old\":[]}}"
        ),
    )
    .unwrap();
    let mut layout = PersistedLayout {
        enabled_widgets: vec![media.clone()],
        retained_instances: vec![retained.clone()],
        ..PersistedLayout::default()
    };
    let keys = [&media, &scene_only, &pending, &retained];
    let before = keys.map(|key| world.content(key));

    assert_eq!(
        world.add(&mut layout, &media, "volume-mixer"),
        Some(format!("{media}#5"))
    );
    let copy = world.adder(&layout).duplicate(&mut layout, &media);
    assert_eq!(copy, Some(format!("{media}#6")));
    assert_eq!(keys.map(|key| world.content(key)), before);

    // 序號用完時也不覆蓋它們；同一種小工具仍可沿用保留的，情境的不沿用
    let max = deskkit_common::MAX_INSTANCES_PER_WIDGET;
    layout.enabled_widgets = (1..=max)
        .filter(|n| !(2..=4).contains(n))
        .filter_map(|n| InstanceKey::new(&media, n))
        .map(|key| key.to_string())
        .collect();
    assert_eq!(world.add(&mut layout, &media, "volume-mixer"), None);
    assert_eq!(world.adder(&layout).duplicate(&mut layout, &media), None);
    assert_eq!(
        world.add(&mut layout, &media, "now-playing"),
        Some(pending.clone())
    );
    assert_eq!(
        world.add(&mut layout, &media, "now-playing"),
        Some(retained.clone())
    );
    assert_eq!(world.add(&mut layout, &media, "now-playing"), None);
    assert_eq!(keys.map(|key| world.content(key)), before);
}

/// 第一個實例只在別的情境裡：在這裡加入同一種小工具會另外新增，不共用那個情境的清單。
#[test]
fn a_primary_that_only_lives_in_a_scene_is_not_shared() {
    let world = World::new("scene-primary");
    let focus = id("focus");
    world.used(&focus, "todo");
    let before = world.content(&focus);
    let mut layout = PersistedLayout::default();
    save_scenes(&world.root.join("scenes.json"), &scene_with(&[&focus])).unwrap();
    assert_eq!(
        world.add(&mut layout, &focus, "todo"),
        Some(format!("{focus}#2"))
    );
    assert!(!layout.enabled_widgets.contains(&focus));
    assert_eq!(world.content(&focus), before);
    // 不在任何情境裡時，仍由第一個實例帶回原本的內容
    save_scenes(&world.root.join("scenes.json"), &scene_with(&[])).unwrap();
    let mut layout = PersistedLayout::default();
    assert_eq!(world.add(&mut layout, &focus, "todo"), Some(focus.clone()));
    assert_eq!(world.content(&focus), before);
}

/// 只在小工具資料夾有內容、設定全是預設值的第一個實例：不當成沒用過。達到上限時仍能放回來。
#[test]
fn a_primary_with_only_content_is_never_turned_into_another_mode() {
    let world = World::new("content");
    let media = id("media");
    let kv = world.paths.data_root.join(&media);
    fs::create_dir_all(&kv).unwrap();
    fs::write(kv.join("kv.json"), "{\"notes_v1\":\"[ ] 牛奶\"}").unwrap();
    let default = world.mode(&media).unwrap();
    let other = if default == "now-playing" {
        "volume-mixer"
    } else {
        "now-playing"
    };
    let before = world.content(&media);
    let max = deskkit_common::MAX_INSTANCES_PER_WIDGET;
    let mut layout = PersistedLayout {
        enabled_widgets: (2..max)
            .filter_map(|n| InstanceKey::new(&media, n))
            .map(|key| key.to_string())
            .collect(),
        ..PersistedLayout::default()
    };
    assert_eq!(
        world.add(&mut layout, &media, other),
        Some(format!("{media}#{max}"))
    );
    assert_eq!(world.add(&mut layout, &media, other), None);
    assert_eq!(
        world.add(&mut layout, &media, &default),
        Some(media.clone())
    );
    assert_eq!(world.content(&media), before);
}

/// 舊版資料：啟用的時鐘與番茄鐘、停用的待辦、只在情境中的行事曆，以及已移除待清除的電池。
fn old_data(world: &World) -> PathBuf {
    for (key, _) in [
        ("clock", ""),
        ("pomodoro", ""),
        ("notes-todo", ""),
        ("calendar#2", ""),
        ("battery#4", ""),
    ] {
        world.used(&id(key), "ignored");
    }
    save_scenes(
        &world.root.join("scenes.json"),
        &scene_with(&[&id("clock"), &id("calendar#2")]),
    )
    .unwrap();
    let path = world.root.join("layout.json");
    let layout = PersistedLayout {
        enabled_widgets: vec![id("clock"), id("pomodoro")],
        onboarding_completed: true,
        ..PersistedLayout::default()
    };
    save_layout_atomic(&path, &layout).unwrap();
    path
}

/// 啟動順序：先整併、再讀情境、最後清除。任何一步對調，只在情境中的實例就會被當成已移除而刪掉。
/// 更新仍可還原舊版時，舊檔案一直保留。
#[test]
fn startup_migrates_before_sweeping_and_keeps_old_files_while_an_update_can_roll_back() {
    let world = World::new("startup");
    let dirs = search_dirs(&world.root);
    let layout_path = old_data(&world);
    let snapshot = world.root.join("updates").join("data-snapshot");
    fs::create_dir_all(&snapshot).unwrap();
    assert_eq!(
        migration_clean_up(&world.root),
        package_migration::CleanUp::Keep
    );
    let startup = world.startup(&dirs, &layout_path);
    let mut layout = load_layout(&layout_path);
    let scene_only = id("time#2");
    let calendar_kv = world.content(&id("calendar#2")).1;
    let launch = |layout: &mut PersistedLayout| {
        let (host, notice) = settle_instances(&startup, layout);
        assert_eq!(notice, None);
        let keep = host.keep_keys(&[]);
        assert_eq!(keep, [id("time"), scene_only.clone()], "情境已是新的鍵");
        assert_eq!(world.content(&scene_only).1, calendar_kv);
        assert_eq!(world.mode(&scene_only).as_deref(), Some("calendar"));
        assert_eq!(layout.enabled_widgets, [id("time"), id("timer")]);
        assert_eq!(world.mode(&id("timer")).as_deref(), Some("pomodoro"));
        assert!(world.content(&id("focus")).0.is_some(), "停用的待辦還在");
    };
    launch(&mut layout);
    // 已移除的保留 7 天：開始計算的時間寫進版面檔，滿 7 天後的啟動才清除
    let battery = id("battery#4");
    assert!(world.content(&battery).1.is_some());
    crate::persist::flush_all();
    let mut saved = load_layout(&layout_path);
    let since = saved.removed_instances.since_ms.get_mut(&battery).unwrap();
    assert_eq!(layout.removed_instances.since_ms[&battery], *since);
    let day = 24 * 60 * 60 * 1_000;
    let today = *since / day;
    *since -= 9 * day;
    let days = (today - 8..today).collect();
    saved.removed_instances.days.insert(battery.clone(), days);
    save_layout_atomic(&layout_path, &saved).unwrap();
    layout = saved;
    launch(&mut layout);
    assert_eq!(world.content(&battery), (None, None), "已移除的才清除");
    assert!(!layout.removed_instances.since_ms.contains_key(&battery));
    for _ in 0..2 {
        // 舊檔案要等更新確定不會還原才刪除
        launch(&mut layout);
        assert!(world.content(&id("notes-todo")).1.is_some());
        assert!(world.content(&id("calendar#2")).1.is_some());
    }
    fs::remove_dir_all(&snapshot).unwrap();
    fs::write(
        crate::apply_update::journal_path(&world.root.join("updates")),
        b"{}",
    )
    .unwrap();
    launch(&mut layout);
    assert!(world.content(&id("notes-todo")).1.is_some());
    fs::remove_dir_all(world.root.join("updates")).unwrap();
    launch(&mut layout);
    assert_eq!(world.content(&id("notes-todo")), (None, None));
    assert_eq!(world.content(&id("calendar#2")), (None, None));
    launch(&mut layout);

    // 停用的待辦還在第一個鍵：加入番茄鐘不影響它，加入待辦才把它找回來
    assert_eq!(layout.retained_instances, Vec::<String>::new());
    assert_eq!(
        world.add(&mut layout, &id("timer"), "pomodoro"),
        Some(id("timer#2"))
    );
    assert_eq!(
        world.add(&mut layout, &id("focus"), "todo"),
        Some(id("focus"))
    );
}

/// 前面排入的設定寫不出去、或版面檔被別的程式鎖住：不整併、不留下備份，並告訴使用者設定都還在。
#[test]
fn a_blocked_migration_changes_nothing_and_tells_the_user() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let world = World::new("blocked");
    let dirs = search_dirs(&world.root);
    let layout_path = old_data(&world);
    let original = fs::read(&layout_path).unwrap();
    let startup = world.startup(&dirs, &layout_path);
    let assert_untouched = |layout: &PersistedLayout, notice: Option<(String, String)>| {
        let (title, body) = notice.unwrap();
        assert!(title.contains("還沒有更新完成"));
        assert!(body.contains("你的設定和資料都還在") && body.contains("重新開啟"));
        assert!(
            title.chars().count() < 64 && body.chars().count() < 256,
            "系統匣上限"
        );
        assert_eq!(layout.enabled_widgets, [id("clock"), id("pomodoro")]);
        assert_eq!(fs::read(&layout_path).unwrap(), original);
        assert!(world.content(&id("notes-todo")).1.is_some());
        assert!(
            world.content(&id("calendar#2")).1.is_some(),
            "情境的實例沒有被清除"
        );
        let backups = fs::read_dir(world.root.join("backups"));
        assert_eq!(backups.map_or(0, Iterator::count), 0, "失敗的備份已清掉");
    };

    // 目標是資料夾：寫不出去
    let blocked = world.root.join("blocked.json");
    fs::create_dir_all(&blocked).unwrap();
    persist::submit(&blocked, b"{}".to_vec(), persist::WriteKind::Layout);
    let mut layout = load_layout(&layout_path);
    let (_, notice) = settle_instances(&startup, &mut layout);
    assert_untouched(&layout, notice);
    assert!(!world.root.join("package-migration").exists());
    persist::discard(&blocked);

    // 只允許別人讀取：版面無法取代
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&layout_path)
        .unwrap();
    for _ in 0..2 {
        let (_, notice) = settle_instances(&startup, &mut layout);
        assert_untouched(&layout, notice);
    }
    drop(lock);
    let (_, notice) = settle_instances(&startup, &mut layout);
    assert_eq!(notice, None);
    assert_eq!(layout.enabled_widgets, [id("time"), id("timer")]);
    // 整併後佇列裡不可還有舊的版面
    persist::flush_due(Instant::now() + std::time::Duration::from_secs(60));
    assert_eq!(
        load_layout(&layout_path).enabled_widgets,
        layout.enabled_widgets
    );
    assert_eq!(
        load_scenes(&world.root.join("scenes.json")).scenes[0]
            .content
            .instances[1]
            .key,
        id("time#2")
    );
}

/// 有小工具的檔案讀不到：說明原因（被佔用才提同步軟體，其他原因指出路徑），收尾做不完時照樣說；
/// 使用者已移除的不提。
#[test]
fn a_waiting_widget_is_explained_on_every_launch() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let world = World::new("waiting");
    let dirs = search_dirs(&world.root);
    let layout_path = old_data(&world);
    let startup = world.startup(&dirs, &layout_path);
    let mut layout = load_layout(&layout_path);
    let clock = world.paths.configs_dir.join("com.deskkit.clock.toml");
    let mut exclusive = fs::OpenOptions::new();
    exclusive.read(true).share_mode(0);
    let lock = exclusive.open(&clock).unwrap();
    // 整併的那次、收尾的那次，以及之後的每一次
    for _ in 0..3 {
        let (title, body) = settle_instances(&startup, &mut layout).1.unwrap();
        assert!(title.contains("1 個小工具"), "{title}");
        assert!(
            body.contains("同步軟體") && !body.contains("clock"),
            "{body}"
        );
        assert!(layout.enabled_widgets.contains(&id("clock")));
    }
    let mut hidden = layout.clone();
    hidden.removed_bundled = vec![id("clock")];
    save_layout_atomic(&layout_path, &hidden).unwrap();
    assert_eq!(settle_instances(&startup, &mut hidden).1, None);
    save_layout_atomic(&layout_path, &layout).unwrap();
    drop(lock);

    // 不是被佔用（檔名無法表示）：指出路徑，不怪同步軟體；路徑很長也放得進系統匣
    let mut data = world.paths.data_root.join(id("clock"));
    for _ in 0..4 {
        data.push("很長的資料夾名稱".repeat(3));
    }
    fs::create_dir_all(&data).unwrap();
    let odd: std::ffi::OsString =
        std::os::windows::ffi::OsStringExt::from_wide(&[0xD800, u16::from(b'x')]);
    let odd = data.join(odd);
    fs::write(&odd, b"x").unwrap();
    let (_, body) = settle_instances(&startup, &mut layout).1.unwrap();
    assert!(!body.contains("同步軟體"), "{body}");
    assert!(body.contains("很長的資料夾名稱\\") && body.encode_utf16().count() < 256);

    // 檔案讀得到之後：同一次啟動就回到桌面，也不再提示
    fs::remove_file(odd).unwrap();
    assert_eq!(settle_instances(&startup, &mut layout).1, None);
    assert!(!layout.enabled_widgets.contains(&id("clock")));
    assert_eq!(layout.enabled_widgets.len(), 2);
}
