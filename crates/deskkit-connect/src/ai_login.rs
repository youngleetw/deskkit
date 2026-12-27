//! AI 使用量小工具的官方用量同步：以預設瀏覽器進行 `OAuth` 授權，本機 loopback 接收回呼。
//!
//! AI 使用量小工具的資料只有兩種來源：這裡的官方登入，以及使用者選擇後執行官方命令列程式
//! （見 [`ai::local`]）。沒有手動輸入，也不讀取其他工具的登入資料或產生的本機檔案。
//!
//! 宿主本身**不載入任何 `WebView` 元件**：
//! - ChatGPT／Codex 走 `OpenAI` Sign in with ChatGPT（SIWC）授權；用量取自
//!   `chatgpt.com/backend-api/wham/usage`（第一方內部端點，非正式發布的 API 契約）。
//! - Claude 走與官方 Claude Code CLI 相同的 `OAuth` 流程；用量取自
//!   `api.anthropic.com/api/oauth/usage`（同樣未正式發布）。
//! - Google Antigravity（內部識別碼沿用 `gemini`）走 Antigravity 用戶端的 Google `OAuth`
//!   流程（含 `loadCodeAssist`／`onboardUser` 開通）；用量取自
//!   `daily-cloudcode-pa.googleapis.com` 的配額摘要，依模型群組（Gemini、Claude/GPT）分列。
//!   它不含 Gemini App 或 Gemini Code Assist 的額度，因此不另列「Google Gemini」。
//! - `OpenRouter` 走官方授權頁（PKCE）取得 API 金鑰；用量取自 `/api/v1/credits`，
//!   失敗時退回 `/api/v1/key` 的預算資訊。
//!
//! 每個服務的請求都在 [`ai`] 底下各自的檔案，一律以 `DeskKit` 自己的 `User-Agent` 送出，不帶其他程式的
//! 名稱、版本或平台；服務因此拒絕時就顯示無法更新，不改用別的說法再試。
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
use crate::http;
use crate::secret_store;
use crate::{ActionContext, LiveUpdate, report_refresh, spawn_job, try_spawn_job};
use ai::local::Ask;
pub use ai::local::Quiet;
use deskkit_common::refresh::Outcome;

// 每個服務的連線各有一個檔案；放在這個模組之下，共用這裡的額度型別、本機回呼與編碼函式。
#[path = "ai/mod.rs"]
mod ai;

/// 小工具識別鍵。
pub(crate) const WIDGET_ID: &str = "com.deskkit.ai-usage";
/// 推送給小工具的即時狀態鍵。
pub(crate) const LIVE_KEY: &str = "ai_live_state";
/// 同步快取檔（與即時推送同一份內容）。
const CACHE_FILE: &str = "ai-usage.json";
/// AI 用量自己在資料資料夾最上層的檔案：解除安裝時刪除。新增這類檔案時要加在這裡；官方程式
/// （Claude Code 等）自己的檔案絕不列入。
const OWN_FILES: &[&str] = &[CACHE_FILE];
/// 這台電腦的識別碼（登入 `ChatGPT` 時使用）的憑證名稱。
const HOST_ID_SECRET: &str = "ai-host-id";
/// 兩次用量抓取之間的最短間隔。
const MIN_FETCH_GAP: Duration = Duration::from_secs(60);
/// 等待瀏覽器回呼的逾時。官方 Codex CLI 給 10 分鐘，讓使用者有足夠時間完成
/// 瀏覽器登入（含 MFA 驗證與切換帳號）；180 秒對這些流程過於緊迫。
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(600);
/// 權杖剩餘效期低於此值時先刷新再使用。
const TOKEN_MARGIN_SECS: i64 = 90;
/// 回呼請求送到一半就停住時最多等多久；送出回應的逾時也相同。
const CALLBACK_IO_TIMEOUT: Duration = Duration::from_secs(3);
/// 只連線、還沒送出任何內容的連線保留多久（瀏覽器會預先連線，之後才用同一條送出請求）。
const CALLBACK_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// 同時保留的回呼連線數。
const MAX_CALLBACK_CONNECTIONS: usize = 16;
/// 一次登入最多記錄幾次沒有採用的回呼。
const MAX_CALLBACK_LOGS: u32 = 5;
/// 回呼請求標頭上限。瀏覽器會附上其他本機網頁留下的 Cookie，8 KB 不一定夠；
/// 沒有讀完就關閉連線時，瀏覽器會看不到說明頁。
const MAX_REQUEST_BYTES: usize = 64 * 1024;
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
/// 使用 `ChatGPT` 方案的範圍：使用者可以只同意登入、不同意這一項。
const CODEX_USAGE_SCOPE: &str = "chatgpt.tokens.use.direct";
/// Claude 授權、權杖與用量端點（與官方 Claude Code CLI 相同）。
const CLAUDE_AUTHORIZE_URL: &str = "https://claude.ai/oauth/authorize";
const CLAUDE_TOKEN_URL: &str = "https://console.anthropic.com/v1/oauth/token";
const CLAUDE_USAGE_HOST: &str = "api.anthropic.com";
const CLAUDE_USAGE_PATH: &str = "/api/oauth/usage";
/// Claude 的公開用戶端識別碼與申請範圍。
const CLAUDE_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CLAUDE_SCOPES: &str = "user:inference user:profile";
/// Claude 用量端點的協定標頭 `anthropic-beta`：表示這個請求使用 `OAuth` 權杖，不代表是哪個程式。
const CLAUDE_BETA_HEADER: &str = "oauth-2025-04-20";
/// Gemini（Antigravity）授權與權杖端點。Antigravity 是 2026 年起 Google 消費者帳號
/// 唯一的官方入口（gemini-cli 的公開用戶端對消費者帳號已回傳 `UNSUPPORTED_CLIENT`）。
const GEMINI_AUTHORIZE_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GEMINI_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
/// Antigravity 的公開用戶端（與官方 Antigravity Hub 用戶端相同）。
const GEMINI_CLIENT_ID: &str =
    "1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com";
const GEMINI_CLIENT_SECRET: &str = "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";
/// Antigravity 申請的範圍：只有 Code Assist 端點需要的 `cloud-platform`（公開的
/// `google-gemini/gemini-cli` 也以它呼叫同一組端點，沒有更小的範圍）。官方用戶端另外要求的帳號資料、
/// 使用記錄與實驗設定都用不到，不要求。
const GEMINI_SCOPES: &str = "https://www.googleapis.com/auth/cloud-platform";
/// Antigravity 用量（配額摘要）端點與開通端點。
const GEMINI_QUOTA_HOST: &str = "daily-cloudcode-pa.googleapis.com";
const GEMINI_QUOTA_PATH: &str = "/v1internal:retrieveUserQuotaSummary";
const GEMINI_CODEASSIST_HOST: &str = "cloudcode-pa.googleapis.com";
const GEMINI_LOAD_PATH: &str = "/v1internal:loadCodeAssist";
const GEMINI_ONBOARD_PATH: &str = "/v1internal:onboardUser";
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
    /// 改由這台電腦上的官方程式讀取（`ai/local?<provider>`）。
    Local(&'static str),
    /// 從官方程式改回瀏覽器登入（`ai/browser?<provider>`）；登入資料還在才有用。
    Browser(&'static str),
    /// 抓取用量（`ai/fetch`；`ai/fetch?now` 表示使用者按了「立即更新」）。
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
        // 必須用 `then`：`then_some` 會先建立守衛，沒佔用到時丟棄它反而釋放了別人的忙碌權
        (!JOB_BUSY.swap(true, Ordering::SeqCst)).then(|| Self)
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        JOB_BUSY.store(false, Ordering::SeqCst);
    }
}

/// 忙碌旗標與帳號登錄表是整個程序共用的：會用到的測試一次只能執行一個。
#[cfg(test)]
pub(crate) static JOB_TESTS: Mutex<()> = Mutex::new(());

/// 測試：假裝有工作正在進行，直到回傳值被丟棄。
#[cfg(test)]
pub(crate) fn hold_job() -> impl Drop {
    BusyGuard::acquire().expect("idle")
}

/// 使用者要求取消等待中的登入（受理新的登入時清除）。
static LOGIN_CANCEL: AtomicBool = AtomicBool::new(false);

/// 使用者重新開啟了登入頁：重新計算等待時間（開始新的登入時清除）。
static LOGIN_REOPENED: AtomicBool = AtomicBool::new(false);

/// 使用者取消登入時的結果文字（不算失敗）。
const LOGIN_CANCELLED: &str = "已取消登入";
/// 沒有等到登入結果。
const LOGIN_TIMED_OUT: &str = "等待授權逾時，請重新登入";
/// 登入頁回報使用者沒有同意。
const LOGIN_DENIED: &str = "授權被拒絕或已取消";
/// 登入頁回報其他錯誤。
const LOGIN_PAGE_ERROR: &str = "登入頁回報錯誤";
/// 換到的權杖沒有讀取用量需要的範圍。
const LOGIN_NO_USAGE_SCOPE: &str = "沒有同意使用 ChatGPT 方案的權限";
/// 登入成功，但登入資料存不進這台電腦。
const LOGIN_NOT_SAVED: &str = "登入資料無法保存";

/// 登入失敗的內部說明（開頭）與帳號清單要顯示的原因。
///
/// 內部說明可能含狀態碼或系統訊息，只寫進記錄；畫面只會出現這張表右邊的固定文字。
const LOGIN_REASONS: [(&str, &str); 29] = [
    (LOGIN_TIMED_OUT, "太久沒有收到登入結果，請重新登入"),
    (LOGIN_DENIED, "登入頁沒有同意授權，請重新登入並選擇同意"),
    (LOGIN_PAGE_ERROR, "登入頁回報錯誤，請稍後再試"),
    (
        LOGIN_NO_USAGE_SCOPE,
        "登入時沒有同意使用 ChatGPT 方案的權限，無法讀取用量。請重新登入並同意這一項",
    ),
    (
        LOGIN_NOT_SAVED,
        "登入資料無法保存到這台電腦，請確認磁碟空間後再試",
    ),
    (REFUSED, "服務拒絕了 DeskKit 的連線，沒有完成登入"),
    (
        "無法開啟系統預設瀏覽器",
        "無法開啟瀏覽器，請確認 Windows 的預設瀏覽器設定",
    ),
    ("無法在本機開啟回呼連接埠", CANNOT_LISTEN),
    ("無法啟動本機回呼監聽", CANNOT_LISTEN),
    ("本機回呼監聽中斷", CANNOT_LISTEN),
    (
        "本機的 8766 連接埠正在使用中",
        "登入需要的 8766 連接埠正被其他程式使用，請稍後再試",
    ),
    ("這不是原本的帳號", "這不是原本的帳號；要換帳號請先登出"),
    (
        "回呼的用戶端識別碼與上次登入不一致",
        "和上次的登入對不起來，請先登出再重新登入",
    ),
    ("登入途中已登出", "登入途中已登出，請重新登入"),
    ("登入代碼已過期", "登入代碼已過期，請重新登入"),
    ("登入已失效", NOT_ACCEPTED),
    ("登入伺服器回報", NOT_ACCEPTED),
    ("要求太頻繁", "登入服務要求稍等，請過幾分鐘再試"),
    ("HTTP ", "登入服務暫時無法使用，請稍後再試"),
    ("無法連線", OFFLINE),
    ("傳送請求失敗", OFFLINE),
    ("接收回應失敗", OFFLINE),
    ("讀取回應失敗", OFFLINE),
    ("登入回應不屬於", BAD_REPLY),
    ("權杖回應欄位不完整", BAD_REPLY),
    ("回應無法解析", BAD_REPLY),
    ("裝置授權回應欄位不完整", BAD_REPLY),
    ("登錄回應欄位不完整", BAD_REPLY),
    ("交換回應缺少", BAD_REPLY),
];
const CANNOT_LISTEN: &str = "這台電腦無法接收登入結果，請重新啟動 DeskKit 再試";
const NOT_ACCEPTED: &str = "登入服務沒有接受這次的授權，請重新登入";
const OFFLINE: &str = "連不上登入服務，請檢查網路後再試";
const BAD_REPLY: &str = "登入服務的回應不完整，請再試一次";

/// 登入失敗時要顯示的原因；不認得的說明一律不顯示內容。
fn shown_reason(error: &str) -> &'static str {
    LOGIN_REASONS
        .iter()
        .find(|(start, _)| error.starts_with(start))
        .map_or("登入沒有完成，請再試一次", |(_, shown)| shown)
}

/// 取消正在等待瀏覽器的登入（沒有登入時沒有作用）。
pub(crate) fn cancel_login() {
    LOGIN_CANCEL.store(true, Ordering::SeqCst);
}

#[cfg(test)]
pub(crate) fn cancel_requested() -> bool {
    LOGIN_CANCEL.load(Ordering::SeqCst)
}

/// 服務不接受這個程式的連線（403，或剛更新的權杖仍被拒絕）。
const REFUSED: &str = "服務拒絕了 DeskKit 的連線";
/// 使用者按了「立即更新」。
pub(crate) const FETCH_NOW: &str = "ai/fetch?now";
/// 選擇官方程式時存不進設定。
const CHOICE_NOT_SAVED: &str = "設定無法保存到這台電腦，請確認磁碟空間後再試";
/// 更新用量被拒絕時，帳號清單顯示的說明。
pub(crate) const FETCH_REFUSED: &str = "服務拒絕了 DeskKit 的連線，無法更新";
/// 服務回 429（見 [`ai::Reply`]）。
const RATE_LIMITED: &str = "要求太頻繁";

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
    /// 上次完成開通的時間（Unix 秒）：沒有拿到專案時不會每次更新都重做。
    #[serde(default)]
    onboarded_at: i64,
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
///
/// # Errors
/// 有檔案刪不掉。
fn delete_credential(data_dir: &Path, name: &str) -> Result<(), String> {
    crate::credential_files::forget_secret(data_dir, name)
}

/// 保存一組憑證（測試用；登入與更新一律經過 [`secret_store::Claim`]）。
#[cfg(test)]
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
    if let Some(existing) = secret_store::load(data_dir, HOST_ID_SECRET) {
        if existing.starts_with("urn:uuid:") && existing.len() == 45 {
            return Ok(existing);
        }
    }
    let value = format!("urn:uuid:{}", uuid_v4()?);
    secret_store::save(data_dir, HOST_ID_SECRET, &value)
        .map_err(|error| format!("{LOGIN_NOT_SAVED}：{error}"))?;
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

/// 額度的時段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Window {
    /// 固定長度（秒）
    Seconds(u64),
    /// 帳戶點數：沒有時段
    Credits,
    /// 官方只說會滾動重置，沒有說明長度
    Rolling,
    /// 沒有上限的餘額（單位的百分之一）：沒有時段，也沒有已用百分比
    Balance { hundredths: u64, unit: Unit },
    /// 餘額的其中一部分（例：贈送、儲值），名稱寫在群組；不是另一筆餘額
    Part { hundredths: u64, unit: Unit },
    /// 官方沒有說明長度
    Unknown,
}

/// 餘額的單位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Points,
    Usd,
    Cny,
}

impl Unit {
    /// 線路格式與快取檔中的寫法。
    const fn token(self) -> &'static str {
        match self {
            Self::Points => "points",
            Self::Usd => "usd",
            Self::Cny => "cny",
        }
    }

    fn from_token(token: &str) -> Option<Self> {
        [Self::Points, Self::Usd, Self::Cny]
            .into_iter()
            .find(|unit| unit.token() == token)
    }
}

/// `OpenRouter` 的金鑰讀不到帳戶點數，自己也沒有設定上限。
const OPENROUTER_NO_CREDITS: &str = "OpenRouter 不讓這把金鑰讀取帳戶點數";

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
            Self::Part { .. } => "part".to_string(),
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
    let Some(budget) = data.get("effective_budget").filter(|b| b.is_object()) else {
        // 沒有預算時看金鑰自己的上限；兩者都沒有就是不限
        let limit = data.get("limit")?.as_f64().filter(|l| *l > 0.0)?;
        let left = data.get("limit_remaining")?.as_f64()?;
        let used = percent((limit - left) / limit * 100.0)?;
        return UsageSnapshot::new(None, vec![Quota::plain(Window::Credits, used, None)]);
    };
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

/// 拆出 https URI 的主機與路徑（以 `/` 開頭，含查詢字串）。
fn split_https_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    Some(rest.split_at(rest.find('/')?))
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
fn token_set_from_value(value: &Value, now: i64) -> Option<(String, String, i64)> {
    let text = |key: &str| {
        value
            .get(key)?
            .as_str()
            .filter(|t| !t.is_empty())
            .map(str::to_string)
    };
    Some((
        text("access_token")?,
        text("refresh_token")?,
        now + token_lifetime(value),
    ))
}

/// 存取權杖的有效秒數；沒有說明或不合理時當作一小時。
fn token_lifetime(value: &Value) -> i64 {
    value
        .get("expires_in")
        .and_then(Value::as_i64)
        .filter(|secs| (60..=86_400).contains(secs))
        .unwrap_or(3600)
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
        token_set_from_value(parsed, now_unix()).ok_or("權杖回應欄位不完整")?;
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

/// 以識別碼抓取用量；使用者選擇了官方程式的服務不連網。
fn fetch_by_id(id: &'static str, data_dir: &Path, ask: &Ask) -> FetchOutcome {
    if let Some(program) = ai::local::program(id).filter(|_| ai::local::enabled(id, data_dir)) {
        // Claude Code 的狀態列剛給過數字：已經寫進快取，不必執行它
        if ai::status_line::take(id, data_dir, ask) {
            return FetchOutcome::Later;
        }
        return ai::local::fetch(program, data_dir, ask);
    }
    let outcome = {
        let _mine = ai::diagnostics::working_on(id);
        fetch_online(id, data_dir, ask)
    };
    match &outcome {
        FetchOutcome::Ok(_) => ai::diagnostics::browser_result(id, true),
        FetchOutcome::Err(_) => ai::diagnostics::browser_result(id, false),
        FetchOutcome::SignedOut | FetchOutcome::Later => {}
    }
    outcome
}

/// 用保存的登入向服務讀取用量。
fn fetch_online(id: &str, data_dir: &Path, ask: &Ask) -> FetchOutcome {
    let fresh = ask.fresh;
    if let Some(connector) = ai::find(id) {
        return ai::fetch(connector, data_dir, fresh);
    }
    Provider::from_arg(id).map_or_else(
        || FetchOutcome::Err("未知的供應商".to_string()),
        |provider| match provider {
            Provider::Codex => ai::fetch(&ai::codex::Codex, data_dir, fresh),
            Provider::Claude => ai::fetch(&ai::claude::Claude, data_dir, fresh),
            Provider::Gemini => ai::fetch(&ai::antigravity::Antigravity, data_dir, fresh),
            Provider::OpenRouter => ai::fetch(&ai::openrouter::OpenRouter, data_dir, fresh),
        },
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

/// 把動作路徑解析成工作。
fn parse_job(action_path: &str, ctx: &ActionContext<'_>) -> Parsed {
    let path = action_path.trim();
    let (name, arg) = path.split_once('?').unwrap_or((path, ""));
    let arg = arg.trim();
    let job = match name {
        // 金鑰只能在設定頁貼上，只有官方程式的服務也沒有登入
        "ai/login" => known_provider(arg)
            .filter(|id| Provider::from_arg(id).is_some() || ai::find(id).is_some())
            .filter(|id| !ai::takes_key(id))
            .map(Job::Login),
        "ai/local" => known_provider(arg)
            .filter(|id| ai::local::program(id).is_some())
            .map(Job::Local),
        "ai/browser" => known_provider(arg)
            .filter(|id| ai::local::program(id).is_some())
            .map(Job::Browser),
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
/// `,balance,,,<數量>,<usd、cny 或 points>`：
/// - 更新時間與重置時間是 Unix 秒；更新時間是最近一次**成功**取得用量的時間。
/// - 時段是秒數、`credits`（帳戶點數）、`rolling`（滾動時段）或空字串（官方沒有說明）。
/// - 狀態僅可能是 `ok` / `signed_out` / `error` / `refused` / `unknown`；缺少的欄位留空。
///   `refused` 表示服務拒絕了這個程式的連線，只有這個字，不含狀態碼或回應內容。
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
        if text("status").is_none() && Provider::from_arg(provider).is_none() {
            continue;
        }
        let status = text("status")
            .filter(|s| matches!(*s, "ok" | "signed_out" | "error"))
            .unwrap_or("unknown");
        let refused =
            status == "error" && text("error").is_some_and(|error| error.starts_with(REFUSED));
        let status = if refused { "refused" } else { status };
        let plan = clean_label(text("plan").unwrap_or_default(), MAX_PLAN_CHARS);
        let _ = write!(out, "|{provider};{status};{plan}");
        // 未登入：不帶任何殘留的數值
        if status == "signed_out" {
            continue;
        }
        for quota in obj.map_or_else(Vec::new, |o| cached_quotas(o, provider)) {
            // 舊版的小工具不認得 `part`，會略過它
            if let Window::Balance { hundredths, unit } | Window::Part { hundredths, unit } =
                quota.window
            {
                let (group, kind) = (
                    clean_label(&quota.group, MAX_GROUP_CHARS),
                    quota.window.token(),
                );
                let unit = unit.token();
                let (whole, cents) = (hundredths / 100, hundredths % 100);
                let _ = write!(out, ";{group},{kind},,,{whole}.{cents:02},{unit}");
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
                let kind = text(entry, "window");
                if kind == "balance" || kind == "part" {
                    // 0.11.0 之前只有美元與點數，寫成 `dollars`
                    let unit = match entry.get("unit").and_then(Value::as_str) {
                        Some(token) => Unit::from_token(token)?,
                        None if entry.get("dollars").and_then(Value::as_bool)? => Unit::Usd,
                        None => Unit::Points,
                    };
                    let hundredths = entry.get("hundredths").and_then(Value::as_u64)?;
                    let window = if kind == "part" {
                        Window::Part { hundredths, unit }
                    } else {
                        Window::Balance { hundredths, unit }
                    };
                    return Some(Quota {
                        group: text(entry, "group"),
                        ..Quota::plain(window, 0, None)
                    });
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

/// 登出：刪除本機憑證，再盡力向有提供撤銷端點的服務作廢權杖。
///
/// 不必等進行中的抓取或登入：它們之後不會把權杖寫回來（見 [`secret_store::Claim`]）。
///
/// # Errors
/// 不認得的服務，或有憑證刪不掉（其他服務仍會繼續登出）。
pub(crate) fn logout(target: &str, data_dir: &Path) -> Result<(), String> {
    let mut results = Vec::new();
    for provider in [
        Provider::Codex,
        Provider::Claude,
        Provider::Gemini,
        Provider::OpenRouter,
    ] {
        if target != "all" && Provider::from_arg(target) != Some(provider) {
            continue;
        }
        // Claude 沒有撤銷端點、Google 的屬選用、OpenRouter 的金鑰在網站上管理：只刪除本機憑證
        results.push(match provider {
            Provider::Codex => ai::sign_out(&ai::codex::Codex, data_dir),
            Provider::Claude => ai::sign_out(&ai::claude::Claude, data_dir),
            Provider::Gemini => ai::sign_out(&ai::antigravity::Antigravity, data_dir),
            Provider::OpenRouter => ai::sign_out(&ai::openrouter::OpenRouter, data_dir),
        });
    }
    results.extend(ai::matching(target).map(|c| ai::sign_out(c, data_dir)));
    // 從官方程式讀取的服務：不再執行它；官方程式自己的登入不受影響
    for id in provider_ids().filter(|id| target == "all" || *id == target) {
        results.push(ai::local::choose(id, false, data_dir));
    }
    if results.is_empty() {
        return Err(format!("未知的供應商: {target}"));
    }
    results.into_iter().collect()
}

/// 登出，並把已經沒有憑證的服務在快取中標記為登出（卡片不再顯示上一次的用量）。
fn sign_out(target: &str, data_dir: &Path) -> Result<(), String> {
    let result = logout(target, data_dir);
    for name in provider_ids().filter(|name| target == "all" || *name == target) {
        if !has_credential(name, data_dir) {
            record(data_dir, name, &FetchOutcome::SignedOut);
        }
    }
    result
}

/// 用量快取的鎖：登出不必等抓取結束，兩者可能同時更新快取。
static CACHE_LOCK: Mutex<()> = Mutex::new(());

/// 服務的登入或金鑰的憑證名稱。
pub(crate) use ai::{forget_backoff, secret_name};

/// 小工具解除安裝：刪除用量快取、官方程式的選擇與工作資料夾等自己的檔案，以及這台電腦的識別碼。登入已先封存，晚到的結果不會重建快取。
///
/// # Errors
/// 有檔案刪不掉。
pub(crate) fn forget_local(data_dir: &Path) -> Result<(), String> {
    // 先結束正在執行的官方程式；不占用快取的鎖
    let local = ai::local::forget(data_dir).and(ai::status_line::forget(data_dir));
    let _cache = CACHE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut result = crate::credential_files::forget_secret(data_dir, HOST_ID_SECRET);
    for name in OWN_FILES {
        let path = data_dir.join(name);
        let tmp = deskkit_common::atomic_file::sibling_with_suffix(&path, ".tmp");
        for path in [tmp, path] {
            result = result.and(secret_store::remove(&path));
        }
    }
    result.and(local)
}

pub use ai::key_check::{KeyCheck, KeyState};

/// 最近一次檢查 API 金鑰的結果。
pub(crate) fn key_check() -> Option<KeyCheck> {
    ai::key_check::current()
}

/// 沒有辦法檢查：直接說明原因。
pub(crate) fn refuse_key(service: &'static str, text: &str) {
    let id = ai::key_check::start(service);
    ai::key_check::finish(id, KeyState::Refused(text.to_string()));
}

/// 放棄還在檢查的金鑰。
pub(crate) fn cancel_key(service: &str) {
    ai::key_check::cancel(service);
}

/// 檢查使用者貼上的 API 金鑰，可以使用才保存，並立刻顯示用量。
///
/// 只有帳號清單能呼叫：小工具沒有對應的動作。
pub(crate) fn add_key(
    service: &'static str,
    secret: deskkit_common::SecretText,
    ctx: &ActionContext<'_>,
    tx: &Sender<LiveUpdate>,
) {
    let id = ai::key_check::start(service);
    // 不論怎麼結束（包含執行緒沒有建立），畫面都不會停在「正在檢查」
    let ending = ai::key_check::Ending::of(id);
    if ctx.widget_id != WIDGET_ID || !ai::takes_key(service) {
        return;
    }
    let (widget_id, data_dir) = (ctx.instance_key.to_string(), ctx.data_dir.to_path_buf());
    let tx = tx.clone();
    spawn_job("ai-key", move || {
        let _ending = ending;
        let Some(_guard) = ai::key_check::wait_turn(id, BusyGuard::acquire) else {
            return;
        };
        let found = {
            let _mine = ai::diagnostics::working_on(service);
            ai::key_check::check(id, service, &secret, &data_dir)
        };
        drop(secret);
        if !found {
            return;
        }
        tracing::info!(service, "已加入 API 金鑰");
        crate::accounts::touch();
        publish(&tx, &widget_id, &data_dir, "ok");
    });
}

/// 測試：選擇從官方程式讀取。
#[cfg(test)]
pub(crate) fn choose_local_for_test(provider: &str, data_dir: &Path) -> Result<(), String> {
    ai::local::choose(provider, true, data_dir)
}

/// 測試：解除安裝前開始的抓取，現在才有結果。
#[cfg(test)]
pub(crate) fn record_late_result(data_dir: &Path, provider: &str) {
    record(data_dir, provider, &FetchOutcome::Err("late".to_string()));
}

/// 把一次抓取或登出的結果寫進快取；已經登出的服務不會再寫回用量。
fn record(data_dir: &Path, provider: &str, outcome: &FetchOutcome) {
    record_at(data_dir, provider, outcome, None);
}

/// 把先前（`captured_at`）從狀態列取得的用量寫進快取。
fn record_captured(data_dir: &Path, provider: &str, usage: UsageSnapshot, captured_at: u64) {
    record_at(
        data_dir,
        provider,
        &FetchOutcome::Ok(usage),
        Some(captured_at),
    );
}

fn record_at(data_dir: &Path, provider: &str, outcome: &FetchOutcome, captured_at: Option<u64>) {
    let _cache = CACHE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if secret_store::is_closed(data_dir, &secret_name(provider)) {
        return;
    }
    let late = matches!(outcome, FetchOutcome::Ok(_) | FetchOutcome::Err(_))
        && !has_credential(provider, data_dir);
    let outcome = if late {
        &FetchOutcome::SignedOut
    } else {
        outcome
    };
    if let Err(err) = update_cache(data_dir, provider, outcome, captured_at) {
        tracing::warn!(provider, error = %err, "用量快取沒有寫入");
    }
}

/// 抓取一個服務並記錄結果；回傳是否失敗。原因留在快取，由帳號清單顯示（見 [`trouble`]）。
fn refresh_usage(provider: &'static str, data_dir: &Path, ask: &Ask) -> bool {
    // 服務很多：從來沒有連結過的不必讀寫檔案
    if Provider::from_arg(provider).is_none()
        && !has_credential(provider, data_dir)
        && LastFetch::of(provider, data_dir).is_signed_out()
    {
        return false;
    }
    let outcome = fetch_by_id(provider, data_dir, ask);
    record(data_dir, provider, &outcome);
    match &outcome {
        FetchOutcome::Err(error) => {
            // 錯誤文字只有固定說明、狀態碼與認得的代碼（見 `ai` 模組）
            tracing::info!(provider, %error, "用量沒有更新");
            // 剛登入就讀不到用量：帳號那一列會寫「已登入」與原因，不另外跳出像是登入失敗的說明
            if error.starts_with(REFUSED) && !ask.fresh {
                crate::accounts::ai_fetch_note(provider, Some(FETCH_REFUSED));
            }
            true
        }
        FetchOutcome::Later => false,
        FetchOutcome::Ok(_) | FetchOutcome::SignedOut => {
            crate::accounts::ai_fetch_note(provider, None);
            false
        }
    }
}

/// 更新 `ai-usage.json` 快取中指定供應商的鍵（保留其他鍵）。
///
/// 更新失敗時只改狀態與錯誤說明：上一次的數值與更新時間都保留，重新啟動後仍能顯示為上次結果。
/// `captured_at` 是數字取得的時間（從狀態列取得時）；`None` 為現在。
fn update_cache(
    data_dir: &Path,
    provider: &str,
    outcome: &FetchOutcome,
    captured_at: Option<u64>,
) -> std::io::Result<()> {
    if matches!(outcome, FetchOutcome::Later) {
        return Ok(());
    }
    let path = data_dir.join(CACHE_FILE);
    let mut cache: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    if !cache.is_object() {
        cache = Value::Object(serde_json::Map::new());
    }
    let Some(obj) = cache.as_object_mut() else {
        return Ok(());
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
            "captured_at",
            "read_at",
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
                    if let Window::Balance { hundredths, unit }
                    | Window::Part { hundredths, unit } = quota.window
                    {
                        let mut entry = serde_json::json!({
                            "group": quota.group,
                            "window": quota.window.token(),
                            "hundredths": hundredths,
                            "unit": unit.token(),
                        });
                        // 舊版只認得這個欄位；人民幣沒有對應的寫法，舊版會略過
                        if unit != Unit::Cny {
                            entry["dollars"] = Value::from(unit == Unit::Usd);
                        }
                        return entry;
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
            let updated = if let Some(captured) = captured_at {
                obj.insert(key("captured_at"), Value::from(captured));
                // 卡片只有一個更新時間：不寫得比數字實際取得的時間新，也不蓋掉其他服務比較新的時間
                let last = obj.get("updated_at").and_then(Value::as_u64);
                last.unwrap_or(0).max(captured)
            } else {
                u64::try_from(now_unix().max(0)).unwrap_or(0)
            };
            obj.insert(key("read_at"), Value::from(captured_at.unwrap_or(updated)));
            obj.insert("updated_at".to_string(), Value::from(updated));
        }
        FetchOutcome::Later => {}
        FetchOutcome::Err(error) => {
            obj.insert(key("status"), Value::from("error"));
            obj.insert(key("error"), Value::from(error.as_str()));
        }
    }
    let text = serde_json::to_vec_pretty(&cache)?;
    deskkit_common::atomic_file::write_atomic(&path, &text, false).map(|_| ())
}

/// 登入成功後：先抓取剛登入的服務，再抓取其他服務並更新快取。
fn record_fetch(signed_in: &'static str, data_dir: &Path, ask: &Ask) {
    // 卡片的定時更新不會緊接著又送一次同樣的請求
    if let Ok(mut last) = LAST_FETCH.lock() {
        *last = Some(Instant::now());
    }
    read_new_account(signed_in, data_dir, ask);
    for provider in provider_ids().filter(|id| *id != signed_in) {
        let _ = refresh_usage(provider, data_dir, ask);
    }
}

/// 剛登入（或剛選擇官方程式）的服務：第一次讀取用量，並立刻讓帳號清單看到結果。
fn read_new_account(provider: &'static str, data_dir: &Path, ask: &Ask) -> bool {
    crate::accounts::ai_reading();
    let first = Ask {
        by_user: true,
        fresh: true,
        ..*ask
    };
    let failed = refresh_usage(provider, data_dir, &first);
    // 之後還要更新其他服務：這個帳號已經有結果，不必等它們
    crate::accounts::ai_sign_in_done();
    failed
}

/// 執行一個工作；回傳宿主狀態（`ok` / `failed`）。
fn run_job(job: &Job, data_dir: &Path, ask: &Ask) -> &'static str {
    match job {
        Job::Login(provider) => {
            let started = Instant::now();
            let result = {
                let _mine = ai::diagnostics::working_on(provider);
                login_by_id(provider, data_dir)
            };
            let seconds = started.elapsed().as_secs();
            match result {
                Ok(()) => {
                    tracing::info!(provider, seconds, "登入完成");
                    // 重新用瀏覽器登入：不再從官方程式讀取
                    if let Err(error) = ai::local::choose(provider, false, data_dir) {
                        tracing::warn!(provider, %error, "用量來源沒有切換");
                    }
                    record_fetch(provider, data_dir, ask);
                    "ok"
                }
                Err(error) if error == LOGIN_CANCELLED => {
                    tracing::info!(provider, seconds, "登入已取消");
                    "ok"
                }
                Err(error) => {
                    tracing::warn!(provider, seconds, %error, "登入未完成");
                    let reason = shown_reason(&error);
                    ai::diagnostics::sign_in_failed(provider, reason);
                    crate::accounts::ai_sign_in_failed(reason);
                    "failed"
                }
            }
        }
        Job::Local(provider) | Job::Browser(provider) => {
            let local = matches!(job, Job::Local(_));
            if let Err(error) = ai::local::choose(provider, local, data_dir) {
                tracing::warn!(provider, %error, "用量來源沒有切換");
                crate::accounts::ai_sign_in_failed(CHOICE_NOT_SAVED);
                return "failed";
            }
            if read_new_account(provider, data_dir, ask) {
                "failed"
            } else {
                "ok"
            }
        }
        // 平常由 `handle` 直接開始，不占用忙碌權
        Job::Logout(target) => match sign_out(target, data_dir) {
            Ok(()) => "ok",
            Err(_) => "failed",
        },
        Job::Fetch(providers) => {
            let mut failed = false;
            for provider in providers {
                failed |= refresh_usage(provider, data_dir, ask);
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
    /// 另一個登入或抓取正在進行，沒有執行
    Busy,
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
    // 小工具不能自己決定執行其他程式：只有帳號介面能選
    if !notice_accepted && matches!(job, Job::Local(_) | Job::Browser(_)) {
        tracing::info!("要在帳號清單選擇後才會執行官方程式");
        return Handled::Skipped;
    }
    if let Job::Logout(target) = job {
        start_sign_out(target, ctx, tx);
        return Handled::Started;
    }
    // 先取得忙碌權、再蓋 60 秒節流戳記：否則工作因前一個工作仍在執行而被擱置時，
    // 節流視窗已被浪費，下一次真正能執行的抓取還得再等 60 秒
    let fetching = matches!(job, Job::Fetch(_));
    let Some(guard) = BusyGuard::acquire() else {
        if fetching {
            publish(tx, ctx.instance_key, ctx.data_dir, "ok");
            report_refresh(tx, ctx.instance_key, Outcome::Busy);
        }
        return Handled::Busy;
    };
    if fetching && !fetch_allowed_now() {
        // 剛加到桌面的卡片還沒有資料：不再連線，但要給它已經讀到的用量
        publish(tx, ctx.instance_key, ctx.data_dir, "ok");
        report_refresh(tx, ctx.instance_key, Outcome::TooSoon);
        return Handled::Skipped;
    }
    // 上一次取消登入的要求不影響這次的工作（忙碌權在手上，沒有別的登入）
    LOGIN_CANCEL.store(false, Ordering::SeqCst);
    LOGIN_REOPENED.store(false, Ordering::SeqCst);
    // 工作執行緒會回報進度：登錄表要先知道是哪個帳號
    if let Job::Login(provider) | Job::Local(provider) | Job::Browser(provider) = job {
        let local = matches!(job, Job::Local(_));
        crate::accounts::begin_ai_sign_in(provider, ctx.widget_id, ctx.data_dir, local);
    }
    let ask = Ask {
        by_user: action_path.trim() == FETCH_NOW,
        fresh: false,
        quiet: crate::accounts::quiet(),
        at: Instant::now(),
    };
    let shown: Vec<&'static str> = provider_ids()
        .filter(|p| is_on(ctx, &format!("show_{p}"), true))
        .collect();
    let widget_id = ctx.instance_key.to_string();
    let data_dir = ctx.data_dir.to_path_buf();
    let tx = tx.clone();
    spawn_job("ai-login", move || {
        let work = move || {
            // 只有真的開始向官方網站取得時才回報「同步中」；被忙碌或節流擋下的要求不會走到這裡
            if fetching {
                publish(&tx, &widget_id, &data_dir, "syncing");
            }
            let host_status = run_job(&job, &data_dir, &ask);
            publish(&tx, &widget_id, &data_dir, host_status);
            if fetching {
                let done = host_status == "ok";
                let outcome = if done { Outcome::Done } else { Outcome::Failed };
                report_refresh(&tx, &widget_id, outcome);
            }
            (tx, widget_id, data_dir)
        };
        let (tx, widget_id, data_dir) = {
            let _guard = guard;
            work()
        };
        retry_early(&shown, &tx, &widget_id, &data_dir);
    });
    Handled::Started
}

/// 已經有執行緒在等著提早重試。
static RETRYING: AtomicBool = AtomicBool::new(false);

/// 被限流的服務不等卡片下一次定時更新：在 1 與 5 分鐘後各再試一次（見 [`ai::Backoff`]）。
/// 沒有要重試的服務時立即返回。
fn retry_early(shown: &[&'static str], tx: &Sender<LiveUpdate>, instance: &str, data_dir: &Path) {
    if ai::next_early_retry().is_none() || RETRYING.swap(true, Ordering::SeqCst) {
        return;
    }
    while let Some((id, at)) = ai::next_early_retry() {
        let left = at.saturating_duration_since(Instant::now());
        if !left.is_zero() {
            // 等待期間可能登出、重新登入或由卡片更新：定時重新看一次
            std::thread::sleep(left.min(Duration::from_secs(15)));
            continue;
        }
        let Some(_guard) = BusyGuard::acquire() else {
            std::thread::sleep(Duration::from_secs(1));
            continue;
        };
        ai::settle_early_retry(id, at);
        // 已登出、不顯示，或已改用官方程式：不再連網
        let wanted = shown.contains(&id)
            && has_credential(id, data_dir)
            && !ai::local::enabled(id, data_dir);
        if wanted {
            let ask = Ask {
                by_user: false,
                fresh: false,
                quiet: None,
                at: Instant::now(),
            };
            let failed = refresh_usage(id, data_dir, &ask);
            publish(tx, instance, data_dir, if failed { "failed" } else { "ok" });
        }
    }
    RETRYING.store(false, Ordering::SeqCst);
}

/// 立即開始登出：不排隊，也不會因為別的工作正在進行而略過（它們之後寫不回權杖）。
fn start_sign_out(target: &'static str, ctx: &ActionContext<'_>, tx: &Sender<LiveUpdate>) {
    let work = SignOut {
        target,
        instance: ctx.instance_key.to_string(),
        data_dir: ctx.data_dir.to_path_buf(),
        tx: tx.clone(),
    };
    let tracks = crate::accounts::begin_ai_sign_out(target, ctx.widget_id);
    let here = work.clone();
    if !try_spawn_job("ai-sign-out", move || work.run(tracks)) {
        // 建立不了執行緒：直接在這裡完成，不能當作沒發生
        here.run(crate::accounts::begin_ai_sign_out(target, ctx.widget_id));
    }
}

/// 一次登出需要的資料。
#[derive(Clone)]
struct SignOut {
    target: &'static str,
    instance: String,
    data_dir: std::path::PathBuf,
    tx: Sender<LiveUpdate>,
}

impl SignOut {
    fn run(self, tracks: Vec<crate::accounts::ConnectTrack>) {
        let result = sign_out(self.target, &self.data_dir);
        if let Err(error) = &result {
            tracing::warn!(service = self.target, %error, "登出沒有完成");
        }
        crate::accounts::end_ai_sign_out(tracks, &result, &self.data_dir);
        let status = if result.is_ok() { "ok" } else { "failed" };
        publish(&self.tx, &self.instance, &self.data_dir, status);
    }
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
    /// 授權伺服器回報錯誤（`state` 已驗證），例如使用者按「拒絕」。
    Denied(CallbackParams),
    /// 送到回呼路徑、但不能當成這次登入結果的請求：說明情況，繼續等待。
    Stray(CallbackParams),
    /// 與登入無關的請求（例如 favicon）。
    Ignore,
}

/// 回呼帶了哪些參數。只有「有沒有」與標準的錯誤代碼，可以寫進記錄。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // 各參數是否出現，彼此獨立
struct CallbackParams {
    state: bool,
    code: bool,
    error: bool,
    client_id: bool,
    /// 標準的錯誤代碼；其他內容一律不保留
    known_error: Option<&'static str>,
}

/// 授權端點可以回報的錯誤代碼：RFC 6749 §4.1.2.1 與 `OpenID Connect Core` §3.1.2.6。
const CALLBACK_ERRORS: [&str; 11] = [
    "access_denied",
    "invalid_request",
    "unauthorized_client",
    "unsupported_response_type",
    "invalid_scope",
    "server_error",
    "temporarily_unavailable",
    "interaction_required",
    "login_required",
    "account_selection_required",
    "consent_required",
];

impl CallbackParams {
    /// 登入頁回報的錯誤對應的失敗說明。
    fn failure(self) -> &'static str {
        match self.known_error {
            Some("access_denied" | "consent_required") => LOGIN_DENIED,
            _ => LOGIN_PAGE_ERROR,
        }
    }
}

/// 解析回呼 HTTP 請求（只看請求行）；`state` 不符者一律不採用。
fn parse_callback(request: &str, expected_path: &str, expected_state: &str) -> CallbackOutcome {
    let mut parts = request.lines().next().unwrap_or("").split(' ');
    let (Some("GET"), Some(target)) = (parts.next(), parts.next()) else {
        return CallbackOutcome::Ignore;
    };
    let (call_path, query) = target.split_once('?').unwrap_or((target, ""));
    if call_path != expected_path {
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
    let (state, code, error) = (lookup("state"), lookup("code"), lookup("error"));
    let client_id = lookup("client_id").filter(|id| !id.is_empty());
    let params = CallbackParams {
        state: state.is_some(),
        code: code.is_some(),
        error: error.is_some(),
        client_id: client_id.is_some(),
        known_error: error
            .as_deref()
            .and_then(|text| CALLBACK_ERRORS.into_iter().find(|known| *known == text)),
    };
    // 本機的任何網頁都能送出這種請求：`state` 不符就不能影響登入
    if state.as_deref() != Some(expected_state) {
        return CallbackOutcome::Stray(params);
    }
    if params.error {
        return CallbackOutcome::Denied(params);
    }
    match code {
        Some(code) if !code.is_empty() && code.len() <= MAX_CODE_LEN => CallbackOutcome::Code {
            code,
            client_id,
            issuer: lookup("iss").filter(|iss| !iss.is_empty()),
        },
        _ => CallbackOutcome::Stray(params),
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

/// 瀏覽器分頁上的 `(HTTP 狀態, 說明)`；只有固定文字，不重複請求裡的任何內容。
fn callback_page(outcome: &CallbackOutcome) -> (&'static str, &'static str) {
    match outcome {
        CallbackOutcome::Code { .. } => (
            "200 OK",
            "已收到授權，DeskKit 正在完成登入。可以關閉這個分頁，回到 DeskKit 查看結果。",
        ),
        CallbackOutcome::Denied(params) if params.failure() == LOGIN_DENIED => (
            "200 OK",
            "沒有同意授權，登入沒有完成。可以關閉這個分頁；要再試一次，請回到 DeskKit 重新登入。",
        ),
        CallbackOutcome::Denied(_) => (
            "200 OK",
            "登入服務回報錯誤，登入沒有完成。可以關閉這個分頁，稍後回到 DeskKit 重新登入。",
        ),
        CallbackOutcome::Stray(params) if params.error => (
            "400 Bad Request",
            "登入服務回報沒有完成授權。請回到 DeskKit，按「重新開啟登入頁」再試一次，或按「取消」。",
        ),
        CallbackOutcome::Stray(params) if params.code => (
            "400 Bad Request",
            "這個分頁不屬於目前的登入，沒有採用。請使用最新開啟的登入頁，或回到 DeskKit 按「重新開啟登入頁」。",
        ),
        CallbackOutcome::Stray(_) => (
            "400 Bad Request",
            "登入服務沒有帶回登入結果。請回到 DeskKit，按「重新開啟登入頁」再試一次，或按「取消」。",
        ),
        CallbackOutcome::Ignore => ("404 Not Found", "找不到頁面。"),
    }
}

/// 一條還沒送完請求的回呼連線。瀏覽器會預先連線卻不送內容，也可能把請求分成好幾段。
struct CallbackConnection {
    stream: TcpStream,
    data: Vec<u8>,
    /// 最近一次收到內容（或剛連線）的時間
    active: Instant,
}

/// 讀取一次之後的狀況。
enum CallbackRead {
    /// 還沒送完
    Partial,
    /// 可以解析
    Ready,
    /// 沒有可用的內容就結束了
    Gone,
}

impl CallbackConnection {
    fn new(stream: TcpStream) -> Option<Self> {
        stream.set_nonblocking(true).ok()?;
        Some(Self {
            stream,
            data: Vec::new(),
            active: Instant::now(),
        })
    }

    /// 讀取目前收到的內容，不等待。
    fn read(&mut self) -> CallbackRead {
        let mut chunk = [0u8; 4096];
        loop {
            if self.data.len() >= MAX_REQUEST_BYTES
                || self.data.windows(4).any(|w| w == b"\r\n\r\n")
            {
                return CallbackRead::Ready;
            }
            match self.stream.read(&mut chunk) {
                Ok(0) => return self.ended(),
                Ok(n) => {
                    self.data.extend_from_slice(chunk.get(..n).unwrap_or(&[]));
                    self.active = Instant::now();
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => {}
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    let limit = if self.data.is_empty() {
                        CALLBACK_IDLE_TIMEOUT
                    } else {
                        CALLBACK_IO_TIMEOUT
                    };
                    if self.active.elapsed() < limit {
                        return CallbackRead::Partial;
                    }
                    return self.ended();
                }
                Err(_) => return self.ended(),
            }
        }
    }

    /// 不會再有內容：請求行完整才解析，否則授權碼可能只有一半。
    fn ended(&self) -> CallbackRead {
        if self.data.contains(&b'\n') {
            CallbackRead::Ready
        } else {
            CallbackRead::Gone
        }
    }

    fn answer(mut self, wait: &CallbackWait<'_>) -> CallbackOutcome {
        let request = String::from_utf8_lossy(&self.data);
        let outcome = parse_callback(&request, wait.path, wait.state);
        let _ = self.stream.set_nonblocking(false);
        let _ = self.stream.set_write_timeout(Some(CALLBACK_IO_TIMEOUT));
        let (status, message) = callback_page(&outcome);
        respond(&mut self.stream, status, message);
        outcome
    }
}

/// 等待一次授權回呼需要的條件。
struct CallbackWait<'a> {
    /// 服務識別碼（只用於記錄）
    service: &'a str,
    path: &'a str,
    state: &'a str,
    timeout: Duration,
    cancel: &'a AtomicBool,
    /// 使用者重新開啟了登入頁：重新計算等待時間
    reopened: &'a AtomicBool,
}

/// 在 loopback 監聽端等待授權回呼，直到取得授權碼、被拒絕、取消或逾時。
///
/// 全部連線輪流處理，沒有一條會擋住其他連線或取消。
fn wait_for_callback(
    listeners: &[TcpListener],
    wait: &CallbackWait<'_>,
) -> Result<CallbackOutcome, String> {
    for listener in listeners {
        listener
            .set_nonblocking(true)
            .map_err(|_| "無法啟動本機回呼監聽".to_string())?;
    }
    let started = Instant::now();
    let mut deadline = started + wait.timeout;
    let mut logs_left = MAX_CALLBACK_LOGS;
    let mut open: Vec<CallbackConnection> = Vec::new();
    loop {
        if wait.cancel.load(Ordering::SeqCst) {
            return Err(LOGIN_CANCELLED.to_string());
        }
        if wait.reopened.swap(false, Ordering::SeqCst) {
            deadline = Instant::now() + wait.timeout;
        }
        if Instant::now() >= deadline {
            return Err(LOGIN_TIMED_OUT.to_string());
        }
        for listener in listeners {
            match listener.accept() {
                Ok((stream, peer)) if peer.ip().is_loopback() => {
                    if open.len() >= MAX_CALLBACK_CONNECTIONS {
                        open.remove(0);
                    }
                    open.extend(CallbackConnection::new(stream));
                }
                Ok(_) => {}
                // 對方在接受之前就放棄了那條連線：監聽端仍然可用
                Err(err)
                    if matches!(
                        err.kind(),
                        ErrorKind::WouldBlock
                            | ErrorKind::ConnectionReset
                            | ErrorKind::ConnectionAborted
                            | ErrorKind::Interrupted
                    ) => {}
                Err(_) => return Err("本機回呼監聽中斷".to_string()),
            }
        }
        for mut connection in std::mem::take(&mut open) {
            match connection.read() {
                CallbackRead::Partial => open.push(connection),
                CallbackRead::Gone => {}
                CallbackRead::Ready => {
                    let outcome = connection.answer(wait);
                    log_callback(wait.service, started, &outcome, &mut logs_left);
                    match outcome {
                        CallbackOutcome::Code { .. } => return Ok(outcome),
                        CallbackOutcome::Denied(params) => {
                            return Err(params.failure().to_string());
                        }
                        CallbackOutcome::Stray(_) => crate::accounts::ai_page_error(),
                        CallbackOutcome::Ignore => {}
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(if open.is_empty() { 60 } else { 15 }));
    }
}

/// 記錄收到的回呼：只有參數的有無、經過時間與標準的錯誤代碼，沒有任何內容。
fn log_callback(service: &str, started: Instant, outcome: &CallbackOutcome, left: &mut u32) {
    let seconds = started.elapsed().as_secs();
    let (params, message) = match outcome {
        CallbackOutcome::Ignore => return,
        CallbackOutcome::Code { .. } => {
            tracing::info!(service, seconds, "收到授權，開始換取登入資料");
            return;
        }
        CallbackOutcome::Denied(params) => (params, "登入頁回報錯誤"),
        CallbackOutcome::Stray(params) => (params, "收到回呼但不屬於這次登入，繼續等待"),
    };
    if *left == 0 {
        return;
    }
    *left -= 1;
    tracing::warn!(
        service,
        seconds,
        has_state = params.state,
        has_code = params.code,
        has_error = params.error,
        has_client_id = params.client_id,
        error = params.known_error.unwrap_or("-"),
        "{message}"
    );
}

/// 由系統選擇連接埠時，同一個埠的 `IPv6` 被別的程式占用就換一個，最多試幾次。
const MAX_PORT_TRIES: u32 = 10;

/// 監聽 loopback：回傳監聽端與埠號；`port` 為 `None` 時由系統選擇。
///
/// 回呼網址是 `localhost` 時瀏覽器可能先連 IPv6，因此同一埠也監聽 `[::1]`。
fn bind_loopback(port: Option<u16>) -> Result<(Vec<TcpListener>, u16), String> {
    bind_loopback_with(port, &|port| TcpListener::bind(("::1", port)))
}

fn bind_loopback_with(
    port: Option<u16>,
    bind_v6: &dyn Fn(u16) -> std::io::Result<TcpListener>,
) -> Result<(Vec<TcpListener>, u16), String> {
    let failed = |_| "無法在本機開啟回呼連接埠".to_string();
    let mut tries = 0;
    loop {
        tries += 1;
        let v4 = TcpListener::bind(("127.0.0.1", port.unwrap_or(0))).map_err(failed)?;
        let bound = v4.local_addr().map_err(failed)?.port();
        match bind_v6(bound) {
            Ok(v6) => return Ok((vec![v4, v6], bound)),
            // 別的程式占用了這個埠的 IPv6：`localhost` 的回呼會送到那裡去，換一個埠
            Err(err)
                if port.is_none()
                    && tries < MAX_PORT_TRIES
                    && matches!(
                        err.kind(),
                        ErrorKind::AddrInUse | ErrorKind::PermissionDenied
                    ) => {}
            // 這台電腦沒有 IPv6：瀏覽器會改用 IPv4
            Err(_) => return Ok((vec![v4], bound)),
        }
    }
}

/// 以預設瀏覽器開啟登入頁，並讓帳號清單知道可以重新開啟它。
/// 以預設瀏覽器開啟說明或建立金鑰的頁面（不是登入）。
pub(crate) fn open_page(url: &str) -> Result<(), String> {
    calendar_sys::open_in_browser(url)
}

/// 開啟登入頁。
fn open_login_page(url: &str) -> Result<(), String> {
    // 準備期間使用者已經改登入別的服務：不再開啟這一頁
    if LOGIN_CANCEL.load(Ordering::SeqCst) {
        return Err(LOGIN_CANCELLED.to_string());
    }
    calendar_sys::open_in_browser(url)?;
    crate::accounts::ai_page_opened(url);
    Ok(())
}

/// 再開啟一次同一個登入頁；同一次登入的每一個分頁都有效。
pub(crate) fn reopen_page(url: String, failed: impl FnOnce(&'static str) + Send + 'static) {
    LOGIN_REOPENED.store(true, Ordering::SeqCst);
    spawn_job("ai-reopen", move || {
        if let Err(error) = calendar_sys::open_in_browser(&url) {
            tracing::warn!(%error, "登入頁沒有重新開啟");
            failed(shown_reason(&error));
        }
    });
}

/// 等待這次登入的回呼。
fn wait_for_sign_in(
    service: &str,
    listeners: &[TcpListener],
    path: &str,
    state: &str,
) -> Result<CallbackOutcome, String> {
    let outcome = wait_for_callback(
        listeners,
        &CallbackWait {
            service,
            path,
            state,
            timeout: CALLBACK_TIMEOUT,
            cancel: &LOGIN_CANCEL,
            reopened: &LOGIN_REOPENED,
        },
    )?;
    crate::accounts::ai_finishing();
    Ok(outcome)
}

/// 執行登入流程：先開本機監聽、再開預設瀏覽器，阻塞至回呼、被拒或逾時。
fn run_login(provider: Provider, data_dir: &Path) -> Result<(), String> {
    let (listeners, port) = bind_loopback(None)?;
    // 開瀏覽器之前就記下：等待期間使用者登出的話，換到的權杖不保存
    let id = match provider {
        Provider::Codex => "codex",
        Provider::Claude => "claude",
        Provider::Gemini => "gemini",
        Provider::OpenRouter => "openrouter",
    };
    let claim = ai::begin(id, data_dir)?;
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
    open_login_page(&url)?;
    let callback = wait_for_sign_in(id, &listeners, provider.callback_path(), &state)?;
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
                let credential = ai::codex::exchange(
                    &ai::Link::online(ai::codex::HOSTS),
                    &code,
                    &verifier,
                    &redirect_uri,
                    &client_id,
                    &nonce,
                    existing.as_ref(),
                )?;
                ai::keep(claim, id, &credential, None)
            }
            Provider::Claude => {
                let link = ai::Link::online(ai::claude::HOSTS);
                let credential = ai::claude::exchange(&link, &code, &verifier, &redirect_uri)?;
                ai::keep(claim, id, &credential, None)
            }
            Provider::Gemini => {
                let link = ai::Link::online(ai::antigravity::HOSTS);
                let (credential, trouble) =
                    ai::antigravity::exchange(&link, &code, &verifier, &redirect_uri)?;
                ai::keep(claim, id, &credential, trouble.as_ref())
            }
            Provider::OpenRouter => {
                let link = ai::Link::online(ai::openrouter::HOSTS);
                let credential = ai::openrouter::exchange(&link, &code, &verifier)?;
                ai::keep(claim, id, &credential, None)
            }
        },
        CallbackOutcome::Denied(_) | CallbackOutcome::Stray(_) | CallbackOutcome::Ignore => {
            Err(LOGIN_DENIED.to_string())
        }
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

/// 指定供應商是否已連結：本機存有憑證（只看有沒有），或使用者選擇了從官方程式讀取。
pub(crate) fn has_credential(provider: &str, data_dir: &Path) -> bool {
    sign_in_saved(provider, data_dir)
        || known_provider(provider).is_some_and(|p| ai::local::enabled(p, data_dir))
}

/// 用量快取裡指定供應商最近一次抓取的結果。
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct LastFetch {
    /// `ok`、`error` 或 `signed_out`；沒有抓取過時為空字串
    pub(crate) status: String,
    error: String,
}

impl LastFetch {
    /// 沒有連結，或沒有任何紀錄。
    fn is_signed_out(&self) -> bool {
        matches!(self.status.as_str(), "" | "signed_out")
    }

    pub(crate) fn of(provider: &str, data_dir: &Path) -> Self {
        let cache = std::fs::read_to_string(data_dir.join(CACHE_FILE))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let text = |suffix: &str| {
            cache
                .as_ref()
                .and_then(|c| c.get(format!("{provider}_{suffix}"))?.as_str())
                .unwrap_or_default()
                .to_string()
        };
        Self {
            status: text("status"),
            error: text("error"),
        }
    }

    /// 登入有效，但服務不肯提供用量（拒絕或限流）：要顯示的原因。
    pub(crate) fn usage_denied(&self) -> Option<&'static str> {
        if self.status != "error" {
            return None;
        }
        if self.error.starts_with(REFUSED) {
            Some("服務拒絕了 DeskKit 的連線")
        } else if self.error.starts_with(RATE_LIMITED) {
            Some("服務說要求太頻繁，稍後會再試")
        } else if self.error == OPENROUTER_NO_CREDITS {
            Some(OPENROUTER_NO_CREDITS)
        } else {
            None
        }
    }

    /// 官方程式沒有順利讀到用量的原因。
    pub(crate) fn local_fault(&self, provider: &str) -> Option<LocalFault> {
        ai::local::known_trouble(provider, &self.error).filter(|_| self.status == "error")
    }

    /// 上一次結果的說明文字（呼叫端先以 [`Self::local_fault`] 確認是認得的文字）。
    pub(crate) fn text(&self) -> &str {
        &self.error
    }
}

/// 有沒有任何服務從這台電腦上的官方程式讀取。
pub(crate) fn uses_local_programs(data_dir: &Path) -> bool {
    ai::local::any_enabled(data_dir)
}

pub(crate) use ai::diagnostics::{keeps_failing, report as diagnostics_report};
pub(crate) use ai::local::{
    Trouble as LocalFault, search as find_local_programs, set_place as set_local_program,
};

/// 在終端機執行官方程式自己的登入；回傳是否已開啟。
pub(crate) fn open_local_sign_in(provider: &str, data_dir: &Path) -> bool {
    ai::local::program(provider).is_some_and(|p| ai::local::open_sign_in(p, data_dir))
}

/// 快取中這個服務的數字是什麼時候的（Unix 秒）；舊版寫入的快取沒有這一項。
fn read_at(provider: &str, data_dir: &Path) -> Option<u64> {
    let raw = std::fs::read_to_string(data_dir.join(CACHE_FILE)).ok()?;
    let cache: Value = serde_json::from_str(&raw).ok()?;
    cache.get(format!("{provider}_read_at"))?.as_u64()
}

/// 快取中的數字是從狀態列取得時，取得的時間（當地時間）。
pub(crate) fn captured_text(provider: &str, data_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(data_dir.join(CACHE_FILE)).ok()?;
    let cache: Value = serde_json::from_str(&raw).ok()?;
    let at = cache.get(format!("{provider}_captured_at"))?.as_u64()?;
    Some(ai::status_line::clock_text(at))
}

pub(crate) use ai::status_line;

/// 快取中這個服務的用量，寫成一行（最多兩個時段，取第一個模型群組）；沒有時為 `None`。
pub(crate) fn usage_line(provider: &str, data_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(data_dir.join(CACHE_FILE)).ok()?;
    let cache: Value = serde_json::from_str(&raw).ok()?;
    let cache = cache.as_object()?;
    if cache.get(&format!("{provider}_status"))?.as_str() != Some("ok") {
        return None;
    }
    let mut quotas = cached_quotas(cache, provider);
    // 另一種幣別的餘額：和總額並列
    let main = quotas.iter().find_map(|q| match q.window {
        Window::Balance { unit, .. } => Some(unit),
        _ => None,
    });
    let other = quotas.iter().find_map(|q| match q.window {
        Window::Part { hundredths, unit } if main.is_some_and(|m| m != unit) => {
            Some(format!("{} {}", q.group, amount_text(hundredths, unit)))
        }
        _ => None,
    });
    let group = quotas.first()?.group.clone();
    quotas.retain(|q| q.group == group);
    let name = |window: Window| {
        Some(match window {
            Window::Credits => "額度",
            Window::Seconds(FIVE_HOURS) => "5 小時",
            Window::Seconds(ONE_WEEK) => "每週",
            Window::Seconds(ONE_DAY) => "每天",
            Window::Seconds(seconds) if seconds >= 28 * ONE_DAY => "每月",
            _ => return None,
        })
    };
    let parts: Vec<String> = quotas
        .iter()
        .filter_map(|q| {
            if let Window::Balance { hundredths, unit } = q.window {
                return Some(format!("餘額 {}", amount_text(hundredths, unit)));
            }
            Some(format!(
                "{}剩 {}%",
                name(q.window)?,
                100_u8.saturating_sub(q.used)
            ))
        })
        .take(2)
        .chain(other)
        .collect();
    let space = if group.is_empty() { "" } else { " " };
    (!parts.is_empty()).then(|| format!("{group}{space}{}", parts.join("，")))
}

/// `$12.50`、`¥1,250.00`、`1,250 點`。
fn amount_text(hundredths: u64, unit: Unit) -> String {
    let digits = (hundredths / 100).to_string();
    let mut whole = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at) % 3 == 0 {
            whole.push(',');
        }
        whole.push(digit);
    }
    match (unit, hundredths % 100) {
        (Unit::Usd, cents) => format!("${whole}.{cents:02}"),
        (Unit::Cny, cents) => format!("¥{whole}.{cents:02}"),
        (Unit::Points, 0) => format!("{whole} 點"),
        (Unit::Points, cents) => format!("{whole}.{cents:02} 點"),
    }
}

/// 以使用者貼上的金鑰連結。
pub(crate) fn takes_key(provider: &str) -> bool {
    ai::takes_key(provider)
}

/// 可以改用的官方程式與使用者的選擇。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalSource {
    /// 程式名稱
    pub name: &'static str,
    /// 這台電腦上找得到
    pub found: bool,
    /// 使用者選擇了從它讀取
    pub enabled: bool,
}

pub(crate) fn local_source(provider: &str, data_dir: &Path) -> Option<LocalSource> {
    let program = ai::local::program(provider)?;
    Some(LocalSource {
        name: program.name,
        found: ai::local::last_found(program, data_dir).is_some(),
        enabled: ai::local::enabled(provider, data_dir),
    })
}

/// 使用者選擇從官方程式讀取時，那個程式的名稱。
pub(crate) fn local_program_in_use(provider: &str, data_dir: &Path) -> Option<&'static str> {
    let program = ai::local::program(provider)?;
    ai::local::enabled(provider, data_dir).then_some(program.name)
}

/// 本機是否存有瀏覽器登入的憑證（不看用量從哪裡讀取）。
pub(crate) fn sign_in_saved(provider: &str, data_dir: &Path) -> bool {
    known_provider(provider)
        .is_some_and(|p| secret_store::load(data_dir, &format!("ai-{p}")).is_some())
}

pub(crate) fn is_quiet_text(text: &str) -> bool {
    ai::local::is_quiet_text(text)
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
        let balance = |hundredths, unit| Window::Balance { hundredths, unit };
        let quotas = vec![
            Quota::plain(Window::Rolling, 42, Some(9)),
            Quota::plain(balance(1_425, Unit::Usd), 0, None),
            Quota::plain(balance(125_000, Unit::Points), 0, None),
            Quota::plain(balance(11_000, Unit::Cny), 0, None),
        ];
        let snapshot = UsageSnapshot::new(None, quotas).expect("snapshot");
        update_cache(&dir, "kilo", &FetchOutcome::Ok(snapshot), None).unwrap();
        let read = || std::fs::read_to_string(dir.join(CACHE_FILE)).unwrap();
        let wire = build_live_state(&read(), "ok");
        assert!(
            wire.ends_with(
                "|kilo;ok;;,rolling,42,9;,balance,,,14.25,usd;,balance,,,1250.00,points;,balance,,,110.00,cny"
            ),
            "{wire}"
        );
        assert!(!wire.contains("kimi"));
        assert_eq!(amount_text(123_456, Unit::Cny), "¥1,234.56");
        assert_eq!(amount_text(125_000, Unit::Points), "1,250 點");
        // 0.11.0 之前寫入的格式
        let old = r#"{"kilo_status":"ok","kilo_quotas":[
            {"window":"balance","hundredths":1425,"dollars":true},
            {"window":"balance","hundredths":100,"dollars":false}]}"#;
        let wire = build_live_state(old, "ok");
        assert!(wire.ends_with(";,balance,,,14.25,usd;,balance,,,1.00,points"));
        // 限流等待中：快取完全不動
        let before = read();
        update_cache(&dir, "kilo", &FetchOutcome::Later, None).unwrap();
        assert_eq!(read(), before);
        update_cache(&dir, "kilo", &FetchOutcome::SignedOut, None).unwrap();
        assert!(build_live_state(&read(), "ok").ends_with("|kilo;signed_out;"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 小工具送出的動作：是否由本模組處理。
    fn handle(path: &str, ctx: &ActionContext<'_>, tx: &Sender<LiveUpdate>) -> bool {
        super::handle(path, ctx, tx, false) != Handled::NotMine
    }

    static NEVER: AtomicBool = AtomicBool::new(false);

    fn waiting(timeout: Duration) -> CallbackWait<'static> {
        CallbackWait {
            service: "test",
            path: "/callback",
            state: "good",
            timeout,
            cancel: &NEVER,
            reopened: &NEVER,
        }
    }

    /// 送出一個請求並讀回整頁回應；`pieces` 之間各停一下。
    fn visit(address: std::net::SocketAddr, pieces: &[&str]) -> String {
        let mut stream = TcpStream::connect(address).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("timeout");
        for piece in pieces {
            stream.write_all(piece.as_bytes()).expect("send");
            std::thread::sleep(Duration::from_millis(80));
        }
        let mut page = String::new();
        let _ = stream.read_to_string(&mut page);
        page
    }

    fn get(address: std::net::SocketAddr, target: &str) -> String {
        visit(
            address,
            &[&format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n")],
        )
    }

    /// 沒有 `state` 的錯誤（例如 `OpenRouter` 按「拒絕」）、舊分頁與雜訊都說明情況、不結束登入；
    /// 預先連線與分段送出的請求不影響結果。
    #[test]
    fn stray_callbacks_are_explained_and_do_not_end_the_sign_in() {
        let (listeners, port) = bind_loopback(None).expect("bind");
        let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let browser = std::thread::spawn(move || {
            // 預先連線：不送任何內容，一直開著
            let idle: Vec<TcpStream> = (0..3)
                .map(|_| TcpStream::connect(address).expect("connect"))
                .collect();
            let started = Instant::now();
            let denied = get(address, "/callback?error=access_denied");
            assert!(denied.starts_with("HTTP/1.1 400") && denied.contains("沒有完成授權"));
            let evil = get(address, "/callback?error=%3Cscript%3Exyz&state=bad");
            assert!(evil.contains("沒有完成授權") && !evil.contains("xyz"));
            assert!(get(address, "/callback?code=old&state=old").contains("不屬於目前的登入"));
            assert!(get(address, "/callback").contains("沒有帶回登入結果"));
            assert!(get(address, "/favicon.ico").starts_with("HTTP/1.1 404"));
            // 分成好幾段，另外附上很長的 Cookie
            let cookie = format!("Cookie: a={}\r\n\r\n", "c".repeat(20_000));
            let page = visit(
                address,
                &[
                    "GET /callback?code=ab",
                    "cd&state=go",
                    "od HTTP/1.1\r\n",
                    &cookie,
                ],
            );
            assert!(page.starts_with("HTTP/1.1 200") && page.contains("已收到授權"));
            drop(idle);
            started.elapsed()
        });
        let outcome = wait_for_callback(&listeners, &waiting(Duration::from_secs(30)));
        assert_eq!(
            outcome,
            Ok(CallbackOutcome::Code {
                code: "abcd".to_string(),
                client_id: None,
                issuer: None,
            })
        );
        // 沒有一條連線被預先連線擋住（以前每條要等 3 秒）
        assert!(browser.join().expect("browser") < Duration::from_secs(3));
    }

    /// `state` 正確的錯誤立刻結束，並分得出是不同意還是服務出錯。
    #[test]
    fn a_verified_error_ends_the_sign_in_with_its_reason() {
        for (error, expected) in [
            ("access_denied", LOGIN_DENIED),
            ("server_error", LOGIN_PAGE_ERROR),
            ("something-else", LOGIN_PAGE_ERROR),
        ] {
            let (listeners, port) = bind_loopback(None).expect("bind");
            let browser = std::thread::spawn(move || {
                get(
                    std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                    &format!("/callback?error={error}&state=good"),
                )
            });
            let result = wait_for_callback(&listeners, &waiting(Duration::from_secs(20)));
            assert_eq!(result.err().as_deref(), Some(expected));
            assert!(browser.join().expect("browser").contains("沒有完成"));
        }
    }

    #[test]
    fn reopening_the_page_restarts_the_clock() {
        let (listeners, _) = bind_loopback(None).expect("bind");
        let reopened = AtomicBool::new(false);
        let timeout = Duration::from_millis(600);
        let started = Instant::now();
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(400));
                reopened.store(true, Ordering::SeqCst);
            });
            wait_for_callback(
                &listeners,
                &CallbackWait {
                    reopened: &reopened,
                    ..waiting(timeout)
                },
            )
        });
        assert_eq!(result.err().as_deref(), Some(LOGIN_TIMED_OUT));
        assert!(started.elapsed() >= Duration::from_millis(1000));
    }

    /// `localhost` 可能是 IPv6：同一埠被別的程式占用時換一個埠，沒有 `IPv6` 時照常使用 `IPv4`。
    #[test]
    fn a_port_whose_ipv6_side_is_taken_is_not_used() {
        let calls = std::cell::Cell::new(0);
        let taken_twice = |_| {
            calls.set(calls.get() + 1);
            if calls.get() < 3 {
                Err(ErrorKind::AddrInUse.into())
            } else {
                TcpListener::bind(("127.0.0.1", 0))
            }
        };
        let (listeners, _) = bind_loopback_with(None, &taken_twice).expect("bind");
        assert_eq!((listeners.len(), calls.get()), (2, 3));
        let without = |_| Err(ErrorKind::AddrNotAvailable.into());
        assert_eq!(bind_loopback_with(None, &without).expect("bind").0.len(), 1);
        // 指定的埠不能換；被占用時說明原因
        let (_held, port) = bind_loopback(None).expect("bind");
        assert!(bind_loopback(Some(port)).is_err());
    }

    /// 顯示的原因只有固定文字：狀態碼、代碼與伺服器的內容都不會出現。
    #[test]
    fn shown_reasons_are_plain_and_never_repeat_the_error() {
        for (error, part) in [
            (LOGIN_TIMED_OUT, "太久沒有收到"),
            (LOGIN_DENIED, "沒有同意"),
            (LOGIN_NO_USAGE_SCOPE, "無法讀取用量"),
            ("服務拒絕了 DeskKit 的連線（invalid_client）", "拒絕了"),
            ("登入伺服器回報 invalid_request", "沒有接受"),
            ("HTTP 503", "暫時無法使用"),
            ("傳送請求失敗: 0x80072EE7", "檢查網路"),
            ("登入資料無法保存：os error 112", "磁碟空間"),
            ("token=SECRET", "登入沒有完成，請再試一次"),
        ] {
            let shown = shown_reason(error);
            assert!(shown.contains(part), "{error} → {shown}");
            for raw in ["invalid_", "HTTP", "0x", "os error", "SECRET", "123"] {
                assert!(!shown.contains(raw), "{shown}");
            }
        }
        for (start, _) in LOGIN_REASONS {
            assert_ne!(shown_reason(start), shown_reason(""), "{start}");
        }
    }

    #[test]
    fn waiting_for_the_browser_can_be_cancelled() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        let result = wait_for_callback(
            &[listener],
            &CallbackWait {
                cancel: &AtomicBool::new(true),
                ..waiting(Duration::from_secs(20))
            },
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
        // 服務拒絕連線：只帶出這個狀態，不帶代碼
        let refused = format!(
            r#"{{"claude_status": "error", "claude_error": "{REFUSED}（invalid_client）",
                "codex_status": "error", "codex_error": "HTTP 503"}}"#
        );
        assert_eq!(
            build_live_state(&refused, "ok"),
            "v2|ok||gemini;unknown;|claude;refused;|codex;error;|openrouter;unknown;"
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
        update_cache(&dir, "claude", &FetchOutcome::Err("離線".to_string()), None).unwrap();
        let wire = build_live_state(&read(), "failed");
        assert!(wire.starts_with("v2|failed|5|"), "{wire}");
        assert!(wire.contains("|claude;error;;,18000,3,|"), "{wire}");

        let snapshot = UsageSnapshot {
            plan: Some("ChatGPT Free".to_string()),
            quotas: vec![Quota::plain(Window::Seconds(2_592_000), 40, Some(77))],
        };
        update_cache(&dir, "codex", &FetchOutcome::Ok(snapshot), None).unwrap();
        update_cache(&dir, "codex", &FetchOutcome::Err("離線".to_string()), None).unwrap();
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
        update_cache(&dir, "claude", &FetchOutcome::Ok(weekly), None).unwrap();
        let cache: Value = serde_json::from_str(&read()).unwrap();
        assert_eq!(cache["claude_session"], 1);
        assert_eq!(cache["claude_weekly"], 2);
        assert_eq!(cache["claude_weekly_resets_at"], 9);
        assert_eq!(cache["note"], "keep");
        assert!(cache["updated_at"].as_u64().unwrap() > 5);

        update_cache(&dir, "codex", &FetchOutcome::SignedOut, None).unwrap();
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
        let _serial = JOB_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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

        // 別的工作正在進行：登入與更新不開始並說明是忙碌；登出立即完成，不排隊也不會不見
        let deadline = Instant::now() + Duration::from_secs(20);
        let busy = loop {
            if let Some(guard) = BusyGuard::acquire() {
                break guard;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        };
        secret_store::save(&dir, "ai-openrouter", r#"{"api_key":"fake"}"#).unwrap();
        let path = "ai/login?openrouter";
        assert!(BusyGuard::acquire().is_none());
        assert!(
            JOB_BUSY.load(Ordering::SeqCst),
            "沒佔用到的人不能釋放別人的"
        );
        // 前一次抓取結束時的「更新完成」已經送達，這裡不看
        while rx.try_recv().is_ok() {}
        assert_eq!(super::handle(path, &ctx, &tx, true), Handled::Busy);
        assert_eq!(super::handle("ai/fetch", &ctx, &tx, false), Handled::Busy);
        // 按了「立即更新」的小工具知道這次沒有連線
        let known = rx.try_recv().unwrap();
        assert_eq!(known.key, LIVE_KEY, "仍然給它已經讀到的用量");
        assert!(known.value.starts_with("v2|ok|"));
        let told = rx.try_recv().unwrap();
        assert_eq!(told.key, deskkit_common::refresh::RESULT_KEY);
        assert_eq!(Outcome::from_wire(&told.value), Some(Outcome::Busy));
        assert!(rx.try_recv().is_err());
        assert!(handle("ai/logout?openrouter", &ctx, &tx));
        let update = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(update.value.contains("|openrouter;signed_out;"));
        assert!(!has_credential("openrouter", &dir));
        // 進行中的抓取之後才寫入：不會再變回有用量
        let late = UsageSnapshot::new(None, vec![Quota::plain(Window::Credits, 3, None)]);
        record(&dir, "openrouter", &FetchOutcome::Ok(late.unwrap()));
        assert_eq!(LastFetch::of("openrouter", &dir).status, "signed_out");
        drop(busy);

        // 接著加到桌面的第二張卡片：一分鐘內不再抓取，但立刻拿到已經讀到的用量
        while rx.try_recv().is_ok() {}
        let second = ActionContext {
            instance_key: "com.deskkit.ai-usage#2",
            ..ctx
        };
        assert!(handle("ai/fetch", &second, &tx));
        let known = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(
            (known.widget_id.as_str(), known.key.as_str()),
            ("com.deskkit.ai-usage#2", LIVE_KEY)
        );
        assert!(known.value.contains("|codex;signed_out;"));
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
        // state 不符或缺少、沒有查詢字串：不採用；非 GET、路徑不符：與登入無關
        let stray = |state, code| {
            CallbackOutcome::Stray(CallbackParams {
                state,
                code,
                ..CallbackParams::default()
            })
        };
        assert_eq!(
            parse_callback(
                "GET /auth/callback?code=abc&state=other HTTP/1.1",
                "/auth/callback",
                "xyz"
            ),
            stray(true, true)
        );
        assert_eq!(
            parse_callback(
                "GET /auth/callback?code=abc HTTP/1.1",
                "/auth/callback",
                "xyz"
            ),
            stray(false, true)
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
            stray(false, false)
        );
        // 授權伺服器回報錯誤：拒絕
        assert_eq!(
            parse_callback(
                "GET /auth/callback?error=access_denied&state=xyz HTTP/1.1",
                "/auth/callback",
                "xyz"
            ),
            CallbackOutcome::Denied(CallbackParams {
                state: true,
                error: true,
                known_error: Some("access_denied"),
                ..CallbackParams::default()
            })
        );
        // 授權碼過長：不採用
        let long_code = "a".repeat(MAX_CODE_LEN + 1);
        assert_eq!(
            parse_callback(
                &format!("GET /auth/callback?code={long_code}&state=xyz HTTP/1.1"),
                "/auth/callback",
                "xyz"
            ),
            stray(true, true)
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
        let (at, rt, expires_at) = token_set_from_value(&value, now).unwrap();
        assert_eq!(at, "at");
        assert_eq!(rt, "rt");
        assert!((expires_at - now - 3600).abs() <= 5);
        // 超出合理範圍的 expires_in 退回一小時
        let odd = serde_json::json!({"access_token": "at", "refresh_token": "rt", "expires_in": 5});
        let (_, _, expires_at) = token_set_from_value(&odd, now).unwrap();
        assert!((expires_at - now - 3600).abs() <= 5);
        // 缺少 refresh_token：None
        assert!(token_set_from_value(&serde_json::json!({"access_token": "at"}), now).is_none());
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
        // 只要求 Code Assist 需要的範圍
        assert!(url.contains("scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fcloud-platform&"));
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
