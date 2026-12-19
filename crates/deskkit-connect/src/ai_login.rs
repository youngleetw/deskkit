//! AI 使用量小工具的官方用量同步：以預設瀏覽器進行 `OAuth` 授權，本機 loopback 接收回呼。
//!
//! 這是 AI 使用量小工具唯一的資料來源：沒有手動輸入、也不讀取其他工具產生的本機檔案。
//!
//! 宿主本身**不載入任何 `WebView` 元件**，也沒有獨立的登入輔助程式：
//! - ChatGPT／Codex 走 `OpenAI` Sign in with ChatGPT（SIWC）授權；用量取自
//!   `chatgpt.com/backend-api/wham/usage`（第一方內部端點，非正式發布的 API 契約）。
//! - Claude 走與官方 Claude Code CLI 相同的 `OAuth` 流程；用量取自
//!   `api.anthropic.com/api/oauth/usage`（同樣未正式發布，標頭模擬官方 CLI）。
//!
//! 權杖以 DPAPI 加密保存在 `secrets/` 目錄，只有同一位 Windows 使用者可解密；
//! 小工具只收到狀態、百分比與重置時間，看不到任何權杖。
//!
//! 動作（由 `handle()` 解析）：
//! - `ai/login?<provider>`：開啟預設瀏覽器完成授權，收到回呼後保存權杖。
//! - `ai/logout?<provider>`：刪除本機權杖；Codex 另盡力呼叫撤銷端點。
//! - `ai/fetch?<provider>`：刷新必要時取得的權杖並抓取用量快照。
//!
//! 宿主狀態只有 `ok`（最近一次同步成功）與 `failed`（最近一次同步失敗）；
//! 權杖不存在或遭撤銷時，各供應商的狀態為 `signed_out`。
#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::calendar_sys;
use crate::http::{self, HttpRequest};
use crate::secret_store;
use crate::{ActionContext, LiveUpdate, spawn_job};

/// 小工具識別鍵。
const WIDGET_ID: &str = "com.deskkit.ai-usage";
/// 可同步的供應商。
const PROVIDERS: [&str; 2] = ["codex", "claude"];
/// 推送給小工具的即時狀態鍵。
const LIVE_KEY: &str = "ai_live_state";
/// 同步快取檔（與即時推送同一份內容）。
const CACHE_FILE: &str = "ai-usage.json";
/// 兩次用量抓取之間的最短間隔。
const MIN_FETCH_GAP: Duration = Duration::from_secs(60);
/// 等待瀏覽器回呼的逾時。
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(180);
/// 權杖剩餘效期低於此值時先刷新再使用。
const TOKEN_MARGIN_SECS: i64 = 90;
/// 本機回呼 HTTP 連線的讀寫逾時。
const CALLBACK_IO_TIMEOUT: Duration = Duration::from_secs(3);
/// 回呼請求本文上限（避免單筆請求耗盡記憶體；必須大於 `MAX_CODE_LEN` 加請求行開銷，
/// 否則查詢字串會在授權碼中途被切斷）。
const MAX_REQUEST_BYTES: usize = 8 * 1024;
/// 回呼查詢字串中授權碼的長度上限。
const MAX_CODE_LEN: usize = 4096;
/// 用量端點回應本文上限。
const USAGE_MAX_BODY_BYTES: usize = 256 * 1024;
/// Codex 首次登入用的公開用戶端識別碼（SIWC dynamic client）。
const CODEX_DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
/// Codex SIWC 授權與權杖端點。
const CODEX_AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
const CODEX_TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
/// Codex `OpenID` discovery 端點（讀取撤銷端點）。
const CODEX_DISCOVERY_URL: &str = "https://auth.openai.com/.well-known/openid-configuration";
/// Codex 用量端點（第一方內部端點）。
const CODEX_USAGE_HOST: &str = "chatgpt.com";
const CODEX_USAGE_PATH: &str = "/backend-api/wham/usage";
/// Codex 申請的範圍。
const CODEX_SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// Claude 授權、權杖與用量端點（與官方 Claude Code CLI 相同）。
const CLAUDE_AUTHORIZE_URL: &str = "https://claude.ai/oauth/authorize";
const CLAUDE_TOKEN_URL: &str = "https://console.anthropic.com/v1/oauth/token";
const CLAUDE_USAGE_HOST: &str = "api.anthropic.com";
const CLAUDE_USAGE_PATH: &str = "/api/oauth/usage";
/// Claude 的公開用戶端識別碼與申請範圍。
const CLAUDE_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CLAUDE_SCOPES: &str = "user:inference user:profile";
/// Claude 用量端點要求的 beta 標頭。
const CLAUDE_BETA_HEADER: &str = "oauth-2025-04-20";

/// 解析後的帳號動作。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Job {
    /// 登入（`ai/login?<provider>`）。
    Login(&'static str),
    /// 登出（`ai/logout?<provider>` 或 `ai/logout?all`）。
    Logout(&'static str),
    /// 抓取用量（`ai/fetch?<provider>`，可多次）。
    Fetch(Vec<&'static str>),
}

/// 動作路徑的解析結果。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Parsed {
    /// 不是本模組的路徑
    NotMine,
    /// 受理但不執行（來源、參數或設定不符）
    Rejected,
    /// 要執行的工作
    Run(Job),
}

/// 只允許一個登入／抓取工作同時進行。
static JOB_BUSY: AtomicBool = AtomicBool::new(false);

/// 佔用忙碌旗標的 RAII 守衛：工作結束（或執行緒建立失敗）時自動釋放。
struct BusyGuard;

impl BusyGuard {
    /// 嘗試佔用；已成功時回傳守衛，已被佔用時回傳 `None`。
    fn acquire() -> Option<Self> {
        (!JOB_BUSY.swap(true, Ordering::SeqCst)).then_some(Self)
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        JOB_BUSY.store(false, Ordering::SeqCst);
    }
}

/// 上次用量抓取時間（節流用）。
static LAST_FETCH: Mutex<Option<Instant>> = Mutex::new(None);

fn known_provider(id: &str) -> Option<&'static str> {
    PROVIDERS.iter().copied().find(|p| *p == id)
}

fn is_on(ctx: &ActionContext<'_>, key: &str, default: bool) -> bool {
    ctx.config
        .get(key)
        .map_or(default, |v| matches!(v.trim(), "on" | "true" | "1" | "yes"))
}

/// 供應商與其端點設定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// ChatGPT／Codex（SIWC）。
    Codex,
    /// Claude（與官方 Claude Code CLI 相同的流程）。
    Claude,
}

impl Provider {
    /// 由參數判斷供應商；未知時回傳 `None`。
    fn from_arg(arg: &str) -> Option<Self> {
        match arg {
            "codex" => Some(Self::Codex),
            "claude" => Some(Self::Claude),
            _ => None,
        }
    }

    /// 供應商鍵（快取檔與動作參數使用）。
    fn key(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
        }
    }

    /// 本機回呼路徑（不同供應商對回呼路徑的要求不同）。
    fn callback_path(self) -> &'static str {
        match self {
            Self::Codex => "/auth/callback",
            Self::Claude => "/callback",
        }
    }

    /// 授權後導回本機的回呼 URI；必須與權杖交換時送出的一致。
    fn redirect_uri(self, port: u16) -> String {
        match self {
            Self::Codex => format!("http://127.0.0.1:{port}/auth/callback"),
            Self::Claude => format!("http://localhost:{port}/callback"),
        }
    }
}

/// Codex 權杖組（DPAPI 加密後保存在 `secrets/ai-codex.bin`）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
struct CodexCredential {
    /// 正式用戶端識別碼（首次登入時為 `dynamic_agent_client`）。
    client_id: String,
    /// `ChatGPT` 帳號識別碼（用量端點需要；取不到時為空字串）。
    #[serde(default)]
    account_id: String,
    /// 存取權杖。
    access_token: String,
    /// 刷新權杖。
    refresh_token: String,
    /// ID 權杖（重新登入時作為 `id_token_hint`）。
    #[serde(default)]
    id_token: Option<String>,
    /// 存取權杖到期時間（Unix 秒）。
    expires_at: i64,
    /// 首次登入時申請的範圍（重新整理時不再送出）。
    #[serde(default)]
    scopes: Vec<String>,
}

/// Claude 權杖組（DPAPI 加密後保存在 `secrets/ai-claude.bin`）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
struct ClaudeCredential {
    /// 存取權杖。
    access_token: String,
    /// 刷新權杖。
    refresh_token: String,
    /// 存取權杖到期時間（Unix 秒）。
    expires_at: i64,
}

/// 讀取並解析一組 DPAPI 憑證。
fn load_credential<T: serde::de::DeserializeOwned>(data_dir: &Path, name: &str) -> Option<T> {
    secret_store::load(data_dir, name).and_then(|text| serde_json::from_str::<T>(&text).ok())
}

/// 刪除一組憑證（不存在視為成功）。
fn delete_credential(data_dir: &Path, name: &str) {
    secret_store::delete(data_dir, name);
}

/// 保存一組憑證（DPAPI 加密）。
fn save_credential<T: serde::Serialize>(
    data_dir: &Path,
    name: &str,
    value: &T,
) -> Result<(), String> {
    let text = serde_json::to_string(value).map_err(|e| format!("序列化憑證失敗: {e}"))?;
    secret_store::save(data_dir, name, &text)
}

/// 確保 `ai-host-id` 憑證存在（SIWC 的 `ext_agent_host_id`：穩定安裝識別碼）。
fn ensure_host_id(data_dir: &Path) -> Result<String, String> {
    if let Some(existing) = secret_store::load(data_dir, "ai-host-id") {
        if existing.starts_with("urn:uuid:") && existing.len() == 45 {
            return Ok(existing);
        }
    }
    let value = format!("urn:uuid:{}", uuid_v4()?);
    secret_store::save(data_dir, "ai-host-id", &value)?;
    Ok(value)
}

/// 產生 UUIDv4（16 組隨機位元組，依 RFC 4122 設定版本與變體位元）。
fn uuid_v4() -> Result<String, String> {
    let mut bytes = [0_u8; 16];
    calendar_sys::fill_random(&mut bytes)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut text = String::with_capacity(36);
    for (idx, byte) in bytes.iter().enumerate() {
        if matches!(idx, 4 | 6 | 8 | 10) {
            text.push('-');
        }
        let _ = write!(text, "{byte:02x}");
    }
    Ok(text)
}

/// base64url 字母表（無填充）。
const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// 無填充的 base64url 編碼（RFC 4648 §5）。
fn base64url_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let n = u32::from(b0) << 16 | u32::from(b1) << 8 | u32::from(b2);
        out.push(char::from(
            B64_ALPHABET[usize::try_from(n >> 18).unwrap_or(0)],
        ));
        out.push(char::from(
            B64_ALPHABET[usize::try_from(n >> 12 & 0x3f).unwrap_or(0)],
        ));
        if chunk.len() > 1 {
            out.push(char::from(
                B64_ALPHABET[usize::try_from(n >> 6 & 0x3f).unwrap_or(0)],
            ));
        }
        if chunk.len() > 2 {
            out.push(char::from(
                B64_ALPHABET[usize::try_from(n & 0x3f).unwrap_or(0)],
            ));
        }
    }
    out
}

/// base64url 解碼；字元無效或填充錯誤時回傳 `None`（容忍缺少填充）。
fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let mut table = [255_u8; 256];
    for (idx, ch) in B64_ALPHABET.iter().enumerate() {
        table[usize::from(*ch)] = u8::try_from(idx).unwrap_or(0);
    }
    let mut out = Vec::with_capacity(input.len());
    let mut accumulator = 0_u32;
    let mut bits = 0_u32;
    for ch in input.chars() {
        if ch == '=' {
            continue;
        }
        let value = table.get(usize::from(ch as u8)).copied()?;
        if value == 255 {
            return None;
        }
        accumulator = accumulator << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((accumulator >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

/// 由 code verifier 推導 PKCE `S256` code challenge。
fn code_challenge_s256(verifier: &str) -> String {
    base64url_encode(&Sha256::digest(verifier.as_bytes()))
}

/// 產生 base64url 亂數字串（`len` 為解碼後的位元組數）。
fn random_base64url(len: usize) -> Result<String, String> {
    let mut bytes = vec![0_u8; len];
    calendar_sys::fill_random(&mut bytes)?;
    Ok(base64url_encode(&bytes))
}

/// 百分比解碼（寬容版：`+` 視為空格；非法 `%XX` 保留原文）。
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let high = (bytes[index + 1] as char).to_digit(16);
                let low = (bytes[index + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (high, low) {
                    out.push(u8::try_from(h * 16 + l).unwrap_or(0));
                    index += 3;
                } else {
                    out.push(bytes[index]);
                    index += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            other => {
                out.push(other);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 表單編碼（`application/x-www-form-urlencoded`，鍵與值皆百分比編碼）。
fn form_encode(pairs: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (idx, (key, value)) in pairs.iter().enumerate() {
        if idx > 0 {
            out.push('&');
        }
        let _ = write!(
            out,
            "{}={}",
            http::percent_encode(key),
            http::percent_encode(value)
        );
    }
    out
}

/// 送出 POST 表單（`http::send` 內部以 TLS 加密）。
fn post_form(host: &str, path: &str, form: &str, extra_headers: &[(&str, &str)]) -> UsageHttp {
    let mut headers: Vec<(&str, &str)> =
        vec![("Content-Type", "application/x-www-form-urlencoded")];
    headers.extend_from_slice(extra_headers);
    let request = HttpRequest {
        method: "POST",
        host,
        path,
        headers: &headers,
        body: Some(form.as_bytes()),
        max_body_bytes: 64 * 1024,
        cancel: None,
    };
    send_usage(&request)
}

/// 送出 GET 請求。
fn get_json(host: &str, path: &str, extra_headers: &[(&str, &str)]) -> UsageHttp {
    let request = HttpRequest {
        method: "GET",
        host,
        path,
        headers: extra_headers,
        body: None,
        max_body_bytes: USAGE_MAX_BODY_BYTES,
        cancel: None,
    };
    send_usage(&request)
}

/// 用量端點 HTTP 結果。
enum UsageHttp {
    /// 2xx 與回應本文。
    Ok(String),
    /// 401／403：權杖失效或被撤銷。
    Unauthorized,
    /// 其他失敗（網路錯誤與非 401／403 狀態；4xx 附截斷後的回應本文）。
    Failed(String),
}

/// 送出請求並分類結果。
fn send_usage(request: &HttpRequest<'_>) -> UsageHttp {
    match http::send(request) {
        Ok(response) => match response.status {
            200..=299 => UsageHttp::Ok(response.body),
            401 | 403 => UsageHttp::Unauthorized,
            other if (400..=499).contains(&other) => UsageHttp::Failed(format!(
                "HTTP {other}: {}",
                truncate_body(&response.body, 256)
            )),
            other => UsageHttp::Failed(format!("HTTP {other}")),
        },
        Err(error) => UsageHttp::Failed(error),
    }
}

/// 以 UTF-8 字元邊界截斷過長的回應本文（供 4xx 錯誤訊息附註，避免錯誤字串過長）。
fn truncate_body(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

/// 抓取 ChatGPT／Codex 用量端點（第一方內部端點，非正式發布契約）。
fn request_codex_usage(access_token: &str, account_id: &str) -> UsageHttp {
    let mut headers: Vec<(&str, String)> = vec![
        ("Authorization", format!("Bearer {access_token}")),
        ("Accept", "application/json".to_string()),
        (
            "User-Agent",
            concat!("DeskKit/", env!("CARGO_PKG_VERSION")).to_string(),
        ),
    ];
    if !account_id.is_empty() {
        headers.push(("ChatGPT-Account-Id", account_id.to_string()));
    }
    let header_refs: Vec<(&str, &str)> = headers
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    get_json(CODEX_USAGE_HOST, CODEX_USAGE_PATH, &header_refs)
}

/// 抓取 Claude 用量端點（未正式發布；標頭模擬官方 Claude Code CLI）。
fn request_claude_usage(access_token: &str) -> UsageHttp {
    let bearer = format!("Bearer {access_token}");
    let headers = [
        ("Authorization", bearer.as_str()),
        ("anthropic-beta", CLAUDE_BETA_HEADER),
        ("Accept", "application/json"),
        (
            "User-Agent",
            concat!("claude-cli/", env!("CARGO_PKG_VERSION"), " (external, cli)"),
        ),
    ];
    get_json(CLAUDE_USAGE_HOST, CLAUDE_USAGE_PATH, &headers)
}

/// 用量快照。
#[derive(Debug, Clone, PartialEq, Eq)]
struct UsageSnapshot {
    /// 工作區／方案區間（例如 5 小時）的已用百分比（0–100）；端點未提供時為 `None`。
    session_used: Option<u8>,
    /// 週間／週區間的已用百分比（0–100）；端點未提供時為 `None`。
    weekly_used: Option<u8>,
    /// 工作區區間重置時間（Unix 秒）。
    session_reset: Option<u64>,
    /// 週間區間重置時間（Unix 秒）。
    weekly_reset: Option<u64>,
}

/// 解析 wham/usage 回應。以 `limit_window_seconds` 辨識區間：18000 為 5 小時區間、
/// 604800 為週間區間；無法辨識的區間直接跳過（不假設哪個是主要區間）。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn parse_wham_usage(body: &str) -> Option<UsageSnapshot> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    let buckets = parsed.get("rate_limit")?.as_array()?;
    let mut session: Option<(u8, Option<u64>)> = None;
    let mut weekly: Option<(u8, Option<u64>)> = None;
    for bucket in buckets {
        // 單一區間欄位異常時跳過該筆，不拖垮整個回應（與文件註解「直接跳過」一致）。
        let Some(window) = bucket.get("limit_window_seconds").and_then(Value::as_u64) else {
            continue;
        };
        let Some(primary) = bucket.get("primary_window") else {
            continue;
        };
        let Some(used) = primary.get("used_percent").and_then(Value::as_f64) else {
            continue;
        };
        let reset = primary.get("expires_at").and_then(Value::as_u64);
        let used = used.clamp(0.0, 100.0).round() as u8;
        match window {
            18_000 => session = Some((used, reset)),
            604_800 => weekly = Some((used, reset)),
            _ => {}
        }
    }
    // 一個已知區間都沒有：無法辨識的回應（例如 Team 計劃只有週間區間，屬正常）。
    if session.is_none() && weekly.is_none() {
        return None;
    }
    Some(UsageSnapshot {
        session_used: session.map(|(used, _)| used),
        weekly_used: weekly.map(|(used, _)| used),
        session_reset: session.and_then(|(_, reset)| reset),
        weekly_reset: weekly.and_then(|(_, reset)| reset),
    })
}

/// 解析 Claude usage 端點回應。優先讀取新版 `limits[]` 結構，退回舊版
/// `five_hour`／`seven_day` 結構；`weekly_scoped` 不覆寫既有的週間資料。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn parse_claude_usage(body: &str) -> Option<UsageSnapshot> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    if let Some(limits) = parsed.get("limits").and_then(Value::as_array) {
        let mut session: Option<(u8, Option<u64>)> = None;
        let mut weekly: Option<(u8, Option<u64>)> = None;
        for entry in limits {
            let kind = entry
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(percent) = entry.get("percent").and_then(Value::as_u64) else {
                continue;
            };
            let reset = entry
                .get("resets_at")
                .and_then(Value::as_str)
                .and_then(parse_iso8601_unix);
            let value = u8::try_from(percent.min(100)).unwrap_or(0);
            match kind {
                "session" => session = Some((value, reset)),
                "weekly_all" => weekly = Some((value, reset)),
                _ => {}
            }
        }
        if session.is_none() && weekly.is_none() {
            return None;
        }
        return Some(UsageSnapshot {
            session_used: session.map(|(used, _)| used),
            weekly_used: weekly.map(|(used, _)| used),
            session_reset: session.and_then(|(_, reset)| reset),
            weekly_reset: weekly.and_then(|(_, reset)| reset),
        });
    }
    let percent_of = |key: &str| -> Option<u8> {
        let value = parsed
            .get(key)?
            .get("utilization")
            .and_then(Value::as_f64)?;
        Some(value.clamp(0.0, 100.0).round() as u8)
    };
    let reset_of = |key: &str| -> Option<u64> {
        parsed
            .get(key)?
            .get("resets_at")
            .and_then(Value::as_str)
            .and_then(parse_iso8601_unix)
    };
    let session_used = percent_of("five_hour")?;
    let weekly_used = percent_of("seven_day");
    Some(UsageSnapshot {
        session_used: Some(session_used),
        weekly_used,
        session_reset: reset_of("five_hour"),
        weekly_reset: reset_of("seven_day"),
    })
}

/// ISO-8601 時間字串轉 Unix 秒（無萬年曆相依）；無法解析時回傳 `None`。
///
/// 時區偏移以符號與時分數還原：`+05:30` 表示當地時間比 UTC 快 5 小時 30 分，
/// 因此換算 UTC 時要減掉該偏移；無偏移或結尾為 `Z` 時視為 UTC。
fn parse_iso8601_unix(text: &str) -> Option<u64> {
    let (date, rest) = text.split_once('T')?;
    let (year, month, day) = split_date(date)?;
    let (offset, time) = split_offset(rest);
    let (hh, mm, ss) = parse_hms(time)?;
    let days = days_from_civil(year, month, day);
    let mut secs =
        days.wrapping_mul(86_400) + i64::from(hh) * 3600 + i64::from(mm) * 60 + i64::from(ss);
    if let Some((sign, off_hh, off_mm)) = offset {
        let offset_secs = i64::from(off_hh) * 3600 + i64::from(off_mm) * 60;
        secs = if sign < 0 {
            secs + offset_secs
        } else {
            secs - offset_secs
        };
    }
    u64::try_from(secs).ok()
}

/// 拆出日期三段（年、月、日）。
fn split_date(date: &str) -> Option<(i64, u32, u32)> {
    let mut parts = date.split('-');
    let year = parts.next()?.parse().ok()?;
    let month = parts.next()?.parse().ok()?;
    let day = parts.next()?.parse().ok()?;
    if date.split('-').count() != 3 {
        return None;
    }
    Some((year, month, day))
}

/// 拆出時間與時區偏移（符號、時、分）；無偏移時回傳 `None`，視為 UTC。
fn split_offset(time: &str) -> (Option<(i8, u32, u32)>, &str) {
    let time = time.strip_suffix('Z').unwrap_or(time);
    for (idx, ch) in time.char_indices().skip(8) {
        if ch == '+' || ch == '-' {
            let sign = if ch == '+' { 1 } else { -1 };
            let (off_hh, off_mm) = parse_offset(&time[idx + 1..]).unwrap_or((0, 0));
            return (Some((sign, off_hh, off_mm)), &time[..idx]);
        }
    }
    (None, time)
}

/// 解析時區偏移的時與分（`HH:MM` 或 `HHMM`；缺分數時視為 0）。
fn parse_offset(offset: &str) -> Option<(u32, u32)> {
    let mut digits = String::new();
    for ch in offset.chars() {
        if !ch.is_ascii_digit() {
            continue;
        }
        digits.push(ch);
        if digits.len() == 4 {
            break;
        }
    }
    match digits.len() {
        1..=2 => Some((digits.parse().ok()?, 0)),
        3..=4 => Some((
            digits.get(..2)?.parse().ok()?,
            digits.get(2..)?.parse().unwrap_or(0),
        )),
        _ => None,
    }
}

/// 解析時、分、秒（忽略小數秒；缺秒時視為 0）。
fn parse_hms(time: &str) -> Option<(u32, u32, u32)> {
    let mut parts = time.split(':');
    let hh = parts.next()?.parse().ok()?;
    let mm = parts.next().map_or(0, |part| {
        part.split('.')
            .next()
            .unwrap_or_default()
            .parse()
            .unwrap_or(0)
    });
    let ss = parts.next().map_or(0, |part| {
        part.split('.')
            .next()
            .unwrap_or_default()
            .parse()
            .unwrap_or(0)
    });
    Some((hh, mm, ss))
}

/// Howard Hinnant 萬年曆演算法：1970-01-01 起算的日數。
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let shifted_month = i64::from(month) + i64::from(if month > 2 { -3_i16 } else { 9_i16 });
    let day_of_year = (153 * shifted_month + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// 目前 Unix 秒。
fn now_unix() -> i64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_secs()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

/// 拆出 https URI 的主機與路徑（含查詢字串）。
fn split_https_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    Some((host, path))
}

/// 由 ID 權杖的 JWT 載荷讀取 `chatgpt_account_id`（只解碼、不驗章）。
fn jwt_account_id(id_token: &str) -> Option<String> {
    let payload = id_token.split('.').nth(1)?;
    let bytes = base64url_decode(payload)?;
    let parsed: Value = serde_json::from_slice(&bytes).ok()?;
    let claim = parsed
        .get("https://api.openai.com/auth")?
        .get("chatgpt_account_id")?
        .as_str()?;
    if claim.is_empty() {
        None
    } else {
        Some(claim.to_string())
    }
}

/// 權杖端點回應中共同欄位的擷取。
fn token_set_from_value(value: &Value) -> Option<(String, String, i64)> {
    let access_token = value.get("access_token")?.as_str()?.to_string();
    let refresh_token = value.get("refresh_token")?.as_str()?.to_string();
    let expires_at = now_unix()
        + value
            .get("expires_in")
            .and_then(Value::as_u64)
            .filter(|secs| (60..=86_400).contains(secs))
            .map_or(3600, |secs| i64::try_from(secs).unwrap_or(3600));
    Some((access_token, refresh_token, expires_at))
}

/// 解析權杖端點回應（400 且含 `invalid_grant` 視為權杖已死）。
fn parse_token_response(response: UsageHttp) -> Result<Option<Value>, String> {
    match response {
        UsageHttp::Ok(body) => {
            let parsed: Value = serde_json::from_str(&body).map_err(|_| "權杖回應無法解析")?;
            if parsed.get("access_token").is_none() {
                return Err("權杖回應缺少 access_token".to_string());
            }
            Ok(Some(parsed))
        }
        UsageHttp::Failed(error) => {
            if error.contains("400") && error.contains("invalid_grant") {
                Ok(None)
            } else {
                Err(error)
            }
        }
        UsageHttp::Unauthorized => Err("權杖端點拒絕存取".to_string()),
    }
}

/// 用授權碼換取 Codex 權杖（公開用戶端，不需要 client secret）。
fn exchange_codex_code(
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    client_id: &str,
) -> Result<CodexCredential, String> {
    let form = form_encode(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
        ("client_id", client_id),
        ("resource", "https://api.openai.com/v1"),
    ]);
    let (host, path) = split_https_url(CODEX_TOKEN_URL).ok_or("Codex 權杖端點格式錯誤")?;
    let Some(parsed) = parse_token_response(post_form(host, path, &form, &[]))? else {
        return Err("授權碼已失效，請重新登入".to_string());
    };
    let (access_token, refresh_token, expires_at) =
        token_set_from_value(&parsed).ok_or("權杖回應欄位不完整")?;
    let id_token = parsed
        .get("id_token")
        .and_then(Value::as_str)
        .map(str::to_string);
    let account_id = id_token
        .as_deref()
        .and_then(jwt_account_id)
        .unwrap_or_default();
    Ok(CodexCredential {
        client_id: client_id.to_string(),
        account_id,
        access_token,
        refresh_token,
        id_token,
        expires_at,
        scopes: CODEX_SCOPES
            .split(' ')
            .map(str::to_string)
            .collect::<Vec<String>>(),
    })
}

/// 用授權碼換取 Claude 權杖。
fn exchange_claude_code(
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<ClaudeCredential, String> {
    let form = form_encode(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
        ("client_id", CLAUDE_CLIENT_ID),
    ]);
    let (host, path) = split_https_url(CLAUDE_TOKEN_URL).ok_or("Claude 權杖端點格式錯誤")?;
    let Some(parsed) = parse_token_response(post_form(host, path, &form, &[]))? else {
        return Err("授權碼已失效，請重新登入".to_string());
    };
    let (access_token, refresh_token, expires_at) =
        token_set_from_value(&parsed).ok_or("權杖回應欄位不完整")?;
    Ok(ClaudeCredential {
        access_token,
        refresh_token,
        expires_at,
    })
}

/// 刷新 Codex 權杖（ROTATING：回應會附帶新的刷新權杖；不帶 `scope`）。
fn refresh_codex(credential: &CodexCredential) -> Result<CodexCredential, RefreshOutcome> {
    let form = form_encode(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", &credential.refresh_token),
        ("client_id", &credential.client_id),
        ("resource", "https://api.openai.com/v1"),
    ]);
    let Some((host, path)) = split_https_url(CODEX_TOKEN_URL) else {
        return Err(RefreshOutcome::Unavailable);
    };
    let parsed = match parse_token_response(post_form(host, path, &form, &[])) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => return Err(RefreshOutcome::Dead),
        Err(_) => return Err(RefreshOutcome::Unavailable),
    };
    let Some((access_token, refresh_token, expires_at)) = token_set_from_value(&parsed) else {
        return Err(RefreshOutcome::Unavailable);
    };
    let id_token = parsed
        .get("id_token")
        .and_then(Value::as_str)
        .map(str::to_string);
    let account_id = id_token
        .as_deref()
        .and_then(jwt_account_id)
        .unwrap_or_default();
    Ok(CodexCredential {
        client_id: credential.client_id.clone(),
        account_id,
        access_token,
        refresh_token,
        id_token,
        expires_at,
        scopes: credential.scopes.clone(),
    })
}

/// 刷新 Claude 權杖。
fn refresh_claude(credential: &ClaudeCredential) -> Result<ClaudeCredential, RefreshOutcome> {
    let form = form_encode(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", &credential.refresh_token),
        ("client_id", CLAUDE_CLIENT_ID),
        ("scope", CLAUDE_SCOPES),
    ]);
    let Some((host, path)) = split_https_url(CLAUDE_TOKEN_URL) else {
        return Err(RefreshOutcome::Unavailable);
    };
    let parsed = match parse_token_response(post_form(host, path, &form, &[])) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => return Err(RefreshOutcome::Dead),
        Err(_) => return Err(RefreshOutcome::Unavailable),
    };
    let Some((access_token, refresh_token, expires_at)) = token_set_from_value(&parsed) else {
        return Err(RefreshOutcome::Unavailable);
    };
    Ok(ClaudeCredential {
        access_token,
        refresh_token,
        expires_at,
    })
}

/// 刷新結果：權杖已死（要刪除憑證）或暫時無法使用（保留憑證）。
#[derive(Debug, PartialEq, Eq)]
enum RefreshOutcome {
    /// 重新整理被拒（`invalid_grant`）：本機憑證已失效。
    Dead,
    /// 網路或其他錯誤：保留憑證，稍後再試。
    Unavailable,
}

/// 取得可用權杖時的狀態。
enum TokenState<T> {
    /// 尚未連線（沒有憑證）。
    NotConnected,
    /// 可直接使用的權杖。
    Ready(T),
    /// 重新整理失敗且權杖已死。
    Dead,
    /// 重新整理失敗但只是暫時性問題。
    Unavailable,
}

/// 取得可用的 Codex 權杖（必要時刷新）。
fn codex_token(data_dir: &Path) -> TokenState<CodexCredential> {
    match load_credential::<CodexCredential>(data_dir, "ai-codex") {
        None => TokenState::NotConnected,
        Some(credential) => {
            if credential.expires_at > now_unix() + TOKEN_MARGIN_SECS {
                return TokenState::Ready(credential);
            }
            match refresh_codex(&credential) {
                Ok(fresh) => {
                    let _ = save_credential(data_dir, "ai-codex", &fresh);
                    TokenState::Ready(fresh)
                }
                Err(RefreshOutcome::Dead) => TokenState::Dead,
                Err(_) => TokenState::Unavailable,
            }
        }
    }
}

/// 取得可用的 Claude 權杖（必要時刷新）。
fn claude_token(data_dir: &Path) -> TokenState<ClaudeCredential> {
    match load_credential::<ClaudeCredential>(data_dir, "ai-claude") {
        None => TokenState::NotConnected,
        Some(credential) => {
            if credential.expires_at > now_unix() + TOKEN_MARGIN_SECS {
                return TokenState::Ready(credential);
            }
            match refresh_claude(&credential) {
                Ok(fresh) => {
                    let _ = save_credential(data_dir, "ai-claude", &fresh);
                    TokenState::Ready(fresh)
                }
                Err(RefreshOutcome::Dead) => TokenState::Dead,
                Err(_) => TokenState::Unavailable,
            }
        }
    }
}

/// 單一供應商的抓取結果。
enum FetchOutcome {
    /// 尚未連線或權杖已死。
    SignedOut,
    /// 成功取得用量快照。
    Ok(UsageSnapshot),
    /// 暫時性失敗（錯誤文字）。
    Err(String),
}

/// 抓取指定供應商的用量。
fn fetch_provider(provider: Provider, data_dir: &Path) -> FetchOutcome {
    match provider {
        Provider::Codex => fetch_codex(data_dir),
        Provider::Claude => fetch_claude(data_dir),
    }
}

/// Codex：取得權杖後呼叫用量端點；401／403 時強制刷新一次再試。
fn fetch_codex(data_dir: &Path) -> FetchOutcome {
    let mut credential = match codex_token(data_dir) {
        TokenState::NotConnected => return FetchOutcome::SignedOut,
        TokenState::Ready(credential) => credential,
        TokenState::Dead => {
            delete_credential(data_dir, "ai-codex");
            return FetchOutcome::SignedOut;
        }
        TokenState::Unavailable => return FetchOutcome::Err("暫時無法連線".to_string()),
    };
    match request_codex_usage(&credential.access_token, &credential.account_id) {
        UsageHttp::Ok(body) => match parse_wham_usage(&body) {
            Some(snapshot) => FetchOutcome::Ok(snapshot),
            None => FetchOutcome::Err("用量回應無法解析".to_string()),
        },
        UsageHttp::Unauthorized => {
            credential.expires_at = 0;
            match refresh_codex(&credential) {
                Ok(fresh) => {
                    let _ = save_credential(data_dir, "ai-codex", &fresh);
                    match request_codex_usage(&fresh.access_token, &fresh.account_id) {
                        UsageHttp::Ok(body) => match parse_wham_usage(&body) {
                            Some(snapshot) => FetchOutcome::Ok(snapshot),
                            None => FetchOutcome::Err("用量回應無法解析".to_string()),
                        },
                        UsageHttp::Unauthorized => {
                            delete_credential(data_dir, "ai-codex");
                            FetchOutcome::SignedOut
                        }
                        UsageHttp::Failed(error) => FetchOutcome::Err(error),
                    }
                }
                Err(RefreshOutcome::Dead) => {
                    delete_credential(data_dir, "ai-codex");
                    FetchOutcome::SignedOut
                }
                Err(RefreshOutcome::Unavailable) => FetchOutcome::Err("暫時無法連線".to_string()),
            }
        }
        UsageHttp::Failed(error) => FetchOutcome::Err(error),
    }
}

/// Claude：取得權杖後呼叫用量端點；401／403 時強制刷新一次再試。
fn fetch_claude(data_dir: &Path) -> FetchOutcome {
    let mut credential = match claude_token(data_dir) {
        TokenState::NotConnected => return FetchOutcome::SignedOut,
        TokenState::Ready(credential) => credential,
        TokenState::Dead => {
            delete_credential(data_dir, "ai-claude");
            return FetchOutcome::SignedOut;
        }
        TokenState::Unavailable => return FetchOutcome::Err("暫時無法連線".to_string()),
    };
    match request_claude_usage(&credential.access_token) {
        UsageHttp::Ok(body) => match parse_claude_usage(&body) {
            Some(snapshot) => FetchOutcome::Ok(snapshot),
            None => FetchOutcome::Err("用量回應無法解析".to_string()),
        },
        UsageHttp::Unauthorized => {
            credential.expires_at = 0;
            match refresh_claude(&credential) {
                Ok(fresh) => {
                    let _ = save_credential(data_dir, "ai-claude", &fresh);
                    match request_claude_usage(&fresh.access_token) {
                        UsageHttp::Ok(body) => match parse_claude_usage(&body) {
                            Some(snapshot) => FetchOutcome::Ok(snapshot),
                            None => FetchOutcome::Err("用量回應無法解析".to_string()),
                        },
                        UsageHttp::Unauthorized => {
                            delete_credential(data_dir, "ai-claude");
                            FetchOutcome::SignedOut
                        }
                        UsageHttp::Failed(error) => FetchOutcome::Err(error),
                    }
                }
                Err(RefreshOutcome::Dead) => {
                    delete_credential(data_dir, "ai-claude");
                    FetchOutcome::SignedOut
                }
                Err(RefreshOutcome::Unavailable) => FetchOutcome::Err("暫時無法連線".to_string()),
            }
        }
        UsageHttp::Failed(error) => FetchOutcome::Err(error),
    }
}

/// 把動作路徑解析成工作。
fn parse_job(action_path: &str, ctx: &ActionContext<'_>) -> Parsed {
    let path = action_path.trim();
    let (name, arg) = path.split_once('?').unwrap_or((path, ""));
    let arg = arg.trim();
    let job = match name {
        "ai/login" => known_provider(arg).map(Job::Login),
        "ai/logout" if arg == "all" => Some(Job::Logout("all")),
        "ai/logout" => known_provider(arg).map(Job::Logout),
        "ai/fetch" => {
            let enabled: Vec<&'static str> = PROVIDERS
                .iter()
                .copied()
                .filter(|p| is_on(ctx, &format!("show_{p}"), true))
                .collect();
            (!enabled.is_empty()).then_some(Job::Fetch(enabled))
        }
        _ => return Parsed::NotMine,
    };
    // 帳號動作只受理官方 AI 用量小工具，且其 Manifest 必須宣告 `ai.usage`
    match job {
        Some(job)
            if ctx.widget_id == WIDGET_ID
                && ctx.permits(deskkit_common::host_actions::PERM_AI_USAGE) =>
        {
            Parsed::Run(job)
        }
        _ => Parsed::Rejected,
    }
}

fn number_field(obj: Option<&serde_json::Map<String, Value>>, key: &str, max: u64) -> String {
    obj.and_then(|o| o.get(key))
        .and_then(Value::as_u64)
        .filter(|n| *n <= max)
        .map_or_else(String::new, |n| n.to_string())
}

/// 把 `ai-usage.json` 的內容轉成回寫給小工具的線路格式（只含狀態、百分比與時間）。
///
/// 格式：`v1|<宿主狀態>|<更新時間>|<供應商>,<狀態>,<5h 已用>,<每週已用>,<5h 重置>,<每週重置>|…`；
/// 缺少的欄位留空，狀態僅可能是 `ok` / `signed_out` / `error` / `unknown`。
#[must_use]
pub fn build_live_state(usage_json: &str, host_status: &str) -> String {
    let parsed: Option<Value> = serde_json::from_str(usage_json).ok();
    let obj = parsed.as_ref().and_then(Value::as_object);
    let mut out = format!(
        "v1|{host_status}|{}",
        number_field(obj, "updated_at", u64::MAX)
    );
    for provider in PROVIDERS {
        let status = obj
            .and_then(|o| o.get(&format!("{provider}_status")))
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "ok" | "signed_out" | "error"))
            .unwrap_or("unknown");
        let field =
            |suffix: &str, max: u64| number_field(obj, &format!("{provider}_{suffix}"), max);
        let _ = write!(
            out,
            "|{provider},{status},{},{},{},{}",
            field("session", 100),
            field("weekly", 100),
            field("session_resets_at", u64::MAX),
            field("weekly_resets_at", u64::MAX),
        );
    }
    out
}

fn publish(tx: &Sender<LiveUpdate>, widget_id: &str, data_dir: &Path, host_status: &str) {
    let raw = std::fs::read_to_string(data_dir.join(CACHE_FILE)).unwrap_or_default();
    let _ = tx.send(LiveUpdate {
        widget_id: widget_id.to_string(),
        key: LIVE_KEY.to_string(),
        value: build_live_state(&raw, host_status),
    });
}

/// 宿主端頻率下限：距離上次抓取不足 [`MIN_FETCH_GAP`] 時回傳 `false`。
fn fetch_allowed_now() -> bool {
    let Ok(mut last) = LAST_FETCH.lock() else {
        return false;
    };
    if last.is_some_and(|at| at.elapsed() < MIN_FETCH_GAP) {
        return false;
    }
    *last = Some(Instant::now());
    true
}

/// 登出：刪除本機憑證；Codex 另盡力向撤銷端點作廢權杖（最佳 efforts）。
fn logout(target: &str, data_dir: &Path) -> Result<(), String> {
    let codex = load_credential::<CodexCredential>(data_dir, "ai-codex");
    if matches!(target, "all" | "codex") {
        delete_credential(data_dir, "ai-codex");
        if let Some(credential) = codex.as_ref() {
            revoke_codex_session(credential);
        }
    }
    if matches!(target, "all" | "claude") {
        // Claude 沒有文件化的撤銷端點：只刪除本機憑證。
        delete_credential(data_dir, "ai-claude");
    }
    if matches!(target, "codex" | "claude" | "all") {
        Ok(())
    } else {
        Err(format!("未知的供應商: {target}"))
    }
}

/// 向 `OpenAI` discovery 端點讀取指定欄位（取不到時回傳 `None`，不影響主流程）。
fn discovery_value(key: &str) -> Option<String> {
    let (host, path) = split_https_url(CODEX_DISCOVERY_URL)?;
    match get_json(host, path, &[("Accept", "application/json")]) {
        UsageHttp::Ok(body) => serde_json::from_str::<Value>(&body)
            .ok()?
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    }
}

/// 作廢 Codex 的刷新權杖（網路失敗不影響本機登出）。
fn revoke_codex_session(credential: &CodexCredential) {
    let Some(endpoint) = discovery_value("revocation_endpoint") else {
        return;
    };
    let Some((host, path)) = split_https_url(&endpoint) else {
        return;
    };
    let form = form_encode(&[
        ("token", &credential.refresh_token),
        ("token_type_hint", "refresh_token"),
        ("client_id", &credential.client_id),
    ]);
    let _ = post_form(host, path, &form, &[]);
}

/// 更新 `ai-usage.json` 快取中指定供應商的鍵（保留其他鍵）。
fn update_cache(data_dir: &Path, provider: &str, outcome: &FetchOutcome) {
    let path = data_dir.join(CACHE_FILE);
    let mut cache: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    let Some(obj) = cache.as_object_mut() else {
        return;
    };
    for key in [
        format!("{provider}_status"),
        format!("{provider}_session"),
        format!("{provider}_weekly"),
        format!("{provider}_session_resets_at"),
        format!("{provider}_weekly_resets_at"),
        format!("{provider}_error"),
    ] {
        obj.remove(&key);
    }
    match outcome {
        FetchOutcome::SignedOut => {
            obj.insert(format!("{provider}_status"), Value::from("signed_out"));
        }
        FetchOutcome::Ok(snapshot) => {
            obj.insert(format!("{provider}_status"), Value::from("ok"));
            if let Some(used) = snapshot.session_used {
                obj.insert(format!("{provider}_session"), Value::from(u64::from(used)));
            }
            if let Some(weekly) = snapshot.weekly_used {
                obj.insert(format!("{provider}_weekly"), Value::from(u64::from(weekly)));
            }
            if let Some(reset) = snapshot.session_reset {
                obj.insert(format!("{provider}_session_resets_at"), Value::from(reset));
            }
            if let Some(reset) = snapshot.weekly_reset {
                obj.insert(format!("{provider}_weekly_resets_at"), Value::from(reset));
            }
        }
        FetchOutcome::Err(error) => {
            obj.insert(format!("{provider}_status"), Value::from("error"));
            obj.insert(format!("{provider}_error"), Value::from(error.as_str()));
        }
    }
    obj.insert(
        "updated_at".to_string(),
        Value::from(u64::try_from(now_unix().max(0)).unwrap_or(0)),
    );
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, serde_json::to_vec_pretty(&cache).unwrap_or_default());
}

/// 登入成功後：同步抓取全部供應商並更新快取。
fn record_fetch(data_dir: &Path) {
    for provider in PROVIDERS {
        let Some(provider) = Provider::from_arg(provider) else {
            continue;
        };
        let outcome = fetch_provider(provider, data_dir);
        update_cache(data_dir, provider.key(), &outcome);
    }
}

/// 執行一個工作；回傳宿主狀態（`ok` / `failed`）。
fn run_job(job: &Job, data_dir: &Path) -> &'static str {
    match job {
        Job::Login(provider) => match Provider::from_arg(provider) {
            Some(provider) => match run_login(provider, data_dir) {
                Ok(()) => {
                    record_fetch(data_dir);
                    "ok"
                }
                Err(error) => {
                    tracing::warn!(provider = provider.key(), %error, "登入未完成");
                    "failed"
                }
            },
            None => "failed",
        },
        Job::Logout(target) => {
            if logout(target, data_dir).is_ok() {
                // 立即把受影響供應商在快取中標記為已登出：
                // 否則卡片會持續把上一次用量當成新鮮資料顯示到下一次抓取為止。
                for name in PROVIDERS {
                    if *target != "all" && name != *target {
                        continue;
                    }
                    if let Some(provider) = Provider::from_arg(name) {
                        update_cache(data_dir, provider.key(), &FetchOutcome::SignedOut);
                    }
                }
                "ok"
            } else {
                "failed"
            }
        }
        Job::Fetch(providers) => {
            let mut failed = false;
            for provider in providers {
                let Some(provider) = Provider::from_arg(provider) else {
                    continue;
                };
                let outcome = fetch_provider(provider, data_dir);
                if matches!(outcome, FetchOutcome::Err(_)) {
                    failed = true;
                }
                update_cache(data_dir, provider.key(), &outcome);
            }
            if failed { "failed" } else { "ok" }
        }
    }
}

/// 處理屬於本模組的宿主動作；非本模組路徑回傳 `false`。
pub(crate) fn handle(action_path: &str, ctx: &ActionContext<'_>, tx: &Sender<LiveUpdate>) -> bool {
    let job = match parse_job(action_path, ctx) {
        Parsed::NotMine => return false,
        Parsed::Rejected => {
            tracing::debug!(path = %action_path.trim(), "帳號動作未執行（來源、參數或設定不符）");
            return true;
        }
        Parsed::Run(job) => job,
    };
    // 先取得忙碌權、再蓋 60 秒節流戳記：否則工作因前一個工作仍在執行而被擱置時，
    // 節流視窗已被浪費，下一次真正能執行的抓取還得再等 60 秒
    let Some(guard) = BusyGuard::acquire() else {
        return true;
    };
    if matches!(job, Job::Fetch(_)) && !fetch_allowed_now() {
        return true;
    }
    let widget_id = ctx.instance_key.to_string();
    let data_dir = ctx.data_dir.to_path_buf();
    let tx = tx.clone();
    spawn_job("ai-login", move || {
        let _guard = guard;
        let host_status = run_job(&job, &data_dir);
        publish(&tx, &widget_id, &data_dir, host_status);
    });
    true
}

/// loopback 回呼請求的判定結果。
#[derive(Debug, Clone, PartialEq, Eq)]
enum CallbackOutcome {
    /// 取得授權碼（`state` 已驗證）；SIWC 回呼另附正式用戶端識別碼。
    Code {
        /// 授權碼。
        code: String,
        /// 授權伺服器發給本應用的用戶端識別碼（僅 Codex 會附帶）。
        client_id: Option<String>,
    },
    /// 授權伺服器回報錯誤（例如使用者按「拒絕」）。
    Denied,
    /// 與本次授權無關的請求（例如 favicon 或 `state` 不符）。
    Ignore,
}

/// 解析回呼 HTTP 請求（只看請求行）；`state` 不符者一律忽略。
fn parse_callback(request: &str, expected_path: &str, expected_state: &str) -> CallbackOutcome {
    let mut parts = request.lines().next().unwrap_or("").split(' ');
    let (Some("GET"), Some(target)) = (parts.next(), parts.next()) else {
        return CallbackOutcome::Ignore;
    };
    let Some((path, query)) = target.split_once('?') else {
        return CallbackOutcome::Ignore;
    };
    if path != expected_path {
        return CallbackOutcome::Ignore;
    }
    let query = query.split('#').next().unwrap_or("");
    let lookup = |name: &str| {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| percent_decode(v))
    };
    let state_ok = lookup("state").is_some_and(|s| s == expected_state);
    if !state_ok {
        return CallbackOutcome::Ignore;
    }
    if lookup("error").is_some() {
        return CallbackOutcome::Denied;
    }
    match lookup("code") {
        Some(code) if !code.is_empty() && code.len() <= MAX_CODE_LEN => CallbackOutcome::Code {
            code,
            client_id: lookup("client_id").filter(|id| !id.is_empty()),
        },
        _ => CallbackOutcome::Ignore,
    }
}

fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let body = format!(
        "<!doctype html><html lang=\"zh-Hant\"><meta charset=\"utf-8\"><title>DeskKit</title>\
         <body style=\"font-family:'Segoe UI',sans-serif;text-align:center;padding-top:18vh\">\
         <h2>DeskKit AI 使用量</h2><p>{message}</p></body></html>"
    );
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Both);
}

fn read_request_head(stream: &mut TcpStream) -> String {
    let mut data = Vec::new();
    let mut chunk = [0u8; 1024];
    while data.len() < MAX_REQUEST_BYTES && !data.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(chunk.get(..n).unwrap_or(&[])),
        }
    }
    String::from_utf8_lossy(&data).into_owned()
}

fn handle_connection(
    mut stream: TcpStream,
    expected_path: &str,
    expected_state: &str,
) -> CallbackOutcome {
    // Windows 上 accept 出來的 socket 會繼承監聽端的非阻塞模式，需明確改回阻塞 + 逾時。
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(CALLBACK_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CALLBACK_IO_TIMEOUT));
    let outcome = parse_callback(
        &read_request_head(&mut stream),
        expected_path,
        expected_state,
    );
    match &outcome {
        CallbackOutcome::Code { .. } => {
            respond(
                &mut stream,
                "200 OK",
                "授權完成，可以關閉這個分頁並回到桌面。",
            );
        }
        CallbackOutcome::Denied => {
            respond(&mut stream, "200 OK", "授權未完成，請關閉這個分頁後重試。");
        }
        CallbackOutcome::Ignore => {
            respond(&mut stream, "404 Not Found", "找不到頁面。");
        }
    }
    outcome
}

/// 在 loopback 監聽端等待授權回呼，直到取得授權碼、被拒絕或逾時。
fn wait_for_callback(
    listeners: &[TcpListener],
    expected_path: &str,
    expected_state: &str,
    deadline: Instant,
) -> Result<CallbackOutcome, String> {
    for listener in listeners {
        listener
            .set_nonblocking(true)
            .map_err(|_| "無法啟動本機回呼監聽".to_string())?;
    }
    while Instant::now() < deadline {
        let mut idle = true;
        for listener in listeners {
            match listener.accept() {
                Ok((stream, peer)) => {
                    idle = false;
                    if !peer.ip().is_loopback() {
                        continue;
                    }
                    let outcome = handle_connection(stream, expected_path, expected_state);
                    match outcome {
                        CallbackOutcome::Code { .. } => return Ok(outcome),
                        CallbackOutcome::Denied => return Err("授權被拒絕或已取消".to_string()),
                        CallbackOutcome::Ignore => {}
                    }
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => {}
                Err(_) => return Err("本機回呼監聽中斷".to_string()),
            }
        }
        if idle {
            std::thread::sleep(Duration::from_millis(60));
        }
    }
    Err("等待授權逾時，請重新登入".to_string())
}

/// 監聽 loopback：回傳監聽端與埠號；Claude 的回呼 URI 用 `localhost`，
/// 可能先解析為 IPv6，因此同一埠也嘗試監聽 `[::1]`（失敗則略過）。
fn bind_loopback(provider: Provider) -> Result<(Vec<TcpListener>, u16), String> {
    let primary =
        TcpListener::bind(("127.0.0.1", 0)).map_err(|_| "無法在本機開啟回呼連接埠".to_string())?;
    let port = primary
        .local_addr()
        .map_err(|_| "無法在本機開啟回呼連接埠".to_string())?
        .port();
    let mut listeners = vec![primary];
    if provider == Provider::Claude {
        if let Ok(v6) = TcpListener::bind(("::1", port)) {
            listeners.push(v6);
        }
    }
    Ok((listeners, port))
}

/// 執行登入流程：先開本機監聽、再開預設瀏覽器，阻塞至回呼、被拒或逾時。
fn run_login(provider: Provider, data_dir: &Path) -> Result<(), String> {
    let (listeners, port) = bind_loopback(provider)?;
    let state = random_base64url(16)?;
    let verifier = random_base64url(32)?;
    let challenge = code_challenge_s256(&verifier);
    let redirect_uri = provider.redirect_uri(port);
    let existing = match provider {
        Provider::Codex => load_credential::<CodexCredential>(data_dir, "ai-codex"),
        Provider::Claude => None,
    };
    let url = match provider {
        Provider::Codex => {
            let host_id = ensure_host_id(data_dir)?;
            build_codex_auth_url(
                &state,
                &challenge,
                &redirect_uri,
                &host_id,
                existing.as_ref(),
            )
        }
        Provider::Claude => build_claude_auth_url(&state, &challenge, &redirect_uri),
    };
    deskkit_common::net_guard::parse_outbound_url(&url)
        .map_err(|_| "授權網址未通過安全檢查".to_string())?;
    calendar_sys::open_in_browser(&url)?;
    let deadline = Instant::now() + CALLBACK_TIMEOUT;
    match wait_for_callback(&listeners, provider.callback_path(), &state, deadline)? {
        CallbackOutcome::Code { code, client_id } => match provider {
            Provider::Codex => {
                // 重新登入時回呼發來的用戶端識別碼必須與暫存一致；不一致視為新註冊，拒絕。
                let client_id = match (client_id, existing.as_ref()) {
                    (Some(issued), Some(cred)) if issued != cred.client_id => {
                        return Err("回呼的用戶端識別碼與上次登入不一致，請登出後再試".to_string());
                    }
                    (Some(issued), _) => issued,
                    (None, Some(cred)) => cred.client_id.clone(),
                    (None, None) => CODEX_DYNAMIC_CLIENT_ID.to_string(),
                };
                let credential = exchange_codex_code(&code, &verifier, &redirect_uri, &client_id)?;
                save_credential(data_dir, "ai-codex", &credential)
            }
            Provider::Claude => {
                let credential = exchange_claude_code(&code, &verifier, &redirect_uri)?;
                save_credential(data_dir, "ai-claude", &credential)
            }
        },
        CallbackOutcome::Denied | CallbackOutcome::Ignore => Err("授權被拒絕或已取消".to_string()),
    }
}

/// 組出 Codex（SIWC）授權網址；重新登入時改用已發出的用戶端識別碼並附 `id_token_hint`。
fn build_codex_auth_url(
    state: &str,
    challenge: &str,
    redirect_uri: &str,
    host_id: &str,
    existing: Option<&CodexCredential>,
) -> String {
    let mut pairs: Vec<(&str, String)> = vec![
        ("response_type", "code".to_string()),
        (
            "client_id",
            match existing {
                Some(cred) => cred.client_id.clone(),
                None => CODEX_DYNAMIC_CLIENT_ID.to_string(),
            },
        ),
        ("redirect_uri", redirect_uri.to_string()),
        ("scope", CODEX_SCOPES.to_string()),
        ("state", state.to_string()),
        ("code_challenge", challenge.to_string()),
        ("code_challenge_method", "S256".to_string()),
        ("resource", "https://api.openai.com/v1".to_string()),
        ("ext_agent_host_id", host_id.to_string()),
    ];
    match existing {
        // 重新登入：不再附 agent 名稱提示，改附保留的 ID 權杖提示。
        Some(cred) => {
            if let Some(id_token) = cred.id_token.as_deref().filter(|t| !t.is_empty()) {
                pairs.push(("id_token_hint", id_token.to_string()));
            }
        }
        None => pairs.push(("agent_name_hint", "DeskKit".to_string())),
    }
    let mut url = String::from(CODEX_AUTHORIZE_URL);
    url.push('?');
    for (idx, (name, value)) in pairs.iter().enumerate() {
        if idx > 0 {
            url.push('&');
        }
        let _ = write!(url, "{name}={}", http::percent_encode(value));
    }
    url
}

/// 組出 Claude 授權網址（與官方 Claude Code CLI 相同參數）。
fn build_claude_auth_url(state: &str, challenge: &str, redirect_uri: &str) -> String {
    let mut url = String::from(CLAUDE_AUTHORIZE_URL);
    let _ = write!(
        url,
        "?client_id={CLAUDE_CLIENT_ID}&response_type=code&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256",
        http::percent_encode(redirect_uri),
        http::percent_encode(CLAUDE_SCOPES),
        http::percent_encode(state),
        http::percent_encode(challenge),
    );
    url
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::mpsc;

    use super::*;

    fn config(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    static GRANTED: std::sync::LazyLock<Vec<String>> =
        std::sync::LazyLock::new(|| vec![deskkit_common::host_actions::PERM_AI_USAGE.to_string()]);

    fn ctx<'a>(widget_id: &'a str, config: &'a BTreeMap<String, String>) -> ActionContext<'a> {
        ActionContext {
            widget_id,
            instance_key: widget_id,
            config,
            connection_config: config,
            data_dir: Path::new("."),
            host_actions: &GRANTED,
        }
    }

    #[test]
    fn rejects_account_actions_without_ai_usage_permission() {
        let cfg = config(&[]);
        let denied = ActionContext {
            widget_id: WIDGET_ID,
            instance_key: WIDGET_ID,
            config: &cfg,
            connection_config: &cfg,
            data_dir: Path::new("."),
            host_actions: &[],
        };
        // 即使 ID 相同，Manifest 未宣告 ai.usage 也不執行
        assert_eq!(parse_job("ai/login?claude", &denied), Parsed::Rejected);
        assert_eq!(parse_job("ai/fetch", &denied), Parsed::Rejected);
        let (tx, rx) = mpsc::channel();
        assert!(handle("ai/fetch", &denied, &tx));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn parses_only_own_paths_and_known_providers() {
        let on = config(&[("show_codex", "false")]);
        let defaults = config(&[]);
        let none = config(&[("show_codex", "false"), ("show_claude", "false")]);
        let c = ctx(WIDGET_ID, &on);
        assert_eq!(parse_job("ai/sync", &c), Parsed::NotMine);
        assert_eq!(parse_job("stocks/sync", &c), Parsed::NotMine);
        assert_eq!(
            parse_job("ai/login?claude", &c),
            Parsed::Run(Job::Login("claude"))
        );
        assert_eq!(parse_job("ai/login?gemini", &c), Parsed::Rejected);
        assert_eq!(parse_job("ai/login?--logout", &c), Parsed::Rejected);
        assert_eq!(
            parse_job(" ai/logout?all ", &c),
            Parsed::Run(Job::Logout("all"))
        );
        assert_eq!(
            parse_job("ai/fetch", &c),
            Parsed::Run(Job::Fetch(vec!["claude"]))
        );
        // 預設同步全部支援的供應商（登入是唯一的資料來源，沒有需要另外開啟的開關）
        assert_eq!(
            parse_job("ai/fetch", &ctx(WIDGET_ID, &defaults)),
            Parsed::Run(Job::Fetch(vec!["codex", "claude"]))
        );
        // 設定中全部隱藏時不抓取
        assert_eq!(
            parse_job("ai/fetch", &ctx(WIDGET_ID, &none)),
            Parsed::Rejected
        );
        // 其他小工具不得發出帳號動作
        assert_eq!(
            parse_job("ai/login?claude", &ctx("com.example.other", &on)),
            Parsed::Rejected
        );
    }

    #[test]
    fn live_state_contains_only_status_numbers_and_times() {
        let raw = r#"{
            "updated_at": 1767000000,
            "codex_status": "ok", "codex_session": 17, "codex_weekly": 63,
            "codex_session_resets_at": 1767322800,
            "claude_status": "signed_out", "claude_session": 420,
            "claude_error": "<script>", "cursor_session": 5
        }"#;
        assert_eq!(
            build_live_state(raw, "ok"),
            "v1|ok|1767000000|codex,ok,17,63,1767322800,|claude,signed_out,,,,"
        );
        assert_eq!(
            build_live_state("", "helper_missing"),
            "v1|helper_missing||codex,unknown,,,,|claude,unknown,,,,"
        );
        assert_eq!(
            build_live_state(r#"{"claude_status": "weird|,\n"}"#, "failed"),
            "v1|failed||codex,unknown,,,,|claude,unknown,,,,"
        );
    }

    #[test]
    fn handle_ignores_foreign_paths_and_runs_jobs() {
        let dir =
            std::env::temp_dir().join(format!("deskkit-ai-login-handle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = config(&[]);
        let hidden = config(&[("show_codex", "false"), ("show_claude", "false")]);
        let ctx = ActionContext {
            widget_id: WIDGET_ID,
            instance_key: WIDGET_ID,
            config: &cfg,
            connection_config: &cfg,
            data_dir: &dir,
            host_actions: &GRANTED,
        };
        let hidden_ctx = ActionContext {
            widget_id: WIDGET_ID,
            instance_key: WIDGET_ID,
            config: &hidden,
            connection_config: &hidden,
            data_dir: &dir,
            host_actions: &GRANTED,
        };
        let (tx, rx) = mpsc::channel();
        // 非本模組路徑：不受理
        assert!(!handle("ai/sync", &ctx, &tx));
        // 全部隱藏：受理但不工作
        assert!(handle("ai/fetch", &hidden_ctx, &tx));
        assert!(rx.try_recv().is_err());
        // 無憑證：背景工作回報 signed_out，宿主狀態為 ok（不需要網路連線）
        assert!(handle("ai/fetch", &ctx, &tx));
        let update = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(update.widget_id, WIDGET_ID);
        assert_eq!(update.key, LIVE_KEY);
        assert!(update.value.starts_with("v1|ok|"));
        assert!(update.value.contains("codex,signed_out,,,,"));
        assert!(update.value.contains("claude,signed_out,,,,"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base64url_round_trips_and_rejects_bad_input() {
        assert_eq!(base64url_encode(b"foo"), "Zm9v");
        assert_eq!(base64url_decode("Zm9v"), Some(b"foo".to_vec()));
        // 容忍填充字元
        assert_eq!(base64url_decode("Zm9v=="), Some(b"foo".to_vec()));
        assert_eq!(base64url_decode("Zm9!"), None);
        let random = random_base64url(16).unwrap();
        assert_eq!(base64url_decode(&random).unwrap().len(), 16);
        assert_eq!(
            code_challenge_s256("verifier"),
            base64url_encode(&Sha256::digest(b"verifier"))
        );
    }

    #[test]
    fn percent_decode_handles_space_plus_and_bad_escapes() {
        assert_eq!(percent_decode("a%20b+c"), "a b c");
        assert_eq!(percent_decode("urn%3Auuid%3Ahost"), "urn:uuid:host");
        // 不完整或非法的 `%XX` 保留原文
        assert_eq!(percent_decode("%4"), "%4");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("plain"), "plain");
    }

    #[test]
    fn form_encode_joins_encoded_pairs() {
        assert_eq!(
            form_encode(&[("a", "1"), ("b c", "d=e")]),
            "a=1&b%20c=d%3De"
        );
        assert_eq!(form_encode(&[]), "");
    }

    #[test]
    fn parse_callback_requires_get_path_and_state() {
        let request = "GET /auth/callback?code=abc&state=xyz HTTP/1.1\r\nHost: x\r\n\r\n";
        assert_eq!(
            parse_callback(request, "/auth/callback", "xyz"),
            CallbackOutcome::Code {
                code: "abc".to_string(),
                client_id: None,
            }
        );
        let with_client = "GET /auth/callback?code=abc&client_id=oaiapp_1&state=xyz HTTP/1.1";
        assert_eq!(
            parse_callback(with_client, "/auth/callback", "xyz"),
            CallbackOutcome::Code {
                code: "abc".to_string(),
                client_id: Some("oaiapp_1".to_string()),
            }
        );
        // state 不符、缺少 state、非 GET、路徑不符、沒有查詢字串：一律忽略
        assert_eq!(
            parse_callback(
                "GET /auth/callback?code=abc&state=other HTTP/1.1",
                "/auth/callback",
                "xyz"
            ),
            CallbackOutcome::Ignore
        );
        assert_eq!(
            parse_callback(
                "GET /auth/callback?code=abc HTTP/1.1",
                "/auth/callback",
                "xyz"
            ),
            CallbackOutcome::Ignore
        );
        assert_eq!(
            parse_callback(
                "POST /auth/callback?code=abc&state=xyz HTTP/1.1",
                "/auth/callback",
                "xyz"
            ),
            CallbackOutcome::Ignore
        );
        assert_eq!(
            parse_callback("GET /favicon.ico HTTP/1.1", "/auth/callback", "xyz"),
            CallbackOutcome::Ignore
        );
        assert_eq!(
            parse_callback("GET /auth/callback HTTP/1.1", "/auth/callback", "xyz"),
            CallbackOutcome::Ignore
        );
        // 授權伺服器回報錯誤：拒絕
        assert_eq!(
            parse_callback(
                "GET /auth/callback?error=access_denied&state=xyz HTTP/1.1",
                "/auth/callback",
                "xyz"
            ),
            CallbackOutcome::Denied
        );
        // 授權碼過長：忽略
        let long_code = "a".repeat(MAX_CODE_LEN + 1);
        assert_eq!(
            parse_callback(
                &format!("GET /auth/callback?code={long_code}&state=xyz HTTP/1.1"),
                "/auth/callback",
                "xyz"
            ),
            CallbackOutcome::Ignore
        );
        // state 為百分比編碼時解碼後比對
        assert_eq!(
            parse_callback(
                "GET /auth/callback?code=abc&state=urn%3Ax HTTP/1.1",
                "/auth/callback",
                "urn:x"
            ),
            CallbackOutcome::Code {
                code: "abc".to_string(),
                client_id: None,
            }
        );
    }

    #[test]
    fn uuid_v4_has_version_and_variant_bits() {
        let text = uuid_v4().unwrap();
        assert_eq!(text.len(), 36);
        assert_eq!(&text[8..9], "-");
        assert_eq!(&text[13..14], "-");
        assert_eq!(&text[18..19], "-");
        assert_eq!(&text[23..24], "-");
        assert_eq!(text.as_bytes()[14], b'4');
        assert!(matches!(text.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
    }

    #[test]
    fn ensure_host_id_is_stable_per_data_dir() {
        let dir =
            std::env::temp_dir().join(format!("deskkit-ai-login-hostid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = ensure_host_id(&dir).unwrap();
        assert!(first.starts_with("urn:uuid:"));
        assert_eq!(first.len(), 45);
        assert_eq!(ensure_host_id(&dir).unwrap(), first);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_wham_usage_maps_known_windows() {
        let both = r#"{"rate_limit": [
            {"limit_window_seconds": 18000, "primary_window": {"used_percent": 17.0, "expires_at": 1767322800}},
            {"limit_window_seconds": 604800, "primary_window": {"used_percent": 63.0, "expires_at": 1767927600}}
        ]}"#;
        let snapshot = parse_wham_usage(both).unwrap();
        assert_eq!(snapshot.session_used, Some(17));
        assert_eq!(snapshot.weekly_used, Some(63));
        assert_eq!(snapshot.session_reset, Some(1_767_322_800));
        assert_eq!(snapshot.weekly_reset, Some(1_767_927_600));
        // Team 計劃只有週間區間：5 小時區間留空
        let team = r#"{"rate_limit": [
            {"limit_window_seconds": 604800, "primary_window": {"used_percent": 9.0}}
        ]}"#;
        let snapshot = parse_wham_usage(team).unwrap();
        assert_eq!(snapshot.session_used, None);
        assert_eq!(snapshot.weekly_used, Some(9));
        assert_eq!(snapshot.session_reset, None);
        // 超過 100 的百分比收斂到 100
        let over = r#"{"rate_limit": [
            {"limit_window_seconds": 18000, "primary_window": {"used_percent": 140.0}}
        ]}"#;
        assert_eq!(parse_wham_usage(over).unwrap().session_used, Some(100));
        // 只有無法辨識的區間、非 JSON 回應、缺少 rate_limit：None
        assert_eq!(
            parse_wham_usage(
                r#"{"rate_limit": [{"limit_window_seconds": 999, "primary_window": {"used_percent": 1.0}}]}"#
            ),
            None
        );
        assert_eq!(parse_wham_usage("not json"), None);
        assert_eq!(parse_wham_usage(r#"{"usage": 1}"#), None);
    }

    #[test]
    fn parse_claude_usage_prefers_limits_and_falls_back() {
        let limits = r#"{"limits": [
            {"kind": "session", "percent": 17, "resets_at": "2026-07-06T10:59:59Z"},
            {"kind": "weekly_all", "percent": 63, "resets_at": "2026-07-13T10:59:59Z"},
            {"kind": "weekly_scoped", "percent": 99}
        ]}"#;
        let snapshot = parse_claude_usage(limits).unwrap();
        assert_eq!(snapshot.session_used, Some(17));
        // weekly_scoped 不得覆寫 weekly_all
        assert_eq!(snapshot.weekly_used, Some(63));
        assert_eq!(
            snapshot.session_reset,
            Some(parse_iso8601_unix("2026-07-06T10:59:59Z").unwrap())
        );
        // 舊版結構：five_hour／seven_day
        let legacy = r#"{"five_hour": {"utilization": 17.0, "resets_at": "2026-07-06T10:59:59Z"}, "seven_day": {"utilization": 63.0}}"#;
        let snapshot = parse_claude_usage(legacy).unwrap();
        assert_eq!(snapshot.session_used, Some(17));
        assert_eq!(snapshot.weekly_used, Some(63));
        assert_eq!(snapshot.weekly_reset, None);
        assert_eq!(parse_claude_usage("{}"), None);
        assert_eq!(parse_claude_usage("not json"), None);
    }

    #[test]
    fn parse_iso8601_unix_handles_offsets_and_fractions() {
        assert_eq!(
            parse_iso8601_unix("2026-07-06T10:59:59Z"),
            Some(1_783_335_599)
        );
        assert_eq!(
            parse_iso8601_unix("2026-07-06T10:59:59+05:30"),
            Some(1_783_315_799)
        );
        assert_eq!(
            parse_iso8601_unix("2026-07-06T10:59:59-05:00"),
            Some(1_783_353_599)
        );
        assert_eq!(
            parse_iso8601_unix("2024-01-01T00:00:00Z"),
            Some(1_704_067_200)
        );
        // 小數秒忽略
        assert_eq!(
            parse_iso8601_unix("2026-07-06T10:59:59.800387Z"),
            Some(1_783_335_599)
        );
        assert_eq!(parse_iso8601_unix("not-a-date"), None);
        assert_eq!(parse_iso8601_unix(""), None);
    }

    #[test]
    fn jwt_account_id_reads_claim_without_signature_check() {
        let payload = serde_json::json!({
            "https://api.openai.com/auth": {"chatgpt_account_id": "acct-123"}
        });
        let token = format!(
            "h.{}.s",
            base64url_encode(&serde_json::to_vec(&payload).unwrap())
        );
        assert_eq!(jwt_account_id(&token).as_deref(), Some("acct-123"));
        let empty = serde_json::json!({"https://api.openai.com/auth": {"chatgpt_account_id": ""}});
        let token = format!(
            "h.{}.s",
            base64url_encode(&serde_json::to_vec(&empty).unwrap())
        );
        assert_eq!(jwt_account_id(&token), None);
        assert_eq!(jwt_account_id("no-dot"), None);
    }

    #[test]
    fn token_set_from_value_filters_expiry() {
        let now = now_unix();
        let value =
            serde_json::json!({"access_token": "at", "refresh_token": "rt", "expires_in": 3600});
        let (at, rt, expires_at) = token_set_from_value(&value).unwrap();
        assert_eq!(at, "at");
        assert_eq!(rt, "rt");
        assert!((expires_at - now - 3600).abs() <= 5);
        // 超出合理範圍的 expires_in 退回一小時
        let odd = serde_json::json!({"access_token": "at", "refresh_token": "rt", "expires_in": 5});
        let (_, _, expires_at) = token_set_from_value(&odd).unwrap();
        assert!((expires_at - now - 3600).abs() <= 5);
        // 缺少 refresh_token：None
        assert!(token_set_from_value(&serde_json::json!({"access_token": "at"})).is_none());
    }

    #[test]
    fn parse_token_response_maps_invalid_grant_to_dead() {
        let ok = UsageHttp::Ok(r#"{"access_token":"at","refresh_token":"rt"}"#.to_string());
        assert!(parse_token_response(ok).unwrap().is_some());
        let dead = UsageHttp::Failed("HTTP 400: invalid_grant".to_string());
        assert!(parse_token_response(dead).unwrap().is_none());
        let other = UsageHttp::Failed("HTTP 500: boom".to_string());
        assert!(parse_token_response(other).is_err());
        assert!(parse_token_response(UsageHttp::Unauthorized).is_err());
        let missing = UsageHttp::Ok(r#"{"refresh_token":"rt"}"#.to_string());
        assert!(parse_token_response(missing).is_err());
    }

    #[test]
    fn providers_map_args_and_endpoints() {
        assert_eq!(Provider::from_arg("codex"), Some(Provider::Codex));
        assert_eq!(Provider::from_arg("claude"), Some(Provider::Claude));
        assert_eq!(Provider::from_arg("gemini"), None);
        assert_eq!(Provider::Codex.key(), "codex");
        assert_eq!(Provider::Claude.callback_path(), "/callback");
        assert_eq!(
            Provider::Codex.redirect_uri(9),
            "http://127.0.0.1:9/auth/callback"
        );
        assert_eq!(
            Provider::Claude.redirect_uri(9),
            "http://localhost:9/callback"
        );
    }

    #[test]
    fn build_codex_auth_url_switches_on_reauth() {
        let first = build_codex_auth_url(
            "state1",
            "challenge1",
            "http://127.0.0.1:9/auth/callback",
            "urn:uuid:host",
            None,
        );
        assert!(first.starts_with("https://auth.openai.com/api/accounts/authorize?"));
        assert!(first.contains("response_type=code"));
        assert!(first.contains("client_id=dynamic_agent_client"));
        assert!(first.contains("agent_name_hint=DeskKit"));
        assert!(first.contains("ext_agent_host_id=urn%3Auuid%3Ahost"));
        assert!(first.contains("code_challenge=challenge1"));
        assert!(first.contains("code_challenge_method=S256"));
        assert!(first.contains("state=state1"));
        assert!(first.contains("resource=https%3A%2F%2Fapi.openai.com%2Fv1"));
        let cred = CodexCredential {
            client_id: "oaiapp_abc".to_string(),
            account_id: String::new(),
            access_token: "at".to_string(),
            refresh_token: "rt".to_string(),
            id_token: Some("idt".to_string()),
            expires_at: 0,
            scopes: Vec::new(),
        };
        let reauth = build_codex_auth_url(
            "state2",
            "challenge2",
            "http://127.0.0.1:9/auth/callback",
            "urn:uuid:host",
            Some(&cred),
        );
        assert!(reauth.contains("client_id=oaiapp_abc"));
        assert!(reauth.contains("id_token_hint=idt"));
        assert!(!reauth.contains("agent_name_hint"));
    }

    #[test]
    fn build_claude_auth_url_matches_cli_parameters() {
        let url = build_claude_auth_url("state1", "challenge1", "http://localhost:9/callback");
        assert!(url.starts_with("https://claude.ai/oauth/authorize?"));
        assert!(url.contains("client_id=9d1c250a-e61b-44d9-88ed-5944d1962f5e"));
        assert!(url.contains("scope=user%3Ainference%20user%3Aprofile"));
        assert!(url.contains("response_type=code"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("redirect_uri=http%3A%2F%2Flocalhost%3A9%2Fcallback"));
    }

    #[test]
    fn credential_serde_round_trips_and_defaults() {
        let cred = CodexCredential {
            client_id: "c1".to_string(),
            account_id: "a1".to_string(),
            access_token: "at".to_string(),
            refresh_token: "rt".to_string(),
            id_token: Some("it".to_string()),
            expires_at: 123,
            scopes: vec!["s1".to_string()],
        };
        let text = serde_json::to_string(&cred).unwrap();
        assert_eq!(
            serde_json::from_str::<CodexCredential>(&text).unwrap(),
            cred
        );
        // 舊版資料沒有 scopes 與 id_token：預設值補上
        let legacy = r#"{"client_id":"c","access_token":"a","refresh_token":"r","expires_at":1}"#;
        let parsed = serde_json::from_str::<CodexCredential>(legacy).unwrap();
        assert_eq!(parsed.scopes.len(), 0);
        assert_eq!(parsed.id_token, None);
        assert_eq!(parsed.account_id, "");
        let claude = ClaudeCredential {
            access_token: "a".to_string(),
            refresh_token: "r".to_string(),
            expires_at: 2,
        };
        let text = serde_json::to_string(&claude).unwrap();
        assert_eq!(
            serde_json::from_str::<ClaudeCredential>(&text).unwrap(),
            claude
        );
    }
}
