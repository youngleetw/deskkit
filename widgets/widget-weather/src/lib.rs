//! 官方內建小工具：天氣預報（Apple Weather 風格）。
//!
//! 小工具本身維持零網路直連沙盒，透過宿主授權之 `deskkit-action://weather/sync?<city>`
//! 在背景執行緒以原生 `WinHTTP` 取得 Open-Meteo 即時氣象並透過 `weather_live_state` 回傳渲染。
//!
//! 五狀態（`DESIGN_SYSTEM` §11）：沒有資料時只有城市、灰色圖示與一行說明，不出現任何數值；
//! 正在向宿主要求時顯示「更新中…」、同步失敗時顯示「無法取得天氣」並自動重試、兩者皆非時顯示
//! 「無資料」。已有資料但最近一次同步失敗時保留舊資料並標記「已過期」。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

mod compact;
mod hourly;
mod large;
mod sky;

use deskkit_sdk::time::{
    civil_from_days, days_from_civil, days_in_month, parse_date, parse_host_tz, weekday_from_days,
};
use deskkit_sdk::{
    CARD_PADDING_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, FlatNodeKind, FlatUiNode,
    FrameContext, Refresh, SemanticColor, UiNode, Widget, WidgetSize, empty_state, host_open_uri,
    host_request_wakeup, refresh,
};

/// 有資料但最近一次同步失敗時的標記。
const STALE_LABEL: &str = "已過期";
/// 等待宿主回應時的說明，與更新按鈕的說明相同。
const UPDATING_LABEL: &str = "更新中…";
/// 官方資料缺少的欄位在卡面上的顯示。
const MISSING: &str = "--";
/// 宿主明確表示沒有資料、也沒有進行中的請求（小工具庫的預覽不連網）。
const NO_DATA_WIRE: &str = "none";

/// 最多讀取的預報天數。
const MAX_DAYS: usize = 16;

/// 宿主未提供本機時區時的預設偏移（UTC+8，分鐘）。
const DEFAULT_OFFSET_MINUTES: i32 = 8 * 60;

/// 同步回應逾時（毫秒）：宿主在此窗口內未回傳 `weather_live_state`，即視為一次同步失敗
/// （離線、逾時或請求遭節流；宿主在同步錯誤時不推送任何鍵，只能由小工具端看門狗判定）。
const SYNC_TIMEOUT_MS: u64 = 45_000;
/// 一般同步間隔：與 manifest 的 `preferred_interval_ms` 一致。
const SYNC_INTERVAL_MS: u64 = 15 * 60_000;
/// 同步失敗後的重試間隔：短於一般間隔，但不至於密集敲擊網路。
const RETRY_INTERVAL_MS: u64 = 5 * 60_000;
/// 使用者按「立即更新」的最短間隔（毫秒）。
const REFRESH_GAP_MS: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TempUnit {
    Celsius,
    Fahrenheit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WeatherStyle {
    Standard,
    Minimal,
    Metrics,
    /// 日出日落曲線
    SunArc,
    /// 月相
    Moon,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DayForecast {
    label: String,
    wmo_code: Option<u16>,
    high_c: Option<i32>,
    low_c: Option<i32>,
    /// 當日最高降雨機率（%）；宿主沒有提供時為 `None`，不是 0%
    rain_pct: Option<u8>,
    /// 日出與日落（當地午夜起的分鐘數）
    sun: Option<(u16, u16)>,
    /// 當日最高紫外線指數
    uv_index: Option<u8>,
    /// 當日總降水量（0.1 mm）
    rain_tenths_mm: Option<u16>,
}

/// 即時天氣資料：僅在首次成功同步後存在（無示範資料兜底，見 `SyncState`）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct WeatherData {
    city: String,
    temp_c: i32,
    // 以下欄位無法解析時為 `None`，卡面顯示破折號，不以推測值代替
    feels_like_c: Option<i32>,
    humidity_pct: Option<u8>,
    wind_kmh: Option<u16>,
    wmo_code: Option<u16>,
    today_high_c: Option<i32>,
    today_low_c: Option<i32>,
    pressure_hpa: Option<u16>,
    gust_kmh: Option<u16>,
    /// 風的來向（度）
    wind_dir_deg: Option<u16>,
    visibility_m: Option<u16>,
    /// 目前是夜間；宿主沒有提供時當作白天
    is_night: bool,
    /// 逐時預報；舊版宿主的資料沒有
    hours: Option<hourly::Hours>,
    daily: Vec<DayForecast>,
}

/// 同步管線的五狀態（`DESIGN_SYSTEM` §11）：首次即時資料到達前顯示明確的載入狀態；
/// 失敗且無資料時顯示錯誤降級狀態；有資料但最近一次同步失敗時保留舊資料並標記過期。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncState {
    /// 尚無即時資料，也沒有進行中的請求
    NoData,
    /// 尚無即時資料，已向宿主要求、等待回應
    Updating,
    /// 尚無即時資料，最近一次同步失敗
    Failed,
    /// 有即時資料但最近一次同步失敗（資料已過期）
    Stale,
    /// 即時資料為最新
    Ready,
}

/// 天氣預報小工具（七種尺寸 × 三種風格；1×2、2×1、2×4 的版面在 [`compact`]，4×4 與 6×4 在 [`large`]）。
#[derive(Debug)]
pub struct WeatherWidget {
    config_memory: deskkit_sdk::ConfigMemory,
    city_query: String,
    unit: TempUnit,
    style: WeatherStyle,
    show_details: bool,
    /// 即時天氣資料；首次即時同步完成前為 `None`（不以示範資料充數）。
    data: Option<WeatherData>,
    sync_requested: bool,
    /// 最近一次同步請求的時間戳（UNIX ms）；0 表示尚未蓋章（含時鐘未建立的請求）。
    last_request_ms: u64,
    /// 最近一次同步失敗（逾時未回應，或回傳資料畸形）。
    last_failed: bool,
    /// 最近一次已套用的 `weather_live_state` wire 內容：宿主重推完整設定（管理中心變更、
    /// 時區變更）且內容相同、尚無待回應請求時跳過重新解析，
    /// 以免清除「已過期」標記與 5 分鐘重試節奏（見 `apply_config`）。
    last_wire: String,
    /// 宿主本地時鐘（每次 `on_wakeup` 更新）。
    clock_ms: u64,
    /// 本機相對 UTC 的分鐘偏移；資料沒有城市的時區時，以此換算「今天」是哪一天
    local_offset_minutes: i32,
    /// 標題列的「立即更新」按鈕
    refresh: Refresh,
    /// 宿主最近一次的更新結果（原文）
    last_refresh_result: String,
}

/// 可被卡片動作改變的設定鍵：只在設定值與上次收到的不同時才套用（見 `deskkit_sdk::ConfigMemory`），
/// 宿主推送內容沒變的完整設定時，不把卡片上切換過的狀態改回去。
const ACTION_MIRRORED_KEYS: &[&str] = &["unit", "display_style"];

impl Default for WeatherWidget {
    fn default() -> Self {
        Self {
            config_memory: deskkit_sdk::ConfigMemory::default(),
            city_query: "台北".to_string(),
            unit: TempUnit::Celsius,
            style: WeatherStyle::Standard,
            show_details: true,
            data: None,
            sync_requested: false,
            last_request_ms: 0,
            last_failed: false,
            last_wire: String::new(),
            clock_ms: 0,
            local_offset_minutes: DEFAULT_OFFSET_MINUTES,
            refresh: Refresh::new("sync_weather", REFRESH_GAP_MS),
            last_refresh_result: String::new(),
        }
    }
}

impl WeatherWidget {
    /// 依 WMO 氣象代碼對應 SF Symbols 風格向量圖示、中文描述與語意色彩。
    ///
    /// 雲朵的色相由繪製端依表面語境決定，傳入色只影響不透明度與高對比單色：
    /// 陰天／有霧採主文字色，不以半透明的次要色讓雲朵比其他天氣圖示更淡。
    ///
    /// 沒有代碼或代碼不在 WMO 對照表內時為 `None`：不畫圖示，描述為破折號。
    #[must_use]
    pub const fn wmo_visual(
        code: Option<u16>,
    ) -> Option<(&'static str, &'static str, SemanticColor)> {
        let Some(code) = code else {
            return None;
        };
        Some(match code {
            0 => ("sun", "晴朗", SemanticColor::Warning),
            1 => ("sun", "大致晴朗", SemanticColor::Warning),
            2 => ("cloud_sun", "多雲時晴", SemanticColor::Accent),
            3 => ("cloud", "陰天", SemanticColor::Primary),
            45 | 48 => ("cloud", "有霧", SemanticColor::Primary),
            51..=57 => ("rain", "毛毛雨", SemanticColor::Accent),
            61..=67 | 80..=82 => ("rain", "陣雨", SemanticColor::Accent),
            71..=77 | 85 | 86 => ("snow", "降雪", SemanticColor::Primary),
            95..=99 => ("storm", "雷陣雨", SemanticColor::Danger),
            _ => return None,
        })
    }

    /// 某個時刻的天空：夜間的晴天是月亮，多雲時晴只剩雲，其餘與白天相同。
    fn sky(code: Option<u16>, night: bool) -> Option<(&'static str, &'static str, SemanticColor)> {
        let day = Self::wmo_visual(code)?;
        Some(match day {
            ("sun", desc, _) if night => ("moon", desc, SemanticColor::Primary),
            ("cloud_sun", _, _) if night => ("cloud", "多雲", SemanticColor::Primary),
            _ => day,
        })
    }

    /// 目前的天空。
    fn sky_now(data: &WeatherData) -> Option<(&'static str, &'static str, SemanticColor)> {
        Self::sky(data.wmo_code, data.is_night)
    }

    /// 可能缺少的氣溫；缺少時為破折號。
    fn temp_or_missing(&self, celsius: Option<i32>) -> String {
        celsius.map_or_else(|| MISSING.to_string(), |c| self.format_temp(c))
    }

    fn format_temp(&self, celsius: i32) -> String {
        match self.unit {
            TempUnit::Celsius => format!("{celsius}°"),
            TempUnit::Fahrenheit => {
                // 朝最近整數取捨（floor 語意）：整數除法朝零截斷會讓負溫一律偏高 1°F
                //（如 −10°C 精確值為 14°F，`(celsius * 9 + 2) / 5` 會得到 15）
                let f = (celsius * 9 + 2).div_euclid(5) + 32;
                format!("{f}°")
            }
        }
    }

    fn apply_config(&mut self, config: &str) {
        if let Some(offset) = parse_host_tz(config) {
            self.local_offset_minutes = offset;
        }
        let config = self
            .config_memory
            .changed_only(config, ACTION_MIRRORED_KEYS);
        let mut city_changed = false;
        for line in config.lines() {
            if let Some((k, v)) = line.split_once('=') {
                let val = v.trim();
                match k.trim() {
                    "city" if !val.is_empty() => {
                        if self.city_query != val {
                            self.city_query = val.to_string();
                            city_changed = true;
                        }
                    }
                    "unit" => {
                        self.unit = match val {
                            "fahrenheit" | "f" | "F" => TempUnit::Fahrenheit,
                            _ => TempUnit::Celsius,
                        };
                    }
                    "display_style" => {
                        self.style = match val {
                            "minimal" => WeatherStyle::Minimal,
                            "metrics" => WeatherStyle::Metrics,
                            "sun_arc" => WeatherStyle::SunArc,
                            "moon_real" => WeatherStyle::Moon,
                            _ => WeatherStyle::Standard,
                        };
                    }
                    "show_details" => {
                        self.show_details = val == "true" || val == "1";
                    }
                    "weather_live_state" if val == NO_DATA_WIRE => {
                        self.data = None;
                        self.sync_requested = false;
                        self.last_failed = false;
                        self.last_wire.clear();
                    }
                    "weather_live_state" if !val.is_empty() => {
                        // 無待回應請求且內容相同：宿主重推完整設定（管理中心變更、時區變更），
                        // 不重新解析——保留「已過期」標記與 5 分鐘重試節奏；
                        // 有待回應請求時照常解析（可能是同步回應，即使 wire 與上次相同）
                        if val != self.last_wire || self.sync_requested {
                            self.last_wire = val.to_string();
                            self.parse_live_state(val);
                        }
                    }
                    refresh::RESULT_KEY => self.apply_refresh_result(val),
                    _ => {}
                }
            }
        }
        if city_changed {
            self.trigger_sync();
        }
    }

    /// 宿主對「立即更新」的回報：不必等逾時就知道失敗；沒有真的更新時恢復原本的畫面。
    fn apply_refresh_result(&mut self, raw: &str) {
        let was_updating = self.refresh.is_updating();
        self.refresh.apply_result(Some(raw));
        // 宿主剛連線過、這次沒有連線：不是失敗，不必等到逾時。舊的回報會隨設定再送來，只算一次
        let fresh = raw != self.last_refresh_result;
        raw.clone_into(&mut self.last_refresh_result);
        if fresh && refresh::Outcome::from_wire(raw) == Some(refresh::Outcome::TooSoon) {
            self.sync_requested = false;
        }
        if !was_updating || self.refresh.is_updating() {
            return;
        }
        self.sync_requested = false;
        if refresh::Outcome::from_wire(raw) == Some(refresh::Outcome::Failed) {
            self.last_failed = true;
        }
    }

    fn parse_live_state(&mut self, wire: &str) {
        let parts: Vec<&str> = wire.split('|').collect();
        // 畸形 wire 資料（欄位不足或無法解析的溫度）：視為一次同步失敗，
        // 保留既有即時資料並標記過期——不再無聲丟棄。
        let parsed_temp = if parts.len() >= 8 {
            parts[1].trim().parse::<i32>().ok()
        } else {
            None
        };
        let Some(temp_c) = parsed_temp else {
            self.sync_requested = false;
            self.last_failed = true;
            return;
        };
        let city = parts[0].trim();
        let feels_like_c = parts[2].trim().parse::<i32>().ok();
        let humidity_pct = parts[3].trim().parse::<u8>().ok().filter(|h| *h <= 100);
        let wind_kmh = parts[4].trim().parse::<u16>().ok();
        let wmo_code = parts[5].trim().parse::<u16>().ok();
        let today_high_c = parts[6].trim().parse::<i32>().ok();
        let today_low_c = parts[7].trim().parse::<i32>().ok();

        let mut daily = Vec::new();
        if let Some(days_raw) = parts.get(8) {
            for item in days_raw.split(';').take(MAX_DAYS) {
                let cols: Vec<&str> = item.split(',').collect();
                if cols.iter().all(|c| c.trim().is_empty()) {
                    continue;
                }
                // 欄位無法解析的那一天照樣佔一列：各列依序是今天起的每一天，
                // 略過一天會讓之後每一天的星期全部錯位
                let number = |i: usize| cols.get(i).and_then(|c| c.trim().parse::<i32>().ok());
                let small = |i: usize| cols.get(i).and_then(|c| c.trim().parse::<u16>().ok());
                daily.push(DayForecast {
                    label: cols[0].trim().to_string(),
                    wmo_code: cols.get(1).and_then(|c| c.trim().parse::<u16>().ok()),
                    high_c: number(2),
                    low_c: number(3),
                    // 舊版宿主的資料沒有這一欄
                    rain_pct: cols
                        .get(4)
                        .and_then(|c| c.trim().parse::<u8>().ok())
                        .filter(|p| *p <= 100),
                    sun: small(5)
                        .zip(small(6))
                        .filter(|(rise, set)| rise < set && *set < 1_440),
                    uv_index: small(7).and_then(|uv| u8::try_from(uv).ok()),
                    rain_tenths_mm: small(8),
                });
            }
        }

        // 接在後面的欄位：舊版宿主的資料沒有，一律視為未知
        let extra: Vec<Option<u16>> = parts
            .get(9)
            .map(|raw| raw.split(',').map(|v| v.trim().parse().ok()).collect())
            .unwrap_or_default();
        let extra = |i: usize| extra.get(i).copied().flatten();

        self.data = Some(WeatherData {
            city: if city.is_empty() {
                self.city_query.clone()
            } else {
                city.to_string()
            },
            temp_c,
            feels_like_c,
            humidity_pct,
            wind_kmh,
            wmo_code,
            today_high_c,
            today_low_c,
            pressure_hpa: extra(0),
            gust_kmh: extra(1),
            wind_dir_deg: extra(2).filter(|deg| *deg < 360),
            visibility_m: extra(3),
            is_night: extra(4) == Some(0),
            hours: parts
                .get(10)
                .zip(parts.get(11))
                .and_then(|(from, items)| hourly::Hours::parse(from, items)),
            // 沒有預報就是沒有：不沿用上一次的預報（日期已經不同）
            daily,
        });
        self.sync_requested = false;
        self.last_failed = false;
    }

    fn trigger_sync(&mut self) {
        self.sync_requested = true;
        // 上次喚醒可能是一分鐘前，`clock_ms` 不能當成現在：由緊接著的 `on_wakeup` 蓋上請求時間
        // （宿主在設定改變與點擊之後會立即喚醒一次）
        self.last_request_ms = 0;
        let uri = format!("deskkit-action://weather/sync?{}", self.city_query);
        let _ = host_open_uri(&uri);
    }

    /// 城市當地的「今天」；資料沒有附城市的時區時以本機時區計。
    fn city_today(&self, data: &WeatherData, now_ms: u64) -> Option<i64> {
        let offset = data.hours.as_ref().map(hourly::Hours::utc_offset_min);
        local_today(now_ms, offset.unwrap_or(self.local_offset_minutes))
    }

    /// 同步間隔：一般每 15 分鐘（與 manifest 一致），失敗後縮短為 5 分鐘。
    fn retry_interval_ms(&self) -> u64 {
        if self.last_failed {
            RETRY_INTERVAL_MS
        } else {
            SYNC_INTERVAL_MS
        }
    }

    /// 下一次需要醒來的時間：下一分鐘（當地換日）、下次同步、等待回應的期限、「立即更新」的說明收起，
    /// 取最早的一個；進位到整秒，與其他小工具一起醒來。
    fn next_wakeup(&self, now_ms: u64) -> u64 {
        let minute = (now_ms / 60_000 + 1) * 60_000;
        let sync = self.last_request_ms.saturating_add(if self.sync_requested {
            SYNC_TIMEOUT_MS + 1
        } else {
            self.retry_interval_ms()
        });
        let at = minute.min(sync);
        let at = self.refresh.next_wakeup().map_or(at, |note| at.min(note));
        at.div_ceil(1_000) * 1_000
    }

    /// 五狀態規格（`DESIGN_SYSTEM` §11）的目前狀態。
    fn sync_state(&self) -> SyncState {
        match (&self.data, self.last_failed) {
            (Some(_), true) => SyncState::Stale,
            (Some(_), false) => SyncState::Ready,
            (None, true) => SyncState::Failed,
            (None, false) if self.sync_requested => SyncState::Updating,
            (None, false) => SyncState::NoData,
        }
    }

    /// 沒有即時資料時的說明；使用者剛按過更新時以按鈕的狀態為準。
    fn empty_text(&self) -> &'static str {
        if self.refresh.is_updating() {
            return UPDATING_LABEL;
        }
        match self.sync_state() {
            SyncState::Failed => "無法取得天氣",
            SyncState::Updating => UPDATING_LABEL,
            _ => self.refresh.note().unwrap_or("還沒有天氣資料"),
        }
    }

    /// 正在等宿主回應，還沒有任何資料。
    fn is_waiting(&self) -> bool {
        self.refresh.is_updating() || self.sync_state() == SyncState::Updating
    }

    /// 沒有即時資料時的圖示：等待中是更新的箭頭、取不到是叉號、其他是溫度計
    /// （不是天氣圖示，不會被看成「現在是陰天」）。
    fn empty_symbol(&self) -> &'static str {
        if self.is_waiting() {
            "refresh"
        } else if self.last_failed {
            "close"
        } else {
            "thermometer"
        }
    }

    /// 沒有即時資料時的卡片：城市與更新按鈕、圖示、一行說明（失敗時再一行「稍後會自動重試」）。
    fn render_empty(&self, size: WidgetSize) -> UiNode {
        if size.is_slim() {
            return self.render_slim_empty(size);
        }
        let retrying = self.last_failed && !self.refresh.is_updating();
        let detail = retrying.then_some("稍後會自動重試");
        let content = empty_state(size, self.empty_symbol(), self.empty_text(), detail, None);
        card(0.0, vec![self.title_row(None), content])
    }

    /// 標題旁的狀態：按過更新後的說明優先，其次是「已過期」（警告色）；平常沒有。
    /// 沒有資料時卡面中央已經有說明，不重複。
    fn status(&self) -> Option<(&'static str, SemanticColor)> {
        self.data.as_ref()?;
        match self.refresh.note() {
            Some(note) => Some((note, SemanticColor::Secondary)),
            None if self.last_failed => Some((STALE_LABEL, SemanticColor::Warning)),
            None => None,
        }
    }

    /// 城市旁的狀態文字；標題列太窄時先縮短城市名稱，狀態保持完整。
    fn status_node(&self) -> Option<UiNode> {
        let (text, color) = self.status()?;
        #[allow(clippy::cast_precision_loss)]
        let width = text.chars().count() as f32 * FONT_SECONDARY_MIN_DIP;
        Some(
            UiNode::Text {
                content: text.to_string(),
                size: FONT_SECONDARY_MIN_DIP,
                weight: 500,
                color,
                tabular_nums: false,
                ellipsis: false,
            }
            .with_width_range(Some(width), None),
        )
    }

    /// 標題列：城市、狀態，右側是 `extra` 與更新按鈕。
    fn title_row(&self, extra: Option<UiNode>) -> UiNode {
        let mut children = vec![self.city_title()];
        children.extend(self.status_node());
        children.push(UiNode::Spacer);
        children.extend(extra);
        children.push(self.refresh.button());
        UiNode::HStack {
            gap: TITLE_GAP,
            padding: 0.0,
            children,
        }
    }

    /// 城市標題（Quiet Glass Card Title → 13 / 600 次要色）：有即時資料時顯示同步到的城市，否則顯示設定城市。
    fn city_title(&self) -> UiNode {
        UiNode::Text {
            content: self
                .data
                .as_ref()
                .map_or_else(|| self.city_query.clone(), |d| d.city.clone()),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Secondary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 目前天氣的主圖示：以圖片節點的 `@<邊長>` 指定 `side` DIP（行內文字圖示上限只有 22 DIP，
    /// 相對主氣溫太小），採天氣語意色。
    fn hero_icon(data: &WeatherData, side: u8) -> Option<UiNode> {
        let (icon, _, color) = Self::sky_now(data)?;
        // 不畫圖示色塊：天氣圖示直接與溫度並排，像 Apple 天氣小工具
        Some(UiNode::Image {
            asset_id: format!("icon:{icon}:{}:plain@{side}", color_tone(color)),
            corner_radius: f32::from(side) * 0.25,
        })
    }

    /// 主氣溫旁的天氣圖示：與 `temp_size` 字級數字的視覺中心垂直置中。
    ///
    /// 橫列以文字行框置中，但數字字形的視覺中心比行框中心低約
    /// [`HERO_ICON_DROP_EM`] 倍字級；圖示包進直欄、上方以零高彈性間隔加一段兩倍落差的列距，
    /// 置中後圖示中心恰好下移一個落差（`on_render_flat` 把此直欄的伸展係數歸零，不搶橫列寬度）。
    fn hero_icon_beside(data: &WeatherData, side: u8, temp_size: f32) -> Option<UiNode> {
        Some(UiNode::VStack {
            gap: 2.0 * HERO_ICON_DROP_EM * temp_size,
            padding: 0.0,
            children: vec![UiNode::Spacer, Self::hero_icon(data, side)?],
        })
    }

    /// 氣溫與天氣圖示同一列：圖示緊跟在數字後面，`spread` 時靠右緣。
    fn hero_row(&self, data: &WeatherData, temp: f32, icon: u8, spread: bool) -> UiNode {
        let mut children = vec![self.hero_temp(data, temp)];
        if spread {
            children.push(UiNode::Spacer);
        }
        children.extend(Self::hero_icon_beside(data, icon, temp));
        if !spread {
            children.push(UiNode::Spacer);
        }
        UiNode::HStack {
            gap: if spread { 2.0 } else { 8.0 },
            padding: 0.0,
            children,
        }
    }

    /// 目前氣溫大數字（卡片焦點）。
    fn hero_temp(&self, data: &WeatherData, size: f32) -> UiNode {
        UiNode::Text {
            content: self.format_temp(data.temp_c),
            size,
            weight: 400,
            color: SemanticColor::Primary,
            tabular_nums: true,
            ellipsis: false,
        }
    }

    /// 今天的高低溫；兩個都沒有時不寫一行「--」。
    fn high_low_line(&self, data: &WeatherData, size: f32) -> Option<UiNode> {
        data.today_high_c.or(data.today_low_c)?;
        let text = format!(
            "最高 {}  最低 {}",
            self.temp_or_missing(data.today_high_c),
            self.temp_or_missing(data.today_low_c)
        );
        Some(note_text(text, size, true))
    }

    /// 天氣描述（內文色，不以強調色標示）；沒有代碼時不佔一行。
    fn desc_text(data: &WeatherData, size: f32) -> Option<UiNode> {
        let (_, desc, _) = Self::sky_now(data)?;
        Some(UiNode::Text {
            content: desc.to_string(),
            size,
            weight: 500,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        })
    }

    /// 天氣描述與今天的高低溫，各一行。
    fn summary_lines(&self, data: &WeatherData) -> Vec<UiNode> {
        let mut lines = Vec::from_iter(Self::desc_text(data, FONT_BODY_MIN_DIP));
        lines.extend(self.high_low_line(data, FONT_SECONDARY_MIN_DIP));
        lines
    }

    /// 今天的明細：體感、濕度、（`with_rain` 時）降雨機率、風速，各有一個小圖示，數值皆為純數字。
    fn metrics(&self, data: &WeatherData, with_rain: bool) -> Vec<Metric> {
        let or_missing = |text: Option<String>| text.unwrap_or_else(|| MISSING.to_string());
        let metric = |icon, color, label, value: &dyn Fn(&WeatherData) -> Option<String>| Metric {
            icon,
            color,
            label,
            value: or_missing(value(data)),
        };
        let mut out = vec![
            metric("thermometer", SemanticColor::Warning, "體感", &|d| {
                d.feels_like_c.map(|c| self.format_temp(c))
            }),
            metric("drop", SemanticColor::Water, "濕度", &|d| {
                d.humidity_pct.map(|v| format!("{v}%"))
            }),
        ];
        if with_rain && data.daily.iter().any(|day| day.rain_pct.is_some()) {
            out.push(metric("umbrella", SemanticColor::Water, RAIN_LABEL, &|d| {
                Some(percent_text(d.rain_today()))
            }));
        }
        out.push(metric("breeze", SemanticColor::Secondary, "風速", &|d| {
            d.wind_kmh.map(|v| format!("{v} km/h"))
        }));
        out
    }

    /// 今天的降雨機率：雨傘圖示與「降雨機率 30%」；沒有這項資料時不寫。
    fn rain_note(data: &WeatherData) -> Option<UiNode> {
        let rain = data.rain_today()?;
        Some(UiNode::HStack {
            gap: 4.0,
            padding: 0.0,
            children: vec![
                icon_text("umbrella", SemanticColor::Water, METRIC_ICON_SIZE),
                note_text(
                    format!("{RAIN_LABEL} {rain}%"),
                    FONT_SECONDARY_MIN_DIP,
                    true,
                ),
            ],
        })
    }

    /// 2×2 的三列明細：高度只放得下三列，不列降雨機率。
    fn small_metric_rows(&self, data: &WeatherData) -> Vec<UiNode> {
        self.metrics(data, false)
            .into_iter()
            .map(|metric| metric.row(FONT_SECONDARY_MIN_DIP))
            .collect()
    }

    /// 預報列的低溫／高溫字串；以數字空格補齊位數，讓各列的兩欄數字右緣對齊。
    fn padded_temps(&self, days: &[DayForecast]) -> Vec<(String, String)> {
        let raw: Vec<(String, String)> = days
            .iter()
            .map(|d| {
                (
                    self.temp_or_missing(d.low_c),
                    self.temp_or_missing(d.high_c),
                )
            })
            .collect();
        let width = raw
            .iter()
            .flat_map(|(lo, hi)| [lo.chars().count(), hi.chars().count()])
            .max()
            .unwrap_or(0);
        let pad = |text: &str| {
            let missing = width.saturating_sub(text.chars().count());
            let mut out = "\u{2007}".repeat(missing);
            out.push_str(text);
            out
        };
        raw.iter().map(|(lo, hi)| (pad(lo), pad(hi))).collect()
    }

    /// 每天一條溫度區間條，共用同一個溫標；今天標出目前氣溫。高低溫不齊的那一天留白。
    fn range_bars(data: &WeatherData, days: &[DayForecast], first: usize) -> Vec<UiNode> {
        let low = days.iter().filter_map(|d| d.low_c).min().unwrap_or(0);
        let high = days
            .iter()
            .filter_map(|d| d.high_c)
            .max()
            .unwrap_or(low)
            .max(low + 1);
        #[allow(clippy::cast_precision_loss)]
        days.iter()
            .enumerate()
            .map(|(offset, day)| match (day.low_c, day.high_c) {
                (Some(day_low), Some(day_high)) => UiNode::temp_range_bar(
                    day_low as f32,
                    day_high as f32,
                    low as f32,
                    high as f32,
                    (first + offset == 0).then_some(data.temp_c as f32),
                ),
                _ => UiNode::Spacer,
            })
            .collect()
    }

    /// 預報列：星期、天氣圖示、（極簡以外的樣式）當天的降雨機率；4×4 / 6×4 以 Apple Weather 漸層溫度區間條連接最低與最高溫，
    /// 4×2 與 2×4 的窄欄則以彈性間隔對齊右側「低 高」兩欄數字，2×4 的降雨機率排在星期下方。
    ///
    /// 各列的星期、圖示、固定寬度的降雨機率與補齊位數後的溫度寬度一致，因此不需格線即可逐欄對齊。
    /// `first` 為第一列對應的預報日（今天為 `0`），自該日起列出 `count` 天。
    /// 沒有預報時只有一列說明。
    fn forecast_rows(
        &self,
        data: &WeatherData,
        (first, count): (usize, usize),
        now_ms: u64,
        layout: RowLayout,
    ) -> Vec<UiNode> {
        let (size, icon_size) = (FONT_BODY_MIN_DIP, FORECAST_ICON_SIZE);
        let days: Vec<DayForecast> = data.daily.iter().skip(first).take(count).cloned().collect();
        let temps = self.padded_temps(&days);
        let today = self.city_today(data, now_ms);
        if days.is_empty() {
            return vec![note_text(NO_FORECAST, size, false)];
        }
        let bars = Self::range_bars(data, &days, first);
        // 每天都沒有降雨機率時整欄不畫；只缺幾天時寫「--」
        let rain = days.iter().any(|day| day.rain_pct.is_some());
        days.iter()
            .zip(temps)
            .zip(bars)
            .enumerate()
            .map(|(offset, ((day, (low, high)), bar))| {
                let index = first + offset;
                // 沒有天氣代碼時以破折號佔住圖示的位置
                let icon = Self::wmo_visual(day.wmo_code).map_or_else(
                    || note_text(MISSING, icon_size, false),
                    |(icon, _, color)| {
                        // 比例分欄的欄寬會取整：固定寬度的圖示不會因此少 1 DIP
                        icon_text(icon, color, icon_size).with_width(FORECAST_ICON_WIDTH)
                    },
                );
                let label = body_text(forecast_day_label(index, &day.label, today), size);
                if layout == RowLayout::Narrow {
                    // 128 DIP 寬：降雨機率排在星期下方，右側是低溫與高溫
                    return UiNode::HStack {
                        gap: 0.0,
                        padding: 0.0,
                        children: vec![
                            icon.with_width(FORECAST_ICON_WIDTH + TITLE_GAP),
                            column(0.0, {
                                let mut lines = vec![at_start(label)];
                                if rain {
                                    lines.push(at_start(rain_text(day.rain_pct)));
                                }
                                lines
                            })
                            .with_width(32.0),
                            UiNode::Spacer,
                            note_text(low, size, true),
                            UiNode::Spacer,
                            body_text(high, size),
                        ],
                    };
                }
                let mut children = vec![label, icon];
                if rain && self.style != WeatherStyle::Minimal {
                    children.push(rain_cell(day.rain_pct));
                }
                if layout == RowLayout::RangeBar {
                    children.push(note_text(low, size, true));
                    children.push(bar);
                    children.push(body_text(high, size));
                } else {
                    children.push(UiNode::Spacer);
                    children.push(note_text(low, size, true));
                    children.push(body_text(high, size));
                }
                UiNode::HStack {
                    gap: if layout == RowLayout::RangeBar {
                        RANGE_ROW_GAP
                    } else {
                        8.0
                    },
                    padding: 0.0,
                    children,
                }
            })
            .collect()
    }

    /// 2×2：城市與更新按鈕，主氣溫右側是天氣圖示，下方只留天氣描述與高低溫。
    fn render_small(&self, data: &WeatherData) -> UiNode {
        let mut children = vec![self.title_row(None), UiNode::Spacer];
        match self.style {
            WeatherStyle::Minimal => {
                children.push(self.hero_row(data, 44.0, SMALL_HERO_ICON, true));
                children.extend(self.high_low_line(data, FONT_SECONDARY_MIN_DIP));
            }
            WeatherStyle::Metrics => {
                children.push(self.hero_row(data, 32.0, 28, true));
                children.push(UiNode::Spacer);
                children.extend(self.small_metric_rows(data));
            }
            WeatherStyle::Standard | WeatherStyle::SunArc | WeatherStyle::Moon => {
                children.push(self.hero_row(data, 40.0, SMALL_HERO_ICON, true));
                children.extend(self.summary_lines(data));
            }
        }
        card(1.0, children)
    }

    /// 4×2 預報的第一天：左側摘要已有今天的最高／最低溫，預報自明天起列出接下來 4 天；
    /// 資料只有今天一天時仍列今天（右欄不留白）。
    fn medium_first_day(data: &WeatherData) -> usize {
        usize::from(data.daily.len() != 1)
    }

    /// 4×2：標題列之下，左欄主氣溫、天氣描述與今天高低溫；右欄（標準樣式）為明天起 4 天預報。
    /// 氣象指標樣式的右欄改列今天的四項明細，極簡樣式見 [`Self::render_medium_minimal`]。
    fn render_medium(&self, data: &WeatherData, now_ms: u64) -> UiNode {
        if self.style == WeatherStyle::Minimal {
            return self.render_medium_minimal(data);
        }
        let mut left = vec![
            self.hero_row(data, LARGE_HERO_TEMP, 26, false),
            UiNode::Spacer,
        ];
        left.extend(self.summary_lines(data));
        let right = if self.style == WeatherStyle::Metrics {
            divided_rows(self.metrics(data, true))
        } else {
            // 氣象指標樣式的右欄已列出今天的降雨機率
            left.extend(Self::rain_note(data).map(at_start));
            spread(self.forecast_rows(
                data,
                (Self::medium_first_day(data), 4),
                now_ms,
                RowLayout::Columns,
            ))
        };
        medium_card(self.title_row(None), left, right)
    }

    /// 4×2 極簡：左上城市與大氣溫，右側大天氣圖示，底部一行天氣描述與今天高低溫；標題列右側為降雨機率。
    fn render_medium_minimal(&self, data: &WeatherData) -> UiNode {
        let mut footer = Vec::from_iter(Self::desc_text(data, FONT_BODY_MIN_DIP));
        footer.push(UiNode::Spacer);
        footer.extend(self.high_low_line(data, FONT_BODY_MIN_DIP));
        card(
            0.0,
            vec![
                self.title_row(Self::rain_note(data)),
                UiNode::Spacer,
                self.hero_row(data, 52.0, MEDIUM_MINIMAL_ICON, true),
                UiNode::Spacer,
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: footer,
                },
            ],
        )
    }
}

/// 預報列的欄位配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowLayout {
    /// 4×4、6×4：低溫、溫度區間條、高溫
    RangeBar,
    /// 4×2 右欄：降雨機率與兩欄溫度
    Columns,
    /// 2×4：降雨機率在星期下方，右側兩欄溫度
    Narrow,
}

impl WeatherData {
    /// 當地已經換日、還沒收到新資料時，去掉過去的日子；不必去掉時為 `None`。
    ///
    /// 宿主只有第一天寫「今天」，其餘附日期：後面某一天的日期就是今天時，由那一天開始。
    fn without_past_days(&self, now_ms: u64) -> Option<Self> {
        let today = local_today(now_ms, self.hours.as_ref()?.utc_offset_min())?;
        let is_today = |day: &DayForecast| label_epoch_day(&day.label, today) == Some(today);
        let past = self.daily.iter().skip(1).position(is_today)? + 1;
        let mut data = self.clone();
        data.daily.drain(..past);
        let first = data.daily.first()?;
        (data.today_high_c, data.today_low_c) = (first.high_c, first.low_c);
        Some(data)
    }

    /// 今天的降雨機率（%）。
    fn rain_today(&self) -> Option<u8> {
        self.daily.first().and_then(|d| d.rain_pct)
    }
}

/// 一項明細。
struct Metric {
    icon: &'static str,
    color: SemanticColor,
    label: &'static str,
    value: String,
}

impl Metric {
    /// 「圖示 標籤 …… 數值」；圖示同寬，各列的標籤左緣對齊。
    fn row(self, size: f32) -> UiNode {
        UiNode::HStack {
            gap: 6.0,
            padding: 0.0,
            children: vec![
                icon_text(self.icon, self.color, METRIC_ICON_SIZE),
                note_text(self.label, size, false),
                UiNode::Spacer,
                body_text(self.value, size),
            ],
        }
    }
}

const RAIN_LABEL: &str = "降雨機率";
const NO_FORECAST: &str = "沒有預報資料";
/// 標題列各項之間的距離 (DIP)。
const TITLE_GAP: f32 = 6.0;
/// 明細圖示的字級：行內圖示方框邊長為字級 1.12 倍，12.5 即 14 DIP。
const METRIC_ICON_SIZE: f32 = 12.5;
/// 預報列降雨機率欄的寬度 (DIP)：放得下 12 DIP 的 `100%`。
const RAIN_COLUMN_WIDTH: f32 = 32.0;
/// 2×2 主氣溫右側天氣圖示的邊長 (DIP)。
const SMALL_HERO_ICON: u8 = 36;
/// 4×4 主氣溫字級 (DIP)。
const LARGE_HERO_TEMP: f32 = 36.0;
/// 4×4 主氣溫旁天氣圖示的邊長 (DIP)：約為主氣溫行高的一半，不像附註。
const LARGE_HERO_ICON: u8 = 24;
/// 4×2 極簡樣式右側天氣圖示的邊長 (DIP)。
const MEDIUM_MINIMAL_ICON: u8 = 52;
/// 4×2 右欄（4 日預報或四項明細）的寬度 (DIP)：放得下 `100%` 與華氏三位數的高低溫。
const MEDIUM_RIGHT_WIDTH: f32 = 176.0;
/// 4×2 左右兩欄的距離 (DIP)。
const MEDIUM_COLUMN_GAP: f32 = 16.0;
/// 含溫度區間條的預報列中，各欄之間的距離 (DIP)：區間條兩端與高低溫數字保持距離。
const RANGE_ROW_GAP: f32 = 10.0;
/// 主氣溫數字字形視覺中心低於文字行框中心的距離（相對字級）：
/// 行框上方含字型上緣留白、數字只佔大寫高度，實測約 0.12 倍字級。
const HERO_ICON_DROP_EM: f32 = 0.12;

/// 語意色對應圖片節點 `icon:<名稱>:<色調>` 的色調字串。
const fn color_tone(color: SemanticColor) -> &'static str {
    match color {
        SemanticColor::Primary => "primary",
        SemanticColor::Secondary | SemanticColor::Tertiary => "secondary",
        SemanticColor::Accent
        | SemanticColor::Purple
        | SemanticColor::Teal
        | SemanticColor::Hue(_)
        | SemanticColor::Water => "accent",
        SemanticColor::Success => "success",
        SemanticColor::Warning | SemanticColor::Coral => "warning",
        SemanticColor::Danger => "danger",
    }
}

/// 4×2 / 4×4 / 6×4 預報列共用的圖示字級：行內圖示方框邊長為字級 1.12 倍，16 即約 18 DIP。
const FORECAST_ICON_SIZE: f32 = 16.0;
/// 預報列圖示的寬度 (DIP)。
const FORECAST_ICON_WIDTH: f32 = 18.0;
/// 讀者會看的小字（高低溫、標籤、狀態）：次要色而非更淡的三級色，淺色主題下也清楚。
fn note_text(content: impl Into<String>, size: f32, tabular_nums: bool) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight: 500,
        color: SemanticColor::Secondary,
        tabular_nums,
        ellipsis: true,
    }
}

/// 內文文字（500 字重、主文字色、等寬數字）。
fn body_text(content: impl Into<String>, size: f32) -> UiNode {
    let content = content.into();
    if content == MISSING {
        return missing_text(size, SemanticColor::Primary);
    }
    UiNode::Text {
        tabular_nums: true,
        content,
        size,
        weight: 500,
        color: SemanticColor::Primary,
        ellipsis: false,
    }
}

/// 未知數值的「--」：不是數字，用一般字距；最小寬度避免窄字在部分字型因座標取整而少 1 DIP。
fn missing_text(size: f32, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: MISSING.to_string(),
        size,
        weight: 500,
        color,
        tabular_nums: false,
        ellipsis: false,
    }
    .with_width_range(Some(size), None)
}

/// 僅含行內向量圖示的文字節點（圖示帶天氣語意色）。
fn icon_text(icon: &str, color: SemanticColor, size: f32) -> UiNode {
    UiNode::Text {
        content: format!("[{icon}]"),
        size,
        weight: 500,
        color,
        tabular_nums: false,
        ellipsis: false,
    }
}

/// 沒有天氣圖示可畫時的灰色圖示。
fn empty_icon(symbol: &str, side: u8) -> UiNode {
    UiNode::Image {
        asset_id: format!("icon:{symbol}:tertiary:plain@{side}"),
        corner_radius: 0.0,
    }
}

/// 標準內距的卡面。
fn card(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: CARD_PADDING_DIP,
        children,
    }
}

/// 列與列之間平均分配剩餘高度。
fn spread(rows: Vec<UiNode>) -> Vec<UiNode> {
    let mut out = Vec::with_capacity(rows.len() * 2);
    for row in rows {
        if !out.is_empty() {
            out.push(UiNode::Spacer);
        }
        out.push(row);
    }
    out
}

/// 4×2 的骨架：標題列橫跨整張卡片，其下左欄取得其餘寬度、右欄固定寬度。
fn medium_card(title: UiNode, left: Vec<UiNode>, right: Vec<UiNode>) -> UiNode {
    card(
        4.0,
        vec![
            title,
            UiNode::HStack {
                gap: MEDIUM_COLUMN_GAP,
                padding: 0.0,
                children: vec![
                    column(1.0, left).with_flex_share(1.0),
                    column(0.0, right).with_width(MEDIUM_RIGHT_WIDTH),
                ],
            }
            .with_flex_share(1.0),
        ],
    )
}

/// 沒有內距的直欄。
fn column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 靠左的一列，右側留白。
fn at_start(node: UiNode) -> UiNode {
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![node, UiNode::Spacer],
    }
}

/// 靠右緣的一列。
fn at_end(node: UiNode) -> UiNode {
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![UiNode::Spacer, node],
    }
}

/// 在欄內水平置中的一列。
fn centered(mut children: Vec<UiNode>) -> UiNode {
    children.insert(0, UiNode::Spacer);
    children.push(UiNode::Spacer);
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children,
    }
}

/// 數值與單位（`14 km/h`）：單位用次要色小字，窄欄才放得下三位數；沒有單位時只有數值。
fn value_with_unit(value: &str, size: f32) -> Vec<UiNode> {
    match value.split_once(' ') {
        Some((number, unit)) => vec![
            body_text(number, size),
            note_text(format!("\u{200A}{unit}"), FONT_SECONDARY_MIN_DIP, false),
        ],
        None => vec![body_text(value, size)],
    }
}

/// 百分比；未知為 [`MISSING`]，0% 是真實數值。
fn percent_text(value: Option<u8>) -> String {
    value.map_or_else(|| MISSING.to_string(), |v| format!("{v}%"))
}

/// 從這個機率起，預報列的降雨機率才以水藍色粗體強調；更低時只是背景資訊。
const LIKELY_RAIN_PCT: u8 = 30;

/// 降雨機率的小字；可能下雨時強調，未知時為次要色的「--」。
/// 水藍色當文字在深淺主題的卡面上都有 4.5:1 以上的對比（強調藍只有約 4:1）。
fn rain_text(value: Option<u8>) -> UiNode {
    let size = FONT_SECONDARY_MIN_DIP;
    let likely = value.is_some_and(|pct| pct >= LIKELY_RAIN_PCT);
    if value.is_none() {
        return missing_text(size, SemanticColor::Secondary);
    }
    UiNode::Text {
        content: percent_text(value),
        size,
        weight: if likely { 600 } else { 500 },
        color: if likely {
            SemanticColor::Water
        } else {
            SemanticColor::Secondary
        },
        tabular_nums: true,
        ellipsis: false,
    }
}

/// 雨傘圖示與降雨機率；沒有這項資料時不畫。
fn rain_chip(value: Option<u8>) -> Option<UiNode> {
    value.is_some().then(|| UiNode::HStack {
        gap: 3.0,
        padding: 0.0,
        children: vec![
            icon_text("umbrella", SemanticColor::Water, METRIC_ICON_SIZE),
            rain_text(value),
        ],
    })
}

/// 預報列的降雨機率：固定寬度、靠右對齊。
fn rain_cell(value: Option<u8>) -> UiNode {
    at_end(rain_text(value)).with_width(RAIN_COLUMN_WIDTH)
}

/// 各項明細各一列，列與列之間以細分隔線區隔，剩餘高度平均分配。
fn divided_rows(metrics: Vec<Metric>) -> Vec<UiNode> {
    let mut rows = Vec::with_capacity(metrics.len() * 4);
    for (idx, metric) in metrics.into_iter().enumerate() {
        if idx > 0 {
            rows.push(UiNode::Spacer);
            rows.push(UiNode::divider());
            rows.push(UiNode::Spacer);
        }
        rows.push(metric.row(FONT_BODY_MIN_DIP));
    }
    rows
}

/// 星期名稱（索引 `0` 為週一，與 [`weekday_from_days`] 一致）。
const WEEKDAY_NAMES: [&str; 7] = ["週一", "週二", "週三", "週四", "週五", "週六", "週日"];

/// 某時區的「今天」（由 UNIX Epoch 起算的當地天數）；時間戳未知（`0`）時為 `None`。
fn local_today(now_ms: u64, offset_minutes: i32) -> Option<i64> {
    if now_ms == 0 {
        return None;
    }
    let seconds = i64::try_from(now_ms / 1_000).ok()? + i64::from(offset_minutes) * 60;
    Some(seconds.div_euclid(86_400))
}

fn weekday_name(epoch_day: i64) -> &'static str {
    WEEKDAY_NAMES
        .get(weekday_from_days(epoch_day) as usize)
        .copied()
        .unwrap_or("")
}

/// 預報日期標籤（`05/02`、`5-2`、`2026-05-02`）換算為當地天數。
///
/// 未帶年份的 `MM/DD` 一律取「今天（含）之後最近的那一天」：12 月底看到 `01/02` 是明年，
/// 不會被當成今年年初；不存在的日期（如平年 `02/29`）往後找最近的閏年。無法解析時為 `None`。
fn label_epoch_day(label: &str, today: i64) -> Option<i64> {
    let parts: Vec<&str> = label.trim().split(['/', '-']).collect();
    match parts[..] {
        [_, _, _] => parse_date(label),
        [m, d] => {
            let month = m.trim().parse::<u32>().ok()?;
            let day = d.trim().parse::<u32>().ok()?;
            if !(1..=12).contains(&month) || day == 0 || day > 31 {
                return None;
            }
            let (year, _, _) = civil_from_days(today);
            (year..=year + 8)
                .filter(|&y| day <= days_in_month(y, month))
                .map(|y| days_from_civil(y, month, day))
                .find(|&candidate| candidate >= today)
        }
        _ => None,
    }
}

/// 預報第 `index` 列（今天為 `0`）的日期標籤：第 0 列為「今天」，其餘為星期（`週六`）。
///
/// 預報資料逐日排列，第 `index` 列必是今天之後第 `index` 天：標籤的日期無法可靠換算、
/// 或與該天不符（資料過期、示範資料的日期不連續）時，一律以「今天 + `index`」推算星期，
/// 不會出現週五之後直接跳到週日的情況。時間戳未知時才退回標籤本身。
fn forecast_day_label(index: usize, label: &str, today: Option<i64>) -> String {
    let Some(today) = today else {
        return parse_date(label)
            .map_or_else(|| label.to_string(), |d| weekday_name(d).to_string());
    };
    if index == 0 {
        return "今天".to_string();
    }
    let expected = today + i64::try_from(index).unwrap_or(0);
    let day = label_epoch_day(label, today)
        .filter(|&d| d == expected)
        .unwrap_or(expected);
    weekday_name(day).to_string()
}

impl Widget for WeatherWidget {
    fn id(&self) -> &'static str {
        "com.deskkit.weather"
    }

    fn on_init(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_config_changed(&mut self, config: &str) -> Result<(), String> {
        self.apply_config(config);
        Ok(())
    }

    fn on_wakeup(&mut self, timestamp_ms: u64) -> bool {
        let today = |at| (self.data.as_ref()).and_then(|data| self.city_today(data, at));
        // 換日，或太陽、月亮已經移動到看得出來
        let new_day = self.clock_ms > 0
            && (today(self.clock_ms) != today(timestamp_ms)
                || self.sky_step(self.clock_ms) != self.sky_step(timestamp_ms));
        self.clock_ms = timestamp_ms;
        // 城市當地換日：「今天」與各天的星期都要重畫
        let note_changed = self.refresh.observe(timestamp_ms) || new_day;
        let shown = self.sync_state();
        if self.last_request_ms == 0 && self.sync_requested {
            // 時鐘建立前發出的請求：補蓋請求時間，逾時看門狗才有效
            self.last_request_ms = timestamp_ms;
            let _ = host_request_wakeup(self.next_wakeup(timestamp_ms));
            return note_changed;
        }
        let since_request = timestamp_ms.saturating_sub(self.last_request_ms);
        if self.sync_requested && since_request > SYNC_TIMEOUT_MS {
            // 宿主未回應（離線、逾時或請求遭節流）：標記失敗，保留既有資料
            self.sync_requested = false;
            self.last_failed = true;
        }
        // 週期性同步：一般每 15 分鐘、失敗後每 5 分鐘重發請求；
        // 首次啟動（`last_request_ms == 0`）立即同步，維持原有行為
        if !self.sync_requested && since_request >= self.retry_interval_ms() {
            self.trigger_sync();
            self.last_request_ms = timestamp_ms;
        }
        let _ = host_request_wakeup(self.next_wakeup(timestamp_ms));
        // 僅在顯示的狀態真的改變時重繪，不提高重繪頻率
        note_changed || self.sync_state() != shown
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "sync_weather" => {
                if self.refresh.request() {
                    self.trigger_sync();
                }
                true
            }
            "toggle_unit" => {
                self.unit = match self.unit {
                    TempUnit::Celsius => TempUnit::Fahrenheit,
                    TempUnit::Fahrenheit => TempUnit::Celsius,
                };
                true
            }
            "cycle_style" => {
                self.style = match self.style {
                    WeatherStyle::Standard => WeatherStyle::Minimal,
                    WeatherStyle::Minimal => WeatherStyle::Metrics,
                    WeatherStyle::Metrics => WeatherStyle::SunArc,
                    WeatherStyle::SunArc => WeatherStyle::Moon,
                    WeatherStyle::Moon => WeatherStyle::Standard,
                };
                true
            }
            _ => false,
        }
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<FlatUiNode> {
        let mut nodes = self.on_render(ctx).to_flat_nodes();
        // 直欄與橫列一律維持內容大小，剩餘空間只交給 `Spacer` 與指定份數（`with_flex_share`）的節點。
        // 例外是橫列中的直欄（文字欄）：取得其餘寬度；包住主氣溫圖示的直欄仍維持圖示寬度。
        let row_ids: Vec<u32> = nodes
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::HStack))
            .map(|n| n.id)
            .collect();
        let icon_wrappers: Vec<u32> = nodes
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::Image { .. }))
            .filter_map(|n| n.parent)
            .collect();
        for node in &mut nodes {
            let fills_row = match node.kind {
                FlatNodeKind::HStack => false,
                FlatNodeKind::VStack => {
                    node.parent.is_some_and(|p| row_ids.contains(&p))
                        && !icon_wrappers.contains(&node.id)
                }
                _ => continue,
            };
            if !fills_row && !node.style.flex_basis_zero {
                node.style.flex_grow = 0.0;
            }
        }
        // 圖示沒有文字：朗讀天氣描述
        if let Some((_, desc, _)) = self.data.as_ref().and_then(Self::sky_now) {
            for node in &mut nodes {
                if matches!(node.kind, FlatNodeKind::Image { .. }) {
                    node.accessible_label = Some(desc.to_string());
                }
            }
        }
        for node in &mut nodes {
            if let FlatNodeKind::Image { asset_id, .. } = &node.kind {
                if let Some(label) = sky::picture_label(asset_id) {
                    node.accessible_label = Some(label);
                }
            }
        }
        nodes
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        if self.style == WeatherStyle::Moon {
            return self.render_moon(ctx.size, ctx.timestamp_ms);
        }
        let fresh = (self.data.as_ref()).and_then(|d| d.without_past_days(ctx.timestamp_ms));
        let data = fresh.as_ref().or(self.data.as_ref());
        if self.style == WeatherStyle::SunArc {
            return self
                .render_sun(ctx.size, data, ctx.timestamp_ms)
                .unwrap_or_else(|| self.render_empty(ctx.size));
        }
        let Some(data) = data else {
            return self.render_empty(ctx.size);
        };
        match ctx.size {
            WidgetSize::Narrow1x2 => self.render_narrow(data),
            WidgetSize::Short2x1 => self.render_short(data),
            WidgetSize::Small2x2 => self.render_small(data),
            WidgetSize::Medium4x2 => self.render_medium(data, ctx.timestamp_ms),
            WidgetSize::Tall2x4 => self.render_tall(data, ctx.timestamp_ms),
            WidgetSize::Large4x4 => self.render_large(data, ctx.timestamp_ms),
            WidgetSize::XLarge6x4 => self.render_wide(data, ctx.timestamp_ms),
        }
    }
}

deskkit_sdk::export_widget!(WeatherWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::ThemeMode;

    use super::*;

    /// 3 天即時資料（一般渲染斷言用）：目前 21°、晴朗，今天最高 24° 最低 15°。
    const LIVE_WIRE_3D: &str = "東京|21|20|54|16|0|24|15|今天,0,24,15;05/02,2,22,14;05/03,61,18,13";
    /// 5 天即時資料（今天起第 5 天，含 WMO 3 陰天供 `[cloud]` 斷言）。
    const LIVE_WIRE_5D: &str = "東京|21|20|54|16|0|24|15|今天,0,24,15;12/19,2,22,14;12/20,61,18,13;12/21,3,27,21;12/22,1,29,22";

    /// 帶有即時資料的小工具（5 日預報）。
    fn live_widget() -> WeatherWidget {
        let mut w = WeatherWidget::default();
        w.on_init(&format!("weather_live_state = {LIVE_WIRE_5D}"))
            .expect("init");
        w
    }

    /// 取得卡面上所有文字節點內容（版面順序）。
    fn flat_texts(flat: &[FlatUiNode]) -> Vec<String> {
        flat.iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Text { content, .. } => Some(content.clone()),
                _ => None,
            })
            .collect()
    }

    fn assert_inline_icons(wide: &[FlatUiNode], medium: &[FlatUiNode]) {
        // 主氣溫旁為 32 DIP 天氣圖示（圖片節點 `@32`、天氣語意色），全卡只有這一個圖片節點；
        // 包在不伸展的直欄內，與數字視覺中心置中
        assert!(wide.iter().any(|n| {
            matches!(n.kind, FlatNodeKind::VStack)
                && n.style.flex_grow.abs() < 0.01
                && wide
                    .iter()
                    .any(|c| c.parent == Some(n.id) && matches!(c.kind, FlatNodeKind::Image { .. }))
        }));
        let images: Vec<&str> = wide
            .iter()
            .filter_map(|n| match &n.kind {
                FlatNodeKind::Image { asset_id, .. } => Some(asset_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(images, ["icon:sun:warning:plain@32"]);
        // 4x2 與 6x4：預報圖示一律字級 16（行內圖示方框約 18 DIP）；
        // 4x2 左欄另有一個與天氣描述同字級（13）的目前天氣圖示，不屬於預報列
        let forecast_medium: Vec<FlatUiNode> = medium
            .iter()
            .filter(|n| {
                !matches!(&n.kind, FlatNodeKind::Text { size, .. } if (*size - FONT_BODY_MIN_DIP).abs() < 0.01)
            })
            .cloned()
            .collect();
        for flat in [wide, forecast_medium.as_slice()] {
            let sizes: Vec<f32> = flat
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::Text { content, size, .. }
                        if content.starts_with('[')
                            && content.ends_with(']')
                            && ![
                                "[thermometer]",
                                "[drop]",
                                "[umbrella]",
                                "[breeze]",
                                "[moon]",
                            ]
                            .contains(&content.as_str()) =>
                    {
                        Some(*size)
                    }
                    _ => None,
                })
                .collect();
            // 測試資料共 3 天：4x2 預報自明天起只剩 2 列
            assert!(sizes.len() >= 2, "{sizes:?}");
            assert!(
                sizes
                    .iter()
                    .all(|s| (s - FORECAST_ICON_SIZE).abs() < 0.01 && (s * 1.12 - 18.0).abs() < 0.2),
                "{sizes:?}"
            );
        }
    }

    /// 2x2：標題列左為城市、右為更新按鈕；天氣圖示在主氣溫右側，其下只有描述與高低溫。
    fn assert_small_header(small: &[FlatUiNode]) {
        assert!(matches!(small[1].kind, FlatNodeKind::HStack));
        assert!(matches!(
            &small[2].kind,
            FlatNodeKind::Text { content, size, .. }
                if content == "東京" && (*size - 13.0).abs() < 0.01
        ));
        let last = small.iter().rev().find(|n| n.parent == Some(small[1].id));
        assert!(last.is_some_and(|n| matches!(n.kind, FlatNodeKind::Button { .. })));
        assert!(small.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Image { asset_id, .. } if asset_id == "icon:sun:warning:plain@36"
        ) && n.accessible_label.as_deref() == Some("晴朗")));
        assert_eq!(
            flat_texts(small),
            ["東京", "21°", "晴朗", "最高 24°  最低 15°"]
        );
    }

    /// 4x4 / 6x4 的預報清單皆使用 `RangeBar` 溫度區間條並與卡片底緣對齊。
    fn assert_bottom_anchored(large: &[FlatUiNode], wide: &[FlatUiNode]) {
        // 4x4：預報清單是根直欄最後一個子節點，取得其餘高度
        let forecast = large.iter().rev().find(|n| n.parent == Some(0));
        assert!(
            forecast
                .is_some_and(|n| matches!(n.kind, FlatNodeKind::VStack) && n.style.flex_grow > 0.0)
        );
        // 4x4 / 6x4 的每一列預報都含 RangeBar
        assert!(
            large
                .iter()
                .any(|n| matches!(n.kind, FlatNodeKind::RangeBar { .. }))
        );
        assert!(
            wide.iter()
                .any(|n| matches!(n.kind, FlatNodeKind::RangeBar { .. }))
        );
        // 6x4：根橫列是左欄、垂直分隔線與右欄
        assert!(matches!(wide[0].kind, FlatNodeKind::HStack));
        assert_eq!(
            wide.iter()
                .filter(|n| n.parent == Some(0) && matches!(n.kind, FlatNodeKind::VStack))
                .count(),
            2
        );
        assert!(
            wide.iter().any(|n| n.parent == Some(0)
                && matches!(n.kind, FlatNodeKind::Divider { vertical: true }))
        );
    }

    /// 4×4 與 6×4 都列出全部五天；明細只由設定決定，關閉後預報不變。
    #[test]
    fn large_cards_list_every_day_with_or_without_details() {
        let bars = |w: &WeatherWidget, size| {
            w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .iter()
                .filter(|n| matches!(n.kind, FlatNodeKind::RangeBar { .. }))
                .count()
        };
        let mut w = live_widget();
        for details in [true, false] {
            assert!(
                w.on_config_changed(&format!("show_details = {details}"))
                    .is_ok()
            );
            for size in LARGE_SIZES {
                assert_eq!(bars(&w, size), 5, "{size:?}");
                let shown = flat_texts(&w.on_render_flat(&FrameContext::for_size(
                    size,
                    ThemeMode::Dark,
                    1.0,
                )));
                assert_eq!(shown.contains(&"風速".to_string()), details, "{size:?}");
            }
        }
    }

    const LARGE_SIZES: [WidgetSize; 2] = [WidgetSize::Large4x4, WidgetSize::XLarge6x4];

    /// 宿主提供全部欄位時的資料：十天、26 小時，從 2026-12-18 08:00（台北）起。
    fn full_wire() -> String {
        let days: Vec<String> = (18..28)
            .map(|d| {
                let label = if d == 18 {
                    "今天".to_string()
                } else {
                    format!("12/{d}")
                };
                format!("{label},2,{},{},40,398,1028,6,42,24,38", d + 11, d + 3)
            })
            .collect();
        let hours: Vec<String> = (0..26)
            .map(|h| format!("{},{},3", 260 + h % 5 * 8, h * 3))
            .collect();
        format!(
            "台北|26|28|66|14|2|29|21|{}|1013,31,45,16000|{},480|{}",
            days.join(";"),
            dec_18() * 1_440,
            hours.join(";")
        )
    }

    /// 2026-12-18 08:00（台北）的畫面。
    fn morning(w: &WeatherWidget, size: WidgetSize) -> Vec<FlatUiNode> {
        let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        ctx.timestamp_ms = u64::try_from(dec_18() * 86_400_000).unwrap_or(0);
        w.on_render_flat(&ctx)
    }

    /// 大尺寸要比 4×2 多出許多內容，每種樣式的編排也不同（曲線、區間條、數值格）。
    #[test]
    fn large_cards_carry_much_more_than_the_medium_ones() {
        let wire = full_wire();
        for style in ["standard", "minimal", "metrics"] {
            let card = styled(style, &wire);
            let facts = |size| {
                flat_texts(&morning(&card, size))
                    .iter()
                    .filter(|t| t.contains(|c: char| c.is_ascii_digit()))
                    .count()
            };
            let (medium, large, largest) = (
                facts(WidgetSize::Medium4x2),
                facts(WidgetSize::Large4x4),
                facts(WidgetSize::XLarge6x4),
            );
            assert!(large >= medium * 2, "{style}: {medium} → {large}");
            assert!(largest > large, "{style}: {large} → {largest}");
        }
        let charts = |style: &str, size| {
            let nodes = morning(&styled(style, &wire), size);
            let count = |f: fn(&FlatNodeKind) -> bool| nodes.iter().filter(|n| f(&n.kind)).count();
            (
                count(|k| matches!(k, FlatNodeKind::Sparkline { .. })),
                count(|k| matches!(k, FlatNodeKind::RangeBar { .. })),
            )
        };
        assert_eq!(charts("standard", WidgetSize::Large4x4), (0, 6));
        assert_eq!(charts("minimal", WidgetSize::Large4x4), (1, 0));
        assert_eq!(charts("metrics", WidgetSize::Large4x4), (0, 0));
        assert_eq!(charts("standard", WidgetSize::XLarge6x4), (1, 10));
        assert_eq!(charts("minimal", WidgetSize::XLarge6x4), (2, 0));
        assert_eq!(charts("metrics", WidgetSize::XLarge6x4), (2, 0));
    }

    /// 逐時預報從現在這個小時開始，時刻是該城市的當地時間；過去的小時不再列出。
    #[test]
    fn hourly_forecast_starts_at_the_current_hour() {
        let w = styled("standard", &full_wire());
        let labels_on = |size, minutes: i64| -> Vec<String> {
            let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            ctx.timestamp_ms = u64::try_from(dec_18() * 86_400_000 + minutes * 60_000).unwrap_or(0);
            flat_texts(&w.on_render_flat(&ctx))
                .into_iter()
                .filter(|t| t == "現在" || t.ends_with(" 時"))
                .collect()
        };
        let labels = |minutes| labels_on(WidgetSize::Large4x4, minutes);
        for size in LARGE_SIZES {
            assert_eq!(
                labels_on(size, 0),
                ["現在", "10 時", "12 時", "14 時", "16 時", "18 時"]
            );
        }
        assert_eq!(
            labels(179),
            ["現在", "12 時", "14 時", "16 時", "18 時", "20 時"]
        );
        // 只剩幾個小時（很久沒有更新）：整區不顯示，不拿過去的時段充數
        assert_eq!(labels(20 * 60), [] as [&str; 0]);
        assert!(labels(-24 * 60).len() == 6, "時鐘比資料早時從第一筆開始");
        // 損壞的逐時欄位不影響其他資料
        for bad in ["x|1,2,3", "1,2|", "1,99999|20,1,1", "1,2|a,b,c", "|"] {
            let wire = format!("{RAINY_WIRE}|,,,|{bad}");
            let w = styled("standard", &wire);
            assert_eq!(w.sync_state(), SyncState::Ready);
            assert!(w.data.as_ref().is_some_and(|d| d.hours.is_none()), "{bad}");
        }
    }

    /// 夜間不畫太陽：目前依宿主的日夜旗標，之後的時段依日出日落。
    #[test]
    fn nights_have_no_sun() {
        let wire = full_wire().replace("|1013,31,45,16000|", "|1013,31,45,16000,0|");
        let clear = wire.replace(",3;", ",0;").replacen("|14|2|", "|14|0|", 1);
        let nodes = morning(&styled("minimal", &clear), WidgetSize::Large4x4);
        let image = nodes.iter().find_map(|n| match &n.kind {
            FlatNodeKind::Image { asset_id, .. } => Some(asset_id.clone()),
            _ => None,
        });
        assert_eq!(image.as_deref(), Some("icon:moon:primary:plain@24"));
        // 每四小時一格：8（現在，宿主說是夜間）、12、16、20、0、4、8 時
        let icons: Vec<String> = flat_texts(&nodes)
            .into_iter()
            .filter(|t| t == "[sun]" || t == "[moon]")
            .collect();
        assert_eq!(
            icons,
            [
                "[moon]", "[sun]", "[sun]", "[moon]", "[moon]", "[moon]", "[sun]"
            ]
        );
    }

    /// 24 小時都不會下雨時寫一行說明，不畫一條貼底的線。
    #[test]
    fn a_dry_day_says_so_instead_of_drawing_a_flat_line() {
        let wire = full_wire();
        let (head, hours) = wire.rsplit_once('|').expect("hours");
        let dry: Vec<String> = hours.split(';').map(|_| "200,0,0".to_string()).collect();
        let w = styled("minimal", &format!("{head}|{}", dry.join(";")));
        for size in LARGE_SIZES {
            let nodes = morning(&w, size);
            let charts = nodes
                .iter()
                .filter(|n| matches!(n.kind, FlatNodeKind::Sparkline { .. }))
                .count();
            assert_eq!(charts, 1, "{size:?}");
            assert!(flat_texts(&nodes).contains(&"24 小時內的降雨機率都是 0%".to_string()));
        }
    }

    const RAINY_WIRE: &str = "台北|26|28|66|14|2|29|21|今天,2,29,21,20;12/19,0,31,22,0;\
         12/20,61,25,20,85;12/21,3,27,21,35;12/22,1,29,22,10";

    /// 說明只由收到的數值換算：露點、風級、風向與紫外線等級。
    #[test]
    fn notes_are_computed_from_the_received_values() {
        assert_eq!(large::dew_point_c(26, 66), Some(19));
        assert_eq!(large::dew_point_c(-28, 78), Some(-31));
        assert_eq!(large::dew_point_c(20, 100), Some(20));
        assert_eq!(large::dew_point_c(20, 0), None);
        for (kmh, text) in [
            (0, "0 級無風"),
            (14, "3 級微風"),
            (19, "3 級微風"),
            (20, "4 級和風"),
            (117, "11 級暴風"),
            (118, "12 級颶風"),
        ] {
            assert_eq!(large::wind_level(kmh), text);
        }
        for (degrees, text) in [
            (0, "北風"),
            (22, "北風"),
            (23, "東北風"),
            (180, "南風"),
            (337, "西北風"),
            (338, "北風"),
        ] {
            assert_eq!(large::wind_direction(degrees), text, "{degrees}");
        }
        for (index, text) in [
            (0, "低量"),
            (3, "中量"),
            (7, "高量"),
            (8, "過量"),
            (11, "危險"),
        ] {
            assert_eq!(large::uv_level(index), text);
        }
        let shown = |config: &str| {
            let mut w = styled("metrics", &full_wire());
            assert!(w.on_config_changed(config).is_ok());
            flat_texts(&morning(&w, WidgetSize::XLarge6x4))
        };
        let texts = shown("");
        for expected in [
            "體感 28°",
            "露點 19°",
            "雨量 4.2 mm",
            "東北風 陣風 31",
            "高量",
            "17:08",
            "日出 6:38",
            "1013",
            "能見度 16 km",
        ] {
            assert!(
                texts.contains(&expected.to_string()),
                "{expected} {texts:?}"
            );
        }
        let texts = shown("unit = fahrenheit");
        assert!(texts.contains(&"露點 66°".to_string()), "{texts:?}");
    }

    /// 2026-12-18（週五）的當地天數。
    fn dec_18() -> i64 {
        days_from_civil(2026, 12, 18)
    }

    #[test]
    fn month_day_labels_resolve_to_the_nearest_day_on_or_after_today() {
        let today = dec_18();
        assert_eq!(label_epoch_day("12/18", today), Some(today));
        assert_eq!(label_epoch_day("12/19", today), Some(today + 1));
        // 跨年：12 月底看到的 01/02 是明年，不是今年年初
        assert_eq!(
            label_epoch_day("01/02", today),
            Some(days_from_civil(2027, 1, 2))
        );
        assert_eq!(
            label_epoch_day("1-2", today),
            Some(days_from_civil(2027, 1, 2))
        );
        // 已過去的 12/10 解析為明年，因此與「今天 + i」不符
        assert_eq!(
            label_epoch_day("12/10", today),
            Some(days_from_civil(2027, 12, 10))
        );
        // 平年沒有 2/29：取最近的閏年
        assert_eq!(
            label_epoch_day("02/29", today),
            Some(days_from_civil(2028, 2, 29))
        );
        assert_eq!(
            label_epoch_day("2026-12-20", today),
            Some(days_from_civil(2026, 12, 20))
        );
        assert_eq!(label_epoch_day("13/01", today), None);
        assert_eq!(label_epoch_day("明天", today), None);
    }

    #[test]
    fn forecast_rows_follow_today_plus_index() {
        let today = Some(dec_18());
        // 正常資料：今天、週六、週日、週一
        let labels: Vec<String> = ["今天", "12/19", "12/20", "12/21"]
            .iter()
            .enumerate()
            .map(|(i, l)| forecast_day_label(i, l, today))
            .collect();
        assert_eq!(labels, vec!["今天", "週六", "週日", "週一"]);
        // 示範資料日期與今天不連續（停在 12/10 那週）：仍以今天 + i 推算，週五之後是週六
        let stale: Vec<String> = ["今天", "12/12", "12/13", "週四", "明天"]
            .iter()
            .enumerate()
            .map(|(i, l)| forecast_day_label(i, l, today))
            .collect();
        assert_eq!(stale, vec!["今天", "週六", "週日", "週一", "週二"]);
        // 跨年：12/30（週三）起的預報
        let new_year = Some(days_from_civil(2026, 12, 30));
        let across: Vec<String> = ["今天", "12/31", "01/01", "01/02"]
            .iter()
            .enumerate()
            .map(|(i, l)| forecast_day_label(i, l, new_year))
            .collect();
        assert_eq!(across, vec!["今天", "週四", "週五", "週六"]);
        // 時間戳未知：退回標籤本身（完整日期仍換算星期）
        assert_eq!(forecast_day_label(1, "2026-12-19", None), "週六");
        assert_eq!(forecast_day_label(1, "明天", None), "明天");
    }

    /// 4×2：左側摘要已有今天的最高／最低溫，右側預報自明天起列出 4 天；4×4 / 6×4 仍自今天起。
    #[test]
    fn medium_forecast_starts_tomorrow() {
        let w = live_widget();
        assert_eq!(
            labels_of(&w, WidgetSize::Medium4x2),
            ["週六", "週日", "週一", "週二"]
        );
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            assert_eq!(
                labels_of(&w, size).first().map(String::as_str),
                Some("今天")
            );
        }
        // 只有今天一天的資料：仍列今天，右欄不留白
        let mut single = live_widget();
        if let Some(data) = single.data.as_mut() {
            data.daily.truncate(1);
        }
        assert_eq!(labels_of(&single, WidgetSize::Medium4x2), ["今天"]);
    }

    /// 卡面上「今天」與星期標籤（依版面順序），時間為 2026-12-18（週五）台北。
    fn labels_of(w: &WeatherWidget, size: WidgetSize) -> Vec<String> {
        let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        ctx.timestamp_ms = u64::try_from(dec_18() * 86_400_000).unwrap_or(0);
        w.on_render_flat(&ctx)
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Text { content, .. }
                    if content == "今天"
                        || (content.starts_with('週') && content.chars().count() == 2) =>
                {
                    Some(content)
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn today_follows_host_timezone() {
        // 2026-12-17 20:00 UTC：台北已是 12/18，UTC-5 仍是 12/17
        let ms = u64::try_from(dec_18() * 86_400_000 - 4 * 3_600_000).unwrap_or(0);
        assert_eq!(local_today(ms, 480), Some(dec_18()));
        assert_eq!(local_today(ms, -300), Some(dec_18() - 1));
        assert_eq!(local_today(0, 480), None);
        let mut w = live_widget();
        assert!(w.on_init("host_tz_offset_min=-300").is_ok());
        assert_eq!(w.local_offset_minutes, -300);
        let mut ctx = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        ctx.timestamp_ms = ms;
        let texts: Vec<String> = w
            .on_render_flat(&ctx)
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Text { content, .. } => Some(content),
                _ => None,
            })
            .collect();
        // 12/17 為週四：即時資料的 12/19、12/20 欄位改顯示週五、週六
        assert!(texts.contains(&"週五".to_string()), "{texts:?}");
        assert!(texts.contains(&"週六".to_string()), "{texts:?}");
        assert!(!texts.contains(&"明天".to_string()), "{texts:?}");
    }

    /// 「今天」依城市的時區，不依電腦的時區；當地換日後，還沒收到新資料也不把昨天寫成今天。
    #[test]
    fn days_follow_the_city_not_the_computer() {
        // 紐約 12/18 08:00（UTC-5）起的資料；電腦在台北
        let day = u64::try_from(dec_18()).unwrap_or(0) * 1_440;
        let hours = vec!["50,10,0"; 48].join(";");
        let wire = format!(
            "紐約|5|3|54|16|0|9|1|今天,0,9,1,10,430,990,2,0;12/19,2,8,0,20,431,991,3,0;\
             12/20,61,7,-1,30,432,992,1,0;12/21,3,6,-2,40,433,993,1,0|1013,20,90,9000,1|{},-300|{hours}",
            day + 13 * 60
        );
        let mut w = WeatherWidget::default();
        w.on_init(&format!(
            "host_tz_offset_min=480\nweather_live_state = {wire}"
        ))
        .expect("init");
        let shown = |w: &WeatherWidget, size, minute: u64| {
            let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            ctx.timestamp_ms = minute * 60_000;
            flat_texts(&w.on_render_flat(&ctx))
        };
        let has = |texts: &[String], text: &str| texts.iter().any(|t| t.contains(text));
        // 紐約 12/18（週五）12:00＝台北 12/19 01:00
        let friday = day + 17 * 60;
        let texts = shown(&w, WidgetSize::Large4x4, friday);
        for label in ["今天", "週六", "週日", "週一"] {
            assert!(has(&texts, label), "{label} {texts:?}");
        }
        assert!(!has(&texts, "週二"), "{texts:?}");
        // 紐約 12/19 00:30：週五的資料不再是今天，日落與高低溫改為 12/19 的
        let saturday = day + 1_440 + 5 * 60 + 30;
        let texts = shown(&w, WidgetSize::Large4x4, saturday);
        assert!(!has(&texts, "週六"), "{texts:?}");
        for label in ["今天", "週日", "週一"] {
            assert!(has(&texts, label), "{label} {texts:?}");
        }
        let fresh = w
            .data
            .as_ref()
            .and_then(|d| d.without_past_days(saturday * 60_000));
        let fresh = fresh.expect("past days are dropped");
        assert_eq!((fresh.today_high_c, fresh.today_low_c), (Some(8), Some(0)));
        assert_eq!(fresh.daily[0].sun, Some((431, 991)));
        assert_eq!(fresh.rain_today(), Some(20));
        // 換日時重畫一次
        w.on_wakeup((saturday - 31) * 60_000);
        assert!(!w.on_wakeup((saturday - 31) * 60_000 + 1_000));
        assert!(w.on_wakeup((saturday - 30) * 60_000));
    }

    #[test]
    fn parses_live_state_and_renders_all_sizes() {
        let mut w = WeatherWidget::default();
        w.on_init(
            "city = 東京\nunit = celsius\ndisplay_style = standard\nweather_live_state = 東京|21|20|54|16|0|24|15|今天,0,24,15;05/02,2,22,14;05/03,61,18,13",
        )
        .expect("init");
        assert!(w.data.is_some());
        assert!(!w.last_failed);
        assert_eq!(w.data.as_ref().map(|d| d.city.as_str()), Some("東京"));
        assert_eq!(w.data.as_ref().map(|d| d.temp_c), Some(21));

        for size in ALL_SIZES {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.5);
            let flat = w.on_render_flat(&ctx);
            assert!(!flat.is_empty(), "size {size:?} must render nodes");
        }

        // 2026-12-10 08:00 台北（週四）
        let now_ms = 1_796_860_800_000_u64;

        let texts_and_bars = |w: &WeatherWidget, size: WidgetSize| {
            let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.5);
            ctx.timestamp_ms = now_ms;
            w.on_render_flat(&ctx)
        };
        for size in [
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let flat = texts_and_bars(&w, size);
            // 預報以星期顯示，不出現「05/02」日期字串
            assert!(!flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::Text { content, .. } if content.contains("05/0")
            )));
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                FlatNodeKind::Text { content, .. } if content.starts_with('週')
            )));
            // 溫度區間、濕度與風速皆為純數字，不使用進度條
            assert!(
                !flat
                    .iter()
                    .any(|n| matches!(&n.kind, FlatNodeKind::ProgressBar { .. }))
            );
        }
        assert_small_header(&texts_and_bars(&w, WidgetSize::Small2x2));
        // 6x4：預報列改用 RangeBar（不再在列內留 Spacer 空白峽谷）
        let wide = texts_and_bars(&w, WidgetSize::XLarge6x4);
        assert_eq!(
            wide.iter()
                .filter(|n| matches!(n.kind, FlatNodeKind::RangeBar { .. }))
                .count(),
            3
        );
        // 6x4 右欄第一列是小標與更新按鈕（與左上城市標題同列，不留頂端空白）
        let caption_row = wide
            .iter()
            .find(
                |n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "3 日預報"),
            )
            .and_then(|n| n.parent);
        assert!(
            wide.iter()
                .any(|n| n.parent == caption_row && matches!(n.kind, FlatNodeKind::Button { .. }))
        );
        assert_inline_icons(&wide, &texts_and_bars(&w, WidgetSize::Medium4x2));
        // 4x4：體感與濕度在現況旁邊，次要文字字級
        let large = texts_and_bars(&w, WidgetSize::Large4x4);
        assert_bottom_anchored(&large, &wide);
        assert!(large.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, size, .. }
                if content == "體感 20°" && (*size - FONT_SECONDARY_MIN_DIP).abs() < 0.01
        )));
        assert!(large.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, size, .. }
                if content == "54%" && (*size - FONT_SECONDARY_MIN_DIP).abs() < 0.01
        )));
        assert!(wide.iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, size, .. }
                if content == "[sun]" && (*size - FORECAST_ICON_SIZE).abs() < 0.01
        )));

        assert!(w.on_action("toggle_unit"));
        assert_eq!(w.format_temp(20), "68°");
        assert!(w.on_action("cycle_style"));
    }

    /// 華氏換算對負溫採最近整數取捨（floor 語意），不朝零截斷：
    /// −50°C→−58°、−40°C→−40°、−10°C→14°、−5°C→23°、−3°C→27°、−1°C→30°、
    /// 0°C→32°、1°C→34°、21°C→70°。
    #[test]
    fn fahrenheit_negative_temps_round_correctly() {
        let mut w = WeatherWidget::default();
        w.on_init("unit = fahrenheit").expect("init");
        for (celsius, expected) in [
            (-50, -58),
            (-40, -40),
            (-10, 14),
            (-5, 23),
            (-3, 27),
            (-1, 30),
            (0, 32),
            (1, 34),
            (21, 70),
        ] {
            assert_eq!(
                w.format_temp(celsius),
                format!("{expected}°"),
                "{celsius}°C"
            );
        }
    }

    /// 宿主重推完整設定（管理中心變更、時區變更）且 wire 內容相同、尚無待回應請求時：
    /// 不重新解析——「已過期」標記與 5 分鐘重試節奏保留；
    /// 有待回應請求時照常解析（視為同步回應）。
    #[test]
    fn config_repush_with_same_wire_preserves_failure_state() {
        let mut w = live_widget();
        assert_eq!(w.sync_state(), SyncState::Ready);

        // 一次同步失敗（畸形 wire）：保留資料並標記「已過期」
        assert!(
            w.on_config_changed("weather_live_state = 東京|21|20")
                .is_ok()
        );
        assert_eq!(w.sync_state(), SyncState::Stale);
        assert_eq!(w.retry_interval_ms(), RETRY_INTERVAL_MS);

        // 宿主重推完整設定（含相同 wire、無待回應請求）：失敗態不被清除
        assert!(
            w.on_config_changed("city = 東京\nunit = celsius\nweather_live_state = 東京|21|20")
                .is_ok()
        );
        assert!(w.last_failed, "相同 wire 的重推不得清除失敗標記");
        assert_eq!(w.sync_state(), SyncState::Stale);
        assert_eq!(w.retry_interval_ms(), RETRY_INTERVAL_MS);

        // 有待回應請求時，即使 wire 與上次相同也照常解析（視為同步回應）
        w.trigger_sync();
        assert!(w.sync_requested);
        assert!(
            w.on_config_changed(&format!("weather_live_state = {LIVE_WIRE_3D}"))
                .is_ok()
        );
        assert!(!w.last_failed, "同步回應應清除失敗標記");
        assert_eq!(w.sync_state(), SyncState::Ready);
        assert!(!w.sync_requested);

        // 再次同步：相同 wire 在待回應狀態下仍被解析（回應內容可能恰好相同）
        w.trigger_sync();
        assert!(w.sync_requested);
        assert!(
            w.on_config_changed(&format!("weather_live_state = {LIVE_WIRE_3D}"))
                .is_ok()
        );
        assert!(!w.sync_requested, "待回應中的相同 wire 應被解析");
        assert_eq!(w.sync_state(), SyncState::Ready);
    }

    /// 沒有資料時每個尺寸與樣式都只有城市、灰色圖示與說明：沒有數字、圖表、空軌道或分隔線。
    #[test]
    fn empty_cards_show_the_city_and_one_message() {
        let mut updating = WeatherWidget::default();
        assert_eq!(updating.sync_state(), SyncState::NoData);
        assert!(updating.on_wakeup(1_800_000_000_000), "開始更新要重繪");
        assert_eq!(updating.sync_state(), SyncState::Updating);
        let mut failed = WeatherWidget::default();
        failed.parse_live_state("台北|");
        let cases = [
            (WeatherWidget::default(), "還沒有天氣資料", "沒有資料"),
            (updating, "更新中…", "更新中…"),
            (failed, "無法取得天氣", "無法更新"),
        ];
        for (mut w, message, short) in cases {
            for style in ["standard", "minimal", "metrics"] {
                assert!(
                    w.on_config_changed(&format!("display_style = {style}"))
                        .is_ok()
                );
                for size in ALL_SIZES {
                    let mut ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
                    ctx.timestamp_ms = 1_800_000_000_000;
                    let flat = w.on_render_flat(&ctx);
                    let texts = flat_texts(&flat);
                    let label = format!("{message} {style} {size:?}: {texts:?}");
                    // 1×2 只放得下四個字
                    let message = if size == WidgetSize::Narrow1x2 {
                        short
                    } else {
                        message
                    };
                    let joined = texts.concat();
                    assert_eq!(joined.matches(message).count(), 1, "{label}");
                    assert!(texts.contains(&"台北".to_string()), "{label}");
                    assert!(
                        !texts
                            .iter()
                            .any(|t| t.contains(|c: char| c.is_ascii_digit()) || t.contains("--")),
                        "{label}"
                    );
                    // 「取不到」和「還沒有資料」的圖示不同
                    let icon = |name: &str| {
                        flat.iter().any(|n| {
                            matches!(&n.kind, FlatNodeKind::Image { asset_id, .. }
                                if asset_id.starts_with(name))
                        })
                    };
                    assert_eq!(icon("icon:close:"), short == "無法更新", "{label}");
                    assert_eq!(icon("icon:thermometer:"), short == "沒有資料", "{label}");
                    for node in &flat {
                        match &node.kind {
                            FlatNodeKind::Image { asset_id, .. } => {
                                let gray = [":tertiary:", ":secondary:"];
                                assert!(gray.iter().any(|g| asset_id.contains(g)), "{label}");
                            }
                            other => assert!(
                                !matches!(
                                    other,
                                    FlatNodeKind::RangeBar { .. }
                                        | FlatNodeKind::ProgressBar { .. }
                                        | FlatNodeKind::Sparkline { .. }
                                        | FlatNodeKind::Divider { .. }
                                ),
                                "{label}"
                            ),
                        }
                    }
                }
            }
        }
    }

    /// 宿主表示沒有資料（預覽不連網）：清掉另一個城市的舊資料與等待中的請求，不會變成「更新失敗」。
    #[test]
    fn explicit_no_data_settles_instead_of_timing_out() {
        let mut w = live_widget();
        w.trigger_sync();
        assert!(w.on_config_changed("weather_live_state = none").is_ok());
        assert_eq!(w.sync_state(), SyncState::NoData);
        // 之後收到資料照常顯示，與先前相同的內容也一樣
        assert!(
            w.on_config_changed(&format!("weather_live_state = {LIVE_WIRE_5D}"))
                .is_ok()
        );
        assert_eq!(w.sync_state(), SyncState::Ready);
    }

    /// 今天有降雨機率、之後有幾天沒有。
    const GAPPY_RAIN_WIRE: &str = "台北|26|28|66|14|2|29|21|今天,2,29,21,35;12/19,0,31,22,0;\
         12/20,61,25,20,100;12/21,3,27,21;12/22,1,29,22,140";

    /// 降雨機率：0% 是真實數值；缺欄（舊版宿主）、空白與超出範圍的值都是未知。
    #[test]
    fn chance_of_rain_is_shown_on_every_size_above_the_smallest() {
        let mut w = WeatherWidget::default();
        assert!(
            w.on_init(&format!("weather_live_state = {GAPPY_RAIN_WIRE}"))
                .is_ok()
        );
        let rain: Vec<Option<u8>> = w
            .data
            .iter()
            .flat_map(|d| d.daily.iter().map(|day| day.rain_pct))
            .collect();
        assert_eq!(rain, [Some(35), Some(0), Some(100), None, None]);
        let texts = |w: &WeatherWidget, size| {
            flat_texts(&w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0)))
        };
        let count = |texts: &[String], text: &str| texts.iter().filter(|t| *t == text).count();
        // 每日一次；6×4 的明細再一次，4×4 不重複
        for (size, details) in [(WidgetSize::Large4x4, 0), (WidgetSize::XLarge6x4, 1)] {
            let shown = texts(&w, size);
            let today = shown.iter().filter(|t| t.ends_with("35%")).count();
            assert_eq!(today, 1 + details, "{size:?} {shown:?}");
            let named = shown.iter().filter(|t| t.starts_with("降雨機率")).count();
            assert_eq!(named, details, "{size:?}");
            assert!(count(&shown, "0%") == 1 && count(&shown, "100%") == 1);
            assert!(count(&shown, "--") >= 1, "{size:?} 未知不是 0%");
        }
        assert_eq!(count(&texts(&w, WidgetSize::Medium4x2), "100%"), 1);
        assert_eq!(count(&texts(&w, WidgetSize::Small2x2), "35%"), 0);
        // 關閉明細只影響明細
        assert!(w.on_config_changed("show_details = false").is_ok());
        let shown = texts(&w, WidgetSize::Large4x4);
        assert_eq!(count(&shown, "35%"), 1);
        // 極簡的 4×2 只有今天的一個數值；氣象指標的 4×2 沒有預報列，放在明細
        for (style, expected) in [("minimal", "降雨機率 35%"), ("metrics", "35%")] {
            assert!(
                w.on_config_changed(&format!("display_style = {style}"))
                    .is_ok()
            );
            let shown = texts(&w, WidgetSize::Medium4x2);
            assert_eq!(count(&shown, expected), 1, "{shown:?}");
        }
        assert!(w.on_config_changed("display_style = minimal").is_ok());
        for size in LARGE_SIZES {
            let shown = texts(&w, size);
            assert_eq!(count(&shown, "降雨機率 35%"), 1, "{size:?}");
        }
    }

    /// 2×2 以外每個尺寸與樣式都看得到今天的降雨機率；完全沒有這項資料時不留一排「--」。
    /// 低機率用次要色，不強調。
    #[test]
    fn every_larger_size_shows_todays_rain_chance() {
        let sizes = [
            WidgetSize::Medium4x2,
            WidgetSize::Tall2x4,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ];
        for style in ["standard", "minimal", "metrics"] {
            for size in sizes {
                let ctx = FrameContext::for_size(size, ThemeMode::Light, 1.0);
                let shown = |wire| flat_texts(&styled(style, wire).on_render_flat(&ctx));
                let with = shown(GAPPY_RAIN_WIRE);
                assert!(
                    with.iter().any(|t| t.contains("35%")),
                    "{style} {size:?} {with:?}"
                );
                let without = shown(LIVE_WIRE_5D);
                assert!(
                    !without
                        .iter()
                        .any(|t| t.contains(RAIN_LABEL) || t.contains("--") || t == "[umbrella]"),
                    "{style} {size:?} {without:?}"
                );
            }
        }
        let tone = |pct| match rain_cell(pct) {
            UiNode::Sized { node, .. } => match *node {
                UiNode::HStack { children, .. } => match children.last() {
                    Some(UiNode::Text { color, weight, .. }) => Some((*color, *weight)),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        assert_eq!(tone(Some(29)), Some((SemanticColor::Secondary, 500)));
        assert_eq!(tone(Some(30)), Some((SemanticColor::Water, 600)));
    }

    /// 詳細數值的格子各欄份數相同且不看內容，短數值與最長數值完全一樣
    /// （相同份數排出相同寬度由 `deskkit-render` 的排版測試把關）。
    #[test]
    fn large_metric_columns_share_the_width_equally() {
        for (size, columns) in [(WidgetSize::Large4x4, 3), (WidgetSize::XLarge6x4, 2)] {
            for wire in [
                "台北|5|5|7|3|0|9|1|今天,0,9,1,0".to_string(),
                "台北|-28|-41|100|128|95|-19|-34|今天,95,-19,-34,100".to_string(),
                full_wire(),
            ] {
                let nodes = morning(&styled("metrics", &wire), size);
                // 濕度圖示往上四層（名稱、靠左的一列、格子）就是整列
                let parent = |id: u32| nodes.iter().find(|n| n.id == id).and_then(|n| n.parent);
                let icon = nodes
                    .iter()
                    .find(|n| {
                        matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "[drop]")
                    })
                    .expect("濕度");
                let row = icon
                    .parent
                    .and_then(parent)
                    .and_then(parent)
                    .and_then(parent);
                let shares: Vec<(f32, bool)> = nodes
                    .iter()
                    .filter(|n| n.parent == row)
                    .map(|n| (n.style.flex_grow, n.style.flex_basis_zero))
                    .collect();
                assert_eq!(shares, vec![(1.0, true); columns], "{size:?} {wire}");
            }
        }
    }

    /// 明細各有一個圖示，每張卡片不重複，且是繪製端支援的名稱。
    #[test]
    fn details_have_one_icon_each() {
        let w = styled("metrics", GAPPY_RAIN_WIRE);
        for size in ALL_SIZES {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let shown = flat_texts(&w.on_render_flat(&ctx));
            for icon in ["[thermometer]", "[drop]", "[breeze]", "[umbrella]"] {
                // 2×2 高度只放得下三列；1×2 與 2×1 放不下「14 km/h」，2×1 只有兩列
                let left_out: &[&str] = match size {
                    WidgetSize::Small2x2 => &["[umbrella]"],
                    WidgetSize::Narrow1x2 => &["[breeze]"],
                    _ if size.is_slim() => &["[breeze]", "[drop]"],
                    _ => &[],
                };
                let expected = usize::from(!left_out.contains(&icon));
                let count = shown.iter().filter(|t| *t == icon).count();
                // 大尺寸的體感寫在現況旁邊，沒有圖示
                let expected = if icon == "[thermometer]" && LARGE_SIZES.contains(&size) {
                    0
                } else {
                    expected
                };
                assert_eq!(count, expected, "{size:?} {icon}");
            }
        }
    }

    /// 同步成功後：脫離等待狀態，所有尺寸顯示即時資料且不出現等待／過期文字。
    #[test]
    fn successful_sync_replaces_waiting_state() {
        let mut w = WeatherWidget::default();
        assert!(
            w.on_init(&format!("weather_live_state = {LIVE_WIRE_3D}"))
                .is_ok()
        );
        assert!(w.data.is_some());
        assert!(!w.last_failed);
        assert_eq!(w.sync_state(), SyncState::Ready);
        for size in ALL_SIZES {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let flat = w.on_render_flat(&ctx);
            let texts = flat_texts(&flat);
            assert!(texts.contains(&"21°".to_string()), "{size:?}");
            assert!(!texts.iter().any(|t| t == "更新中…"), "{texts:?}");
            assert!(!texts.iter().any(|t| t == "已過期"), "{texts:?}");
        }
    }

    /// 同步逾時未獲回應：標記失敗；無即時資料時所有尺寸顯示「無法取得天氣」；
    /// 已失敗後不重複 dirty，並依失敗間隔自動重試。
    #[test]
    fn sync_timeout_without_data_shows_error_state() {
        let mut w = WeatherWidget::default();
        let t0 = 1_800_000_000_000_u64; // 真實的 UNIX 毫秒時間戳
        // 首次喚醒：發出同步請求並蓋上請求時間
        assert!(w.on_wakeup(t0), "「還沒有天氣資料」換成「更新中…」");
        assert!(w.sync_requested);
        assert_eq!(w.last_request_ms, t0);

        // 宿主未回應：逾時窗口過後標記失敗（唯一一次 dirty）
        let t_timeout = t0 + SYNC_TIMEOUT_MS + 1;
        assert!(w.on_wakeup(t_timeout));
        assert!(w.last_failed && !w.sync_requested);
        assert_eq!(w.sync_state(), SyncState::Failed);
        for size in ALL_SIZES {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let flat = w.on_render_flat(&ctx);
            let texts = flat_texts(&flat);
            let message = if size == WidgetSize::Narrow1x2 {
                "無法更新"
            } else {
                "無法取得天氣"
            };
            assert!(texts.concat().contains(message), "{size:?}");
            assert!(
                size.is_slim() || texts.iter().any(|t| t.ends_with("稍後會自動重試")),
                "{size:?}"
            );
            assert!(!texts.iter().any(|t| t.contains("26°")), "{texts:?}");
        }

        // 已失敗：後續喚醒不重複 dirty
        assert!(!w.on_wakeup(t_timeout + 60_000));
        // 依失敗間隔（5 分鐘）重試
        let t_retry = t0 + RETRY_INTERVAL_MS + 1;
        assert!(!w.on_wakeup(t_retry));
        assert!(w.sync_requested, "失敗後應自動重試");
        assert_eq!(w.last_request_ms, t_retry);
    }

    /// 每分鐘最多醒來一次，而且不錯過逾時、重試與「立即更新」說明的收起；數小時內的行為
    /// 與每秒喚醒相同。
    #[test]
    fn asks_only_for_the_wakeups_it_needs() {
        let start = 1_800_000_000_250_u64;
        // 宿主一直沒有回應：逾時、每 5 分鐘重試、再逾時
        let run = |every_second: bool| {
            let mut w = WeatherWidget::default();
            let (mut now, mut wakes, mut seen) = (start, 0_u32, Vec::new());
            while now < start + 3 * 3_600_000 {
                let before = (w.sync_state(), w.last_request_ms);
                w.on_wakeup(now);
                wakes += 1;
                let after = (w.sync_state(), w.last_request_ms);
                if after != before {
                    seen.push((now / 1_000, after.0));
                }
                assert!(w.next_wakeup(now) > now);
                now = if every_second {
                    (now / 1_000 + 1) * 1_000
                } else {
                    w.next_wakeup(now).min(now + 60_000)
                };
            }
            (wakes, seen)
        };
        let (often, expected) = run(true);
        let (few, seen) = run(false);
        assert_eq!(seen, expected);
        assert!(often >= 10_800);
        // 三小時 180 分鐘，加上每次逾時一次
        assert!((180..=260).contains(&few), "{few}");
    }

    /// 卡片上的要求以真正送出的時間計逾時，不是上一次喚醒的時間。
    #[test]
    fn a_request_between_wakeups_gets_its_full_time() {
        let mut w = live_widget();
        let t0 = 1_800_000_000_000_u64;
        w.on_wakeup(t0);
        assert!(w.on_config_changed("city = 東京").is_ok());
        w.on_wakeup(t0 + 59_000);
        assert_eq!(w.last_request_ms, t0 + 59_000);
        w.on_wakeup(t0 + 59_000 + SYNC_TIMEOUT_MS);
        assert!(w.sync_requested && !w.last_failed);
        assert_eq!(
            w.next_wakeup(t0 + 61_000),
            t0 + 59_000 + SYNC_TIMEOUT_MS + 1_000
        );
    }

    /// 有即時資料但同步失敗：保留舊資料並標記「已過期」（警告色）；
    /// 重新同步成功後清除標記。
    #[test]
    fn failed_sync_with_live_data_keeps_data_and_marks_stale() {
        let mut w = live_widget();
        assert_eq!(w.sync_state(), SyncState::Ready);

        // 畸形 wire 資料：視為一次同步失敗（保留既有即時資料）
        assert!(
            w.on_config_changed("weather_live_state = 東京|21|20")
                .is_ok()
        );
        assert!(w.last_failed);
        assert!(w.data.is_some(), "舊資料必須保留");
        assert_eq!(w.data.as_ref().map(|d| d.temp_c), Some(21));
        assert_eq!(w.sync_state(), SyncState::Stale);

        for size in ALL_SIZES {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let flat = w.on_render_flat(&ctx);
            let texts = flat_texts(&flat);
            // 舊資料仍顯示
            assert!(texts.contains(&"21°".to_string()), "{size:?}");
            // 過期標記為警告語意色
            assert!(
                flat.iter().any(|n| matches!(
                    &n.kind,
                    FlatNodeKind::Text { content, color, .. }
                        if content == "已過期" && *color == SemanticColor::Warning
                )),
                "{size:?} {texts:?}"
            );
        }

        // 重新同步成功：清除過期標記
        assert!(
            w.on_config_changed(&format!("weather_live_state = {LIVE_WIRE_3D}"))
                .is_ok()
        );
        assert!(!w.last_failed);
        assert_eq!(w.sync_state(), SyncState::Ready);
        let ctx = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        let flat = w.on_render_flat(&ctx);
        assert!(!flat_texts(&flat).contains(&"已過期".to_string()));
    }

    /// 畸形 wire 資料（欄位不足／無法解析的溫度）：標記失敗並保留舊資料；
    /// 有效資料可恢復。
    #[test]
    fn malformed_live_state_marks_failure_and_valid_data_recovers() {
        let mut w = live_widget();
        // 欄位不足
        w.parse_live_state("東京|21|20|54");
        assert!(w.last_failed);
        assert!(w.data.is_some());
        // 無法解析的溫度欄位
        w.parse_live_state("東京|aa|20|54|16|0|24|15|今天,0,24,15");
        assert!(w.last_failed);
        assert_eq!(w.data.as_ref().map(|d| d.temp_c), Some(21));
        // 有效資料：清除失敗標記
        w.parse_live_state(LIVE_WIRE_3D);
        assert!(!w.last_failed);
        assert_eq!(w.data.as_ref().map(|d| d.temp_c), Some(21));
        assert_eq!(w.data.as_ref().map(|d| d.city.as_str()), Some("東京"));
    }

    const ALL_SIZES: [WidgetSize; 7] = WidgetSize::ALL;

    /// 三種樣式在 4×2 以上的內容不同：極簡沒有指標，氣象指標即使關閉明細也有。
    #[test]
    fn styles_differ_on_larger_cards() {
        for size in [
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let mut w = live_widget();
            let has_humidity = |w: &WeatherWidget| {
                flat_texts(&w.on_render_flat(&ctx))
                    .iter()
                    .any(|t| t == "54%")
            };
            assert!(
                w.on_config_changed("display_style = minimal\nshow_details = true")
                    .is_ok()
            );
            assert!(!has_humidity(&w), "{size:?}");
            assert!(
                w.on_config_changed("display_style = metrics\nshow_details = false")
                    .is_ok()
            );
            assert!(has_humidity(&w), "{size:?}");
        }
    }

    /// 任何尺寸與樣式的文字都不低於次要文字下限，預報列不低於內文下限。
    #[test]
    fn text_is_never_smaller_than_the_secondary_minimum() {
        for style in ["standard", "minimal", "metrics"] {
            let mut w = live_widget();
            assert!(
                w.on_config_changed(&format!("display_style = {style}"))
                    .is_ok()
            );
            for size in ALL_SIZES {
                let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
                for node in w.on_render_flat(&ctx) {
                    if let FlatNodeKind::Text { content, size, .. } = &node.kind {
                        assert!(*size >= FONT_SECONDARY_MIN_DIP, "{style} {content}: {size}");
                        if content.starts_with('週') {
                            assert!(*size >= FONT_BODY_MIN_DIP, "{style} {content}: {size}");
                        }
                    }
                }
            }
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
        let expected: [(&str, &str, &str, &[&str]); 4] = [
            ("city", "text", "台北", &[]),
            ("unit", "choice", "celsius", &["celsius", "fahrenheit"]),
            (
                "display_style",
                "choice",
                "standard",
                &["standard", "minimal", "metrics", "sun_arc", "moon_real"],
            ),
            ("show_details", "bool", "true", &[]),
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

    /// 無法解析的欄位顯示破折號：不補 65%、10 km/h、「多雲時晴」或以現在氣溫推估的高低溫。
    #[test]
    fn unparsable_fields_show_dashes_instead_of_invented_values() {
        let mut w = WeatherWidget::default();
        assert!(
            w.on_init(
                "weather_live_state = 台北|26||x|-|?||n/a|今天,1,29,21;12/19,x,,20;12/20,3,27,21"
            )
            .is_ok()
        );
        assert_eq!(w.sync_state(), SyncState::Ready);
        let data = w.data.clone();
        assert!(data.as_ref().is_some_and(|d| d.feels_like_c.is_none()
            && d.humidity_pct.is_none()
            && d.wind_kmh.is_none()
            && d.wmo_code.is_none()
            && d.today_high_c.is_none()
            && d.today_low_c.is_none()));
        // 欄位不全的那一天仍佔一列，之後的星期不會錯位
        assert_eq!(data.map(|d| d.daily.len()), Some(3));
        assert_eq!(
            labels_of(&w, WidgetSize::Large4x4),
            ["今天", "週六", "週日"]
        );
        for style in ["standard", "minimal", "metrics"] {
            assert!(
                w.on_config_changed(&format!("display_style = {style}"))
                    .is_ok()
            );
            for size in ALL_SIZES {
                let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
                let texts = flat_texts(&w.on_render_flat(&ctx));
                assert!(texts.contains(&"26°".to_string()), "{style} {size:?}");
                assert!(
                    !matches!(size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4)
                        || !texts.contains(&"體感".to_string()),
                    "{style} {size:?}: {texts:?}"
                );
                for invented in ["65%", "10 km/h", "多雲時晴", "23°"] {
                    assert!(
                        !texts.iter().any(|t| t == invented),
                        "{style} {size:?} {invented}"
                    );
                }
            }
        }
        // 不在對照表內的代碼也不當成「多雲」；濕度超過 100 視為缺少
        assert_eq!(WeatherWidget::wmo_visual(Some(42)), None);
        w.parse_live_state("台北|26|28|140|14|2|29|21|");
        assert_eq!(w.data.as_ref().and_then(|d| d.humidity_pct), None);
        // 沒有預報時明說，不沿用上一次的預報
        let ctx = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        assert!(flat_texts(&w.on_render_flat(&ctx)).contains(&"沒有預報資料".to_string()));
    }

    fn styled(style: &str, wire: &str) -> WeatherWidget {
        let mut w = WeatherWidget::default();
        assert!(
            w.on_init(&format!(
                "display_style = {style}\nweather_live_state = {wire}"
            ))
            .is_ok()
        );
        w
    }

    /// 1×2 與 2×1 沒有標題列，只有數字與圖示；每種樣式仍看得到氣溫、今天的降雨機率與「已過期」。
    #[test]
    fn slim_cards_show_temperature_rain_and_failures() {
        const WIRE: &str = "台北|26|28|66|14|1|29|21|今天,2,29,21,85";
        for style in ["standard", "minimal", "metrics"] {
            for size in [WidgetSize::Narrow1x2, WidgetSize::Short2x1] {
                let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
                let mut w = styled(style, WIRE);
                let texts = flat_texts(&w.on_render_flat(&ctx));
                assert!(texts.contains(&"26°".to_string()), "{style} {texts:?}");
                assert!(
                    texts.iter().any(|t| t.ends_with("85%")),
                    "{style} {texts:?}"
                );
                assert!(!texts.contains(&"台北".to_string()), "{style} {texts:?}");
                w.parse_live_state("台北|");
                let texts = flat_texts(&w.on_render_flat(&ctx));
                assert!(
                    texts.contains(&STALE_LABEL.to_string()),
                    "{style} {texts:?}"
                );
                assert!(texts.iter().any(|t| t.ends_with("85%")), "{style}");
            }
        }
    }

    /// 2×4：天氣預報列出明天起四天，詳細數值列出六項明細，只看氣溫是 24 小時曲線；
    /// 沒有逐時資料時改列每日預報。
    #[test]
    fn tall_cards_have_a_list_that_fits_the_style() {
        assert_eq!(
            labels_of(&styled("standard", LIVE_WIRE_5D), WidgetSize::Tall2x4),
            ["週六", "週日", "週一", "週二"]
        );
        for (style, metrics) in [("minimal", false), ("metrics", true)] {
            let w = styled(style, &full_wire());
            assert!(labels_of(&w, WidgetSize::Tall2x4).is_empty(), "{style}");
            let nodes = morning(&w, WidgetSize::Tall2x4);
            let chart = |n: &FlatUiNode| matches!(n.kind, FlatNodeKind::Sparkline { .. });
            assert_eq!(nodes.iter().any(chart), !metrics, "{style}");
            assert_eq!(
                flat_texts(&nodes).contains(&"風速".to_string()),
                metrics,
                "{style}"
            );
        }
        assert_eq!(
            labels_of(&styled("minimal", LIVE_WIRE_5D), WidgetSize::Tall2x4).len(),
            4
        );
    }

    fn refresh_icons(w: &WeatherWidget, size: WidgetSize) -> Vec<String> {
        w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Button {
                    action_id, icon, ..
                } => {
                    assert_eq!(action_id, "sync_weather");
                    icon
                }
                _ => None,
            })
            .collect()
    }

    /// 有標題列的尺寸各有一顆更新按鈕，按下後顯示「更新中…」，收到結果後結束。
    #[test]
    fn every_card_with_a_title_row_can_refresh() {
        for wire in [LIVE_WIRE_5D, NO_DATA_WIRE] {
            for style in ["standard", "minimal", "metrics"] {
                let mut w = styled(style, wire);
                let check = |w: &WeatherWidget, icon: &str, note: bool| {
                    for size in ALL_SIZES {
                        let expected: &[&str] = if size.is_slim() { &[] } else { &[icon] };
                        assert_eq!(refresh_icons(w, size), expected, "{style} {size:?}");
                        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
                        let shown = flat_texts(&w.on_render_flat(&ctx));
                        assert_eq!(
                            shown.iter().filter(|t| t.ends_with("更新中…")).count(),
                            usize::from(note),
                            "{style} {size:?} {shown:?}"
                        );
                    }
                };
                check(&w, "refresh:quiet", false);
                assert!(w.on_action("sync_weather"));
                check(&w, "refresh:busy", true);
                let done = refresh::Outcome::Done.to_wire(1);
                assert!(
                    w.on_config_changed(&format!(
                        "weather_live_state = {LIVE_WIRE_3D}\n{} = {done}",
                        refresh::RESULT_KEY
                    ))
                    .is_ok()
                );
                check(&w, "refresh:done", false);
                assert_eq!(w.sync_state(), SyncState::Ready);
            }
        }
    }

    /// 宿主回報失敗：立刻標示，不等逾時；太快再按不送出要求，也不算失敗。
    #[test]
    fn a_reported_failure_shows_at_once_and_too_soon_changes_nothing() {
        let mut w = live_widget();
        assert!(w.on_action("sync_weather"));
        let failed = refresh::Outcome::Failed.to_wire(1);
        assert!(
            w.on_config_changed(&format!("{} = {failed}", refresh::RESULT_KEY))
                .is_ok()
        );
        assert_eq!(w.sync_state(), SyncState::Stale);
        assert!(!w.sync_requested);
        assert_eq!(w.status(), Some(("更新失敗", SemanticColor::Secondary)));

        let mut w = live_widget();
        assert!(w.on_action("sync_weather"));
        assert!(
            w.on_config_changed(&format!(
                "weather_live_state = {LIVE_WIRE_5D}\n{} = {}",
                refresh::RESULT_KEY,
                refresh::Outcome::Done.to_wire(2)
            ))
            .is_ok()
        );
        assert!(w.on_action("sync_weather"), "說明改變，要重繪");
        assert!(!w.sync_requested);
        assert_eq!(w.sync_state(), SyncState::Ready);
        assert_eq!(w.status(), Some(("剛更新過", SemanticColor::Secondary)));
    }

    /// 不是使用者按的同步被宿主擋下（剛連線過）：不必等到逾時，也不標示失敗；同一筆回報只算一次。
    #[test]
    fn a_background_sync_held_back_by_the_host_is_not_a_failure() {
        let mut w = live_widget();
        w.trigger_sync();
        let held = refresh::Outcome::TooSoon.to_wire(1);
        let push = format!("{} = {held}", refresh::RESULT_KEY);
        assert!(w.on_config_changed(&push).is_ok());
        assert!(!w.sync_requested);
        assert_eq!(w.sync_state(), SyncState::Ready);
        w.trigger_sync();
        assert!(w.on_config_changed(&push).is_ok());
        assert!(w.sync_requested, "舊的回報不影響新的要求");
    }
}
