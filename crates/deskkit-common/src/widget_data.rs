//! 官方小工具自己存了什麼資料：解除安裝時要刪除哪些，以及確認文字怎麼說。
//!
//! 只列**這個小工具自己的**內容。外觀與選項（設定檔的其他鍵）在解除安裝後保留；帳號登入由「帳號」頁
//! 管理，照片、程式等對象本身不屬於 DeskKit，都不在這裡。

#![forbid(unsafe_code)]

use crate::family::migration::{LEGACY_MIGRATION_MAP, MODE_SPLITS};
use crate::family::registry::MODE_CONFIG_KEY;
use crate::instance::package_of;

/// 一個官方小工具自己的資料。每一項都包含它的隔離資料夾 `widget-data\<實例鍵>`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidgetData {
    /// 套件 ID
    pub package: &'static str,
    /// 設定檔裡屬於內容（不是外觀與選項）的鍵；結尾的 `*` 代表任何接續的數字
    pub config_keys: &'static [&'static str],
    /// 資料資料夾最上層的專屬資料夾
    pub folders: &'static [&'static str],
    /// 確認文字：會失去什麼
    pub lost: &'static str,
    /// 確認文字：還有沒送出的內容時才加上（宿主在打開確認時查詢）
    pub unsent: Option<&'static str>,
    /// 確認文字：容易誤會也會刪除、其實不受影響的東西
    pub untouched: Option<&'static str>,
}

/// 有自己資料的官方小工具。沒列出的沒有要刪除的資料，確認文字也不提。
pub const WIDGET_DATA: &[WidgetData] = &[
    WidgetData {
        package: "com.deskkit.focus",
        config_keys: &[],
        folders: &[],
        lost: "這台電腦上的待辦事項與完成統計會全部刪除。",
        unsent: Some("還沒寫回帳號的修改會一併刪除。"),
        untouched: Some("Google、Microsoft 或 iCloud 帳號裡的待辦不受影響。"),
    },
    WidgetData {
        package: "com.deskkit.alarm",
        config_keys: &[],
        folders: &[],
        lost: "設定好的鬧鐘會全部刪除。",
        unsent: None,
        untouched: None,
    },
    WidgetData {
        package: "com.deskkit.timer",
        config_keys: &[],
        folders: &[],
        lost: "進行中的計時與番茄鐘統計會全部刪除。",
        unsent: None,
        untouched: None,
    },
    WidgetData {
        package: "com.deskkit.time",
        config_keys: &["title", "target_date", "more_dates", "ics_url"],
        folders: &[],
        lost: "倒數的日子與行事曆訂閱網址會刪除。",
        unsent: None,
        untouched: Some("帳號裡的行程不受影響。"),
    },
    WidgetData {
        package: "com.deskkit.launcher",
        config_keys: &["item_*"],
        folders: &[],
        lost: "釘選的項目會全部移除。",
        unsent: None,
        untouched: Some("程式、檔案與資料夾本身不會刪除。"),
    },
    WidgetData {
        package: "com.deskkit.album",
        config_keys: &["folder", "album_cursor", "album_scan"],
        folders: &[],
        lost: "選好的相簿資料夾與播放進度會清除。",
        unsent: None,
        untouched: Some("照片本身不會刪除。"),
    },
    WidgetData {
        package: "com.deskkit.stocks",
        config_keys: &["symbols"],
        folders: &[],
        lost: "自選股票清單會刪除。",
        unsent: None,
        untouched: None,
    },
    WidgetData {
        package: "com.deskkit.ai-usage",
        config_keys: &[],
        folders: &[],
        lost: "累積的用量紀錄會刪除。",
        unsent: None,
        untouched: Some("帳號的登入不受影響。"),
    },
    WidgetData {
        package: "com.deskkit.power",
        config_keys: &[],
        folders: &[],
        lost: "累積的電量紀錄會刪除。",
        unsent: None,
        untouched: None,
    },
    WidgetData {
        package: "com.deskkit.io-network",
        config_keys: &[],
        folders: &[],
        lost: "累積的磁碟空間紀錄會刪除。",
        unsent: None,
        untouched: None,
    },
    WidgetData {
        package: "com.deskkit.home",
        config_keys: &[],
        folders: &["home"],
        lost: "加入的裝置清單與它們的金鑰會刪除。",
        unsent: None,
        untouched: Some("裝置本身與手機上的 App 不受影響。"),
    },
];

/// 這個套件自己的資料；沒有時為 `None`。只接受套件 ID，不接受實例鍵。
#[must_use]
pub fn data_of(package: &str) -> Option<&'static WidgetData> {
    WIDGET_DATA.iter().find(|data| data.package == package)
}

impl WidgetData {
    /// 確認文字的完整說明：會失去什麼、什麼不受影響。`unsent` 是現在有沒有還沒送出的內容。
    #[must_use]
    pub fn describe_loss(&self, unsent: bool) -> String {
        let mut text = self.lost.to_string();
        text.push_str(self.unsent.filter(|_| unsent).unwrap_or_default());
        text.push_str(self.untouched.unwrap_or_default());
        if !self.config_keys.is_empty() {
            // 情境是使用者自己存的桌面，不是 DeskKit 的備份
            text.push_str("已儲存的情境會留著自己的一份。");
        }
        text
    }

    /// 設定鍵是否屬於這個小工具的內容。
    #[must_use]
    pub fn owns_config_key(&self, key: &str) -> bool {
        self.config_keys
            .iter()
            .any(|own| match own.strip_suffix('*') {
                Some(prefix) => key
                    .strip_prefix(prefix)
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
                None => *own == key,
            })
    }
}

/// 備份裡以 `key` 記錄的資料現在屬於哪個套件：舊套件算在取代它的套件；已經分出去的模式
/// （`mode` 是備份設定裡的模式）算在新套件。
#[must_use]
pub fn backup_owner<'a>(key: &'a str, mode: Option<&str>) -> &'a str
where
    'static: 'a,
{
    let package = package_of(key);
    if let Some(split) = MODE_SPLITS
        .iter()
        .find(|split| split.from_package == package && Some(split.when_mode) == mode)
    {
        return split.to_package;
    }
    LEGACY_MIGRATION_MAP
        .iter()
        .find(|legacy| legacy.legacy_id == package)
        .map_or(package, |legacy| legacy.package_id)
}

/// 備份設定裡的 `config_key` 在目前套件中的名稱。
#[must_use]
pub fn current_config_key<'a>(key: &str, config_key: &'a str) -> &'a str
where
    'static: 'a,
{
    let package = package_of(key);
    LEGACY_MIGRATION_MAP
        .iter()
        .find(|legacy| legacy.legacy_id == package)
        .map_or(config_key, |legacy| legacy.new_config_key(config_key))
}

/// 設定檔裡記錄模式的鍵。
pub const MODE_KEY: &str = MODE_CONFIG_KEY;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_config_key_exists_in_its_manifest() {
        for data in WIDGET_DATA {
            let folder = data.package.replace("com.deskkit.", "widget-");
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../widgets")
                .join(folder)
                .join("manifest.toml");
            let Ok(text) = std::fs::read_to_string(&path) else {
                // 家庭由另一個分支提供
                assert_eq!(data.package, "com.deskkit.home");
                continue;
            };
            for key in data.config_keys {
                let key = key.replace('*', "1");
                assert!(
                    text.contains(&format!("key = \"{key}\"")),
                    "{}: {key}",
                    data.package
                );
            }
            assert!(data.lost.ends_with('。'));
        }
    }

    #[test]
    fn options_and_look_are_not_data() {
        let launcher = data_of("com.deskkit.launcher").expect("launcher");
        assert!(launcher.owns_config_key("item_32"));
        for key in ["item_", "item_a", "display_style", "group_by_kind"] {
            assert!(!launcher.owns_config_key(key), "{key}");
        }
        for account in ["google_client_secret", "apple_app_password", "ms_client_id"] {
            assert!(WIDGET_DATA.iter().all(|d| !d.owns_config_key(account)));
        }
        assert!(data_of("com.deskkit.media").is_none());
        assert!(data_of("com.deskkit.focus#2").is_none());
        assert!(data_of("com.example.notes").is_none());
    }

    #[test]
    fn backups_of_older_packages_have_an_owner() {
        assert_eq!(
            backup_owner("com.deskkit.notes-todo#2", None),
            "com.deskkit.focus"
        );
        assert_eq!(
            backup_owner("com.deskkit.focus", Some("pomodoro")),
            "com.deskkit.timer"
        );
        assert_eq!(
            backup_owner("com.deskkit.focus", Some("todo")),
            "com.deskkit.focus"
        );
        assert_eq!(backup_owner("com.example.notes", None), "com.example.notes");
    }
}
