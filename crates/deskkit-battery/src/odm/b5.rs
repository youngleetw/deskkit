//! 報告 B5 八位元組（Inphic M9、Fantech、HP）與風鈴渡 A7S。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::{Style as Odm, Talk, flagged, level, models, seen};
use crate::link::{Link, LinkResult, byte};
use crate::reading::State;
use crate::registry::{Entry, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    M9,
    Hp,
    Fantech,
    Fenglingdu,
}

/// 同一個產品 ID 的 Inphic F1 永遠回這兩組固定值，與電量無關。
const FIXED_REPLIES: [[u8; 8]; 3] = [
    [0xB5, 0x20, 0x04, 0x43, 0x00, 0x02, 0x0F, 0x00],
    [0xB5, 0x20, 0x04, 0x43, 0x43, 0x07, 0x00, 0x68],
    [0xB5, 0x20, 0x04, 0x43, 0x43, 0x07, 0x00, 0x28],
];

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    let talk = |tries, window| Talk {
        tries,
        gap: 50,
        window,
    };
    let online: &[u8] = &[0xB5, 0x01];
    let state = match style {
        Style::M9 => {
            let here = talk(2, 3 * 80).ask(link, online, |r| match *r {
                [0xB5, 0x01, here, 0x38, ..] => Some(here),
                _ => None,
            })?;
            match here {
                Some(1) => {}
                Some(_) => return Ok(State::Away),
                None => return Ok(State::Silent),
            }
            let percent = talk(2, 3 * 80).ask(link, &[0xB5, 0x20], |r| {
                if FIXED_REPLIES.iter().any(|fixed| r == fixed) {
                    return Some(None);
                }
                (r.starts_with(&[0xB5, 0x20, 0x04])).then(|| byte(r, 3).map(Some))?
            })?;
            match percent {
                None => return Ok(State::Mute),
                Some(None) => return Ok(State::Unfit),
                Some(Some(percent)) => {
                    let ask: &[u8] = &[0xB5, 0x05, 0x58, 0x04];
                    let charging = talk(1, 3 * 80).ask(link, ask, |r| match *r {
                        [0xB5, 0x05, 0x58, 0x04, 0x0F, ..] => Some(true),
                        [0xB5, 0x05, 0x58, 0x04, 0xF0, ..] => Some(false),
                        _ => None,
                    })?;
                    Some(level(percent, charging))
                }
            }
        }
        Style::Hp => {
            let here = talk(1, 3 * 80).ask(link, online, |r| match *r {
                [0xB5, 0x01, 0x01, 0x38, state @ (0x00 | 0x1F), ..] => Some(state == 0),
                _ => None,
            })?;
            match here {
                Some(true) => {}
                Some(false) => return Ok(State::Away),
                None => return Ok(State::Silent),
            }
            let state = talk(1, 24 * 60).ask(link, &[0xB5, 0x05, 0x00, 0x60], |r| match *r {
                [0xB5, 0x05, 0x20, 0x04, percent, _, charging @ 0..=1, ..] => {
                    Some(level(percent, Some(charging == 1)))
                }
                _ => None,
            })?;
            Some(state.unwrap_or(State::Mute))
        }
        Style::Fantech => talk(2, 8 * 150).ask(link, &[0xB5, 0x05], |r| match *r {
            [0xB5, 0x05, 0x94, 0x04, _, _, percent, ..]
            | [0xB5, 0x67, _, _, _, _, _, percent, ..] => Some(level(percent, None)),
            _ => None,
        })?,
        Style::Fenglingdu => talk(2, 4 * 150).ask(link, &[0x0E, 0x20], |r| {
            let (value, state) = (byte(r, 8)?, byte(r, 9)?);
            r.starts_with(&[0x0E, 0x20])
                .then_some(if state & 0x80 == 0 {
                    State::Away
                } else {
                    flagged(value)
                })
        })?,
    };
    Ok(state.unwrap_or(State::Silent))
}

pub fn entries() -> Vec<Entry> {
    let set = Spot::exact(0xFFB5, 0x0001)
        .both(0xB5, exactly(8))
        .feat_len(0);
    let make = |style, spot| seen(Mouse, Odm::B5(style), spot);
    let fenglingdu = Spot::exact(0xFF0F, 0x0001)
        .out(0x0E, exactly(16))
        .answer(0x0E, Some((32, 1_024)));
    [
        models(
            make(Style::Fantech, set),
            &[("Fantech", "Raigor III", &[0x1EA7_0066], &[])],
        ),
        models(
            make(Style::Hp, set).text(Text::Product("HP Engineer 1 Mouse")),
            &[("HP", "Engineer 1", &[0x276D_3507], &[])],
        ),
        models(
            make(Style::M9, set),
            &[("Inphic", "M9", &[0x1EA7_0064], &[])],
        ),
        models(
            make(Style::Fenglingdu, fenglingdu),
            &[("風鈴渡", "A7S", &[0x32C2_0027], &[])],
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    const HERE: &[u8] = &[0xB5, 1, 1, 0x38, 0, 0, 0, 0];

    /// 規格範例：M9 65% 充電。
    #[test]
    fn m9_ignores_the_firmware_with_fixed_answers() {
        let mut link = Script::new()
            .expect(&[0xB5, 1], &[HERE])
            .expect(&[0xB5, 0x20], &[&[0xB5, 0x20, 4, 0x41, 0, 0, 0, 0]])
            .expect(&[0xB5, 5, 0x58, 4], &[&[0xB5, 5, 0x58, 4, 0x0F, 0, 0, 0]]);
        let reading = only(read_as(0x1EA7, 0x0064, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(65), Some(true)));
        for fixed in FIXED_REPLIES {
            let mut link = Script::new()
                .expect(&[0xB5, 1], &[HERE])
                .expect(&[0xB5, 0x20], &[&fixed]);
            assert_eq!(state(read_as(0x1EA7, 0x0064, &mut link)), State::Unfit);
        }
        let mut asleep = Script::new().expect(&[0xB5, 1], &[&[0xB5, 1, 0, 0x38, 0, 0, 0, 0]]);
        assert_eq!(state(read_as(0x1EA7, 0x0064, &mut asleep)), State::Away);
        assert_eq!(asleep.sent().len(), 1);
    }

    /// 規格範例：HP 90% 充電、Fantech 30%、風鈴渡 62% 充電。
    #[test]
    fn the_other_formats() {
        let mut link = Script::new().expect(&[0xB5, 1], &[HERE]).expect(
            &[0xB5, 5, 0, 0x60],
            &[
                &[0xB5, 5, 0x1C, 4, 1, 2, 3, 4],
                &[0xB5, 5, 0x20, 4, 0x5A, 0, 1, 0],
            ],
        );
        let reading = only(read_as(0x276D, 0x3507, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(90), Some(true)));

        let mut link = Script::new().expect(
            &[0xB5, 5],
            &[&[0xB5, 5], &[0xB5, 5, 0x94, 4, 0, 0, 0x1E, 0]],
        );
        assert_eq!(only(read_as(0x1EA7, 0x0066, &mut link)).percent, Some(30));

        let on = padded(&[0x0E, 0x20, 0, 0, 0, 0, 0, 0, 0xBE, 0x80], 32);
        let mut link = Script::new().expect(&[0x0E, 0x20], &[&on]);
        let reading = only(read_as(0x32C2, 0x0027, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(62), Some(true)));
    }
}
