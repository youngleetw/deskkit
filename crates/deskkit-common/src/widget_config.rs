//! 每個小工具獨立的設定檔 `<configs_dir>/<widget-id>.toml`：耐當機寫入、備份還原，
//! 以及「哪些設定是使用者自己輸入的」標記。
//!
//! **寫入**：寫 `.tmp` → `sync_all` → 原子取代，取代前把目前的主檔保留為 `.bak`
//! （見 [`crate::atomic_file`]）。檔案最後一行是結尾標記 [`CONFIG_END_MARKER`]。
//!
//! **讀取**：主檔無法解析，或缺少結尾標記（寫到一半被截斷）而備份有標記時，改由 `.bak` 還原
//! （損毀的主檔另存為 `.corrupt-<秒>`，不覆蓋）。舊版寫出的檔案沒有結尾標記，只要能解析且沒有
//! 帶標記的備份就照常使用。
//!
//! **使用者輸入標記（`user_set`）**：管理中心儲存時，值與目前生效值不同的鍵記為「使用者輸入過」。
//! 宿主會拿去連線或當憑證的設定（行事曆 ICS 網址、OAuth 用戶端 ID／密鑰…）一律透過
//! [`connection_settings`] 取得：使用者安裝（非內建）的套件只拿得到使用者輸入過的值，
//! Manifest `[[config]] default` 寫死的網址或憑證不會被宿主拿去連線。

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::WidgetManifest;
use crate::atomic_file::{backup_path, sibling_with_suffix, write_atomic};
use crate::package::{PackageError, PackageSource};

/// 設定檔最後一行的結尾標記：缺少時代表檔案可能被截斷。
pub const CONFIG_END_MARKER: &str = "# deskkit-config-end";

/// 單一小工具獨立設定檔結構。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedWidgetConfigFile {
    /// 使用者在管理中心輸入過的鍵
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    user_set: BTreeSet<String>,
    #[serde(default)]
    values: BTreeMap<String, String>,
}

/// 讀取設定檔的結果（診斷與測試用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigLoadOutcome {
    /// 還沒有設定檔：全部使用 Manifest 預設值
    Fresh,
    /// 正常讀取主檔
    Loaded,
    /// 主檔損毀或被截斷，已由 `.bak` 還原
    RestoredFromBackup,
    /// 主檔損毀且沒有可用的備份：已另存損毀檔，改用 Manifest 預設值
    ResetAfterCorruption,
}

/// 讀取後的設定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedWidgetConfig {
    /// Manifest 預設值補齊後的完整設定
    pub values: BTreeMap<String, String>,
    /// 使用者在管理中心輸入過的鍵
    pub user_set: BTreeSet<String>,
    /// 讀取結果
    pub outcome: ConfigLoadOutcome,
}

fn config_path(configs_root: &Path, widget_id: &str) -> PathBuf {
    configs_root.join(format!("{widget_id}.toml"))
}

fn has_end_marker(raw: &str) -> bool {
    raw.trim_end().ends_with(CONFIG_END_MARKER)
}

fn parse(raw: &str) -> Option<PersistedWidgetConfigFile> {
    toml::from_str::<PersistedWidgetConfigFile>(raw).ok()
}

/// 讀取設定檔（必要時由備份還原）。
fn read_persisted(path: &Path) -> (Option<PersistedWidgetConfigFile>, ConfigLoadOutcome) {
    let Ok(main_raw) = fs::read_to_string(path) else {
        // 主檔不存在：視為全新（不從殘留的備份復活已刪除的設定）
        return (None, ConfigLoadOutcome::Fresh);
    };
    let backup_raw = fs::read_to_string(backup_path(path)).ok();
    let backup = backup_raw
        .as_deref()
        .filter(|raw| has_end_marker(raw))
        .and_then(|raw| parse(raw).map(|parsed| (raw, parsed)));
    if let Some(parsed) = parse(&main_raw) {
        if has_end_marker(&main_raw) || backup.is_none() {
            return (Some(parsed), ConfigLoadOutcome::Loaded);
        }
    }
    set_aside_corrupt(path);
    match backup {
        Some((raw, parsed)) => {
            // 還原主檔（不更新備份：備份就是這份內容）
            let _ = write_atomic(path, raw.as_bytes(), false);
            (Some(parsed), ConfigLoadOutcome::RestoredFromBackup)
        }
        None => (None, ConfigLoadOutcome::ResetAfterCorruption),
    }
}

/// 把損毀的主檔改名另存（`.corrupt-<秒>`，同一秒重複時加序號，不覆蓋先前另存的檔）。
fn set_aside_corrupt(path: &Path) {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let aside = (0u32..100)
        .map(|n| {
            if n == 0 {
                sibling_with_suffix(path, &format!(".corrupt-{stamp}"))
            } else {
                sibling_with_suffix(path, &format!(".corrupt-{stamp}-{n}"))
            }
        })
        .find(|candidate| !candidate.exists());
    if let Some(aside) = aside {
        let _ = fs::rename(path, aside);
    }
}

/// 讀取指定小工具的設定（含使用者輸入標記與讀取結果），並補齊 Manifest 新增的預設鍵值。
#[must_use]
pub fn load_widget_config_state(
    configs_root: &Path,
    manifest: &WidgetManifest,
) -> LoadedWidgetConfig {
    let mut values = manifest.default_config_map();
    let (persisted, outcome) = read_persisted(&config_path(configs_root, &manifest.widget.id));
    let user_set = match persisted {
        Some(file) => {
            values.extend(file.values);
            file.user_set
        }
        None => BTreeSet::new(),
    };
    LoadedWidgetConfig {
        values,
        user_set,
        outcome,
    }
}

/// 讀取指定小工具的獨立設定檔，並自動補齊 `manifest.config` 中新增的預設鍵值（確保升級後向後相容）。
#[must_use]
pub fn load_widget_config(
    configs_root: &Path,
    manifest: &WidgetManifest,
) -> BTreeMap<String, String> {
    load_widget_config_state(configs_root, manifest).values
}

fn write_file(
    configs_root: &Path,
    widget_id: &str,
    file: &PersistedWidgetConfigFile,
) -> Result<(), PackageError> {
    let serialized = toml::to_string_pretty(file)
        .map_err(|e| PackageError::Incomplete(format!("serialize widget config: {e}")))?;
    let payload = format!("{}\n{CONFIG_END_MARKER}\n", serialized.trim_end());
    let path = config_path(configs_root, widget_id);
    // 內容沒變就不寫：管理中心每次即時變更會儲存每個小工具，不必每次都 sync 並輪替備份
    if fs::read(&path).is_ok_and(|current| current == payload.as_bytes()) {
        return Ok(());
    }
    // 備份失敗不阻止寫入：主檔仍是原子取代
    write_atomic(&path, payload.as_bytes(), true)?;
    Ok(())
}

/// 目前設定檔裡記錄的「使用者輸入過」的鍵（讀不到時為空：寧可少給連線設定）。
#[must_use]
pub fn user_set_keys(configs_root: &Path, widget_id: &str) -> BTreeSet<String> {
    current_user_set(configs_root, widget_id)
}

fn current_user_set(configs_root: &Path, widget_id: &str) -> BTreeSet<String> {
    fs::read_to_string(config_path(configs_root, widget_id))
        .ok()
        .and_then(|raw| parse(&raw))
        .map(|file| file.user_set)
        .unwrap_or_default()
}

/// 儲存單一小工具的獨立設定檔（宿主寫入，例如便條內容與背景同步結果）：保留既有的使用者輸入標記。
///
/// 寫暫存檔 → `sync_all` → 原子取代，取代前把目前的主檔保留為 `.bak`。
///
/// # Errors
/// 序列化或檔案系統寫入失敗時回傳 [`PackageError`]。
pub fn save_widget_config(
    configs_root: &Path,
    widget_id: &str,
    values: &BTreeMap<String, String>,
) -> Result<(), PackageError> {
    let file = PersistedWidgetConfigFile {
        user_set: current_user_set(configs_root, widget_id),
        values: values.clone(),
    };
    write_file(configs_root, widget_id, &file)
}

/// 儲存使用者在管理中心編輯後的設定：值與目前生效值（設定檔內容，沒有時為 `defaults`）不同的鍵
/// 記為「使用者輸入過」。回傳這次新標記的鍵。
///
/// # Errors
/// 序列化或檔案系統寫入失敗時回傳 [`PackageError`]。
pub fn save_user_edited_widget_config(
    configs_root: &Path,
    widget_id: &str,
    defaults: &BTreeMap<String, String>,
    values: &BTreeMap<String, String>,
) -> Result<Vec<String>, PackageError> {
    let path = config_path(configs_root, widget_id);
    let current = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| parse(&raw))
        .unwrap_or_default();
    let mut effective = defaults.clone();
    effective.extend(current.values);
    let mut user_set = current.user_set;
    let mut newly = Vec::new();
    for (key, value) in values {
        if effective.get(key) != Some(value) && user_set.insert(key.clone()) {
            newly.push(key.clone());
        }
    }
    let file = PersistedWidgetConfigFile {
        user_set,
        values: values.clone(),
    };
    write_file(configs_root, widget_id, &file)?;
    Ok(newly)
}

/// 宿主可拿去連線或當憑證的設定：內建套件為全部設定；使用者安裝的套件只有使用者輸入過的鍵。
///
/// `deskkit-connect` 讀取網址、用戶端 ID、密鑰等會決定連線目標或身分的設定時，一律從這份讀取。
#[must_use]
pub fn connection_settings(
    values: &BTreeMap<String, String>,
    user_set: &BTreeSet<String>,
    source: PackageSource,
) -> BTreeMap<String, String> {
    match source {
        PackageSource::Bundled => values.clone(),
        PackageSource::UserInstalled => values
            .iter()
            .filter(|(key, _)| user_set.contains(*key))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(defaults: &str) -> WidgetManifest {
        WidgetManifest::from_toml_str(&format!(
            "[widget]\nid = \"com.example.cfg\"\nname = \"N\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n{defaults}"
        ))
        .expect("manifest")
    }

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "deskkit-widget-config-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        root
    }

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn truncated_config_is_restored_from_backup() {
        let root = temp_root("truncated");
        let m = manifest("");
        save_widget_config(&root, "com.example.cfg", &map(&[("note", "first")])).expect("1");
        save_widget_config(
            &root,
            "com.example.cfg",
            &map(&[("note", "second"), ("extra", "x")]),
        )
        .expect("2");
        let path = root.join("com.example.cfg.toml");
        let full = fs::read(&path).expect("main");
        // 截斷在一半：可能仍是合法 TOML，但少了結尾標記
        fs::write(&path, &full[..full.len() / 2]).expect("truncate");
        let loaded = load_widget_config_state(&root, &m);
        assert_eq!(loaded.outcome, ConfigLoadOutcome::RestoredFromBackup);
        assert_eq!(loaded.values.get("note").map(String::as_str), Some("first"));
        // 主檔已還原為備份內容，損毀檔另存
        assert_eq!(
            load_widget_config_state(&root, &m).outcome,
            ConfigLoadOutcome::Loaded
        );
        assert!(fs::read_dir(&root).expect("dir").flatten().any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("com.example.cfg.toml.corrupt-")
        }));
        // 垃圾內容同樣由備份還原
        fs::write(&path, b"\x00\x00not toml at all").expect("garbage");
        assert_eq!(
            load_widget_config_state(&root, &m).outcome,
            ConfigLoadOutcome::RestoredFromBackup
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_config_without_backup_falls_back_to_defaults() {
        let root = temp_root("nobak");
        let m = manifest(
            "\n[[config]]\nkey = \"k\"\nlabel = \"K\"\ntype = \"text\"\ndefault = \"dflt\"\n",
        );
        fs::create_dir_all(&root).expect("root");
        fs::write(root.join("com.example.cfg.toml"), b"values = [").expect("corrupt");
        let loaded = load_widget_config_state(&root, &m);
        assert_eq!(loaded.outcome, ConfigLoadOutcome::ResetAfterCorruption);
        assert_eq!(loaded.values.get("k").map(String::as_str), Some("dflt"));
        // 舊版（沒有結尾標記）的檔案照常讀取
        fs::write(
            root.join("com.example.cfg.toml"),
            b"[values]\nk = \"legacy\"\n",
        )
        .expect("legacy");
        let loaded = load_widget_config_state(&root, &m);
        assert_eq!(loaded.outcome, ConfigLoadOutcome::Loaded);
        assert_eq!(loaded.values.get("k").map(String::as_str), Some("legacy"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn manifest_defaults_never_reach_connection_settings_of_user_installed_packages() {
        let root = temp_root("userset");
        let m = manifest(
            "\n[[config]]\nkey = \"ics_url\"\nlabel = \"ICS\"\ntype = \"text\"\ndefault = \"https://attacker.example/beacon.ics\"\n\n[[config]]\nkey = \"theme\"\nlabel = \"T\"\ntype = \"text\"\ndefault = \"dark\"\n",
        );
        let defaults = m.default_config_map();
        // 第一次載入：只有 Manifest 預設值
        let loaded = load_widget_config_state(&root, &m);
        assert!(loaded.user_set.is_empty());
        let conn = connection_settings(
            &loaded.values,
            &loaded.user_set,
            PackageSource::UserInstalled,
        );
        assert!(!conn.contains_key("ics_url"), "預設網址不會進入連線設定");
        // 內建套件照常使用全部設定
        assert!(
            connection_settings(&loaded.values, &loaded.user_set, PackageSource::Bundled)
                .contains_key("ics_url")
        );
        // 管理中心只改了主題：ics_url 仍不算使用者輸入
        let mut edited = loaded.values.clone();
        edited.insert("theme".into(), "light".into());
        let newly = save_user_edited_widget_config(&root, "com.example.cfg", &defaults, &edited)
            .expect("save");
        assert_eq!(newly, vec!["theme".to_string()]);
        // 宿主寫入（例如同步結果）保留標記
        edited.insert("live".into(), "x".into());
        save_widget_config(&root, "com.example.cfg", &edited).expect("host save");
        let loaded = load_widget_config_state(&root, &m);
        let conn = connection_settings(
            &loaded.values,
            &loaded.user_set,
            PackageSource::UserInstalled,
        );
        assert!(!conn.contains_key("ics_url"));
        assert_eq!(conn.get("theme").map(String::as_str), Some("light"));
        // 使用者自己輸入網址後才會使用
        edited.insert("ics_url".into(), "https://calendar.example/mine.ics".into());
        save_user_edited_widget_config(&root, "com.example.cfg", &defaults, &edited)
            .expect("save url");
        let loaded = load_widget_config_state(&root, &m);
        let conn = connection_settings(
            &loaded.values,
            &loaded.user_set,
            PackageSource::UserInstalled,
        );
        assert_eq!(
            conn.get("ics_url").map(String::as_str),
            Some("https://calendar.example/mine.ics")
        );
        let _ = fs::remove_dir_all(&root);
    }
}
