//! Bytech 鍵盤（RK、KZZI、VGN、MCHOSE、ATK 有線）。
//!
//! 查詢會重設鍵盤的睡眠計時，因此只在剛接上、收到「已連線」事件或久無讀數時問一次，
//! 其餘時間只聽鍵盤主動送出的事件。

use deskkit_common::WirelessDeviceKind::Keyboard;

use super::{Model, Style as Odm, Talk, level, models, public, seen};
use crate::engine::Access;
use crate::link::{Link, LinkResult, body, byte, sum};
use crate::reading::State;
use crate::registry::{Entry, Scene, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// 20 位元組，報告 13
    Short,
    /// 高風險的共用接收器：任何寫入都可能閃燈或重送按鍵，只能聽
    ShortListen {
        /// 只採長度為 4 的事件（iLovbee B98 插線時會送出不實的數值）
        only_long: bool,
    },
    /// 64 位元組，指令 87
    Long,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::ShortListen { .. } => Access::Standby,
            _ => Access::Converse,
        }
    }
}

/// 從鍵盤收到的一份報告。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    Level(State),
    Connected,
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let accept = |r: &[u8]| match style {
        Style::Short => short(r, true),
        Style::ShortListen { only_long } => {
            short(r, false).filter(|_| !only_long || byte(r, 4) == Some(4))
        }
        Style::Long => long(body(r)),
    };
    // 依序看過佇列中的事件：「已連線」之後若沒有電量就再問一次
    let mut state = None;
    let mut connected = false;
    for _ in 0..2_048 {
        let Some(report) = link.receive(0)? else {
            break;
        };
        match accept(&report) {
            Some(Event::Level(new)) => {
                connected = false;
                state = Some(new);
            }
            Some(Event::Connected) => {
                connected = true;
                state = None;
            }
            None => {}
        }
    }
    let asks = style.access() == Access::Converse;
    if asks && state.is_none() && (scene.fresh || connected || scene.last.is_none()) {
        let talk = Talk {
            tries: 1,
            gap: 0,
            window: 5 * 200,
        };
        let answer = |r: &[u8]| match accept(r)? {
            Event::Level(state) => Some(state),
            Event::Connected => None,
        };
        state = match style {
            Style::Long => talk.ask(link, &long_request(), answer)?,
            _ => talk.ask(link, &short_request(), answer)?,
        };
    }
    Ok(state.unwrap_or(State::Silent))
}

fn short_request() -> [u8; 20] {
    let mut request = [0; 20];
    request[..3].copy_from_slice(&[0x13, 0x4A, 0x01]);
    request[19] = sum(&request);
    request
}

/// 旗標的高 4 位元為充電；低 4 位元的「已滿」拔線後可能仍留著，不單獨採用。
fn short(r: &[u8], replies: bool) -> Option<Event> {
    if r.len() != 20 || sum(&r[..19]) != r[19] {
        return None;
    }
    match *r {
        [0x13, 0x4A, 0x01, 0x00, length, percent, flags, ..]
            if replies && matches!(length & 0x0F, 2..=14) =>
        {
            Some(Event::Level(level(percent, Some(flags >> 4 == 1))))
        }
        [
            0x13,
            0x0A,
            0x01,
            0x00,
            3..=255,
            0x05,
            percent @ 1..=100,
            flags,
            ..,
        ] if flags & 0xEE == 0 => Some(Event::Level(level(percent, Some(flags >> 4 == 1)))),
        [0x13, 0x0A, 0x01, 0x00, 2..=255, 0x02, online, ..] => Some(if online == 0 {
            Event::Level(State::Away)
        } else {
            Event::Connected
        }),
        _ => None,
    }
}

fn long_request() -> [u8; 64] {
    let mut request = [0; 64];
    (request[1], request[4]) = (0x87, 0x01);
    request[63] = !sum(&request);
    request
}

fn long(p: &[u8]) -> Option<Event> {
    let reading = |percent, flags: u8| {
        Some(Event::Level(level(
            percent,
            Some(flags >> 4 != 0 || flags & 0x0F != 0),
        )))
    };
    match *p {
        [0x87, 0x00, _, 0x01, 0x00, _, percent, flags, ..]
        | [0xFE, 0x05, percent @ 1..=100, flags, ..] => reading(percent, flags),
        [0x0A, _, _, _, 0x02, 0, ..] => Some(Event::Level(State::Away)),
        [0x0A, _, _, _, 0x02, 1, ..] => Some(Event::Connected),
        _ => None,
    }
}

pub fn entries() -> Vec<Entry> {
    const FF02: &[Model] = &[
        (
            "",
            "2.4G 無線鍵盤",
            &[
                0x258A_0150,
                0x258A_01BB,
                0x258A_0233,
                0x379A_A002,
                0x379A_A006,
                0x379A_A009,
            ],
            &[],
        ),
        ("VGN", "N75 V2", &[0x391D_2A01], &[]),
        ("VGN", "V108", &[0x391D_2A02], &[]),
        ("VGN", "V87 V2", &[0x258A_027B], &[]),
        ("VGN", "V98Pro V3", &[0x258A_024F, 0x258A_027F], &[]),
    ];
    const LONG: &[Model] = &[
        ("ATK", "A87 Ultra", &[], &[0x373B_1241]),
        ("ATK", "A98 Ultra", &[], &[0x373B_1243]),
        ("ATK", "V75X Ultra", &[], &[0x373B_1247]),
        ("AULA", "HERO Air", &[], &[0x372E_103E]),
        ("LEOBOG", "Hi87 Pro", &[0x258A_02D7], &[]),
        ("LEOBOG", "無線鍵盤", &[0x38A6_2336], &[]),
    ];
    const LONG_THIRD: &[Model] = &[
        ("VGN", "V98 Pro V4 8K", &[0x391D_2A03], &[0x391D_200B]),
        ("VGN", "V98 Pro V4 TIMI", &[0x391D_2A0A], &[0x391D_201C]),
    ];
    const RECEIVER: &[Model] = &[("", "2.4G 無線鍵盤", &[0x3554_FA09], &[])];

    let twenty = |spot: Spot| spot.both(0x13, exactly(20));
    let ff02 = twenty(Spot::exact(0xFF02, 0x0002));
    let short = |spot| public(Keyboard, Odm::Bytech(Style::Short), spot);
    let set = Spot::exact(0xFF60, 0x0061).both(0x00, Some((64, 65)));
    let long = |spot| seen(Keyboard, Odm::Bytech(Style::Long), spot);
    let listen = |only_long, spot| {
        public(
            Keyboard,
            Odm::Bytech(Style::ShortListen { only_long }),
            spot,
        )
    };
    let one = |page, name, ids: &'static [u32]| {
        models(
            short(twenty(Spot::page(page))),
            &[("MCHOSE", name, ids, &[])],
        )
    };
    [
        models(short(ff02), FF02),
        one(0xFF04, "無線鍵盤", &[0x41E4_2001]),
        one(0xFF00, "無線鍵盤", &[0x41E4_2201]),
        one(0xFF02, "G87 V2", &[0x3837_201B]),
        models(long(set), LONG),
        models(long(set.mi(3)), LONG_THIRD),
        models(
            long(set.mi(1)),
            &[("VGN", "V98 Pro V4 1K", &[0x391D_2A04], &[])],
        ),
        models(
            long(set.mi(2)),
            &[("VGN", "V98 Pro V4 1K", &[], &[0x391D_200C])],
        ),
        models(listen(false, ff02), RECEIVER),
        models(
            listen(true, ff02.mi(1)).text(Text::Both("SIN", "2.4")),
            RECEIVER,
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, entry, only, padded, read_as, state};

    fn framed(head: &[u8]) -> Vec<u8> {
        let mut r = padded(head, 20);
        r[19] = sum(&r[..19]);
        r
    }

    fn again(link: &mut Script, fresh: bool, last: Option<u8>) -> State {
        let entry = entry(0x258A, 0x01BB, 0);
        let scene = Scene {
            entry,
            bus: crate::Bus::Usb,
            output_ids: &[],
            feature_ids: &[],
            fresh,
            last,
            try_unverified: false,
        };
        state(entry.read(link, &scene).expect("讀取"))
    }

    /// 規格範例：59% 充電（檢查碼 AB）、事件 42%（51）、中斷（24）。
    #[test]
    fn asks_once_and_then_only_listens() {
        assert_eq!(short_request()[19], 0x5E);
        let reply = framed(&[0x13, 0x4A, 1, 0, 2, 0x3B, 0x10]);
        assert_eq!(reply[19], 0xAB);
        let mut link = Script::new().expect(&short_request(), &[&reply]);
        let reading = only(read_as(0x258A, 0x01BB, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(59), Some(true)));

        let mut quiet = Script::new();
        assert_eq!(again(&mut quiet, false, Some(59)), State::Silent);
        assert_eq!(quiet.sent().len(), 0, "有讀數後不再問");

        let event = framed(&[0x13, 0x0A, 1, 0, 4, 5, 0x2A]);
        assert_eq!(event[19], 0x51);
        let mut link = Script::new().queued(&event);
        let expected = level(42, Some(false));
        assert_eq!(again(&mut link, false, Some(59)), expected);
        assert_eq!(link.sent().len(), 0);

        let gone = framed(&[0x13, 0x0A, 1, 0, 4, 2, 0]);
        assert_eq!(gone[19], 0x24);
        let back = framed(&[0x13, 0x0A, 1, 0, 4, 2, 1]);
        let mut link = Script::new().queued(&gone);
        assert_eq!(again(&mut link, false, Some(59)), State::Away);
        let mut link = Script::new()
            .queued(&gone)
            .queued(&back)
            .expect(&short_request(), &[&reply]);
        assert_eq!(again(&mut link, false, Some(59)), level(59, Some(true)));
    }

    #[test]
    fn the_risky_receiver_is_never_written_to() {
        let event = framed(&[0x13, 0x0A, 1, 0, 3, 5, 0x2A]);
        for nth in [0, 1] {
            let entry = entry(0x3554, 0xFA09, nth);
            assert!(entry.is_passive());
            let mut link = Script::new().queued(&event);
            let got = crate::testing::read_entry(entry, crate::Bus::Usb, &[], &mut link);
            let expected = if nth == 0 {
                level(42, Some(false))
            } else {
                State::Silent
            };
            assert_eq!(state(got), expected);
            assert_eq!(link.sent().len(), 0);
        }
    }

    #[test]
    fn broken_short_reports() {
        let good = framed(&[0x13, 0x4A, 1, 0, 2, 0x3B, 0x10]);
        assert!(short(&good, true).is_some());
        assert_eq!(short(&good[..19], true), None);
        let mut bad = good;
        bad[5] = 60;
        assert_eq!(short(&bad, true), None);
        // 旗標含有不該出現的位元
        assert_eq!(short(&framed(&[0x13, 0x0A, 1, 0, 4, 5, 42, 2]), true), None);
    }

    /// 規格範例：94% 放電（請求檢查碼 77）。
    #[test]
    fn long_frames() {
        assert_eq!(long_request()[63], 0x77);
        let reply = padded(&[0, 0x87, 0, 0, 1, 0, 0, 0x5E], 64);
        let mut link = Script::new().expect(&long_request(), &[&reply]);
        let reading = only(read_as(0x38A6, 0x2336, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(94), Some(false)));
        assert_eq!(long(&[0x0A, 0, 0, 0, 2, 1]), Some(Event::Connected));
        assert_eq!(long(&[0x87, 0, 0, 1]), None);
    }
}
