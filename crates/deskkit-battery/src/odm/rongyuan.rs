//! 容圓接收器（Akko、`MonsGeek`、VALKYRIE、VGN、WOB）與 ROYALAXE R87：65 位元組 feature。

use deskkit_common::WirelessDeviceKind::{self, Keyboard, Mouse};

use super::{Model, Poll, Style as Odm, level, models, seen};
use crate::link::{Link, LinkResult, byte, sum};
use crate::reading::{Reading, SlotState, State};
use crate::registry::{Entry, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// `prefers_new`：同時符合新舊版時採新版
    Receiver {
        prefers_new: bool,
    },
    /// iLovbee B75pro：不填檢查碼，欄位嚴格檢查
    B75,
    Royalaxe,
}

/// 位元 8 為前面各位元組總和的反相。
fn request(command: u8) -> [u8; 9] {
    let mut request = [0; 9];
    request[1] = command;
    request[8] = !sum(&request);
    request
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<Vec<SlotState>> {
    let poll = |first| Poll {
        first,
        gap: 25,
        reads: 3,
    };
    let states = match style {
        Style::Receiver { prefers_new } => {
            poll(45).ask(link, &request(0xF7), |r| receiver(r, prefers_new))?
        }
        Style::B75 => poll(14).ask(link, &[0x00, 0xF7], b75)?.map(State::alone),
        Style::Royalaxe => {
            let mut blank = 0;
            let state = poll(25).ask(link, &request(0x83), |r| {
                blank += u32::from(!r.is_empty() && r.iter().all(|b| *b == 0));
                royalaxe(r)
            })?;
            // 三次都是空白才改讀 Akko 的狀態；回了別的內容就不再送任何東西
            let state = match state {
                None if blank == 3 => poll(25).ask(link, &[0x00, 0xFB], akko)?,
                other => other,
            };
            state.map(State::alone)
        }
    };
    Ok(states.unwrap_or_else(|| State::Silent.alone()))
}

/// 接收器記著的狀態；可能同時有鍵盤與滑鼠。
fn receiver(r: &[u8], prefers_new: bool) -> Option<Vec<SlotState>> {
    let p: &[u8; 7] = r.get(1..8)?.try_into().ok()?;
    if r[0] != 0 {
        return None;
    }
    let old = p[4] == 1 && p[6] == 1;
    let new = p[0] <= 1 && p[5] == 1 && matches!(p[6], 1..=3);
    if old && !(new && prefers_new) {
        // 百分比與充電都是 0：沒有資料
        return Some(level(p[1], Some(p[3] == 1)).alone());
    }
    if !new {
        return None;
    }
    let slot = |slot, percent, asleep, kind: WirelessDeviceKind, name: &str| SlotState {
        slot,
        state: if asleep {
            State::Away
        } else {
            match level(percent, None) {
                State::Level(reading) => State::Level(Reading {
                    kind: Some(kind),
                    name: Some(name.to_string()),
                    ..reading
                }),
                other => other,
            }
        },
    };
    let keyboard = slot(0, p[1], p[3] != 0, Keyboard, "2.4G 鍵盤");
    let mouse = slot(1, p[2], p[4] != 0, Mouse, "2.4G 滑鼠");
    Some(match p[6] {
        1 => vec![keyboard],
        2 => vec![mouse],
        _ => vec![keyboard, mouse],
    })
}

fn b75(r: &[u8]) -> Option<State> {
    let [0, 0..=1, percent, 0, asleep, 1, 0..=1, 1, 0, 0, 1, ..] = *r else {
        return None;
    };
    Some(if asleep == 0 {
        level(percent, None)
    } else {
        State::Away
    })
}

fn royalaxe(r: &[u8]) -> Option<State> {
    let [0, one, percent, charging, online, two, three, ..] = *r else {
        return None;
    };
    match (online, two, three) {
        (1, 0, 1) => Some(level(percent, Some(charging != 0))),
        // 百分比是睡著之前的舊值；全部是 0 則是別的接收器
        (0, _, 0) if one == 0 && byte(r, 2)? != 0 => Some(State::Away),
        _ => None,
    }
}

/// 睡眠時的百分比是舊值。
fn akko(r: &[u8]) -> Option<State> {
    match *r {
        // 醒著或閒置
        [0, 1, percent, 0 | 1, 1, ..] => Some(level(percent, None)),
        [0, 0, 1..=100, 1, 0, ..] => Some(State::Away),
        _ => None,
    }
}

pub fn entries() -> Vec<Entry> {
    const SECOND: &[Model] = &[
        ("Akko", "Air 01", &[0x3151_5006], &[]),
        ("Valkyrie", "M1", &[0x3151_4026], &[]),
        ("Valkyrie", "VK M3 Basic", &[0x374A_0331], &[]),
    ];
    const SHARED: &[Model] = &[(
        "MonsGeek",
        "2.4G 無線鍵盤",
        &[0x3151_4011, 0x3151_4015],
        &[],
    )];
    const ANYWHERE: &[Model] = &[
        (
            "VGN",
            "Dragonfly F1 V2 Pro Max",
            &[0x391D_1A13],
            &[0x391D_1015],
        ),
        ("WOB", "Rainy S1", &[0x3151_5043], &[]),
    ];
    let status = Spot::exact(0xFFFF, 0x0002).feat(0x00, exactly(65));
    let make = |kind, style, spot| seen(kind, Odm::RongYuan(style), spot);
    let old = Style::Receiver { prefers_new: false };
    let new = Style::Receiver { prefers_new: true };
    // 系統鍵盤集合：以零存取權開啟，只收發 feature 報告
    let keyboard = Spot::exact(0x0001, 0x0006).mi(0).feat(0x00, exactly(65));
    [
        models(make(Mouse, old, status.mi(2)), SECOND),
        models(make(Keyboard, new, status.mi(2)), SHARED),
        models(make(Mouse, old, status), ANYWHERE),
        models(
            make(Keyboard, Style::B75, status.mi(2)),
            &[("iLovbee", "B75pro / VK87", &[0x3151_504E], &[])],
        ),
        models(
            make(Keyboard, Style::Royalaxe, keyboard),
            &[("ROYALAXE / Akko", "無線鍵盤", &[0x25A7_2420], &[])],
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    fn answered(ids: (u16, u16), ask: &[u8], reply: &[u8]) -> Vec<SlotState> {
        let mut link = Script::new()
            .expect_feature(ask)
            .fetch(0, &padded(reply, 65))
            .fetch(0, &padded(reply, 65))
            .fetch(0, &padded(reply, 65));
        read_as(ids.0, ids.1, &mut link)
    }

    const F7: &[u8] = &[0, 0xF7, 0, 0, 0, 0, 0, 0, 0x08];

    /// 規格範例：鍵盤 65%、滑鼠睡眠。
    #[test]
    fn keyboards_and_mice_behind_one_receiver() {
        let id = (0x3151, 0x4011);
        let reading = only(answered(id, F7, &[0, 0, 0x41, 0, 0, 0, 1, 1]));
        assert_eq!((reading.percent, reading.charging), (Some(65), None));
        assert_eq!(reading.kind, Some(Keyboard));
        let asleep = answered(id, F7, &[0, 0, 0, 0x32, 0, 1, 1, 2]);
        assert_eq!(asleep.len(), 1);
        assert_eq!((asleep[0].slot, &asleep[0].state), (1, &State::Away));
        let both = answered(id, F7, &[0, 0, 80, 60, 0, 0, 1, 3]);
        assert_eq!(both.len(), 2);
    }

    #[test]
    fn old_and_new_layouts() {
        let ambiguous = &[0, 0, 70, 0, 1, 1, 1, 1];
        // 4011 曾把睡眠誤判為充電，一律採新版
        let got = answered((0x3151, 0x4011), F7, ambiguous);
        assert_eq!(state(got), State::Away);
        let reading = only(answered((0x3151, 0x4026), F7, ambiguous));
        assert_eq!((reading.percent, reading.charging), (Some(70), Some(true)));
        assert_eq!(receiver(&[0, 0, 70, 0, 0, 0, 0, 1], true), None);
        assert_eq!(receiver(&[0, 0, 70], true), None);
    }

    /// 規格範例：iLovbee 53%、ROYALAXE 76% 充電。
    #[test]
    fn strict_replies() {
        let good = [0, 0, 0x35, 0, 0, 1, 0, 1, 0, 0, 1];
        let got = answered((0x3151, 0x504E), &[0, 0xF7], &good);
        assert_eq!(only(got).percent, Some(53));
        for at in [3, 5, 7, 8, 10] {
            let mut bad = good;
            bad[at] ^= 1;
            assert_eq!(b75(&bad), None);
        }
        let ask: &[u8] = &[0, 0x83, 0, 0, 0, 0, 0, 0, 0x7C];
        let id = (0x25A7, 0x2420);
        let reading = only(answered(id, ask, &[0, 0, 0x4C, 1, 1, 0, 1]));
        assert_eq!((reading.percent, reading.charging), (Some(76), Some(true)));
        assert_eq!(state(answered(id, ask, &[0, 0, 0x4C])), State::Away);

        let blank = padded(&[0], 65);
        for (reply, expected) in [
            (&[0, 1, 0x38, 0, 1], level(56, None)),
            (&[0, 1, 0x38, 1, 1], level(56, None)),
            (&[0, 0, 0x38, 1, 0], State::Away),
        ] {
            let mut link = Script::new()
                .expect_feature(ask)
                .fetch(0, &blank)
                .fetch(0, &blank)
                .fetch(0, &blank)
                .expect_feature(&[0, 0xFB])
                .fetch(0, &padded(reply, 65));
            assert_eq!(state(read_as(id.0, id.1, &mut link)), expected);
        }
        let other = answered(id, ask, &[0, 5, 5, 5, 5, 5, 5]);
        assert_eq!(state(other), State::Silent);
    }
}
