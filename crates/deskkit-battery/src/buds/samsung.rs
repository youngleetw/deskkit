//! Samsung Galaxy Buds：連上後耳機自己送出狀態，不送任何要求。

use deskkit_common::BatteryPartKind::{Case, Left, Right};

use super::talk::{Cut, Talk, Trouble, crc16_xmodem, starts, whole};
use crate::reading::{Reading, part};

/// 新系列的服務。
pub(super) const NEW: u128 = 0x2E73_A4AD_332D_41FC_90E2_16BE_F065_23F2;
/// 2019 年第一代 Buds 的服務（結尾為 fd）。
pub(super) const FIRST: u128 = 0x0000_1102_0000_1000_8000_0080_5F9B_34FD;

/// 產品系列。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Group {
    /// 充電狀態從這個訊息版本起才有效
    New {
        charging_from: u8,
    },
    Middle,
    First,
}

/// 新系列中，由名稱判斷充電欄位從哪個版本開始有效；看不出產品時採用最嚴格的。
pub(super) fn charging_from(name: &str) -> u8 {
    const NO_LIMIT: [&str; 6] = [
        "buds3",
        "buds4",
        "buds core",
        "buds fe",
        "buds on",
        "buds 3",
    ];
    let name = name.to_ascii_lowercase();
    if name.contains("buds2") && !name.contains("buds2 pro") {
        10
    } else if NO_LIMIT.iter().any(|product| name.contains(product)) {
        0
    } else {
        11
    }
}

fn cut(first: bool) -> impl Fn(&[u8]) -> Cut {
    let (head, end) = if first { (0xFE, 0xEE) } else { (0xFD, 0xDD) };
    move |buffer| {
        if let Some(cut) = starts(buffer, &[head]) {
            return cut;
        }
        let [_, low, high, ..] = *buffer else {
            return Cut::More;
        };
        let size = if first {
            usize::from(high)
        } else {
            usize::from(u16::from_le_bytes([low, high]) & 0x03FF)
        };
        if size < 3 {
            return Cut::Drop(1);
        }
        match whole(buffer, size + 4) {
            // 開頭的位元組也會出現在內容裡，所以長度、結尾與檢查碼都要相符
            Cut::Whole(len) if buffer[len - 1] != end || !sound(&buffer[..len]) => Cut::Drop(1),
            other => other,
        }
    }
}

fn sound(frame: &[u8]) -> bool {
    let end = frame.len() - 3;
    crc16_xmodem(&frame[3..end]).to_le_bytes() == frame[end..end + 2]
}

/// 電量 1–100；0 為沒有連上，101 為未知。
fn level(byte: u8) -> u8 {
    if (1..=100).contains(&byte) {
        byte
    } else {
        0xFF
    }
}

/// 解讀狀態訊息；第二個值為是否附有充電狀態。
fn state(group: Group, message: u8, payload: &[u8]) -> Option<(Reading, bool)> {
    let (at, case_at) = match message {
        0x60 => (1, 6),
        0x61 => (2, 7),
        _ => return None,
    };
    let (left, right) = (*payload.get(at)?, *payload.get(at + 1)?);
    let flags = match group {
        Group::New { charging_from } if message == 0x60 && payload[0] >= charging_from => {
            payload.get(7).copied()
        }
        _ => None,
    };
    let make = |kind, byte, bit: u8| {
        let level = level(byte);
        let charging = flags.filter(|_| level <= 100).map(|f| f & bit != 0);
        part(kind, level, charging)
    };
    let mut parts = vec![make(Left, left, 0x10), make(Right, right, 0x04)];
    if group != Group::First {
        parts.push(make(Case, *payload.get(case_at)?, 0x01));
    }
    Some((Reading::from_parts(parts), flags.is_some()))
}

pub(super) fn listen(talk: &mut Talk<'_>, group: Group) -> Result<Reading, Trouble> {
    let first = group == Group::First;
    let mut until = talk.within(3_000);
    let mut found: Option<Reading> = None;
    while let Some(frame) = talk.frame(cut(first), until)? {
        // 分段的訊框不處理
        if !first && frame[2] & 0x20 != 0 {
            continue;
        }
        let Some((reading, with_charging)) = state(group, frame[3], &frame[4..frame.len() - 3])
        else {
            continue;
        };
        if with_charging || !matches!(group, Group::New { .. }) {
            return Ok(reading);
        }
        if found.is_none() {
            // 電量已經有了，再等一下附有充電狀態的短訊息
            until = until.min(talk.within(1_000));
            found = Some(reading);
        }
        if frame[3] == 0x60 {
            break;
        }
    }
    found.ok_or(Trouble::Silent)
}

#[cfg(test)]
mod tests {
    use super::super::fake::{FakeStream, parts};
    use super::*;

    const LONG: &str = "FD 0B 00 61 05 00 53 4F 01 00 11 65 A8 EB DD";
    const SHORT: &str = "FD 0B 00 60 05 53 4F 01 00 11 2E 01 57 C6 DD";

    fn run(name: &str, frames: &[&str]) -> Result<Reading, Trouble> {
        let group = Group::New {
            charging_from: charging_from(name),
        };
        run_group(group, frames).0
    }

    fn run_group(group: Group, frames: &[&str]) -> (Result<Reading, Trouble>, u64) {
        let mut stream = FakeStream::saying(frames);
        let result = listen(&mut Talk::new(&mut stream, 4_000), group);
        assert_eq!(stream.sent.len(), 0, "只聽不問");
        (result, stream.now)
    }

    #[test]
    fn examples() {
        let got = run("Galaxy Buds FE (1A2B)", &[SHORT]).expect("電量");
        assert_eq!(
            parts(&got),
            [
                (Some(83), Some(false)),
                (Some(79), Some(false)),
                (Some(46), Some(true))
            ]
        );
        let got = run("Buds3", &["FD 0B 00 60 05 3E 64 01 00 13 47 04 9A E6 DD"]).expect("電量");
        assert_eq!(
            parts(&got),
            [
                (Some(62), Some(false)),
                (Some(100), Some(true)),
                (Some(71), Some(false))
            ]
        );
        let got = run("Buds3", &[LONG]).expect("電量");
        assert_eq!(
            parts(&got),
            [(Some(83), None), (Some(79), None), (None, None)]
        );
        let (got, now) = run_group(Group::First, &["FE 00 09 60 00 3A 00 01 00 01 4B DE EE"]);
        assert_eq!(parts(&got.expect("電量")), [(Some(58), None), (None, None)]);
        assert!(now < 100);
    }

    #[test]
    fn the_short_message_adds_the_charging_state() {
        let got = run("Galaxy Buds3 Pro", &[LONG, SHORT]).expect("電量");
        assert_eq!(got.parts[2].charging, Some(true));
        // 舊版本的 Buds2 沒有填寫充電欄位
        for name in ["Galaxy Buds2", "Galaxy Buds2 Pro", "我的耳機"] {
            let got = run(name, &[LONG, SHORT]).expect("電量");
            assert!(got.parts.iter().all(|p| p.charging.is_none()), "{name}");
        }
        assert_eq!(charging_from("Galaxy Buds2 (AB12)"), 10);
        assert_eq!(charging_from("Galaxy Buds2 Pro"), 11);
        let (got, now) = run_group(Group::New { charging_from: 0 }, &[LONG]);
        assert!(got.is_ok() && now < 1_100, "最多再等 1 秒");
    }

    #[test]
    fn damaged_frames_are_ignored() {
        for bad in [
            "FD 0B 00 60 05 53 4F 01 00 11 2E 01 57 C7 DD",
            "FD 0B 00 60 05 53 4F 01 00 11 2E 01 57 C6 DE",
            "FD 0B 20 60 05 53 4F 01 00 11 2E 01 57 C6 DD", // 分段
            "FD 02 00 60 05 53",
        ] {
            assert_eq!(run("Buds3", &[bad]), Err(Trouble::Silent), "{bad}");
            assert!(run("Buds3", &[bad, SHORT]).is_ok(), "{bad}");
        }
    }
}
