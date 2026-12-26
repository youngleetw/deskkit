//! Poe。
//!
//! 出處：<https://creator.poe.com/docs/external-applications/sign-in-with-poe>（授權碼加 PKCE，
//! `localhost` 回呼不必登錄）與 <https://creator.poe.com/docs/resources/usage-api>。
//!
//! 官方只提供 `apikey:create` 一種範圍：換到的是可以使用點數的 API 金鑰，`DeskKit` 只用來讀取餘額。
//! 金鑰沒有更新機制，到期或在網站刪除後要重新登入。

use serde_json::Value;

use super::{
    Call, Connector, Fault, Link, Session, Unit, UsageSnapshot, balance, expiry, https_url, number,
    unreadable,
};

const API: &str = "api.poe.com";
const SITE: &str = "poe.com";
const CALLBACK_PATH: &str = "/callback";

pub(super) struct Poe;

impl Connector for Poe {
    fn id(&self) -> &'static str {
        "poe"
    }

    fn hosts(&self) -> &'static [&'static str] {
        &[API]
    }

    fn sign_in_domain(&self) -> &'static str {
        SITE
    }

    fn sign_in(&self, link: &Link<'_>) -> Result<Session, String> {
        let client_id =
            deskkit_common::ai_providers::POE_CLIENT_ID.ok_or("這個版本沒有內建 Poe 登入")?;
        sign_in(link, client_id)
    }

    fn renew(&self, _link: &Link<'_>, _session: &Session) -> Result<Session, Fault> {
        Err(Fault::Expired)
    }

    fn usage(&self, link: &Link<'_>, session: &mut Session) -> Result<UsageSnapshot, Fault> {
        let value = link.json(&Call::get(API, "/usage/current_balance", &session.access))?;
        parse(&value)
    }
}

pub(super) fn sign_in(link: &Link<'_>, client_id: &str) -> Result<Session, String> {
    let attempt = link.attempt(None, "localhost", CALLBACK_PATH)?;
    link.browse(&https_url(
        SITE,
        "/oauth/authorize",
        &[
            ("client_id", client_id),
            ("redirect_uri", &attempt.redirect_uri),
            ("response_type", "code"),
            ("scope", "apikey:create"),
            ("code_challenge", &attempt.challenge),
            ("code_challenge_method", "S256"),
            ("state", &attempt.state),
        ],
    ))?;
    let grant = attempt.listener.wait(CALLBACK_PATH, &attempt.state)?;
    let fields = [
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", grant.code.as_str()),
        ("redirect_uri", attempt.redirect_uri.as_str()),
        ("code_verifier", attempt.verifier.as_str()),
    ];
    let value = link
        .token(&Call::form(API, "/token", &fields))
        .map_err(Fault::text)?;
    let key = value
        .get("api_key")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty())
        .ok_or_else(|| unreadable().text())?;
    Ok(Session {
        access: key.to_string(),
        expires_at: expiry(value.get("api_key_expires_in"), link.now()),
        ..Session::default()
    })
}

fn parse(value: &Value) -> Result<UsageSnapshot, Fault> {
    balance(number(value.get("current_point_balance")), Unit::Points)
}
