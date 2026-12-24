//! ATK 專用協定（373B）：Nordic 54L、`MouseInfo` 與 Holtek 三種。

use deskkit_common::WirelessDeviceKind::Mouse;

use super::{Model, Style as Odm, Talk, flagged, is_cable, level, models, public, seen};
use crate::link::{Link, LinkResult, body, byte, drain, sum, wait_for};
use crate::reading::State;
use crate::registry::{Entry, Scene, Spot, exactly};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// `target`：`00` 有線的 ATK ZERO，`01` 其餘；用錯會收到舊值。
    /// `charging`：可以問的充電指令與代表充電中的值；多款共用的接收器不能問
    Nordic {
        target: u8,
        charging: Option<(u8, u8)>,
    },
    MouseInfo,
    Holtek,
}

/// 查詢一個數值：`07` 電量、`08` 或 `0F` 充電。其他指令會寫入設定。
fn nordic_value(link: &mut dyn Link, target: u8, what: u8, window: u64) -> LinkResult<Option<u8>> {
    let mut request = [0x08, 0, 0x72, 0x02, 0x00, target, what, 0x01];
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
        Style::Nordic { target, charging } => {
            let Some(percent) = nordic_value(link, target, 0x07, 700)? else {
                return Ok(State::Silent);
            };
            let charging = match charging {
                Some((what, yes)) => {
                    nordic_value(link, target, what, 700)?.map(|value| value == yes)
                }
                None => None,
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
            let wired = is_cable(scene);
            wait_for(link, 700, |r| {
                let p = body(r);
                let (value, online) = (byte(p, 8)?, byte(p, 9)?);
                (byte(p, 0)? == 0x82).then_some(if online == 0 && !wired {
                    State::Away
                } else {
                    flagged(value)
                })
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
    // 多款滑鼠共用的接收器，讀取時分不出型號
    const SHARED: (&str, &str) = ("ATK / VXE", "無線滑鼠");
    const LEVEL_ONLY: &[Model] = &[
        ("ATK", "A9 PRO MAX 2.0 NK", &[], &[0x373B_11DB, 0x373B_1264]),
        ("ATK", "A9 2.0 NK", &[], &[0x373B_1223]),
        ("ATK", "A9 PLUS 2.0 NK", &[], &[0x373B_1224, 0x373B_1263]),
        ("ATK", "A9 3.0 NK", &[], &[0x373B_1305]),
        ("ATK", "ZERO+", &[0x373B_129E], &[]),
        ("ATK", "PHANTOM ULTIMATE", &[], &[0x373B_1312]),
        ("VXE", "R1 NK", &[], &[0x373B_124C]),
        ("VXE", "R1 SE+", &[], &[0x373B_12DC]),
        (SHARED.0, SHARED.1, &[0x373B_11DC, 0x373B_12CD], &[]),
    ];
    const WITH_CHARGING: &[Model] = &[(SHARED.0, SHARED.1, &[0x373B_133F], &[])];
    const HOLTEK_RADIO: &[Model] = &[(SHARED.0, SHARED.1, &[0x373B_10F0, 0x373B_1178], &[])];
    const HOLTEK: &[Model] = &[
        ("ATK", "A9 Pro", &[], &[0x373B_112D]),
        ("ATK", "U2 Pro", &[], &[0x373B_10EC]),
        ("ATK", "X1", &[], &[0x373B_10D8]),
    ];
    let long = Spot::exact(0xFF05, 0x0001).both(0x08, exactly(64));
    let nordic =
        |target, charging, spot| public(Mouse, Odm::Atk(Style::Nordic { target, charging }), spot);
    let star_flash = Some((0x0F, 0x01));
    let new = long.over(crate::interface::Bus::Usb);
    let third = long.mi(3).feat_len(0);
    let info = Spot::exact(0xFFA0, 0x0002).both(0x0B, exactly(64));
    let holtek = Spot::exact(0xFF10, 0x0001)
        .both(0x00, exactly(65))
        .feat(0x00, exactly(9));
    [
        models(
            nordic(1, star_flash, third),
            &[("ATK", "PHANTOM", &[0x373B_12F5], &[])],
        ),
        models(
            nordic(0, Some((0x08, 0x02)), third).untested(),
            &[("ATK", "ZERO", &[], &[0x373B_1154])],
        ),
        // 這兩個接收器只轉送電量，不能問充電狀態
        models(
            nordic(1, None, third).untested(),
            &[(SHARED.0, SHARED.1, &[0x373B_124F, 0x373B_1155], &[])],
        ),
        models(nordic(1, None, new).observed(), LEVEL_ONLY),
        models(nordic(1, star_flash, new).observed(), WITH_CHARGING),
        models(
            nordic(1, star_flash, new).untested(),
            &[(SHARED.0, SHARED.1, &[0x373B_1216], &[])],
        ),
        // 同一個產品 ID 的另一款，以介面與另有的 feature 報告分辨
        models(
            nordic(1, star_flash, long.mi(1).feat_len(32)),
            &[("ATK", "8K M1", &[0x373B_12F5], &[])],
        ),
        models(
            seen(Mouse, Odm::Atk(Style::MouseInfo), info),
            &[("ATK", "A9 Pro Max", &[], &[0x373B_1147])],
        ),
        models(seen(Mouse, Odm::Atk(Style::Holtek), holtek), HOLTEK),
        models(seen(Mouse, Odm::Atk(Style::Holtek), holtek), HOLTEK_RADIO),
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
        let reading = only(read_as(0x373B, 0x1216, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(83), Some(true)));

        // 共用接收器只問電量
        let mut shared = Script::new().expect(LEVEL, &[&level]);
        let reading = only(read_as(0x373B, 0x1155, &mut shared));
        assert_eq!((reading.percent, reading.charging), (Some(83), None));
        assert_eq!(shared.sent().len(), 1);

        let wired: &[u8] = &[8, 0x7C, 0x72, 2, 0, 0, 7, 1];
        let mut zero = Script::new().expect(wired, &[&ack]);
        assert_eq!(state(read_as(0x373B, 0x1154, &mut zero)), State::Silent);
        // 規格範例：ZERO 有線 46%、充電中；充電指令是 08
        let zero_charging: &[u8] = &[8, 0x7D, 0x72, 2, 0, 0, 8, 1];
        let mut zero = Script::new()
            .expect(wired, &[&padded(&[8, 0x72, 0, 0, 0, 7, 1, 0x2E], 64)])
            .expect(zero_charging, &[&padded(&[8, 0x72, 0, 0, 0, 8, 1, 2], 64)]);
        let reading = only(read_as(0x373B, 0x1154, &mut zero));
        assert_eq!((reading.percent, reading.charging), (Some(46), Some(true)));
        // 滑鼠沒有回答時，接收器附上的是舊值
        let old = padded(&[8, 0x72, 1, 0, 0, 7, 1, 0x53], 64);
        let mut link = Script::new().expect(LEVEL, &[&old]);
        assert_eq!(state(read_as(0x373B, 0x11DC, &mut link)), State::Silent);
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
        // 規格範例：接收器 27% 放電、沒有滑鼠
        (holtek[9], holtek[10]) = (0x1B, 1);
        let mut link = Script::new().expect_feature(&[0, 0x82]).arriving(&holtek);
        let reading = only(read_as(0x373B, 0x10F0, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(27), Some(false)));
        (holtek[9], holtek[10]) = (0, 0);
        let mut link = Script::new().expect_feature(&[0, 0x82]).arriving(&holtek);
        assert_eq!(state(read_as(0x373B, 0x1178, &mut link)), State::Away);
    }
}
