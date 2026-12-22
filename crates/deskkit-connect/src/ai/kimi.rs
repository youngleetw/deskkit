//! Kimi Code。
//!
//! 出處（官方程式 `MoonshotAI/kimi-code`，`packages/account/src`）：`constants.ts` 的公開用戶端
//! 識別碼與登入主機、`oauth.ts` 的裝置授權與更新、`managed-usage.ts` 的用量欄位與單位。
//! 官方程式另外送出裝置名稱、系統版本與程式版本的標頭；`DeskKit` 不是那個程式，一律不送。

use serde_json::Value;

use super::{
    Call, Connector, DEVICE_GRANT, FIVE_HOURS, Fault, Link, ONE_MONTH, ONE_WEEK, Quota, Session,
    UsageSnapshot, Window, number, percent, read_device, read_tokens, time_of, unreadable,
};

const LOGIN: &str = "auth.kimi.com";
const API: &str = "api.kimi.com";
const CLIENT_ID: &str = "17e5f671-d194-4dfb-9706-5516cb48c098";
const TOKEN_PATH: &str = "/api/oauth/token";

pub(super) struct Kimi;

impl Connector for Kimi {
    fn id(&self) -> &'static str {
        "kimi"
    }

    fn hosts(&self) -> &'static [&'static str] {
        &[LOGIN, API]
    }

    fn sign_in_domain(&self) -> &'static str {
        "kimi.com"
    }

    /// 官方程式沒有指定範圍，伺服器也沒有說明可以縮小到哪些：同樣不指定。
    fn sign_in(&self, link: &Link<'_>) -> Result<Session, String> {
        let start = Call::form(
            LOGIN,
            "/api/oauth/device_authorization",
            &[("client_id", CLIENT_ID)],
        );
        let value = link.token(&start).map_err(Fault::text)?;
        let (device, url, code) = read_device(&value).ok_or("裝置授權回應欄位不完整")?;
        link.show_device_page(&url, &code)?;
        let fields = [
            ("client_id", CLIENT_ID),
            ("device_code", device.code.as_str()),
            ("grant_type", DEVICE_GRANT),
        ];
        let granted = link.wait_for_device(&device, |link| {
            link.send(&Call::form(LOGIN, TOKEN_PATH, &fields))
        })?;
        read_tokens(&granted, &Session::default(), link.now()).map_err(Fault::text)
    }

    fn renew(&self, link: &Link<'_>, session: &Session) -> Result<Session, Fault> {
        let fields = [
            ("client_id", CLIENT_ID),
            ("grant_type", "refresh_token"),
            ("refresh_token", session.refresh.as_str()),
        ];
        // 官方程式把更新時的 401 與 403 都視為要重新登入
        let value = match link.token(&Call::form(LOGIN, TOKEN_PATH, &fields)) {
            Err(Fault::Refused) => return Err(Fault::Expired),
            other => other?,
        };
        read_tokens(&value, session, link.now())
    }

    fn usage(&self, link: &Link<'_>, session: &mut Session) -> Result<UsageSnapshot, Fault> {
        let call = Call::get(API, "/coding/v1/usages", &session.access);
        parse(&link.json(&call)?).ok_or_else(unreadable)
    }
}

/// `used_ratio` 是 0–1 的已用比例。`limit_month_code` 是 `limit_month_total` 的一部分，不另外列。
fn parse(value: &Value) -> Option<UsageSnapshot> {
    let usages = value.get("usages")?;
    let quotas = [
        ("limit_5h", FIVE_HOURS),
        ("limit_7d", ONE_WEEK),
        ("limit_month_total", ONE_MONTH),
    ]
    .into_iter()
    .filter_map(|(key, seconds)| {
        let entry = usages.get(key)?;
        let used = percent(number(entry.get("used_ratio"))? * 100.0)?;
        let reset = time_of(entry.get("reset_time"));
        Some(Quota::plain(Window::Seconds(seconds), used, reset))
    })
    .collect();
    UsageSnapshot::new(None, quotas)
}
