//! `OpenRouter`：官方授權頁（PKCE）換得長期 API 金鑰；用量取自公開的點數端點。

use serde_json::{Value, json};

use super::{Call, Fault, Link, Service, unreadable};
use crate::ai_login::{
    OPENROUTER_CREDITS_PATH, OPENROUTER_HOST, OPENROUTER_KEY_PATH, OPENROUTER_KEYS_URL,
    OPENROUTER_NO_CREDITS, OpenRouterCredential, UsageSnapshot, parse_openrouter_credits,
    parse_openrouter_key, split_https_url,
};

pub(in crate::ai_login) const HOSTS: &[&str] = &[OPENROUTER_HOST];

/// 只讀得到這把金鑰自己的預算時顯示的名稱。
const KEY_BUDGET: &str = "金鑰預算";

pub(in crate::ai_login) struct OpenRouter;

impl Service for OpenRouter {
    type Saved = OpenRouterCredential;

    fn key(&self) -> &'static str {
        "openrouter"
    }

    fn reach(&self) -> &'static [&'static str] {
        HOSTS
    }

    /// 金鑰不會到期。
    fn expiry_of(&self, _saved: &OpenRouterCredential) -> i64 {
        0
    }

    fn refreshable(&self, _saved: &OpenRouterCredential) -> bool {
        false
    }

    fn refresh(
        &self,
        _link: &Link<'_>,
        _saved: &OpenRouterCredential,
    ) -> Result<OpenRouterCredential, Fault> {
        Err(Fault::Expired)
    }

    /// 讀不到帳戶點數（例如金鑰沒有這個權限）時，退回這把金鑰自己的預算。
    fn read(
        &self,
        link: &Link<'_>,
        saved: &mut OpenRouterCredential,
    ) -> Result<UsageSnapshot, Fault> {
        let get = |path| link.text(&Call::get(OPENROUTER_HOST, path, &saved.api_key));
        match get(OPENROUTER_CREDITS_PATH) {
            Ok(body) => parse_openrouter_credits(&body),
            // 服務要求等待：不再送第二個請求
            Err(fault @ Fault::Later { wait: Some(_), .. }) => return Err(fault),
            // 官方說明：不是管理用的金鑰讀取帳戶點數會收到 403
            Err(denied) => {
                let own = parse_openrouter_key(&get(OPENROUTER_KEY_PATH)?);
                // 卡片上寫明這是金鑰自己的預算，不是帳戶點數
                return own.map(|usage| usage.with_plan(KEY_BUDGET)).ok_or_else(|| {
                    if denied == Fault::Refused {
                        // 讀得到，但這把金鑰沒有設定上限：說明原因，不當成格式錯誤
                        Fault::Failed(OPENROUTER_NO_CREDITS.to_string())
                    } else {
                        unreadable()
                    }
                });
            }
        }
        .ok_or_else(unreadable)
    }
}

/// 用授權碼換取 API 金鑰。
pub(in crate::ai_login) fn exchange(
    link: &Link<'_>,
    code: &str,
    verifier: &str,
) -> Result<OpenRouterCredential, String> {
    let body = json!({
        "code": code,
        "code_verifier": verifier,
        "code_challenge_method": "S256",
    });
    let (host, path) = split_https_url(OPENROUTER_KEYS_URL).ok_or("OpenRouter 交換端點格式錯誤")?;
    let parsed = link
        .token(&Call::json(host, path, &body))
        .map_err(Fault::text)?;
    let api_key = parsed
        .get("key")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty())
        .ok_or("交換回應缺少 key 欄位")?
        .to_string();
    Ok(OpenRouterCredential { api_key })
}
