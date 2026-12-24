use deskkit_sdk::notify_stub::{NotifyCall, pending_notification_ids, take_notify_calls};
use deskkit_sdk::{FlatNodeKind, ThemeMode};

use super::*;

const SAVED_CONFIG: &str = "phase = work\nwork_minutes = 25\ndisplay_style = ring_focus";
const STYLES: [&str; 3] = ["ring_focus", "bar_minimal", "dashboard"];
const SIZES: [WidgetSize; 7] = WidgetSize::ALL;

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

/// 系統時間往回調：從目前的剩餘時間接著倒數，不停在完整時長，提醒改約到新的時間點。
#[test]
fn a_clock_step_back_keeps_counting_from_the_remaining_time() {
    let _ = take_notify_calls();
    let mut p = PomodoroMode::default();
    assert!(p.on_init(SAVED_CONFIG).is_ok());
    assert!(p.on_action("start_pause"));
    assert!(!p.on_wakeup(100_000_000));
    assert!(p.on_wakeup(100_600_000));
    assert_eq!(p.remaining_secs(), 15 * 60);
    let _ = take_notify_calls();
    // 往回一天
    // 換了一天，本來就要重畫
    assert!(p.on_wakeup(14_200_000));
    assert_eq!(p.remaining_secs(), 15 * 60);
    let end = 14_200_000 + 15 * 60 * 1_000;
    assert_eq!(
        schedules(&take_notify_calls()),
        vec![(end, "專注結束".to_string())]
    );
    assert!(p.on_wakeup(14_260_000));
    assert_eq!(p.remaining_secs(), 14 * 60);
    assert_eq!(take_notify_calls().len(), 0);
    assert!(p.on_wakeup(end));
    assert_eq!(p.completed_sessions(), 1);

    // 計時中把專注時長改短：這一輪照原本的長度倒數
    let mut p = PomodoroMode::default();
    assert!(p.on_init(SAVED_CONFIG).is_ok());
    assert!(p.on_action("start_pause"));
    assert!(!p.on_wakeup(1_000));
    assert!(p.on_config_changed("work_minutes = 10").is_ok());
    assert!(p.on_wakeup(61_000));
    assert_eq!(p.remaining_secs(), 24 * 60);
    assert_eq!(p.end_ms(), Some(1_501_000));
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
            FlatNodeKind::Text { content, .. } => Some(content.replace("[center]", "")),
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

/// 每個尺寸與風格都有剩餘時間、進度與三顆圖示鍵，播放鍵為唯一的強調色主鍵且最寬；
/// 1×2 與 2×1 只留播放鍵。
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
            let all = [
                ("reset", "refresh:plain"),
                ("start_pause", "play:primary"),
                ("switch_phase", "next:plain"),
            ];
            let expected = if size.is_slim() { &all[1..2] } else { &all[..] };
            assert_eq!(keys, expected, "{style} {size:?}");
            let gauges = flat
                .iter()
                .filter(|n| {
                    matches!(
                        n.kind,
                        FlatNodeKind::RingGauge { .. } | FlatNodeKind::ProgressBar { .. }
                    )
                })
                .count();
            // 圓環版的 4×4 與 6×4 另有四段的時間軸
            let large = matches!(size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4);
            let timeline = if large && style != "bar_minimal" {
                4
            } else {
                0
            };
            assert_eq!(gauges, 1 + timeline, "{style} {size:?}");
            // 直立的窄卡片把分與秒排成上下兩行
            let mut shown = texts(&p, size);
            shown.extend(flat.iter().filter_map(|n| match &n.kind {
                FlatNodeKind::RingGauge { value_text, .. } => Some(value_text.clone()),
                _ => None,
            }));
            let times = shown.iter().filter(|t| *t == "25:00").count();
            let stacked = shown.windows(2).filter(|w| *w == ["25", "00"]).count();
            let tall = size == WidgetSize::Narrow1x2;
            let expected = if tall && style == "bar_minimal" {
                (0, 1)
            } else {
                (1, 0)
            };
            assert_eq!((times, stacked), expected, "{style} {size:?}");
        }
    }
}

#[test]
fn round_caption_and_dots_follow_the_current_round() {
    let mut p = PomodoroMode::default();
    assert!(p.on_init("").is_ok());
    // 長休息結束、回到專注就是新的一組
    for (completed, round) in [(0, 1), (2, 3), (4, 1), (5, 2)] {
        p.completed_sessions = completed;
        assert_eq!(p.current_round(), round);
        for size in SIZES {
            let caption = format!("第 {round}/4 輪");
            let shown = texts(&p, size).contains(&caption);
            // 高四格的卡片在步驟清單寫「第 N 輪專注」；2×2 只有圓點；1×2 與 2×1 不寫輪次
            let step = format!("第 {round} 輪專注");
            let tall = matches!(
                size,
                WidgetSize::Tall2x4 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4
            );
            assert_eq!(texts(&p, size).contains(&step), tall, "{size:?}");
            let expected = matches!(
                size,
                WidgetSize::Medium4x2 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4
            );
            assert_eq!(shown, expected, "{size:?}");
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
    p.phase = PomodoroPhase::LongBreak;
    assert_eq!(p.session_dot_colors(), [SemanticColor::Accent; 4]);
}

/// 專注完成後記下當天的分鐘數與顆數；沒有紀錄時不出現紀錄區。
#[test]
fn finished_sessions_fill_the_record_section() {
    const NOW_MS: u64 = 1_798_102_800_000;
    for style in STYLES {
        let mut p = PomodoroMode::default();
        assert!(p.on_init(&format!("display_style = {style}")).is_ok());
        let _ = p.on_wakeup(NOW_MS);
        let recorded = |p: &PomodoroMode, size| {
            texts(p, size)
                .iter()
                .any(|t| t.contains("7 天") || t.starts_with("今天"))
        };
        let tall = [
            WidgetSize::Tall2x4,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ];
        for size in tall {
            assert!(!recorded(&p, size), "{style} {size:?}");
        }
        assert!(p.on_action("start_pause"));
        let _ = p.on_wakeup(NOW_MS);
        assert!(p.on_wakeup(NOW_MS + 25 * 60 * 1_000));
        for size in tall {
            assert!(recorded(&p, size), "{style} {size:?}");
        }
        let today = p.clock.today().unwrap_or_default();
        assert_eq!((p.log.on(today).minutes, p.log.on(today).count), (25, 1));
        // 跳過休息不算專注
        assert!(p.on_action("switch_phase"));
        assert_eq!(p.log.on(today).count, 1);
    }
}

/// 設定頁提供的「圓環」與「大數字」在每個尺寸都看得出差別。
#[test]
fn ring_and_number_styles_differ_at_every_size() {
    for size in SIZES {
        let has_ring = |style: &str| {
            let mut p = PomodoroMode::default();
            assert!(p.on_init(&format!("display_style = {style}")).is_ok());
            p.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
                .iter()
                .any(|n| matches!(n.kind, FlatNodeKind::RingGauge { .. }))
        };
        assert!(has_ring("ring_focus"), "{size:?}");
        assert!(!has_ring("bar_minimal"), "{size:?}");
    }
}

/// 階段結束的提示在每個尺寸都看得到；專注與休息不只靠顏色區分。
#[test]
fn finished_phase_is_visible_at_every_size() {
    for style in STYLES {
        let mut p = PomodoroMode::default();
        assert!(p.on_init(&format!("display_style = {style}")).is_ok());
        assert!(p.on_action("start_pause"));
        let _ = p.on_wakeup(1_000);
        assert!(p.on_wakeup(1_000 + 25 * 60 * 1_000));
        for size in SIZES {
            let shown = texts(&p, size);
            assert!(
                shown.iter().any(|t| t == "專注完成" || t == "完成"),
                "{style} {size:?} {shown:?}"
            );
        }
    }
}

#[test]
fn upcoming_steps_never_list_a_step_that_is_already_over() {
    let mut p = PomodoroMode::default();
    assert!(p.on_init("").is_ok());
    p.completed_sessions = 4;
    p.phase = PomodoroPhase::LongBreak;
    p.remaining_secs = p.current_phase_duration_secs();
    for size in [
        WidgetSize::Tall2x4,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        let shown = texts(&p, size);
        assert!(shown.iter().any(|t| t == "長休息"), "{size:?} {shown:?}");
        assert!(
            !shown.iter().any(|t| t.ends_with("輪專注")),
            "{size:?} {shown:?}"
        );
    }
}

#[test]
fn a_finished_phase_names_the_next_step_once() {
    for style in ["ring_focus", "bar_minimal", "dashboard"] {
        let mut p = PomodoroMode::default();
        assert!(p.on_init(&format!("display_style={style}")).is_ok());
        assert!(p.on_action("start_pause"));
        let _ = p.on_wakeup(1_000);
        assert!(p.on_wakeup(1_000 + 25 * 60 * 1_000));
        for size in [
            WidgetSize::Tall2x4,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let shown = texts(&p, size);
            let named = shown
                .iter()
                .filter(|t| t.starts_with("接下來") && t.contains("短休息"))
                .count();
            assert_eq!(named, 1, "{style} {size:?} {shown:?}");
        }
    }
}
