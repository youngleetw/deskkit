use std::collections::BTreeMap;

use deskkit_common::widget_config::StoredConfig;

use super::*;

const FOCUS: &str = "com.deskkit.focus";
const LAUNCHER: &str = "com.deskkit.launcher";
const HOME: &str = "com.deskkit.home";

struct Disk {
    root: PathBuf,
    data: PathBuf,
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Disk {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("deskkit-own-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("DeskKit");
        fs::create_dir_all(&data).expect("data");
        Self { root, data }
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.data.join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(path, text).expect("write");
    }

    fn config(&self, base: &str, key: &str, values: &[(&str, &str)]) {
        let configs = self.data.join(base).join("configs");
        fs::create_dir_all(&configs).expect("configs");
        let config = StoredConfig {
            values: values
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            user_set: values.iter().map(|(k, _)| (*k).to_string()).collect(),
        };
        let bytes = stored_config_bytes(&config).expect("bytes");
        fs::write(widget_config_path(&configs, key), &bytes).expect("config");
        fs::write(backup_path(&widget_config_path(&configs, key)), &bytes).expect("bak");
    }

    fn values(&self, base: &str, key: &str) -> BTreeMap<String, String> {
        match read_stored_config(&self.data.join(base).join("configs"), key) {
            Ok(StoredConfigFile::Readable(config)) => config.values,
            other => unreachable!("{key}: {other:?}"),
        }
    }

    fn has(&self, path: &str) -> bool {
        self.data.join(path).exists()
    }

    fn mentions(&self, text: &str) -> Vec<PathBuf> {
        fn walk(dir: &Path, text: &str, found: &mut Vec<PathBuf>) {
            for path in entries_in(dir) {
                if path.is_dir() {
                    walk(&path, text, found);
                } else if fs::read(&path)
                    .is_ok_and(|b| b.windows(text.len()).any(|w| w == text.as_bytes()))
                {
                    found.push(path);
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.data, text, &mut found);
        found
    }
}

#[test]
fn only_the_widgets_own_folders_go_and_accounts_stay() {
    let disk = Disk::new("focus");
    for key in [
        FOCUS,
        "com.deskkit.focus#2",
        "com.deskkit.timer",
        "com.example.focus",
    ] {
        disk.write(&format!("widget-data/{key}/kv.json"), "{}");
        disk.write(&format!("widget-data/{key}/kv.json.bak"), "{}");
    }
    disk.config("", FOCUS, &[("todo_layout", "focus"), ("apple_id", "x")]);
    disk.write("secrets/google-tasks--com.deskkit.focus.bin", "token");
    note_removed(&disk.data, FOCUS);
    assert_eq!(delete(&disk.data, FOCUS, true), Outcome::Done);
    assert!(!disk.has("widget-data/com.deskkit.focus"));
    assert!(!disk.has("widget-data/com.deskkit.focus#2"));
    assert!(disk.has("widget-data/com.deskkit.timer/kv.json"));
    assert!(disk.has("widget-data/com.example.focus/kv.json"));
    assert!(disk.has("secrets/google-tasks--com.deskkit.focus.bin"));
    // 外觀、選項與帳號設定都留著
    assert_eq!(disk.values("", FOCUS).len(), 2);
    assert!(!disk.has(PENDING_FILE));
}

#[test]
fn pinned_items_go_but_look_and_options_stay() {
    let disk = Disk::new("launcher");
    let secret = "pinned-thing";
    for key in [LAUNCHER, "com.deskkit.launcher#3"] {
        disk.config(
            "",
            key,
            &[
                ("item_1", secret),
                ("item_32", secret),
                ("display_style", "list"),
            ],
        );
    }
    disk.write("configs/com.deskkit.launcher.toml.corrupt-17", secret);
    disk.write("configs/com.deskkit.launcher.toml.abc.pre-rollback", secret);
    disk.config("", "com.deskkit.album", &[("folder", "D:/photos")]);
    assert_eq!(delete(&disk.data, LAUNCHER, true), Outcome::Done);
    assert_eq!(disk.mentions(secret), Vec::<PathBuf>::new());
    for key in [LAUNCHER, "com.deskkit.launcher#3"] {
        let left = disk.values("", key);
        assert_eq!(left.len(), 1);
        assert_eq!(left["display_style"], "list");
    }
    assert_eq!(disk.values("", "com.deskkit.album")["folder"], "D:/photos");
}

#[test]
fn copies_in_our_backups_go_too() {
    let disk = Disk::new("backups");
    let base = "backups/before-widget-merge-1";
    let old = format!("{base}/superseded/2");
    let secret = "private-days";
    // 整併前的倒數日：舊名稱、舊鍵
    disk.config(
        base,
        "com.deskkit.countdown",
        &[("title", secret), ("unit", "day")],
    );
    disk.config(&old, "com.deskkit.time#2", &[("more_dates", secret)]);
    disk.write(
        &format!("{base}/widget-data/com.deskkit.calendar/kv.json"),
        secret,
    );
    disk.write(
        &format!("{base}/widget-data/com.deskkit.notes-todo/kv.json"),
        "todo",
    );
    assert_eq!(delete(&disk.data, "com.deskkit.time", true), Outcome::Done);
    assert_eq!(disk.mentions(secret), Vec::<PathBuf>::new());
    assert_eq!(disk.values(base, "com.deskkit.countdown")["unit"], "day");
    assert!(disk.has(&format!(
        "{base}/widget-data/com.deskkit.notes-todo/kv.json"
    )));
}

#[test]
fn a_pomodoro_copy_in_an_old_backup_belongs_to_the_timer() {
    let disk = Disk::new("split");
    let base = "backups/before-widget-merge-2";
    disk.config(base, FOCUS, &[("mode", "todo")]);
    disk.config(base, "com.deskkit.focus#2", &[("mode", "pomodoro")]);
    disk.write(&format!("{base}/widget-data/{FOCUS}/kv.json"), "{}");
    disk.write(&format!("{base}/widget-data/{FOCUS}#2/kv.json"), "{}");
    assert_eq!(delete(&disk.data, "com.deskkit.timer", true), Outcome::Done);
    assert!(disk.has(&format!("{base}/widget-data/{FOCUS}/kv.json")));
    assert!(!disk.has(&format!("{base}/widget-data/{FOCUS}#2")));
}

#[test]
fn the_home_device_list_and_its_copies_go() {
    let disk = Disk::new("home");
    for path in [
        "home.json",
        "home.json.bak",
        "home.json.bad",
        "home.json.x.pre-rollback",
        "backups/b/home.json",
    ] {
        disk.write(path, "key");
    }
    disk.write("home.json-notes.txt", "mine");
    disk.write("layout.json", "{}");
    assert_eq!(delete(&disk.data, HOME, true), Outcome::Done);
    assert_eq!(disk.mentions("key"), Vec::<PathBuf>::new());
    assert!(disk.has("home.json-notes.txt") && disk.has("layout.json"));
}

#[test]
fn undone_or_unrecorded_removals_never_lose_data() {
    let disk = Disk::new("undo");
    disk.write("widget-data/com.deskkit.focus/kv.json", "{}");
    // 復原：紀錄消失，之後啟動什麼都不刪
    note_removed(&disk.data, FOCUS);
    keep(&disk.data, FOCUS).expect("keep");
    assert!(resume(&disk.data, &|_| true).is_empty());
    assert!(disk.has("widget-data/com.deskkit.focus/kv.json"));
    // 復原後紀錄沒改掉就當機：版面記為已安裝，仍然不刪
    note_removed(&disk.data, FOCUS);
    assert!(resume(&disk.data, &|_| false).is_empty());
    assert!(disk.has("widget-data/com.deskkit.focus/kv.json"));
    assert!(!disk.has(PENDING_FILE), "過時的紀錄要清掉");
    // 舊版就移除的小工具沒有紀錄：不刪
    assert!(resume(&disk.data, &|_| true).is_empty());
    assert!(disk.has("widget-data/com.deskkit.focus/kv.json"));
}

#[test]
fn a_crash_inside_the_undo_window_is_finished_at_the_next_start() {
    let disk = Disk::new("crash");
    disk.write("widget-data/com.deskkit.focus/kv.json", "{}");
    note_removed(&disk.data, FOCUS);
    assert!(
        disk.has("widget-data/com.deskkit.focus/kv.json"),
        "時限內不刪"
    );
    assert!(resume(&disk.data, &|id| id == FOCUS).is_empty());
    assert!(!disk.has("widget-data/com.deskkit.focus"));
    assert!(!disk.has(PENDING_FILE));
}

#[test]
fn an_update_in_progress_keeps_its_snapshot_until_later() {
    let disk = Disk::new("update");
    disk.write("widget-data/com.deskkit.focus/kv.json", "{}");
    disk.write("backups/b/widget-data/com.deskkit.focus/kv.json", "{}");
    disk.write("updates/data-snapshot/layout.json", "{}");
    note_removed(&disk.data, FOCUS);
    assert_eq!(delete(&disk.data, FOCUS, true), Outcome::Later);
    assert!(!disk.has("widget-data/com.deskkit.focus"));
    assert!(disk.has("backups/b/widget-data/com.deskkit.focus/kv.json"));
    // 這時重新安裝又有了新資料：之後只清備份，不碰新的
    keep(&disk.data, FOCUS).expect("keep");
    disk.write("widget-data/com.deskkit.focus/kv.json", "new");
    fs::remove_dir_all(disk.data.join("updates")).expect("update finished");
    assert!(resume(&disk.data, &|_| false).is_empty());
    assert!(disk.has("widget-data/com.deskkit.focus/kv.json"));
    assert!(!disk.has("backups/b/widget-data/com.deskkit.focus"));
    assert!(!disk.has(PENDING_FILE));
}

#[test]
fn a_file_in_use_is_reported_and_tried_again() {
    use std::os::windows::fs::OpenOptionsExt;
    let disk = Disk::new("busy");
    disk.write("widget-data/com.deskkit.focus/kv.json", "{}");
    disk.write("widget-data/com.deskkit.focus#2/kv.json", "{}");
    note_removed(&disk.data, FOCUS);
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(disk.data.join("widget-data/com.deskkit.focus/kv.json"))
        .expect("hold");
    assert_eq!(delete(&disk.data, FOCUS, true), Outcome::Failed);
    assert!(
        !disk.has("widget-data/com.deskkit.focus#2"),
        "其餘的照樣刪除"
    );
    assert!(is_pending(&disk.data, FOCUS));
    assert_eq!(resume(&disk.data, &|_| true), vec![FOCUS.to_string()]);
    drop(held);
    assert!(resume(&disk.data, &|_| true).is_empty());
    assert!(!disk.has("widget-data/com.deskkit.focus"));
    assert!(!is_pending(&disk.data, FOCUS));
}

#[test]
fn records_that_try_to_leave_the_folder_do_nothing() {
    let disk = Disk::new("escape");
    let outside = disk.root.join("outside");
    fs::create_dir_all(&outside).expect("outside");
    fs::write(outside.join("mine.txt"), "mine").expect("mine");
    disk.write(
        PENDING_FILE,
        r#"[{"id":"../outside"},{"id":"..\\outside"},{"id":"com.deskkit.focus/../../../outside"},
            {"id":"com.deskkit.focus#2"},{"id":""},{"id":"com.example.notes"}]"#,
    );
    disk.write("widget-data/com.example.notes/kv.json", "{}");
    disk.write("widget-data/com.deskkit.focus#2/kv.json", "{}");
    assert!(resume(&disk.data, &|_| true).is_empty());
    assert!(outside.join("mine.txt").exists());
    assert!(disk.has("widget-data/com.example.notes/kv.json"));
    assert!(disk.has("widget-data/com.deskkit.focus#2/kv.json"));
}

/// 資料夾被換成連結（junction，不需要系統管理員權限）：只移除連結，或拒絕並回報，絕不刪到外面。
#[test]
fn links_to_other_folders_are_never_followed() {
    let link = |from: &Path, to: &Path| {
        fs::create_dir_all(from.parent().expect("parent")).expect("dir");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(from.as_os_str())
            .arg(to.as_os_str())
            .stdout(std::process::Stdio::null())
            .status();
        assert!(made.is_ok_and(|s| s.success()), "junction");
    };
    let disk = Disk::new("links");
    let outside = disk.root.join("outside");
    fs::create_dir_all(outside.join(FOCUS)).expect("outside");
    let mine = outside.join(FOCUS).join("kv.json");
    fs::write(&mine, "mine").expect("mine");
    // 小工具的資料夾是連結
    let folder = disk.data.join("widget-data").join(FOCUS);
    link(&folder, &outside.join(FOCUS));
    assert_eq!(delete(&disk.data, FOCUS, true), Outcome::Done);
    assert!(fs::symlink_metadata(&folder).is_err() && mine.exists());
    // 整個 `widget-data` 是連結
    fs::remove_dir_all(disk.data.join("widget-data")).expect("clear");
    link(&disk.data.join("widget-data"), &outside);
    assert_eq!(delete(&disk.data, FOCUS, true), Outcome::Failed);
    assert!(mine.exists());
    // 先拿掉連結，清理測試資料夾時才不會碰到外面
    fs::remove_dir(disk.data.join("widget-data")).expect("unlink");
}
