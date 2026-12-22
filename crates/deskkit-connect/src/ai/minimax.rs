//! MiniMax（M Plan）。
//!
//! 出處（官方程式 `MiniMax-AI/cli`，`src`）：`auth/oauth.ts` 的公開用戶端識別碼與裝置授權（加 PKCE），
//! `auth/refresh.ts` 的更新，`client/endpoints.ts` 的用量端點，`types/api.ts` 與
//! `output/quota-table.ts` 的欄位說明。只支援國際版（`minimax.io`）。
//!
//! 這個伺服器與 RFC 8628 不同：時間是毫秒，`expired_in` 是絕對時間，查詢時送的是 `user_code`。

use std::time::Duration;

use serde_json::Value;

use super::{
    Call, Connector, DEVICE_GRANT, Device, Fault, Link, MAX_GROUP_CHARS, ONE_WEEK, Quota, Session,
    UsageSnapshot, Window, clean_label, code_challenge_s256, number, percent, unreadable,
};

const LOGIN: &str = "account.minimax.io";
const API: &str = "api.minimax.io";
const CLIENT_ID: &str = "659cf4c1-615c-45f6-a5f6-4bf15eb476e5";
const TOKEN_PATH: &str = "/oauth2/token";
/// 官方程式另外要求 `openid profile`；讀取用量用不到，不要求。
const SCOPE: &str = "coding_plan";
/// 額度狀態：不限量，或目前方案沒有這一項。
const STATUS_UNLIMITED: u64 = 3;

pub(super) struct MiniMax;

impl Connector for MiniMax {
    fn id(&self) -> &'static str {
        "minimax"
    }

    fn hosts(&self) -> &'static [&'static str] {
        &[LOGIN, API]
    }

    fn sign_in_domain(&self) -> &'static str {
        "minimax.io"
    }

    fn sign_in(&self, link: &Link<'_>) -> Result<Session, String> {
        let verifier = link.world.random(32)?;
        let state = link.world.random(16)?;
        let challenge = code_challenge_s256(&verifier);
        let fields = [
            ("client_id", CLIENT_ID),
            ("scope", SCOPE),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("state", state.as_str()),
        ];
        let value = link
            .token(&Call::form(LOGIN, "/oauth2/device/code", &fields))
            .map_err(Fault::text)?;
        let text = |key: &str| value.get(key).and_then(Value::as_str);
        if text("state") != Some(&state) {
            return Err("登入回應不屬於這次登入".to_string());
        }
        let (Some(code), Some(url)) = (text("user_code"), text("verification_uri")) else {
            return Err("裝置授權回應欄位不完整".to_string());
        };
        let now = u64::try_from(link.now()).unwrap_or(0).saturating_mul(1000);
        let millis = |key: &str| value.get(key).and_then(Value::as_u64);
        let device = Device {
            code: code.to_string(),
            interval: Duration::from_millis(millis("interval").filter(|v| *v > 0).unwrap_or(3000)),
            expires: Duration::from_millis(millis("expired_in").unwrap_or(0).saturating_sub(now)),
        };
        link.show_device_page(url, code)?;
        let fields = [
            ("grant_type", DEVICE_GRANT),
            ("client_id", CLIENT_ID),
            ("user_code", device.code.as_str()),
            ("code_verifier", verifier.as_str()),
        ];
        let granted = link.wait_for_device(&device, |link| {
            let mut reply = link.send(&Call::form(LOGIN, TOKEN_PATH, &fields))?;
            // 還沒同意時是 200 加 `status: pending`：換成規格裡的寫法，共用同一個等待流程
            let pending = reply
                .json()
                .is_some_and(|v| v.get("status").and_then(Value::as_str) == Some("pending"));
            if pending {
                reply.status = 400;
                reply.body = r#"{"error":"authorization_pending"}"#.to_string();
            }
            Ok(reply)
        })?;
        tokens(&granted, &Session::default()).map_err(Fault::text)
    }

    fn renew(&self, link: &Link<'_>, session: &Session) -> Result<Session, Fault> {
        let fields = [
            ("grant_type", "refresh_token"),
            ("refresh_token", session.refresh.as_str()),
            ("client_id", CLIENT_ID),
        ];
        tokens(
            &link.token(&Call::form(LOGIN, TOKEN_PATH, &fields))?,
            session,
        )
    }

    fn usage(&self, link: &Link<'_>, session: &mut Session) -> Result<UsageSnapshot, Fault> {
        let call = Call::get(API, "/v1/token_plan/remains", &session.access);
        parse(&link.json(&call)?).ok_or_else(unreadable)
    }
}

/// `expired_in` 是絕對時間（毫秒）。
fn tokens(value: &Value, previous: &Session) -> Result<Session, Fault> {
    let text = |key: &str| value.get(key).and_then(Value::as_str);
    let access = text("access_token").filter(|t| !t.is_empty());
    let (Some("success"), Some(access)) = (text("status"), access) else {
        return Err(unreadable());
    };
    Ok(Session {
        access: access.to_string(),
        refresh: text("refresh_token")
            .filter(|t| !t.is_empty())
            .map_or_else(|| previous.refresh.clone(), str::to_string),
        expires_at: value
            .get("expired_in")
            .and_then(Value::as_i64)
            .map_or(0, |ms| ms / 1000),
        ..previous.clone()
    })
}

/// 只採用官方明確寫出的剩餘百分比。
///
/// `*_usage_count` 在新舊回應中分別是已用與剩餘，官方程式也只能用百分比回推；沒有百分比時
/// 無法確定，當作沒有資料。每週的 `weekly_boost_permille` 只放大顯示上限，不影響剩餘比例。
fn parse(value: &Value) -> Option<UsageSnapshot> {
    let code = value.pointer("/base_resp/status_code")?.as_i64()?;
    let models = value.get("model_remains")?.as_array()?;
    if code != 0 {
        return None;
    }
    let mut quotas = Vec::new();
    for model in models {
        let group = group(model.get("model_name").and_then(Value::as_str)?);
        let time = |key: &str| model.get(key).and_then(Value::as_u64);
        let mut push = |kind: &str, length: Option<u64>, end: &str| {
            let field = |suffix: &str| model.get(format!("current_{kind}_{suffix}"));
            if field("status").and_then(Value::as_u64) == Some(STATUS_UNLIMITED) {
                return;
            }
            let Some(used) = number(field("remaining_percent")).and_then(|p| percent(100.0 - p))
            else {
                return;
            };
            quotas.push(Quota {
                group: group.clone(),
                window: length.map_or(Window::Unknown, Window::Seconds),
                used,
                reset: time(end).map(|ms| ms / 1000).filter(|at| *at > 0),
            });
        };
        let length = time("end_time")
            .zip(time("start_time"))
            .and_then(|(end, start)| end.checked_sub(start))
            .map(|ms| ms / 1000)
            .filter(|secs| *secs > 0);
        push("interval", length, "end_time");
        push("weekly", Some(ONE_WEEK), "weekly_end_time");
    }
    // 只有一組額度時不必再寫群組名稱
    if let Some(first) = quotas.first().map(|q: &Quota| q.group.clone())
        && quotas.iter().all(|q| q.group == first)
    {
        for quota in &mut quotas {
            quota.group.clear();
        }
    }
    UsageSnapshot::new(None, quotas)
}

/// 額度名稱；中文名稱與官方程式的中文介面相同。
fn group(name: &str) -> String {
    match name {
        "general" => "通用".to_string(),
        "video" => "影片".to_string(),
        other => clean_label(other, MAX_GROUP_CHARS),
    }
}
