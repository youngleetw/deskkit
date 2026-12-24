//! Keychron、Darmoshark、Waizowl、JD 京造、Machenike L7 與相容韌體。

use deskkit_common::WirelessDeviceKind::{Keyboard, Mouse};

use super::{
    Model, Poll, Style as Odm, Talk, flagged, is_cable, level, listen, models, public, seen,
};
use crate::engine::Access;
use crate::interface::Bus;
use crate::link::{Link, LinkResult, body, byte, drain, sum, wait_for, word_le};
use crate::reading::State;
use crate::registry::{Entry, Place, Scene, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Keychron 鍵盤：feature B3 寫入、輸入 B4 收回
    Keys,
    /// 先問連線再問電量
    Paired,
    /// Darmoshark M3 V2 8K
    M3V2,
    /// Waizowl：FF0A 的 64 位元組訊框
    Waizowl,
    /// Darmoshark 共用接收器，報告 51
    Darmoshark,
    MachenikeL7,
    /// Keychron Nape Pro：直接連接，或經由配對三部裝置的接收器
    NapePro {
        receiver: bool,
    },
    /// 自行改刷韌體的 Keychron 藍牙鍵盤：以媒體鍵報告夾帶電量
    Beacon,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::Darmoshark | Self::MachenikeL7 => Access::FeatureOnly,
            Self::Beacon => Access::Standby,
            _ => Access::Converse,
        }
    }
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let talk = Talk {
        tries: 2,
        gap: 50,
        window: 3 * 150,
    };
    let state = match style {
        Style::Keys => {
            drain(link)?;
            link.set_feature(&[0xB3, 0x06])?;
            wait_for(link, 3 * 120, |r| {
                r.starts_with(&[0xB4, 0x06])
                    .then(|| byte(r, 20).map(|percent| level(percent, None)))?
            })?
        }
        Style::Paired => {
            let online = talk.ask(link, &[0xB5, 0x03], |r| {
                r.starts_with(&[0xB6, 0x03]).then(|| byte(r, 7))?
            })?;
            match online {
                None => return Ok(State::Silent),
                Some(0) => return Ok(State::Away),
                Some(_) => link.pause(50)?,
            }
            let state = talk.ask(link, &[0xB3, 0x06], |r| {
                r.starts_with(&[0xB4, 0x06])
                    .then(|| byte(r, 20).map(flagged))?
            })?;
            Some(state.unwrap_or(State::Mute))
        }
        Style::M3V2 => talk.ask(link, &[0xB5, 0x05], |r| {
            r.starts_with(&[0xB6, 0x05])
                .then(|| byte(r, 20).map(flagged))?
        })?,
        Style::Waizowl => {
            let patient = Talk {
                window: 5 * 220,
                ..talk
            };
            let request = waizowl_request(is_cable(scene));
            patient.ask(link, &request, |r| waizowl(body(r)))?
        }
        Style::Darmoshark => {
            let poll = Poll {
                first: 5,
                gap: 12,
                reads: 10,
            };
            // 只用 06；03 是配對資訊，不需要
            poll.ask(link, &[0x51, 0x06], |r| {
                let (link_state, percent, stage) = (byte(r, 10)?, byte(r, 11)?, byte(r, 12)?);
                r.starts_with(&[0x51, 0x06, 0x01])
                    .then_some(if link_state & 0x0F == 3 {
                        State::Away
                    } else {
                        level(percent, Some(matches!(stage & 3, 1 | 2)))
                    })
            })?
        }
        Style::MachenikeL7 => {
            let poll = Poll {
                first: 10,
                gap: 10,
                reads: 4,
            };
            poll.ask(link, &[0x51, 0x06], |r| {
                let fine = r.starts_with(&[0x51, 0x06]) && r.get(4..8)? == [0x8A, 0x24, 0x4E, 0xFF];
                let mode = byte(r, 10)?;
                let asleep = mode & 0x07 == 1 && mode & 0x08 == 0;
                let state = level(byte(r, 11)?, Some(byte(r, 12)? == 1));
                fine.then_some(if asleep { State::Away } else { state })
            })?
        }
        Style::NapePro { receiver } => {
            if receiver {
                match talk.ask(link, &[0x00, 0xB2], |r| nape_is_there(body(r)))? {
                    None => return Ok(State::Silent),
                    Some(false) => return Ok(State::Away),
                    Some(true) => link.pause(50)?,
                }
            }
            talk.ask(link, &[0x00, 0xA7, 0x31], |r| {
                let p = body(r);
                p.starts_with(&[0xA7, 0x31])
                    .then(|| Some(level(byte(p, 2)?, Some(byte(p, 3)? != 0))))?
            })?
        }
        Style::Beacon => return listen(link, scene, 1_000, beacon),
    };
    Ok(state.unwrap_or(State::Silent))
}

/// 接收器的三個配對位置（各為 VID、PID、狀態）：唯一連線中的裝置是不是 Nape Pro。
/// 電量查詢不能指定位置，因此同時連著別的裝置時不能確定讀到的是誰。
fn nape_is_there(p: &[u8]) -> Option<bool> {
    const NAPE_PRO: [u8; 4] = [0x34, 0x34, 0x40, 0x04];
    if byte(p, 0)? != 0xB2 {
        return None;
    }
    let slots = [p.get(2..7)?, p.get(7..12)?, p.get(12..17)?];
    let mut online = slots.iter().filter(|slot| slot[4] == 1);
    let first = online.next();
    Some(online.next().is_none() && first.is_some_and(|slot| slot[..4] == NAPE_PRO))
}

/// 開頭的 00 加上 64 位元組訊框；最後一個位元組使總和為 A1。
fn waizowl_request(wired: bool) -> [u8; 65] {
    let mut request = [0; 65];
    request[1] = if wired { 0x01 } else { 0x41 };
    request[3..5].copy_from_slice(&[0x81, 0x01]);
    request[64] = 0xA1_u8.wrapping_sub(sum(&request));
    request
}

fn waizowl(p: &[u8]) -> Option<State> {
    const VENDORS: [[u8; 2]; 5] = [
        [0x15, 0x19],
        [0x34, 0x34],
        [0x2D, 0x36],
        [0xDA, 0x0B],
        [0x8A, 0x24],
    ];
    if byte(p, 0)? & 0x3F != 0x01 || byte(p, 3)? != 0x01 || p.len() < 12 {
        return None;
    }
    let names_vendor = VENDORS.iter().any(|vendor| p[6..8] == *vendor);
    let plausible = (1..=100).contains(&p[11]);
    let is_new =
        names_vendor || (p[6] > 100 && p[11] <= 100) || (p[6] == 0 && p[10] <= 3 && plausible);
    let (stage, percent) = if is_new { (p[10], p[11]) } else { (p[5], p[6]) };
    Some(match stage {
        1 => level(percent, Some(true)),
        2 => level(100, Some(true)),
        0 | 3 => level(percent, Some(false)),
        _ => return None,
    })
}

/// 用途值 0301–0364 為電量，0381–03E4 為充電中；其他值是一般媒體鍵。
fn beacon(r: &[u8]) -> Option<State> {
    let value = word_le(r, 1)?;
    if byte(r, 0)? != 0x0A || r[3..].iter().any(|b| *b != 0) || value >> 8 != 0x03 {
        return None;
    }
    let low = value.to_le_bytes()[0];
    let percent = low & 0x7F;
    (1..=100)
        .contains(&percent)
        .then(|| level(percent, Some(low & 0x80 != 0)))
}

pub fn entries() -> Vec<Entry> {
    const PAIRED: &[Model] = &[
        ("京東京造", "JZ M5", &[0x362D_D107], &[]),
        ("VGN", "Dragonfly 3 MINI Turbo+", &[0x391D_1A36], &[]),
        ("VGN", "Dragonfly F1 V5 Turbo+", &[0x391D_1A23], &[]),
    ];
    const KEYS: &[Model] = &[(
        "Keychron",
        "無線鍵盤",
        &[0x3434_D028, 0x3434_D031],
        &[0x3434_D048],
    )];
    let set = Spot::exact(0xFFC1, 0x0001)
        .out(0xB5, exactly(64))
        .answer(0xB6, exactly(64));
    let make = |style, spot| seen(Mouse, Odm::Keychron(style), spot);
    let keys = Spot::vendor()
        .mi(4)
        .feat(0xB3, exactly(64))
        .answer(0xB4, exactly(64));
    let waizowl = Spot::exact(0xFF0A, 0x0001).both(0x00, exactly(65));
    let nape = |receiver| {
        let raw = Spot::exact(0xFF60, 0x0061).both(0x00, exactly(33));
        make(Style::NapePro { receiver }, raw).held()
    };
    let telink = Spot::exact(0x008C, 0x0001);
    let darmoshark = telink.mi(1).feat(0x51, exactly(21));
    let l7 = |mi| {
        telink
            .mi(mi)
            .feat(0x51, Some((21, 64)))
            .in_len(33)
            .out_len(33)
    };
    let machenike = Entry {
        place: Place::Prefer(l7(1), l7(2)),
        ..make(Style::MachenikeL7, l7(1))
    }
    .text(Text::Product("L7 Mix"));
    let beacon = Spot::exact(0x000C, 0x0001)
        .over(Bus::Bluetooth)
        .answer(0x0A, exactly(7));
    [
        models(make(Style::Paired, set.mi(1)), PAIRED),
        models(
            make(Style::M3V2, set.mi(4)),
            &[("Darmoshark", "M3 V2", &[0x0BDA_FFE0], &[])],
        ),
        models(
            seen(Keyboard, Odm::Keychron(Style::Keys), keys).held(),
            KEYS,
        ),
        models(
            make(Style::Waizowl, waizowl),
            &[("Waizowl", "OGM 8K", &[0x1915_0728], &[])],
        ),
        models(
            make(Style::Darmoshark, darmoshark).text(Text::Maker("Darmoshark")),
            &[("Darmoshark", "M3 / M3S / N3", &[0x248A_FF30], &[])],
        ),
        models(nape(true), &[("Keychron", "Nape Pro", &[0x3434_D026], &[])]),
        models(
            nape(false),
            &[("Keychron", "Nape Pro", &[], &[0x3434_0440])],
        ),
        models(
            machenike,
            &[("Machenike", "L7", &[0x248A_FF4C], &[0x248A_FF4E])],
        ),
        models(
            public(Keyboard, Odm::Keychron(Style::Beacon), beacon),
            &[("Keychron", "K3 Pro", &[0x3434_0233], &[])],
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    fn at(len: usize, values: &[(usize, u8)]) -> Vec<u8> {
        let mut r = vec![0; len];
        for (at, value) in values {
            r[*at] = *value;
        }
        r
    }

    /// 規格範例：78% 充電。
    #[test]
    fn b5_and_b3_reports() {
        let online = at(64, &[(0, 0xB6), (1, 3), (7, 1)]);
        let battery = at(64, &[(0, 0xB4), (1, 6), (20, 0xCE)]);
        let mut link = Script::new()
            .expect(&[0xB5, 3], &[&online])
            .expect(&[0xB3, 6], &[&online, &battery]);
        let reading = only(read_as(0x362D, 0xD107, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(78), Some(true)));

        let mut asleep = Script::new().expect(&[0xB5, 3], &[&at(64, &[(0, 0xB6), (1, 3)])]);
        assert_eq!(state(read_as(0x362D, 0xD107, &mut asleep)), State::Away);
        assert_eq!(asleep.sent().len(), 1, "睡眠時不問電量");

        // 鍵盤的同一個位元組沒有充電旗標
        let mut link = Script::new().expect_feature(&[0xB3, 6]).arriving(&battery);
        assert_eq!(state(read_as(0x3434, 0xD028, &mut link)), State::Unfit);
    }

    /// 規格範例：兩種排列都是 55%。
    #[test]
    fn waizowl_layouts() {
        assert_eq!(waizowl_request(false)[64], 0xDE);
        assert_eq!(waizowl_request(true)[64], 0x1E);
        let old = padded(&[0, 1, 0, 0x81, 1, 0, 0, 0x37], 65);
        let new = padded(&[0, 1, 0, 0x81, 1, 0, 0, 0x15, 0x19, 0, 0, 1, 0x37], 65);
        for (reply, charging) in [(old, false), (new, true)] {
            let mut link = Script::new().expect(&waizowl_request(false), &[&reply]);
            let reading = only(read_as(0x1915, 0x0728, &mut link));
            assert_eq!(reading.percent, Some(55));
            assert_eq!(reading.charging, Some(charging));
        }
        assert_eq!(waizowl(&[1, 0, 0x81, 1, 0]), None);
    }

    #[test]
    fn nape_pro_is_confirmed_before_it_is_asked() {
        let slots = |mouse: u8, other: u8| {
            let list = [
                0, 0xB2, 0, 0x34, 0x34, 0x40, 0x04, mouse, 0x34, 0x34, 0xD0, 0x28, other,
            ];
            padded(&list, 33)
        };
        let answer = padded(&[0, 0xA7, 0x31, 72, 1], 33);
        let mut link = Script::new()
            .expect(&[0, 0xB2], &[&slots(1, 0)])
            .expect(&[0, 0xA7, 0x31], &[&slots(1, 0), &answer]);
        let reading = only(read_as(0x3434, 0xD026, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(72), Some(true)));
        // 不在線上、還連著別的裝置、只有別的裝置：都不問電量
        for (mouse, other) in [(0, 0), (1, 1), (0, 1)] {
            let mut link = Script::new().expect(&[0, 0xB2], &[&slots(mouse, other)]);
            assert_eq!(state(read_as(0x3434, 0xD026, &mut link)), State::Away);
            assert_eq!(link.sent().len(), 1);
        }
        assert_eq!(nape_is_there(&slots(1, 0)[1..12]), None);

        let mut cable = Script::new().expect(&[0, 0xA7, 0x31], &[&answer[..4], &answer]);
        assert_eq!(only(read_as(0x3434, 0x0440, &mut cable)).percent, Some(72));
        for product in [0xD026, 0x0440] {
            assert!(crate::testing::entry(0x3434, product, 0).held);
        }
    }

    /// 規格範例：88% 充電、66% 無線。
    #[test]
    fn report_51() {
        let r = at(21, &[(0, 0x51), (1, 6), (2, 1), (11, 0x58), (12, 1)]);
        let mut link = Script::new()
            .expect_feature(&[0x51, 6])
            .fetch(0x51, &[0x51, 3])
            .fetch(0x51, &r);
        let reading = only(read_as(0x248A, 0xFF30, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(88), Some(true)));

        let mut l7 = padded(&[0x51, 6, 0, 0, 0x8A, 0x24, 0x4E, 0xFF, 0, 0, 9, 0x42], 21);
        let mut link = Script::new().expect_feature(&[0x51, 6]).fetch(0x51, &l7);
        assert_eq!(only(read_as(0x248A, 0xFF4C, &mut link)).percent, Some(66));
        l7[10] = 1;
        let mut link = Script::new().expect_feature(&[0x51, 6]).fetch(0x51, &l7);
        assert_eq!(state(read_as(0x248A, 0xFF4C, &mut link)), State::Away);
    }

    /// 規格範例：70%；一般媒體鍵不是電量。
    #[test]
    fn beacons_hide_among_media_keys() {
        let read = |r: &[u8]| {
            let mut link = Script::new().queued(r);
            state(read_as(0x3434, 0x0233, &mut link))
        };
        assert_eq!(read(&[0x0A, 0x46, 3, 0, 0, 0, 0]), level(70, Some(false)));
        assert_eq!(read(&[0x0A, 0xC6, 3, 0, 0, 0, 0]), level(70, Some(true)));
        for other in [
            [0x0A, 0xE9, 0, 0, 0, 0, 0],
            [0x0A, 0x65, 3, 0, 0, 0, 0],
            [0x0A, 0x80, 3, 0, 0, 0, 0],
            [0x0A, 0x46, 3, 0xE9, 0, 0, 0],
        ] {
            assert_eq!(read(&other), State::Silent);
        }
    }
}
