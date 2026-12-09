//! 獨立遙測背景工作執行緒 + Windows 單一合併計時器（`CreateWaitableTimerExW` + `SetWaitableTimerEx`）。
//!
//! 嚴禁在 UI 執行緒執行 PDH / IPHelper 等可能阻塞的系統查詢；
//! 本工作執行緒透過合併計時器對齊系統喚醒點，並透過 `PostMessageW(WM_APP_TELEMETRY)` 喚醒 UI 執行緒。

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use deskkit_common::MaskedTelemetryBatch;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, INFINITE, SetWaitableTimerEx, TIMER_ALL_ACCESS, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use windows::core::PCWSTR;

use crate::collectors::WindowsTelemetryProvider;
use crate::hub::{TelemetryChannel, TelemetryHub};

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
    /// 選配的 UI 通知目標視窗控制代碼（以 `isize` 傳遞確保 `Send`）
    pub notify_hwnd: Option<isize>,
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
            ],
            notify_hwnd: None,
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
        // 負值代表相對時間，單位為 100ns（1ms = 10_000 * 100ns）；立即於 10ms 後觸發首拍
        let due_time: i64 = -100_000;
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

    fn wait_next(&self) {
        // SAFETY: 阻塞等候有效計時器到期（本方法僅於背景工作執行緒呼叫）。
        unsafe {
            let _ = WaitForSingleObject(self.0, INFINITE);
        }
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

/// 獨立背景遙測工作執行緒控制器；`Drop` 時優雅停止並回收執行緒。
pub struct TelemetryWorker {
    latest: Arc<Mutex<MaskedTelemetryBatch>>,
    suspended: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TelemetryWorker {
    /// 啟動背景遙測工作執行緒與單一合併計時器。
    #[must_use]
    pub fn spawn(config: TelemetryWorkerConfig) -> Self {
        let latest = Arc::new(Mutex::new(MaskedTelemetryBatch::default()));
        let suspended = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let latest_bg = Arc::clone(&latest);
        let suspended_bg = Arc::clone(&suspended);
        let stop_bg = Arc::clone(&stop);

        let handle = thread::Builder::new()
            .name("deskkit-telemetry-worker".to_string())
            .spawn(move || {
                let mut hub = TelemetryHub::new(WindowsTelemetryProvider::new());
                for ch in config.channels {
                    hub.subscribe(ch);
                }

                let timer = WaitableTimerGuard::create();
                if let Some(ref t) = timer {
                    let _ = t.arm_coalesced(config.period_ms, config.tolerable_delay_ms);
                }

                while !stop_bg.load(Ordering::Acquire) {
                    if let Some(ref t) = timer {
                        t.wait_next();
                    } else {
                        thread::sleep(std::time::Duration::from_millis(
                            u64::try_from(config.period_ms.max(250)).unwrap_or(1000),
                        ));
                    }

                    if stop_bg.load(Ordering::Acquire) {
                        break;
                    }

                    let is_suspended = suspended_bg.load(Ordering::Acquire);
                    hub.set_suspended(is_suspended);
                    if is_suspended {
                        continue;
                    }

                    let now_ms = current_unix_ms();
                    let batch = hub.tick(now_ms).clone();

                    if let Ok(mut guard) = latest_bg.lock() {
                        *guard = batch;
                    }

                    if let Some(raw_hwnd) = config.notify_hwnd {
                        let hwnd = HWND(raw_hwnd as *mut std::ffi::c_void);
                        if !hwnd.0.is_null() {
                            // SAFETY: `PostMessageW` 為執行緒安全非同步投遞；若目標視窗已關閉會安全忽略錯誤。
                            unsafe {
                                let _ = PostMessageW(
                                    Some(hwnd),
                                    WM_APP_TELEMETRY,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                }
            })
            .ok();

        Self {
            latest,
            suspended,
            stop,
            handle,
        }
    }

    /// 切換休眠狀態（全螢幕遊戲 / 鎖屏時完全暫停採集，達成 `0.0%` 背景負擔）。
    pub fn set_suspended(&self, suspended: bool) {
        self.suspended.store(suspended, Ordering::Release);
    }

    /// 取得目前最新採集到的遙測分段快照副本。
    #[must_use]
    pub fn latest_snapshot(&self) -> MaskedTelemetryBatch {
        self.latest.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl Drop for TelemetryWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // 不強制長時間阻塞等待下一個 1 秒計時器到期；僅在可即時結束時回收
        if let Some(handle) = self.handle.take() {
            if handle.is_finished() {
                let _ = handle.join();
            }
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
