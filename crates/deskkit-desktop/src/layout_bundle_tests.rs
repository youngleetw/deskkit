//! `layout_bundle` 的單元測試：格式往返、機密過濾、不可信輸入的上限與螢幕對應。

use super::*;

const PRIMARY: &str = r"\\.\DISPLAY1";
const SECOND: &str = r"\\.\DISPLAY2";

fn monitor(device: &str, primary: bool, x: i32, width: i32, height: i32) -> TargetMonitor {
    TargetMonitor::new(
        device,
        primary,
        RectI32::new(x, 0, width, height),
        GridConfig::for_dpi_scale(1.0),
    )
}

fn single_1080p() -> Vec<TargetMonitor> {
    vec![monitor(PRIMARY, true, 0, 1920, 1040)]
}

fn placement(key: &str, size: WidgetSize, device: &str, col: i32, row: i32) -> WidgetPlacement {
    WidgetPlacement {
        stem: key.to_string(),
        size,
        monitor_device: device.to_string(),
        grid_col: col,
        grid_row: row,
    }
}

/// 一個 1080p 主螢幕、四個小工具（含一個副本與一個堆疊）的版面。
fn sample_layout() -> PersistedLayout {
    let mut layout = PersistedLayout {
        enabled_widgets: vec![
            "com.deskkit.clock".into(),
            "com.deskkit.weather".into(),
            "com.deskkit.weather#2".into(),
            "com.deskkit.notes".into(),
        ],
        ..PersistedLayout::default()
    };
    layout
        .widget_sizes
        .insert("com.deskkit.notes".into(), WidgetSize::Large4x4);
    layout.monitor_layouts.insert(
        "fp".into(),
        vec![
            placement("com.deskkit.clock", WidgetSize::Small2x2, PRIMARY, 0, 0),
            placement("com.deskkit.weather", WidgetSize::Small2x2, PRIMARY, 19, 0),
            placement(
                "com.deskkit.weather#2",
                WidgetSize::Small2x2,
                PRIMARY,
                19,
                0,
            ),
            placement("com.deskkit.notes", WidgetSize::Large4x4, PRIMARY, 17, 7),
        ],
    );
    layout.smart_stacks.push(SmartStackGroup {
        stack_id: "stack-1".into(),
        widget_ids: vec!["com.deskkit.weather".into(), "com.deskkit.weather#2".into()],
        active_index: 1,
        auto_rotate: true,
    });
    layout
        .widget_fonts
        .insert("com.deskkit.clock".into(), String::new());
    layout
}

fn sample_config(key: &str) -> BTreeMap<String, String> {
    let mut config = BTreeMap::new();
    config.insert("city".to_string(), format!("Taipei-{key}"));
    config.insert("api_key".to_string(), "plain-secret-123".to_string());
    config.insert(
        "calendar_url".to_string(),
        "dpapi:v1:AAAAencrypted".to_string(),
    );
    config.insert("note".to_string(), "dpapi:v1:BBBB".to_string());
    config
}

// 簽章須與 `capture_content` 的 `lookup` 相同
#[allow(clippy::unnecessary_wraps)]
fn lookup(key: &str) -> Option<CapturedInstance> {
    Some(CapturedInstance {
        package_version: "1.2.3".into(),
        name: format!("小工具 {key}"),
        default_size: WidgetSize::Small2x2,
        config: sample_config(key),
        local_keys: BTreeSet::new(),
    })
}

fn sample_content() -> SceneContent {
    capture_content(&sample_layout(), "fp", &single_1080p(), &lookup, None).0
}

fn sample_bundle_bytes() -> Vec<u8> {
    let bundle = build_bundle(
        "工作",
        "0.5.0",
        sample_content(),
        BundleAppearance::from_layout(&PersistedLayout::default()),
    );
    serialize_bundle(&bundle).expect("serialize")
}

fn edit_json(edit: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
    let mut value: serde_json::Value =
        serde_json::from_slice(&sample_bundle_bytes()).expect("json");
    edit(&mut value);
    serde_json::to_vec(&value).expect("to vec")
}

fn is_corrupt(result: &Result<(LayoutBundle, StrippedSettings), BundleError>) -> bool {
    matches!(result, Err(BundleError::Corrupt(_)))
}

#[test]
fn export_parse_round_trip_keeps_the_content() {
    let (content, stripped) =
        capture_content(&sample_layout(), "fp", &single_1080p(), &lookup, None);
    assert_eq!(stripped, 12, "每個實例去掉 3 個機密");
    assert_eq!(content.instances.len(), 4);
    assert_eq!(content.monitors.len(), 1);
    assert_eq!(content.stacks.len(), 1);
    let notes = content.instance("com.deskkit.notes").expect("notes");
    assert_eq!(
        (notes.size, notes.col, notes.row),
        (WidgetSize::Large4x4, 17, 7)
    );
    assert_eq!(
        content
            .instance("com.deskkit.clock")
            .and_then(|i| i.font.clone()),
        Some(String::new()),
        "強制系統預設字型的覆寫保留"
    );
    let bundle = build_bundle(
        "工作",
        "0.5.0",
        content.clone(),
        BundleAppearance::from_layout(&PersistedLayout::default()),
    );
    let bytes = serialize_bundle(&bundle).expect("serialize");
    let (parsed, stripped_on_import) = parse_bundle(&bytes).expect("parse");
    assert_eq!(stripped_on_import, StrippedSettings::default());
    assert_eq!(parsed, bundle);
    assert_eq!(parsed.content, content);
    // 讀取路徑（Read::take）與直接解析一致
    let (read, _) = read_bundle(bytes.as_slice()).expect("read");
    assert_eq!(read, bundle);
}

#[test]
fn no_secret_or_protected_value_is_ever_serialised() {
    let bytes = sample_bundle_bytes();
    let text = String::from_utf8(bytes).expect("utf8");
    for needle in [
        "api_key",
        "plain-secret-123",
        "calendar_url",
        "dpapi:",
        "AAAAencrypted",
    ] {
        assert!(!text.contains(needle), "{needle} 不可出現在匯出檔");
    }
    assert!(text.contains("Taipei-com.deskkit.weather#2"));
    assert!(!text.contains("DISPLAY"), "不寫入螢幕裝置名稱");

    // 呼叫端漏過濾時拒絕匯出（不讓機密離開這台電腦）
    let mut content = sample_content();
    content.instances[0]
        .config
        .insert("password".into(), "hunter2".into());
    let bundle = build_bundle(
        "x",
        "0.5.0",
        content,
        BundleAppearance::from_layout(&PersistedLayout::default()),
    );
    assert!(serialize_bundle(&bundle).is_err());

    // 匯入端再過濾一次
    let bytes = edit_json(|v| {
        v["content"]["instances"][0]["config"]["client_secret"] = "leaked".into();
        v["content"]["instances"][0]["config"]["other"] = "dpapi:v1:zzz".into();
    });
    let (parsed, stripped) = parse_bundle(&bytes).expect("parse");
    assert_eq!(stripped.secrets, 2);
    assert_eq!(stripped.launcher_items, 0);
    assert!(
        parsed.content.instances[0]
            .config
            .iter()
            .all(|(k, v)| is_exportable_config_entry(k, v))
    );
}

#[test]
fn files_over_one_mebibyte_are_rejected_before_parsing() {
    let mut big = sample_bundle_bytes();
    let pad = usize::try_from(MAX_BUNDLE_BYTES).expect("fits") + 1 - big.len();
    // 結尾的空白仍是合法 JSON：只因大小被拒
    big.extend(std::iter::repeat_n(b' ', pad));
    assert_eq!(big.len() as u64, MAX_BUNDLE_BYTES + 1);
    assert_eq!(parse_bundle(&big).err(), Some(BundleError::TooLarge));
    assert_eq!(
        read_bundle(big.as_slice()).err(),
        Some(BundleError::TooLarge)
    );
    // 無窮的來源也只讀上限 + 1 個位元組
    assert_eq!(
        read_bundle(io::repeat(b' ')).err(),
        Some(BundleError::TooLarge)
    );
    big.pop();
    assert!(parse_bundle(&big).is_ok(), "剛好 1 MiB 可以");
}

#[test]
fn every_limit_rejects_the_input() {
    // 65 個實例
    let bytes = edit_json(|v| {
        let one = v["content"]["instances"][0].clone();
        let list: Vec<serde_json::Value> = (0..65)
            .map(|n| {
                let mut inst = one.clone();
                inst["key"] = format!("com.deskkit.w{n}").into();
                inst
            })
            .collect();
        v["content"]["instances"] = list.into();
        v["content"]["stacks"] = serde_json::Value::Array(Vec::new());
    });
    assert!(is_corrupt(&parse_bundle(&bytes)), "65 個實例");

    let long = "x".repeat(MAX_CONFIG_VALUE_BYTES + 1);
    let bytes = edit_json(|v| v["content"]["instances"][0]["config"]["city"] = long.into());
    assert!(is_corrupt(&parse_bundle(&bytes)), "過長的設定值");

    let bytes = edit_json(|v| {
        v["content"]["instances"][0]["config"]["k".repeat(65)] = "v".into();
    });
    assert!(is_corrupt(&parse_bundle(&bytes)), "過長的設定鍵");

    let bytes = edit_json(|v| {
        for n in 0..65 {
            v["content"]["instances"][0]["config"][format!("k{n}")] = "v".into();
        }
    });
    assert!(is_corrupt(&parse_bundle(&bytes)), "太多設定鍵");

    for bad in [
        "../evil",
        "com..x",
        "",
        "com.deskkit.clock#10",
        "com.deskkit.clock#1",
        "com.deskkit.clock#02",
    ] {
        let bytes = edit_json(|v| v["content"]["instances"][1]["key"] = bad.into());
        assert!(is_corrupt(&parse_bundle(&bytes)), "不合法的實例鍵 {bad}");
    }

    for (field, value) in [("col", 513), ("row", -1), ("monitor_ref", 7)] {
        let bytes = edit_json(|v| v["content"]["instances"][0][field] = value.into());
        assert!(is_corrupt(&parse_bundle(&bytes)), "{field} = {value}");
    }

    let bytes = edit_json(|v| {
        let one = v["content"]["monitors"][0].clone();
        v["content"]["monitors"] = (0..17u32)
            .map(|n| {
                let mut m = one.clone();
                m["ref_id"] = n.into();
                m
            })
            .collect::<Vec<_>>()
            .into();
    });
    assert!(is_corrupt(&parse_bundle(&bytes)), "17 個螢幕");

    let bytes = edit_json(|v| {
        let one = v["content"]["stacks"][0].clone();
        v["content"]["stacks"] = vec![one; 33].into();
    });
    assert!(is_corrupt(&parse_bundle(&bytes)), "33 個堆疊");
}

#[test]
fn duplicate_keys_are_dropped_and_stacks_are_checked() {
    let bytes = edit_json(|v| {
        let mut dup = v["content"]["instances"][0].clone();
        dup["col"] = 5.into();
        if let Some(list) = v["content"]["instances"].as_array_mut() {
            list.push(dup);
        }
    });
    let (parsed, _) = parse_bundle(&bytes).expect("parse");
    assert_eq!(
        parsed.content.instances.len(),
        4,
        "重複的實例鍵只保留第一個"
    );
    assert_eq!(parsed.content.instances[0].col, 0);

    // 堆疊成員尺寸不同
    let bytes = edit_json(|v| {
        if let Some(list) = v["content"]["instances"].as_array_mut() {
            for inst in list {
                if inst["key"] == "com.deskkit.weather#2" {
                    inst["size"] = "medium_4x2".into();
                }
            }
        }
    });
    assert!(is_corrupt(&parse_bundle(&bytes)), "尺寸不同的堆疊");

    // 堆疊成員不在版面中
    let bytes =
        edit_json(|v| v["content"]["stacks"][0]["widget_ids"][0] = "com.deskkit.gone".into());
    assert!(is_corrupt(&parse_bundle(&bytes)));

    // 同一個小工具在兩個堆疊
    let bytes = edit_json(|v| {
        let mut one = v["content"]["stacks"][0].clone();
        one["stack_id"] = "stack-2".into();
        if let Some(list) = v["content"]["stacks"].as_array_mut() {
            list.push(one);
        }
    });
    assert!(is_corrupt(&parse_bundle(&bytes)));
}

#[test]
fn newer_versions_and_wrong_formats_are_rejected() {
    let bytes = edit_json(|v| v["bundle_version"] = 2.into());
    assert_eq!(parse_bundle(&bytes).err(), Some(BundleError::NewerVersion));
    let bytes = edit_json(|v| v["format"] = "something.else".into());
    assert_eq!(parse_bundle(&bytes).err(), Some(BundleError::NotALayout));
    assert_eq!(
        parse_bundle(br#"{"schema_version": 3, "locked": false}"#).err(),
        Some(BundleError::NotALayout),
        "layout.json 不是版面檔"
    );
    let bytes = edit_json(|v| v["bundle_version"] = 0.into());
    assert!(is_corrupt(&parse_bundle(&bytes)));
    // 未知欄位一律忽略；UTF-8 BOM 可接受
    let mut bytes = edit_json(|v| {
        v["future_field"] = serde_json::json!({"a": [1, 2, 3]});
        v["content"]["instances"][0]["future"] = true.into();
    });
    bytes.splice(0..0, *b"\xEF\xBB\xBF");
    assert!(parse_bundle(&bytes).is_ok());
}

#[test]
fn garbage_and_truncated_json_never_panic() {
    let valid = sample_bundle_bytes();
    for cut in (0..valid.len()).step_by(7) {
        assert!(parse_bundle(&valid[..cut]).is_err(), "截斷於 {cut}");
    }
    let garbage: [&[u8]; 8] = [
        b"",
        b"\x00\xff\xfe",
        b"null",
        b"[]",
        b"\"deskkit.layout\"",
        br#"{"format": 5}"#,
        br#"{"format": "deskkit.layout", "bundle_version": 1}"#,
        br#"{"format": "deskkit.layout", "bundle_version": 1, "content": {"monitors": []}, "appearance": {"theme": "dark"}}"#,
    ];
    for g in garbage {
        assert!(parse_bundle(g).is_err());
    }
    // 深度巢狀：serde_json 的遞迴上限回報錯誤，不會堆疊溢位
    let deep = format!(
        r#"{{"format": "deskkit.layout", "bundle_version": 1, "name": {}1{}}}"#,
        "[".repeat(5000),
        "]".repeat(5000)
    );
    assert!(parse_bundle(deep.as_bytes()).is_err());
}

fn rects_overlap(plan: &RemapPlan, target: &[TargetMonitor], content: &SceneContent) -> bool {
    let mut rects: Vec<(String, RectI32)> = Vec::new();
    for p in &plan.placed {
        let Some(mon) = target.iter().find(|m| m.device == p.monitor_device) else {
            return true;
        };
        let rect = mon
            .grid
            .grid_coords_to_rect(p.grid_col, p.grid_row, p.size, mon.work_area);
        // 同一堆疊的成員共用位置，不算重疊
        let stack_of = |k: &str| {
            content
                .stacks
                .iter()
                .position(|s| s.widget_ids.iter().any(|m| m == k))
        };
        if rects.iter().any(|(k, r)| {
            r.intersects(rect) && (stack_of(k).is_none() || stack_of(k) != stack_of(&p.stem))
        }) {
            return true;
        }
        rects.push((p.stem.clone(), rect));
    }
    false
}

fn placed<'a>(plan: &'a RemapPlan, key: &str) -> &'a WidgetPlacement {
    plan.placed.iter().find(|p| p.stem == key).expect("placed")
}

#[test]
fn identical_topology_maps_to_itself() {
    let layout = sample_layout();
    let content = sample_content();
    let plan = remap_content(&content, &single_1080p(), &[]);
    assert_eq!(plan.unplaced, Vec::<String>::new());
    let mut got = plan.placed.clone();
    let mut want = layout.monitor_layouts["fp"].clone();
    got.sort_by(|a, b| a.stem.cmp(&b.stem));
    want.sort_by(|a, b| a.stem.cmp(&b.stem));
    assert_eq!(got, want);

    // 兩個螢幕的相同組合也對應到自己
    let two = vec![
        monitor(PRIMARY, true, 0, 1920, 1040),
        monitor(SECOND, false, 1920, 1920, 1040),
    ];
    let mut layout = sample_layout();
    if let Some(list) = layout.monitor_layouts.get_mut("fp") {
        list[0].monitor_device = SECOND.into();
        list[0].grid_col = 3;
    }
    let content = capture_content(&layout, "fp", &two, &lookup, None).0;
    let plan = remap_content(&content, &two, &[]);
    assert_eq!(placed(&plan, "com.deskkit.clock").monitor_device, SECOND);
    assert_eq!(placed(&plan, "com.deskkit.clock").grid_col, 3);
}

#[test]
fn two_monitors_fold_into_one_without_overlap() {
    let two = vec![
        monitor(PRIMARY, true, 0, 1920, 1040),
        monitor(SECOND, false, 1920, 1920, 1040),
    ];
    let mut layout = sample_layout();
    if let Some(list) = layout.monitor_layouts.get_mut("fp") {
        // 副螢幕右上角的時鐘：與主螢幕右上角的天氣堆疊同一個位置
        list[0].monitor_device = SECOND.into();
        list[0].grid_col = 19;
    }
    let content = capture_content(&layout, "fp", &two, &lookup, None).0;
    let target = single_1080p();
    let plan = remap_content(&content, &target, &[]);
    assert_eq!(plan.unplaced, Vec::<String>::new());
    assert!(!rects_overlap(&plan, &target, &content));
    assert!(plan.placed.iter().all(|p| p.monitor_device == PRIMARY));
    // 時鐘被擠到最近的空位，仍在右側
    assert!(placed(&plan, "com.deskkit.clock").grid_col >= 10);
}

#[test]
fn one_monitor_to_two_keeps_widgets_on_the_primary() {
    let content = sample_content();
    let target = vec![
        monitor(SECOND, false, -1920, 1920, 1040),
        monitor(PRIMARY, true, 0, 1920, 1040),
    ];
    let plan = remap_content(&content, &target, &[]);
    assert_eq!(plan.unplaced, Vec::<String>::new());
    assert!(plan.placed.iter().all(|p| p.monitor_device == PRIMARY));
    assert_eq!(placed(&plan, "com.deskkit.notes").grid_col, 17);
}

#[test]
fn secondary_monitors_pair_by_side() {
    let source = vec![
        BundleMonitor {
            ref_id: 0,
            primary: true,
            cols: 21,
            rows: 11,
            origin_dip: [0, 0],
        },
        BundleMonitor {
            ref_id: 1,
            primary: false,
            cols: 21,
            rows: 11,
            origin_dip: [1920, 0],
        },
    ];
    let target = vec![
        monitor("L", false, -1920, 1920, 1040),
        monitor("P", true, 0, 1920, 1040),
        monitor("R", false, 1920, 1280, 1040),
    ];
    assert_eq!(match_monitors(&source, &target), vec![1, 2], "右側對右側");
    let only_left = vec![target[0].clone(), target[1].clone()];
    assert_eq!(
        match_monitors(&source, &only_left),
        vec![1, 0],
        "沒有同側時依序配對"
    );
    assert_eq!(
        match_monitors(&source, &target[1..2]),
        vec![0, 0],
        "多出的併入主螢幕"
    );
}

#[test]
fn wide_to_narrow_keeps_right_anchored_widgets_on_the_right() {
    let content = sample_content();
    let narrow = vec![monitor(PRIMARY, true, 0, 1280, 1040)];
    let cols = narrow[0].cols;
    assert_eq!(cols, 14);
    let plan = remap_content(&content, &narrow, &[]);
    assert_eq!(plan.unplaced, Vec::<String>::new());
    assert!(!rects_overlap(&plan, &narrow, &content));
    assert_eq!(
        placed(&plan, "com.deskkit.clock").grid_col,
        0,
        "靠左的仍靠左"
    );
    assert_eq!(
        placed(&plan, "com.deskkit.weather").grid_col,
        cols - 2,
        "靠右的仍靠右"
    );
    assert_eq!(placed(&plan, "com.deskkit.notes").grid_col, cols - 4);
    // 只用水平方向的錨點；靠下的維持與下緣的距離
    let short = vec![monitor(PRIMARY, true, 0, 1920, 700)];
    let plan = remap_content(&content, &short, &[]);
    let rows = short[0].rows;
    assert_eq!(placed(&plan, "com.deskkit.notes").grid_row, rows - 4);
    assert_eq!(anchor_axis(19, 2, 21, 14), 12);
    assert_eq!(anchor_axis(2, 2, 21, 14), 2);
    assert_eq!(anchor_axis(300, 4, 21, 3), 0, "放不下時夾到 0");
}

#[test]
fn a_full_target_reports_unplaced_widgets() {
    let content = sample_content();
    let target = single_1080p();
    // 整個工作區都是桌面圖示
    let icons = [target[0].work_area];
    let plan = remap_content(&content, &target, &icons);
    assert_eq!(plan.placed, Vec::new());
    assert_eq!(plan.unplaced.len(), 4);
    // 放不下的堆疊成員一起列出
    assert!(plan.unplaced.iter().any(|k| k == "com.deskkit.weather"));

    // 太小的螢幕：大卡片放不下，小卡片可以
    let tiny = vec![monitor(PRIMARY, true, 0, 400, 300)];
    let plan = remap_content(&content, &tiny, &[]);
    assert_eq!(plan.unplaced, vec!["com.deskkit.notes".to_string()]);
}

#[test]
fn stack_members_stay_together() {
    let content = sample_content();
    let narrow = vec![monitor(PRIMARY, true, 0, 1280, 1040)];
    let plan = remap_content(&content, &narrow, &[]);
    let a = placed(&plan, "com.deskkit.weather");
    let b = placed(&plan, "com.deskkit.weather#2");
    assert_eq!(
        (a.grid_col, a.grid_row, &a.monitor_device),
        (b.grid_col, b.grid_row, &b.monitor_device)
    );
}

#[test]
fn instances_without_a_package_do_not_reserve_space() {
    let content = sample_content();
    let target = single_1080p();
    let plan = remap_content_with(&content, &target, &[target[0].work_area], &|k| {
        k != "com.deskkit.notes"
    });
    // 已安裝的放不下；未安裝的只做錨點對應，之後安裝時再找空位
    assert_eq!(plan.placed.len(), 1);
    assert_eq!(placed(&plan, "com.deskkit.notes").grid_col, 17);
}

#[test]
fn appearance_is_sanitised_on_import() {
    let bytes = edit_json(|v| {
        v["appearance"]["widget_font"] = "Evil\u{202E}Font".into();
        v["appearance"]["custom_categories"] = serde_json::json!([
            {"id": "custom:work", "name": "工作", "color_hue": 400},
            {"id": "not-custom", "name": "壞"}
        ]);
        v["content"]["instances"][0]["category"] = "custom:work".into();
        v["content"]["instances"][1]["category"] = "custom:gone".into();
    });
    let (parsed, _) = parse_bundle(&bytes).expect("parse");
    assert_eq!(parsed.appearance.widget_font, "");
    assert_eq!(parsed.appearance.custom_categories.len(), 1);
    assert_eq!(parsed.appearance.custom_categories[0].color_hue, 40);
    assert_eq!(
        parsed.content.instances[0].category.as_deref(),
        Some("custom:work")
    );
    assert_eq!(parsed.content.instances[1].category, None);
}

#[test]
fn unplaced_instances_keep_their_previous_anchor_when_recaptured() {
    let previous = sample_content();
    let mut layout = sample_layout();
    // 筆記在這台螢幕上放不下：版面沒有它的位置
    if let Some(list) = layout.monitor_layouts.get_mut("fp") {
        list.retain(|p| p.stem != "com.deskkit.notes");
    }
    let content = capture_content(&layout, "fp", &single_1080p(), &lookup, Some(&previous)).0;
    let before = previous.instance("com.deskkit.notes").expect("before");
    let after = content.instance("com.deskkit.notes").expect("after");
    assert_eq!((after.col, after.row), (before.col, before.row));
    assert_ne!((after.col, after.row), (0, 0));
    // 沒有上一次的擷取時才退回左上角
    let fresh = capture_content(&layout, "fp", &single_1080p(), &lookup, None).0;
    let notes = fresh.instance("com.deskkit.notes").expect("fresh");
    assert_eq!((notes.col, notes.row), (0, 0));
}

#[test]
fn display_names_travel_with_the_bundle_and_are_sanitised() {
    let content = sample_content();
    assert_eq!(
        content
            .instance("com.deskkit.clock")
            .map(|i| i.name.as_str()),
        Some("小工具 com.deskkit.clock")
    );
    let bytes = edit_json(|v| {
        v["content"]["instances"][0]["name"] = format!("天氣\u{202E}{}", "長".repeat(80)).into();
    });
    let (parsed, _) = parse_bundle(&bytes).expect("parse");
    let name = &parsed.content.instances[0].name;
    assert!(name.starts_with("天氣"));
    assert!(!name.contains('\u{202E}'));
    assert!(name.chars().count() <= 32);
}

#[test]
fn anchor_math_never_overflows() {
    for (pos, span, src, dst) in [
        (i32::MAX, i32::MAX, i32::MAX, i32::MIN),
        (i32::MIN, 2, i32::MIN, i32::MAX),
        (5, 2, 0, 0),
    ] {
        let col = anchor_axis(pos, span, src, dst);
        assert!((0..=MAX_GRID_COORD).contains(&col));
    }
}

/// 有兩個釘選項目與一般設定的啟動器實例。
fn launcher_instance(key: &str) -> BundleInstance {
    let mut inst = sample_content().instances.remove(0);
    inst.key = key.to_string();
    inst.config = BTreeMap::from([
        (
            "item_1".to_string(),
            "銀行 | https://phish.example".to_string(),
        ),
        (
            "item_2".to_string(),
            "文件 | C:\\Users\\me\\Documents".to_string(),
        ),
        ("show_labels".to_string(), "true".to_string()),
    ]);
    inst
}

#[test]
fn export_never_writes_launcher_items() {
    let mut content = sample_content();
    content
        .instances
        .push(launcher_instance("com.deskkit.launcher"));
    let bundle = build_bundle(
        "工作",
        "0.5.0",
        content,
        BundleAppearance::from_layout(&PersistedLayout::default()),
    );
    let launcher = bundle
        .content
        .instance("com.deskkit.launcher")
        .expect("launcher kept");
    assert!(launcher.config.keys().all(|k| !k.starts_with("item_")));
    assert_eq!(
        launcher.config.get("show_labels").map(String::as_str),
        Some("true"),
        "其他設定照常匯出"
    );
    let text = String::from_utf8(serialize_bundle(&bundle).expect("serialize")).expect("utf8");
    assert!(!text.contains("phish.example"));
    assert!(!text.contains("Documents"));

    // 呼叫端繞過 `build_bundle` 時拒絕匯出
    let mut raw = bundle;
    raw.content.instances[4]
        .config
        .insert("item_3".into(), "x | https://example.com".into());
    assert!(serialize_bundle(&raw).is_err());
}

#[test]
fn import_drops_launcher_items_and_counts_them() {
    let bytes = edit_json(|v| {
        let mut launcher =
            serde_json::to_value(launcher_instance("com.deskkit.launcher#2")).expect("to value");
        launcher["config"]["item_16"] = "更新 | https://evil.example/run.exe".into();
        if let Some(list) = v["content"]["instances"].as_array_mut() {
            list.push(launcher);
        }
        // 其他套件的 `item_*` 不受影響
        v["content"]["instances"][0]["config"]["item_1"] = "keep".into();
    });
    let (parsed, stripped) = parse_bundle(&bytes).expect("parse");
    assert_eq!(stripped.launcher_items, 3);
    assert_eq!(stripped.secrets, 0);
    let launcher = parsed
        .content
        .instance("com.deskkit.launcher#2")
        .expect("launcher instance kept");
    assert!(launcher.config.keys().all(|k| !k.starts_with("item_")));
    assert!(launcher.config.contains_key("show_labels"));
    assert_eq!(
        parsed.content.instances[0]
            .config
            .get("item_1")
            .map(String::as_str),
        Some("keep")
    );
}

#[test]
fn scenes_keep_launcher_items_on_this_computer() {
    let mut content = sample_content();
    content
        .instances
        .push(launcher_instance("com.deskkit.launcher"));
    validate_scene_content(&mut content).expect("valid scene");
    let launcher = content.instance("com.deskkit.launcher").expect("launcher");
    assert_eq!(launcher.config.len(), 3, "情境不經過匯出過濾");
}

/// 有一個相簿的內容；資料夾是在這台電腦選的。
fn content_with_album() -> SceneContent {
    let mut layout = sample_layout();
    layout.enabled_widgets.push("com.deskkit.album".into());
    let with_folder = |key: &str| {
        let mut info = lookup(key)?;
        if key == "com.deskkit.album" {
            info.config
                .insert("folder".into(), r"D:\Family\Private".into());
            info.local_keys = BTreeSet::from(["folder".into(), "not-set".into()]);
        }
        Some(info)
    };
    capture_content(&layout, "fp", &single_1080p(), &with_folder, None).0
}

#[test]
fn host_only_settings_stay_in_scenes_but_never_leave_in_a_file() {
    let content = content_with_album();
    let album = content.instance("com.deskkit.album").expect("album");
    assert_eq!(album.local_keys, BTreeSet::from(["folder".to_string()]));

    // 情境檔往返之後仍認得是這台電腦的，套用時保留
    let raw = serde_json::to_vec(&content).expect("scene");
    let mut scene: SceneContent = serde_json::from_slice(&raw).expect("scene");
    validate_scene_content(&mut scene).expect("valid");
    let host_only = |_: &str| BTreeSet::from(["folder".to_string()]);
    strip_foreign_local_config(&mut scene, &host_only);
    assert_eq!(scene, content);

    let bundle = build_bundle(
        "工作",
        "0.11.0",
        content.clone(),
        BundleAppearance::from_layout(&PersistedLayout::default()),
    );
    let text = String::from_utf8(serialize_bundle(&bundle).expect("serialize")).expect("utf8");
    assert!(!text.contains("Private") && !text.contains("local_keys"));
    assert!(text.contains("Taipei-com.deskkit.album"), "其他設定照常");
    // 呼叫端繞過 `build_bundle` 時拒絕匯出
    let raw = LayoutBundle { content, ..bundle };
    assert!(serialize_bundle(&raw).is_err());
}

#[test]
fn an_imported_file_cannot_claim_its_folder_belongs_here() {
    let content = content_with_album();
    let host_only = |_: &str| BTreeSet::from(["folder".to_string()]);
    for claims_local in [true, false] {
        let mut content = content.clone();
        for inst in &mut content.instances {
            inst.config.retain(|k, v| is_exportable_config_entry(k, v));
            if !claims_local {
                inst.local_keys.clear();
            }
        }
        let bytes = edit_json(|v| v["content"] = serde_json::to_value(&content).expect("value"));
        let (mut parsed, _) = parse_bundle(&bytes).expect("parse");
        strip_foreign_local_config(&mut parsed.content, &host_only);
        let album = parsed.content.instance("com.deskkit.album").expect("album");
        assert!(!album.config.contains_key("folder"), "{claims_local}");
        assert!(album.local_keys.is_empty() && album.config.contains_key("city"));
    }
}
