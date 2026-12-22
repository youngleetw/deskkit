//! Windows 原生 `WinHTTP` 天氣即時同步用戶端（Open-Meteo 免金鑰公開 API）。
//!
//! 全程採免提權原生 `WinHTTP`（HTTPS + 5 秒逾時 + RAII Handle 管理），嚴禁於 UI 執行緒呼叫。
//! 同步結果序列化為輕量管線格式字串，交由 `com.deskkit.weather` WASM 小工具於無網路沙盒中純渲染。

#![allow(unsafe_code)]

use std::ffi::c_void;

use serde_json::Value;
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::core::PCWSTR;

/// RAII 封裝 `WinHTTP` `HINTERNET` 控制代碼，確保任何路徑皆呼叫 `WinHttpCloseHandle`。
struct WinHttpHandleGuard(*mut c_void);

impl WinHttpHandleGuard {
    fn from_raw(ptr: *mut c_void) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }

    const fn raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for WinHttpHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` 為 `WinHttpOpen` / `WinHttpConnect` / `WinHttpOpenRequest` 回傳之有效控制代碼。
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

/// 單日預報摘要。沒有取得的欄位為 `None`，不以其他數值代替。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyForecastItem {
    /// 日期或星期標籤（例如 `"週一"` 或 `"05/12"`）
    pub label: String,
    /// WMO 天氣代碼
    pub wmo_code: Option<u16>,
    /// 當日最高溫（°C，四捨五入整數）
    pub high_c: Option<i32>,
    /// 當日最低溫（°C，四捨五入整數）
    pub low_c: Option<i32>,
    /// 當日最高降雨機率 (`0..=100`)
    pub rain_pct: Option<u8>,
}

/// 結構化即時天氣快照。只有目前氣溫一定有值；其餘欄位沒有取得時為 `None`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeatherLiveState {
    /// 顯示城市名稱
    pub city: String,
    /// 目前氣溫（°C，四捨五入整數）
    pub temp_c: i32,
    /// 體感溫度（°C）
    pub feels_like_c: Option<i32>,
    /// 相對濕度 (`0..=100`)
    pub humidity_pct: Option<u8>,
    /// 風速 (`km/h`)
    pub wind_kmh: Option<u16>,
    /// WMO 天氣代碼
    pub wmo_code: Option<u16>,
    /// 今日最高溫（°C）
    pub today_high_c: Option<i32>,
    /// 今日最低溫（°C）
    pub today_low_c: Option<i32>,
    /// 未來數日預報（最多 5 天）
    pub daily: Vec<DailyForecastItem>,
}

impl WeatherLiveState {
    /// 編碼為供 `com.deskkit.weather` 設定通道使用之精簡單行字串：
    /// `city|temp|feels|hum|wind|wmo|hi|lo|label,wmo,hi,lo,rain;...`；沒有取得的欄位留空。
    #[must_use]
    pub fn to_wire_string(&self) -> String {
        let safe_city = self.city.replace(['|', ';', '\n', '\r'], " ");
        let days = self
            .daily
            .iter()
            .take(5)
            .map(|d| {
                let lbl = d.label.replace(['|', ';', ',', '\n', '\r'], " ");
                format!(
                    "{lbl},{},{},{},{}",
                    field(d.wmo_code),
                    field(d.high_c),
                    field(d.low_c),
                    field(d.rain_pct)
                )
            })
            .collect::<Vec<_>>()
            .join(";");
        format!(
            "{safe_city}|{}|{}|{}|{}|{}|{}|{}|{days}",
            self.temp_c,
            field(self.feels_like_c),
            field(self.humidity_pct),
            field(self.wind_kmh),
            field(self.wmo_code),
            field(self.today_high_c),
            field(self.today_low_c)
        )
    }
}

/// 線路欄位：沒有取得的值為空字串。
fn field(value: Option<impl ToString>) -> String {
    value.map_or_else(String::new, |v| v.to_string())
}

/// 透過原生 `WinHTTP` 同步 Open-Meteo 即時天氣（應由背景執行緒呼叫，絕不阻塞 UI）。
///
/// # Errors
/// 網路離線、城市查無座標或 API 回應異常時回傳錯誤說明。
pub fn fetch_live_weather_state(city: &str) -> Result<WeatherLiveState, String> {
    let query_city = if city.trim().is_empty() {
        "Taipei"
    } else {
        city.trim()
    };

    let (resolved_name, lat, lon) = resolve_city_coordinates(query_city)?;
    let body = https_get_utf8("api.open-meteo.com", &forecast_path(lat, lon))?;
    parse_open_meteo_forecast(&resolved_name, &body)
}

/// 目前天氣與 5 日預報的請求路徑。
fn forecast_path(lat: f64, lon: f64) -> String {
    format!(
        "/v1/forecast?latitude={lat:.4}&longitude={lon:.4}&current=temperature_2m,relative_humidity_2m,apparent_temperature,weather_code,wind_speed_10m&daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max&timezone=auto&forecast_days=5"
    )
}

fn resolve_city_coordinates(city: &str) -> Result<(String, f64, f64), String> {
    // 常見台灣/東亞/全球城市內建快速座標表，離線或 Geocoding 限流時亦可直連 Forecast
    if let Some((name, lat, lon)) = builtin_city_coords(city) {
        return Ok((name.to_string(), lat, lon));
    }

    let encoded = percent_encode_query(city);
    let path = format!("/v1/search?name={encoded}&count=1&language=zh&format=json");
    let body = https_get_utf8("geocoding-api.open-meteo.com", &path)?;
    parse_geocoding_result(&body, city)
}

fn builtin_city_coords(city: &str) -> Option<(&'static str, f64, f64)> {
    match city.trim().to_ascii_lowercase().as_str() {
        "taipei" | "台北" | "臺北" | "台北市" | "臺北市" => {
            Some(("台北", 25.0330, 121.5654))
        }
        "new taipei" | "新北" | "新北市" => Some(("新北", 25.0120, 121.4657)),
        "taichung" | "台中" | "臺中" | "台中市" | "臺中市" => {
            Some(("台中", 24.1477, 120.6736))
        }
        "kaohsiung" | "高雄" | "高雄市" => Some(("高雄", 22.6273, 120.3014)),
        "tainan" | "台南" | "臺南" => Some(("台南", 22.9999, 120.2269)),
        "hsinchu" | "新竹" => Some(("新竹", 24.8138, 120.9675)),
        "tokyo" | "東京" => Some(("東京", 35.6762, 139.6503)),
        "osaka" | "大阪" => Some(("大阪", 34.6937, 135.5023)),
        "seoul" | "首爾" => Some(("首爾", 37.5665, 126.9780)),
        "hong kong" | "香港" => Some(("香港", 22.3193, 114.1694)),
        "singapore" | "新加坡" => Some(("新加坡", 1.3521, 103.8198)),
        "london" | "倫敦" => Some(("倫敦", 51.5072, -0.1276)),
        "new york" | "紐約" => Some(("紐約", 40.7128, -74.0060)),
        "san francisco" | "舊金山" => Some(("舊金山", 37.7749, -122.4194)),
        "cupertino" => Some(("Cupertino", 37.3230, -122.0322)),
        _ => None,
    }
}

/// 解析 Open-Meteo Geocoding JSON 回應。
///
/// # Errors
/// JSON 格式無效或查無城市時回傳錯誤。
pub fn parse_geocoding_result(
    json_str: &str,
    fallback_city: &str,
) -> Result<(String, f64, f64), String> {
    let root: Value =
        serde_json::from_str(json_str).map_err(|e| format!("Geocoding JSON 解析失敗: {e}"))?;
    let first = root
        .get("results")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .ok_or_else(|| format!("找不到城市：{fallback_city}"))?;
    let lat = first
        .get("latitude")
        .and_then(Value::as_f64)
        .ok_or_else(|| "Geocoding 缺少 latitude".to_string())?;
    let lon = first
        .get("longitude")
        .and_then(Value::as_f64)
        .ok_or_else(|| "Geocoding 缺少 longitude".to_string())?;
    let name = first
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_city)
        .to_string();
    Ok((name, lat, lon))
}

/// 解析 Open-Meteo Forecast JSON 回應。
///
/// # Errors
/// JSON 格式無效或缺少目前氣溫時回傳錯誤；其他欄位缺少時為 `None`。
pub fn parse_open_meteo_forecast(city: &str, json_str: &str) -> Result<WeatherLiveState, String> {
    let root: Value =
        serde_json::from_str(json_str).map_err(|e| format!("Forecast JSON 解析失敗: {e}"))?;
    let current = root
        .get("current")
        .ok_or_else(|| "Forecast 缺少 current 區段".to_string())?;

    let temp_c = round_i32(
        current
            .get("temperature_2m")
            .and_then(Value::as_f64)
            .ok_or_else(|| "缺少 temperature_2m".to_string())?,
    );
    let now = |key: &str| current.get(key).and_then(Value::as_f64);

    let mut daily_items = Vec::new();
    if let Some(daily) = root.get("daily") {
        let dates = daily.get("time").and_then(Value::as_array);
        // 某一欄缺少或較短時，只有那一欄的值未知
        let value = |key: &str, day: usize| {
            daily
                .get(key)
                .and_then(|column| column.get(day))
                .and_then(Value::as_f64)
        };
        for (day, date) in dates.into_iter().flatten().take(5).enumerate() {
            daily_items.push(DailyForecastItem {
                label: if day == 0 {
                    "今天".to_string()
                } else {
                    short_date_label(date.as_str().unwrap_or(""))
                },
                wmo_code: value("weather_code", day).map(clamp_u16),
                high_c: value("temperature_2m_max", day).map(round_i32),
                low_c: value("temperature_2m_min", day).map(round_i32),
                rain_pct: value("precipitation_probability_max", day).and_then(percent),
            });
        }
    }
    let today = daily_items.first();

    Ok(WeatherLiveState {
        city: city.to_string(),
        temp_c,
        feels_like_c: now("apparent_temperature").map(round_i32),
        humidity_pct: now("relative_humidity_2m").and_then(percent),
        wind_kmh: now("wind_speed_10m").map(clamp_u16),
        wmo_code: now("weather_code").map(clamp_u16),
        today_high_c: today.and_then(|d| d.high_c),
        today_low_c: today.and_then(|d| d.low_c),
        daily: daily_items,
    })
}

fn short_date_label(iso_date: &str) -> String {
    let mut parts = iso_date.split('-');
    let _year = parts.next();
    match (parts.next(), parts.next()) {
        (Some(m), Some(d)) => format!("{m}/{d}"),
        _ => iso_date.to_string(),
    }
}

fn round_i32(v: f64) -> i32 {
    #[allow(clippy::cast_possible_truncation)]
    {
        v.round().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
    }
}

/// 整數百分比；超出 0–100 的值不可信，視為未知。
fn percent(v: f64) -> Option<u8> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    (0.0..=100.0).contains(&v).then(|| v.round() as u8)
}

fn clamp_u16(v: f64) -> u16 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        v.round().clamp(0.0, f64::from(u16::MAX)) as u16
    }
}

fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(*b));
            }
            b' ' => out.push_str("%20"),
            other => {
                use std::fmt::Write as _;
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 執行原生 `WinHTTP` HTTPS GET 並回傳 UTF-8 本文（上限 256 KiB，逾時 5 秒）。
fn https_get_utf8(host: &str, path: &str) -> Result<String, String> {
    const MAX_BODY_BYTES: usize = 256 * 1024;

    // 與 deskkit-connect 共用的位址檢查：主機解析結果必須全是公開位址（見 `net_guard` 的殘餘風險說明）
    deskkit_common::net_guard::check_host_is_public(host)
        .map_err(|denied| format!("已拒絕連線：{denied}"))?;

    let agent_w = to_wide_null("DeskKit/0.1 (Windows 11; WinHTTP)");
    let host_w = to_wide_null(host);
    let verb_w = to_wide_null("GET");
    let path_w = to_wide_null(path);

    // SAFETY: 所有 UTF-16 字串均以 NUL 結尾且生命週期覆蓋 WinHTTP API 呼叫；所有 `HINTERNET` 皆由 `WinHttpHandleGuard` 確保關閉。
    unsafe {
        let session = WinHttpHandleGuard::from_raw(WinHttpOpen(
            PCWSTR(agent_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))
        .ok_or_else(|| "WinHttpOpen 失敗".to_string())?;

        let _ = WinHttpSetTimeouts(session.raw(), 5_000, 5_000, 5_000, 5_000);

        let connect = WinHttpHandleGuard::from_raw(WinHttpConnect(
            session.raw(),
            PCWSTR(host_w.as_ptr()),
            443,
            0,
        ))
        .ok_or_else(|| format!("WinHttpConnect({host}) 失敗"))?;

        let request = WinHttpHandleGuard::from_raw(WinHttpOpenRequest(
            connect.raw(),
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))
        .ok_or_else(|| "WinHttpOpenRequest 失敗".to_string())?;
        // Open-Meteo 不需要轉址：停用自動轉址，連線目標永遠是上面檢查過的主機；設定失敗就不送出
        WinHttpSetOption(
            Some(request.raw().cast_const()),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
        )
        .map_err(|e| format!("無法停用自動轉址: {e}"))?;

        WinHttpSendRequest(request.raw(), None, None, 0, 0, 0)
            .map_err(|e| format!("WinHttpSendRequest 失敗: {e}"))?;

        WinHttpReceiveResponse(request.raw(), std::ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse 失敗: {e}"))?;

        let mut body = Vec::new();
        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(request.raw(), &raw mut avail)
                .map_err(|e| format!("WinHttpQueryDataAvailable 失敗: {e}"))?;
            if avail == 0 {
                break;
            }
            let to_read = usize::try_from(avail).unwrap_or(0).min(16 * 1024);
            if body.len().saturating_add(to_read) > MAX_BODY_BYTES {
                return Err("天氣 API 回應超出安全上限 (256 KiB)".to_string());
            }
            let mut chunk = vec![0u8; to_read];
            let mut downloaded: u32 = 0;
            WinHttpReadData(
                request.raw(),
                chunk.as_mut_ptr().cast::<c_void>(),
                u32::try_from(to_read).unwrap_or(0),
                &raw mut downloaded,
            )
            .map_err(|e| format!("WinHttpReadData 失敗: {e}"))?;
            let read_len = usize::try_from(downloaded).unwrap_or(0);
            if read_len == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read_len]);
        }

        String::from_utf8(body).map_err(|e| format!("天氣 API 非 UTF-8 回應: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_open_meteo_forecast_and_serializes_wire_format() {
        let sample = r#"{
            "current": {
                "temperature_2m": 26.4,
                "relative_humidity_2m": 72,
                "apparent_temperature": 28.6,
                "weather_code": 2,
                "wind_speed_10m": 13.7
            },
            "daily": {
                "time": ["2026-05-01", "2026-05-02", "2026-05-03", "2026-05-04", "2026-05-05"],
                "weather_code": [2, 61, 0, 3, 95],
                "temperature_2m_max": [29.2, 25.1, 30.8, 27.4, 24.9],
                "temperature_2m_min": [21.3, 20.0, 22.1, 21.8, 19.6],
                "precipitation_probability_max": [10, 85, 0, null, 140]
            }
        }"#;
        let state = parse_open_meteo_forecast("台北", sample).expect("parse forecast");
        assert_eq!(state.city, "台北");
        assert_eq!(state.temp_c, 26);
        assert_eq!(state.feels_like_c, Some(29));
        assert_eq!(state.humidity_pct, Some(72));
        assert_eq!(state.wind_kmh, Some(14));
        assert_eq!(state.wmo_code, Some(2));
        assert_eq!(state.today_high_c, Some(29));
        assert_eq!(state.today_low_c, Some(21));
        assert_eq!(state.daily.len(), 5);
        assert_eq!(state.daily[0].label, "今天");
        assert_eq!(state.daily[1].label, "05/02");
        // 0% 是真實數值；`null` 與超出範圍的值都是未知
        let rain: Vec<Option<u8>> = state.daily.iter().map(|d| d.rain_pct).collect();
        assert_eq!(rain, [Some(10), Some(85), Some(0), None, None]);

        let wire = state.to_wire_string();
        assert_eq!(
            wire,
            "台北|26|29|72|14|2|29|21|今天,2,29,21,10;05/02,61,25,20,85;\
             05/03,0,31,22,0;05/04,3,27,22,;05/05,95,25,20,"
        );
    }

    #[test]
    fn missing_fields_stay_unknown_instead_of_invented() {
        let parse = |json: &str| parse_open_meteo_forecast("台北", json);
        let only_temp = parse(r#"{"current": {"temperature_2m": 26.4}}"#).expect("temperature");
        assert_eq!(only_temp.to_wire_string(), "台北|26|||||||");
        assert_eq!(only_temp.daily, [] as [DailyForecastItem; 0]);

        // 沒有降雨機率、最高溫較短、最低溫整欄缺少：其他欄位照常
        let partial = parse(
            r#"{
            "current": {"temperature_2m": -3.6, "relative_humidity_2m": 130, "wind_speed_10m": null},
            "daily": {
                "time": ["2026-05-01", "2026-05-02"],
                "weather_code": [null, 61],
                "temperature_2m_max": [-1.2]
            }
        }"#,
        )
        .expect("partial");
        assert_eq!(
            partial.to_wire_string(),
            "台北|-4|||||-1||今天,,-1,,;05/02,61,,,"
        );

        assert!(parse(r#"{"current": {"relative_humidity_2m": 60}}"#).is_err());
    }

    #[test]
    fn one_request_asks_for_the_chance_of_rain_too() {
        let path = forecast_path(25.033, 121.5654);
        assert!(path.starts_with("/v1/forecast?latitude=25.0330&longitude=121.5654&"));
        let daily = path
            .split('&')
            .find_map(|part| part.strip_prefix("daily="))
            .expect("daily");
        assert!(
            daily
                .split(',')
                .any(|v| v == "precipitation_probability_max")
        );
    }

    #[test]
    fn percent_encodes_utf8_city_queries() {
        assert_eq!(percent_encode_query("San Francisco"), "San%20Francisco");
        assert_eq!(percent_encode_query("京都"), "%E4%BA%AC%E9%83%BD");
    }
}
