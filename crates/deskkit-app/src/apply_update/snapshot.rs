//! 使用者資料快照：換版前把新版可能遷移的設定與版面複製到 `updates\data-snapshot`，回滾時還原。
//!
//! 舊版讀不懂新版遷移過的檔案時（例如版面 schema 升級，舊版會拒絕未來版本並退回預設值），回滾後
//! 使用者的版面與設定仍是更新前的樣子。快照只包含 `%LOCALAPPDATA%\DeskKit` 最上層的設定檔（版面與其
//! 備份、信任集合、偏好設定等）與 `configs\`；不含快取（`*.bin`）、日誌、當機報告、更新暫存、
//! 瀏覽器設定檔與 `secrets\`（權杖以 DPAPI 保護、格式不隨版本遷移，也不應多一份副本）。
//! 換版成功後刪除快照。
//!
//! 快照**綁定一次換版**：完成標記記下換版編號、更新前後的版本與建立時間，只有與換版日誌相符時才還原
//! （別次換版留下的快照不會蓋掉之後的資料）。還原前，目前的檔案另存為 `*.pre-rollback`。

#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::names::{
    PRE_ROLLBACK_SUFFIX, RESTORE_TMP_SUFFIX, SNAPSHOT_DIR_NAME, SNAPSHOT_STAGING_DIR_NAME,
    pre_rollback_name, restore_tmp_name,
};

/// 快照完成的標記（最後寫入；內容是 [`SnapshotBinding`]，沒有它的快照不會被還原）。
const SNAPSHOT_COMPLETE: &str = ".snapshot-complete";
/// `*.pre-rollback`／`*.restore-tmp` 保留的天數（之後在正常啟動時清掉）。
pub const LEFTOVER_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 3600);

/// 快照屬於哪一次換版（與換版日誌比對）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotBinding {
    /// 換版編號
    pub swap_id: String,
    /// 更新前的版本
    pub from: String,
    /// 目標版本
    pub to: String,
}

impl SnapshotBinding {
    fn to_text(&self, created_unix: u64) -> String {
        format!(
            "id={}\nfrom={}\nto={}\ncreated={created_unix}\n",
            self.swap_id, self.from, self.to
        )
    }

    fn matches_text(&self, text: &str) -> bool {
        let get = |key: &str| {
            text.lines()
                .filter_map(|l| l.split_once('='))
                .find(|(k, _)| k.trim() == key)
                .map(|(_, v)| v.trim())
        };
        !self.swap_id.is_empty()
            && get("id") == Some(self.swap_id.as_str())
            && get("from") == Some(self.from.as_str())
            && get("to") == Some(self.to.as_str())
    }
}
/// 單一檔案上限：超過的視為快取，不放進快照。
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// 快照總大小上限。
const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
/// 會整個放進快照的子資料夾。
const SNAPSHOT_DIRS: [&str; 1] = ["configs"];

/// 快照位置。
#[must_use]
pub fn snapshot_dir(updates_dir: &Path) -> PathBuf {
    updates_dir.join(SNAPSHOT_DIR_NAME)
}

/// 最上層的檔案是否屬於快照（設定類；快取、日誌與暫存檔除外）。
fn is_snapshot_file(name: &str) -> bool {
    let skipped = [
        "bin",
        "log",
        "tmp",
        "lock",
        PRE_ROLLBACK_SUFFIX,
        RESTORE_TMP_SUFFIX,
    ];
    !Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| skipped.iter().any(|s| ext.eq_ignore_ascii_case(s)))
}

/// 建立快照（先寫到暫存資料夾，完成後才改名為正式快照）。
///
/// # Errors
/// 無法讀寫時回傳錯誤；資料超過 [`MAX_TOTAL_BYTES`] 時回傳 [`io::ErrorKind::FileTooLarge`]
/// （呼叫端可選擇不做快照繼續更新）。兩者都不留下快照。
pub fn take(data_dir: &Path, updates_dir: &Path, binding: &SnapshotBinding) -> io::Result<()> {
    let target = snapshot_dir(updates_dir);
    let staging = updates_dir.join(SNAPSHOT_STAGING_DIR_NAME);
    let _ = fs::remove_dir_all(&staging);
    discard(updates_dir);
    fs::create_dir_all(&staging)?;
    let result = fill(data_dir, &staging).and_then(|()| {
        let created = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        fs::write(
            staging.join(SNAPSHOT_COMPLETE),
            binding.to_text(created).as_bytes(),
        )?;
        fs::rename(&staging, &target)
    });
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn fill(data_dir: &Path, staging: &Path) -> io::Result<()> {
    let mut total = 0u64;
    let entries = match fs::read_dir(data_dir) {
        Ok(entries) => entries,
        // 第一次執行還沒有資料夾：空快照
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        if kind.is_file() && is_snapshot_file(&name_text) {
            copy_capped(&entry.path(), &staging.join(&name), &mut total)?;
        } else if kind.is_dir()
            && SNAPSHOT_DIRS
                .iter()
                .any(|d| d.eq_ignore_ascii_case(&name_text))
        {
            copy_tree_capped(&entry.path(), &staging.join(&name), &mut total)?;
        }
    }
    Ok(())
}

fn copy_capped(src: &Path, dst: &Path, total: &mut u64) -> io::Result<()> {
    let len = fs::metadata(src)?.len();
    if len > MAX_FILE_BYTES {
        tracing::info!(file = %src.display(), len, "略過過大的檔案（不放進資料快照）");
        return Ok(());
    }
    *total += len;
    if *total > MAX_TOTAL_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "user data is larger than the snapshot limit",
        ));
    }
    fs::copy(src, dst).map(|_| ())
}

fn copy_tree_capped(src: &Path, dst: &Path, total: &mut u64) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if kind.is_dir() {
            copy_tree_capped(&entry.path(), &target, total)?;
        } else if kind.is_file() {
            copy_capped(&entry.path(), &target, total)?;
        }
    }
    Ok(())
}

/// 是否有完整的快照。
#[must_use]
pub fn exists(updates_dir: &Path) -> bool {
    snapshot_dir(updates_dir).join(SNAPSHOT_COMPLETE).is_file()
}

/// 快照是否屬於這次換版。
#[must_use]
pub fn belongs_to(updates_dir: &Path, binding: &SnapshotBinding) -> bool {
    fs::read_to_string(snapshot_dir(updates_dir).join(SNAPSHOT_COMPLETE))
        .is_ok_and(|text| binding.matches_text(&text))
}

/// 把快照內的檔案寫回資料夾（覆寫同名檔案前先另存為 `*.pre-rollback`；新版另外建立的檔案保留，
/// 舊版不認得也不影響）。
///
/// # Errors
/// 沒有完整的快照、快照不屬於這次換版，或寫回失敗時回傳錯誤（快照保留，之後可再試）。
pub fn restore(data_dir: &Path, updates_dir: &Path, binding: &SnapshotBinding) -> io::Result<()> {
    if !exists(updates_dir) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no complete snapshot",
        ));
    }
    if !belongs_to(updates_dir, binding) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "snapshot belongs to a different update",
        ));
    }
    fs::create_dir_all(data_dir)?;
    restore_tree(&snapshot_dir(updates_dir), data_dir, &binding.swap_id)
}

fn restore_tree(src: &Path, dst: &Path, swap_id: &str) -> io::Result<()> {
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name();
        if name == SNAPSHOT_COMPLETE {
            continue;
        }
        let target = dst.join(&name);
        if kind.is_dir() {
            fs::create_dir_all(&target)?;
            restore_tree(&entry.path(), &target, swap_id)?;
        } else if kind.is_file() {
            // 目前的檔案先另存（使用者可以找回新版期間的變更），再寫到旁邊後取代，斷電也不會留下半個檔案。
            // 同一次換版已有另存的檔案時保留第一份（第二次還原時目前的檔案已是快照內容，不能蓋掉新版期間的變更）
            if target.is_file() {
                let keep = dst.join(pre_rollback_name(&name.to_string_lossy(), swap_id));
                if !keep.exists() {
                    fs::copy(&target, &keep)?;
                    // 複製會沿用原檔的修改時間：改為現在，30 天的保存期限從另存的這一刻起算
                    fs::File::options()
                        .write(true)
                        .open(&keep)?
                        .set_modified(std::time::SystemTime::now())?;
                }
            }
            let temp = dst.join(restore_tmp_name(&name.to_string_lossy()));
            fs::copy(entry.path(), &temp)?;
            fs::rename(&temp, &target)?;
        }
    }
    Ok(())
}

/// 刪除快照。
pub fn discard(updates_dir: &Path) {
    let _ = fs::remove_dir_all(snapshot_dir(updates_dir));
}

/// 清掉超過 `max_age` 的 `*.pre-rollback`／`*.restore-tmp`（只看資料夾最上層與 `configs\`，也就是
/// 快照會還原的位置；只刪除這兩種 DeskKit 自己取的副檔名）。回傳刪除的檔案數。
pub fn sweep_leftovers(data_dir: &Path, max_age: std::time::Duration) -> usize {
    let now = std::time::SystemTime::now();
    let mut removed = 0;
    let mut dirs = vec![data_dir.to_path_buf()];
    dirs.extend(SNAPSHOT_DIRS.iter().map(|d| data_dir.join(d)));
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                // `configs\` 之下的子資料夾（小工具各自的設定）
                if path.starts_with(data_dir.join(SNAPSHOT_DIRS[0])) {
                    dirs.push(path);
                }
                continue;
            }
            let leftover = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case(PRE_ROLLBACK_SUFFIX)
                        || ext.eq_ignore_ascii_case(RESTORE_TMP_SUFFIX)
                });
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| now.duration_since(t).ok())
                .is_some_and(|age| age >= max_age);
            if kind.is_file() && leftover && old && fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply_update::test_support::temp_root;

    fn binding(id: &str) -> SnapshotBinding {
        SnapshotBinding {
            swap_id: id.to_string(),
            from: "0.5.0".to_string(),
            to: "0.6.0".to_string(),
        }
    }

    #[test]
    fn snapshot_restores_settings_and_layout_but_skips_caches_and_secrets() {
        let root = temp_root("snapshot");
        let data = root.join("data");
        let updates = data.join("updates");
        fs::create_dir_all(data.join("configs")).unwrap();
        fs::create_dir_all(data.join("secrets")).unwrap();
        fs::create_dir_all(&updates).unwrap();
        fs::write(data.join("layout.json"), r#"{"schema_version":3}"#).unwrap();
        fs::write(data.join("layout.json.bak.1"), "bak").unwrap();
        fs::write(data.join("wallpaper_blur_v2.bin"), "cache").unwrap();
        fs::write(data.join("configs").join("com.deskkit.clock.toml"), "a = 1").unwrap();
        fs::write(data.join("secrets").join("token"), "secret").unwrap();
        take(&data, &updates, &binding("swap-1")).unwrap();
        assert!(exists(&updates));
        let snap = snapshot_dir(&updates);
        assert!(snap.join("layout.json").is_file());
        assert!(
            snap.join("configs")
                .join("com.deskkit.clock.toml")
                .is_file()
        );
        assert!(
            !snap.join("wallpaper_blur_v2.bin").exists(),
            "caches skipped"
        );
        assert!(!snap.join("secrets").exists(), "secrets never copied");
        assert!(!snap.join("updates").exists());

        // 新版遷移了版面與設定，還新增了一個檔案
        fs::write(data.join("layout.json"), r#"{"schema_version":4}"#).unwrap();
        fs::write(
            data.join("configs").join("com.deskkit.clock.toml"),
            "a = 2\nb = 3",
        )
        .unwrap();
        fs::write(data.join("configs").join("new.toml"), "x").unwrap();
        // 別次換版的快照不還原，資料不變
        let err = restore(&data, &updates, &binding("swap-2")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            fs::read_to_string(data.join("layout.json")).unwrap(),
            r#"{"schema_version":4}"#
        );
        restore(&data, &updates, &binding("swap-1")).unwrap();
        // 還原前的檔案另存為 *.<換版編號>.pre-rollback
        assert_eq!(
            fs::read_to_string(data.join("layout.json.swap-1.pre-rollback")).unwrap(),
            r#"{"schema_version":4}"#
        );
        assert_eq!(
            fs::read_to_string(data.join("layout.json")).unwrap(),
            r#"{"schema_version":3}"#
        );
        assert_eq!(
            fs::read_to_string(data.join("configs").join("com.deskkit.clock.toml")).unwrap(),
            "a = 1"
        );
        assert!(
            data.join("configs").join("new.toml").is_file(),
            "unknown files kept"
        );
        assert_eq!(
            fs::read_to_string(data.join("secrets").join("token")).unwrap(),
            "secret"
        );
        discard(&updates);
        assert!(!exists(&updates));
        assert!(
            restore(&data, &updates, &binding("swap-1")).is_err(),
            "nothing to restore"
        );
        // 另存的檔案不會被下一次快照帶走
        take(&data, &updates, &binding("swap-3")).unwrap();
        assert!(
            !snapshot_dir(&updates)
                .join("layout.json.swap-1.pre-rollback")
                .exists()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn an_incomplete_snapshot_is_never_restored() {
        let root = temp_root("snapshot-partial");
        let data = root.join("data");
        let updates = root.join("updates");
        fs::create_dir_all(snapshot_dir(&updates)).unwrap();
        fs::write(snapshot_dir(&updates).join("layout.json"), "half").unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("layout.json"), "current").unwrap();
        assert!(restore(&data, &updates, &binding("swap-1")).is_err());
        assert_eq!(
            fs::read_to_string(data.join("layout.json")).unwrap(),
            "current"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_second_restore_keeps_the_first_pre_rollback_copy() {
        let root = temp_root("snapshot-twice");
        let data = root.join("data");
        let updates = data.join("updates");
        fs::create_dir_all(&updates).unwrap();
        fs::write(data.join("layout.json"), "before").unwrap();
        take(&data, &updates, &binding("swap-1")).unwrap();
        fs::write(data.join("layout.json"), "newer").unwrap();
        // 原檔的修改時間是 40 天前：另存的副本從現在起算，不會被 30 天的清理立刻刪掉
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(40 * 24 * 3600);
        fs::File::options()
            .write(true)
            .open(data.join("layout.json"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        restore(&data, &updates, &binding("swap-1")).unwrap();
        restore(&data, &updates, &binding("swap-1")).unwrap();
        let copy = data.join("layout.json.swap-1.pre-rollback");
        assert_eq!(
            fs::read_to_string(&copy).unwrap(),
            "newer",
            "the copy of the newer data survives a second recovery pass"
        );
        assert_eq!(sweep_leftovers(&data, LEFTOVER_MAX_AGE), 0);
        assert!(copy.is_file(), "the 30 days start when the copy is made");
        // 別次換版的還原另存自己的副本，不被第一份擋住
        take(&data, &updates, &binding("swap-2")).unwrap();
        fs::write(data.join("layout.json"), "newest").unwrap();
        restore(&data, &updates, &binding("swap-2")).unwrap();
        assert_eq!(
            fs::read_to_string(data.join("layout.json.swap-2.pre-rollback")).unwrap(),
            "newest"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn data_over_the_cap_is_reported_as_too_large() {
        let root = temp_root("snapshot-cap");
        let data = root.join("data");
        let updates = data.join("updates");
        fs::create_dir_all(data.join("configs")).unwrap();
        fs::create_dir_all(&updates).unwrap();
        let chunk = vec![b'x'; 7 * 1024 * 1024];
        for i in 0..10 {
            fs::write(data.join("configs").join(format!("w{i}.toml")), &chunk).unwrap();
        }
        let err = take(&data, &updates, &binding("swap-1")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::FileTooLarge);
        assert!(!exists(&updates));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn old_leftovers_are_swept_only_by_their_own_names() {
        let root = temp_root("snapshot-sweep");
        let data = root.join("data");
        fs::create_dir_all(data.join("configs").join("com.deskkit.clock")).unwrap();
        fs::write(data.join("layout.json.pre-rollback"), "a").unwrap();
        fs::write(data.join("configs").join("w.toml.restore-tmp"), "b").unwrap();
        fs::write(
            data.join("configs")
                .join("com.deskkit.clock")
                .join("c.toml.pre-rollback"),
            "c",
        )
        .unwrap();
        fs::write(data.join("layout.json"), "keep").unwrap();
        // 還沒過期：不刪
        assert_eq!(sweep_leftovers(&data, LEFTOVER_MAX_AGE), 0);
        assert_eq!(sweep_leftovers(&data, std::time::Duration::ZERO), 3);
        assert!(data.join("layout.json").is_file());
        let _ = fs::remove_dir_all(root);
    }
}
