//! 主迴圈的喚醒計畫（`FP-11`）：把所有「下一次要做事的時間」合併成一次等待（純邏輯，可單元測試）。
//!
//! 過去主迴圈每次最多等 1 秒（暫停中也一樣），每分鐘至少醒來 60 次去檢查有沒有事要做。
//! 現在每個工作只在真的有事時提供一個確切的到期時間（[`WakeInput`]），主迴圈等到最早的那一個；
//! 沒有任何到期時間時無限期等待，只被視窗訊息或背景工作投遞的訊息叫醒。
//!
//! - 暫停中（隱藏、鎖定、睡眠、全螢幕）只保留標示 `while_paused` 的到期時間（例如限時執行的結束、
//!   延後的檔案寫入），其餘一律不叫醒；
//! - 已過期的到期時間回傳零等待；呼叫端必須在這一輪處理掉它，[`SpinGuard`] 防止某個沒被消化的
//!   過期時間讓主迴圈空轉。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

/// 主迴圈這一次醒來的原因（效能報告依此分類計數）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum WakeReason {
    /// 小工具預約的 `on-wakeup`（例如時鐘的下一個整秒）
    WidgetWakeup,
    /// 被延後的背景同步請求到期
    DeferredAction,
    /// Smart Stack 的自動輪替、頁碼圓點收起
    Stack,
    /// 「復原」時限已過的移除
    Removal,
    /// GPU 裝置重建重試
    GpuRetry,
    /// 系統匣（或其圖示）重建重試
    TrayRetry,
    /// 小工具 KV 的最小寫入間隔到期
    SandboxStorage,
    /// 延後的佈局／設定寫入到期
    Persist,
    /// 每 15 分鐘的時區與日光節約檢查
    Timezone,
    /// 穩定執行檢查（`FP-18`，一次性）
    StableCheck,
    /// 桌面曾經放不下的小工具重新找空位
    UnplacedRetry,
    /// 全螢幕暫停中或有螢幕被全螢幕覆蓋：檢查是否已離開
    Fullscreen,
    /// 只有儀表彈簧在移動：以約 30 Hz 步進（不鎖定垂直同步）
    GaugeStep,
    /// 軟體更新（`FP-24`）：自動檢查到期、背景工作進度、介面就緒後完成換版
    Update,
    /// 找不到桌面宿主後的重試（`SC-08`）
    VirtualDesktop,
    /// 通知排程到期或合併寫檔到期（`FP-34`）
    Notification,
    /// 情境（`R-27`）：套用、背景檔案工作、自動擷取與復原期限
    Scenes,
    /// 效能報告的暖機結束
    PerfReport,
    /// `--seconds` 限時執行結束
    RunDeadline,
    /// 換桌布後再確認一次（圖片可能還沒寫完）
    Wallpaper,
    /// 相簿的下一次換片
    Album,
    /// 螢幕關閉或工作階段中斷時偶爾確認使用者是不是已經回來（通知沒有收到時的保底）
    Presence,
    /// 暫停很久：釋放一次繪圖快取
    CacheRelease,
    /// 唱片、頻譜、歌詞換行與網路品質（只有看得見時）
    LiveCards,
}

impl WakeReason {
    /// 全部原因（報告輸出的固定順序）。
    pub const ALL: [Self; 24] = [
        Self::WidgetWakeup,
        Self::DeferredAction,
        Self::Stack,
        Self::Removal,
        Self::GpuRetry,
        Self::TrayRetry,
        Self::SandboxStorage,
        Self::Persist,
        Self::Timezone,
        Self::StableCheck,
        Self::UnplacedRetry,
        Self::Fullscreen,
        Self::GaugeStep,
        Self::Update,
        Self::VirtualDesktop,
        Self::Notification,
        Self::Scenes,
        Self::PerfReport,
        Self::RunDeadline,
        Self::Wallpaper,
        Self::Album,
        Self::Presence,
        Self::CacheRelease,
        Self::LiveCards,
    ];

    /// 報告中的鍵名。
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WidgetWakeup => "widget_wakeup",
            Self::DeferredAction => "deferred_action",
            Self::Stack => "stack",
            Self::Removal => "removal",
            Self::GpuRetry => "gpu_retry",
            Self::TrayRetry => "tray_retry",
            Self::SandboxStorage => "sandbox_storage",
            Self::Persist => "persist",
            Self::Timezone => "timezone",
            Self::StableCheck => "stable_check",
            Self::UnplacedRetry => "unplaced_retry",
            Self::Fullscreen => "fullscreen",
            Self::GaugeStep => "gauge_step",
            Self::Update => "update",
            Self::VirtualDesktop => "virtual_desktop",
            Self::Notification => "notification",
            Self::Scenes => "scenes",
            Self::PerfReport => "perf_report",
            Self::RunDeadline => "run_deadline",
            Self::Wallpaper => "wallpaper",
            Self::Album => "album",
            Self::Presence => "presence",
            Self::CacheRelease => "cache_release",
            Self::LiveCards => "live_cards",
        }
    }

    /// 在 [`Self::ALL`] 中的位置（計數陣列的索引）。
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// 一個可能叫醒主迴圈的到期時間。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeInput {
    /// 到期時間；`None` 表示目前沒有這項工作
    pub at: Option<Instant>,
    /// 原因
    pub reason: WakeReason,
    /// 暫停中是否仍要準時醒來
    pub while_paused: bool,
}

impl WakeInput {
    /// 只在未暫停時有效的到期時間。
    #[must_use]
    pub const fn active(at: Option<Instant>, reason: WakeReason) -> Self {
        Self {
            at,
            reason,
            while_paused: false,
        }
    }

    /// 暫停中也有效的到期時間。
    #[must_use]
    pub const fn always(at: Option<Instant>, reason: WakeReason) -> Self {
        Self {
            at,
            reason,
            while_paused: true,
        }
    }
}

/// 下一次等待：`None` 表示無限期等待（只被訊息叫醒）；否則為等待時間與最早到期的原因。
/// 已過期的到期時間回傳零等待。
#[must_use]
pub fn next_wait(
    now: Instant,
    paused: bool,
    inputs: &[WakeInput],
) -> Option<(Duration, WakeReason)> {
    inputs
        .iter()
        .filter(|input| !paused || input.while_paused)
        .filter_map(|input| input.at.map(|at| (at, input.reason)))
        .min_by_key(|(at, _)| *at)
        .map(|(at, reason)| (at.saturating_duration_since(now), reason))
}

/// 等待時間換算成 `MsgWaitForMultipleObjects` 的毫秒數（`None` → `INFINITE`）。
/// 不足 1 ms 的正等待進位成 1 ms，避免「還差幾微秒」造成多一輪零等待。
#[must_use]
pub fn wait_ms(wait: Option<Duration>) -> u32 {
    const INFINITE: u32 = u32::MAX;
    match wait {
        None => INFINITE,
        Some(d) if d.is_zero() => 0,
        Some(d) => {
            let ms = d.as_micros().div_ceil(1000);
            u32::try_from(ms).unwrap_or(INFINITE - 1).min(INFINITE - 1)
        }
    }
}

/// 同一原因連續幾次零等待後開始節流。
const SPIN_STREAK_LIMIT: u32 = 3;
/// 節流時的最短等待。
pub const SPIN_BACKOFF: Duration = Duration::from_millis(50);
/// 不超過這個長度的等待也視為零等待（通知排程至少等 1 ms、小工具喚醒至少等 2 ms，
/// 卡住的到期時間會以這些下限反覆醒來，而不是剛好 0）。
const SPIN_NEAR_ZERO: Duration = Duration::from_millis(2);

/// 防止空轉：同一個原因連續多次回傳零（或近乎零）等待（呼叫端沒有消化那個過期的到期時間）時，
/// 改為最少等待 [`SPIN_BACKOFF`]，並回報一次以便記錄。
#[derive(Debug, Default, Clone)]
pub struct SpinGuard {
    last: Option<WakeReason>,
    streak: u32,
    reported: bool,
}

impl SpinGuard {
    /// 套用節流；回傳（實際等待, 這次是否剛開始節流——呼叫端據此記錄一次警告）。
    pub fn apply(
        &mut self,
        planned: Option<(Duration, WakeReason)>,
    ) -> (Option<(Duration, WakeReason)>, bool) {
        let Some((wait, reason)) = planned else {
            self.reset();
            return (None, false);
        };
        if wait > SPIN_NEAR_ZERO {
            self.reset();
            return (planned, false);
        }
        if self.last == Some(reason) {
            self.streak = self.streak.saturating_add(1);
        } else {
            self.last = Some(reason);
            self.streak = 1;
        }
        if self.streak > SPIN_STREAK_LIMIT {
            let first = !self.reported;
            self.reported = true;
            return (Some((SPIN_BACKOFF, reason)), first);
        }
        (planned, false)
    }

    const fn reset(&mut self) {
        self.last = None;
        self.streak = 0;
    }
}

/// 下一個「整 15 分鐘」距 `now_unix_ms` 的毫秒數（時區與日光節約切換都落在整刻）。
#[must_use]
pub const fn ms_until_next_quarter_hour(now_unix_ms: u64) -> u64 {
    const QUARTER_MS: u64 = 15 * 60 * 1000;
    QUARTER_MS - now_unix_ms % QUARTER_MS
}

/// `now` 起 `ms` 毫秒後的時間點（`None` 維持 `None`）。
#[must_use]
pub fn after_ms(now: Instant, ms: Option<u32>) -> Option<Instant> {
    ms.map(|ms| now + Duration::from_millis(u64::from(ms)))
}

/// 遙測每秒喚醒 UI 執行緒時（落在整秒之後約 5 ms，合併計時器最多再延後 50 ms），小工具的整秒
/// 喚醒最多延後這麼久，讓遙測那一次喚醒順便處理它：每秒一次喚醒，而不是兩次。
pub const TELEMETRY_MERGE_MS: u32 = 75;
// 遙測落在整秒後 5～55 ms（相位加上合併計時器 50 ms 的容許延後）：合併時間要涵蓋
const _: () = assert!(TELEMETRY_MERGE_MS > deskkit_telemetry::pace::SECOND_PHASE_MS + 50);
// 遙測偏離整秒超過這個範圍就會重新對齊：合併時間也要涵蓋它
const _: () = assert!(TELEMETRY_MERGE_MS > deskkit_telemetry::pace::PHASE_TOLERANCE_MS);

/// 小工具預約喚醒的等待時間：遙測會在整秒後不久叫醒 UI 執行緒時延後 [`TELEMETRY_MERGE_MS`]
/// （到期的預約在那一次喚醒中處理；遙測沒來時最多晚這麼久）。
///
/// 更新速度（wave 7）：幀級預約（小於合併視窗，例如類比時鐘的指針每幀更新）不與遙測合併——
/// 75ms 的合併延遲反而會拖慢幀步調；整秒或更慢的預約照舊合併。
#[must_use]
pub fn merged_widget_wait(widget_ms: Option<u32>, telemetry_paced: bool) -> Option<u32> {
    widget_ms.map(|ms| {
        if telemetry_paced && ms >= TELEMETRY_MERGE_MS {
            ms.saturating_add(TELEMETRY_MERGE_MS)
        } else {
            ms
        }
    })
}

/// 主迴圈是否要以 `DwmFlush`（垂直同步）步進：拖移中一定要；其餘動畫（卡片微動畫、彈簧滑移、落點預覽、提示淡入
/// 淡出、排隊中的堆疊變更）只在桌面未暫停時。暫停中主迴圈不會推進它們，鎖住垂直同步只會空轉。
#[must_use]
pub const fn needs_vsync(desktop_paused: bool, dragging: bool, animating: bool) -> bool {
    dragging || (!desktop_paused && animating)
}

/// 桌面小工具自身的到期時間：主迴圈與管理中心開啟期間的背景影格共用。
///
/// 小工具預約的喚醒、Smart Stack 的計時、堆疊提示、小工具 KV、延後的檔案寫入與相簿換片。
pub fn desktop_inputs(
    now: Instant,
    paused: bool,
    telemetry_paced: bool,
    widgets: &mut [crate::ActiveWidget],
    toast_wait_ms: Option<u32>,
) -> [WakeInput; 8] {
    let widget_ms = merged_widget_wait(
        crate::policy::idle_wait_ms(
            crate::current_unix_ms(),
            paused,
            widgets.iter().map(crate::ActiveWidget::wake_slot),
        ),
        telemetry_paced,
    );
    let stack_ms = crate::stack_desktop::stack_wait_ms(paused, widgets, None, now);
    let storage_due = widgets
        .iter()
        .filter_map(|w| w.sandbox.storage_flush_due())
        .min();
    let parked_due = crate::stack_desktop::parked_sandboxes_mut(widgets)
        .filter_map(|s| s.storage_flush_due())
        .min();
    // 只有數值、儀表或走勢圖在移動的卡片：以約 30 Hz 步進（被覆蓋的卡片不重繪，不列入）
    let gauge_due = widgets
        .iter()
        .filter(|w| !w.covered && !w.behind.hidden())
        .filter_map(|w| w.animator.next_step())
        // 在其他視窗後面、兩次重畫隔得太近而先等著的內容
        .chain(
            widgets
                .iter()
                .filter(|w| !w.covered)
                .filter_map(|w| w.behind.pending_due()),
        )
        .min();
    [
        WakeInput::active(after_ms(now, widget_ms), WakeReason::WidgetWakeup),
        WakeInput::active(after_ms(now, stack_ms), WakeReason::Stack),
        WakeInput::active(after_ms(now, toast_wait_ms), WakeReason::Stack),
        WakeInput::always(
            [storage_due, parked_due].into_iter().flatten().min(),
            WakeReason::SandboxStorage,
        ),
        WakeInput::always(crate::persist::next_due(), WakeReason::Persist),
        WakeInput::active(gauge_due, WakeReason::GaugeStep),
        WakeInput::active(crate::album_host::next_due(widgets, now), WakeReason::Album),
        WakeInput::active(
            [
                crate::media_host::next_due(paused),
                crate::net_quality::next_due(paused),
            ]
            .into_iter()
            .flatten()
            .min(),
            WakeReason::LiveCards,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paused_desktop_only_needs_vsync_while_dragging() {
        // 全部隱藏時提示淡出或彈簧滑移還沒結束：不再鎖住 VSync
        assert!(!needs_vsync(true, false, true));
        assert!(needs_vsync(true, true, false), "拖移中照常步進");
        assert!(needs_vsync(false, false, true));
        assert!(!needs_vsync(false, false, false));
    }

    #[test]
    fn widget_wakeups_wait_for_the_telemetry_tick_when_it_paces_the_loop() {
        assert_eq!(merged_widget_wait(Some(300), false), Some(300));
        assert_eq!(
            merged_widget_wait(Some(300), true),
            Some(300 + TELEMETRY_MERGE_MS)
        );
        assert_eq!(merged_widget_wait(None, true), None);
        // 幀級預約（類比時鐘指針）：不與遙測合併，維持幀步調
        assert_eq!(merged_widget_wait(Some(16), true), Some(16));
        assert_eq!(
            merged_widget_wait(Some(TELEMETRY_MERGE_MS), true),
            Some(2 * TELEMETRY_MERGE_MS)
        );
    }

    #[allow(clippy::unnecessary_wraps)] // 測試輸入本身就是 `Option<Instant>`
    fn at(base: Instant, ms: u64) -> Option<Instant> {
        Some(base + Duration::from_millis(ms))
    }

    #[test]
    fn nothing_to_do_waits_forever_and_pause_drops_active_deadlines() {
        let now = Instant::now();
        assert_eq!(next_wait(now, false, &[]), None);
        let inputs = [
            WakeInput::active(at(now, 300), WakeReason::WidgetWakeup),
            WakeInput::active(None, WakeReason::Removal),
        ];
        assert_eq!(
            next_wait(now, false, &inputs),
            Some((Duration::from_millis(300), WakeReason::WidgetWakeup))
        );
        assert_eq!(next_wait(now, true, &inputs), None, "暫停中不為小工具醒來");
        let with_deadline = [
            inputs[0],
            WakeInput::always(at(now, 9_000), WakeReason::RunDeadline),
        ];
        assert_eq!(
            next_wait(now, true, &with_deadline),
            Some((Duration::from_secs(9), WakeReason::RunDeadline)),
            "限時執行的結束在暫停中仍有效"
        );
    }

    #[test]
    fn nearest_deadline_wins() {
        let now = Instant::now();
        let inputs = [
            WakeInput::active(at(now, 5_000), WakeReason::UnplacedRetry),
            WakeInput::always(at(now, 700), WakeReason::Persist),
            WakeInput::active(at(now, 999), WakeReason::WidgetWakeup),
        ];
        assert_eq!(
            next_wait(now, false, &inputs),
            Some((Duration::from_millis(700), WakeReason::Persist))
        );
    }

    #[test]
    fn past_deadline_waits_zero_and_the_spin_guard_throttles_a_stuck_one() {
        let now = Instant::now();
        let past = now.checked_sub(Duration::from_secs(3));
        let inputs = [WakeInput::active(past, WakeReason::GpuRetry)];
        let planned = next_wait(now, false, &inputs);
        assert_eq!(planned, Some((Duration::ZERO, WakeReason::GpuRetry)));
        assert_eq!(wait_ms(planned.map(|(d, _)| d)), 0);

        let mut guard = SpinGuard::default();
        for _ in 0..SPIN_STREAK_LIMIT {
            assert_eq!(guard.apply(planned), (planned, false));
        }
        let (throttled, first) = guard.apply(planned);
        assert_eq!(throttled, Some((SPIN_BACKOFF, WakeReason::GpuRetry)));
        assert!(first, "第一次節流時回報");
        assert!(!guard.apply(planned).1, "只回報一次");
        // 呼叫端消化之後（下一次等待不為零）重新計算
        let later = Some((Duration::from_millis(10), WakeReason::Stack));
        assert_eq!(guard.apply(later), (later, false));
        assert_eq!(guard.apply(planned), (planned, false));
    }

    #[test]
    fn the_spin_guard_also_throttles_one_and_two_millisecond_floors() {
        for ms in [1, 2] {
            let planned = Some((Duration::from_millis(ms), WakeReason::Notification));
            let mut guard = SpinGuard::default();
            for _ in 0..SPIN_STREAK_LIMIT {
                assert_eq!(guard.apply(planned), (planned, false));
            }
            assert_eq!(
                guard.apply(planned),
                (Some((SPIN_BACKOFF, WakeReason::Notification)), true),
                "{ms} ms"
            );
        }
        let mut guard = SpinGuard::default();
        let three = Some((Duration::from_millis(3), WakeReason::Notification));
        for _ in 0..10 {
            assert_eq!(guard.apply(three), (three, false));
        }
    }

    /// 暫停中（隱藏、鎖定、睡眠、全螢幕）情境的維護不執行：版面剛存檔（存檔次數與情境看過的不同）
    /// 也不能讓主迴圈以零等待空轉（整合審查 P1）。
    #[test]
    fn a_paused_desktop_ignores_the_scenes_deadline() {
        let now = Instant::now();
        let inputs = [
            WakeInput::active(Some(now), WakeReason::Scenes),
            WakeInput::always(None, WakeReason::Persist),
        ];
        assert_eq!(next_wait(now, true, &inputs), None);
        assert_eq!(
            next_wait(now, false, &inputs),
            Some((Duration::ZERO, WakeReason::Scenes))
        );
    }

    #[test]
    fn wait_ms_rounds_up_and_maps_none_to_infinite() {
        assert_eq!(wait_ms(None), u32::MAX);
        assert_eq!(wait_ms(Some(Duration::ZERO)), 0);
        assert_eq!(wait_ms(Some(Duration::from_micros(10))), 1);
        assert_eq!(wait_ms(Some(Duration::from_millis(250))), 250);
        assert_eq!(wait_ms(Some(Duration::from_secs(10_000_000))), u32::MAX - 1);
    }

    #[test]
    fn quarter_hour_boundary() {
        assert_eq!(ms_until_next_quarter_hour(0), 900_000);
        assert_eq!(ms_until_next_quarter_hour(899_999), 1);
        assert_eq!(ms_until_next_quarter_hour(900_000), 900_000);
    }

    #[test]
    fn reasons_have_unique_keys_in_index_order() {
        for (i, reason) in WakeReason::ALL.iter().enumerate() {
            assert_eq!(reason.index(), i);
        }
        let mut keys: Vec<&str> = WakeReason::ALL.iter().map(|r| r.as_str()).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), WakeReason::ALL.len());
    }
}
