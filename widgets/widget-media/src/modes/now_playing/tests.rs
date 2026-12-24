use deskkit_sdk::{AudioSnapshot, FlatNodeKind, ThemeMode};

use super::*;

const SIZES: [WidgetSize; 4] = [
    WidgetSize::Small2x2,
    WidgetSize::Medium4x2,
    WidgetSize::Large4x4,
    WidgetSize::XLarge6x4,
];

fn flat(w: &NowPlayingMode, size: WidgetSize) -> Vec<FlatUiNode> {
    w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
}

fn texts(w: &NowPlayingMode, size: WidgetSize) -> Vec<String> {
    flat(w, size)
        .into_iter()
        .filter_map(|n| match n.kind {
            // 「[center]」是宿主的置中標記，不是文字內容
            FlatNodeKind::Text { content, .. } => Some(content.replace("[center]", "")),
            _ => None,
        })
        .collect()
}

fn has(w: &NowPlayingMode, size: WidgetSize, wanted: &str) -> bool {
    texts(w, size).iter().any(|t| t == wanted)
}

/// (`action_id`, 標籤, 圖示)
fn buttons(w: &NowPlayingMode, size: WidgetSize) -> Vec<(String, String, String)> {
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

fn sliders(w: &NowPlayingMode, size: WidgetSize) -> Vec<(String, f32, SemanticColor)> {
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
fn assert_readable(w: &NowPlayingMode) {
    for size in SIZES {
        assert!(flat(w, size).iter().all(|n| match &n.kind {
            FlatNodeKind::Text { size, content, .. } => *size >= 11.5 && !content.ends_with('…'),
            _ => true,
        }));
    }
}

fn track(title: &str, artist: &str, album: &str) -> MaskedTelemetryBatch {
    MaskedTelemetryBatch {
        media: Some(MediaSnapshot {
            title: title.to_string(),
            artist: artist.to_string(),
            album: album.to_string(),
            source_app: "Spotify".to_string(),
            is_playing: true,
            position_secs: 98,
            duration_secs: 243,
        }),
        ..audio(72, false)
    }
}

fn player(config: &str) -> NowPlayingMode {
    let mut w = NowPlayingMode::default();
    assert!(w.on_init(config).is_ok());
    w
}

const DEVICES: &str = "audio_devices_state = spk1|喇叭 (R)|80|0|1;bt2|Headphones|55|1|0";

#[test]
fn every_size_has_the_track_and_three_keys() {
    for style in ["classic", "minimal", "studio"] {
        let mut w = player(&format!("display_style = {style}"));
        let batch = track("Midnight City", "M83", "Hurry Up, We're Dreaming");
        assert!(w.on_telemetry(&batch));
        assert!(!w.on_telemetry(&batch));
        assert_readable(&w);
        for size in SIZES {
            assert!(has(&w, size, "Midnight City"), "{style} {size:?}");
            let keys: Vec<_> = buttons(&w, size)
                .into_iter()
                .map(|(id, _, icon)| (id, icon))
                .collect();
            assert_eq!(
                keys,
                [
                    ("prev".into(), "prev:plain".into()),
                    ("play_pause".into(), "pause:primary".into()),
                    ("next".into(), "next:plain".into())
                ],
                "{style} {size:?}"
            );
            // 進度與時間：2×2 與極簡曲目不顯示
            let timeline = size != WidgetSize::Small2x2 && style != "minimal";
            assert_eq!(has(&w, size, "01:38"), timeline, "{style} {size:?}");
            assert_eq!(has(&w, size, "04:03"), timeline, "{style} {size:?}");
        }
        assert!(w.on_action("play_pause"));
        assert!(
            buttons(&w, WidgetSize::Medium4x2)
                .iter()
                .any(|b| b.2 == "play:primary")
        );
    }
}

/// 沒有播放會話：只說明狀態，不顯示空的進度條或「--:--」。
#[test]
fn idle_state_has_no_fake_progress() {
    let mut w = player("display_style = classic");
    assert!(!w.on_action("play_pause"));
    for size in SIZES {
        assert!(has(&w, size, "未在播放"), "{size:?}");
        assert!(!has(&w, size, "--:--"), "{size:?}");
        assert!(
            !flat(&w, size)
                .iter()
                .any(|n| matches!(n.kind, FlatNodeKind::ProgressBar { .. }))
        );
    }
}

/// 長度未知（直播、瀏覽器分頁）：不顯示進度與時間，也不自行標成直播。
#[test]
fn unknown_length_shows_no_timeline() {
    for style in ["classic", "minimal", "studio"] {
        let mut w = player(&format!("display_style = {style}"));
        let mut batch = track("Lo-fi Radio", "", "");
        if let Some(media) = &mut batch.media {
            media.position_secs = 0;
            media.duration_secs = 0;
        }
        assert!(w.on_telemetry(&batch));
        for size in SIZES {
            assert!(has(&w, size, "Lo-fi Radio"), "{style} {size:?}");
            let shown = texts(&w, size);
            assert!(
                !shown.iter().any(|t| t == "LIVE" || t.contains(':')),
                "{style} {size:?} {shown:?}"
            );
            assert!(
                !flat(&w, size)
                    .iter()
                    .any(|n| matches!(n.kind, FlatNodeKind::ProgressBar { .. }))
            );
        }
    }
}

/// 沒有播放中的項目：播放鍵是中性色，不以強調色提示可以播放。
#[test]
fn the_play_key_is_neutral_when_nothing_is_playing() {
    let w = player("display_style = classic");
    for size in SIZES {
        let keys = buttons(&w, size);
        assert!(keys.iter().any(|(id, ..)| id == "play_pause"), "{size:?}");
        assert!(
            !keys.iter().any(|(_, _, icon)| icon.ends_with(":primary")),
            "{size:?} {keys:?}"
        );
    }
}

/// 工作室風格在 4×2 以上提供音量滑桿；其他風格為純顯示。
#[test]
fn studio_style_has_a_real_volume_slider() {
    let mut studio = player("display_style = studio");
    assert!(studio.on_telemetry(&audio(72, false)));
    for size in &SIZES[1..] {
        let s = sliders(&studio, *size);
        assert_eq!(s.len(), 1, "{size:?}");
        assert_eq!(s[0].0, "volume_set");
        assert!((s[0].1 - 0.72).abs() < 0.001);
        assert_eq!(s[0].2, SemanticColor::Accent);
        assert!(has(&studio, *size, "72%"), "{size:?}");
    }
    assert!(studio.on_telemetry(&audio(72, true)));
    assert!(sliders(&studio, WidgetSize::Large4x4)[0].1.abs() < f32::EPSILON);
    assert!(has(&studio, WidgetSize::Large4x4, "靜音"));
    for style in ["classic", "minimal"] {
        let w = player(&format!("display_style = {style}"));
        assert!(SIZES.iter().all(|size| sliders(&w, *size).is_empty()));
    }
}

#[test]
fn dragging_sets_volume_once_and_unmutes() {
    let mut w = player("display_style = studio");
    assert!(w.on_action_with_payload("volume_set", Some("pos:0.5:0.5")));
    assert_eq!(w.volume_pct, Some(50));
    assert!(!w.on_action_with_payload("volume_set", Some("pos:0.5:0.5")));
    assert!(!w.on_action_with_payload("volume_set", None));
    w.muted = true;
    assert!(w.on_action_with_payload("volume_set", Some("pos:0.5:0.5")));
    assert!(!w.muted);
}

#[test]
fn device_rows_mark_the_default_and_switch_output() {
    for style in ["classic", "minimal", "studio"] {
        let mut w = player(&format!("display_style = {style}\n{DEVICES}"));
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let rows: Vec<_> = buttons(&w, size)
                .into_iter()
                .filter(|b| b.0.starts_with("set_device:"))
                .collect();
            assert_eq!(
                rows,
                [
                    ("set_device:spk1".into(), "喇叭 80%".into(), "check".into()),
                    (
                        "set_device:bt2".into(),
                        "Headphones 靜音".into(),
                        "speaker_mute".into()
                    ),
                ],
                "{style} {size:?}"
            );
        }
        assert!(w.on_action("set_device:bt2"));
        for bad in ["set_device:1", "set_device:x", "set_device:"] {
            assert!(!w.on_action(bad));
        }
    }
}

/// 名稱再長，按鈕上也看得到音量；螢幕閱讀器唸完整名稱。
#[test]
fn long_device_names_never_hide_their_volume() {
    let name = "會議室專用藍牙喇叭 Jabra Speak2 75 UC Wireless Edition";
    let w = player(&format!(
        "audio_devices_state = a|{name}|100|0|1;b|{name} 2|7|1|0"
    ));
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        let labels: Vec<_> = flat(&w, size)
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Button { label, .. } if !label.is_empty() => {
                    Some((label, n.accessible_label.unwrap_or_default()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(labels.len(), 2, "{size:?}");
        assert!(labels[0].0.starts_with("會議室") && labels[0].0.ends_with("… 100%"));
        assert!(labels[1].0.ends_with("… 靜音"), "{size:?}");
        assert_eq!(labels[0].1, format!("{name}，使用中，100%"));
        assert_eq!(labels[1].1, format!("改用 {name} 2"));
    }
}

/// 頁尾與輸出裝置之間是標準間距，不貼著按鈕。
#[test]
fn the_footer_keeps_its_distance_from_the_devices() {
    for style in ["classic", "minimal"] {
        let w = player(&format!("display_style = {style}\n{DEVICES}"));
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let nodes = flat(&w, size);
            let parent = |id: Option<u32>| nodes.iter().find(|n| Some(n.id) == id);
            let gap = nodes
                .iter()
                .find(|n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id == "set_device:spk1"))
                .and_then(|button| parent(button.parent))
                .and_then(|rows| parent(rows.parent))
                .map(|block| block.style.gap);
            assert_eq!(gap, Some(CARD_GAP_DIP), "{style} {size:?}");
        }
    }
}

/// 長曲名、演出者與裝置名稱：完整交給排版引擎省略，裝置鍵寬度固定、不撐開卡片。
#[test]
fn long_names_never_push_the_layout() {
    let long = "如果可以（電影《月老》主題曲）Extended Version feat. Somebody";
    let config = "display_style = classic\naudio_devices_state = a|會議室專用藍牙喇叭 Jabra Speak2 75 UC Wireless Edition|100|0|1";
    let mut w = player(config);
    assert!(w.on_telemetry(&track(long, "韋禮安 WeiBird & Friends Orchestra", long)));
    assert_readable(&w);
    for size in SIZES {
        assert!(flat(&w, size).iter().any(|n| matches!(
            &n.kind,
            FlatNodeKind::Text { content, ellipsis: true, .. } if content == long
        )));
        assert!(
            flat(&w, size)
                .iter()
                .filter(|n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id.starts_with("set_device:")))
                .all(|n| n.style.width_dip.is_some())
        );
    }
}

#[test]
fn hidden_actions_and_options_still_work() {
    let mut w = player("show_source_app = false\nshow_timeline = false");
    assert!(w.on_telemetry(&track("Midnight City", "M83", "")));
    for size in SIZES {
        assert!(!texts(&w, size).iter().any(|t| t.contains("Spotify")));
        assert!(!has(&w, size, "01:38"));
    }
    for action in ["cycle_style", "toggle_mute", "vol_down", "vol_up"] {
        assert!(w.on_action(action));
    }
    assert_eq!(NowPlayingMode::format_mm_ss(243), "04:03");
}

/// 有輸出裝置時，4×4 與 6×4 仍顯示來源、播放狀態與主音量。
#[test]
fn source_state_and_volume_stay_visible_with_devices() {
    for style in ["classic", "minimal", "studio"] {
        let mut w = player(&format!("display_style = {style}\n{DEVICES}"));
        assert!(w.on_telemetry(&track("Midnight City", "M83", "")));
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let all = texts(&w, size);
            assert!(
                all.iter().any(|t| t == "Spotify · 正在播放"),
                "{style} {size:?}"
            );
            assert_eq!(
                all.iter().filter(|t| t.ends_with("72%")).count(),
                1,
                "{style} {size:?}"
            );
        }
        assert!(w.on_action("play_pause"));
        assert!(has(&w, WidgetSize::Large4x4, "Spotify · 已暫停"), "{style}");
    }
}

/// 使用中的裝置列跟著即時主音量；重推的舊清單不會把它改回去，換了預設裝置才以清單為準。
#[test]
fn the_active_device_row_follows_the_live_volume() {
    let label = |w: &NowPlayingMode, idx: usize| {
        let id = ["spk1", "bt2"][idx];
        buttons(w, WidgetSize::Large4x4)
            .into_iter()
            .find(|b| b.0 == format!("set_device:{id}"))
            .map(|b| b.1)
    };
    let mut w = player(DEVICES);
    // 尚無遙測：主音量取自清單，不用假的預設值
    assert!(has(&w, WidgetSize::Large4x4, "[speaker] 80%"));
    assert!(w.on_telemetry(&audio(40, false)));
    assert_eq!(label(&w, 0).as_deref(), Some("喇叭 40%"));
    assert_eq!(label(&w, 1).as_deref(), Some("Headphones 靜音"));
    assert!(w.on_config_changed(DEVICES).is_ok());
    assert_eq!(label(&w, 0).as_deref(), Some("喇叭 40%"));
    assert!(w.on_action_with_payload("volume_set", Some("pos:0.3:0.5")));
    assert_eq!(label(&w, 0).as_deref(), Some("喇叭 30%"));
    let switched = "audio_devices_state = spk1|喇叭|30|0|0;bt2|Headphones|55|0|1";
    assert!(w.on_config_changed(switched).is_ok());
    assert_eq!(label(&w, 1).as_deref(), Some("Headphones 55%"));
    assert!(has(&w, WidgetSize::Large4x4, "[speaker] 55%"));
    assert!(has(&player(""), WidgetSize::Large4x4, "[speaker]"));
}
