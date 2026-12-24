//! `HyperX` 第二輪：Stinger Core（只有電壓）、Stinger 2、Cloud Flight S、Pulsefire Dart，
//! 以及沿用 `hyperx.rs` 格式的新產品 ID。

use deskkit_common::WirelessDeviceKind::{self, Headset, Mouse};

use crate::hyperx::{self, WINDOW_MS, cloud_ii_kingston_value, cloud_iii, level_with, value};
use crate::link::{Link, LinkResult, ask_any_pipe, body, byte, word_le};
use crate::reading::{State, cell_level};
use crate::registry::{Entry, Place, Protocol, Spot};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// feature 報告 FF，只有電壓
    StingerCore,
    Stinger2,
    /// Kingston 的請求，不必先讀報告 06
    CloudFlightS,
    /// 先問連線，再問充電與電量
    CloudIII,
    Dart,
}

/// 問連線：1 開機、3 關機。
const CORE_LINK: [u8; 18] = [
    0xFF, 0x07, 0x00, 0xFD, 0x04, 0x00, 0x00, 0x02, 0x82, 0x03, 0x05, 0x29, 0x0F, 0x00, 0x00, 0x03,
    0x68, 0x10,
];
/// 問電壓與充電。
const CORE_LEVEL: [u8; 12] = [
    0xFF, 0x07, 0x00, 0xFD, 0x04, 0x0C, 0xF1, 0x02, 0x01, 0x04, 0xF0, 0x0C,
];
/// 電壓回覆的開頭；問連線時看到它就是上一次的內容。
const CORE_POWER: [u8; 3] = [0xFF, 0x12, 0x05];

fn poll_core<T>(
    link: &mut dyn Link,
    request: &[u8],
    accept: impl Fn(&[u8]) -> Option<T>,
) -> LinkResult<Option<T>> {
    link.set_feature(request)?;
    for _ in 0..10 {
        link.pause(20)?;
        let reply = link.get_feature(0xFF)?;
        let stale = reply.starts_with(&[0xFF, 0x01, 0x00]) || byte(&reply, 0) != Some(0xFF);
        if let Some(found) = (!stale).then(|| accept(&reply)).flatten() {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

fn stinger_core(link: &mut dyn Link) -> LinkResult<State> {
    let linked = poll_core(link, &CORE_LINK, |r| {
        let power = byte(r, 11)?;
        (!r.starts_with(&CORE_POWER) && matches!(power, 1 | 3)).then_some(power == 1)
    })?;
    match linked {
        Some(true) => {}
        Some(false) => return Ok(State::Away),
        None => return Ok(State::Silent),
    }
    let state = poll_core(link, &CORE_LEVEL, core_power)?;
    Ok(state.unwrap_or(State::Silent))
}

fn core_power(r: &[u8]) -> Option<State> {
    if !r.starts_with(&CORE_POWER) {
        return None;
    }
    let charging = match byte(r, 9)? {
        3 => Some(false),
        5 | 6 => Some(true),
        _ => None,
    };
    Some(match word_le(r, 11)? {
        millivolts @ 3_000..=4_500 => State::of(cell_level(millivolts).charging(charging)),
        _ => State::Discarded,
    })
}

fn stinger_2(link: &mut dyn Link) -> LinkResult<State> {
    let mut query = |what, at| {
        let head = [0x06, 0xFF, 0xBB, what];
        value(link, &head, &head, at)
    };
    match query(0x01, 4)? {
        Some(1) => {}
        Some(_) => return Ok(State::Away),
        None => return Ok(State::Silent),
    }
    let level = query(0x02, 7)?;
    let charging = match query(0x03, 4)? {
        Some(0) => Some(false),
        Some(1 | 2) => Some(true),
        _ => None,
    };
    Ok(level_with(level, charging))
}

fn cloud_flight_s(link: &mut dyn Link) -> LinkResult<State> {
    let level = cloud_ii_kingston_value(link, 0x02, 7)?;
    if matches!(level, None | Some(0)) {
        return Ok(State::Away);
    }
    let power = cloud_ii_kingston_value(link, 0x03, 4)?;
    Ok(level_with(level, power.map(|v| matches!(v, 1 | 2))))
}

fn cloud_iii_power(link: &mut dyn Link) -> LinkResult<State> {
    let mut query = |what| value(link, &[0x66, what], &[0x66, what], 2);
    match query(0x82)? {
        None => return Ok(State::Silent),
        Some(0) => return Ok(State::Away),
        Some(_) => {}
    }
    let charging = query(0x8A)?.filter(|v| *v <= 1).map(|v| v == 1);
    let state = ask_any_pipe(link, &[0x66, 0x89], WINDOW_MS, cloud_iii)?;
    Ok(match state {
        Some(State::Level(reading)) => State::Level(reading.charging(charging)),
        other => other.unwrap_or(State::Silent),
    })
}

fn dart(r: &[u8]) -> Option<State> {
    match *body(r) {
        [0x51, 0x00, 0x00, 0x03, percent, charging, ..] => {
            Some(level_with(Some(percent), Some(charging == 1)))
        }
        // 其他開頭沒有電量，後面的數字不是百分比
        [0x51, ..] => Some(State::Away),
        _ => None,
    }
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    match style {
        Style::StingerCore => stinger_core(link),
        Style::Stinger2 => stinger_2(link),
        Style::CloudFlightS => cloud_flight_s(link),
        Style::CloudIII => cloud_iii_power(link),
        Style::Dart => {
            Ok(ask_any_pipe(link, &[0x00, 0x51], WINDOW_MS, dart)?.unwrap_or(State::Silent))
        }
    }
}

pub fn entries() -> Vec<Entry> {
    const HP: u16 = 0x03F0;
    const KINGSTON: u16 = 0x0951;
    const LONG: Option<(u16, u16)> = Some((62, 62));
    let make = |(vendor, product), name, kind: WirelessDeviceKind, protocol, spot| {
        Entry::new(
            (vendor, product),
            ("HyperX", name),
            kind,
            protocol,
            Place::One(spot),
        )
        .untested()
    };
    let new = |ids, name, style, spot| make(ids, name, Headset, Protocol::HyperXMore(style), spot);
    let old = |ids, name, kind, style, spot| make(ids, name, kind, Protocol::HyperX(style), spot);
    let core = Spot::exact(0xFF00, 0x0001).feat(0xFF, Some((32, 1_024)));
    let flight = Spot::vendor().usage(0x0303).both(0x21, Some((20, 20)));
    let flight_s = Spot::exact(0xFF13, 0x0001)
        .out(0x06, LONG)
        .answer(0x0B, LONG);
    let ff13 = Spot::exact(0xFF13, 0x0001).both(0x66, LONG);
    let haste_2 = |spot: Spot| spot.out(0x50, Some((64, 64))).answer(0x51, Some((64, 64)));
    let pulsefire = haste_2(Spot::exact(0xFF00, 0x0001).mi(2));
    let (haste, voltage) = (hyperx::Style::Haste2, hyperx::Style::CloudFlight);
    let mut all = Vec::new();
    for (vendor, product, name) in [
        (KINGSTON, 0x173F, "Cloud Core Wireless DTS"),
        (HP, 0x0A93, "Cloud Stinger Core Wireless（PS）"),
        (KINGSTON, 0x1713, "Cloud Stinger Core Wireless（PS）"),
        (KINGSTON, 0x170B, "Cloud Stinger Core Wireless 7.1"),
        (HP, 0x0A8E, "Cloud Stinger Core Wireless DTS"),
    ] {
        all.push(new((vendor, product), name, Style::StingerCore, core));
    }
    all.extend([
        new(
            (HP, 0x0B93),
            "Cloud Stinger Core Wireless（PS）",
            Style::StingerCore,
            core,
        )
        .observed(),
        new(
            (HP, 0x0D93),
            "Cloud Stinger 2 Wireless",
            Style::Stinger2,
            Spot::exact(0xFF90, 0x0303).mi(3).both(0x06, None),
        )
        .rest(5),
        new(
            (KINGSTON, 0x16EA),
            "Cloud Flight S",
            Style::CloudFlightS,
            flight_s.mi(5),
        ),
        new(
            (KINGSTON, 0x16EB),
            "Cloud Flight S",
            Style::CloudFlightS,
            flight_s,
        ),
        new(
            (HP, 0x0AC1),
            "Cloud Flight 2 Wireless",
            Style::CloudIII,
            ff13,
        )
        .observed(),
        new(
            (HP, 0x069F),
            "Cloud II Core Wireless",
            Style::CloudIII,
            Spot::page(0xFF13).both(0x66, Some((62, 1_024))),
        )
        .observed(),
        new((HP, 0x05B7), "Cloud III Wireless", Style::CloudIII, ff13).observed(),
        new((HP, 0x0C9D), "Cloud III Wireless", Style::CloudIII, ff13).observed(),
        make(
            (KINGSTON, 0x16E1),
            "Pulsefire Dart",
            Mouse,
            Protocol::HyperXMore(Style::Dart),
            Spot::exact(0xFF00, 0x0001).mi(2).both(0x00, Some((65, 65))),
        ),
        old((HP, 0x0E90), "Cloud Flight", Headset, voltage, flight).observed(),
        old((KINGSTON, 0x1749), "Cloud Flight", Headset, voltage, flight).observed(),
        old(
            (HP, 0x03C6),
            "Cloud Stinger 3 Wireless",
            Headset,
            hyperx::Style::CloudIIIS,
            Spot::exact(0x01C0, 0x0001).both(0x0C, Some((64, 64))),
        )
        .observed(),
        old(
            (HP, 0x0AB5),
            "Pulsefire Haste 2 Core Wireless",
            Mouse,
            haste,
            pulsefire,
        ),
        old(
            (HP, 0x0DA0),
            "Pulsefire Haste 2 Mini Wireless",
            Mouse,
            haste,
            pulsefire,
        ),
        old(
            (HP, 0x0CBD),
            "Pulsefire Haste 2 Pro",
            Mouse,
            haste,
            pulsefire,
        ),
        old(
            (HP, 0x06BF),
            "Pulsefire Saga Pro",
            Mouse,
            haste,
            haste_2(Spot::vendor()),
        )
        .observed(),
    ]);
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    fn core_reply(state: u8, millivolts: u16) -> Vec<u8> {
        let [low, high] = millivolts.to_le_bytes();
        padded(&[0xFF, 0x12, 5, 0, 0, 0, 0, 0, 0, state, 0, low, high], 64)
    }

    fn core_link(power: u8) -> Vec<u8> {
        let mut r = vec![0; 64];
        (r[0], r[1], r[11]) = (0xFF, 0x0E, power);
        r
    }

    /// 規格範例：3748 mV；舊內容與上一次的電量都不能用來判斷連線。
    #[test]
    fn stinger_core_reports_a_voltage() {
        let stale = padded(&[0xFF, 0x01, 0x00], 64);
        let mut link = Script::new()
            .expect_feature(&CORE_LINK)
            .fetch(0xFF, &stale)
            .fetch(0xFF, &core_reply(1, 0x0101))
            .fetch(0xFF, &core_link(1))
            .expect_feature(&CORE_LEVEL)
            .fetch(0xFF, &core_link(1))
            .fetch(0xFF, &core_reply(3, 3_748));
        let reading = only(read_as(0x0951, 0x170B, &mut link));
        assert_eq!(reading, cell_level(3_748).charging(Some(false)));
        link.finished();
        let mut off = Script::new()
            .expect_feature(&CORE_LINK)
            .fetch(0xFF, &core_link(3));
        assert_eq!(state(read_as(0x0951, 0x170B, &mut off)), State::Away);
        assert_eq!(off.sent().len(), 1);
        assert_eq!(core_power(&core_reply(6, 0)), Some(State::Discarded));
    }

    #[test]
    fn stinger_2_asks_for_the_link_first() {
        let ask = |what| [0x06, 0xFF, 0xBB, what];
        let mut link = Script::new()
            .expect(&ask(1), &[&[6, 0xFF, 0xBB, 1, 1]])
            .expect(&ask(2), &[&[6, 0xFF, 0xBB, 2, 0, 0x0F, 0x0A, 0x35]])
            .expect(&ask(3), &[&[6, 0xFF, 0xBB, 3, 2]]);
        let reading = only(read_as(0x03F0, 0x0D93, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(53), Some(true)));
        let mut off = Script::new().expect(&ask(1), &[&[6, 0xFF, 0xBB, 1, 0]]);
        assert_eq!(state(read_as(0x03F0, 0x0D93, &mut off)), State::Away);
        assert_eq!(off.sent().len(), 1);
    }

    #[test]
    fn cloud_flight_s_does_not_read_report_06() {
        let request = |what| {
            [
                0x06, 0x00, 0x02, 0x00, 0x9A, 0x00, 0x00, 0x68, 0x4A, 0x8E, 0x0A, 0, 0, 0, 0xBB,
                what,
            ]
        };
        let mut link = Script::new()
            .expect(&request(2), &[&[0x0B, 0, 0xBB, 2, 0, 0, 0, 65]])
            .expect(&request(3), &[&[0x0B, 0, 0xBB, 3, 1, 0, 0, 0]]);
        let reading = only(read_as(0x0951, 0x16EB, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(65), Some(true)));
        link.finished();
    }

    #[test]
    fn cloud_iii_asks_for_power_only_when_linked() {
        let mut link = Script::new()
            .expect(&[0x66, 0x82], &[&[0x66, 0x82, 1]])
            .expect(&[0x66, 0x8A], &[&[0x66, 0x8A, 1]])
            .expect(&[0x66, 0x89], &[&[0x66, 0x89, 1, 0, 95]]);
        let reading = only(read_as(0x03F0, 0x0C9D, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(95), Some(true)));
        let mut off = Script::new().expect(&[0x66, 0x82], &[&[0x66, 0x82, 0]]);
        assert_eq!(state(read_as(0x03F0, 0x0C9D, &mut off)), State::Away);
        assert_eq!(off.sent().len(), 1);
    }

    #[test]
    fn dart_numbers_after_another_start_are_not_a_level() {
        let level = |bytes: &[u8]| dart(&padded(bytes, 65));
        assert_eq!(
            level(&[0, 0x51, 0, 0, 3, 0x5B, 0]),
            Some(State::Level(
                crate::Reading::percent(91).charging(Some(false))
            ))
        );
        assert_eq!(level(&[0, 0x51, 0, 2, 0xEC, 5, 0]), Some(State::Away));
        assert_eq!(level(&[0, 0x52]), None);
        let mut link =
            Script::new().expect(&[0, 0x51], &[&padded(&[0, 0x51, 0, 0, 3, 0x5B, 1], 65)]);
        let reading = only(read_as(0x0951, 0x16E1, &mut link));
        assert_eq!(reading.charging, Some(true));
    }

    /// 剛醒來先回 FF，之後六秒固定回 40%。
    #[test]
    fn haste_2_waking_up() {
        let ask = [0x50, 0x02];
        let waking = |percent| {
            Script::new()
                .expect(&ask, &[&[0xFF, 0x01]])
                .expect(&ask, &[&[0x51, 0x02, percent, 0]])
        };
        let mut link = waking(40);
        assert_eq!(state(read_as(0x03F0, 0x0AB5, &mut link)), State::Discarded);
        let mut link = waking(72);
        assert_eq!(only(read_as(0x03F0, 0x0AB5, &mut link)).percent, Some(72));
        let mut busy = Script::new();
        for _ in 0..4 {
            busy = busy.expect(&ask, &[&[0xFF, 0x01]]);
        }
        assert_eq!(state(read_as(0x03F0, 0x0AB5, &mut busy)), State::Away);
        assert_eq!(busy.sent().len(), 4);
    }
}
