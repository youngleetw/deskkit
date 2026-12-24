use super::*;

fn tap(s: &mut Stopwatch, action: &str, at_ms: u64) {
    let _ = s.on_action(action);
    assert!(s.on_wakeup(at_ms), "{action}");
}

#[test]
fn times_come_from_the_wakeup_after_each_tap() {
    let mut s = Stopwatch::default();
    tap(&mut s, "start_pause", 1_000);
    assert!(!s.on_wakeup(1_900));
    assert!(s.on_wakeup(2_000));
    tap(&mut s, "lap", 3_250);
    tap(&mut s, "lap", 8_250);
    // 執行中不能歸零
    assert!(!s.on_action("reset"));
    tap(&mut s, "start_pause", 9_050);
    assert_eq!(
        (s.elapsed_ms(), s.split_ms(0), s.split_ms(1)),
        (8_050, 2_250, 5_000)
    );
    // 停下來以後時間不再走，也不能記下時間
    assert!(!s.on_wakeup(60_000));
    assert!(!s.on_action("lap"));
    assert!(!s.on_wakeup(61_000));
    tap(&mut s, "start_pause", 100_000);
    assert!(s.on_wakeup(101_000));
    assert_eq!((s.elapsed_ms(), s.current_ms()), (9_050, 1_800));
    tap(&mut s, "start_pause", 101_000);
    assert!(s.on_action("reset"));
    assert_eq!((s.elapsed_ms(), s.laps.len(), s.can_reset()), (0, 0, false));
}

#[test]
fn a_running_stopwatch_survives_a_restart_and_a_clock_step_back() {
    let mut s = Stopwatch::default();
    tap(&mut s, "start_pause", 1_000_000);
    tap(&mut s, "lap", 1_010_000);
    let mut again = Stopwatch::default();
    assert!(again.restore(&s.wire()));
    assert!(again.on_wakeup(1_060_000));
    assert_eq!(again.elapsed_ms(), 60_000);
    // 系統時間往回調：接著走，不歸零也不倒退
    assert!(!again.on_wakeup(500_000));
    assert!(again.on_wakeup(505_000));
    assert_eq!(again.elapsed_ms(), 65_000);
    assert!(!again.restore("garbage"));
}

#[test]
fn laps_stop_at_the_limit() {
    let mut s = Stopwatch::default();
    tap(&mut s, "start_pause", 0);
    for n in 1..=99 {
        tap(&mut s, "lap", n * 1_000);
    }
    assert!(!s.on_action("lap"));
    assert!(!s.can_lap());
    assert_eq!(s.laps.len(), MAX_LAPS);
}
