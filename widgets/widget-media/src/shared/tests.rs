use super::*;

#[test]
fn device_list_skips_bad_entries_and_clamps_volume() {
    let parsed = parse_devices("spk|Speaker|80|0|1;bad-entry;|no-id|50|0|0;bt|Headphones|250|1|0")
        .unwrap_or_default();
    assert_eq!(parsed.len(), 2);
    assert_eq!((parsed[0].volume_pct, parsed[0].is_default), (80, true));
    assert_eq!(parsed[0].icon(), "speaker");
    assert_eq!((parsed[1].volume_pct, parsed[1].muted), (100, true));
    assert_eq!(parsed[1].icon(), "speaker_mute");
    // 靜音時仍是原本的音量
    assert_eq!(parsed[1].value_text(), "100%");
    assert!((parsed[1].ratio() - 1.0).abs() < f32::EPSILON);
    // 空字串＝沒有輸出裝置；全部無效＝保留舊清單
    assert_eq!(parse_devices(" "), Some(Vec::new()));
    assert_eq!(parse_devices("garbage"), None);
}

#[test]
fn device_names_keep_only_what_identifies_them() {
    assert_eq!(clean_device_name(" Realtek(R) Audio "), "Realtek Audio");
    assert_eq!(
        clean_device_name("Intel(R) Display(TM) Audio®"),
        "Intel Display Audio"
    );
    for (full, short) in [
        (
            "喇叭 (Realtek High Definition Audio)",
            "Realtek High Definition Audio",
        ),
        ("耳機 (WH-1000XM5 Hands-Free AG Audio)", "WH-1000XM5"),
        ("Speakers (2- USB Audio Device)", "USB Audio Device"),
        ("LG OLED55C3 (NVIDIA High Definition Audio)", "LG OLED55C3"),
        ("AirPods Pro", "AirPods Pro"),
        ("(怪名稱)", "(怪名稱)"),
    ] {
        assert_eq!(short_device_name(full), short);
    }
}

/// 縮短後會同名的裝置保留完整名稱；縮短後仍認得出耳機。
#[test]
fn shortened_names_stay_distinguishable() {
    let parsed = parse_devices(
        "a|喇叭 (Realtek Audio)|50|0|1;b|耳機 (Realtek Audio)|50|0|0;c|耳機 (WH-1000XM5)|50|0|0",
    )
    .unwrap_or_default();
    let names: Vec<&str> = parsed.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(
        names,
        ["喇叭 (Realtek Audio)", "耳機 (Realtek Audio)", "WH-1000XM5"]
    );
    assert_eq!(parsed[2].icon(), "headset");
}

#[test]
fn drag_payload_is_clamped_and_malformed_payloads_are_ignored() {
    for (payload, pct) in [
        ("pos:0.5:0.5", 50),
        ("pos:0.4567:0.5", 46),
        ("pos:1.5:0", 100),
        ("pos:-1:0", 0),
    ] {
        assert_eq!(volume_from_payload(Some(payload)), Some(pct));
    }
    for bad in [
        None,
        Some("pos"),
        Some("pos:abc:0.5"),
        Some("pos:NaN:0.5"),
        Some("pos:1"),
        Some("pos::"),
        Some("volume:0.5:0.5"),
    ] {
        assert_eq!(volume_from_payload(bad), None, "{bad:?}");
    }
}

#[test]
fn font_size_steps_down_with_length_and_stops_at_the_smallest() {
    let sizes = [20.0, 15.0, 13.0];
    assert!((fit_font_size("短", 100.0, &sizes) - 20.0).abs() < f32::EPSILON);
    assert!((fit_font_size("六個全形文字", 100.0, &sizes) - 15.0).abs() < f32::EPSILON);
    assert!((fit_font_size(&"長".repeat(50), 100.0, &sizes) - 13.0).abs() < f32::EPSILON);
}

/// 曲名換行：英文在空白處、中文在字間；標點不在行首，開括號不在行尾，內容一字不漏。
#[test]
fn titles_wrap_where_a_reader_would_break_them() {
    assert_eq!(
        wrap_lines("Midnight City", 52.0, 12.0, 2),
        ["Midnight", "City"]
    );
    assert_eq!(
        wrap_lines("Midnight City", 128.0, 14.0, 2),
        ["Midnight City"]
    );
    assert_eq!(wrap_lines("未在播放", 52.0, 12.0, 2), ["未在播放"]);
    assert_eq!(wrap_lines("Supercalifragilistic", 52.0, 12.0, 2).len(), 1);
    let long = "雨夜的便利商店與最後一班開往海邊的電車（2026 年巡迴演唱會完整版）";
    for width in [52.0, 90.0, 128.0, 220.0] {
        for max in 1..=4 {
            let lines = wrap_lines(long, width, 14.0, max);
            assert!(lines.len() <= max);
            assert_eq!(lines.concat().replace(' ', ""), long.replace(' ', ""));
            assert!(lines.iter().skip(1).all(|l| !l.starts_with(['，', '）'])));
            assert!(
                lines
                    .iter()
                    .all(|l| l.chars().count() < 2 || !l.ends_with('（'))
            );
        }
    }
    assert_eq!(
        wrap_lines("Counterrevolution Radio", 52.0, 12.0, 2),
        ["Counterrevolution", "Radio"]
    );
    // 一行放得下時不為了大字分成兩行；放不下才換行
    let sizes = [17.0, 15.0, 14.0];
    assert_eq!(wrap_title("Midnight City", 128.0, &sizes, 2).1.len(), 1);
    assert_eq!(
        wrap_title("Bohemian Rhapsody Live", 128.0, &sizes, 2)
            .1
            .len(),
        2
    );
    assert_eq!(
        wrap_title(long, 128.0, &sizes, 2).0.to_bits(),
        14.0_f32.to_bits()
    );
    // 最後一行不會只剩一個字
    assert_eq!(
        wrap_title("第七盞路燈", 52.0, &[12.0], 2).1,
        ["第七盞", "路燈"]
    );
    assert_eq!(wrap_lines("", 52.0, 12.0, 2), [""]);
}
