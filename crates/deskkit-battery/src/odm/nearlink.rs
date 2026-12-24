//! 星閃（`NearLink`）滑鼠：HUAWEI、Inphic、AJAZZ、Machenike、HECATE 等。
//!
//! 報告 06 的其他指令會改變狀態，只使用讀取裝置資訊的 `06 05`。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::{Model, Style as Odm, Talk, level, models, seen};
use crate::link::{Link, LinkResult, ask, byte, drain, wait_for};
use crate::reading::{Reading, State};
use crate::registry::{Entry, Place, Scene, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// 報告 A0 詢問、A1 回答，項目從位置 20 起
    Items,
    /// HECATE：項目從位置 26 起，多一個長度位元組
    Hecate,
    /// 報告 06，經控制管道送出
    Report06,
    /// 報告 0B
    Aj200,
}

const ITEMS: [u8; 2] = [0xA0, 0x02];

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let state = match style {
        Style::Items => ask(link, &ITEMS, 1_000, items)?,
        Style::Hecate => {
            let once = Talk {
                tries: 1,
                gap: 0,
                window: 1_000,
            };
            let mut state = once.ask(link, &ITEMS, hecate)?;
            let full = matches!(&state, Some(State::Level(r)) if r.percent == Some(100));
            if full && scene.last.is_none() {
                // 剛連上約 2 秒內會回假的 100%
                link.pause(2_100)?;
                state = once.ask(link, &ITEMS, hecate)?;
            }
            state
        }
        Style::Report06 => {
            drain(link)?;
            link.send_control(&[0x06, 0x05])?;
            wait_for(link, 600, report_06)?
        }
        Style::Aj200 => ask(link, &[0x0B, 0x13, 0x00], 800, aj200)?,
    };
    Ok(state.unwrap_or(State::Silent))
}

fn items(r: &[u8]) -> Option<State> {
    let percent = match *r {
        [0xA1, 0x02, 0x25, percent, ..] => percent,
        [0xA1, 0x02, ..] if r.get(20..22)? == [0x02, 0x25] => byte(r, 22)?,
        _ => return None,
    };
    (1..=100).contains(&percent).then(|| level(percent, None))
}

fn hecate(r: &[u8]) -> Option<State> {
    let fine = r.starts_with(&[0xA1, 0x02])
        && r.get(26..29)? == [0x02, 0x25, 0x01]
        && r.get(30..33)? == [0x02, 0x26, 0x01];
    let (percent, power) = (byte(r, 29)?, byte(r, 33)?);
    let cable = (power == 3).then_some(true);
    match percent {
        _ if !fine => None,
        1..=100 => Some(level(percent, cable)),
        // 正在充電，沒有數值
        0xBC if power == 3 => Some(State::of(Reading::default().charging(cable))),
        _ => None,
    }
}

fn report_06(r: &[u8]) -> Option<State> {
    let (percent, charging) = match *r {
        [0x06, 0x05, 0x26, ..] => (byte(r, 13)?, None),
        [0x06, 0xFA, 0x03, _, _, 0x03, percent, charging, ..] => (percent, Some(charging == 1)),
        _ => return None,
    };
    (1..=100)
        .contains(&percent)
        .then(|| level(percent, charging))
}

fn aj200(r: &[u8]) -> Option<State> {
    let [0x0A | 0x0B, 0x13, 0x12..=0xFF, 0x00, ..] = *r else {
        return None;
    };
    let (power, percent, radio) = (byte(r, 17)?, byte(r, 18)?, byte(r, 20)?);
    (1..=100)
        .contains(&percent)
        .then(|| level(percent, Some(power == 1 && radio != 1)))
}

pub fn entries() -> Vec<Entry> {
    const ITEM: &[Model] = &[
        ("AJAZZ", "星閃滑鼠", &[0x363C_ED00, 0xA8A9_2222], &[]),
        ("BlackShark", "星閃滑鼠", &[0x369B_0304], &[]),
        ("", "G03 Pro 8K", &[0x363C_FF99], &[]),
        ("", "G03 Ultra 8K", &[0x363C_FF9F], &[]),
        ("", "G04 Air", &[0x363C_FF93], &[]),
        ("", "G04 Pro 8K", &[0x363C_FF9B], &[]),
        ("", "G04 Ultra 8K", &[0x363C_FF9D], &[]),
        ("HUAWEI", "CD26-R", &[0x12D1_10D8], &[]),
        ("IQUNIX", "Q101 MS", &[0x369B_0184], &[]),
        ("Machenike", "L8 Max", &[0x369B_0044, 0x369B_0144], &[]),
        ("Machenike", "L8 Max 8K", &[0x369B_0014], &[]),
        ("Metapanda", "P1", &[0x369B_00B3], &[]),
        ("ThundeRobot", "ML903 S", &[0x369B_0134], &[]),
    ];
    const FIRST: &[Model] = &[
        (
            "AJAZZ",
            "AJ159",
            &[0x7768_6426, 0x7768_6D26, 0x7768_6D25],
            &[],
        ),
        ("AJAZZ", "AJ179 NL", &[0x7768_642D], &[]),
        ("AJAZZ", "AJ179 NL P", &[0x7768_642E], &[]),
        ("AJAZZ", "星閃 SLE", &[0x7768_6438], &[]),
        ("Inphic", "IN9 SLE", &[0x7768_642C], &[]),
    ];
    const HUAWEI: &[Model] = &[
        ("HUAWEI", "CD28S", &[0x12D1_10DB], &[]),
        ("HUAWEI", "HH26K", &[0x12D1_10E3], &[]),
        ("HUAWEI", "Mouse GT", &[0x12D1_10DD], &[]),
        ("HUAWEI", "無線滑鼠", &[0x12D1_10E5], &[]),
    ];
    const AJ200: &[Model] = &[(
        "AJAZZ",
        "AJ200",
        &[
            0x363C_ED1C,
            0x363C_ED00,
            0x363C_ED05,
            0x363C_ED08,
            0x363C_ED0A,
            0x363C_ED0C,
            0x363C_ED1E,
            0x363C_ED26,
            0x363C_FC08,
            0x363C_FC0A,
            0x363C_FC0C,
            0x363C_FC1C,
            0x363C_FC1E,
            0x363C_FC26,
        ],
        &[],
    )];
    let make = |style, spot| seen(Mouse, Odm::NearLink(style), spot);
    let set = Spot::exact(0xFFA0, 0x0002);
    let long = |out| set.out(0xA0, exactly(out)).answer(0xA1, exactly(64));
    let either = |style| Entry {
        place: Place::Either(long(64), long(256)),
        ..make(style, set)
    };
    let near = Spot::exact(0xFFB2, 0x0001).both(0x06, exactly(64));
    let aj200 = set.out(0x0B, exactly(128)).in_len(128);
    [
        models(either(Style::Items), ITEM),
        models(
            either(Style::Hecate),
            &[("HECATE", "G5M PRO Dual 8K", &[0x35BB_D3F9], &[0x35BB_D3F8])],
        ),
        models(make(Style::Report06, near.mi(1)), FIRST),
        models(make(Style::Report06, near), HUAWEI),
        models(make(Style::Aj200, aj200), AJ200),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    fn at(head: &[u8], from: usize, rest: &[u8]) -> Vec<u8> {
        let mut r = padded(head, from);
        r.extend_from_slice(rest);
        padded(&r, 64)
    }

    #[test]
    fn items_need_their_mark() {
        for (r, expected) in [
            (at(&[0xA1, 2], 20, &[2, 0x25, 0x3F]), level(63, None)),
            (at(&[0xA1, 2], 20, &[2, 0x25, 8]), level(8, None)),
            (at(&[0xA1, 2, 0x25, 0x50], 20, &[]), level(80, None)),
            (at(&[0xA1, 2], 20, &[2, 0x26, 8]), State::Silent),
            (at(&[0xA1, 2], 20, &[2, 0x25, 0xBC]), State::Silent),
        ] {
            let mut link = Script::new().expect(&ITEMS, &[&r]);
            assert_eq!(state(read_as(0x12D1, 0x10D8, &mut link)), expected);
        }
    }

    #[test]
    fn hecate_checks_the_first_full_reading_twice() {
        let r = |percent, power| at(&[0xA1, 2], 26, &[2, 0x25, 1, percent, 2, 0x26, 1, power]);
        let mut link = Script::new().expect(&ITEMS, &[&r(0x46, 1)]);
        assert_eq!(only(read_as(0x35BB, 0xD3F9, &mut link)).percent, Some(70));
        let mut link = Script::new().expect(&ITEMS, &[&r(0xBC, 3)]);
        let got = only(read_as(0x35BB, 0xD3F9, &mut link));
        assert_eq!((got.percent, got.charging), (None, Some(true)));
        let mut link = Script::new()
            .expect(&ITEMS, &[&r(100, 1)])
            .expect(&ITEMS, &[&r(60, 1)]);
        assert_eq!(only(read_as(0x35BB, 0xD3F9, &mut link)).percent, Some(60));
        assert_eq!(hecate(&r(0xBC, 1)), None);
    }

    #[test]
    fn report_06_and_aj200() {
        let r = at(&[6, 5, 0x26], 13, &[0x5A]);
        let mut link = Script::new().expect(&[6, 5], &[&r]);
        assert_eq!(only(read_as(0x12D1, 0x10DD, &mut link)).percent, Some(90));
        let mut quiet = Script::new().expect(&[6, 5], &[]);
        read_as(0x12D1, 0x10DD, &mut quiet);
        assert_eq!(quiet.sent().len(), 1, "不重送");
        let push = [6, 0xFA, 3, 0, 0, 3, 0x2D, 1];
        assert_eq!(report_06(&push), Some(level(45, Some(true))));

        for (tail, percent, charging) in [([0, 0x4E, 0, 1], 78, false), ([1, 0x21, 0, 0], 33, true)]
        {
            let r = at(&[0x0A, 0x13, 0x18, 0], 17, &tail);
            let mut link = Script::new().expect(&[0x0B, 0x13, 0], &[&r]);
            let got = only(read_as(0x363C, 0xED1C, &mut link));
            assert_eq!((got.percent, got.charging), (Some(percent), Some(charging)));
        }
    }
}
