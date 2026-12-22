//! 「帳號」清單的服務目錄：哪個官方套件可以連結哪些服務（全部集中在這一個地方）。
//!
//! 只有靜態資料：名稱、圖示、登入前要填的設定與對應的顯示開關。不含權杖、不讀檔；
//! 目前的連結狀態由宿主另外提供。manifest 以 `presentation = "account_source"` 的欄位啟用清單。
#![forbid(unsafe_code)]

use crate::{ConfigPresentation, WidgetManifest};

/// 登入前要使用者先填的一個設定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountField {
    /// 設定鍵（與 manifest 的 `[[config]]` 相同）
    pub key: &'static str,
    /// 欄位標題
    pub label: &'static str,
}

/// 一個可以連結的服務。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountService {
    /// 識別碼
    pub id: &'static str,
    /// 顯示名稱
    pub name: &'static str,
    /// 圖示名稱（依序取第一個支援的）
    pub icons: &'static [&'static str],
    /// 控制「顯示在卡片上」的布林設定
    pub show_key: Option<&'static str>,
    /// 登入前必填的設定（都有值時直接登入）
    pub fields: &'static [AccountField],
    /// 到哪裡取得這些值
    pub help: &'static str,
    /// 登出或中斷連結的用詞
    pub sign_out: &'static str,
    /// 登入本身就是輸入密碼（沒有瀏覽器步驟）：每次登入都先顯示輸入欄
    pub ask_every_time: bool,
}

/// 一個套件的帳號清單。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountGroup {
    /// 套件 ID
    pub package: &'static str,
    /// 可連結的服務（依「新增帳號」選單的順序）
    pub services: &'static [AccountService],
    /// 存放行事曆訂閱網址的設定鍵
    pub feeds_key: Option<&'static str>,
    /// 由這份清單取代、不再另外列在「動作」的動作 ID（卡片上的按鈕照常可用）
    pub actions: &'static [&'static str],
}

const GOOGLE_FIELDS: &[AccountField] = &[
    AccountField {
        key: "google_client_id",
        label: "用戶端 ID",
    },
    AccountField {
        key: "google_client_secret",
        label: "用戶端密鑰",
    },
];
const GOOGLE_HELP: &str =
    "到 Google Cloud Console 建立「電腦版應用程式」用戶端，貼上它的 ID 與密鑰。";
const MICROSOFT_FIELDS: &[AccountField] = &[AccountField {
    key: "ms_client_id",
    label: "應用程式 ID",
}];
const MICROSOFT_HELP: &str =
    "到 Microsoft Entra 註冊公用用戶端（重新導向 URI 填 http://localhost），貼上應用程式 ID。";

const fn ai(
    id: &'static str,
    name: &'static str,
    icons: &'static [&'static str],
    show_key: &'static str,
) -> AccountService {
    AccountService {
        id,
        name,
        icons,
        show_key: Some(show_key),
        fields: &[],
        help: "",
        sign_out: "登出",
        ask_every_time: false,
    }
}

const GROUPS: &[AccountGroup] = &[
    AccountGroup {
        package: "com.deskkit.ai-usage",
        services: &[
            ai(
                "codex",
                "ChatGPT / Codex",
                &["openai", "spark"],
                "show_codex",
            ),
            ai("claude", "Claude", &["claude", "spark"], "show_claude"),
            ai(
                "gemini",
                "Google Antigravity",
                &["antigravity", "gemini", "spark"],
                "show_gemini",
            ),
            ai(
                "openrouter",
                "OpenRouter",
                &["openrouter", "spark"],
                "show_openrouter",
            ),
        ],
        feeds_key: None,
        actions: &[
            "login_codex",
            "login_claude",
            "login_gemini",
            "login_openrouter",
            "fetch_now",
            "logout_all",
        ],
    },
    AccountGroup {
        package: "com.deskkit.time",
        services: &[
            AccountService {
                id: "calendar_google",
                name: "Google 日曆",
                icons: &["calendar"],
                show_key: None,
                fields: GOOGLE_FIELDS,
                help: GOOGLE_HELP,
                sign_out: "中斷連結",
                ask_every_time: false,
            },
            AccountService {
                id: "calendar_microsoft",
                name: "Microsoft 365",
                icons: &["calendar"],
                show_key: None,
                fields: MICROSOFT_FIELDS,
                help: MICROSOFT_HELP,
                sign_out: "中斷連結",
                ask_every_time: false,
            },
        ],
        feeds_key: Some("ics_url"),
        actions: &[
            "connect_google",
            "disconnect_google",
            "connect_microsoft",
            "disconnect_microsoft",
            "sync_calendar",
        ],
    },
    AccountGroup {
        package: "com.deskkit.focus",
        services: &[
            AccountService {
                id: "todo_google",
                name: "Google 工作",
                icons: &["checklist"],
                show_key: None,
                fields: GOOGLE_FIELDS,
                help: GOOGLE_HELP,
                sign_out: "中斷連結",
                ask_every_time: false,
            },
            AccountService {
                id: "todo_microsoft",
                name: "Microsoft To Do",
                icons: &["checklist"],
                show_key: None,
                fields: MICROSOFT_FIELDS,
                help: MICROSOFT_HELP,
                sign_out: "中斷連結",
                ask_every_time: false,
            },
            AccountService {
                id: "todo_apple",
                name: "iCloud 提醒事項",
                icons: &["checklist"],
                show_key: None,
                fields: &[
                    AccountField {
                        key: "apple_id",
                        label: "Apple ID",
                    },
                    AccountField {
                        key: "apple_app_password",
                        label: "App 專用密碼",
                    },
                ],
                help: "到 account.apple.com 建立「App 專用密碼」（不是你的 iCloud 密碼）。",
                sign_out: "中斷連結",
                ask_every_time: true,
            },
        ],
        feeds_key: None,
        actions: &[
            "connect_google",
            "disconnect_google",
            "connect_microsoft",
            "disconnect_microsoft",
            "connect_apple",
            "disconnect_apple",
            "sync_todo",
        ],
    },
];

impl AccountGroup {
    /// 以識別碼找服務。
    #[must_use]
    pub fn service(&self, id: &str) -> Option<&'static AccountService> {
        self.services.iter().find(|s| s.id == id)
    }
}

/// 全部套件的帳號清單。
#[must_use]
pub fn groups() -> &'static [AccountGroup] {
    GROUPS
}

/// 這個小工具的帳號清單；目錄裡沒有，或 manifest 沒有宣告 `account_source` 欄位時為 `None`。
#[must_use]
pub fn group_for(manifest: &WidgetManifest) -> Option<&'static AccountGroup> {
    let declared = manifest
        .config
        .iter()
        .any(|f| f.presentation == Some(ConfigPresentation::AccountSource));
    GROUPS
        .iter()
        .find(|g| declared && g.package == manifest.widget.id)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn official(dir: &str) -> WidgetManifest {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../widgets")
            .join(dir)
            .join("manifest.toml");
        let text = std::fs::read_to_string(path).expect("manifest");
        WidgetManifest::from_toml_str(&text).expect("valid manifest")
    }

    #[test]
    fn every_reference_exists_in_the_official_manifests() {
        for dir in ["widget-ai-usage", "widget-time", "widget-focus"] {
            let manifest = official(dir);
            let group = group_for(&manifest).expect(dir);
            let has_key = |key: &str| manifest.config.iter().any(|f| f.key == key);
            for service in group.services {
                assert!(!service.icons.is_empty() && !service.name.is_empty());
                assert_eq!(service.fields.is_empty(), service.help.is_empty());
                for field in service.fields {
                    assert!(has_key(field.key), "{dir} {}", field.key);
                    // 填過之後只留在收合的「進階設定」
                    let f = manifest.config.iter().find(|f| f.key == field.key);
                    assert_eq!(f.map(|f| f.tier), Some(crate::ConfigTier::Advanced));
                }
                if let Some(key) = service.show_key {
                    assert!(has_key(key), "{dir} {key}");
                }
            }
            if let Some(key) = group.feeds_key {
                assert!(has_key(key), "{dir} {key}");
            }
            for id in group.actions {
                assert!(manifest.actions.iter().any(|a| a.id == *id), "{dir} {id}");
            }
        }
    }

    #[test]
    fn other_widgets_do_not_get_an_account_list() {
        assert_eq!(group_for(&official("widget-weather")), None);
        let mut time = official("widget-time");
        for field in &mut time.config {
            field.presentation = None;
        }
        assert_eq!(group_for(&time), None);
    }
}
