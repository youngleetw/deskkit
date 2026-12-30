use deskkit_render::layout::{
    ApproxTextMeasurer, DrawPrimitive, PrimitiveKind, TextMeasurer, compute_layout_flat,
};
use deskkit_sdk::notify_stub::{NotifyCall, take_notify_calls};
use deskkit_sdk::{FlatNodeKind, ThemeMode};

use super::*;

const COUNTDOWN: &str = "mode=timer\nhost_tz_offset_min=480";
const STOPWATCH: &str = "mode=stopwatch\nhost_tz_offset_min=480";
const POMODORO: &str = "mode=pomodoro\nhost_tz_offset_min=480\nwork_minutes=25";
/// 2025-12-25 14:00（台北）
const NOW: u64 = 1_766_642_400_000;

fn widget(config: &str) -> TimerWidget {
    let mut w = TimerWidget::default();
    assert!(w.on_init(config).is_ok());
    w
}

fn nodes(w: &TimerWidget, size: WidgetSize) -> Vec<FlatUiNode> {
    w.on_render_flat(&FrameContext::for_size(size, ThemeMode::Dark, 1.0))
}

fn texts(w: &TimerWidget, size: WidgetSize) -> Vec<String> {
    nodes(w, size)
        .into_iter()
        .filter_map(|n| match n.kind {
            FlatNodeKind::Text { content, .. } => Some(content.replace("[center]", "")),
            FlatNodeKind::RingGauge { value_text, .. } => Some(value_text),
            _ => None,
        })
        .collect()
}

/// 動作在骨架上的位置代號：待命與計時中的「−」「＋」是不同的動作，但在同一個地方。
fn role(action: &str) -> Option<&'static str> {
    Some(match action {
        "start_pause" => "M",
        "reset" => "L",
        "lap" | "switch_phase" => "R",
        id if id.ends_with("less") => "S-",
        id if id.ends_with("more") => "S+",
        _ => return None,
    })
}

type Boxes = Vec<(&'static str, [f32; 4])>;

/// 固定元素（按鍵、圓環、進度條）的矩形，扣掉卡片內距。
fn fixed(drawn: Vec<DrawPrimitive>, size: WidgetSize) -> Boxes {
    let pad = if size.is_slim() { 10.0 } else { 16.0 };
    let mut out: Boxes = drawn
        .into_iter()
        .filter_map(|p| {
            let name = match &p.kind {
                PrimitiveKind::Button { action_id, .. } => role(action_id)?,
                PrimitiveKind::RingGauge { .. } => "ring",
                PrimitiveKind::ProgressBar { .. } if p.width > 45.0 && p.y > 40.0 => "bar",
                _ => return None,
            };
            Some((name, [p.x - pad, p.y - pad, p.width, p.height]))
        })
        // 時間軸的細條不屬於骨架
        .filter(|(name, rect)| *name != "bar" || (rect[0] < 1.0 && rect[1] < 113.0))
        .collect();
    out.sort_by_key(|(name, _)| *name);
    out
}

fn expected(size: WidgetSize, mode: TimerKind) -> Boxes {
    let keys = frame::keys(size);
    let raw = |r: canvas::Rect| [r.x, r.y, r.w, r.h];
    let mut out = Vec::new();
    let mut main = keys.main;
    match (mode, keys.right) {
        (TimerKind::Countdown, Some(right)) => main.w = right.x + right.w - main.x,
        (_, Some(right)) => out.push(("R", raw(right))),
        _ => {}
    }
    out.push(("M", raw(main)));
    out.extend(keys.left.map(|r| ("L", raw(r))));
    if mode != TimerKind::Stopwatch {
        out.extend(keys.less.map(|r| ("S-", raw(r))));
        out.extend(keys.more.map(|r| ("S+", raw(r))));
    }
    out.sort_by_key(|(name, _)| *name);
    out
}

fn assert_close(actual: &Boxes, wanted: &Boxes, tolerance: f32, label: &str) {
    let names = |boxes: &Boxes| boxes.iter().map(|(n, _)| *n).collect::<Vec<_>>();
    assert_eq!(names(actual), names(wanted), "{label}");
    for ((name, a), (_, b)) in actual.iter().zip(wanted) {
        let near = a.iter().zip(b).all(|(a, b)| (a - b).abs() <= tolerance);
        assert!(near, "{label} {name}: {a:?} 應為 {b:?}");
    }
}

/// 各模式要比較的狀態。
fn states(mode: TimerKind) -> Vec<(String, TimerWidget)> {
    let mut out = Vec::new();
    let mut add = |name: &str, setup: &dyn Fn(&mut TimerWidget)| {
        let mut w = widget(match mode {
            TimerKind::Countdown => COUNTDOWN,
            TimerKind::Stopwatch => STOPWATCH,
            TimerKind::Pomodoro => POMODORO,
        });
        let _ = w.on_wakeup(NOW);
        setup(&mut w);
        let _ = w.on_wakeup(NOW);
        out.push((name.to_string(), w));
    };
    match mode {
        TimerKind::Countdown => {
            add("第一次", &|_| {});
            for set in [90_u32, 1_500, 5_400, 86_340] {
                for phase in 0..4 {
                    let (left, end) = match phase {
                        0 => (set, 0),
                        1 => (set - 7, NOW + (u64::from(set) - 7) * 1_000),
                        2 => (set - 7, 0),
                        _ => (0, NOW - 60_000),
                    };
                    let ago = NOW - 100_000_000;
                    let recents = format!("1500@{ago},600@{NOW},5400@{ago},86340@{ago},210@{NOW}");
                    for recent in ["", recents.as_str()] {
                        let raw = format!("v1;{set};{phase};{left};{end};{recent};{set}");
                        add(&raw, &|w| assert!(w.countdown.restore(&raw)));
                    }
                }
            }
        }
        TimerKind::Stopwatch => {
            add("待命", &|_| {});
            for laps in [1_u64, 2, 5, 99] {
                for (running, total) in [(1, 0), (0, 99_123), (0, 7_300_456)] {
                    let list: Vec<String> = (1..=laps).map(|n| (n * 1_000).to_string()).collect();
                    let raw = format!("v1;{running};{total};{};{}", NOW - 200_000, list.join(","));
                    add(&raw, &|w| assert!(w.stopwatch.restore(&raw)));
                }
            }
        }
        TimerKind::Pomodoro => {
            let day = (NOW / 86_400_000).to_string();
            let log = format!("v1;{day}:75:3");
            for phase in 0..3 {
                for done in 0..5 {
                    for (running, left, end) in
                        [(0, 9_999, 0), (0, 200, 0), (1, 192, NOW + 192_000)]
                    {
                        for log in ["", log.as_str()] {
                            let raw = format!("v1;{phase};{running};{left};{end};{done}");
                            add(&raw, &|w| {
                                w.pomodoro.set_log(history::DayLog::from_wire(log));
                                assert!(w.pomodoro.restore_state(&raw));
                            });
                        }
                    }
                }
            }
            add("剛完成專注", &|w| {
                assert!(w.pomodoro.restore_state(&format!("v1;0;1;5;{NOW};2")));
            });
        }
    }
    out
}

/// 行高與實際字型相同（約 1.33 倍字級、進位到整數），其餘為粗略估計。
struct RealHeights;

impl TextMeasurer for RealHeights {
    fn measure_text(
        &self,
        content: &str,
        size: f32,
        weight: u16,
        tabular_nums: bool,
        max_width: Option<f32>,
    ) -> (f32, f32) {
        let (width, height) =
            ApproxTextMeasurer.measure_text(content, size, weight, tabular_nums, max_width);
        if content == "[col]" {
            return (width, height);
        }
        (width, (size * 1.33).ceil())
    }
}

/// 換階段、換狀態、時間變長、列數不同時，按鍵、圓環與進度條一個像素都不動，而且就在設計的位置上。
#[test]
fn fixed_controls_do_not_move() {
    for mode in [
        TimerKind::Countdown,
        TimerKind::Stopwatch,
        TimerKind::Pomodoro,
    ] {
        let states = states(mode);
        for style in [Style::Ring, Style::Number] {
            for size in WidgetSize::ALL {
                let mut first: Option<Boxes> = None;
                for (name, w) in &states {
                    // 風格不影響狀態：只換畫法
                    let root = match mode {
                        TimerKind::Countdown => w.countdown.render(size, style, &w.clock),
                        TimerKind::Stopwatch => w.stopwatch.render(size),
                        TimerKind::Pomodoro => w.pomodoro.render(size, style, &w.clock),
                    };
                    let (width, height) = size.dip_dimensions();
                    let flat = flatten(&root);
                    assert!(flat.len() <= 512, "{mode:?} {size:?} {} 個節點", flat.len());
                    let drawn = compute_layout_flat(&flat, width, height, &RealHeights);
                    let now = fixed(drawn.unwrap_or_default(), size);
                    let label = format!("{mode:?} {style:?} {size:?} {name}");
                    let keys: Boxes = now
                        .iter()
                        .filter(|(n, _)| !matches!(*n, "ring" | "bar"))
                        .copied()
                        .collect();
                    assert_close(&keys, &expected(size, mode), 1.0, &label);
                    if mode != TimerKind::Stopwatch {
                        let ring = now.iter().any(|(n, _)| *n == "ring");
                        assert_eq!(ring, style == Style::Ring, "{label}");
                    }
                    match &first {
                        None => first = Some(now),
                        Some(first) => assert_close(&now, first, 0.5, &label),
                    }
                }
            }
        }
    }
}

#[test]
fn switching_modes_never_stops_what_is_running() {
    let _ = take_notify_calls();
    let mut w = widget(COUNTDOWN);
    assert!(w.on_action("start_pause"));
    assert!(!w.on_wakeup(NOW));
    assert!(w.on_config_changed(POMODORO).is_ok());
    assert!(w.on_action("start_pause"));
    assert!(!w.on_wakeup(NOW));
    let ids: Vec<String> = take_notify_calls()
        .into_iter()
        .filter_map(|c| match c {
            NotifyCall::Schedule { id, .. } => Some(id),
            _ => None,
        })
        .collect();
    assert_eq!(ids, ["countdown-end", "phase-end"]);
    assert!(w.on_config_changed(STOPWATCH).is_ok());
    let _ = w.on_action("start_pause");
    assert!(w.on_wakeup(NOW + 1_000));
    // 倒數在背景結束：不重複通知、碼錶照走
    assert!(w.on_wakeup(NOW + 300_000));
    assert_eq!(take_notify_calls(), [] as [NotifyCall; 0]);
    assert!(w.on_config_changed(COUNTDOWN).is_ok());
    assert!(
        texts(&w, WidgetSize::Small2x2)
            .iter()
            .any(|t| t == "時間到")
    );
    assert!(w.on_config_changed(POMODORO).is_ok());
    assert!(texts(&w, WidgetSize::Small2x2).iter().any(|t| t == "20:00"));
    assert!(w.stopwatch.is_running());
}

#[test]
fn nothing_running_means_no_redraw_and_at_most_one_wakeup_a_minute() {
    for config in [COUNTDOWN, STOPWATCH, POMODORO] {
        let mut w = widget(config);
        assert!(!w.on_wakeup(NOW));
        for t in 1..5 {
            assert!(!w.on_wakeup(NOW + t * 60_000));
        }
        assert_eq!(w.next_wakeup(NOW), Some(NOW + 60_000));
    }
    // 背景的計時快結束時提早醒來
    let mut w = widget(STOPWATCH);
    let end = NOW + 30_000;
    assert!(w.countdown.restore(&format!("v1;60;1;30;{end};")));
    assert_eq!(w.next_wakeup(NOW), Some(end));
}

/// 1×2、2×1 超過一小時只寫時與分，分鐘數改變時才醒來；其他尺寸每秒更新。
#[test]
fn hour_long_runs_on_slim_cards_wake_once_a_minute() {
    let mut w = widget(COUNTDOWN);
    let end = NOW + 3_920_000;
    assert!(w.countdown.restore(&format!("v1;5400;1;3920;{end};")));
    let shown = texts(&w, WidgetSize::Narrow1x2);
    assert!(shown.iter().any(|t| t == "1:05") && shown.iter().any(|t| t == "時:分"));
    // 1:05:20 的 21 秒後變成 1:04:59
    assert_eq!(w.next_wakeup(NOW), Some(NOW + 21_000));
    assert!(
        texts(&w, WidgetSize::Small2x2)
            .iter()
            .any(|t| t == "1:05:20")
    );
    assert_eq!(w.next_wakeup(NOW), None);

    let mut s = widget(STOPWATCH);
    assert!(s.stopwatch.restore(&format!("v1;1;3601500;{NOW};")));
    let _ = texts(&s, WidgetSize::Short2x1);
    assert_eq!(s.next_wakeup(NOW), Some(NOW + 58_500));
}

/// 分段只用數字區分，畫面上沒有「圈」。
#[test]
fn laps_are_numbered_without_the_word_circle() {
    let mut w = widget(STOPWATCH);
    assert!(
        w.stopwatch
            .restore(&format!("v1;1;0;{NOW};49500,88400,130500"))
    );
    let _ = w.on_wakeup(NOW + 172_000);
    for size in WidgetSize::ALL {
        let shown = texts(&w, size);
        assert!(
            !shown.iter().any(|t| t.contains('圈')),
            "{size:?} {shown:?}"
        );
    }
    let shown = texts(&w, WidgetSize::Large4x4);
    for wanted in ["3", "2", "1", "最快", "最慢", "00:42.1", "02:10.5", "分段"] {
        assert!(shown.iter().any(|t| t == wanted), "{wanted} {shown:?}");
    }
    let shown = texts(&w, WidgetSize::Tall2x4);
    assert!(shown.iter().any(|t| t == "這一段 00:41"), "{shown:?}");
    let shown = texts(&w, WidgetSize::Small2x2);
    assert!(shown.iter().any(|t| t == "第 4 段 00:41"), "{shown:?}");
}

/// 同一個時間在碼錶卡片上只寫一次；停下來後「這一段」也寫到十分之一秒。
#[test]
fn stopwatch_never_writes_the_same_time_twice() {
    let states = [
        "1;0;{};49500,88400,130500",
        "0;172430;0;49500,88400,130500",
        "1;0;{};",
        "0;172430;0;",
        "0;0;0;",
    ];
    for state in states {
        let mut w = widget(STOPWATCH);
        let raw = format!("v1;{}", state.replace("{}", &NOW.to_string()));
        assert!(w.stopwatch.restore(&raw));
        let _ = w.on_wakeup(NOW + 172_000);
        for size in WidgetSize::ALL {
            let shown = texts(&w, size);
            for wanted in ["00:41", "02:52", "共 3 段", "按旗子記下時間"] {
                let count = shown.iter().filter(|t| t.contains(wanted)).count();
                assert!(count <= 1, "{size:?} {state} {wanted} {shown:?}");
            }
            if state.starts_with("0;172430;0;4") && size == WidgetSize::Medium4x2 {
                assert!(shown.iter().any(|t| t == "00:41.9"), "{shown:?}");
            }
        }
    }
}

/// 碼錶 6×4 不到六段時，右欄下方多出四格統計；段數多時沒有「最慢」一格。
#[test]
fn a_few_laps_leave_room_for_four_statistics() {
    for laps in [1_u64, 5, 6, 99] {
        // 越後面的段越長：最快是第一段，最慢是最後一段
        let list: Vec<String> = (1..=laps).map(|n| (n * n * 1_000).to_string()).collect();
        let mut w = widget(STOPWATCH);
        let raw = format!("v1;0;9900000;0;{}", list.join(","));
        assert!(w.stopwatch.restore(&raw));
        let shown = texts(&w, WidgetSize::XLarge6x4);
        let count = |name: &str| shown.iter().filter(|t| *t == name).count();
        // 一段以上時分段列也標出最慢
        let tags = usize::from(laps > 1);
        assert_eq!((count("段數"), count("平均")), (1, 1), "{shown:?}");
        assert_eq!(
            count("最慢"),
            usize::from(laps <= 5) + tags,
            "{laps} {shown:?}"
        );
    }
}

#[test]
fn icon_buttons_have_spoken_names() {
    for config in [COUNTDOWN, STOPWATCH, POMODORO] {
        let w = widget(config);
        for node in nodes(&w, WidgetSize::Large4x4) {
            if let FlatNodeKind::Button { action_id, .. } = &node.kind {
                let name = node.accessible_label.unwrap_or_default();
                assert!(name.chars().any(|c| c > '\u{2E80}'), "{action_id}: {name}");
            }
        }
    }
}

/// 系統時間往前或往回調一小時：剩餘時間、已走的時間與提醒都不受影響。
#[test]
fn a_changed_system_clock_does_not_change_running_timers() {
    for step in [3_600_000_i64, -3_600_000] {
        let moved = |ms: u64| ms.saturating_add_signed(step);
        for config in [COUNTDOWN, POMODORO, STOPWATCH] {
            let mut w = widget(config);
            w.on_wakeup(NOW);
            assert_eq!(w.on_action("start_pause"), config != STOPWATCH, "{config}");
            w.on_wakeup(NOW);
            w.on_wakeup(NOW + 10_000);
            let left = (w.countdown.remaining_secs(), w.pomodoro.remaining_secs());
            let _ = take_notify_calls();
            let pushed = format!("{config}\nhost_clock_step_ms={step}");
            assert!(w.on_config_changed(&pushed).is_ok());
            w.on_wakeup(moved(NOW + 10_000));
            assert_eq!(
                (w.countdown.remaining_secs(), w.pomodoro.remaining_secs()),
                left,
                "{config}"
            );
            if config == STOPWATCH {
                assert_eq!(w.stopwatch.elapsed_ms(), 10_000);
                continue;
            }
            let secs = if config == COUNTDOWN { left.0 } else { left.1 };
            let end = moved(NOW + 10_000) + u64::from(secs) * 1_000;
            assert!(
                take_notify_calls()
                    .iter()
                    .any(|c| matches!(c, NotifyCall::Schedule { at_ms, .. } if *at_ms == end)),
                "{config}"
            );
            // 同一個累計量再推送一次：不會重複移動
            assert!(w.on_config_changed(&pushed).is_ok());
            w.on_wakeup(moved(NOW + 11_000));
            let now = (w.countdown.remaining_secs(), w.pomodoro.remaining_secs());
            assert_eq!(now.0 + now.1 + 1, left.0 + left.1);
        }
    }
}
