//! Corsair：屬性協定（只用讀取）、較舊的鍵鼠協定，以及 VOID／HS70 耳機。

use deskkit_common::WirelessDeviceKind::{self, Headset, Keyboard, Mouse, Other};

use crate::link::{Link, LinkResult, Pipe, Unlabelled, ask, ask_unlabelled, body, byte};
use crate::reading::{Reading, SlotState, State, steps};
use crate::registry::{Entry, Place, Protocol, Scene, Spot};

/// 屬性協定的「讀取」；寫入的動詞不會出現在這個模組。
const READ: u8 = 0x02;
const BATTERY: u8 = 0x0F;
const CHARGING: u8 = 0x10;
const FIRMWARE: u8 = 0x13;
const PRODUCT: u8 = 0x12;
/// 已連上的配對裝置：位元 n 代表對象 08+n。
const CONNECTED: u8 = 0x36;

/// USB 裝置本身。
const ITSELF: u8 = 0x08;
/// 第一部配對的裝置。
const PAIRED: u8 = 0x09;

/// 產品使用的協定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// 鍵鼠；詢問從 `first` 起的 `count` 個對象
    Peripheral { first: u8, count: u8 },
    /// 鍵鼠接收器：先問接收器有哪些裝置連上，再逐一詢問
    Mapped,
    /// 耳機；`wake` 為要先讀三個屬性才會回答電量的接收器
    Headset { target: u8, wake: bool },
    /// 較舊的鍵鼠協定
    Older,
    /// VOID 與 HS70
    Void,
}

/// 讀取六次、每次 140 毫秒。
const WINDOW_MS: u64 = 840;

/// 屬性的回覆：狀態與數值。回覆不註明是哪一個屬性。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Property {
    status: u8,
    value: u16,
}

/// 解讀回覆。`relayed` 為經由接收器詢問配對裝置，此時來源必須是 1。
fn property(report: &[u8], headset: bool, relayed: bool) -> Option<Property> {
    // 耳機的回覆使用報告 01；鍵鼠是沒有編號的報告，部分裝置少了開頭的 00
    let fields = match report {
        [0x01, rest @ ..] if headset => rest,
        [0x00, 0x01, rest @ ..] if headset => rest,
        _ if headset => return None,
        [0x00, rest @ ..] => rest,
        other => other,
    };
    let [source, verb, status, low, high, ..] = *fields else {
        return None;
    };
    let from_expected = if relayed { source == 1 } else { source == 0 };
    (from_expected && verb == READ).then(|| Property {
        status,
        value: u16::from_le_bytes([low, high]),
    })
}

/// 一次屬性讀取的結果。
enum Asked {
    Value(u16),
    Refused,
    Nothing,
    Muddled,
}

struct Talk<'a> {
    link: &'a mut dyn Link,
    /// 送出時放在對象之前的位元組
    lead: &'static [u8],
    headset: bool,
}

impl Talk<'_> {
    fn get(&mut self, target: u8, which: u8) -> LinkResult<Asked> {
        let request = [self.lead, &[target, READ, which]].concat();
        let (headset, relayed) = (self.headset, target != ITSELF);
        let reply = ask_unlabelled(self.link, Pipe::Interrupt, &request, WINDOW_MS, |r| {
            property(r, headset, relayed)
        })?;
        Ok(match reply {
            Unlabelled::Answer(Property { status: 0, value }) => Asked::Value(value),
            Unlabelled::Answer(_) => Asked::Refused,
            Unlabelled::Nothing => Asked::Nothing,
            Unlabelled::Muddled => Asked::Muddled,
        })
    }

    /// 接收器要先收到這三個讀取才會回答電量；答案不使用。
    fn wake(&mut self) -> LinkResult<()> {
        for (target, which) in [(ITSELF, FIRMWARE), (ITSELF, PRODUCT), (PAIRED, PRODUCT)] {
            let request = [self.lead, &[target, READ, which]].concat();
            let headset = self.headset;
            ask(self.link, &request, 140, |r| {
                property(r, headset, target != ITSELF)
            })?;
        }
        Ok(())
    }

    /// 電量（千分比）與充電狀態。
    fn battery(&mut self, target: u8) -> LinkResult<State> {
        let mut level = None;
        for _ in 0..3 {
            match self.get(target, BATTERY)? {
                // 很小的數值較可能是前一個問題遲到的答案
                Asked::Value(value @ 10..=1_000) => {
                    level = Some(value);
                    break;
                }
                Asked::Value(_) => {}
                Asked::Muddled => return Ok(State::Muddled),
                Asked::Refused | Asked::Nothing => return Ok(State::Silent),
            }
        }
        let Some(level) = level else {
            return Ok(State::Silent);
        };
        let charging = match self.get(target, CHARGING)? {
            Asked::Value(1 | 3) => Some(true),
            Asked::Value(2) => Some(false),
            Asked::Muddled => return Ok(State::Muddled),
            _ => None,
        };
        let percent = u8::try_from((level + 5) / 10).unwrap_or(100);
        Ok(State::of(Reading::percent(percent).charging(charging)))
    }
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<Vec<SlotState>> {
    match style {
        Style::Peripheral { first, count } => {
            let mut talk = Talk {
                link,
                lead: &[0x00],
                headset: false,
            };
            let mut found = Vec::new();
            for slot in 0..count {
                let state = talk.battery(first + slot)?;
                let muddled = state == State::Muddled;
                found.push(SlotState { slot, state });
                if muddled {
                    break;
                }
            }
            Ok(found)
        }
        Style::Mapped => {
            let mut talk = Talk {
                link,
                lead: &[0x00],
                headset: false,
            };
            let connected = match talk.get(ITSELF, CONNECTED)? {
                Asked::Value(map) => map,
                Asked::Muddled => return Ok(State::Muddled.alone()),
                Asked::Refused | Asked::Nothing => return Ok(State::Silent.alone()),
            };
            let mut found = Vec::new();
            for slot in 0..7 {
                let state = if connected >> (slot + 1) & 1 == 0 {
                    State::Away
                } else {
                    talk.battery(PAIRED + slot)?
                };
                let muddled = state == State::Muddled;
                found.push(SlotState { slot, state });
                if muddled {
                    break;
                }
            }
            Ok(found)
        }
        Style::Headset { target, wake } => {
            // 公開來源在部分產品多寫一個 00；以裝置宣告的報告 ID 為準
            let lead: &[u8] = if scene.output_ids.contains(&0x02) {
                &[0x02]
            } else if scene.output_ids.contains(&0x00) {
                &[0x00, 0x02]
            } else {
                return Ok(State::Silent.alone());
            };
            let mut talk = Talk {
                link,
                lead,
                headset: true,
            };
            if wake {
                talk.wake()?;
            }
            Ok(talk.battery(target)?.alone())
        }
        Style::Older => {
            let reply =
                ask_unlabelled(link, Pipe::Interrupt, &[0x00, 0x0E, 0x50], WINDOW_MS, |r| {
                    older(body(r))
                })?;
            Ok(match reply {
                Unlabelled::Answer(reading) => State::of(reading),
                Unlabelled::Nothing => State::Silent,
                Unlabelled::Muddled => State::Muddled,
            }
            .alone())
        }
        Style::Void => {
            let state = ask(link, &[0xC9, 0x64], WINDOW_MS, void)?;
            Ok(state.unwrap_or(State::Silent).alone())
        }
    }
}

/// 五段電量與狀態。裝置只報告第幾段，這裡平均分配，因此只是大略的刻度；其他段數視為未知。
fn older(r: &[u8]) -> Option<Reading> {
    let (step, state) = (byte(r, 4)?, byte(r, 5)?);
    let charging = match state {
        1 => Some(false),
        2 => Some(true),
        _ => return None,
    };
    if step > 4 {
        return Some(Reading::unknown_level(charging));
    }
    Some(steps(step, 25, 4).charging(charging))
}

fn void(r: &[u8]) -> Option<State> {
    if byte(r, 0)? != 0x64 || byte(r, 3)? != 0xB1 {
        return None;
    }
    let reading = Reading::percent(byte(r, 2)? & 0x7F);
    Some(match byte(r, 4)? {
        0 => State::Away,
        1 | 2 => State::of(reading.charging(Some(false))),
        4 | 5 => State::of(reading.charging(Some(true))),
        _ => State::of(reading),
    })
}

pub fn entries() -> Vec<Entry> {
    const CORSAIR: u16 = 0x1B1C;
    const LEN: Option<(u16, u16)> = Some((65, 65));
    let new = |product, name, kind: WirelessDeviceKind, style, spot| {
        Entry::new(
            (CORSAIR, product),
            ("Corsair", name),
            kind,
            Protocol::Corsair(style),
            Place::One(spot),
        )
    };
    let paired = Style::Peripheral {
        first: PAIRED,
        count: 1,
    };
    let itself = Style::Peripheral {
        first: ITSELF,
        count: 1,
    };
    let vendor = Spot::vendor().both(0x00, LEN);
    let property = Spot::exact(0xFF42, 0x0001);
    let unnumbered = property.both(0x00, None);
    let mut all = Vec::new();
    for (name, kind, radio, cable) in [
        ("Dark Core RGB Pro", Mouse, 0x1B81, 0x1B80),
        ("Dark Core RGB Pro SE", Mouse, 0x1B7F, 0x1B7E),
        ("Harpoon RGB Wireless", Mouse, 0x1B65, 0x1B5E),
        ("Ironclaw RGB Wireless", Mouse, 0x1B66, 0x1B4C),
        ("K57 RGB Wireless", Keyboard, 0x1B62, 0x1B6E),
    ] {
        all.push(new(radio, name, kind, paired, vendor));
        all.push(new(cable, name, kind, itself, vendor).cable());
    }
    let several = Style::Peripheral {
        first: PAIRED,
        count: 3,
    };
    let headset = |target, wake| Style::Headset { target, wake };
    let (radio, waking) = (headset(PAIRED, false), headset(PAIRED, true));
    all.extend([
        new(0x1BA6, "Slipstream 無線裝置", Other, several, unnumbered),
        new(0x2B00, "無線裝置", Other, Style::Mapped, unnumbered).observed(),
        new(0x2B22, "Scimitar Elite SE", Mouse, itself, unnumbered)
            .cable()
            .observed(),
        new(0x2B07, "K65 PLUS Wireless", Keyboard, paired, unnumbered).observed(),
        new(0x1BDC, "M75 Wireless", Mouse, paired, unnumbered).observed(),
        new(0x0A97, "HS80 MAX Wireless", Headset, waking, property.mi(4)),
        new(
            0x2A02,
            "Virtuoso MAX Wireless",
            Headset,
            waking,
            property.mi(4),
        ),
        new(0x2A08, "VOID Wireless v2", Headset, waking, property.mi(4)),
        new(0x0A40, "Virtuoso RGB Wireless", Headset, waking, property).observed(),
        new(
            0x0A3E,
            "Virtuoso RGB Wireless SE",
            Headset,
            radio,
            property.mi(3),
        ),
        new(
            0x0A64,
            "Virtuoso RGB Wireless XT",
            Headset,
            radio,
            property.mi(3),
        ),
        new(
            0x0A3D,
            "Virtuoso RGB Wireless SE",
            Headset,
            headset(ITSELF, false),
            property.mi(3),
        )
        .cable(),
        new(
            0x0A62,
            "Virtuoso RGB Wireless XT",
            Headset,
            headset(ITSELF, false),
            property.mi(3),
        )
        .cable(),
        new(
            0x0A69,
            "HS80 RGB USB",
            Headset,
            headset(ITSELF, false),
            property.mi(3),
        )
        .observed(),
    ]);

    let older = Spot::page(0xFFC0).both(0x00, LEN);
    let older_pairs: [(&str, WirelessDeviceKind, &[u16], &[u16]); 3] = [
        ("Dark Core RGB", Mouse, &[0x1B64], &[0x1B35]),
        ("Dark Core RGB SE", Mouse, &[0x1B51], &[0x1B4B]),
        (
            "K63 Wireless",
            Keyboard,
            &[0x1B50, 0x1B8F],
            &[0x1B45, 0x1B8C],
        ),
    ];
    for (name, kind, radio, cable) in older_pairs {
        let entry = |p| new(p, name, kind, Style::Older, older).untested();
        all.extend(radio.iter().map(|&p| entry(p)));
        all.extend(cable.iter().map(|&p| entry(p).cable()));
    }

    let void = Spot::exact(0xFFC5, 0x0001)
        .mi(3)
        .out(0xC9, None)
        .answer(0x64, None);
    all.push(new(0x0A38, "HS70 Wireless", Headset, Style::Void, void));
    all.push(new(0x0A4F, "HS70 Pro Wireless", Headset, Style::Void, void));
    for product in [
        0x0A14, 0x0A16, 0x0A17, 0x0A1A, 0x0A1D, 0x0A2B, 0x0A51, 0x0A52, 0x0A55, 0x0A56, 0x0A75,
        0x1B1C, 0x1B23, 0x1B27, 0x1B29, 0x1B2A,
    ] {
        all.push(new(product, "VOID Wireless", Headset, Style::Void, void));
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::Bus;
    use crate::testing::{Script, only, padded, read_as, read_on, state};

    const CORSAIR: u16 = 0x1B1C;

    fn full(bytes: &[u8]) -> Vec<u8> {
        padded(bytes, 65)
    }

    /// 規格範例 1、2。
    #[test]
    fn mouse_through_its_receiver() {
        let level = full(&[0x00, 0x01, 0x02, 0x00, 0x5C, 0x03]);
        let mut link = Script::new()
            .expect(&[0x00, 0x09, 0x02, 0x0F], &[&level])
            .expect(
                &[0x00, 0x09, 0x02, 0x10],
                &[&full(&[0x00, 0x01, 0x02, 0x00, 0x01, 0x00])],
            );
        let reading = only(read_as(CORSAIR, 0x1B7F, &mut link));
        link.finished();
        assert_eq!((reading.percent, reading.charging), (Some(86), Some(true)));
    }

    /// 規格範例 3，裝置宣告報告 ID 02。
    #[test]
    fn headset_uses_the_declared_report_id() {
        let mut link = Script::new()
            .expect(
                &[0x02, 0x09, 0x02, 0x0F],
                &[&full(&[0x01, 0x01, 0x02, 0x00, 0xF4, 0x01])],
            )
            .expect(
                &[0x02, 0x09, 0x02, 0x10],
                &[&full(&[0x01, 0x01, 0x02, 0x00, 0x02, 0x00])],
            );
        let states = read_on(CORSAIR, 0x0A64, Bus::Usb, &[0x02], &mut link);
        link.finished();
        let reading = only(states);
        assert_eq!((reading.percent, reading.charging), (Some(50), Some(false)));

        let mut silent = Script::new();
        let states = read_on(CORSAIR, 0x0A64, Bus::Usb, &[0x07], &mut silent);
        assert_eq!(state(states), State::Silent);
        assert_eq!(silent.sent().len(), 0);
    }

    #[test]
    fn receivers_that_need_waking_get_only_property_reads() {
        let mut link = Script::new();
        read_on(CORSAIR, 0x2A08, Bus::Usb, &[0x02], &mut link);
        let sent = link.sent();
        assert_eq!(
            sent[..3],
            [
                vec![0x02, 0x08, 0x02, 0x13],
                vec![0x02, 0x08, 0x02, 0x12],
                vec![0x02, 0x09, 0x02, 0x12]
            ]
        );
        assert!(sent.iter().all(|r| r[2] == READ));
    }

    #[test]
    fn icue_talking_at_the_same_time_gives_no_reading() {
        let mut link = Script::new().arriving(&full(&[0x00, 0x01, 0x02, 0x00, 0x5C, 0x03]));
        assert_eq!(state(read_as(CORSAIR, 0x1B7F, &mut link)), State::Muddled);
        assert_eq!(link.sent().len(), 0);
    }

    #[test]
    fn late_answers_and_errors_are_not_levels() {
        let late = full(&[0x00, 0x01, 0x02, 0x00, 0x02, 0x00]);
        let request = [0x00, 0x09, 0x02, 0x0F];
        let mut link = Script::new()
            .expect(&request, &[&late])
            .expect(&request, &[&late])
            .expect(&request, &[&late]);
        assert_eq!(state(read_as(CORSAIR, 0x1B7F, &mut link)), State::Silent);
        link.finished();
        // 音量事件、錯誤來源、寫入動詞與太短的報告
        assert_eq!(property(&[0x0E, 0, 0, 0, 0, 0], true, true), None);
        assert_eq!(property(&[0, 0, 2, 0, 1, 1], false, true), None);
        assert_eq!(property(&[0, 1, 1, 0, 1, 1], false, true), None);
        assert_eq!(property(&[0, 1, 2], false, true), None);
        // 少了開頭 00 的形式
        assert_eq!(
            property(&[1, 2, 0, 0x5C, 3], false, true),
            Some(Property {
                status: 0,
                value: 860
            })
        );
    }

    /// 規格範例 4。
    #[test]
    fn void_and_its_microphone_boom() {
        let mut link = Script::new().expect(
            &[0xC9, 0x64],
            &[&[0x65, 1, 2, 3, 4], &[0x64, 0x00, 0xD0, 0xB1, 0x01]],
        );
        let reading = only(read_as(CORSAIR, 0x0A55, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(80), Some(false)));
        assert_eq!(void(&[0x64, 0, 0x50, 0xB1, 0]), Some(State::Away));
        assert_eq!(void(&[0x64, 0, 0x50, 0xB2, 1]), None);
        assert_eq!(void(&[0x64, 0]), None);
    }

    /// 規格範例 5。
    #[test]
    fn older_protocol_steps() {
        assert_eq!(
            older(&[9, 9, 9, 9, 3, 1]),
            Some(Reading::percent(75).estimated().charging(Some(false)))
        );
        let levels = [0, 1, 2, 3, 4].map(|step| older(&[0, 0, 0, 0, step, 1]));
        let levels = levels.map(|r| r.and_then(|r| r.percent));
        assert_eq!(levels, [0, 25, 50, 75, 100].map(Some));
        assert_eq!(older(&[0, 0, 0, 0, 6, 2]).and_then(|r| r.percent), None);
        assert_eq!(older(&[0; 6]), None);
        assert_eq!(older(&[0; 4]), None);
    }

    /// 規格範例：屬性 36 的值 06 代表目標 09 與 0A。
    #[test]
    fn receivers_say_which_devices_are_connected() {
        let entry = crate::testing::entry(0x1B1C, 0x2B00, 0);
        let mut link = Script::new()
            .expect(&[0, 8, 2, 0x36], &[&[0, 0, 2, 0, 0x06, 0]])
            .expect(&[0, 9, 2, 0x0F], &[&[0, 1, 2, 0, 0xF4, 0x01]])
            .expect(&[0, 9, 2, 0x10], &[&[0, 1, 2, 0, 2, 0]])
            .expect(&[0, 0x0A, 2, 0x0F], &[&[0, 1, 2, 0, 0x20, 0x03]])
            .expect(&[0, 0x0A, 2, 0x10], &[&[0, 1, 2, 0, 1, 0]]);
        let found = crate::testing::read_entry(entry, crate::Bus::Usb, &[], &mut link);
        link.finished();
        let level = |i: usize| match &found[i].state {
            State::Level(reading) => (reading.percent, reading.charging),
            other => unreachable!("{other:?}"),
        };
        assert_eq!(level(0), (Some(50), Some(false)));
        assert_eq!(level(1), (Some(80), Some(true)));
        assert!(found[2..].iter().all(|one| one.state == State::Away));
    }
}
