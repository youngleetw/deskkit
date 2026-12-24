//! 泰凌系 33 位元組查詢（LEOBOG、EWEADN、VALKYRIE、AJAZZ、Legion M6X、AULA SC580）。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::single_more::SC580_SPOT;
use super::{Model, Poll, Style as Odm, Talk, is_cable, level, models, seen};
use crate::engine::Access;
use crate::link::{Link, LinkResult, body, byte, sum};
use crate::reading::State;
use crate::registry::{Entry, Place, Scene, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// 指令 10 或 30
    Usual {
        command: u8,
    },
    Aj179,
    Legion,
    Sc580,
    LbM1,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::Sc580 | Self::LbM1 => Access::FeatureOnly,
            _ => Access::Converse,
        }
    }
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let talk = Talk {
        tries: 2,
        gap: 40,
        window: 5 * 160,
    };
    let poll = Poll {
        first: 20,
        gap: 100,
        reads: 4,
    };
    let state = match style {
        Style::Usual { command } => {
            talk.ask(link, &[0x00, command], |r| usual(body(r), command))?
        }
        Style::Aj179 => talk.ask(link, &[0x10, 0x00, 0x01, 0x0B], aj179)?,
        Style::Legion => {
            let patient = Talk {
                window: 6 * 220,
                ..talk
            };
            patient.ask(link, &[0x00, 0x10], |r| legion(body(r)))?
        }
        Style::Sc580 => {
            let request = [0x0F, u8::from(!is_cable(scene)), 0x30, 0x00, 0x00, 0x01];
            poll.ask(link, &request, sc580)?
        }
        Style::LbM1 => poll.ask(link, &[0x0F, 0x00, 0x30, 0x00, 0x10, 0x01], lb_m1)?,
    };
    Ok(state.unwrap_or(State::Silent))
}

/// 主動送出的狀態，與查詢的回覆走同一個集合。
fn pushed(p: &[u8]) -> Option<State> {
    Some(match *p {
        [0xC0, 0, ..] => State::Away,
        [0xC0, _, percent @ 1..=100, stage, ..] => level(percent, Some(stage == 1 || stage == 2)),
        [0xC1, _, percent @ 1..=100, charging, ..] => level(percent, Some(charging != 0)),
        [0xD1, 0x01, percent @ 1..=100, ..] => level(percent, None),
        _ => return None,
    })
}

fn usual(p: &[u8], command: u8) -> Option<State> {
    if byte(p, 0)? != command {
        return pushed(p);
    }
    match byte(p, 1)? {
        0x00 => {}
        0x02 => return Some(State::Away),
        _ => return None,
    }
    if command == 0x10 && byte(p, 14)? == 0 {
        return Some(State::Away);
    }
    Some(level(byte(p, 13)?, Some(byte(p, 12)? != 0)))
}

fn aj179(r: &[u8]) -> Option<State> {
    let fine = r.starts_with(&[0x10, 0x00, 0x01, 0x0B]) && sum(r.get(4..31)?) == byte(r, 31)?;
    fine.then(|| level(r[13], Some(r[14] == 0)))
}

fn legion(p: &[u8]) -> Option<State> {
    if p.len() < 31 || byte(p, 0)? != 0x10 {
        return pushed(p);
    }
    let (stage, percent, online) = (p[12], p[13], p[14]);
    if p[1] != 0 || stage > 2 || online > 1 {
        return None;
    }
    Some(if online == 0 {
        State::Away
    } else {
        level(percent, Some(stage != 0))
    })
}

fn sc580(r: &[u8]) -> Option<State> {
    match byte(r, 3)? {
        _ if byte(r, 0)? != 0x0F || byte(r, 2)? != 0x30 => None,
        0x00 => Some(level(byte(r, 14)?, Some(byte(r, 15)? != 0))),
        0x02 => Some(State::Away),
        _ => None,
    }
}

fn lb_m1(r: &[u8]) -> Option<State> {
    match *r {
        [0x0F, _, 0x30, 0x02, ..] => Some(State::Away),
        [
            0x0F,
            _,
            0x30,
            0x00,
            _,
            0x01,
            0x10,
            b'M',
            b'5',
            b'3',
            b'6',
            ..,
        ] => Some(level(byte(r, 18)?, Some(byte(r, 19)? == 1))),
        _ => None,
    }
}

pub fn entries() -> Vec<Entry> {
    const TEN: &[Model] = &[
        ("LEOBOG", "GM2", &[], &[0x248A_5D2E]),
        ("Valkyrie", "VK M3", &[], &[0x248A_5E2E, 0x249A_5E2E]),
    ];
    const LITE: &[Model] = &[
        // 249A:5C2F 也是 LEOBOG GM2 的接收器，查詢相同
        (
            "Valkyrie",
            "VK M3 Lite",
            &[0x248A_5C2F, 0x249A_5C2F],
            &[0x248A_5C2E, 0x249A_5C2E],
        ),
    ];
    const THIRTY: &[Model] = &[("EWEADN", "S9 / H2", &[0x089D_062F], &[0x088D_062E])];
    const AJAZZ: &[Model] = &[("AJAZZ", "AJ179 V2 MAX", &[0x249A_5C2F], &[0x248A_5D2E])];
    const LEGION: &[Model] = &[
        ("Lenovo", "Legion M6X L", &[0x17EF_62DE], &[0x17EF_62DD]),
        ("Lenovo", "Legion M6X S", &[0x17EF_61DE], &[0x17EF_61DD]),
        ("Lenovo", "Legion M6X SE", &[0x17EF_61DB], &[0x17EF_61DA]),
    ];
    const SC580: &[Model] = &[("AULA", "SC580", &[0x089D_062F], &[0x088D_062E])];
    const LB: &[Model] = &[("LEOBOG", "LB-M1Pro", &[0x088D_052F], &[0x088D_052E])];

    let make = |style, spot| seen(Mouse, Odm::Telink(style), spot);
    let either = |style, first, second| Entry {
        place: Place::Prefer(first, second),
        ..make(style, first)
    };
    let vendor = Spot::exact(0xFF01, 0x0010).both(0x00, exactly(33));
    let desktop = Spot::exact(0x0001, 0x0000);
    let ten = Style::Usual { command: 0x10 };
    let lite = desktop.mi(2).both(0x00, exactly(33));
    let aj179 = Spot::pages(0x0000, 0xFFFF)
        .mi(2)
        .out(0x10, exactly(33))
        .answer(0x10, None);
    let legion = |len| desktop.both(0x00, exactly(len));
    let feature = Spot::exact(0xFF00, 0x0001).feat(0x0F, exactly(33));
    [
        models(make(ten, vendor), TEN),
        models(either(ten, vendor, lite), LITE),
        // 與 SC580 共用產品 ID，有 feature 集合的是 SC580
        models(
            make(Style::Usual { command: 0x30 }, vendor)
                .unless(feature)
                .nor(SC580_SPOT),
            THIRTY,
        ),
        models(make(Style::Aj179, aj179).held(), AJAZZ),
        models(either(Style::Legion, legion(33), legion(32)), LEGION),
        models(make(Style::Sc580, feature).unless(SC580_SPOT), SC580),
        // Fuhlen 滑鼠用同一個 ID，但宣告的是報告 0C
        models(
            make(Style::LbM1, feature).unless(Spot::exact(0xFF00, 0x0001).feat(0x0C, exactly(33))),
            LB,
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, entry, only, padded, read_as, read_entry, state};

    /// 規格範例：58% 在線、睡眠、主動送出 40% 充電。
    #[test]
    fn queries_and_pushes() {
        let mut reply = padded(&[0, 0x10], 33);
        (reply[14], reply[15]) = (0x3A, 1);
        let mut link = Script::new().expect(&[0, 0x10], &[&reply]);
        assert_eq!(only(read_as(0x248A, 0x5D2E, &mut link)).percent, Some(58));
        let mut link = Script::new().expect(&[0, 0x10], &[&padded(&[0, 0x10, 2], 33)]);
        assert_eq!(state(read_as(0x248A, 0x5D2E, &mut link)), State::Away);
        let push = padded(&[0, 0xC0, 1, 0x28, 1], 33);
        let mut link = Script::new().expect(&[0, 0x10], &[&push]);
        let reading = only(read_as(0x248A, 0x5D2E, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(40), Some(true)));
        assert_eq!(pushed(&[0xC1, 0, 0, 1]), None);
        assert_eq!(usual(&[0x10, 0, 1], 0x10), None);
        assert_eq!(usual(&reply[1..], 0x30), None);
    }

    /// 089D:062F 與 088D:062E 有兩款產品：每次只會問其中一款。
    #[test]
    fn shared_receivers_are_asked_once() {
        for (vendor, product) in [(0x089D, 0x062F), (0x088D, 0x062E)] {
            let vendor_page = crate::HidInterface {
                input_ids: vec![0],
                output_ids: vec![0],
                input_len: 33,
                output_len: 33,
                ..crate::testing::interface(vendor, product, 0xFF01, 0x10)
            };
            let feature = crate::HidInterface {
                feature_ids: vec![0x0F],
                feature_len: 33,
                ..crate::testing::interface(vendor, product, 0xFF00, 1)
            };
            let names = |group: &[(usize, &crate::HidInterface)]| -> Vec<&str> {
                let fits = |e: &&Entry| e.locate(group).is_some();
                let all = crate::registry::entries().iter();
                all.filter(fits).map(|e| e.name).collect()
            };
            assert_eq!(names(&[(0, &vendor_page)]), ["S9 / H2"]);
            assert_eq!(names(&[(0, &vendor_page), (1, &feature)]), ["SC580"]);
            assert_eq!(names(&[(1, &feature)]), ["SC580"]);
        }
    }

    /// 規格範例：90% 充電。
    #[test]
    fn aj179_marks_charging_with_zero() {
        let mut reply = padded(&[0x10, 0, 1, 0x0B], 33);
        (reply[13], reply[31]) = (0x5A, 0x5A);
        let held = entry(0x249A, 0x5C2F, 1);
        assert!(held.needs_opt_in());
        let mut link = Script::new().expect(&[0x10, 0, 1, 0x0B], &[&reply]);
        let reading = only(read_entry(held, crate::Bus::Usb, &[], &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(90), Some(true)));
        reply[31] = 0;
        assert_eq!(aj179(&reply), None);
    }

    #[test]
    fn legion_rejects_impossible_states() {
        let mut p = padded(&[0x10], 32);
        (p[12], p[13], p[14]) = (1, 45, 1);
        assert_eq!(legion(&p), Some(level(45, Some(true))));
        for (at, value) in [(1, 2), (12, 3), (14, 2)] {
            let mut bad = p.clone();
            bad[at] = value;
            assert_eq!(legion(&bad), None);
        }
        p[14] = 0;
        assert_eq!(legion(&p), Some(State::Away));
    }

    /// 規格範例：SC580 77%、LB-M1Pro 62%。
    #[test]
    fn feature_reports() {
        let sc580 = entry(0x089D, 0x062F, 1);
        let mut reply = padded(&[0x0F, 1, 0x30], 33);
        reply[14] = 0x4D;
        let busy = padded(&[0x0F, 1, 0x30, 1], 33);
        let mut link = Script::new()
            .expect_feature(&[0x0F, 1, 0x30, 0, 0, 1])
            .fetch(0x0F, &busy)
            .fetch(0x0F, &reply);
        let reading = only(read_entry(sc580, crate::Bus::Usb, &[], &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(77), Some(false)));

        let mut lb = padded(b"\x0F\x00\x30\x00\x00\x01\x10M536", 33);
        lb[18] = 0x3E;
        let mut link = Script::new()
            .expect_feature(&[0x0F, 0, 0x30, 0, 0x10, 1])
            .fetch(0x0F, &lb);
        assert_eq!(only(read_as(0x088D, 0x052F, &mut link)).percent, Some(62));
        lb[7] = b'X';
        assert_eq!(lb_m1(&lb), None);
    }
}
