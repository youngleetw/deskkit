//! Sony 以外的遊戲手把，以及 8BitDo 鍵盤。會切換手把模式的指令一律不使用。

use deskkit_common::WirelessDeviceKind::{self, Gamepad, Keyboard};

use crate::link::{Link, LinkResult, ask, byte, sum, wait_for};
use crate::reading::{Reading, State, roughly, share, steps};
use crate::registry::{Entry, Place, Protocol, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// 8BitDo 手把主動送出的報告
    EightBitDo {
        trust: Trust,
    },
    Luna,
    Nintendo,
    SInput,
    SteamReceiver,
    EightBitDoReceiver,
    Retro87,
    Retro108,
    BeitongPlain,
    BeitongScrambled,
    /// `id` 為請求的報告 ID（回覆的 ID 可能不同）；`tenths` 為十段（Apex 6），否則五段
    FlydigiNew {
        id: u8,
        tenths: bool,
    },
    FlydigiOld,
    /// Cyclone 2、G7 Pro
    GameSirState,
    GameSirNova2,
    GameSirNova,
    Leadjoy {
        charging: bool,
    },
    Shield,
}

/// 8BitDo 的電量位元組何時可信。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    Always,
    /// 報告至少 34 位元組時
    LongReports,
    /// 只有 1–100；一直是 0 代表沒有送出延伸報告
    NonZero,
}

impl Style {
    pub const fn is_passive(self) -> bool {
        matches!(
            self,
            Self::EightBitDo { .. }
                | Self::Luna
                | Self::Nintendo
                | Self::SInput
                | Self::SteamReceiver
        )
    }
}

const WINDOW_MS: u64 = 600;
/// 手把每秒送出數百份報告，聽這麼久就夠。
const LISTEN_MS: u64 = 500;

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    let state = match style {
        Style::EightBitDo { trust } => wait_for(link, LISTEN_MS, |r| eight_bit_do(r, trust))?,
        Style::Luna => wait_for(link, LISTEN_MS, |r| match *r {
            [0x04, level, ..] => Some(nonzero(share(u32::from(level), 255), None)),
            _ => None,
        })?,
        Style::Nintendo => wait_for(link, LISTEN_MS, nintendo)?,
        Style::SInput => wait_for(link, LISTEN_MS, sinput)?,
        Style::SteamReceiver => wait_for(link, LISTEN_MS, steam)?,
        Style::EightBitDoReceiver => {
            let request = [0x81, 0x04, 0x21, 0x01, 0x00, 0x00, 0x06];
            ask(link, &request, WINDOW_MS, eight_bit_do_receiver)?
        }
        Style::Retro87 => return retro_87(link),
        Style::Retro108 => ask(link, &[0x52, 0x06], WINDOW_MS, |r| {
            (matches!(byte(r, 0)?, 0xB1 | 0x54) && byte(r, 1)? == 0x06)
                .then(|| byte(r, 11).map(|p| nonzero(p, None)))?
        })?,
        Style::BeitongPlain => ask(link, &[0x02, 0x15], WINDOW_MS, beitong)?,
        Style::BeitongScrambled => {
            ask(link, &scrambled(), WINDOW_MS, |r| beitong(&unscrambled(r)?))?
        }
        Style::FlydigiNew { id, tenths } => {
            ask(link, &[id, 0x5A, 0xA5, 0x01, 0x02, 0x00], WINDOW_MS, |r| {
                // 回覆最前面的報告 ID 不一定與請求相同
                let start = usize::from(byte(r, 0)? != 0x5A);
                flydigi_new(r.get(start..)?, tenths)
            })?
        }
        Style::FlydigiOld => ask(link, &[0x05, 0xEC], 500, flydigi_old)?,
        Style::GameSirState => ask(link, &[0x0F, 0xF2], 800, gamesir_state)?,
        Style::GameSirNova2 => ask(link, &[0x00, 0x01, 0x01], WINDOW_MS, |r| {
            (byte(r, 0)? == 0 && byte(r, 1)? == 0x01).then(|| byte(r, 19).map(level_or_charging))?
        })?,
        Style::GameSirNova => ask(link, &[0x07, 0x03, 0x0A, 0x01], WINDOW_MS, |r| {
            (byte(r, 0)? == 0x06 && r.get(2..4)? == [0x0A, 0x01])
                .then(|| byte(r, 13).map(level_or_charging))?
        })?,
        Style::Leadjoy { charging } => {
            let mut request = [0x00, 0xA5, 0x08, 0xCC, 0x81, 0xA1, 0x63, 0x0E, 0x00];
            request[8] = sum(&request[1..8]);
            ask(link, &request, 200, |r| leadjoy(r, charging))?
        }
        Style::Shield => return shield(link),
    };
    Ok(state.unwrap_or(State::Silent))
}

/// 0% 視為還沒有資料。
pub fn nonzero(percent: u8, charging: Option<bool>) -> State {
    if percent == 0 && charging != Some(true) {
        return State::Silent;
    }
    let reading = if percent == 0 {
        Reading::unknown_level(charging)
    } else {
        Reading::percent(percent).charging(charging)
    };
    State::of(reading)
}

/// `FF` 代表充電中且電量未知。
fn level_or_charging(value: u8) -> State {
    if value == 0xFF {
        State::of(Reading::unknown_level(Some(true)))
    } else {
        nonzero(value, None)
    }
}

/// 位元 0–6 為百分比，位元 7 為充電中。
pub fn flagged(value: u8) -> State {
    nonzero(value & 0x7F, Some(value & 0x80 != 0))
}

fn eight_bit_do(r: &[u8], trust: Trust) -> Option<State> {
    if !matches!(byte(r, 0)?, 0x01 | 0x04) {
        return None;
    }
    let value = byte(r, 14)?;
    match trust {
        Trust::LongReports if r.len() < 34 => None,
        Trust::NonZero if value & 0x7F == 0 => None,
        _ => Some(flagged(value)),
    }
}

fn nintendo(r: &[u8]) -> Option<State> {
    if byte(r, 0)? != 0x30 {
        return None;
    }
    let high = byte(r, 2)? >> 4;
    let reading = steps(high / 2, 25, 4).charging(Some(high & 1 != 0));
    Some(State::of(reading))
}

fn sinput(r: &[u8]) -> Option<State> {
    let [0x01, state, percent, ..] = *r else {
        return None;
    };
    Some(match state {
        2 | 3 => nonzero(percent, Some(true)),
        4 => nonzero(percent, Some(false)),
        _ => State::Silent,
    })
}

fn steam(r: &[u8]) -> Option<State> {
    let [0x43, state, percent, ..] = *r else {
        return None;
    };
    Some(match state {
        1 => nonzero(percent, Some(false)),
        2 | 4 => nonzero(percent, Some(true)),
        _ => nonzero(percent, None),
    })
}

fn eight_bit_do_receiver(r: &[u8]) -> Option<State> {
    if !r.starts_with(&[0x02, 0x04]) {
        return None;
    }
    if byte(r, 2)? == 0xC0 {
        return Some(State::Away);
    }
    (r.get(4..6)? == [0x21, 0x01]).then(|| byte(r, 18).map(flagged))?
}

fn retro_87(link: &mut dyn Link) -> LinkResult<State> {
    let mut query = |what| {
        ask(link, &[0x81, 0x04, what], WINDOW_MS, |r| {
            if r.starts_with(&[0x02, 0x04, 0xC0]) {
                return Some(None);
            }
            (r.starts_with(&[0x02, 0x04, 0x03, what])).then(|| byte(r, 10).map(Some))?
        })
    };
    match query(0x0B)? {
        None => return Ok(State::Silent),
        Some(None | Some(0)) => return Ok(State::Away),
        Some(Some(_)) => {}
    }
    Ok(match query(0x0A)? {
        Some(Some(percent)) => nonzero(percent, None),
        Some(None) => State::Away,
        None => State::Silent,
    })
}

pub fn beitong(r: &[u8]) -> Option<State> {
    let [0x02, 0x15, percent, _, state, ..] = *r else {
        return None;
    };
    let charging = match state {
        0x50 => Some(false),
        0x51 => Some(true),
        // 自己送出的查詢原樣返回時沒有狀態
        _ => return None,
    };
    if percent > 100 {
        return None;
    }
    Some(nonzero(percent, charging))
}

/// 收到的高半位元組代表的意義。
const NIBBLES: [u8; 16] = [
    0x0, 0x4, 0x6, 0x9, 0xC, 0xE, 0x2, 0xA, 0xF, 0x7, 0x1, 0xD, 0x5, 0xB, 0x8, 0x3,
];

fn unscramble(value: u8) -> u8 {
    (NIBBLES[usize::from(value >> 4)] << 4) | ((value & 0x0F) ^ 0x08)
}

/// 只有指令加擾，補零保持 00。
pub fn scrambled() -> [u8; 64] {
    let mut request = [0; 64];
    request[0] = 0x02;
    request[1] = scramble(0x15);
    request
}

/// 還原收到的報告；報告 ID 沒有加擾。
pub fn unscrambled(r: &[u8]) -> Option<Vec<u8>> {
    let (id, rest) = r.split_first()?;
    let plain = rest.iter().map(|b| unscramble(*b));
    Some(std::iter::once(*id).chain(plain).collect())
}

fn scramble(value: u8) -> u8 {
    let high = (0u8..)
        .zip(NIBBLES)
        .find(|(_, meaning)| *meaning == value >> 4)
        .map_or(0, |(received, _)| received);
    (high << 4) | ((value & 0x0F) ^ 0x08)
}

/// 高半位元組為 0 放電、1 充電、2 已滿；低半位元組為段數。
fn flydigi_level(value: u8, size: u8, top: u8) -> State {
    let charging = match value >> 4 {
        0 => Some(false),
        1 | 2 => Some(true),
        _ => return State::Silent,
    };
    let step = value & 0x0F;
    if step == 0 && charging == Some(false) {
        return State::Silent;
    }
    State::of(steps(step, size, top).charging(charging))
}

fn flydigi_new(r: &[u8], tenths: bool) -> Option<State> {
    if !r.starts_with(&[0x5A, 0xA5, 0x01]) {
        return None;
    }
    let at = match (byte(r, 4)?, byte(r, 5)?) {
        // 部分韌體的整個格式提早一個位元組
        (1.., 0) => 4,
        (_, 1..) => 5,
        _ => return Some(State::Silent),
    };
    let value = byte(r, at + 6)?;
    Some(if tenths {
        flydigi_level(value, 10, 10)
    } else {
        flydigi_level(value, 20, 5)
    })
}

fn flydigi_old(r: &[u8]) -> Option<State> {
    // 以 05 詢問、以 04 回答；04 FE 是按鍵資料
    if r.len() != 32 || byte(r, 0)? != 0x04 || byte(r, 1)? == 0xFE || byte(r, 15)? != 0xEC {
        return None;
    }
    let (device, level, link) = (byte(r, 3)?, byte(r, 11)?, byte(r, 12)?);
    if device == 0 || (device == 0x19 && link == 2 && level == 0) {
        return Some(State::Silent);
    }
    // 部分型號送出單位不明的電壓數值：98 為用盡、114 為充飽
    if (98..=114).contains(&level) {
        let percent = share(u32::from(level - 98), 16);
        return Some(State::of(roughly(u32::from(percent))));
    }
    Some(flydigi_level(level, 20, 5))
}

fn gamesir_state(r: &[u8]) -> Option<State> {
    if byte(r, 0)? != 0x12 || r.get(1..5)? == [0; 4] {
        return None;
    }
    let charging = match byte(r, 35)? {
        0 => Some(false),
        1 | 2 => Some(true),
        _ => None,
    };
    Some(nonzero(byte(r, 36)?, charging))
}

fn leadjoy(r: &[u8], charging_valid: bool) -> Option<State> {
    const START: [u8; 17] = [
        0x00, 0xA5, 0x1A, 0xCC, 0x83, 0xA1, 0x63, 0x0E, 0xA1, 0x65, 0x00, 0xA1, 0x72, 0x83, 0xA2,
        0x6D, 0x62,
    ];
    if !r.starts_with(&START) || sum(r.get(1..26)?) != byte(r, 26)? {
        return None;
    }
    let charging = charging_valid.then_some(byte(r, 25)? == 1);
    Some(nonzero(byte(r, 17)?, charging))
}

fn shield(link: &mut dyn Link) -> LinkResult<State> {
    let mut query = |what, at: [usize; 2]| {
        ask(link, &[0x04, what], WINDOW_MS, |r| {
            r.starts_with(&[0x03, what, 0x00])
                .then(|| Some([byte(r, at[0])?, byte(r, at[1])?]))?
        })
    };
    let Some([percent, _]) = query(0x07, [14, 14])? else {
        return Ok(State::Silent);
    };
    let charging = query(0x3A, [3, 5])?.and_then(|[connected, state]| match (connected, state) {
        (0, _) | (_, 1 | 8) => Some(false),
        (_, 2 | 3) => Some(true),
        _ => None,
    });
    Ok(nonzero(percent, charging))
}

pub fn entries() -> Vec<Entry> {
    const BIT: u16 = 0x2DC8;
    const LEN64: Option<(u16, u16)> = Some((64, 64));
    const LEN65: Option<(u16, u16)> = Some((65, 65));
    let new = |ids, brand, name, kind: WirelessDeviceKind, style, spot| {
        Entry::new(
            ids,
            (brand, name),
            kind,
            Protocol::Pad(style),
            Place::One(spot),
        )
    };
    let pad = Spot::exact(0x0001, 0x0005);
    let mut all = Vec::new();
    for (product, name, trust) in [
        (0x5006, "M30", Trust::NonZero),
        (0x0651, "M30", Trust::NonZero),
        (0x6000, "SF30 Pro", Trust::NonZero),
        (0x6100, "SF30 Pro", Trust::NonZero),
        (0x6001, "SN30 Pro", Trust::NonZero),
        (0x6101, "SN30 Pro", Trust::NonZero),
        (0x6003, "Pro 2", Trust::NonZero),
        (0x6006, "Pro 2", Trust::NonZero),
        (0x6009, "Pro 3", Trust::NonZero),
        (0x6011, "Ultimate 2", Trust::LongReports),
        (0x6012, "Ultimate 2", Trust::LongReports),
        (0x202F, "Ultimate 3", Trust::Always),
        (0x2067, "Ultimate 3C Plus", Trust::Always),
    ] {
        let style = Style::EightBitDo { trust };
        all.push(new((BIT, product), "8BitDo", name, Gamepad, style, pad));
    }

    let retro_87 = Spot::exact(0xFFA0, 0x0001)
        .out(0x81, None)
        .answer(0x02, None);
    let retro_108 = Spot::exact(0x008C, 0x0001).mi(1).out(0x52, None);
    all.extend([
        new(
            (BIT, 0x310B),
            "8BitDo",
            "Ultimate 2 Wireless",
            Gamepad,
            Style::EightBitDoReceiver,
            Spot::exact(0xFF7A, 0x0001)
                .out(0x81, None)
                .answer(0x02, None),
        )
        .observed(),
        new(
            (BIT, 0x202E),
            "8BitDo",
            "Retro 87",
            Keyboard,
            Style::Retro87,
            retro_87,
        )
        .observed()
        .text(Text::Product("8BitDo Retro 87 Adapter X")),
        new(
            (BIT, 0x2028),
            "8BitDo",
            "Retro 87",
            Keyboard,
            Style::Retro87,
            retro_87,
        )
        .observed()
        .cable()
        .text(Text::Product("8BitDo Retro 87 Keyboard X")),
    ]);
    let retro = |product| {
        let ids = (BIT, product);
        new(
            ids,
            "8BitDo",
            "Retro 108",
            Keyboard,
            Style::Retro108,
            retro_108,
        )
        .observed()
    };
    all.extend([retro(0x5201), retro(0x5209), retro(0x520A).cable()]);

    for (product, name) in [
        (0x2006, "Joy-Con (L)"),
        (0x2007, "Joy-Con (R)"),
        (0x2009, "Switch Pro 控制器"),
    ] {
        let ids = (0x057E, product);
        all.push(new(ids, "Nintendo", name, Gamepad, Style::Nintendo, pad));
    }
    for ids in [
        (0x2E8A, 0x10C6),
        (0x2E8A, 0x10DD),
        (0x2E8A, 0x10DF),
        (0x2E8A, 0x10E0),
        (0x2E8A, 0x10E5),
        (0x38D2, 0x1014),
    ] {
        all.push(new(ids, "SInput", "控制器", Gamepad, Style::SInput, pad));
    }
    let steam = Spot::exact(0xFF00, 0x0001).answer(0x43, None);
    for product in [0x1304, 0x1305] {
        let ids = (0x28DE, product);
        let style = Style::SteamReceiver;
        all.push(new(ids, "Valve", "Steam Controller", Gamepad, style, steam));
    }

    let beitong = Spot::exact(0x00FF, 0x0003).mi(1).both(0x02, None);
    // Apex 5 以 03 詢問、以 04 回答；其他兩款沒有報告 ID
    let flydigi_page = Spot::exact(0xFFA0, 0x0001);
    let apex5 = flydigi_page
        .out(0x03, exactly(32))
        .answer(0x04, exactly(32));
    let plain_flydigi = flydigi_page.both(0x00, exactly(33));
    let flydigi = |id, tenths| Style::FlydigiNew { id, tenths };
    all.extend([
        new(
            (0x0171, 0x0419),
            "Amazon",
            "Luna 控制器",
            Gamepad,
            Style::Luna,
            pad,
        ),
        new(
            (0x0955, 0x7214),
            "NVIDIA",
            "SHIELD 控制器",
            Gamepad,
            Style::Shield,
            Spot::vendor()
                .out(0x04, Some((33, 33)))
                .answer(0x03, Some((33, 33))),
        ),
        new(
            (0x20BC, 0x515C),
            "北通",
            "KP40D",
            Gamepad,
            Style::BeitongPlain,
            beitong,
        )
        .observed(),
        new(
            (0x20BC, 0x5127),
            "北通",
            "KP40A",
            Gamepad,
            Style::BeitongScrambled,
            beitong,
        )
        .observed()
        .text(Text::Product("BTP-KP40A XINPUT")),
        new(
            (0x37D7, 0x2501),
            "Flydigi",
            "Apex 5",
            Gamepad,
            flydigi(0x03, false),
            apex5,
        ),
        new(
            (0x37D7, 0x2502),
            "Flydigi",
            "Apex 6",
            Gamepad,
            flydigi(0x00, true),
            plain_flydigi,
        ),
        new(
            (0x37D7, 0x2401),
            "Flydigi",
            "Vader 5 Pro",
            Gamepad,
            flydigi(0x00, false),
            plain_flydigi,
        ),
        new(
            (0x04B4, 0x2412),
            "Flydigi",
            "控制器",
            Gamepad,
            Style::FlydigiOld,
            flydigi_page
                .out(0x05, Some((12, 32)))
                .answer(0x04, exactly(32)),
        )
        // 電量位元組只有單一來源
        .observed(),
        new(
            (0x4131, 0x3519),
            "Leadjoy",
            "Guangjian Plus",
            Gamepad,
            Style::Leadjoy { charging: true },
            Spot::exact(0xFF80, 0x0001).mi(4).both(0x00, LEN65),
        )
        .observed()
        .text(Text::Maker("LiteEMF")),
        new(
            (0x4131, 0x830A),
            "Leadjoy",
            "Xeno Pro",
            Gamepad,
            Style::Leadjoy { charging: false },
            Spot::exact(0xFF80, 0x0001).mi(3).both(0x00, LEN65),
        )
        .observed(),
    ]);

    let gamesir = |product, name, style, spot| {
        new((0x3537, product), "GameSir", name, Gamepad, style, spot).observed()
    };
    let state = |spot: Spot| spot.out(0x0F, LEN64).answer(0x12, LEN64);
    let (cyclone, g7) = (
        state(Spot::page(0xFFF0)),
        state(Spot::exact(0xFFF0, 0x0040).mi(1)),
    );
    let nova_2 = Spot::page(0xFF7A).both(0x00, LEN65);
    let nova = Spot::vendor()
        .out(0x07, Some((32, 32)))
        .answer(0x06, Some((32, 32)));
    let old = Style::GameSirState;
    all.extend([
        gamesir(0x100B, "Cyclone 2", old, cyclone).untested(),
        gamesir(0x102A, "Cyclone 2", old, cyclone).untested(),
        gamesir(0x101D, "Cyclone 2", old, cyclone)
            .untested()
            .cable(),
        gamesir(0x1053, "Cyclone 2", old, cyclone)
            .untested()
            .cable(),
        gamesir(0x6701, "G7 Pro", old, g7).untested(),
        gamesir(0x10C8, "G7 Pro 8K PC", old, g7).untested(),
        gamesir(0x1098, "Nova 2 Lite", Style::GameSirNova2, nova_2),
        gamesir(0x100F, "Nova 2 Lite", Style::GameSirNova2, nova_2),
        gamesir(0x103E, "Nova 系列控制器", Style::GameSirNova, nova),
        gamesir(0x100E, "Nova 系列控制器", Style::GameSirNova, nova).cable(),
        gamesir(0x1050, "Nova 系列控制器", Style::GameSirNova, nova).cable(),
    ]);
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    fn at(len: usize, bytes: &[(usize, u8)]) -> Vec<u8> {
        let mut report = vec![0; len];
        for (index, value) in bytes {
            report[*index] = *value;
        }
        report
    }

    fn level(percent: u8, charging: Option<bool>) -> Option<State> {
        Some(State::Level(Reading::percent(percent).charging(charging)))
    }

    /// 規格範例 1 與信任條件。
    #[test]
    fn eight_bit_do_battery_byte() {
        let reply = at(64, &[(0, 2), (1, 4), (4, 0x21), (5, 1), (18, 0xD5)]);
        let request = [0x81, 0x04, 0x21, 0x01, 0, 0, 6];
        let mut link = Script::new().expect(&request, &[&reply]);
        let reading = only(read_as(0x2DC8, 0x310B, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(85), Some(true)));
        assert_eq!(eight_bit_do_receiver(&[2, 4, 0xC0]), Some(State::Away));

        let short = at(15, &[(0, 1), (14, 0x50)]);
        assert_eq!(eight_bit_do(&short, Trust::LongReports), None);
        assert_eq!(eight_bit_do(&short, Trust::NonZero), level(80, Some(false)));
        let zero = at(40, &[(0, 1)]);
        assert_eq!(eight_bit_do(&zero, Trust::NonZero), None);
        assert_eq!(eight_bit_do(&zero, Trust::Always), Some(State::Silent));
        assert_eq!(eight_bit_do(&short[..14], Trust::Always), None);
    }

    /// 規格範例 2、3、4。
    #[test]
    fn passive_controllers() {
        let step = |percent, charging| {
            Some(State::Level(
                Reading::percent(percent)
                    .estimated()
                    .charging(Some(charging)),
            ))
        };
        assert_eq!(nintendo(&[0x30, 0x5C, 0x90]), step(100, true));
        assert_eq!(nintendo(&[0x30, 0x5D, 0x60]), step(75, false));
        // 藍牙預設的報告沒有電量
        assert_eq!(nintendo(&[0x3F, 0x5D, 0x60]), None);
        assert_eq!(sinput(&[1, 4, 0x37]), level(55, Some(false)));
        assert_eq!(sinput(&[1, 0, 0x37]), Some(State::Silent));
        assert_eq!(steam(&[0x43, 2, 70]), level(70, Some(true)));
        assert_eq!(steam(&[0x42, 2, 70]), None);
        let mut link = Script::new().arriving(&[0x04, 0xC0]);
        assert_eq!(only(read_as(0x0171, 0x0419, &mut link)).percent, Some(75));
        assert_eq!(link.sent().len(), 0);
    }

    /// 規格範例 5。
    #[test]
    fn beitong_scrambling() {
        for value in 0..=u8::MAX {
            assert_eq!(unscramble(scramble(value)), value);
        }
        let mut request = vec![0x02, 0xAD];
        request.resize(64, 0x00);
        let answer = [0x02, 0xAD, 0xC8, 0x08, 0xC9, 0x08];
        let mut link = Script::new().expect(&request, &[&answer]);
        let reading = only(read_as(0x20BC, 0x5127, &mut link));
        link.finished();
        assert_eq!((reading.percent, reading.charging), (Some(80), Some(true)));
        assert_eq!(beitong(&[2, 0x15, 0, 0, 0]), None);
    }

    /// 規格範例 6。
    #[test]
    fn flydigi() {
        let answer = [
            0x04, 0x5A, 0xA5, 0x01, 0x20, 0x00, 0x80, 0x01, 0, 0, 0, 0, 0x13,
        ];
        let request = [0x03, 0x5A, 0xA5, 0x01, 0x02, 0x00];
        let mut link = Script::new().expect(&request, &[&padded(&answer, 32)]);
        let reading = only(read_as(0x37D7, 0x2501, &mut link));
        assert_eq!(
            reading,
            Reading::percent(60).estimated().charging(Some(true))
        );
        // 沒有報告 ID 的機型：Windows 在前面補 00
        let mut plain = answer;
        plain[0] = 0;
        let mut link = Script::new().expect(
            &[0, 0x5A, 0xA5, 1, 2, 0],
            &[&[0x04, 0xFE, 1], &padded(&plain, 33)],
        );
        assert_eq!(only(read_as(0x37D7, 0x2401, &mut link)).percent, Some(60));
        // 提早一個位元組的格式
        let early = [0x5A, 0xA5, 1, 0, 0x82, 0, 0, 0, 0, 0, 0x04];
        assert!(
            matches!(flydigi_new(&early, false), Some(State::Level(r)) if r.percent == Some(80))
        );
        assert_eq!(flydigi_new(&early[..6], false), None);

        let old = at(32, &[(0, 4), (3, 0x14), (11, 0x03), (15, 0xEC)]);
        assert!(matches!(flydigi_old(&old), Some(State::Level(r)) if r.percent == Some(60)));
        let raw = at(32, &[(0, 4), (3, 0x14), (11, 106), (15, 0xEC)]);
        assert!(matches!(flydigi_old(&raw), Some(State::Level(r)) if r.percent == Some(50)));
        let input = at(32, &[(0, 4), (1, 0xFE), (3, 1), (15, 0xEC)]);
        assert_eq!(flydigi_old(&input), None);
        let echo = at(32, &[(0, 5), (3, 0x14), (11, 0x03), (15, 0xEC)]);
        assert_eq!(flydigi_old(&echo), None, "請求的報告 ID 不是回覆");
        let entry = crate::testing::entry(0x04B4, 0x2412, 0);
        assert!(entry.needs_opt_in());
        let mut link = Script::new().expect(&[5, 0xEC], &[&input, &old]);
        let reading = only(read_as(0x04B4, 0x2412, &mut link));
        assert_eq!(reading.percent, Some(60));
    }

    /// 規格範例 7。
    #[test]
    fn leadjoy_checksum() {
        let answer = [
            0x00, 0xA5, 0x1A, 0xCC, 0x83, 0xA1, 0x63, 0x0E, 0xA1, 0x65, 0x00, 0xA1, 0x72, 0x83,
            0xA2, 0x6D, 0x62, 0x4B, 0xA2, 0x73, 0x62, 0x00, 0xA2, 0x63, 0x73, 0x01, 0x68,
        ];
        let request = [0x00, 0xA5, 0x08, 0xCC, 0x81, 0xA1, 0x63, 0x0E, 0x0C];
        let mut link = Script::new().expect(&request, &[&padded(&answer, 65)]);
        let reading = only(read_as(0x4131, 0x3519, &mut link));
        link.finished();
        assert_eq!((reading.percent, reading.charging), (Some(75), Some(true)));
        assert_eq!(leadjoy(&answer, false), level(75, None));
        let mut broken = answer;
        broken[17] = 0x4C;
        assert_eq!(leadjoy(&broken, true), None);
        assert_eq!(leadjoy(&answer[..20], true), None);
    }

    /// 規格範例 8。
    #[test]
    fn shield_level_and_charger() {
        let battery = at(33, &[(0, 3), (1, 7), (14, 0x5A)]);
        let charger = at(33, &[(0, 3), (1, 0x3A), (3, 1), (5, 2)]);
        let mut link = Script::new()
            .expect(&[0x04, 0x07], &[&charger, &battery])
            .expect(&[0x04, 0x3A], &[&charger]);
        let reading = only(read_as(0x0955, 0x7214, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(90), Some(true)));
    }

    #[test]
    fn retro_87_asks_for_the_link_before_the_level() {
        let linked = at(64, &[(0, 2), (1, 4), (2, 3), (3, 0x0B), (10, 1)]);
        let battery = at(64, &[(0, 2), (1, 4), (2, 3), (3, 0x0A), (10, 66)]);
        let mut link = Script::new()
            .expect(&[0x81, 0x04, 0x0B], &[&linked])
            .expect(&[0x81, 0x04, 0x0A], &[&battery]);
        assert_eq!(only(read_as(0x2DC8, 0x202E, &mut link)).percent, Some(66));
        let mut off = Script::new().expect(&[0x81, 0x04, 0x0B], &[&[2, 4, 0xC0]]);
        assert_eq!(state(read_as(0x2DC8, 0x202E, &mut off)), State::Away);
        off.finished();
    }

    #[test]
    fn gamesir_values() {
        let report = at(64, &[(0, 0x12), (2, 1), (35, 1), (36, 45)]);
        assert_eq!(gamesir_state(&report), level(45, Some(true)));
        let empty = at(64, &[(0, 0x12), (36, 45)]);
        assert_eq!(gamesir_state(&empty), None);
        assert_eq!(
            level_or_charging(0xFF),
            State::Level(Reading::unknown_level(Some(true)))
        );
        assert_eq!(level_or_charging(0), State::Silent);
    }
}
