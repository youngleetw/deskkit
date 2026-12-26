//! 被管理中心或其他程式的視窗完全擋住的桌面卡片：資料照常送進小工具，但不播放看不到的動畫。
//! 在管理中心後面偶爾才重畫一次；在其他視窗後面每次有新資料仍畫一次（少了動畫的那些格），
//! 因為視窗離開時不一定有通知，畫面必須本來就是最新的。一露出來就直接畫上最新的內容。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use deskkit_desktop::RectI32;

use crate::ActiveWidget;
use crate::window_rest::{WindowRest, card_id};

/// 擋住期間仍每隔這麼久畫一次最新的內容（例如從工作列預覽桌面時不會太舊）。
const REFRESH: Duration = Duration::from_secs(5);

/// 在其他程式的視窗後面，兩次重畫至少隔這麼久。
const WINDOW_REFRESH: Duration = Duration::from_millis(400);

/// 露出來這麼久以後才有的變化照常播動畫。
const FRESH: Duration = Duration::from_millis(200);

/// 暫停結束後這麼久以內不播數值動畫：先畫出來的可能還是暫停前的數值，新的一份約 0.3 秒內到。
const CALM: Duration = Duration::from_millis(1_500);

/// 被什麼擋住。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cover {
    /// 管理中心：移動或關閉時一定知道
    Manager,
    /// 其他程式的視窗
    Windows,
}

/// 一張卡片被擋住的狀態。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Behind {
    /// 下一次重畫的時間；`None` 表示沒有被擋住
    due: Option<Instant>,
    /// 被其他程式的視窗擋住（`due` 有值時才有意義）
    by_windows: bool,
    /// 有內容等著畫
    pending: bool,
    /// 剛露出來：下一次重畫直接顯示最新的數值，不從舊的數值慢慢變過去
    fresh: Option<Instant>,
    /// 暫停（鎖定、螢幕關閉、全螢幕…）剛結束：在這之前都直接顯示最新的數值
    calm_until: Option<Instant>,
}

/// 現在要怎麼畫。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paint {
    /// 照常
    Normal,
    /// 直接畫上目前的數值，沒有動畫
    Settled,
    /// 看不到，先不畫（要畫的內容留著）
    Later,
}

impl Behind {
    /// 是否被擋住：不必為它的動畫喚醒。
    #[must_use]
    pub const fn hidden(&self) -> bool {
        self.due.is_some()
    }

    /// 是否被其他程式的視窗擋住。
    #[must_use]
    pub const fn by_windows(&self) -> bool {
        self.due.is_some() && self.by_windows
    }

    /// 在其他程式的視窗後面有內容等著畫：該醒來畫的時間。
    #[must_use]
    pub fn pending_due(&self) -> Option<Instant> {
        self.due.filter(|_| self.pending && self.by_windows)
    }

    /// 更新被什麼擋住；`None` 為看得到。回傳是否剛露出來。
    pub fn set(&mut self, cover: Option<Cover>, now: Instant) -> bool {
        let by_windows = cover == Some(Cover::Windows);
        if cover.is_some() {
            // 擋住前正在播的動畫：立即畫到最後的樣子。從管理中心後面換到其他視窗後面時，補上略過的內容
            if self.due.is_none() || (by_windows && !self.by_windows) {
                self.due = Some(now);
            }
            self.by_windows = by_windows;
            return false;
        }
        self.pending = false;
        let shown = self.due.take().is_some();
        if shown {
            self.fresh = Some(now);
        }
        shown
    }

    /// 暫停結束，卡片又看得見了：接下來的更新直接顯示，不播追趕的動畫。
    pub fn returned(&mut self, now: Instant) {
        self.calm_until = Some(now + CALM);
    }

    /// 畫面沒有了（表面剛重建）：被擋住也不等，下一幀就畫。
    pub fn repaint(&mut self, now: Instant) {
        if let Some(due) = &mut self.due {
            *due = now;
        }
    }

    /// 要重畫時決定怎麼畫。
    pub fn paint(&mut self, now: Instant) -> Paint {
        match self.due {
            Some(due) if now < due => {
                self.pending = true;
                Paint::Later
            }
            Some(_) => {
                self.pending = false;
                self.due = Some(
                    now + if self.by_windows {
                        WINDOW_REFRESH
                    } else {
                        REFRESH
                    },
                );
                Paint::Settled
            }
            None if self.calm_until.is_some_and(|until| now < until) => {
                self.fresh = None;
                Paint::Settled
            }
            None => match self.fresh.take() {
                Some(at) if now.saturating_duration_since(at) < FRESH => Paint::Settled,
                _ => Paint::Normal,
            },
        }
    }
}

/// `card`（連同 `outset` 寬的投影）整張在 `area` 裡面。
const fn inside(area: (i32, i32, i32, i32), card: RectI32, outset: i32) -> bool {
    card.width > 0
        && card.height > 0
        && card.x - outset >= area.0
        && card.y - outset >= area.1
        && card.x + card.width + outset <= area.2
        && card.y + card.height + outset <= area.3
}

/// 依管理中心擋住的範圍與其他程式的視窗更新每張卡片。`raised` 為卡片暫時浮在其他視窗上面。
pub fn update(
    widgets: &mut [ActiveWidget],
    area: Option<(i32, i32, i32, i32)>,
    raised: bool,
    windows: &WindowRest,
) {
    let now = Instant::now();
    for w in widgets {
        // 進場、換成員與拖移的動畫照常播完
        let busy = raised
            || w.window.is_dragging()
            || w.glide.is_some()
            || w.animator.wants_vsync()
            || w.stack.request.is_some();
        let cover = if busy {
            None
        } else if windows.hides(card_id(w)) {
            Some(Cover::Windows)
        } else {
            area.filter(|area| inside(*area, w.window.screen_rect(), w.window.outset_px()))
                .map(|_| Cover::Manager)
        };
        if w.behind.set(cover, now) {
            // 擋住時每秒才更新一次的指針與倒數：露出來的這一幀就跟上
            w.next_wakeup_due_ms = 0;
        }
    }
}

/// 小工具要求的下一次喚醒；看不到時不必每一幀都更新（類比時鐘的秒針），整秒一次就好。
/// 鬧鐘與計時的通知由宿主另外排程，不受影響。
#[must_use]
pub const fn calmer_wakeup(hidden: bool, now_ms: u64, due_ms: u64) -> u64 {
    if hidden && due_ms.saturating_sub(now_ms) <= crate::LIVE_VSYNC_WINDOW_MS {
        (now_ms / 1_000 + 1) * 1_000
    } else {
        due_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_cards_paint_rarely_and_show_the_latest_at_once() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut card = Behind::default();
        assert_eq!(card.paint(start), Paint::Normal);
        card.set(Some(Cover::Manager), start);
        assert!(card.hidden());
        assert_eq!(card.paint(start), Paint::Settled, "收掉進行中的動畫");
        assert_eq!(card.paint(at(33)), Paint::Later);
        card.set(Some(Cover::Manager), at(1_000));
        assert_eq!(card.paint(at(4_900)), Paint::Later);
        assert_eq!(card.paint(at(5_000)), Paint::Settled);
        // 露出來：立即以最新的數值重畫，之後照常播動畫
        card.set(None, at(5_100));
        assert!(!card.hidden());
        assert_eq!(card.paint(at(5_100)), Paint::Settled);
        assert_eq!(card.paint(at(5_133)), Paint::Normal);
        // 露出來時沒有東西要畫：之後的變化照常播動畫
        card.set(Some(Cover::Manager), at(6_000));
        card.set(None, at(6_100));
        assert_eq!(card.paint(at(6_900)), Paint::Normal);
    }

    #[test]
    fn a_card_that_returns_from_a_pause_shows_the_new_values_without_catching_up() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut card = Behind::default();
        card.returned(start);
        // 第一次是立即喚醒的重畫，第二次是新讀到的數值
        assert_eq!(card.paint(start), Paint::Settled);
        assert_eq!(card.paint(at(300)), Paint::Settled);
        assert_eq!(card.paint(at(1_500)), Paint::Normal, "之後照常播動畫");
    }

    #[test]
    fn a_rebuilt_card_is_painted_at_once_even_when_hidden() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut card = Behind::default();
        card.repaint(start);
        assert!(!card.hidden());
        card.set(Some(Cover::Manager), start);
        assert_eq!(card.paint(start), Paint::Settled);
        assert_eq!(card.paint(at(100)), Paint::Later);
        card.repaint(at(200));
        assert_eq!(card.paint(at(200)), Paint::Settled);
        assert_eq!(card.paint(at(300)), Paint::Later, "只多畫這一次");
    }

    #[test]
    fn a_partly_visible_card_is_not_hidden() {
        let area = (100, 100, 900, 700);
        let card = |x, y| RectI32::new(x, y, 200, 200);
        assert!(inside(area, card(120, 120), 16));
        assert!(!inside(area, card(110, 120), 16), "投影露出來");
        assert!(!inside(area, card(600, 520), 16));
        assert!(!inside(area, RectI32::new(300, 300, 0, 0), 0), "沒有矩形");
    }

    #[test]
    fn a_card_behind_other_windows_stays_current_without_animating() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut card = Behind::default();
        assert!(!card.set(Some(Cover::Windows), start));
        assert!(card.hidden() && card.by_windows());
        assert_eq!(card.paint(start), Paint::Settled);
        assert_eq!(card.pending_due(), None, "沒有內容等著畫就不醒來");
        // 太快又有新內容：先等著，到時一定會畫
        assert_eq!(card.paint(at(100)), Paint::Later);
        assert_eq!(card.pending_due(), Some(at(400)));
        assert_eq!(card.paint(at(400)), Paint::Settled);
        assert_eq!(card.pending_due(), None);
        // 每一拍的新資料都立即畫上，視窗無論何時離開都是最新的
        for beat in 1..5 {
            assert_eq!(card.paint(at(1_000 * beat)), Paint::Settled);
        }
        assert_eq!(card.paint(at(4_100)), Paint::Later);
        assert!(card.set(None, at(4_200)), "剛露出來");
        assert!(!card.hidden() && !card.by_windows());
        assert_eq!(card.pending_due(), None);
        assert_eq!(card.paint(at(4_200)), Paint::Settled, "等著的內容立即畫上");
        assert_eq!(card.paint(at(4_300)), Paint::Normal);
        assert!(!card.set(None, at(4_400)));
    }

    #[test]
    fn moving_from_the_manager_to_another_window_catches_up_at_once() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut card = Behind::default();
        card.set(Some(Cover::Manager), start);
        assert_eq!(card.paint(start), Paint::Settled);
        assert_eq!(card.paint(at(1_000)), Paint::Later);
        assert_eq!(card.pending_due(), None, "管理中心後面不為它醒來");
        card.set(Some(Cover::Windows), at(1_100));
        assert_eq!(card.pending_due(), Some(at(1_100)));
        assert_eq!(card.paint(at(1_100)), Paint::Settled);
    }

    #[test]
    fn only_frame_by_frame_wakeups_slow_down_while_hidden() {
        assert_eq!(calmer_wakeup(true, 10_200, 10_216), 11_000);
        assert_eq!(calmer_wakeup(true, 10_200, 10_100), 11_000);
        assert_eq!(calmer_wakeup(true, 10_200, 10_900), 10_900, "其他預約準時");
        assert_eq!(calmer_wakeup(false, 10_200, 10_216), 10_216);
    }
}
