//! Windows 11 桌面宿主層（Win32 / DWM / 多螢幕 / DPI v2 / 單螢幕全螢幕偵測 / 圓角透明點擊透傳）。
//!
//! 本 crate 是少數允許使用 `unsafe` 呼叫 Win32 API 的邊界模組；
//! 所有 `unsafe` 區塊必須撰寫 `// SAFETY:` 註解並以安全型別對外封裝。

pub mod actions;
pub(crate) mod app_icon;
pub mod autostart;
pub mod desktop_icon_events;
pub mod desktop_icons;
pub mod dpapi;
pub mod drop_preview;
pub mod gallery_drag;
pub mod game_check;
pub mod ghost_window;
pub mod grid;
pub mod health_monitor;
pub mod host;
pub mod lan;
pub mod launcher_shell;
pub mod layout_bundle;
pub mod layout_store;
pub mod monitors;
pub mod occlusion;
pub(crate) mod popup_menu;
pub mod power_notice;
pub mod presence;
pub mod quick_controls;
pub mod runtime_loop;
pub mod scene_store;
pub mod single_instance;
pub mod system_toast;
pub mod toast_window;
pub mod tray;
pub mod uia;
pub(crate) mod undo_key;
pub mod virtual_desktop;
pub mod widget_menu;
pub mod window;
pub mod window_cover;

use thiserror::Error;

pub use actions::{
    free_disk_bytes, lock_workstation, open_folder_in_explorer, open_safe_external_uri,
    open_task_manager, open_windows_notification_settings, open_windows_startup_settings,
    pick_folder_dialog_owned, pick_font_file_dialog, pick_launch_target_dialog,
    pick_package_file_dialog, pick_package_folder_dialog_owned, show_error_dialog,
    write_clipboard_text,
};
pub use autostart::{
    AutostartState, RegistryValueLocation, StartupApproval, is_system_light_theme, query_autostart,
    query_startup_approval, set_autostart,
};
pub use desktop_icons::{
    DesktopIconLayout, DesktopIconWatcher, enumerate_desktop_icon_rects, icon_query_stats,
    query_desktop_icon_layout,
};
pub use dpapi::WindowsDpapiCipher;
pub use drop_preview::{DropPreviewWindow, stack_drop_preview_bgra};
pub use gallery_drag::{
    CancelReason, DRAG_THRESHOLD_DIP, DragCommand, DragEnv, DragEvent, DragItem, DropResult,
    DropState, GalleryDrag, GrabPoint, MANAGER_DRAG_OPACITY, exceeds_drag_threshold,
};
pub use game_check::GameCheck;
pub use ghost_window::{GhostPicture, GhostWindow, apply_window_command};
pub use grid::{GridConfig, RectI32};
pub use health_monitor::{
    HealthStatus, ProcessHealthLimits, ProcessHealthSnapshot, evaluate_process_health,
    install_crash_diagnostics_hook, install_unhandled_exception_filter,
    register_application_restart, sample_process_health, set_session_marker,
    unregister_application_restart,
};
pub use host::{
    DesktopShellHandles, attach_parent_console, client_area_animations_enabled,
    enable_per_monitor_dpi_v2, is_remote_session, is_standalone_console, is_system_high_contrast,
    locate_desktop_shell, primary_monitor_work_area, query_windows_build_number, read_system_prefs,
    refresh_system_prefs,
};
pub use lan::{LanNetwork, lan_networks};
pub use launcher_shell::{
    IconPixels, IconSource, LaunchPolicy, VettedLaunch, current_thread_id, icon_pixels,
    launch_vetted, resolve_and_vet, wake_thread,
};
pub use layout_store::{
    LAYOUT_SCHEMA_VERSION, PersistedLayout, RemovedInstances, SmartStackGroup, WidgetPlacement,
    default_layout_path, load_layout, load_layout_checked, refresh_backups_after_migration,
    resolve_effective_theme, save_layout_atomic, serialize_layout, write_layout_bytes,
};
pub use monitors::{
    MonitorDescriptor, compute_topology_fingerprint, enumerate_monitors, find_monitor_for_rect,
    format_topology_summary,
};
pub use occlusion::{
    ForegroundCover, MonitorId, PauseReason, foreground_cover, foreground_place,
    is_desktop_foreground, is_monitor_covered_by_fullscreen, monitor_id_for_window,
    query_desktop_pause_state, query_fullscreen_pause_state,
};
pub use power_notice::is_battery_saver_on;
pub use presence::{last_input_tick, session_is_active};
pub use runtime_loop::{
    ForegroundWakeHook, PerfProcessSample, ProcessMetricsSnapshot, foreground_event_count,
    pump_pending_messages, register_ui_thread, spawn_waking_relay, thread_cpu_time, ui_vsync_count,
    ui_wait_counts, uptime_ms, wait_for_dwm_vsync, wait_for_ui_event, wake_ui_thread,
};
pub use single_instance::{
    InstanceClaim, SINGLE_INSTANCE_MUTEX_NAME, SingleInstanceGuard, claim_single_instance,
    instance_exists, notify_running_instance, notify_running_instance_install,
    request_running_instance_quit, wait_for_instance_exit,
};
pub use system_toast::{DESKKIT_AUMID, SystemToast, ToastAvailability, ToastRequest, ToastSetting};
pub use toast_window::{ToastPointerRelease, ToastShape, ToastWindow};
pub use tray::{
    ExitSignal, MANAGER_WINDOW_CLASS_NAME, SystemTrayHost, TrayCommand, exit_signal_response,
};
pub use uia::{AccessibleButton, accessible_button_name, build_accessible_summary};
pub use virtual_desktop::{
    ForegroundWatch, GateDecision, GuardAction, LocateBackoff, PAUSE_REQUERY_MS, PAUSE_SAFETY_MS,
    SWITCH_DEBOUNCE_MS, gate, log_due, owner_is_live, pause_query_due, plan_guard_action,
    window_is_view_candidate,
};
pub use widget_menu::{
    OpenWidgetMenu, WidgetMenuCommand, WidgetMenuEntry, WidgetMenuPoll, WidgetMenuSetting,
    WidgetMenuSpec, build_widget_menu_entries, open_widget_context_menu,
};
pub use window::{
    BackdropMode, DragZOrderOp, PendingResize, WidgetWindow, WidgetWindowConfig,
    plan_drag_end_z_order, plan_drag_start_z_order,
};
pub use windows::Win32::Foundation::HWND as Win32Hwnd;

/// 偵測到的 Windows 桌面宿主架構類型（依實際視窗階層判定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopHostFlavor {
    /// `SHELLDLL_DefView` 位於頂層 `WorkerW` 之下（Win11 22H2–23H2 常見階層）
    LegacyWorkerW,
    /// `SHELLDLL_DefView` 直接位於 `Progman` 之下（Win11 24H2+ Raised Desktop 階層）
    Win11RaisedDesktop,
}

/// 桌面宿主模組錯誤型別。
#[derive(Debug, Error)]
pub enum DesktopError {
    /// 找不到桌面宿主視窗 (`Progman` / `SHELLDLL_DefView`)
    #[error("unable to locate Windows desktop shell host window")]
    DesktopHostNotFound,
    /// 建立小工具 Win32 視窗失敗（回傳空控制代碼）
    #[error("failed to create desktop widget window")]
    WindowCreationFailed,
    /// Win32 API 呼叫失敗
    #[error("Win32 API call failed: {0}")]
    Win32(#[from] windows::core::Error),
}

/// 依據 Windows Build 版本提供診斷性桌面宿主推斷（實際掛載仍以視窗階層偵測為準）。
#[must_use]
#[allow(dead_code)]
pub(crate) const fn detect_flavor_from_build(build_number: u32) -> DesktopHostFlavor {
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
    }
}
