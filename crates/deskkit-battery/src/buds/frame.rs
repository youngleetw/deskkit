//! 能送給藍牙耳機的全部訊框。
//!
//! [`Frame`] 的內容只能由這個檔案產生，傳輸層與各協定都無法自己組出位元組，
//! 因此下面的 [`Ask`] 就是完整的清單。每一項都只讀取電量或讀取電量所需的資訊。

use super::sony::Generation2;

/// 一個要送出的訊框。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame(Vec<u8>);

impl Frame {
    /// 訊框的位元組。
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

/// 可以送出的要求。
pub(super) enum Ask<'a> {
    /// Nothing／CMF 的電量
    Nothing,
    /// Soundcore 的電量
    SoundcoreLevel,
    /// Soundcore 的充電狀態
    SoundcoreCharging,
    /// Soundcore 的韌體與序號（只取型號）
    SoundcoreModel,
    /// 華為與榮耀的電量
    Huawei,
    /// Moto Buds 的電量
    Moto,
    /// JBL 喇叭的狀態
    JblSpeaker,
    /// JBL Live 770NC 的電量
    JblHeadphones,
    /// Sony 的協定資訊；永遠是連線後的第一個訊框
    SonyHello,
    /// Sony 的收到確認
    SonyAck { seq: bool },
    /// Sony 第二代的功能清單
    SonyFunctions { seq: bool, _proof: &'a Generation2 },
    /// Sony 第一代的電量（指令 10）
    SonyFirst { seq: bool, part: SonyPart },
    /// Sony 第二代的電量（指令 22）。同一個指令在第一代會關閉耳機，
    /// 因此必須附上這次連線中取得的第二代證明
    SonySecond {
        seq: bool,
        part: SonyPart,
        threshold: bool,
        _proof: &'a Generation2,
    },
}

/// Sony 的電量種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SonyPart {
    One = 0,
    Pair = 1,
    Case = 2,
}

impl SonyPart {
    /// 電量種類的編號；第二代另有一組附門檻的編號。
    pub(super) const fn code(self, threshold: bool) -> u8 {
        self as u8 + if threshold { 8 } else { 0 }
    }
}

impl Ask<'_> {
    pub(super) fn frame(&self) -> Frame {
        Frame(match *self {
            Self::Nothing => vec![0x55, 0x60, 0x01, 0x07, 0xC0, 0, 0, 0x01, 0xAC, 0xDF],
            Self::SoundcoreLevel => vec![0x08, 0xEE, 0, 0, 0, 0x01, 0x03, 0x0A, 0, 0x04],
            Self::SoundcoreCharging => vec![0x08, 0xEE, 0, 0, 0, 0x01, 0x04, 0x0A, 0, 0x05],
            Self::SoundcoreModel => vec![0x08, 0xEE, 0, 0, 0, 0x01, 0x05, 0x0A, 0, 0x06],
            Self::Huawei => vec![0x5A, 0, 0x09, 0, 0x01, 0x08, 1, 0, 2, 0, 3, 0, 0xFB, 0xB9],
            Self::Moto => vec![
                0x48, 0x45, 0x41, 0x44, 0x08, 0, 0, 0x05, 0x80, 0, 0, 0, 0x01, 0, 0x80, 0x69, 0xEA,
                0x88, 0x54, 0x41, 0x49, 0x4C,
            ],
            Self::JblSpeaker => vec![0xAA, 0x11, 0],
            Self::JblHeadphones => vec![0xAA, 0x25, 0x01, 0],
            Self::SonyHello => sony(0x0C, false, &[0, 0]),
            Self::SonyAck { seq } => sony(0x01, seq, &[]),
            Self::SonyFunctions { seq, .. } => sony(0x0C, seq, &[0x06, 0]),
            Self::SonyFirst { seq, part } => sony(0x0C, seq, &[0x10, part.code(false)]),
            Self::SonySecond {
                seq,
                part,
                threshold,
                ..
            } => sony(0x0C, seq, &[0x22, part.code(threshold)]),
        })
    }
}

/// Sony 的外框。這裡的內容都不含需要跳脫的位元組（`every_frame_is_on_the_list` 逐一核對）。
fn sony(kind: u8, seq: bool, payload: &[u8]) -> Vec<u8> {
    let len = u8::try_from(payload.len()).unwrap_or(0);
    let mut out = vec![0x3E, kind, u8::from(seq), 0, 0, 0, len];
    out.extend(payload);
    let sum = out[1..].iter().fold(0, |sum: u8, b| sum.wrapping_add(*b));
    out.extend([sum, 0x3C]);
    out
}

/// 允許送出的全部訊框，逐一寫明。Sony 的部分由另外的程式算出，不經過上面的函式。
#[cfg(test)]
pub(super) const ALLOWED: [&str; 31] = [
    // Nothing、Soundcore、華為、Moto、JBL：規格中的範例
    "55 60 01 07 C0 00 00 01 AC DF",
    "08 EE 00 00 00 01 03 0A 00 04",
    "08 EE 00 00 00 01 04 0A 00 05",
    "08 EE 00 00 00 01 05 0A 00 06",
    "5A 00 09 00 01 08 01 00 02 00 03 00 FB B9",
    "48 45 41 44 08 00 00 05 80 00 00 00 01 00 80 69 EA 88 54 41 49 4C",
    "AA 11 00",
    "AA 25 01 00",
    // Sony：協定資訊
    "3E 0C 00 00 00 00 02 00 00 0E 3C",
    // Sony：功能清單
    "3E 0C 00 00 00 00 02 06 00 14 3C",
    "3E 0C 01 00 00 00 02 06 00 15 3C",
    // Sony 第一代：電量
    "3E 0C 00 00 00 00 02 10 00 1E 3C",
    "3E 0C 01 00 00 00 02 10 00 1F 3C",
    "3E 0C 00 00 00 00 02 10 01 1F 3C",
    "3E 0C 01 00 00 00 02 10 01 20 3C",
    "3E 0C 00 00 00 00 02 10 02 20 3C",
    "3E 0C 01 00 00 00 02 10 02 21 3C",
    // Sony 第二代：電量
    "3E 0C 00 00 00 00 02 22 00 30 3C",
    "3E 0C 01 00 00 00 02 22 00 31 3C",
    "3E 0C 00 00 00 00 02 22 01 31 3C",
    "3E 0C 01 00 00 00 02 22 01 32 3C",
    "3E 0C 00 00 00 00 02 22 02 32 3C",
    "3E 0C 01 00 00 00 02 22 02 33 3C",
    "3E 0C 00 00 00 00 02 22 08 38 3C",
    "3E 0C 01 00 00 00 02 22 08 39 3C",
    "3E 0C 00 00 00 00 02 22 09 39 3C",
    "3E 0C 01 00 00 00 02 22 09 3A 3C",
    "3E 0C 00 00 00 00 02 22 0A 3A 3C",
    "3E 0C 01 00 00 00 02 22 0A 3B 3C",
    // Sony：收到確認
    "3E 01 00 00 00 00 00 01 3C",
    "3E 01 01 00 00 00 00 02 3C",
];

#[cfg(test)]
mod tests {
    use super::super::fake::hex;
    use super::*;

    /// 每一種要求與每一個參數。新增 [`Ask`] 的項目時，下面的 `match` 會編譯失敗。
    fn everything(proof: &Generation2) -> Vec<Ask<'_>> {
        let mut all = vec![
            Ask::Nothing,
            Ask::SoundcoreLevel,
            Ask::SoundcoreCharging,
            Ask::SoundcoreModel,
            Ask::Huawei,
            Ask::Moto,
            Ask::JblSpeaker,
            Ask::JblHeadphones,
            Ask::SonyHello,
        ];
        for seq in [false, true] {
            all.push(Ask::SonyAck { seq });
            all.push(Ask::SonyFunctions { seq, _proof: proof });
            for part in [SonyPart::One, SonyPart::Pair, SonyPart::Case] {
                all.push(Ask::SonyFirst { seq, part });
                for threshold in [false, true] {
                    all.push(Ask::SonySecond {
                        seq,
                        part,
                        threshold,
                        _proof: proof,
                    });
                }
            }
        }
        for ask in &all {
            match ask {
                Ask::Nothing
                | Ask::SoundcoreLevel
                | Ask::SoundcoreCharging
                | Ask::SoundcoreModel
                | Ask::Huawei
                | Ask::Moto
                | Ask::JblSpeaker
                | Ask::JblHeadphones
                | Ask::SonyHello
                | Ask::SonyAck { .. }
                | Ask::SonyFunctions { .. }
                | Ask::SonyFirst { .. }
                | Ask::SonySecond { .. } => {}
            }
        }
        all
    }

    #[test]
    fn every_frame_is_on_the_list() {
        let proof = Generation2::for_tests();
        let mut sent: Vec<Vec<u8>> = everything(&proof)
            .iter()
            .map(|ask| ask.frame().bytes().to_vec())
            .collect();
        let mut allowed: Vec<Vec<u8>> = ALLOWED.iter().map(|text| hex(text)).collect();
        sent.sort();
        allowed.sort();
        assert_eq!(sent, allowed, "能送出的訊框必須與清單完全相同");
        // 沒有需要跳脫的內容
        for frame in sent.iter().filter(|f| f[0] == 0x3E) {
            assert!(
                frame[1..frame.len() - 1]
                    .iter()
                    .all(|b| !(0x3C..=0x3E).contains(b))
            );
        }
    }
}
