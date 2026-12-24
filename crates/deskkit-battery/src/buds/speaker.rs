//! 電量放在低功耗藍牙那一側的喇叭與耳機：Marshall EMBERTON II 與 JBL。

use super::Service;
use super::frame::Ask;
use super::talk::{Cut, Talk, Trouble, starts, whole};
use crate::reading::Reading;

const JBL: Service = Service {
    service: 0x6578_6365_6C70_6F69_6E74_2E63_6F6D_0000,
    notify: Some(0x6578_6365_6C70_6F69_6E74_2E63_6F6D_0001),
    write: Some(0x6578_6365_6C70_6F69_6E74_2E63_6F6D_0002),
    read: None,
};
const BATTERY: Service = Service {
    service: 0x0000_180F_0000_1000_8000_0080_5F9B_34FB,
    notify: None,
    write: None,
    read: Some(0x0000_2A19_0000_1000_8000_0080_5F9B_34FB),
};

/// 剛連上時會先回答 100%，要等這麼久再讀一次。
const SETTLE_MS: u64 = 2_500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Speaker {
    Emberton,
    /// JBL 喇叭與它的產品編號
    Jbl(u16),
    JblLive770,
}

impl Speaker {
    pub(super) fn of(name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        match name.as_str() {
            "jbl charge 6" => Some(Self::Jbl(0x20E3)),
            "jbl flip 7" => Some(Self::Jbl(0x2107)),
            "jbl live 770nc" => Some(Self::JblLive770),
            _ => name.starts_with("emberton").then_some(Self::Emberton),
        }
    }

    /// 訊息流必須回報的 Fast Pair 型號；規格沒有提供時為 `None`。
    pub(super) const fn fast_pair_model(self) -> Option<u32> {
        match self {
            Self::Emberton => Some(0x15_AE46),
            _ => None,
        }
    }

    pub(super) const fn service(self) -> Service {
        match self {
            Self::Emberton => BATTERY,
            _ => JBL,
        }
    }

    pub(super) const fn limit_ms(self) -> u64 {
        match self {
            Self::Emberton => 8_000,
            _ => 4_000,
        }
    }
}

fn cut(buffer: &[u8]) -> Cut {
    if let Some(cut) = starts(buffer, &[0xAA]) {
        return cut;
    }
    let [_, command, first, ref rest @ ..] = *buffer else {
        return Cut::More;
    };
    let second = rest.first().copied();
    match (command, second) {
        (0x92 | 0x96..=0x99 | 0xA2, None) => Cut::More,
        (0xA2, Some(second)) => whole(buffer, 4 + usize::from(u16::from_le_bytes([first, second]))),
        (0x92 | 0x96..=0x99, Some(second)) => {
            whole(buffer, 4 + usize::from(u16::from_be_bytes([first, second])))
        }
        _ => whole(buffer, 3 + usize::from(first)),
    }
}

/// `address` 為已連接產品的傳統藍牙位址，喇叭回報的位址必須相同。
pub(super) fn read(
    talk: &mut Talk<'_>,
    speaker: Speaker,
    address: u64,
) -> Result<Reading, Trouble> {
    match speaker {
        Speaker::Emberton => {
            talk.read()?;
            talk.pause(SETTLE_MS)?;
            match talk.read()?[..] {
                [percent @ 0..=100] => Ok(Reading::percent(percent)),
                _ => Err(Trouble::Silent),
            }
        }
        Speaker::Jbl(product) => speaker_level(talk, product, address),
        Speaker::JblLive770 => {
            talk.ask(&Ask::JblHeadphones)?;
            let until = talk.within(4_000);
            while let Some(frame) = talk.frame(cut, until)? {
                if let [_, 0x25, _, 1, charging, _, percent @ 0..=100, ..] = frame[..] {
                    return Ok(Reading::percent(percent).charging(Some(charging != 0)));
                }
            }
            Err(Trouble::Silent)
        }
    }
}

fn speaker_level(talk: &mut Talk<'_>, product: u16, address: u64) -> Result<Reading, Trouble> {
    talk.ask(&Ask::JblSpeaker)?;
    let until = talk.within(4_000);
    let (mut product_fits, mut address_fits, mut level) = (false, false, None);
    while let Some(frame) = talk.frame(cut, until)? {
        let [_, 0x12, _, 0, key, value @ ..] = &frame[..] else {
            continue;
        };
        match (key, value) {
            (0x42, [high, low]) => {
                if u16::from_be_bytes([*high, *low]) != product {
                    return Err(Trouble::Silent);
                }
                product_fits = true;
            }
            (0x48, [_, _, _, _, _, _]) => {
                let join = |sum: u64, b: &u8| sum << 8 | u64::from(*b);
                // 有些韌體以相反的順序送出
                if ![value.iter().fold(0, join), value.iter().rev().fold(0, join)]
                    .contains(&address)
                {
                    return Err(Trouble::Silent);
                }
                address_fits = true;
            }
            (0x44, [byte]) if byte & 0x7F <= 100 => level = Some(*byte),
            _ => {}
        }
        if let (true, true, Some(byte)) = (product_fits, address_fits, level) {
            return Ok(Reading::percent(byte & 0x7F).charging(Some(byte & 0x80 != 0)));
        }
    }
    Err(Trouble::Silent)
}

#[cfg(test)]
mod tests {
    use super::super::fake::FakeStream;
    use super::*;

    const HOME: u64 = 0x5C10_2030_4050;
    const PRODUCT: &str = "AA 12 04 00 42 21 07";
    const ADDRESS: &str = "AA 12 08 00 48 5C 10 20 30 40 50";
    const LEVEL: &str = "AA 12 03 00 44 3F";

    fn run(speaker: Speaker, ask: &str, replies: &[&str]) -> Result<Reading, Trouble> {
        let mut stream = FakeStream::script(&[(ask, replies)]);
        read(&mut Talk::new(&mut stream, 4_000), speaker, HOME)
    }

    #[test]
    fn speakers_must_confirm_product_and_address() {
        let flip = |replies: &[&str]| run(Speaker::Jbl(0x2107), "AA 11 00", replies);
        let got = flip(&[PRODUCT, ADDRESS, LEVEL]).expect("電量");
        assert_eq!((got.percent, got.charging), (Some(63), Some(false)));
        // 分散在多個通知、中間有較長的其他訊框、位址相反
        let split = [
            "AA 92 00 02 AA AA AA 12",
            "04 00 42 21 07 AA 12 08 00 48 50 40 30",
            "20 10 5C AA 12 03 00 44 AB",
        ];
        assert_eq!(flip(&split).expect("電量").charging, Some(true));
        for bad in [
            &[PRODUCT, LEVEL][..],
            &[ADDRESS, LEVEL],
            &["AA 12 04 00 42 20 E3", ADDRESS, LEVEL],
            &[PRODUCT, "AA 12 08 00 48 5C 10 20 30 40 51", LEVEL],
            &[PRODUCT, ADDRESS, "AA 12 03 00 44 7F"],
        ] {
            assert_eq!(flip(bad), Err(Trouble::Silent), "{bad:?}");
        }
    }

    #[test]
    fn headphones_and_emberton() {
        let live = |reply| run(Speaker::JblLive770, "AA 25 01 00", &[reply]);
        let got = live("AA 25 04 01 00 00 57").expect("電量");
        assert_eq!((got.percent, got.charging), (Some(87), Some(false)));
        assert_eq!(live("AA 25 03 01 00 00"), Err(Trouble::Silent));

        for (reads, expected) in [([0x64, 0x28], 40), ([0x64, 0x46], 70)] {
            let mut stream = FakeStream {
                reads: reads.iter().map(|b| vec![*b]).collect(),
                ..FakeStream::default()
            };
            let got = read(&mut Talk::new(&mut stream, 8_000), Speaker::Emberton, HOME);
            let got = got.expect("電量");
            assert_eq!((got.percent, got.charging), (Some(expected), None));
            assert!(stream.now == 2_500 && stream.sent.is_empty());
        }
    }

    #[test]
    fn names() {
        assert_eq!(Speaker::of("EMBERTON II"), Some(Speaker::Emberton));
        assert_eq!(Speaker::of("JBL Flip 7"), Some(Speaker::Jbl(0x2107)));
        assert_eq!(Speaker::of("JBL Flip 6"), None);
        assert_eq!(Speaker::of("JBL Live 770NC 2"), None);
    }
}
