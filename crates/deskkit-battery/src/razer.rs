//! Razer：鍵鼠的 90 位元組訊框（feature 報告），以及三款耳機的格式。

use deskkit_common::WirelessDeviceKind::{self, Headset, Keyboard, Mouse};

use crate::link::{Link, LinkResult, ask, byte, word_be, xor};
use crate::reading::{Reading, State, share};
use crate::registry::{By, Entry, Place, Protocol, Spot};

const RAZER: u16 = 0x1532;

/// 訊框格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// 鍵鼠；`id` 是這個產品的交易編號
    Frame { id: u8, by: By },
    /// `BlackShark` V2 Pro（2020）
    BlackShark2020,
    /// `BlackShark` V2 `HyperSpeed`、Kraken Kitty V3 Pro
    HeadsetFrame { id: u8, counting: bool, by: By },
    /// `BlackShark` V2 Pro（PlayStation）：電量改變時主動送出，只聽不問
    Notices,
}

impl Style {
    pub const fn is_passive(self) -> bool {
        matches!(self, Self::Notices)
    }
}

/// 讀取電量。
const LEVEL: u8 = 0x80;
/// 讀取充電狀態。
const CHARGING: u8 = 0x84;

/// 含報告 ID 的完整 feature 報告。
fn frame(id: u8, command: u8) -> [u8; 91] {
    let mut report = [0; 91];
    report[2] = id;
    report[6] = 0x02;
    report[7] = 0x07;
    report[8] = command;
    report[89] = xor(&report[3..89]);
    report
}

#[derive(Debug, PartialEq, Eq)]
enum Reply {
    Value(u8),
    /// 還沒有準備好
    Busy,
    /// 無線裝置睡眠、關機或不在範圍內
    Unreachable,
    /// 失敗
    Refused,
    /// 不支援這個查詢
    Unsupported,
    /// 不是這次查詢的回覆
    Foreign,
}

fn parse(report: &[u8], id: u8, command: u8) -> Reply {
    let Some(body) = report.get(1..91) else {
        return Reply::Foreign;
    };
    if body[1] != id || body[6] != 0x07 || body[7] != command {
        return Reply::Foreign;
    }
    match body[0] {
        0x00 | 0x01 => Reply::Busy,
        0x02 if xor(&body[2..88]) == body[88] => Reply::Value(body[9]),
        0x02 => Reply::Foreign,
        0x04 => Reply::Unreachable,
        0x05 => Reply::Unsupported,
        _ => Reply::Refused,
    }
}

/// 一次問答；無法連上時整個重問一次。
fn query(link: &mut dyn Link, id: u8, command: u8) -> LinkResult<Reply> {
    let mut last = Reply::Busy;
    for _ in 0..2 {
        link.set_feature(&frame(id, command))?;
        let mut unreachable = false;
        // 每次讀取前分別再等這麼久
        for wait in [30, 60, 120, 200] {
            link.pause(wait)?;
            last = parse(&link.get_feature(0x00)?, id, command);
            // Synapse 共用同一個報告，剛送出時的「無法連上」也常是暫時的：再等下一次
            match last {
                Reply::Value(_) | Reply::Unsupported => return Ok(last),
                Reply::Unreachable => unreachable = true,
                _ => {}
            }
        }
        if !unreachable {
            return Ok(last);
        }
        last = Reply::Unreachable;
        link.pause(60)?;
    }
    Ok(last)
}

fn read_frame(link: &mut dyn Link, id: u8, by: By) -> LinkResult<State> {
    let level = match query(link, id, LEVEL)? {
        Reply::Value(raw) => raw,
        Reply::Unreachable => return Ok(State::Away),
        Reply::Foreign => return Ok(State::Muddled),
        Reply::Unsupported => return Ok(State::Unfit),
        Reply::Busy | Reply::Refused => return Ok(State::Silent),
    };
    // 剛醒來時會回報 0，不是真的沒電
    if level == 0 {
        return Ok(State::Silent);
    }
    link.pause(5)?;
    let charging = if by == By::Cable {
        Some(true)
    } else {
        match query(link, id, CHARGING)? {
            Reply::Value(value @ (0 | 1)) => Some(value == 1),
            _ => None,
        }
    };
    let percent = share(u32::from(level), 255);
    Ok(State::of(Reading::percent(percent).charging(charging)))
}

fn read_blackshark_2020(link: &mut dyn Link) -> LinkResult<State> {
    link.set_feature(&[0xFF, 0x0A, 0x00, 0xFD, 0x04, 0x12, 0xF1, 0x02, 0x05])?;
    link.pause(20)?;
    Ok(blackshark_2020(&link.get_feature(0xFF)?))
}

fn blackshark_2020(report: &[u8]) -> State {
    const START: [u8; 9] = [0xFF, 0x0F, 0x05, 0xFE, 0x12, 0x04, 0x1F, 0x08, 0x05];
    let (Some(state), Some(millivolts), Some(percent)) =
        (byte(report, 11), word_be(report, 12), byte(report, 14))
    else {
        return State::Silent;
    };
    if !report.starts_with(&START) {
        return State::Silent;
    }
    if millivolts == 0 && percent == 0 {
        return State::Away;
    }
    // 剛插上充電時百分比會跳到約 80：充電中不顯示數字
    State::of(if matches!(state, 0x06 | 0x09) {
        Reading::unknown_level(Some(true))
    } else {
        Reading::percent(percent).charging(Some(false))
    })
}

pub(crate) fn headset_request(id: u8, by: By, what: u8) -> [u8; 64] {
    let mut report = [0; 64];
    report[0] = 0x02;
    report[2] = id;
    report[6] = 0x04;
    report[9] = if by == By::Cable { 0x00 } else { 0x80 };
    report[10] = what;
    report[62] = xor(&report[..62]);
    report
}

/// `Some(None)` 代表忙碌或失敗，應該重問。
fn headset_reply(report: &[u8], id: u8, what: u8) -> Option<Option<u8>> {
    if byte(report, 0)? != 0x02 || byte(report, 2)? != id || byte(report, 10)? != what {
        return None;
    }
    match byte(report, 1)? {
        0x02 => (report.get(11..13)? == [0x01, 0x01]).then(|| byte(report, 13)),
        0x01 | 0x03 => Some(None),
        _ => None,
    }
}

fn read_headset(link: &mut dyn Link, first: u8, counting: bool, by: By) -> LinkResult<State> {
    let mut id = first;
    let mut next = || {
        let now = id;
        if counting {
            id = id.wrapping_add(1);
        }
        now
    };
    let mut query = |link: &mut dyn Link, what| -> LinkResult<Option<u8>> {
        for _ in 0..2 {
            let id = next();
            let request = headset_request(id, by, what);
            let reply = ask(link, &request, 320, |r| headset_reply(r, id, what))?;
            if let Some(Some(value)) = reply {
                return Ok(Some(value));
            }
        }
        Ok(None)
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

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    match style {
        Style::Frame { id, by } => read_frame(link, id, by),
        Style::BlackShark2020 => read_blackshark_2020(link),
        Style::HeadsetFrame { id, counting, by } => read_headset(link, id, counting, by),
        Style::Notices => read_notices(link),
    }
}

/// 電量與充電狀態分開送出：依序看過佇列，各取最後一份。
fn read_notices(link: &mut dyn Link) -> LinkResult<State> {
    let (mut percent, mut charging) = (None, None);
    for _ in 0..1_024 {
        let Some(r) = link.receive(0)? else {
            break;
        };
        match notice(&r) {
            Some((0x21, level @ 1..=100)) => percent = Some(level),
            Some((0x2A, state @ (0 | 1))) => charging = Some(state == 1),
            _ => {}
        }
    }
    Ok(State::of(match percent {
        Some(level) => Reading::percent(level).charging(charging),
        None => Reading::unknown_level(charging),
    }))
}

/// 主動通知的種類與數值；第 1 個位元組之後只有宣告的個數有效。
fn notice(r: &[u8]) -> Option<(u8, u8)> {
    let [0x02, count, 0x50, 0x49, 0x08, ..] = *r else {
        return None;
    };
    let end = 2 + usize::from(count);
    let [what, 0x02, 0x01, value] = *r.get(12..end.min(r.len()))? else {
        return None;
    };
    Some((what, value))
}

/// 交易編號、名稱、無線產品 ID、有線產品 ID。
type Family = (u8, &'static str, &'static [u16], &'static [u16]);

const MICE: &[Family] = &[
    (0x1F, "Atheris", &[0x0062], &[]),
    (0x1F, "Basilisk Mobile", &[0x00D4], &[0x00D3]),
    (0x1F, "Basilisk Ultimate", &[0x0088], &[0x0086]),
    (0x1F, "Basilisk V3 Pro", &[0x00AB], &[0x00AA]),
    (
        0x1F,
        "Basilisk V3 Pro 35K",
        &[0x00CD, 0x00D7],
        &[0x00CC, 0x00D6],
    ),
    (0x1F, "Basilisk V3 X HyperSpeed", &[0x00B9], &[]),
    (0x1F, "Cobra HyperSpeed", &[0x00DB], &[0x00DA]),
    (0x1F, "Cobra Pro", &[0x00B0], &[0x00AF]),
    (0x1F, "DeathAdder V2 X HyperSpeed", &[0x009C], &[]),
    (0x1F, "DeathAdder V3 HyperSpeed", &[0x00C5], &[0x00C4]),
    (
        0x1F,
        "DeathAdder V3 Pro",
        &[0x00B7, 0x00C3],
        &[0x00B6, 0x00C2],
    ),
    (0x1F, "DeathAdder V4 Pro", &[0x00BF], &[0x00BE]),
    (0x1F, "HyperPolling 接收器滑鼠", &[0x00B3], &[]),
    (0x1F, "Lancehead Wireless", &[0x006F], &[0x0070]),
    (0x1F, "Naga Pro", &[0x0090], &[0x008F]),
    (0x1F, "Naga V2 HyperSpeed", &[0x00B4], &[]),
    (0x1F, "Naga V2 Pro", &[0x00A8], &[0x00A7]),
    (0x1F, "Orochi V2", &[0x0094, 0x00E0], &[]),
    (0x1F, "Pro Click", &[0x0077], &[0x0080]),
    (0x1F, "Pro Click Mini", &[0x009A], &[]),
    (0x1F, "Pro Click V2", &[0x00D1], &[0x00D0]),
    (0x1F, "Pro Click V2 Vertical", &[0x00C8], &[0x00C7]),
    (0x1F, "Viper Mini Signature Edition", &[0x009F], &[0x009E]),
    (0x1F, "Viper V2 Pro", &[0x00A6], &[0x00A5]),
    (0x1F, "Viper V3 HyperSpeed", &[0x00B8], &[]),
    (0x1F, "Viper V3 Pro", &[0x00C1], &[0x00C0]),
    (0x1F, "Viper V3 Pro SE", &[0x00DF], &[0x00DE]),
    (0x1F, "Viper V4 Pro", &[], &[0x00E5]),
    (0x3F, "DeathAdder V2 Pro", &[0x007D], &[0x007C]),
    (0x3F, "Lancehead", &[0x005A], &[0x0059]),
    (0x3F, "Mamba Wireless", &[0x0072], &[0x0073]),
    (0xFF, "Basilisk X HyperSpeed", &[0x0083], &[]),
    (0xFF, "Mamba (2012)", &[0x0025], &[0x0024]),
    (0xFF, "Mamba Chroma", &[0x0045], &[0x0044]),
    (0xFF, "Naga Epic", &[0x001F], &[]),
    (0xFF, "Naga Epic Chroma", &[0x003E, 0x003F], &[]),
    (0xFF, "Ouroboros", &[0x0032], &[]),
    (0xFF, "Viper Ultimate", &[0x007B], &[0x007A]),
];

/// 名稱、無線產品 ID（編號 9F）、有線產品 ID 與其編號。
const KEYBOARDS: &[(&str, Option<u16>, u16, u8)] = &[
    ("BlackWidow V3 Mini HyperSpeed", Some(0x0271), 0x0258, 0x1F),
    ("BlackWidow V3 Pro", Some(0x025C), 0x025A, 0x3F),
    (
        "BlackWidow V4 Low-Profile TKL HyperSpeed",
        Some(0x02D2),
        0x02D4,
        0x1F,
    ),
    ("BlackWidow V4 Mini HyperSpeed", Some(0x02BA), 0x02B9, 0x1F),
    ("BlackWidow V4 TKL HyperSpeed", Some(0x02D5), 0x02D7, 0x1F),
    ("DeathStalker V2 Pro", Some(0x0290), 0x0292, 0x1F),
    ("DeathStalker V2 Pro TKL", Some(0x0296), 0x0298, 0x1F),
    ("Joro", None, 0x02CD, 0x1F),
];

pub fn entries() -> Vec<Entry> {
    const FEATURE: Option<(u16, u16)> = Some((91, 91));
    const MOUSE: Spot = Spot::exact(0x0001, 0x0002).feat(0x00, FEATURE);
    const KEYBOARD: Spot = Spot::exact(0x0001, 0x0006).mi(2).feat(0x00, FEATURE);
    let frame = |product, name, kind: WirelessDeviceKind, id, by, spot| {
        let entry = Entry::new(
            (RAZER, product),
            ("Razer", name),
            kind,
            Protocol::Razer(Style::Frame { id, by }),
            Place::One(spot),
        );
        if by == By::Cable {
            entry.cable()
        } else {
            entry
        }
    };
    let mut all = Vec::new();
    for &(id, name, radio, cable) in MICE {
        all.extend(
            radio
                .iter()
                .map(|&p| frame(p, name, Mouse, id, By::Radio, MOUSE)),
        );
        all.extend(
            cable
                .iter()
                .map(|&p| frame(p, name, Mouse, id, By::Cable, MOUSE)),
        );
    }
    let v4_receiver = Spot::exact(0x000C, 0x0001).mi(3).feat(0x00, FEATURE);
    all.push(frame(
        0x00E6,
        "Viper V4 Pro",
        Mouse,
        0x1F,
        By::Radio,
        v4_receiver,
    ));
    for &(name, radio, cable, cable_id) in KEYBOARDS {
        all.extend(radio.map(|p| frame(p, name, Keyboard, 0x9F, By::Radio, KEYBOARD)));
        all.push(frame(cable, name, Keyboard, cable_id, By::Cable, KEYBOARD));
    }

    let headset = |product, name, protocol, spot| {
        Entry::new(
            (RAZER, product),
            ("Razer", name),
            Headset,
            Protocol::Razer(protocol),
            Place::One(spot),
        )
        .observed()
        // 每幾秒問一次會讓 2.4 GHz 斷線
        .rest(5)
    };
    let talk = |number| {
        Spot::exact(0xFF14, 0x0001)
            .mi(number)
            .both(0x02, Some((64, 64)))
    };
    let kitty = |by| Style::HeadsetFrame {
        id: 0x60,
        counting: false,
        by,
    };
    let hyperspeed = Style::HeadsetFrame {
        id: 0x61,
        counting: true,
        by: By::Radio,
    };
    let notices = Spot::exact(0xFF00, 0x0001)
        .mi(3)
        .answer(0x02, Some((64, 64)));
    all.extend([
        Entry {
            evidence: deskkit_common::BatteryEvidence::Independent,
            rest_mins: 0,
            ..headset(
                0x1014,
                "BlackShark V2 Pro（PlayStation）",
                Style::Notices,
                notices,
            )
        },
        headset(
            0x0528,
            "BlackShark V2 Pro (2020)",
            Style::BlackShark2020,
            Spot::exact(0xFF00, 0x0001).feat(0xFF, Some((64, 64))),
        ),
        // 2022 年款是別的產品 ID，需要切換模式，仍不列入
        headset(
            0x0536,
            "Barracuda X (2021)",
            Style::BlackShark2020,
            Spot::exact(0xFF00, 0x0001).mi(3).feat(0xFF, Some((64, 64))),
        ),
        headset(0x0565, "BlackShark V2 HyperSpeed", hyperspeed, talk(3)),
        headset(0x0588, "Kraken Kitty V3 Pro", kitty(By::Radio), talk(5)),
        headset(0x0587, "Kraken Kitty V3 Pro", kitty(By::Cable), talk(5)).cable(),
    ]);
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    fn reply(status: u8, id: u8, command: u8, value: u8) -> Vec<u8> {
        let mut report = frame(id, command).to_vec();
        report[1] = status;
        report[10] = value;
        report[89] = xor(&report[3..89]);
        report
    }

    /// 規格範例 1、2：Viper V3 Pro 的電量與充電狀態。
    #[test]
    fn mouse_level_and_charging() {
        let level = frame(0x1F, LEVEL);
        assert_eq!(level[..9], [0, 0, 0x1F, 0, 0, 0, 2, 7, 0x80]);
        assert_eq!(level[89..], [0x85, 0]);
        assert_eq!(frame(0x1F, CHARGING)[89], 0x81);
        let (ok, plugged) = (reply(2, 0x1F, LEVEL, 0xB4), reply(2, 0x1F, CHARGING, 1));
        assert_eq!((ok[89], plugged[89]), (0x31, 0x80));
        let mut link = Script::new()
            .expect_feature(&level)
            .fetch(0, &reply(1, 0x1F, LEVEL, 0))
            .fetch(0, &ok)
            .expect_feature(&frame(0x1F, CHARGING))
            .fetch(0, &plugged);
        let reading = only(read_as(0x1532, 0x00C1, &mut link));
        link.finished();
        assert_eq!((reading.percent, reading.charging), (Some(71), Some(true)));
    }

    /// 規格範例 3；「無法連上」在同一輪之內可能只是暫時的。
    #[test]
    fn asleep_only_after_two_rounds() {
        let away = reply(4, 0x1F, LEVEL, 0);
        let round = |mut link: Script| {
            link = link.expect_feature(&frame(0x1F, LEVEL));
            for _ in 0..4 {
                link = link.fetch(0, &away);
            }
            link
        };
        let mut link = round(round(Script::new()));
        assert_eq!(state(read_as(0x1532, 0x00C1, &mut link)), State::Away);
        link.finished();
        let mut unsupported = Script::new()
            .expect_feature(&frame(0x1F, LEVEL))
            .fetch(0, &reply(5, 0x1F, LEVEL, 0));
        assert_eq!(
            state(read_as(0x1532, 0x00C1, &mut unsupported)),
            State::Unfit
        );
    }

    #[test]
    fn answers_for_synapse_are_not_ours() {
        let foreign = reply(2, 0x1C, 0x93, 90);
        let mut link = Script::new().expect_feature(&frame(0x1F, LEVEL));
        for _ in 0..4 {
            link = link.fetch(0, &foreign);
        }
        assert_eq!(state(read_as(0x1532, 0x00C1, &mut link)), State::Muddled);
        let mut broken = reply(2, 0x1F, LEVEL, 0xB4);
        broken[89] ^= 1;
        assert_eq!(parse(&broken, 0x1F, LEVEL), Reply::Foreign);
        assert_eq!(parse(&broken[..40], 0x1F, LEVEL), Reply::Foreign);
        assert_eq!(parse(&[], 0x1F, LEVEL), Reply::Foreign);
    }

    #[test]
    fn zero_after_waking_up_is_not_an_empty_battery() {
        let mut link = Script::new()
            .expect_feature(&frame(0x1F, LEVEL))
            .fetch(0, &reply(2, 0x1F, LEVEL, 0));
        assert_eq!(state(read_as(0x1532, 0x00C1, &mut link)), State::Silent);
    }

    /// 規格範例 4。
    #[test]
    fn kitty_level() {
        let request = headset_request(0x60, By::Radio, 0x21);
        assert_eq!(request[..11], [2, 0, 0x60, 0, 0, 0, 4, 0, 0, 0x80, 0x21]);
        assert_eq!(request[62], 0xC7);
        let answer = padded(&[2, 2, 0x60, 0, 0, 0, 4, 0, 0, 0x80, 0x21, 1, 1, 0x49], 64);
        let mut link = Script::new().expect(&request, &[&answer]).expect(
            &headset_request(0x60, By::Radio, 0x2A),
            &[&padded(
                &[2, 2, 0x60, 0, 0, 0, 4, 0, 0, 0x80, 0x2A, 1, 1, 0],
                64,
            )],
        );
        let reading = only(read_as(0x1532, 0x0588, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(73), Some(false)));
        assert_eq!(headset_reply(&answer, 0x61, 0x21), None);
        assert_eq!(headset_reply(&answer[..12], 0x60, 0x21), None);
    }

    /// 規格範例 5。
    #[test]
    fn blackshark_2020_report() {
        let report = [
            0xFF, 0x0F, 0x05, 0xFE, 0x12, 0x04, 0x1F, 0x08, 0x05, 0x00, 0x00, 0x09, 0x0F, 0xA0,
            0x55,
        ];
        assert_eq!(
            blackshark_2020(&report),
            State::Level(Reading::unknown_level(Some(true)))
        );
        let mut playing = report;
        playing[11] = 0x03;
        assert_eq!(
            blackshark_2020(&playing),
            State::Level(Reading::percent(85).charging(Some(false)))
        );
        let mut off = report;
        off[12..].fill(0);
        assert_eq!(blackshark_2020(&off), State::Away);
        assert_eq!(blackshark_2020(&report[..14]), State::Silent);
        assert_eq!(blackshark_2020(&[0; 64]), State::Silent);
    }

    #[test]
    fn notices_are_collected_without_asking() {
        let push = |what, value| {
            let mut r = vec![0x02, 0x0E, 0x50, 0x49, 0x08, 0, 0, 0, 0, 0, 4, 0];
            r.extend_from_slice(&[what, 0x02, 0x01, value]);
            // 之後的位元組是舊資料
            padded(&r, 64)
        };
        let mut link = Script::new()
            .queued(&push(0x21, 80))
            .queued(&push(0x2A, 1))
            .queued(&push(0x21, 79));
        let reading = only(read_as(RAZER, 0x1014, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(79), Some(true)));
        assert_eq!(link.sent().len(), 0);
        assert_eq!(notice(&push(0x21, 80)[..15]), None);
        assert_eq!(notice(&[]), None);
    }
}
