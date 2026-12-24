//! `PixArt` 系：EWEADN S9 與 VALKYRIE 的報告 03，以及 AULA SC900 Pro 與 INCOTT 的被動報告 09。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::{Model, Poll, Style as Odm, flagged, is_cable, listen, models, public, seen};
use crate::engine::Access;
use crate::link::{Link, LinkResult, byte, sum};
use crate::reading::State;
use crate::registry::{Entry, Place, Scene, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    S9,
    Valkyrie,
    /// 約每 2 秒主動送出一次
    Push,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::Push => Access::Standby,
            _ => Access::FeatureOnly,
        }
    }
}

fn request(command: &[u8]) -> [u8; 8] {
    let mut request = [0; 8];
    request[0] = 0x03;
    request[2] = 0x50;
    request[4..4 + command.len()].copy_from_slice(command);
    request[1] = sum(&request[2..]);
    request
}

const ONLINE: &[u8] = &[0x01, 0x47];
const BATTERY: &[u8] = &[0x02, 0x4F, 0x81];

fn battery(r: &[u8]) -> Option<State> {
    let fine = byte(r, 0)? == 0x03 && byte(r, 2)? == 0 && byte(r, 4)? == 0x02;
    // 型號頁留下的回覆
    let model_page = r.get(8..13)? == [0x09, 0, 0, 0, 0];
    (fine && !model_page).then(|| flagged(r[6]))
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    match style {
        Style::S9 => {
            let poll = Poll {
                first: 50,
                gap: 50,
                reads: 5,
            };
            let mut online = None;
            if !is_cable(scene) {
                online = poll.ask(link, &request(ONLINE), |r| {
                    let fine = byte(r, 0)? == 0x03 && byte(r, 2)? == 0 && byte(r, 4)? == 0x01;
                    fine.then(|| byte(r, 6))?
                })?;
                match online {
                    Some(1) => link.pause(30)?,
                    Some(_) => return Ok(State::Away),
                    None => return Ok(State::Silent),
                }
            }
            let quiet = if online.is_some() {
                State::Mute
            } else {
                State::Silent
            };
            Ok(poll.ask(link, &request(BATTERY), battery)?.unwrap_or(quiet))
        }
        Style::Valkyrie => {
            let poll = Poll {
                first: 25,
                gap: 25,
                reads: 3,
            };
            let state = poll.ask(link, &request(BATTERY), battery)?;
            Ok(state.unwrap_or(State::Silent))
        }
        Style::Push => listen(link, scene, 4_500, |r| {
            let [0x09, value, stage, ..] = *r else {
                return None;
            };
            // DPI 段與回報率段超出範圍就不是這種封包
            let fine = stage >> 4 <= 5 && stage & 0x0F <= 6 && matches!(value & 0x7F, 1..=100);
            fine.then(|| flagged(value))
        }),
    }
}

pub fn entries() -> Vec<Entry> {
    const S9_CABLE: &[Model] = &[
        ("EWEADN", "S9 Max", &[], &[0x372E_105E]),
        ("EWEADN", "S9 Pro", &[], &[0x372E_1029]),
        ("EWEADN", "S9 Ultra", &[], &[0x372E_1027]),
        ("EWEADN", "S9 Ultra+", &[], &[0x372E_108D]),
    ];
    const VK: &[Model] = &[
        ("Valkyrie", "VK M3", &[0x374A_A313], &[0x374A_A312]),
        ("Valkyrie", "VK M3 Pro", &[0x374A_A316], &[0x374A_A315]),
    ];
    const INCOTT: &[Model] = &[("INCOTT", "無線滑鼠", &[0x093A_522C], &[0x093A_622C])];
    const GENERIC: &[Model] = &[("", "無線滑鼠", &[0x093A_522C], &[0x093A_622C])];
    let settings = Spot::exact(0xFF00, 0x0001);
    let s9 = settings.feat(0x03, exactly(64));
    let radio = seen(Mouse, Odm::PixArt(Style::S9), s9.mi(2).in_len(0).out_len(0));
    let s9_radio =
        |id: &'static [u32], text| models(radio.text(text), &[("EWEADN", "S9", id, &[])]);
    let push = Spot::exact(0xFF05, 0x0001).answer(0x09, exactly(33));
    let listening = |spot| public(Mouse, Odm::PixArt(Style::Push), spot);
    let incott = Entry {
        place: Place::Prefer(
            Spot::page(0xFF05).answer(0x09, exactly(33)),
            Spot::page(0xFF00).answer(0x09, exactly(33)),
        ),
        ..listening(push)
    };
    [
        s9_radio(&[0x372E_1026], Text::OneOf(&["EWEADN S9"])),
        s9_radio(&[0x372E_1033, 0x372E_1055], Text::Any),
        s9_radio(&[0x372E_103D], Text::Both("PIXART", "Gaming 2.4G")),
        models(seen(Mouse, Odm::PixArt(Style::S9), s9), S9_CABLE),
        models(
            seen(
                Mouse,
                Odm::PixArt(Style::Valkyrie),
                settings.feat(0x03, exactly(65)),
            ),
            VK,
        ),
        models(
            listening(push.mi(3)).text(Text::OneOf(&["SC900PRO", "SC900 Pro"])),
            &[("AULA", "SC900 Pro", &[0x093A_522C], &[])],
        ),
        models(incott.text(Text::Has(&["INCOTT"])), INCOTT),
        // 這組字串很常見，不寫品牌
        models(
            listening(push.mi(2).out_len(33)).text(Text::Both("PIXART", "Wireless Gaming Mouse")),
            GENERIC,
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    /// 規格範例：連線檢查碼 98、電量檢查碼 22；70% 充電。
    #[test]
    fn s9_asks_twice_and_skips_the_model_page() {
        assert_eq!(request(ONLINE), [3, 0x98, 0x50, 0, 1, 0x47, 0, 0]);
        assert_eq!(request(BATTERY), [3, 0x22, 0x50, 0, 2, 0x4F, 0x81, 0]);
        let online = padded(&[3, 0, 0, 0, 1, 0, 1], 64);
        let model = padded(&[3, 0, 0, 0, 2, 0, 0x32, 0, 9, 0, 0, 0, 0, 0x0E], 64);
        let level = padded(&[3, 0, 0, 0, 2, 0, 0xC6], 64);
        let mut link = Script::new()
            .expect_feature(&request(ONLINE))
            .fetch(3, &online)
            .expect_feature(&request(BATTERY))
            .fetch(3, &model)
            .fetch(3, &level);
        let reading = only(read_as(0x372E, 0x1026, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(70), Some(true)));

        let mut asleep = Script::new()
            .expect_feature(&request(ONLINE))
            .fetch(3, &padded(&[3, 0, 0, 0, 1], 64));
        assert_eq!(state(read_as(0x372E, 0x1026, &mut asleep)), State::Away);
    }

    #[test]
    fn valkyrie_has_no_online_question() {
        let mut link = Script::new()
            .expect_feature(&request(BATTERY))
            .fetch(3, &padded(&[3, 0, 1, 0, 2, 0, 50], 65))
            .fetch(3, &padded(&[3, 0, 0, 0, 2, 0, 50], 65));
        assert_eq!(only(read_as(0x374A, 0xA313, &mut link)).percent, Some(50));
    }

    /// 規格範例：74% 充電。
    #[test]
    fn pushes_are_checked_for_plausibility() {
        let mut link = Script::new().queued(&padded(&[9, 0xCA, 0x24], 33));
        let reading = only(read_as(0x093A, 0x522C, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(74), Some(true)));
        for bad in [
            [9, 0xCA, 0x64],
            [9, 0xCA, 0x27],
            [9, 0, 0x24],
            [9, 0x7F, 0x24],
        ] {
            let mut link = Script::new().queued(&padded(&bad, 33));
            assert_eq!(state(read_as(0x093A, 0x522C, &mut link)), State::Silent);
            assert_eq!(link.sent().len(), 0);
        }
    }
}
