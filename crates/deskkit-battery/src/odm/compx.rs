//! Compx 17 位元組協定（ATK、VXE、Pulsar、LAMZU、Kysona 等共用的韌體）。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::{Model, Style as Odm, Talk, is_cable, level, models, public, seen};
use crate::engine::Access;
use crate::link::{Link, LinkResult, byte, drain, sum, wait_for, word_be};
use crate::reading::State;
use crate::registry::{Entry, Place, Scene, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// 輸出報告寫入、輸入報告收回
    Usual,
    /// feature 報告寫入、輸入報告 09 收回
    Feature,
    /// 先問連線再問電量
    Atk8k,
    /// 只讀 feature 報告 06
    Zebronics,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::Zebronics => Access::FeatureOnly,
            _ => Access::Converse,
        }
    }
}

pub const LEVEL: u8 = 0x04;
pub const ONLINE: u8 = 0x03;

/// 讀取用的請求：總和為 55。
pub fn request(command: u8) -> [u8; 17] {
    let mut frame = [0; 17];
    frame[0] = 0x08;
    frame[1] = command;
    frame[16] = 0x55_u8.wrapping_sub(sum(&frame));
    frame
}

/// 檢查長度、指令與檢查碼；部分韌體以 09 回覆卻仍以 08 計算檢查碼。
pub fn is_reply(r: &[u8], command: u8) -> bool {
    let [id @ (0x08 | 0x09), got, 0x00, ..] = *r else {
        return false;
    };
    let total = sum(r);
    r.len() == 17
        && got == command
        && (total == 0x55 || total.wrapping_sub(id).wrapping_add(0x08) == 0x55)
}

pub fn battery(r: &[u8]) -> Option<State> {
    if !is_reply(r, LEVEL) || byte(r, 5)? < 2 {
        return None;
    }
    let (percent, charging) = (byte(r, 6)?, byte(r, 7)? != 0);
    // 有電壓的 0% 是真的沒電
    if percent == 0 && !charging && word_be(r, 8)? > 0 {
        return Some(State::of(crate::Reading::percent(0).charging(Some(false))));
    }
    Some(level(percent, Some(charging)))
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let state = match style {
        Style::Usual => {
            let talk = Talk {
                tries: 2,
                gap: 50,
                window: 4 * 150,
            };
            talk.ask(link, &request(LEVEL), battery)?
        }
        Style::Feature => by_feature(link, battery)?,
        Style::Atk8k => return atk_8k(link, is_cable(scene)),
        Style::Zebronics => {
            let report = link.get_feature(0x06)?;
            match report[..] {
                [0x06, _, _, _, _, percent, ..] => Some(level(percent, None)),
                _ => None,
            }
        }
    };
    Ok(state.unwrap_or(State::Silent))
}

/// feature 報告寫入、輸入報告收回；最多等 1.8 秒，重試一次。
pub fn by_feature(
    link: &mut dyn Link,
    mut accept: impl FnMut(&[u8]) -> Option<State>,
) -> LinkResult<Option<State>> {
    for attempt in 0..2 {
        if attempt > 0 {
            link.pause(200)?;
        }
        drain(link)?;
        link.set_feature(&request(LEVEL))?;
        if let Some(state) = wait_for(link, 1_800, &mut accept)? {
            return Ok(Some(state));
        }
    }
    Ok(None)
}

fn atk_8k(link: &mut dyn Link, wired: bool) -> LinkResult<State> {
    let once = |window| Talk {
        tries: 2,
        gap: 50,
        window,
    };
    if !wired {
        let online = once(3 * 220).ask(link, &request(ONLINE), |r| {
            is_reply(r, ONLINE).then(|| byte(r, 6))?
        })?;
        match online {
            None => return Ok(State::Silent),
            Some(1) => {}
            Some(_) => return Ok(State::Away),
        }
    }
    let state = once(4 * 350).ask(link, &request(LEVEL), |r| {
        // 這個系列的 0% 是還沒有資料，附帶電壓也一樣
        (byte(r, 7)? <= 1 && byte(r, 6)? != 0).then(|| battery(r))?
    })?;
    let quiet = if wired { State::Silent } else { State::Mute };
    Ok(state.unwrap_or(quiet))
}

pub fn entries() -> Vec<Entry> {
    const PIKACHU: &str = "ATK F1 V3 PIKACHU Edition";
    const EITHER: &[Model] = &[
        ("ATK", "Dragonfly F1 Pro", &[], &[0x3554_F502]),
        (
            "ATK",
            "Dragonfly F1 Pro Max",
            &[0x3554_F505],
            &[0x3554_F506],
        ),
        ("ATK", "Dragonfly F1", &[0x3554_F503, 0x3554_F50B], &[]),
        ("ATK", "Dragonfly F1S", &[], &[0x3554_F50A]),
        ("VXE", "R1", &[0x3554_F58E], &[0x3554_F58F]),
        ("VXE", "R1 4K", &[0x3554_F58D], &[]),
        ("VXE", "R1 Pro", &[0x3554_F58A], &[0x3554_F58C]),
        ("VXE", "無線滑鼠", &[0x3554_FB12], &[]),
    ];
    const FF04: &[Model] = &[
        ("VXE", "R1", &[0x373B_1085], &[0x373B_1271]),
        ("VXE", "R1 Pro", &[], &[0x373B_1272]),
        ("VXE", "R1 Pro Max", &[], &[0x373B_1273]),
    ];
    const FF02: &[Model] = &[
        ("VXE", "R1", &[0x3537_2106], &[]),
        ("Compx", "2.4G 無線滑鼠", &[0x3554_F527], &[]),
        ("HECATE", "G2M PRO", &[0x35BB_D011], &[0x35BB_D010]),
        ("HECATE", "G3M PRO", &[0x35BB_D3FB], &[0x35BB_D3FC]),
        ("HECATE", "G3M ULTRA", &[], &[0x35BB_D018]),
        ("HECATE", "G5M PRO", &[0x35BB_D013], &[0x35BB_D012]),
        ("HECATE", "G5M ULTRA", &[0x35BB_D017], &[0x35BB_D016]),
        ("HECATE", "無線滑鼠", &[], &[0x35BB_D3FA, 0x35BB_D3FD]),
        ("Kysona", "Chimera V2", &[0x3554_F512], &[]),
        // Pulsar、AJAZZ、Fantech 等多款共用
        ("", "", &[0x25A7_FA7C], &[0x25A7_FA7B]),
        (
            "Scyrox",
            "無線滑鼠",
            &[0x3554_F517, 0x3554_F5F4, 0x3554_F5F7],
            &[0x3554_F515, 0x3554_F5F6],
        ),
        ("VGN", "Dragonfly F1 V2 SE+", &[0x391D_1A32], &[0x391D_1038]),
        ("ATK", "A9 Air", &[0x373B_1278], &[]),
        ("ATK", "A9 Max Ultra 2.0", &[0x373B_11FE], &[0x373B_1270]),
        ("ATK", "A9 Ultimate", &[0x373B_11D9], &[0x373B_11B6]),
        ("ATK", "F1 Ultimate", &[0x373B_1031], &[0x373B_102E]),
        ("G-Wolves", "Lycan", &[0x33E4_3854], &[0x33E4_4719]),
        ("Hitscan", "Hyperlight", &[0x3770_0300], &[]),
        ("Kysona", "M600", &[0x3554_F57C], &[0x3554_F57D]),
        // Kysona 與 Redragon 共用
        ("", "", &[0x3554_F5D5], &[]),
        (
            "LAMZU",
            "Atlantis / Maya / Thorn",
            &[0x3554_F50D, 0x3554_F510],
            &[0x3554_F50F],
        ),
        ("Pulsar", "Feinmann F01", &[0x3710_5504], &[0x3710_7507]),
        (
            "Pulsar",
            "X2 / Xlite",
            &[0x3554_F508, 0x3554_F509],
            &[0x3554_F507],
        ),
        (
            "Pulsar",
            "CrazyLight",
            &[0x3710_5406],
            &[0x3710_3414, 0x3710_3527],
        ),
        ("VGN", "F2 Pro Max", &[0x3554_FB3E], &[0x3554_FB3D]),
        ("VXE", "MAD R", &[0x373B_104D], &[0x373B_103F]),
        ("VXE", "MAD R Major Plus", &[0x373B_1040], &[0x373B_104C]),
        ("Zaopin", "Z2 Mini", &[0x3554_F524], &[0x3554_F526]),
    ];
    const FEATURE: &[Model] = &[("", "", &[0x25A7_FA7C], &[0x25A7_FA7B])];
    const XM2WE: &[Model] = &[("Endgame Gear", "XM2we", &[0x3367_1961], &[])];
    let ff02 = Spot::exact(0xFF02, 0x0002);
    let frame = |spot: Spot| spot.both(0x08, exactly(17));
    let make = |style, spot| seen(Mouse, Odm::Compx(style), spot);
    let usual = |spot| public(Mouse, Odm::Compx(Style::Usual), spot);

    let first = frame(ff02);
    let second = frame(Spot::exact(0xFF04, 0x0002));
    let either = Entry {
        place: Place::Prefer(first, second),
        ..usual(first)
    };
    let mut all = models(either, EITHER);
    all.extend(models(usual(second), FF04));
    all.extend(models(usual(first), FF02));

    let pair = |ask: Spot, answer: Spot| Entry {
        place: Place::Pair(
            ask.feat(0x08, exactly(17)),
            answer.answer(0x09, exactly(17)),
        ),
        ..make(Style::Feature, ask)
    };
    let feature = pair(ff02, Spot::vendor());
    all.extend(models(feature, FEATURE));
    let known = Entry {
        place: feature.place,
        ..public(Mouse, Odm::Compx(Style::Feature), ff02)
    };
    all.extend(models(known.untested(), XM2WE));

    let eight_k = make(Style::Atk8k, first.mi(1).feat_len(0));
    all.extend(models(eight_k, &[("ATK", "8K M", &[0x373B_1303], &[])]));
    all.extend(models(
        eight_k.text(Text::Product(PIKACHU)),
        &[("ATK", "F1 V3 PIKACHU Edition", &[], &[0x373B_132A])],
    ));
    all.extend(models(
        make(Style::Zebronics, ff02.feat(0x06, exactly(8))),
        &[("Zebronics", "無線滑鼠", &[0x3554_FC0A], &[])],
    ));
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, read_entry, state};

    fn reply(id: u8, percent: u8, charging: u8, volts: [u8; 2], check: u8) -> Vec<u8> {
        let mut r = padded(
            &[id, 4, 0, 0, 0, 4, percent, charging, volts[0], volts[1]],
            17,
        );
        r[16] = check;
        r
    }

    /// 這些 373B 產品使用別的協定，不得送 Compx。
    #[test]
    fn other_373b_products_never_get_this_protocol() {
        let others = [
            0x10D8, 0x10EC, 0x10F0, 0x10F1, 0x112D, 0x1178, 0x1147, 0x1148, 0x1196, 0x2151, 0x2152,
            0x215E, 0x1154, 0x1155, 0x12F5, 0x124F, 0x11CA, 0x11CB, 0x1203, 0x1204, 0x1012, 0x305F,
            0x1028, 0x1029, 0x11DB, 0x11DC, 0x1216, 0x1223, 0x1224, 0x124C, 0x1263, 0x1264, 0x129E,
            0x12CD, 0x12DC, 0x1305, 0x1312, 0x133F,
        ];
        for e in crate::registry::entries() {
            let compx = matches!(e.protocol, crate::registry::Protocol::Odm(Odm::Compx(_)));
            let other = e.vendor == 0x373B && others.contains(&e.product);
            assert!(!(compx && other), "{:04X}", e.product);
        }
    }

    #[test]
    fn requests_match_the_specification() {
        let mut level = [0; 17];
        (level[0], level[1], level[16]) = (8, 4, 0x49);
        assert_eq!(request(LEVEL), level);
        assert_eq!(request(ONLINE)[16], 0x4A);
    }

    /// 規格範例：55% 放電、80% 充電（報告 ID 09）。
    #[test]
    fn reads_both_reply_forms() {
        for (r, percent, charging) in [
            (reply(8, 0x37, 0, [0x0F, 0x3C], 0xC3), 55, false),
            (reply(9, 0x50, 1, [0x10, 0x04], 0xDF), 80, true),
        ] {
            let mut link = Script::new().expect(&request(LEVEL), &[&r]);
            let reading = only(read_as(0x3554, 0xF58A, &mut link));
            assert_eq!(reading.percent, Some(percent));
            assert_eq!(reading.charging, Some(charging));
        }
    }

    #[test]
    fn broken_replies_are_not_accepted() {
        let good = reply(8, 0x37, 0, [0x0F, 0x3C], 0xC3);
        for (at, value) in [(0, 7), (1, 3), (2, 1), (5, 1), (6, 0x38), (16, 0)] {
            let mut bad = good.clone();
            bad[at] = value;
            assert_eq!(battery(&bad), None, "位元組 {at}");
        }
        assert_eq!(battery(&good[..16]), None);
        assert_eq!(battery(&[]), None);
        let mut link = Script::new().expect(&request(LEVEL), &[]);
        assert_eq!(state(read_as(0x3554, 0xF58A, &mut link)), State::Silent);
    }

    #[test]
    fn feature_transport_and_zebronics() {
        let feature = crate::testing::entry(0x3367, 0x1961, 0);
        let mut link = Script::new()
            .expect_feature(&request(LEVEL))
            .arriving(&reply(9, 0x50, 1, [0x10, 0x04], 0xDF));
        let reading = only(read_entry(feature, crate::Bus::Usb, &[], &mut link));
        assert_eq!(reading.percent, Some(80));
        let mut link = Script::new().fetch(6, &[6, 0, 0, 0, 0, 0x40, 0, 0]);
        assert_eq!(only(read_as(0x3554, 0xFC0A, &mut link)).percent, Some(64));
    }

    #[test]
    fn eight_k_receivers_are_asked_whether_the_mouse_is_there() {
        let online = |value: u8| {
            let mut r = padded(&[8, 3, 0, 0, 0, 1, value], 17);
            r[16] = 0x55_u8.wrapping_sub(sum(&r));
            r
        };
        let mut asleep = Script::new().expect(&request(ONLINE), &[&online(0)]);
        assert_eq!(state(read_as(0x373B, 0x1303, &mut asleep)), State::Away);
        let mut mute = Script::new().expect(&request(ONLINE), &[&online(1)]);
        assert_eq!(state(read_as(0x373B, 0x1303, &mut mute)), State::Mute);
        let r = reply(8, 0x37, 0, [0x0F, 0x3C], 0xC3);
        let mut link = Script::new()
            .expect(&request(ONLINE), &[&online(1)])
            .expect(&request(LEVEL), &[&r]);
        assert_eq!(only(read_as(0x373B, 0x1303, &mut link)).percent, Some(55));
        let mut empty = reply(8, 0, 0, [0x0F, 0x3C], 0);
        empty[16] = 0;
        empty[16] = 0x55_u8.wrapping_sub(sum(&empty));
        assert!(battery(&empty).is_some(), "其他型號：有電壓的 0% 是真的");
        let mut link = Script::new()
            .expect(&request(ONLINE), &[&online(1)])
            .expect(&request(LEVEL), &[&empty]);
        assert_eq!(state(read_as(0x373B, 0x1303, &mut link)), State::Mute);
    }
}
