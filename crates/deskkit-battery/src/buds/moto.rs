//! Motorola Moto Buds。

use deskkit_common::BatteryPartKind::{Case, Left, Right};

use super::frame::Ask;
use super::talk::{Cut, Talk, Trouble, crc32, starts, whole};
use crate::reading::{Reading, part};

/// 目前與舊韌體的服務。
pub(super) const SERVICES: [u128; 2] = [
    0xFC9D_9FE0_4899_11EE_BE56_0242_AC12_0002,
    0x0000_9FE0_4899_11EE_BE56_0242_AC12_0002,
];

const HEAD: &[u8] = b"HEAD";
const TAIL: &[u8] = b"TAIL";
const MAX_INNER: usize = 2_048;

fn cut(buffer: &[u8]) -> Cut {
    if let Some(cut) = starts(buffer, HEAD) {
        return cut;
    }
    if buffer.len() < 6 {
        return Cut::More;
    }
    let inner = usize::from(u16::from_le_bytes([buffer[4], buffer[5]]));
    if !(8..=MAX_INNER).contains(&inner) {
        return Cut::Drop(1);
    }
    match whole(buffer, inner + 14) {
        Cut::Whole(len) => {
            let (body, sum) = (&buffer[..inner + 6], &buffer[inner + 6..inner + 10]);
            // 耳機的檢查碼欄位填 0
            let sound = sum == [0; 4] || sum == crc32(body).to_le_bytes();
            if sound && buffer[inner + 10..len] == *TAIL {
                Cut::Whole(len)
            } else {
                Cut::Drop(1)
            }
        }
        other => other,
    }
}

fn battery(frame: &[u8]) -> Option<Reading> {
    let inner = &frame[6..frame.len() - 8];
    let ours = match (inner[0], inner[1]) {
        (0, 5) => matches!(inner[2], 0x20 | 0xA0),
        (0, 9) => matches!(inner[2], 0x40 | 0xC0),
        _ => false,
    };
    let length = usize::from(u16::from_le_bytes([inner[4], inner[5]]));
    if !ours || inner[3] != 0 || length != inner.len() - 8 {
        return None;
    }
    let [left, right, case, ..] = inner[8..] else {
        return None;
    };
    let make = |kind, byte: u8| {
        let percent = byte & 0x7F;
        part(kind, percent, (percent <= 100).then_some(byte & 0x80 != 0))
    };
    Some(Reading::from_parts(vec![
        make(Left, left),
        make(Right, right),
        make(Case, case),
    ]))
}

pub(super) fn read(talk: &mut Talk<'_>) -> Result<Reading, Trouble> {
    talk.ask(&Ask::Moto)?;
    let until = talk.within(2_000);
    while let Some(frame) = talk.frame(cut, until)? {
        if let Some(reading) = battery(&frame) {
            return Ok(reading);
        }
    }
    Err(Trouble::Silent)
}

#[cfg(test)]
mod tests {
    use super::super::fake::{FakeStream, parts};
    use super::*;

    fn run(reply: &str) -> Result<Reading, Trouble> {
        let ask = "48 45 41 44 08 00 00 05 80 00 00 00 01 00 80 69 EA 88 54 41 49 4C";
        let mut stream = FakeStream::script(&[(ask, &[reply])]);
        read(&mut Talk::new(&mut stream, 4_000))
    }

    #[test]
    fn examples() {
        let got = run("48 45 41 44 0B 00 00 05 20 00 03 00 01 00 4E C5 FF 61 81 99 63 54 41 49 4C");
        assert_eq!(
            parts(&got.expect("電量")),
            [
                (Some(78), Some(false)),
                (Some(69), Some(true)),
                (None, None)
            ]
        );
        let got = run("48 45 41 44 0B 00 00 09 40 00 03 00 04 00 34 33 9E 00 00 00 00 54 41 49 4C");
        assert_eq!(
            parts(&got.expect("電量")),
            [
                (Some(52), Some(false)),
                (Some(51), Some(false)),
                (Some(30), Some(true))
            ]
        );
    }

    #[test]
    fn wrong_replies_are_not_used() {
        for bad in [
            // 檢查碼、結果、內層長度、別的指令
            "48 45 41 44 0B 00 00 05 20 00 03 00 01 00 4E C5 FF 61 81 99 64 54 41 49 4C",
            "48 45 41 44 0B 00 00 05 20 01 03 00 01 00 4E C5 FF 00 00 00 00 54 41 49 4C",
            "48 45 41 44 0B 00 00 05 20 00 04 00 01 00 4E C5 FF 00 00 00 00 54 41 49 4C",
            "48 45 41 44 0B 00 00 06 20 00 03 00 01 00 4E C5 FF 00 00 00 00 54 41 49 4C",
        ] {
            assert_eq!(run(bad), Err(Trouble::Silent), "{bad}");
        }
    }
}
