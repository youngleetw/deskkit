//! 單一品牌或單一格式的滑鼠（第二輪補充）。詢問的一律要使用者開啟
//! 「嘗試讀取未實測的裝置」；04F3 接收器只聽不問。

use deskkit_common::WirelessDeviceKind::{Keyboard, Mouse};

use super::shared_mice::number;
use super::{
    Model, Poll, Style as Odm, Talk, flagged, is_cable, level, listen, models, public, seen,
};
use super::{compx, extreme, frame55, keychron, rongyuan};
use crate::engine::Access;
use crate::link::{Link, LinkResult, body, byte, sum, word_le};
use crate::reading::{Reading, State, cell_level};
use crate::registry::{Entry, Scene, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// 小米滑鼠 4 Pro（FF03）
    MiPro,
    /// AULA SC580（FF02）
    Sc580,
    KoneAir,
    KoneProAir,
    StarlightX,
    /// `mark` 為第三個位元組，`first` 為讀取前的等待
    GameBooster {
        mark: u8,
        first: u64,
    },
    Mg6,
    /// EWEADN X23 Pro 與 Solakaka SM809 Pro：約 5 秒送出一次
    Push04,
    Fnatic,
    Motospeed,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::Push04 => Access::Standby,
            Self::KoneAir | Self::GameBooster { .. } => Access::FeatureOnly,
            _ => Access::Converse,
        }
    }
}

const fn once(window: u64) -> Talk {
    Talk {
        tries: 1,
        gap: 0,
        window,
    }
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let state = match style {
        Style::MiPro => once(2_000).ask(link, &[0x00, 0x00, 0x16], |r| {
            let p = body(r);
            let at = (0..2).find(|at| p.get(*at..at + 3) == Some(&[0x16, 0x02, 0x01]))?;
            byte(p, at + 3).map(|percent| level(percent, None))
        })?,
        Style::Sc580 => return sc580(link),
        Style::KoneAir => return kone_air(link, is_cable(scene)),
        Style::KoneProAir => once(800).ask(link, &[0x00, 0x90, 0x0A], |r| match *body(r) {
            [0x90, 0x0A, 0x04, 0x00, 0x00, percent, ..] => Some(level(percent, None)),
            [0x90, 0x0A, 0x03, ..] => Some(State::Away),
            _ => None,
        })?,
        Style::StarlightX => return starlight(link),
        Style::GameBooster { mark, first } => return gamebooster(link, mark, first),
        Style::Mg6 => {
            let patient = Talk {
                tries: 3,
                ..once(600)
            };
            patient.ask(link, &[0x00, 0x01, 0x01, 0x02, 0x01], |r| mg6(body(r)))?
        }
        Style::Push04 => return listen(link, scene, 5_300, push_04),
        Style::Fnatic => once(800).ask(link, &[0x00, 0x0C], |r| match *body(r) {
            [0x0C, percent @ 1..=100, ..] => Some(level(percent, None)),
            _ => None,
        })?,
        Style::Motospeed => once(800).ask(link, &[0xB5, 0x06], |r| {
            (byte(r, 0)? == 0xB4).then(|| byte(r, 20).map(flagged))?
        })?,
    };
    Ok(state.unwrap_or(State::Silent))
}

enum Aula {
    Done(State),
    Busy,
    Again,
}

fn sc580(link: &mut dyn Link) -> LinkResult<State> {
    for _ in 0..3 {
        match once(400).ask(link, &[0x00, 0x30, 0x00, 0x01], |r| sc580_reply(body(r)))? {
            Some(Aula::Done(state)) => return Ok(state),
            Some(Aula::Busy) => link.pause(300)?,
            Some(Aula::Again) => {}
            None => break,
        }
    }
    Ok(State::Silent)
}

fn sc580_reply(p: &[u8]) -> Option<Aula> {
    match *p {
        [0xD1, 0, ..] | [0x30, 2, ..] => return Some(Aula::Done(State::Away)),
        [0xD1, _, percent, charging, ..] => {
            return Some(Aula::Done(power(percent, u8::from(charging != 0))));
        }
        [0x30, 0, ..] => {}
        [0x30, 1, ..] => return Some(Aula::Busy),
        _ => return Some(Aula::Again),
    }
    if sum(p.get(4..31)?) != byte(p, 31)? || p[4..8] != *b"M137" {
        return Some(Aula::Again);
    }
    Some(Aula::Done(if p[14] == 0 {
        State::Away
    } else {
        power(p[13], p[12])
    }))
}

/// 充電時固定回報 100，不是真的電量；已滿時才有效。
fn power(percent: u8, stage: u8) -> State {
    match stage {
        0 => level(percent, Some(false)),
        1 => State::of(Reading::unknown_level(Some(true))),
        2 => level(percent, Some(true)),
        _ => State::Unfit,
    }
}

/// 兩個連線查詢與電量都是讀取；原廠程式之後寫入的「軟體使用中」不送。
fn kone_air(link: &mut dyn Link, wired: bool) -> LinkResult<State> {
    if !wired {
        let poll = Poll {
            first: 90,
            gap: 50,
            reads: 20,
        };
        let mut online = false;
        for what in [0x04, 0x05] {
            let reply = poll.ask(link, &[0x06, 0x00, 0x00, what], |r| {
                (byte(r, 0)? == 0x06 && byte(r, 3)? != 0).then(|| Some((r[3], byte(r, 13)?)))?
            })?;
            match reply {
                None => return Ok(State::Silent),
                Some((0x08, value)) => online = value == 1,
                Some(_) => return Ok(State::Unfit),
            }
        }
        if !online {
            return Ok(State::Away);
        }
    }
    let target = u8::from(!wired);
    let poll = Poll {
        first: 90,
        gap: 25,
        reads: 36,
    };
    let state = poll.ask(link, &[0x06, target, 0x44, 0x07], |r| {
        if byte(r, 0)? != 0x06 || byte(r, 2)? != 0x44 {
            return None;
        }
        match byte(r, 3)? {
            0x08 if r[1] == target => Some(level(byte(r, 7)?, Some(byte(r, 6)? == 0))),
            // 拒絕
            0x0C => Some(State::Mute),
            _ => None,
        }
    })?;
    Ok(state.unwrap_or(State::Silent))
}

fn starlight(link: &mut dyn Link) -> LinkResult<State> {
    let mut ask = |what: u8| {
        once(480).ask(link, &[0x01, 0x02, 0x80 | what], |r| {
            let count = usize::from(byte(r, 3)?);
            (byte(r, 0)? == 0x02 && byte(r, 2)? & 0x7F == what && count > 0)
                .then(|| r.get(4..4 + count).map(<[u8]>::to_vec))?
        })
    };
    match ask(0x24)?.as_deref() {
        None => return Ok(State::Silent),
        Some([0, ..]) => return Ok(State::Away),
        Some(_) => {}
    }
    let Some(data) = ask(0x26)? else {
        return Ok(State::Mute);
    };
    let charging = ask(0x25)?.and_then(|data| data.first().map(|value| *value == 1));
    Ok(match (&data[..], word_le(&data, 0)) {
        // 只給電壓的韌體
        ([_, _], Some(millivolts @ 1..=5_000)) => {
            State::of(cell_level(millivolts).charging(charging))
        }
        ([_, _], _) => State::Unfit,
        ([percent, ..], _) => level(*percent, charging),
        _ => State::Silent,
    })
}

fn gamebooster(link: &mut dyn Link, mark: u8, first: u64) -> LinkResult<State> {
    let number = number(link);
    let poll = Poll {
        first,
        gap: 80,
        reads: 5,
    };
    let mut asleep = false;
    let request = [0x06, 0x00, mark, 0x81, number, 0x00, 0x00, 0x00, 0x03];
    let state = poll.ask(link, &request, |r| {
        asleep = r.len() > 1 && r[1..].iter().all(|b| *b == 0);
        let fine = r.starts_with(&[0x06, 0x00, mark, 0x81, number]) && byte(r, 8)? != 0;
        let (online, value) = (byte(r, 9)?, byte(r, 10)?);
        fine.then(|| {
            if online == 1 {
                flagged(value)
            } else {
                State::Away
            }
        })
    })?;
    let quiet = if asleep { State::Away } else { State::Silent };
    Ok(state.unwrap_or(quiet))
}

fn mg6(p: &[u8]) -> Option<State> {
    if byte(p, 0)? & 0x1F != 1 || byte(p, 1)? & 0x0F != 1 || byte(p, 2)? != 0x02 {
        return None;
    }
    if byte(p, 3)? & 0x10 == 0 {
        return Some(State::Away);
    }
    let percent = u8::try_from(word_le(p, 6)?).unwrap_or(u8::MAX);
    Some(level(percent, Some(byte(p, 10)? != 0)))
}

/// 同一個產品 ID 有兩種內容，由第 2、3 個位元組決定。
fn push_04(r: &[u8]) -> Option<State> {
    let (state, name) = match *r {
        [0x04, _, 0x02, 0x02, percent @ 1..=100, ..] => (level(percent, None), "EWEADN X23 Pro"),
        // 舊值
        [0x04, 0, 0x01, 0x01, ..] => return Some(State::Away),
        [0x04, _, 0x01, 0x01, percent @ 1..=100, charging, ..] => {
            (level(percent, Some(charging == 1)), "Solakaka SM809 Pro")
        }
        _ => return None,
    };
    Some(match state {
        State::Level(reading) => State::Level(Reading {
            name: Some(name.to_string()),
            ..reading
        }),
        other => other,
    })
}

/// SC580 的集合；同一組產品 ID 有它時，另外兩種舊格式都不問。
pub const SC580_SPOT: Spot = Spot::exact(0xFF02, 0x0000).both(0x00, exactly(33));

pub fn entries() -> Vec<Entry> {
    const KONE: &[Model] = &[
        ("ROCCAT", "Kone XP Air", &[0x1E7D_2CB6], &[0x1E7D_2CB2]),
        ("Turtle Beach", "Kone XP Air", &[0x10F5_5017], &[]),
    ];
    const STARLIGHT: &[Model] = &[(
        "Finalmouse",
        "Starlight X",
        &[0x361D_0300, 0x361D_0301],
        &[],
    )];
    const BOOSTER: &[Model] = &[
        ("AULA", "SC580 EVO", &[0xB6A4_40C1], &[]),
        ("EGA", "M15", &[], &[0x36A4_4080]),
        ("EWEADN", "G2 SE", &[0xB6A4_4091], &[]),
        ("Fantech", "KANATA WG9RD", &[0xB6A4_40A1], &[]),
        (
            "GAMEBOOSTER",
            "GB-WM18W",
            &[0x36A4_4001, 0xB6A4_4001],
            &[0x36A4_4000, 0xB6A4_4000],
        ),
        ("", "GPW-II", &[0x36A4_4081], &[]),
        ("SXS", "W908 / W909", &[0xB6A4_4101], &[0xB6A4_4100]),
    ];
    const FURYCUBE: &[Model] = &[("FURYCUBE", "G11", &[0xB832_0011], &[0xB832_0010])];
    const MOTOSPEED: &[Model] = &[
        (
            "Motospeed",
            "X6",
            &[0x0BDA_FFE1, 0x0BDA_FFE5, 0x0BDA_FFF2],
            &[],
        ),
        ("Motospeed", "L7 Mix 8K", &[0x0BDA_FFE6], &[]),
        ("Motospeed", "AGM535R", &[0x0BDA_FFE7], &[]),
    ];
    let make = |style, spot| seen(Mouse, Odm::SingleMore(style), spot);
    let known = |style, spot| public(Mouse, Odm::SingleMore(style), spot).untested();
    let plain = |spot: Spot| spot.both(0x00, exactly(65));
    let booster = |mark, first| {
        let spot = Spot::exact(0xFF01, 0x0001).mi(2).feat(0x06, exactly(41));
        make(Style::GameBooster { mark, first }, spot)
    };
    let kone = Spot::exact(0xFF03, 0xFF00).mi(2).feat(0x06, exactly(30));
    let mi = Spot::exact(0xFF03, 0x0000).both(0x00, exactly(33));
    let starlight = Spot::page(0xFF00)
        .out(0x01, exactly(64))
        .answer(0x02, exactly(64));
    let push = Spot::exact(0x000A, 0x0000).mi(1).answer(0x04, exactly(32));
    let moto = Spot::exact(0xFFC1, 0x0001)
        .mi(4)
        .out(0xB5, exactly(64))
        .answer(0xB4, exactly(64));
    [
        models(
            make(Style::MiPro, mi),
            &[("小米", "滑鼠 4 Pro", &[0x2717_50FC], &[])],
        ),
        models(
            known(Style::Sc580, SC580_SPOT),
            &[("AULA", "SC580", &[0x089D_062F], &[0x088D_062E])],
        ),
        models(known(Style::KoneAir, kone), KONE),
        models(
            make(Style::KoneProAir, plain(Spot::page(0xFF00))),
            &[("ROCCAT", "Kone Pro Air", &[0x1E7D_2C8E], &[])],
        ),
        models(
            make(Style::KoneProAir, plain(Spot::page(0xFF13)).mi(1)),
            &[("ROCCAT", "Kone Pro Air", &[], &[0x1E7D_2C92])],
        ),
        models(make(Style::StarlightX, starlight), STARLIGHT),
        models(booster(0x00, 80), BOOSTER),
        models(booster(0x10, 310), FURYCUBE),
        models(
            make(Style::Mg6, plain(Spot::exact(0xFF00, 0x0001))),
            &[("Royal Kludge", "MG6 Pro", &[0x2E3C_00A6, 0x2E3C_00E6], &[])],
        ),
        models(
            make(Style::Mg6, plain(Spot::exact(0xFFF2, 0x0001))),
            &[("Royal Kludge", "MG6 Pro", &[], &[0x2E3C_00A5, 0x2E3C_00E5])],
        ),
        models(
            public(Mouse, Odm::SingleMore(Style::Push04), push),
            &[("", "無線滑鼠", &[0x04F3_026F], &[0x04F3_026E])],
        ),
        models(
            make(Style::Fnatic, plain(Spot::exact(0x00FF, 0x0001)).mi(1)),
            &[("FNATIC", "BOLT", &[0x2F0E_0203], &[])],
        ),
        models(known(Style::Motospeed, moto), MOTOSPEED),
        vgn(),
    ]
    .concat()
}

/// VGN HUB 清單上的接收器；接著充電線時電量不重要，有線的產品 ID 不列。
fn vgn() -> Vec<Entry> {
    const COMPX: &[Model] = &[
        ("VGN", "無線滑鼠", &[0x3554_FB49, 0x3554_FB58], &[]),
        ("VGN", "UFO Pro", &[0x3554_FB4A], &[]),
        ("VGN", "UFO Ultra", &[0x3554_FB4B], &[]),
        ("VGN", "F1 SE", &[0x3554_FB50], &[]),
        ("VGN", "Y2 Master", &[0x3554_FB52], &[]),
        ("VGN", "Y2 Pro Max", &[0x3554_FB54], &[]),
        ("VGN", "F2 Master", &[0x3554_FB56], &[]),
        ("VGN", "F2 MasterGT", &[0x391D_102D], &[]),
        ("VGN", "3 MINI SE+", &[0x391D_1039], &[]),
        ("VGN", "", &[0x391D_1A05], &[]),
        ("VGN", "3 MasterGT", &[0x391D_1A1A], &[]),
        ("VGN", "Y2 V2 MasterGT", &[0x391D_1A2F], &[]),
        ("VGN", "F2 Turbo", &[0x391D_1A30], &[]),
        ("VGN", "F2 Turbo+", &[0x391D_1A31], &[]),
    ];
    const DIRECT: &[Model] = &[
        ("VGN", "Dragonfly 3 Turbo", &[0x391D_1A20], &[]),
        ("VGN", "Dragonfly 3 Turbo+", &[0x391D_1A21], &[]),
        ("VGN", "Dragonfly F1 V5 Turbo", &[0x391D_1A22], &[]),
        ("VGN", "Dragonfly 3 MINI Turbo", &[0x391D_1A35], &[]),
        ("VGN", "F1 V5 Air Turbo", &[0x391D_1A3B], &[]),
        ("VGN", "F1 V5 Air Turbo+", &[0x391D_1A3C], &[]),
        ("VGN", "3 RT+", &[0x391D_1A3E], &[]),
    ];
    const FRAME: &[Model] = &[
        ("VGN", "Dragonfly 3 SE", &[0x391D_1A01], &[]),
        ("VGN", "Dragonfly 3 Pro", &[0x391D_1A03], &[]),
    ];
    const NEON: &[Model] = &[
        ("VGN", "Neon75 Extreme", &[0x3151_5055], &[]),
        ("VGN", "Neon75 Air", &[0x391D_2A05], &[]),
        ("VGN", "Neon75 Turbo", &[0x391D_2A07], &[]),
    ];
    let make = |style, spot| seen(Mouse, style, spot);
    let direct = Spot::exact(0xFFC1, 0x0001)
        .out(0xB3, exactly(64))
        .answer(0xB4, exactly(64));
    let extreme = Spot::exact(0xFFA0, 0x0002)
        .out(0xA0, exactly(64))
        .answer(0xA1, exactly(64));
    let frame = Spot::exact(0xFF01, 0x0010)
        .both(0x00, exactly(65))
        .feat_len(0);
    let neon = seen(
        Keyboard,
        Odm::RongYuan(rongyuan::Style::Receiver { prefers_new: true }),
        Spot::exact(0xFFFF, 0x0002).feat(0x00, exactly(65)),
    );
    [
        models(
            make(
                Odm::Compx(compx::Style::Atk8k),
                Spot::exact(0xFF02, 0x0002).both(0x08, exactly(17)),
            ),
            COMPX,
        ),
        models(
            make(
                Odm::Keychron(keychron::Style::Direct { charging: false }),
                direct,
            ),
            DIRECT,
        ),
        models(
            make(
                Odm::Extreme(extreme::Style::Extreme { strict: true }),
                extreme,
            ),
            &[("VGN", "Falcon 3 Extreme", &[0x391D_1A2A], &[])],
        ),
        models(make(Odm::Frame55(frame55::Style::McHose), frame), FRAME),
        models(neon.rest(10), NEON),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::Protocol;
    use crate::testing::{Script, only, padded, read_as, read_entry, state};

    const PROTOCOL: Protocol = Protocol::Odm(Odm::SingleMore(Style::Sc580));

    #[test]
    fn output_examples() {
        type Case<'a> = ((u16, u16), &'a [u8], &'a [u8], u8, Option<bool>);
        let mut moto = vec![0; 64];
        (moto[0], moto[1], moto[20]) = (0xB4, 6, 0xD5);
        let cases: [Case; 8] = [
            (
                (0x2717, 0x50FC),
                &[0, 0, 0x16],
                &[0, 0, 0x16, 2, 1, 0x48],
                72,
                None,
            ),
            (
                (0x2717, 0x50FC),
                &[0, 0, 0x16],
                &[0, 0x16, 2, 1, 0x0B],
                11,
                None,
            ),
            (
                (0x1E7D, 0x2C8E),
                &[0, 0x90, 0x0A],
                &[0, 0x90, 0x0A, 4, 0, 0, 0x39],
                57,
                None,
            ),
            (
                (0x2E3C, 0x00A6),
                &[0, 1, 1, 2, 1],
                &[0, 1, 1, 2, 0x10, 0x7A, 0x0F, 0x45, 0],
                69,
                Some(false),
            ),
            (
                (0x2E3C, 0x00A5),
                &[0, 1, 1, 2, 1],
                &[0, 1, 1, 2, 0x10, 0xA0, 0x0F, 0x58, 0, 0, 0, 1],
                88,
                Some(true),
            ),
            ((0x2F0E, 0x0203), &[0, 0x0C], &[0, 0x0C, 0x5E], 94, None),
            ((0x2F0E, 0x0203), &[0, 0x0C], &[0, 0x0C, 0x11], 17, None),
            ((0x0BDA, 0xFFE1), &[0xB5, 6], &moto, 85, Some(true)),
        ];
        for ((vendor, product), request, reply, percent, charging) in cases {
            let mut link = Script::new().expect(request, &[&padded(reply, 64)]);
            let got = only(read_as(vendor, product, &mut link));
            assert_eq!(
                (got.percent, got.charging),
                (Some(percent), charging),
                "{vendor:04X}:{product:04X}"
            );
        }
        let asleep = padded(&[0, 0x90, 0x0A, 3], 65);
        let mut link = Script::new().expect(&[0, 0x90, 0x0A], &[&asleep]);
        assert_eq!(state(read_as(0x1E7D, 0x2C8E, &mut link)), State::Away);
    }

    #[test]
    fn sc580_checks_the_sum_and_hides_the_charging_value() {
        let frame = |stage, percent, check| {
            let mut r = vec![0; 33];
            r[1] = 0x30;
            r[5..9].copy_from_slice(b"M137");
            (r[13], r[14], r[15], r[32]) = (stage, percent, 1, check);
            r
        };
        let ask = |r: &[u8]| {
            let mut link = Script::new().expect(&[0, 0x30, 0, 1], &[r]);
            let entry = crate::registry::entries()
                .iter()
                .find(|e| e.product == 0x062F && e.protocol == PROTOCOL)
                .expect("SC580");
            state(read_entry(entry, crate::Bus::Usb, &[], &mut link))
        };
        let push = padded(&[0, 0xD1, 1, 0x40, 0], 33);
        assert_eq!(ask(&push), level(64, Some(false)));
        assert_eq!(ask(&frame(0, 0x52, 0x3B)), level(82, Some(false)));
        let charging = State::of(Reading::unknown_level(Some(true)));
        assert_eq!(ask(&frame(1, 0x64, 0x4E)), charging);
        assert_eq!(ask(&frame(0, 0x52, 0x3C)), State::Silent);
    }

    #[test]
    fn kone_xp_air_asks_only_the_three_reads() {
        let mut there = vec![0; 30];
        (there[0], there[3], there[13]) = (6, 8, 1);
        let mut link = Script::new()
            .expect_feature(&[6, 0, 0, 4])
            .fetch(6, &there)
            .expect_feature(&[6, 0, 0, 5])
            .fetch(6, &there)
            .expect_feature(&[6, 1, 0x44, 7])
            .fetch(6, &[6, 1, 0x44, 8, 3, 0, 1, 0x46]);
        let got = only(read_as(0x1E7D, 0x2CB6, &mut link));
        assert_eq!((got.percent, got.charging), (Some(70), Some(false)));
        let mut link = Script::new()
            .expect_feature(&[6, 0, 0x44, 7])
            .fetch(6, &[6, 0, 0x44, 8, 3, 0, 0, 0x5A]);
        let got = only(read_as(0x1E7D, 0x2CB2, &mut link));
        assert_eq!((got.percent, got.charging), (Some(90), Some(true)));
    }

    #[test]
    fn starlight_and_gamebooster_examples() {
        let mut link = Script::new()
            .expect(&[1, 2, 0xA4], &[&[2, 3, 0x24, 1, 1]])
            .expect(&[1, 2, 0xA6], &[&[2, 5, 0x26, 3, 0x4A, 0x12, 0x0F]])
            .expect(&[1, 2, 0xA5], &[&[2, 3, 0x25, 1, 1]]);
        let got = only(read_as(0x361D, 0x0300, &mut link));
        assert_eq!((got.percent, got.charging), (Some(74), Some(true)));
        let mut link = Script::new().expect(&[1, 2, 0xA4], &[&[2, 3, 0x24, 1, 0]]);
        assert_eq!(state(read_as(0x361D, 0x0300, &mut link)), State::Away);

        for (value, percent, charging) in [(0x4C, 76, false), (0x9E, 30, true)] {
            let reply = [6, 0, 0, 0x81, 1, 0, 0, 0, 3, 1, value];
            let mut link = Script::new()
                .expect_feature(&[6, 0, 0, 0x81, 1, 0, 0, 0, 3])
                .fetch(6, &reply);
            let got = only(read_as(0xB6A4, 0x40C1, &mut link));
            assert_eq!((got.percent, got.charging), (Some(percent), Some(charging)));
        }
    }

    #[test]
    fn the_04_pushes_choose_the_product() {
        let of = |r: &[u8]| push_04(r);
        let Some(State::Level(x23)) = of(&[4, 1, 2, 2, 0x53]) else {
            unreachable!()
        };
        assert_eq!(x23.percent, Some(83));
        assert_eq!(x23.name.as_deref(), Some("EWEADN X23 Pro"));
        let Some(State::Level(sm809)) = of(&[4, 1, 1, 1, 0x2A, 1]) else {
            unreachable!()
        };
        assert_eq!((sm809.percent, sm809.charging), (Some(42), Some(true)));
        assert_eq!(of(&[4, 0, 1, 1, 0x2A, 0]), Some(State::Away));
        assert_eq!(of(&[4, 1, 3, 3, 0x2A, 0]), None);
    }
}
