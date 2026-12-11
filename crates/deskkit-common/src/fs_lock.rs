//! 跨行程排他鎖檔（不新增相依）。
//!
//! 以 `OpenOptions::create_new` 建立鎖檔：檔案系統保證同一時間只有一個行程能建立成功，
//! 其他行程以短間隔重試直到逾時。持有者結束（[`FileLock`] 被 drop）時刪除鎖檔。
//!
//! 行程在持有鎖時被強制結束會留下鎖檔；鎖檔的修改時間超過 `stale_after` 時視為遺留並清除。
//! 因此持有鎖的區段必須很短（只包住檔案讀改寫，不包住編譯等耗時工作）。

#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// 重試間隔。
const RETRY_INTERVAL: Duration = Duration::from_millis(15);

/// 已取得的排他鎖；drop 時刪除鎖檔。
#[derive(Debug)]
pub struct FileLock {
    path: PathBuf,
}

impl FileLock {
    /// 取得 `path` 的排他鎖：最多等 `timeout`；鎖檔存在超過 `stale_after` 視為遺留並清除。
    ///
    /// # Errors
    /// 逾時回傳 [`io::ErrorKind::TimedOut`]；無法建立上層目錄或鎖檔時回傳對應的 I/O 錯誤。
    pub fn acquire(path: &Path, timeout: Duration, stale_after: Duration) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let started = Instant::now();
        loop {
            match OpenOptions::new().write(true).create_new(true).open(path) {
                Ok(mut file) => {
                    let _ = writeln!(file, "{}", std::process::id());
                    return Ok(Self {
                        path: path.to_path_buf(),
                    });
                }
                Err(err)
                    if err.kind() == io::ErrorKind::AlreadyExists
                        || err.kind() == io::ErrorKind::PermissionDenied =>
                {
                    // Windows 上鎖檔正被刪除時可能回報存取被拒；兩者都視為「暫時被占用」
                    if is_stale(path, stale_after) {
                        let _ = fs::remove_file(path);
                        continue;
                    }
                }
                Err(err) => return Err(err),
            }
            if started.elapsed() >= timeout {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("timed out waiting for lock {}", path.display()),
                ));
            }
            thread::sleep(RETRY_INTERVAL);
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn is_stale(path: &Path, stale_after: Duration) -> bool {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age > stale_after)
}

/// 鎖檔路徑：在原檔名後加上 `.lock`。
#[must_use]
pub fn lock_path_for(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_holder_waits_and_stale_locks_are_cleared() {
        let dir = std::env::temp_dir().join(format!("deskkit-fslock-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("x.lock");
        let first = FileLock::acquire(&path, Duration::from_secs(1), Duration::from_secs(60))
            .expect("first");
        let err = FileLock::acquire(&path, Duration::from_millis(50), Duration::from_secs(60))
            .expect_err("held");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        drop(first);
        assert!(!path.exists());
        // 遺留的鎖檔（模擬持有者被強制結束）：超過 stale_after 即可取得
        fs::write(&path, "999999").expect("stale");
        thread::sleep(Duration::from_millis(60));
        let taken = FileLock::acquire(&path, Duration::from_secs(2), Duration::from_millis(20));
        assert!(taken.is_ok());
        drop(taken);
        let _ = fs::remove_dir_all(&dir);
    }
}
