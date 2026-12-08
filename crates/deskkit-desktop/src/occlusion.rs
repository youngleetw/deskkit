//! 全螢幕遊戲、簡報與系統忙碌休眠偵測（確保遊戲與全螢幕播放時 0% 干擾）。

#![allow(unsafe_code)]

use windows::Win32::UI::Shell::{
    QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};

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

/// 查詢目前 Windows 前景是否處於全螢幕遊戲或簡報狀態。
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
