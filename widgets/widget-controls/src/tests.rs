//! 全部以宿主狀態的文字與 `notify_stub` 測試，不碰這台電腦的任何設定。

use deskkit_render::{ApproxTextMeasurer, DrawPrimitive, PrimitiveKind, compute_layout_flat};
use deskkit_sdk::notify_stub::take_open_uri_calls;
use deskkit_sdk::{AudioSnapshot, FlatNodeKind, SemanticColor, ThemeMode, WidgetSize};

use super::*;

const ALL_OFF: &str =
    "controls_state=wifi:off;bluetooth:off;hdr:off;dark:off;light:40;screen:2560x1440@144";
const DEVICES: &str = "audio_devices_state=d1|喇叭 (Realtek(R) Audio)|62|0|1|speaker;d2|AirPods Pro|55|0|0|headphones";

fn widget(config: &str) -> ControlsWidget {
    let mut widget = ControlsWidget::default();
    widget.on_init(config).expect("init");
    let _ = take_open_uri_calls();
    widget
}

fn heard(widget: &mut ControlsWidget, percent: u8, muted: bool) {
    let batch = MaskedTelemetryBatch {
        audio: Some(AudioSnapshot {
            volume_pct: percent,
            muted,
        }),
        ..Default::default()
    };
    widget.on_telemetry(&batch);
}

fn drawn(widget: &ControlsWidget, size: WidgetSize) -> Vec<DrawPrimitive> {
    let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
    let nodes = widget.on_render_flat(&ctx);
    compute_layout_flat(&nodes, ctx.width_dip, ctx.height_dip, &ApproxTextMeasurer).expect("layout")
}

/// 每個可以操作的節點與它的位置。
fn keys(widget: &ControlsWidget, size: WidgetSize) -> Vec<(String, [i32; 4])> {
    #[allow(clippy::cast_possible_truncation)]
    let at = |p: &DrawPrimitive| [p.x, p.y, p.width, p.height].map(|v| v.round() as i32);
    drawn(widget, size)
        .iter()
        .filter_map(|p| match &p.kind {
            PrimitiveKind::Button { action_id, .. } | PrimitiveKind::Slider { action_id, .. } => {
                Some((action_id.clone(), at(p)))
            }
            _ => None,
        })
        .collect()
}

fn calls() -> Vec<String> {
    take_open_uri_calls()
        .into_iter()
        .map(|uri| uri.replace("deskkit-action://", ""))
        .collect()
}

#[test]
fn a_press_asks_for_the_opposite_state_once() {
    let mut w = widget(ALL_OFF);
    assert!(w.on_action("switch:wifi"));
    assert_eq!(calls(), ["controls/switch?wifi=on"]);
    // 等 Windows 回報之前不會再送出，也不先畫成已開啟
    assert_eq!(w.panel.look(Item::Wifi), Look::Waiting);
    assert!(!w.on_action("switch:wifi"));
    assert_eq!(calls(), [""; 0]);
    w.on_config_changed("controls_state=wifi:on;bluetooth:off;hdr:off;dark:off")
        .expect("config");
    w.on_action("switch:wifi");
    assert_eq!(calls(), ["controls/switch?wifi=off"]);
}

#[test]
fn dark_mode_and_locked_items_open_windows_settings() {
    let mut w = widget("controls_state=wifi:locked;bluetooth:on;hdr:locked;dark:on");
    for size in WidgetSize::ALL {
        for (id, _) in keys(&w, size) {
            assert_ne!(id, "switch:dark", "{size:?}");
            assert_ne!(id, "switch:wifi", "{size:?}");
        }
    }
    w.on_action("switch:dark");
    w.on_action("switch:wifi");
    assert_eq!(calls(), [""; 0]);
    w.on_action("settings:colors");
    w.on_action("settings:wifi");
    w.on_action("settings:privacy");
    assert_eq!(
        calls(),
        ["controls/settings?colors", "controls/settings?wifi"]
    );
}

#[test]
fn settings_and_imported_layouts_never_do_anything() {
    let mut w = ControlsWidget::default();
    let hostile = "controls_state=wifi:off~;bluetooth:on!;dark:on;light:0\n\
                   narrow_keys=screen\nswitch:wifi=on\nbrightness_set=pos:0:0\nmute=true\n\
                   action=controls/switch?wifi=off";
    w.on_init(hostile).expect("init");
    w.on_config_changed(hostile).expect("config");
    heard(&mut w, 30, false);
    for size in WidgetSize::ALL {
        let _ = drawn(&w, size);
    }
    assert_eq!(take_open_uri_calls(), [""; 0]);
}

#[test]
fn sliders_send_the_position_and_ignore_repeats() {
    let mut w = widget(ALL_OFF);
    heard(&mut w, 62, false);
    assert!(w.on_action_with_payload("brightness_set", Some("pos:0.7000:0.5")));
    assert!(!w.on_action_with_payload("brightness_set", Some("pos:0.7000:0.5")));
    assert!(w.on_action_with_payload("volume_set", Some("pos:0.2500:0.5")));
    assert_eq!(calls(), ["controls/brightness?70", "audio/set-volume?25"]);
    for bad in [None, Some("pos:x:0"), Some("70")] {
        assert!(!w.on_action_with_payload("brightness_set", bad));
    }
    // 沒有內建螢幕：沒有滑桿，也不會送出
    let mut desktop = widget("controls_state=wifi:on;bluetooth:none;hdr:none;dark:on");
    assert!(!desktop.on_action_with_payload("brightness_set", Some("pos:0.5:0.5")));
    assert!(!desktop.on_action_with_payload("volume_set", Some("pos:0.5:0.5")));
    assert!(!desktop.on_action("mute"));
    assert_eq!(calls(), [""; 0]);
}

#[test]
fn dragging_a_muted_volume_turns_the_sound_back_on() {
    let mut w = widget(ALL_OFF);
    heard(&mut w, 62, true);
    w.on_action_with_payload("volume_set", Some("pos:0.3:0.5"));
    assert_eq!(calls(), ["audio/toggle-mute", "audio/set-volume?30"]);
}

#[test]
fn choosing_an_output_uses_the_listed_device() {
    let mut w = widget(&format!("{ALL_OFF}\n{DEVICES}"));
    let names: Vec<_> = w.panel.outputs.iter().map(|o| (&*o.name, o.icon)).collect();
    assert_eq!(
        names,
        [("Realtek Audio", "speaker"), ("AirPods Pro", "headset")]
    );
    w.on_action("output:0");
    w.on_action("output:7");
    assert!(calls().is_empty(), "已經在用的與不存在的");
    w.on_action("output:1");
    assert_eq!(calls(), ["audio/set-default?d2"]);
}

#[test]
fn keys_stay_in_place_whatever_the_state() {
    let states = [
        "controls_state=wifi:on;bluetooth:on;hdr:on;dark:on;light:100",
        "controls_state=wifi:off!;bluetooth:locked;hdr:on;dark:off;light:3",
    ];
    for size in WidgetSize::ALL {
        let places: Vec<Vec<[i32; 4]>> = states
            .iter()
            .map(|state| {
                let mut w = widget(&format!("{state}\n{DEVICES}"));
                heard(&mut w, 62, false);
                keys(&w, size).into_iter().map(|(_, at)| at).collect()
            })
            .collect();
        assert_eq!(places[0], places[1], "{size:?}");
        assert!(!places[0].is_empty(), "{size:?}");
    }
}

#[test]
fn missing_items_stay_on_the_card_without_a_key() {
    let w = widget("controls_state=wifi:on;bluetooth:none;hdr:none;dark:on");
    for size in WidgetSize::ALL {
        for (id, _) in keys(&w, size) {
            assert!(!id.starts_with("switch:bluetooth") && !id.starts_with("switch:hdr"));
        }
    }
    let texts: Vec<String> = drawn(&w, WidgetSize::Small2x2)
        .iter()
        .filter_map(|p| match &p.kind {
            PrimitiveKind::Text { content, .. } => Some(content.clone()),
            _ => None,
        })
        .collect();
    for text in ["藍牙", "沒有", "HDR", "不支援"] {
        assert!(texts.iter().any(|t| t == text), "{text}");
    }
}

#[test]
fn switches_say_their_name_and_state() {
    let w = widget(&format!("{ALL_OFF}\n{DEVICES}"));
    for size in WidgetSize::ALL {
        let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
        for node in w.on_render_flat(&ctx) {
            if let FlatNodeKind::Button {
                action_id, label, ..
            } = &node.kind
            {
                assert!(
                    node.accessible_label.is_some() || !label.is_empty(),
                    "{size:?} {action_id}"
                );
                if action_id == "switch:wifi" {
                    assert_eq!(node.accessible_label.as_deref(), Some("Wi-Fi，關閉"));
                }
            }
        }
    }
}

/// 開啟中的磚切換失敗時也要看得出來，不能和一般的「開啟」一樣。
#[test]
fn a_failed_switch_is_visible_even_while_on() {
    let marks = |state: &str, size| {
        let w = widget(&format!("controls_state={state}"));
        drawn(&w, size)
            .iter()
            .filter(|p| {
                matches!(&p.kind, PrimitiveKind::Text { content, .. }
                    if matches!(content.as_str(), "!" | "[col]"))
            })
            .count()
    };
    for size in WidgetSize::ALL {
        assert_eq!(
            marks("wifi:on!;bluetooth:on;hdr:off;dark:on;light:5", size),
            1,
            "{size:?}"
        );
        assert_eq!(
            marks("wifi:on;bluetooth:on;hdr:off;dark:on;light:5", size),
            0,
            "{size:?}"
        );
    }
}

/// 靜音時滑桿與數值留在原本的音量，每個有音量的尺寸都能切換靜音。
#[test]
fn muting_keeps_the_level_on_the_slider() {
    let mut w = widget(ALL_OFF);
    heard(&mut w, 62, true);
    for size in WidgetSize::ALL
        .into_iter()
        .filter(|s| !s.is_slim() && *s != WidgetSize::Small2x2)
    {
        let shown = drawn(&w, size);
        assert!(shown.iter().any(|p| matches!(&p.kind,
            PrimitiveKind::Slider { action_id, ratio, color }
                if action_id == "volume_set" && (*ratio - 0.62).abs() < 0.001 && *color == SemanticColor::Tertiary)), "{size:?}");
        assert!(
            keys(&w, size).iter().any(|(id, _)| id == "mute"),
            "{size:?}"
        );
    }
}
