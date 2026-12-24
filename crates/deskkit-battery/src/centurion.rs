//! Logitech Centurion：新一代耳機使用的 64 位元組訊框。耳機在接收器後面，要經由「橋接」功能轉送。

use deskkit_common::WirelessDeviceKind::Headset;

use crate::link::{Link, LinkResult, ask, byte, word_be};
use crate::reading::{Reading, State};
use crate::registry::{Entry, Place, Protocol, Spot, Text};

const BRIDGE: u16 = 0x0003;
const BATTERY: u16 = 0x0104;
/// 自己的軟體編號。
const SOFTWARE: u8 = 0x0A;
/// 規格的參考重試節奏為四次 125 毫秒。
const WINDOW_MS: u64 = 500;

/// 訊框開頭與耳機的位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    prefix: &'static [u8],
    bridged: bool,
    /// 百分比以 10% 為一級
    tens: bool,
}

const NEW: &[u8] = &[0x50, 0x23];
const FIRST: &[u8] = &[0x51];

/// 加上開頭與長度；長度比內容多一（旗標也算在內）。
fn frame(prefix: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut out = prefix.to_vec();
    out.push(u8::try_from(payload.len() + 1).unwrap_or(u8::MAX));
    out.push(0x00);
    out.extend_from_slice(payload);
    out
}

/// 取出訊框內容；旗標不是 0 的是較長訊息的一部分，不處理。
fn payload<'a>(prefix: &[u8], report: &'a [u8]) -> Option<&'a [u8]> {
    let rest = report.strip_prefix(prefix)?;
    let [length, 0x00, body @ ..] = rest else {
        return None;
    };
    body.get(..usize::from(*length).checked_sub(1)?)
}

/// 經由橋接收到的回覆。
#[derive(Debug, PartialEq, Eq)]
enum Relayed {
    /// 內層功能的資料
    Data(Vec<u8>),
    /// 內層功能回報錯誤
    Refused,
    /// 耳機沒有連上接收器
    Off,
}

struct Talk<'a> {
    link: &'a mut dyn Link,
    prefix: &'static [u8],
    software: u8,
}

impl Talk<'_> {
    /// 直接詢問接到電腦的這一端。
    fn local(&mut self, feature: u8, function: u8, params: &[u8]) -> LinkResult<Option<Vec<u8>>> {
        let call = (function << 4) | self.software;
        let message = [&[feature, call], params].concat();
        let prefix = self.prefix;
        ask(self.link, &frame(prefix, &message), WINDOW_MS, |report| {
            payload(prefix, report)?
                .strip_prefix(&[feature, call])
                .map(<[u8]>::to_vec)
        })
    }

    /// 經由橋接詢問耳機：先收到確認，真正的答案以事件形式送來。
    fn relayed(
        &mut self,
        bridge: u8,
        feature: u8,
        function: u8,
        params: &[u8],
    ) -> LinkResult<Option<Relayed>> {
        let call = (function << 4) | self.software;
        let inner = [&[0x00, feature, call], params].concat();
        let length = u16::try_from(inner.len()).unwrap_or(0).to_be_bytes();
        let message = [&[bridge, 0x10 | self.software], &length[..], &inner[..]].concat();
        let prefix = self.prefix;
        ask(self.link, &frame(prefix, &message), WINDOW_MS, |report| {
            relayed_reply(payload(prefix, report)?, bridge, feature, call)
        })
    }
}

fn relayed_reply(body: &[u8], bridge: u8, feature: u8, call: u8) -> Option<Relayed> {
    if body.first() != Some(&bridge) {
        return None;
    }
    match body.get(1)? {
        // 連線狀態事件
        0x00 if body.get(2) == Some(&0) => (body.get(3) == Some(&0)).then_some(Relayed::Off),
        0x10 => {
            let length = usize::from(word_be(body, 2)? & 0x0FFF);
            let inner = body.get(4..4 + length)?;
            match inner {
                [0x00, 0xFF, failed, ..] if *failed == feature => Some(Relayed::Refused),
                [0x00, index, echoed, data @ ..] if *index == feature && *echoed == call => {
                    Some(Relayed::Data(data.to_vec()))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn decode(data: &[u8]) -> Option<Reading> {
    let (percent, state) = (byte(data, 0)?, byte(data, 2)?);
    if percent == 0 && state == 0 {
        return None;
    }
    Some(Reading::percent(percent).charging(match state {
        0 => Some(false),
        1..=3 => Some(true),
        _ => None,
    }))
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    Ok(match read_with(style, link, SOFTWARE)? {
        State::Level(reading) if style.tens => State::Level(reading.estimated()),
        state => state,
    })
}

fn read_with(style: Style, link: &mut dyn Link, software: u8) -> LinkResult<State> {
    let mut talk = Talk {
        link,
        prefix: style.prefix,
        software,
    };
    let index = |reply: &[u8]| reply.first().copied().filter(|index| *index != 0);
    if !style.bridged {
        let found = talk.local(0, 0, &BATTERY.to_be_bytes())?;
        let Some(battery) = found.as_deref().and_then(index) else {
            return Ok(State::Silent);
        };
        let data = talk.local(battery, 0, &[])?;
        return Ok(State::or_silent(data.as_deref().and_then(decode)));
    }
    let found = talk.local(0, 0, &BRIDGE.to_be_bytes())?;
    let Some(bridge) = found.as_deref().and_then(index) else {
        return Ok(State::Silent);
    };
    let battery = match talk.relayed(bridge, 0, 0, &BATTERY.to_be_bytes())? {
        Some(Relayed::Data(data)) => index(&data),
        Some(Relayed::Off) => return Ok(State::Away),
        Some(Relayed::Refused) | None => None,
    };
    let Some(battery) = battery else {
        return Ok(State::Silent);
    };
    Ok(match talk.relayed(bridge, battery, 0, &[])? {
        Some(Relayed::Data(data)) => State::or_silent(decode(&data)),
        Some(Relayed::Off) => State::Away,
        Some(Relayed::Refused) | None => State::Silent,
    })
}

pub fn entries() -> Vec<Entry> {
    let headset = |product, brand, name, number, prefix: &'static [u8], bridged| {
        let id = prefix.first().copied().unwrap_or(0);
        Entry::new(
            (0x046D, product),
            (brand, name),
            Headset,
            Protocol::Centurion(Style {
                prefix,
                bridged,
                tens: false,
            }),
            Place::One(
                Spot::exact(0xFFA0, 0x0001)
                    .mi(number)
                    .both(id, Some((64, 64))),
            ),
        )
    };
    let g325 = Style {
        prefix: NEW,
        bridged: true,
        tens: true,
    };
    vec![
        Entry::new(
            (0x046D, 0x0B21),
            ("Logitech", "G325 LIGHTSPEED"),
            Headset,
            Protocol::Centurion(g325),
            Place::One(Spot::exact(0xFFA0, 0x0001).both(0x50, Some((64, 64)))),
        )
        .observed(),
        headset(0x0B35, "ASTRO", "A20 X", 5, NEW, true),
        headset(0x0B2E, "ASTRO", "A20 X", 3, NEW, false).cable(),
        headset(0x0AF7, "Logitech", "G PRO X 2 LIGHTSPEED", 3, FIRST, true)
            .text(Text::Product("PRO X 2 LIGHTSPEED")),
        headset(0x0B45, "Logitech", "G PRO X 3 LIGHTSPEED", 3, NEW, true),
        headset(0x0B18, "Logitech", "G522 LIGHTSPEED", 3, NEW, true),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::Bus;
    use crate::testing::{Script, only, padded, read_entry};

    fn full(bytes: &[u8]) -> Vec<u8> {
        padded(bytes, 64)
    }

    /// 規格範例 7：軟體編號 1、橋接 03、電量功能 04。
    #[test]
    fn battery_through_the_bridge() {
        let style = Style {
            prefix: FIRST,
            bridged: true,
            tens: false,
        };
        let mut link = Script::new()
            .expect(
                &[0x51, 0x05, 0x00, 0x00, 0x01, 0x00, 0x03],
                &[&full(&[0x51, 0x06, 0x00, 0x00, 0x01, 0x03, 0x00, 0x00])],
            )
            .expect(
                &[
                    0x51, 0x0A, 0x00, 0x03, 0x11, 0x00, 0x05, 0x00, 0x00, 0x01, 0x01, 0x04,
                ],
                &[
                    &full(&[0x51, 0x03, 0x00, 0x03, 0x11]),
                    &full(&[
                        0x51, 0x09, 0x00, 0x03, 0x10, 0x00, 0x04, 0x00, 0x00, 0x01, 0x04,
                    ]),
                ],
            )
            .expect(
                &[0x51, 0x08, 0x00, 0x03, 0x11, 0x00, 0x03, 0x00, 0x04, 0x01],
                &[
                    &full(&[0x51, 0x03, 0x00, 0x03, 0x11]),
                    &full(&[
                        0x51, 0x0B, 0x00, 0x03, 0x10, 0x00, 0x06, 0x00, 0x04, 0x01, 0x5A, 0x00,
                        0x00,
                    ]),
                ],
            );
        let state = read_with(style, &mut link, 1);
        link.finished();
        assert_eq!(
            state,
            Ok(State::Level(Reading::percent(90).charging(Some(false))))
        );
    }

    /// 規格範例 8、9。
    #[test]
    fn frames_match_the_worked_examples() {
        assert_eq!(
            frame(NEW, &[0x00, 0x01, 0x00, 0x03]),
            [0x50, 0x23, 0x05, 0x00, 0x00, 0x01, 0x00, 0x03]
        );
        let reply = full(&[0x50, 0x23, 0x06, 0x00, 0x00, 0x01, 0x03, 0x00, 0x00]);
        assert_eq!(
            payload(NEW, &reply),
            Some(&[0x00, 0x01, 0x03, 0x00, 0x00][..])
        );
        assert_eq!(
            frame(NEW, &[0x03, 0x11, 0x00, 0x05, 0x00, 0x00, 0x01, 0x01, 0x04]),
            [
                0x50, 0x23, 0x0A, 0x00, 0x03, 0x11, 0x00, 0x05, 0x00, 0x00, 0x01, 0x01, 0x04
            ]
        );
    }

    /// 對照表的每一款都走完整個問答，順便核對送出的內容。
    #[test]
    fn every_listed_headset_is_read() {
        for entry in crate::registry::entries() {
            let Protocol::Centurion(style) = entry.protocol else {
                continue;
            };
            let reply = |body: &[u8]| full(&frame(style.prefix, body));
            let ask = |body: &[u8]| frame(style.prefix, body);
            let level = [0x5A, 0x00, 0x00];
            let mut link = if style.bridged {
                let find = [3, 0x1A, 0, 5, 0, 0, 0x0A, 1, 4];
                Script::new()
                    .expect(&ask(&[0, 0x0A, 0, 3]), &[&reply(&[0, 0x0A, 3, 0, 0])])
                    .expect(&ask(&find), &[&reply(&[3, 0x10, 0, 4, 0, 0, 0x0A, 4])])
                    .expect(
                        &ask(&[3, 0x1A, 0, 3, 0, 4, 0x0A]),
                        &[&reply(&[&[3, 0x10, 0, 6, 0, 4, 0x0A], &level[..]].concat())],
                    )
            } else {
                Script::new()
                    .expect(&ask(&[0, 0x0A, 1, 4]), &[&reply(&[0, 0x0A, 4, 0, 0])])
                    .expect(
                        &ask(&[4, 0x0A]),
                        &[&reply(&[&[4, 0x0A], &level[..]].concat())],
                    )
            };
            let reading = only(read_entry(entry, Bus::Usb, &[], &mut link));
            assert_eq!(reading.percent, Some(90), "{}", entry.name);
            link.finished();
        }
    }

    #[test]
    fn headset_off_errors_and_broken_frames() {
        assert_eq!(relayed_reply(&[3, 0, 0, 0], 3, 4, 1), Some(Relayed::Off));
        assert_eq!(relayed_reply(&[3, 0, 0, 1], 3, 4, 1), None);
        assert_eq!(
            relayed_reply(&[3, 0x10, 0, 4, 0, 0xFF, 4, 6], 3, 4, 1),
            Some(Relayed::Refused)
        );
        // 宣稱的長度比實際長、別的橋接、別的功能
        assert_eq!(relayed_reply(&[3, 0x10, 0, 9, 0, 4, 1], 3, 4, 1), None);
        assert_eq!(relayed_reply(&[5, 0x10, 0, 3, 0, 4, 1], 3, 4, 1), None);
        assert_eq!(relayed_reply(&[3, 0x10, 0, 3, 0, 5, 1], 3, 4, 1), None);
        // 分段訊息與太短的訊框
        assert_eq!(payload(FIRST, &[0x51, 3, 1, 9, 9]), None);
        assert_eq!(payload(FIRST, &[0x51, 0, 0]), None);
        assert_eq!(payload(NEW, &[0x51, 3, 0, 9, 9]), None);
        assert_eq!(decode(&[0, 0, 0]), None);
        assert_eq!(decode(&[50]), None);
    }
}
