//! ATK 專用協定（373B）：Nordic 54L、`MouseInfo` 與 Holtek 三種。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::{Model, Style as Odm, Talk, flagged, is_cable, level, models, public, seen};
use crate::link::{Link, LinkResult, body, byte, drain, sum, wait_for};
use crate::reading::State;
use crate::registry::{Entry, Scene, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// `asks_charging`：共用接收器不能問充電狀態
    Nordic {
        asks_charging: bool,
    },
    MouseInfo,
    Holtek,
}

/// 查詢一個數值：`07` 電量、`0F` 充電。
fn nordic_value(link: &mut dyn Link, wired: bool, what: u8, window: u64) -> LinkResult<Option<u8>> {
    let mut request = [0x08, 0, 0x72, 0x02, 0x00, u8::from(!wired), what, 0x01];
    request[1] = sum(&request[2..]);
    let talk = Talk {
        tries: 1,
        gap: 0,
        window,
    };
    talk.ask(link, &request, |r| match *r {
        [0x08, 0x72, 0x00, _, _, got, 1..=255, value, ..] if got == what => Some(value),
        _ => None,
    })
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let state = match style {
        Style::Nordic { asks_charging } => {
            let wired = is_cable(scene);
            let Some(percent) = nordic_value(link, wired, 0x07, 6 * 150)? else {
                return Ok(State::Silent);
            };
            let charging = if asks_charging {
                nordic_value(link, wired, 0x0F, 6 * 120)?.map(|value| value != 0)
            } else {
                None
            };
            Some(level(percent, charging))
        }
        Style::MouseInfo => {
            let talk = Talk {
                tries: 1,
                gap: 0,
                window: 4 * 160,
            };
            talk.ask(link, &[0x0B, 0x13], mouse_info)?
        }
        Style::Holtek => {
            drain(link)?;
            link.set_feature(&[0x00, 0x82])?;
            wait_for(link, 6 * 180, |r| {
                let p = body(r);
                (p.len() >= 10 && byte(p, 0)? == 0x82).then(|| byte(p, 8).map(flagged))?
            })?
        }
    };
    Ok(state.unwrap_or(State::Silent))
}

fn mouse_info(r: &[u8]) -> Option<State> {
    let p = r.strip_prefix(&[0x0B])?;
    if byte(p, 0)? != 0x13 || byte(p, 2)? != 0 {
        return None;
    }
    let full = byte(p, 18)? == 1;
    let charging = byte(p, 16)? == 1;
    let percent = if full { 100 } else { byte(p, 17)? };
    Some(level(percent, Some(charging || full)))
}

pub fn entries() -> Vec<Entry> {
    const THIRD: &[Model] = &[
        ("ATK", "8K L0", &[0x373B_124F], &[]),
        ("ATK", "PHANTOM", &[0x373B_12F5], &[]),
        ("ATK", "ZERO", &[], &[0x373B_1154]),
    ];
    const HOLTEK: &[Model] = &[
        ("ATK", "A9 Pro", &[], &[0x373B_112D]),
        ("ATK", "U2 Pro", &[], &[0x373B_10EC]),
        ("ATK", "X1", &[], &[0x373B_10D8]),
    ];
    let long = Spot::exact(0xFF05, 0x0001).both(0x08, exactly(64));
    let nordic =
        |asks_charging, spot| public(Mouse, Odm::Atk(Style::Nordic { asks_charging }), spot);
    let third = long.mi(3).feat_len(0);
    let info = Spot::exact(0xFFA0, 0x0002).both(0x0B, exactly(64));
    let holtek = Spot::exact(0xFF10, 0x0001).feat(0x00, exactly(9));
    [
        models(nordic(true, third), THIRD),
        // 多款滑鼠共用這個接收器，不能問充電狀態
        models(
            nordic(false, third),
            &[("ATK", "8K L1", &[0x373B_1155], &[])],
        ),
        // 同一個產品 ID 的另一款，以介面與另有的 feature 報告分辨
        models(
            nordic(true, long.mi(1).feat_len(32)),
            &[("ATK", "8K M1", &[0x373B_12F5], &[])],
        ),
        models(
            seen(Mouse, Odm::Atk(Style::MouseInfo), info),
            &[("ATK", "A9 Pro Max", &[], &[0x373B_1147])],
        ),
        models(seen(Mouse, Odm::Atk(Style::Holtek), holtek), HOLTEK),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, state};

    const LEVEL: &[u8] = &[8, 0x7D, 0x72, 2, 0, 1, 7, 1];
    const CHARGING: &[u8] = &[8, 0x85, 0x72, 2, 0, 1, 0x0F, 1];

    /// 規格範例：83%、充電中；確認封包不是讀數。
    #[test]
    fn nordic_level_then_charging() {
        let ack = padded(&[8, 0x72, 2, 0, 0, 7, 1, 1], 64);
        let level = padded(&[8, 0x72, 0, 0, 0, 7, 1, 0x53], 64);
        let charging = padded(&[8, 0x72, 0, 0, 0, 0x0F, 1, 1], 64);
        let mut link = Script::new()
            .expect(LEVEL, &[&ack, &level])
            .expect(CHARGING, &[&charging]);
        let reading = only(read_as(0x373B, 0x124F, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(83), Some(true)));

        // 共用接收器只問電量
        let mut shared = Script::new().expect(LEVEL, &[&level]);
        let reading = only(read_as(0x373B, 0x1155, &mut shared));
        assert_eq!((reading.percent, reading.charging), (Some(83), None));
        assert_eq!(shared.sent().len(), 1);

        let wired: &[u8] = &[8, 0x7C, 0x72, 2, 0, 0, 7, 1];
        let mut zero = Script::new().expect(wired, &[&ack]);
        assert_eq!(state(read_as(0x373B, 0x1154, &mut zero)), State::Silent);
    }

    /// 規格範例：91% 充電、60% 充電。
    #[test]
    fn wired_formats() {
        let mut info = vec![0; 64];
        info[..2].copy_from_slice(&[0x0B, 0x13]);
        info[17..21].copy_from_slice(&[1, 0x5B, 0, 1]);
        let mut link = Script::new().expect(&[0x0B, 0x13], &[&info[..15], &info]);
        assert_eq!(only(read_as(0x373B, 0x1147, &mut link)).percent, Some(91));

        let mut holtek = vec![0; 65];
        (holtek[1], holtek[9], holtek[10]) = (0x82, 0xBC, 1);
        let mut link = Script::new()
            .expect_feature(&[0, 0x82])
            .arriving(&holtek[..8])
            .arriving(&holtek);
        let reading = only(read_as(0x373B, 0x10D8, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(60), Some(true)));
    }
}
