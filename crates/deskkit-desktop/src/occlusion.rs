//! 單螢幕獨立全螢幕休眠偵測（`MonitorFromWindow` + `GetMonitorInfoW` + `SHQueryUserNotificationState`）。
//!
//! 確保主螢幕玩全螢幕遊戲時僅暫停主螢幕上的小工具，副螢幕小工具不受無謂凍結。

#![allow(unsafe_code)]

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::UI::Shell::{
    QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowRect, IsWindowVisible,
};

/// 螢幕識別代碼（封裝 Win32 `HMONITOR` 數值，供單螢幕獨立休眠追蹤）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MonitorId(pub isize);

/// 系統前景專注/休眠狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseReason {
    /// 正常桌面環境，可正常更新
    Active,
    /// 偵測到全螢幕 Direct3D 遊戲
    FullscreenGame,
    /// 偵測到全螢幕簡報或全螢幕影片播放
    PresentationOrBusy,
}

impl PauseReason {
    /// 是否應暫停渲染與非必要遙測採集。
    #[must_use]
    pub const fn should_suspend(self) -> bool {
        !matches!(self, Self::Active)
    }
}

/// 查詢指定視窗所在之螢幕識別碼。
#[must_use]
pub fn monitor_id_for_window(hwnd: HWND) -> MonitorId {
    // SAFETY: `MonitorFromWindow` 為唯讀標準 GDI 查詢。
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    MonitorId(hmon.0 as isize)
}

/// 查詢目前 Windows 全域前景是否處於全螢幕遊戲或簡報狀態。
#[must_use]
pub fn query_fullscreen_pause_state() -> PauseReason {
    // SAFETY: `SHQueryUserNotificationState` 為唯讀標準 Shell API，無額外狀態副作用。
    unsafe {
        match SHQueryUserNotificationState() {
            Ok(state) if state == QUNS_RUNNING_D3D_FULL_SCREEN => PauseReason::FullscreenGame,
            Ok(state) if state == QUNS_BUSY || state == QUNS_PRESENTATION_MODE => {
                PauseReason::PresentationOrBusy
            }
            _ => PauseReason::Active,
        }
    }
}

/// 判斷**指定螢幕**目前是否被全螢幕前景應用程式完全覆蓋（達成單螢幕獨立休眠）。
///
/// 忽略桌面宿主視窗（`Progman` / `WorkerW` / `Shell_TrayWnd`），避免桌布本身誤判為全螢幕程式。
#[must_use]
pub fn is_monitor_covered_by_fullscreen(target_monitor: MonitorId) -> bool {
    // SAFETY: 所有 Win32 視窗與螢幕查詢均傳入有效堆疊緩衝區與指標。
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || !IsWindowVisible(fg).as_bool() {
            return false;
        }

        // 排除桌面本身與工作列
        let mut class_buf = [0u16; 64];
        let len = GetClassNameW(fg, &mut class_buf);
        if len > 0 {
            let class_name =
                String::from_utf16_lossy(&class_buf[..usize::try_from(len).unwrap_or(0)]);
            if matches!(
                class_name.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return false;
            }
        }

        let fg_mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        if (fg_mon.0 as isize) != target_monitor.0 {
            return false;
        }

        let mut win_rect = RECT::default();
        if GetWindowRect(fg, &raw mut win_rect).is_err() {
            return false;
        }

        let mut mon_info = MONITORINFO {
            cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or(0),
            ..Default::default()
        };
        if !GetMonitorInfoW(fg_mon, &raw mut mon_info).as_bool() {
            return false;
        }

        let m = mon_info.rcMonitor;
        win_rect.left <= m.left
            && win_rect.top <= m.top
            && win_rect.right >= m.right
            && win_rect.bottom >= m.bottom
    }
}

/// 判斷目前前景焦點是否位於 Windows 桌面（或 DeskKit 自身介面），用於驅動 macOS Sonoma
/// 「前景視窗開啟時自動淡化／回到桌面平滑恢復」行為（對應 `P2-03` / `SC-16a`）。
#[must_use]
pub fn is_desktop_foreground() -> bool {
    // SAFETY: 唯讀查詢目前前景視窗類別名稱，絕不修改系統狀態。
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || !IsWindowVisible(fg).as_bool() {
            return true;
        }
        let mut class_buf = [0u16; 64];
        let len = GetClassNameW(fg, &mut class_buf);
        if len <= 0 {
            return true;
        }
        let class_name = String::from_utf16_lossy(&class_buf[..usize::try_from(len).unwrap_or(0)]);
        matches!(
            class_name.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "DeskKitWidgetWindowClass"
                | "DeskKitMacOSManagerWindowClass"
                | "DeskKitTrayControlWindowClass"
        )
    }
}
