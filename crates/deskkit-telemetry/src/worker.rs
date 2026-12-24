//! 獨立遙測背景工作執行緒 + Windows 單一合併計時器（`CreateWaitableTimerExW` + `SetWaitableTimerEx`）。
//!
//! 嚴禁在 UI 執行緒執行 PDH / IPHelper 等可能阻塞的系統查詢；
//! 本工作執行緒透過合併計時器對齊系統喚醒點，並搭配 `CreateEventW` + `WaitForMultipleObjects`
//! 支援：
//! - 毫秒級優雅停止（`Drop` 立即喚醒並 `join()`，零執行緒與控制代碼洩漏）
//! - 系統喚醒 / 電源變更即時強制刷新（[`TelemetryWorker::trigger_refresh`]）
//! - 省電模式自適應降頻（[`TelemetryWorker::set_power_saver_mode`]：1s → 3s）
//! - 透過 `PostThreadMessageW(WM_APP_TELEMETRY)` 零忙等喚醒建立者（UI）執行緒（不依賴任何視窗存活）
//! - 常駐單一執行緒（`FP-14`）：增刪小工具以 [`TelemetryWorker::set_channels`] 就地調整頻道，
//!   睡眠喚醒以 [`TelemetryWorker::rebuild_provider`] 就地重建採集器，不再整條執行緒重建
//! - 暫停時零喚醒（`FP-11`）：休眠期間取消合併計時器，只等待停止／喚醒事件

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use deskkit_common::{MaskedTelemetryBatch, PerformanceBatch};
use windows::Win32::Foundation::{CloseHandle, HANDLE, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::Threading::{
    CancelWaitableTimer, CreateEventW, CreateWaitableTimerExW, GetCurrentThreadId, INFINITE,
    SetEvent, SetWaitableTimerEx, TIMER_ALL_ACCESS, WaitForMultipleObjects,
};
use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_APP};
use windows::core::PCWSTR;

use crate::collectors::WindowsTelemetryProvider;
use crate::hub::{TelemetryChannel, TelemetryHub};
use crate::{WirelessCollector, WirelessPolicy};

/// UI 執行緒接收最新遙測批次之自訂視窗訊息 ID（`WM_APP + 0x101`）。
pub const WM_APP_TELEMETRY: u32 = WM_APP + 0x101;

/// 遙測工作執行緒組態。
#[derive(Debug, Clone)]
pub struct TelemetryWorkerConfig {
    /// 合併計時器基準週期 (ms)，預設 1000ms
    pub period_ms: i32,
    /// Windows 核心計時器合併容忍視窗 (ms)，預設 50ms（大幅減少 CPU 喚醒次數）
    pub tolerable_delay_ms: i32,
    /// 初始訂閱的頻道清單
    pub channels: Vec<TelemetryChannel>,
    /// 每次採集後以執行緒訊息 `WM_APP_TELEMETRY` 喚醒建立者（呼叫 `spawn` 的 UI）執行緒
    pub notify_ui_thread: bool,
    /// 無線電量：是否嘗試讀取未實測的裝置（預設關閉）
    pub wireless: WirelessPolicy,
}

impl Default for TelemetryWorkerConfig {
    fn default() -> Self {
        Self {
            period_ms: 1000,
            tolerable_delay_ms: 50,
            channels: vec![
                TelemetryChannel::CpuUtility,
                TelemetryChannel::MemorySummary,
                TelemetryChannel::NetworkThroughput,
                TelemetryChannel::BatteryStatus,
                TelemetryChannel::WirelessDevices,
                TelemetryChannel::DiskSpace,
                TelemetryChannel::AudioVolume,
                TelemetryChannel::SystemUptime,
                TelemetryChannel::GpuEngine,
                TelemetryChannel::MediaNowPlaying,
            ],
            notify_ui_thread: false,
            wireless: WirelessPolicy::default(),
        }
    }
}

/// RAII 封裝之 Win32 核心事件控制代碼（可跨執行緒安全共享並於最後一個擁有者釋放時關閉）。
pub(crate) struct SharedEventGuard(HANDLE);

// SAFETY: Win32 Event `HANDLE` 為核心物件，跨執行緒呼叫 `SetEvent` / `WaitForMultipleObjects` / `CloseHandle` 皆為執行緒安全。
unsafe impl Send for SharedEventGuard {}
// SAFETY: Win32 Event `HANDLE` 僅以不可變共享參考呼叫 `SetEvent` 與 `WaitForMultipleObjects`，由 Windows 核心保證同步安全。
unsafe impl Sync for SharedEventGuard {}

impl SharedEventGuard {
    pub(crate) fn create(manual_reset: bool) -> Option<Self> {
        // SAFETY: 建立匿名 Win32 Event 物件，失敗回傳 None，成功由 Drop 關閉。
        let handle = unsafe { CreateEventW(None, manual_reset, false, PCWSTR::null()).ok()? };
        if handle.is_invalid() {
            None
        } else {
            Some(Self(handle))
        }
    }

    pub(crate) fn signal(&self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` 為有效核心事件控制代碼。
            unsafe {
                let _ = SetEvent(self.0);
            }
        }
    }

    pub(crate) const fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for SharedEventGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 釋放由 `CreateEventW` 建立之核心控制代碼。
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = HANDLE::default();
        }
    }
}

/// RAII 封裝之 Windows `WaitableTimer` 控制代碼。
struct WaitableTimerGuard(HANDLE);

impl WaitableTimerGuard {
    fn create() -> Option<Self> {
        // SAFETY: 建立匿名非手動重設同步計時器，失敗回傳 None，成功由 Drop 釋放。
        let handle =
            unsafe { CreateWaitableTimerExW(None, PCWSTR::null(), 0, TIMER_ALL_ACCESS.0).ok()? };
        if handle.is_invalid() {
            None
        } else {
            Some(Self(handle))
        }
    }

    fn arm_coalesced(&self, period_ms: i32, tolerable_delay_ms: i32) -> bool {
        // 負值代表相對時間，單位為 100ns（1ms = 10_000 * 100ns）。首拍對齊下一個整秒之後
        // [`SECOND_PHASE_MS`]，之後每一拍都落在整秒附近，與小工具預約的整秒喚醒合併成一次（`FP-11`）
        let due_ms = ms_until_second_phase(current_unix_ms());
        let due_time: i64 = -(i64::from(due_ms) * 10_000);
        // SAFETY: `self.0` 為有效計時器控制代碼，`due_time` 指標在呼叫期間有效。
        unsafe {
            SetWaitableTimerEx(
                self.0,
                &raw const due_time,
                period_ms.max(250),
                None,
                None,
                None,
                u32::try_from(tolerable_delay_ms.max(0)).unwrap_or(0),
            )
            .is_ok()
        }
    }

    /// 取消計時器（暫停期間不再週期性喚醒工作執行緒；之後以 [`Self::arm_coalesced`] 重新啟動）。
    fn cancel(&self) {
        // SAFETY: `self.0` 為有效計時器控制代碼；取消未啟動的計時器同樣安全。
        unsafe {
            let _ = CancelWaitableTimer(self.0);
        }
    }

    const fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for WaitableTimerGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 釋放由 `CreateWaitableTimerExW` 建立之核心控制代碼。
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = HANDLE::default();
        }
    }
}

/// 獨立背景遙測工作執行緒控制器；`Drop` 時立即透過 Event 喚醒並回收執行緒（零殘留 Handle）。
pub struct TelemetryWorker {
    latest: Arc<Mutex<MaskedTelemetryBatch>>,
    latest_performance: Arc<Mutex<PerformanceBatch>>,
    suspended: Arc<AtomicBool>,
    power_saver: Arc<AtomicBool>,
    force_refresh: Arc<AtomicBool>,
    rebuild_provider: Arc<AtomicBool>,
    pending_channels: Arc<Mutex<Option<Vec<TelemetryChannel>>>>,
    notify_enabled: Arc<AtomicBool>,
    wireless: WirelessCollector,
    stop: Arc<AtomicBool>,
    stop_event: Option<Arc<SharedEventGuard>>,
    wake_event: Option<Arc<SharedEventGuard>>,
    handle: Option<JoinHandle<()>>,
}

impl TelemetryWorker {
    /// 啟動背景遙測工作執行緒與單一合併計時器。
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn spawn(config: TelemetryWorkerConfig) -> Self {
        let latest = Arc::new(Mutex::new(MaskedTelemetryBatch::default()));
        let latest_performance = Arc::new(Mutex::new(PerformanceBatch::default()));
        let suspended = Arc::new(AtomicBool::new(false));
        let power_saver = Arc::new(AtomicBool::new(false));
        let force_refresh = Arc::new(AtomicBool::new(false));
        let rebuild_provider = Arc::new(AtomicBool::new(false));
        let pending_channels: Arc<Mutex<Option<Vec<TelemetryChannel>>>> =
            Arc::new(Mutex::new(None));
        let notify_enabled = Arc::new(AtomicBool::new(config.notify_ui_thread));
        // SAFETY: 無參數查詢目前（建立者）執行緒 ID。
        let ui_thread_id = unsafe { GetCurrentThreadId() };
        let wireless = WirelessCollector::new(config.wireless);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_event = SharedEventGuard::create(true).map(Arc::new);
        let wake_event = SharedEventGuard::create(false).map(Arc::new);

        let latest_bg = Arc::clone(&latest);
        let latest_performance_bg = Arc::clone(&latest_performance);
        let suspended_bg = Arc::clone(&suspended);
        let power_saver_bg = Arc::clone(&power_saver);
        let force_refresh_bg = Arc::clone(&force_refresh);
        let rebuild_provider_bg = Arc::clone(&rebuild_provider);
        let pending_channels_bg = Arc::clone(&pending_channels);
        let notify_enabled_bg = Arc::clone(&notify_enabled);
        let wireless_bg = wireless.clone();
        let stop_bg = Arc::clone(&stop);
        let stop_ev_bg = stop_event.clone();
        let wake_ev_bg = wake_event.clone();

        let handle = thread::Builder::new()
            .name("deskkit-telemetry-worker".to_string())
            .spawn(move || {
                // 重建採集器時沿用，已讀到的電量與詢問間隔不會因睡眠喚醒而歸零
                let provider = || WindowsTelemetryProvider::with_wireless(wireless_bg.clone());
                let mut hub = TelemetryHub::new(provider());
                for ch in config.channels {
                    hub.subscribe(ch);
                }

                let timer = WaitableTimerGuard::create();
                let base_period_ms = config.period_ms.max(250);
                let mut current_power_saver = false;
                // 計時器目前是否在跑；暫停期間取消，恢復時重新啟動
                let mut timer_armed = timer
                    .as_ref()
                    .is_some_and(|t| t.arm_coalesced(base_period_ms, config.tolerable_delay_ms));
                let period_for = |power_saver: bool| {
                    if power_saver {
                        (
                            base_period_ms.saturating_mul(3).max(3000),
                            config.tolerable_delay_ms.max(150),
                        )
                    } else {
                        (base_period_ms, config.tolerable_delay_ms)
                    }
                };

                // 計時器的首拍對齊整秒：啟動時先立即採集一次，小工具不必等到下一秒
                if let Some(wake) = wake_ev_bg.as_ref() {
                    wake.signal();
                }
                while !stop_bg.load(Ordering::Acquire) {
                    if let (Some(stop_ev), Some(wake_ev), Some(t)) =
                        (stop_ev_bg.as_ref(), wake_ev_bg.as_ref(), timer.as_ref())
                    {
                        let handles = [stop_ev.raw(), wake_ev.raw(), t.raw()];
                        // SAFETY: 三個核心控制代碼均由本執行緒或 Arc 持有，生命週期涵蓋整個等待呼叫。
                        let wait_res = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                        if wait_res == WAIT_OBJECT_0 {
                            break;
                        }
                    } else {
                        thread::sleep(std::time::Duration::from_millis(
                            u64::try_from(base_period_ms).unwrap_or(1000),
                        ));
                    }

                    if stop_bg.load(Ordering::Acquire) {
                        break;
                    }

                    // 睡眠喚醒後就地重建採集器（PDH 查詢、網路介面表等控制代碼），保留目前的頻道
                    if rebuild_provider_bg.swap(false, Ordering::AcqRel) {
                        let channels = hub.active_channels();
                        hub = TelemetryHub::new(provider());
                        hub.set_channels(&channels);
                    }
                    // 增刪小工具後的新頻道清單（只取最後一次設定）
                    let next_channels = pending_channels_bg.lock().ok().and_then(|mut g| g.take());
                    if let Some(channels) = next_channels {
                        hub.set_channels(&channels);
                    }

                    let is_suspended = suspended_bg.load(Ordering::Acquire);
                    hub.set_suspended(is_suspended);
                    if is_suspended || !hub.has_channels() {
                        // 暫停中（隱藏、鎖定、睡眠、全螢幕）或沒有任何頻道：取消計時器，
                        // 之後只被停止／喚醒事件（恢復、`set_channels`）叫醒
                        if timer_armed {
                            if let Some(ref t) = timer {
                                t.cancel();
                            }
                            timer_armed = false;
                        }
                        continue;
                    }

                    // 依省電模式動態調整合併計時器週期（正常 1s ↔ 省電模式 3s）；暫停後恢復時重新啟動
                    let next_power_saver = power_saver_bg.load(Ordering::Acquire);
                    if next_power_saver != current_power_saver || !timer_armed {
                        current_power_saver = next_power_saver;
                        let (period, tolerance) = period_for(current_power_saver);
                        if let Some(ref t) = timer {
                            timer_armed = t.arm_coalesced(period, tolerance);
                        }
                    }

                    if force_refresh_bg.swap(false, Ordering::AcqRel) {
                        hub.invalidate_intervals();
                    }

                    let now_ms = current_unix_ms();
                    // 週期計時器跟系統時鐘會慢慢錯開（也可能被調整時間、睡眠打斷）：這一拍落在整秒之後
                    // [`PHASE_TOLERANCE_MS`] 以外時重新對齊，否則 UI 執行緒的整秒喚醒會默默分成兩次
                    if timer_armed && needs_rephase(now_ms) {
                        if let Some(ref t) = timer {
                            let (period, tolerance) = period_for(current_power_saver);
                            timer_armed = t.arm_coalesced(period, tolerance);
                        }
                    }
                    let batch = hub.tick(now_ms).clone();
                    // 無進階效能頻道被訂閱時批次恆為空，不需每拍複製與上鎖
                    let performance = (!hub.latest_performance().is_empty())
                        .then(|| hub.latest_performance().clone());

                    // 先更新進階效能批次，確保 UI 執行緒讀到新時間戳時兩者已同步
                    if let Some(performance) = performance {
                        if let Ok(mut guard) = latest_performance_bg.lock() {
                            *guard = performance;
                        }
                    }
                    if let Ok(mut guard) = latest_bg.lock() {
                        *guard = batch;
                    }

                    // 更新速度（wave 7）：僅在本拍實際採集到任何頻道時才通知——空拍不再佔用
                    // UI 執行緒的喚醒預算（主迴圈也已依快照時間戳去重，行為一致）
                    if notify_enabled_bg.load(Ordering::Acquire) && hub.last_tick_sampled() {
                        // SAFETY: 投遞到建立者執行緒的訊息佇列（執行緒安全、非同步）；執行緒已結束時失敗並被忽略。
                        unsafe {
                            let _ = PostThreadMessageW(
                                ui_thread_id,
                                WM_APP_TELEMETRY,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                }
            })
            .ok();

        Self {
            latest,
            latest_performance,
            suspended,
            power_saver,
            force_refresh,
            rebuild_provider,
            pending_channels,
            notify_enabled,
            wireless,
            stop,
            stop_event,
            wake_event,
            handle,
        }
    }

    /// 切換休眠狀態（全螢幕遊戲 / 鎖屏時完全暫停採集，達成 `0.0%` 背景負擔）。
    pub fn set_suspended(&self, suspended: bool) {
        let prev = self.suspended.swap(suspended, Ordering::AcqRel);
        if prev && !suspended {
            // 自休眠恢復時立即觸發一次快照更新
            self.trigger_refresh();
        } else if !prev && suspended {
            // 進入暫停：立即叫醒工作執行緒取消計時器（不必再等一拍）
            if let Some(ref wake) = self.wake_event {
                wake.signal();
            }
        }
    }

    /// 切換省電降頻模式（筆電省電模式或低電量時自動將合併計時器放大至 3 倍週期）。
    pub fn set_power_saver_mode(&self, enabled: bool) {
        let prev = self.power_saver.swap(enabled, Ordering::AcqRel);
        if prev != enabled {
            if let Some(ref wake) = self.wake_event {
                wake.signal();
            }
        }
    }

    /// 立即喚醒背景執行緒並強制重新採集全部已訂閱頻道（供系統喚醒 / 裝置熱插拔 / 電源變更呼叫）。
    pub fn trigger_refresh(&self) {
        self.force_refresh.store(true, Ordering::Release);
        if let Some(ref wake) = self.wake_event {
            wake.signal();
        }
    }

    /// 以完整清單取代訂閱頻道（增刪小工具時呼叫；不重建執行緒、不清空最新快照）。
    /// 只喚醒工作執行緒：新頻道沒有採集時間戳會立即採集，既有頻道沿用原本的週期（不重跑昂貴的採集器）。
    pub fn set_channels(&self, channels: Vec<TelemetryChannel>) {
        if let Ok(mut guard) = self.pending_channels.lock() {
            *guard = Some(channels);
        }
        if let Some(ref wake) = self.wake_event {
            wake.signal();
        }
    }

    /// 開關每次採集後對建立者執行緒的 `WM_APP_TELEMETRY` 通知（沒有小工具時關閉）。
    pub fn set_notify_ui_thread(&self, enabled: bool) {
        self.notify_enabled.store(enabled, Ordering::Release);
    }

    /// 變更無線電量的選擇，從下一輪起生效。
    pub fn set_wireless_policy(&self, policy: WirelessPolicy) {
        self.wireless.set_policy(policy);
    }

    /// 是否每秒（整秒之後 [`SECOND_PHASE_MS`]）以 `WM_APP_TELEMETRY` 喚醒建立者執行緒
    /// （有訂閱頻道、未暫停且開啟通知）；UI 執行緒據此把整秒的喚醒延到遙測送達時一起處理。
    #[must_use]
    pub fn paces_ui_thread(&self) -> bool {
        self.notify_enabled.load(Ordering::Acquire)
            && !self.suspended.load(Ordering::Acquire)
            && !self.power_saver.load(Ordering::Acquire)
    }

    /// 在工作執行緒上就地重建系統採集器（睡眠／休眠喚醒後 PDH 與網路控制代碼可能失效），並立即採集一次。
    pub fn rebuild_provider(&self) {
        self.rebuild_provider.store(true, Ordering::Release);
        self.trigger_refresh();
    }

    /// 取得目前最新採集到的遙測分段快照副本。
    #[must_use]
    pub fn latest_snapshot(&self) -> MaskedTelemetryBatch {
        self.latest.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// 取得目前最新採集到的進階效能批次副本（未遮罩；無相關頻道被訂閱時為空批次）。
    #[must_use]
    pub fn latest_performance_snapshot(&self) -> PerformanceBatch {
        self.latest_performance
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

impl Drop for TelemetryWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(ref stop_ev) = self.stop_event {
            stop_ev.signal();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// 遙測採集落在每個整秒之後的毫秒數（UI 執行緒在整秒後稍等遙測，合併成一次喚醒）。
pub const SECOND_PHASE_MS: u32 = 5;

/// 每一拍允許落在整秒之後的範圍（相位 5 ms 加上合併計時器最多 50 ms 的延後，再留一點餘裕）；
/// 超出時重新對齊。必須小於 UI 執行緒等待遙測的時間（75 ms）。
pub const PHASE_TOLERANCE_MS: u32 = 60;

/// 這一拍是否已偏離整秒之後的範圍、需要重新對齊（純函式）。
#[must_use]
pub fn needs_rephase(now_unix_ms: u64) -> bool {
    u32::try_from(now_unix_ms % 1000).unwrap_or(0) > PHASE_TOLERANCE_MS
}

/// 距離下一個「整秒 + [`SECOND_PHASE_MS`]」的毫秒數（至少 1 ms；純函式）。
#[must_use]
pub fn ms_until_second_phase(now_unix_ms: u64) -> u32 {
    let into_second = u32::try_from(now_unix_ms % 1000).unwrap_or(0);
    let target = SECOND_PHASE_MS;
    if into_second < target {
        target - into_second
    } else {
        1000 - into_second + target
    }
}

fn current_unix_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    /// 模擬週期計時器相對系統時鐘每拍漂移 `drift_ms`，回傳每一拍落在整秒之後的毫秒數。
    fn simulate_ticks(drift_ms: u64, ticks: usize, rephase: bool) -> Vec<u64> {
        let mut now = 1_000_000_123_u64;
        now += u64::from(ms_until_second_phase(now));
        let mut phases = Vec::with_capacity(ticks);
        for _ in 0..ticks {
            phases.push(now % 1000);
            now = if rephase && needs_rephase(now) {
                now + u64::from(ms_until_second_phase(now))
            } else {
                now + 1000 + drift_ms
            };
        }
        phases
    }

    #[test]
    fn drifting_timer_is_pulled_back_to_the_second() {
        // 沒有重新對齊時，每拍慢 3 ms 的計時器幾十秒後就離開 UI 執行緒等待的 75 ms
        assert!(simulate_ticks(3, 200, false).iter().any(|&p| p > 75));
        for drift in [1, 3, 17, 40] {
            let phases = simulate_ticks(drift, 2000, true);
            assert!(
                phases
                    .iter()
                    .all(|&p| p <= u64::from(PHASE_TOLERANCE_MS) + drift),
                "drift {drift}: 每一拍都在整秒之後的範圍內（最多偵測到的那一拍多一個漂移量）"
            );
        }
        // 時鐘被往後調整（跳到任意相位）：下一拍就回到整秒之後
        let jumped = 2_000_000_517_u64;
        assert!(needs_rephase(jumped));
        assert_eq!(
            (jumped + u64::from(ms_until_second_phase(jumped))) % 1000,
            u64::from(SECOND_PHASE_MS)
        );
    }

    #[test]
    fn ticks_are_phased_just_after_the_wall_clock_second() {
        assert_eq!(ms_until_second_phase(10_000), SECOND_PHASE_MS);
        assert_eq!(ms_until_second_phase(10_003), 2);
        assert_eq!(ms_until_second_phase(10_005), 1000);
        assert_eq!(ms_until_second_phase(10_999), 6);
    }

    #[test]
    fn worker_stops_cleanly_via_stop_event_without_waiting_full_period() {
        let worker = TelemetryWorker::spawn(TelemetryWorkerConfig {
            period_ms: 5000,
            tolerable_delay_ms: 50,
            channels: Vec::new(),
            notify_ui_thread: false,
            ..TelemetryWorkerConfig::default()
        });
        worker.set_power_saver_mode(true);
        worker.trigger_refresh();

        let started = Instant::now();
        drop(worker);
        assert!(
            started.elapsed().as_millis() < 1500,
            "TelemetryWorker::drop must wake immediately via stop_event"
        );
    }
}
