//! 55／AA 訊框協定（MCHOSE G 系列、VGN 蜻蜓、EWEADN X23）與 EWEADN 的另外兩種格式。

use deskkit_common::WirelessDeviceKind::{Keyboard, Mouse};

use super::{
    Model, Poll, Style as Odm, Talk, is_cable, level, listen, models, public, seen, staged,
};
use crate::engine::Access;
use crate::link::{Link, LinkResult, body, byte, sum};
use crate::reading::{Reading, State};
use crate::registry::{Entry, Scene, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// MCHOSE G 系列
    McHose,
    /// VGN F1 V2 SE：先問連線
    F1Se,
    /// 其他 VGN 與 X23
    Vgn,
    /// EWEADN X23 SE，輸出 65
    X23Se,
    /// EWEADN X23 SE，報告 ID F0
    X23SeF0,
    N87,
    /// 舊版 X23：接收器每 5 秒自行送出
    X23Old,
    /// EWEADN A5：520 位元組 feature
    A5,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::X23Old => Access::Standby,
            Self::A5 => Access::FeatureOnly,
            _ => Access::Converse,
        }
    }
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let talk = Talk {
        tries: 2,
        gap: 50,
        window: 5 * 200,
    };
    let patient = Talk {
        tries: 1,
        gap: 0,
        window: 3 * 1_000,
    };
    let state = match style {
        Style::McHose => {
            let request = [0x00, 0x55, 0x30, 0xA5, 0x0B, 0x2E, 0x01, 0x01, 0x01];
            talk.ask(link, &request, |r| usual(body(r)))?
        }
        Style::Vgn => {
            let request = [0x00, 0x55, 0x30, 0x01, 0x0B, 0x2E, 0x01, 0x01, 0x01];
            talk.ask(link, &request, |r| usual(body(r)))?
        }
        Style::F1Se => return f1_se(link, &talk, is_cable(scene)),
        Style::X23Se => {
            let request = [0x00, 0x55, 0x30, 0xA5, 0x2E, 0x2E];
            patient.ask(link, &request, |r| {
                let p = body(r);
                p.starts_with(&[0xAA, 0x30])
                    .then(|| x23_se(byte(p, 8)?, byte(p, 9)?))?
            })?
        }
        Style::X23SeF0 => {
            let request = [0xF0, 0x30, 0xA5, 0x0B, 0x2E, 0x01, 0x01, 0x01];
            patient.ask(link, &request, |r| {
                let at = match *r {
                    [0xF0, 0xAA | 0xF0, 0x30, ..] => 2,
                    [0xF0, _, 0xAA | 0xF0, 0x30, ..] => 3,
                    _ => return None,
                };
                x23_se(byte(r, at + 7)?, byte(r, at + 8)?)
            })?
        }
        Style::N87 => talk.ask(link, &[0xF0, 0x30, 0x02, 0x00, 0x02], |r| {
            (r.starts_with(&[0xF0, 0x30]) && byte(r, 9)? <= 2).then(|| level(r[8], Some(r[9] != 0)))
        })?,
        Style::X23Old => {
            return listen(link, scene, 5_300, |r| match *r {
                [0x04, 0, ..] => Some(State::Away),
                [0x04, _, _, _, percent @ 1..=100, stage, ..] => staged(percent, stage),
                _ => None,
            });
        }
        Style::A5 => a5(link, is_cable(scene))?,
    };
    Ok(state.unwrap_or(State::Silent))
}

/// `AA 30`：電量回覆，也會主動送出。
fn usual(p: &[u8]) -> Option<State> {
    let charging = byte(p, 9)?;
    (p.starts_with(&[0xAA, 0x30]) && charging <= 2).then(|| level(p[8], Some(charging != 0)))
}

fn x23_se(percent: u8, charging: u8) -> Option<State> {
    Some(level(percent, (charging != 0xFF).then_some(charging != 0)))
}

fn f1_se(link: &mut dyn Link, talk: &Talk, wired: bool) -> LinkResult<State> {
    if !wired {
        let online = talk.ask(link, &[0x00, 0x55, 0xED], |r| {
            let p = body(r);
            p.starts_with(&[0xAA, 0xED]).then(|| byte(p, 8))?
        })?;
        match online {
            None => return Ok(State::Silent),
            Some(0 | 1) => return Ok(State::Away),
            Some(_) => {}
        }
    }
    let state = talk.ask(link, &[0x00, 0x55, 0x30], |r| {
        let p = body(r);
        if byte(p, 1)? == 0xFA && byte(p, 8)? == 0xD0 {
            return Some(level(byte(p, 9)?, None));
        }
        // 充電時回報的百分比不可靠
        if p.starts_with(&[0xAA, 0x30]) && byte(p, 9)? == 1 {
            return Some(State::Level(Reading::unknown_level(Some(true))));
        }
        usual(p)
    })?;
    let quiet = if wired { State::Silent } else { State::Mute };
    Ok(state.unwrap_or(quiet))
}

fn a5(link: &mut dyn Link, wired: bool) -> LinkResult<Option<State>> {
    let poll = Poll {
        first: 20,
        gap: 20,
        reads: 2,
    };
    let request = |command: [u8; 5]| {
        let mut request = [0x09, 0, 0, 0, 0, 0, 0];
        request[2..].copy_from_slice(&command);
        request[1] = sum(&request[2..]);
        request
    };
    if !wired {
        let online = poll.ask(link, &request([0x07, 0, 1, 0, 1]), |r| {
            (byte(r, 0)? == 0x09 && byte(r, 2)? == 0x07).then(|| byte(r, 8))?
        })?;
        if online == Some(0) {
            return Ok(Some(State::Away));
        }
    }
    poll.ask(link, &request([0x09, 1, 1, 0, 1]), |r| {
        (byte(r, 0)? == 0x09 && byte(r, 2)? == 0x09)
            .then(|| byte(r, 8).map(|percent| level(percent, None)))?
    })
}

pub fn entries() -> Vec<Entry> {
    const G3: &[Model] = &[("MCHOSE", "G3 V2", &[0x3837_4245], &[0x3837_418C])];
    const VGN: &[Model] = &[
        ("VGN", "Dragonfly 3 SE", &[0x3837_4042], &[]),
        ("VGN", "Dragonfly F1 V2 Pro", &[0x391D_1A14], &[0x391D_1017]),
        (
            "VGN",
            "Dragonfly Y2 V2 Plus",
            &[0x391D_1A0A],
            &[0x391D_100B],
        ),
        ("VGN", "Dragonfly Y2 V2 Pro", &[0x391D_1A09], &[0x391D_100A]),
    ];
    const F1_SE: &[Model] = &[("VGN", "Dragonfly F1 V2 SE", &[0x391D_1A16], &[0x391D_1019])];
    const X23: &[Model] = &[("EWEADN", "X23 Pro", &[0xA8A5_2255], &[0xA8A4_2255])];
    const X23_SE: &[Model] = &[("EWEADN", "X23 SE", &[0xA8A5_2255], &[0xA8A4_2255])];
    const X23_OLD: &[Model] = &[(
        "EWEADN",
        "X23 Pro",
        &[0x04F3_026D, 0x04F3_026F],
        &[0x04F3_026E],
    )];
    const A5: &[Model] = &[("EWEADN", "A5 / Pro / Ultra", &[0x258A_0138], &[0x258A_0136])];
    const N87: &[Model] = &[("VGN", "N87", &[], &[0xA8A4_2355])];

    let set = Spot::exact(0xFF01, 0x0010);
    let make = |style, spot| seen(Mouse, Odm::Frame55(style), spot);
    let usual = set.both(0x00, Some((64, 65))).feat_len(0);
    let f1_se = set
        .mi(2)
        .out(0x00, exactly(65))
        .answer(0x00, Some((11, 65)))
        .feat_len(0);
    let x23_se = set.mi(2).feat_len(0);
    let named = |entry: Entry| entry.text(Text::OneOf(&["EWEADN X23SE"]));
    let old = Spot::vendor().answer(0x04, exactly(32));
    let a5 = Spot::exact(0xFF02, 0x0002).feat(0x09, exactly(520));
    [
        models(public(Mouse, Odm::Frame55(Style::McHose), usual), G3),
        models(make(Style::Vgn, usual), VGN),
        models(make(Style::F1Se, f1_se), F1_SE),
        // 同一個產品 ID 的 X23 SE 使用不同的請求，必須先讀到產品字串
        models(make(Style::Vgn, usual).text(Text::Without("X23SE")), X23),
        models(
            named(make(Style::X23Se, x23_se.both(0x00, exactly(65)))),
            X23_SE,
        ),
        models(
            named(make(Style::X23SeF0, x23_se.both(0xF0, exactly(64)))),
            X23_SE,
        ),
        models(make(Style::X23Old, old).held(), X23_OLD),
        models(make(Style::A5, a5), A5),
        models(
            seen(
                Keyboard,
                Odm::Frame55(Style::N87),
                set.both(0xF0, exactly(64)).feat_len(0),
            )
            .held(),
            N87,
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, entry, only, padded, read_as, read_entry, state};

    fn aa(what: u8, percent: u8, charging: u8) -> Vec<u8> {
        padded(&[0, 0xAA, what, 0, 0, 0, 0, 0, 0, percent, charging], 65)
    }

    /// 規格範例：48% 放電。
    #[test]
    fn the_usual_question() {
        let ask: &[u8] = &[0, 0x55, 0x30, 0xA5, 0x0B, 0x2E, 1, 1, 1];
        let mut link = Script::new().expect(ask, &[&aa(0x31, 9, 0), &aa(0x30, 0x30, 0)]);
        let reading = only(read_as(0x3837, 0x4245, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(48), Some(false)));
        assert_eq!(usual(&[0xAA, 0x30, 0, 0]), None);
        assert_eq!(usual(&aa(0x30, 48, 3)[1..]), None);
    }

    #[test]
    fn f1_se_asks_whether_the_mouse_is_there() {
        let ask: &[u8] = &[0, 0x55, 0xED];
        let mut away = Script::new().expect(ask, &[&aa(0xED, 1, 0)]);
        assert_eq!(state(read_as(0x391D, 0x1A16, &mut away)), State::Away);
        let mut link = Script::new()
            .expect(ask, &[&aa(0xED, 2, 0)])
            .expect(&[0, 0x55, 0x30], &[&aa(0x30, 80, 1)]);
        let reading = only(read_as(0x391D, 0x1A16, &mut link));
        assert_eq!((reading.percent, reading.charging), (None, Some(true)));
        let mut mute = Script::new().expect(ask, &[&aa(0xED, 2, 0)]);
        assert_eq!(state(read_as(0x391D, 0x1A16, &mut mute)), State::Mute);
    }

    #[test]
    fn x23_se_and_old_x23() {
        let framed = padded(&[0xF0, 0xAA, 0x30, 0, 0, 0, 0, 0, 0, 72, 0xFF], 64);
        let mut link = Script::new().expect(&[0xF0, 0x30, 0xA5, 0x0B, 0x2E, 1, 1, 1], &[&framed]);
        let se = entry(0xA8A5, 0x2255, 2);
        let reading = only(read_entry(se, crate::Bus::Usb, &[], &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(72), None));

        // 規格範例：85% 充電
        let old = padded(&[4, 1, 0, 0, 0x55, 1], 32);
        let mut link = Script::new().queued(&old);
        let reading = only(read_as(0x04F3, 0x026F, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(85), Some(true)));
        assert_eq!(link.sent().len(), 0);
    }

    /// 規格範例：73%。
    #[test]
    fn a5_uses_long_feature_reports() {
        let mut link = Script::new()
            .expect_feature(&[9, 9, 7, 0, 1, 0, 1])
            .fetch(9, &padded(&[9, 0, 7, 0, 0, 0, 0, 0, 1], 520))
            .expect_feature(&[9, 0x0C, 9, 1, 1, 0, 1])
            .fetch(9, &padded(&[9, 0, 9, 0, 0, 0, 0, 0, 0x49], 520));
        assert_eq!(only(read_as(0x258A, 0x0138, &mut link)).percent, Some(73));
    }
}
