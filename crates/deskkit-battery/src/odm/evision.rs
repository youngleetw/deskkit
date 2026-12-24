//! `EVision` 報告 04：只送電源資訊查詢 `1A`。其他指令會寫入設定或中斷輸入，不得使用。

use deskkit_common::WirelessDeviceKind::{Keyboard, Mouse};

use super::{Model, Style as Odm, Talk, level, models, seen, staged};
use crate::link::{Link, LinkResult, byte};
use crate::reading::State;
use crate::registry::{Entry, Place, Spot, Text, exactly};

/// 狀態欄的意義依品牌不同。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// HECATE、Akko、Legion M6X Pro 8K
    Staged,
    /// AULA X9、AJAZZ AK992、Redragon K1NG：非 0 為充電
    Flag,
    /// 同上，0% 代表離線
    Delux,
    Cherry,
    /// ATK、VGN、KZZI 鍵盤
    Keyboard,
    Lofree,
    /// 與其他鍵盤相反：0 已滿、1 充電、2 放電
    Rainy,
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    let request: &[u8] = match style {
        Style::Cherry => &[0x04, 0x72, 0x00, 0x1A, 0x03, 0x00, 0x00, 0x55],
        Style::Keyboard => &[0x04, 0x00, 0x00, 0x1A, 0x06],
        _ => &[0x04, 0x20, 0x00, 0x1A, 0x06],
    };
    let talk = Talk {
        tries: 1,
        gap: 0,
        window: if style == Style::Rainy {
            2 * 200
        } else {
            6 * 200
        },
    };
    Ok(talk
        .ask(link, request, |r| parse(r, style))?
        .unwrap_or(State::Silent))
}

fn parse(r: &[u8], style: Style) -> Option<State> {
    let (percent, state) = (byte(r, 8)?, byte(r, 9)?);
    match (byte(r, 0)?, byte(r, 3)?) {
        (0x04, 0x1A) => {}
        (0x04, 0x00) if matches!(style, Style::Keyboard | Style::Lofree) => {}
        (0x04, 0x50) if style == Style::Delux => return Some(State::Away),
        _ => return None,
    }
    // 忙碌或離線
    if r[7] >= 0xFE {
        return Some(State::Away);
    }
    let clean = r[5] == 0 && r[6] == 0;
    match style {
        Style::Staged => staged(percent, state),
        Style::Flag => Some(level(percent, Some(state != 0))),
        Style::Delux | Style::Cherry if percent == 0 => Some(State::Away),
        Style::Delux => Some(level(percent.min(100), Some(state != 0))),
        Style::Cherry => Some(level(percent, Some(state == 1))),
        Style::Keyboard | Style::Lofree if !clean => None,
        Style::Keyboard if state == 3 => Some(level(100, Some(true))),
        Style::Keyboard | Style::Lofree => Some(level(percent, Some(state == 1 || state == 2))),
        Style::Rainy => match state {
            0 if percent > 0 => Some(level(100, Some(true))),
            1 => Some(level(percent, Some(true))),
            2 => Some(level(percent, Some(false))),
            _ => None,
        },
    }
}

/// 這兩個集合同時存在才是 Rainy75 類。
const RAINY_LAYOUT: &[Spot] = &[
    Spot::exact(0xFF60, 0x0061).mi(1).in_len(33),
    Spot::exact(0xFFEF, 0x0000).mi(2).in_len(64),
];

pub fn entries() -> Vec<Entry> {
    const AKKO: &[Model] = &[
        ("Akko", "8K 接收器", &[0x38EE_000F], &[]),
        ("Akko", "V9 Dash Pro", &[0x38EE_000C], &[]),
    ];
    const FLAG: &[Model] = &[
        ("AULA", "X9 Ultra", &[0x320F_22A0], &[]),
        ("Redragon", "K1NG M999", &[0x320F_226F], &[]),
    ];
    const DELUX: &[Model] = &[
        ("Delux", "M618XSD", &[0x320F_221D], &[]),
        ("Delux", "M700 Pro+", &[], &[0x320F_2271]),
        ("Delux", "M800 Ultra", &[], &[0x320F_2289]),
        ("Delux", "M800 / M600 Ultra", &[0x320F_225B], &[0x320F_225A]),
        ("Delux", "M900 Pro+", &[0x320F_2260], &[0x320F_226D]),
    ];
    const M618: &[Model] = &[("Delux", "M618XSD", &[0x0C45_1007, 0x248A_5B50], &[])];
    const HECATE_HELD: &[Model] = &[
        (
            "HECATE",
            "G3M Pro",
            &[0x320F_7062, 0x320F_7063, 0x320F_706A, 0x320F_706F],
            &[],
        ),
        (
            "HECATE",
            "G4M Pro",
            &[0x320F_7064, 0x320F_7065, 0x320F_706B, 0x320F_706E],
            &[],
        ),
    ];
    const KZZI: &[Model] = &[(
        "KZZI",
        "無線鍵盤",
        &[0x320F_22FB, 0x320F_22FC, 0x320F_22FD, 0x320F_22FE],
        &[],
    )];
    const LOFREE: &[Model] = &[
        ("Lofree", "Flow Lite84", &[0x388D_0024, 0x388D_0029], &[]),
        ("Lofree", "Hyzen", &[0x388D_0025], &[]),
    ];
    const CHERRY: &[Model] = &[("Cherry", "MX 8.3 TKL", &[0x046A_01DB], &[0x046A_01DA])];
    const CHERRY_30S: &[Model] = &[("Cherry", "MX 3.0S", &[0x046A_00EA], &[0x046A_00E3])];

    let set = Spot::exact(0xFF1C, 0x0092);
    let long = set.both(0x04, exactly(64));
    let keys = set.both(0x04, Some((32, 64)));
    let mouse = |style, spot| seen(Mouse, Odm::Evision(style), spot);
    let keyboard = |style, spot| seen(Keyboard, Odm::Evision(style), spot);
    let m618 = Spot::vendor().both(0x04, exactly(64));
    let rainy = Entry {
        place: Place::Among(long.mi(2), RAINY_LAYOUT),
        ..keyboard(Style::Rainy, long)
    }
    .text(Text::Both("Telink", "Wireless Gaming Keyboard"));
    [
        models(mouse(Style::Staged, long.mi(1)), AKKO),
        models(
            mouse(Style::Staged, long),
            &[
                ("HECATE", "G5M Pro", &[0x35BB_D00B], &[]),
                ("Lenovo", "Legion M6X Pro 8K", &[0x17EF_61E0], &[]),
            ],
        ),
        models(mouse(Style::Staged, long).held(), HECATE_HELD),
        models(mouse(Style::Flag, long), FLAG),
        models(
            keyboard(Style::Flag, keys),
            &[("AJAZZ", "AK992", &[0x320F_50C3], &[])],
        ),
        models(mouse(Style::Delux, long), DELUX),
        models(
            mouse(Style::Delux, m618).text(Text::Has(&["M618"])).held(),
            M618,
        ),
        models(keyboard(Style::Cherry, long), CHERRY),
        models(
            keyboard(Style::Cherry, set.both(0x04, exactly(8))),
            CHERRY_30S,
        ),
        models(keyboard(Style::Keyboard, keys), KZZI),
        // 查詢會影響鍵盤的睡眠，規格限制最多每 10 分鐘一次
        models(
            keyboard(Style::Keyboard, long).rest(10),
            &[("雷柏", "V500 Pro", &[0x24AE_407B], &[])],
        ),
        // 多款鍵盤共用，狀態欄的意義相反：由集合配置決定
        models(rainy, &[("", "Rainy75", &[0x320F_5088], &[])]),
        models(
            keyboard(Style::Keyboard, keys.mi(1)),
            &[("ATK / VGN", "無線鍵盤", &[0x320F_5088], &[])],
        ),
        models(
            keyboard(Style::Keyboard, keys),
            &[("ATK / VGN", "無線鍵盤", &[], &[0x320F_5055])],
        ),
        models(keyboard(Style::Lofree, keys), LOFREE),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, entry, interface, only, padded, read_as, state};

    fn reply(percent: u8, status: u8) -> Vec<u8> {
        padded(&[4, 0x68, 0, 0x1A, 6, 0, 0, 0, percent, status], 64)
    }

    /// 規格範例：71% 充電；Delux 睡眠。
    #[test]
    fn mice_and_their_sleep_sign() {
        let ask: &[u8] = &[4, 0x20, 0, 0x1A, 6];
        let mut link = Script::new().expect(ask, &[&reply(0x47, 1)]);
        let reading = only(read_as(0x35BB, 0xD00B, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(71), Some(true)));
        let asleep = padded(&[4, 0, 0, 0x50, 6], 64);
        let mut link = Script::new().expect(ask, &[&asleep]);
        assert_eq!(state(read_as(0x320F, 0x2260, &mut link)), State::Away);
        let mut busy = reply(50, 0);
        busy[7] = 0xFF;
        assert_eq!(parse(&busy, Style::Staged), Some(State::Away));
        assert_eq!(parse(&asleep, Style::Staged), None);
        assert_eq!(parse(&reply(50, 0)[..9], Style::Staged), None);
        assert_eq!(parse(&reply(101, 0), Style::Flag), Some(State::Unfit));
    }

    #[test]
    fn the_same_status_means_different_things() {
        let charging = |style, status| match parse(&reply(60, status), style) {
            Some(State::Level(reading)) => (reading.percent, reading.charging),
            other => unreachable!("{other:?}"),
        };
        assert_eq!(charging(Style::Keyboard, 2), (Some(60), Some(true)));
        assert_eq!(charging(Style::Rainy, 2), (Some(60), Some(false)));
        assert_eq!(charging(Style::Rainy, 0), (Some(100), Some(true)));
        assert_eq!(charging(Style::Lofree, 3), (Some(60), Some(false)));
        assert_eq!(charging(Style::Cherry, 2), (Some(60), Some(false)));
        let mut dirty = reply(60, 1);
        dirty[5] = 1;
        assert_eq!(parse(&dirty, Style::Keyboard), None);
    }

    #[test]
    fn shared_receivers_are_told_apart_by_their_layout() {
        let set = |mi, page, usage, len| crate::HidInterface {
            number: Some(mi),
            input_ids: vec![4],
            output_ids: vec![4],
            input_len: len,
            output_len: len,
            maker_text: Some("Telink".to_string()),
            product_text: Some("Wireless Gaming Keyboard".to_string()),
            ..interface(0x320F, 0x5088, page, usage)
        };
        let find = |nth, hids: &[crate::HidInterface]| {
            entry(0x320F, 0x5088, nth).locate(&hids.iter().enumerate().collect::<Vec<_>>())
        };
        let full = [
            set(2, 0xFF1C, 0x92, 64),
            set(1, 0xFF60, 0x61, 33),
            set(2, 0xFFEF, 0, 64),
        ];
        assert_eq!((find(0, &full), find(1, &full)), (Some(vec![0]), None));
        // 列舉不完整就不問
        assert_eq!((find(0, &full[..2]), find(1, &full[..2])), (None, None));
        let atk = [set(1, 0xFF1C, 0x92, 64)];
        assert_eq!((find(0, &atk), find(1, &atk)), (None, Some(vec![0])));
    }
}
