//! AI 使用量小工具的官方用量同步：以預設瀏覽器進行 `OAuth` 授權，本機 loopback 接收回呼。
//!
//! 這是 AI 使用量小工具唯一的資料來源：沒有手動輸入、也不讀取其他工具產生的本機檔案。
//!
//! 宿主本身**不載入任何 `WebView` 元件**：
//! - ChatGPT／Codex 走 `OpenAI` Sign in with ChatGPT（SIWC）授權；用量取自
//!   `chatgpt.com/backend-api/wham/usage`（第一方內部端點，非正式發布的 API 契約）。
//! - Claude 走與官方 Claude Code CLI 相同的 `OAuth` 流程；用量取自
//!   `api.anthropic.com/api/oauth/usage`（同樣未正式發布，標頭模擬官方 CLI）。
//! - Google Antigravity（內部識別碼沿用 `gemini`）走 Antigravity 用戶端的 Google `OAuth`
//!   流程（含 `loadCodeAssist`／`onboardUser` 開通）；用量取自
//!   `daily-cloudcode-pa.googleapis.com` 的配額摘要，依模型群組（Gemini、Claude/GPT）分列。
//!   它不含 Gemini App 或 Gemini Code Assist 的額度，因此不另列「Google Gemini」。
//! - `OpenRouter` 走官方授權頁（PKCE）取得 API 金鑰；用量取自 `/api/v1/credits`，
//!   失敗時退回 `/api/v1/key` 的預算資訊。
//!
//! 權杖以 DPAPI 加密保存在 `secrets/` 目錄，只有同一位 Windows 使用者可解密；
//! 小工具只收到狀態、方案名稱、額度名稱、百分比與重置時間，看不到任何權杖。
//!
//! 每個服務的用量是一份**額度清單**：群組、時段長度、已用百分比與重置時間。時段一律以
//! 官方回報的長度表示（5 小時、每週、每月或任何其他長度），不認得的也照樣保留。
//! 方案名稱只取自既有回應的欄位（`plan_type`、`paidTier`／`currentTier`），沒有就不顯示。
//! 線路格式見 [`build_live_state`]；快取檔 `ai-usage.json` 仍讀得懂舊版的固定兩欄，
//! 也繼續寫出這兩欄。更新失敗時保留上一次的數值，只改狀態。
//!
//! 動作（由 `handle()` 解析）：
//! - `ai/login?<provider>`：開啟預設瀏覽器完成授權，收到回呼後保存權杖。
//! - `ai/logout?<provider>`：刪除本機權杖；Codex 另盡力呼叫撤銷端點。
//! - `ai/fetch?<provider>`：刷新必要時取得的權杖並抓取用量快照。
//!
//! 宿主狀態是 `ok`（最近一次同步成功）、`failed`（最近一次同步失敗）或 `syncing`（正在同步）；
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

// 其他服務各有一個檔案；放在這個模組之下，共用這裡的額度型別、本機回呼與編碼函式。
#[path = "ai/mod.rs"]
mod ai;

/// 小工具識別鍵。
pub(crate) const WIDGET_ID: &str = "com.deskkit.ai-usage";
/// 推送給小工具的即時狀態鍵。
const LIVE_KEY: &str = "ai_live_state";
/// 同步快取檔（與即時推送同一份內容）。
const CACHE_FILE: &str = "ai-usage.json";
/// 兩次用量抓取之間的最短間隔。
const MIN_FETCH_GAP: Duration = Duration::from_secs(60);
/// 等待瀏覽器回呼的逾時。官方 Codex CLI 給 10 分鐘，讓使用者有足夠時間完成
/// 瀏覽器登入（含 MFA 驗證與切換帳號）；180 秒對這些流程過於緊迫。
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(600);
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
/// Codex 的權杖發行者。
const CODEX_ISSUER: &str = "https://auth.openai.com";
/// Codex `OpenID` discovery 端點（讀取發行者與撤銷端點）。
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
/// Gemini（Antigravity）授權與權杖端點。Antigravity 是 2026 年起 Google 消費者帳號
/// 唯一的官方入口（gemini-cli 的公開用戶端對消費者帳號已回傳 `UNSUPPORTED_CLIENT`）。
const GEMINI_AUTHORIZE_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GEMINI_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
/// Antigravity 的公開用戶端（與官方 Antigravity Hub 用戶端相同）。
const GEMINI_CLIENT_ID: &str =
    "1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com";
const GEMINI_CLIENT_SECRET: &str = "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";
/// Gemini 申請的範圍（與 Antigravity 官方用戶端相同）。
const GEMINI_SCOPES: &str = "https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/userinfo.email https://www.googleapis.com/auth/userinfo.profile https://www.googleapis.com/auth/cclog https://www.googleapis.com/auth/experimentsandconfigs";
/// Antigravity 用量（配額摘要）端點與開通端點。
const GEMINI_QUOTA_HOST: &str = "daily-cloudcode-pa.googleapis.com";
const GEMINI_QUOTA_PATH: &str = "/v1internal:retrieveUserQuotaSummary";
const GEMINI_CODEASSIST_HOST: &str = "cloudcode-pa.googleapis.com";
const GEMINI_LOAD_PATH: &str = "/v1internal:loadCodeAssist";
const GEMINI_ONBOARD_PATH: &str = "/v1internal:onboardUser";
/// Antigravity Hub 的指紋標頭（用量端點要求；固定模擬官方 Hub 用戶端）。
const GEMINI_USER_AGENT: &str = "antigravity/hub/2.33.0 darwin/arm64";
const GEMINI_CLIENT_VERSION: &str = "2.33.0";
/// `OpenRouter` 授權與金鑰交換端點（`OAuth` 換得長期 API 金鑰，無重新整理機制）。
const OPENROUTER_AUTHORIZE_URL: &str = "https://openrouter.ai/auth";
const OPENROUTER_KEYS_URL: &str = "https://openrouter.ai/api/v1/auth/keys";
/// `OpenRouter` 用量端點（帳戶點數餘額）。
const OPENROUTER_HOST: &str = "openrouter.ai";
const OPENROUTER_CREDITS_PATH: &str = "/api/v1/credits";
const OPENROUTER_KEY_PATH: &str = "/api/v1/key";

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

/// 使用者要求取消等待中的登入（受理新的登入時清除）。
static LOGIN_CANCEL: AtomicBool = AtomicBool::new(false);

/// 使用者取消登入時的結果文字（不算失敗）。
const LOGIN_CANCELLED: &str = "已取消登入";

/// 取消正在等待瀏覽器的登入（沒有登入時沒有作用）。
pub(crate) fn cancel_login() {
    LOGIN_CANCEL.store(true, Ordering::SeqCst);
}

/// 上次用量抓取時間（節流用）。
static LAST_FETCH: Mutex<Option<Instant>> = Mutex::new(None);

/// 可登入與同步的供應商（唯一來源是 [`deskkit_common::ai_providers`]）。
fn provider_ids() -> impl Iterator<Item = &'static str> {
    deskkit_common::ai_providers::offered_ai_providers().map(|p| p.id)
}

/// 是否有這個服務的登入流程（目錄先列出、流程還沒做好的服務不提供登入）。
pub(crate) fn supports(id: &str) -> bool {
    known_provider(id).is_some()
}

fn known_provider(id: &str) -> Option<&'static str> {
    provider_ids().find(|p| *p == id)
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
    /// Gemini（Antigravity；Google 消費者帳號的官方入口）。
    Gemini,
    /// OpenRouter（OAuth 換得長期 API 金鑰）。
    OpenRouter,
}

impl Provider {
    /// 由參數判斷供應商；未知時回傳 `None`。
    fn from_arg(arg: &str) -> Option<Self> {
        match arg {
            "codex" => Some(Self::Codex),
            "claude" => Some(Self::Claude),
            "gemini" => Some(Self::Gemini),
            "openrouter" => Some(Self::OpenRouter),
            _ => None,
        }
    }

    /// 本機回呼路徑（不同供應商對回呼路徑的要求不同）。
    fn callback_path(self) -> &'static str {
        match self {
            Self::Codex => "/auth/callback",
            Self::Claude | Self::OpenRouter => "/callback",
            Self::Gemini => "/oauth2callback",
        }
    }

    /// 授權後導回本機的回呼 URI；必須與權杖交換時送出的一致。
    fn redirect_uri(self, port: u16) -> String {
        match self {
            Self::Codex => format!("http://127.0.0.1:{port}/auth/callback"),
            Self::Claude => format!("http://localhost:{port}/callback"),
            Self::Gemini => format!("http://127.0.0.1:{port}/oauth2callback"),
            Self::OpenRouter => format!("http://127.0.0.1:{port}/callback"),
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

/// Gemini（Antigravity）權杖組（DPAPI 加密後保存在 `secrets/ai-gemini.bin`）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
struct GeminiCredential {
    /// 存取權杖。
    access_token: String,
    /// 刷新權杖。
    refresh_token: String,
    /// 存取權杖到期時間（Unix 秒）。
    expires_at: i64,
    /// Antigravity 專案識別碼（用量端點需要；開通失敗時為空字串）。
    #[serde(default)]
    project_id: String,
    /// Antigravity 方案層級（開通時取得；預設為空字串）。
    #[serde(default)]
    tier_id: String,
    /// 方案的官方顯示名稱（開通時取得；舊版憑證沒有這一欄，重新登入後才有）。
    #[serde(default)]
    plan_name: String,
}

/// `OpenRouter` 憑證（DPAPI 加密後保存在 `secrets/ai-openrouter.bin`）。
/// `OAuth` 交換換得的是長期 API 金鑰：不會過期、也不需要重新整理。
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
struct OpenRouterCredential {
    /// API 金鑰（`sk-or-…`）。
    api_key: String,
}

/// 讀取並解析一組 DPAPI 憑證。
fn load_credential<T: serde::de::DeserializeOwned>(data_dir: &Path, name: &str) -> Option<T> {
    secret_store::load(data_dir, name).and_then(|text| serde_json::from_str::<T>(&text).ok())
}

/// 刪除一組憑證，連同整併備份裡的副本（不存在視為成功）。
pub(crate) fn delete_credential(data_dir: &Path, name: &str) {
    crate::credential_files::forget_secret(data_dir, name);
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

/// 送出 POST JSON 請求（`Content-Type: application/json`）。
fn post_json(host: &str, path: &str, body: &str, extra_headers: &[(&str, &str)]) -> UsageHttp {
    let mut headers: Vec<(&str, &str)> = vec![("Content-Type", "application/json")];
    headers.extend_from_slice(extra_headers);
    let request = HttpRequest {
        method: "POST",
        host,
        path,
        headers: &headers,
        body: Some(body.as_bytes()),
        max_body_bytes: 64 * 1024,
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

/// Antigravity API 的共用標頭（Authorization、Content-Type 與 Hub 指紋）。
fn gemini_api_headers(access_token: &str) -> Vec<(String, String)> {
    vec![
        (
            "Authorization".to_string(),
            format!("Bearer {access_token}"),
        ),
        ("Content-Type".to_string(), "application/json".to_string()),
        ("User-Agent".to_string(), GEMINI_USER_AGENT.to_string()),
    ]
}

/// 抓取 Gemini（Antigravity）配額摘要。專案識別碼為空時送出空物件（端點容忍）。
fn request_gemini_usage(access_token: &str, project_id: &str) -> UsageHttp {
    let base = gemini_api_headers(access_token);
    let mut extra: Vec<(&str, &str)> = base
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    extra.push(("X-Client-Name", "antigravity"));
    extra.push(("X-Client-Version", GEMINI_CLIENT_VERSION));
    let body = if project_id.is_empty() {
        "{}".to_string()
    } else {
        format!(
            r#"{{"project":{}}}"#,
            serde_json::Value::String(project_id.to_string())
        )
    };
    post_json(GEMINI_QUOTA_HOST, GEMINI_QUOTA_PATH, &body, &extra)
}

/// 抓取 `OpenRouter` 帳戶點數餘額。
fn request_openrouter_credits(api_key: &str) -> UsageHttp {
    let bearer = format!("Bearer {api_key}");
    let user_agent = concat!("DeskKit/", env!("CARGO_PKG_VERSION")).to_string();
    let headers = [
        ("Authorization", bearer.as_str()),
        ("Accept", "application/json"),
        ("User-Agent", user_agent.as_str()),
    ];
    get_json(OPENROUTER_HOST, OPENROUTER_CREDITS_PATH, &headers)
}

/// 抓取 `OpenRouter` 目前 API 金鑰的資訊（點數端點不可用時的退回來源）。
fn request_openrouter_key(api_key: &str) -> UsageHttp {
    let bearer = format!("Bearer {api_key}");
    let user_agent = concat!("DeskKit/", env!("CARGO_PKG_VERSION")).to_string();
    let headers = [
        ("Authorization", bearer.as_str()),
        ("Accept", "application/json"),
        ("User-Agent", user_agent.as_str()),
    ];
    get_json(OPENROUTER_HOST, OPENROUTER_KEY_PATH, &headers)
}

/// 額度的時段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Window {
    /// 固定長度（秒）
    Seconds(u64),
    /// 帳戶點數：沒有時段
    Credits,
    /// 官方只說會滾動重置，沒有說明長度
    Rolling,
    /// 沒有上限的餘額（單位的百分之一；美元或點數）：沒有時段，也沒有已用百分比
    Balance { hundredths: u64, dollars: bool },
    /// 官方沒有說明長度
    Unknown,
}

const FIVE_HOURS: u64 = 18_000;
const ONE_DAY: u64 = 86_400;
const ONE_WEEK: u64 = 604_800;
/// 官方只寫「每月」而沒有給秒數時使用的長度。
const ONE_MONTH: u64 = 30 * ONE_DAY;

impl Window {
    /// 線路格式與快取檔中的寫法：秒數、`credits`、`rolling`、`balance` 或空字串。
    fn token(self) -> String {
        match self {
            Self::Seconds(secs) => secs.to_string(),
            Self::Credits => "credits".to_string(),
            Self::Rolling => "rolling".to_string(),
            Self::Balance { .. } => "balance".to_string(),
            Self::Unknown => String::new(),
        }
    }

    /// 讀回 [`Self::token`]；不認得的內容視為沒有說明長度。
    fn from_token(token: &str) -> Self {
        match token {
            "credits" => return Self::Credits,
            "rolling" => return Self::Rolling,
            _ => {}
        }
        token
            .parse::<u64>()
            .ok()
            .filter(|secs| *secs > 0)
            .map_or(Self::Unknown, Self::Seconds)
    }
}

/// 一項額度。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Quota {
    /// 所屬群組（例：`Gemini`、`Claude/GPT`）；服務只有一組額度時為空字串
    group: String,
    window: Window,
    /// 已用百分比（0–100）
    used: u8,
    /// 重置時間（Unix 秒）；端點未提供時為 `None`
    reset: Option<u64>,
}

impl Quota {
    const fn plain(window: Window, used: u8, reset: Option<u64>) -> Self {
        Self {
            group: String::new(),
            window,
            used,
            reset,
        }
    }
}

/// 用量快照：至少有一項額度，順序與官方回應相同。
#[derive(Debug, Clone, PartialEq, Eq)]
struct UsageSnapshot {
    /// 方案名稱（官方回應有提供時）
    plan: Option<String>,
    quotas: Vec<Quota>,
}

impl UsageSnapshot {
    /// 沒有任何額度時視為無法辨識的回應。
    fn new(plan: Option<String>, mut quotas: Vec<Quota>) -> Option<Self> {
        quotas.truncate(MAX_QUOTAS);
        (!quotas.is_empty()).then_some(Self { plan, quotas })
    }

    /// 補上另外取得的方案名稱（空字串表示沒有）。
    fn with_plan(mut self, plan: &str) -> Self {
        let plan = clean_label(plan, MAX_PLAN_CHARS);
        if !plan.is_empty() {
            self.plan = Some(plan);
        }
        self
    }
}

/// 單一服務最多保留的額度數。
const MAX_QUOTAS: usize = 8;
/// 額度群組名稱與方案名稱的長度上限（字元）。
const MAX_GROUP_CHARS: usize = 24;
const MAX_PLAN_CHARS: usize = 32;

/// 清理來自網路的名稱：控制字元、不可見的方向與格式字元，以及線路格式、設定字串與卡面標記
/// 用到的符號一律換成空白，連續空白合併，最後限制長度。
fn clean_label(raw: &str, max_chars: usize) -> String {
    let spaced: String = raw
        .chars()
        .take(max_chars.saturating_mul(8))
        .map(|c| match c {
            '|'
            | ';'
            | ','
            | '='
            | '"'
            | '['
            | ']'
            | '\\'
            | '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let joined = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = joined.chars().take(max_chars).collect();
    cut.trim_end().to_string()
}

/// 百分比（0–100）取整數；非有限值回傳 `None`。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn percent(value: f64) -> Option<u8> {
    value
        .is_finite()
        .then(|| value.clamp(0.0, 100.0).round() as u8)
}

/// 解析 wham/usage 回應。
///
/// 官方用戶端（openai/codex 的 `RateLimitStatusPayload`）的格式是 `rate_limit` 物件，內含
/// `primary_window` 與 `secondary_window`，各有 `used_percent`、`limit_window_seconds` 與
/// `reset_at`；另接受舊的陣列寫法。所有時段都保留，長度由 `limit_window_seconds` 決定
/// （免費帳號只有一個月的時段）。
fn parse_wham_usage(body: &str) -> Option<UsageSnapshot> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    let rate_limit = parsed.get("rate_limit")?;
    let mut quotas = Vec::new();
    let mut push = |window: Option<&Value>, seconds: Option<u64>| {
        let Some(window) = window else { return };
        // 單一時段欄位異常時跳過該筆，不拖垮整個回應
        let Some(used) = window
            .get("used_percent")
            .and_then(Value::as_f64)
            .and_then(percent)
        else {
            return;
        };
        let length = window
            .get("limit_window_seconds")
            .and_then(Value::as_u64)
            .or(seconds)
            .filter(|secs| *secs > 0)
            .map_or(Window::Unknown, Window::Seconds);
        let reset = ["reset_at", "expires_at"]
            .iter()
            .find_map(|key| window.get(key).and_then(Value::as_u64))
            .filter(|at| *at > 0);
        quotas.push(Quota::plain(length, used, reset));
    };
    if let Some(buckets) = rate_limit.as_array() {
        for bucket in buckets {
            push(
                bucket.get("primary_window"),
                bucket.get("limit_window_seconds").and_then(Value::as_u64),
            );
        }
    } else {
        push(rate_limit.get("primary_window"), None);
        push(rate_limit.get("secondary_window"), None);
    }
    let plan = parsed
        .get("plan_type")
        .and_then(Value::as_str)
        .and_then(chatgpt_plan_name)
        .map(str::to_string);
    UsageSnapshot::new(plan, quotas)
}

/// `plan_type` 的顯示名稱；沒有把握的內部代號不顯示。
fn chatgpt_plan_name(plan_type: &str) -> Option<&'static str> {
    Some(match plan_type {
        "free" => "ChatGPT Free",
        "go" => "ChatGPT Go",
        "plus" => "ChatGPT Plus",
        "pro" => "ChatGPT Pro",
        "team" => "ChatGPT Team",
        "business" => "ChatGPT Business",
        "enterprise" => "ChatGPT Enterprise",
        "edu" | "education" => "ChatGPT Edu",
        _ => return None,
    })
}

/// 解析 Claude usage 端點回應。優先讀取新版 `limits[]` 結構，退回舊版
/// `five_hour`／`seven_day` 結構；單一模型的 `weekly_scoped` 不是整體額度，不列入。
/// 回應沒有方案名稱。
fn parse_claude_usage(body: &str) -> Option<UsageSnapshot> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    let reset_of = |entry: &Value| {
        entry
            .get("resets_at")
            .and_then(Value::as_str)
            .and_then(parse_iso8601_unix)
    };
    if let Some(limits) = parsed.get("limits").and_then(Value::as_array) {
        let find = |kind: &str, seconds: u64| {
            let entry = limits
                .iter()
                .rfind(|e| e.get("kind").and_then(Value::as_str) == Some(kind))?;
            let used = percent(entry.get("percent")?.as_f64()?)?;
            Some(Quota::plain(
                Window::Seconds(seconds),
                used,
                reset_of(entry),
            ))
        };
        let quotas = [find("session", FIVE_HOURS), find("weekly_all", ONE_WEEK)];
        return UsageSnapshot::new(None, quotas.into_iter().flatten().collect());
    }
    let find = |key: &str, seconds: u64| {
        let entry = parsed.get(key)?;
        let used = percent(entry.get("utilization")?.as_f64()?)?;
        Some(Quota::plain(
            Window::Seconds(seconds),
            used,
            reset_of(entry),
        ))
    };
    let quotas = [find("five_hour", FIVE_HOURS), find("seven_day", ONE_WEEK)];
    UsageSnapshot::new(None, quotas.into_iter().flatten().collect())
}

/// 解析 Antigravity 配額摘要回應：`groups[].buckets[]` 的每一桶都是一項額度，標上所屬的
/// 模型群組；已用百分比 = `(1 − remainingFraction) × 100`。同群組同時段只取第一筆。
/// 被上游停用（`disabled`）的桶直接跳過，但停用的 5 小時／每日桶視為耗盡（100%）。
/// 重置時間可能是毫秒／秒時間戳或 ISO-8601 字串。
fn parse_antigravity_usage(body: &str) -> Option<UsageSnapshot> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    // groups 可能在頂層或包在 quotaSummary 裡（上游兩種格式都遇過）。
    let groups = parsed.get("groups").and_then(Value::as_array).or_else(|| {
        parsed
            .get("quotaSummary")
            .and_then(|summary| summary.get("groups"))
            .and_then(Value::as_array)
    })?;
    let mut quotas: Vec<Quota> = Vec::new();
    for group in groups {
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for bucket in buckets {
            let window = antigravity_window(bucket);
            let used = if bucket
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                if !matches!(window, Window::Seconds(FIVE_HOURS | ONE_DAY)) {
                    continue;
                }
                100
            } else {
                let Some(used) = bucket
                    .get("remainingFraction")
                    .and_then(Value::as_f64)
                    .and_then(|left| percent((1.0 - left) * 100.0))
                else {
                    continue;
                };
                used
            };
            let label = antigravity_group(group, bucket);
            if quotas
                .iter()
                .any(|q| q.group == label && q.window == window)
            {
                continue;
            }
            quotas.push(Quota {
                group: label,
                window,
                used,
                reset: parse_antigravity_reset(bucket.get("resetTime")),
            });
        }
    }
    UsageSnapshot::new(None, quotas)
}

/// 讀取物件中的名稱欄位，依序接成一段文字。
fn joined_names(value: &Value, keys: &[&str]) -> String {
    keys.iter()
        .filter_map(|key| value.get(key).and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Antigravity 桶的時段：先看 `window`，再看名稱裡的字樣。
fn antigravity_window(bucket: &Value) -> Window {
    let text = joined_names(bucket, &["window", "bucketId", "displayName"]).to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if has(&["weekly"]) {
        Window::Seconds(ONE_WEEK)
    } else if has(&["5h", "five hour", "5 hour", "5-hour"]) {
        Window::Seconds(FIVE_HOURS)
    } else if has(&["daily"]) {
        Window::Seconds(ONE_DAY)
    } else if has(&["monthly"]) {
        Window::Seconds(ONE_MONTH)
    } else {
        Window::Unknown
    }
}

/// Antigravity 額度的群組名稱：先看群組本身的名稱，看不出是哪個模型家族時看桶的名稱，
/// 都看不出來時使用官方的群組名稱。
fn antigravity_group(group: &Value, bucket: &Value) -> String {
    let family = |text: &str| {
        let text = text.to_ascii_lowercase();
        let third_party = text.contains("3p") || text.contains("third");
        let claude = text.contains("claude");
        let gpt = text.contains("gpt");
        match (text.contains("gemini"), claude, gpt) {
            (true, false, false) => Some("Gemini"),
            (false, true, true) => Some("Claude/GPT"),
            (false, true, false) => Some("Claude"),
            (false, false, true) => Some("GPT"),
            (false, false, false) if third_party => Some("Claude/GPT"),
            _ => None,
        }
    };
    let own = joined_names(group, &["groupId", "id", "name", "displayName"]);
    let inner = joined_names(bucket, &["bucketId", "displayName"]);
    if let Some(known) = family(&own).or_else(|| family(&inner)) {
        return known.to_string();
    }
    ["displayName", "name"]
        .iter()
        .find_map(|key| group.get(key).and_then(Value::as_str))
        .map(|name| clean_label(name, MAX_GROUP_CHARS))
        .unwrap_or_default()
}

/// Antigravity 重置時間：毫秒／秒 Unix time戳或 ISO-8601 字串。
fn parse_antigravity_reset(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    if let Some(millis) = value.as_u64() {
        return Some(millis / 1000);
    }
    if let Some(text) = value.as_str() {
        if let Ok(number) = text.parse::<u64>() {
            return Some(number / 1000);
        }
        return parse_iso8601_unix(text);
    }
    None
}

/// 解析 `OpenRouter` 點數回應：已用百分比 = `total_usage ÷ total_credits × 100`。
/// `OpenRouter` 沒有時間區間重置，因此沒有重置時間。
fn parse_openrouter_credits(body: &str) -> Option<UsageSnapshot> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    let data = parsed.get("data")?;
    let total = data.get("total_credits").and_then(Value::as_f64)?;
    let usage = data.get("total_usage").and_then(Value::as_f64)?;
    if total <= 0.0 || !total.is_finite() {
        return None;
    }
    let used = percent(usage / total * 100.0)?;
    UsageSnapshot::new(None, vec![Quota::plain(Window::Credits, used, None)])
}

/// 解析 `OpenRouter` `/api/v1/key` 回應（點數端點回 403 時的退回來源）：
/// 以作用中的預算（`effective_budget`）計算已用百分比與重置時間。
fn parse_openrouter_key(body: &str) -> Option<UsageSnapshot> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    let data = parsed.get("data").unwrap_or(&parsed);
    let budget = data.get("effective_budget")?;
    let limit = budget.get("limit_usd").and_then(Value::as_f64)?;
    let spend = budget.get("spend_usd").and_then(Value::as_f64)?;
    if limit <= 0.0 || !limit.is_finite() {
        return None;
    }
    let used = percent(spend / limit * 100.0)?;
    let reset = budget
        .get("resets_at")
        .and_then(Value::as_str)
        .and_then(parse_iso8601_unix);
    UsageSnapshot::new(None, vec![Quota::plain(Window::Credits, used, reset)])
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
    let parsed = jwt_claims(id_token)?;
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

/// JWT 的內容（不驗證簽章）。
fn jwt_claims(token: &str) -> Option<Value> {
    serde_json::from_slice(&base64url_decode(token.split('.').nth(1)?)?).ok()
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
    nonce: &str,
    previous: Option<&CodexCredential>,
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
    // 發行者以 discovery 公布的為準；取不到時用官方文件寫明的值
    let issuer = discovery_value("issuer").unwrap_or_else(|| CODEX_ISSUER.to_string());
    codex_credential(&parsed, &issuer, client_id, nonce, previous)
}

/// 核對權杖回應並組成憑證。
///
/// ID 權杖直接由發行者的 HTTPS 端點取得，這裡核對發行者、對象、到期時間、`nonce` 與帳號；
/// 沒有以公開金鑰驗證簽章（內容只用來確認是這次登入，不當成身分證明）。
fn codex_credential(
    parsed: &Value,
    issuer: &str,
    client_id: &str,
    nonce: &str,
    previous: Option<&CodexCredential>,
) -> Result<CodexCredential, String> {
    let (access_token, refresh_token, expires_at) =
        token_set_from_value(parsed).ok_or("權杖回應欄位不完整")?;
    let text = |key: &str| parsed.get(key).and_then(Value::as_str);
    let id_token = text("id_token").ok_or("權杖回應欄位不完整")?;
    let claims = jwt_claims(id_token).ok_or("權杖回應欄位不完整")?;
    let claim = |key: &str| claims.get(key).and_then(Value::as_str);
    let for_us = match claims.get("aud") {
        Some(Value::Array(list)) => list.iter().any(|aud| aud.as_str() == Some(client_id)),
        aud => aud.and_then(Value::as_str) == Some(client_id),
    };
    let expires = claims.get("exp").and_then(Value::as_i64).unwrap_or(0);
    let current = expires + 300 > now_unix();
    if claim("iss") != Some(issuer) || !for_us || !current || claim("nonce") != Some(nonce) {
        return Err("登入回應不屬於這次登入，請重新登入".to_string());
    }
    // 重新登入必須是同一個帳號
    let subject = previous
        .and_then(|cred| cred.id_token.as_deref())
        .and_then(jwt_claims)
        .and_then(|old| old.get("sub")?.as_str().map(str::to_string));
    if subject.is_some_and(|old| claim("sub") != Some(old.as_str())) {
        return Err("這不是原本的帳號；要換帳號請先登出".to_string());
    }
    Ok(CodexCredential {
        client_id: client_id.to_string(),
        account_id: jwt_account_id(id_token).unwrap_or_default(),
        access_token,
        refresh_token,
        id_token: Some(id_token.to_string()),
        expires_at,
        // 實際取得的範圍；回應沒有寫時與要求的相同
        scopes: text("scope")
            .unwrap_or(CODEX_SCOPES)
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

/// 用授權碼換取 Gemini（Antigravity）權杖。Antigravity 用戶端有公開的
/// client secret（所有官方用戶端共用），因此交換時一併送出；同時送
/// `code_verifier` 作為 PKCE 驗證。
fn exchange_gemini_code(
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<GeminiCredential, String> {
    let form = form_encode(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
        ("client_id", GEMINI_CLIENT_ID),
        ("client_secret", GEMINI_CLIENT_SECRET),
    ]);
    let (host, path) = split_https_url(GEMINI_TOKEN_URL).ok_or("Gemini 權杖端點格式錯誤")?;
    let Some(parsed) = parse_token_response(post_form(host, path, &form, &[]))? else {
        return Err("授權碼已失效，請重新登入".to_string());
    };
    let (access_token, refresh_token, expires_at) =
        token_set_from_value(&parsed).ok_or("權杖回應欄位不完整")?;
    // 開通 Antigravity（盡力而為）：取得專案識別碼；失敗時仍保存憑證，
    // 之後抓取用量時會再試一次並回報錯誤。
    let account = antigravity_onboard(&access_token);
    Ok(GeminiCredential {
        access_token,
        refresh_token,
        expires_at,
        project_id: account.project_id,
        tier_id: account.tier_id,
        plan_name: account.plan_name,
    })
}

/// 用授權碼換取 `OpenRouter` API 金鑰。金鑰為長期有效：不會到期、
/// 也不需要重新整理。
fn exchange_openrouter_code(code: &str, verifier: &str) -> Result<OpenRouterCredential, String> {
    let body = serde_json::json!({
        "code": code,
        "code_verifier": verifier,
        "code_challenge_method": "S256",
    })
    .to_string();
    let (host, path) = split_https_url(OPENROUTER_KEYS_URL).ok_or("OpenRouter 交換端點格式錯誤")?;
    match post_json(host, path, &body, &[("Accept", "application/json")]) {
        UsageHttp::Ok(response_body) => {
            let parsed: Value =
                serde_json::from_str(&response_body).map_err(|_| "交換回應無法解析")?;
            let api_key = parsed
                .get("key")
                .and_then(Value::as_str)
                .filter(|key| !key.is_empty())
                .ok_or("交換回應缺少 key 欄位")?
                .to_string();
            Ok(OpenRouterCredential { api_key })
        }
        UsageHttp::Unauthorized => Err("OpenRouter 交換端點拒絕存取".to_string()),
        UsageHttp::Failed(error) => Err(format!("OpenRouter 交換失敗: {error}")),
    }
}

/// Antigravity 開通：先以 `loadCodeAssist` 查詢既有專案；沒有時以
/// `onboardUser` 建立並輪詢至完成（最多 6 次、每次間隔 2 秒）。
/// 失敗時回傳已取得的欄位（可能皆為空字串）。
fn antigravity_onboard(access_token: &str) -> AntigravityAccount {
    let metadata = format!(r#"{{"ideType":9,"platform":{ANTIGRAVITY_PLATFORM},"pluginType":2}}"#);
    let headers = gemini_api_headers(access_token);
    let header_refs: Vec<(&str, &str)> = headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let load_body = format!(r#"{{"metadata":{metadata}}}"#);
    let mut account = match post_json(
        GEMINI_CODEASSIST_HOST,
        GEMINI_LOAD_PATH,
        &load_body,
        &header_refs,
    ) {
        UsageHttp::Ok(body) => antigravity_project_fields(&body),
        UsageHttp::Unauthorized | UsageHttp::Failed(_) => {
            return AntigravityAccount::default();
        }
    };
    if !account.project_id.is_empty() {
        return account;
    }
    // 尚未開通：建立預設層級的專案並輪詢。
    let tier = tier_id_or_default(&account.tier_id);
    let onboard_body = format!(r#"{{"tier_id":"{tier}","metadata":{metadata}}}"#);
    for _ in 0..6 {
        match post_json(
            GEMINI_CODEASSIST_HOST,
            GEMINI_ONBOARD_PATH,
            &onboard_body,
            &header_refs,
        ) {
            UsageHttp::Ok(body) => {
                let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                if parsed.get("done").and_then(Value::as_bool).unwrap_or(false) {
                    let result = parsed.get("result").cloned().unwrap_or(Value::Null);
                    let done = antigravity_project_fields(&result.to_string());
                    if !done.project_id.is_empty() {
                        account.project_id = done.project_id;
                        account.tier_id = done.tier_id;
                        if !done.plan_name.is_empty() {
                            account.plan_name = done.plan_name;
                        }
                        return account;
                    }
                }
            }
            UsageHttp::Unauthorized | UsageHttp::Failed(_) => break,
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    account
}

/// 開通回應中會用到的 Antigravity 帳號欄位。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct AntigravityAccount {
    project_id: String,
    tier_id: String,
    /// 方案的官方顯示名稱；回應沒有提供時為空字串
    plan_name: String,
}

/// 由 Antigravity 回應取出專案識別碼與預設層級。
/// `cloudaicompanionProject` 可能是字串或 `{id}` 物件；`allowedTiers` 中
/// `isDefault` 為 true 者即預設層級（找不到時退回 `legacy-tier`）。方案名稱取自 `paidTier.name`，
/// 沒有付費方案時取 `currentTier.name`（與官方 gemini-cli 的順序相同）。
fn antigravity_project_fields(body: &str) -> AntigravityAccount {
    let parsed: Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(_) => return AntigravityAccount::default(),
    };
    let project = match parsed.get("cloudaicompanionProject") {
        Some(Value::String(text)) => text.clone(),
        Some(object) => object
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    };
    let tier = parsed
        .get("allowedTiers")
        .and_then(Value::as_array)
        .and_then(|tiers| {
            tiers.iter().find_map(|tier| {
                tier.get("isDefault")
                    .and_then(Value::as_bool)
                    .filter(|yes| *yes)
                    .and_then(|_| tier.get("id").and_then(Value::as_str))
            })
        })
        .unwrap_or("legacy-tier")
        .to_string();
    let plan_name = ["paidTier", "currentTier"]
        .iter()
        .find_map(|key| parsed.get(key)?.get("name")?.as_str())
        .map(|name| clean_label(name, MAX_PLAN_CHARS))
        .unwrap_or_default();
    AntigravityAccount {
        project_id: project,
        tier_id: tier,
        plan_name,
    }
}

/// 層級識別碼的空值退回。
fn tier_id_or_default(value: &str) -> &str {
    if value.is_empty() {
        "legacy-tier"
    } else {
        value
    }
}

/// `Antigravity` `ClientMetadata` 的平台列舉（`Antigravity` 二進位定義：
/// `darwin` x64=1／arm64=2、`linux` x64=3／arm64=4、`win32`=5、其他=0）。
#[cfg(windows)]
const ANTIGRAVITY_PLATFORM: i32 = 5;
#[cfg(not(windows))]
const ANTIGRAVITY_PLATFORM: i32 = 2;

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
    // 更新的回應不一定附上 ID 權杖：沒有時沿用上次的，帳號識別碼與重新登入的提示才不會遺失
    let id_token = parsed
        .get("id_token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| credential.id_token.clone());
    let account_id = id_token
        .as_deref()
        .and_then(jwt_account_id)
        .unwrap_or_else(|| credential.account_id.clone());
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

/// 刷新 Gemini（Antigravity）權杖。Google 的刷新回應不一定附帶新的刷新權杖：
/// 沒有時保留原有的。專案識別碼與層級沿用既有憑證。
fn refresh_gemini(credential: &GeminiCredential) -> Result<GeminiCredential, RefreshOutcome> {
    let form = form_encode(&[
        ("grant_type", "refresh_token"),
        ("refresh_token", &credential.refresh_token),
        ("client_id", GEMINI_CLIENT_ID),
        ("client_secret", GEMINI_CLIENT_SECRET),
        ("scope", GEMINI_SCOPES),
    ]);
    let Some((host, path)) = split_https_url(GEMINI_TOKEN_URL) else {
        return Err(RefreshOutcome::Unavailable);
    };
    let parsed = match parse_token_response(post_form(host, path, &form, &[])) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => return Err(RefreshOutcome::Dead),
        Err(_) => return Err(RefreshOutcome::Unavailable),
    };
    let Some(access_token) = parsed
        .get("access_token")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return Err(RefreshOutcome::Unavailable);
    };
    let refresh_token = parsed
        .get("refresh_token")
        .and_then(Value::as_str)
        .map_or_else(|| credential.refresh_token.clone(), str::to_string);
    let expires_at = now_unix()
        + parsed
            .get("expires_in")
            .and_then(Value::as_u64)
            .filter(|secs| (60..=86_400).contains(secs))
            .map_or(3600, |secs| i64::try_from(secs).unwrap_or(3600));
    Ok(GeminiCredential {
        access_token,
        refresh_token,
        expires_at,
        project_id: credential.project_id.clone(),
        tier_id: credential.tier_id.clone(),
        plan_name: credential.plan_name.clone(),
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

/// 取得可用的 Gemini（Antigravity）權杖（必要時刷新）。
fn gemini_token(data_dir: &Path) -> TokenState<GeminiCredential> {
    match load_credential::<GeminiCredential>(data_dir, "ai-gemini") {
        None => TokenState::NotConnected,
        Some(credential) => {
            if credential.expires_at > now_unix() + TOKEN_MARGIN_SECS {
                return TokenState::Ready(credential);
            }
            match refresh_gemini(&credential) {
                Ok(fresh) => {
                    let _ = save_credential(data_dir, "ai-gemini", &fresh);
                    TokenState::Ready(fresh)
                }
                Err(RefreshOutcome::Dead) => TokenState::Dead,
                Err(_) => TokenState::Unavailable,
            }
        }
    }
}

/// 取得 `OpenRouter` 憑證。API 金鑰不會過期：一律可直接使用。
fn openrouter_credential(data_dir: &Path) -> TokenState<OpenRouterCredential> {
    match load_credential::<OpenRouterCredential>(data_dir, "ai-openrouter") {
        None => TokenState::NotConnected,
        Some(credential) => TokenState::Ready(credential),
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
    /// 服務先前拒絕或限流，還沒到下次可以嘗試的時間：沒有連線，保留上次的結果與狀態。
    Later,
}

/// 以識別碼抓取用量：有獨立檔案的服務交給 [`ai`]。
fn fetch_by_id(id: &str, data_dir: &Path) -> FetchOutcome {
    if let Some(connector) = ai::find(id) {
        return ai::fetch(connector, data_dir);
    }
    Provider::from_arg(id).map_or_else(
        || FetchOutcome::Err("未知的供應商".to_string()),
        |provider| fetch_provider(provider, data_dir),
    )
}

/// 以識別碼登入。
fn login_by_id(id: &str, data_dir: &Path) -> Result<(), String> {
    if let Some(connector) = ai::find(id) {
        return ai::sign_in(connector, data_dir);
    }
    let provider = Provider::from_arg(id).ok_or("未知的供應商")?;
    run_login(provider, data_dir)
}

/// 抓取指定供應商的用量。
fn fetch_provider(provider: Provider, data_dir: &Path) -> FetchOutcome {
    match provider {
        Provider::Codex => fetch_codex(data_dir),
        Provider::Claude => fetch_claude(data_dir),
        Provider::Gemini => fetch_gemini(data_dir),
        Provider::OpenRouter => fetch_openrouter(data_dir),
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

/// Gemini（Antigravity）：取得權杖後呼叫配額摘要；401／403 時強制刷新一次再試。
/// 憑證缺少專案識別碼時先盡力開通（登入時開通失敗的補救路徑）。
fn fetch_gemini(data_dir: &Path) -> FetchOutcome {
    let mut credential = match gemini_token(data_dir) {
        TokenState::NotConnected => return FetchOutcome::SignedOut,
        TokenState::Ready(credential) => credential,
        TokenState::Dead => {
            delete_credential(data_dir, "ai-gemini");
            return FetchOutcome::SignedOut;
        }
        TokenState::Unavailable => return FetchOutcome::Err("暫時無法連線".to_string()),
    };
    if credential.project_id.is_empty() {
        let account = antigravity_onboard(&credential.access_token);
        if !account.project_id.is_empty() {
            credential.project_id = account.project_id;
            credential.tier_id = account.tier_id;
            credential.plan_name = account.plan_name;
            let _ = save_credential(data_dir, "ai-gemini", &credential);
        }
    }
    match request_gemini_usage(&credential.access_token, &credential.project_id) {
        UsageHttp::Ok(body) => match parse_antigravity_usage(&body) {
            Some(snapshot) => FetchOutcome::Ok(snapshot.with_plan(&credential.plan_name)),
            None => FetchOutcome::Err("用量回應無法解析".to_string()),
        },
        UsageHttp::Unauthorized => {
            credential.expires_at = 0;
            match refresh_gemini(&credential) {
                Ok(fresh) => {
                    let _ = save_credential(data_dir, "ai-gemini", &fresh);
                    match request_gemini_usage(&fresh.access_token, &fresh.project_id) {
                        UsageHttp::Ok(body) => match parse_antigravity_usage(&body) {
                            Some(snapshot) => {
                                FetchOutcome::Ok(snapshot.with_plan(&credential.plan_name))
                            }
                            None => FetchOutcome::Err("用量回應無法解析".to_string()),
                        },
                        UsageHttp::Unauthorized => {
                            delete_credential(data_dir, "ai-gemini");
                            FetchOutcome::SignedOut
                        }
                        UsageHttp::Failed(error) => FetchOutcome::Err(error),
                    }
                }
                Err(RefreshOutcome::Dead) => {
                    delete_credential(data_dir, "ai-gemini");
                    FetchOutcome::SignedOut
                }
                Err(RefreshOutcome::Unavailable) => FetchOutcome::Err("暫時無法連線".to_string()),
            }
        }
        UsageHttp::Failed(error) => FetchOutcome::Err(error),
    }
}

/// OpenRouter：讀取帳戶點數。金鑰不會過期：403（例如管理員範圍的金鑰讀不到
/// 點數）時退回目前金鑰的預算端點；金鑰本身失效時刪除憑證。
fn fetch_openrouter(data_dir: &Path) -> FetchOutcome {
    let credential = match openrouter_credential(data_dir) {
        TokenState::NotConnected => return FetchOutcome::SignedOut,
        TokenState::Ready(credential) => credential,
        TokenState::Dead | TokenState::Unavailable => {
            return FetchOutcome::Err("暫時無法連線".to_string());
        }
    };
    match request_openrouter_credits(&credential.api_key) {
        UsageHttp::Ok(body) => match parse_openrouter_credits(&body) {
            Some(snapshot) => FetchOutcome::Ok(snapshot),
            None => FetchOutcome::Err("用量回應無法解析".to_string()),
        },
        UsageHttp::Unauthorized | UsageHttp::Failed(_) => {
            match request_openrouter_key(&credential.api_key) {
                UsageHttp::Ok(body) => match parse_openrouter_key(&body) {
                    Some(snapshot) => FetchOutcome::Ok(snapshot),
                    None => FetchOutcome::Err("用量回應無法解析".to_string()),
                },
                UsageHttp::Unauthorized => {
                    delete_credential(data_dir, "ai-openrouter");
                    FetchOutcome::SignedOut
                }
                UsageHttp::Failed(error) => FetchOutcome::Err(error),
            }
        }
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
        // 登出不看這個版本能不能登入：其他版本留下的憑證也要能刪除
        "ai/logout" => crate::accounts::Account::from_service(arg).and_then(|a| match a {
            crate::accounts::Account::Ai(id) => Some(Job::Logout(id)),
            _ => None,
        }),
        "ai/fetch" => {
            let enabled: Vec<&'static str> = provider_ids()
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

/// 把 `ai-usage.json` 的內容轉成回寫給小工具的線路格式（只含狀態、名稱、百分比與時間）。
///
/// 格式：`v2|<宿主狀態>|<更新時間>|<供應商>;<狀態>;<方案>;<額度>;<額度>…|<供應商>…`，
/// 每項額度是 `<群組>,<時段>,<已用百分比>,<重置時間>`；沒有上限的餘額是
/// `,balance,,,<數量>,<usd 或 points>`：
/// - 更新時間與重置時間是 Unix 秒；更新時間是最近一次**成功**取得用量的時間。
/// - 時段是秒數、`credits`（帳戶點數）、`rolling`（滾動時段）或空字串（官方沒有說明）。
/// - 狀態僅可能是 `ok` / `signed_out` / `error` / `unknown`；缺少的欄位留空。
/// - 方案與群組名稱已去除控制字元與所有分隔符號並限制長度（見 [`clean_label`]）。
///
/// 快取檔沒有額度清單（舊版寫入）時，由舊的 5 小時／每週兩欄換算，升級後不必等下一次同步。
#[must_use]
pub fn build_live_state(usage_json: &str, host_status: &str) -> String {
    let parsed: Option<Value> = serde_json::from_str(usage_json).ok();
    let obj = parsed.as_ref().and_then(Value::as_object);
    let mut out = format!(
        "v2|{host_status}|{}",
        number_field(obj, "updated_at", u64::MAX)
    );
    for provider in provider_ids() {
        let text = |suffix: &str| {
            obj.and_then(|o| o.get(&format!("{provider}_{suffix}")))
                .and_then(Value::as_str)
        };
        // 後來才加入的服務在舊快取中沒有紀錄：不提，卡片就不會列出使用者沒有連結的服務
        if text("status").is_none() && ai::find(provider).is_some() {
            continue;
        }
        let status = text("status")
            .filter(|s| matches!(*s, "ok" | "signed_out" | "error"))
            .unwrap_or("unknown");
        let plan = clean_label(text("plan").unwrap_or_default(), MAX_PLAN_CHARS);
        let _ = write!(out, "|{provider};{status};{plan}");
        // 未登入：不帶任何殘留的數值
        if status == "signed_out" {
            continue;
        }
        for quota in obj.map_or_else(Vec::new, |o| cached_quotas(o, provider)) {
            if let Window::Balance {
                hundredths,
                dollars,
            } = quota.window
            {
                let unit = if dollars { "usd" } else { "points" };
                let (whole, cents) = (hundredths / 100, hundredths % 100);
                let _ = write!(out, ";,balance,,,{whole}.{cents:02},{unit}");
                continue;
            }
            let reset = quota.reset.map_or_else(String::new, |at| at.to_string());
            let _ = write!(
                out,
                ";{},{},{},{reset}",
                clean_label(&quota.group, MAX_GROUP_CHARS),
                quota.window.token(),
                quota.used,
            );
        }
    }
    out
}

/// 快取檔中一個供應商的額度；沒有清單時由舊版的固定兩欄換算。
fn cached_quotas(cache: &serde_json::Map<String, Value>, provider: &str) -> Vec<Quota> {
    let used_of = |value: Option<&Value>| {
        value
            .and_then(Value::as_u64)
            .filter(|used| *used <= 100)
            .and_then(|used| u8::try_from(used).ok())
    };
    if let Some(list) = cache
        .get(&format!("{provider}_quotas"))
        .and_then(Value::as_array)
    {
        let text = |entry: &Value, key: &str| {
            entry
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        return list
            .iter()
            .filter_map(|entry| {
                if text(entry, "window") == "balance" {
                    let window = Window::Balance {
                        hundredths: entry.get("hundredths").and_then(Value::as_u64)?,
                        dollars: entry.get("dollars").and_then(Value::as_bool)?,
                    };
                    return Some(Quota::plain(window, 0, None));
                }
                Some(Quota {
                    group: text(entry, "group"),
                    window: Window::from_token(&text(entry, "window")),
                    used: used_of(entry.get("used"))?,
                    reset: entry.get("resets_at").and_then(Value::as_u64),
                })
            })
            .take(MAX_QUOTAS)
            .collect();
    }
    let first = if provider == "openrouter" {
        Window::Credits
    } else {
        Window::Seconds(FIVE_HOURS)
    };
    [("session", first), ("weekly", Window::Seconds(ONE_WEEK))]
        .into_iter()
        .filter_map(|(key, window)| {
            Some(Quota::plain(
                window,
                used_of(cache.get(&format!("{provider}_{key}")))?,
                cache
                    .get(&format!("{provider}_{key}_resets_at"))
                    .and_then(Value::as_u64),
            ))
        })
        .collect()
}

/// 最近一次同步的結果（`ai_live_state` 線路格式）；從未同步過時為 `None`。
///
/// 只讀本機快取檔，不連網、不讀憑證：給管理中心的預覽在桌面上沒有這個小工具時使用。
#[must_use]
pub fn last_live_state(data_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(data_dir.join(CACHE_FILE)).ok()?;
    Some(build_live_state(&raw, "ok"))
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
pub(crate) fn logout(target: &str, data_dir: &Path) -> Result<(), String> {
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
    if matches!(target, "all" | "gemini") {
        // Google 的撤銷端點屬選用：只刪除本機憑證。
        delete_credential(data_dir, "ai-gemini");
    }
    if matches!(target, "all" | "openrouter") {
        // OpenRouter 的金鑰在網站上管理：只刪除本機憑證。
        delete_credential(data_dir, "ai-openrouter");
    }
    let others: Vec<_> = ai::matching(target).collect();
    for connector in &others {
        ai::sign_out(*connector, data_dir);
    }
    if !others.is_empty() || matches!(target, "codex" | "claude" | "gemini" | "openrouter") {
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
///
/// 更新失敗時只改狀態與錯誤說明：上一次的數值與更新時間都保留，重新啟動後仍能顯示為上次結果。
fn update_cache(data_dir: &Path, provider: &str, outcome: &FetchOutcome) {
    if matches!(outcome, FetchOutcome::Later) {
        return;
    }
    let path = data_dir.join(CACHE_FILE);
    let mut cache: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    let Some(obj) = cache.as_object_mut() else {
        return;
    };
    let key = |suffix: &str| format!("{provider}_{suffix}");
    obj.remove(&key("error"));
    if !matches!(outcome, FetchOutcome::Err(_)) {
        for suffix in [
            "plan",
            "quotas",
            "session",
            "weekly",
            "session_resets_at",
            "weekly_resets_at",
        ] {
            obj.remove(&key(suffix));
        }
    }
    match outcome {
        FetchOutcome::SignedOut => {
            obj.insert(key("status"), Value::from("signed_out"));
        }
        FetchOutcome::Ok(snapshot) => {
            obj.insert(key("status"), Value::from("ok"));
            if let Some(plan) = &snapshot.plan {
                obj.insert(key("plan"), Value::from(plan.as_str()));
            }
            let quotas: Vec<Value> = snapshot
                .quotas
                .iter()
                .map(|quota| {
                    // 餘額沒有 `used`：舊版讀取端會略過這一項，不會當成百分比
                    if let Window::Balance {
                        hundredths,
                        dollars,
                    } = quota.window
                    {
                        return serde_json::json!({
                            "window": quota.window.token(),
                            "hundredths": hundredths,
                            "dollars": dollars,
                        });
                    }
                    serde_json::json!({
                        "group": quota.group,
                        "window": quota.window.token(),
                        "used": quota.used,
                        "resets_at": quota.reset,
                    })
                })
                .collect();
            obj.insert(key("quotas"), Value::from(quotas));
            // 舊版 DeskKit 只讀這兩欄：降版後仍看得到用量
            let find =
                |wanted: fn(Window) -> bool| snapshot.quotas.iter().find(|q| wanted(q.window));
            for (name, quota) in [
                (
                    "session",
                    find(|w| matches!(w, Window::Credits | Window::Seconds(FIVE_HOURS | ONE_DAY))),
                ),
                ("weekly", find(|w| w == Window::Seconds(ONE_WEEK))),
            ] {
                let Some(quota) = quota else { continue };
                obj.insert(key(name), Value::from(quota.used));
                if let Some(reset) = quota.reset {
                    obj.insert(key(&format!("{name}_resets_at")), Value::from(reset));
                }
            }
            obj.insert(
                "updated_at".to_string(),
                Value::from(u64::try_from(now_unix().max(0)).unwrap_or(0)),
            );
        }
        FetchOutcome::Later => {}
        FetchOutcome::Err(error) => {
            obj.insert(key("status"), Value::from("error"));
            obj.insert(key("error"), Value::from(error.as_str()));
        }
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, serde_json::to_vec_pretty(&cache).unwrap_or_default());
}

/// 登入成功後：同步抓取全部供應商並更新快取。
fn record_fetch(data_dir: &Path) {
    for provider in provider_ids() {
        update_cache(data_dir, provider, &fetch_by_id(provider, data_dir));
    }
}

/// 執行一個工作；回傳宿主狀態（`ok` / `failed`）。
fn run_job(job: &Job, data_dir: &Path) -> &'static str {
    match job {
        Job::Login(provider) => match login_by_id(provider, data_dir) {
            Ok(()) => {
                record_fetch(data_dir);
                "ok"
            }
            Err(error) if error == LOGIN_CANCELLED => "ok",
            Err(error) => {
                tracing::warn!(provider, %error, "登入未完成");
                "failed"
            }
        },
        Job::Logout(target) => {
            if logout(target, data_dir).is_ok() {
                // 立即把受影響供應商在快取中標記為已登出：
                // 否則卡片會持續把上一次用量當成新鮮資料顯示到下一次抓取為止。
                for name in provider_ids() {
                    if *target != "all" && name != *target {
                        continue;
                    }
                    update_cache(data_dir, name, &FetchOutcome::SignedOut);
                }
                "ok"
            } else {
                "failed"
            }
        }
        Job::Fetch(providers) => {
            let mut failed = false;
            for provider in providers {
                let outcome = fetch_by_id(provider, data_dir);
                if matches!(outcome, FetchOutcome::Err(_)) {
                    failed = true;
                }
                update_cache(data_dir, provider, &outcome);
            }
            if failed { "failed" } else { "ok" }
        }
    }
}

/// 這個動作登入的服務需要先顯示的說明（服務鍵）；其他動作與不需要說明的服務為 `None`。
pub(crate) fn notice_required(action_path: &str) -> Option<&'static str> {
    let (name, arg) = action_path.trim().split_once('?')?;
    (name == "ai/login")
        .then(|| known_provider(arg.trim()))?
        .filter(|p| deskkit_common::account_services::notice_for(p).is_some())
}

/// [`handle`] 的結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Handled {
    /// 不屬於本模組
    NotMine,
    /// 屬於本模組但沒有執行
    Skipped,
    /// 已開始執行
    Started,
}

/// 處理屬於本模組的宿主動作。
///
/// 登入只從這裡開始：需要先說明的服務，除非使用者剛剛看過說明並選擇繼續
/// （`notice_accepted`，只有宿主的帳號介面能給），否則不會開瀏覽器。
pub(crate) fn handle(
    action_path: &str,
    ctx: &ActionContext<'_>,
    tx: &Sender<LiveUpdate>,
    notice_accepted: bool,
) -> Handled {
    let job = match parse_job(action_path, ctx) {
        Parsed::NotMine => return Handled::NotMine,
        Parsed::Rejected => {
            tracing::debug!(path = %action_path.trim(), "帳號動作未執行（來源、參數或設定不符）");
            return Handled::Skipped;
        }
        Parsed::Run(job) => job,
    };
    if !notice_accepted && notice_required(action_path).is_some() {
        tracing::info!("這個服務要先讓使用者看過說明，沒有開始登入");
        return Handled::Skipped;
    }
    // 先取得忙碌權、再蓋 60 秒節流戳記：否則工作因前一個工作仍在執行而被擱置時，
    // 節流視窗已被浪費，下一次真正能執行的抓取還得再等 60 秒
    let Some(guard) = BusyGuard::acquire() else {
        return Handled::Skipped;
    };
    if matches!(job, Job::Fetch(_)) && !fetch_allowed_now() {
        return Handled::Skipped;
    }
    if matches!(job, Job::Login(_)) {
        LOGIN_CANCEL.store(false, Ordering::SeqCst);
    }
    let widget_id = ctx.instance_key.to_string();
    let data_dir = ctx.data_dir.to_path_buf();
    let tx = tx.clone();
    spawn_job("ai-login", move || {
        let _guard = guard;
        // 只有真的開始向官方網站取得時才回報「同步中」；被忙碌或節流擋下的要求不會走到這裡
        if matches!(job, Job::Fetch(_)) {
            publish(&tx, &widget_id, &data_dir, "syncing");
        }
        let host_status = run_job(&job, &data_dir);
        publish(&tx, &widget_id, &data_dir, host_status);
    });
    Handled::Started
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
        /// 授權伺服器的識別（RFC 9207 的 `iss`；多數服務沒有附上）。
        issuer: Option<String>,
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
    let Some((call_path, query)) = target.split_once('?') else {
        tracing::debug!(req_target = %target, "回呼路徑沒有查詢字串，忽略");
        return CallbackOutcome::Ignore;
    };
    if call_path != expected_path {
        tracing::debug!(req_path = %call_path, expected = %expected_path, "回呼路徑不符，忽略");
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
        // 診斷逾時問題的關鍵：記錄回呼是否帶了 state／code／error（只記有無，不記值）。
        tracing::debug!(
            has_state = lookup("state").is_some(),
            has_code = lookup("code").is_some(),
            has_error = lookup("error").is_some(),
            "回呼 state 不符，忽略"
        );
        return CallbackOutcome::Ignore;
    }
    if lookup("error").is_some() {
        return CallbackOutcome::Denied;
    }
    match lookup("code") {
        Some(code) if !code.is_empty() && code.len() <= MAX_CODE_LEN => CallbackOutcome::Code {
            code,
            client_id: lookup("client_id").filter(|id| !id.is_empty()),
            issuer: lookup("iss").filter(|iss| !iss.is_empty()),
        },
        other => {
            tracing::debug!(
                code_len = other.map_or(0, |code| code.len()),
                "回呼缺少可用授權碼，忽略"
            );
            CallbackOutcome::Ignore
        }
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
    cancel: &AtomicBool,
) -> Result<CallbackOutcome, String> {
    for listener in listeners {
        listener
            .set_nonblocking(true)
            .map_err(|_| "無法啟動本機回呼監聽".to_string())?;
    }
    while Instant::now() < deadline {
        if cancel.load(Ordering::SeqCst) {
            return Err(LOGIN_CANCELLED.to_string());
        }
        let mut idle = true;
        for listener in listeners {
            match listener.accept() {
                Ok((stream, peer)) => {
                    idle = false;
                    if !peer.ip().is_loopback() {
                        tracing::debug!(%peer, "回呼連線來自非 loopback 位址，忽略");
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
    let nonce = random_base64url(16)?;
    let redirect_uri = provider.redirect_uri(port);
    let existing = match provider {
        // 登錄沒有完成的舊憑證（仍是共用的識別碼）不能拿來重新授權：當作第一次登入
        Provider::Codex => load_credential::<CodexCredential>(data_dir, "ai-codex")
            .filter(|cred| cred.client_id != CODEX_DYNAMIC_CLIENT_ID),
        Provider::Claude | Provider::Gemini | Provider::OpenRouter => None,
    };
    let url = match provider {
        Provider::Codex => {
            let host_id = ensure_host_id(data_dir)?;
            build_codex_auth_url(
                &state,
                &challenge,
                &redirect_uri,
                &host_id,
                &nonce,
                existing.as_ref(),
            )
        }
        Provider::Claude => build_claude_auth_url(&state, &challenge, &redirect_uri),
        Provider::Gemini => build_gemini_auth_url(&state, &challenge, &redirect_uri),
        Provider::OpenRouter => build_openrouter_auth_url(&state, &challenge, &redirect_uri),
    };
    deskkit_common::net_guard::parse_outbound_url(&url)
        .map_err(|_| "授權網址未通過安全檢查".to_string())?;
    calendar_sys::open_in_browser(&url)?;
    let deadline = Instant::now() + CALLBACK_TIMEOUT;
    let callback = wait_for_callback(
        &listeners,
        provider.callback_path(),
        &state,
        deadline,
        &LOGIN_CANCEL,
    )?;
    match callback {
        CallbackOutcome::Code {
            code, client_id, ..
        } => match provider {
            Provider::Codex => {
                // 重新登入時回呼發來的用戶端識別碼必須與暫存一致；不一致視為新註冊，拒絕。
                let client_id = match (client_id, existing.as_ref()) {
                    (Some(issued), Some(cred)) if issued != cred.client_id => {
                        return Err("回呼的用戶端識別碼與上次登入不一致，請登出後再試".to_string());
                    }
                    (Some(issued), _) => issued,
                    (None, Some(cred)) => cred.client_id.clone(),
                    // 第一次登入一定要發回正式的識別碼，否則登錄沒有完成
                    (None, None) => return Err("登入沒有完成，請重新登入".to_string()),
                };
                let credential = exchange_codex_code(
                    &code,
                    &verifier,
                    &redirect_uri,
                    &client_id,
                    &nonce,
                    existing.as_ref(),
                )?;
                save_credential(data_dir, "ai-codex", &credential)
            }
            Provider::Claude => {
                let credential = exchange_claude_code(&code, &verifier, &redirect_uri)?;
                save_credential(data_dir, "ai-claude", &credential)
            }
            Provider::Gemini => {
                let credential = exchange_gemini_code(&code, &verifier, &redirect_uri)?;
                save_credential(data_dir, "ai-gemini", &credential)
            }
            Provider::OpenRouter => {
                let credential = exchange_openrouter_code(&code, &verifier)?;
                save_credential(data_dir, "ai-openrouter", &credential)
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
    nonce: &str,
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
        ("nonce", nonce.to_string()),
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

/// 組出 Gemini（Antigravity）授權網址。`access_type=offline` 取得刷新權杖、
/// `prompt=consent` 強制顯示同意畫面（確保一定回傳刷新權杖）。
fn build_gemini_auth_url(state: &str, challenge: &str, redirect_uri: &str) -> String {
    let mut url = String::from(GEMINI_AUTHORIZE_URL);
    let _ = write!(
        url,
        "?client_id={GEMINI_CLIENT_ID}&response_type=code&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256&access_type=offline&prompt=consent",
        http::percent_encode(redirect_uri),
        http::percent_encode(GEMINI_SCOPES),
        http::percent_encode(state),
        http::percent_encode(challenge),
    );
    url
}

/// 組出 `OpenRouter` 授權網址。`OpenRouter` 的回呼參數名是 `callback_url`
/// （不是 `redirect_uri`），並可附 `key_label` 標記金鑰來源。
fn build_openrouter_auth_url(state: &str, challenge: &str, redirect_uri: &str) -> String {
    let mut url = String::from(OPENROUTER_AUTHORIZE_URL);
    let _ = write!(
        url,
        "?callback_url={}&code_challenge={}&code_challenge_method=S256&state={}&key_label=DeskKit",
        http::percent_encode(redirect_uri),
        http::percent_encode(challenge),
        http::percent_encode(state),
    );
    url
}

// ── 帳號狀態（`crate::accounts` 使用；唯讀，不含憑證內容）─────────────────────────────

/// 是否有登入、登出或抓取正在進行（新的工作不會被受理）。
pub(crate) fn busy() -> bool {
    JOB_BUSY.load(Ordering::SeqCst)
}

/// 本機是否存有指定供應商的憑證（只看有沒有）。
pub(crate) fn has_credential(provider: &str, data_dir: &Path) -> bool {
    known_provider(provider)
        .is_some_and(|p| secret_store::load(data_dir, &format!("ai-{p}")).is_some())
}

/// 用量快取裡指定供應商最近一次抓取的狀態（`<供應商>_status`）。
pub(crate) fn cached_status(provider: &str, data_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(data_dir.join(CACHE_FILE)).ok()?;
    let cache: Value = serde_json::from_str(&text).ok()?;
    cache
        .get(format!("{provider}_status"))?
        .as_str()
        .map(str::to_string)
}

/// 還要幾秒才能再抓一次用量（0＝現在就可以）。
pub(crate) fn fetch_wait_secs() -> u64 {
    let last = LAST_FETCH.lock().ok().and_then(|last| *last);
    last.and_then(|at| MIN_FETCH_GAP.checked_sub(at.elapsed()))
        .map_or(0, |left| left.as_secs() + 1)
}

/// 把目前的用量快取重新送給一個實例（不連網）。
pub(crate) fn republish(tx: &Sender<LiveUpdate>, instance_key: &str, data_dir: &Path) {
    publish(tx, instance_key, data_dir, "ok");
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

    /// 每個服務都不顯示。
    fn all_hidden() -> BTreeMap<String, String> {
        provider_ids()
            .map(|id| (format!("show_{id}"), "false".to_string()))
            .collect()
    }

    /// 除了 `hidden` 以外的全部服務，依對照表的順序。
    fn all_except(hidden: &[&str]) -> Vec<&'static str> {
        provider_ids().filter(|id| !hidden.contains(id)).collect()
    }

    /// 其他服務的餘額與滾動時段：寫進快取再送出，數值不變；沒有紀錄的服務不提。
    #[test]
    fn balances_and_rolling_windows_survive_the_cache() {
        let dir =
            std::env::temp_dir().join(format!("deskkit-ai-login-balance-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let balance = |hundredths, dollars| Window::Balance {
            hundredths,
            dollars,
        };
        let quotas = vec![
            Quota::plain(Window::Rolling, 42, Some(9)),
            Quota::plain(balance(1_425, true), 0, None),
            Quota::plain(balance(125_000, false), 0, None),
        ];
        let snapshot = UsageSnapshot::new(None, quotas).expect("snapshot");
        update_cache(&dir, "kilo", &FetchOutcome::Ok(snapshot));
        let read = || std::fs::read_to_string(dir.join(CACHE_FILE)).unwrap();
        let wire = build_live_state(&read(), "ok");
        assert!(
            wire.ends_with(
                "|kilo;ok;;,rolling,42,9;,balance,,,14.25,usd;,balance,,,1250.00,points"
            ),
            "{wire}"
        );
        assert!(!wire.contains("kimi"));
        // 限流等待中：快取完全不動
        let before = read();
        update_cache(&dir, "kilo", &FetchOutcome::Later);
        assert_eq!(read(), before);
        update_cache(&dir, "kilo", &FetchOutcome::SignedOut);
        assert!(build_live_state(&read(), "ok").ends_with("|kilo;signed_out;"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 小工具送出的動作：是否由本模組處理。
    fn handle(path: &str, ctx: &ActionContext<'_>, tx: &Sender<LiveUpdate>) -> bool {
        super::handle(path, ctx, tx, false) != Handled::NotMine
    }

    #[test]
    fn waiting_for_the_browser_can_be_cancelled() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let result = wait_for_callback(
            &[listener],
            "/callback",
            "state",
            Instant::now() + Duration::from_secs(20),
            &AtomicBool::new(true),
        );
        assert_eq!(result.err().as_deref(), Some(LOGIN_CANCELLED));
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
        let hidden_codex_claude = config(&[("show_codex", "false"), ("show_claude", "false")]);
        let none = all_hidden();
        let c = ctx(WIDGET_ID, &on);
        assert_eq!(parse_job("ai/sync", &c), Parsed::NotMine);
        assert_eq!(parse_job("stocks/sync", &c), Parsed::NotMine);
        assert_eq!(
            parse_job("ai/login?claude", &c),
            Parsed::Run(Job::Login("claude"))
        );
        // 登入不受顯示開關影響：gemini 也是已知的供應商
        assert_eq!(
            parse_job("ai/login?gemini", &c),
            Parsed::Run(Job::Login("gemini"))
        );
        assert_eq!(parse_job("ai/login?--logout", &c), Parsed::Rejected);
        assert_eq!(
            parse_job(" ai/logout?all ", &c),
            Parsed::Run(Job::Logout("all"))
        );
        // 只隱藏 codex：其餘服務仍會抓取
        assert_eq!(
            parse_job("ai/fetch", &c),
            Parsed::Run(Job::Fetch(all_except(&["codex"])))
        );
        // 預設同步全部支援的供應商（登入是唯一的資料來源，沒有需要另外開啟的開關）
        assert_eq!(
            parse_job("ai/fetch", &ctx(WIDGET_ID, &defaults)),
            Parsed::Run(Job::Fetch(all_except(&[])))
        );
        // 只隱藏 codex／claude：仍抓取其他服務
        assert_eq!(
            parse_job("ai/fetch", &ctx(WIDGET_ID, &hidden_codex_claude)),
            Parsed::Run(Job::Fetch(all_except(&["codex", "claude"])))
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

    /// 舊版快取（固定兩欄、沒有額度清單）升級後直接可用；不認得的欄位與狀態不外流。
    #[test]
    fn live_state_reads_the_old_cache_layout() {
        let raw = r#"{
            "updated_at": 1767000000,
            "codex_status": "ok", "codex_session": 17, "codex_weekly": 63,
            "codex_session_resets_at": 1767322800,
            "claude_status": "signed_out", "claude_session": 42,
            "gemini_status": "error", "gemini_session": 420,
            "openrouter_status": "ok", "openrouter_session": 26,
            "claude_error": "<script>", "cursor_session": 5
        }"#;
        assert_eq!(
            build_live_state(raw, "ok"),
            "v2|ok|1767000000|gemini;error;|claude;signed_out;\
             |codex;ok;;,18000,17,1767322800;,604800,63,|openrouter;ok;;,credits,26,"
        );
        assert_eq!(
            build_live_state("", "failed"),
            "v2|failed||gemini;unknown;|claude;unknown;|codex;unknown;|openrouter;unknown;"
        );
        assert_eq!(
            build_live_state(r#"{"claude_status": "weird|,\n"}"#, "failed"),
            "v2|failed||gemini;unknown;|claude;unknown;|codex;unknown;|openrouter;unknown;"
        );
    }

    /// 名稱來自網路：分隔符號、控制字元、不可見字元與卡面標記都不得進入線路格式，長度有上限。
    #[test]
    fn hostile_labels_cannot_break_the_wire_format() {
        let evil = "A|b;c,d=e\"[today]\n\r\t\u{0}\u{202e}\u{200b}x";
        assert_eq!(clean_label(evil, 40), "A b c d e today x");
        assert_eq!(clean_label(&"長".repeat(5_000), 24).chars().count(), 24);
        assert_eq!(clean_label("|;,\n", 24), "");
        assert_eq!(clean_label("abc def", 4), "abc");
        let raw = serde_json::json!({
            "gemini_status": "ok",
            "gemini_plan": "Pro|codex;ok;;,18000,1,\nshow_codex = false",
            "gemini_quotas": [
                {"group": evil, "window": "18000|x", "used": 5, "resets_at": 9},
                {"group": "G", "window": "604800", "used": 101},
                {"group": "G", "window": "604800", "used": 7, "resets_at": "x"}
            ]
        })
        .to_string();
        let wire = build_live_state(&raw, "ok");
        assert!(!wire.contains(['\n', '=', '[', '"']), "{wire}");
        assert_eq!(wire.matches('|').count(), 6, "{wire}");
        assert!(
            wire.contains(
                "|gemini;ok;Pro codex ok 18000 1 show_codex;A b c d e today x,,5,9;G,604800,7,|"
            ),
            "{wire}"
        );
        // 額度數量有上限
        let many: Vec<Value> = (0..50)
            .map(|i| serde_json::json!({"group": format!("G{i}"), "window": "", "used": 1}))
            .collect();
        let raw = serde_json::json!({"codex_status": "ok", "codex_quotas": many}).to_string();
        assert_eq!(
            build_live_state(&raw, "ok").matches(",1,").count(),
            MAX_QUOTAS
        );
    }

    /// 成功的結果寫入清單與舊版欄位；之後失敗只改狀態，登出則清除所有數值。
    #[test]
    fn cache_keeps_the_last_result_until_sign_out() {
        let dir =
            std::env::temp_dir().join(format!("deskkit-ai-login-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CACHE_FILE);
        std::fs::write(
            &path,
            r#"{"updated_at": 5, "claude_status": "ok", "claude_session": 3, "note": "keep"}"#,
        )
        .unwrap();
        let read = || std::fs::read_to_string(&path).unwrap();
        // 升級後第一次更新就失敗：舊版欄位的數值與更新時間都還在
        update_cache(&dir, "claude", &FetchOutcome::Err("離線".to_string()));
        let wire = build_live_state(&read(), "failed");
        assert!(wire.starts_with("v2|failed|5|"), "{wire}");
        assert!(wire.contains("|claude;error;;,18000,3,|"), "{wire}");

        let snapshot = UsageSnapshot {
            plan: Some("ChatGPT Free".to_string()),
            quotas: vec![Quota::plain(Window::Seconds(2_592_000), 40, Some(77))],
        };
        update_cache(&dir, "codex", &FetchOutcome::Ok(snapshot));
        update_cache(&dir, "codex", &FetchOutcome::Err("離線".to_string()));
        let wire = build_live_state(&read(), "failed");
        assert!(
            wire.contains("|codex;error;ChatGPT Free;,2592000,40,77|"),
            "{wire}"
        );

        let weekly = UsageSnapshot {
            plan: None,
            quotas: vec![
                Quota::plain(Window::Seconds(FIVE_HOURS), 1, None),
                Quota::plain(Window::Seconds(ONE_WEEK), 2, Some(9)),
            ],
        };
        update_cache(&dir, "claude", &FetchOutcome::Ok(weekly));
        let cache: Value = serde_json::from_str(&read()).unwrap();
        assert_eq!(cache["claude_session"], 1);
        assert_eq!(cache["claude_weekly"], 2);
        assert_eq!(cache["claude_weekly_resets_at"], 9);
        assert_eq!(cache["note"], "keep");
        assert!(cache["updated_at"].as_u64().unwrap() > 5);

        update_cache(&dir, "codex", &FetchOutcome::SignedOut);
        assert!(!read().contains("codex_quotas") && !read().contains("codex_plan"));
        assert!(build_live_state(&read(), "ok").contains("|codex;signed_out;|"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_state_comes_from_the_local_cache_only() {
        let dir =
            std::env::temp_dir().join(format!("deskkit-ai-login-last-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        assert_eq!(last_live_state(&dir), None);
        std::fs::write(
            dir.join(CACHE_FILE),
            r#"{"updated_at": 5, "codex_status": "ok", "codex_session": 17}"#,
        )
        .expect("cache");
        assert_eq!(
            last_live_state(&dir).as_deref(),
            Some(
                "v2|ok|5|gemini;unknown;|claude;unknown;|codex;ok;;,18000,17,|openrouter;unknown;"
            )
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn handle_ignores_foreign_paths_and_runs_jobs() {
        let dir =
            std::env::temp_dir().join(format!("deskkit-ai-login-handle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = config(&[]);
        let hidden = all_hidden();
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
        let started = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(started.value.starts_with("v2|syncing|"));
        let update = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(update.widget_id, WIDGET_ID);
        assert_eq!(update.key, LIVE_KEY);
        assert!(update.value.starts_with("v2|ok|"));
        assert!(update.value.contains("|codex;signed_out;"));
        assert!(update.value.contains("|claude;signed_out;"));
        assert!(update.value.contains("|gemini;signed_out;"));
        assert!(update.value.contains("|openrouter;signed_out;"));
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
                issuer: None,
            }
        );
        let with_client = "GET /auth/callback?code=abc&client_id=oaiapp_1&state=xyz HTTP/1.1";
        assert_eq!(
            parse_callback(with_client, "/auth/callback", "xyz"),
            CallbackOutcome::Code {
                code: "abc".to_string(),
                client_id: Some("oaiapp_1".to_string()),
                issuer: None,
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
                issuer: None,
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

    fn quota(seconds: u64, used: u8, reset: Option<u64>) -> Quota {
        Quota::plain(Window::Seconds(seconds), used, reset)
    }

    /// 官方格式：`rate_limit` 是物件，內含 `primary_window` 與 `secondary_window`。
    #[test]
    fn parse_wham_usage_reads_the_official_object_layout() {
        let plus = r#"{"plan_type": "plus", "rate_limit": {"allowed": true, "limit_reached": false,
            "primary_window": {"used_percent": 17, "limit_window_seconds": 18000,
                "reset_after_seconds": 60, "reset_at": 1767322800},
            "secondary_window": {"used_percent": 63, "limit_window_seconds": 604800,
                "reset_after_seconds": 60, "reset_at": 1767927600}}}"#;
        assert_eq!(
            parse_wham_usage(plus),
            Some(UsageSnapshot {
                plan: Some("ChatGPT Plus".to_string()),
                quotas: vec![
                    quota(18_000, 17, Some(1_767_322_800)),
                    quota(604_800, 63, Some(1_767_927_600)),
                ],
            })
        );
        // 免費帳號只有一個月的時段
        let free = r#"{"plan_type": "free", "rate_limit": {"primary_window":
            {"used_percent": 0, "limit_window_seconds": 2592000, "reset_at": 1769500000},
            "secondary_window": null}}"#;
        assert_eq!(
            parse_wham_usage(free),
            Some(UsageSnapshot {
                plan: Some("ChatGPT Free".to_string()),
                quotas: vec![quota(2_592_000, 0, Some(1_769_500_000))],
            })
        );
        // 不認得的方案代號不猜；沒有長度的時段仍保留
        let odd = r#"{"plan_type": "hc_consumption", "rate_limit": {"primary_window":
            {"used_percent": 140}}}"#;
        assert_eq!(
            parse_wham_usage(odd),
            Some(UsageSnapshot {
                plan: None,
                quotas: vec![Quota::plain(Window::Unknown, 100, None)],
            })
        );
        for unusable in [
            "not json",
            r#"{"usage": 1}"#,
            r#"{"rate_limit": null}"#,
            r#"{"plan_type": "free", "rate_limit": {"primary_window": {"used_percent": "x"}}}"#,
        ] {
            assert_eq!(parse_wham_usage(unusable), None, "{unusable}");
        }
    }

    #[test]
    fn parse_wham_usage_still_reads_the_array_layout() {
        let both = r#"{"rate_limit": [
            {"limit_window_seconds": 18000, "primary_window": {"used_percent": 17.0, "expires_at": 1767322800}},
            {"limit_window_seconds": 999},
            {"limit_window_seconds": 604800, "primary_window": {"used_percent": 63.0}}
        ]}"#;
        assert_eq!(
            parse_wham_usage(both).unwrap().quotas,
            [
                quota(18_000, 17, Some(1_767_322_800)),
                quota(604_800, 63, None)
            ]
        );
    }

    #[test]
    fn parse_claude_usage_prefers_limits_and_falls_back() {
        let limits = r#"{"limits": [
            {"kind": "session", "percent": 17, "resets_at": "2026-07-06T10:59:59Z"},
            {"kind": "weekly_all", "percent": 63, "resets_at": "2026-07-13T10:59:59Z"},
            {"kind": "weekly_scoped", "percent": 99}
        ]}"#;
        let snapshot = parse_claude_usage(limits).unwrap();
        assert_eq!(snapshot.plan, None);
        // weekly_scoped 不列入，也不覆寫 weekly_all
        assert_eq!(
            snapshot.quotas,
            [
                quota(18_000, 17, parse_iso8601_unix("2026-07-06T10:59:59Z")),
                quota(604_800, 63, parse_iso8601_unix("2026-07-13T10:59:59Z")),
            ]
        );
        // 舊版結構：five_hour／seven_day
        let legacy = r#"{"five_hour": {"utilization": 17.0, "resets_at": "2026-07-06T10:59:59Z"}, "seven_day": {"utilization": 63.0}}"#;
        assert_eq!(
            parse_claude_usage(legacy).unwrap().quotas,
            [
                quota(18_000, 17, parse_iso8601_unix("2026-07-06T10:59:59Z")),
                quota(604_800, 63, None),
            ]
        );
        // 只有每週
        let weekly = r#"{"five_hour": null, "seven_day": {"utilization": 5}}"#;
        assert_eq!(
            parse_claude_usage(weekly).unwrap().quotas,
            [quota(604_800, 5, None)]
        );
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
        assert_eq!(Provider::from_arg("gemini"), Some(Provider::Gemini));
        assert_eq!(Provider::from_arg("openrouter"), Some(Provider::OpenRouter));
        assert_eq!(Provider::from_arg("cursor"), None);
        assert_eq!(Provider::Claude.callback_path(), "/callback");
        assert_eq!(Provider::Gemini.callback_path(), "/oauth2callback");
        assert_eq!(Provider::OpenRouter.callback_path(), "/callback");
        assert_eq!(
            Provider::Codex.redirect_uri(9),
            "http://127.0.0.1:9/auth/callback"
        );
        assert_eq!(
            Provider::Claude.redirect_uri(9),
            "http://localhost:9/callback"
        );
        assert_eq!(
            Provider::Gemini.redirect_uri(9),
            "http://127.0.0.1:9/oauth2callback"
        );
        assert_eq!(
            Provider::OpenRouter.redirect_uri(9),
            "http://127.0.0.1:9/callback"
        );
    }

    #[test]
    fn build_gemini_auth_url_matches_oauth_parameters() {
        let url =
            build_gemini_auth_url("state1", "challenge1", "http://127.0.0.1:9/oauth2callback");
        assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
        assert!(url.contains(&format!("client_id={GEMINI_CLIENT_ID}&")));
        assert!(url.contains("response_type=code"));
        assert!(url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A9%2Foauth2callback"));
        assert!(url.contains("scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fcloud-platform"));
        assert!(url.contains("state=state1"));
        assert!(url.contains("code_challenge=challenge1"));
        assert!(url.contains("code_challenge_method=S256"));
        // 刷新權杖需要離線存取與同意畫面
        assert!(url.contains("access_type=offline"));
        assert!(url.contains("prompt=consent"));
    }

    #[test]
    fn build_openrouter_auth_url_matches_oauth_parameters() {
        let url = build_openrouter_auth_url("state1", "challenge1", "http://127.0.0.1:9/callback");
        assert!(url.starts_with("https://openrouter.ai/auth?"));
        // OpenRouter 的回呼參數名是 callback_url，不是 redirect_uri
        assert!(url.contains("callback_url=http%3A%2F%2F127.0.0.1%3A9%2Fcallback"));
        assert!(!url.contains("redirect_uri="));
        assert!(url.contains("code_challenge=challenge1"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("state=state1"));
        assert!(url.contains("key_label=DeskKit"));
    }

    #[test]
    fn parse_antigravity_usage_keeps_every_group() {
        let body = r#"{"groups": [
            {"displayName": "Gemini Models", "buckets": [
                {"bucketId": "gemini-weekly", "displayName": "Weekly Limit", "window": "weekly",
                 "remainingFraction": 1, "resetTime": "2026-12-21T00:00:00Z"},
                {"bucketId": "gemini-5h", "displayName": "Five Hour Limit", "window": "5h",
                 "remainingFraction": 0.7, "resetTime": 1767322800000}]},
            {"displayName": "Claude and GPT models", "buckets": [
                {"bucketId": "3p-weekly", "window": "weekly", "remainingFraction": 0.4},
                {"bucketId": "3p-5h", "window": "5h", "remainingFraction": 0.1},
                {"bucketId": "3p-5h-dup", "window": "5h", "remainingFraction": 0.9}]}
        ]}"#;
        let named = |group: &str, seconds, used, reset| Quota {
            group: group.to_string(),
            ..quota(seconds, used, reset)
        };
        let snapshot = parse_antigravity_usage(body).unwrap();
        assert_eq!(
            snapshot.quotas,
            [
                named(
                    "Gemini",
                    604_800,
                    0,
                    parse_iso8601_unix("2026-12-21T00:00:00Z")
                ),
                named("Gemini", 18_000, 30, Some(1_767_322_800)),
                named("Claude/GPT", 604_800, 60, None),
                named("Claude/GPT", 18_000, 90, None),
            ]
        );
        // quotaSummary 包裝格式也接受；方案名稱另外補上
        let wrapped = format!(r#"{{"quotaSummary":{body}}}"#);
        assert_eq!(parse_antigravity_usage(&wrapped), Some(snapshot.clone()));
        assert_eq!(snapshot.clone().with_plan("").plan, None);
        assert_eq!(
            snapshot.with_plan("Google AI Pro").plan.as_deref(),
            Some("Google AI Pro")
        );
    }

    #[test]
    fn parse_antigravity_usage_labels_odd_buckets() {
        // 群組沒有名稱：由桶的名稱判斷；停用的每週桶跳過
        let body = r#"{"groups": [{"buckets": [
            {"bucketId": "claude-5h", "displayName": "Claude 5 hour", "remainingFraction": 0.7},
            {"bucketId": "gemini-weekly", "window": "weekly", "remainingFraction": 0.4},
            {"bucketId": "other-weekly", "window": "weekly", "remainingFraction": 1.0, "disabled": true}
        ]}, {"displayName": "Images|;\u202e and video", "buckets": [
            {"window": "monthly", "remainingFraction": 0.5},
            {"window": "yearly", "remainingFraction": 0.5},
            {"window": "5h"}
        ]}]}"#;
        let found: Vec<(String, Window, u8)> = parse_antigravity_usage(body)
            .unwrap()
            .quotas
            .into_iter()
            .map(|q| (q.group, q.window, q.used))
            .collect();
        let row = |group: &str, window, used| (group.to_string(), window, used);
        assert_eq!(
            found,
            [
                row("Claude", Window::Seconds(FIVE_HOURS), 30),
                row("Gemini", Window::Seconds(ONE_WEEK), 60),
                row("Images and video", Window::Seconds(ONE_MONTH), 50),
                row("Images and video", Window::Unknown, 50),
            ]
        );
        assert!(parse_antigravity_usage("{}").is_none());
        assert!(parse_antigravity_usage(r#"{"groups":[]}"#).is_none());
        // 停用的 5 小時桶視為耗盡（100%）
        let disabled = r#"{"groups":[{"buckets":[{"window":"5h","disabled":true}]}]}"#;
        assert_eq!(
            parse_antigravity_usage(disabled).unwrap().quotas,
            [quota(FIVE_HOURS, 100, None)]
        );
    }

    #[test]
    fn parse_antigravity_reset_handles_millis_and_iso() {
        // 毫秒 time戳
        let millis = serde_json::json!(1_767_322_800_123u64);
        assert_eq!(parse_antigravity_reset(Some(&millis)), Some(1_767_322_800));
        // 數字字串（毫秒）
        let text = serde_json::json!("1767322800123");
        assert_eq!(parse_antigravity_reset(Some(&text)), Some(1_767_322_800));
        // ISO-8601
        let iso = serde_json::json!("2026-12-21T00:00:00Z");
        assert_eq!(
            parse_antigravity_reset(Some(&iso)),
            parse_iso8601_unix("2026-12-21T00:00:00Z")
        );
        // 缺少或無法解析
        assert_eq!(parse_antigravity_reset(None), None);
        assert_eq!(
            parse_antigravity_reset(Some(&serde_json::json!(true))),
            None
        );
    }

    #[test]
    fn parse_openrouter_credits_and_key_budget() {
        let credits =
            parse_openrouter_credits(r#"{"data":{"total_credits":100.0,"total_usage":25.5}}"#)
                .unwrap();
        assert_eq!(credits.quotas, [Quota::plain(Window::Credits, 26, None)]);
        // 點數為零或欄位缺失：None
        assert!(
            parse_openrouter_credits(r#"{"data":{"total_credits":0,"total_usage":5}}"#).is_none()
        );
        assert!(parse_openrouter_credits(r#"{"data":{"total_usage":5}}"#).is_none());
        assert!(parse_openrouter_credits("{}").is_none());
        // 退回來源：/api/v1/key 的 effective_budget
        let key = parse_openrouter_key(
            r#"{"data":{"effective_budget":{"limit_usd":50,"spend_usd":12.5,
               "resets_at":"2026-12-31T00:00:00Z"}}}"#,
        )
        .unwrap();
        assert_eq!(
            key.quotas,
            [Quota::plain(
                Window::Credits,
                25,
                parse_iso8601_unix("2026-12-31T00:00:00Z")
            )]
        );
        // 沒有 data 包裝時讀取頂層
        let top = parse_openrouter_key(r#"{"effective_budget":{"limit_usd":10,"spend_usd":10}}"#)
            .unwrap();
        assert_eq!(top.quotas[0].used, 100);
        assert!(parse_openrouter_key(r#"{"data":{}}"#).is_none());
    }

    #[test]
    fn antigravity_project_fields_and_tier_fallback() {
        // 字串形式的專案識別碼＋isDefault 層級
        let account = antigravity_project_fields(
            r#"{"cloudaicompanionProject":"proj-1",
                "allowedTiers":[{"id":"free","isDefault":false},{"id":"std","isDefault":true}]}"#,
        );
        assert_eq!(account.project_id, "proj-1");
        assert_eq!(account.tier_id, "std");
        // {id} 物件形式；沒有 allowedTiers 時退回 legacy-tier
        let account = antigravity_project_fields(r#"{"cloudaicompanionProject":{"id":"proj-2"}}"#);
        assert_eq!(account.project_id, "proj-2");
        assert_eq!(account.tier_id, "legacy-tier");
        // 完全沒有專案：空字串＋legacy-tier
        let account = antigravity_project_fields("{}");
        assert_eq!(account.project_id, "");
        assert_eq!(account.tier_id, "legacy-tier");
        // 無法解析：皆空字串
        let account = antigravity_project_fields("not json");
        assert_eq!(account.project_id, "");
        assert_eq!(account.tier_id, "");
        // 方案名稱：付費方案優先，其次目前層級；沒有就留空
        let plan = |body: &str| antigravity_project_fields(body).plan_name;
        assert_eq!(
            plan(r#"{"currentTier":{"name":"Free"},"paidTier":{"name":"Google AI Pro"}}"#),
            "Google AI Pro"
        );
        assert_eq!(
            plan(r#"{"currentTier":{"name":"Free"},"paidTier":null}"#),
            "Free"
        );
        assert_eq!(plan(r#"{"currentTier":{"id":"free-tier"}}"#), "");
        // 層級空值退回
        assert_eq!(tier_id_or_default(""), "legacy-tier");
        assert_eq!(tier_id_or_default("std"), "std");
    }

    #[test]
    fn build_codex_auth_url_switches_on_reauth() {
        let first = build_codex_auth_url(
            "state1",
            "challenge1",
            "http://127.0.0.1:9/auth/callback",
            "urn:uuid:host",
            "nonce1",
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
        assert!(first.contains("nonce=nonce1"));
        assert!(first.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A9%2Fauth%2Fcallback"));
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
            "nonce2",
            Some(&cred),
        );
        assert!(reauth.contains("client_id=oaiapp_abc"));
        assert!(reauth.contains("id_token_hint=idt"));
        assert!(!reauth.contains("agent_name_hint"));
    }

    /// ID 權杖的發行者、對象、到期、`nonce` 與帳號都要相符才保存。
    #[test]
    fn codex_sign_in_checks_the_id_token() {
        let response = |claims: Value| {
            let id_token = format!(
                "h.{}.s",
                base64url_encode(&serde_json::to_vec(&claims).unwrap())
            );
            serde_json::json!({
                "access_token": "at", "refresh_token": "rt", "expires_in": 3600,
                "id_token": id_token, "scope": "openid offline_access"
            })
        };
        let claims = |key: &str, value: Value| {
            let mut claims = serde_json::json!({
                "iss": CODEX_ISSUER, "aud": "oaiapp_a", "nonce": "n", "sub": "user-1",
                "exp": now_unix() + 600
            });
            claims[key] = value;
            response(claims)
        };
        let check = |parsed: &Value, previous: Option<&CodexCredential>| {
            codex_credential(parsed, CODEX_ISSUER, "oaiapp_a", "n", previous)
        };
        let good = check(&claims("nonce", "n".into()), None).expect("valid");
        assert_eq!(good.client_id, "oaiapp_a");
        assert_eq!(good.scopes, ["openid", "offline_access"]);
        assert!(check(&claims("aud", serde_json::json!(["x", "oaiapp_a"])), None).is_ok());
        for (key, value) in [
            ("iss", Value::from("https://evil.example")),
            ("aud", Value::from("oaiapp_b")),
            ("nonce", Value::from("other")),
            ("nonce", Value::Null),
            ("exp", Value::from(1)),
        ] {
            assert!(
                check(&claims(key, value.clone()), None).is_err(),
                "{key} {value}"
            );
        }
        let bare = serde_json::json!({"access_token": "at", "refresh_token": "rt"});
        assert!(check(&bare, None).is_err());
        // 重新登入：同一個帳號才接受
        assert!(check(&claims("nonce", "n".into()), Some(&good)).is_ok());
        assert!(check(&claims("sub", "user-2".into()), Some(&good)).is_err());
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
        // 舊版 Antigravity 憑證沒有方案名稱：仍可使用
        let legacy = r#"{"access_token":"a","refresh_token":"r","expires_at":1,"project_id":"p","tier_id":"t"}"#;
        let parsed = serde_json::from_str::<GeminiCredential>(legacy).unwrap();
        assert_eq!(
            (parsed.project_id.as_str(), parsed.plan_name.as_str()),
            ("p", "")
        );
    }
}
