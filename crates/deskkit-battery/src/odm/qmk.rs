//! `FF60:0061` 鍵盤：WOB Rainy75 V2、WOB Zen65、PMO，以及 `MonsGeek` FUN60 Pro。
//!
//! 這個集合是所有 QMK 鍵盤的預設集合，因此只能問對照表中的產品。

use deskkit_common::WirelessDeviceKind::Keyboard;

use super::{Model, Style as Odm, Talk, level, models, seen};
use crate::link::{Link, LinkResult, body, byte};
use crate::reading::State;
use crate::registry::{Entry, Place, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// 自訂值「頻道 0、值 07」
    CustomValue,
    Rainy75V2,
    /// WOB Zen65、PMO
    Pmo,
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    let talk = |window| Talk {
        tries: 2,
        gap: 50,
        window,
    };
    let state = match style {
        Style::CustomValue => talk(2 * 150).ask(link, &[0x00, 0x08, 0x00, 0x07], |r| {
            match *body(r) {
                [0x08, 0x00, 0x07, percent, ..] => Some(level(percent, None)),
                // 裝置不支援這個值
                [0xFF, 0x00, 0x07, ..] => Some(State::Unfit),
                _ => None,
            }
        })?,
        Style::Rainy75V2 => {
            talk(4 * 200).ask(link, &[0x00, 0xBE, 0xBB, 0x04, 0xED], |r| rainy(body(r)))?
        }
        // 原廠另有開啟通訊階段的指令，會改變裝置模式，不得使用
        Style::Pmo => talk(4 * 200).ask(link, &[0x00, 0xAA, 0x30, 0x00, 0x00, 0x18], |r| {
            let p = body(r);
            (p.starts_with(&[0xAA, 0x30, 0x00, 0x00]) && byte(p, 7)? == 0x55)
                .then(|| Some(level(byte(p, 8)?, Some(byte(p, 9)? != 0))))?
        })?,
    };
    Ok(state.unwrap_or(State::Silent))
}

fn rainy(p: &[u8]) -> Option<State> {
    // 接收器失去鍵盤
    if p.starts_with(&[0xBE, 0x65, 0x05, 0x00, 0xED]) {
        return Some(State::Away);
    }
    let end = match (p.starts_with(&[0xBE, 0xBB]), byte(p, 2)?) {
        (true, 0x00 | 0x06) => 6,
        (true, 0x0A) => 10,
        (true, 0x0E) => 14,
        _ => return None,
    };
    if byte(p, end - 1)? != 0xED {
        return None;
    }
    Some(match p[4] {
        1 => level(100, Some(true)),
        state => level(p[3], Some(state == 2)),
    })
}

pub fn entries() -> Vec<Entry> {
    const PMO: &[Model] = &[
        ("PMO", "80", &[], &[0x36B0_3012]),
        ("PMO", "Aurora80", &[], &[0x36B0_3004]),
        ("PMO", "P75", &[], &[0x36B0_302B]),
        ("PMO", "WAVE 75", &[], &[0x36B0_3009]),
        ("PMO", "無線鍵盤", &[0x36B0_3002], &[]),
    ];
    let set = Spot::exact(0xFF60, 0x0061);
    let make = |style, spot| seen(Keyboard, Odm::Qmk(style), spot);
    let pmo = Entry {
        place: Place::Prefer(set.both(0x00, exactly(65)), set.both(0x00, exactly(33))),
        ..make(Style::Pmo, set)
    };
    let status = Spot::exact(0xFFFF, 0x0002).both(0x00, exactly(33));
    [
        models(
            make(Style::Rainy75V2, set.both(0x00, exactly(257))),
            &[("WOB", "Rainy75 V2", &[0x36B0_3071], &[0x36B0_3075])],
        ),
        models(pmo, PMO),
        models(pmo.held(), &[("WOB", "Zen65 RGB", &[0x36B0_3025], &[])]),
        models(
            make(Style::CustomValue, status).held(),
            &[("MonsGeek", "FUN60 Pro", &[0x3151_5026], &[])],
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    /// 規格範例：82% 充電。
    #[test]
    fn rainy75_v2() {
        let ask: &[u8] = &[0, 0xBE, 0xBB, 4, 0xED];
        let reply = padded(&[0, 0xBE, 0xBB, 6, 0x52, 2, 0xED], 257);
        let mut link = Script::new().expect(ask, &[&reply]);
        let reading = only(read_as(0x36B0, 0x3071, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(82), Some(true)));
        let lost = padded(&[0, 0xBE, 0x65, 5, 0, 0xED], 257);
        let mut link = Script::new().expect(ask, &[&lost]);
        assert_eq!(state(read_as(0x36B0, 0x3071, &mut link)), State::Away);
        for bad in [&[0xBE, 0xBB, 6, 82, 2, 0][..], &[0xBE, 0xBB, 7], &[0xBE]] {
            assert_eq!(rainy(bad), None);
        }
    }

    /// 規格範例：37% 充電；兩者皆 0 無效。
    #[test]
    fn pmo_and_custom_value() {
        let ask: &[u8] = &[0, 0xAA, 0x30, 0, 0, 0x18];
        let reply = padded(&[0, 0xAA, 0x30, 0, 0, 0, 0, 0, 0x55, 0x25, 1], 65);
        let mut link = Script::new().expect(ask, &[&reply]);
        let reading = only(read_as(0x36B0, 0x3012, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(37), Some(true)));
        let empty = padded(&[0, 0xAA, 0x30, 0, 0, 0, 0, 0, 0x55], 65);
        let mut link = Script::new().expect(ask, &[&empty]);
        assert_eq!(state(read_as(0x36B0, 0x3012, &mut link)), State::Silent);

        let ask: &[u8] = &[0, 8, 0, 7];
        let mut link = Script::new().expect(ask, &[&padded(&[0, 8, 0, 7, 0x45], 33)]);
        assert_eq!(only(read_as(0x3151, 0x5026, &mut link)).percent, Some(69));
        let mut link = Script::new().expect(ask, &[&padded(&[0, 0xFF, 0, 7], 33)]);
        assert_eq!(state(read_as(0x3151, 0x5026, &mut link)), State::Unfit);
    }
}
