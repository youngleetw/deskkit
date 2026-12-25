//! Win32 UI 執行緒訊息迴圈輔助與本機效能指標量測（`Private Bytes`、`Working Set`、CPU 時間、Handle/GDI/USER 物件數）。
//!
//! 另提供效能報告（`--perf-report`）用的喚醒計數與行程取樣，以及背景工作完成時喚醒 UI 執行緒的
//! [`wake_ui_thread`]：主迴圈閒置時可能無限期等待，任何背景結果都必須投遞一則訊息叫醒它。

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Win32::Foundation::{FILETIME, LPARAM, WAIT_TIMEOUT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetCurrentProcessId, GetCurrentThread,
    GetCurrentThreadId, GetGuiResources, GetProcessHandleCount, GetProcessTimes, GetThreadTimes,
};
use windows::Win32::System::WindowsProgramming::{
    QueryProcessCycleTime, SYSTEM_PROCESS_INFORMATION,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EVENT_SYSTEM_FOREGROUND, MSG, MsgWaitForMultipleObjects, PM_REMOVE,
    PeekMessageW, PostThreadMessageW, QS_ALLINPUT, TranslateMessage, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_APP, WM_QUIT,
};

/// 目前執行緒到現在為止用掉的處理器時間（使用者＋核心；精度約 16 ms）。讀不到時為 `None`。
#[must_use]
pub fn thread_cpu_time() -> Option<std::time::Duration> {
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: `GetCurrentThread` 回傳不必關閉的虛擬代碼；四個指標都指向這個函式裡的有效變數。
    unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &raw mut created,
            &raw mut exited,
            &raw mut kernel,
            &raw mut user,
        )
    }
    .ok()?;
    let ticks = filetime_to_u64(kernel).saturating_add(filetime_to_u64(user));
    Some(std::time::Duration::from_micros(ticks / 10))
}

/// 背景工作完成時喚醒 UI 執行緒的執行緒訊息（`WM_APP + 0x104`；只讓等待提早結束，不帶資料）。
pub(crate) const WM_APP_WAKE: u32 = WM_APP + 0x104;

/// [`wait_for_ui_event`] 因逾時而返回的次數（效能報告的「計時喚醒」）。
static UI_WAIT_TIMEOUTS: AtomicU64 = AtomicU64::new(0);
/// [`wait_for_ui_event`] 因訊息（視窗、遙測、背景工作）而返回的次數。
static UI_WAIT_MESSAGES: AtomicU64 = AtomicU64::new(0);
/// 已登記的 UI 執行緒 ID（0 = 尚未登記）。
static UI_THREAD_ID: AtomicU32 = AtomicU32::new(0);

/// 單一時間點之行程效能快照（供 Phase 0 `P0-06` 效能基線與 7×24 監控使用）。
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessMetricsSnapshot {
    /// 私有工作集記憶體 Private Bytes (Bytes) — DeskKit 主要效能紅線口徑
    pub private_bytes: u64,
    /// 工作集 Working Set (Bytes) — 輔助參考口徑
    pub working_set_bytes: u64,
    /// 行程累計核心 + 使用者 CPU 時間 (微秒)
    pub cpu_time_us: u64,
    /// 目前開啟之 Kernel Handle 總數
    pub handle_count: u32,
    /// 目前使用之 GDI 物件總數
    pub gdi_objects: u32,
    /// 目前使用之 USER 物件總數
    pub user_objects: u32,
}

impl ProcessMetricsSnapshot {
    /// 查詢目前行程之即時記憶體、CPU 時間與系統物件計數。
    #[must_use]
    pub fn capture_current() -> Self {
        let sample = PerfProcessSample::capture();
        Self {
            private_bytes: sample.private_bytes,
            working_set_bytes: sample.working_set_bytes,
            cpu_time_us: sample.kernel_us.saturating_add(sample.user_us),
            handle_count: sample.handle_count,
            gdi_objects: sample.gdi_objects,
            user_objects: sample.user_objects,
        }
    }

    /// 將 `private_bytes` 轉為 MiB。
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn private_mib(self) -> f64 {
        (self.private_bytes as f64) / (1024.0 * 1024.0)
    }

    /// 將 `working_set_bytes` 轉為 MiB。
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn working_set_mib(self) -> f64 {
        (self.working_set_bytes as f64) / (1024.0 * 1024.0)
    }
}

/// 效能報告用的完整行程取樣（只在報告的開始與結束各取一次，不常駐計時）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PerfProcessSample {
    /// 核心模式 CPU 時間（微秒）
    pub kernel_us: u64,
    /// 使用者模式 CPU 時間（微秒）
    pub user_us: u64,
    /// `QueryProcessCycleTime` 的累計 CPU 週期
    pub cycles: u64,
    /// Private Bytes（`PrivateUsage`）
    pub private_bytes: u64,
    /// 行程存活期間的 Private Bytes 峰值（`PeakPagefileUsage`，即提交記憶體峰值）
    pub peak_private_bytes: u64,
    /// Working Set
    pub working_set_bytes: u64,
    /// Kernel Handle 數
    pub handle_count: u32,
    /// GDI 物件數
    pub gdi_objects: u32,
    /// USER 物件數
    pub user_objects: u32,
    /// 執行緒數（取不到時為 0）
    pub thread_count: u32,
}

impl PerfProcessSample {
    /// 取樣目前行程。
    #[must_use]
    pub fn capture() -> Self {
        let mut out = Self::default();
        // SAFETY: 所有 Win32 行程查詢 API 皆傳入已零初始化之有效結構指標與大小；
        // `GetCurrentProcess` 回傳的偽控制代碼不需關閉。
        unsafe {
            let process = GetCurrentProcess();

            let mut mem = PROCESS_MEMORY_COUNTERS_EX {
                cb: u32::try_from(std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>()).unwrap_or(0),
                ..Default::default()
            };
            if K32GetProcessMemoryInfo(process, (&raw mut mem).cast(), mem.cb).as_bool() {
                out.private_bytes = u64::try_from(mem.PrivateUsage).unwrap_or(0);
                out.peak_private_bytes = u64::try_from(mem.PeakPagefileUsage).unwrap_or(0);
                out.working_set_bytes = u64::try_from(mem.WorkingSetSize).unwrap_or(0);
            }

            let mut creation = FILETIME::default();
            let mut exit = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            if GetProcessTimes(
                process,
                &raw mut creation,
                &raw mut exit,
                &raw mut kernel,
                &raw mut user,
            )
            .is_ok()
            {
                // FILETIME 單位為 100ns，除以 10 即為微秒
                out.kernel_us = filetime_to_u64(kernel) / 10;
                out.user_us = filetime_to_u64(user) / 10;
            }

            let mut cycles = 0u64;
            if QueryProcessCycleTime(process, &raw mut cycles).is_ok() {
                out.cycles = cycles;
            }

            let mut handles = 0u32;
            if GetProcessHandleCount(process, &raw mut handles).is_ok() {
                out.handle_count = handles;
            }

            out.gdi_objects = GetGuiResources(process, GR_GDIOBJECTS);
            out.user_objects = GetGuiResources(process, GR_USEROBJECTS);
        }
        out.thread_count = current_process_thread_count().unwrap_or(0);
        out
    }
}

/// 開機後經過的毫秒數：包含睡眠，不受調整系統時間影響。
#[must_use]
pub fn uptime_ms() -> u64 {
    // SAFETY: 沒有參數、不會失敗的查詢。
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
}

/// `STATUS_INFO_LENGTH_MISMATCH`：`NtQuerySystemInformation` 緩衝區不足。
const STATUS_INFO_LENGTH_MISMATCH: i32 = i32::from_ne_bytes(0xC000_0004_u32.to_ne_bytes());

/// 目前行程的執行緒數（`NtQuerySystemInformation(SystemProcessInformation)`；只在報告時呼叫一次）。
fn current_process_thread_count() -> Option<u32> {
    // 以 `u64` 配置以保證 8 位元組對齊
    let mut buffer: Vec<u64> = vec![0; 128 * 1024];
    let mut valid_len = None;
    for _ in 0..4 {
        let capacity = buffer.len() * 8;
        let mut returned: u32 = 0;
        // SAFETY: 緩衝區可寫且長度正確；核心最多寫入 `capacity` 位元組並回報所需大小。
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buffer.as_mut_ptr().cast::<c_void>(),
                u32::try_from(capacity).unwrap_or(u32::MAX),
                &raw mut returned,
            )
        };
        if status.is_ok() {
            valid_len = Some((returned as usize).min(capacity));
            break;
        }
        if status.0 != STATUS_INFO_LENGTH_MISMATCH {
            return None;
        }
        let needed = (returned as usize).max(capacity) + capacity / 4;
        buffer.resize(needed.div_ceil(8), 0);
    }
    let valid_len = valid_len?;
    // SAFETY: 無參數查詢目前行程 ID。
    let own_pid = unsafe { GetCurrentProcessId() } as usize;
    let base = buffer.as_ptr().cast::<u8>();
    let entry_size = std::mem::size_of::<SYSTEM_PROCESS_INFORMATION>();
    let mut offset = 0usize;
    while offset
        .checked_add(entry_size)
        .is_some_and(|end| end <= valid_len)
    {
        // SAFETY: 上方已確認整個結構落在核心寫入的範圍內；以 `read_unaligned` 複製，不假設對齊。
        let entry = unsafe {
            std::ptr::read_unaligned(base.add(offset).cast::<SYSTEM_PROCESS_INFORMATION>())
        };
        if entry.UniqueProcessId.0 as usize == own_pid {
            return Some(entry.NumberOfThreads);
        }
        let next = entry.NextEntryOffset as usize;
        if next == 0 {
            break;
        }
        offset = offset.checked_add(next)?;
    }
    None
}

const fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// 事件驅動阻塞等候下一則 Win32 視窗/遙測訊息或逾時（零忙等，確保待機 0% UI 執行緒 CPU 喚醒）。
///
/// `timeout_ms` 為 `INFINITE`（`u32::MAX`）時只會被訊息喚醒。回傳是否因逾時而返回。
pub fn wait_for_ui_event(timeout_ms: u32) -> bool {
    // SAFETY: 傳入空事件陣列與 `QS_ALLINPUT` 等候任何視窗訊息、`PostMessageW` 或逾時。
    let result = unsafe { MsgWaitForMultipleObjects(None, false, timeout_ms, QS_ALLINPUT) };
    let timed_out = result == WAIT_TIMEOUT;
    if timed_out {
        UI_WAIT_TIMEOUTS.fetch_add(1, Ordering::Relaxed);
    } else {
        UI_WAIT_MESSAGES.fetch_add(1, Ordering::Relaxed);
    }
    timed_out
}

static UI_VSYNC_WAITS: AtomicU64 = AtomicU64::new(0);

/// 行程啟動以來 [`wait_for_dwm_vsync`] 的呼叫次數（動畫期間每個垂直同步一次）。
#[must_use]
pub fn ui_vsync_count() -> u64 {
    UI_VSYNC_WAITS.load(Ordering::Relaxed)
}

/// 行程啟動以來 [`wait_for_ui_event`] 的返回次數：（逾時, 訊息）。
#[must_use]
pub fn ui_wait_counts() -> (u64, u64) {
    (
        UI_WAIT_TIMEOUTS.load(Ordering::Relaxed),
        UI_WAIT_MESSAGES.load(Ordering::Relaxed),
    )
}

/// 把呼叫端執行緒登記為 UI 執行緒（主迴圈開始前呼叫一次）；之後 [`wake_ui_thread`] 喚醒它。
pub fn register_ui_thread() {
    // SAFETY: 無參數查詢目前執行緒 ID。
    let id = unsafe { GetCurrentThreadId() };
    UI_THREAD_ID.store(id, Ordering::Release);
}

/// 前景視窗變更時喚醒 UI 執行緒的 `WinEvent` 掛勾（`FP-13`）：主迴圈不再每秒輪詢，
/// Sonoma 前景淡化與全螢幕偵測改由前景變更觸發。只用 `WINEVENT_OUTOFCONTEXT`（不載入任何 DLL 到其他行程）；
/// `Drop` 時解除。必須在 UI 執行緒建立（回呼經由該執行緒的訊息等待分派）。
pub struct ForegroundWakeHook(HWINEVENTHOOK);

static FOREGROUND_EVENTS: AtomicU64 = AtomicU64::new(0);

/// 行程啟動以來收到的前景變更事件數。
#[must_use]
pub fn foreground_event_count() -> u64 {
    FOREGROUND_EVENTS.load(Ordering::Relaxed)
}

unsafe extern "system" fn foreground_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: windows::Win32::Foundation::HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    // 回呼本身就在 UI 執行緒的訊息等待中分派：主迴圈接著跑一個影格，這裡只計數
    FOREGROUND_EVENTS.fetch_add(1, Ordering::Relaxed);
}

impl ForegroundWakeHook {
    /// 註冊前景變更掛勾；失敗時回傳 `None`（呼叫端保留輪詢）。
    #[must_use]
    pub fn install() -> Option<Self> {
        // SAFETY: Out-of-context 掛勾，回呼為靜態函式；代碼由 `Drop` 解除。
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(foreground_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        (!hook.0.is_null()).then_some(Self(hook))
    }
}

impl Drop for ForegroundWakeHook {
    fn drop(&mut self) {
        // SAFETY: 解除本結構建立的掛勾一次。
        unsafe {
            let _ = UnhookWinEvent(self.0);
        }
    }
}

/// 從任何執行緒喚醒已登記的 UI 執行緒（投遞 [`WM_APP_WAKE`]）；尚未登記或執行緒已結束時不做事。
pub fn wake_ui_thread() {
    let id = UI_THREAD_ID.load(Ordering::Acquire);
    if id == 0 {
        return;
    }
    // SAFETY: 投遞到 UI 執行緒的訊息佇列（執行緒安全、非同步）；執行緒已結束時呼叫失敗並被忽略。
    unsafe {
        let _ = PostThreadMessageW(id, WM_APP_WAKE, WPARAM(0), LPARAM(0));
    }
}

/// 在通道與 UI 執行緒之間插入一條轉送執行緒：每收到一筆資料就轉交新的接收端並喚醒 UI 執行緒。
///
/// 讓既有的 `mpsc` 生產者（天氣、行事曆、股票、帳號同步等背景執行緒）不必各自知道要喚醒誰；
/// 轉送執行緒閒置時阻塞在 `recv`，沒有任何計時喚醒。所有傳送端都關閉後自動結束。
/// 無法建立執行緒時直接回傳原接收端（退回由主迴圈下一次喚醒時取用）。
#[must_use]
pub fn spawn_waking_relay<T: Send + 'static>(rx: Receiver<T>) -> Receiver<T> {
    let (tx, relayed) = mpsc::channel();
    let (rx_slot_tx, rx_slot_rx) = mpsc::channel::<Receiver<T>>();
    let spawned = thread::Builder::new()
        .name("deskkit-wake-relay".to_string())
        .spawn(move || {
            let Ok(rx) = rx_slot_rx.recv() else {
                return;
            };
            while let Ok(item) = rx.recv() {
                if tx.send(item).is_err() {
                    break;
                }
                wake_ui_thread();
            }
        });
    match spawned {
        Ok(_) => match rx_slot_tx.send(rx) {
            Ok(()) => relayed,
            Err(mpsc::SendError(rx)) => rx,
        },
        Err(_) => rx,
    }
}

/// 僅於主動動畫／彈簧滑移期間鎖定 Windows DWM VSync（60/120/144Hz 零抖動垂直同步），
/// 若無 DWM 合成環境則自動退回 8ms 事件等待。
pub fn wait_for_dwm_vsync() {
    UI_VSYNC_WAITS.fetch_add(1, Ordering::Relaxed);
    // SAFETY: `DwmFlush` 為標準免參數 DWM 垂直同步等待 API，零記憶體配置。
    let ok = unsafe { DwmFlush().is_ok() };
    if !ok {
        let _ = wait_for_ui_event(8);
    }
}

/// 非阻塞排空目前執行緒待處理的 Win32 視窗訊息；若收到 `WM_QUIT` 回傳 `false`。
///
/// 若在本次排空中收到 `expected_custom_msg`（例如 `WM_APP_TELEMETRY`），將設定 `received_custom = true`。
#[must_use]
pub fn pump_pending_messages(expected_custom_msg: u32, received_custom: &mut bool) -> bool {
    let mut msg = MSG::default();
    // SAFETY: 標準單執行緒 Win32 訊息排空迴圈。
    unsafe {
        while PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return false;
            }
            if msg.message == expected_custom_msg {
                *received_custom = true;
            }
            let _ = TranslateMessage(&raw const msg);
            let _ = DispatchMessageW(&raw const msg);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_cpu_time_counts_work_but_not_waiting() {
        let before = thread_cpu_time().expect("cpu time");
        let used = || thread_cpu_time().expect("cpu time").saturating_sub(before);
        thread::sleep(std::time::Duration::from_millis(200));
        let waited = used();
        assert!(waited < std::time::Duration::from_millis(50), "{waited:?}");
        let mut n = 0u64;
        let started = std::time::Instant::now();
        while used() < std::time::Duration::from_millis(60) {
            n = std::hint::black_box(n.wrapping_add(1));
            assert!(started.elapsed().as_secs() < 30, "{n}");
        }
    }

    #[test]
    fn perf_sample_reads_the_current_process() {
        let sample = PerfProcessSample::capture();
        assert!(sample.private_bytes > 0);
        assert!(sample.peak_private_bytes >= sample.private_bytes);
        assert!(sample.thread_count >= 1, "至少有測試執行緒本身");
        assert!(sample.handle_count > 0);
    }

    #[test]
    fn relay_forwards_items_in_order_and_ends_with_the_senders() {
        let (tx, rx) = mpsc::channel::<u32>();
        let relayed = spawn_waking_relay(rx);
        for i in 0..5 {
            tx.send(i).expect("send");
        }
        drop(tx);
        let got: Vec<u32> = relayed.iter().collect();
        assert_eq!(got, vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn zero_timeout_wait_counts_as_a_timeout_or_message() {
        let (t0, m0) = ui_wait_counts();
        let _ = wait_for_ui_event(0);
        let (t1, m1) = ui_wait_counts();
        assert_eq!((t1 - t0) + (m1 - m0), 1);
    }
}
