//! 新增小工具時用哪一個實例鍵：先找回停用中的同一種小工具，沒有才配置新的序號。
//!
//! 配置新鍵時會先清掉該鍵的殘留檔案，所以不可配到仍有人使用的鍵：其他情境的實例、停用但保留資料的
//! 實例，以及尚未收尾的整併用到的鍵。它們由呼叫端以 `reserved` 傳入。

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use deskkit_common::family::registry::MODE_CONFIG_KEY;
use deskkit_common::widget_config::load_instance_config_state;
use deskkit_common::{InstanceKey, WidgetManifest};
use deskkit_desktop::PersistedLayout;

use crate::persist;
use crate::removal::RemovalPaths;

/// 新增時可以直接啟用的停用實例。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reusable {
    /// 要啟用的實例鍵
    pub key: String,
    /// 它從未用過：需要寫入要加入的模式。`false` 時它已是同一種模式，設定與內容原樣沿用
    pub is_blank: bool,
}

/// 為 `package` 配置新的實例鍵（序號 1 永遠保留給第一個實例），避開桌面上的與 `reserved` 中的鍵。
pub fn allocate(enabled: &[String], reserved: &BTreeSet<String>, package: &str) -> Option<String> {
    let used: Vec<u16> = enabled
        .iter()
        .chain(reserved)
        .filter_map(|key| InstanceKey::parse(key))
        .filter(|key| key.package() == package)
        .map(|key| key.index())
        .collect();
    let index = deskkit_common::instance::next_free_index(used)?;
    InstanceKey::new(package, index).map(|key| key.to_string())
}

/// 停用中、可以直接啟用的實例。
///
/// 1. 有設定或資料、模式與要加入的相同（第一個實例優先，其次是整併後保留的）：原本的內容會回來，
///    例如待辦。
/// 2. 第一個實例從未用過。
///
/// 停用的實例模式不同時一律不動：它的設定與內容要等使用者再加入那一種模式時才回來。
pub fn reusable(
    layout: &PersistedLayout,
    manifest: &WidgetManifest,
    paths: &RemovalPaths,
    mode: Option<&str>,
    reserved: &BTreeSet<String>,
) -> Option<Reusable> {
    let package = manifest.widget.id.as_str();
    let is_off = |key: &str| !layout.enabled_widgets.iter().any(|k| k == key);
    let mut candidates: Vec<InstanceKey> = layout
        .retained_instances
        .iter()
        .filter_map(|key| InstanceKey::parse(key))
        .filter(|key| key.package() == package)
        .chain(InstanceKey::primary(package))
        .collect();
    candidates.sort_by_key(InstanceKey::index);
    candidates.dedup();
    let same_mode = candidates
        .iter()
        .map(ToString::to_string)
        .filter(|key| is_off(key) && has_saved_data(key, paths))
        .find(|key| mode_of(key, manifest, paths).as_deref() == mode);
    if let Some(key) = same_mode {
        return Some(Reusable {
            key,
            is_blank: false,
        });
    }
    (is_off(package) && !reserved.contains(package) && !has_saved_data(package, paths)).then(|| {
        Reusable {
            key: package.to_string(),
            is_blank: true,
        }
    })
}

/// 這個實例在磁碟上有設定或資料。
fn has_saved_data(key: &str, paths: &RemovalPaths) -> bool {
    let config = paths.configs_dir.join(format!("{key}.toml"));
    persist::flush_path(&config);
    config.exists() || paths.data_root.join(key).exists()
}

/// 實例目前的顯示模式（沒有存過時為套件預設；沒有模式的套件為 `None`）。
fn mode_of(key: &str, manifest: &WidgetManifest, paths: &RemovalPaths) -> Option<String> {
    let default = manifest
        .default_config_map()
        .get(MODE_CONFIG_KEY)
        .cloned()?;
    // 模式不是機密：不需要解密其他欄位
    let state = load_instance_config_state(&paths.configs_dir, manifest, key, None);
    Some(
        state
            .values
            .get(MODE_CONFIG_KEY)
            .cloned()
            .unwrap_or(default),
    )
}

#[cfg(test)]
mod tests;
