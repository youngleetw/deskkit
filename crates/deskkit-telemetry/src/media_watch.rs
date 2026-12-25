//! 播放中媒體改變的通知，以及卡片上播放按鈕的命令。
//!
//! 按鈕送出命令後，播放器要一會兒才會真的換歌；太早讀取只會讀到舊的狀態。所以等 Windows 回報改變才讀，
//! 播放器沒有回報時，稍後補讀一次。只讀媒體，其他頻道維持原本的節拍。

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use crate::media_smtc::{MediaControlCommand, control_media_playback};
use crate::volume_watch::VolumeSignal;

/// 命令送達後這麼久還沒有回報就補讀一次。
const FALLBACK: Duration = Duration::from_millis(600);

/// 播放位置的回報最多這麼久處理一次：有些播放器一秒回報好幾次。其間略過的由固定的節拍補上。
const TIMELINE_GAP: Duration = Duration::from_secs(1);

/// 媒體改變的記號；Windows 在自己的執行緒上呼叫 [`Self::report`]。
pub(crate) struct MediaSignal {
    wake: Arc<VolumeSignal>,
    /// Windows 回報過幾次
    reports: Mutex<u64>,
    reported: Condvar,
    /// 換成另一個播放器
    player_changed: AtomicBool,
    /// 上次處理播放位置回報的時間
    timeline_at: Mutex<Option<Instant>>,
    /// 播放器拒絕了跳轉
    seek_refused: AtomicBool,
}

impl MediaSignal {
    pub(crate) fn new(wake: Arc<VolumeSignal>) -> Arc<Self> {
        Arc::new(Self {
            wake,
            reports: Mutex::new(0),
            reported: Condvar::new(),
            player_changed: AtomicBool::new(false),
            timeline_at: Mutex::new(None),
            seek_refused: AtomicBool::new(false),
        })
    }

    fn count(&self) -> u64 {
        *self.reports.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Windows 回報媒體改變。
    pub(crate) fn report(&self) {
        *self.reports.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.reported.notify_all();
        self.wake.notify(false);
    }

    /// Windows 回報播放位置改變：第一則立即讀取，接連而來的合併。
    pub(crate) fn report_timeline(&self, now: Instant) {
        let mut last = self
            .timeline_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if last.is_some_and(|at| now.saturating_duration_since(at) < TIMELINE_GAP) {
            return;
        }
        *last = Some(now);
        drop(last);
        self.report();
    }

    /// Windows 回報換成另一個播放器。
    pub(crate) fn report_player(&self) {
        self.player_changed.store(true, Ordering::Release);
        self.report();
    }

    /// 自上次詢問以來是否換過播放器。
    pub(crate) fn take_player_change(&self) -> bool {
        self.player_changed.swap(false, Ordering::AcqRel)
    }

    /// 自上次詢問以來是否被拒絕過跳轉。
    pub(crate) fn take_seek_refused(&self) -> bool {
        self.seek_refused.swap(false, Ordering::AcqRel)
    }

    /// 自上次詢問以來是否要重新讀取。
    pub(crate) fn take(&self) -> bool {
        self.wake.take()
    }

    /// 執行命令；期間與之後的 `fallback` 內都沒有回報時補讀一次。
    fn run(&self, command: impl FnOnce(), fallback: Duration) {
        let before = self.count();
        command();
        let reports = self.reports.lock().unwrap_or_else(PoisonError::into_inner);
        let (reports, _) = self
            .reported
            .wait_timeout_while(reports, fallback, |count| *count == before)
            .unwrap_or_else(PoisonError::into_inner);
        let silent = *reports == before;
        drop(reports);
        if silent {
            self.wake.notify(false);
        }
    }
}

impl MediaSignal {
    /// 執行跳轉（回傳播放器是否接受）。被拒絕時立即讀取，卡片才會收起旋鈕；接受時除了照 [`Self::run`]
    /// 等回報，過一會兒再讀一次：第一則回報可能還是跳轉之前的位置。
    fn run_seek(&self, seek: impl FnOnce() -> bool, fallback: Duration) {
        let mut accepted = false;
        self.run(
            || {
                accepted = seek();
                if !accepted {
                    self.seek_refused.store(true, Ordering::Release);
                    self.report();
                }
            },
            fallback,
        );
        if accepted {
            std::thread::sleep(fallback);
            self.wake.notify(false);
        }
    }
}

/// 目前的遙測執行緒的記號。
static CURRENT: Mutex<Weak<MediaSignal>> = Mutex::new(Weak::new());

pub(crate) fn set_current(signal: &Arc<MediaSignal>) {
    *CURRENT.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(signal);
}

/// 在背景把播放命令交給目前的播放器；改變後的狀態由遙測只讀媒體送回，不必另外要求更新。
pub fn send_media_command(command: MediaControlCommand) {
    let signal = CURRENT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .upgrade();
    let _ = std::thread::Builder::new()
        .name("deskkit-smtc-ctrl".to_string())
        .spawn(move || {
            let act = || control_media_playback(command);
            match (signal, command) {
                (Some(signal), MediaControlCommand::Seek { .. }) => signal.run_seek(act, FALLBACK),
                (Some(signal), _) => signal.run(
                    || {
                        act();
                    },
                    FALLBACK,
                ),
                (None, _) => {
                    act();
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal() -> Arc<MediaSignal> {
        MediaSignal::new(VolumeSignal::new(Arc::new(AtomicBool::new(false)), None))
    }

    #[test]
    fn a_command_is_read_back_after_the_player_reports_it() {
        let signal = signal();
        // 命令還沒做完之前不讀取：那時仍是舊的狀態
        signal.run(
            || {
                assert!(!signal.take());
                signal.report();
                assert!(signal.take(), "回報後立即讀取");
            },
            Duration::from_secs(20),
        );
        // 已經回報過：不等待，也不多讀一次
        assert!(!signal.take());
    }

    #[test]
    fn a_seek_is_read_back_and_a_refusal_is_remembered_once() {
        let signal = signal();
        signal.run_seek(
            || {
                signal.report();
                assert!(signal.take());
                true
            },
            Duration::from_millis(5),
        );
        assert!(signal.take(), "稍後再讀一次");
        assert!(!signal.take_seek_refused());

        signal.run_seek(|| false, Duration::from_secs(20));
        assert!(signal.take(), "被拒絕時不等待");
        assert!(signal.take_seek_refused());
        assert!(!signal.take_seek_refused());
    }

    #[test]
    fn a_flood_of_position_reports_is_read_once_a_second() {
        let signal = signal();
        let start = Instant::now();
        let reads = (0..100)
            .filter(|step| {
                signal.report_timeline(start + Duration::from_millis(step * 50));
                signal.take()
            })
            .count();
        assert_eq!(reads, 5, "五秒內每秒 20 則");
    }

    #[test]
    fn a_silent_player_is_read_once_after_a_short_wait() {
        let signal = signal();
        signal.run(|| assert!(!signal.take()), Duration::from_millis(5));
        assert!(signal.take());
        assert!(!signal.take());
    }
}
