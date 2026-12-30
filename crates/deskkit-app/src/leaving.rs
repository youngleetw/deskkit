//! 正在離開桌面的卡片：移除、改尺寸或切換情境時，舊的卡片原地淡出並略為縮小。
//!
//! 小工具的沙盒在淡出之前就釋放，這裡只剩視窗與最後一次畫好的表面；淡出由 DirectComposition 完成，
//! 不重畫內容。同一個實例可以同時有新的卡片正在淡入。視窗屬於 UI 執行緒，所以放在執行緒區域變數。

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::time::{Duration, Instant};

use deskkit_desktop::WidgetWindow;
use deskkit_render::{SharedGpuDevice, WidgetAnimator, WidgetSurface};

use super::ActiveWidget;

/// 淡出的上限：到期一律銷毀，即使沒有畫格推進。
const LIMIT: Duration = Duration::from_millis(450);

struct Leaving {
    window: WidgetWindow,
    surface: WidgetSurface,
    animator: WidgetAnimator,
    until: Instant,
}

thread_local! {
    static CARDS: RefCell<Vec<Leaving>> = const { RefCell::new(Vec::new()) };
}

/// 收掉一張卡片：立即釋放沙盒（尚未寫入的資料同時落盤），看得到的再淡出，看不到的直接銷毀。
pub(super) fn retire(w: ActiveWidget) {
    let visible = !w.covered && !w.behind.hidden() && !w.last_nodes.is_empty();
    let ActiveWidget {
        sandbox,
        stack,
        window,
        surface,
        ..
    } = w;
    drop(sandbox);
    drop(stack);
    if let Some(surface) = surface.filter(|_| visible) {
        fade_out(window, surface);
    }
}

fn fade_out(mut window: WidgetWindow, surface: WidgetSurface) {
    // 不能再被拖走
    window.set_locked(true);
    let mut animator = WidgetAnimator::new_with_entrance(false);
    animator.start_exit();
    let until = Instant::now() + LIMIT;
    CARDS.with_borrow_mut(|cards| {
        cards.push(Leaving {
            window,
            surface,
            animator,
            until,
        });
    });
}

/// 還有卡片在淡出：主迴圈以垂直同步推進。
pub(super) fn active() -> bool {
    CARDS.with_borrow(|cards| !cards.is_empty())
}

/// 推進一格；看不見或到期的立即銷毀。回傳是否還有卡片在淡出。
pub(super) fn step(gpu: &SharedGpuDevice) -> bool {
    CARDS.with_borrow_mut(|cards| {
        if cards.is_empty() {
            return false;
        }
        let now = Instant::now();
        cards.retain_mut(|card| {
            let _ = card.animator.advance(&[], now);
            let shown = now < card.until
                && !card.animator.exit_finished()
                && card
                    .surface
                    .set_exit_motion(card.animator.opacity(), card.animator.scale())
                    .is_ok();
            if !shown {
                card.window.hide();
            }
            shown
        });
        if gpu.commit().is_err() {
            cards.clear();
        }
        !cards.is_empty()
    })
}

/// 立即銷毀全部：暫停（隱藏、鎖定、睡眠、全螢幕）、重建 GPU 裝置與結束程式之前。
pub(super) fn clear() {
    CARDS.with_borrow_mut(Vec::clear);
}

#[cfg(test)]
mod tests {
    use deskkit_desktop::{BackdropMode, RectI32, WidgetWindowConfig};

    use super::*;

    /// 沒有桌面合成的環境（部分 CI）建立不了表面：回傳 `false`。
    fn leave(gpu: &SharedGpuDevice) -> bool {
        let window = WidgetWindow::create(WidgetWindowConfig {
            bounds: RectI32::new(-4000, -4000, 160, 160),
            desktop_owner: None,
            use_direct_composition: true,
            pin_to_bottom: true,
            backdrop_mode: BackdropMode::SelfBlurredWallpaper,
        })
        .expect("window");
        let (w, h) = window.surface_size_px();
        let Ok(surface) = WidgetSurface::attach(gpu, window.hwnd(), w, h) else {
            return false;
        };
        fade_out(window, surface);
        true
    }

    /// 淡出完視窗與表面都放掉，主迴圈不再以垂直同步推進；暫停時立即銷毀。
    #[test]
    fn a_leaving_card_fades_and_is_gone_well_before_the_limit() {
        let gpu = SharedGpuDevice::new_warp().expect("gpu");
        assert!(!active() && !step(&gpu));
        if !leave(&gpu) {
            return;
        }
        assert!(leave(&gpu));
        assert!(active());
        let started = Instant::now();
        let mut frames = 0;
        while step(&gpu) {
            frames += 1;
            std::thread::sleep(Duration::from_millis(8));
        }
        assert!(frames >= 3, "淡出了 {frames} 格");
        assert!(started.elapsed() < LIMIT + Duration::from_millis(200));
        assert!(!active());

        assert!(leave(&gpu));
        clear();
        assert!(!active() && !step(&gpu));
    }
}
