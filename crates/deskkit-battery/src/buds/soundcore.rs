//! Anker Soundcore。電量是格數，每格代表多少依型號而定，所以型號不明時不顯示。

use deskkit_common::BatteryPartKind::{Left, Right};

use super::frame::Ask;
use super::talk::{Cut, Talk, Trouble, starts, whole};
use crate::reading::{Reading, part};

/// 廠商服務的前 27 個十六進位數字；後 5 個依型號而定。
const PREFIX: u128 = 0x0CF1_2D31_FAC3_4553_BD80_D683_2E70_0000;
const MODEL_BITS: u128 = 0xF_FFFF;

const MAX_FRAME: usize = 2_048;

/// 型號數字、產品名稱、是否分左右耳、總格數、加上的格數。
const MODELS: [(u16, &[&str], bool, u8, u8); 36] = [
    (3004, &["Q20i"], false, 5, 0),
    (3005, &["Q11i"], false, 10, 1),
    (3027, &["Life Q35"], false, 5, 0),
    (3028, &["Life Q30"], false, 5, 0),
    (3029, &["Life Tune"], false, 5, 0),
    (3030, &["Life Tune Pro"], false, 5, 0),
    (3031, &["Vortex"], true, 5, 0),
    (3033, &["Life 2 Neo"], false, 5, 0),
    (3035, &["Space One"], false, 5, 0),
    (3040, &["Space Q45"], false, 5, 0),
    (3062, &["Space One Pro"], false, 10, 1),
    (3116, &["Motion+"], false, 5, 0),
    (3330, &["C30i"], true, 5, 0),
    (3388, &["AeroClip"], true, 10, 1),
    (3876, &["V20i"], true, 10, 1),
    (3909, &["Liberty 2 Pro"], true, 5, 0),
    (3926, &["Life Dot 2S"], true, 5, 0),
    (3930, &["Liberty 2 Pro+"], true, 5, 0),
    (3931, &["Life Dot 2 NC"], true, 5, 0),
    (3933, &["Life Note 3"], true, 5, 0),
    (3935, &["Life A2 NC"], true, 5, 0),
    (3936, &["Space A40"], true, 5, 0),
    (3939, &["Life P3"], true, 5, 0),
    (3944, &["Life P2 Mini"], true, 5, 0),
    (3945, &["Life Note 3S"], true, 5, 0),
    (3947, &["Liberty 4 NC"], true, 5, 0),
    (3948, &["A20i"], true, 5, 0),
    (3949, &["P20i", "P25i", "R50i"], true, 5, 0),
    (3951, &["Liberty Air 2 Pro"], true, 5, 0),
    (3952, &["Liberty 3 Pro"], true, 5, 0),
    (3953, &["Liberty 4"], true, 5, 0),
    (3954, &["Liberty 4 Pro"], true, 100, 0),
    (3955, &["P40i"], true, 5, 0),
    (3957, &["Liberty 5"], true, 10, 1),
    (3959, &["P30i", "R50i NC"], true, 10, 0),
    (3968, &["Sport X20"], true, 5, 0),
];

/// 型號的來源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Model {
    Known(u16),
    /// 要問裝置（01 05），每部裝置只問一次
    Ask,
}

pub(super) fn is_listed(model: u16) -> bool {
    MODELS.iter().any(|entry| entry.0 == model)
}

/// 由服務識別碼判斷；不是 Soundcore 的服務時為 `None`。
pub(super) fn model_of_service(service: u128) -> Option<Model> {
    if service & !MODEL_BITS != PREFIX {
        return None;
    }
    let digits = format!("{:05x}", service & MODEL_BITS);
    let model = digits.strip_prefix('b').and_then(|d| d.parse().ok());
    Some(model.map_or(Model::Ask, Model::Known))
}

/// 較舊的產品使用通用序列埠服務：名稱必須完全相同，前面可以有「soundcore 」。
pub(super) fn is_product_name(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let plain = name.strip_prefix("soundcore ").unwrap_or(&name);
    MODELS
        .iter()
        .flat_map(|entry| entry.1)
        .any(|known| known.eq_ignore_ascii_case(plain))
}

fn cut(buffer: &[u8]) -> Cut {
    if let Some(cut) = starts(buffer, &[0x09, 0xFF, 0, 0, 0x01]) {
        return cut;
    }
    if buffer.len() < 9 {
        return Cut::More;
    }
    let len = usize::from(u16::from_le_bytes([buffer[7], buffer[8]]));
    if !(10..=MAX_FRAME).contains(&len) {
        return Cut::Drop(1);
    }
    match whole(buffer, len) {
        Cut::Whole(len) => {
            let sum = buffer[..len - 1]
                .iter()
                .fold(0, |sum: u8, b| sum.wrapping_add(*b));
            if sum == buffer[len - 1] {
                Cut::Whole(len)
            } else {
                Cut::Drop(1)
            }
        }
        other => other,
    }
}

/// 送出要求並等待同一個指令的回覆，回傳其中的資料。
fn ask(
    talk: &mut Talk<'_>,
    question: &Ask<'_>,
    command: u8,
    wait_ms: u64,
) -> Result<Option<Vec<u8>>, Trouble> {
    talk.ask(question)?;
    let until = talk.within(wait_ms);
    while let Some(frame) = talk.frame(cut, until)? {
        if frame[5..7] == [0x01, command] {
            return Ok(Some(frame[9..frame.len() - 1].to_vec()));
        }
    }
    Ok(None)
}

/// 韌體版本（`dd.dd`，可能兩次）之後的 16 個字元是序號，前四個是型號。序號的其餘部分立即丟棄。
fn model_in(data: &[u8]) -> Option<u16> {
    let mut rest = data;
    for _ in 0..2 {
        if let [a, b, b'.', c, d, tail @ ..] = rest {
            if [a, b, c, d].iter().all(|x| x.is_ascii_digit()) {
                rest = tail;
            }
        }
    }
    let serial = rest.get(..16)?;
    if rest.len() == data.len() || !serial.iter().all(u8::is_ascii_alphanumeric) {
        return None;
    }
    std::str::from_utf8(&serial[..4]).ok()?.parse().ok()
}

/// 詢問型號；沒有回答或看不懂時為 `None`。
pub(super) fn ask_model(talk: &mut Talk<'_>) -> Result<Option<u16>, Trouble> {
    Ok(ask(talk, &Ask::SoundcoreModel, 5, 600)?.and_then(|data| model_in(&data)))
}

pub(super) fn read(talk: &mut Talk<'_>, model: u16) -> Result<Reading, Trouble> {
    let (_, _, split, steps, offset) = MODELS
        .iter()
        .find(|entry| entry.0 == model)
        .ok_or(Trouble::Silent)?;
    let percent = |raw: u8| {
        let raised = u32::from(raw) + u32::from(*offset);
        u8::try_from(raised * 100 / u32::from(*steps))
            .ok()
            .filter(|percent| raw != 0xFF && *percent <= 100)
    };
    let levels = ask(talk, &Ask::SoundcoreLevel, 3, 1_000)?.ok_or(Trouble::Silent)?;
    let sides = match (split, &levels[..]) {
        (false, [one]) => (percent(*one), None),
        (true, [left, right] | [left, right, _, _]) => (percent(*left), percent(*right)),
        _ => return Err(Trouble::Silent),
    };
    if sides == (None, None) {
        return Err(Trouble::Silent);
    }
    let flags = match ask(talk, &Ask::SoundcoreCharging, 4, 800) {
        Err(Trouble::Cancelled) => return Err(Trouble::Cancelled),
        other => other.ok().flatten().unwrap_or_default(),
    };
    let yes = |byte: u8| match byte {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    let reading = if *split {
        let (left, right) = match flags[..] {
            [left, right] => (yes(left), yes(right)),
            _ => (None, None),
        };
        let side = |kind, level: Option<u8>, charging: Option<bool>| {
            part(
                kind,
                level.unwrap_or(0xFF),
                charging.filter(|_| level.is_some()),
            )
        };
        Reading::from_parts(vec![side(Left, sides.0, left), side(Right, sides.1, right)])
    } else {
        Reading {
            percent: sides.0,
            ..Reading::default()
        }
        .charging(match flags[..] {
            [one] => yes(one),
            _ => None,
        })
    };
    // 一格 10% 或 20%，不是實際的百分比
    Ok(if *steps < 100 {
        reading.estimated()
    } else {
        reading
    })
}

#[cfg(test)]
mod tests {
    use deskkit_common::BatteryPrecision;

    use super::super::fake::{FakeStream, parts};
    use super::*;

    const LEVEL: &str = "08 EE 00 00 00 01 03 0A 00 04";
    const CHARGING: &str = "08 EE 00 00 00 01 04 0A 00 05";

    fn run(model: u16, level: &str, charging: &str) -> Result<Reading, Trouble> {
        let mut stream = FakeStream::script(&[(LEVEL, &[level]), (CHARGING, &[charging])]);
        read(&mut Talk::new(&mut stream, 4_000), model)
    }

    #[test]
    fn examples() {
        let got = run(
            3028,
            "09 FF 00 00 01 01 03 0B 00 04 1C",
            "09 FF 00 00 01 01 04 0B 00 00 19",
        )
        .expect("電量");
        assert_eq!((got.percent, got.charging), (Some(80), Some(false)));
        assert_eq!(got.precision, BatteryPrecision::Step);
        let got = run(
            3939,
            "09 FF 00 00 01 01 03 0C 00 03 FF 1B",
            "09 FF 00 00 01 01 04 0C 00 01 00 1B",
        )
        .expect("電量");
        assert_eq!(parts(&got), [(Some(60), Some(true)), (None, None)]);
        let got = run(3957, "09 FF 00 00 01 01 03 0C 00 07 08 28", "").expect("電量");
        assert_eq!(parts(&got), [(Some(80), None), (Some(90), None)]);
    }

    #[test]
    fn unknown_models_and_wrong_shapes_show_nothing() {
        let two = "09 FF 00 00 01 01 03 0C 00 03 FF 1B";
        assert_eq!(run(3028, two, ""), Err(Trouble::Silent), "個數不符");
        assert_eq!(run(1234, two, ""), Err(Trouble::Silent), "不在表上");
        // 6 格超過 5 格
        let six = "09 FF 00 00 01 01 03 0B 00 06 1E";
        assert_eq!(run(3028, six, ""), Err(Trouble::Silent));
    }

    #[test]
    fn models_come_from_the_service_or_the_serial_number() {
        let service = PREFIX | 0xB_3933;
        assert_eq!(service, 0x0CF1_2D31_FAC3_4553_BD80_D683_2E7B_3933);
        assert_eq!(model_of_service(service), Some(Model::Known(3933)));
        assert_eq!(model_of_service(PREFIX | 0x1_2345), Some(Model::Ask));
        assert_eq!(model_of_service(service ^ (1 << 20)), None);
        assert_eq!(model_in(b"02.3002.303939ABCDEF012345"), Some(3939));
        assert_eq!(model_in(b"02.303028ABCDEF012345"), Some(3028));
        assert_eq!(model_in(b"3028ABCDEF012345"), None, "沒有韌體版本");
        assert_eq!(model_in(b"02.303028ABC"), None);
        assert!(is_product_name("Soundcore Life Q30") && is_product_name("life q30"));
        assert!(!is_product_name("Life Q30 (2)") && !is_product_name("soundcore"));
    }
}
