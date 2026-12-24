use deskkit_sdk::notify_stub::{NotifyCall, take_notify_calls};

use super::*;

const CLOCK: Clock = Clock {
    now_ms: None,
    offset_min: Some(480),
};

fn wake(c: &mut Countdown, now_ms: u64) -> bool {
    c.on_wakeup(now_ms, &CLOCK, true)
}

fn schedules() -> Vec<(u64, String)> {
    take_notify_calls()
        .into_iter()
        .filter_map(|call| match call {
            NotifyCall::Schedule {
                at_ms,
                notification,
                ..
            } => Some((at_ms, notification.body)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_run_ends_once_and_stays_until_a_key_is_pressed() {
    let _ = take_notify_calls();
    let mut c = Countdown::default();
    assert!(c.on_action("preset:25", None));
    assert!(c.on_action("start_pause", None));
    assert!(!wake(&mut c, 0));
    assert_eq!(
        schedules(),
        [(1_500_000, "25 分鐘的計時結束了。".to_string())]
    );
    assert!(wake(&mut c, 1_000));
    assert_eq!(c.remaining_secs(), 1_499);
    // 正在跑的時間不會被常用時間或最近的紀錄蓋掉
    assert!(!c.on_action("preset:5", None));
    assert!(!c.on_action("recent:0", None));
    assert!(wake(&mut c, 1_500_000));
    assert_eq!((c.phase, c.remaining_secs()), (Phase::Done, 0));
    assert!(!wake(&mut c, 9_000_000));
    assert_eq!(take_notify_calls(), [] as [NotifyCall; 0]);
    // 重新啟動後還在「時間到」；再按一次開始以同樣長度重來
    let mut again = Countdown::default();
    assert!(again.restore(&c.wire()));
    assert_eq!(again.phase, Phase::Done);
    assert_eq!(
        again.recent,
        [Recent {
            secs: 1_500,
            end_ms: 1_500_000
        }]
    );
    assert!(again.on_action("start_pause", None));
    assert!(again.is_running());
    assert_eq!(again.remaining_secs(), 1_500);
}

/// 計時中按「−」「＋」：結束時間跟著改，連按幾次只重新預約一次。
#[test]
fn stepping_while_running_moves_the_end_and_reschedules_once() {
    let mut c = Countdown::default();
    assert!(c.on_action("start_pause", None));
    assert!(!wake(&mut c, 0));
    let _ = take_notify_calls();
    for _ in 0..10 {
        assert!(c.on_action("more", None));
    }
    assert!(c.on_action("less", None));
    assert_eq!(take_notify_calls(), [] as [NotifyCall; 0]);
    assert_eq!(c.end_ms(), Some(14 * 60_000));
    assert!(!wake(&mut c, 0));
    assert_eq!(schedules().len(), 1);
    // 暫停取消提醒；重設回到設定的長度，不是調整過的
    assert!(c.on_action("start_pause", None));
    assert_eq!(
        take_notify_calls(),
        [NotifyCall::Cancel(END_NOTIFICATION_ID.into())]
    );
    assert!(c.on_action("reset", None));
    assert_eq!((c.phase, c.remaining_secs()), (Phase::Idle, DEFAULT_SECS));
}

#[test]
fn idle_steps_are_one_minute_then_five_and_stop_at_the_limits() {
    let mut c = Countdown::default();
    assert!(c.on_action("set_time", Some("59")));
    assert!(c.on_action("more", None));
    assert!(c.on_action("more", None));
    assert_eq!(c.set_secs, 65 * 60);
    assert!(c.on_action("less", None));
    assert!(c.on_action("less", None));
    assert_eq!(c.set_secs, 59 * 60);
    assert!(c.on_action("set_time", Some("1")));
    assert!(!c.can_step(false));
    assert!(c.on_action("less", None));
    assert_eq!(c.set_secs, 60);
    assert!(c.on_action("set_time", Some("23:59:00")));
    assert!(!c.can_step(true));
}

#[test]
fn typed_time_sets_the_length_or_the_time_left() {
    let _ = take_notify_calls();
    let mut c = Countdown::default();
    assert!(!c.on_action("set_time", Some("abc")));
    assert!(!c.on_action("set_time", None));
    assert!(c.on_action("set_time", Some("3:30")));
    assert_eq!((c.phase, c.remaining_secs()), (Phase::Idle, 210));
    assert!(c.on_action("start_pause", None));
    assert!(!wake(&mut c, 0));
    let _ = take_notify_calls();
    // 計時中輸入新的時間：從現在起跑這麼久，不會停下來
    assert!(c.on_action("set_time", Some("1:30:00")));
    assert!(!wake(&mut c, 10_000));
    assert_eq!(
        schedules(),
        [(5_410_000, "1 小時 30 分的計時結束了。".to_string())]
    );
}

#[test]
fn reminders_can_be_turned_off_and_a_clock_step_back_keeps_counting() {
    let _ = take_notify_calls();
    let mut c = Countdown::default();
    assert!(c.on_action("start_pause", None));
    assert!(!c.on_wakeup(100_000_000, &CLOCK, false));
    assert_eq!(take_notify_calls(), [] as [NotifyCall; 0]);
    assert!(c.on_wakeup(100_060_000, &CLOCK, false));
    assert!(!c.on_wakeup(5_000, &CLOCK, false));
    assert_eq!(c.remaining_secs(), 240);
    assert_eq!(c.end_ms(), Some(245_000));
}

#[test]
fn state_round_trips_and_ignores_garbage() {
    let mut c = Countdown::default();
    for (index, minutes) in [5, 10, 15, 25, 45, 60, 10].into_iter().enumerate() {
        assert!(c.on_action(&format!("preset:{minutes}"), None));
        assert!(c.on_action("start_pause", None));
        let start = u64::try_from(index).unwrap_or(0) * 10_000_000;
        assert!(!wake(&mut c, start));
        assert!(wake(&mut c, start + 9_000_000));
    }
    // 同樣長度只留最近一次，最多五筆
    let lengths: Vec<u32> = c.recent.iter().map(|r| r.secs / 60).collect();
    assert_eq!(lengths, [10, 60, 45, 25, 15]);
    let mut again = Countdown::default();
    assert!(again.restore(&c.wire()));
    assert_eq!(again.wire(), c.wire());
    for bad in ["", "v1", "v1;0;0;0;0;", "v1;60;9;60;0;", "v2;60;0;60;0;"] {
        assert!(!again.restore(bad), "{bad}");
    }
    assert!(again.restore("v1;60;0;60;0;"));
    assert_eq!(again.recent, [] as [Recent; 0]);
}

#[test]
fn presets_accept_loose_input() {
    assert_eq!(parse_presets("5, 10，15、5 0 abc"), [5, 10, 15]);
    assert_eq!(parse_presets(""), DEFAULT_PRESETS);
    assert_eq!(parse_presets("1,2,3,4,5,6,7,8").len(), 6);
}

/// 狀態裡沒有記下當天最長的一次時，由最近的紀錄得出；別天的紀錄不算。
#[test]
fn todays_longest_run_falls_back_to_the_recent_ones() {
    const NOW: u64 = 1_766_642_400_000;
    let day = CLOCK.day_of(NOW);
    let mut c = Countdown::default();
    let yesterday = NOW - 86_400_000;
    let recents = format!("600@{NOW},1500@{NOW},5400@{yesterday}");
    assert!(c.restore(&format!("v1;1500;0;1500;0;{recents};1500")));
    assert_eq!(c.longest_on(day, &CLOCK), 1_500);
    assert!(c.restore(&format!("v1;1500;0;1500;0;{recents};1500;{day}:3000")));
    assert_eq!(c.longest_on(day, &CLOCK), 3_000);
    assert_eq!(c.longest_on(day + 1, &CLOCK), 0);
}
