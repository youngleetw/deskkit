//! Keychron 滑鼠與它們的接收器。接收器也會連著鍵盤，先確認是認得的滑鼠才問電量；
//! 其他 3434 產品 ID 可能是韌體更新模式，一律不列。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::shared_mice::mode_51;
use super::{Model, Poll, Style as Odm, Talk, darmoshark, is_cable, keychron, level, models, seen};
use crate::engine::Access;
use crate::link::{Link, LinkResult, body, byte, word_le};
use crate::reading::State;
use crate::registry::{Entry, Scene, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// 1K 接收器與接線的滑鼠：報告 51
    Report51,
    /// 8K 與 Link 接收器：先問三個插槽，再問電量
    Slots,
    /// 4K 接收器與接線的滑鼠：回覆的排列有新舊兩種
    FourK,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::Report51 => Access::ReadAndFeature,
            _ => Access::Converse,
        }
    }
}

const KEYCHRON: u16 = 0x3434;

const TALK: Talk = Talk {
    tries: 2,
    gap: 50,
    window: 450,
};

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let state = match style {
        Style::Report51 => {
            let poll = Poll {
                first: 10,
                gap: 10,
                reads: 20,
            };
            poll.ask(link, &[0x51, 0x06], report_51)?
        }
        Style::Slots => return slots(link),
        Style::FourK => return four_k(link, is_cable(scene)),
    };
    Ok(state.unwrap_or(State::Silent))
}

fn named(state: State, name: Option<&str>) -> State {
    match state {
        State::Level(mut reading) => {
            reading.name = name.map(|name| format!("Keychron {name}"));
            State::Level(reading)
        }
        other => other,
    }
}

fn report_51(r: &[u8]) -> Option<State> {
    if !r.starts_with(&[0x51, 0x06, 0x01]) || word_le(r, 4)? != KEYCHRON {
        return None;
    }
    let name = match word_le(r, 6)? {
        0xD032 | 0xD033 => Some("M3"),
        0xD035 => Some("M1"),
        0xD036 | 0xD03E => Some("M3 mini"),
        0xD03B => Some("M2"),
        0xD03D => Some("M2 mini"),
        0xD03F => Some("M6"),
        0xD044 => Some("M7"),
        _ => None,
    };
    mode_51(r).map(|state| named(state, name))
}

const fn slot_mouse(product: u16) -> Option<&'static str> {
    match product {
        0xD048 => Some("M5"),
        0xD060 | 0xD064 => Some("M6"),
        0xD062 => Some("BM25"),
        _ => None,
    }
}

/// 三個插槽中已連上、而且認得的滑鼠。
fn online_mice(r: &[u8]) -> Option<Vec<&'static str>> {
    if !r.starts_with(&[0xB6, 0x03]) || r.len() < 18 {
        return None;
    }
    let mice = [3, 8, 13].into_iter().filter_map(|at| {
        let ours = word_le(r, at)? == KEYCHRON && byte(r, at + 4)? == 1;
        slot_mouse(word_le(r, at + 2)?).filter(|_| ours)
    });
    Some(mice.collect())
}

fn slots(link: &mut dyn Link) -> LinkResult<State> {
    let Some(mice) = TALK.ask(link, &[0xB5, 0x03], online_mice)? else {
        return Ok(State::Silent);
    };
    let name = match mice[..] {
        [] => return Ok(State::Away),
        [name] => name,
        // 電量查詢不能指定插槽，分不出是哪一隻
        _ => return Ok(State::Mute),
    };
    link.pause(50)?;
    let state = TALK.ask(link, &[0xB3, 0x06], |r| keychron::b4_06(r, true))?;
    Ok(named(state.unwrap_or(State::Mute), Some(name)))
}

/// 排列只能由 `01` 的回覆決定；新排列在位置 6 帶著廠商 ID。
fn four_k(link: &mut dyn Link, wired: bool) -> LinkResult<State> {
    let fine = |p: &[u8]| {
        let kind = matches!(byte(p, 2)?, 0x81 | 0x8C | 0x8E);
        (byte(p, 0)? & 0x3F == 0x01 && kind && byte(p, 3)? == 1 && p.len() > 11)
            .then(|| p[..12].to_vec())
    };
    let old = |p: &[u8]| level(p[6], Some(p[5] != 0));
    let Some(first) = TALK.ask(link, &darmoshark::WIRED, |r| fine(body(r)))? else {
        return Ok(State::Silent);
    };
    if first[6..8] == KEYCHRON.to_le_bytes() {
        return Ok(level(first[11], Some(matches!(first[10], 1 | 2))));
    }
    if wired {
        return Ok(old(&first));
    }
    let second = TALK.ask(link, &darmoshark::RADIO, |r| fine(body(r)))?;
    Ok(second.map_or(State::Mute, |p| old(&p)))
}

pub fn entries() -> Vec<Entry> {
    const FIRST: &[Model] = &[
        ("Keychron", "無線滑鼠", &[0x3434_D030, 0x3434_D031], &[]),
        ("Keychron", "M3", &[], &[0x3434_D032, 0x3434_D033]),
        ("Keychron", "M1", &[], &[0x3434_D035]),
        ("Keychron", "M3 mini", &[], &[0x3434_D036, 0x3434_D03E]),
        ("Keychron", "M2", &[], &[0x3434_D03B]),
        ("Keychron", "M2 mini", &[], &[0x3434_D03D]),
        ("Keychron", "M6", &[], &[0x3434_D03F]),
        ("Keychron", "M7", &[], &[0x3434_D044]),
    ];
    const RECEIVERS: &[Model] = &[(
        "Keychron",
        "無線滑鼠",
        &[0x3434_D026, 0x3434_D028, 0x3434_D029, 0x3434_D05A],
        &[],
    )];
    const WIRED: &[Model] = &[
        ("Keychron", "M5", &[], &[0x3434_D048]),
        ("Keychron", "BM25", &[], &[0x3434_D062]),
        ("Keychron", "G6 HE 8K", &[], &[0x3434_D09D]),
    ];
    const FOUR_K: &[Model] = &[
        ("Keychron", "4K 無線滑鼠", &[0x3434_D038], &[]),
        ("Keychron", "M3 mini 4K", &[], &[0x3434_0620, 0x3434_0622]),
        ("Keychron", "M4 4K", &[], &[0x3434_0621]),
        ("Keychron", "M6 4K", &[], &[0x3434_0624]),
        ("Keychron", "M3 4K", &[], &[0x3434_07A0]),
    ];
    let make = |style, spot| seen(Mouse, Odm::KeychronMouse(style), spot);
    let first = Spot::exact(0x008C, 0x0001).mi(1).feat(0x51, exactly(1_001));
    let page = Spot::exact(0xFFC1, 0x0001);
    let slots = page.out(0xB5, exactly(64)).answer(0xB6, exactly(64));
    let direct = page.out(0xB3, exactly(64)).answer(0xB4, exactly(64));
    let four_k = Spot::exact(0xFF0A, 0x0001).both(0x00, exactly(65));
    [
        models(make(Style::Report51, first), FIRST),
        models(make(Style::Slots, slots), RECEIVERS),
        models(
            seen(
                Mouse,
                Odm::Keychron(keychron::Style::Direct { charging: true }),
                direct,
            ),
            WIRED,
        ),
        models(make(Style::FourK, four_k), FOUR_K),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{Protocol, entries as all};
    use crate::testing::{Script, only, padded, read_as, read_entry, state};

    #[test]
    fn one_k_receivers_name_the_mouse() {
        for (product, mode, percent, charging, name) in [
            (0x33, 9, 0x3E, 0, "Keychron M3"),
            (0x3F, 9, 0x19, 1, "Keychron M6"),
        ] {
            let r = [
                0x51, 6, 1, 0, 0x34, 0x34, product, 0xD0, 0, 0, mode, percent, charging,
            ];
            let mut link = Script::new().expect_feature(&[0x51, 6]).fetch(0x51, &r);
            let got = only(read_as(0x3434, 0xD031, &mut link));
            assert_eq!(got.percent, Some(percent));
            assert_eq!(got.charging, Some(charging == 1));
            assert_eq!(got.name.as_deref(), Some(name));
        }
        let asleep = [0x51, 6, 1, 0, 0x34, 0x34, 0x33, 0xD0, 0, 0, 1, 0x3E, 0];
        let mut link = Script::new()
            .expect_feature(&[0x51, 6])
            .fetch(0x51, &asleep);
        assert_eq!(state(read_as(0x3434, 0xD030, &mut link)), State::Away);
    }

    fn receiver(product: u16) -> &'static Entry {
        all()
            .iter()
            .find(|e| {
                e.product == product
                    && e.protocol == Protocol::Odm(Odm::KeychronMouse(Style::Slots))
            })
            .expect("對照表")
    }

    #[test]
    fn the_battery_is_asked_only_for_a_known_mouse_that_is_there() {
        let slots = |list: &[[u8; 5]]| {
            let mut r = vec![0xB6, 3, 0];
            r.extend(list.concat());
            padded(&r, 64)
        };
        let mut battery = vec![0; 64];
        (battery[0], battery[1], battery[20]) = (0xB4, 6, 0xA2);
        let m6 = [0x34, 0x34, 0x64, 0xD0, 1];
        let mut link = Script::new()
            .expect(&[0xB5, 3], &[&slots(&[m6])])
            .expect(&[0xB3, 6], &[&battery]);
        let got = only(read_entry(
            receiver(0xD029),
            crate::Bus::Usb,
            &[],
            &mut link,
        ));
        assert_eq!((got.percent, got.charging), (Some(34), Some(true)));
        assert_eq!(got.name.as_deref(), Some("Keychron M6"));

        let keyboard = [0x34, 0x34, 0x10, 0x01, 1];
        let gone = [0x34, 0x34, 0x64, 0xD0, 0];
        let other = [0x15, 0x19, 0x64, 0xD0, 1];
        for list in [&[keyboard][..], &[gone], &[other], &[m6, m6], &[]] {
            let mut link = Script::new().expect(&[0xB5, 3], &[&slots(list)]);
            read_entry(receiver(0xD028), crate::Bus::Usb, &[], &mut link);
            assert_eq!(link.sent().len(), 1, "{list:02X?}");
        }
    }

    #[test]
    fn four_k_layouts() {
        let new = padded(&[0, 1, 0, 0x81, 1, 0, 0, 0x34, 0x34, 0, 0, 1, 0x2A], 65);
        let mut link = Script::new().expect(&darmoshark::WIRED, &[&new]);
        let got = only(read_as(0x3434, 0xD038, &mut link));
        assert_eq!((got.percent, got.charging), (Some(42), Some(true)));
        assert_eq!(link.sent().len(), 1);
        let hint = padded(&[0, 1, 0, 0x81, 1], 65);
        let old = padded(&[0, 0x41, 0, 0x81, 1, 0, 0, 0x49], 65);
        let mut link = Script::new()
            .expect(&darmoshark::WIRED, &[&hint])
            .expect(&darmoshark::RADIO, &[&old]);
        let got = only(read_as(0x3434, 0xD038, &mut link));
        assert_eq!((got.percent, got.charging), (Some(73), Some(false)));
        let mut quiet = Script::new().expect(&darmoshark::WIRED, &[]);
        assert_eq!(state(read_as(0x3434, 0xD038, &mut quiet)), State::Silent);
    }
}
