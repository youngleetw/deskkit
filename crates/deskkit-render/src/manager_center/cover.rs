//! 管理中心擋住的桌面範圍。
//!
//! 開著管理中心時，底下的卡片完全看不到，仍以每秒約 30 格播放數值與走勢圖的動畫。這裡在確定看不到的時候
//! 才告訴宿主擋住了哪裡；只要視窗在移動、變淡、切到背景或縮小，就立即收回，宿主馬上把卡片補畫。

#![allow(unsafe_code)]

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

use super::{
    MANAGER_RADIUS_DIP, ManagerHostEvent, Presenter, SIDEBAR_WIDTH_DIP, WindowRuntime,
    WindowVisibility,
};

/// 穩定這麼久才算擋住：進場與拖移後恢復不透明的動畫（最長 280 ms）都已結束。
const STEADY: Duration = Duration::from_millis(400);
/// 側邊欄透出後方內容時的模糊範圍：旁邊的卡片會染到側邊欄的邊緣（DIP）。
const BLUR_REACH_DIP: f32 = 96.0;

/// 從什麼時候起穩定地擋著。
#[derive(Debug, Default)]
pub(super) struct CoverState {
    since: Option<Instant>,
    /// 正在移動、縮放視窗或開著視窗選單
    pub(super) held: bool,
}

impl CoverState {
    /// `opaque` 為這一刻不透明又沒有在動；回傳是否已經穩定。
    fn steady(&mut self, opaque: bool, now: Instant) -> bool {
        if !opaque || self.held {
            self.since = None;
            return false;
        }
        let since = *self.since.get_or_insert(now);
        now.saturating_duration_since(since) >= STEADY
    }
}

/// 視窗矩形中一定不透明的部分：扣掉圓角，以及半透明的側邊欄。`(左, 上, 右, 下)`，像素。
#[allow(clippy::cast_possible_truncation)]
fn opaque_part(window: RECT, scale: f32, material: bool) -> Option<(i32, i32, i32, i32)> {
    let px = |dip: f32| (dip * scale).ceil() as i32;
    let corner = px(MANAGER_RADIUS_DIP);
    let left = if material {
        px(SIDEBAR_WIDTH_DIP + BLUR_REACH_DIP)
    } else {
        corner
    };
    let part = (
        window.left + left,
        window.top + corner,
        window.right - corner,
        window.bottom - corner,
    );
    (part.0 < part.2 && part.1 < part.3).then_some(part)
}

impl WindowRuntime<'_, '_> {
    /// 告訴宿主這一刻擋住的範圍；在 [`ManagerHostEvent::DesktopTick`] 之前呼叫。
    pub(super) fn report_cover(&mut self, hwnd: HWND) {
        let material = match &self.presenter {
            Presenter::Composition(host) => Some(host.has_material),
            _ => None,
        };
        // 不在前景時（例如「顯示桌面」）卡片可能在上面，照常更新
        let opaque = material.is_some()
            && self.ui.window_active
            && !self.done
            && !self.shelf_drag.is_active()
            && self.ui.entrance.current >= 1.0
            && self.visibility(hwnd) == WindowVisibility::Shown;
        let mut area = None;
        if self.ui.cover.steady(opaque, Instant::now()) {
            let mut window = RECT::default();
            // SAFETY: 本執行緒建立的有效視窗；矩形為區域變數。
            if unsafe { GetWindowRect(hwnd, &raw mut window) }.is_ok() {
                area = opaque_part(window, self.metrics.scale, material == Some(true));
            }
        }
        let _ = (self.on_event)(ManagerHostEvent::Covers(area));
    }

    /// 不再擋住任何東西：關閉視窗或開啟系統對話框時。
    pub(super) fn end_cover(&mut self) {
        self.ui.cover = CoverState::default();
        let _ = (self.on_event)(ManagerHostEvent::Covers(None));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_only_after_it_has_been_still_for_a_while() {
        let start = Instant::now();
        let mut state = CoverState::default();
        assert!(!state.steady(true, start), "進場動畫還在播");
        assert!(state.steady(true, start + STEADY));
        // 切到背景、縮小或變淡：立即收回，回來後重新計算
        assert!(!state.steady(false, start + STEADY));
        assert!(!state.steady(true, start + STEADY));
        assert!(state.steady(true, start + STEADY * 2));
        state.held = true;
        assert!(!state.steady(true, start + STEADY * 3), "移動中");
    }

    #[test]
    fn leaves_out_the_corners_and_a_see_through_sidebar() {
        let window = RECT {
            left: 100,
            top: 50,
            right: 1100,
            bottom: 750,
        };
        assert_eq!(opaque_part(window, 1.0, false), Some((116, 66, 1084, 734)));
        let (left, ..) = opaque_part(window, 1.0, true).expect("part");
        assert!(left > 116 && f64::from(left - 100) > f64::from(SIDEBAR_WIDTH_DIP));
        let tiny = RECT {
            right: 120,
            ..window
        };
        assert_eq!(opaque_part(tiny, 1.0, false), None);
    }
}
