use deskkit_sdk::notify_stub::{NotifyCall, pending_notification_ids, take_notify_calls};
use deskkit_sdk::{FlatNodeKind, ThemeMode};

use super::*;

const SAVED_CONFIG: &str = "phase = work\nwork_minutes = 25\ndisplay_style = ring_focus";
const STYLES: [&str; 3] = ["ring_focus", "bar_minimal", "dashboard"];
const SIZES: [WidgetSize; 4] = [
    WidgetSize::Small2x2,
    WidgetSize::Medium4x2,
    WidgetSize::Large4x4,
    WidgetSize::XLarge6x4,
];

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
    let mut p = PomodoroMode::default();
    assert!(p.on_init(SAVED_CONFIG).is_ok());
    assert!(p.on_action("start_pause"));
    assert!(!p.on_wakeup(1_000));
    let end = 1_000 + 25 * 60 * 1_000;
    assert_eq!(
        schedules(&take_notify_calls()),
        vec![(end, "專注結束".to_string())]
    );
    // 每秒的喚醒不再重複預約
    assert!(p.on_wakeup(2_000));
    assert!(p.on_wakeup(3_000));
    assert_eq!(take_notify_calls().len(), 0);
    // 暫停：取消；繼續：以新的結束時間點重新預約
    assert!(p.on_action("start_pause"));
    assert_eq!(
        take_notify_calls(),
        vec![NotifyCall::Cancel("phase-end".into())]
    );
    assert_eq!(pending_notification_ids().len(), 0);
    assert!(p.on_action("start_pause"));
    assert!(!p.on_wakeup(10_000));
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
    assert!(!p.on_wakeup(20_000));
    let _ = take_notify_calls();
    assert!(p.on_action("switch_phase"));
    assert_eq!(
        take_notify_calls(),
        vec![NotifyCall::Cancel("phase-end".into())]
    );
    // 管理中心改階段（計時中）也取消
    assert!(p.on_action("start_pause"));
    assert!(!p.on_wakeup(30_000));
    let _ = take_notify_calls();
    assert!(
        p.on_config_changed("phase = long_break\nwork_minutes = 25")
            .is_ok()
    );
    assert_eq!(
        take_notify_calls(),
        vec![NotifyCall::Cancel("phase-end".into())]
    );
}

#[test]
fn finishing_a_phase_never_notifies_directly_and_keeps_the_host_schedule() {
    let _ = take_notify_calls();
    let mut p = PomodoroMode::default();
    assert!(p.on_init(SAVED_CONFIG).is_ok());
    assert!(p.on_action("start_pause"));
    assert!(!p.on_wakeup(0));
    let _ = take_notify_calls();
    assert!(p.on_wakeup(25 * 60 * 1_000));
    assert_eq!(p.phase, PomodoroPhase::ShortBreak);
    // 排程是唯一來源：結束時不呼叫 notify、也不取消（宿主正在送出）
    assert_eq!(take_notify_calls().len(), 0);
    // 休息開始：預約「休息結束」
    assert!(p.on_action("start_pause"));
    assert!(!p.on_wakeup(1_600_000));
    let calls = take_notify_calls();
    assert_eq!(schedules(&calls), vec![(1_900_000, "休息結束".to_string())]);
    // 第 4 顆番茄之後是長休息
    let mut q = PomodoroMode {
        completed_sessions: 3,
        ..PomodoroMode::default()
    };
    let note = q.phase_end_notification();
    assert_eq!(note.title, "專注結束");
    assert_eq!(note.body, "做得好，休息 15 分鐘吧。");
    q.completed_sessions = 0;
    assert_eq!(q.phase_end_notification().body, "做得好，休息 5 分鐘吧。");
}

#[test]
fn restoring_a_running_timer_reschedules_only_if_it_has_not_ended() {
    let _ = take_notify_calls();
    let saved = "v1;0;1;600;1600000;2";
    let mut p = PomodoroMode::default();
    assert!(p.on_init(SAVED_CONFIG).is_ok());
    assert!(p.restore_state(saved));
    assert!(p.on_wakeup(1_100_000));
    assert_eq!(
        schedules(&take_notify_calls()),
        vec![(1_600_000, "專注結束".to_string())]
    );
    // 關機期間已經結束：不補預約，也不直接提醒（宿主保存的排程負責）
    let mut late = PomodoroMode::default();
    assert!(late.on_init(SAVED_CONFIG).is_ok());
    assert!(late.restore_state(saved));
    assert!(late.on_wakeup(1_700_000));
    assert_eq!(take_notify_calls().len(), 0);
}

#[test]
fn unchanged_config_does_not_reset_a_running_short_break() {
    let mut p = PomodoroMode::default();
    assert!(p.on_init(SAVED_CONFIG).is_ok());
    assert!(p.on_action("start_pause"));
    assert!(!p.on_wakeup(0));
    // 專注結束自動進入短休息，接著開始短休息
    assert!(p.on_wakeup(25 * 60 * 1_000));
    assert_eq!(p.phase, PomodoroPhase::ShortBreak);
    assert!(p.on_action("start_pause"));
    assert!(!p.on_wakeup(1_600_000));
    assert!(p.on_wakeup(1_610_000));
    assert_eq!(p.remaining_secs(), 5 * 60 - 10);

    // 宿主推送內容不變的完整設定（背景同步、改了別的設定）：仍在短休息計時
    assert!(p.on_config_changed(SAVED_CONFIG).is_ok());
    assert_eq!(p.phase, PomodoroPhase::ShortBreak);
    assert!(p.is_running());
    assert!(p.on_wakeup(1_611_000));
    assert_eq!(p.remaining_secs(), 5 * 60 - 11);

    // 只改別的鍵：同樣不影響
    assert!(
        p.on_config_changed("phase = work\nwork_minutes = 30\ndisplay_style = dashboard")
            .is_ok()
    );
    assert!(p.is_running());
    assert_eq!(p.phase, PomodoroPhase::ShortBreak);

    // 使用者真的在管理中心改了階段：套用並停止計時
    assert!(
        p.on_config_changed("phase = long_break\nwork_minutes = 30")
            .is_ok()
    );
    assert_eq!(p.phase, PomodoroPhase::LongBreak);
    assert!(!p.is_running());
    assert_eq!(p.remaining_secs(), 15 * 60);
}

#[test]
fn timer_state_survives_a_restart_through_kv() {
    let mut p = PomodoroMode::default();
    assert!(p.on_init(SAVED_CONFIG).is_ok());
    assert!(p.on_action("switch_phase"));
    assert!(p.on_action("start_pause"));
    assert!(!p.on_wakeup(1_000_000));
    assert!(p.on_wakeup(1_060_000));
    let saved = p.persisted_state();
    assert_eq!(saved, "v1;1;1;240;1300000;0");

    // 重新啟動：設定仍是「專注」，但 KV 的計時狀態優先，從結束時間點繼續倒數
    let mut restored = PomodoroMode::default();
    assert!(restored.on_init(SAVED_CONFIG).is_ok());
    assert!(restored.restore_state(&saved));
    assert_eq!(restored.phase, PomodoroPhase::ShortBreak);
    assert!(restored.is_running());
    assert!(restored.on_wakeup(1_200_000));
    assert_eq!(restored.remaining_secs(), 100);
    // 之後收到同樣的設定也不會被改回專注
    assert!(restored.on_config_changed(SAVED_CONFIG).is_ok());
    assert!(restored.is_running());

    // 關機期間已過結束時間點：照常進入下一階段並停止
    let mut late = PomodoroMode::default();
    assert!(late.restore_state(&saved));
    assert!(late.on_wakeup(9_000_000));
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

#[test]
/// 圓環比例：待命（尚未開始且停在滿時長）為 `0.0` 底軌空環（Apple Clock Timer 慣例）；
/// 開始計時後為「剩餘時間 / 總時間」隨倒數遞減。
/// 主鍵為強調色實心膠囊（`play:primary` / `pause:primary`），兩側次要鍵為 `:plain` 無底色圖示。
fn ring_follows_remaining_time() {
    let ring_ratio = |p: &PomodoroMode| -> Option<f32> {
        let large = FrameContext::for_size(WidgetSize::Large4x4, ThemeMode::Dark, 1.0);
        p.on_render(&large)
            .to_flat_nodes()
            .iter()
            .find_map(|n| match &n.kind {
                FlatNodeKind::RingGauge { ratio, .. } => Some(*ratio),
                _ => None,
            })
    };
    let icon_of = |p: &PomodoroMode, id: &str| -> Option<String> {
        let small = FrameContext::for_size(WidgetSize::Small2x2, ThemeMode::Dark, 1.0);
        p.on_render(&small)
            .to_flat_nodes()
            .into_iter()
            .find_map(|n| match n.kind {
                FlatNodeKind::Button {
                    action_id, icon, ..
                } if action_id == id => icon,
                _ => None,
            })
    };
    let mut p = PomodoroMode::default();
    assert!(p.on_init("").is_ok());
    assert!(ring_ratio(&p).is_some_and(|r| r.abs() < f32::EPSILON));
    assert_eq!(icon_of(&p, "start_pause").as_deref(), Some("play:primary"));
    assert_eq!(icon_of(&p, "reset").as_deref(), Some("refresh:plain"));
    // 略過階段用跳過圖示（三角加豎線），不用讀起來像「下一頁」的右向箭頭；次要鍵無底色
    assert_eq!(icon_of(&p, "switch_phase").as_deref(), Some("next:plain"));

    // 專注 25 分鐘剛開始為滿環（1.0），過了 5 分鐘剩 20 / 25 = 0.8
    assert!(p.on_action("start_pause"));
    assert!(ring_ratio(&p).is_some_and(|r| (r - 1.0).abs() < f32::EPSILON));
    assert_eq!(icon_of(&p, "start_pause").as_deref(), Some("pause:primary"));
    assert!(!p.on_wakeup(0));
    assert!(p.on_wakeup(5 * 60 * 1_000));
    assert!(ring_ratio(&p).is_some_and(|r| (r - 0.8).abs() < 1e-4));

    // 短休息 5 分鐘：待命為底軌空環（0.0），開始並過了 1 分鐘剩 0.8
    assert!(p.on_wakeup(25 * 60 * 1_000));
    assert_eq!(p.phase, PomodoroPhase::ShortBreak);
    assert!(ring_ratio(&p).is_some_and(|r| r.abs() < f32::EPSILON));
    assert!(p.on_action("start_pause"));
    assert!(!p.on_wakeup(30 * 60 * 1_000));
    assert!(p.on_wakeup(31 * 60 * 1_000));
    assert!(ring_ratio(&p).is_some_and(|r| (r - 0.8).abs() < 1e-4));
}

fn texts(p: &PomodoroMode, size: WidgetSize) -> Vec<String> {
    p.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
        .to_flat_nodes()
        .into_iter()
        .filter_map(|n| match n.kind {
            FlatNodeKind::Text { content, .. } => Some(content),
            _ => None,
        })
        .collect()
}

#[test]
fn finished_phase_shows_an_acknowledgement_until_the_next_action() {
    let mut p = PomodoroMode::default();
    assert!(p.on_init("").is_ok());
    assert!(p.on_action("start_pause"));
    let _ = p.on_wakeup(1_000);
    assert!(p.on_wakeup(1_000 + 25 * 60 * 1_000));
    let medium = texts(&p, WidgetSize::Medium4x2);
    assert!(medium.iter().any(|t| t == "專注完成"), "{medium:?}");
    assert!(
        medium.iter().any(|t| t == "接下來：短休息 5 分鐘"),
        "{medium:?}"
    );
    assert!(
        texts(&p, WidgetSize::Small2x2)
            .iter()
            .any(|t| t == "專注完成")
    );
    // 任何操作之後回到一般標題
    assert!(p.on_action("start_pause"));
    let medium = texts(&p, WidgetSize::Medium4x2);
    assert!(medium.iter().any(|t| t == "短休息"), "{medium:?}");
    assert!(!medium.iter().any(|t| t.starts_with("接下來")));
}

#[test]
fn counts_down_pauses_and_advances_sessions() {
    let mut p = PomodoroMode::default();
    assert!(p.on_init("").is_ok());
    assert_eq!(p.remaining_secs(), 25 * 60);
    // 暫停狀態不重繪
    assert!(!p.on_wakeup(10_000));
    assert!(p.on_action("start_pause"));
    assert!(!p.on_wakeup(100_000));
    assert!(p.on_wakeup(105_000));
    assert_eq!(p.remaining_secs(), 25 * 60 - 5);
    // 完成後進入短休息並停止
    assert!(p.on_wakeup(105_000 + 25 * 60 * 1_000));
    assert_eq!(p.completed_sessions(), 1);
    assert!(!p.is_running());
    assert_eq!(p.remaining_secs(), 5 * 60);
    assert!(p.on_action("switch_phase"));
    assert_eq!(p.remaining_secs(), 15 * 60);
    assert!(p.on_action("reset"));
    assert!(!p.on_action("unknown"));
}

/// 每個尺寸與風格都有剩餘時間、進度與三顆圖示鍵，播放鍵為唯一的強調色主鍵且最寬。
#[test]
fn every_layout_has_time_progress_and_three_keys() {
    for style in STYLES {
        let mut p = PomodoroMode::default();
        assert!(p.on_init(&format!("display_style = {style}")).is_ok());
        for size in SIZES {
            let flat = p.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0));
            let keys: Vec<(&str, &str)> = flat
                .iter()
                .filter_map(|n| match &n.kind {
                    FlatNodeKind::Button {
                        action_id, icon, ..
                    } => Some((action_id.as_str(), icon.as_deref().unwrap_or(""))),
                    _ => None,
                })
                .collect();
            assert_eq!(
                keys,
                [
                    ("reset", "refresh:plain"),
                    ("start_pause", "play:primary"),
                    ("switch_phase", "next:plain")
                ],
                "{style} {size:?}"
            );
            let gauges = flat
                .iter()
                .filter(|n| {
                    matches!(
                        n.kind,
                        FlatNodeKind::RingGauge { .. } | FlatNodeKind::ProgressBar { .. }
                    )
                })
                .count();
            assert_eq!(gauges, 1, "{style} {size:?}");
            let times = flat
                .iter()
                .filter(|n| match &n.kind {
                    FlatNodeKind::Text {
                        content,
                        tabular_nums,
                        ..
                    } => content == "25:00" && *tabular_nums,
                    FlatNodeKind::RingGauge { value_text, .. } => value_text == "25:00",
                    _ => false,
                })
                .count();
            assert_eq!(times, 1, "{style} {size:?}");
        }
    }
}

#[test]
fn round_caption_and_dots_follow_the_current_round() {
    let mut p = PomodoroMode::default();
    assert!(p.on_init("").is_ok());
    for (completed, round) in [(0, 1), (2, 3), (4, 4), (5, 2)] {
        p.completed_sessions = completed;
        assert_eq!(p.current_round(), round);
        for size in SIZES {
            let caption = format!("第 {round}/4 輪");
            let shown = texts(&p, size).contains(&caption);
            assert_eq!(shown, size != WidgetSize::Small2x2, "{size:?}");
        }
    }
    p.completed_sessions = 2;
    assert_eq!(
        p.session_dot_colors(),
        [
            SemanticColor::Accent,
            SemanticColor::Accent,
            SemanticColor::Primary,
            SemanticColor::Secondary
        ]
    );
    p.completed_sessions = 4;
    assert_eq!(p.session_dot_colors(), [SemanticColor::Accent; 4]);
}
