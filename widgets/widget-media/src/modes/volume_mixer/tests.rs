use deskkit_sdk::{AudioSnapshot, FlatNodeKind, ThemeMode};

use super::*;

const SIZES: [WidgetSize; 4] = [
    WidgetSize::Small2x2,
    WidgetSize::Medium4x2,
    WidgetSize::Large4x4,
    WidgetSize::XLarge6x4,
];

fn flat(w: &VolumeMixerMode, size: WidgetSize) -> Vec<FlatUiNode> {
    w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
}

fn texts(w: &VolumeMixerMode, size: WidgetSize) -> Vec<String> {
    flat(w, size)
        .into_iter()
        .filter_map(|n| match n.kind {
            FlatNodeKind::Text { content, .. } => Some(content),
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

/// 每個尺寸都只有一條可拖曳的主音量滑桿，靜音時歸零並換成警示色。
#[test]
fn the_master_volume_is_one_slider_at_every_size() {
    let mut w = mixer(TWO);
    assert_readable(&w);
    for size in SIZES {
        let s = sliders(&w, size);
        assert_eq!(s.len(), 1, "{size:?}");
        assert_eq!(s[0].0, "volume_set");
        assert!((s[0].1 - 0.82).abs() < 0.001);
        assert_eq!(s[0].2, SemanticColor::Accent);
        // 音量只以大數字出現一次
        assert_eq!(texts(&w, size).iter().filter(|t| *t == "82%").count(), 1);
    }
    assert!(w.on_action("toggle_mute"));
    for size in SIZES {
        let s = sliders(&w, size);
        assert!(s[0].1.abs() < f32::EPSILON);
        assert_eq!(s[0].2, SemanticColor::Warning);
        assert!(has(&w, size, "靜音"), "{size:?}");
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
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        assert_eq!(
            ids(&w, size),
            [
                "vol_down",
                "vol_up",
                "set_device:d1",
                "toggle_mute:0",
                "set_device:d2",
                "toggle_mute:1"
            ]
        );
        let rows: Vec<_> = buttons(&w, size)
            .into_iter()
            .skip(2)
            .map(|b| (b.1, b.2))
            .collect();
        assert_eq!(
            rows,
            [
                ("Realtek Audio · 使用中".into(), "check".into()),
                (String::new(), "speaker:plain".into()),
                ("AirPods Pro · 靜音".into(), "speaker_mute".into()),
                (String::new(), "speaker_mute:plain".into()),
            ]
        );
    }
}

/// 只有一台裝置時沒有清單：名稱在標題下，且保留靜音鍵。
#[test]
fn a_single_device_uses_the_whole_card() {
    let w = mixer("audio_devices_state = d1|Realtek Audio|82|0|1");
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        assert!(has(&w, size, "Realtek Audio"), "{size:?}");
    }
    assert_eq!(
        ids(&w, WidgetSize::Large4x4),
        ["vol_down", "toggle_mute", "vol_up"]
    );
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
    assert!(has(&w, small, "沒有輸出裝置"));
    // 沒有東西可調：按鍵都變淡、不能按
    for size in SIZES {
        let keys = buttons(&w, size);
        assert!(!keys.is_empty(), "{size:?}");
        assert!(
            keys.iter().all(|(_, _, icon)| icon.ends_with(":disabled")),
            "{size:?} {keys:?}"
        );
    }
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

/// 名稱再長，按鈕上的音量與「使用中」也看得見，靜音鍵不被擠掉。
#[test]
fn long_device_names_leave_the_volume_alone() {
    let name = "Meeting Room Wireless Conference Speakerphone Extended Edition Number Two";
    let w = mixer(&format!(
        "audio_devices_state = d1|{name}|82|0|1;d2|{name} B|100|0|0"
    ));
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        let rows = buttons(&w, size);
        let label = |id: &str| rows.iter().find(|b| b.0 == id).map(|b| b.1.clone());
        for (id, status) in [
            ("set_device:d1", "… · 使用中"),
            ("set_device:d2", "… · 100%"),
        ] {
            let label = label(id).unwrap_or_default();
            assert!(label.starts_with("Meeting Room"), "{size:?} {label}");
            assert!(label.ends_with(status), "{size:?} {label}");
        }
        assert_eq!(
            rows.iter()
                .filter(|b| b.0.starts_with("toggle_mute:"))
                .count(),
            2
        );
    }
}
