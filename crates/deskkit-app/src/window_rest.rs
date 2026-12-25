//! 被其他程式的視窗整張擋住的卡片休息：什麼時候重新確認，以及什麼時候才相信「真的擋住了」。
//!
//! 沒有自己的計時器：只在主迴圈本來就醒來時確認，視窗縮小、移動、切換時由 Windows 的通知叫醒。
//! 隱藏要連續兩次（相隔半秒）都確定；露出只要一次。視窗的判斷在 [`deskkit_desktop::window_cover`]。

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use deskkit_desktop::MonitorDescriptor;
use deskkit_desktop::window_cover::{
    Card, CoverHooks, Screen, Signals, WindowFacts, covered_cards, foreground_id, forget_moving,
    occluders, read_desk, signals, unchanged,
};

use crate::ActiveWidget;

/// 第一次看到擋住之後，過這麼久仍擋住才休息。
const CONFIRM: Duration = Duration::from_millis(500);
/// 沒有任何通知時，最久這麼久重新看一次全部的視窗（只在本來就醒來時）。
const RESCAN: Duration = Duration::from_secs(5);
/// 休息中，本來就醒來時最快每隔這麼久確認擋住卡片的那幾個視窗沒有動。
const CHECK: Duration = Duration::from_millis(200);
/// 記錄檔最快每隔這麼久寫一次。
const LOG_EVERY: Duration = Duration::from_secs(10);

/// 每張卡片（以視窗代碼識別）的結論。
#[derive(Debug, Default)]
struct Verdicts {
    /// 從什麼時候開始連續看到它被擋住
    since: HashMap<isize, Instant>,
    /// 確定被擋住
    hidden: HashSet<isize>,
}

impl Verdicts {
    fn clear(&mut self) {
        self.since.clear();
        self.hidden.clear();
    }

    /// 記下一次確認的結果。
    fn record(&mut self, seen: impl Iterator<Item = (isize, bool)>, now: Instant) {
        let covered: HashSet<isize> = seen.filter_map(|(card, c)| c.then_some(card)).collect();
        self.since.retain(|card, _| covered.contains(card));
        self.hidden.retain(|card| covered.contains(card));
        for card in covered {
            let since = *self.since.entry(card).or_insert(now);
            if now.saturating_duration_since(since) >= CONFIRM {
                self.hidden.insert(card);
            }
        }
    }

    /// 有卡片等著第二次確認。
    fn waiting(&self) -> bool {
        self.since.len() > self.hidden.len()
    }
}

/// 這一輪要不要重新看全部的視窗。
#[derive(Debug, Clone, Copy)]
struct Moment {
    /// 前景視窗換了，或收到其他視窗的通知
    changed: bool,
    /// 距上次看全部的視窗多久；還沒看過時為 `None`
    since_scan: Option<Duration>,
    /// 有卡片等著第二次確認
    waiting: bool,
}

fn scan_due(m: Moment) -> bool {
    m.changed
        || m.since_scan
            .is_none_or(|t| t >= RESCAN || (m.waiting && t >= CONFIRM))
}

/// 見模組說明。
pub struct WindowRest {
    /// 沒有登記成功或設定檔關閉時為 `None`：全部當作看得到
    hooks: Option<CoverHooks>,
    verdicts: Verdicts,
    seen: Signals,
    front: isize,
    scanned: Option<Instant>,
    checked: Option<Instant>,
    /// 擋住卡片的視窗
    leaning_on: Vec<WindowFacts>,
    logged: Option<(usize, Instant)>,
}

impl WindowRest {
    /// `enabled` 為設定檔的 `rest_behind_windows`。
    #[must_use]
    pub fn new(enabled: bool) -> Self {
        let hooks = enabled.then(CoverHooks::install).flatten();
        tracing::info!(
            active = hooks.is_some(),
            enabled,
            "卡片被其他視窗擋住時休息"
        );
        Self {
            hooks,
            verdicts: Verdicts::default(),
            seen: signals(),
            front: 0,
            scanned: None,
            checked: None,
            leaning_on: Vec::new(),
            logged: None,
        }
    }

    /// 這張卡片是否被其他程式的視窗整張擋住。
    #[must_use]
    pub fn hides(&self, card: isize) -> bool {
        self.verdicts.hidden.contains(&card)
    }

    /// 主迴圈每一輪在推進卡片之前呼叫（桌面沒有暫停時）。
    pub fn tick(
        &mut self,
        now: Instant,
        widgets: &[ActiveWidget],
        monitors: &[MonitorDescriptor],
        peeking: bool,
    ) {
        if self.hooks.is_none() || widgets.is_empty() {
            return;
        }
        let front = foreground_id();
        let front_changed = std::mem::replace(&mut self.front, front) != front;
        if front_changed {
            forget_moving();
        }
        let latest = signals();
        let before = std::mem::replace(&mut self.seen, latest);
        // 開始縮小、正在移動或 DeskKit 自己的 Peek：立即露出來
        if latest.leaving != before.leaving || latest.moving || peeking {
            self.verdicts.clear();
        }
        if !latest.moving && !peeking {
            let mut due = scan_due(Moment {
                changed: front_changed || latest.changes != before.changes,
                since_scan: self.scanned.map(|at| now.saturating_duration_since(at)),
                waiting: self.verdicts.waiting(),
            });
            if !due
                && !self.verdicts.hidden.is_empty()
                && self
                    .checked
                    .is_none_or(|at| now.saturating_duration_since(at) >= CHECK)
            {
                self.checked = Some(now);
                due = !unchanged(&self.leaning_on);
            }
            if due {
                self.scan(now, widgets, monitors);
            }
        }
        self.log(now, widgets.len());
    }

    fn scan(&mut self, now: Instant, widgets: &[ActiveWidget], monitors: &[MonitorDescriptor]) {
        self.scanned = Some(now);
        self.checked = Some(now);
        let screens: Vec<Screen> = monitors
            .iter()
            .map(|m| Screen {
                bounds: m.bounds,
                work: m.work_area,
            })
            .collect();
        let cards: Vec<Card> = widgets
            .iter()
            .map(|w| Card {
                hwnd: card_id(w),
                rect: w.window.screen_rect(),
                outset: w.window.outset_px(),
            })
            .collect();
        let Some(desk) = read_desk() else {
            self.verdicts.clear();
            return;
        };
        let covered = covered_cards(&desk, &screens, &cards);
        self.leaning_on = occluders(&desk, &screens, &cards);
        self.verdicts
            .record(cards.iter().map(|c| c.hwnd).zip(covered), now);
    }

    /// 只記張數，不記是什麼視窗。
    fn log(&mut self, now: Instant, cards: usize) {
        let resting = self.verdicts.hidden.len();
        let (last, at) = self.logged.unzip();
        if last.unwrap_or(0) != resting
            && at.is_none_or(|at| now.saturating_duration_since(at) >= LOG_EVERY)
        {
            self.logged = Some((resting, now));
            tracing::info!(resting, cards, "被其他視窗擋住而休息的卡片數改變");
        }
    }
}

/// 卡片的視窗代碼。
pub fn card_id(widget: &ActiveWidget) -> isize {
    widget.window.hwnd().0 as isize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    #[test]
    fn hiding_needs_two_looks_and_showing_needs_one() {
        let start = Instant::now();
        let mut v = Verdicts::default();
        v.record([(1, true), (2, false)].into_iter(), start);
        assert!(v.hidden.is_empty() && v.waiting());
        v.record([(1, true), (2, false)].into_iter(), at(start, 400));
        assert!(v.hidden.is_empty(), "還不到半秒");
        v.record([(1, true), (2, true)].into_iter(), at(start, 500));
        assert!(v.hidden.contains(&1) && !v.hidden.contains(&2));
        // 露出一次就算，之後重新算時間
        v.record([(1, false), (2, true)].into_iter(), at(start, 600));
        assert!(!v.hidden.contains(&1));
        v.record([(1, true), (2, true)].into_iter(), at(start, 1_000));
        assert!(!v.hidden.contains(&1) && v.hidden.contains(&2));
        assert!(v.waiting());
        // 卡片重建後是新的視窗，不沿用
        v.record([(3, true)].into_iter(), at(start, 2_000));
        assert!(v.hidden.is_empty());
        v.clear();
        assert!(!v.waiting());
    }

    #[test]
    fn windows_are_read_on_changes_and_rarely_otherwise() {
        let due = |changed, ms: Option<u64>, waiting| {
            scan_due(Moment {
                changed,
                since_scan: ms.map(Duration::from_millis),
                waiting,
            })
        };
        assert!(due(false, None, false), "第一次");
        assert!(due(true, Some(10), false));
        assert!(!due(false, Some(1_000), false));
        assert!(!due(false, Some(300), true));
        assert!(due(false, Some(500), true), "第二次確認");
        assert!(due(false, Some(5_000), false));
    }
}
