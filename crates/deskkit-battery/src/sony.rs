//! Sony：`DualSense` 與 `DualShock` 4（只聽不問）、INZONE 耳機、PULSE 3D（只聽不問）。

use deskkit_common::BatteryPartKind::{Bud, Case};
use deskkit_common::WirelessDeviceKind::{Gamepad, Headset};

use crate::engine::Access;
use crate::interface::Bus;
use crate::link::{Link, LinkResult, ask, byte, latest, sum, wait_for};
use crate::reading::{Reading, State, part};
use crate::registry::{Entry, Place, Protocol, Scene, Spot};

/// 產品種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    DualSense,
    DualShock4 { adapter: bool },
    InzoneBuds,
    InzoneHeadset,
    Pulse3d,
}

impl Style {
    /// INZONE Buds 會自己送出電量，因此不開啟實驗選項也能聽。
    pub const fn is_passive(self) -> bool {
        !matches!(self, Self::InzoneHeadset)
    }

    pub const fn access(self, try_unverified: bool) -> Access {
        match self {
            Self::DualSense | Self::DualShock4 { .. } => Access::Listen,
            Self::InzoneBuds if try_unverified => Access::Converse,
            Self::InzoneBuds | Self::Pulse3d => Access::Standby,
            Self::InzoneHeadset => Access::Converse,
        }
    }
}

pub fn read(style: Style, link: &mut dyn Link, scene: &Scene) -> LinkResult<State> {
    let window = if scene.bus == Bus::Bluetooth {
        500
    } else {
        250
    };
    Ok(match style {
        Style::DualSense => {
            let power = wait_for(link, window, |r| full_report(r, scene.bus, 0x31, (53, 54)))?;
            State::or_silent(power.map(|(value, _)| dualsense(value)))
        }
        Style::DualShock4 { adapter } => {
            let power = wait_for(link, window, |r| full_report(r, scene.bus, 0x11, (30, 32)))?;
            match power {
                // 轉接器上沒有連接手把時，其他數值是舊的
                Some((_, next)) if adapter && next & 0x04 != 0 => State::Away,
                other => State::or_silent(other.map(|(value, _)| dualshock4(value))),
            }
        }
        Style::Pulse3d => latest(link, pulse_3d)?.unwrap_or(State::Silent),
        Style::InzoneBuds => {
            let pushed = latest(link, buds_push)?;
            match pushed {
                Some(state) => state,
                None if scene.try_unverified => inzone(link, buds_values)?,
                None => State::Silent,
            }
        }
        Style::InzoneHeadset => inzone(link, headset_values)?,
    })
}

/// 完整報告中的電源位元組與下一個位元組。
///
/// 藍牙剛連線時送的是沒有電量的短報告 01；只以報告 ID 與連線方式辨認，
/// 不拿 USB 的位置去解讀它。
fn full_report(report: &[u8], bus: Bus, radio_id: u8, at: (usize, usize)) -> Option<(u8, u8)> {
    let id = byte(report, 0)?;
    let at = match bus {
        Bus::Usb if id == 0x01 && report.len() == 64 => at.0,
        Bus::Bluetooth if id == radio_id && report.len() >= 78 => at.1,
        _ => return None,
    };
    Some((byte(report, at)?, byte(report, at + 1)?))
}

fn tenths(level: u8) -> u8 {
    (level * 10 + 5).min(100)
}

fn dualsense(power: u8) -> Reading {
    let level = power & 0x0F;
    if level > 10 {
        return Reading::default();
    }
    match power >> 4 {
        0 => Reading::percent(tenths(level)).charging(Some(false)),
        1 => Reading::percent(tenths(level)).charging(Some(true)),
        2 => Reading::percent(100).charging(Some(true)),
        0x0A | 0x0B => Reading::unknown_level(Some(false)),
        _ => Reading::default(),
    }
    .estimated()
}

fn dualshock4(power: u8) -> Reading {
    let cable = power & 0x10 != 0;
    match (cable, power & 0x0F) {
        (_, level @ 0..=9) => Reading::percent(tenths(level)).charging(Some(cable)),
        (false, _) => Reading::percent(100).charging(Some(false)),
        (true, 10 | 11) => Reading::percent(100).charging(Some(true)),
        (true, _) => Reading::default(),
    }
    .estimated()
}

fn pulse_3d(report: &[u8]) -> Option<State> {
    let (id, level, flags) = (byte(report, 0)?, byte(report, 3)?, byte(report, 4)?);
    if id != 0xB0 {
        return None;
    }
    Some(if flags & 0x08 == 0 {
        State::Away
    } else if level == 0x80 {
        State::of(Reading::unknown_level(Some(true)))
    } else {
        State::of(Reading::percent(level).estimated().charging(Some(false)))
    })
}

/// 讀取電量的查詢；第 10 個位元組的 `01` 是讀取，不得改成其他值。
fn inzone_request(number: u8) -> [u8; 14] {
    let mut report = [
        0x02, 0x0C, 0x01, 0x00, 0xFC, 0x08, 0x96, 0xC3, 0x41, 0x04, 0x01, number, 0x00, 0x00,
    ];
    report[13] = sum(&report[6..13]);
    report
}

/// 回覆或通知中的數值部分。
fn inzone_values(report: &[u8], number: u8) -> Option<&[u8]> {
    if report.get(2..4)? != [0x04, 0xFF] || report.get(6..10)? != [0x96, 0xC3, 0x14, 0x04] {
        return None;
    }
    let answered = match byte(report, 10)? {
        0x10 => report.get(11..13)? == [number, 0],
        0x20 | 0xA0 => true,
        _ => false,
    };
    let end = 13 + usize::from(byte(report, 4)?).checked_sub(9)?;
    let checked = sum(report.get(5..end)?) == byte(report, end)?;
    (answered && checked).then(|| report.get(13..end))?
}

fn inzone(link: &mut dyn Link, decode: impl Fn(&[u8]) -> Option<State>) -> LinkResult<State> {
    for number in 1..=2 {
        let reply = ask(link, &inzone_request(number), 6 * 180, |r| {
            decode(inzone_values(r, number)?)
        })?;
        if let Some(state) = reply {
            return Ok(state);
        }
    }
    Ok(State::Silent)
}

fn headset_values(values: &[u8]) -> Option<State> {
    let (state, percent) = (byte(values, 0)?, byte(values, 1)?);
    Some(if percent == 0xFF {
        State::Away
    } else {
        State::of(Reading::percent(percent).charging(Some(state != 0)))
    })
}

fn buds(first: (u8, Option<bool>), second: (u8, Option<bool>), case: (u8, Option<bool>)) -> State {
    if first.0 == 0xFF && second.0 == 0xFF {
        return State::Away;
    }
    // 兩種來源對左右的說法相反，不標示是哪一邊
    State::of(Reading::from_parts(vec![
        part(Bud, first.0, first.1),
        part(Bud, second.0, second.1),
        part(Case, case.0, case.1),
    ]))
}

fn buds_values(values: &[u8]) -> Option<State> {
    let pair = |at| {
        let (state, percent) = (byte(values, at)?, byte(values, at + 1)?);
        Some((percent, Some(state != 0)))
    };
    Some(buds(pair(0)?, pair(2)?, pair(4)?))
}

/// 接收器主動送出的 20 位元組形式。
fn buds_push(report: &[u8]) -> Option<State> {
    if !report.starts_with(&[0x02, 0x12, 0x04]) {
        return None;
    }
    let (first, second) = (byte(report, 14)?, byte(report, 16)?);
    let check = first.wrapping_add(second).wrapping_add(117);
    (byte(report, 19)? == check).then(|| buds((first, None), (second, None), (report[18], None)))
}

pub fn entries() -> Vec<Entry> {
    const SONY: u16 = 0x054C;
    let pad = |product, name, style| {
        Entry::new(
            (SONY, product),
            ("Sony", name),
            Gamepad,
            Protocol::Sony(style),
            Place::One(Spot::exact(0x0001, 0x0005)),
        )
    };
    let headset = |product, name, style, spot: Spot| {
        Entry::new(
            (SONY, product),
            ("Sony", name),
            Headset,
            Protocol::Sony(style),
            Place::One(spot),
        )
    };
    let ps = Spot::exact(0xFF01, 0x0020).answer(0xB0, None);
    // 接收器切到 PlayStation 模式：格式沒有人實測，規格要求預設關閉
    let playstation = |product, name| headset(product, name, Style::Pulse3d, ps.mi(3)).held();
    let older = |product, name| Entry {
        vendor: 0x12BA,
        ..headset(product, name, Style::Pulse3d, ps)
    };
    let inzone = |usage| Spot::exact(0xFF04, usage).both(0x02, Some((64, 64)));
    let dualshock = Style::DualShock4 { adapter: false };
    vec![
        pad(0x0CE6, "DualSense", Style::DualSense),
        pad(0x0DF2, "DualSense Edge", Style::DualSense),
        pad(0x05C4, "DualShock 4", dualshock),
        pad(0x09CC, "DualShock 4", dualshock),
        pad(0x0BA0, "DualShock 4", Style::DualShock4 { adapter: true }),
        headset(0x0EC2, "INZONE Buds", Style::InzoneBuds, inzone(1)),
        headset(0x0EBF, "INZONE H5", Style::InzoneHeadset, inzone(2).mi(0)),
        headset(
            0x0FA8,
            "INZONE H9 II",
            Style::InzoneHeadset,
            inzone(1).mi(5),
        ),
        headset(0x0D5E, "PULSE 3D", Style::Pulse3d, ps.mi(3)),
        playstation(0x0E4C, "INZONE H9 / H7"),
        playstation(0x0EC0, "INZONE H5"),
        older(0x0035, "Gold 無線耳機"),
        older(0x0050, "Platinum 無線耳機"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, only, padded, read_as, read_on, state};

    fn pad_report(id: u8, len: usize, at: usize, power: u8) -> Vec<u8> {
        let mut report = vec![0; len];
        report[0] = id;
        report[at] = power;
        report
    }

    /// 規格範例 1、2。
    #[test]
    fn controllers_over_usb() {
        for (product, at, power, expected) in [
            (0x0CE6, 53, 0x17, (Some(75), Some(true))),
            (0x0CE6, 53, 0x2A, (Some(100), Some(true))),
            (0x09CC, 30, 0x08, (Some(85), Some(false))),
            (0x09CC, 30, 0x1B, (Some(100), Some(true))),
        ] {
            let mut link = Script::new().arriving(&pad_report(1, 64, at, power));
            let reading = only(read_as(0x054C, product, &mut link));
            assert_eq!((reading.percent, reading.charging), expected);
            assert_eq!(link.sent().len(), 0, "被動裝置不得送出任何東西");
        }
    }

    #[test]
    fn short_bluetooth_reports_never_use_the_usb_layout() {
        for len in [10, 64, 78] {
            let mut link = Script::new().arriving(&pad_report(1, len, 9, 0x17));
            let states = read_on(0x054C, 0x0CE6, Bus::Bluetooth, &[], &mut link);
            assert_eq!(state(states), State::Silent);
        }
        let mut link = Script::new().arriving(&pad_report(0x31, 78, 54, 0x05));
        let states = read_on(0x054C, 0x0CE6, Bus::Bluetooth, &[], &mut link);
        assert_eq!(only(states).percent, Some(55));
    }

    #[test]
    fn error_codes_and_missing_controllers_have_no_level() {
        assert_eq!(dualsense(0xA5).percent, None);
        assert_eq!(dualsense(0xF5), Reading::default().estimated());
        assert_eq!(dualshock4(0x1E).percent, None);
        let mut report = pad_report(1, 64, 30, 0x08);
        report[31] = 0x04;
        let mut link = Script::new().arriving(&report);
        assert_eq!(state(read_as(0x054C, 0x0BA0, &mut link)), State::Away);
    }

    /// 規格範例 3。
    #[test]
    fn inzone_h9_ii() {
        let request = [
            0x02, 0x0C, 0x01, 0x00, 0xFC, 0x08, 0x96, 0xC3, 0x41, 0x04, 0x01, 0x01, 0x00, 0xA0,
        ];
        let reply = padded(
            &[
                0x02, 0x0E, 0x04, 0xFF, 0x0B, 0x00, 0x96, 0xC3, 0x14, 0x04, 0x10, 0x01, 0x00, 0x00,
                0x50, 0xD2,
            ],
            64,
        );
        let mut link = Script::new().expect(&request, &[&reply]);
        let reading = only(read_as(0x054C, 0x0FA8, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(80), Some(false)));

        assert_eq!(inzone_values(&reply, 2), None, "別次查詢的回覆");
        assert_eq!(inzone_values(&reply[..15], 1), None);
        let mut broken = reply.clone();
        broken[14] = 0x51;
        assert_eq!(inzone_values(&broken, 1), None);
        broken[4] = 3;
        assert_eq!(inzone_values(&broken, 1), None);
        assert_eq!(headset_values(&[0, 0xFF]), Some(State::Away));
    }

    /// 規格範例 4；左右說法互相矛盾，只取較低者。
    #[test]
    fn inzone_buds() {
        let mut reply = vec![0x02, 0x12, 0x04, 0xFF, 0x0F, 0x00, 0x96, 0xC3, 0x14, 0x04];
        reply.extend([0x10, 0x01, 0x00, 0x00, 0x50, 0x00, 0x46, 0x01, 0x5A, 0x73]);
        let values = inzone_values(&reply, 1).expect("規格範例");
        let Some(State::Level(reading)) = buds_values(values) else {
            unreachable!()
        };
        assert_eq!((reading.percent, reading.charging), (Some(70), Some(false)));
        assert_eq!(reading.parts.len(), 3);
        assert_eq!(reading.parts[2], part(Case, 90, Some(true)));

        let mut push = vec![0; 20];
        push[..3].copy_from_slice(&[0x02, 0x12, 0x04]);
        push[14] = 80;
        push[16] = 70;
        push[18] = 90;
        push[19] = 80u8.wrapping_add(70).wrapping_add(117);
        assert!(matches!(buds_push(&push), Some(State::Level(r)) if r.percent == Some(70)));
        push[19] ^= 1;
        assert_eq!(buds_push(&push), None);
        assert_eq!(buds_push(&push[..12]), None);
    }

    /// 規格範例 6。
    #[test]
    fn pulse_keeps_the_most_recent_push() {
        let mut link = Script::new()
            .queued(&[0xB0, 0, 0, 0x46, 0x08, 0, 0, 0])
            .queued(&[0xB0, 0, 0, 0x3C, 0x08, 0, 0, 0])
            .queued(&[0x01, 0, 0, 0x05, 0x08, 0, 0, 0]);
        let reading = only(read_as(0x054C, 0x0D5E, &mut link));
        assert_eq!((reading.percent, reading.charging), (Some(60), Some(false)));
        assert_eq!(
            pulse_3d(&[0xB0, 0, 0, 0x80, 0x08]),
            Some(State::Level(Reading::unknown_level(Some(true))))
        );
        assert_eq!(pulse_3d(&[0xB0, 0, 0, 0x3C, 0]), Some(State::Away));
        assert_eq!(pulse_3d(&[0xB0, 0]), None);
    }
}
