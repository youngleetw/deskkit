//! 版面稽核的示意狀態：資料驅動的小工具在「沒有資料、資料過期、極端數值、數量極少或極多」時的畫面。
//!
//! 一般的示意資料（[`demo_state_wires`] 與 [`crate::thumbnails`]）只有一切正常的一種狀態；這裡的
//! [`samples_for`] 補上實際會遇到的其他狀態。每個狀態都在全新的沙盒套用到對應模式的每種樣式，
//! 並與相同設定下的一般示意資料比較：畫面完全相同代表狀態沒有生效（例如鍵名打錯），視為稽核失敗。
//!
//! 所有名稱、代號與數值都是虛構的。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use anyhow::Result;
use deskkit_common::family::registry::MODE_CONFIG_KEY;
use deskkit_common::package::serialize_config_kv;
use deskkit_common::refresh::{Outcome, RESULT_KEY};
use deskkit_common::{
    BatteryPart, BatteryPartKind, BatteryPrecision, BatterySnapshot, CpuCoreSample, DiskIoDevice,
    DiskVolumeSnapshot, MaskedTelemetryBatch, MediaSnapshot, NetworkSnapshot, PerformanceBatch,
    UNKNOWN_PCT, WirelessBatteryDetails, WirelessDeviceBattery, WirelessDeviceKind,
};
use deskkit_runtime::SandboxedComponentWidget;

use crate::style_matrix::StyleCase;
use crate::thumbnails::{DEMO_NOW_MS, demo_performance_batch, demo_telemetry_batch, demo_timeline};
use crate::{TelemetrySeries, feed_telemetry_series};

const GIB: u64 = 1024 * 1024 * 1024;
const MINUTE_MS: u64 = 60_000;
const DAY_MS: u64 = 86_400_000;
/// 2026-08-15 10:30（UTC+8）：八月一日是週六，不論每週由週日或週一開始都要排六列。
const SIX_WEEK_MONTH_MS: u64 = DEMO_NOW_MS - 117 * DAY_MS;
/// 2026-12-10 22:58:48（UTC+8）：12 小時制加秒數時字串最長。
const LATE_EVENING_MS: u64 = DEMO_NOW_MS + (12 * 3_600 + 28 * 60 + 48) * 1_000;

/// 與一般示意資料的差別在哪裡：決定拿什麼畫面來確認這個狀態真的有作用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Varies {
    /// 資料不同：與「相同設定、相同時間」的一般示意資料比較
    Data,
    /// 只有設定不同：與「未加上這些設定、相同時間」比較
    Config,
    /// 只有日期不同：與一般示意時間比較
    Date,
}

/// 收到遙測之後依序執行的動作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// 推送設定字串（宿主回寫的資料或筆記內容；空字串代表清空）
    Push(String),
    /// 點按卡片動作
    Action(&'static str),
    /// 在指定時間喚醒
    Wakeup(u64),
}

/// 一個示意狀態。
#[derive(Debug, Clone)]
pub struct AuditSample {
    /// 名稱（出現在稽核訊息與 PNG 檔名）
    pub name: &'static str,
    /// 套用的模式；空清單代表全部（或套件沒有模式）
    pub modes: &'static [&'static str],
    /// 疊加在樣式設定之上的設定值
    pub config: Vec<(&'static str, &'static str)>,
    /// 遙測；`None` 代表尚未收到任何資料
    pub telemetry: Option<(MaskedTelemetryBatch, PerformanceBatch)>,
    /// 走勢的起伏方式
    pub series: TelemetrySeries,
    /// 收到遙測之後的動作
    pub steps: Vec<Step>,
    /// 目前時間
    pub now_ms: u64,
    /// 與一般示意資料的差別
    pub varies: Varies,
    /// 最後一步之後不再喚醒：「立即更新」以真正的時間計時，示意時間會讓它立刻逾時
    pub ends_on_step: bool,
}

impl AuditSample {
    fn new(name: &'static str, modes: &'static [&'static str]) -> Self {
        Self {
            name,
            modes,
            config: Vec::new(),
            telemetry: Some((demo_telemetry_batch(DEMO_NOW_MS), demo_performance_batch())),
            series: TelemetrySeries::Wave,
            steps: Vec::new(),
            now_ms: DEMO_NOW_MS,
            varies: Varies::Data,
            ends_on_step: false,
        }
    }

    fn with_config(mut self, key: &'static str, value: &'static str) -> Self {
        self.config.push((key, value));
        self
    }

    fn push(mut self, wire: impl Into<String>) -> Self {
        self.steps.push(Step::Push(wire.into()));
        self
    }

    fn step(mut self, step: Step) -> Self {
        self.steps.push(step);
        self
    }

    fn tune(mut self, edit: impl FnOnce(&mut MaskedTelemetryBatch, &mut PerformanceBatch)) -> Self {
        if let Some((batch, perf)) = &mut self.telemetry {
            edit(batch, perf);
        }
        self
    }

    /// 數值固定不起伏（極端值不會被走勢的起伏拉回來）。
    fn steady(mut self) -> Self {
        self.series = TelemetrySeries::Steady;
        self
    }

    fn waiting(mut self) -> Self {
        self.telemetry = None;
        self
    }

    /// 持續收到批次，但系統一直沒有提供讀數：等待期限過後的畫面。
    fn no_readings(self) -> Self {
        self.steady().tune(|batch, perf| {
            *batch = MaskedTelemetryBatch {
                timestamp_ms: batch.timestamp_ms,
                ..MaskedTelemetryBatch::default()
            };
            *perf = PerformanceBatch::default();
        })
    }

    fn at(mut self, now_ms: u64, varies: Varies) -> Self {
        self.now_ms = now_ms;
        self.varies = varies;
        self
    }

    /// 這個狀態要檢查的設定：對應模式的預設與每種樣式。
    pub fn cases(&self, styles: &[StyleCase]) -> Vec<SampleCase> {
        let mut cases: Vec<SampleCase> = Vec::new();
        for style in styles.iter().filter(|s| !s.is_toggle) {
            let mode = style.config.get(MODE_CONFIG_KEY).map(String::as_str);
            if !(self.modes.is_empty() || mode.is_some_and(|m| self.modes.contains(&m))) {
                continue;
            }
            let mut config = style.config.clone();
            for (key, value) in &self.config {
                config.insert((*key).to_string(), (*value).to_string());
            }
            // 狀態本身指定了樣式選項時，不同樣式疊加後可能是同一組設定
            if cases.iter().any(|c| c.style.config == config) {
                continue;
            }
            cases.push(SampleCase {
                mode: mode.unwrap_or_default().to_string(),
                baseline_config: if self.varies == Varies::Data {
                    config.clone()
                } else {
                    style.config.clone()
                },
                style: StyleCase {
                    name: if style.config.contains_key(MODE_CONFIG_KEY) || !style.is_base {
                        format!("sample={},{}", self.name, style.name)
                    } else {
                        format!("sample={}", self.name)
                    },
                    config,
                    is_base: style.is_base,
                    is_toggle: false,
                },
            });
        }
        cases
    }

    /// 比較用畫面的時間。
    pub const fn baseline_now_ms(&self) -> u64 {
        match self.varies {
            Varies::Date => DEMO_NOW_MS,
            Varies::Data | Varies::Config => self.now_ms,
        }
    }

    /// 最後一次回寫的股票報價（走勢圖抖動稽核以同一批代號換上長短不同的價格）。
    pub fn stock_quotes(&self) -> Option<&str> {
        self.steps.iter().rev().find_map(|step| match step {
            Step::Push(wire) if wire.starts_with(STOCKS_KEY) => Some(wire.as_str()),
            _ => None,
        })
    }

    /// 把這個狀態套用到剛載入的沙盒。
    ///
    /// # Errors
    /// 小工具執行失敗時回傳錯誤。
    pub fn apply(
        &self,
        sandbox: &mut SandboxedComponentWidget,
        config: &BTreeMap<String, String>,
    ) -> Result<()> {
        sandbox.on_config_changed(&serialize_config_kv(config))?;
        if let Some((batch, perf)) = &self.telemetry {
            feed_telemetry_series(sandbox, batch, perf, self.now_ms, self.series, config);
        }
        for step in &self.steps {
            match step {
                Step::Push(wire) => {
                    sandbox.on_config_changed(wire)?;
                }
                Step::Action(id) => {
                    sandbox.on_action(id, None)?;
                }
                Step::Wakeup(at_ms) => {
                    sandbox.on_wakeup(*at_ms)?;
                }
            }
        }
        if !self.ends_on_step {
            sandbox.on_wakeup(self.now_ms)?;
        }
        Ok(())
    }
}

/// 一個示意狀態套用在一種樣式上。
#[derive(Debug, Clone)]
pub struct SampleCase {
    /// 名稱與完整設定
    pub style: StyleCase,
    /// 所屬模式（沒有模式的套件為空字串）
    pub mode: String,
    /// 比較用畫面的設定
    pub baseline_config: BTreeMap<String, String>,
}

/// 一般示意資料中由宿主回寫的狀態（天氣、行程、AI 用量、股票報價），以及鬧鐘的示意清單。
#[must_use]
pub fn demo_state_wires(package_id: &str, now_ms: u64) -> Vec<String> {
    match package_id {
        "com.deskkit.weather" => vec![weather_wire(
            now_ms,
            "台北|26|28|66|14|2|29|21",
            "1013,31,45,16000",
            &[
                (2, 29, 21, Some(40)),
                (80, 27, 21, Some(70)),
                (61, 25, 20, Some(85)),
                (3, 27, 21, Some(35)),
                (1, 29, 22, Some(10)),
                (0, 30, 22, Some(0)),
                (0, 31, 23, Some(0)),
                (2, 30, 23, Some(20)),
                (61, 27, 22, Some(60)),
                (3, 26, 21, Some(30)),
            ],
        )],
        "com.deskkit.time" => vec![format!(
            "calendar_events_state = {}",
            deskkit_connect::calendar::preview_events_state(
                i64::try_from(now_ms / 1_000).unwrap_or(0)
            ),
        )],
        // Codex 已登入、Claude 未登入，兩種卡面狀態都看得到
        "com.deskkit.ai-usage" => vec![ai_wire(
            now_ms,
            "ok",
            &[
                &ai_entry("codex", "ok", "ChatGPT Plus", &ai_windows(42, 29), now_ms),
                &ai_entry("claude", "ok", "", &ai_windows(18, 36), now_ms),
                "gemini;signed_out;",
                "openrouter;signed_out;",
            ],
        )],
        "com.deskkit.stocks" => vec![DEMO_QUOTES.to_string()],
        "com.deskkit.album" => vec![album_wire("ok;1;24;0;2024-10-03;0")],
        "com.deskkit.home" => vec![crate::home_samples::demo()],
        "com.deskkit.sticky" => vec![sticky_wire(0, &DEMO_NOTES)],
        "com.deskkit.controls" => vec![format!(
            "{DEMO_CONTROLS}\naudio_devices_state = {DEMO_AUDIO_DEVICES}"
        )],
        "com.deskkit.alarm" => vec![format!("{ALARM_KEY} = {DEMO_ALARMS}")],
        "com.deskkit.focus" => vec!["[ ] 回覆會議邀請\n[ ] 預約牙醫\n[x] 買牛奶".to_string()],
        "com.deskkit.timer" => vec![timer_wires(now_ms)],
        "com.deskkit.power" => battery_history_wires(now_ms, &DEMO_BATTERY_TRACKS),
        "com.deskkit.media" => vec![format!("lyrics_state = {DEMO_LYRICS}")],
        "com.deskkit.io-network" => vec![format!("net_quality_state = {DEMO_LINK}")],
        _ => Vec::new(),
    }
}

/// 計時的示意狀態：倒數 12:30、碼錶記下三段、番茄鐘第 2 輪，以及一週的紀錄。
fn timer_wires(now_ms: u64) -> String {
    let offset_min = i64::from(deskkit_connect::local_utc_offset_minutes());
    let local_ms = i64::try_from(now_ms).unwrap_or(0) + offset_min * 60_000;
    let day_ms = i64::try_from(DAY_MS).unwrap_or(1);
    let today = local_ms.div_euclid(day_ms);
    // 今天已經過了多久：示意的時刻不會落到昨天
    let since_midnight = u64::try_from(local_ms.rem_euclid(day_ms)).unwrap_or(0);
    let ago = |ms: u64| now_ms.saturating_sub(ms);
    let earlier = since_midnight.min(3 * 3_600_000) / 2;
    let recents = [
        (1_500, ago(earlier / 2)),
        (600, ago(earlier)),
        (210, ago(since_midnight + 9 * 3_600_000)),
        (2_700, ago(DAY_MS * 2 + since_midnight / 2)),
        (300, ago(DAY_MS * 3 + since_midnight / 2)),
    ]
    .map(|(secs, at)| format!("{secs}@{at}"))
    .join(",");
    let week = [
        (6, 25, 1),
        (5, 50, 2),
        (3, 75, 3),
        (2, 50, 2),
        (1, 100, 4),
        (0, 25, 1),
    ]
    .map(|(back, minutes, count)| format!("{}:{minutes}:{count}", today - back))
    .join(";");
    let end = now_ms + 750_000;
    let started = ago(172_000);
    [
        format!("timer_countdown|v1;1500;1;750;{end};{recents};1500;{today}:1500"),
        format!("timer_log|v1;{today}:40:3"),
        format!("timer_stopwatch|v1;1;0;{started};49500,88400,130500"),
        format!("pomodoro_state|v1;0;1;750;{end};1"),
        format!("pomodoro_history|v1;{week}"),
    ]
    .map(|state| format!("preview_state = {state}"))
    .join("\n")
}

/// 一部裝置前七小時的示意電量：名稱、每小時一個數字（中間以直線相連）、最後幾小時在充電。
type BatteryTrack = (&'static str, [u8; 8], usize);

/// 最後一筆與示意電量相同；走勢圖才看得出樣子。
const DEMO_BATTERY_TRACKS: [BatteryTrack; 4] = [
    ("本機", [97, 95, 92, 90, 85, 83, 80, 76], 0),
    ("Keychron K3 Pro", [41, 39, 38, 35, 34, 32, 43, 54], 2),
    ("AirPods Pro", [100, 100, 92, 83, 83, 79, 71, 64], 0),
    ("MX Master 3S", [84, 83, 83, 82, 81, 80, 79, 78], 0),
];

/// 裝置電量的示意紀錄，每部一行。
///
/// 格式與小工具自己保存的紀錄相同：名稱、最後一格（15 分鐘）的編號、每格兩個字元（充電中加上 0x80）。
fn battery_history_wires(now_ms: u64, tracks: &[BatteryTrack]) -> Vec<String> {
    const CHARGING: u8 = 0x80;
    tracks
        .iter()
        .map(|(name, hours, charged)| {
            let (charged, first_charge) = (*charged, hours.len() - 1 - *charged);
            let mut levels = String::new();
            let mut push = |percent: u8, charging: bool| {
                let byte = percent | if charging { CHARGING } else { 0 };
                levels.push(char::from(b'A' + (byte >> 4)));
                levels.push(char::from(b'A' + (byte & 0x0f)));
            };
            for (hour, pair) in hours.windows(2).enumerate() {
                for quarter in 0..4_u16 {
                    let mixed = u16::from(pair[0]) * (4 - quarter) + u16::from(pair[1]) * quarter;
                    let percent = u8::try_from(mixed / 4).unwrap_or(100);
                    push(percent, charged > 0 && hour >= first_charge);
                }
            }
            push(hours[hours.len() - 1], charged > 0);
            let slot = now_ms / (15 * MINUTE_MS);
            format!("preview_state = battery_history|{name}\t{slot}\t{levels}")
        })
        .collect()
}

/// 天氣：宿主沒有資料，也沒有正在進行的更新。
const WEATHER_NO_DATA: &str = "weather_live_state = none";
/// 股票：宿主沒有資料，也沒有正在進行的更新。
const STOCKS_NO_DATA: &str = "stocks_live_state = none";

/// 股票報價的設定鍵。
const STOCKS_KEY: &str = "stocks_live_state";
/// [`DEMO_QUOTES`] 的代號，依序。
pub const DEMO_SYMBOLS: &str = "2330,0050,AAPL,NVDA,^TWII";
/// 2026-12-10 實際取得的報價快照（證交所 MIS + Yahoo Finance），僅供離屏預覽。
pub const DEMO_QUOTES: &str = "stocks_live_state = 1|1796901472|480;2330|台積電|TWD|2110|2115|1796884200|2285,2395,2340,2350,2215,2170,2175,2100,2000,2030,2230,2150,2145,2180,2280,2280,2310,2315,2260,2140,2130,2120,2110;0050|元大台灣50|TWD|91.1|90.45|1796884200|99.7,103.2,100.95,102.5,96.45,94,94.1,90.2,84.45,87,95.7,90.3,92.85,92.4,96.9,97.9,97.3,99.2,96.4,91.65,91.3,90.45,91.1;AAPL|Apple Inc.|USD|352.27|354.05|1796850001|348.51,355.63,354.88,356.27,352.78,351.91,352.45,349.21,342.56,349.08,354.07,355.58,358.54,354,351.19,350.95,346.85,345.87,349.46,354.05,352.27;NVDA|NVIDIA Corporation|USD|132.82|129.86|1796850001|168.89,173.73,166.19,162.85,156.14,155.46,150.96,145.98,125.53,165.05,155.38,149.3,150.49,152.55,156.67,151.72,150.57,138.81,130.87,129.86,132.82;^TWII|加權指數|TWD|38880.12|38633.29|1796880780|42711.9219,44257.1484,43091.8711,43675.1211,41040.0781,40092.1094,40194.9102,38426.8906,36033.2891,36811.8906,40122.3516,38195.4297,39151.8086,39308.0781,41119.5508,41540.0391,41252.0117,42043.0898,40963.4609,38886.2812,38976.8086,38633.2891,38880.12";

/// [`DEMO_QUOTES`]，時間整批移到 `now_ms` 前不久，不會顯示成很久沒更新。
#[must_use]
pub fn demo_quotes_at(now_ms: u64) -> String {
    /// 快照的更新時間，以及各筆報價的成交時間
    const TIMES: [u64; 4] = [1_796_901_472, 1_796_884_200, 1_796_850_001, 1_796_880_780];
    let updated = (now_ms / 1_000).saturating_sub(60);
    TIMES.into_iter().fold(DEMO_QUOTES.to_string(), |wire, at| {
        let moved = updated.saturating_sub(TIMES[0] - at);
        wire.replace(&at.to_string(), &moved.to_string())
    })
}

/// 把 `wire` 內每一筆報價換成很短（`busy` 為 `false`）或很長的價格，代號、名稱與更新時間不變。
#[must_use]
pub fn quotes_with_price_length(wire: &str, busy: bool) -> String {
    let (price, previous, spark) = if busy {
        ("138880.12", "118633.29", "118633,125000,138880")
    } else {
        ("2", "2", "2,2,2")
    };
    let mut records = wire.split(';');
    let mut out = records.next().unwrap_or_default().to_string();
    for record in records {
        let mut fields: Vec<&str> = record.split('|').collect();
        // 沒有取得報價的代號維持原樣
        if let [_, _, _, current, prev, _, points] = fields.as_mut_slice() {
            if !current.is_empty() {
                (*current, *prev, *points) = (price, previous, spark);
            }
        }
        out.push(';');
        out.push_str(&fields.join("|"));
    }
    out
}

/// 示意城市（台北）某天的日出與日落（當天的第幾分鐘），與日照風格自己推算的一致。
fn demo_sun(epoch_day: i64, offset_min: i64) -> (i64, i64) {
    let minute = |secs: i64| (secs.div_euclid(60) + offset_min).rem_euclid(1_440);
    deskkit_common::sky::sun_times(epoch_day, 25.04, 121.56)
        .map_or((398, 1_028), |(rise, set)| (minute(rise), minute(set)))
}

/// 天氣資料。`current` 為 `城市|氣溫|體感|濕度|風速|天氣代碼|最高|最低`，`extra` 為 `氣壓|陣風|風向|能見度`
/// （逗號分隔），`days` 為今天起每天的（天氣代碼, 最高, 最低, 降雨機率）；日期以「今天」往後推算
/// （本地時區），星期才會連續。逐時的數值由當天的高低溫與降雨機率推得，與每天那幾列一致。
fn weather_wire(
    now_ms: u64,
    current: &str,
    extra: &str,
    days: &[(u16, i32, i32, Option<u8>)],
) -> String {
    /// 一天之中的氣溫：0 為當天最低，10 為當天最高（下午兩點最熱）
    const WARMTH: [i32; 24] = [
        2, 2, 1, 1, 0, 0, 0, 1, 3, 5, 7, 8, 9, 10, 10, 9, 8, 7, 6, 5, 4, 4, 3, 3,
    ];
    /// 一天之中的降雨機率：為當天最高值的幾成
    const WETNESS: [u32; 24] = [
        2, 2, 1, 1, 1, 2, 2, 3, 3, 4, 5, 6, 8, 9, 10, 10, 9, 8, 7, 6, 5, 4, 3, 2,
    ];
    let offset_min = i64::from(deskkit_connect::local_utc_offset_minutes());
    let now_min = i64::try_from(now_ms / 60_000).unwrap_or(0) + offset_min;
    let today = now_min.div_euclid(1_440);
    let daily: Vec<String> = (today..)
        .zip(days)
        .enumerate()
        .map(|(index, (epoch_day, (code, high, low, rain)))| {
            let label = if index == 0 {
                "今天".to_string()
            } else {
                let (_, month, day) = crate::crash_recovery::civil_from_days(epoch_day);
                format!("{month:02}/{day:02}")
            };
            let tenths_mm = rain.map_or(0, |pct| u32::from(pct.saturating_sub(20)) * 2);
            let rain = rain.map(|pct| pct.to_string()).unwrap_or_default();
            let (rise, set) = demo_sun(epoch_day, offset_min);
            format!("{label},{code},{high},{low},{rain},{rise},{set},5,{tenths_mm},24,38")
        })
        .collect();
    let (rise, set) = demo_sun(today, offset_min);
    let first_hour = now_min.div_euclid(60);
    let hours: Vec<String> = (first_hour..first_hour + 26)
        .filter_map(|hour| {
            let (_, high, low, rain) = *days.get(usize::try_from(hour / 24 - today).ok()?)?;
            let of_day = usize::try_from(hour % 24).ok()?;
            let temp_tenths = low * 10 + (high - low) * WARMTH[of_day];
            let rain = u32::from(rain?) * WETNESS[of_day] / 10;
            let code = match rain {
                50.. if temp_tenths < 0 => 73,
                50.. => 80,
                25.. => 3,
                _ => 2,
            };
            Some(format!("{temp_tenths},{rain},{code}"))
        })
        .collect();
    format!(
        "weather_live_state = {current}|{}|{extra},{}|{},{offset_min}|{}",
        daily.join(";"),
        u8::from((rise..set).contains(&now_min.rem_euclid(1_440))),
        first_hour * 60 - offset_min,
        hours.join(";")
    )
}

/// AI 用量資料：`v2|<宿主狀態>|<更新時間>|<服務>…`（格式見 `deskkit_connect` 的 `build_live_state`）。
fn ai_wire(now_ms: u64, host_status: &str, providers: &[&str]) -> String {
    format!(
        "ai_live_state = v2|{host_status}|{}|{}",
        (now_ms / 1_000).saturating_sub(60),
        providers.join("|")
    )
}

/// 一項額度：（群組, 時段, 已用百分比, 距離重置的秒數）。
type AiQuota = (&'static str, &'static str, u8, Option<u64>);

const AI_5H: &str = "18000";
const AI_WEEK: &str = "604800";
const AI_MONTH: &str = "2592000";

/// 一個服務的狀態、方案與額度清單。
fn ai_entry(provider: &str, status: &str, plan: &str, quotas: &[AiQuota], now_ms: u64) -> String {
    let mut out = format!("{provider};{status};{plan}");
    for (group, window, used, left) in quotas {
        let reset = left.map_or_else(String::new, |secs| (now_ms / 1_000 + secs).to_string());
        let _ = write!(out, ";{group},{window},{used},{reset}");
    }
    out
}

/// 5 小時與每週兩項額度。
fn ai_windows(session: u8, weekly: u8) -> [AiQuota; 2] {
    [
        ("", AI_5H, session, Some(2 * 3_600 + 6 * 60)),
        ("", AI_WEEK, weekly, Some(3 * 86_400 + 11 * 3_600)),
    ]
}

/// 一週裡每次成功更新的內容，由舊到新：小工具只從自己收到的更新累積走勢。
///
/// 最近一天每小時一次，再早每四小時一次；`all` 為 `false` 時只有 Claude。
fn ai_week_of_updates(now_ms: u64, all: bool) -> Vec<String> {
    let earlier = (1..=36_u64).rev().map(|n| 24 + n * 4);
    earlier
        .chain((0..=24).rev())
        .map(|ago| {
            let at_ms = now_ms - ago * 3_600_000;
            let hour = 168 - ago;
            // 每天只有前半天在用
            let busy = hour / 24 * 12 + (hour % 24).min(12);
            let entry = |provider: &str, plan: &str, phase: u64, weekly: u64| {
                // 五小時的額度用完會重置，每週的額度一路累積
                let session = 8 + (hour + phase) % 5 * 17;
                let pct = |value: u64| u8::try_from(value.min(100)).unwrap_or(100);
                let quotas = ai_windows(pct(session), pct(weekly));
                ai_entry(provider, "ok", plan, &quotas, at_ms)
            };
            let claude = entry("claude", "", 0, 12 + busy * 70 / 84);
            if !all {
                return ai_wire(at_ms, "ok", &[&claude]);
            }
            let codex = entry("codex", "ChatGPT Plus", 1, busy * 58 / 84);
            let gemini = entry("gemini", "Google AI Pro", 3, busy * 36 / 84);
            ai_wire(at_ms, "ok", &[&codex, &claude, &gemini])
        })
        .collect()
}

/// 全部服務都登入後的 AI 用量（開發用的管理中心預覽圖使用）。
#[must_use]
pub fn ai_all_signed_in(now_ms: u64) -> String {
    let entry = |provider: &str, session: u8, weekly: u8| {
        ai_entry(provider, "ok", "", &ai_windows(session, weekly), now_ms)
    };
    ai_wire(
        now_ms,
        "ok",
        &[
            &entry("codex", 42, 29),
            &entry("claude", 18, 36),
            &entry("gemini", 63, 51),
            &ai_entry("openrouter", "ok", "", &[("", AI_MONTH, 26, None)], now_ms),
        ],
    )
}

/// 帳號清單的預覽圖：與清單相符的小工具狀態（設定鍵、值）。`linked` 是已連結的服務與最近一次
/// 更新是否成功；沒有列出的服務都是未登入。沒有任何服務時為空清單。
#[must_use]
pub fn account_state_wires(
    package_id: &str,
    linked: &[(&str, bool)],
    feeds: bool,
    now_ms: u64,
) -> Vec<(String, String)> {
    let connected = |service: &str| {
        if linked.iter().any(|(id, _)| *id == service) {
            "connected"
        } else {
            "none"
        }
    };
    if linked.is_empty() && !feeds {
        return Vec::new();
    }
    let split = |wire: String| {
        wire.split_once('=')
            .map(|(key, value)| (key.trim().to_string(), value.trim().to_string()))
    };
    let wires = match package_id {
        "com.deskkit.ai-usage" => {
            let entries: Vec<String> = deskkit_common::ai_providers::AI_PROVIDERS
                .iter()
                .zip(0_u8..)
                .map(|(p, at)| {
                    let Some((_, fresh)) = linked.iter().find(|(id, _)| *id == p.id) else {
                        return format!("{};signed_out;", p.id);
                    };
                    let status = if *fresh { "ok" } else { "error" };
                    // 示意：以金鑰讀取的服務多半只有餘額
                    let balance = match p.id {
                        "deepseek" => Some("110,cny"),
                        "moonshot" => Some("49.58,usd"),
                        "ollama" => Some("12.3,usd"),
                        _ => None,
                    };
                    if let Some(balance) = balance {
                        return format!("{};{status};;,balance,,,{balance}", p.id);
                    }
                    let quotas = ai_windows(18 + at % 8 * 9, 62 - at % 12 * 5);
                    ai_entry(p.id, status, "", &quotas, now_ms)
                })
                .collect();
            let entries: Vec<&str> = entries.iter().map(String::as_str).collect();
            vec![ai_wire(now_ms, "ok", &entries)]
        }
        "com.deskkit.time" => {
            let mut wires = demo_state_wires(package_id, now_ms);
            wires.push(format!(
                "calendar_account_state = v1;g={};m={}",
                connected("calendar_google"),
                connected("calendar_microsoft")
            ));
            wires
        }
        "com.deskkit.focus" => vec![
            format!(
                "todo_account_state = v1;g={};m={};a={}",
                connected("todo_google"),
                connected("todo_microsoft"),
                connected("todo_apple")
            ),
            format!(
                "todo_state = v1;st=ok;at={};t=g~a~0~回覆會議邀請;t=g~b~0~預約牙醫;t=g~c~1~買牛奶",
                now_ms / 1_000
            ),
        ],
        _ => Vec::new(),
    };
    wires.into_iter().filter_map(split).collect()
}

/// 這個套件要另外稽核的狀態；沒有的回傳空清單。
#[must_use]
pub fn samples_for(package_id: &str) -> Vec<AuditSample> {
    match package_id {
        "com.deskkit.ai-usage" => ai_usage(),
        "com.deskkit.stocks" => stocks(),
        "com.deskkit.weather" => weather(),
        "com.deskkit.system-monitor" => system_monitor(),
        "com.deskkit.io-network" => io_network(),
        "com.deskkit.power" => power(),
        "com.deskkit.time" => time(),
        "com.deskkit.focus" => focus(),
        "com.deskkit.media" => media(),
        "com.deskkit.alarm" => alarm(),
        "com.deskkit.timer" => timer(),
        "com.deskkit.album" => album(),
        "com.deskkit.home" => home(),
        "com.deskkit.sticky" => sticky(),
        "com.deskkit.controls" => controls(),
        _ => Vec::new(),
    }
}

#[allow(clippy::too_many_lines)]
fn ai_usage() -> Vec<AuditSample> {
    let now = DEMO_NOW_MS;
    let hour = 3_600;
    let day = 24 * hour;
    let entry = |provider: &str, plan: &str, quotas: &[AiQuota]| {
        ai_entry(provider, "ok", plan, quotas, now)
    };
    let with_balance = |provider: &str, quotas: &[AiQuota], balance: &str| {
        format!("{};,balance,,,{balance}", entry(provider, "", quotas))
    };
    let two_currencies = with_balance("deepseek", &[], "12345.67,cny;美元餘額,part,,,1234.56,usd");
    let codex = entry("codex", "ChatGPT Plus", &ai_windows(42, 29));
    let claude = entry("claude", "", &ai_windows(0, 100));
    // 四項額度都有重置時間
    let antigravity = entry(
        "gemini",
        "Google AI Pro",
        &[
            ("Gemini", AI_WEEK, 93, Some(day + 3 * hour)),
            ("Gemini", AI_5H, 0, Some(4 * hour + 59 * 60)),
            ("Claude/GPT", AI_WEEK, 85, Some(day + 3 * hour)),
            ("Claude/GPT", AI_5H, 0, Some(4 * hour + 59 * 60)),
        ],
    );
    // OpenRouter 只有點數比例，沒有重置時間
    let openrouter = entry("openrouter", "", &[("", "credits", 63, None)]);
    let bare = |provider: &str, status: &str| format!("{provider};{status};");
    let wire = |providers: &[&str]| ai_wire(now, "ok", providers);
    let sample = |name, wires: &[String]| {
        wires
            .iter()
            .fold(AuditSample::new(name, &[]), |sample, wire| {
                sample.push(wire.clone())
            })
    };
    let all_bare = |status: &str| {
        let entries = ["codex", "claude", "gemini", "openrouter"].map(|p| bare(p, status));
        wire(&entries.each_ref().map(String::as_str))
    };
    let four = wire(&[&codex, &claude, &antigravity, &openrouter]);
    // 前 `n` 個服務都已連結；還沒有開放的服務用一般的額度，檢查圖示、名稱與分頁
    let linked = |n: usize| {
        let entries: Vec<String> = deskkit_common::ai_providers::AI_PROVIDERS
            .iter()
            .take(n)
            .zip(0_u8..)
            .map(|(p, at)| match p.id {
                "gemini" => antigravity.clone(),
                "openrouter" => openrouter.clone(),
                id => entry(id, "Pro", &ai_windows(at % 16 * 6, 100 - at % 20 * 5)),
            })
            .collect();
        wire(&entries.iter().map(String::as_str).collect::<Vec<_>>())
    };
    vec![
        sample("signed-out", &[all_bare("signed_out")]),
        sample(
            "syncing",
            &[ai_wire(
                now,
                "syncing",
                &["codex;unknown;", "claude;unknown;", "gemini;signed_out;"],
            )],
        ),
        sample("no-data", &[all_bare("unknown")]),
        sample("all-failed", &[all_bare("error")]),
        // 使用者提供的設計圖：Antigravity 四項（第二列沒有重置時間）、Claude 兩項、ChatGPT 每月一項
        sample(
            "reference",
            &[wire(&[
                &entry(
                    "gemini",
                    "Google AI Pro",
                    &[
                        ("Gemini", AI_WEEK, 0, Some(6 * day + 23 * hour + 30)),
                        ("Gemini", AI_5H, 0, Some(4 * hour + 59 * 60 + 30)),
                        ("Claude/GPT", AI_WEEK, 0, None),
                        ("Claude/GPT", AI_5H, 0, None),
                    ],
                ),
                &entry(
                    "claude",
                    "",
                    &[
                        ("", AI_5H, 3, Some(4 * hour + 54 * 60 + 30)),
                        ("", AI_WEEK, 82, Some(day + 17 * hour + 30)),
                    ],
                ),
                &entry(
                    "codex",
                    "ChatGPT Free",
                    &[("", AI_MONTH, 0, Some(29 * day + 23 * hour + 30))],
                ),
                &openrouter,
            ])],
        ),
        sample(
            "one-provider",
            &[wire(&[
                &codex,
                &bare("claude", "signed_out"),
                &bare("gemini", "signed_out"),
                &bare("openrouter", "signed_out"),
            ])],
        ),
        sample(
            "three-providers",
            &[wire(&[
                &codex,
                &claude,
                &antigravity,
                &bare("openrouter", "signed_out"),
            ])],
        ),
        sample("four-providers", std::slice::from_ref(&four)),
        // 一週的紀錄累積出來的走勢圖
        sample("history", &ai_week_of_updates(now, true)).with_config("active_provider", "claude"),
        sample("history-one", &ai_week_of_updates(now, false))
            .with_config("active_provider", "claude"),
        sample("six-providers", &[linked(6)]),
        sample("ten-providers", &[linked(10)]),
        sample("all-providers", &[linked(usize::MAX)]).with_config("metric_mode", "used"),
        sample(
            "many-stale",
            &[linked(10), {
                let all = deskkit_common::ai_providers::AI_PROVIDERS.map(|p| bare(p.id, "error"));
                wire(&all.each_ref().map(String::as_str))
            }],
        ),
        // 先成功取得一次，之後更新失敗：保留上一次的數值並標示
        sample("stale", &[four.clone(), all_bare("error")]),
        // 服務拒絕連線：有、沒有上一次的數值
        sample("refused", &[four, all_bare("refused")]),
        // 以金鑰讀取的服務：餘額（美元、人民幣、點數）與額度並列，顏色不重複
        sample(
            "key-services",
            &[wire(&[
                &codex,
                &with_balance("deepseek", &[], "110.00,cny"),
                &entry("zai", "", &ai_windows(18, 42)),
                &with_balance("ollama", &[("", AI_MONTH, 27, Some(19 * day))], "25.00,usd"),
            ])],
        ),
        sample(
            "key-balance",
            &[wire(&[&with_balance(
                "deepseek",
                &[],
                "1234.56,cny;儲值,part,,,1134.56,cny;贈送,part,,,100.00,cny",
            )])],
        )
        .with_config("active_provider", "deepseek"),
        // 同一個服務有兩種幣別的餘額：自己一張卡，以及和其他服務並列
        sample("two-currencies", &[wire(&[&two_currencies])])
            .with_config("active_provider", "deepseek"),
        sample(
            "two-currencies-shared",
            &[wire(&[
                &codex,
                &two_currencies,
                &with_balance("moonshot", &[], "49.58,usd"),
                &with_balance("poe", &[], "1250,points"),
            ])],
        )
        .with_config("active_provider", "deepseek"),
        sample("all-refused", &[all_bare("refused")]),
        sample(
            "one-refused",
            &[wire(&[
                &codex,
                &bare("claude", "refused"),
                &antigravity,
                &bare("openrouter", "signed_out"),
            ])],
        ),
        sample(
            "one-failed",
            &[wire(&[
                &codex,
                &bare("claude", "error"),
                &antigravity,
                &bare("openrouter", "signed_out"),
            ])],
        ),
        // 只啟用一個服務
        sample("only-antigravity", &[wire(&[&antigravity])])
            .with_config("show_codex", "false")
            .with_config("show_claude", "false")
            .with_config("show_openrouter", "false")
            .with_config("active_provider", "gemini"),
        sample(
            "only-monthly",
            &[wire(&[&entry(
                "codex",
                "ChatGPT Free",
                &[("", AI_MONTH, 12, Some(29 * day))],
            )])],
        )
        .with_config("show_gemini", "false")
        .with_config("show_claude", "false")
        .with_config("show_openrouter", "false"),
        sample("two-providers", &[wire(&[&antigravity, &codex])])
            .with_config("show_claude", "false")
            .with_config("show_openrouter", "false"),
        // 名稱與數量都到上限
        sample(
            "crowded",
            &[wire(&[
                &entry(
                    "codex",
                    "ChatGPT Business Extended Trial",
                    &ai_windows(100, 100),
                ),
                &claude,
                &entry(
                    "gemini",
                    "Google AI Ultra for Business EDU",
                    &[
                        ("Gemini", AI_WEEK, 1, Some(day)),
                        ("Gemini", AI_5H, 2, Some(hour)),
                        ("Claude/GPT", AI_WEEK, 3, Some(day)),
                        ("Claude/GPT", AI_5H, 100, Some(hour)),
                        ("Image and video creation", AI_WEEK, 5, Some(day)),
                        ("Image and video creation", AI_5H, 6, Some(hour)),
                        ("Agents", AI_WEEK, 7, Some(day)),
                        ("Agents", AI_5H, 8, Some(hour)),
                    ],
                ),
                &openrouter,
            ])],
        )
        .with_config("metric_mode", "used")
        .with_config("active_provider", "gemini"),
        // 舊版宿主或快取的格式
        sample(
            "wire-v1",
            &[format!(
                "ai_live_state = v1|ok|{t}|codex,ok,42,29,{a},{b}|claude,signed_out,,,,|gemini,ok,93,85,{a},{b}|openrouter,ok,63,,,",
                t = now / 1_000,
                a = now / 1_000 + 7_560,
                b = now / 1_000 + 298_800,
            )],
        ),
    ]
}

/// 更新失敗、每一檔都帶著上一次報價的線路資料。
fn kept_quotes(now_s: u64) -> String {
    let (header, records) = DEMO_QUOTES.split_once(';').unwrap_or((DEMO_QUOTES, ""));
    let mut parts = header.split('|');
    let (_, at) = (parts.next(), parts.next().unwrap_or_default());
    let mut out = format!("stocks_live_state = 1|{now_s}|480");
    for record in records.split(';') {
        let _ = write!(out, ";{record}|{at}");
    }
    out
}

fn stocks() -> Vec<AuditSample> {
    let now_s = DEMO_NOW_MS / 1_000;
    let spark = "101,104,99,97,103,108,112,107,110,115,111,118";
    let sample = |name| AuditSample::new(name, &[]);
    vec![
        sample("no-data").push(STOCKS_NO_DATA),
        // 喚醒後已送出要求，還沒有回應
        sample("updating").waiting(),
        // 從來沒有取得過
        sample("failed").push(format!(
            "stocks_live_state = 1|{now_s}|480;2330||||||;0050||||||;AAPL||||||;NVDA||||||;^TWII||||||"
        )),
        // 最後一次成功是四天前，之後沒有任何回應
        sample("stale").push(DEMO_QUOTES.replacen("1796901472", &(now_s - 4 * 86_400).to_string(), 1)),
        // 取得過報價，但最近一次全部失敗
        sample("offline")
            .push(DEMO_QUOTES)
            .push(format!(
                "stocks_live_state = 1|{now_s}|480;2330||||||;0050||||||;AAPL||||||;NVDA||||||;^TWII||||||"
            )),
        // 同上，但更新失敗之後又重新載入：只有宿主帶回的上一次報價
        sample("offline-reloaded").push(kept_quotes(now_s)),
        sample("missing-symbol")
            .with_config("symbols", "1199,DEMO,NOPE,^IDX")
            .push(format!(
                "stocks_live_state = 1|{now_s}|480;1199|測試電子|TWD|118|111|{now_s}|{spark};DEMO|Demo Labs|USD|118|121.5|{now_s}|{spark};NOPE|?|||||;^IDX|示範指數|USD|4118.2|4100.1|{now_s}|{spark}"
            )),
        sample("unknown-symbols")
            .with_config("symbols", "NOPE,NADA")
            .push(format!("stocks_live_state = 1|{now_s}|480;NOPE|?|||||;NADA|?|||||")),
        sample("long-names")
            .with_config("symbols", "009988A.TW,LONGCO-B.EX,^LONGINDEX,1199")
            .push(format!(
                "stocks_live_state = 1|{now_s}|480;009988A.TW|環球永續半導體先進封裝設備股份有限公司|TWD|1180|1115.5|{now_s}|{spark};LONGCO-B.EX|Intercontinental Hypothetical Semiconductor Holdings Inc.|USD|118.4|121.5|{now_s}|{spark};^LONGINDEX|亞太地區永續發展科技領導企業加權指數|USD|24118.25|24100.1|{now_s}|{spark};1199|測試電子|TWD|118|111|{now_s}|{spark}"
            )),
        sample("extreme-prices")
            .with_config("symbols", "HUGE,TINY,^BIG,1199")
            .push(format!(
                "stocks_live_state = 1|{now_s}|480;HUGE|Huge Holdings|USD|1234567.89|1098765.43|{now_s}|{spark};TINY|Tiny Mining|USD|0.0042|0.0061|{now_s}|{spark};^BIG|示範大型指數|TWD|987654.32|1012345.67|{now_s}|{spark};1199|測試電子|TWD|0.01|0.01|{now_s}|0.01,0.01,0.01"
            )),
    ]
}

fn weather() -> Vec<AuditSample> {
    let now = DEMO_NOW_MS;
    let sample = |name| AuditSample::new(name, &[]);
    // 欄位不足的回應視為同步失敗
    let malformed = "weather_live_state = 台北|";
    let demo = || demo_state_wires("com.deskkit.weather", now).concat();
    vec![
        // 喚醒時的同步要求也以同樣的狀態回覆，不停在「更新中」
        sample("no-data")
            .step(Step::Wakeup(now))
            .push(WEATHER_NO_DATA),
        sample("waiting").waiting(),
        sample("failed").push(malformed),
        // 舊版留下的狀態：每天沒有降雨機率
        sample("without-rain").push(
            "weather_live_state = 台北|26|28|66|14|2|29|21|\
             今天,2,29,21;12/23,0,31,22;12/24,61,25,20;12/25,3,27,21;12/26,1,29,22",
        ),
        // 只有氣溫，其餘服務都沒有回報
        sample("only-temperature").push("weather_live_state = 台北|26|||||||"),
        // 每一天都是 100%，城市名稱與數值也都最長
        sample("certain-rain").push(weather_wire(
            now,
            "乞拉朋齊國際機場|-28|-41|100|118|95|-19|-34",
            "1043,188,315,24140",
            &[(95, -19, -34, Some(100)); 10],
        )),
        sample("stale").push(demo()).push(malformed),
        sample("negative").push(weather_wire(
            now,
            "諾里爾斯克|-28|-41|78|46|75|-19|-34",
            "987,82,0,300",
            &[
                (75, -19, -34, Some(100)),
                (71, -21, -36, Some(90)),
                (86, -9, -30, None),
                (3, -11, -27, Some(5)),
                (0, -24, -40, Some(0)),
            ],
        )),
        // 47°C = 117°F：主氣溫、體感與預報全部是三位數
        sample("three-digit-fahrenheit")
            .with_config("unit", "fahrenheit")
            .push(weather_wire(
                now,
                "巴格達國際機場|47|52|100|118|95|49|39",
                "998,188,200,900",
                &[
                    (95, 49, 39, Some(100)),
                    (0, 50, 40, Some(100)),
                    (1, 51, 41, Some(100)),
                    (45, 48, 38, Some(100)),
                    (82, 46, 38, Some(100)),
                ],
            )),
    ]
}

/// 計數器讀不到：頻率、使用率與引擎都沒有數值。
fn unreadable_counters() -> AuditSample {
    AuditSample::new(
        "unreadable-counters",
        &["overview", "cpu", "gpu", "processes"],
    )
    .steady()
    .tune(|batch, perf| {
        if let Some(cpu) = &mut batch.cpu {
            cpu.frequency_mhz = 0;
        }
        if let Some(gpu) = &mut batch.gpu {
            gpu.vram_used_bytes = 0;
            gpu.vram_total_bytes = 0;
        }
        if let Some(gpu) = &mut perf.gpu_detail {
            gpu.engines.clear();
            gpu.dedicated_used_bytes = 0;
            gpu.dedicated_total_bytes = 0;
            gpu.shared_used_bytes = 0;
            gpu.shared_total_bytes = 0;
        }
        if let Some(processes) = &mut perf.processes {
            for process in processes
                .top_cpu
                .iter_mut()
                .chain(&mut processes.top_memory)
            {
                process.cpu_pct = UNKNOWN_PCT;
            }
        }
    })
}

fn system_monitor() -> Vec<AuditSample> {
    let cores = |count: u16, busy: bool| -> Vec<CpuCoreSample> {
        (0..count)
            .map(|i| CpuCoreSample {
                utility_pct: if busy {
                    100.0
                } else {
                    f32::from((i * 37 + 11) % 83) + 4.0
                },
                frequency_mhz: 5_250,
            })
            .collect()
    };
    vec![
        AuditSample::new("no-gpu", &["overview", "gpu"]).tune(|batch, perf| {
            batch.gpu = None;
            perf.gpu_detail = None;
        }),
        AuditSample::new("no-thermal", &["cpu", "gpu"]).tune(|_, perf| {
            perf.thermal_zones = Some(Vec::new());
            if let Some(gpu) = &mut perf.gpu_detail {
                gpu.temperature_c = None;
            }
        }),
        AuditSample::new("32-processors", &["overview", "cpu"]).tune(|batch, perf| {
            if let Some(cpu) = &mut batch.cpu {
                cpu.logical_cores = 32;
            }
            if let Some(snapshot) = &mut perf.cpu_cores {
                snapshot.cores = cores(32, false);
            }
        }),
        AuditSample::new("all-at-100", &[])
            .steady()
            .tune(|batch, perf| {
                if let Some(cpu) = &mut batch.cpu {
                    cpu.total_utility_pct = 100.0;
                    cpu.frequency_mhz = 5_250;
                }
                if let Some(memory) = &mut batch.memory {
                    memory.used_bytes = memory.total_bytes;
                    memory.available_bytes = 0;
                    memory.used_pct = 100.0;
                }
                if let Some(gpu) = &mut batch.gpu {
                    gpu.utilization_pct = 100.0;
                    gpu.vram_used_bytes = gpu.vram_total_bytes;
                }
                if let Some(snapshot) = &mut perf.cpu_cores {
                    snapshot.cores = cores(12, true);
                }
                if let Some(gpu) = &mut perf.gpu_detail {
                    for engine in &mut gpu.engines {
                        engine.utilization_pct = 100.0;
                    }
                    gpu.dedicated_used_bytes = gpu.dedicated_total_bytes;
                    gpu.shared_used_bytes = gpu.shared_total_bytes;
                    gpu.temperature_c = Some(105.0);
                }
                if let Some(detail) = &mut perf.memory_detail {
                    detail.committed_bytes = detail.commit_limit_bytes;
                }
                if let Some(processes) = &mut perf.processes {
                    for process in processes
                        .top_cpu
                        .iter_mut()
                        .chain(&mut processes.top_memory)
                    {
                        process.cpu_pct = 100.0;
                        process.memory_bytes = 128 * GIB;
                    }
                }
                for zone in perf.thermal_zones.iter_mut().flatten() {
                    zone.celsius = 105.0;
                }
            }),
        unreadable_counters(),
        AuditSample::new("no-readings", &[]).no_readings(),
        AuditSample::new("waiting", &[]).waiting(),
    ]
}

fn io_network() -> Vec<AuditSample> {
    let volume = |letter: &str, used: u64, total: u64| {
        #[allow(clippy::cast_precision_loss)]
        let used_pct = used as f32 / total as f32 * 100.0;
        DiskVolumeSnapshot {
            mount: format!("{letter}:\\"),
            used_bytes: used * GIB,
            total_bytes: total * GIB,
            free_bytes: (total - used) * GIB,
            used_pct,
        }
    };
    let volumes = move |name, volumes: Vec<DiskVolumeSnapshot>| {
        AuditSample::new(name, &["disk-space"]).tune(|batch, _| {
            if let Some(disk) = &mut batch.disk {
                disk.volumes = volumes;
            }
        })
    };
    let link = |name, state: &str| {
        AuditSample::new(name, &["network"]).push(format!("net_quality_state = {state}"))
    };
    let drive = |name: &str, read, write, active_pct| DiskIoDevice {
        name: name.to_string(),
        read_bytes_per_sec: read,
        write_bytes_per_sec: write,
        active_pct,
    };
    let rates = [
        drive("0 C:", 14_200_000_000, 11_900_000_000, 100.0),
        drive("1 D: E:", 7_400_000_000, 6_800_000_000, 100.0),
    ];
    vec![
        // 起伏會替流量補上下限，斷線時必須固定為 0
        AuditSample::new("disconnected", &["network"])
            .steady()
            .tune(|batch, _| {
                batch.network = Some(NetworkSnapshot::default());
            }),
        link("link-measuring", ""),
        link("link-offline", "v1;4.5.3.n.n;14:02;14:02,14:03"),
        link("link-silent", "v1;x.x.x;;14:01,14:02"),
        // 品質圖：只有一筆、斷了一陣子剛恢復、三十次都沒有回應
        link("link-first", "v1;18;14:32;"),
        link(
            "link-recovered",
            "v1;4.5.4.6.4.5.x.x.x.x.x.x.x.x.5;14:32;14:24,14:25,14:26,14:27",
        ),
        link(
            "link-all-lost",
            "v1;x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x.x;14:02;14:30,14:31",
        ),
        link(
            "link-unstable",
            "v1;120.x.480.95._._.1000.x.x.210.640.x.88.1000;23:59;22:01,22:14,22:31,22:48,23:02,23:17,23:40,23:58",
        ),
        volumes("no-volumes", Vec::new()),
        volumes("one-volume", vec![volume("C", 871, 952)]),
        volumes(
            "six-volumes",
            vec![
                volume("C", 948, 952),
                volume("D", 1_210, 1_863),
                volume("E", 14_010, 14_901),
                volume("F", 0, 119),
                volume("G", 3_300, 7_452),
                volume("H", 465, 465),
            ],
        ),
        AuditSample::new("no-physical-disk", &["disk-io"]).tune(|_, perf| {
            if let Some(io) = &mut perf.disk_io {
                io.devices.clear();
            }
        }),
        AuditSample::new("unknown-activity", &["disk-io"])
            .steady()
            .tune(|_, perf| {
                for device in perf.disk_io.iter_mut().flat_map(|io| &mut io.devices) {
                    device.active_pct = UNKNOWN_PCT;
                }
            }),
        AuditSample::new("no-readings", &[]).no_readings(),
        AuditSample::new("very-high-rates", &["disk-io", "network"])
            .steady()
            .tune(|batch, perf| {
                if let Some(network) = &mut batch.network {
                    network.interface_name = "Ethernet".to_string();
                    network.wifi_ssid = None;
                    network.wifi_signal_pct = None;
                    network.rx_bytes_per_sec = 12_400_000_000;
                    network.tx_bytes_per_sec = 11_100_000_000;
                    network.local_ipv4 = Some("192.168.100.200".to_string());
                }
                if let Some(io) = &mut perf.disk_io {
                    io.devices = rates.to_vec();
                }
            }),
        AuditSample::new("waiting", &[]).waiting(),
    ]
}

/// 耳機各部位的電量（依左耳、右耳、充電盒）；`old_since_ms` 為舊讀數的時間。
fn earbuds(values: [(Option<u8>, bool); 3], old_since_ms: Option<u64>) -> WirelessBatteryDetails {
    use BatteryPartKind::{Case, Left, Right};
    WirelessBatteryDetails {
        parts: [Left, Right, Case]
            .into_iter()
            .zip(values)
            .map(|(kind, (percent, charging))| BatteryPart {
                kind,
                percent,
                charging: Some(charging),
            })
            .collect(),
        old_since_ms,
        charging_unknown: old_since_ms.is_some(),
        ..WirelessBatteryDetails::default()
    }
}

#[allow(clippy::too_many_lines)]
fn power() -> Vec<AuditSample> {
    let device = |name: &str, kind, percent, charging| WirelessDeviceBattery {
        name: name.to_string(),
        kind,
        percent,
        charging,
        protocol: "Bluetooth".to_string(),
        details: None,
    };
    let devices = [
        device(
            "會議室共用無線降噪耳機（三樓東側）",
            WirelessDeviceKind::Headset,
            100,
            true,
        ),
        device(
            "設計部人體工學藍牙滑鼠第二代",
            WirelessDeviceKind::Mouse,
            8,
            false,
        ),
        device(
            "客廳機械式無線鍵盤青軸紀念版",
            WirelessDeviceKind::Keyboard,
            54,
            false,
        ),
        device(
            "兒童房無線遊戲手把限定款",
            WirelessDeviceKind::Gamepad,
            31,
            false,
        ),
        device("書房專業繪圖板觸控筆", WirelessDeviceKind::Other, 76, false),
        device(
            "備用旅行折疊式藍牙鍵盤",
            WirelessDeviceKind::Keyboard,
            15,
            true,
        ),
        device("小型會議簡報遙控器", WirelessDeviceKind::Other, 3, false),
    ];
    // 桌上型電腦：系統仍回報電源狀態，但沒有電池百分比
    let desktop = || BatterySnapshot {
        ac_powered: true,
        ..BatterySnapshot::default()
    };
    let sample = |name, count: usize, has_battery: bool| {
        AuditSample::new(name, &[]).tune(|batch, _| {
            batch.wireless_devices = Some(devices.iter().take(count).cloned().collect());
            if !has_battery {
                batch.battery = Some(desktop());
            }
        })
    };
    // 有起伏的電量紀錄：大尺寸才會畫出走勢圖
    let tracks = [
        DEMO_BATTERY_TRACKS[0],
        (
            "會議室共用無線降噪耳機（三樓東側）",
            [60, 57, 54, 50, 62, 75, 90, 100],
            4,
        ),
        (
            "設計部人體工學藍牙滑鼠第二代",
            [20, 18, 17, 15, 14, 12, 10, 8],
            0,
        ),
        (
            "客廳機械式無線鍵盤青軸紀念版",
            [66, 65, 63, 62, 60, 58, 56, 54],
            0,
        ),
    ];
    let with_trend = |sample: AuditSample| {
        battery_history_wires(DEMO_NOW_MS, &tracks)
            .into_iter()
            .fold(sample, AuditSample::push)
    };
    vec![
        with_trend(sample("trend-one", 1, false)),
        with_trend(sample("trend-two", 2, false)),
        with_trend(sample("trend-three", 3, false)),
        with_trend(sample("trend-host", 3, true)),
        with_trend(sample("trend-earbuds", 1, true)).tune(|batch, _| {
            for dev in batch.wireless_devices.iter_mut().flatten() {
                dev.details = Some(earbuds([(Some(100), true); 3], None));
            }
        }),
        with_trend(sample("trend-chosen", 3, true)).with_config("shown_devices", "auto_lowest"),
        sample("no-devices", 0, false),
        sample("devices-waiting", 0, false).with_config("devices_waiting", "12"),
        sample("one-device", 1, false),
        sample("two-devices", 2, false),
        sample("three-devices", 3, true),
        sample("four-devices", 4, false),
        sample("seven-devices", 7, true),
        // 只回報刻度或字詞的裝置：「約 N%」與「低／中／高」
        sample("coarse-levels", 7, false).tune(|batch, _| {
            for (i, dev) in batch.wireless_devices.iter_mut().flatten().enumerate() {
                let precision = if i % 2 == 0 {
                    BatteryPrecision::Step
                } else {
                    BatteryPrecision::Level
                };
                dev.set_source("XInput", precision);
            }
        }),
        // 三項都是最寬的「100%」而且都在充電
        sample("earbuds", 1, true).tune(|batch, _| {
            for dev in batch.wireless_devices.iter_mut().flatten() {
                dev.details = Some(earbuds([(Some(100), true); 3], None));
            }
        }),
        sample("earbuds-partial", 4, false).tune(|batch, _| {
            if let Some(dev) = batch.wireless_devices.iter_mut().flatten().next() {
                (dev.percent, dev.charging) = (12, false);
                dev.details = Some(earbuds(
                    [(Some(12), false), (Some(83), true), (None, false)],
                    None,
                ));
            }
        }),
        sample("old-readings", 3, false).tune(|batch, _| {
            let since = batch.timestamp_ms.saturating_sub(59 * 60_000);
            for dev in batch.wireless_devices.iter_mut().flatten() {
                dev.details = Some(earbuds(
                    [(Some(64), false), (Some(71), false), (Some(45), false)],
                    Some(since),
                ));
            }
        }),
        // 只看一部：畫面是另一套版面，大尺寸另外列出其他裝置
        sample("chosen-device", 7, true).with_config("shown_devices", "slot_1"),
        sample("chosen-low-device", 3, true).with_config("shown_devices", "auto_lowest"),
        sample("chosen-host", 1, true).with_config("shown_devices", "host"),
        sample("chosen-earbuds", 3, true)
            .with_config("shown_devices", "slot_1")
            .tune(|batch, _| {
                if let Some(dev) = batch.wireless_devices.iter_mut().flatten().next() {
                    dev.details = Some(earbuds(
                        [(Some(12), false), (Some(100), true), (None, false)],
                        None,
                    ));
                }
            }),
        sample("chosen-coarse", 2, false)
            .with_config("shown_devices", "slot_1")
            .tune(|batch, _| {
                if let Some(dev) = batch.wireless_devices.iter_mut().flatten().next() {
                    dev.set_source("XInput", BatteryPrecision::Step);
                }
            }),
        AuditSample::new("no-readings", &[]).no_readings(),
        sample("low-battery", 0, true).tune(|batch, _| {
            if let Some(battery) = &mut batch.battery {
                battery.percent = Some(9);
                battery.remaining_secs = Some(24 * 60);
            }
        }),
        AuditSample::new("waiting", &[]).waiting(),
    ]
}

fn time() -> Vec<AuditSample> {
    let preview = |now_ms| demo_state_wires("com.deskkit.time", now_ms).concat();
    let config_only = |name, modes| AuditSample::new(name, modes).at(DEMO_NOW_MS, Varies::Config);
    vec![
        config_only("12-hour-seconds", &["clock"])
            .with_config("use_24h", "false")
            .with_config("show_seconds", "true")
            .at(LATE_EVENING_MS, Varies::Config),
        // 使用者自選城市：很少、剛好幾座，以及名稱與時差都最長的情況
        config_only("no-cities", &["clock"]).with_config("cities", ""),
        config_only("one-city", &["clock"]).with_config("cities", "vancouver"),
        config_only("two-cities", &["clock"]).with_config("cities", "taipei,vancouver"),
        config_only("four-cities", &["clock"]).with_config("cities", "taipei,seoul,london,vancouver"),
        config_only("six-cities", &["clock"])
            .with_config("cities", "seoul,taipei,paris,sydney,chicago,mumbai"),
        config_only("long-cities", &["clock"])
            .with_config(
                "cities",
                "stockholm,amsterdam,kathmandu,johannesburg,san_francisco,honolulu,ho_chi_minh,barcelona,copenhagen",
            )
            .with_config("use_24h", "false")
            .at(LATE_EVENING_MS, Varies::Config),
        config_only("five-digit-countdown", &["countdown"])
            .with_config("title", "全家人一起環遊世界的約定")
            .with_config("target_date", "2060-10-01"),
        config_only("past-countdown", &["countdown"])
            .with_config("title", "搬進新家的那一天")
            .with_config("target_date", "2026-03-15"),
        AuditSample::new("six-week-month", &["calendar"])
            .push(preview(SIX_WEEK_MONTH_MS))
            .at(SIX_WEEK_MONTH_MS, Varies::Date),
        // 沒有連結任何行事曆：真實月曆，行程區只有登入提示
        AuditSample::new("unlinked", &["calendar"]).push(format!(
            "calendar_events_state = v1;tz={};st=none",
            deskkit_connect::local_utc_offset_minutes()
        )),
        // 已連結行事曆，但接下來沒有行程
        AuditSample::new("no-events", &["calendar"])
            .with_config("ics_url", "https://example.com/calendar.ics")
            .push(format!(
                "calendar_events_state = v1;tz={};at={};st=ok;marks=20261201:0",
                deskkit_connect::local_utc_offset_minutes(),
                DEMO_NOW_MS / 1_000
            )),
        // 有網頁的行程：平時，以及點過一次、顯示網域等第二次點擊
        linked_events("event-links"),
        linked_events("event-link-asked").step(Step::Action("open_event:4ce1922f1e8e2c98")),
    ]
}

fn linked_events(name: &'static str) -> AuditSample {
    AuditSample::new(name, &["calendar"])
        .with_config("ics_url", "https://example.com/calendar.ics")
        .push(format!(
            "calendar_events_state = v1;tz={};at={};st=ok;marks=20261201:0;\
             ev=20261210|1400|1530|i|設計評審|3F 會議室|https://meet.example.com/deskkit/review?room=3;\
             ev=20261211|1000|1030|m|牙醫回診||https://outlook.office.com/calendar/item/1;\
             ev=20261212|A||i|繳信用卡費|",
            deskkit_connect::local_utc_offset_minutes(),
            DEMO_NOW_MS / 1_000
        ))
}

fn focus() -> Vec<AuditSample> {
    const TITLES: [&str; 5] = [
        "整理下半年度跨部門合作專案的會議紀錄並寄給所有與會者確認",
        "預約牙醫",
        "回覆房東關於冷氣維修時間與費用分攤方式的訊息",
        "Review the quarterly accessibility report before Friday afternoon",
        "買牛奶、雞蛋、全麥吐司、無糖優格與週末露營要用的瓦斯罐",
    ];
    // 本機筆記最多 12 筆，其餘來自雲端帳號，合計 20 筆
    let mut notes: Vec<String> = TITLES
        .iter()
        .cycle()
        .take(12)
        .enumerate()
        .map(|(i, title)| format!("[{}] {title}", if i % 4 == 3 { 'x' } else { ' ' }))
        .collect();
    notes.push("todo_account_state=v1;g=connected;m=none;a=none".to_string());
    let cloud: Vec<String> = TITLES
        .iter()
        .cycle()
        .take(8)
        .enumerate()
        .map(|(i, title)| format!("t=g~task{i}~{}~{title}", u8::from(i % 3 == 2)))
        .collect();
    notes.push(format!(
        "todo_state=v1;st=ok;at={};{}",
        DEMO_NOW_MS / 1_000,
        cloud.join(";")
    ));
    // 前幾天陸續完成幾項：最近 7 天的長條
    let day_ms = 24 * 60 * MINUTE_MS;
    let open: Vec<String> = TITLES.iter().map(|title| format!("[ ] {title}")).collect();
    let done = [
        (5, "toggle:0"),
        (3, "toggle:1"),
        (3, "toggle:2"),
        (1, "toggle:3"),
    ];
    let week = done.into_iter().fold(
        AuditSample::new("done-this-week", &[]).push(open.join("\n")),
        |sample, (days_ago, id)| {
            sample
                .step(Step::Wakeup(DEMO_NOW_MS - days_ago * day_ms))
                .step(Step::Action(id))
        },
    );
    // 「清單」「雙欄」「焦點」各畫一次（`style_matrix` 交叉 `todo_layout`）
    vec![
        week,
        AuditSample::new("three-todos", &[]).push(notes[..3].join("\n")),
        AuditSample::new("all-done", &[]).push("[x] 預約牙醫\n[x] 買牛奶"),
        AuditSample::new("empty-list", &[]).push(""),
        AuditSample::new("twenty-long-todos", &[]).push(notes.join("\n")),
        dated("due-dates"),
        dated("editing").step(Step::Action("open:1")),
        dated("editing-undated").step(Step::Action("open:4")),
        dated("bin-pressed")
            .step(Step::Action("open:0"))
            .step(Step::Action("edit_delete")),
        AuditSample::new("many-due-dates", &[]).push(
            notes[..12]
                .iter()
                .enumerate()
                .map(|(i, line)| format!("{line} {{due:2026-12-{:02}}}", i + 4))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        cloud_edit("cloud-editing", ""),
        cloud_edit("cloud-saving", "p~0~td~回覆會議邀請並附上議程~20261211"),
        cloud_edit("cloud-saved", "s~0~d~回覆會議邀請~20261211"),
        cloud_edit("cloud-failed", "f~0~td~回覆會議邀請並附上議程~20261211"),
        cloud_edit(
            "cloud-conflict",
            "c~0~td~回覆會議邀請並附上議程與上次的會議紀錄~20261211~婉拒會議邀請並請同事代為出席說明~20261214",
        ),
        cloud_edit("cloud-gone", "g~0~t~回覆會議邀請並附上議程~20261209"),
        cloud_edit("cloud-refused", "x~0~t~回覆會議邀請並附上議程~20261209"),
        cloud_edit("cloud-held", "h~0~d~回覆會議邀請~20261211"),
        cloud_edit("cloud-date-refused", "r~0~d~回覆會議邀請~20261211"),
        cloud_list("cloud-idle"),
        cloud_refresh("cloud-refreshing", None),
        cloud_refresh("cloud-refreshed", Some(Outcome::Done)),
        cloud_refresh("cloud-refresh-failed", Some(Outcome::Failed)),
        cloud_refresh("cloud-refresh-too-soon", Some(Outcome::Done))
            .step(Step::Action("sync_todo")),
        cloud_list("cloud-repeating").step(Step::Action("open:2")),
        cloud_list("icloud-read-only").step(Step::Action("open:3")),
        cloud_list("cloud-edits-listed").push(format!(
            "{}\ntodo_edits_state=v1;e=g~l|a~f~0~t~回覆會議邀請並附上議程~20261209;\
             e=m~l|b~p~0~t~每週澆花與施肥~20261212",
            cloud_lines()
        )),
    ]
}

/// 按了「立即更新」；`outcome` 為宿主送回的結果，沒有時還在更新。
fn cloud_refresh(name: &'static str, outcome: Option<Outcome>) -> AuditSample {
    let mut sample = cloud_list(name)
        .step(Step::Wakeup(DEMO_NOW_MS))
        .step(Step::Action("sync_todo"));
    sample.ends_on_step = true;
    match outcome {
        Some(outcome) => sample.push(format!("{RESULT_KEY}={}", outcome.to_wire(1))),
        None => sample,
    }
}

/// 三個帳號的待辦各一項，Microsoft 的那項會重複。
fn cloud_lines() -> String {
    format!(
        "[ ] 整理照片\n\
         todo_account_state=v1;g=connected;m=connected;a=connected\n\
         todo_state=v1;st=ok;at={};t=g~l|a~0~回覆會議邀請~20261209;t=m~l|b~0~每週澆花~20261212;\
         t=a~l|c~0~繳停車費~20261215;r=m~l|b",
        DEMO_NOW_MS / 1_000
    )
}

fn cloud_list(name: &'static str) -> AuditSample {
    AuditSample::new(name, &[]).push(cloud_lines())
}

/// 正在編輯一項 Google 待辦；`edit` 為還沒存回帳號的修改。
fn cloud_edit(name: &'static str, edit: &str) -> AuditSample {
    let wire = if edit.is_empty() {
        cloud_lines()
    } else {
        format!("{}\ntodo_edits_state=v1;e=g~l|a~{edit}", cloud_lines())
    };
    AuditSample::new(name, &[])
        .push(wire)
        .step(Step::Action("open:1"))
}

/// 逾期、今天、之後與沒有到期日的項目，以及一項雲端待辦。
fn dated(name: &'static str) -> AuditSample {
    AuditSample::new(name, &[]).push(format!(
        "[ ] 繳信用卡費 {{due:2026-12-07}}\n\
         [ ] 回覆房東關於冷氣維修時間與費用分攤方式的訊息 {{due:2026-12-10}}\n\
         [ ] 準備週五的簡報 {{due:2026-12-11}}\n\
         [ ] 預約牙醫 {{due:2026-12-22}}\n\
         [ ] 整理照片\n\
         [x] 買牛奶\n\
         todo_account_state=v1;g=connected;m=none;a=none\n\
         todo_state=v1;st=ok;at={};t=g~a~0~寄出合約~20261209",
        DEMO_NOW_MS / 1_000
    ))
}

/// 鬧鐘小工具的示意內容鍵：只在記憶體使用，不排程、不響。
const ALARM_KEY: &str = "alarm_preview_state";
/// 管理中心預覽的三個鬧鐘。
pub const DEMO_ALARMS: &str = "1;7;30;31;1;起床|2;9;0;0;0;|3;22;30;127;1;準備睡覺";
/// 一般使用的七個鬧鐘。
const SEVEN_ALARMS: &str = "1;6;0;96;1;晨跑|2;7;30;31;1;起床|3;9;0;0;0;|4;12;30;127;1;吃藥|\
                            5;18;0;31;1;下班|6;22;30;127;1;準備睡覺|7;23;30;127;0;關燈";

fn alarm() -> Vec<AuditSample> {
    // 當天 23:18：下一個鬧鐘是明天 07:30
    let night = DEMO_NOW_MS - DEMO_NOW_MS % (24 * 60 * MINUTE_MS) + (15 * 60 + 18) * MINUTE_MS;
    let sample = |name, wire: String| {
        AuditSample::new(name, &[])
            .push(format!("{ALARM_KEY} = {wire}"))
            .at(night, Varies::Data)
    };
    let scene = |name, scene: &str| sample(name, format!("{SEVEN_ALARMS}@{scene}"));
    let long: Vec<String> = (0..8)
        .map(|i| {
            format!(
                "{i};{};59;{};1;一二三四五六七八九十十一",
                10 + i,
                0b101_0101 >> (i % 3)
            )
        })
        .collect();
    let twelve = |sample: AuditSample| sample.with_config("use_24h", "false");
    vec![
        sample("empty", String::new()),
        sample("seven", SEVEN_ALARMS.to_string()),
        sample("eight-long", long.join("|")),
        sample("all-off", SEVEN_ALARMS.replace(";1;", ";0;")),
        scene("missed", "missed=2"),
        scene("in-game", "game=2"),
        scene("asleep", "asleep=2"),
        twelve(scene("asleep-12h", "asleep=4")),
        twelve(scene("in-game-12h", "game=2")),
        scene("snoozed", "snooze=2"),
        scene("unanswered", "unanswered=2"),
        scene("ringing", "ring=2"),
        scene("editing", "edit=2"),
        scene("bin-pressed", "armed=2"),
        sample("ringing-long", format!("{}@ring=7", long.join("|"))),
        sample("editing-long", format!("{}@edit=7", long.join("|"))),
        sample("one", "1;7;30;0;1;起床".to_string()),
        sample("two", "1;7;30;0;1;起床|2;22;0;31;1;吃藥".to_string()),
        // 只有一個、只響一次：沒有「接下來」
        sample("one-ringing", "1;7;30;0;1;起床@ring=1".to_string()),
        twelve(sample("empty-12h", String::new())),
        twelve(sample("seven-12h", SEVEN_ALARMS.to_string())),
        twelve(scene("ringing-12h", "ring=4")),
        twelve(scene("editing-12h", "edit=4")),
    ]
}

/// 管理中心預覽的五則便條紙：顏色與文字。
const DEMO_NOTES: [(&str, &str); 5] = [
    (
        "yellow",
        "週末採買：全脂牛奶、雞蛋、番茄、義大利麵、咖啡豆，記得帶購物袋，順路把書還給圖書館。",
    ),
    ("pink", "媽媽生日：訂蛋糕，六點前到餐廳"),
    ("green", "陽台的薄荷三天澆一次水"),
    ("blue", "Wi-Fi 分享給客人用的那一組在路由器背面"),
    ("yellow", "書單：設計的心理學"),
];

/// 便條紙的示意內容：與小工具存進 KV 的格式相同，換行寫成 `\n`。
fn sticky_wire(at: usize, notes: &[(&str, &str)]) -> String {
    let mut wire = format!("sticky_preview_state = v1;{at};yellow;");
    for (back, (tint, text)) in (0_u64..).zip(notes) {
        let edited = DEMO_NOW_MS - back * 3 * DAY_MS;
        let _ = write!(wire, "\\n{tint};{edited};{text}");
    }
    wire
}

fn sticky() -> Vec<AuditSample> {
    let sample = |name, wire: String| AuditSample::new(name, &[]).push(wire);
    let long = "一張便條紙寫滿時的樣子，字很多也不縮小，放不下的部分用刪節號結束。".repeat(12);
    let link = "https://example.com/a/very/long/path/without/any/spaces/index.html?id=1234567890";
    let eight: Vec<(&str, &str)> = (0..8).map(|i| DEMO_NOTES[i % 5]).collect();
    vec![
        sample("empty", sticky_wire(0, &[])),
        sample("one-short", sticky_wire(0, &[("green", "繳房租")])),
        sample("one-long", sticky_wire(0, &[("blue", &long)])),
        sample("link", sticky_wire(0, &[("pink", link), ("blue", link)])),
        sample("two", sticky_wire(1, &DEMO_NOTES[..2])),
        sample("eight", sticky_wire(3, &eight)),
        sample("all-long", sticky_wire(0, &[("pink", long.as_str()); 8])),
        // 右鍵選單的動作
        AuditSample::new("next-color", &[])
            .push(sticky_wire(0, &DEMO_NOTES))
            .step(Step::Action("next"))
            .step(Step::Action("color")),
    ]
}

/// 快速控制的示意狀態。
const DEMO_CONTROLS: &str =
    "controls_state = wifi:on;bluetooth:on;hdr:off;dark:on;light:62;screen:2560x1440@144";

fn controls() -> Vec<AuditSample> {
    let sample = |name, state: &str| {
        AuditSample::new(name, &[]).push(format!(
            "controls_state = {state}\naudio_devices_state = {DEMO_AUDIO_DEVICES}"
        ))
    };
    vec![
        AuditSample::new("waiting", &[]).waiting(),
        sample("all-on", "wifi:on;bluetooth:on;hdr:on;dark:on;light:100;screen:3840x2160@240"),
        // 一般桌上型電腦：沒有藍牙、外接螢幕
        sample("desktop", "wifi:off;bluetooth:none;hdr:none;dark:off;screen:1920x1080@60"),
        sample("switching", "wifi:off~;bluetooth:on~;hdr:off~;dark:on;light:0"),
        sample("failed", "wifi:on!;bluetooth:off!;hdr:on!;dark:on;light:7"),
        sample("locked", "wifi:locked;bluetooth:locked;hdr:locked;dark:off;light:50"),
        sample("muted", "wifi:on;bluetooth:off;hdr:off;dark:on;light:62").tune(|batch, _| {
            if let Some(audio) = &mut batch.audio {
                audio.muted = true;
            }
        }),
        sample("screen-keys", "wifi:on;bluetooth:off;hdr:on;dark:on;light:62")
            .with_config("narrow_keys", "screen"),
        AuditSample::new("no-output", &[])
            .push("controls_state = wifi:on;bluetooth:on;hdr:off;dark:on;light:62\naudio_devices_state = ")
            .tune(|batch, _| batch.audio = None),
    ]
}

/// 相簿的宿主狀態：`狀態;第幾張;總數;暫停;日期;略過數`。
fn album_wire(state: &str) -> String {
    format!("album_state = v1;{state}")
}

fn album() -> Vec<AuditSample> {
    [
        ("no-folder", "none;0;0;0;;0"),
        ("scanning", "scanning;0;0;0;;0"),
        ("scanning-long", "scanning_long;0;0;0;;0"),
        ("empty", "empty;0;0;0;;0"),
        ("missing", "missing;0;0;0;;0"),
        ("denied", "denied;0;0;0;;0"),
        ("unreadable", "unreadable;0;0;0;;12"),
        ("cloud", "cloud;0;0;0;;0"),
        ("paused", "ok;5000;5000;1;2024-12-31;0"),
        ("missing-with-photos", "missing;5;24;0;2024-10-03;0"),
        ("one-photo", "ok;1;1;0;2024-10-03;0"),
    ]
    .into_iter()
    .map(|(name, state)| AuditSample::new(name, &[]).push(album_wire(state)))
    .collect()
}

fn home() -> Vec<AuditSample> {
    use crate::home_samples::{PENDING, demo, states};
    let state = |(name, wire): (&'static str, String)| AuditSample::new(name, &[]).push(wire);
    let pending = PENDING.map(|(name, action)| {
        AuditSample::new(name, &[])
            .push(demo())
            .step(Step::Action(action))
    });
    states().into_iter().map(state).chain(pending).collect()
}

fn timer() -> Vec<AuditSample> {
    let countdown = |name, state: String| {
        AuditSample::new(name, &["timer"])
            .push(timer_wires(DEMO_NOW_MS))
            .push(format!("preview_state = timer_countdown|v1;{state}"))
    };
    let stopwatch = |name, state: String| {
        AuditSample::new(name, &["stopwatch"])
            .push(format!("preview_state = timer_stopwatch|v1;{state}"))
    };
    let pomodoro = |name, state: String| {
        AuditSample::new(name, &["pomodoro"])
            .push(timer_wires(DEMO_NOW_MS))
            .push(format!("preview_state = pomodoro_state|v1;{state}"))
    };
    let now = DEMO_NOW_MS;
    let recents = format!(
        "1500@{},600@{},210@{}",
        now - 20 * MINUTE_MS,
        now - 50 * MINUTE_MS,
        now - DAY_MS
    );
    let laps: Vec<String> = (1..=99_u64).map(|n| (n * 41_300).to_string()).collect();
    vec![
        countdown("ready", format!("1500;0;1500;0;{recents};1500")),
        countdown("paused", format!("1500;2;672;0;{recents};1500")),
        countdown(
            "time-up",
            format!("1500;3;0;{};{recents};1500", now - 60_000),
        ),
        countdown(
            "over-an-hour",
            format!("5400;1;3920;{};{recents};5400", now + 3_920_000),
        ),
        AuditSample::new("first-use", &["timer", "stopwatch", "pomodoro"]).at(now, Varies::Config),
        stopwatch(
            "stopwatch-paused",
            "0;172400;0;49500,88400,130500".to_string(),
        ),
        stopwatch(
            "99-laps",
            format!("1;4100000;{};{}", now - 5_000, laps.join(",")),
        ),
        pomodoro("focus-ready", "0;0;1500;0;1".to_string()),
        pomodoro(
            "short-break-running",
            format!("1;1;192;{};2", now + 192_000),
        ),
        pomodoro("long-break-ready", "2;0;900;0;4".to_string()),
        pomodoro("finished", format!("0;1;5;{};2", now - 1_000)),
        // 沒有紀錄、按下開始：不畫空的圖
        AuditSample::new("no-record-running", &["pomodoro"])
            .step(Step::Action("start_pause"))
            .step(Step::Wakeup(now - 187_000)),
    ]
}

fn media() -> Vec<AuditSample> {
    let sample = |name, modes, devices: &str| {
        AuditSample::new(name, modes).push(format!("audio_devices_state = {devices}"))
    };
    let demo = DEMO_AUDIO_DEVICES;
    let lyrics = |name, state: &str| {
        sample(name, &["now-playing"], demo).push(format!("lyrics_state = {state}"))
    };
    vec![
        sample("no-output", &["volume-mixer"], "").tune(|batch, _| batch.audio = None),
        AuditSample::new("waiting", &["now-playing", "volume-mixer"]).waiting(),
        AuditSample::new("no-readings", &["now-playing", "volume-mixer"]).no_readings(),
        sample("unknown-length", &["now-playing"], demo).tune(|batch, _| {
            if let Some(media) = &mut batch.media {
                media.position_secs = 0;
                media.duration_secs = 0;
            }
            batch.media_timeline = None;
        }),
        sample("nothing-playing", &["now-playing"], demo).tune(|batch, _| {
            batch.media = None;
            batch.media_timeline = None;
        }),
        sample("long-title", &["now-playing"], demo).tune(|batch, _| {
            batch.media = Some(MediaSnapshot {
                title: "雨夜的便利商店與最後一班開往海邊的電車（2026 年巡迴演唱會完整版）"
                    .to_string(),
                artist: "城市夜行管弦樂團 feat. 遠方的合唱團 & The Hypothetical Strings"
                    .to_string(),
                album: "寫給還沒睡著的人：十週年紀念豪華重製盤".to_string(),
                source_app: "Microsoft Edge".to_string(),
                is_playing: true,
                position_secs: 3_905,
                duration_secs: 12_345,
            });
            batch.media_timeline = Some(demo_timeline(3_905, 12_345, DEMO_NOW_MS));
        }),
        sample(
            "muted",
            &[],
            "d1|Realtek(R) Audio|62|1|1;d2|AirPods Pro|55|0|0;d3|DELL U2723QE|40|0|0",
        )
        .tune(|batch, _| {
            if let Some(audio) = &mut batch.audio {
                audio.muted = true;
            }
        }),
        sample(
            "one-output",
            &["volume-mixer"],
            "d1|Realtek(R) Audio|62|0|1",
        ),
        sample("five-outputs", &["volume-mixer"], FIVE_OUTPUTS),
        // 清單打開：兩、三個裝置，以及超過一頁
        sample("list-open", &[], demo).step(Step::Action("outputs_open")),
        sample("five-outputs-open", &[], FIVE_OUTPUTS).step(Step::Action("outputs_open")),
        sample("nine-outputs", &[], NINE_OUTPUTS),
        sample("nine-outputs-open", &[], NINE_OUTPUTS).step(Step::Action("outputs_open")),
        sample("nine-outputs-last-page", &[], NINE_OUTPUTS)
            .step(Step::Action("outputs_open"))
            .step(Step::Action("outputs_prev")),
        // 歌詞的其他狀態；其他風格不受影響
        lyrics("lyrics-no-folder", "pick;-1;"),
        lyrics("lyrics-missing", "none;-1;"),
        lyrics("lyrics-looking", "wait;-1;"),
        lyrics(
            "lyrics-before-first",
            "ok;-1;第一行還沒開始唱\u{1f}第二行\u{1f}第三行",
        ),
        lyrics("lyrics-last-line", "ok;1;倒數第二行\u{1f}最後一行"),
        lyrics(
            "lyrics-no-position",
            "still;-1;窗外的雨慢慢停了\u{1f}街燈一盞一盞亮起\u{1f}我們沿著河堤散步",
        ),
        lyrics(
            "lyrics-long-lines",
            "ok;2;And I would walk another hundred quiet streets before the morning comes\u{1f}這一行歌詞特別長，長到一定要換成兩行才放得下，而且還有一點點放不進去的部分\u{1f}Somewhere between the last train and the first light we keep on singing the same old song\u{1f}這一行歌詞特別長，長到一定要換成兩行才放得下\u{1f}短",
        ),
        // 切換失敗：勾號回到原來的裝置
        sample("switch-failed", &[], demo)
            .step(Step::Action("outputs_open"))
            .step(Step::Action("set_device:d2"))
            .push(format!("audio_devices_state = {demo};!switch-failed")),
        sample("switch-failed-in-place", &[], demo)
            .step(Step::Action("set_device:d2"))
            .push(format!("audio_devices_state = {demo};!switch-failed")),
    ]
}

/// 五個名稱很長的輸出裝置。
const FIVE_OUTPUTS: &str = "d1|喇叭 (Realtek(R) Audio)|100|0|1;d2|耳機 (會議室共用藍牙降噪耳機第二代)|55|0|0;d3|客廳家庭劇院環繞音響 (Demo Display Audio)|40|1|0;d4|Headphones (2- USB Studio Interface Pro)|0|0|0;d5|DELL U2723QE|7|0|0|display";
/// 九個輸出裝置，使用中的排在最後。
const NINE_OUTPUTS: &str = "d1|喇叭 (Realtek(R) Audio)|100|0|0;d2|耳機 (會議室共用藍牙降噪耳機第二代)|55|0|0;d3|客廳家庭劇院環繞音響 (Demo Display Audio)|40|1|0;d4|Headphones (2- USB Studio Interface Pro)|0|0|0;d5|DELL U2723QE|7|0|0|display;d6|LG OLED55C3|20|0|0|display;d7|Meeting Room Wireless Conference Speakerphone Extended Edition|64|0|0;d8|WH-1000XM5|33|1|0;d9|錄音室監聽喇叭左右聲道專用數位介面第三代|100|1|1";

/// 示意的歌詞（自己寫的句子）：`<狀態>;<目前行>;<各行，以 U+001F 分隔>`。
const DEMO_LYRICS: &str = "ok;4;窗外的雨慢慢停了\u{1f}街燈一盞一盞亮起\u{1f}我們沿著河堤散步\u{1f}風裡有剛泡好的茶香\u{1f}今晚的月亮很近\u{1f}近得像伸手就能碰到\u{1f}你說明天還要早起\u{1f}卻捨不得先說再見\u{1f}所以再走一段路吧\u{1f}直到故事慢慢說完\u{1f}把今天收進口袋裡\u{1f}留一點光給回家的人\u{1f}晚安，這座小小的城市";
/// 示意的連線品質：最近 15 分鐘，每 30 秒一次。
const DEMO_LINK: &str = "v1;3.4.3.5.4.3.4.6.5.4.3.4.8.5.4.4.3.5.4.3.4.4.6.4.3.4.5.4.3.4;14:32;";

/// 一般示意資料的輸出裝置清單（`<id>|<名稱>|<音量>|<靜音>|<預設>[|<種類>]`）。
pub const DEMO_AUDIO_DEVICES: &str =
    "d1|Realtek(R) Audio|62|0|1;d2|AirPods Pro|55|0|0|headphones;d3|DELL U2723QE|40|0|0|display";

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    use deskkit_common::package::PackageRegistry;
    use deskkit_common::{ConfigFieldType, WidgetManifest};

    use super::*;
    use crate::style_matrix::style_cases;

    /// 有示意狀態的套件（套件 ID 去掉前綴，同時是 `widgets/widget-*` 的資料夾名稱）。
    const PACKAGES: [&str; 12] = [
        "ai-usage",
        "stocks",
        "weather",
        "system-monitor",
        "io-network",
        "power",
        "time",
        "focus",
        "media",
        "album",
        "alarm",
        "home",
    ];

    fn manifest(name: &str) -> WidgetManifest {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../widgets/widget-{name}/manifest.toml"));
        WidgetManifest::from_toml_str(&std::fs::read_to_string(path).expect("manifest"))
            .expect("valid manifest")
    }

    /// 不需要建置套件就能擋下的錯誤：模式、設定鍵與選項值必須真的存在，遙測必須在權限遮罩後仍不同。
    #[test]
    fn samples_only_use_declared_modes_settings_and_telemetry() {
        for name in PACKAGES {
            let id = format!("com.deskkit.{name}");
            let manifest = manifest(name);
            let styles = style_cases(&manifest, &manifest.default_config_map());
            let samples = samples_for(&id);
            assert!(!samples.is_empty(), "{id}");
            for sample in samples {
                let label = format!("{id} {}", sample.name);
                let cases = sample.cases(&styles);
                assert!(!cases.is_empty(), "{label}: 沒有任何樣式");
                for mode in sample.modes {
                    assert!(cases.iter().any(|c| c.mode == *mode), "{label}: {mode}");
                }
                for (key, value) in &sample.config {
                    // 主程式提供的值，不是設定項
                    if crate::LIVE_ONLY_KEYS.contains(key) {
                        continue;
                    }
                    let field = manifest
                        .config
                        .iter()
                        .find(|f| f.key == *key)
                        .expect(&label);
                    match field.field_type {
                        ConfigFieldType::Choice => {
                            assert!(field.options.iter().any(|o| o.value == *value), "{label}");
                        }
                        ConfigFieldType::Bool => {
                            assert!(matches!(*value, "true" | "false"), "{label}");
                        }
                        ConfigFieldType::Text | ConfigFieldType::Number => {}
                    }
                    assert_ne!(field.default, *value, "{label}: {key} 與預設相同");
                }
                if sample.steps.is_empty() && sample.varies == Varies::Data {
                    // 只靠遙測的狀態：遮罩後必須與一般示意資料不同（等待中則是完全沒有遙測）
                    let demo = AuditSample::new("demo", &[]).telemetry.expect("demo");
                    let masked = |t: &(MaskedTelemetryBatch, PerformanceBatch)| {
                        (
                            t.0.mask_for_manifest(&manifest),
                            t.1.mask_for_manifest(&manifest),
                        )
                    };
                    if let Some(telemetry) = &sample.telemetry {
                        assert!(
                            masked(telemetry) != masked(&demo),
                            "{label}: 遙測與一般示意資料相同"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn requested_dates_have_the_shape_they_claim() {
        let local = |ms: u64| i64::try_from(ms / 1_000).expect("secs") + 8 * 3_600;
        let day = local(SIX_WEEK_MONTH_MS).div_euclid(86_400);
        assert_eq!(crate::crash_recovery::civil_from_days(day), (2026, 8, 15));
        // 1970-01-01 是週四：八月一日為週六，週日開頭要空 6 格、週一開頭要空 5 格
        let sunday_based = (day - 14 + 4).rem_euclid(7);
        assert_eq!(sunday_based, 6);
        assert!((sunday_based - 1 + 31) > 35);
        assert_eq!(
            local(LATE_EVENING_MS).rem_euclid(86_400),
            22 * 3_600 + 58 * 60 + 48
        );
    }

    #[test]
    fn quote_probe_changes_only_the_prices() {
        let wire = "stocks_live_state = 1|9|480;AAA|甲|TWD|10|11|8|1,2;BBB||||||";
        assert_eq!(
            quotes_with_price_length(wire, false),
            "stocks_live_state = 1|9|480;AAA|甲|TWD|2|2|8|2,2,2;BBB||||||"
        );
        assert!(quotes_with_price_length(wire, true).contains("AAA|甲|TWD|138880.12|"));
    }

    /// 每個狀態在每個模式都要讓畫面與一般示意資料不同。
    ///
    /// 主程式不相依任何小工具，只能以建置好的套件驗證：由環境變數 `DESKKIT_AUDIT_PACKAGES_DIR` 指定
    /// （`scripts/check-all.ps1` 在套件齊全時設定），未設定時略過。`--audit-layout` 每次執行都做同一項檢查。
    #[test]
    fn every_sample_changes_the_rendered_tree() {
        let Some(dir) = std::env::var_os("DESKKIT_AUDIT_PACKAGES_DIR").map(PathBuf::from) else {
            eprintln!("略過：沒有設定 DESKKIT_AUDIT_PACKAGES_DIR");
            return;
        };
        let opts = crate::CliOptions {
            trust_store: std::env::var_os("DESKKIT_AUDIT_TRUST_STORE").map(PathBuf::from),
            ..crate::CliOptions::defaults(false)
        };
        let registry = PackageRegistry::discover(&crate::resolve_package_search_dirs(Some(&dir)));
        let host = crate::new_wasm_host(&opts, None).expect("wasm host");
        let mut unchanged = Vec::new();
        for name in PACKAGES {
            let id = format!("com.deskkit.{name}");
            let pkg = registry
                .all()
                .into_iter()
                .find(|p| p.id() == id)
                .expect(&id);
            let styles = style_cases(&pkg.manifest, &pkg.manifest.default_config_map());
            let mut baselines = HashMap::new();
            for sample in samples_for(&id) {
                unchanged.extend(
                    crate::render_sample(&host, pkg, &sample, &styles, &mut baselines)
                        .expect("render")
                        .unchanged_modes
                        .into_iter()
                        .map(|mode| format!("{id} {} [{mode}]", sample.name)),
                );
            }
        }
        assert!(unchanged.is_empty(), "沒有作用的狀態：{unchanged:#?}");
    }
}
