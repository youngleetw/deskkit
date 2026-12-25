//! 系統匣指令中改變桌面的部分：主迴圈與管理中心開啟時的 `DesktopTick` 共用同一段處理，
//! 管理中心開著時「隱藏全部」「鎖定位置」「切換情境」等同樣立即生效。
//!
//! 只有五種指令不在這裡（[`handled_elsewhere`]）：結束與登出要先關閉管理中心，再由主迴圈寫入所有資料；
//! 安裝要求與「檢查更新」由管理中心自己查詢（它們有自己的頁面與待處理狀態）。
//!
//! 管理中心每次變更都送出整份狀態，這裡改了什麼由
//! [`ManagerLink`](crate::widget_menu_host::ManagerLink) 在它下一次送出之前交給它。

#![forbid(unsafe_code)]

use std::time::Instant;

use deskkit_common::ThemeMode;
use deskkit_desktop::{
    DropPreviewWindow, SystemTrayHost, TrayCommand, Win32Hwnd, compute_topology_fingerprint,
    locate_desktop_shell,
};
use deskkit_telemetry::TelemetryWorker;

use super::{
    BackdropTargets, CliOptions, PersistedLayout, QueuedStackOp, StackOps, StackToast,
    UNPLACED_RETRY_INTERVAL, USER_ACTION_ICON_QUERY_TIMEOUT, apply_backdrop_command, card_dialogs,
    crash_recovery, effective_theme, host_lifecycle, invalidate_all_widgets, merge_widget_notes,
    notifications, persist, persist_widget_positions, relayout_widgets_multi_monitor, save_status,
    scenes, smart_stack, stack_desktop, sync_all_widget_exclusions, theme_follows_system,
    usable_monitors, virtual_desktops, wake_after_pause,
};
use crate::smart_stack::DeskBefore;
use crate::widget_menu_host::ManagerRequest;

/// 不由 [`apply_desk_command`] 處理的指令。
pub(super) const fn handled_elsewhere(cmd: TrayCommand) -> bool {
    matches!(
        cmd,
        // 結束與登出：管理中心先關閉（`SystemTrayHost::has_pending_exit`），主迴圈再寫入所有資料
        TrayCommand::Quit
            | TrayCommand::QuitForMaintenance
            | TrayCommand::SessionEnding
            // 管理中心以 `PollInstallRequest`／`PollShowUpdates` 取走
            | TrayCommand::InstallRequest
            | TrayCommand::OpenUpdates
    )
}

/// 桌面的顯示狀態。
pub(super) struct DeskFlags<'a> {
    pub hidden_all: &'a mut bool,
    pub peeking: &'a mut bool,
    pub locked: &'a mut bool,
    pub theme: &'a mut ThemeMode,
    pub away: &'a mut host_lifecycle::Away,
    /// 全螢幕暫停中
    pub fullscreen: bool,
}

impl DeskFlags<'_> {
    const fn telemetry_suspended(&self) -> bool {
        *self.hidden_all || self.away.any() || self.fullscreen
    }
}

/// 系統匣指令會用到的宿主狀態。
pub(super) struct DeskTargets<'a> {
    pub desk: BackdropTargets<'a>,
    pub flags: DeskFlags<'a>,
    pub worker: &'a mut TelemetryWorker,
    pub stack_toast: &'a mut StackToast,
    pub stack_ops: &'a mut StackOps,
    pub scenes: &'a mut scenes::SceneHost,
    pub notifier: &'a mut notifications::Notifier,
    pub vd_guard: &'a mut virtual_desktops::VirtualDesktopGuard,
    pub desktop_owner: &'a mut Option<Win32Hwnd>,
    pub drop_preview: Option<&'a DropPreviewWindow>,
    pub dialogs: &'a mut card_dialogs::CardDialogs,
    /// 剛從小工具庫拖到桌面、等分身到位才顯示的小工具
    pub held: Option<&'a str>,
}

/// 只是開啟管理中心某一頁的指令要去哪裡；其他指令為 `None`。
fn manager_page(cmd: TrayCommand) -> Option<ManagerRequest> {
    match cmd {
        TrayCommand::OpenManager => Some(ManagerRequest::Open),
        TrayCommand::OpenScenes => Some(ManagerRequest::Settings(
            deskkit_render::MANAGER_FOCUS_SCENES.to_string(),
        )),
        _ => None,
    }
}

/// 處理一個系統匣指令；需要管理中心時回傳要求。[`handled_elsewhere`] 的指令不做事。
pub(super) fn apply_desk_command(
    cmd: TrayCommand,
    t: &mut DeskTargets<'_>,
) -> Option<ManagerRequest> {
    match cmd {
        TrayCommand::OpenManager | TrayCommand::OpenScenes => return manager_page(cmd),
        TrayCommand::ToggleHideAll => toggle_hide_all(t),
        TrayCommand::TogglePeek => toggle_peek(t),
        TrayCommand::ToggleLockLayout => {
            *t.flags.locked = !*t.flags.locked;
            for w in t.desk.widgets.iter_mut() {
                w.window.set_locked(*t.flags.locked);
            }
            t.desk.persisted.locked = *t.flags.locked;
            save_layout(t);
        }
        TrayCommand::SetTheme(theme) => {
            t.desk.persisted.theme = theme;
            t.desk.persisted.theme_follows_system = false;
            follow_theme(t, true);
            save_layout(t);
        }
        TrayCommand::SetThemeAuto => {
            t.desk.persisted.theme_follows_system = true;
            follow_theme(t, true);
            save_layout(t);
        }
        // 系統匣「復原…」（`FP-95`）：選單開啟時的操作識別，與提示上的「復原」相同的路徑
        // （`take_undo` 檢查操作識別；選單開著時已失效則說明「無法復原」）
        TrayCommand::UndoStackOp(op_id) => {
            if !*t.flags.locked {
                t.stack_ops.push(QueuedStackOp::Undo(op_id));
            }
        }
        TrayCommand::ResetLayout => reset_layout(t),
        TrayCommand::DisplayTopologyChanged
        | TrayCommand::WallpaperChanged
        | TrayCommand::DesktopKeyChanged => apply_backdrop_command(cmd, &mut t.desk),
        TrayCommand::ExplorerRestarted => reattach_to_desktop(t),
        TrayCommand::SystemSettingsChanged => {
            // 強調色、動畫效果與文字大小（`FP-23`）：更新共用快取，動畫與落點框下次使用時即生效
            deskkit_desktop::refresh_system_prefs();
            t.desk.sync.follow_transparency(t.desk.widgets);
            t.stack_toast.toast.refresh_system_colors();
            // 系統深淺色（ImmersiveColorSet）或高對比改變：跟隨系統時即時切換
            follow_theme(t, false);
        }
        TrayCommand::SessionLocked(_)
        | TrayCommand::PowerSuspended
        | TrayCommand::PowerResumed { .. }
        | TrayCommand::DisplayOn(_)
        | TrayCommand::SessionConnected(_)
        | TrayCommand::PowerStatusChanged
        | TrayCommand::SystemTimeChanged
        | TrayCommand::DevicesChanged => {
            host_lifecycle::apply_lifecycle_command(cmd, &mut lifecycle_targets(t));
        }
        TrayCommand::BatterySaverChanged(on) => {
            host_lifecycle::follow_battery_saver(t.worker, on);
        }
        TrayCommand::SwitchScene(index) => t.scenes.request_switch_index(usize::from(index)),
        TrayCommand::SaveSceneFromDesktop => t.dialogs.ask_scene_name(
            t.scenes.default_new_name(),
            &t.scenes.names(),
            *t.flags.theme,
        ),
        TrayCommand::NotificationClicked(token) => t.notifier.tray_clicked(token),
        TrayCommand::SessionEndCanceled => {
            tracing::info!("登出或關機已取消：繼續執行");
            crash_recovery::mark_session_resumed();
        }
        TrayCommand::Quit
        | TrayCommand::QuitForMaintenance
        | TrayCommand::SessionEnding
        | TrayCommand::InstallRequest
        | TrayCommand::OpenUpdates => {}
    }
    None
}

fn lifecycle_targets<'a>(t: &'a mut DeskTargets<'_>) -> host_lifecycle::LifecycleTargets<'a> {
    host_lifecycle::LifecycleTargets {
        widgets: t.desk.widgets,
        worker: t.worker,
        hidden_all: *t.flags.hidden_all,
        away: t.flags.away,
        fullscreen: t.flags.fullscreen,
    }
}

/// 每次醒來時確認使用者是不是已經回來，見 [`host_lifecycle::Away::recheck`]；平常沒有成本。
pub(super) fn recheck_presence(t: &mut DeskTargets<'_>) {
    host_lifecycle::recheck_presence(&mut lifecycle_targets(t));
}

fn save_layout(t: &DeskTargets<'_>) {
    save_status::check_layout(persist::save_layout_debounced(
        t.desk.layout_path,
        t.desk.persisted,
    ));
}

/// 依設定與系統決定目前的主題；`always` 時主題沒變也重繪。
fn follow_theme(t: &mut DeskTargets<'_>, always: bool) {
    let next = effective_theme(t.desk.opts, t.desk.persisted);
    if always || next != *t.flags.theme {
        *t.flags.theme = next;
        invalidate_all_widgets(t.desk.widgets);
    }
}

/// 顯示全部卡片（還在等分身到位的除外）並恢復更新。
fn show_all(t: &mut DeskTargets<'_>) {
    for w in t.desk.widgets.iter() {
        if t.held != Some(w.id()) {
            w.window.show_no_activate();
        }
    }
    t.worker.set_suspended(t.flags.telemetry_suspended());
    wake_after_pause(t.desk.widgets);
    t.worker.trigger_refresh();
}

fn toggle_hide_all(t: &mut DeskTargets<'_>) {
    *t.flags.hidden_all = !*t.flags.hidden_all;
    if !*t.flags.hidden_all {
        show_all(t);
        return;
    }
    // 隱藏全部時提示立即收起（不等淡出）
    t.stack_toast.toast.hide();
    if std::mem::take(t.flags.peeking) {
        t.stack_toast.set_peeking(false);
        for w in t.desk.widgets.iter_mut() {
            w.window.set_peek_topmost(false);
        }
    }
    for w in t.desk.widgets.iter() {
        w.window.hide();
    }
    t.worker.set_suspended(true);
}

fn toggle_peek(t: &mut DeskTargets<'_>) {
    if std::mem::take(t.flags.hidden_all) {
        show_all(t);
    }
    let peeking = !*t.flags.peeking;
    *t.flags.peeking = peeking;
    t.stack_toast.set_peeking(peeking);
    for w in t.desk.widgets.iter_mut() {
        w.window.set_peek_topmost(peeking);
        if peeking && w.animator.set_sonoma_faded(false) {
            w.dirty = true;
        }
    }
}

fn reset_layout(t: &mut DeskTargets<'_>) {
    let d = &mut t.desk;
    *d.monitors = usable_monitors();
    *d.monitor_fp = compute_topology_fingerprint(d.monitors);
    let before = smart_stack::snapshot_rearrange(
        DeskBefore {
            monitor_fp: d.monitor_fp.clone(),
            cards: stack_desktop::card_spots(d.widgets),
            placements: d
                .persisted
                .monitor_layouts
                .get(d.monitor_fp.as_str())
                .cloned()
                .unwrap_or_default(),
        },
        &d.persisted.smart_stacks,
    );
    *d.desktop_icons = d
        .icon_watcher
        .refresh_blocking(USER_ACTION_ICON_QUERY_TIMEOUT)
        .0;
    let evicted = relayout_widgets_multi_monitor(d.gpu, d.widgets, d.monitors, d.desktop_icons);
    merge_widget_notes(d.widget_notes, evicted, d.widgets, d.active_specs);
    // 下一輪主迴圈立即為尚未顯示的小工具重新找空位
    *d.last_unplaced_retry = Instant::now()
        .checked_sub(UNPLACED_RETRY_INTERVAL)
        .unwrap_or_else(Instant::now);
    sync_all_widget_exclusions(d.widgets, d.desktop_icons);
    // 重新排列是全新開始：暫時不在桌面上的小工具（安全模式暫停等）不保留舊位置，
    // 之後載入時與其他小工具一起找空位
    d.persisted.monitor_layouts.remove(d.monitor_fp.as_str());
    persist_widget_positions(
        d.layout_path,
        d.persisted,
        d.monitor_fp,
        d.widgets,
        d.monitors,
    );
    stack_desktop::notify_rearranged(d.widgets, t.stack_ops, before);
}

/// `explorer.exe` 重新啟動：把卡片掛到新的桌面宿主。
fn reattach_to_desktop(t: &mut DeskTargets<'_>) {
    // Peek 中重新掛上會把卡片放回底層：交給虛擬桌面檢查在 Peek 結束後處理
    if *t.flags.peeking {
        t.vd_guard.request_check();
        return;
    }
    let Ok(shell) = locate_desktop_shell() else {
        // 桌面宿主還沒建好：交給虛擬桌面檢查依退避重試
        t.vd_guard.request_check();
        return;
    };
    let owner = shell.def_view_host;
    if let Some(preview) = t.drop_preview {
        preview.attach_desktop_owner(owner);
    }
    for w in t.desk.widgets.iter() {
        w.window.reattach_desktop_owner(owner);
    }
    t.stack_toast.toast.reattach_owner(owner);
    *t.desktop_owner = Some(owner);
}

/// 系統匣選單的勾選狀態、情境清單，以及從系統匣操作情境的結果。
pub(super) fn sync_tray_menu(
    tray: &mut SystemTrayHost,
    (opts, persisted): (&CliOptions, &PersistedLayout),
    (hidden_all, peeking, locked): (bool, bool, bool),
    theme: ThemeMode,
    scenes: &mut scenes::SceneHost,
    scene_rev: &mut u64,
) {
    tray.set_theme_follows_system(theme_follows_system(opts, persisted));
    tray.sync_menu_state(hidden_all, peeking, locked, theme);
    if *scene_rev != scenes.revision() {
        *scene_rev = scenes.revision();
        let (names, active) = scenes.tray_items();
        tray.set_scenes(&names, active);
    }
    // 從系統匣儲存或切換情境的結果（管理中心沒開時看不到橫幅）
    if let Some(body) = scenes.take_tray_notice() {
        let _ = tray.show_notification(deskkit_common::ui_copy::SCENES_TITLE, &body);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managing_scenes_opens_the_page_that_shows_them() {
        assert_eq!(
            manager_page(TrayCommand::OpenScenes),
            Some(ManagerRequest::Settings(
                deskkit_render::MANAGER_FOCUS_SCENES.to_string()
            ))
        );
        assert_eq!(
            manager_page(TrayCommand::OpenManager),
            Some(ManagerRequest::Open)
        );
        assert_eq!(manager_page(TrayCommand::ResetLayout), None);
    }

    #[test]
    fn only_exits_and_the_managers_own_pages_are_left_in_the_queue() {
        use TrayCommand as T;
        let applied = [
            T::OpenManager,
            T::ToggleHideAll,
            T::TogglePeek,
            T::ToggleLockLayout,
            T::SetTheme(ThemeMode::Dark),
            T::SetThemeAuto,
            T::ResetLayout,
            T::UndoStackOp(1),
            T::DisplayTopologyChanged,
            T::ExplorerRestarted,
            T::WallpaperChanged,
            T::DesktopKeyChanged,
            T::SystemSettingsChanged,
            T::SessionLocked(true),
            T::PowerSuspended,
            T::PowerResumed { user: false },
            T::PowerStatusChanged,
            T::BatterySaverChanged(true),
            T::DisplayOn(false),
            T::SessionConnected(false),
            T::SystemTimeChanged,
            T::DevicesChanged,
            T::SessionEndCanceled,
            T::NotificationClicked(1),
            T::SwitchScene(0),
            T::SaveSceneFromDesktop,
            T::OpenScenes,
        ];
        for cmd in applied {
            assert!(!handled_elsewhere(cmd), "{cmd:?}");
        }
        for cmd in [
            T::Quit,
            T::QuitForMaintenance,
            T::SessionEnding,
            T::InstallRequest,
            T::OpenUpdates,
        ] {
            assert!(handled_elsewhere(cmd), "{cmd:?}");
        }
    }
}
