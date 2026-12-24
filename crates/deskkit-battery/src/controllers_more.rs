//! 遊戲手把（第二輪補充）。詢問的一律要使用者開啟「嘗試讀取未實測的裝置」。

use deskkit_common::WirelessDeviceKind::Gamepad;

use crate::controllers::{Style as Pad, beitong, flagged, nonzero, scrambled, unscrambled};
use crate::link::{Link, LinkResult, ask, body, byte, sum, wait_for};
use crate::reading::State;
use crate::registry::{Entry, Place, Protocol, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// 北通 KP40、KP40B：約五次才回答一次
    BeitongPatient,
    /// `GameSir` 指令 01，最高位元為充電
    GameSirFlagged,
    /// `GameSir` 指令 20
    GameSir20,
    Mojhon,
    /// Steam Controller（2015）的接收器，只聽不問
    Steam2015,
}

impl Style {
    pub const fn is_passive(self) -> bool {
        matches!(self, Self::Steam2015)
    }
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    const WINDOW_MS: u64 = 600;
    let state = match style {
        Style::BeitongPatient => {
            let mut state = None;
            for _ in 0..4 {
                state = ask(link, &scrambled(), 700, |r| beitong(&unscrambled(r)?))?;
                if state.is_some() {
                    break;
                }
            }
            state
        }
        Style::GameSirFlagged => ask(link, &[0x00, 0x01, 0x01], WINDOW_MS, |r| {
            (byte(r, 0)? == 0 && byte(r, 1)? == 0x01).then(|| byte(r, 19).map(flagged))?
        })?,
        Style::GameSir20 => ask(link, &[0x00, 0x20, 0x00, 0x04, 0x24], WINDOW_MS, |r| {
            gamesir_20(body(r))
        })?,
        Style::Mojhon => ask(link, &[0x00, 0xA5, 0x04, 0x04, 0xAD], WINDOW_MS, |r| {
            mojhon(body(r))
        })?,
        Style::Steam2015 => wait_for(link, 500, |r| {
            let p = body(r);
            p.starts_with(&[0x01, 0x00, 0x04, 0x0B])
                .then(|| byte(p, 14).map(|percent| nonzero(percent, None)))?
        })?,
    };
    Ok(state.unwrap_or(State::Silent))
}

/// 第三個位元組是總長，最後一個位元組是前面的總和。
fn gamesir_20(p: &[u8]) -> Option<State> {
    let end = 0x23 - 1;
    let fine = p.starts_with(&[0x20, 0x00, 0x23]) && sum(p.get(..end)?) == byte(p, end)?;
    fine.then(|| nonzero(p[21], Some(p[22] == 1)))
}

fn mojhon(p: &[u8]) -> Option<State> {
    let [0xA5, length @ 6..=64, 0x04, percent, charging, ..] = *p else {
        return None;
    };
    let end = usize::from(length) - 1;
    (sum(p.get(..end)?) == byte(p, end)?).then(|| nonzero(percent, Some(charging == 1)))
}

pub fn entries() -> Vec<Entry> {
    let pad = |ids, brand, name, protocol, spot| {
        Entry::new(ids, (brand, name), Gamepad, protocol, Place::One(spot)).observed()
    };
    let old = Protocol::Pad;
    let new = Protocol::PadMore;
    let mut all = vec![pad(
        (0x2DC8, 0x6013),
        "8BitDo",
        "Ultimate 2 Wireless",
        old(Pad::EightBitDoReceiver),
        Spot::exact(0xFF7A, 0x0001)
            .out(0x81, None)
            .answer(0x02, None),
    )];

    let beitong = Spot::exact(0x00FF, 0x0003).mi(1).both(0x02, exactly(64));
    let patient = new(Style::BeitongPatient);
    let one = |ids, name, protocol| pad(ids, "北通", name, protocol, beitong);
    all.extend([
        one((0x20BC, 0x5128), "KP20", old(Pad::BeitongScrambled)),
        one((0x20BC, 0x5130), "KP70", old(Pad::BeitongPlain)),
        one((0x20BC, 0x5146), "KP40", patient),
        one((0x20DD, 0x5146), "KP40B", patient),
        one((0x20BC, 0x5145), "KP40", patient).cable(),
        one((0x20DD, 0x5145), "KP40B", patient).cable(),
    ]);

    let page = Spot::page(0xFF7A).both(0x00, exactly(65));
    let state = Spot::exact(0xFFF0, 0x0040)
        .mi(1)
        .out(0x0F, exactly(64))
        .answer(0x12, exactly(64));
    let gamesir =
        |product, name, protocol, spot| pad((0x3537, product), "GameSir", name, protocol, spot);
    let (flagged, twenty) = (new(Style::GameSirFlagged), new(Style::GameSir20));
    let g7 = |product, name| gamesir(product, name, old(Pad::GameSirState), state);
    all.extend([
        gamesir(0x10ED, "Cyclone 3", twenty, page),
        gamesir(0x10EF, "Cyclone 3", twenty, page),
        gamesir(0x10E8, "N3S", twenty, page),
        gamesir(0x10E9, "N3S", twenty, page),
        gamesir(0x1040, "Nova Lite 2", old(Pad::GameSirNova2), page),
        gamesir(0x10BD, "Nova Vision", flagged, page),
        gamesir(0x1141, "Nova Vision", flagged, page).cable(),
        gamesir(0x10BE, "T3XS", flagged, page),
        gamesir(0x105A, "T3XS", flagged, page).cable(),
        g7(0x1022, "G7 Pro"),
        g7(0x6700, "G7 Pro"),
        g7(0x10B8, "G7 Pro 8K"),
        g7(0x10C6, "G7 Pro 8K"),
        g7(0x10C5, "G7 Pro").cable(),
    ]);

    let mojhon = |ids, name, spot: Spot| {
        let spot = spot.both(0x00, exactly(65));
        pad(ids, "墨將", name, new(Style::Mojhon), spot)
    };
    let usual = Spot::exact(0xFF7A, 0x0001);
    let gale = mojhon(
        (0xE2B7, 0x122C),
        "GALE2 烈風 2",
        Spot::exact(0xFFAB, 0x0001).mi(2),
    );
    all.extend([
        mojhon((0x413D, 0x2104), "BLITZ 2", usual),
        mojhon((0x413D, 0x2204), "控制器", usual),
        mojhon((0x413D, 0x2106), "控制器", usual),
        Entry {
            evidence: deskkit_common::BatteryEvidence::Independent,
            ..gale
        }
        .untested(),
        // 使用乾電池；只收開頭相符的報告，其他是搖桿與按鍵
        pad(
            (0x28DE, 0x1142),
            "Valve",
            "Steam Controller (2015)",
            new(Style::Steam2015),
            Spot::page(0xFF00),
        )
        .held(),
    ]);
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    #[test]
    fn beitong_examples() {
        let plain = padded(&[2, 0x15, 0x3A, 0, 0x50], 64);
        let mut link = Script::new().expect(&[2, 0x15], &[&plain]);
        let got = only(read_as(0x20BC, 0x5130, &mut link));
        assert_eq!((got.percent, got.charging), (Some(58), Some(false)));

        let ask = padded(&[2, 0xAD], 64);
        let reply = padded(&[2, 0xAD, 0xCD, 8, 0xC9], 64);
        let mut link = Script::new().expect(&ask, &[&reply]);
        let got = only(read_as(0x20BC, 0x5128, &mut link));
        assert_eq!((got.percent, got.charging), (Some(85), Some(true)));
        // 超過 100
        let broken = padded(&[2, 0xAD, 0x3D, 8, 0xC9], 64);
        let mut link = Script::new().expect(&ask, &[&broken]);
        assert!(!matches!(
            state(read_as(0x20BC, 0x5128, &mut link)),
            State::Level(_)
        ));

        let mut link = Script::new()
            .expect(&ask, &[])
            .expect(&ask, &[])
            .expect(&ask, &[])
            .expect(&ask, &[&reply]);
        assert_eq!(only(read_as(0x20BC, 0x5146, &mut link)).percent, Some(85));
        let mut quiet = Script::new();
        read_as(0x20BC, 0x5146, &mut quiet);
        assert_eq!(quiet.sent().len(), 4);
    }

    #[test]
    fn gamesir_examples() {
        let at_19 = |value| {
            let mut r = vec![0; 65];
            (r[1], r[19]) = (1, value);
            r
        };
        let ask: &[u8] = &[0, 1, 1];
        for (product, value, percent, charging) in
            [(0x1040, 0x48, 72, None), (0x10BD, 0xC1, 65, Some(true))]
        {
            let mut link = Script::new().expect(ask, &[&at_19(value)]);
            let got = only(read_as(0x3537, product, &mut link));
            assert_eq!((got.percent, got.charging), (Some(percent), charging));
        }
        for (value, usb, percent) in [(0x5E, 0, 94), (0x2C, 1, 44)] {
            let mut r = vec![0; 65];
            (r[1], r[3], r[22], r[23]) = (0x20, 0x23, value, usb);
            r[35] = sum(&r[1..35]);
            let mut link = Script::new().expect(&[0, 0x20, 0, 4, 0x24], &[&r]);
            let got = only(read_as(0x3537, 0x10ED, &mut link));
            assert_eq!((got.percent, got.charging), (Some(percent), Some(usb == 1)));
        }
    }

    #[test]
    fn mojhon_and_steam_examples() {
        for (reply, percent, charging) in [
            ([0, 0xA5, 6, 4, 0x39, 1, 0xE9], 57, true),
            ([0, 0xA5, 6, 4, 0x5C, 0, 0x0B], 92, false),
        ] {
            let mut link = Script::new().expect(&[0, 0xA5, 4, 4, 0xAD], &[&padded(&reply, 65)]);
            let got = only(read_as(0xE2B7, 0x122C, &mut link));
            assert_eq!((got.percent, got.charging), (Some(percent), Some(charging)));
        }
        assert_eq!(mojhon(&[0xA5, 6, 4, 0x39, 1, 0xE8]), None);

        let mut r = padded(&[1, 0, 4, 0x0B], 64);
        r[14] = 0x40;
        let mut keys = r.clone();
        keys[2] = 1;
        let mut link = Script::new().queued(&keys).queued(&r);
        assert_eq!(only(read_as(0x28DE, 0x1142, &mut link)).percent, Some(64));
        assert_eq!(link.sent().len(), 0);
    }
}
