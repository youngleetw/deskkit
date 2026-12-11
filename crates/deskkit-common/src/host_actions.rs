//! 宿主動作（`deskkit-action://<路徑>`）權限註冊表。
//!
//! 小工具透過 `open-uri` 送出 `deskkit-action://` 開頭的 URI，請宿主代為執行沙盒外的動作
//! （控制媒體、調整音量、鎖定電腦、代為連網同步等）。每一類動作都對應一個獨立的 Manifest 權限，
//! 宣告於 `[permissions] host_actions = [...]`；宿主在執行前以**送出動作的小工具**之 Manifest
//! 檢查，未宣告者一律拒絕並記錄。`open_uri = true` 只代表可以開啟外部 `https://` 連結，
//! 不再隱含任何宿主動作。

#![forbid(unsafe_code)]

use thiserror::Error;

use crate::WidgetManifest;

/// 宿主動作 URI 的固定前綴。
pub const HOST_ACTION_SCHEME: &str = "deskkit-action://";

/// 權限名稱：控制正在播放的媒體。
pub const PERM_MEDIA_CONTROL: &str = "media.control";
/// 權限名稱：調整音量、靜音與切換預設音訊輸出裝置。
pub const PERM_AUDIO_CONTROL: &str = "audio.control";
/// 權限名稱：鎖定電腦。
pub const PERM_POWER_LOCK: &str = "power.lock";
/// 權限名稱：開啟工作管理員。
pub const PERM_SYSTEM_TASK_MANAGER: &str = "system.task_manager";
/// 權限名稱：把無線裝置電量報告複製到剪貼簿（另需 `clipboard_write = true`）。
pub const PERM_DEVICES_COPY_REPORT: &str = "devices.copy_report";
/// 權限名稱：保存便條內容並開啟文字輸入框。
pub const PERM_NOTES_STORAGE: &str = "notes.storage";
/// 權限名稱：由宿主代為連線取得天氣。
pub const PERM_WEATHER_SYNC: &str = "weather.sync";
/// 權限名稱：由宿主代為連線取得股價。
pub const PERM_STOCKS_SYNC: &str = "stocks.sync";
/// 權限名稱：讀取此小工具設定的 ICS 訂閱與它自己連結的行事曆帳號之行程。
pub const PERM_CALENDAR_SYNC: &str = "calendar.sync";
/// 權限名稱：連結或中斷 Google / Microsoft 行事曆帳號。
pub const PERM_CALENDAR_ACCOUNTS: &str = "calendar.accounts";
/// 權限名稱：登入 `ChatGPT` / Claude 網站並讀取用量。
pub const PERM_AI_USAGE: &str = "ai.usage";

/// 單一宿主動作權限的定義。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostActionPermission {
    /// Manifest 中使用的權限名稱（如 `"media.control"`）
    pub name: &'static str,
    /// 給使用者看的白話說明（顯示於安裝同意視窗）
    pub description_zh: &'static str,
    /// 此權限涵蓋的動作動詞（`deskkit-action://` 之後、`?` 或換行之前的部分）
    pub verbs: &'static [&'static str],
    /// 執行此動作是否另需 `clipboard_write = true`
    pub requires_clipboard_write: bool,
}

/// 全部合法宿主動作權限（`[permissions].host_actions` 只能使用此表內的名稱）。
pub const KNOWN_HOST_ACTION_PERMISSIONS: &[HostActionPermission] = &[
    HostActionPermission {
        name: PERM_MEDIA_CONTROL,
        description_zh: "控制正在播放的媒體（播放／暫停、上一首、下一首）",
        verbs: &["media/play-pause", "media/next", "media/prev"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_AUDIO_CONTROL,
        description_zh: "調整系統與各輸出裝置的音量、靜音，切換預設音訊輸出裝置，並讀取輸出裝置名稱",
        verbs: &[
            "audio/device-adjust",
            "audio/device-mute",
            "audio/set-default",
            "audio/mute",
            "audio/toggle-mute",
            "audio/vol-down",
            "audio/vol-up",
            "audio/refresh-devices",
        ],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_POWER_LOCK,
        description_zh: "立即鎖定這台電腦（回到登入畫面）",
        verbs: &["power/lock"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_SYSTEM_TASK_MANAGER,
        description_zh: "開啟 Windows 工作管理員",
        verbs: &["system/taskmgr"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_DEVICES_COPY_REPORT,
        description_zh: "把無線裝置（滑鼠、鍵盤、耳機等）的名稱與電量報告複製到剪貼簿",
        verbs: &["devices/copy-report"],
        requires_clipboard_write: true,
    },
    HostActionPermission {
        name: PERM_NOTES_STORAGE,
        description_zh: "把便條內容保存到此小工具自己的設定檔，並開啟文字輸入框",
        verbs: &["notes/save", "notes/add"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_WEATHER_SYNC,
        description_zh: "由 DeskKit 代為連線 Open-Meteo 取得天氣（會送出你設定的城市名稱）",
        verbs: &["weather/sync"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_STOCKS_SYNC,
        description_zh: "由 DeskKit 代為連線取得股價（會送出你設定的股票代號）",
        verbs: &["stocks/sync"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_CALENDAR_SYNC,
        description_zh: "讀取你在此小工具設定的 ICS 訂閱，以及你在此小工具連結的行事曆帳號之行程",
        verbs: &["calendar/sync"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_CALENDAR_ACCOUNTS,
        description_zh: "開啟瀏覽器連結或中斷 Google／Microsoft 行事曆帳號（權杖只供此小工具使用）",
        verbs: &["calendar/connect", "calendar/disconnect"],
        requires_clipboard_write: false,
    },
    HostActionPermission {
        name: PERM_AI_USAGE,
        description_zh: "開啟登入視窗登入 ChatGPT／Claude 網站，並讀取你的用量與額度",
        verbs: &["ai/fetch", "ai/login", "ai/logout"],
        requires_clipboard_write: false,
    },
];

/// 宿主動作被拒絕的原因。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HostActionDenied {
    /// 動作路徑不屬於任何已知宿主動作
    #[error("unknown host action '{0}'")]
    UnknownAction(String),
    /// 小工具未宣告此動作所需的權限
    #[error(
        "host action '{verb}' requires permission '{permission}' in [permissions].host_actions"
    )]
    MissingPermission {
        /// 動作動詞
        verb: String,
        /// 所需權限名稱
        permission: &'static str,
    },
    /// 此動作會寫入剪貼簿，但小工具未宣告 `clipboard_write = true`
    #[error("host action '{0}' writes the clipboard and requires clipboard_write = true")]
    MissingClipboardWrite(String),
}

/// 取出動作路徑的動詞部分（`?` 或換行之前，去除前後空白）。
#[must_use]
pub fn host_action_verb(action_path: &str) -> &str {
    let end = action_path.find(['?', '\n']).unwrap_or(action_path.len());
    action_path[..end].trim()
}

/// 依動作路徑找出所需的宿主動作權限；未知動作回傳 `None`。
#[must_use]
pub fn find_host_action_permission(action_path: &str) -> Option<&'static HostActionPermission> {
    let verb = host_action_verb(action_path);
    KNOWN_HOST_ACTION_PERMISSIONS
        .iter()
        .find(|perm| perm.verbs.contains(&verb))
}

/// 依權限名稱查詢定義。
#[must_use]
pub fn host_action_permission_by_name(name: &str) -> Option<&'static HostActionPermission> {
    KNOWN_HOST_ACTION_PERMISSIONS
        .iter()
        .find(|perm| perm.name == name)
}

/// 檢查權限名稱是否存在於 [`KNOWN_HOST_ACTION_PERMISSIONS`]。
#[must_use]
pub fn is_known_host_action_permission(name: &str) -> bool {
    host_action_permission_by_name(name).is_some()
}

impl WidgetManifest {
    /// 此小工具是否宣告了指定的宿主動作權限。
    #[must_use]
    pub fn has_host_action_permission(&self, name: &str) -> bool {
        self.permissions.host_actions.iter().any(|p| p == name)
    }

    /// 以此小工具的 Manifest 檢查是否可以執行指定的宿主動作路徑（`deskkit-action://` 之後的部分）。
    ///
    /// # Errors
    /// 未知動作、未宣告所需權限，或動作會寫入剪貼簿但未宣告 `clipboard_write` 時回傳 [`HostActionDenied`]。
    pub fn authorize_host_action(
        &self,
        action_path: &str,
    ) -> Result<&'static HostActionPermission, HostActionDenied> {
        let verb = host_action_verb(action_path);
        let perm = find_host_action_permission(action_path)
            .ok_or_else(|| HostActionDenied::UnknownAction(verb.to_string()))?;
        if !self.has_host_action_permission(perm.name) {
            return Err(HostActionDenied::MissingPermission {
                verb: verb.to_string(),
                permission: perm.name,
            });
        }
        if perm.requires_clipboard_write && !self.permissions.clipboard_write {
            return Err(HostActionDenied::MissingClipboardWrite(verb.to_string()));
        }
        Ok(perm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest_with(host_actions: &str, clipboard_write: bool) -> WidgetManifest {
        let raw = format!(
            r#"
[widget]
id = "com.example.actions"
name = "Actions"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[permissions]
host_actions = [{host_actions}]
clipboard_write = {clipboard_write}
open_uri = true

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000
"#
        );
        WidgetManifest::from_toml_str(&raw).expect("valid manifest")
    }

    #[test]
    fn every_permission_has_unique_name_and_verbs() {
        let mut names = std::collections::HashSet::new();
        let mut verbs = std::collections::HashSet::new();
        for perm in KNOWN_HOST_ACTION_PERMISSIONS {
            assert!(names.insert(perm.name), "duplicate {}", perm.name);
            assert_ne!(perm.description_zh, "");
            for verb in perm.verbs {
                assert!(verbs.insert(*verb), "verb {verb} mapped twice");
            }
        }
    }

    #[test]
    fn verb_parsing_ignores_query_and_payload() {
        assert_eq!(host_action_verb("weather/sync?Taipei"), "weather/sync");
        assert_eq!(host_action_verb("notes/save\n- [ ] a?b"), "notes/save");
        assert_eq!(host_action_verb(" power/lock "), "power/lock");
        assert_eq!(
            find_host_action_permission("audio/set-default?{id}").map(|p| p.name),
            Some(PERM_AUDIO_CONTROL)
        );
        assert!(find_host_action_permission("power/shutdown").is_none());
    }

    #[test]
    fn open_uri_alone_no_longer_grants_host_actions() {
        // 只宣告 open_uri（舊版行為）的小工具：鎖定電腦、媒體、音訊裝置、剪貼簿報告全部被拒
        let manifest = manifest_with("", false);
        for path in [
            "power/lock",
            "media/play-pause",
            "audio/set-default?dev",
            "devices/copy-report",
            "calendar/sync",
            "ai/fetch",
        ] {
            assert!(
                matches!(
                    manifest.authorize_host_action(path),
                    Err(HostActionDenied::MissingPermission { .. })
                ),
                "{path} should be denied"
            );
        }
        assert!(matches!(
            manifest.authorize_host_action("system/format-c"),
            Err(HostActionDenied::UnknownAction(_))
        ));
    }

    #[test]
    fn granted_permission_only_covers_its_own_actions() {
        let manifest = manifest_with(r#""media.control""#, false);
        assert_eq!(
            manifest.authorize_host_action("media/next").map(|p| p.name),
            Ok(PERM_MEDIA_CONTROL)
        );
        assert!(manifest.authorize_host_action("power/lock").is_err());
        assert!(manifest.authorize_host_action("audio/vol-up").is_err());
    }

    #[test]
    fn copy_report_also_requires_clipboard_write() {
        let without = manifest_with(r#""devices.copy_report""#, false);
        assert_eq!(
            without.authorize_host_action("devices/copy-report"),
            Err(HostActionDenied::MissingClipboardWrite(
                "devices/copy-report".to_string()
            ))
        );
        let with = manifest_with(r#""devices.copy_report""#, true);
        assert!(with.authorize_host_action("devices/copy-report").is_ok());
    }

    #[test]
    fn manifest_rejects_unknown_host_action_permission() {
        let raw = r#"
[widget]
id = "com.example.bad"
name = "Bad"
version = "1.0.0"
min_host_version = "0.1.0"
sizes = ["small_2x2"]
default_size = "small_2x2"

[permissions]
host_actions = ["power.shutdown"]

[refresh]
mode = "on_wakeup"
preferred_interval_ms = 1000
"#;
        assert!(WidgetManifest::from_toml_str(raw).is_err());
    }
}
