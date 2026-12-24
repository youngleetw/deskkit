//! 華為 `FreeBuds`、`FreeClip`、`FreeLace` 與榮耀耳機。

use deskkit_common::BatteryPartKind::{Case, Left, Right};

use super::frame::Ask;
use super::talk::{Cut, Talk, Trouble, crc16_xmodem, starts, whole};
use crate::reading::{Reading, part};

const MAX_LENGTH: usize = 1_024;

/// 以通用序列埠服務辨認時，名稱必須完全相同（英文字母不分大小寫）。
const HUAWEI: [&str; 20] = [
    "freebuds 3",
    "freebuds 4i",
    "freebuds 5i",
    "freebuds 6",
    "freebuds 6i",
    "freebuds 7",
    "freebuds 7i",
    "freebuds pro",
    "freebuds pro 2",
    "freebuds pro 3",
    "freebuds pro 4",
    "freebuds pro 5",
    "freebuds se",
    "freebuds se 2",
    "freebuds se 4 anc",
    "freeclip",
    "freeclip 2",
    "freebuds studio",
    "freelace pro",
    "freelace pro 2",
];
/// 只叫「Earbuds 2」的名稱太普通，所以榮耀耳機一定要有品牌名。
const HONOR: [&str; 7] = [
    "honor earbuds 2",
    "honor earbuds 2 lite",
    "honor earbuds 2 se",
    "honor earbuds s2",
    "honor earbuds x10 pro",
    "荣耀earbuds s2",
    "荣耀earbuds x10 pro",
];

/// 認得的產品；值為是否要在連上後多等一下（`FreeLace Pro`）。
pub(super) fn product(name: &str) -> Option<bool> {
    let name = name.trim().to_ascii_lowercase();
    let plain = ["huawei ", "honor "]
        .iter()
        .find_map(|brand| name.strip_prefix(brand))
        .unwrap_or(&name);
    (HUAWEI.contains(&plain) || HONOR.contains(&name.as_str())).then_some(plain == "freelace pro")
}

fn cut(buffer: &[u8]) -> Cut {
    if let Some(cut) = starts(buffer, &[0x5A]) {
        return cut;
    }
    let [_, high, low, ..] = *buffer else {
        return Cut::More;
    };
    let length = usize::from(u16::from_be_bytes([high, low]));
    if !(3..=MAX_LENGTH).contains(&length) {
        return Cut::Drop(1);
    }
    match whole(buffer, length + 5) {
        Cut::Whole(len)
            if crc16_xmodem(&buffer[..len - 2]).to_be_bytes() != buffer[len - 2..len] =>
        {
            Cut::Drop(1)
        }
        other => other,
    }
}

fn battery(frame: &[u8]) -> Option<Reading> {
    if !matches!(frame[3..6], [0, 1, 0x08 | 0x27]) {
        return None;
    }
    let mut fields = frame.get(6..frame.len() - 2)?;
    let (mut lowest, mut sides, mut charging) = (None, None, None);
    while let [kind, len, rest @ ..] = fields {
        let data = rest.get(..usize::from(*len))?;
        match (kind, data) {
            (1, [one]) => lowest = Some(*one),
            (2, [left, right, case]) => sides = Some([*left, *right, *case]),
            (3, _) => charging = Some(data),
            _ => {}
        }
        fields = &rest[data.len()..];
    }
    let level = |percent: u8| if percent == 0 { 0xFF } else { percent };
    let yes = |byte: u8| match byte {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    if let Some(sides) = sides {
        let flags = charging.filter(|flags| flags.len() == 3);
        let parts = [Left, Right, Case].into_iter().zip(sides).enumerate();
        return Some(Reading::from_parts(
            parts
                .map(|(i, (kind, percent))| {
                    let percent = level(percent);
                    let charging = flags.filter(|_| percent <= 100).and_then(|f| yes(f[i]));
                    part(kind, percent, charging)
                })
                .collect(),
        ));
    }
    let reading = Reading::percent(level(lowest?));
    Some(match charging {
        Some([one]) => reading.charging(yes(*one)),
        _ => reading,
    })
}

/// `slow` 的產品連上約 2 秒後才會回答。
pub(super) fn read(talk: &mut Talk<'_>, slow: bool) -> Result<Reading, Trouble> {
    if slow {
        talk.pause(2_000)?;
    }
    talk.ask(&Ask::Huawei)?;
    let until = talk.within(u64::MAX);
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
        let ask = "5A 00 09 00 01 08 01 00 02 00 03 00 FB B9";
        let mut stream = FakeStream::script(&[(ask, &[reply])]);
        let result = read(&mut Talk::new(&mut stream, 3_500), false);
        assert!(stream.sent.len() == 1 && stream.now <= 3_500);
        result
    }

    #[test]
    fn examples() {
        let got = run("5A 00 10 00 01 08 01 01 39 02 03 39 3F 52 03 03 00 00 01 F4 8C");
        assert_eq!(
            parts(&got.expect("電量")),
            [
                (Some(57), Some(false)),
                (Some(63), Some(false)),
                (Some(82), Some(true))
            ]
        );
        let got = run("5A 00 10 00 01 27 01 01 2C 02 03 2C 00 00 03 03 01 00 00 54 B6");
        assert_eq!(
            parts(&got.expect("電量")),
            [(Some(44), Some(true)), (None, None), (None, None)]
        );
        let got = run("5A 00 09 00 01 08 01 01 24 03 01 00 7E 0D").expect("電量");
        assert_eq!((got.percent, got.charging), (Some(36), Some(false)));
        assert_eq!(got.parts.len(), 0);
        assert_eq!(
            run("5A 00 09 00 01 08 01 01 24 03 01 00 7E 0E"),
            Err(Trouble::Silent)
        );
    }

    #[test]
    fn names_must_match_exactly() {
        for name in [
            "HUAWEI FreeBuds Pro 2",
            "freebuds 6",
            "HONOR Earbuds X10 Pro",
            "荣耀Earbuds S2",
        ] {
            assert_eq!(product(name), Some(false), "{name}");
        }
        assert_eq!(product("HUAWEI FreeLace Pro"), Some(true));
        for name in [
            "FreeBuds 6 (小明)",
            "Earbuds 2",
            "Redmi Buds 6",
            "FreeBuds",
            "",
        ] {
            assert_eq!(product(name), None, "{name}");
        }
    }
}
