//! 其他耳機品牌。多數只在單一專案觀察到，因此預設不詢問。

use deskkit_common::BatteryPartKind::{Bud, Case, Left, Right};
use deskkit_common::WirelessDeviceKind::Headset;

use crate::link::{
    Link, LinkResult, Pipe, Unlabelled, ask, ask_unlabelled, body, byte, drain, sum, wait_for,
    word_be, word_le, xor,
};
use crate::reading::{Reading, State, cell_level, part};
use crate::registry::{By, Entry, Place, Protocol, Spot, Text};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Airoha,
    Alienware,
    /// `55 65 01`
    Plain55(States),
    AulaG9,
    DareuA3,
    Edifier,
    Epos {
        by: By,
    },
    Hecate {
        id: u8,
        form: Hecate,
    },
    Jabra {
        target: u8,
    },
    JblQuantum,
    LenovoVoip,
    McHose55aa,
    Moondrop,
    Roccat,
    Roseselsa,
    VgnSiren,
    Xiberia,
    ZhuAudio,
    Misiom,
    /// Stealth 600 PC Gen 3：Airoha 訊框中的 `CoAP` 讀取
    TurtleBeach,
    /// 同一個讀取，記號長度為 8
    TurtleBeachLong,
    IkfPro2,
}

/// `55 65 pp ss` 中狀態碼的意義。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum States {
    /// 2 電池、3 充電、4 已滿、0A 關機、1A 沒有連線
    Usual,
    /// 0 外部電源、2 電池
    Aula,
    /// 0 充電中（電量未知）、2 電池
    Xiberia,
}

/// HECATE 的回覆形式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hecate {
    Single,
    G5Max,
    Buds,
}

impl Style {
    pub const fn is_passive(self) -> bool {
        matches!(self, Self::AulaG9)
    }
}

const WINDOW_MS: u64 = 600;

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    let state = match style {
        Style::Airoha => return airoha(link),
        Style::Alienware => return alienware(link),
        Style::Plain55(states) => ask(link, &[0x55, 0x65, 0x01], WINDOW_MS, |r| {
            plain_55(r, states)
        })?,
        // 每秒送出一次；三秒沒有就是關機
        Style::AulaG9 => {
            return Ok(wait_for(link, 3_000, aula_g9)?.unwrap_or(State::Away));
        }
        Style::DareuA3 => {
            let mut request = [0; 64];
            request[..3].copy_from_slice(&[0x02, 0x12, 0x01]);
            request[62..].copy_from_slice(&[0x71, 0x12]);
            ask(link, &request, WINDOW_MS, dareu)?
        }
        Style::Edifier => return edifier(link),
        Style::Epos { by } => ask(link, &epos_request(by), WINDOW_MS, epos)?,
        Style::Hecate { id, form } => return hecate(link, id, form),
        Style::Jabra { target } => {
            const NUMBER: u8 = 0x5D;
            let request = [0x05, target, 0x00, NUMBER, 0x46, 0x12, 0x02, 0x00, 0x00];
            ask(link, &request, WINDOW_MS, |r| jabra(r, NUMBER))?
        }
        Style::JblQuantum => {
            return Ok(match link.get_feature(0x68)?.as_slice() {
                [0x68, 0x01, ..] => match link.get_feature(0x49)?.as_slice() {
                    [0x49, percent, ..] if *percent > 0 => {
                        State::of(Reading::percent(*percent).estimated())
                    }
                    _ => State::Silent,
                },
                [0x68, ..] => State::Away,
                _ => State::Silent,
            });
        }
        Style::LenovoVoip => {
            drain(link)?;
            // 這個報告的其他數值都是設定：只能送出 24 01，其餘全部是 0
            link.set_feature(&[0x24, 0x01])?;
            wait_for(link, WINDOW_MS, |r| {
                let [0x27, 0x01, state, _, _, _, _, percent, ..] = *r else {
                    return None;
                };
                Some(if state == 0 {
                    known(percent, None)
                } else {
                    State::Away
                })
            })?
        }
        Style::McHose55aa => {
            let request = [0x55, 0xAA, 0x01, 0x00, 0x01, 0x00, 0x01, 0x0B, 0x00];
            ask(link, &request, WINDOW_MS, mchose)?
        }
        Style::Moondrop => return moondrop(link),
        Style::Roccat => {
            let reply = ask(link, &[0x00, 0x8A, 0x07, 0x06, 0x01], WINDOW_MS, |r| {
                roccat(body(r))
            })?;
            return Ok(reply.unwrap_or(State::Away));
        }
        Style::Roseselsa => {
            const NUMBER: u8 = 0x01;
            let mut request = [0xFF, NUMBER, 0x02, 0xFA, 0x0C, 0x00, 0xAA];
            request[5] = sum(&request[..5]);
            ask(link, &request, WINDOW_MS, |r| roseselsa(r, NUMBER))?
        }
        Style::VgnSiren => ask(link, &[0x02, 0x0B, 0x01], WINDOW_MS, siren)?,
        Style::Xiberia => ask(link, &[0x55, 0x10, 0x01], WINDOW_MS, xiberia)?,
        Style::ZhuAudio => {
            let request = [
                0xCD, 0xEE, 0x80, 0x00, 0x06, 0x00, 0xFF, 0x01, 0x02, 0xFE, 0x07, 0xAA,
            ];
            ask(link, &request, WINDOW_MS, zhuaudio)?
        }
        Style::TurtleBeach => return turtle_beach(link, b"DKit"),
        Style::TurtleBeachLong => return turtle_beach(link, b"DeskKit1"),
        Style::IkfPro2 => ikf_pro_2(link)?,
        Style::Misiom => {
            // 回覆只有百分比，沒有可供比對的編號
            let reply = ask_unlabelled(link, Pipe::Interrupt, &[0x55, 0x70], WINDOW_MS, |r| {
                let [0x55, 0x70, percent, ..] = *r else {
                    return None;
                };
                (percent > 0).then_some(percent)
            })?;
            return Ok(match reply {
                Unlabelled::Answer(percent) => State::of(Reading::percent(percent)),
                Unlabelled::Nothing => State::Silent,
                Unlabelled::Muddled => State::Muddled,
            });
        }
    };
    Ok(state.unwrap_or(State::Silent))
}

/// 0% 視為沒有資料。
pub(crate) fn known(percent: u8, charging: Option<bool>) -> State {
    if percent == 0 {
        return State::of(Reading::unknown_level(charging.filter(|c| *c)));
    }
    State::of(Reading::percent(percent).charging(charging))
}

/// 位元 0–6 為百分比，位元 7 為充電中。
pub(crate) fn flagged(value: u8) -> State {
    known(value & 0x7F, Some(value & 0x80 != 0))
}

/// 由累積的位元組流取出電量結果。
enum Stream {
    Level(u8),
    Refused,
    Incomplete,
}

fn airoha_stream(stream: &[u8]) -> Stream {
    let mut at = 0;
    while let Some(rest) = stream.get(at..) {
        let [0x05, kind, low, high, tail @ ..] = rest else {
            if rest.is_empty() {
                break;
            }
            // 不是訊框開頭，往後找下一個
            at += 1;
            continue;
        };
        let length = usize::from(u16::from_le_bytes([*low, *high]));
        let Some(content) = tail.get(..length) else {
            break;
        };
        match (kind, content) {
            (0x5D, [0xD6, 0x0C, 0x00, _, percent, ..]) => return Stream::Level(*percent),
            (0x5B, [0xD6, 0x0C, status, ..]) if *status != 0 => return Stream::Refused,
            _ => {}
        }
        at += 4 + length;
    }
    Stream::Incomplete
}

fn airoha(link: &mut dyn Link) -> LinkResult<State> {
    link.send(&[0x06, 0x07, 0x80, 0x05, 0x5A, 0x03, 0x00, 0xD6, 0x0C, 0x00])?;
    let mut stream = Vec::new();
    for _ in 0..25 {
        link.pause(30)?;
        let report = link.get_input(0x07)?;
        // 只有宣告的個數有效，其餘是留在緩衝區的舊資料
        let Some(valid) = byte(&report, 1).filter(|count| *count > 0) else {
            continue;
        };
        let end = (3 + usize::from(valid)).min(report.len());
        stream.extend_from_slice(report.get(3..end).unwrap_or_default());
        match airoha_stream(&stream) {
            Stream::Level(percent) => return Ok(known(percent, None)),
            Stream::Refused => return Ok(State::Silent),
            Stream::Incomplete => {}
        }
    }
    Ok(State::Away)
}

/// `token` 是自選的 `CoAP` 記號（4 或 8 個位元組），用來認出自己的回覆。
fn turtle_beach(link: &mut dyn Link, token: &[u8]) -> LinkResult<State> {
    let size = u8::try_from(token.len()).unwrap_or(4);
    let mut request = vec![
        0x06,
        0x0E + size,
        0x00,
        0x05,
        0x5A,
        0x0A + size,
        0x00,
        0x02,
        0x99,
        0x40 | size,
        0x01,
        0x00,
        0x01,
    ];
    request.extend_from_slice(token);
    request.extend_from_slice(b"\xB3GSI");
    link.send(&request)?;
    let mut stream = Vec::new();
    for _ in 0..20 {
        link.pause(30)?;
        let report = link.get_input(0x07)?;
        let Some(valid) = byte(&report, 1).filter(|count| *count > 0) else {
            continue;
        };
        let end = (3 + usize::from(valid)).min(report.len());
        stream.extend_from_slice(report.get(3..end).unwrap_or_default());
        if let Some(state) = coap_level(&stream, token) {
            return Ok(state);
        }
    }
    Ok(State::Away)
}

/// 在位元組流中找出帶著自己記號的 `CoAP` 回覆。
fn coap_level(stream: &[u8], token: &[u8]) -> Option<State> {
    let body = 4 + token.len();
    let mut at = 0;
    while let Some([0x05, kind, low, high, tail @ ..]) = stream.get(at..) {
        let length = usize::from(u16::from_le_bytes([*low, *high]));
        let content = tail.get(..length)?;
        at += 4 + length;
        let ([0x02, 0x99, message @ ..], 0x5B | 0x5D) = (content, kind) else {
            continue;
        };
        if usize::from(byte(message, 0)? & 0xCF) != 0x40 + token.len()
            || !matches!(byte(message, 1)?, 0x40..=0x5F)
            || message.get(4..body)? != token
        {
            continue;
        }
        let options = message.get(body..)?;
        let start = options.iter().position(|b| *b == 0xFF)? + 1;
        return Some(kvp_level(&String::from_utf8_lossy(options.get(start..)?)));
    }
    None
}

/// `{"KVP":{"240":"85","250":"1"}}`：240 為電量，250 為充電。
fn kvp_level(text: &str) -> State {
    let object = text
        .split_once("\"KVP\"")
        .and_then(|(_, rest)| rest.split_once('{'))
        .and_then(|(_, rest)| rest.split_once('}'))
        .map(|(inside, _)| inside);
    let Some(object) = object else {
        return State::Unfit;
    };
    let value = |name: &str| {
        object.split(',').find_map(|pair| {
            let (key, value) = pair.split_once(':')?;
            let clean = |part: &str| part.trim().trim_matches('"').to_string();
            (clean(key) == name).then(|| clean(value).parse::<u8>().ok())?
        })
    };
    let charging = value("250").filter(|v| *v <= 1).map(|v| v == 1);
    match value("240").filter(|percent| *percent <= 100) {
        Some(percent) => known(percent, charging),
        None => State::of(Reading::unknown_level(charging)),
    }
}

fn ikf_pro_2(link: &mut dyn Link) -> LinkResult<Option<State>> {
    link.send(&[
        0x02, 0x55, 0x80, 0x00, 0x06, 0x00, 0xFF, 0x00, 0x02, 0xFA, 0x0C, 0xAA,
    ])?;
    for _ in 0..4 {
        link.pause(50)?;
        if let Some(state) = ikf_reply(&link.get_feature(0x03)?) {
            return Ok(Some(state));
        }
    }
    Ok(None)
}

fn ikf_reply(r: &[u8]) -> Option<State> {
    let (length, count) = (usize::from(word_le(r, 4)?), usize::from(byte(r, 8)?));
    if !r.starts_with(&[0x03, 0x55, 0x80, 0x00])
        || byte(r, 6)? != 0xFF
        || length != count + 4
        || byte(r, 5 + length)? != 0xAA
    {
        return None;
    }
    match *r.get(9..9 + count)? {
        [0xFA, 0x0C, percent, ..] | [0x0C, percent, ..] => Some(known(percent, None)),
        _ => None,
    }
}

fn alienware(link: &mut dyn Link) -> LinkResult<State> {
    for _ in 0..3 {
        link.send(&[0x06, 0xC0, 0x0A])?;
        link.pause(50)?;
        if let Some(state) = alienware_reply(&link.get_input(0x07)?) {
            return Ok(state);
        }
    }
    Ok(State::Silent)
}

fn alienware_reply(r: &[u8]) -> Option<State> {
    if !r.starts_with(&[0x07, 0xC0, 0x0A, 0x09]) || xor(r.get(3..13)?) != byte(r, 13)? {
        return None;
    }
    let charging = Some(byte(r, 7)? == 1);
    // 第 8 個位元組為 1 時電量在別處，規格標為未測試，視為未知
    Some(if byte(r, 8)? == 0 {
        known(byte(r, 6)?, charging)
    } else {
        State::of(Reading::unknown_level(charging))
    })
}

fn plain_55(r: &[u8], states: States) -> Option<State> {
    if r.starts_with(&[0x55, 0x0A]) {
        return Some(State::Away);
    }
    let [0x55, 0x65, percent, state, ..] = *r else {
        return None;
    };
    Some(match (states, state) {
        // 查詢原樣返回，不是答案
        (_, 0) if percent <= 1 => return None,
        // 意義因韌體而異：有的代表放電
        (States::Usual, 0) => known(percent, None),
        (_, 2) => known(percent, Some(false)),
        (States::Usual, 3 | 4) | (States::Aula, 0) => known(percent, Some(true)),
        (States::Usual, 0x0A | 0x1A) => State::Away,
        (States::Xiberia, 0) => State::of(Reading::unknown_level(Some(true))),
        _ => return None,
    })
}

fn aula_g9(r: &[u8]) -> Option<State> {
    if !r.starts_with(&[0xAB, 0x47, 0x4D]) {
        return None;
    }
    let charging = match byte(r, 8)? {
        1 | 3 => Some(true),
        2 => Some(false),
        _ => None,
    };
    Some(known(byte(r, 6)?, charging))
}

fn dareu(r: &[u8]) -> Option<State> {
    let [0x02, 0x12, 0x01, 0x00, percent, ..] = *r else {
        return None;
    };
    Some(match percent {
        0xBC => State::of(Reading::unknown_level(Some(true))),
        0 | 0xFF => State::Silent,
        _ => known(percent, None),
    })
}

fn edifier_request(what: u8) -> [u8; 7] {
    let mut request = [0x2E, 0xAA, 0xEC, what, 0x00, 0x00, 0x00];
    request[6] = sum(&request[1..6]);
    request
}

fn edifier_data(r: &[u8], what: u8) -> Option<Vec<u8>> {
    if r.get(..4)? != [0x2F, 0xBB, 0xEC, what] {
        return None;
    }
    let end = 6 + usize::from(word_be(r, 4)?);
    (sum(r.get(1..end)?) == byte(r, end)?).then(|| r.get(6..end).map(<[u8]>::to_vec))?
}

fn edifier(link: &mut dyn Link) -> LinkResult<State> {
    let coding = ask(link, &edifier_request(0x65), WINDOW_MS, |r| {
        edifier_data(r, 0x65).and_then(|data| byte(&data, 1))
    })?;
    let decode = |value: u8| match coding {
        Some(0x00) => Some(value),
        Some(0x10) => Some(value ^ 0xA5),
        Some(0x30) => Some(!value),
        _ => None,
    };
    let data = ask(link, &edifier_request(0xD0), WINDOW_MS, |r| {
        edifier_data(r, 0xD0)
    })?;
    let percent = data.and_then(|d| byte(&d, 0)).and_then(decode);
    Ok(percent.map_or(State::Silent, |p| known(p, None)))
}

fn epos_request(by: By) -> [u8; 17] {
    let target = if by == By::Cable { 0x01 } else { 0x05 };
    [
        0x01, 0xEB, 0xFE, 0x01, 0x00, 0x04, 0x00, target, 0x00, 0x04, 0x00, 0xA5, 0x00, 0x12, 0x00,
        0x03, 0x00,
    ]
}

fn epos(r: &[u8]) -> Option<State> {
    if r.get(..5)? != [0x01, 0xEB, 0xFE, 0x01, 0x00] {
        return None;
    }
    match word_le(r, 7)? {
        // 接收器自己回答，耳機沒有開機
        0x01 => return Some(State::Away),
        0x04 | 0x00 => {}
        _ => return None,
    }
    if word_le(r, 9)? < 6 || r.get(13..17)? != [0x12, 0x00, 0x03, 0x00] {
        return None;
    }
    Some(known(byte(r, 17)?, None))
}

fn hecate_reply(r: &[u8], id: u8, what: u8, form: Hecate) -> Option<State> {
    if r.get(..3)? != [id, 0x35, 0xBB] || byte(r, 4)? != what {
        return None;
    }
    let length = byte(r, 3)?;
    if length < 3 {
        return None;
    }
    let (a, b) = (byte(r, 5)?, byte(r, 6)?);
    let c = (length >= 4).then(|| byte(r, 7)).flatten();
    let charging = |v: u8| Some(matches!(v, 1 | 2));
    Some(match form {
        Hecate::Single if what == 0x01 => known(a, charging(b)),
        // 充電線的形式沒有「在線」旗標
        Hecate::Single if id == 0xD0 && a == 0 => State::Away,
        Hecate::Single => known(b, c.and_then(charging)),
        Hecate::G5Max => match a & 0x03 {
            0 => State::Away,
            2 => flagged(c?),
            _ => flagged(b),
        },
        Hecate::Buds => {
            let bud = |present: bool, value: u8| {
                let level = if present { value & 0x7F } else { 0xFF };
                part(Bud, level, present.then_some(value & 0x80 != 0))
            };
            if a & 0x03 == 0 {
                State::Away
            } else {
                State::of(Reading::from_parts(vec![
                    bud(a & 1 != 0, b),
                    bud(a & 2 != 0, c?),
                ]))
            }
        }
    })
}

fn hecate(link: &mut dyn Link, id: u8, form: Hecate) -> LinkResult<State> {
    for what in [0x00, 0x01] {
        let reply = ask(link, &[id, 0x35, 0xBB, 0x01, what], WINDOW_MS, |r| {
            hecate_reply(r, id, what, form)
        })?;
        if let Some(state) = reply {
            return Ok(state);
        }
        // 第二種問法只有單一電池的回覆格式
        if form != Hecate::Single {
            break;
        }
    }
    Ok(State::Silent)
}

fn jabra(r: &[u8], number: u8) -> Option<State> {
    if byte(r, 0)? != 0x05 || byte(r, 1)? != 0x00 || byte(r, 3)? != number {
        return None;
    }
    if byte(r, 5)? == 0xFE {
        return Some(match byte(r, 6)? {
            0xF3..=0xF5 => State::Away,
            _ => State::Silent,
        });
    }
    if byte(r, 4)? & 0xC0 != 0xC0 || r.get(5..7)? != [0x12, 0x02] {
        return None;
    }
    Some(known(byte(r, 8)?, Some(byte(r, 7)? & 0x41 != 0)))
}

fn mchose(r: &[u8]) -> Option<State> {
    let r = if r.starts_with(&[0xAA, 0x01]) {
        r
    } else {
        r.get(1..).filter(|rest| rest.starts_with(&[0xAA, 0x01]))?
    };
    if !matches!(byte(r, 5)?, 0x01 | 0x04) || !matches!(byte(r, 6)?, 0x0B | 0x22) {
        return None;
    }
    let level = byte(r, 8)?;
    Some(if byte(r, 7)? == 1 {
        flagged(level)
    } else {
        State::Away
    })
}

fn moondrop(link: &mut dyn Link) -> LinkResult<State> {
    // 第 1 個位元組的 80 是讀取；01 是寫入，不得使用
    let linked = ask(link, &[0x4B, 0x80, 0x31], WINDOW_MS, |r| {
        r.starts_with(&[0x4B, 0x80, 0x31, 0x01])
            .then(|| byte(r, 4))?
    })?;
    match linked {
        Some(1) => {}
        Some(_) => return Ok(State::Away),
        None => return Ok(State::Silent),
    }
    link.pause(50)?;
    let percent = ask(link, &[0x4B, 0x80, 0x27], WINDOW_MS, |r| {
        r.starts_with(&[0x4B, 0x80, 0x27, 0x06])
            .then(|| byte(r, 9))?
    })?;
    Ok(percent.map_or(State::Silent, |p| known(p, None)))
}

fn roccat(r: &[u8]) -> Option<State> {
    if !r.starts_with(&[0x8A, 0x83, 0x06]) {
        return None;
    }
    // 放上充電座時電壓會跳動，不顯示電量
    if byte(r, 10)? == 1 {
        return Some(State::of(Reading::unknown_level(Some(true))));
    }
    let millivolts = word_le(r, 6).filter(|mv| *mv != 0)?;
    Some(State::of(cell_level(millivolts).charging(Some(false))))
}

fn roseselsa(r: &[u8], number: u8) -> Option<State> {
    if r.get(..4)? != [0xDD, number, 0x04, 0x0C] || sum(r.get(..7)?) != byte(r, 7)? {
        return None;
    }
    let one = |kind, at| Some(part(kind, byte(r, at)? & 0x7F, None));
    Some(State::of(Reading::from_parts(vec![
        one(Left, 4)?,
        one(Right, 5)?,
        one(Case, 6)?,
    ])))
}

fn siren(r: &[u8]) -> Option<State> {
    let r = r.strip_prefix(&[0x02]).unwrap_or(r);
    if !r.starts_with(&[0x0B, 0x01]) {
        return None;
    }
    Some(match byte(r, 3)? {
        step @ 0..=9 => State::of(Reading::percent((step + 1) * 10).estimated()),
        0xFF => State::of(Reading::unknown_level(Some(true))),
        _ => State::Silent,
    })
}

fn xiberia(r: &[u8]) -> Option<State> {
    if !r.starts_with(&[0x55, 0x10, 0x01]) {
        return None;
    }
    let percent = byte(r, 7)? & 0x7F;
    Some(match byte(r, 4)? {
        0 => State::Away,
        1 | 2 => known(percent, None),
        _ => State::Silent,
    })
}

fn zhuaudio(r: &[u8]) -> Option<State> {
    let matches =
        r.get(..7)? == [0xCE, 0xEA, 0x80, 0x00, 0x08, 0x00, 0xFF] && r.get(8..10)? == [0x04, 0x07];
    matches.then(|| byte(r, 10).map(flagged))?
}

pub fn entries() -> Vec<Entry> {
    const LEN: Option<(u16, u16)> = Some((64, 64));
    let new = |ids, brand, name, style, spot| {
        Entry::new(
            ids,
            (brand, name),
            Headset,
            Protocol::Headset(style),
            Place::One(spot),
        )
    };
    let relay = |spot: Spot| spot.out(0x06, Some((62, 62))).answer(0x07, Some((62, 62)));
    let ff13 = |number| relay(Spot::exact(0xFF13, 0x0001).mi(number));
    let mut all = Vec::new();
    for (product, name, number) in [
        (0x4B18, "Maxwell", 0),
        (0x4B19, "Maxwell", 0),
        (0x4B1E, "Maxwell", 0),
        (0x4B28, "Maxwell 2", 5),
        (0x4B29, "Maxwell 2", 5),
        (0x4BA9, "Maxwell 2", 5),
    ] {
        let ids = (0x3329, product);
        all.push(new(ids, "Audeze", name, Style::Airoha, ff13(number)));
    }
    let skullcandy = relay(Spot::page(0xFF13));
    all.extend([
        new(
            (0x3329, 0x4B1A),
            "Audeze",
            "Maxwell",
            Style::Airoha,
            ff13(0),
        )
        .observed(),
        new((0x0ECB, 0x20D9), "AKG", "N9 Hybrid", Style::Airoha, ff13(3)).observed(),
        new(
            (0x34F0, 0x5310),
            "Skullcandy",
            "PLYR 720",
            Style::Airoha,
            skullcandy,
        )
        .observed(),
        new(
            (0x34F0, 0x3210),
            "Skullcandy",
            "PLYR",
            Style::Airoha,
            skullcandy,
        )
        .observed(),
        new(
            (0x413C, 0xA515),
            "Alienware",
            "AW920H",
            Style::Alienware,
            ff13(5),
        )
        .observed(),
    ]);

    let turtle = ff13(3);
    let ikf = Spot::page(0xFF00)
        .over(crate::interface::Bus::Usb)
        .out(0x02, Some((64, 128)))
        .feat(0x03, Some((12, 128)));
    let stealth = Style::TurtleBeach;
    all.extend([
        new(
            (0x10F5, 0x224C),
            "Turtle Beach",
            "Stealth 600 Gen 3",
            stealth,
            turtle,
        )
        .observed()
        .untested(),
        new((0x38B1, 0x3419), "iKF", "V11 Pro 2.0", Style::IkfPro2, ikf)
            .observed()
            .untested(),
    ]);

    let (usual, id55) = (
        Style::Plain55(States::Usual),
        Spot::exact(0xFF90, 0x0001).both(0x55, None),
    );
    let vague55 = Spot::vendor().both(0x55, LEN);
    all.extend([
        new(
            (0x3142, 0x00C3),
            "FIFINE",
            "HT6 Wireless",
            usual,
            id55.mi(0),
        ),
        new((0x291D, 0x385D), "MCHOSE", "V9", usual, id55),
        new((0x3837, 0x6045), "MCHOSE", "X9", usual, id55.mi(0)),
        new((0x3837, 0x600A), "MCHOSE", "V9 Turbo+", usual, id55).observed(),
        new((0x38B1, 0x3412), "iKF", "King G", usual, vague55)
            .observed()
            // 同時有另一種格式的集合時分不出來
            .unless(Spot::exact(0xFF00, 0x0001).out(0x02, LEN).answer(0x03, LEN)),
        new(
            (0x38A6, 0x0001),
            "AULA",
            "A7Pro",
            Style::Plain55(States::Aula),
            id55.mi(0),
        )
        .observed()
        .text(Text::Product("AULA-A7Pro")),
        new(
            (0x36F9, 0xC001),
            "XIBERIA",
            "K03S 7.1",
            Style::Plain55(States::Xiberia),
            id55.mi(0),
        )
        .observed()
        .text(Text::Product("XIBERIA K03S Wireless 7.1")),
        new(
            (0x36F9, 0xF016),
            "XIBERIA",
            "K03S",
            Style::Xiberia,
            id55.mi(0),
        )
        .observed()
        .text(Text::Product("XIBERIA K03S")),
        new(
            (0x10D6, 0x4801),
            "XIBERIA",
            "K03S",
            Style::Xiberia,
            id55.mi(0),
        )
        .observed(),
        new((0x39A5, 0x3D21), "Misiom", "Aries Pro", Style::Misiom, id55)
            .observed()
            .untested(),
        new((0x3837, 0x6013), "MCHOSE", "R9", Style::McHose55aa, vague55)
            .observed()
            .untested(),
        new(
            (0x3837, 0x6011),
            "MCHOSE",
            "V9 Pro 2",
            Style::McHose55aa,
            vague55,
        )
        .observed()
        .untested(),
        new(
            (0x38A6, 0x0030),
            "AULA",
            "G9",
            Style::AulaG9,
            Spot::page(0xFFAB).mi(3).answer(0xAB, None),
        )
        .observed(),
        new(
            (0x260D, 0x2038),
            "DAREU",
            "A3",
            Style::DareuA3,
            Spot::exact(0x008C, 0x0001).mi(3).both(0x02, None),
        )
        .observed()
        .text(Text::Product("DAREU-A3")),
    ]);

    let edifier = Spot::exact(0xFF14, 0x0001)
        .out(0x2E, None)
        .answer(0x2F, None);
    let evo = |product, name| {
        new((0x2D99, product), "EDIFIER", name, Style::Edifier, edifier)
            .observed()
            .untested()
    };
    let epos = |product, by| {
        let spot = Spot::exact(0xFFFF, 0x0001).mi(3).both(0x01, None);
        new(
            (0x1395, product),
            "EPOS",
            "H3PRO Hybrid",
            Style::Epos { by },
            spot,
        )
    };
    all.extend([
        evo(0xE057, "Evo Space"),
        evo(0xE049, "Halo Space"),
        evo(0xE048, "Halo Space").cable(),
        epos(0x0303, By::Radio),
        epos(0x0101, By::Cable).cable(),
    ]);

    let hecate = |product, name, form, id| {
        let spot = Spot::exact(0xFF02, 0x0002).both(id, None);
        let style = Style::Hecate { id, form };
        new((0x35BB, product), "HECATE", name, style, spot).observed()
    };
    for (name, radio, cable) in [
        ("G2 MAX", 0xA239, 0xA238),
        ("G3 MAX", 0xA226, 0xA225),
        ("G3 MAX", 0xA22B, 0xA22A),
        ("G3 Wireless", 0xA220, 0xA21F),
        ("G4 MAX", 0xA22D, 0xA22C),
        ("G5 MAX V2", 0xA23F, 0xA23E),
        ("G5 MAX", 0xA228, 0xA229),
        ("V3 MAX", 0xA235, 0xA234),
        ("V5 MAX", 0xA233, 0xA232),
    ] {
        all.push(hecate(radio, name, Hecate::Single, 0xD0));
        all.push(hecate(cable, name, Hecate::Single, 0xE0).cable());
    }
    all.extend([
        hecate(0xA00B, "G5 MAX", Hecate::G5Max, 0xD0).untested(),
        hecate(0xA211, "G5 MAX", Hecate::Single, 0xE0).cable(),
        hecate(0xA217, "GX03 ULTRA", Hecate::Buds, 0xD0),
        hecate(0xA221, "GX05 Master", Hecate::Buds, 0xD0),
    ]);

    let jabra = |product, name, target, usage| {
        let spot = Spot::exact(0xFF00, usage).mi(3).both(0x05, None);
        new(
            (0x0B0E, product),
            "Jabra",
            name,
            Style::Jabra { target },
            spot,
        )
    };
    for product in [0x2517, 0x2518, 0x2519] {
        all.push(jabra(product, "Evolve2 65 Flex", 0x08, 0x0001).cable());
    }
    for product in [0x24C7, 0x24C8, 0x24C9, 0x24CA] {
        all.push(jabra(product, "Link 380 耳機", 0x04, 0x0001));
    }
    all.push(jabra(0x24E9, "Link 380 耳機", 0x04, 0x0001).observed());
    for product in [0x2E50, 0x2E51, 0x2E56, 0x2E57] {
        all.push(jabra(product, "Link 390 耳機", 0x04, 0x0005));
    }

    let quantum = |product, name| {
        let spot = Spot::page(0xFF13).feat(0x68, None).feat_too(0x49);
        new((0x0ECB, product), "JBL", name, Style::JblQuantum, spot).observed()
    };
    let siren = |product| {
        let spot = Spot::vendor().mi(3).out(0x02, LEN);
        new((0x391D, product), "VGN", "Siren V2", Style::VgnSiren, spot).observed()
    };
    all.extend([
        quantum(0x2069, "Quantum 810"),
        quantum(0x2088, "Quantum 910"),
        new(
            (0x17EF, 0xA07D),
            "Lenovo",
            "Wireless VoIP 耳機",
            Style::LenovoVoip,
            Spot::exact(0xFF07, 0x0222)
                .mi(3)
                .feat(0x24, Some((61, 61)))
                .answer(0x27, None),
        )
        // 這個報告的其他數值會改變設定
        .untested(),
        new(
            (0x35D8, 0x0133),
            "MOONDROP",
            "GM01 Pro",
            Style::Moondrop,
            Spot::exact(0x000C, 0x0001).mi(3).both(0x4B, None),
        ),
        new(
            (0x1E7D, 0x3A3F),
            "ROCCAT",
            "Syn Max Air",
            Style::Roccat,
            Spot::exact(0xFF00, 0x0001).mi(0).both(0x00, Some((65, 65))),
        )
        .observed(),
        new(
            (0x38FF, 0x0001),
            "ROSESELSA",
            "First Angel",
            Style::Roseselsa,
            Spot::exact(0xFF66, 0x0001)
                .mi(3)
                .out(0xFF, None)
                .answer(0xDD, None),
        )
        .observed()
        .text(Text::Product("ROSE FIRST ANGEL")),
        siren(0x0003),
        siren(0x0006),
        siren(0x0010),
        siren(0x0005).cable(),
        new(
            (0x3654, 0x5055),
            "ZhuAudio",
            "ZG4",
            Style::ZhuAudio,
            Spot::exact(0xFF05, 0x0001)
                .mi(4)
                .out(0xCD, None)
                .answer(0xCE, None),
        )
        .observed()
        .text(Text::Product("ZhuAudio ZG4")),
    ]);
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    fn full(bytes: &[u8]) -> Vec<u8> {
        padded(bytes, 64)
    }

    fn level(percent: u8, charging: Option<bool>) -> Option<State> {
        Some(State::Level(Reading::percent(percent).charging(charging)))
    }

    const AIROHA: [u8; 10] = [0x06, 0x07, 0x80, 0x05, 0x5A, 0x03, 0x00, 0xD6, 0x0C, 0x00];

    #[test]
    fn airoha_joins_split_frames_and_ignores_stale_bytes() {
        // 規格範例，前面夾一份個數為 0 的舊資料
        let mut link = Script::new()
            .expect(&AIROHA, &[])
            .fetch(7, &full(&[7, 0, 0x80, 5, 0x5D, 5, 0, 0xD6, 0x0C, 0, 0, 99]))
            .fetch(
                7,
                &full(&[7, 9, 0x80, 5, 0x5D, 5, 0, 0xD6, 0x0C, 0, 0, 0x4B]),
            );
        assert_eq!(only(read_as(0x3329, 0x4B18, &mut link)).percent, Some(75));
        link.finished();
        // 確認與結果擠在一起，結果又分成兩份
        let mut link = Script::new()
            .expect(&AIROHA, &[])
            .fetch(
                7,
                &full(&[7, 11, 0x80, 5, 0x5B, 3, 0, 0xD6, 0x0C, 0, 5, 0x5D, 5, 0]),
            )
            .fetch(7, &full(&[7, 5, 0x80, 0xD6, 0x0C, 0, 0, 0x32]));
        assert_eq!(only(read_as(0x3329, 0x4B18, &mut link)).percent, Some(50));
    }

    #[test]
    fn airoha_refusals_and_noise() {
        assert!(matches!(
            airoha_stream(&[5, 0x5B, 3, 0, 0xD6, 0x0C, 1]),
            Stream::Refused
        ));
        for noise in [
            &[][..],
            &[5],
            &[5, 0x5D, 0xFF, 0xFF, 1],
            &[1, 2, 3, 4, 5, 6],
        ] {
            assert!(matches!(airoha_stream(noise), Stream::Incomplete));
        }
    }

    #[test]
    fn alienware_example() {
        let reply = [0x07, 0xC0, 0x0A, 0x09, 0, 0, 0x4B, 1, 0, 0, 0, 0, 0, 0x43];
        assert_eq!(alienware_reply(&reply), level(75, Some(true)));
        let mut broken = reply;
        broken[6] = 0x4C;
        assert_eq!(alienware_reply(&broken), None);
        assert_eq!(alienware_reply(&reply[..13]), None);
    }

    #[test]
    fn plain_55_products() {
        let mut link = Script::new().expect(
            &[0x55, 0x65, 0x01],
            // 原樣返回的查詢不是答案
            &[&full(&[0x55, 0x65, 0x01]), &full(&[0x55, 0x65, 0x50, 0x03])],
        );
        let reading = only(read_as(0x3142, 0x00C3, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(80), Some(true)));
        assert_eq!(
            plain_55(&[0x55, 0x65, 0x41, 2], States::Aula),
            level(65, Some(false))
        );
        assert_eq!(
            plain_55(&[0x55, 0x65, 0x50, 0x1A], States::Usual),
            Some(State::Away)
        );
        assert_eq!(plain_55(&[0x55, 0x65, 1, 0], States::Xiberia), None);
        assert_eq!(
            plain_55(&[0x55, 0x65, 60, 0], States::Xiberia),
            Some(State::Level(Reading::unknown_level(Some(true))))
        );
        assert_eq!(plain_55(&[0x55, 0x65], States::Usual), None);
    }

    #[test]
    fn aula_g9_only_listens() {
        let mut link = Script::new().arriving(&[0xAB, 0x47, 0x4D, 0, 0, 0, 0x46, 0, 2]);
        let reading = only(read_as(0x38A6, 0x0030, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(70), Some(false)));
        assert_eq!(link.sent().len(), 0);
        let mut off = Script::new();
        assert_eq!(state(read_as(0x38A6, 0x0030, &mut off)), State::Away);
    }

    #[test]
    fn dareu_example() {
        assert_eq!(dareu(&[2, 0x12, 1, 0, 0x37]), level(55, None));
        assert_eq!(dareu(&[2, 0x12, 1, 0, 0xFF]), Some(State::Silent));
        assert_eq!(dareu(&[2, 0x12, 1]), None);
    }

    #[test]
    fn edifier_example() {
        assert_eq!(edifier_request(0x65)[6], 0xFB);
        assert_eq!(edifier_request(0xD0), [0x2E, 0xAA, 0xEC, 0xD0, 0, 0, 0x66]);
        let reply = [0x2F, 0xBB, 0xEC, 0xD0, 0, 1, 0x4B, 0xC3];
        assert_eq!(edifier_data(&reply, 0xD0), Some(vec![0x4B]));
        let mut broken = reply;
        broken[5] = 200;
        assert_eq!(edifier_data(&broken, 0xD0), None);
        // 不知道編碼方式就不解讀
        let mut link = Script::new()
            .expect(&edifier_request(0x65), &[])
            .expect(&edifier_request(0xD0), &[&reply]);
        assert_eq!(state(read_as(0x2D99, 0xE057, &mut link)), State::Silent);
    }

    #[test]
    fn epos_example() {
        let crc = [0x12u8, 0x00, 0x03, 0x00].iter().fold(0xFFu8, |crc, b| {
            (0..8).fold(crc ^ b, |c, _| {
                if c & 0x80 == 0 {
                    c << 1
                } else {
                    (c << 1) ^ 0x07
                }
            })
        });
        let request = epos_request(By::Radio);
        assert_eq!(request[11], crc);
        let mut reply = request.to_vec();
        reply[7] = 0x04;
        reply[9] = 0x06;
        reply.extend([0x50, 0x00]);
        let mut link = Script::new().expect(&request, &[&padded(&reply, 107)]);
        let reading = only(read_as(0x1395, 0x0303, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(80), None));
        reply[7] = 0x01;
        assert_eq!(epos(&reply), Some(State::Away));
        assert_eq!(epos(&reply[..8]), None);
    }

    #[test]
    fn hecate_example() {
        let mut link = Script::new().expect(
            &[0xD0, 0x35, 0xBB, 1, 0],
            &[&full(&[0xD0, 0x35, 0xBB, 4, 0, 1, 0x55, 0])],
        );
        let reading = only(read_as(0x35BB, 0xA239, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(85), Some(false)));
        let single = Hecate::Single;
        assert_eq!(
            hecate_reply(&[0xD0, 0x35, 0xBB, 4, 0, 0, 0x55, 0], 0xD0, 0, single),
            Some(State::Away)
        );
        assert_eq!(
            hecate_reply(&[0xE0, 0x35, 0xBB, 3, 0, 0, 0x55, 9], 0xE0, 0, single),
            level(85, None)
        );
        assert_eq!(
            hecate_reply(&[0xD0, 0x35, 0xBB, 2, 0, 1, 0x55, 0], 0xD0, 0, single),
            None
        );
        let buds = hecate_reply(
            &[0xD0, 0x35, 0xBB, 4, 0, 3, 0x32, 0xBC],
            0xD0,
            0,
            Hecate::Buds,
        );
        assert!(
            matches!(buds, Some(State::Level(r)) if r.percent == Some(50) && r.parts.len() == 2)
        );
    }

    #[test]
    fn every_hecate_request_avoids_the_lighting_reports() {
        for entry in entries().iter().filter(|e| e.vendor == 0x35BB) {
            let Protocol::Headset(Style::Hecate { id, .. }) = entry.protocol else {
                unreachable!()
            };
            assert!(matches!(id, 0xD0 | 0xE0));
        }
    }

    #[test]
    fn jabra_example_and_refusals() {
        let reply = [0x05, 0, 4, 1, 0xC8, 0x12, 2, 1, 0x4B];
        assert_eq!(jabra(&reply, 1), level(75, Some(true)));
        assert_eq!(jabra(&reply, 2), None);
        assert_eq!(jabra(&[5, 0, 4, 1, 0xC2, 0xFE, 0xF3], 1), Some(State::Away));
        assert_eq!(jabra(&[5, 0, 4, 1, 0xC8, 0x12], 1), None);
    }

    #[test]
    fn jbl_reads_two_feature_reports_and_writes_nothing() {
        let mut link = Script::new()
            .fetch(0x68, &[0x68, 1])
            .fetch(0x49, &[0x49, 0x41]);
        assert_eq!(only(read_as(0x0ECB, 0x2069, &mut link)).percent, Some(65));
        assert_eq!(link.sent().len(), 0);
    }

    #[test]
    fn lenovo_sends_exactly_the_status_request_and_is_off_by_default() {
        let reply = [0x27, 1, 0, 0, 0, 0, 0, 0x5A];
        let mut link = Script::new().expect_feature(&[0x24, 0x01]).arriving(&reply);
        assert_eq!(only(read_as(0x17EF, 0xA07D, &mut link)).percent, Some(90));
        let entry = crate::testing::entry(0x17EF, 0xA07D, 0);
        assert!(entry.needs_opt_in());
    }

    #[test]
    fn remaining_worked_examples() {
        assert_eq!(
            mchose(&[0xAA, 1, 0, 4, 0, 1, 0x0B, 1, 0xD0]),
            level(80, Some(true))
        );
        assert_eq!(
            mchose(&[0x55, 0xAA, 1, 0, 4, 0, 1, 0x0B, 0, 0xD0]),
            Some(State::Away)
        );
        assert_eq!(
            roccat(&[0x8A, 0x83, 6, 0, 0, 0, 0x64, 0x0F, 0, 0, 0]),
            Some(State::Level(
                Reading::percent(70).estimated().charging(Some(false))
            ))
        );
        let rose = [0xDD, 1, 4, 0x0C, 0xD0, 0xCB, 0x64, 0xED, 0xAA];
        let Some(State::Level(buds)) = roseselsa(&rose, 1) else {
            unreachable!()
        };
        assert_eq!((buds.percent, buds.charging), (Some(75), None));
        assert_eq!(buds.parts[2], part(Case, 100, None));
        assert_eq!(roseselsa(&rose, 2), None);
        let seventy = Some(State::Level(Reading::percent(70).estimated()));
        assert_eq!(siren(&[0x0B, 1, 0, 6]), seventy);
        assert_eq!(siren(&[0x02, 0x0B, 1, 0, 6]), seventy);
        assert_eq!(xiberia(&[0x55, 0x10, 1, 0, 1, 0, 0, 0x50]), level(80, None));
        assert_eq!(
            zhuaudio(&[0xCE, 0xEA, 0x80, 0, 8, 0, 0xFF, 1, 4, 7, 0xCB]),
            level(75, Some(true))
        );
    }

    #[test]
    fn moondrop_and_misiom_conversations() {
        let mut link = Script::new()
            .expect(&[0x4B, 0x80, 0x31], &[&full(&[0x4B, 0x80, 0x31, 1, 1])])
            .expect(
                &[0x4B, 0x80, 0x27],
                &[&full(&[0x4B, 0x80, 0x27, 6, 0, 0, 0, 0, 0, 0x46])],
            );
        assert_eq!(only(read_as(0x35D8, 0x0133, &mut link)).percent, Some(70));
        let mut link = Script::new().expect(
            &[0x55, 0x70],
            &[&full(&[0x55, 0x70, 0]), &full(&[0x55, 0x70, 0x58])],
        );
        assert_eq!(only(read_as(0x39A5, 0x3D21, &mut link)).percent, Some(88));
    }

    #[test]
    fn short_replies_never_become_values() {
        for len in 0..5 {
            let zeros = vec![0; len];
            assert_eq!(epos(&zeros), None);
            assert_eq!(roccat(&zeros), None);
            assert_eq!(siren(&zeros), None);
            assert_eq!(xiberia(&zeros), None);
            assert_eq!(zhuaudio(&zeros), None);
            assert_eq!(mchose(&zeros), None);
            assert_eq!(aula_g9(&zeros), None);
        }
    }

    /// 規格範例：85% 充電，回覆分成兩份送達。
    #[test]
    fn turtle_beach_reads_json_over_coap() {
        let json = br#"{"KVP":{"240":"85","250":"1"},"OR":"GSI"}"#;
        let mut body = vec![0x02, 0x99, 0x64, 0x45, 0x00, 0x01];
        body.extend_from_slice(b"DKit");
        body.push(0xFF);
        body.extend_from_slice(json);
        let mut stream = vec![0x05, 0x5D, u8::try_from(body.len()).unwrap(), 0x00];
        stream.extend_from_slice(&body);
        let part = |bytes: &[u8]| {
            let mut r = vec![0x07, u8::try_from(bytes.len()).unwrap(), 0x00];
            r.extend_from_slice(bytes);
            padded(&r, 62)
        };
        let mut request = vec![6, 0x12, 0, 5, 0x5A, 0x0E, 0, 2, 0x99, 0x44, 1, 0, 1];
        request.extend_from_slice(b"DKit\xB3GSI");
        let mut link = Script::new()
            .expect(&request, &[])
            .fetch(0x07, &part(&stream[..30]))
            .fetch(0x07, &part(&[]))
            .fetch(0x07, &part(&stream[30..]));
        let reading = only(read_as(0x10F5, 0x224C, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(85), Some(true)));
        // 別人的記號與不完整的文字
        stream[12] ^= 1;
        assert_eq!(coap_level(&stream, b"DKit"), None);
        assert_eq!(kvp_level("{}"), State::Unfit);
        assert_eq!(kvp_level(r#"{"KVP":{"240":130}}"#), State::Silent);
        assert_eq!(kvp_level(r#"{"KVP":{"240":60}}"#), known(60, None));
    }

    /// 規格範例：60%；FA 可能省略。
    #[test]
    fn ikf_v11_pro_2() {
        let long = [3, 0x55, 0x80, 0, 7, 0, 0xFF, 0, 3, 0xFA, 0x0C, 0x3C, 0xAA];
        let short = [3, 0x55, 0x80, 0, 6, 0, 0xFF, 0, 2, 0x0C, 0x3C, 0xAA];
        for reply in [&long[..], &short[..]] {
            assert_eq!(ikf_reply(&padded(reply, 64)), Some(known(60, None)));
        }
        let mut bad = long;
        bad[12] = 0;
        assert_eq!(ikf_reply(&bad), None);
        assert_eq!(ikf_reply(&long[..9]), None);
    }
}
