//! Razer 耳機第二輪：與鍵鼠訊框相近的 feature 報告 07、Nari，以及嚴格核對的 64 位元組問答。

use deskkit_common::WirelessDeviceKind::Headset;

use crate::link::{Link, LinkResult, ask, byte, word_be, xor};
use crate::razer::headset_request;
use crate::reading::{Reading, State};
use crate::registry::{By, Entry, Place, Protocol, Spot};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// 輸出與輸入報告 02；回覆的檢查碼必須正確
    Checked(By),
    /// feature 報告 07
    Feature07,
    /// feature 報告 FF，狀態在另一個位置
    Nari,
}

const NUMBER: u8 = 0x60;

/// 內層 `None` 代表忙碌或失敗，應該重問。
fn checked_reply(r: &[u8], what: u8) -> Option<Option<u8>> {
    if byte(r, 0)? != 0x02 || byte(r, 2)? != NUMBER || byte(r, 10)? != what {
        return None;
    }
    match byte(r, 1)? {
        0x01 | 0x03 => return Some(None),
        0x02 => {}
        _ => return None,
    }
    // 有的韌體把報告 ID 也算進檢查碼
    let (sum, mark) = (xor(r.get(1..62)?), byte(r, 62)?);
    let intact = mark == sum || mark == sum ^ 0x02;
    (intact && byte(r, 8)? == 0x80 && byte(r, 11)? == 0x01 && byte(r, 12)? >= 1)
        .then(|| byte(r, 13))
}

fn checked(link: &mut dyn Link, by: By) -> LinkResult<State> {
    let query = |link: &mut dyn Link, what| -> LinkResult<Option<u8>> {
        let request = headset_request(NUMBER, by, what);
        Ok(ask(link, &request, 650, |r| checked_reply(r, what))?.flatten())
    };
    let Some(level) = query(link, 0x21)? else {
        return Ok(State::Silent);
    };
    let charging = query(link, 0x2A)?.filter(|v| *v <= 1).map(|v| v == 1);
    if level == 0 && charging != Some(true) {
        return Ok(State::Silent);
    }
    Ok(State::of(Reading::percent(level).charging(charging)))
}

fn request_07(number: u8, command: u8) -> [u8; 64] {
    let mut report = [0; 64];
    report[0] = 0x07;
    report[2] = number;
    report[6..9].copy_from_slice(&[0x02, 0x07, command]);
    report[62] = xor(&report[3..=60]);
    report
}

enum Reply {
    Value(u8),
    Busy,
    Off,
}

fn reply_07(r: &[u8], number: u8, command: u8) -> Reply {
    let (Some(rest), Some(mark)) = (r.get(3..=60), byte(r, 62)) else {
        return Reply::Busy;
    };
    if r[0] != 0x07 || r[2] != number || r[6..9] != [0x02, 0x07, command] {
        return Reply::Busy;
    }
    match r[1] {
        0x02 if xor(rest) == mark => Reply::Value(r[10]),
        // 01 是「忙」：其中的數值不是答案；00 是還沒處理的請求
        0x00..=0x02 => Reply::Busy,
        _ => Reply::Off,
    }
}

fn feature_07(link: &mut dyn Link) -> LinkResult<State> {
    let query = |link: &mut dyn Link, number, command| -> LinkResult<Reply> {
        link.set_feature(&request_07(number, command))?;
        for _ in 0..4 {
            link.pause(60)?;
            match reply_07(&link.get_feature(0x07)?, number, command) {
                Reply::Busy => {}
                done => return Ok(done),
            }
        }
        Ok(Reply::Busy)
    };
    let level = match query(link, 0x41, 0x80)? {
        Reply::Value(level) => level,
        Reply::Off => return Ok(State::Away),
        Reply::Busy => return Ok(State::Silent),
    };
    if level == 0 {
        return Ok(State::Silent);
    }
    let charging = match query(link, 0x42, 0x84)? {
        Reply::Value(value @ (0 | 1)) => Some(value == 1),
        _ => None,
    };
    Ok(State::of(Reading::percent(level).charging(charging)))
}

fn nari(r: &[u8]) -> State {
    const START: [u8; 9] = [0xFF, 0x0F, 0x05, 0xFE, 0x12, 0x04, 0x1F, 0x08, 0x05];
    let (Some(state), Some(millivolts), Some(percent)) = (byte(r, 9), word_be(r, 12), byte(r, 14))
    else {
        return State::Silent;
    };
    if !r.starts_with(&START[..8]) {
        return State::Silent;
    }
    if millivolts == 0 && percent == 0 {
        return State::Away;
    }
    match state {
        0x03 => State::of(Reading::percent(percent).estimated().charging(Some(false))),
        // 剛插上時百分比會跳動，充電中不顯示數字
        0x05 | 0x06 => State::of(Reading::unknown_level(Some(true))),
        _ => State::Discarded,
    }
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    match style {
        Style::Checked(by) => checked(link, by),
        Style::Feature07 => feature_07(link),
        Style::Nari => {
            link.set_feature(&[0xFF, 0x0A, 0x00, 0xFD, 0x04, 0x12, 0xF1, 0x02, 0x05])?;
            link.pause(20)?;
            Ok(nari(&link.get_feature(0xFF)?))
        }
    }
}

pub fn entries() -> Vec<Entry> {
    const LEN: Option<(u16, u16)> = Some((64, 64));
    let new = |product, name, style, spot| {
        Entry::new(
            (0x1532, product),
            ("Razer", name),
            Headset,
            Protocol::RazerMore(style),
            Place::One(spot),
        )
        .untested()
        .rest(5)
    };
    let checked = Spot::exact(0xFF14, 0x0001).both(0x02, LEN);
    let ff00 = Spot::exact(0xFF00, 0x0001);
    let feature = Spot::pages(0x0001, 0xFFFF).mi(0).feat(0x07, LEN);
    let nari = ff00.mi(5).feat(0xFF, LEN);
    let (radio, cable) = (Style::Checked(By::Radio), Style::Checked(By::Cable));
    let x = Style::Feature07;
    vec![
        new(0x0574, "Barracuda X Chroma", radio, checked.mi(3)),
        new(0x056E, "BlackShark V2 HyperSpeed", cable, checked)
            .observed()
            .cable(),
        new(0x057D, "BlackShark V3 X HyperSpeed", x, feature),
        new(0x057C, "BlackShark V3 X HyperSpeed", x, feature).cable(),
        new(0x0A5B, "BlackShark V3 X（Xbox）", x, feature).observed(),
        new(0x1021, "BlackShark V3 X（PlayStation）", x, feature).observed(),
        new(0x056C, "Kraken V4", radio, checked).observed(),
        new(0x0568, "Kraken V4 Pro", radio, ff00.both(0x02, LEN)).observed(),
        new(0x051C, "Nari", Style::Nari, nari).observed(),
        new(0x051E, "Nari Essential", Style::Nari, nari).observed(),
        new(0x051A, "Nari Ultimate", Style::Nari, nari).observed(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    fn answer(what: u8, value: u8, mark: u8) -> Vec<u8> {
        let start = [2, 2, 0x60, 0, 0, 0, 5, 0, 0x80, 0x80, what, 1, 1, value];
        let mut r = padded(&start, 64);
        r[62] = mark;
        r
    }

    /// 規格範例：68%、充電中；檢查碼不對的不採用。
    #[test]
    fn checked_answers() {
        let request = |what| headset_request(NUMBER, By::Radio, what);
        assert_eq!(headset_request(NUMBER, By::Cable, 0x21)[62], 0x47);
        let mut link = Script::new()
            .expect(
                &request(0x21),
                &[&answer(0x21, 99, 0x02), &answer(0x21, 0x44, 0x02)],
            )
            .expect(&request(0x2A), &[&answer(0x2A, 1, 0x4C)]);
        let reading = only(read_as(0x1532, 0x0574, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(68), Some(true)));
        // 把報告 ID 算進去的韌體
        assert_eq!(
            checked_reply(&answer(0x21, 0x44, 0x00), 0x21),
            Some(Some(0x44))
        );
        assert_eq!(checked_reply(&answer(0x21, 0x44, 0x02)[..60], 0x21), None);
    }

    /// 規格範例：78%、充電中。
    #[test]
    fn feature_07_answers() {
        assert_eq!(request_07(0x41, 0x80)[62], 0x85);
        assert_eq!(request_07(0x42, 0x84)[62], 0x81);
        let reply = |status, number, command, value| {
            let mut r = request_07(number, command);
            (r[1], r[10]) = (status, value);
            r[62] = xor(&r[3..=60]);
            r
        };
        assert_eq!(reply(2, 0x41, 0x80, 0x4E)[62], 0xCB);
        assert_eq!(reply(2, 0x42, 0x84, 1)[62], 0x80);
        let mut link = Script::new()
            .expect_feature(&request_07(0x41, 0x80))
            .fetch(7, &reply(1, 0x41, 0x80, 99))
            .fetch(7, &reply(2, 0x41, 0x80, 0x4E))
            .expect_feature(&request_07(0x42, 0x84))
            .fetch(7, &reply(2, 0x42, 0x84, 1));
        let reading = only(read_as(0x1532, 0x057D, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(78), Some(true)));
        link.finished();
        let mut off = Script::new()
            .expect_feature(&request_07(0x41, 0x80))
            .fetch(7, &reply(4, 0x41, 0x80, 0));
        assert_eq!(state(read_as(0x1532, 0x057D, &mut off)), State::Away);
    }

    #[test]
    fn nari_has_five_levels_and_hides_them_while_charging() {
        let report = |state| {
            let start = [
                0xFF, 0x0F, 5, 0xFE, 0x12, 4, 0x1F, 8, 5, state, 0, 0, 0x0F, 0xA0, 80,
            ];
            padded(&start, 64)
        };
        assert_eq!(
            nari(&report(3)),
            State::Level(Reading::percent(80).estimated().charging(Some(false)))
        );
        assert_eq!(
            nari(&report(5)),
            State::Level(Reading::unknown_level(Some(true)))
        );
        assert_eq!(nari(&[0; 64]), State::Silent);
    }
}
