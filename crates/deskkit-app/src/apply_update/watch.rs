//! 啟動新版並等它就緒（`FP-125`）：新版主迴圈開始時寫入就緒標記，更新程式在時限內等到相符的標記、
//! 之後再觀察一小段時間沒有以錯誤結束，才算成功。
//!
//! 子行程與時鐘都可注入（[`WatchedProcess`]、[`WatchClock`]），「就緒前結束」「就緒後正常結束」
//! 「逾時後結束新版」都有不需要真的啟動程式的單元測試。

#![forbid(unsafe_code)]

use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use deskkit_common::semver::Version;

use super::{
    AFTER_UPDATE_ARG, EXIT_WHEN_READY_ARG, POST_READY_WATCH, READY_FILE_NAME, READY_TIMEOUT,
    read_journal, ready_matches,
};

/// 啟動新版後的觀察結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchCheck {
    /// 已就緒且觀察期內沒有以錯誤結束
    Healthy,
    /// 無法啟動、就緒前就結束，或就緒後以錯誤結束（細節）
    Failed(String),
    /// 沒有在時限內就緒（已結束新版）
    NotReady,
}

/// 被觀察的子行程。
pub trait WatchedProcess {
    /// 已結束時回傳 `Some(是否成功)`，仍在執行時回傳 `None`。
    ///
    /// # Errors
    /// 無法查詢狀態時回傳 I/O 錯誤。
    fn exited(&mut self) -> std::io::Result<Option<bool>>;
    /// 結束子行程並等它真的結束（讓檔案可以被改名回來）。
    fn kill(&mut self);
}

impl WatchedProcess for Child {
    fn exited(&mut self) -> std::io::Result<Option<bool>> {
        Ok(self.try_wait()?.map(|status| status.success()))
    }

    fn kill(&mut self) {
        let _ = Child::kill(self);
        let _ = self.wait();
    }
}

/// 觀察用的時鐘。
pub trait WatchClock {
    /// 從開始觀察到現在的時間。
    fn elapsed(&self) -> Duration;
    /// 等一段時間。
    fn sleep(&mut self, duration: Duration);
}

/// 真實時鐘。
struct RealClock(Instant);

impl WatchClock for RealClock {
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// 觀察的時限。
#[derive(Debug, Clone, Copy)]
pub struct WatchLimits {
    /// 必須在這段時間內就緒
    pub ready_timeout: Duration,
    /// 就緒之後再觀察的時間
    pub post_ready: Duration,
    /// 查詢間隔
    pub poll: Duration,
}

impl Default for WatchLimits {
    fn default() -> Self {
        Self {
            ready_timeout: READY_TIMEOUT,
            post_ready: POST_READY_WATCH,
            poll: Duration::from_millis(200),
        }
    }
}

/// 觀察子行程直到就緒並撐過觀察期、結束，或逾時（逾時時結束它）。
pub fn watch(
    child: &mut dyn WatchedProcess,
    is_ready: &mut dyn FnMut() -> bool,
    clock: &mut dyn WatchClock,
    limits: WatchLimits,
) -> LaunchCheck {
    let mut ready_at: Option<Duration> = None;
    loop {
        let exited = child.exited();
        // 結束前剛好寫了就緒標記（「結束時安裝」的新版就緒後自行結束）：先看一次標記
        if ready_at.is_none() && matches!(exited, Ok(Some(_))) && is_ready() {
            ready_at = Some(clock.elapsed());
        }
        match exited {
            // 就緒後使用者自己結束（例如從系統匣結束）：新版能正常運作
            Ok(Some(true)) if ready_at.is_some() => return LaunchCheck::Healthy,
            Ok(Some(success)) => {
                let when = if ready_at.is_some() {
                    "after ready"
                } else {
                    "before ready"
                };
                return LaunchCheck::Failed(format!("exited {when} (success={success})"));
            }
            Ok(None) => {}
            Err(err) => {
                child.kill();
                return LaunchCheck::Failed(format!("wait: {err}"));
            }
        }
        let now = clock.elapsed();
        match ready_at {
            None if is_ready() => ready_at = Some(now),
            None if now >= limits.ready_timeout => {
                // 卡在對話框或初始化：結束它，讓檔案可以被改名回來
                child.kill();
                return LaunchCheck::NotReady;
            }
            Some(at) if now.saturating_sub(at) >= limits.post_ready => return LaunchCheck::Healthy,
            _ => {}
        }
        clock.sleep(limits.poll);
    }
}

/// 啟動安裝目錄內的主程式（帶 [`AFTER_UPDATE_ARG`]），等它寫入相符版本的就緒標記。
///
/// `exit_when_ready` 為真時新版就緒後自行結束（使用者是在結束 DeskKit 時安裝）。
pub fn launch_and_watch(
    exe: &Path,
    updates_dir: &Path,
    expect: &Version,
    exit_when_ready: bool,
) -> LaunchCheck {
    // 舊的就緒標記一律先刪除；只接受這次啟動的行程、這次換版寫的標記
    let _ = std::fs::remove_file(updates_dir.join(READY_FILE_NAME));
    let swap_id = read_journal(updates_dir).map(|j| j.id).unwrap_or_default();
    let mut command = Command::new(exe);
    command.arg(AFTER_UPDATE_ARG);
    if exit_when_ready {
        command.arg(EXIT_WHEN_READY_ARG);
    }
    if let Some(dir) = exe.parent() {
        command.current_dir(dir);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => return LaunchCheck::Failed(format!("spawn: {err}")),
    };
    let pid = child.id();
    let mut is_ready = || ready_matches(updates_dir, expect, pid, &swap_id);
    watch(
        &mut child,
        &mut is_ready,
        &mut RealClock(Instant::now()),
        WatchLimits::default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    /// 假子行程：在第 `exit_at` 次查詢時以 `success` 結束（`None` 表示不會自己結束）。
    struct FakeChild {
        polls: u32,
        exit_at: Option<(u32, bool)>,
        killed: bool,
    }

    impl WatchedProcess for FakeChild {
        fn exited(&mut self) -> std::io::Result<Option<bool>> {
            self.polls += 1;
            if self.killed {
                return Ok(Some(false));
            }
            Ok(self
                .exit_at
                .filter(|(at, _)| self.polls >= *at)
                .map(|(_, success)| success))
        }

        fn kill(&mut self) {
            self.killed = true;
        }
    }

    /// 假時鐘：`sleep` 只是把時間往前推（與 `is_ready` 共用目前時間）。
    struct FakeClock(Rc<Cell<Duration>>);

    impl WatchClock for FakeClock {
        fn elapsed(&self) -> Duration {
            self.0.get()
        }
        fn sleep(&mut self, duration: Duration) {
            self.0.set(self.0.get() + duration);
        }
    }

    const LIMITS: WatchLimits = WatchLimits {
        ready_timeout: Duration::from_secs(45),
        post_ready: Duration::from_secs(4),
        poll: Duration::from_millis(200),
    };

    /// 回傳結果、是否被結束，以及結束觀察時的假時間。
    fn run(
        exit_at: Option<(u32, bool)>,
        ready_after: Option<Duration>,
    ) -> (LaunchCheck, bool, Duration) {
        let mut child = FakeChild {
            polls: 0,
            exit_at,
            killed: false,
        };
        let now = Rc::new(Cell::new(Duration::ZERO));
        let seen = Rc::clone(&now);
        let mut is_ready = move || ready_after.is_some_and(|at| seen.get() >= at);
        let check = watch(
            &mut child,
            &mut is_ready,
            &mut FakeClock(Rc::clone(&now)),
            LIMITS,
        );
        (check, child.killed, now.get())
    }

    #[test]
    fn exiting_before_ready_fails_even_with_a_success_code() {
        let (check, killed, _) = run(Some((3, true)), None);
        assert!(
            matches!(check, LaunchCheck::Failed(ref d) if d.contains("before ready")),
            "{check:?}"
        );
        assert!(!killed);
        let (check, _, _) = run(Some((3, false)), Some(Duration::from_secs(60)));
        assert!(matches!(check, LaunchCheck::Failed(_)));
    }

    #[test]
    fn ready_then_watch_period_or_clean_exit_is_healthy_but_a_crash_is_not() {
        // 2 秒後就緒，之後一直執行：撐過 4 秒觀察期
        let (check, killed, at) = run(None, Some(Duration::from_secs(2)));
        assert_eq!(check, LaunchCheck::Healthy);
        assert!(!killed);
        assert!(
            at >= Duration::from_secs(6) && at < Duration::from_secs(7),
            "{at:?}"
        );
        // 就緒後正常結束（使用者從系統匣結束）
        let (check, _, _) = run(Some((20, true)), Some(Duration::from_secs(1)));
        assert_eq!(check, LaunchCheck::Healthy);
        // 寫完就緒標記立刻結束（結束時安裝）：同一輪看到結束與標記
        let (check, _, _) = run(Some((6, true)), Some(Duration::from_secs(1)));
        assert_eq!(check, LaunchCheck::Healthy);
        // 就緒後當機
        let (check, _, _) = run(Some((20, false)), Some(Duration::from_secs(1)));
        assert!(
            matches!(check, LaunchCheck::Failed(ref d) if d.contains("after ready")),
            "{check:?}"
        );
    }

    #[test]
    fn never_ready_times_out_and_kills_the_new_build() {
        let (check, killed, at) = run(None, None);
        assert_eq!(check, LaunchCheck::NotReady);
        assert!(
            killed,
            "the stuck build is ended so the folder can be renamed back"
        );
        assert!(at >= LIMITS.ready_timeout && at < LIMITS.ready_timeout + Duration::from_secs(1));
    }
}
