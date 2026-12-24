//! 由系統顯示的名稱判斷裝置類型。

#![forbid(unsafe_code)]

use deskkit_common::WirelessDeviceKind;

/// 依裝置名稱啟發式分類為滑鼠、鍵盤、耳機、遊戲手把或其他週邊。
#[must_use]
pub(super) fn classify_device_kind(name: &str) -> WirelessDeviceKind {
    let lower = name.to_ascii_lowercase();

    if contains_any(
        &lower,
        &[
            "xbox",
            "controller",
            "gamepad",
            "dualshock",
            "dualsense",
            "joy-con",
            "8bitdo",
            "stadia",
        ],
    ) || contains_any(name, &["手把", "控制器", "搖桿"])
    {
        return WirelessDeviceKind::Gamepad;
    }

    if contains_any(
        &lower,
        &[
            "mouse",
            "trackball",
            "trackpad",
            "mx master",
            "mx anywhere",
            "mx vertical",
            "g pro",
            "superlight",
            "deathadder",
            "viper",
            "basilisk",
            "aerox",
            "magic mouse",
        ],
    ) || contains_any(name, &["滑鼠", "軌跡球", "觸控板"])
    {
        return WirelessDeviceKind::Mouse;
    }

    if contains_any(
        &lower,
        &[
            "keyboard",
            "keychron",
            "kbd",
            "mx keys",
            "mx mechanical",
            "hhkb",
            "nuphy",
            "blackwidow",
            "huntsman",
        ],
    ) || contains_any(name, &["鍵盤"])
    {
        return WirelessDeviceKind::Keyboard;
    }

    if contains_any(
        &lower,
        &[
            "headset",
            "headphone",
            "earbud",
            "earphone",
            "airpods",
            "buds",
            "wh-1000",
            "wf-1000",
            "qc35",
            "qc45",
            "arctis",
            "cloud",
            "jabra",
            "beats",
            "speaker",
            "audio",
            "hands-free",
            "stereo",
        ],
    ) || contains_any(name, &["耳機", "耳麥", "喇叭", "音響"])
    {
        return WirelessDeviceKind::Headset;
    }

    WirelessDeviceKind::Other
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

/// 清理 Windows 藍牙 `PnP` 節點常見的音訊設定檔後綴，保留品牌與型號原名。
#[must_use]
pub(super) fn clean_bluetooth_device_name(raw: &str) -> String {
    const SUFFIXES: &[&str] = &[
        " Hands-Free AG Audio",
        " Hands-Free Audio",
        " Hands-Free",
        " Avrcp Transport",
        " Stereo",
        " Bluetooth",
    ];
    let mut current = raw.trim();
    loop {
        let mut stripped = false;
        for suffix in SUFFIXES {
            if let Some(prefix) = current.strip_suffix(suffix) {
                let candidate = prefix.trim();
                if !candidate.is_empty() {
                    current = candidate;
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            break;
        }
    }
    current.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_device_kinds_and_cleans_bluetooth_suffixes() {
        assert_eq!(
            classify_device_kind("MX Master 3S"),
            WirelessDeviceKind::Mouse
        );
        assert_eq!(
            classify_device_kind("Keychron K3 Pro Keyboard"),
            WirelessDeviceKind::Keyboard
        );
        assert_eq!(
            classify_device_kind("Sony WH-1000XM5"),
            WirelessDeviceKind::Headset
        );
        assert_eq!(
            classify_device_kind("Xbox Wireless Controller"),
            WirelessDeviceKind::Gamepad
        );
        assert_eq!(
            classify_device_kind("Wacom Intuos Pro"),
            WirelessDeviceKind::Other
        );
        assert_eq!(
            clean_bluetooth_device_name("AirPods Pro Hands-Free AG Audio"),
            "AirPods Pro"
        );
        assert_eq!(
            clean_bluetooth_device_name("WH-1000XM5 Stereo"),
            "WH-1000XM5"
        );
    }
}
