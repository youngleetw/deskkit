//! 系統狀態指令（鎖定畫面、睡眠／喚醒、電源與裝置變動）的共用處理。
//!
//! 主迴圈每一輪、以及管理中心開啟期間的每個背景影格（`ManagerHostEvent::DesktopTick`）都經由
//! `tray_commands` 呼叫 [`apply_lifecycle_command`]：管理中心開著時鎖定畫面，小工具與遙測一樣會
//! 立即暫停，不必等管理中心關閉。

#![forbid(unsafe_code)]

use deskkit_desktop::TrayCommand;
use deskkit_telemetry::TelemetryWorker;

use crate::{ActiveWidget, wake_all_widgets};

/// 結束指令的來源（`FP-24`：只有使用者主動結束才會在結束時安裝已下載的更新）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitSource {
    /// 使用者從系統匣選單按「結束」
    User,
    /// 安裝／移除腳本的 `--quit`，或 Windows 登出／關機
    Maintenance,
}

/// 這個指令是否要求結束，以及來源。
#[must_use]
pub const fn quit_source(cmd: TrayCommand) -> Option<QuitSource> {
    match cmd {
        TrayCommand::Quit => Some(QuitSource::User),
        TrayCommand::QuitForMaintenance => Some(QuitSource::Maintenance),
        _ => None,
    }
}

/// 結束時是否可以交給更新程式安裝已下載的更新：只有使用者主動結束。
#[must_use]
pub const fn quit_may_install_update(source: QuitSource) -> bool {
    matches!(source, QuitSource::User)
}

/// 影響「是否暫停」的四個狀態。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct PauseFlags {
    /// 使用者暫時隱藏全部小工具
    pub hidden_all: bool,
    /// 畫面已鎖定
    pub session_locked: bool,
    /// 系統睡眠中
    pub power_suspended: bool,
    /// 全螢幕程式執行中（`SHQueryUserNotificationState`）
    pub fullscreen: bool,
}

impl PauseFlags {
    /// 背景遙測是否應暫停（四種暫停原因任一成立）。
    #[must_use]
    pub const fn telemetry_suspended(self) -> bool {
        self.hidden_all || self.session_locked || self.power_suspended || self.fullscreen
    }
}

/// 跟著 Windows 省電模式（`SC-20`）：採集降為每 3 秒、不播裝飾動畫。與桌面上有哪些卡片無關。
pub fn follow_battery_saver(worker: &TelemetryWorker, on: bool) {
    if worker.power_saver_mode() != on {
        tracing::info!(on, "Windows 省電模式");
    }
    worker.set_power_saver_mode(on);
    update_plain_motion(worker);
}

/// 省電模式或遠端桌面中不播裝飾動畫。
pub fn update_plain_motion(worker: &TelemetryWorker) {
    deskkit_common::system_prefs::set_plain_motion(
        worker.power_saver_mode() || deskkit_desktop::is_remote_session(),
    );
}

/// 指令要對小工具與遙測做的事（純邏輯結果，便於測試）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleEffect {
    /// 通知每個小工具 `on-suspend`
    SuspendWidgets,
    /// 通知每個小工具 `on-resume`、立即喚醒並刷新遙測
    ResumeWidgets,
    /// 自睡眠喚醒：重建遙測執行緒（PDH／網路控制代碼）後通知 `on-resume` 並喚醒
    RebuildTelemetryAndResume,
    /// 系統時間被調整：小工具立即喚醒重新對時，並刷新遙測
    WakeAndRefresh,
    /// 只要求遙測立即刷新
    RefreshTelemetry,
}

/// 更新暫停狀態並決定要做的事；不是系統狀態指令時回傳 `None`。
#[must_use]
pub fn lifecycle_effect(cmd: TrayCommand, flags: &mut PauseFlags) -> Option<LifecycleEffect> {
    match cmd {
        TrayCommand::SessionLocked(locked) => {
            flags.session_locked = locked;
            Some(if locked {
                LifecycleEffect::SuspendWidgets
            } else {
                LifecycleEffect::ResumeWidgets
            })
        }
        TrayCommand::PowerSuspended => {
            flags.power_suspended = true;
            Some(LifecycleEffect::SuspendWidgets)
        }
        TrayCommand::PowerResumed => {
            flags.power_suspended = false;
            Some(LifecycleEffect::RebuildTelemetryAndResume)
        }
        TrayCommand::SystemTimeChanged => Some(LifecycleEffect::WakeAndRefresh),
        TrayCommand::PowerStatusChanged | TrayCommand::DevicesChanged => {
            Some(LifecycleEffect::RefreshTelemetry)
        }
        _ => None,
    }
}

/// 執行系統狀態指令所需的宿主狀態。
pub struct LifecycleTargets<'a> {
    /// 桌面上的小工具
    pub widgets: &'a mut Vec<ActiveWidget>,
    /// 背景遙測執行緒（喚醒時可能重建）
    pub worker: &'a mut TelemetryWorker,
    /// 使用者暫時隱藏全部小工具
    pub hidden_all: bool,
    /// 畫面已鎖定
    pub session_locked: &'a mut bool,
    /// 系統睡眠中
    pub power_suspended: &'a mut bool,
    /// 全螢幕暫停中（解除鎖定或喚醒時若仍在全螢幕，遙測維持暫停）
    pub fullscreen: bool,
}

/// 兩個迴圈共用：處理一個系統狀態指令。回傳 `false` 表示這不是系統狀態指令（呼叫端自行處理）。
pub fn apply_lifecycle_command(cmd: TrayCommand, t: &mut LifecycleTargets<'_>) -> bool {
    let mut flags = PauseFlags {
        hidden_all: t.hidden_all,
        session_locked: *t.session_locked,
        power_suspended: *t.power_suspended,
        fullscreen: t.fullscreen,
    };
    let Some(effect) = lifecycle_effect(cmd, &mut flags) else {
        return false;
    };
    *t.session_locked = flags.session_locked;
    *t.power_suspended = flags.power_suspended;
    match effect {
        LifecycleEffect::SuspendWidgets => {
            // 鎖定或睡眠前寫出延後中的佈局與設定（`FP-14`）
            let _ = crate::persist::flush_all();
            t.worker.set_suspended(flags.telemetry_suspended());
            for w in t.widgets.iter_mut() {
                w.sandbox.on_suspend();
            }
        }
        LifecycleEffect::ResumeWidgets => {
            t.worker.set_suspended(flags.telemetry_suspended());
            for w in t.widgets.iter_mut() {
                w.sandbox.on_resume();
            }
            wake_all_widgets(t.widgets);
            t.worker.trigger_refresh();
        }
        LifecycleEffect::RebuildTelemetryAndResume => {
            // SC-22：系統自睡眠/休眠喚醒後，在同一條遙測執行緒上就地重建 PDH/網路控制代碼
            t.worker.rebuild_provider();
            t.worker.set_suspended(flags.telemetry_suspended());
            for w in t.widgets.iter_mut() {
                w.sandbox.on_resume();
            }
            wake_all_widgets(t.widgets);
        }
        LifecycleEffect::WakeAndRefresh => {
            wake_all_widgets(t.widgets);
            t.worker.trigger_refresh();
        }
        LifecycleEffect::RefreshTelemetry => t.worker.trigger_refresh(),
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_explicit_user_quit_installs_a_pending_update() {
        use deskkit_desktop::{ExitSignal, exit_signal_response};
        assert_eq!(quit_source(TrayCommand::Quit), Some(QuitSource::User));
        assert!(quit_may_install_update(QuitSource::User));
        // 登出／關機與腳本的 --quit 都不交給更新程式
        for signal in [ExitSignal::SessionEnded, ExitSignal::QuitRequested] {
            let (cmd, _) = exit_signal_response(signal);
            let source = cmd.and_then(quit_source);
            assert_eq!(source, Some(QuitSource::Maintenance), "{signal:?}");
            assert!(!source.is_some_and(quit_may_install_update));
        }
        // 登出詢問與取消不是結束
        for signal in [ExitSignal::SessionEnding, ExitSignal::SessionEndCanceled] {
            let (cmd, _) = exit_signal_response(signal);
            assert_eq!(cmd.and_then(quit_source), None);
        }
        assert_eq!(quit_source(TrayCommand::OpenManager), None);
    }

    #[test]
    fn battery_saver_does_not_depend_on_which_cards_are_shown() {
        use deskkit_telemetry::{TelemetryChannel, TelemetryWorkerConfig};
        let worker = TelemetryWorker::spawn(TelemetryWorkerConfig {
            channels: vec![TelemetryChannel::BatteryStatus],
            ..TelemetryWorkerConfig::default()
        });
        follow_battery_saver(&worker, true);
        assert!(worker.power_saver_mode());
        // 省電中移除最後一張電量卡片，之後才關閉省電模式：不會一直停在每 3 秒
        worker.set_channels(Vec::new());
        assert!(worker.power_saver_mode());
        follow_battery_saver(&worker, false);
        assert!(!worker.power_saver_mode());
    }

    #[test]
    fn locking_while_the_manager_is_open_pauses_at_once() {
        let mut flags = PauseFlags::default();
        assert_eq!(
            lifecycle_effect(TrayCommand::SessionLocked(true), &mut flags),
            Some(LifecycleEffect::SuspendWidgets)
        );
        assert!(flags.session_locked);
        assert!(flags.telemetry_suspended(), "鎖定後背景影格與遙測立即暫停");

        assert_eq!(
            lifecycle_effect(TrayCommand::SessionLocked(false), &mut flags),
            Some(LifecycleEffect::ResumeWidgets)
        );
        assert!(!flags.telemetry_suspended());
        // 解除鎖定時仍在全螢幕：遙測維持暫停
        flags.fullscreen = true;
        assert!(flags.telemetry_suspended());
    }

    #[test]
    fn a_changed_clock_wakes_widgets_and_telemetry_without_changing_the_pause() {
        let mut flags = PauseFlags {
            hidden_all: true,
            ..PauseFlags::default()
        };
        let before = flags;
        assert_eq!(
            lifecycle_effect(TrayCommand::SystemTimeChanged, &mut flags),
            Some(LifecycleEffect::WakeAndRefresh)
        );
        assert_eq!(flags, before);
    }

    #[test]
    fn sleep_and_wake_rebuild_telemetry_and_keep_hidden_state() {
        let mut flags = PauseFlags {
            hidden_all: true,
            ..PauseFlags::default()
        };
        assert_eq!(
            lifecycle_effect(TrayCommand::PowerSuspended, &mut flags),
            Some(LifecycleEffect::SuspendWidgets)
        );
        assert!(flags.power_suspended);
        assert_eq!(
            lifecycle_effect(TrayCommand::PowerResumed, &mut flags),
            Some(LifecycleEffect::RebuildTelemetryAndResume)
        );
        assert!(!flags.power_suspended);
        assert!(flags.telemetry_suspended(), "仍是隱藏狀態");
        assert_eq!(
            lifecycle_effect(TrayCommand::DevicesChanged, &mut flags),
            Some(LifecycleEffect::RefreshTelemetry)
        );
        assert_eq!(lifecycle_effect(TrayCommand::Quit, &mut flags), None);
        assert_eq!(
            lifecycle_effect(TrayCommand::SessionEnding, &mut flags),
            None
        );
    }
}
