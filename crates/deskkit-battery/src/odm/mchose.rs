//! 邁從與同系韌體：RealTek feature 11、報告 4D 滑鼠與鍵盤、GLW 鍵盤、`NuPhy` WH80。

use deskkit_common::WirelessDeviceKind::{Keyboard, Mouse};

use super::{Model, Poll, Style as Odm, Talk, flagged, models, public, seen, staged};
use crate::link::{Link, LinkResult, body, byte, sum, word_le, xor};
use crate::reading::State;
use crate::registry::{Entry, Place, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    RealTek { slow: bool },
    Mouse4d,
    Keyboard4d,
    Glw,
    NuPhy,
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    let state = match style {
        Style::RealTek { slow } => {
            let mut request = [0xFF; 21];
            request[..2].copy_from_slice(&[0x11, 0xF9]);
            let poll = Poll {
                first: 35,
                gap: if slow { 75 } else { 35 },
                reads: if slow { 5 } else { 4 },
            };
            poll.ask(link, &request, realtek)?
        }
        Style::Mouse4d => mouse_4d(link)?,
        Style::Keyboard4d => keyboard_4d(link)?,
        Style::Glw => glw(link)?,
        Style::NuPhy => {
            let request = [0x00, 0x55, 0x05, 0x00, 0x21, 0x01, 0x20];
            let talk = Talk {
                tries: 2,
                gap: 50,
                window: 600,
            };
            talk.ask(link, &request, nuphy)?
        }
    };
    Ok(state.unwrap_or(State::Silent))
}

/// 除報告 ID 外每個位元組都與 FF 互斥或。
fn realtek(r: &[u8]) -> Option<State> {
    let data: Vec<u8> = r.strip_prefix(&[0x11, 0xF9])?.iter().map(|b| !b).collect();
    if data.len() < 11 {
        return None;
    }
    if data.iter().all(|b| *b == 0) {
        return Some(State::Away);
    }
    match (data[9], data[10]) {
        // 0 或超過 100 代表電量在別處，規格沒有可靠的位置
        (0 | 101.., _) => Some(State::Silent),
        (percent, stage) => staged(percent, stage),
    }
}

/// 報告 4D 的檢查碼：從第 2 個位元組到資料結尾的互斥或。
pub fn frame_4d(r: &[u8], command: u16) -> Option<&[u8]> {
    let end = 8 + usize::from(byte(r, 3)?);
    let fine =
        byte(r, 0)? == 0x4D && word_le(r, 4)? == command && xor(r.get(2..end)?) == byte(r, end)?;
    fine.then(|| r.get(8..end))?
}

pub fn request_4d(kind: u8, command: u16, number: u8) -> [u8; 9] {
    let [low, high] = command.to_le_bytes();
    let mut request = [0x4D, 0x01, kind, 0, low, high, 0, number, 0];
    request[8] = xor(&request[2..8]);
    request
}

pub const DEVICE_INFO: u16 = 0x0900;
const BATTERY: u16 = 0x0904;

/// 裝置資訊：資料第 10 到 12 個位元組為連線、充電與電量。
fn info_4d(r: &[u8]) -> Option<State> {
    let data = frame_4d(r, DEVICE_INFO)?;
    let (online, stage, percent) = (byte(data, 10)?, byte(data, 11)?, byte(data, 12)?);
    if online == 0 && percent == 0 {
        return Some(State::Away);
    }
    staged(percent, stage)
}

fn mouse_4d(link: &mut dyn Link) -> LinkResult<Option<State>> {
    let request = request_4d(0x01, DEVICE_INFO, 0);
    let talk = Talk {
        tries: 1,
        gap: 0,
        window: 3 * 220,
    };
    for _ in 0..5 {
        let reply = talk.ask(link, &request, |r| {
            if matches!(*r, [0xFF, ..] | [_, 0xFF, ..]) {
                return Some(None);
            }
            info_4d(r).map(Some)
        })?;
        match reply {
            // 忙碌：稍後重送
            Some(None) => link.pause(30)?,
            Some(state) => return Ok(state),
            None => break,
        }
    }
    Ok(None)
}

fn keyboard_4d(link: &mut dyn Link) -> LinkResult<Option<State>> {
    let talk = Talk {
        tries: 1,
        gap: 0,
        window: 4 * 180,
    };
    let from_keyboard = |r: &[u8], number: u8| matches!(*r, [0x4D, 0x01, 0x01 | 0x03, _, _, _, _, got, ..] if got == number);
    for number in 1..=3 {
        let state = talk.ask(link, &request_4d(0x03, BATTERY, number), |r| {
            let data = frame_4d(r, BATTERY).filter(|_| from_keyboard(r, number))?;
            staged(byte(data, 1)?, byte(data, 0)?)
        })?;
        if state.is_some() {
            return Ok(state);
        }
    }
    for number in 4..=5 {
        let state = talk.ask(link, &request_4d(0x03, DEVICE_INFO, number), |r| {
            from_keyboard(r, number).then(|| info_4d(r))?
        })?;
        if state.is_some() {
            return Ok(state);
        }
    }
    Ok(None)
}

/// GLW 鍵盤的讀取請求：每次讀 56 個位元組。
pub fn glw_request(command: u8, offset: u16) -> [u8; 8] {
    const LENGTH: u8 = 0x38;
    let [low, high] = offset.to_le_bytes();
    let check = sum(&[LENGTH, low, high]);
    [0x00, 0x55, command, 0x00, check, LENGTH, low, high]
}

/// 檢查標頭與檢查碼，取出資料。
pub fn glw_data(r: &[u8], command: u8, offset: u16) -> Option<&[u8]> {
    let p = body(r);
    let end = 8 + usize::from(byte(p, 4)?);
    let fine = p.starts_with(&[0xAA, command])
        && word_le(p, 5)? == offset
        && sum(p.get(4..end)?) == byte(p, 3)?;
    fine.then(|| p.get(8..end))?
}

fn glw(link: &mut dyn Link) -> LinkResult<Option<State>> {
    let once = |window| Talk {
        tries: 1,
        gap: 0,
        window,
    };
    let block = once(3 * 180).ask(link, &glw_request(0x04, 0), |r| {
        let data = glw_data(r, 0x04, 0)?;
        let current = byte(data, 0).filter(|current| *current <= 3)?;
        let order: [u8; 4] = data.get(2..6)?.try_into().ok()?;
        let is_permutation = (0..4).all(|n| order.contains(&n));
        Some(if is_permutation {
            order[usize::from(current)]
        } else {
            current
        })
    })?;
    let Some(block) = block else {
        return Ok(None);
    };
    let mut offsets = vec![u16::from(block) * 64];
    if block != 0 {
        // 指定區塊讀不到時改讀第一個
        offsets.push(0);
    }
    for offset in offsets {
        let state = once(4 * 200).ask(link, &glw_request(0x05, offset), |r| {
            byte(glw_data(r, 0x05, offset)?, 32).map(flagged)
        })?;
        if state.is_some() {
            return Ok(state);
        }
    }
    Ok(None)
}

fn nuphy(r: &[u8]) -> Option<State> {
    let p = body(r);
    let fine = p.starts_with(&[0xAA, 0x05, 0x00])
        && p.get(4..8)? == [0x01, 0x20, 0x00, 0x00]
        && sum(p.get(4..64)?) == byte(p, 3)?;
    fine.then(|| match flagged(p[8]) {
        // 每格 10%
        State::Level(reading) => State::Level(reading.estimated()),
        other => other,
    })
}

pub fn entries() -> Vec<Entry> {
    const REALTEK: &[Model] = &[
        ("MCHOSE", "L7 Pro", &[0x5253_1020], &[0x5253_00B0]),
        ("MCHOSE", "A7 V2 Pro", &[0x3837_100A], &[0x3837_4018]),
        ("MCHOSE", "A7", &[0x5253_1021], &[]),
    ];
    const REALTEK_MORE: &[Model] = &[
        (
            "MCHOSE",
            "無線滑鼠",
            &[
                0x3837_1001,
                0x3837_1009,
                0x3837_100B,
                0x3837_100C,
                0x3837_4010,
                0x3837_4021,
            ],
            &[],
        ),
        ("MCHOSE", "A7X Ultra", &[0x3837_4011], &[]),
    ];
    const V3_MORE: &[Model] = &[
        ("MCHOSE", "V7 Pro", &[0x3837_101D], &[]),
        ("MCHOSE", "無線滑鼠", &[0x3837_102C, 0x3837_102D], &[]),
        ("MCHOSE", "K7 V2 Ultra+", &[], &[0x3837_4028]),
        ("MCHOSE", "A7 V3 Pro", &[0x3837_4031], &[]),
    ];
    // 0BDA 是瑞昱的廠商 ID：還要產品字串相符
    const A5_ULTRA: Text = Text::OneOf(&["A5 Ultra", "MCHOSE A5 Ultra", "G3 Mouse"]);
    const V3_MICE: &[Model] = &[(
        "MCHOSE",
        "V3 無線滑鼠",
        &[0x3837_1014, 0x3837_1016, 0x3837_1018],
        &[],
    )];
    const V3_KEYBOARDS: &[Model] = &[
        ("MCHOSE", "G87 V3", &[], &[0x3837_2029]),
        ("MCHOSE", "G98 V3", &[], &[0x3837_2025]),
        ("MCHOSE", "K87 V3", &[], &[0x3837_2023]),
    ];
    const GLW_CABLE: &[Model] = &[("MCHOSE", "K87S", &[], &[0x3837_200E])];
    const GLW_RADIO: &[Model] = &[("Royal Kludge", "R87 Pro V2", &[0x19F5_8F0B], &[])];
    let mchose = Odm::McHose;
    let info = Spot::page(0xFF01).feat(0x11, exactly(21));
    let realtek = |slow| public(Mouse, mchose(Style::RealTek { slow }), info);
    let mice = Spot::page(0xFF01).both(0x4D, exactly(64));

    let keys = Spot::exact(0xFF80, 0x0001);
    let either = |first, second, style| Entry {
        place: Place::Prefer(first, second),
        ..seen(Keyboard, mchose(style), first)
    };
    let v3 = either(
        keys.both(0x4D, exactly(64)),
        keys.both(0x4D, exactly(32)),
        Style::Keyboard4d,
    );
    let desktop = Spot::exact(0x0001, 0x0000).both(0x00, exactly(65));
    let vendor = Spot::exact(0xFF31, 0x0074).both(0x00, exactly(65));
    [
        models(realtek(false), REALTEK),
        models(realtek(false).observed(), REALTEK_MORE),
        models(
            realtek(false).text(A5_ULTRA),
            &[("MCHOSE", "無線滑鼠", &[0x0BDA_4762], &[])],
        ),
        models(
            realtek(false)
                .observed()
                .text(Text::OneOf(&["MCHOSE A5 V2 Ultra"])),
            &[("MCHOSE", "A5 V2 Ultra", &[0x41E4_1101, 0x41E4_1102], &[])],
        ),
        models(
            public(Mouse, mchose(Style::Mouse4d), mice).observed(),
            V3_MORE,
        ),
        models(
            realtek(true),
            &[("Metapanda", "M6 8K", &[0x5253_1140], &[])],
        ),
        models(public(Mouse, mchose(Style::Mouse4d), mice), V3_MICE),
        models(v3, V3_KEYBOARDS),
        models(seen(Keyboard, mchose(Style::Glw), desktop), GLW_CABLE),
        models(either(vendor, desktop, Style::Glw), GLW_RADIO),
        models(
            seen(Keyboard, mchose(Style::NuPhy), desktop.mi(1)),
            &[("NuPhy", "WH80", &[], &[0x19F5_A011])],
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    /// 規格範例：64% 充電，產品 5253:1020。
    #[test]
    fn realtek_replies_are_inverted() {
        let mut request = [0xFF; 21];
        (request[0], request[1]) = (0x11, 0xF9);
        let mut reply = vec![0xFF; 21];
        reply[..13].copy_from_slice(&[
            0x11, 0xF9, 0xAC, 0xAD, 0xDF, 0xEF, 0xFF, 0xFD, 0xF3, 0xFA, 0xF6, 0xBF, 0xFE,
        ]);
        let mut link = Script::new()
            .expect_feature(&request)
            .fetch(0x11, &[0x11, 0, 0])
            .fetch(0x11, &reply);
        let reading = only(read_as(0x5253, 0x1020, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(64), Some(true)));
        // 全部還原為 0：睡眠
        let mut link = Script::new().expect_feature(&request).fetch(0x11, &request);
        assert_eq!(state(read_as(0x5253, 0x1020, &mut link)), State::Away);
        reply[11] = !0;
        assert_eq!(realtek(&reply), Some(State::Silent));
        assert_eq!(realtek(&reply[..12]), None);
    }

    /// 規格範例：88% 放電。
    #[test]
    fn mouse_4d_checks_the_frame_and_retries_when_busy() {
        let ask: &[u8] = &[0x4D, 1, 1, 0, 0, 9, 0, 0, 8];
        let reply = padded(
            &[
                0x4D, 1, 1, 0x0E, 0, 9, 0, 0, 0x37, 0x38, 0x18, 0x10, 3, 0, 0, 0, 0, 0, 2, 0, 0x58,
                0, 0x58,
            ],
            64,
        );
        let mut link = Script::new()
            .expect(ask, &[&[0xFF; 64]])
            .expect(ask, &[&reply]);
        let reading = only(read_as(0x3837, 0x1014, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(88), Some(false)));
        let mut broken = reply.clone();
        broken[20] = 0x57;
        assert_eq!(info_4d(&broken), None);
        assert_eq!(info_4d(&reply[..20]), None);
    }

    /// 規格範例：67% 充電。
    #[test]
    fn keyboard_4d_echoes_the_sequence_number() {
        let ask: &[u8] = &[0x4D, 1, 3, 0, 4, 9, 0, 1, 0x0F];
        let reply = padded(&[0x4D, 1, 3, 2, 4, 9, 0, 1, 1, 0x43, 0x4F], 32);
        let mut link = Script::new().expect(ask, &[&reply]);
        let reading = only(read_as(0x3837, 0x2029, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(67), Some(true)));
        // 舊的序號不採用
        let mut link = Script::new()
            .expect(ask, &[])
            .expect(&[0x4D, 1, 3, 0, 4, 9, 0, 2, 0x0C], &[&reply]);
        assert_eq!(state(read_as(0x3837, 0x2029, &mut link)), State::Silent);
    }

    /// 規格範例：編號 1 → 區塊 1 → 81% 充電。
    #[test]
    fn glw_reads_the_current_profile() {
        let first: &[u8] = &[0, 0x55, 4, 0, 0x38, 0x38, 0, 0];
        let second: &[u8] = &[0, 0x55, 5, 0, 0x78, 0x38, 0x40, 0];
        let profile = padded(&[0, 0xAA, 4, 0, 0x3F, 0x38, 0, 0, 0, 1, 0, 0, 1, 2, 3], 65);
        let mut data = padded(&[0, 0xAA, 5, 0, 0x49, 0x38, 0x40], 65);
        data[41] = 0xD1;
        let mut link = Script::new()
            .expect(first, &[&profile])
            .expect(second, &[&data]);
        let reading = only(read_as(0x19F5, 0x8F0B, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(81), Some(true)));
        data[4] = 0;
        assert_eq!(glw_data(&data, 5, 0x40), None);
        assert_eq!(glw_data(&data[..30], 5, 0x40), None);
    }

    /// 規格範例：70% 充電。
    #[test]
    fn nuphy_reports_in_steps() {
        let reply = padded(&[0, 0xAA, 5, 0, 0xE7, 1, 0x20, 0, 0, 0xC6], 65);
        let mut link =
            Script::new().expect(&[0, 0x55, 5, 0, 0x21, 1, 0x20], &[&reply[..20], &reply]);
        let reading = only(read_as(0x19F5, 0xA011, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(70), Some(true)));
    }
}
