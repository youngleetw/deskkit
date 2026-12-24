//! Google Fast Pair 的電量：廣播與訊息流。兩種都只接收，沒有任何要求可送。

use deskkit_common::{BatteryPart, BatteryPartKind};

use super::talk::{Cut, Talk, Trouble, whole};
use crate::reading::{Reading, part};

/// 廣播中服務資料的 16 位元識別碼。
pub const SERVICE_DATA: u16 = 0xFE2C;
/// 訊息流的服務。
pub(super) const STREAM: u128 = 0xDF21_FE2C_2515_4FDB_8886_F12C_4D67_927C;
/// 連上之後等待電量的時間。
pub(super) const WAIT_MS: u64 = 3_000;

/// 一個位元組的電量。
fn cell(kind: BatteryPartKind, byte: u8) -> BatteryPart {
    let percent = byte & 0x7F;
    part(kind, percent, (percent <= 100).then_some(byte & 0x80 != 0))
}

/// 依個數解讀：一個為單一電池，兩個為左右耳，三個再加充電盒。
fn levels(bytes: &[u8]) -> Option<Reading> {
    use BatteryPartKind::{Case, Left, Right};
    match *bytes {
        [one] => {
            let one = cell(Left, one);
            Some(Reading {
                percent: one.percent,
                charging: one.charging,
                ..Reading::default()
            })
        }
        [left, right] => Some(Reading::from_parts(vec![
            cell(Left, left),
            cell(Right, right),
        ])),
        [left, right, case] => Some(Reading::from_parts(vec![
            cell(Left, left),
            cell(Right, right),
            cell(Case, case),
        ])),
        _ => None,
    }
}

/// 解讀 FE2C 的服務資料（不含識別碼）；沒有電量、版本不同或格式不完整時為 `None`。
#[must_use]
pub(super) fn advertised(data: &[u8]) -> Option<Reading> {
    let [0, fields @ ..] = data else {
        return None;
    };
    let mut fields = fields;
    // 剛好 3 個位元組是正在配對的裝置送出的型號
    if data.len() == 3 {
        return None;
    }
    let mut found = None;
    while let [head, rest @ ..] = fields {
        let content = rest.get(..usize::from(head >> 4))?;
        if matches!(head & 0x0F, 3 | 4) {
            found = Some(content);
        }
        fields = &rest[content.len()..];
    }
    levels(found?)
}

/// 從訊息流得到的內容。
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Told {
    pub(super) reading: Option<Reading>,
    pub(super) model: Option<u32>,
    pub(super) le_address: Option<u64>,
}

fn cut(buffer: &[u8]) -> Cut {
    let [_, _, high, low, ..] = *buffer else {
        return Cut::More;
    };
    whole(buffer, 4 + usize::from(u16::from_be_bytes([high, low])))
}

/// 聽到電量為止。`enough` 為真時，得知型號與位址就不再等電量。
pub(super) fn listen(talk: &mut Talk<'_>, enough: bool) -> Result<Told, Trouble> {
    let until = talk.within(WAIT_MS);
    let mut told = Told::default();
    while let Some(frame) = talk.frame(cut, until)? {
        let data = &frame[4..];
        match (frame[0], frame[1], data) {
            (3, 1, [a, b, c]) => told.model = Some(u32::from_be_bytes([0, *a, *b, *c])),
            (3, 2, [_, _, _, _, _, _]) => {
                let address = data.iter().fold(0, |sum, b| sum << 8 | u64::from(*b));
                told.le_address = (address != 0).then_some(address);
            }
            (3, 3, [_] | [_, _, _]) => {
                told.reading = levels(data);
                break;
            }
            _ => {}
        }
        if enough && told.model.is_some() && told.le_address.is_some() {
            break;
        }
    }
    Ok(told)
}

#[cfg(test)]
mod tests {
    use super::super::fake::{FakeStream, hex, parts};
    use super::*;

    #[test]
    fn advertisement_examples() {
        let got = advertised(&hex("00 40 1A 2B 3C 4D 11 7E 33 4B D0 7F")).expect("電量");
        assert_eq!(
            parts(&got),
            [
                (Some(75), Some(false)),
                (Some(80), Some(true)),
                (None, None)
            ]
        );
        assert_eq!((got.percent, got.charging), (Some(75), Some(false)));
        let got = advertised(&hex("00 40 09 08 07 06 11 22 34 E4 E4 37")).expect("電量");
        assert_eq!(
            parts(&got),
            [
                (Some(100), Some(true)),
                (Some(100), Some(true)),
                (Some(55), Some(false))
            ]
        );
        let one = advertised(&hex("00 11 22 13 A8")).expect("單一電池");
        assert_eq!((one.percent, one.charging), (Some(40), Some(true)));
        assert_eq!(one.parts.len(), 0);
        assert_eq!(
            advertised(&hex("00 23 28 29")).expect("左右").parts.len(),
            2
        );
    }

    #[test]
    fn broken_or_foreign_advertisements_are_ignored() {
        for text in [
            "",
            "00",
            "15 AE 46",          // 正在配對
            "00 13 50",          // 也是 3 個位元組
            "10 33 4B D0 7F",    // 版本 1
            "00 33 4B D0",       // 超出結尾
            "00 33 4B D0 7F 51", // 後面的欄位不完整
            "00 40 01 02 03 04 11 7E",
            "00 43 01 02 03 04",
        ] {
            assert_eq!(advertised(&hex(text)), None, "{text}");
        }
        let odd = advertised(&hex("00 33 65 E5 7F")).expect("格式正確");
        assert_eq!(odd.percent, None, "101 不是電量");
        assert_eq!(parts(&odd), [(None, None); 3]);
    }

    fn stream(frames: &[&str], enough: bool) -> (Told, u64) {
        let mut stream = FakeStream::saying(frames);
        let mut talk = Talk::new(&mut stream, 3_000);
        let told = listen(&mut talk, enough).expect("收訊");
        assert_eq!(stream.sent.len(), 0, "訊息流上不得送出任何東西");
        (told, stream.now)
    }

    #[test]
    fn stream_examples() {
        let (told, now) = stream(&["03 01 00 03 12 34 56 03 03 00 03 48 C6 7F"], false);
        assert_eq!(told.model, Some(0x12_3456));
        let got = told.reading.expect("電量");
        assert_eq!(
            parts(&got),
            [
                (Some(72), Some(false)),
                (Some(70), Some(true)),
                (None, None)
            ]
        );
        assert!(now < 100, "收到電量立即結束");
        let (told, _) = stream(&["03 03 00", "01 28"], false);
        assert_eq!(
            told.reading,
            Some(Reading::percent(40).charging(Some(false)))
        );
        let (told, now) = stream(&["03 02 00 06 5A 01 02 03 04 05"], false);
        assert_eq!(told.le_address, Some(0x5A01_0203_0405));
        assert_eq!((told.reading, now), (None, 3_000));
    }

    #[test]
    fn other_messages_are_skipped() {
        let (told, _) = stream(
            &[
                "07 09 00 02 AA BB 03 03 00 02 11 22 04 01 00 01 03",
                "03 04 00 01 20 03 03 00 01 E4",
            ],
            false,
        );
        assert_eq!(told.reading.expect("電量").percent, Some(100));
        let (told, now) = stream(
            &["03 01 00 03 15 AE 46", "03 02 00 06 5A 01 02 03 04 05"],
            true,
        );
        assert_eq!(told.model, Some(0x15_AE46));
        assert!(now < 100);
    }
}
