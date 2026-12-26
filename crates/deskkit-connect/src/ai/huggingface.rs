//! Hugging Face。
//!
//! 出處：<https://huggingface.co/docs/hub/oauth>（自己登錄的公開應用程式，裝置授權，不需要密鑰）與
//! <https://huggingface.co/.well-known/openapi.json> 的 `GET /api/settings/billing/credits`。
//! 官方沒有寫明讀取點數餘額需要哪個範圍；只要求名稱最接近的 `read-billing`，被拒絕就顯示無法更新。

use serde_json::Value;

use super::{
    Call, Connector, DEVICE_GRANT, Fault, Link, Session, Unit, UsageSnapshot, balance, number,
    read_device, read_tokens,
};

const HOST: &str = "huggingface.co";
const TOKEN_PATH: &str = "/oauth/token";
const SCOPE: &str = "read-billing";

pub(super) struct HuggingFace;

fn client_id() -> Result<&'static str, Fault> {
    deskkit_common::ai_providers::HUGGINGFACE_CLIENT_ID
        .ok_or_else(|| Fault::Failed("這個版本沒有內建 Hugging Face 登入".to_string()))
}

impl Connector for HuggingFace {
    fn id(&self) -> &'static str {
        "huggingface"
    }

    fn hosts(&self) -> &'static [&'static str] {
        &[HOST]
    }

    fn sign_in_domain(&self) -> &'static str {
        HOST
    }

    fn sign_in(&self, link: &Link<'_>) -> Result<Session, String> {
        sign_in(link, client_id().map_err(Fault::text)?)
    }

    fn renew(&self, link: &Link<'_>, session: &Session) -> Result<Session, Fault> {
        // 沿用登入時的識別碼：換了內建識別碼的版本仍能更新
        let fields = [
            ("grant_type", "refresh_token"),
            ("refresh_token", session.refresh.as_str()),
            ("client_id", session.client_id.as_str()),
        ];
        let value = link.token(&Call::form(HOST, TOKEN_PATH, &fields))?;
        read_tokens(&value, session, link.now())
    }

    fn usage(&self, link: &Link<'_>, session: &mut Session) -> Result<UsageSnapshot, Fault> {
        let call = Call::get(HOST, "/api/settings/billing/credits", &session.access);
        parse(&link.json(&call)?)
    }

    fn revoke(&self, link: &Link<'_>, session: &Session) {
        let fields = [
            ("token", session.access.as_str()),
            ("client_id", session.client_id.as_str()),
        ];
        let _ = link.send(&Call::form(HOST, "/oauth/revoke", &fields));
    }
}

pub(super) fn sign_in(link: &Link<'_>, client_id: &str) -> Result<Session, String> {
    let fields = [("client_id", client_id), ("scope", SCOPE)];
    let value = link
        .token(&Call::form(HOST, "/oauth/device", &fields))
        .map_err(Fault::text)?;
    let (device, url, code) = read_device(&value).ok_or("裝置授權回應欄位不完整")?;
    link.show_device_page(&url, &code)?;
    let fields = [
        ("grant_type", DEVICE_GRANT),
        ("device_code", device.code.as_str()),
        ("client_id", client_id),
    ];
    let granted = link.wait_for_device(&device, |link| {
        link.send(&Call::form(HOST, TOKEN_PATH, &fields))
    })?;
    let session = Session {
        client_id: client_id.to_string(),
        ..Session::default()
    };
    read_tokens(&granted, &session, link.now()).map_err(Fault::text)
}

/// `balanceUsd` 是目前可用的點數總額（美元）。
fn parse(value: &Value) -> Result<UsageSnapshot, Fault> {
    balance(number(value.get("balanceUsd")), Unit::Usd)
}
