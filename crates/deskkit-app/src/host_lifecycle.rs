//! 系統狀態指令（鎖定畫面、睡眠／喚醒、螢幕開關、工作階段連線、電源與裝置變動）的共用處理。
//!
//! 主迴圈每一輪、以及管理中心開啟期間的每個背景影格（`ManagerHostEvent::DesktopTick`）都經由
//! `tray_commands` 呼叫 [`apply_lifecycle_command`]：管理中心開著時鎖定畫面，小工具與遙測一樣會
//! 立即暫停，不必等管理中心關閉。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use deskkit_desktop::TrayCommand;
use deskkit_telemetry::TelemetryWorker;

use crate::{ActiveWidget, wake_after_pause, wake_all_widgets};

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

/// 沒有人看得到桌面的原因。各自獨立記錄，全部解除才恢復；有人解除鎖定時一定看得到，全部清除。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Away {
    /// 畫面已鎖定
    locked: bool,
    /// 系統睡眠中
    asleep: bool,
    /// 螢幕已關閉（變暗不算）
    display_off: bool,
    /// 工作階段已中斷：遠端桌面關閉連線、切換到別的使用者
    disconnected: bool,
    /// 鎖定、螢幕關閉或中斷的時間，與當時最後一次輸入的時間（`GetTickCount`）
    left: Option<(Instant, Option<u32>)>,
}

/// 鎖定、螢幕關閉或中斷期間多久確認一次使用者是不是回來了。正常由 Windows 的通知告知，這只是保底。
const PRESENCE_CHECK: Duration = Duration::from_secs(60);
/// 剛收到通知時，查詢的結果可能還沒更新；關螢幕的那一下按鍵也算輸入。
const PRESENCE_GRACE: Duration = Duration::from_secs(5);

impl Away {
    /// 是否有任何一個原因。
    #[must_use]
    pub const fn any(&self) -> bool {
        self.locked || self.asleep || self.display_off || self.disconnected
    }

    /// 下一次該醒來確認使用者是不是回來了的時間。睡眠中不必：喚醒時一定有通知。
    #[must_use]
    pub fn check_at(&self, now: Instant) -> Option<Instant> {
        let watched = (self.locked || self.display_off || self.disconnected) && !self.asleep;
        watched.then(|| now + PRESENCE_CHECK)
    }

    /// 螢幕關閉之後又有輸入、中斷的工作階段其實使用中，或 Windows 說並沒有鎖定：通知沒有收到，
    /// 解除那個原因（遠端桌面重新連線時，解除鎖定的通知可能漏掉）。
    /// 回傳是否有改變。
    fn recheck(
        &mut self,
        now: Instant,
        last_input: impl FnOnce() -> Option<u32>,
        connected: impl FnOnce() -> bool,
        unlocked: impl FnOnce() -> bool,
    ) -> bool {
        let Some((since, input_then)) = self.left else {
            return false;
        };
        if now.saturating_duration_since(since) < PRESENCE_GRACE {
            return false;
        }
        let before = *self;
        if self.display_off
            && let (Some(then), Some(latest)) = (input_then, last_input())
        {
            let grace = u32::try_from(PRESENCE_GRACE.as_millis()).unwrap_or(u32::MAX);
            let newer = latest.wrapping_sub(then);
            // 超過一半的範圍表示比較舊
            self.display_off = newer <= grace || newer > u32::MAX / 2;
        }
        if self.disconnected && connected() {
            self.disconnected = false;
        }
        if self.locked && unlocked() {
            // 與收到解除鎖定的通知相同：有人在螢幕前面，其他原因也不再算數
            *self = Self::default();
        }
        self.note_left(now, || None);
        before != *self
    }

    /// 記下離開的時間；沒有鎖定、螢幕關閉也沒有中斷時清除。
    fn note_left(&mut self, now: Instant, input: impl FnOnce() -> Option<u32>) {
        if !self.locked && !self.display_off && !self.disconnected {
            self.left = None;
        } else if self.left.is_none() {
            self.left = Some((now, input()));
        }
    }
}

/// 影響「是否暫停」的狀態。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PauseFlags {
    /// 使用者暫時隱藏全部小工具
    pub hidden_all: bool,
    /// 沒有人看得到桌面
    pub away: Away,
    /// 全螢幕程式或螢幕保護程式執行中（`SHQueryUserNotificationState`）
    pub fullscreen: bool,
}

impl PauseFlags {
    /// 背景遙測是否應暫停（任一原因成立）。
    #[must_use]
    pub const fn telemetry_suspended(self) -> bool {
        self.hidden_all || self.away.any() || self.fullscreen
    }
}

/// 跟著 Windows 省電模式（`SC-20`）：採集降為每 3 秒、不播裝飾動畫。與桌面上有哪些卡片無關。
pub fn follow_battery_saver(worker: &TelemetryWorker, on: bool) {
    if worker.power_saver_mode() != on {
        tracing::info!(on, "Windows 省電模式");
    }
    worker.set_power_saver_mode(on);
    crate::accounts::set_battery_saver(on);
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
    /// 狀態記下了，其他原因仍成立或沒有改變：不必做事
    Nothing,
}

/// 連續暫停這麼久之後，把下次畫圖時會重新產生的繪圖資源還給系統。
const RELEASE_AFTER: Duration = Duration::from_secs(5 * 60);

/// 暫停多久了：滿 [`RELEASE_AFTER`] 時釋放一次繪圖快取，每段暫停只醒來這一次。
#[derive(Debug, Default)]
pub struct CacheRelease {
    paused_since: Option<Instant>,
    done: bool,
}

impl CacheRelease {
    /// 該醒來釋放的時間。
    #[must_use]
    pub fn due(&self) -> Option<Instant> {
        self.paused_since
            .filter(|_| !self.done)
            .map(|since| since + RELEASE_AFTER)
    }

    /// 主迴圈每一輪呼叫；回傳 `true` 時立即釋放。
    pub fn tick(&mut self, paused: bool, now: Instant) -> bool {
        if !paused {
            *self = Self::default();
            return false;
        }
        self.paused_since.get_or_insert(now);
        let release = self.due().is_some_and(|due| now >= due);
        self.done |= release;
        release
    }
}

/// 啟動後多久才交還啟動時的暫存。
const TRIM_AFTER: Duration = Duration::from_secs(10);

/// 啟動時的暫存只交還一次。不為它另外喚醒主迴圈：到時間後的第一輪順便做。
#[derive(Debug)]
pub struct StartupTrim {
    due: Option<Instant>,
}

impl StartupTrim {
    /// 由啟動完成的時間算起。
    #[must_use]
    pub fn new(now: Instant) -> Self {
        Self {
            due: Some(now + TRIM_AFTER),
        }
    }

    /// 主迴圈每一輪呼叫；`calm` 表示沒有動畫。回傳 `true` 時立即交還。
    pub fn tick(&mut self, calm: bool, now: Instant) -> bool {
        let trim = calm && self.due.is_some_and(|due| now >= due);
        if trim {
            self.due = None;
        }
        trim
    }
}

/// 更新暫停狀態並決定要做的事；不是系統狀態指令時回傳 `None`。
#[must_use]
pub fn lifecycle_effect(cmd: TrayCommand, flags: &mut PauseFlags) -> Option<LifecycleEffect> {
    let was_away = flags.away.any();
    let away = &mut flags.away;
    let effect = match cmd {
        TrayCommand::SessionLocked(true) => {
            away.locked = true;
            LifecycleEffect::SuspendWidgets
        }
        TrayCommand::SessionLocked(false) => {
            // 有人在螢幕前面解除鎖定：其他原因的通知就算沒有收到也不再算數
            *away = Away::default();
            LifecycleEffect::ResumeWidgets
        }
        TrayCommand::PowerSuspended => {
            away.asleep = true;
            LifecycleEffect::SuspendWidgets
        }
        // 自動喚醒時已經重建過，使用者出現時的第二次通知只刷新數值
        TrayCommand::PowerResumed { user: true } if !away.asleep => {
            // 使用者就在電腦前：螢幕開啟的通知就算晚到或漏掉，也不讓卡片停著
            away.display_off = false;
            match away_changed(was_away, away.any()) {
                LifecycleEffect::Nothing => LifecycleEffect::RefreshTelemetry,
                changed => changed,
            }
        }
        TrayCommand::PowerResumed { user } => {
            away.asleep = false;
            away.display_off &= !user;
            LifecycleEffect::RebuildTelemetryAndResume
        }
        TrayCommand::DisplayOn(on) => {
            away.display_off = !on;
            away_changed(was_away, away.any())
        }
        TrayCommand::SessionConnected(connected) => {
            away.disconnected = !connected;
            if connected {
                // 連上的人看得到畫面；螢幕若仍關閉，之後會再收到通知
                away.display_off = false;
            }
            away_changed(was_away, away.any())
        }
        TrayCommand::SystemTimeChanged => LifecycleEffect::WakeAndRefresh,
        TrayCommand::PowerStatusChanged | TrayCommand::DevicesChanged => {
            LifecycleEffect::RefreshTelemetry
        }
        _ => return None,
    };
    Some(effect)
}

/// 第一個原因出現時暫停，最後一個原因解除時恢復。
const fn away_changed(before: bool, after: bool) -> LifecycleEffect {
    match (before, after) {
        (false, true) => LifecycleEffect::SuspendWidgets,
        (true, false) => LifecycleEffect::ResumeWidgets,
        _ => LifecycleEffect::Nothing,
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
    /// 沒有人看得到桌面的原因
    pub away: &'a mut Away,
    /// 全螢幕暫停中（解除鎖定或喚醒時若仍在全螢幕，遙測維持暫停）
    pub fullscreen: bool,
}

/// 兩個迴圈共用：處理一個系統狀態指令。回傳 `false` 表示這不是系統狀態指令（呼叫端自行處理）。
pub fn apply_lifecycle_command(cmd: TrayCommand, t: &mut LifecycleTargets<'_>) -> bool {
    let mut flags = PauseFlags {
        hidden_all: t.hidden_all,
        away: *t.away,
        fullscreen: t.fullscreen,
    };
    let Some(effect) = lifecycle_effect(cmd, &mut flags) else {
        return false;
    };
    flags
        .away
        .note_left(Instant::now(), deskkit_desktop::last_input_tick);
    apply(effect, flags, t);
    true
}

/// 每次醒來時呼叫：螢幕開啟、解除鎖定或重新連線的通知沒有收到時，仍能發現使用者已經回來。
pub fn recheck_presence(t: &mut LifecycleTargets<'_>) {
    let mut away = *t.away;
    if !away.recheck(
        Instant::now(),
        deskkit_desktop::last_input_tick,
        deskkit_desktop::session_is_active,
        deskkit_desktop::session_is_unlocked,
    ) {
        return;
    }
    let effect = away_changed(t.away.any(), away.any());
    let flags = PauseFlags {
        hidden_all: t.hidden_all,
        away,
        fullscreen: t.fullscreen,
    };
    apply(effect, flags, t);
}

fn apply(effect: LifecycleEffect, flags: PauseFlags, t: &mut LifecycleTargets<'_>) {
    if flags.away != *t.away {
        let Away {
            locked,
            asleep,
            display_off,
            disconnected,
            ..
        } = flags.away;
        tracing::info!(
            locked,
            asleep,
            display_off,
            disconnected,
            "桌面看不看得到的狀態改變"
        );
    }
    *t.away = flags.away;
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
            // 鎖定期間（例如換成遠端桌面）換過的輸出裝置，不完全依賴 Windows 的通知
            deskkit_telemetry::resume_audio_devices();
            wake_after_pause(t.widgets);
            t.worker.trigger_refresh();
        }
        LifecycleEffect::RebuildTelemetryAndResume => {
            // SC-22：系統自睡眠/休眠喚醒後，在同一條遙測執行緒上就地重建 PDH/網路控制代碼
            t.worker.rebuild_provider();
            t.worker.set_suspended(flags.telemetry_suspended());
            for w in t.widgets.iter_mut() {
                w.sandbox.on_resume();
            }
            deskkit_telemetry::resume_audio_devices();
            wake_after_pause(t.widgets);
        }
        LifecycleEffect::WakeAndRefresh => {
            wake_all_widgets(t.widgets);
            t.worker.trigger_refresh();
        }
        LifecycleEffect::RefreshTelemetry => t.worker.trigger_refresh(),
        LifecycleEffect::Nothing => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_leftovers_are_returned_once_when_nothing_moves() {
        let start = Instant::now();
        let mut trim = StartupTrim::new(start);
        assert!(!trim.tick(true, start + Duration::from_secs(9)), "還太早");
        assert!(!trim.tick(false, start + TRIM_AFTER), "動畫中");
        assert!(trim.tick(true, start + Duration::from_secs(30)));
        assert!((31..99).all(|s| !trim.tick(true, start + Duration::from_secs(s))));
    }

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
        assert!(flags.away.locked);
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
        assert!(flags.away.asleep);
        assert_eq!(
            lifecycle_effect(TrayCommand::PowerResumed { user: false }, &mut flags),
            Some(LifecycleEffect::RebuildTelemetryAndResume)
        );
        assert!(!flags.away.asleep);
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

    const REASONS: [(TrayCommand, TrayCommand); 4] = [
        (
            TrayCommand::SessionLocked(true),
            TrayCommand::SessionLocked(false),
        ),
        (
            TrayCommand::PowerSuspended,
            TrayCommand::PowerResumed { user: true },
        ),
        (TrayCommand::DisplayOn(false), TrayCommand::DisplayOn(true)),
        (
            TrayCommand::SessionConnected(false),
            TrayCommand::SessionConnected(true),
        ),
    ];

    /// 每個原因單獨成立都會暫停；鬧鐘、提醒與低電量通知的到期時間在暫停中照樣叫醒主迴圈。
    #[test]
    fn every_reason_pauses_the_desktop_but_not_the_notifications() {
        use crate::wake_plan::{WakeInput, WakeReason, next_wait};
        for (start, end) in REASONS {
            let mut flags = PauseFlags::default();
            let effect = lifecycle_effect(start, &mut flags);
            assert_eq!(effect, Some(LifecycleEffect::SuspendWidgets), "{start:?}");
            assert!(flags.telemetry_suspended(), "{start:?}");
            let now = Instant::now();
            let alarm = now + Duration::from_secs(30);
            let inputs = [
                WakeInput::active(Some(now), WakeReason::WidgetWakeup),
                WakeInput::always(flags.away.check_at(now), WakeReason::Presence),
                WakeInput::always(Some(alarm), WakeReason::Notification),
            ];
            assert_eq!(
                next_wait(now, flags.telemetry_suspended(), &inputs),
                Some((Duration::from_secs(30), WakeReason::Notification)),
                "{start:?}"
            );
            let _ = lifecycle_effect(end, &mut flags);
            assert!(!flags.telemetry_suspended(), "{end:?}");
        }
    }

    #[test]
    fn overlapping_reasons_resume_only_when_the_last_one_ends() {
        let mut flags = PauseFlags::default();
        let mut run = |cmd| lifecycle_effect(cmd, &mut flags);
        let paused = Some(LifecycleEffect::SuspendWidgets);
        assert_eq!(run(TrayCommand::SessionConnected(false)), paused);
        assert_eq!(
            run(TrayCommand::DisplayOn(false)),
            Some(LifecycleEffect::Nothing)
        );
        assert_eq!(
            run(TrayCommand::DisplayOn(true)),
            Some(LifecycleEffect::Nothing),
            "仍然中斷"
        );
        assert_eq!(
            run(TrayCommand::SessionConnected(true)),
            Some(LifecycleEffect::ResumeWidgets)
        );
        // 登記通知時 Windows 會先送一次目前的狀態：螢幕本來就開著，不做事
        assert_eq!(
            run(TrayCommand::DisplayOn(true)),
            Some(LifecycleEffect::Nothing)
        );
    }

    #[test]
    fn waking_up_rebuilds_once_whichever_notices_arrive() {
        use TrayCommand::{PowerResumed, PowerSuspended};
        const REBUILD: Option<LifecycleEffect> = Some(LifecycleEffect::RebuildTelemetryAndResume);
        let automatic = PowerResumed { user: false };
        let user = PowerResumed { user: true };
        for (notices, rebuilds) in [
            (vec![PowerSuspended, automatic, user], 1),
            (vec![PowerSuspended, automatic], 1),
            (vec![PowerSuspended, user], 1),
            (vec![automatic, user], 1),
            (
                vec![PowerSuspended, automatic, PowerSuspended, automatic, user],
                2,
            ),
        ] {
            let mut flags = PauseFlags::default();
            let count = notices
                .iter()
                .filter(|cmd| lifecycle_effect(**cmd, &mut flags) == REBUILD)
                .count();
            assert_eq!(count, rebuilds, "{notices:?}");
            assert!(!flags.telemetry_suspended(), "{notices:?}");
        }
    }

    /// 各種回來的順序，包括漏掉螢幕開啟的通知：最後一定看得到，而且一定有一次恢復。
    #[test]
    fn whoever_comes_back_never_finds_a_sleeping_desktop() {
        use TrayCommand::{
            DisplayOn, PowerResumed, PowerSuspended, SessionConnected, SessionLocked,
        };
        let automatic = PowerResumed { user: false };
        let user = PowerResumed { user: true };
        for (leaving, returning) in [
            (vec![DisplayOn(false)], vec![DisplayOn(true)]),
            (
                vec![DisplayOn(false), PowerSuspended],
                vec![automatic, user],
            ),
            (
                vec![DisplayOn(false), PowerSuspended],
                vec![automatic, DisplayOn(true)],
            ),
            (vec![DisplayOn(false), PowerSuspended], vec![user]),
            (
                vec![DisplayOn(false), SessionLocked(true)],
                vec![SessionLocked(false)],
            ),
            (
                vec![
                    SessionConnected(false),
                    DisplayOn(false),
                    SessionLocked(true),
                ],
                vec![SessionConnected(true), SessionLocked(false)],
            ),
            (
                vec![SessionConnected(false), DisplayOn(false)],
                vec![DisplayOn(true), SessionConnected(true)],
            ),
        ] {
            let mut flags = PauseFlags::default();
            for cmd in &leaving {
                let _ = lifecycle_effect(*cmd, &mut flags);
            }
            assert!(flags.telemetry_suspended(), "{leaving:?}");
            let resumed = returning
                .iter()
                .filter_map(|cmd| lifecycle_effect(*cmd, &mut flags))
                .filter(|effect| {
                    matches!(
                        effect,
                        LifecycleEffect::ResumeWidgets | LifecycleEffect::RebuildTelemetryAndResume
                    )
                })
                .count();
            assert!(!flags.telemetry_suspended(), "{leaving:?} {returning:?}");
            assert!(resumed >= 1, "{leaving:?} {returning:?}");
        }
    }

    #[test]
    fn unlocking_or_reconnecting_means_somebody_is_looking() {
        let mut flags = PauseFlags::default();
        for (cmd, _) in REASONS {
            let _ = lifecycle_effect(cmd, &mut flags);
        }
        let _ = lifecycle_effect(TrayCommand::SessionLocked(false), &mut flags);
        assert!(!flags.away.any(), "漏掉其他通知也不會停在暫停");

        let _ = lifecycle_effect(TrayCommand::SessionConnected(false), &mut flags);
        let _ = lifecycle_effect(TrayCommand::DisplayOn(false), &mut flags);
        let effect = lifecycle_effect(TrayCommand::SessionConnected(true), &mut flags);
        assert_eq!(effect, Some(LifecycleEffect::ResumeWidgets));
        assert!(!flags.away.any());
    }

    #[test]
    fn a_missed_notice_is_noticed_from_input_or_the_session_state() {
        let start = Instant::now();
        let later = start + PRESENCE_CHECK;
        let mut away = Away {
            display_off: true,
            ..Away::default()
        };
        away.note_left(start, || Some(1_000));
        assert_eq!(away.check_at(start), Some(later));
        // 關螢幕的那一下、剛關不久、讀不到時間：維持關閉
        for (at, input) in [
            (later, Some(1_000)),
            (later, Some(1_800)),
            (start, Some(60_000)),
            (later, None),
        ] {
            assert!(!away.recheck(at, || input, || true, || false), "{input:?}");
        }
        assert!(away.recheck(later, || Some(50_000), || true, || false));
        assert!(!away.any());
        assert_eq!(away.check_at(later), None);

        // 計數繞回一圈也算得對
        away.display_off = true;
        away.note_left(start, || Some(u32::MAX - 10));
        assert!(!away.recheck(later, || Some(u32::MAX - 500), || true, || false));
        assert!(away.recheck(later, || Some(9_000), || true, || false));

        away.disconnected = true;
        away.note_left(start, || None);
        assert!(!away.recheck(later, || None, || false, || false));
        assert!(away.recheck(later, || None, || true, || false));
        assert!(!away.any());
    }

    #[test]
    fn a_missed_unlock_never_leaves_the_cards_frozen() {
        let start = Instant::now();
        let mut away = Away {
            locked: true,
            display_off: true,
            ..Away::default()
        };
        away.note_left(start, || Some(1_000));
        assert_eq!(away.check_at(start), Some(start + PRESENCE_CHECK));
        // 剛鎖定時查詢的結果可能還沒更新；真的鎖著就維持暫停
        assert!(!away.recheck(start, || None, || false, || true));
        let later = start + PRESENCE_CHECK;
        assert!(!away.recheck(later, || None, || false, || false));
        assert!(away.any());
        assert!(away.recheck(later, || None, || false, || true));
        assert_eq!(away, Away::default());
    }

    #[test]
    fn drawing_caches_are_released_once_per_long_pause() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut release = CacheRelease::default();
        assert!(!release.tick(false, start));
        assert_eq!(release.due(), None);
        assert!(!release.tick(true, start));
        assert_eq!(release.due(), Some(at(300)));
        assert!(!release.tick(true, at(299)));
        assert!(release.tick(true, at(300)));
        assert_eq!(release.due(), None, "同一段暫停不再醒來");
        assert!(!release.tick(true, at(9_000)));
        // 回來一下又暫停：重新計時
        assert!(!release.tick(false, at(9_001)));
        assert!(!release.tick(true, at(9_002)));
        assert_eq!(release.due(), Some(at(9_302)));
    }

    #[test]
    fn presence_is_checked_once_a_minute_and_never_while_asleep_or_present() {
        let now = Instant::now();
        let mut away = Away::default();
        assert_eq!(away.check_at(now), None);
        // 鎖定時整個行程每分鐘最多喚醒 2 次（`FP-11`）：這裡只用一次
        away.locked = true;
        assert_eq!(away.check_at(now), Some(now + Duration::from_secs(60)));
        away.display_off = true;
        away.asleep = true;
        assert_eq!(away.check_at(now), None);
    }
}
