//! Windows 桌面宿主層（Win32 / DWM / 多螢幕 / DPI v2 / `IFolderView`）。
//!
//! 本 crate 是少數允許使用 `unsafe` 呼叫 Win32 API 的邊界模組；
//! 所有 `unsafe` 區塊必須撰寫 `// SAFETY:` 註解並以安全型別對外封裝。

pub mod grid;
pub mod host;
pub mod occlusion;
pub mod window;

use thiserror::Error;

pub use grid::{GridConfig, RectI32};
pub use host::{
    DesktopShellHandles, enable_per_monitor_dpi_v2, locate_desktop_shell,
    query_windows_build_number,
};
pub use occlusion::{PauseReason, query_fullscreen_pause_state};
pub use window::{WidgetWindow, WidgetWindowConfig};

/// 偵測到的 Windows 桌面宿主架構類型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopHostFlavor {
    /// Windows 10 (1904x+) 與 Windows 11 21H2–23H2 傳統 Progman/WorkerW 階層
    LegacyWorkerW,
    /// Windows 11 24H2 (Build 26100+) 重構後桌面宿主階層
    Win11RaisedDesktop,
}

/// 桌面宿主模組錯誤型別。
#[derive(Debug, Error)]
pub enum DesktopError {
    /// 找不到桌面宿主視窗 (`Progman` / `SHELLDLL_DefView`)
    #[error("unable to locate Windows desktop shell host window")]
    DesktopHostNotFound,
    /// Win32 API 呼叫失敗
    #[error("Win32 API call failed: {0}")]
    Win32(#[from] windows::core::Error),
}

/// 依據 Windows Build 版本決定桌面宿主適配策略。
#[must_use]
pub const fn detect_flavor_from_build(build_number: u32) -> DesktopHostFlavor {
    if build_number >= 26100 {
        DesktopHostFlavor::Win11RaisedDesktop
    } else {
        DesktopHostFlavor::LegacyWorkerW
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_win11_24h2_and_later() {
        assert_eq!(
            detect_flavor_from_build(26100),
            DesktopHostFlavor::Win11RaisedDesktop
        );
        assert_eq!(
            detect_flavor_from_build(26300),
            DesktopHostFlavor::Win11RaisedDesktop
        );
        assert_eq!(
            detect_flavor_from_build(22631),
            DesktopHostFlavor::LegacyWorkerW
        );
        assert_eq!(
            detect_flavor_from_build(19045),
            DesktopHostFlavor::LegacyWorkerW
        );
    }
}
