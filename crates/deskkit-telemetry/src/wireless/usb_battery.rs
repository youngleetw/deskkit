//! QCY H3 Pro：接上 USB 時 Windows 會為它建立一個電池裝置，直接向系統讀取電量。
//!
//! 只開啟裝置路徑含有這個產品 ID 的電池，筆電電池與不斷電系統一律略過。

#![allow(unsafe_code)]

use std::ffi::c_void;

use deskkit_battery::{Reading, Sighting, Source, share};
use deskkit_common::{BatteryEvidence, WirelessDeviceKind};
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Power::{
    BATTERY_INFORMATION, BATTERY_QUERY_INFORMATION, BATTERY_STATUS, BATTERY_WAIT_STATUS,
};
use windows::core::GUID;

use super::OwnedHandle;
use super::hid::{for_each_interface, open_path};

/// `GUID_DEVICE_BATTERY`
const BATTERY_CLASS: GUID = GUID::from_u128(0x7263_1E54_78A4_11D0_BCF7_00AA_00B7_B32A);
const IOCTL_QUERY_TAG: u32 = 0x0029_4040;
const IOCTL_QUERY_INFORMATION: u32 = 0x0029_4044;
const IOCTL_QUERY_STATUS: u32 = 0x0029_404C;
const UNKNOWN: u32 = u32::MAX;
/// `BATTERY_CHARGING`
const CHARGING: u32 = 4;

/// 耳機目前的電量；沒有接上或系統不知道時為 `None`。
pub fn headset() -> Option<Sighting> {
    let mut found = None;
    for_each_interface(BATTERY_CLASS, |text, path, place| {
        if found.is_none() && is_headset(text) {
            found = read(path).map(|reading| Sighting {
                place: place(),
                name: "QCY H3 Pro".to_string(),
                evidence: BatteryEvidence::Observed,
                wired: true,
                ..super::sighting(Source::Vendor, "USB", WirelessDeviceKind::Headset, reading)
            });
        }
    });
    found
}

fn is_headset(path: &str) -> bool {
    path.to_ascii_uppercase().contains("VID_3654&PID_4A55")
}

fn read(path: &[u16]) -> Option<Reading> {
    let battery = open_path(path, GENERIC_READ.0 | GENERIC_WRITE.0, false)?;
    // 等待時間 0：立即返回目前的編號與狀態
    let mut tag = 0_u32;
    query(&battery, IOCTL_QUERY_TAG, &0_u32, &mut tag)?;
    let mut about = BATTERY_INFORMATION::default();
    let ask = BATTERY_QUERY_INFORMATION {
        BatteryTag: tag,
        ..Default::default()
    };
    query(&battery, IOCTL_QUERY_INFORMATION, &ask, &mut about)?;
    let mut now = BATTERY_STATUS::default();
    let ask = BATTERY_WAIT_STATUS {
        BatteryTag: tag,
        ..Default::default()
    };
    query(&battery, IOCTL_QUERY_STATUS, &ask, &mut now)?;
    level(now.Capacity, about.FullChargedCapacity, now.PowerState)
}

fn level(now: u32, full: u32, state: u32) -> Option<Reading> {
    let known = now != UNKNOWN && full != UNKNOWN && full != 0 && now != 0;
    known.then(|| Reading::percent(share(now, full)).charging(Some(state & CHARGING != 0)))
}

/// 一次唯讀的電池查詢；輸入與輸出都是純資料結構。
fn query<I: Copy, O: Copy>(
    battery: &OwnedHandle,
    code: u32,
    input: &I,
    output: &mut O,
) -> Option<()> {
    let mut got = 0;
    let size = u32::try_from(size_of::<O>()).ok()?;
    // SAFETY: 控制代碼有效且為同步模式；兩個緩衝區是呼叫期間有效的純資料結構，大小相符。
    unsafe {
        DeviceIoControl(
            battery.raw(),
            code,
            Some(std::ptr::from_ref(input).cast::<c_void>()),
            u32::try_from(size_of::<I>()).ok()?,
            Some(std::ptr::from_mut(output).cast::<c_void>()),
            size,
            Some(&raw mut got),
            None,
        )
    }
    .ok()?;
    (got == size).then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 規格範例：目前 38、滿 50 → 76%；未知不顯示。
    #[test]
    fn capacity_becomes_a_percentage() {
        let reading = level(38, 50, CHARGING).expect("電量");
        assert_eq!((reading.percent, reading.charging), (Some(76), Some(true)));
        assert!(level(UNKNOWN, 50, 0).is_none());
        assert!(level(38, UNKNOWN, 0).is_none());
        assert!(level(38, 0, 0).is_none());
        assert!(level(0, 50, 0).is_none());
    }

    #[test]
    fn other_batteries_are_never_opened() {
        assert!(is_headset(
            r"\\?\hid#vid_3654&pid_4a55&mi_03#7&1#{72631e54}"
        ));
        assert!(!is_headset(r"\\?\acpi#pnp0c0a#1#{72631e54}"));
        assert!(!is_headset(r"\\?\hid#vid_3654&pid_4a56#7&1#{72631e54}"));
    }
}
