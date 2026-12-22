//! 中斷帳號連結時，清空設定檔裡存過的密鑰與密碼。
//!
//! 複製小工具會連同設定裡的密文一起複製，所以要處理同一個套件的**每一份**設定檔，不只送出動作的
//! 那一個：桌面上的、移除後保留的，以及整併備份裡的。清空後記下來，讓執行中的小工具也放掉它們，
//! 之後的存檔才不會寫回去。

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

/// 這個動作是中斷連結時，清空同一個套件每一份設定裡存過的密鑰與密碼。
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
        if !package_migration::is_unfinished(data_dir) {
            clear_backups(data_dir, package, service.clear_keys);
        }
    }
    CLEARED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((group.package, service.clear_keys));
}

/// 執行中的小工具放掉已清空的值（主迴圈每輪呼叫；沒有變更時不做事）。
pub fn apply_cleared(widgets: &mut [ActiveWidget]) {
    let cleared = std::mem::take(&mut *CLEARED.lock().unwrap_or_else(PoisonError::into_inner));
    for (package, keys) in cleared {
        for widget in widgets.iter_mut().filter(|w| w.package_id() == package) {
            if blank(&mut widget.config_values, keys) {
                // 少了自己的用戶端，這個版本可能就不能登入：卡片的提示跟著改
                super::apply_sign_in_state(&mut widget.config_values, &widget.pkg.manifest);
            }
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
fn clear_file(configs_dir: &Path, key: &str, keys: &[&str]) {
    let path = widget_config_path(configs_dir, key);
    let result = persist::write_through(
        &path,
        || -> Result<(), String> {
            let config = read_stored_config(configs_dir, key).map_err(|err| err.to_string())?;
            let StoredConfigFile::Readable(mut config) = config else {
                return Err("設定檔無法讀取".to_string());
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
    if let Err(err) = result {
        tracing::warn!(id = %key, error = %err, "清除設定裡的帳號資料失敗");
    }
}

/// 整併備份（`backups\*` 與其中的 `superseded\*`）裡的設定檔，含整併前的舊套件。
fn clear_backups(data_dir: &Path, package: &str, keys: &[&str]) {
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
                clear_file(&configs, &key, keys);
            }
        }
    }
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
