//! 獨立小工具套件註冊表、原子化安裝/升級/移除與每小工具獨立設定檔儲存。
//!
//! 每個小工具皆為自包含獨立套件目錄：
//! ```text
//! <widget-id>/
//!   manifest.toml   # 套件中繼資料、SemVer 版本、權限宣告、[[config]] 與 [[actions]]
//!   widget.cwasm    # 預編譯 AOT WASM Component（零 JIT 毫秒啟動）
//! ```
//!
//! 每個小工具的個人化設定也完全獨立儲存於：
//! `%LOCALAPPDATA%\DeskKit\configs\<widget-id>.toml`（原子 `.tmp` 寫入）。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use semver::Version;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{ManifestError, WidgetManifest};

/// 套件內標準 Manifest 檔名。
pub const PACKAGE_MANIFEST_FILE: &str = "manifest.toml";
/// 套件內標準預編譯 WASM AOT 產物檔名。
pub const PACKAGE_CWASM_FILE: &str = "widget.cwasm";
/// 套件內選配的可攜式 WASM Component 原始檔名。
pub const PACKAGE_WASM_FILE: &str = "widget.wasm";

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
}

impl PackageRegistry {
    /// 從多個搜尋目錄掃描全部合法小工具套件。
    ///
    /// 若同一 `widget.id` 同時存在於多個目錄：
    /// 1. 較高 `SemVer` 版本優先（實現免更新主程式獨立升級）
    /// 2. 版本相同時，[`PackageSource::UserInstalled`] 優先於 [`PackageSource::Bundled`]
    #[must_use]
    pub fn discover(search_dirs: &[(PathBuf, PackageSource)]) -> Self {
        let mut packages: BTreeMap<String, InstalledWidgetPackage> = BTreeMap::new();

        for (root, source) in search_dirs {
            let Ok(entries) = fs::read_dir(root) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Ok(pkg) = load_package_dir(&path, *source) else {
                    continue;
                };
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

        Self { packages }
    }

    /// 探索套件，並略過使用者已移除的**內建**套件（`removed_bundled`）。
    ///
    /// 內建套件的檔案隨主程式發行，無法也不應從安裝目錄刪除；「移除」改以隱藏清單實作。
    /// 過濾在挑選版本之前進行：同一 ID 若另有使用者自行安裝的套件，仍會正常出現。
    #[must_use]
    pub fn discover_excluding_bundled(
        search_dirs: &[(PathBuf, PackageSource)],
        removed_bundled: &[String],
    ) -> Self {
        let mut registry = Self::discover(search_dirs);
        if removed_bundled.is_empty() {
            return registry;
        }
        registry.packages.retain(|id, pkg| {
            pkg.source != PackageSource::Bundled || !removed_bundled.iter().any(|r| r == id)
        });
        // 被隱藏的內建套件若有較舊的使用者安裝版本，改用該版本
        let user_dirs: Vec<(PathBuf, PackageSource)> = search_dirs
            .iter()
            .filter(|(_, source)| *source == PackageSource::UserInstalled)
            .cloned()
            .collect();
        for (id, pkg) in Self::discover(&user_dirs).packages {
            registry.packages.entry(id).or_insert(pkg);
        }
        registry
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

/// 載入並驗證單一小工具套件目錄（檢查 `manifest.toml` 與 `widget.cwasm`）。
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
    let raw = fs::read_to_string(&manifest_path)?;
    let manifest = WidgetManifest::from_toml_str(&raw)?;
    Ok(InstalledWidgetPackage {
        manifest,
        package_dir: dir.to_path_buf(),
        cwasm_path,
        source,
    })
}

/// 原子化安裝或獨立升級小工具套件至使用者套件目錄（`user_packages_root/<widget-id>/`）。
///
/// - 先完整驗證來源套件之 `manifest.toml` 與 `widget.cwasm`
/// - 若目標已存在較新版本且 `force_downgrade == false`，拒絕降級
/// - 先複製到 `.staging` 暫存目錄，再原子替換（失敗時自動回復舊版 `.bak`）
///
/// # Errors
/// 來源套件不完整、Manifest 無效、版本降級被拒或 I/O 失敗時回傳 [`PackageError`]。
pub fn install_or_upgrade_package(
    source_dir: &Path,
    user_packages_root: &Path,
    force_downgrade: bool,
) -> Result<InstallOutcome, PackageError> {
    let candidate = load_package_dir(source_dir, PackageSource::UserInstalled)?;
    let widget_id = candidate.manifest.widget.id.clone();
    let new_version = candidate.manifest.widget.version.clone();

    fs::create_dir_all(user_packages_root)?;
    let dest_dir = user_packages_root.join(&widget_id);

    let previous_version = if dest_dir.is_dir() {
        if let Ok(existing) = load_package_dir(&dest_dir, PackageSource::UserInstalled) {
            if !force_downgrade && new_version < existing.manifest.widget.version {
                return Err(PackageError::DowngradeRejected {
                    id: widget_id,
                    installed: existing.manifest.widget.version,
                    candidate: new_version,
                });
            }
            Some(existing.manifest.widget.version)
        } else {
            None
        }
    } else {
        None
    };

    let staging_dir = user_packages_root.join(format!(".{widget_id}.staging"));
    let backup_dir = user_packages_root.join(format!(".{widget_id}.bak"));
    if staging_dir.exists() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    fs::create_dir_all(&staging_dir)?;

    // 複製必要檔案與選配 widget.wasm
    fs::copy(
        source_dir.join(PACKAGE_MANIFEST_FILE),
        staging_dir.join(PACKAGE_MANIFEST_FILE),
    )?;
    fs::copy(
        source_dir.join(PACKAGE_CWASM_FILE),
        staging_dir.join(PACKAGE_CWASM_FILE),
    )?;
    let optional_wasm = source_dir.join(PACKAGE_WASM_FILE);
    if optional_wasm.is_file() {
        let _ = fs::copy(optional_wasm, staging_dir.join(PACKAGE_WASM_FILE));
    }

    // 確保暫存區可完整通過驗證
    let _ = load_package_dir(&staging_dir, PackageSource::UserInstalled)?;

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
    })
}

/// 移除使用者獨立安裝的小工具套件目錄；若目錄存在並成功移除回傳 `true`。
///
/// # Errors
/// 檔案系統移除失敗時回傳 [`PackageError::Io`]。
pub fn uninstall_package(widget_id: &str, user_packages_root: &Path) -> Result<bool, PackageError> {
    if widget_id.is_empty()
        || widget_id.contains('/')
        || widget_id.contains('\\')
        || widget_id.contains("..")
    {
        return Err(PackageError::Incomplete(format!(
            "invalid widget id for uninstall: '{widget_id}'"
        )));
    }
    let target = user_packages_root.join(widget_id);
    if !target.is_dir() {
        return Ok(false);
    }
    fs::remove_dir_all(&target)?;
    Ok(true)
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

/// 單一小工具獨立設定檔結構（序列化為 `<configs_dir>/<widget-id>.toml`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedWidgetConfigFile {
    #[serde(default)]
    values: BTreeMap<String, String>,
}

/// 讀取指定小工具的獨立設定檔，並自動補齊 `manifest.config` 中新增的預設鍵值（確保升級後向後相容）。
#[must_use]
pub fn load_widget_config(
    configs_root: &Path,
    manifest: &WidgetManifest,
) -> BTreeMap<String, String> {
    let mut merged = manifest.default_config_map();
    let path = configs_root.join(format!("{}.toml", manifest.widget.id));
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(parsed) = toml::from_str::<PersistedWidgetConfigFile>(&raw) {
            for (k, v) in parsed.values {
                merged.insert(k, v);
            }
        }
    }
    merged
}

/// 以原子寫入（`.tmp` 替換）儲存單一小工具的獨立設定檔 `<configs_dir>/<widget-id>.toml`。
///
/// # Errors
/// 序列化或檔案系統寫入失敗時回傳 [`PackageError`]。
pub fn save_widget_config(
    configs_root: &Path,
    widget_id: &str,
    values: &BTreeMap<String, String>,
) -> Result<(), PackageError> {
    fs::create_dir_all(configs_root)?;
    let path = configs_root.join(format!("{widget_id}.toml"));
    let tmp = configs_root.join(format!("{widget_id}.toml.tmp"));
    let payload = PersistedWidgetConfigFile {
        values: values.clone(),
    };
    let serialized = toml::to_string_pretty(&payload)
        .map_err(|e| PackageError::Incomplete(format!("serialize widget config: {e}")))?;
    fs::write(&tmp, serialized)?;
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    fs::rename(&tmp, &path)?;
    Ok(())
}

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

    fn write_sample_package(dir: &Path, id: &str, version: &str) {
        fs::create_dir_all(dir).expect("mkdir pkg");
        let manifest = format!(
            r##"
[widget]
id = "{id}"
name = "測試小工具"
version = "{version}"
min_host_version = "0.1.0"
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
        fs::write(dir.join(PACKAGE_CWASM_FILE), b"dummy-cwasm-payload").expect("write cwasm");
    }

    #[test]
    fn discovers_packages_and_prefers_higher_semver_user_upgrade() {
        let root = std::env::temp_dir().join("deskkit_pkg_registry_test");
        let _ = fs::remove_dir_all(&root);
        let bundled = root.join("bundled");
        let user = root.join("user");

        write_sample_package(
            &bundled.join("com.deskkit.demo"),
            "com.deskkit.demo",
            "0.1.0",
        );
        write_sample_package(&user.join("com.deskkit.demo"), "com.deskkit.demo", "0.2.0");

        let reg = PackageRegistry::discover(&[
            (bundled, PackageSource::Bundled),
            (user, PackageSource::UserInstalled),
        ]);
        assert_eq!(reg.len(), 1);
        let pkg = reg.get("com.deskkit.demo").expect("found demo pkg");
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
        write_sample_package(&bundled.join("com.deskkit.a"), "com.deskkit.a", "0.3.0");
        write_sample_package(&bundled.join("com.deskkit.b"), "com.deskkit.b", "0.1.0");
        // 同一 ID 另有較舊的使用者安裝版本
        write_sample_package(&user.join("com.deskkit.a"), "com.deskkit.a", "0.2.0");
        write_sample_package(&user.join("com.example.c"), "com.example.c", "1.0.0");
        let dirs = [
            (user, PackageSource::UserInstalled),
            (bundled, PackageSource::Bundled),
        ];

        let all = PackageRegistry::discover_excluding_bundled(&dirs, &[]);
        assert_eq!(all.len(), 3);
        assert_eq!(
            all.get("com.deskkit.a").map(|p| p.source),
            Some(PackageSource::Bundled)
        );

        let removed = vec!["com.deskkit.a".to_string(), "com.deskkit.b".to_string()];
        let reg = PackageRegistry::discover_excluding_bundled(&dirs, &removed);
        // 內建 b 被隱藏；a 的內建版被隱藏後改用使用者安裝的 0.2.0；第三方 c 不受影響
        assert!(reg.get("com.deskkit.b").is_none());
        let a = reg.get("com.deskkit.a").expect("user copy of a");
        assert_eq!(a.source, PackageSource::UserInstalled);
        assert_eq!(a.version(), &Version::new(0, 2, 0));
        assert!(reg.get("com.example.c").is_some());
        // 清單寫了第三方 ID 也不會隱藏使用者安裝的套件
        let reg =
            PackageRegistry::discover_excluding_bundled(&dirs, &["com.example.c".to_string()]);
        assert!(reg.get("com.example.c").is_some());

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

        write_sample_package(&src_v1, "com.example.clock", "1.0.0");
        write_sample_package(&src_v2, "com.example.clock", "1.2.0");

        // 全新安裝 v1.0.0
        let out1 = install_or_upgrade_package(&src_v1, &user_root, false).expect("install v1");
        assert_eq!(out1.previous_version, None);
        assert_eq!(out1.new_version, Version::new(1, 0, 0));

        // 獨立升級至 v1.2.0
        let out2 = install_or_upgrade_package(&src_v2, &user_root, false).expect("upgrade v2");
        assert_eq!(out2.previous_version, Some(Version::new(1, 0, 0)));
        assert_eq!(out2.new_version, Version::new(1, 2, 0));

        // 未指定 force 時拒絕降級
        let downgrade_err = install_or_upgrade_package(&src_v1, &user_root, false);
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
}
