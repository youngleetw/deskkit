//! `SteelSeries` 鍵鼠與耳機。回覆的位置從第一個資料位元組算起（沒有編號的報告去掉開頭的 `00`）。

use deskkit_common::BatteryPartKind::{Left, Right};
use deskkit_common::WirelessDeviceKind::{self, Headset, Keyboard, Mouse};

use crate::link::{Link, LinkResult, ask_any_pipe, body, byte};
use crate::reading::{Reading, State, part, share, steps};
use crate::registry::{By, Entry, Place, Protocol, Spot};

/// 查詢與解讀方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Aerox、Prime
    Aerox(By),
    /// Apex：先問是否連上
    Apex,
    Rival,
    /// 規格第 1 組
    Arctis1,
    /// 第 2 組；`link_first` 為 12AD，要先問是否連上
    Arctis7 {
        link_first: bool,
    },
    /// 第 3 組
    Arctis7Plus,
    /// 第 4 組
    Arctis9,
    /// 第 5 組
    GameBuds,
    /// 第 6 組
    Nova5,
    /// 第 7 組；四段或百分比由產品 ID 決定，不從數值猜
    Nova7 {
        in_steps: bool,
    },
    /// 第 8 組
    NovaPro,
    /// 第 9 組：Omni
    NovaOmni,
    /// 第 9 組：Elite，來源對開機狀態的位置說法不一
    NovaElite,
    /// 第 10 組：先問連線再問五段電量
    ArctisPro,
    /// Aerox 第二代：狀態與百分比分開
    AeroxGen2(By),
    /// Rival Pro
    RivalPro,
}

/// 最多讀四次、每次 150 毫秒。
const WINDOW_MS: u64 = 600;

fn query(
    link: &mut dyn Link,
    request: &[u8],
    decode: impl Fn(&[u8]) -> Option<State>,
) -> LinkResult<State> {
    let state = ask_any_pipe(link, request, WINDOW_MS, |report| decode(body(report)))?;
    Ok(state.unwrap_or(State::Silent))
}

fn query_raw(
    link: &mut dyn Link,
    request: &[u8],
    decode: impl Fn(&[u8]) -> Option<State>,
) -> LinkResult<State> {
    let state = ask_any_pipe(link, request, WINDOW_MS, decode)?;
    Ok(state.unwrap_or(State::Silent))
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    let status = [0x00, 0xB0];
    match style {
        Style::Aerox(By::Radio) => query(link, &[0x00, 0xD2], |r| aerox(r, 0xD2)),
        Style::Aerox(By::Cable) => query(link, &[0x00, 0x92], |r| aerox(r, 0x92)),
        Style::Apex => {
            let linked = ask_any_pipe(link, &[0x00, 0xBC], WINDOW_MS, |r| {
                let r = body(r);
                (byte(r, 0)? == 0xBC).then(|| byte(r, 1))?
            })?;
            match linked {
                Some(0x01) => query(link, &[0x00, 0xD2], |r| aerox(r, 0xD2)),
                Some(_) => Ok(State::Away),
                None => Ok(State::Silent),
            }
        }
        Style::AeroxGen2(by) => {
            let command = if by == By::Radio { 0xD2 } else { 0x92 };
            query(link, &[0x00, command], |r| aerox_gen_2(r, command))
        }
        // 位置 4 是備用電池，不顯示
        Style::RivalPro => query(link, &[0x00, 0x92], |r| {
            r.starts_with(&[0x92, 0x00])
                .then(|| byte(r, 2).map(|p| State::of(known(p))))?
        }),
        Style::Rival => query(link, &[0x00, 0xAA, 0x01], rival),
        Style::Arctis1 => query(link, &[0x06, 0x12], arctis_1),
        Style::Arctis7 { link_first } => {
            if link_first {
                let linked = ask_any_pipe(link, &[0x06, 0x14], WINDOW_MS, |r| {
                    r.starts_with(&[0x06, 0x14]).then(|| byte(r, 2))?
                })?;
                match linked {
                    Some(0x03) => {}
                    Some(_) => return Ok(State::Away),
                    None => return Ok(State::Silent),
                }
            }
            query(link, &[0x06, 0x18], |r| {
                r.starts_with(&[0x06, 0x18])
                    .then(|| byte(r, 2).map(|p| State::of(known(p))))?
            })
        }
        Style::Arctis7Plus => query(link, &status, arctis_7_plus),
        Style::Arctis9 => query(link, &[0x00, 0x20], arctis_9),
        Style::GameBuds => query(link, &status, gamebuds),
        Style::Nova5 => query(link, &status, nova_5),
        Style::Nova7 { in_steps } => query(link, &status, |r| nova_7(r, in_steps)),
        Style::NovaPro => query(link, &[0x06, 0xB0], nova_pro),
        Style::NovaOmni => query(link, &[0x01, 0xB0], nova_omni),
        Style::NovaElite => query(link, &[0x01, 0xB0], nova_elite),
        Style::ArctisPro => {
            let linked = ask_any_pipe(link, &[0x41, 0xAA], WINDOW_MS, |r| byte(body(r), 0))?;
            match linked {
                Some(0x04) => {}
                Some(0x02) => return Ok(State::Away),
                _ => return Ok(State::Silent),
            }
            // 回覆的 0 也可能被當成開頭的 00 去掉，因此看原本的第一個位元組
            query_raw(link, &[0x40, 0xAA], |r| {
                let ([0, level @ 1..=4, ..] | [level, ..]) = *r else {
                    return None;
                };
                (level <= 4).then(|| State::of(steps(level, 25, 4)))
            })
        }
    }
}

/// 沒有「開機中」旗標可以佐證時，0% 視為沒有資料。
fn known(percent: u8) -> Reading {
    if percent == 0 {
        Reading::default()
    } else {
        Reading::percent(percent)
    }
}

/// `D2 v` 或 `92 v`：最高位是充電中，其餘 1–21 為 5% 一格。
fn aerox(r: &[u8], command: u8) -> Option<State> {
    if byte(r, 0)? != command {
        return None;
    }
    let value = byte(r, 1)?;
    let level = value & 0x7F;
    if !(1..=21).contains(&level) {
        return Some(State::Silent);
    }
    let reading = steps(level - 1, 5, 20).charging(Some(value & 0x80 != 0));
    Some(State::of(reading))
}

/// `D2 狀態 百分比`：0 放電、1 充電、2 已滿但仍接線；FF 是還沒量到。
fn aerox_gen_2(r: &[u8], command: u8) -> Option<State> {
    let [first, state, percent, ..] = *r else {
        return None;
    };
    if first != command {
        return None;
    }
    let charging = match state {
        0 => Some(false),
        1 | 2 => Some(true),
        _ => None,
    };
    Some(match (state, percent) {
        (0, 0) => State::Away,
        (_, 0) => State::of(Reading::unknown_level(charging)),
        _ => State::of(Reading::percent(percent).charging(charging)),
    })
}

fn rival(r: &[u8]) -> Option<State> {
    let r = r.strip_prefix(&[0xAA]).unwrap_or(r);
    let (percent, charging) = (byte(r, 0)?, byte(r, 2)?);
    (percent <= 100).then(|| {
        if percent == 0 && charging == 0 {
            State::Silent
        } else {
            State::of(Reading::percent(percent).charging(Some(charging != 0)))
        }
    })
}

fn arctis_1(r: &[u8]) -> Option<State> {
    if !r.starts_with(&[0x06, 0x12]) {
        return None;
    }
    let percent = byte(r, 3)?;
    Some(if byte(r, 2)? == 0x01 {
        State::Away
    } else {
        State::of(known(percent))
    })
}

fn arctis_7_plus(r: &[u8]) -> Option<State> {
    let [0xB0, state, level, charging, ..] = *r else {
        return None;
    };
    Some(if state == 0x01 {
        State::Away
    } else {
        State::of(steps(level, 25, 4).charging(Some(charging == 0x01)))
    })
}

fn arctis_9(r: &[u8]) -> Option<State> {
    let [0xAA, 0x01, _, raw, charging, ..] = *r else {
        return None;
    };
    let level = raw.checked_sub(100).filter(|v| *v <= 54);
    let reading = level.map_or_else(Reading::default, |v| {
        Reading::percent(share(u32::from(v), 54))
    });
    Some(State::of(reading.charging(Some(charging == 0x01))))
}

fn gamebuds(r: &[u8]) -> Option<State> {
    const IN_CASE: u8 = 0x02;
    let [0xB0, _, _, left, right, left_level, right_level, ..] = *r else {
        return None;
    };
    if (left, right) == (IN_CASE, IN_CASE) {
        return Some(State::Away);
    }
    let parts = vec![part(Left, left_level, None), part(Right, right_level, None)];
    let mut reading = Reading::from_parts(parts);
    // 主要電量只看正在使用的那一耳
    if let Some(level) = match (left, right) {
        (IN_CASE, _) => Some(right_level),
        (_, IN_CASE) => Some(left_level),
        _ => None,
    } {
        reading.percent = Reading::percent(level).percent;
    }
    Some(State::of(reading))
}

fn nova_5(r: &[u8]) -> Option<State> {
    let [0xB0, state, _, percent, charging, ..] = *r else {
        return None;
    };
    Some(if state == 0x02 {
        State::Away
    } else {
        State::of(Reading::percent(percent).charging(Some(charging == 0x01)))
    })
}

fn nova_7(r: &[u8], in_steps: bool) -> Option<State> {
    let [0xB0, state, level, power, ..] = *r else {
        return None;
    };
    if state != 0x03 || power == 0x00 {
        return Some(State::Away);
    }
    let reading = if in_steps {
        steps(level, 25, 4)
    } else {
        Reading::percent(level)
    };
    let charging = match power {
        0x01 | 0x02 => Some(true),
        0x03 => Some(false),
        _ => None,
    };
    Some(State::of(reading.charging(charging)))
}

/// 開機狀態：關機、以充電線充電、使用電池。
fn powered(state: u8, reading: Reading) -> State {
    match state {
        0x01 => State::Away,
        0x02 => State::of(reading.charging(Some(true))),
        0x08 => State::of(reading.charging(Some(false))),
        _ => State::of(reading),
    }
}

fn nova_pro(r: &[u8]) -> Option<State> {
    if !r.starts_with(&[0x06, 0xB0]) {
        return None;
    }
    let (level, state) = (byte(r, 6)?, byte(r, 15)?);
    let reading = if level <= 8 {
        Reading::percent(share(u32::from(level), 8)).estimated()
    } else {
        Reading::default()
    };
    Some(powered(state, reading))
}

/// 回答中的位置 14 是電源、15 是充電；另有兩種主動送出的報告。
fn nova_elite(r: &[u8]) -> Option<State> {
    let level = |percent, charging: u8| {
        State::of(Reading::percent(percent).charging(Some(charging == 0x02)))
    };
    match *r {
        [0x07, 0xB7, percent, _, charging, ..] => Some(level(percent, charging)),
        [0x07, 0xB5, _, _, 0x01, ..] => Some(State::Away),
        [0x01, 0xB0, ..] => Some(match byte(r, 14)? {
            0x01 => State::Away,
            0x02 => level(byte(r, 6)?, 0x02),
            _ => level(byte(r, 6)?, byte(r, 15)?),
        }),
        _ => None,
    }
}

fn nova_omni(r: &[u8]) -> Option<State> {
    if !r.starts_with(&[0x01, 0xB0]) {
        return None;
    }
    Some(powered(byte(r, 15)?, Reading::percent(byte(r, 6)?)))
}

const STEEL: u16 = 0x1038;

pub fn entries() -> Vec<Entry> {
    // 沒有編號的報告預期 65；公開驅動程式寫 64，讓系統補齊，因此兩種都接受
    const LEN: Option<(u16, u16)> = Some((64, 65));
    const LEN06: Option<(u16, u16)> = Some((31, 64));
    const LEN01: Option<(u16, u16)> = Some((64, 64));
    let new = |product, name, kind: WirelessDeviceKind, style, spot| {
        Entry::new(
            (STEEL, product),
            ("SteelSeries", name),
            kind,
            Protocol::SteelSeries(style),
            Place::One(spot),
        )
    };
    let mouse = Spot::page(0xFFC0).mi(3).both(0x00, LEN);
    let mut all = Vec::new();
    let pairs: [(&str, &[u16], &[u16]); 4] = [
        ("Aerox 3 Wireless", &[0x1838, 0x1878], &[0x183A, 0x187A]),
        (
            "Aerox 5 Wireless",
            &[0x1852, 0x185C, 0x1860],
            &[0x1854, 0x185E, 0x1862],
        ),
        ("Aerox 9 Wireless", &[0x1858, 0x1874], &[0x185A, 0x1876]),
        ("Prime Wireless", &[0x1840, 0x1848], &[0x1842, 0x184A]),
    ];
    for (name, radio, cable) in pairs {
        let (on_air, plugged) = (Style::Aerox(By::Radio), Style::Aerox(By::Cable));
        all.extend(radio.iter().map(|&p| new(p, name, Mouse, on_air, mouse)));
        all.extend(
            cable
                .iter()
                .map(|&p| new(p, name, Mouse, plugged, mouse).cable()),
        );
    }
    let apex = Spot::exact(0xFFC0, 0x0001).mi(3).both(0x00, LEN);
    let rival_650 = mouse.mi(0);
    let gen_2 = |product, by| {
        let style = Style::AeroxGen2(by);
        new(product, "Aerox 3 Wireless Gen 2", Mouse, style, mouse).untested()
    };
    all.extend([
        gen_2(0x1890, By::Radio),
        gen_2(0x1892, By::Cable).cable(),
        new(
            0x1880,
            "Rival Pro",
            Mouse,
            Style::RivalPro,
            Spot::vendor().mi(2).both(0x00, LEN),
        )
        .untested(),
    ]);
    all.extend([
        new(
            0x1624,
            "Apex Pro Mini Wireless",
            Keyboard,
            Style::Apex,
            apex,
        )
        .observed(),
        new(0x1644, "Apex Pro TKL Wireless", Keyboard, Style::Apex, apex).observed(),
        new(0x1830, "Rival 3 Wireless", Mouse, Style::Rival, mouse),
        new(0x1872, "Rival 3 Wireless Gen 2", Mouse, Style::Rival, mouse),
        new(0x1726, "Rival 650 Wireless", Mouse, Style::Rival, rival_650),
        new(0x172B, "Rival 650 Wireless", Mouse, Style::Rival, rival_650).cable(),
    ]);

    let headset = |product, name, style, spot| new(product, name, Headset, style, spot);
    let old = |number| Spot::exact(0xFF43, 0x0202).mi(number).both(0x06, LEN06);
    let status = Spot::exact(0xFFC0, 0x0001).mi(3).both(0x00, LEN);
    let nova_7 = Spot::page(0xFFC0).mi(3).both(0x00, LEN);
    let arctis_9 = Spot::vendor().mi(0).both(0x00, Some((31, 65)));
    let arctis_pro = Spot::vendor().mi(0).out(0x41, LEN06);
    let nova_pro = Spot::vendor().mi(4).both(0x06, LEN06);
    let arctis_7 = |link_first| Style::Arctis7 { link_first };
    let nova = |in_steps| Style::Nova7 { in_steps };
    all.extend(vec![
        headset(0x12B3, "Arctis 1 Wireless", Style::Arctis1, old(3)),
        headset(0x12B6, "Arctis 1 Wireless Xbox", Style::Arctis1, old(3)),
        headset(0x12D5, "Arctis 7P", Style::Arctis1, old(3)),
        headset(0x12D7, "Arctis 7X", Style::Arctis1, old(3)),
        headset(0x1260, "Arctis 7 (2017)", arctis_7(false), old(5)),
        headset(0x12AD, "Arctis 7 (2019)", arctis_7(true), old(5)),
        headset(0x1252, "Arctis Pro", arctis_7(false), old(5)),
        headset(0x1280, "Arctis Pro GameDAC", arctis_7(false), old(5)),
        headset(0x220E, "Arctis 7+", Style::Arctis7Plus, status),
        headset(0x2236, "Arctis 7+ Destiny", Style::Arctis7Plus, status),
        headset(0x2212, "Arctis 7+ PS5", Style::Arctis7Plus, status),
        headset(0x2216, "Arctis 7+ Xbox", Style::Arctis7Plus, status),
        headset(0x12C2, "Arctis 9", Style::Arctis9, arctis_9),
        headset(0x12C4, "Arctis 9", Style::Arctis9, arctis_9).untested(),
        headset(0x230A, "Arctis GameBuds", Style::GameBuds, status),
        headset(0x2317, "Arctis GameBuds X", Style::GameBuds, status).observed(),
        headset(0x2269, "Arctis Nova 3P", Style::Nova5, status),
        headset(0x226D, "Arctis Nova 3X", Style::Nova5, status),
        headset(0x2232, "Arctis Nova 5", Style::Nova5, status),
        headset(0x2253, "Arctis Nova 5X", Style::Nova5, status),
        headset(0x2202, "Arctis Nova 7", nova(true), nova_7),
        headset(0x22A1, "Arctis Nova 7", nova(false), nova_7),
        headset(0x227E, "Arctis Nova 7 Gen 2", nova(false), nova_7),
        headset(0x223A, "Arctis Nova 7 Diablo IV", nova(true), nova_7),
        headset(0x22A9, "Arctis Nova 7 Diablo IV", nova(false), nova_7),
        headset(0x227A, "Arctis Nova 7 WoW", nova(true), nova_7),
        headset(0x220A, "Arctis Nova 7P", nova(true), nova_7),
        headset(0x22A7, "Arctis Nova 7P", nova(false), nova_7),
        headset(0x2298, "Arctis Nova 7P", nova(false), nova_7),
        headset(0x2206, "Arctis Nova 7X", nova(true), nova_7),
        headset(0x22A4, "Arctis Nova 7X", nova(true), nova_7),
        headset(0x2258, "Arctis Nova 7X", nova(false), nova_7),
        headset(0x229E, "Arctis Nova 7X", nova(false), nova_7),
        headset(0x22AD, "Arctis Nova 7X", nova(false), nova_7),
        headset(0x22A5, "Arctis Nova 7X", nova(false), nova_7),
        headset(0x12E0, "Arctis Nova Pro Wireless", Style::NovaPro, nova_pro),
        headset(
            0x12E5,
            "Arctis Nova Pro Wireless X",
            Style::NovaPro,
            nova_pro,
        ),
        headset(0x2255, "Arctis Nova 5X", Style::Nova5, status).observed(),
        headset(0x2264, "Arctis Nova 5X", Style::Nova5, status).observed(),
        headset(0x22AB, "Arctis Nova 7 WoW", nova(false), nova_7).observed(),
        headset(0x225D, "Arctis Nova Pro Wireless", Style::NovaPro, nova_pro).observed(),
        headset(
            0x2290,
            "Arctis Nova Pro Omni",
            Style::NovaOmni,
            Spot::exact(0xFFC0, 0x0001).mi(3).both(0x01, LEN01),
        ),
        headset(
            0x2244,
            "Arctis Nova Elite",
            Style::NovaElite,
            Spot::page(0xFFC0).mi(3).both(0x01, LEN01),
        )
        .observed()
        .untested(),
        // 查詢開頭的 41 是不是報告 ID 沒有定論：只在裝置宣告了它時才送
        headset(0x1290, "Arctis Pro Wireless", Style::ArctisPro, arctis_pro).untested(),
    ]);
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    fn answer(product: u16, request: &[u8], reply: &[u8]) -> State {
        // 沒有編號的報告在 Windows 上以 00 開頭
        let numbered = matches!(reply.first(), Some(0x01 | 0x06));
        let mut report = if numbered { Vec::new() } else { vec![0] };
        report.extend_from_slice(reply);
        let mut link = Script::new().expect(request, &[&padded(&report, 64)]);
        let result = state(read_as(STEEL, product, &mut link));
        link.finished();
        result
    }

    fn level(percent: u8, charging: Option<bool>) -> Reading {
        Reading::percent(percent).charging(charging)
    }

    /// 規格範例 1 到 8。
    #[test]
    fn worked_examples() {
        let status = [0x00, 0xB0];
        assert_eq!(
            answer(0x1852, &[0x00, 0xD2], &[0xD2, 0x91]),
            State::Level(level(80, Some(true)).estimated())
        );
        assert_eq!(
            answer(0x1854, &[0x00, 0x92], &[0x92, 0x15]),
            State::Level(level(100, Some(false)).estimated())
        );
        assert_eq!(
            answer(0x1830, &[0x00, 0xAA, 0x01], &[0x4B, 0x00, 0x00]),
            State::Level(level(75, Some(false)))
        );
        assert_eq!(
            answer(0x227E, &status, &[0xB0, 0x03, 0x3C, 0x03]),
            State::Level(level(60, Some(false)))
        );
        assert_eq!(
            answer(0x2202, &status, &[0xB0, 0x03, 0x03, 0x01]),
            State::Level(level(75, Some(true)).estimated())
        );
        assert_eq!(
            answer(0x2232, &status, &[0xB0, 0x03, 0x00, 0x55, 0x00]),
            State::Level(level(85, Some(false)))
        );
        assert_eq!(
            answer(0x12C2, &[0x00, 0x20], &[0xAA, 0x01, 0x00, 0x7F, 0x00]),
            State::Level(level(50, Some(false)))
        );
        let mut pro = vec![0x06, 0xB0, 0, 0, 0, 0, 0x06];
        pro.resize(15, 0);
        pro.push(0x08);
        assert_eq!(
            answer(0x12E0, &[0x06, 0xB0], &pro),
            State::Level(level(75, Some(false)).estimated())
        );
        let State::Level(buds) =
            answer(0x230A, &status, &[0xB0, 0x00, 0x00, 0x03, 0x02, 0x50, 0x4B])
        else {
            unreachable!()
        };
        assert_eq!(buds.percent, Some(80));
        assert_eq!(buds.parts[1], part(Right, 75, None));
    }

    /// 第二輪的規格範例。
    #[test]
    fn second_round_examples() {
        assert_eq!(
            answer(0x1880, &[0x00, 0x92], &[0x92, 0x00, 0x50, 0x00, 0x64]),
            State::Level(Reading::percent(80))
        );
        assert_eq!(
            answer(0x1890, &[0x00, 0xD2], &[0xD2, 0x00, 0x39]),
            State::Level(level(57, Some(false)))
        );
        assert_eq!(
            answer(0x1890, &[0x00, 0xD2], &[0xD2, 0x00, 0x00]),
            State::Away
        );
        assert_eq!(
            answer(0x1892, &[0x00, 0x92], &[0x92, 0x01, 0xFF]),
            State::Level(Reading::unknown_level(Some(true)))
        );
        let push = |r: &[u8]| nova_elite(&padded(r, 64));
        assert_eq!(
            push(&[0x07, 0xB7, 0x5D, 0x40, 0x00]),
            Some(State::Level(level(93, Some(false))))
        );
        assert_eq!(push(&[0x07, 0xB5, 0, 0, 1]), Some(State::Away));
        assert_eq!(push(&[0x07, 0xB5, 0, 0, 2]), None);
    }

    #[test]
    fn a_real_three_percent_is_not_a_step() {
        let reading = nova_7(&[0xB0, 3, 3, 3], false);
        assert_eq!(reading, Some(State::Level(level(3, Some(false)))));
    }

    #[test]
    fn some_rival_firmware_repeats_the_command() {
        assert_eq!(
            rival(&[0xAA, 0x4B, 0x00, 0x01]),
            Some(State::Level(level(75, Some(true))))
        );
    }

    #[test]
    fn the_2019_arctis_7_is_asked_for_its_link_first() {
        let mut off = Script::new().expect(&[0x06, 0x14], &[&padded(&[0x06, 0x14, 0x01], 31)]);
        assert_eq!(state(read_as(STEEL, 0x12AD, &mut off)), State::Away);
        off.finished();
        let mut on = Script::new()
            .expect(&[0x06, 0x14], &[&padded(&[0x06, 0x14, 0x03], 31)])
            .expect(&[0x06, 0x18], &[&padded(&[0x06, 0x18, 0x40], 31)]);
        let reading = only(read_as(STEEL, 0x12AD, &mut on));
        assert_eq!((reading.percent, reading.charging), (Some(64), None));
    }

    #[test]
    fn switched_off_and_malformed_replies() {
        type Decode = fn(&[u8]) -> Option<State>;
        assert_eq!(nova_5(&[0xB0, 2, 0, 50, 0]), Some(State::Away));
        assert_eq!(nova_7(&[0xB0, 3, 50, 0], false), Some(State::Away));
        assert_eq!(arctis_7_plus(&[0xB0, 1, 4, 0]), Some(State::Away));
        assert_eq!(arctis_1(&[0x06, 0x12, 1, 50]), Some(State::Away));
        assert_eq!(gamebuds(&[0xB0, 0, 0, 2, 2, 50, 50]), Some(State::Away));
        assert_eq!(aerox(&[0xD2, 0x00], 0xD2), Some(State::Silent));
        assert_eq!(aerox(&[0xD2, 0x16], 0xD2), Some(State::Silent));
        assert_eq!(aerox(&[0x92, 0x05], 0xD2), None);
        assert_eq!(
            arctis_7_plus(&[0xB0, 3, 7, 0])
                .map(|s| matches!(s, State::Level(r) if r.percent.is_none())),
            Some(true)
        );
        let decoders: [Decode; 6] = [arctis_7_plus, arctis_9, gamebuds, nova_5, nova_pro, |r| {
            nova_elite(r)
        }];
        for decode in decoders {
            assert_eq!(decode(&[]), None);
            assert_eq!(decode(&[0xB0]), None);
            assert_eq!(decode(&[0x55; 64]), None);
        }
        assert_eq!(rival(&[]), None);
        assert_eq!(rival(&[0, 0, 0]), Some(State::Silent));
    }

    #[test]
    fn arctis_pro_wireless_and_nova_elite() {
        let ask: &[u8] = &[0x41, 0xAA];
        let mut link = Script::new()
            .expect(ask, &[&[4, 0, 0]])
            .expect(&[0x40, 0xAA], &[&[3, 0, 0]]);
        assert_eq!(only(read_as(STEEL, 0x1290, &mut link)).percent, Some(75));
        let mut off = Script::new().expect(ask, &[&[2, 0, 0]]);
        assert_eq!(state(read_as(STEEL, 0x1290, &mut off)), State::Away);

        let mut r = vec![0; 64];
        (r[0], r[1], r[6], r[14], r[15]) = (1, 0xB0, 70, 1, 8);
        assert_eq!(nova_elite(&r), Some(State::Away));
        assert!(matches!(nova_omni(&r), Some(State::Level(_))));
    }
}
