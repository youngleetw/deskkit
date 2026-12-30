use deskkit_sdk::{MaskedTelemetryBatch, MediaSnapshot, ThemeMode, Widget};

use super::*;
use crate::modes::{now_playing::NowPlayingMode, volume_mixer::VolumeMixerMode};

const A: &str = "{0.0.0.00000000}.{11111111-2222-3333-4444-555555555555}";
const B: &str = "{0.0.0.00000000}.{66666666-7777-8888-9999-000000000000}";
const SIZES: [WidgetSize; 5] = [
    WidgetSize::Small2x2,
    WidgetSize::Medium4x2,
    WidgetSize::Tall2x4,
    WidgetSize::Large4x4,
    WidgetSize::XLarge6x4,
];

fn two(default_b: bool) -> String {
    let (a, b) = (u8::from(!default_b), u8::from(default_b));
    format!("audio_devices_state = {A}|Realtek Audio|82|0|{a};{B}|AirPods Pro|55|0|{b}")
}

fn many(count: usize) -> String {
    let list: Vec<String> = (1..=count)
        .map(|i| format!("d{i}|裝置 {i}|{i}|0|{}", u8::from(i == count)))
        .collect();
    format!("audio_devices_state = {}", list.join(";"))
}

fn modes(config: &str) -> Vec<Box<dyn Widget>> {
    let mut out: Vec<Box<dyn Widget>> = vec![
        Box::new(VolumeMixerMode::default()),
        Box::new(NowPlayingMode::default()),
    ];
    for w in &mut out {
        assert!(w.on_init(config).is_ok());
    }
    out
}

fn flat(w: &dyn Widget, size: WidgetSize) -> Vec<FlatUiNode> {
    w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
}

/// (`action_id`, 文字, 圖示, 朗讀名稱)
fn buttons(w: &dyn Widget, size: WidgetSize) -> Vec<(String, String, String, String)> {
    flat(w, size)
        .into_iter()
        .filter_map(|n| match n.kind {
            FlatNodeKind::Button {
                action_id,
                label,
                icon,
                ..
            } => Some((
                action_id,
                label,
                icon.unwrap_or_default(),
                n.accessible_label.unwrap_or_default(),
            )),
            _ => None,
        })
        .collect()
}

fn choices(w: &dyn Widget, size: WidgetSize) -> Vec<String> {
    let ids = buttons(w, size).into_iter().map(|b| b.0);
    ids.filter(|id| id.starts_with(SET_DEVICE)).collect()
}

fn checked(w: &dyn Widget, size: WidgetSize) -> Vec<String> {
    let all = buttons(w, size).into_iter();
    all.filter(|b| b.2 == "check:plain").map(|b| b.0).collect()
}

fn says(w: &dyn Widget, size: WidgetSize, wanted: &str) -> bool {
    flat(w, size)
        .iter()
        .any(|n| matches!(&n.kind, FlatNodeKind::Text { content, .. } if content == wanted))
}

fn at(ms: u64) -> MaskedTelemetryBatch {
    MaskedTelemetryBatch {
        timestamp_ms: ms,
        ..MaskedTelemetryBatch::default()
    }
}

/// 每個尺寸：打開清單、返回、選擇後勾號立刻移動並回到原來的畫面。
#[test]
fn the_list_opens_inside_the_card_and_choosing_moves_the_check() {
    for mut w in modes(&two(false)) {
        for size in SIZES {
            assert!(w.on_action(OPEN));
            assert_eq!(
                choices(&*w, size),
                [format!("{SET_DEVICE}{A}"), format!("{SET_DEVICE}{B}")]
            );
            assert_eq!(checked(&*w, size), [format!("{SET_DEVICE}{A}")]);
            // 寬的清單每台另有靜音與加減鍵
            let names: Vec<String> = buttons(&*w, size)
                .into_iter()
                .filter(|b| b.0 == CLOSE || b.0.starts_with(SET_DEVICE))
                .map(|b| b.3)
                .collect();
            assert_eq!(
                names,
                [
                    "關閉裝置清單",
                    "Realtek Audio，使用中，82%",
                    "改用 AirPods Pro"
                ]
            );
            // 不選擇就返回
            assert!(w.on_action(CLOSE));
            assert!(!says(&*w, size, "輸出裝置") || size != WidgetSize::Small2x2);
        }
        assert!(w.on_action(OPEN));
        assert!(w.on_action(&format!("{SET_DEVICE}{B}")));
        assert!(
            !buttons(&*w, WidgetSize::Small2x2)
                .iter()
                .any(|b| b.0 == CLOSE)
        );
        assert!(w.on_action(OPEN));
        assert_eq!(
            checked(&*w, WidgetSize::Small2x2),
            [format!("{SET_DEVICE}{B}")]
        );
        // 選擇使用中的裝置只是關閉清單
        assert!(w.on_action(&format!("{SET_DEVICE}{B}")));
        assert!(!w.on_action(&format!("{SET_DEVICE}{B}")));
        // 不在清單裡的代碼不處理
        for bad in ["", "0", "1", "{0.0.0.00000000}", "d9"] {
            assert!(!w.on_action(&format!("{SET_DEVICE}{bad}")), "{bad}");
        }
    }
}

/// 展開後不比收合時少：除了 2×2，每台都有音量條與百分比。
#[test]
fn the_open_list_still_shows_every_volume() {
    for mut w in modes(&two(false)) {
        assert!(w.on_action(OPEN));
        for size in SIZES.into_iter().skip(1) {
            let bars = flat(&*w, size)
                .iter()
                .filter(|n| matches!(n.kind, FlatNodeKind::ProgressBar { .. }))
                .count();
            assert_eq!(bars, 2, "{size:?}");
            assert!(says(&*w, size, "82%") && says(&*w, size, "55%"), "{size:?}");
        }
    }
}

/// 4×4 與 6×4 打開清單後仍有底部的控制鍵：正在播放是播放鍵，音量是快速設定；
/// 快速設定會害清單多翻一頁時不留。
#[test]
fn the_open_list_keeps_the_bottom_keys() {
    let sizes = [WidgetSize::Large4x4, WidgetSize::XLarge6x4];
    for (count, expected) in [(2, [true, true]), (9, [false, false])] {
        let mut both = modes(&many(count));
        assert!(both.iter_mut().all(|w| w.on_action(OPEN)));
        let (volume, playing) = (&both[0], &both[1]);
        for (size, expected) in sizes.into_iter().zip(expected) {
            let presets = buttons(&**volume, size)
                .iter()
                .any(|b| b.0.starts_with("volume_preset:"));
            assert_eq!(presets, expected, "{count} {size:?}");
            assert!(
                buttons(&**playing, size)
                    .iter()
                    .any(|b| b.0 == "play_pause")
            );
        }
    }
}

/// 切換失敗：勾號回到原來的裝置，「無法切換」約四秒後消失。
#[test]
fn a_failed_switch_goes_back_and_says_so_briefly() {
    for from_list in [true, false] {
        for mut w in modes(&two(false)) {
            let size = WidgetSize::Large4x4;
            if from_list {
                assert!(w.on_action(OPEN));
            }
            assert!(w.on_action(&format!("{SET_DEVICE}{B}")));
            assert_eq!(checked(&*w, size), [format!("{SET_DEVICE}{B}")]);
            let failed = format!("{};{FAILED_MARK}", two(false));
            assert!(w.on_config_changed(&failed).is_ok());
            assert_eq!(checked(&*w, size), [format!("{SET_DEVICE}{A}")]);
            assert!(says(&*w, size, "無法切換"));
            if from_list {
                assert!(says(&*w, WidgetSize::Small2x2, "無法切換"));
            }
            // 之後的清單推送不會提早收掉說明
            assert!(w.on_config_changed(&two(false)).is_ok());
            let _ = w.on_telemetry(&at(10_000));
            let _ = w.on_telemetry(&at(13_999));
            assert!(says(&*w, size, "無法切換"));
            assert!(w.on_telemetry(&at(14_000)));
            assert!(!says(&*w, size, "無法切換"));
            assert_eq!(checked(&*w, size), [format!("{SET_DEVICE}{A}")]);
        }
    }
}

/// 選擇標示為使用中的裝置也會請宿主確認（Windows 可能只換了一半）；失敗時同樣說明。
#[test]
fn choosing_the_active_device_still_asks_the_host() {
    let device = |id: &str, is_default| MixerDevice {
        id: id.to_string(),
        name: id.to_string(),
        kind: crate::shared::DeviceKind::Speaker,
        volume_pct: 50,
        muted: false,
        is_default,
    };
    let mut devices = [device(A, true), device(B, false)];
    let mut picker = OutputPicker::default();
    let choose = format!("{SET_DEVICE}{A}");
    assert_eq!(picker.on_action(&choose, &mut devices), Some(false));
    assert_eq!(picker.requested, Some(false));
    picker.on_devices(&devices, false);
    assert!(!picker.failed() && picker.requested.is_none());
    assert_eq!(picker.on_action(&choose, &mut devices), Some(false));
    picker.on_devices(&devices, true);
    assert!(picker.failed());
}

/// 沒有要求過切換時，失敗標記不顯示任何說明（例如另一種顯示內容送出的切換）。
#[test]
fn a_failure_mark_without_a_request_is_ignored() {
    assert_eq!(split_failed("a|b;!switch-failed"), ("a|b", true));
    assert_eq!(split_failed(";!switch-failed"), ("", true));
    assert_eq!(split_failed("a|b"), ("a|b", false));
    for mut w in modes(&two(false)) {
        let failed = format!("{};{FAILED_MARK}", two(false));
        assert!(w.on_config_changed(&failed).is_ok());
        for size in SIZES {
            assert!(!says(&*w, size, "無法切換"));
        }
    }
}

/// 清單改變：在別處切換時勾號跟著走；只剩一個裝置時關閉清單，也不再有按鈕。
#[test]
fn the_list_follows_windows() {
    for mut w in modes(&two(false)) {
        assert!(w.on_action(OPEN));
        assert!(w.on_config_changed(&two(true)).is_ok());
        for size in SIZES {
            assert_eq!(checked(&*w, size), [format!("{SET_DEVICE}{B}")]);
        }
        let one = format!("audio_devices_state = {A}|Realtek Audio|82|0|1");
        assert!(w.on_config_changed(&one).is_ok());
        for size in SIZES {
            for button in buttons(&*w, size) {
                assert!(
                    !button.0.starts_with(OPEN) && button.0 != CLOSE,
                    "{size:?} {button:?}"
                );
            }
        }
        assert!(!w.on_action(OPEN));
    }
}

/// 裝置很多：每一頁都到得了，每個裝置剛好出現一次；卡片上列不完時使用中的一定看得到。
#[test]
fn every_device_is_reachable() {
    for count in 2..=20 {
        for mut w in modes(&many(count)) {
            for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
                let active = [format!("{SET_DEVICE}d{count}")];
                assert_eq!(checked(&*w, size), active, "{count} {size:?}");
                let opens = buttons(&*w, size).iter().any(|b| b.0 == OPEN);
                assert_eq!(opens, choices(&*w, size).len() < count, "{count} {size:?}");
            }
            for size in SIZES {
                assert!(w.on_action(OPEN));
                // 打開時就在使用中的裝置那一頁
                assert_eq!(checked(&*w, size), [format!("{SET_DEVICE}d{count}")]);
                let mut seen = choices(&*w, size);
                while seen.len() < count {
                    assert!(buttons(&*w, size).iter().any(|b| b.0 == NEXT_PAGE));
                    assert!(w.on_action(NEXT_PAGE));
                    seen.extend(choices(&*w, size));
                }
                // 往回翻到得了前一頁，頁數寫在兩鍵之間
                let last = choices(&*w, size);
                if seen.len() > last.len() {
                    let paged = |w: &dyn Widget| {
                        flat(w, size).iter().any(|n| {
                            matches!(&n.kind, FlatNodeKind::Text { content, .. } if content.contains('/'))
                        })
                    };
                    assert!(paged(&*w));
                    assert!(w.on_action(PREV_PAGE));
                    assert_ne!(choices(&*w, size), last);
                    assert!(w.on_action(NEXT_PAGE));
                    assert_eq!(choices(&*w, size), last);
                }
                let mut unique = seen.clone();
                unique.sort();
                unique.dedup();
                assert_eq!((seen.len(), unique.len()), (count, count), "{size:?}");
                assert!(w.on_action(CLOSE));
            }
        }
    }
}

/// 正在播放的輸出按鈕：目前裝置的種類圖示加箭頭，靜音時也不變成靜音圖示，朗讀目前的裝置。
#[test]
fn the_output_key_shows_the_kind_of_device_in_use() {
    for (kind, icon) in [
        ("", "speaker"),
        ("|headphones", "headset"),
        ("|display", "monitor"),
    ] {
        let mut w = NowPlayingMode::default();
        let config = format!("audio_devices_state = a|LG TV|50|1|1{kind};b|B|50|0|0");
        assert!(w.on_init(&config).is_ok());
        w.on_telemetry(&MaskedTelemetryBatch {
            media: Some(MediaSnapshot {
                title: "Midnight City".to_string(),
                ..MediaSnapshot::default()
            }),
            ..MaskedTelemetryBatch::default()
        });
        for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
            let key = buttons(&w, size).into_iter().find(|b| b.0 == OPEN);
            assert_eq!(
                key,
                Some((
                    OPEN.to_string(),
                    CHEVRON.to_string(),
                    icon.to_string(),
                    "選擇輸出裝置，目前是 LG TV".to_string()
                ))
            );
        }
    }
}

/// 2×2 與 4×2：有得選才是按鈕；名稱過長時只縮短尾端，箭頭仍在，朗讀完整名稱。
#[test]
fn the_device_name_is_a_button_only_when_there_is_a_choice() {
    let long = "會議室專用藍牙喇叭 Jabra Speak2 75 UC Wireless Edition";
    let mut w = VolumeMixerMode::default();
    let config = format!("audio_devices_state = {A}|{long}|82|0|1;{B}|AirPods Pro|55|0|0");
    assert!(w.on_init(&config).is_ok());
    for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
        let name = buttons(&w, size)
            .into_iter()
            .find(|b| b.0 == OPEN)
            .unwrap_or_default();
        assert!(name.1.starts_with("會議室"), "{size:?} {name:?}");
        assert!(name.1.ends_with("\u{25be}"), "{size:?} {name:?}");
        assert_eq!(name.3, format!("選擇輸出裝置，目前是 {long}"));
    }
    let one = format!("audio_devices_state = {A}|{long}|82|0|1");
    assert!(w.on_config_changed(&one).is_ok());
    for size in SIZES {
        assert!(says(&w, size, long), "{size:?}");
    }
}
