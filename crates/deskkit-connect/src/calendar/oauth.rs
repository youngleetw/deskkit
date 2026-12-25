//! `OAuth` 2.0 授權碼流程 + PKCE：系統預設瀏覽器授權、`127.0.0.1` loopback 回呼與權杖保存。
//!
//! 安全原則：
//! - 用戶端 ID／密鑰在編譯時由環境變數提供（見 [`BUILT_IN`]），原始碼不含任何值；舊版使用者填過的值優先；
//! - refresh token 只經 [`secret_store`] 以 DPAPI 保存；access token 只留在行程記憶體；
//! - 授權碼、權杖與用戶端密鑰不進入記錄、錯誤訊息或任何回寫給小工具的內容；
//! - 回呼只接受 loopback 連線並驗證 `state`，逾時自動關閉監聽。
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::pkce::{base64url, code_challenge};
use crate::calendar_sys as winapi;
use crate::http::{self, HttpRequest, percent_encode};
use crate::secret_store::{self, Claim, CommitError, Missing};

/// 等待使用者在瀏覽器完成授權的時間上限。
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(180);
/// 回呼請求標頭讀取上限。
const MAX_REQUEST_BYTES: usize = 8 * 1024;

/// 支援的帳號供應商（行事曆與待辦清單共用同一組 `OAuth` 流程）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Provider {
    /// Google 日曆（`calendar.readonly`）
    Google,
    /// Microsoft 365 / Outlook（Microsoft Graph `Calendars.Read`）
    Microsoft,
    /// Google 待辦清單（`tasks` scope）
    GoogleTasks,
    /// Microsoft To Do（Microsoft Graph `Tasks.ReadWrite`）
    MicrosoftTodo,
}

impl Provider {
    /// 由動作參數（`google` / `microsoft`）解析供應商。
    pub(crate) fn from_arg(arg: &str) -> Option<Self> {
        match arg.trim() {
            "google" => Some(Self::Google),
            "microsoft" => Some(Self::Microsoft),
            _ => None,
        }
    }

    /// 顯示名稱。
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Google | Self::GoogleTasks => "Google",
            Self::Microsoft | Self::MicrosoftTodo => "Microsoft",
        }
    }

    /// 舊版（所有小工具共用一份）權杖的憑證名稱；只用於遷移給官方行事曆小工具。
    pub(crate) const fn legacy_secret_name(self) -> &'static str {
        match self {
            Self::Google => "calendar-google",
            Self::Microsoft => "calendar-microsoft",
            Self::GoogleTasks => "todo-google",
            Self::MicrosoftTodo => "todo-microsoft",
        }
    }

    /// 依小工具隔離的憑證名稱：`calendar-<供應商>--<編碼後的 widget-id>`。
    ///
    /// 編碼為單射（`.` → `_d`、`_` → `_u`，英數字與 `-` 不變），不同 ID 不會對應到同一個檔案；
    /// 含其他字元的 ID 回傳 `None`（視為未連結，也無法保存）。
    pub(crate) fn secret_name(self, widget_id: &str) -> Option<String> {
        Some(format!(
            "{}--{}",
            self.legacy_secret_name(),
            encode_widget_id_suffix(widget_id)?
        ))
    }
}

/// 將小工具 ID 編碼為憑證名稱後綴（單射：`.` → `_d`、`_` → `_u`，英數字與 `-` 不變）；
/// 含其他字元或空字串時回傳 `None`。行事曆權杖與待辦 iCloud 密碼共用。
pub(crate) fn encode_widget_id_suffix(widget_id: &str) -> Option<String> {
    if widget_id.is_empty() {
        return None;
    }
    let mut name = String::new();
    for ch in widget_id.chars() {
        match ch {
            c if c.is_ascii_alphanumeric() || c == '-' => name.push(c),
            '.' => name.push_str("_d"),
            '_' => name.push_str("_u"),
            _ => return None,
        }
    }
    Some(name)
}

impl Provider {
    const fn auth_endpoint(self) -> &'static str {
        match self {
            Self::Google | Self::GoogleTasks => "https://accounts.google.com/o/oauth2/v2/auth",
            Self::Microsoft | Self::MicrosoftTodo => {
                "https://login.microsoftonline.com/common/oauth2/v2.0/authorize"
            }
        }
    }

    const fn token_endpoint(self) -> (&'static str, &'static str) {
        match self {
            Self::Google | Self::GoogleTasks => ("oauth2.googleapis.com", "/token"),
            Self::Microsoft | Self::MicrosoftTodo => {
                ("login.microsoftonline.com", "/common/oauth2/v2.0/token")
            }
        }
    }

    const fn scope(self) -> &'static str {
        match self {
            Self::Google => "https://www.googleapis.com/auth/calendar.readonly",
            Self::Microsoft => "Calendars.Read offline_access",
            Self::GoogleTasks => "https://www.googleapis.com/auth/tasks",
            Self::MicrosoftTodo => "Tasks.ReadWrite offline_access",
        }
    }

    /// loopback 轉址 URI。Google 桌面應用接受任意埠的 `http://127.0.0.1`；Microsoft Entra
    /// 的「行動與桌面應用程式」平台需註冊 `http://localhost`（比對時忽略埠號）。
    fn redirect_uri(self, port: u16) -> String {
        match self {
            Self::Google | Self::GoogleTasks => format!("http://127.0.0.1:{port}"),
            Self::Microsoft | Self::MicrosoftTodo => format!("http://localhost:{port}"),
        }
    }
}

/// 編譯時提供的用戶端（全部可以沒有；沒有時就不提供該服務的登入）。
#[derive(Clone, Copy, Default)]
struct BuiltInClients {
    google_id: Option<&'static str>,
    google_secret: Option<&'static str>,
    microsoft_id: Option<&'static str>,
}

/// 這個版本內建的用戶端。值只存在發行者的建置環境，不可寫進版本庫（見 `docs/RELEASING.md`）。
const BUILT_IN: BuiltInClients = BuiltInClients {
    google_id: option_env!("DESKKIT_GOOGLE_CLIENT_ID"),
    google_secret: option_env!("DESKKIT_GOOGLE_CLIENT_SECRET"),
    microsoft_id: option_env!("DESKKIT_MS_CLIENT_ID"),
};

/// `OAuth` 用戶端設定（刻意不實作 `Debug`，避免密鑰被印出）。
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ClientConfig {
    client_id: String,
    client_secret: Option<String>,
}

fn clean_setting(config: &BTreeMap<String, String>, key: &str) -> Option<String> {
    clean_value(config.get(key)?)
}

fn clean_value(value: &str) -> Option<String> {
    let value = value.trim();
    let valid = !value.is_empty()
        && value.len() <= 256
        && value.chars().all(|c| c.is_ascii_graphic() && c != '"');
    valid.then(|| value.to_string())
}

/// 某供應商的用戶端：設定裡已有的值優先（舊的連結才能繼續更新），否則用內建的；
/// 都沒有時回傳可直接顯示的訊息。
pub(crate) fn client_config(
    provider: Provider,
    config: &BTreeMap<String, String>,
) -> Result<ClientConfig, String> {
    client_from(provider, config, BUILT_IN)
}

fn client_from(
    provider: Provider,
    config: &BTreeMap<String, String>,
    built_in: BuiltInClients,
) -> Result<ClientConfig, String> {
    match provider {
        Provider::Google | Provider::GoogleTasks => {
            // ID 與密鑰是一對：不可以一個取自設定、另一個取自內建
            let (client_id, client_secret) = clean_setting(config, "google_client_id")
                .zip(clean_setting(config, "google_client_secret"))
                .or_else(|| {
                    let id = built_in.google_id.and_then(clean_value)?;
                    Some((id, built_in.google_secret.and_then(clean_value)?))
                })
                .ok_or_else(|| "這個版本沒有提供 Google 登入".to_string())?;
            Ok(ClientConfig {
                client_id,
                client_secret: Some(client_secret),
            })
        }
        Provider::Microsoft | Provider::MicrosoftTodo => {
            let client_id = clean_setting(config, "ms_client_id")
                .or_else(|| built_in.microsoft_id.and_then(clean_value))
                .ok_or_else(|| "這個版本沒有提供 Microsoft 登入".to_string())?;
            Ok(ClientConfig {
                client_id,
                client_secret: None,
            })
        }
    }
}

/// 取得權杖失敗的原因（不含任何憑證內容）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AuthError {
    /// 尚未連結此帳號
    NotConnected,
    /// 授權已失效或用戶端設定不符，需要重新連結
    NeedsReconnect,
    /// 暫時性的網路或伺服器問題
    Unavailable,
}

/// 權杖端點回應（刻意不實作 `Debug`）。
#[derive(Clone, PartialEq, Eq)]
pub(super) struct TokenSet {
    pub(super) access_token: String,
    pub(super) refresh_token: Option<String>,
    pub(super) expires_in: u64,
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// 組出授權頁網址（授權碼流程 + PKCE `S256`）。
pub(super) fn build_auth_url(
    provider: Provider,
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
) -> String {
    let mut pairs = vec![
        ("client_id", client_id),
        ("response_type", "code"),
        ("redirect_uri", redirect_uri),
        ("scope", provider.scope()),
        ("state", state),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
    ];
    match provider {
        // offline + consent：確保每次連結都會發出 refresh token
        Provider::Google | Provider::GoogleTasks => {
            pairs.extend([("access_type", "offline"), ("prompt", "consent")]);
        }
        Provider::Microsoft | Provider::MicrosoftTodo => {
            pairs.extend([("response_mode", "query"), ("prompt", "select_account")]);
        }
    }
    format!("{}?{}", provider.auth_endpoint(), form_encode(&pairs))
}

/// 組出以授權碼換取權杖的表單本文。
pub(super) fn build_code_form(
    client: &ClientConfig,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> String {
    let mut pairs = vec![
        ("grant_type", "authorization_code"),
        ("client_id", client.client_id.as_str()),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
    ];
    if let Some(secret) = client.client_secret.as_deref() {
        pairs.push(("client_secret", secret));
    }
    form_encode(&pairs)
}

/// 組出以 refresh token 換新 access token 的表單本文。
pub(super) fn build_refresh_form(
    provider: Provider,
    client: &ClientConfig,
    refresh_token: &str,
) -> String {
    let mut pairs = vec![
        ("grant_type", "refresh_token"),
        ("client_id", client.client_id.as_str()),
        ("refresh_token", refresh_token),
    ];
    if let Some(secret) = client.client_secret.as_deref() {
        pairs.push(("client_secret", secret));
    }
    if matches!(provider, Provider::Microsoft | Provider::MicrosoftTodo) {
        pairs.push(("scope", provider.scope()));
    }
    form_encode(&pairs)
}

/// 解析權杖端點回應。失敗時只回報分類，不帶出回應內容。
pub(super) fn parse_token_response(status: u32, body: &str) -> Result<TokenSet, AuthError> {
    let json: serde_json::Value = serde_json::from_str(body).map_err(|_| AuthError::Unavailable)?;
    if !(200..300).contains(&status) {
        let code = json.get("error").and_then(|v| v.as_str()).unwrap_or("");
        let rejected = matches!(
            code,
            "invalid_grant" | "invalid_client" | "unauthorized_client" | "interaction_required"
        );
        return Err(if rejected {
            AuthError::NeedsReconnect
        } else {
            AuthError::Unavailable
        });
    }
    let access_token = json
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|t| !t.is_empty() && !t.contains(['\r', '\n']))
        .ok_or(AuthError::Unavailable)?
        .to_string();
    let refresh_token = json
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .filter(|t| !t.is_empty())
        .map(str::to_string);
    let expires_in = json
        .get("expires_in")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(3_600);
    Ok(TokenSet {
        access_token,
        refresh_token,
        expires_in,
    })
}

/// loopback 回呼請求的判定結果。
#[derive(Clone, PartialEq, Eq)]
pub(super) enum Callback {
    /// 取得授權碼（`state` 已驗證）
    Code(String),
    /// 授權伺服器回報錯誤（已清洗的錯誤代碼）
    Denied(String),
    /// 與本次授權無關的請求（例如 favicon 或 `state` 不符）
    Ignore,
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        let hex = (byte == b'%')
            .then(|| input.get(i + 1..i + 3))
            .flatten()
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        if let Some(decoded) = hex {
            out.push(decoded);
            i += 3;
        } else {
            out.push(if byte == b'+' { b' ' } else { byte });
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// 解析回呼 HTTP 請求（只看請求行）；`state` 不符者一律忽略。
pub(super) fn parse_callback(request: &str, expected_state: &str) -> Callback {
    let mut parts = request.lines().next().unwrap_or("").split(' ');
    let (Some("GET"), Some(target)) = (parts.next(), parts.next()) else {
        return Callback::Ignore;
    };
    let Some(query) = target.strip_prefix("/?") else {
        return Callback::Ignore;
    };
    let query = query.split('#').next().unwrap_or("");
    let lookup = |name: &str| {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(k, _)| *k == name)
            .map(|(_, v)| percent_decode(v))
    };
    let state_ok = lookup("state").is_some_and(|s| constant_time_eq(&s, expected_state));
    if !state_ok {
        return Callback::Ignore;
    }
    if let Some(error) = lookup("error") {
        let code: String = error
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(40)
            .collect();
        return Callback::Denied(code);
    }
    match lookup("code") {
        Some(code) if !code.is_empty() && code.len() <= 4_096 => Callback::Code(code),
        _ => Callback::Ignore,
    }
}

fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let body = format!(
        "<!doctype html><html lang=\"zh-Hant\"><meta charset=\"utf-8\"><title>DeskKit</title>\
         <body style=\"font-family:'Segoe UI',sans-serif;text-align:center;padding-top:18vh\">\
         <h2>DeskKit 行事曆</h2><p>{message}</p></body></html>"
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

fn handle_connection(mut stream: TcpStream, expected_state: &str) -> Callback {
    // Windows 上 accept 出來的 socket 會繼承監聽端的非阻塞模式，需明確改回阻塞 + 逾時。
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let outcome = parse_callback(&read_request_head(&mut stream), expected_state);
    match &outcome {
        Callback::Code(_) => respond(
            &mut stream,
            "200 OK",
            "授權完成，可以關閉這個分頁並回到桌面。",
        ),
        Callback::Denied(_) => respond(&mut stream, "200 OK", "授權未完成，請關閉這個分頁後重試。"),
        Callback::Ignore => respond(&mut stream, "404 Not Found", "找不到頁面。"),
    }
    outcome
}

/// 在 loopback 監聽端等待授權回呼，直到取得授權碼、被拒絕、逾時或 `cancel` 被設定。
pub(super) fn wait_for_callback(
    listeners: &[TcpListener],
    expected_state: &str,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<String, String> {
    for listener in listeners {
        listener
            .set_nonblocking(true)
            .map_err(|_| "無法啟動本機回呼監聽".to_string())?;
    }
    while Instant::now() < deadline {
        if cancel.load(Ordering::SeqCst) {
            return Err(FLOW_CANCELLED.to_string());
        }
        let mut idle = true;
        for listener in listeners {
            match listener.accept() {
                Ok((stream, peer)) => {
                    idle = false;
                    if !peer.ip().is_loopback() {
                        continue;
                    }
                    match handle_connection(stream, expected_state) {
                        Callback::Code(code) => return Ok(code),
                        Callback::Denied(_) => return Err("授權被拒絕或已取消".to_string()),
                        Callback::Ignore => {}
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
    Err("等待授權逾時，請重新連結".to_string())
}

struct CachedToken {
    /// 擁有此權杖的小工具 ID（權杖依小工具隔離，不跨小工具共用）
    widget_id: String,
    provider: Provider,
    client_id: String,
    access_token: String,
    expires_at: Instant,
}

static TOKEN_CACHE: Mutex<Vec<CachedToken>> = Mutex::new(Vec::new());
static FLOW_ACTIVE: AtomicBool = AtomicBool::new(false);

/// 使用者要求取消目前的授權流程（開始新的流程時清除）。
static FLOW_CANCEL: AtomicBool = AtomicBool::new(false);

/// 使用者取消授權時的結果文字。
pub(crate) const FLOW_CANCELLED: &str = "已取消登入";

/// 取消正在等待瀏覽器的授權流程（沒有流程時沒有作用）。
pub(crate) fn cancel_flow() {
    FLOW_CANCEL.store(true, Ordering::SeqCst);
}

fn cache_token(widget_id: &str, provider: Provider, client: &ClientConfig, tokens: &TokenSet) {
    let mut cache = TOKEN_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.retain(|entry| !(entry.provider == provider && entry.widget_id == widget_id));
    cache.push(CachedToken {
        widget_id: widget_id.to_string(),
        provider,
        client_id: client.client_id.clone(),
        access_token: tokens.access_token.clone(),
        expires_at: Instant::now() + Duration::from_secs(tokens.expires_in.clamp(60, 86_400)),
    });
}

fn cached_token(widget_id: &str, provider: Provider, client: &ClientConfig) -> Option<String> {
    let cache = TOKEN_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache
        .iter()
        .find(|entry| {
            entry.widget_id == widget_id
                && entry.provider == provider
                && entry.client_id == client.client_id
                && entry.expires_at > Instant::now() + Duration::from_secs(90)
        })
        .map(|entry| entry.access_token.clone())
}

pub(crate) fn clear_cached_token(widget_id: &str, provider: Provider) {
    TOKEN_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|entry| !(entry.provider == provider && entry.widget_id == widget_id));
}

fn post_form(host: &str, path: &str, form: &str) -> Result<(u32, String), AuthError> {
    let headers = [
        ("Content-Type", "application/x-www-form-urlencoded"),
        ("Accept", "application/json"),
    ];
    let request = HttpRequest {
        method: "POST",
        host,
        path,
        headers: &headers,
        body: Some(form.as_bytes()),
        max_body_bytes: 64 * 1024,
        cancel: None,
    };
    let response = http::send(&request).map_err(|_| AuthError::Unavailable)?;
    Ok((response.status, response.body))
}

/// 舊版所有小工具共用一份權杖；只有官方行事曆小工具（當時唯一會連結帳號者）會接手它。
pub(crate) const LEGACY_TOKEN_OWNER: &str = "com.deskkit.calendar";

/// 把舊版共用權杖搬到官方行事曆小工具自己的憑證名稱下（只執行一次；其他小工具不會取得）。
pub(crate) fn adopt_legacy_token(widget_id: &str, provider: Provider, data_dir: &Path) {
    if widget_id != LEGACY_TOKEN_OWNER {
        return;
    }
    let Some(name) = provider.secret_name(widget_id) else {
        return;
    };
    let Some(mut claim) = Claim::begin(data_dir, &name) else {
        return;
    };
    let Some(legacy) = secret_store::load(data_dir, provider.legacy_secret_name()) else {
        return;
    };
    let adopted = match Claim::open(data_dir, &name) {
        Ok(_) => true,
        // 自己的權杖還在，只是現在讀不到：不能用舊的蓋掉，下次再處理
        Err(Missing::Unreadable) => false,
        Err(Missing::Absent | Missing::Damaged) => claim.commit(Some(&legacy), || {}).is_ok(),
    };
    if !adopted {
        return;
    }
    if let Err(err) = secret_store::delete(data_dir, provider.legacy_secret_name()) {
        tracing::warn!(%err, "舊版共用權杖沒有刪除");
    }
}

/// 指定小工具是否已為此供應商保存 refresh token。
pub(crate) fn is_connected(widget_id: &str, provider: Provider, data_dir: &Path) -> bool {
    provider
        .secret_name(widget_id)
        .and_then(|name| secret_store::load(data_dir, &name))
        .is_some()
}

/// 權杖換發的序列化鎖（見 [`access_token`]）。換發很少發生，全部共用一把鎖即可。
static TOKEN_REFRESH: Mutex<()> = Mutex::new(());

/// 取得指定小工具可用的 access token（必要時以它自己的 refresh token 換新；輪替後重新保存）。
pub(crate) fn access_token(
    widget_id: &str,
    provider: Provider,
    client: &ClientConfig,
    data_dir: &Path,
) -> Result<String, AuthError> {
    access_token_with(widget_id, provider, client, data_dir, &post_form)
}

/// 向權杖端點送出表單（主機、路徑、本文），回傳狀態碼與回應；測試以固定的回應取代。
type PostForm<'a> = &'a dyn Fn(&str, &str, &str) -> Result<(u32, String), AuthError>;

fn access_token_with(
    widget_id: &str,
    provider: Provider,
    client: &ClientConfig,
    data_dir: &Path,
    post: PostForm<'_>,
) -> Result<String, AuthError> {
    if let Some(token) = cached_token(widget_id, provider, client) {
        return Ok(token);
    }
    // 同一小工具的多個實例（`FP-30`）共用帳號權杖：換發依序進行。Microsoft 每次換發都會給新的
    // refresh token，同時拿舊的去換會讓後到的一方失敗（整個帳號變成「已中斷連結」）。
    // 拿到鎖後再查一次快取：前一個實例剛換好的 access token 直接沿用
    let _refreshing = TOKEN_REFRESH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(token) = cached_token(widget_id, provider, client) {
        return Ok(token);
    }
    let name = provider
        .secret_name(widget_id)
        .ok_or(AuthError::NotConnected)?;
    let (refresh, mut claim) = Claim::open(data_dir, &name).map_err(|err| match err {
        Missing::Unreadable => AuthError::Unavailable,
        Missing::Absent | Missing::Damaged => AuthError::NotConnected,
    })?;
    let (host, path) = provider.token_endpoint();
    let form = build_refresh_form(provider, client, &refresh);
    let (status, body) = post(host, path, &form)?;
    let tokens = parse_token_response(status, &body)?;
    let rotated = tokens.refresh_token.as_deref().filter(|t| *t != refresh);
    // 換發期間使用者已中斷連結（或重新登入）：不寫回、不快取，也不使用這個權杖
    claim
        .commit(rotated, || {
            cache_token(widget_id, provider, client, &tokens);
        })
        .map_err(|_| AuthError::NotConnected)?;
    Ok(tokens.access_token)
}

/// 中斷指定小工具的連結：先刪除它保存的權杖，Google 再盡力向伺服器撤銷。
///
/// 進行中的換發或登入之後不會把權杖寫回來（見 [`Claim`]），所以不必等它們結束。
///
/// # Errors
/// 權杖檔刪不掉：帳號仍是已連結。
pub(crate) fn disconnect(
    widget_id: &str,
    provider: Provider,
    data_dir: &Path,
) -> Result<(), String> {
    let Some(name) = provider.secret_name(widget_id) else {
        return Ok(());
    };
    let refresh = secret_store::load(data_dir, &name);
    // 舊名稱先刪：接手舊權杖的流程才不會在主檔刪除之後又寫回來
    let copies = crate::credential_files::forget_everywhere(
        data_dir,
        provider.legacy_secret_name(),
        widget_id,
    );
    let own = secret_store::delete(data_dir, &name);
    clear_cached_token(widget_id, provider);
    if let Some(refresh) =
        refresh.filter(|_| matches!(provider, Provider::Google | Provider::GoogleTasks))
    {
        let form = form_encode(&[("token", refresh.as_str())]);
        let _ = post_form("oauth2.googleapis.com", "/revoke", &form);
    }
    own.and(copies)
}

/// 刪除指定小工具在本機保存的全部帳號權杖（行事曆與待辦；不連網撤銷；移除第三方套件時清理資料用）。
pub(crate) fn forget_widget_tokens(widget_id: &str, data_dir: &Path) {
    for provider in [
        Provider::Google,
        Provider::Microsoft,
        Provider::GoogleTasks,
        Provider::MicrosoftTodo,
    ] {
        if let Some(name) = provider.secret_name(widget_id) {
            if let Err(err) = secret_store::delete(data_dir, &name) {
                tracing::warn!(%err, "移除小工具時帳號權杖沒有刪除");
            }
        }
        clear_cached_token(widget_id, provider);
    }
}

struct FlowGuard;

impl Drop for FlowGuard {
    fn drop(&mut self) {
        FLOW_ACTIVE.store(false, Ordering::SeqCst);
    }
}

fn random_token(bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    winapi::fill_random(&mut buf)?;
    Ok(base64url(&buf))
}

fn bind_loopback(provider: Provider) -> Result<(Vec<TcpListener>, u16), String> {
    let primary =
        TcpListener::bind(("127.0.0.1", 0)).map_err(|_| "無法在本機開啟回呼連接埠".to_string())?;
    let port = primary
        .local_addr()
        .map_err(|_| "無法在本機開啟回呼連接埠".to_string())?
        .port();
    let mut listeners = vec![primary];
    if matches!(provider, Provider::Microsoft | Provider::MicrosoftTodo) {
        // `localhost` 可能先解析為 IPv6 loopback；同一埠也嘗試監聽 `[::1]`（失敗則略過）。
        if let Ok(v6) = TcpListener::bind(("::1", port)) {
            listeners.push(v6);
        }
    }
    Ok((listeners, port))
}

/// 執行完整的連結流程（阻塞至完成、被拒或逾時）；成功後 refresh token 已以 DPAPI 保存。
///
/// `on_waiting` 會在瀏覽器開啟後呼叫一次，用來回寫「等待授權」狀態。
pub(crate) fn run_connect(
    widget_id: &str,
    provider: Provider,
    client: &ClientConfig,
    data_dir: &Path,
    on_waiting: &dyn Fn(),
) -> Result<(), String> {
    let secret_name = provider
        .secret_name(widget_id)
        .ok_or_else(|| "小工具 ID 無法用於保存權杖".to_string())?;
    if FLOW_ACTIVE.swap(true, Ordering::SeqCst) {
        return Err("已有授權流程進行中，請先在瀏覽器完成".to_string());
    }
    let _guard = FlowGuard;
    FLOW_CANCEL.store(false, Ordering::SeqCst);
    let claim = Claim::begin(data_dir, &secret_name)
        .ok_or_else(|| "小工具 ID 無法用於保存權杖".to_string())?;
    let (listeners, port) = bind_loopback(provider)?;
    let redirect_uri = provider.redirect_uri(port);
    let verifier = random_token(32)?;
    let state = random_token(16)?;
    let url = build_auth_url(
        provider,
        &client.client_id,
        &redirect_uri,
        &state,
        &code_challenge(&verifier),
    );
    winapi::open_in_browser(&url)?;
    on_waiting();
    let code = wait_for_callback(
        &listeners,
        &state,
        Instant::now() + CALLBACK_TIMEOUT,
        &FLOW_CANCEL,
    )?;
    drop(listeners);
    let (host, path) = provider.token_endpoint();
    let form = build_code_form(client, &code, &verifier, &redirect_uri);
    let (status, body) =
        post_form(host, path, &form).map_err(|_| "無法連線到授權伺服器".to_string())?;
    let tokens = parse_token_response(status, &body).map_err(|err| match err {
        AuthError::NeedsReconnect => "授權伺服器拒絕了用戶端設定，請檢查 ID 與密鑰".to_string(),
        _ => "換取權杖失敗，請稍後重試".to_string(),
    })?;
    keep_tokens(claim, widget_id, provider, client, &tokens)
}

/// 保存剛登入取得的權杖；登入途中使用者已中斷連結時不保存。
fn keep_tokens(
    mut claim: Claim,
    widget_id: &str,
    provider: Provider,
    client: &ClientConfig,
    tokens: &TokenSet,
) -> Result<(), String> {
    let refresh = tokens
        .refresh_token
        .as_deref()
        .ok_or_else(|| "授權伺服器未提供長期權杖".to_string())?;
    claim
        .commit(Some(refresh), || {
            cache_token(widget_id, provider, client, tokens);
        })
        .map_err(|err| match err {
            CommitError::Gone => "登入途中已中斷連結，請重新登入".to_string(),
            CommitError::Io(_) => "無法保存權杖".to_string(),
        })
}

#[cfg(test)]
#[path = "oauth_tests.rs"]
mod tests;
