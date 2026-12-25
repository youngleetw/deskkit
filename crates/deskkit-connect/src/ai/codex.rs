//! ChatGPT／Codex：Sign in with `ChatGPT` 的權杖端點，以及 Codex 的用量端點（未正式發布）。

use serde_json::Value;

use super::{Call, Fault, Link, Service, unreadable};
use crate::ai_login::{
    CODEX_DISCOVERY_URL, CODEX_ISSUER, CODEX_TOKEN_URL, CODEX_USAGE_HOST, CODEX_USAGE_PATH,
    CODEX_USAGE_SCOPE, CodexCredential, LOGIN_NO_USAGE_SCOPE, UsageSnapshot, codex_credential,
    jwt_account_id, parse_wham_usage, split_https_url, token_set_from_value,
};

pub(in crate::ai_login) const HOSTS: &[&str] = &["auth.openai.com", CODEX_USAGE_HOST];

pub(in crate::ai_login) struct Codex;

impl Service for Codex {
    type Saved = CodexCredential;

    fn key(&self) -> &'static str {
        "codex"
    }

    fn reach(&self) -> &'static [&'static str] {
        HOSTS
    }

    fn expiry_of(&self, saved: &CodexCredential) -> i64 {
        saved.expires_at.max(1)
    }

    fn refreshable(&self, saved: &CodexCredential) -> bool {
        !saved.refresh_token.is_empty()
    }

    /// 每次更新都會換一個更新權杖；不帶 `scope`。
    fn refresh(&self, link: &Link<'_>, saved: &CodexCredential) -> Result<CodexCredential, Fault> {
        let fields = [
            ("grant_type", "refresh_token"),
            ("refresh_token", saved.refresh_token.as_str()),
            ("client_id", saved.client_id.as_str()),
            ("resource", "https://api.openai.com/v1"),
        ];
        let parsed = token(link, &fields)?;
        let (access_token, refresh_token, expires_at) =
            token_set_from_value(&parsed, link.now()).ok_or_else(unreadable)?;
        // 更新的回應不一定附上 ID 權杖：沒有時沿用上次的，帳號識別碼與重新登入的提示才不會遺失
        let id_token = parsed
            .get("id_token")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| saved.id_token.clone());
        let account_id = id_token
            .as_deref()
            .and_then(jwt_account_id)
            .unwrap_or_else(|| saved.account_id.clone());
        Ok(CodexCredential {
            client_id: saved.client_id.clone(),
            account_id,
            access_token,
            refresh_token,
            id_token,
            expires_at,
            scopes: saved.scopes.clone(),
        })
    }

    fn read(&self, link: &Link<'_>, saved: &mut CodexCredential) -> Result<UsageSnapshot, Fault> {
        let account = [("ChatGPT-Account-Id", saved.account_id.as_str())];
        let call = Call {
            headers: if saved.account_id.is_empty() {
                &[]
            } else {
                &account
            },
            ..Call::get(CODEX_USAGE_HOST, CODEX_USAGE_PATH, &saved.access_token)
        };
        parse_wham_usage(&link.text(&call)?).ok_or_else(unreadable)
    }

    fn withdraw(&self, link: &Link<'_>, saved: &CodexCredential) {
        let Some(endpoint) = discovery_value(link, "revocation_endpoint") else {
            return;
        };
        let Some((host, path)) = split_https_url(&endpoint) else {
            return;
        };
        let fields = [
            ("token", saved.refresh_token.as_str()),
            ("token_type_hint", "refresh_token"),
            ("client_id", saved.client_id.as_str()),
        ];
        let _ = link.send(&Call::form(host, path, &fields));
    }
}

fn token(link: &Link<'_>, fields: &[(&str, &str)]) -> Result<Value, Fault> {
    let (host, path) = split_https_url(CODEX_TOKEN_URL).ok_or_else(unreadable)?;
    link.token(&Call::form(host, path, fields))
}

/// 向 `OpenAI` discovery 端點讀取指定欄位（取不到時回傳 `None`，不影響主流程）。
fn discovery_value(link: &Link<'_>, key: &str) -> Option<String> {
    let (host, path) = split_https_url(CODEX_DISCOVERY_URL)?;
    let config = link.json(&Call::get(host, path, "")).ok()?;
    config.get(key)?.as_str().map(str::to_string)
}

/// 用授權碼換取權杖（公開用戶端，不需要 client secret）。
pub(in crate::ai_login) fn exchange(
    link: &Link<'_>,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    client_id: &str,
    nonce: &str,
    previous: Option<&CodexCredential>,
) -> Result<CodexCredential, String> {
    let fields = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
        ("client_id", client_id),
        ("resource", "https://api.openai.com/v1"),
    ];
    let parsed = token(link, &fields).map_err(Fault::text)?;
    // 發行者以 discovery 公布的為準；取不到時用官方文件寫明的值
    let issuer = discovery_value(link, "issuer").unwrap_or_else(|| CODEX_ISSUER.to_string());
    let credential = codex_credential(&parsed, &issuer, client_id, nonce, previous)?;
    // 官方文件要求先看實際同意的範圍：只同意登入時讀不到用量，不留下沒有用的登入
    if !credential.scopes.iter().any(|s| s == CODEX_USAGE_SCOPE) {
        if previous.is_none() {
            Codex.withdraw(link, &credential);
        }
        return Err(LOGIN_NO_USAGE_SCOPE.to_string());
    }
    Ok(credential)
}
