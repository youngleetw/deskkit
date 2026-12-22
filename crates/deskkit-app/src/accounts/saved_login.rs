//! 中斷帳號連結時，清空設定檔裡存過的帳號密碼。
//!
//! 複製小工具會連同設定裡的密文一起複製，所以要處理同一個套件的**每一份**設定檔，不只送出動作的
//! 那一個：桌面上的、移除後保留的，以及整併備份裡的。清空後記下來，讓執行中的小工具也放掉它們，
//! 之後的存檔才不會寫回去。整併還沒收尾時備份不可更動，先記在 [`DEFERRED_FILE`]，收尾後的啟動再清。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use deskkit_common::account_services::{self, AccountService};
use deskkit_common::atomic_file::{backup_path, write_atomic};
use deskkit_common::family::migration::LEGACY_MIGRATION_MAP;
use deskkit_common::widget_config::{
    StoredConfigFile, read_stored_config, stored_config_bytes, widget_config_path,
};
use deskkit_common::{InstanceKey, package_of};

use super::{ActiveWidget, account_of};
use crate::{package_migration, persist};

/// 已在磁碟上清空、執行中的小工具還沒跟上的 `(套件 ID, 設定鍵)`。
static CLEARED: Mutex<Vec<(&'static str, &'static [&'static str])>> = Mutex::new(Vec::new());

/// 等整併收尾後才能清除備份的服務識別碼（JSON 陣列；只有識別碼，不含帳號資料）。
const DEFERRED_FILE: &str = "package-migration/disconnected-accounts.json";

/// 這個動作是中斷連結時，清空同一個套件每一份設定裡存過的帳號密碼。
pub fn clear_for_action(configs_dir: &Path, package: &str, action_path: &str) {
    let service = account_services::groups()
        .iter()
        .find(|group| group.package == package)
        .and_then(|group| {
            group.services.iter().find(|service| {
                account_of(service.id).is_some_and(|a| a.disconnect_action() == action_path.trim())
            })
        });
    if let Some(service) = service {
        clear(configs_dir, package, service);
    }
}

fn clear(configs_dir: &Path, package: &str, service: &AccountService) {
    let Some(group) = account_services::groups()
        .iter()
        .find(|group| group.package == package)
        .filter(|_| !service.clear_keys.is_empty())
    else {
        return;
    };
    for key in config_keys(configs_dir, &[package]) {
        clear_file(configs_dir, &key, service.clear_keys);
    }
    if let Some(data_dir) = configs_dir.parent() {
        // 整併還沒收尾時備份要維持原樣，否則無法確認內容而不能收尾
        if package_migration::is_unfinished(data_dir)
            || !clear_backups(data_dir, package, service.clear_keys)
        {
            let mut waiting = deferred(data_dir);
            if !waiting.iter().any(|id| id == service.id) {
                waiting.push(service.id.to_string());
                save_deferred(data_dir, &waiting);
            }
        }
    }
    CLEARED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((group.package, service.clear_keys));
}

/// 啟動時（整併之後）：整併已經收尾，就清除先前中斷連結時還不能更動的備份。清不掉的下次再試。
pub fn finish_deferred(data_dir: &Path) {
    let waiting = deferred(data_dir);
    if waiting.is_empty() || package_migration::is_unfinished(data_dir) {
        return;
    }
    let left: Vec<String> = waiting
        .into_iter()
        .filter(|id| {
            let found = account_services::groups()
                .iter()
                .find_map(|group| Some((group.package, group.service(id)?)));
            found.is_some_and(|(package, service)| {
                !clear_backups(data_dir, package, service.clear_keys)
            })
        })
        .collect();
    save_deferred(data_dir, &left);
}

fn deferred(data_dir: &Path) -> Vec<String> {
    match fs::read(data_dir.join(DEFERRED_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|err| {
            tracing::warn!(error = %err, "待清除的帳號清單讀不懂");
            Vec::new()
        }),
        Err(_) => Vec::new(),
    }
}

fn save_deferred(data_dir: &Path, services: &[String]) {
    if let Err(err) = write_deferred(&data_dir.join(DEFERRED_FILE), services) {
        tracing::warn!(error = %err, "更新待清除的帳號清單失敗");
    }
}

fn write_deferred(path: &Path, services: &[String]) -> std::io::Result<()> {
    if services.is_empty() {
        fs::remove_file(path)?;
        if let Some(folder) = path.parent() {
            // 只在空的時候移除得掉
            let _ = fs::remove_dir(folder);
        }
        return Ok(());
    }
    write_atomic(path, &serde_json::to_vec(services)?, false).map(|_| ())
}

/// 執行中的小工具放掉已清空的值（主迴圈每輪呼叫；沒有變更時不做事）。
pub fn apply_cleared(widgets: &mut [ActiveWidget]) {
    let cleared = std::mem::take(&mut *CLEARED.lock().unwrap_or_else(PoisonError::into_inner));
    for (package, keys) in cleared {
        for widget in widgets.iter_mut().filter(|w| w.package_id() == package) {
            blank(&mut widget.config_values, keys);
        }
    }
}

/// 管理中心送回的設定仍含已經清空的值（從卡片中斷連結時，設定頁不知道）：維持清空。
///
/// 這些鍵在設定頁沒有欄位，所以設定檔裡是空的、送回來的卻有值，一定是舊的內容。
pub fn keep_cleared(configs_dir: &Path, instance_key: &str, values: &mut BTreeMap<String, String>) {
    let package = package_of(instance_key);
    let keys: Vec<&str> = account_services::groups()
        .iter()
        .filter(|group| group.package == package)
        .flat_map(|group| group.services)
        .flat_map(|service| service.clear_keys)
        .copied()
        .filter(|key| values.get(*key).is_some_and(|value| !value.is_empty()))
        .collect();
    if keys.is_empty() {
        return;
    }
    persist::flush_path(&widget_config_path(configs_dir, instance_key));
    let Ok(StoredConfigFile::Readable(stored)) = read_stored_config(configs_dir, instance_key)
    else {
        return;
    };
    for key in keys {
        if stored.values.get(key).is_some_and(String::is_empty) {
            values.insert(key.to_string(), String::new());
        }
    }
}

/// 把有值的鍵改成空字串；回傳有沒有改變。
fn blank(values: &mut BTreeMap<String, String>, keys: &[&str]) -> bool {
    let mut changed = false;
    for key in keys {
        if let Some(value) = values.get_mut(*key).filter(|value| !value.is_empty()) {
            value.clear();
            changed = true;
        }
    }
    changed
}

/// `configs_dir` 裡屬於這些套件的實例鍵。
fn config_keys(configs_dir: &Path, packages: &[&str]) -> Vec<String> {
    fs::read_dir(configs_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let key = InstanceKey::parse(name.to_str()?.strip_suffix(".toml")?)?;
            packages.contains(&key.package()).then(|| key.to_string())
        })
        .collect()
}

/// 清空一份設定檔與它的 `.bak`（備份檔若留著舊的密文，等於沒有清除）。
/// 回傳是否已處理完；讀寫失敗、值得再試時為 `false`。
fn clear_file(configs_dir: &Path, key: &str, keys: &[&str]) -> bool {
    let path = widget_config_path(configs_dir, key);
    let result = persist::write_through(
        &path,
        || -> Result<(), String> {
            let config = read_stored_config(configs_dir, key).map_err(|err| err.to_string())?;
            let StoredConfigFile::Readable(mut config) = config else {
                // 損毀的檔案再試也一樣
                tracing::warn!(id = %key, "設定檔損毀，無法清除裡面的帳號資料");
                return Ok(());
            };
            let changed = blank(&mut config.values, keys);
            let bytes = stored_config_bytes(&config).map_err(|err| err.to_string())?;
            if changed {
                write_atomic(&path, &bytes, false).map_err(|err| err.to_string())?;
            }
            let backup = backup_path(&path);
            if backup.exists() {
                write_atomic(&backup, &bytes, false).map_err(|err| err.to_string())?;
            }
            Ok(())
        },
        Result::is_ok,
    );
    if let Err(err) = &result {
        tracing::warn!(id = %key, error = %err, "清除設定裡的帳號資料失敗");
    }
    result.is_ok()
}

/// 整併備份（`backups\*` 與其中的 `superseded\*`）裡的設定檔，含整併前的舊套件。全部處理完時為 `true`。
fn clear_backups(data_dir: &Path, package: &str, keys: &[&str]) -> bool {
    let mut done = true;
    let mut packages = vec![package];
    packages.extend(
        LEGACY_MIGRATION_MAP
            .iter()
            .filter(|legacy| legacy.package_id == package)
            .map(|legacy| legacy.legacy_id),
    );
    for backup in folders_in(&data_dir.join("backups")) {
        let superseded = folders_in(&backup.join("superseded"));
        for base in std::iter::once(backup).chain(superseded) {
            let configs = base.join("configs");
            for key in config_keys(&configs, &packages) {
                done &= clear_file(&configs, &key, keys);
            }
        }
    }
    done
}

fn folders_in(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .map(|entry| entry.path())
        .collect()
}
