//! 只有單一廠商或單一型號使用的協定。

use deskkit_common::WirelessDeviceKind::{Keyboard, Mouse};

use super::{
    Model, Poll, Style as Odm, Talk, flagged, is_cable, level, listen, models, public, seen, staged,
};
use crate::engine::Access;
use crate::interface::Bus;
use crate::link::{Link, LinkResult, body, byte, drain, wait_for, word_le};
use crate::reading::{Reading, State, cell_level};
use crate::registry::{Entry, Scene, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Endgame,
    Vaxee,
    Bloody,
    MsiGm31,
    MsiPro,
    MsiGm41,
    CoolerMaster,
    DeluxM800,
    LegionPro,
    /// `target`：0 為 2.4G，1 為藍牙
    MiPro {
        target: u8,
    },
    MiX1,
    Finalmouse,
    Crociris,
    AulaKunlun,
    /// `asks_online`：Sora V3 沒有驗證過連線查詢
    Ninjutso {
        asks_online: bool,
    },
    RedragonM690,
    CherryMw5500,
    Microsoft4000,
    Icarus,
    Aj159,
    Niceboy,
    Nzxt,
    AlienwareKeyboard,
    Elecom,
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::Bloody | Self::MsiGm41 => Access::Standby,
            Self::Endgame
            | Self::Vaxee
            | Self::DeluxM800
            | Self::LegionPro
            | Self::MiPro { .. }
            | Self::MiX1
            | Self::Ninjutso { .. }
            | Self::RedragonM690
            | Self::Elecom => Access::FeatureOnly,
            _ => Access::Converse,
        }
    }
}

const TALK: Talk = Talk {
    tries: 2,
    gap: 50,
    window: 5 * 160,
};

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let state = match style {
        Style::Endgame => endgame(link, scene)?,
        Style::Vaxee => vaxee(link)?,
        Style::Bloody => {
            return listen(link, scene, 2_000, |r| match *r {
                [0x06, 0x56, 0xFF, ..] => Some(State::Away),
                [0x06, 0x56, percent @ 1..=100, charging, ..] => {
                    Some(level(percent, Some(charging == 1)))
                }
                _ => None,
            });
        }
        Style::MsiGm31 => TALK.ask(link, &[0x00, 0x0F, 0x20], |r| {
            let p = body(r).strip_prefix(&[0x0F, 0x20])?;
            Some(match byte(p, 12)? {
                0 => State::Away,
                value => flagged(value),
            })
        })?,
        Style::MsiPro => {
            let request = [0x00, 0x0D, 0xB0, 0x01, 0x00, 0x00, 0x00, 0x05];
            TALK.ask(link, &request, |r| {
                let p = body(r);
                (p.starts_with(&[0x0D, 0xB0, 0x01]) && byte(p, 6)? == 0x05)
                    .then(|| Some(level(byte(p, 8)?, Some(byte(p, 9)? == 1))))?
            })?
        }
        Style::MsiGm41 => {
            return listen(link, scene, 2_000, |r| {
                let [0xA0, raw @ 1..=255, 0x07, ..] = *r else {
                    return None;
                };
                // 0.51 × 原始值 + 17.6
                let percent = (u32::from(raw) * 51 + 1_760 + 50) / 100;
                let percent = u8::try_from(percent.min(100)).ok()?;
                Some(State::of(Reading::percent(percent).estimated()))
            });
        }
        Style::CoolerMaster => TALK.ask(link, &[0x46, 0x81], |r| {
            if !r.starts_with(&[0x47, 0x81]) {
                return None;
            }
            let mut state = level(byte(r, 10)?, Some(byte(r, 11)? != 0));
            let name = match byte(r, 2)? {
                0x50 => Some("Cooler Master MM712"),
                0x70 => Some("Cooler Master MM731"),
                _ => None,
            };
            if let State::Level(reading) = &mut state {
                reading.name = name.map(str::to_string);
            }
            Some(state)
        })?,
        Style::DeluxM800 => delux(link, 50, 1)?,
        Style::LegionPro => delux(link, 100, 0)?,
        Style::MiPro { target } => {
            let poll = Poll {
                first: 80,
                gap: 80,
                reads: 2,
            };
            poll.ask(link, &[0x05, target, 0x16], |r| {
                let at = r.get(1..4)?.iter().position(|b| *b == 0x16)? + 1;
                let charging = byte(r, at + 2)?;
                (charging <= 3).then(|| Some(level(byte(r, at + 3)?, Some(charging != 0))))?
            })?
        }
        Style::MiX1 => mi_x1(link, is_cable(scene))?,
        Style::Finalmouse => return finalmouse(link),
        Style::Crociris => {
            let talk = Talk {
                tries: 2,
                gap: 60,
                window: 6 * 160,
            };
            talk.ask(link, &[0x00, 0xAA, 0x12], |r| crociris(body(r)))?
        }
        Style::AulaKunlun => aula_kunlun(link)?,
        Style::Ninjutso { asks_online } => return ninjutso(link, asks_online),
        Style::RedragonM690 => {
            let poll = Poll {
                first: 30,
                gap: 30,
                reads: 2,
            };
            let online = poll.ask(link, &[0x05, 0x80], |r| {
                r.starts_with(&[0x05, 0x80]).then(|| byte(r, 2))?
            })?;
            if online.is_some_and(|online| online != 1) {
                return Ok(State::Away);
            }
            poll.ask(link, &[0x05, 0x90], |r| match *r {
                [0x05, 0x90, 0x11, percent, ..] => Some(level(percent, None)),
                _ => None,
            })?
        }
        Style::CherryMw5500 => {
            drain(link)?;
            link.set_feature(&[0x00, 0x82])?;
            // 回覆沒有指令回聲，前面必須全是 0
            wait_for(link, 200, |r| {
                (r.get(..9)?.iter().all(|b| *b == 0) && byte(r, 10)? == 1)
                    .then(|| level(r[9] & 0x7F, None))
            })?
        }
        Style::Microsoft4000 => {
            drain(link)?;
            for _ in 0..6 {
                link.set_feature(&[0x26, 0x06])?;
                let state = wait_for(link, 150, |r| match *r {
                    [0x21, 0x00, _, _, _, 0x26, 0x06, ..] => Some(State::Away),
                    [0x21, 0x04, percent, _, _, 0x26, 0x06, ..] => Some(level(percent, None)),
                    _ => None,
                })?;
                if let Some(state) = state {
                    return Ok(state);
                }
            }
            None
        }
        Style::Icarus => TALK.ask(link, &[0x06, 0x05], |r| {
            r.starts_with(&[0x06, 0x05, 0x26])
                .then(|| byte(r, 13).map(|percent| level(percent, None)))?
        })?,
        Style::Aj159 => TALK.ask(link, &[0x06, 0x05], |r| match *r {
            [0x06, 0xFA, 0x03, _, _, 0x03, percent, charging, ..] => {
                Some(level(percent, Some(charging == 1)))
            }
            _ => None,
        })?,
        Style::Niceboy => TALK.ask(link, &[0x05, 0x24, 0xFA, 0x48], niceboy)?,
        Style::Nzxt => TALK.ask(link, &[0x4E, 0x02, 0x81, 0x00, 0xB0], |r| {
            let percent = u8::try_from(word_le(r, 17)?).ok()?;
            r.starts_with(&[0x4E, 0x02, 0x97])
                .then(|| Some(level(percent, Some(byte(r, 22)? & 1 != 0))))?
        })?,
        Style::AlienwareKeyboard => {
            drain(link)?;
            link.set_feature(&[0x00, 0x0E, 0xA1])?;
            wait_for(link, 5 * 160, |r| match *body(r) {
                [0x0E, 0xA1, percent, state, ..] => Some(level(percent, Some(state == 4))),
                _ => None,
            })?
        }
        Style::Elecom => match link.get_input(0x03)?[..] {
            [0x03, percent, ..] => Some(level(percent, None)),
            _ => None,
        },
    };
    Ok(state.unwrap_or(State::Silent))
}

fn endgame(link: &mut dyn Link, scene: &Scene) -> LinkResult<Option<State>> {
    let status = |r: &[u8]| {
        Some(match byte(r, 1)? {
            0x01 => Ok(()),
            // 內容是睡著之前的舊值
            0x08 => Err(State::Away),
            0x07 => Err(State::Unfit),
            _ => Err(State::Silent),
        })
    };
    if !is_cable(scene) {
        link.set_feature(&[0xA1, 0x0F, 0x0F])?;
        link.pause(300)?;
        match status(&link.get_feature(0xA1)?) {
            Some(Ok(())) => {}
            Some(Err(state)) => return Ok(Some(state)),
            None => return Ok(None),
        }
    }
    // 第一次的結果是上一次查詢的值
    link.set_feature(&[0xA1, 0xB4])?;
    link.pause(350)?;
    link.get_feature(0xA1)?;
    link.pause(100)?;
    link.set_feature(&[0xA1, 0xB4])?;
    link.pause(350)?;
    let r = link.get_feature(0xA1)?;
    Ok(match status(&r) {
        Some(Ok(())) => byte(&r, 16).map(|percent| level(percent, None)),
        Some(Err(state)) => Some(state),
        None => None,
    })
}

fn vaxee(link: &mut dyn Link) -> LinkResult<Option<State>> {
    let poll = Poll {
        first: 100,
        gap: 200,
        reads: 2,
    };
    // 第 3 個位元組 01 為讀取；02 會寫入設定
    let mut ask = |what: u8| {
        poll.ask(link, &[0x0E, 0xA5, what, 0x01, 0x01], |r| {
            (byte(r, 0)? == 0x0E && byte(r, 2)? == what).then(|| byte(r, 5))?
        })
    };
    let Some(step) = ask(0x0B)? else {
        return Ok(None);
    };
    if step > 20 {
        return Ok(Some(State::Unfit));
    }
    let charging = ask(0x10)?.map(|value| value != 0);
    Ok(Some(match level(step * 5, charging) {
        State::Level(reading) => State::Level(reading.estimated()),
        other => other,
    }))
}

/// `number` 是 M800 Pro 需要的序號；M6X Pro 沒有序號，但會回報是否在線。
fn delux(link: &mut dyn Link, first: u64, number: u8) -> LinkResult<Option<State>> {
    let poll = Poll {
        first,
        gap: 50,
        reads: 3,
    };
    poll.ask(link, &[0x0C, 0x01, 0x20, 0x00, number], |r| {
        if byte(r, 0)? != 0x0C || byte(r, 2)? != 0x20 {
            return None;
        }
        if number == 0 && byte(r, 21)? == 0 {
            return Some(State::Away);
        }
        staged(byte(r, 18)?, byte(r, 19)?)
    })
}

fn mi_x1(link: &mut dyn Link, wired: bool) -> LinkResult<Option<State>> {
    let total = |r: &[u8]| r.iter().map(|b| u16::from(*b)).fold(0, u16::wrapping_add);
    let mut request = [0; 65];
    request[2..5].copy_from_slice(&[0x08, 0x81, 0x01]);
    if !wired {
        request[5] = 0x02;
    }
    let check = total(&request[..63]);
    request[63..].copy_from_slice(&check.to_le_bytes());
    let wait = if wired { 20 } else { 40 };
    let poll = Poll {
        first: wait,
        gap: wait,
        reads: 4,
    };
    poll.ask(link, &request, |r| {
        let fine = byte(r, 1)? == 0x01
            && r.get(2..6)? == &request[2..6]
            && word_le(r, 63)? == total(&r[..63]);
        fine.then(|| level(r[7], wired.then_some(true)))
    })
}

fn finalmouse(link: &mut dyn Link) -> LinkResult<State> {
    let talk = Talk {
        tries: 1,
        gap: 0,
        window: 8 * 60,
    };
    let mut ask = |what: u8| {
        talk.ask(link, &[0x04, 0x02, 0x80 | what], |r| {
            (byte(r, 0)? == 0x05 && byte(r, 2)? & 0x7F == what && byte(r, 3)? > 0)
                .then(|| byte(r, 4))?
        })
    };
    match ask(0x24)? {
        None => return Ok(State::Silent),
        Some(0) => return Ok(State::Away),
        Some(_) => {}
    }
    let Some(percent) = ask(0x26)? else {
        return Ok(State::Mute);
    };
    let charging = ask(0x25)?.map(|value| value == 1);
    Ok(level(percent, charging))
}

fn crociris(p: &[u8]) -> Option<State> {
    if !p.starts_with(&[0x55, 0x12]) || byte(p, 2)? < 5 || byte(p, 3)? != 0 {
        return None;
    }
    let (charging, percent, full) = (byte(p, 4)?, byte(p, 5)?, byte(p, 6)?);
    let (mode, online) = (byte(p, 7)? & 0x0F, byte(p, 8)? == 1);
    let here = mode == 0 || (mode == 1 && online);
    Some(if !here || percent == 0 {
        State::Away
    } else {
        level(percent, Some(charging == 1 || full == 1))
    })
}

fn aula_kunlun(link: &mut dyn Link) -> LinkResult<Option<State>> {
    let talk = Talk {
        tries: 1,
        gap: 0,
        window: 4 * 120,
    };
    let mut ask = |what: u8| {
        talk.ask(link, &[0x0B, what], |r| {
            (r.starts_with(&[0x0A, what]) && byte(r, 3)? == 0)
                .then(|| r.get(4..).map(<[u8]>::to_vec))?
        })
    };
    // 三步依序，任何一步不符就停止
    match ask(0xD0)?.as_deref() {
        Some([1, ..]) => {}
        Some(_) => return Ok(Some(State::Away)),
        None => return Ok(None),
    }
    let name = match ask(0xA0)?.as_deref() {
        Some([0xA6, 0x38, 0x08, 0x2F, ..]) => "AULA 崑崙 X5 Ultra",
        Some([0xA6, 0x38, 0x0C, 0x2F, ..]) => "AULA 崑崙 L5 Ultra",
        Some(_) => return Ok(Some(State::Unfit)),
        None => return Ok(Some(State::Mute)),
    };
    let Some(data) = ask(0x81)? else {
        return Ok(Some(State::Mute));
    };
    let (Some(charging), Some(percent), Some(full)) =
        (byte(&data, 13), byte(&data, 14), byte(&data, 15))
    else {
        return Ok(Some(State::Unfit));
    };
    let percent = if full == 1 { 100 } else { percent };
    Ok(Some(
        match level(percent, Some(charging == 1 || full == 1)) {
            State::Level(reading) => State::Level(Reading {
                name: Some(name.to_string()),
                ..reading
            }),
            other => other,
        },
    ))
}

fn ninjutso(link: &mut dyn Link, asks_online: bool) -> LinkResult<State> {
    let poll = Poll {
        first: 30,
        gap: 30,
        reads: 4,
    };
    let mut ask = |what: u8| {
        poll.ask(link, &[0x06, what, 0x00, 0x00, 0x01], |r| {
            r.starts_with(&[0x06, what]).then(|| byte(r, 8))?
        })
    };
    let online = if asks_online { ask(0x13)? } else { None };
    if online == Some(0) {
        return Ok(State::Away);
    }
    let Some(percent) = ask(0x12)? else {
        return Ok(if online.is_some() {
            State::Mute
        } else {
            State::Silent
        });
    };
    let charging = ask(0x11)?.map(|value| value != 0);
    Ok(level(percent, charging))
}

fn niceboy(r: &[u8]) -> Option<State> {
    let r = r.strip_prefix(&[0x05])?;
    if r.get(1..3)? != [0xFA, 0x48] {
        return None;
    }
    let raw = word_le(r, 3)?;
    if raw == 0 {
        return Some(State::Away);
    }
    let millivolts = u16::try_from(u32::from(raw) * 4_125 / 1_000).ok()?;
    let reading = cell_level(millivolts);
    Some(State::Level(reading.charging(Some(byte(r, 5)? != 0))))
}

pub fn entries() -> Vec<Entry> {
    const ENDGAME: &[Model] = &[
        ("Endgame Gear", "無線滑鼠", &[0x3367_1970], &[]),
        ("Endgame Gear", "XM2w 4K V1", &[], &[0x3367_1968]),
        ("Endgame Gear", "OP1w", &[], &[0x3367_1972]),
        ("Endgame Gear", "XM2w v2", &[], &[0x3367_1982]),
    ];
    const VAXEE: &[Model] = &[
        (
            "VAXEE",
            "無線滑鼠",
            &[0x3057_0005, 0x3057_1001, 0x3057_1002, 0x3057_2001],
            &[],
        ),
        ("VAXEE", "XE", &[], &[0x3057_1003]),
        ("VAXEE", "NP-01S", &[], &[0x3057_1004]),
        ("VAXEE", "AX", &[], &[0x3057_1005]),
        ("VAXEE", "NP-01", &[], &[0x3057_1006]),
        ("VAXEE", "XE-S", &[], &[0x3057_1007]),
        ("VAXEE", "XE-S-L", &[], &[0x3057_1008]),
        ("VAXEE", "NINJUTSO Sora", &[], &[0x3057_1009]),
        ("VAXEE", "E1", &[], &[0x3057_1010]),
        ("VAXEE", "NP-01S V2", &[], &[0x3057_1011]),
        ("VAXEE", "XE V2", &[], &[0x3057_1012]),
        ("VAXEE", "NP-01S Ergo", &[], &[0x3057_1013]),
    ];
    // 滑鼠只在電量或接線狀態改變時送出；接收器由多款滑鼠共用
    const BLOODY: &[Model] = &[
        (
            "Bloody",
            "無線滑鼠",
            &[0x1956_3031, 0x1956_3064, 0x1956_3088, 0x1956_2088],
            &[0x1956_3165, 0x1956_3172],
        ),
        ("Bloody", "R72 Ultra", &[], &[0x1956_3065, 0x1956_3046]),
        ("Bloody", "R72 Pro", &[], &[0x1956_3066, 0x1956_3047]),
        ("Bloody", "R72A2 Ultra", &[], &[0x1956_3154]),
        ("Bloody", "R73 Ultra", &[], &[0x1956_3067]),
        ("Bloody", "R73 Pro", &[], &[0x1956_3068]),
        ("Bloody", "R73 Duo", &[], &[0x1956_3050, 0x1956_3051]),
        ("Bloody", "R73-61F", &[], &[0x1956_2149, 0x1956_2150]),
        (
            "Bloody",
            "R7x Duo3",
            &[],
            &[0x1956_3078, 0x1956_3079, 0x1956_3080, 0x1956_3081],
        ),
        (
            "Bloody",
            "R7x Ultra3 / Pro3",
            &[],
            &[0x1956_3082, 0x1956_3083, 0x1956_3084, 0x1956_3085],
        ),
        ("Bloody", "R76", &[], &[0x1956_3115, 0x1956_3116]),
        ("Bloody", "R76 Duo3", &[], &[0x1956_3117, 0x1956_3118]),
        ("Bloody", "R77 Ultra3", &[], &[0x1956_3139]),
        ("Bloody", "R7x +60E", &[], &[0x1956_1149, 0x1956_1150]),
    ];
    const CROCIRIS: &[Model] = &[
        ("CROCIRIS", "X7", &[0x36F9_AA20], &[0x36F9_AA10]),
        ("CROCIRIS", "X7 Pro Max", &[], &[0x36F9_AA23]),
        ("CROCIRIS", "X7 Ultra Max", &[], &[0x36F9_AA25]),
        ("CROCIRIS", "X7S", &[0x36F9_AA22], &[0x36F9_AA21]),
    ];
    let known = |style, spot| public(Mouse, Odm::Single(style), spot);
    let make = |style, spot| seen(Mouse, Odm::Single(style), spot);
    let one = |template: Entry, brand, name, radio, cable| {
        models(template, &[(brand, name, radio, cable)])
    };
    let any = |page, usage| Spot::exact(page, usage);
    let plain = |spot: Spot| spot.both(0x00, exactly(65));

    let mut all = models(
        known(Style::Endgame, any(0xFF01, 0x0002).feat(0xA1, exactly(64))),
        ENDGAME,
    );
    let vaxee = any(0xFF05, 0x0001).feat(0x0E, exactly(64));
    all.extend(models(known(Style::Vaxee, vaxee), VAXEE));
    all.extend(models(
        make(Style::Vaxee, vaxee),
        &[(
            "VAXEE",
            "無線滑鼠",
            &[0x3057_2002],
            &[0x3057_1014, 0x3057_1015],
        )],
    ));
    all.extend(models(
        make(Style::Crociris, plain(any(0xFF0A, 0x0001))),
        CROCIRIS,
    ));
    let bloody = any(0xFF01, 0x0001).answer(0x06, exactly(8));
    let gm41 = any(0xFF10, 0x0006)
        .mi(1)
        .answer(0xA0, exactly(7))
        .out_len(0);
    let cooler = Spot::page(0xFF0A)
        .mi(3)
        .out(0x46, exactly(64))
        .answer(0x47, exactly(64));
    let delux = any(0xFF00, 0x0001).feat(0x0C, exactly(33));
    let legion = make(Style::LegionPro, delux.mi(1).in_len(0).out_len(0))
        .text(Text::Product("Legion M6X Pro 2.4G"));
    let mi_pro = Spot::page(0xFFEF).feat(0x05, exactly(64));
    let mi_x1 = any(0xFFFF, 0x0001).mi(2).feat(0x00, exactly(65));
    let finalmouse = Spot::page(0xFF00).out(0x04, exactly(64)).answer(0x05, None);
    let kunlun = any(0xFFA8, 0x0002)
        .mi(2)
        .out(0x0B, exactly(64))
        .answer(0x0A, exactly(64));
    let ten = any(0xFF01, 0x0001).mi(2).feat(0x06, exactly(16));
    let sora = Spot::page(0xFF01).mi(2).feat(0x06, exactly(16));
    let redragon = any(0xFF00, 0x0001).mi(1).feat(0x05, exactly(8));
    let cherry = plain(any(0xFF10, 0x0001)).mi(2).feat(0x00, exactly(9));
    let microsoft = any(0x000C, 0x0001)
        .mi(2)
        .feat(0x26, exactly(32))
        .answer(0x21, None);
    let near = any(0xFFB2, 0x0001).both(0x06, exactly(64));
    let niceboy = any(0x0001, 0x0000).mi(0).both(0x05, exactly(33));
    let nzxt = any(0xFFCA, 0x0001).both(0x4E, exactly(64));
    let alienware = any(0xFF00, 0x0001).feat(0x00, exactly(65));
    let elecom = any(0x000C, 0x0001)
        .over(Bus::Bluetooth)
        .answer(0x03, exactly(8));
    all.extend(models(known(Style::Bloody, bloody), BLOODY));
    all.extend(
        [
            one(
                known(Style::Bloody, bloody),
                "Bloody",
                "SG5 Pro",
                &[0x1956_3069],
                &[0x1956_3144],
            ),
            one(
                make(Style::MsiGm31, plain(any(0xFF00, 1)).mi(1)),
                "MSI",
                "Clutch GM31",
                &[0x0DB0_0D3C],
                &[0x0DB0_0D3B],
            ),
            one(
                make(Style::MsiGm31, plain(any(0xFF0D, 0xB0))),
                "MSI",
                "VERSA 300 Elite",
                &[0x0DB0_9E22],
                &[],
            ),
            one(
                make(Style::MsiPro, plain(any(0x00FF, 1))),
                "MSI",
                "VERSA PRO",
                &[0x0DB0_1FC6],
                &[],
            ),
            one(
                make(Style::MsiGm41, gm41),
                "MSI",
                "Clutch GM41",
                &[0x0DB0_0D4C],
                &[0x0DB0_0D4B],
            ),
            one(
                make(Style::CoolerMaster, cooler),
                "Cooler Master",
                "無線滑鼠",
                &[0x2516_01B7],
                &[0x2516_0169, 0x2516_0167],
            ),
            one(
                make(Style::DeluxM800, delux).text(Text::Without("Sora")),
                "Delux",
                "M800 Pro",
                &[0x248A_5B2F],
                &[0x248A_5B2E],
            ),
            one(legion, "Lenovo", "Legion M6X Pro", &[0x17EF_61B7], &[]),
            one(
                make(Style::LegionPro, delux),
                "Lenovo",
                "Legion M6X Pro",
                &[],
                &[0x17EF_61B8],
            ),
            one(
                make(Style::MiPro { target: 0 }, mi_pro.over(Bus::Usb)),
                "小米",
                "滑鼠 4 Pro",
                &[0x2717_5110],
                &[],
            ),
            one(
                make(Style::MiPro { target: 1 }, mi_pro.over(Bus::Bluetooth)),
                "小米",
                "滑鼠 4 Pro",
                &[0x2717_5111],
                &[],
            ),
            one(
                make(Style::MiX1, mi_x1),
                "小米",
                "X1",
                &[0x2717_50A5],
                &[0x2717_50A6],
            ),
            one(
                make(Style::Finalmouse, finalmouse),
                "Finalmouse",
                "UltralightX",
                &[0x361D_0100],
                &[],
            ),
            one(
                make(Style::AulaKunlun, kunlun),
                "AULA",
                "崑崙 X5 / L5 Ultra",
                &[0x38A6_28F9, 0x38A6_2F1A],
                &[],
            ),
            one(
                known(Style::Ninjutso { asks_online: true }, ten),
                "Ninjutso",
                "Ten",
                &[0x093A_EB01],
                &[0x093A_E020],
            ),
            one(
                make(Style::Ninjutso { asks_online: false }, sora),
                "Ninjutso",
                "Sora V3",
                &[0x093A_EB02],
                &[0x093A_E010],
            ),
            one(
                make(Style::RedragonM690, redragon),
                "Redragon",
                "M690 PRO",
                &[0x258A_002F],
                &[],
            ),
            one(
                make(Style::CherryMw5500, cherry).text(Text::Both("CHERRY", "MW5500 Dongle")),
                "Cherry",
                "MW5500",
                &[0x046A_0133],
                &[],
            ),
            one(
                make(Style::Microsoft4000, microsoft),
                "Microsoft",
                "Wireless Mobile Mouse 4000",
                &[0x045E_07B2],
                &[],
            ),
            one(
                make(Style::Icarus, near),
                "Press Play",
                "ICARUS V2",
                &[0x7768_6434],
                &[],
            ),
            one(
                make(Style::Aj159, near.mi(1)),
                "AJAZZ",
                "AJ159NL P",
                &[0x7768_6425],
                &[],
            ),
            one(
                make(Style::Niceboy, niceboy).held(),
                "Niceboy",
                "MW400",
                &[0x248A_FA02],
                &[],
            ),
            one(
                make(Style::Nzxt, nzxt),
                "NZXT",
                "Lift Elite",
                &[0x1E71_2101],
                &[],
            ),
            one(
                make(Style::Elecom, elecom),
                "ELECOM",
                "藍牙滑鼠",
                &[0x056E_00E5],
                &[],
            ),
        ]
        .concat(),
    );
    all.extend(models(
        seen(Keyboard, Odm::Single(Style::AlienwareKeyboard), alienware),
        &[("Alienware", "Pro Wireless Keyboard", &[0x413C_211D], &[])],
    ));
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::sum;
    use crate::testing::{Script, only, padded, read_as, read_on, state};

    /// 在指定位置放入數值，其餘為 0。
    fn at(len: usize, values: &[(usize, u8)]) -> Vec<u8> {
        let mut r = vec![0; len];
        for (at, value) in values {
            r[*at] = *value;
        }
        r
    }

    /// 規格範例中「一問一答」的裝置。
    /// 截短的回覆只當作沒有回應。
    #[test]
    fn short_msi_replies_are_ignored() {
        let entry = crate::registry::entries()
            .iter()
            .find(|e| e.protocol == crate::registry::Protocol::Odm(Odm::Single(Style::MsiPro)))
            .expect("MSI");
        let ask = |reply: &[u8]| {
            let request: &[u8] = &[0, 0x0D, 0xB0, 1, 0, 0, 0, 5];
            let mut link = Script::new().expect(request, &[reply]);
            crate::testing::state(crate::testing::read_entry(
                entry,
                crate::Bus::Usb,
                &[],
                &mut link,
            ))
        };
        let reply = [0, 0x0D, 0xB0, 1, 0, 0, 0, 5, 0, 0x30, 1];
        for len in 0..reply.len() {
            assert_eq!(ask(&reply[..len]), State::Silent, "{len}");
        }
        assert_eq!(ask(&reply), level(48, Some(true)));
    }

    #[test]
    fn single_question_devices() {
        type Case<'a> = (u32, &'a [u8], Vec<u8>, u8, Option<bool>);
        let cases: [Case; 8] = [
            (
                0x0DB0_0D3C,
                &[0, 0x0F, 0x20],
                at(65, &[(1, 0x0F), (2, 0x20), (15, 0xBC)]),
                60,
                Some(true),
            ),
            (
                0x0DB0_1FC6,
                &[0, 0x0D, 0xB0, 1, 0, 0, 0, 5],
                padded(&[0, 0x0D, 0xB0, 1, 0, 0, 0, 5, 0, 0x30], 65),
                48,
                Some(false),
            ),
            (
                0x2516_01B7,
                &[0x46, 0x81],
                at(64, &[(0, 0x47), (1, 0x81), (10, 0x34)]),
                52,
                Some(false),
            ),
            (
                0x36F9_AA20,
                &[0, 0xAA, 0x12],
                padded(&[0, 0x55, 0x12, 5, 0, 0, 0x47, 0, 1, 1], 65),
                71,
                Some(false),
            ),
            (
                0x7768_6434,
                &[6, 5],
                at(64, &[(0, 6), (1, 5), (2, 0x26), (13, 0x4D)]),
                77,
                None,
            ),
            (
                0x7768_6425,
                &[6, 5],
                padded(&[6, 0xFA, 3, 0, 0, 3, 0x4D, 1], 64),
                77,
                Some(true),
            ),
            (
                0x1E71_2101,
                &[0x4E, 2, 0x81, 0, 0xB0],
                at(
                    64,
                    &[
                        (0, 0x4E),
                        (1, 2),
                        (2, 0x97),
                        (8, 0x6E),
                        (9, 0x0F),
                        (17, 0x50),
                    ],
                ),
                80,
                Some(false),
            ),
            // 原始 933 → 約 3849 mV → 估計約 50%
            (
                0x248A_FA02,
                &[5, 0x24, 0xFA, 0x48],
                padded(&[5, 0x24, 0xFA, 0x48, 0xA5, 3], 33),
                50,
                Some(false),
            ),
        ];
        for (ids, ask, reply, percent, charging) in cases {
            let (vendor, product) = ((ids >> 16) as u16, (ids & 0xFFFF) as u16);
            // 太短與別的回覆先略過
            let mut link = Script::new().expect(ask, &[&[], &reply[..2], &[0xEE; 64], &reply]);
            let reading = only(read_as(vendor, product, &mut link));
            assert_eq!(reading.percent, Some(percent), "{ids:08X}");
            assert_eq!(reading.charging, charging, "{ids:08X}");
        }
    }

    /// 規格範例：85%；睡眠時內容是舊值。
    #[test]
    fn endgame_uses_the_second_answer() {
        let probe: &[u8] = &[0xA1, 0x0F, 0x0F];
        let ask: &[u8] = &[0xA1, 0xB4];
        let fresh = at(64, &[(0, 0xA1), (1, 1), (16, 0x55), (17, 0xB4), (18, 0x0F)]);
        let old = at(64, &[(0, 0xA1), (1, 1), (16, 0x20)]);
        let mut link = Script::new()
            .expect_feature(probe)
            .fetch(0xA1, &[0xA1, 1])
            .expect_feature(ask)
            .fetch(0xA1, &old)
            .expect_feature(ask)
            .fetch(0xA1, &fresh);
        assert_eq!(only(read_as(0x3367, 0x1970, &mut link)).percent, Some(85));
        let mut asleep = Script::new().expect_feature(probe).fetch(0xA1, &[0xA1, 8]);
        assert_eq!(state(read_as(0x3367, 0x1970, &mut asleep)), State::Away);
    }

    /// 規格範例：75%。
    #[test]
    fn vaxee_counts_in_twentieths() {
        let mut link = Script::new()
            .expect_feature(&[0x0E, 0xA5, 0x0B, 1, 1])
            .fetch(0x0E, &padded(&[0x0E, 0xA5, 0x0B, 0, 1, 0x0F], 64))
            .expect_feature(&[0x0E, 0xA5, 0x10, 1, 1])
            .fetch(0x0E, &padded(&[0x0E, 0xA5, 0x10, 0, 1, 1], 64));
        let reading = only(read_as(0x3057, 0x1002, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(75), Some(true)));
        let mut link = Script::new()
            .expect_feature(&[0x0E, 0xA5, 0x0B, 1, 1])
            .fetch(0x0E, &padded(&[0x0E, 0xA5, 0x0B, 0, 1, 21], 64));
        assert_eq!(state(read_as(0x3057, 0x1002, &mut link)), State::Unfit);
    }

    /// 規格範例：Bloody 73%、GM41 原始值 100 → 約 69%。
    #[test]
    fn passive_mice() {
        let mut link = Script::new().queued(&[6, 0x56, 0x49, 0, 0, 0, 0, 0]);
        assert_eq!(only(read_as(0x1956, 0x3069, &mut link)).percent, Some(73));
        let mut off = Script::new().queued(&[6, 0x56, 0xFF, 0, 0, 0, 0, 0]);
        assert_eq!(state(read_as(0x1956, 0x3069, &mut off)), State::Away);
        for (raw, percent) in [(100, 69), (200, 100)] {
            let mut link = Script::new().queued(&[0xA0, raw, 7, 0, 0, 0, 0]);
            let got = only(read_as(0x0DB0, 0x0D4C, &mut link));
            assert_eq!(got.percent, Some(percent));
            assert_eq!(link.sent().len(), 0);
        }
        let mut other = Script::new().queued(&[0xA0, 100, 6, 0, 0, 0, 0]);
        assert_eq!(state(read_as(0x0DB0, 0x0D4C, &mut other)), State::Silent);
    }

    /// 規格範例：Delux／M6X Pro 66% 充電、小米 55% 與 83%。
    #[test]
    fn feature_mice() {
        let r = at(
            33,
            &[(0, 0x0C), (1, 1), (2, 0x20), (18, 0x42), (19, 1), (21, 1)],
        );
        let mut link = Script::new()
            .expect_feature(&[0x0C, 1, 0x20, 0, 1])
            .fetch(0x0C, &r);
        assert_eq!(only(read_as(0x248A, 0x5B2F, &mut link)).percent, Some(66));
        let mut asleep = r;
        asleep[21] = 0;
        let mut link = Script::new()
            .expect_feature(&[0x0C, 1, 0x20, 0, 0])
            .fetch(0x0C, &asleep);
        assert_eq!(state(read_as(0x17EF, 0x61B7, &mut link)), State::Away);

        let mut link = Script::new()
            .expect_feature(&[5, 0, 0x16])
            .fetch(5, &padded(&[5, 0, 0x16, 0, 0, 0x37], 64));
        assert_eq!(only(read_as(0x2717, 0x5110, &mut link)).percent, Some(55));
        let ask = at(65, &[(2, 8), (3, 0x81), (4, 1), (5, 2), (63, 0x8C)]);
        let reply = at(
            65,
            &[
                (1, 1),
                (2, 8),
                (3, 0x81),
                (4, 1),
                (5, 2),
                (7, 0x53),
                (63, 0xE0),
            ],
        );
        let mut link = Script::new()
            .expect_feature(&ask)
            .fetch(0, &at(65, &[(1, 2)]))
            .fetch(0, &reply);
        assert_eq!(only(read_as(0x2717, 0x50A5, &mut link)).percent, Some(83));
        // 有線請求的檢查碼
        let wired = at(65, &[(2, 8), (3, 0x81), (4, 1), (63, 0x8A)]);
        let mut link = Script::new().expect_feature(&wired);
        read_as_silent(0x2717, 0x50A6, &mut link);
        assert_eq!(sum(&wired[..63]), 0x8A);
    }

    /// 讀取會因腳本結束而失敗，只檢查送出的內容。
    fn read_as_silent(vendor: u16, product: u16, link: &mut Script) {
        let entry = crate::testing::entry(vendor, product, 0);
        let scene = Scene {
            entry,
            bus: Bus::Usb,
            output_ids: &[],
            feature_ids: &[],
            fresh: true,
            last: None,
            try_unverified: true,
            full: false,
        };
        assert!(entry.read(link, &scene).is_err());
        link.finished();
    }

    /// 規格範例：64%；醒著卻不回答電量。
    #[test]
    fn finalmouse_and_kunlun_ask_in_order() {
        let online = padded(&[5, 2, 0x24, 1, 1], 64);
        let mut link = Script::new()
            .expect(&[4, 2, 0xA4], &[&online])
            .expect(
                &[4, 2, 0xA6],
                &[&padded(&[5, 2, 0x26, 3, 0x40, 0x0A, 0x0F], 64)],
            )
            .expect(&[4, 2, 0xA5], &[&padded(&[5, 2, 0x25, 1, 1], 64)]);
        let reading = only(read_as(0x361D, 0x0100, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(64), Some(true)));
        let mut mute = Script::new().expect(&[4, 2, 0xA4], &[&online]);
        assert_eq!(state(read_as(0x361D, 0x0100, &mut mute)), State::Mute);

        let level = at(64, &[(0, 0x0A), (1, 0x81), (17, 1), (18, 0x3A)]);
        let who = padded(&[0x0A, 0xA0, 0, 0, 0xA6, 0x38, 0x0C, 0x2F], 64);
        let mut link = Script::new()
            .expect(&[0x0B, 0xD0], &[&padded(&[0x0A, 0xD0, 0, 0, 1], 64)])
            .expect(&[0x0B, 0xA0], &[&who])
            .expect(&[0x0B, 0x81], &[&level]);
        let reading = only(read_as(0x38A6, 0x28F9, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(58), Some(true)));
        assert_eq!(reading.name.as_deref(), Some("AULA 崑崙 L5 Ultra"));
        // 不是認識的滑鼠就停止
        let mut link = Script::new()
            .expect(&[0x0B, 0xD0], &[&padded(&[0x0A, 0xD0, 0, 0, 1], 64)])
            .expect(&[0x0B, 0xA0], &[&padded(&[0x0A, 0xA0], 64)]);
        assert_eq!(state(read_as(0x38A6, 0x28F9, &mut link)), State::Unfit);
        assert_eq!(link.sent().len(), 2);
    }

    /// 規格範例：49%；回覆可能只有 9 位元組。
    #[test]
    fn ninjutso_and_redragon() {
        let mut link = Script::new()
            .expect_feature(&[6, 0x13, 0, 0, 1])
            .fetch(6, &[6, 0x13, 0, 0, 0, 0, 1, 0, 1])
            .expect_feature(&[6, 0x12, 0, 0, 1])
            .fetch(6, &[6, 0x13, 0, 0, 0, 0, 1, 0, 1])
            .fetch(6, &[6, 0x12, 0, 0, 0, 0, 1, 0, 0x31])
            .expect_feature(&[6, 0x11, 0, 0, 1])
            .fetch(6, &[6, 0x11, 0, 0, 0, 0, 1, 0, 0]);
        let reading = only(read_as(0x093A, 0xEB01, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(49), Some(false)));
        let mut link = Script::new()
            .expect_feature(&[5, 0x80])
            .fetch(5, &[5, 0x80, 1, 0, 0, 0, 0, 0])
            .expect_feature(&[5, 0x90])
            .fetch(5, &[5, 0x90, 0x11, 0x3F, 0, 0, 0, 0]);
        assert_eq!(only(read_as(0x258A, 0x002F, &mut link)).percent, Some(63));
    }

    /// 規格範例：Cherry 67%、Microsoft 88%、Alienware 59%、ELECOM 70%。
    #[test]
    fn mixed_transports() {
        let mut link = Script::new()
            .expect_feature(&[0, 0x82])
            .arriving(&at(65, &[(1, 9), (9, 0x20), (10, 1)]))
            .arriving(&at(65, &[(9, 0x43), (10, 1)]));
        assert_eq!(only(read_as(0x046A, 0x0133, &mut link)).percent, Some(67));

        let mut link = Script::new()
            .expect_feature(&[0x26, 6])
            .arriving(&[0x27, 0, 0])
            .arriving(&padded(&[0x21, 4, 0x58, 0, 0, 0x26, 6], 32));
        assert_eq!(only(read_as(0x045E, 0x07B2, &mut link)).percent, Some(88));

        let mut link = Script::new()
            .expect_feature(&[0, 0x0E, 0xA1])
            .arriving(&padded(&[0x0E, 0xA1, 0x3B], 64));
        assert_eq!(only(read_as(0x413C, 0x211D, &mut link)).percent, Some(59));

        let mut link = Script::new().fetch(3, &[3, 0x46, 0, 0, 0, 0, 0, 0]);
        let states = read_on(0x056E, 0x00E5, Bus::Bluetooth, &[], &mut link);
        assert_eq!(only(states).percent, Some(70));
    }
}
