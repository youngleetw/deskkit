//! 效能基線報告（`--perf-report <file.json>`，`FP-10`）。
//!
//! 以真正的常駐主迴圈（`run_live_desktop_host`）執行：先暖機 [`WARMUP`]，再量測 `--seconds`
//! （預設 60 秒）。量測期間只累計計數器，行程取樣（CPU、週期、記憶體、物件數）只在開始與結束各做一次，
//! 不增加任何計時喚醒。結果寫成 `schema: 1` 的 JSON，由 `scripts/perf-baseline.ps1` 取中位數並比對基線。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use deskkit_desktop::{PerfProcessSample, icon_query_stats, ui_wait_counts};
use serde::{Deserialize, Serialize};

use crate::wake_plan::WakeReason;

/// 量測前的暖機時間（首幀、第一次遙測、天氣同步等啟動工作不列入）。
pub const WARMUP: Duration = Duration::from_secs(5);
/// 未指定 `--seconds` 時的量測長度。
pub const DEFAULT_SECONDS: u64 = 60;
/// 報告格式版本。
pub const SCHEMA: u32 = 1;

/// 量測情境。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PerfScenario {
    /// 小工具顯示中、桌面無互動
    #[default]
    Idle,
    /// 全部隱藏（與鎖定畫面同一條暫停路徑）
    Hidden,
    /// 管理中心開啟中
    Manager,
    /// 版面剛寫入（延後寫入在暫停後才落盤）就全部隱藏：暫停中到期的寫入不能讓主迴圈空轉
    HiddenAfterWrite,
}

impl PerfScenario {
    /// 解析命令列值（無法辨識時回傳 `None`）。
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "idle" => Some(Self::Idle),
            "hidden" => Some(Self::Hidden),
            "manager" => Some(Self::Manager),
            "hidden-write" => Some(Self::HiddenAfterWrite),
            _ => None,
        }
    }

    /// 報告中的名稱。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Hidden => "hidden",
            Self::Manager => "manager",
            Self::HiddenAfterWrite => "hidden-write",
        }
    }
}

/// `--perf-report` 的設定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerfOptions {
    /// 報告輸出路徑
    pub path: PathBuf,
    /// 情境
    pub scenario: PerfScenario,
    /// 量測秒數（不含暖機）
    pub seconds: u64,
}

/// 情境在開始時要對主迴圈做的事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScenarioAction {
    /// 全部隱藏
    HideAll,
    /// 開啟管理中心
    OpenManager,
    /// 改一個不影響畫面的版面欄位並排入延後寫入，同一輪全部隱藏
    WriteThenHide,
}

/// 依原因累計的主迴圈喚醒次數（全域，主迴圈每次逾時醒來時記一筆）。
static WAKE_REASONS: [AtomicU64; WakeReason::ALL.len()] =
    [const { AtomicU64::new(0) }; WakeReason::ALL.len()];
/// 管理中心開啟期間的桌面背景影格次數（管理中心自己的等待迴圈每醒來一次就推進一格）。
static MANAGER_TICKS: AtomicU64 = AtomicU64::new(0);

/// 記錄一次因到期時間而醒來（主迴圈等待逾時後呼叫）。
pub fn note_wake(reason: WakeReason) {
    if let Some(counter) = WAKE_REASONS.get(reason.index()) {
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

/// 記錄一次管理中心背景影格。
pub fn note_manager_tick() {
    MANAGER_TICKS.fetch_add(1, Ordering::Relaxed);
}

/// 量測開始時的計數器快照。
#[derive(Debug, Clone)]
struct Baseline {
    at: Instant,
    process: PerfProcessSample,
    ui_timeouts: u64,
    ui_messages: u64,
    ui_vsync: u64,
    reasons: Vec<u64>,
    manager_ticks: u64,
    file_writes: u64,
    icon_queries: u64,
    icon_query_us: u64,
    icon_events: u64,
    icon_checks_skipped: u64,
    icon_raw_win_events: u64,
    foreground_events: u64,
}

impl Baseline {
    fn capture(now: Instant) -> Self {
        let (ui_timeouts, ui_messages) = ui_wait_counts();
        let (icon_queries, icon_query_us) = icon_query_stats();
        Self {
            at: now,
            process: PerfProcessSample::capture(),
            ui_timeouts,
            ui_messages,
            ui_vsync: deskkit_desktop::ui_vsync_count(),
            reasons: WAKE_REASONS
                .iter()
                .map(|c| c.load(Ordering::Relaxed))
                .collect(),
            manager_ticks: MANAGER_TICKS.load(Ordering::Relaxed),
            file_writes: deskkit_common::atomic_file::synced_write_count(),
            icon_queries,
            icon_query_us,
            icon_events: deskkit_desktop::desktop_icon_events::icon_event_counts()
                .iter()
                .sum(),
            icon_checks_skipped: deskkit_desktop::desktop_icon_events::skipped_icon_checks(),
            icon_raw_win_events: deskkit_desktop::desktop_icon_events::raw_win_event_count(),
            foreground_events: deskkit_desktop::foreground_event_count(),
        }
    }
}

/// 一次量測的記錄器（主迴圈持有）。
#[derive(Debug)]
pub struct PerfRecorder {
    opts: PerfOptions,
    warmup_end: Instant,
    end: Instant,
    action_taken: bool,
    baseline: Option<Baseline>,
    wasm_us: Vec<u64>,
    draw_us: Vec<u64>,
}

impl PerfRecorder {
    /// 從 `started` 起算暖機與量測時間。
    #[must_use]
    pub fn new(opts: PerfOptions, started: Instant) -> Self {
        let warmup_end = started + WARMUP;
        let end = warmup_end + Duration::from_secs(opts.seconds.max(1));
        Self {
            opts,
            warmup_end,
            end,
            action_taken: false,
            baseline: None,
            wasm_us: Vec::new(),
            draw_us: Vec::new(),
        }
    }

    /// 報告輸出路徑。
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.opts.path
    }

    /// 整個執行（暖機 + 量測）的結束時間。
    #[must_use]
    pub const fn end(&self) -> Instant {
        self.end
    }

    /// 量測是否已經結束（管理中心情境據此關閉管理中心）。
    #[must_use]
    pub fn finished(&self, now: Instant) -> bool {
        now >= self.end
    }

    /// 還在暖機時回傳暖機結束時間（主迴圈的喚醒計畫要準時醒來開始量測）。
    #[must_use]
    pub fn pending_start(&self) -> Option<Instant> {
        self.baseline.is_none().then_some(self.warmup_end)
    }

    /// 主迴圈每一輪呼叫：暖機結束時取開始快照。第一次呼叫時回傳情境要做的事（只回傳一次）。
    pub fn on_loop(&mut self, now: Instant) -> Option<ScenarioAction> {
        if self.baseline.is_none() && now >= self.warmup_end {
            self.baseline = Some(Baseline::capture(now));
        }
        if self.action_taken {
            return None;
        }
        self.action_taken = true;
        match self.opts.scenario {
            PerfScenario::Idle => None,
            PerfScenario::Hidden => Some(ScenarioAction::HideAll),
            PerfScenario::Manager => Some(ScenarioAction::OpenManager),
            PerfScenario::HiddenAfterWrite => Some(ScenarioAction::WriteThenHide),
        }
    }

    /// 記錄一輪繪製的 WASM `on-render` 與 Direct2D 繪製耗時（微秒；量測期間才保留）。
    pub fn record_frames(&mut self, wasm_us: &[u64], draw_us: &[u64]) {
        if self.baseline.is_some() {
            self.wasm_us.extend_from_slice(wasm_us);
            self.draw_us.extend_from_slice(draw_us);
        }
    }

    /// 結束量測並產生報告；還沒開始量測（例如提早結束）時以目前為開始，數值接近零。
    #[must_use]
    pub fn finish(mut self, env: &ReportEnv) -> PerfReport {
        let now = Instant::now();
        let base = self
            .baseline
            .take()
            .unwrap_or_else(|| Baseline::capture(now));
        let end = Baseline::capture(now);
        let elapsed = now.saturating_duration_since(base.at);
        build_report(
            &self.opts,
            env,
            &base,
            &end,
            elapsed,
            &mut self.wasm_us,
            &mut self.draw_us,
        )
    }
}

/// 報告中與量測無關的環境資訊。
#[derive(Debug, Clone, Default)]
pub struct ReportEnv {
    /// Windows 組建號碼
    pub os_build: u32,
    /// 螢幕數
    pub monitors: usize,
    /// 桌面上的小工具數
    pub widgets: usize,
    /// 冷啟動至首幀（ms）
    pub cold_start_ms: f64,
}

#[allow(clippy::cast_precision_loss)]
fn per_minute(count: u64, elapsed: Duration) -> f64 {
    let minutes = elapsed.as_secs_f64() / 60.0;
    if minutes <= f64::EPSILON {
        return 0.0;
    }
    round2(count as f64 / minutes)
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn percentile(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    sorted[((sorted.len() - 1) * pct) / 100]
}

#[allow(clippy::cast_precision_loss)]
fn build_report(
    opts: &PerfOptions,
    env: &ReportEnv,
    base: &Baseline,
    end: &Baseline,
    elapsed: Duration,
    wasm_us: &mut [u64],
    draw_us: &mut [u64],
) -> PerfReport {
    let ui_timeouts = end.ui_timeouts.saturating_sub(base.ui_timeouts);
    let ui_messages = end.ui_messages.saturating_sub(base.ui_messages);
    let mut by_reason = BTreeMap::new();
    for reason in WakeReason::ALL {
        let i = reason.index();
        let count = end
            .reasons
            .get(i)
            .copied()
            .unwrap_or(0)
            .saturating_sub(base.reasons.get(i).copied().unwrap_or(0));
        if count > 0 {
            by_reason.insert(reason.as_str().to_string(), per_minute(count, elapsed));
        }
    }
    let manager_ticks = end.manager_ticks.saturating_sub(base.manager_ticks);
    if manager_ticks > 0 {
        by_reason.insert(
            "manager_tick".to_string(),
            per_minute(manager_ticks, elapsed),
        );
    }
    let kernel_us = end.process.kernel_us.saturating_sub(base.process.kernel_us);
    let user_us = end.process.user_us.saturating_sub(base.process.user_us);
    let cpu_ms = (kernel_us + user_us) as f64 / 1000.0;
    wasm_us.sort_unstable();
    draw_us.sort_unstable();
    PerfReport {
        schema: SCHEMA,
        version: env!("CARGO_PKG_VERSION").to_string(),
        git: std::env::var("DESKKIT_PERF_GIT").unwrap_or_else(|_| "unknown".to_string()),
        profile: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
        .to_string(),
        os_build: env.os_build,
        cpu: std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_default(),
        monitors: env.monitors,
        widgets: env.widgets,
        scenario: opts.scenario.as_str().to_string(),
        seconds: round2(elapsed.as_secs_f64()),
        wakeups_per_min: WakeupStats {
            ui_total: per_minute(ui_timeouts + ui_messages, elapsed),
            ui_timeout: per_minute(ui_timeouts, elapsed),
            ui_vsync: per_minute(end.ui_vsync.saturating_sub(base.ui_vsync), elapsed),
            by_reason,
        },
        cpu_ms: round2(cpu_ms),
        cpu_ms_per_min: round2(cpu_ms * 60.0 / elapsed.as_secs_f64().max(0.001)),
        cpu_kernel_ms: round2(kernel_us as f64 / 1000.0),
        cycles: end.process.cycles.saturating_sub(base.process.cycles),
        private_bytes: MemoryStats {
            start: base.process.private_bytes,
            end: end.process.private_bytes,
            peak: end.process.peak_private_bytes,
        },
        working_set_bytes: MemoryStats {
            start: base.process.working_set_bytes,
            end: end.process.working_set_bytes,
            peak: 0,
        },
        frame_us: FrameStats {
            samples: wasm_us.len().max(draw_us.len()),
            wasm_p50: percentile(wasm_us, 50),
            wasm_p95: percentile(wasm_us, 95),
            wasm_max: wasm_us.last().copied().unwrap_or(0),
            draw_p50: percentile(draw_us, 50),
            draw_p95: percentile(draw_us, 95),
            draw_max: draw_us.last().copied().unwrap_or(0),
        },
        cold_start_ms: round2(env.cold_start_ms),
        objects: ObjectStats {
            handles: end.process.handle_count,
            gdi: end.process.gdi_objects,
            user: end.process.user_objects,
            threads: end.process.thread_count,
        },
        io: IoStats {
            file_writes: end.file_writes.saturating_sub(base.file_writes),
            icon_queries: end.icon_queries.saturating_sub(base.icon_queries),
            icon_query_ms: round2(
                end.icon_query_us.saturating_sub(base.icon_query_us) as f64 / 1000.0,
            ),
            icon_events: end.icon_events.saturating_sub(base.icon_events),
            icon_checks_skipped: end
                .icon_checks_skipped
                .saturating_sub(base.icon_checks_skipped),
            icon_raw_win_events: end
                .icon_raw_win_events
                .saturating_sub(base.icon_raw_win_events),
            foreground_events: end.foreground_events.saturating_sub(base.foreground_events),
            persist_writes: crate::persist::write_count(),
        },
    }
}

/// 每分鐘喚醒次數。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WakeupStats {
    /// 主迴圈等待返回總數（逾時 + 訊息）
    pub ui_total: f64,
    /// 其中因逾時（到期時間）返回者
    pub ui_timeout: f64,
    /// 動畫期間的垂直同步等待（每個畫格一次，不算在 `ui_total` 內）
    #[serde(default)]
    pub ui_vsync: f64,
    /// 依原因分類（只列出非零者；`manager_tick` 為管理中心開啟期間的背景影格）
    #[serde(default)]
    pub by_reason: BTreeMap<String, f64>,
}

/// 記憶體（位元組）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryStats {
    /// 量測開始
    pub start: u64,
    /// 量測結束
    pub end: u64,
    /// 行程存活期間的峰值（0 = 未取得）
    #[serde(default)]
    pub peak: u64,
}

/// 單幀耗時（微秒）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameStats {
    /// 樣本數
    #[serde(default)]
    pub samples: usize,
    /// WASM `on-render` p50
    pub wasm_p50: u64,
    /// WASM `on-render` p95
    pub wasm_p95: u64,
    /// WASM `on-render` 最大值
    #[serde(default)]
    pub wasm_max: u64,
    /// Direct2D 繪製 p50
    pub draw_p50: u64,
    /// Direct2D 繪製 p95
    pub draw_p95: u64,
    /// Direct2D 繪製最大值
    #[serde(default)]
    pub draw_max: u64,
}

/// 系統物件數（量測結束時）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectStats {
    /// Kernel Handle
    pub handles: u32,
    /// GDI 物件
    pub gdi: u32,
    /// USER 物件
    pub user: u32,
    /// 執行緒
    pub threads: u32,
}

/// 磁碟與跨行程呼叫。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IoStats {
    /// 落盤（`sync_all`）的檔案寫入次數
    pub file_writes: u64,
    /// 桌面圖示查詢（跨行程 Shell COM）次數
    pub icon_queries: u64,
    /// 桌面圖示查詢累計耗時（ms）
    #[serde(default)]
    pub icon_query_ms: f64,
    /// 桌面圖示事件（`SHChangeNotify` + WinEvent，合併前）次數
    #[serde(default)]
    pub icon_events: u64,
    /// 事件合併後比對圖示數量沒變、略過的查詢次數
    #[serde(default)]
    pub icon_checks_skipped: u64,
    /// 送到本行程的 `WinEvent` 回呼次數（含不是桌面清單檢視、被篩掉的；掛勾本身的喚醒成本）
    #[serde(default)]
    pub icon_raw_win_events: u64,
    /// 前景變更事件次數
    #[serde(default)]
    pub foreground_events: u64,
    /// 延後寫入佇列實際落盤的次數（整個執行期間）
    #[serde(default)]
    pub persist_writes: u64,
}

/// `--perf-report` 輸出的 JSON（`schema: 1`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PerfReport {
    /// 格式版本
    pub schema: u32,
    /// DeskKit 版本
    pub version: String,
    /// Git 提交（由腳本以 `DESKKIT_PERF_GIT` 提供）
    pub git: String,
    /// `debug` 或 `release`
    pub profile: String,
    /// Windows 組建號碼
    pub os_build: u32,
    /// 處理器（`PROCESSOR_IDENTIFIER`）
    pub cpu: String,
    /// 螢幕數
    pub monitors: usize,
    /// 小工具數
    pub widgets: usize,
    /// 情境
    pub scenario: String,
    /// 實際量測秒數
    pub seconds: f64,
    /// 每分鐘喚醒次數
    pub wakeups_per_min: WakeupStats,
    /// 量測期間的 CPU 時間（核心 + 使用者，ms）
    pub cpu_ms: f64,
    /// 換算每分鐘的 CPU 時間（ms）
    #[serde(default)]
    pub cpu_ms_per_min: f64,
    /// 其中核心模式（ms）
    #[serde(default)]
    pub cpu_kernel_ms: f64,
    /// 量測期間的 CPU 週期
    pub cycles: u64,
    /// Private Bytes
    pub private_bytes: MemoryStats,
    /// Working Set
    #[serde(default)]
    pub working_set_bytes: MemoryStats,
    /// 單幀耗時
    pub frame_us: FrameStats,
    /// 冷啟動至首幀（ms）
    pub cold_start_ms: f64,
    /// 系統物件數
    #[serde(default)]
    pub objects: ObjectStats,
    /// 磁碟與跨行程呼叫
    pub io: IoStats,
}

/// `hidden-write` 會改寫版面檔：只允許在暫存資料夾裡的資料（`scripts/perf-baseline.ps1` 把
/// `%LOCALAPPDATA%` 指到 `%TEMP%` 下的沙盒），不改到使用者真正的版面。比對不分大小寫。
#[must_use]
pub fn write_scenario_allowed(layout_path: &Path, temp_dir: &Path) -> bool {
    let lower = |p: &Path| p.to_string_lossy().to_lowercase().replace('/', "\\");
    let temp = lower(temp_dir);
    let temp = temp.trim_end_matches('\\');
    let layout = lower(layout_path);
    !temp.is_empty()
        && layout
            .strip_prefix(temp)
            .is_some_and(|rest| rest.starts_with('\\'))
}

/// 寫出報告（JSON，經暫存檔原子取代）。
///
/// # Errors
/// 序列化或寫檔失敗時回傳 I/O 錯誤。
pub fn write_report(path: &Path, report: &PerfReport) -> io::Result<()> {
    let json = serde_json::to_string_pretty(report)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    deskkit_common::atomic_file::write_atomic(path, json.as_bytes(), false).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenario_names_round_trip() {
        for s in [
            PerfScenario::Idle,
            PerfScenario::Hidden,
            PerfScenario::Manager,
            PerfScenario::HiddenAfterWrite,
        ] {
            assert_eq!(PerfScenario::parse(s.as_str()), Some(s));
        }
        assert_eq!(PerfScenario::parse("busy"), None);
    }

    #[test]
    fn hidden_write_only_runs_on_data_under_the_temp_dir() {
        let temp = Path::new(r"C:\Users\me\AppData\Local\Temp\");
        assert!(write_scenario_allowed(
            Path::new(r"c:\users\ME\AppData\Local\Temp\deskkit-perf-1\DeskKit\layout.json"),
            temp
        ));
        assert!(!write_scenario_allowed(
            Path::new(r"C:\Users\me\AppData\Local\DeskKit\layout.json"),
            temp
        ));
        assert!(!write_scenario_allowed(
            Path::new(r"C:\Users\me\AppData\Local\TempX\layout.json"),
            temp
        ));
        assert!(!write_scenario_allowed(
            Path::new(r"C:\layout.json"),
            Path::new("")
        ));
    }

    #[test]
    fn recorder_runs_the_scenario_action_once_and_starts_after_warmup() {
        let started = Instant::now();
        let mut rec = PerfRecorder::new(
            PerfOptions {
                path: PathBuf::from("x.json"),
                scenario: PerfScenario::Hidden,
                seconds: 60,
            },
            started,
        );
        assert_eq!(rec.end(), started + WARMUP + Duration::from_secs(60));
        assert_eq!(rec.on_loop(started), Some(ScenarioAction::HideAll));
        assert_eq!(rec.on_loop(started), None);
        assert_eq!(rec.pending_start(), Some(started + WARMUP));
        rec.record_frames(&[5], &[7]);
        assert!(rec.wasm_us.is_empty(), "暖機中的影格不列入");
        let _ = rec.on_loop(started + WARMUP);
        assert_eq!(rec.pending_start(), None);
        rec.record_frames(&[5, 9], &[7]);
        assert_eq!(rec.wasm_us.len(), 2);
        assert!(!rec.finished(started + WARMUP));
        assert!(rec.finished(rec.end()));
    }

    #[test]
    fn report_round_trips_through_json() {
        let started = Instant::now();
        let mut rec = PerfRecorder::new(
            PerfOptions {
                path: PathBuf::from("x.json"),
                scenario: PerfScenario::Idle,
                seconds: 1,
            },
            started,
        );
        let _ = rec.on_loop(started + WARMUP);
        rec.record_frames(&[100, 300, 200], &[50]);
        note_wake(WakeReason::WidgetWakeup);
        let report = rec.finish(&ReportEnv {
            os_build: 26300,
            monitors: 1,
            widgets: 3,
            cold_start_ms: 123.456,
        });
        assert_eq!(report.schema, SCHEMA);
        assert_eq!(report.scenario, "idle");
        assert_eq!(report.frame_us.wasm_p50, 200);
        assert_eq!(report.frame_us.wasm_max, 300);
        assert!((report.cold_start_ms - 123.46).abs() < f64::EPSILON);
        assert!(report.private_bytes.end > 0);

        let json = serde_json::to_string(&report).expect("serialize");
        let back: PerfReport = serde_json::from_str(&json).expect("parse");
        assert_eq!(back, report);
        // 舊報告沒有新增的選填欄位也能讀
        let minimal = r#"{"schema":1,"version":"0.4.0","git":"x","profile":"release","os_build":1,
            "cpu":"","monitors":1,"widgets":3,"scenario":"idle","seconds":60.0,
            "wakeups_per_min":{"ui_total":1.0,"ui_timeout":1.0},"cpu_ms":1.0,"cycles":1,
            "private_bytes":{"start":1,"end":1},"frame_us":{"wasm_p50":1,"wasm_p95":1,
            "draw_p50":1,"draw_p95":1},"cold_start_ms":1.0,"io":{"file_writes":0,"icon_queries":0}}"#;
        let old: PerfReport = serde_json::from_str(minimal).expect("minimal");
        assert_eq!(old.io.icon_query_ms, 0.0);
    }

    #[test]
    fn per_minute_scales_by_elapsed_time() {
        assert!((per_minute(30, Duration::from_secs(30)) - 60.0).abs() < 1e-9);
        assert!((per_minute(5, Duration::ZERO)).abs() < f64::EPSILON);
        assert_eq!(percentile(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 95), 9);
    }
}
