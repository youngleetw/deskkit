//! Sonix 系鍵盤。多家廠商共用同一組產品 ID，產品字串相符才問。

use deskkit_common::WirelessDeviceKind::Keyboard;

use super::{Style as Odm, Talk, level, models, seen};
use crate::link::{Link, LinkResult, body, byte, sum};
use crate::reading::State;
use crate::registry::{Entry, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// `AA 10` 裝置資訊；`length` 是一次讀取的長度
    Info {
        length: u8,
    },
    /// 指令 20
    Command20,
    /// AULA F99 MAX：兩包 `AA 10`
    F99Max,
    Neos75,
    Alumix,
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    let talk = |window| Talk {
        tries: 1,
        gap: 0,
        window,
    };
    let state = match style {
        Style::Info { length } => {
            // 最後的 01 代表最後一包，沒有它裝置可能停在通訊階段
            let request = [0x00, 0xAA, 0x10, length, 0x00, 0x00, 0x00, 0x01];
            talk(4 * 180).ask(link, &request, |r| {
                let p = body(r);
                p.starts_with(&[0x55, 0x10])
                    .then(|| Some(level(byte(p, 25)?, Some(byte(p, 26)? != 0))))?
            })?
        }
        Style::Command20 => {
            let mut request = [0; 33];
            request[1..3].copy_from_slice(&[0x20, 0x01]);
            request[32] = sum(&request);
            talk(8 * 80).ask(link, &request, |r| match *body(r) {
                [0x20, 0x01, 0x00, percent, ..] => Some(level(percent.min(100), None)),
                _ => None,
            })?
        }
        Style::F99Max => {
            let first = [0x00, 0xAA, 0x10, 0x18, 0x00, 0x00, 0x00, 0x00];
            let last = [0x00, 0xAA, 0x10, 0x18, 0x18, 0x00, 0x00, 0x01];
            let info = |r: &[u8]| {
                let p = body(r);
                p.starts_with(&[0x55, 0x10]).then(|| {
                    if p.get(12..16) != Some(&[0x45, 0x0C, 0x0A, 0x80]) {
                        return Some(State::Unfit);
                    }
                    Some(level(byte(p, 25)?, Some(byte(p, 26)? != 0)))
                })?
            };
            let state = talk(4 * 180).ask(link, &first, info)?;
            if state.is_some() {
                // 沒有最後一包，鍵盤會停在通訊狀態
                talk(180).ask(link, &last, |r| {
                    body(r).starts_with(&[0x55, 0x10]).then_some(())
                })?;
            }
            state
        }
        Style::Neos75 => {
            let request = [0x00, 0x51, 0x16, 0x00, 0x00, 0x00, 0x00, 0xB5, 0x38];
            talk(4 * 150).ask(link, &request, |r| match *body(r) {
                [
                    0x51,
                    0x16,
                    0x00,
                    _,
                    _,
                    2..=24,
                    _,
                    _,
                    percent,
                    state @ 0..=2,
                    ..,
                ] => Some(level(percent, Some(state != 0))),
                _ => None,
            })?
        }
        Style::Alumix => {
            let request = [0x07, 0x05, 0x01, 0x01, 0x0A, 0x07, 0x8B];
            talk(4 * 150).ask(link, &request, |r| match *r {
                [0x07, 0x05, 0xA1, _, _, _, 0x8B, _, _, percent, ..] => Some(level(percent, None)),
                _ => None,
            })?
        }
    };
    Ok(state.unwrap_or(State::Silent))
}

pub fn entries() -> Vec<Entry> {
    const APPLE: &[u32] = &[0x05AC_024F];
    const LT75: Text = Text::Has(&["LANGTU", "LT75", "LT95"]);
    const F88: Text = Text::Has(&["LANGTU", "F88"]);
    const VK: Text = Text::OneOf(&["VK 75 Wireless Receiver", "VK99Pro Wireless Receiver"]);
    let make = |style, spot| seen(Keyboard, Odm::Sonix(style), spot);
    let vendor = Spot::exact(0xFF60, 0x0061);
    let plain = |spot: Spot, len| spot.both(0x00, exactly(len));
    let short = |spot| make(Style::Info { length: 0x18 }, plain(spot, 33));
    let long = |spot| make(Style::Info { length: 0x30 }, plain(spot, 65));
    let one = |template: Entry, text, brand, name, radio, cable| {
        models(template.text(text), &[(brand, name, radio, cable)])
    };
    let f75 = |template| {
        one(
            template,
            Text::OneOf(&["F75 Master Dongle"]),
            "AULA",
            "F75 Master",
            &[0x0C45_FEF9],
            &[],
        )
    };
    let mut all = [
        one(
            long(vendor),
            Text::OneOf(&["2.4G Wireless Receiver"]),
            "",
            "2.4G 無線鍵盤",
            &[0x0C45_FEF9],
            &[],
        ),
        f75(short(vendor)),
        f75(long(vendor)),
        f75(short(Spot::page(0xFF67))),
        f75(long(Spot::page(0xFF67))),
        one(
            short(vendor.mi(3)),
            Text::NoMaker("2.4G Wireless Receiver"),
            "七彩虹",
            "青羽 98 Pro",
            &[0x05AC_024F],
            &[],
        ),
        one(
            long(vendor),
            Text::Has(&["LT95"]),
            "LANGTU",
            "LT95 V2",
            &[],
            &[0x0C45_8006],
        ),
    ]
    .concat();

    // 指令 20：多數型號沒有集合紀錄，以介面、長度與產品字串辨認
    let command = |spot| make(Style::Command20, plain(spot, 33)).held();
    let radio = command(Spot::vendor().mi(3));
    let wired = |mi| command(Spot::vendor().mi(mi));
    let gs3108: Text = Text::OneOf(&["GS3108T-PRO 2.4G"]);
    all.extend(
        [
            one(radio, Text::Has(&["F98"]), "AULA", "F98 Pro V3", APPLE, &[]),
            one(
                wired(0),
                Text::Has(&["F98"]),
                "AULA",
                "F98 Pro V3",
                &[],
                &[0x0C45_800A],
            ),
            one(
                radio,
                Text::Has(&["3104"]),
                "GANSS",
                "GS3104T PRO",
                APPLE,
                &[],
            ),
            one(command(vendor), gs3108, "GANSS", "GS3108T PRO", APPLE, &[]),
            one(radio, Text::Has(&["XS75T"]), "GANSS", "XS75T", APPLE, &[]),
            one(radio, Text::Has(&["XS98T"]), "GANSS", "XS98T", APPLE, &[]),
            one(radio, F88, "LANGTU", "F88", &[0x0C45_FEFE], &[]),
            one(wired(2), F88, "LANGTU", "F88", &[], &[0x0C45_8006]),
            one(radio, LT75, "LANGTU", "LT75 / LT95", APPLE, &[]),
            one(wired(2), LT75, "LANGTU", "LT75 / LT95", &[], &[0x0C45_8009]),
            one(
                radio,
                Text::OneOf(&["T88-2.4G"]),
                "LANGTU",
                "T88",
                APPLE,
                &[],
            ),
            one(
                radio,
                VK,
                "Valkyrie",
                "VK75 / VK99",
                &[0x05AC_024F, 0x0C45_FEFE],
                &[],
            ),
            one(
                command(vendor),
                Text::OneOf(&["2.4G Dongle"]),
                "新盟",
                "M87 Pro V2",
                APPLE,
                &[],
            ),
            one(
                make(Style::Neos75, plain(vendor, 33)),
                Text::Product("AULA-Neos75 dongle"),
                "AULA",
                "Neos75",
                &[0x6D66_8572],
                &[],
            ),
            one(
                make(Style::Neos75, plain(vendor, 33)),
                Text::Product("AULA-Neos75"),
                "AULA",
                "Neos75",
                &[],
                &[0x1EA7_4884],
            ),
            one(
                make(Style::Alumix, vendor.both(0x07, exactly(33))).held(),
                Text::Has(&["RSQ"]),
                "Red Square",
                "Alumix TKL",
                &[0x342D_E411],
                &[],
            ),
        ]
        .concat(),
    );
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    /// 規格範例：86% 充電。
    #[test]
    fn info_always_marks_the_last_packet() {
        let mut reply = padded(&[0, 0x55, 0x10, 0x30], 65);
        (reply[26], reply[27]) = (0x56, 1);
        let mut link = Script::new().expect(&[0, 0xAA, 0x10, 0x30, 0, 0, 0, 1], &[&reply]);
        let reading = only(read_as(0x0C45, 0xFEF9, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(86), Some(true)));
        let short = Script::new().expect(&[0, 0xAA, 0x10, 0x30, 0, 0, 0, 1], &[&reply[..20]]);
        assert_eq!(
            state(read_as(0x0C45, 0xFEF9, &mut { short })),
            State::Silent
        );
    }

    /// 規格範例：指令 20 為 68%、Neos75 49% 充電、Alumix 39%。
    #[test]
    fn the_other_commands() {
        let mut ask = vec![0; 33];
        (ask[1], ask[2], ask[32]) = (0x20, 1, 0x21);
        let mut link = Script::new().expect(
            &ask,
            &[
                &padded(&[0, 0x20, 1, 1, 9], 33),
                &padded(&[0, 0x20, 1, 0, 0x44], 33),
            ],
        );
        assert_eq!(only(read_as(0x0C45, 0x800A, &mut link)).percent, Some(68));

        let ask: &[u8] = &[0, 0x51, 0x16, 0, 0, 0, 0, 0xB5, 0x38];
        let reply = padded(&[0, 0x51, 0x16, 0, 0, 0, 2, 0, 0, 0x31, 1], 33);
        let mut link = Script::new().expect(ask, &[&reply]);
        let reading = only(read_as(0x6D66, 0x8572, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(49), Some(true)));

        let ask: &[u8] = &[7, 5, 1, 1, 0x0A, 7, 0x8B];
        let reply = padded(&[7, 5, 0xA1, 0, 0, 0, 0x8B, 0, 0, 0x27], 33);
        let mut link = Script::new().expect(ask, &[&reply]);
        assert_eq!(only(read_as(0x342D, 0xE411, &mut link)).percent, Some(39));
    }

    #[test]
    fn shared_ids_always_need_a_product_text() {
        for entry in entries() {
            assert_ne!(entry.text, Text::Any, "{} {}", entry.brand, entry.name);
            assert!(entry.needs_opt_in());
        }
    }
}
