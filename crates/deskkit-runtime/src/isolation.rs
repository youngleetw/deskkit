//! 第三方小工具隔離儲存、持久化 KV 配額、隔離資料夾防穿越與單小工具 HTTP 流量限額（對應 `P1-07`、`SC-27a`）。
//!
//! 本模組 100% 純安全 Rust（`#![forbid(unsafe_code)]`），強制落實：
//! - 每小工具專屬隔離資料夾（`%LOCALAPPDATA%\DeskKit\widget-data\<widget-id>\`）與目錄總容量配額
//! - 原子化持久化 KV 儲存（`.tmp` 校驗替換）與位元組配額（預設 64 KiB）
//! - 嚴格路徑穿越防護（拒絕 `..`、絕對路徑、磁碟機前綴與不合法字元）
//! - 單一小工具滑動視窗 HTTP 請求次數與流量位元組上限，搭配網域白名單與 SSRF 防護

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, VecDeque};
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use deskkit_common::FilesystemPermission;

/// 預設單一小工具隔離資料夾容量上限 (4 MiB)。
pub(crate) const DEFAULT_MAX_ISOLATED_DIR_BYTES: u64 = 4 * 1024 * 1024;
/// 預設單一小工具 HTTP 滑動視窗長度 (60 秒)。
pub(crate) const DEFAULT_HTTP_WINDOW_SECS: u64 = 60;
/// 預設單一小工具每視窗最大 HTTP 請求次數。
pub(crate) const DEFAULT_MAX_HTTP_REQUESTS_PER_WINDOW: usize = 30;
/// 預設單一小工具每視窗最大 HTTP 傳輸流量 (2 MiB)。
pub(crate) const DEFAULT_MAX_HTTP_BYTES_PER_WINDOW: u64 = 2 * 1024 * 1024;

/// 取得預設的小工具隔離資料根目錄（`%LOCALAPPDATA%\DeskKit\widget-data`）。
#[must_use]
pub fn default_widget_data_root() -> PathBuf {
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        let trimmed = local_app_data.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("DeskKit").join("widget-data");
        }
    }
    env::temp_dir().join("DeskKit").join("widget-data")
}

/// 驗證並正規化小工具 ID 作為單一安全資料夾名稱。
///
/// 規則與 Manifest 的 `widget.id` 驗證相同（[`deskkit_common::widget_id`]）：每段以英數字開頭結尾，
/// 因此 Win32 去掉尾點後不會落到另一個小工具的資料夾，也不會是裝置名。
///
/// # Errors
/// ID 不符合 [`deskkit_common::widget_id::check_widget_id`] 時回傳錯誤訊息。
///
/// 也接受實例鍵（`套件 ID#n`，`FP-30`）：套件 ID 部分同樣驗證，後綴只能是 2..=9 的數字。
pub fn sanitize_widget_dir_name(widget_id: &str) -> Result<String, String> {
    deskkit_common::InstanceKey::parse(widget_id)
        .map(|key| key.storage_name())
        .ok_or_else(|| {
            let reason =
                deskkit_common::widget_id::check_widget_id(deskkit_common::package_of(widget_id))
                    .err()
                    .map_or("invalid instance suffix", |r| r.describe());
            format!("unsafe widget id for storage isolation: '{widget_id}' ({reason})")
        })
}

/// 隔離 KV 兩次寫入磁碟之間的最小間隔：小工具在 UI 執行緒上頻繁 `kv-set` 時，
/// 每個間隔最多寫一次檔案（暫停、重建、移除與程式結束前一律立即寫入）。
pub(crate) const KV_MIN_FLUSH_INTERVAL: Duration = Duration::from_secs(2);

/// 載入 `kv.json` 時的結果（診斷與測試用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KvLoadOutcome {
    /// 純記憶體儲存，或磁碟上還沒有任何 KV 檔
    Fresh,
    /// 由 `kv.json` 正常載入
    Loaded,
    /// `kv.json` 損毀或超出配額：損毀檔已另存，內容由 `kv.json.bak` 還原
    RestoredFromBackup,
    /// `kv.json` 損毀或超出配額且沒有可用的備份：損毀檔已另存，從空的 KV 開始
    ResetAfterCorruption,
}

/// 讀取並驗證一份 KV 檔（不存在、無法解析或超出配額時回傳 `None`）。
fn read_valid_kv(path: &Path, max_kv_bytes: usize) -> Option<(BTreeMap<String, String>, usize)> {
    let raw = fs::read_to_string(path).ok()?;
    let loaded = serde_json::from_str::<BTreeMap<String, String>>(&raw).ok()?;
    let total: usize = loaded.iter().map(|(k, v)| k.len() + v.len()).sum();
    (total <= max_kv_bytes).then_some((loaded, total))
}

/// 在 `path` 旁加上後綴的檔名（`kv.json` → `kv.json<suffix>`）。
fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// 載入小工具 KV：主檔可用就用主檔；主檔損毀（或超出配額）時把它改名另存（不覆蓋），
/// 改由 `kv.json.bak` 還原並記錄警告。回傳 `(內容, 位元組數, 結果, 是否需要寫回主檔)`。
fn load_kv_with_recovery(
    widget_id: &str,
    kv_path: &Path,
    max_kv_bytes: usize,
) -> (BTreeMap<String, String>, usize, KvLoadOutcome, bool) {
    if let Some((kv, bytes)) = read_valid_kv(kv_path, max_kv_bytes) {
        return (kv, bytes, KvLoadOutcome::Loaded, false);
    }
    let backup_path = sibling_with_suffix(kv_path, ".bak");
    let primary_exists = kv_path.exists();
    if primary_exists {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        // 不覆蓋先前另存的損毀檔：同一秒內重複發生時加上序號
        let aside = (0u32..1000)
            .map(|n| {
                let suffix = if n == 0 {
                    format!(".corrupt-{stamp}")
                } else {
                    format!(".corrupt-{stamp}-{n}")
                };
                sibling_with_suffix(kv_path, &suffix)
            })
            .find(|candidate| !candidate.exists())
            .unwrap_or_else(|| sibling_with_suffix(kv_path, &format!(".corrupt-{stamp}-last")));
        match fs::rename(kv_path, &aside) {
            Ok(()) => tracing::warn!(
                widget_id,
                saved_as = %aside.display(),
                "小工具 KV 檔損毀或超出配額，已另存損毀檔"
            ),
            Err(err) => tracing::warn!(
                widget_id,
                error = %err,
                "小工具 KV 檔損毀或超出配額，且無法另存損毀檔"
            ),
        }
    }
    match read_valid_kv(&backup_path, max_kv_bytes) {
        Some((kv, bytes)) => {
            if primary_exists {
                tracing::warn!(widget_id, "已由 kv.json.bak 還原小工具 KV");
            }
            (kv, bytes, KvLoadOutcome::RestoredFromBackup, true)
        }
        None if primary_exists => {
            tracing::warn!(widget_id, "小工具 KV 沒有可用的備份，從空白開始");
            (
                BTreeMap::new(),
                0,
                KvLoadOutcome::ResetAfterCorruption,
                false,
            )
        }
        None => (BTreeMap::new(), 0, KvLoadOutcome::Fresh, false),
    }
}

/// 單一小工具的持久化隔離 KV 與資料夾配額管理器。
///
/// `kv_set` 只更新記憶體並標記 dirty；宿主在每次回呼結束後呼叫 [`Self::flush_if_due`]
/// （最小間隔 [`KV_MIN_FLUSH_INTERVAL`]），並在暫停、重建、移除與結束前呼叫 [`Self::flush_now`]。
/// 物件被丟棄時也會寫入尚未寫入的內容，避免遺失資料。
/// 部分欄位與方法僅測試路徑使用（production 只走 `with_data_root`／`in_memory` 與 KV 讀寫），
/// 以 `#[allow(dead_code)]` 保留（Wave 12 清理規則 2：降級優於刪除）。
#[derive(Debug)]
#[allow(dead_code)]
pub(crate) struct WidgetStorageIsolation {
    widget_id: String,
    filesystem_perm: FilesystemPermission,
    isolated_dir: Option<PathBuf>,
    kv_path: Option<PathBuf>,
    kv: BTreeMap<String, String>,
    kv_bytes: usize,
    max_kv_bytes: usize,
    max_dir_bytes: u64,
    /// 記憶體中的 KV 有尚未寫入磁碟的變更
    dirty: bool,
    /// 上一次寫入磁碟的時間
    last_flush: Option<Instant>,
    /// 累計寫入磁碟次數（診斷與測試用）
    disk_writes: u64,
    /// 載入時的結果
    load_outcome: KvLoadOutcome,
}

#[allow(dead_code)] // 部分方法僅測試使用，見 struct 文件註解
impl WidgetStorageIsolation {
    /// 建立純記憶體隔離 KV 儲存（不寫入磁碟，適用於無頭單元測試或暫時預覽）。
    #[must_use]
    pub fn in_memory(
        widget_id: impl Into<String>,
        filesystem_perm: FilesystemPermission,
        max_kv_bytes: usize,
    ) -> Self {
        Self {
            widget_id: widget_id.into(),
            filesystem_perm,
            isolated_dir: None,
            kv_path: None,
            kv: BTreeMap::new(),
            kv_bytes: 0,
            max_kv_bytes,
            max_dir_bytes: DEFAULT_MAX_ISOLATED_DIR_BYTES,
            dirty: false,
            last_flush: None,
            disk_writes: 0,
            load_outcome: KvLoadOutcome::Fresh,
        }
    }

    /// 建立具磁碟持久化之單一小工具隔離儲存（位於 `data_root/<widget-id>/`）。
    ///
    /// 若已存在合法 `kv.json` 且未超過 `max_kv_bytes` 配額，將自動載入還原；`kv.json` 損毀或超出配額時，
    /// 損毀檔改名另存（`kv.json.corrupt-<時間>`，不會被覆蓋），內容由 `kv.json.bak`（上一次成功寫入前的版本）還原。
    ///
    /// # Errors
    /// `widget_id` 包含不安全字元時回傳錯誤訊息。
    pub fn with_data_root(
        data_root: &Path,
        widget_id: &str,
        filesystem_perm: FilesystemPermission,
        max_kv_bytes: usize,
        max_dir_bytes: u64,
    ) -> Result<Self, String> {
        let safe_name = sanitize_widget_dir_name(widget_id)?;
        let widget_dir = data_root.join(safe_name);
        let kv_path = widget_dir.join("kv.json");
        let (kv, kv_bytes, load_outcome, needs_rewrite) =
            load_kv_with_recovery(widget_id, &kv_path, max_kv_bytes);

        let isolated_dir = if filesystem_perm == FilesystemPermission::IsolatedData {
            Some(widget_dir.join("files"))
        } else {
            None
        };

        Ok(Self {
            widget_id: widget_id.to_string(),
            filesystem_perm,
            isolated_dir,
            kv_path: Some(kv_path),
            kv,
            kv_bytes,
            max_kv_bytes,
            max_dir_bytes,
            // 由備份還原時，下一次寫入把內容寫回主檔
            dirty: needs_rewrite,
            last_flush: None,
            disk_writes: 0,
            load_outcome,
        })
    }

    /// 載入 `kv.json` 時的結果（是否由備份還原等）。
    #[must_use]
    pub const fn load_outcome(&self) -> KvLoadOutcome {
        self.load_outcome
    }

    /// 讀取 KV 鍵值。
    #[must_use]
    pub fn kv_get(&self, key: &str) -> Option<String> {
        self.kv.get(key).cloned()
    }

    /// 寫入 KV 鍵值（嚴格執行 `max_kv_bytes` 配額）。只更新記憶體並標記 dirty，
    /// 磁碟寫入由 [`Self::flush_if_due`] / [`Self::flush_now`] 批次完成。
    ///
    /// # Errors
    /// 超出 KV 配額時回傳錯誤訊息。
    pub fn kv_set(&mut self, key: String, value: String) -> Result<(), String> {
        let prev_size = self.kv.get(&key).map_or(0, |old| key.len() + old.len());
        let next_size = key.len() + value.len();
        let projected = self
            .kv_bytes
            .saturating_sub(prev_size)
            .saturating_add(next_size);
        if projected > self.max_kv_bytes {
            return Err(format!(
                "KV quota exceeded for '{}' ({projected} > {} bytes)",
                self.widget_id, self.max_kv_bytes
            ));
        }

        self.kv_bytes = projected;
        self.kv.insert(key, value);
        self.dirty = self.kv_path.is_some();
        Ok(())
    }

    /// 是否有尚未寫入磁碟的變更。
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// 有尚未寫入的變更時，[`Self::flush_if_due`] 會寫入的最早時間（主迴圈據此準時醒來，`FP-11`）。
    #[must_use]
    pub fn flush_due_at(&self) -> Option<Instant> {
        if !self.dirty {
            return None;
        }
        Some(
            self.last_flush
                .map_or_else(Instant::now, |at| at + KV_MIN_FLUSH_INTERVAL),
        )
    }

    /// 累計寫入磁碟的次數。
    #[must_use]
    pub const fn disk_writes(&self) -> u64 {
        self.disk_writes
    }

    /// 承接前一個實例的寫入次數（陷阱後重建時延續統計）。
    pub const fn carry_disk_writes(&mut self, prior: u64) {
        self.disk_writes = self.disk_writes.saturating_add(prior);
    }

    /// 有尚未寫入的變更，且距上次寫入已達 [`KV_MIN_FLUSH_INTERVAL`] 時寫入磁碟；回傳是否寫入。
    pub fn flush_if_due(&mut self, now: Instant) -> bool {
        let due = self
            .last_flush
            .is_none_or(|at| now.saturating_duration_since(at) >= KV_MIN_FLUSH_INTERVAL);
        if self.dirty && due {
            self.write_out(now);
            return true;
        }
        false
    }

    /// 立即寫入尚未寫入的變更（不受最小間隔限制）；回傳是否寫入。
    pub fn flush_now(&mut self) -> bool {
        if self.dirty {
            self.write_out(Instant::now());
            return true;
        }
        false
    }

    fn write_out(&mut self, now: Instant) {
        self.last_flush = Some(now);
        match self.flush_kv_atomic() {
            Ok(()) => {
                self.dirty = false;
                self.disk_writes = self.disk_writes.saturating_add(1);
            }
            Err(err) => {
                // 保留 dirty：下一次到期時再試
                tracing::warn!(widget_id = %self.widget_id, error = %err, "寫入小工具 KV 失敗");
            }
        }
    }

    /// 目前已使用的 KV 位元組數。
    #[must_use]
    pub const fn kv_bytes_used(&self) -> usize {
        self.kv_bytes
    }

    /// 在小工具專屬隔離資料目錄中安全解析相對檔案路徑（拒絕所有路徑穿越與未授權存取）。
    ///
    /// # Errors
    /// 未宣告 `FilesystemPermission::IsolatedData`、未配置磁碟根目錄或路徑含穿越元件時回傳錯誤。
    pub fn resolve_isolated_file(&self, relative_path: &str) -> Result<PathBuf, String> {
        if self.filesystem_perm != FilesystemPermission::IsolatedData {
            return Err(format!(
                "filesystem permission 'isolated_data' not granted to '{}'",
                self.widget_id
            ));
        }
        let Some(ref root) = self.isolated_dir else {
            return Err("isolated filesystem directory is disabled".to_string());
        };
        if relative_path.is_empty() || relative_path.contains('\0') {
            return Err("invalid empty or null-containing relative path".to_string());
        }

        let rel = Path::new(relative_path);
        let mut clean = PathBuf::new();
        for comp in rel.components() {
            match comp {
                Component::Normal(part) => clean.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(format!(
                        "path traversal or absolute path rejected: '{relative_path}'"
                    ));
                }
            }
        }
        if clean.as_os_str().is_empty() {
            return Err("relative path resolved to directory root".to_string());
        }
        Ok(root.join(clean))
    }

    /// 計算隔離資料目錄目前實際佔用之位元組數。
    #[must_use]
    pub fn isolated_dir_bytes_used(&self) -> u64 {
        self.isolated_dir
            .as_deref()
            .map_or(0, compute_dir_size_bytes)
    }

    /// 在隔離資料目錄安全寫入檔案並強制檢查 `max_dir_bytes` 目錄容量配額。
    ///
    /// # Errors
    /// 未授權、路徑非法、超出目錄容量配額或 I/O 失敗時回傳錯誤訊息。
    pub fn write_isolated_file(&self, relative_path: &str, data: &[u8]) -> Result<PathBuf, String> {
        let target = self.resolve_isolated_file(relative_path)?;
        let existing_len = fs::metadata(&target).map_or(0, |m| m.len());
        let current_total = self.isolated_dir_bytes_used();
        let new_len = u64::try_from(data.len()).unwrap_or(u64::MAX);
        let projected = current_total
            .saturating_sub(existing_len)
            .saturating_add(new_len);
        if projected > self.max_dir_bytes {
            return Err(format!(
                "isolated directory quota exceeded for '{}' ({projected} > {} bytes)",
                self.widget_id, self.max_dir_bytes
            ));
        }

        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create isolated parent directory: {e}"))?;
        }
        let tmp = temp_sibling_path(&target);
        write_synced(&tmp, data).map_err(|e| format!("failed to write isolated temp file: {e}"))?;
        commit_replace(&tmp, &target)
            .map_err(|e| format!("failed to commit isolated file: {e}"))?;
        Ok(target)
    }

    fn flush_kv_atomic(&self) -> Result<(), String> {
        let Some(ref kv_path) = self.kv_path else {
            return Ok(());
        };
        if let Some(parent) = kv_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create widget KV directory: {e}"))?;
        }
        let serialized = serde_json::to_string_pretty(&self.kv)
            .map_err(|e| format!("failed to serialize widget KV: {e}"))?;
        let tmp = temp_sibling_path(kv_path);
        write_synced(&tmp, serialized.as_bytes())
            .map_err(|e| format!("failed to write widget KV temp file: {e}"))?;
        // 取代前把目前的主檔保留為 kv.json.bak（主檔之後若損毀，由它還原）
        if kv_path.exists() {
            let backup = sibling_with_suffix(kv_path, ".bak");
            let backup_tmp = temp_sibling_path(&backup);
            let kept = fs::copy(kv_path, &backup_tmp)
                .and_then(|_| {
                    fs::OpenOptions::new()
                        .write(true)
                        .open(&backup_tmp)?
                        .sync_all()
                })
                .and_then(|()| commit_replace(&backup_tmp, &backup));
            if let Err(err) = kept {
                tracing::warn!(widget_id = %self.widget_id, error = %err, "無法更新小工具 KV 備份");
            }
        }
        commit_replace(&tmp, kv_path)
            .map_err(|e| format!("failed to commit widget KV file: {e}"))?;
        Ok(())
    }
}

impl Drop for WidgetStorageIsolation {
    fn drop(&mut self) {
        // 實例重建、移除或程式結束時寫入尚未寫入的變更，不遺失資料
        let _ = self.flush_now();
    }
}

/// 以 `rename` 直接覆蓋目標檔（Windows 上為 `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`）：
/// 任何時刻目標都是完整的舊內容或完整的新內容，不會先刪舊檔而在當機時兩者皆失。
/// 失敗時清掉暫存檔，舊檔保持原樣。
fn commit_replace(tmp: &Path, target: &Path) -> std::io::Result<()> {
    fs::rename(tmp, target).inspect_err(|_| {
        let _ = fs::remove_file(tmp);
    })
}

fn temp_sibling_path(path: &Path) -> PathBuf {
    sibling_with_suffix(path, ".tmp")
}

/// 寫入檔案並在關閉前 `sync_all`（`FlushFileBuffers`）：`rename` 取代目標前，內容已確實落到磁碟，
/// 斷電或強制結束時不會出現「新檔名、空內容」。
fn write_synced(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut file = fs::File::create(path)?;
    file.write_all(data)?;
    file.sync_all()
}

#[allow(dead_code)] // 僅經測試路徑的 isolated_dir_bytes_used 使用
fn compute_dir_size_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir() {
                total = total.saturating_add(compute_dir_size_bytes(&path));
            }
        }
    }
    total
}

/// 單一小工具 HTTP 滑動視窗流量與請求頻率配額管理器（對應 `SC-27a`）。
#[derive(Debug)]
#[allow(dead_code)]
pub(crate) struct HttpTrafficQuota {
    window: Duration,
    max_requests: usize,
    max_bytes: u64,
    history: VecDeque<(Instant, u64)>,
}

#[allow(dead_code)]
impl Default for HttpTrafficQuota {
    fn default() -> Self {
        Self::new(
            Duration::from_secs(DEFAULT_HTTP_WINDOW_SECS),
            DEFAULT_MAX_HTTP_REQUESTS_PER_WINDOW,
            DEFAULT_MAX_HTTP_BYTES_PER_WINDOW,
        )
    }
}

#[allow(dead_code)]
impl HttpTrafficQuota {
    /// 建立自訂滑動視窗與容量上限之 HTTP 配額控制器。
    #[must_use]
    pub const fn new(window: Duration, max_requests: usize, max_bytes: u64) -> Self {
        Self {
            window,
            max_requests,
            max_bytes,
            history: VecDeque::new(),
        }
    }

    fn prune(&mut self, now: Instant) {
        while let Some(&(ts, _)) = self.history.front() {
            if now.saturating_duration_since(ts) >= self.window {
                self.history.pop_front();
            } else {
                break;
            }
        }
    }

    /// 驗證並記帳一次 HTTP 請求（檢查次數上限與預估流量上限）。
    ///
    /// # Errors
    /// 超過視窗內最大請求數或最大傳輸位元組時回傳配額錯誤。
    pub fn check_and_record(&mut self, now: Instant, bytes: u64) -> Result<(), String> {
        self.prune(now);
        if self.history.len() >= self.max_requests {
            return Err(format!(
                "HTTP request rate limit exceeded ({} requests per {}s)",
                self.max_requests,
                self.window.as_secs()
            ));
        }
        let used_bytes: u64 = self.history.iter().map(|&(_, b)| b).sum();
        if used_bytes.saturating_add(bytes) > self.max_bytes {
            return Err(format!(
                "HTTP bandwidth quota exceeded ({} > {} bytes per {}s)",
                used_bytes.saturating_add(bytes),
                self.max_bytes,
                self.window.as_secs()
            ));
        }
        self.history.push_back((now, bytes));
        Ok(())
    }

    /// 目前視窗內已消耗之請求數與位元組數。
    #[must_use]
    pub fn usage_snapshot(&mut self, now: Instant) -> (usize, u64) {
        self.prune(now);
        let bytes = self.history.iter().map(|&(_, b)| b).sum();
        (self.history.len(), bytes)
    }
}

/// 檢查目標主機名稱是否屬於本機回環、內網、私有網段或雲端中繼資料位址（防範 SSRF；
/// 直接委派予 [`deskkit_common::net_guard::is_blocked_host_literal`] 統一規則）。
#[must_use]
pub(crate) fn is_blocked_ssrf_host(host: &str) -> bool {
    deskkit_common::net_guard::is_blocked_host_literal(host)
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        env::temp_dir().join(format!("deskkit_isolation_{tag}_{nanos}"))
    }

    #[test]
    fn persists_kv_atomically_and_enforces_quota() {
        let root = temp_root("kv");
        let mut storage = WidgetStorageIsolation::with_data_root(
            &root,
            "com.example.weather",
            FilesystemPermission::None,
            32,
            1024,
        )
        .expect("init storage");

        storage
            .kv_set("city".to_string(), "Taipei".to_string())
            .expect("within quota");
        assert_eq!(storage.kv_get("city").as_deref(), Some("Taipei"));

        // 超出 32 bytes 配額應拒絕
        let err = storage.kv_set("big".to_string(), "x".repeat(40));
        assert!(err.is_err());
        assert!(storage.flush_now());

        // 重新載入應自動還原持久化 KV
        let reloaded = WidgetStorageIsolation::with_data_root(
            &root,
            "com.example.weather",
            FilesystemPermission::None,
            32,
            1024,
        )
        .expect("reload storage");
        assert_eq!(reloaded.kv_get("city").as_deref(), Some("Taipei"));

        let _ = fs::remove_dir_all(&root);
    }

    fn kv_on_disk(root: &Path, id: &str) -> Option<BTreeMap<String, String>> {
        let raw = fs::read_to_string(root.join(id).join("kv.json")).ok()?;
        serde_json::from_str(&raw).ok()
    }

    #[test]
    fn many_kv_sets_in_one_callback_write_the_file_at_most_once() {
        let root = temp_root("kvbatch");
        let id = "com.example.chatty";
        let mut storage = WidgetStorageIsolation::with_data_root(
            &root,
            id,
            FilesystemPermission::None,
            64 * 1024,
            1024,
        )
        .expect("init storage");
        let t0 = Instant::now();
        for i in 0..1000 {
            storage
                .kv_set("counter".to_string(), i.to_string())
                .expect("within quota");
        }
        // 回呼進行中沒有任何寫入
        assert_eq!(storage.disk_writes(), 0);
        assert!(kv_on_disk(&root, id).is_none());
        // 回呼結束：寫一次
        assert!(storage.flush_if_due(t0));
        assert_eq!(storage.disk_writes(), 1);
        assert_eq!(
            kv_on_disk(&root, id).and_then(|kv| kv.get("counter").cloned()),
            Some("999".to_string())
        );
        // 下一次回呼在最小間隔內：只標記 dirty，不寫
        storage.kv_set("counter".into(), "a".into()).expect("set");
        assert!(!storage.flush_if_due(t0 + Duration::from_millis(500)));
        assert!(storage.is_dirty());
        assert_eq!(storage.disk_writes(), 1);
        // 間隔到期後寫入
        assert!(storage.flush_if_due(t0 + KV_MIN_FLUSH_INTERVAL));
        assert_eq!(storage.disk_writes(), 2);
        // 沒有變更時不寫
        assert!(!storage.flush_if_due(t0 + KV_MIN_FLUSH_INTERVAL * 3));
        assert_eq!(storage.disk_writes(), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pending_kv_changes_are_flushed_on_demand_and_on_drop() {
        let root = temp_root("kvflush");
        let id = "com.example.notes";
        let open = || {
            WidgetStorageIsolation::with_data_root(
                &root,
                id,
                FilesystemPermission::None,
                1024,
                1024,
            )
            .expect("init storage")
        };
        let mut storage = open();
        storage.kv_set("a".into(), "1".into()).expect("set");
        assert!(storage.flush_if_due(Instant::now()));
        // 最小間隔內的變更：暫停／結束前的立即寫入不受間隔限制
        storage.kv_set("a".into(), "2".into()).expect("set");
        assert!(!storage.flush_if_due(Instant::now()));
        assert!(storage.flush_now());
        assert_eq!(open().kv_get("a").as_deref(), Some("2"));
        // 未寫入就被丟棄（重建、移除、結束）：Drop 時寫入
        storage.kv_set("a".into(), "3".into()).expect("set");
        drop(storage);
        assert_eq!(open().kv_get("a").as_deref(), Some("3"));
        // 純記憶體儲存不寫任何檔案
        let mut memory = WidgetStorageIsolation::in_memory(id, FilesystemPermission::None, 1024);
        memory.kv_set("a".into(), "1".into()).expect("set");
        assert!(!memory.is_dirty());
        assert!(!memory.flush_now());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_kv_json_is_restored_from_backup_and_kept_aside() {
        let root = temp_root("kvbak");
        let id = "com.example.timer";
        let open = || {
            WidgetStorageIsolation::with_data_root(
                &root,
                id,
                FilesystemPermission::None,
                1024,
                1024,
            )
            .expect("init storage")
        };
        let mut storage = open();
        assert_eq!(storage.load_outcome(), KvLoadOutcome::Fresh);
        storage.kv_set("a".into(), "1".into()).expect("set");
        assert!(storage.flush_now());
        // 第一次寫入時還沒有主檔可備份
        let dir = root.join(id);
        assert!(!dir.join("kv.json.bak").exists());
        storage.kv_set("a".into(), "2".into()).expect("set");
        assert!(storage.flush_now());
        drop(storage);
        // 第二次寫入前的主檔（a=1）成為備份，主檔是 a=2
        assert_eq!(
            kv_on_disk(&root, id).and_then(|kv| kv.get("a").cloned()),
            Some("2".to_string())
        );
        let bak: BTreeMap<String, String> = serde_json::from_str(
            &fs::read_to_string(dir.join("kv.json.bak")).expect("backup exists"),
        )
        .expect("backup parses");
        assert_eq!(bak.get("a").map(String::as_str), Some("1"));
        assert!(!dir.join("kv.json.tmp").exists());

        // 主檔損毀（例如寫到一半斷電）：由備份還原，損毀檔另存而不覆蓋
        fs::write(dir.join("kv.json"), b"{\"a\": \"2\"").expect("corrupt");
        let mut restored = open();
        assert_eq!(restored.load_outcome(), KvLoadOutcome::RestoredFromBackup);
        assert_eq!(restored.kv_get("a").as_deref(), Some("1"));
        let aside: Vec<_> = fs::read_dir(&dir)
            .expect("list")
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("kv.json.corrupt-")
            })
            .collect();
        assert_eq!(aside.len(), 1);
        assert_eq!(
            fs::read(aside[0].path()).expect("read aside"),
            b"{\"a\": \"2\""
        );
        // 還原的內容會寫回主檔
        assert!(restored.is_dirty());
        assert!(restored.flush_now());
        assert_eq!(
            kv_on_disk(&root, id).and_then(|kv| kv.get("a").cloned()),
            Some("1".to_string())
        );
        drop(restored);

        // 主檔與備份都壞：從空白開始，但兩個損毀內容都不被覆蓋
        fs::write(dir.join("kv.json"), b"not json").expect("corrupt");
        fs::write(dir.join("kv.json.bak"), b"also not json").expect("corrupt bak");
        let reset = open();
        assert_eq!(reset.load_outcome(), KvLoadOutcome::ResetAfterCorruption);
        assert_eq!(reset.kv_get("a"), None);
        assert!(!reset.is_dirty());
        assert_eq!(
            fs::read(dir.join("kv.json.bak")).expect("bak kept"),
            b"also not json"
        );
        drop(reset);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn blocks_path_traversal_and_enforces_isolated_directory_quota() {
        let root = temp_root("dir");
        let denied = WidgetStorageIsolation::with_data_root(
            &root,
            "com.example.readonly",
            FilesystemPermission::None,
            1024,
            128,
        )
        .expect("init none");
        assert!(denied.resolve_isolated_file("cache.txt").is_err());

        let allowed = WidgetStorageIsolation::with_data_root(
            &root,
            "com.example.notes",
            FilesystemPermission::IsolatedData,
            1024,
            64,
        )
        .expect("init isolated");

        assert!(allowed.resolve_isolated_file("../escape.txt").is_err());
        assert!(
            allowed
                .resolve_isolated_file("C:\\Windows\\win.ini")
                .is_err()
        );

        allowed
            .write_isolated_file("sub/note.txt", b"hello world")
            .expect("write inside quota");
        assert_eq!(allowed.isolated_dir_bytes_used(), 11);
        // 覆寫既有檔案：直接 rename 取代，不留下 .tmp
        let target = allowed
            .write_isolated_file("sub/note.txt", b"bye")
            .expect("overwrite");
        assert_eq!(fs::read(&target).expect("read back"), b"bye");
        assert!(!temp_sibling_path(&target).exists());
        assert_eq!(allowed.isolated_dir_bytes_used(), 3);

        // 超出 64 bytes 目錄配額應拒絕
        let over = allowed.write_isolated_file("sub/big.bin", &[0u8; 80]);
        assert!(over.is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn enforces_http_sliding_window_rate_and_byte_quotas() {
        let mut quota = HttpTrafficQuota::new(Duration::from_secs(60), 2, 100);
        let t0 = Instant::now();
        assert!(quota.check_and_record(t0, 40).is_ok());
        assert!(
            quota
                .check_and_record(t0 + Duration::from_secs(1), 40)
                .is_ok()
        );
        // 第 3 次請求超次數上限
        assert!(
            quota
                .check_and_record(t0 + Duration::from_secs(2), 10)
                .is_err()
        );
        // 視窗滑過 61 秒後自動恢復額度
        assert!(
            quota
                .check_and_record(t0 + Duration::from_secs(61), 90)
                .is_ok()
        );
        // 再加 20 bytes 超過 100 bytes 上限
        assert!(
            quota
                .check_and_record(t0 + Duration::from_secs(62), 20)
                .is_err()
        );

        assert!(is_blocked_ssrf_host("127.0.0.1"));
        assert!(is_blocked_ssrf_host("169.254.169.254"));
        assert!(is_blocked_ssrf_host("localhost"));
        assert!(!is_blocked_ssrf_host("api.open-meteo.com"));
    }
}
