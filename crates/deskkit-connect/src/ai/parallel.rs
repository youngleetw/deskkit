//! Parallel（搜尋與研究 API）。依官方文件製作，還沒有用真實帳號測試過。
//!
//! 出處：<https://docs.parallel.ai/integrations/oauth>。官方讓應用程式自行登錄用戶端（沒有密鑰）；
//! 只要求 Account API 的 `balance:read`，不能搜尋、建立金鑰或儲值。

use serde_json::{Value, json};

use super::keys::NO_DATA;
use super::{
    Call, Connector, Fault, Link, Session, Unit, UsageSnapshot, balance, https_url, number,
    read_tokens, unreadable,
};

const LOGIN: &str = "platform.parallel.ai";
const ISSUER: &str = "https://platform.parallel.ai/getServiceKeys";
const API: &str = "api.parallel.ai";
const SCOPE: &str = "balance:read";
const RESOURCE: &str = "https://api.parallel.ai/account/service";
const TOKEN_PATH: &str = "/getServiceKeys/token";
const CALLBACK_PATH: &str = "/callback";

pub(super) struct Parallel;

impl Connector for Parallel {
    fn id(&self) -> &'static str {
        "parallel"
    }

    fn hosts(&self) -> &'static [&'static str] {
        &[LOGIN, API]
    }

    fn sign_in_domain(&self) -> &'static str {
        LOGIN
    }

    /// 每次更新都會換一組，舊的作廢。
    fn renew_only_once(&self) -> bool {
        true
    }

    fn sign_in(&self, link: &Link<'_>) -> Result<Session, String> {
        let attempt = link.attempt(None, "127.0.0.1", CALLBACK_PATH)?;
        let registration = json!({
            "client_name": "DeskKit",
            "redirect_uris": [attempt.redirect_uri],
        });
        let registered = link
            .token(&Call::json(
                LOGIN,
                "/getServiceKeys/register",
                &registration,
            ))
            .map_err(Fault::text)?;
        let client_id = super::safe_id(registered.get("client_id")).ok_or("登錄回應欄位不完整")?;
        link.browse(&https_url(
            LOGIN,
            "/getServiceKeys/authorize",
            &[
                ("response_type", "code"),
                ("client_id", &client_id),
                ("redirect_uri", &attempt.redirect_uri),
                ("scope", SCOPE),
                ("resource", RESOURCE),
                ("state", &attempt.state),
                ("code_challenge", &attempt.challenge),
                ("code_challenge_method", "S256"),
            ],
        ))?;
        let grant = attempt.listener.wait(CALLBACK_PATH, &attempt.state)?;
        if grant.issuer.as_deref() != Some(ISSUER) {
            return Err("登入回應不屬於這個服務".to_string());
        }
        let fields = [
            ("grant_type", "authorization_code"),
            ("code", grant.code.as_str()),
            ("client_id", client_id.as_str()),
            ("redirect_uri", attempt.redirect_uri.as_str()),
            ("code_verifier", attempt.verifier.as_str()),
        ];
        let value = link
            .token(&Call::form(LOGIN, TOKEN_PATH, &fields))
            .map_err(Fault::text)?;
        let session = Session {
            client_id,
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
        let call = Call::get(API, "/account/service/v1/balance", &session.access);
        parse(&link.json(&call)?)
    }

    fn revoke(&self, link: &Link<'_>, session: &Session) {
        let fields = [("token", session.refresh.as_str())];
        let _ = link.send(&Call::form(LOGIN, "/getServiceKeys/token/revoke", &fields));
    }
}

/// 權杖的範圍比要求的大就不使用。
fn tokens(value: &Value, previous: &Session, now: i64) -> Result<Session, Fault> {
    let scope = value.get("scope").and_then(Value::as_str);
    if scope.is_some_and(|scope| scope != SCOPE) {
        return Err(unreadable());
    }
    read_tokens(value, previous, now)
}

/// 以帳單付款的組織餘額永遠是 0：沒有餘額可以顯示。
fn parse(value: &Value) -> Result<UsageSnapshot, Fault> {
    if value.get("will_invoice").and_then(Value::as_bool) != Some(false) {
        return Err(Fault::Failed(NO_DATA.to_string()));
    }
    let cents = number(value.get("credit_balance_cents"));
    balance(cents.map(|c| c / 100.0), Unit::Usd)
}
