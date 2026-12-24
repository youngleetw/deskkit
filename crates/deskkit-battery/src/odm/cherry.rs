//! CHERRY（046A）：無線鍵盤、XTRFY 接收器、M50 Wireless 與 MW 2300。
//!
//! 鍵盤只送一個固定請求；同一個通道的其他指令會進入設定階段或寫入設定。

use deskkit_common::WirelessDeviceKind::{Keyboard, Mouse};

use super::{Model, Style as Odm, Talk, compx, level, models, public, seen};
use crate::interface::Bus;
use crate::link::{Link, LinkResult, byte};
use crate::reading::{Reading, State};
use crate::registry::{By, Entry, Place, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Keys,
    /// XTRFY 接收器：先問連線再問電量
    Xtrfy,
    M50,
    Mw2300,
}

const KEYS: [u8; 8] = [0x04, 0x72, 0x00, 0x1A, 0x03, 0x00, 0x00, 0x55];

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    let once = |window| Talk {
        tries: 1,
        gap: 0,
        window,
    };
    let state = match style {
        Style::Keys => {
            let twice = Talk {
                tries: 2,
                ..once(400)
            };
            twice.ask(link, &KEYS, keys)?
        }
        Style::Xtrfy => {
            let online = once(500).ask(link, &compx::request(compx::ONLINE), |r| {
                compx::is_reply(r, compx::ONLINE).then(|| byte(r, 6))?
            })?;
            match online {
                None => return Ok(State::Silent),
                Some(0) => return Ok(State::Away),
                Some(_) => {}
            }
            once(500).ask(link, &compx::request(compx::LEVEL), compx::battery)?
        }
        Style::M50 => once(1_000).ask(link, &[0xA0, 0x02], m50)?,
        Style::Mw2300 => once(1_200).ask(link, &[0xB5, 0x05], |r| match *r {
            // 其餘約 64 份片段都不是電量
            [0xB5, 0x05, 0x94, 0x04, _, _, percent, ..]
            | [0xB5, 0x67, _, _, _, _, _, percent, ..] => Some(level(percent, None)),
            _ => None,
        })?,
    };
    Ok(state.unwrap_or(State::Silent))
}

fn keys(r: &[u8]) -> Option<State> {
    // 先到的 AA 只是確認
    let [0x04, _, _, 0x1A, _, _, _, busy, percent, power, ..] = *r else {
        return None;
    };
    let plugged = Some(power != 0);
    Some(match percent {
        _ if busy >= 0xFE => State::Away,
        0 => State::Away,
        1..=100 => State::Level(Reading::percent(percent).charging(plugged)),
        _ => State::of(Reading::unknown_level(plugged)),
    })
}

fn m50(r: &[u8]) -> Option<State> {
    let fine = r.starts_with(&[0xA1, 0x02, 0x04, 0x01, 0x18, 0x00, 0x02, 0x11])
        && r.get(20..22)? == [0x02, 0x25];
    let percent = byte(r, 22)?;
    (fine && (1..=100).contains(&percent)).then(|| level(percent, None))
}

pub fn entries() -> Vec<Entry> {
    const SEEN: &[Model] = &[
        ("Cherry", "MX 10.1", &[0x046A_01F1], &[]),
        ("Cherry", "MX 2.0S Pro", &[0x046A_01E0], &[]),
        ("Cherry", "MX 2.0S Wireless", &[0x046A_01AC], &[]),
        ("Cherry", "MX 3.0S Pokemon", &[0x046A_01CF], &[0x046A_01CE]),
        ("Cherry", "MX 3.0S Pro RGB", &[0x046A_0305], &[]),
        ("Cherry", "MX 3.0S", &[0x046A_00EA], &[0x046A_00E3]),
        ("Cherry", "MX 8.2 TKL", &[0x046A_00EC], &[0x046A_00E5]),
        ("Cherry", "MX 8.2 Xaga TKL", &[0x046A_01C3], &[0x046A_01C2]),
        ("Cherry", "MX 8.3 TKL", &[0x046A_01DB], &[0x046A_01DA]),
        (
            "Cherry",
            "MX-LP 2.1 Compact",
            &[0x046A_01B7],
            &[0x046A_01B2],
        ),
        ("Cherry", "PIXIU 75 Pokemon", &[0x046A_01F9], &[]),
        ("Cherry", "PIXIU 98", &[0x046A_01E8], &[]),
    ];
    const PUBLIC: &[Model] = &[("Cherry", "PIXIU 75", &[0x046A_01E4], &[])];
    const XTRFY: &[Model] = &[("Cherry", "XTRFY 無線滑鼠", &[0x046A_0330], &[])];

    let style = Odm::Cherry;
    // 同一部裝置另有長度 9 的同名集合，不使用
    let keys = Spot::exact(0xFF1C, 0x0092)
        .both(0x04, exactly(64))
        .over(Bus::Usb);
    let mut keyboards = models(seen(Keyboard, style(Style::Keys), keys), SEEN);
    keyboards.extend(models(
        public(Keyboard, style(Style::Keys), keys).untested(),
        PUBLIC,
    ));
    // 查詢會妨礙鍵盤睡眠；接線時沒有這個問題
    for entry in keyboards.iter_mut().filter(|e| e.by == By::Radio) {
        entry.rest_mins = 10;
    }

    let compx = Spot::exact(0xFF02, 0x0002).over(Bus::Usb);
    let plain = compx.both(0x08, exactly(17));
    // 只有 feature 報告的版本；宣告了 17 位元組輸出報告就不用這一種
    let split = compx.feat(0x08, exactly(17)).out_len(0);
    let feature_only = Entry {
        place: Place::Pair(split, Spot::vendor().answer(0x09, exactly(17))),
        ..seen(Mouse, Odm::Compx(compx::Style::Feature), split)
    }
    .unless(plain);

    let near = |len| {
        Spot::exact(0xFFA0, 0x0002)
            .out(0xA0, exactly(len))
            .answer(0xA1, exactly(64))
            .over(Bus::Usb)
    };
    let m50 = Entry {
        place: Place::Either(near(64), near(256)),
        ..public(Mouse, style(Style::M50), near(64)).untested()
    };
    let b5 = Spot::exact(0xFFB5, 0x0001)
        .both(0xB5, exactly(8))
        .feat_len(0)
        .over(Bus::Usb);
    [
        keyboards,
        models(seen(Mouse, style(Style::Xtrfy), plain), XTRFY),
        models(feature_only, XTRFY),
        models(m50, &[("Cherry", "M50 Wireless", &[0x046A_01D3], &[])]),
        models(
            seen(Mouse, style(Style::Mw2300), b5),
            &[("Cherry", "MW 2300", &[0x046A_C124], &[])],
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, entry, interface, only, padded, read_as, state};

    const CHERRY: u16 = 0x046A;

    fn reply(check: u8, percent: u8, power: u8) -> Vec<u8> {
        padded(&[4, check, 0, 0x1A, 3, 0, 0, 0, percent, power], 64)
    }

    /// 規格範例：36% 電池、59% 接上 USB；確認封包略過。
    #[test]
    fn keyboards() {
        let ack = padded(&[4, 0, 0, 0xAA], 64);
        for (answer, percent, plugged) in [
            (reply(0x41, 0x24, 0), 36, false),
            (reply(0x59, 0x3B, 1), 59, true),
        ] {
            let mut link = Script::new().expect(&KEYS, &[&ack, &answer]);
            let reading = only(read_as(CHERRY, 0x01E4, &mut link));
            assert_eq!(reading.percent, Some(percent));
            assert_eq!(reading.charging, Some(plugged));
        }
        assert_eq!(keys(&reply(0, 0, 0)), Some(State::Away));
        let State::Level(unknown) = keys(&reply(0, 101, 0)).expect("回覆") else {
            unreachable!()
        };
        assert_eq!((unknown.percent, unknown.charging), (None, Some(false)));
        let mut quiet = Script::new().expect(&KEYS, &[]).expect(&KEYS, &[]);
        assert_eq!(state(read_as(CHERRY, 0x01E4, &mut quiet)), State::Silent);
        assert_eq!(quiet.sent().len(), 2);
    }

    #[test]
    fn keyboards_need_64_bytes_and_rest_on_battery() {
        let set = |product, input, output| crate::HidInterface {
            input_ids: vec![4],
            output_ids: vec![4],
            input_len: input,
            output_len: output,
            ..interface(CHERRY, product, 0xFF1C, 0x92)
        };
        let ea = entry(CHERRY, 0x00EA, 0);
        let (long, short) = (set(0x00EA, 64, 64), set(0x00EA, 9, 9));
        assert_eq!(ea.locate(&[(0, &long), (1, &short)]), Some(vec![0]));
        assert_eq!(ea.locate(&[(1, &short)]), None);
        assert_eq!((ea.rest_mins, entry(CHERRY, 0x00E3, 0).rest_mins), (10, 0));
        let odd = set(0x01E0, 11, 65);
        assert_eq!(entry(CHERRY, 0x01E0, 0).locate(&[(0, &odd)]), None);
    }

    /// 規格範例：44% 放電；睡眠時不問電量。
    #[test]
    fn xtrfy() {
        let online = |value: u8| {
            let mut r = padded(&[8, 3, 0, 0, 0, 1, value], 17);
            r[16] = 0x55_u8.wrapping_sub(crate::link::sum(&r));
            r
        };
        let ask_online = compx::request(compx::ONLINE);
        let answer = padded(
            &[
                8, 4, 0, 0, 0, 2, 0x2C, 0, 0x0E, 0xD8, 0, 0, 0, 0, 0, 0, 0x35,
            ],
            17,
        );
        let mut link = Script::new()
            .expect(&ask_online, &[&online(1)])
            .expect(&compx::request(compx::LEVEL), &[&answer]);
        let reading = only(read_as(CHERRY, 0x0330, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(44), Some(false)));
        let mut asleep = Script::new().expect(&ask_online, &[&online(0)]);
        assert_eq!(state(read_as(CHERRY, 0x0330, &mut asleep)), State::Away);
        assert_eq!(asleep.sent().len(), 1);
    }

    /// 傳輸方式由集合的宣告決定，永遠只有一種。
    #[test]
    fn xtrfy_transport_follows_the_declared_reports() {
        let answer = crate::HidInterface {
            input_ids: vec![9],
            input_len: 17,
            ..interface(CHERRY, 0x0330, 0xFF01, 0)
        };
        let only_feature = crate::HidInterface {
            feature_ids: vec![8],
            feature_len: 17,
            ..interface(CHERRY, 0x0330, 0xFF02, 2)
        };
        let both = crate::HidInterface {
            input_ids: vec![8],
            output_ids: vec![8],
            input_len: 17,
            output_len: 17,
            ..only_feature.clone()
        };
        let find = |nth, hids: &[(usize, &crate::HidInterface)]| {
            entry(CHERRY, 0x0330, nth).locate(hids).is_some()
        };
        let a = [(0, &both), (1, &answer)];
        assert_eq!((find(0, &a), find(1, &a)), (true, false));
        let b = [(0, &only_feature), (1, &answer)];
        assert_eq!((find(0, &b), find(1, &b)), (false, true));
    }

    /// 規格範例：MW 2300 49%；M50 依欄位自行組成 69%。
    #[test]
    fn mice() {
        let mut link = Script::new().expect(
            &[0xB5, 5],
            &[
                &[0xB5, 5, 0x90, 4, 1, 2, 3, 4],
                &[0xB5, 5, 0x94, 4, 0, 0, 0x31, 0],
            ],
        );
        assert_eq!(only(read_as(CHERRY, 0xC124, &mut link)).percent, Some(49));
        let mut wake = Script::new().expect(&[0xB5, 5], &[&[0xB5, 0x67, 0, 0, 0, 0, 0, 0x31]]);
        assert_eq!(only(read_as(CHERRY, 0xC124, &mut wake)).percent, Some(49));

        let mut r = padded(&[0xA1, 2, 4, 1, 0x18, 0, 2, 0x11], 64);
        r[20..23].copy_from_slice(&[2, 0x25, 69]);
        let mut link = Script::new().expect(&[0xA0, 2], &[&[0xA1, 2], &r]);
        assert_eq!(only(read_as(CHERRY, 0x01D3, &mut link)).percent, Some(69));
        r[4] = 0;
        assert_eq!(m50(&r), None);
    }
}
