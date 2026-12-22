//! `OpenCode` Go。
//!
//! 出處（官方程式 `anomalyco/opencode`，`packages/core/src`）：`plugin/provider/opencode.ts` 的
//! 用戶端識別碼、裝置授權、更新與撤銷，`usage-limits.ts` 的用量端點與欄位（`percent` 是已用比例）。
//! 沒有訂閱 Go 的工作區會收到 403：沒有額度可以顯示。

use serde_json::{Value, json};

use super::{
    Call, Connector, DEVICE_GRANT, Fault, Link, ONE_MONTH, ONE_WEEK, Quota, Session, UsageSnapshot,
    Window, number, percent, read_device, read_tokens, safe_id, time_of, unreadable,
};

const HOST: &str = "opencode.ai";
const CLIENT_ID: &str = "opencode-cli";
const TOKEN_PATH: &str = "/console/auth/device/token";

pub(super) struct OpenCode;

impl Connector for OpenCode {
    fn id(&self) -> &'static str {
        "opencode"
    }

    fn hosts(&self) -> &'static [&'static str] {
        &[HOST]
    }

    fn sign_in_domain(&self) -> &'static str {
        HOST
    }

    /// 這個伺服器沒有範圍可以選；`supports_org_scope` 讓使用者在網頁上選擇工作區。
    fn sign_in(&self, link: &Link<'_>) -> Result<Session, String> {
        let body = json!({ "client_id": CLIENT_ID, "supports_org_scope": true });
        let value = link
            .token(&Call::json(HOST, "/console/auth/device/code", &body))
            .map_err(Fault::text)?;
        let (device, url, code) = read_device(&value).ok_or("裝置授權回應欄位不完整")?;
        link.show_device_page(&absolute(&url), &code)?;
        let body = json!({
            "grant_type": DEVICE_GRANT,
            "device_code": device.code,
            "client_id": CLIENT_ID,
        });
        let granted = link.wait_for_device(&device, |link| {
            link.send(&Call::json(HOST, TOKEN_PATH, &body))
        })?;
        tokens(&granted, &Session::default(), link.now()).map_err(Fault::text)
    }

    fn renew(&self, link: &Link<'_>, session: &Session) -> Result<Session, Fault> {
        let body = json!({
            "grant_type": "refresh_token",
            "refresh_token": session.refresh,
            "client_id": CLIENT_ID,
        });
        let value = link.token(&Call::json(HOST, TOKEN_PATH, &body))?;
        tokens(&value, session, link.now())
    }

    fn usage(&self, link: &Link<'_>, session: &mut Session) -> Result<UsageSnapshot, Fault> {
        if session.org.is_empty() {
            let orgs = link.json(&Call::get(HOST, "/console/api/orgs", &session.access))?;
            session.org =
                first_org(&orgs).ok_or_else(|| Fault::Failed("這個帳號沒有工作區".to_string()))?;
        }
        let call = Call {
            headers: &[("x-opencode-org-id", &session.org)],
            ..Call::get(HOST, "/zen/go/v1/usage", &session.access)
        };
        parse(&link.json(&call)?).ok_or_else(unreadable)
    }

    fn revoke(&self, link: &Link<'_>, session: &Session) {
        let fields = [
            ("token", session.refresh.as_str()),
            ("token_type_hint", "refresh_token"),
            ("client_id", CLIENT_ID),
        ];
        let _ = link.send(&Call::form(HOST, "/console/auth/oauth/revoke", &fields));
    }
}

/// 授權頁可能是相對於 `https://opencode.ai/console/` 的路徑。
fn absolute(url: &str) -> String {
    if url.contains("://") {
        url.to_string()
    } else if url.starts_with('/') {
        format!("https://{HOST}{url}")
    } else {
        format!("https://{HOST}/console/{url}")
    }
}

fn tokens(value: &Value, previous: &Session, now: i64) -> Result<Session, Fault> {
    let mut session = read_tokens(value, previous, now)?;
    if let Some(org) = safe_id(value.get("org_id")) {
        session.org = org;
    }
    Ok(session)
}

/// 登入時沒有選工作區：與官方程式相同，依名稱再依識別碼取第一個。
fn first_org(value: &Value) -> Option<String> {
    value
        .as_array()?
        .iter()
        .filter_map(|org| {
            let name = org.get("name").and_then(Value::as_str).unwrap_or_default();
            Some((name.to_string(), safe_id(org.get("id"))?))
        })
        .min()
        .map(|(_, id)| id)
}

fn parse(value: &Value) -> Option<UsageSnapshot> {
    let usage = value.get("usage")?;
    let quotas = [
        ("rolling", Window::Rolling),
        ("weekly", Window::Seconds(ONE_WEEK)),
        ("monthly", Window::Seconds(ONE_MONTH)),
    ]
    .into_iter()
    .filter_map(|(key, window)| {
        let meter = usage.get(key)?;
        let used = percent(number(meter.get("percent"))?)?;
        Some(Quota::plain(window, used, time_of(meter.get("resetsAt"))))
    })
    .collect();
    UsageSnapshot::new(None, quotas)
}
