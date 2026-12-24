//! Pulsar 的 Sonix 型號（1K／8K 接收器、X2 V3、X3 等）與 PRO Dongle。
//!
//! Sonix 接收器收到別的協定（例如 Compx）會卡住到拔插為止，前一個請求還沒完成時
//! 再送新的也一樣。因此只有兩個固定請求，而且一定等到前一個有答案才送下一個。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::{Model, Style as Odm, Talk, is_cable, level, listen, models, public, seen};
use crate::engine::Access;
use crate::interface::Bus;
use crate::link::{Link, LinkError, LinkResult, body, byte};
use crate::reading::State;
use crate::registry::{Entry, Scene, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Sonix,
    /// 同一部裝置主動送出的事件，只收聽
    SonixEvents,
    /// 65 位元組的 B4 狀態
    Dongle,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::Sonix => Access::FeatureOnly,
            Self::SonixEvents => Access::Standby,
            Self::Dongle => Access::Converse,
        }
    }
}

const fn sonix_request(register: u8, sum: u8) -> [u8; 65] {
    let mut request = [0; 65];
    (request[2], request[3], request[4]) = (0x08, register, 0x01);
    request[63] = sum;
    request
}

/// 暫存器的最高位元為 1 才是讀取，清除它就是寫入。
const LEVEL: [u8; 65] = sonix_request(0x81, 0x8A);
const POWER: [u8; 65] = sonix_request(0x83, 0x8C);

/// 整輪問答的時限。
const ROUND_MS: u64 = 1_000;
const POLL_MS: u64 = 30;

/// 前一個請求還沒完成。
const BUSY: u8 = 0x02;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reply {
    Value(u8),
    /// 接收器沒有連到滑鼠
    NoMouse,
    /// 時限內沒有答案
    Late,
}

/// 送出一個請求並等到有答案為止；不重送。
fn sonix_ask(link: &mut dyn Link, request: &[u8; 65], end: u64) -> LinkResult<Reply> {
    link.set_feature(request)?;
    while link.now_ms().saturating_add(POLL_MS) < end {
        link.pause(POLL_MS)?;
        let r = link.get_feature(0)?;
        // 緩衝區裡可能還是別的程式問來的答案
        if r.get(2..5) != Some(&request[2..5]) {
            continue;
        }
        match (byte(&r, 1), byte(&r, 7)) {
            (Some(0x01), Some(value)) => return Ok(Reply::Value(value)),
            (Some(0x05), _) => return Ok(Reply::NoMouse),
            _ => {}
        }
    }
    Ok(Reply::Late)
}

fn sonix(link: &mut dyn Link, wired: bool) -> LinkResult<State> {
    let end = link.now_ms().saturating_add(ROUND_MS);
    if byte(&link.get_feature(0)?, 1) == Some(BUSY) {
        return Ok(State::Muddled);
    }
    let percent = match sonix_ask(link, &LEVEL, end)? {
        Reply::Value(percent @ 1..=100) => percent,
        Reply::Value(0 | 0xFF) | Reply::NoMouse => return Ok(State::Away),
        Reply::Value(_) => return Ok(State::Unfit),
        Reply::Late => return Ok(State::Silent),
    };
    // 充電線連接時一定有外部電源，不必再問
    let charging = if wired {
        None
    } else {
        match sonix_ask(link, &POWER, end) {
            Ok(Reply::Value(value @ 0..=1)) => Some(value == 1),
            Err(LinkError::Cancelled) => return Err(LinkError::Cancelled),
            _ => None,
        }
    };
    Ok(level(percent, charging))
}

fn event(r: &[u8]) -> Option<State> {
    match *r {
        [0x05, 0x07, charging @ 0..=1, percent, 0x01, ..] => {
            Some(level(percent, Some(charging == 1)))
        }
        [0x05, 0x08, 0x02, 0x01, ..] => Some(State::Away),
        // 剛連上，電量隨後才到
        [0x05, 0x08, 0x01, 0x01, ..] => Some(State::Silent),
        _ => None,
    }
}

fn dongle(r: &[u8]) -> Option<State> {
    match *body(r) {
        [0xB4, percent @ 0..=100, _, _, _, 0x40, charging @ 0..=1, ..] => {
            Some(level(percent, Some(charging == 1)))
        }
        _ => None,
    }
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    match style {
        Style::Sonix => sonix(link, is_cable(scene)),
        Style::SonixEvents => listen(link, scene, 1_000, event),
        Style::Dongle => {
            let once = Talk {
                tries: 1,
                gap: 0,
                window: 1_000,
            };
            let state = once.ask(link, &[0x00, 0xB4], dongle)?;
            Ok(state.unwrap_or(State::Silent))
        }
    }
}

pub fn entries() -> Vec<Entry> {
    const SONIX: &[Model] = &[
        ("Pulsar", "Xlite v4", &[], &[0x3710_3401]),
        ("Pulsar", "X2 V3", &[], &[0x3710_3402]),
        ("Pulsar", "X2 V3 eS", &[], &[0x3710_3406]),
        ("Pulsar", "X3", &[], &[0x3710_3409]),
        ("Pulsar", "X3 LHD", &[], &[0x3710_3410]),
        // 多款共用的 1K 與 8K 接收器
        ("Pulsar", "無線滑鼠", &[0x3710_5402, 0x3710_5403], &[]),
        ("Pulsar", "Feinmann F01", &[0x3710_5404], &[]),
    ];
    const OTHER: &[Model] = &[("Pulsar", "無線滑鼠", &[0x484D_1002], &[])];
    const EVENTS: &[Model] = &[
        ("Pulsar", "無線滑鼠", &[0x3710_5402], &[]),
        ("Pulsar", "X3", &[], &[0x3710_3409]),
    ];
    const DONGLE: &[Model] = &[
        ("Pulsar", "PRO Dongle", &[0x3710_5405], &[]),
        ("Pulsar", "ZYWOO The Chosen X", &[], &[0x3710_7401]),
    ];
    const CRAZY: &[Model] = &[("Pulsar", "X2N CrazyLight", &[], &[0x3710_3510])];

    // 介面 2 有相同的 usage，但會拒絕寫入
    let set = Spot::exact(0xFFFF, 0x0001)
        .mi(3)
        .feat(0x00, exactly(65))
        .over(Bus::Usb);
    let sonix = |spot| public(Mouse, Odm::Pulsar(Style::Sonix), spot).untested();
    let events = Spot::vendor().mi(1).answer(0x05, None).over(Bus::Usb);
    let status = Spot::exact(0x0001, 0x0000)
        .both(0x00, exactly(65))
        .over(Bus::Usb);
    let compx = Spot::exact(0xFF02, 0x0002)
        .both(0x08, exactly(17))
        .over(Bus::Usb);
    [
        models(sonix(set), SONIX),
        models(sonix(set.in_len(65).out_len(65)).observed(), OTHER),
        models(
            public(Mouse, Odm::Pulsar(Style::SonixEvents), events),
            EVENTS,
        ),
        models(seen(Mouse, Odm::Pulsar(Style::Dongle), status), DONGLE),
        models(
            seen(Mouse, Odm::Compx(super::compx::Style::Usual), compx),
            CRAZY,
        ),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{Protocol, entries as registry};
    use crate::testing::{Script, entry, interface, only, padded, read_as, read_entry, state};

    const IDLE: &[u8] = &[0; 65];

    fn reply(status: u8, register: u8, value: u8) -> Vec<u8> {
        padded(&[0, status, 8, register, 1, 0, 0, value], 65)
    }

    #[test]
    fn requests_match_the_specification() {
        for (request, register, sum) in [(LEVEL, 0x81, 0x8A), (POWER, 0x83, 0x8C)] {
            assert_eq!(request[..5], [0, 0, 8, register, 1]);
            assert_eq!(request[63..], [sum, 0]);
            let total: u16 = request[1..63].iter().map(|b| u16::from(*b)).sum();
            assert_eq!(total.to_le_bytes(), [request[63], request[64]]);
            assert!(register & 0x80 != 0);
        }
    }

    /// 規格範例：64%、接上電源；其他欄位的答案不是電量。
    #[test]
    fn level_then_power() {
        let mut link = Script::new()
            .fetch(0, &reply(1, 0x85, 1))
            .expect_feature(&LEVEL)
            .fetch(0, &reply(1, 0x85, 1))
            .fetch(0, &reply(2, 0x81, 0))
            .fetch(0, &reply(1, 0x81, 0x40))
            .expect_feature(&POWER)
            .fetch(0, &reply(1, 0x81, 0x40))
            .fetch(0, &reply(1, 0x83, 1));
        let reading = only(read_as(0x3710, 0x5402, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(64), Some(true)));
        link.finished();
    }

    /// 卡在 02、睡眠、沒有滑鼠或逾時的時候，都沒有第二個請求。
    #[test]
    fn no_second_request_before_an_answer() {
        let mut busy = Script::new().fetch(0, &reply(2, 0x81, 0));
        assert_eq!(state(read_as(0x3710, 0x5402, &mut busy)), State::Muddled);
        assert_eq!(busy.sent().len(), 0);
        for (answer, expected) in [
            (reply(5, 0x81, 0), State::Away),
            (reply(1, 0x81, 0), State::Away),
            (reply(1, 0x81, 0xFF), State::Away),
            (reply(1, 0x81, 101), State::Unfit),
        ] {
            let mut link = Script::new()
                .fetch(0, IDLE)
                .expect_feature(&LEVEL)
                .fetch(0, &answer);
            assert_eq!(state(read_as(0x3710, 0x5402, &mut link)), expected);
            assert_eq!(link.sent(), [LEVEL.to_vec()]);
        }
        for stuck in [reply(2, 0x81, 0), reply(1, 0x99, 50), IDLE.to_vec()] {
            let mut link = Script::new().fetch(0, IDLE).expect_feature(&LEVEL);
            for _ in 0..100 {
                link = link.fetch(0, &stuck);
            }
            assert_eq!(state(read_as(0x3710, 0x5402, &mut link)), State::Silent);
            assert_eq!(link.sent(), [LEVEL.to_vec()]);
            assert!(link.now_ms() <= ROUND_MS);
        }
        // 電源的問題沒有答案時，電量仍然有效
        let mut link = Script::new()
            .fetch(0, IDLE)
            .expect_feature(&LEVEL)
            .fetch(0, &reply(1, 0x81, 50))
            .expect_feature(&POWER);
        for _ in 0..100 {
            link = link.fetch(0, &reply(2, 0x83, 0));
        }
        let reading = only(read_as(0x3710, 0x5403, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(50), None));
        assert_eq!(link.sent().len(), 2);
    }

    #[test]
    fn sonix_products_never_use_another_protocol() {
        let sonix = [
            0x3401, 0x3402, 0x3406, 0x3409, 0x3410, 0x5402, 0x5403, 0x5404,
        ];
        let ids = sonix.map(|product| (0x3710, product));
        for (vendor, product) in ids.into_iter().chain([(0x484D, 0x1002)]) {
            let all: Vec<_> = registry()
                .iter()
                .filter(|e| (e.vendor, e.product) == (vendor, product))
                .collect();
            assert!(!all.is_empty());
            for entry in all {
                match entry.protocol {
                    Protocol::Odm(Odm::Pulsar(Style::Sonix)) => assert!(entry.needs_opt_in()),
                    Protocol::Odm(Odm::Pulsar(Style::SonixEvents)) => assert!(entry.is_passive()),
                    other => unreachable!("{product:04X} {other:?}"),
                }
            }
            assert!(crate::registry::must_not_be_asked(vendor, product));
        }
        // 其他型號不得猜測
        let known = [
            0x3414, 0x3510, 0x3527, 0x5405, 0x5406, 0x5504, 0x7401, 0x7507,
        ];
        assert!(
            registry()
                .iter()
                .filter(|e| e.vendor == 0x3710)
                .all(|e| sonix.contains(&e.product) || known.contains(&e.product))
        );
        // 介面 2 有相同的 usage，不得使用
        let mut hid = crate::HidInterface {
            number: Some(2),
            feature_ids: vec![0],
            feature_len: 65,
            ..interface(0x3710, 0x5402, 0xFFFF, 1)
        };
        let entry = entry(0x3710, 0x5402, 0);
        assert_eq!(entry.locate(&[(0, &hid)]), None);
        hid.number = Some(3);
        assert_eq!(entry.locate(&[(0, &hid)]), Some(vec![0]));
    }

    /// 規格範例：38% 放電、92% 充電；訊號品質不是電量。
    #[test]
    fn events_are_only_heard() {
        let hear = |reports: &[&[u8]]| {
            let mut link = Script::new();
            for r in reports {
                link = link.queued(r);
            }
            let got = read_entry(entry(0x3710, 0x5402, 1), Bus::Usb, &[], &mut link);
            assert_eq!(link.sent().len(), 0);
            state(got)
        };
        let quality: &[u8] = &[5, 0x0D, 60, 0, 0];
        assert_eq!(
            hear(&[&[5, 7, 0, 0x26, 1], quality]),
            level(38, Some(false))
        );
        assert_eq!(hear(&[&[5, 7, 1, 0x5C, 1]]), level(92, Some(true)));
        assert_eq!(hear(&[&[5, 7, 0, 38, 1], &[5, 8, 2, 1]]), State::Away);
        assert_eq!(hear(&[quality]), State::Silent);
    }

    /// 規格範例：76% 放電、76% 充電。
    #[test]
    fn dongle_status() {
        for (check, flag, charging) in [(0x84, 0, false), (0x82, 1, true)] {
            let answer = padded(&[0, 0xB4, 0x4C, 0, 0, check, 0x40, flag], 65);
            let mut link = Script::new().expect(&[0, 0xB4], &[&answer]);
            let reading = only(read_as(0x3710, 0x5405, &mut link));
            assert_eq!(reading.percent, Some(76));
            assert_eq!(reading.charging, Some(charging));
        }
        assert_eq!(dongle(&[0, 0xB4, 0x4C, 0, 0, 0, 0x40, 2]), None);
        assert_eq!(dongle(&[0, 0xB4, 0x4C, 0, 0, 0, 0x41, 0]), None);
        assert_eq!(dongle(&[0, 0xB4, 101, 0, 0, 0, 0x40, 0]), None);
        let mut quiet = Script::new().expect(&[0, 0xB4], &[]);
        assert_eq!(state(read_as(0x3710, 0x5405, &mut quiet)), State::Silent);
    }
}
