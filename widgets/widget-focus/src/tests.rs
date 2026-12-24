use deskkit_sdk::notify_stub::{NotifyCall, take_notify_calls};
use deskkit_sdk::{FlatNodeKind, ThemeMode, WidgetSize};

use super::*;

const SIZES: [WidgetSize; 7] = WidgetSize::ALL;

const TODO: &str = "display_style=ring_focus\nmode=todo\nphase=work\nwork_minutes=25";
const POMODORO: &str = "display_style=ring_focus\nmode=pomodoro\nphase=work\nwork_minutes=25";

fn texts(w: &FocusWidget, size: WidgetSize) -> Vec<String> {
    w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
        .into_iter()
        .filter_map(|n| match n.kind {
            FlatNodeKind::Text { content, .. } => Some(content.replace("[center]", "")),
            FlatNodeKind::RingGauge { value_text, .. } => Some(value_text),
            _ => None,
        })
        .collect()
}

/// 舊待辦便條的設定檔：宿主把 `notes_raw` 原樣插在其他 `key=value` 行之間。
#[test]
fn legacy_notes_are_read_and_settings_never_become_items() {
    let mut w = FocusWidget::default();
    let config = "apple_id=\ndisplay_style=ring_focus\ngoogle_client_id=x\nmode=todo\n\
                  [ ] 買牛奶\n[x] mode=pomodoro\nphase=work\nwork_minutes=25";
    assert!(w.on_init(config).is_ok());
    assert_eq!(w.todo.serialize_items(), "[ ] 買牛奶\n[x] mode=pomodoro");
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
}

/// 番茄鐘還沒搬走（或由舊備份還原）的卡片照樣是待辦，每一種尺寸都畫得出來。
#[test]
fn a_leftover_pomodoro_mode_still_shows_the_list() {
    let _ = take_notify_calls();
    for size in SIZES {
        for config in [TODO, POMODORO, ""] {
            let mut w = FocusWidget::default();
            assert!(w.on_init(config).is_ok());
            let _ = w.on_wakeup(60_000);
            assert!(!w.on_action("start_pause"));
            // 1×2 與 2×1 沒有標題列，直接寫狀態
            let own = if size.is_slim() {
                "沒有待辦"
            } else {
                "待辦事項"
            };
            let texts = texts(&w, size);
            assert!(texts.iter().any(|t| t == own), "{size:?} {config:?}");
            assert!(!texts.iter().any(|t| t == "25:00"));
        }
    }
    assert_eq!(take_notify_calls(), [] as [NotifyCall; 0]);
}

/// 宿主的完整設定：設定依鍵名排序，待辦內容夾在 `notes_raw` 的位置。
fn full_config(mode: &str, notes: &str) -> String {
    format!(
        "apple_id=\ndisplay_style=ring_focus\ngoogle_client_id=\nmode={mode}\nms_client_id=\n\
         {notes}\nphase=work\ntodo_state=\nwork_minutes=25"
    )
}

/// 開頭像設定的待辦（`phase=…`、`mode=…`）仍是待辦：不消失，也不被當成設定。
#[test]
fn notes_that_look_like_settings_stay_notes() {
    let notes = "phase=2 上線檢查\nwork_minutes=50 是否太長\nmode=todo\ndisplay_style=bar\n買牛奶";
    let explicit = notes
        .lines()
        .map(|line| format!("notes_raw={line}"))
        .collect::<Vec<_>>()
        .join("\n");
    for form in [notes, explicit.as_str()] {
        let mut w = FocusWidget::default();
        assert!(w.on_init(&full_config("pomodoro", "")).is_ok());
        assert!(w.on_config_changed(&full_config("pomodoro", form)).is_ok());
        let saved = w.todo.serialize_items();
        assert_eq!(saved.replace("[ ] ", ""), notes);
        // 小工具存回的格式同樣不會被誤認
        assert!(
            w.on_config_changed(&full_config("pomodoro", &saved))
                .is_ok()
        );
        assert_eq!(w.todo.serialize_items(), saved);
    }
}

#[test]
fn an_explicit_empty_list_clears_and_a_missing_one_keeps() {
    let mut w = FocusWidget::default();
    assert!(w.on_init(&full_config("todo", "[ ] 買牛奶")).is_ok());
    assert!(w.on_config_changed(&full_config("todo", "")).is_ok());
    assert_eq!(w.todo.serialize_items(), "[ ] 買牛奶");
    assert!(
        w.on_config_changed(&full_config("todo", "notes_raw="))
            .is_ok()
    );
    assert!(w.todo.is_empty());
}

#[test]
fn pasted_lines_become_one_item() {
    let mut w = FocusWidget::default();
    assert!(w.on_init(&full_config("todo", "[ ] 買牛奶")).is_ok());
    assert!(w.on_action_with_payload("add_note", Some("寄信\r\nphase=long_break")));
    assert_eq!(
        w.todo.serialize_items(),
        "[ ] 寄信 phase=long_break\n[ ] 買牛奶"
    );
}
