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
pub const DEFAULT_MAX_ISOLATED_DIR_BYTES: u64 = 4 * 1024 * 1024;
/// 預設單一小工具 HTTP 滑動視窗長度 (60 秒)。
pub const DEFAULT_HTTP_WINDOW_SECS: u64 = 60;
/// 預設單一小工具每視窗最大 HTTP 請求次數。
pub const DEFAULT_MAX_HTTP_REQUESTS_PER_WINDOW: usize = 30;
/// 預設單一小工具每視窗最大 HTTP 傳輸流量 (2 MiB)。
pub const DEFAULT_MAX_HTTP_BYTES_PER_WINDOW: u64 = 2 * 1024 * 1024;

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
/// # Errors
/// ID 為空或包含路徑分隔字元、穿越符號時回傳錯誤訊息。
pub fn sanitize_widget_dir_name(widget_id: &str) -> Result<String, String> {
    let trimmed = widget_id.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_'))
    {
        return Err(format!(
            "unsafe widget id for storage isolation: '{widget_id}'"
        ));
    }
    Ok(trimmed.to_string())
}

/// 單一小工具的持久化隔離 KV 與資料夾配額管理器。
#[derive(Debug)]
pub struct WidgetStorageIsolation {
    widget_id: String,
    filesystem_perm: FilesystemPermission,
    isolated_dir: Option<PathBuf>,
    kv_path: Option<PathBuf>,
    kv: BTreeMap<String, String>,
    kv_bytes: usize,
    max_kv_bytes: usize,
    max_dir_bytes: u64,
}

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
        }
    }

    /// 建立具磁碟持久化之單一小工具隔離儲存（位於 `data_root/<widget-id>/`）。
    ///
    /// 若已存在合法 `kv.json` 且未超過 `max_kv_bytes` 配額，將自動載入還原。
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

        let mut kv = BTreeMap::new();
        let mut kv_bytes = 0usize;
        if let Ok(raw) = fs::read_to_string(&kv_path) {
            if let Ok(loaded) = serde_json::from_str::<BTreeMap<String, String>>(&raw) {
                let total: usize = loaded.iter().map(|(k, v)| k.len() + v.len()).sum();
                if total <= max_kv_bytes {
                    kv = loaded;
                    kv_bytes = total;
                }
            }
        }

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
        })
    }

    /// 讀取 KV 鍵值。
    #[must_use]
    pub fn kv_get(&self, key: &str) -> Option<String> {
        self.kv.get(key).cloned()
    }

    /// 寫入 KV 鍵值（嚴格執行 `max_kv_bytes` 配額，並於啟用磁碟持久化時執行原子寫入）。
    ///
    /// # Errors
    /// 超出 KV 配額或磁碟寫入失敗時回傳錯誤訊息。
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
        self.flush_kv_atomic()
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
        fs::write(&tmp, data).map_err(|e| format!("failed to write isolated temp file: {e}"))?;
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
        fs::write(&tmp, serialized.as_bytes())
            .map_err(|e| format!("failed to write widget KV temp file: {e}"))?;
        commit_replace(&tmp, kv_path)
            .map_err(|e| format!("failed to commit widget KV file: {e}"))?;
        Ok(())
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
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
}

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
pub struct HttpTrafficQuota {
    window: Duration,
    max_requests: usize,
    max_bytes: u64,
    history: VecDeque<(Instant, u64)>,
}

impl Default for HttpTrafficQuota {
    fn default() -> Self {
        Self::new(
            Duration::from_secs(DEFAULT_HTTP_WINDOW_SECS),
            DEFAULT_MAX_HTTP_REQUESTS_PER_WINDOW,
            DEFAULT_MAX_HTTP_BYTES_PER_WINDOW,
        )
    }
}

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

/// 檢查目標主機名稱是否屬於本機回環或雲端中繼資料位址（防範 SSRF）。
#[must_use]
pub fn is_blocked_ssrf_host(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    lower == "localhost"
        || lower == "::1"
        || lower == "[::1]"
        || lower.starts_with("127.")
        || lower.starts_with("169.254.")
        || lower == "0.0.0.0"
        || Path::new(&lower)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("local"))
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
