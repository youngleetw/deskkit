//! Beken 1D57（Attack Shark、Inphic）：接收器約每 2 秒主動送出報告 03，只聽不問。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::{Model, Style as Odm, level, listen, models, public};
use crate::link::{Link, LinkResult};
use crate::reading::{Reading, State};
use crate::registry::{Entry, Scene, Spot, Text, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Usual,
    /// G3 Pro 用的接收器約 4 秒才送出一次
    Slow,
    /// 充電時電量值不再更新
    G3Cable,
    /// 型號代碼 00、01，電量以十分位回報
    Tenths,
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let window = if style == Style::Usual { 2_300 } else { 4_500 };
    listen(link, scene, window, |r| push(r, style))
}

/// 型號代碼的品牌與名稱；接收器可能換配別的型號，每份報告都重新判斷。
const fn model(code: u8) -> Option<&'static str> {
    Some(match code {
        0x07 => "Attack Shark X11 SE",
        0x0E => "Attack Shark G3 Pro",
        0x10 => "Attack Shark R1",
        0x4D => "Attack Shark X3",
        0x4E => "Attack Shark X3 Max",
        0x55 => "Attack Shark X11",
        0x85 => "Attack Shark X6",
        0xBE => "Attack Shark X11 Pro",
        0x41 => "Inphic IN6",
        0x42 => "Inphic IN9",
        0x71 => "Inphic IN10 Pro",
        0x72 => "Inphic IN10 3D",
        0x73 => "Inphic IN10R Max",
        0x74 => "Inphic IN10 Max",
        0x90 => "Inphic IN9 Ultra",
        0x92 => "Inphic IN6 SE",
        0x93 => "Inphic IN10",
        0x95 => "Inphic IN9 Pro",
        0x98 => "Inphic IN10R",
        0x99 => "Inphic INX",
        _ => return None,
    })
}

fn push(r: &[u8], style: Style) -> Option<State> {
    let [0x03, code, mark @ (0x40 | 0x41), stage, value] = *r else {
        return None;
    };
    if style == Style::Tenths {
        return (code <= 1 && mark == 0x40 && (1..=10).contains(&value))
            .then(|| State::of(Reading::percent(value * 10).estimated()));
    }
    let name = model(code).map(str::to_string);
    let named = |reading: Reading| {
        Some(State::Level(Reading {
            name: name.clone(),
            ..reading
        }))
    };
    if code == 0x10 {
        // 這一欄是 DPI 段，不是充電狀態
        return (1..=10)
            .contains(&value)
            .then(|| named(Reading::percent(value * 10).estimated()))?;
    }
    let (charging, full) = match (code, stage) {
        (_, 1) => (false, false),
        (0x4E, 2) | (_, 3 | 0x80) => (true, false),
        (_, 2) => (true, true),
        _ => return None,
    };
    if style == Style::G3Cable && charging && !full {
        return named(Reading::unknown_level(Some(true)));
    }
    let percent = match (code, value) {
        _ if full => 100,
        // 沒有字串佐證的 00、01 可能是以十分位回報的型號
        (0x00 | 0x01, _) => return None,
        (0x85, 1..=10) => value * 10,
        _ => value,
    };
    match level(percent, Some(charging)) {
        State::Level(reading) if reading.percent.is_some() => named(reading),
        _ => None,
    }
}

pub fn entries() -> Vec<Entry> {
    const LIST: &[Model] = &[
        ("Attack Shark", "R1", &[], &[0x1D57_FA61]),
        ("Attack Shark", "X11", &[], &[0x1D57_FA55]),
        ("Attack Shark", "X3", &[], &[0x1D57_FA50]),
        ("Attack Shark", "X6", &[0x1D57_FA62], &[0x1D57_FA56]),
        // FF00:0001 在部分韌體是設定通道，讀不到版本就只用這個集合
        ("Inphic", "無線滑鼠", &[0x1D57_FA65], &[]),
    ];
    const RECEIVER: &[Model] = &[("Attack Shark", "無線滑鼠", &[0x1D57_FA60], &[])];
    const G3: &[Model] = &[("Attack Shark", "G3 Pro", &[], &[0x1D57_212C])];
    let spot = Spot::exact(0x000A, 0x0000).answer(0x03, exactly(5));
    let make = |style, spot| public(Mouse, Odm::Beken(style), spot);
    let mut all = models(make(Style::Usual, spot), LIST);
    all.extend(models(make(Style::Slow, spot), RECEIVER));
    let cable = make(Style::G3Cable, spot.mi(2)).text(Text::Product("G3PRO Mouse"));
    all.extend(models(cable, G3));
    for name in ["GM3323D", "GM3324D Pro"] {
        let list: &[Model] = &[("", name, &[0x1D57_FA60], &[])];
        all.extend(models(
            make(Style::Tenths, spot).text(Text::Product(name)),
            list,
        ));
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, read_as, read_entry, state};

    /// 規格範例：X11 64%、R1 70%（充電未知）。
    #[test]
    fn the_model_code_decides_the_scale() {
        for (report, percent, charging, name) in [
            (
                [3, 0x55, 0x40, 1, 0x40],
                64,
                Some(false),
                "Attack Shark X11",
            ),
            ([3, 0x10, 0x40, 3, 7], 70, None, "Attack Shark R1"),
            ([3, 0x85, 0x41, 1, 8], 80, Some(false), "Attack Shark X6"),
            ([3, 0x85, 0x41, 1, 55], 55, Some(false), "Attack Shark X6"),
            (
                [3, 0x4E, 0x40, 2, 60],
                60,
                Some(true),
                "Attack Shark X3 Max",
            ),
            ([3, 0x42, 0x40, 2, 0], 100, Some(true), "Inphic IN9"),
        ] {
            let mut link = Script::new().queued(&report);
            let reading = only(read_as(0x1D57, 0xFA60, &mut link));
            assert_eq!(reading.percent, Some(percent));
            assert_eq!(reading.charging, charging);
            assert_eq!(reading.name.as_deref(), Some(name));
            assert_eq!(link.sent().len(), 0);
        }
    }

    #[test]
    fn unusable_reports_are_skipped() {
        for bad in [
            &[3, 0x55, 0x40, 1][..],
            &[3, 0x55, 0x40, 1, 64, 0],
            &[4, 0x55, 0x40, 1, 64],
            &[3, 0x55, 0x42, 1, 64],
            &[3, 0x55, 0x40, 1, 101],
            &[3, 0x55, 0x40, 1, 0],
            &[3, 0x55, 0x40, 9, 64],
            &[3, 0x10, 0x40, 1, 11],
            &[3, 0x00, 0x40, 1, 7],
        ] {
            let mut link = Script::new().queued(bad);
            assert_eq!(state(read_as(0x1D57, 0xFA60, &mut link)), State::Silent);
        }
    }

    #[test]
    fn frozen_and_tenth_scale_products() {
        let mut link = Script::new().queued(&[3, 0x0E, 0x40, 3, 50]);
        let reading = only(read_as(0x1D57, 0x212C, &mut link));
        assert_eq!((reading.percent, reading.charging), (None, Some(true)));
        let gm = crate::testing::entry(0x1D57, 0xFA60, 1);
        let mut link = Script::new().queued(&[3, 0, 0x40, 1, 7]);
        let reading = only(read_entry(gm, crate::Bus::Usb, &[], &mut link));
        assert_eq!(reading.percent, Some(70));
    }
}
