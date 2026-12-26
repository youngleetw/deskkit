//! 耳機與麥克風第二輪：JBL Quantum 新款、Logitech G321／G735、Fractal Scape、iKF、
//! MAONO、PULSE Explore，以及 `55 65` 接收器的另一種排列。

use deskkit_common::BatteryPartKind::{Left, Right};
use deskkit_common::WirelessDeviceKind::{Headset, Other};

use crate::engine::Access;
use crate::headsets::{self, States, flagged, known};
use crate::link::{Link, LinkResult, ask, byte, drain, wait_for, word_le};
use crate::reading::{Reading, State, part, share};
use crate::registry::{Entry, Place, Protocol, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// feature 報告 88 發問，輸入報告 86 回答
    JblNew,
    G321,
    G735,
    Fractal,
    IkfKing,
    Maono,
    /// 只讀 feature 報告，什麼都不送
    PulseExplore,
    /// `55 65 01 pp`
    DarkProject,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::JblNew | Self::G321 => Access::ReadAndFeature,
            Self::PulseExplore => Access::FeatureOnly,
            _ => Access::Converse,
        }
    }
}

/// 以 feature 報告發問，等輸入報告回答；沒有回答就是耳機關機。
fn feature_then_input(
    link: &mut dyn Link,
    request: &[u8],
    window: u64,
    accept: impl Fn(&[u8]) -> Option<State>,
) -> LinkResult<State> {
    drain(link)?;
    link.set_feature(request)?;
    Ok(wait_for(link, window, accept)?.unwrap_or(State::Away))
}

fn jbl(r: &[u8]) -> Option<State> {
    if !r.starts_with(&[0x86, 0x00, 0xDD, 0x01, 0x00, 0x01, 0x00]) {
        return None;
    }
    if byte(r, 10)? & 0x80 != 0 {
        return Some(State::Silent);
    }
    (r.get(11..13)? == [0x0D, 0x00] && word_le(r, 13)? >= 1).then(|| byte(r, 15).map(flagged))?
}

/// G735 的前置：固定 16 個位元組，之後是 HID++ 2.0 訊息。
const G735_HEAD: [u8; 16] = [
    0xF2, 0x01, 0x05, 0x1E, 0xFA, 0x82, 0x40, 0xCE, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00,
];
/// 低四位是自選的軟體編號，用來和 G HUB 的回答分開。
const G735_CALL: u8 = 0x0B;

fn g735_ask(link: &mut dyn Link, index: u8, rest: &[u8]) -> LinkResult<Option<Option<[u8; 3]>>> {
    let request = [&G735_HEAD[..], &[index, G735_CALL], rest].concat();
    ask(link, &request, 500, |r| {
        if byte(r, 0)? != 0xF2 || byte(r, 1)? != 0x00 {
            return None;
        }
        match *r.get(16..21)? {
            [0xFF, failed, G735_CALL, ..] if failed == index => Some(None),
            [found, G735_CALL, a, b, c] if found == index => Some(Some([a, b, c])),
            _ => None,
        }
    })
}

fn g735(link: &mut dyn Link) -> LinkResult<State> {
    let index = match g735_ask(link, 0x00, &[0x01, 0x04])? {
        Some(Some([index, ..])) if index != 0 && index != 0xFF => index,
        _ => return Ok(State::Silent),
    };
    Ok(match g735_ask(link, index, &[])? {
        Some(Some([percent, _, power])) => known(percent, Some(matches!(power, 1 | 2))),
        _ => State::Silent,
    })
}

fn fractal(link: &mut dyn Link) -> LinkResult<State> {
    let linked = ask(link, &[0x02, 0x11, 0x21], 500, |r| {
        r.starts_with(&[0x02, 0x11, 0x21]).then(|| byte(r, 4))?
    })?;
    match linked {
        Some(1) => {}
        // 關機，或放在充電座上
        Some(_) => return Ok(State::Away),
        None => return Ok(State::Silent),
    }
    let state = ask(link, &[0x02, 0xF1, 0x21], 500, |r| {
        r.starts_with(&[0x02, 0xF1, 0x21])
            .then(|| Some(known(byte(r, 15)?, Some(byte(r, 23)? == 1))))?
    })?;
    Ok(state.unwrap_or(State::Silent))
}

const IKF_NUMBER: u8 = 0x01;

fn ikf(r: &[u8]) -> Option<State> {
    if !r.starts_with(&[0x03, 0x55, 0x80, 0x00])
        || byte(r, 5)? != 0x00
        || r.get(6..8)? != [0xFF, IKF_NUMBER]
        || byte(r, 9)? != 0x0C
    {
        return None;
    }
    let count = usize::from(byte(r, 8)?);
    (count >= 2 && byte(r, 9 + count)? == 0xAA).then(|| byte(r, 10).map(|p| known(p, None)))?
}

fn ikf_king(link: &mut dyn Link) -> LinkResult<State> {
    let request = [
        0x02, 0x55, 0x80, 0x00, 0x06, 0x00, 0xFF, IKF_NUMBER, 0x02, 0xFA, 0x0C, 0xAA,
    ];
    for _ in 0..2 {
        if let Some(state) = ask(link, &request, 800, ikf)? {
            return Ok(state);
        }
    }
    Ok(State::Silent)
}

/// 前面所有位元組總和的 16 位元負數。
fn negated_sum(bytes: &[u8]) -> u16 {
    bytes
        .iter()
        .fold(0_u16, |sum, b| sum.wrapping_sub(u16::from(*b)))
}

/// 讀取電量；第 4 個位元組的 04 是讀取，03 是寫入，不得使用。
const MAONO_ASK: [u8; 9] = [0xC4, 0x09, 0x00, 0x00, 0x04, 0x42, 0x00, 0xED, 0xFE];

fn maono(r: &[u8]) -> Option<State> {
    let length = usize::from(byte(r, 1)?);
    let message = r.get(..length)?;
    let (start, mark) = message.split_at_checked(length.checked_sub(2)?)?;
    if byte(r, 0)? != 0xC4 || byte(r, 4)? != 0x04 || word_le(mark, 0)? != negated_sum(start) {
        return None;
    }
    let level = start
        .get(5..)?
        .chunks_exact(4)
        .find(|item| item[..2] == [0x42, 0x00])
        .and_then(|item| word_le(item, 2))?;
    let percent = u8::try_from(level).ok().filter(|p| *p <= 100)?;
    Some(known(percent, None))
}

fn pulse_explore(link: &mut dyn Link) -> LinkResult<State> {
    // PULSE Elite 用同一個轉接器，格式不明
    const NAME: &[u8] = b"PULSE Explore";
    match link.get_feature(0x82)?.as_slice() {
        [0x82, 0x01, ..] => {}
        [0x82, ..] => return Ok(State::Away),
        _ => return Ok(State::Silent),
    }
    let name = link.get_feature(0xA0)?;
    let is_ours = name.get(1..).is_some_and(|text| {
        text.starts_with(NAME) && !byte(text, NAME.len()).is_some_and(|b| b.is_ascii_graphic())
    });
    if !is_ours {
        return Ok(State::Silent);
    }
    let levels = link.get_feature(0xB0)?;
    let Some(both) = byte(&levels, 55).filter(|_| byte(&levels, 0) == Some(0xB0)) else {
        return Ok(State::Silent);
    };
    if both == 0 {
        return Ok(State::Silent);
    }
    let one = |kind, level| part(kind, share(u32::from(level), 15), None);
    let parts = vec![one(Left, both & 0x0F), one(Right, both >> 4)];
    Ok(State::of(Reading::from_parts(parts).estimated()))
}

fn dark_project(r: &[u8]) -> Option<State> {
    match *r {
        [0x55, 0x65, 0x01, percent @ 1..=100, ..] => Some(known(percent, None)),
        _ => None,
    }
}

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    match style {
        Style::JblNew => {
            let request = [
                0x88, 0x00, 0xDD, 0x01, 0x00, 0x01, 0x00, 0x02, 0x00, 0x0D, 0x00,
            ];
            feature_then_input(link, &request, 800, jbl)
        }
        // 回覆中的裝置位址不讀取也不記錄
        Style::G321 => feature_then_input(link, &[0x24, 0x2B, 0x00], 800, |r| {
            r.starts_with(&[0x27, 0x2B, 0x00, 0x0B])
                .then(|| byte(r, 14).map(|percent| known(percent, None)))?
        }),
        Style::G735 => g735(link),
        Style::Fractal => fractal(link),
        Style::IkfKing => ikf_king(link),
        Style::Maono => Ok(ask(link, &MAONO_ASK, 1_000, maono)?.unwrap_or(State::Silent)),
        Style::PulseExplore => pulse_explore(link),
        Style::DarkProject => {
            Ok(ask(link, &[0x55, 0x65, 0x01], 600, dark_project)?.unwrap_or(State::Away))
        }
    }
}

const LEN: Option<(u16, u16)> = Some((64, 64));

fn new(
    ids: (u16, u16),
    brand: &'static str,
    name: &'static str,
    protocol: Protocol,
    spot: Spot,
) -> Entry {
    Entry::new(ids, (brand, name), Headset, protocol, Place::One(spot))
        .observed()
        .untested()
}

/// JBL、Logitech、Sony。
fn known_brands() -> Vec<Entry> {
    let jbl = |product, name, protocol, spot| new((0x0ECB, product), "JBL", name, protocol, spot);
    let both = |spot: Spot| spot.feat(0x68, None).feat_too(0x49);
    let any = |number| both(Spot::pages(0x0001, 0xFFFF).mi(number));
    let old = Protocol::Headset(headsets::Style::JblQuantum);
    let mut all = vec![
        jbl(
            0x206B,
            "Quantum 350",
            old,
            both(Spot::exact(0x0001, 0x0000).mi(3)),
        ),
        jbl(
            0x2115,
            "Quantum 360",
            old,
            both(Spot::exact(0x0001, 0x0000).mi(5)),
        ),
        jbl(0x203C, "Quantum 600", old, any(5)),
        jbl(0x205C, "Quantum 610", old, any(5)),
        jbl(
            0x203E,
            "Quantum 800",
            old,
            both(Spot::exact(0xFF00, 0x0001).mi(5)),
        ),
    ];
    let ff12 = Spot::page(0xFF12).feat(0x88, LEN).answer(0x86, LEN);
    for (name, radio, cable) in [
        ("Quantum 520", 0x218D, 0x218E),
        ("Quantum 520X", 0x21A7, 0x21A9),
        ("Quantum 650", 0x2125, 0x2126),
        ("Quantum 650X", 0x213B, 0x213D),
        ("Quantum 850", 0x219A, 0x219B),
        ("Quantum 950", 0x2127, 0x2128),
        ("Quantum 950X", 0x213E, 0x2140),
    ] {
        let style = Protocol::HeadsetMore(Style::JblNew);
        all.push(jbl(radio, name, style, ff12));
        all.push(jbl(cable, name, style, ff12).cable());
    }
    let more =
        |ids, brand, name, style, spot| new(ids, brand, name, Protocol::HeadsetMore(style), spot);
    all.extend([
        more(
            (0x046D, 0x0B39),
            "Logitech",
            "G321 LIGHTSPEED",
            Style::G321,
            Spot::exact(0xFF00, 0x0212)
                .mi(3)
                .feat(0x24, exactly(67))
                .answer(0x27, None),
        ),
        more(
            (0x046D, 0x0AD8),
            "Logitech",
            "G735",
            Style::G735,
            Spot::exact(0xFF03, 0x0001).both(0xF2, exactly(271)),
        ),
        more(
            (0x054C, 0x0ECC),
            "Sony",
            "PULSE Explore",
            Style::PulseExplore,
            Spot::exact(0xFF01, 0x0020)
                .mi(3)
                .feat(0xB0, None)
                .feat_too(0xA0),
        ),
    ]);
    all
}

/// 其餘品牌。
fn other_brands() -> Vec<Entry> {
    let more =
        |ids, brand, name, style, spot| new(ids, brand, name, Protocol::HeadsetMore(style), spot);
    let same =
        |ids, brand, name, style, spot| new(ids, brand, name, Protocol::Headset(style), spot);
    let ff00 = Spot::exact(0xFF00, 0x0001);
    let relay = |spot: Spot| spot.out(0x06, Some((62, 62))).answer(0x07, Some((62, 62)));
    let ff13 = |number| relay(Spot::exact(0xFF13, 0x0001).mi(number));
    let scape = ff00.both(0x02, LEN);
    // 宣告報告 55 的是另一種格式
    let ikf = ff00.out(0x02, LEN).answer(0x03, LEN);
    let vague55 = Spot::vendor().both(0x55, LEN);
    let mut all = vec![
        more(
            (0x36BC, 0x0001),
            "Fractal Design",
            "Scape",
            Style::Fractal,
            scape,
        ),
        more(
            (0x36BC, 0x2001),
            "Fractal Design",
            "Scape",
            Style::Fractal,
            scape,
        )
        .cable(),
        Entry {
            kind: Other,
            ..more(
                (0x352F, 0x040E),
                "MAONO",
                "PD200W",
                Style::Maono,
                Spot::exact(0x000C, 0x0001).mi(3).both(0xC4, LEN),
            )
        },
        same(
            (0x413C, 0xA529),
            "Alienware",
            "Pro Wireless Headset",
            headsets::Style::Alienware,
            ff13(5),
        ),
    ];
    for (product, name) in [
        (0x3412, "King G"),
        (0x3418, "影刺 Pro"),
        (0x3411, "V11 Pro"),
        (0x341A, "V11 Turbo"),
    ] {
        all.push(more((0x38B1, product), "iKF", name, Style::IkfKing, ikf).unless(vague55));
    }
    for product in [0x0072, 0x00EE, 0x00F0] {
        all.push(same(
            (0x3738, product),
            "ENDORFY",
            "Viro",
            headsets::Style::Airoha,
            ff13(3),
        ));
    }
    let stealth = headsets::Style::TurtleBeachLong;
    let turtle = |product, name| same((0x10F5, product), "Turtle Beach", name, stealth, ff13(3));
    all.extend([
        turtle(0x2238, "Stealth 600P Gen 3"),
        turtle(0x2242, "Stealth 600P Gen 3"),
        turtle(0x2232, "Stealth 600X Gen 3"),
        turtle(0x224E, "Stealth 600 PC Gen 3"),
        turtle(0x223C, "Stealth 600 Gen 3"),
        turtle(0x2235, "Stealth 600 Gen 3").cable(),
    ]);
    all.extend(plain_55());
    all
}

/// `55 65 01` 與 `55 10 01` 接收器，以及 HECATE。
fn plain_55() -> Vec<Entry> {
    let same =
        |ids, brand, name, style, spot| new(ids, brand, name, Protocol::Headset(style), spot);
    let id55 = Spot::exact(0xFF90, 0x0001).both(0x55, LEN);
    let usual = headsets::Style::Plain55(States::Usual);
    let mut all = Vec::new();
    for (vendor, product, brand, name) in [
        (0x38A6, 0x0002, "AULA", "A7"),
        (0x38A6, 0x0020, "AULA", "A8"),
        (0x1B1C, 0x2A13, "Corsair", "HS35 v3 Wireless"),
        (0x3299, 0x2725, "Crave", "Pro Wireless"),
        (0x2B0D, 0x0168, "Lomz", "Clear W"),
        (0x3837, 0x6009, "MCHOSE", "V9 系列耳機"),
        (0x3837, 0x600D, "MCHOSE", "V9 系列耳機"),
        (0x10D6, 0x0016, "VXE", "V1"),
        (0x10D6, 0x0019, "VXE", "V1"),
    ] {
        all.push(same((vendor, product), brand, name, usual, id55));
    }
    // 10D6:B011 由兩家共用，排列不同：字串都不符就不問
    all.push(same((0x10D6, 0xB011), "Havit", "H2039BG", usual, id55).text(Text::Has(&["H2039"])));
    let dark = Protocol::HeadsetMore(Style::DarkProject);
    all.push(
        new((0x10D6, 0xB011), "Dark Project", "HS5 V2", dark, id55)
            .text(Text::Product("DP-HS-1015")),
    );
    for (product, name) in [
        (0xF008, "crociris T7"),
        (0xF009, "crociris T7 GT"),
        (0xC004, "DM01 MAX"),
        (0xC009, "K03S"),
        (0xC010, "K03S"),
        (0xF027, "K03S V2 PRO"),
        (0xF001, "T10"),
        (0xD009, "WG550"),
        (0xC006, "WG600S"),
        (0xC007, "WG800"),
    ] {
        all.push(same(
            (0x36F9, product),
            "XIBERIA",
            name,
            headsets::Style::Xiberia,
            id55,
        ));
    }
    let hecate = headsets::Style::Hecate {
        id: 0xD0,
        form: headsets::Hecate::Single,
    };
    // A008（G5 Wireless）的接收器不提供電量，見 `registry::NO_LEVEL`。這兩款來自同一份不可靠的清單：
    // 真的宣告了報告 ID D0 才問，絕不改用其他 ID
    for (product, name) in [(0xA213, "AIR 3"), (0xA250, "SX50")] {
        let spot = Spot::exact(0xFF02, 0x0002).both(0xD0, None);
        all.push(same((0x35BB, product), "HECATE", name, hecate, spot));
    }
    all
}

pub fn entries() -> Vec<Entry> {
    [known_brands(), other_brands()].concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::Bus;
    use crate::testing::{Script, entry, only, padded, read_as, read_entry, state};

    /// 規格範例：55%、82% 充電。
    #[test]
    fn jbl_new_models() {
        let request = [0x88, 0, 0xDD, 1, 0, 1, 0, 2, 0, 0x0D, 0];
        let reply = |value| [0x86, 0, 0xDD, 1, 0, 1, 0, 7, 0, 0, 0, 0x0D, 0, 1, 0, value];
        for (value, percent, charging) in [(0x37, 55, false), (0xD2, 82, true)] {
            let mut link = Script::new()
                .arriving(&reply(value))
                .expect_feature(&request);
            let reading = only(read_as(0x0ECB, 0x2125, &mut link));
            assert_eq!(reading.percent, Some(percent));
            assert_eq!(reading.charging, Some(charging));
        }
        let mut failed = reply(0x37);
        failed[10] = 0x80;
        assert_eq!(jbl(&failed), Some(State::Silent));
        let mut off = Script::new().expect_feature(&request);
        assert_eq!(state(read_as(0x0ECB, 0x2125, &mut off)), State::Away);
    }

    /// 規格範例：83%、62%、87% 充電。
    #[test]
    fn logitech_headsets() {
        let mut reply = vec![0x27, 0x2B, 0, 0x0B];
        reply.resize(14, 0xEE);
        reply.push(0x53);
        let mut link = Script::new()
            .arriving(&reply)
            .expect_feature(&[0x24, 0x2B, 0]);
        assert_eq!(
            only(read_as(0x046D, 0x0B39, &mut link)),
            Reading::percent(83)
        );

        let ask = |message: &[u8]| [&G735_HEAD[..], message].concat();
        let answer = |message: &[u8]| {
            let mut r = vec![0; 16];
            r[0] = 0xF2;
            r.extend_from_slice(message);
            padded(&r, 271)
        };
        for (message, percent, charging) in [
            ([2, 0x0B, 0x3E, 0x32, 0], 62, false),
            ([2, 0x0B, 0x57, 0x5A, 1], 87, true),
        ] {
            let mut link = Script::new()
                .expect(&ask(&[0, 0x0B, 1, 4]), &[&answer(&[0, 0x0B, 2])])
                .expect(&ask(&[2, 0x0B]), &[&answer(&message)]);
            let reading = only(read_as(0x046D, 0x0AD8, &mut link));
            assert_eq!(reading.percent, Some(percent));
            assert_eq!(reading.charging, Some(charging));
        }
        let mut refused =
            Script::new().expect(&ask(&[0, 0x0B, 1, 4]), &[&answer(&[0xFF, 0, 0x0B, 5])]);
        assert_eq!(state(read_as(0x046D, 0x0AD8, &mut refused)), State::Silent);
        assert_eq!(refused.sent().len(), 1);
    }

    #[test]
    fn fractal_is_asked_for_the_level_only_when_linked() {
        let mut level = vec![0; 64];
        level[..3].copy_from_slice(&[2, 0xF1, 0x21]);
        (level[15], level[23]) = (0x59, 1);
        let mut link = Script::new()
            .expect(&[2, 0x11, 0x21], &[&[2, 0x11, 0x21, 0, 1]])
            .expect(&[2, 0xF1, 0x21], &[&level]);
        let reading = only(read_as(0x36BC, 0x0001, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(89), Some(true)));
        let mut off = Script::new().expect(&[2, 0x11, 0x21], &[&[2, 0x11, 0x21, 0, 0]]);
        assert_eq!(state(read_as(0x36BC, 0x0001, &mut off)), State::Away);
        assert_eq!(off.sent().len(), 1);
    }

    #[test]
    fn ikf_and_maono() {
        let request = [2, 0x55, 0x80, 0, 6, 0, 0xFF, 1, 2, 0xFA, 0x0C, 0xAA];
        let reply = [3, 0x55, 0x80, 0, 8, 0, 0xFF, 1, 4, 0x0C, 0x4C, 0, 0, 0xAA];
        let mut link = Script::new().expect(&request, &[&reply]);
        assert_eq!(
            only(read_entry(
                entry(0x38B1, 0x3412, 1),
                Bus::Usb,
                &[],
                &mut link
            )),
            Reading::percent(76)
        );
        assert_eq!(negated_sum(&MAONO_ASK[..7]).to_le_bytes(), MAONO_ASK[7..]);
        let reply = [0xC4, 0x0B, 0, 0, 4, 0x42, 0, 0x5B, 0, 0x90, 0xFE];
        let mut link = Script::new().expect(&MAONO_ASK, &[&reply]);
        assert_eq!(
            only(read_as(0x352F, 0x040E, &mut link)),
            Reading::percent(91)
        );
        let mut broken = reply;
        broken[7] = 0x3E;
        assert_eq!(maono(&broken), None);
        assert_eq!(maono(&[0xC4, 1]), None);
    }

    /// 規格範例：左 80%、右 60%；同一個轉接器上的其他耳機不讀。
    #[test]
    fn pulse_explore_is_read_without_sending() {
        let mut name = b"\xA0PULSE Explore".to_vec();
        name.resize(64, 0);
        let mut levels = vec![0; 64];
        (levels[0], levels[55]) = (0xB0, 0x9C);
        let mut link = Script::new()
            .fetch(0x82, &[0x82, 1])
            .fetch(0xA0, &name)
            .fetch(0xB0, &levels);
        let reading = only(read_as(0x054C, 0x0ECC, &mut link));
        assert_eq!(reading.percent, Some(60));
        assert_eq!(reading.parts[0].percent, Some(80));
        assert_eq!(link.sent().len(), 0);
        let mut elite = Script::new()
            .fetch(0x82, &[0x82, 1])
            .fetch(0xA0, b"\xA0PULSE Elite\0\0\0\0");
        assert_eq!(state(read_as(0x054C, 0x0ECC, &mut elite)), State::Silent);
        elite.finished();
    }

    /// 同一個產品 ID、兩種排列。
    #[test]
    fn b011_has_two_layouts() {
        let ask = [0x55, 0x65, 0x01];
        let mut havit = Script::new().expect(&ask, &[&[0x55, 0x65, 0x48, 2]]);
        let mut dark = Script::new().expect(&ask, &[&[0x55, 0x65, 1, 0x1C]]);
        let read = |nth, link| only(read_entry(entry(0x10D6, 0xB011, nth), Bus::Usb, &[], link));
        assert_eq!(read(0, &mut havit).percent, Some(72));
        assert_eq!(read(1, &mut dark).percent, Some(28));
        assert_eq!(dark_project(&[0x55, 0x65, 0x48, 2]), None);
    }
}
