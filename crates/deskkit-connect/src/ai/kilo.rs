//! Kilo Code（AI Gateway）。
//!
//! 出處：<https://kilo.ai/docs/gateway/oauth>。官方開放給第三方：本機應用程式在登入時自行登錄
//! （RFC 7591），不需要密鑰；只要求唯讀的 `kilo-gateway:profile.read`。
//!
//! 更新用的權杖用過就作廢，而且重送會讓整個授權失效：沒收到回應時不重送，請使用者重新登入；
//! 服務回 503 或附上 `Retry-After` 時沒有處理這個請求，保留登入並延後再試。

use serde_json::{Value, json};

use super::{
    Call, Connector, Fault, Link, Session, Unit, UsageSnapshot, balance, https_url, number,
    read_tokens, unreadable,
};

const LOGIN: &str = "uts.kiloapps.io";
const ISSUER: &str = "https://uts.kiloapps.io";
const API: &str = "ai-gateway.kilo.ai";
const SCOPE: &str = "kilo-gateway:profile.read";
const RESOURCE: &str = "https://ai-gateway.kilo.ai";
const TOKEN_PATH: &str = "/token";
const CALLBACK_PATH: &str = "/callback";

pub(super) struct Kilo;

impl Connector for Kilo {
    fn id(&self) -> &'static str {
        "kilo"
    }

    fn hosts(&self) -> &'static [&'static str] {
        &[LOGIN, API]
    }

    fn sign_in_domain(&self) -> &'static str {
        LOGIN
    }

    fn renew_only_once(&self) -> bool {
        true
    }

    fn sign_in(&self, link: &Link<'_>) -> Result<Session, String> {
        let attempt = link.attempt(None, "127.0.0.1", CALLBACK_PATH)?;
        let registration = json!({
            "client_name": "DeskKit",
            "redirect_uris": [attempt.redirect_uri],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        });
        let registered = link
            .token(&Call::json(LOGIN, "/register", &registration))
            .map_err(Fault::text)?;
        let client_id = registered
            .get("client_id")
            .and_then(Value::as_str)
            .filter(|id| id.starts_with(ISSUER) && id.len() <= 256)
            .ok_or("登錄回應欄位不完整")?;
        link.browse(&https_url(
            LOGIN,
            "/authorize",
            &[
                ("response_type", "code"),
                ("client_id", client_id),
                ("redirect_uri", &attempt.redirect_uri),
                ("scope", SCOPE),
                ("resource", RESOURCE),
                ("state", &attempt.state),
                ("code_challenge", &attempt.challenge),
                ("code_challenge_method", "S256"),
            ],
        ))?;
        let grant = attempt.listener.wait(CALLBACK_PATH, &attempt.state)?;
        // 官方要求：回呼的 `iss` 不符就拒絕
        if grant.issuer.as_deref() != Some(ISSUER) {
            return Err("登入回應不屬於這個服務".to_string());
        }
        let fields = [
            ("grant_type", "authorization_code"),
            ("client_id", client_id),
            ("code", grant.code.as_str()),
            ("redirect_uri", attempt.redirect_uri.as_str()),
            ("code_verifier", attempt.verifier.as_str()),
        ];
        let value = link
            .token(&Call::form(LOGIN, TOKEN_PATH, &fields))
            .map_err(Fault::text)?;
        let session = Session {
            client_id: client_id.to_string(),
            ..Session::default()
        };
        tokens(&value, &session, link.now()).map_err(Fault::text)
    }

    fn renew(&self, link: &Link<'_>, session: &Session) -> Result<Session, Fault> {
        let fields = [
            ("grant_type", "refresh_token"),
            ("client_id", session.client_id.as_str()),
            ("refresh_token", session.refresh.as_str()),
        ];
        let value = link.token(&Call::form(LOGIN, TOKEN_PATH, &fields))?;
        tokens(&value, session, link.now())
    }

    fn usage(&self, link: &Link<'_>, session: &mut Session) -> Result<UsageSnapshot, Fault> {
        let value = link.json(&Call::get(API, "/api/v1/profile", &session.access))?;
        parse(&value)
    }

    fn revoke(&self, link: &Link<'_>, session: &Session) {
        let fields = [
            ("token", session.refresh.as_str()),
            ("token_type_hint", "refresh_token"),
            ("client_id", session.client_id.as_str()),
        ];
        let _ = link.send(&Call::form(LOGIN, "/revoke", &fields));
    }
}

/// 只要求一個範圍，所以最外層就是讀取個人資料用的權杖；範圍不同就不使用。
fn tokens(value: &Value, previous: &Session, now: i64) -> Result<Session, Fault> {
    if value.get("scope").and_then(Value::as_str) != Some(SCOPE) {
        return Err(unreadable());
    }
    read_tokens(value, previous, now)
}

/// 點數以美元計價（1 美元點數可用 1 美元）；帳號名稱與信箱不讀取。
fn parse(value: &Value) -> Result<UsageSnapshot, Fault> {
    balance(number(value.pointer("/balance/credits")), Unit::Usd)
}
