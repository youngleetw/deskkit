//! 耐當機的檔案寫入：寫暫存檔 → `sync_all` → 以 `rename` 原子取代，可選擇先把目前的主檔保留為 `.bak`。
//!
//! 任何時刻磁碟上的主檔都是完整的舊內容或完整的新內容；`sync_all`（`FlushFileBuffers`）確保
//! 取代前新內容已落到磁碟，斷電或強制結束時不會出現「新檔名、空內容」。

#![forbid(unsafe_code)]

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// 行程啟動以來經 [`write_synced`] 落盤（`sync_all`）的檔案次數（效能報告 `io.file_writes` 使用）。
static SYNCED_WRITES: AtomicU64 = AtomicU64::new(0);

/// 行程啟動以來經 [`write_synced`] 落盤的檔案次數（含暫存檔與備份；每次都是一次 `FlushFileBuffers`）。
#[must_use]
pub fn synced_write_count() -> u64 {
    SYNCED_WRITES.load(Ordering::Relaxed)
}

/// 在 `path` 後面加上後綴（`a.toml` → `a.toml<suffix>`）。
#[must_use]
pub fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// `path` 的備份檔路徑（`<path>.bak`）。
#[must_use]
pub fn backup_path(path: &Path) -> PathBuf {
    sibling_with_suffix(path, ".bak")
}

/// 寫入檔案並在關閉前 `sync_all`。
///
/// # Errors
/// 建立、寫入或同步失敗時回傳 I/O 錯誤。
pub fn write_synced(path: &Path, data: &[u8]) -> io::Result<()> {
    SYNCED_WRITES.fetch_add(1, Ordering::Relaxed);
    let mut file = fs::File::create(path)?;
    file.write_all(data)?;
    file.sync_all()
}

/// 以 `rename` 直接覆蓋目標檔（Windows 上為 `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`）；
/// 失敗時清掉暫存檔，舊檔保持原樣。
///
/// # Errors
/// 改名失敗時回傳 I/O 錯誤。
pub fn commit_replace(tmp: &Path, target: &Path) -> io::Result<()> {
    fs::rename(tmp, target).inspect_err(|_| {
        let _ = fs::remove_file(tmp);
    })
}

/// 把目前的 `path` 複製為 `<path>.bak`（同樣經暫存檔、`sync_all`、原子取代）。主檔不存在時不做事。
///
/// # Errors
/// 複製、同步或改名失敗時回傳 I/O 錯誤（主檔不受影響）。
pub fn refresh_backup(path: &Path) -> io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let backup = backup_path(path);
    let backup_tmp = sibling_with_suffix(&backup, ".tmp");
    fs::copy(path, &backup_tmp)?;
    fs::OpenOptions::new()
        .write(true)
        .open(&backup_tmp)?
        .sync_all()?;
    commit_replace(&backup_tmp, &backup)
}

/// 原子寫入 `path`：寫 `<path>.tmp` → `sync_all` → 原子取代。`keep_backup` 為 `true` 時，
/// 取代前先把目前的主檔保留為 `<path>.bak`（備份失敗只回報在第二個回傳值，不阻止寫入）。
///
/// # Errors
/// 建立目錄、寫入暫存檔或取代主檔失敗時回傳 I/O 錯誤（主檔保持原樣）。
pub fn write_atomic(path: &Path, data: &[u8], keep_backup: bool) -> io::Result<Option<io::Error>> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp = sibling_with_suffix(path, ".tmp");
    write_synced(&tmp, data).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?;
    let backup_error = if keep_backup {
        refresh_backup(path).err()
    } else {
        None
    };
    commit_replace(&tmp, path)?;
    Ok(backup_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_atomically_and_keeps_the_previous_version_as_backup() {
        let root = std::env::temp_dir().join(format!("deskkit-atomic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let file = root.join("nested").join("a.toml");
        assert!(write_atomic(&file, b"one", true).expect("first").is_none());
        assert!(!backup_path(&file).exists(), "沒有舊檔就沒有備份");
        write_atomic(&file, b"two", true).expect("second");
        assert_eq!(fs::read(&file).expect("main"), b"two");
        assert_eq!(fs::read(backup_path(&file)).expect("bak"), b"one");
        write_atomic(&file, b"three", false).expect("third");
        assert_eq!(fs::read(backup_path(&file)).expect("bak unchanged"), b"one");
        assert!(!sibling_with_suffix(&file, ".tmp").exists());
        let _ = fs::remove_dir_all(&root);
    }
}
