//! 供應商常數表：官方登入頁、導覽白名單與用量端點 / 欄位路徑。
//!
//! **重要（誠實聲明）**：各家訂閱額度沒有公開 API。下方「用量端點」與「欄位路徑」是依社群工具
//! 所使用的各網站**內部端點**所做的假設，未經真實帳號驗證，且可能隨時改變或違反供應商的服務條款；
//! 是否啟用由專案擁有者 / 使用者自行判斷。端點或欄位改名時，只需要修改這個檔案的常數。
#![forbid(unsafe_code)]

/// 重置時間欄位的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetFormat {
    /// ISO 8601 字串（例：`2026-01-02T03:04:05.123456+00:00`）
    Iso8601,
    /// Unix 秒數
    UnixSeconds,
}

/// 用量回應中各欄位的點分路徑（例：`five_hour.utilization`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldPaths {
    /// 短時段（5 小時）已用百分比（0–100）
    pub session_pct: &'static str,
    /// 每週已用百分比（0–100）
    pub weekly_pct: &'static str,
    /// 短時段重置時間
    pub session_reset: &'static str,
    /// 每週重置時間
    pub weekly_reset: &'static str,
    /// 重置時間欄位的格式
    pub reset_format: ResetFormat,
}

impl FieldPaths {
    /// 需要從回應投影出來的全部路徑。
    #[must_use]
    pub const fn all(&self) -> [&'static str; 4] {
        [
            self.session_pct,
            self.weekly_pct,
            self.session_reset,
            self.weekly_reset,
        ]
    }
}

/// 取得用量端點前的前置步驟（全部在 `WebView` 內、以同源請求完成）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prelude {
    /// 先讀組織清單（JSON 陣列），取其中一筆的識別碼代入用量路徑的 `{id}`。
    OrgList {
        /// 組織清單端點路徑
        list_path: &'static str,
        /// 識別碼欄位名稱
        id_field: &'static str,
        /// 能力清單欄位名稱（優先挑選含 `prefer_capability` 的組織）
        capabilities_field: &'static str,
        /// 優先挑選的能力名稱
        prefer_capability: &'static str,
        /// 用量端點路徑範本（含 `{id}`）
        usage_path_template: &'static str,
    },
    /// 先讀工作階段端點取得存取權杖（只留在 `WebView` 內），再以 Bearer 標頭讀用量端點。
    BearerFromSession {
        /// 工作階段端點路徑
        session_path: &'static str,
        /// 權杖欄位名稱
        token_field: &'static str,
        /// 用量端點路徑
        usage_path: &'static str,
    },
}

/// 單一供應商的完整描述。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Provider {
    /// 識別碼（同時是 `ai-usage.json` 的鍵名前綴，例：`claude`）
    pub id: &'static str,
    /// 顯示名稱
    pub display_name: &'static str,
    /// 官方登入頁
    pub login_url: &'static str,
    /// 供應商自己的官方網域（完全相符或其子網域）
    pub own_hosts: &'static [&'static str],
    /// 登入必經的身分提供者網域（僅登入視窗允許）
    pub idp_hosts: &'static [&'static str],
    /// 官方網域上代表「登入頁」的路徑前綴（背景抓取時被導向這裡即判定未登入）
    pub login_path_prefixes: &'static [&'static str],
    /// 登出時要清除 cookie 的網址
    pub cookie_urls: &'static [&'static str],
    /// 背景抓取時用來承載同源請求的輕量官方頁面
    pub anchor_url: &'static str,
    /// 取得用量端點的前置步驟
    pub prelude: Prelude,
    /// 用量回應欄位路徑
    pub fields: FieldPaths,
}

/// Claude（claude.ai）。端點與欄位為假設，未經真實帳號驗證。
pub const CLAUDE: Provider = Provider {
    id: "claude",
    display_name: "Claude",
    login_url: "https://claude.ai/login",
    own_hosts: &["claude.ai", "claude.com", "anthropic.com"],
    idp_hosts: &["accounts.google.com", "appleid.apple.com"],
    login_path_prefixes: &["/login", "/logout", "/magic-link"],
    cookie_urls: &["https://claude.ai/", "https://claude.com/"],
    anchor_url: "https://claude.ai/robots.txt",
    prelude: Prelude::OrgList {
        list_path: "/api/organizations",
        id_field: "uuid",
        capabilities_field: "capabilities",
        prefer_capability: "chat",
        usage_path_template: "/api/organizations/{id}/usage",
    },
    fields: FieldPaths {
        session_pct: "five_hour.utilization",
        weekly_pct: "seven_day.utilization",
        session_reset: "five_hour.resets_at",
        weekly_reset: "seven_day.resets_at",
        reset_format: ResetFormat::Iso8601,
    },
};

/// `ChatGPT` / Codex（chatgpt.com）。端點與欄位為假設，未經真實帳號驗證。
///
/// 假設 `primary_window` 為 5 小時視窗、`secondary_window` 為每週視窗。
pub const CODEX: Provider = Provider {
    id: "codex",
    display_name: "ChatGPT / Codex",
    login_url: "https://chatgpt.com/auth/login",
    own_hosts: &["chatgpt.com", "openai.com"],
    idp_hosts: &[
        "accounts.google.com",
        "appleid.apple.com",
        "login.microsoftonline.com",
        "login.live.com",
    ],
    login_path_prefixes: &["/auth/login", "/auth/logout", "/log-in", "/u/login"],
    cookie_urls: &[
        "https://chatgpt.com/",
        "https://auth.openai.com/",
        "https://openai.com/",
    ],
    anchor_url: "https://chatgpt.com/robots.txt",
    prelude: Prelude::BearerFromSession {
        session_path: "/api/auth/session",
        token_field: "accessToken",
        usage_path: "/backend-api/wham/usage",
    },
    fields: FieldPaths {
        session_pct: "rate_limit.primary_window.used_percent",
        weekly_pct: "rate_limit.secondary_window.used_percent",
        session_reset: "rate_limit.primary_window.reset_at",
        weekly_reset: "rate_limit.secondary_window.reset_at",
        reset_format: ResetFormat::UnixSeconds,
    },
};

/// 目前支援帳號同步的供應商（Cursor / Copilot / Gemini 端點未確認，僅支援本機 JSON 檔）。
pub const SUPPORTED: [&Provider; 2] = [&CODEX, &CLAUDE];

/// 依識別碼尋找供應商。
#[must_use]
pub fn find(id: &str) -> Option<&'static Provider> {
    SUPPORTED.iter().copied().find(|p| p.id == id)
}

/// 導覽目的地的分類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavClass {
    /// 供應商官方網域
    Own,
    /// 官方網域上的登入頁
    OwnLogin,
    /// 允許的身分提供者網域
    IdentityProvider,
    /// 不在白名單內（一律阻擋）
    Blocked,
}

/// 從 `https://` 網址取出（小寫主機, 路徑）；非 HTTPS、含使用者資訊或主機無效時回傳 `None`。
#[must_use]
pub fn split_https(url: &str) -> Option<(String, String)> {
    let rest = url.trim().strip_prefix("https://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.is_empty() || authority.contains(['@', '\\', ' ']) {
        return None;
    }
    let host = match authority.rsplit_once(':') {
        Some((h, "443")) => h,
        Some(_) => return None,
        None => authority,
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let valid = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'));
    if !valid {
        return None;
    }
    let tail = &rest[end..];
    let path_end = tail.find(['?', '#']).unwrap_or(tail.len());
    let path = if tail[..path_end].is_empty() {
        "/".to_string()
    } else {
        tail[..path_end].to_string()
    };
    Some((host, path))
}

fn host_matches(host: &str, allowed: &[&str]) -> bool {
    allowed.iter().any(|base| {
        host == *base
            || host
                .strip_suffix(base)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

impl Provider {
    /// 判斷某個頂層導覽網址屬於哪一類。
    #[must_use]
    pub fn classify(&self, url: &str) -> NavClass {
        let Some((host, path)) = split_https(url) else {
            return NavClass::Blocked;
        };
        if host_matches(&host, self.own_hosts) {
            let is_login = self.login_path_prefixes.iter().any(|prefix| {
                path == *prefix
                    || path
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with('/'))
            });
            if is_login {
                NavClass::OwnLogin
            } else {
                NavClass::Own
            }
        } else if host_matches(&host, self.idp_hosts) {
            NavClass::IdentityProvider
        } else {
            NavClass::Blocked
        }
    }
}

/// 把網址化簡為「主機 — 不含查詢字串的網址」，供唯讀網址列顯示（避免把一次性代碼留在畫面上）。
#[must_use]
pub fn display_address(url: &str) -> String {
    match split_https(url) {
        Some((host, path)) => format!("{host}  —  https://{host}{path}"),
        None => "（非 HTTPS 頁面）".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_and_rejects_urls() {
        assert_eq!(
            split_https("https://Claude.AI/login?x=1#y"),
            Some(("claude.ai".to_string(), "/login".to_string()))
        );
        assert_eq!(
            split_https("https://chatgpt.com"),
            Some(("chatgpt.com".to_string(), "/".to_string()))
        );
        assert_eq!(split_https("http://claude.ai/"), None);
        assert_eq!(split_https("https://claude.ai@evil.example/"), None);
        assert_eq!(split_https("https://claude.ai:8443/"), None);
        assert_eq!(split_https("javascript:alert(1)"), None);
    }

    #[test]
    fn classifies_navigation_targets() {
        assert_eq!(CLAUDE.classify("https://claude.ai/new"), NavClass::Own);
        assert_eq!(
            CLAUDE.classify("https://claude.ai/login?returnTo=%2F"),
            NavClass::OwnLogin
        );
        assert_eq!(
            CLAUDE.classify("https://claude.ai/login/callback"),
            NavClass::OwnLogin
        );
        assert_eq!(CLAUDE.classify("https://claude.ai/loginx"), NavClass::Own);
        assert_eq!(
            CLAUDE.classify("https://accounts.google.com/o/oauth2/v2/auth"),
            NavClass::IdentityProvider
        );
        assert_eq!(
            CODEX.classify("https://auth.openai.com/log-in"),
            NavClass::OwnLogin
        );
        // 仿冒網域：後綴相同但不是子網域
        assert_eq!(
            CLAUDE.classify("https://evilclaude.ai/login"),
            NavClass::Blocked
        );
        assert_eq!(
            CLAUDE.classify("https://claude.ai.evil.example/login"),
            NavClass::Blocked
        );
        assert_eq!(CLAUDE.classify("https://chatgpt.com/"), NavClass::Blocked);
        assert_eq!(CLAUDE.classify("http://claude.ai/"), NavClass::Blocked);
    }

    #[test]
    fn display_address_drops_query() {
        assert_eq!(
            display_address("https://claude.ai/login?code=secret"),
            "claude.ai  —  https://claude.ai/login"
        );
        assert_eq!(display_address("about:blank"), "（非 HTTPS 頁面）");
    }

    #[test]
    fn every_provider_starts_on_its_own_login_page() {
        for p in SUPPORTED {
            assert_eq!(p.classify(p.login_url), NavClass::OwnLogin, "{}", p.id);
            assert_eq!(p.classify(p.anchor_url), NavClass::Own, "{}", p.id);
            assert_eq!(find(p.id), Some(p));
        }
        assert_eq!(find("gemini"), None);
    }
}
