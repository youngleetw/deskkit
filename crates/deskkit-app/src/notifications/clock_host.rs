//! 時區、日光節約與系統時間的調整：通知在下一次到期判斷之前就用新的時間。
//!
//! 主迴圈與管理中心開啟期間的桌面影格共用 [`Notifier::sync_clock`]；只在原本就會醒來的時候比對，
//! 不另外輪詢（系統時間改變時 Windows 會以 `WM_TIMECHANGE` 喚醒主迴圈）。

use std::time::{Duration, Instant};

use super::Notifier;
use crate::stack_desktop::sync_parked_clock;
use crate::{ActiveWidget, PackageRegistry, PersistedLayout};

/// 系統時間與開機時間相差超過這麼多才算被調整（對時的微調不算）。
const STEP_MS: u64 = 5_000;

/// 時區與系統時間上次比對的狀態。
#[derive(Debug, Default)]
pub(super) struct ClockWatch {
    zone_checked: Option<Instant>,
    /// 上次看到的（系統時間, 開機後經過的時間）
    last: Option<(u64, u64)>,
}

impl ClockWatch {
    /// 系統時間自上次以來被調整了多少（往前為正）。`uptime_ms` 含睡眠，所以睡眠醒來不算調整。
    fn step(&mut self, now_ms: u64, uptime_ms: u64) -> Option<i64> {
        let (then, uptime) = self.last.replace((now_ms, uptime_ms))?;
        let expected = then.saturating_add(uptime_ms.saturating_sub(uptime));
        if now_ms.abs_diff(expected) < STEP_MS {
            return None;
        }
        i64::try_from(i128::from(now_ms) - i128::from(expected)).ok()
    }

    /// 時區最多每秒比對一次（兩個無配置的系統呼叫）。
    fn zone_due(&mut self) -> bool {
        let due = self
            .zone_checked
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(1));
        if due {
            self.zone_checked = Some(Instant::now());
        }
        due
    }
}

impl Notifier {
    /// 比對時區與系統時間；有變動時重新推送設定給需要的小工具（含暫存的堆疊成員）。
    ///
    /// 要在 [`Notifier::tick`] 之前呼叫：系統時間往前調時，計時小工具先把結束的時間點往後移並重新預約，
    /// 宿主才不會把還沒結束的計時當成到期。
    pub(crate) fn sync_clock(
        &mut self,
        widgets: &mut [ActiveWidget],
        persisted: &PersistedLayout,
        registry: &PackageRegistry,
    ) {
        let now_ms = crate::current_unix_ms();
        let step = self.clock.step(now_ms, deskkit_desktop::uptime_ms());
        if let Some(step) = step {
            tracing::info!(step_ms = step, "系統時間被調整");
            deskkit_runtime::add_host_clock_step_ms(step);
        }
        let zone = self.clock.zone_due() && self.sync_time_zone(persisted, registry);
        if step.is_none() && !zone {
            return;
        }
        for w in widgets.iter_mut() {
            sync_parked_clock(w, now_ms);
            if !w.pkg.manifest.refresh.local_time {
                continue;
            }
            let kv = crate::serialize_config_kv(&w.config_values);
            let _ = w.sandbox.on_config_changed(&kv);
            if step.is_some() {
                let _ = w.sandbox.on_wakeup(now_ms);
            }
            w.next_wakeup_due_ms = 0;
            w.dirty = true;
        }
    }

    /// 比對時區；變動時重排所有鬧鐘（包含收在堆疊裡、沒有載入的），回傳時差或下一次變動是否改變。
    ///
    /// 日光節約的下一次變動也在這裡更新，鬧鐘與行程提醒據此事先排好變動之後的時間。
    fn sync_time_zone(&mut self, persisted: &PersistedLayout, registry: &PackageRegistry) -> bool {
        let moved = deskkit_runtime::set_host_utc_offset_minutes(
            deskkit_connect::local_utc_offset_minutes(),
        );
        let now_ms = crate::current_unix_ms();
        let ahead = if moved || now_ms.abs_diff(self.zone_checked_ms) >= 6 * 3_600_000 {
            self.zone_checked_ms = now_ms;
            deskkit_runtime::set_host_next_utc_change(deskkit_connect::next_utc_offset_change(
                now_ms,
            ))
        } else {
            false
        };
        if moved || ahead {
            let alarms = persisted.enabled_widgets.iter().filter(|key| {
                registry
                    .get(deskkit_common::package_of(key))
                    .is_some_and(|p| p.manifest.rings_like_an_alarm())
            });
            self.center.lock().alarms.mark_changed(alarms.cloned());
        }
        moved || ahead
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_changed_clock_counts_as_a_step() {
        const T0: u64 = 1_800_000_000_000;
        const HOUR: u64 = 3_600_000;
        let mut watch = ClockWatch::default();
        assert_eq!(watch.step(T0, 1_000), None, "第一次只記下");
        assert_eq!(watch.step(T0 + 60_000, 61_000), None);
        // 睡了八小時：兩個時鐘一起前進
        let morning = T0 + 8 * HOUR;
        assert_eq!(watch.step(morning, 1_000 + 8 * HOUR), None);
        // 對時的微調不算；往前、往回調一小時
        assert_eq!(watch.step(morning + 900, 1_000 + 8 * HOUR), None);
        let forward = watch.step(morning + HOUR, 1_100 + 8 * HOUR);
        assert_eq!(forward, Some(3_600_000 - 1_000));
        assert_eq!(watch.step(morning, 1_100 + 8 * HOUR), Some(-3_600_000));
        assert_eq!(watch.step(morning, 1_100 + 8 * HOUR), None, "只回報一次");
    }

    #[test]
    fn the_time_zone_is_compared_at_most_once_a_second() {
        let mut watch = ClockWatch::default();
        assert!(watch.zone_due());
        assert!(!watch.zone_due());
    }
}
