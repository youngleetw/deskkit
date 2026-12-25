//! 單螢幕獨立全螢幕休眠偵測（`MonitorFromWindow` + `GetMonitorInfoW` + `SHQueryUserNotificationState`）。
//!
//! 確保主螢幕玩全螢幕遊戲時僅暫停主螢幕上的小工具，副螢幕小工具不受無謂凍結。

#![allow(unsafe_code)]

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::UI::Shell::{
    QUERY_USER_NOTIFICATION_STATE, QUNS_BUSY, QUNS_NOT_PRESENT, QUNS_PRESENTATION_MODE,
    QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowRect, IsIconic, IsWindowVisible,
    SPI_GETSCREENSAVERRUNNING, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::grid::RectI32;

/// 管理中心（舊版管理對話框）視窗類別：`w!` 註冊版本與字串版本成對，
/// 由下方測試保證兩者一致；[`classify_foreground`] 的前景判斷亦使用字串版本。
#[allow(dead_code)]
pub(crate) const MANAGER_WINDOW_CLASS: PCWSTR = w!("DeskKitManagerWindowClass");
pub(crate) const MANAGER_DIALOG_CLASS_NAME: &str = "DeskKitManagerWindowClass";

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
    /// 螢幕保護程式執行中（只由 [`query_desktop_pause_state`] 回報）
    ScreenSaver,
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
    classify_pause(notification_state(), || false)
}

/// 桌面是否該因全螢幕程式或螢幕保護程式暫停。通知仍以 [`query_fullscreen_pause_state`] 判斷，
/// 螢幕保護程式執行時照常送出。
#[must_use]
pub fn query_desktop_pause_state() -> PauseReason {
    classify_pause(notification_state(), is_screen_saver_running)
}

fn notification_state() -> Option<QUERY_USER_NOTIFICATION_STATE> {
    // SAFETY: `SHQueryUserNotificationState` 為唯讀標準 Shell API，無額外狀態副作用。
    unsafe { SHQueryUserNotificationState() }.ok()
}

fn classify_pause(
    state: Option<QUERY_USER_NOTIFICATION_STATE>,
    screen_saver: impl FnOnce() -> bool,
) -> PauseReason {
    match state {
        Some(QUNS_RUNNING_D3D_FULL_SCREEN) => PauseReason::FullscreenGame,
        Some(QUNS_BUSY | QUNS_PRESENTATION_MODE) => PauseReason::PresentationOrBusy,
        // 鎖定與切換使用者也是這個值，剛解除時可能還沒更新：再確認真的是螢幕保護程式
        Some(QUNS_NOT_PRESENT) if screen_saver() => PauseReason::ScreenSaver,
        _ => PauseReason::Active,
    }
}

fn is_screen_saver_running() -> bool {
    let mut running = BOOL::default();
    // SAFETY: 這個查詢把 `BOOL` 寫入有效的區域變數。
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETSCREENSAVERRUNNING,
            0,
            Some((&raw mut running).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && running.as_bool()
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

/// 前景視窗與它的位置。兩者都沒變時，全螢幕狀態幾乎不可能改變（按 F11 會改變大小）。
#[must_use]
pub fn foreground_place() -> (isize, RectI32) {
    let mut r = RECT::default();
    // SAFETY: 唯讀查詢，輸出參數為區域變數；失敗時維持全 0。
    let front = unsafe {
        let front = GetForegroundWindow();
        let _ = GetWindowRect(front, &raw mut r);
        front.0 as isize
    };
    (
        front,
        RectI32::new(r.left, r.top, r.right - r.left, r.bottom - r.top),
    )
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

/// 前景視窗與某個螢幕矩形的關係（桌面輕量提示據此決定是否顯示，`FP-69`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForegroundCover {
    /// 前景是桌面、工作列、DeskKit 的小工具，或其他程式的視窗沒有蓋到這個矩形
    Clear,
    /// 前景是 DeskKit 管理中心
    Manager,
    /// 其他程式的視窗蓋住（部分）這個矩形
    OtherApp,
}

/// 依前景視窗的類別與矩形分類（純函式，可測試）。`fg_rect` 為前景視窗的螢幕矩形。
#[must_use]
pub(crate) fn classify_foreground(
    class_name: &str,
    fg_rect: RectI32,
    target: RectI32,
) -> ForegroundCover {
    use crate::{drop_preview, toast_window, tray, window};
    // DeskKit 自己的介面在前景：管理中心與輸入框是使用者正在操作的視窗（提示不浮在上面）；
    // 卡片、提示、拖移落點預覽與系統匣控制視窗屬於桌面本身
    if class_name == tray::MANAGER_WINDOW_CLASS_NAME
        || class_name == MANAGER_DIALOG_CLASS_NAME
        || class_name == deskkit_common::SHEET_WINDOW_CLASS_NAME
    {
        return ForegroundCover::Manager;
    }
    let desktop_own = [
        window::WIDGET_WINDOW_CLASS_NAME,
        toast_window::TOAST_WINDOW_CLASS_NAME,
        drop_preview::DROP_PREVIEW_CLASS_NAME,
        tray::TRAY_WINDOW_CLASS_NAME,
    ];
    // Windows 桌面與工作列
    let shell = [
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
    ];
    if desktop_own.contains(&class_name) || shell.contains(&class_name) {
        ForegroundCover::Clear
    } else if fg_rect.intersects(target) {
        ForegroundCover::OtherApp
    } else {
        ForegroundCover::Clear
    }
}

/// 前景視窗是否蓋住 `target`（螢幕實體像素）：一次 `GetForegroundWindow` 加類別名稱與矩形查詢，
/// 呼叫端自行節流（提示每 250 ms 檢查一次）。最小化或隱藏的前景視窗不算。
#[must_use]
pub fn foreground_cover(target: RectI32) -> ForegroundCover {
    // SAFETY: 唯讀查詢前景視窗的類別、可見性與矩形，不修改系統狀態；緩衝區為區域變數。
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return ForegroundCover::Clear;
        }
        let mut class_buf = [0u16; 64];
        let len = GetClassNameW(fg, &mut class_buf);
        let class_name =
            String::from_utf16_lossy(&class_buf[..usize::try_from(len.max(0)).unwrap_or(0)]);
        let mut r = RECT::default();
        if GetWindowRect(fg, &raw mut r).is_err() {
            return ForegroundCover::Clear;
        }
        let fg_rect = RectI32::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
        classify_foreground(&class_name, fg_rect, target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_screen_saver_pauses_only_when_both_answers_agree() {
        let pause = |state, saver| classify_pause(Some(state), || saver);
        assert_eq!(pause(QUNS_NOT_PRESENT, true), PauseReason::ScreenSaver);
        // 剛解除鎖定時 Windows 可能還回報「不在場」：當作看得見
        assert_eq!(pause(QUNS_NOT_PRESENT, false), PauseReason::Active);
        assert_eq!(pause(QUNS_BUSY, false), PauseReason::PresentationOrBusy);
        assert_eq!(
            pause(QUNS_RUNNING_D3D_FULL_SCREEN, true),
            PauseReason::FullscreenGame,
            "遊戲中鬧鐘不響的判斷不受影響"
        );
        assert_eq!(classify_pause(None, || true), PauseReason::Active);
    }

    #[test]
    fn only_other_apps_over_the_card_cover_it() {
        let card = RectI32::new(100, 100, 200, 200);
        let over = RectI32::new(0, 0, 800, 600);
        let away = RectI32::new(1000, 0, 400, 400);
        assert_eq!(
            classify_foreground("Notepad", over, card),
            ForegroundCover::OtherApp
        );
        assert_eq!(
            classify_foreground("Notepad", away, card),
            ForegroundCover::Clear
        );
        assert_eq!(
            classify_foreground("WorkerW", over, card),
            ForegroundCover::Clear
        );
        assert_eq!(
            classify_foreground("DeskKitMacOSManagerWindowClass", away, card),
            ForegroundCover::Manager
        );
        assert_eq!(
            classify_foreground(deskkit_common::SHEET_WINDOW_CLASS_NAME, away, card),
            ForegroundCover::Manager
        );
        assert_eq!(
            classify_foreground("DeskKitDropPreviewClass", over, card),
            ForegroundCover::Clear
        );
    }

    #[test]
    fn exported_class_names_match_the_registered_classes() {
        use crate::{drop_preview, toast_window, tray, window};
        let pairs = [
            (
                window::WIDGET_WINDOW_CLASS,
                window::WIDGET_WINDOW_CLASS_NAME,
            ),
            (
                toast_window::TOAST_WINDOW_CLASS,
                toast_window::TOAST_WINDOW_CLASS_NAME,
            ),
            (tray::TRAY_WINDOW_CLASS, tray::TRAY_WINDOW_CLASS_NAME),
            (
                drop_preview::DROP_PREVIEW_CLASS,
                drop_preview::DROP_PREVIEW_CLASS_NAME,
            ),
            (MANAGER_WINDOW_CLASS, MANAGER_DIALOG_CLASS_NAME),
        ];
        for (registered, exported) in pairs {
            // SAFETY: `w!` 產生的常數字串以 NUL 結尾，於整個程式期間有效。
            let name = unsafe { registered.to_string() }.unwrap_or_default();
            assert_eq!(name, exported);
        }
    }
}
