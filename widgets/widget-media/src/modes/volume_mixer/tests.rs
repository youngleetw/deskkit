use deskkit_sdk::{AudioSnapshot, FlatNodeKind, ThemeMode};

use super::*;

const SIZES: [WidgetSize; 7] = WidgetSize::ALL;

fn flat(w: &VolumeMixerMode, size: WidgetSize) -> Vec<FlatUiNode> {
    w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
}

fn texts(w: &VolumeMixerMode, size: WidgetSize) -> Vec<String> {
    flat(w, size)
        .into_iter()
        .filter_map(|n| match n.kind {
            // 「[center]」是宿主的置中標記，不是文字內容
            FlatNodeKind::Text { content, .. } => Some(content.replace("[center]", "")),
            _ => None,
        })
        .collect()
}

fn has(w: &VolumeMixerMode, size: WidgetSize, wanted: &str) -> bool {
    texts(w, size).iter().any(|t| t == wanted)
}

/// (`action_id`, 標籤, 圖示)
fn buttons(w: &VolumeMixerMode, size: WidgetSize) -> Vec<(String, String, String)> {
    flat(w, size)
        .into_iter()
        .filter_map(|n| match n.kind {
            FlatNodeKind::Button {
                action_id,
                label,
                icon,
                ..
            } => Some((action_id, label, icon.unwrap_or_default())),
            _ => None,
        })
        .collect()
}

fn sliders(w: &VolumeMixerMode, size: WidgetSize) -> Vec<(String, f32, SemanticColor)> {
    flat(w, size)
        .into_iter()
        .filter_map(|n| match n.kind {
            FlatNodeKind::Slider {
                action_id,
                ratio,
                color,
                ..
            } => Some((action_id, ratio, color)),
            _ => None,
        })
        .collect()
}

fn audio(volume_pct: u8, muted: bool) -> MaskedTelemetryBatch {
    MaskedTelemetryBatch {
        audio: Some(AudioSnapshot { volume_pct, muted }),
        ..MaskedTelemetryBatch::default()
    }
}

/// 字級下限：所有文字不小於 11.5 DIP。
fn assert_readable(w: &VolumeMixerMode) {
    for size in SIZES {
        assert!(flat(w, size).iter().all(|n| match &n.kind {
            FlatNodeKind::Text { size, content, .. } => *size >= 11.5 && !content.ends_with('…'),
            _ => true,
        }));
    }
}

const TWO: &str = "audio_devices_state = d1|Realtek Audio|82|0|1;d2|AirPods Pro|55|0|0";

fn mixer(config: &str) -> VolumeMixerMode {
    let mut w = VolumeMixerMode::default();
    assert!(w.on_init(config).is_ok());
    w
}

/// 2×2 與 4×2 目前裝置的名稱（文字，或有其他裝置可選時的按鈕）。
fn shows_device(w: &VolumeMixerMode, size: WidgetSize, name: &str) -> bool {
    let button = |b: &(String, String, String)| b.0 == "outputs_open" && b.1.starts_with(name);
    has(w, size, name) || buttons(w, size).iter().any(button)
}

fn ids(w: &VolumeMixerMode, size: WidgetSize) -> Vec<String> {
    buttons(w, size).into_iter().map(|b| b.0).collect()
}

/// 每個尺寸都只有一條可拖曳的主音量滑桿（1×2 是加減鍵），靜音時停在原位並變灰。
#[test]
fn the_master_volume_is_one_slider_at_every_size() {
    let mut w = mixer(TWO);
    assert_readable(&w);
    for size in SIZES {
        let s = sliders(&w, size);
        if size == WidgetSize::Narrow1x2 {
            assert_eq!(s.len(), 0);
            assert_eq!(ids(&w, size), ["vol_up", "toggle_mute", "vol_down"]);
            assert!(has(&w, size, "82%"));
            continue;
        }
        assert_eq!(s.len(), 1, "{size:?}");
        assert_eq!(s[0].0, "volume_set");
        assert!((s[0].1 - 0.82).abs() < 0.001);
        assert_eq!(s[0].2, SemanticColor::Accent);
        // 音量是大數字；四格高的裝置列各寫自己的音量，使用中的也一樣
        let large = matches!(
            size,
            WidgetSize::Tall2x4 | WidgetSize::Large4x4 | WidgetSize::XLarge6x4
        );
        let times = texts(&w, size).iter().filter(|t| *t == "82%").count();
        assert_eq!(times, 1 + usize::from(large));
    }
    assert!(w.on_action("toggle_mute"));
    for size in SIZES {
        for s in sliders(&w, size) {
            assert!((s.1 - 0.82).abs() < 0.001);
            assert_eq!(s.2, SemanticColor::Tertiary);
        }
        assert!(has(&w, size, "82%"), "{size:?}");
        let mute = buttons(&w, size);
        assert!(
            mute.iter().any(|b| b.2.starts_with("speaker_mute")),
            "{size:?}"
        );
    }
}

#[test]
fn small_sizes_have_volume_keys_and_large_sizes_a_mute_key_per_device() {
    let mut w = mixer(TWO);
    for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
        assert_eq!(
            ids(&w, size),
            ["outputs_open", "vol_down", "toggle_mute", "vol_up"]
        );
        assert!(shows_device(&w, size, "Realtek Audio"));
    }
    assert!(w.on_action("toggle_mute:1"));
    // 大尺寸：快速設定、使用中的裝置，以及另一台自己的靜音鍵、音量條與音量；加減鍵只在 6×4
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        let shown = ids(&w, size);
        for wanted in [
            "vol_down",
            "toggle_mute",
            "vol_up",
            "volume_preset:20",
            "volume_preset:80",
            "set_device:d1",
            "set_device:d2",
            "toggle_mute:1",
        ] {
            assert!(shown.iter().any(|id| id == wanted), "{size:?} {wanted}");
        }
        assert!(has(&w, size, "55%"), "{size:?}");
        for id in ["vol_down:1", "vol_up:1"] {
            let steps = shown.iter().any(|shown| shown == id);
            assert_eq!(steps, size == WidgetSize::XLarge6x4, "{size:?} {id}");
        }
        let level = flat(&w, size)
            .iter()
            .filter(|n| matches!(n.kind, FlatNodeKind::ProgressBar { .. }))
            .count();
        assert_eq!(level, 2, "{size:?}");
    }
}

/// 裝置越多，每台寫得越少，但卡片上都看得到名稱與音量；大數字不隨卡片放大。
#[test]
fn large_cards_adapt_to_the_number_of_devices() {
    for count in 1..=12_usize {
        let list: Vec<String> = (1..=count)
            .map(|i| format!("d{i}|裝置 {i}|{}|0|{}", i + 20, u8::from(i == 1)))
            .collect();
        let w = mixer(&format!("audio_devices_state = {}", list.join(";")));
        for (size, max) in [(WidgetSize::Large4x4, 5), (WidgetSize::XLarge6x4, 8)] {
            let shown = ids(&w, size);
            let rows = shown
                .iter()
                .filter(|i| i.starts_with("set_device:"))
                .count();
            let wanted = match count {
                1 => 0,
                n if n <= max => n,
                _ => max - 1,
            };
            assert_eq!(rows, wanted, "{size:?} {count}");
            let biggest = flat(&w, size)
                .iter()
                .filter_map(|n| match n.kind {
                    FlatNodeKind::Text { size, .. } => Some(size),
                    _ => None,
                })
                .fold(0.0, f32::max);
            assert!(biggest <= 36.0, "{size:?} {count} {biggest}");
        }
    }
}

/// 只有一台裝置時沒有清單：名稱在標題下，且保留靜音鍵。
#[test]
fn a_single_device_uses_the_whole_card() {
    let w = mixer("audio_devices_state = d1|Realtek Audio|82|0|1");
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        assert!(has(&w, size, "Realtek Audio"), "{size:?}");
    }
    for size in [
        WidgetSize::Tall2x4,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        assert_eq!(ids(&w, size)[..3], ["vol_down", "toggle_mute", "vol_up"]);
        // 沒有清單的空間改寫裝置資料
        assert!(has(&w, size, "類型") && has(&w, size, "使用中"), "{size:?}");
    }
}

#[test]
fn waiting_state_shows_no_value_at_all() {
    let mut w = VolumeMixerMode::default();
    for size in SIZES {
        assert!(has(&w, size, "更新中…"), "{size:?}");
        assert!(!has(&w, size, "--") && !has(&w, size, "0%"), "{size:?}");
    }
    // 沒有狀態時調整音量不需重繪
    assert!(!w.on_action("vol_up"));
    assert!(!w.on_action("vol_down"));
    assert!(w.on_telemetry(&audio(50, false)));
    assert!(!w.on_telemetry(&audio(50, false)));
    assert!(w.on_action("vol_up"));
    assert_eq!(w.volume_pct, Some(55));
    assert!(has(&w, WidgetSize::Small2x2, "主輸出"));
}

#[test]
fn device_pushes_follow_the_windows_default() {
    let mut w = mixer(TWO);
    let small = WidgetSize::Small2x2;
    // 格式錯誤：保留舊清單
    assert!(w.on_config_changed("audio_devices_state = broken").is_ok());
    assert!(shows_device(&w, small, "Realtek Audio"));
    // 預設裝置改變：跟著換
    let swapped = "audio_devices_state = d1|Realtek Audio|50|0|0;d2|AirPods Pro|60|0|1";
    assert!(w.on_config_changed(swapped).is_ok());
    assert!(shows_device(&w, small, "AirPods Pro"));
    assert!(!shows_device(&w, small, "Realtek Audio"));
    // 空推送：全部拔除
    assert!(w.on_config_changed("audio_devices_state = ").is_ok());
    // 沒有東西可調：只有說明，不留下不能用的滑桿與按鍵
    for size in SIZES {
        let shown = texts(&w, size).concat();
        assert!(shown.starts_with("沒有輸出裝置"), "{size:?} {shown}");
        assert!(buttons(&w, size).is_empty() && sliders(&w, size).is_empty());
    }
}

/// 2×4：每台都有自己的音量，使用中的也一樣；放不下時最後一列打開完整清單。
#[test]
fn the_tall_card_lists_each_device_with_its_volume() {
    let size = WidgetSize::Tall2x4;
    let w = mixer(&format!("{TWO};d3|DELL U2723QE|40|1|0|display"));
    let list = |w: &VolumeMixerMode| -> Vec<(String, String)> {
        let rows = buttons(w, size).into_iter().skip(3);
        rows.map(|b| (b.1, b.2)).collect()
    };
    assert_eq!(
        list(&w),
        [
            ("Realtek Audio".into(), "check:plain".into()),
            ("AirPods Pro".into(), "headset:plain".into()),
            ("DELL U2723QE".into(), "speaker_mute:plain".into()),
        ]
    );
    assert!(has(&w, size, "55%") && has(&w, size, "40%"));
    let four = mixer(&format!("{TWO};d3|C|40|0|0;d4|D|30|0|0"));
    assert_eq!(list(&four).len(), 3);
    assert_eq!(list(&four)[2], ("其他 2 台".into(), "more:plain".into()));
}

#[test]
fn dragging_sets_the_default_device_once_and_unmutes() {
    let mut w = mixer(TWO);
    assert!(w.on_action_with_payload("volume_set", Some("pos:0.5:0.5")));
    assert_eq!((w.devices[0].volume_pct, w.devices[1].volume_pct), (50, 55));
    assert!(!w.on_action_with_payload("volume_set", Some("pos:0.5:0.5")));
    w.devices[0].muted = true;
    assert!(w.on_action_with_payload("volume_set", Some("pos:0.5:0.5")));
    assert!(!w.devices[0].muted);
    // 沒有清單時回落系統主輸出
    let mut bare = VolumeMixerMode::default();
    assert!(bare.on_action_with_payload("volume_set", Some("pos:0.25:0.5")));
    assert_eq!(bare.volume_pct, Some(25));
    assert!(!bare.on_action_with_payload("volume_set", Some("pos:0.25:0.5")));
}

#[test]
fn volume_step_is_respected_and_bounded() {
    let mut w = mixer(&format!("volume_step = 10\n{TWO}"));
    assert!(w.on_action("vol_down"));
    assert_eq!(w.devices[0].volume_pct, 72);
    assert!(w.on_action("vol_up:1"));
    assert_eq!(w.devices[1].volume_pct, 65);
    assert!(w.on_config_changed("volume_step = 90").is_ok());
    assert_eq!(w.volume_step, 20);
    assert!(w.on_action("vol_up"));
    assert!(w.on_action("vol_up"));
    assert_eq!(w.devices[0].volume_pct, 100);
}

/// 宿主重推設定時附帶的舊清單，不會蓋掉即時音量或剛拖曳的值。
#[test]
fn a_stale_device_push_keeps_the_live_volume() {
    let mut w = mixer(TWO);
    assert!(w.on_telemetry(&audio(40, false)));
    assert!(w.on_config_changed(TWO).is_ok());
    assert!(has(&w, WidgetSize::Small2x2, "40%"));
    assert!(w.on_action_with_payload("volume_set", Some("pos:0.3:0.5")));
    assert!(w.on_config_changed(TWO).is_ok());
    assert!(has(&w, WidgetSize::Small2x2, "30%"));
}

/// 名稱再長，每台的音量與鍵也都在。
#[test]
fn long_device_names_leave_the_volume_alone() {
    let name = "Meeting Room Wireless Conference Speakerphone Extended Edition Number Two";
    let w = mixer(&format!(
        "audio_devices_state = d1|{name}|82|0|1;d2|{name} B|100|0|0"
    ));
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        assert!(has(&w, size, "82%") && has(&w, size, "100%"), "{size:?}");
        let shown = ids(&w, size);
        assert!(shown.iter().any(|id| id == "toggle_mute:1"), "{size:?}");
    }
}
