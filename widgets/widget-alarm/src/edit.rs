//! 編輯畫面：時、分、星期、標籤、刪除、完成。改動立刻生效，沒有「取消」。
//!
//! 刪除鍵不與主要按鈕相鄰（之間至少 12）。1×2、2×1 沒有這個畫面，用右鍵選單的對話框。

#![forbid(unsafe_code)]

use deskkit_sdk::{SemanticColor, UiNode, WidgetSize};

use crate::list::{View, WIDE_ROW, cells_two, day_letters, name_of, split, time_node};
use crate::model::{Alarm, EVERY_DAY, WEEKDAYS, WEEKEND, WORKDAYS};
use crate::place::{
    Cell, band, cell, cells, centered, key, key_at, middle, note, stack, text, title,
};

use SemanticColor::{Primary, Secondary, Tertiary};

/// 編輯畫面。
#[must_use]
pub fn render(v: &View<'_>, alarm: &Alarm, armed: bool, size: WidgetSize, padding: f32) -> UiNode {
    let bands = match size {
        WidgetSize::Medium4x2 => medium(alarm, armed),
        WidgetSize::Tall2x4 => tall(alarm, armed),
        WidgetSize::Large4x4 => large(v, alarm, armed),
        WidgetSize::XLarge6x4 => {
            let others = others(v, alarm);
            return split(
                padding,
                (304.0, large(v, alarm, armed)),
                (160.0, others),
                false,
            );
        }
        _ => small(alarm, armed),
    };
    stack(padding, bands)
}

fn trash(armed: bool, height: f32) -> UiNode {
    // 按一次變成實心，再按一次才刪除
    let icon = if armed { "trash:danger" } else { "trash:plain" };
    key("delete", "", icon, height)
}

fn done(height: f32) -> UiNode {
    key("done", "", "checkmark:primary", height)
}

/// 一排調整：名稱、減、數值、加。
fn stepper(name: &str, value: u8, dec: &str, inc: &str) -> Vec<Cell> {
    let label = note(name, Secondary);
    let value = centered(&format!("{value:02}"), 22.0, 600, Primary);
    vec![
        cell(0.0, middle(30.0, &label), 16.0, label),
        key_at(20.0, 0.0, 30.0, key(dec, "", "minus", 30.0)),
        cell(52.0, middle(30.0, &value), 44.0, value),
        key_at(98.0, 0.0, 30.0, key(inc, "", "plus", 30.0)),
    ]
}

fn hour(alarm: &Alarm) -> Vec<Cell> {
    stepper("時", alarm.hour, "hour_dec", "hour_inc")
}

fn minute(alarm: &Alarm) -> Vec<Cell> {
    stepper("分", alarm.minute, "min_dec", "min_inc")
}

/// 星期鍵的一段（`from` 起 `count` 個）。
fn day_keys(alarm: &Alarm, x: f32, y: f32, w: f32, from: usize, count: usize) -> Vec<Cell> {
    let mut left = x;
    let mut out = Vec::with_capacity(count);
    for (i, name) in WEEKDAYS.iter().enumerate().skip(from).take(count) {
        let icon = if alarm.days & (1 << i) != 0 {
            ":primary"
        } else {
            ""
        };
        let button = key(&format!("day:{i}"), name, icon, 28.0);
        out.push(key_at(left, y, w, button));
        left += w + 4.0;
    }
    out
}

fn label_line(alarm: &Alarm, size: f32) -> UiNode {
    if alarm.label.is_empty() {
        text("沒有標籤", size, 500, Tertiary)
    } else {
        text(alarm.label.clone(), size, 500, Primary)
    }
}

/// 2×2 的重複鍵：依序換成只響一次、每天、平日、週末。
fn small(alarm: &Alarm, armed: bool) -> Vec<UiNode> {
    let repeat = match alarm.days {
        0 => "一次",
        EVERY_DAY => "每天",
        WORKDAYS => "平日",
        WEEKEND => "週末",
        _ => "自訂",
    };
    vec![
        band(
            30.0,
            vec![
                cell(0.0, 5.0, 96.0, title("編輯鬧鐘")),
                key_at(100.0, 0.0, 28.0, key("relabel", "", "more:plain", 28.0)),
            ],
        ),
        band(34.0, hour(alarm)),
        band(34.0, minute(alarm)),
        band(
            30.0,
            vec![
                key_at(0.0, 0.0, 44.0, key("repeat", repeat, "", 30.0)),
                key_at(52.0, 0.0, 28.0, trash(armed, 30.0)),
                key_at(96.0, 0.0, 32.0, done(30.0)),
            ],
        ),
    ]
}

fn medium(alarm: &Alarm, armed: bool) -> Vec<UiNode> {
    let left = vec![
        band(22.0, vec![cell(0.0, 0.0, 128.0, title("編輯鬧鐘"))]),
        band(34.0, hour(alarm)),
        band(42.0, minute(alarm)),
        band(30.0, vec![cell(0.0, 6.0, 128.0, label_line(alarm, 13.0))]),
    ];
    let right = vec![
        band(
            20.0,
            vec![cell(0.0, 0.0, 156.0, text("重複", 12.0, 600, Secondary))],
        ),
        band(32.0, day_keys(alarm, 0.0, 0.0, 36.0, 0, 4)),
        band(46.0, day_keys(alarm, 0.0, 0.0, 36.0, 4, 3)),
        band(
            30.0,
            vec![
                key_at(0.0, 0.0, 56.0, key("relabel", "標籤…", "", 30.0)),
                key_at(62.0, 0.0, 28.0, trash(armed, 30.0)),
                key_at(104.0, 0.0, 52.0, done(30.0)),
            ],
        ),
    ];
    vec![band(
        128.0,
        vec![
            cell(0.0, 0.0, 128.0, stack(0.0, left)),
            cell(148.0, 0.0, 156.0, stack(0.0, right)),
        ],
    )]
}

fn tall(alarm: &Alarm, armed: bool) -> Vec<UiNode> {
    vec![
        band(26.0, vec![cell(0.0, 0.0, 128.0, title("編輯鬧鐘"))]),
        band(36.0, hour(alarm)),
        band(42.0, minute(alarm)),
        band(
            22.0,
            vec![cell(0.0, 0.0, 128.0, text("重複", 12.0, 600, Secondary))],
        ),
        band(32.0, day_keys(alarm, 0.0, 0.0, 40.0, 0, 3)),
        band(32.0, day_keys(alarm, 0.0, 0.0, 40.0, 3, 3)),
        band(38.0, day_keys(alarm, 0.0, 0.0, 40.0, 6, 1)),
        band(
            46.0,
            vec![
                cell(0.0, 6.0, 70.0, label_line(alarm, 12.0)),
                key_at(76.0, 0.0, 52.0, key("relabel", "標籤…", "", 28.0)),
            ],
        ),
        band(
            30.0,
            vec![
                key_at(0.0, 0.0, 30.0, trash(armed, 30.0)),
                key_at(58.0, 0.0, 70.0, done(30.0)),
            ],
        ),
    ]
}

fn large(v: &View<'_>, alarm: &Alarm, armed: bool) -> Vec<UiNode> {
    let clock = v.clock(alarm.hour, alarm.minute);
    let big = if clock.half.is_some() {
        let digits = time_node(clock, 44.0, 500, Primary);
        cell(84.0, 4.0, 170.0, digits)
    } else {
        cell(0.0, 4.0, 304.0, centered(&clock.digits, 44.0, 500, Primary))
    };
    let caption = |t: &str| centered(t, 11.5, 500, Tertiary);
    vec![
        band(28.0, vec![cell(0.0, 5.0, 200.0, title("編輯鬧鐘"))]),
        band(72.0, vec![big]),
        band(
            34.0,
            vec![
                key_at(40.0, 0.0, 44.0, key("hour_dec", "", "minus", 32.0)),
                key_at(92.0, 0.0, 44.0, key("hour_inc", "", "plus", 32.0)),
                key_at(168.0, 0.0, 44.0, key("min_dec", "", "minus", 32.0)),
                key_at(220.0, 0.0, 44.0, key("min_inc", "", "plus", 32.0)),
            ],
        ),
        band(
            20.0,
            vec![
                cell(40.0, 0.0, 96.0, caption("時")),
                cell(168.0, 0.0, 96.0, caption("分（每次 5 分）")),
            ],
        ),
        band(
            22.0,
            vec![cell(0.0, 0.0, 100.0, text("重複", 12.0, 600, Secondary))],
        ),
        band(40.0, day_keys(alarm, 0.0, 0.0, 40.0, 0, 7)),
        band(
            56.0,
            vec![
                cell(0.0, 5.0, 230.0, label_line(alarm, 13.0)),
                key_at(240.0, 0.0, 64.0, key("relabel", "標籤…", "", 28.0)),
            ],
        ),
        band(
            32.0,
            vec![
                key_at(0.0, 0.0, 44.0, trash(armed, 32.0)),
                key_at(184.0, 0.0, 120.0, key("done", "完成", ":primary", 32.0)),
            ],
        ),
    ]
}

/// 6×4 編輯時右邊最多列幾個。
const OTHERS: usize = 6;

/// 6×4 右邊：其他鬧鐘（只看）。
fn others(v: &View<'_>, editing: &Alarm) -> Vec<UiNode> {
    let mut list = vec![band(32.0, vec![cell(0.0, 5.0, 160.0, title("其他鬧鐘"))])];
    let rest: Vec<&Alarm> = v
        .book
        .alarms()
        .iter()
        .filter(|a| a.id != editing.id)
        .collect();
    if rest.is_empty() {
        list.push(band(
            24.0,
            vec![cell(0.0, 0.0, 160.0, note("沒有其他鬧鐘", Tertiary))],
        ));
    }
    let more = rest.len().saturating_sub(OTHERS);
    for alarm in rest.into_iter().take(OTHERS) {
        let ink = if alarm.on { Secondary } else { Tertiary };
        let clock = v.clock(alarm.hour, alarm.minute);
        let digits = text(clock.digits, 16.0, 500, ink);
        // 12 小時制把上午、下午放在時間下面
        let time = match clock.half {
            None => vec![(middle(35.0, &digits), digits)],
            Some(half) => vec![(0.0, digits), (21.0, text(half, 11.5, 500, Tertiary))],
        };
        let name = text(name_of(alarm), 12.8, 500, ink);
        list.push(band(
            WIDE_ROW,
            vec![
                cells(0.0, 52.0, time),
                cells_two(54.0, 106.0, name, day_letters(alarm)),
            ],
        ));
    }
    if more > 0 {
        let line = note(format!("還有 {more} 個"), Tertiary);
        list.push(band(20.0, vec![cell(0.0, 2.0, 160.0, line)]));
    }
    list
}
