//! 被管理中心完全擋住的桌面卡片：資料照常送進小工具，但不播放看不到的動畫，偶爾才重畫一次；
//! 一露出來就直接畫上最新的內容。

#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use deskkit_desktop::RectI32;

use crate::ActiveWidget;

/// 擋住期間仍每隔這麼久畫一次最新的內容（例如從工作列預覽桌面時不會太舊）。
const REFRESH: Duration = Duration::from_secs(5);

/// 露出來這麼久以後才有的變化照常播動畫。
const FRESH: Duration = Duration::from_millis(200);

/// 暫停結束後這麼久以內不播數值動畫：先畫出來的可能還是暫停前的數值，新的一份約 0.3 秒內到。
const CALM: Duration = Duration::from_millis(1_500);

/// 一張卡片被擋住的狀態。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Behind {
    /// 下一次重畫的時間；`None` 表示沒有被擋住
    due: Option<Instant>,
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

    /// 更新是否被擋住。
    pub fn set(&mut self, hidden: bool, now: Instant) {
        if hidden && self.due.is_none() {
            // 擋住前正在播的動畫：立即畫到最後的樣子
            self.due = Some(now);
        } else if !hidden && self.due.take().is_some() {
            self.fresh = Some(now);
        }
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
            Some(due) if now < due => Paint::Later,
            Some(_) => {
                self.due = Some(now + REFRESH);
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

/// 依管理中心擋住的範圍更新每張卡片。`raised` 為卡片暫時浮在其他視窗上面。
pub fn update(widgets: &mut [ActiveWidget], area: Option<(i32, i32, i32, i32)>, raised: bool) {
    let now = Instant::now();
    for w in widgets {
        let hidden = area.filter(|_| !raised).is_some_and(|area| {
            // 進場、換成員與拖移的動畫照常播完
            !w.window.is_dragging()
                && w.glide.is_none()
                && !w.animator.wants_vsync()
                && w.stack.request.is_none()
                && inside(area, w.window.screen_rect(), w.window.outset_px())
        });
        w.behind.set(hidden, now);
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
        card.set(true, start);
        assert!(card.hidden());
        assert_eq!(card.paint(start), Paint::Settled, "收掉進行中的動畫");
        assert_eq!(card.paint(at(33)), Paint::Later);
        card.set(true, at(1_000));
        assert_eq!(card.paint(at(4_900)), Paint::Later);
        assert_eq!(card.paint(at(5_000)), Paint::Settled);
        // 露出來：立即以最新的數值重畫，之後照常播動畫
        card.set(false, at(5_100));
        assert!(!card.hidden());
        assert_eq!(card.paint(at(5_100)), Paint::Settled);
        assert_eq!(card.paint(at(5_133)), Paint::Normal);
        // 露出來時沒有東西要畫：之後的變化照常播動畫
        card.set(true, at(6_000));
        card.set(false, at(6_100));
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
        card.set(true, start);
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
}
