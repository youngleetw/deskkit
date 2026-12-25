//! 虛擬桌面自我檢查與自癒（`SC-08`）：小工具一律顯示在每一個虛擬桌面，切換桌面時原地不動。
//!
//! 卡片是 `WS_EX_TOOLWINDOW`、Owner 為桌面宿主（`Progman`／`WorkerW`）的視窗，Windows 不把它當成
//! 「App 視窗」追蹤，所以天生出現在所有虛擬桌面（實測 `GetWindowDesktopId` 對卡片回傳
//! `TYPE_E_ELEMENTNOTFOUND`、`IsWindowOnCurrentVirtualDesktop` 永遠為真）。本模組只負責
//! **確認這件事一直成立**，不搬移任何視窗：
//!
//! - [`ForegroundWatch`]：`SetWinEventHook(EVENT_SYSTEM_FOREGROUND)`，**僅** `WINEVENT_OUTOFCONTEXT`
//!   （不注入任何行程），回呼只設定旗標；切換虛擬桌面會改變前景視窗，事件經 UI 執行緒的訊息
//!   佇列喚醒主迴圈，不需要輪詢；
//! - 純邏輯 [`gate`]／[`plan_guard_action`]／[`LocateBackoff`]／[`log_due`] 決定何時檢查、
//!   是否修復（重新掛上桌面宿主 Owner）。執行期只看 Owner 是否存在與延伸樣式（同處理序的
//!   `GetWindowLongPtrW`／`IsWindow`，微秒級），不在 UI 執行緒跨處理序呼叫 COM；
//! - `VirtualDesktopProbe`（`IVirtualDesktopManager`）只在測試中編譯（日後的 `--diagnose` 再公開）：
//!   對工具視窗它永遠回報「在目前桌面」，偵測不到任何異常，卻要跨處理序呼叫 Explorer（每次約
//!   0.2–0.3 ms，Explorer 卡住時可能拖住 UI 執行緒）。
//!
//! 刻意不做的事：不呼叫 `MoveWindowToDesktop`（工具視窗不受它管理）、不讀未公開的登錄機碼
//! `CurrentVirtualDesktop`、`EVENT_SYSTEM_DESKTOPSWITCH` 是安全桌面切換，與虛擬桌面無關，
//! 只用來在離開螢幕保護程式時立即重新確認是否該暫停。

#![allow(unsafe_code)]

use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::HWND;
#[cfg(test)]
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
#[cfg(test)]
use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_FOREGROUND, GWLP_HWNDPARENT, GetWindowLongPtrW,
    IsWindow, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

#[cfg(test)]
use crate::desktop_icons::ComScopeGuard;

/// 兩次自我檢查之間的最短間隔（毫秒）：連續切換 App 時前景事件很密集，只檢查第一個。
pub const SWITCH_DEBOUNCE_MS: u64 = 150;
/// 修復與失敗日誌的最短間隔（毫秒）：異常狀態持續時不洗版。
pub const GUARD_LOG_INTERVAL_MS: u64 = 60_000;
/// 找不到桌面宿主後第一次重試前的等待（毫秒），之後每次加倍。
pub const LOCATE_BACKOFF_START_MS: u64 = 5_000;
/// 找不到桌面宿主時重試等待的上限（毫秒）。
pub const LOCATE_BACKOFF_CAP_MS: u64 = 300_000;
/// 沒有前景切換時，全螢幕暫停狀態最多每隔多久重新查詢一次（毫秒）。
/// `SHQueryUserNotificationState` 實測每次約 0.5 ms，不在每一次喚醒（例如動畫的每一格）都查。
/// 必須小於主迴圈的閒置等待（1 秒）：否則差幾毫秒未到期的喚醒會讓查詢再晚一整輪（約 2 秒）。
pub const PAUSE_REQUERY_MS: u64 = 500;

/// 卡片相對於目前虛擬桌面的狀態（[`VirtualDesktopProbe`] 的查詢結果；目前只在測試中編譯）。
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardDesktopState {
    /// 在目前虛擬桌面上可見（工具視窗的正常狀態）
    OnCurrent,
    /// Windows 回報卡片不在目前虛擬桌面（卡片被當成 App 視窗追蹤了，屬於異常）
    OffCurrent,
    /// 無法判定（COM 不可用或查詢失敗）
    Unknown,
}

/// 自我檢查後要採取的動作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardAction {
    /// 一切正常，不碰視窗（不重繪、不改 Z 序）
    None,
    /// Owner 已不存在：以最新的桌面宿主重新設定 Owner
    ReattachOwner,
    /// Owner 還在，但視窗樣式已不是工具視窗：只記錄（重新掛上同一個 Owner 修不好樣式，
    /// 還會無謂地改動 Z 順序）
    ReportOnly,
}

/// 依 Owner 是否存在與視窗是否可能被當成 App 視窗決定動作。只有 Owner 確定失效才修復。
#[must_use]
pub const fn plan_guard_action(owner_alive: bool, view_candidate: bool) -> GuardAction {
    if !owner_alive {
        GuardAction::ReattachOwner
    } else if view_candidate {
        GuardAction::ReportOnly
    } else {
        GuardAction::None
    }
}

/// 自上次（`last_ms`）起是否已滿 `interval_ms`；從未發生或時鐘倒退都視為已滿。
#[must_use]
pub const fn interval_elapsed(last_ms: Option<u64>, now_ms: u64, interval_ms: u64) -> bool {
    match last_ms {
        None => true,
        Some(last) => now_ms < last || now_ms - last >= interval_ms,
    }
}

/// 修復／失敗日誌這一次是否該寫（每 [`GUARD_LOG_INTERVAL_MS`] 最多一筆）。
#[must_use]
pub const fn log_due(last_log_ms: Option<u64>, now_ms: u64) -> bool {
    interval_elapsed(last_log_ms, now_ms, GUARD_LOG_INTERVAL_MS)
}

/// 沒有暫停、前景視窗也沒有變時，仍每隔這麼久查一次全螢幕狀態（只在主迴圈本來就醒來時）。
pub const PAUSE_SAFETY_MS: u64 = 5_000;

/// 這一輪是否要重新查詢全螢幕暫停狀態：前景視窗換過、移動或改變大小（切換虛擬桌面、按 F11 都是），
/// 暫停中距上次查詢已滿 [`PAUSE_REQUERY_MS`]（儘快恢復），否則已滿 [`PAUSE_SAFETY_MS`]。
#[must_use]
pub const fn pause_query_due(
    foreground_changed: bool,
    paused: bool,
    last_query_ms: Option<u64>,
    now_ms: u64,
) -> bool {
    let interval = if paused {
        PAUSE_REQUERY_MS
    } else {
        PAUSE_SAFETY_MS
    };
    foreground_changed || interval_elapsed(last_query_ms, now_ms, interval)
}

/// 每一輪主迴圈的檢查閘門結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateDecision {
    /// 沒有訊號：什麼都不做（快速路徑）
    Idle,
    /// Peek 或拖移中：保留訊號，結束後再檢查（修復會把卡片放回底層）
    Defer,
    /// 距上次檢查未滿 [`SWITCH_DEBOUNCE_MS`]：丟棄訊號。Owner 是否存在與切換過程的先後無關，
    /// 剛剛檢查過就不必再查；之後的前景事件或 `TaskbarCreated` 會涵蓋新的變化
    Debounced,
    /// 執行檢查
    Run,
}

/// 檢查閘門：`signal` 為這一輪取到的前景訊號（或先前延後的訊號），`last_run_ms` 為上次檢查時間。
#[must_use]
pub const fn gate(
    signal: bool,
    peeking: bool,
    dragging: bool,
    now_ms: u64,
    last_run_ms: Option<u64>,
) -> GateDecision {
    if !signal {
        GateDecision::Idle
    } else if peeking || dragging {
        GateDecision::Defer
    } else if interval_elapsed(last_run_ms, now_ms, SWITCH_DEBOUNCE_MS) {
        GateDecision::Run
    } else {
        GateDecision::Debounced
    }
}

/// 找不到桌面宿主（`explorer.exe` 尚未啟動或正在重啟）時的重試退避：5 秒起、每次加倍、上限 5 分鐘。
/// 退避期間的前景事件不再嘗試尋找宿主。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LocateBackoff {
    next_try_ms: u64,
    delay_ms: u64,
}

impl LocateBackoff {
    /// 現在是否可以嘗試尋找桌面宿主。
    #[must_use]
    pub const fn may_try(&self, now_ms: u64) -> bool {
        now_ms >= self.next_try_ms
    }

    /// 距下次可以嘗試還有多久（毫秒）；已經可以嘗試時為 0。
    #[must_use]
    pub const fn wait_ms(&self, now_ms: u64) -> u64 {
        self.next_try_ms.saturating_sub(now_ms)
    }

    /// 記錄一次失敗並回傳到下次嘗試前的等待（毫秒）。
    pub const fn record_failure(&mut self, now_ms: u64) -> u64 {
        self.delay_ms = if self.delay_ms == 0 {
            LOCATE_BACKOFF_START_MS
        } else if self.delay_ms >= LOCATE_BACKOFF_CAP_MS / 2 {
            LOCATE_BACKOFF_CAP_MS
        } else {
            self.delay_ms * 2
        };
        self.next_try_ms = now_ms.saturating_add(self.delay_ms);
        self.delay_ms
    }

    /// 找到宿主：清除退避。
    pub const fn record_success(&mut self) {
        self.next_try_ms = 0;
        self.delay_ms = 0;
    }
}

/// 依延伸樣式與 Owner 判斷 Windows 是否可能把視窗當成「App 視窗」（出現在工作列、Alt+Tab，
/// 並被虛擬桌面個別追蹤）。保守判定：只有 `WS_EX_TOOLWINDOW` 或有 Owner（且沒有強制
/// `WS_EX_APPWINDOW`）才視為非 App 視窗。每一張卡片都必須回傳 `false`。
#[must_use]
pub const fn window_is_view_candidate(ex_style: u32, has_owner: bool) -> bool {
    if ex_style & WS_EX_APPWINDOW.0 != 0 {
        return true;
    }
    if ex_style & WS_EX_TOOLWINDOW.0 != 0 {
        return false;
    }
    !has_owner
}

/// 視窗的 Owner（`GWLP_HWNDPARENT`）是否仍是存在的視窗；沒有 Owner 也視為不存在。
#[must_use]
pub fn owner_is_live(hwnd: HWND) -> bool {
    // SAFETY: 唯讀查詢；`GetWindowLongPtrW` 對無效 `hwnd` 回傳 0，`IsWindow` 接受任何值。
    unsafe {
        let owner = GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT);
        owner != 0 && IsWindow(Some(HWND(owner as *mut core::ffi::c_void))).as_bool()
    }
}

/// `IVirtualDesktopManager` 的 RAII 封裝（必須在同一執行緒建立與釋放）。只供測試與診斷：
/// 執行期的自我檢查不使用它（見模組說明）。
///
/// 建立失敗時仍可使用：[`Self::card_state`] 一律回傳 [`CardDesktopState::Unknown`]。
#[cfg(test)]
pub struct VirtualDesktopProbe {
    // 欄位依宣告順序釋放：COM 介面必須先於 `CoUninitialize`（`_com`）釋放
    manager: Option<IVirtualDesktopManager>,
    _com: Option<ComScopeGuard>,
    _ui_thread_only: PhantomData<*const ()>,
}

#[cfg(test)]
impl VirtualDesktopProbe {
    /// 在目前（UI）執行緒建立 `VirtualDesktopManager`。
    #[must_use]
    pub fn create() -> Self {
        let com = ComScopeGuard::enter_sta();
        let manager = com.as_ref().and_then(|_| {
            // SAFETY: 本執行緒已初始化 COM（上方守衛存活期間有效）；以公開 CLSID 建立同處理序物件。
            unsafe { CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL) }.ok()
        });
        Self {
            manager,
            _com: com,
            _ui_thread_only: PhantomData,
        }
    }

    /// COM 物件是否建立成功。
    #[must_use]
    pub const fn is_available(&self) -> bool {
        self.manager.is_some()
    }

    /// 查詢卡片是否在目前虛擬桌面上。
    #[must_use]
    pub fn card_state(&self, hwnd: HWND) -> CardDesktopState {
        let Some(manager) = self.manager.as_ref() else {
            return CardDesktopState::Unknown;
        };
        // SAFETY: `manager` 於 `self` 存活期間有效且在建立它的同一執行緒使用；唯讀查詢。
        match unsafe { manager.IsWindowOnCurrentVirtualDesktop(hwnd) } {
            Ok(on) if on.as_bool() => CardDesktopState::OnCurrent,
            Ok(_) => CardDesktopState::OffCurrent,
            Err(_) => CardDesktopState::Unknown,
        }
    }
}

/// 前景切換旗標：由 `WinEvent` 回呼設定、主迴圈取走。行程內只安裝一個 [`ForegroundWatch`]。
static FOREGROUND_CHANGED: AtomicBool = AtomicBool::new(false);

/// `EVENT_SYSTEM_FOREGROUND` 回呼：只設定旗標，不做任何其他事。
unsafe extern "system" fn on_foreground_event(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time_ms: u32,
) {
    FOREGROUND_CHANGED.store(true, Ordering::Release);
}

/// 前景視窗切換監看（RAII：釋放時 `UnhookWinEvent`）。必須在 UI 執行緒安裝與釋放，
/// 回呼經該執行緒的訊息迴圈送達（會喚醒 `MsgWaitForMultipleObjects`）。
pub struct ForegroundWatch {
    hook: HWINEVENTHOOK,
    /// 切換到或離開安全桌面（鎖定、螢幕保護程式、使用者帳戶控制）；沒有登記成功時不影響前景監看
    desktop_hook: HWINEVENTHOOK,
    _ui_thread_only: PhantomData<*const ()>,
}

impl ForegroundWatch {
    /// 安裝監看；失敗時回傳 `None`。
    #[must_use]
    pub fn install() -> Option<Self> {
        // SAFETY: 處理序外（`WINEVENT_OUTOFCONTEXT`，不注入任何行程）且略過本行程的事件；
        // 回呼為 `'static` 函式，只寫入靜態原子旗標。控制代碼由 `Drop` 解除。
        let watch = |event| unsafe {
            SetWinEventHook(
                event,
                event,
                None,
                Some(on_foreground_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        let hook = watch(EVENT_SYSTEM_FOREGROUND);
        if hook.is_invalid() {
            return None;
        }
        // 安裝前的舊訊號不算數
        FOREGROUND_CHANGED.store(false, Ordering::Release);
        Some(Self {
            hook,
            desktop_hook: watch(EVENT_SYSTEM_DESKTOPSWITCH),
            _ui_thread_only: PhantomData,
        })
    }

    /// 取走並清除「前景已切換」訊號（無訊號時為單一原子操作的快速路徑）。
    #[must_use]
    pub fn take_signal(&self) -> bool {
        FOREGROUND_CHANGED.swap(false, Ordering::AcqRel)
    }
}

impl Drop for ForegroundWatch {
    fn drop(&mut self) {
        // SAFETY: `self.hook` 由 `SetWinEventHook` 於同一執行緒取得且只解除一次。
        unsafe {
            let _ = UnhookWinEvent(self.hook);
            if !self.desktop_hook.is_invalid() {
                let _ = UnhookWinEvent(self.desktop_hook);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drop_preview::DROP_PREVIEW_EX_STYLE;
    use crate::toast_window::TOAST_EX_STYLE;
    use crate::window::CARD_BASE_EX_STYLE;
    use windows::Win32::UI::WindowsAndMessaging::{WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP};

    #[test]
    fn guard_truth_table() {
        let cases = [
            (false, false, GuardAction::ReattachOwner),
            (false, true, GuardAction::ReattachOwner),
            (true, true, GuardAction::ReportOnly),
            (true, false, GuardAction::None),
        ];
        for (alive, view, expected) in cases {
            assert_eq!(
                plan_guard_action(alive, view),
                expected,
                "owner_alive={alive} view_candidate={view}"
            );
        }
    }

    #[test]
    fn gate_table() {
        use GateDecision::{Debounced, Defer, Idle, Run};
        let d = SWITCH_DEBOUNCE_MS;
        // (signal, peeking, dragging, now, last_run, expected)
        let cases = [
            (false, false, false, 10_000, None, Idle),
            (false, true, true, 10_000, Some(9_999), Idle),
            (true, false, false, 10_000, None, Run),
            (true, true, false, 10_000, None, Defer),
            (true, false, true, 10_000, None, Defer),
            (true, true, true, 10_000, Some(9_999), Defer),
            (true, false, false, 10_000, Some(10_000), Debounced),
            (true, false, false, 10_000 + d - 1, Some(10_000), Debounced),
            (true, false, false, 10_000 + d, Some(10_000), Run),
            (true, false, false, 20_000, Some(10_000), Run),
            // 時鐘倒退：照常檢查
            (true, false, false, 1_000, Some(5_000), Run),
        ];
        for (signal, peek, drag, now, last, expected) in cases {
            assert_eq!(
                gate(signal, peek, drag, now, last),
                expected,
                "signal={signal} peek={peek} drag={drag} now={now} last={last:?}"
            );
        }
    }

    #[test]
    fn gate_runs_a_burst_once_and_a_later_signal_again() {
        let mut last = None;
        let mut runs = 0;
        for now in [10_000, 10_001, 10_040, 10_090, 10_149, 20_000] {
            if gate(true, false, false, now, last) == GateDecision::Run {
                runs += 1;
                last = Some(now);
            }
        }
        assert_eq!(runs, 2);
        assert_eq!(last, Some(20_000));
    }

    #[test]
    fn pause_query_runs_on_foreground_change_and_quickly_only_while_paused() {
        let (r, safety) = (PAUSE_REQUERY_MS, PAUSE_SAFETY_MS);
        // (foreground_changed, paused, last_query, now, expected)
        let cases = [
            (false, false, None, 0, true),
            (false, true, Some(1_000), 1_000 + r - 1, false),
            (false, true, Some(1_000), 1_000 + r, true),
            (false, false, Some(1_000), 1_000 + r, false),
            (false, false, Some(1_000), 1_000 + safety, true),
            (true, false, Some(1_000), 1_001, true),
            (false, false, Some(5_000), 1_000, true),
        ];
        for (fg, paused, last, now, expected) in cases {
            assert_eq!(
                pause_query_due(fg, paused, last, now),
                expected,
                "{fg} {paused} {last:?} {now}"
            );
        }
    }

    #[test]
    fn log_throttle_allows_one_line_per_interval() {
        let i = GUARD_LOG_INTERVAL_MS;
        assert!(log_due(None, 0));
        assert!(!log_due(Some(1_000), 1_000));
        assert!(!log_due(Some(1_000), 1_000 + i - 1));
        assert!(log_due(Some(1_000), 1_000 + i));
        assert!(
            log_due(Some(5_000), 1_000),
            "clock going backwards logs again"
        );
    }

    #[test]
    fn locate_backoff_doubles_from_five_seconds_up_to_the_cap() {
        let mut b = LocateBackoff::default();
        assert!(b.may_try(0));
        let mut now = 1_000;
        let mut delays = Vec::new();
        for _ in 0..9 {
            let delay = b.record_failure(now);
            assert!(!b.may_try(now));
            assert_eq!(b.wait_ms(now), delay);
            assert!(!b.may_try(now + delay - 1));
            assert_eq!(b.wait_ms(now + delay), 0);
            assert!(b.may_try(now + delay));
            delays.push(delay);
            now += delay;
        }
        assert_eq!(
            delays,
            [
                5_000, 10_000, 20_000, 40_000, 80_000, 160_000, 300_000, 300_000, 300_000
            ]
        );
        b.record_success();
        assert!(b.may_try(now));
        assert_eq!(b.record_failure(now), LOCATE_BACKOFF_START_MS);
    }

    #[test]
    fn view_candidate_cases() {
        let tool = WS_EX_TOOLWINDOW.0;
        let app = WS_EX_APPWINDOW.0;
        let noact = WS_EX_NOACTIVATE.0;
        assert!(!window_is_view_candidate(tool, false));
        assert!(!window_is_view_candidate(tool, true));
        assert!(!window_is_view_candidate(noact, true));
        assert!(window_is_view_candidate(0, false));
        assert!(window_is_view_candidate(noact, false));
        assert!(window_is_view_candidate(app, false));
        assert!(window_is_view_candidate(app | tool, true));
    }

    /// 回歸鎖：卡片、桌面提示與落點預覽都必須維持工具視窗（顯示在每一個虛擬桌面、`Win+D` 免疫、
    /// 不進工作列與 Alt+Tab）。
    #[test]
    fn desktop_windows_stay_tool_windows_and_never_views() {
        let styles = [
            ("card", CARD_BASE_EX_STYLE.0),
            (
                "card (composited)",
                CARD_BASE_EX_STYLE.0 | WS_EX_NOREDIRECTIONBITMAP.0,
            ),
            ("toast", TOAST_EX_STYLE.0),
            ("drop preview", DROP_PREVIEW_EX_STYLE.0),
        ];
        for (name, style) in styles {
            assert_ne!(
                style & WS_EX_TOOLWINDOW.0,
                0,
                "{name} must keep WS_EX_TOOLWINDOW"
            );
            assert_eq!(
                style & WS_EX_APPWINDOW.0,
                0,
                "{name} must never be an app window"
            );
            for has_owner in [true, false] {
                assert!(!window_is_view_candidate(style, has_owner), "{name}");
            }
        }
    }

    #[test]
    fn owner_of_an_invalid_window_is_not_live() {
        assert!(!owner_is_live(HWND(std::ptr::null_mut())));
    }

    /// 真實建立一張（隱藏、無 Owner 的）卡片視窗：實際樣式仍是工具視窗，且不會被回報為不在目前桌面。
    #[test]
    fn a_real_card_window_is_a_tool_window_on_the_current_desktop() {
        let card = crate::window::WidgetWindow::create(crate::window::WidgetWindowConfig {
            bounds: crate::grid::RectI32::new(-4000, -4000, 120, 120),
            desktop_owner: None,
            use_direct_composition: true,
            pin_to_bottom: true,
            backdrop_mode: crate::window::BackdropMode::SelfBlurredWallpaper,
        })
        .expect("create card window");
        assert_ne!(card.ex_style() & WS_EX_TOOLWINDOW.0, 0);
        assert!(!card.has_owner());
        assert!(!owner_is_live(card.hwnd()));
        assert!(!window_is_view_candidate(card.ex_style(), card.has_owner()));
        // Windows Server／無虛擬桌面服務的 CI 可能回報 `Unknown`；只要求「不是不在目前桌面」
        let probe = VirtualDesktopProbe::create();
        assert_ne!(probe.card_state(card.hwnd()), CardDesktopState::OffCurrent);
        assert_eq!(
            probe.card_state(HWND(std::ptr::null_mut())),
            CardDesktopState::Unknown
        );
    }
}
