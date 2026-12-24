//! ASTRO 耳機的充電座。每次只問一題，因為舊協定的回覆不註明是哪一題。

use deskkit_common::WirelessDeviceKind::Headset;

use crate::link::{Link, LinkResult, Pipe, Unlabelled, ask_unlabelled, byte, drain, wait_for};
use crate::reading::{Reading, State};
use crate::registry::{Entry, Place, Protocol, Spot};

/// 協定世代。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Legacy,
    New,
}

const LINK_STATUS: u8 = 0x54;
const BATTERY: u8 = 0x7C;

/// 三次、每次 160 毫秒。
const WINDOW_MS: u64 = 480;

/// 第一個資料位元組；拒絕或沒有資料時為 `None`。
fn legacy_value(r: &[u8]) -> Option<Option<u8>> {
    match *r {
        [0x02, 0x02, length, value, ..] if length >= 1 => Some(Some(value)),
        [0x02, 0x00..=0x02, ..] => Some(None),
        _ => None,
    }
}

fn legacy(link: &mut dyn Link) -> LinkResult<State> {
    let mut query = |command| {
        ask_unlabelled(
            link,
            Pipe::Control,
            &[0x02, command],
            WINDOW_MS,
            legacy_value,
        )
    };
    let status = match query(LINK_STATUS)? {
        Unlabelled::Answer(Some(status)) => status,
        Unlabelled::Muddled => return Ok(State::Muddled),
        Unlabelled::Answer(None) | Unlabelled::Nothing => return Ok(State::Silent),
    };
    let docked = status & 0x01 != 0;
    if status & 0x03 == 0 {
        return Ok(State::Away);
    }
    Ok(match query(BATTERY)? {
        Unlabelled::Answer(Some(value)) => {
            let percent = value & 0x7F;
            if value == 0 {
                return Ok(State::Silent);
            }
            // 放在充電座上且未滿時一定在充電，即使旗標沒有設定
            let charging = value & 0x80 != 0 || (docked && percent < 100);
            State::of(Reading::percent(percent).charging(Some(charging)))
        }
        Unlabelled::Muddled => State::Muddled,
        Unlabelled::Answer(None) | Unlabelled::Nothing => State::Silent,
    })
}

fn new_generation(r: &[u8]) -> Option<State> {
    let [0x02, 0x0C, length, _, 0x06, _, percent, rest @ ..] = r else {
        return None;
    };
    // 長度從第 3 個位元組算起；較短的訊框沒有充電欄位
    let charging = (*length >= 6)
        .then(|| byte(rest, 1))
        .flatten()
        .map(|v| v != 0);
    Some(if *percent == 0 && charging != Some(true) {
        State::Silent
    } else {
        State::of(Reading::percent(*percent).charging(charging))
    })
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    match style {
        Style::Legacy => legacy(link),
        Style::New => {
            drain(link)?;
            link.send_control(&[0x02, 0x0C, 0x03, 0x00, 0x06, 0x0C])?;
            let state = wait_for(link, WINDOW_MS, new_generation)?;
            Ok(state.unwrap_or(State::Silent))
        }
    }
}

pub fn entries() -> Vec<Entry> {
    let new = |ids, name, style, spot: Spot| {
        Entry::new(
            ids,
            ("ASTRO", name),
            Headset,
            Protocol::Astro(style),
            Place::One(spot.both(0x02, None)),
        )
    };
    let (legacy, latest) = (Style::Legacy, Style::New);
    let modern = Spot::exact(0xFF32, 0x0074);
    let older = Spot::exact(0xFF00, 0x0074);
    let third = Spot::exact(0xFF31, 0x0074);
    let mut all = Vec::new();
    for (name, spot, products) in [
        (
            "A20 Wireless",
            older,
            &[0x0038, 0x0039, 0x0043, 0x0044, 0x0045][..],
        ),
        ("A50 Gen 3", third, &[0x0014, 0x0018, 0x001D, 0x0026]),
        ("A50 Gen 4", modern.mi(6), &[0x002A, 0x002D]),
    ] {
        let one = |product: &u16| new((0x9886, *product), name, legacy, spot).observed();
        all.extend(products.iter().map(one));
    }
    all.extend([
        new((0x9886, 0x0037), "A20 Wireless", legacy, older).observed(),
        new((0x9886, 0x0015), "A50 Gen 3", legacy, third).observed(),
        new((0x9886, 0x002C), "A50 Gen 4", legacy, modern.mi(6)),
        new((0x046D, 0x0B1C), "A50 Gen 5", latest, modern.mi(8)),
        new((0x046D, 0x0B0B), "A50 X", latest, modern).observed(),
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

    /// 規格範例 1。
    #[test]
    fn a50_gen_4_linked_and_charging() {
        let mut link = Script::new()
            .expect(&[0x02, 0x54], &[&full(&[2, 2, 1, 2])])
            .expect(&[0x02, 0x7C], &[&full(&[2, 2, 1, 0xD0])]);
        let reading = only(read_as(0x9886, 0x002C, &mut link));
        link.finished();
        assert_eq!((reading.percent, reading.charging), (Some(80), Some(true)));
    }

    /// 規格範例 2：關機時不再問電量。
    #[test]
    fn a50_gen_4_off() {
        let mut link = Script::new().expect(&[0x02, 0x54], &[&full(&[2, 2, 1, 0])]);
        assert_eq!(state(read_as(0x9886, 0x002C, &mut link)), State::Away);
        assert_eq!(link.sent().len(), 1);
    }

    #[test]
    fn docked_headset_is_charging_until_full() {
        let mut link = Script::new()
            .expect(&[0x02, 0x54], &[&full(&[2, 2, 1, 1])])
            .expect(&[0x02, 0x7C], &[&full(&[2, 2, 1, 60])]);
        assert_eq!(
            only(read_as(0x9886, 0x002C, &mut link)).charging,
            Some(true)
        );
    }

    /// 規格範例 3。
    #[test]
    fn a50_gen_5() {
        let mut link = Script::new().expect(
            &[0x02, 0x0C, 0x03, 0x00, 0x06, 0x0C],
            &[&full(&[2, 0x0C, 6, 0, 6, 0, 0x41, 0, 0])],
        );
        let reading = only(read_as(0x046D, 0x0B1C, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(65), Some(false)));
        let short = new_generation(&[2, 0x0C, 4, 0, 6, 0, 0x41, 0, 0]);
        assert_eq!(short, Some(State::Level(Reading::percent(65))));
        assert_eq!(new_generation(&[2, 0x0C, 6, 0, 7, 0, 0x41, 0, 0]), None);
        assert_eq!(new_generation(&[2, 0x0C]), None);
    }

    #[test]
    fn refusals_have_no_value() {
        assert_eq!(legacy_value(&[2, 1, 1, 9]), Some(None));
        assert_eq!(legacy_value(&[2, 2, 0, 0]), Some(None));
        assert_eq!(legacy_value(&[3, 2, 1, 9]), None);
        assert_eq!(legacy_value(&[]), None);
    }
}
