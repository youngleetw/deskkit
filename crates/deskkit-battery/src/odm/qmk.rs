//! `FF60:0061` 鍵盤：WOB Rainy75 V2、WOB Zen65、PMO，以及 `MonsGeek` FUN60 Pro。
//!
//! 這個集合是所有 QMK 鍵盤的預設集合，因此只能問對照表中的產品。

use deskkit_common::WirelessDeviceKind::Keyboard;

use super::{Model, Style as Odm, Talk, level, models, seen};
use crate::link::{Link, LinkError, LinkResult, body, byte, drain, wait_for};
use crate::reading::State;
use crate::registry::{Entry, Place, Protocol, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// 自訂值「頻道 0、值 07」
    CustomValue,
    Rainy75V2,
    /// WOB Zen65、PMO
    Pmo,
    /// PMO Aurora80 接線：沒有先開始讀取階段就拒絕回答
    Aurora80,
    /// Aurora80 的 2.4G 接收器（韌體 1.07）：名稱寫明是哪一款鍵盤
    Aurora80Receiver,
    /// PMO 的 2.4G 接收器：使用者說明是 PMO 鍵盤之後才問
    PmoReceiver,
}

/// PMO 鍵盤接上充電線時的產品 ID（廠商 36B0）。
pub const PMO_CABLES: [u16; 4] = [0x3012, 0x3004, 0x302B, 0x3009];

/// `full` 為使用者另外同意的完整方式（先開啟讀取階段，讀完結束）。
pub fn read(style: Style, link: &mut dyn Link, full: bool) -> LinkResult<State> {
    let talk = |window| Talk {
        tries: 2,
        gap: 50,
        window,
    };
    let state = match style {
        Style::CustomValue => talk(2 * 150).ask(link, &[0x00, 0x08, 0x00, 0x07], |r| {
            match *body(r) {
                [0x08, 0x00, 0x07, percent, ..] => Some(level(percent, None)),
                // 裝置不支援這個值
                [0xFF, 0x00, 0x07, ..] => Some(State::Unfit),
                _ => None,
            }
        })?,
        Style::Rainy75V2 => {
            talk(4 * 200).ask(link, &[0x00, 0xBE, 0xBB, 0x04, 0xED], |r| rainy(body(r)))?
        }
        Style::Aurora80 => return open_if_refused(link, State::Silent),
        // 沒有回答時鍵盤多半睡著或不在 2.4G：不送「開始」，醒來之後再問
        Style::Aurora80Receiver => return open_if_refused(link, State::Away),
        Style::PmoReceiver if full => return open_if_refused(link, State::Away),
        Style::Pmo | Style::PmoReceiver => pmo(link)?,
    };
    Ok(state.unwrap_or(State::Silent))
}

/// 能送給 PMO 的全部報告。其他 `AA` 指令會改燈光或恢復原廠設定（`AA 31`），這裡沒有任何方法組得出來。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Frame {
    /// 開始讀取階段
    Open,
    /// 讀取電量
    Battery,
    /// 結束讀取階段；鍵盤可能在這時把尚未儲存的設定寫入
    Close,
}

impl Frame {
    const fn bytes(self) -> [u8; 6] {
        match self {
            Self::Open => [0x00, 0xAA, 0x10, 0x00, 0x00, 0x18],
            Self::Battery => [0x00, 0xAA, 0x30, 0x00, 0x00, 0x18],
            Self::Close => [0x00, 0xAA, 0x11, 0x00, 0x00, 0x18],
        }
    }

    /// 這份報告是不是這個要求的回答，不管同意或拒絕。
    fn is_answered_by(self, p: &[u8]) -> bool {
        p.starts_with(&self.bytes()[1..3])
    }
}

const ANSWER_MS: u64 = 4 * 200;
/// 收尾最多用這麼久，不受這部裝置剩下的時間影響。
const CLOSE_MS: u64 = 1_000;

/// 等電量的回答；不是 `55` 就是拒絕（已知的是 `0F`），附上內容。
fn battery(link: &mut dyn Link) -> LinkResult<Option<State>> {
    wait_for(link, ANSWER_MS, |r| {
        let p = body(r);
        if !Frame::Battery.is_answered_by(p) {
            return None;
        }
        if byte(p, 7)? != 0x55 {
            return p.first_chunk().copied().map(State::Refused);
        }
        // 下一個位元組是低電量旗標，不是充電狀態（Aurora80 韌體 1.16）
        Some(level(byte(p, 8)?, None))
    })
}

/// 只問電量。沒有回答時再問一次；被拒絕時不再送任何東西，等下一次排程。
fn pmo(link: &mut dyn Link) -> LinkResult<Option<State>> {
    for attempt in 0..2 {
        if attempt > 0 {
            link.pause(50)?;
        }
        drain(link)?;
        link.send(&Frame::Battery.bytes())?;
        if let Some(state) = battery(link)? {
            return Ok(Some(state));
        }
    }
    Ok(None)
}

/// 先只問電量，被拒絕（`0F`）才開始讀取階段；沒有回答時回傳 `unheard`，不再送別的。
///
/// 有回答代表讀取階段已經由別的程式（例如 PMO HUB）開著，不可以替它結束。
/// Aurora80 韌體 1.16：沒有開始就一律回答 `0F`；開始、讀取、結束都不寫入快閃記憶體，
/// 沒有送出結束時 5 秒後自動結束。
fn open_if_refused(link: &mut dyn Link, unheard: State) -> LinkResult<State> {
    match pmo(link)? {
        Some(State::Refused(reply)) if reply[7] == 0x0F => session(link),
        Some(state) => Ok(state),
        None => Ok(unheard),
    }
}

/// 完整方式：開始、讀取、結束。只要「開始」可能已經送出，「結束」就一定送出剛好一次。
fn session(link: &mut dyn Link) -> LinkResult<State> {
    // 程式正在結束或時間用完：還沒送出任何東西就停下
    link.pause(0)?;
    let opened = link.send(&Frame::Open.bytes());
    if opened == Err(LinkError::OutOfTime) {
        return Err(LinkError::OutOfTime);
    }
    let result = opened.and_then(|()| read_in_session(link));
    link.renew(CLOSE_MS);
    if link.send_last(&Frame::Close.bytes()).is_ok() {
        // 收走回答，不影響結果
        let _ = wait_for(link, 300, |r| {
            Frame::Close.is_answered_by(body(r)).then_some(())
        });
    }
    result
}

fn read_in_session(link: &mut dyn Link) -> LinkResult<State> {
    let answer = wait_for(link, ANSWER_MS, |r| {
        let p = body(r);
        let bytes: [u8; 12] = *p.first_chunk()?;
        let ours = Frame::Open.is_answered_by(p);
        ours.then_some((bytes, byte(p, 12)))
    })?;
    let Some((bytes, last)) = answer else {
        return Ok(State::Silent);
    };
    if bytes[7] != 0x55 {
        return Ok(State::Refused(bytes));
    }
    // 有些鍵盤會附上自己的廠商與產品 ID；沒有附上時無法核對
    let vendor = u16::from_le_bytes([bytes[9], bytes[10]]);
    let product = u16::from_le_bytes([bytes[11], last.unwrap_or(0)]);
    if vendor == 0x36B0 && !PMO_CABLES.contains(&product) {
        return Ok(State::Foreign);
    }
    link.send(&Frame::Battery.bytes())?;
    Ok(battery(link)?.unwrap_or(State::Silent))
}

fn rainy(p: &[u8]) -> Option<State> {
    // 接收器失去鍵盤
    if p.starts_with(&[0xBE, 0x65, 0x05, 0x00, 0xED]) {
        return Some(State::Away);
    }
    let end = match (p.starts_with(&[0xBE, 0xBB]), byte(p, 2)?) {
        (true, 0x00 | 0x06) => 6,
        (true, 0x0A) => 10,
        (true, 0x0E) => 14,
        _ => return None,
    };
    if byte(p, end - 1)? != 0xED {
        return None;
    }
    Some(match p[4] {
        1 => level(100, Some(true)),
        state => level(p[3], Some(state == 2)),
    })
}

pub fn entries() -> Vec<Entry> {
    const PMO: &[Model] = &[
        ("PMO", "80", &[], &[0x36B0_3012]),
        ("PMO", "P75", &[], &[0x36B0_302B]),
        ("PMO", "WAVE 75", &[], &[0x36B0_3009]),
    ];
    let set = Spot::exact(0xFF60, 0x0061);
    let make = |style, spot| seen(Keyboard, Odm::Qmk(style), spot);
    let pmo = Entry {
        place: Place::Prefer(set.both(0x00, exactly(65)), set.both(0x00, exactly(33))),
        // 回答裡沒有充電狀態，接線時也不推測
        asks_power: true,
        ..make(Style::Pmo, set)
    };
    // 這個產品 ID 只在接著 USB 供電時出現。接線時鍵盤自己回報的電量不準：
    // 韌體 1.16 不論實際電量，大約每 20 秒加 1，直到 100
    let aurora = Entry {
        asks_power: false,
        rest_mins: 5,
        protocol: Protocol::Odm(Odm::Qmk(Style::Aurora80)),
        ..pmo
    };
    // 36B0:3002 與這個名稱由多個品牌共用：要使用者說明是 PMO 鍵盤才問，不受一般開關影響
    let own = set.mi(1);
    let receiver = Entry {
        place: Place::Prefer(own.both(0x00, exactly(65)), own.both(0x00, exactly(33))),
        text: Text::Product("Wireless 2.4G Dongle"),
        asks_model: true,
        protocol: Protocol::Odm(Odm::Qmk(Style::PmoReceiver)),
        ..pmo.held()
    };
    // 接收器韌體 1.07 的名稱是鍵盤本身的名稱，不必再問使用者。
    // 鍵盤回答之後會重新計算休眠時間，所以隔久一點
    let named = Entry {
        text: Text::Product("Aurora80 RGB"),
        asks_model: false,
        held: false,
        rest_mins: 10,
        protocol: Protocol::Odm(Odm::Qmk(Style::Aurora80Receiver)),
        ..receiver
    };
    let status = Spot::exact(0xFFFF, 0x0002).both(0x00, exactly(33));
    [
        models(
            make(Style::Rainy75V2, set.both(0x00, exactly(257))),
            &[("WOB", "Rainy75 V2", &[0x36B0_3071], &[0x36B0_3075])],
        ),
        models(pmo, PMO),
        models(aurora, &[("PMO", "Aurora80", &[], &[0x36B0_3004])]),
        models(receiver, &[("", "PMO 鍵盤（2.4G）", &[0x36B0_3002], &[])]),
        models(named, &[("PMO", "Aurora80", &[0x36B0_3002], &[])]),
        models(pmo.held(), &[("WOB", "Zen65 RGB", &[0x36B0_3025], &[])]),
        models(
            make(Style::CustomValue, status).held(),
            &[("MonsGeek", "FUN60 Pro", &[0x3151_5026], &[])],
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    /// 規格範例：82% 充電。
    #[test]
    fn rainy75_v2() {
        let ask: &[u8] = &[0, 0xBE, 0xBB, 4, 0xED];
        let reply = padded(&[0, 0xBE, 0xBB, 6, 0x52, 2, 0xED], 257);
        let mut link = Script::new().expect(ask, &[&reply]);
        let reading = only(read_as(0x36B0, 0x3071, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(82), Some(true)));
        let lost = padded(&[0, 0xBE, 0x65, 5, 0, 0xED], 257);
        let mut link = Script::new().expect(ask, &[&lost]);
        assert_eq!(state(read_as(0x36B0, 0x3071, &mut link)), State::Away);
        for bad in [&[0xBE, 0xBB, 6, 82, 2, 0][..], &[0xBE, 0xBB, 7], &[0xBE]] {
            assert_eq!(rainy(bad), None);
        }
    }

    /// 規格範例：37% 充電；兩者皆 0 無效。
    #[test]
    fn pmo_and_custom_value() {
        let ask: &[u8] = &[0, 0xAA, 0x30, 0, 0, 0x18];
        let reply = padded(&[0, 0xAA, 0x30, 0, 0, 0, 0, 0, 0x55, 0x25, 1], 65);
        let mut link = Script::new().expect(ask, &[&reply]);
        let reading = only(read_as(0x36B0, 0x3012, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(37), None));
        let empty = padded(&[0, 0xAA, 0x30, 0, 0, 0, 0, 0, 0x55], 65);
        let mut link = Script::new().expect(ask, &[&empty]);
        assert_eq!(state(read_as(0x36B0, 0x3012, &mut link)), State::Silent);

        // 被拒絕：不再送第二次
        let refused = padded(&[0, 0xAA, 0x30, 0, 0, 0x18, 0, 0, 0x0F], 33);
        let mut link = Script::new().expect(ask, &[&refused]);
        let bytes = [0xAA, 0x30, 0, 0, 0x18, 0, 0, 0x0F, 0, 0, 0, 0];
        assert_eq!(
            state(read_as(0x36B0, 0x3012, &mut link)),
            State::Refused(bytes)
        );
        assert_eq!(link.sent().len(), 1);
        // 別的內容不當成回答；沒有回答時只再問一次
        let other = padded(&[0, 0x04, 0x05, 0x06], 33);
        let mut link = Script::new().expect(ask, &[&other]);
        assert_eq!(state(read_as(0x36B0, 0x3012, &mut link)), State::Silent);
        assert_eq!(link.sent(), [ask, ask]);

        let ask: &[u8] = &[0, 8, 0, 7];
        let mut link = Script::new().expect(ask, &[&padded(&[0, 8, 0, 7, 0x45], 33)]);
        assert_eq!(only(read_as(0x3151, 0x5026, &mut link)).percent, Some(69));
        let mut link = Script::new().expect(ask, &[&padded(&[0, 0xFF, 0, 7], 33)]);
        assert_eq!(state(read_as(0x3151, 0x5026, &mut link)), State::Unfit);
    }

    const OPEN: [u8; 6] = [0, 0xAA, 0x10, 0, 0, 0x18];
    const READ: [u8; 6] = [0, 0xAA, 0x30, 0, 0, 0x18];
    const CLOSE: [u8; 6] = [0, 0xAA, 0x11, 0, 0, 0x18];

    fn answer(bytes: &[u8]) -> Vec<u8> {
        padded(&[&[0], bytes].concat(), 33)
    }

    /// 送出的順序與結果；完整方式不論結果如何都剛好結束一次。
    #[test]
    fn a_session_is_always_closed_exactly_once() {
        let opened = answer(&[0xAA, 0x10, 0, 0, 0x18, 0, 0, 0x55]);
        let aurora = answer(&[
            0xAA, 0x10, 0, 0, 0x18, 0, 0, 0x55, 0, 0xB0, 0x36, 0x04, 0x30,
        ]);
        let other = answer(&[
            0xAA, 0x10, 0, 0, 0x18, 0, 0, 0x55, 0, 0xB0, 0x36, 0x77, 0x30,
        ]);
        let denied = answer(&[0xAA, 0x10, 0, 0, 0x18, 0, 0, 0x0F]);
        let level = answer(&[0xAA, 0x30, 0, 0, 0x18, 0, 0, 0x55, 0x4E, 0]);
        let refused = answer(&[0xAA, 0x30, 0, 0, 0x18, 0, 0, 0x0F]);
        let empty = answer(&[0xAA, 0x30, 0, 0, 0x18, 0, 0, 0x55, 0, 0]);
        let wrong = answer(&[0xAA, 0x30, 0, 0, 0x18, 0, 0, 0x55, 0x65, 0]);
        let closed = answer(&[0xAA, 0x11, 0, 0, 0x18, 0, 0, 0x55]);
        let good = State::Level(crate::reading::Reading::percent(78));
        let bytes = |p: &[u8]| State::Refused(*p[1..].first_chunk().expect("長度"));
        let whole: &[[u8; 6]] = &[OPEN, READ, CLOSE];
        let short: &[[u8; 6]] = &[OPEN, CLOSE];
        // 完整方式先只問電量，被拒絕才開始
        let whole = &[&[READ], whole].concat()[..];
        let short = &[&[READ], short].concat()[..];
        for (open, level, wanted, sent) in [
            (Some(&opened), Some(&level), good.clone(), whole),
            (Some(&aurora), Some(&level), good, whole),
            (Some(&opened), Some(&refused), bytes(&refused), whole),
            (Some(&opened), Some(&empty), State::Silent, whole),
            (Some(&opened), Some(&wrong), State::Unfit, whole),
            (Some(&opened), None, State::Silent, whole),
            (Some(&other), None, State::Foreign, short),
            (Some(&denied), None, bytes(&denied), short),
            (None, None, State::Silent, short),
        ] {
            let mut link = Script::new().expect(&READ, &[&refused]);
            for request in &sent[1..] {
                let reply = match *request {
                    OPEN => open,
                    READ => level,
                    _ => Some(&closed),
                };
                let replies: Vec<&[u8]> = reply.into_iter().map(Vec::as_slice).collect();
                link = link.expect(request, &replies);
            }
            assert_eq!(read(Style::PmoReceiver, &mut link, true), Ok(wanted));
            assert_eq!(link.sent(), sent);
            link.finished();
        }
        // 沒有同意完整方式時只問電量
        let mut link = Script::new().expect(&READ, &[&refused]);
        assert_eq!(
            read(Style::PmoReceiver, &mut link, false),
            Ok(bytes(&refused))
        );
        assert_eq!(link.sent(), [READ]);
    }

    /// 接線的 Aurora80：拒絕才開始；別的程式已經開始時不替它結束；沒有回答時不送別的。
    #[test]
    fn aurora80_opens_a_session_only_when_refused() {
        let refused = answer(&[0xAA, 0x30, 0, 0, 0x18, 0, 0, 0x0F]);
        let opened = answer(&[0xAA, 0x10, 0, 0, 0x18, 0, 0, 0x55]);
        // 韌體 1.16 的回答：75%，後面是低電量旗標
        let level = answer(&[0xAA, 0x30, 0, 0, 0x18, 0, 0, 0x55, 0x4B, 1]);
        let closed = answer(&[0xAA, 0x11, 0, 0, 0x18, 0, 0, 0x55]);
        let mut link = Script::new()
            .expect(&READ, &[&refused])
            .expect(&OPEN, &[&opened])
            .expect(&READ, &[&level])
            .expect(&CLOSE, &[&closed]);
        let reading = only(read_as(0x36B0, 0x3004, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(75), None));
        link.finished();

        let mut link = Script::new().expect(&READ, &[&level]);
        assert_eq!(only(read_as(0x36B0, 0x3004, &mut link)).percent, Some(75));
        assert_eq!(link.sent(), [READ]);

        let mut link = Script::new();
        assert_eq!(state(read_as(0x36B0, 0x3004, &mut link)), State::Silent);
        assert_eq!(link.sent(), [READ, READ]);
        // 接收器：同樣不開始，說明鍵盤不在線上
        let mut link = Script::new();
        assert_eq!(read(Style::PmoReceiver, &mut link, true), Ok(State::Away));
        assert_eq!(link.sent(), [READ, READ]);
    }

    /// 三份固定的報告就是全部：`AA 31`（恢復原廠設定）與燈光指令組不出來。
    #[test]
    fn only_three_frames_exist() {
        let all = [Frame::Open, Frame::Battery, Frame::Close].map(Frame::bytes);
        assert_eq!(all, [OPEN, READ, CLOSE]);
        let allowed = include_str!("../allowed_frames.txt");
        let lines = allowed
            .lines()
            .filter(|l| l.contains(" AA ") && l.contains("Qmk"));
        for line in lines {
            let (_, frames) = line.rsplit_once(": ").expect("格式");
            for frame in frames.split(" | ") {
                let known = [
                    "O 00 AA 10 00 00 18",
                    "O 00 AA 30 00 00 18",
                    "O 00 AA 11 00 00 18",
                ];
                assert!(known.contains(&frame), "{line}");
            }
        }
        let source = include_str!("qmk.rs");
        let code = source.split("mod tests").next().expect("程式");
        assert_eq!(code.matches("0xAA").count(), 3, "只有三個常數");
    }
}
