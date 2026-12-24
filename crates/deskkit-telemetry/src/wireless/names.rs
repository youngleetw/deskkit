//! 由裝置名稱判斷種類，並整理 Windows 顯示的藍牙名稱。（重寫中）

#![forbid(unsafe_code)]

use deskkit_common::WirelessDeviceKind;

pub fn classify_device_kind(_name: &str) -> WirelessDeviceKind {
    WirelessDeviceKind::Other
}

pub fn clean_bluetooth_device_name(raw: &str) -> String {
    raw.trim().to_string()
}
