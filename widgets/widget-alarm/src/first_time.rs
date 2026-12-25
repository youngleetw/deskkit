//! 還沒有鬧鐘時的畫面：鈴鐺、一句話，以及幾個按一下就新增的建議。
//!
//! 建議只是按鍵上的字，按了才會變成鬧鐘，並直接打開編輯畫面。

#![forbid(unsafe_code)]

use deskkit_sdk::{SemanticColor, UiNode, WidgetSize};

use crate::list::{View, add_key};
use crate::model::{EVERY_DAY, WORKDAYS};
use crate::place::{Cell, band, cell, cells, centered, key, key_at, row, text, title};

use SemanticColor::{Secondary, Tertiary};

/// 建議的時間：時、分、重複的日子。
pub const SUGGESTIONS: [(u8, u8, u8); 4] = [
    (7, 0, WORKDAYS),
    (7, 30, WORKDAYS),
    (8, 0, EVERY_DAY),
    (22, 30, EVERY_DAY),
];

/// 「07:30 平日」。
#[must_use]
pub fn words(v: &View<'_>, (hour, minute, days): (u8, u8, u8)) -> String {
    let repeat = if days == EVERY_DAY {
        "每天"
    } else {
        "平日"
    };
    format!("{} {repeat}", v.clock_text(hour, minute))
}

fn suggestion(v: &View<'_>, index: usize, x: f32, w: f32, h: f32) -> Cell {
    let label = words(v, SUGGESTIONS[index]);
    key_at(x, 0.0, w, key(&format!("suggest:{index}"), &label, "", h))
}

fn bell(size: f32) -> UiNode {
    let icon = text("[bell]", size, 500, Secondary);
    row(0.0, vec![UiNode::Spacer, icon, UiNode::Spacer])
}

/// 鈴鐺、「還沒有鬧鐘」與說明；`y` 為三者的上緣。
fn words_under_bell(size: f32, y: [f32; 3], caption: &str) -> Vec<(f32, UiNode)> {
    vec![
        (y[0], bell(size)),
        (y[1], centered("還沒有鬧鐘", 14.0, 600, Secondary)),
        (y[2], centered(caption, 12.0, 500, Tertiary)),
    ]
}

/// 1×2 與 2×1 沒有這個畫面。
#[must_use]
pub fn render(v: &View<'_>, size: WidgetSize) -> Option<Vec<UiNode>> {
    let add = |x: f32| key_at(x, 0.0, 28.0, add_key(v.book, 28.0));
    match size {
        // 放不下建議：只留「＋」，沒有作用的鍵不出現
        WidgetSize::Small2x2 => Some(vec![
            band(28.0, vec![cell(0.0, 5.0, 96.0, title("鬧鐘")), add(100.0)]),
            band(
                100.0,
                vec![cells(
                    0.0,
                    128.0,
                    words_under_bell(26.0, [6.0, 46.0, 68.0], "按 ＋ 新增"),
                )],
            ),
        ]),
        WidgetSize::Medium4x2 => Some(vec![
            band(
                98.0,
                vec![
                    cell(0.0, 5.0, 60.0, title("鬧鐘")),
                    cells(
                        60.0,
                        184.0,
                        words_under_bell(24.0, [4.0, 42.0, 64.0], "點一個建議，或按 ＋"),
                    ),
                    add(276.0),
                ],
            ),
            band(
                30.0,
                vec![
                    suggestion(v, 0, 0.0, 96.0, 30.0),
                    suggestion(v, 2, 104.0, 96.0, 30.0),
                    suggestion(v, 3, 208.0, 96.0, 30.0),
                ],
            ),
        ]),
        WidgetSize::Tall2x4 => {
            let mut bands = vec![
                band(28.0, vec![cell(0.0, 5.0, 96.0, title("鬧鐘")), add(100.0)]),
                band(
                    116.0,
                    vec![cells(
                        0.0,
                        128.0,
                        words_under_bell(30.0, [10.0, 58.0, 82.0], "點一個建議，或按 ＋"),
                    )],
                ),
            ];
            bands.extend((0..4).map(|i| band(40.0, vec![suggestion(v, i, 0.0, 128.0, 32.0)])));
            Some(bands)
        }
        WidgetSize::Large4x4 => Some(big(v, 304.0, 148.0, add(276.0))),
        WidgetSize::XLarge6x4 => Some(big(v, 480.0, 188.0, add(452.0))),
        _ => None,
    }
}

/// 4×4 與 6×4：四個建議排成兩列，整塊置中。
fn big(v: &View<'_>, width: f32, key_w: f32, add: Cell) -> Vec<UiNode> {
    let left = (width - key_w * 2.0 - 8.0) / 2.0;
    let pair = |i: usize| {
        band(
            48.0,
            vec![
                suggestion(v, i, left, key_w, 40.0),
                suggestion(v, i + 1, left + key_w + 8.0, key_w, 40.0),
            ],
        )
    };
    let words = words_under_bell(
        38.0,
        [28.0, 88.0, 114.0],
        "點一個建議就會新增，或按 ＋ 自訂",
    );
    vec![
        band(28.0, vec![cell(0.0, 5.0, 96.0, title("鬧鐘")), add]),
        band(154.0, vec![cells(0.0, width, words)]),
        pair(0),
        pair(2),
    ]
}
