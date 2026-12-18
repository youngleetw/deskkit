//! 官方內建小工具：天氣預報（Apple Weather 風格）。
//!
//! 小工具本身維持零網路直連沙盒，透過宿主授權之 `deskkit-action://weather/sync?<city>`
//! 在背景執行緒以原生 `WinHTTP` 取得 Open-Meteo 即時氣象並透過 `weather_live_state` 回傳渲染。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::time::{
    civil_from_days, days_from_civil, days_in_month, parse_date, parse_host_tz, weekday_from_days,
};
use deskkit_sdk::{
    AlignMode, FlatNodeKind, FrameContext, JustifyMode, SemanticColor, UiNode, Widget, WidgetSize,
    host_open_uri,
};

/// 宿主未提供本機時區時的預設偏移（UTC+8，分鐘）。
const DEFAULT_OFFSET_MINUTES: i32 = 8 * 60;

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
    wmo_code: u16,
    high_c: i32,
    low_c: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WeatherData {
    city: String,
    temp_c: i32,
    feels_like_c: i32,
    humidity_pct: u8,
    wind_kmh: u16,
    wmo_code: u16,
    today_high_c: i32,
    today_low_c: i32,
    daily: Vec<DayForecast>,
    is_live: bool,
}

impl Default for WeatherData {
    fn default() -> Self {
        Self {
            city: "台北".to_string(),
            temp_c: 26,
            feels_like_c: 28,
            humidity_pct: 68,
            wind_kmh: 12,
            wmo_code: 2,
            today_high_c: 29,
            today_low_c: 21,
            daily: vec![
                DayForecast {
                    label: "今天".to_string(),
                    wmo_code: 2,
                    high_c: 29,
                    low_c: 21,
                },
                DayForecast {
                    label: "明天".to_string(),
                    wmo_code: 0,
                    high_c: 30,
                    low_c: 22,
                },
                DayForecast {
                    label: "後天".to_string(),
                    wmo_code: 61,
                    high_c: 25,
                    low_c: 20,
                },
                DayForecast {
                    label: "週四".to_string(),
                    wmo_code: 3,
                    high_c: 27,
                    low_c: 21,
                },
                DayForecast {
                    label: "週五".to_string(),
                    wmo_code: 1,
                    high_c: 29,
                    low_c: 22,
                },
            ],
            is_live: false,
        }
    }
}

/// 天氣預報小工具（支援 2×2 / 4×2 / 4×4 / 6×4 與多風格組合）。
#[derive(Debug)]
pub struct WeatherWidget {
    config_memory: deskkit_sdk::ConfigMemory,
    city_query: String,
    unit: TempUnit,
    style: WeatherStyle,
    show_details: bool,
    data: WeatherData,
    sync_requested: bool,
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
            data: WeatherData::default(),
            sync_requested: false,
            local_offset_minutes: DEFAULT_OFFSET_MINUTES,
        }
    }
}

impl WeatherWidget {
    /// 依 WMO 氣象代碼對應 SF Symbols 風格向量圖示、中文描述與語意色彩。
    ///
    /// 雲朵的色相由繪製端依表面語境決定，傳入色只影響不透明度與高對比單色：
    /// 陰天／有霧採主文字色，不以半透明的次要色讓雲朵比其他天氣圖示更淡。
    #[must_use]
    pub const fn wmo_visual(code: u16) -> (&'static str, &'static str, SemanticColor) {
        match code {
            0 => ("sun", "晴朗", SemanticColor::Warning),
            1 => ("sun", "大致晴朗", SemanticColor::Warning),
            2 => ("cloud_sun", "多雲時晴", SemanticColor::Accent),
            3 => ("cloud", "陰天", SemanticColor::Primary),
            45 | 48 => ("cloud", "有霧", SemanticColor::Primary),
            51..=57 => ("rain", "毛毛雨", SemanticColor::Accent),
            61..=67 | 80..=82 => ("rain", "陣雨", SemanticColor::Accent),
            71..=77 | 85 | 86 => ("snow", "降雪", SemanticColor::Primary),
            95..=99 => ("storm", "雷陣雨", SemanticColor::Danger),
            _ => ("cloud_sun", "多雲", SemanticColor::Accent),
        }
    }

    fn format_temp(&self, celsius: i32) -> String {
        match self.unit {
            TempUnit::Celsius => format!("{celsius}°"),
            TempUnit::Fahrenheit => {
                let f = ((celsius * 9) + 2) / 5 + 32;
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
                            if !self.data.is_live {
                                self.data.city = val.to_string();
                            }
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
                    "weather_live_state" if !val.is_empty() => {
                        self.parse_live_state(val);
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
        if parts.len() < 8 {
            return;
        }
        let city = parts[0].trim();
        let Ok(temp_c) = parts[1].trim().parse::<i32>() else {
            return;
        };
        let feels_like_c = parts[2].trim().parse::<i32>().unwrap_or(temp_c);
        let humidity_pct = parts[3].trim().parse::<u8>().unwrap_or(65).min(100);
        let wind_kmh = parts[4].trim().parse::<u16>().unwrap_or(10);
        let wmo_code = parts[5].trim().parse::<u16>().unwrap_or(2);
        let today_high_c = parts[6].trim().parse::<i32>().unwrap_or(temp_c + 3);
        let today_low_c = parts[7].trim().parse::<i32>().unwrap_or(temp_c - 3);

        let mut daily = Vec::new();
        if let Some(days_raw) = parts.get(8) {
            for item in days_raw.split(';') {
                let cols: Vec<&str> = item.split(',').collect();
                if cols.len() >= 4 {
                    if let (Ok(code), Ok(hi), Ok(lo)) = (
                        cols[1].trim().parse::<u16>(),
                        cols[2].trim().parse::<i32>(),
                        cols[3].trim().parse::<i32>(),
                    ) {
                        daily.push(DayForecast {
                            label: cols[0].trim().to_string(),
                            wmo_code: code,
                            high_c: hi,
                            low_c: lo,
                        });
                    }
                }
            }
        }

        self.data = WeatherData {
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
            daily: if daily.is_empty() {
                self.data.daily.clone()
            } else {
                daily
            },
            is_live: true,
        };
        self.sync_requested = false;
    }

    fn trigger_sync(&mut self) {
        self.sync_requested = true;
        let uri = format!("deskkit-action://weather/sync?{}", self.city_query);
        let _ = host_open_uri(&uri);
    }

    /// 城市標題（13 / 600 主文字色）。
    fn city_title(&self) -> UiNode {
        UiNode::Text {
            content: self.data.city.clone(),
            size: 13.0,
            weight: 600,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 目前天氣的主圖示：以圖片節點的 `@<邊長>` 指定 `side` DIP（行內文字圖示上限只有 22 DIP，
    /// 相對主氣溫太小），採天氣語意色。
    fn hero_icon(&self, side: u8) -> UiNode {
        let (icon, _, color) = Self::wmo_visual(self.data.wmo_code);
        // 不畫圖示色塊：天氣圖示直接與溫度並排，像 Apple 天氣小工具
        UiNode::Image {
            asset_id: format!("icon:{icon}:{}:plain@{side}", color_tone(color)),
            corner_radius: f32::from(side) * 0.25,
        }
    }

    /// 主氣溫旁的天氣圖示：與 `temp_size` 字級數字的視覺中心垂直置中。
    ///
    /// 橫列以文字行框置中，但數字字形的視覺中心比行框中心低約
    /// [`HERO_ICON_DROP_EM`] 倍字級；圖示包進直欄、上方以零高彈性間隔加一段兩倍落差的列距，
    /// 置中後圖示中心恰好下移一個落差（`on_render_flat` 把此直欄的伸展係數歸零，不搶橫列寬度）。
    fn hero_icon_beside(&self, side: u8, temp_size: f32) -> UiNode {
        UiNode::VStack {
            gap: 2.0 * HERO_ICON_DROP_EM * temp_size,
            padding: 0.0,
            children: vec![UiNode::Spacer, self.hero_icon(side)],
        }
    }

    /// 2×2 標題列：左為城市標題，右上角為主天氣圖示（同一列）。
    fn small_header(&self) -> UiNode {
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![
                self.city_title(),
                UiNode::Spacer,
                self.hero_icon(SMALL_HERO_ICON),
            ],
        }
    }

    /// 目前氣溫大數字（卡片焦點）。
    fn hero_temp(&self, size: f32) -> UiNode {
        UiNode::Text {
            content: self.format_temp(self.data.temp_c),
            size,
            weight: 400,
            color: SemanticColor::Primary,
            tabular_nums: true,
            ellipsis: false,
        }
    }

    fn high_low_text(&self) -> String {
        format!(
            "最高 {}  最低 {}",
            self.format_temp(self.data.today_high_c),
            self.format_temp(self.data.today_low_c)
        )
    }

    /// 天氣描述（內文色，不以強調色標示）。
    fn desc_text(&self) -> UiNode {
        let (_, desc, _) = Self::wmo_visual(self.data.wmo_code);
        UiNode::Text {
            content: desc.to_string(),
            size: 13.0,
            weight: 500,
            color: SemanticColor::Primary,
            tabular_nums: false,
            ellipsis: true,
        }
    }

    /// 體感／濕度／風速三項之 `(標籤, 數值)`（皆為純數字，不使用進度條）。
    fn metric_pairs(&self) -> [(&'static str, String); 3] {
        [
            ("體感", self.format_temp(self.data.feels_like_c)),
            ("濕度", format!("{}%", self.data.humidity_pct)),
            ("風速", format!("{} km/h", self.data.wind_kmh)),
        ]
    }

    /// 預報列的低溫／高溫字串；以數字空格補齊位數，讓各列的兩欄數字右緣對齊。
    fn padded_temps(&self, days: &[DayForecast]) -> Vec<(String, String)> {
        let raw: Vec<(String, String)> = days
            .iter()
            .map(|d| (self.format_temp(d.low_c), self.format_temp(d.high_c)))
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

    /// 預報列：星期、天氣圖示；4×4 / 6×4 以 Apple Weather 漸層溫度區間條連接最低與最高溫，
    /// 4×2 窄欄則以彈性間隔對齊右側「低 高」兩欄數字。
    ///
    /// 各列的星期、圖示與補齊位數後的溫度寬度一致，因此不需格線即可逐欄對齊。
    /// `first` 為第一列對應的預報日（今天為 `0`），自該日起列出 `count` 天；
    /// `icon_size` 為圖示所用字級（行內圖示邊長約為字級 1.12 倍、上限 22 DIP）。
    fn forecast_rows(
        &self,
        (first, count): (usize, usize),
        now_ms: u64,
        size: f32,
        icon_size: f32,
        with_range_bar: bool,
    ) -> Vec<UiNode> {
        let days: Vec<DayForecast> = self
            .data
            .daily
            .iter()
            .skip(first)
            .take(count)
            .cloned()
            .collect();
        let temps = self.padded_temps(&days);
        let today = local_today(now_ms, self.local_offset_minutes);
        let week_low = days
            .iter()
            .map(|d| d.low_c)
            .min()
            .unwrap_or(self.data.today_low_c);
        let week_high = days
            .iter()
            .map(|d| d.high_c)
            .max()
            .unwrap_or(self.data.today_high_c)
            .max(week_low + 1);
        days.iter()
            .zip(temps)
            .enumerate()
            .map(|(offset, (day, (low, high)))| {
                let index = first + offset;
                let (icon, _, color) = Self::wmo_visual(day.wmo_code);
                let mut children = vec![
                    body_text(forecast_day_label(index, &day.label, today), size),
                    icon_text(icon, color, icon_size),
                ];
                if with_range_bar {
                    #[allow(clippy::cast_precision_loss)]
                    let bar = UiNode::temp_range_bar(
                        day.low_c as f32,
                        day.high_c as f32,
                        week_low as f32,
                        week_high as f32,
                        (index == 0).then_some(self.data.temp_c as f32),
                    );
                    children.push(UiNode::caption(low, size, true));
                    children.push(bar);
                    children.push(body_text(high, size));
                } else {
                    children.push(UiNode::Spacer);
                    children.push(UiNode::caption(low, size, true));
                    children.push(body_text(high, size));
                }
                UiNode::HStack {
                    gap: if with_range_bar { 8.0 } else { 10.0 },
                    padding: 0.0,
                    children,
                }
            })
            .collect()
    }

    /// 體感／濕度／風速三欄指標列（標籤 11 DIP 次要色在上、數值在下），供 4×4 與 6×4 共用。
    fn metrics_strip(&self, value_size: f32) -> UiNode {
        UiNode::HStack {
            gap: 10.0,
            padding: 0.0,
            children: self
                .metric_pairs()
                .into_iter()
                .map(|(label, value)| UiNode::VStack {
                    gap: 1.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::caption(label, 11.0, false),
                        body_text(value, value_size),
                    ],
                })
                .collect(),
        }
    }

    /// 2×2：標題列（城市 + 右上角天氣圖示），主氣溫下方只留天氣描述與高低溫。
    fn render_small(&self) -> UiNode {
        let mut children = vec![self.small_header()];
        match self.style {
            WeatherStyle::Minimal => {
                children.push(UiNode::Spacer);
                children.push(self.hero_temp(44.0));
                children.push(UiNode::caption(self.high_low_text(), 11.0, true));
            }
            WeatherStyle::Metrics => {
                children.push(self.hero_temp(34.0));
                children.push(UiNode::Spacer);
                for (label, value) in self.metric_pairs() {
                    children.push(detail_row(label, value, 11.0));
                }
            }
            WeatherStyle::Standard => {
                children.push(UiNode::Spacer);
                children.push(self.hero_temp(40.0));
                children.push(self.desc_text());
                children.push(UiNode::caption(self.high_low_text(), 11.0, true));
            }
        }
        UiNode::VStack {
            gap: 1.0,
            padding: 16.0,
            children,
        }
    }

    /// 4×2 預報的第一天：左側摘要已有今天的最高／最低溫，預報自明天起列出接下來 4 天；
    /// 資料只有今天一天時仍列今天（右欄不留白）。
    fn medium_first_day(&self) -> usize {
        usize::from(self.data.daily.len() > 1)
    }

    /// 4×2：左欄城市、主氣溫、天氣描述與今天高低溫；右欄（標準樣式）為明天起 4 天預報。
    fn render_medium(&self, now_ms: u64) -> UiNode {
        let (icon, _, color) = Self::wmo_visual(self.data.wmo_code);
        let left = UiNode::VStack {
            gap: 1.0,
            padding: 0.0,
            children: vec![
                self.city_title(),
                self.hero_temp(40.0),
                UiNode::Spacer,
                UiNode::HStack {
                    gap: 6.0,
                    padding: 0.0,
                    children: vec![
                        icon_text(icon, color, 13.0),
                        self.desc_text(),
                        UiNode::Spacer,
                    ],
                },
                UiNode::caption(self.high_low_text(), 11.0, true),
            ],
        };

        // 卡面不放按鈕（重新整理由宿主背景同步與 `sync_weather` 動作觸發）：
        // 四列預報從標題高度排到卡片底緣，列與列之間平均分配剩餘高度
        let mut right = Vec::new();
        match self.style {
            WeatherStyle::Standard => {
                for (idx, row) in self
                    .forecast_rows(
                        (self.medium_first_day(), 4),
                        now_ms,
                        12.0,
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
                right.push(UiNode::Spacer);
                for (label, value) in self.metric_pairs() {
                    right.push(detail_row(label, value, 12.0));
                }
            }
        }

        UiNode::HStack {
            gap: 20.0,
            padding: 16.0,
            children: vec![
                left,
                UiNode::VStack {
                    gap: 4.0,
                    padding: 0.0,
                    children: right,
                },
            ],
        }
    }

    fn render_large(&self, now_ms: u64) -> UiNode {
        // 主視覺：氣溫、天氣圖示，右側緊接天氣描述與高低溫（兩行）
        let hero = UiNode::HStack {
            gap: 12.0,
            padding: 0.0,
            children: vec![
                self.hero_temp(LARGE_HERO_TEMP),
                self.hero_icon_beside(LARGE_HERO_ICON, LARGE_HERO_TEMP),
                UiNode::VStack {
                    gap: 2.0,
                    padding: 0.0,
                    children: vec![
                        self.desc_text(),
                        UiNode::caption(self.high_low_text(), 11.0, true),
                    ],
                },
            ],
        };

        // 標題列只有純文字標題（卡面不放重新整理鈕）；天氣圖示置於氣溫旁
        let header = UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![self.city_title(), UiNode::Spacer],
        };
        let mut children = vec![header, hero];
        let days = if self.show_details {
            children.push(UiNode::divider());
            // 溫度區下方一整列三欄：標籤 11 DIP 次要色在上、數值 13 DIP 在下
            children.push(self.metrics_strip(13.0));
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
            children: self.forecast_rows((0, days), now_ms, 12.0, FORECAST_ICON_SIZE, true),
        });
        UiNode::VStack {
            gap: 10.0,
            padding: 16.0,
            children,
        }
    }

    fn render_xlarge(&self, now_ms: u64, _height_dip: f32) -> UiNode {
        // 左欄上半：城市標題緊接氣溫主視覺（旁為 40 DIP 天氣圖示）、描述與高低溫，
        // 標題不再外包 HStack，避免被多餘伸展拉斷「城市＋氣溫」群組關係
        let mut left = vec![
            self.city_title(),
            UiNode::VStack {
                gap: 2.0,
                padding: 0.0,
                children: vec![
                    UiNode::HStack {
                        gap: 12.0,
                        padding: 0.0,
                        children: vec![
                            self.hero_temp(XLARGE_HERO_TEMP),
                            self.hero_icon_beside(XLARGE_HERO_ICON, XLARGE_HERO_TEMP),
                            UiNode::Spacer,
                        ],
                    },
                    UiNode::Text {
                        content: Self::wmo_visual(self.data.wmo_code).1.to_string(),
                        size: 15.0,
                        weight: 500,
                        color: SemanticColor::Primary,
                        tabular_nums: false,
                        ellipsis: true,
                    },
                    UiNode::caption(self.high_low_text(), 12.0, true),
                ],
            },
        ];
        if self.show_details {
            // 左欄下半：以細分隔線承接與 4×4 一致的三欄指標列（體感／濕度／風速），
            // 不再用空白過大的寬表格拉伸
            left.push(UiNode::Spacer);
            left.push(UiNode::divider());
            left.push(self.metrics_strip(12.0));
        }

        // 右欄：小標與左上城市標題同列，其下五日預報各含漸層溫度區間條並以細分隔線區隔
        let rows = self.forecast_rows(
            (0, WIDE_FORECAST_DAYS),
            now_ms,
            12.0,
            FORECAST_ICON_SIZE,
            true,
        );
        let mut right = vec![UiNode::caption("5 日預報", WIDE_CAPTION_SIZE, true)];
        for (idx, row) in rows.into_iter().enumerate() {
            if idx > 0 {
                right.push(UiNode::divider());
            }
            right.push(row);
        }

        // 根橫列為左欄｜垂直細分隔線｜右欄（`on_render_flat` 依 1.05 : 1.30 分配寬度）
        UiNode::HStack {
            gap: 16.0,
            padding: 16.0,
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

/// 2×2 標題列右側主天氣圖示的邊長 (DIP)。
const SMALL_HERO_ICON: u8 = 28;
/// 4×4 主氣溫字級 (DIP)。
const LARGE_HERO_TEMP: f32 = 44.0;
/// 4×4 主氣溫旁天氣圖示的邊長 (DIP)：約為主氣溫行高的一半，不像附註。
const LARGE_HERO_ICON: u8 = 34;
/// 6×4 主氣溫字級 (DIP)。
const XLARGE_HERO_TEMP: f32 = 56.0;
/// 6×4 主氣溫旁天氣圖示的邊長 (DIP)：約為主氣溫行高的一半。
const XLARGE_HERO_ICON: u8 = 40;
/// 主氣溫數字字形視覺中心低於文字行框中心的距離（相對字級）：
/// 行框上方含字型上緣留白、數字只佔大寫高度，實測約 0.12 倍字級。
const HERO_ICON_DROP_EM: f32 = 0.12;

/// 語意色對應圖片節點 `icon:<名稱>:<色調>` 的色調字串。
const fn color_tone(color: SemanticColor) -> &'static str {
    match color {
        SemanticColor::Primary => "primary",
        SemanticColor::Secondary | SemanticColor::Tertiary => "secondary",
        SemanticColor::Accent | SemanticColor::Purple => "accent",
        SemanticColor::Success => "success",
        SemanticColor::Warning => "warning",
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
/// 4×4 顯示體感／濕度／風速時的預報天數。
const LARGE_FORECAST_DAYS_WITH_DETAILS: usize = 4;
/// 4×4 不顯示明細時的預報天數。
const LARGE_FORECAST_DAYS: usize = 5;
/// 6×4 左欄（現況與三欄指標）的寬度配比。
const XLARGE_LEFT_GROW: f32 = 1.05;
/// 6×4 右欄（5 日區間條預報）的寬度配比。
const XLARGE_RIGHT_GROW: f32 = 1.30;

/// 內文文字（500 字重、主文字色、等寬數字）。
fn body_text(content: impl Into<String>, size: f32) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight: 500,
        color: SemanticColor::Primary,
        tabular_nums: true,
        ellipsis: false,
    }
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

/// 「標籤 …… 數值」純數字列。
fn detail_row(label: &str, value: String, size: f32) -> UiNode {
    UiNode::HStack {
        gap: 8.0,
        padding: 0.0,
        children: vec![
            UiNode::caption(label, size, false),
            UiNode::Spacer,
            body_text(value, size),
        ],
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

    fn on_wakeup(&mut self, _timestamp_ms: u64) -> bool {
        if !self.data.is_live && !self.sync_requested {
            self.trigger_sync();
        }
        false
    }

    fn on_action(&mut self, action_id: &str) -> bool {
        match action_id {
            "sync_weather" => {
                self.trigger_sync();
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
            // 標題、主氣溫與三欄指標橫列皆維持內容高度（不搶佔預報清單空間）
            for child in nodes.iter_mut().filter(|n| n.parent == Some(0)) {
                if matches!(child.kind, FlatNodeKind::HStack) {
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
            // 6×4 左右欄以 1.05 : 1.30 分配寬度；右欄採平均分佈，小標貼頂、末列貼底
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
            // 左欄內主視覺組與底部三欄指標皆固定內容高度，讓唯一 Spacer 承擔中段呼吸留白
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
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => self.render_medium(ctx.timestamp_ms),
            WidgetSize::Large4x4 => self.render_large(ctx.timestamp_ms),
            WidgetSize::XLarge6x4 => self.render_xlarge(ctx.timestamp_ms, ctx.height_dip),
        }
    }
}

deskkit_sdk::export_widget!(WeatherWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::ThemeMode;

    use super::*;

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
        assert_eq!(images, ["icon:sun:warning:plain@40"]);
        // 4x2 與 6x4：預報圖示一律字級 16（行內圖示方框約 18 DIP）；
        // 4x2 左欄另有一個與天氣描述同字級（13）的目前天氣圖示，不屬於預報列
        let forecast_medium: Vec<deskkit_sdk::FlatUiNode> = medium
            .iter()
            .filter(|n| {
                !matches!(&n.kind, deskkit_sdk::FlatNodeKind::Text { size, .. } if (*size - 13.0).abs() < 0.01)
            })
            .cloned()
            .collect();
        for flat in [wide, forecast_medium.as_slice()] {
            let sizes: Vec<f32> = flat
                .iter()
                .filter_map(|n| match &n.kind {
                    deskkit_sdk::FlatNodeKind::Text { content, size, .. }
                        if content.starts_with('[') && content.ends_with(']') =>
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
        let mut w = WeatherWidget::default();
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
        let w = WeatherWidget::default();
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
        let mut single = WeatherWidget::default();
        single.data.daily.truncate(1);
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
        let mut w = WeatherWidget::default();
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
        // 12/17 為週四：預設資料的「明天」「後天」列改顯示週五、週六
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
        assert!(w.data.is_live);
        assert_eq!(w.data.city, "東京");
        assert_eq!(w.data.temp_c, 21);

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
        // 4x4：體感／濕度／風速為溫度區下方一列三欄（標籤 11 DIP、數值 13 DIP）
        let large = texts_and_bars(&w, WidgetSize::Large4x4);
        assert_bottom_anchored(&large, &wide);
        assert!(large.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, size, .. }
                if content == "體感" && (*size - 11.0).abs() < 0.01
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

        assert!(w.on_action("sync_weather"));
        assert!(w.on_action("toggle_unit"));
        assert_eq!(w.format_temp(20), "68°");
        assert!(w.on_action("cycle_style"));
    }
}
