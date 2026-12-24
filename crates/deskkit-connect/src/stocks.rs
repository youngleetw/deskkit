//! 股市報價連結：受理 `stocks/sync?<以逗號分隔的代號>`，於背景執行緒抓取報價後以
//! `stocks_live_state` 回寫小工具。
//!
//! 資料來源（皆為免金鑰公開端點，請求不含任何使用者資訊）：
//! - 台股與台股指數：證交所 MIS 即時端點（`mis.twse.com.tw`），單次請求批次查詢；
//!   只輸入數字代號時同時查上市（`tse_`）與上櫃（`otc_`）。
//! - 美股／其他市場／指數：Yahoo Finance chart 端點（`query1`，失敗退回 `query2`），
//!   同一回應含近一個月日收盤，可直接作為走勢線。
//! - 台股走勢線：同一 Yahoo 端點的 `<代號>.TW`／`.TWO` 日收盤（快取 6 小時）；拿不到就不提供。
//! - 證交所端點失敗時，台股報價退回 Yahoo 的 `<代號>.TW`／`.TWO`。
//!
//! 線路格式（單行）：`1|<抓取時間 UNIX 秒>|<本機時區偏移分鐘>` 後接多筆以 `;` 分隔的
//! `<代號>|<名稱>|<幣別>|<現價>|<昨收>|<報價時間 UNIX 秒>|<走勢點,以逗號分隔>`；
//! 抓取失敗的代號只保留代號、其餘欄位留空，由小工具保留上一筆資料；來源明確回覆沒有這個代號時，
//! 名稱欄為 [`UNKNOWN_SYMBOL`]、其餘留空（舊版小工具視為抓取失敗）。
//! 抓取失敗但先前成功過的代號帶著上一次的報價，並在第八欄寫明那一次的抓取時間（見 [`remember`]）；
//! 沒有第八欄的就是這一次取得的報價。
#![forbid(unsafe_code)]

use deskkit_common::config_list::index_name;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Mutex;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::http::{self, HttpRequest};
use crate::{ActionContext, LiveUpdate, local_time, report_refresh, spawn_job};
use deskkit_common::refresh::Outcome as RefreshOutcome;

const ACTION_PREFIX: &str = "stocks/sync?";
const LIVE_KEY: &str = "stocks_live_state";
/// 顯示這些報價的套件。
const WIDGET_ID: &str = "com.deskkit.stocks";
const WIRE_VERSION: &str = "1";
/// 線路格式中，來源沒有這個代號的記號。
const UNKNOWN_SYMBOL: &str = "?";
const MAX_SYMBOLS: usize = 12;
const MAX_SYMBOL_LEN: usize = 16;
const MAX_NAME_CHARS: usize = 48;
const MAX_SPARK_POINTS: usize = 30;
const MIN_SPARK_POINTS: usize = 5;
/// 同一小工具、同一組代號兩次抓取之間的最短間隔（宿主端保底節流）。
const MIN_SYNC_GAP: Duration = Duration::from_secs(15);
const HISTORY_TTL: Duration = Duration::from_secs(6 * 3600);
const HISTORY_RETRY: Duration = Duration::from_secs(30 * 60);
const HISTORY_CACHE_LIMIT: usize = 64;
const TWSE_HOST: &str = "mis.twse.com.tw";
const YAHOO_HOSTS: [&str; 2] = ["query1.finance.yahoo.com", "query2.finance.yahoo.com"];
const TAIPEI_OFFSET_S: u64 = 8 * 3600;
const DAY_S: i64 = 86_400;

/// 各（小工具, 代號清單）最近一次開始抓取的時間。
static LAST_SYNC: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());
/// 台股日收盤歷史快取：Yahoo 代號 →（取得時間, 交易日序與收盤價）。
static HISTORY: Mutex<BTreeMap<String, (Instant, DailySeries)>> = Mutex::new(BTreeMap::new());

/// 依交易日排序的（交易日序, 收盤價）；交易日序為交易所當地日期自 1970-01-01 起算的天數。
type DailySeries = Vec<(i64, f64)>;

/// 報價查詢路徑。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Route {
    /// 證交所 MIS：`code` 為查詢代號，`channels` 為要查的市場（`tse`／`otc`）
    Twse {
        code: String,
        channels: &'static [&'static str],
    },
    /// Yahoo Finance chart（代號即顯示代號）
    Yahoo,
}

/// 使用者輸入的一個代號與其查詢路徑。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    display: String,
    route: Route,
}

impl Target {
    fn classify(symbol: &str) -> Self {
        let route = match symbol {
            "^TWII" => Route::Twse {
                code: "t00".to_string(),
                channels: &["tse"],
            },
            "^TWOII" => Route::Twse {
                code: "o00".to_string(),
                channels: &["otc"],
            },
            _ => {
                if let Some(code) = symbol.strip_suffix(".TWO").filter(|c| is_tw_code(c)) {
                    Route::Twse {
                        code: code.to_string(),
                        channels: &["otc"],
                    }
                } else if let Some(code) = symbol.strip_suffix(".TW").filter(|c| is_tw_code(c)) {
                    Route::Twse {
                        code: code.to_string(),
                        channels: &["tse"],
                    }
                } else if is_tw_code(symbol) {
                    Route::Twse {
                        code: symbol.to_string(),
                        channels: &["tse", "otc"],
                    }
                } else {
                    Route::Yahoo
                }
            }
        };
        Self {
            display: symbol.to_string(),
            route,
        }
    }

    /// 此代號在 Yahoo 的對應代號（台股依市場加 `.TW`／`.TWO`；指數沿用原代號）。
    fn yahoo_symbols(&self) -> Vec<String> {
        match &self.route {
            Route::Yahoo => vec![self.display.clone()],
            Route::Twse { .. } if self.display.starts_with('^') => vec![self.display.clone()],
            Route::Twse { code, channels } => channels
                .iter()
                .map(|ch| yahoo_tw_symbol(code, ch))
                .collect(),
        }
    }
}

fn yahoo_tw_symbol(code: &str, channel: &str) -> String {
    let suffix = if channel == "otc" { "TWO" } else { "TW" };
    format!("{code}.{suffix}")
}

/// 台股代號：數字開頭、4–6 碼英數（如 `2330`、`0050`、`00679B`）。
fn is_tw_code(symbol: &str) -> bool {
    (4..=6).contains(&symbol.len())
        && symbol.starts_with(|c: char| c.is_ascii_digit())
        && symbol.chars().all(|c| c.is_ascii_alphanumeric())
}

/// 解析動作查詢字串中的代號清單：轉大寫、去重、濾除不合法字元並限制數量。
fn parse_symbols(raw: &str) -> Vec<Target> {
    let mut seen: Vec<String> = Vec::new();
    for part in raw.split([',', ';', ' ', '\t', '，', '、', '；']) {
        let symbol = part.trim().to_ascii_uppercase();
        let valid = !symbol.is_empty()
            && symbol.len() <= MAX_SYMBOL_LEN
            && symbol
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '^' | '.' | '-' | '='));
        if valid && !seen.contains(&symbol) {
            seen.push(symbol);
        }
        if seen.len() >= MAX_SYMBOLS {
            break;
        }
    }
    seen.iter().map(|s| Target::classify(s)).collect()
}

/// 一筆成功取得的報價。
#[derive(Debug, Clone, PartialEq)]
struct Quote {
    symbol: String,
    name: String,
    currency: String,
    price: f64,
    prev_close: Option<f64>,
    time_s: u64,
    spark: Vec<f64>,
}

/// 一個代號的查詢結果。
#[derive(Debug, Clone, PartialEq)]
enum Outcome {
    Quote(Quote),
    /// 來源明確回覆沒有這個代號
    Unknown,
    /// 沒有連上來源，或回應不完整：不能說代號有錯
    Failed,
}

/// 證交所 MIS 的一次回應。
#[derive(Debug, Clone, PartialEq)]
struct TwseReply {
    items: Vec<TwseItem>,
    /// 有這一檔、但目前沒有任何價格的代號
    unpriced: Vec<String>,
}

/// 證交所 MIS 回應中的一檔商品。
#[derive(Debug, Clone, PartialEq)]
struct TwseItem {
    code: String,
    channel: String,
    name: String,
    price: f64,
    prev_close: Option<f64>,
    time_s: u64,
}

/// Yahoo chart 回應的報價與日收盤序列。
#[derive(Debug, Clone, PartialEq)]
struct YahooChart {
    name: String,
    currency: String,
    price: f64,
    prev_close: Option<f64>,
    time_s: u64,
    /// 報價時間在交易所當地的交易日序
    quote_day: i64,
    series: DailySeries,
}

/// 把 JSON 數字或數字字串解析為有限正數。
fn positive(value: &Value) -> Option<f64> {
    let number = match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }?;
    (number.is_finite() && number > 0.0).then_some(number)
}

/// 取五檔報價字串（`2110.0000_2105.0000_`）的第一檔。
fn first_level(value: &Value) -> Option<f64> {
    let first = value.as_str()?.split('_').next()?;
    positive(&Value::String(first.to_string()))
}

/// 目前價格與昨收。成交價 `z` 可能為 `-`（尚未撮合）：依序退回最佳買價、最佳賣價。
/// 只有昨收時以昨收作為價格，但不提供昨收：今天還沒有價格，不能算出「漲跌 0%」。
fn twse_price(item: &Value) -> Option<(f64, Option<f64>)> {
    let previous = positive(&item["y"]);
    positive(&item["z"])
        .or_else(|| first_level(&item["b"]))
        .or_else(|| first_level(&item["a"]))
        .map_or_else(
            || previous.map(|close| (close, None)),
            |price| Some((price, previous)),
        )
}

/// 解析證交所 MIS `getStockInfo.jsp` 回應；查無資料的佔位項目會被略過。
///
/// 每個查詢的頻道至少有一個佔位項目：回報錯誤碼或完全沒有項目時是服務異常，不是查無代號。
fn parse_twse(body: &str) -> Result<TwseReply, String> {
    let root: Value =
        serde_json::from_str(body.trim()).map_err(|e| format!("證交所回應不是合法 JSON: {e}"))?;
    let items = root["msgArray"]
        .as_array()
        .filter(|items| !items.is_empty())
        .ok_or_else(|| "證交所回應沒有 msgArray".to_string())?;
    if let Some(code) = root["rtcode"].as_str().filter(|code| *code != "0000") {
        return Err(format!("證交所回應錯誤碼 {code}"));
    }
    let mut unpriced = Vec::new();
    let items = items
        .iter()
        .filter_map(|item| {
            let code = item["c"].as_str().filter(|c| !c.is_empty())?;
            let Some((price, prev_close)) = twse_price(item) else {
                unpriced.push(code.to_string());
                return None;
            };
            let time_ms = match &item["tlong"] {
                Value::String(s) => s.trim().parse::<u64>().ok(),
                other => other.as_u64(),
            };
            Some(TwseItem {
                code: code.to_string(),
                channel: item["ex"].as_str().unwrap_or("tse").to_string(),
                name: item["n"].as_str().unwrap_or(code).to_string(),
                price,
                prev_close,
                time_s: time_ms.unwrap_or(0) / 1000,
            })
        })
        .collect();
    Ok(TwseReply { items, unpriced })
}

/// Yahoo 自己回覆的「沒有這個代號」（代理伺服器或網址改變造成的 404 不算）。
fn yahoo_says_unknown(body: &str) -> bool {
    serde_json::from_str::<Value>(body.trim())
        .is_ok_and(|root| root["chart"]["error"]["code"].as_str() == Some("Not Found"))
}

/// 解析 Yahoo Finance chart 回應。
fn parse_yahoo_chart(body: &str) -> Result<YahooChart, String> {
    let root: Value =
        serde_json::from_str(body.trim()).map_err(|e| format!("Yahoo 回應不是合法 JSON: {e}"))?;
    let result = &root["chart"]["result"][0];
    let meta = &result["meta"];
    let price =
        positive(&meta["regularMarketPrice"]).ok_or_else(|| "Yahoo 回應缺少成交價".to_string())?;
    let gmt_offset = meta["gmtoffset"].as_i64().unwrap_or(0);
    let time_s = meta["regularMarketTime"].as_u64().unwrap_or(0);
    let day_of = |ts: i64| ts.saturating_add(gmt_offset).div_euclid(DAY_S);
    let quote_day = day_of(i64::try_from(time_s).unwrap_or(0));

    let mut series = DailySeries::new();
    if let (Some(stamps), Some(closes)) = (
        result["timestamp"].as_array(),
        result["indicators"]["quote"][0]["close"].as_array(),
    ) {
        for (stamp, close) in stamps.iter().zip(closes) {
            if let (Some(ts), Some(close)) = (stamp.as_i64(), positive(close)) {
                series.push((day_of(ts), close));
            }
        }
    }

    // 昨收：報價日之前最後一個交易日的收盤（`chartPreviousClose` 是整段區間之前的收盤，不可用）
    let prev_close = series
        .iter()
        .rev()
        .find(|(day, _)| *day < quote_day)
        .map(|(_, close)| *close)
        .or_else(|| positive(&meta["previousClose"]))
        .or_else(|| {
            let pct = meta["regularMarketChangePercent"].as_f64()?;
            let base = 1.0 + pct / 100.0;
            (base.is_finite() && base > 0.0).then(|| price / base)
        });
    let name = meta["shortName"]
        .as_str()
        .or_else(|| meta["longName"].as_str())
        .or_else(|| meta["symbol"].as_str())
        .unwrap_or_default();
    Ok(YahooChart {
        name: name.to_string(),
        currency: meta["currency"].as_str().unwrap_or_default().to_string(),
        price,
        prev_close,
        time_s,
        quote_day,
        series,
    })
}

/// 走勢點：報價日之前的日收盤加上目前價格；歷史不足時回傳空集合（不畫線）。
fn spark_points(series: &[(i64, f64)], quote_day: i64, price: f64) -> Vec<f64> {
    let mut points: Vec<f64> = series
        .iter()
        .filter(|(day, _)| *day < quote_day)
        .map(|(_, close)| *close)
        .collect();
    points.push(price);
    if points.len() < MIN_SPARK_POINTS {
        return Vec::new();
    }
    let skip = points.len().saturating_sub(MAX_SPARK_POINTS);
    points.split_off(skip)
}

/// 連線狀態守門：連續兩次請求失敗即視為離線，略過其餘請求以免逐一等待逾時。
#[derive(Debug, Default)]
struct NetGuard {
    failures: u32,
}

impl NetGuard {
    const fn offline(&self) -> bool {
        self.failures >= 2
    }

    const fn record(&mut self, ok: bool) {
        if ok {
            self.failures = 0;
        } else {
            self.failures += 1;
        }
    }
}

/// Yahoo 查詢失敗原因。
#[derive(Debug)]
enum FetchError {
    /// 來源明確回覆查無此代號
    NotFound,
    /// 連線、逾時或回應格式問題
    Failed(String),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("來源查無此代號"),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

fn fetch_yahoo(symbol: &str, net: &mut NetGuard) -> Result<YahooChart, FetchError> {
    let path = format!(
        "/v8/finance/chart/{}?interval=1d&range=1mo",
        http::percent_encode(symbol)
    );
    let mut last = FetchError::Failed("已判定離線，略過請求".to_string());
    for host in YAHOO_HOSTS {
        if net.offline() {
            break;
        }
        match http::send(&HttpRequest::get(host, &path)) {
            Ok(resp) if resp.status == 200 => {
                net.record(true);
                match parse_yahoo_chart(&resp.body) {
                    Ok(chart) => return Ok(chart),
                    Err(err) => last = FetchError::Failed(err),
                }
            }
            Ok(resp) if resp.status == 404 && yahoo_says_unknown(&resp.body) => {
                net.record(true);
                return Err(FetchError::NotFound);
            }
            Ok(resp) => {
                net.record(false);
                last = FetchError::Failed(format!("{host} 回應 HTTP {}", resp.status));
            }
            Err(err) => {
                net.record(false);
                last = FetchError::Failed(err);
            }
        }
    }
    Err(last)
}

/// 組出證交所批次查詢路徑；沒有台股代號時回傳 `None`。
fn twse_path(targets: &[Target]) -> Option<String> {
    let channels: Vec<String> = targets
        .iter()
        .filter_map(|t| match &t.route {
            Route::Twse { code, channels } => Some(
                channels
                    .iter()
                    .map(|ch| format!("{ch}_{code}.tw"))
                    .collect::<Vec<_>>(),
            ),
            Route::Yahoo => None,
        })
        .flatten()
        .collect();
    if channels.is_empty() {
        return None;
    }
    Some(format!(
        "/stock/api/getStockInfo.jsp?ex_ch={}&json=1&delay=0",
        channels.join("%7C")
    ))
}

/// 批次查詢證交所；沒有台股代號或請求失敗時回傳 `None`。
fn fetch_twse(targets: &[Target], net: &mut NetGuard) -> Option<TwseReply> {
    let path = twse_path(targets)?;
    let parsed = http::get_text(TWSE_HOST, &path, &[]).and_then(|body| parse_twse(&body));
    net.record(parsed.is_ok());
    match parsed {
        Ok(reply) => Some(reply),
        Err(err) => {
            tracing::debug!(error = %err, "證交所即時報價查詢失敗，改以備援來源查詢");
            None
        }
    }
}

/// 取得台股日收盤歷史（快取 6 小時；失敗 30 分鐘內不重試，離線時不發請求）。
fn cached_history(symbol: &str, net: &mut NetGuard) -> DailySeries {
    let mut stale = DailySeries::new();
    if let Ok(cache) = HISTORY.lock() {
        if let Some((at, series)) = cache.get(symbol) {
            let ttl = if series.is_empty() {
                HISTORY_RETRY
            } else {
                HISTORY_TTL
            };
            if at.elapsed() < ttl {
                return series.clone();
            }
            stale.clone_from(series);
        }
    }
    if net.offline() {
        return stale;
    }
    let series = match fetch_yahoo(symbol, net) {
        Ok(chart) => chart.series,
        Err(err) => {
            tracing::debug!(symbol, error = %err, "台股日收盤歷史取得失敗，暫不提供走勢線");
            stale
        }
    };
    if let Ok(mut cache) = HISTORY.lock() {
        if cache.len() >= HISTORY_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(symbol.to_string(), (Instant::now(), series.clone()));
    }
    series
}

fn quote_from_yahoo(display: &str, chart: YahooChart) -> Quote {
    let spark = spark_points(&chart.series, chart.quote_day, chart.price);
    Quote {
        symbol: display.to_string(),
        name: index_name(display).map_or(chart.name, str::to_string),
        currency: chart.currency,
        price: chart.price,
        prev_close: chart.prev_close,
        time_s: chart.time_s,
        spark,
    }
}

fn quote_from_twse(target: &Target, item: &TwseItem, net: &mut NetGuard) -> Quote {
    let history_symbol = if target.display.starts_with('^') {
        target.display.clone()
    } else {
        yahoo_tw_symbol(&item.code, &item.channel)
    };
    let series = cached_history(&history_symbol, net);
    let quote_day =
        i64::try_from((item.time_s + TAIPEI_OFFSET_S) / DAY_S.unsigned_abs()).unwrap_or(0);
    Quote {
        symbol: target.display.clone(),
        name: index_name(&target.display).map_or_else(|| item.name.clone(), str::to_string),
        currency: "TWD".to_string(),
        price: item.price,
        prev_close: item.prev_close,
        time_s: item.time_s,
        spark: spark_points(&series, quote_day, item.price),
    }
}

/// 依序向 Yahoo 查詢 `symbols`，取第一個有報價的；全部都明確沒有時才是查無代號。
fn yahoo_outcome(display: &str, symbols: &[String], net: &mut NetGuard) -> Outcome {
    let mut outcome = Outcome::Unknown;
    for symbol in symbols {
        match fetch_yahoo(symbol, net) {
            Ok(chart) => return Outcome::Quote(quote_from_yahoo(display, chart)),
            Err(err) => {
                tracing::debug!(symbol, error = %err, "報價查詢失敗");
                if !matches!(err, FetchError::NotFound) {
                    outcome = Outcome::Failed;
                }
            }
        }
    }
    outcome
}

/// 證交所的回應中的這一檔。
fn find_in_twse<'a>(reply: &'a TwseReply, code: &str, channels: &[&str]) -> Option<&'a TwseItem> {
    reply.items.iter().find(|item| {
        item.code.eq_ignore_ascii_case(code) && channels.contains(&item.channel.as_str())
    })
}

/// 證交所的回應中沒有這一檔的報價：有這一檔但沒有價格不是查無代號。
fn missing_in_twse(reply: &TwseReply, code: &str) -> Outcome {
    if reply.unpriced.iter().any(|c| c.eq_ignore_ascii_case(code)) {
        Outcome::Failed
    } else {
        Outcome::Unknown
    }
}

/// 逐一取得各代號報價；失敗者由小工具保留上一筆。
fn collect_quotes(targets: &[Target]) -> Vec<(String, Outcome)> {
    let mut net = NetGuard::default();
    let twse = fetch_twse(targets, &mut net);
    targets
        .iter()
        .map(|target| {
            let outcome = match (&target.route, twse.as_ref()) {
                (Route::Twse { code, channels }, Some(reply)) => {
                    match find_in_twse(reply, code, channels) {
                        Some(item) => Outcome::Quote(quote_from_twse(target, item, &mut net)),
                        None => missing_in_twse(reply, code),
                    }
                }
                // 證交所端點失敗時台股也退回 Yahoo
                (Route::Twse { .. }, None) | (Route::Yahoo, _) => {
                    yahoo_outcome(&target.display, &target.yahoo_symbols(), &mut net)
                }
            };
            (target.display.clone(), outcome)
        })
        .collect()
}

/// 以最短可讀形式輸出數字（最多 4 位小數、去除尾端零）。
fn fmt_num(value: f64) -> String {
    let text = format!("{value:.4}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// 移除會破壞線路格式的字元並限制名稱長度。
fn sanitize_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '|' | ';') {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_NAME_CHARS)
        .collect()
}

/// 序列化為 `stocks_live_state` 線路格式（見模組說明）。
fn to_wire(fetched_s: u64, tz_offset_min: i32, rows: &[(String, Outcome)]) -> String {
    let mut out = format!("{WIRE_VERSION}|{fetched_s}|{tz_offset_min}");
    for (symbol, outcome) in rows {
        out.push(';');
        match outcome {
            Outcome::Quote(q) => {
                let spark: Vec<String> = q.spark.iter().map(|p| fmt_num(*p)).collect();
                let _ = write!(
                    out,
                    "{symbol}|{}|{}|{}|{}|{}|{}",
                    sanitize_name(&q.name),
                    sanitize_name(&q.currency),
                    fmt_num(q.price),
                    q.prev_close.map(fmt_num).unwrap_or_default(),
                    q.time_s,
                    spark.join(",")
                );
            }
            Outcome::Unknown => {
                let _ = write!(out, "{symbol}|{UNKNOWN_SYMBOL}|||||");
            }
            Outcome::Failed => {
                let _ = write!(out, "{symbol}||||||");
            }
        }
    }
    out
}

/// 每個實例最近的線路資料，其中至少有一筆報價；只留在記憶體。
static LAST_QUOTES: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

/// 線路格式中一筆報價的欄位數（不含上一次的抓取時間）。
const RECORD_FIELDS: usize = 7;

/// 一筆資料有沒有現價。
fn has_price(fields: &[&str]) -> bool {
    fields.get(3).is_some_and(|price| !price.is_empty())
}

/// 這一次失敗的代號沿用上一次的報價，並註明那是什麼時候取得的；從未成功的照樣留空。
fn keep_last_quotes(previous: &str, fresh: &str) -> String {
    let mut records = previous.split(';');
    let fetched = records
        .next()
        .and_then(|header| header.split('|').nth(1))
        .unwrap_or_default();
    let kept: BTreeMap<&str, Vec<&str>> = records
        .map(|record| record.split('|').collect::<Vec<_>>())
        .filter(|fields| has_price(fields))
        .filter_map(|fields| Some((*fields.first()?, fields)))
        .collect();
    let record = |record: &str| {
        let mut fields = record.split('|');
        let symbol = fields.next().unwrap_or_default();
        let failed = fields.all(str::is_empty);
        match kept.get(symbol).filter(|_| failed) {
            Some(old) => {
                // 連續失敗：時間仍是最後一次成功的時間
                let at = old.get(RECORD_FIELDS).copied().unwrap_or(fetched);
                let quote: Vec<&str> = old.iter().copied().take(RECORD_FIELDS).collect();
                format!("{}|{at}", quote.join("|"))
            }
            None => record.to_string(),
        }
    };
    let mut parts = fresh.split(';');
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        out.push(';');
        out.push_str(&record(part));
    }
    out
}

/// 記住一次抓取的結果，回傳要交給小工具的內容：失敗不會蓋掉上一次取得的報價。
fn remember(instance_key: &str, fresh: &str) -> String {
    let mut last = LAST_QUOTES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let wire = last.get(instance_key).map_or_else(
        || fresh.to_string(),
        |previous| keep_last_quotes(previous, fresh),
    );
    let quoted = wire
        .split(';')
        .skip(1)
        .any(|record| has_price(&record.split('|').collect::<Vec<_>>()));
    if quoted {
        last.insert(instance_key.to_string(), wire.clone());
    } else {
        last.remove(instance_key);
    }
    wire
}

/// 小工具重新載入時補回最近取得的報價；從未取得時不動。
pub fn restore_quotes(package: &str, instance_key: &str, config: &mut BTreeMap<String, String>) {
    if package != WIDGET_ID {
        return;
    }
    let last = LAST_QUOTES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(wire) = last.get(instance_key) {
        config.insert(LIVE_KEY.to_string(), wire.clone());
    }
}

fn unix_now_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// 宿主端保底節流：同一小工具、同一組代號在最短間隔內只受理一次。
fn admit(widget_id: &str, targets: &[Target]) -> bool {
    let mut key = widget_id.to_string();
    for target in targets {
        key.push(',');
        key.push_str(&target.display);
    }
    let Ok(mut recent) = LAST_SYNC.lock() else {
        return true;
    };
    recent.retain(|_, at| at.elapsed() < MIN_SYNC_GAP);
    if recent.contains_key(&key) {
        return false;
    }
    recent.insert(key, Instant::now());
    true
}

/// 處理屬於本模組的宿主動作；非本模組路徑回傳 `false`。
pub(crate) fn handle(action_path: &str, ctx: &ActionContext<'_>, tx: &Sender<LiveUpdate>) -> bool {
    let Some(raw) = action_path.strip_prefix(ACTION_PREFIX) else {
        return false;
    };
    if !ctx.permits(deskkit_common::host_actions::PERM_STOCKS_SYNC) {
        return true;
    }
    let targets = parse_symbols(raw);
    if !admit(ctx.instance_key, &targets) {
        report_refresh(tx, ctx.instance_key, RefreshOutcome::TooSoon);
        return true;
    }
    let widget_id = ctx.instance_key.to_string();
    let tx = tx.clone();
    spawn_job("stocks", move || {
        let rows = collect_quotes(&targets);
        let value = to_wire(unix_now_s(), local_time::utc_offset_minutes(), &rows);
        let value = remember(&widget_id, &value);
        let _ = tx.send(LiveUpdate {
            widget_id: widget_id.clone(),
            key: LIVE_KEY.to_string(),
            value,
        });
        // 全部連不上才算失敗：部分成功時表格已經有新的報價
        let failed = !rows.is_empty()
            && rows
                .iter()
                .all(|(_, outcome)| matches!(outcome, Outcome::Failed));
        report_refresh(
            &tx,
            &widget_id,
            if failed {
                RefreshOutcome::Failed
            } else {
                RefreshOutcome::Done
            },
        );
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-10 收盤後實際取得的證交所 MIS 回應（2330／0050／6488／加權指數，含查無資料佔位項）。
    const TWSE_SAMPLE: &str = include_str!("testdata/twse_quotes.json");
    /// 2026-12-10 實際取得的 Yahoo Finance chart 回應（AAPL，1 個月日線）。
    const YAHOO_SAMPLE: &str = include_str!("testdata/yahoo_chart_aapl.json");

    fn close_to(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    /// 成功、失敗、重新載入：報價與取得的時間都還在，並標明不是這一次的；從未成功時沒有任何數字。
    #[test]
    fn a_failed_update_keeps_the_last_quotes_across_a_reload() {
        const KEY: &str = "com.deskkit.stocks#test-keeps";
        let reload = |key: &str| {
            let mut config = BTreeMap::from([("symbols".to_string(), "2330,AAPL".to_string())]);
            restore_quotes(WIDGET_ID, key, &mut config);
            config.remove(LIVE_KEY)
        };
        let good = "1|100|480;2330|台積電|TWD|2110|2115|90|1,2;AAPL|Apple|USD|350|349|91|";
        assert_eq!(remember(KEY, good), good);
        assert_eq!(reload(KEY).as_deref(), Some(good));

        let kept = "1|200|480;2330|台積電|TWD|2110|2115|90|1,2|100;AAPL|Apple|USD|350|349|91||100";
        assert_eq!(remember(KEY, "1|200|480;2330||||||;AAPL||||||"), kept);
        assert_eq!(reload(KEY).as_deref(), Some(kept));
        // 又失敗一次，只有一檔恢復：另一檔仍是最初成功的時間
        assert_eq!(
            remember(
                KEY,
                "1|300|480;2330||||||;AAPL|Apple|USD|351|349|299|;NEW||||||"
            ),
            "1|300|480;2330|台積電|TWD|2110|2115|90|1,2|100;AAPL|Apple|USD|351|349|299|;NEW||||||"
        );
        // 來源明確說沒有的代號不沿用；已移除的代號不再保留
        assert_eq!(
            remember(KEY, "1|400|480;2330|?|||||"),
            "1|400|480;2330|?|||||"
        );
        assert_eq!(reload(KEY), None);

        let never = "com.deskkit.stocks#test-never";
        let failed = "1|200|480;2330||||||";
        assert_eq!(remember(never, failed), failed);
        assert_eq!(reload(never), None);
        let mut other = BTreeMap::new();
        remember(KEY, good);
        restore_quotes("com.example.other", KEY, &mut other);
        assert_eq!(other.len(), 0);
    }

    #[test]
    fn classifies_symbols_and_builds_twse_path() {
        let targets = parse_symbols(" 2330, 0050，aapl ,^TWII,6488.two,2330,BRK-B,bad symbol!,");
        let names: Vec<&str> = targets.iter().map(|t| t.display.as_str()).collect();
        assert_eq!(
            names,
            ["2330", "0050", "AAPL", "^TWII", "6488.TWO", "BRK-B", "BAD"]
        );
        assert_eq!(
            targets[0].route,
            Route::Twse {
                code: "2330".to_string(),
                channels: &["tse", "otc"]
            }
        );
        assert_eq!(targets[2].route, Route::Yahoo);
        assert_eq!(targets[0].yahoo_symbols(), ["2330.TW", "2330.TWO"]);
        assert_eq!(targets[3].yahoo_symbols(), ["^TWII"]);
        assert_eq!(targets[4].yahoo_symbols(), ["6488.TWO"]);
        assert_eq!(
            twse_path(&targets).as_deref(),
            Some(
                "/stock/api/getStockInfo.jsp?ex_ch=tse_2330.tw%7Cotc_2330.tw%7Ctse_0050.tw%7Cotc_0050.tw%7Ctse_t00.tw%7Cotc_6488.tw&json=1&delay=0"
            )
        );
        assert_eq!(twse_path(&parse_symbols("AAPL,NVDA")), None);
        assert_eq!(parse_symbols(&"A1,".repeat(40)).len(), 1);
        let many: Vec<String> = (0..40).map(|i| format!("S{i}")).collect();
        assert_eq!(parse_symbols(&many.join(",")).len(), MAX_SYMBOLS);
    }

    #[test]
    fn parses_real_twse_response() {
        let items = parse_twse(TWSE_SAMPLE).expect("parse twse sample").items;
        // 7 個查詢頻道中 3 個為查無資料佔位項（`c` 為空），應被略過
        assert_eq!(items.len(), 4);
        let tsmc = &items[0];
        assert_eq!(tsmc.code, "2330");
        assert_eq!(tsmc.channel, "tse");
        assert_eq!(tsmc.name, "台積電");
        assert!(close_to(tsmc.price, 2110.0));
        assert_eq!(tsmc.prev_close, Some(2115.0));
        assert_eq!(tsmc.time_s, 1_796_884_200);
        let gwc = &items[2];
        assert_eq!((gwc.code.as_str(), gwc.channel.as_str()), ("6488", "otc"));
        assert!(close_to(gwc.price, 549.0));
        let index = &items[3];
        assert_eq!(index.code, "t00");
        assert!(close_to(index.price, 38_880.12));
        assert_eq!(index.prev_close, Some(38_633.29));
    }

    #[test]
    fn twse_price_falls_back_when_no_trade_yet() {
        // 以真實樣本改寫：成交價為 `-` 時取最佳買價
        let no_trade = TWSE_SAMPLE.replace(
            r#""y":"2115.0000","z":"2110.0000""#,
            r#""y":"2115.0000","z":"-""#,
        );
        assert_ne!(no_trade, TWSE_SAMPLE);
        let items = parse_twse(&no_trade).expect("parse").items;
        assert!(close_to(items[0].price, 2110.0));

        // 無買價時取最佳賣價；買賣皆無時取昨收；全無則略過該檔
        let ask_only = r#"{"msgArray":[{"c":"1234","n":"測試","ex":"otc","z":"-","b":"-","a":"50.5000_50.6000_","y":"50.0000","tlong":"1796884200000"}]}"#;
        assert!(close_to(
            parse_twse(ask_only).expect("parse").items[0].price,
            50.5
        ));
        let prev_only =
            r#"{"msgArray":[{"c":"1234","n":"測試","ex":"otc","z":"-","y":"50.0000"}]}"#;
        let items = parse_twse(prev_only).expect("parse").items;
        assert!(close_to(items[0].price, 50.0));
        assert_eq!(items[0].prev_close, None, "今天沒有價格，不能算漲跌");
        assert_eq!(items[0].time_s, 0);
        let nothing = r#"{"msgArray":[{"c":"1234","z":"-","y":"-"}]}"#;
        let reply = parse_twse(nothing).expect("parse");
        assert_eq!(reply.items, Vec::new());
        assert_eq!(reply.unpriced, ["1234"]);
        assert!(parse_twse("<html>busy</html>").is_err());
        assert!(parse_twse(r#"{"rtcode":"9999"}"#).is_err());
        assert!(parse_twse(r#"{"msgArray":[],"rtcode":"0000"}"#).is_err());
        assert!(parse_twse(r#"{"msgArray":[{"c":""}],"rtcode":"5000"}"#).is_err());
    }

    /// 只有來源明確說沒有的代號才是查無代號；連不上、錯誤頁與沒有價格都不是。
    #[test]
    fn unknown_symbols_are_told_apart_from_failures() {
        let reply = parse_twse(TWSE_SAMPLE).expect("parse twse sample");
        assert!(find_in_twse(&reply, "2330", &["tse", "otc"]).is_some());
        assert!(find_in_twse(&reply, "9999", &["tse", "otc"]).is_none());
        assert_eq!(missing_in_twse(&reply, "9999"), Outcome::Unknown);
        let halted = parse_twse(r#"{"msgArray":[{"c":"1234","z":"-","y":"-"}]}"#).expect("parse");
        assert!(find_in_twse(&halted, "1234", &["tse"]).is_none());
        assert_eq!(missing_in_twse(&halted, "1234"), Outcome::Failed);

        assert!(yahoo_says_unknown(
            r#"{"chart":{"result":null,"error":{"code":"Not Found","description":"No data found, symbol may be delisted"}}}"#
        ));
        for page in ["", "<html>404 Not Found</html>", r#"{"error":"Not Found"}"#] {
            assert!(!yahoo_says_unknown(page), "{page}");
        }
        // 已判定離線：沒有發出任何請求，也不說代號有錯
        let mut offline = NetGuard { failures: 2 };
        let symbols = ["2330.TW".to_string(), "2330.TWO".to_string()];
        assert_eq!(
            yahoo_outcome("2330", &symbols, &mut offline),
            Outcome::Failed
        );
    }

    #[test]
    fn parses_real_yahoo_chart_response() {
        let chart = parse_yahoo_chart(YAHOO_SAMPLE).expect("parse yahoo sample");
        assert_eq!(chart.name, "Apple Inc.");
        assert_eq!(chart.currency, "USD");
        assert!(close_to(chart.price, 352.27));
        assert_eq!(chart.time_s, 1_796_850_001);
        assert_eq!(chart.series.len(), 21);
        // 昨收取前一交易日收盤 354.05，而非區間起點前的 chartPreviousClose 350.69
        let prev = chart.prev_close.expect("prev close");
        assert!((prev - 354.05).abs() < 0.001);
        // 與來源自報的漲跌幅 -0.503% 一致
        let pct = (chart.price - prev) / prev * 100.0;
        assert!((pct - -0.503).abs() < 0.001);

        let quote = quote_from_yahoo("AAPL", chart);
        assert_eq!(quote.spark.len(), 21);
        assert!(close_to(quote.spark[20], 352.27));
        assert!((quote.spark[19] - 354.05).abs() < 0.001);

        let not_found = r#"{"chart":{"result":null,"error":{"code":"Not Found","description":"No data found, symbol may be delisted"}}}"#;
        assert!(parse_yahoo_chart(not_found).is_err());
    }

    #[test]
    fn spark_needs_enough_history_and_is_capped() {
        assert_eq!(spark_points(&[], 10, 5.0), Vec::<f64>::new());
        assert_eq!(
            spark_points(&[(1, 1.0), (2, 2.0), (3, 3.0)], 10, 5.0),
            Vec::<f64>::new()
        );
        // 報價日當天與之後的日線不納入，改以目前價格作為最後一點
        let series: DailySeries = (1..=6)
            .map(|d| (d, f64::from(i32::try_from(d).unwrap_or(0))))
            .collect();
        assert_eq!(
            spark_points(&series, 6, 9.5),
            [1.0, 2.0, 3.0, 4.0, 5.0, 9.5]
        );
        let long: DailySeries = (1..=80).map(|d| (d, 1.0)).collect();
        assert_eq!(spark_points(&long, 100, 2.0).len(), MAX_SPARK_POINTS);
    }

    #[test]
    fn serializes_wire_format() {
        let rows = vec![
            (
                "2330".to_string(),
                Outcome::Quote(Quote {
                    symbol: "2330".to_string(),
                    name: "台積|電;".to_string(),
                    currency: "TWD".to_string(),
                    price: 2110.0,
                    prev_close: Some(2115.0),
                    time_s: 1_796_884_200,
                    spark: vec![2100.5, 2113.0, 2110.0],
                }),
            ),
            ("NOPE".to_string(), Outcome::Unknown),
            ("AAPL".to_string(), Outcome::Failed),
        ];
        assert_eq!(
            to_wire(1_796_900_000, 480, &rows),
            "1|1796900000|480;2330|台積 電|TWD|2110|2115|1796884200|2100.5,2113,2110;NOPE|?|||||;AAPL||||||"
        );
        assert_eq!(to_wire(5, -300, &[]), "1|5|-300");
        assert_eq!(fmt_num(352.269_989), "352.27");
        assert_eq!(fmt_num(91.1), "91.1");
    }

    #[test]
    fn throttles_repeated_sync_for_same_symbols() {
        let a = parse_symbols("2330,AAPL");
        let b = parse_symbols("2330");
        assert!(admit("test.widget.throttle", &a));
        assert!(!admit("test.widget.throttle", &a));
        assert!(admit("test.widget.throttle", &b));

        // 非本模組路徑不受理（也不會發出任何請求）
        let config = BTreeMap::new();
        let granted = vec![deskkit_common::host_actions::PERM_STOCKS_SYNC.to_string()];
        let ctx = ActionContext {
            widget_id: "test.widget.throttle",
            instance_key: "test.widget.throttle",
            config: &config,
            connection_config: &config,
            data_dir: std::path::Path::new("."),
            host_actions: &granted,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        assert!(!handle("weather/sync?台北", &ctx, &tx));
        assert!(!handle("stocks/other", &ctx, &tx));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn rejects_sync_from_widget_without_stocks_permission() {
        let config = BTreeMap::new();
        let ctx = ActionContext {
            widget_id: "test.widget.no-permission",
            instance_key: "test.widget.no-permission",
            config: &config,
            connection_config: &config,
            data_dir: std::path::Path::new("."),
            host_actions: &[],
        };
        let (tx, rx) = std::sync::mpsc::channel();
        // 受理（不交給其他模組）但不連線、不回寫
        assert!(handle("stocks/sync?2330", &ctx, &tx));
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(200))
                .is_err()
        );
    }

    /// 實際連線抓取 2330 與 AAPL（`cargo test -p deskkit-connect -- --ignored --nocapture`）。
    #[test]
    #[ignore = "需要網路連線"]
    fn live_fetch_2330_and_aapl() {
        // 可用環境變數 `DESKKIT_STOCKS_LIVE_SYMBOLS` 指定其他代號
        let symbols = std::env::var("DESKKIT_STOCKS_LIVE_SYMBOLS")
            .unwrap_or_else(|_| "2330,AAPL".to_string());
        let targets = parse_symbols(&symbols);
        let rows = collect_quotes(&targets);
        for (symbol, quote) in &rows {
            println!("[LIVE] {symbol}: {quote:?}");
        }
        println!(
            "[LIVE] wire = {}",
            to_wire(unix_now_s(), local_time::utc_offset_minutes(), &rows)
        );
        for (symbol, quote) in &rows {
            let quote = match quote {
                Outcome::Quote(quote) => Some(quote),
                Outcome::Unknown | Outcome::Failed => None,
            }
            .expect("live quote");
            assert_eq!(&quote.symbol, symbol);
            assert!(quote.price > 0.0);
            assert!(quote.prev_close.is_some());
        }
    }
}
