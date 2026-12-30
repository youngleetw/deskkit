//! 管理中心預覽的示意內容：小工具沒有任何真實資料時（未登入、離線、沒有裝置、還沒加入項目），小工具庫與
//! 設定頁的預覽改用這裡的固定內容，圖片旁由管理中心標示「示意」。
//!
//! - **什麼時候用**：[`needs_sample`] 看宿主手上的資料本身（遙測欄位、宿主回寫的狀態、設定的項目），不看畫面
//!   上的文字。真實資料一到就換回來；播放、裝置或網路短暫中斷（[`REAL_GRACE_MS`]）不會閃成示意內容。
//! - **只到預覽為止**：內容只送進 [`crate::live_thumbs`] 另外載入的預覽沙盒。那種沙盒的 KV 只在記憶體、不能發
//!   通知，要求的宿主動作（連網、登入、開啟）全部丟棄；這裡的函式只讀取傳入的設定並回傳新的值，不碰
//!   桌面小工具、設定檔、快取與帳號。拖到桌面時跟著游標的圖片不使用示意內容
//!   （[`deskkit_render::ManagerThumbnailRequest::allow_sample`]）。
//! - **使用者的設定**：外觀選項照用，看得出選了什麼樣子；帳號、私人網址與裝置名稱不帶入。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use deskkit_common::host_options::POWER_SHOWN_KEY;
use deskkit_common::launcher::item_key;
use deskkit_common::package::serialize_config_kv;
use deskkit_common::{MaskedTelemetryBatch, PerformanceBatch, WidgetManifest};
use deskkit_runtime::SandboxedComponentWidget;

use crate::live_thumbs::{AI_STATE_KEY, has_quote};
use crate::thumbnails::{demo_performance_batch, demo_telemetry_batch};
use crate::{audit_samples, lower_memory};

/// 真實資料中斷不到這麼久時仍維持真實的畫面（換歌、藍牙重新連線）。
pub const REAL_GRACE_MS: u64 = 5_000;
/// 示意內容的時間多久跟上一次現在（行程、重置倒數與日期）。
pub const REFRESH_MS: u64 = 30 * 60_000;
/// 走勢的筆數（每秒一筆）。
const SERIES_LEN: u16 = 60;
/// 記憶體卡片另外餵入的較長走勢：筆數與間隔。
const MEMORY_LEN: u16 = 40;
const MEMORY_INTERVAL_MS: u64 = 30_000;

/// 啟動器的示意項目。
const LAUNCHER_ITEMS: [&str; 6] = [
    "GitHub | https://github.com",
    "YouTube | https://www.youtube.com",
    "Notion | https://www.notion.so",
    "Gmail | https://mail.google.com",
    "地圖 | https://maps.google.com",
    "Figma | https://www.figma.com",
];
/// 示意內容不採用使用者這些設定：帳號、私人網址，以及會讓示意裝置被濾掉的條件。
const DROPPED_KEYS: [&str; 9] = [
    "ics_url",
    "google_client_id",
    "google_client_secret",
    "ms_client_id",
    "apple_id",
    "apple_app_password",
    "device_keyword",
    "folder",
    "lyrics_folder",
];

/// 宿主目前的資料。
#[derive(Debug, Clone, Copy)]
pub struct Readings<'a> {
    pub telemetry: &'a MaskedTelemetryBatch,
    pub performance: &'a PerformanceBatch,
}

/// 這種內容現在是否沒有任何真實資料可以顯示。`values` 為小工具的設定與宿主回寫的狀態。
///
/// 只有官方小工具有示意內容；不需要資料的內容（時鐘、倒數日、番茄鐘等）一律為 `false`。
pub fn needs_sample(
    package: &str,
    mode: &str,
    values: &BTreeMap<String, String>,
    readings: Readings<'_>,
) -> bool {
    let wire = |key: &str| values.get(key).map_or("", String::as_str);
    let on = |key: &str| values.get(key).is_none_or(|v| v != "false");
    let Readings {
        telemetry: t,
        performance: p,
    } = readings;
    let battery = || t.battery.as_ref().is_some_and(|b| b.percent.is_some());
    let wireless = || t.wireless_devices.as_ref().map_or(0, Vec::len);
    match (package, mode) {
        ("com.deskkit.weather", _) => !has_weather(wire("weather_live_state")),
        ("com.deskkit.stocks", _) => !has_quote(wire("stocks_live_state")),
        ("com.deskkit.ai-usage", _) => !has_usage(wire(AI_STATE_KEY)),
        ("com.deskkit.home", _) => !wire(crate::home_samples::STATE_KEY).contains("\"id\""),
        ("com.deskkit.launcher", _) => !values
            .iter()
            .any(|(key, value)| key.starts_with("item_") && !value.trim().is_empty()),
        ("com.deskkit.time", "calendar") => {
            on("show_events") && !wire("calendar_events_state").contains(";ev=")
        }
        // 待辦與便條紙的內容不帶進預覽（`preview_settings`），也讀不到卡片上的計時、紀錄與鬧鐘，
        // 使用者的照片只出現在桌面的卡片上，開關的狀態也只送到那裡：預覽永遠沒有真實內容
        (
            "com.deskkit.focus"
            | "com.deskkit.timer"
            | "com.deskkit.alarm"
            | "com.deskkit.album"
            | "com.deskkit.sticky"
            | "com.deskkit.controls",
            _,
        ) => true,
        ("com.deskkit.media", "now-playing") => {
            t.media.as_ref().is_none_or(|m| m.title.trim().is_empty())
        }
        ("com.deskkit.media", "volume-mixer") => {
            t.audio.is_none() && wire("audio_devices_state").is_empty()
        }
        // 指定的那一部不在時由小工具說明；完全沒有裝置時才用示意內容
        ("com.deskkit.power", _) => !match wire(POWER_SHOWN_KEY) {
            "" | "all" => {
                (on("include_host_battery") && battery()) || (on("show_wireless") && wireless() > 0)
            }
            "host" => battery(),
            _ => battery() || wireless() > 0,
        },
        ("com.deskkit.system-monitor", "gpu") => {
            p.gpu_detail.as_ref().is_none_or(|g| g.engines.is_empty())
        }
        ("com.deskkit.system-monitor", "memory") => t.memory.is_none(),
        ("com.deskkit.system-monitor", "processes") => {
            p.processes.as_ref().is_none_or(|s| s.top_cpu.is_empty())
        }
        ("com.deskkit.system-monitor", "overview") => match wire("display_mode") {
            "gpu" => t.gpu.is_none(),
            "ram" => t.memory.is_none(),
            _ => t.cpu.is_none(),
        },
        ("com.deskkit.system-monitor", _) => t.cpu.is_none(),
        ("com.deskkit.io-network", "disk-io") => {
            p.disk_io.as_ref().is_none_or(|d| d.devices.is_empty())
        }
        ("com.deskkit.io-network", "disk-space") => {
            t.disk.as_ref().is_none_or(|d| d.volumes.is_empty())
        }
        ("com.deskkit.io-network", "network") => t.network.as_ref().is_none_or(|n| !n.is_connected),
        _ => false,
    }
}

/// 天氣線路資料有可以顯示的氣溫（`城市|氣溫|…`）。
fn has_weather(wire: &str) -> bool {
    wire.split('|')
        .nth(1)
        .is_some_and(|temp| temp.trim().parse::<i32>().is_ok())
}

/// AI 用量中至少有一個已登入的服務帶有額度或餘額；更新失敗但還留著上一次的數值也算。
fn has_usage(wire: &str) -> bool {
    let quota_at = if wire.starts_with("v1|") { 2 } else { 3 };
    wire.split('|').skip(3).any(|entry| {
        let mut fields = entry.split(if quota_at == 2 { ',' } else { ';' });
        fields.clone().nth(1) != Some("signed_out")
            && fields
                .by_ref()
                .skip(quota_at)
                .any(|field| !field.is_empty())
    })
}

/// 送進預覽沙盒的一份示意內容。
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    /// 設定（使用者的外觀選項加上示意項目）
    pub config: BTreeMap<String, String>,
    /// 宿主平常會回寫的狀態
    wires: Vec<String>,
    /// 內容的時間
    pub at_ms: u64,
}

impl Sample {
    /// 以使用者目前的外觀設定組出示意內容；`settings` 只讀取，不會被改動。
    pub fn new(manifest: &WidgetManifest, settings: &BTreeMap<String, String>, at_ms: u64) -> Self {
        let package = manifest.widget.id.as_str();
        let mut config = settings.clone();
        for key in DROPPED_KEYS {
            if let Some(value) = config.get_mut(key) {
                value.clear();
            }
        }
        // 指定的無線裝置不會在示意內容裡
        if let Some(value) = config
            .get_mut(POWER_SHOWN_KEY)
            .filter(|v| !["all", "auto_lowest", "host"].contains(&v.as_str()))
        {
            *value = "auto_lowest".to_string();
        }
        let mut set = |key: &str, value: &str| {
            config.insert(key.to_string(), value.to_string());
        };
        let mut wires = Vec::new();
        match package {
            "com.deskkit.ai-usage" => {
                for id in ["codex", "claude", "gemini", "openrouter"] {
                    set(&format!("show_{id}"), "true");
                }
                wires.push(audit_samples::ai_all_signed_in(at_ms));
            }
            "com.deskkit.launcher" => {
                for (item, index) in LAUNCHER_ITEMS.into_iter().zip(1..) {
                    set(&item_key(index), item);
                }
            }
            "com.deskkit.power" => {
                set("include_host_battery", "true");
                set("show_wireless", "true");
            }
            "com.deskkit.stocks" => {
                set("symbols", audit_samples::DEMO_SYMBOLS);
                wires.push(audit_samples::demo_quotes_at(at_ms));
            }
            "com.deskkit.time" => {
                set("calendar_sign_in_state", "available");
                wires.push("calendar_account_state = v1;g=connected;m=connected".to_string());
                wires.extend(audit_samples::demo_state_wires(package, at_ms));
            }
            _ => wires.extend(audit_samples::demo_state_wires(package, at_ms)),
        }
        // 天氣沿用使用者選的城市名稱
        if let Some(city) = settings.get("city").filter(|c| !c.trim().is_empty()) {
            for wire in &mut wires {
                *wire = wire.replacen("= 台北|", &format!("= {}|", city.trim()), 1);
            }
        }
        if manifest.has_telemetry_permission("audio.volume") {
            wires.push(format!(
                "audio_devices_state = {}",
                audit_samples::DEMO_AUDIO_DEVICES
            ));
        }
        Self {
            config,
            wires,
            at_ms,
        }
    }

    /// 送進預覽沙盒。沙盒要求的宿主動作（同步、登入等）全部丟棄，不會執行。
    pub fn feed(&self, sandbox: &mut SandboxedComponentWidget, mode: &str) {
        let _ = sandbox.on_config_changed(&serialize_config_kv(&self.config));
        let push = |sandbox: &mut SandboxedComponentWidget| {
            for wire in &self.wires {
                let _ = sandbox.on_config_changed(wire);
            }
        };
        push(sandbox);
        for (batch, performance) in series(self.at_ms, mode == "memory") {
            let _ = sandbox.on_telemetry_with_performance(&batch, &performance);
        }
        let _ = sandbox.on_wakeup(self.at_ms);
        let _ = sandbox.take_next_wakeup_ms();
        if !sandbox.take_host_actions().is_empty() {
            // 喚醒時要求的更新以同一份內容回覆，畫面才不會停在「更新中」
            push(sandbox);
            let _ = sandbox.take_host_actions();
        }
    }
}

/// 平緩起伏的曲線（約 -1..=1）：三個週期不成比例的波相加，看不出重複。`seed` 讓各項數值各走各的。
fn curve(step: u16, seed: u16) -> f32 {
    let (x, phase) = (f32::from(step), f32::from(seed) * 1.7);
    let wave = |rate: f32, shift: f32| x.mul_add(rate, phase * shift).sin();
    0.5 * wave(0.13, 1.0) + 0.32 * wave(0.31, 2.3) + 0.18 * wave(0.79, 3.1)
}

/// `base` 依 `curve` 上下起伏，最低不低於四分之一。
fn swing(base: u64, amount: f32) -> u64 {
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let value = (base as f32 * (1.0 + amount).max(0.25)) as u64;
    value
}

/// 到 `at_ms` 為止的示意讀數。
fn series(at_ms: u64, long_memory: bool) -> Vec<(MaskedTelemetryBatch, PerformanceBatch)> {
    let base = demo_telemetry_batch(at_ms);
    let performance = demo_performance_batch();
    let ago = |ms: u64| at_ms.saturating_sub(ms);
    let memory_at = |step: u16| {
        base.memory.clone().map(|mut memory| {
            let used = swing(memory.used_bytes, 0.05 * curve(step, 9));
            let delta = memory.used_bytes.saturating_sub(used);
            memory.used_bytes = memory.used_bytes.max(used);
            lower_memory(&mut memory, delta);
            memory
        })
    };
    let mut out = Vec::new();
    if long_memory {
        let before = u64::from(SERIES_LEN) * 1_000;
        out.extend((0..MEMORY_LEN).map(|step| {
            let batch = MaskedTelemetryBatch {
                timestamp_ms: ago(before + u64::from(MEMORY_LEN - step) * MEMORY_INTERVAL_MS),
                memory: memory_at(step * 3),
                ..MaskedTelemetryBatch::default()
            };
            (batch, PerformanceBatch::default())
        }));
    }
    for step in 0..SERIES_LEN {
        let mut batch = base.clone();
        let mut perf = performance.clone();
        batch.timestamp_ms = ago(u64::from(SERIES_LEN - 1 - step) * 1_000);
        batch.memory = memory_at(MEMORY_LEN * 3 + step / 8);
        // 總使用率就是各核心的平均，畫面上的數字才不會互相矛盾
        if let (Some(cpu), Some(cores)) = (batch.cpu.as_mut(), perf.cpu_cores.as_mut()) {
            let (mut sum, mut count) = (0.0_f32, 0.0_f32);
            for (core, seed) in cores.cores.iter_mut().zip(0..) {
                let load = core.utility_pct * 0.55;
                core.utility_pct =
                    (load + 9.0 * curve(step, 1) + 5.0 * curve(step, 20 + seed)).clamp(1.0, 98.0);
                sum += core.utility_pct;
                count += 1.0;
            }
            if count > 0.0 {
                cpu.total_utility_pct = sum / count;
            }
        }
        if let Some(gpu) = perf.gpu_detail.as_mut() {
            for (engine, seed) in gpu.engines.iter_mut().zip(40..) {
                let load = engine.utilization_pct;
                engine.utilization_pct = (load * 0.35)
                    .mul_add(curve(step, seed), load)
                    .clamp(0.0, 100.0);
            }
            if let (Some(gpu_batch), Some(engine)) = (batch.gpu.as_mut(), gpu.engines.first()) {
                gpu_batch.utilization_pct = engine.utilization_pct;
            }
        }
        if let Some(net) = batch.network.as_mut() {
            net.rx_bytes_per_sec = swing(net.rx_bytes_per_sec, 0.7 * curve(step, 3));
            net.tx_bytes_per_sec = swing(net.tx_bytes_per_sec, 0.6 * curve(step, 5));
        }
        if let Some(io) = perf.disk_io.as_mut() {
            for (disk, seed) in io.devices.iter_mut().zip([11_u16, 14].into_iter().cycle()) {
                disk.read_bytes_per_sec = swing(disk.read_bytes_per_sec, 0.7 * curve(step, seed));
                disk.write_bytes_per_sec =
                    swing(disk.write_bytes_per_sec, 0.6 * curve(step, seed + 1));
            }
        }
        out.push((batch, perf));
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn manifest(id: &str) -> WidgetManifest {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../widgets/widget-{id}/manifest.toml"));
        WidgetManifest::from_toml_str(&std::fs::read_to_string(path).expect("manifest"))
            .expect("valid manifest")
    }

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    fn ask(id: &str, mode: &str, pairs: &[(&str, &str)], t: &MaskedTelemetryBatch) -> bool {
        let performance = PerformanceBatch::default();
        needs_sample(
            &format!("com.deskkit.{id}"),
            mode,
            &values(pairs),
            Readings {
                telemetry: t,
                performance: &performance,
            },
        )
    }

    #[test]
    fn host_data_decides_whether_a_sample_is_shown() {
        // 小工具、模式、看哪個鍵；各個值要不要換成示意內容
        type Case<'a> = ((&'a str, &'a str, &'a str), &'a [(&'a str, bool)]);
        let none = MaskedTelemetryBatch::default();
        let cases: [Case<'_>; 12] = [
            (
                ("weather", "", "weather_live_state"),
                &[
                    ("none", true),
                    ("", true),
                    ("高雄|29|31|70|9|1|32|26", false),
                ],
            ),
            (
                ("stocks", "", "stocks_live_state"),
                &[
                    ("none", true),
                    // 全部取得失敗，沒有任何報價
                    ("1|1|480;TSLA||||||", true),
                    ("1|1|480;TSLA|Tesla|USD|300|290|1|", false),
                ],
            ),
            (
                ("ai-usage", "", "ai_live_state"),
                &[
                    ("v2|ok||codex;signed_out;|claude;signed_out;", true),
                    ("v2|ok||codex;unknown;", true),
                    ("v2|ok|9|codex;error;", true),
                    ("v2|ok|9|codex;ok;Plus;,18000,42,99", false),
                    // 這次連不上，但還有上一次的數值
                    ("v2|ok|9|codex;error;;,18000,42,99", false),
                    ("v1|ok|9|codex,ok,42,29,,", false),
                    ("v1|ok|9|codex,signed_out,,,,", true),
                ],
            ),
            (
                ("time", "calendar", "calendar_events_state"),
                &[
                    ("v1;tz=480;st=none", true),
                    ("v1;tz=480;st=ok;ev=20261224|0900|1000|g|會議|", false),
                ],
            ),
            (("time", "calendar", "show_events"), &[("false", false)]),
            (("time", "clock", ""), &[("", false)]),
            (("focus", "", ""), &[("", true)]),
            (("alarm", "", ""), &[("", true)]),
            (("timer", "pomodoro", ""), &[("", true)]),
            (("album", "", "folder"), &[("", true), ("D:\\照片", true)]),
            (
                ("home", "", "home_state"),
                &[
                    ("", true),
                    (r#"{"v":1,"status":"no_devices","devices":[]}"#, true),
                    (r#"{"v":1,"status":"ok","devices":[{"id":"d1"}]}"#, false),
                ],
            ),
            (
                ("launcher", "", "item_1"),
                &[(" ", true), ("GitHub | https://github.com", false)],
            ),
        ];
        for ((id, mode, key), answers) in cases {
            for &(value, sample) in answers {
                let got = ask(id, mode, &[(key, value)], &none);
                assert_eq!(got, sample, "{id} {value}");
            }
        }
        // 第三方小工具沒有示意內容
        let performance = PerformanceBatch::default();
        let readings = Readings {
            telemetry: &none,
            performance: &performance,
        };
        assert!(!needs_sample(
            "com.example.weather",
            "",
            &values(&[]),
            readings
        ));
    }

    #[test]
    fn devices_and_readings_decide_for_the_system_widgets() {
        let full = demo_telemetry_batch(1);
        let none = MaskedTelemetryBatch::default();
        for (id, mode) in [
            ("media", "now-playing"),
            ("media", "volume-mixer"),
            ("power", "multi-device"),
            ("io-network", "network"),
            ("io-network", "disk-space"),
            ("system-monitor", "overview"),
            ("system-monitor", "cpu"),
            ("system-monitor", "memory"),
        ] {
            assert!(ask(id, mode, &[], &none), "{id} {mode}");
            assert!(!ask(id, mode, &[], &full), "{id} {mode}");
        }
        // 桌機：電池讀得到但沒有電量，也沒有無線裝置
        let mut desktop_pc = full.clone();
        desktop_pc.wireless_devices = Some(Vec::new());
        if let Some(battery) = desktop_pc.battery.as_mut() {
            battery.percent = None;
        }
        assert!(ask("power", "multi-device", &[], &desktop_pc));
        let lowest = [(POWER_SHOWN_KEY, "auto_lowest")];
        assert!(ask("power", "multi-device", &lowest, &desktop_pc));
        // 只有無線裝置、但選了本機
        let mut mouse_only = full.clone();
        mouse_only.battery = None;
        assert!(!ask("power", "multi-device", &lowest, &mouse_only));
        assert!(ask(
            "power",
            "multi-device",
            &[(POWER_SHOWN_KEY, "host")],
            &mouse_only
        ));
        assert!(ask(
            "power",
            "multi-device",
            &[("show_wireless", "false")],
            &mouse_only
        ));
        // 顯示卡沒有負載資料（虛擬機）：系統總覽有的基本讀數不算
        assert!(ask("system-monitor", "gpu", &[], &full));
        let performance = demo_performance_batch();
        let readings = Readings {
            telemetry: &full,
            performance: &performance,
        };
        let gpu = values(&[]);
        assert!(!needs_sample(
            "com.deskkit.system-monitor",
            "gpu",
            &gpu,
            readings
        ));
        // 離線
        let mut offline = full;
        if let Some(net) = offline.network.as_mut() {
            net.is_connected = false;
        }
        assert!(ask("io-network", "network", &[], &offline));
    }

    #[test]
    fn samples_keep_the_look_but_never_accounts_or_private_addresses() {
        let user = values(&[
            ("mode", "calendar"),
            ("calendar_display_style", "month_grid"),
            (
                "ics_url",
                "https://calendar.example.com/private-abc/basic.ics",
            ),
            ("google_client_id", "me"),
            ("google_client_secret", "secret"),
        ]);
        let untouched = user.clone();
        let sample = Sample::new(&manifest("time"), &user, 1_796_869_800_000);
        assert_eq!(user, untouched);
        assert_eq!(sample.config["calendar_display_style"], "month_grid");
        for key in ["ics_url", "google_client_id", "google_client_secret"] {
            assert!(sample.config[key].is_empty(), "{key}");
        }
        let weather = Sample::new(&manifest("weather"), &values(&[("city", "高雄")]), 1);
        assert!(weather.wires.iter().any(|w| w.contains("= 高雄|26|")));
        // 每一份示意內容本身都算有資料：不會又換成示意
        for id in ["weather", "stocks", "ai-usage", "launcher"] {
            let sample = Sample::new(&manifest(id), &values(&[]), 1);
            let mut shown = sample.config.clone();
            shown.extend(sample.wires.iter().filter_map(|wire| {
                wire.split_once('=')
                    .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            }));
            let batch = MaskedTelemetryBatch::default();
            let performance = PerformanceBatch::default();
            let readings = Readings {
                telemetry: &batch,
                performance: &performance,
            };
            assert!(!needs_sample(
                &format!("com.deskkit.{id}"),
                "",
                &shown,
                readings
            ));
        }
    }

    #[test]
    fn sample_trends_move_like_real_ones() {
        let series = series(10_000_000, true);
        assert_eq!(series.len(), usize::from(SERIES_LEN + MEMORY_LEN));
        assert!(
            series
                .windows(2)
                .all(|w| w[0].0.timestamp_ms < w[1].0.timestamp_ms)
        );
        assert_eq!(series.last().map(|(b, _)| b.timestamp_ms), Some(10_000_000));
        let cpu: Vec<f32> = series
            .iter()
            .filter_map(|(b, _)| b.cpu.as_ref().map(|c| c.total_utility_pct))
            .collect();
        let (low, high) = cpu
            .iter()
            .fold((f32::MAX, 0.0_f32), |(l, h), v| (l.min(*v), h.max(*v)));
        assert!(
            low > 3.0 && high < 80.0 && high - low > 8.0,
            "{low}..{high}"
        );
        // 沒有突兀的跳動，也不是直線
        assert!(cpu.windows(2).all(|w| (w[0] - w[1]).abs() < 6.0));
        for (batch, _) in &series {
            if let Some(memory) = &batch.memory {
                assert_eq!(
                    memory.used_bytes + memory.available_bytes,
                    memory.total_bytes
                );
            }
        }
    }
}
