//! AI 服務的連結：每個服務一個檔案，實作 [`Connector`]；最早的四個服務（ChatGPT／Codex、Claude、
//! Google Antigravity、`OpenRouter`）保留原本的憑證格式，實作 [`Service`]。
//!
//! 這裡集中所有服務共用的規則，個別檔案不能放寬：
//! - 只連到 [`Connector::hosts`] 列出的主機（轉址的每一跳也一樣），只做登入、更新權杖與讀取用量。
//! - `User-Agent` 一律誠實寫 `DeskKit`；不送出其他程式的名稱、版本、平台或用戶端標頭。
//! - 登入只開預設瀏覽器：本機回呼（授權碼加 PKCE），或開啟已帶入代碼的裝置授權頁。
//! - 權杖以 DPAPI 保存為 `ai-<id>`，不寫入記錄、不放進錯誤訊息，也不會交給小工具。
//! - 服務拒絕或限流時依 [`Backoff`] 拉長間隔（遵守 `Retry-After`），不重試也不繞過。
//! - 回應內容不保存也不記錄：錯誤只留狀態碼與 [`KNOWN_ERRORS`] 裡的代碼。
//! - 更新權杖的寫回一律經過 [`Claim`]：途中登出的帳號不會又被寫回來。
//!
//! 用戶端識別碼、範圍、端點與欄位都取自各服務的官方文件或官方程式的原始碼，出處寫在各檔案開頭。
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{
    CALLBACK_TIMEOUT, CallbackOutcome, FIVE_HOURS, FetchOutcome, LOGIN_CANCEL, LOGIN_CANCELLED,
    LOGIN_DENIED, LOGIN_NOT_SAVED, LOGIN_TIMED_OUT, MAX_GROUP_CHARS, ONE_MONTH, ONE_WEEK, Quota,
    REFUSED, TOKEN_MARGIN_SECS, USAGE_MAX_BODY_BYTES, Unit, UsageSnapshot, Window,
    base64url_decode, bind_loopback, clean_label, code_challenge_s256, days_from_civil,
    delete_credential, form_encode, now_unix, parse_hms, parse_iso8601_unix, percent,
    random_base64url, wait_for_sign_in,
};
use crate::http::{self, HttpRequest};
use crate::secret_store::{Claim, CommitError, Missing};

pub(super) mod antigravity;
pub(super) mod claude;
mod claude_screen;
pub(super) mod codex;
mod codex_talk;
pub(super) mod diagnostics;
mod huggingface;
pub(super) mod key_check;
pub(super) mod keys;
mod kilo;
mod kimi;
pub(super) mod local;
mod minimax;
mod mistral;
mod opencode;
pub(super) mod openrouter;
mod parallel;
mod poe;
mod programs;
mod reports;
mod reset_time;
pub(crate) mod status_line;

/// 使用 [`Session`] 的連結；是否開放由 [`deskkit_common::ai_providers`] 的 `offered` 決定。
const CONNECTORS: [&dyn Connector; 8] = [
    &kimi::Kimi,
    &opencode::OpenCode,
    &mistral::Mistral,
    &minimax::MiniMax,
    &huggingface::HuggingFace,
    &kilo::Kilo,
    &poe::Poe,
    &parallel::Parallel,
];

/// 全部的連結：各自一個檔案的服務，加上 [`keys`] 表中以金鑰讀取的服務。
fn connectors() -> impl Iterator<Item = &'static dyn Connector> {
    let keyed = keys::SERVICES.iter().map(|s| s as &dyn Connector);
    CONNECTORS.into_iter().chain(keyed)
}

/// 以使用者貼上的金鑰連結的服務。
pub(super) fn takes_key(id: &str) -> bool {
    keys::find(id).is_some()
}

/// 以識別碼找連結。
pub(super) fn find(id: &str) -> Option<&'static dyn Connector> {
    connectors().find(|c| c.id() == id)
}

/// 登出的對象：一個識別碼，或 `all`。
pub(super) fn matching(target: &str) -> impl Iterator<Item = &'static dyn Connector> {
    connectors().filter(move |c| target == "all" || c.id() == target)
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
    /// 服務拒絕了這把金鑰：不再送出，直到使用者更換
    #[serde(default)]
    stopped: bool,
}

/// 連線失敗的種類。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Fault {
    /// 登入已失效（權杖端點回報 `invalid_grant` 或 401，或沒有更新權杖的服務回 401）
    Expired,
    /// 請求期間使用者登出，或換成了另一次登入
    Gone,
    /// 服務不接受使用者的 API 金鑰：停止更新，保留金鑰等使用者更換
    KeyRefused,
    /// 服務拒絕這項要求（403）：權杖可能仍然有效
    Refused,
    /// 暫時不要再試；文字不含回應內容，`wait` 是服務要求的等待時間
    Later {
        text: String,
        wait: Option<Duration>,
    },
    /// 其他失敗；文字不含回應內容
    Failed(String),
    /// 請求可能已經處理，但沒有收到可用的回應
    Lost(String),
}

/// 服務回 429。
const TOO_MANY: &str = "要求太頻繁，稍後再試";

impl Fault {
    /// 服務只是要求慢一點，不是拒絕這項要求。
    fn is_rate_limit(&self) -> bool {
        matches!(self, Self::Later { text, .. } if text == TOO_MANY)
    }

    pub(super) fn text(self) -> String {
        match self {
            Self::Expired => "登入已失效".to_string(),
            Self::Gone => "登入途中已登出，請重新登入".to_string(),
            Self::Refused => REFUSED.to_string(),
            Self::KeyRefused => "服務不接受這個金鑰".to_string(),
            Self::Failed(text) | Self::Later { text, .. } | Self::Lost(text) => text,
        }
    }

    /// 要不要拉長下一次嘗試的間隔。
    fn backs_off(&self) -> bool {
        matches!(self, Self::Refused | Self::Later { .. })
    }

    /// 服務要求的等待時間。
    fn asked_wait(&self) -> Option<Duration> {
        match self {
            Self::Later { wait, .. } => *wait,
            _ => None,
        }
    }
}

impl From<CommitError> for Fault {
    fn from(err: CommitError) -> Self {
        match err {
            CommitError::Gone => Self::Gone,
            CommitError::Io(text) => Self::Failed(text),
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
    /// 服務用 `Retry-After` 要求的等待時間
    wait: Option<Duration>,
}

impl Reply {
    fn json(&self) -> Option<Value> {
        serde_json::from_str(&self.body).ok()
    }

    /// 回應中的錯誤代碼；只認得 [`KNOWN_ERRORS`]，其他內容一律不採用。
    fn oauth_error(&self) -> Option<&'static str> {
        let parsed = self.json()?;
        let error = parsed.get("error")?;
        // 多數服務直接寫代碼；OpenAI 等服務放在物件的 `code` 或 `type`
        [Some(error), error.get("code"), error.get("type")]
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find_map(|text| KNOWN_ERRORS.into_iter().find(|known| *known == text))
    }

    /// 2xx 的內容；其他狀態換成對應的失敗（不附上回應內容）。
    fn into_text(self) -> Result<String, Fault> {
        let status = self.status;
        match status {
            200..=299 => Ok(self.body),
            401 => Err(Fault::Expired),
            403 => Err(Fault::Refused),
            429 => Err(Fault::Later {
                text: TOO_MANY.to_string(),
                wait: self.wait,
            }),
            // 其他 4xx 再送一次也不會不同；5xx 只有服務說了要等多久才拉長間隔
            _ if self.wait.is_some() || (400..500).contains(&status) => Err(Fault::Later {
                text: format!("HTTP {status}"),
                wait: self.wait,
            }),
            _ => Err(Fault::Failed(format!("HTTP {status}"))),
        }
    }

    fn into_json(self) -> Result<Value, Fault> {
        serde_json::from_str(&self.into_text()?).map_err(|_| unreadable())
    }

    /// 權杖端點的回應：只有更新權杖作廢才算登出，用戶端被拒絕等其他代碼都保留登入。
    fn into_token(self) -> Result<Value, Fault> {
        // 服務明說暫時不處理，更新權杖就沒有用掉；其他 5xx 無法確定有沒有處理
        let turned_away = self.status == 503 || self.wait.is_some();
        match self.oauth_error() {
            Some(
                "invalid_grant"
                | "refresh_token_expired"
                | "refresh_token_reused"
                | "refresh_token_invalidated",
            ) => Err(Fault::Expired),
            Some(code @ ("invalid_client" | "unauthorized_client" | "access_denied")) => {
                Err(Fault::Later {
                    text: format!("{REFUSED}（{code}）"),
                    wait: self.wait,
                })
            }
            Some(code) if self.status != 429 => {
                let text = format!("登入伺服器回報 {code}");
                if self.status < 500 || turned_away {
                    return Err(Fault::Later {
                        text,
                        wait: self.wait,
                    });
                }
                Err(Fault::Failed(text))
            }
            _ if self.status >= 500 && turned_away => Err(Fault::Later {
                text: format!("HTTP {}", self.status),
                wait: self.wait,
            }),
            _ if self.status >= 500 => Err(Fault::Lost(format!("HTTP {}", self.status))),
            _ => self.into_json(),
        }
    }
}

/// 可以放進訊息與記錄的錯誤代碼：`OAuth` 規格（RFC 6749、7591、8628、8707）與 `OpenAI` 更新權杖的代碼。
const KNOWN_ERRORS: [&str; 19] = [
    "invalid_request",
    "invalid_client",
    "invalid_grant",
    "unauthorized_client",
    "unsupported_grant_type",
    "unsupported_response_type",
    "invalid_scope",
    "invalid_target",
    "invalid_redirect_uri",
    "invalid_client_metadata",
    "access_denied",
    "server_error",
    "temporarily_unavailable",
    "authorization_pending",
    "slow_down",
    "expired_token",
    "refresh_token_expired",
    "refresh_token_reused",
    "refresh_token_invalidated",
];

/// 讀取 `Retry-After`（秒數或 HTTP 日期，RFC 9110 §10.2.3）；看不懂或已經過去時為 `None`。
fn retry_wait(raw: &str, now: i64) -> Option<Duration> {
    let raw = raw.trim();
    let seconds = if let Ok(seconds) = raw.parse::<u64>() {
        seconds
    } else {
        let parts: Vec<&str> = raw.split_whitespace().collect();
        let [_, day, month, year, time, "GMT"] = parts[..] else {
            return None;
        };
        let months = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let month = u32::try_from(months.iter().position(|m| *m == month)? + 1).ok()?;
        let day: u32 = day.parse().ok().filter(|d| (1..=31).contains(d))?;
        let year: i64 = year.parse().ok().filter(|y| (1970..=9999).contains(y))?;
        let (hour, minute, second) = parse_hms(time)?;
        let at = days_from_civil(year, month, day) * 86_400
            + i64::from(hour) * 3600
            + i64::from(minute) * 60
            + i64::from(second);
        u64::try_from(at.checked_sub(now)?).ok()?
    };
    (seconds > 0).then(|| Duration::from_secs(seconds.min(MAX_SERVER_WAIT)))
}

/// 服務最多可以讓 `DeskKit` 等多久（秒）：設定錯誤的標頭不會讓服務永遠不更新。
const MAX_SERVER_WAIT: u64 = 86_400;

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

    /// 只送出請求、不開啟登入頁的連線。
    fn requests(world: &'a dyn World, hosts: &'static [&'static str]) -> Self {
        Self {
            world,
            hosts,
            domain: "",
        }
    }

    /// 實際連網的 [`Self::requests`]。
    pub(super) fn online(hosts: &'static [&'static str]) -> Self {
        Self::requests(&System, hosts)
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
        let result = self.world.send(call, self.hosts);
        log_reply(call, result.as_ref().ok());
        result
    }

    /// 送出請求並取得 JSON。
    fn json(&self, call: &Call<'_>) -> Result<Value, Fault> {
        self.send(call)
            .map_err(|lost| Fault::Failed(lost.text))?
            .into_json()
    }

    /// 送出請求並取得 2xx 的內容。
    fn text(&self, call: &Call<'_>) -> Result<String, Fault> {
        self.send(call)
            .map_err(|lost| Fault::Failed(lost.text))?
            .into_text()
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
                return Err(LOGIN_TIMED_OUT.to_string());
            }
            self.world.pause(interval)?;
            let slower = (interval + SLOW_DOWN).min(MAX_POLL);
            let Ok(reply) = poll(self) else {
                interval = slower;
                continue;
            };
            match reply.oauth_error() {
                Some("authorization_pending") => {}
                Some("slow_down") => interval = slower,
                Some("access_denied") => return Err(LOGIN_DENIED.to_string()),
                Some("expired_token") => return Err("登入代碼已過期，請重新登入".to_string()),
                _ if reply.status == 429 || reply.status >= 500 => interval = slower,
                _ => return reply.into_token().map_err(Fault::text),
            }
        }
    }
}

/// 記下請求的結果：只有主機、端點路徑（不含查詢字串）、狀態碼與要求的等待時間。
///
/// 路徑都是固定的端點名稱；帳號、組織與權杖只在標頭或本文，不會出現在這裡。
fn log_reply(call: &Call<'_>, reply: Option<&Reply>) {
    let endpoint = call.path.split('?').next().unwrap_or_default();
    let host = call.host;
    diagnostics::request(host, endpoint, reply.map(|r| (r.status, r.wait)));
    let Some(reply) = reply else {
        tracing::info!(host, endpoint, "請求沒有收到回應");
        return;
    };
    let status = reply.status;
    // 裝置授權等待使用者同意時，每隔幾秒就有一個「還沒同意」
    let waiting = matches!(
        reply.oauth_error(),
        Some("authorization_pending" | "slow_down")
    );
    if (200..300).contains(&status) || waiting {
        tracing::debug!(host, endpoint, status, "請求完成");
    } else {
        let retry_after = reply.wait.map(|w| w.as_secs());
        tracing::info!(host, endpoint, status, ?retry_after, "請求沒有成功");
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
fn balance(amount: Option<f64>, unit: Unit) -> Result<UsageSnapshot, Fault> {
    let hundredths = amount
        .filter(|a| (0.0..1e9).contains(a))
        // 無條件捨去到分；先補上浮點誤差，19.99 才不會變成 19.98
        .map(|a| (a * 100.0 + 1e-4).floor() as u64)
        .ok_or_else(unreadable)?;
    let window = Window::Balance { hundredths, unit };
    UsageSnapshot::new(None, vec![Quota::plain(window, 0, None)]).ok_or_else(unreadable)
}

/// 組出帶查詢字串的 HTTPS 網址。
fn https_url(host: &str, path: &str, query: &[(&str, &str)]) -> String {
    format!("https://{host}{path}?{}", form_encode(query))
}

/// 服務拒絕或限流之後，下一次嘗試前要等的時間；服務以 `Retry-After` 要求等更久時照做。
/// 所有 AI 服務共用。
///
/// - 限流（429）：1、5、15 分鐘，之後維持 15 分鐘（一般的更新間隔）。
/// - 拒絕與其他不會很快改變的錯誤：15 分鐘起，每次加倍，最長 6 小時。
#[derive(Debug, Default)]
pub(super) struct Backoff(Mutex<BTreeMap<&'static str, Hold>>);

/// 一個服務目前的等待。
#[derive(Debug, Clone)]
struct Hold {
    times: u32,
    until: Instant,
    /// 比一般的更新間隔短：由連結層自己安排下一次，不等卡片的定時更新
    early: bool,
    /// 開始等待的原因（固定文字）
    text: String,
}

/// 限流時前幾次的間隔（秒）。
const LIMITED_WAITS: [u64; 3] = [60, 300, 900];

impl Backoff {
    const fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, BTreeMap<&'static str, Hold>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(test)]
    fn holds(&self, id: &str, now: Instant) -> bool {
        self.held(id, now).is_some()
    }

    /// 還在等待時，開始等待的原因。
    fn held(&self, id: &str, now: Instant) -> Option<String> {
        let entries = self.entries();
        let hold = entries.get(id).filter(|hold| now < hold.until)?;
        Some(hold.text.clone())
    }

    /// 依失敗的種類拉長間隔；不需要等待的失敗不改變。
    fn extend(&self, id: &'static str, now: Instant, fault: &Fault) {
        if !fault.backs_off() {
            return;
        }
        let limited = fault.is_rate_limit();
        let mut entries = self.entries();
        let times = entries.get(id).map_or(0, |hold| hold.times);
        let own = Duration::from_secs(if limited {
            LIMITED_WAITS[usize::try_from(times).unwrap_or(usize::MAX).min(2)]
        } else {
            (900_u64 << times.min(5)).min(21_600)
        });
        let wait = fault.asked_wait().map_or(own, |asked| own.max(asked));
        let hold = Hold {
            times: times.saturating_add(1),
            until: now + wait,
            early: limited && wait < Duration::from_secs(LIMITED_WAITS[2]),
            text: fault.clone().text(),
        };
        entries.insert(id, hold);
    }

    /// 最早要提早再試一次的服務與時間。
    fn next_early(&self) -> Option<(&'static str, Instant)> {
        self.entries()
            .iter()
            .filter(|(_, hold)| hold.early)
            .map(|(id, hold)| (*id, hold.until))
            .min_by_key(|(_, until)| *until)
    }

    /// 不再提早重試（已經試過，或帳號已經不用這個方式）；間隔照舊。
    fn settle(&self, id: &str, until: Instant) {
        if let Some(hold) = self.entries().get_mut(id).filter(|h| h.until == until) {
            hold.early = false;
        }
    }

    fn clear(&self, id: &str) {
        self.entries().remove(id);
    }
}

static BACKOFF: Backoff = Backoff::new();

/// 最早要提早再試一次的服務與時間（見 [`Backoff`]）。
pub(super) fn next_early_retry() -> Option<(&'static str, Instant)> {
    BACKOFF.next_early()
}

/// 這一次的提早重試已經處理。
pub(super) fn settle_early_retry(id: &str, until: Instant) {
    BACKOFF.settle(id, until);
}

/// 取得用量的共用流程需要知道的事；[`Connector`] 都有這個實作。
pub(super) trait Service {
    /// 保存在本機的憑證
    type Saved: Clone + PartialEq + serde::Serialize + serde::de::DeserializeOwned;
    /// 識別碼，與對照表相同
    fn key(&self) -> &'static str;
    /// 可以連線的主機（完整名稱）
    fn reach(&self) -> &'static [&'static str];
    /// 存取權杖的到期時間（Unix 秒）；不知道或不會到期時為 0
    fn expiry_of(&self, saved: &Self::Saved) -> i64;
    /// 換一組權杖；沒有更新權杖時為 [`Fault::Expired`]
    fn refresh(&self, link: &Link<'_>, saved: &Self::Saved) -> Result<Self::Saved, Fault>;
    /// 有沒有更新權杖
    fn refreshable(&self, saved: &Self::Saved) -> bool;
    /// 讀取用量；可以補上憑證裡的組織或專案
    fn read(&self, link: &Link<'_>, saved: &mut Self::Saved) -> Result<UsageSnapshot, Fault>;
    /// 登出時通知服務作廢權杖（盡力而為）
    fn withdraw(&self, _link: &Link<'_>, _saved: &Self::Saved) {}
}

impl Service for dyn Connector + '_ {
    type Saved = Session;

    fn key(&self) -> &'static str {
        self.id()
    }

    fn reach(&self) -> &'static [&'static str] {
        self.hosts()
    }

    fn expiry_of(&self, saved: &Session) -> i64 {
        saved.expires_at
    }

    fn refresh(&self, link: &Link<'_>, saved: &Session) -> Result<Session, Fault> {
        match self.renew(link, saved) {
            Err(Fault::Lost(_)) if self.renew_only_once() => Err(Fault::Expired),
            Ok(fresh) if fresh.access.is_empty() => Err(unreadable()),
            other => other,
        }
    }

    fn refreshable(&self, saved: &Session) -> bool {
        !saved.refresh.is_empty()
    }

    fn read(&self, link: &Link<'_>, saved: &mut Session) -> Result<UsageSnapshot, Fault> {
        self.usage(link, saved)
    }

    fn withdraw(&self, link: &Link<'_>, saved: &Session) {
        self.revoke(link, saved);
    }
}

pub(crate) fn secret_name(id: &str) -> String {
    format!("ai-{id}")
}

/// 解除安裝後不再記得這個服務上次被拒絕的時間。
pub(crate) fn forget_backoff(id: &'static str) {
    BACKOFF.clear(id);
}

/// 開始一次登入；結束時以 [`keep`] 保存。
pub(super) fn begin(id: &str, data_dir: &Path) -> Result<Claim, String> {
    Claim::begin(data_dir, &secret_name(id)).ok_or_else(|| "憑證名稱無效".to_string())
}

/// 保存登入取得的憑證；登入途中已登出時不保存。
///
/// `trouble` 是登入成功之後、準備帳號時遇到的失敗：被限流時要從那一刻開始等，不能接著又送一次。
pub(super) fn keep<T: serde::Serialize>(
    mut claim: Claim,
    id: &'static str,
    saved: &T,
    trouble: Option<&Fault>,
) -> Result<(), String> {
    save_new(&mut claim, saved)?;
    BACKOFF.clear(id);
    if let Some(fault) = trouble {
        BACKOFF.extend(id, Instant::now(), fault);
    }
    Ok(())
}

/// 保存剛登入取得的憑證；存不進去時說明是保存的問題，不是登入失敗。
fn save_new<T: serde::Serialize>(claim: &mut Claim, saved: &T) -> Result<(), String> {
    write_back(claim, saved).map_err(|fault| match fault {
        Fault::Gone => fault.text(),
        other => format!("{LOGIN_NOT_SAVED}：{}", other.text()),
    })
}

fn write_back<T: serde::Serialize>(claim: &mut Claim, saved: &T) -> Result<(), Fault> {
    let text =
        serde_json::to_string(saved).map_err(|_| Fault::Failed("登入資料無法保存".to_string()))?;
    claim.commit(Some(&text), || {}).map_err(Fault::from)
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
    let mut claim = begin(connector.id(), data_dir)?;
    let session = connector.sign_in(&Link::new(world, connector))?;
    if session.access.is_empty() {
        return Err("權杖回應欄位不完整".to_string());
    }
    save_new(&mut claim, &session)?;
    backoff.clear(connector.id());
    Ok(())
}

/// 讀取用量。
///
/// `fresh` 表示剛登入：權杖才剛發出，用量端點不接受它不代表登入失效，保留登入並回報被拒絕。
pub(super) fn fetch<S: Service + ?Sized>(
    service: &S,
    data_dir: &Path,
    fresh: bool,
) -> FetchOutcome {
    fetch_as(service, &System, data_dir, &BACKOFF, Instant::now(), fresh)
}

#[cfg(test)]
fn fetch_with<S: Service + ?Sized>(
    service: &S,
    world: &dyn World,
    data_dir: &Path,
    backoff: &Backoff,
    at: Instant,
) -> FetchOutcome {
    fetch_as(service, world, data_dir, backoff, at, false)
}

fn fetch_as<S: Service + ?Sized>(
    service: &S,
    world: &dyn World,
    data_dir: &Path,
    backoff: &Backoff,
    at: Instant,
    fresh: bool,
) -> FetchOutcome {
    let id = service.key();
    let name = secret_name(id);
    let (text, mut claim) = match Claim::open(data_dir, &name) {
        Ok(opened) => opened,
        Err(Missing::Unreadable) => {
            return FetchOutcome::Err("登入資料暫時讀不到，稍後再試".to_string());
        }
        Err(Missing::Absent | Missing::Damaged) => return FetchOutcome::SignedOut,
    };
    let Ok(saved) = serde_json::from_str(&text) else {
        return FetchOutcome::SignedOut;
    };
    if let Some(reason) = backoff.held(id, at) {
        // 剛登入就要等：還沒有任何結果可以保留，直接說明原因
        return if fresh {
            FetchOutcome::Err(reason)
        } else {
            FetchOutcome::Later
        };
    }
    let link = Link::requests(world, service.reach());
    let result = read_usage(service, &link, saved, &mut claim);
    // 途中登出：不回報剛才的結果。換成另一次登入時，等下一次用新的登入取得
    if !claim.holds() {
        return match Claim::open(data_dir, &name) {
            Ok(_) | Err(Missing::Unreadable) => FetchOutcome::Later,
            Err(Missing::Absent | Missing::Damaged) => FetchOutcome::SignedOut,
        };
    }
    let result = match result {
        Err(Fault::Expired) if fresh => Err(Fault::Refused),
        other => other,
    };
    match result {
        Ok(snapshot) => {
            backoff.clear(id);
            FetchOutcome::Ok(snapshot)
        }
        // 現有的憑證屬於另一次登入：不能刪，下次再用它取得
        Err(Fault::Gone) => FetchOutcome::Later,
        // 不刪除使用者的金鑰：畫面請他更換或移除，在那之前不再連線
        Err(Fault::KeyRefused) => {
            backoff.clear(id);
            FetchOutcome::SignedOut
        }
        // 需要重新登入：不留下沒有用的權杖
        Err(Fault::Expired) => {
            if let Err(err) = delete_credential(data_dir, &name) {
                tracing::warn!(service = id, error = %err, "失效的登入資料沒有刪除");
            }
            backoff.clear(id);
            FetchOutcome::SignedOut
        }
        Err(fault) => {
            backoff.extend(id, at, &fault);
            FetchOutcome::Err(fault.text())
        }
    }
}

/// 必要時先更新權杖；收到 401 時最多再更新一次。
///
/// 剛更新的權杖仍被用量端點拒絕，不代表登入失效（權杖端點才知道）：保留登入並拉長間隔。
fn read_usage<S: Service + ?Sized>(
    service: &S,
    link: &Link<'_>,
    mut saved: S::Saved,
    claim: &mut Claim,
) -> Result<UsageSnapshot, Fault> {
    let mut renewed = false;
    let expires = service.expiry_of(&saved);
    if expires != 0 && expires <= link.now() + TOKEN_MARGIN_SECS {
        saved = renew(service, link, &saved, claim)?;
        renewed = true;
    }
    loop {
        let before = saved.clone();
        let result = service.read(link, &mut saved);
        if saved != before {
            // 組織只是為了少查一次：存不進去下次再查
            let _ = write_back(claim, &saved);
        }
        match result {
            Err(Fault::Expired) if renewed => return Err(Fault::Refused),
            Err(Fault::Expired) => {
                saved = renew(service, link, &saved, claim)?;
                renewed = true;
            }
            other => return other,
        }
    }
}

/// 更新權杖，寫回之後才使用（多數服務的更新權杖用過就作廢）。
fn renew<S: Service + ?Sized>(
    service: &S,
    link: &Link<'_>,
    saved: &S::Saved,
    claim: &mut Claim,
) -> Result<S::Saved, Fault> {
    if !service.refreshable(saved) {
        return Err(Fault::Expired);
    }
    let fresh = service.refresh(link, saved)?;
    write_back(claim, &fresh).inspect_err(|fault| {
        // 更新途中已登出：換到的新權杖也一併作廢
        if *fault == Fault::Gone {
            service.withdraw(link, &fresh);
        }
    })?;
    Ok(fresh)
}

/// 登出：先刪除本機權杖，再盡力通知服務。
///
/// # Errors
/// 本機權杖刪不掉。
pub(super) fn sign_out<S: Service + ?Sized>(service: &S, data_dir: &Path) -> Result<(), String> {
    sign_out_with(service, &System, data_dir, &BACKOFF)
}

fn sign_out_with<S: Service + ?Sized>(
    service: &S,
    world: &dyn World,
    data_dir: &Path,
    backoff: &Backoff,
) -> Result<(), String> {
    let name = secret_name(service.key());
    let saved = Claim::open(data_dir, &name)
        .ok()
        .and_then(|(text, _)| serde_json::from_str(&text).ok());
    let deleted = delete_credential(data_dir, &name);
    backoff.clear(service.key());
    if let Some(saved) = saved {
        service.withdraw(&Link::requests(world, service.reach()), &saved);
    }
    deleted
}

/// 每一個請求的 `User-Agent`：只說自己是 `DeskKit`。
const USER_AGENT: &str = concat!("DeskKit/", env!("CARGO_PKG_VERSION"));

/// 一次請求實際送出的本文與全部標頭。除了這裡，沒有別的地方會加上標頭。
fn wire<'a>(call: &Call<'a>, bearer: &'a str) -> (Option<String>, Vec<(&'a str, &'a str)>) {
    let mut headers = vec![("Accept", "application/json"), ("User-Agent", USER_AGENT)];
    if !call.bearer.is_empty() {
        headers.push(("Authorization", bearer));
    }
    let body = match call.body {
        Body::None => None,
        Body::Form(fields) => {
            headers.push(("Content-Type", "application/x-www-form-urlencoded"));
            Some(form_encode(fields))
        }
        Body::Json(value) => {
            headers.push(("Content-Type", "application/json"));
            Some(value.to_string())
        }
    };
    headers.extend_from_slice(call.headers);
    (body, headers)
}

/// 實際的網路、瀏覽器與時間。
struct System;

impl World for System {
    fn send(&self, call: &Call<'_>, hosts: &[&str]) -> Result<Reply, Lost> {
        let bearer = format!("Bearer {}", call.bearer);
        let (body, headers) = wire(call, &bearer);
        let request = HttpRequest {
            method: if body.is_some() { "POST" } else { "GET" },
            host: call.host,
            path: call.path,
            headers: &headers,
            body: body.as_ref().map(String::as_bytes),
            max_body_bytes: USAGE_MAX_BODY_BYTES,
            cancel: None,
        };
        // 組織標頭不會在跨主機轉址時移除，所以每一跳都必須在允許清單內
        http::send_bytes_allowlisted(&request, &|host| hosts.contains(&host))
            .map(|reply| Reply {
                status: reply.status,
                wait: reply
                    .retry_after
                    .as_deref()
                    .and_then(|raw| retry_wait(raw, now_unix())),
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
        super::open_login_page(url)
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
        let (sockets, port) = bind_loopback(port)?;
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
        let service = crate::accounts::ai_sign_in_service();
        match wait_for_sign_in(service, &self.sockets, path, state)? {
            CallbackOutcome::Code { code, issuer, .. } => Ok(Grant { code, issuer }),
            _ => Err(LOGIN_DENIED.to_string()),
        }
    }
}

#[cfg(test)]
mod tests;
