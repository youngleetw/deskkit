use deskkit_sdk::{AudioSnapshot, FlatNodeKind, MediaSnapshot, ThemeMode, WidgetSize};

use super::*;

const DEVICES: &str = "audio_devices_state = d1|Realtek Audio|82|0|1;d2|AirPods Pro|55|0|0";

fn shows(w: &MediaWidget, wanted: &str) -> bool {
    w.on_render_flat(&FrameContext::for_size(
        WidgetSize::Large4x4,
        ThemeMode::Dark,
        1.0,
    ))
    .iter()
    .any(|n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == wanted))
}

fn playing(volume_pct: u8) -> MaskedTelemetryBatch {
    MaskedTelemetryBatch {
        media: Some(MediaSnapshot {
            title: "Midnight City".to_string(),
            is_playing: true,
            ..MediaSnapshot::default()
        }),
        audio: Some(AudioSnapshot {
            volume_pct,
            muted: false,
        }),
        ..MaskedTelemetryBatch::default()
    }
}

#[test]
fn unknown_or_missing_mode_falls_back_to_now_playing() {
    for config in ["", DEVICES, "mode=", "mode=equalizer"] {
        let mut w = MediaWidget::default();
        assert!(w.on_init(config).is_ok());
        assert_eq!(w.mode(), MediaMode::NowPlaying, "{config:?}");
    }
    let mut w = MediaWidget::default();
    assert!(w.on_init("mode = volume-mixer").is_ok());
    // 宿主只推送裝置清單時維持原模式
    assert!(w.on_config_changed(DEVICES).is_ok());
    assert_eq!(w.mode(), MediaMode::VolumeMixer);
    assert!(w.on_config_changed("mode=unknown").is_ok());
    assert_eq!(w.mode(), MediaMode::NowPlaying);
}

/// 兩種模式都接收宿主送來的資料；隱藏內容的變化不觸發重繪。
#[test]
fn both_modes_stay_current_but_only_the_visible_one_redraws() {
    let mut w = MediaWidget::default();
    assert!(w.on_init(&format!("mode=volume-mixer\n{DEVICES}")).is_ok());
    assert!(w.on_telemetry(&playing(40)));
    assert!(shows(&w, "40%"));
    assert!(!shows(&w, "Midnight City"));
    // 只有曲目變化：混音器不重繪
    let mut next = playing(40);
    if let Some(media) = next.media.as_mut() {
        media.title = "Wait".to_string();
    }
    assert!(!w.on_telemetry(&next));
    assert!(w.on_config_changed("mode=now-playing").is_ok());
    assert!(shows(&w, "Wait"));
}

#[test]
fn actions_go_to_the_mode_that_owns_them() {
    let mut w = MediaWidget::default();
    assert!(w.on_init(&format!("mode=volume-mixer\n{DEVICES}")).is_ok());
    assert!(w.on_telemetry(&playing(40)));
    // 播放控制在混音器畫面仍有效，但不需重繪
    assert!(!w.on_action("play_pause"));
    // 音量屬於目前模式
    assert!(w.on_action("vol_up"));
    assert!(shows(&w, "45%"));
    // 舊快速操作的系統捷徑兩種模式都可用
    for mode in ["volume-mixer", "now-playing"] {
        assert!(w.on_config_changed(&format!("mode={mode}")).is_ok());
        for action in ["lock_pc", "open_taskmgr", "refresh_devices"] {
            assert_eq!(w.owner_of(action), MediaMode::VolumeMixer);
            assert!(!w.on_action(action));
        }
    }
}

#[path = "../../shown_telemetry.rs"]
mod shown_telemetry;

/// 看不到的頻道不該採集：Manifest 列出的尺寸與每一種外觀實際畫出來的一致。
#[test]
fn the_manifest_knows_which_sizes_show_each_channel() {
    let mut looks = vec![format!("mode = volume-mixer\n{DEVICES}")];
    for style in [
        "classic", "minimal", "studio", "vinyl", "lyrics", "spectrum",
    ] {
        for devices in ["", DEVICES] {
            looks.push(format!(
                "mode = now-playing\ndisplay_style = {style}\n{devices}"
            ));
        }
    }
    looks.push("mode = volume-mixer".to_string());
    let loads = [5, 80].map(|pct| vec![(playing(pct), deskkit_sdk::PerformanceBatch::default())]);
    shown_telemetry::assert_manifest_matches_the_cards::<MediaWidget>(
        include_str!("../manifest.toml"),
        &looks,
        &loads,
    );
}
