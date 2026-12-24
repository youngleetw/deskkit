//! 多個品牌共用、格式已在別處出現的滑鼠，以及少數新的變體。
//!
//! 全部要使用者開啟「嘗試讀取未實測的裝置」才會詢問。接收器可能配對別的型號，
//! 沒有把握時不寫型號，直接顯示裝置自己的產品字串。

use deskkit_common::WirelessDeviceKind::{Keyboard, Mouse};

use super::{
    Model, Poll, Style as Odm, Talk, aurora, compx, darmoshark, flagged, frame55, level, models,
    public, seen, semico, staged,
};
use crate::engine::Access;
use crate::link::{Link, LinkResult, byte, word_le};
use crate::reading::State;
use crate::registry::{Entry, Place, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Compx 傳輸 B，電量為 0–10
    Tenths,
    /// 泰凌報告 51，不限定滑鼠型號
    Telink51,
    /// `05 80` 查連線、`05 90` 查電量
    Report05,
    /// 報告 0C，33 位元組
    Report0C,
    /// `EVision` 電源查詢 `1A 02`
    Power1A,
    /// 報告 03 的電量頁（RK、Machenike）
    BeiYing,
    /// 同上，IPI PIAO 的變體
    Piao,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::Tenths | Self::Power1A => Access::Converse,
            Self::Telink51 => Access::ReadAndFeature,
            _ => Access::FeatureOnly,
        }
    }
}

/// 自選編號：每次查詢都不同，也不會是 0。
pub fn number(link: &dyn Link) -> u8 {
    link.now_ms().to_le_bytes()[0] | 1
}

/// `EVision` 的電源查詢：編號照樣送回，百分比為 1–100；`decode` 解讀百分比與狀態。
pub fn power_1a(
    link: &mut dyn Link,
    kind: u8,
    window: u64,
    decode: fn(u8, u8) -> Option<State>,
) -> LinkResult<Option<State>> {
    let number = number(link);
    let once = Talk {
        tries: 1,
        gap: 0,
        window,
    };
    once.ask(link, &[0x04, number, 0x00, 0x1A, kind], |r| {
        let fine = r.starts_with(&[0x04, number, 0x00, 0x1A, kind]) && r.get(5..7)? == [0, 0];
        let percent = byte(r, 8).filter(|percent| (1..=100).contains(percent))?;
        fine.then(|| decode(percent, byte(r, 9)?))?
    })
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    let state = match style {
        Style::Tenths => compx::by_feature(link, |r| {
            let tenths = byte(r, 6).filter(|tenths| *tenths <= 10)?;
            compx::is_reply(r, compx::LEVEL)
                .then(|| byte(r, 7).map(|c| level(tenths * 10, Some(c != 0))))?
        })?,
        Style::Telink51 => {
            let poll = Poll {
                first: 10,
                gap: 10,
                reads: 20,
            };
            poll.ask(link, &[0x51, 0x06], telink_51)?
        }
        Style::Report05 => report_05(link)?,
        Style::Report0C => {
            let poll = Poll {
                first: 20,
                gap: 30,
                reads: 4,
            };
            let request = [0x0C, 0x01, 0x20, 0x00, number(link)];
            poll.ask(link, &request, |r| {
                if byte(r, 0)? != 0x0C || byte(r, 2)? != 0x20 {
                    return None;
                }
                match byte(r, 6)? {
                    0 => Some(State::Away),
                    _ => staged(byte(r, 18)?, byte(r, 19)?),
                }
            })?
        }
        Style::Power1A => power_1a(link, 0x02, 2_000, staged)?,
        Style::BeiYing => BEIYING.ask(link, &[0x03, 0x22, 0x50, 0x00, 0x02, 0x4F, 0x81], |r| {
            (byte(r, 0)? == 0x03 && r.get(4..6)? == [0x02, 0x01])
                .then(|| byte(r, 6).map(flagged))?
        })?,
        Style::Piao => BEIYING.ask(
            link,
            &[0x03, 0x20, 0x50, 0x00, 0x00, 0x4F, 0x81],
            |r| match *r.get(..7)? {
                [0x03, _, 0x02, ..] => Some(State::Away),
                [0x03, _, 0x00, _, _, 0x81 | 0x01, value] => Some(flagged(value)),
                _ => None,
            },
        )?,
    };
    Ok(state.unwrap_or(State::Silent))
}

const BEIYING: Poll = Poll {
    first: 200,
    gap: 50,
    reads: 3,
};

fn telink_51(r: &[u8]) -> Option<State> {
    if !r.starts_with(&[0x51, 0x06, 0x01]) || r.get(4..6)? != [0x8A, 0x24] {
        return None;
    }
    mode_51(r)
}

/// 報告 51 的連線、百分比與充電欄位。
pub fn mode_51(r: &[u8]) -> Option<State> {
    let (mode, percent, charging) = (byte(r, 10)?, byte(r, 11)?, byte(r, 12)?);
    Some(match (mode & 0x07, mode & 0x08) {
        (0, _) | (1, 0x08) => level(percent, Some(charging == 1)),
        (1, _) => State::Away,
        _ => return None,
    })
}

fn report_05(link: &mut dyn Link) -> LinkResult<Option<State>> {
    let poll = Poll {
        first: 100,
        gap: 50,
        reads: 2,
    };
    let online = poll.ask(link, &[0x05, 0x80], |r| {
        r.starts_with(&[0x05, 0x80]).then(|| byte(r, 2))?
    })?;
    match online {
        None => return Ok(None),
        Some(1) => {}
        Some(_) => return Ok(Some(State::Away)),
    }
    let state = poll.ask(link, &[0x05, 0x90], |r| match *r {
        [0x05, 0x90, 0x11, percent, ..] => Some(level(percent, None)),
        _ => None,
    })?;
    Ok(Some(state.unwrap_or(State::Mute)))
}

/// `FF0A` 的 `81 01` 回覆：狀態與百分比有新舊兩種位置；這些產品沒有充電資訊。
pub fn ff0a(p: &[u8]) -> Option<State> {
    const VENDORS: [u16; 5] = [0x1915, 0x3434, 0x362D, 0x0BDA, 0x248A];
    let fine = byte(p, 0)? & 0x3F == 0x01 && matches!(byte(p, 2)?, 0x8C | 0x8E) && byte(p, 3)? == 1;
    let (old, stage, new) = (byte(p, 6)?, byte(p, 10)?, byte(p, 11)?);
    let is_new = VENDORS.contains(&word_le(p, 6)?)
        || (old > 100 && new <= 100)
        || (old == 0 && stage <= 3 && (1..=100).contains(&new));
    fine.then(|| level(if is_new { new } else { old }, None))
}

fn compx_mice() -> Vec<Entry> {
    const LINKED: &[Model] = &[
        ("Attack Shark", "R11 Ultra", &[0x3554_FB44], &[0x3554_FB43]),
        ("Corsair", "Sabre v2 Pro Ultralight", &[0x1B1C_2B2A], &[]),
        (
            "Corsair",
            "Sabre v2 Pro",
            &[0x1B1C_2B28, 0x1B1C_2B34, 0x1B1C_2B35],
            &[],
        ),
        (
            "ENDORFY",
            "LIV",
            &[0x3738_00B0, 0x3738_00B1, 0x3738_00B2],
            &[],
        ),
        (
            "ENDORFY",
            "LIV Plus",
            &[0x3738_00AE, 0x3299_00A7, 0x3299_00A6],
            &[],
        ),
        ("HATOR", "Pulsar 3", &[0x379A_3906, 0x379A_3907], &[]),
        ("HATOR", "Pulsar 3 PRO", &[0x379A_3904], &[]),
        ("HATOR", "Pulsar 3 Ultra", &[0x379A_3901], &[]),
        ("HATOR", "Pulsar 4", &[0x379A_3930], &[]),
        ("HATOR", "Quasar 3", &[0x379A_0CEF, 0x379A_0CF0], &[]),
        ("HATOR", "Quasar 3 PRO", &[0x379A_3328], &[]),
        ("HATOR", "Quasar 3 Ultima", &[0x379A_3319], &[]),
        ("HATOR", "Quasar 3 Ultra", &[0x379A_0CEC, 0x379A_3308], &[]),
        ("HATOR", "Quasar 3S PRO", &[0x379A_3331], &[]),
        ("HATOR", "Stellar", &[0x379A_3608], &[]),
        ("HELLYBERRY", "HM47", &[0x379A_A202], &[]),
        ("Philips", "Evnia 滑鼠", &[0x25AA_400F], &[]),
        ("Redragon", "", &[0x3554_F55D], &[0x3554_F55E]),
    ];
    const FIRST_INTERFACE: &[Model] = &[("Pwnage", "Symm 3", &[0x3662_2012], &[])];
    const TENTHS: &[Model] = &[
        ("Redragon", "M913 / M915", &[0x25A7_FA07, 0x25A7_FA08], &[]),
        ("Redragon", "Invader Pro", &[0x25A7_FA7E], &[]),
        ("Redragon", "M801P / Sniper Pro", &[0x25A7_FA09], &[]),
        (
            "Redragon",
            "",
            &[
                0x25A7_FA0A,
                0x25A7_FA34,
                0x25A7_FA48,
                0x25A7_FA49,
                0x25A7_FA4A,
                0x25A7_FA55,
            ],
            &[],
        ),
    ];
    // 同一個 ID 的鍵盤收發 20 位元組，也沒有這個 feature 集合
    const IO_MOUSE: &[Spot] = &[Spot::exact(0xFF04, 0x0002).mi(1).feat_len(8)];

    let set = Spot::exact(0xFF02, 0x0002);
    let framed = set.both(0x08, exactly(17));
    let linked = |spot| seen(Mouse, Odm::Compx(compx::Style::Atk8k), spot);
    let io = Entry {
        place: Place::Among(framed.mi(1), IO_MOUSE),
        ..linked(framed)
    };
    let ask = set.mi(1).feat(0x08, exactly(17));
    let answer = Spot::exact(0xFF01, 0x0000).mi(1).answer(0x09, exactly(17));
    let pair = |entry: Entry| Entry {
        place: Place::Pair(ask, answer),
        ..entry
    };
    [
        models(linked(framed), LINKED),
        models(linked(framed.mi(1)), FIRST_INTERFACE),
        models(io, &[("IO", "Aurora Pro / Ergo Pro", &[0x3554_FB40], &[])]),
        models(
            pair(public(Mouse, Odm::SharedMouse(Style::Tenths), ask)).untested(),
            &TENTHS[..1],
        ),
        models(
            pair(seen(Mouse, Odm::SharedMouse(Style::Tenths), ask)),
            &TENTHS[1..],
        ),
        models(
            Entry {
                place: Place::Pair(
                    set.feat(0x08, exactly(17)),
                    Spot::vendor().answer(0x09, exactly(17)),
                ),
                ..seen(Mouse, Odm::Compx(compx::Style::Feature), set)
            },
            &[("Endgame Gear", "XM2we", &[0x3367_1960], &[])],
        ),
    ]
    .concat()
}

/// 65 位元組 feature；其他 PID 可能是韌體更新模式，一律不列入。
fn aurora_mice() -> Vec<Entry> {
    const LAMZU: &[Model] = &[
        (
            "LAMZU",
            "Atlantis Mini",
            &[0x37B0_002A, 0x37B0_002B, 0x37B0_003F],
            &[0x37B0_0028, 0x37B0_003E],
        ),
        (
            "LAMZU",
            "Atlantis OG Champion",
            &[0x37B0_0027],
            &[0x37B0_0025],
        ),
        ("LAMZU", "Inca", &[0x37B0_000F], &[]),
        ("LAMZU", "Inca V2", &[], &[0x37B0_005A]),
        ("LAMZU", "Maya", &[0x37B0_0013], &[0x37B0_003C]),
        ("LAMZU", "Maya M", &[], &[0x37B0_002C]),
        (
            "LAMZU",
            "Maya X",
            &[0x373E_001D, 0x37B0_003B],
            &[0x37B0_003A],
        ),
        ("LAMZU", "Maya X V2", &[0x373E_0016], &[0x37B0_001F]),
        ("LAMZU", "Orcus", &[], &[0x37B0_0042]),
        ("LAMZU", "無線滑鼠", &[0x37B0_0036, 0x37B0_002E], &[]),
        (
            "LAMZU",
            "Tachi",
            &[0x37B0_000B, 0x37B0_000C],
            &[0x37B0_0005],
        ),
        ("LAMZU", "Tachi Lite", &[0x37B0_001E], &[0x37B0_001C]),
        (
            "LAMZU",
            "Thorn",
            &[0x37B0_0019, 0x37B0_001B],
            &[0x37B0_0017],
        ),
        (
            "LAMZU",
            "Thorn V2",
            &[0x37B0_0003, 0x37B0_0023, 0x37B0_0032],
            &[0x37B0_0021, 0x37B0_0030, 0x37B0_0040],
        ),
    ];
    const OTHERS: &[Model] = &[
        ("EVGA", "X20", &[0x3842_2402], &[]),
        ("Higround", "無線滑鼠", &[0x35AB_0004, 0x35AB_0005], &[]),
        ("MCHOSE", "AX5", &[0x2023_F024], &[]),
        ("Noir", "M2 Pro", &[0x2023_F038], &[]),
        ("Pwnage", "StormBreaker", &[0x3662_2004], &[]),
        ("Pwnage", "Trinity CF", &[0x3662_2006], &[]),
        (
            "ThundeRobot",
            "ML903",
            &[0x2022_2865, 0x2022_2869],
            &[0x2022_2867],
        ),
    ];
    const A5_PRO: &[Model] = &[(
        "MCHOSE",
        "A5 Pro",
        &[0x2023_F013, 0x2023_F015, 0x2023_F018],
        &[0x2023_F017, 0x2023_F019],
    )];
    let bare = Spot::exact(0xFFFF, 0x0000)
        .feat(0x00, exactly(65))
        .in_len(0)
        .out_len(0);
    let usual = Odm::Aurora(aurora::Style::Usual);
    [
        models(public(Mouse, usual, bare).untested(), LAMZU),
        models(seen(Mouse, usual, bare), OTHERS),
        models(public(Mouse, usual, bare.mi(2)).untested(), A5_PRO),
    ]
    .concat()
}

fn framed_mice() -> Vec<Entry> {
    const FF0A: &[Model] = &[
        ("Beast", "One Pro", &[0x1915_0810], &[]),
        ("", "HM420", &[0x1915_074E], &[]),
        ("Lethal Gaming Gear", "LA-1", &[0x1915_0724], &[]),
        ("MSI", "VERSA WIRELESS MLG", &[0x0DB0_E52E], &[]),
        ("Orbital", "Pathfinder", &[0x1915_0746], &[]),
        ("Orbital", "Pathfinder 1A", &[0x1915_080C], &[]),
        ("TRIAINA", "8K", &[0x1915_3301], &[]),
    ];
    const FRAME: &[Model] = &[
        ("AJAZZ", "AJ139", &[], &[0xA8A5_2266]),
        ("AJAZZ", "無線滑鼠", &[0xA8A4_2266], &[]),
        ("Armaggeddon", "GMK-100", &[0x04E8_7021], &[]),
        ("EWEADN", "8K 無線滑鼠", &[0x1209_5A87], &[]),
        ("EXX", "8K 無線滑鼠", &[0x1209_3A88], &[]),
        ("Firewing", "K81", &[0xA8A6_3353], &[]),
        ("Philips", "Evnia 滑鼠", &[0x25AA_2010, 0x25AA_2012], &[]),
        ("", "", &[0xA8A8_3355], &[]),
    ];
    const POWER: &[Model] = &[
        ("AJAZZ", "AJ199 PRO", &[0x320F_2275], &[]),
        ("Akko", "無線滑鼠", &[0x38EE_000D, 0x38EE_0024], &[]),
        ("Akko", "8K 無線滑鼠", &[0x38EE_0028], &[]),
        ("AULA", "X9 / X9 Pro", &[0x320F_22BA], &[]),
        ("AULA", "X9 Ultra", &[0x320F_22B6], &[]),
        ("CB", "Umbra", &[0x320F_22B5], &[]),
        ("Delux", "M700 PRO+", &[0x320F_228A], &[]),
        ("HECATE", "G4K", &[0x320F_7067], &[]),
        ("HECATE", "RX01", &[0x35BB_D00F], &[]),
        ("HUAWEI", "CD26 SE", &[0x12D1_10D1], &[]),
        ("Kondor", "SG7", &[0x320F_2298], &[]),
        ("Lenovo", "Legion M220", &[0x17EF_627F], &[]),
        ("Lenovo", "Legion M410", &[0x17EF_6197, 0x17EF_6198], &[]),
        ("WALLHACK", "M-001", &[0x3879_1110], &[]),
        ("", "F18", &[0x320F_22AF], &[]),
        ("", "L8 Max", &[0x320F_225F, 0x320F_2284], &[]),
        (
            "",
            "",
            &[0x320F_222F, 0x320F_2261, 0x320F_227C, 0x3662_0002],
            &[],
        ),
    ];
    const KEYBOARDS: &[Model] = &[
        ("Attack Shark", "X98", &[], &[0x1A2C_A034]),
        ("AJAZZ", "AK820 Max Plus", &[0x1A2C_A036], &[]),
        ("", "", &[0x1A2C_A047, 0x1A2C_8FF0], &[]),
        ("Lenovo", "MK9 Pro", &[0x17EF_61E7], &[]),
    ];
    let ff0a = Spot::exact(0xFF0A, 0x0001).both(0x00, exactly(65));
    let frame = Spot::exact(0xFF01, 0x0010)
        .both(0x00, exactly(65))
        .feat_len(0);
    let power = Spot::exact(0xFF1C, 0x0092).both(0x04, exactly(64));
    let semico = Spot::exact(0xFF02, 0x0002)
        .mi(0)
        .both(0x00, exactly(65))
        .feat_len(0);
    let unnamed = darmoshark::Style::Nordic(darmoshark::Kind::NoPower);
    let semico = |kind| seen(kind, Odm::Semico(semico::Style::Usual), semico);
    [
        models(seen(Mouse, Odm::Darmoshark(unnamed), ff0a), FF0A),
        models(
            seen(Mouse, Odm::Frame55(frame55::Style::McHose), frame),
            FRAME,
        ),
        models(seen(Mouse, Odm::SharedMouse(Style::Power1A), power), POWER),
        models(semico(Keyboard), KEYBOARDS),
        models(
            semico(Mouse),
            &[("MSI", "VERSA 300 WIRELESS", &[0x0DB0_CBE2], &[])],
        ),
    ]
    .concat()
}

fn feature_mice() -> Vec<Entry> {
    const TELINK: &[Model] = &[
        ("Acer", "OMR404", &[0x248A_FF41], &[]),
        ("ARDOR GAMING", "Fury Plus", &[0x248A_FF43], &[]),
        ("RAKK", "Kaptan", &[0x248A_FF4B], &[]),
    ];
    const REPORT_05: &[Model] = &[
        ("HATOR", "Pulsar", &[0x258A_002E], &[]),
        ("Lenovo", "Legion M5", &[0x17EF_617E], &[]),
        ("Lenovo", "Legion M5 Pro", &[0x17EF_618B], &[]),
        ("Lenovo", "Legion M7", &[0x17EF_6166], &[]),
        ("Lenovo", "Legion M500", &[0x258A_009A], &[]),
        ("Trust", "REDEX V2", &[0x145F_0320], &[]),
    ];
    const REPORT_0C: &[Model] = &[
        ("AULA", "SC580 SE", &[0x248D_5B5F], &[0x248D_5B5E]),
        ("Lenovo", "Legion M6X", &[0x17EF_61AF], &[]),
    ];
    const BEIYING: &[Model] = &[
        (
            "Machenike",
            "L9 X1",
            &[0x372E_101F, 0x372E_1020, 0x372E_104F],
            &[],
        ),
        ("Royal Kludge", "M3", &[0x372E_1019, 0x372E_102A], &[]),
    ];
    const PIAO: &[Model] = &[(
        "IPI",
        "PIAO",
        &[0x372E_1014],
        &[0x372E_1015, 0x372E_1028, 0x372E_1056],
    )];
    let make = |style, spot| seen(Mouse, Odm::SharedMouse(style), spot);
    let settings = Spot::exact(0xFF00, 0x0001);
    let telink = Spot::exact(0x008C, 0x0001)
        .feat(0x51, exactly(1_001))
        .in_len(33)
        .out_len(33);
    let small = settings.mi(1).feat(0x05, exactly(8)).in_len(0).out_len(0);
    let long = settings.feat(0x0C, exactly(33));
    let page = settings.feat(0x03, exactly(64));
    [
        models(make(Style::Telink51, telink), TELINK),
        models(make(Style::Report05, small), REPORT_05),
        models(make(Style::Report0C, long), REPORT_0C),
        models(
            make(Style::Report0C, long).text(Text::Has(&["Sora"])),
            &[("Ninjutso", "Sora", &[0x248A_5B2F], &[0x248A_5B2E])],
        ),
        // LEOBOG LB-M1Pro 也用這個 ID，但宣告的是報告 0F
        models(
            make(Style::Report0C, long).unless(settings.feat(0x0F, exactly(33))),
            &[("Fuhlen", "無線滑鼠", &[0x088D_052F], &[0x088D_052E])],
        ),
        models(make(Style::BeiYing, page), BEIYING),
        models(make(Style::Piao, page), PIAO),
    ]
    .concat()
}

pub fn entries() -> Vec<Entry> {
    [compx_mice(), aurora_mice(), framed_mice(), feature_mice()].concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::sum;
    use crate::testing::{Script, only, padded, read_as, state};

    /// 一問一答的規格範例：請求、回覆、百分比、充電。
    #[test]
    fn output_examples() {
        type Case<'a> = (u32, &'a [u8], &'a [u8], u8, Option<bool>);
        let frame = &[0, 0x55, 0x30, 0xA5, 0x0B, 0x2E, 1, 1, 1];
        let semico = &[0, 0xAA, 0x55, 0xCC, 0x33, 0x0E];
        let mut radio = vec![0; 65];
        (radio[1], radio[3], radio[4], radio[64]) = (0x41, 0x81, 1, 0xDE);
        let cases: [Case; 9] = [
            (
                0x1915_0810,
                &radio,
                &[0, 1, 0, 0x8C, 1, 0, 0, 0x2F],
                47,
                None,
            ),
            (
                0x0DB0_E52E,
                &radio,
                &[0, 1, 0, 0x8E, 1, 0, 0, 0x5D],
                93,
                None,
            ),
            (
                0x1915_3301,
                &radio,
                &[0, 1, 0, 0x8C, 1, 0, 0, 0x15, 0x19, 0, 0, 1, 0x37],
                55,
                None,
            ),
            (
                0xA8A4_2266,
                frame,
                &[0, 0xAA, 0x30, 0, 0, 0, 0, 0, 0, 0x43, 0],
                67,
                Some(false),
            ),
            (
                0xA8A5_2255,
                frame,
                &[0, 0xAA, 0x30, 0, 0, 0, 0, 0, 0, 0x16, 1],
                22,
                Some(true),
            ),
            (
                0x320F_2275,
                &[4, 1, 0, 0x1A, 2],
                &[4, 1, 0, 0x1A, 2, 0, 0, 0, 0x3D, 0],
                61,
                Some(false),
            ),
            (
                0x320F_7067,
                &[4, 1, 0, 0x1A, 2],
                &[4, 1, 0, 0x1A, 2, 0, 0, 0, 8, 1],
                8,
                Some(true),
            ),
            (
                0x0DB0_CBE2,
                semico,
                &[0, 0xAA, 0x55, 0xCC, 0x33, 0x0E, 0x4C, 1, 1],
                76,
                None,
            ),
            (
                0x17EF_61E7,
                semico,
                &[0, 0xAA, 0x55, 0xCC, 0x33, 0x0E, 0x63, 3],
                99,
                None,
            ),
        ];
        for (ids, request, reply, percent, charging) in cases {
            let [a, b, c, d] = ids.to_be_bytes();
            let mut link = Script::new().expect(request, &[&padded(reply, 65)]);
            let ids = (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d]));
            let got = only(read_as(ids.0, ids.1, &mut link));
            assert_eq!(
                (got.percent, got.charging),
                (Some(percent), charging),
                "{ids:X?}"
            );
            link.finished();
        }
    }

    /// 編號不同是別次查詢的回覆。
    #[test]
    fn a_power_reply_must_echo_the_number() {
        let reply = padded(&[4, 3, 0, 0x1A, 2, 0, 0, 0, 0x3D, 0], 64);
        let mut link = Script::new().expect(&[4, 1, 0, 0x1A, 2], &[&reply]);
        assert_eq!(state(read_as(0x320F, 0x2275, &mut link)), State::Silent);
    }

    #[test]
    fn feature_examples() {
        let battery = |values: &[(usize, u8)]| {
            let mut r = vec![0; 33];
            for (at, value) in values {
                r[*at] = *value;
            }
            r
        };
        let five: &[u8] = &[5, 0x80];
        let there: &[u8] = &[5, 0x80, 1, 0, 0, 0, 0, 0];
        let ten: &[u8] = &[5, 0x90, 0x11, 0x0A, 0, 0, 0, 0];
        let mut link = Script::new()
            .expect_feature(five)
            .fetch(5, there)
            .expect_feature(&[5, 0x90])
            .fetch(5, ten);
        assert_eq!(only(read_as(0x17EF, 0x6166, &mut link)).percent, Some(10));
        let mut link = Script::new().expect_feature(five).fetch(5, &[5, 0x80, 0]);
        assert_eq!(state(read_as(0x17EF, 0x6166, &mut link)), State::Away);

        let twelve = &[0x0C, 1, 0x20, 0, 1];
        for (stage, value, percent, charging) in [(0, 0x51, 81, false), (2, 0x64, 100, true)] {
            let r = battery(&[(0, 0x0C), (2, 0x20), (6, 1), (18, value), (19, stage)]);
            let mut link = Script::new().expect_feature(twelve).fetch(0x0C, &r);
            let got = only(read_as(0x248D, 0x5B5F, &mut link));
            assert_eq!((got.percent, got.charging), (Some(percent), Some(charging)));
        }
        let telink = |mode: u8| {
            let r = [0x51, 6, 1, 0, 0x8A, 0x24, 0x41, 0xFF, 0, 0, mode, 0x29, 0];
            let mut link = Script::new().expect_feature(&[0x51, 6]).fetch(0x51, &r);
            state(read_as(0x248A, 0xFF41, &mut link))
        };
        assert_eq!(telink(9), level(41, Some(false)));
        assert_eq!(telink(1), State::Away);

        let beiying = |product, cs, group, r: &[u8]| {
            let request = [3, cs, 0x50, 0, group, 0x4F, 0x81];
            let mut link = Script::new().expect_feature(&request).fetch(3, r);
            state(read_as(0x372E, product, &mut link))
        };
        let rk = |value| beiying(0x1019, 0x22, 2, &[3, 0, 0, 0, 2, 1, value]);
        assert_eq!(rk(0x47), level(71, Some(false)));
        assert_eq!(rk(0xA8), level(40, Some(true)));
        let piao = |r: &[u8]| beiying(0x1014, 0x20, 0, r);
        assert_eq!(piao(&[3, 0, 0, 0, 0, 0x81, 0xE4]), level(100, Some(true)));
        assert_eq!(piao(&[3, 0, 2, 0, 0, 0x81, 0x40]), State::Away);
    }

    #[test]
    fn compx_examples() {
        let online = padded(&[8, 3, 0, 0, 0, 1, 1], 16);
        let online = [online, vec![0x48]].concat();
        let level = [
            8, 4, 0, 0, 0, 4, 0x25, 0, 0x0E, 0xCE, 0, 0, 0, 0, 0, 0, 0x44,
        ];
        let mut link = Script::new()
            .expect(&compx::request(3), &[&online])
            .expect(&compx::request(4), &[&level]);
        assert_eq!(only(read_as(0x3554, 0xFB44, &mut link)).percent, Some(37));
        for (tenths, charging, check, percent) in [(6, 0, 0x40, 60), (9, 1, 0x3C, 90)] {
            let mut r = padded(&[9, 4, 0, 0, 0, 2, tenths, charging], 17);
            r[16] = check;
            assert_eq!(sum(&r), 0x55);
            let mut link = Script::new()
                .expect_feature(&compx::request(4))
                .arriving(&r);
            let got = only(read_as(0x25A7, 0xFA08, &mut link));
            assert_eq!(got.percent, Some(percent));
            assert_eq!(got.charging, Some(charging == 1));
        }
    }

    /// 同一品牌的其他產品 ID 可能是韌體更新模式，不得列入。
    #[test]
    fn every_product_needs_the_switch_and_lamzu_is_an_exact_list() {
        assert!(entries().iter().all(Entry::needs_opt_in));
        let lamzu = |e: &&Entry| e.brand == "LAMZU" && e.vendor != 0x3554;
        let bare = crate::registry::entries().iter().filter(lamzu);
        for entry in bare {
            let Place::One(spot) = entry.place else {
                unreachable!()
            };
            let mut hid = crate::testing::interface(entry.vendor, entry.product, 0xFFFF, 0);
            (hid.feature_ids, hid.feature_len) = (vec![0], 65);
            assert!(spot.matches(&hid));
            hid.input_len = 65;
            assert!(!spot.matches(&hid), "{:04X}", entry.product);
        }
    }
}
