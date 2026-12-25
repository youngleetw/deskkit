//! 行事曆連結：ICS 訂閱、Google 日曆與 Microsoft 365 的近期行程同步。
//!
//! 宿主動作（由行事曆小工具以 `deskkit-action://` 發出）：
//! - `calendar/sync`：依小工具設定抓取所有來源並回寫 `calendar_events_state`；
//! - `calendar/connect?google|microsoft`：以系統瀏覽器進行 `OAuth` 授權碼 + PKCE 連結；
//! - `calendar/disconnect?google|microsoft`：刪除保存的權杖。
//!
//! 回寫給小工具的只有行程資料（[`build_events_wire`]）與帳號連結狀態
//! （[`account_wire`]）；權杖、授權碼、用戶端密鑰與 ICS 網址不會出現在任何回寫或記錄中。
//!
//! 身分與權限：`sync` 需 Manifest 宣告 `calendar.sync`，`connect` / `disconnect` 需
//! `calendar.accounts`。帳號權杖依**送出動作的小工具 ID** 分開保存
//! （`secrets/calendar-<供應商>--<編碼後 ID>.bin`），一個小工具無法讀取、使用或刪除
//! 另一個小工具連結的帳號；舊版共用權杖只會遷移給官方行事曆小工具。
#![forbid(unsafe_code)]

mod ics;
pub(crate) mod oauth;
mod pkce;
mod providers;
mod rrule;
pub(crate) mod time;

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::mpsc::Sender;
use std::time::{SystemTime, UNIX_EPOCH};

use deskkit_common::ics_sources;

use self::ics::{LocalOffset, Window};
use self::oauth::{AuthError, Provider};
use self::time::{civil_from_days, compact_date, days_from_civil};
use crate::accounts::{self, Account, ConnectTrack, FeedSync, Health};
use crate::http::{self, HttpRequest};
use crate::{ActionContext, LiveUpdate, spawn_job};

/// 回寫行程資料的設定鍵。
const EVENTS_KEY: &str = "calendar_events_state";
/// 回寫帳號連結狀態的設定鍵。
const ACCOUNT_KEY: &str = "calendar_account_state";
/// 卡面清單最多回寫的行程筆數。
const MAX_WIRE_EVENTS: usize = 20;
/// 清單涵蓋的天數（今天起）。
const LIST_DAYS: i64 = 14;
/// 標題與地點的字元上限。
const MAX_TITLE_CHARS: usize = 80;
const MAX_LOCATION_CHARS: usize = 40;
/// 行程網頁連結的長度上限；更長的不附連結。
const MAX_LINK_CHARS: usize = 900;
/// 單一 ICS 訂閱的回應大小上限。
const MAX_ICS_BYTES: usize = 8 * 1024 * 1024;
/// 最多同時訂閱的 ICS 網址數。
const MAX_ICS_URLS: usize = 4;

/// 行程來源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    /// ICS 訂閱
    Ics,
    /// Google 日曆
    Google,
    /// Microsoft 365 / Outlook
    Microsoft,
}

impl Source {
    const fn code(self) -> char {
        match self {
            Self::Ics => 'i',
            Self::Google => 'g',
            Self::Microsoft => 'm',
        }
    }
}

/// 已正規化的單一行程實例。
///
/// 全天行程的 `start`/`end` 為 epoch 天數（`end` 不含）；計時行程為 UNIX 秒。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CalEvent {
    /// 是否為全天行程
    pub all_day: bool,
    /// 開始（天數或秒）
    pub start: i64,
    /// 結束（天數或秒）
    pub end: i64,
    /// 標題（未清洗）
    pub title: String,
    /// 地點（未清洗）
    pub location: String,
    /// 行程自己附的網頁（未檢查）；沒有時為空字串
    pub link: String,
    /// 來源
    pub source: Source,
}

/// 清洗要回寫給小工具的文字：移除控制字元與線路分隔字元、壓縮空白並限制長度。
fn sanitize(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    let mut pending_space = false;
    for ch in text.chars() {
        let mapped = match ch {
            '|' => '/',
            ';' => ',',
            c if c.is_control() || c.is_whitespace() || matches!(c, '\u{2028}' | '\u{2029}') => ' ',
            c => c,
        };
        if mapped == ' ' {
            pending_space = count > 0;
            continue;
        }
        let needed = usize::from(pending_space) + 1;
        if count + needed > max_chars {
            out.push('…');
            break;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(mapped);
        count += needed;
    }
    out
}

/// 可以交給瀏覽器的行程連結：公開網站的 `https://`，不帶帳號密碼或自訂連接埠。
///
/// 連結常由別人寫在邀請裡，所以用正式的解析器取出主機；卡片開啟前會顯示它。
fn safe_link(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    // 訂閱用的 `webcal://` 會被視為 https，行程的網頁不接受
    let https = raw.get(..8)?.eq_ignore_ascii_case("https://");
    let target = deskkit_common::net_guard::parse_outbound_url(raw)
        .ok()
        .filter(|_| https)?;
    // 線路的分隔字元
    let path = target
        .path_and_query
        .replace(';', "%3B")
        .replace('|', "%7C");
    let host = if target.host.contains(':') {
        format!("[{}]", target.host)
    } else {
        target.host
    };
    let link = format!("https://{host}{path}");
    (link.is_ascii() && link.len() <= MAX_LINK_CHARS).then_some(link)
}

/// `calendar/open?<連結>` 要開啟的連結：必須就是這個小工具行程資料裡的其中一筆。
#[must_use]
pub fn event_link<'a>(config: &BTreeMap<String, String>, action_path: &'a str) -> Option<&'a str> {
    let link = action_path.trim().strip_prefix("calendar/open?")?;
    config
        .get(EVENTS_KEY)?
        .split(';')
        .filter_map(|field| field.strip_prefix("ev="))
        .any(|row| row.split('|').nth(6) == Some(link))
        .then_some(link)
        .filter(|link| safe_link(link).as_deref() == Some(*link))
}

/// 行程在本機時區的顯示區間。
struct LocalSpan {
    start_day: i64,
    /// 結束日（不含）
    end_day: i64,
    /// 開始的當日分鐘（全天為 `None`）
    start_min: Option<i64>,
    /// 結束所在日與當日分鐘（全天為 `None`）
    end_at: Option<(i64, i64)>,
}

fn local_span(event: &CalEvent, local: LocalOffset<'_>) -> LocalSpan {
    if event.all_day {
        return LocalSpan {
            start_day: event.start,
            end_day: event.end.max(event.start + 1),
            start_min: None,
            end_at: None,
        };
    }
    let end = event.end.max(event.start);
    let local_start = event.start + i64::from(local(event.start)) * 60;
    let local_end = end + i64::from(local(end)) * 60;
    // 結束在午夜整點的行程不佔用隔天。
    let last_instant = if local_end > local_start {
        local_end - 1
    } else {
        local_end
    };
    LocalSpan {
        start_day: local_start.div_euclid(86_400),
        end_day: last_instant.div_euclid(86_400) + 1,
        start_min: Some(local_start.rem_euclid(86_400) / 60),
        end_at: Some((
            local_end.div_euclid(86_400),
            local_end.rem_euclid(86_400) / 60,
        )),
    }
}

fn clock(minutes: i64) -> String {
    format!("{:02}{:02}", minutes / 60, minutes % 60)
}

/// 月曆標記與清單所需的日期範圍（本機 epoch 天數）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Horizon {
    today: i64,
    /// 本月 1 日
    marks_start: i64,
    /// 下下月 1 日（不含）
    marks_end: i64,
}

impl Horizon {
    fn at(now_utc: i64, local: LocalOffset<'_>) -> Self {
        let today = (now_utc + i64::from(local(now_utc)) * 60).div_euclid(86_400);
        let (year, month, _) = civil_from_days(today);
        let index = year * 12 + i64::from(month) - 1 + 2;
        let end_month = u32::try_from(index.rem_euclid(12)).unwrap_or(0) + 1;
        Self {
            today,
            marks_start: days_from_civil(year, month, 1),
            marks_end: days_from_civil(index.div_euclid(12), end_month, 1),
        }
    }

    /// 需要向來源查詢的日期視窗（涵蓋月曆標記與清單範圍）。
    fn fetch_window(self) -> Window {
        Window {
            start_day: self.marks_start,
            end_day: self.marks_end.max(self.today + LIST_DAYS + 1),
        }
    }
}

/// 組出 `calendar_events_state` 線路字串。
///
/// 格式（單行，`;` 分隔的 `鍵=值`）：
/// `v1;tz=<本機 UTC 偏移分鐘>;at=<同步 UNIX 秒>;st=<ok|partial|err|none>;`
/// `marks=<YYYYMMDD>:<每日 0/1>;ev=<YYYYMMDD>|<HHMM 或 A>|<HHMM 或空>|<i/g/m>|<標題>|<地點>[|<連結>];…`
pub(crate) fn build_events_wire(
    events: &[CalEvent],
    status: &str,
    now_utc: i64,
    local: LocalOffset<'_>,
) -> String {
    let horizon = Horizon::at(now_utc, local);
    let mark_days = usize::try_from(horizon.marks_end - horizon.marks_start).unwrap_or(0);
    let mut marks = vec![b'0'; mark_days];
    let mut rows: Vec<(i64, bool, i64, String, String)> = Vec::new();
    for event in events {
        let span = local_span(event, local);
        for day in span.start_day.max(horizon.marks_start)..span.end_day.min(horizon.marks_end) {
            if let Some(slot) = usize::try_from(day - horizon.marks_start)
                .ok()
                .and_then(|i| marks.get_mut(i))
            {
                *slot = b'1';
            }
        }
        let upcoming = span.end_day > horizon.today
            && span.start_day < horizon.today + LIST_DAYS
            && (event.all_day || event.end.max(event.start + 60) > now_utc);
        if !upcoming {
            continue;
        }
        let shown_day = span.start_day.max(horizon.today);
        let start_label = match span.start_min {
            Some(minutes) if span.start_day == shown_day => clock(minutes),
            _ => "A".to_string(),
        };
        let end_label = match span.end_at {
            Some((day, minutes)) if day == shown_day && start_label != "A" => clock(minutes),
            _ => String::new(),
        };
        let title = match sanitize(&event.title, MAX_TITLE_CHARS) {
            empty if empty.is_empty() => "（無標題）".to_string(),
            title => title,
        };
        let mut row = format!(
            "{}|{start_label}|{end_label}|{}|{title}|{}",
            compact_date(shown_day),
            event.source.code(),
            sanitize(&event.location, MAX_LOCATION_CHARS),
        );
        if let Some(link) = safe_link(&event.link) {
            row.push('|');
            row.push_str(&link);
        }
        let dedup_key = format!("{shown_day}|{start_label}|{title}");
        rows.push((
            shown_day,
            start_label != "A",
            span.start_min.unwrap_or(0),
            dedup_key,
            row,
        ));
    }
    rows.sort();
    let mut seen = HashSet::new();
    let mut wire = format!(
        "v1;tz={};at={now_utc};st={status};marks={}:{}",
        local(now_utc),
        compact_date(horizon.marks_start),
        String::from_utf8_lossy(&marks),
    );
    for (_, _, _, key, row) in rows {
        if seen.len() >= MAX_WIRE_EVENTS {
            break;
        }
        if seen.insert(key) {
            wire.push_str(";ev=");
            wire.push_str(&row);
        }
    }
    wire
}

/// 組出 `calendar_account_state` 線路字串：
/// `v1;g=<none|connected|pending|error>;m=<…>[;at=<UNIX 秒>;msg=<訊息>]`。
pub(crate) fn account_wire(google: &str, microsoft: &str, message: Option<(i64, &str)>) -> String {
    let mut wire = format!("v1;g={google};m={microsoft}");
    if let Some((at, text)) = message {
        let _ = write!(wire, ";at={at};msg={}", sanitize(text, 60));
    }
    wire
}

/// 本機已有連結時的帳號狀態（`calendar_account_state` 的值）；都沒有連結時為 `None`。
pub(crate) fn linked_wire(widget_id: &str, data_dir: &std::path::Path) -> Option<String> {
    let label = |linked: bool| if linked { "connected" } else { "none" };
    let google = oauth::is_connected(widget_id, Provider::Google, data_dir);
    let microsoft = oauth::is_connected(widget_id, Provider::Microsoft, data_dir);
    (google || microsoft).then(|| account_wire(label(google), label(microsoft), None))
}

/// 刪除指定小工具在 `<data_dir>\secrets` 保存的 Google／Microsoft 行事曆權杖（只刪本機檔案，不連網）。
///
/// 移除第三方小工具套件時呼叫；權杖本來就依小工具 ID 隔離，不會影響其他小工具。
pub fn forget_widget_tokens(widget_id: &str, data_dir: &std::path::Path) {
    oauth::forget_widget_tokens(widget_id, data_dir);
    if let Err(err) = crate::todo::forget_edits(widget_id, data_dir) {
        tracing::warn!(error = %err, "還沒存回帳號的待辦修改沒有刪除，已停止送出");
    }
}

/// 產生離屏預覽與截圖用的示範行程線路字串（以 `now_unix_secs` 當日為基準；不連線、不含真實資料）。
#[must_use]
pub fn preview_events_state(now_unix_secs: i64) -> String {
    let local: LocalOffset<'_> = &time::local_offset_minutes;
    let tz_secs = i64::from(local(now_unix_secs)) * 60;
    let today = (now_unix_secs + tz_secs).div_euclid(86_400);
    let at = |day: i64, minutes: i64| day * 86_400 + minutes * 60 - tz_secs;
    let soon = ((now_unix_secs + tz_secs).rem_euclid(86_400) / 1_800 + 2) * 30;
    let event = |all_day, start, end, title: &str, location: &str, source| CalEvent {
        all_day,
        start,
        end,
        title: title.to_string(),
        location: location.to_string(),
        link: String::new(),
        source,
    };
    let events = [
        event(
            false,
            at(today, soon),
            at(today, soon + 90),
            "設計評審",
            "3F 會議室",
            Source::Google,
        ),
        event(
            false,
            at(today + 1, 600),
            at(today + 1, 630),
            "牙醫回診",
            "",
            Source::Microsoft,
        ),
        event(true, today + 1, today + 2, "繳信用卡費", "", Source::Ics),
        event(true, today + 3, today + 5, "台南出差", "", Source::Ics),
        event(
            false,
            at(today + 6, 1_140),
            at(today + 6, 1_260),
            "家庭聚餐",
            "",
            Source::Google,
        ),
    ];
    build_events_wire(&events, "ok", now_unix_secs, local)
}

fn now_utc_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// 拆出設定中的 ICS 網址（以空白或逗號分隔，最多 [`MAX_ICS_URLS`] 個）。
fn ics_urls(config: &BTreeMap<String, String>) -> Vec<String> {
    config
        .get("ics_url")
        .map(|raw| {
            raw.split(|c: char| c.is_whitespace() || c == ',')
                .filter(|part| !part.is_empty())
                .take(MAX_ICS_URLS)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// 下載並解析單一 ICS 訂閱。錯誤訊息為固定分類，不含網址。
fn fetch_ics(
    url: &str,
    window: Window,
    local: LocalOffset<'_>,
) -> Result<ics::Calendar, &'static str> {
    // 正式 URL 解析 + 只允許公開位址的 https（本機、內網、雲端中繼資料位址在送出前就拒絕）
    let target = deskkit_common::net_guard::parse_outbound_url(url).map_err(|denied| {
        if denied == deskkit_common::net_guard::OutboundDenied::PrivateAddress {
            "網址指向本機或內部網路，已拒絕"
        } else {
            "網址無效（只支援 https）"
        }
    })?;
    let headers = [("Accept", "text/calendar, text/plain;q=0.8")];
    let mut request = HttpRequest::get(&target.host, &target.path_and_query);
    request.headers = &headers;
    request.max_body_bytes = MAX_ICS_BYTES;
    let response = http::send(&request).map_err(|_| "連線失敗或回應過大")?;
    if !(200..300).contains(&response.status) {
        return Err("伺服器拒絕存取");
    }
    if !ics::looks_like_calendar(&response.body) {
        return Err("內容不是 iCalendar");
    }
    Ok(ics::parse_calendar(&response.body, window, local))
}

/// 一次背景工作所需的設定快照（不含任何權杖）。
struct Job {
    /// 套件 ID：帳號權杖以套件為單位共用（同一套件的多個實例連結同一個帳號）
    widget_id: String,
    /// 實例鍵：結果送回這個實例，同時進行中的同步也以實例為單位去重
    target: String,
    data_dir: PathBuf,
    config: BTreeMap<String, String>,
    tx: Sender<LiveUpdate>,
}

static SYNCING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// `SYNCING` 鍵的 RAII 清理：即使 `sync_now` 在工作執行緒內 panic，鍵也會被移除，
/// 否則該小工具之後每次 `sync` 都會提前返回，直到應用程式重新啟動。
struct SyncingGuard(String);

impl Drop for SyncingGuard {
    fn drop(&mut self) {
        SYNCING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|id| id != &self.0);
    }
}

impl Job {
    fn send(&self, key: &str, value: String) {
        let _ = self.tx.send(LiveUpdate {
            widget_id: self.target.clone(),
            key: key.to_string(),
            value,
        });
    }

    /// 舊版共用權杖遷移給官方行事曆小工具（其他小工具不受影響）。
    fn adopt_legacy_tokens(&self) {
        for provider in [Provider::Google, Provider::Microsoft] {
            oauth::adopt_legacy_token(&self.widget_id, provider, &self.data_dir);
        }
    }

    fn account_label(&self, provider: Provider, failed: bool) -> &'static str {
        if !oauth::is_connected(&self.widget_id, provider, &self.data_dir) {
            "none"
        } else if failed {
            "error"
        } else {
            "connected"
        }
    }

    fn send_account(&self, google_failed: bool, ms_failed: bool, message: Option<&str>) {
        let wire = account_wire(
            self.account_label(Provider::Google, google_failed),
            self.account_label(Provider::Microsoft, ms_failed),
            message.map(|text| (now_utc_secs(), text)),
        );
        self.send(ACCOUNT_KEY, wire);
    }

    /// 抓取已連結帳號的行程；回傳 `None` 表示未連結（不算失敗）。
    fn fetch_account(
        &self,
        provider: Provider,
        from_utc: i64,
        to_utc: i64,
    ) -> Option<Result<Vec<CalEvent>, AuthError>> {
        if !oauth::is_connected(&self.widget_id, provider, &self.data_dir) {
            return None;
        }
        let result = oauth::client_config(provider, &self.config)
            .map_err(|_| AuthError::NeedsReconnect)
            .and_then(|client| {
                oauth::access_token(&self.widget_id, provider, &client, &self.data_dir)
            })
            .and_then(|token| {
                let fetched = match provider {
                    Provider::Google => providers::fetch_google(&token, from_utc, to_utc),
                    Provider::Microsoft => providers::fetch_microsoft(&token, from_utc, to_utc),
                    // 待辦供應商不參與行事曆同步，僅維持 exhaustiveness。
                    Provider::GoogleTasks | Provider::MicrosoftTodo => Ok(Vec::new()),
                };
                fetched.map_err(|reason| {
                    tracing::debug!(provider = provider.label(), %reason, "行事曆帳號行程查詢失敗");
                    AuthError::Unavailable
                })
            });
        Some(result)
    }

    fn sync(&self) {
        {
            let mut active = SYNCING
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if active.contains(&self.target) {
                // 進行中的那一次結束時會回報結果
                return;
            }
            active.push(self.target.clone());
        }
        let _guard = SyncingGuard(self.target.clone());
        self.sync_now();
    }

    fn sync_now(&self) {
        let local: LocalOffset<'_> = &time::local_offset_minutes;
        let now = now_utc_secs();
        let window = Horizon::at(now, local).fetch_window();
        let (from_utc, to_utc) = (
            (window.start_day - 1) * 86_400,
            (window.end_day + 1) * 86_400,
        );
        let mut events = Vec::new();
        let (mut attempted, mut failed) = (0_u32, 0_u32);
        let mut feeds = Vec::new();
        for url in ics_urls(&self.config) {
            attempted += 1;
            let fetched = fetch_ics(&url, window, local);
            let id = ics_sources::fingerprint(&url);
            match fetched {
                Ok(mut found) => {
                    let name = found.name.take();
                    feeds.push(FeedSync::Done {
                        id,
                        name: name.and_then(|n| ics_sources::display_name(&url, &n)),
                    });
                    events.append(&mut found.events);
                }
                Err(reason) => {
                    feeds.push(FeedSync::Failed { id });
                    failed += 1;
                    tracing::debug!(reason, "ICS 訂閱同步失敗");
                }
            }
        }
        let mut account_failed = [false, false];
        let mut health = Vec::new();
        for (slot, provider) in [Provider::Google, Provider::Microsoft]
            .into_iter()
            .enumerate()
        {
            match self.fetch_account(provider, from_utc, to_utc) {
                None => {}
                Some(Ok(mut found)) => {
                    attempted += 1;
                    events.append(&mut found);
                    health.push((Account::from_oauth(provider), Health::Ok));
                }
                Some(Err(reason)) => {
                    health.push((Account::from_oauth(provider), Health::from_auth(&reason)));
                    attempted += 1;
                    failed += 1;
                    if let Some(flag) = account_failed.get_mut(slot) {
                        *flag = true;
                    }
                }
            }
        }
        accounts::record_sync(&self.widget_id, &health, &feeds);
        let status = match (attempted, failed) {
            (0, _) => "none",
            (_, 0) => "ok",
            (a, f) if f >= a => "err",
            _ => "partial",
        };
        self.send(EVENTS_KEY, build_events_wire(&events, status, now, local));
        self.send_account(account_failed[0], account_failed[1], None);
        crate::report_refresh(
            &self.tx,
            &self.target,
            if status == "err" {
                deskkit_common::refresh::Outcome::Failed
            } else {
                deskkit_common::refresh::Outcome::Done
            },
        );
    }

    fn connect(&self, provider: Provider, track: ConnectTrack) {
        let client = match oauth::client_config(provider, &self.config) {
            Ok(client) => client,
            Err(message) => {
                track.finish(Err(&message));
                self.send_account(false, false, Some(&message));
                return;
            }
        };
        let waiting = format!("請在瀏覽器登入 {}", provider.label());
        let on_waiting = || {
            track.waiting();
            self.send_pending(provider, &waiting);
        };
        let result = oauth::run_connect(
            &self.widget_id,
            provider,
            &client,
            &self.data_dir,
            &on_waiting,
        );
        track.finish(result.as_ref().map_err(String::as_str));
        match result {
            Ok(()) => {
                let done = format!("{} 日曆已連結", provider.label());
                self.send_account(false, false, Some(&done));
                self.sync();
            }
            Err(message) => self.send_account(false, false, Some(&message)),
        }
    }

    fn send_pending(&self, provider: Provider, message: &str) {
        let (google, microsoft) = match provider {
            Provider::Google => ("pending", self.account_label(Provider::Microsoft, false)),
            Provider::Microsoft => (self.account_label(Provider::Google, false), "pending"),
            // 待辦供應商不經過行事曆流程，僅維持 exhaustiveness。
            Provider::GoogleTasks | Provider::MicrosoftTodo => ("none", "none"),
        };
        let wire = account_wire(google, microsoft, Some((now_utc_secs(), message)));
        self.send(ACCOUNT_KEY, wire);
    }

    fn disconnect(&self, provider: Provider, leaving: ConnectTrack) {
        let removed = oauth::disconnect(&self.widget_id, provider, &self.data_dir);
        accounts::end_disconnect(leaving, &removed);
        let done = match removed {
            Ok(()) => format!("{} 日曆已中斷連結", provider.label()),
            Err(_) => accounts::DISCONNECT_FAILED.to_string(),
        };
        self.send_account(false, false, Some(&done));
        self.sync();
    }
}

/// 處理屬於本模組的宿主動作；非本模組路徑回傳 `false`。
pub(crate) fn handle(action_path: &str, ctx: &ActionContext<'_>, tx: &Sender<LiveUpdate>) -> bool {
    let Some(rest) = action_path.trim().strip_prefix("calendar/") else {
        return false;
    };
    let (verb, arg) = rest.split_once('?').unwrap_or((rest, ""));
    let provider = Provider::from_arg(arg);
    if !matches!(
        (verb, provider),
        ("sync", _) | ("connect" | "disconnect", Some(_))
    ) {
        return false;
    }
    // 以送出動作的小工具之 Manifest 檢查；權杖與行程資料皆以其 widget_id 隔離
    let required = if verb == "sync" {
        deskkit_common::host_actions::PERM_CALENDAR_SYNC
    } else {
        deskkit_common::host_actions::PERM_CALENDAR_ACCOUNTS
    };
    if !ctx.permits(required) {
        return true;
    }
    let job = Job {
        widget_id: ctx.widget_id.to_string(),
        target: ctx.instance_key.to_string(),
        data_dir: ctx.data_dir.to_path_buf(),
        // 網址與用戶端憑證會決定連線目標與身分：只取宿主核可的連線設定（使用者安裝的套件
        // 只有使用者自己輸入過的值，Manifest 預設值不會被拿去連線）；只保留本模組用得到的鍵
        config: ctx
            .connection_config
            .iter()
            .filter(|(key, _)| {
                matches!(
                    key.as_str(),
                    "ics_url" | "google_client_id" | "google_client_secret" | "ms_client_id"
                )
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        tx: tx.clone(),
    };
    match (verb, provider) {
        ("connect", Some(provider)) => {
            let track = ConnectTrack::begin(Account::from_oauth(provider), &job.widget_id);
            spawn_job("calendar-connect", move || {
                job.adopt_legacy_tokens();
                job.connect(provider, track);
            });
        }
        ("disconnect", Some(provider)) => {
            let leaving = ConnectTrack::leaving(Account::from_oauth(provider), &job.widget_id);
            spawn_job("calendar-disconnect", move || {
                job.adopt_legacy_tokens();
                job.disconnect(provider, leaving);
            });
        }
        _ => spawn_job("calendar-sync", move || {
            job.adopt_legacy_tokens();
            job.sync();
        }),
    }
    true
}

#[cfg(test)]
#[path = "calendar/wire_tests.rs"]
mod tests;
