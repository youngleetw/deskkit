//! 獨立遙測背景工作執行緒 + Windows 單一合併計時器（`CreateWaitableTimerExW` + `SetWaitableTimerEx`）。
//!
//! 嚴禁在 UI 執行緒執行 PDH / IPHelper 等可能阻塞的系統查詢；
//! 本工作執行緒透過合併計時器對齊系統喚醒點，並搭配 `CreateEventW` + `WaitForMultipleObjects`
//! 支援：
//! - 毫秒級優雅停止（`Drop` 立即喚醒並 `join()`，零執行緒與控制代碼洩漏）
//! - 系統喚醒 / 電源變更即時強制刷新（[`TelemetryWorker::trigger_refresh`]）
//! - 使用者選的更新速度（[`TelemetryWorker::set_rate`]），立即生效；節拍見 [`crate::pace`]
//! - 省電模式自適應降頻（[`TelemetryWorker::set_power_saver_mode`]：每 3 秒，不論更新速度）
//! - 主輸出音量改變由 Windows 通知（`volume_watch`），不等下一拍
//! - 透過 `PostThreadMessageW(WM_APP_TELEMETRY)` 零忙等喚醒建立者（UI）執行緒（不依賴任何視窗存活）
//! - 常駐單一執行緒（`FP-14`）：增刪小工具以 [`TelemetryWorker::set_channels`] 就地調整頻道，
//!   睡眠喚醒以 [`TelemetryWorker::rebuild_provider`] 就地重建採集器，不再整條執行緒重建
//! - 暫停時零喚醒（`FP-11`）：休眠期間取消合併計時器，只等待停止／喚醒事件

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use deskkit_common::update_rate::UpdateRate;
use deskkit_common::{MaskedTelemetryBatch, PerformanceBatch};
use windows::Win32::Foundation::{CloseHandle, HANDLE, LPARAM, WAIT_EVENT, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::Threading::{
    CancelWaitableTimer, CreateEventW, CreateWaitableTimerExW, GetCurrentThreadId, INFINITE,
    SetEvent, SetWaitableTimerEx, TIMER_ALL_ACCESS, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_APP};
use windows::core::PCWSTR;

use crate::collectors::WindowsTelemetryProvider;
use crate::hub::{TelemetryChannel, TelemetryHub};
use crate::pace::Pace;
use crate::volume_watch::VolumeSignal;
use crate::{WirelessCollector, WirelessPolicy};

/// 兩次因音量通知而讀取之間至少間隔這麼久。
const VOLUME_GAP: Duration = Duration::from_millis(40);

/// UI 執行緒接收最新遙測批次之自訂視窗訊息 ID（`WM_APP + 0x101`）。
pub const WM_APP_TELEMETRY: u32 = WM_APP + 0x101;

/// 遙測工作執行緒組態。
#[derive(Debug, Clone)]
pub struct TelemetryWorkerConfig {
    /// 使用者選的更新速度（之後以 [`TelemetryWorker::set_rate`] 改變）
    pub rate: UpdateRate,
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
            rate: UpdateRate::default(),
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

    /// 等到觸發或逾時（自動重設的事件會因此重設）；回傳是否觸發。
    pub(crate) fn wait(&self, timeout_ms: u32) -> bool {
        // SAFETY: `self.0` 為有效核心事件控制代碼。
        unsafe { WaitForSingleObject(self.0, timeout_ms) == WAIT_OBJECT_0 }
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

    fn arm_coalesced(&self, pace: Pace) -> bool {
        // 負值代表相對時間，單位為 100ns（1ms = 10_000 * 100ns）。首拍對齊下一個整拍之後不久，
        // 與小工具預約的整秒喚醒合併成一次（`FP-11`）
        let due_time: i64 = -(i64::from(pace.ms_until_next(current_unix_ms())) * 10_000);
        // SAFETY: `self.0` 為有效計時器控制代碼，`due_time` 指標在呼叫期間有效。
        unsafe {
            SetWaitableTimerEx(
                self.0,
                &raw const due_time,
                i32::try_from(pace.period_ms).unwrap_or(1_000),
                None,
                None,
                None,
                pace.tolerance_ms,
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
    /// 更新速度在 [`UpdateRate::ALL`] 中的位置
    rate: Arc<AtomicUsize>,
    volume: Arc<VolumeSignal>,
    /// 工作執行緒醒來的次數
    wakeups: Arc<AtomicU64>,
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
        let rate = Arc::new(AtomicUsize::new(config.rate.index()));
        let wakeups = Arc::new(AtomicU64::new(0));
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
        let volume = VolumeSignal::new(Arc::clone(&suspended), wake_event.clone());

        let latest_bg = Arc::clone(&latest);
        let latest_performance_bg = Arc::clone(&latest_performance);
        let suspended_bg = Arc::clone(&suspended);
        let power_saver_bg = Arc::clone(&power_saver);
        let rate_bg = Arc::clone(&rate);
        let volume_bg = Arc::clone(&volume);
        let wakeups_bg = Arc::clone(&wakeups);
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
                let provider = || {
                    WindowsTelemetryProvider::with_wireless(wireless_bg.clone())
                        .notify_volume(Arc::clone(&volume_bg))
                };
                let mut hub = TelemetryHub::new(provider());
                for ch in config.channels {
                    hub.subscribe(ch);
                }

                let timer = WaitableTimerGuard::create();
                let wanted_pace = || {
                    Pace::new(
                        UpdateRate::from_index(rate_bg.load(Ordering::Acquire)),
                        power_saver_bg.load(Ordering::Acquire),
                    )
                };
                let mut pace = wanted_pace();
                let mut last_published_ms = 0;
                let mut volume_read_at: Option<Instant> = None;
                // 計時器目前是否在跑；暫停期間取消，恢復時重新啟動
                let mut timer_armed = timer.as_ref().is_some_and(|t| t.arm_coalesced(pace));

                // 計時器的首拍對齊整拍：啟動時先立即採集一次，小工具不必等到下一秒
                if let Some(wake) = wake_ev_bg.as_ref() {
                    wake.signal();
                }
                while !stop_bg.load(Ordering::Acquire) {
                    // 計時器的節拍，還是被其他事情叫醒
                    let mut on_beat = true;
                    if let (Some(stop_ev), Some(wake_ev), Some(t)) =
                        (stop_ev_bg.as_ref(), wake_ev_bg.as_ref(), timer.as_ref())
                    {
                        let handles = [stop_ev.raw(), wake_ev.raw(), t.raw()];
                        // SAFETY: 三個核心控制代碼均由本執行緒或 Arc 持有，生命週期涵蓋整個等待呼叫。
                        let wait_res = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                        if wait_res == WAIT_OBJECT_0 {
                            break;
                        }
                        on_beat = wait_res != WAIT_EVENT(WAIT_OBJECT_0.0 + 1);
                    } else {
                        thread::sleep(Duration::from_millis(u64::from(
                            pace.ms_until_next(current_unix_ms()),
                        )));
                    }
                    wakeups_bg.fetch_add(1, Ordering::Relaxed);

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

                    // 更新速度或 Windows 省電模式改變、暫停後恢復：重新啟動計時器
                    let next_pace = wanted_pace();
                    if next_pace != pace || !timer_armed {
                        pace = next_pace;
                        if let Some(ref t) = timer {
                            timer_armed = t.arm_coalesced(pace);
                        }
                    }

                    if force_refresh_bg.swap(false, Ordering::AcqRel) {
                        hub.invalidate_intervals();
                    }

                    if volume_bg.take() {
                        // 連續拖曳音量時一秒可收到上百則通知：第一則立即處理，其餘合併
                        let wait = volume_read_at
                            .map_or(Duration::ZERO, |at| VOLUME_GAP.saturating_sub(at.elapsed()));
                        if !on_beat && !wait.is_zero() {
                            let ms = u32::try_from(wait.as_millis()).unwrap_or(0) + 1;
                            if stop_ev_bg.as_ref().is_some_and(|ev| ev.wait(ms)) {
                                break;
                            }
                            let _ = volume_bg.take();
                        }
                        volume_read_at = Some(Instant::now());
                        hub.invalidate(TelemetryChannel::AudioVolume);
                    }

                    let now_ms = current_unix_ms();
                    // 週期計時器跟系統時鐘會慢慢錯開（也可能被調整時間、睡眠打斷）：這一拍偏離整拍時
                    // 重新對齊，否則 UI 執行緒的整秒喚醒會默默分成兩次
                    if on_beat && timer_armed && pace.needs_rephase(now_ms) {
                        if let Some(ref t) = timer {
                            timer_armed = t.arm_coalesced(pace);
                        }
                    }
                    let slot = pace.slot(now_ms);
                    if on_beat {
                        hub.tick(slot);
                    } else {
                        hub.tick_between(slot);
                    }
                    // 空拍：沒有新資料，不複製也不通知
                    if !hub.last_tick_sampled() {
                        continue;
                    }
                    // 快照帶著實際的時間（早到幾毫秒的一拍算在它的整拍）；UI 執行緒以時間戳去重，
                    // 兩份快照不能相同
                    let mut batch = hub.latest().clone();
                    batch.timestamp_ms = if on_beat { slot.max(now_ms) } else { now_ms };
                    if batch.timestamp_ms == last_published_ms {
                        batch.timestamp_ms += 1;
                    }
                    last_published_ms = batch.timestamp_ms;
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
                    if notify_enabled_bg.load(Ordering::Acquire) {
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
            rate,
            volume,
            wakeups,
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

    /// 切換省電降頻模式（Windows 省電模式期間每 3 秒採集一次，不論使用者選的更新速度）。
    pub fn set_power_saver_mode(&self, enabled: bool) {
        let prev = self.power_saver.swap(enabled, Ordering::AcqRel);
        if prev != enabled {
            if let Some(ref wake) = self.wake_event {
                wake.signal();
            }
        }
    }

    /// 改變更新速度，立即生效（不重建執行緒、不清空資料）。
    pub fn set_rate(&self, rate: UpdateRate) {
        let prev = self.rate.swap(rate.index(), Ordering::AcqRel);
        if prev != rate.index()
            && let Some(ref wake) = self.wake_event
        {
            wake.signal();
        }
    }

    /// 預設輸出裝置改變：立即重新讀取主音量，其他頻道維持原本的節拍。
    pub fn refresh_volume(&self) {
        self.volume.notify(false);
    }

    /// 啟動以來工作執行緒醒來的次數（量測用）。
    #[must_use]
    pub fn wakeups(&self) -> u64 {
        self.wakeups.load(Ordering::Relaxed)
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

    /// 下一個整秒之後不久是否會以 `WM_APP_TELEMETRY` 喚醒建立者執行緒（有訂閱頻道、未暫停、
    /// 開啟通知，而且那一秒有一拍）；UI 執行緒據此把整秒的喚醒延到遙測送達時一起處理。
    #[must_use]
    pub fn paces_ui_thread(&self) -> bool {
        self.notify_enabled.load(Ordering::Acquire)
            && !self.suspended.load(Ordering::Acquire)
            && !self.power_saver.load(Ordering::Acquire)
            && Pace::new(
                UpdateRate::from_index(self.rate.load(Ordering::Acquire)),
                false,
            )
            .beats_on_next_second(current_unix_ms())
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
    use super::*;

    #[test]
    fn worker_stops_cleanly_via_stop_event_without_waiting_full_period() {
        let worker = TelemetryWorker::spawn(TelemetryWorkerConfig {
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

    /// 收集一段時間內的快照時間戳（不重複）。
    fn stamps(worker: &TelemetryWorker, for_ms: u64) -> Vec<u64> {
        let until = Instant::now() + Duration::from_millis(for_ms);
        let mut seen = Vec::new();
        while Instant::now() < until {
            let at = worker.latest_snapshot().timestamp_ms;
            if at != 0 && seen.last() != Some(&at) {
                seen.push(at);
            }
            thread::sleep(Duration::from_millis(10));
        }
        seen
    }

    #[test]
    fn a_new_rate_applies_to_a_running_worker_and_battery_saver_overrides_it() {
        let worker = TelemetryWorker::spawn(TelemetryWorkerConfig {
            rate: UpdateRate::Fast,
            channels: vec![TelemetryChannel::MemorySummary],
            ..TelemetryWorkerConfig::default()
        });
        // 第一份是啟動時立即採集的，不在節拍上
        let fast = stamps(&worker, 3_200);
        assert!((5..=8).contains(&fast.len()), "{fast:?}");
        assert!(fast[1..].iter().any(|at| at % 1_000 >= 500), "{fast:?}");

        worker.set_rate(UpdateRate::Saver);
        thread::sleep(Duration::from_millis(50));
        let before = worker.latest_snapshot().timestamp_ms;
        let mut slow = stamps(&worker, 4_300);
        slow.retain(|&at| at != before);
        assert!((1..=3).contains(&slow.len()), "{slow:?}");
        // 建置機很忙時會晚到，但不會落在奇數秒的整拍
        let pace = Pace::new(UpdateRate::Saver, false);
        assert!(slow.iter().all(|&at| at - pace.slot(at) < 900), "{slow:?}");

        worker.set_rate(UpdateRate::Fast);
        worker.set_power_saver_mode(true);
        thread::sleep(Duration::from_millis(50));
        assert!(stamps(&worker, 3_200).len() <= 3);
        assert!(!worker.paces_ui_thread());
    }

    #[test]
    fn a_volume_notification_is_read_without_waiting_for_the_tick() {
        let worker = TelemetryWorker::spawn(TelemetryWorkerConfig {
            rate: UpdateRate::Saver,
            channels: vec![TelemetryChannel::AudioVolume],
            ..TelemetryWorkerConfig::default()
        });
        while worker.latest_snapshot().timestamp_ms == 0 {
            thread::sleep(Duration::from_millis(5));
        }
        // 離下一拍還有一段時間
        let pace = Pace::new(UpdateRate::Saver, false);
        while pace.ms_until_next(current_unix_ms()) < 1_200 {
            thread::sleep(Duration::from_millis(20));
        }
        let before = worker.latest_snapshot().timestamp_ms;
        let at = Instant::now();
        worker.volume.notify(false);
        while worker.latest_snapshot().timestamp_ms == before {
            assert!(at.elapsed() < Duration::from_millis(1_000), "沒有立即讀取");
            thread::sleep(Duration::from_millis(2));
        }
    }
}
