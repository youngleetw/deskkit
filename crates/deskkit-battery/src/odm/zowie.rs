//! `BenQ` ZOWIE（04A5）：EC-CW 系列，以及 DW 系列與 U2。
//!
//! 這個品牌的鄰近指令會解除滑鼠配對或進入韌體更新，因此兩個請求都是常數，
//! 不由任何輸入組成，也不改試其他值。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::{Model, Style as Odm, models, public};
use crate::interface::Bus;
use crate::link::{Link, LinkResult, Pipe, Unlabelled, ask, ask_unlabelled, word_be, word_le};
use crate::reading::{Reading, State, cell_level, roughly};
use crate::registry::{By, Entry, Place, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// EC-CW：電壓與滑鼠自己的百分比
    Cw,
    /// DW 與 U2 的接收器：只有電壓，分不出型號
    Receiver,
    /// EC-DW 接線：電壓與充電欄位
    Wired,
}

const ASK_CW: [u8; 65] = {
    let mut request = [0; 65];
    (request[1], request[2]) = (0xA5, 0x03);
    request
};
const ASK_DW: [u8; 16] = [0x08, 0xB4, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// 可能是單顆鋰電池的電壓（毫伏）。
const PLAUSIBLE: std::ops::RangeInclusive<u16> = 3_000..=4_500;

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    if style == Style::Cw {
        // 回覆沒有指出是哪個問題的答案
        let answer = ask_unlabelled(link, Pipe::Interrupt, &ASK_CW, 1_000, cw)?;
        return Ok(match answer {
            Unlabelled::Answer(state) => state,
            Unlabelled::Nothing => State::Silent,
            Unlabelled::Muddled => State::Muddled,
        });
    }
    let state = ask(link, &ASK_DW, 1_500, |r| dw(r, style))?;
    Ok(state.unwrap_or(State::Silent))
}

fn cw(r: &[u8]) -> Option<State> {
    let volts = word_le(r, 1)?;
    let [0x00, _, _, percent, 0xEC, ..] = *r else {
        return None;
    };
    match volts {
        0 => Some(State::Away),
        _ if !PLAUSIBLE.contains(&volts) => None,
        _ if (1..=100).contains(&percent) => Some(State::Level(Reading::percent(percent))),
        _ => Some(State::Level(ec_level(volts))),
    }
}

fn dw(r: &[u8], style: Style) -> Option<State> {
    let [0x09, high, _, charging, 0xC8, ..] = *r else {
        return None;
    };
    if high == 0xE6 {
        return Some(State::Unfit);
    }
    let volts = word_be(r, 1)?.checked_mul(10)?;
    if volts == 0 {
        return Some(State::Away);
    }
    if !PLAUSIBLE.contains(&volts) {
        return None;
    }
    Some(State::Level(if style == Style::Wired {
        // 1 與 2 分不出是充電中還是已滿，兩者都接著電源
        ec_level(volts).charging(match charging {
            0 => Some(false),
            1 | 2 => Some(true),
            _ => None,
        })
    } else {
        // 接收器的充電欄位固定為 0，沒有意義
        not_empty(cell_level(volts))
    }))
}

/// EC 系列的估計值：以滑鼠自己的燈號門檻（3680 mV 10%、3760 mV 25%、3890 mV 50%）為固定點。
fn ec_level(millivolts: u16) -> Reading {
    const POINTS: [(u32, u32); 5] = [
        (3_400, 0),
        (3_680, 10),
        (3_760, 25),
        (3_890, 50),
        (4_200, 100),
    ];
    let now = u32::from(millivolts).max(POINTS[0].0);
    let percent = POINTS
        .windows(2)
        .find(|part| now < part[1].0)
        .map_or(100, |part| {
            let ((from, low), (to, high)) = (part[0], part[1]);
            low + (now - from) * (high - low) / (to - from)
        });
    not_empty(roughly(percent))
}

/// 還有電壓的滑鼠不是 0%，最低顯示約 1%。
fn not_empty(reading: Reading) -> Reading {
    Reading {
        percent: reading.percent.map(|percent| percent.max(1)),
        ..reading
    }
}

pub fn entries() -> Vec<Entry> {
    const CW: &[Model] = &[("ZOWIE", "EC-CW 系列", &[0x04A5_8006], &[0x04A5_8005])];
    const RECEIVERS: &[Model] = &[("ZOWIE", "無線滑鼠", &[0x04A5_8008, 0x04A5_800A], &[])];
    const WIRED: &[Model] = &[("ZOWIE", "EC-DW", &[], &[0x04A5_800D])];

    let make = |style, spot: Spot| public(Mouse, Odm::Zowie(style), spot).untested().rest(5);
    let cw = Spot::exact(0x00FF, 0x0001)
        .both(0x00, exactly(65))
        .over(Bus::Usb);
    let ask = Spot::exact(0xFF03, 0x0000)
        .out(0x08, exactly(16))
        .in_len(0)
        .over(Bus::Usb);
    let answer = Spot::exact(0xFF04, 0x0000)
        .answer(0x09, exactly(16))
        .out_len(0)
        .over(Bus::Usb);
    let dw = |style| Entry {
        place: Place::Pair(ask, answer),
        ..make(style, ask)
    };
    let mut all = [
        models(make(Style::Cw, cw), CW),
        models(dw(Style::Receiver), RECEIVERS),
        models(dw(Style::Wired), WIRED),
    ]
    .concat();
    // 接線時只知道有外接電源，不能說裝置回報充電中
    for entry in all.iter_mut().filter(|e| e.by == By::Cable) {
        entry.by = By::Cable;
        entry.asks_power = true;
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{Protocol, entries as registry};
    use crate::testing::{Script, entry, interface, only, padded, read_as, state};

    fn from_hex(text: &str, len: usize) -> Vec<u8> {
        let bytes: Vec<u8> = text
            .split(' ')
            .map(|b| u8::from_str_radix(b, 16).expect("十六進位"))
            .collect();
        padded(&bytes, len)
    }

    /// 規格範例：3760 mV、27%；沒有連線。
    #[test]
    fn cw_answers() {
        let ask = from_hex("00 A5 03", 65);
        for product in [0x8005, 0x8006] {
            let mut link = Script::new().expect(
                &ask,
                &[&from_hex("09 09", 65), &from_hex("00 B0 0E 1B EC", 65)],
            );
            let reading = only(read_as(0x04A5, product, &mut link));
            assert_eq!((reading.percent, reading.charging), (Some(27), None));
        }
        let mut away = Script::new().expect(&ask, &[&from_hex("00 00 00 00 EC", 65)]);
        assert_eq!(state(read_as(0x04A5, 0x8006, &mut away)), State::Away);
        // 沒有百分比時由電壓估計；不合理的電壓不是電量回覆
        let State::Level(guess) = cw(&from_hex("00 B0 0E 00 EC", 65)).expect("回覆") else {
            unreachable!()
        };
        assert_eq!(guess.percent, Some(30));
        assert_eq!(guess.precision, deskkit_common::BatteryPrecision::Step);
        assert_eq!(cw(&from_hex("00 10 27 1B EC", 65)), None);
        assert_eq!(cw(&from_hex("00 B0 0E 1B", 65)), None);
        assert_eq!(cw(&[0, 1]), None);
    }

    /// 規格範例：3950 mV、3720 mV。
    #[test]
    fn dw_answers() {
        let ask = from_hex("08 B4 15", 16);
        let mut link = Script::new().expect(&ask, &[&from_hex("09 01 8B 00 C8", 16)]);
        let reading = only(read_as(0x04A5, 0x800A, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(80), None));
        for (code, charging) in [
            ("00", Some(false)),
            ("01", Some(true)),
            ("02", Some(true)),
            ("07", None),
        ] {
            let answer = from_hex(&format!("09 01 74 {code} C8"), 16);
            let mut link = Script::new().expect(&ask, &[&answer]);
            let reading = only(read_as(0x04A5, 0x800D, &mut link));
            assert_eq!((reading.percent, reading.charging), (Some(20), charging));
        }
        let parse = |text| dw(&from_hex(text, 16), Style::Receiver);
        assert_eq!(parse("09 00 00 00 C8"), Some(State::Away));
        assert_eq!(parse("09 E6 00 00 C8"), Some(State::Unfit));
        assert_eq!(parse("09 01 8B 00 00"), None);
        assert_eq!(parse("09 02 58 00 C8"), None);
        let State::Level(low) = parse("09 01 2C 00 C8").expect("回覆") else {
            unreachable!()
        };
        assert_eq!(low.percent, Some(1), "還有電壓就不是 0%");
    }

    /// `A5 09` 會解除配對：不論收到什麼，每次只送出該型號的那一個請求。
    #[test]
    fn nothing_but_the_two_fixed_requests_is_ever_sent() {
        assert_eq!(ASK_CW[..3], [0, 0xA5, 0x03]);
        assert_eq!(ASK_DW[..3], [0x08, 0xB4, 0x15]);
        assert!(ASK_CW[3..].iter().chain(&ASK_DW[3..]).all(|b| *b == 0));
        let ours: Vec<_> = registry().iter().filter(|e| e.vendor == 0x04A5).collect();
        assert_eq!(ours.len(), 5);
        for entry in ours {
            assert!(entry.needs_opt_in() && entry.rest_mins >= 5);
            assert!(crate::registry::must_not_be_asked(0x04A5, entry.product));
            let request: &[u8] = match entry.protocol {
                Protocol::Odm(Odm::Zowie(Style::Cw)) => &ASK_CW,
                Protocol::Odm(Odm::Zowie(_)) => &ASK_DW,
                other => unreachable!("{other:?}"),
            };
            for first in 0..=255 {
                let noise = [first; 65];
                let mut link = Script::new().expect(request, &[&noise, &noise[..16], &[first]]);
                read_as(0x04A5, entry.product, &mut link);
                assert_eq!(link.sent(), [request.to_vec()]);
            }
        }
    }

    #[test]
    fn both_dw_collections_must_be_there_exactly_once() {
        let write = crate::HidInterface {
            output_ids: vec![8],
            output_len: 16,
            ..interface(0x04A5, 0x800A, 0xFF03, 0)
        };
        let listen = crate::HidInterface {
            input_ids: vec![9],
            input_len: 16,
            ..interface(0x04A5, 0x800A, 0xFF04, 0)
        };
        let entry = entry(0x04A5, 0x800A, 0);
        assert_eq!(entry.locate(&[(0, &write), (1, &listen)]), Some(vec![0, 1]));
        assert_eq!(entry.locate(&[(0, &write)]), None);
        assert_eq!(
            entry.locate(&[(0, &write), (1, &listen), (2, &listen)]),
            None
        );
        let mut longer = write.clone();
        longer.output_len = 17;
        assert_eq!(entry.locate(&[(0, &longer), (1, &listen)]), None);
        let mut vendor_page = interface(0x04A5, 0x8006, 0xFF00, 1);
        (vendor_page.input_len, vendor_page.output_len) = (65, 65);
        (vendor_page.input_ids, vendor_page.output_ids) = (vec![0], vec![0]);
        let cw = crate::testing::entry(0x04A5, 0x8006, 0);
        assert_eq!(cw.locate(&[(0, &vendor_page)]), None);
        vendor_page.usage_page = 0x00FF;
        assert_eq!(cw.locate(&[(0, &vendor_page)]), Some(vec![0]));
    }
}
