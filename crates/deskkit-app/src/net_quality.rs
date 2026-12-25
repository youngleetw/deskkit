//! 網路品質卡片：量到路由器的來回時間與有沒有回應。
//!
//! - **只到家裡的路由器**：不送任何東西到網際網路。
//! - **只有這種卡片看得見時才量**，每 [`EVERY`] 一次、一次一個 8 位元組的要求；沒有卡片時不醒來。
//! - 紀錄只在記憶體，最多 [`KEEP`] 筆；看不見的那段時間留空，不補值。

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use deskkit_common::package::PackageSource;
use deskkit_desktop::{current_thread_id, wake_thread};
use deskkit_telemetry::gateway_ping::{PingResult, ping_gateway};

use crate::ActiveWidget;

/// 多久量一次。
pub const EVERY: Duration = Duration::from_secs(30);
/// 保留幾筆（15 分鐘）。
const KEEP: usize = 30;
/// 保留幾次沒有回應的時間。
const KEEP_EVENTS: usize = 8;
/// 這麼久以前的不穩不再列出。
const EVENT_AGE_MS: u64 = 3_600_000;
const STATE_KEY: &str = "net_quality_state";

/// 一格紀錄。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// 沒有量
    Gap,
    Seen(PingResult),
}

/// 量過的結果。
#[derive(Debug, Default)]
struct Log {
    slots: VecDeque<Slot>,
    /// 最近一次量的時間（UNIX ms）
    last_ms: u64,
    /// 最近一次有回應的時間（UNIX ms）
    ok_ms: u64,
    /// 沒有回應的時間（UNIX ms），新的在後
    lost_ms: VecDeque<u64>,
}

impl Log {
    fn push(&mut self, slot: Slot) {
        if self.slots.len() >= KEEP {
            self.slots.pop_front();
        }
        self.slots.push_back(slot);
    }

    fn add(&mut self, result: PingResult, now_ms: u64) {
        let every = u64::try_from(EVERY.as_millis()).unwrap_or(30_000);
        if self.last_ms > 0 {
            // 中間沒有量的時間留空
            let missed = (now_ms.saturating_sub(self.last_ms) + every / 2) / every;
            let missed = usize::try_from(missed.saturating_sub(1)).unwrap_or(KEEP);
            for _ in 0..missed.min(KEEP) {
                self.push(Slot::Gap);
            }
        }
        self.last_ms = now_ms;
        self.push(Slot::Seen(result));
        if matches!(result, PingResult::Delay(_)) {
            self.ok_ms = now_ms;
        } else {
            if self.lost_ms.len() >= KEEP_EVENTS {
                self.lost_ms.pop_front();
            }
            self.lost_ms.push_back(now_ms);
        }
        self.lost_ms
            .retain(|at| now_ms.saturating_sub(*at) < EVENT_AGE_MS);
    }

    /// 給小工具的一行：`v1;<紀錄>;<最近有回應的時間>;<沒有回應的時間,…>`，時間是當地的 `時:分`。
    /// 紀錄的每一格是毫秒、`x`（沒有回應）、`n`（沒有連上網路）或 `_`（沒有量）。
    fn wire(&self, offset_minutes: i32) -> String {
        let slots: Vec<String> = self
            .slots
            .iter()
            .map(|slot| match slot {
                Slot::Gap => "_".to_string(),
                Slot::Seen(PingResult::Lost) => "x".to_string(),
                Slot::Seen(PingResult::NoRoute) => "n".to_string(),
                Slot::Seen(PingResult::Delay(ms)) => ms.to_string(),
            })
            .collect();
        let mut lost: Vec<String> = self
            .lost_ms
            .iter()
            .map(|at| clock(*at, offset_minutes))
            .collect();
        // 同一分鐘測兩次都沒有回應，只列一次
        lost.dedup();
        let ok = match self.ok_ms {
            0 => String::new(),
            at => clock(at, offset_minutes),
        };
        format!("v1;{};{ok};{}", slots.join("."), lost.join(","))
    }
}

/// 當地時間的 `時:分`。
fn clock(unix_ms: u64, offset_minutes: i32) -> String {
    let minutes = i64::try_from(unix_ms / 60_000).unwrap_or(0) + i64::from(offset_minutes);
    let of_day = minutes.rem_euclid(1_440);
    format!("{:02}:{:02}", of_day / 60, of_day % 60)
}

struct Host {
    log: Log,
    /// 正在等這一次的結果
    waiting: bool,
    asked_at: Option<Instant>,
    showing: bool,
    replies: Receiver<PingResult>,
    reply_to: Sender<PingResult>,
}

impl Default for Host {
    fn default() -> Self {
        let (reply_to, replies) = channel();
        Self {
            log: Log::default(),
            waiting: false,
            asked_at: None,
            showing: false,
            replies,
            reply_to,
        }
    }
}

thread_local! {
    /// 主執行緒專用。
    static HOST: RefCell<Host> = RefCell::new(Host::default());
}

/// 這張卡片現在要不要量。
fn shows(widget: &ActiveWidget) -> bool {
    let is = |key: &str, wanted: &str| widget.config_values.get(key).is_some_and(|v| v == wanted);
    widget.pkg.source == PackageSource::Bundled
        && widget.package_id() == "com.deskkit.io-network"
        && is("mode", "network")
        && is("network_display_style", "quality")
}

impl Host {
    /// 該量的時候回傳 `true` 並記下時間；上一次還沒有結果時不重複。
    fn should_ask(&mut self, showing: bool, now: Instant) -> bool {
        self.showing = showing;
        let due = self.asked_at.is_none_or(|at| now >= at + EVERY);
        if !showing || self.waiting || !due {
            return false;
        }
        self.waiting = true;
        self.asked_at = Some(now);
        true
    }

    fn next_due(&self) -> Option<Instant> {
        if !self.showing || self.waiting {
            return None;
        }
        self.asked_at.map(|at| at + EVERY)
    }
}

/// 主迴圈每一輪呼叫（桌面未暫停時）。
pub fn step(widgets: &mut [ActiveWidget]) {
    let showing = widgets
        .iter()
        .any(|w| shows(w) && !w.covered && !w.behind.hidden());
    HOST.with_borrow_mut(|host| {
        while let Ok(result) = host.replies.try_recv() {
            host.waiting = false;
            host.log.add(result, crate::current_unix_ms());
        }
        if host.should_ask(showing, Instant::now()) {
            let (reply_to, ui_thread) = (host.reply_to.clone(), current_thread_id());
            let spawned = std::thread::Builder::new()
                .name("deskkit-gateway".to_string())
                .spawn(move || {
                    let _ = reply_to.send(ping_gateway());
                    wake_thread(ui_thread);
                });
            if spawned.is_err() {
                host.waiting = false;
            }
        }
        if !showing || host.log.slots.is_empty() {
            return;
        }
        let line = format!(
            "{STATE_KEY}={}",
            host.log.wire(deskkit_connect::local_utc_offset_minutes())
        );
        for widget in widgets.iter_mut().filter(|w| shows(w)) {
            if widget.sandbox.push_host_state(&line).unwrap_or(false) {
                widget.dirty = true;
            }
        }
    });
}

/// 下一次需要醒來的時間。
pub fn next_due(paused: bool) -> Option<Instant> {
    if paused {
        return None;
    }
    HOST.with_borrow(Host::next_due)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_record_keeps_gaps_losses_and_a_fixed_length() {
        let mut log = Log::default();
        // 1970-01-01 14:00 的兩分鐘後
        let start = (14 * 60 + 2) * 60_000;
        log.add(PingResult::Delay(3), start);
        log.add(PingResult::Lost, start + 30_400);
        // 看不見的 90 秒留空兩格
        log.add(PingResult::Delay(0), start + 120_000);
        assert_eq!(log.wire(0), "v1;3.x._._.0;14:04;14:02");
        for i in 1..=60 {
            log.add(PingResult::NoRoute, start + 120_000 + i * 30_000);
        }
        assert_eq!(log.slots.len(), KEEP);
        assert_eq!(log.lost_ms.len(), KEEP_EVENTS);
        // 離開很久：不會一直補空格
        log.add(PingResult::Delay(5), start + 900_000_000);
        assert_eq!(log.slots.len(), KEEP);
        assert_eq!(log.slots.front(), Some(&Slot::Gap));
        assert!(log.lost_ms.is_empty());
        assert_eq!(clock(0, 480), "08:00");
        assert_eq!(clock(0, -30), "23:30");
    }

    #[test]
    fn one_request_at_a_time_and_only_while_shown() {
        let mut host = Host::default();
        let now = Instant::now();
        assert!(!host.should_ask(false, now));
        assert_eq!(host.next_due(), None);
        assert!(host.should_ask(true, now));
        assert!(!host.should_ask(true, now + EVERY * 2), "還在等上一次");
        host.waiting = false;
        assert_eq!(host.next_due(), Some(now + EVERY));
        assert!(!host.should_ask(true, now + EVERY / 2));
        assert!(host.should_ask(true, now + EVERY));
        host.waiting = false;
        assert!(!host.should_ask(false, now + EVERY * 3));
        assert_eq!(host.next_due(), None, "看不見時不醒來");
    }
}
