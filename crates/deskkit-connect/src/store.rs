//! 社群小工具倉庫的連線：取得清單、預覽圖與套件（規格見 `docs/WIDGET_STORE_DESIGN.md` 3.2、3.6、3.10、3.11）。
//!
//! - 這裡的函式**只在被呼叫時**連線；「使用者同意之前不發任何請求」由呼叫端（`store_host`）把關，沒有設定
//!   倉庫時（目前）連 [`StoreConfig`] 都沒有，無從呼叫。
//! - 每一跳主機都必須是 `github.com` 或 `*.githubusercontent.com`；網址全部由倉庫名稱、ID 與版本決定。
//! - 請求只有網址與通用的 User-Agent（清單另外帶 `If-None-Match`）：沒有 Cookie、帳號或識別碼。
//! - 所有下載先比對大小與 SHA-256 才會交給任何解析器；清單每次從快取讀出都重新驗簽。
//!
//! 全部是阻塞函式，只能在背景執行緒呼叫。網路來源以 [`StoreSource`] 注入。

#![forbid(unsafe_code)]

mod cache;
mod previews;

use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use deskkit_common::semver::Version;
use deskkit_common::store_index::{
    IndexError, MAX_INDEX_BYTES, SIGNATURE_BYTES, StoreConfig, StoreFile, StoreWidget, open_index,
};

use crate::http;
use crate::updates::{DownloadProgress, FetchError, ProgressWriter, classify_transport};

pub use cache::{StoreCache, StoreSnapshot};
pub use previews::{PreviewPack, load_previews};

/// 每一跳（含轉址目標）允許連線的主機。
#[must_use]
pub fn is_allowed_store_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "github.com" || host.ends_with(".githubusercontent.com")
}

/// 一次請求的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreReply {
    /// 內容與 `If-None-Match` 相同
    NotModified,
    /// 內容已寫出
    Body {
        /// 下次詢問用的 `ETag`
        etag: Option<String>,
    },
}

/// 可注入的網路來源：正式版為 [`GitHubStoreSource`]，測試以假的取代。
pub trait StoreSource: Send + Sync {
    /// 把 `url` 的內容寫到 `out`，最多 `max_bytes`；`etag` 有值時內容沒變就不下載。
    ///
    /// # Errors
    /// 連線、伺服器錯誤、主機不允許、超過上限、寫入失敗或取消時回傳 [`FetchError`]。
    fn get(
        &self,
        url: &str,
        etag: Option<&str>,
        max_bytes: u64,
        out: &mut dyn Write,
        cancel: &AtomicBool,
    ) -> Result<StoreReply, FetchError>;
}

/// 連到 GitHub 的正式來源。
#[derive(Debug, Clone, Copy, Default)]
pub struct GitHubStoreSource;

impl StoreSource for GitHubStoreSource {
    fn get(
        &self,
        url: &str,
        etag: Option<&str>,
        max_bytes: u64,
        out: &mut dyn Write,
        cancel: &AtomicBool,
    ) -> Result<StoreReply, FetchError> {
        let mut headers = Vec::new();
        if let Some(etag) = etag {
            headers.push(("If-None-Match", etag));
        }
        let reply = http::download_https_to_writer(
            url,
            &headers,
            usize::try_from(max_bytes).unwrap_or(usize::MAX),
            &is_allowed_store_host,
            out,
            Some(cancel),
        )
        .map_err(classify_transport)?;
        match reply.status {
            304 if etag.is_some() => Ok(StoreReply::NotModified),
            200 => Ok(StoreReply::Body { etag: reply.etag }),
            status => Err(FetchError::Status(status)),
        }
    }
}

/// 更新清單的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshOutcome {
    /// 清單是最新的（剛下載，或伺服器回報沒有改變）
    Current,
    /// 連不上
    Offline,
    /// 伺服器回應錯誤
    Server(u32),
    /// 這份索引或它的小工具清單沒有通過檢查，沿用原本的清單
    Refused(IndexError),
    /// 其他失敗
    Failed,
}

fn refresh_failure(err: FetchError) -> RefreshOutcome {
    match err {
        FetchError::Offline(detail) => {
            tracing::info!(%detail, "社群清單：無法連線");
            RefreshOutcome::Offline
        }
        FetchError::Status(status) => RefreshOutcome::Server(status),
        FetchError::Other(detail) => {
            tracing::warn!(%detail, "社群清單：取得失敗");
            RefreshOutcome::Failed
        }
    }
}

/// 驗證清單時需要的宿主資訊。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostVersions {
    /// `DeskKit` 版本
    pub host: Version,
    /// WIT 介面版本
    pub wit: Version,
}

impl HostVersions {
    /// 目前執行的 `DeskKit`。
    #[must_use]
    pub fn current() -> Self {
        Self {
            host: deskkit_common::host_version(),
            wit: deskkit_common::host_wit_version(),
        }
    }
}

/// 向倉庫取得最新的清單，驗證後寫入快取。撤銷不論小工具清單是否被接受都會套用；回傳更新後的快取內容。
#[must_use]
pub fn refresh(
    source: &dyn StoreSource,
    config: &StoreConfig,
    cache: &StoreCache,
    versions: &HostVersions,
    now_unix: u64,
    cancel: &AtomicBool,
) -> (RefreshOutcome, StoreSnapshot) {
    let mut known = cache.load(config, versions);
    let outcome = refresh_into(
        source, config, cache, versions, now_unix, cancel, &mut known,
    );
    if let RefreshOutcome::Refused(err) = &outcome {
        tracing::warn!(error = %err, "社群清單沒有通過檢查");
    }
    (outcome, known)
}

fn refresh_into(
    source: &dyn StoreSource,
    config: &StoreConfig,
    cache: &StoreCache,
    versions: &HostVersions,
    now_unix: u64,
    cancel: &AtomicBool,
    known: &mut StoreSnapshot,
) -> RefreshOutcome {
    let mut bytes = Vec::new();
    // 快取的清單還能用時才問「有沒有改變」
    let etag = known.index.is_some().then(|| known.etag()).flatten();
    let reply = source.get(
        &config.index_url(),
        etag,
        MAX_INDEX_BYTES as u64,
        &mut bytes,
        cancel,
    );
    let etag = match reply {
        Err(err) => return refresh_failure(err),
        Ok(StoreReply::NotModified) => {
            known.mark_checked(now_unix);
            cache.save_state(known);
            return RefreshOutcome::Current;
        }
        Ok(StoreReply::Body { etag }) => etag,
    };
    let mut signature = Vec::new();
    if let Err(err) = source.get(
        &config.signature_url(),
        None,
        SIGNATURE_BYTES as u64,
        &mut signature,
        cancel,
    ) {
        return refresh_failure(err);
    }
    let opened = match open_index(
        config,
        &bytes,
        &signature,
        known.highest_sequence(),
        &versions.host,
        &versions.wit,
    ) {
        Ok(opened) => opened,
        Err(err) => return RefreshOutcome::Refused(err),
    };
    known.note_index(opened.sequence, opened.revocations);
    let outcome = match opened.listing {
        Ok(index) => {
            // 先寫清單再寫狀態：中斷時狀態較舊，下一次會重新下載
            if cache.save_index(&bytes, &signature) {
                known.accept(index, etag, now_unix);
                RefreshOutcome::Current
            } else {
                RefreshOutcome::Failed
            }
        }
        Err(err) => RefreshOutcome::Refused(err),
    };
    cache.save_state(known);
    outcome
}

/// 下載失敗的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadProblem {
    /// 連不上或途中斷線
    Offline,
    /// 使用者取消
    Canceled,
    /// 大小或 SHA-256 與清單不同
    Mismatch,
    /// 伺服器回應錯誤
    Server(u32),
    /// 無法寫入磁碟
    Disk,
    /// 內容雖然相符，但不是可以使用的檔案
    Unusable,
}

fn download_failure(err: FetchError) -> DownloadProblem {
    match err {
        FetchError::Offline(detail) => {
            tracing::info!(%detail, "社群下載：無法連線");
            DownloadProblem::Offline
        }
        FetchError::Status(status) => DownloadProblem::Server(status),
        // 超過清單寫的大小也在這裡：內容一定不是清單上的那一份
        FetchError::Other(detail) => {
            tracing::warn!(%detail, "社群下載：被拒絕");
            DownloadProblem::Mismatch
        }
    }
}

fn unique_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "{}-{nanos:x}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// 下載一個釘住雜湊的檔案到新建立的 `path`；大小與 SHA-256 都相符才算成功，其他情況都刪除檔案。
fn download_pinned(
    source: &dyn StoreSource,
    file: &StoreFile,
    path: &Path,
    progress: &DownloadProgress,
) -> Result<(), DownloadProblem> {
    let result = write_pinned(source, file, path, progress);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

fn write_pinned(
    source: &dyn StoreSource,
    file: &StoreFile,
    path: &Path,
    progress: &DownloadProgress,
) -> Result<(), DownloadProblem> {
    let disk = |err: std::io::Error| {
        tracing::warn!(error = %err, "社群下載：無法寫入");
        DownloadProblem::Disk
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(disk)?;
    }
    let target = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(disk)?;
    progress.start(file.size);
    let mut writer = ProgressWriter::new(BufWriter::new(target), progress);
    let reply = source.get(
        &file.url,
        None,
        file.size,
        &mut writer,
        progress.cancel_flag(),
    );
    if progress.is_canceled() {
        return Err(DownloadProblem::Canceled);
    }
    reply.map_err(download_failure)?;
    let (inner, digest) = writer.finish();
    let target = inner.into_inner().map_err(|err| disk(err.into_error()))?;
    target.sync_all().map_err(disk)?;
    let written = target.metadata().map_err(disk)?.len();
    if written != file.size || digest != file.sha256 {
        tracing::warn!(url = %file.url, written, %digest, "社群下載：內容與清單不符");
        return Err(DownloadProblem::Mismatch);
    }
    Ok(())
}

/// 下載小工具的 `.dkwidget` 到 `staging_dir`；內容與清單完全相符才回傳路徑。呼叫端用完要刪除。
///
/// # Errors
/// 任何失敗都不留下檔案，並回傳 [`DownloadProblem`]。
pub fn download_package(
    source: &dyn StoreSource,
    widget: &StoreWidget,
    staging_dir: &Path,
    progress: &DownloadProgress,
) -> Result<PathBuf, DownloadProblem> {
    let path = staging_dir.join(format!("store-{}.dkwidget", unique_name()));
    download_pinned(source, &widget.latest.package, &path, progress)?;
    Ok(path)
}

#[cfg(test)]
mod tests;
