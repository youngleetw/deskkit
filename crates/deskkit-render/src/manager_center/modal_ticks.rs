//! 系統巢狀訊息迴圈期間的影格。
//!
//! 拖移標題列、縮放、視窗選單與系統對話框時，Windows 在 `DefWindowProcW`（或對話框函式）裡跑自己的
//! 訊息迴圈，`show_manager_center` 的迴圈要等它結束才繼續；桌面小工具與預覽都靠那個迴圈推進，
//! 所以會一起停住。這裡在那段期間用計時器推進同一個影格：
//!
//! - 間隔依上一格的需要決定（動畫中約每個畫面一次，沒有動畫時最多 [`IDLE_PACE_MS`]），
//!   巢狀迴圈結束就停掉，平常沒有計時器。
//! - `WM_TIMER` 的優先順序最低，快速移動滑鼠時可能一直輪不到：`WM_MOVING`／`WM_SIZING` 時也檢查一次。
//! - 每格之後至少空出與這一格相同的時間給滑鼠訊息，桌面忙碌時視窗仍跟得上游標。

#![allow(unsafe_code)]

use std::cell::{Cell, RefMut};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    HTCAPTION, KillTimer, PostMessageW, SetForegroundWindow, SetTimer, WM_CANCELMODE,
    WM_ENTERMENULOOP, WM_ENTERSIZEMOVE, WM_EXITMENULOOP, WM_EXITSIZEMOVE, WM_MOUSEMOVE, WM_MOVING,
    WM_NCLBUTTONDOWN, WM_SIZING, WM_TIMER,
};

use super::sheet::dismiss_popup;
use super::{ManagerHostEvent, ManagerWindowSlot, WindowRuntime, raise_manager_window, shelf_drag};

/// 巢狀迴圈期間推進影格的計時器。
const TICK_TIMER_ID: usize = 9002;
/// 動畫中的間隔。
const BUSY_PACE_MS: u32 = 8;
/// 沒有動畫時的間隔：遙測等執行緒訊息在巢狀迴圈裡會被丟棄，仍要定期查看。
const IDLE_PACE_MS: u32 = 100;
/// 對話框開著而桌面暫停中（隱藏、鎖定、睡眠）時的間隔：只為了接到恢復的指令。
const PAUSED_PACE_MS: u32 = 1_000;

/// 正在執行的巢狀迴圈。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ModalLoop {
    /// 系統檔案對話框與輸入框：只推進桌面，管理中心自己的狀態等對話框關閉後再處理
    Dialog,
    /// 視窗移動、縮放或視窗選單：與平常相同的影格
    Window,
}

/// 巢狀迴圈的狀態。
#[derive(Debug, Default)]
pub(super) struct ModalTicks {
    active: Cell<Option<ModalLoop>>,
    /// 下一格最早的時間
    due: Cell<Option<Instant>>,
}

impl ModalTicks {
    /// 開始推進影格（第一格盡快）。
    pub(super) fn begin(&self, hwnd: HWND, kind: ModalLoop) {
        self.active.set(Some(kind));
        self.due.set(None);
        arm(hwnd, BUSY_PACE_MS);
    }

    /// 停止並移除計時器；沒有在執行時不做事。
    pub(super) fn end(&self, hwnd: HWND) {
        if self.active.take().is_some() {
            // SAFETY: 本執行緒建立的有效視窗；移除自己的計時器。
            unsafe {
                let _ = KillTimer(Some(hwnd), TICK_TIMER_ID);
            }
        }
    }

    fn is_due(&self, now: Instant) -> bool {
        self.due.get().is_none_or(|due| now >= due)
    }
}

/// 下一格之前要等多久：依這一格回報的需要，並至少空出與這一格相同的時間。
fn next_gap(wait_ms: u32, spent: Duration) -> Duration {
    let pace = Duration::from_millis(u64::from(wait_ms.clamp(BUSY_PACE_MS, IDLE_PACE_MS)));
    pace.max(spent.min(Duration::from_millis(u64::from(IDLE_PACE_MS))))
}

fn arm(hwnd: HWND, ms: u32) {
    // SAFETY: 本執行緒建立的有效視窗；同一個編號重設只改變間隔。
    unsafe {
        let _ = SetTimer(Some(hwnd), TICK_TIMER_ID, ms, None);
    }
}

impl<'a, 'b> ManagerWindowSlot<'a, 'b> {
    /// 巢狀迴圈的開始、結束與期間的影格。回傳 `true` 表示訊息已處理完，不再往下傳。
    pub(super) fn on_modal_loop_message(
        &self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> bool {
        match msg {
            WM_NCLBUTTONDOWN if wparam.0 == HTCAPTION as usize => {
                // 按住標題列還沒移動時，系統先等游標移動或約半秒才進入移動迴圈，期間不分派任何訊息。
                // 先放一則滑鼠移動讓它立即進入（訊息由系統的等待取走，不會送到這裡）
                // SAFETY: 投遞到本執行緒建立的有效視窗。
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_MOUSEMOVE, WPARAM(0), lparam);
                }
            }
            WM_ENTERSIZEMOVE | WM_ENTERMENULOOP => self.ticks.begin(hwnd, ModalLoop::Window),
            WM_EXITSIZEMOVE | WM_EXITMENULOOP => self.ticks.end(hwnd),
            WM_MOVING | WM_SIZING if self.ticks.is_due(Instant::now()) => self.modal_tick(hwnd),
            WM_TIMER if wparam.0 == TICK_TIMER_ID => {
                self.modal_tick(hwnd);
                return true;
            }
            _ => {}
        }
        false
    }

    fn modal_tick(&self, hwnd: HWND) {
        let Some(kind) = self.ticks.active.get() else {
            return;
        };
        let started = Instant::now();
        let (frame, gap) = {
            // 借用中（例如桌面事件裡又開了輸入框）：這一格略過，計時器會再來
            let Ok(mut runtime) = self.runtime.try_borrow_mut() else {
                return;
            };
            if kind == ModalLoop::Dialog && runtime.exit_requested() {
                // 系統匣「結束」：對話框（或選擇視窗）關閉後，外層迴圈才能關閉管理中心
                drop(runtime);
                dismiss_popup(hwnd);
                arm(hwnd, IDLE_PACE_MS);
                return;
            }
            match kind {
                ModalLoop::Dialog => (
                    super::FrameOutcome::default(),
                    runtime.dialog_frame(started),
                ),
                ModalLoop::Window => {
                    // 視窗正在移動或縮放：底下的卡片隨時會露出來
                    runtime.ui.cover.held = true;
                    let frame = runtime.pump_frame(hwnd);
                    runtime.ui.cover.held = false;
                    let gap = next_gap(frame.wait_ms, started.elapsed());
                    (frame, gap)
                }
            }
        };
        if frame.release_capture {
            shelf_drag::release_own_capture(hwnd);
        }
        if frame.exit_pending {
            // 結束移動、縮放或選單，讓外層迴圈關閉視窗
            // SAFETY: 投遞到本執行緒建立的有效視窗。
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CANCELMODE, WPARAM(0), LPARAM(0));
            }
        }
        if frame.raise {
            raise_manager_window(hwnd);
        }
        // 影格裡結束了巢狀迴圈：不要把計時器又開起來
        if self.ticks.active.get().is_some() {
            self.ticks.due.set(Some(Instant::now() + gap));
            arm(hwnd, u32::try_from(gap.as_millis()).unwrap_or(IDLE_PACE_MS));
        }
    }

    /// 對話框關閉後：停掉計時器、回到前景並跟上對話框期間桌面上的變更，再處理對話框的結果
    /// （否則結果會連同舊的清單一起送出，把那些變更蓋掉）。管理中心已關閉時回傳 `None`。
    pub(super) fn after_dialog(&self, hwnd: HWND) -> Option<RefMut<'_, WindowRuntime<'a, 'b>>> {
        self.ticks.end(hwnd);
        if self.runtime.borrow().done {
            return None;
        }
        // SAFETY: 本執行緒建立的有效視窗。
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
        let mut runtime = self.runtime.borrow_mut();
        let _ = runtime.follow_desktop(hwnd);
        Some(runtime)
    }
}

impl WindowRuntime<'_, '_> {
    /// 對話框期間的一格：只推進桌面。回傳下一格之前要等多久。
    fn dialog_frame(&mut self, started: Instant) -> Duration {
        self.end_cover();
        if (self.on_event)(ManagerHostEvent::DesktopTick) {
            next_gap(BUSY_PACE_MS, started.elapsed())
        } else if self.desktop_paused() {
            Duration::from_millis(u64::from(PAUSED_PACE_MS))
        } else {
            next_gap(self.idle_wait_ms(), started.elapsed())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gap_follows_the_work_and_leaves_room_for_input() {
        let ms = Duration::from_millis;
        // 動畫中與縮圖忙碌中
        assert_eq!(next_gap(0, ms(1)), ms(8));
        assert_eq!(next_gap(8, ms(1)), ms(8));
        // 下一個期限；沒有期限時仍定期查看
        assert_eq!(next_gap(40, ms(1)), ms(40));
        assert_eq!(next_gap(u32::MAX, ms(1)), ms(100));
        // 一格很久：至少空出一樣久，但不無限拉長
        assert_eq!(next_gap(8, ms(30)), ms(30));
        assert_eq!(next_gap(8, ms(900)), ms(100));
    }
}
