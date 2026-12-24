//! 官方內建小工具：天氣預報（Apple Weather 風格）。
//!
//! 小工具本身維持零網路直連沙盒，透過宿主授權之 `deskkit-action://weather/sync?<city>`
//! 在背景執行緒以原生 `WinHTTP` 取得 Open-Meteo 即時氣象並透過 `weather_live_state` 回傳渲染。
//!
//! 五狀態（`DESIGN_SYSTEM` §11）：沒有資料時維持卡片的骨架（標題、灰色圖示、空的軌道），不出現任何數值；
//! 正在向宿主要求時顯示「更新中…」、同步失敗時顯示「無法取得天氣」並自動重試、兩者皆非時顯示
//! 「無資料」。已有資料但最近一次同步失敗時保留舊資料並標記「已過期」。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::time::{
    civil_from_days, days_from_civil, days_in_month, parse_date, parse_host_tz, weekday_from_days,
};
use deskkit_sdk::{
    AlignMode, CARD_PADDING_DIP, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP, FlatNodeKind,
    FrameContext, JustifyMode, SemanticColor, UiNode, Widget, WidgetSize, host_open_uri,
};

/// 有資料但最近一次同步失敗時的標記。
const STALE_LABEL: &str = "已過期";
/// 官方資料缺少的欄位在卡面上的顯示。
const MISSING: &str = "--";
/// 宿主明確表示沒有資料、也沒有進行中的請求（小工具庫的預覽不連網）。
const NO_DATA_WIRE: &str = "none";

/// 宿主未提供本機時區時的預設偏移（UTC+8，分鐘）。
const DEFAULT_OFFSET_MINUTES: i32 = 8 * 60;

/// 同步回應逾時（毫秒）：宿主在此窗口內未回傳 `weather_live_state`，即視為一次同步失敗
/// （離線、逾時或請求遭節流；宿主在同步錯誤時不推送任何鍵，只能由小工具端看門狗判定）。
const SYNC_TIMEOUT_MS: u64 = 45_000;
/// 一般同步間隔：與 manifest 的 `preferred_interval_ms` 一致。
const SYNC_INTERVAL_MS: u64 = 15 * 60_000;
/// 同步失敗後的重試間隔：短於一般間隔，但不至於密集敲擊網路。
const RETRY_INTERVAL_MS: u64 = 5 * 60_000;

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
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DayForecast {
    label: String,
    wmo_code: Option<u16>,
    high_c: Option<i32>,
    low_c: Option<i32>,
    /// 當日最高降雨機率（%）；宿主沒有提供時為 `None`，不是 0%
    rain_pct: Option<u8>,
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

/// 天氣預報小工具（支援 2×2 / 4×2 / 4×4 / 6×4 與多風格組合）。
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
    /// 本機相對 UTC 的分鐘偏移（換算「今天」是哪一天用）
    local_offset_minutes: i32,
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

    /// 天氣描述；未知時為破折號。
    fn wmo_desc(code: Option<u16>) -> &'static str {
        Self::wmo_visual(code).map_or(MISSING, |(_, desc, _)| desc)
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
                    _ => {}
                }
            }
        }
        if city_changed {
            self.trigger_sync();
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
            for item in days_raw.split(';') {
                let cols: Vec<&str> = item.split(',').collect();
                if cols.iter().all(|c| c.trim().is_empty()) {
                    continue;
                }
                // 欄位無法解析的那一天照樣佔一列：各列依序是今天起的每一天，
                // 略過一天會讓之後每一天的星期全部錯位
                let number = |i: usize| cols.get(i).and_then(|c| c.trim().parse::<i32>().ok());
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
                });
            }
        }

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
            // 沒有預報就是沒有：不沿用上一次的預報（日期已經不同）
            daily,
        });
        self.sync_requested = false;
        self.last_failed = false;
    }

    fn trigger_sync(&mut self) {
        self.sync_requested = true;
        // 時鐘尚未建立時保持 `last_request_ms == 0`，`on_wakeup` 首次執行時補蓋
        if self.clock_ms != 0 {
            self.last_request_ms = self.clock_ms;
        }
        let uri = format!("deskkit-action://weather/sync?{}", self.city_query);
        let _ = host_open_uri(&uri);
    }

    /// 同步間隔：一般每 15 分鐘（與 manifest 一致），失敗後縮短為 5 分鐘。
    fn retry_interval_ms(&self) -> u64 {
        if self.last_failed {
            RETRY_INTERVAL_MS
        } else {
            SYNC_INTERVAL_MS
        }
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

    /// 沒有即時資料時的一行說明；同步失敗時第二行說明會自動重試。
    fn empty_message(&self) -> Vec<UiNode> {
        let text = match self.sync_state() {
            SyncState::Failed => "無法取得天氣",
            SyncState::Updating => "更新中…",
            _ => "無資料",
        };
        let mut lines = vec![UiNode::Text {
            content: text.to_string(),
            size: EMPTY_MESSAGE_SIZE,
            weight: 500,
            color: SemanticColor::Secondary,
            tabular_nums: false,
            ellipsis: true,
        }];
        if self.last_failed {
            lines.push(note_text("稍後會自動重試", FONT_SECONDARY_MIN_DIP, false));
        }
        lines
    }

    /// 沒有即時資料時的卡片：與有資料時相同的骨架，圖示為三級灰、溫度區間為空的軌道，不出現任何數值。
    /// 城市是使用者的設定、星期是真實日期，因此照常顯示。
    fn render_empty(&self, size: WidgetSize, now_ms: u64) -> UiNode {
        let card = |gap: f32, children: Vec<UiNode>| UiNode::VStack {
            gap,
            padding: CARD_PADDING_DIP,
            children,
        };
        let mut children = vec![self.city_title()];
        match size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4
                if self.style == WeatherStyle::Metrics =>
            {
                children.extend(self.empty_message());
                children.push(UiNode::Spacer);
                for metric in self.metrics(None, false) {
                    children.push(metric.row(FONT_SECONDARY_MIN_DIP));
                }
                card(1.0, children)
            }
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => {
                children.push(UiNode::Spacer);
                children.extend(self.empty_message());
                children.push(empty_bar());
                card(2.0, children)
            }
            WidgetSize::Medium4x2 => {
                children.push(UiNode::Spacer);
                children.extend(self.empty_message());
                if self.style == WeatherStyle::Minimal {
                    children.push(empty_bar());
                    return card(2.0, children);
                }
                let right = if self.style == WeatherStyle::Metrics {
                    divided_rows(self.metrics(None, true))
                } else {
                    let mut rows = Vec::with_capacity(7);
                    for row in self.empty_forecast_rows((1, 4), now_ms) {
                        if !rows.is_empty() {
                            rows.push(UiNode::Spacer);
                        }
                        rows.push(row);
                    }
                    rows
                };
                UiNode::HStack {
                    gap: MEDIUM_COLUMN_GAP,
                    padding: CARD_PADDING_DIP,
                    children: vec![
                        column(1.0, children).with_flex_share(1.0),
                        column(4.0, right).with_width(MEDIUM_RIGHT_WIDTH),
                    ],
                }
            }
            WidgetSize::Large4x4 => {
                children.push(column(2.0, self.empty_message()));
                let days = if self.details_visible() {
                    children.push(UiNode::divider());
                    children.push(self.metrics_strip(None, FONT_BODY_MIN_DIP));
                    LARGE_FORECAST_DAYS_WITH_DETAILS
                } else {
                    LARGE_FORECAST_DAYS
                };
                children.push(UiNode::divider());
                children.push(column(
                    LARGE_FORECAST_ROW_GAP,
                    self.empty_forecast_rows((0, days), now_ms),
                ));
                card(10.0, children)
            }
            WidgetSize::XLarge6x4 => {
                children.push(UiNode::Spacer);
                children.push(column(2.0, self.empty_message()));
                children.push(UiNode::Spacer);
                if self.details_visible() {
                    children.push(details_block(self.metrics(None, true)));
                }
                Self::two_columns(
                    children,
                    self.empty_forecast_rows((0, WIDE_FORECAST_DAYS), now_ms),
                )
            }
        }
    }

    /// 沒有預報時的各列：真實的星期與空的軌道。
    fn empty_forecast_rows(&self, (first, count): (usize, usize), now_ms: u64) -> Vec<UiNode> {
        let today = local_today(now_ms, self.local_offset_minutes);
        (first..first + count)
            .map(|index| UiNode::HStack {
                gap: RANGE_ROW_GAP,
                padding: 0.0,
                children: vec![
                    note_text(
                        forecast_day_label(index, "", today),
                        FONT_BODY_MIN_DIP,
                        false,
                    ),
                    UiNode::VStack {
                        gap: 0.0,
                        padding: 0.0,
                        children: vec![empty_bar()],
                    }
                    .with_flex_share(1.0),
                ],
            })
            .collect()
    }

    /// 有即時資料但最近一次同步失敗時的過期標記（警告色，`DESIGN_SYSTEM` §11 錯誤降級列）。
    fn stale_marker(&self) -> Option<UiNode> {
        self.last_failed.then(|| UiNode::Text {
            content: STALE_LABEL.to_string(),
            size: FONT_SECONDARY_MIN_DIP,
            weight: 500,
            color: SemanticColor::Warning,
            tabular_nums: false,
            ellipsis: true,
        })
    }

    /// `node` 與過期標記同列；沒有過期時只有 `node`。2×2 與 4×2 沒有多一行的高度，6×4 左欄的明細已排滿，標記都不另起一行。
    fn with_stale_marker(&self, node: UiNode) -> UiNode {
        match self.stale_marker() {
            Some(marker) => UiNode::HStack {
                gap: 8.0,
                padding: 0.0,
                children: vec![node, marker, UiNode::Spacer],
            },
            None => node,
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
        let (icon, _, color) = Self::wmo_visual(data.wmo_code)?;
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

    /// 2×2 標題列：左為城市標題，右上角為主天氣圖示（同一列）。
    fn small_header(&self, data: &WeatherData) -> UiNode {
        let mut children = vec![self.city_title(), UiNode::Spacer];
        children.extend(Self::hero_icon(data, SMALL_HERO_ICON));
        UiNode::HStack {
            gap: 8.0,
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

    /// 是否顯示體感／濕度／風速：極簡一律不顯示、氣象指標一律顯示，標準樣式依設定。
    const fn details_visible(&self) -> bool {
        match self.style {
            WeatherStyle::Minimal => false,
            WeatherStyle::Metrics => true,
            WeatherStyle::Standard => self.show_details,
        }
    }

    fn high_low_text(&self, data: &WeatherData) -> String {
        format!(
            "最高 {}  最低 {}",
            self.temp_or_missing(data.today_high_c),
            self.temp_or_missing(data.today_low_c)
        )
    }

    /// 天氣描述（內文色，不以強調色標示）。
    fn desc_text(data: &WeatherData) -> UiNode {
        UiNode::Text {
            content: Self::wmo_desc(data.wmo_code).to_string(),
            size: 13.0,
            weight: 500,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 今天的明細：體感、濕度、（`with_rain` 時）降雨機率、風速，各有一個小圖示，數值皆為純數字。
    /// 沒有資料（`None`）時圖示為三級灰、數值留空。
    fn metrics(&self, data: Option<&WeatherData>, with_rain: bool) -> Vec<Metric> {
        let or_missing = |text: Option<String>| text.unwrap_or_else(|| MISSING.to_string());
        let metric = |icon, color, label, value: &dyn Fn(&WeatherData) -> Option<String>| Metric {
            icon,
            color: if data.is_some() {
                color
            } else {
                SemanticColor::Tertiary
            },
            label,
            value: data.map_or_else(String::new, |d| or_missing(value(d))),
        };
        let mut out = vec![
            metric("thermometer", SemanticColor::Warning, "體感", &|d| {
                d.feels_like_c.map(|c| self.format_temp(c))
            }),
            metric("drop", SemanticColor::Water, "濕度", &|d| {
                d.humidity_pct.map(|v| format!("{v}%"))
            }),
        ];
        if with_rain {
            out.push(metric("umbrella", SemanticColor::Water, RAIN_LABEL, &|d| {
                Some(percent_text(d.rain_today()))
            }));
        }
        out.push(metric("breeze", SemanticColor::Secondary, "風速", &|d| {
            d.wind_kmh.map(|v| format!("{v} km/h"))
        }));
        out
    }

    /// 極簡樣式的今日降雨機率：雨傘圖示與「降雨機率 30%」。
    fn rain_note(data: &WeatherData) -> [UiNode; 2] {
        [
            icon_text("umbrella", SemanticColor::Water, METRIC_ICON_SIZE),
            note_text(
                format!("{RAIN_LABEL} {}", percent_text(data.rain_today())),
                FONT_SECONDARY_MIN_DIP,
                true,
            ),
        ]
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

    /// 預報列：星期、天氣圖示、（極簡以外的樣式）當天的降雨機率；4×4 / 6×4 以 Apple Weather 漸層溫度區間條連接最低與最高溫，
    /// 4×2 窄欄則以彈性間隔對齊右側「低 高」兩欄數字。
    ///
    /// 各列的星期、圖示、固定寬度的降雨機率與補齊位數後的溫度寬度一致，因此不需格線即可逐欄對齊。
    /// `first` 為第一列對應的預報日（今天為 `0`），自該日起列出 `count` 天；
    /// `icon_size` 為圖示所用字級（行內圖示邊長約為字級 1.12 倍、上限 22 DIP）。
    #[allow(clippy::too_many_arguments)]
    fn forecast_rows(
        &self,
        data: &WeatherData,
        (first, count): (usize, usize),
        now_ms: u64,
        size: f32,
        icon_size: f32,
        with_range_bar: bool,
    ) -> Vec<UiNode> {
        let days: Vec<DayForecast> = data.daily.iter().skip(first).take(count).cloned().collect();
        let temps = self.padded_temps(&days);
        let today = local_today(now_ms, self.local_offset_minutes);
        let week_low = days.iter().filter_map(|d| d.low_c).min().unwrap_or(0);
        let week_high = days
            .iter()
            .filter_map(|d| d.high_c)
            .max()
            .unwrap_or(week_low)
            .max(week_low + 1);
        if days.is_empty() {
            return vec![note_text("沒有預報資料", FONT_BODY_MIN_DIP, false)];
        }
        days.iter()
            .zip(temps)
            .enumerate()
            .map(|(offset, (day, (low, high)))| {
                let index = first + offset;
                // 沒有天氣代碼時以破折號佔住圖示的位置
                let icon = Self::wmo_visual(day.wmo_code).map_or_else(
                    || note_text(MISSING, icon_size, false),
                    |(icon, _, color)| icon_text(icon, color, icon_size),
                );
                let mut children = vec![
                    body_text(forecast_day_label(index, &day.label, today), size),
                    icon,
                ];
                if self.style != WeatherStyle::Minimal {
                    children.push(rain_cell(day.rain_pct));
                }
                if with_range_bar {
                    // 高低溫不齊就不畫區間條，位置留白
                    #[allow(clippy::cast_precision_loss)]
                    let bar = match (day.low_c, day.high_c) {
                        (Some(low), Some(high)) => UiNode::temp_range_bar(
                            low as f32,
                            high as f32,
                            week_low as f32,
                            week_high as f32,
                            (index == 0).then_some(data.temp_c as f32),
                        ),
                        _ => UiNode::Spacer,
                    };
                    children.push(note_text(low, size, true));
                    children.push(bar);
                    children.push(body_text(high, size));
                } else {
                    children.push(UiNode::Spacer);
                    children.push(note_text(low, size, true));
                    children.push(body_text(high, size));
                }
                UiNode::HStack {
                    gap: if with_range_bar { RANGE_ROW_GAP } else { 8.0 },
                    padding: 0.0,
                    children,
                }
            })
            .collect()
    }

    /// 4×4 的指標列：各欄等寬並填滿內容寬度，與標籤和數值的長短、欄數都無關。
    /// 圖示、標籤、數值在欄內置中疊放：標籤獨佔一行，放大文字時最長的「降雨機率」仍放得下。
    fn metrics_strip(&self, data: Option<&WeatherData>, value_size: f32) -> UiNode {
        let metrics = self.metrics(data, true);
        // 三位數加單位時整列一起略小：放大文字 1.5 倍仍在欄寬以內，四欄字級與基線也保持一致
        let long = metrics
            .iter()
            .any(|m| m.value.split_once(' ').is_some_and(|(n, _)| n.len() > 2));
        let value_size = if long {
            STRIP_LONG_VALUE_SIZE
        } else {
            value_size
        };
        UiNode::HStack {
            gap: 0.0,
            padding: 0.0,
            children: metrics
                .into_iter()
                .map(|metric| {
                    column(
                        2.0,
                        vec![
                            centered(vec![icon_text(metric.icon, metric.color, STRIP_ICON_SIZE)]),
                            centered(vec![note_text(metric.label, FONT_SECONDARY_MIN_DIP, false)]),
                            centered(value_with_unit(&metric.value, value_size)),
                        ],
                    )
                    .with_flex_share(1.0)
                })
                .collect(),
        }
    }

    /// 2×2：標題列（城市 + 右上角天氣圖示），主氣溫下方只留天氣描述與高低溫。
    fn render_small(&self, data: &WeatherData) -> UiNode {
        let mut children = vec![self.small_header(data)];
        match self.style {
            WeatherStyle::Minimal => {
                children.push(UiNode::Spacer);
                children.push(self.with_stale_marker(self.hero_temp(data, 44.0)));
                children.push(note_text(
                    self.high_low_text(data),
                    FONT_SECONDARY_MIN_DIP,
                    true,
                ));
            }
            WeatherStyle::Metrics => {
                children.push(self.with_stale_marker(self.hero_temp(data, 32.0)));
                children.push(UiNode::Spacer);
                // 高度只放得下三列：2×2 不列降雨機率
                for metric in self.metrics(Some(data), false) {
                    children.push(metric.row(FONT_SECONDARY_MIN_DIP));
                }
            }
            WeatherStyle::Standard => {
                children.push(UiNode::Spacer);
                children.push(self.hero_temp(data, 40.0));
                children.push(self.with_stale_marker(Self::desc_text(data)));
                children.push(note_text(
                    self.high_low_text(data),
                    FONT_SECONDARY_MIN_DIP,
                    true,
                ));
            }
        }
        UiNode::VStack {
            gap: 1.0,
            padding: CARD_PADDING_DIP,
            children,
        }
    }

    /// 4×2 預報的第一天：左側摘要已有今天的最高／最低溫，預報自明天起列出接下來 4 天；
    /// 資料只有今天一天時仍列今天（右欄不留白）。
    fn medium_first_day(data: &WeatherData) -> usize {
        usize::from(data.daily.len() > 1)
    }

    /// 4×2：左欄城市、主氣溫、天氣描述與今天高低溫；右欄（標準樣式）為明天起 4 天預報。
    /// 氣象指標樣式的右欄改列今天的四項明細，極簡樣式見 [`Self::render_medium_minimal`]。
    fn render_medium(&self, data: &WeatherData, now_ms: u64) -> UiNode {
        if self.style == WeatherStyle::Minimal {
            return self.render_medium_minimal(data);
        }
        let mut condition = Vec::with_capacity(4);
        condition.extend(
            Self::wmo_visual(data.wmo_code)
                .map(|(icon, _, color)| icon_text(icon, color, FONT_BODY_MIN_DIP)),
        );
        condition.push(Self::desc_text(data));
        condition.push(UiNode::Spacer);
        let mut left_children = vec![
            // 天氣描述列已有圖示與四個字，過期標記放在城市旁才放得下
            self.with_stale_marker(self.city_title()),
            // 標準樣式多一行降雨機率，氣溫縮小一級才不會吃進下方內距
            self.hero_temp(
                data,
                if self.style == WeatherStyle::Standard {
                    LARGE_HERO_TEMP
                } else {
                    40.0
                },
            ),
            UiNode::Spacer,
            UiNode::HStack {
                gap: 6.0,
                padding: 0.0,
                children: condition,
            },
            note_text(self.high_low_text(data), FONT_SECONDARY_MIN_DIP, true),
        ];
        // 氣象指標樣式的右欄已列出今天的降雨機率
        if self.style == WeatherStyle::Standard {
            let mut rain = Vec::from(Self::rain_note(data));
            rain.push(UiNode::Spacer);
            left_children.push(UiNode::HStack {
                gap: 4.0,
                padding: 0.0,
                children: rain,
            });
        }
        let left = UiNode::VStack {
            gap: 1.0,
            padding: 0.0,
            children: left_children,
        };

        // 卡面不放按鈕（重新整理由宿主背景同步與 `sync_weather` 動作觸發）：
        // 四列預報從標題高度排到卡片底緣，列與列之間平均分配剩餘高度
        let mut right = Vec::new();
        match self.style {
            WeatherStyle::Standard => {
                for (idx, row) in self
                    .forecast_rows(
                        data,
                        (Self::medium_first_day(data), 4),
                        now_ms,
                        FONT_BODY_MIN_DIP,
                        FORECAST_ICON_SIZE,
                        false,
                    )
                    .into_iter()
                    .enumerate()
                {
                    if idx > 0 {
                        right.push(UiNode::Spacer);
                    }
                    right.push(row);
                }
            }
            WeatherStyle::Minimal | WeatherStyle::Metrics => {
                right = divided_rows(self.metrics(Some(data), true));
            }
        }

        // 右欄固定寬度：星期、圖示與兩欄溫度靠攏，不在中間留下大片空白；左欄取得其餘寬度
        UiNode::HStack {
            gap: MEDIUM_COLUMN_GAP,
            padding: CARD_PADDING_DIP,
            children: vec![
                left.with_flex_share(1.0),
                UiNode::VStack {
                    gap: 4.0,
                    padding: 0.0,
                    children: right,
                }
                .with_width(MEDIUM_RIGHT_WIDTH),
            ],
        }
    }

    /// 4×2 極簡：左上城市與大氣溫，右側大天氣圖示，底部一行天氣描述與今天高低溫；右上角為降雨機率。
    fn render_medium_minimal(&self, data: &WeatherData) -> UiNode {
        let mut footer = vec![Self::desc_text(data)];
        footer.extend(self.stale_marker());
        footer.push(UiNode::Spacer);
        footer.push(note_text(self.high_low_text(data), FONT_BODY_MIN_DIP, true));
        let mut hero = vec![self.hero_temp(data, 52.0), UiNode::Spacer];
        hero.extend(Self::hero_icon(data, MEDIUM_MINIMAL_ICON));
        UiNode::VStack {
            gap: 0.0,
            padding: CARD_PADDING_DIP,
            children: vec![
                self.header_row(data),
                UiNode::HStack {
                    gap: 12.0,
                    padding: 0.0,
                    children: hero,
                },
                UiNode::Spacer,
                UiNode::HStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: footer,
                },
            ],
        }
    }

    /// 標題列：城市在左；極簡樣式沒有明細，右側放今天的降雨機率。
    fn header_row(&self, data: &WeatherData) -> UiNode {
        let mut children = vec![self.city_title(), UiNode::Spacer];
        if self.style == WeatherStyle::Minimal {
            children.extend(Self::rain_note(data));
        }
        UiNode::HStack {
            gap: 4.0,
            padding: 0.0,
            children,
        }
    }

    fn render_large(&self, data: &WeatherData, now_ms: u64) -> UiNode {
        // 主視覺：氣溫、天氣圖示，右側緊接天氣描述與高低溫（兩行）
        let mut hero_detail = vec![
            Self::desc_text(data),
            note_text(self.high_low_text(data), FONT_SECONDARY_MIN_DIP, true),
        ];
        // 過期標記：有資料但最近一次同步失敗（`DESIGN_SYSTEM` §11 錯誤降級列）
        hero_detail.extend(self.stale_marker());
        let mut hero_row = vec![self.hero_temp(data, LARGE_HERO_TEMP)];
        hero_row.extend(Self::hero_icon_beside(
            data,
            LARGE_HERO_ICON,
            LARGE_HERO_TEMP,
        ));
        hero_row.push(UiNode::VStack {
            gap: 2.0,
            padding: 0.0,
            children: hero_detail,
        });
        let hero = UiNode::HStack {
            gap: 12.0,
            padding: 0.0,
            children: hero_row,
        };

        // 卡面不放重新整理鈕；天氣圖示置於氣溫旁
        let mut children = vec![self.header_row(data), hero];
        let days = if self.details_visible() {
            children.push(UiNode::divider());
            // 溫度區下方一整列四欄；氣象指標樣式以較大的數值作為重點
            let value_size = if self.style == WeatherStyle::Metrics {
                15.0
            } else {
                FONT_BODY_MIN_DIP
            };
            children.push(self.metrics_strip(Some(data), value_size));
            LARGE_FORECAST_DAYS_WITH_DETAILS
        } else {
            LARGE_FORECAST_DAYS
        };
        children.push(UiNode::divider());
        // 預報清單自成一欄並貼齊卡片底緣（`on_render_flat` 設為平均分配）：
        // 每一列以 Apple Weather 溫度區間條填滿高低溫之間的視覺軸線
        children.push(UiNode::VStack {
            gap: LARGE_FORECAST_ROW_GAP,
            padding: 0.0,
            children: self.forecast_rows(
                data,
                (0, days),
                now_ms,
                FONT_BODY_MIN_DIP,
                FORECAST_ICON_SIZE,
                true,
            ),
        });
        UiNode::VStack {
            gap: 10.0,
            padding: CARD_PADDING_DIP,
            children,
        }
    }

    fn render_xlarge(&self, data: &WeatherData, now_ms: u64, _height_dip: f32) -> UiNode {
        // 左欄上半：城市標題緊接氣溫主視覺（旁為天氣圖示）、描述與高低溫，
        // 標題不再外包 HStack，避免被多餘伸展拉斷「城市＋氣溫」群組關係
        let mut hero_row = vec![self.hero_temp(data, XLARGE_HERO_TEMP)];
        hero_row.extend(Self::hero_icon_beside(
            data,
            XLARGE_HERO_ICON,
            XLARGE_HERO_TEMP,
        ));
        hero_row.push(UiNode::Spacer);
        let mut hero_detail = vec![
            UiNode::HStack {
                gap: 12.0,
                padding: 0.0,
                children: hero_row,
            },
            UiNode::Text {
                content: Self::wmo_desc(data.wmo_code).to_string(),
                size: 17.0,
                weight: 500,
                color: SemanticColor::Primary,
                tabular_nums: false,
                ellipsis: true,
            },
            note_text(self.high_low_text(data), FONT_BODY_MIN_DIP, true),
        ];
        if self.style == WeatherStyle::Minimal {
            let mut rain = Vec::from(Self::rain_note(data));
            rain.push(UiNode::Spacer);
            hero_detail.push(UiNode::HStack {
                gap: 4.0,
                padding: 0.0,
                children: rain,
            });
        }
        // 主視覺組在標題與指標（或卡片底緣）之間上下置中
        let mut left = vec![
            self.with_stale_marker(self.city_title()),
            UiNode::Spacer,
            UiNode::VStack {
                gap: 2.0,
                padding: 0.0,
                children: hero_detail,
            },
            UiNode::Spacer,
        ];
        if self.details_visible() {
            // 左欄下半：四項明細各一列，與右欄的預報列同為「標籤 …… 數值」並以細分隔線區隔
            left.push(details_block(self.metrics(Some(data), true)));
        }

        // 右欄：小標與左上城市標題同列，其下五日預報各含漸層溫度區間條並以細分隔線區隔
        let rows = self.forecast_rows(
            data,
            (0, WIDE_FORECAST_DAYS),
            now_ms,
            FONT_BODY_MIN_DIP,
            FORECAST_ICON_SIZE,
            true,
        );
        Self::two_columns(left, rows)
    }

    /// 6×4 的骨架：左欄｜垂直細分隔線｜小標與以細分隔線區隔的預報列
    /// （`on_render_flat` 依 [`XLARGE_LEFT_GROW`] : [`XLARGE_RIGHT_GROW`] 分配寬度）。
    fn two_columns(left: Vec<UiNode>, rows: Vec<UiNode>) -> UiNode {
        // 「沒有預報資料」：說明緊接在小標之下，不被平均分佈推到卡片底部
        let only_note = matches!(rows[..], [UiNode::Text { .. }]);
        let mut right = vec![note_text("5 日預報", WIDE_CAPTION_SIZE, true)];
        for (idx, row) in rows.into_iter().enumerate() {
            if idx > 0 {
                right.push(UiNode::divider());
            }
            right.push(row);
        }
        if only_note {
            right.push(UiNode::Spacer);
        }
        UiNode::HStack {
            gap: 18.0,
            padding: CARD_PADDING_DIP,
            children: vec![
                UiNode::VStack {
                    gap: 8.0,
                    padding: 0.0,
                    children: left,
                },
                UiNode::v_divider(),
                UiNode::VStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: right,
                },
            ],
        }
    }
}

impl WeatherData {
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
/// 沒有資料時說明文字的字級 (DIP)。
const EMPTY_MESSAGE_SIZE: f32 = 15.0;
/// 明細圖示的字級：行內圖示方框邊長為字級 1.12 倍，12.5 即 14 DIP。
const METRIC_ICON_SIZE: f32 = 12.5;
/// 4×4 指標列圖示的字級：自成一行，比列在文字旁的圖示稍大（約 16 DIP）。
const STRIP_ICON_SIZE: f32 = 14.5;
/// 4×4 指標列含三位數風速時的數值字級。
const STRIP_LONG_VALUE_SIZE: f32 = 12.5;
/// 預報列降雨機率欄的寬度 (DIP)：放得下 12 DIP 的 `100%`。
const RAIN_COLUMN_WIDTH: f32 = 32.0;
/// 2×2 標題列右側主天氣圖示的邊長 (DIP)。
const SMALL_HERO_ICON: u8 = 28;
/// 4×4 主氣溫字級 (DIP)。
const LARGE_HERO_TEMP: f32 = 36.0;
/// 4×4 主氣溫旁天氣圖示的邊長 (DIP)：約為主氣溫行高的一半，不像附註。
const LARGE_HERO_ICON: u8 = 24;
/// 6×4 主氣溫字級 (DIP)。
const XLARGE_HERO_TEMP: f32 = 56.0;
/// 6×4 主氣溫旁天氣圖示的邊長 (DIP)：約為主氣溫行高的六成。
const XLARGE_HERO_ICON: u8 = 44;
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
/// 6×4 預報天數。
const WIDE_FORECAST_DAYS: usize = 5;
/// 6×4 右欄小標「5 日預報」字級 (DIP)。
const WIDE_CAPTION_SIZE: f32 = 12.0;
/// 4×4 預報列的最小列間距 (DIP)。
const LARGE_FORECAST_ROW_GAP: f32 = 10.0;
/// 4×4 顯示明細時的預報天數。
const LARGE_FORECAST_DAYS_WITH_DETAILS: usize = 4;
/// 4×4 不顯示明細時的預報天數。
const LARGE_FORECAST_DAYS: usize = 5;
/// 6×4 左欄（現況與明細）的寬度配比。
const XLARGE_LEFT_GROW: f32 = 1.0;
/// 6×4 右欄（5 日區間條預報）的寬度配比。
const XLARGE_RIGHT_GROW: f32 = 1.35;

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

/// 沒有內距的直欄。
fn column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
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

/// 沒有資料時的空軌道。
fn empty_bar() -> UiNode {
    UiNode::ProgressBar {
        label: String::new(),
        ratio: 0.0,
        value_text: String::new(),
        color: SemanticColor::Tertiary,
    }
}

/// 百分比；未知為 [`MISSING`]，0% 是真實數值。
fn percent_text(value: Option<u8>) -> String {
    value.map_or_else(|| MISSING.to_string(), |v| format!("{v}%"))
}

/// 從這個機率起，預報列的降雨機率才以水藍色粗體強調；更低時只是背景資訊。
const LIKELY_RAIN_PCT: u8 = 30;

/// 預報列的降雨機率：固定寬度、靠右對齊的小字；可能下雨時強調，未知時為次要色的「--」。
/// 水藍色當文字在深淺主題的卡面上都有 4.5:1 以上的對比（強調藍只有約 4:1）。
fn rain_cell(value: Option<u8>) -> UiNode {
    let size = FONT_SECONDARY_MIN_DIP;
    let text = match value {
        Some(pct) => UiNode::Text {
            content: format!("{pct}%"),
            size,
            weight: if pct >= LIKELY_RAIN_PCT { 600 } else { 500 },
            color: if pct >= LIKELY_RAIN_PCT {
                SemanticColor::Water
            } else {
                SemanticColor::Secondary
            },
            tabular_nums: true,
            ellipsis: false,
        },
        None => missing_text(size, SemanticColor::Secondary),
    };
    UiNode::HStack {
        gap: 0.0,
        padding: 0.0,
        children: vec![UiNode::Spacer, text],
    }
    .with_width(RAIN_COLUMN_WIDTH)
}

/// 各項明細各一列，列與列之間以細分隔線區隔。
fn divided_rows(metrics: Vec<Metric>) -> Vec<UiNode> {
    let mut rows = Vec::with_capacity(metrics.len() * 2);
    for (idx, metric) in metrics.into_iter().enumerate() {
        if idx > 0 {
            rows.push(UiNode::divider());
        }
        rows.push(metric.row(FONT_BODY_MIN_DIP));
    }
    rows
}

/// 6×4 左欄底部的明細：上緣一條分隔線，其下各項一列。
fn details_block(metrics: Vec<Metric>) -> UiNode {
    let mut children = vec![UiNode::divider()];
    children.extend(divided_rows(metrics));
    UiNode::VStack {
        gap: 6.0,
        padding: 0.0,
        children,
    }
}

/// 星期名稱（索引 `0` 為週一，與 [`weekday_from_days`] 一致）。
const WEEKDAY_NAMES: [&str; 7] = ["週一", "週二", "週三", "週四", "週五", "週六", "週日"];

/// 本機「今天」（由 UNIX Epoch 起算的當地天數）；時間戳未知（`0`）時為 `None`。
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
        self.clock_ms = timestamp_ms;
        let shown = self.sync_state();
        if self.last_request_ms == 0 && self.sync_requested {
            // 時鐘建立前發出的請求：補蓋請求時間，逾時看門狗才有效
            self.last_request_ms = timestamp_ms;
            return false;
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
        }
        // 僅在顯示的狀態真的改變時重繪，不提高重繪頻率
        self.sync_state() != shown
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "sync_weather" => {
                // 已有資料或已標示失敗時沒有可見的改變；宿主 action 照常送達
                let shown = self.sync_state();
                self.trigger_sync();
                self.sync_state() != shown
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
                    WeatherStyle::Metrics => WeatherStyle::Standard,
                };
                true
            }
            _ => false,
        }
    }

    fn on_render_flat(&self, ctx: &FrameContext) -> Vec<deskkit_sdk::FlatUiNode> {
        let mut nodes = self.on_render(ctx).to_flat_nodes();
        if ctx.size == WidgetSize::Large4x4 {
            // 標題、主氣溫（或沒有資料的說明）與明細列皆維持內容高度（不搶佔預報清單空間）
            for child in nodes.iter_mut().filter(|n| n.parent == Some(0)) {
                if matches!(child.kind, FlatNodeKind::HStack | FlatNodeKind::VStack) {
                    child.style.flex_grow = 0.0;
                }
            }
            // 4×4 預報清單（根直欄最後一個子節點）佔滿下方空間並平均分佈，末列貼齊底部內距
            if let Some(forecast) = nodes.iter_mut().rev().find(|n| n.parent == Some(0)) {
                forecast.style.justify = JustifyMode::SpaceBetween;
                forecast.style.flex_grow = 1.0;
            }
        }
        if ctx.size == WidgetSize::XLarge6x4 {
            // 6×4 左右欄依固定比例分配寬度；右欄採平均分佈，小標貼頂、末列貼底
            let mut cols = nodes
                .iter_mut()
                .filter(|n| n.parent == Some(0) && matches!(n.kind, FlatNodeKind::VStack));
            let left_id = cols.next().map(|left| {
                left.style.flex_grow = XLARGE_LEFT_GROW;
                left.id
            });
            if let Some(right) = cols.next() {
                right.style.flex_grow = XLARGE_RIGHT_GROW;
                right.style.justify = JustifyMode::SpaceBetween;
            }
            // 左欄內主視覺組與底部各列明細皆固定內容高度，讓唯一 Spacer 承擔中段呼吸留白
            if let Some(lid) = left_id {
                for node in nodes.iter_mut().filter(|n| n.parent == Some(lid)) {
                    if matches!(node.kind, FlatNodeKind::VStack | FlatNodeKind::HStack) {
                        node.style.flex_grow = 0.0;
                    }
                }
            }
        }
        // 主氣溫旁圖示的包裝直欄不伸展（否則會搶走同列描述欄或彈性間隔的寬度）
        let hero_wrappers: Vec<u32> = nodes
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::Image { .. }))
            .filter_map(|n| n.parent)
            .collect();
        for node in &mut nodes {
            if hero_wrappers.contains(&node.id) && matches!(node.kind, FlatNodeKind::VStack) {
                node.style.flex_grow = 0.0;
            }
        }
        // 描述與過期標記所在列只取內容大小：描述緊鄰高低溫
        let compact = matches!(ctx.size, WidgetSize::Small2x2 | WidgetSize::Medium4x2);
        let desc = self.data.as_ref().map(|d| Self::wmo_desc(d.wmo_code));
        let tight: Vec<u32> = nodes
            .iter()
            .filter(|n| match &n.kind {
                FlatNodeKind::Text { content, .. } => {
                    compact && (Some(content.as_str()) == desc || content == STALE_LABEL)
                }
                _ => false,
            })
            .filter_map(|n| n.parent)
            .filter(|id| *id != 0)
            .collect();
        for node in nodes.iter_mut().filter(|n| tight.contains(&n.id)) {
            if matches!(node.kind, FlatNodeKind::HStack) {
                node.style.flex_grow = 0.0;
            }
        }
        if ctx.size == WidgetSize::Small2x2 {
            // 2×2 標題列頂端對齊：城市標題維持在左上 16 DIP 內距處，不因右側較高的圖示被置中而下移
            if let Some(header) = nodes
                .iter_mut()
                .find(|n| n.parent == Some(0) && matches!(n.kind, FlatNodeKind::HStack))
            {
                header.style.align = AlignMode::Start;
            }
        }
        nodes
    }

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        let Some(data) = &self.data else {
            return self.render_empty(ctx.size, ctx.timestamp_ms);
        };
        match ctx.size {
            WidgetSize::Small2x2
            | WidgetSize::Narrow1x2
            | WidgetSize::Short2x1
            | WidgetSize::Tall2x4 => self.render_small(data),
            WidgetSize::Medium4x2 => self.render_medium(data, ctx.timestamp_ms),
            WidgetSize::Large4x4 => self.render_large(data, ctx.timestamp_ms),
            WidgetSize::XLarge6x4 => self.render_xlarge(data, ctx.timestamp_ms, ctx.height_dip),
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
    fn flat_texts(flat: &[deskkit_sdk::FlatUiNode]) -> Vec<String> {
        flat.iter()
            .filter_map(|n| match &n.kind {
                deskkit_sdk::FlatNodeKind::Text { content, .. } => Some(content.clone()),
                _ => None,
            })
            .collect()
    }

    fn assert_inline_icons(wide: &[deskkit_sdk::FlatUiNode], medium: &[deskkit_sdk::FlatUiNode]) {
        // 主氣溫旁為 44 DIP 天氣圖示（圖片節點 `@44`、天氣語意色），全卡只有這一個圖片節點；
        // 包在不伸展的直欄內，與數字視覺中心置中
        assert!(
            wide.iter()
                .any(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::VStack)
                    && n.style.flex_grow.abs() < 0.01
                    && wide.iter().any(|c| c.parent == Some(n.id)
                        && matches!(c.kind, deskkit_sdk::FlatNodeKind::Image { .. })))
        );
        let images: Vec<&str> = wide
            .iter()
            .filter_map(|n| match &n.kind {
                deskkit_sdk::FlatNodeKind::Image { asset_id, .. } => Some(asset_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(images, ["icon:sun:warning:plain@44"]);
        // 4x2 與 6x4：預報圖示一律字級 16（行內圖示方框約 18 DIP）；
        // 4x2 左欄另有一個與天氣描述同字級（13）的目前天氣圖示，不屬於預報列
        let forecast_medium: Vec<deskkit_sdk::FlatUiNode> = medium
            .iter()
            .filter(|n| {
                !matches!(&n.kind, deskkit_sdk::FlatNodeKind::Text { size, .. } if (*size - FONT_BODY_MIN_DIP).abs() < 0.01)
            })
            .cloned()
            .collect();
        for flat in [wide, forecast_medium.as_slice()] {
            let sizes: Vec<f32> = flat
                .iter()
                .filter_map(|n| match &n.kind {
                    deskkit_sdk::FlatNodeKind::Text { content, size, .. }
                        if content.starts_with('[')
                            && content.ends_with(']')
                            && !["[thermometer]", "[drop]", "[umbrella]", "[breeze]"]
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

    /// 2x2：標題列（頂端對齊）左為城市、右上角為 28 DIP 天氣圖示；主氣溫下只有描述與高低溫。
    fn assert_small_header(small: &[deskkit_sdk::FlatUiNode]) {
        assert!(matches!(small[1].kind, deskkit_sdk::FlatNodeKind::HStack));
        assert_eq!(small[1].style.align, AlignMode::Start);
        assert!(matches!(
            &small[2].kind,
            deskkit_sdk::FlatNodeKind::Text { content, size, .. }
                if content == "東京" && (*size - 13.0).abs() < 0.01
        ));
        assert!(small.iter().any(|n| n.parent == Some(1)
            && matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::Image { asset_id, .. } if asset_id == "icon:sun:warning:plain@28"
            )));
        let small_texts: Vec<&str> = small
            .iter()
            .filter_map(|n| match &n.kind {
                deskkit_sdk::FlatNodeKind::Text { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(small_texts, ["東京", "21°", "晴朗", "最高 24°  最低 15°"]);
    }

    /// 4x4 / 6x4 的預報清單皆使用 `RangeBar` 溫度區間條並與卡片底緣對齊。
    fn assert_bottom_anchored(large: &[deskkit_sdk::FlatUiNode], wide: &[deskkit_sdk::FlatUiNode]) {
        // 4x4：預報清單是根直欄最後一個子節點，採 SpaceBetween 均勻分佈貼底
        let forecast = large.iter().rev().find(|n| n.parent == Some(0));
        assert!(
            forecast.is_some_and(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::VStack)
                && n.style.justify == JustifyMode::SpaceBetween
                && (n.style.gap - LARGE_FORECAST_ROW_GAP).abs() < 0.01)
        );
        // 4x4 / 6x4 的每一列預報都含 RangeBar
        assert!(
            large
                .iter()
                .any(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::RangeBar { .. }))
        );
        assert!(
            wide.iter()
                .any(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::RangeBar { .. }))
        );
        // 6x4：根橫列是左欄、垂直分隔線與右欄
        assert!(matches!(wide[0].kind, deskkit_sdk::FlatNodeKind::HStack));
        assert_eq!(
            wide.iter()
                .filter(
                    |n| n.parent == Some(0) && matches!(n.kind, deskkit_sdk::FlatNodeKind::VStack)
                )
                .count(),
            2
        );
        assert!(wide.iter().any(|n| n.parent == Some(0)
            && matches!(
                n.kind,
                deskkit_sdk::FlatNodeKind::Divider { vertical: true }
            )));
    }

    #[test]
    fn large_details_and_forecast_have_room_between_them() {
        let ctx = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        let forecast_rows = |flat: &[deskkit_sdk::FlatUiNode]| {
            let list = flat
                .iter()
                .rev()
                .find(|n| n.parent == Some(0))
                .map(|n| n.id);
            flat.iter().filter(|n| n.parent == list).count()
        };
        // 顯示明細：標題列、主氣溫、分隔線、三欄明細、分隔線、4 日含區間條預報
        let mut w = live_widget();
        let flat = w.on_render_flat(&ctx);
        assert_eq!(forecast_rows(&flat), LARGE_FORECAST_DAYS_WITH_DETAILS);
        assert_eq!(
            flat.iter()
                .filter(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::RangeBar { .. }))
                .count(),
            LARGE_FORECAST_DAYS_WITH_DETAILS
        );
        let root_kinds: Vec<&deskkit_sdk::FlatNodeKind> = flat
            .iter()
            .filter(|n| n.parent == Some(0))
            .map(|n| &n.kind)
            .collect();
        assert!(matches!(
            root_kinds[..],
            [
                deskkit_sdk::FlatNodeKind::HStack,
                deskkit_sdk::FlatNodeKind::HStack,
                deskkit_sdk::FlatNodeKind::Divider { vertical: false },
                deskkit_sdk::FlatNodeKind::HStack,
                deskkit_sdk::FlatNodeKind::Divider { vertical: false },
                deskkit_sdk::FlatNodeKind::VStack,
            ]
        ));
        // 預報各列的天氣圖示方框一致（字級 16，約 18 DIP）
        assert!(flat.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, size, .. }
                if content == "[cloud]" && (*size - FORECAST_ICON_SIZE).abs() < 0.01
        )));
        // 不顯示明細：沒有明細列，預報維持 5 天
        assert!(w.on_config_changed("show_details = false").is_ok());
        let flat = w.on_render_flat(&ctx);
        assert_eq!(forecast_rows(&flat), LARGE_FORECAST_DAYS);
        assert_eq!(
            flat.iter()
                .filter(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::RangeBar { .. }))
                .count(),
            LARGE_FORECAST_DAYS
        );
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
                deskkit_sdk::FlatNodeKind::Text { content, .. }
                    if content == "今天" || content.starts_with('週') =>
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
                deskkit_sdk::FlatNodeKind::Text { content, .. } => Some(content),
                _ => None,
            })
            .collect();
        // 12/17 為週四：即時資料的 12/19、12/20 欄位改顯示週五、週六
        assert!(texts.contains(&"週五".to_string()), "{texts:?}");
        assert!(texts.contains(&"週六".to_string()), "{texts:?}");
        assert!(!texts.contains(&"明天".to_string()), "{texts:?}");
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

        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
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
                deskkit_sdk::FlatNodeKind::Text { content, .. } if content.contains("05/0")
            )));
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::Text { content, .. } if content.starts_with('週')
            )));
            // 溫度區間、濕度與風速皆為純數字，不使用進度條
            assert!(
                !flat
                    .iter()
                    .any(|n| matches!(&n.kind, deskkit_sdk::FlatNodeKind::ProgressBar { .. }))
            );
        }
        // 各尺寸卡面都不放按鈕（重新整理、單位與外觀切換皆不上卡面，動作仍保留）；
        // 標題為根節點下第一個純文字（或標題列內唯一的文字），與其他卡片同高
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let flat = texts_and_bars(&w, size);
            assert!(
                !flat
                    .iter()
                    .any(|n| matches!(&n.kind, deskkit_sdk::FlatNodeKind::Button { .. })),
                "{size:?}"
            );
        }
        assert_small_header(&texts_and_bars(&w, WidgetSize::Small2x2));
        // 6x4：預報列改用 RangeBar（不再在列內留 Spacer 空白峽谷），且右欄採 SpaceBetween 平均分佈
        let wide = texts_and_bars(&w, WidgetSize::XLarge6x4);
        assert_eq!(
            wide.iter()
                .filter(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::RangeBar { .. }))
                .count(),
            3
        );
        // 6x4 右欄採 SpaceBetween、第一個子節點就是小標（與左上城市標題同列，不留頂端空白）
        let right = wide.iter().rev().find(|n| n.parent == Some(0));
        assert!(right.is_some_and(|n| n.style.justify == JustifyMode::SpaceBetween));
        assert!(
            wide.iter()
                .find(|n| n.parent == right.map(|r| r.id))
                .is_some_and(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::Text { content, .. } if content == "5 日預報"
                ))
        );
        assert_inline_icons(&wide, &texts_and_bars(&w, WidgetSize::Medium4x2));
        // 4x4：明細為溫度區下方一列四欄（標籤 12 DIP、數值 13 DIP）
        let large = texts_and_bars(&w, WidgetSize::Large4x4);
        assert_bottom_anchored(&large, &wide);
        assert!(large.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, size, .. }
                if content == "體感" && (*size - FONT_SECONDARY_MIN_DIP).abs() < 0.01
        )));
        assert!(large.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, size, .. }
                if content == "54%" && (*size - 13.0).abs() < 0.01
        )));
        assert!(wide.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, size, .. }
                if content == "[sun]" && (*size - FORECAST_ICON_SIZE).abs() < 0.01
        )));

        // 點按同步當下無可見內容改變：回傳 false（宿主 action 仍送達）
        assert!(!w.on_action("sync_weather"));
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

    /// 沒有資料時每個尺寸與樣式都是同一種骨架：城市、一行說明、灰色圖示與空軌道，沒有任何數字。
    #[test]
    fn empty_cards_keep_the_skeleton_without_any_numbers() {
        let mut updating = WeatherWidget::default();
        assert_eq!(updating.sync_state(), SyncState::NoData);
        assert!(updating.on_wakeup(1_800_000_000_000), "開始更新要重繪");
        assert_eq!(updating.sync_state(), SyncState::Updating);
        let mut failed = WeatherWidget::default();
        failed.parse_live_state("台北|");
        let cases = [
            (WeatherWidget::default(), "無資料"),
            (updating, "更新中…"),
            (failed, "無法取得天氣"),
        ];
        for (mut w, message) in cases {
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
                    assert_eq!(texts.iter().filter(|t| *t == message).count(), 1, "{label}");
                    assert!(texts.contains(&"台北".to_string()), "{label}");
                    assert!(
                        !texts.iter().any(|t| t != "5 日預報"
                            && (t.contains(|c: char| c.is_ascii_digit()) || t.contains("--"))),
                        "{label}"
                    );
                    for node in &flat {
                        match &node.kind {
                            FlatNodeKind::Text { content, color, .. }
                                if content.starts_with('[') =>
                            {
                                assert_eq!(*color, SemanticColor::Tertiary, "{label}");
                            }
                            FlatNodeKind::ProgressBar { ratio, .. } => {
                                assert!(ratio.abs() < f32::EPSILON, "{label}");
                            }
                            other => assert!(
                                !matches!(
                                    other,
                                    FlatNodeKind::RangeBar { .. } | FlatNodeKind::Image { .. }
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

    /// 降雨機率：0% 是真實數值；缺欄（舊版宿主）、空白與超出範圍的值都是未知。
    #[test]
    fn chance_of_rain_is_shown_on_every_size_above_the_smallest() {
        let mut w = WeatherWidget::default();
        assert!(
            w.on_init(
                "weather_live_state = 台北|26|28|66|14|2|29|21|今天,2,29,21,35;12/19,0,31,22,0;\
                 12/20,61,25,20,100;12/21,3,27,21;12/22,1,29,22,140"
            )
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
        // 明細一次、每日一次
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let shown = texts(&w, size);
            assert_eq!(count(&shown, "35%"), 2, "{size:?} {shown:?}");
            assert_eq!(count(&shown, "降雨機率"), 1, "{size:?}");
            assert!(count(&shown, "0%") == 1 && count(&shown, "100%") == 1);
            assert!(count(&shown, "--") >= 1, "{size:?} 未知不是 0%");
        }
        assert_eq!(count(&texts(&w, WidgetSize::Medium4x2), "100%"), 1);
        assert_eq!(count(&texts(&w, WidgetSize::Small2x2), "35%"), 0);
        // 關閉明細只影響明細
        assert!(w.on_config_changed("show_details = false").is_ok());
        let shown = texts(&w, WidgetSize::Large4x4);
        assert!(count(&shown, "35%") == 1 && count(&shown, "降雨機率") == 0);
        // 極簡只有今天的一個數值；氣象指標的 4×2 沒有預報列，放在明細
        for (style, expected) in [("minimal", "降雨機率 35%"), ("metrics", "35%")] {
            assert!(
                w.on_config_changed(&format!("display_style = {style}"))
                    .is_ok()
            );
            let shown = texts(&w, WidgetSize::Medium4x2);
            assert_eq!(count(&shown, expected), 1, "{shown:?}");
        }
        assert!(w.on_config_changed("display_style = minimal").is_ok());
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let shown = texts(&w, size);
            assert_eq!(count(&shown, "降雨機率 35%"), 1, "{size:?}");
            assert_eq!(count(&shown, "100%"), 0, "{size:?}");
        }
    }

    /// 2×2 以外每個尺寸與樣式都看得到今天的降雨機率；低機率用次要色，不強調。
    #[test]
    fn every_larger_size_shows_todays_rain_chance() {
        let sizes = [
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ];
        for style in ["standard", "minimal", "metrics"] {
            let mut w = live_widget();
            assert!(
                w.on_config_changed(&format!("display_style = {style}"))
                    .is_ok()
            );
            for size in sizes {
                let ctx = FrameContext::for_size(size, ThemeMode::Light, 1.0);
                let shown = flat_texts(&w.on_render_flat(&ctx));
                assert!(
                    shown.iter().any(|t| t.contains(RAIN_LABEL)),
                    "{style} {size:?} {shown:?}"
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

    /// 4×4 的指標列：四欄份數相同且不看內容，短數值、最長數值、未知與沒有資料時完全一樣
    /// （相同份數排出相同寬度由 `deskkit-render` 的排版測試把關）。
    #[test]
    fn large_metric_columns_share_the_width_equally() {
        let columns = |config: &str| -> Vec<(f32, bool)> {
            let mut w = WeatherWidget::default();
            assert!(w.on_init(config).is_ok());
            let ctx = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
            let nodes = w.on_render_flat(&ctx);
            // 含有濕度圖示的那一列，往上兩層就是整列
            let parent = |id: u32| nodes.iter().find(|n| n.id == id).and_then(|n| n.parent);
            let icon = nodes
                .iter()
                .find(|n| {
                    matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == "[drop]")
                })
                .expect("濕度");
            let row = icon.parent.and_then(parent).and_then(parent);
            nodes
                .iter()
                .filter(|n| n.parent == row)
                .map(|n| (n.style.flex_grow, n.style.flex_basis_zero))
                .collect()
        };
        for style in ["standard", "metrics"] {
            for wire in [
                "",
                "none",
                "台北|5|5|7|3|0|9|1|今天,0,9,1,0",
                "台北|-28|-41|100|128|95|-19|-34|今天,95,-19,-34,100",
                "台北|26|||||||",
            ] {
                let config = format!("display_style = {style}\nweather_live_state = {wire}");
                assert_eq!(columns(&config), [(1.0, true); 4], "{style} {wire}");
            }
        }
    }

    /// 明細各有一個圖示，每張卡片不重複，且是繪製端支援的名稱。
    #[test]
    fn details_have_one_icon_each() {
        let mut w = live_widget();
        assert!(w.on_config_changed("display_style = metrics").is_ok());
        for size in ALL_SIZES {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let shown = flat_texts(&w.on_render_flat(&ctx));
            for icon in ["[thermometer]", "[drop]", "[breeze]", "[umbrella]"] {
                let expected = usize::from(size != WidgetSize::Small2x2 || icon != "[umbrella]");
                let count = shown.iter().filter(|t| *t == icon).count();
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
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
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
        assert!(w.on_wakeup(t0), "「無資料」換成「更新中…」");
        assert!(w.sync_requested);
        assert_eq!(w.last_request_ms, t0);

        // 宿主未回應：逾時窗口過後標記失敗（唯一一次 dirty）
        let t_timeout = t0 + SYNC_TIMEOUT_MS + 1;
        assert!(w.on_wakeup(t_timeout));
        assert!(w.last_failed && !w.sync_requested);
        assert_eq!(w.sync_state(), SyncState::Failed);
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let flat = w.on_render_flat(&ctx);
            let texts = flat_texts(&flat);
            assert!(texts.contains(&"無法取得天氣".to_string()), "{size:?}");
            assert!(texts.contains(&"稍後會自動重試".to_string()), "{size:?}");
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

        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
            let flat = w.on_render_flat(&ctx);
            let texts = flat_texts(&flat);
            // 舊資料仍顯示
            assert!(texts.contains(&"21°".to_string()), "{size:?}");
            // 過期標記為警告語意色
            assert!(
                flat.iter().any(|n| matches!(
                    &n.kind,
                    deskkit_sdk::FlatNodeKind::Text { content, color, .. }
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

    const ALL_SIZES: [WidgetSize; 4] = [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ];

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
                &["standard", "minimal", "metrics"],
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
                "weather_live_state = 台北|26||x|-|?||n/a|今天,2,29,21;12/19,x,,20;12/20,3,27,21"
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
                    texts.contains(&"最高 --  最低 --".to_string()) || style == "metrics",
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
}
