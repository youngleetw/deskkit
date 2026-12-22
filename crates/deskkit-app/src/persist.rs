//! 延後、合併且去重的檔案寫入（`FP-14`）：`layout.json` 與宿主寫入的小工具設定檔。
//!
//! 過去管理中心每次點擊、每次拖移放開、每次換堆疊成員都立即序列化並 `sync_all` 一次 `layout.json`。
//! 現在改為：
//! - **變更當下就序列化**（[`submit`]）：寫入時不需要任何宿主狀態，任何時刻都能 [`flush_all`]；
//! - **內容雜湊去重**：與上一次寫入的內容相同時不寫；
//! - **合併**：同一個檔案在 [`DEBOUNCE`] 內的多次變更只寫最後一次，但從第一次變更起最多延後
//!   [`MAX_DELAY`]（持續拖移或連續點擊也不會一直不寫）；
//! - 結束、登出、鎖定、睡眠前一律 [`flush_all`]；面板當機（panic）時盡力寫出。
//!
//! 佇列在全域鎖之後。延後寫入（[`submit`]）、到期寫出與 [`flush_all`] 都在 UI 執行緒上；系統匣的登出攔截
//! 與 panic hook 也在 UI 執行緒上，以 `try_lock` 避免重入死結。其他執行緒（情境的背景寫入）要同步改寫
//! 同一個檔案時用 [`write_through`]：在同一次持鎖期間寫出延後中的舊內容、執行寫入並忘記雜湊，
//! UI 執行緒排入的新內容只會排在這次寫入之後。

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, TryLockError};
use std::time::{Duration, Instant, SystemTime};

use deskkit_desktop::{PersistedLayout, serialize_layout, write_layout_bytes};

use crate::save_status;

/// 最後一次變更後等這麼久才寫（期間的新變更重新計時）。
pub const DEBOUNCE: Duration = Duration::from_millis(500);
/// 從第一次尚未寫入的變更起，最多延後這麼久。
pub const MAX_DELAY: Duration = Duration::from_secs(2);
/// 寫入失敗後多久再試（磁碟滿或權限問題時不讓主迴圈空轉）。
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(5);

/// 行程啟動以來佇列實際寫入的檔案數（效能報告用）。
static WRITES: AtomicU64 = AtomicU64::new(0);

/// 要寫入的檔案種類（決定寫入方式與失敗時的提示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteKind {
    /// `layout.json`（含 `.bak.1`~`.bak.3` 輪替）
    Layout,
    /// 小工具的獨立設定檔（保留 `.bak`）
    Config {
        /// 實例鍵（儲存失敗提示用）
        widget_id: String,
    },
}

#[derive(Debug, Clone)]
struct Pending {
    bytes: Vec<u8>,
    hash: u64,
    first_submit: Instant,
    due: Instant,
    kind: WriteKind,
}

/// 延後寫入佇列（純狀態；全域實例見 [`submit`]、[`flush_due`]、[`flush_all`]）。
#[derive(Debug, Default)]
pub struct PersistQueue {
    pending: HashMap<PathBuf, Pending>,
    /// 每個檔案上一次成功寫入（或確認與磁碟相同）的內容雜湊
    last_written: HashMap<PathBuf, u64>,
    /// 測試用的延後時間（`None` 為 [`DEBOUNCE`]／[`MAX_DELAY`]）
    delay_override: Option<Duration>,
}

/// 測試用：以環境變數 `DESKKIT_PERSIST_DEBOUNCE_MS` 把延後時間拉長（最多 60 秒），
/// 讓「結束時寫出」與「去抖動到期寫出」可以分辨（`--quit` 測試）。
pub const DEBOUNCE_ENV: &str = "DESKKIT_PERSIST_DEBOUNCE_MS";

/// 解析 [`DEBOUNCE_ENV`] 的值（純函式）：只接受 1～60000 ms。
#[must_use]
pub fn parse_debounce_override(value: Option<&str>) -> Option<Duration> {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|ms| (1..=60_000).contains(ms))
        .map(Duration::from_millis)
}

fn content_hash(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

impl PersistQueue {
    /// 排入一次寫入。內容與上一次寫入相同時丟棄（並撤銷尚未寫入的舊變更）。
    pub fn submit(&mut self, path: &Path, bytes: Vec<u8>, kind: WriteKind, now: Instant) {
        let hash = content_hash(&bytes);
        if self.last_written.get(path) == Some(&hash) {
            self.pending.remove(path);
            return;
        }
        let first_submit = self.pending.get(path).map_or(now, |p| p.first_submit);
        let (debounce, max_delay) = self
            .delay_override
            .map_or((DEBOUNCE, MAX_DELAY), |d| (d, d.max(MAX_DELAY)));
        let due = (now + debounce).min(first_submit + max_delay);
        self.pending.insert(
            path.to_path_buf(),
            Pending {
                bytes,
                hash,
                first_submit,
                due,
                kind,
            },
        );
    }

    /// 最早的寫入時間（沒有待寫入時 `None`）。
    #[must_use]
    pub fn next_due(&self) -> Option<Instant> {
        self.pending.values().map(|p| p.due).min()
    }

    /// 尚未寫入的內容（讀取者先看這裡，確保讀到自己剛寫的）。
    #[must_use]
    pub fn pending_bytes(&self, path: &Path) -> Option<&[u8]> {
        self.pending.get(path).map(|p| p.bytes.as_slice())
    }

    /// 寫入所有到期的檔案；失敗的 [`RETRY_AFTER_FAILURE`] 後再試。回傳實際寫入數。
    pub fn flush_due(&mut self, now: Instant) -> usize {
        let due: Vec<PathBuf> = self
            .pending
            .iter()
            .filter(|(_, p)| p.due <= now)
            .map(|(path, _)| path.clone())
            .collect();
        let mut written = 0;
        for path in due {
            let Some(mut pending) = self.pending.remove(&path) else {
                continue;
            };
            match self.write_one(&path, &pending) {
                Ok(did_write) => written += usize::from(did_write),
                Err(err) => {
                    report_failure(&pending.kind, &err);
                    pending.due = now + RETRY_AFTER_FAILURE;
                    self.pending.insert(path, pending);
                }
            }
        }
        written
    }

    /// 立即寫入全部（可重複呼叫：沒有待寫入時不做事）。回傳每個失敗的路徑與錯誤（也已記入儲存失敗提示）。
    /// 失敗的內容保留在佇列中（例如登出被取消後，之後仍會再試），[`RETRY_AFTER_FAILURE`] 後重試。
    pub fn flush_all(&mut self, now: Instant) -> Vec<(PathBuf, io::Error)> {
        let mut errors = Vec::new();
        let paths: Vec<PathBuf> = self.pending.keys().cloned().collect();
        for path in paths {
            if let Err(err) = self.flush_path(&path, now) {
                errors.push((path, err));
            }
        }
        errors
    }

    /// 立即寫入單一檔案的待寫入內容（沒有時不做事）。失敗時內容保留、[`RETRY_AFTER_FAILURE`] 後再試。
    ///
    /// # Errors
    /// 寫入失敗時回傳 I/O 錯誤（已記入儲存失敗提示）。
    pub fn flush_path(&mut self, path: &Path, now: Instant) -> io::Result<()> {
        let Some(mut pending) = self.pending.remove(path) else {
            return Ok(());
        };
        match self.write_one(path, &pending) {
            Ok(_) => Ok(()),
            Err(err) => {
                report_failure(&pending.kind, &err);
                pending.due = now + RETRY_AFTER_FAILURE;
                self.pending.insert(path.to_path_buf(), pending);
                Err(err)
            }
        }
    }

    /// 忘記某個檔案上一次寫入的內容雜湊（有別的寫入者改了它，或檔案被刪除時呼叫）：
    /// 之後內容相同的寫入不會被誤判為「沒有變更」而略過。
    pub fn forget(&mut self, path: &Path) {
        self.last_written.remove(path);
    }

    /// 見 [`discard`]。
    pub fn discard(&mut self, path: &Path) {
        self.pending.remove(path);
        self.forget(path);
    }

    /// 見 [`write_through`]：先寫出延後中的內容，再執行同步寫入 `write`，最後忘記雜湊。
    /// 先寫出失敗時舊內容仍在佇列（稍後重試）；`succeeded` 判定同步寫入成功時把它丟掉，
    /// 否則重試時會以舊內容蓋掉剛寫入的新內容。
    pub fn write_through<T>(
        &mut self,
        path: &Path,
        now: Instant,
        write: impl FnOnce() -> T,
        succeeded: impl FnOnce(&T) -> bool,
    ) -> T {
        let _ = self.flush_path(path, now);
        let out = write();
        if succeeded(&out) {
            self.pending.remove(path);
        }
        self.forget(path);
        out
    }

    /// 忘記全部內容雜湊（刪除整批資料，例如移除小工具後呼叫）。
    pub fn forget_all(&mut self) {
        self.last_written.clear();
    }

    fn write_one(&mut self, path: &Path, pending: &Pending) -> io::Result<bool> {
        // 已知上一次寫入的雜湊（且不同）時，不必再讀磁碟比對內容
        let known_changed = self.last_written.contains_key(path);
        let wrote = match pending.kind {
            WriteKind::Layout => {
                write_layout_bytes(path, &pending.bytes, SystemTime::now(), known_changed)?
            }
            WriteKind::Config { .. } => {
                if !known_changed && fs::read(path).is_ok_and(|disk| disk == pending.bytes) {
                    false
                } else {
                    deskkit_common::atomic_file::write_atomic(path, &pending.bytes, true)?;
                    true
                }
            }
        };
        if wrote {
            WRITES.fetch_add(1, Ordering::Relaxed);
        }
        self.last_written.insert(path.to_path_buf(), pending.hash);
        Ok(wrote)
    }
}

fn report_failure(kind: &WriteKind, err: &io::Error) {
    match kind {
        WriteKind::Layout => save_status::record_layout_failure(err),
        WriteKind::Config { widget_id } => save_status::record_config_failure(widget_id, err),
    }
}

fn queue() -> &'static Mutex<PersistQueue> {
    static QUEUE: OnceLock<Mutex<PersistQueue>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let delay_override = parse_debounce_override(std::env::var(DEBOUNCE_ENV).ok().as_deref());
        if let Some(delay) = delay_override {
            tracing::warn!(?delay, "測試用：延後寫入時間已由環境變數覆寫");
        }
        Mutex::new(PersistQueue {
            delay_override,
            ..PersistQueue::default()
        })
    })
}

fn lock() -> MutexGuard<'static, PersistQueue> {
    // 佇列只含純資料：持鎖時 panic 也不會留下不一致的狀態
    queue()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 排入一次延後寫入（變更當下呼叫，`bytes` 為完整的新內容）。
pub fn submit(path: &Path, bytes: Vec<u8>, kind: WriteKind) {
    lock().submit(path, bytes, kind, Instant::now());
}

/// 最早的待寫入時間（主迴圈的喚醒計畫）。
#[must_use]
pub fn next_due() -> Option<Instant> {
    lock().next_due()
}

/// 寫入所有到期的檔案（主迴圈與管理中心的背景影格每輪呼叫；沒有到期時只取一次鎖）。
pub fn flush_due(now: Instant) {
    let _ = lock().flush_due(now);
}

/// 立即寫入全部待寫入的檔案（結束、登出、鎖定、睡眠前，或其他功能要讀 `layout.json` 之前）。
pub fn flush_all() -> Vec<(PathBuf, io::Error)> {
    lock().flush_all(Instant::now())
}

/// 盡力寫入全部：佇列正被使用（重入，例如在寫入途中 panic）時直接放棄，絕不等待。
/// 供系統匣的登出攔截與 panic hook 使用。佇列只含純資料，鎖曾因 panic 中毒時照常取用。
pub fn try_flush_all() {
    let guard = match queue().try_lock() {
        Ok(q) => Some(q),
        Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    };
    if let Some(mut q) = guard {
        let _ = q.flush_all(Instant::now());
    }
}

/// 立即寫入單一檔案尚未落盤的內容（要從磁碟讀它之前呼叫）。
pub fn flush_path(path: &Path) {
    let _ = lock().flush_path(path, Instant::now());
}

/// 同步改寫一個檔案（任何執行緒）：持鎖期間先寫出它延後中的內容、再執行 `write`（通常是讀取、合併後
/// 寫回），最後忘記佇列記住的雜湊。整段在同一次持鎖內，期間 UI 執行緒排入的新內容不會先落盤再被
/// 這次寫入蓋掉，也不會被誤判為「沒有變更」。延後中的內容寫出失敗而 `succeeded` 判定這次寫入成功時，
/// 丟掉那份舊內容（不再重試）。`write` 內不可再呼叫本模組的函式（鎖不可重入）。
pub fn write_through<T>(
    path: &Path,
    write: impl FnOnce() -> T,
    succeeded: impl FnOnce(&T) -> bool,
) -> T {
    lock().write_through(path, Instant::now(), write, succeeded)
}

/// 檔案已由別的寫入者完整改寫：丟掉它尚未寫出的舊內容（否則稍後會蓋掉新的），並忘記雜湊。
pub fn discard(path: &Path) {
    lock().discard(path);
}

/// 刪除了一批資料（例如移除小工具）：忘記全部雜湊，之後的寫入一律重新比對磁碟。
pub fn forget_all() {
    lock().forget_all();
}

/// 行程啟動以來佇列實際寫入的檔案數。
#[must_use]
pub fn write_count() -> u64 {
    WRITES.load(Ordering::Relaxed)
}

/// 延後寫入 `layout.json`：現在序列化（含往返自檢），最晚 [`MAX_DELAY`] 後落盤。
///
/// # Errors
/// 序列化或自檢失敗時回傳錯誤（沒有排入任何寫入）。
pub fn save_layout_debounced(path: &Path, persisted: &PersistedLayout) -> io::Result<()> {
    let bytes = serialize_layout(persisted)?;
    submit(path, bytes.into_bytes(), WriteKind::Layout);
    Ok(())
}

/// 立即寫入 `layout.json`（並撤銷同一個檔案尚未寫入的舊內容，避免之後被舊內容覆蓋）。
/// 用於刪除套件前後等必須立刻落盤的時機。
///
/// # Errors
/// 序列化或寫入失敗時回傳錯誤。
pub fn save_layout_now(path: &Path, persisted: &PersistedLayout) -> io::Result<()> {
    let bytes = serialize_layout(persisted)?;
    let mut q = lock();
    let now = Instant::now();
    q.submit(path, bytes.into_bytes(), WriteKind::Layout, now);
    q.flush_path(path, now)
}

/// 延後寫入宿主擁有的小工具設定檔（例如便條內容）：以目前內容（含尚未落盤的延後寫入）為基礎，
/// 現在加密並序列化，最晚 [`MAX_DELAY`] 後落盤。讀取或同步寫入同一個檔案前，呼叫端先 [`flush_path`]。
///
/// # Errors
/// 加密或序列化失敗時回傳錯誤（沒有排入任何寫入）。
pub fn save_widget_config_debounced(
    configs_dir: &Path,
    widget_id: &str,
    values: &std::collections::BTreeMap<String, String>,
) -> Result<(), deskkit_common::package::PackageError> {
    let path = deskkit_common::widget_config::widget_config_path(configs_dir, widget_id);
    let current = read_through(&path);
    let cipher = deskkit_desktop::WindowsDpapiCipher;
    let bytes = deskkit_common::widget_config::render_widget_config_with_cipher(
        current.as_deref(),
        values,
        Some(&cipher),
    )?;
    submit(
        &path,
        bytes,
        WriteKind::Config {
            widget_id: widget_id.to_string(),
        },
    );
    Ok(())
}

/// 讀取設定檔目前的內容：尚未落盤的延後寫入優先，否則讀磁碟。
#[must_use]
pub fn read_through(path: &Path) -> Option<String> {
    if let Some(bytes) = lock().pending_bytes(path) {
        return String::from_utf8(bytes.to_vec()).ok();
    }
    fs::read_to_string(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "deskkit-persist-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("root");
        root
    }

    fn cfg() -> WriteKind {
        WriteKind::Config {
            widget_id: "test".to_string(),
        }
    }

    #[test]
    fn unchanged_content_is_not_written_again() {
        let root = temp_root("same");
        let file = root.join("a.toml");
        let mut q = PersistQueue::default();
        let t0 = Instant::now();
        q.submit(&file, b"one".to_vec(), cfg(), t0);
        assert_eq!(q.flush_due(t0 + MAX_DELAY), 1);
        q.submit(&file, b"one".to_vec(), cfg(), t0 + MAX_DELAY);
        assert_eq!(q.next_due(), None, "與上次寫入相同：不排入");
        assert_eq!(q.flush_due(t0 + MAX_DELAY * 4), 0);
        // 改了又改回來：撤銷尚未寫入的變更
        q.submit(&file, b"two".to_vec(), cfg(), t0);
        q.submit(&file, b"one".to_vec(), cfg(), t0);
        assert_eq!(q.next_due(), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_burst_of_ten_submits_writes_once_with_the_last_content() {
        let root = temp_root("burst");
        let file = root.join("layout.json");
        let mut q = PersistQueue::default();
        let t0 = Instant::now();
        for i in 0..10u64 {
            let now = t0 + Duration::from_millis(30 * i);
            q.submit(&file, format!("v{i}").into_bytes(), cfg(), now);
            assert_eq!(q.flush_due(now), 0, "連續變更期間不寫");
        }
        let due = q.next_due().expect("pending");
        assert_eq!(due, t0 + Duration::from_millis(270) + DEBOUNCE);
        assert_eq!(q.flush_due(due), 1);
        assert_eq!(fs::read(&file).expect("read"), b"v9");
        assert_eq!(q.next_due(), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn constant_changes_cannot_starve_the_write_past_the_cap() {
        let root = temp_root("cap");
        let file = root.join("a.json");
        let mut q = PersistQueue::default();
        let t0 = Instant::now();
        let mut writes = 0;
        // 每 400 ms 變更一次、持續 5 秒：每次都把「最後變更後 500 ms」往後推，但最多延後 2 秒
        for i in 0..=12u64 {
            let now = t0 + Duration::from_millis(400 * i);
            writes += q.flush_due(now);
            q.submit(&file, format!("v{i}").into_bytes(), cfg(), now);
            assert!(q.next_due().expect("pending") <= now + DEBOUNCE);
        }
        assert!(
            writes >= 2,
            "5 秒內至少寫入兩次（每 2 秒一次），實際 {writes}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn flush_all_is_idempotent_and_reports_failures_without_leaving_tmp_files() {
        let root = temp_root("fail");
        let good = root.join("good.toml");
        // 目標是資料夾：改名取代一定失敗
        let bad = root.join("bad.toml");
        fs::create_dir_all(&bad).expect("dir");
        let mut q = PersistQueue::default();
        let now = Instant::now();
        q.submit(&good, b"ok".to_vec(), cfg(), now);
        q.submit(&bad, b"nope".to_vec(), cfg(), now);
        let errors = q.flush_all(now);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].0, bad);
        assert_eq!(fs::read(&good).expect("good"), b"ok");
        assert!(
            !deskkit_common::atomic_file::sibling_with_suffix(&bad, ".tmp").exists(),
            "失敗時清除暫存檔"
        );
        // 失敗的內容保留（例如登出被取消），之後再試；成功的不會重寫
        assert_eq!(q.next_due(), Some(now + RETRY_AFTER_FAILURE));
        assert_eq!(q.pending_bytes(&bad), Some(&b"nope"[..]));
        let again = q.flush_all(now);
        assert_eq!(again.len(), 1, "只重試失敗的那一個");
        fs::remove_dir_all(&bad).expect("unblock");
        assert!(q.flush_all(now).is_empty(), "障礙排除後寫入成功");
        assert_eq!(fs::read(&bad).expect("bad"), b"nope");
        assert!(q.flush_all(now).is_empty(), "再呼叫一次不做事");
        assert_eq!(q.next_due(), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn discarded_content_never_overwrites_the_file() {
        let root = temp_root("discard");
        let file = root.join("layout.json");
        let mut q = PersistQueue::default();
        let now = Instant::now();
        q.submit(&file, b"stale".to_vec(), cfg(), now);
        fs::write(&file, b"migrated").expect("write");
        q.discard(&file);
        assert_eq!(q.next_due(), None);
        assert!(q.flush_all(now).is_empty());
        assert_eq!(fs::read(&file).expect("read"), b"migrated");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn debounce_override_is_bounded_and_stretches_the_cap() {
        assert_eq!(parse_debounce_override(None), None);
        assert_eq!(parse_debounce_override(Some("abc")), None);
        assert_eq!(parse_debounce_override(Some("0")), None);
        assert_eq!(parse_debounce_override(Some("60001")), None);
        assert_eq!(
            parse_debounce_override(Some(" 10000 ")),
            Some(Duration::from_secs(10))
        );
        let mut q = PersistQueue {
            delay_override: Some(Duration::from_secs(10)),
            ..PersistQueue::default()
        };
        let t0 = Instant::now();
        q.submit(Path::new("x.json"), b"1".to_vec(), cfg(), t0);
        assert_eq!(q.next_due(), Some(t0 + Duration::from_secs(10)));
    }

    #[test]
    fn forgetting_a_hash_lets_identical_content_be_written_again() {
        let root = temp_root("forget");
        let file = root.join("a.toml");
        let mut q = PersistQueue::default();
        let t0 = Instant::now();
        q.submit(&file, b"one".to_vec(), cfg(), t0);
        assert_eq!(q.flush_due(t0 + MAX_DELAY), 1);
        // 別的寫入者刪除了檔案：沒有 forget 時相同內容會被略過
        fs::remove_file(&file).expect("delete");
        q.forget(&file);
        q.submit(&file, b"one".to_vec(), cfg(), t0 + MAX_DELAY);
        assert!(q.next_due().is_some(), "忘記雜湊後重新排入");
        assert_eq!(q.flush_due(t0 + MAX_DELAY * 3), 1);
        assert_eq!(fs::read(&file).expect("read"), b"one");
        q.forget_all();
        q.submit(&file, b"one".to_vec(), cfg(), t0);
        assert_eq!(q.flush_due(t0 + MAX_DELAY), 0, "與磁碟相同：比對後不寫");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn failed_periodic_write_retries_later_instead_of_spinning() {
        let root = temp_root("retry");
        let bad = root.join("bad.json");
        fs::create_dir_all(&bad).expect("dir");
        let mut q = PersistQueue::default();
        let now = Instant::now();
        q.submit(&bad, b"x".to_vec(), cfg(), now);
        assert_eq!(q.flush_due(now + MAX_DELAY), 0);
        assert_eq!(q.next_due(), Some(now + MAX_DELAY + RETRY_AFTER_FAILURE));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_successful_write_through_drops_the_pending_write_whose_flush_failed() {
        let root = temp_root("through");
        let file = root.join("a.toml");
        // 先讓延後中的舊內容寫不出去（路徑是資料夾）
        fs::create_dir_all(&file).expect("dir");
        let mut q = PersistQueue::default();
        let now = Instant::now();
        q.submit(&file, b"old".to_vec(), cfg(), now);
        let wrote = q.write_through(
            &file,
            now,
            || fs::remove_dir_all(&file).and_then(|()| fs::write(&file, b"new")),
            Result::is_ok,
        );
        assert!(wrote.is_ok());
        assert_eq!(q.next_due(), None, "舊內容不再重試");
        assert_eq!(fs::read(&file).expect("read"), b"new");

        // 同步寫入失敗時舊內容保留，稍後重試
        let bad = root.join("b.toml");
        fs::create_dir_all(&bad).expect("dir");
        q.submit(&bad, b"old".to_vec(), cfg(), now);
        let failed = q.write_through(&bad, now, || fs::write(&bad, b"new"), Result::is_ok);
        assert!(failed.is_err());
        assert_eq!(q.next_due(), Some(now + RETRY_AFTER_FAILURE));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn layout_writes_through_the_layout_store_and_skips_identical_disk_content() {
        let root = temp_root("layout");
        let file = root.join("layout.json");
        let layout = PersistedLayout::default();
        let bytes = serialize_layout(&layout).expect("ser").into_bytes();
        fs::write(&file, &bytes).expect("seed");
        let mut q = PersistQueue::default();
        let now = Instant::now();
        q.submit(&file, bytes.clone(), WriteKind::Layout, now);
        assert_eq!(q.flush_due(now + MAX_DELAY), 0, "與磁碟相同：不寫");
        q.submit(&file, bytes, WriteKind::Layout, now);
        assert_eq!(q.next_due(), None, "雜湊已知：連排入都不必");
        let _ = fs::remove_dir_all(&root);
    }
}
