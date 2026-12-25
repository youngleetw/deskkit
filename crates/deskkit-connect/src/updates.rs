//! 應用程式內更新（`FP-24`）：查詢 GitHub Releases、比對版本、下載校驗並解到暫存區。
//!
//! 威脅模型見 `docs/THREAT_MODEL_UPDATE.md` 第 2 節。重點：
//! - 只用 HTTPS，每一跳主機都必須是 `api.github.com`、`github.com` 或 `*.githubusercontent.com`；
//! - 資產網址**釘選**在 [`UPDATE_REPO`] 的 `releases/download/v<版本>/<檔名>`；
//! - `.sha256` 與 zip 同源，只防傳輸損毀，**不是來源驗證**（執行檔尚未簽章）；
//! - 只接受嚴格較新的正式版（拒絕降版與預發行），解壓縮沿用 [`deskkit_common::archive`] 的強化實作。
//!
//! 網路來源以 [`ReleaseSource`] 注入：正式版用 [`GitHubReleaseSource`]，測試用假端點，從不連網。

#![forbid(unsafe_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use deskkit_common::archive::{ArchiveLimits, extract_to_new_dir};
use deskkit_common::semver::Version;
use deskkit_common::trust::sha256_hex;
use deskkit_common::ui_copy;
use sha2::{Digest, Sha256};

use crate::http;

/// 釘選的 GitHub 儲存庫（`owner/name`）。
pub const UPDATE_REPO: &str = "youngleetw/deskkit";
/// 最新正式版的 API 網址（GitHub 的 `releases/latest` 不含預發行與草稿）。
pub const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/youngleetw/deskkit/releases/latest";
/// 版本資訊 JSON 的大小上限。
pub const MAX_RELEASE_JSON_BYTES: usize = 1024 * 1024;
/// `.sha256` 檔的大小上限。
pub const MAX_CHECKSUM_BYTES: usize = 4 * 1024;
/// 發行安裝包 zip 的大小上限（與解壓縮上限一致）。
pub const MAX_BUNDLE_BYTES: u64 = ArchiveLimits::RELEASE_BUNDLE.max_archive_bytes;
/// 版本說明摘要的字數上限。
pub const NOTES_SUMMARY_CHARS: usize = 120;
/// 安裝包內的主程式檔名。
pub const APP_EXE_NAME: &str = "deskkit-app.exe";
/// 安裝包內記錄版本號的檔案（`package-release.ps1` 產生）。
pub const VERSION_FILE_NAME: &str = "VERSION";

/// 每一跳（含轉址目標）允許連線的主機：GitHub API、Release 下載點與其 CDN。
#[must_use]
pub fn is_allowed_update_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "api.github.com" || host == "github.com" || host.ends_with(".githubusercontent.com")
}

/// 發行安裝包的檔名（`DeskKit-<版本>-windows-x64.zip`，與 `release.yml` 一致）。
#[must_use]
pub fn bundle_name(version: &Version) -> String {
    format!("DeskKit-{version}-windows-x64.zip")
}

/// 釘選的資產網址前綴（`https://github.com/<repo>/releases/download/<tag>/`）。
#[must_use]
pub fn pinned_asset_prefix(tag: &str) -> String {
    format!("https://github.com/{UPDATE_REPO}/releases/download/{tag}/")
}

/// 釘選的發行頁網址前綴（「版本說明」只開啟這個前綴下的網址）。
#[must_use]
pub fn release_page_prefix() -> String {
    format!("https://github.com/{UPDATE_REPO}/releases/")
}

/// 回報問題的網址（釘選儲存庫的新問題頁）。
#[must_use]
pub fn new_issue_url() -> String {
    format!("https://github.com/{UPDATE_REPO}/issues/new")
}

/// 一個可安裝的正式版。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// 版本
    pub version: Version,
    /// 標籤（`v<版本>`）
    pub tag: String,
    /// 版本說明摘要（單行，最多 [`NOTES_SUMMARY_CHARS`] 字）
    pub notes_summary: String,
    /// 安裝包 zip 網址（已確認釘選）
    pub bundle_url: String,
    /// 安裝包檔名
    pub bundle_name: String,
    /// API 宣告的安裝包大小
    pub bundle_size: u64,
    /// `.sha256` 網址（已確認釘選）
    pub checksum_url: String,
    /// 發行頁（版本說明）網址；不在 [`release_page_prefix`] 之下時為 `None`
    pub notes_url: Option<String>,
}

/// 候選版本是否應提供給使用者：必須是正式版（無預發行後綴）且**嚴格大於**目前版本。
#[must_use]
pub fn is_newer(candidate: &Version, current: &Version) -> bool {
    // 建置中繼資料（`+build`）不影響 SemVer 優先順序，帶它的版本一律不提供（發行檔不會有）
    candidate.pre.is_empty()
        && candidate.build.is_empty()
        && candidate.cmp_precedence(current) == std::cmp::Ordering::Greater
}

/// 把 Markdown 版本說明壓成一行摘要：取前幾個有內容的項目，去掉標題與清單符號。
#[must_use]
pub fn summarize_notes(body: &str, max_chars: usize) -> String {
    let mut parts: Vec<String> = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("```") {
            continue;
        }
        let text = trimmed
            .trim_start_matches(['-', '*', '+', '>', ' '])
            .replace("**", "")
            .replace('`', "");
        let text = text.trim();
        if !text.is_empty() {
            parts.push(text.to_string());
        }
        if parts.len() >= 3 {
            break;
        }
    }
    let joined = parts.join("；");
    if joined.chars().count() <= max_chars {
        return joined;
    }
    let mut cut: String = joined.chars().take(max_chars.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

fn find_asset<'a>(assets: &'a [serde_json::Value], name: &str) -> Option<&'a serde_json::Value> {
    assets
        .iter()
        .find(|a| a.get("name").and_then(serde_json::Value::as_str) == Some(name))
}

/// 資產的下載網址，必須完全等於釘選的網址。
fn pinned_url(asset: &serde_json::Value, tag: &str, name: &str) -> Result<String, String> {
    let url = asset
        .get("browser_download_url")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("asset {name} has no download URL"))?;
    let expected = format!("{}{name}", pinned_asset_prefix(tag));
    if url == expected {
        Ok(url.to_string())
    } else {
        Err(format!("asset {name} is not served from {UPDATE_REPO}"))
    }
}

/// 解析 `releases/latest` 的回應。拒絕草稿、預發行、版本格式錯誤與未釘選的資產網址。
///
/// # Errors
/// 回應不是預期的格式時回傳英文說明（寫入日誌）。
pub fn parse_release(json: &str) -> Result<ReleaseInfo, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let flag = |key: &str| value.get(key).and_then(serde_json::Value::as_bool) == Some(true);
    if flag("draft") || flag("prerelease") {
        return Err("not a stable release".to_string());
    }
    let tag = value
        .get("tag_name")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing tag_name")?;
    let version_text = tag.strip_prefix('v').ok_or("tag must start with v")?;
    let version = Version::parse(version_text).map_err(|e| format!("bad version: {e}"))?;
    if !version.pre.is_empty() || !version.build.is_empty() {
        return Err("pre-release or build-metadata tag".to_string());
    }
    let assets = value
        .get("assets")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing assets")?;
    let name = bundle_name(&version);
    let checksum_name = format!("{name}.sha256");
    let bundle = find_asset(assets, &name).ok_or_else(|| format!("missing asset {name}"))?;
    let checksum =
        find_asset(assets, &checksum_name).ok_or_else(|| format!("missing {checksum_name}"))?;
    let bundle_size = bundle
        .get("size")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing asset size")?;
    let notes = value
        .get("body")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let notes_url = value
        .get("html_url")
        .and_then(serde_json::Value::as_str)
        .filter(|url| is_release_page_url(url))
        .map(str::to_string);
    Ok(ReleaseInfo {
        notes_url,
        bundle_url: pinned_url(bundle, tag, &name)?,
        checksum_url: pinned_url(checksum, tag, &checksum_name)?,
        version,
        tag: tag.to_string(),
        notes_summary: summarize_notes(notes, NOTES_SUMMARY_CHARS),
        bundle_name: name,
        bundle_size,
    })
}

/// 網址是否為釘選儲存庫的發行頁（只允許 `https://github.com/<repo>/releases/…`，不含查詢與片段之外的怪字元）。
#[must_use]
pub fn is_release_page_url(url: &str) -> bool {
    let prefix = release_page_prefix();
    url.len() <= 300
        && url.starts_with(&prefix)
        && url[prefix.len()..]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_'))
        && !url.contains("..")
}

/// 解析 `.sha256` 檔（`<64 位十六進位>  <檔名>`）；有檔名時必須與安裝包檔名相同。
///
/// # Errors
/// 格式不符或檔名不同時回傳英文說明。
pub fn parse_checksum_file(text: &str, expected_name: &str) -> Result<String, String> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .ok_or("empty checksum file")?;
    let mut tokens = line.split_whitespace();
    let digest = tokens.next().ok_or("empty checksum line")?;
    if digest.len() != 64 || !digest.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("checksum is not a SHA-256 hex digest".to_string());
    }
    if let Some(name) = tokens.next() {
        if name.trim_start_matches('*') != expected_name {
            return Err(format!("checksum is for {name}, not {expected_name}"));
        }
    }
    Ok(digest.to_ascii_lowercase())
}

/// SHA-256 不符：預期值與實際值（皆為小寫十六進位）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashMismatch {
    /// `.sha256` 檔記載的值
    pub expected: String,
    /// 下載內容的實際值
    pub actual: String,
}

/// 校驗 `bytes` 的 SHA-256。
///
/// # Errors
/// 不符時回傳 [`HashMismatch`]。
pub fn verify_sha256(bytes: &[u8], expected_hex: &str) -> Result<(), HashMismatch> {
    let actual = sha256_hex(bytes);
    if actual.eq_ignore_ascii_case(expected_hex) {
        Ok(())
    } else {
        Err(HashMismatch {
            expected: expected_hex.to_ascii_lowercase(),
            actual,
        })
    }
}

/// 下載進度與取消（背景執行緒寫入，UI 執行緒讀取）。
#[derive(Debug, Default)]
pub struct DownloadProgress {
    done: AtomicU64,
    total: AtomicU64,
    cancel: AtomicBool,
}

impl DownloadProgress {
    /// 開始新的下載：設定總量並把已下載歸零。
    pub(crate) fn start(&self, total: u64) {
        self.total.store(total, Ordering::Relaxed);
        self.done.store(0, Ordering::Relaxed);
    }

    /// 取消旗標（交給網路層逐段檢查）。
    pub(crate) const fn cancel_flag(&self) -> &AtomicBool {
        &self.cancel
    }

    /// 已下載與總位元組數。
    #[must_use]
    pub fn snapshot(&self) -> (u64, u64) {
        (
            self.done.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
    }

    /// 要求取消（下一次寫入時中止，部分下載的檔案隨工作資料夾刪除）。
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// 是否已要求取消。
    #[must_use]
    pub fn is_canceled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// 寫入時累計進度、計算 SHA-256，並在取消時中止。
pub(crate) struct ProgressWriter<'a, W: Write> {
    inner: W,
    progress: &'a DownloadProgress,
    hasher: Sha256,
}

impl<'a, W: Write> ProgressWriter<'a, W> {
    pub(crate) fn new(inner: W, progress: &'a DownloadProgress) -> Self {
        Self {
            inner,
            progress,
            hasher: Sha256::new(),
        }
    }

    /// 內層的寫入目標與目前內容的 SHA-256（小寫十六進位）。
    pub(crate) fn finish(self) -> (W, String) {
        (self.inner, lower_hex(&self.hasher.finalize()))
    }
}

impl<W: Write> Write for ProgressWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.progress.is_canceled() {
            // 不可用 `Interrupted`：`write_all` 會無限重試
            return Err(std::io::Error::other("download canceled"));
        }
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.progress.done.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// 網路來源的失敗分類。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// 連不上（離線、DNS 失敗、逾時、TLS 失敗）
    Offline(String),
    /// 伺服器回應非 2xx
    Status(u32),
    /// 其他（被拒絕的位址、超過上限、寫檔失敗）
    Other(String),
}

/// 可注入的發行來源：正式版為 [`GitHubReleaseSource`]，測試以假端點取代（不連網）。
pub trait ReleaseSource: Send + Sync {
    /// 取得最新正式版的 JSON。
    ///
    /// # Errors
    /// 連線或伺服器錯誤時回傳 [`FetchError`]。
    fn latest_release_json(&self) -> Result<String, FetchError>;
    /// 下載小檔（`.sha256`）。
    ///
    /// # Errors
    /// 連線、伺服器錯誤或超過 `max_bytes` 時回傳 [`FetchError`]。
    fn fetch_small(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, FetchError>;
    /// 串流下載到 `out`，回傳位元組數。讀取回應的每一輪都檢查 `cancel`。
    ///
    /// # Errors
    /// 連線、伺服器錯誤、超過 `max_bytes`、寫入失敗或取消時回傳 [`FetchError`]。
    fn download_to(
        &self,
        url: &str,
        max_bytes: u64,
        out: &mut dyn Write,
        cancel: &AtomicBool,
    ) -> Result<u64, FetchError>;
}

/// 連到 GitHub 的正式來源（`api_url` 預設 [`LATEST_RELEASE_URL`]）。
#[derive(Debug, Clone)]
pub struct GitHubReleaseSource {
    /// 版本資訊 API 網址
    pub api_url: String,
}

impl Default for GitHubReleaseSource {
    fn default() -> Self {
        Self {
            api_url: LATEST_RELEASE_URL.to_string(),
        }
    }
}

/// 把 `http` 模組的錯誤字串分類：被拒絕的位址或超過上限不是「離線」。
pub(crate) fn classify_transport(err: String) -> FetchError {
    if err.starts_with("已拒絕") || err.contains("超出安全上限") || err.contains("寫入下載檔")
    {
        FetchError::Other(err)
    } else {
        FetchError::Offline(err)
    }
}

const API_HEADERS: [(&str, &str); 2] = [
    ("Accept", "application/vnd.github+json"),
    ("X-GitHub-Api-Version", "2022-11-28"),
];
const DOWNLOAD_HEADERS: [(&str, &str); 1] = [("Accept", "application/octet-stream")];

/// HTTPS GET 到記憶體（每一跳主機都必須在更新允許清單內）。
fn get_allowlisted(url: &str, max: usize, headers: &[(&str, &str)]) -> Result<Vec<u8>, FetchError> {
    let mut body = Vec::new();
    let reply =
        http::download_https_to_writer(url, headers, max, &is_allowed_update_host, &mut body, None)
            .map_err(classify_transport)?;
    if (200..300).contains(&reply.status) {
        Ok(body)
    } else {
        Err(FetchError::Status(reply.status))
    }
}

impl ReleaseSource for GitHubReleaseSource {
    fn latest_release_json(&self) -> Result<String, FetchError> {
        let body = get_allowlisted(&self.api_url, MAX_RELEASE_JSON_BYTES, &API_HEADERS)?;
        String::from_utf8(body).map_err(|_| FetchError::Other("response is not UTF-8".to_string()))
    }

    fn fetch_small(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, FetchError> {
        get_allowlisted(url, max_bytes, &DOWNLOAD_HEADERS)
    }

    fn download_to(
        &self,
        url: &str,
        max_bytes: u64,
        out: &mut dyn Write,
        cancel: &AtomicBool,
    ) -> Result<u64, FetchError> {
        let max = usize::try_from(max_bytes).unwrap_or(usize::MAX);
        let reply = http::download_https_to_writer(
            url,
            &DOWNLOAD_HEADERS,
            max,
            &is_allowed_update_host,
            out,
            Some(cancel),
        )
        .map_err(classify_transport)?;
        if (200..300).contains(&reply.status) {
            Ok(reply.written)
        } else {
            Err(FetchError::Status(reply.status))
        }
    }
}

/// 檢查更新的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    /// 已是最新版本（`latest` 為伺服器上的最新正式版，可能比目前舊）
    UpToDate {
        /// 伺服器上的最新正式版
        latest: Version,
    },
    /// 有較新的正式版
    Available(ReleaseInfo),
    /// 連不上更新伺服器
    Offline(String),
    /// 伺服器錯誤或回應格式不符（給使用者的中文說明）
    Failed(String),
}

fn status_message(status: u32) -> String {
    match status {
        404 => ui_copy::UPDATE_ERROR_NO_RELEASE.to_string(),
        403 | 429 => ui_copy::UPDATE_ERROR_RATE_LIMITED.to_string(),
        _ => ui_copy::UPDATE_ERROR_SERVER.replace("{status}", &status.to_string()),
    }
}

/// 查詢最新正式版並與 `current` 比對（在背景執行緒呼叫）。
#[must_use]
pub fn check_for_update(source: &dyn ReleaseSource, current: &Version) -> CheckOutcome {
    let json = match source.latest_release_json() {
        Ok(json) => json,
        Err(FetchError::Offline(detail)) => return CheckOutcome::Offline(detail),
        Err(FetchError::Status(status)) => return CheckOutcome::Failed(status_message(status)),
        Err(FetchError::Other(detail)) => {
            tracing::warn!(%detail, "檢查更新失敗");
            return CheckOutcome::Failed(ui_copy::UPDATE_ERROR_BAD_INFO.to_string());
        }
    };
    match parse_release(&json) {
        Ok(info) if is_newer(&info.version, current) => CheckOutcome::Available(info),
        Ok(info) => {
            if info.version < *current {
                tracing::info!(latest = %info.version, %current, "伺服器上的最新版較舊，不提供降版");
            }
            CheckOutcome::UpToDate {
                latest: info.version,
            }
        }
        Err(detail) => {
            tracing::warn!(%detail, "版本資訊格式不符");
            CheckOutcome::Failed(ui_copy::UPDATE_ERROR_BAD_INFO.to_string())
        }
    }
}

/// 已下載、校驗並解開、等待替換的新版。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedUpdate {
    /// 新版版本
    pub version: Version,
    /// 新版的安裝根目錄（含 `deskkit-app.exe` 與 `VERSION`）
    pub root: PathBuf,
    /// 這次下載的工作資料夾（成功或失敗後都可整個刪除）
    pub work_dir: PathBuf,
}

/// 下載與準備的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadOutcome {
    /// 已準備好，可交給更新程式
    Staged(StagedUpdate),
    /// 下載途中斷線
    Offline(String),
    /// 校驗碼不符（下載檔已刪除）
    HashMismatch(HashMismatch),
    /// 使用者取消（部分下載的檔案已刪除）
    Canceled,
    /// 其他失敗（給使用者的中文說明）
    Failed(String),
}

fn fetch_failure(err: FetchError) -> DownloadOutcome {
    match err {
        FetchError::Offline(detail) => DownloadOutcome::Offline(detail),
        FetchError::Status(status) => DownloadOutcome::Failed(status_message(status)),
        FetchError::Other(detail) => {
            tracing::warn!(%detail, "下載更新失敗");
            DownloadOutcome::Failed(ui_copy::UPDATE_ERROR_DOWNLOAD.to_string())
        }
    }
}

/// 在解開的資料夾中找出新版根目錄：根目錄本身，或唯一一個含主程式的子資料夾。
fn locate_bundle_root(extracted: &Path) -> Option<PathBuf> {
    if extracted.join(APP_EXE_NAME).is_file() {
        return Some(extracted.to_path_buf());
    }
    let mut found = fs::read_dir(extracted)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join(APP_EXE_NAME).is_file());
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// 讀取安裝包根目錄的 `VERSION`。
#[must_use]
pub fn read_bundle_version(root: &Path) -> Option<Version> {
    let path = root.join(VERSION_FILE_NAME);
    if fs::metadata(&path).ok()?.len() > 64 {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    Version::parse(text.trim().trim_start_matches('\u{feff}')).ok()
}

/// 下載 `.sha256` 與安裝包、校驗、解到 `updates_dir\v<版本>\extract` 並確認版本（在背景執行緒呼叫）。
///
/// 再次拒絕降版：`info.version` 必須嚴格大於 `current`。
#[must_use]
pub fn download_and_stage(
    source: &dyn ReleaseSource,
    info: &ReleaseInfo,
    current: &Version,
    updates_dir: &Path,
    progress: &DownloadProgress,
) -> DownloadOutcome {
    if !is_newer(&info.version, current) {
        return DownloadOutcome::Failed(ui_copy::UPDATE_REASON_NOT_NEWER.to_string());
    }
    if info.bundle_size == 0 || info.bundle_size > MAX_BUNDLE_BYTES {
        return DownloadOutcome::Failed(ui_copy::UPDATE_ERROR_BUNDLE.to_string());
    }
    progress.start(info.bundle_size);
    let work = updates_dir.join(format!("v{}", info.version));
    let _ = fs::remove_dir_all(&work);
    if let Err(err) = fs::create_dir_all(&work) {
        tracing::warn!(error = %err, dir = %work.display(), "無法建立更新暫存資料夾");
        return DownloadOutcome::Failed(ui_copy::UPDATE_ERROR_DISK.to_string());
    }
    let outcome = stage_into(source, info, &work, progress);
    if !matches!(outcome, DownloadOutcome::Staged(_)) {
        let _ = fs::remove_dir_all(&work);
    }
    outcome
}

fn stage_into(
    source: &dyn ReleaseSource,
    info: &ReleaseInfo,
    work: &Path,
    progress: &DownloadProgress,
) -> DownloadOutcome {
    let checksum = match source.fetch_small(&info.checksum_url, MAX_CHECKSUM_BYTES) {
        Ok(bytes) => bytes,
        Err(err) => return fetch_failure(err),
    };
    let expected = match parse_checksum_file(&String::from_utf8_lossy(&checksum), &info.bundle_name)
    {
        Ok(digest) => digest,
        Err(detail) => {
            tracing::warn!(%detail, "校驗檔格式不符");
            return DownloadOutcome::Failed(ui_copy::UPDATE_ERROR_BAD_INFO.to_string());
        }
    };
    let zip_path = work.join(&info.bundle_name);
    let actual = match download_hashed(source, info, &zip_path, progress) {
        Ok(actual) => actual,
        Err(outcome) => return outcome,
    };
    if !actual.eq_ignore_ascii_case(&expected) {
        let _ = fs::remove_file(&zip_path);
        return DownloadOutcome::HashMismatch(HashMismatch { expected, actual });
    }
    // 已校驗的安裝包（最多 200 MiB）讀入記憶體解開；串流解壓縮見 `FP-135`
    let bytes = match fs::read(&zip_path) {
        Ok(bytes) => bytes,
        Err(err) => {
            tracing::warn!(error = %err, "無法讀取下載的安裝包");
            return DownloadOutcome::Failed(ui_copy::UPDATE_ERROR_DISK.to_string());
        }
    };
    // 讀回的內容再校驗一次（下載後到讀取之間被換掉時拒絕）
    if let Err(mismatch) = verify_sha256(&bytes, &expected) {
        let _ = fs::remove_file(&zip_path);
        return DownloadOutcome::HashMismatch(mismatch);
    }
    let extract = work.join("extract");
    if let Err(err) = extract_to_new_dir(&bytes, &extract, &ArchiveLimits::RELEASE_BUNDLE) {
        tracing::warn!(error = %err, "安裝包內容不安全或已損毀");
        return DownloadOutcome::Failed(ui_copy::UPDATE_ERROR_BUNDLE.to_string());
    }
    drop(bytes);
    let _ = fs::remove_file(&zip_path);
    let Some(root) = locate_bundle_root(&extract) else {
        return DownloadOutcome::Failed(ui_copy::UPDATE_ERROR_BUNDLE.to_string());
    };
    if read_bundle_version(&root).as_ref() != Some(&info.version) {
        return DownloadOutcome::Failed(ui_copy::UPDATE_ERROR_BUNDLE.to_string());
    }
    DownloadOutcome::Staged(StagedUpdate {
        version: info.version.clone(),
        root,
        work_dir: work.to_path_buf(),
    })
}

/// 串流下載到新檔案，同時計算 SHA-256 與進度；回傳實際的雜湊值。
fn download_hashed(
    source: &dyn ReleaseSource,
    info: &ReleaseInfo,
    zip_path: &Path,
    progress: &DownloadProgress,
) -> Result<String, DownloadOutcome> {
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(zip_path)
        .map_err(|err| {
            tracing::warn!(error = %err, "無法建立下載檔");
            DownloadOutcome::Failed(ui_copy::UPDATE_ERROR_DISK.to_string())
        })?;
    let mut writer = ProgressWriter::new(std::io::BufWriter::new(file), progress);
    let result = source.download_to(
        &info.bundle_url,
        info.bundle_size,
        &mut writer,
        &progress.cancel,
    );
    if progress.is_canceled() {
        return Err(DownloadOutcome::Canceled);
    }
    result.map_err(fetch_failure)?;
    let (inner, digest) = writer.finish();
    let file = inner.into_inner().map_err(|err| {
        tracing::warn!(error = %err, "無法寫入下載檔");
        DownloadOutcome::Failed(ui_copy::UPDATE_ERROR_DISK.to_string())
    })?;
    file.sync_all().map_err(|err| {
        tracing::warn!(error = %err, "無法寫入下載檔");
        DownloadOutcome::Failed(ui_copy::UPDATE_ERROR_DISK.to_string())
    })?;
    Ok(digest)
}

fn lower_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// 解開後新版資料夾的內容摘要（相對路徑與內容依序雜湊；串流讀取，不整個讀入記憶體）。
///
/// 已下載的更新等使用者「重新啟動以更新」時記下這個摘要；DeskKit 重新開啟後再算一次，內容不符就
/// 不使用它（重新下載）。
///
/// # Errors
/// 無法讀取資料夾或檔案時回傳 I/O 錯誤。
pub fn staged_tree_digest(root: &Path) -> std::io::Result<String> {
    let mut files = Vec::new();
    collect_files(root, root, &mut files)?;
    files.sort();
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    for rel in files {
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        let mut file = fs::File::open(root.join(&rel))?;
        loop {
            let n = std::io::Read::read(&mut file, &mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        hasher.update([0xffu8]);
    }
    Ok(lower_hex(&hasher.finalize()))
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect_files(root, &entry.path(), out)?;
        } else if kind.is_file() {
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap_or(&path);
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_common::archive::write_zip;
    use std::collections::HashMap;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn staged_tree_digest_changes_when_any_file_changes() {
        let root = std::env::temp_dir().join(format!("deskkit-tree-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("packages")).unwrap();
        fs::write(root.join(APP_EXE_NAME), b"MZ").unwrap();
        fs::write(root.join("packages").join("a.txt"), b"a").unwrap();
        let first = staged_tree_digest(&root).unwrap();
        assert_eq!(first, staged_tree_digest(&root).unwrap(), "stable");
        fs::write(root.join("packages").join("a.txt"), b"b").unwrap();
        assert_ne!(first, staged_tree_digest(&root).unwrap());
        let _ = fs::remove_dir_all(&root);
    }

    fn release_json(tag: &str, repo: &str, size: u64) -> String {
        let name = format!("DeskKit-{}-windows-x64.zip", tag.trim_start_matches('v'));
        serde_json::json!({
            "tag_name": tag,
            "draft": false,
            "prerelease": false,
            "body": "## 新增\n\n- **應用程式內更新**：一鍵下載並安裝\n- `.dkwidget` 單檔套件\n- 修正若干問題\n- 第四項",
            "assets": [
                {"name": name, "size": size,
                 "browser_download_url": format!("https://github.com/{repo}/releases/download/{tag}/{name}")},
                {"name": format!("{name}.sha256"), "size": 97,
                 "browser_download_url": format!("https://github.com/{repo}/releases/download/{tag}/{name}.sha256")}
            ]
        })
        .to_string()
    }

    /// 假端點：版本資訊與檔案都在記憶體中，絕不連網。
    struct FakeSource {
        json: Result<String, FetchError>,
        files: HashMap<String, Vec<u8>>,
        offline_downloads: bool,
    }

    impl ReleaseSource for FakeSource {
        fn latest_release_json(&self) -> Result<String, FetchError> {
            self.json.clone()
        }
        fn fetch_small(&self, url: &str, max: usize) -> Result<Vec<u8>, FetchError> {
            if self.offline_downloads {
                return Err(FetchError::Offline("reset".to_string()));
            }
            let body = self
                .files
                .get(url)
                .cloned()
                .ok_or(FetchError::Status(404))?;
            if body.len() > max {
                return Err(FetchError::Other("too large".to_string()));
            }
            Ok(body)
        }
        fn download_to(
            &self,
            url: &str,
            max: u64,
            out: &mut dyn Write,
            cancel: &AtomicBool,
        ) -> Result<u64, FetchError> {
            let body = self.fetch_small(url, usize::try_from(max).unwrap())?;
            // 分塊寫入，讓取消與進度在中途生效；像真的連線一樣在每次讀取前檢查取消
            for chunk in body.chunks(64) {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FetchError::Other(http::DOWNLOAD_CANCELED.to_string()));
                }
                out.write_all(chunk)
                    .map_err(|e| FetchError::Other(e.to_string()))?;
            }
            Ok(u64::try_from(body.len()).unwrap())
        }
    }

    fn bundle(version: &str) -> Vec<u8> {
        let root = format!("DeskKit-{version}-windows-x64");
        write_zip(&[
            (&format!("{root}/deskkit-app.exe"), b"MZ fake exe"),
            (
                &format!("{root}/VERSION"),
                format!("{version}\r\n").as_bytes(),
            ),
            (
                &format!("{root}/packages/com.deskkit.clock/manifest.toml"),
                b"x",
            ),
        ])
        .unwrap()
    }

    fn fake(version: &str, tamper: bool) -> FakeSource {
        let zip = bundle(version);
        let info_json = release_json(&format!("v{version}"), UPDATE_REPO, zip.len() as u64);
        let info = parse_release(&info_json).unwrap();
        let digest = sha256_hex(&zip);
        let mut served = zip;
        if tamper {
            served[20] ^= 0xFF;
        }
        let mut files = HashMap::new();
        files.insert(
            info.checksum_url.clone(),
            format!("{digest}  {}\n", info.bundle_name).into_bytes(),
        );
        files.insert(info.bundle_url, served);
        FakeSource {
            json: Ok(info_json),
            files,
            offline_downloads: false,
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "deskkit-updates-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn version_compare_offers_only_strictly_newer_stable_releases() {
        assert!(is_newer(&v("0.6.0"), &v("0.5.0")));
        assert!(is_newer(&v("0.5.1"), &v("0.5.0")));
        assert!(!is_newer(&v("0.5.0"), &v("0.5.0")));
        assert!(
            !is_newer(&v("0.4.9"), &v("0.5.0")),
            "downgrade must be refused"
        );
        assert!(
            !is_newer(&v("0.6.0-rc.1"), &v("0.5.0")),
            "pre-releases are never offered"
        );
        assert!(
            is_newer(&v("0.10.0"), &v("0.9.0")),
            "SemVer, not string order"
        );
        // 建置中繼資料不影響優先順序：同版本帶 `+build` 不是較新，帶 `+build` 的版本一律不提供
        assert!(!is_newer(&v("0.5.0+evil"), &v("0.5.0")));
        assert!(!is_newer(&v("0.6.0+build.1"), &v("0.5.0")));
        assert!(!is_newer(&v("0.5.0"), &v("0.5.0+local")));
        assert!(is_newer(&v("0.6.0"), &v("0.5.0+local")));
        assert!(parse_release(&release_json("v0.6.0+meta", UPDATE_REPO, 10)).is_err());
    }

    #[test]
    fn progress_is_reported_and_cancel_deletes_the_partial_download() {
        let current = v("0.5.0");
        let source = fake("0.6.0", false);
        let info = parse_release(source.json.as_ref().unwrap()).unwrap();
        let dir = temp_dir("cancel");
        let progress = DownloadProgress::default();
        let outcome = download_and_stage(&source, &info, &current, &dir, &progress);
        assert!(matches!(outcome, DownloadOutcome::Staged(_)), "{outcome:?}");
        assert_eq!(progress.snapshot(), (info.bundle_size, info.bundle_size));
        let _ = fs::remove_dir_all(dir.join("v0.6.0"));
        let canceled = DownloadProgress::default();
        canceled.cancel();
        assert_eq!(
            download_and_stage(&source, &info, &current, &dir, &canceled),
            DownloadOutcome::Canceled
        );
        assert!(!dir.join("v0.6.0").exists(), "partial download removed");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn release_page_link_must_stay_on_the_pinned_repository() {
        assert!(is_release_page_url(
            "https://github.com/youngleetw/deskkit/releases/tag/v0.6.0"
        ));
        for bad in [
            "https://github.com/attacker/deskkit/releases/tag/v0.6.0",
            "http://github.com/youngleetw/deskkit/releases/tag/v0.6.0",
            "https://github.com/youngleetw/deskkit/releases/../../evil",
            "https://github.com/youngleetw/deskkit/releases/tag/v0.6.0?x=javascript:",
            "https://github.com.evil.example/youngleetw/deskkit/releases/",
        ] {
            assert!(!is_release_page_url(bad), "{bad}");
        }
        let mut json: serde_json::Value =
            serde_json::from_str(&release_json("v0.6.0", UPDATE_REPO, 10)).unwrap();
        json["html_url"] = "https://github.com/youngleetw/deskkit/releases/tag/v0.6.0".into();
        assert!(
            parse_release(&json.to_string())
                .unwrap()
                .notes_url
                .is_some()
        );
        json["html_url"] = "https://evil.example/".into();
        assert!(
            parse_release(&json.to_string())
                .unwrap()
                .notes_url
                .is_none()
        );
    }

    #[test]
    fn fake_endpoint_newer_same_offline_and_hash_mismatch_map_to_outcomes() {
        let current = v("0.5.0");
        // 有新版
        let newer = fake("0.6.0", false);
        let outcome = check_for_update(&newer, &current);
        let CheckOutcome::Available(info) = outcome else {
            unreachable!("expected update available, got {outcome:?}");
        };
        assert_eq!(info.version, v("0.6.0"));
        assert!(
            info.notes_summary
                .starts_with("應用程式內更新：一鍵下載並安裝")
        );
        let dir = temp_dir("newer");
        let staged =
            download_and_stage(&newer, &info, &current, &dir, &DownloadProgress::default());
        let DownloadOutcome::Staged(staged) = staged else {
            unreachable!("expected staged update, got {staged:?}");
        };
        assert!(staged.root.join(APP_EXE_NAME).is_file());
        assert!(
            !staged.work_dir.join(&info.bundle_name).exists(),
            "zip removed after extract"
        );
        // 相同版本
        assert_eq!(
            check_for_update(&fake("0.5.0", false), &current),
            CheckOutcome::UpToDate { latest: v("0.5.0") }
        );
        // 離線
        let offline = FakeSource {
            json: Err(FetchError::Offline("dns".to_string())),
            files: HashMap::new(),
            offline_downloads: true,
        };
        assert!(matches!(
            check_for_update(&offline, &current),
            CheckOutcome::Offline(_)
        ));
        let mut cut = fake("0.6.0", false);
        cut.offline_downloads = true;
        assert!(matches!(
            download_and_stage(&cut, &info, &current, &dir, &DownloadProgress::default()),
            DownloadOutcome::Offline(_)
        ));
        // 雜湊不符：下載檔刪除、不留下任何解開的內容
        let tampered = fake("0.6.0", true);
        let outcome = download_and_stage(
            &tampered,
            &info,
            &current,
            &dir,
            &DownloadProgress::default(),
        );
        assert!(
            matches!(outcome, DownloadOutcome::HashMismatch(_)),
            "{outcome:?}"
        );
        assert!(!dir.join("v0.6.0").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn downgrades_and_unpinned_assets_are_refused() {
        let current = v("0.5.0");
        let older = fake("0.4.0", false);
        assert_eq!(
            check_for_update(&older, &current),
            CheckOutcome::UpToDate { latest: v("0.4.0") }
        );
        let info = parse_release(&release_json("v0.4.0", UPDATE_REPO, 10)).unwrap();
        let dir = temp_dir("downgrade");
        assert!(matches!(
            download_and_stage(&older, &info, &current, &dir, &DownloadProgress::default()),
            DownloadOutcome::Failed(_)
        ));
        let _ = fs::remove_dir_all(dir);
        // 資產來自其他儲存庫
        assert!(parse_release(&release_json("v0.6.0", "attacker/deskkit", 10)).is_err());
        // 預發行與草稿
        let mut pre: serde_json::Value =
            serde_json::from_str(&release_json("v0.6.0", UPDATE_REPO, 10)).unwrap();
        pre["prerelease"] = serde_json::Value::Bool(true);
        assert!(parse_release(&pre.to_string()).is_err());
        assert!(parse_release(&release_json("v0.6.0-rc.1", UPDATE_REPO, 10)).is_err());
        assert!(parse_release("{ not json").is_err());
    }

    #[test]
    fn staged_bundle_must_declare_the_expected_version() {
        let current = v("0.5.0");
        let mut source = fake("0.6.0", false);
        // 版本資訊說 0.6.0，安裝包的 VERSION 卻是 0.7.0
        let zip = bundle("0.7.0");
        let info = parse_release(source.json.as_ref().unwrap()).unwrap();
        source.files.insert(
            info.checksum_url.clone(),
            format!("{}  {}", sha256_hex(&zip), info.bundle_name).into_bytes(),
        );
        source.files.insert(info.bundle_url.clone(), zip);
        let dir = temp_dir("version");
        let mut info = info;
        info.bundle_size = 1 << 20;
        assert!(matches!(
            download_and_stage(&source, &info, &current, &dir, &DownloadProgress::default()),
            DownloadOutcome::Failed(_)
        ));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn checksum_files_and_sha256_verification() {
        let digest = sha256_hex(b"abc");
        assert_eq!(
            parse_checksum_file(&format!("{}  a.zip\n", digest.to_uppercase()), "a.zip").unwrap(),
            digest
        );
        assert!(parse_checksum_file(&format!("{digest} *a.zip"), "a.zip").is_ok());
        assert!(parse_checksum_file(&digest, "a.zip").is_ok());
        assert!(parse_checksum_file(&format!("{digest}  b.zip"), "a.zip").is_err());
        assert!(parse_checksum_file("xyz  a.zip", "a.zip").is_err());
        assert!(parse_checksum_file("", "a.zip").is_err());
        assert!(verify_sha256(b"abc", &digest).is_ok());
        let err = verify_sha256(b"abd", &digest).unwrap_err();
        assert_eq!(err.expected, digest);
        assert_ne!(err.actual, digest);
    }

    #[test]
    fn host_allowlist_and_notes_summary() {
        assert!(is_allowed_update_host("api.github.com"));
        assert!(is_allowed_update_host("GitHub.com"));
        assert!(is_allowed_update_host(
            "release-assets.githubusercontent.com"
        ));
        assert!(!is_allowed_update_host("github.com.evil.example"));
        assert!(!is_allowed_update_host("githubusercontent.com.evil"));
        assert!(!is_allowed_update_host("evilgithubusercontent.com"));
        let long = "- ".to_string() + &"很長的說明".repeat(60);
        let summary = summarize_notes(&long, 20);
        assert_eq!(summary.chars().count(), 20);
        assert!(summary.ends_with('…'));
        assert_eq!(summarize_notes("", 20), "");
    }
}
