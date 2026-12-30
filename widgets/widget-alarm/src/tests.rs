//! 清單、編輯、響鈴與排程的測試。通知一律是替身（`notify_stub`），不出聲。

use std::collections::BTreeMap;

use deskkit_render::{ApproxTextMeasurer, DrawPrimitive, PrimitiveKind, compute_layout_flat};
use deskkit_sdk::notify_stub::{NotifyCall, pending_notification_ids, take_notify_calls};
use deskkit_sdk::{FrameContext, ThemeMode, Widget, WidgetManifest, WidgetSize};

use crate::AlarmWidget;
use crate::list::{self, View};
use crate::model::{Alarm, Book, EVERY_DAY, MAX_ALARMS, Note, WEEKEND, WORKDAYS, Zone};

const HOUR: u64 = 3_600_000;
const MIN: u64 = 60_000;
/// 2026-12-10（週四）00:00 UTC+8。
const THU: u64 = 1_796_832_000_000;
const TAIPEI: Zone = Zone {
    offset: 480,
    next: None,
};

fn widget(alarms: &str) -> AlarmWidget {
    let _ = take_notify_calls();
    deskkit_sdk::host_cancel_all_notifications();
    let _ = take_notify_calls();
    let mut w = AlarmWidget::default();
    w.on_init("host_tz_offset_min=480").expect("init");
    w.book = Book::with_alarms(crate::model::parse_alarms(alarms));
    w
}

/// 鍵的動作與它的位置（x、y、寬、高）。
type Spot = (&'static str, [f32; 4]);

fn scheduled() -> Vec<(String, u64, String, String)> {
    take_notify_calls()
        .into_iter()
        .filter_map(|c| match c {
            NotifyCall::Schedule {
                id,
                at_ms,
                notification,
            } => Some((id, at_ms, notification.title, notification.body)),
            _ => None,
        })
        .collect()
}

fn events(w: &mut AlarmWidget, wire: &str, now: u64) {
    w.on_config_changed(&format!("notify_events={wire}"))
        .expect("config");
    w.on_wakeup(now);
}

#[test]
fn daily_alarms_are_planned_ahead_and_keep_ringing_day_after_day() {
    let mut w = widget("1;7;30;127;1;起床");
    w.on_wakeup(THU + 23 * HOUR);
    let plan = scheduled();
    assert_eq!(plan.len(), 8);
    assert_eq!(plan[0].1, THU + 31 * HOUR + 30 * MIN);
    assert_eq!(plan[0].2, "鬧鐘 07:30");
    assert_eq!(plan[0].3, "起床");
    // 連續三天：每次響完都補上後面的一天（卡片沒有顯示也一樣，由宿主喚醒）
    for (seq, (id, at, ..)) in plan.iter().take(3).enumerate() {
        let seq = seq * 2 + 1;
        events(&mut w, &format!("{seq};{id};fired;{at}"), *at);
        assert!(w.book.ringing().is_some());
        events(
            &mut w,
            &format!("{};{id};dismissed;{at}", seq + 1),
            at + MIN,
        );
        assert!(w.book.ringing().is_none());
        assert_eq!(
            pending_notification_ids().len(),
            8 + usize::from(seq > 0) * (seq / 2 + 1)
        );
    }
    assert!(w.book.alarms()[0].on, "重複的鬧鐘維持開啟");
}

#[test]
fn a_one_time_alarm_turns_itself_off_after_ringing() {
    let mut w = widget("1;9;0;0;1;");
    w.on_wakeup(THU);
    let plan = scheduled();
    assert_eq!(plan.len(), 1);
    assert_eq!(plan[0].3, "時間到了");
    let (id, at) = (&plan[0].0, plan[0].1);
    events(
        &mut w,
        &format!("1;{id};late;{at}|2;{id};dismissed;{at}"),
        at + MIN,
    );
    assert!(!w.book.alarms()[0].on);
    assert_eq!(scheduled(), Vec::new());
}

#[test]
fn the_same_result_is_only_counted_once() {
    let mut w = widget("1;9;0;0;1;");
    w.on_wakeup(THU);
    let plan = scheduled();
    let wire = format!("5;{};dropped;{}", plan[0].0, plan[0].1);
    events(&mut w, &wire, THU + 10 * HOUR);
    assert_eq!(w.book.missed_count(), 1);
    assert!(w.on_action("toggle:1"), "按該列的鍵清掉標示");
    assert_eq!(w.book.missed_count(), 0);
    events(&mut w, &wire, THU + 10 * HOUR + MIN);
    assert_eq!(w.book.missed_count(), 0);
}

#[test]
fn snoozing_from_the_card_and_from_the_notification() {
    let mut w = widget("1;7;30;31;1;起床");
    w.on_config_changed("snooze_minutes=5").expect("config");
    w.on_wakeup(THU);
    let plan = scheduled();
    let (id, at) = (plan[0].0.clone(), plan[0].1);
    events(&mut w, &format!("1;{id};fired;{at}"), at);
    let _ = take_notify_calls();
    // 卡片上：取消宿主的通知，5 分鐘後用新的 id 再響
    assert!(w.on_action("snooze"));
    let calls = take_notify_calls();
    assert_eq!(calls, [NotifyCall::Cancel(id.clone())]);
    w.on_wakeup(at + 20_000);
    let again = scheduled();
    assert_eq!(
        (again[0].0.clone(), again[0].1),
        (format!("{id}s"), at + 20_000 + 5 * MIN)
    );
    assert_eq!(w.book.snoozed_until(1), Some(at + 20_000 + 5 * MIN));
    // 宿主把取消記成「已關閉」：不影響稍後提醒
    events(&mut w, &format!("2;{id};dismissed;{at}"), at + 21_000);
    assert!(w.book.snoozed_until(1).is_some());
    // 通知上按「稍後提醒」：宿主改同一個排程的時間，小工具只跟上
    let second = again[0].1;
    events(
        &mut w,
        &format!(
            "3;{id}s;fired;{second}|4;{id}s;snoozed;{}",
            second + 5 * MIN
        ),
        second + 1_000,
    );
    assert!(w.book.ringing().is_none());
    assert_eq!(w.book.snoozed_until(1), Some(second + 5 * MIN));
    // 關掉鬧鐘也取消稍後提醒
    assert!(w.on_action("toggle:1"));
    w.on_wakeup(second + 2_000);
    assert!(take_notify_calls().contains(&NotifyCall::Cancel(format!("{id}s"))));
}

#[test]
fn an_alarm_without_any_report_counts_as_missed() {
    let mut w = widget("1;7;30;127;1;");
    w.on_wakeup(THU);
    let at = THU + 7 * HOUR + 30 * MIN;
    w.on_wakeup(at + 5 * MIN);
    assert_eq!(w.book.missed_count(), 0, "宿主可能晚一點才響");
    w.on_wakeup(at + 6 * MIN);
    assert_eq!(w.book.note(1), Some((Note::Missed, at)));
    // 下一次正常響過就清掉
    let next = w.book.clone().replan(at + 6 * MIN, TAIPEI).schedule[0].clone();
    events(&mut w, &format!("1;{};fired;{}", next.id, next.at), next.at);
    assert_eq!(w.book.note(1), None);
}

#[test]
fn unanswered_alarms_are_marked_and_saved() {
    let mut w = widget("1;7;30;127;1;起床");
    w.on_wakeup(THU);
    let plan = scheduled();
    let (id, at) = (&plan[0].0, plan[0].1);
    events(
        &mut w,
        &format!("1;{id};fired;{at}|2;{id};unanswered;{at}"),
        at + 5 * MIN,
    );
    assert_eq!(w.book.note(1), Some((Note::Unanswered, at)));
    let again = Book::load(&w.book.alarms_text(), &w.book.state_text());
    assert_eq!(again, w.book, "重新啟動後狀態都在");
}

#[test]
fn alarms_held_back_by_a_game_are_marked_and_saved() {
    let mut w = widget("1;7;30;0;1;起床|2;8;0;127;1;");
    w.on_wakeup(THU);
    let plan = scheduled();
    let (id, at) = (&plan[0].0, plan[0].1);
    events(&mut w, &format!("1;{id};in-game;{at}"), at);
    assert_eq!(w.book.note(1), Some((Note::InGame, at)));
    assert_eq!(w.book.missed_count(), 1);
    assert!(w.book.ringing().is_none());
    let once = w.book.get(1).expect("alarm");
    assert!(!once.on, "只響一次的不會再補響");
    let again = Book::load(&w.book.alarms_text(), &w.book.state_text());
    assert_eq!(again, w.book, "重新啟動後標示還在");
}

/// 睡眠中錯過的寫出原因，剛啟動時不猜；點一下標示就清掉。
#[test]
fn a_missed_alarm_says_why_when_known_and_a_tap_clears_it() {
    let at = THU + 7 * HOUR + 30 * MIN;
    let mut w = widget("1;7;30;127;1;起床");
    w.on_wakeup(THU);
    let (id, ..) = scheduled()[0].clone();
    // 通知被關閉：準時回報，沒有隔很久
    let mut blocked = widget("1;7;30;127;1;起床");
    blocked.on_wakeup(THU);
    blocked.on_wakeup(at - MIN);
    events(&mut blocked, &format!("1;{id};dropped;{at}"), at + 1_000);
    assert_eq!(blocked.book.note(1), Some((Note::Missed, at)));
    // 睡到九點才醒
    events(&mut w, &format!("1;{id};dropped;{at}"), THU + 9 * HOUR);
    assert_eq!(w.book.note(1), Some((Note::Asleep, at)));
    let again = Book::load(&w.book.alarms_text(), &w.book.state_text());
    assert_eq!(again, w.book);
    for size in WidgetSize::ALL {
        let text = text_of(&w, size).replace("\n[center]", "");
        assert!(text.contains("睡眠中沒響"), "{size:?}: {text}");
        assert!(buttons(&w, size).contains_key("seen:1"), "{size:?}");
    }
    assert!(w.on_action("seen:1"));
    assert_eq!(w.book.missed_count(), 0);
    // 沒有執行時錯過的：不知道原因
    let mut fresh = widget("");
    fresh.book = Book::load("1;7;30;127;1;", &format!("plan={id};{at};{at};0;1"));
    fresh.on_wakeup(THU + 9 * HOUR);
    assert_eq!(fresh.book.note(1), Some((Note::Missed, at)));
}

#[test]
fn alarms_in_the_same_minute_ring_together() {
    let mut w = widget("1;7;30;127;1;起床|2;7;30;0;1;吃藥|3;8;0;0;1;");
    w.on_wakeup(THU);
    let plan = scheduled();
    assert_eq!(plan[0].3, "起床、吃藥");
    assert_eq!(plan[1].1, THU + 8 * HOUR);
    assert_eq!(plan.len(), 8);
    // 刪掉其中一個：同一次響鈴改成只剩另一個
    w.on_action("edit:1");
    w.on_action("delete");
    assert!(w.book.get(1).is_some(), "要按兩次");
    w.on_action("delete");
    w.on_wakeup(THU + 1);
    assert_eq!(scheduled()[0].3, "吃藥");
}

#[test]
fn the_delete_key_disarms_after_three_seconds() {
    let mut w = widget("1;7;30;127;1;");
    w.on_wakeup(THU);
    w.on_action("edit:1");
    w.on_action("delete");
    w.on_wakeup(THU + 100);
    assert!(w.armed.is_some());
    assert!(w.on_wakeup(THU + 3_200));
    assert!(w.armed.is_none());
    w.on_action("delete");
    assert!(w.book.get(1).is_some());
}

#[test]
fn changing_the_time_zone_moves_every_ring() {
    let mut w = widget("1;7;30;0;1;");
    w.on_wakeup(THU);
    assert_eq!(scheduled()[0].1, THU + 7 * HOUR + 30 * MIN);
    w.on_config_changed("host_tz_offset_min=540")
        .expect("config");
    w.on_wakeup(THU + 1);
    // 東京比台北早一小時
    assert_eq!(scheduled()[0].1, THU + 6 * HOUR + 30 * MIN);
}

#[test]
fn daylight_saving_changes_are_planned_in_advance() {
    // 中歐 2027-03-28 01:00 UTC：+60 → +120；02:30 不存在
    let spring = 1_806_195_600_000;
    let zone = Zone {
        offset: 60,
        next: Some((spring, 120)),
    };
    let day = zone.local(spring).epoch_day;
    assert_eq!(zone.at(day, 1, 30), spring - 30 * MIN);
    assert_eq!(zone.at(day, 2, 30), spring, "時鐘往前撥的那一刻就響");
    assert_eq!(zone.at(day, 7, 30), spring + 4 * HOUR + 30 * MIN);
    // 2027-10-31 01:00 UTC：+120 → +60；02:30 有兩次，只響第一次
    let autumn = 1_824_944_400_000;
    let zone = Zone {
        offset: 120,
        next: Some((autumn, 60)),
    };
    let day = zone.local(autumn).epoch_day;
    let first = zone.at(day, 2, 30);
    assert_eq!(first, autumn - 30 * MIN);
    assert_eq!(zone.at(day, 3, 30), autumn + 90 * MIN);
    // 第一次響過、時差已換成新的：同一天不再響第二次
    let mut book = Book::load("1;2;30;127;1;", &format!("rang=1;{first}"));
    let after = Zone {
        offset: 60,
        next: None,
    };
    let plan = book.replan(autumn + MIN, after).schedule;
    assert_eq!(plan[0].at, after.at(day + 1, 2, 30));
}

#[test]
fn the_dialog_adds_and_edits() {
    let mut w = widget("");
    w.on_wakeup(THU);
    assert!(w.on_action_with_payload("add_alarm", Some("下午 7:32 吃藥")));
    let a = w.book.alarms()[0].clone();
    assert_eq!(
        (a.hour, a.minute, a.label.as_str(), a.on),
        (19, 32, "吃藥", true)
    );
    assert!(!w.on_action_with_payload("add_alarm", Some("abc")));
    assert!(!w.on_action("add_alarm"), "沒有文字時不新增");
    assert!(w.on_action("edit_next"));
    assert!(w.on_action_with_payload("edit_time", Some("7:30")));
    let a = &w.book.alarms()[0];
    assert_eq!((a.hour, a.minute, a.label.as_str()), (7, 30, ""));
    for _ in 1..MAX_ALARMS {
        w.on_action("add");
        w.on_action("done");
    }
    assert_eq!(w.book.alarms().len(), MAX_ALARMS);
    w.on_action_with_payload("add_alarm", Some("8:00"));
    assert_eq!(w.book.alarms().len(), MAX_ALARMS);
    assert!(w.flash.is_some_and(|f| f.value.0.contains("最多 8 個")));
    assert!(w.on_action("disable_all"));
    assert!(w.book.alarms().iter().all(|a| !a.on));
}

#[test]
fn the_card_edits_time_and_days() {
    let mut w = widget("1;23;55;0;1;");
    w.on_wakeup(THU);
    w.on_action("edit:1");
    w.on_action("hour_inc");
    w.on_action("min_inc");
    let get = |w: &AlarmWidget| w.book.get(1).cloned().expect("alarm");
    assert_eq!((get(&w).hour, get(&w).minute), (0, 0), "循環且不進位");
    w.on_action("hour_dec");
    w.on_action("min_dec");
    assert_eq!((get(&w).hour, get(&w).minute), (23, 55));
    for expected in [EVERY_DAY, WORKDAYS, WEEKEND, 0] {
        w.on_action("repeat");
        assert_eq!(get(&w).days, expected);
    }
    w.on_action("day:0");
    w.on_action("day:2");
    assert_eq!(get(&w).repeat_text(), "週一三");
    w.on_action("done");
    assert!(w.editing.is_none());
}

#[test]
fn it_wakes_at_most_once_a_minute_and_stays_quiet_when_nothing_changed() {
    let mut w = widget("1;7;30;127;1;");
    assert!(w.on_wakeup(THU));
    w.on_wakeup(THU + 1_000);
    assert!(!w.on_wakeup(THU + 2_000));
    assert!(!w.on_wakeup(THU + 59_000));
    assert!(w.on_wakeup(THU + 60_000), "剩餘時間換了一分鐘");
    let mut empty = widget("");
    empty.on_wakeup(THU);
    assert!(!empty.on_wakeup(THU + 60_000));
}

#[test]
fn the_hint_about_sleep_is_shown_once() {
    let mut w = widget("");
    w.book = Book::default();
    w.on_wakeup(THU);
    w.on_action("add");
    w.on_wakeup(THU + 1);
    assert!(w.flash.is_none(), "編輯中先不顯示");
    w.on_action("done");
    w.on_wakeup(THU + 2);
    assert!(text_of(&w, WidgetSize::Medium4x2).contains("電腦睡眠或關機時不會響"));
    w.on_wakeup(THU + 61_000);
    assert!(!text_of(&w, WidgetSize::Medium4x2).contains("不會響"));
    w.on_wakeup(THU + 62_000);
    assert!(w.flash.is_none());
}

fn text_of(w: &AlarmWidget, size: WidgetSize) -> String {
    let texts: Vec<String> = layout(w, size)
        .into_iter()
        .filter_map(|p| match p.kind {
            PrimitiveKind::Text { content, .. } => Some(content),
            _ => None,
        })
        .collect();
    texts.join("\n")
}

fn layout(w: &AlarmWidget, size: WidgetSize) -> Vec<DrawPrimitive> {
    let (width, height) = size.dip_dimensions();
    let nodes = w.on_render_flat(&FrameContext {
        size,
        width_dip: width,
        height_dip: height,
        dpi_scale: 1.0,
        theme: ThemeMode::Dark,
        accent_rgba: 0x0A84_FFFF,
        timestamp_ms: w.now,
    });
    assert!(nodes.len() < 480, "{size:?}: {} 個節點", nodes.len());
    compute_layout_flat(&nodes, width, height, &ApproxTextMeasurer).expect("layout")
}

type Rects = BTreeMap<String, [f32; 4]>;

/// 按鈕的矩形（內容座標）。
fn buttons(w: &AlarmWidget, size: WidgetSize) -> Rects {
    let slim = matches!(size, WidgetSize::Narrow1x2 | WidgetSize::Short2x1);
    let pad = if slim { 10.0 } else { 16.0 };
    layout(w, size)
        .into_iter()
        .filter_map(|p| match p.kind {
            PrimitiveKind::Button { action_id, .. } => {
                Some((action_id, [p.x - pad, p.y - pad, p.width, p.height]))
            }
            _ => None,
        })
        .collect()
}

const EIGHT: &str = "1;6;0;96;1;晨跑|2;7;30;31;1;起床|3;9;0;0;0;|4;12;30;127;1;吃藥|5;18;0;31;1;下班|\
                     6;22;30;127;1;一二三四五六七八九十一二|7;23;30;21;0;關燈|8;23;45;0;1;倒垃圾";

fn staged(scene: &str) -> AlarmWidget {
    let mut w = widget("");
    w.on_config_changed(&format!("alarm_preview_state={scene}"))
        .expect("config");
    w.on_wakeup(THU + 23 * HOUR + 18 * MIN);
    w
}

fn close(a: [f32; 4], b: [f32; 4], by: f32) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() <= by)
}

#[test]
fn fixed_controls_do_not_move() {
    let all_off = EIGHT.replace(";1;", ";0;");
    let one = "2;7;30;31;1;起床";
    let lists = [
        String::new(),
        one.to_string(),
        EIGHT.to_string(),
        all_off,
        format!("{EIGHT}@missed=2"),
        format!("{EIGHT}@game=2"),
        format!("{EIGHT}@snooze=2"),
        format!("{EIGHT}@unanswered=6"),
    ];
    // 每一個清單都有的鍵與它的位置（設計簡報 §C.3、§0.9）
    let want: [(WidgetSize, &[Spot]); 7] = [
        (
            WidgetSize::Narrow1x2,
            &[("toggle_next", [0.0, 110.0, 52.0, 30.0])],
        ),
        (
            WidgetSize::Short2x1,
            &[("toggle_next", [110.0, 11.0, 30.0, 30.0])],
        ),
        (
            WidgetSize::Small2x2,
            &[
                ("add", [100.0, 0.0, 28.0, 28.0]),
                ("toggle_next", [0.0, 98.0, 34.0, 30.0]),
                ("view_next", [56.0, 98.0, 38.0, 30.0]),
                ("edit_shown", [98.0, 98.0, 30.0, 30.0]),
            ],
        ),
        (
            WidgetSize::Medium4x2,
            &[
                ("page_cycle", [240.0, 0.0, 28.0, 28.0]),
                ("add", [276.0, 0.0, 28.0, 28.0]),
                ("toggle:2", [222.0, 34.0, 34.0, 28.0]),
            ],
        ),
        (
            WidgetSize::Tall2x4,
            &[
                ("add", [100.0, 0.0, 28.0, 28.0]),
                ("page_prev", [0.0, 274.0, 30.0, 30.0]),
                ("page_next", [98.0, 274.0, 30.0, 30.0]),
            ],
        ),
        (
            WidgetSize::Large4x4,
            &[
                ("add", [276.0, 0.0, 28.0, 28.0]),
                ("page_prev", [244.0, 276.0, 28.0, 28.0]),
                ("page_next", [276.0, 276.0, 28.0, 28.0]),
            ],
        ),
        (
            WidgetSize::XLarge6x4,
            &[
                ("add", [452.0, 0.0, 28.0, 28.0]),
                ("page_prev", [420.0, 276.0, 28.0, 28.0]),
                ("page_next", [452.0, 276.0, 28.0, 28.0]),
            ],
        ),
    ];
    for hours in ["true", "false"] {
        for (size, controls) in want {
            for scene in &lists {
                let mut w = staged(scene);
                w.on_config_changed(&format!("use_24h={hours}"))
                    .expect("config");
                let got = buttons(&w, size);
                for (action, rect) in controls {
                    // 還沒有鬧鐘的 2×2：沒有作用的鍵不出現
                    if size == WidgetSize::Small2x2 && scene.is_empty() && *action != "add" {
                        assert!(!got.contains_key(*action), "{action}");
                        continue;
                    }
                    if action.contains(':') && scene != one {
                        continue;
                    }
                    let action = match (*action, scene.is_empty()) {
                        ("toggle_next", true) if !got.contains_key("toggle_next") => "prompt_add",
                        (action, _) => action,
                    };
                    // 只有一頁時沒有翻頁鍵
                    let pages = w.book.alarms().len().div_ceil(list::rows_of(size).max(1));
                    if action.starts_with("page_") && pages < 2 {
                        assert!(!got.contains_key(action), "{size:?} {scene} {action}");
                        continue;
                    }
                    let at = got.get(action).copied().unwrap_or_default();
                    assert!(
                        close(at, *rect, 1.0),
                        "{size:?} {scene} {action}: {at:?} 應為 {rect:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn editing_and_ringing_keys_stay_put_and_the_bin_is_apart() {
    let sizes = [
        WidgetSize::Small2x2,
        WidgetSize::Medium4x2,
        WidgetSize::Tall2x4,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ];
    for size in sizes {
        let first = buttons(&staged(&format!("{EIGHT}@edit=2")), size);
        for scene in ["@edit=6", "@armed=3", "@edit=8"] {
            let other = buttons(&staged(&format!("{EIGHT}{scene}")), size);
            assert_eq!(
                first.keys().collect::<Vec<_>>(),
                other.keys().collect::<Vec<_>>(),
                "{size:?}"
            );
            for (action, rect) in &first {
                assert!(close(*rect, other[action], 0.5), "{size:?} {action}");
            }
        }
        // 完成在右上角、刪除在右下角，每一種尺寸都一樣
        let (width, height) = size.dip_dimensions();
        let right = if size == WidgetSize::XLarge6x4 {
            304.0
        } else {
            width - 32.0
        };
        let (bin, done) = (first["delete"], first["done"]);
        assert!(
            close(done, [right - 28.0, 0.0, 28.0, 28.0], 1.0),
            "{size:?}: {done:?}"
        );
        let bottom = height - 32.0 - 28.0;
        assert!(
            close(bin, [right - 28.0, bottom, 28.0, 28.0], 1.0),
            "{size:?}: {bin:?}"
        );
        let armed = text_of(&staged(&format!("{EIGHT}@armed=3")), size);
        assert!(armed.contains("再按一次刪除") && !armed.contains("編輯鬧鐘"));
        for (action, r) in &first {
            assert!(r[2] >= 28.0 && r[3] >= 28.0, "{size:?} {action}: {r:?}");
        }
    }
    for size in WidgetSize::ALL {
        let short = buttons(&staged("2;7;30;31;1;@ring=2"), size);
        let long = buttons(&staged(&format!("{EIGHT}@ring=6")), size);
        assert!(short.contains_key("dismiss"), "{size:?}");
        for key in ["dismiss", "snooze"] {
            let (Some(a), Some(b)) = (short.get(key), long.get(key)) else {
                assert!(!short.contains_key(key) && !long.contains_key(key));
                continue;
            };
            assert!(close(*a, *b, 0.5), "{size:?} {key}: {a:?} {b:?}");
        }
    }
}

/// 響鈴時 2×4、4×4 只有這一次的時間、名稱與重複方式。
#[test]
fn a_ringing_card_shows_nothing_else() {
    let w = staged(&format!("{EIGHT}@ring=2"));
    for size in [WidgetSize::Tall2x4, WidgetSize::Large4x4] {
        let text = text_of(&w, size);
        for wanted in ["鬧鐘響了", "07:30", "起床", "平日"] {
            assert!(text.contains(wanted), "{size:?} {wanted}: {text}");
        }
        assert!(!text.contains("晨跑") && !text.contains("06:00"), "{text}");
        assert_eq!(buttons(&w, size).len(), 2, "{size:?}");
    }
    // 長名稱折行，不省略
    let long = text_of(&staged(&format!("{EIGHT}@ring=6")), WidgetSize::Tall2x4);
    assert!(long.contains("九十一二"), "{long}");
}

/// 開、關任何一個鬧鐘，清單裡的鍵都不移動；鬧鐘少的卡片補上「本週」。
#[test]
fn row_keys_stay_put_when_alarms_are_switched() {
    for size in [
        WidgetSize::Tall2x4,
        WidgetSize::Large4x4,
        WidgetSize::XLarge6x4,
    ] {
        for count in 1..=8 {
            let on: Vec<&str> = EIGHT.split('|').map(str::trim).take(count).collect();
            let on = on.join("|");
            let mut w = staged(&on);
            let bottom = size.dip_dimensions().1 - 16.0;
            for p in layout(&w, size) {
                assert!(p.y + p.height <= bottom + 0.5, "{size:?} {count}: {p:?}");
            }
            let before = buttons(&w, size);
            for action in before.keys().filter(|k| k.starts_with("toggle:")) {
                assert!(w.on_action(action));
                assert_eq!(buttons(&w, size), before, "{size:?} {count} {action}");
            }
            if count <= 2 || size == WidgetSize::XLarge6x4 {
                assert!(text_of(&w, size).contains("本週"), "{size:?} {count}");
            }
        }
    }
}

/// 「本週」寫當天最早的時間與另外幾個；沒有的日子是「–」，窄卡片改用圓點與次數。
#[test]
fn the_week_shows_the_first_time_of_each_day() {
    let week = |size, use_24h: bool| -> Vec<String> {
        let mut w = staged("1;22;0;31;1;吃藥|2;7;30;16;1;起床");
        w.on_config_changed(&format!("use_24h={use_24h}"))
            .expect("config");
        let all = text_of(&w, size);
        let after = all.split_once("本週").expect("week").1;
        after
            .lines()
            .map(|t| t.trim_start_matches("[center]").to_string())
            .filter(|t| !t.is_empty())
            .skip(7)
            .collect()
    };
    let ten = "22:00";
    assert_eq!(
        week(WidgetSize::Large4x4, true)[..8],
        [ten, ten, ten, ten, "07:30", "–", "–", "+1"]
    );
    let twelve = week(WidgetSize::Large4x4, false);
    assert_eq!(twelve[3..7], ["10:00", "7:30", "–", "–"]);
    assert_eq!(twelve[7..12], ["下午", "下午", "下午", "下午", "上午+1"]);
    assert_eq!(
        week(WidgetSize::Tall2x4, true)[..8],
        ["●", "●", "●", "●", "●", "–", "–", "×2"]
    );
}

#[test]
fn rows_keep_their_order_while_time_passes() {
    let mut w = widget(EIGHT);
    let order = |w: &AlarmWidget| {
        let ids: Vec<u32> = w.book.alarms().iter().map(|a| a.id).collect();
        ids
    };
    let first = order(&w);
    for hour in 0..30 {
        w.on_wakeup(THU + hour * HOUR);
        assert_eq!(order(&w), first);
    }
}

#[test]
fn words_for_when_and_repeats() {
    let w = staged("2;7;30;31;1;起床@missed=2");
    let small = text_of(&w, WidgetSize::Small2x2);
    assert!(
        small.contains("07:30") && small.contains("今天沒有響"),
        "{small}"
    );
    let w = staged("2;7;30;31;1;起床@game=2");
    let small = text_of(&w, WidgetSize::Small2x2);
    assert!(small.contains("\n遊戲中沒響"), "{small}");
    // 清單的一行裡仍看得到是哪一個鬧鐘
    for size in [WidgetSize::Medium4x2, WidgetSize::Tall2x4] {
        let rows = text_of(&w, size);
        assert!(rows.contains("遊戲中沒響 · 起床"), "{size:?}: {rows}");
    }
    let medium = text_of(&staged(EIGHT), WidgetSize::Medium4x2);
    // 23:18 之後最近的是 23:45
    assert!(medium.contains("27 分後"), "{medium}");
    let large = text_of(&staged("2;7;30;31;1;起床"), WidgetSize::Large4x4);
    assert!(large.contains("明天 週五 · 8 小時 12 分後"), "{large}");
    let off = text_of(&staged("2;7;30;31;0;起床"), WidgetSize::Small2x2);
    assert!(off.contains("全部關閉"));
    let noon = Alarm {
        id: 1,
        hour: 12,
        minute: 5,
        days: 0,
        on: true,
        label: String::new(),
    };
    let mut view_of = widget("");
    view_of.use_24h = false;
    let view: View<'_> = view_of.view(THU);
    assert_eq!(view.clock_text(noon.hour, noon.minute), "下午 12:05");
    assert_eq!(view.clock_text(0, 5), "上午 12:05");
}

#[test]
fn the_manifest_asks_the_host_to_ring() {
    let manifest =
        WidgetManifest::from_toml_str(include_str!("../manifest.toml")).expect("manifest");
    assert!(manifest.rings_like_an_alarm());
    let menu: Vec<&str> = manifest
        .menu_actions(&BTreeMap::new())
        .iter()
        .map(|a| a.id.as_str())
        .collect();
    assert_eq!(menu, ["add_alarm", "edit_next", "disable_all"]);
}

#[test]
fn preview_content_is_never_saved_or_scheduled() {
    let _ = staged(EIGHT);
    assert_eq!(scheduled(), Vec::new());
}

#[test]
fn suggestions_add_one_alarm_and_open_it() {
    for (size, count) in [
        (WidgetSize::Medium4x2, 3),
        (WidgetSize::Tall2x4, 4),
        (WidgetSize::Large4x4, 4),
        (WidgetSize::XLarge6x4, 4),
    ] {
        let w = widget("");
        let keys = buttons(&w, size);
        let offers: Vec<&String> = keys.keys().filter(|k| k.starts_with("suggest:")).collect();
        assert_eq!(offers.len(), count, "{size:?}");
        assert_eq!(w.book.alarms(), []);
        for offer in offers {
            let mut w = widget("");
            assert!(w.on_action(offer));
            // 連按兩下只新增一個
            let _ = w.on_action(offer);
            assert_eq!(w.book.alarms().len(), 1, "{size:?} {offer}");
            let alarm = &w.book.alarms()[0];
            assert!(alarm.on && alarm.days != 0);
            assert_eq!(w.editing, Some(alarm.id));
            assert!(buttons(&w, size).contains_key("done"));
        }
    }
    assert!(!staged(EIGHT).on_action("suggest:0"));
    assert!(!widget("").on_action("suggest:9"));
}

#[test]
fn rows_leave_room_between_them() {
    const { assert!(list::LARGE_ROW >= 40.0 && list::WIDE_ROW >= 40.0) };
    let off = text_of(&staged(&EIGHT.replace(";1;", ";0;")), WidgetSize::XLarge6x4);
    assert!(off.contains("沒有其他鬧鐘要響"));
    let editing = text_of(&staged(&format!("{EIGHT}@edit=2")), WidgetSize::XLarge6x4);
    assert!(editing.contains("還有 1 個"));
}

#[test]
fn a_one_time_alarm_has_no_next_ring_while_it_rings() {
    for scene in ["ring", "snooze"] {
        let once = text_of(
            &staged(&format!("1;7;30;0;1;起床@{scene}=1")),
            WidgetSize::XLarge6x4,
        );
        assert!(once.contains("沒有其他鬧鐘要響"), "{scene}: {once}");
        let daily = text_of(
            &staged(&format!("1;7;30;127;1;起床@{scene}=1")),
            WidgetSize::XLarge6x4,
        );
        assert!(daily.contains("明天 07:30"), "{scene}: {daily}");
    }
}
