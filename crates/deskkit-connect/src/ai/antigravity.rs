//! Google Antigravity：使用 Antigravity 的登入身分（用戶端識別碼），用量端點未正式發布。
//!
//! 請求只帶權杖與 `DeskKit` 自己的 `User-Agent`；`loadCodeAssist`／`onboardUser` 必填的 `metadata`
//! 一律寫「未指明」（列舉名稱見公開的 `google-gemini/gemini-cli`，`code_assist/types.ts`），不自稱
//! Antigravity 或任何平台。服務因此拒絕時，就顯示無法更新。

use std::time::Duration;

use serde_json::{Value, json};

use super::{Call, Fault, Link, Service, unreadable};
use crate::ai_login::{
    AntigravityAccount, GEMINI_CLIENT_ID, GEMINI_CLIENT_SECRET, GEMINI_CODEASSIST_HOST,
    GEMINI_LOAD_PATH, GEMINI_ONBOARD_PATH, GEMINI_QUOTA_HOST, GEMINI_QUOTA_PATH, GEMINI_TOKEN_URL,
    GeminiCredential, UsageSnapshot, antigravity_project_fields, parse_antigravity_usage,
    split_https_url, tier_id_or_default, token_lifetime, token_set_from_value,
};

pub(in crate::ai_login) const HOSTS: &[&str] = &[
    "oauth2.googleapis.com",
    GEMINI_CODEASSIST_HOST,
    GEMINI_QUOTA_HOST,
];

pub(in crate::ai_login) struct Antigravity;

impl Service for Antigravity {
    type Saved = GeminiCredential;

    fn key(&self) -> &'static str {
        "gemini"
    }

    fn reach(&self) -> &'static [&'static str] {
        HOSTS
    }

    fn expiry_of(&self, saved: &GeminiCredential) -> i64 {
        saved.expires_at.max(1)
    }

    fn refreshable(&self, saved: &GeminiCredential) -> bool {
        !saved.refresh_token.is_empty()
    }

    /// 不帶 `scope`：沿用登入時同意的範圍，以前的登入照常有效。回應不一定附上新的更新權杖。
    fn refresh(
        &self,
        link: &Link<'_>,
        saved: &GeminiCredential,
    ) -> Result<GeminiCredential, Fault> {
        let fields = [
            ("grant_type", "refresh_token"),
            ("refresh_token", saved.refresh_token.as_str()),
            ("client_id", GEMINI_CLIENT_ID),
            ("client_secret", GEMINI_CLIENT_SECRET),
        ];
        let parsed = token(link, &fields)?;
        let text = |key: &str| {
            parsed
                .get(key)
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
        };
        Ok(GeminiCredential {
            access_token: text("access_token").ok_or_else(unreadable)?,
            refresh_token: text("refresh_token").unwrap_or_else(|| saved.refresh_token.clone()),
            expires_at: link.now() + token_lifetime(&parsed),
            ..saved.clone()
        })
    }

    /// 憑證缺少專案識別碼時先開通（登入時開通失敗的補救）；被拒絕時不再送出用量請求。
    fn read(&self, link: &Link<'_>, saved: &mut GeminiCredential) -> Result<UsageSnapshot, Fault> {
        let recently = link.now().saturating_sub(saved.onboarded_at) < ONBOARD_GAP_SECS;
        if saved.project_id.is_empty() && !recently {
            match onboard(link, &saved.access_token) {
                Ok(account) => {
                    saved.onboarded_at = link.now();
                    adopt(saved, account);
                }
                Err(fault @ (Fault::Expired | Fault::Refused | Fault::Later { .. })) => {
                    return Err(fault);
                }
                Err(_) => {}
            }
        }
        let body = if saved.project_id.is_empty() {
            json!({})
        } else {
            json!({ "project": saved.project_id })
        };
        let call = Call {
            bearer: &saved.access_token,
            ..Call::json(GEMINI_QUOTA_HOST, GEMINI_QUOTA_PATH, &body)
        };
        parse_antigravity_usage(&link.text(&call)?)
            .map(|snapshot| snapshot.with_plan(&saved.plan_name))
            .ok_or_else(unreadable)
    }
}

/// 開通完成但服務沒有給專案時，隔多久再試一次；每次更新用量都重做只會更快被限流。
const ONBOARD_GAP_SECS: i64 = 86_400;
/// 開通的查詢次數與間隔（間隔與公開的 `google-gemini/gemini-cli` 相同）。
const ONBOARD_TRIES: u32 = 4;
const ONBOARD_WAIT: Duration = Duration::from_secs(5);

fn adopt(saved: &mut GeminiCredential, account: AntigravityAccount) {
    if !account.project_id.is_empty() {
        saved.project_id = account.project_id;
        saved.tier_id = account.tier_id;
        saved.plan_name = account.plan_name;
    }
}

fn token(link: &Link<'_>, fields: &[(&str, &str)]) -> Result<Value, Fault> {
    let (host, path) = split_https_url(GEMINI_TOKEN_URL).ok_or_else(unreadable)?;
    link.token(&Call::form(host, path, fields))
}

/// 用授權碼換取權杖，並取得專案；另外回傳開通時遇到的失敗。這個用戶端有公開的 client secret（所有安裝共用），交換時一併送出。
pub(in crate::ai_login) fn exchange(
    link: &Link<'_>,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<(GeminiCredential, Option<Fault>), String> {
    let fields = [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
        ("client_id", GEMINI_CLIENT_ID),
        ("client_secret", GEMINI_CLIENT_SECRET),
    ];
    let parsed = token(link, &fields).map_err(Fault::text)?;
    let (access_token, refresh_token, expires_at) =
        token_set_from_value(&parsed, link.now()).ok_or("權杖回應欄位不完整")?;
    // 開通失敗時仍保存憑證；原因交給呼叫端，被限流或拒絕時不會緊接著又送一次
    let (account, trouble) = match onboard(link, &access_token) {
        Ok(account) => (account, None),
        Err(fault) => (AntigravityAccount::default(), Some(fault)),
    };
    let onboarded_at = if trouble.is_none() { link.now() } else { 0 };
    let credential = GeminiCredential {
        access_token,
        refresh_token,
        expires_at,
        project_id: account.project_id,
        tier_id: account.tier_id,
        plan_name: account.plan_name,
        onboarded_at,
    };
    Ok((credential, trouble))
}

/// 先以 `loadCodeAssist` 查詢既有專案；沒有時以 `onboardUser` 建立並輪詢至完成
/// （次數有上限）。服務說完成就不再送出，即使沒有給專案；這時回傳已取得的欄位。
fn onboard(link: &Link<'_>, access_token: &str) -> Result<AntigravityAccount, Fault> {
    let metadata = json!({
        "ideType": "IDE_UNSPECIFIED",
        "platform": "PLATFORM_UNSPECIFIED",
        "pluginType": "PLUGIN_UNSPECIFIED",
    });
    let post = |path: &str, body: &Value| {
        link.text(&Call {
            bearer: access_token,
            ..Call::json(GEMINI_CODEASSIST_HOST, path, body)
        })
    };
    let body = post(GEMINI_LOAD_PATH, &json!({ "metadata": metadata }))?;
    let mut account = antigravity_project_fields(&body);
    if !account.project_id.is_empty() {
        return Ok(account);
    }
    let request = json!({
        "tier_id": tier_id_or_default(&account.tier_id),
        "metadata": metadata,
    });
    for attempt in 0..ONBOARD_TRIES {
        if attempt > 0 && link.world.pause(ONBOARD_WAIT).is_err() {
            break;
        }
        let parsed: Value =
            serde_json::from_str(&post(GEMINI_ONBOARD_PATH, &request)?).unwrap_or(Value::Null);
        if parsed.get("done").and_then(Value::as_bool) == Some(true) {
            let result = parsed.get("response").or_else(|| parsed.get("result"));
            let done = antigravity_project_fields(&result.unwrap_or(&Value::Null).to_string());
            if !done.project_id.is_empty() {
                account.project_id = done.project_id;
                account.tier_id = done.tier_id;
                if !done.plan_name.is_empty() {
                    account.plan_name = done.plan_name;
                }
            }
            break;
        }
    }
    Ok(account)
}
