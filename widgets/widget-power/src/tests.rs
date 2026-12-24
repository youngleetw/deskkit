//! 兩種模式的資料、字詞與版面測試；實際排版由宿主的版面稽核檢查。

use deskkit_sdk::{
    BatteryPart, BatteryPartKind, BatteryPrecision, BatterySnapshot, FONT_CAPTION_MIN_DIP,
    FlatNodeKind, FlatUiNode, FrameContext, MaskedTelemetryBatch, SemanticColor, ThemeMode, Widget,
    WidgetManifest, WidgetSize, WirelessBatteryDetails, WirelessDeviceBattery, WirelessDeviceKind,
};

use super::PowerWidget;
use crate::shared::{wrap_name, wrap_name_anywhere};

const SIZES: [WidgetSize; 7] = WidgetSize::ALL;

const STYLES: [&str; 4] = [
    "mode = multi-device\nmulti_device_display_style = bars",
    "mode = multi-device\nmulti_device_display_style = rings",
    "mode = single-device\nsingle_device_display_style = ring",
    "mode = single-device\nsingle_device_display_style = horizontal_bar",
];

fn device(name: &str, percent: u8, charging: bool) -> WirelessDeviceBattery {
    WirelessDeviceBattery {
        name: name.to_string(),
        kind: WirelessDeviceKind::Mouse,
        percent,
        charging,
        protocol: "BLE".to_string(),
        details: None,
    }
}

/// `host` 為 `None` 代表沒有電池的桌機（遙測仍會到達）。
fn batch(host: Option<u8>, wireless: Vec<WirelessDeviceBattery>) -> MaskedTelemetryBatch {
    MaskedTelemetryBatch {
        battery: Some(BatterySnapshot {
            percent: host,
            ac_powered: host.is_none(),
            ..BatterySnapshot::default()
        }),
        wireless_devices: Some(wireless),
        ..MaskedTelemetryBatch::default()
    }
}

fn widget(config: &str, batch: &MaskedTelemetryBatch) -> PowerWidget {
    let mut widget = PowerWidget::default();
    widget.on_init(config).expect("init");
    widget.on_telemetry(batch);
    widget
}

fn flat(widget: &PowerWidget, size: WidgetSize) -> Vec<FlatUiNode> {
    widget.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
}

/// 所有看得到的文字（含圓環中央）。
fn texts(widget: &PowerWidget, size: WidgetSize) -> Vec<String> {
    flat(widget, size)
        .into_iter()
        .filter_map(|n| match n.kind {
            FlatNodeKind::Text { content, .. } => {
                Some(content.trim_start_matches("[center]").to_string())
            }
            FlatNodeKind::RingGauge { value_text, .. } => Some(value_text),
            _ => None,
        })
        .filter(|t| !t.is_empty())
        .collect()
}

fn has(widget: &PowerWidget, size: WidgetSize, text: &str) -> bool {
    texts(widget, size)
        .iter()
        .any(|t| t.replace('\u{a0}', " ") == text)
}

/// 一句話可能排成兩行：接起來再比對，不計空白。
fn says(widget: &PowerWidget, size: WidgetSize, text: &str) -> bool {
    texts(widget, size)
        .concat()
        .replace(' ', "")
        .contains(&text.replace(' ', ""))
}

fn rings(widget: &PowerWidget, size: WidgetSize) -> Vec<(f32, SemanticColor)> {
    flat(widget, size)
        .iter()
        .filter_map(|n| match &n.kind {
            FlatNodeKind::RingGauge { ratio, color, .. } => Some((*ratio, *color)),
            _ => None,
        })
        .collect()
}

#[test]
fn manifest_matches_the_code() {
    let manifest = WidgetManifest::from_toml_str(include_str!("../manifest.toml")).expect("toml");
    assert_eq!(manifest.widget.id, PowerWidget::default().id());
    let config: Vec<String> = manifest
        .config
        .iter()
        .map(|field| format!("{} = {}", field.key, field.default))
        .collect();
    let config = config.join("\n");
    // Manifest 預設值與程式內建預設值必須畫出相同的卡片
    let data = batch(
        Some(80),
        vec![device("A", 40, false), device("B", 60, true)],
    );
    for mode in ["multi-device", "single-device"] {
        let only_mode = widget(&format!("mode = {mode}"), &data);
        let all_defaults = widget(&format!("{config}\nmode = {mode}"), &data);
        for size in SIZES {
            assert_eq!(flat(&only_mode, size), flat(&all_defaults, size));
        }
    }
}

#[test]
fn unknown_or_missing_mode_is_the_overview() {
    let data = batch(Some(80), vec![device("A", 40, false)]);
    let expected = flat(&widget("mode = multi-device", &data), WidgetSize::Large4x4);
    for config in ["", "mode = nope"] {
        assert_eq!(flat(&widget(config, &data), WidgetSize::Large4x4), expected);
    }
}

#[test]
fn switching_modes_leaves_nothing_behind() {
    let data = batch(
        Some(80),
        vec![device("A", 40, false), device("B", 9, false)],
    );
    let mut switched = widget("mode = single-device\ndevice_keyword = A", &data);
    switched
        .on_config_changed("mode = multi-device")
        .expect("config");
    let fresh = widget("mode = multi-device", &data);
    for size in SIZES {
        assert_eq!(flat(&switched, size), flat(&fresh, size));
    }
    // 只送出其他鍵時維持目前的模式
    let mut single = widget("mode = single-device", &data);
    let before = flat(&single, WidgetSize::Small2x2);
    single
        .on_config_changed("show_wireless = true")
        .expect("ok");
    assert_eq!(flat(&single, WidgetSize::Small2x2), before);
}

#[test]
fn every_device_count_keeps_text_readable() {
    let names = [
        "羅技 MX Master 3S 無線滑鼠",
        "WH-1000XM5 無線降噪耳機",
        "Keychron K3 Pro",
    ];
    for count in 0..=10 {
        let wireless: Vec<_> = (0..count)
            .map(|i: u8| device(names[usize::from(i) % 3], i * 10, i % 4 == 1))
            .collect();
        for host in [None, Some(55)] {
            let data = batch(host, wireless.clone());
            for style in STYLES {
                let widget = widget(style, &data);
                for size in SIZES {
                    for node in flat(&widget, size) {
                        if let FlatNodeKind::Text { content, size, .. } = node.kind {
                            assert!(size >= FONT_CAPTION_MIN_DIP, "{content} {size}");
                            assert!(!content.ends_with('…'), "{content}");
                        }
                    }
                }
            }
        }
    }
}

/// 畫面上看得到幾台：每台的名稱或百分比都不同，圓環版面只有百分比。
fn visible_devices(widget: &PowerWidget, size: WidgetSize, count: u8) -> usize {
    let shown = texts(widget, size);
    (0..count)
        .filter(|i| shown.iter().any(|t| *t == format!("{}%", 20 + i)))
        .count()
}

#[test]
fn every_overview_shows_percentages_and_counts_the_rest() {
    for style in &STYLES[..2] {
        for count in 2..=12_u8 {
            let wireless = (0..count).map(|i| device(&format!("D{i}"), 20 + i, false));
            let widget = widget(style, &batch(None, wireless.collect()));
            for size in SIZES {
                let visible = visible_devices(&widget, size, count);
                assert!(visible >= 2, "{style} {size:?} {count}");
                let hidden = usize::from(count) - visible;
                let note = texts(&widget, size)
                    .into_iter()
                    .find(|t| t.starts_with("另有"));
                // 1×2 與 2×1 沒有標題列，放不下台數
                let expected = (hidden > 0 && !size.is_slim()).then(|| format!("另有 {hidden} 台"));
                assert_eq!(note, expected, "{style} {size:?} {count}");
            }
        }
    }
}

#[test]
fn style_changes_every_size() {
    let wireless: Vec<_> = (0..4)
        .map(|i| device(&format!("D{i}"), 20 + i, false))
        .collect();
    for count in 2..=4 {
        let data = batch(None, wireless[..count].to_vec());
        let [bars, rings_style] = [STYLES[0], STYLES[1]].map(|style| widget(style, &data));
        for size in SIZES {
            assert!(rings(&bars, size).is_empty(), "{size:?}");
            assert!(!rings(&rings_style, size).is_empty(), "{size:?}");
        }
    }
}

#[test]
fn a_low_host_battery_shows_state_and_remaining_time() {
    let mut data = batch(Some(9), Vec::new());
    if let Some(battery) = data.battery.as_mut() {
        battery.remaining_secs = Some(25 * 60);
    }
    let shows = |widget: &PowerWidget, size, word: &str| {
        texts(widget, size).iter().any(|t| t.contains(word))
    };
    // 本機與 1–3 台無線裝置一起、或單獨顯示時都要看得到還能用多久
    for others in 0..=3 {
        data.wireless_devices = Some((0..others).map(|i| device("A", 60 + i, false)).collect());
        for style in STYLES {
            let widget = widget(&format!("{style}\ntarget_mode = host"), &data);
            for size in SIZES {
                // 4×2 與 2×2 的多台圓環只有圖示與百分比，沒有文字欄
                let icons_only = others > 0
                    && STYLES[..2].contains(&style)
                    && (size.is_slim()
                        || style == STYLES[1]
                            && matches!(size, WidgetSize::Small2x2 | WidgetSize::Medium4x2));
                if !icons_only {
                    assert!(shows(&widget, size, "25 分鐘"), "{style} {size:?} {others}");
                }
            }
            assert!(shows(&widget, WidgetSize::Large4x4, "電量偏低"));
            assert!(shows(&widget, WidgetSize::XLarge6x4, "電量偏低"));
        }
    }
}

#[test]
fn large_list_shows_the_fifth_device_percent() {
    let wireless: Vec<_> = (0..5)
        .map(|i| device(&format!("D{i}"), 50 + i, false))
        .collect();
    let widget = widget(STYLES[1], &batch(None, wireless));
    assert_eq!(rings(&widget, WidgetSize::Large4x4).len(), 4);
    assert!(has(&widget, WidgetSize::Large4x4, "54%"));
}

#[test]
fn loading_differs_from_a_desktop_without_devices() {
    for style in STYLES {
        let loading = PowerWidget::default();
        assert!(has(&loading, WidgetSize::Small2x2, "更新中…"));
        let desktop = widget(style, &batch(None, Vec::new()));
        for size in SIZES {
            assert!(says(&desktop, size, "沒有可顯示的裝置"), "{style} {size:?}");
            assert!(!says(&desktop, size, "更新中…"));
        }
    }
    // 桌機接上無線裝置後正常顯示
    let desktop = widget("", &batch(None, vec![device("A", 40, false)]));
    assert!(has(&desktop, WidgetSize::Medium4x2, "40%"));
}

/// 來源只給刻度或字詞時不寫成實測百分比；低電量提醒仍照設定的門檻。
#[test]
fn coarse_levels_are_labelled_and_still_warn() {
    let coarse = |percent, precision| {
        let mut dev = device("手把", percent, false);
        dev.set_source("XInput", precision);
        dev
    };
    let steps = batch(None, vec![coarse(70, BatteryPrecision::Step)]);
    let words = batch(None, vec![coarse(10, BatteryPrecision::Level)]);
    for style in STYLES {
        let (steps, words) = (widget(style, &steps), widget(style, &words));
        for size in SIZES {
            assert!(has(&steps, size, "約 70%"), "{style} {size:?}");
            assert!(!has(&steps, size, "70%"), "{style} {size:?}");
            assert!(has(&words, size, "低"), "{style} {size:?}");
            assert!(!has(&words, size, "10%"), "{style} {size:?}");
        }
        assert!(has(&words, WidgetSize::Large4x4, "電量偏低"), "{style}");
    }
}

#[test]
fn waiting_for_too_long_becomes_no_data() {
    let mut widget = PowerWidget::default();
    let empty = |timestamp_ms| MaskedTelemetryBatch {
        timestamp_ms,
        ..MaskedTelemetryBatch::default()
    };
    assert!(!widget.on_telemetry(&empty(1_000)));
    assert!(has(&widget, WidgetSize::Medium4x2, "更新中…"));
    assert!(widget.on_telemetry(&empty(6_000)));
    assert!(has(&widget, WidgetSize::Medium4x2, "無資料"));
}

#[test]
fn turning_everything_off_points_to_settings() {
    let data = batch(Some(50), vec![device("A", 40, false)]);
    let widget = widget("include_host_battery = false\nshow_wireless = false", &data);
    assert!(has(&widget, WidgetSize::Large4x4, "沒有選擇裝置"));
}

#[test]
fn colours_follow_the_threshold_and_charging() {
    let color = |percent, charging, config: &str| {
        let data = batch(None, vec![device("A", percent, charging)]);
        rings(
            &widget(&format!("mode = single-device\n{config}"), &data),
            WidgetSize::Small2x2,
        )[0]
        .1
    };
    assert_eq!(color(15, false, ""), SemanticColor::Danger);
    assert_eq!(color(16, false, ""), SemanticColor::Warning);
    assert_eq!(color(31, false, ""), SemanticColor::Success);
    assert_eq!(color(5, true, ""), SemanticColor::Success);
    assert_eq!(
        color(35, false, "low_battery_warn = 40"),
        SemanticColor::Danger
    );
    // 超出範圍的值收斂到 5–40
    assert_eq!(
        color(41, false, "low_battery_warn = 90"),
        SemanticColor::Success
    );
}

#[test]
fn status_words_match_the_state() {
    let mut data = batch(
        Some(80),
        vec![device("A", 100, true), device("B", 9, false)],
    );
    if let Some(battery) = data.battery.as_mut() {
        battery.remaining_secs = Some(3 * 3600 + 5 * 60);
    }
    data.wireless_devices
        .get_or_insert_default()
        .extend([device("C", 60, false), device("D", 60, true)]);
    let words = texts(&widget("", &data), WidgetSize::Large4x4);
    for word in ["已充飽", "電量偏低", "已連線", "充電中", "剩餘 3 小時 5 分"] {
        assert!(words.iter().any(|w| w == word), "{word}");
    }
    let shown = widget("show_protocol = true", &data);
    assert!(has(&shown, WidgetSize::Large4x4, "藍牙 · 電量偏低"));
}

#[test]
fn vendor_protocols_are_shown_in_plain_words() {
    for protocol in ["HID++", "HID++ 1.0", "HID", "Razer HID"] {
        let mut mouse = device("MX", 50, false);
        mouse.protocol = protocol.to_string();
        let words = texts(
            &widget("show_protocol = true", &batch(None, vec![mouse])),
            WidgetSize::Large4x4,
        );
        assert!(words.iter().any(|w| w.contains("無線")), "{protocol}");
        assert!(!words.iter().any(|w| w.contains("HID")), "{protocol}");
    }
}

#[test]
fn target_selection_and_keyword() {
    let data = batch(
        Some(70),
        vec![
            device("MX Master", 50, false),
            device("AirPods", 8, true),
            device("K3", 30, false),
        ],
    );
    let title = |config: &str| {
        texts(
            &widget(&format!("mode = single-device\n{config}"), &data),
            WidgetSize::Small2x2,
        )[0]
        .clone()
    };
    // 充電中的裝置排在未充電之後
    assert_eq!(title(""), "K3");
    assert_eq!(title("target_mode = host"), "本機");
    assert_eq!(title("target_mode = slot_1"), "MX Master");
    assert_eq!(title("target_mode = slot_2"), "AirPods");
    assert_eq!(
        title("target_mode = host\ndevice_keyword = airpods"),
        "AirPods"
    );
    assert_eq!(title("target_mode = device:AirPods"), "AirPods");
    assert_eq!(title("target_mode = match:mx"), "MX Master");
    assert_eq!(title("target_mode = nope"), "K3");
}

/// 同名的兩部以順序分辨；選的那一部不在時說明，不改成另一部。
#[test]
fn a_chosen_device_is_never_replaced_by_another() {
    let both = batch(
        Some(70),
        vec![device("AirPods", 8, false), device("AirPods", 64, false)],
    );
    let second = "mode = single-device\ntarget_mode = device#2:AirPods";
    let one = batch(Some(70), vec![device("AirPods", 8, false)]);
    for size in SIZES {
        assert!(has(&widget(second, &both), size, "64%"), "{size:?}");
        let alone = widget(second, &one);
        assert!(!says(&alone, size, "8%"), "{size:?}");
        assert!(says(&alone, size, "沒有連線"), "{size:?}");
    }
    assert!(has(
        &widget(second, &one),
        WidgetSize::Medium4x2,
        "AirPods（第 2 部）"
    ));
}

#[test]
fn missing_targets_explain_themselves() {
    let data = batch(None, vec![device("A", 50, false)]);
    let shows = |config: &str, text: &str| {
        let widget = widget(&format!("mode = single-device\n{config}"), &data);
        SIZES.into_iter().all(|size| says(&widget, size, text))
    };
    assert!(shows("target_mode = host", "未偵測到電池"));
    assert!(shows("target_mode = slot_3", "這部裝置沒有連線"));
    assert!(shows(
        "target_mode = slot_3\ndevice_keyword = Buds",
        "這部裝置沒有連線"
    ));
    let named = widget("mode = single-device\ndevice_keyword = Buds", &data);
    assert!(has(&named, WidgetSize::Medium4x2, "Buds"));
}

#[test]
fn host_facts_appear_only_when_reported() {
    let mut data = batch(Some(80), Vec::new());
    let config = "mode = single-device\ntarget_mode = host";
    let bare = texts(&widget(config, &data), WidgetSize::Large4x4);
    assert!(!bare.iter().any(|t| t == "電池健康度" || t == "剩餘時間"));
    if let Some(battery) = data.battery.as_mut() {
        battery.health_pct = Some(92);
        battery.cycle_count = Some(214);
    }
    let full = widget(config, &data);
    assert!(has(&full, WidgetSize::Large4x4, "92%"));
    assert!(has(&full, WidgetSize::Large4x4, "214 次"));
}

#[test]
fn telemetry_redraws_only_on_visible_changes() {
    let mut data = batch(Some(80), vec![device("A", 50, false)]);
    if let Some(battery) = data.battery.as_mut() {
        battery.remaining_secs = Some(600);
    }
    let mut widget = widget("", &data);
    assert!(!widget.on_telemetry(&data));
    if let Some(battery) = data.battery.as_mut() {
        battery.remaining_secs = Some(630);
    }
    assert!(!widget.on_telemetry(&data));
    if let Some(battery) = data.battery.as_mut() {
        battery.remaining_secs = Some(660);
    }
    assert!(widget.on_telemetry(&data));
    // 桌機的首筆資料沒有電量，仍要離開載入畫面
    assert!(PowerWidget::default().on_telemetry(&batch(None, Vec::new())));
}

#[test]
fn long_names_wrap_at_spaces() {
    assert_eq!(wrap_name("Keychron K3 Pro", 13.0, 107.0).len(), 1);
    assert_eq!(
        wrap_name("WH-1000XM5 無線降噪耳機", 13.0, 128.0),
        ["WH-1000XM5", "無線降噪耳機"]
    );
    // 沒有空白可斷時維持一行，由引擎省略
    assert_eq!(wrap_name("超級長的藍牙裝置名稱測試", 13.0, 100.0).len(), 1);
}

#[test]
fn names_beside_the_ring_wrap_between_cjk_characters() {
    let wrap = |name: &str| wrap_name_anywhere(name, 22.0, 220.0);
    assert_eq!(wrap("設計部滑鼠"), ["設計部滑鼠"]);
    assert_eq!(
        wrap("會議室共用無線降噪耳機（三樓東側）"),
        ["會議室共用無線降噪耳", "機（三樓東側）"]
    );
    // 括號整組移到第二行；第二行不只剩一兩個字
    assert_eq!(
        wrap("會議室無線耳機（三樓東側）"),
        ["會議室無線耳機", "（三樓東側）"]
    );
    assert_eq!(
        wrap("備用旅行折疊式藍牙鍵盤"),
        ["備用旅行折疊式藍", "牙鍵盤"]
    );
    // 空白可斷且放得下時仍在空白處換行；沒有可斷之處時維持一行，由引擎省略
    assert_eq!(
        wrap("Logitech MX Keys Wireless"),
        ["Logitech MX Keys", "Wireless"]
    );
    assert_eq!(wrap("SuperlongUnbreakableDeviceName2026").len(), 1);
    for name in [
        "會議室（三樓東側走廊盡頭）耳機",
        "Sony 無線降噪立體聲耳機第五代限定紀念版本",
    ] {
        let lines = wrap(name);
        assert_eq!(lines.len(), 2, "{name}");
        assert_eq!(lines.concat().replace(' ', ""), name.replace(' ', ""));
        assert!(!lines[0].ends_with('（') && !lines[1].starts_with('）'));
    }
}

/// 更新按鈕：每種內容都在，最小的兩種尺寸改用右鍵選單。
#[test]
fn every_card_with_a_title_row_can_refresh() {
    let button = |widget: &PowerWidget, size| {
        flat(widget, size)
            .into_iter()
            .filter_map(|n| match n.kind {
                FlatNodeKind::Button {
                    action_id, icon, ..
                } => Some((action_id, icon.unwrap_or_default())),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let samples = [
        batch(None, Vec::new()),
        batch(Some(80), Vec::new()),
        batch(
            Some(80),
            vec![device("A", 40, false), device("B", 60, true)],
        ),
    ];
    for data in samples {
        for style in STYLES {
            let mut widget = widget(style, &data);
            for size in SIZES {
                let expected: &[(String, String)] = &[("refresh".into(), "refresh:quiet".into())];
                let expected = if size.is_slim() { &[] } else { expected };
                assert_eq!(button(&widget, size), expected, "{style} {size:?}");
            }
            // 按下後轉動；讀到之後的第一批電量就結束，舊的一批不算
            let clock = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
            let at = |timestamp_ms| MaskedTelemetryBatch {
                timestamp_ms,
                ..data.clone()
            };
            assert!(widget.on_action("refresh"));
            assert_eq!(button(&widget, WidgetSize::Large4x4)[0].1, "refresh:busy");
            widget.on_telemetry(&at(clock - 1_000));
            assert_eq!(button(&widget, WidgetSize::Large4x4)[0].1, "refresh:busy");
            assert!(widget.on_telemetry(&at(clock + 1_000)));
            assert_eq!(button(&widget, WidgetSize::Large4x4)[0].1, "refresh:done");
        }
    }
    let manifest = WidgetManifest::from_toml_str(include_str!("../manifest.toml")).expect("toml");
    assert_eq!(
        manifest.refresh_action(&std::collections::BTreeMap::new()),
        Some("refresh")
    );
}

/// 更新按鈕在每個有標題列的尺寸都位於最上面那一列的最右邊。
#[test]
fn the_refresh_button_is_in_the_top_row() {
    let samples = [
        batch(None, Vec::new()),
        batch(None, vec![device("備用旅行折疊式藍牙鍵盤", 100, true)]),
        batch(Some(80), vec![device("A", 40, false)]),
    ];
    for data in samples {
        for style in STYLES {
            let widget = widget(style, &data);
            for size in SIZES.into_iter().filter(|size| !size.is_slim()) {
                let nodes = flat(&widget, size);
                let button = nodes
                    .iter()
                    .position(|n| matches!(n.kind, FlatNodeKind::Button { .. }))
                    .expect("button");
                // 自己與每一層直欄裡都是第一個，往右沒有其他內容
                let mut at = button;
                while let Some(parent) = nodes[at].parent {
                    let siblings: Vec<u32> = nodes
                        .iter()
                        .filter(|n| n.parent == Some(parent))
                        .map(|n| n.id)
                        .collect();
                    let up = nodes.iter().position(|n| n.id == parent).expect("parent");
                    let edge = if matches!(nodes[up].kind, FlatNodeKind::HStack) {
                        siblings.last()
                    } else {
                        siblings.first()
                    };
                    assert_eq!(edge, Some(&nodes[at].id), "{style} {size:?}");
                    at = up;
                }
            }
        }
    }
}

/// 2×1 條列：只有一台在充電時，兩條電量條仍一樣長（電量欄同寬）。
#[test]
fn a_charging_bolt_does_not_change_the_bar_length() {
    let data = batch(None, vec![device("A", 20, false), device("B", 100, true)]);
    let nodes = flat(&widget(STYLES[0], &data), WidgetSize::Short2x1);
    let widths: Vec<_> = nodes
        .iter()
        .filter(|n| matches!(n.kind, FlatNodeKind::HStack))
        .filter_map(|n| n.style.width_dip)
        .collect();
    assert_eq!(widths.len(), 2);
    assert!((widths[0] - widths[1]).abs() < f32::EPSILON, "{widths:?}");
}

/// 走勢只畫實際收到的讀數：剛加入時沒有圖，累積之後大尺寸才出現。
#[test]
fn the_trend_starts_empty_and_grows_from_real_readings() {
    let chart = |widget: &PowerWidget, size| {
        flat(widget, size).into_iter().find_map(|n| match n.kind {
            FlatNodeKind::Sparkline { primary, .. } => Some(primary),
            _ => None,
        })
    };
    for style in STYLES {
        let mut widget = widget(style, &batch(Some(80), vec![device("A", 40, false)]));
        for size in SIZES {
            assert_eq!(chart(&widget, size), None, "{style} {size:?}");
        }
        for step in 0..5_u8 {
            let mut data = batch(Some(80 - step), vec![device("A", 40 - step, false)]);
            data.timestamp_ms = 1_796_869_800_000 + u64::from(step) * 900_000;
            assert!(widget.on_telemetry(&data));
        }
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            let points = chart(&widget, size).expect("chart");
            assert_eq!(points.len(), 5, "{style} {size:?}");
            assert!(points[0] > points[4], "{style} {size:?}");
            assert!(has(&widget, size, "用掉 4%"), "{style} {size:?}");
        }
        assert_eq!(chart(&widget, WidgetSize::Medium4x2), None);
    }
}

/// 單一裝置只寫那一部的細節：耳機的卡片不列出筆電的健康度。
#[test]
fn a_single_device_card_is_about_that_device() {
    let mut data = batch(Some(80), vec![device("A", 40, false)]);
    if let Some(battery) = data.battery.as_mut() {
        battery.remaining_secs = Some(4 * 3600);
        battery.health_pct = Some(90);
        battery.full_charged_capacity_mwh = Some(60_000);
    }
    for style in &STYLES[2..] {
        let wireless = widget(style, &data);
        let host = widget(&format!("{style}\ntarget_mode = host"), &data);
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            assert!(!has(&wireless, size, "電池健康度"), "{style} {size:?}");
            assert!(has(&wireless, size, "連線方式"), "{style} {size:?}");
            assert!(has(&wireless, size, "本機"), "{style} {size:?}");
            // 60 Wh 的 80% 用四小時
            for text in ["90%", "48.0 Wh", "約 12 W"] {
                assert!(has(&host, size, text), "{style} {size:?} {text}");
            }
        }
    }
}

/// 耳機：左耳、右耳、充電盒；`old_mins` 為幾分鐘前的讀數。
fn earbuds(values: [(Option<u8>, bool); 3], old_mins: Option<u64>) -> MaskedTelemetryBatch {
    use BatteryPartKind::{Case, Left, Right};
    let now_ms = 10 * 3_600_000;
    let mut dev = device("AirPods Pro", 9, values[0].1);
    dev.details = Some(WirelessBatteryDetails {
        parts: [Left, Right, Case]
            .into_iter()
            .zip(values)
            .map(|(kind, (percent, charging))| BatteryPart {
                kind,
                percent,
                charging: Some(charging),
            })
            .collect(),
        old_since_ms: old_mins.map(|mins| now_ms - mins * 60_000),
        ..WirelessBatteryDetails::default()
    });
    MaskedTelemetryBatch {
        timestamp_ms: now_ms,
        ..batch(None, vec![dev])
    }
}

fn icons(widget: &PowerWidget, size: WidgetSize, name: &str) -> usize {
    let is_it = |n: &&FlatUiNode| format!("{:?}", n.kind).contains(&format!("\"{name}\""));
    flat(widget, size).iter().filter(is_it).count()
}

/// 放得下的尺寸列出三個部位，其餘只有代表值；沒有回報的部位寫「--」，不補數字。
#[test]
fn earbuds_show_three_values_where_there_is_room() {
    let data = earbuds([(Some(9), false), (Some(71), false), (None, false)], None);
    for style in &STYLES[2..] {
        let widget = widget(style, &data);
        for size in SIZES {
            assert!(has(&widget, size, "9%"), "{style} {size:?}");
            let roomy = matches!(
                size,
                WidgetSize::Medium4x2
                    | WidgetSize::Tall2x4
                    | WidgetSize::Large4x4
                    | WidgetSize::XLarge6x4
            );
            for text in ["左耳", "右耳", "71%", "充電盒", "--"] {
                assert_eq!(has(&widget, size, text), roomy, "{style} {size:?} {text}");
            }
        }
    }
    // 清單裡寫成一行，沒有回報的部位不寫；高型卡片還有別的裝置時三項仍然都在
    let mut list = data;
    let others = [device("A", 50, false), device("B", 60, false)];
    list.wireless_devices.as_mut().expect("裝置").extend(others);
    let tall = widget(&format!("{}\ndevice_keyword = airpods", STYLES[2]), &list);
    for text in ["左耳", "右耳", "充電盒"] {
        assert!(has(&tall, WidgetSize::Tall2x4, text), "{text}");
    }
    let bars = widget(STYLES[0], &list);
    for (widget, size) in [
        (&bars, WidgetSize::Small2x2),
        (&bars, WidgetSize::Large4x4),
        (&widget(STYLES[1], &list), WidgetSize::XLarge6x4),
    ] {
        let line = texts(widget, size)
            .into_iter()
            .find(|t| t.contains('左') && t.contains('右') && t.contains("71"));
        assert!(line.is_some_and(|line| !line.contains('盒')), "{size:?}");
    }
    // 6×4 條列的三個部位各有一條電量條
    for text in ["左", "右", "71%", "盒", "--"] {
        assert!(has(&bars, WidgetSize::XLarge6x4, text), "{text}");
    }
}

/// 6×4 不留大片空白：單一裝置的圓環佔滿左欄；兩台時各自列出細節。
#[test]
fn extra_large_cards_use_their_area() {
    let mut data = batch(Some(80), vec![device("A", 40, false)]);
    if let Some(battery) = data.battery.as_mut() {
        battery.health_pct = Some(90);
    }
    let pair = widget(STYLES[0], &data);
    for text in ["電池健康度", "連線方式", "低電量提醒"] {
        assert!(has(&pair, WidgetSize::XLarge6x4, text), "{text}");
    }
    data.wireless_devices = Some(["A", "B", "C"].map(|n| device(n, 40, false)).to_vec());
    data.battery = batch(None, Vec::new()).battery;
    let three = texts(&widget(STYLES[0], &data), WidgetSize::XLarge6x4);
    assert_eq!(three.iter().filter(|t| *t == "藍牙").count(), 3);
}

/// 舊讀數變淡並寫出時間：不算低電量、不顯示充電，也不記進電量紀錄。
#[test]
fn old_readings_are_dimmed_and_dated() {
    let data = earbuds(
        [(Some(9), true), (Some(71), true), (Some(45), true)],
        Some(12),
    );
    for style in STYLES {
        let widget = widget(style, &data);
        for size in SIZES {
            assert!(says(&widget, size, "12 分鐘前"), "{style} {size:?}");
            assert!(!says(&widget, size, "充電中"), "{style} {size:?}");
            assert!(!says(&widget, size, "電量偏低"), "{style} {size:?}");
            assert_eq!(icons(&widget, size, "bolt"), 0, "{style} {size:?}");
            for (_, color) in rings(&widget, size) {
                assert_eq!(color, SemanticColor::Tertiary, "{style} {size:?}");
            }
        }
        assert!(!widget.data.history.serialize().contains("AirPods"));
    }
    let fresh = earbuds([(Some(9), true), (Some(71), true), (Some(45), true)], None);
    assert!(
        widget(STYLES[2], &fresh)
            .data
            .history
            .serialize()
            .contains("AirPods")
    );
}

#[test]
fn an_old_reading_redraws_once_a_minute() {
    let mut data = earbuds([(Some(50), false); 3], Some(5));
    let mut widget = widget(STYLES[2], &data);
    let mut redraws = 0;
    for _ in 0..120 {
        data.timestamp_ms += 1_000;
        redraws += usize::from(widget.on_telemetry(&data));
    }
    assert_eq!(redraws, 2);
    assert!(says(&widget, WidgetSize::Medium4x2, "7 分鐘前"));
}

/// 來源沒有說明是否充電時，不寫「使用電池」也不寫「充電中」。
#[test]
fn unknown_charging_is_left_out() {
    let mut dev = device("耳機", 60, false);
    dev.details = Some(WirelessBatteryDetails {
        charging_unknown: true,
        ..WirelessBatteryDetails::default()
    });
    let unknown = batch(None, vec![dev.clone(), dev]);
    let plain = device("耳機", 60, false);
    let known = batch(None, vec![plain.clone(), plain]);
    let mut seen = false;
    for style in STYLES {
        let (unknown, known) = (widget(style, &unknown), widget(style, &known));
        for size in SIZES {
            seen |= says(&known, size, "使用電池");
            assert!(has(&unknown, size, "60%"), "{style} {size:?}");
            assert!(!says(&unknown, size, "使用電池"), "{style} {size:?}");
            // 總覽的「充電中 0 台」是確定在充電的台數，不是哪一台的狀態
            if says(&unknown, size, "充電中") {
                assert!(says(&unknown, size, "其他"), "{style} {size:?}");
            }
        }
    }
    assert!(seen, "知道的時候會寫");
}

// ---- 低電量通知 ----

/// 這批讀數送出的通知：`(標題, 內文)`。
fn alerts(widget: &mut PowerWidget, batch: &MaskedTelemetryBatch) -> Vec<(String, String)> {
    use deskkit_sdk::notify_stub::{NotifyCall, take_notify_calls};
    let _ = take_notify_calls();
    widget.on_telemetry(batch);
    take_notify_calls()
        .into_iter()
        .filter_map(|call| match call {
            NotifyCall::Notify(n) => Some((n.title, n.body)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_low_device_is_announced_once_per_discharge() {
    let mut w = PowerWidget::default();
    w.on_init("").expect("init");
    let mut sent = Vec::new();
    for (percent, charging) in [
        (20, false),
        (14, false),
        (13, false),
        (13, true),
        (14, false),
        // 門檻附近的起伏不算充過電
        (18, false),
        (14, false),
        (24, false),
        (15, false),
        // 換電池：高出門檻 10 個百分點
        (25, false),
        (15, false),
    ] {
        let batch = batch(None, vec![device("MX Master", percent, charging)]);
        sent.push(alerts(&mut w, &batch).len());
    }
    assert_eq!(sent, [0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 1]);
    let mut w = PowerWidget::default();
    w.on_init("").expect("init");
    assert_eq!(
        alerts(&mut w, &batch(None, vec![device("MX Master", 14, false)])),
        [(
            "MX Master 電量偏低".to_string(),
            "剩下 14%，記得充電。".to_string()
        )]
    );
}

#[test]
fn old_readings_charging_devices_and_the_switch_stay_quiet() {
    let old = |percent| WirelessDeviceBattery {
        details: Some(WirelessBatteryDetails {
            old_since_ms: Some(1),
            ..WirelessBatteryDetails::default()
        }),
        ..device("耳機", percent, false)
    };
    let mut stale = batch(None, vec![old(5)]);
    stale.timestamp_ms = 3 * 3_600_000;
    assert!(
        stale
            .wireless_devices
            .as_ref()
            .is_some_and(|d| d[0].age_secs(stale.timestamp_ms).is_some())
    );
    let mut w = PowerWidget::default();
    w.on_init("").expect("init");
    assert_eq!(alerts(&mut w, &stale), []);
    assert_eq!(
        alerts(&mut w, &batch(None, vec![device("耳機", 5, true)])),
        []
    );
    // 已經通知過，之後的舊讀數（電量較高）不代表充過電
    assert_eq!(
        alerts(&mut w, &batch(None, vec![device("耳機", 5, false)])).len(),
        1
    );
    let mut high = batch(None, vec![old(90)]);
    high.timestamp_ms = stale.timestamp_ms;
    assert_eq!(alerts(&mut w, &high), []);
    assert_eq!(
        alerts(&mut w, &batch(None, vec![device("耳機", 5, false)])),
        []
    );
    // 關閉開關：不通知；打開後電量仍低才通知
    let mut w = PowerWidget::default();
    w.on_init("low_battery_notify = false").expect("init");
    let low = batch(Some(9), vec![]);
    let mut low_host = low.clone();
    if let Some(b) = &mut low_host.battery {
        b.ac_powered = false;
    }
    assert_eq!(alerts(&mut w, &low_host), []);
    w.on_config_changed("low_battery_notify = true")
        .expect("config");
    assert_eq!(
        alerts(&mut w, &low_host),
        [(
            "本機電量偏低".to_string(),
            "剩下 9%，記得充電。".to_string()
        )]
    );
}

/// 只通知這張卡片會顯示的裝置；重新載入後不再通知同一次。
#[test]
fn only_devices_on_the_card_are_announced_and_reloads_remember() {
    let two = batch(None, vec![device("A", 8, false), device("B", 9, false)]);
    for (config, count) in [
        ("mode = multi-device", 2),
        ("mode = multi-device\nshow_wireless = false", 0),
        ("mode = single-device", 2),
        ("mode = single-device\ndevice_keyword = B", 1),
        ("mode = single-device\ntarget_mode = slot_1", 1),
        ("mode = multi-device\nlow_battery_warn = 5", 0),
    ] {
        let mut w = PowerWidget::default();
        w.on_init(config).expect("init");
        assert_eq!(alerts(&mut w, &two).len(), count, "{config}");
    }
    let mut again = PowerWidget::default();
    again.on_init("").expect("init");
    again.alerts.restore("mouse|A\nmouse|B");
    assert_eq!(alerts(&mut again, &two), []);
}

#[path = "../../shown_telemetry.rs"]
mod shown_telemetry;

/// 看不到的頻道不該採集：Manifest 列出的尺寸與每一種外觀實際畫出來的一致。
#[test]
fn the_manifest_knows_which_sizes_show_each_channel() {
    let loads = [12, 90].map(|pct| {
        vec![(
            batch(Some(pct), vec![device("MX Master 3S", pct / 2, false)]),
            deskkit_sdk::PerformanceBatch::default(),
        )]
    });
    let mut looks = STYLES.map(str::to_string).to_vec();
    for target in ["host", "slot_1", "slot_2"] {
        looks.push(format!("mode = single-device\ntarget_mode = {target}"));
    }
    shown_telemetry::assert_manifest_matches_the_cards::<PowerWidget>(
        include_str!("../manifest.toml"),
        &looks,
        &loads,
    );
}
