//! Nothing 與 CMF 的耳機。

use deskkit_common::BatteryPartKind::{Case, Left, Right};

use super::frame::Ask;
use super::talk::{Cut, Talk, Trouble, crc16_modbus, starts, whole};
use crate::reading::{Reading, part};

pub(super) const SERVICE: u128 = 0xAEAC_4A03_DFF5_498F_843A_3448_7CF1_33EB;

const MAX_PAYLOAD: usize = 1_024;
/// 要求中的序號；每次連線只問一次。
const SEQUENCE: u8 = 1;

fn cut(buffer: &[u8]) -> Cut {
    if let Some(cut) = starts(buffer, &[0x55]) {
        return cut;
    }
    if buffer.len() < 8 {
        return Cut::More;
    }
    let payload = usize::from(u16::from_le_bytes([buffer[5], buffer[6]]));
    if payload > MAX_PAYLOAD {
        return Cut::Drop(1);
    }
    let checked = buffer[1] & 0x20 != 0;
    let body = 8 + payload;
    match whole(buffer, body + if checked { 2 } else { 0 }) {
        Cut::Whole(len)
            if checked && crc16_modbus(&buffer[..body]).to_le_bytes() != buffer[body..len] =>
        {
            Cut::Drop(1)
        }
        other => other,
    }
}

/// 訊框中的電量清單；不是成功的電量訊息時為 `None`。
fn battery(frame: &[u8]) -> Option<Reading> {
    if frame[1] & 0x1F != 0 {
        return None;
    }
    let (checked, asked) = (frame[1] & 0x20 != 0, frame[7] == SEQUENCE);
    let ours = match u16::from_le_bytes([frame[3], frame[4]]) {
        0x4007 => asked,
        0xC007 => asked && checked,
        0xE001 => true,
        _ => false,
    };
    if !ours {
        return None;
    }
    let payload = usize::from(u16::from_le_bytes([frame[5], frame[6]]));
    let (count, list) = frame.get(8..8 + payload)?.split_first()?;
    let list = list.get(..usize::from(*count) * 2)?;
    let find = |id: u8| {
        list.chunks_exact(2)
            .find(|pair| pair[0] == id)
            .map(|pair| (pair[1] & 0x7F, pair[1] & 0x80 != 0))
            .filter(|(percent, _)| *percent <= 100)
    };
    let sides = [(Left, find(2)), (Right, find(3)), (Case, find(4))];
    if sides.iter().any(|(_, found)| found.is_some()) {
        let make = |(kind, found): (_, Option<(u8, bool)>)| match found {
            Some((percent, charging)) => part(kind, percent, Some(charging)),
            None => part(kind, 0xFF, None),
        };
        return Some(Reading::from_parts(sides.into_iter().map(make).collect()));
    }
    let (percent, charging) = find(6)?;
    Some(Reading::percent(percent).charging(Some(charging)))
}

pub(super) fn read(talk: &mut Talk<'_>) -> Result<Reading, Trouble> {
    talk.ask(&Ask::Nothing)?;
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

    const ASK: &str = "55 60 01 07 C0 00 00 01 AC DF";
    const REPLY: &str = "55 60 01 07 40 07 00 01 03 02 48 03 C6 04 23 16 F1";

    fn run(reply: &str) -> Result<Reading, Trouble> {
        let mut stream = FakeStream::script(&[(ASK, &[reply])]);
        let result = read(&mut Talk::new(&mut stream, 4_000));
        assert_eq!(stream.sent.len(), 1);
        result
    }

    #[test]
    fn examples() {
        assert_eq!(
            parts(&run(REPLY).expect("電量")),
            [
                (Some(72), Some(false)),
                (Some(70), Some(true)),
                (Some(35), Some(false))
            ]
        );
        let whole = run("55 60 01 01 E0 03 00 09 01 06 D9 A8 50").expect("電量");
        assert_eq!((whole.percent, whole.charging), (Some(89), Some(true)));
        assert_eq!(whole.parts.len(), 0);
    }

    #[test]
    fn wrong_replies_are_not_used() {
        for bad in [
            "55 60 01 07 40 07 00 01 03 02 48 03 C6 04 23 16 F2", // 檢查碼
            "55 40 01 07 40 03 00 02 01 02 48",                   // 序號不同
            "55 41 01 07 40 03 00 01 01 02 48",                   // 失敗
            "55 40 01 07 C0 03 00 01 01 02 48",                   // C007 沒有檢查碼
            "55 40 01 08 40 03 00 01 01 02 48",                   // 別的指令
            "55 40 01 07 40 03 00 01 02 02 48",                   // 個數超過內容
            "55 40 01 07 40 03 00 01 01 09 48",                   // 不明的部位
        ] {
            assert_eq!(run(bad), Err(Trouble::Silent), "{bad}");
        }
        // 沒有檢查碼的回覆，裝置類別不同；只有一耳
        let got = run("55 40 07 07 40 03 00 01 01 02 48").expect("電量");
        assert_eq!(
            parts(&got),
            [(Some(72), Some(false)), (None, None), (None, None)]
        );
    }
}
