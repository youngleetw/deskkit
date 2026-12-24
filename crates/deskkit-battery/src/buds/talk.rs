//! 一次短暫的連線：有時限與位元組上限，並把沒有邊界的位元組流切成訊框。

use super::frame::Ask;
use super::{Stream, StreamError};

/// 一次連線最多接受的位元組數。
const MAX_BYTES: usize = 8_192;

/// 連線沒有得到電量的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Trouble {
    /// 沒有回應，或回應不能採用
    Silent,
    /// 對方關閉了連線
    Closed,
    /// 程式正在結束
    Cancelled,
}

impl From<StreamError> for Trouble {
    fn from(error: StreamError) -> Self {
        match error {
            StreamError::Closed => Self::Closed,
            StreamError::Cancelled => Self::Cancelled,
        }
    }
}

/// 緩衝區開頭是什麼。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cut {
    /// 還要更多位元組
    More,
    /// 前面這些位元組不是訊框
    Drop(usize),
    /// 前面這些位元組是一個完整的訊框
    Whole(usize),
}

/// 找到固定的開頭：不相符的位元組丟掉，已經收到的部分都相符時等待更多。
pub(super) fn starts(buffer: &[u8], head: &[u8]) -> Option<Cut> {
    let skip = (0..buffer.len())
        .find(|at| {
            let rest = &buffer[*at..];
            let shared = rest.len().min(head.len());
            rest[..shared] == head[..shared]
        })
        .unwrap_or(buffer.len());
    if skip > 0 {
        return Some(Cut::Drop(skip));
    }
    (buffer.len() < head.len()).then_some(Cut::More)
}

/// 開頭之後已知總長度的訊框。
pub(super) const fn whole(buffer: &[u8], len: usize) -> Cut {
    if buffer.len() < len {
        Cut::More
    } else {
        Cut::Whole(len)
    }
}

pub(super) struct Talk<'a> {
    stream: &'a mut dyn Stream,
    buffer: Vec<u8>,
    taken: usize,
    deadline: u64,
}

impl<'a> Talk<'a> {
    /// `deadline` 為整次連線的期限。
    pub(super) fn new(stream: &'a mut dyn Stream, deadline: u64) -> Self {
        Self {
            stream,
            buffer: Vec::new(),
            taken: 0,
            deadline,
        }
    }

    /// 從現在起的一段時間，不超過整次連線的期限。
    pub(super) fn within(&self, ms: u64) -> u64 {
        self.stream.now_ms().saturating_add(ms).min(self.deadline)
    }

    pub(super) fn ask(&mut self, ask: &Ask<'_>) -> Result<(), Trouble> {
        if self.stream.now_ms() >= self.deadline {
            return Err(Trouble::Silent);
        }
        Ok(self.stream.send(&ask.frame())?)
    }

    pub(super) fn pause(&mut self, ms: u64) -> Result<(), Trouble> {
        Ok(self.stream.pause(ms)?)
    }

    pub(super) fn read(&mut self) -> Result<Vec<u8>, Trouble> {
        Ok(self.stream.read()?)
    }

    /// 下一個訊框；到 `until` 還沒有時為 `None`。
    pub(super) fn frame(
        &mut self,
        cut: impl Fn(&[u8]) -> Cut,
        until: u64,
    ) -> Result<Option<Vec<u8>>, Trouble> {
        let until = until.min(self.deadline);
        loop {
            if !self.buffer.is_empty() {
                match cut(&self.buffer) {
                    Cut::Whole(len) => {
                        let len = len.clamp(1, self.buffer.len());
                        return Ok(Some(self.buffer.drain(..len).collect()));
                    }
                    Cut::Drop(len) => {
                        let len = len.clamp(1, self.buffer.len());
                        self.buffer.drain(..len);
                        continue;
                    }
                    Cut::More => {}
                }
            }
            let now = self.stream.now_ms();
            if now >= until || self.taken >= MAX_BYTES {
                if self.buffer.is_empty() {
                    return Ok(None);
                }
                // 等不到後半段：開頭可能是誤認的，後面仍可能有完整的訊框
                self.buffer.drain(..1);
                continue;
            }
            if let Some(mut bytes) = self.stream.receive(until - now)? {
                bytes.truncate(MAX_BYTES - self.taken);
                self.taken += bytes.len();
                self.buffer.extend(bytes);
            }
        }
    }
}

/// CRC-16，多項式 1021，起始值 0，不反轉。
pub(super) fn crc16_xmodem(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0, |crc, byte| {
        (0..8).fold(crc ^ (u16::from(*byte) << 8), |crc: u16, _| {
            if crc & 0x8000 == 0 {
                crc << 1
            } else {
                (crc << 1) ^ 0x1021
            }
        })
    })
}

/// CRC-16/MODBUS，反轉的多項式 A001，起始值 FFFF。
pub(super) fn crc16_modbus(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0xFFFF, |crc, byte| {
        (0..8).fold(crc ^ u16::from(*byte), |crc: u16, _| {
            if crc & 1 == 0 {
                crc >> 1
            } else {
                (crc >> 1) ^ 0xA001
            }
        })
    })
}

/// 常見的 CRC-32。
pub(super) fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc: u32, _| {
            if crc & 1 == 0 {
                crc >> 1
            } else {
                (crc >> 1) ^ 0xEDB8_8320
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::super::fake::FakeStream;
    use super::*;

    #[test]
    fn checksums_match_their_published_check_values() {
        let text = b"123456789";
        assert_eq!(crc16_xmodem(text), 0x31C3);
        assert_eq!(crc16_modbus(text), 0x4B37);
        assert_eq!(crc32(text), 0xCBF4_3926);
    }

    /// 開頭 AA、長度 1 位元組。
    fn cut(b: &[u8]) -> Cut {
        starts(b, &[0xAA]).unwrap_or_else(|| {
            b.get(1)
                .map_or(Cut::More, |len| whole(b, 2 + usize::from(*len)))
        })
    }

    #[test]
    fn frames_survive_any_split_and_noise() {
        let wire = [1, 2, 0xAA, 2, 7, 8, 3, 0xAA, 0, 0xAA, 1, 9];
        for size in 1..=wire.len() {
            let mut stream = FakeStream::default();
            for piece in wire.chunks(size) {
                stream.push(piece);
            }
            let mut talk = Talk::new(&mut stream, 1_000);
            let mut got = Vec::new();
            while let Some(frame) = talk.frame(cut, 1_000).expect("收訊") {
                got.push(frame);
            }
            assert_eq!(got, [vec![0xAA, 2, 7, 8], vec![0xAA, 0], vec![0xAA, 1, 9]]);
        }
    }

    #[test]
    fn a_false_start_does_not_hide_the_frame_behind_it() {
        let mut stream = FakeStream::default();
        stream.push(&[0xAA, 0xF0, 0xAA, 1, 5]);
        let mut talk = Talk::new(&mut stream, 500);
        assert_eq!(talk.frame(cut, 500), Ok(Some(vec![0xAA, 1, 5])));
        assert_eq!(talk.frame(cut, 500), Ok(None));
    }

    #[test]
    fn time_and_bytes_are_bounded() {
        let mut stream = FakeStream::default();
        for _ in 0..100 {
            stream.push(&[0; 1_000]);
        }
        let mut talk = Talk::new(&mut stream, 60_000);
        assert_eq!(talk.frame(cut, 60_000), Ok(None));
        assert_eq!(talk.taken, MAX_BYTES);
        let mut quiet = FakeStream::default();
        let mut talk = Talk::new(&mut quiet, 700);
        assert_eq!(talk.frame(cut, 60_000), Ok(None));
        assert_eq!(
            talk.ask(&Ask::Nothing),
            Err(Trouble::Silent),
            "期限後不送出"
        );
        assert_eq!(quiet.now, 700);
        assert_eq!(quiet.sent.len(), 0);
    }
}
