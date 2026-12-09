//! Win32 UI 執行緒訊息迴圈輔助與本機效能指標量測（`Private Bytes`、`Working Set`、CPU 時間、Handle/GDI/USER 物件數）。

#![allow(unsafe_code)]

use windows::Win32::Foundation::FILETIME;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources, GetProcessHandleCount,
    GetProcessTimes,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
    TranslateMessage, WM_QUIT,
};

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
        let mut out = Self::default();
        // SAFETY: 所有 Win32 行程查詢 API 皆傳入已零初始化之有效結構指標與大小。
        unsafe {
            let process = GetCurrentProcess();

            let mut mem = PROCESS_MEMORY_COUNTERS_EX {
                cb: u32::try_from(std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>()).unwrap_or(0),
                ..Default::default()
            };
            if K32GetProcessMemoryInfo(process, (&raw mut mem).cast(), mem.cb).as_bool() {
                out.private_bytes = u64::try_from(mem.PrivateUsage).unwrap_or(0);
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
                let total_100ns = filetime_to_u64(kernel).saturating_add(filetime_to_u64(user));
                out.cpu_time_us = total_100ns / 10;
            }

            let mut handles = 0u32;
            if GetProcessHandleCount(process, &raw mut handles).is_ok() {
                out.handle_count = handles;
            }

            out.gdi_objects = GetGuiResources(process, GR_GDIOBJECTS);
            out.user_objects = GetGuiResources(process, GR_USEROBJECTS);
        }
        out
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

const fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// 事件驅動阻塞等候下一則 Win32 視窗/遙測訊息或逾時（零忙等，確保待機 0% UI 執行緒 CPU 喚醒）。
pub fn wait_for_ui_event(timeout_ms: u32) {
    // SAFETY: 傳入空事件陣列與 `QS_ALLINPUT` 等候任何視窗訊息、`PostMessageW` 或逾時。
    unsafe {
        let _ = MsgWaitForMultipleObjects(None, false, timeout_ms, QS_ALLINPUT);
    }
}

/// 僅於主動動畫／彈簧滑移期間鎖定 Windows DWM VSync（60/120/144Hz 零抖動垂直同步），
/// 若無 DWM 合成環境則自動退回 8ms 事件等待。
pub fn wait_for_dwm_vsync() {
    // SAFETY: `DwmFlush` 為標準免參數 DWM 垂直同步等待 API，零記憶體配置。
    let ok = unsafe { DwmFlush().is_ok() };
    if !ok {
        wait_for_ui_event(8);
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
