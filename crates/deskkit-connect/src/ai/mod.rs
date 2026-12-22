//! 其他 AI 服務的連結：每個服務一個檔案，都只實作 [`Connector`]。
//!
//! 這裡集中所有服務共用的規則，個別檔案不能放寬：
//! - 只連到 [`Connector::hosts`] 列出的主機（轉址的每一跳也一樣），只做登入、更新權杖與讀取用量。
//! - `User-Agent` 一律誠實寫 `DeskKit`；不送出其他程式的版本、裝置或用戶端標頭。
//! - 登入只開預設瀏覽器：本機回呼（授權碼加 PKCE），或開啟已帶入代碼的裝置授權頁。
//! - 權杖以 DPAPI 保存為 `ai-<id>`，不寫入記錄、不放進錯誤訊息，也不會交給小工具。
//! - 服務拒絕或限流時依 [`Backoff`] 拉長間隔，不重試也不繞過。
//!
//! 用戶端識別碼、範圍、端點與欄位都取自各服務的官方文件或官方程式的原始碼，出處寫在各檔案開頭。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{
    CALLBACK_TIMEOUT, CallbackOutcome, FIVE_HOURS, FetchOutcome, LOGIN_CANCEL, LOGIN_CANCELLED,
    MAX_GROUP_CHARS, ONE_MONTH, ONE_WEEK, Quota, TOKEN_MARGIN_SECS, USAGE_MAX_BODY_BYTES,
    UsageSnapshot, Window, base64url_decode, clean_label, code_challenge_s256, delete_credential,
    form_encode, load_credential, now_unix, parse_iso8601_unix, percent, random_base64url,
    save_credential, wait_for_callback,
};
use crate::http::{self, HttpRequest};

mod huggingface;
mod kilo;
mod kimi;
mod minimax;
mod mistral;
mod opencode;
mod poe;

/// 全部連結；是否開放由 [`deskkit_common::ai_providers`] 的 `offered` 決定。
const CONNECTORS: [&dyn Connector; 7] = [
    &kimi::Kimi,
    &opencode::OpenCode,
    &mistral::Mistral,
    &minimax::MiniMax,
    &huggingface::HuggingFace,
    &kilo::Kilo,
    &poe::Poe,
];

/// 以識別碼找連結。
pub(super) fn find(id: &str) -> Option<&'static dyn Connector> {
    CONNECTORS.into_iter().find(|c| c.id() == id)
}

/// 登出的對象：一個識別碼，或 `all`。
pub(super) fn matching(target: &str) -> impl Iterator<Item = &'static dyn Connector> {
    CONNECTORS
        .into_iter()
        .filter(move |c| target == "all" || c.id() == target)
}

/// 一次登入取得的內容（DPAPI 加密後保存）。刻意不實作 `Debug`，避免權杖進入記錄。
#[derive(Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(super) struct Session {
    /// 讀取用量時送出的權杖
    access: String,
    /// 更新用的權杖；服務沒有提供時為空字串
    #[serde(default)]
    refresh: String,
    /// `access` 的到期時間（Unix 秒）；服務沒有說明時為 0
    #[serde(default)]
    expires_at: i64,
    /// 讀取用量時要指定的組織；不需要時為空字串
    #[serde(default)]
    org: String,
    /// 讀取用量時要指定的工作區；不需要時為空字串
    #[serde(default)]
    workspace: String,
    /// 登入時註冊的用戶端識別碼；使用固定識別碼的服務為空字串
    #[serde(default)]
    client_id: String,
}

/// 連線失敗的種類。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Fault {
    /// 權杖過期或被撤銷（401、`invalid_grant`）
    Expired,
    /// 服務拒絕這項要求（403）：權杖可能仍然有效
    Refused,
    /// 要求太頻繁（429）
    Limited,
    /// 其他失敗；文字不含回應內容
    Failed(String),
    /// 請求可能已經處理，但沒有收到可用的回應
    Lost(String),
}

impl Fault {
    fn text(self) -> String {
        match self {
            Self::Expired => "登入已失效".to_string(),
            Self::Refused => "服務拒絕這項要求".to_string(),
            Self::Limited => "要求太頻繁，稍後再試".to_string(),
            Self::Failed(text) | Self::Lost(text) => text,
        }
    }
}

fn unreadable() -> Fault {
    Fault::Failed("回應無法解析".to_string())
}

/// 一個服務的登入、更新與讀取用量。
pub(super) trait Connector: Sync {
    /// 識別碼，與對照表相同
    fn id(&self) -> &'static str;
    /// 可以連線的主機（完整名稱）
    fn hosts(&self) -> &'static [&'static str];
    /// 登入時可以在瀏覽器開啟的網域（含子網域）
    fn sign_in_domain(&self) -> &'static str;
    /// 開啟瀏覽器並等到登入完成
    fn sign_in(&self, link: &Link<'_>) -> Result<Session, String>;
    /// 更新權杖；`session.refresh` 一定不是空字串
    fn renew(&self, link: &Link<'_>, session: &Session) -> Result<Session, Fault>;
    /// 讀取用量；可以補上 `session` 裡的組織與工作區
    fn usage(&self, link: &Link<'_>, session: &mut Session) -> Result<UsageSnapshot, Fault>;
    /// 登出時通知服務作廢權杖（盡力而為）；沒有這項功能的服務不用實作
    fn revoke(&self, _link: &Link<'_>, _session: &Session) {}
    /// 更新用的權杖只能送出一次：沒收到回應時不能重送，只能重新登入
    fn renew_only_once(&self) -> bool {
        false
    }
}

/// 請求本文。
#[derive(Clone, Copy)]
pub(super) enum Body<'a> {
    /// 沒有本文（`GET`）
    None,
    Form(&'a [(&'a str, &'a str)]),
    Json(&'a Value),
}

/// 一次請求。
#[derive(Clone, Copy)]
pub(super) struct Call<'a> {
    host: &'a str,
    path: &'a str,
    body: Body<'a>,
    /// `Authorization: Bearer`；空字串表示不送
    bearer: &'a str,
    /// 服務要求的組織標頭
    headers: &'a [(&'a str, &'a str)],
}

impl<'a> Call<'a> {
    const fn get(host: &'a str, path: &'a str, bearer: &'a str) -> Self {
        Self {
            host,
            path,
            body: Body::None,
            bearer,
            headers: &[],
        }
    }

    const fn form(host: &'a str, path: &'a str, fields: &'a [(&'a str, &'a str)]) -> Self {
        Self {
            host,
            path,
            body: Body::Form(fields),
            bearer: "",
            headers: &[],
        }
    }

    const fn json(host: &'a str, path: &'a str, value: &'a Value) -> Self {
        Self {
            host,
            path,
            body: Body::Json(value),
            bearer: "",
            headers: &[],
        }
    }
}

/// 收到的回應。
#[derive(Debug, Clone)]
pub(super) struct Reply {
    status: u32,
    body: String,
}

impl Reply {
    fn json(&self) -> Option<Value> {
        serde_json::from_str(&self.body).ok()
    }

    /// `OAuth` 錯誤代碼；只接受規格裡的字元，可以放進錯誤訊息。
    fn oauth_error(&self) -> Option<String> {
        let parsed = self.json()?;
        let code = parsed.get("error")?.as_str()?;
        let plain = |c: char| c.is_ascii_lowercase() || c == '_';
        (!code.is_empty() && code.len() <= 40 && code.chars().all(plain)).then(|| code.to_string())
    }

    /// 2xx 的 JSON 內容；其他狀態換成對應的失敗（不附上回應內容）。
    fn into_json(self) -> Result<Value, Fault> {
        match self.status {
            200..=299 => self.json().ok_or_else(unreadable),
            401 => Err(Fault::Expired),
            403 => Err(Fault::Refused),
            429 => Err(Fault::Limited),
            other => Err(Fault::Failed(format!("HTTP {other}"))),
        }
    }

    /// 權杖端點的回應：`invalid_grant` 表示要重新登入，401／403 是用戶端被拒絕。
    fn into_token(self) -> Result<Value, Fault> {
        match self.oauth_error().as_deref() {
            Some("invalid_grant") => Err(Fault::Expired),
            Some(code) if self.status != 429 => {
                Err(Fault::Failed(format!("登入伺服器回報 {code}")))
            }
            _ if self.status >= 500 => Err(Fault::Lost(format!("HTTP {}", self.status))),
            _ => self.into_json(),
        }
    }
}

/// 沒有收到回應。
#[derive(Debug, Clone)]
pub(super) struct Lost {
    text: String,
    /// 請求確定沒有送出；`false` 表示服務可能已經處理
    unsent: bool,
}

/// 網路、瀏覽器與時間；測試以固定的回應取代。
pub(super) trait World {
    fn send(&self, call: &Call<'_>, hosts: &[&str]) -> Result<Reply, Lost>;
    /// 以預設瀏覽器開啟網址
    fn browse(&self, url: &str) -> Result<(), String>;
    /// 顯示要在瀏覽器核對的代碼
    fn show_code(&self, code: &str, prefilled: bool);
    /// 等待；使用者取消登入時回傳錯誤
    fn pause(&self, wait: Duration) -> Result<(), String>;
    fn now(&self) -> i64;
    fn random(&self, bytes: usize) -> Result<String, String>;
    /// 開始在本機等待回呼；`port` 為 `None` 時由系統選擇
    fn listen(&self, port: Option<u16>) -> Result<Box<dyn Listener>, String>;
}

/// 本機回呼。
pub(super) trait Listener {
    fn port(&self) -> u16;
    /// 等到授權碼；`state` 不符的請求由實作忽略
    fn wait(self: Box<Self>, path: &str, state: &str) -> Result<Grant, String>;
}

/// 回呼帶回的內容。
pub(super) struct Grant {
    code: String,
    /// 授權伺服器在回呼中附上的識別（`iss`）
    issuer: Option<String>,
}

/// 服務能使用的連線：主機與瀏覽器網域都先檢查過。
pub(super) struct Link<'a> {
    world: &'a dyn World,
    hosts: &'static [&'static str],
    domain: &'static str,
}

/// 裝置授權流程中等待使用者的一次登入。
struct Device {
    code: String,
    interval: Duration,
    expires: Duration,
}

/// 輪詢間隔的下限與上限。
const MIN_POLL: Duration = Duration::from_secs(1);
const MAX_POLL: Duration = Duration::from_secs(60);
/// 服務要求放慢時增加的間隔（RFC 8628 §3.5）。
const SLOW_DOWN: Duration = Duration::from_secs(5);
/// 裝置授權的 `grant_type`。
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

/// 授權碼流程準備好的一次登入。
struct Attempt {
    listener: Box<dyn Listener>,
    redirect_uri: String,
    state: String,
    verifier: String,
    challenge: String,
}

impl<'a> Link<'a> {
    fn new(world: &'a dyn World, connector: &dyn Connector) -> Self {
        Self {
            world,
            hosts: connector.hosts(),
            domain: connector.sign_in_domain(),
        }
    }

    fn now(&self) -> i64 {
        self.world.now()
    }

    fn send(&self, call: &Call<'_>) -> Result<Reply, Lost> {
        if !self.hosts.contains(&call.host) {
            return Err(Lost {
                text: format!("已拒絕連線：{} 不在允許的主機清單", call.host),
                unsent: true,
            });
        }
        self.world.send(call, self.hosts)
    }

    /// 送出請求並取得 JSON。
    fn json(&self, call: &Call<'_>) -> Result<Value, Fault> {
        self.send(call)
            .map_err(|lost| Fault::Failed(lost.text))?
            .into_json()
    }

    /// 向權杖端點送出請求。
    fn token(&self, call: &Call<'_>) -> Result<Value, Fault> {
        match self.send(call) {
            Ok(reply) => reply.into_token(),
            Err(lost) if lost.unsent => Err(Fault::Failed(lost.text)),
            Err(lost) => Err(Fault::Lost(lost.text)),
        }
    }

    /// 開啟登入頁；只接受這個服務網域內的 HTTPS 網址。
    fn browse(&self, url: &str) -> Result<(), String> {
        let target = deskkit_common::net_guard::parse_outbound_url(url)
            .map_err(|_| "授權網址未通過安全檢查".to_string())?;
        let inside = target
            .host
            .strip_suffix(self.domain)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'));
        if !inside {
            return Err("授權網址不屬於這個服務".to_string());
        }
        self.world.browse(url)
    }

    /// 開始授權碼流程：先在本機等待回呼，再由呼叫端組出授權網址。
    fn attempt(&self, port: Option<u16>, host: &str, path: &str) -> Result<Attempt, String> {
        let listener = self.world.listen(port)?;
        let verifier = self.world.random(32)?;
        Ok(Attempt {
            redirect_uri: format!("http://{host}:{}{path}", listener.port()),
            listener,
            state: self.world.random(16)?,
            challenge: code_challenge_s256(&verifier),
            verifier,
        })
    }

    /// 開啟裝置授權頁並顯示代碼。
    fn show_device_page(&self, url: &str, code: &str) -> Result<(), String> {
        self.browse(url)?;
        // 網址裡已經有代碼的頁面會自己填好，使用者只要核對
        self.world.show_code(code, url.contains(code));
        Ok(())
    }

    /// 等待使用者在瀏覽器同意。`poll` 送出一次查詢。
    ///
    /// 只有規格裡的「還沒同意」與「放慢」會繼續等；暫時的連線問題、429 與 5xx 也放慢後再試。
    fn wait_for_device(
        &self,
        device: &Device,
        poll: impl Fn(&Self) -> Result<Reply, Lost>,
    ) -> Result<Value, String> {
        let mut interval = device.interval.clamp(MIN_POLL, MAX_POLL);
        let limit = device.expires.min(CALLBACK_TIMEOUT);
        let mut waited = Duration::ZERO;
        loop {
            waited += interval;
            if waited > limit {
                return Err("等待授權逾時，請重新登入".to_string());
            }
            self.world.pause(interval)?;
            let slower = (interval + SLOW_DOWN).min(MAX_POLL);
            let Ok(reply) = poll(self) else {
                interval = slower;
                continue;
            };
            match reply.oauth_error().as_deref() {
                Some("authorization_pending") => {}
                Some("slow_down") => interval = slower,
                Some("access_denied") => return Err("授權被拒絕或已取消".to_string()),
                Some("expired_token") => return Err("登入代碼已過期，請重新登入".to_string()),
                _ if reply.status == 429 || reply.status >= 500 => interval = slower,
                _ => return reply.into_token().map_err(Fault::text),
            }
        }
    }
}

/// 讀取 RFC 8628 的裝置授權回應：等待用的資料、要開啟的網址與要核對的代碼。
fn read_device(value: &Value) -> Option<(Device, String, String)> {
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
    };
    let seconds = |key: &str| number(value.get(key)).filter(|s| *s > 0.0 && *s < 86_400.0);
    let url = text("verification_uri_complete").or_else(|| text("verification_uri"))?;
    let device = Device {
        code: text("device_code")?.to_string(),
        interval: Duration::from_secs_f64(seconds("interval").unwrap_or(5.0)),
        expires: seconds("expires_in").map_or(CALLBACK_TIMEOUT, Duration::from_secs_f64),
    };
    Some((device, url.to_string(), text("user_code")?.to_string()))
}

/// 數字，或內容是數字的字串。
fn number(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|n| n.is_finite())
}

/// 標準的權杖回應。`refresh_token` 沒有出現時沿用 `previous`。
fn read_tokens(value: &Value, previous: &Session, now: i64) -> Result<Session, Fault> {
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
    };
    let access = text("access_token").ok_or_else(unreadable)?.to_string();
    Ok(Session {
        access,
        refresh: text("refresh_token").map_or_else(|| previous.refresh.clone(), str::to_string),
        expires_at: expiry(value.get("expires_in"), now),
        ..previous.clone()
    })
}

/// 由剩餘秒數算出到期時間；沒有說明或不合理時為 0（收到 401 才更新）。
#[allow(clippy::cast_possible_truncation)]
fn expiry(seconds: Option<&Value>, now: i64) -> i64 {
    number(seconds)
        .filter(|s| (1.0..=31_536_000.0).contains(s))
        .map_or(0, |s| now.saturating_add(s as i64))
}

/// 組織與工作區識別碼會放進標頭：只接受安全的字元。
fn safe_id(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    (!text.is_empty() && text.len() <= 128 && text.chars().all(plain)).then(|| text.to_string())
}

/// ISO-8601 時間。
fn time_of(value: Option<&Value>) -> Option<u64> {
    value?.as_str().and_then(parse_iso8601_unix)
}

/// 只有餘額、沒有上限的用量；負數與不合理的數量視為沒有資料。
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn balance(amount: Option<f64>, dollars: bool) -> Result<UsageSnapshot, Fault> {
    let hundredths = amount
        .filter(|a| (0.0..1e9).contains(a))
        // 無條件捨去到分；先補上浮點誤差，19.99 才不會變成 19.98
        .map(|a| (a * 100.0 + 1e-4).floor() as u64)
        .ok_or_else(unreadable)?;
    let window = Window::Balance {
        hundredths,
        dollars,
    };
    UsageSnapshot::new(None, vec![Quota::plain(window, 0, None)]).ok_or_else(unreadable)
}

/// 組出帶查詢字串的 HTTPS 網址。
fn https_url(host: &str, path: &str, query: &[(&str, &str)]) -> String {
    format!("https://{host}{path}?{}", form_encode(query))
}

/// 服務拒絕或限流之後，下一次嘗試前要等的時間：15 分鐘起，每次加倍，最長 6 小時。
#[derive(Debug, Default)]
pub(super) struct Backoff(Mutex<BTreeMap<&'static str, (u32, Instant)>>);

impl Backoff {
    const fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, BTreeMap<&'static str, (u32, Instant)>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn holds(&self, id: &str, now: Instant) -> bool {
        self.entries()
            .get(id)
            .is_some_and(|(_, until)| now < *until)
    }

    fn extend(&self, id: &'static str, now: Instant) {
        let mut entries = self.entries();
        let times = entries.get(id).map_or(0, |(times, _)| *times);
        let wait = Duration::from_secs((900_u64 << times.min(5)).min(21_600));
        entries.insert(id, (times.saturating_add(1), now + wait));
    }

    fn clear(&self, id: &str) {
        self.entries().remove(id);
    }
}

static BACKOFF: Backoff = Backoff::new();

fn secret_name(connector: &dyn Connector) -> String {
    format!("ai-{}", connector.id())
}

/// 登入並保存權杖。
pub(super) fn sign_in(connector: &dyn Connector, data_dir: &Path) -> Result<(), String> {
    sign_in_with(connector, &System, data_dir, &BACKOFF)
}

fn sign_in_with(
    connector: &dyn Connector,
    world: &dyn World,
    data_dir: &Path,
    backoff: &Backoff,
) -> Result<(), String> {
    let session = connector.sign_in(&Link::new(world, connector))?;
    if session.access.is_empty() {
        return Err("權杖回應欄位不完整".to_string());
    }
    save_credential(data_dir, &secret_name(connector), &session)?;
    backoff.clear(connector.id());
    Ok(())
}

/// 讀取用量。
pub(super) fn fetch(connector: &dyn Connector, data_dir: &Path) -> FetchOutcome {
    fetch_with(connector, &System, data_dir, &BACKOFF, Instant::now())
}

fn fetch_with(
    connector: &dyn Connector,
    world: &dyn World,
    data_dir: &Path,
    backoff: &Backoff,
    at: Instant,
) -> FetchOutcome {
    let name = secret_name(connector);
    let Some(session) = load_credential::<Session>(data_dir, &name) else {
        return FetchOutcome::SignedOut;
    };
    if backoff.holds(connector.id(), at) {
        return FetchOutcome::Later;
    }
    match read_usage(connector, &Link::new(world, connector), session, data_dir) {
        Ok(snapshot) => {
            backoff.clear(connector.id());
            FetchOutcome::Ok(snapshot)
        }
        // 已經更新過權杖仍被拒絕：需要重新登入，不留下沒有用的權杖
        Err(Fault::Expired) => {
            delete_credential(data_dir, &name);
            backoff.clear(connector.id());
            FetchOutcome::SignedOut
        }
        Err(fault) => {
            if matches!(fault, Fault::Refused | Fault::Limited) {
                backoff.extend(connector.id(), at);
            }
            FetchOutcome::Err(fault.text())
        }
    }
}

/// 必要時先更新權杖；收到 401 時最多再更新一次。
fn read_usage(
    connector: &dyn Connector,
    link: &Link<'_>,
    mut session: Session,
    data_dir: &Path,
) -> Result<UsageSnapshot, Fault> {
    let name = secret_name(connector);
    let mut renewed = false;
    if session.expires_at != 0 && session.expires_at <= link.now() + TOKEN_MARGIN_SECS {
        session = renew(connector, link, &session, data_dir)?;
        renewed = true;
    }
    loop {
        let before = session.clone();
        let result = connector.usage(link, &mut session);
        if session != before {
            // 組織只是為了少查一次：存不進去下次再查
            let _ = save_credential(data_dir, &name, &session);
        }
        match result {
            Err(Fault::Expired) if !renewed => {
                session = renew(connector, link, &session, data_dir)?;
                renewed = true;
            }
            other => return other,
        }
    }
}

/// 更新權杖，保存成功後才使用（多數服務的更新權杖用過就作廢）。
fn renew(
    connector: &dyn Connector,
    link: &Link<'_>,
    session: &Session,
    data_dir: &Path,
) -> Result<Session, Fault> {
    if session.refresh.is_empty() {
        return Err(Fault::Expired);
    }
    let fresh = match connector.renew(link, session) {
        Err(Fault::Lost(_)) if connector.renew_only_once() => return Err(Fault::Expired),
        other => other?,
    };
    if fresh.access.is_empty() {
        return Err(unreadable());
    }
    save_credential(data_dir, &secret_name(connector), &fresh).map_err(Fault::Failed)?;
    Ok(fresh)
}

/// 登出：先刪除本機權杖，再盡力通知服務。
pub(super) fn sign_out(connector: &dyn Connector, data_dir: &Path) {
    sign_out_with(connector, &System, data_dir, &BACKOFF);
}

fn sign_out_with(connector: &dyn Connector, world: &dyn World, data_dir: &Path, backoff: &Backoff) {
    let name = secret_name(connector);
    let session = load_credential::<Session>(data_dir, &name);
    delete_credential(data_dir, &name);
    backoff.clear(connector.id());
    if let Some(session) = session {
        connector.revoke(&Link::new(world, connector), &session);
    }
}

/// 實際的網路、瀏覽器與時間。
struct System;

impl World for System {
    fn send(&self, call: &Call<'_>, hosts: &[&str]) -> Result<Reply, Lost> {
        let body = match call.body {
            Body::None => None,
            Body::Form(fields) => Some(("application/x-www-form-urlencoded", form_encode(fields))),
            Body::Json(value) => Some(("application/json", value.to_string())),
        };
        let bearer = format!("Bearer {}", call.bearer);
        let mut headers = vec![
            ("Accept", "application/json"),
            ("User-Agent", concat!("DeskKit/", env!("CARGO_PKG_VERSION"))),
        ];
        if !call.bearer.is_empty() {
            headers.push(("Authorization", &bearer));
        }
        if let Some((kind, _)) = &body {
            headers.push(("Content-Type", kind));
        }
        headers.extend_from_slice(call.headers);
        let request = HttpRequest {
            method: if body.is_some() { "POST" } else { "GET" },
            host: call.host,
            path: call.path,
            headers: &headers,
            body: body.as_ref().map(|(_, text)| text.as_bytes()),
            max_body_bytes: USAGE_MAX_BODY_BYTES,
            cancel: None,
        };
        // 組織標頭不會在跨主機轉址時移除，所以每一跳都必須在允許清單內
        http::send_bytes_allowlisted(&request, &|host| hosts.contains(&host))
            .map(|reply| Reply {
                status: reply.status,
                body: String::from_utf8_lossy(&reply.body).into_owned(),
            })
            .map_err(|text| Lost {
                unsent: ["已拒絕", "無法連線", "傳送請求失敗", "WinHttpOpen"]
                    .iter()
                    .any(|start| text.starts_with(start)),
                text,
            })
    }

    fn browse(&self, url: &str) -> Result<(), String> {
        crate::calendar_sys::open_in_browser(url)
    }

    fn show_code(&self, code: &str, prefilled: bool) {
        crate::accounts::show_device_code(code, prefilled);
    }

    fn pause(&self, wait: Duration) -> Result<(), String> {
        let until = Instant::now() + wait;
        loop {
            if LOGIN_CANCEL.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(LOGIN_CANCELLED.to_string());
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(Duration::from_millis(100)));
        }
    }

    fn now(&self) -> i64 {
        now_unix()
    }

    fn random(&self, bytes: usize) -> Result<String, String> {
        random_base64url(bytes)
    }

    fn listen(&self, port: Option<u16>) -> Result<Box<dyn Listener>, String> {
        let socket = std::net::TcpListener::bind(("127.0.0.1", port.unwrap_or(0)))
            .map_err(|_| "無法在本機開啟回呼連接埠".to_string())?;
        let port = socket
            .local_addr()
            .map_err(|_| "無法在本機開啟回呼連接埠".to_string())?
            .port();
        let mut sockets = vec![socket];
        // 回呼網址用 `localhost` 時可能先連到 IPv6
        if let Ok(v6) = std::net::TcpListener::bind(("::1", port)) {
            sockets.push(v6);
        }
        Ok(Box::new(Loopback { sockets, port }))
    }
}

struct Loopback {
    sockets: Vec<std::net::TcpListener>,
    port: u16,
}

impl Listener for Loopback {
    fn port(&self) -> u16 {
        self.port
    }

    fn wait(self: Box<Self>, path: &str, state: &str) -> Result<Grant, String> {
        let deadline = Instant::now() + CALLBACK_TIMEOUT;
        match wait_for_callback(&self.sockets, path, state, deadline, &LOGIN_CANCEL)? {
            CallbackOutcome::Code { code, issuer, .. } => Ok(Grant { code, issuer }),
            CallbackOutcome::Denied | CallbackOutcome::Ignore => {
                Err("授權被拒絕或已取消".to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests;
