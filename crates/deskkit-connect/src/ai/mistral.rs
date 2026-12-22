//! Mistral（Vibe）。
//!
//! 出處：
//! - 官方程式 `mistralai/mistral-vibe` 的 `vibe/setup/auth/`：`_oidc_config.py` 的簽發者、公開用戶端
//!   識別碼、回呼網址與 audience，`_oidc_service.py` 的授權碼流程，`_cli_oidc_platform_credentials.py`
//!   與 `_oidc_tenant.py` 說明 API 收的是 ID 權杖加上組織標頭。
//! - 用量是公開（beta）的 `GET /v1/billing/budget`：
//!   <https://docs.mistral.ai/llms/api/endpoint/beta/billing/llms.txt>。沒有席位或權限時回 403。

use serde_json::Value;

use super::{
    Call, Connector, FIVE_HOURS, Fault, Link, ONE_MONTH, ONE_WEEK, Quota, Session, UsageSnapshot,
    Window, base64url_decode, https_url, number, percent, read_tokens, safe_id, time_of,
    unreadable,
};

const LOGIN: &str = "auth.mistral.ai";
const ISSUER: &str = "https://auth.mistral.ai";
const API: &str = "api.mistral.ai";
const AUDIENCE: &str = "https://api.mistral.ai";
const CLIENT_ID: &str = "829da7e7-628f-4795-829a-8cca609c76d4";
/// 官方登錄的回呼網址是固定的 `http://127.0.0.1:8766/callback`。
const CALLBACK_PORT: u16 = 8766;
const CALLBACK_PATH: &str = "/callback";
/// 官方程式另外要求 `email profile`；讀取用量用不到，不要求。
const SCOPE: &str = "openid offline_access";

pub(super) struct Mistral;

impl Connector for Mistral {
    fn id(&self) -> &'static str {
        "mistral"
    }

    fn hosts(&self) -> &'static [&'static str] {
        &[LOGIN, API]
    }

    fn sign_in_domain(&self) -> &'static str {
        LOGIN
    }

    fn sign_in(&self, link: &Link<'_>) -> Result<Session, String> {
        let config = discover(link).map_err(Fault::text)?;
        let authorize = endpoint(&config, "authorization_endpoint").map_err(Fault::text)?;
        let token = endpoint(&config, "token_endpoint").map_err(Fault::text)?;
        let attempt = link
            .attempt(Some(CALLBACK_PORT), "127.0.0.1", CALLBACK_PATH)
            .map_err(|_| "本機的 8766 連接埠正在使用中，請稍後再試".to_string())?;
        let nonce = link.world.random(16)?;
        link.browse(&https_url(
            LOGIN,
            &authorize,
            &[
                ("response_type", "code"),
                ("client_id", CLIENT_ID),
                ("redirect_uri", &attempt.redirect_uri),
                ("scope", SCOPE),
                ("state", &attempt.state),
                ("nonce", &nonce),
                ("code_challenge", &attempt.challenge),
                ("code_challenge_method", "S256"),
                ("audience", AUDIENCE),
            ],
        ))?;
        let grant = attempt.listener.wait(CALLBACK_PATH, &attempt.state)?;
        let fields = [
            ("grant_type", "authorization_code"),
            ("code", grant.code.as_str()),
            ("redirect_uri", attempt.redirect_uri.as_str()),
            ("client_id", CLIENT_ID),
            ("code_verifier", attempt.verifier.as_str()),
        ];
        let value = link
            .token(&Call::form(LOGIN, &token, &fields))
            .map_err(Fault::text)?;
        tokens(&value, &Session::default(), link.now(), Some(&nonce)).map_err(Fault::text)
    }

    fn renew(&self, link: &Link<'_>, session: &Session) -> Result<Session, Fault> {
        let token = endpoint(&discover(link)?, "token_endpoint")?;
        let fields = [
            ("grant_type", "refresh_token"),
            ("refresh_token", session.refresh.as_str()),
            ("client_id", CLIENT_ID),
        ];
        let value = link.token(&Call::form(LOGIN, &token, &fields))?;
        tokens(&value, session, link.now(), None)
    }

    fn usage(&self, link: &Link<'_>, session: &mut Session) -> Result<UsageSnapshot, Fault> {
        if session.org.is_empty() {
            let path = "/v1/users/me/workspaces?limit=100&offset=0";
            let list = link.json(&Call::get(API, path, &session.access))?;
            let (org, workspace) = first_workspace(&list)
                .ok_or_else(|| Fault::Failed("這個帳號沒有工作區".to_string()))?;
            session.org = org;
            session.workspace = workspace;
        }
        let call = Call {
            headers: &[
                ("x-external-organization-id", &session.org),
                ("x-external-workspace-id", &session.workspace),
            ],
            ..Call::get(API, "/v1/billing/budget", &session.access)
        };
        parse(&link.json(&call)?).ok_or_else(unreadable)
    }

    fn revoke(&self, link: &Link<'_>, session: &Session) {
        let Ok(path) = discover(link).and_then(|c| endpoint(&c, "revocation_endpoint")) else {
            return;
        };
        let fields = [
            ("token", session.refresh.as_str()),
            ("token_type_hint", "refresh_token"),
            ("client_id", CLIENT_ID),
        ];
        let _ = link.send(&Call::form(LOGIN, &path, &fields));
    }
}

fn discover(link: &Link<'_>) -> Result<Value, Fault> {
    let config = link.json(&Call::get(LOGIN, "/.well-known/openid-configuration", ""))?;
    if config.get("issuer").and_then(Value::as_str) == Some(ISSUER) {
        Ok(config)
    } else {
        Err(unreadable())
    }
}

/// 端點的路徑；不在簽發者主機上的端點一律不用（權杖不會送到別的地方）。
fn endpoint(config: &Value, key: &str) -> Result<String, Fault> {
    config
        .get(key)
        .and_then(Value::as_str)
        .and_then(|url| url.strip_prefix(ISSUER))
        .filter(|path| path.starts_with('/') && !path.contains(['?', '#']))
        .map(str::to_string)
        .ok_or_else(unreadable)
}

/// API 收的是 ID 權杖：把它當成 `access` 保存，到期時間取自權杖本身的 `exp`。
///
/// 權杖直接由簽發者的 HTTPS 端點取得，內容只用來確認是這次登入發出的，不當成身分證明。
fn tokens(
    value: &Value,
    previous: &Session,
    now: i64,
    nonce: Option<&str>,
) -> Result<Session, Fault> {
    let mut session = read_tokens(value, previous, now)?;
    let token = value
        .get("id_token")
        .and_then(Value::as_str)
        .ok_or_else(unreadable)?;
    let claims = claims(token).ok_or_else(unreadable)?;
    let text = |key: &str| claims.get(key).and_then(Value::as_str);
    if text("iss") != Some(ISSUER) || (nonce.is_some() && text("nonce") != nonce) {
        return Err(Fault::Failed("登入回應不屬於這次登入".to_string()));
    }
    session.access = token.to_string();
    session.expires_at = claims
        .get("exp")
        .and_then(Value::as_i64)
        .ok_or_else(unreadable)?;
    Ok(session)
}

fn claims(token: &str) -> Option<Value> {
    serde_json::from_slice(&base64url_decode(token.split('.').nth(1)?)?).ok()
}

/// 與官方程式相同：使用清單中的第一個工作區。
fn first_workspace(value: &Value) -> Option<(String, String)> {
    let list = value.get("workspaces")?.as_array()?;
    list.iter()
        .find_map(|w| Some((safe_id(w.get("organization_id"))?, safe_id(w.get("id"))?)))
}

/// 有時段明細時列出認得的時段；沒有時只有整個月的額度。
fn parse(value: &Value) -> Option<UsageSnapshot> {
    let budget = value.get("vibe_budget")?;
    let quota = |entry: &Value, seconds: u64, reset: &str| {
        let used = percent(number(entry.get("usage_percentage"))?)?;
        let reset = time_of(entry.get(reset));
        Some(Quota::plain(Window::Seconds(seconds), used, reset))
    };
    let windows = budget.get("windows").and_then(Value::as_array);
    let mut quotas: Vec<Quota> = [("5h", FIVE_HOURS), ("week", ONE_WEEK), ("month", ONE_MONTH)]
        .into_iter()
        .filter_map(|(name, seconds)| {
            let entry = windows?
                .iter()
                .find(|w| w.get("name").and_then(Value::as_str) == Some(name))?;
            quota(entry, seconds, "resets_at")
        })
        .collect();
    if quotas.is_empty() {
        quotas.extend(quota(budget, ONE_MONTH, "reset_at"));
    }
    UsageSnapshot::new(None, quotas)
}
