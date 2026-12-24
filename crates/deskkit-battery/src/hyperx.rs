//! `HyperX`：各產品的格式彼此無關，逐一處理。全部都是讀取。

use deskkit_common::WirelessDeviceKind::{self, Headset, Mouse};

use crate::link::{Link, LinkResult, ask, ask_any_pipe, body, byte, word_be};
use crate::reading::{Reading, State, cell_level};
use crate::registry::{Entry, Place, Protocol, Spot};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    CloudII,
    CloudIIKingston,
    CloudIII,
    CloudIIIS,
    /// Cloud Alpha 2；Pulsefire Haste 2 使用相同的查詢
    CloudAlpha2,
    CloudAlpha,
    CloudFlight,
    Haste2,
    Haste,
}

pub(crate) const WINDOW_MS: u64 = 600;

/// 問一題，回覆必須以 `start` 開頭，取第 `at` 個位元組。
pub(crate) fn value(
    link: &mut dyn Link,
    request: &[u8],
    start: &[u8],
    at: usize,
) -> LinkResult<Option<u8>> {
    ask_any_pipe(link, request, WINDOW_MS, |r| {
        r.starts_with(start).then(|| byte(r, at))?
    })
}

pub(crate) fn level_with(percent: Option<u8>, charging: Option<bool>) -> State {
    match percent {
        // 0 代表關機或還沒有數值
        Some(0) | None => State::Away,
        Some(percent) => State::of(Reading::percent(percent).charging(charging)),
    }
}

fn cloud_ii(link: &mut dyn Link) -> LinkResult<State> {
    let level = value(
        link,
        &[0x06, 0xFF, 0xBB, 0x02],
        &[0x06, 0xFF, 0xBB, 0x02],
        7,
    )?;
    if matches!(level, None | Some(0)) {
        return Ok(State::Away);
    }
    let power = value(
        link,
        &[0x06, 0xFF, 0xBB, 0x03],
        &[0x06, 0xFF, 0xBB, 0x03],
        4,
    )?;
    Ok(level_with(level, power.map(|v| v == 1)))
}

/// Kingston 時期的問法：請求在報告 06，回覆在報告 0B。
pub(crate) fn cloud_ii_kingston_value(
    link: &mut dyn Link,
    what: u8,
    at: usize,
) -> LinkResult<Option<u8>> {
    let request = [
        0x06, 0x00, 0x02, 0x00, 0x9A, 0x00, 0x00, 0x68, 0x4A, 0x8E, 0x0A, 0x00, 0x00, 0x00, 0xBB,
        what,
    ];
    ask_any_pipe(link, &request, WINDOW_MS, |r| {
        (byte(r, 0)? == 0x0B && r.get(2..4)? == [0xBB, what]).then(|| byte(r, at))?
    })
}

/// 滑鼠剛醒來時先回 FF 開頭的報告，隔 30 毫秒再問；開機後前 6 秒固定回 40%，不採用。
fn haste_2(link: &mut dyn Link) -> LinkResult<State> {
    let mut waking = false;
    for _ in 0..4 {
        let reply = ask_any_pipe(link, &[0x50, 0x02], WINDOW_MS, |r| match *r {
            [0x51, 0x02, percent, state, ..] => Some(Some((percent, state))),
            [0xFF, ..] => Some(None),
            _ => None,
        })?;
        match reply {
            None => return Ok(State::Silent),
            Some(None) => waking = true,
            Some(Some((40, _))) if waking => return Ok(State::Discarded),
            Some(Some((percent, state))) => return Ok(pulsefire(percent, state)),
        }
        link.pause(30)?;
    }
    Ok(State::Away)
}

fn cloud_ii_kingston(link: &mut dyn Link) -> LinkResult<State> {
    let mut query = |what, at| -> LinkResult<Option<u8>> {
        // 公開來源在每次詢問前先讀一次輸入報告 06；內容不使用，失敗也不影響
        let _ = link.get_input(0x06);
        link.pause(100)?;
        cloud_ii_kingston_value(link, what, at)
    };
    let level = query(0x02, 7)?;
    if matches!(level, None | Some(0)) {
        return Ok(State::Away);
    }
    let power = query(0x03, 4)?;
    Ok(level_with(level, power.map(|v| matches!(v, 1 | 2))))
}

pub(crate) fn cloud_iii(r: &[u8]) -> Option<State> {
    let [0x66, 0x89, a, b, percent, ..] = *r else {
        return None;
    };
    Some(if a == 0 && b == 0 {
        State::Away
    } else {
        level_with(Some(percent), None)
    })
}

fn cloud_iii_s(link: &mut dyn Link) -> LinkResult<State> {
    // 第 3 個位元組的 01 是讀取；00 是寫入，不得使用
    let mut query = |what| {
        let head = [0x0C, 0x02, 0x03, 0x01, 0x00, what];
        value(link, &head, &head, 6)
    };
    match query(0x02)? {
        Some(0x02) => {}
        Some(0x00) => return Ok(State::Away),
        _ => return Ok(State::Silent),
    }
    let level = query(0x06)?;
    if level == Some(0xFF) {
        return Ok(State::Away);
    }
    let charging = match query(0x48)? {
        Some(0) => Some(false),
        Some(1) => Some(true),
        _ => None,
    };
    Ok(level_with(level, charging))
}

fn cloud_alpha_2(link: &mut dyn Link) -> LinkResult<State> {
    if value(link, &[0x52, 0x01], &[0x53, 0x01], 2)? == Some(0) {
        return Ok(State::Away);
    }
    let state = ask_any_pipe(link, &[0x50, 0x02], WINDOW_MS, |r| {
        let [0x51, 0x02, percent, charging, ..] = *r else {
            return None;
        };
        Some(level_with(Some(percent), Some(charging == 1)))
    })?;
    Ok(state.unwrap_or(State::Silent))
}

fn cloud_alpha(link: &mut dyn Link) -> LinkResult<State> {
    let mut query = |what| {
        let head = [0x21, 0xBB, what];
        value(link, &head, &head, 3)
    };
    match query(0x03)? {
        None => return Ok(State::Silent),
        Some(0x01) => return Ok(State::Away),
        Some(_) => {}
    }
    let level = query(0x0B)?;
    let power = query(0x0C)?;
    Ok(level_with(level, power.map(|v| v == 1)))
}

fn cloud_flight(r: &[u8]) -> Option<State> {
    if !r.starts_with(&[0x21, 0xFF, 0x05]) || !matches!(r.len(), 15 | 20) {
        return None;
    }
    Some(match word_be(r, 3)? {
        0 | 4_701.. => State::Silent,
        4_116.. => State::of(Reading::unknown_level(Some(true))),
        millivolts => State::of(cell_level(millivolts).charging(Some(false))),
    })
}

/// 百分比與狀態（1 充電、2 已滿）。
fn pulsefire(percent: u8, state: u8) -> State {
    let charging = match state {
        0 => Some(false),
        1 | 2 => Some(true),
        _ => None,
    };
    level_with(Some(percent), charging)
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    let state = match style {
        Style::CloudII => return cloud_ii(link),
        Style::CloudIIKingston => return cloud_ii_kingston(link),
        Style::CloudIIIS => return cloud_iii_s(link),
        Style::CloudAlpha2 => return cloud_alpha_2(link),
        Style::CloudAlpha => return cloud_alpha(link),
        Style::CloudIII => ask_any_pipe(link, &[0x66, 0x89], WINDOW_MS, cloud_iii)?,
        Style::CloudFlight => {
            // 規格限定中斷管道
            let mut request = [0; 20];
            request[..3].copy_from_slice(&[0x21, 0xFF, 0x05]);
            ask(link, &request, 700, cloud_flight)?
        }
        Style::Haste2 => return haste_2(link),
        Style::Haste => ask_any_pipe(link, &[0x00, 0x51], WINDOW_MS, |r| {
            let [0x51, 0x00, _, _, percent, state, ..] = *body(r) else {
                return None;
            };
            Some(pulsefire(percent, state))
        })?,
    };
    Ok(state.unwrap_or(State::Silent))
}

pub fn entries() -> Vec<Entry> {
    const HP: u16 = 0x03F0;
    const KINGSTON: u16 = 0x0951;
    let new = |vendor, product, name, kind: WirelessDeviceKind, style, spot| {
        Entry::new(
            (vendor, product),
            ("HyperX", name),
            kind,
            Protocol::HyperX(style),
            Place::One(spot),
        )
    };
    let headset =
        |vendor, product, name, style, spot| new(vendor, product, name, Headset, style, spot);
    let alpha_2 = Spot::exact(0xFF13, 0xFF00)
        .mi(2)
        .out(0x50, None)
        .answer(0x51, None);
    let alpha = Spot::exact(0xFF43, 0x0202).mi(3).both(0x21, None);
    let flight = Spot::vendor().usage(0x0303).both(0x21, Some((20, 20)));
    let core = Spot::exact(0xFF13, 0x0001).both(0x66, None);
    let cloud_2 = Spot::exact(0xFF90, 0x0303).mi(0).both(0x06, None);
    let kingston = Spot::exact(0xFF13, 0x0001)
        .out(0x06, None)
        .answer(0x0B, None);
    let cloud_3s = Spot::exact(0x01C0, 0x0001).mi(3).both(0x0C, None);
    let haste_2 = Spot::page(0xFF00)
        .mi(2)
        .out(0x50, Some((64, 64)))
        .answer(0x51, Some((64, 64)));
    let haste = Spot::exact(0xFF00, 0x0001).mi(2).both(0x00, Some((65, 65)));
    vec![
        headset(
            HP,
            0x08BE,
            "Cloud Alpha 2 Wireless",
            Style::CloudAlpha2,
            alpha_2,
        ),
        headset(HP, 0x098D, "Cloud Alpha Wireless", Style::CloudAlpha, alpha),
        headset(KINGSTON, 0x16C4, "Cloud Flight", Style::CloudFlight, flight),
        headset(KINGSTON, 0x1723, "Cloud Flight", Style::CloudFlight, flight),
        headset(HP, 0x0995, "Cloud II Core Wireless", Style::CloudIII, core).observed(),
        headset(HP, 0x0795, "Cloud II Core Wireless", Style::CloudIII, core).observed(),
        headset(HP, 0x0696, "Cloud II Wireless", Style::CloudII, cloud_2),
        headset(HP, 0x018B, "Cloud II Wireless", Style::CloudII, cloud_2),
        headset(
            KINGSTON,
            0x1718,
            "Cloud II Wireless",
            Style::CloudIIKingston,
            kingston,
        ),
        headset(
            HP,
            0x02CC,
            "Cloud III S Wireless",
            Style::CloudIIIS,
            cloud_3s,
        ),
        headset(
            HP,
            0x06BE,
            "Cloud III S Wireless",
            Style::CloudIIIS,
            cloud_3s,
        ),
        new(
            HP,
            0x0D97,
            "Pulsefire Haste 2 Wireless",
            Mouse,
            Style::Haste2,
            haste_2,
        )
        .observed(),
        new(
            HP,
            0x0F98,
            "Pulsefire Haste 2 Wireless",
            Mouse,
            Style::Haste2,
            haste_2,
        )
        .observed(),
        new(
            HP,
            0x028E,
            "Pulsefire Haste Wireless",
            Mouse,
            Style::Haste,
            haste,
        )
        .observed(),
        new(
            HP,
            0x048E,
            "Pulsefire Haste Wireless",
            Mouse,
            Style::Haste,
            haste,
        )
        .observed()
        .cable(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    /// 規格範例 1。
    #[test]
    fn cloud_ii_hp() {
        let mut link = Script::new()
            .expect(
                &[0x06, 0xFF, 0xBB, 0x02],
                &[&padded(
                    &[0x06, 0xFF, 0xBB, 0x02, 0x00, 0x80, 0x0F, 0x50],
                    52,
                )],
            )
            .expect(
                &[0x06, 0xFF, 0xBB, 0x03],
                &[&padded(&[0x06, 0xFF, 0xBB, 0x03, 0x01], 52)],
            );
        let reading = only(read_as(0x03F0, 0x0696, &mut link));
        link.finished();
        assert_eq!((reading.percent, reading.charging), (Some(80), Some(true)));
    }

    #[test]
    fn cloud_ii_kingston_reads_the_input_report_first() {
        let request = |what| {
            [
                0x06, 0x00, 0x02, 0x00, 0x9A, 0x00, 0x00, 0x68, 0x4A, 0x8E, 0x0A, 0, 0, 0, 0xBB,
                what,
            ]
        };
        let mut link = Script::new()
            .fetch(0x06, &[0x06])
            .expect(&request(2), &[&[0x0B, 0, 0xBB, 2, 0, 0, 0, 65]])
            .fetch(0x06, &[0x06])
            .expect(&request(3), &[&[0x0B, 0, 0xBB, 3, 2, 0, 0, 0]]);
        let reading = only(read_as(0x0951, 0x1718, &mut link));
        link.finished();
        assert_eq!((reading.percent, reading.charging), (Some(65), Some(true)));
    }

    /// 規格範例 2。
    #[test]
    fn cloud_iii_level_or_off() {
        assert_eq!(
            cloud_iii(&[0x66, 0x89, 1, 0, 0x5F]),
            Some(State::Level(Reading::percent(95)))
        );
        assert_eq!(cloud_iii(&[0x66, 0x89, 0, 0, 0]), Some(State::Away));
        assert_eq!(cloud_iii(&[0x66, 0x89]), None);
    }

    /// 規格範例 3；確認送出的一律是讀取。
    #[test]
    fn cloud_iii_s_only_reads() {
        let head = |what, value| padded(&[0x0C, 2, 3, 1, 0, what, value, 0x0F, 0x0A], 64);
        let mut link = Script::new()
            .expect(&[0x0C, 2, 3, 1, 0, 0x02], &[&head(2, 2)])
            .expect(&[0x0C, 2, 3, 1, 0, 0x06], &[&head(2, 2), &head(6, 0x46)])
            .expect(&[0x0C, 2, 3, 1, 0, 0x48], &[&head(0x48, 0)]);
        let reading = only(read_as(0x03F0, 0x02CC, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(70), Some(false)));
        assert!(link.sent().iter().all(|r| r[3] == 1));
    }

    /// 規格範例 4；拒絕與確認都不是答案。
    #[test]
    fn cloud_alpha_2_level() {
        let reply = [0x51, 0x02, 0x4B, 0x01, 0x1C, 0x00, 0x32, 0x0F];
        let mut link = Script::new()
            .expect(&[0x52, 0x01], &[&[0x53, 0x01, 0x01]])
            .expect(&[0x50, 0x02], &[&[0xFF, 0x01], &[0xFF, 0x02], &reply]);
        let reading = only(read_as(0x03F0, 0x08BE, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(75), Some(true)));
        let mut off = Script::new().expect(&[0x52, 0x01], &[&[0x53, 0x01, 0x00]]);
        assert_eq!(state(read_as(0x03F0, 0x08BE, &mut off)), State::Away);
        off.finished();
    }

    /// 規格範例 5 與各電壓區段。
    #[test]
    fn cloud_flight_voltage() {
        let mut request = [0; 20];
        request[..3].copy_from_slice(&[0x21, 0xFF, 0x05]);
        let mut link =
            Script::new().expect(&request, &[&padded(&[0x21, 0xFF, 0x05, 0x0F, 0x3C], 20)]);
        let reading = only(read_as(0x0951, 0x16C4, &mut link));
        assert_eq!(
            reading,
            Reading::percent(60).estimated().charging(Some(false))
        );
        let at = |mv: u16| {
            let [high, low] = mv.to_be_bytes();
            cloud_flight(&padded(&[0x21, 0xFF, 0x05, high, low], 20))
        };
        assert_eq!(at(0), Some(State::Silent));
        assert_eq!(at(4_800), Some(State::Silent));
        assert_eq!(
            at(4_116),
            Some(State::Level(Reading::unknown_level(Some(true))))
        );
        assert!(matches!(at(4_100), Some(State::Level(r)) if r.percent == Some(90)));
        assert_eq!(cloud_flight(&[0x21, 0xFF, 0x05, 0x0F, 0x3C]), None);
    }

    /// 規格範例 6。
    #[test]
    fn pulsefire_haste() {
        let mut link = Script::new().expect(
            &[0x00, 0x51],
            &[&padded(&[0x00, 0x51, 0, 0, 0, 0x5A, 0], 65)],
        );
        let reading = only(read_as(0x03F0, 0x028E, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(90), Some(false)));
    }

    #[test]
    fn silence_means_off_or_unknown_never_zero() {
        for product in [0x0696, 0x05B7, 0x02CC, 0x08BE, 0x098D, 0x028E, 0x0D97] {
            let result = state(read_as(0x03F0, product, &mut Script::new()));
            assert!(
                matches!(result, State::Away | State::Silent),
                "{product:04X}"
            );
        }
    }
}
