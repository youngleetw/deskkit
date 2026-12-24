//! Nordic 1915 的產品：CHAOS、Ninjutso Sora V2、Sprime PM1。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::{Model, Poll, Style as Odm, Talk, is_cable, level, models, seen};
use crate::engine::Access;
use crate::link::{Link, LinkResult, byte};
use crate::reading::{Reading, State};
use crate::registry::{Entry, Scene, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Chaos,
    /// feature 報告 05；`sprime` 的 0% 代表睡眠
    Feature {
        sprime: bool,
    },
}

impl Style {
    pub const fn access(self) -> Access {
        match self {
            Self::Chaos => Access::Converse,
            Self::Feature { .. } => Access::FeatureOnly,
        }
    }
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let wired = is_cable(scene);
    let state = match style {
        Style::Chaos => {
            let talk = Talk {
                tries: 2,
                gap: 50,
                window: 6 * 120,
            };
            let target = if wired { 0x01 } else { 0x02 };
            talk.ask(link, &[0x02, 0x11, target], |r| match *r {
                [0x02, 0x03, percent @ 1..=255, ..] => Some(level(percent, None)),
                // 充電中，但沒有百分比
                [0x02, 0x02, x, y, ..] if wired && (x, y) != (0, 0) => {
                    Some(State::Level(Reading::unknown_level(Some(true))))
                }
                _ => None,
            })?
        }
        Style::Feature { sprime } => {
            let poll = Poll {
                first: if sprime { 15 } else { 80 },
                gap: if sprime { 15 } else { 90 },
                reads: 4,
            };
            poll.ask(link, &[0x05, 0x15, 0x00, 0x00, 0x01], |r| {
                feature(r, sprime, wired)
            })?
        }
    };
    Ok(state.unwrap_or(State::Silent))
}

fn feature(r: &[u8], sprime: bool, wired: bool) -> Option<State> {
    let (percent, charging, full, online) = (byte(r, 9)?, byte(r, 10)?, byte(r, 11)?, byte(r, 12)?);
    if !r.starts_with(&[0x05, 0x15]) {
        return None;
    }
    Some(if (!wired && online == 0) || (sprime && percent == 0) {
        State::Away
    } else if full != 0 {
        level(100, Some(true))
    } else {
        level(percent, Some(charging != 0))
    })
}

pub fn entries() -> Vec<Entry> {
    const FIRST: &[Model] = &[
        ("CHAOS", "M1", &[0x1915_520B], &[]),
        ("CHAOS", "M1 PRO", &[0x1915_530B], &[]),
        ("CHAOS", "M2 PRO", &[0x1915_540B], &[]),
        ("CHAOS", "M3 PRO", &[0x1915_550B], &[]),
    ];
    const SECOND: &[Model] = &[
        ("CHAOS", "M1", &[0x1915_520C], &[0x1915_521C]),
        ("CHAOS", "M1 PRO", &[0x1915_530C], &[0x1915_531C]),
        ("CHAOS", "M2 PRO", &[0x1915_540C], &[0x1915_541C]),
        ("CHAOS", "M3 PRO", &[0x1915_550C], &[0x1915_551C]),
    ];
    const SPRIME: &[Model] = &[(
        "Sprime",
        "PM1",
        &[0x1915_AC1C, 0x1915_AD8C],
        &[0x1915_AC11, 0x1915_AC12, 0x1915_AC13],
    )];
    let make = |style, spot| seen(Mouse, Odm::Nordic(style), spot);
    let chaos = |page| make(Style::Chaos, Spot::exact(page, 1).both(0x02, exactly(33)));
    let feature =
        |sprime, spot: Spot| make(Style::Feature { sprime }, spot.feat(0x05, exactly(32)));
    [
        models(chaos(0xFF00), FIRST),
        models(chaos(0xFF0A), SECOND),
        models(
            feature(false, Spot::page(0xFFA0)),
            &[("Ninjutso", "Sora V2", &[0x1915_AE1C], &[0x1915_AE11])],
        ),
        models(
            feature(false, Spot::exact(0xFFA0, 0x0001)),
            &[(
                "Ninjutso",
                "Sora V2 8K",
                &[
                    0x1915_AE8A,
                    0x1915_AE8C,
                    0x1915_AE12,
                    0x1915_AE14,
                    0x1915_AE16,
                ],
                &[],
            )],
        ),
        models(feature(true, Spot::exact(0xFFA0, 0x0001)), SPRIME),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    /// 規格範例：45%；接線充電時沒有百分比。
    #[test]
    fn chaos() {
        let mut link = Script::new().expect(
            &[2, 0x11, 2],
            &[&padded(&[2, 2, 1], 33), &padded(&[2, 3, 0x2D], 33)],
        );
        assert_eq!(only(read_as(0x1915, 0x540C, &mut link)).percent, Some(45));
        let mut wired = Script::new().expect(&[2, 0x11, 1], &[&padded(&[2, 2, 1], 33)]);
        let reading = only(read_as(0x1915, 0x541C, &mut wired));
        assert_eq!((reading.percent, reading.charging), (None, Some(true)));
    }

    /// 規格範例：79% 充電、已連線。
    #[test]
    fn feature_05() {
        let mut r = padded(&[5, 0x15], 32);
        r[9..13].copy_from_slice(&[0x4F, 1, 0, 1]);
        let ask: &[u8] = &[5, 0x15, 0, 0, 1];
        for product in [0xAE1C, 0xAC1C] {
            let mut link = Script::new()
                .expect_feature(ask)
                .fetch(5, &[5, 0x14, 0])
                .fetch(5, &r);
            let reading = only(read_as(0x1915, product, &mut link));
            assert_eq!((reading.percent, reading.charging), (Some(79), Some(true)));
        }
        r[12] = 0;
        let mut link = Script::new().expect_feature(ask).fetch(5, &r);
        assert_eq!(state(read_as(0x1915, 0xAE1C, &mut link)), State::Away);
        assert_eq!(feature(&r, false, true), Some(level(79, Some(true))));
    }
}
