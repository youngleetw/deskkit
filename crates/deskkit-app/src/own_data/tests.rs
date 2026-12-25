use std::collections::BTreeMap;

use deskkit_common::family::migration::StoredConfig;

use super::*;

const FOCUS: &str = "com.deskkit.focus";
const LAUNCHER: &str = "com.deskkit.launcher";
const HOME: &str = "com.deskkit.home";

const SIGN_IN: &str = "secrets/todo-google--com_ddeskkit_dfocus.bin";
const CALENDAR: &str = "secrets/calendar-google--com_ddeskkit_dtime.bin";
const EDITS: &str = "secrets/todo-edits-google--com_ddeskkit_dfocus.bin";
const MORE_EDITS: &str = "secrets/todo-edits-microsoft--com_ddeskkit_dfocus.bin";

/// 真正的帳號函式，另外記下哪個資料夾暫停中。
pub(super) mod todo_edits {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    use deskkit_connect::accounts;

    thread_local!(static PAUSED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) });

    fn record(data_dir: &Path, paused: bool) {
        PAUSED.with_borrow_mut(|list| {
            list.retain(|dir| dir != data_dir);
            if paused {
                list.push(data_dir.to_path_buf());
            }
        });
    }

    pub fn pause_todo_edits(package: &str, data_dir: &Path, paused: bool) {
        accounts::pause_todo_edits(package, data_dir, paused);
        record(data_dir, paused);
    }

    pub fn discard_unsaved_todo_edits(package: &str, data_dir: &Path) -> Result<(), String> {
        accounts::discard_unsaved_todo_edits(package, data_dir)?;
        record(data_dir, false);
        Ok(())
    }

    pub fn has_unsaved_todo_edits(package: &str, data_dir: &Path) -> bool {
        accounts::has_unsaved_todo_edits(package, data_dir)
    }

    /// 同步現在會不會送出東西。
    pub fn would_send(data_dir: &Path) -> bool {
        has_unsaved_todo_edits(super::FOCUS, data_dir)
            && PAUSED.with_borrow(|list| !list.iter().any(|dir| dir == data_dir))
    }

    /// 如同重新啟動：暫停只在記憶體。
    pub fn restart(data_dir: &Path) {
        pause_todo_edits(super::FOCUS, data_dir, false);
    }
}

/// 全部都已解除安裝。
const fn gone(_: &str) -> bool {
    true
}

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
fn only_the_widgets_own_folders_and_sign_ins_go() {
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
    disk.write(SIGN_IN, "token");
    disk.write(CALENDAR, "token");
    let facts = uninstall_facts(&disk.data, FOCUS, &|_| false);
    assert_eq!(facts.sign_ins, ["Google 工作"]);
    note_removed(&disk.data, FOCUS);
    assert_eq!(delete(&disk.data, FOCUS, &gone), Outcome::Done);
    assert!(!disk.has("widget-data/com.deskkit.focus"));
    assert!(!disk.has("widget-data/com.deskkit.focus#2"));
    assert!(disk.has("widget-data/com.deskkit.timer/kv.json"));
    assert!(disk.has("widget-data/com.example.focus/kv.json"));
    assert!(!disk.has(SIGN_IN) && disk.has(CALENDAR));
    // 外觀與選項留著，帳號不留
    let left = disk.values("", FOCUS);
    assert_eq!(left.len(), 1);
    assert_eq!(left["todo_layout"], "focus");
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
    assert_eq!(delete(&disk.data, LAUNCHER, &gone), Outcome::Done);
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
    assert_eq!(delete(&disk.data, "com.deskkit.time", &gone), Outcome::Done);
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
    assert_eq!(
        delete(&disk.data, "com.deskkit.timer", &gone),
        Outcome::Done
    );
    assert!(disk.has(&format!("{base}/widget-data/{FOCUS}/kv.json")));
    assert!(!disk.has(&format!("{base}/widget-data/{FOCUS}#2")));
}

#[test]
fn the_home_device_list_and_its_copies_go() {
    let disk = Disk::new("home");
    for path in [
        "home/home.json",
        "home/home.json.bak",
        "backups/b/home/home.json",
    ] {
        disk.write(path, "key");
    }
    disk.write("home-notes.txt", "mine");
    disk.write("layout.json", "{}");
    assert_eq!(delete(&disk.data, HOME, &gone), Outcome::Done);
    assert_eq!(disk.mentions("key"), Vec::<PathBuf>::new());
    assert!(disk.has("home-notes.txt") && disk.has("layout.json"));
}

#[test]
fn undone_or_unrecorded_removals_never_lose_data() {
    let disk = Disk::new("undo");
    disk.write("widget-data/com.deskkit.focus/kv.json", "{}");
    // 復原：紀錄消失，之後啟動什麼都不刪
    note_removed(&disk.data, FOCUS);
    keep(&disk.data, FOCUS).expect("keep");
    assert_eq!(resume(&disk.data, &|_| true), Vec::<String>::new());
    assert!(disk.has("widget-data/com.deskkit.focus/kv.json"));
    // 復原後紀錄沒改掉就當機：版面記為已安裝，仍然不刪
    note_removed(&disk.data, FOCUS);
    assert_eq!(resume(&disk.data, &|_| false), Vec::<String>::new());
    assert!(disk.has("widget-data/com.deskkit.focus/kv.json"));
    assert!(!disk.has(PENDING_FILE), "過時的紀錄要清掉");
    // 舊版就移除的小工具沒有紀錄：不刪
    assert_eq!(resume(&disk.data, &|_| true), Vec::<String>::new());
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
    assert_eq!(resume(&disk.data, &|id| id == FOCUS), Vec::<String>::new());
    assert!(!disk.has("widget-data/com.deskkit.focus"));
    assert!(!disk.has(PENDING_FILE));
}

#[test]
fn unsent_edits_wait_for_the_undo_window() {
    let disk = Disk::new("unsent");
    disk.write(EDITS, "edit");
    disk.write(CALENDAR, "sign-in");
    let unsent = |id| uninstall_facts(&disk.data, id, &|_| false).unsent;
    assert!(unsent(FOCUS) && !unsent(LAUNCHER));
    note_removed(&disk.data, LAUNCHER);
    assert!(todo_edits::would_send(&disk.data), "別的小工具不影響待辦");
    note_removed(&disk.data, FOCUS);
    assert!(disk.has(EDITS) && !todo_edits::would_send(&disk.data));
    // 復原：留著，恢復送出
    keep(&disk.data, FOCUS).expect("keep");
    assert!(todo_edits::would_send(&disk.data));
    // 時限過了：兩個帳號的修改與備份裡的副本都刪除，別的小工具的登入留著
    disk.write(MORE_EDITS, "edit");
    disk.write(&format!("backups/b/{EDITS}"), "edit");
    note_removed(&disk.data, FOCUS);
    assert_eq!(delete(&disk.data, FOCUS, &gone), Outcome::Done);
    assert_eq!(disk.mentions("edit"), Vec::<PathBuf>::new());
    assert!(disk.has(CALENDAR));
}

#[test]
fn after_a_crash_unsent_edits_of_a_removed_widget_are_never_sent() {
    let disk = Disk::new("unsent-crash");
    disk.write(EDITS, "edit");
    // 更新還沒收尾時自己的資料要之後再刪，但修改馬上刪除
    disk.write("updates/data-snapshot/layout.json", "{}");
    note_removed(&disk.data, FOCUS);
    todo_edits::restart(&disk.data);
    assert_eq!(resume(&disk.data, &|id| id == FOCUS), Vec::<String>::new());
    assert!(!disk.has(EDITS) && !todo_edits::would_send(&disk.data));
    // 已經復原、但紀錄沒改掉就當機：版面記為已安裝，修改照常送出
    disk.write(EDITS, "edit");
    note_removed(&disk.data, FOCUS);
    todo_edits::restart(&disk.data);
    assert_eq!(resume(&disk.data, &|_| false), Vec::<String>::new());
    assert!(todo_edits::would_send(&disk.data));
}

#[test]
fn edits_that_cannot_be_deleted_are_reported_and_tried_again() {
    use std::os::windows::fs::OpenOptionsExt;
    let disk = Disk::new("unsent-busy");
    disk.write(EDITS, "edit");
    // 別的程式獨佔這個檔案
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(disk.data.join(EDITS))
        .expect("hold");
    assert!(
        uninstall_facts(&disk.data, FOCUS, &|_| false).unsent,
        "讀不到也要說"
    );
    note_removed(&disk.data, FOCUS);
    assert_eq!(delete(&disk.data, FOCUS, &gone), Outcome::Failed);
    assert!(
        !ready_to_reinstall(&disk.data, FOCUS, &gone),
        "刪不掉就先不安裝"
    );
    // 重新啟動後暫停不見了；還是刪不掉時要重新暫停，不能送出
    todo_edits::restart(&disk.data);
    assert!(todo_edits::would_send(&disk.data));
    assert_eq!(resume(&disk.data, &|_| true), [FOCUS]);
    assert!(!todo_edits::would_send(&disk.data));
    drop(held);
    assert!(ready_to_reinstall(&disk.data, FOCUS, &gone));
    assert!(!disk.has(EDITS));
    note_removed(&disk.data, FOCUS);
    assert_eq!(resume(&disk.data, &|_| true), Vec::<String>::new());
    assert!(!disk.has(PENDING_FILE));
}

#[test]
fn an_update_in_progress_keeps_its_snapshot_until_later() {
    let disk = Disk::new("update");
    disk.write("widget-data/com.deskkit.focus/kv.json", "{}");
    disk.write("backups/b/widget-data/com.deskkit.focus/kv.json", "{}");
    disk.write("updates/data-snapshot/layout.json", "{}");
    note_removed(&disk.data, FOCUS);
    assert_eq!(delete(&disk.data, FOCUS, &gone), Outcome::Later);
    assert!(!disk.has("widget-data/com.deskkit.focus"));
    assert!(disk.has("backups/b/widget-data/com.deskkit.focus/kv.json"));
    // 這時重新安裝又有了新資料：之後只清備份，不碰新的
    keep(&disk.data, FOCUS).expect("keep");
    disk.write("widget-data/com.deskkit.focus/kv.json", "new");
    fs::remove_dir_all(disk.data.join("updates")).expect("update finished");
    assert_eq!(resume(&disk.data, &|_| false), Vec::<String>::new());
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
    assert_eq!(delete(&disk.data, FOCUS, &gone), Outcome::Failed);
    assert!(
        !disk.has("widget-data/com.deskkit.focus#2"),
        "其餘的照樣刪除"
    );
    assert!(is_pending(&disk.data, FOCUS));
    assert_eq!(resume(&disk.data, &|_| true), vec![FOCUS.to_string()]);
    drop(held);
    assert_eq!(resume(&disk.data, &|_| true), Vec::<String>::new());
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
    assert_eq!(resume(&disk.data, &|_| true), Vec::<String>::new());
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
    assert_eq!(delete(&disk.data, FOCUS, &gone), Outcome::Done);
    assert!(fs::symlink_metadata(&folder).is_err() && mine.exists());
    // 整個 `widget-data` 是連結
    fs::remove_dir_all(disk.data.join("widget-data")).expect("clear");
    link(&disk.data.join("widget-data"), &outside);
    assert_eq!(delete(&disk.data, FOCUS, &gone), Outcome::Failed);
    assert!(mine.exists());
    // 先拿掉連結，清理測試資料夾時才不會碰到外面
    fs::remove_dir(disk.data.join("widget-data")).expect("unlink");
}

/// 登入：時限內與復原後都留著；當機後下次啟動刪除；刪不掉時回報、不能重新安裝，之後再試。
#[test]
fn sign_ins_follow_the_undo_window() {
    use std::os::windows::fs::OpenOptionsExt;
    let disk = Disk::new("sign-ins");
    disk.write(SIGN_IN, "token");
    disk.write(&format!("backups/b/{SIGN_IN}"), "token");
    note_removed(&disk.data, FOCUS);
    assert!(disk.has(SIGN_IN));
    keep(&disk.data, FOCUS).expect("keep");
    assert_eq!(resume(&disk.data, &gone), Vec::<String>::new());
    assert!(disk.has(SIGN_IN), "復原後留著");

    note_removed(&disk.data, FOCUS);
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(disk.data.join(SIGN_IN))
        .expect("hold");
    assert_eq!(resume(&disk.data, &gone), [FOCUS]);
    assert!(!ready_to_reinstall(&disk.data, FOCUS, &gone));
    drop(held);
    assert!(ready_to_reinstall(&disk.data, FOCUS, &gone));
    assert_eq!(disk.mentions("token"), Vec::<PathBuf>::new());
}

#[test]
fn a_widget_that_can_still_come_back_keeps_shared_sign_ins() {
    let pending = [
        Pending {
            id: FOCUS.to_string(),
            live: true,
        },
        Pending {
            id: LAUNCHER.to_string(),
            live: false,
        },
    ];
    assert!(in_use(&pending, FOCUS, &gone));
    assert!(!in_use(&pending, LAUNCHER, &gone));
    assert!(!in_use(&pending, HOME, &gone) && in_use(&pending, HOME, &|_| false));
}
