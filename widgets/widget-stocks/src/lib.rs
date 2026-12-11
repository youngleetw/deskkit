//! 官方內建小工具：股市資訊（台股 + 美股，Apple 股市小工具語言）。
//!
//! 小工具本身維持零網路直連沙盒，透過宿主動作 `deskkit-action://stocks/sync?<代號,...>`
//! 請宿主在背景執行緒向公開端點取得報價，結果經 `stocks_live_state` 設定鍵回傳。
//! 卡面只顯示實際取得的數字：尚未取得或失敗時顯示「—」，並保留上一筆資料與更新時間。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{FrameContext, SemanticColor, UiNode, Widget, WidgetSize, host_open_uri};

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
const MANUAL_GAP_MS: u64 = 20_000;
/// 送出同步要求後等待回應的上限，逾時視為失敗。
const RESPONSE_TIMEOUT_MS: u64 = 45_000;
const PLACEHOLDER: &str = "—";
/// 觀察清單單列高度（引擎走勢線的最小高度）。
const TABLE_ROW_DIP: f32 = 36.0;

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
}

impl Quote {
    /// 漲跌金額與漲跌幅（%）；缺昨收時為 `None`。
    fn change(&self) -> Option<(f64, f64)> {
        let prev = self.prev_close.filter(|p| *p > 0.0)?;
        Some((self.price - prev, (self.price - prev) / prev * 100.0))
    }

    fn trend(&self) -> Option<Trend> {
        let (_, pct) = self.change()?;
        let rounded = (pct * 100.0).round();
        Some(if rounded > 0.0 {
            Trend::Up
        } else if rounded < 0.0 {
            Trend::Down
        } else {
            Trend::Flat
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    symbol: String,
    quote: Option<Quote>,
    /// 最近一次回應中此代號沒有報價（查無代號或來源失敗）
    missing: bool,
}

/// 股市資訊小工具（支援 2×2 / 4×2 / 4×4 / 6×4、觀察清單與單一焦點風格）。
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
        }
    }
}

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
    })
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

fn format_delta(delta: f64) -> String {
    let body = format_price(delta);
    let is_zero = body.chars().all(|c| matches!(c, '0' | '.' | ','));
    signed(delta, &body, is_zero)
}

/// 依顯示寬度（全形字計 2、半形計 1）決定名稱次行要顯示什麼，絕不產生省略號。
///
/// 放得下就原樣顯示；放不下時只保留開頭幾個完整的詞（`NVIDIA Corporation` → `NVIDIA`）；
/// 連第一個詞都放不下（例如沒有空白的長中文名稱）就回傳空字串，該列只留代號。
fn clip_name(name: &str, max_units: usize) -> String {
    let units =
        |text: &str| -> usize { text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum() };
    let name = name.trim();
    if units(name) <= max_units {
        return name.to_string();
    }
    let mut kept = "";
    for (idx, _) in name.match_indices(' ') {
        let head = name[..idx].trim_end();
        if units(head) > max_units {
            break;
        }
        kept = head;
    }
    kept.trim_end_matches([',', '-', '&'])
        .trim_end()
        .to_string()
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
            UiNode::caption(label, 12.0, false),
            UiNode::Spacer,
            text_node(value, 12.0, 500, SemanticColor::Primary, true),
        ],
    }
}

/// 觀察清單的列距：讓各列（每列至少 36 DIP 高）盡量均分可用高度，並限制在 8–40 DIP。
fn table_gap(rows: usize, available: f32) -> f32 {
    let rows = f32::from(u8::try_from(rows).unwrap_or(u8::MAX));
    if rows < 2.0 {
        return 8.0;
    }
    ((available - rows * TABLE_ROW_DIP) / (rows - 1.0))
        .floor()
        .clamp(8.0, 40.0)
}

fn refresh_button() -> UiNode {
    UiNode::Button {
        action_id: "refresh".to_string(),
        label: String::new(),
        icon: Some("refresh".to_string()),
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
        if let Some(wire) = live {
            self.parse_live_state(wire);
        }
        symbols_changed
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

        let (mut matched, mut succeeded) = (0_usize, 0_usize);
        for record in records {
            let fields: Vec<&str> = record.split('|').collect();
            let symbol = fields.first().map_or("", |f| f.trim());
            let Some(entry) = self.entries.iter_mut().find(|e| e.symbol == symbol) else {
                continue;
            };
            matched += 1;
            if let Some(quote) = parse_quote(&fields) {
                entry.quote = Some(quote);
                entry.missing = false;
                succeeded += 1;
            } else {
                // 保留上一筆報價，只標記這次沒有取得
                entry.missing = true;
            }
        }
        if matched == 0 {
            return;
        }
        if let Some(tz) = tz_offset.filter(|tz| (-720..=840).contains(tz)) {
            self.tz_offset_min = tz;
        }
        self.syncing = false;
        self.last_failed = succeeded == 0;
        if succeeded > 0 {
            self.last_ok_s = Some(fetched_s);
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
        let has_tw = self.entries.iter().any(|e| is_tw_symbol(&e.symbol));
        let has_other = self.entries.iter().any(|e| !is_tw_symbol(&e.symbol));
        // 台股 09:00–13:35（UTC+8）；美股以 UTC 13:30–21:05 涵蓋夏令與冬令時間
        let open = (has_tw && in_session(now_ms, 8 * 3600, 9 * 60, 13 * 60 + 35))
            || (has_other && in_session(now_ms, 0, 13 * 60 + 30, 21 * 60 + 5));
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

    /// 卡面狀態列文字：更新時間、同步中或失敗狀態（不顯示任何推測數字）。
    fn status_text(&self, now_ms: u64) -> String {
        if self.entries.is_empty() {
            return "請在設定中輸入代號".to_string();
        }
        match self.last_ok_s {
            Some(at) => {
                let updated = format!("更新於 {}", self.format_local_time(at, now_ms));
                if self.last_failed {
                    format!("離線 · {updated}")
                } else {
                    updated
                }
            }
            None if self.last_failed => "無法取得報價".to_string(),
            None => "同步中…".to_string(),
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

    fn entry_color(&self, entry: &Entry) -> SemanticColor {
        self.trend_color(entry.quote.as_ref().and_then(Quote::trend))
    }

    fn symbol_node(entry: &Entry, size: f32) -> UiNode {
        text_node(
            entry.symbol.clone(),
            size,
            600,
            SemanticColor::Primary,
            false,
        )
    }

    /// 名稱小字；沒有報價時顯示狀態而非任何替代數字。
    fn name_node(&self, entry: &Entry, size: f32, max_units: usize) -> UiNode {
        let name = match &entry.quote {
            Some(quote) => clip_name(&quote.name, max_units),
            None if entry.missing => "查無報價".to_string(),
            None if self.last_failed => "無資料".to_string(),
            None => String::new(),
        };
        UiNode::caption(name, size, false)
    }

    fn price_node(entry: &Entry, size: f32, weight: u16) -> UiNode {
        let text = entry
            .quote
            .as_ref()
            .map_or_else(|| PLACEHOLDER.to_string(), |q| format_price(q.price));
        text_node(text, size, weight, SemanticColor::Primary, true)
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
            .and_then(Quote::change)
            .map_or_else(String::new, |(delta, pct)| {
                format!("{} ({:.2}%)", format_delta(delta), pct.abs())
            });
        text_node(text, size, 600, self.entry_color(entry), true)
    }

    /// 走勢線；沒有歷史資料時回傳空圖（維持欄位對齊但不畫任何線）。
    fn spark_node(&self, entry: &Entry) -> UiNode {
        UiNode::Sparkline {
            points: entry
                .quote
                .as_ref()
                .map_or_else(Vec::new, |q| q.spark.clone()),
            secondary: None,
            auto_scale: false,
            color: self.entry_color(entry),
        }
    }

    fn has_spark(entry: &Entry) -> bool {
        entry.quote.as_ref().is_some_and(|q| q.spark.len() >= 2)
    }

    fn status_node(&self, now_ms: u64) -> UiNode {
        UiNode::caption(self.status_text(now_ms), 11.0, true)
    }

    /// 底部狀態列：更新時間在左、重新整理鈕在右。
    fn footer(&self, now_ms: u64) -> UiNode {
        UiNode::HStack {
            gap: 6.0,
            padding: 0.0,
            children: vec![self.status_node(now_ms), UiNode::Spacer, refresh_button()],
        }
    }

    /// 兩行式清單列：上行代號與價格、下行名稱與漲跌幅。
    fn compact_row(&self, entry: &Entry, max_units: usize) -> UiNode {
        column(
            0.0,
            vec![
                UiNode::HStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: vec![
                        Self::symbol_node(entry, 12.0),
                        UiNode::Spacer,
                        Self::price_node(entry, 12.0, 500),
                    ],
                },
                UiNode::HStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: vec![
                        self.name_node(entry, 11.0, max_units),
                        UiNode::Spacer,
                        self.pct_node(entry, 11.0),
                    ],
                },
            ],
        )
    }

    /// 欄優先的觀察清單：代號名稱欄｜走勢線欄｜價格漲跌欄，各列在三欄之間等高對齊。
    fn watch_table(&self, entries: &[Entry], gap: f32, max_units: usize) -> UiNode {
        let centered = |children: Vec<UiNode>| {
            let mut slot = vec![UiNode::Spacer];
            slot.extend(children);
            slot.push(UiNode::Spacer);
            column(0.0, slot)
        };
        let names = entries
            .iter()
            .map(|e| {
                centered(vec![
                    Self::symbol_node(e, 13.0),
                    self.name_node(e, 11.0, max_units),
                ])
            })
            .collect();
        let prices = entries
            .iter()
            .map(|e| {
                centered(vec![
                    flush_right(Self::price_node(e, 13.0, 500)),
                    flush_right(self.pct_node(e, 11.0)),
                ])
            })
            .collect();
        let mut columns = vec![column(gap, names)];
        if entries.iter().any(Self::has_spark) {
            columns.push(column(
                gap,
                entries.iter().map(|e| self.spark_node(e)).collect(),
            ));
        }
        columns.push(column(gap, prices));
        UiNode::HStack {
            gap: 12.0,
            padding: 0.0,
            children: columns,
        }
    }

    /// 焦點區塊：代號、名稱、大字價格與漲跌。
    fn hero(&self, entry: &Entry, price_size: f32, fit_chars: u8) -> Vec<UiNode> {
        let price = entry
            .quote
            .as_ref()
            .map_or_else(|| PLACEHOLDER.to_string(), |q| format_price(q.price));
        let size = fit_size(&price, price_size, fit_chars);
        vec![
            Self::symbol_node(entry, 13.0),
            self.name_node(entry, 11.0, 18),
            text_node(price, size, 500, SemanticColor::Primary, true),
            self.change_node(entry, 12.0),
        ]
    }

    /// 單一焦點的明細列（僅列出實際取得的欄位）。
    fn detail_rows(&self, entry: &Entry, now_ms: u64) -> Vec<UiNode> {
        let Some(quote) = &entry.quote else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        if let Some(prev) = quote.prev_close {
            rows.push(detail_row("昨收", format_price(prev)));
        }
        if quote.time_s > 0 {
            rows.push(detail_row(
                "報價時間",
                self.format_local_time(quote.time_s, now_ms),
            ));
        }
        if !quote.currency.is_empty() {
            rows.push(detail_row("幣別", quote.currency.clone()));
        }
        rows
    }

    fn empty_card(&self, now_ms: u64) -> UiNode {
        UiNode::VStack {
            gap: 4.0,
            padding: 16.0,
            children: vec![
                text_node("股市", 13.0, 600, SemanticColor::Primary, false),
                UiNode::Spacer,
                self.status_node(now_ms),
            ],
        }
    }

    /// 2×2：只顯示焦點檔（清單第一檔）——代號與名稱、走勢線、價格與漲跌；
    /// 不論樣式都不塞多檔清單，也不放更新時間（尚無報價時才以狀態文字說明原因）。
    fn render_small(&self, first: &Entry, now_ms: u64) -> UiNode {
        let mut children = vec![UiNode::HStack {
            gap: 6.0,
            padding: 0.0,
            children: vec![
                Self::symbol_node(first, 13.0),
                self.name_node(first, 11.0, 10),
                UiNode::Spacer,
            ],
        }];
        if Self::has_spark(first) {
            children.push(self.spark_node(first));
        } else {
            children.push(UiNode::Spacer);
        }
        let price = first
            .quote
            .as_ref()
            .map_or_else(|| PLACEHOLDER.to_string(), |q| format_price(q.price));
        let size = fit_size(&price, 24.0, 9);
        children.push(text_node(price, size, 500, SemanticColor::Primary, true));
        if first.quote.is_some() {
            children.push(self.change_node(first, 11.0));
        } else {
            children.push(self.status_node(now_ms));
        }
        UiNode::VStack {
            gap: 3.0,
            padding: 16.0,
            children,
        }
    }

    fn render_medium(&self, first: &Entry, now_ms: u64) -> UiNode {
        // 4×2 版面窄：只留更新時間文字，不放重新整理鈕（較大尺寸的狀態列仍有）
        let mut left = self.hero(first, 28.0, 8);
        left.push(UiNode::Spacer);
        let right = match self.style {
            StockStyle::Watchlist => {
                left.push(self.status_node(now_ms));
                self.entries
                    .iter()
                    .skip(1)
                    .take(3)
                    .map(|e| self.compact_row(e, 12))
                    .collect()
            }
            StockStyle::Focus => {
                let chart = if Self::has_spark(first) {
                    self.spark_node(first)
                } else {
                    UiNode::Spacer
                };
                vec![chart, self.status_node(now_ms)]
            }
        };
        UiNode::HStack {
            gap: 20.0,
            padding: 16.0,
            children: vec![column(1.0, left), column(4.0, right)],
        }
    }

    fn render_large(&self, first: &Entry, now_ms: u64) -> UiNode {
        let mut children = Vec::new();
        match self.style {
            StockStyle::Watchlist => {
                let shown: Vec<Entry> = self.entries.iter().take(6).cloned().collect();
                // 可用高度 = 卡片內高 304 − 狀態列（重新整理鈕與捨入餘裕 42）− 列距 6
                let gap = table_gap(shown.len(), 256.0);
                children.push(self.watch_table(&shown, gap, 14));
                children.push(UiNode::Spacer);
            }
            StockStyle::Focus => {
                children.extend(self.hero(first, 40.0, 12));
                if Self::has_spark(first) {
                    children.push(self.spark_node(first));
                } else {
                    children.push(UiNode::Spacer);
                }
                children.extend(self.detail_rows(first, now_ms));
            }
        }
        children.push(self.footer(now_ms));
        UiNode::VStack {
            gap: 6.0,
            padding: 16.0,
            children,
        }
    }

    fn render_xlarge(&self, first: &Entry, now_ms: u64) -> UiNode {
        let mut left = self.hero(first, 34.0, 9);
        let right = match self.style {
            StockStyle::Watchlist => {
                if Self::has_spark(first) {
                    left.push(self.spark_node(first));
                } else {
                    left.push(UiNode::Spacer);
                }
                let rest: Vec<Entry> = self.entries.iter().skip(1).take(6).cloned().collect();
                if rest.is_empty() {
                    vec![UiNode::Spacer]
                } else {
                    vec![
                        self.watch_table(&rest, table_gap(rest.len(), 304.0), 14),
                        UiNode::Spacer,
                    ]
                }
            }
            StockStyle::Focus => {
                left.push(UiNode::Spacer);
                left.extend(self.detail_rows(first, now_ms));
                if Self::has_spark(first) {
                    vec![self.spark_node(first)]
                } else {
                    vec![UiNode::Spacer]
                }
            }
        };
        left.push(self.footer(now_ms));
        UiNode::HStack {
            gap: 24.0,
            padding: 16.0,
            children: vec![column(2.0, left), column(0.0, right)],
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
        if self.stamp_pending {
            self.stamp_pending = false;
            self.last_request_ms = timestamp_ms;
            return false;
        }
        let since_request = timestamp_ms.saturating_sub(self.last_request_ms);
        let mut dirty = false;
        if self.syncing && since_request > RESPONSE_TIMEOUT_MS {
            // 宿主沒有回應（離線、逾時或要求被節流）：標記失敗並保留上一筆資料
            self.syncing = false;
            self.last_failed = true;
            dirty = true;
        }
        if since_request >= self.sync_interval_ms(timestamp_ms) {
            self.request_sync();
        }
        dirty
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "refresh" => {
                if self.clock_ms.saturating_sub(self.last_request_ms) >= MANUAL_GAP_MS {
                    self.request_sync();
                }
                false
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

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let now_ms = ctx.timestamp_ms;
        let Some(first) = self.entries.first() else {
            return self.empty_card(now_ms);
        };
        match ctx.size {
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
    use deskkit_sdk::{FlatNodeKind, FlatUiNode, ThemeMode};

    use super::*;

    /// 取自 2026-12-10 實際連線的宿主輸出（2330 與 AAPL），另加一筆失敗代號。
    const LIVE: &str = "1|1796901174|480;2330|台積電|TWD|2110|2115|1796884200|2285,2395,2340,2350,2215,2170,2175,2100,2000,2030,2230,2150,2145,2180,2280,2280,2310,2315,2260,2140,2130,2120,2110;AAPL|Apple Inc.|USD|352.27|354.05|1796850001|348.51,355.63,354.88,356.27,352.78,351.91,352.45,349.21,342.56,349.08,354.07,355.58,358.54,354,351.19,350.95,346.85,345.87,349.46,354.05,352.27;NOPE||||||";
    /// 2026-12-10 19:15（UTC+8）
    const NOW_MS: u64 = 1_796_901_300_000;
    const SIZES: [WidgetSize; 4] = [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ];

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
                FlatNodeKind::Text { content, .. } => Some(content.clone()),
                _ => None,
            })
            .collect()
    }

    fn color_of(nodes: &[FlatUiNode], text: &str) -> Option<SemanticColor> {
        nodes.iter().find_map(|n| match &n.kind {
            FlatNodeKind::Text { content, color, .. } if content == text => Some(*color),
            _ => None,
        })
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
        // 隔天檢視時附上日期
        assert_eq!(w.status_text(NOW_MS + 86_400_000), "更新於 12/10 19:12");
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
                assert!(all.iter().any(|t| t == "2,110.00"), "{style} {size:?}");
                assert!(all.iter().any(|t| t.contains("0.24%")), "{style} {size:?}");
                if size == WidgetSize::Small2x2 {
                    // 2×2 只有焦點檔：一條走勢線，不列其他檔，也不放更新時間
                    assert!(!all.iter().any(|t| t == "AAPL" || t.starts_with("更新於")));
                    let sparks = nodes
                        .iter()
                        .filter(|n| matches!(n.kind, FlatNodeKind::Sparkline { .. }))
                        .count();
                    assert_eq!(sparks, 1, "{style}");
                } else {
                    assert!(all.iter().any(|t| t == "更新於 19:12"), "{style} {size:?}");
                }
                // 重新整理鈕：4×4 以上保留一顆純圖示鈕，卡面沒有其他按鈕；2×2 與 4×2 只留更新時間
                let buttons: Vec<_> = nodes
                    .iter()
                    .filter_map(|n| match &n.kind {
                        FlatNodeKind::Button {
                            action_id,
                            label,
                            icon,
                        } => Some((action_id.as_str(), label.as_str(), icon.as_deref())),
                        _ => None,
                    })
                    .collect();
                if matches!(size, WidgetSize::Small2x2 | WidgetSize::Medium4x2) {
                    assert_eq!(buttons, []);
                } else {
                    assert_eq!(buttons, [("refresh", "", Some("refresh"))]);
                }
            }
        }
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
        assert_eq!(format_delta(-5.0), "\u{25BC} 5.00");
        assert_eq!(format_delta(246.83), "\u{25B2} 246.83");
        assert_eq!(format_delta(0.0), "0.0000");
        assert_eq!(format_price(38_880.12), "38,880.12");
        assert_eq!(format_price(1_234_567.891), "1,234,567.89");
        assert_eq!(format_price(0.1234), "0.1234");
        assert_eq!(clip_name("Apple Inc.", 12), "Apple Inc.");
        // 放不下時只留完整的詞，或整行隱藏；任何情況都不出現省略號
        assert_eq!(clip_name("NVIDIA Corporation", 14), "NVIDIA");
        assert_eq!(clip_name("NVIDIA Corporation", 18), "NVIDIA Corporation");
        assert_eq!(clip_name("發行量加權股價指數", 12), "");
        assert_eq!(clip_name("TAIWAN SEMICONDUCTOR MANUFACTUR", 12), "TAIWAN");
        assert_eq!(
            clip_name("Berkshire Hathaway Inc.", 20),
            "Berkshire Hathaway"
        );
        assert_eq!(clip_name("Alphabet Inc. - Class A", 16), "Alphabet Inc.");
    }

    #[test]
    fn keeps_previous_quote_and_flags_failure() {
        let mut w = widget_with(&format!("symbols = 2330,AAPL\nstocks_live_state = {LIVE}"));
        // 下一次同步全數失敗：保留上一筆數字並標示離線
        w.on_config_changed(
            "symbols = 2330,AAPL\nstocks_live_state = 1|1796904774|480;2330||||||;AAPL||||||",
        )
        .expect("config");
        assert!(w.last_failed);
        assert_eq!(w.last_ok_s, Some(1_796_901_174));
        let all = texts(&render(&w, WidgetSize::Medium4x2));
        assert!(all.iter().any(|t| t == "2,110.00"));
        assert!(all.iter().any(|t| t == "離線 · 更新於 19:12"));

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
        assert!(all.iter().any(|t| t == PLACEHOLDER));
        assert!(all.iter().any(|t| t == "同步中…"));
        assert!(!all.iter().any(|t| t.contains('%')));
        fresh
            .on_config_changed("stocks_live_state = 1|1796904774|480;2330||||||;AAPL||||||")
            .expect("config");
        let all = texts(&render(&fresh, WidgetSize::Large4x4));
        assert!(all.iter().any(|t| t == "無法取得報價"));
        assert!(all.iter().any(|t| t == "查無報價"));

        let empty = widget_with("symbols = ");
        for size in SIZES {
            let all = texts(&render(&empty, size));
            assert!(all.iter().any(|t| t == "請在設定中輸入代號"));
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
        // 20 秒內的手動更新不送出要求
        w.on_wakeup(tw_open + 5_000);
        w.on_action("refresh");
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
}
