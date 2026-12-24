//! 報告 A0／A1（Machenike、ThundeRobot、VGN Extreme）與 VGN 蜻蜓 King。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::{Model, Style as Odm, Talk, level, models, seen};
use crate::link::{Link, LinkResult, byte};
use crate::reading::{Reading, State};
use crate::registry::{Entry, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// `status_first`：先用狀態查詢，其他先用電量查詢
    Machenike {
        status_first: bool,
    },
    /// `strict`：回覆必須以 A1 開頭
    Extreme {
        strict: bool,
    },
    King,
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    let once = |window| Talk {
        tries: 1,
        gap: 0,
        window,
    };
    let state = match style {
        Style::Machenike { status_first } => {
            let order = if status_first {
                [0x50, 0x02]
            } else {
                [0x02, 0x50]
            };
            let mut state = None;
            for command in order {
                state = once(4 * 180).ask(link, &[0xA0, command], machenike)?;
                if state.is_some() {
                    break;
                }
            }
            state
        }
        Style::Extreme { strict } => {
            let value = |r: &[u8], what: u8| {
                let rest = match r {
                    [0xA1, rest @ ..] => rest,
                    [0xA0, rest @ ..] if !strict => rest,
                    other if !strict => other,
                    _ => return None,
                };
                rest.starts_with(&[0x02, what]).then(|| byte(rest, 2))?
            };
            let percent = once(6 * 180).ask(link, &[0xA0, 0x02, 0x25], |r| {
                value(r, 0x25).filter(|percent| *percent > 0)
            })?;
            match percent {
                None => None,
                Some(percent) => {
                    let charging =
                        once(4 * 120).ask(link, &[0xA0, 0x02, 0xB4], |r| value(r, 0xB4))?;
                    Some(level(percent, charging.map(|value| value == 1)))
                }
            }
        }
        Style::King => {
            let request = [0x20, 0x11, 0x00, 0x28, 0x01, 0x00, 0x01, 0x00, 0x08];
            once(6 * 200).ask(link, &request, |r| {
                (byte(r, 0)? == 0x20 && byte(r, 8)? == 0x08 && matches!(byte(r, 17)?, 1..=100))
                    .then(|| level(r[17], Some(r[16] & 0x02 == 0)))
            })?
        }
    };
    Ok(state.unwrap_or(State::Silent))
}

fn machenike(r: &[u8]) -> Option<State> {
    let percent = match *r {
        [0xA1, 0x02, 0x25, percent, ..]
        | [0xA1, 0x50, 1..=255, 0x03, _, 0x02, 0x04, 0x25, percent, ..]
        | [0xA1, 0x50, 1..=255, 0x03, _, 0x02, 0x25, percent, ..] => percent,
        [0xA1, 0x50, 0, 0x03, ..] => return Some(State::Away),
        _ => return None,
    };
    Some(if percent == 0xBC {
        // 正在充電，沒有數值
        State::Level(Reading::unknown_level(Some(true)))
    } else {
        level(percent, None)
    })
}

pub fn entries() -> Vec<Entry> {
    const LEVEL_FIRST: &[Model] = &[
        ("Machenike", "L8 MAX", &[0x369B_0123], &[]),
        ("ThundeRobot", "ML9 mini", &[0x369B_00F3, 0x369B_0114], &[]),
        (
            "ThundeRobot",
            "X7s Pro Max",
            &[0x3973_0212, 0x3973_0213],
            &[],
        ),
    ];
    const KING: &[Model] = &[(
        "VGN",
        "Dragonfly King",
        &[0x372E_10AC, 0x372E_10AD, 0x9981_6002, 0x9981_7002],
        &[],
    )];
    let set = Spot::exact(0xFFA0, 0x0002);
    let long = set.out(0xA0, exactly(64)).answer(0xA1, exactly(64));
    let make = |style, spot| seen(Mouse, Odm::Extreme(style), spot);
    let machenike = |status_first| make(Style::Machenike { status_first }, long);
    let king = Spot::vendor()
        .mi(2)
        .out(0x20, exactly(64))
        .answer(0x20, None);
    [
        models(machenike(false), LEVEL_FIRST),
        models(
            machenike(true),
            &[("ThundeRobot", "ML903", &[0x369B_0024], &[0x369B_0023])],
        ),
        models(
            make(Style::Extreme { strict: true }, long.mi(0)),
            &[("VGN", "Falcon 3 Extreme+", &[0x391D_1A29], &[])],
        ),
        models(
            make(
                Style::Extreme { strict: false },
                set.out(0xA0, exactly(33)).in_len(33),
            ),
            &[(
                "VGN",
                "Dragonfly F1 V2 Extreme",
                &[0x391D_1A18],
                &[0x391D_101B],
            )],
        ),
        models(make(Style::King, king).held(), KING),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    /// 規格範例：54%，狀態與電量兩種回覆。
    #[test]
    fn machenike_tries_the_other_command_once() {
        let status = padded(&[0xA1, 0x50, 1, 3, 4, 2, 4, 0x25, 0x36], 64);
        let mut link = Script::new()
            .expect(&[0xA0, 2], &[])
            .expect(&[0xA0, 0x50], &[&status]);
        assert_eq!(only(read_as(0x369B, 0x0123, &mut link)).percent, Some(54));
        let push = padded(&[0xA1, 2, 0x25, 0xBC], 64);
        let mut link = Script::new().expect(&[0xA0, 0x50], &[&push]);
        let reading = only(read_as(0x369B, 0x0024, &mut link));
        assert_eq!((reading.percent, reading.charging), (None, Some(true)));
        assert_eq!(machenike(&[0xA1, 0x50, 0, 3]), Some(State::Away));
        assert_eq!(machenike(&[0xA1, 0x50, 1, 3, 4]), None);
    }

    /// 規格範例：92% 充電。
    #[test]
    fn extreme_answers_with_or_without_the_report_id() {
        let mut link = Script::new()
            .expect(
                &[0xA0, 2, 0x25],
                &[&[0xA0, 2, 0x25, 1], &[0xA1, 2, 0x25, 0x5C]],
            )
            .expect(&[0xA0, 2, 0xB4], &[&[0xA1, 2, 0xB4, 1]]);
        let reading = only(read_as(0x391D, 0x1A29, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(92), Some(true)));
        let mut link = Script::new().expect(&[0xA0, 2, 0x25], &[&[2, 0x25, 0x5C]]);
        assert_eq!(only(read_as(0x391D, 0x1A18, &mut link)).percent, Some(92));
    }

    /// 規格範例：61% 放電。
    #[test]
    fn king() {
        let mut reply = vec![0; 64];
        (reply[0], reply[8], reply[16], reply[17]) = (0x20, 8, 2, 0x3D);
        let ask: &[u8] = &[0x20, 0x11, 0, 0x28, 1, 0, 1, 0, 8];
        let mut link = Script::new().expect(ask, &[&reply]);
        let reading = only(read_as(0x372E, 0x10AC, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(61), Some(false)));
        reply[17] = 0;
        let mut link = Script::new().expect(ask, &[&reply]);
        assert_eq!(state(read_as(0x372E, 0x10AC, &mut link)), State::Silent);
    }
}
