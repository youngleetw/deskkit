//! 虛擬桌面自我檢查與自癒（`SC-08`）。
//!
//! 小工具一律顯示在每一個虛擬桌面（Windows 只能對「App 視窗」做單一桌面釘選，而卡片是掛在
//! 桌面宿主下的工具視窗）。切換虛擬桌面會改變前景視窗：收到前景切換訊號後（去抖動），確認每張
//! 卡片、落點預覽與桌面提示仍掛在存在的桌面宿主上，且卡片仍是工具視窗。只看同處理序的視窗屬性
//! （`GetWindowLongPtrW`／`IsWindow`），不在 UI 執行緒跨處理序呼叫 COM。
//!
//! - Owner 確定失效（`explorer.exe` 重啟而漏接 `TaskbarCreated`）才重新掛上，並記錄日誌，不打擾使用者；
//! - 卡片不再是工具視窗時只記錄一次（重新掛上 Owner 修不好樣式）；
//! - 找不到桌面宿主時依 [`LocateBackoff`] 退避，不在每個前景事件都重找；
//! - 一切正常時不碰任何視窗：不重畫、不改 Z 順序、不移動。
//!
//! 全螢幕暫停的重新評估由主迴圈在同一輪緊接著進行（前景事件本身就會喚醒主迴圈，
//! 桌面 A 的全螢幕 App 不會讓桌面 B 的卡片繼續暫停）。這個查詢每次約 0.5 ms，所以只在前景
//! 視窗換過、移動過，或距上次滿 5 秒時才做，暫停中則每次醒來都做（[`VirtualDesktopGuard::take_pause_query_due`]）。

#![forbid(unsafe_code)]

use std::time::Instant;

use deskkit_desktop::{
    DropPreviewWindow, ForegroundWatch, GateDecision, GuardAction, LocateBackoff, RectI32,
    Win32Hwnd, foreground_place, gate, locate_desktop_shell, log_due, owner_is_live,
    pause_query_due, plan_guard_action, window_is_view_candidate,
};

use crate::ActiveWidget;
use crate::desktop_toast::DesktopToast;

/// 一次檢查要看的桌面視窗。
pub struct GuardTargets<'a, T> {
    /// 桌面上的小工具卡片
    pub widgets: &'a [ActiveWidget],
    /// 拖移落點預覽
    pub drop_preview: Option<&'a DropPreviewWindow>,
    /// 桌面提示（堆疊復原）
    pub toast: &'a mut DesktopToast<T>,
    /// Peek 中：卡片暫時置頂，修復（會把卡片放回底層）延到 Peek 結束後
    pub peeking: bool,
}

/// 尚未執行、留到之後輪次的檢查。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingCheck {
    None,
    /// Peek 或拖移期間收到的前景訊號：結束後檢查，仍受去抖動限制
    Deferred,
    /// 主迴圈要求的檢查（`explorer.exe` 重啟）：不受去抖動影響、先清除退避，一定重新尋找桌面宿主
    Forced,
    /// 找不到桌面宿主後的重試：不受去抖動影響、等退避到期，一定重新尋找桌面宿主
    Retry,
}

/// 一輪主迴圈的檢查計畫（[`plan_tick`] 的結果）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TickPlan {
    /// 這一輪執行檢查
    run: bool,
    /// 即使沒有失效的視窗也重新尋找桌面宿主並回傳 Owner
    always_locate: bool,
    /// 執行前清除尋找宿主的退避
    reset_backoff: bool,
    /// 這一輪之後留下的待辦（執行檢查時，失敗會再改成 [`PendingCheck::Retry`]）
    next: PendingCheck,
}

/// 依待辦、這一輪的前景訊號與狀態決定要不要檢查（純函式）。
///
/// `blocked` 為 Peek 或拖移中（修復會把卡片放回底層，延到結束後）。
///
/// - `Forced`／`Retry` 不受去抖動影響，Peek 或拖移期間保留到結束後；
/// - `Retry` 等退避到期（`retry_due`），未到期前前景訊號也不提早重試；
/// - `Deferred` 與一般訊號相同受去抖動限制，被去抖動時丟棄（Owner 是否存在與時序無關）。
const fn plan_tick(
    pending: PendingCheck,
    signal: bool,
    blocked: bool,
    retry_due: bool,
    now_ms: u64,
    last_run_ms: Option<u64>,
) -> TickPlan {
    let wait = TickPlan {
        run: false,
        always_locate: false,
        reset_backoff: false,
        next: pending,
    };
    if matches!(pending, PendingCheck::Retry) && !retry_due {
        return wait;
    }
    let bypass = matches!(pending, PendingCheck::Forced | PendingCheck::Retry);
    let any = signal || !matches!(pending, PendingCheck::None);
    let last_run = if bypass { None } else { last_run_ms };
    match gate(any, blocked, false, now_ms, last_run) {
        GateDecision::Idle | GateDecision::Debounced => TickPlan {
            next: PendingCheck::None,
            ..wait
        },
        GateDecision::Defer => TickPlan {
            next: if bypass {
                pending
            } else {
                PendingCheck::Deferred
            },
            ..wait
        },
        GateDecision::Run => TickPlan {
            run: true,
            always_locate: bypass,
            reset_backoff: matches!(pending, PendingCheck::Forced),
            next: PendingCheck::None,
        },
    }
}

/// 前景切換監看＋去抖動＋退避（必須在 UI 執行緒建立與釋放）。
pub struct VirtualDesktopGuard {
    watch: Option<ForegroundWatch>,
    epoch: Instant,
    last_run_ms: Option<u64>,
    last_log_ms: Option<u64>,
    pending: PendingCheck,
    backoff: LocateBackoff,
    view_warned: bool,
    /// 上次查詢全螢幕暫停狀態之後是否切換過前景
    fg_since_pause_query: bool,
    last_pause_query_ms: Option<u64>,
    /// 上一輪的前景視窗與位置
    front: (isize, RectI32),
}

impl VirtualDesktopGuard {
    /// 安裝前景監看；失敗只記錄一次日誌，DeskKit 照常執行（`TaskbarCreated` 仍會處理 Explorer 重啟）。
    pub fn install() -> Self {
        let watch = ForegroundWatch::install();
        if watch.is_none() {
            tracing::warn!("無法監看前景視窗切換：切換虛擬桌面後不會自動檢查小工具");
        }
        Self {
            watch,
            epoch: Instant::now(),
            last_run_ms: None,
            last_log_ms: None,
            pending: PendingCheck::None,
            backoff: LocateBackoff::default(),
            view_warned: false,
            fg_since_pause_query: false,
            last_pause_query_ms: None,
            front: foreground_place(),
        }
    }

    /// 要求下一個不在 Peek／拖移中的主迴圈輪次檢查一次（不受去抖動影響）。
    pub const fn request_check(&mut self) {
        self.pending = PendingCheck::Forced;
    }

    /// 主迴圈每一輪呼叫（訊息排空之後）。沒有訊號時只是一次原子讀取。
    /// 修復了 Owner 時回傳新的桌面宿主，之後建立的小工具也要用它。
    pub fn tick<T>(&mut self, now: Instant, targets: GuardTargets<'_, T>) -> Option<Win32Hwnd> {
        let signal = self
            .watch
            .as_ref()
            .is_some_and(ForegroundWatch::take_signal);
        self.fg_since_pause_query |= signal;
        if !signal && self.pending == PendingCheck::None {
            // 快速路徑：不掃描卡片的拖移狀態
            return None;
        }
        let blocked = targets.peeking || targets.widgets.iter().any(|w| w.window.is_dragging());
        let now_ms = self.now_ms(now);
        let plan = plan_tick(
            self.pending,
            signal,
            blocked,
            self.backoff.may_try(now_ms),
            now_ms,
            self.last_run_ms,
        );
        self.pending = plan.next;
        if !plan.run {
            return None;
        }
        if plan.reset_backoff {
            // `TaskbarCreated` 表示 Explorer 已就緒：不必等先前的退避
            self.backoff = LocateBackoff::default();
        }
        self.last_run_ms = Some(now_ms);
        self.check_and_repair(now_ms, plan.always_locate, targets)
    }

    /// 等待中的重試距退避到期還有多久（毫秒），供主迴圈限制閒置等待；沒有等待中的重試、
    /// 或已到期（只是被 Peek／拖移擋住，結束時本來就會喚醒）時為 `None`，不另設計時器。
    pub fn wait_ms(&self, now: Instant) -> Option<u32> {
        if self.pending != PendingCheck::Retry {
            return None;
        }
        let wait = self.backoff.wait_ms(self.now_ms(now));
        (wait > 0).then(|| u32::try_from(wait).unwrap_or(u32::MAX))
    }

    /// 這一輪是否要重新查詢全螢幕暫停狀態（在 [`Self::tick`] 之後呼叫）；回傳 `true` 時視為已查詢。
    /// 前景視窗換過或改變大小就立即查（切到另一個虛擬桌面時暫停中的卡片同一輪恢復），其餘見
    /// [`deskkit_desktop::pause_query_due`]。
    pub fn take_pause_query_due(&mut self, now: Instant, paused: bool) -> bool {
        let now_ms = self.now_ms(now);
        let front = foreground_place();
        self.fg_since_pause_query |= std::mem::replace(&mut self.front, front) != front;
        let due = pause_query_due(
            self.fg_since_pause_query,
            paused,
            self.last_pause_query_ms,
            now_ms,
        );
        if due {
            self.fg_since_pause_query = false;
            self.last_pause_query_ms = Some(now_ms);
        }
        due
    }

    fn now_ms(&self, now: Instant) -> u64 {
        u64::try_from(now.saturating_duration_since(self.epoch).as_millis()).unwrap_or(u64::MAX)
    }

    fn check_and_repair<T>(
        &mut self,
        now_ms: u64,
        always_locate: bool,
        GuardTargets {
            widgets,
            drop_preview,
            toast,
            ..
        }: GuardTargets<'_, T>,
    ) -> Option<Win32Hwnd> {
        let mut faulty_cards = Vec::new();
        for (i, w) in widgets.iter().enumerate() {
            let view = window_is_view_candidate(w.window.ex_style(), w.window.has_owner());
            match plan_guard_action(owner_is_live(w.window.hwnd()), view) {
                GuardAction::None => {}
                GuardAction::ReattachOwner => faulty_cards.push(i),
                GuardAction::ReportOnly => {
                    if !self.view_warned {
                        self.view_warned = true;
                        tracing::warn!(widget = %w.instance_key, "小工具視窗不是工具視窗，可能只出現在單一虛擬桌面");
                    }
                }
            }
        }
        let preview_faulty = drop_preview.is_some_and(|p| !owner_is_live(p.hwnd()));
        let toast_faulty = toast.window_hwnd().is_some_and(|h| !owner_is_live(h));
        let any_faulty = !faulty_cards.is_empty() || preview_faulty || toast_faulty;
        // 強制檢查與重試的退避已由 `plan_tick` 處理
        if !always_locate && (!any_faulty || !self.backoff.may_try(now_ms)) {
            return None;
        }
        let shell = match locate_desktop_shell() {
            Ok(shell) => shell,
            Err(err) => {
                let retry_in_ms = self.backoff.record_failure(now_ms);
                if self.take_log_slot(now_ms) {
                    tracing::warn!(error = %err, retry_in_ms, "虛擬桌面檢查：小工具的桌面宿主已失效，暫時找不到新的宿主");
                }
                // 退避到期時再試一次（主迴圈的閒置等待以 `wait_ms` 為上限），不必等下一個前景事件
                self.pending = PendingCheck::Retry;
                return None;
            }
        };
        self.backoff.record_success();
        let owner = shell.def_view_host;
        for w in faulty_cards.iter().filter_map(|&i| widgets.get(i)) {
            w.window.reattach_desktop_owner(owner);
        }
        if let Some(preview) = drop_preview.filter(|_| preview_faulty) {
            preview.attach_desktop_owner(owner);
        }
        // 只動失效的提示視窗；還沒有視窗時只更新之後建立視窗要用的 Owner
        if toast_faulty || toast.window_hwnd().is_none() {
            toast.reattach_owner(owner);
        }
        if any_faulty && self.take_log_slot(now_ms) {
            tracing::info!(
                cards = faulty_cards.len(),
                drop_preview = preview_faulty,
                toast = toast_faulty,
                "虛擬桌面檢查：已將小工具重新掛上桌面宿主"
            );
        }
        Some(owner)
    }

    fn take_log_slot(&mut self, now_ms: u64) -> bool {
        let due = log_due(self.last_log_ms, now_ms);
        if due {
            self.last_log_ms = Some(now_ms);
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_desktop::{PAUSE_REQUERY_MS, SWITCH_DEBOUNCE_MS};

    const NOW: u64 = 10_000;
    /// 上次檢查才剛過（仍在去抖動間隔內）
    const RECENT: Option<u64> = Some(NOW - 1);

    #[test]
    fn plan_tick_table() {
        use PendingCheck::{Deferred, Forced, None as Nothing, Retry};
        let stale = Some(NOW - SWITCH_DEBOUNCE_MS);
        // (待辦, 訊號, Peek 或拖移中, 退避到期, 上次檢查) → (執行, 一定尋找宿主, 清除退避, 之後的待辦)
        let cases = [
            // 沒有訊號也沒有待辦：什麼都不做
            (
                (Nothing, false, false, true, RECENT),
                (false, false, false, Nothing),
            ),
            // 一般訊號：去抖動內丟棄，到期才跑；Peek／拖移期間延後
            (
                (Nothing, true, false, true, RECENT),
                (false, false, false, Nothing),
            ),
            (
                (Nothing, true, false, true, stale),
                (true, false, false, Nothing),
            ),
            (
                (Nothing, true, true, true, stale),
                (false, false, false, Deferred),
            ),
            (
                (Nothing, true, true, true, stale),
                (false, false, false, Deferred),
            ),
            // 延後的訊號：Peek 結束後若落在去抖動內就丟棄，否則執行
            (
                (Deferred, false, false, true, RECENT),
                (false, false, false, Nothing),
            ),
            (
                (Deferred, false, false, true, stale),
                (true, false, false, Nothing),
            ),
            (
                (Deferred, false, true, true, stale),
                (false, false, false, Deferred),
            ),
            // 強制檢查：Peek／拖移期間保留，不受去抖動影響，清除退避並一定尋找宿主
            (
                (Forced, false, true, false, RECENT),
                (false, false, false, Forced),
            ),
            (
                (Forced, true, true, false, RECENT),
                (false, false, false, Forced),
            ),
            (
                (Forced, false, false, false, RECENT),
                (true, true, true, Nothing),
            ),
            (
                (Forced, true, false, true, RECENT),
                (true, true, true, Nothing),
            ),
            // 重試：退避未到期時連前景訊號也不提早試；到期後不受去抖動影響、不清除退避
            (
                (Retry, false, false, false, stale),
                (false, false, false, Retry),
            ),
            (
                (Retry, true, false, false, stale),
                (false, false, false, Retry),
            ),
            (
                (Retry, false, false, true, RECENT),
                (true, true, false, Nothing),
            ),
            (
                (Retry, false, true, true, RECENT),
                (false, false, false, Retry),
            ),
        ];
        for ((pending, signal, blocked, due, last), (run, locate, reset, next)) in cases {
            let plan = plan_tick(pending, signal, blocked, due, NOW, last);
            assert_eq!(
                plan,
                TickPlan {
                    run,
                    always_locate: locate,
                    reset_backoff: reset,
                    next,
                },
                "pending={pending:?} signal={signal} blocked={blocked} retry_due={due} last={last:?}"
            );
        }
    }

    #[test]
    fn forced_check_survives_a_long_peek_and_then_runs_at_once() {
        let mut pending = PendingCheck::Forced;
        for t in 0..20 {
            let plan = plan_tick(pending, t % 3 == 0, true, true, NOW + t, RECENT);
            assert!(!plan.run);
            pending = plan.next;
        }
        assert_eq!(pending, PendingCheck::Forced);
        let plan = plan_tick(pending, false, false, true, NOW + 20, Some(NOW + 19));
        assert!(plan.run && plan.always_locate && plan.reset_backoff);
    }

    /// 全螢幕暫停中主迴圈約每 `FULLSCREEN_POLL` 醒來一次（可能早幾毫秒，`FP-11`）：每一次都要重新
    /// 查詢全螢幕狀態，否則離開全螢幕要多等一整輪才恢復更新。
    #[test]
    fn every_wake_while_paused_requeries_the_fullscreen_state() {
        let idle = u64::try_from(crate::FULLSCREEN_POLL.as_millis()).unwrap_or(u64::MAX);
        assert!(PAUSE_REQUERY_MS < idle);
        let mut last = Some(0);
        for wake in 1..=10 {
            let now = wake * (idle - 5);
            assert!(
                pause_query_due(false, true, last, now),
                "wake {wake} at {now} ms"
            );
            last = Some(now);
        }
    }
}
