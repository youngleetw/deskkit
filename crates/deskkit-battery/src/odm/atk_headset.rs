//! ATK N9 Pro 與 N9 Ultra 耳機（373B）：USB 虛擬序列埠，固定 64 位元組的封包。
//!
//! 只有兩個固定封包，也只送給表內的產品；原廠程式占用序列埠時直接跳過。

use deskkit_common::WirelessDeviceKind::Headset;

use super::{Model, Style as Odm, Talk, flagged, models, seen};
use crate::interface::Bus;
use crate::link::{Link, LinkResult};
use crate::reading::State;
use crate::registry::{Entry, Spot};

/// 產品的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    N9Pro,
    /// 以 10% 為一級
    N9Ultra,
}

/// 每個封包的長度與開頭。
pub const PACKET: u16 = 64;
pub const FIRST: u8 = 0x02;

const CONNECTED: u8 = 0x04;
const LEVEL: u8 = 0x03;

pub fn read(style: Style, link: &mut dyn Link) -> LinkResult<State> {
    let once = Talk {
        tries: 1,
        gap: 0,
        window: 800,
    };
    let mut ask = |what: u8| {
        once.ask(link, &[FIRST, 0x00, what], |r| match *r {
            [_, 0x00, got, _, value, ..] if got == what => Some(value),
            _ => None,
        })
    };
    match ask(CONNECTED)? {
        None => return Ok(State::Silent),
        Some(1) => {}
        Some(_) => return Ok(State::Away),
    }
    Ok(match ask(LEVEL)?.map(flagged) {
        None => State::Silent,
        Some(State::Level(reading)) if style == Style::N9Ultra => State::Level(reading.estimated()),
        Some(state) => state,
    })
}

pub fn entries() -> Vec<Entry> {
    const PRO: &[Model] = &[("ATK", "N9 Pro", &[0x373B_11CB], &[0x373B_11CA])];
    const ULTRA: &[Model] = &[("ATK", "N9 Ultra", &[0x373B_1204], &[0x373B_1203])];
    let port = Spot::exact(0, 0)
        .in_len(PACKET)
        .out_len(PACKET)
        .over(Bus::Serial);
    let make = |style| seen(Headset, Odm::AtkHeadset(style), port);
    [
        models(make(Style::N9Pro), PRO),
        models(make(Style::N9Ultra), ULTRA),
    ]
    .concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HidInterface;
    use crate::testing::{Script, entry, only, padded, read_as, state};

    const ONLINE: &[u8] = &[2, 0, 4];
    const ASK: &[u8] = &[2, 0, 3];

    fn reply(what: u8, value: u8) -> Vec<u8> {
        padded(&[2, 0, what, 0, value], 64)
    }

    /// 規格範例：70% 充電、70% 放電；中間的通知略過。
    #[test]
    fn asks_for_the_headset_before_its_level() {
        for (value, charging) in [(0xC6, true), (0x46, false)] {
            let mut link = Script::new()
                .expect(ONLINE, &[&reply(9, 1), &reply(4, 1)])
                .expect(ASK, &[&reply(4, 1), &reply(3, value)]);
            let reading = only(read_as(0x373B, 0x1204, &mut link));
            assert_eq!(reading.percent, Some(70));
            assert_eq!(reading.charging, Some(charging));
            assert_eq!(reading.precision, deskkit_common::BatteryPrecision::Step);
        }
        let mut away = Script::new().expect(ONLINE, &[&reply(4, 0)]);
        assert_eq!(state(read_as(0x373B, 0x11CB, &mut away)), State::Away);
        assert_eq!(away.sent().len(), 1);
    }

    /// 同一個產品的 HID 集合與其他產品的序列埠都不是對象。
    #[test]
    fn only_the_serial_port_of_a_listed_product() {
        let path =
            r"\\?\usb#vid_373b&pid_1204&mi_00#7&1&0&0000#{86e0d1e0-8089-11d0-9ce4-08003e301f73}";
        let port = HidInterface::serial_port(path, PACKET, FIRST).expect("序列埠");
        assert_eq!((port.vendor, port.product), (0x373B, 0x1204));
        let headset = entry(0x373B, 0x1204, 0);
        assert!(headset.needs_opt_in());
        assert_eq!(headset.locate(&[(0, &port)]), Some(vec![0]));
        let hid = HidInterface {
            bus: Bus::Usb,
            ..port.clone()
        };
        assert_eq!(headset.locate(&[(0, &hid)]), None);
        let serial = crate::registry::entries()
            .iter()
            .filter(|e| e.uses_serial_port());
        assert_eq!(serial.count(), 4);
    }
}
