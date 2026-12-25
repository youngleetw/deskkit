//! 獨立小工具套件註冊表、原子化安裝/升級/移除與每小工具獨立設定檔儲存。
//!
//! 散佈格式（交給別人安裝的資料夾）：
//! ```text
//! <widget-id>/
//!   manifest.toml   # 套件中繼資料、SemVer 版本、權限宣告、[[config]] 與 [[actions]]
//!   widget.wasm     # 可攜式 WASM Component 位元碼（安裝時在本機預編譯）
//! ```
//!
//! 已安裝格式（`%LOCALAPPDATA%\DeskKit\packages\<widget-id>\`）另含本機預編譯的 `widget.cwasm`。
//! `.cwasm` 是原生機器碼，安裝流程**絕不複製**來源資料夾內的 `.cwasm`，而是從 `widget.wasm`
//! 在本機重新編譯並把雜湊寫入本機信任紀錄（見 [`crate::trust`]）；宿主載入前比對雜湊。
//!
//! 每個小工具的個人化設定也完全獨立儲存於：
//! `%LOCALAPPDATA%\DeskKit\configs\<widget-id>.toml`（原子 `.tmp` 寫入）。
//!
//! **保留 ID 前綴**：`com.deskkit.`（不分大小寫）只屬於官方套件。宿主依小工具 ID 隔離行事曆權杖、
//! AI 登入資料與設定檔，而 ID 是套件自行宣告的；若允許第三方宣告官方 ID，就能取得官方小工具的資料。
//! 因此安裝到使用者套件目錄（管理中心、`wgt install`）一律拒絕保留前綴，
//! 探索與載入時來源為 [`PackageSource::UserInstalled`] 的保留前綴套件也會被拒絕。
//! 官方套件只經由「內建」目錄（主程式旁的 `packages`；除錯建置另含開發用 `target\packages`；
//! 或明確指定的 `--packages-dir`）載入。
//!
//! **中斷復原**：安裝以 `.<id>.staging` 暫存、把舊版改名為 `.<id>.bak` 後換上新版。整段換版以
//! 使用者套件目錄內的 `.install.lock` 跨行程排他；若行程在兩次改名之間被終止，下次探索
//! （[`PackageRegistry::discover`]）時會先把殘留的 `.bak` 還原（新版不存在時）或刪除（新版已就位時），
//! 並刪除殘留的 `.staging`。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use semver::Version;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::family::migration::LEGACY_MIGRATION_MAP;
use crate::fs_lock::FileLock;
use crate::trust::{record_local_trust, sha256_hex};
use crate::{CompatibilityError, ManifestError, WidgetManifest};

/// 使用者套件目錄內的安裝鎖檔名。
pub const INSTALL_LOCK_FILE: &str = ".install.lock";
/// 安裝換版時等待安裝鎖的上限（另一個安裝正在寫檔）。
const INSTALL_LOCK_TIMEOUT: Duration = Duration::from_secs(30);
/// 探索時復原殘留檔案前等待安裝鎖的上限；拿不到（另一個安裝進行中）就略過這次復原。
const RECOVERY_LOCK_TIMEOUT: Duration = Duration::from_millis(500);
/// 安裝鎖存在超過這麼久即視為遺留。持有期間只做檔案寫入與改名，不含編譯。
const INSTALL_LOCK_STALE_AFTER: Duration = Duration::from_secs(60);
/// 安裝暫存目錄的副檔名（`.<id>.staging`）。
const STAGING_SUFFIX: &str = ".staging";
/// 換版時舊版備份目錄的副檔名（`.<id>.bak`）。
const BACKUP_SUFFIX: &str = ".bak";
/// 可復原移除期間的目錄副檔名（`.<id>.removed`）。
const REMOVED_SUFFIX: &str = ".removed";

/// 套件內標準 Manifest 檔名。
pub const PACKAGE_MANIFEST_FILE: &str = "manifest.toml";
/// 套件內標準預編譯 WASM AOT 產物檔名。
pub const PACKAGE_CWASM_FILE: &str = "widget.cwasm";
/// 套件內可攜式 WASM Component 位元碼檔名（散佈與安裝時的必要檔案）。
pub const PACKAGE_WASM_FILE: &str = "widget.wasm";

/// 保留給官方套件的小工具 ID 前綴（比對時不分大小寫）。
pub const RESERVED_WIDGET_ID_PREFIX: &str = "com.deskkit.";

/// 小工具 ID 是否落在官方保留命名空間（`com.deskkit` 本身或 `com.deskkit.` 開頭，不分大小寫）。
///
/// Windows 檔案系統不分大小寫，而宿主以 ID 命名每個小工具的資料夾，因此 `COM.DeskKit.calendar`
/// 與 `com.deskkit.calendar` 會指向同一份資料，必須一併視為保留。
#[must_use]
pub fn is_reserved_widget_id(widget_id: &str) -> bool {
    let lower = widget_id.trim().to_ascii_lowercase();
    lower == RESERVED_WIDGET_ID_PREFIX.trim_end_matches('.')
        || lower.starts_with(RESERVED_WIDGET_ID_PREFIX)
}

/// 隨主程式發行、但預設不安裝的官方小工具：使用者在「更多小工具」按「安裝」後才算已安裝。
///
/// 檔案一直都在，所以離線也能安裝，也一定與主程式同版。
pub const OPT_IN_BUNDLED_IDS: &[&str] = &["com.deskkit.home"];

/// 內建小工具是否預設不安裝。
#[must_use]
pub fn is_opt_in_bundled(widget_id: &str) -> bool {
    OPT_IN_BUNDLED_IDS.contains(&widget_id)
}

/// 內建小工具的安裝狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundledState {
    /// 已安裝
    Installed,
    /// 使用者移除過
    Removed,
    /// 預設不安裝，使用者還沒裝過
    New,
}

/// 內建小工具的安裝狀態，只由版面檔的兩張清單決定。`removed` 永遠優先：更新不會把移除過的裝回來。
#[must_use]
pub fn bundled_state(widget_id: &str, removed: &[String], added: &[String]) -> BundledState {
    if removed.iter().any(|id| id == widget_id) {
        BundledState::Removed
    } else if is_opt_in_bundled(widget_id) && !added.iter().any(|id| id == widget_id) {
        BundledState::New
    } else {
        BundledState::Installed
    }
}

/// 使用者在同意視窗看到（並同意）的來源套件內容指紋；安裝時重新計算並比對，不符即拒絕。
///
/// 欄位為 `None` 時不檢查該檔案（例如直接在命令列執行 `wgt install`，看到的就是當下的內容）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpectedSourceDigests {
    /// `manifest.toml` 原始位元組的 SHA-256（64 位十六進位，不分大小寫）
    pub manifest_sha256: Option<String>,
    /// `widget.wasm` 的 SHA-256（64 位十六進位，不分大小寫）
    pub wasm_sha256: Option<String>,
}

impl ExpectedSourceDigests {
    /// 讀取來源套件的 `widget.wasm` 並與已解析的 `manifest.toml` 一起產生指紋。
    ///
    /// # Errors
    /// 讀取 `widget.wasm` 失敗時回傳 [`PackageError::Io`]。
    pub fn of_source(candidate: &WidgetPackageSource) -> Result<Self, PackageError> {
        let wasm = read_bounded_bytes(
            &candidate.wasm_path,
            MAX_WASM_PACKAGE_BYTES,
            PACKAGE_WASM_FILE,
        )?;
        Ok(Self {
            manifest_sha256: Some(candidate.manifest_sha256.clone()),
            wasm_sha256: Some(sha256_hex(&wasm)),
        })
    }

    /// 檢查指紋格式（64 位十六進位）；格式錯誤代表呼叫端傳錯參數，一律拒絕而非略過。
    ///
    /// # Errors
    /// 任一欄位不是 64 位十六進位時回傳 [`PackageError::InvalidDigest`]。
    pub fn validate(&self) -> Result<(), PackageError> {
        for (name, value) in [
            ("manifest", &self.manifest_sha256),
            ("wasm", &self.wasm_sha256),
        ] {
            if let Some(hex) = value {
                if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(PackageError::InvalidDigest(format!(
                        "expected {name} SHA-256 must be 64 hexadecimal characters, got '{hex}'"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// 比對實際內容的 SHA-256 與預期值（不分大小寫）。
fn verify_digest(
    file: &'static str,
    expected: Option<&String>,
    actual: &str,
) -> Result<(), PackageError> {
    match expected {
        Some(want) if !want.eq_ignore_ascii_case(actual) => Err(PackageError::DigestMismatch {
            file,
            expected: want.to_ascii_lowercase(),
            actual: actual.to_string(),
        }),
        _ => Ok(()),
    }
}

/// 套件安裝來源分類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageSource {
    /// 隨主程式發行或開發工作區附帶的官方基礎套件
    Bundled,
    /// 使用者獨立安裝或獨立升級之套件（位於 `%LOCALAPPDATA%\DeskKit\packages\`）
    UserInstalled,
}

impl PackageSource {
    /// 供管理中心顯示的中文來源標籤。
    #[must_use]
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Bundled => "內建套件",
            Self::UserInstalled => "獨立安裝 / 已升級",
        }
    }
}

/// 探索到的單一已安裝小工具套件描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledWidgetPackage {
    /// 解析並通過驗證的完整 Manifest（含獨立 `[[config]]` 與 `[[actions]]`）
    pub manifest: WidgetManifest,
    /// 套件根目錄路徑
    pub package_dir: PathBuf,
    /// 預編譯 `.cwasm` 檔案完整路徑
    pub cwasm_path: PathBuf,
    /// 探索時讀到的 `manifest.toml` 原始位元組之 SHA-256（`manifest` 即由這份內容解析；
    /// 宿主載入時與 `.cwasm` 雜湊一起比對信任紀錄）
    pub manifest_sha256: String,
    /// 來源（內建或使用者獨立安裝/升級）
    pub source: PackageSource,
}

impl InstalledWidgetPackage {
    /// 套件唯一 ID（如 `com.deskkit.clock`）。
    #[must_use]
    pub fn id(&self) -> &str {
        &self.manifest.widget.id
    }

    /// 套件版本。
    #[must_use]
    pub const fn version(&self) -> &Version {
        &self.manifest.widget.version
    }

    /// 檢查此套件的來源是否允許使用其宣告的 ID：使用者安裝的套件不得使用官方保留前綴。
    ///
    /// # Errors
    /// 來源為 [`PackageSource::UserInstalled`] 且 ID 為保留前綴時回傳 [`PackageError::ReservedId`]。
    pub fn check_source_allowed(&self) -> Result<(), PackageError> {
        if self.source == PackageSource::UserInstalled && is_reserved_widget_id(self.id()) {
            return Err(PackageError::ReservedId(self.id().to_string()));
        }
        Ok(())
    }
}

/// 待安裝的散佈格式套件（`manifest.toml` + `widget.wasm`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetPackageSource {
    /// 解析並通過驗證的 Manifest
    pub manifest: WidgetManifest,
    /// 來源目錄
    pub package_dir: PathBuf,
    /// `widget.wasm` 完整路徑
    pub wasm_path: PathBuf,
    /// 解析 Manifest 時讀到的原始內容（安裝時原樣寫入，不再從來源資料夾重新讀取）
    pub manifest_raw: String,
    /// `manifest_raw` 的 SHA-256
    pub manifest_sha256: String,
}

impl WidgetPackageSource {
    /// 套件唯一 ID。
    #[must_use]
    pub fn id(&self) -> &str {
        &self.manifest.widget.id
    }

    /// 套件版本。
    #[must_use]
    pub const fn version(&self) -> &Version {
        &self.manifest.widget.version
    }
}

/// 探索時因與宿主不相容而略過的套件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedPackage {
    /// 套件目錄
    pub package_dir: PathBuf,
    /// 套件 ID
    pub widget_id: String,
    /// 給使用者看的原因
    pub reason: String,
}

/// 套件安裝/升級結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    /// 安裝的套件 ID
    pub widget_id: String,
    /// 新版本號
    pub new_version: Version,
    /// 若為獨立升級，記錄先前版本號；全新安裝為 `None`
    pub previous_version: Option<Version>,
    /// 最終安裝目錄
    pub installed_dir: PathBuf,
    /// 本機預編譯出的 `widget.cwasm` 之 SHA-256（已寫入本機信任紀錄）
    pub cwasm_sha256: String,
}

/// 套件管理與設定檔存取錯誤。
#[derive(Debug, Error)]
pub enum PackageError {
    /// 檔案系統 I/O 錯誤
    #[error("package I/O error: {0}")]
    Io(#[from] io::Error),
    /// Manifest 解析或權限驗證失敗
    #[error("invalid widget manifest: {0}")]
    Manifest(#[from] ManifestError),
    /// 套件缺少必要檔案
    #[error("widget package is incomplete: {0}")]
    Incomplete(String),
    /// 套件要求的宿主或 WIT 介面版本與目前宿主不相容
    #[error("widget package is incompatible with this DeskKit: {0}")]
    Incompatible(#[from] CompatibilityError),
    /// 在本機把 `widget.wasm` 預編譯為 `widget.cwasm` 失敗
    #[error("failed to precompile widget.wasm on this machine: {0}")]
    Precompile(String),
    /// 第三方套件宣告了官方保留的 ID 前綴
    #[error(
        "widget id '{0}' uses the prefix 'com.deskkit.', which is reserved for official DeskKit widgets; packages installed by users must use their own reverse-domain id (for example com.example.my-widget)"
    )]
    ReservedId(String),
    /// 來源檔案在使用者同意後被更動
    #[error(
        "{file} changed after it was reviewed (expected SHA-256 {expected}, found {actual}); installation cancelled — review the package again"
    )]
    DigestMismatch {
        /// 被更動的檔案名稱
        file: &'static str,
        /// 同意時的 SHA-256
        expected: String,
        /// 安裝時實際的 SHA-256
        actual: String,
    },
    /// 目的資料夾已有另一個 ID 的套件（資料夾名稱與其 Manifest 宣告的 ID 不同）
    #[error(
        "the install folder for '{id}' already holds a different package ('{existing}'); installation cancelled so that package is not replaced — remove it first"
    )]
    DestinationOwnedByOther {
        /// 候選套件 ID
        id: String,
        /// 既有資料夾內 Manifest 宣告的 ID
        existing: String,
    },
    /// 呼叫端提供的預期指紋格式錯誤
    #[error("invalid expected digest: {0}")]
    InvalidDigest(String),
    /// 嘗試以較舊版本覆蓋已安裝版本（未指定強制降級）
    #[error(
        "version downgrade rejected for '{id}': installed v{installed}, candidate v{candidate}"
    )]
    DowngradeRejected {
        /// 套件 ID
        id: String,
        /// 目前已安裝版本
        installed: Version,
        /// 嘗試安裝的版本
        candidate: Version,
    },
}

/// 動態套件註冊表（掃描多個套件目錄，依 `SemVer` 自動選取最新版本，支援獨立安裝升級）。
#[derive(Debug, Clone, Default)]
pub struct PackageRegistry {
    packages: BTreeMap<String, InstalledWidgetPackage>,
    /// 隨主程式提供、目前沒有安裝的內建套件，以及使用者是否移除過
    available: BTreeMap<String, (InstalledWidgetPackage, BundledState)>,
    rejected: Vec<RejectedPackage>,
}

impl PackageRegistry {
    /// 從多個搜尋目錄掃描全部合法且與目前宿主相容的小工具套件。
    ///
    /// 若同一 `widget.id` 同時存在於多個目錄：
    /// 1. 較高 `SemVer` 版本優先（實現免更新主程式獨立升級）
    /// 2. 版本相同時，[`PackageSource::UserInstalled`] 優先於 [`PackageSource::Bundled`]
    ///
    /// `min_host_version` 或 WIT 介面版本與目前宿主不相容的套件不參與挑選，改記錄於
    /// [`Self::rejected`]（因此較舊但相容的內建版本仍可使用）。
    ///
    /// 整併前的舊官方套件（例如 `com.deskkit.clock`）在取代它的套件也存在時一律略過。
    ///
    /// 使用者安裝目錄（[`PackageSource::UserInstalled`]）在掃描前先執行
    /// [`recover_interrupted_installs`]；以 `.` 開頭的目錄（暫存、備份）一律不當成套件。
    #[must_use]
    pub fn discover(search_dirs: &[(PathBuf, PackageSource)]) -> Self {
        let mut packages: BTreeMap<String, InstalledWidgetPackage> = BTreeMap::new();
        let mut rejected: Vec<RejectedPackage> = Vec::new();

        for (root, source) in search_dirs {
            if *source == PackageSource::UserInstalled {
                let _ = recover_interrupted_installs(root);
            }
            let Ok(entries) = fs::read_dir(root) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() || entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                let Ok(pkg) = load_package_dir(&path, *source) else {
                    continue;
                };
                // 使用者安裝目錄裡宣告官方 ID 的套件一律不載入（避免冒用官方小工具的隔離資料）
                if let Err(err) = pkg.check_source_allowed() {
                    rejected.push(RejectedPackage {
                        package_dir: path,
                        widget_id: pkg.manifest.widget.id.clone(),
                        reason: err.to_string(),
                    });
                    continue;
                }
                if let Err(err) = pkg.manifest.check_host_compatibility() {
                    rejected.push(RejectedPackage {
                        package_dir: path,
                        widget_id: pkg.manifest.widget.id.clone(),
                        reason: err.to_string(),
                    });
                    continue;
                }
                let id = pkg.manifest.widget.id.clone();
                let should_replace = match packages.get(&id) {
                    None => true,
                    Some(existing) => {
                        pkg.manifest.widget.version > existing.manifest.widget.version
                            || (pkg.manifest.widget.version == existing.manifest.widget.version
                                && pkg.source == PackageSource::UserInstalled
                                && existing.source == PackageSource::Bundled)
                    }
                };
                if should_replace {
                    packages.insert(id, pkg);
                }
            }
        }

        // 整併後不再發行的官方套件：新套件也在時，舊的只是更新前留下的檔案。不載入也不列為問題，
        // 桌面上才不會同時有新舊兩份（只從清單略過，不刪除檔案；使用者的設定與資料由整併程式搬移）
        let superseded: Vec<&str> = LEGACY_MIGRATION_MAP
            .iter()
            .filter(|legacy| legacy.is_renamed() && packages.contains_key(legacy.package_id))
            .map(|legacy| legacy.legacy_id)
            .collect();
        packages.retain(|id, _| !superseded.contains(&id.as_str()));
        // 使用者安裝目錄裡冒用官方 ID 的套件仍要列出
        let bundled = |dir: &Path| {
            search_dirs
                .iter()
                .any(|(root, source)| *source == PackageSource::Bundled && dir.starts_with(root))
        };
        rejected
            .retain(|r| !(superseded.contains(&r.widget_id.as_str()) && bundled(&r.package_dir)));

        Self {
            packages,
            available: BTreeMap::new(),
            rejected,
        }
    }

    /// 探索時因與目前宿主不相容而略過的套件（供記錄與顯示原因）。
    #[must_use]
    pub fn rejected(&self) -> &[RejectedPackage] {
        &self.rejected
    }

    /// 探索套件，並略過沒有安裝的**內建**套件（見 [`bundled_state`]；`removed` 為使用者移除過的、
    /// `added` 為使用者裝過的選用小工具）。它們改列在 [`Self::available`]。
    ///
    /// 內建套件的檔案隨主程式發行，無法也不應從安裝目錄刪除；「移除」只是記入清單。
    /// 過濾在挑選版本之前進行：同一 ID 若另有使用者自行安裝的套件，仍會正常出現。
    #[must_use]
    pub fn discover_installed(
        search_dirs: &[(PathBuf, PackageSource)],
        removed: &[String],
        added: &[String],
    ) -> Self {
        let mut registry = Self::discover(search_dirs);
        let mut hidden = BTreeMap::new();
        for (id, pkg) in std::mem::take(&mut registry.packages) {
            let state = bundled_state(&id, removed, added);
            if pkg.source != PackageSource::Bundled || state == BundledState::Installed {
                registry.packages.insert(id, pkg);
            } else {
                hidden.insert(id, (pkg, state));
            }
        }
        if hidden.is_empty() {
            return registry;
        }
        // 被隱藏的內建套件若有較舊的使用者安裝版本，改用該版本
        let user_dirs: Vec<(PathBuf, PackageSource)> = search_dirs
            .iter()
            .filter(|(_, source)| *source == PackageSource::UserInstalled)
            .cloned()
            .collect();
        for (id, pkg) in Self::discover(&user_dirs).packages {
            registry.packages.entry(id).or_insert(pkg);
        }
        hidden.retain(|id, _| !registry.packages.contains_key(id));
        registry.available = hidden;
        registry
    }

    /// 可以安裝的內建套件（依 ID 排序）與它們的狀態。它們不算已安裝：[`Self::get`]、[`Self::all`]
    /// 都不包含，所以不會有實例、沙盒或遙測。
    pub fn available(&self) -> impl Iterator<Item = (&InstalledWidgetPackage, BundledState)> {
        self.available.values().map(|(pkg, state)| (pkg, *state))
    }

    /// 已安裝或可以安裝的套件（只供「更多小工具」的預覽）。
    #[must_use]
    pub fn get_or_available(&self, widget_id: &str) -> Option<&InstalledWidgetPackage> {
        self.get(widget_id)
            .or_else(|| self.available.get(widget_id).map(|(pkg, _)| pkg))
    }

    /// 依套件 ID 查詢已安裝套件。
    #[must_use]
    pub fn get(&self, widget_id: &str) -> Option<&InstalledWidgetPackage> {
        self.packages.get(widget_id)
    }

    /// 列出所有已發現套件（依 ID 穩定排序）。
    #[must_use]
    pub fn all(&self) -> Vec<&InstalledWidgetPackage> {
        self.packages.values().collect()
    }

    /// 已發現套件總數。
    #[must_use]
    pub fn len(&self) -> usize {
        self.packages.len()
    }

    /// 是否未發現任何套件。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }
}

/// 載入並驗證單一**已安裝**小工具套件目錄（檢查 `manifest.toml` 與 `widget.cwasm`）。
///
/// 只讀取中繼資料；`.cwasm` 是否可信由宿主在反序列化前以信任紀錄比對（見 [`crate::trust`]）。
///
/// # Errors
/// 缺少必要檔案或 Manifest 驗證失敗時回傳 [`PackageError`]。
pub fn load_package_dir(
    dir: &Path,
    source: PackageSource,
) -> Result<InstalledWidgetPackage, PackageError> {
    let manifest_path = dir.join(PACKAGE_MANIFEST_FILE);
    if !manifest_path.is_file() {
        return Err(PackageError::Incomplete(format!(
            "missing {} in {}",
            PACKAGE_MANIFEST_FILE,
            dir.display()
        )));
    }
    let cwasm_path = dir.join(PACKAGE_CWASM_FILE);
    if !cwasm_path.is_file() {
        return Err(PackageError::Incomplete(format!(
            "missing {} in {}",
            PACKAGE_CWASM_FILE,
            dir.display()
        )));
    }
    let raw = read_bounded_string(
        &manifest_path,
        MAX_MANIFEST_FILE_BYTES,
        PACKAGE_MANIFEST_FILE,
    )?;
    let manifest = WidgetManifest::from_toml_str(&raw)?;
    Ok(InstalledWidgetPackage {
        manifest,
        package_dir: dir.to_path_buf(),
        cwasm_path,
        manifest_sha256: sha256_hex(raw.as_bytes()),
        source,
    })
}

/// 復原被中斷的安裝（行程在兩次改名之間被終止）；回傳做了哪些處理（供記錄）。
///
/// - `.<id>.staging`：未完成的暫存，刪除；
/// - `.<id>.bak` 且 `<id>` 不存在：換版只做了一半，把舊版還原回 `<id>`；
/// - `.<id>.bak` 且 `<id>` 已存在：新版已就位、只是沒清掉備份，刪除備份。
///
/// 以安裝鎖排他；另一個安裝正在進行（拿不到鎖）時不做任何事。
///
/// # Errors
/// 讀取目錄或改名／刪除失敗時回傳 I/O 錯誤（已完成的處理不會回復）。
pub fn recover_interrupted_installs(user_packages_root: &Path) -> io::Result<Vec<String>> {
    let mut actions = Vec::new();
    if !user_packages_root.is_dir() {
        return Ok(actions);
    }
    let Ok(_lock) = FileLock::acquire(
        &user_packages_root.join(INSTALL_LOCK_FILE),
        RECOVERY_LOCK_TIMEOUT,
        INSTALL_LOCK_STALE_AFTER,
    ) else {
        return Ok(actions);
    };
    for entry in fs::read_dir(user_packages_root)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(inner) = name.strip_prefix('.') else {
            continue;
        };
        if let Some(id) = inner.strip_suffix(STAGING_SUFFIX) {
            if is_plain_widget_dir_name(id) {
                fs::remove_dir_all(&path)?;
                actions.push(format!("removed unfinished staging for {id}"));
            }
        } else if let Some(id) = inner.strip_suffix(BACKUP_SUFFIX) {
            if !is_plain_widget_dir_name(id) {
                continue;
            }
            let live = user_packages_root.join(id);
            if live.exists() {
                fs::remove_dir_all(&path)?;
                actions.push(format!("removed leftover backup of {id}"));
            } else {
                fs::rename(&path, &live)?;
                actions.push(format!("restored {id} from interrupted upgrade"));
            }
        }
    }
    Ok(actions)
}

/// 是否為可直接當成資料夾名稱的小工具 ID：與 Manifest 驗證同一套規則（見 [`crate::widget_id`]），
/// 因此不含路徑分隔、不會被 Win32 去尾點後變成另一個 ID 的資料夾、也不是裝置名。
fn is_plain_widget_dir_name(id: &str) -> bool {
    crate::widget_id::is_valid_widget_id(id)
}

/// 目的資料夾若已有套件，讀出其 Manifest 宣告的 ID（只取 `widget.id`，不做完整驗證，
/// 因此即使舊套件已不符合目前規則也讀得到）。資料夾或 Manifest 不存在、無法解析時回傳 `None`。
fn existing_package_id(dest_dir: &Path) -> Option<String> {
    let raw = read_bounded_string(
        &dest_dir.join(PACKAGE_MANIFEST_FILE),
        MAX_MANIFEST_FILE_BYTES,
        PACKAGE_MANIFEST_FILE,
    )
    .ok()?;
    let value: toml::Value = toml::from_str(&raw).ok()?;
    value.get("widget")?.get("id")?.as_str().map(str::to_string)
}

/// 目的資料夾裡既有套件的 ID 必須與候選 ID 完全相同，才允許換版。
///
/// 正常情況下資料夾名稱就是 ID；若兩者不同（例如舊版宿主允許的尾點別名 `com.victim.x.` 被 Win32
/// 寫進了 `com.victim.x`），代表這個資料夾屬於另一個套件，一律拒絕而不是把對方換掉。
fn check_destination_owner(dest_dir: &Path, widget_id: &str) -> Result<(), PackageError> {
    match existing_package_id(dest_dir) {
        Some(existing) if existing != widget_id => Err(PackageError::DestinationOwnedByOther {
            id: widget_id.to_string(),
            existing,
        }),
        _ => Ok(()),
    }
}

/// 安裝時 `manifest.toml` 的檔案大小上限（256 KiB；防範惡意超大檔案造成記憶體耗盡）。
pub const MAX_MANIFEST_FILE_BYTES: u64 = 256 * 1024;
/// 安裝時 `widget.wasm` 的檔案大小上限（32 MiB；防範惡意超大套件造成記憶體耗盡）。
pub const MAX_WASM_PACKAGE_BYTES: u64 = 32 * 1024 * 1024;

/// 讀取檔案並強制套用位元組上限（以 `Read::take(limit + 1)` 讀取，杜絕 `metadata` 與讀取之間的 TOCTOU 競態）。
fn read_bounded_bytes(path: &Path, max_bytes: u64, label: &str) -> Result<Vec<u8>, PackageError> {
    let file = fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if (buf.len() as u64) > max_bytes {
        return Err(PackageError::Incomplete(format!(
            "{label} exceeds the {max_bytes}-byte size limit"
        )));
    }
    Ok(buf)
}

/// 以位元組上限讀取 UTF-8 文字檔。
fn read_bounded_string(path: &Path, max_bytes: u64, label: &str) -> Result<String, PackageError> {
    let bytes = read_bounded_bytes(path, max_bytes, label)?;
    String::from_utf8(bytes)
        .map_err(|_| PackageError::Incomplete(format!("{label} is not valid UTF-8")))
}

/// 載入並驗證待安裝的散佈格式套件（`manifest.toml` + `widget.wasm`），並檢查與目前宿主的相容性。
///
/// 來源資料夾即使附帶 `widget.cwasm` 也一律忽略：安裝時只信任本機從 `widget.wasm` 編譯出的機器碼。
///
/// # Errors
/// 缺少 `manifest.toml` 或 `widget.wasm`、Manifest 無效或版本不相容時回傳 [`PackageError`]。
pub fn load_package_source_dir(dir: &Path) -> Result<WidgetPackageSource, PackageError> {
    let manifest_path = dir.join(PACKAGE_MANIFEST_FILE);
    if !manifest_path.is_file() {
        return Err(PackageError::Incomplete(format!(
            "missing {} in {}",
            PACKAGE_MANIFEST_FILE,
            dir.display()
        )));
    }
    let wasm_path = dir.join(PACKAGE_WASM_FILE);
    if !wasm_path.is_file() {
        let hint = if dir.join(PACKAGE_CWASM_FILE).is_file() {
            "; the folder only has a precompiled widget.cwasm, which is native code and is never accepted from another machine — ask the author for the widget.wasm package (wgt build / wgt pack-pkg output)"
        } else {
            ""
        };
        return Err(PackageError::Incomplete(format!(
            "missing {} in {}{hint}",
            PACKAGE_WASM_FILE,
            dir.display()
        )));
    }
    let raw = read_bounded_string(
        &manifest_path,
        MAX_MANIFEST_FILE_BYTES,
        PACKAGE_MANIFEST_FILE,
    )?;
    let manifest = WidgetManifest::from_toml_str(&raw)?;
    manifest.check_host_compatibility()?;
    let manifest_sha256 = sha256_hex(raw.as_bytes());
    Ok(WidgetPackageSource {
        manifest,
        package_dir: dir.to_path_buf(),
        wasm_path,
        manifest_raw: raw,
        manifest_sha256,
    })
}

/// 驗證待安裝的來源套件可以安裝到使用者套件目錄（目前規則：不得使用官方保留 ID 前綴）。
///
/// # Errors
/// ID 為保留前綴時回傳 [`PackageError::ReservedId`]。
pub fn check_installable(candidate: &WidgetPackageSource) -> Result<(), PackageError> {
    if is_reserved_widget_id(candidate.id()) {
        return Err(PackageError::ReservedId(candidate.id().to_string()));
    }
    Ok(())
}

/// 本機預編譯函式：輸入 `widget.wasm` 位元組，輸出 `.cwasm` 位元組。
pub type PrecompileFn<'a> = &'a dyn Fn(&[u8]) -> Result<Vec<u8>, String>;

/// 原子化安裝或獨立升級小工具套件至使用者套件目錄（`user_packages_root/<widget-id>/`）。
///
/// - 先驗證來源套件之 `manifest.toml`、`widget.wasm` 與宿主版本相容性
/// - 拒絕官方保留的 ID 前綴（`com.deskkit.`），見 [`is_reserved_widget_id`]
/// - `expected` 有值時，比對 `manifest.toml` 與 `widget.wasm` 的 SHA-256 與使用者同意時相同；
///   比對的是**實際用來安裝與編譯的那份位元組**，比對後不再重新讀取來源資料夾
/// - 若目標已存在較新版本且 `force_downgrade == false`，拒絕降級
/// - 以 `precompile`（本機 wasmtime 編譯器）把 `widget.wasm` 編譯為 `widget.cwasm`；
///   **來源資料夾的 `.cwasm` 絕不複製**
/// - 把 `.cwasm` 的 SHA-256 寫入本機信任紀錄 `trust_store`
/// - 先寫入 `.staging` 暫存目錄，再原子替換（失敗時自動回復舊版 `.bak`）
///
/// # Errors
/// 來源套件不完整、Manifest 無效或不相容、ID 為保留前綴、內容與同意時不符、版本降級被拒、
/// 預編譯失敗或 I/O 失敗時回傳 [`PackageError`]。
pub fn install_or_upgrade_package(
    source_dir: &Path,
    user_packages_root: &Path,
    trust_store: &Path,
    force_downgrade: bool,
    expected: &ExpectedSourceDigests,
    precompile: PrecompileFn<'_>,
) -> Result<InstallOutcome, PackageError> {
    expected.validate()?;
    let candidate = load_package_source_dir(source_dir)?;
    check_installable(&candidate)?;
    verify_digest(
        PACKAGE_MANIFEST_FILE,
        expected.manifest_sha256.as_ref(),
        &candidate.manifest_sha256,
    )?;
    // 之後只使用這份記憶體內的位元組（雜湊比對、編譯與寫入安裝目錄皆同一份），不存在比對後被替換的空窗；
    // 同步強制檔案大小上限防範惡意超大套件 OOM（FP-19）。
    let wasm_bytes = read_bounded_bytes(
        &candidate.wasm_path,
        MAX_WASM_PACKAGE_BYTES,
        PACKAGE_WASM_FILE,
    )?;
    verify_digest(
        PACKAGE_WASM_FILE,
        expected.wasm_sha256.as_ref(),
        &sha256_hex(&wasm_bytes),
    )?;
    let widget_id = candidate.manifest.widget.id.clone();
    let new_version = candidate.manifest.widget.version.clone();
    let dest_dir = user_packages_root.join(&widget_id);
    check_destination_owner(&dest_dir, &widget_id)?;
    check_downgrade(&dest_dir, &widget_id, &new_version, force_downgrade)?;

    // 在本機從 widget.wasm 編譯出 widget.cwasm（來源資料夾的 .cwasm 一律不使用）。
    // 編譯可能耗時數秒，在取得安裝鎖之前完成，鎖只包住檔案寫入與換版。
    let cwasm_bytes = precompile(&wasm_bytes).map_err(PackageError::Precompile)?;
    let cwasm_sha256 = sha256_hex(&cwasm_bytes);

    fs::create_dir_all(user_packages_root)?;
    let _lock = FileLock::acquire(
        &user_packages_root.join(INSTALL_LOCK_FILE),
        INSTALL_LOCK_TIMEOUT,
        INSTALL_LOCK_STALE_AFTER,
    )?;
    // 取得鎖後再檢查一次：等待期間另一個安裝可能已換上更新的版本（或另一個套件）
    check_destination_owner(&dest_dir, &widget_id)?;
    let previous_version = check_downgrade(&dest_dir, &widget_id, &new_version, force_downgrade)?;

    let staging_dir = user_packages_root.join(format!(".{widget_id}{STAGING_SUFFIX}"));
    let backup_dir = user_packages_root.join(format!(".{widget_id}{BACKUP_SUFFIX}"));
    if staging_dir.exists() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    fs::create_dir_all(&staging_dir)?;

    let staged = stage_compiled_package(
        &candidate,
        &staging_dir,
        &wasm_bytes,
        &cwasm_bytes,
        trust_store,
        &cwasm_sha256,
    );
    if let Err(err) = staged {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    if backup_dir.exists() {
        let _ = fs::remove_dir_all(&backup_dir);
    }
    let had_old = dest_dir.exists();
    if had_old {
        fs::rename(&dest_dir, &backup_dir)?;
    }

    if let Err(err) = fs::rename(&staging_dir, &dest_dir) {
        // 替換失敗自動回復備份
        if had_old && backup_dir.exists() {
            let _ = fs::rename(&backup_dir, &dest_dir);
        }
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(PackageError::Io(err));
    }

    if backup_dir.exists() {
        let _ = fs::remove_dir_all(&backup_dir);
    }

    Ok(InstallOutcome {
        widget_id,
        new_version,
        previous_version,
        installed_dir: dest_dir,
        cwasm_sha256,
    })
}

/// 檢查目標目錄現有版本；`force_downgrade == false` 時拒絕以較舊版本覆蓋。回傳現有版本。
fn check_downgrade(
    dest_dir: &Path,
    widget_id: &str,
    new_version: &Version,
    force_downgrade: bool,
) -> Result<Option<Version>, PackageError> {
    if !dest_dir.is_dir() {
        return Ok(None);
    }
    let Ok(existing) = load_package_dir(dest_dir, PackageSource::UserInstalled) else {
        return Ok(None);
    };
    if !force_downgrade && *new_version < existing.manifest.widget.version {
        return Err(PackageError::DowngradeRejected {
            id: widget_id.to_string(),
            installed: existing.manifest.widget.version,
            candidate: new_version.clone(),
        });
    }
    Ok(Some(existing.manifest.widget.version))
}

/// 把驗證過的來源與本機編譯產物寫入暫存目錄，並記錄本機信任雜湊。
fn stage_compiled_package(
    candidate: &WidgetPackageSource,
    staging_dir: &Path,
    wasm_bytes: &[u8],
    cwasm_bytes: &[u8],
    trust_store: &Path,
    cwasm_sha256: &str,
) -> Result<(), PackageError> {
    // 寫入解析與比對過的那份 Manifest 原文（不從來源資料夾重新複製）
    fs::write(
        staging_dir.join(PACKAGE_MANIFEST_FILE),
        candidate.manifest_raw.as_bytes(),
    )?;
    fs::write(staging_dir.join(PACKAGE_WASM_FILE), wasm_bytes)?;
    fs::write(staging_dir.join(PACKAGE_CWASM_FILE), cwasm_bytes)?;
    // 確保暫存區可完整通過驗證（且複製的 Manifest 與驗證時相同）
    let staged = load_package_dir(staging_dir, PackageSource::UserInstalled)?;
    if staged.manifest != candidate.manifest {
        return Err(PackageError::Incomplete(
            "manifest.toml changed while installing".to_string(),
        ));
    }
    // 記錄本機編譯產物與 Manifest 的雜湊（先於替換：替換失敗時多一筆無害的信任項目）
    record_local_trust(
        trust_store,
        candidate.id(),
        cwasm_sha256,
        &candidate.manifest_sha256,
    )?;
    Ok(())
}

/// 移除使用者獨立安裝的小工具套件目錄；若目錄存在並成功移除回傳 `true`。
///
/// # Errors
/// 檔案系統移除失敗時回傳 [`PackageError::Io`]。
pub fn uninstall_package(widget_id: &str, user_packages_root: &Path) -> Result<bool, PackageError> {
    if !is_plain_widget_dir_name(widget_id) {
        return Err(PackageError::Incomplete(format!(
            "invalid widget id for uninstall: '{widget_id}'"
        )));
    }
    let target = user_packages_root.join(widget_id);
    if !target.is_dir() {
        return Ok(false);
    }
    let _lock = FileLock::acquire(
        &user_packages_root.join(INSTALL_LOCK_FILE),
        INSTALL_LOCK_TIMEOUT,
        INSTALL_LOCK_STALE_AFTER,
    )?;
    fs::remove_dir_all(&target)?;
    Ok(true)
}

/// 待刪除（可復原）的套件目錄名稱：`.<id>.removed`。以 `.` 開頭，探索時不會被當成套件。
fn staged_removal_dir(widget_id: &str, user_packages_root: &Path) -> PathBuf {
    user_packages_root.join(format!(".{widget_id}{REMOVED_SUFFIX}"))
}

fn check_plain_id(widget_id: &str) -> Result<(), PackageError> {
    if is_plain_widget_dir_name(widget_id) {
        Ok(())
    } else {
        Err(PackageError::Incomplete(format!(
            "invalid widget id for removal: '{widget_id}'"
        )))
    }
}

/// 可復原的移除，第一步：把 `<id>` 改名為 `.<id>.removed`（小工具立即消失，但檔案仍在）。
///
/// 之後呼叫 [`restore_staged_removal`] 復原，或 [`finalize_staged_removal`] 真正刪除。
/// 目錄不存在時回傳 `false`。
///
/// # Errors
/// ID 不合法、等待安裝鎖逾時或改名失敗時回傳錯誤（失敗時套件保持原狀）。
pub fn stage_package_removal(
    widget_id: &str,
    user_packages_root: &Path,
) -> Result<bool, PackageError> {
    check_plain_id(widget_id)?;
    let target = user_packages_root.join(widget_id);
    if !target.is_dir() {
        return Ok(false);
    }
    let _lock = FileLock::acquire(
        &user_packages_root.join(INSTALL_LOCK_FILE),
        INSTALL_LOCK_TIMEOUT,
        INSTALL_LOCK_STALE_AFTER,
    )?;
    let staged = staged_removal_dir(widget_id, user_packages_root);
    if staged.exists() {
        fs::remove_dir_all(&staged)?;
    }
    fs::rename(&target, &staged)?;
    Ok(true)
}

/// 復原 [`stage_package_removal`]：把 `.<id>.removed` 改回 `<id>`。
///
/// 沒有待刪除的目錄，或同 ID 已重新安裝（`<id>` 已存在）時不做任何事並回傳 `false`。
///
/// # Errors
/// ID 不合法、等待安裝鎖逾時或改名失敗時回傳錯誤。
pub fn restore_staged_removal(
    widget_id: &str,
    user_packages_root: &Path,
) -> Result<bool, PackageError> {
    check_plain_id(widget_id)?;
    let staged = staged_removal_dir(widget_id, user_packages_root);
    let target = user_packages_root.join(widget_id);
    if !staged.is_dir() || target.exists() {
        return Ok(false);
    }
    let _lock = FileLock::acquire(
        &user_packages_root.join(INSTALL_LOCK_FILE),
        INSTALL_LOCK_TIMEOUT,
        INSTALL_LOCK_STALE_AFTER,
    )?;
    fs::rename(&staged, &target)?;
    Ok(true)
}

/// 完成 [`stage_package_removal`]：刪除 `.<id>.removed`；目錄不存在時回傳 `false`。
///
/// # Errors
/// ID 不合法或刪除失敗時回傳錯誤。
pub fn finalize_staged_removal(
    widget_id: &str,
    user_packages_root: &Path,
) -> Result<bool, PackageError> {
    check_plain_id(widget_id)?;
    let staged = staged_removal_dir(widget_id, user_packages_root);
    if !staged.is_dir() {
        return Ok(false);
    }
    fs::remove_dir_all(&staged)?;
    Ok(true)
}

/// 列出上次結束前未完成刪除的套件 ID（`.<id>.removed`；例如程式被強制結束）。
///
/// 探索套件時**不會**自動清除這些目錄（否則復原視窗期間重新整理清單就會把檔案刪掉）；
/// 宿主應在啟動時呼叫本函式，再對每個 ID 呼叫 [`finalize_staged_removal`] 並清除其資料。
#[must_use]
pub fn pending_staged_removals(user_packages_root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(user_packages_root) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = name.strip_prefix('.')?.strip_suffix(REMOVED_SUFFIX)?;
            is_plain_widget_dir_name(id).then(|| id.to_string())
        })
        .collect();
    ids.sort();
    ids
}

/// 取得使用者預設獨立套件安裝根目錄（`%LOCALAPPDATA%\DeskKit\packages`）。
#[must_use]
pub fn default_user_packages_dir() -> PathBuf {
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        let trimmed = local_app_data.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("DeskKit").join("packages");
        }
    }
    PathBuf::from("packages")
}

/// 取得每個小工具獨立設定檔儲存根目錄（`%LOCALAPPDATA%\DeskKit\configs`）。
#[must_use]
pub fn default_widget_configs_dir() -> PathBuf {
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        let trimmed = local_app_data.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("DeskKit").join("configs");
        }
    }
    PathBuf::from("configs")
}

pub use crate::widget_config::{
    ConfigLoadOutcome, LoadedWidgetConfig, connection_settings, load_widget_config,
    load_widget_config_state, save_user_edited_widget_config, save_widget_config,
};

/// 將單一小工具的設定鍵值對序列化為傳給 `on_init` / `on_config_changed` 的純文字 `key=value` 格式。
#[must_use]
pub fn serialize_config_kv(values: &BTreeMap<String, String>) -> String {
    let mut lines: Vec<String> = Vec::with_capacity(values.len());
    for (k, v) in values {
        if k == "notes_raw" {
            // 便條小工具歷史行內容直接附帶
            if !v.is_empty() {
                lines.push(v.clone());
            }
        } else {
            lines.push(format!("{k}={v}"));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::trust::TrustedArtifacts;

    /// 測試用「編譯器」：輸出可辨識的假 `.cwasm`（真實編譯由 `deskkit-runtime` 的整合測試涵蓋）。
    #[allow(clippy::unnecessary_wraps)] // 簽章需符合 `PrecompileFn`
    fn fake_precompile(wasm: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = b"local-cwasm:".to_vec();
        out.extend_from_slice(wasm);
        Ok(out)
    }

    fn no_digests() -> ExpectedSourceDigests {
        ExpectedSourceDigests::default()
    }

    fn write_sample_package(dir: &Path, id: &str, version: &str) {
        write_sample_package_with_host(dir, id, version, "0.1.0");
    }

    fn write_sample_package_with_host(dir: &Path, id: &str, version: &str, min_host: &str) {
        fs::create_dir_all(dir).expect("mkdir pkg");
        let wit = crate::host_wit_version();
        let manifest = format!(
            r##"
[widget]
id = "{id}"
name = "測試小工具"
version = "{version}"
min_host_version = "{min_host}"
wit_version = "{wit}"
sizes = ["small_2x2", "medium_4x2"]
default_size = "small_2x2"
description = "測試用獨立套件"
author = "DeskKit Test"
accent_color = "#0A84FF"

[permissions]
telemetry = []

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 60000

[[config]]
key = "use_24h"
label = "24 小時制"
type = "bool"
default = "true"
"##
        );
        fs::write(dir.join(PACKAGE_MANIFEST_FILE), manifest).expect("write manifest");
        fs::write(dir.join(PACKAGE_WASM_FILE), format!("wasm:{id}@{version}")).expect("write wasm");
        // 模擬別人電腦上產生（或偽造）的 .cwasm：安裝時必須被忽略
        fs::write(dir.join(PACKAGE_CWASM_FILE), b"forged-native-code").expect("write cwasm");
    }

    #[test]
    fn discovers_packages_and_prefers_higher_semver_user_upgrade() {
        let root = std::env::temp_dir().join("deskkit_pkg_registry_test");
        let _ = fs::remove_dir_all(&root);
        let bundled = root.join("bundled");
        let user = root.join("user");

        write_sample_package(
            &bundled.join("com.example.demo"),
            "com.example.demo",
            "0.1.0",
        );
        write_sample_package(&user.join("com.example.demo"), "com.example.demo", "0.2.0");

        let reg = PackageRegistry::discover(&[
            (bundled, PackageSource::Bundled),
            (user, PackageSource::UserInstalled),
        ]);
        assert_eq!(reg.len(), 1);
        let pkg = reg.get("com.example.demo").expect("found demo pkg");
        assert_eq!(pkg.version(), &Version::new(0, 2, 0));
        assert_eq!(pkg.source, PackageSource::UserInstalled);
        assert_eq!(pkg.manifest.config.len(), 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn removed_bundled_packages_are_hidden_but_user_installs_survive() {
        let root = std::env::temp_dir().join("deskkit_pkg_removed_bundled_test");
        let _ = fs::remove_dir_all(&root);
        let bundled = root.join("bundled");
        let user = root.join("user");
        write_sample_package(&bundled.join("com.example.a"), "com.example.a", "0.3.0");
        write_sample_package(&bundled.join("com.example.b"), "com.example.b", "0.1.0");
        // 同一 ID 另有較舊的使用者安裝版本
        write_sample_package(&user.join("com.example.a"), "com.example.a", "0.2.0");
        write_sample_package(&user.join("com.example.c"), "com.example.c", "1.0.0");
        let dirs = [
            (user, PackageSource::UserInstalled),
            (bundled, PackageSource::Bundled),
        ];

        let all = PackageRegistry::discover_installed(&dirs, &[], &[]);
        assert_eq!(all.len(), 3);
        assert_eq!(all.available().count(), 0);
        assert_eq!(
            all.get("com.example.a").map(|p| p.source),
            Some(PackageSource::Bundled)
        );

        let removed = vec!["com.example.a".to_string(), "com.example.b".to_string()];
        let reg = PackageRegistry::discover_installed(&dirs, &removed, &[]);
        // 可以安裝的只有 b：a 已有使用者安裝的版本
        let available: Vec<_> = reg.available().map(|(p, s)| (p.id(), s)).collect();
        assert_eq!(available, [("com.example.b", BundledState::Removed)]);
        assert!(reg.get_or_available("com.example.b").is_some());
        // 內建 b 被隱藏；a 的內建版被隱藏後改用使用者安裝的 0.2.0；第三方 c 不受影響
        assert!(reg.get("com.example.b").is_none());
        let a = reg.get("com.example.a").expect("user copy of a");
        assert_eq!(a.source, PackageSource::UserInstalled);
        assert_eq!(a.version(), &Version::new(0, 2, 0));
        assert!(reg.get("com.example.c").is_some());
        // 清單寫了第三方 ID 也不會隱藏使用者安裝的套件
        let reg = PackageRegistry::discover_installed(&dirs, &["com.example.c".to_string()], &[]);
        assert!(reg.get("com.example.c").is_some());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_two_lists_decide_what_is_installed() {
        let (clock, home) = (
            "com.deskkit.time".to_string(),
            "com.deskkit.home".to_string(),
        );
        let none: &[String] = &[];
        let state = bundled_state;
        assert_eq!(state(&clock, none, none), BundledState::Installed);
        assert_eq!(
            state(&clock, std::slice::from_ref(&clock), none),
            BundledState::Removed
        );
        assert_eq!(state(&home, none, none), BundledState::New);
        assert_eq!(
            state(&home, none, std::slice::from_ref(&home)),
            BundledState::Installed
        );
        // 移除過的永遠優先，兩張清單矛盾時也一樣
        for id in [&clock, &home] {
            let both = std::slice::from_ref(id);
            assert_eq!(state(id, both, both), BundledState::Removed);
            assert_eq!(state(id, both, none), BundledState::Removed);
        }
        // 清單裡看不懂的 ID 不影響其他小工具
        let unknown = ["com.deskkit.future".to_string(), String::new()];
        assert_eq!(state(&clock, &unknown, &unknown), BundledState::Installed);
        assert_eq!(state(&home, &unknown, &unknown), BundledState::New);
    }

    #[test]
    fn optional_official_widgets_are_available_but_not_installed() {
        let root = std::env::temp_dir().join("deskkit_pkg_opt_in_test");
        let _ = fs::remove_dir_all(&root);
        for id in ["com.deskkit.home", "com.deskkit.time"] {
            write_sample_package(&root.join(id), id, "0.1.0");
        }
        let dirs = [(root.clone(), PackageSource::Bundled)];
        let home = ["com.deskkit.home".to_string()];
        let fresh = PackageRegistry::discover_installed(&dirs, &[], &[]);
        assert!(fresh.get("com.deskkit.home").is_none());
        assert_eq!(fresh.len(), 1);
        let available: Vec<_> = fresh.available().map(|(p, s)| (p.id(), s)).collect();
        assert_eq!(available, [("com.deskkit.home", BundledState::New)]);
        let added = PackageRegistry::discover_installed(&dirs, &[], &home);
        assert!(added.get("com.deskkit.home").is_some());
        assert_eq!(added.available().count(), 0);
        let removed = PackageRegistry::discover_installed(&dirs, &home, &home);
        assert!(removed.get("com.deskkit.home").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn installs_upgrades_rejects_downgrade_and_saves_isolated_widget_config() {
        let root = std::env::temp_dir().join("deskkit_pkg_lifecycle_test");
        let _ = fs::remove_dir_all(&root);
        let src_v1 = root.join("src_v1");
        let src_v2 = root.join("src_v2");
        let user_root = root.join("installed");
        let cfg_root = root.join("configs");
        let trust = root.join("trusted-packages.sha256");

        write_sample_package(&src_v1, "com.example.clock", "1.0.0");
        write_sample_package(&src_v2, "com.example.clock", "1.2.0");

        // 全新安裝 v1.0.0
        let out1 = install_or_upgrade_package(
            &src_v1,
            &user_root,
            &trust,
            false,
            &no_digests(),
            &fake_precompile,
        )
        .expect("install v1");
        assert_eq!(out1.previous_version, None);
        assert_eq!(out1.new_version, Version::new(1, 0, 0));

        // 獨立升級至 v1.2.0
        let out2 = install_or_upgrade_package(
            &src_v2,
            &user_root,
            &trust,
            false,
            &no_digests(),
            &fake_precompile,
        )
        .expect("upgrade v2");
        assert_eq!(out2.previous_version, Some(Version::new(1, 0, 0)));
        assert_eq!(out2.new_version, Version::new(1, 2, 0));

        // 未指定 force 時拒絕降級
        let downgrade_err = install_or_upgrade_package(
            &src_v1,
            &user_root,
            &trust,
            false,
            &no_digests(),
            &fake_precompile,
        );
        assert!(matches!(
            downgrade_err,
            Err(PackageError::DowngradeRejected { .. })
        ));

        // 驗證獨立設定檔儲存與讀取
        let pkg = load_package_dir(&out2.installed_dir, PackageSource::UserInstalled)
            .expect("load installed");
        let mut vals = load_widget_config(&cfg_root, &pkg.manifest);
        assert_eq!(vals.get("use_24h").map(String::as_str), Some("true"));
        vals.insert("use_24h".to_string(), "false".to_string());
        save_widget_config(&cfg_root, pkg.id(), &vals).expect("save cfg");
        let reloaded = load_widget_config(&cfg_root, &pkg.manifest);
        assert_eq!(reloaded.get("use_24h").map(String::as_str), Some("false"));

        // 移除套件
        assert!(uninstall_package("com.example.clock", &user_root).expect("uninstall"));
        assert!(!uninstall_package("com.example.clock", &user_root).expect("already gone"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_recompiles_locally_and_never_copies_foreign_cwasm() {
        let root = std::env::temp_dir().join("deskkit_pkg_trust_install_test");
        let _ = fs::remove_dir_all(&root);
        let src = root.join("src");
        let user_root = root.join("installed");
        let trust = root.join("trusted-packages.sha256");
        write_sample_package(&src, "com.example.shared", "1.0.0");

        let out = install_or_upgrade_package(
            &src,
            &user_root,
            &trust,
            false,
            &no_digests(),
            &fake_precompile,
        )
        .expect("install");
        let installed_cwasm =
            fs::read(out.installed_dir.join(PACKAGE_CWASM_FILE)).expect("read installed cwasm");
        // 安裝結果是本機編譯產物，不是來源資料夾內偽造的 .cwasm
        assert_eq!(
            installed_cwasm,
            b"local-cwasm:wasm:com.example.shared@1.0.0"
        );
        assert_ne!(installed_cwasm, b"forged-native-code");
        assert!(out.installed_dir.join(PACKAGE_WASM_FILE).is_file());

        // 本機信任紀錄只包含本機編譯產物的雜湊
        let trusted = TrustedArtifacts::load_file(&trust);
        let manifest_sha =
            sha256_hex(&fs::read(out.installed_dir.join(PACKAGE_MANIFEST_FILE)).expect("manifest"));
        assert_eq!(out.cwasm_sha256, sha256_hex(&installed_cwasm));
        assert!(trusted.is_trusted("com.example.shared", &out.cwasm_sha256, &manifest_sha));
        assert!(!trusted.is_trusted(
            "com.example.shared",
            &sha256_hex(b"forged-native-code"),
            &manifest_sha
        ));

        // 預編譯失敗：不留下任何安裝結果或信任項目
        let failing = |_: &[u8]| -> Result<Vec<u8>, String> { Err("not a component".into()) };
        let src_bad = root.join("src_bad");
        write_sample_package(&src_bad, "com.example.broken", "1.0.0");
        assert!(matches!(
            install_or_upgrade_package(
                &src_bad,
                &user_root,
                &trust,
                false,
                &no_digests(),
                &failing
            ),
            Err(PackageError::Precompile(_))
        ));
        assert!(!user_root.join("com.example.broken").exists());
        assert_eq!(TrustedArtifacts::load_file(&trust).len(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_rejects_cwasm_only_packages() {
        let root = std::env::temp_dir().join("deskkit_pkg_cwasm_only_test");
        let _ = fs::remove_dir_all(&root);
        let src = root.join("src");
        write_sample_package(&src, "com.example.native", "1.0.0");
        fs::remove_file(src.join(PACKAGE_WASM_FILE)).expect("remove wasm");
        let trust = root.join("trusted-packages.sha256");

        let err = install_or_upgrade_package(
            &src,
            &root.join("installed"),
            &trust,
            false,
            &no_digests(),
            &fake_precompile,
        )
        .expect_err("cwasm-only package must be rejected");
        assert!(matches!(err, PackageError::Incomplete(_)));
        assert!(err.to_string().contains("never accepted"));
        assert!(!trust.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_and_discovery_reject_packages_requiring_newer_host() {
        let root = std::env::temp_dir().join("deskkit_pkg_host_version_test");
        let _ = fs::remove_dir_all(&root);
        let trust = root.join("trusted-packages.sha256");
        let future = root.join("src_future");
        write_sample_package_with_host(&future, "com.example.future", "2.0.0", "99.0.0");

        let err = install_or_upgrade_package(
            &future,
            &root.join("installed"),
            &trust,
            false,
            &no_digests(),
            &fake_precompile,
        )
        .expect_err("host too old");
        assert!(matches!(
            err,
            PackageError::Incompatible(CompatibilityError::HostTooOld { .. })
        ));
        assert!(err.to_string().contains("requires DeskKit 99.0.0"));

        // 探索：不相容的新版不參與挑選，較舊但相容的內建版本仍可使用，並記錄原因
        let bundled = root.join("bundled");
        let user = root.join("user");
        write_sample_package(&bundled.join("a"), "com.example.future", "1.0.0");
        write_sample_package_with_host(&user.join("a"), "com.example.future", "2.0.0", "99.0.0");
        let reg = PackageRegistry::discover(&[
            (user, PackageSource::UserInstalled),
            (bundled, PackageSource::Bundled),
        ]);
        assert_eq!(
            reg.get("com.example.future")
                .map(InstalledWidgetPackage::version),
            Some(&Version::new(1, 0, 0))
        );
        assert_eq!(reg.rejected().len(), 1);
        assert!(reg.rejected()[0].reason.contains("99.0.0"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reserved_prefix_matches_official_namespace_case_insensitively() {
        for id in [
            "com.deskkit.calendar",
            "com.deskkit.ai-usage",
            "COM.DeskKit.calendar",
            " com.deskkit.x ",
            "com.deskkit",
        ] {
            assert!(is_reserved_widget_id(id), "{id} must be reserved");
        }
        for id in [
            "com.example.calendar",
            "com.deskkitfan.calendar",
            "org.com.deskkit.calendar",
            "com.desk-kit.calendar",
        ] {
            assert!(!is_reserved_widget_id(id), "{id} must not be reserved");
        }
    }

    #[test]
    fn install_rejects_reserved_official_ids_without_side_effects() {
        let root = std::env::temp_dir().join("deskkit_pkg_reserved_install_test");
        let _ = fs::remove_dir_all(&root);
        let user_root = root.join("installed");
        let trust = root.join("trusted-packages.sha256");
        // 含大寫的 ID（例如 COM.DESKKIT.Calendar）在 Manifest 驗證就被拒絕，到不了這裡
        let upper = root.join("upper");
        write_sample_package(&upper, "COM.DESKKIT.Calendar", "9.9.9");
        assert!(matches!(
            install_or_upgrade_package(
                &upper,
                &user_root,
                &trust,
                true,
                &no_digests(),
                &fake_precompile
            ),
            Err(PackageError::Manifest(_))
        ));
        for (dir, id) in [
            ("calendar", "com.deskkit.calendar"),
            ("ai", "com.deskkit.ai-usage"),
        ] {
            let src = root.join(dir);
            write_sample_package(&src, id, "9.9.9");
            let err = install_or_upgrade_package(
                &src,
                &user_root,
                &trust,
                true,
                &no_digests(),
                &fake_precompile,
            )
            .expect_err("reserved id must be rejected");
            assert!(matches!(err, PackageError::ReservedId(ref got) if got == id));
            assert!(
                err.to_string()
                    .contains("reserved for official DeskKit widgets")
            );
            assert!(matches!(
                check_installable(&load_package_source_dir(&src).expect("source")),
                Err(PackageError::ReservedId(_))
            ));
        }
        // 沒有編譯、沒有寫入信任紀錄、沒有建立安裝目錄
        assert!(!trust.exists());
        assert!(!user_root.exists() || fs::read_dir(&user_root).expect("list").next().is_none());
        // 第三方 ID 不受影響
        let ok = root.join("ok");
        write_sample_package(&ok, "com.example.calendar", "1.0.0");
        assert!(
            install_or_upgrade_package(
                &ok,
                &user_root,
                &trust,
                false,
                &no_digests(),
                &fake_precompile
            )
            .is_ok()
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn discovery_rejects_user_installed_reserved_ids_but_keeps_bundled_official() {
        let root = std::env::temp_dir().join("deskkit_pkg_reserved_discovery_test");
        let _ = fs::remove_dir_all(&root);
        let bundled = root.join("bundled");
        let user = root.join("user");
        // 官方套件在內建目錄：正常載入
        write_sample_package(
            &bundled.join("com.deskkit.calendar"),
            "com.deskkit.calendar",
            "0.1.0",
        );
        // 有人把宣告官方 ID 的較新版本放進使用者套件目錄（例如手動複製）：必須被拒絕，不得蓋過官方版本
        write_sample_package(
            &user.join("com.deskkit.calendar"),
            "com.deskkit.calendar",
            "9.0.0",
        );
        write_sample_package(&user.join("fake-ai"), "com.deskkit.ai-usage", "1.0.0");
        // 大小寫變體在 Manifest 驗證就失敗，不會被載入
        write_sample_package(&user.join("upper-ai"), "Com.DeskKit.ai-usage", "1.0.0");
        let dirs = [
            (user, PackageSource::UserInstalled),
            (bundled, PackageSource::Bundled),
        ];
        for reg in [
            PackageRegistry::discover(&dirs),
            PackageRegistry::discover_installed(&dirs, &["com.deskkit.calendar".into()], &[]),
        ] {
            assert!(reg.get("Com.DeskKit.ai-usage").is_none());
            assert!(reg.get("com.deskkit.ai-usage").is_none());
            if let Some(cal) = reg.get("com.deskkit.calendar") {
                assert_eq!(cal.source, PackageSource::Bundled);
                assert_eq!(cal.version(), &Version::new(0, 1, 0));
            }
        }
        let reg = PackageRegistry::discover(&dirs);
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.rejected().len(), 2);
        assert!(
            reg.rejected()
                .iter()
                .all(|r| r.reason.contains("reserved for official DeskKit widgets"))
        );
        // 隱藏官方內建版本後，被拒絕的使用者副本也不會補上
        let hidden =
            PackageRegistry::discover_installed(&dirs, &["com.deskkit.calendar".into()], &[]);
        assert!(hidden.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    /// 更新後舊的官方套件資料夾還留在新的旁邊：只載入新的，舊檔案不刪除；沒有新套件時舊的照常可用。
    #[test]
    fn leftover_packages_replaced_by_a_merged_one_are_ignored() {
        let root = std::env::temp_dir().join("deskkit_pkg_superseded_test");
        let _ = fs::remove_dir_all(&root);
        let write = |id: &str, version: &str| write_sample_package(&root.join(id), id, version);
        write("com.deskkit.clock", "9.0.0");
        write("com.deskkit.pomodoro", "0.1.0");
        write("com.deskkit.time", "0.1.0");
        write("com.deskkit.weather", "0.1.0");
        write("com.example.clock", "0.1.0");
        // 舊套件多半也與新的宿主不相容：同樣不列為問題
        write_sample_package_with_host(
            &root.join("com.deskkit.calendar"),
            "com.deskkit.calendar",
            "0.1.0",
            "99.0.0",
        );
        let reg = PackageRegistry::discover(&[(root.clone(), PackageSource::Bundled)]);
        let ids: Vec<&str> = reg
            .all()
            .into_iter()
            .map(InstalledWidgetPackage::id)
            .collect();
        assert_eq!(
            ids,
            [
                "com.deskkit.pomodoro",
                "com.deskkit.time",
                "com.deskkit.weather",
                "com.example.clock"
            ]
        );
        assert_eq!(reg.rejected().len(), 0);
        assert!(
            root.join("com.deskkit.clock")
                .join("manifest.toml")
                .exists()
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn discovery_recovers_interrupted_upgrade_and_cleans_staging() {
        let root = std::env::temp_dir().join(format!("deskkit_pkg_recover_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let user = root.join("user");
        // 1. 換版做到一半：舊版已改名為 .bak，新版尚未就位 → 還原
        write_sample_package(
            &user.join(".com.example.half.bak"),
            "com.example.half",
            "1.0.0",
        );
        // 2. 新版已就位但備份沒清掉 → 刪除備份，保留新版
        write_sample_package(&user.join("com.example.done"), "com.example.done", "2.0.0");
        write_sample_package(
            &user.join(".com.example.done.bak"),
            "com.example.done",
            "1.0.0",
        );
        // 3. 未完成的暫存 → 刪除
        write_sample_package(
            &user.join(".com.example.new.staging"),
            "com.example.new",
            "1.0.0",
        );

        let reg = PackageRegistry::discover(&[(user.clone(), PackageSource::UserInstalled)]);
        assert_eq!(
            reg.get("com.example.half")
                .map(InstalledWidgetPackage::version),
            Some(&Version::new(1, 0, 0))
        );
        assert_eq!(
            reg.get("com.example.done")
                .map(InstalledWidgetPackage::version),
            Some(&Version::new(2, 0, 0))
        );
        assert!(reg.get("com.example.new").is_none());
        assert!(
            user.join("com.example.half")
                .join(PACKAGE_MANIFEST_FILE)
                .is_file()
        );
        for leftover in [
            ".com.example.half.bak",
            ".com.example.done.bak",
            ".com.example.new.staging",
            INSTALL_LOCK_FILE,
        ] {
            assert!(!user.join(leftover).exists(), "{leftover} should be gone");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn staged_removal_can_be_restored_or_finalized() {
        let root = std::env::temp_dir().join(format!("deskkit_pkg_stage_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let user = root.join("user");
        let dirs = [(user.clone(), PackageSource::UserInstalled)];
        write_sample_package(&user.join("com.example.a"), "com.example.a", "1.0.0");
        assert!(stage_package_removal("../x", &user).is_err());
        assert!(!stage_package_removal("com.example.none", &user).expect("absent"));

        // 移除後立即從探索結果消失，且探索（含殘留復原）不會刪掉待刪除目錄
        assert!(stage_package_removal("com.example.a", &user).expect("stage"));
        assert!(
            PackageRegistry::discover(&dirs)
                .get("com.example.a")
                .is_none()
        );
        assert!(user.join(".com.example.a.removed").is_dir());
        assert_eq!(pending_staged_removals(&user), ["com.example.a"]);

        // 復原
        assert!(restore_staged_removal("com.example.a", &user).expect("restore"));
        assert!(
            PackageRegistry::discover(&dirs)
                .get("com.example.a")
                .is_some()
        );
        assert_eq!(pending_staged_removals(&user), Vec::<String>::new());
        assert!(!restore_staged_removal("com.example.a", &user).expect("nothing to restore"));

        // 真正刪除
        assert!(stage_package_removal("com.example.a", &user).expect("stage again"));
        assert!(finalize_staged_removal("com.example.a", &user).expect("finalize"));
        assert!(!user.join(".com.example.a.removed").exists());
        assert!(!user.join("com.example.a").exists());
        assert!(!finalize_staged_removal("com.example.a", &user).expect("already gone"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn config_save_replaces_existing_file_atomically() {
        let root = std::env::temp_dir().join(format!("deskkit_pkg_cfg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut values = BTreeMap::new();
        values.insert("k".to_string(), "1".to_string());
        save_widget_config(&root, "com.example.cfg", &values).expect("first");
        values.insert("k".to_string(), "2".to_string());
        save_widget_config(&root, "com.example.cfg", &values).expect("overwrite");
        let raw = fs::read_to_string(root.join("com.example.cfg.toml")).expect("read");
        assert!(raw.contains("k = \"2\""), "{raw}");
        assert!(!root.join("com.example.cfg.toml.tmp").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn installed_package_records_manifest_digest_in_trust() {
        let root = std::env::temp_dir().join(format!("deskkit_pkg_mtrust_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let src = root.join("src");
        let user_root = root.join("installed");
        let trust = root.join("trusted-packages.sha256");
        write_sample_package(&src, "com.example.bound", "1.0.0");
        let out = install_or_upgrade_package(
            &src,
            &user_root,
            &trust,
            false,
            &no_digests(),
            &fake_precompile,
        )
        .expect("install");
        let installed =
            load_package_dir(&out.installed_dir, PackageSource::UserInstalled).expect("load");
        let trusted = TrustedArtifacts::load_file(&trust);
        assert!(trusted.is_trusted(
            "com.example.bound",
            &out.cwasm_sha256,
            &installed.manifest_sha256
        ));
        // 安裝後改寫 Manifest（偷加權限）：重新探索得到的雜湊不再受信任
        let manifest_path = out.installed_dir.join(PACKAGE_MANIFEST_FILE);
        let raw = fs::read_to_string(&manifest_path).expect("raw");
        fs::write(
            &manifest_path,
            raw.replace("telemetry = []", "telemetry = [\"cpu.utility\"]"),
        )
        .expect("tamper");
        let tampered =
            load_package_dir(&out.installed_dir, PackageSource::UserInstalled).expect("load");
        assert_ne!(tampered.manifest_sha256, installed.manifest_sha256);
        assert!(!trusted.is_trusted(
            "com.example.bound",
            &out.cwasm_sha256,
            &tampered.manifest_sha256
        ));
        assert!(!user_root.join(INSTALL_LOCK_FILE).exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn load_time_check_rejects_user_installed_reserved_ids_only() {
        let root = std::env::temp_dir().join("deskkit_pkg_reserved_load_test");
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("pkg");
        write_sample_package(&dir, "com.deskkit.calendar", "1.0.0");
        let user = load_package_dir(&dir, PackageSource::UserInstalled).expect("load");
        assert!(matches!(
            user.check_source_allowed(),
            Err(PackageError::ReservedId(_))
        ));
        let bundled = load_package_dir(&dir, PackageSource::Bundled).expect("load");
        assert!(bundled.check_source_allowed().is_ok());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_verifies_reviewed_digests_and_rejects_swapped_files() {
        let root = std::env::temp_dir().join("deskkit_pkg_digest_test");
        let _ = fs::remove_dir_all(&root);
        let src = root.join("src");
        let user_root = root.join("installed");
        let trust = root.join("trusted-packages.sha256");
        write_sample_package(&src, "com.example.digest", "1.0.0");

        // 使用者同意時看到的內容
        let candidate = load_package_source_dir(&src).expect("source");
        let reviewed = ExpectedSourceDigests::of_source(&candidate).expect("digests");
        assert_eq!(
            reviewed.manifest_sha256.as_deref(),
            Some(sha256_hex(&fs::read(src.join(PACKAGE_MANIFEST_FILE)).expect("raw")).as_str())
        );

        // 同意後 widget.wasm 被替換：拒絕，且不留下任何安裝結果或信任項目
        fs::write(src.join(PACKAGE_WASM_FILE), b"swapped wasm").expect("swap wasm");
        let err = install_or_upgrade_package(
            &src,
            &user_root,
            &trust,
            false,
            &reviewed,
            &fake_precompile,
        )
        .expect_err("swapped wasm must be rejected");
        assert!(matches!(
            err,
            PackageError::DigestMismatch {
                file: PACKAGE_WASM_FILE,
                ..
            }
        ));
        assert!(!user_root.join("com.example.digest").exists());
        assert!(!trust.exists());

        // 還原 wasm，但同意後 manifest.toml 被改（例如偷加權限）：同樣拒絕
        fs::write(src.join(PACKAGE_WASM_FILE), "wasm:com.example.digest@1.0.0")
            .expect("restore wasm");
        let raw = fs::read_to_string(src.join(PACKAGE_MANIFEST_FILE)).expect("raw");
        fs::write(
            src.join(PACKAGE_MANIFEST_FILE),
            raw.replace("telemetry = []", "telemetry = [\"cpu.utility\"]"),
        )
        .expect("tamper manifest");
        let err = install_or_upgrade_package(
            &src,
            &user_root,
            &trust,
            false,
            &reviewed,
            &fake_precompile,
        )
        .expect_err("changed manifest must be rejected");
        assert!(matches!(
            err,
            PackageError::DigestMismatch {
                file: PACKAGE_MANIFEST_FILE,
                ..
            }
        ));
        assert!(err.to_string().contains("changed after it was reviewed"));
        assert!(!user_root.join("com.example.digest").exists());

        // 內容與同意時相同（指紋大小寫不拘）：安裝成功，安裝目錄內的 Manifest 與同意時逐位元相同
        fs::write(src.join(PACKAGE_MANIFEST_FILE), &raw).expect("restore manifest");
        let upper = ExpectedSourceDigests {
            manifest_sha256: reviewed
                .manifest_sha256
                .as_deref()
                .map(str::to_ascii_uppercase),
            wasm_sha256: reviewed.wasm_sha256.clone(),
        };
        let out =
            install_or_upgrade_package(&src, &user_root, &trust, false, &upper, &fake_precompile)
                .expect("matching digests install");
        assert_eq!(
            fs::read_to_string(out.installed_dir.join(PACKAGE_MANIFEST_FILE)).expect("installed"),
            raw
        );

        // 格式錯誤的指紋：拒絕（不會被當成「不檢查」）
        let malformed = ExpectedSourceDigests {
            manifest_sha256: Some("not-a-hash".into()),
            wasm_sha256: None,
        };
        assert!(matches!(
            install_or_upgrade_package(
                &src,
                &user_root,
                &trust,
                true,
                &malformed,
                &fake_precompile
            ),
            Err(PackageError::InvalidDigest(_))
        ));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn aliased_ids_cannot_replace_another_installed_package() {
        let root = std::env::temp_dir().join("deskkit_pkg_alias_test");
        let _ = fs::remove_dir_all(&root);
        let user_root = root.join("installed");
        let trust = root.join("trusted-packages.sha256");
        let victim_src = root.join("victim");
        write_sample_package(&victim_src, "com.example.victim", "1.0.0");
        install_or_upgrade_package(
            &victim_src,
            &user_root,
            &trust,
            false,
            &no_digests(),
            &fake_precompile,
        )
        .expect("install victim");
        let victim_dir = user_root.join("com.example.victim");
        let victim_manifest =
            fs::read_to_string(victim_dir.join(PACKAGE_MANIFEST_FILE)).expect("victim manifest");

        // 尾點、前導點、連續點：Manifest 驗證就拒絕，絕不會寫進受害者的資料夾
        for alias in [
            "com.example.victim.",
            ".com.example.victim",
            "com..example.victim",
        ] {
            let src = root.join("attacker");
            let _ = fs::remove_dir_all(&src);
            write_sample_package(&src, alias, "9.0.0");
            let err = install_or_upgrade_package(
                &src,
                &user_root,
                &trust,
                true,
                &no_digests(),
                &fake_precompile,
            )
            .expect_err(alias);
            assert!(matches!(err, PackageError::Manifest(_)), "{alias}: {err}");
        }
        assert_eq!(
            fs::read_to_string(victim_dir.join(PACKAGE_MANIFEST_FILE)).expect("still there"),
            victim_manifest
        );

        // 舊版宿主留下的別名安裝：資料夾名稱與其中 Manifest 的 ID 不同時，不允許換掉它
        let legacy = user_root.join("com.example.legacy");
        fs::create_dir_all(&legacy).expect("legacy dir");
        fs::write(
            legacy.join(PACKAGE_MANIFEST_FILE),
            "[widget]\nid = \"com.example.legacy.\"\n",
        )
        .expect("legacy manifest");
        let src = root.join("legacy-src");
        write_sample_package(&src, "com.example.legacy", "1.0.0");
        let err = install_or_upgrade_package(
            &src,
            &user_root,
            &trust,
            true,
            &no_digests(),
            &fake_precompile,
        )
        .expect_err("owned by another id");
        assert!(
            matches!(err, PackageError::DestinationOwnedByOther { ref existing, .. } if existing == "com.example.legacy."),
            "{err}"
        );
        assert!(legacy.join(PACKAGE_MANIFEST_FILE).is_file());

        // 移除與復原也套用同一套規則
        assert!(uninstall_package("com.example.victim.", &user_root).is_err());
        assert!(stage_package_removal("con.example", &user_root).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    /// 永遠不會成立的 `visible_when` 在安裝來源與已安裝套件載入時都要被拒絕。
    #[test]
    fn package_loading_rejects_impossible_visible_when() {
        let dir = std::env::temp_dir().join(format!("deskkit-visible-when-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        write_sample_package(&dir, "com.example.visibility", "1.0.0");
        let path = dir.join(PACKAGE_MANIFEST_FILE);
        let base = fs::read_to_string(&path).expect("read manifest");
        for (value, ok) in [("true", true), ("yes", false)] {
            let extra = format!(
                "\n[[config]]\nkey = \"dep\"\nlabel = \"D\"\nvisible_when = {{ key = \"use_24h\", equals = \"{value}\" }}\n"
            );
            fs::write(&path, format!("{base}{extra}")).expect("write manifest");
            let source = load_package_source_dir(&dir).map(|_| ());
            let installed = load_package_dir(&dir, PackageSource::UserInstalled).map(|_| ());
            for result in [source, installed] {
                match result {
                    Ok(()) => assert!(ok, "'{value}' must be rejected"),
                    Err(e) => assert!(!ok && e.to_string().contains("'yes'"), "{e}"),
                }
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
