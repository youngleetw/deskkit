//! 官方小工具自己存了什麼資料：解除安裝時要刪除哪些，以及確認文字怎麼說。
//!
//! 只列**這個小工具自己的**內容。解除安裝後只保留外觀與選項：開關、數值與固定選單的選擇。使用者輸入或
//! 挑選的個人內容（城市、清單、路徑、裝置、帳號識別）都要列在這裡。登入憑證由 `deskkit_connect::sign_ins`
//! 處理；照片、程式等對象本身不屬於 DeskKit，不在這裡。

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
    /// 內容也可能存在使用者自己的情境裡，解除安裝不會更動它們
    pub in_scenes: bool,
    /// 確認文字：會失去什麼；沒有值得一提的內容時為空字串
    pub lost: &'static str,
    /// 確認文字：還有沒送出的內容時才加上（宿主在打開確認時查詢）
    pub unsent: Option<&'static str>,
    /// 確認文字：容易誤會也會刪除、其實不受影響的東西
    pub untouched: Option<&'static str>,
}

/// 打開解除安裝的確認時，由宿主查到的情形。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UninstallFacts {
    /// 有還沒寫回帳號的修改
    pub unsent: bool,
    /// 會一併移除的登入（服務名稱）
    pub sign_ins: Vec<String>,
    /// 正從使用者安裝的官方程式讀取（Codex、Claude Code、`agy`）
    pub local_programs: bool,
    /// 正使用 Claude Code 的狀態列取得用量
    pub status_line: bool,
}

/// 確認文字：刪除資料時會還原 Claude Code 的設定。
const STATUS_LINE_RESTORED: &str =
    "Claude Code 的狀態列會還原成原本的樣子；如果後來被改過，就保留目前的內容。";

/// 確認文字：官方程式自己的登入不是 `DeskKit` 的，解除安裝時不碰。
const PROGRAMS_UNTOUCHED: &str = "Codex、Claude Code 與 agy 自己的登入不受影響。";

/// 有自己資料的官方小工具。沒列出的沒有要刪除的資料，確認文字也不提。
pub const WIDGET_DATA: &[WidgetData] = &[
    WidgetData {
        package: "com.deskkit.focus",
        config_keys: &[
            "google_client_id",
            "google_client_secret",
            "ms_client_id",
            "apple_id",
            "apple_app_password",
        ],
        folders: &[],
        in_scenes: false,
        lost: "這台電腦上的待辦事項與完成統計會全部刪除。",
        unsent: Some("還沒寫回帳號的修改會一併刪除。"),
        untouched: Some("Google、Microsoft 或 iCloud 帳號裡的待辦不受影響。"),
    },
    WidgetData {
        package: "com.deskkit.alarm",
        config_keys: &[],
        folders: &[],
        in_scenes: false,
        lost: "設定好的鬧鐘會全部刪除。",
        unsent: None,
        untouched: None,
    },
    WidgetData {
        package: "com.deskkit.timer",
        config_keys: &[],
        folders: &[],
        in_scenes: false,
        lost: "進行中的計時與番茄鐘統計會全部刪除。",
        unsent: None,
        untouched: None,
    },
    WidgetData {
        package: "com.deskkit.time",
        config_keys: &[
            "title",
            "target_date",
            "more_dates",
            "cities",
            "ics_url",
            "google_client_id",
            "google_client_secret",
            "ms_client_id",
        ],
        folders: &[],
        in_scenes: true,
        lost: "倒數的日子、世界時鐘的城市與行事曆訂閱網址會刪除。",
        unsent: None,
        untouched: Some("帳號裡的行程不受影響。"),
    },
    WidgetData {
        package: "com.deskkit.launcher",
        config_keys: &["item_*", "folder_name", "poster_folder", "posters"],
        folders: &[],
        in_scenes: true,
        lost: "釘選的項目與替它們挑的海報會全部移除。",
        unsent: None,
        untouched: Some("程式、檔案、圖片與資料夾本身不會刪除。"),
    },
    WidgetData {
        package: "com.deskkit.album",
        config_keys: &["folder", "album_cursor", "album_scan"],
        folders: &[],
        in_scenes: true,
        lost: "選好的相簿資料夾與播放進度會清除。",
        unsent: None,
        untouched: Some("照片本身不會刪除。"),
    },
    WidgetData {
        package: "com.deskkit.stocks",
        config_keys: &["symbols"],
        folders: &[],
        in_scenes: true,
        lost: "自選股票清單會刪除。",
        unsent: None,
        untouched: None,
    },
    WidgetData {
        package: "com.deskkit.ai-usage",
        config_keys: &[],
        folders: &[],
        in_scenes: false,
        lost: "累積的用量紀錄會刪除。",
        unsent: None,
        untouched: None,
    },
    WidgetData {
        package: "com.deskkit.power",
        // 後兩個是合併成一種內容之前的設定
        config_keys: &["shown_devices", "target_mode", "device_keyword"],
        folders: &[],
        in_scenes: true,
        lost: "累積的電量紀錄與指定顯示的裝置會刪除。",
        unsent: None,
        untouched: None,
    },
    WidgetData {
        package: "com.deskkit.io-network",
        config_keys: &[],
        folders: &[],
        in_scenes: false,
        lost: "累積的磁碟空間紀錄會刪除。",
        unsent: None,
        untouched: None,
    },
    WidgetData {
        package: "com.deskkit.home",
        config_keys: &["device", "home_hidden"],
        folders: &["home"],
        in_scenes: false,
        lost: "加入的裝置清單與它們的金鑰會刪除。",
        unsent: None,
        untouched: Some("裝置本身與手機上的 App 不受影響。"),
    },
    WidgetData {
        package: "com.deskkit.weather",
        config_keys: &["city"],
        folders: &[],
        in_scenes: true,
        lost: "選好的城市會清除。",
        unsent: None,
        untouched: None,
    },
    WidgetData {
        // 後兩項是宿主寫入的狀態：裝置名稱與播放位置
        package: "com.deskkit.media",
        config_keys: &[
            "lyrics_folder",
            "audio_devices_state",
            "media_timeline_state",
        ],
        folders: &[],
        in_scenes: true,
        lost: "選好的歌詞資料夾會清除。",
        unsent: None,
        untouched: Some("歌詞檔不受影響。"),
    },
    WidgetData {
        // 文字只在它的隔離資料夾
        package: "com.deskkit.sticky",
        config_keys: &[],
        folders: &[],
        in_scenes: false,
        lost: "便條上寫的內容會全部刪除。",
        unsent: None,
        untouched: None,
    },
    WidgetData {
        // 宿主寫入的狀態：輸出裝置的名稱
        package: "com.deskkit.controls",
        config_keys: &["audio_devices_state"],
        folders: &[],
        in_scenes: false,
        lost: "",
        unsent: None,
        untouched: None,
    },
];

/// 這個套件自己的資料；沒有時為 `None`。只接受套件 ID，不接受實例鍵。
#[must_use]
pub fn data_of(package: &str) -> Option<&'static WidgetData> {
    WIDGET_DATA.iter().find(|data| data.package == package)
}

impl WidgetData {
    /// 確認文字的完整說明：會失去什麼、什麼不受影響。`facts` 是現在的情形。
    #[must_use]
    pub fn describe_loss(&self, facts: &UninstallFacts) -> String {
        let mut text = self.lost.to_string();
        text.push_str(self.unsent.filter(|_| facts.unsent).unwrap_or_default());
        if !facts.sign_ins.is_empty() {
            let names = facts.sign_ins.join("、");
            text.extend(["這個小工具的帳號登入也會移除：", &names, "。"]);
        }
        text.push_str(self.untouched.unwrap_or_default());
        if facts.local_programs {
            text.push_str(PROGRAMS_UNTOUCHED);
        }
        if facts.status_line {
            text.push_str(STATUS_LINE_RESTORED);
        }
        if self.in_scenes {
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
            assert!(data.lost.is_empty() || data.lost.ends_with('。'));
        }
    }

    /// 使用者輸入的文字、宿主提供的清單（裝置）與宿主寫入的狀態都可能是個人內容：
    /// 不是列為刪除，就是在這裡說明為什麼留著。
    #[test]
    fn nothing_personal_is_left_in_the_settings() {
        // 計時的常用分鐘數
        const KEPT: [(&str, &str); 1] = [("com.deskkit.timer", "presets")];
        let widgets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../widgets");
        let mut left = Vec::new();
        let mut gone = 0;
        for folder in std::fs::read_dir(widgets).expect("widgets").flatten() {
            let Ok(text) = std::fs::read_to_string(folder.path().join("manifest.toml")) else {
                continue;
            };
            let manifest = crate::WidgetManifest::from_toml_str(&text).expect("manifest");
            let id = manifest.widget.id.as_str();
            for field in &manifest.config {
                let personal = field.field_type == crate::ConfigFieldType::Text
                    || !field.options_from.is_empty()
                    || field.host_only;
                if !personal || KEPT.contains(&(id, field.key.as_str())) {
                    continue;
                }
                if data_of(id).is_some_and(|d| d.owns_config_key(&field.key)) {
                    gone += 1;
                } else {
                    left.push(format!("{id}: {}", field.key));
                }
            }
        }
        assert_eq!(left, Vec::<String>::new());
        assert!(gone > 40, "{gone}");
    }

    #[test]
    fn official_programs_are_mentioned_only_when_used() {
        let ai = data_of("com.deskkit.ai-usage").expect("ai");
        let mut facts = UninstallFacts::default();
        assert!(!ai.describe_loss(&facts).contains("Claude Code"));
        facts.local_programs = true;
        assert!(ai.describe_loss(&facts).ends_with(PROGRAMS_UNTOUCHED));
        facts.status_line = true;
        assert!(ai.describe_loss(&facts).ends_with(STATUS_LINE_RESTORED));
    }

    #[test]
    fn options_and_look_are_not_data() {
        let launcher = data_of("com.deskkit.launcher").expect("launcher");
        assert!(launcher.owns_config_key("item_32"));
        for key in ["item_", "item_a", "display_style", "group_by_kind"] {
            assert!(!launcher.owns_config_key(key), "{key}");
        }
        assert!(data_of("com.deskkit.system-monitor").is_none());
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
