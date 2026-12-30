use deskkit_render::{ApproxTextMeasurer, DrawPrimitive, PrimitiveKind, compute_layout_flat};
use deskkit_sdk::notify_stub::take_open_uri_calls;
use deskkit_sdk::{FrameContext, ThemeMode, Widget, WidgetSize};

use super::*;
use crate::notes::MAX_NOTES;

fn widget(config: &str) -> StickyWidget {
    let mut widget = StickyWidget::default();
    widget.on_init(config).expect("init");
    widget
}

fn drawn(widget: &StickyWidget, size: WidgetSize) -> Vec<DrawPrimitive> {
    let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
    let nodes = widget.on_render_flat(&ctx);
    compute_layout_flat(&nodes, ctx.width_dip, ctx.height_dip, &ApproxTextMeasurer).expect("layout")
}

fn say(widget: &mut StickyWidget, action: &str, text: &str) -> bool {
    widget.on_action_with_payload(action, Some(text))
}

#[test]
fn notes_can_be_written_added_and_deleted() {
    let mut w = widget("color=yellow");
    assert!(w.board.shown().is_none());
    assert!(say(&mut w, "edit", "  買牛奶  "));
    assert_eq!(w.board.shown().map(|n| n.text.as_str()), Some("買牛奶"));
    assert!(!say(&mut w, "edit", "買牛奶"), "沒有改變就不重存");
    assert!(say(&mut w, "add", "繳房租"));
    assert_eq!(w.board.others().count(), 1);
    assert!(w.on_action("next"));
    assert_eq!(w.board.shown().map(|n| n.text.as_str()), Some("買牛奶"));
    // 清空文字等於刪除
    assert!(say(&mut w, "edit", "   "));
    assert_eq!(w.board.shown().map(|n| n.text.as_str()), Some("繳房租"));
    assert!(w.on_action("delete"));
    assert!(!w.on_action("delete"));
    assert!(w.board.shown().is_none());
}

#[test]
fn a_card_holds_at_most_eight_notes() {
    let mut w = widget("");
    for i in 0..MAX_NOTES {
        assert!(say(&mut w, "add", &format!("第 {i} 則")));
    }
    assert!(!say(&mut w, "add", "再一則"));
    let _ = take_open_uri_calls();
    assert!(!w.on_action("ask_add"));
    assert!(take_open_uri_calls().is_empty(), "滿了就不開輸入框");
}

#[test]
fn colours_follow_the_note_and_the_setting() {
    let mut w = widget("color=pink");
    say(&mut w, "add", "一");
    say(&mut w, "add", "二");
    assert_eq!(w.board.tint(), Tint::Pink);
    assert!(w.on_action("color"));
    assert_eq!(w.board.tint(), Tint::Green);
    // 設定沒有變就不蓋掉卡片上選的
    w.on_config_changed("color=pink").expect("config");
    assert_eq!(w.board.tint(), Tint::Green);
    w.on_config_changed("color=blue").expect("config");
    assert_eq!(w.board.tint(), Tint::Blue);
    w.on_action("next");
    assert_eq!(w.board.tint(), Tint::Pink, "其他則不變");
}

#[test]
fn saved_notes_come_back_unchanged() {
    let mut w = widget("color=green");
    say(&mut w, "add", "分號; 反斜線\\r 換行\n第二行");
    say(&mut w, "add", "二");
    w.on_action("next");
    let again = Board::from_wire(&w.board.to_wire());
    assert_eq!(again, w.board);
    // 讀不懂的行略過
    let broken = Board::from_wire("v1;9;pink;\n???\npink;abc;x\nblue;5;好\nblue;6;\n");
    assert_eq!(broken.shown().map(|n| n.text.as_str()), Some("好"));
    assert_eq!(broken.others().count(), 0);
    assert!(Board::from_wire("").shown().is_none());
}

#[test]
fn settings_and_imported_layouts_never_carry_text_or_actions() {
    let _ = take_open_uri_calls();
    let w = widget("color=blue\nedit=惡意\nadd=惡意\nsticky_v1=v1;0;pink;\\npink;1;惡意");
    assert!(w.board.shown().is_none());
    assert_eq!(take_open_uri_calls(), [""; 0]);
    let manifest = include_str!("../manifest.toml");
    assert_eq!(manifest.matches("[[config]]").count(), 1, "設定裡只有顏色");
}

#[test]
fn the_prompt_starts_with_the_current_text() {
    let mut w = widget("");
    say(&mut w, "add", "買牛奶 & 蛋");
    let _ = take_open_uri_calls();
    assert!(!w.on_action("ask_edit"));
    assert_eq!(
        take_open_uri_calls(),
        ["deskkit-action://card/prompt?action=edit&initial=買牛奶 %26 蛋"]
    );
}

#[test]
fn keys_stay_in_place_whatever_the_text() {
    let long = "很長的內容".repeat(80);
    for size in WidgetSize::ALL {
        let place = |text: &str| {
            let mut w = widget("");
            say(&mut w, "add", text);
            drawn(&w, size)
                .iter()
                .find_map(|p| match &p.kind {
                    PrimitiveKind::Button { action_id, .. } if action_id == "ask_edit" => {
                        Some((p.x, p.y, p.width, p.height))
                    }
                    _ => None,
                })
                .expect("edit key")
        };
        let (short, full) = (place("短"), place(&long));
        assert_eq!(short, full, "{size:?}");
        assert!(short.2 >= 28.0 && short.3 >= 28.0, "{size:?}");
    }
}

#[test]
fn every_icon_button_has_a_spoken_name() {
    let mut w = widget("");
    for text in ["一", "二", "三"] {
        say(&mut w, "add", text);
    }
    for size in WidgetSize::ALL {
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        for node in w.on_render_flat(&ctx) {
            if let deskkit_sdk::FlatNodeKind::Button { action_id, .. } = &node.kind {
                assert!(node.accessible_label.is_some(), "{size:?} {action_id}");
            }
        }
    }
}

#[test]
fn lines_break_like_chinese_text() {
    let (lines, whole) = wrap::lines("今天要買牛奶，雞蛋。", 10.0, 60.0, 4);
    assert_eq!(lines, ["今天要買牛", "奶，雞蛋。"], "句讀不放到行首");
    assert!(whole);
    let (lines, whole) = wrap::lines("一二三四五六七八", 10.0, 40.0, 1);
    assert_eq!(
        (lines.as_slice(), whole),
        (&["一二三…".to_string()][..], false)
    );
    assert_eq!(wrap::lines("   ", 10.0, 40.0, 2).0, [""; 0]);
    let link = "https://example.com/".repeat(4);
    assert!(
        wrap::lines(&link, 10.0, 60.0, 20).0.len() > 4,
        "沒有空白的長字也會換行"
    );
}

fn sizes(widget: &StickyWidget, size: WidgetSize) -> Vec<(String, f32, u16)> {
    drawn(widget, size)
        .into_iter()
        .filter_map(|p| match p.kind {
            PrimitiveKind::Text {
                content,
                size,
                weight,
                ..
            } => Some((content, size, weight)),
            _ => None,
        })
        .collect()
}

/// 大卡片的標題與內文分得出層級；大字只給一行寫得完的短句，自己以「…」結尾的不算被截短。
#[test]
fn titles_and_short_lines_stand_out_on_large_cards() {
    let mut w = widget("");
    say(&mut w, "add", "週末採買：牛奶、雞蛋");
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        let all = sizes(&w, size);
        let of = |t: &str| all.iter().find(|(c, ..)| c == t).map(|(_, s, w)| (*s, *w));
        let (title, body) = (
            of("週末採買").expect("title"),
            of("牛奶、雞蛋").expect("body"),
        );
        assert!(
            title.0 > body.0 && title.1 == 600 && body.1 == 400,
            "{all:?}"
        );
    }
    for (note, expected) in [("繳房租", 28.0), ("繳房租…", 28.0)] {
        say(&mut w, "edit", note);
        assert!(
            sizes(&w, WidgetSize::Large4x4)
                .iter()
                .any(|(c, s, _)| c == note && (s - expected).abs() < 0.1),
            "{note}"
        );
    }
}

/// 略過放不下的字級只是省下運算，選到的字級與逐一嘗試相同。
#[test]
fn skipping_sizes_never_changes_the_result() {
    let base = "買牛奶, Wi-Fi 分享給客人（第二組）  https://example.com/a ";
    for count in 1..400 {
        let note: String = base.chars().cycle().take(count).collect();
        let total = wrap::ink_ems(&note);
        for size in [15.0, 17.0, 20.0, 22.0] {
            for rows in [1_u8, 3, 6] {
                let (_, whole) = wrap::lines(&note, size, 128.0, usize::from(rows));
                if whole {
                    assert!(
                        total * size <= 128.0 * f32::from(rows) + 0.5,
                        "{count} {size}"
                    );
                }
            }
        }
    }
}
