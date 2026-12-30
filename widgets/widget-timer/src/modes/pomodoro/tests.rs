use deskkit_sdk::notify_stub::{NotifyCall, pending_notification_ids, take_notify_calls};
use deskkit_sdk::{ClickAction, Urgency};

use super::*;

const SAVED_CONFIG: &str = "phase = work\nwork_minutes = 25\ndisplay_style = ring_focus";
const CLOCK: Clock = Clock {
    now_ms: None,
    offset_min: Some(480),
};

fn started(config: &str) -> PomodoroMode {
    let mut p = PomodoroMode::default();
    p.init(config);
    p
}

fn wake(p: &mut PomodoroMode, now_ms: u64) -> bool {
    p.on_wakeup(now_ms, &CLOCK, true)
}

fn schedules(calls: &[NotifyCall]) -> Vec<(u64, String)> {
    calls
        .iter()
        .filter_map(|c| match c {
            NotifyCall::Schedule {
                id,
                at_ms,
                notification,
            } => {
                assert_eq!(id, PHASE_END_NOTIFICATION_ID);
                assert_eq!(notification.urgency, Urgency::TimeSensitive);
                assert_eq!(notification.on_click, ClickAction::RevealWidget);
                assert_eq!(notification.expires_after_secs, Some(600));
                Some((*at_ms, notification.title.clone()))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn starting_schedules_the_phase_end_and_pausing_cancels_it() {
    let _ = take_notify_calls();
    let mut p = started(SAVED_CONFIG);
    assert!(p.on_action("start_pause"));
    assert!(!wake(&mut p, 1_000));
    let end = 1_000 + 25 * 60 * 1_000;
    assert_eq!(
        schedules(&take_notify_calls()),
        vec![(end, "專注結束".to_string())]
    );
    // 每秒的喚醒不再重複預約
    assert!(wake(&mut p, 2_000));
    assert!(wake(&mut p, 3_000));
    assert_eq!(take_notify_calls().len(), 0);
    // 暫停：取消；繼續：以新的結束時間點重新預約
    assert!(p.on_action("start_pause"));
    assert_eq!(
        take_notify_calls(),
        vec![NotifyCall::Cancel("phase-end".into())]
    );
    assert_eq!(pending_notification_ids().len(), 0);
    assert!(p.on_action("start_pause"));
    assert!(!wake(&mut p, 10_000));
    let calls = take_notify_calls();
    assert_eq!(schedules(&calls).len(), 1);
    assert_eq!(
        schedules(&calls)[0].0,
        10_000 + u64::from(p.remaining_secs()) * 1_000
    );
    // 重置與切換階段都取消
    assert!(p.on_action("reset"));
    assert_eq!(
        take_notify_calls(),
        vec![NotifyCall::Cancel("phase-end".into())]
    );
    assert!(p.on_action("start_pause"));
    assert!(!wake(&mut p, 20_000));
    let _ = take_notify_calls();
    assert!(p.on_action("switch_phase"));
    assert_eq!(
        take_notify_calls(),
        vec![NotifyCall::Cancel("phase-end".into())]
    );
    // 管理中心改階段（計時中）也取消
    assert!(p.on_action("start_pause"));
    assert!(!wake(&mut p, 30_000));
    let _ = take_notify_calls();
    p.apply_config("phase = long_break\nwork_minutes = 25");
    assert_eq!(
        take_notify_calls(),
        vec![NotifyCall::Cancel("phase-end".into())]
    );
}

#[test]
fn finishing_a_phase_never_notifies_directly_and_keeps_the_host_schedule() {
    let _ = take_notify_calls();
    let mut p = started(SAVED_CONFIG);
    assert!(p.on_action("start_pause"));
    assert!(!wake(&mut p, 0));
    let _ = take_notify_calls();
    assert!(wake(&mut p, 25 * 60 * 1_000));
    assert_eq!(p.phase, PomodoroPhase::ShortBreak);
    // 排程是唯一來源：結束時不呼叫 notify、也不取消（宿主正在送出）
    assert_eq!(take_notify_calls().len(), 0);
    // 休息開始：預約「休息結束」
    assert!(p.on_action("start_pause"));
    assert!(!wake(&mut p, 1_600_000));
    let calls = take_notify_calls();
    assert_eq!(schedules(&calls), vec![(1_900_000, "休息結束".to_string())]);
    // 第 4 顆番茄之後是長休息
    let mut q = PomodoroMode {
        completed_sessions: 3,
        ..PomodoroMode::default()
    };
    let (title, body) = q.notice();
    assert_eq!(title, "專注結束");
    assert_eq!(body, "做得好，休息 15 分鐘吧。");
    q.completed_sessions = 0;
    assert_eq!(q.notice().1, "做得好，休息 5 分鐘吧。");
}

#[test]
fn restoring_a_running_timer_reschedules_only_if_it_has_not_ended() {
    let _ = take_notify_calls();
    let saved = "v1;0;1;600;1600000;2";
    let mut p = started(SAVED_CONFIG);
    assert!(p.restore_state(saved));
    assert!(wake(&mut p, 1_100_000));
    assert_eq!(
        schedules(&take_notify_calls()),
        vec![(1_600_000, "專注結束".to_string())]
    );
    // 關機期間已經結束：不補預約，也不直接提醒（宿主保存的排程負責）
    let mut late = started(SAVED_CONFIG);
    assert!(late.restore_state(saved));
    assert!(wake(&mut late, 1_700_000));
    assert_eq!(take_notify_calls().len(), 0);
}

/// 系統時間往回調：從目前的剩餘時間接著倒數，不停在完整時長，提醒改約到新的時間點。
#[test]
fn a_clock_step_back_keeps_counting_from_the_remaining_time() {
    let _ = take_notify_calls();
    let mut p = started(SAVED_CONFIG);
    assert!(p.on_action("start_pause"));
    assert!(!wake(&mut p, 100_000_000));
    assert!(wake(&mut p, 100_600_000));
    assert_eq!(p.remaining_secs(), 15 * 60);
    let _ = take_notify_calls();
    // 往回一天
    assert!(!wake(&mut p, 14_200_000));
    assert_eq!(p.remaining_secs(), 15 * 60);
    let end = 14_200_000 + 15 * 60 * 1_000;
    assert_eq!(
        schedules(&take_notify_calls()),
        vec![(end, "專注結束".to_string())]
    );
    assert!(wake(&mut p, 14_260_000));
    assert_eq!(p.remaining_secs(), 14 * 60);
    assert_eq!(take_notify_calls().len(), 0);
    assert!(wake(&mut p, end));
    assert_eq!(p.completed_sessions(), 1);

    // 計時中把專注時長改短：這一輪照原本的長度倒數
    let mut p = started(SAVED_CONFIG);
    assert!(p.on_action("start_pause"));
    assert!(!wake(&mut p, 1_000));
    p.apply_config("work_minutes = 10");
    assert!(wake(&mut p, 61_000));
    assert_eq!(p.remaining_secs(), 24 * 60);
    assert_eq!(p.end_ms(), Some(1_501_000));
}

#[test]
fn unchanged_config_does_not_reset_a_running_short_break() {
    let mut p = started(SAVED_CONFIG);
    assert!(p.on_action("start_pause"));
    assert!(!wake(&mut p, 0));
    // 專注結束自動進入短休息，接著開始短休息
    assert!(wake(&mut p, 25 * 60 * 1_000));
    assert_eq!(p.phase, PomodoroPhase::ShortBreak);
    assert!(p.on_action("start_pause"));
    assert!(!wake(&mut p, 1_600_000));
    assert!(wake(&mut p, 1_610_000));
    assert_eq!(p.remaining_secs(), 5 * 60 - 10);

    // 宿主推送內容不變的完整設定（背景同步、改了別的設定）：仍在短休息計時
    p.apply_config(SAVED_CONFIG);
    assert_eq!(p.phase, PomodoroPhase::ShortBreak);
    assert!(p.is_running());
    assert!(wake(&mut p, 1_611_000));
    assert_eq!(p.remaining_secs(), 5 * 60 - 11);

    // 只改別的鍵：同樣不影響
    p.apply_config("phase = work\nwork_minutes = 30\ndisplay_style = dashboard");
    assert!(p.is_running());
    assert_eq!(p.phase, PomodoroPhase::ShortBreak);

    // 使用者真的在管理中心改了階段：套用並停止計時
    p.apply_config("phase = long_break\nwork_minutes = 30");
    assert_eq!(p.phase, PomodoroPhase::LongBreak);
    assert!(!p.is_running());
    assert_eq!(p.remaining_secs(), 15 * 60);
}

#[test]
fn timer_state_survives_a_restart_through_kv() {
    let mut p = started(SAVED_CONFIG);
    assert!(p.on_action("switch_phase"));
    assert!(p.on_action("start_pause"));
    assert!(!wake(&mut p, 1_000_000));
    assert!(wake(&mut p, 1_060_000));
    let saved = p.persisted_state();
    assert_eq!(saved, "v1;1;1;240;1300000;0");

    // 重新啟動：設定仍是「專注」，但 KV 的計時狀態優先，從結束時間點繼續倒數
    let mut restored = started(SAVED_CONFIG);
    assert!(restored.restore_state(&saved));
    assert_eq!(restored.phase, PomodoroPhase::ShortBreak);
    assert!(restored.is_running());
    assert!(wake(&mut restored, 1_200_000));
    assert_eq!(restored.remaining_secs(), 100);
    // 之後收到同樣的設定也不會被改回專注
    restored.apply_config(SAVED_CONFIG);
    assert!(restored.is_running());

    // 關機期間已過結束時間點：照常進入下一階段並停止
    let mut late = PomodoroMode::default();
    assert!(late.restore_state(&saved));
    assert!(wake(&mut late, 9_000_000));
    assert_eq!(late.phase, PomodoroPhase::Focus);
    assert!(!late.is_running());

    // 暫停中的狀態保留剩餘秒數
    assert!(restored.on_action("start_pause"));
    let paused = restored.persisted_state();
    let mut again = PomodoroMode::default();
    assert!(again.restore_state(&paused));
    assert!(!again.is_running());
    assert_eq!(again.remaining_secs(), 100);

    // 壞資料不影響
    let mut bad = PomodoroMode::default();
    assert!(!bad.restore_state("v1;9;1;1;1;1"));
    assert!(!bad.restore_state("garbage"));
    assert_eq!(bad.phase, PomodoroPhase::Focus);
}

/// 待命時「−」「＋」改這個階段的長度並記住；計時中只改這一次，提醒在下一次喚醒才改約。
#[test]
fn lengths_can_be_changed_on_the_card() {
    let _ = take_notify_calls();
    let mut p = started("work_minutes = 25\nshort_break_minutes = 5\nlong_break_minutes = 15");
    assert!(p.on_action("work_more"));
    assert_eq!(
        (p.remaining_secs(), p.persisted_lengths().as_str()),
        (30 * 60, "v1;30;5;15;0")
    );
    // 同樣的設定再推送一次，不會蓋掉卡片上的調整；設定真的改了才套用
    p.apply_config("work_minutes = 25\nshort_break_minutes = 5");
    assert_eq!(p.remaining_secs(), 30 * 60);
    p.apply_config("work_minutes = 27");
    assert_eq!(p.remaining_secs(), 27 * 60);
    // 27 往上是 30，往下是 25
    assert!(p.on_action("work_less"));
    assert_eq!(p.remaining_secs(), 25 * 60);

    assert!(p.on_action("start_pause"));
    assert!(!wake(&mut p, 0));
    let _ = take_notify_calls();
    for _ in 0..5 {
        assert!(p.on_action("more"));
    }
    assert_eq!(take_notify_calls().len(), 0);
    assert!(!wake(&mut p, 0));
    let end = 30 * 60 * 1_000;
    assert_eq!(
        schedules(&take_notify_calls()),
        vec![(end, "專注結束".to_string())]
    );
    // 加了 5 分鐘的這一次重新啟動後還是 30 分鐘，紀錄也記 30 分鐘；設定的長度不變
    let mut again = PomodoroMode::default();
    assert!(again.restore_lengths(&p.persisted_lengths()));
    assert!(again.restore_state(&p.persisted_state()));
    assert_eq!(again.remaining_secs(), 30 * 60);
    assert!(wake(&mut again, end));
    assert_eq!(again.log.on(0).minutes, 30);
    assert_eq!(again.persisted_lengths(), "v1;25;5;15;0");

    // 上下限
    let mut q = started("work_minutes = 90\nphase = short_break\nshort_break_minutes = 1");
    assert!(q.on_action("short_less"));
    assert_eq!(q.remaining_secs(), 60);
    assert!(q.on_action("work_more"));
    assert_eq!(q.persisted_lengths(), "v1;90;1;15;0");
    assert!(!q.restore_lengths("v1;200;5;15;0"));
    assert!(!q.restore_lengths("x"));
}

#[test]
fn rounds_and_next_steps_read_correctly() {
    let mut p = PomodoroMode {
        completed_sessions: 1,
        ..PomodoroMode::default()
    };
    assert_eq!(p.status_text(&CLOCK, true), "第 2/4 輪 · 準備開始");
    assert_eq!(p.status_text(&CLOCK, false), "準備開始");
    assert_eq!(p.next_text(), "接下來短休息 5 分鐘");
    p.completed_sessions = 4;
    p.enter(PomodoroPhase::LongBreak);
    assert_eq!(p.status_text(&CLOCK, true), "第 4/4 輪 · 準備開始");
    assert_eq!(p.next_text(), "接下來專注 25 分鐘");
    p.finished = Some(PomodoroPhase::Focus);
    assert_eq!(p.status_text(&CLOCK, true), "接下來長休息 15 分鐘");
}
