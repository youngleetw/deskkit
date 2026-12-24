//! 達爾優（260D）的滑鼠與 EK75 Pro 鍵盤。
//!
//! 同一個 VID 有三種協定，以產品 ID 與集合分辨，不輪流嘗試。

use deskkit_common::WirelessDeviceKind::{Keyboard, Mouse};

use super::{Model, Poll, Style as Odm, Talk, compx, is_cable, level, models, public, seen};
use crate::engine::Access;
use crate::interface::Bus;
use crate::link::{Link, LinkResult, drain, wait_for};
use crate::reading::{Reading, SlotState, State, share};
use crate::registry::{Entry, Place, Scene, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Compx：feature 報告 08 發問，另一個集合的輸入報告 09 回答
    Split {
        /// 有人在這個型號上讀到過 0–100 的數值
        seen_working: bool,
    },
    /// Compx：同一個集合收發
    Plain,
    /// 可配對多部裝置的接收器：feature 報告 0A
    Hub,
    /// 同一種格式，直接以充電線連接
    Direct,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::Hub | Self::Direct => Access::FeatureOnly,
            _ => Access::Converse,
        }
    }
}

const DAREU: u16 = 0x260D;
/// 接收器最多配對幾部裝置。
const MOST_SLOTS: u8 = 5;

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<Vec<SlotState>> {
    let state = match style {
        Style::Split { seen_working } => {
            drain(link)?;
            link.set_feature(&compx::request(compx::LEVEL))?;
            wait_for(link, 1_000, |r| split(r, seen_working || is_cable(scene)))?
        }
        Style::Plain => {
            let once = Talk {
                tries: 1,
                gap: 0,
                window: 1_000,
            };
            once.ask(link, &compx::request(compx::LEVEL), compx::battery)?
        }
        Style::Hub => return hub(link),
        Style::Direct => {
            let state = slot_level(link, 0)?.unwrap_or(State::Silent);
            return Ok(with_unit(state, scene).alone());
        }
    };
    Ok(state.unwrap_or(State::Silent).alone())
}

/// 檢查碼的規則沒有完全確認，因此只看長度與欄位。
fn split(r: &[u8], full_scale: bool) -> Option<State> {
    let [0x09, 0x04, 0x00, _, _, _, percent, charging, ..] = *r else {
        return None;
    };
    if r.len() != 17 {
        return None;
    }
    let charging = Some(charging != 0);
    Some(match percent {
        // 沒有測過的型號可能以 0–10 表示電量，分不出來
        1..=10 if !full_scale => State::of(Reading::unknown_level(charging)),
        _ => level(percent, charging),
    })
}

const POLL: Poll = Poll {
    first: 30,
    gap: 30,
    reads: 15,
};

/// 是不是 `slot` 對這個指令完成後的回覆；是的話取出資料。
fn data<'a>(r: &'a [u8], slot: u8, command: [u8; 2]) -> Option<&'a [u8]> {
    let [0x0A, done, _, category, code, _, _, ref data @ ..] = *r else {
        return None;
    };
    (done == slot << 4 | 0x02 && [category, code] == command).then_some(data)
}

fn slot_level(link: &mut dyn Link, slot: u8) -> LinkResult<Option<State>> {
    POLL.ask(link, &[0x0A, slot << 4, 0x04, 0x07, 0x80], |r| {
        let &[stage, now, most, ..] = data(r, slot, [0x07, 0x80])? else {
            return None;
        };
        let most = if most == 0 { 100 } else { most };
        let charging = match stage {
            0 => Some(false),
            1 | 2 => Some(true),
            _ => None,
        };
        (now <= most).then(|| level(share(u32::from(now), u32::from(most)), charging))
    })
}

/// 一部配對的裝置：是否在線與產品 ID。
type Paired = (bool, u16);

fn paired(link: &mut dyn Link) -> LinkResult<Option<Vec<Paired>>> {
    POLL.ask(link, &[0x0A, 0x00, 0x06, 0x00, 0xA0], |r| {
        let (count, list) = data(r, 0, [0x00, 0xA0])?.split_first()?;
        let list = list.chunks_exact(3).take((*count).min(MOST_SLOTS).into());
        Some(
            list.map(|one| (one[0] != 0, u16::from_be_bytes([one[1], one[2]])))
                .collect(),
        )
    })
}

fn hub(link: &mut dyn Link) -> LinkResult<Vec<SlotState>> {
    let Some(list) = paired(link)? else {
        return Ok(State::Silent.alone());
    };
    if list.is_empty() {
        return Ok(State::Away.alone());
    }
    let mut states = Vec::with_capacity(list.len());
    for (slot, (online, product)) in (1..).zip(&list) {
        let mut state = if *online {
            slot_level(link, slot)?.unwrap_or(State::Silent)
        } else {
            State::Away
        };
        if let State::Level(reading) = &mut state {
            let (name, kind) = match product {
                0x0046 => ("DAREU EK75 Pro", Keyboard),
                0x1148 => ("DAREU A980 Pro", Mouse),
                _ => ("DAREU 無線裝置", deskkit_common::WirelessDeviceKind::Other),
            };
            reading.name = Some(name.to_string());
            reading.kind = Some(kind);
            // 兩部同型號的裝置不能當成同一部
            if list.iter().filter(|(_, other)| other == product).count() == 1 {
                reading.unit = Some(unit(*product));
            }
        }
        states.push(SlotState { slot, state });
    }
    Ok(states)
}

/// 用來合併同一部裝置的有線與無線讀數。
fn unit(product: u16) -> [u8; 4] {
    (u32::from(DAREU) << 16 | u32::from(product)).to_be_bytes()
}

/// 直接連接的裝置沒有清單可查，以自己的產品 ID 識別。
fn with_unit(mut state: State, scene: &Scene) -> State {
    if let State::Level(reading) = &mut state {
        reading.unit = Some(unit(scene.entry.product));
    }
    state
}

pub fn entries() -> Vec<Entry> {
    const SPLIT_SEEN: &[Model] = &[
        ("DAREU", "無線滑鼠", &[0x260D_1074], &[]),
        ("DAREU", "EM901X", &[], &[0x260D_1090]),
    ];
    const SPLIT: &[Model] = &[
        (
            "DAREU",
            "無線滑鼠",
            &[0x260D_1026, 0x260D_1062, 0x260D_1079],
            &[],
        ),
        ("Sharkoon", "Skiller SGM50W", &[0x260D_1125], &[]),
        ("DAREU", "A950", &[], &[0x260D_1084]),
        ("DAREU", "A955", &[], &[0x260D_1097]),
    ];
    // 沒有介面編號的紀錄
    const SPLIT_ANYWHERE: &[Model] = &[
        ("DAREU", "EH755", &[0x260D_2013], &[]),
        ("DAREU", "無線滑鼠", &[0x260D_2017], &[]),
    ];
    const PLAIN: &[Model] = &[
        (
            "DAREU",
            "無線滑鼠",
            &[0x260D_1108, 0x260D_1219, 0x260D_1227, 0x260D_1288],
            &[],
        ),
        ("DAREU", "Zenith Pro", &[0x260D_1114], &[0x260D_1143]),
        ("DAREU", "A950G", &[0x260D_1118], &[]),
        ("DAREU", "AE7", &[0x260D_1257], &[]),
        ("DAREU", "AE6 V2", &[0x260D_1261], &[]),
        ("DAREU", "A950 Pro", &[0x260D_1112], &[]),
    ];
    const PLAIN_PUBLIC: &[Model] = &[
        ("DAREU", "A950 Pro", &[0x260D_1115], &[]),
        ("DAREU", "A950 Air", &[0x260D_1175], &[]),
        (
            "DAREU",
            "A950 Wing",
            &[0x260D_1154, 0x260D_1334],
            &[0x260D_1196],
        ),
        ("DAREU", "CM610 MAX", &[0x260D_1156], &[]),
    ];

    let style = Odm::Dareu;
    let ask = Spot::exact(0xFF02, 0x0002)
        .feat(0x08, exactly(17))
        .over(Bus::Usb);
    let answer = Spot::exact(0xFF01, 0x0000)
        .answer(0x09, exactly(17))
        .over(Bus::Usb);
    let split = |seen_working, ask, answer| Entry {
        place: Place::Pair(ask, answer),
        ..seen(Mouse, style(Style::Split { seen_working }), ask)
    };
    let plain = Spot::exact(0xFF02, 0x0002)
        .mi(1)
        .both(0x08, exactly(17))
        .over(Bus::Usb);
    let hub = Spot::exact(0x000C, 0x0001)
        .feat(0x0A, exactly(65))
        .over(Bus::Usb);
    let known = |kind, one| public(kind, style(one), hub).untested();
    [
        models(split(true, ask.mi(1), answer.mi(1)), SPLIT_SEEN),
        models(split(false, ask.mi(1), answer.mi(1)), SPLIT),
        models(split(false, ask, answer), SPLIT_ANYWHERE),
        models(seen(Mouse, style(Style::Plain), plain), PLAIN),
        models(
            public(Mouse, style(Style::Plain), plain).untested(),
            PLAIN_PUBLIC,
        ),
        models(
            known(Keyboard, Style::Hub),
            &[("DAREU", "EK75 Pro", &[0x260D_0042], &[])],
        ),
        models(
            known(Keyboard, Style::Direct),
            &[("DAREU", "EK75 Pro", &[], &[0x260D_0046])],
        ),
        models(
            known(Mouse, Style::Hub).observed(),
            &[("DAREU", "無線滑鼠", &[0x260D_1131], &[])],
        ),
        models(
            known(Mouse, Style::Direct),
            &[("DAREU", "A980 Pro", &[], &[0x260D_1148])],
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, entry, interface, only, padded, read_as, state};

    fn ask() -> Vec<u8> {
        padded(&[8, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x49], 17)
    }

    fn reply(id: u8, head: &[u8], check: u8) -> Vec<u8> {
        let mut r = padded(&[&[id, 4, 0, 0, 0, 2], head].concat(), 17);
        r[16] = check;
        r
    }

    /// 規格範例：62% 放電、81% 充電。
    #[test]
    fn split_transport() {
        for (r, percent, charging) in [
            (reply(9, &[0x3E], 0x08), 62, false),
            (reply(9, &[0x51, 1], 0xF4), 81, true),
        ] {
            let mut link = Script::new()
                .expect_feature(&ask())
                .arriving(&[9, 1, 0])
                .arriving(&r);
            let reading = only(read_as(DAREU, 0x1074, &mut link));
            assert_eq!(reading.percent, Some(percent));
            assert_eq!(reading.charging, Some(charging));
        }
        // 沒有測過的型號：1–10 可能是格數
        let low = reply(9, &[8], 0);
        for (product, percent) in [(0x1026, None), (0x1074, Some(8))] {
            let mut link = Script::new().expect_feature(&ask()).arriving(&low);
            assert_eq!(only(read_as(DAREU, product, &mut link)).percent, percent);
        }
        assert_eq!(split(&low[..16], true), None);
    }

    /// 規格範例：44% 放電、79% 充電。
    #[test]
    fn plain_transport() {
        for (r, percent, charging) in [
            (reply(8, &[0x2C, 0, 0x0E, 0xD8], 0x35), 44, false),
            (reply(8, &[0x4F, 1, 0x0F, 0xFA], 0xEE), 79, true),
        ] {
            let mut link = Script::new().expect(&ask(), &[&r]);
            let reading = only(read_as(DAREU, 0x1114, &mut link));
            assert_eq!(reading.percent, Some(percent));
            assert_eq!(reading.charging, Some(charging));
        }
    }

    fn list(entries: &[u8]) -> Vec<u8> {
        let count = u8::try_from(entries.len() / 3).expect("數量");
        padded(&[&[0x0A, 2, 6, 0, 0xA0, 0, 0, count], entries].concat(), 65)
    }

    /// 規格範例：槽 1 是在線的 1148、85% 充電。
    #[test]
    fn the_receiver_is_asked_only_about_devices_that_are_there() {
        let answer = padded(&[0x0A, 0x12, 4, 7, 0x80, 0, 0, 1, 0x55, 0x64], 65);
        let mut link = Script::new()
            .expect_feature(&[0x0A, 0, 6, 0, 0xA0])
            .fetch(0x0A, &[0x0A, 0, 6, 0, 0xA0])
            .fetch(0x0A, &list(&[1, 0x11, 0x48, 0, 0x12, 0x34]))
            .expect_feature(&[0x0A, 0x10, 4, 7, 0x80])
            .fetch(0x0A, &list(&[1, 0x11, 0x48]))
            .fetch(0x0A, &answer);
        let states = read_as(DAREU, 0x1131, &mut link);
        link.finished();
        assert_eq!(states.len(), 2);
        assert_eq!((states[0].slot, states[1].slot), (1, 2));
        assert_eq!(states[1].state, State::Away);
        let State::Level(reading) = &states[0].state else {
            unreachable!("{states:?}")
        };
        assert_eq!((reading.percent, reading.charging), (Some(85), Some(true)));
        assert_eq!(reading.name.as_deref(), Some("DAREU A980 Pro"));
        assert_eq!(reading.unit, Some([0x26, 0x0D, 0x11, 0x48]));

        let mut empty = Script::new()
            .expect_feature(&[0x0A, 0, 6, 0, 0xA0])
            .fetch(0x0A, &list(&[]));
        assert_eq!(state(read_as(DAREU, 0x0042, &mut empty)), State::Away);
    }

    /// 規格範例：槽 0，5 格中的 3 格。
    #[test]
    fn a_cable_is_asked_directly() {
        let ask: &[u8] = &[0x0A, 0, 4, 7, 0x80];
        let answer = padded(&[0x0A, 2, 4, 7, 0x80, 0, 0, 0, 3, 5], 65);
        let mut link = Script::new().expect_feature(ask).fetch(0x0A, &answer);
        let reading = only(read_as(DAREU, 0x1148, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(60), Some(false)));
        assert_eq!(reading.unit, Some([0x26, 0x0D, 0x11, 0x48]));
        let parse = |now, most| {
            let r = padded(&[0x0A, 2, 4, 7, 0x80, 0, 0, 0, now, most], 65);
            let mut link = Script::new().expect_feature(ask).fetch(0x0A, &r);
            for _ in 0..14 {
                link = link.fetch(0x0A, &r);
            }
            state(read_as(DAREU, 0x0046, &mut link))
        };
        assert_eq!(parse(6, 5), State::Silent);
        assert!(matches!(parse(70, 0), State::Level(r) if r.percent == Some(70)));
    }

    #[test]
    fn collections_must_match_exactly() {
        let ask = crate::HidInterface {
            number: Some(1),
            feature_ids: vec![8],
            feature_len: 17,
            ..interface(DAREU, 0x1074, 0xFF02, 2)
        };
        let answer = crate::HidInterface {
            number: Some(1),
            input_ids: vec![9],
            input_len: 17,
            ..interface(DAREU, 0x1074, 0xFF01, 0)
        };
        let entry = entry(DAREU, 0x1074, 0);
        assert_eq!(entry.locate(&[(3, &ask), (4, &answer)]), Some(vec![3, 4]));
        assert_eq!(entry.locate(&[(3, &ask)]), None);
        assert_eq!(entry.locate(&[(3, &ask), (4, &answer), (5, &answer)]), None);
        let elsewhere = crate::HidInterface {
            usage_page: 0xFF05,
            ..answer
        };
        assert_eq!(entry.locate(&[(3, &ask), (4, &elsewhere)]), None);
    }

    /// 260D 由多家共用：沒有列在規格裡的產品一律不送。
    #[test]
    fn unlisted_products_stay_out() {
        for product in [0x0022, 0x1193] {
            assert!(!crate::registry::is_listed(DAREU, product));
        }
        let ours = crate::registry::entries().iter();
        assert!(ours.filter(|e| e.vendor == DAREU).all(Entry::needs_opt_in));
    }
}
