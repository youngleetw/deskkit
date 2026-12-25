//! 官方內建小工具：股市資訊（台股 + 美股，Apple 股市小工具語言）。
//!
//! 小工具本身維持零網路直連沙盒，透過宿主動作 `deskkit-action://stocks/sync?<代號,...>`
//! 請宿主在背景執行緒向公開端點取得報價，結果經 `stocks_live_state` 設定鍵回傳。
//! 卡面只顯示實際取得的數字：某一檔沒有報價時顯示「—」，失敗時保留上一筆資料與更新時間；
//! 「查無報價」只用於來源明確說沒有的代號，連不上來源時只在狀態列說明一次；
//! 完全沒有報價時維持卡片骨架（代號、空的圖表格線）與一行說明，不出現任何數值。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{
    CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP,
    FlatNodeKind, FlatUiNode, FrameContext, Refresh, SemanticColor, UiNode, Widget, WidgetSize,
    host_open_uri, host_request_wakeup, refresh,
};

mod compact;
mod large;

const DEFAULT_SYMBOLS: &str = "2330,0050,AAPL,NVDA,^TWII";
const MAX_SYMBOLS: usize = 12;
const MAX_SYMBOL_LEN: usize = 16;
/// 開盤時段的同步間隔。
const OPEN_INTERVAL_MS: u64 = 60_000;
/// 收盤時段的同步間隔。
const CLOSED_INTERVAL_MS: u64 = 15 * 60_000;
/// 上次同步失敗後的重試間隔上限。
const RETRY_INTERVAL_MS: u64 = 5 * 60_000;
/// 手動更新的最短間隔（需大於宿主端 15 秒的保底節流）。
const REFRESH_GAP_MS: u64 = 20_000;
/// 平時最久多久醒來一次：「立即更新」的說明要在幾秒後收起，而宿主不會在點擊後重排喚醒時間。
const IDLE_WAKEUP_MS: u64 = 10_000;
/// 送出同步要求後等待回應的上限，逾時視為失敗。
const RESPONSE_TIMEOUT_MS: u64 = 45_000;
const PLACEHOLDER: &str = "—";
/// 線路格式的名稱欄：來源明確回覆沒有這個代號。
const UNKNOWN_SYMBOL: &str = "?";
/// 來源沒有這個代號。
const NOT_FOUND: &str = "查無報價";
/// 沒有連上來源，或來源沒有給出任何報價。
const UPDATE_FAILED: &str = "無法取得報價";
/// 宿主明確表示沒有資料、也沒有進行中的要求（小工具庫的預覽不連網）。
const NO_DATA_WIRE: &str = "none";
/// 完全沒有報價時說明文字的字級 (DIP)。
const EMPTY_MESSAGE_SIZE: f32 = 15.0;
/// 代號與名稱同列時，代號至多保留這麼寬 (DIP)；再長才省略。
const SYMBOL_MIN_WIDTH: f32 = 84.0;
/// 走勢線期間標註：走勢線為近一個月日收盤，與當日漲跌是不同期間。
const PERIOD_LABEL: &str = "1 個月走勢";
/// 2×2 漲跌字串至多這麼多字元時，「未更新」與漲跌同列（`▼ 5.00 (0.24%)` 為 14 字元）；
/// 更長時改放下一行，避免同列擠出卡片。
const SMALL_CHANGE_INLINE_CHARS: usize = 14;
/// 2×2 能與漲跌同列的提示長度（「未更新」）。
const SMALL_MARK_INLINE_CHARS: usize = 3;

/// 沒有資料時走勢圖位置的格線數。
const EMPTY_GRID_LINES: u8 = 3;

/// 漲跌配色慣例。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColorScheme {
    /// 紅漲綠跌（台股）
    Tw,
    /// 綠漲紅跌（美股）
    Us,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StockStyle {
    Watchlist,
    Focus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trend {
    Up,
    Down,
    Flat,
}

/// 一檔商品最近一次成功取得的報價。
#[derive(Debug, Clone, PartialEq)]
struct Quote {
    name: String,
    currency: String,
    price: f64,
    prev_close: Option<f64>,
    time_s: u64,
    /// 已正規化至 `0.0..=1.0` 的走勢點（無歷史時為空，不畫線）
    spark: Vec<f32>,
    /// 走勢期間的日收盤價，由舊到新，最後一點是目前的報價；點數不足時為空
    closes: Vec<f64>,
    /// 走勢期間（1 個月日收盤）的 `(最高, 最低)`；點數不足時為 `None`
    spark_range: Option<(f64, f64)>,
}

impl Quote {
    /// 漲跌金額與漲跌幅（%）；缺昨收時為 `None`。
    fn change(&self) -> Option<(f64, f64)> {
        let prev = self.prev_close.filter(|p| *p > 0.0)?;
        Some((self.price - prev, (self.price - prev) / prev * 100.0))
    }

    fn trend(&self) -> Option<Trend> {
        Trend::of(self.change()?.1)
    }
}

impl Trend {
    /// 漲跌幅（%）的方向；四捨五入後為 0.00% 時是平盤。
    fn of(pct: f64) -> Option<Self> {
        let rounded = (pct * 100.0).round();
        if rounded > 0.0 {
            Some(Self::Up)
        } else if rounded < 0.0 {
            Some(Self::Down)
        } else {
            rounded.is_finite().then_some(Self::Flat)
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    symbol: String,
    quote: Option<Quote>,
    /// 最近一次回應中此代號沒有報價（查無代號或來源失敗）
    missing: bool,
    /// 來源明確回覆沒有這個代號
    unknown: bool,
    /// 這一檔最近一次成功取得報價的時間（UNIX 秒）
    ok_s: Option<u64>,
}

/// 股市資訊小工具（支援七種尺寸、觀察清單與單一焦點風格）。
#[derive(Debug)]
pub struct StocksWidget {
    config_memory: deskkit_sdk::ConfigMemory,
    entries: Vec<Entry>,
    scheme: ColorScheme,
    style: StockStyle,
    /// 宿主回報的本機時區偏移（分鐘）
    tz_offset_min: i32,
    /// 最近一次成功取得報價的時間（UNIX 秒）
    last_ok_s: Option<u64>,
    last_failed: bool,
    syncing: bool,
    /// 同步要求已送出但尚未取得時間戳（初始化時還沒有時鐘）
    stamp_pending: bool,
    clock_ms: u64,
    last_request_ms: u64,
    /// 上次喚醒時各檔的市場狀態；開盤或收盤時才重繪
    markets: Vec<Option<&'static str>>,
    /// 卡片與選單的「立即更新」
    refresh: Refresh,
}

/// 可被卡片動作改變的設定鍵：只在設定值與上次收到的不同時才套用（見 `deskkit_sdk::ConfigMemory`），
/// 宿主推送內容沒變的完整設定時，不把卡片上切換過的狀態改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &["color_scheme", "display_style"];

impl Default for StocksWidget {
    fn default() -> Self {
        Self {
            config_memory: deskkit_sdk::ConfigMemory::default(),
            entries: entries_from(DEFAULT_SYMBOLS, &[]),
            scheme: ColorScheme::Tw,
            style: StockStyle::Watchlist,
            tz_offset_min: 8 * 60,
            last_ok_s: None,
            last_failed: false,
            syncing: false,
            stamp_pending: false,
            clock_ms: 0,
            last_request_ms: 0,
            markets: Vec::new(),
            refresh: Refresh::new("refresh", REFRESH_GAP_MS),
        }
    }
}

/// 報價超過此秒數沒有更新即視為過期（1 天）。
const STALE_AFTER_S: u64 = 86_400;
/// 某一檔比其他檔落後這麼久（秒）即視為舊報價，即使沒有收到失敗紀錄（兩倍收盤同步間隔）。
const LAGGING_AFTER_S: u64 = 2 * CLOSED_INTERVAL_MS / 1000;

/// 解析代號清單（轉大寫、去重、濾除不合法字元、限制數量），並沿用既有報價。
fn entries_from(raw: &str, existing: &[Entry]) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    for part in raw.split([',', ';', ' ', '\t', '，', '、', '；']) {
        let symbol = part.trim().to_ascii_uppercase();
        let valid = !symbol.is_empty()
            && symbol.len() <= MAX_SYMBOL_LEN
            && symbol
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '^' | '.' | '-' | '='));
        if !valid || out.iter().any(|e| e.symbol == symbol) {
            continue;
        }
        let kept = existing.iter().find(|e| e.symbol == symbol);
        out.push(Entry {
            quote: kept.and_then(|e| e.quote.clone()),
            missing: kept.is_some_and(|e| e.missing),
            unknown: kept.is_some_and(|e| e.unknown),
            ok_s: kept.and_then(|e| e.ok_s),
            symbol,
        });
        if out.len() >= MAX_SYMBOLS {
            break;
        }
    }
    out
}

/// 是否為台股代號（數字開頭 4–6 碼、`.TW`／`.TWO` 結尾或台股指數）。
fn is_tw_symbol(symbol: &str) -> bool {
    let code = symbol
        .strip_suffix(".TWO")
        .or_else(|| symbol.strip_suffix(".TW"))
        .unwrap_or(symbol);
    matches!(symbol, "^TWII" | "^TWOII")
        || ((4..=6).contains(&code.len())
            && code.starts_with(|c: char| c.is_ascii_digit())
            && code.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// 點股票時的動作識別碼前綴，之後接代號。
const OPEN_PREFIX: &str = "open_quote:";

/// 報價網頁：台股與台股指數為 Yahoo 股市，其他為 Yahoo Finance。
fn quote_page(symbol: &str) -> String {
    let base = if is_tw_symbol(symbol) {
        "https://tw.stock.yahoo.com/quote/"
    } else {
        "https://finance.yahoo.com/quote/"
    };
    // 代號只含英數字與 `^ . - =`（見 [`entries_from`]）
    let code = symbol.replace('^', "%5E").replace('=', "%3D");
    format!("{base}{code}")
}

/// 點 `node` 就開啟這一檔的報價網頁；沒有報價的代號不一定存在，不能點。
fn opens(entry: &Entry, node: UiNode) -> UiNode {
    if entry.quote.is_some() {
        node.clickable(format!("{OPEN_PREFIX}{}", entry.symbol))
    } else {
        node
    }
}

/// 是否為美股：一般代號（可帶股別，如 `BRK-B`）或美國的指數，而且以美元計價。
///
/// 其他以美元計價的商品（加密貨幣 `BTC-USD`、匯率 `EURUSD=X`、期貨 `GC=F`、
/// 倫敦等交易所的 `.L`…）各有自己的時段，不算在內。
fn is_us_symbol(symbol: &str, currency: &str) -> bool {
    const INDICES: [&str; 12] = [
        "^GSPC", "^DJI", "^IXIC", "^NDX", "^RUT", "^VIX", "^SOX", "^NYA", "^OEX", "^MID", "^DJT",
        "^DJU",
    ];
    if INDICES.contains(&symbol) {
        return true;
    }
    let (ticker, class) = symbol.split_once(['-', '.']).unwrap_or((symbol, "A"));
    let letters = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_uppercase());
    // `.` 後面接的多半是交易所（`.L`、`.T`、`.F`、`.V`）：只有 A、B 是股別；`-` 後面至多兩碼
    let share_class = if symbol.contains('.') {
        matches!(class, "A" | "B")
    } else {
        letters(class) && class.len() <= 2
    };
    currency == "USD" && letters(ticker) && ticker.len() <= 5 && share_class
}

/// 這個代號的市場是否開盤中：台股 09:00–13:35（UTC+8）；美股以 UTC 13:30–21:05 涵蓋夏令與冬令時間。
fn market_open(symbol: &str, now_ms: u64) -> bool {
    if is_tw_symbol(symbol) {
        in_session(now_ms, 8 * 3600, 9 * 60, 13 * 60 + 35)
    } else {
        in_session(now_ms, 0, 13 * 60 + 30, 21 * 60 + 5)
    }
}

/// 週一至週五且落在 `[open_min, close_min]`（當日分鐘）內；`offset_s` 為市場相對 UTC 的秒數。
const fn in_session(now_ms: u64, offset_s: u64, open_min: u64, close_min: u64) -> bool {
    let secs = now_ms / 1000 + offset_s;
    // 1970-01-01 為星期四（索引 4；0 為星期日）
    let weekday = (secs / 86_400 + 4) % 7;
    let minute = secs % 86_400 / 60;
    weekday >= 1 && weekday <= 5 && minute >= open_min && minute <= close_min
}

/// 把走勢點正規化至 `0.1..=0.92`（上下保留留白，曲線不貼邊）；點數不足時回傳空集合。
fn normalize_spark(raw: &[f64]) -> Vec<f32> {
    if raw.len() < 2 {
        return Vec::new();
    }
    let min = raw.iter().copied().fold(f64::INFINITY, f64::min);
    let max = raw.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = max - min;
    raw.iter()
        .map(|v| {
            let unit = if span > 0.0 { (v - min) / span } else { 0.5 };
            #[allow(clippy::cast_possible_truncation)]
            let point = (0.1 + unit * 0.82) as f32;
            point
        })
        .collect()
}

/// 解析一筆線路紀錄 `<代號>|<名稱>|<幣別>|<現價>|<昨收>|<報價時間>|<走勢>`；無有效現價時為 `None`。
fn parse_quote(fields: &[&str]) -> Option<Quote> {
    let price = fields
        .get(3)?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|p| p.is_finite() && *p > 0.0)?;
    let number = |idx: usize| {
        fields
            .get(idx)
            .and_then(|f| f.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
    };
    let spark_raw: Vec<f64> = fields
        .get(6)
        .map(|f| {
            f.split(',')
                .filter_map(|p| p.trim().parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .collect()
        })
        .unwrap_or_default();
    Some(Quote {
        name: fields.get(1).map_or("", |f| f.trim()).to_string(),
        currency: fields.get(2).map_or("", |f| f.trim()).to_string(),
        price,
        prev_close: number(4),
        time_s: fields
            .get(5)
            .and_then(|f| f.trim().parse::<u64>().ok())
            .unwrap_or(0),
        spark: normalize_spark(&spark_raw),
        spark_range: spark_range(&spark_raw),
        closes: if spark_raw.len() < 2 {
            Vec::new()
        } else {
            spark_raw
        },
    })
}

/// 走勢點（宿主以 `range=1mo` 取得的 1 個月日收盤）的 `(最高, 最低)`；
/// 點數不足兩點時為 `None`（與走勢線是否畫出一致）。
fn spark_range(raw: &[f64]) -> Option<(f64, f64)> {
    if raw.len() < 2 {
        return None;
    }
    let min = raw.iter().copied().fold(f64::INFINITY, f64::min);
    let max = raw.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    Some((max, min))
}

/// 整數部分加上千分位。
fn group_thousands(digits: &str) -> String {
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// 價格字串（千分位、2 位小數；低於 1 的價格取 4 位小數）。
fn format_price(value: f64) -> String {
    let abs = value.abs();
    let text = if abs < 1.0 {
        format!("{abs:.4}")
    } else {
        format!("{abs:.2}")
    };
    match text.split_once('.') {
        Some((int, frac)) => format!("{}.{frac}", group_thousands(int)),
        None => group_thousands(&text),
    }
}

/// 帶漲跌方向的數值字串：上漲前綴 `▲`、下跌前綴 `▼`，平盤不加。
///
/// 紅綠的意義隨市場慣例相反（台股紅漲、美股綠漲），混合清單不能只靠顏色判讀，
/// 所以方向一律以箭頭標示；箭頭已表達正負，不再重複加減號。
fn signed(value: f64, body: &str, is_zero: bool) -> String {
    if is_zero {
        body.to_string()
    } else if value > 0.0 {
        format!("\u{25B2} {body}")
    } else {
        format!("\u{25BC} {body}")
    }
}

fn format_pct(pct: f64) -> String {
    let body = format!("{:.2}%", pct.abs());
    signed(pct, &body, body == "0.00%")
}

/// 漲跌金額：小數位數與現價相同（現價 1 以上取 2 位、低於 1 取 4 位），`91.10` 旁邊不會出現
/// `0.6500`；四捨五入後變成 0 的微小漲跌才改用 4 位，避免「0.00」配上不為零的漲跌幅。
fn format_delta(delta: f64, price: f64) -> String {
    let abs = delta.abs();
    let decimals = if price.abs() < 1.0 || (abs > 0.0 && abs < 0.005) {
        4
    } else {
        2
    };
    let text = format!("{abs:.decimals$}");
    let body = match text.split_once('.') {
        Some((int, frac)) => format!("{}.{frac}", group_thousands(int)),
        None => group_thousands(&text),
    };
    let is_zero = body.chars().all(|c| matches!(c, '0' | '.' | ','));
    signed(delta, &body, is_zero)
}

/// 顯示寬度：全形字計 2、半形計 1。
fn display_units(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

/// 依顯示寬度（見 [`display_units`]）決定名稱要顯示什麼。
///
/// 放得下就原樣顯示；放不下時只保留開頭幾個完整的詞（`NVIDIA Corporation` → `NVIDIA`）；
/// 連第一個詞都放不下（例如沒有空白的長中文名稱）時回傳完整名稱，由版面引擎在實際欄寬處省略。
fn clip_name(name: &str, max_units: usize) -> String {
    let name = name.trim();
    if display_units(name) <= max_units {
        return name.to_string();
    }
    let mut kept = "";
    for (idx, _) in name.match_indices(' ') {
        let head = name[..idx].trim_end();
        if display_units(head) > max_units {
            break;
        }
        kept = head;
    }
    let kept = kept.trim_end_matches([',', '-', '&']).trim_end();
    if !kept.is_empty() {
        return kept.to_string();
    }
    name.to_string()
}

/// 指數代號（`^` 開頭）去掉 `^` 後的代碼；個股回傳 `None`。
fn index_code(symbol: &str) -> Option<&str> {
    symbol.strip_prefix('^').filter(|code| !code.is_empty())
}

/// 指數的常見英文代號（`TWII` → `TAIEX`）；不在對照表內的原樣回傳去掉 `^` 的代碼。
fn index_alias(code: &str) -> &str {
    match code {
        "TWII" => "TAIEX",
        "TWOII" => "TPEx",
        "GSPC" => "SPX",
        "IXIC" => "NASDAQ",
        "DJI" => "DJIA",
        "N225" => "Nikkei 225",
        other => other,
    }
}

/// 由 1970-01-01 起算的天數換算月與日（Howard Hinnant `civil_from_days` 演算法）。
const fn month_day_from_days(days: i64) -> (i64, i64) {
    let z = days + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (month, day)
}

/// 大數字字級：字數超過 `fit_chars` 時等比縮小，避免超出欄寬。
fn fit_size(text: &str, base: f32, fit_chars: u8) -> f32 {
    let chars = u8::try_from(text.chars().count()).unwrap_or(u8::MAX);
    if chars <= fit_chars {
        base
    } else {
        (base * f32::from(fit_chars) / f32::from(chars)).max(15.0)
    }
}

/// 讀者會看的小字（名稱、期間、最高／最低）：次要色而非更淡的三級色，淺色主題下也清楚。
fn small_text(content: impl Into<String>, size: f32, tabular_nums: bool) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight: 500,
        color: SemanticColor::Secondary,
        tabular_nums,
        ellipsis: true,
    }
}

fn text_node(
    content: impl Into<String>,
    size: f32,
    weight: u16,
    color: SemanticColor,
    tabular_nums: bool,
) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums,
        ellipsis: false,
    }
}

/// 將節點靠右（引擎文字無法靠右對齊，以橫列加彈性間隔達成）。
fn flush_right(node: UiNode) -> UiNode {
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![UiNode::Spacer, node],
    }
}

/// 「標籤 …… 數值」明細列。
fn detail_row(label: &str, value: String) -> UiNode {
    UiNode::HStack {
        gap: 8.0,
        padding: 0.0,
        children: vec![
            small_text(label, FONT_BODY_MIN_DIP, false),
            UiNode::Spacer,
            text_node(value, FONT_BODY_MIN_DIP, 500, SemanticColor::Primary, true),
        ],
    }
}

/// 走勢期間標註（12 DIP 次要色「近 1 個月」）。
fn period_caption() -> UiNode {
    small_text(PERIOD_LABEL, FONT_SECONDARY_MIN_DIP, false)
}

/// 清單還有沒列出來的股票時的說明。
fn more_caption(total: usize, shown: usize) -> Option<UiNode> {
    (total > shown).then(|| {
        small_text(
            format!("另有 {} 檔", total - shown),
            FONT_SECONDARY_MIN_DIP,
            false,
        )
    })
}

fn row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

fn column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

impl StocksWidget {
    fn apply_config(&mut self, config: &str) -> bool {
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        let mut symbols: Option<&str> = None;
        let mut live: Option<&str> = None;
        for line in config.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "symbols" => symbols = Some(value),
                "color_scheme" => {
                    self.scheme = if value == "us" {
                        ColorScheme::Us
                    } else {
                        ColorScheme::Tw
                    };
                }
                "display_style" => {
                    self.style = if value == "focus" {
                        StockStyle::Focus
                    } else {
                        StockStyle::Watchlist
                    };
                }
                "stocks_live_state" if !value.is_empty() => live = Some(value),
                refresh::RESULT_KEY => self.apply_refresh_result(value),
                _ => {}
            }
        }
        // 設定鍵的順序不固定：先套用代號清單，再套用報價
        let mut symbols_changed = false;
        if let Some(raw) = symbols {
            let next = entries_from(raw, &self.entries);
            symbols_changed = next.len() != self.entries.len()
                || next
                    .iter()
                    .zip(&self.entries)
                    .any(|(a, b)| a.symbol != b.symbol);
            self.entries = next;
        }
        match live {
            Some(NO_DATA_WIRE) => {
                for entry in &mut self.entries {
                    (entry.quote, entry.ok_s) = (None, None);
                    (entry.missing, entry.unknown) = (false, false);
                }
                (self.last_ok_s, self.last_failed, self.syncing) = (None, false, false);
            }
            Some(wire) => self.parse_live_state(wire),
            None => {}
        }
        symbols_changed
    }

    /// 「立即更新」的結果：已經有答案時不再等報價，免得逾時後又被當成更新失敗。
    /// 忙碌表示另一次更新還在進行，仍然繼續等。
    fn apply_refresh_result(&mut self, raw: &str) {
        let waiting = self.refresh.is_updating();
        self.refresh.apply_result(Some(raw));
        if !waiting || self.refresh.is_updating() {
            return;
        }
        match refresh::Outcome::from_wire(raw) {
            Some(refresh::Outcome::Failed) => (self.syncing, self.last_failed) = (false, true),
            Some(refresh::Outcome::Done | refresh::Outcome::TooSoon) => self.syncing = false,
            _ => {}
        }
    }

    /// 套用宿主回傳的線路資料；不含本小工具任何代號的資料（其他實例的回應）會被忽略。
    fn parse_live_state(&mut self, wire: &str) {
        let mut records = wire.split(';');
        let header: Vec<&str> = records.next().unwrap_or("").split('|').collect();
        let (Some(&"1"), Some(fetched_s)) = (
            header.first(),
            header.get(1).and_then(|f| f.trim().parse::<u64>().ok()),
        ) else {
            return;
        };
        let tz_offset = header.get(2).and_then(|f| f.trim().parse::<i32>().ok());

        let (mut matched, mut succeeded, mut unknown) = (0_usize, 0_usize, 0_usize);
        let mut kept_s: Option<u64> = None;
        for record in records {
            let fields: Vec<&str> = record.split('|').collect();
            let symbol = fields.first().map_or("", |f| f.trim());
            let Some(entry) = self.entries.iter_mut().find(|e| e.symbol == symbol) else {
                continue;
            };
            matched += 1;
            entry.unknown = fields.get(1).is_some_and(|f| f.trim() == UNKNOWN_SYMBOL);
            // 有第八欄：這一次失敗，宿主帶回上一次取得的報價與當時的時間。
            // 時間比這次晚（系統時鐘往回調）也一樣是舊報價，不能當成剛更新
            let kept = fields.get(7).map(|f| f.trim().parse::<u64>().ok());
            if let Some(quote) = parse_quote(&fields) {
                entry.quote = Some(quote);
                entry.missing = kept.is_some();
                entry.ok_s = kept.unwrap_or(Some(fetched_s));
                kept_s = kept_s.max(kept.flatten());
                succeeded += usize::from(kept.is_none());
            } else {
                // 保留上一筆報價，只標記這次沒有取得
                entry.missing = true;
                unknown += usize::from(entry.unknown);
            }
        }
        if matched == 0 {
            return;
        }
        if let Some(tz) = tz_offset.filter(|tz| (-720..=840).contains(tz)) {
            self.tz_offset_min = tz;
        }
        self.syncing = false;
        // 代號有錯不是連線失敗
        self.last_failed = succeeded == 0 && unknown < matched;
        if succeeded > 0 {
            self.last_ok_s = Some(fetched_s);
        } else {
            self.last_ok_s = self.last_ok_s.max(kept_s);
        }
    }

    fn request_sync(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        let symbols: Vec<&str> = self.entries.iter().map(|e| e.symbol.as_str()).collect();
        let uri = format!("deskkit-action://stocks/sync?{}", symbols.join(","));
        let _ = host_open_uri(&uri);
        self.syncing = true;
        if self.clock_ms == 0 {
            self.stamp_pending = true;
        } else {
            self.last_request_ms = self.clock_ms;
        }
    }

    /// 同步間隔：追蹤的市場開盤中為 60 秒，其餘時段 15 分鐘；上次失敗時最多 5 分鐘後重試。
    fn sync_interval_ms(&self, now_ms: u64) -> u64 {
        let open = self.entries.iter().any(|e| market_open(&e.symbol, now_ms));
        let base = if open {
            OPEN_INTERVAL_MS
        } else {
            CLOSED_INTERVAL_MS
        };
        if self.last_failed {
            base.min(RETRY_INTERVAL_MS)
        } else {
            base
        }
    }

    /// 下一次需要醒來的時間：下次同步、等待回應的期限、「立即更新」的說明收起，取最早的一個。
    fn next_wakeup(&self, now_ms: u64) -> u64 {
        let sync = self.last_request_ms + self.sync_interval_ms(now_ms);
        let mut at = sync.min(now_ms + IDLE_WAKEUP_MS);
        if self.syncing {
            at = at.min(self.last_request_ms + RESPONSE_TIMEOUT_MS + 1);
        }
        self.refresh.next_wakeup().map_or(at, |r| r.min(at))
    }

    /// 把 UNIX 秒換算為本機（月, 日, 時, 分, 日序）。
    fn local_parts(&self, unix_s: u64) -> (i64, i64, i64, i64, i64) {
        let local = i64::try_from(unix_s).unwrap_or(0) + i64::from(self.tz_offset_min) * 60;
        let days = local.div_euclid(86_400);
        let minute_of_day = local.rem_euclid(86_400) / 60;
        let (month, day) = month_day_from_days(days);
        (month, day, minute_of_day / 60, minute_of_day % 60, days)
    }

    /// 本機時間字串；與目前同一天時只顯示時分。
    fn format_local_time(&self, unix_s: u64, now_ms: u64) -> String {
        let (month, day, hour, minute, days) = self.local_parts(unix_s);
        let today = self.local_parts(now_ms / 1000).4;
        if now_ms == 0 || days == today {
            format!("{hour:02}:{minute:02}")
        } else {
            format!("{month}/{day} {hour:02}:{minute:02}")
        }
    }

    /// 最短的本機時間：今天寫時分，其他日子只寫日期。
    fn format_local_short(&self, unix_s: u64, now_ms: u64) -> String {
        let (month, day, .., days) = self.local_parts(unix_s);
        if now_ms > 0 && days != self.local_parts(now_ms / 1000).4 {
            format!("{month}/{day}")
        } else {
            self.format_local_time(unix_s, now_ms)
        }
    }

    /// 報價已超過一天沒有更新（以最後一次成功取得報價的時間計；時間未知時視為未過期）。
    fn is_stale(&self, now_ms: u64) -> bool {
        now_ms > 0
            && self
                .last_ok_s
                .is_some_and(|at| (now_ms / 1000).saturating_sub(at) > STALE_AFTER_S)
    }

    /// 報價時間至今相隔的本機日曆天數（至少 1）。
    fn stale_days(&self, at: u64, now_ms: u64) -> i64 {
        let then = self.local_parts(at).4;
        let today = self.local_parts(now_ms / 1000).4;
        (today - then).max(1)
    }

    /// 完全沒有報價：卡片只留骨架與一行說明。
    fn is_empty(&self) -> bool {
        self.entries.iter().all(|e| e.quote.is_none())
    }

    /// 每一個代號都查無報價。
    fn all_unknown(&self) -> bool {
        !self.entries.is_empty() && self.entries.iter().all(|e| e.unknown && e.quote.is_none())
    }

    /// 完全沒有報價時的說明，放在價格的位置。
    fn empty_message(&self, now_ms: u64) -> UiNode {
        UiNode::Text {
            content: self.status_text(now_ms),
            size: EMPTY_MESSAGE_SIZE,
            weight: 500,
            color: SemanticColor::Secondary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 卡面狀態列文字：更新時間、更新中或失敗狀態（不顯示任何推測數字）。
    ///
    /// 報價超過一天沒有更新時改寫為「12/10 19:17 · 已 N 天未更新」（不再重複「更新於」，
    /// 並以警示色呈現，見 [`Self::status_node`]）。
    fn status_text(&self, now_ms: u64) -> String {
        if self.entries.is_empty() {
            return "請在設定中輸入代號".to_string();
        }
        if let Some(note) = self.refresh.note() {
            return note.to_string();
        }
        match self.last_ok_s {
            Some(at) => {
                let time = self.format_local_time(at, now_ms);
                if self.last_failed {
                    format!("{UPDATE_FAILED} · 更新於 {time}")
                } else if self.is_stale(now_ms) {
                    format!("{time} · 已 {} 天未更新", self.stale_days(at, now_ms))
                } else {
                    format!("更新於 {time}")
                }
            }
            None if self.last_failed => UPDATE_FAILED.to_string(),
            None if self.syncing => "更新中…".to_string(),
            None if self.all_unknown() => NOT_FOUND.to_string(),
            None => "無資料".to_string(),
        }
    }

    fn trend_color(&self, trend: Option<Trend>) -> SemanticColor {
        match (trend, self.scheme) {
            (Some(Trend::Up), ColorScheme::Tw) | (Some(Trend::Down), ColorScheme::Us) => {
                SemanticColor::Danger
            }
            (Some(Trend::Up), ColorScheme::Us) | (Some(Trend::Down), ColorScheme::Tw) => {
                SemanticColor::Success
            }
            _ => SemanticColor::Secondary,
        }
    }

    /// 這一檔的報價比卡片的更新時間舊：最近一次更新沒有取得它，或明顯落後其他檔。
    fn outdated_since(&self, entry: &Entry) -> Option<u64> {
        let (own, latest) = (entry.ok_s?, self.last_ok_s?);
        let lag = latest.saturating_sub(own);
        (lag > 0 && (entry.missing || lag > LAGGING_AFTER_S)).then_some(own)
    }

    /// 當日漲跌的紅綠；舊報價改為次要色，不讓過去的漲跌看起來像現在的行情。
    fn entry_color(&self, entry: &Entry) -> SemanticColor {
        if self.outdated_since(entry).is_some() {
            return SemanticColor::Secondary;
        }
        self.trend_color(entry.quote.as_ref().and_then(Quote::trend))
    }

    /// 主名稱（粗體）：個股為代號；指數（`^` 開頭）為中文名稱，尚無名稱時為去掉 `^` 的代碼。
    fn symbol_node(entry: &Entry, size: f32, max_units: usize) -> UiNode {
        let label = match index_code(&entry.symbol) {
            Some(code) => entry
                .quote
                .as_ref()
                .map(|q| clip_name(&q.name, max_units))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| code.to_string()),
            None => entry.symbol.clone(),
        };
        UiNode::Text {
            content: label,
            size,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 名稱小字；沒有報價時顯示狀態而非任何替代數字。
    ///
    /// 指數的中文名稱已是主名稱，次行改放常見英文代號（`^TWII` → `TAIEX`；未知者為去掉 `^` 的代碼）。
    ///
    /// 舊報價（見 [`Self::outdated_since`]）的次行改為它自己的報價時間。
    fn name_node(&self, entry: &Entry, size: f32, max_units: usize, now_ms: u64) -> UiNode {
        if let Some(at) = self.outdated_since(entry) {
            return small_text(
                format!("{} 報價", self.format_local_time(at, now_ms)),
                size,
                true,
            );
        }
        let name = match (&entry.quote, index_code(&entry.symbol)) {
            (Some(_), Some(code)) => index_alias(code).to_string(),
            (Some(quote), None) => clip_name(&quote.name, max_units),
            // 每一檔都查無報價時由狀態文字說一次
            (None, _) if entry.unknown && !self.all_unknown() => NOT_FOUND.to_string(),
            (None, _) => String::new(),
        };
        small_text(name, size, false)
    }

    /// 現價；這一檔沒有報價時為「—」。
    fn price_text(entry: &Entry) -> String {
        entry
            .quote
            .as_ref()
            .map_or_else(|| PLACEHOLDER.to_string(), |q| format_price(q.price))
    }

    /// 現價的顏色：平時主色；舊報價或沒有報價時為次要色。
    fn price_color(&self, entry: &Entry) -> SemanticColor {
        if entry.quote.is_none() || self.outdated_since(entry).is_some() {
            SemanticColor::Secondary
        } else {
            SemanticColor::Primary
        }
    }

    fn price_node(&self, entry: &Entry, size: f32) -> UiNode {
        let color = self.price_color(entry);
        text_node(Self::price_text(entry), size, 500, color, true)
    }

    /// 焦點檔的大字價格：位數多時縮小字級。
    fn big_price_node(&self, entry: &Entry, base: f32, fit_chars: u8) -> UiNode {
        let size = fit_size(&Self::price_text(entry), base, fit_chars);
        self.price_node(entry, size)
    }

    /// 漲跌幅（依配色慣例上色）。
    fn pct_node(&self, entry: &Entry, size: f32) -> UiNode {
        let text = entry
            .quote
            .as_ref()
            .and_then(Quote::change)
            .map_or_else(String::new, |(_, pct)| format_pct(pct));
        text_node(text, size, 600, self.entry_color(entry), true)
    }

    /// 漲跌金額與漲跌幅：`▲ 25.00 (0.64%)`（方向箭頭只標一次）。
    fn change_node(&self, entry: &Entry, size: f32) -> UiNode {
        let text = entry
            .quote
            .as_ref()
            .and_then(|q| q.change().map(|(delta, pct)| (delta, pct, q.price)))
            .map_or_else(String::new, |(delta, pct, price)| {
                format!("{} ({:.2}%)", format_delta(delta, price), pct.abs())
            });
        text_node(text, size, 600, self.entry_color(entry), true)
    }

    /// 沒有標示期間漲跌的走勢線：顏色與旁邊的當日漲跌相同（見 [`Self::entry_color`]）；
    /// 旁邊寫著一個月漲跌時改用 [`Self::period_spark`]。
    /// 沒有歷史資料時回傳空圖（維持欄位對齊但不畫任何線），整張卡片都沒有資料時只有格線。
    fn spark_node(&self, entry: &Entry) -> UiNode {
        self.colored_spark(entry, self.entry_color(entry))
    }

    fn colored_spark(&self, entry: &Entry, color: SemanticColor) -> UiNode {
        let chart = UiNode::Sparkline {
            points: entry
                .quote
                .as_ref()
                .map_or_else(Vec::new, |q| q.spark.clone()),
            secondary: None,
            auto_scale: false,
            color,
        };
        if self.is_empty() {
            chart.with_grid_lines(EMPTY_GRID_LINES)
        } else {
            chart
        }
    }

    fn has_spark(entry: &Entry) -> bool {
        entry.quote.as_ref().is_some_and(|q| q.spark.len() >= 2)
    }

    /// 走勢圖的位置：走勢線、（完全沒有資料時）空的格線；只有這一檔沒有走勢時為彈性間隔。
    fn spark_or_spacer(&self, entry: &Entry) -> UiNode {
        if Self::has_spark(entry) || self.is_empty() {
            self.spark_node(entry)
        } else {
            UiNode::Spacer
        }
    }

    /// 狀態列小字：平時為次要色；報價超過一天沒有更新時改為警示色。
    fn status_node(&self, now_ms: u64) -> UiNode {
        UiNode::Text {
            content: self.status_text(now_ms),
            size: FONT_SECONDARY_MIN_DIP,
            weight: 500,
            color: if self.is_stale(now_ms) && self.refresh.note().is_none() {
                SemanticColor::Warning
            } else {
                SemanticColor::Secondary
            },
            tabular_nums: true,
            ellipsis: true,
        }
    }

    /// 4×2 的狀態小字：欄寬放不下完整日期時間，過期與無法取得報價時改用短句（不是今天時只寫日期）。
    fn compact_status_node(&self, now_ms: u64) -> UiNode {
        let (content, color) = match self.last_ok_s {
            _ if self.refresh.note().is_some() => return self.status_node(now_ms),
            Some(at) if self.last_failed => (
                format!("{UPDATE_FAILED} · {}", self.format_local_short(at, now_ms)),
                SemanticColor::Secondary,
            ),
            Some(at) if self.is_stale(now_ms) => (
                format!("已 {} 天未更新", self.stale_days(at, now_ms)),
                SemanticColor::Warning,
            ),
            _ => return self.status_node(now_ms),
        };
        UiNode::Text {
            content,
            size: FONT_SECONDARY_MIN_DIP,
            weight: 500,
            color,
            tabular_nums: true,
            ellipsis: true,
        }
    }

    /// 4×2 的底部狀態列：更新時間在左、更新按鈕在右（4×2 的頂端是報價，沒有標題列）。
    ///
    /// 卡片上方已經說明沒有資料時（`stated`）不重複狀態。
    fn medium_footer(&self, stated: bool, now_ms: u64) -> UiNode {
        let mut children = vec![UiNode::Spacer, self.refresh.button()];
        if !stated {
            children.insert(0, self.compact_status_node(now_ms));
        }
        row(6.0, children)
    }

    /// 兩行式清單列：上行代號與價格、下行名稱與漲跌幅。
    fn compact_row(&self, entry: &Entry, max_units: usize, now_ms: u64) -> UiNode {
        let lines = column(
            0.0,
            vec![
                UiNode::HStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: vec![
                        Self::symbol_node(entry, FONT_BODY_MIN_DIP, 10),
                        UiNode::Spacer,
                        self.price_node(entry, FONT_BODY_MIN_DIP),
                    ],
                },
                UiNode::HStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: vec![
                        self.name_node(entry, FONT_SECONDARY_MIN_DIP, max_units, now_ms),
                        UiNode::Spacer,
                        self.pct_node(entry, FONT_SECONDARY_MIN_DIP),
                    ],
                },
            ],
        );
        opens(entry, lines)
    }

    /// 代號（13 DIP 600）與名稱（12 DIP 次要色）同一行，名稱接在代號右側；各尺寸焦點檔一致。
    fn symbol_name_row(&self, entry: &Entry, max_units: usize, now_ms: u64) -> UiNode {
        row(6.0, self.symbol_name_cells(entry, max_units, None, now_ms))
    }

    /// 焦點檔的標題列：代號、名稱與最右邊的更新按鈕；`hint` 為取代名稱的狀態短句。
    fn symbol_title_row(
        &self,
        entry: &Entry,
        max_units: usize,
        hint: Option<UiNode>,
        now_ms: u64,
    ) -> UiNode {
        let mut children = self.symbol_name_cells(entry, max_units, hint, now_ms);
        children.push(self.refresh.button());
        row(6.0, children)
    }

    fn symbol_name_cells(
        &self,
        entry: &Entry,
        max_units: usize,
        hint: Option<UiNode>,
        now_ms: u64,
    ) -> Vec<UiNode> {
        let mut symbol = Self::symbol_node(entry, 13.0, max_units.min(16));
        // 同列放不下時先省略名稱：代號少了幾個字就認不出是哪一檔
        if index_code(&entry.symbol).is_none() {
            let width = compact::text_width(&entry.symbol, 13.0).ceil();
            symbol = symbol.with_width_range(Some(width.min(SYMBOL_MIN_WIDTH)), None);
        }
        let mut children = vec![symbol];
        // 長代號旁只剩得下「…」時不放名稱
        let cramped = index_code(&entry.symbol).is_none()
            && max_units <= 12
            && display_units(&entry.symbol) >= 9
            && entry
                .quote
                .as_ref()
                .is_some_and(|q| display_units(&q.name) > 4);
        // 很長的指數名稱獨佔整行，不把代碼擠成「T…」；舊報價的時間一定保留
        let long_index_name = index_code(&entry.symbol).is_some()
            && entry
                .quote
                .as_ref()
                .is_some_and(|q| display_units(&clip_name(&q.name, max_units)) > max_units);
        if let Some(hint) = hint {
            children.push(hint);
        } else if (!long_index_name && !cramped) || self.outdated_since(entry).is_some() {
            children.push(self.name_node(entry, FONT_SECONDARY_MIN_DIP, max_units, now_ms));
        }
        children.push(UiNode::Spacer);
        children
    }

    /// 4×2 的焦點區塊：代號與名稱同一行、大字價格與漲跌。
    fn hero(&self, entry: &Entry, price_size: f32, fit_chars: u8, now_ms: u64) -> Vec<UiNode> {
        let head = self.symbol_name_row(entry, 18, now_ms);
        if self.is_empty() {
            return vec![head, self.empty_message(now_ms)];
        }
        let price = vec![
            head,
            self.big_price_node(entry, price_size, fit_chars),
            self.change_node(entry, FONT_BODY_MIN_DIP),
        ];
        vec![opens(entry, column(1.0, price))]
    }

    fn empty_card(&self, now_ms: u64) -> UiNode {
        UiNode::VStack {
            gap: 4.0,
            padding: CARD_PADDING_DIP,
            children: vec![
                text_node("股市", 13.0, 600, SemanticColor::Secondary, false),
                UiNode::Spacer,
                self.status_node(now_ms),
            ],
        }
    }

    /// 報價過期時的報價日期（本機「月/日」，例如 `12/10`）；未過期或時間未知時為 `None`。
    fn stale_date(&self, now_ms: u64) -> Option<String> {
        if !self.is_stale(now_ms) {
            return None;
        }
        let (month, day, ..) = self.local_parts(self.last_ok_s?);
        Some(format!("{month}/{day}"))
    }

    /// 最近一次更新失敗，而且從上次取得報價到現在，這一檔的市場開過盤：卡面上的價格可能已經不對。
    /// 收盤後才斷線時價格仍是最後的收盤價，不算。
    fn offline_and_outdated(&self, entry: &Entry, now_ms: u64) -> bool {
        // 比開盤時段短很多的取樣間隔；超過一天由 [`Self::is_stale`] 處理，因此次數有上限
        const STEP_S: u64 = 15 * 60;
        let steps = usize::try_from(STALE_AFTER_S / STEP_S).unwrap_or(0) + 1;
        let since = entry.ok_s.unwrap_or(now_ms / 1000);
        self.last_failed
            && (since..now_ms / 1000)
                .step_by(usize::try_from(STEP_S).unwrap_or(1))
                .take(steps)
                .map(|at| at * 1000)
                .chain(std::iter::once(now_ms))
                .any(|at_ms| market_open(&entry.symbol, at_ms))
    }

    /// 2×2 漲跌列末尾的提示：報價過期時為警示色的報價日期；沒有更新成功且價格可能已經變動時
    /// 為次要色的「未更新」。一切正常時為 `None`。
    fn small_mark(&self, first: &Entry, now_ms: u64) -> Option<(String, SemanticColor)> {
        self.stale_date(now_ms)
            .map(|date| (format!("{date} 報價"), SemanticColor::Warning))
            .or_else(|| {
                self.offline_and_outdated(first, now_ms)
                    .then(|| ("未更新".to_string(), SemanticColor::Secondary))
            })
    }

    /// 2×2 漲跌列：需要時在漲跌末尾接 12 DIP 的提示（見 [`Self::small_mark`]，2×2 唯一的過期與
    /// 未更新提示）；同列放不下時提示改放下一行（漲跌字串太長，或提示是「12/6 報價」）。
    fn small_change_rows(&self, first: &Entry, now_ms: u64) -> Vec<UiNode> {
        let change = self.change_node(first, FONT_SECONDARY_MIN_DIP);
        let Some((mark, color)) = self.small_mark(first, now_ms) else {
            return vec![change];
        };
        let short_mark = mark.chars().count() <= SMALL_MARK_INLINE_CHARS;
        let mark_node = text_node(mark, FONT_SECONDARY_MIN_DIP, 500, color, true);
        let change_chars = match &change {
            UiNode::Text { content, .. } => content.chars().count(),
            _ => 0,
        };
        if short_mark && change_chars <= SMALL_CHANGE_INLINE_CHARS {
            vec![UiNode::HStack {
                // 兩側各一個間距：再大就放不下 14 個字元的漲跌與三個字的提示
                gap: 4.0,
                padding: 0.0,
                children: vec![change, UiNode::Spacer, mark_node],
            }]
        } else {
            vec![change, mark_node]
        }
    }

    /// 沒有狀態列的 2×2：「立即更新」沒有成功時的短句。
    fn refresh_hint(&self) -> Option<UiNode> {
        self.refresh
            .note()
            .filter(|_| !self.refresh.is_updating() && !self.is_empty())
            .map(|note| small_text(note, FONT_SECONDARY_MIN_DIP, false))
    }

    /// 2×2：只顯示焦點檔（清單第一檔）——代號與名稱、走勢線、價格與漲跌；
    /// 不論樣式都不塞多檔清單，也不放更新時間（尚無報價時才以狀態文字說明原因）。
    /// 報價過期或沒有更新成功時，漲跌列末尾加一個小提示（見 [`Self::small_mark`]）。
    fn render_small(&self, first: &Entry, now_ms: u64) -> UiNode {
        let mut children = vec![
            // 更新的結果暫時取代名稱；更新中由轉動的按鈕表示
            self.symbol_title_row(first, 10, self.refresh_hint(), now_ms),
            self.spark_or_spacer(first),
        ];
        let mut gap = 3.0;
        if self.is_empty() {
            children.push(self.empty_message(now_ms));
        } else {
            let mut price = vec![self.big_price_node(first, 24.0, 9)];
            if first.quote.is_some() {
                price.extend(self.small_change_rows(first, now_ms));
            } else {
                price.push(self.status_node(now_ms));
            }
            // 提示自成一行時多一列：間距收 1 DIP，走勢線不必更矮
            if price.len() > 2 {
                gap = 2.0;
            }
            children.push(opens(first, column(gap, price)));
        }
        UiNode::VStack {
            gap,
            padding: CARD_PADDING_DIP,
            children,
        }
    }

    /// 4×2 清單樣式的焦點欄：代號與名稱同列（同 2×2）、大字價格、漲跌列（只放漲跌），
    /// 其下緊接走勢線撐滿欄寬與剩餘高度，底部是更新時間。
    /// 4×2 不標「1 個月走勢」：夾在漲跌與走勢線之間的小字像是漂浮的孤行，期間說明留給
    /// 4×4 標題列與 6×4 右欄小標。
    fn medium_watch_focus(&self, first: &Entry, now_ms: u64) -> Vec<UiNode> {
        if self.is_empty() {
            let mut children = self.hero(first, 28.0, 8, now_ms);
            children.push(self.spark_node(first));
            children.push(self.medium_footer(true, now_ms));
            return children;
        }
        let price = vec![
            self.symbol_name_row(first, 12, now_ms),
            self.big_price_node(first, 28.0, 8),
            self.change_node(first, FONT_SECONDARY_MIN_DIP),
        ];
        vec![
            opens(first, column(1.0, price)),
            self.spark_or_spacer(first),
            self.medium_footer(false, now_ms),
        ]
    }

    /// 清單只有一檔時沒有東西可列：改用焦點樣式，不留半張空白。
    fn shown_style(&self) -> StockStyle {
        if self.entries.len() < 2 {
            StockStyle::Focus
        } else {
            self.style
        }
    }

    fn render_medium(&self, first: &Entry, now_ms: u64) -> UiNode {
        // 清單樣式：左欄是焦點檔與更新時間，右欄固定三檔報價
        let (left, right) = match self.shown_style() {
            StockStyle::Watchlist => {
                let rows = self
                    .entries
                    .iter()
                    .skip(1)
                    .take(3)
                    .map(|e| self.compact_row(e, 12, now_ms));
                let mut right = Vec::with_capacity(5);
                for row in rows {
                    if !right.is_empty() {
                        right.push(UiNode::Spacer);
                    }
                    right.push(row);
                }
                // 只有兩檔：第二檔也畫走勢線，不留半欄空白
                if let [_, second] = self.entries.as_slice() {
                    right.push(self.spark_or_spacer(second));
                }
                (self.medium_watch_focus(first, now_ms), right)
            }
            StockStyle::Focus => {
                let mut left = self.hero(first, 28.0, 8, now_ms);
                left.push(UiNode::Spacer);
                // 左欄底部與右欄狀態列同高：昨收
                if let Some(prev) = first.quote.as_ref().and_then(|q| q.prev_close) {
                    left.push(detail_row("昨收", format_price(prev)));
                }
                // 4×2 不標走勢期間（同清單樣式，見 [`Self::medium_watch_focus`]）
                let right = vec![
                    self.spark_or_spacer(first),
                    self.medium_footer(self.is_empty(), now_ms),
                ];
                (left, right)
            }
        };
        UiNode::HStack {
            gap: 20.0,
            padding: CARD_PADDING_DIP,
            children: vec![
                column(1.0, left).with_flex_share(1.0),
                column(4.0, right).with_flex_share(1.0),
            ],
        }
    }
}

impl Widget for StocksWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.stocks"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        self.request_sync();
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        if self.apply_config(config) {
            self.request_sync();
        }
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        self.clock_ms = timestamp_ms;
        let mut dirty = self.refresh.observe(timestamp_ms);
        let markets: Vec<_> = self
            .entries
            .iter()
            .map(|e| Self::market_state(e, timestamp_ms))
            .collect();
        dirty |= !self.markets.is_empty() && markets != self.markets;
        self.markets = markets;
        if self.stamp_pending {
            self.stamp_pending = false;
            self.last_request_ms = timestamp_ms;
            let _ = host_request_wakeup(self.next_wakeup(timestamp_ms));
            return dirty;
        }
        let since_request = timestamp_ms.saturating_sub(self.last_request_ms);
        if self.syncing && since_request > RESPONSE_TIMEOUT_MS {
            // 宿主沒有回應（離線、逾時或要求被節流）：標記失敗並保留上一筆資料
            self.syncing = false;
            self.last_failed = true;
            dirty = true;
        }
        if since_request >= self.sync_interval_ms(timestamp_ms) {
            self.request_sync();
        }
        let _ = host_request_wakeup(self.next_wakeup(timestamp_ms));
        dirty
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        if let Some(symbol) = action_id.strip_prefix(OPEN_PREFIX) {
            let known = |e: &&Entry| e.symbol == symbol && e.quote.is_some();
            if let Some(entry) = self.entries.iter().find(known) {
                let _ = host_open_uri(&quote_page(&entry.symbol));
            }
            return false;
        }
        match action_id {
            "refresh" => {
                // 沒有代號就沒有東西可更新；卡片上已經寫了要先輸入代號
                if !self.entries.is_empty() && self.refresh.request() {
                    self.request_sync();
                }
                true
            }
            "toggle_scheme" => {
                self.scheme = match self.scheme {
                    ColorScheme::Tw => ColorScheme::Us,
                    ColorScheme::Us => ColorScheme::Tw,
                };
                true
            }
            "cycle_style" => {
                self.style = match self.style {
                    StockStyle::Watchlist => StockStyle::Focus,
                    StockStyle::Focus => StockStyle::Watchlist,
                };
                true
            }
            _ => false,
        }
    }

    /// 直欄裡沒有走勢線、也沒有彈性間隔的列與群組只取內容高度，剩餘高度留給走勢線與彈性間隔。
    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut flat = self.on_render(ctx).to_flat_nodes();
        let index = |id: u32| flat.iter().position(|n| n.id == id);
        let parent = |i: usize| flat[i].parent.and_then(index);
        let is_column = |i: usize| matches!(flat[i].kind, FlatNodeKind::VStack);
        let mut stretches = vec![false; flat.len()];
        for (i, node) in flat.iter().enumerate() {
            let grows = match node.kind {
                FlatNodeKind::Sparkline { .. } => true,
                FlatNodeKind::Spacer => parent(i).is_some_and(is_column),
                _ => false,
            };
            let mut up = if grows { parent(i) } else { None };
            while let Some(p) = up.filter(|p| !stretches[*p]) {
                stretches[p] = true;
                up = parent(p);
            }
        }
        let fixed: Vec<usize> = (0..flat.len())
            .filter(|&i| {
                matches!(flat[i].kind, FlatNodeKind::VStack | FlatNodeKind::HStack)
                    && !stretches[i]
                    && parent(i).is_some_and(is_column)
            })
            .collect();
        for i in fixed {
            flat[i].style.flex_grow = 0.0;
        }
        flat
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let now_ms = ctx.timestamp_ms;
        let Some(first) = self.entries.first() else {
            return if ctx.size.is_slim() {
                Self::slim_empty_card(ctx.size)
            } else {
                self.empty_card(now_ms)
            };
        };
        match ctx.size {
            WidgetSize::Narrow1x2 => self.render_narrow(first, now_ms),
            WidgetSize::Short2x1 => self.render_short(first, now_ms),
            WidgetSize::Tall2x4 => self.render_tall(first, now_ms),
            WidgetSize::Small2x2 => self.render_small(first, now_ms),
            WidgetSize::Medium4x2 => self.render_medium(first, now_ms),
            WidgetSize::Large4x4 => self.render_large(first, now_ms),
            WidgetSize::XLarge6x4 => self.render_xlarge(first, now_ms),
        }
    }
}

deskkit_sdk::export_widget!(StocksWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::ThemeMode;

    use super::*;

    /// 取自 2026-12-10 實際連線的宿主輸出（2330 與 AAPL），另加一筆失敗代號。
    const LIVE: &str = "1|1796901174|480;2330|台積電|TWD|2110|2115|1796884200|2285,2395,2340,2350,2215,2170,2175,2100,2000,2030,2230,2150,2145,2180,2280,2280,2310,2315,2260,2140,2130,2120,2110;AAPL|Apple Inc.|USD|352.27|354.05|1796850001|348.51,355.63,354.88,356.27,352.78,351.91,352.45,349.21,342.56,349.08,354.07,355.58,358.54,354,351.19,350.95,346.85,345.87,349.46,354.05,352.27;NOPE||||||";
    /// 2026-12-10 19:15（UTC+8）
    const NOW_MS: u64 = 1_796_901_300_000;
    const SIZES: [WidgetSize; 7] = WidgetSize::ALL;

    /// 1×2 的價格去掉多餘的零。
    fn tsmc_price(size: WidgetSize) -> &'static str {
        if size == WidgetSize::Narrow1x2 {
            "2,110"
        } else {
            "2,110.00"
        }
    }

    fn sparks(nodes: &[FlatUiNode]) -> usize {
        nodes
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::Sparkline { .. }))
            .count()
    }

    fn buttons(nodes: &[FlatUiNode]) -> Vec<(&str, &str)> {
        nodes
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Button {
                    action_id, icon, ..
                } if !action_id.starts_with(OPEN_PREFIX) => {
                    Some((action_id.as_str(), icon.as_deref().unwrap_or("")))
                }
                _ => None,
            })
            .collect()
    }

    fn widget_with(config: &str) -> StocksWidget {
        let mut w = StocksWidget::default();
        w.on_init(config).expect("init");
        w
    }

    fn render(w: &StocksWidget, size: WidgetSize) -> Vec<FlatUiNode> {
        let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.5);
        ctx.timestamp_ms = NOW_MS;
        w.on_render_flat(&ctx)
    }

    fn texts(nodes: &[FlatUiNode]) -> Vec<String> {
        nodes
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Text { content, .. } => {
                    Some(content.trim_start_matches("[center]").to_string())
                }
                _ => None,
            })
            .collect()
    }

    fn color_of(nodes: &[FlatUiNode], text: &str) -> Option<SemanticColor> {
        nodes.iter().find_map(|n| match &n.kind {
            FlatNodeKind::Text { content, color, .. }
                if content.trim_start_matches("[center]") == text =>
            {
                Some(*color)
            }
            _ => None,
        })
    }

    #[test]
    fn index_rows_show_chinese_name_and_plain_code() {
        let live = "1|1796901174|480;^TWII|加權指數|TWD|38880.12|38633.29|1796880780|;^SOX|費城半導體|USD|5000|4900|1796850001|";
        let w = widget_with(&format!(
            "symbols = ^TWII,2330,^SOX,^FOO\nstocks_live_state = {live}"
        ));
        for size in SIZES {
            let all = texts(&render(&w, size));
            // 不露出原始代碼「^TWII」：主名稱為中文名稱，次行為常見英文代號
            assert!(all.iter().all(|t| !t.contains('^')), "{size:?}: {all:?}");
            assert!(all.contains(&"加權指數".to_string()), "{size:?}: {all:?}");
            assert!(all.contains(&"TAIEX".to_string()), "{size:?}: {all:?}");
        }
        let large = texts(&render(&w, WidgetSize::Large4x4));
        // 對照表外的指數：次行為去掉 `^` 的代碼；尚無報價時主名稱也是去掉 `^` 的代碼
        assert!(large.contains(&"費城半導體".to_string()) && large.contains(&"SOX".to_string()));
        assert!(large.contains(&"FOO".to_string()), "{large:?}");
        assert_eq!(index_alias("TWII"), "TAIEX");
        assert_eq!(index_code("2330"), None);
    }

    #[test]
    fn parses_live_state_regardless_of_key_order() {
        // 設定鍵依字母序送達時，報價會排在代號清單之前
        let w = widget_with(&format!(
            "color_scheme = tw\nstocks_live_state = {LIVE}\nsymbols = 2330, aapl, nope"
        ));
        assert_eq!(w.entries.len(), 3);
        let tsmc = w.entries[0].quote.as_ref().expect("2330 quote");
        assert_eq!(tsmc.name, "台積電");
        assert!((tsmc.price - 2110.0).abs() < 1e-9);
        assert_eq!(tsmc.prev_close, Some(2115.0));
        assert_eq!(tsmc.spark.len(), 23);
        assert!(tsmc.spark.iter().all(|p| (0.0..=1.0).contains(p)));
        assert_eq!(tsmc.trend(), Some(Trend::Down));
        assert!(w.entries[2].quote.is_none());
        assert!(w.entries[2].missing);
        assert_eq!(w.last_ok_s, Some(1_796_901_174));
        assert!(!w.last_failed);
        assert_eq!(w.status_text(NOW_MS), "更新於 19:12");
        // 超過一天沒有更新：「日期 時間 · 已 N 天未更新」，不再重複「更新於」
        assert_eq!(
            w.status_text(NOW_MS + 86_400_000),
            "12/10 19:12 · 已 1 天未更新"
        );
    }

    #[test]
    fn quotes_older_than_one_day_are_flagged_in_warning_color() {
        let w = widget_with(&format!(
            "symbols = 2330,AAPL
display_style = watchlist
stocks_live_state = {LIVE}"
        ));
        // 同一天、隔天未滿 24 小時：照常為次要色、不附「未更新」
        let fresh_ms = NOW_MS + 12 * 3_600_000;
        assert!(!w.is_stale(fresh_ms));
        assert_eq!(w.status_text(fresh_ms), "更新於 12/10 19:12");
        // 12/18 檢視 12/10 的報價：警示色，寫明已幾天未更新
        let later_ms = NOW_MS + 8 * 86_400_000;
        assert!(w.is_stale(later_ms));
        // 時間未知（0）時不判定過期
        assert!(!w.is_stale(0));
        for size in [
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            ctx.timestamp_ms = later_ms;
            let nodes = w.on_render(&ctx).to_flat_nodes();
            // 4×2 欄寬不足以放完整日期時間：只寫已幾天未更新
            let stale = if size == WidgetSize::Medium4x2 {
                "已 8 天未更新"
            } else {
                "12/10 19:12 · 已 8 天未更新"
            };
            assert_eq!(
                color_of(&nodes, stale),
                Some(SemanticColor::Warning),
                "{size:?}"
            );
            ctx.timestamp_ms = fresh_ms;
            let nodes = w.on_render(&ctx).to_flat_nodes();
            assert_eq!(
                color_of(&nodes, "更新於 12/10 19:12"),
                Some(SemanticColor::Secondary),
                "{size:?}"
            );
        }
    }

    /// 1×2、2×1 的過期提示不是單獨一個日期；4×4 清單的更新時間和其他版面一樣在左下角。
    #[test]
    fn stale_quotes_are_explained_on_slim_and_large_cards() {
        let render_at = |symbols: &str, size: WidgetSize| {
            let w = widget_with(&format!("symbols = {symbols}\nstocks_live_state = {LIVE}"));
            let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            ctx.timestamp_ms = NOW_MS + 8 * 86_400_000;
            texts(&w.on_render_flat(&ctx))
        };
        let narrow = render_at("2330", WidgetSize::Narrow1x2);
        assert!(narrow.iter().any(|t| t == "8 天前"), "{narrow:?}");
        let short = render_at("2330", WidgetSize::Short2x1);
        assert!(short.iter().any(|t| t == "12/10 報價"), "{short:?}");
        for nodes in [&narrow, &short] {
            assert!(!nodes.iter().any(|t| t == "12/10"));
        }
        let large = render_at("2330,AAPL", WidgetSize::Large4x4);
        assert!(
            large
                .iter()
                .rev()
                .take(2)
                .any(|t| t.ends_with("已 8 天未更新")),
            "{large:?}"
        );
        assert!(!large.iter().any(|t| t == "報價時間"));
    }

    /// 2×2 沒有更新時間列：報價過期時只在漲跌同列末尾加 12 DIP 警示色報價日期（唯一的過期提示，
    /// 代號列不再加圓點）；未過期時不出現。
    #[test]
    fn small_card_flags_stale_quotes_with_warning_date() {
        let w = widget_with(&format!("symbols = 2330,AAPL\nstocks_live_state = {LIVE}"));
        let render_at = |now_ms: u64| {
            let mut ctx = FrameContext::for_size(WidgetSize::Small2x2, ThemeMode::Dark, 1.0);
            ctx.timestamp_ms = now_ms;
            w.on_render_flat(&ctx)
        };
        let stale = render_at(NOW_MS + 8 * 86_400_000);
        let style_of = |nodes: &[FlatUiNode], wanted: &str| {
            nodes.iter().find_map(|n| match &n.kind {
                FlatNodeKind::Text {
                    content,
                    size,
                    color,
                    ..
                } if content == wanted => Some((*size, *color, n.parent)),
                _ => None,
            })
        };
        assert_eq!(style_of(&stale, "●"), None, "不再有警示圓點");
        let warnings = stale
            .iter()
            .filter(|n| {
                matches!(
                    n.kind,
                    FlatNodeKind::Text {
                        color: SemanticColor::Warning,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(warnings, 1, "只有一個過期提示");
        let date = style_of(&stale, "12/10 報價");
        let change = style_of(&stale, "\u{25BC} 5.00 (0.24%)");
        assert!(
            matches!(date, Some((s, SemanticColor::Warning, _)) if (s - FONT_SECONDARY_MIN_DIP).abs() < 0.01)
        );
        let parent = date
            .and_then(|d| d.2)
            .and_then(|i| stale.get(i as usize))
            .map(|n| &n.kind);
        assert!(
            matches!(parent, Some(FlatNodeKind::VStack)),
            "寫明是報價的日期自成一行：{parent:?}"
        );
        // 2×2 仍不放完整的更新時間文字
        assert!(!texts(&stale).iter().any(|t| t.contains("未更新")));

        let fresh = render_at(NOW_MS);
        assert_eq!(style_of(&fresh, "12/10 報價"), None);
        assert!(change.is_some() && style_of(&fresh, "\u{25BC} 5.00 (0.24%)").is_some());
    }

    /// 2×2 無法取得報價：價格可能已經變動時才標「未更新」；收盤後斷線（價格仍是收盤價）不標，
    /// 超過一天改為報價日期。
    #[test]
    fn small_card_marks_offline_only_when_the_price_may_have_moved() {
        const HOUR_MS: u64 = 3_600_000;
        let all_failed = "stocks_live_state = 1|1796904774|480;2330||||||;AAPL||||||";
        // 報價取得於週四 19:12（UTC+8）
        let mark_at = |symbols: &str, failed: bool, now_ms: u64| {
            let mut w = widget_with(&format!("symbols = {symbols}\nstocks_live_state = {LIVE}"));
            if failed {
                w.on_config_changed(all_failed).expect("config");
            }
            let mut ctx = FrameContext::for_size(WidgetSize::Small2x2, ThemeMode::Dark, 1.0);
            ctx.timestamp_ms = now_ms;
            let nodes = w.on_render_flat(&ctx);
            let has_date = texts(&nodes).iter().any(|t| t == "12/10 報價");
            (color_of(&nodes, "未更新"), has_date)
        };
        let quiet = (None, false);
        let offline = (Some(SemanticColor::Secondary), false);
        // 台股已收盤：當晚不標；隔天 09:18 開盤後才標，收盤後仍標
        assert_eq!(mark_at("2330", true, NOW_MS), quiet);
        assert_eq!(mark_at("2330", true, NOW_MS + 14 * HOUR_MS), offline);
        assert_eq!(mark_at("2330", true, NOW_MS + 20 * HOUR_MS), offline);
        // 美股 21:30 開盤：同一晚就標
        assert_eq!(mark_at("AAPL", true, NOW_MS + HOUR_MS), quiet);
        assert_eq!(mark_at("AAPL", true, NOW_MS + 4 * HOUR_MS), offline);
        // 更新正常時不標；超過一天只寫日期
        assert_eq!(mark_at("2330", false, NOW_MS + 14 * HOUR_MS), quiet);
        assert_eq!(mark_at("2330", true, NOW_MS + 30 * HOUR_MS), (None, true));
    }

    #[test]
    fn stale_footer_counts_days_since_the_quote() {
        let w = widget_with(&format!("symbols = 2330,AAPL\nstocks_live_state = {LIVE}"));
        // 報價 12/10 19:12：未滿一天為「更新於」；之後依本機日曆天數計算（至少 1 天）
        assert_eq!(w.status_text(NOW_MS + 3_600_000), "更新於 19:12");
        assert_eq!(
            w.status_text(NOW_MS + 25 * 3_600_000),
            "12/10 19:12 · 已 1 天未更新"
        );
        assert_eq!(
            w.status_text(NOW_MS + 3 * 86_400_000),
            "12/10 19:12 · 已 3 天未更新"
        );
        assert_eq!(
            w.status_text(NOW_MS + 8 * 86_400_000 - 3_600_000),
            "12/10 19:12 · 已 8 天未更新"
        );
        assert_eq!(w.stale_days(1_796_901_174, 1_796_901_174_000), 1);
    }

    /// 大卡片的期間數字都由收到的日收盤計算。
    #[test]
    fn large_cards_derive_their_facts_from_the_daily_closes() {
        let w = widget_with(&format!(
            "symbols = 2330,AAPL\ndisplay_style = focus\nstocks_live_state = {LIVE}"
        ));
        let large = texts(&render(&w, WidgetSize::Large4x4));
        for text in [
            "2,115.00",
            // 一個月：2,285 → 2,110；五個交易日：2,315 → 2,110
            "\u{25BC} 7.66%",
            "\u{25BC} 8.86%",
            "最低 2,000.00",
            "最高 2,395.00",
            "最近 5 個交易日",
            "最新",
            // 前一個交易日：2,120 → 2,115 之前一天的收盤價
            "2,120.00",
            "已收盤 · TWD",
        ] {
            assert!(large.iter().any(|t| t == text), "{text} {large:?}");
        }
        let wide = texts(&render(&w, WidgetSize::XLarge6x4));
        for text in [
            "單日最大漲",
            "單日最大跌",
            "1 個月平均",
            "近 1 個月",
            "已收盤 · TWD",
        ] {
            assert!(wide.iter().any(|t| t == text), "{text} {wide:?}");
        }
        // 由舊到新：最後一格是最新的報價
        let oldest = wide.iter().position(|t| t == "2,260.00");
        assert!(wide.iter().rposition(|t| t == "2,110.00") > oldest && oldest.is_some());
        // 沒有歷史：不出現任何期間數字，也沒有整排「—」
        let bare = widget_with(
            "symbols = 2330\nstocks_live_state = 1|1796901174|480;2330|台積電|TWD|2110|2115|1796884200|",
        );
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let all = texts(&render(&bare, size)).concat();
            for text in ["最高", "近 5 日", "交易日", "單日", PLACEHOLDER] {
                assert!(!all.contains(text), "{size:?} {all}");
            }
            assert!(all.contains("2,115.00"));
        }
    }

    /// 摘要：漲跌家數與表現最好、最差的一檔；舊報價不列入。
    #[test]
    fn summary_counts_rises_and_falls() {
        let record = |s: &str, price: f64| format!("{s}|{s}|USD|{price}|100|1796901000|");
        let live = |rows: &[String]| {
            format!(
                "symbols = A,B,C,D,E\nstocks_live_state = 1|1796901174|480;{}",
                rows.join(";")
            )
        };
        let all = [
            record("A", 101.0),
            record("B", 97.0),
            record("C", 105.0),
            record("D", 100.0),
            record("E", 99.0),
        ];
        let w = widget_with(&live(&all));
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let shown = texts(&render(&w, size));
            let at = |t: &str| shown.iter().position(|s| s == t);
            for text in ["\u{25B2} 2", "\u{25BC} 2", "平 1"] {
                assert!(at(text).is_some(), "{text} {shown:?}");
            }
            let next = |t: &str| at(t).and_then(|i| shown.get(i + 1)).cloned();
            assert_eq!(next("表現最佳").as_deref(), Some("C"));
            assert_eq!(next("表現最差").as_deref(), Some("B"));
        }
        let three = widget_with(&live(&all[..3]));
        assert!(
            !texts(&render(&three, WidgetSize::Large4x4))
                .iter()
                .any(|t| t == "漲跌家數")
        );
    }

    #[test]
    fn market_state_needs_a_fresh_quote_while_the_exchange_may_be_open() {
        // 2026-12-10（週四）10:00 UTC+8
        let open = 1_796_868_000_000_u64;
        let mut w = widget_with(&format!(
            "symbols = 2330,^N225\nstocks_live_state = 1|{0}|480;2330|台積電|TWD|2110|2115|{0}|;^N225|日經|JPY|1|1|{0}|",
            open / 1_000
        ));
        let state = |w: &StocksWidget, i: usize, at| StocksWidget::market_state(&w.entries[i], at);
        assert_eq!(state(&w, 0, open + 60_000), Some("交易中"));
        // 開盤時段沒有新報價：可能是假日，不說明；收盤後才說已收盤
        assert_eq!(state(&w, 0, open + 3_600_000), None);
        assert_eq!(state(&w, 0, NOW_MS), Some("已收盤"));
        assert_eq!(state(&w, 1, NOW_MS), None);
        // 狀態改變時才要求重繪
        w.on_wakeup(open);
        assert!(!w.on_wakeup(open + 1_000));
        assert!(w.on_wakeup(open + 3_600_000));
    }

    /// 只有知道交易時段的台股與美股才說「已收盤」；全天或時段不同的商品一律不說明。
    #[test]
    fn only_taiwan_and_us_symbols_have_a_market_state() {
        // 2026-12-12（週六）：台股與美股都休市
        let saturday = 1_797_040_800_000_u64;
        let state = |symbol: &str, currency: &str| {
            let w = widget_with(&format!(
                "symbols = {symbol}\nstocks_live_state = 1|1|480;{symbol}|x|{currency}|1|1|1|"
            ));
            assert!(w.entries[0].quote.is_some(), "{symbol}");
            StocksWidget::market_state(&w.entries[0], saturday)
        };
        for (symbol, currency) in [
            ("2330", "TWD"),
            ("6488.TWO", "TWD"),
            ("^TWII", "TWD"),
            ("AAPL", "USD"),
            ("BRK-B", "USD"),
            ("BRK.B", "USD"),
            ("^GSPC", "USD"),
        ] {
            assert_eq!(state(symbol, currency), Some("已收盤"), "{symbol}");
        }
        for (symbol, currency) in [
            ("BTC-USD", "USD"),
            ("EURUSD=X", "USD"),
            ("GC=F", "USD"),
            ("CSPX.L", "USD"),
            ("7203.T", "JPY"),
            ("0700.HK", "HKD"),
            ("^N225", "JPY"),
            ("DX-Y.NYB", "USD"),
            ("SHOP", "CAD"),
        ] {
            assert_eq!(state(symbol, currency), None, "{symbol}");
        }
    }

    #[test]
    fn renders_all_sizes_and_styles_with_real_numbers_only() {
        for style in ["watchlist", "focus"] {
            let w = widget_with(&format!(
                "symbols = 2330,AAPL,NOPE\ndisplay_style = {style}\nstocks_live_state = {LIVE}"
            ));
            for size in SIZES {
                let nodes = render(&w, size);
                let all = texts(&nodes);
                assert!(all.iter().any(|t| t == "2330"), "{style} {size:?}");
                let price = tsmc_price(size);
                assert!(all.iter().any(|t| t == price), "{style} {size:?} {all:?}");
                assert!(all.iter().any(|t| t.contains("0.24%")), "{style} {size:?}");
                if size.is_slim() || size == WidgetSize::Small2x2 {
                    // 只有焦點檔：不列其他檔，也不放更新時間；2×1 沒有走勢線的位置
                    assert!(!all.iter().any(|t| t == "AAPL" || t.starts_with("更新於")));
                    let expected = usize::from(size != WidgetSize::Short2x1);
                    assert_eq!(sparks(&nodes), expected, "{style} {size:?}");
                } else {
                    assert!(all.iter().any(|t| t == "更新於 19:12"), "{style} {size:?}");
                }
                if size == WidgetSize::Medium4x2 {
                    // 4×2 兩種樣式的焦點檔都有一條走勢線（清單樣式畫在焦點欄、焦點樣式畫在右欄）
                    assert_eq!(sparks(&nodes), 1, "{style}");
                }
            }
        }
    }

    /// 2×2 以上每張卡片都有一顆更新按鈕；1×2 與 2×1 只能從選單更新，結果寫在名稱的位置。
    #[test]
    fn every_card_from_2x2_can_refresh() {
        let quotes = format!("stocks_live_state = {LIVE}");
        for symbols in ["2330", "2330,AAPL", "2330,AAPL,NVDA,0050,^TWII"] {
            for style in ["watchlist", "focus"] {
                for live in [quotes.as_str(), "stocks_live_state = none"] {
                    let config = format!("symbols = {symbols}\ndisplay_style = {style}\n{live}");
                    let mut w = widget_with(&config);
                    let check = |w: &StocksWidget, icon: &str| {
                        for size in SIZES {
                            let nodes = render(w, size);
                            let expected = [("refresh", icon)];
                            let expected: &[_] = if size.is_slim() { &[] } else { &expected };
                            assert_eq!(buttons(&nodes), expected, "{config} {size:?}");
                        }
                    };
                    check(&w, "refresh:quiet");
                    assert!(w.on_action("refresh"));
                    check(&w, "refresh:busy");
                    for size in SIZES {
                        let said = texts(&render(&w, size)).concat().contains("更新中…");
                        // 2×2 有報價時由轉動的按鈕表示
                        let quiet =
                            size == WidgetSize::Small2x2 && live != "stocks_live_state = none";
                        assert_eq!(said, !quiet, "{config} {size:?}");
                    }
                    let done = refresh::Outcome::Done.to_wire(1);
                    w.on_config_changed(&format!("refresh_result = {done}"))
                        .expect("config");
                    check(&w, "refresh:done");
                    assert!(!w.syncing);
                    // 馬上再按：說明剛更新過，不再送出要求
                    assert!(w.on_action("refresh"));
                    assert!(!w.syncing);
                    for size in SIZES {
                        let all = texts(&render(&w, size)).concat();
                        assert!(all.contains("剛更新過"), "{config} {size:?} {all}");
                    }
                }
            }
        }
        // 太快、忙碌與失敗：不會一直停在更新中；忙碌時原本那次更新還在等
        for (outcome, syncing, failed) in [
            (refresh::Outcome::TooSoon, false, false),
            (refresh::Outcome::Busy, true, false),
            (refresh::Outcome::Failed, false, true),
        ] {
            let mut w = widget_with(&format!("symbols = 2330\n{quotes}"));
            // 背景同步的結果不影響按鈕
            w.on_config_changed("refresh_result = 1-9|failed")
                .expect("config");
            assert!(!w.last_failed);
            w.on_action("refresh");
            w.on_config_changed(&format!("refresh_result = {}", outcome.to_wire(1)))
                .expect("config");
            assert_eq!((w.syncing, w.last_failed), (syncing, failed), "{outcome:?}");
            assert!(w.refresh.note().is_some());
        }
        // 沒有代號：沒有東西可更新，也不會轉個不停
        let mut empty = widget_with("symbols = ");
        assert!(empty.on_action("refresh"));
        assert!(!empty.refresh.is_updating() && !empty.syncing);
        assert_eq!(buttons(&render(&empty, WidgetSize::Large4x4)), []);
    }

    /// 清單列不完時寫明還有幾檔；1×2 與 2×1 固定第一檔；只有一檔時各尺寸都用焦點樣式。
    #[test]
    fn lists_say_how_many_symbols_are_left_out() {
        let eight = "symbols = A,B,C,D,E,F,G,H";
        let w = widget_with(&format!("{eight}\nstocks_live_state = {LIVE}"));
        for (size, note) in [
            (WidgetSize::Tall2x4, Some("另有 1 檔")),
            (WidgetSize::Large4x4, None),
            (WidgetSize::XLarge6x4, None),
            (WidgetSize::Short2x1, None),
            (WidgetSize::Narrow1x2, None),
        ] {
            let all = texts(&render(&w, size));
            let said = all
                .iter()
                .find(|t| t.starts_with("另有"))
                .map(String::as_str);
            assert_eq!(said, note, "{size:?}");
            // 大卡片列得出全部股票
            if matches!(size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4) {
                for symbol in ["A", "D", "H"] {
                    assert!(all.iter().any(|t| t == symbol), "{size:?} {symbol}");
                }
            }
        }
        for size in SIZES {
            let card = |style| {
                let w = widget_with(&format!(
                    "symbols = 2330\ndisplay_style = {style}\nstocks_live_state = {LIVE}"
                ));
                texts(&render(&w, size))
            };
            assert_eq!(card("watchlist"), card("focus"), "{size:?}");
        }
    }

    #[test]
    fn narrow_prices_and_changes_fit_their_column() {
        for (value, expected) in [
            (0.0042, "0.0042"),
            (91.1, "91.10"),
            (352.27, "352.27"),
            (2_110.0, "2,110"),
            (1_234.5, "1,234.5"),
            (38_880.12, "38,880"),
            (987_654.32, "98.77萬"),
            (1_234_567.89, "123.5萬"),
            (123_456_789.0, "1.23億"),
        ] {
            let (text, size) = compact::fit_price(value, 17.0, 14.0, 52.0);
            assert_eq!(text, expected);
            assert!(
                size >= 14.0 && compact::text_width(&text, size) <= 52.0,
                "{text}"
            );
        }
        assert_eq!(
            compact::fit_price(2_110.0, 22.0, 15.0, 80.0).0,
            "2,110.00",
            "放得下就照原樣"
        );
        // 1×2 的漲跌幅維持一行
        let live = |price: f64| {
            let w = widget_with(&format!(
                "symbols = X\nstocks_live_state = 1|1796901174|480;X|X|USD|{price}|100|1796850001|"
            ));
            texts(&render(&w, WidgetSize::Narrow1x2))
        };
        for (price, expected) in [
            (109.99, "\u{25B2} 9.99%"),
            (112.36, "\u{25B2} 12.4%"),
            (55.0, "\u{25BC} 45.0%"),
            (1_450.0, "\u{25B2} 1,350%"),
        ] {
            let all = live(price);
            assert!(all.iter().any(|t| t == expected), "{all:?}");
        }
    }

    /// 平時不必每秒醒來；等待更新的結果與說明收起時才早一點。
    #[test]
    fn wakes_only_when_something_is_due() {
        let mut w = widget_with(&format!("symbols = 2330\nstocks_live_state = {LIVE}"));
        w.on_wakeup(NOW_MS);
        w.syncing = false;
        assert_eq!(w.next_wakeup(NOW_MS), NOW_MS + IDLE_WAKEUP_MS);
        let due = NOW_MS + CLOSED_INTERVAL_MS;
        assert_eq!(w.next_wakeup(due - 3_000), due);
    }

    #[test]
    fn colors_follow_scheme() {
        let mut w = widget_with(&format!("symbols = 2330,AAPL\nstocks_live_state = {LIVE}"));
        let down = "\u{25BC} 0.50%";
        // 台股慣例：下跌為綠
        assert_eq!(
            color_of(&render(&w, WidgetSize::Medium4x2), down),
            Some(SemanticColor::Success)
        );
        assert!(w.on_action("toggle_scheme"));
        assert_eq!(
            color_of(&render(&w, WidgetSize::Medium4x2), down),
            Some(SemanticColor::Danger)
        );
        assert_eq!(format_pct(0.004), "0.00%");
        // 顏色不是唯一線索：上漲 ▲、下跌 ▼、平盤不加
        assert_eq!(format_pct(1.236), "\u{25B2} 1.24%");
        assert_eq!(format_pct(-0.5), "\u{25BC} 0.50%");
        assert_eq!(format_delta(-5.0, 2110.0), "\u{25BC} 5.00");
        assert_eq!(format_delta(246.83, 38_880.12), "\u{25B2} 246.83");
        assert_eq!(format_delta(1_234.5, 38_880.12), "\u{25B2} 1,234.50");
        // 小數位數與現價一致：91.10 旁邊是 0.65；低於 1 的現價才用 4 位
        assert_eq!(format_delta(0.65, 91.1), "\u{25B2} 0.65");
        assert_eq!(format_delta(-0.0514, 0.6512), "\u{25BC} 0.0514");
        assert_eq!(format_delta(0.0, 91.1), "0.00");
        // 不為零的微小漲跌不會變成「0.00」
        assert_eq!(format_delta(0.004, 1.2), "\u{25B2} 0.0040");
        assert_eq!(format_price(38_880.12), "38,880.12");
        assert_eq!(format_price(1_234_567.891), "1,234,567.89");
        assert_eq!(format_price(0.1234), "0.1234");
        assert_eq!(clip_name("Apple Inc.", 12), "Apple Inc.");
        // 放不下時只留完整的詞；沒有詞可留的長中文名稱交給版面引擎省略
        assert_eq!(clip_name("NVIDIA Corporation", 14), "NVIDIA");
        assert_eq!(clip_name("NVIDIA Corporation", 18), "NVIDIA Corporation");
        assert_eq!(clip_name("發行量加權股價指數", 12), "發行量加權股價指數");
        assert_eq!(clip_name("TAIWAN SEMICONDUCTOR MANUFACTUR", 12), "TAIWAN");
        assert_eq!(
            clip_name("Berkshire Hathaway Inc.", 20),
            "Berkshire Hathaway"
        );
        assert_eq!(clip_name("Alphabet Inc. - Class A", 16), "Alphabet Inc.");
    }

    /// 走勢線的顏色跟著旁邊的數字：寫著一個月漲跌的地方用一個月的方向，其餘用當日漲跌。
    #[test]
    fn sparkline_color_matches_the_figure_beside_it() {
        // AAPL：一個月 348.51 → 352.27（漲 1.08%）、當日跌 0.50%
        let mut w = widget_with(&format!("symbols = AAPL\nstocks_live_state = {LIVE}"));
        for (day, month) in [
            (SemanticColor::Success, SemanticColor::Danger),
            (SemanticColor::Danger, SemanticColor::Success),
        ] {
            for size in SIZES {
                let nodes = render(&w, size);
                let line = nodes.iter().find_map(|n| match &n.kind {
                    FlatNodeKind::Sparkline { color, .. } => Some(*color),
                    _ => None,
                });
                let said = color_of(&nodes, "\u{25B2} 1.08%");
                assert!(said.is_none_or(|c| c == month), "{size:?}");
                let expected = if said.is_some() { month } else { day };
                if size != WidgetSize::Short2x1 {
                    assert_eq!(line, Some(expected), "{size:?}");
                }
                let change = nodes.iter().find_map(|n| match &n.kind {
                    FlatNodeKind::Text { content, color, .. } if content.contains("0.50%") => {
                        Some(*color)
                    }
                    _ => None,
                });
                assert_eq!(change, Some(day), "{size:?}");
            }
            assert!(w.on_action("toggle_scheme"));
        }
    }

    /// 最近一次更新沒有取得的那一檔：價格、漲跌與走勢線改為次要色，次行寫它自己的報價時間；
    /// 其他檔不受影響，下次取得後恢復。
    #[test]
    fn a_symbol_missing_from_the_latest_fetch_is_dimmed_with_its_own_time() {
        let mut w = widget_with(&format!("symbols = 2330,AAPL\nstocks_live_state = {LIVE}"));
        let partial = LIVE.replace("1796901174|480", "1796904774|480").replacen(
            "AAPL|Apple Inc.|USD|352.27|354.05|",
            "AAPL|||||",
            1,
        );
        assert!(
            w.on_config_changed(&format!("stocks_live_state = {partial}"))
                .is_ok()
        );
        assert!(!w.last_failed);
        for size in [
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let nodes = render(&w, size);
            assert_eq!(
                color_of(&nodes, "352.27"),
                Some(SemanticColor::Secondary),
                "{size:?}"
            );
            assert_eq!(
                color_of(&nodes, "\u{25BC} 0.50%"),
                Some(SemanticColor::Secondary),
                "{size:?}"
            );
            assert_eq!(
                color_of(&nodes, "2,110.00"),
                Some(SemanticColor::Primary),
                "{size:?}"
            );
            let all = texts(&nodes);
            assert!(all.contains(&"19:12 報價".to_string()), "{size:?}: {all:?}");
            assert!(all.contains(&"更新於 20:12".to_string()), "{size:?}");
        }
        assert!(
            w.on_config_changed(&format!(
                "stocks_live_state = {}",
                LIVE.replace("1796901174|480", "1796908374|480")
            ))
            .is_ok()
        );
        assert_eq!(
            color_of(&render(&w, WidgetSize::Large4x4), "352.27"),
            Some(SemanticColor::Primary)
        );
    }

    #[test]
    fn sparklines_are_labelled_with_their_period() {
        let period = |w: &StocksWidget, size: WidgetSize| {
            render(w, size).iter().any(|n| {
                matches!(
                    &n.kind,
                    FlatNodeKind::Text { content, size, color: SemanticColor::Secondary, .. }
                        if content == PERIOD_LABEL && (*size - FONT_SECONDARY_MIN_DIP).abs() < 0.01
                )
            })
        };
        for style in ["watchlist", "focus"] {
            let w = widget_with(&format!(
                "symbols = 2330,AAPL\ndisplay_style = {style}\nstocks_live_state = {LIVE}"
            ));
            for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
                assert!(period(&w, size), "{style} {size:?}");
            }
            assert_eq!(period(&w, WidgetSize::Tall2x4), style == "focus");
            // 2×2 與 4×2 版面窄，不標期間
            for size in [
                WidgetSize::Narrow1x2,
                WidgetSize::Short2x1,
                WidgetSize::Small2x2,
                WidgetSize::Medium4x2,
            ] {
                assert!(!period(&w, size), "{style} {size:?}");
            }
        }
        // 沒有走勢資料時不標期間
        let bare = widget_with(
            "symbols = 2330\nstocks_live_state = 1|1796901174|480;2330|台積電|TWD|2110|2115|1796884200|",
        );
        for size in SIZES {
            assert!(!period(&bare, size), "{size:?}");
        }
    }

    /// 走勢期間在每張大卡片的清單上只說明一次，也沒有空白的佔位文字；六檔以上改為一行一檔。
    #[test]
    fn large_lists_name_the_period_once_and_drop_charts_when_long() {
        for (symbols, charts) in [("2330,AAPL,A,B,C", true), ("2330,AAPL,A,B,C,D,E,F", false)] {
            let w = widget_with(&format!("symbols = {symbols}\nstocks_live_state = {LIVE}"));
            let nodes = render(&w, WidgetSize::Large4x4);
            let all = texts(&nodes);
            let said = all.iter().filter(|t| *t == PERIOD_LABEL).count();
            assert_eq!((sparks(&nodes) > 0, said), (charts, usize::from(charts)));
            assert!(all.iter().any(|t| t == "更新於 19:12"));
        }
    }

    /// 4×2 清單樣式：漲跌列只放漲跌，走勢線緊接在漲跌之下（不再夾一行「1 個月走勢」）。
    #[test]
    fn medium_watchlist_puts_sparkline_right_below_change() {
        let w = widget_with(&format!("symbols = 2330,AAPL\nstocks_live_state = {LIVE}"));
        let nodes = render(&w, WidgetSize::Medium4x2);
        // 節點順序即版面順序：走勢線是漲跌的下一個同欄節點
        let change = nodes.iter().position(|n| {
            matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "\u{25BC} 5.00 (0.24%)")
        });
        assert!(change.is_some());
        let next = change.and_then(|i| {
            nodes[i + 1..]
                .iter()
                .find(|n| !matches!(n.kind, FlatNodeKind::Button { .. }))
        });
        // 價格與漲跌包成一塊可以點的區域，走勢線接在這一塊後面
        let block = change.and_then(|i| nodes[i].parent);
        let outside = block.and_then(|i| nodes[usize::try_from(i).ok()?].parent);
        assert!(outside.is_some());
        assert!(next.is_some_and(
            |n| matches!(n.kind, FlatNodeKind::Sparkline { .. }) && n.parent == outside
        ));
        assert!(!texts(&nodes).iter().any(|t| t == PERIOD_LABEL));
    }

    /// 更新失敗後重新載入：宿主帶回的報價照常顯示，並寫明是什麼時候更新的。
    #[test]
    fn a_reload_after_a_failure_still_shows_the_last_quotes() {
        let kept =
            "1|1796904774|480;2330|台積電|TWD|2110|2115|1796901000|2100,2110|1796901174;AAPL||||||";
        let w = widget_with(&format!("symbols = 2330,AAPL\nstocks_live_state = {kept}"));
        assert!(w.last_failed && w.entries[0].missing);
        assert_eq!(w.last_ok_s, Some(1_796_901_174));
        assert_eq!(w.status_text(NOW_MS), "無法取得報價 · 更新於 19:12");
        for size in SIZES {
            let all = texts(&render(&w, size));
            let price = tsmc_price(size);
            assert!(all.iter().any(|t| t == price), "{size:?} {all:?}");
        }
        // 時鐘往回調，或時間讀不出來：仍標明不是這一次的報價
        for (kept_at, text) in [
            ("1796901174", "無法取得報價 · 更新於 19:12"),
            ("x", "無法取得報價"),
        ] {
            let w = widget_with(&format!(
                "symbols = 2330\nstocks_live_state = 1|1796880000|480;2330|台積電|TWD|2110|2115|1796879000||{kept_at}"
            ));
            assert!(w.last_failed && w.entries[0].quote.is_some());
            assert_eq!(w.status_text(NOW_MS), text);
        }
        // 之後有一檔更新成功：另一檔仍記得自己的時間，整體不再是失敗
        let mut w = w;
        w.on_config_changed(
            "stocks_live_state = 1|1796908374|480;2330|台積電|TWD|2110|2115|1796901000||1796901174;AAPL|Apple|USD|350|349|1796908000|",
        )
        .expect("config");
        assert!(!w.last_failed);
        assert_eq!(w.last_ok_s, Some(1_796_908_374));
        assert_eq!(w.entries[0].ok_s, Some(1_796_901_174));
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn keeps_previous_quote_and_flags_failure() {
        let mut w = widget_with(&format!("symbols = 2330,AAPL\nstocks_live_state = {LIVE}"));
        // 下一次同步全數失敗：保留上一筆數字並說明無法取得
        w.on_config_changed(
            "symbols = 2330,AAPL\nstocks_live_state = 1|1796904774|480;2330||||||;AAPL||||||",
        )
        .expect("config");
        assert!(w.last_failed);
        assert_eq!(w.last_ok_s, Some(1_796_901_174));
        let all = texts(&render(&w, WidgetSize::Medium4x2));
        assert!(all.iter().any(|t| t == "2,110.00"));
        assert!(all.iter().any(|t| t == "無法取得報價 · 19:12"));
        assert_eq!(w.status_text(NOW_MS), "無法取得報價 · 更新於 19:12");
        // 隔天：4×2 只寫日期，沒有任何一檔被說成查無報價
        assert_eq!(
            w.format_local_short(1_796_901_174, NOW_MS + 86_400_000),
            "12/10"
        );
        for size in SIZES {
            let all = texts(&render(&w, size));
            assert!(!all.iter().any(|t| t == "查無報價"), "{size:?} {all:?}");
        }

        // 其他實例的回應（不含本小工具任何代號）與格式不符的資料一律忽略
        w.on_config_changed(
            "stocks_live_state = 1|1796908374|480;MSFT|Microsoft|USD|500|490|1796850001|",
        )
        .expect("config");
        w.on_config_changed("stocks_live_state = 9|garbage")
            .expect("config");
        assert_eq!(w.last_ok_s, Some(1_796_901_174));
        assert!(w.last_failed);

        // 從未取得資料時不顯示任何數字
        let mut fresh = widget_with("symbols = 2330,AAPL");
        let all = texts(&render(&fresh, WidgetSize::Large4x4));
        assert!(all.iter().any(|t| t == "更新中…"));
        assert!(!all.iter().any(|t| t.contains('%')));
        fresh
            .on_config_changed("stocks_live_state = 1|1796904774|480;2330||||||;AAPL||||||")
            .expect("config");
        let all = texts(&render(&fresh, WidgetSize::Large4x4));
        assert!(all.iter().any(|t| t == "無法取得報價"));
        // 整體失敗：每一檔的價格是「—」，不說代號有錯
        assert!(!all.iter().any(|t| t == "查無報價"));
        assert_eq!(all.iter().filter(|t| *t == PLACEHOLDER).count(), 2);

        // 只有來源說沒有的那一檔寫「查無報價」；其他檔照樣是「—」與整體的狀態
        fresh
            .on_config_changed("stocks_live_state = 1|1796904774|480;2330||||||;AAPL|?|||||")
            .expect("config");
        assert!(fresh.last_failed);
        let all = texts(&render(&fresh, WidgetSize::Large4x4));
        assert_eq!(all.iter().filter(|t| *t == "查無報價").count(), 1);
        assert!(all.iter().any(|t| t == "無法取得報價"));
        // 全部都沒有：不是更新失敗，也不必更快重試；每個尺寸只說一次
        fresh
            .on_config_changed("stocks_live_state = 1|1796904774|480;2330|?|||||;AAPL|?|||||")
            .expect("config");
        assert!(!fresh.last_failed);
        for size in SIZES {
            let all = texts(&render(&fresh, size));
            assert_eq!(
                all.iter().filter(|t| *t == "查無報價").count(),
                1,
                "{size:?} {all:?}"
            );
            assert!(!all.iter().any(|t| t == "無法取得報價"), "{size:?}");
        }
        // 之後查得到就恢復
        fresh
            .on_config_changed(&format!("stocks_live_state = {LIVE}"))
            .expect("config");
        assert!(fresh.entries.iter().all(|e| !e.unknown && !e.missing));

        // 宿主表示沒有資料：不等到逾時，也不說更新失敗；每個尺寸只說一次、沒有任何數字；
        // 清單中每一檔的價格都是「—」
        for style in ["watchlist", "focus"] {
            let mut w = widget_with(&format!(
                "symbols = AAPL,NVDA\ndisplay_style = {style}\nstocks_live_state = {LIVE}"
            ));
            w.on_config_changed("stocks_live_state = none")
                .expect("config");
            assert!(!w.syncing && !w.last_failed);
            for size in SIZES {
                let nodes = render(&w, size);
                let all = texts(&nodes);
                let said = all.iter().filter(|t| *t == "無資料").count();
                assert_eq!(said, 1, "{style} {size:?} {all:?}");
                assert!(all.iter().any(|t| t == "AAPL"), "{style} {size:?}");
                if style == "watchlist" && !size.is_slim() && size != WidgetSize::Small2x2 {
                    assert!(all.iter().any(|t| t == PLACEHOLDER), "{size:?} {all:?}");
                }
                assert!(
                    !all.iter().any(|t| t.contains(|c: char| c.is_ascii_digit())),
                    "{style} {size:?} {all:?}"
                );
                assert!(
                    size == WidgetSize::Short2x1
                        || nodes.iter().any(|n| matches!(
                            &n.kind,
                            FlatNodeKind::Sparkline { primary, .. } if primary.is_empty()
                        )),
                    "{style} {size:?}"
                );
            }
        }

        let empty = widget_with("symbols = ");
        for size in SIZES {
            let all = texts(&render(&empty, size));
            assert!(all.concat().contains(if size == WidgetSize::Narrow1x2 {
                "請在設定輸入代號"
            } else {
                "請在設定中輸入代號"
            }));
        }
    }

    #[test]
    fn sync_schedule_is_conservative() {
        // 2026-12-10（週四）10:00 UTC+8：台股開盤中
        let tw_open = 1_796_868_000_000_u64;
        // 同日 19:15 UTC+8：台股已收盤、美股未開盤
        let all_closed = NOW_MS;
        // 2026-12-10 15:00 UTC：美股開盤中
        let us_open = 1_796_914_800_000_u64;
        // 2026-12-12（週六）10:00 UTC+8
        let weekend = tw_open + 2 * 86_400_000;

        let mut w = widget_with("symbols = 2330,AAPL");
        assert_eq!(w.sync_interval_ms(tw_open), OPEN_INTERVAL_MS);
        assert_eq!(w.sync_interval_ms(us_open), OPEN_INTERVAL_MS);
        assert_eq!(w.sync_interval_ms(all_closed), CLOSED_INTERVAL_MS);
        assert_eq!(w.sync_interval_ms(weekend), CLOSED_INTERVAL_MS);
        let tw_only = widget_with("symbols = 2330,0050,^TWII,6488.TWO");
        assert_eq!(tw_only.sync_interval_ms(us_open), CLOSED_INTERVAL_MS);
        assert_eq!(tw_only.sync_interval_ms(tw_open), OPEN_INTERVAL_MS);

        // 初始化已送出一次同步：第一個喚醒只記錄時間，不重複要求
        assert!(w.syncing && w.stamp_pending);
        assert!(!w.on_wakeup(tw_open));
        assert_eq!(w.last_request_ms, tw_open);
        // 宿主 45 秒未回應：標記失敗並要求重繪
        assert!(w.on_wakeup(tw_open + 46_000));
        assert!(w.last_failed && !w.syncing);
        assert_eq!(w.status_text(tw_open + 46_000), "無法取得報價");
        // 滿 60 秒才再次同步
        w.on_wakeup(tw_open + 59_000);
        assert_eq!(w.last_request_ms, tw_open);
        w.on_wakeup(tw_open + 60_000);
        assert_eq!(w.last_request_ms, tw_open + 60_000);
        // 失敗後的收盤時段最多 5 分鐘重試
        assert_eq!(w.sync_interval_ms(all_closed), RETRY_INTERVAL_MS);

        // 代號清單變更會立即同步；只有報價回寫時不會
        let before = w.last_request_ms;
        w.on_wakeup(before + 1_000);
        w.on_config_changed("symbols = 2330,AAPL,NVDA")
            .expect("config");
        assert_eq!(w.last_request_ms, before + 1_000);
        w.on_wakeup(before + 2_000);
        w.on_config_changed(&format!(
            "symbols = 2330,AAPL,NVDA\nstocks_live_state = {LIVE}"
        ))
        .expect("config");
        assert_eq!(w.last_request_ms, before + 1_000);
        assert_eq!(w.entries.len(), 3);
    }

    /// 走勢線旁的每一欄都是固定寬度或純比例：寬度與報價、名稱的長短無關。
    #[test]
    fn columns_beside_charts_never_depend_on_content() {
        for style in ["watchlist", "focus"] {
            let w = widget_with(&format!(
                "symbols = 2330,AAPL\ndisplay_style = {style}\nstocks_live_state = {LIVE}"
            ));
            for size in SIZES {
                let nodes = render(&w, size);
                let parent = |id: Option<u32>| nodes.iter().find(|n| Some(n.id) == id);
                for chart in nodes
                    .iter()
                    .filter(|n| matches!(n.kind, FlatNodeKind::Sparkline { .. }))
                {
                    // 由走勢線往上走到根節點，經過的每個橫列都檢查全部欄位
                    let mut node = chart;
                    while let Some(up) = parent(node.parent) {
                        if matches!(up.kind, FlatNodeKind::HStack) {
                            for column in nodes.iter().filter(|c| c.parent == Some(up.id)) {
                                assert!(
                                    matches!(column.kind, FlatNodeKind::Divider { .. })
                                        || column.style.width_dip.is_some()
                                        || column.style.flex_basis_zero,
                                    "{style} {size:?}: {:?}",
                                    column.kind
                                );
                            }
                        }
                        node = up;
                    }
                }
            }
        }
    }

    /// 4×2 清單樣式固定列三檔，更新時間（或過期說明）在焦點檔下方，兩者不互相取代。
    #[test]
    fn medium_watchlist_keeps_three_rows_and_the_update_time() {
        let w = widget_with(&format!(
            "symbols = 2330,AAPL,NVDA,0050\nstocks_live_state = {LIVE}"
        ));
        let at = |now_ms: u64| {
            let mut ctx = FrameContext::for_size(WidgetSize::Medium4x2, ThemeMode::Dark, 1.0);
            ctx.timestamp_ms = now_ms;
            texts(&w.on_render_flat(&ctx))
        };
        for (now_ms, status) in [
            (NOW_MS, "更新於 19:12"),
            (NOW_MS + 8 * 86_400_000, "已 8 天未更新"),
        ] {
            let all = at(now_ms);
            assert!(all.iter().any(|t| t == "0050"), "{all:?}");
            assert!(all.iter().any(|t| t == status), "{all:?}");
        }
    }

    /// 既有使用者的設定鍵、選項值與預設值不變。
    #[test]
    fn manifest_keeps_every_saved_key_and_value() {
        let manifest = include_str!("../manifest.toml").replace("\r\n", "\n");
        let blocks: Vec<&str> = manifest
            .split("[[actions]]")
            .next()
            .unwrap_or("")
            .split("[[config]]\n")
            .skip(1)
            .collect();
        let expected: [(&str, &str, &str, &[&str]); 3] = [
            ("symbols", "text", DEFAULT_SYMBOLS, &[]),
            ("color_scheme", "choice", "tw", &["tw", "us"]),
            (
                "display_style",
                "choice",
                "watchlist",
                &["watchlist", "focus"],
            ),
        ];
        assert_eq!(blocks.len(), expected.len());
        for (key, kind, default, options) in expected {
            let block = blocks
                .iter()
                .find(|b| b.contains(&format!("key = \"{key}\"\n")))
                .copied()
                .unwrap_or("");
            assert!(block.contains(&format!("type = \"{kind}\"\n")), "{key}");
            assert!(
                block.contains(&format!("default = \"{default}\"\n")),
                "{key}"
            );
            let values: Vec<&str> = block
                .lines()
                .filter_map(|l| l.strip_prefix("value = \"")?.strip_suffix('"'))
                .collect();
            assert_eq!(values, options, "{key}");
        }
    }
}
