//! ASUS ROG／TUF／`ProArt`：第一個位元組 `12` 代表讀取的廠商指令，以及兩款舊耳機的 feature 訊框。

use deskkit_common::BatteryPartKind::{Case, Left, Right};
use deskkit_common::WirelessDeviceKind::{self, Headset, Keyboard, Mouse};

use crate::link::{Link, LinkResult, ask, byte, word_le};
use crate::reading::{Reading, State, cell_level, part, steps};
use crate::registry::{By, Entry, Place, Protocol, Spot};

/// 讀取。其他開頭會寫入或儲存設定，不在這個模組出現。
const READ: u8 = 0x12;

/// 查詢與解讀方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Mouse {
        id: u8,
        level: MouseLevel,
    },
    Keyboard {
        id: u8,
        gauge: Gauge,
    },
    /// Delta II、Pelta
    Headset,
    /// Cetra `SpeedNova`
    CetraSpeedNova,
    /// Cetra Open
    CetraOpen,
    StrixGo,
    TufH3,
}

/// 滑鼠電量的形式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseLevel {
    Percent,
    /// 0–4 段，在第 5 個位元組
    Steps,
    /// 0–4 段，在第 7 個位元組（Strix Carry）
    StepsLater,
}

/// 鍵盤百分比的位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gauge {
    Usual,
    Falchion,
    /// OMNI 接收器後面的型號未知，由數值範圍判斷
    Omni,
}

const WINDOW_MS: u64 = 600;
/// 鍵盤規格：六次、每次 260 毫秒。
const KEYBOARD_WINDOW_MS: u64 = 1_560;

/// 送出 `編號 12 指令`，回傳答案或「連不上」。
fn command<T>(
    link: &mut dyn Link,
    id: u8,
    what: u8,
    window_ms: u64,
    decode: impl Fn(&[u8]) -> Option<T>,
) -> LinkResult<Option<Result<T, Unreachable>>> {
    ask(link, &[id, READ, what], window_ms, |r| {
        if byte(r, 0)? != id {
            return None;
        }
        if r.get(1..3)? == [0xFF, 0xAA] {
            return Some(Err(Unreachable));
        }
        if r.get(1..3)? != [READ, what] {
            return None;
        }
        if r.get(5..7)? == [0xFF, 0xAA] {
            return Some(Err(Unreachable));
        }
        decode(r).map(Ok)
    })
}

/// 無線裝置睡眠或關機。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Unreachable;

fn settle(reply: Option<Result<State, Unreachable>>) -> State {
    match reply {
        Some(Ok(state)) => state,
        // 沒有回覆的意思與「連不上」相同
        Some(Err(Unreachable)) | None => State::Away,
    }
}

fn mouse(r: &[u8], level: MouseLevel) -> Option<State> {
    let charging = byte(r, 10)? != 0;
    let (raw, reading) = match level {
        MouseLevel::Percent => {
            let raw = byte(r, 5)?;
            (raw, Reading::percent(raw))
        }
        MouseLevel::Steps | MouseLevel::StepsLater => {
            let at = if level == MouseLevel::Steps { 5 } else { 7 };
            let raw = byte(r, at)?;
            (raw, steps(raw, 25, 4))
        }
    };
    Some(if raw == 0 && !charging {
        State::Away
    } else {
        State::of(reading.charging(Some(charging)))
    })
}

fn keyboard(r: &[u8], gauge: Gauge) -> Option<State> {
    let (usual, later) = (byte(r, 6)?, byte(r, 11)?);
    let percent = match gauge {
        Gauge::Falchion => later,
        Gauge::Omni if usual <= 10 && (11..=100).contains(&later) => later,
        Gauge::Usual | Gauge::Omni => usual,
    };
    let charging = byte(r, 9)? == 0x01;
    Some(if percent == 0 && !charging {
        State::Silent
    } else {
        State::of(Reading::percent(percent).charging(Some(charging)))
    })
}

fn headset(link: &mut dyn Link) -> LinkResult<State> {
    let level = command(link, 0xCC, 0x07, WINDOW_MS, |r| byte(r, 6))?;
    let Some(Ok(percent)) = level else {
        return Ok(State::Away);
    };
    let charging = command(link, 0xCC, 0x08, WINDOW_MS, |r| byte(r, 5))?;
    let charging = charging.and_then(Result::ok).map(|v| v == 1);
    if percent == 0 && charging != Some(true) {
        return Ok(State::Silent);
    }
    Ok(State::of(Reading::percent(percent).charging(charging)))
}

/// 左、右、充電盒；`0`、超過 100 為未知，兩耳都沒有數值代表在盒中或關機。
fn buds(levels: [u8; 3], charging: [Option<bool>; 3]) -> State {
    let present = |v: u8| (1..=100).contains(&v);
    if !present(levels[0]) && !present(levels[1]) {
        return State::Away;
    }
    let one = |kind, i: usize| {
        let level = if present(levels[i]) { levels[i] } else { 0xFF };
        part(kind, level, charging[i])
    };
    State::of(Reading::from_parts(vec![
        one(Left, 0),
        one(Right, 1),
        one(Case, 2),
    ]))
}

fn three(r: &[u8]) -> Option<[u8; 3]> {
    Some([byte(r, 6)?, byte(r, 7)?, byte(r, 8)?])
}

fn cetra_speednova(link: &mut dyn Link) -> LinkResult<State> {
    let Some(Ok(levels)) = command(link, 0xCC, 0x07, WINDOW_MS, three)? else {
        return Ok(State::Away);
    };
    let charging = command(link, 0xCC, 0x08, WINDOW_MS, |r| byte(r, 5))?.and_then(Result::ok);
    // 規格只說這兩個位元代表「有一耳在充電」，沒有說是哪一耳
    let state = match charging.map(|v| v & 0x03) {
        Some(0) => Some(false),
        Some(3) => Some(true),
        _ => None,
    };
    Ok(buds(levels, [state, state, None]))
}

fn cetra_open(link: &mut dyn Link) -> LinkResult<State> {
    let Some(Ok(levels)) = command(link, 0xCC, 0x12, WINDOW_MS, three)? else {
        return Ok(State::Away);
    };
    let state = command(link, 0xCC, 0x11, WINDOW_MS, |r| {
        let bits = byte(r, 5)?;
        Some([bits & 1 != 0, bits & 2 != 0, byte(r, 6)? == 1])
    })?;
    let charging = state
        .and_then(Result::ok)
        .map_or([None; 3], |s| s.map(Some));
    Ok(buds(levels, charging))
}

fn strix_go(r: &[u8]) -> State {
    if byte(r, 0) != Some(0xFF) {
        return State::Silent;
    }
    let (Some(valid), Some(state), Some(millivolts)) = (byte(r, 1), byte(r, 9), word_le(r, 11))
    else {
        return State::Silent;
    };
    match valid {
        0x1B if millivolts != 0 => {}
        0x00 => return State::Away,
        _ => return State::Silent,
    }
    State::of(cell_level(millivolts).charging(Some(state == 0x0A)))
}

/// `None` 代表數值還沒準備好，要再問一次。
fn tuf_h3(r: &[u8]) -> Option<State> {
    if !r.starts_with(&[0xFF, 0x12]) || byte(r, 4)? != 0xFE {
        return Some(State::Silent);
    }
    let (state, millivolts) = (byte(r, 9)?, word_le(r, 11)?);
    match (state, millivolts) {
        (0x0A, _) => None,
        (_, 0) => Some(State::Away),
        _ => Some(State::of(
            cell_level(millivolts).charging(Some(state == 0x05)),
        )),
    }
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    match style {
        Style::Mouse { id, level } => {
            command(link, id, 0x07, WINDOW_MS, |r| mouse(r, level)).map(settle)
        }
        Style::Keyboard { id, gauge } => {
            command(link, id, 0x01, KEYBOARD_WINDOW_MS, |r| keyboard(r, gauge)).map(settle)
        }
        Style::Headset => headset(link),
        Style::CetraSpeedNova => cetra_speednova(link),
        Style::CetraOpen => cetra_open(link),
        Style::StrixGo => {
            link.set_feature(&[0xFF, 0x08, 0x00, 0xFD, 0x04, 0x12, 0xF1, 0x03, 0x52, 0x01])?;
            link.pause(50)?;
            Ok(strix_go(&link.get_feature(0xFF)?))
        }
        Style::TufH3 => {
            for _ in 0..3 {
                link.set_feature(&[0xFF, 0x07, 0x00, 0xFD, 0x04, 0x0C, 0xF1, 0x02, 0x01])?;
                link.pause(50)?;
                if let Some(state) = tuf_h3(&link.get_feature(0xFF)?) {
                    return Ok(state);
                }
            }
            Ok(State::Silent)
        }
    }
}

const ASUS: u16 = 0x0B05;

type MouseRow = (&'static str, Option<u16>, Option<u16>, u8, MouseLevel);

pub fn entries() -> Vec<Entry> {
    use MouseLevel::{Percent, Steps, StepsLater};
    // 規格寫「64 位元組加報告 ID」；有編號的報告可能已包含在 64 之內
    const PLAIN: Option<(u16, u16)> = Some((65, 65));
    const NUMBERED: Option<(u16, u16)> = Some((64, 65));
    const FEATURE: Option<(u16, u16)> = Some((64, 64));
    let new = |product, name, kind: WirelessDeviceKind, style, spot, by| {
        let entry = Entry::new(
            (ASUS, product),
            ("ASUS", name),
            kind,
            Protocol::Asus(style),
            Place::One(spot),
        );
        if by == By::Cable {
            entry.cable()
        } else {
            entry
        }
    };
    let on = |number| Spot::pages(0xFF00, 0xFF01).mi(number).both(0x00, PLAIN);
    let mut all = Vec::new();
    // 名稱、無線、有線、介面、電量形式
    let mice: [MouseRow; 26] = [
        ("ProArt Mouse MD301", Some(0x1CD3), Some(0x1CD5), 3, Percent),
        ("MD200", Some(0x1A24), None, 2, Percent),
        ("ROG Chakram", Some(0x18E5), Some(0x18E3), 0, Steps),
        ("ROG Chakram X", Some(0x1A1A), Some(0x1A18), 0, Percent),
        ("ROG Gladius II Wireless", Some(0x18A0), None, 2, Steps),
        (
            "ROG Gladius III Wireless",
            Some(0x197F),
            Some(0x197D),
            0,
            Percent,
        ),
        (
            "ROG Gladius III Aimpoint",
            Some(0x1A72),
            Some(0x1A70),
            0,
            Percent,
        ),
        (
            "ROG Gladius III EVA-02",
            Some(0x1B0C),
            Some(0x1B0A),
            0,
            Percent,
        ),
        (
            "ROG Harpe Ace Aim Lab",
            Some(0x1A94),
            Some(0x1A92),
            0,
            Percent,
        ),
        ("ROG Harpe Ace Extreme", None, Some(0x1B67), 0, Percent),
        ("ROG Harpe Ace Mini", None, Some(0x1B63), 0, Percent),
        ("ROG Harpe II Ace", None, Some(0x1C69), 0, Percent),
        ("ROG Keris Wireless", Some(0x1960), Some(0x195E), 0, Steps),
        (
            "ROG Keris Wireless EVA",
            Some(0x1A59),
            Some(0x1A57),
            0,
            Steps,
        ),
        (
            "ROG Keris Wireless Aimpoint",
            Some(0x1A68),
            Some(0x1A66),
            0,
            Percent,
        ),
        ("ROG Keris II Ace", None, Some(0x1B16), 0, Percent),
        ("ROG Keris II Origin", None, Some(0x1C0C), 0, Percent),
        ("ROG Keris II Origin KJP", None, Some(0x1D4C), 0, Percent),
        ("ROG Pugio II", Some(0x1908), Some(0x1906), 0, Steps),
        ("ROG Spatha X", Some(0x1979), Some(0x1977), 0, Percent),
        ("ROG Strix Carry", Some(0x18B4), None, 1, StepsLater),
        (
            "ROG Strix Impact II Wireless",
            Some(0x1949),
            Some(0x1947),
            0,
            Steps,
        ),
        ("TUF Gaming M4 Wireless", Some(0x19F4), None, 0, Percent),
        (
            "TUF Gaming Mini Miku",
            Some(0x1C57),
            Some(0x1C56),
            0,
            Percent,
        ),
        ("TX Gaming Mouse", Some(0x1A8D), None, 0, Percent),
        (
            "TX Gaming Mouse Mini",
            Some(0x1AF5),
            Some(0x1AF3),
            0,
            Percent,
        ),
    ];
    for (name, radio, cable, number, level) in mice {
        let style = Style::Mouse { id: 0x00, level };
        all.extend(radio.map(|p| new(p, name, Mouse, style, on(number), By::Radio)));
        all.extend(cable.map(|p| new(p, name, Mouse, style, on(number), By::Cable)));
    }
    let relayed = Style::Mouse {
        id: 0x03,
        level: Percent,
    };
    let omni_keyboard = Style::Keyboard {
        id: 0x02,
        gauge: Gauge::Omni,
    };
    all.extend([
        new(
            0x1AD0,
            "ROG Harpe II",
            Mouse,
            relayed,
            Spot::pages(0xFF00, 0xFF01).mi(2).both(0x03, NUMBERED),
            By::Radio,
        ),
        new(
            0x1ACE,
            "ROG 無線滑鼠",
            Mouse,
            relayed,
            Spot::page(0xFF01).mi(2).col(3).both(0x03, NUMBERED),
            By::Radio,
        ),
        new(
            0x1ACE,
            "ROG 無線鍵盤",
            Keyboard,
            omni_keyboard,
            Spot::page(0xFF00).mi(2).col(2).both(0x02, NUMBERED),
            By::Radio,
        ),
    ]);

    let keys = |gauge, id| Style::Keyboard { id, gauge };
    let relay = Spot::pages(0xFF00, 0xFF01).mi(2).both(0x02, NUMBERED);
    let hall = new(
        0x1C10,
        "ROG Azoth 96 HE",
        Keyboard,
        keys(Gauge::Usual, 0),
        on(1),
        By::Cable,
    );
    let omni = new(
        0x1AD0,
        "ROG 無線鍵盤",
        Keyboard,
        keys(Gauge::Usual, 2),
        relay,
        By::Radio,
    );
    let talk = Spot::exact(0xFF00, 0x0001).mi(3).both(0xCC, None);
    let style = Style::Headset;
    all.extend([
        hall.observed(),
        omni.observed(),
        new(0x1E6B, "ROG Delta II PBZ", Headset, style, talk, By::Radio).observed(),
        new(0x1B82, "ROG Pelta", Headset, style, talk, By::Cable).observed(),
    ]);

    let anywhere = Spot::page(0xFF00).both(0x00, PLAIN);
    let (usual, falchion) = (Gauge::Usual, Gauge::Falchion);
    for (name, product, spot, gauge, by) in [
        ("ROG Azoth", 0x1A85, on(1), usual, By::Radio),
        ("ROG Azoth", 0x1A83, on(1), usual, By::Cable),
        ("ROG Azoth Extreme", 0x1B3F, on(1), usual, By::Radio),
        ("ROG Azoth Extreme SE", 0x1CEF, on(1), usual, By::Radio),
        ("ROG Azoth X", 0x1C25, on(1), usual, By::Radio),
        ("ROG Azoth X", 0x1C24, on(1), usual, By::Cable),
        ("ROG Claymore II", 0x196B, anywhere, usual, By::Radio),
        ("ROG Falchion", 0x193E, on(1), falchion, By::Radio),
        ("ROG Falchion", 0x193C, on(1), falchion, By::Cable),
        ("ROG Falchion RX", 0x1B04, anywhere, falchion, By::Radio),
        (
            "ROG Strix Scope II 96 Wireless",
            0x1AAE,
            on(1),
            usual,
            By::Radio,
        ),
        ("ROG Strix Scope II 96 RX", 0x1B78, on(1), usual, By::Radio),
        (
            "ROG Strix Scope RX TKL Wireless",
            0x1A07,
            anywhere,
            usual,
            By::Radio,
        ),
    ] {
        let style = Style::Keyboard { id: 0x00, gauge };
        all.push(new(product, name, Keyboard, style, spot, by));
    }

    let feature = Spot::vendor().feat(0xFF, FEATURE);
    all.extend([
        new(
            0x1CAC,
            "ROG Cetra Open Wireless",
            Headset,
            Style::CetraOpen,
            talk,
            By::Radio,
        )
        .observed(),
        new(
            0x1AD3,
            "ROG Cetra True Wireless SpeedNova",
            Headset,
            Style::CetraSpeedNova,
            talk,
            By::Radio,
        ),
        new(
            0x1AFA,
            "ROG Delta II",
            Headset,
            Style::Headset,
            talk,
            By::Radio,
        ),
        new(
            0x1D41,
            "ROG Delta II KJP",
            Headset,
            Style::Headset,
            talk,
            By::Radio,
        ),
        new(
            0x1B84,
            "ROG Pelta",
            Headset,
            Style::Headset,
            talk,
            By::Radio,
        ),
        new(
            0x18D6,
            "ROG Strix Go 2.4",
            Headset,
            Style::StrixGo,
            feature,
            By::Radio,
        ),
        new(
            0x18D7,
            "ROG Strix Go 2.4",
            Headset,
            Style::StrixGo,
            feature,
            By::Cable,
        ),
        new(
            0x1963,
            "TUF Gaming H3 Wireless",
            Headset,
            Style::TufH3,
            feature,
            By::Radio,
        )
        .observed(),
    ]);
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, entry, only, padded, read_as, read_entry, state};

    fn full(bytes: &[u8]) -> Vec<u8> {
        padded(bytes, 65)
    }

    /// 規格範例 1、2。
    #[test]
    fn mice_report_percent_or_steps() {
        let mut link = Script::new().expect(
            &[0x00, 0x12, 0x07],
            &[&full(&[0, 0x12, 7, 0, 0, 0x50, 3, 0x1E, 0x3C, 0x0F, 0])],
        );
        let reading = only(read_as(ASUS, 0x1A94, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(80), Some(false)));

        let mut link = Script::new().expect(&[0x00, 0x12, 0x07], &[&full(&[0, 0x12, 7, 0, 0, 3])]);
        let reading = only(read_as(ASUS, 0x1960, &mut link));
        assert_eq!(
            reading,
            Reading::percent(75).estimated().charging(Some(false))
        );
        // Strix Carry 的段數在另一個位置
        let carry = full(&[0, 0x12, 7, 0, 0, 9, 9, 2]);
        assert_eq!(
            mouse(&carry, MouseLevel::StepsLater),
            Some(State::Level(
                Reading::percent(50).estimated().charging(Some(false))
            ))
        );
    }

    /// 規格範例 3。
    #[test]
    fn omni_receiver_serves_a_mouse_and_a_keyboard() {
        let mouse = entry(ASUS, 0x1ACE, 0);
        let mut link =
            Script::new().expect(&[0x03, 0x12, 0x07], &[&padded(&[0x03, 0xFF, 0xAA], 64)]);
        assert_eq!(
            state(read_entry(mouse, crate::Bus::Usb, &[], &mut link)),
            State::Away
        );
        let gauge = [2, 0x12, 1, 0, 0, 0, 8, 3, 0, 0, 0, 0x52];
        assert!(matches!(
            keyboard(&gauge, Gauge::Omni),
            Some(State::Level(r)) if r.percent == Some(82)
        ));
        let direct = [2, 0x12, 1, 0, 0, 0, 65, 3, 0, 0, 0, 0];
        assert!(matches!(
            keyboard(&direct, Gauge::Omni),
            Some(State::Level(r)) if r.percent == Some(65)
        ));
    }

    /// 規格範例 4、5。
    #[test]
    fn keyboards() {
        let azoth = full(&[0, 0x12, 1, 0, 0, 0, 0x41, 3, 0, 1]);
        let mut link = Script::new().expect(&[0x00, 0x12, 0x01], &[&azoth]);
        let reading = only(read_as(ASUS, 0x1A85, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(65), Some(true)));
        let falchion = full(&[0, 0x12, 1, 0, 0, 0, 8, 3, 0, 0, 0, 0x52]);
        let mut link = Script::new().expect(&[0x00, 0x12, 0x01], &[&falchion]);
        assert_eq!(only(read_as(ASUS, 0x193E, &mut link)).percent, Some(82));
    }

    /// 規格範例 6；不同指令的回覆會交錯到達。
    #[test]
    fn pelta_with_interleaved_answers() {
        let level = full(&[0xCC, 0x12, 7, 0, 0, 0, 0x5A]);
        let power = full(&[0xCC, 0x12, 8, 0, 0, 0]);
        let mut link = Script::new()
            .expect(&[0xCC, 0x12, 0x07], &[&power, &level])
            .expect(&[0xCC, 0x12, 0x08], &[&power]);
        let reading = only(read_as(ASUS, 0x1B84, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(90), Some(false)));
        let mut link = Script::new().expect(
            &[0xCC, 0x12, 0x07],
            &[&full(&[0xCC, 0x12, 7, 0, 0, 0, 0xFE])],
        );
        assert_eq!(state(read_as(ASUS, 0x1B84, &mut link)), State::Silent);
    }

    #[test]
    fn earbuds_with_case() {
        let mut link = Script::new()
            .expect(
                &[0xCC, 0x12, 0x12],
                &[&full(&[0xCC, 0x12, 0x12, 0, 0, 0, 80, 60, 40])],
            )
            .expect(
                &[0xCC, 0x12, 0x11],
                &[&full(&[0xCC, 0x12, 0x11, 0, 0, 0x02, 1])],
            );
        let reading = only(read_as(ASUS, 0x1CAC, &mut link));
        // 右耳在充電，主要電量取左耳
        assert_eq!((reading.percent, reading.charging), (Some(80), Some(false)));
        assert_eq!(reading.parts[2], part(Case, 40, Some(true)));
        assert_eq!(buds([0, 0xFF, 50], [None; 3]), State::Away);
    }

    /// 規格範例 7。
    #[test]
    fn older_headsets_by_voltage() {
        let report = [0xFF, 0x1B, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xD8, 0x0E];
        assert_eq!(
            strix_go(&report),
            State::Level(Reading::percent(40).estimated().charging(Some(false)))
        );
        assert_eq!(
            strix_go(&[0xFF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            State::Away
        );
        assert_eq!(strix_go(&report[..12]), State::Silent);
        let h3 = [0xFF, 0x12, 0, 0, 0xFE, 0, 0, 0, 0, 5, 0, 0xD8, 0x0E];
        assert_eq!(
            tuf_h3(&h3),
            Some(State::Level(
                Reading::percent(40).estimated().charging(Some(true))
            ))
        );
        let mut waiting = h3;
        waiting[9] = 0x0A;
        assert_eq!(tuf_h3(&waiting), None);
        assert_eq!(tuf_h3(&[0xFF, 0x13]), Some(State::Silent));
    }

    #[test]
    fn idle_mice_are_not_empty() {
        assert_eq!(
            mouse(&full(&[0, 0x12, 7]), MouseLevel::Percent),
            Some(State::Away)
        );
        assert_eq!(mouse(&[0, 0x12, 7], MouseLevel::Percent), None);
        assert_eq!(keyboard(&[0, 0x12, 1], Gauge::Usual), None);
    }
}
