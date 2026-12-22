use deskkit_sdk::notify_stub::{NotifyCall, take_notify_calls};
use deskkit_sdk::{FlatNodeKind, ThemeMode, WidgetSize};

use super::*;

const SIZES: [WidgetSize; 4] = [
    WidgetSize::Small2x2,
    WidgetSize::Medium4x2,
    WidgetSize::Large4x4,
    WidgetSize::XLarge6x4,
];

const TODO: &str = "display_style=ring_focus\nmode=todo\nphase=work\nwork_minutes=25";
const POMODORO: &str = "display_style=ring_focus\nmode=pomodoro\nphase=work\nwork_minutes=25";

fn texts(w: &FocusWidget, size: WidgetSize) -> Vec<String> {
    w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
        .into_iter()
        .filter_map(|n| match n.kind {
            FlatNodeKind::Text { content, .. } => Some(content),
            FlatNodeKind::RingGauge { value_text, .. } => Some(value_text),
            _ => None,
        })
        .collect()
}

fn shows(w: &FocusWidget, wanted: &str) -> bool {
    texts(w, WidgetSize::Large4x4).iter().any(|t| t == wanted)
}

#[test]
fn unknown_or_missing_mode_falls_back_to_todo() {
    for config in ["", "work_minutes=30", "mode=", "mode=calendar"] {
        let mut w = FocusWidget::default();
        assert!(w.on_init(config).is_ok());
        assert_eq!(w.mode(), FocusMode::Todo, "{config:?}");
    }
    let mut w = FocusWidget::default();
    assert!(w.on_init(" mode = pomodoro ").is_ok());
    assert_eq!(w.mode(), FocusMode::Pomodoro);
    // 只推送部分設定：維持原模式；無法辨識的值：回到第一個模式
    assert!(w.on_config_changed("work_minutes=30").is_ok());
    assert_eq!(w.mode(), FocusMode::Pomodoro);
    assert!(w.on_config_changed("mode=unknown").is_ok());
    assert_eq!(w.mode(), FocusMode::Todo);
}

/// 舊待辦便條的設定檔：宿主把 `notes_raw` 原樣插在其他 `key=value` 行之間。
#[test]
fn legacy_notes_are_read_and_settings_never_become_items() {
    let mut w = FocusWidget::default();
    let config = "apple_id=\ndisplay_style=ring_focus\ngoogle_client_id=x\nmode=todo\n\
                  [ ] 買牛奶\n[x] mode=pomodoro\nphase=work\nwork_minutes=25";
    assert!(w.on_init(config).is_ok());
    assert_eq!(w.mode(), FocusMode::Todo);
    assert_eq!(w.todo.serialize_items(), "[ ] 買牛奶\n[x] mode=pomodoro");
}

#[test]
fn switching_modes_keeps_a_running_timer_and_its_schedule() {
    let _ = take_notify_calls();
    let mut w = FocusWidget::default();
    assert!(w.on_init(POMODORO).is_ok());
    assert!(w.on_action("start_pause"));
    assert!(!w.on_wakeup(1_000));
    let end = 1_000 + 25 * 60 * 1_000;
    assert_eq!(take_notify_calls().len(), 1);

    // 切到待辦：不取消、不重複預約，計時在背景繼續，畫面不因計時重繪
    assert!(w.on_config_changed(TODO).is_ok());
    assert!(!w.on_wakeup(61_000));
    assert_eq!(take_notify_calls(), [] as [NotifyCall; 0]);
    assert!(w.pomodoro.is_running());
    assert_eq!(w.pomodoro.end_ms(), Some(end));
    assert!(!shows(&w, "24:00"));

    // 切回番茄鐘：剩餘時間正確
    assert!(w.on_config_changed(POMODORO).is_ok());
    assert!(shows(&w, "24:00"));
    assert_eq!(take_notify_calls(), [] as [NotifyCall; 0]);
}

#[test]
fn a_timer_that_ends_while_hidden_is_counted_once_and_never_notifies_twice() {
    let mut w = FocusWidget::default();
    assert!(w.on_init(POMODORO).is_ok());
    assert!(w.on_action("start_pause"));
    assert!(!w.on_wakeup(0));
    assert!(w.on_config_changed(TODO).is_ok());
    let _ = take_notify_calls();
    // 提醒由宿主的排程送出：小工具不取消、不補發
    assert!(!w.on_wakeup(25 * 60 * 1_000));
    assert!(!w.on_wakeup(26 * 60 * 1_000));
    assert_eq!(take_notify_calls(), [] as [NotifyCall; 0]);
    assert_eq!(w.pomodoro.completed_sessions(), 1);
    assert!(w.on_config_changed(POMODORO).is_ok());
    assert!(shows(&w, "專注完成"));
}

#[test]
fn a_todo_card_never_touches_notifications() {
    let _ = take_notify_calls();
    let mut w = FocusWidget::default();
    assert!(w.on_init(TODO).is_ok());
    for t in 1..5 {
        assert!(!w.on_wakeup(t * 60_000));
    }
    assert!(w.on_action_with_payload("add_note", Some("買牛奶")));
    assert_eq!(take_notify_calls(), [] as [NotifyCall; 0]);
    assert!(!w.pomodoro.is_running());
}

#[test]
fn todo_mode_sleeps_a_minute_but_wakes_for_the_timer() {
    let mut w = FocusWidget::default();
    assert!(w.on_init(TODO).is_ok());
    assert_eq!(w.deferred_wakeup(1_000), Some(61_000));
    // 背景計時 30 秒後結束：提早醒來
    assert!(w.pomodoro.restore_state("v1;0;1;30;31000;0"));
    assert_eq!(w.deferred_wakeup(1_000), Some(31_000));
    w.mode = FocusMode::Pomodoro;
    assert_eq!(w.deferred_wakeup(1_000), None);
}

#[test]
fn actions_reach_their_own_mode_and_only_redraw_when_visible() {
    let _ = take_notify_calls();
    let mut w = FocusWidget::default();
    assert!(w.on_init(POMODORO).is_ok());
    // 番茄鐘畫面上從管理中心新增待辦：存得進去、不影響計時、不需重繪
    assert!(!w.on_action_with_payload("add_note", Some("寄信")));
    assert!(w.todo.serialize_items().starts_with("[ ] 寄信"));
    assert!(w.on_action("start_pause"));
    assert!(!w.on_wakeup(0));
    assert!(w.on_config_changed(TODO).is_ok());
    let _ = take_notify_calls();
    // 待辦畫面上從管理中心重置計時：停止並取消提醒
    assert!(!w.on_action("reset"));
    assert!(!w.pomodoro.is_running());
    assert_eq!(
        take_notify_calls(),
        [NotifyCall::Cancel("phase-end".into())]
    );
    assert!(!w.on_action("unknown"));
}

#[test]
fn each_mode_shows_only_its_own_content() {
    for size in SIZES {
        let mut w = FocusWidget::default();
        assert!(w.on_init(TODO).is_ok());
        assert!(texts(&w, size).iter().any(|t| t == "待辦事項"));
        assert!(!texts(&w, size).iter().any(|t| t == "25:00"));
        assert!(w.on_config_changed(POMODORO).is_ok());
        assert!(texts(&w, size).iter().any(|t| t == "25:00"), "{size:?}");
        assert!(!texts(&w, size).iter().any(|t| t == "待辦事項"));
    }
}
