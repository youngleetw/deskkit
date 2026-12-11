//! 背景抓取時注入官方頁面的同源請求腳本，以及其回傳訊息的解讀。
//!
//! 腳本只在 `--fetch` 模式、於供應商自己的官方網域上執行；它以該頁面的同源 `fetch` 讀取用量端點，
//! **只把常數表列出的欄位（數字或短字串）**傳回宿主程序。cookie、存取權杖與完整回應本文都留在
//! `WebView` 內，不會離開瀏覽器程序。登入視窗（`--login`）不注入任何腳本。
#![forbid(unsafe_code)]

use serde_json::Value;

use crate::providers::{Prelude, Provider};
use crate::usage::{Outcome, interpret};

/// 腳本共用的前段：訊息回傳、路徑投影與同源 GET。
const SCRIPT_HEAD: &str = r"
const post=o=>{o.nonce=NONCE;window.chrome.webview.postMessage(JSON.stringify(o));};
const pick=(o,p)=>p.split('.').reduce((v,k)=>(v!==null&&typeof v==='object')?v[k]:undefined,o);
const leaf=v=>(typeof v==='number'&&Number.isFinite(v))?v:((typeof v==='string'&&v.length<=40)?v:null);
const isJson=r=>(r.headers.get('content-type')||'').includes('json');
const denied=r=>r.type==='opaqueredirect'||((r.status===401||r.status===403)&&isJson(r));
const get=(u,h)=>fetch(u,{method:'GET',credentials:'same-origin',cache:'no-store',redirect:'manual',headers:Object.assign({'Accept':'application/json'},h||{})});
";

/// 前置步驟：組織清單 → 用量端點。
const SCRIPT_ORG_LIST: &str = r"
const list=await get(P.list);
if(denied(list)){post({kind:'signed_out'});return;}
if(!list.ok||!isJson(list)){post({kind:'error',reason:'http_'+list.status});return;}
const orgs=await list.json();
if(!Array.isArray(orgs)||orgs.length===0){post({kind:'error',reason:'no_org'});return;}
const org=orgs.find(o=>o&&Array.isArray(o[P.caps])&&o[P.caps].includes(P.prefer))||orgs[0];
const id=org?org[P.idField]:null;
if(typeof id!=='string'||!/^[0-9a-zA-Z-]{8,64}$/.test(id)){post({kind:'error',reason:'no_org'});return;}
const usage=await get(P.usage.replace('{id}',id));
";

/// 前置步驟：工作階段權杖（只留在頁面內）→ 用量端點。
const SCRIPT_BEARER: &str = r"
const sess=await get(P.session);
if(denied(sess)){post({kind:'signed_out'});return;}
if(!sess.ok||!isJson(sess)){post({kind:'error',reason:'http_'+sess.status});return;}
const sj=await sess.json();
const tok=sj?sj[P.tokenField]:null;
if(typeof tok!=='string'||tok.length===0){post({kind:'signed_out'});return;}
const usage=await get(P.usage,{'Authorization':'Bearer '+tok});
";

/// 腳本共用的後段：只投影常數表列出的欄位。
const SCRIPT_TAIL: &str = r"
if(denied(usage)){post({kind:'signed_out'});return;}
if(!usage.ok||!isJson(usage)){post({kind:'error',reason:'http_'+usage.status});return;}
const data=await usage.json();
const values={};
for(const p of PATHS)values[p]=leaf(pick(data,p));
post({kind:'ok',values});
";

/// 產生某供應商的抓取腳本；`nonce` 用來確認回傳訊息出自本腳本。
#[must_use]
pub fn build_fetch_script(provider: &Provider, nonce: &str) -> String {
    let (params, prelude) = match provider.prelude {
        Prelude::OrgList {
            list_path,
            id_field,
            capabilities_field,
            prefer_capability,
            usage_path_template,
        } => (
            serde_json::json!({
                "list": list_path,
                "idField": id_field,
                "caps": capabilities_field,
                "prefer": prefer_capability,
                "usage": usage_path_template,
            }),
            SCRIPT_ORG_LIST,
        ),
        Prelude::BearerFromSession {
            session_path,
            token_field,
            usage_path,
        } => (
            serde_json::json!({
                "session": session_path,
                "tokenField": token_field,
                "usage": usage_path,
            }),
            SCRIPT_BEARER,
        ),
    };
    let paths = Value::from(provider.fields.all().to_vec());
    let nonce_json = Value::from(nonce);
    format!(
        "(async()=>{{const NONCE={nonce_json},PATHS={paths},P={params};{SCRIPT_HEAD}\
         try{{{prelude}{SCRIPT_TAIL}}}catch(e){{post({{kind:'error',reason:'exception'}});}}}})();"
    )
}

/// 與腳本 `pick` / `leaf` 等價的 Rust 投影（供單元測試以假設樣本驗證欄位路徑）。
#[cfg(test)]
fn project(data: &Value, paths: &[&str]) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    for path in paths {
        let mut cur = Some(data);
        for key in path.split('.') {
            cur = cur.and_then(|v| v.as_object()).and_then(|o| o.get(key));
        }
        let leaf = match cur {
            Some(Value::Number(n)) if n.as_f64().is_some_and(f64::is_finite) => {
                Value::Number(n.clone())
            }
            Some(Value::String(s)) if s.chars().count() <= 40 => Value::String(s.clone()),
            _ => Value::Null,
        };
        out.insert((*path).to_string(), leaf);
    }
    out
}

/// 把錯誤原因化簡為安全的短代碼（僅小寫英數與底線）。
fn sanitize_reason(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
        .take(32)
        .collect();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

/// 解讀腳本回傳的訊息；`nonce` 不符或格式無法辨識時回傳 `None`（忽略該訊息）。
#[must_use]
pub fn parse_message(provider: &Provider, nonce: &str, raw: &str) -> Option<Outcome> {
    let value: Value = serde_json::from_str(raw).ok()?;
    let obj = value.as_object()?;
    if obj.get("nonce").and_then(Value::as_str) != Some(nonce) {
        return None;
    }
    match obj.get("kind").and_then(Value::as_str)? {
        "ok" => {
            let values = obj.get("values").and_then(Value::as_object)?;
            Some(interpret(&provider.fields, values))
        }
        "signed_out" => Some(Outcome::SignedOut),
        "error" => Some(Outcome::Error(sanitize_reason(
            obj.get("reason").and_then(Value::as_str).unwrap_or(""),
        ))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{CLAUDE, CODEX};
    use crate::usage::Quota;

    /// **假設樣本**（未經真實帳號驗證）：claude.ai `/api/organizations/<id>/usage`。
    const CLAUDE_SAMPLE: &str = r#"{
        "five_hour": {"utilization": 42.0, "resets_at": "2026-01-02T03:04:05.123456+00:00"},
        "seven_day": {"utilization": 28.6, "resets_at": "2026-01-08T00:00:00Z"},
        "seven_day_opus": null,
        "extra_usage": {"is_enabled": false}
    }"#;

    /// **假設樣本**（未經真實帳號驗證）：chatgpt.com `/backend-api/wham/usage`。
    const CODEX_SAMPLE: &str = r#"{
        "plan_type": "plus",
        "rate_limit": {
            "allowed": true,
            "limit_reached": false,
            "primary_window": {"used_percent": 17, "limit_window_seconds": 18000,
                               "reset_after_seconds": 3600, "reset_at": 1767322800},
            "secondary_window": {"used_percent": 63, "limit_window_seconds": 604800,
                                 "reset_after_seconds": 86400, "reset_at": 1767830400}
        },
        "credits": {"has_credits": false, "balance": "0"}
    }"#;

    fn outcome_for(provider: &Provider, sample: &str) -> Outcome {
        let data: Value = serde_json::from_str(sample).unwrap();
        let values = project(&data, &provider.fields.all());
        let msg = serde_json::json!({"nonce": "n1", "kind": "ok", "values": values}).to_string();
        parse_message(provider, "n1", &msg).unwrap()
    }

    #[test]
    fn claude_assumed_sample_maps_to_percentages() {
        assert_eq!(
            outcome_for(&CLAUDE, CLAUDE_SAMPLE),
            Outcome::Ok(Quota {
                session_pct: Some(42),
                weekly_pct: Some(29),
                session_reset: Some(1_767_323_045),
                weekly_reset: Some(1_767_830_400),
            })
        );
    }

    #[test]
    fn codex_assumed_sample_maps_to_percentages() {
        assert_eq!(
            outcome_for(&CODEX, CODEX_SAMPLE),
            Outcome::Ok(Quota {
                session_pct: Some(17),
                weekly_pct: Some(63),
                session_reset: Some(1_767_322_800),
                weekly_reset: Some(1_767_830_400),
            })
        );
    }

    #[test]
    fn missing_fields_become_error_not_guesses() {
        assert_eq!(
            outcome_for(
                &CLAUDE,
                r#"{"five_hour": null, "renamed": {"utilization": 5}}"#
            ),
            Outcome::Error("missing_fields".to_string())
        );
        // 只缺每週欄位：保留已知的短時段數值，每週留空而非臆測
        assert_eq!(
            outcome_for(
                &CLAUDE,
                r#"{"five_hour": {"utilization": 7}, "seven_day": null}"#
            ),
            Outcome::Ok(Quota {
                session_pct: Some(7),
                weekly_pct: None,
                session_reset: None,
                weekly_reset: None,
            })
        );
        // 型別不符（字串百分比、超長字串）一律視為缺失
        assert_eq!(
            outcome_for(
                &CODEX,
                r#"{"rate_limit": {"primary_window": {"used_percent": "17"}}}"#
            ),
            Outcome::Error("missing_fields".to_string())
        );
    }

    #[test]
    fn messages_require_matching_nonce_and_known_kind() {
        assert_eq!(
            parse_message(&CLAUDE, "n1", r#"{"nonce":"n1","kind":"signed_out"}"#),
            Some(Outcome::SignedOut)
        );
        assert_eq!(
            parse_message(&CLAUDE, "n1", r#"{"nonce":"other","kind":"signed_out"}"#),
            None
        );
        assert_eq!(
            parse_message(
                &CLAUDE,
                "n1",
                r#"{"nonce":"n1","kind":"error","reason":"HTTP_500 <b>"}"#
            ),
            Some(Outcome::Error("_500b".to_string()))
        );
        assert_eq!(parse_message(&CLAUDE, "n1", "not json"), None);
        assert_eq!(
            parse_message(&CLAUDE, "n1", r#"{"nonce":"n1","kind":"??"}"#),
            None
        );
    }

    #[test]
    fn script_embeds_constants_and_never_touches_cookies_or_forms() {
        for provider in [&CLAUDE, &CODEX] {
            let script = build_fetch_script(provider, "abc\"123");
            assert!(script.contains(r#"NONCE="abc\"123""#));
            for path in provider.fields.all() {
                assert!(script.contains(path), "{path}");
            }
            for banned in [
                "document.cookie",
                "password",
                "localStorage",
                "sessionStorage",
                "querySelector",
                "addEventListener",
                "XMLHttpRequest",
                "http://",
                "https://",
            ] {
                assert!(!script.contains(banned), "{banned}");
            }
        }
        assert!(build_fetch_script(&CLAUDE, "n").contains("/api/organizations/{id}/usage"));
        assert!(build_fetch_script(&CODEX, "n").contains("/backend-api/wham/usage"));
    }
}
