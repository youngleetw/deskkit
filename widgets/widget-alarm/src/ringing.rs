//! 響鈴畫面：「稍後」與「關閉」在原本操作列的位置，底部最好按的地方。

#![forbid(unsafe_code)]

use deskkit_sdk::{SemanticColor, UiNode, WidgetSize};

use crate::list::{View, big_row, large_top, tall_row, tall_top, time_node, wide};
use crate::model::{Alarm, Ring};
use crate::place::{Cell, band, cell, cells, centered, key, key_at, note, stack, text};

use SemanticColor::{Primary, Secondary, Tertiary};

fn heading() -> UiNode {
    text("鬧鐘響了", 13.0, 600, Primary)
}

fn snooze(label: &str, x: f32, y: f32, w: f32, h: f32) -> Cell {
    key_at(x, y, w, key("snooze", label, "", h))
}

fn dismiss(x: f32, y: f32, w: f32, h: f32) -> Cell {
    key_at(x, y, w, key("dismiss", "關閉", ":primary", h))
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
    let detail = if labels.is_empty() {
        first.repeat_text()
    } else {
        format!("{} · {labels}", first.repeat_text())
    };
    let later = format!("稍後 {} 分", v.snooze_minutes);
    let bands = match size {
        WidgetSize::Narrow1x2 => vec![
            band(
                38.0,
                vec![cell(15.0, 0.0, 26.0, text("[bell]", 20.0, 500, Primary))],
            ),
            band(
                72.0,
                vec![cells(
                    0.0,
                    52.0,
                    vec![
                        (0.0, centered(&clock().digits, 18.0, 600, Primary)),
                        (26.0, centered("響鈴中", 12.0, 500, Primary)),
                    ],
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
                            (64.0, text(detail, 13.0, 500, Secondary)),
                        ],
                    ),
                    snooze(&later, 148.0, 68.0, 74.0, 32.0),
                    dismiss(230.0, 68.0, 74.0, 32.0),
                ],
            ),
        ],
        WidgetSize::Tall2x4 => tall(v, hero(34.0, 30.0), name),
        WidgetSize::Large4x4 => large(v, hero(40.0, 34.0), name, first, &later),
        WidgetSize::XLarge6x4 => {
            let left = vec![
                band(
                    272.0,
                    vec![cells(
                        0.0,
                        140.0,
                        vec![
                            (0.0, heading()),
                            (26.0, hero(44.0, 36.0)),
                            (89.0, text("現在", 13.0, 500, Primary)),
                            (110.0, note("響鈴中", Secondary)),
                            (130.0, note(detail, Tertiary)),
                        ],
                    )],
                ),
                band(
                    32.0,
                    vec![
                        snooze("稍後", 0.0, 0.0, 66.0, 32.0),
                        dismiss(74.0, 0.0, 66.0, 32.0),
                    ],
                ),
            ];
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
            band(32.0, vec![cell(0.0, 0.0, 128.0, note(name, Secondary))]),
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

fn tall(v: &View<'_>, hero: UiNode, name: &str) -> Vec<UiNode> {
    let mut bands = tall_top(heading(), None, hero, note(name, Secondary));
    let (shown, _, _) = v.page_of(4);
    let ringing = v.book.ringing().and_then(|r| r.alarms.first().copied());
    for alarm in shown {
        bands.push(tall_row(v, alarm, ringing, Vec::new()));
    }
    #[allow(clippy::cast_precision_loss)] // 最多 4 列
    bands.push(band(180.0 - 45.0 * shown.len() as f32, Vec::new()));
    bands.push(band(
        30.0,
        vec![
            snooze("稍後", 0.0, 0.0, 62.0, 30.0),
            dismiss(66.0, 0.0, 62.0, 30.0),
        ],
    ));
    bands
}

fn large(v: &View<'_>, hero: UiNode, name: &str, first: &Alarm, later: &str) -> Vec<UiNode> {
    let mut bands = vec![band(28.0, vec![cell(0.0, 5.0, 200.0, heading())])];
    bands.extend(large_top(
        hero,
        [
            text(name, 13.0, 600, Primary),
            note(first.repeat_text(), Secondary),
            note("響鈴中", Tertiary),
        ],
    ));
    let (shown, _, _) = v.page_of(4);
    for alarm in shown {
        bands.push(big_row(
            v,
            alarm,
            Some(first.id),
            [0.0, 76.0, 226.0, 276.0],
            false,
        ));
    }
    #[allow(clippy::cast_precision_loss)] // 最多 4 列
    bands.push(band(172.0 - 35.0 * shown.len() as f32, Vec::new()));
    bands.push(band(
        32.0,
        vec![
            snooze(later, 0.0, 0.0, 148.0, 32.0),
            dismiss(156.0, 0.0, 148.0, 32.0),
        ],
    ));
    bands
}
