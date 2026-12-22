//! 跨模式的行為：設定可見性、模式切換、喚醒頻率、同步與提醒的歸屬。

use deskkit_sdk::notify_stub::{NotifyCall, take_notify_calls};
use deskkit_sdk::{SemanticColor, ThemeMode, WidgetManifest, WidgetSize};

use super::*;
use crate::shared::visible_texts;

const MODES: [&str; 4] = ["calendar", "clock", "countdown", "progress"];
const ALL_SIZES: [WidgetSize; 4] = [
    WidgetSize::Small2x2,
    WidgetSize::Medium4x2,
    WidgetSize::Large4x4,
    WidgetSize::XLarge6x4,
];
/// 2026-12-09（週三，冬月初一）09:00 台北時間。
const TS: u64 = 1_796_778_000_000;
const EVENTS: &str = "calendar_events_state = v1;tz=480;at=1796778000;st=ok;\
marks=20261201:00000000110000000000010;ev=20261209|1400|1530|g|設計評審|3F 會議室;\
ev=20261210|A||i|繳信用卡費|;ev=20261210|1000|1030|m|牙醫回診|;ev=20261222|A||i|冬至|";
const SOURCE: &str = "ics_url = https://example.com/a.ics";

fn widget(config: &str) -> TimeWidget {
    let mut w = TimeWidget::default();
    assert!(w.on_init(config).is_ok());
    let _ = w.on_wakeup(TS);
    w
}

fn push(w: &mut TimeWidget, config: &str) {
    assert!(w.on_config_changed(config).is_ok());
}

fn flat(w: &TimeWidget, size: WidgetSize) -> Vec<deskkit_sdk::FlatUiNode> {
    w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
}

fn texts(w: &TimeWidget, size: WidgetSize) -> Vec<String> {
    visible_texts(&w.on_render(&FrameContext::for_size(size, ThemeMode::Dark, 1.0)))
}

fn has(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|t| t == needle)
}

/// 有來源、已收到行程的行事曆。
fn with_events(extra: &str) -> TimeWidget {
    let mut w = widget(&format!("{SOURCE}\n{extra}"));
    push(&mut w, EVENTS);
    w
}

// ---- Manifest ----

fn manifest() -> WidgetManifest {
    WidgetManifest::from_toml_str(include_str!("../manifest.toml")).expect("manifest")
}

/// 某模式下管理中心會顯示的欄位（所有條件都直接掛在 `mode` 上）。
fn visible_keys(manifest: &WidgetManifest, mode: &str) -> Vec<String> {
    manifest
        .config
        .iter()
        .filter(|f| {
            f.visible_when.as_ref().is_none_or(|w| {
                assert_eq!(w.key, "mode", "{}", f.key);
                w.equals == mode || w.any_of.iter().any(|m| m == mode)
            })
        })
        .map(|f| f.key.clone())
        .collect()
}

#[test]
fn each_mode_shows_only_its_own_settings() {
    let manifest = manifest();
    assert_eq!(
        visible_keys(&manifest, "calendar"),
        [
            "mode",
            "calendar_display_style",
            "calendar_show_lunar",
            "show_events",
            "ics_url",
            "google_client_id",
            "google_client_secret",
            "ms_client_id",
            "start_monday",
        ]
    );
    assert_eq!(
        visible_keys(&manifest, "clock"),
        [
            "mode",
            "clock_display_style",
            "use_24h",
            "show_seconds",
            "clock_show_lunar"
        ]
    );
    assert_eq!(
        visible_keys(&manifest, "countdown"),
        [
            "mode",
            "title",
            "target_date",
            "repeat_yearly",
            "countdown_display_style"
        ]
    );
    assert_eq!(
        visible_keys(&manifest, "progress"),
        [
            "mode",
            "progress_display_style",
            "focus_scope",
            "start_monday"
        ]
    );
}

#[test]
fn credentials_are_internal_and_no_action_row_is_left_in_the_manager() {
    let manifest = manifest();
    let internal: Vec<&str> = manifest
        .config
        .iter()
        .filter(|f| format!("{:?}", f.tier) == "Internal")
        .map(|f| f.key.as_str())
        .collect();
    assert_eq!(
        internal,
        ["google_client_id", "google_client_secret", "ms_client_id"]
    );
    // 帳號與同步動作由設定頁的「帳號」清單取代；其他動作只對應設定
    let account_actions: Vec<&str> = manifest
        .actions
        .iter()
        .filter(|a| a.shown_in_manager())
        .map(|a| a.id.as_str())
        .collect();
    assert_eq!(
        account_actions,
        [
            "sync_calendar",
            "connect_google",
            "disconnect_google",
            "connect_microsoft",
            "disconnect_microsoft"
        ]
    );
}

/// 每個動作只屬於一種模式：對應的設定在該模式才顯示，小工具也只在該模式回應。
#[test]
fn every_action_belongs_to_the_mode_of_the_setting_it_mirrors() {
    let manifest = manifest();
    for (index, action) in manifest.actions.iter().enumerate() {
        // 宿主取第一個 id 相符的動作：id 不可重複
        assert!(manifest.actions[..index].iter().all(|a| a.id != action.id));
        let condition = action.visible_when.as_ref().expect("visible_when");
        assert_eq!(condition.key, "mode", "{}", action.id);
        for mode in MODES {
            let own = condition.equals == mode;
            let what = format!("{mode} {}", action.id);
            // 帳號與同步動作不對應任何設定
            if !action.mirrors_setting.is_empty() {
                let visible = visible_keys(&manifest, mode).contains(&action.mirrors_setting);
                assert_eq!(visible, own, "{what}");
            }
            let handled = widget(&format!("mode = {mode}")).on_action(&action.id);
            assert_eq!(handled, own, "{what}");
        }
    }
    for mode in MODES {
        let style = format!("{mode}_display_style");
        assert!(manifest.actions.iter().any(|a| a.mirrors_setting == style));
    }
}

/// 時間進度與倒數日對同一天說同樣的天數，不論當天幾點。
#[test]
fn progress_and_countdown_agree_on_the_days_left() {
    for hours in [0, 6, 14] {
        let shown = |config: &str| {
            let mut w = widget(config);
            let _ = w.on_wakeup(TS + hours * 3_600_000);
            texts(&w, WidgetSize::Small2x2)
        };
        // 2026-12-09：距離 2027-01-01 有 23 天
        assert!(has(&shown("mode = countdown"), "23"), "+{hours}h");
        assert!(has(&shown("mode = progress"), "還剩 23 天"), "+{hours}h");
    }
}

// ---- 模式切換 ----

#[test]
fn unknown_or_missing_mode_is_calendar_and_partial_pushes_keep_the_mode() {
    assert_eq!(widget("").active.mode(), Mode::Calendar);
    assert_eq!(widget("mode = nope").active.mode(), Mode::Calendar);
    for mode in MODES {
        let mut w = widget(&format!("mode = {mode}"));
        push(&mut w, EVENTS);
        assert_eq!(w.active.mode(), Mode::from_key(mode));
    }
}

#[test]
fn switching_modes_drops_the_previous_state() {
    let mut w = with_events("mode = calendar\ncalendar_display_style = month_grid");
    push(&mut w, "mode = clock\nclock_display_style = world_clock");
    for size in ALL_SIZES {
        let all = texts(&w, size);
        assert!(!has(&all, "設計評審"), "{all:?}");
        assert!(has(&all, "台北"), "{all:?}");
    }
    // 切回行事曆：沒有附上的風格與行程都回到預設
    push(&mut w, "mode = calendar");
    let calendar = texts(&w, WidgetSize::Medium4x2);
    assert!(has(&calendar, "[today] 9") && !has(&calendar, "設計評審"));
    // 切換後第一次喚醒一定重繪
    for mode in MODES {
        push(&mut w, &format!("mode = {mode}"));
        assert!(w.on_wakeup(TS) || mode == "calendar", "{mode}");
    }
}

/// 倒數日的提醒不會留給其他模式；其他模式之間切換不碰通知。
#[test]
fn leaving_countdown_cancels_its_reminder() {
    let _ = take_notify_calls();
    let mut w = widget("mode = countdown\ntarget_date = 2026-12-12");
    assert!(
        take_notify_calls()
            .iter()
            .any(|c| matches!(c, NotifyCall::Schedule { .. }))
    );
    push(&mut w, "mode = clock\ntarget_date = 2026-12-12");
    let _ = w.on_wakeup(TS + 1_000);
    assert_eq!(take_notify_calls(), [NotifyCall::CancelAll]);
    let _ = w.on_wakeup(TS + 2_000);
    push(&mut w, "mode = progress\ntarget_date = 2026-12-12");
    let _ = w.on_wakeup(TS + 3_000);
    assert_eq!(take_notify_calls(), []);
    // 還沒來得及清掉就切回來：交給倒數日自己對齊，只留一則
    push(&mut w, "mode = countdown\ntarget_date = 2026-12-12");
    let _ = w.on_wakeup(TS + 4_000);
    assert!(matches!(
        take_notify_calls().as_slice(),
        [NotifyCall::CancelAll, NotifyCall::Schedule { .. }]
    ));
}

/// 小工具未載入時從倒數日切走：下次載入會清掉宿主保存的提醒。
#[test]
fn mode_changed_while_unloaded_clears_the_saved_reminder_once() {
    let _ = take_notify_calls();
    let mut w = TimeWidget::default();
    w.apply_config("mode = clock", true, || Some("1\n\nsignature".to_string()));
    let _ = w.on_wakeup(TS);
    let _ = w.on_wakeup(TS + 1_000);
    assert_eq!(take_notify_calls(), [NotifyCall::CancelAll]);
    let mut clean = TimeWidget::default();
    clean.apply_config("mode = clock", true, || Some(String::new()));
    let _ = clean.on_wakeup(TS);
    assert_eq!(take_notify_calls(), []);
}

// ---- 喚醒 ----

#[test]
fn only_a_ticking_clock_wakes_every_second() {
    let next = |config: &str| widget(config).active.next_wakeup(TS + 1);
    for config in [
        "mode = clock\nshow_seconds = true",
        "mode = clock\nclock_display_style = analog_full",
        "mode = clock\nclock_display_style = analog_hands",
    ] {
        assert_eq!(next(config), None, "{config}");
    }
    for config in [
        "mode = clock",
        // 其他模式不受時鐘設定影響
        "mode = calendar\nshow_seconds = true\nclock_display_style = analog_full",
        "mode = countdown\nshow_seconds = true",
        "mode = progress\nshow_seconds = true",
    ] {
        assert_eq!(next(config), Some(TS + 60_000), "{config}");
    }
    let mut w = widget("mode = clock\nshow_seconds = true");
    push(&mut w, "mode = calendar\nshow_seconds = true");
    assert_eq!(w.active.next_wakeup(TS), Some(TS + 60_000));
}

// ---- 同步 ----

#[test]
fn an_account_linked_without_any_setting_is_a_source_too() {
    let mut c = Calendar::default();
    // 載入：設定裡沒有來源，宿主告知已有連結的帳號
    assert!(c.configure(
        "ics_url = \ngoogle_client_id = \ncalendar_account_state = v1;g=connected;m=none"
    ));
    assert!(!c.sync_due(TS));
    assert!(c.sync_due(TS + 15 * 60_000));
    // 登入中、失效都還算有連結；中斷連結後不再同步
    assert!(!c.configure("calendar_account_state = v1;g=error;m=pending;at=1;msg=x"));
    c.mark_synced(TS);
    assert!(c.sync_due(TS + 15 * 60_000));
    assert!(!c.configure("calendar_account_state = v1;g=none;m=none"));
    assert!(!c.sync_due(TS + 60 * 60_000));
}

#[test]
fn sync_is_requested_only_with_a_source_and_when_it_changes() {
    let mut c = Calendar::default();
    assert!(!c.configure("ics_url = \ngoogle_client_id = "));
    assert!(!c.sync_due(TS) && !c.sync_due(TS + 3_600_000));
    assert!(c.configure(SOURCE));
    assert!(!c.configure(SOURCE));
    // 宿主回寫同步結果不會觸發另一次同步，也不會誤判來源被移除
    assert!(!c.configure(EVENTS));
    assert!(!c.sync_due(TS));
    assert!(!c.sync_due(TS + 14 * 60_000));
    assert!(c.sync_due(TS + 15 * 60_000));
    assert!(!c.configure("show_events = false"));
    assert!(!c.sync_due(TS + 3_600_000));
    assert!(c.configure("show_events = true"));
    // 移除來源：同步一次讓宿主清掉舊行程，之後不再打擾
    assert!(c.configure("ics_url = "));
    assert!(!c.sync_due(TS + 7_200_000));
}

#[test]
fn calendar_actions_are_ignored_outside_calendar_mode() {
    for mode in ["clock", "countdown", "progress"] {
        let mut w = widget(&format!("mode = {mode}"));
        for action in ["sync_calendar", "connect_google", "disconnect_microsoft"] {
            assert!(!w.on_action(action), "{mode} {action}");
        }
        assert!(w.on_action(&format!("cycle_{mode}_style")), "{mode}");
    }
    assert!(!widget("").on_action("connect_yahoo"));
}

// ---- 行事曆 ----

/// 尚未連結任何來源：日期與月曆都是真的，只有行程區說明；能不能登入由宿主告知。
#[test]
fn unlinked_calendar_keeps_the_real_month_and_asks_to_sign_in_once() {
    let cases = [
        (
            "\ncalendar_sign_in_state = available",
            "請登入帳號",
            "尚未連結行事曆",
        ),
        (
            "\ncalendar_sign_in_state = none",
            "尚未連結行事曆",
            "請登入帳號",
        ),
        // 宿主沒說時不提示登入
        ("", "尚未連結行事曆", "請登入帳號"),
    ];
    for (style, (host, shown, other)) in ["apple_split", "month_grid", "lunar_focus"]
        .into_iter()
        .flat_map(|style| cases.map(|case| (style, case)))
    {
        let mut w = widget(&format!("calendar_display_style = {style}{host}"));
        // 舊宿主仍可能回覆「沒有來源」
        push(&mut w, "calendar_events_state = v1;tz=480;st=none");
        for size in ALL_SIZES {
            let all = texts(&w, size);
            let label = format!("{style} {size:?}: {all:?}");
            // 整月月曆與 2×2／4×2 農曆卡沒有行程區
            let has_events = style == "apple_split"
                || (style == "lunar_focus" && size.dip_dimensions().1 > 200.0);
            let asked = all.iter().filter(|t| *t == shown).count();
            assert_eq!(asked, usize::from(has_events), "{label}");
            assert!(!has(&all, other), "{label}");
            assert!(all.join("|").contains('9'), "{label}");
            assert!(!all.iter().any(|t| t.starts_with("[dot]")), "{label}");
        }
        for size in [WidgetSize::Large4x4, WidgetSize::XLarge6x4] {
            assert!(has(&texts(&w, size), "[today] 9"), "{style} {size:?}");
        }
        // 關掉行程或連結來源後不再出現
        for config in ["show_events = false", SOURCE] {
            let mut w = widget(&format!("calendar_display_style = {style}{host}"));
            push(&mut w, config);
            for size in ALL_SIZES {
                assert!(!has(&texts(&w, size), shown), "{style} {config}");
            }
        }
    }
}

#[test]
fn medium_shows_near_events_or_the_month() {
    let medium = texts(&with_events(""), WidgetSize::Medium4x2);
    for expected in [
        "設計評審",
        "14:00–15:30 · 3F 會議室",
        "明天",
        "明天 10:00–10:30",
        "十二月",
        "冬月初一",
    ] {
        assert!(has(&medium, expected), "{expected}: {medium:?}");
    }
    assert!(!has(&medium, "冬至") && !has(&medium, "[today] 9"));
    let grid = with_events("calendar_display_style = month_grid");
    assert!(has(&texts(&grid, WidgetSize::Medium4x2), "[today] 9"));
    // 最近的行程在兩週後：維持月曆
    let mut far = widget(SOURCE);
    push(
        &mut far,
        "calendar_events_state = v1;tz=480;st=ok;marks=20261201:0;ev=20261222|A||i|冬至|",
    );
    let far = texts(&far, WidgetSize::Medium4x2);
    assert!(has(&far, "[today] 9") && !has(&far, "冬至"));
}

#[test]
fn large_sizes_list_upcoming_events_and_mark_days() {
    let w = with_events("");
    let large = texts(&w, WidgetSize::Large4x4);
    assert!(has(&large, "設計評審") && has(&large, "繳信用卡費"));
    assert!(!has(&large, "牙醫回診"));
    for day in ["[dot] 10", "[dot] 22", "[today] 9", "[center] 11"] {
        assert!(has(&large, day), "{day}");
    }
    let xl = texts(&w, WidgetSize::XLarge6x4);
    for title in ["設計評審", "繳信用卡費", "牙醫回診", "冬至", "一月"] {
        assert!(has(&xl, title), "{title}");
    }
    let mut off = with_events("");
    push(&mut off, "show_events = false");
    for size in ALL_SIZES {
        let all = texts(&off, size);
        assert!(!has(&all, "設計評審"));
        assert!(!all.iter().any(|t| t.starts_with("[dot]")));
    }
}

/// 標題列與行程列只佔內容高度，剩餘高度留給月曆。
#[test]
fn rows_inside_a_column_never_stretch() {
    for mode in MODES {
        let mut w = widget(&format!("mode = {mode}"));
        push(&mut w, EVENTS);
        for size in ALL_SIZES {
            let nodes = flat(&w, size);
            let is_column = |id: Option<u32>| {
                nodes
                    .iter()
                    .any(|n| Some(n.id) == id && matches!(n.kind, FlatNodeKind::VStack))
            };
            assert!(
                nodes
                    .iter()
                    .filter(|n| matches!(n.kind, FlatNodeKind::HStack | FlatNodeKind::VStack))
                    .filter(|n| is_column(n.parent))
                    .all(|n| n.style.flex_grow.abs() < f32::EPSILON),
                "{mode} {size:?}"
            );
        }
    }
}

/// 每個月格只列當月日期；前後月份留白，6×4 兩個月固定六週；週末為次要色。
#[test]
fn month_grids_hold_only_their_own_days() {
    for (config, weekend) in [
        ("start_monday = false", [0_usize, 6]),
        ("start_monday = true", [5, 6]),
    ] {
        for style in ["apple_split", "month_grid", "lunar_focus"] {
            let w = widget(&format!("{config}\ncalendar_display_style = {style}"));
            for size in ALL_SIZES {
                let nodes = flat(&w, size);
                let grids: Vec<u32> = nodes
                    .iter()
                    .filter(|n| matches!(n.kind, FlatNodeKind::Grid { columns: 7 }))
                    .map(|n| n.id)
                    .collect();
                for grid in &grids {
                    let cells: Vec<(&str, SemanticColor)> = nodes
                        .iter()
                        .filter(|n| n.parent == Some(*grid))
                        .filter_map(|n| match &n.kind {
                            FlatNodeKind::Text { content, color, .. } => {
                                Some((content.as_str(), *color))
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(cells.len() % 7, 0);
                    if grids.len() == 2 {
                        assert_eq!(cells.len(), 49);
                    }
                    let mut expected_day = 1;
                    for (index, (content, color)) in cells.iter().enumerate().skip(7) {
                        let Some(day) = content
                            .split_once(' ')
                            .and_then(|(_, d)| d.parse::<u32>().ok())
                        else {
                            continue;
                        };
                        assert_eq!(day, expected_day);
                        expected_day += 1;
                        let expected = if content.starts_with("[today]") {
                            SemanticColor::Danger
                        } else if weekend.contains(&(index % 7)) {
                            SemanticColor::Secondary
                        } else {
                            SemanticColor::Primary
                        };
                        assert_eq!(*color, expected, "{config} {style} {size:?} {content}");
                    }
                    assert_eq!(expected_day, 32);
                }
            }
        }
    }
}

#[test]
fn connected_calendar_explains_an_empty_agenda() {
    let status = |wire: &str| {
        let mut w = widget(SOURCE);
        push(&mut w, wire);
        texts(&w, WidgetSize::Large4x4)
    };
    assert!(has(
        &status("calendar_events_state = v1;tz=480;st=ok"),
        "沒有行程"
    ));
    assert!(has(
        &status("calendar_events_state = v1;tz=480;st=err"),
        "無法更新行程"
    ));
    assert!(has(
        &status("calendar_events_state = v1;st=ok\ncalendar_account_state = v1;g=error;m=none"),
        "帳號需要重新連結"
    ));
}

#[test]
fn status_message_is_transient_and_events_expire() {
    let mut w = with_events("");
    push(
        &mut w,
        "calendar_account_state = v1;g=pending;m=none;at=1796778000;msg=請在瀏覽器完成 Google 授權",
    );
    for size in &ALL_SIZES[1..] {
        let all = texts(&w, *size).join("");
        assert!(all.contains("請在瀏覽器完成"), "{size:?}: {all}");
        assert!(!all.contains("設計評審"), "{size:?}: {all}");
    }
    assert!(w.on_wakeup(TS + 60_000));
    assert!(!w.on_wakeup(TS + 120_000));
    assert!(w.on_wakeup(TS + 180_000));
    assert!(has(&texts(&w, WidgetSize::XLarge6x4), "設計評審"));
    assert!(!w.on_wakeup(TS + 240_000));
    // 15:30 後設計評審已結束
    assert!(w.on_wakeup(TS + 6 * 3_600_000 + 30 * 60_000));
    assert!(!has(&texts(&w, WidgetSize::XLarge6x4), "設計評審"));
}

#[test]
fn event_time_zone_is_used_only_until_the_host_provides_one() {
    // 2026-12-09 01:00 UTC：在 UTC-8 仍是 12 月 8 日
    let west = "calendar_events_state = v1;tz=-480;st=ok;marks=20261201:0";
    let mut old_host = widget("");
    push(&mut old_host, west);
    assert!(has(&texts(&old_host, WidgetSize::Small2x2), "8"));
    let mut new_host = widget("host_tz_offset_min = 480");
    push(&mut new_host, west);
    assert!(has(&texts(&new_host, WidgetSize::Small2x2), "9"));
}

#[test]
fn long_titles_are_cut_to_the_layout_budget() {
    let long = "非常".repeat(30);
    let mut w = widget(SOURCE);
    push(
        &mut w,
        &format!("calendar_events_state = v1;tz=480;st=ok;ev=20261209|1400|1530|g|{long}|{long}"),
    );
    for size in ALL_SIZES {
        let all = texts(&w, size);
        let title = all.iter().find(|t| t.starts_with("非常"));
        assert!(title.is_some_and(|t| t.ends_with('…')), "{size:?}");
        assert!(!has(&all, &long));
    }
    // 切換卡片風格不影響行程資料
    assert!(w.on_action("cycle_calendar_style"));
    assert!(w.on_wakeup(TS + 86_400_000));
}

/// 橫跨六週的月份：小尺寸月曆省略標題列，讓最後一週留在內容區內；五週的月份保留標題。
#[test]
fn compact_month_drops_its_title_only_for_six_week_months() {
    let mut w = widget("calendar_display_style = month_grid");
    for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
        assert!(has(&texts(&w, size), "十二月"), "{size:?}");
    }
    // 2027-01 由週五開始，週日為首日時需要六週
    let _ = w.on_wakeup(TS + 25 * 86_400_000);
    for size in [WidgetSize::Small2x2, WidgetSize::Medium4x2] {
        let shown = texts(&w, size);
        assert!(!has(&shown, "一月"), "{size:?}");
        assert!(has(&shown, "[center] 31"), "{size:?}: {shown:?}");
    }
    assert!(has(&texts(&w, WidgetSize::Large4x4), "一月"));
}
