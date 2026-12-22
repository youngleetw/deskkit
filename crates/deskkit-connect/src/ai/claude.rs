//! Claude：使用 Claude Code 的登入身分（用戶端識別碼），用量端點未正式發布。
//!
//! 請求只帶權杖、`DeskKit` 自己的 `User-Agent` 與協定版本標頭 `anthropic-beta`（說明請求使用 `OAuth`
//! 權杖，不代表是哪個程式）。服務因此拒絕時，就顯示無法更新。

use super::{Call, Fault, Link, Service, unreadable};
use crate::ai_login::{
    CLAUDE_BETA_HEADER, CLAUDE_CLIENT_ID, CLAUDE_SCOPES, CLAUDE_TOKEN_URL, CLAUDE_USAGE_HOST,
    CLAUDE_USAGE_PATH, ClaudeCredential, UsageSnapshot, parse_claude_usage, split_https_url,
    token_set_from_value,
};

pub(in crate::ai_login) const HOSTS: &[&str] = &["console.anthropic.com", CLAUDE_USAGE_HOST];

pub(in crate::ai_login) struct Claude;

impl Service for Claude {
    type Saved = ClaudeCredential;

    fn key(&self) -> &'static str {
        "claude"
    }

    fn reach(&self) -> &'static [&'static str] {
        HOSTS
    }

    fn expiry_of(&self, saved: &ClaudeCredential) -> i64 {
        saved.expires_at.max(1)
    }

    fn refreshable(&self, saved: &ClaudeCredential) -> bool {
        !saved.refresh_token.is_empty()
    }

    fn refresh(
        &self,
        link: &Link<'_>,
        saved: &ClaudeCredential,
    ) -> Result<ClaudeCredential, Fault> {
        let fields = [
            ("grant_type", "refresh_token"),
            ("refresh_token", saved.refresh_token.as_str()),
            ("client_id", CLAUDE_CLIENT_ID),
            ("scope", CLAUDE_SCOPES),
        ];
        token(link, &fields)
    }

    fn read(&self, link: &Link<'_>, saved: &mut ClaudeCredential) -> Result<UsageSnapshot, Fault> {
        let call = Call {
            headers: &[("anthropic-beta", CLAUDE_BETA_HEADER)],
            ..Call::get(CLAUDE_USAGE_HOST, CLAUDE_USAGE_PATH, &saved.access_token)
        };
        parse_claude_usage(&link.text(&call)?).ok_or_else(unreadable)
    }
}

fn token(link: &Link<'_>, fields: &[(&str, &str)]) -> Result<ClaudeCredential, Fault> {
    let (host, path) = split_https_url(CLAUDE_TOKEN_URL).ok_or_else(unreadable)?;
    let parsed = link.token(&Call::form(host, path, fields))?;
    let (access_token, refresh_token, expires_at) =
        token_set_from_value(&parsed, link.now()).ok_or_else(unreadable)?;
    Ok(ClaudeCredential {
        access_token,
        refresh_token,
        expires_at,
    })
}

/// 用授權碼換取權杖。
pub(in crate::ai_login) fn exchange(
    link: &Link<'_>,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<ClaudeCredential, String> {
    let fields = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
        ("client_id", CLAUDE_CLIENT_ID),
    ];
    token(link, &fields).map_err(Fault::text)
}
