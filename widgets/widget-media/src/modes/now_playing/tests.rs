use deskkit_sdk::{AudioSnapshot, FlatNodeKind, ThemeMode};

use super::*;

const SIZES: [WidgetSize; 7] = WidgetSize::ALL;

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

/// 內容可能分成兩行：接起來、忽略空白後比對。
fn says(w: &NowPlayingMode, size: WidgetSize, wanted: &str) -> bool {
    texts(w, size)
        .concat()
        .replace(' ', "")
        .contains(&wanted.replace(' ', ""))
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
            assert!(says(&w, size, "Midnight City"), "{style} {size:?}");
            let keys: Vec<_> = buttons(&w, size)
                .into_iter()
                .filter(|(id, ..)| ["prev", "play_pause", "next"].contains(&id.as_str()))
                .map(|(id, _, icon)| (id, icon))
                .collect();
            // 1×2 只有播放鍵；2×1 只有「大封面」放得下上一首與下一首
            let mut wanted = vec![
                ("prev".to_string(), "prev:plain".to_string()),
                ("play_pause".to_string(), "pause:primary".to_string()),
                ("next".to_string(), "next:plain".to_string()),
            ];
            if size == WidgetSize::Narrow1x2 || (size.is_slim() && style != "minimal") {
                wanted.retain(|key| key.0 == "play_pause");
            }
            let sorted = |mut keys: Vec<(String, String)>| {
                keys.sort();
                keys
            };
            assert_eq!(sorted(keys), sorted(wanted), "{style} {size:?}");
            // 進度與時間：2×2 以下不顯示，大封面到 4×4 才顯示
            let timeline = !size.is_slim()
                && size != WidgetSize::Small2x2
                && (style != "minimal"
                    || matches!(size, WidgetSize::Large4x4 | WidgetSize::XLarge6x4));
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
            assert!(says(&w, size, "Lo-fi Radio"), "{style} {size:?}");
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

/// 「含音量」在每個尺寸都有音量滑桿（2×1 與 2×2 不寫百分比）；其他風格在 2×4 以下的播放畫面沒有。
#[test]
fn studio_style_has_a_real_volume_slider() {
    let mut studio = player("display_style = studio");
    let playing = track("Midnight City", "M83", "");
    assert!(studio.on_telemetry(&playing));
    for size in &SIZES {
        let s = sliders(&studio, *size);
        assert_eq!(s.len(), 1, "{size:?}");
        assert_eq!(s[0].0, "volume_set");
        assert!((s[0].1 - 0.72).abs() < 0.001);
        assert_eq!(s[0].2, SemanticColor::Accent);
        let written = !matches!(size, WidgetSize::Short2x1 | WidgetSize::Small2x2);
        assert_eq!(has(&studio, *size, "72%"), written, "{size:?}");
    }
    assert!(studio.on_telemetry(&audio(72, true)));
    // 靜音：滑桿與數字留在原本的音量、變灰，旁邊是劃線喇叭
    for size in SIZES {
        let slider = &sliders(&studio, size)[0];
        assert!((slider.1 - 0.72).abs() < 0.001, "{size:?}");
        assert_eq!(slider.2, SemanticColor::Tertiary, "{size:?}");
        assert!(
            texts(&studio, size).iter().any(|t| t == "[speaker_mute]")
                || buttons(&studio, size)
                    .iter()
                    .any(|b| b.2.starts_with("speaker_mute")),
            "{size:?}"
        );
    }
    assert!(has(&studio, WidgetSize::Large4x4, "72%"));
    for style in ["classic", "minimal"] {
        let mut w = player(&format!("display_style = {style}"));
        assert!(w.on_telemetry(&playing));
        assert!(SIZES[..5].iter().all(|size| sliders(&w, *size).is_empty()));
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

/// 4×4 與 6×4：使用中的裝置打勾，其他裝置有自己的音量與鍵，按下改用。
#[test]
fn large_cards_list_every_device_with_its_own_volume() {
    for style in ["classic", "minimal", "studio"] {
        let mut w = player(&format!("display_style = {style}\n{DEVICES}"));
        assert!(w.on_telemetry(&track("Midnight City", "M83", "Hurry Up")));
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let all = buttons(&w, size);
            // 4×4「大封面」把空間留給封面，裝置收在一顆鍵裡
            if style == "minimal" && size == WidgetSize::Large4x4 {
                assert!(all.iter().any(|b| b.0 == outputs::OPEN));
                continue;
            }
            let row = |id: &str| all.iter().find(|b| b.0 == id).map(|b| b.2.clone());
            assert_eq!(row("set_device:spk1").as_deref(), Some("check:plain"));
            assert_eq!(row("set_device:bt2").as_deref(), Some("speaker_mute:plain"));
            // 只有「含音量」調整每台裝置，其他風格的裝置列只有名稱與音量
            assert_eq!(row("toggle_mute:1").is_some(), style == "studio");
            // 每台的加減鍵要橫跨 6×4 才放得下；4×4 是音量條與靜音鍵
            let steps = style == "studio" && size == WidgetSize::XLarge6x4;
            assert_eq!(row("vol_up:1").is_some(), steps, "{style} {size:?}");
            // 快速設定只在「音量」：這裡已經有滑桿
            assert!(!all.iter().any(|b| b.0.starts_with("volume_preset")));
            // 靜音的那台仍寫原本的音量
            assert!(has(&w, size, "55%"), "{style} {size:?}");
        }
        assert!(w.on_action("vol_up:1"));
        assert_eq!((w.devices[1].volume_pct, w.devices[1].muted), (60, false));
        assert!(w.on_action("toggle_mute:1") && w.devices[1].muted);
        assert!(w.on_action("vol_down:0"));
        // 使用中的裝置就是主音量
        assert_eq!(w.volume_pct, Some(w.devices[0].volume_pct));
        assert!(!w.on_action("vol_up:9") && !w.on_action("vol_up:x"));
        assert!(w.on_action("set_device:bt2"));
        for bad in ["set_device:1", "set_device:x", "set_device:"] {
            assert!(!w.on_action(bad));
        }
    }
}

/// 大尺寸另外寫出來源與專輯。
#[test]
fn large_cards_say_more_than_the_small_ones() {
    for style in ["classic", "minimal", "studio"] {
        let mut w = player(&format!("display_style = {style}\n{DEVICES}"));
        assert!(w.on_telemetry(&track("Midnight City", "M83", "Hurry Up")));
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            for wanted in ["M83", "Hurry Up", "Spotify", "72%"] {
                assert!(says(&w, size, wanted), "{style} {size:?} {wanted}");
            }
            let small = texts(&w, WidgetSize::Medium4x2).len();
            assert!(texts(&w, size).len() > small, "{style} {size:?}");
        }
    }
}

/// 選輸出裝置時，四格高的卡片仍看得到正在播什麼與音量。
#[test]
fn choosing_an_output_keeps_the_song_in_sight() {
    let mut w = player(DEVICES);
    assert!(w.on_telemetry(&track("Midnight City", "M83", "")));
    assert!(w.on_action(outputs::OPEN));
    for size in [
        WidgetSize::Tall2x4,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        assert!(says(&w, size, "Midnight City"), "{size:?}");
        assert_eq!(sliders(&w, size).len(), 1, "{size:?}");
    }
}

/// 6×4 經典：換過歌之後寫最近播放，來源移到曲目下方，不重複。
#[test]
fn the_widest_card_lists_recent_songs_once_there_are_any() {
    let size = WidgetSize::XLarge6x4;
    let mut w = player(DEVICES);
    assert!(w.on_telemetry(&track("Midnight City", "M83", "")));
    assert!(has(&w, size, "來源") && !has(&w, size, "最近播放"));
    assert!(w.on_telemetry(&track("Outro", "M83", "")));
    assert!(has(&w, size, "最近播放") && has(&w, size, "Midnight City"));
    assert!(!has(&w, size, "來源") && has(&w, size, "Spotify"));
}

/// 沒有播放：曲目縮小，音量與輸出裝置用掉空間。
#[test]
fn idle_large_cards_give_the_space_to_sound() {
    let w = player(DEVICES);
    for size in [
        WidgetSize::Tall2x4,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        assert!(
            has(&w, size, "未在播放") && has(&w, size, "80%"),
            "{size:?}"
        );
        assert_eq!(sliders(&w, size).len(), 1, "{size:?}");
        assert!(buttons(&w, size).iter().any(|b| b.0 == "set_device:bt2"));
    }
}

/// 沒有播放而且讀得到音量：2×2 與 4×2 也能調音量，4×2 寫出輸出裝置。
#[test]
fn idle_small_cards_offer_the_volume() {
    for style in ["classic", "minimal", "studio"] {
        let w = player(&format!("display_style = {style}\n{DEVICES}"));
        for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
            assert_eq!(sliders(&w, size).len(), 1, "{style} {size:?}");
            let keys = buttons(&w, size);
            assert!(keys.iter().any(|b| b.0 == "play_pause"), "{style} {size:?}");
            assert!(
                keys.iter().any(|b| b.0 == outputs::OPEN),
                "{style} {size:?}"
            );
        }
        assert!(has(&w, WidgetSize::Medium4x2, "80%"), "{style}");
    }
}

/// 沒有播放：沒有上一首與下一首；剛才聽過的歌取代快速設定。讀不到音量時只有一組說明與播放鍵。
#[test]
fn an_idle_card_offers_only_what_works() {
    for style in [
        "classic", "minimal", "studio", "vinyl", "lyrics", "spectrum",
    ] {
        let w = player(&format!("display_style = {style}\n{DEVICES}"));
        for size in SIZES {
            let all = buttons(&w, size);
            assert!(
                !all.iter().any(|b| b.0 == "prev" || b.0 == "next"),
                "{style} {size:?}"
            );
        }
    }
    let mut w = player(DEVICES);
    let preset = |w: &NowPlayingMode, size| {
        buttons(w, size)
            .iter()
            .any(|b| b.0.starts_with("volume_preset"))
    };
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        assert!(preset(&w, size) && !has(&w, size, "最近播放"), "{size:?}");
    }
    assert!(w.on_telemetry(&track("Midnight City", "M83", "")));
    assert!(w.on_telemetry(&audio(72, false)));
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        assert!(
            !preset(&w, size) && has(&w, size, "Midnight City"),
            "{size:?}"
        );
    }
    let bare = player("");
    for size in [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Tall2x4,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        assert_eq!(buttons(&bare, size).len(), 1, "{size:?}");
    }
}

/// 快速設定直接設定主音量。
#[test]
fn presets_set_the_master_volume() {
    let mut w = player(DEVICES);
    assert!(w.on_action("volume_preset:40"));
    assert_eq!(w.volume_pct, Some(40));
    assert!(!w.on_action("volume_preset:40"));
    assert!(!w.on_action("volume_preset:x"));
}

/// 名稱再長也看得到每台的音量；螢幕閱讀器唸完整名稱。
#[test]
fn long_device_names_never_hide_their_volume() {
    let name = "會議室專用藍牙喇叭 Jabra Speak2 75 UC Wireless Edition";
    let mut w = player(&format!(
        "audio_devices_state = a|{name}|100|0|1;b|{name} 2|7|0|0"
    ));
    assert!(w.on_telemetry(&MaskedTelemetryBatch {
        audio: Some(AudioSnapshot {
            volume_pct: 100,
            muted: false
        }),
        ..track("A", "B", "C")
    }));
    for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
        assert!(says(&w, size, "7%") && says(&w, size, "100%"), "{size:?}");
        let names: Vec<_> = flat(&w, size)
            .into_iter()
            .filter(|n| matches!(&n.kind, FlatNodeKind::Button { action_id, .. } if action_id.starts_with("set_device:")))
            .map(|n| n.accessible_label.unwrap_or_default())
            .collect();
        assert_eq!(
            names,
            [format!("{name}，使用中，100%"), format!("改用 {name} 2")]
        );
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
        assert!(says(&w, size, long), "{size:?}");
        assert!(flat(&w, size).iter().all(|n| match &n.kind {
            FlatNodeKind::Text {
                content, ellipsis, ..
            } => *ellipsis || !long.contains(content.as_str()),
            _ => true,
        }));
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
    assert_eq!(NowPlayingMode::format_mm_ss(12_345), "3:25:45");
}

/// 有輸出裝置時，4×4 與 6×4 仍顯示來源；播放中不重複寫狀態，暫停時才寫。
#[test]
fn source_and_state_stay_visible_with_devices() {
    for style in ["classic", "minimal", "studio"] {
        let mut w = player(&format!("display_style = {style}\n{DEVICES}"));
        assert!(w.on_telemetry(&track("Midnight City", "M83", "")));
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            assert!(says(&w, size, "Spotify"), "{style} {size:?}");
        }
        assert!(!says(&w, WidgetSize::Large4x4, "正在播放"), "{style}");
        assert!(w.on_action("play_pause"));
        assert!(says(&w, WidgetSize::Large4x4, "已暫停"), "{style}");
    }
}

/// 使用中的裝置跟著即時主音量；重推的舊清單不會把它改回去，換了預設裝置才以清單為準。
#[test]
fn the_active_device_follows_the_live_volume() {
    let mut w = player(DEVICES);
    // 尚無遙測：主音量取自清單，不用假的預設值
    assert_eq!(w.volume_pct, Some(80));
    assert!(w.on_telemetry(&audio(40, false)));
    assert_eq!((w.devices[0].volume_pct, w.devices[1].volume_pct), (40, 55));
    assert!(w.on_config_changed(DEVICES).is_ok());
    assert_eq!(w.devices[0].volume_pct, 40);
    assert!(w.on_action_with_payload("volume_set", Some("pos:0.3:0.5")));
    assert_eq!(w.devices[0].volume_pct, 30);
    let switched = "audio_devices_state = spk1|喇叭|30|0|0;bt2|Headphones|55|0|1";
    assert!(w.on_config_changed(switched).is_ok());
    assert_eq!(w.volume_pct, Some(55));
    // 還不知道音量：不留下單獨的喇叭圖示
    for size in SIZES {
        let shown = texts(&player(""), size);
        assert!(!shown.iter().any(|t| t.contains("[speaker")), "{size:?}");
    }
}

/// 每個風格在每個尺寸都長得不一樣（使用者選了風格就看得到差別）。
#[test]
fn every_style_is_different_at_every_size() {
    let views: Vec<NowPlayingMode> = ["classic", "minimal", "studio"]
        .into_iter()
        .map(|style| {
            let mut w = player(&format!("display_style = {style}\n{DEVICES}"));
            assert!(w.on_telemetry(&track("Midnight City", "M83", "")));
            w
        })
        .collect();
    for size in SIZES {
        let [classic, minimal, studio] = [0, 1, 2].map(|i| flat(&views[i], size));
        assert_ne!(classic, minimal, "{size:?}");
        assert_ne!(classic, studio, "{size:?}");
        assert_ne!(minimal, studio, "{size:?}");
    }
}

/// 按得到的東西至少 24 DIP 高；1×2 與 2×1 打開清單後仍是原本的畫面。
#[test]
fn slim_cards_keep_their_controls() {
    for style in ["classic", "minimal", "studio"] {
        let mut w = player(&format!("display_style = {style}\n{DEVICES}"));
        for size in [WidgetSize::Narrow1x2, WidgetSize::Short2x1] {
            for node in flat(&w, size) {
                if let FlatNodeKind::Button { size_hint, .. } = node.kind {
                    assert!(size_hint.is_some_and(|h| h >= 24.0), "{style} {size:?}");
                    assert!(node.style.width_dip.is_some_and(|w| w >= 24.0));
                }
            }
        }
        assert!(w.on_action(outputs::OPEN));
        for size in [WidgetSize::Narrow1x2, WidgetSize::Short2x1] {
            assert!(buttons(&w, size).iter().any(|b| b.0 == "play_pause"));
        }
    }
}

#[path = "playhead_tests.rs"]
mod playhead;
