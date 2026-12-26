//! 與 `codex app-server` 的交談：一行一則 JSON（省略 `jsonrpc` 欄位）。
//!
//! 只送出四則訊息：`initialize`、`initialized`、`account/read` 與 `account/rateLimits/read`，然後關閉輸入。
//! 不開始任何對話，也不回答 Codex 的要求。用戶端名稱誠實寫 `DeskKit`。
//! 出處：`openai/codex` 的 `codex-rs/app-server/README.md` 與 `app-server-protocol`。
#![forbid(unsafe_code)]

use serde_json::{Value, json};

use super::diagnostics::{self, Step};
use super::local::{Trouble, parse_version};
use super::reports::{self, Report};
use crate::local_program::{Chat, RunFault};

/// 一次最多略過幾則不相干的訊息（通知）。
const MAX_SKIPPED: usize = 200;

/// 讀取帳號狀態與額度。外層的錯誤是程式本身的問題，內層是沒有用量的原因。
pub(super) fn ask(
    service: &'static str,
    chat: &mut dyn Chat,
) -> Result<Result<Report, Trouble>, RunFault> {
    diagnostics::at(service, Step::SignIn);
    let client = json!({
        "clientInfo": {
            "name": "deskkit",
            "title": "DeskKit",
            "version": env!("CARGO_PKG_VERSION"),
        }
    });
    let hello = match call(chat, 1, "initialize", &client)? {
        Reply::Result(value) => value,
        Reply::Error(_) => return Ok(Err(Trouble::Unreadable)),
        // 舊版沒有 app-server：印出說明後就結束
        Reply::Ended => return Ok(Err(Trouble::TooOld)),
    };
    // `名稱/0.55.0 (…)`
    let agent = hello.get("userAgent").and_then(Value::as_str);
    let version = agent
        .and_then(|agent| agent.split_once('/'))
        .and_then(|(_, rest)| parse_version(rest));
    if let Some(version) = version {
        diagnostics::version(service, version);
    }
    chat.send(&json!({"method": "initialized", "params": {}}).to_string())?;
    let account = match call(chat, 2, "account/read", &json!({}))? {
        Reply::Result(value) => value,
        Reply::Error(_) => return Ok(Err(Trouble::Unreadable)),
        Reply::Ended => return Ok(Err(Trouble::Failed)),
    };
    let kind = account.pointer("/account/type").and_then(Value::as_str);
    let needs_sign_in = ["requiresOpenaiAuth", "requires_openai_auth"]
        .iter()
        .any(|name| account.get(name).and_then(Value::as_bool) == Some(true));
    match kind {
        Some("chatgpt") => diagnostics::signed_in(service, true),
        None if needs_sign_in => return Ok(Ok(Report::SignedOut)),
        // API 金鑰、其他雲端服務：沒有 ChatGPT 方案的額度
        _ => {
            diagnostics::signed_in(service, true);
            return Ok(Err(Trouble::NoPlan));
        }
    }
    diagnostics::at(service, Step::Usage);
    Ok(
        match call(chat, 3, "account/rateLimits/read", &json!({}))? {
            Reply::Result(value) => Ok(reports::codex(&value)),
            Reply::Error(error) => Ok(refusal(&error)),
            Reply::Ended => Err(Trouble::Failed),
        },
    )
}

/// 沒有額度的原因；錯誤文字只用來分類，不顯示也不記錄。
fn refusal(error: &Value) -> Report {
    let reason = error.pointer("/data/reason").and_then(Value::as_str);
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_lowercase();
    if reason == Some("usageUnavailable") {
        Report::Nothing
    } else if message.contains("401") || message.contains("authentication required") {
        Report::SignedOut
    } else if message.contains("429") {
        Report::Busy
    } else {
        Report::Nothing
    }
}

enum Reply {
    Result(Value),
    Error(Value),
    /// 程式結束了，沒有回答
    Ended,
}

fn call(chat: &mut dyn Chat, id: u64, method: &str, params: &Value) -> Result<Reply, RunFault> {
    chat.send(&json!({"id": id, "method": method, "params": params}).to_string())?;
    for _ in 0..MAX_SKIPPED {
        let Some(line) = chat.next()? else {
            return Ok(Reply::Ended);
        };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // 有 `method` 的是通知或對方的要求：都不處理
        let ours = message.get("id").and_then(Value::as_u64) == Some(id);
        if !ours || message.get("method").is_some() {
            continue;
        }
        return Ok(match (message.get("result"), message.get("error")) {
            (Some(result), _) => Reply::Result(result.clone()),
            (None, Some(error)) => Reply::Error(error.clone()),
            (None, None) => Reply::Error(Value::Null),
        });
    }
    Err(RunFault::TooMuchOutput)
}
