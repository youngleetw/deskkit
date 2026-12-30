//! 解析、動作、等待中的變更與每種尺寸的版面。

use deskkit_render::layout::hit_test_action;
use deskkit_render::{ApproxTextMeasurer, DrawPrimitive, PrimitiveKind, compute_layout_flat};
use deskkit_sdk::notify_stub::take_open_uri_calls;
use deskkit_sdk::{FrameContext, ThemeMode, Widget, WidgetManifest, WidgetSize};

use crate::HomeWidget;
use crate::json::{Reader, Scalar};
use crate::model::{ControlKind, Home, Link, Status, number};

/// 三台裝置與兩個場景；`$busy` 這類欄位以取代的方式改變。
const STATE: &str = r#"{"v":1,"status":"ok","updated":9,"devices":[
{"id":"a","name":"落地燈","room":"客廳","kind":"light","link":"online","on":true,"busy":false,"error":null,"seen":null,"controls":[
{"key":"bright","label":"亮度","type":"range","value":60,"min":1,"max":100,"step":1,"unit":"%","role":"brightness"},
{"key":"mode","label":"情境","type":"choice","value":2,"options":[{"v":1,"label":"一般"},{"v":2,"label":"閱讀"}]},
{"key":"night","label":"夜燈","type":"toggle","value":false},
{"key":"blink","label":"閃一下","type":"action"},
{"key":"w","label":"功率","type":"value","value":8.5,"unit":"W"}]},
{"id":"b/2","name":"插座","room":"客廳","kind":"plug","link":"online","on":false,"busy":false},
{"id":"c","name":"溫度計","room":"臥室","kind":"sensor","link":"online","on":null,"controls":[
{"key":"t","label":"溫度","type":"value","value":26.4,"unit":"°C"}]}],
"scenes":[{"id":"s1","name":"睡前","icon":"moon"},{"id":"s2","name":"出門","icon":"??"}]}"#;

fn state(changes: &[(&str, &str)]) -> String {
    let mut text = STATE.replace('\n', "");
    for (from, to) in changes {
        assert!(text.contains(from), "{from}");
        text = text.replacen(from, to, 1);
    }
    format!("home_state={text}")
}

fn widget(style: &str, wire: &str) -> HomeWidget {
    let _ = take_open_uri_calls();
    let mut w = HomeWidget::default();
    w.on_init(&format!("style={style}\nhost_tz_offset_min=480"))
        .expect("init");
    w.on_config_changed(wire).expect("state");
    w
}

fn drawn(w: &HomeWidget, size: WidgetSize) -> Vec<DrawPrimitive> {
    let ctx = FrameContext::for_size(size, ThemeMode::Dark, 1.0);
    let nodes = w.on_render_flat(&ctx);
    assert!(nodes.len() <= 512, "{size:?}: {} 個節點", nodes.len());
    compute_layout_flat(&nodes, ctx.width_dip, ctx.height_dip, &ApproxTextMeasurer).expect("layout")
}

fn texts(w: &HomeWidget, size: WidgetSize) -> Vec<String> {
    let words = drawn(w, size).into_iter().filter_map(|p| match p.kind {
        PrimitiveKind::Text { content, .. } => Some(
            content
                .strip_prefix("[center]")
                .unwrap_or(&content)
                .to_string(),
        ),
        PrimitiveKind::Button { label, .. } if !label.is_empty() => Some(label),
        _ => None,
    });
    words.collect()
}

fn icon_of(w: &HomeWidget, size: WidgetSize, action: &str) -> Option<String> {
    drawn(w, size).into_iter().find_map(|p| match p.kind {
        PrimitiveKind::Button {
            action_id, icon, ..
        } if action_id == action => icon,
        _ => None,
    })
}

/// 把整份文字當成一個值讀完。
fn whole(text: &str) -> Option<Scalar<'_>> {
    let mut reader = Reader::new(text);
    let value = reader.scalar()?;
    reader.is_finished().then_some(value)
}

#[test]
fn json_reads_values_escapes_and_nesting() {
    let text = |t: &'static str| Some(Scalar::Text(t.into()));
    for (raw, value) in [
        (" 12 ", Some(Scalar::Number(12.0))),
        ("-2.5e1", Some(Scalar::Number(-25.0))),
        ("0.5", Some(Scalar::Number(0.5))),
        (
            "1234567890123456789",
            Some(Scalar::Number(1_234_567_890_123_456_789.0)),
        ),
        ("true", Some(Scalar::Bool(true))),
        ("null", Some(Scalar::Null)),
        (r#"[1,{"a":[]},"x"]"#, Some(Scalar::Null)),
        (r#""x\"\u4e2d\ud83d\udca1\n!""#, text("x\"中💡 !")),
        // 落單的代理對換成替代字元
        ("\"\\ud83dx\"", text("\u{fffd}x")),
    ] {
        assert_eq!(whole(raw), value, "{raw}");
    }
    // 型別不對的欄位當作沒有
    let number = Scalar::Number(1.0);
    assert_eq!((number.text(), number.flag()), ("", None));
}

#[test]
fn hostile_json_is_refused_without_stopping() {
    let deep = "[".repeat(5_000);
    let wide = format!("[{}1]", "1,".repeat(20_000));
    for bad in [
        "",
        "{",
        "{\"a\"",
        "{\"a\":}",
        "[1,]",
        "{,}",
        "nul",
        "tru",
        "\"abc",
        "\"\\",
        "\"\\u12",
        "\"\\x\"",
        "1 2",
        "{}x",
        "NaN",
        "1e999",
        "-",
        "{\"a\":1,}",
        "'a'",
        "\"\\u中文\"",
        &deep,
        &wide,
    ] {
        assert_eq!(
            whole(bad),
            None,
            "{}",
            bad.chars().take(12).collect::<String>()
        );
    }
    // 截斷在任何位置都不可以停住或恐慌
    let all = STATE.replace('\n', "");
    for at in (0..all.len()).filter(|at| all.is_char_boundary(*at)) {
        assert_eq!(Home::parse(&all[..at]), None);
    }
}

#[test]
fn partial_state_keeps_what_is_usable() {
    let home = Home::parse(
        r#"{"v":1,"status":"future","devices":[
        5,{"name":"沒有識別碼"},{"id":"a"},{"id":"a","name":"重複"},
        {"id":"b","name":"[bell] 燈\u0007","kind":"toaster","link":"?","on":"yes","controls":[
            {"key":"r","type":"range","min":5,"max":5},
            {"key":"r","type":"range","min":0,"max":10,"step":0,"value":99},
            {"key":"c","type":"choice","options":[]},
            {"key":"n","type":"hologram"},{"type":"action"},
            {"key":"v","type":"value"}]}],"scenes":[{"id":"s"},{"id":"t","name":"電影"}]}"#,
    )
    .expect("home");
    assert_eq!(home.status, Status::Ok);
    let ids: Vec<&str> = home.devices.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, ["a", "b"]);
    let lamp = &home.devices[1];
    assert_eq!(lamp.name, "［bell］ 燈");
    assert_eq!(
        (lamp.icon, lamp.link, lamp.on),
        ("device", Link::Offline, None)
    );
    assert_eq!(lamp.controls().len(), 2);
    let ControlKind::Range(range) = &lamp.controls()[0].kind else {
        unreachable!("range")
    };
    assert_eq!((range.value, range.step), (Some(10.0), 1.0));
    assert_eq!(lamp.controls()[1].text().as_deref(), Some("--"));
    assert_eq!(home.scenes.len(), 1);
    // 其他版本、太長或不是物件的內容整份不用
    for bad in ["[]", r#"{"v":2}"#, "{}"] {
        assert_eq!(Home::parse(bad), None);
    }
    assert_eq!(
        Home::parse(&format!("{{\"v\":1,\"x\":\"{}\"}}", "a".repeat(40_000))),
        None
    );
}

#[test]
fn counts_are_capped() {
    let devices: Vec<String> = (0..200).map(|n| format!("{{\"id\":\"{n}\"}}")).collect();
    let scenes: Vec<String> = (0..99)
        .map(|n| format!("{{\"id\":\"{n}\",\"name\":\"x\"}}"))
        .collect();
    let raw = format!(
        "{{\"v\":1,\"devices\":[{}],\"scenes\":[{}]}}",
        devices.join(","),
        scenes.join(",")
    );
    let home = Home::parse(&raw).expect("home");
    assert_eq!((home.devices.len(), home.scenes.len()), (24, 12));
}

#[test]
fn numbers_are_short() {
    let shown = [26.0, 26.44, -0.5, 100.0].map(number);
    assert_eq!(shown, ["26", "26.4", "-0.5", "100"]);
}

#[test]
fn a_broken_update_keeps_the_last_state() {
    let mut w = widget("overview", &state(&[]));
    w.on_config_changed("home_state={\"v\":1,\"dev")
        .expect("config");
    assert!(texts(&w, WidgetSize::Medium4x2).contains(&"落地燈".to_string()));
    w.on_config_changed("home_state=").expect("config");
    assert!(texts(&w, WidgetSize::Medium4x2).contains(&"還沒有裝置".to_string()));
}

#[test]
fn power_waits_for_the_host() {
    let size = WidgetSize::Medium4x2;
    let mut w = widget("overview", &state(&[]));
    assert!(texts(&w, size).contains(&"60%".to_string()));
    assert!(w.on_action("power:a"));
    assert_eq!(
        take_open_uri_calls(),
        ["deskkit-action://home/power?id=a&on=0"]
    );
    // 還沒確認：不說已經關了，也不能再按
    let words = texts(&w, size);
    assert!(!words.contains(&"60%".to_string()));
    assert_eq!(words.iter().filter(|t| *t == "關").count(), 1, "{words:?}");
    assert!(icon_of(&w, size, "power:a").is_none());
    assert!(!w.on_action("power:a"));
    assert_eq!(take_open_uri_calls(), [""; 0]);
    // 宿主說正在處理：繼續等
    let busy = ("\"on\":true,\"busy\":false", "\"on\":true,\"busy\":true");
    w.on_config_changed(&state(&[busy])).expect("busy");
    assert!(icon_of(&w, size, "power:a").is_none());
    // 確認了才變成關
    w.on_config_changed(&state(&[("\"on\":true", "\"on\":false")]))
        .expect("done");
    assert_eq!(texts(&w, size).iter().filter(|t| *t == "關").count(), 2);
    assert!(w.on_action("power:a"));
    assert_eq!(
        take_open_uri_calls(),
        ["deskkit-action://home/power?id=a&on=1"]
    );
}

#[test]
fn a_failed_change_goes_back_and_says_why() {
    let mut w = widget("device", &state(&[]));
    w.on_action_with_payload("range_0", Some("pos:0.8:0.5"));
    let _ = take_open_uri_calls();
    w.on_config_changed(&state(&[("\"error\":null", "\"error\":\"沒有回應\"")]))
        .expect("failed");
    let words = texts(&w, WidgetSize::Tall2x4);
    assert!(words.contains(&"沒有回應".to_string()));
    assert!(words.contains(&"60%".to_string()));
    assert!(!words.iter().any(|t| t.contains('→')));
}

#[test]
fn dragging_sends_each_step_once_and_shows_both_values() {
    let mut w = widget("device", &state(&[]));
    assert!(w.on_action_with_payload("range_0", Some("pos:0.8000:0.4")));
    assert!(!w.on_action_with_payload("range_0", Some("pos:0.8001:0.4")));
    assert!(w.on_action_with_payload("range_0", Some("pos:1.0:0.4")));
    assert_eq!(
        take_open_uri_calls(),
        [
            "deskkit-action://home/set?id=a&key=bright&value=80",
            "deskkit-action://home/set?id=a&key=bright&value=100"
        ]
    );
    let words = texts(&w, WidgetSize::Large4x4);
    assert!(words.contains(&"60% → 100%".to_string()), "{words:?}");
    // 大數值仍是裝置確認過的值
    let words = texts(&w, WidgetSize::Small2x2);
    assert!(words.contains(&"60%".to_string()), "{words:?}");
    for bad in [None, Some("pos:x:0"), Some("pos:NaN:0"), Some("0.5")] {
        assert!(!w.on_action_with_payload("range_0", bad));
    }
}

#[test]
fn choices_toggles_actions_and_scenes_send_their_own_verb() {
    let mut w = widget("device", &state(&[]));
    assert!(!w.on_action("choice_1_1"), "已經是這個選項");
    assert!(w.on_action("choice_1_0"));
    assert!(w.on_action("toggle_2"));
    assert!(!w.on_action("run_3"), "還在等上一個結果");
    w.on_config_changed(&state(&[("\"updated\":9", "\"updated\":10")]))
        .expect("settled");
    assert!(w.on_action("run_3"));
    assert!(w.on_action("scene:s1"));
    assert!(!w.on_action("scene:s2"), "一次一個場景");
    assert_eq!(
        take_open_uri_calls(),
        [
            "deskkit-action://home/set?id=a&key=mode&value=1",
            "deskkit-action://home/set?id=a&key=night&value=true",
            "deskkit-action://home/run?id=a&key=blink",
            "deskkit-action://home/scene?id=s1",
        ]
    );
}

#[test]
fn unknown_or_forged_actions_do_nothing() {
    let mut w = widget("device", &state(&[]));
    for id in [
        "",
        "power:",
        "power:zzz",
        "power:c",
        "scene:zzz",
        "range_9",
        "range_",
        "range_1",
        "choice_1",
        "choice_1_9",
        "choice_0_0",
        "toggle_0",
        "run_0",
        "run_x",
        "page",
        "x:y",
        "range_-1",
    ] {
        assert!(!w.on_action_with_payload(id, Some("pos:0.5:0.5")), "{id}");
    }
    assert_eq!(take_open_uri_calls(), [""; 0]);
}

#[test]
fn ids_are_encoded() {
    let mut w = widget("overview", &state(&[]));
    assert!(w.on_action("power:b/2"));
    assert_eq!(
        take_open_uri_calls(),
        ["deskkit-action://home/power?id=b%2F2&on=1"]
    );
}

#[test]
fn nothing_can_be_sent_without_a_network() {
    let off = ("\"status\":\"ok\"", "\"status\":\"network_off\"");
    for style in ["overview", "device", "scenes"] {
        let mut w = widget(style, &state(&[off]));
        for size in WidgetSize::ALL {
            for p in drawn(&w, size).iter().filter(|p| p.is_enabled()) {
                if let PrimitiveKind::Button { action_id, .. } = &p.kind {
                    assert!(
                        action_id == "refresh" || action_id.starts_with("page:"),
                        "{style} {size:?}: {action_id}"
                    );
                }
            }
        }
        for id in ["power:a", "scene:s1", "choice_1_0", "toggle_2", "run_3"] {
            assert!(!w.on_action(id), "{id}");
        }
        assert_eq!(take_open_uri_calls(), [""; 0]);
    }
}

#[test]
fn an_invalid_token_opens_the_manager() {
    let gone = ("\"link\":\"online\"", "\"link\":\"token_invalid\"");
    let mut w = widget("overview", &state(&[gone]));
    assert_eq!(
        icon_of(&w, WidgetSize::Medium4x2, "manage:a").as_deref(),
        Some("panel:cover")
    );
    w.on_action("manage:a");
    assert_eq!(take_open_uri_calls(), ["deskkit-action://home/manage?id=a"]);
}

#[test]
fn offline_devices_say_when_they_were_last_seen() {
    let away = (
        "\"link\":\"online\",\"on\":true,\"busy\":false,\"error\":null,\"seen\":null",
        "\"link\":\"offline\",\"on\":true,\"seen\":1000",
    );
    let w = widget("device", &state(&[away]));
    let words = texts(&w, WidgetSize::Small2x2);
    assert!(words.contains(&"離線".to_string()));
    assert!(words.contains(&"上次看到 08:00".to_string()), "{words:?}");
    assert!(!words.iter().any(|t| t.contains("60%")));
}

/// 按鍵與滑桿的位置。
fn spots(w: &HomeWidget, size: WidgetSize) -> Vec<[u32; 4]> {
    let keys = drawn(w, size).into_iter().filter(|p| {
        matches!(
            p.kind,
            PrimitiveKind::Button { .. } | PrimitiveKind::Slider { .. }
        )
    });
    keys.map(|p| [p.x, p.y, p.width, p.height].map(f32::to_bits))
        .collect()
}

#[test]
fn fixed_controls_do_not_move() {
    let steps = [
        state(&[("\"on\":true,\"busy\":false", "\"on\":true,\"busy\":true")]),
        state(&[("\"on\":true", "\"on\":false")]),
        state(&[("\"error\":null", "\"error\":\"沒有回應\"")]),
        state(&[("\"value\":60", "\"value\":100")]),
        state(&[("\"status\":\"ok\"", "\"status\":\"scanning\"")]),
    ];
    for style in ["overview", "device", "scenes"] {
        for size in WidgetSize::ALL {
            let mut w = widget(style, &state(&[]));
            // 6×4 與場景大卡的「現在開著」清單本來就會隨開關增減
            let listed = matches!(size, WidgetSize::XLarge6x4) && style != "device"
                || matches!(size, WidgetSize::Large4x4) && style == "scenes";
            let before = spots(&w, size);
            for step in &steps {
                w.on_config_changed(step).expect("step");
                if !listed || step.contains("\"on\":true") {
                    assert_eq!(spots(&w, size), before, "{style} {size:?} {step}");
                }
            }
        }
    }
}

#[test]
fn tiles_take_the_tap_and_inner_switches_stay_reachable() {
    let w = widget("overview", &state(&[]));
    for size in [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Tall2x4,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        let prims = drawn(&w, size);
        let tile = prims.iter().find(
            |p| matches!(&p.kind, PrimitiveKind::Button { action_id, .. } if action_id == "power:a"),
        );
        let tile = tile.expect("tile");
        assert!(tile.width >= 60.0 && tile.height >= 44.0, "{size:?}");
        let hit = hit_test_action(&prims, tile.x + 20.0, tile.y + 12.0);
        assert_eq!(hit, Some("power:a"), "{size:?}");
    }
    // 感測器沒有開關，點了沒有反應
    let prims = drawn(&w, WidgetSize::Medium4x2);
    assert!(!prims.iter().any(
        |p| matches!(&p.kind, PrimitiveKind::Button { action_id, .. } if action_id.ends_with(":c"))
    ));
}

#[test]
fn many_devices_are_paged_without_losing_any() {
    let devices: Vec<String> = (0..24)
        .map(|n| {
            format!(
                "{{\"id\":\"d{n}\",\"name\":\"燈{n}\",\"room\":\"房間{}\",\"link\":\"online\",\"on\":true}}",
                n / 5
            )
        })
        .collect();
    let wire = format!(
        "home_state={{\"v\":1,\"status\":\"ok\",\"devices\":[{}]}}",
        devices.join(",")
    );
    for size in [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Tall2x4,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        let mut w = widget("overview", &wire);
        let mut seen = std::collections::BTreeSet::new();
        for page in 0..24 {
            seen.extend(texts(&w, size).into_iter().filter(|t| t.starts_with('燈')));
            assert!(w.on_action(&format!("page:{}", page + 1)));
        }
        assert_eq!(seen.len(), 24, "{size:?}");
    }
}

#[test]
fn the_chosen_device_is_shown_or_asked_for() {
    let mut w = widget("device", &state(&[]));
    assert_eq!(w.device().map(|d| d.id.as_str()), Some("a"));
    w.on_config_changed("device=c").expect("config");
    assert!(texts(&w, WidgetSize::Small2x2).contains(&"26.4°C".to_string()));
    w.on_config_changed("device=gone").expect("config");
    assert!(texts(&w, WidgetSize::Small2x2).contains(&"選擇要顯示的裝置".to_string()));
}

#[test]
fn empty_states_offer_one_way_forward() {
    for (wire, words) in [
        ("", "還沒有裝置"),
        (
            "home_state={\"v\":1,\"status\":\"no_devices\"}",
            "還沒有裝置",
        ),
        (
            "home_state={\"v\":1,\"status\":\"scanning\"}",
            "尋找裝置中…",
        ),
    ] {
        let mut w = widget("overview", wire);
        let shown = texts(&w, WidgetSize::Medium4x2).join("|");
        assert!(shown.contains(words), "{shown}");
        for size in WidgetSize::ALL {
            assert!(icon_of(&w, size, "manage").is_some(), "{size:?}");
        }
        w.on_action("manage");
        assert_eq!(take_open_uri_calls(), ["deskkit-action://home/manage"]);
    }
}

#[test]
fn refresh_spins_until_the_next_state() {
    let mut w = widget("overview", &state(&[]));
    assert!(w.on_action("refresh"));
    assert!(!w.on_action("refresh"));
    assert_eq!(take_open_uri_calls(), ["deskkit-action://home/refresh"]);
    let size = WidgetSize::Large4x4;
    assert_eq!(
        icon_of(&w, size, "refresh").as_deref(),
        Some("refresh:busy")
    );
    w.on_config_changed(&state(&[("\"updated\":9", "\"updated\":10")]))
        .expect("state");
    assert_eq!(
        icon_of(&w, size, "refresh").as_deref(),
        Some("refresh:quiet")
    );
}

#[test]
fn the_manifest_declares_what_the_card_uses() {
    let manifest =
        WidgetManifest::from_toml_str(include_str!("../manifest.toml")).expect("manifest");
    assert_eq!(manifest.widget.id, crate::PACKAGE_ID);
    assert_eq!(manifest.widget.sizes.len(), WidgetSize::ALL.len());
    assert_eq!(manifest.permissions.host_actions, ["home.control"]);
    assert_eq!(manifest.permissions.telemetry, [""; 0]);
    // 一台裝置最多 8 個控制項，色溫用自己的滑桿
    for verb in ["range_", "warmth_"] {
        let named = |id: &str| id.starts_with(verb);
        let drags = manifest.actions.iter().filter(|a| a.drag && named(&a.id));
        assert_eq!(drags.count(), 8, "{verb}");
    }
}

#[test]
fn a_tile_lights_up_only_while_the_device_is_known_to_be_on() {
    let tile = |changes: &[(&str, &str)], id: &str| {
        icon_of(
            &widget("overview", &state(changes)),
            WidgetSize::Medium4x2,
            id,
        )
    };
    let lit = tile(&[], "power:a").expect("tile");
    assert!(lit.starts_with("panel_on."), "{lit}");
    let off = [("\"on\":true", "\"on\":false")];
    assert_eq!(tile(&off, "power:a").as_deref(), Some("panel:cover"));
    let gone = [("\"link\":\"online\"", "\"link\":\"offline\"")];
    assert_eq!(tile(&gone, "power:a"), None);
}

/// 宿主真正送出的狀態：鍵帶小數點、選項的值是數字、沒有錯誤時為空字串。
#[test]
fn the_real_host_state_can_be_read_and_answered() {
    use deskkit_home::controls::{Choice, Control as Sent, ControlType};
    use deskkit_home::state::{CardChoice, DeviceView, Link as SentLink, Snapshot};
    use serde_json::json;

    let id = "00000000000000aa";
    let control = |key: &str, role, kind, value| Sent {
        key: key.to_string(),
        label: "名稱",
        role,
        kind,
        value,
        min: None,
        max: None,
        step: None,
        unit: "",
        options: Vec::new(),
    };
    let snapshot = Snapshot {
        status: deskkit_home::state::Status::Ok,
        updated: 9,
        devices: vec![DeviceView {
            id: id.to_string(),
            name: "落地燈".to_string(),
            room: String::new(),
            kind: "light",
            link: SentLink::Online,
            on: Some(true),
            busy: false,
            ask: false,
            error: String::new(),
            seen: 0,
            controls: vec![
                Sent {
                    min: Some(json!(1)),
                    max: Some(json!(100)),
                    step: Some(json!(1)),
                    unit: "%",
                    ..control("2.2", "brightness", ControlType::Range, json!(60))
                },
                Sent {
                    options: vec![
                        Choice {
                            v: 0,
                            label: "一般".to_string(),
                        },
                        Choice {
                            v: 3,
                            label: "閱讀".to_string(),
                        },
                    ],
                    ..control("2.5", "mode", ControlType::Choice, json!(0))
                },
                control("a2.1", "action", ControlType::Action, json!(null)),
            ],
            basic: false,
            unsupported: false,
        }],
        scenes: Vec::new(),
    };
    let wire = format!("home_state={}", snapshot.card_json(&CardChoice::default()));
    let mut w = widget("device", &wire);
    let shown = texts(&w, WidgetSize::Large4x4);
    assert!(shown.iter().any(|t| t.contains("60%")), "{shown:?}");
    assert!(w.on_action("choice_1_1"));
    assert!(!w.on_action("run_2"), "上一個操作還沒有結果");
    assert_eq!(
        take_open_uri_calls(),
        [format!("deskkit-action://home/set?id={id}&key=2.5&value=3")]
    );
    let mut w = widget("device", &wire);
    assert!(w.on_action("run_2"));
    assert_eq!(
        take_open_uri_calls(),
        [format!("deskkit-action://home/run?id={id}&key=a2.1")]
    );
}

#[test]
fn unreadable_controls_do_not_take_the_home_down() {
    let odd = |controls: &str| {
        let text = format!(r#"{{"v":1,"devices":[{{"id":"a","controls":{controls}}}]}}"#);
        Home::parse(&text)
    };
    for controls in ["null", "7", "{}", "[]", "[}", "[nope]", r#"[{"key":]"#] {
        let Some(home) = odd(controls) else { continue };
        assert!(home.devices[0].controls().is_empty(), "{controls}");
    }
    // 名稱裡的括號與跳脫的引號不影響找結尾
    let home = odd(r#"[{"key":"k","label":"a]\"}[","type":"action"}]"#).expect("home");
    assert_eq!(home.devices[0].controls().len(), 1);
    // 沒有結尾的整份不用
    assert_eq!(odd("[[1]"), None);
}

#[test]
fn a_colour_temperature_uses_the_warm_to_cold_slider() {
    let warm = [("\"role\":\"brightness\"", "\"role\":\"color_temp\"")];
    let mut w = widget("device", &state(&warm));
    let sliders = |w: &HomeWidget| -> Vec<String> {
        let all = drawn(w, WidgetSize::Large4x4).into_iter();
        all.filter_map(|p| match p.kind {
            PrimitiveKind::Slider { action_id, .. } => Some(action_id),
            _ => None,
        })
        .collect()
    };
    assert_eq!(sliders(&w), ["warmth_0"]);
    assert!(w.on_action_with_payload("warmth_0", Some("pos:0.5:0.5")));
}

#[test]
fn long_texts_end_at_their_own_quote() {
    // 引號與跳脫落在每一個位置，前後都接上非 ASCII 文字
    for before in 0..20 {
        for after in 0..10 {
            let (a, b) = ("燈".repeat(before), "x".repeat(after));
            let text = format!(r#""{a}\"\\{b}""#);
            let read = whole(&text).expect("text");
            assert_eq!(read.text(), format!("{a}\"\\{b}"));
            let list = format!("[{text},[{text}]]tail");
            let mut reader = Reader::new(&list);
            assert_eq!(reader.raw_list(), Some(&list[..list.len() - 4]));
        }
    }
}

/// 名稱很長、只差最後幾個字的兩台裝置，在每一種尺寸都分得出來。
#[test]
fn long_names_stay_apart() {
    let changes = [
        ("落地燈", "二樓主臥室靠窗的讀書燈 1"),
        ("插座", "二樓主臥室靠窗的讀書燈 2"),
    ];
    let w = widget("overview", &state(&changes));
    for size in [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Tall2x4,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        let words = texts(&w, size);
        for end in ["燈 1", "燈 2"] {
            assert!(words.iter().any(|t| t.ends_with(end)), "{size:?} {words:?}");
        }
    }
}

/// 名稱開頭的房間：有房間小標時不重複；沒有小標時放得下就照寫，另一間有同名的裝置時留著。
#[test]
fn the_room_is_not_said_twice() {
    let w = widget("overview", &state(&[("落地燈", "客廳落地燈")]));
    let shows = |w: &HomeWidget, size, name: &str| texts(w, size).contains(&name.to_string());
    assert!(shows(&w, WidgetSize::Large4x4, "落地燈"));
    assert!(shows(&w, WidgetSize::Medium4x2, "客廳落地燈"));
    assert!(shows(&w, WidgetSize::Small2x2, "落地燈"));
    let twins = [("落地燈", "客廳落地燈"), ("溫度計", "臥室落地燈")];
    let words = texts(&widget("overview", &state(&twins)), WidgetSize::Small2x2);
    for start in ["客", "臥"] {
        assert!(words.iter().any(|t| t.starts_with(start)), "{words:?}");
    }
    // 剩下的只有編號時不拿掉房間
    let w = widget("overview", &state(&[("落地燈", "客廳2")]));
    assert!(shows(&w, WidgetSize::Large4x4, "客廳2"));
}

/// 大數值已經寫著的讀數不再列一次；選項有讀數可看時，大數值是讀數。
#[test]
fn a_reading_is_written_once() {
    let mut w = widget(
        "device",
        &state(&[(
            r#""value":26.4,"unit":"°C"}"#,
            r#""value":26.4,"unit":"°C"},{"key":"h","label":"濕度","type":"value","value":58,"unit":"%"}"#,
        )]),
    );
    w.on_config_changed("device=c").expect("config");
    for size in WidgetSize::ALL {
        let words = texts(&w, size);
        let count = |text: &str| words.iter().filter(|t| *t == text).count();
        assert_eq!(
            count("26.4°C") + count("26.4°C · 58%"),
            1,
            "{size:?} {words:?}"
        );
        assert!(count("58%") <= 1, "{size:?} {words:?}");
    }
}

/// 四個讀數的感測器：底板與其他裝置都留在卡片的內距以內。
#[test]
fn a_sensor_with_four_readings_fits() {
    let more = r#""value":26.4,"unit":"°C"},{"key":"h","label":"濕度","type":"value","value":58,"unit":"%"},{"key":"p","label":"PM2.5","type":"value","value":8,"unit":"μg/m³"},{"key":"c","label":"二氧化碳","type":"value","value":1204,"unit":"ppm"}"#;
    for readings in [r#""value":26.4,"unit":"°C"}"#, more] {
        let mut w = widget(
            "device",
            &state(&[(r#""value":26.4,"unit":"°C"}"#, readings)]),
        );
        w.on_config_changed("device=c").expect("config");
        for size in [
            WidgetSize::Tall2x4,
            WidgetSize::Large4x4,
            WidgetSize::XLarge6x4,
        ] {
            let bottom = size.dip_dimensions().1 - 15.5;
            for p in drawn(&w, size) {
                let whole_card = p.height > bottom;
                assert!(whole_card || p.y + p.height <= bottom, "{size:?} {p:?}");
            }
        }
    }
}

/// 打開電暖器：宿主要求再點一次時，同一個位置說明，第二下送出同樣的操作。
#[test]
fn a_heater_asks_for_a_second_tap_in_the_same_place() {
    let cold = [
        ("\"kind\":\"light\"", "\"kind\":\"heater\""),
        ("\"on\":true", "\"on\":false"),
    ];
    let mut asked = cold.to_vec();
    asked.push(("\"busy\":false", "\"busy\":false,\"ask\":true"));
    let send = ["deskkit-action://home/power?id=a&on=1"];
    for size in WidgetSize::ALL {
        let mut w = widget("overview", &state(&cold));
        let place = spots(&w, size);
        assert!(w.on_action("power:a"));
        assert_eq!(take_open_uri_calls(), send);
        w.on_config_changed(&state(&asked)).expect("asked");
        let words = texts(&w, size);
        assert!(
            words.iter().any(|t| t.starts_with("再點")),
            "{size:?} {words:?}"
        );
        assert_eq!(spots(&w, size), place, "{size:?}");
        assert!(w.on_action("power:a"));
        assert_eq!(take_open_uri_calls(), send);
    }
    let scene = [("\"icon\":\"moon\"", "\"icon\":\"moon\",\"ask\":true")];
    let mut w = widget("scenes", &state(&scene));
    let words = texts(&w, WidgetSize::Medium4x2);
    assert!(
        ["睡前", "再點一次"]
            .iter()
            .all(|t| words.contains(&t.to_string()))
    );
    assert!(w.on_action("scene:s1"));
    assert_eq!(take_open_uri_calls(), ["deskkit-action://home/scene?id=s1"]);
}
