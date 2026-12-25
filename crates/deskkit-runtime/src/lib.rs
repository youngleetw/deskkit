//! 小工具執行期與安全沙盒（WASM Component Model `wit/widget.wit` v0.3.0 + AOT `.cwasm` + Fuel/Epoch 雙保護 + 半開恢復熔斷器）。

#![deny(unsafe_code)]

pub mod call_budget;
mod call_clock;
pub mod component_host;
pub mod isolation;
pub mod link_policy;
pub mod notify_sink;
pub mod widget_log;

#[cfg(test)]
#[cfg(feature = "jit")]
mod real_package_tests;
#[cfg(test)]
#[cfg(feature = "jit")]
mod sandbox_limit_tests;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use deskkit_common::UiNode;
use thiserror::Error;

pub use call_budget::{RenderOutputStats, render_output_stats};
pub use call_clock::ThreadCpuClock;
#[cfg(feature = "jit")]
pub use component_host::ComponentPrecompiler;
pub use component_host::{
    ComponentFrameContext, HostActionRequest, PreviewLoader, QueuedHostAction,
    SandboxedComponentWidget, WasmComponentHost, add_host_clock_step_ms, set_host_next_utc_change,
    set_host_utc_offset_minutes,
};
use isolation::{
    DEFAULT_MAX_HTTP_BYTES_PER_WINDOW, DEFAULT_MAX_HTTP_REQUESTS_PER_WINDOW,
    DEFAULT_MAX_ISOLATED_DIR_BYTES,
};
pub use isolation::{default_widget_data_root, sanitize_widget_dir_name};
pub use link_policy::{ExternalLink, authorize_external_link};
pub use notify_sink::{NotifyOrigin, NotifySink};
pub use widget_log::{WIDGET_LOG_PREFIX, WIDGET_LOG_TARGET};

/// 宿主 epoch 執行緒遞增一次的間隔（牆鐘期限的刻度）。
pub(crate) const EPOCH_TICK: Duration = Duration::from_millis(100);

/// 單一小工具沙盒資源限額（符合開發技術守則 v2.0 紅線）。
///
/// 牆鐘期限以 epoch tick（[`EPOCH_TICK`] = 100 ms）計：wasmtime 在 tick 遞增「到達」期限時中止呼叫，
/// 而呼叫開始的時間落在兩次 tick 之間的任何位置，因此 N ticks 的實際中止時間落在
/// `(N-1)×100 ms` 到 `N×100 ms` 之間。所有回呼都在 UI 執行緒同步執行；系統鎖定或睡眠時 epoch
/// 執行緒也會暫停。
#[derive(Debug, Clone, Copy)]
pub struct SandboxLimits {
    /// 單一小工具最大線性記憶體 (Bytes)，預設 8 MiB
    pub max_memory_bytes: usize,
    /// 單次生命週期呼叫最大 WASM Fuel 步數
    pub max_fuel_per_call: u64,
    /// 低頻回呼（`on-init`、`on-config-changed`、`on-action`）的牆鐘期限（tick）。
    /// 預設 10 ticks：約 0.9–1.0 秒後中止
    pub max_epoch_ticks: u64,
    /// 高頻回呼（`on-render`、`on-telemetry`、`on-wakeup`、`on-suspend`、`on-resume`）的牆鐘期限（tick）。
    /// 預設 2 ticks：約 0.1–0.2 秒後中止。知道執行緒的處理器時間時，期限到了但用掉的還不到
    /// [`Self::frequent_slow_fault_us`]（低頻為 [`Self::occasional_slow_fault_us`]）會再延長，最久約 1 秒
    pub frequent_epoch_ticks: u64,
    /// 單次呼叫軟性警告閾值 (微秒)：超過只寫警告日誌
    pub render_warn_us: u64,
    /// 高頻回呼成功但用掉的處理器時間（讀不到時為經過的時間）超過此值 (微秒) 記為一次「慢呼叫」故障（計入熔斷視窗），預設 50 ms
    pub frequent_slow_fault_us: u64,
    /// 低頻回呼成功但耗時超過此值 (微秒) 記為一次「慢呼叫」故障，預設 500 ms
    pub occasional_slow_fault_us: u64,
    /// 單次從小工具搬進宿主的資料上限（位元組；wasmtime hostcall fuel）：`on-render` 回傳值，
    /// 以及 `kv-set`、`log-*`、`open-uri` 等匯入呼叫的參數。超過即中止該次呼叫並記為故障。預設 1 MiB
    pub max_hostcall_bytes: usize,
    /// 連續異常達到此次數即熔斷停用該小工具
    pub max_consecutive_faults: u8,
    /// 熔斷冷卻時間 (ms)，到期後進入半開（Half-Open）重試狀態
    pub circuit_cooldown_ms: u64,
    /// 單一小工具隔離 KV 儲存配額 (Bytes)，預設 64 KiB
    pub max_kv_bytes: usize,
    /// 單一小工具隔離資料目錄容量上限 (Bytes)，預設 4 MiB
    pub max_isolated_dir_bytes: u64,
    /// 單一小工具每分鐘最大 HTTP 請求次數，預設 30 次
    pub max_http_requests_per_min: usize,
    /// 單一小工具每分鐘最大 HTTP 流量上限 (Bytes)，預設 2 MiB
    pub max_http_bytes_per_min: u64,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            max_memory_bytes: 8 * 1024 * 1024,
            max_fuel_per_call: 2_000_000,
            max_epoch_ticks: 10,
            frequent_epoch_ticks: 2,
            render_warn_us: 4_000,
            frequent_slow_fault_us: 50_000,
            occasional_slow_fault_us: 500_000,
            max_hostcall_bytes: 1024 * 1024,
            max_consecutive_faults: 3,
            circuit_cooldown_ms: 30_000,
            max_kv_bytes: 64 * 1024,
            max_isolated_dir_bytes: DEFAULT_MAX_ISOLATED_DIR_BYTES,
            max_http_requests_per_min: DEFAULT_MAX_HTTP_REQUESTS_PER_WINDOW,
            max_http_bytes_per_min: DEFAULT_MAX_HTTP_BYTES_PER_WINDOW,
        }
    }
}

/// 執行期錯誤型別。
#[derive(Debug, Error)]
pub enum RuntimeError {
    /// 權限不足（小工具未於 `manifest.toml` 宣告該能力）
    #[error("permission denied for capability: {0}")]
    PermissionDenied(String),
    /// 觸發 WASM Fuel / Epoch 或記憶體限額熔斷
    #[error("widget sandbox resource limit exceeded: {0}")]
    ResourceLimitExceeded(String),
    /// 小工具已進入熔斷保護狀態
    #[error("widget circuit breaker tripped: {0}")]
    CircuitOpen(String),
    /// 電腦太忙，小工具還沒用完自己的處理器時間就等太久而中止；不算小工具的故障
    #[error("widget call given up: {0}")]
    Stalled(String),
    /// WASM 編譯、實例化或呼叫失敗
    #[error("wasm execution failed: {0}")]
    WasmEngine(String),
    /// 預編譯 `.cwasm` 不在信任紀錄中（可能是偽造或從別台電腦複製來的原生碼），拒絕反序列化
    #[error("untrusted precompiled widget: {0}")]
    UntrustedArtifact(String),
}

/// 熔斷器三態狀態機（Closed / Open / Half-Open）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitState {
    /// 正常運行
    Closed,
    /// 已熔斷隔離（冷卻期內拒絕呼叫）
    Open,
    /// 冷卻期滿，允許單次探針重試
    HalfOpen,
}

/// 熔斷器計算故障次數的時間視窗：視窗內累計達上限即開路（成功的呼叫不會把計數歸零）。
pub const CIRCUIT_FAULT_WINDOW: Duration = Duration::from_secs(60);
/// 反覆開路時冷卻時間的上限（每次重新開路冷卻時間加倍）。
pub const CIRCUIT_MAX_COOLDOWN: Duration = Duration::from_secs(10 * 60);
/// 陷阱後重建實例的退避上限。
pub const REBUILD_MAX_BACKOFF: Duration = Duration::from_secs(30);
/// 這麼久沒有任何故障後，冷卻加倍的次數歸零。
const CIRCUIT_STABLE_RESET: Duration = Duration::from_secs(10 * 60);
/// 長時間視窗：抓「每次間隔略長於 [`CIRCUIT_FAULT_WINDOW`]、短視窗永遠數不滿」的慢性故障。
pub const CIRCUIT_LONG_WINDOW: Duration = Duration::from_secs(60 * 60);
/// 長時間視窗內累計這麼多次故障即開路（不論間隔多久）。
pub const CIRCUIT_LONG_WINDOW_MAX_FAULTS: usize = 10;
/// 因長時間視窗開路時的冷卻下限（比一般冷卻長，避免慢性故障的小工具整天反覆重建）。
pub const CIRCUIT_LONG_COOLDOWN: Duration = Duration::from_secs(30 * 60);
/// 長時間視窗內的故障達這個次數，管理中心就把小工具標示為「不穩定」。
pub const CIRCUIT_UNSTABLE_FAULTS: usize = 3;

/// 單一小工具故障熔斷器（支援冷卻後半開重試與使用者手動重新啟用）。
///
/// - **時間視窗計數**：[`CIRCUIT_FAULT_WINDOW`] 內的故障達 `max_faults` 次即開路；其他回呼成功
///   不會把計數歸零（避免「只在某個回呼陷阱」的小工具無限循環重建）。
/// - **長時間視窗**：[`CIRCUIT_LONG_WINDOW`] 內累計 [`CIRCUIT_LONG_WINDOW_MAX_FAULTS`] 次故障也開路，
///   冷卻至少 [`CIRCUIT_LONG_COOLDOWN`]；每 45 秒故障一次這類短視窗數不到的情形由它攔下。
///   長視窗的紀錄只在使用者手動重新啟用（[`Self::reset`]）或超過一小時後才消失，半開探測成功不清除。
/// - **冷卻加倍**：開路後冷卻期滿轉為半開；半開只放行**一次**探測呼叫，探測失敗立即重新開路，
///   冷卻時間加倍（上限 [`CIRCUIT_MAX_COOLDOWN`]），探測成功才關閉並清除故障紀錄。
/// - **重建退避**：見 [`WidgetCircuitBreaker::rebuild_backoff_at`]。
///
/// 所有依時間判斷的方法都有 `_at(now)` 版本，讓呼叫端（與測試）注入時間。
#[derive(Debug, Clone)]
pub struct WidgetCircuitBreaker {
    widget_id: String,
    max_faults: u8,
    window: Duration,
    base_cooldown: Duration,
    /// 視窗內的故障時間
    fault_times: VecDeque<Instant>,
    /// 長時間視窗內的故障時間
    long_fault_times: VecDeque<Instant>,
    /// 開路時間（`None` = 關閉）
    opened_at: Option<Instant>,
    /// 這一次開路的冷卻時間
    current_cooldown: Duration,
    /// 自上次穩定以來的開路次數（決定冷卻加倍）
    open_count: u32,
    /// 半開的探測呼叫已放行、尚未回報結果
    probe_pending: bool,
    last_fault_at: Option<Instant>,
    last_error: Option<String>,
}

impl WidgetCircuitBreaker {
    /// 建立自訂冷卻時間之熔斷器。
    #[must_use]
    pub(crate) fn with_cooldown(
        widget_id: impl Into<String>,
        max_faults: u8,
        cooldown: Duration,
    ) -> Self {
        Self {
            widget_id: widget_id.into(),
            max_faults: max_faults.max(1),
            window: CIRCUIT_FAULT_WINDOW,
            base_cooldown: cooldown,
            fault_times: VecDeque::new(),
            long_fault_times: VecDeque::new(),
            opened_at: None,
            current_cooldown: cooldown,
            open_count: 0,
            probe_pending: false,
            last_fault_at: None,
            last_error: None,
        }
    }

    /// 指定時間點的熔斷狀態（冷卻期滿為 [`CircuitState::HalfOpen`]）。
    #[must_use]
    pub fn state_at(&self, now: Instant) -> CircuitState {
        match self.opened_at {
            None => CircuitState::Closed,
            Some(at) if now.saturating_duration_since(at) >= self.current_cooldown => {
                CircuitState::HalfOpen
            }
            Some(_) => CircuitState::Open,
        }
    }

    /// 查詢目前熔斷狀態（若冷卻期已過自動轉為 [`CircuitState::HalfOpen`]）。
    #[must_use]
    pub fn state(&self) -> CircuitState {
        self.state_at(Instant::now())
    }

    /// 判斷本次是否允許執行（`Closed`，或冷卻期滿且尚未放行探測的 `HalfOpen`）。
    #[must_use]
    #[allow(dead_code)]
    pub(crate) fn allow_execution(&self) -> bool {
        match self.state() {
            CircuitState::Closed => true,
            CircuitState::HalfOpen => !self.probe_pending,
            CircuitState::Open => false,
        }
    }

    /// 開始一次呼叫：允許時回傳當下狀態；半開時這次呼叫就是唯一的探測，在回報結果
    /// （[`Self::record_success_at`] / [`Self::record_fault_at`]）前其他呼叫一律拒絕。
    pub(crate) fn begin_call_at(&mut self, now: Instant) -> Option<CircuitState> {
        match self.state_at(now) {
            CircuitState::Closed => Some(CircuitState::Closed),
            CircuitState::HalfOpen if !self.probe_pending => {
                self.probe_pending = true;
                Some(CircuitState::HalfOpen)
            }
            CircuitState::HalfOpen | CircuitState::Open => None,
        }
    }

    fn prune(&mut self, now: Instant) {
        while let Some(&at) = self.fault_times.front() {
            if now.saturating_duration_since(at) >= self.window {
                self.fault_times.pop_front();
            } else {
                break;
            }
        }
        while let Some(&at) = self.long_fault_times.front() {
            if now.saturating_duration_since(at) >= CIRCUIT_LONG_WINDOW {
                self.long_fault_times.pop_front();
            } else {
                break;
            }
        }
    }

    /// 過去一小時（[`CIRCUIT_LONG_WINDOW`]）內的故障次數（每次故障都會讓實例重建）。
    #[must_use]
    pub fn faults_in_long_window_at(&self, now: Instant) -> usize {
        self.long_fault_times
            .iter()
            .filter(|at| now.saturating_duration_since(**at) < CIRCUIT_LONG_WINDOW)
            .count()
    }

    /// 最近一小時故障（重建）達 [`CIRCUIT_UNSTABLE_FAULTS`] 次：管理中心標示「不穩定」。
    #[must_use]
    pub fn is_unstable_at(&self, now: Instant) -> bool {
        self.faults_in_long_window_at(now) >= CIRCUIT_UNSTABLE_FAULTS
    }

    /// 目前視窗內的故障次數。
    #[must_use]
    pub fn faults_in_window_at(&self, now: Instant) -> usize {
        self.fault_times
            .iter()
            .filter(|at| now.saturating_duration_since(**at) < self.window)
            .count()
    }

    /// 記錄一次成功執行。只有半開探測成功才關閉熔斷器並清除故障紀錄；
    /// 一般成功不改變視窗內的故障計數。
    pub(crate) fn record_success_at(&mut self, now: Instant) {
        self.probe_pending = false;
        if self.opened_at.is_some() {
            self.opened_at = None;
            self.fault_times.clear();
            self.last_error = None;
        }
        if self
            .last_fault_at
            .is_none_or(|at| now.saturating_duration_since(at) >= CIRCUIT_STABLE_RESET)
        {
            self.open_count = 0;
        }
    }

    /// 探測沒有結果（電腦太忙，不是小工具的錯）：維持原狀態，下一次呼叫再探測。
    pub(crate) const fn release_probe(&mut self) {
        self.probe_pending = false;
    }

    /// [`Self::record_success_at`] 的現在時間版本。
    #[allow(dead_code)]
    pub(crate) fn record_success(&mut self) {
        self.record_success_at(Instant::now());
    }

    fn open_at(&mut self, now: Instant) {
        self.open_count = self.open_count.saturating_add(1);
        let factor = 1u32 << self.open_count.saturating_sub(1).min(16);
        let doubled = self
            .base_cooldown
            .saturating_mul(factor)
            .min(CIRCUIT_MAX_COOLDOWN.max(self.base_cooldown));
        // 長時間視窗數滿：冷卻至少 CIRCUIT_LONG_COOLDOWN
        self.current_cooldown = if self.long_fault_times.len() >= CIRCUIT_LONG_WINDOW_MAX_FAULTS {
            doubled.max(CIRCUIT_LONG_COOLDOWN)
        } else {
            doubled
        };
        self.opened_at = Some(now);
    }

    /// 記錄一次異常：半開探測失敗立即重新開路（冷卻加倍）；關閉時短視窗累計達 `max_faults`，
    /// 或長時間視窗累計達 [`CIRCUIT_LONG_WINDOW_MAX_FAULTS`] 即開路。
    pub(crate) fn record_fault_at(&mut self, reason: impl Into<String>, now: Instant) {
        self.probe_pending = false;
        self.last_error = Some(reason.into());
        self.last_fault_at = Some(now);
        self.prune(now);
        self.long_fault_times.push_back(now);
        if self.opened_at.is_some() {
            self.open_at(now);
            return;
        }
        self.fault_times.push_back(now);
        if self.fault_times.len() >= usize::from(self.max_faults)
            || self.long_fault_times.len() >= CIRCUIT_LONG_WINDOW_MAX_FAULTS
        {
            self.open_at(now);
        }
    }

    /// [`Self::record_fault_at`] 的現在時間版本。
    #[allow(dead_code)]
    pub(crate) fn record_fault(&mut self, reason: impl Into<String>) {
        self.record_fault_at(reason, Instant::now());
    }

    /// 陷阱後要等多久才重建實例：視窗內第一次故障立即重建；之後每多一次加倍
    /// （2 秒、4 秒…，上限 [`REBUILD_MAX_BACKOFF`]）。半開探測不受此限（冷卻期已等過）。
    #[must_use]
    pub(crate) fn rebuild_backoff_at(&self, now: Instant) -> Duration {
        let faults = self.faults_in_window_at(now);
        if faults <= 1 {
            return Duration::ZERO;
        }
        let exp = u32::try_from(faults - 1).unwrap_or(u32::MAX).min(16);
        Duration::from_secs(1u64 << exp).min(REBUILD_MAX_BACKOFF)
    }

    /// 使用者手動重新啟用（強制清除熔斷狀態、故障紀錄與冷卻加倍）。
    pub fn reset(&mut self) {
        self.fault_times.clear();
        self.long_fault_times.clear();
        self.opened_at = None;
        self.open_count = 0;
        self.probe_pending = false;
        self.current_cooldown = self.base_cooldown;
        self.last_error = None;
    }

    /// 是否處於開啟隔離狀態（尚未達冷卻重試期）。
    #[must_use]
    pub fn is_open(&self) -> bool {
        matches!(self.state(), CircuitState::Open)
    }

    /// 開路中時距離可以探測還有多久。
    #[must_use]
    #[allow(dead_code)]
    pub(crate) fn cooldown_remaining_at(&self, now: Instant) -> Option<Duration> {
        let at = self.opened_at?;
        Some(
            self.current_cooldown
                .saturating_sub(now.saturating_duration_since(at)),
        )
    }

    /// 最近一次故障的技術原因（英文，供日誌與診斷）。
    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// 產出隔離錯誤卡片 UI，替代崩潰小工具顯示於桌面（技術原因只寫入日誌，不顯示給使用者）。
    #[must_use]
    pub fn fallback_error_card(&self) -> UiNode {
        tracing::debug!(
            widget_id = %self.widget_id,
            reason = self.last_error.as_deref().unwrap_or("unknown"),
            "顯示熔斷隔離卡片"
        );
        UiNode::VStack {
            gap: 6.0,
            padding: 14.0,
            children: vec![
                UiNode::text("這個小工具多次發生錯誤，已暫停執行", 13.0, false),
                UiNode::caption("稍後會自動再試一次，你也可以現在重新啟用。", 11.0, false),
                UiNode::Button {
                    // 宿主保留 ID：`deskkit-app` 主迴圈攔截此 ID，斷路器開啟時直接重設熔斷器；
                    // 小工具 manifest 自定義的 action 不應使用。
                    action_id: "retry_widget".to_string(),
                    label: "重新啟用".to_string(),
                    icon: None,
                },
            ],
        }
    }
}

/// 執行效能遙測回報。
#[derive(Debug, Clone, Copy)]
pub struct ExecutionMetrics {
    /// 本次執行耗時 (微秒)
    pub elapsed_us: u64,
    /// 本次消耗之 WASM Fuel 步數
    pub fuel_consumed: u64,
}

#[cfg(test)]
mod breaker_tests {
    use super::*;

    #[test]
    fn faults_count_within_a_time_window_and_success_does_not_reset() {
        let t0 = Instant::now();
        let mut breaker =
            WidgetCircuitBreaker::with_cooldown("com.example.a", 3, Duration::from_secs(30));
        // 故障與成功交錯（只在某個回呼陷阱）：成功不歸零，60 秒內第三次故障即開路
        breaker.record_fault_at("trap", t0);
        breaker.record_success_at(t0 + Duration::from_secs(1));
        breaker.record_fault_at("trap", t0 + Duration::from_secs(2));
        breaker.record_success_at(t0 + Duration::from_secs(3));
        assert_eq!(
            breaker.state_at(t0 + Duration::from_secs(3)),
            CircuitState::Closed
        );
        breaker.record_fault_at("trap", t0 + Duration::from_secs(4));
        assert_eq!(
            breaker.state_at(t0 + Duration::from_secs(4)),
            CircuitState::Open
        );

        // 間隔超過短視窗的故障不在短視窗累計（長視窗未滿 10 次前不開路）
        let mut sparse =
            WidgetCircuitBreaker::with_cooldown("com.example.b", 3, Duration::from_secs(30));
        for i in 0..9u64 {
            sparse.record_fault_at("rare", t0 + Duration::from_secs(i * 61));
        }
        assert_eq!(
            sparse.state_at(t0 + Duration::from_secs(9 * 61)),
            CircuitState::Closed
        );
    }

    #[test]
    fn a_widget_failing_every_45_seconds_opens_on_the_tenth_fault_with_a_long_cooldown() {
        let t0 = Instant::now();
        let mut breaker =
            WidgetCircuitBreaker::with_cooldown("com.example.slow", 3, Duration::from_secs(30));
        let at = |n: u64| t0 + Duration::from_secs(n * 45);
        // 每 45 秒故障一次：60 秒短視窗內最多只有 2 次，舊規則永遠不會開路
        for n in 0..9u64 {
            breaker.record_fault_at("trap", at(n));
            breaker.record_success_at(at(n) + Duration::from_secs(1));
            assert_eq!(
                breaker.state_at(at(n)),
                CircuitState::Closed,
                "fault {}",
                n + 1
            );
            assert!(breaker.faults_in_window_at(at(n)) <= 2);
        }
        assert_eq!(breaker.faults_in_long_window_at(at(8)), 9);
        assert!(breaker.is_unstable_at(at(8)));
        // 第 10 次（N = CIRCUIT_LONG_WINDOW_MAX_FAULTS）開路
        breaker.record_fault_at("trap", at(9));
        assert_eq!(breaker.state_at(at(9)), CircuitState::Open);
        assert_eq!(
            breaker.cooldown_remaining_at(at(9)),
            Some(CIRCUIT_LONG_COOLDOWN)
        );
        assert_eq!(
            breaker.state_at(at(9) + CIRCUIT_LONG_COOLDOWN.saturating_sub(Duration::from_secs(1))),
            CircuitState::Open
        );
        // 不穩定標示：前兩次故障還不算，第三次起算；一小時沒有故障後消失
        let mut fresh =
            WidgetCircuitBreaker::with_cooldown("com.example.ok", 3, Duration::from_secs(30));
        fresh.record_fault_at("x", t0);
        fresh.record_fault_at("x", t0 + Duration::from_secs(100));
        assert!(!fresh.is_unstable_at(t0 + Duration::from_secs(100)));
        fresh.record_fault_at("x", t0 + Duration::from_secs(200));
        assert!(fresh.is_unstable_at(t0 + Duration::from_secs(200)));
        assert!(!fresh.is_unstable_at(t0 + Duration::from_secs(200) + CIRCUIT_LONG_WINDOW));
        // 使用者手動重新啟用清除長視窗
        breaker.reset();
        assert_eq!(breaker.faults_in_long_window_at(at(9)), 0);
    }

    #[test]
    fn half_open_lets_exactly_one_probe_through_and_failure_doubles_cooldown() {
        let t0 = Instant::now();
        let mut breaker =
            WidgetCircuitBreaker::with_cooldown("com.example.c", 1, Duration::from_secs(30));
        breaker.record_fault_at("trap", t0);
        assert_eq!(breaker.begin_call_at(t0 + Duration::from_secs(29)), None);
        let t1 = t0 + Duration::from_secs(30);
        assert_eq!(breaker.begin_call_at(t1), Some(CircuitState::HalfOpen));
        // 探測尚未回報：第二個呼叫被拒
        assert_eq!(breaker.begin_call_at(t1), None);
        breaker.record_fault_at("probe failed", t1);
        // 冷卻加倍為 60 秒
        assert_eq!(
            breaker.state_at(t1 + Duration::from_secs(59)),
            CircuitState::Open
        );
        let t2 = t1 + Duration::from_secs(60);
        assert_eq!(breaker.begin_call_at(t2), Some(CircuitState::HalfOpen));
        breaker.record_success_at(t2);
        assert_eq!(breaker.state_at(t2), CircuitState::Closed);
        assert_eq!(breaker.faults_in_window_at(t2), 0);
        assert_eq!(breaker.begin_call_at(t2), Some(CircuitState::Closed));
    }

    #[test]
    fn rebuild_backoff_grows_with_faults_in_window() {
        let t0 = Instant::now();
        let mut breaker =
            WidgetCircuitBreaker::with_cooldown("com.example.d", 10, Duration::from_secs(30));
        assert_eq!(breaker.rebuild_backoff_at(t0), Duration::ZERO);
        breaker.record_fault_at("x", t0);
        assert_eq!(breaker.rebuild_backoff_at(t0), Duration::ZERO);
        breaker.record_fault_at("x", t0);
        assert_eq!(breaker.rebuild_backoff_at(t0), Duration::from_secs(2));
        breaker.record_fault_at("x", t0);
        assert_eq!(breaker.rebuild_backoff_at(t0), Duration::from_secs(4));
        for _ in 0..6 {
            breaker.record_fault_at("x", t0);
        }
        assert_eq!(breaker.rebuild_backoff_at(t0), REBUILD_MAX_BACKOFF);
        // 視窗過後退避歸零
        assert_eq!(
            breaker.rebuild_backoff_at(t0 + CIRCUIT_FAULT_WINDOW),
            Duration::ZERO
        );
        breaker.reset();
        assert_eq!(breaker.faults_in_window_at(t0), 0);
    }
}

#[cfg(test)]
#[cfg(feature = "jit")]
mod tests {
    use std::path::Path;

    use deskkit_common::{
        CpuSnapshot, MaskedTelemetryBatch, MemorySnapshot, NetworkSnapshot, ThemeMode,
        WidgetManifest, WidgetSize,
    };

    use super::*;

    fn sample_manifest() -> WidgetManifest {
        let raw = r#"
[widget]
id = "com.deskkit.test-wasm"
name = "Test WASM"
version = "0.1.0"
min_host_version = "0.1.0"
sizes = ["small_2x2", "medium_4x2"]
default_size = "medium_4x2"

[permissions]
telemetry = ["cpu.utility", "memory.summary"]
network_http = []
filesystem = "none"

[refresh]
mode = "telemetry_push"
preferred_interval_ms = 1000
"#;
        WidgetManifest::from_toml_str(raw).expect("valid sample manifest")
    }

    #[test]
    fn circuit_breaker_opens_after_repeated_faults_and_half_opens_after_cooldown() {
        let mut breaker =
            WidgetCircuitBreaker::with_cooldown("com.example.flaky", 2, Duration::from_millis(25));
        assert_eq!(breaker.state(), CircuitState::Closed);
        breaker.record_fault("WASM CPU fuel budget exhausted");
        assert!(breaker.allow_execution());
        breaker.record_fault("WASM CPU fuel budget exhausted");
        // 剛熔斷時處於 Open 狀態並拒絕執行
        assert_eq!(breaker.state(), CircuitState::Open);
        assert!(!breaker.allow_execution());
        assert!(matches!(
            breaker.fallback_error_card(),
            UiNode::VStack { .. }
        ));
        // 冷卻期滿轉為 HalfOpen，允許單次探針重試；成功後回到 Closed
        std::thread::sleep(Duration::from_millis(35));
        assert_eq!(breaker.state(), CircuitState::HalfOpen);
        assert!(breaker.allow_execution());
        breaker.record_success();
        assert_eq!(breaker.state(), CircuitState::Closed);
        // 使用者手動重新啟用
        breaker.record_fault("x");
        breaker.record_fault("x");
        breaker.reset();
        assert!(!breaker.is_open());
    }
    #[test]
    fn real_cwasm_from_elsewhere_needs_trust_before_deserialize() {
        // 另一個引擎（模擬別台電腦）編譯出的真實 .cwasm
        let elsewhere = WasmComponentHost::new(SandboxLimits::default()).expect("host");
        let cwasm = elsewhere
            .precompile_component(b"(component)")
            .expect("precompile empty component");
        let host = WasmComponentHost::new(SandboxLimits::default()).expect("host");
        let msha = deskkit_common::trust::sha256_hex(b"manifest");
        assert!(matches!(
            host.instantiate_precompiled(sample_manifest(), &msha, &cwasm),
            Err(RuntimeError::UntrustedArtifact(_))
        ));
        // 只信任 .cwasm 但 Manifest 雜湊不同：仍拒絕
        host.trust_artifact(
            &sample_manifest().widget.id,
            &deskkit_common::trust::sha256_hex(&cwasm),
            &deskkit_common::trust::sha256_hex(b"other manifest"),
        );
        assert!(matches!(
            host.instantiate_precompiled(sample_manifest(), &msha, &cwasm),
            Err(RuntimeError::UntrustedArtifact(_))
        ));
        // 列入信任後才會進入反序列化與實例化（空元件缺少 widget 匯出，因此在實例化階段失敗）
        host.trust_artifact(
            &sample_manifest().widget.id,
            &deskkit_common::trust::sha256_hex(&cwasm),
            &msha,
        );
        let err = host
            .instantiate_precompiled(sample_manifest(), &msha, &cwasm)
            .err()
            .expect("empty component cannot satisfy the widget world");
        assert!(!matches!(err, RuntimeError::UntrustedArtifact(_)));
    }

    #[test]
    fn end_to_end_aot_cwasm_component_lifecycle_if_built() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"),
            std::path::PathBuf::from,
        );
        let wasm_path = target.join("wasm32-wasip2/release-wasm/widget_system_monitor.wasm");
        if !wasm_path.is_file() {
            return;
        }
        let wasm_bytes = std::fs::read(&wasm_path).expect("read compiled wasm component");
        let host = WasmComponentHost::new(SandboxLimits::default()).expect("component host");

        // 1. AOT 預編譯為 .cwasm，再用零 JIT Deserialize 載入
        let cwasm = host
            .precompile_component(&wasm_bytes)
            .expect("AOT precompile");
        // 未加入信任集合前拒絕載入
        let msha = deskkit_common::trust::sha256_hex(b"manifest");
        assert!(matches!(
            host.instantiate_precompiled(sample_manifest(), &msha, &cwasm),
            Err(RuntimeError::UntrustedArtifact(_))
        ));
        host.trust_artifact(
            &sample_manifest().widget.id,
            &deskkit_common::trust::sha256_hex(&cwasm),
            &msha,
        );
        let mut widget = host
            .instantiate_precompiled(sample_manifest(), &msha, &cwasm)
            .expect("AOT instantiate");

        // 2. 完整跑通 on_init -> on_telemetry(權限遮罩) -> on_render(扁平 WIT UI 樹)
        widget.on_init("").expect("init ok");

        let full_batch = MaskedTelemetryBatch {
            timestamp_ms: 5_000,
            cpu: Some(CpuSnapshot {
                total_utility_pct: 48.5,
                frequency_mhz: 4100,
                logical_cores: 16,
            }),
            memory: Some(MemorySnapshot {
                used_bytes: 12 * 1024 * 1024 * 1024,
                total_bytes: 32 * 1024 * 1024 * 1024,
                available_bytes: 20 * 1024 * 1024 * 1024,
                used_pct: 37.5,
            }),
            network: Some(NetworkSnapshot {
                interface_name: "SecretNet".to_string(),
                is_connected: true,
                rx_bytes_per_sec: 999_999,
                tx_bytes_per_sec: 888_888,
                ..NetworkSnapshot::default()
            }),
            battery: None,
            disk: None,
            audio: None,
            system: None,
            wireless_devices: None,
            gpu: None,
            media: None,
            media_timeline: None,
        };

        let (dirty, tel_metrics) = widget.on_telemetry(&full_batch).expect("telemetry ok");
        assert!(dirty);
        assert!(tel_metrics.fuel_consumed > 0);

        let (nodes, render_metrics) = widget
            .on_render(ComponentFrameContext {
                size: WidgetSize::Medium4x2,
                width_dip: 336.0,
                height_dip: 160.0,
                dpi_scale: 1.0,
                theme: ThemeMode::Dark,
                accent_rgba: 0x007A_FFFF,
                timestamp_ms: 5_000,
            })
            .expect("render ok");

        assert!(nodes.len() >= 3);
        assert!(render_metrics.fuel_consumed > 0);
    }
}
