//! 官方內建小工具：天氣預報（Apple Weather 風格）。
//!
//! 小工具本身維持零網路直連沙盒，透過宿主授權之 `deskkit-action://weather/sync?<city>`
//! 在背景執行緒以原生 `WinHTTP` 取得 Open-Meteo 即時氣象並透過 `weather_live_state` 回傳渲染。

#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]

use deskkit_sdk::{FrameContext, SemanticColor, UiNode, Widget, WidgetSize, host_open_uri};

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
        }
    }
}

impl WeatherWidget {
    /// 依 WMO 氣象代碼對應 SF Symbols 風格向量圖示、中文描述與語意色彩。
    #[must_use]
    pub const fn wmo_visual(code: u16) -> (&'static str, &'static str, SemanticColor) {
        match code {
            0 => ("sun", "晴朗", SemanticColor::Warning),
            1 => ("sun", "大致晴朗", SemanticColor::Warning),
            2 => ("cloud_sun", "多雲時晴", SemanticColor::Accent),
            3 => ("cloud", "陰天", SemanticColor::Secondary),
            45 | 48 => ("cloud", "有霧", SemanticColor::Secondary),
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

    /// 目前天氣的大圖示（行內圖示上限 22 DIP，採天氣語意色；不帶底色方塊）。
    fn hero_icon(&self) -> UiNode {
        let (icon, _, color) = Self::wmo_visual(self.data.wmo_code);
        UiNode::Text {
            content: format!("[{icon}]"),
            size: 22.0,
            weight: 500,
            color,
            tabular_nums: false,
            ellipsis: false,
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

    fn header_row(&self) -> UiNode {
        UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![self.city_title(), UiNode::Spacer, self.hero_icon()],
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

    fn sync_button() -> UiNode {
        symbol_button("sync_weather", "refresh")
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

    /// 預報列：星期、天氣圖示（可附描述），右側為「低 高」兩欄數字。
    ///
    /// 各列的星期、圖示與補齊位數後的溫度寬度一致，因此不需格線即可逐欄對齊。
    /// `icon_size` 為圖示所用字級（行內圖示邊長約為字級 1.12 倍、上限 22 DIP）。
    fn forecast_rows(
        &self,
        count: usize,
        now_ms: u64,
        size: f32,
        icon_size: f32,
        with_desc: bool,
    ) -> Vec<UiNode> {
        let days: Vec<DayForecast> = self.data.daily.iter().take(count).cloned().collect();
        let temps = self.padded_temps(&days);
        days.iter()
            .zip(temps)
            .map(|(day, (low, high))| {
                let (icon, desc, color) = Self::wmo_visual(day.wmo_code);
                let mut children = vec![
                    body_text(weekday_label(&day.label, now_ms), size),
                    icon_text(icon, color, icon_size),
                ];
                if with_desc {
                    children.push(UiNode::caption(desc, size - 1.0, false));
                }
                children.push(UiNode::Spacer);
                children.push(UiNode::caption(low, size, true));
                children.push(body_text(high, size));
                UiNode::HStack {
                    gap: 10.0,
                    padding: 0.0,
                    children,
                }
            })
            .collect()
    }

    fn render_small(&self) -> UiNode {
        let mut children = vec![self.header_row()];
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

        // 右上角：重新整理小鈕（卡面唯一按鈕）
        let mut right = vec![UiNode::HStack {
            gap: 6.0,
            padding: 0.0,
            children: vec![UiNode::Spacer, Self::sync_button()],
        }];
        match self.style {
            WeatherStyle::Standard => {
                right.extend(self.forecast_rows(4, now_ms, 12.0, MEDIUM_ROW_ICON_SIZE, false));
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
                self.hero_temp(44.0),
                self.hero_icon(),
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

        // 標題列右上角為卡面唯一按鈕（重新整理）；天氣圖示改置於氣溫旁
        let header = UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![self.city_title(), UiNode::Spacer, Self::sync_button()],
        };
        let mut children = vec![header, hero];
        if self.show_details {
            // 溫度區下方一整列三欄：標籤 11 DIP 次要色在上、數值 13 DIP 在下
            children.push(UiNode::HStack {
                gap: 12.0,
                padding: 0.0,
                children: self
                    .metric_pairs()
                    .into_iter()
                    .map(|(label, value)| UiNode::VStack {
                        gap: 1.0,
                        padding: 0.0,
                        children: vec![UiNode::caption(label, 11.0, false), body_text(value, 13.0)],
                    })
                    .collect(),
            });
        }
        children.extend(self.forecast_rows(5, now_ms, 12.0, 16.0, true));
        UiNode::VStack {
            gap: 9.0,
            padding: 16.0,
            children,
        }
    }

    fn render_xlarge(&self, now_ms: u64) -> UiNode {
        // 標題列橫跨全寬，右上角為卡面唯一按鈕（重新整理）
        let header = UiNode::HStack {
            gap: 8.0,
            padding: 0.0,
            children: vec![self.city_title(), UiNode::Spacer, Self::sync_button()],
        };

        // 左欄上半：氣溫主視覺（旁為行內天氣圖示，取行內圖示的最大尺寸；
        // 圖片節點必帶底色方塊，看起來像 App 圖示，因此不用）、描述與高低溫
        let mut left = vec![UiNode::VStack {
            gap: 4.0,
            padding: 0.0,
            children: vec![
                UiNode::HStack {
                    gap: 14.0,
                    padding: 0.0,
                    children: vec![self.hero_temp(64.0), self.hero_icon(), UiNode::Spacer],
                },
                UiNode::Text {
                    content: Self::wmo_visual(self.data.wmo_code).1.to_string(),
                    size: 15.0,
                    weight: 500,
                    color: SemanticColor::Primary,
                    tabular_nums: false,
                    ellipsis: true,
                },
                UiNode::caption(self.high_low_text(), 13.0, true),
            ],
        }];
        if self.show_details {
            // 左欄下半：體感／濕度／風速三列貼齊欄底，列高與列距和右欄預報列完全相同，
            // 因此與右欄最後三列逐列對齊
            let mut details = vec![UiNode::Spacer];
            for (label, value) in self.metric_pairs() {
                details.push(aligned_detail_row(label, value));
            }
            left.push(UiNode::VStack {
                gap: WIDE_ROW_GAP,
                padding: 0.0,
                children: details,
            });
        }

        // 右欄：小標 + 五日預報，以固定列距（約 42 DIP）排列並貼齊欄底
        let mut right = vec![UiNode::Spacer, UiNode::caption("5 日預報", 12.0, true)];
        right.extend(self.forecast_rows(5, now_ms, 13.0, WIDE_ROW_ICON_SIZE, true));

        // 內容區高度取兩欄內容較高者（不拉滿卡片），剩餘空間留在卡片底部
        UiNode::VStack {
            gap: 8.0,
            padding: 16.0,
            children: vec![
                header,
                UiNode::HStack {
                    gap: 24.0,
                    padding: 0.0,
                    children: vec![
                        UiNode::VStack {
                            gap: 0.0,
                            padding: 0.0,
                            children: left,
                        },
                        UiNode::VStack {
                            gap: WIDE_ROW_GAP,
                            padding: 0.0,
                            children: right,
                        },
                    ],
                },
            ],
        }
    }
}

/// 4×2 預報列的圖示字級：行內圖示邊長為字級 1.12 倍，14.5 即約 16 DIP。
const MEDIUM_ROW_ICON_SIZE: f32 = 14.5;

/// 6×4 預報列與明細列共用的圖示字級：純圖示文字節點的高度固定為字級 1.32 倍（約 23.8 DIP），
/// 兩種列都以它作為最高元素，列高才會完全一致。
const WIDE_ROW_ICON_SIZE: f32 = 18.0;
/// 6×4 預報列與明細列的列間距 (DIP)：列高約 23.8 + 18 = 約 42 DIP 列距。
const WIDE_ROW_GAP: f32 = 18.0;

/// 6×4 左欄「標籤 …… 數值」列：中間墊一個與預報列圖示等高的空白節點，
/// 讓列高與右欄預報列一致（橫列預設兩端對齊，標籤靠左、數值靠右）。
fn aligned_detail_row(label: &str, value: String) -> UiNode {
    UiNode::HStack {
        gap: 8.0,
        padding: 0.0,
        children: vec![
            UiNode::caption(label, 13.0, false),
            UiNode::caption("", WIDE_ROW_ICON_SIZE, false),
            body_text(value, 13.0),
        ],
    }
}

/// 純圖示膠囊按鈕。
fn symbol_button(action_id: &str, icon: &str) -> UiNode {
    UiNode::Button {
        action_id: action_id.to_string(),
        label: String::new(),
        icon: Some(icon.to_string()),
    }
}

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

/// 由 1970-01-01 起算的天數換算西元年月日（Howard Hinnant `civil_from_days` 演算法）。
const fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

/// 西元年月日換算為 1970-01-01 起算的天數（`days_from_civil` 演算法）。
const fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 將預報日期標籤（`05/02`、`5-2`、`2026-05-02`）轉為星期（`週六`）；
/// 已是文字（`今天`、`週四`）或無法解析時原樣回傳。未帶年份者取最接近目前日期的年份。
fn weekday_label(label: &str, now_ms: u64) -> String {
    const NAMES: [&str; 7] = ["週日", "週一", "週二", "週三", "週四", "週五", "週六"];
    let parts: Vec<i64> = label
        .split(['/', '-'])
        .map(|p| p.trim().parse::<i64>().unwrap_or(-1))
        .collect();
    let now_days = i64::try_from(now_ms / 86_400_000).unwrap_or(0);
    let (now_year, now_month, _) = civil_from_days(now_days);
    let (year, month, day) = match parts[..] {
        [y, m, d] => (y, m, d),
        [m, d] => {
            let year = if m - now_month > 6 {
                now_year - 1
            } else if now_month - m > 6 {
                now_year + 1
            } else {
                now_year
            };
            (year, m, d)
        }
        _ => return label.to_string(),
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || year < 1 {
        return label.to_string();
    }
    // 1970-01-01 為星期四（索引 4）
    let idx = (days_from_civil(year, month, day) + 4).rem_euclid(7);
    usize::try_from(idx)
        .ok()
        .and_then(|i| NAMES.get(i))
        .map_or_else(|| label.to_string(), |name| (*name).to_string())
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

    fn on_render(&self, ctx: &FrameContext) -> UiNode {
        match ctx.size {
            WidgetSize::Small2x2 => self.render_small(),
            WidgetSize::Medium4x2 => self.render_medium(ctx.timestamp_ms),
            WidgetSize::Large4x4 => self.render_large(ctx.timestamp_ms),
            WidgetSize::XLarge6x4 => self.render_xlarge(ctx.timestamp_ms),
        }
    }
}

deskkit_sdk::export_widget!(WeatherWidget);

#[cfg(test)]
mod tests {
    use deskkit_sdk::ThemeMode;

    use super::*;

    fn assert_inline_icons(wide: &[deskkit_sdk::FlatUiNode], medium: &[deskkit_sdk::FlatUiNode]) {
        // 主氣溫旁為行內天氣圖示（22 字級、天氣語意色），不使用帶底色方塊的圖片節點
        assert!(
            !wide
                .iter()
                .any(|n| matches!(&n.kind, deskkit_sdk::FlatNodeKind::Image { .. }))
        );
        assert!(wide.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, size, color: SemanticColor::Warning, .. }
                if content == "[sun]" && (*size - 22.0).abs() < 0.01
        )));
        // 4x2：預報圖示字級 14.5（行內圖示約 16 DIP）
        assert!(medium.iter().any(|n| matches!(
            &n.kind,
            deskkit_sdk::FlatNodeKind::Text { content, size, .. }
                if content.starts_with('[') && content.ends_with(']') && *size * 1.12 >= 16.0
        )));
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

        // 2026-12-10（週四）為基準：未帶年份的日期取最接近的年份後換算星期
        let now_ms = 1_796_860_800_000_u64;
        assert_eq!(weekday_label("12/10", now_ms), "週四");
        assert_eq!(weekday_label("12/12", now_ms), "週六");
        assert_eq!(weekday_label("01/01", now_ms), "週五"); // 跨年：2027-01-01
        assert_eq!(weekday_label("2026-05-02", now_ms), "週六");
        assert_eq!(weekday_label("今天", now_ms), "今天");
        assert_eq!(weekday_label("週四", now_ms), "週四");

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
            // 重新整理鈕各尺寸皆保留
            assert!(flat.iter().any(|n| matches!(
                &n.kind,
                deskkit_sdk::FlatNodeKind::Button { action_id, .. } if action_id == "sync_weather"
            )));
        }
        // 各尺寸卡面至多一顆按鈕（重新整理）；單位與外觀切換不上卡面，動作仍保留
        for size in [
            WidgetSize::Small2x2,
            WidgetSize::Medium4x2,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let flat = texts_and_bars(&w, size);
            assert!(flat.iter().all(|n| match &n.kind {
                deskkit_sdk::FlatNodeKind::Button { action_id, .. } => action_id == "sync_weather",
                _ => true,
            }));
        }
        // 6x4：預報列與明細列以固定列距排列（不以彈性間隔逐列拉開）：
        // 除三列預報各自列內的一個間隔外，只有標題列、主氣溫列、明細區頂端與預報欄頂端
        // 各一個彈性間隔；圖示 18 字級
        let wide = texts_and_bars(&w, WidgetSize::XLarge6x4);
        let spacers = wide
            .iter()
            .filter(|n| matches!(n.kind, deskkit_sdk::FlatNodeKind::Spacer))
            .count();
        assert_eq!(spacers, 4 + 3);
        assert_inline_icons(&wide, &texts_and_bars(&w, WidgetSize::Medium4x2));
        // 4x4：體感／濕度／風速為溫度區下方一列三欄（標籤 11 DIP、數值 13 DIP）
        let large = texts_and_bars(&w, WidgetSize::Large4x4);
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
                if content == "[sun]" && (*size - 18.0).abs() < 0.01
        )));

        assert!(w.on_action("toggle_unit"));
        assert_eq!(w.format_temp(20), "68°");
        assert!(w.on_action("cycle_style"));
    }
}
