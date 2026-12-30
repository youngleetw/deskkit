//! 響鈴畫面：「稍後」與「關閉」在原本操作列的位置，底部最好按的地方。

#![forbid(unsafe_code)]

use deskkit_sdk::{SemanticColor, UiNode, WidgetSize};

use crate::list::{View, coming, narrow_time, time_node, wide};
use crate::model::{Alarm, Ring};
use crate::place::{
    Cell, band, cell, cells, centered, height_of, key, key_at, middle, note, row, stack, text,
};

use SemanticColor::{Accent, Primary, Secondary};

fn heading() -> UiNode {
    let bell = text("[bell]", 13.0, 600, Accent);
    let words = text("鬧鐘響了", 13.0, 600, Primary);
    row(4.0, vec![bell, words, UiNode::Spacer])
}

fn snooze(label: &str, x: f32, y: f32, w: f32, h: f32) -> Cell {
    key_at(x, y, w, key("snooze", label, "", h))
}

fn dismiss(x: f32, y: f32, w: f32, h: f32) -> Cell {
    key_at(x, y, w, key("dismiss", "關閉", ":primary", h))
}

/// 響鈴時放大的標籤：短的 20 號，長的縮小到放得下；在高度 `h` 裡置中。
fn big_name(name: &str, w: f32, h: f32) -> Cell {
    #[allow(clippy::cast_precision_loss)] // 標籤最多十幾個字
    let chars = name.chars().count().max(1) as f32;
    let node = text(name, (w / chars).floor().clamp(13.0, 20.0), 600, Primary);
    cell(0.0, middle(h, &node), w, node)
}

/// 響鈴畫面；`first` 為這次響鈴的第一個鬧鐘（時間與重複方式取自它）。
#[must_use]
#[allow(clippy::too_many_lines)] // 每種尺寸一段，拆開反而難對照
pub fn render(v: &View<'_>, ring: &Ring, first: &Alarm, size: WidgetSize, padding: f32) -> UiNode {
    let labels = v.book.labels(ring);
    let name = if labels.is_empty() {
        "時間到了"
    } else {
        &labels
    };
    let clock = || v.clock(first.hour, first.minute);
    let hero = |size_24h: f32, size_12h: f32| {
        let size = if v.use_24h { size_24h } else { size_12h };
        time_node(clock(), size, 500, Primary)
    };
    let later = format!("稍後 {} 分", v.snooze_minutes);
    let bands = match size {
        WidgetSize::Narrow1x2 => vec![
            band(
                36.0,
                vec![cell(15.0, 0.0, 26.0, text("[bell]", 20.0, 500, Accent))],
            ),
            band(
                74.0,
                vec![narrow_time(
                    &clock(),
                    Primary,
                    centered("響鈴中", 12.0, 500, Primary),
                )],
            ),
            band(
                30.0,
                vec![key_at(
                    0.0,
                    0.0,
                    52.0,
                    key("dismiss", "", "close:primary", 30.0),
                )],
            ),
        ],
        WidgetSize::Short2x1 => {
            let line = if labels.is_empty() {
                "響鈴中".to_string()
            } else {
                format!("響鈴中 · {labels}")
            };
            vec![band(
                52.0,
                vec![
                    cells(
                        0.0,
                        104.0,
                        vec![(2.0, hero(22.0, 22.0)), (32.0, note(line, Primary))],
                    ),
                    key_at(110.0, 11.0, 30.0, key("dismiss", "", "close:primary", 30.0)),
                ],
            )]
        }
        WidgetSize::Medium4x2 => vec![
            band(28.0, vec![cell(0.0, 5.0, 200.0, heading())]),
            band(
                100.0,
                vec![
                    cells(
                        0.0,
                        146.0,
                        vec![
                            (2.0, hero(44.0, 36.0)),
                            (75.0, text(first.repeat_text(), 13.0, 500, Secondary)),
                        ],
                    ),
                    cell(
                        148.0,
                        0.0,
                        156.0,
                        stack(
                            0.0,
                            vec![
                                band(68.0, vec![big_name(name, 156.0, 62.0)]),
                                band(
                                    32.0,
                                    vec![
                                        snooze(&later, 0.0, 0.0, 74.0, 32.0),
                                        dismiss(82.0, 0.0, 74.0, 32.0),
                                    ],
                                ),
                            ],
                        ),
                    ),
                ],
            ),
        ],
        WidgetSize::Tall2x4 => alone(hero(40.0, 32.0), name, first, "稍後", 128.0),
        WidgetSize::Large4x4 => alone(hero(56.0, 48.0), name, first, &later, 304.0),
        WidgetSize::XLarge6x4 => {
            let mut left = vec![
                band(
                    96.0,
                    vec![cells(
                        0.0,
                        140.0,
                        vec![(5.0, heading()), (28.0, hero(44.0, 36.0))],
                    )],
                ),
                band(30.0, vec![big_name(name, 140.0, 28.0)]),
                band(
                    44.0,
                    vec![cell(0.0, 2.0, 140.0, note(first.repeat_text(), Secondary))],
                ),
            ];
            let coming = coming(v, None, 3, 20.0);
            #[allow(clippy::cast_precision_loss)] // 最多 4 行
            let spare = 102.0 - 20.0 * coming.len() as f32;
            left.extend(coming);
            left.push(band(spare, Vec::new()));
            left.push(band(
                32.0,
                vec![
                    snooze("稍後", 0.0, 0.0, 66.0, 32.0),
                    dismiss(74.0, 0.0, 66.0, 32.0),
                ],
            ));
            return wide(v, padding, left);
        }
        WidgetSize::Small2x2 => vec![
            band(
                64.0,
                vec![cells(
                    0.0,
                    128.0,
                    vec![(2.0, heading()), (21.0, hero(32.0, 28.0))],
                )],
            ),
            band(
                32.0,
                vec![cell(0.0, 0.0, 128.0, text(name, 13.0, 600, Primary))],
            ),
            band(
                30.0,
                vec![
                    snooze("稍後", 0.0, 0.0, 62.0, 30.0),
                    dismiss(66.0, 0.0, 62.0, 30.0),
                ],
            ),
        ],
    };
    stack(padding, bands)
}

/// 名稱至少多大；再長就折成兩行。
const NAME_MIN: f32 = 15.0;

/// 置中的名稱：短的 20 號，長的縮小，再長折成兩行。
fn name_lines(name: &str, w: f32) -> Vec<UiNode> {
    let line = |t: &str, size: f32| centered(t, size, 600, Primary);
    #[allow(clippy::cast_precision_loss)] // 標籤最多十幾個字
    let fit = (w / name.chars().count().max(1) as f32).floor();
    if fit >= NAME_MIN {
        return vec![line(name, fit.min(20.0))];
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 一行最多二十個字
    let per_line = (w / NAME_MIN) as usize;
    let at = name.char_indices().nth(per_line).map_or(0, |(at, _)| at);
    let (first, rest) = name.split_at(at);
    vec![line(first, NAME_MIN), line(rest, NAME_MIN)]
}

/// 2×4 與 4×4：整張卡片只有大時間、名稱、重複方式與兩顆鍵。
fn alone(hero: UiNode, name: &str, first: &Alarm, later: &str, w: f32) -> Vec<UiNode> {
    let mut words = vec![row(0.0, vec![UiNode::Spacer, hero, UiNode::Spacer])];
    words.extend(name_lines(name, w));
    words.push(centered(&first.repeat_text(), 13.0, 500, Secondary));
    let gap = 4.0;
    let height: f32 = words.iter().map(|n| height_of(n) + gap).sum();
    let mut y = (240.0 - height) / 2.0;
    let mut items = Vec::with_capacity(words.len());
    for node in words {
        let next = y + height_of(&node) + gap;
        items.push((y, node));
        y = next;
    }
    let key_w = (w - 8.0) / 2.0;
    vec![
        band(28.0, vec![cell(0.0, 5.0, w, heading())]),
        band(240.0, vec![cells(0.0, w, items)]),
        band(
            36.0,
            vec![
                snooze(later, 0.0, 0.0, key_w, 36.0),
                dismiss(key_w + 8.0, 0.0, key_w, 36.0),
            ],
        ),
    ]
}
