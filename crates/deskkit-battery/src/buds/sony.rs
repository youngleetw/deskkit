//! Sony 耳機（Headphones Connect）。
//!
//! **危險**：第二代的電量指令 22 在第一代屬於關閉耳機的指令範圍。因此每次連線都先問協定資訊，
//! 只有在同一條連線上收到剛好 8 個位元組的回答，才會產生 [`Generation2`]；沒有它就組不出指令 22
//! （見 `frame.rs`）。沒有回答或長度不同就停止，也不會改用另一代的問法。世代不跨連線記住。

use deskkit_common::BatteryPartKind::{Case, Left, Right};

use super::frame::{Ask, SonyPart};
use super::talk::{Cut, Talk, Trouble, starts};
use crate::reading::{Reading, part};

/// 較舊的服務。
pub(super) const OLD: u128 = 0x96CC_203E_5068_46AD_B32D_E316_F5E0_69BA;
/// 較新的服務；兩個都有時使用這個。
pub(super) const NEW: u128 = 0x956C_7B26_D49A_4BA8_B03F_B17D_393C_B6E2;

const ANSWER_MS: u64 = 1_200;
const CASE_MS: u64 = 800;
const MAX_FRAME: usize = 2_048;

/// 產品有哪些電池。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shape {
    One,
    Pair,
    PairAndCase,
}

/// 規格列出的產品。`WH-1000XM6` 不在內：它會回報不存在的右耳電量，只用系統的數值。
pub(super) fn product(name: &str) -> Option<Shape> {
    const PAIR_AND_CASE: [&str; 9] = [
        "LinkBuds",
        "LinkBuds S",
        "WF-1000XM3",
        "WF-1000XM4",
        "WF-1000XM5",
        "WF-C510",
        "WF-C700N",
        "WF-C710N",
        "WF-SP800N",
    ];
    const ONE: [&str; 9] = [
        "ULT Wear",
        "WH-ULT900N",
        "WH-1000XM2",
        "WH-1000XM3",
        "WH-1000XM4",
        "WH-1000XM5",
        "WH-CH720N",
        "WI-C100",
        "WI-SP600N",
    ];
    let is = |known: &&str| known.eq_ignore_ascii_case(name.trim());
    if PAIR_AND_CASE.iter().any(&is) {
        Some(Shape::PairAndCase)
    } else if ONE.iter().any(&is) {
        Some(Shape::One)
    } else {
        is(&"WF-C500").then_some(Shape::Pair)
    }
}

/// 「這條連線的對方是第二代」的證明：只能由 [`Generation::of`] 從 8 個位元組的回答產生，
/// 不能複製，也不保存到下一次連線。
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Generation2(());

impl Generation2 {
    #[cfg(test)]
    pub(super) const fn for_tests() -> Self {
        Self(())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Generation {
    First,
    Second(Generation2),
}

impl Generation {
    /// 由協定資訊的回答判斷；其他長度一律不認得。
    fn of(answer: &[u8]) -> Option<Self> {
        match answer {
            [0x01, _, _, _] => Some(Self::First),
            [0x01, _, _, _, _, _, _, _] => Some(Self::Second(Generation2(()))),
            _ => None,
        }
    }
}

struct Message {
    kind: u8,
    seq: bool,
    payload: Vec<u8>,
}

/// 開頭 3E、結尾 3C；內容中的這兩個值都已跳脫。
fn cut(buffer: &[u8]) -> Cut {
    if let Some(cut) = starts(buffer, &[0x3E]) {
        return cut;
    }
    match buffer[1..].iter().position(|b| matches!(b, 0x3C | 0x3E)) {
        Some(at) if buffer[at + 1] == 0x3C => Cut::Whole(at + 2),
        Some(at) => Cut::Drop(at + 1),
        None if buffer.len() > MAX_FRAME => Cut::Drop(1),
        None => Cut::More,
    }
}

fn unpack(frame: &[u8]) -> Option<Message> {
    let mut body = Vec::with_capacity(frame.len());
    let mut bytes = frame.get(1..frame.len().checked_sub(1)?)?.iter();
    while let Some(byte) = bytes.next() {
        body.push(if *byte == 0x3D {
            match bytes.next()? {
                escaped @ 0x2C..=0x2E => escaped | 0x10,
                _ => return None,
            }
        } else {
            *byte
        });
    }
    let (sum, body) = body.split_last()?;
    let [kind, seq @ (0 | 1), a, b, c, d, payload @ ..] = body else {
        return None;
    };
    let length = usize::try_from(u32::from_be_bytes([*a, *b, *c, *d])).ok()?;
    let added = body.iter().fold(0, |sum: u8, b| sum.wrapping_add(*b));
    (added == *sum && payload.len() == length).then(|| Message {
        kind: *kind,
        seq: *seq == 1,
        payload: payload.to_vec(),
    })
}

/// 一條連線與下一個指令的序號。
struct Line<'t, 's> {
    talk: &'t mut Talk<'s>,
    next: bool,
}

impl Line<'_, '_> {
    /// 送出一個指令並等待符合的回答，期間收到的資料都依規定確認。
    fn ask(
        &mut self,
        question: &Ask<'_>,
        wait_ms: u64,
        ours: impl Fn(&[u8]) -> bool,
    ) -> Result<Option<Vec<u8>>, Trouble> {
        self.talk.ask(question)?;
        self.next = !self.next;
        let until = self.talk.within(wait_ms);
        while let Some(frame) = self.talk.frame(cut, until)? {
            let Some(message) = unpack(&frame) else {
                continue;
            };
            match message.kind {
                // 對方確認收到；序號就是我們下一個指令要用的
                0x01 => self.next = message.seq,
                0x0C | 0x0E => {
                    self.talk.ask(&Ask::SonyAck { seq: !message.seq })?;
                    // 0E 是另一組指令，只確認不使用
                    if message.kind == 0x0C && ours(&message.payload) {
                        return Ok(Some(message.payload));
                    }
                }
                _ => {}
            }
        }
        Ok(None)
    }
}

/// 第二代的功能清單中，這種電量是否存在、是否為附門檻的形式。
fn listed(answer: &[u8], part: SonyPart) -> Option<bool> {
    let [0x07, _, count, pairs @ ..] = answer else {
        return None;
    };
    let functions = pairs.chunks_exact(2).take(usize::from(*count));
    let mut codes = functions.map(|pair| pair[0]);
    codes.find_map(|code| match code.checked_sub(part as u8)? {
        0x20 => Some(false),
        0x28 => Some(true),
        _ => None,
    })
}

/// 電量 0 表示沒有連上。
fn side(
    kind: deskkit_common::BatteryPartKind,
    level: u8,
    charging: u8,
) -> deskkit_common::BatteryPart {
    if (1..=100).contains(&level) {
        part(kind, level, flag(charging))
    } else {
        part(kind, 0xFF, None)
    }
}

const fn flag(byte: u8) -> Option<bool> {
    match byte {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// 詢問一種電量，回傳種類編號之後的內容。
fn level(
    line: &mut Line<'_, '_>,
    generation: &Generation,
    part: SonyPart,
    threshold: bool,
) -> Result<Option<Vec<u8>>, Trouble> {
    let seq = line.next;
    let (question, answers) = match generation {
        Generation::First => (Ask::SonyFirst { seq, part }, [0x11, 0x13]),
        Generation::Second(proof) => (
            Ask::SonySecond {
                seq,
                part,
                threshold,
                _proof: proof,
            },
            [0x23, 0x25],
        ),
    };
    let (kind, least) = (
        part.code(threshold),
        if part == SonyPart::Pair { 6 } else { 4 },
    );
    let wait_ms = if part == SonyPart::Case {
        CASE_MS
    } else {
        ANSWER_MS
    };
    let answer = line.ask(&question, wait_ms, |payload| {
        payload.len() >= least && answers.contains(&payload[0]) && payload[1] == kind
    })?;
    Ok(answer.map(|payload| payload[2..].to_vec()))
}

pub(super) fn read(talk: &mut Talk<'_>, shape: Shape) -> Result<Reading, Trouble> {
    let mut line = Line { talk, next: false };
    let info = line
        .ask(&Ask::SonyHello, ANSWER_MS, |p| p.first() == Some(&0x01))?
        .ok_or(Trouble::Silent)?;
    let generation = Generation::of(&info).ok_or(Trouble::Silent)?;

    // 要問的種類；第二代以耳機自己的功能清單為準
    let (mut one, mut pair, mut case) = match shape {
        Shape::One => (Some(false), None, None),
        Shape::Pair => (None, Some(false), None),
        Shape::PairAndCase => (None, Some(false), Some(false)),
    };
    if let Generation::Second(proof) = &generation {
        let question = Ask::SonyFunctions {
            seq: line.next,
            _proof: proof,
        };
        let functions = line
            .ask(&question, ANSWER_MS, |p| p.first() == Some(&0x07))?
            .ok_or(Trouble::Silent)?;
        pair = pair.and_then(|_| listed(&functions, SonyPart::Pair));
        case = case.and_then(|_| listed(&functions, SonyPart::Case));
        one = if pair.is_none() {
            listed(&functions, SonyPart::One)
        } else {
            None
        };
    }
    if let Some(threshold) = pair {
        let sides = level(&mut line, &generation, SonyPart::Pair, threshold)?;
        let [left, left_flag, right, right_flag, ..] = sides.as_deref().unwrap_or_default() else {
            return Err(Trouble::Silent);
        };
        let mut parts = vec![
            side(Left, *left, *left_flag),
            side(Right, *right, *right_flag),
        ];
        if let Some(threshold) = case {
            // 充電盒沒有回答時是未知，不影響已經讀到的左右耳
            let answer = match level(&mut line, &generation, SonyPart::Case, threshold) {
                Err(Trouble::Cancelled) => return Err(Trouble::Cancelled),
                other => other.ok().flatten(),
            };
            parts.push(match answer.as_deref() {
                Some([percent, charging, ..]) => side(Case, *percent, *charging),
                _ => part(Case, 0xFF, None),
            });
        }
        return Ok(Reading::from_parts(parts));
    }
    let Some(threshold) = one else {
        return Err(Trouble::Silent);
    };
    match level(&mut line, &generation, SonyPart::One, threshold)?.as_deref() {
        // 全部是 0 表示沒有數值
        Some([percent, charging, ..]) if *percent > 0 => {
            Ok(Reading::percent(*percent).charging(flag(*charging)))
        }
        _ => Err(Trouble::Silent),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::super::fake::{FakeStream, hex, parts};
    use super::*;

    const HELLO: &str = "3E 0C 00 00 00 00 02 00 00 0E 3C";

    /// 包成對方送出的訊框。
    fn wrap(kind: u8, seq: u8, payload: &[u8]) -> Vec<u8> {
        let mut body = vec![
            kind,
            seq,
            0,
            0,
            0,
            u8::try_from(payload.len()).expect("長度"),
        ];
        body.extend(payload);
        body.push(body.iter().fold(0, |sum: u8, b| sum.wrapping_add(*b)));
        let mut out = vec![0x3E];
        for byte in body {
            if (0x3C..=0x3E).contains(&byte) {
                out.extend([0x3D, byte & !0x10]);
            } else {
                out.push(byte);
            }
        }
        out.push(0x3C);
        out
    }

    /// 送出的指令內容（不含確認）。
    fn asked(stream: &FakeStream) -> Vec<Vec<u8>> {
        stream
            .sent
            .iter()
            .filter_map(|frame| unpack(frame))
            .filter(|m| m.kind == 0x0C)
            .map(|m| m.payload)
            .collect()
    }

    /// 假的耳機：每個指令先確認，再送出 `answer` 給的內容。遇到第一代的 22 指令視為關機。
    fn headphones(answer: impl Fn(&[u8]) -> Option<Vec<u8>> + 'static) -> FakeStream {
        let seq = Cell::new(0_u8);
        FakeStream::answering(move |frame| {
            let message = unpack(frame).expect("格式正確");
            if message.kind == 0x01 {
                return Vec::new();
            }
            let mut out = vec![wrap(0x01, u8::from(!message.seq), &[])];
            if let Some(payload) = answer(&message.payload) {
                out.push(wrap(0x0C, seq.get(), &payload));
                seq.set(1 - seq.get());
            }
            out
        })
    }

    fn run(stream: &mut FakeStream, shape: Shape) -> Result<Reading, Trouble> {
        read(&mut Talk::new(stream, 4_000), shape)
    }

    #[test]
    fn frame_examples() {
        let message = unpack(&hex("3E 0C 01 00 00 00 04 11 00 3D 2C 01 5F 3C")).expect("訊框");
        assert_eq!((message.kind, message.seq), (0x0C, true));
        assert_eq!(message.payload, [0x11, 0, 0x3C, 1]);
        assert_eq!(
            wrap(0x0C, 1, &[0x11, 0, 0x3C, 1]),
            hex("3E 0C 01 00 00 00 04 11 00 3D 2C 01 5F 3C")
        );
        assert!(unpack(&hex("3E 0C 01 00 00 00 04 11 00 3D 2C 01 5E 3C")).is_none());
        assert!(unpack(&hex("3E 0C 01 00 00 00 05 11 00 3D 2C 01 60 3C")).is_none());
        assert!(unpack(&hex("3E 3C")).is_none());
        let list = hex("07 00 03 12 01 29 02 2A 03");
        assert_eq!(listed(&list, SonyPart::Pair), Some(true));
        assert_eq!(listed(&list, SonyPart::Case), Some(true));
        assert_eq!(listed(&list, SonyPart::One), None);
    }

    #[test]
    fn first_generation_single_battery() {
        let mut stream = FakeStream::script(&[
            (
                HELLO,
                &[
                    "3E 01 01 00 00 00 00 02 3C",
                    "3E 0C 01 00 00 00 04 01 00 40 10 62 3C",
                ],
            ),
            (
                "3E 0C 01 00 00 00 02 10 00 1F 3C",
                &[
                    "3E 01 00 00 00 00 00 01 3C",
                    "3E 0C 00 00 00 00 04 11 00 49 00 6A 3C",
                ],
            ),
        ]);
        let got = run(&mut stream, Shape::One).expect("電量");
        assert_eq!((got.percent, got.charging), (Some(73), Some(false)));
        assert_eq!(asked(&stream), [vec![0, 0], vec![0x10, 0]]);
        // 每個資料訊框都確認了，序號為 1 減去收到的
        assert_eq!(stream.sent[1], hex("3E 01 00 00 00 00 00 01 3C"));
        assert_eq!(stream.sent[3], hex("3E 01 01 00 00 00 00 02 3C"));
    }

    #[test]
    fn first_generation_pair_and_silent_case() {
        let mut stream = headphones(|ask| match ask {
            [0, 0] => Some(vec![1, 0, 0x30, 0]),
            [0x10, 1] => Some(vec![0x11, 1, 80, 0, 0, 0]),
            _ => None,
        });
        let got = run(&mut stream, Shape::PairAndCase).expect("電量");
        assert_eq!(
            parts(&got),
            [(Some(80), Some(false)), (None, None), (None, None)]
        );
        assert_eq!(asked(&stream), [vec![0, 0], vec![0x10, 1], vec![0x10, 2]]);
        assert!(stream.now <= 4_000);
    }

    #[test]
    fn second_generation_uses_the_listed_functions() {
        let mut stream = headphones(|ask| match ask {
            [0, 0] => Some(vec![1, 0, 1, 2, 3, 4, 5, 6]),
            [6, 0] => Some(hex("07 00 03 12 01 29 02 2A 03")),
            [0x22, 9] => Some(hex("23 09 42 00 3A 01 14 14")),
            [0x22, 0x0A] => Some(hex("23 0A 57 00 14")),
            _ => None,
        });
        let got = run(&mut stream, Shape::PairAndCase).expect("電量");
        assert_eq!(
            parts(&got),
            [
                (Some(66), Some(false)),
                (Some(58), Some(true)),
                (Some(87), Some(false))
            ]
        );
        // 頭戴式只問一個電池，即使清單上也有左右耳
        let mut stream = headphones(|ask| match ask {
            [0, 0] => Some(vec![1; 8]),
            [6, 0] => Some(hex("07 00 02 21 01 20 02")),
            [0x22, 0] => Some(hex("23 00 50 01")),
            _ => None,
        });
        let got = run(&mut stream, Shape::One).expect("電量");
        assert_eq!((got.percent, got.charging), (Some(80), Some(true)));
        assert_eq!(asked(&stream)[2], [0x22, 0]);
        // 清單上沒有電量功能：停止
        let mut stream = headphones(|ask| match ask {
            [0, 0] => Some(vec![1; 8]),
            _ => Some(hex("07 00 01 12 01")),
        });
        assert_eq!(run(&mut stream, Shape::One), Err(Trouble::Silent));
        assert_eq!(asked(&stream).len(), 2);
    }

    /// 送出 22 時，同一條連線上必須已經送達 8 個位元組的回答。
    fn power_command_was_sent(replies: Vec<Vec<u8>>, shape: Shape) -> bool {
        let seen = Rc::new(Cell::new(false));
        let sink = Rc::clone(&seen);
        let mut stream = FakeStream::answering(move |frame| {
            let message = unpack(frame).expect("格式正確");
            if message.payload.first() == Some(&0x22) {
                sink.set(true);
            }
            match message.payload[..] {
                [0, 0] => replies.clone(),
                [6, 0] => vec![wrap(0x0C, 0, &hex("07 00 03 28 01 29 02 2A 03"))],
                _ => Vec::new(),
            }
        });
        let _ = run(&mut stream, shape);
        seen.get()
    }

    #[test]
    fn power_command_needs_the_eight_byte_answer() {
        let shapes = [Shape::One, Shape::Pair, Shape::PairAndCase];
        for shape in shapes {
            assert!(!power_command_was_sent(Vec::new(), shape), "沒有回答");
            for length in 0..=40_usize {
                let mut payload = vec![1; length];
                let sent = power_command_was_sent(vec![wrap(0x0C, 0, &payload)], shape);
                assert_eq!(sent, length == 8, "回答長度 {length}");
                // 別的回答、另一組指令、確認訊框都不算
                if let Some(first) = payload.first_mut() {
                    *first = 2;
                }
                assert!(!power_command_was_sent(
                    vec![wrap(0x0C, 0, &payload)],
                    shape
                ));
                for kind in [0x01, 0x0E, 0x0D, 0x02] {
                    assert!(!power_command_was_sent(vec![wrap(kind, 0, &[1; 8])], shape));
                }
            }
            // 損壞一個位元或缺少任何一個位元組
            let good = wrap(0x0C, 0, &[1, 0, 1, 2, 3, 4, 5, 6]);
            assert!(power_command_was_sent(vec![good.clone()], shape));
            for at in 0..good.len() {
                for bit in 0..8 {
                    let mut bad = good.clone();
                    bad[at] ^= 1 << bit;
                    assert!(!power_command_was_sent(vec![bad], shape), "{at}:{bit}");
                }
                let mut short = good.clone();
                short.remove(at);
                assert!(!power_command_was_sent(vec![short], shape), "少了 {at}");
            }
            // 先收到第一代的回答，之後的 8 位元組不能改變判斷
            let first = wrap(0x0C, 0, &[1, 0, 0x30, 0]);
            assert!(!power_command_was_sent(vec![first, good], shape));
        }
    }

    /// 上一次連線是第二代，也不影響下一次連線。
    #[test]
    fn generation_is_not_remembered() {
        assert!(power_command_was_sent(
            vec![wrap(0x0C, 0, &[1; 8])],
            Shape::PairAndCase
        ));
        assert!(!power_command_was_sent(Vec::new(), Shape::PairAndCase));
        assert!(!power_command_was_sent(
            vec![wrap(0x0C, 0, &[1; 4])],
            Shape::PairAndCase
        ));
    }

    #[test]
    fn silence_after_the_first_question_ends_the_conversation() {
        let mut stream = headphones(|_| None);
        assert_eq!(run(&mut stream, Shape::PairAndCase), Err(Trouble::Silent));
        assert_eq!(stream.sent, [hex(HELLO)]);
    }

    #[test]
    fn products() {
        assert_eq!(product("wh-1000xm4"), Some(Shape::One));
        assert_eq!(product("WF-C500"), Some(Shape::Pair));
        assert_eq!(product("LinkBuds S"), Some(Shape::PairAndCase));
        for name in ["WH-1000XM6", "WF-1000XM4 (2)", "INZONE H9", "Sony", ""] {
            assert_eq!(product(name), None, "{name}");
        }
    }
}
