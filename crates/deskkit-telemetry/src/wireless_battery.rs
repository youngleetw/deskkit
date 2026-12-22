//! 免管理員權限、跨廠牌無線週邊裝置電量採集模組（`BW-04b` / `SC-25a`）。
//!
//! 支援多來源原生 Windows 使用者模式介面，無需系統管理員權限或廠商專屬驅動：
//! 1. **Bluetooth / BLE GATT 電量**：透過 `SetupDiGetClassDevsW` + `SetupDiGetDevicePropertyW`
//!    讀取標準 `DEVPKEY_Bluetooth_Battery` (`{104EA319-6EE2-4701-BD47-8DDBF425BBE5}`, pid 2)。
//! 2. **`XInput` 遊戲手把**：動態載入 `xinput1_4.dll`（備援 `xinput1_3.dll`），查詢 0..4 槽位無線手把電量。
//! 3. **標準 HID / `HID++` 2.0 協定解碼與非阻塞 HID Battery System 探索**：
//!    內建完整 Logitech `HID++` 2.0 (`0x1000` Battery Status / `0x1004` Unified Battery) 與標準 HID 電量封包解析器，
//!    並對回報 HID Usage Page `0x85`（Battery System）的裝置執行零阻塞 Feature Report 探測。
//! 4. **雷柏（Rapoo）2.4GHz 廠商自訂 HID**：被動收集 `FF00:0002` 集合的狀態報告
//!    （Nordic 54L 13/16/19 位元組與舊版 7 位元組 `BB B0` 訊框），並對 VT3SE 執行主動查詢。
//!
//! 嚴格遵守誠實呈現原則：若未偵測到任何回報電量的無線週邊，誠實回傳空 `Vec`，絕不虛構數據。

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::ffi::c_void;

use deskkit_common::{BatteryPrecision, WirelessDeviceBattery, WirelessDeviceKind};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW, SetupDiGetDeviceRegistryPropertyW,
};
use windows::Win32::Foundation::{CloseHandle, FreeLibrary, HANDLE, HMODULE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{GUID, PCSTR, PCWSTR, s, w};

use crate::rapoo_battery::{collect_rapoo_batteries, drop_rapoo_duplicates};

/// 低電量警示門檻百分比（未充電且電量 `<= 15%` 觸發紅色警示）。
#[allow(dead_code)] // 僅測試使用（production 低電量判斷在宿主端）
pub(crate) const LOW_BATTERY_THRESHOLD_PCT: u8 = 15;

/// `XInput` 遊戲手把裝置類型常數（`BATTERY_DEVTYPE_GAMEPAD`）。
pub const XINPUT_BATTERY_DEVTYPE_GAMEPAD: u8 = 0x00;
/// `XInput` 電池類型：未連線（`BATTERY_TYPE_DISCONNECTED`）。
pub const XINPUT_BATTERY_TYPE_DISCONNECTED: u8 = 0x00;
/// `XInput` 電池類型：有線供電無電池（`BATTERY_TYPE_WIRED`）。
pub const XINPUT_BATTERY_TYPE_WIRED: u8 = 0x01;
/// `XInput` 電池類型：鹼性電池（`BATTERY_TYPE_ALKALINE`）。
pub const XINPUT_BATTERY_TYPE_ALKALINE: u8 = 0x02;
/// `XInput` 電池類型：鎳氫充電電池（`BATTERY_TYPE_NIMH`）。
pub const XINPUT_BATTERY_TYPE_NIMH: u8 = 0x03;
/// `XInput` 電池類型：未知（`BATTERY_TYPE_UNKNOWN`）。
pub const XINPUT_BATTERY_TYPE_UNKNOWN: u8 = 0xFF;

/// `XInput` 電量等級：極低（`BATTERY_LEVEL_EMPTY`）。
pub const XINPUT_BATTERY_LEVEL_EMPTY: u8 = 0x00;
/// `XInput` 電量等級：偏低（`BATTERY_LEVEL_LOW`）。
pub const XINPUT_BATTERY_LEVEL_LOW: u8 = 0x01;
/// `XInput` 電量等級：中等（`BATTERY_LEVEL_MEDIUM`）。
pub const XINPUT_BATTERY_LEVEL_MEDIUM: u8 = 0x02;
/// `XInput` 電量等級：滿電（`BATTERY_LEVEL_FULL`）。
pub const XINPUT_BATTERY_LEVEL_FULL: u8 = 0x03;

/// `DEVPROP_TYPE_BYTE` Win32 裝置屬性型別常數。
const DEVPROP_TYPE_BYTE: u32 = 0x0000_0003;
/// `DEVPROP_TYPE_STRING` Win32 裝置屬性型別常數。
const DEVPROP_TYPE_STRING: u32 = 0x0000_0012;

/// HID Battery System 標準 Usage Page (`0x85`)。
const HID_USAGE_PAGE_BATTERY_SYSTEM: u16 = 0x0085;
/// `HIDP_STATUS_SUCCESS` 常數 (`0x0011_0000`)。
pub(crate) const HIDP_STATUS_SUCCESS: i32 = 0x0011_0000;

/// 單次裝置枚舉安全上限，防止異常驅動節點造成無窮迴圈。
const MAX_ENUM_DEVICES: u32 = 4096;
/// 單次 HID 介面枚舉安全上限。
pub(crate) const MAX_ENUM_HID_INTERFACES: u32 = 512;

/// `XInputGetBatteryInformation` 原生 ABI 回傳結構。
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct XInputBatteryInformation {
    /// 電池類型（`XINPUT_BATTERY_TYPE_*`）
    pub battery_type: u8,
    /// 電量等級（`XINPUT_BATTERY_LEVEL_*`）
    pub battery_level: u8,
}

/// HID / `HID++` 2.0 封包解析後的純電量讀數。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HidBatteryReading {
    /// 電量百分比 (`0..=100`)
    pub percent: u8,
    /// 是否正在充電或充飽接電
    pub charging: bool,
    /// 協定識別名稱（如 `"HID++"` 或 `"HID"`）
    pub protocol: &'static str,
    /// 電量是實測百分比、固定刻度或只有字詞等級
    pub precision: BatteryPrecision,
}

/// 判斷無線週邊是否處於低電量警戒狀態（未充電且電量 `<= 15%`）。
#[must_use]
#[allow(dead_code)] // 僅測試使用（production 低電量判斷在宿主端）
pub(crate) const fn is_low_battery(device: &WirelessDeviceBattery) -> bool {
    !device.charging && device.percent <= LOW_BATTERY_THRESHOLD_PCT
}

/// 依裝置名稱啟發式分類為滑鼠、鍵盤、耳機、遊戲手把或其他週邊。
#[must_use]
pub fn classify_device_kind(name: &str) -> WirelessDeviceKind {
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
pub fn clean_bluetooth_device_name(raw: &str) -> String {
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

/// 將 `XInput` 電池查詢結果轉換為標準 [`WirelessDeviceBattery`]。
///
/// 若手把未連線、僅有線供電或回報未知電池類型則回傳 `None`，絕不捏造電量。
#[must_use]
pub fn map_xinput_battery(
    user_index: u32,
    info: XInputBatteryInformation,
) -> Option<WirelessDeviceBattery> {
    if !matches!(
        info.battery_type,
        XINPUT_BATTERY_TYPE_ALKALINE | XINPUT_BATTERY_TYPE_NIMH
    ) {
        return None;
    }

    let percent = match info.battery_level {
        XINPUT_BATTERY_LEVEL_EMPTY => 10,
        XINPUT_BATTERY_LEVEL_LOW => 35,
        XINPUT_BATTERY_LEVEL_MEDIUM => 70,
        XINPUT_BATTERY_LEVEL_FULL => 100,
        _ => return None,
    };

    // XInput 只有「空／低／中／滿」四個字詞，百分比是代表值
    let mut device = WirelessDeviceBattery {
        name: format!("Xbox 控制器 #{}", user_index.saturating_add(1)),
        kind: WirelessDeviceKind::Gamepad,
        percent,
        ..WirelessDeviceBattery::default()
    };
    device.set_source("XInput", BatteryPrecision::Level);
    Some(device)
}

/// 解碼 Logitech `HID++` 2.0 Feature `0x1000`（Battery Status）回應封包。
///
/// 支援 7-byte 短封包 (`0x10`) 與 20-byte 長封包 (`0x11`)：
/// - `frame[0]`: Report ID (`0x10` 或 `0x11`)
/// - `frame[4]`: 放電電量百分比 (`0..=100`)
/// - `frame[6]`: 充電狀態 (`0` 放電、`1..=4` 充電/充飽、`5..=7` 電池或溫控錯誤)
#[must_use]
pub fn parse_hidpp20_battery_status(frame: &[u8]) -> Option<HidBatteryReading> {
    let report_id = *frame.first()?;
    if (report_id != 0x10 && report_id != 0x11) || frame.len() < 7 {
        return None;
    }
    let level = frame[4];
    let status = frame[6];
    if level > 100 {
        return None;
    }
    let charging = match status {
        0 => false,
        1..=4 => true,
        _ => return None,
    };
    Some(HidBatteryReading {
        percent: level,
        charging,
        protocol: "HID++",
        precision: BatteryPrecision::Exact,
    })
}

/// 解碼 Logitech `HID++` 2.0 Feature `0x1004`（Unified Battery）`get_status` 回應封包。
///
/// - `frame[4]`: 精確電量百分比 (`1..=100`；若為 `0` 則依 `frame[5]` 粗略電量位元遮罩推算)
/// - `frame[5]`: 電量位元遮罩（`bit 3` 滿電 `90%`、`bit 2` 良好 `50%`、`bit 1` 偏低 `20%`、`bit 0` 危險 `5%`）
/// - `frame[6]`: 充電狀態（`0` 放電、`1..=3` 充電/緩充/充飽、`>= 4` 錯誤）
#[must_use]
pub fn parse_hidpp20_unified_battery(frame: &[u8]) -> Option<HidBatteryReading> {
    let report_id = *frame.first()?;
    if (report_id != 0x10 && report_id != 0x11) || frame.len() < 7 {
        return None;
    }
    let soc = frame[4];
    let level_mask = frame[5];
    let charging_status = frame[6];
    if soc > 100 {
        return None;
    }
    let charging = match charging_status {
        0 => false,
        1..=3 => true,
        _ => return None,
    };

    let percent = if soc > 0 {
        soc
    } else if (level_mask & 0x08) != 0 {
        90
    } else if (level_mask & 0x04) != 0 {
        50
    } else if (level_mask & 0x02) != 0 {
        20
    } else if (level_mask & 0x01) != 0 {
        5
    } else {
        return None;
    };

    Some(HidBatteryReading {
        percent,
        charging,
        protocol: "HID++",
        precision: if soc > 0 {
            BatteryPrecision::Exact
        } else {
            BatteryPrecision::Level
        },
    })
}

/// Logitech 廠商識別碼 (USB/HID VID)。
pub const VID_LOGITECH: u16 = 0x046D;
/// Razer 廠商識別碼 (USB/HID VID)。
pub const VID_RAZER: u16 = 0x1532;
/// Sony Interactive Entertainment 廠商識別碼（`DualShock` 4 / `DualSense`）。
pub const VID_SONY: u16 = 0x054C;
/// `SteelSeries` 廠商識別碼（Arctis / Aerox / Prime）。
pub const VID_STEELSERIES: u16 = 0x1038;
/// Corsair 廠商識別碼（Slipstream / Virtuoso / Void）。
pub const VID_CORSAIR: u16 = 0x1B1C;
/// Kingston / `HyperX` 廠商識別碼（Cloud / Pulsefire）。
pub const VID_HYPERX_KINGSTON: u16 = 0x0951;
/// HP / `HyperX` 廠商識別碼。
pub const VID_HYPERX_HP: u16 = 0x03F0;
/// Glorious 廠商識別碼（Model O / D Wireless）。
pub const VID_GLORIOUS: u16 = 0x258A;
/// Apple 廠商識別碼（Magic Mouse / Keyboard / Trackpad）。
pub const VID_APPLE: u16 = 0x05AC;

/// HID 廠商電量協定家族（對照 `Wireless-Device-Battery-Monitor` 多廠牌免驅動適配清單）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HidVendorProtocol {
    /// Logitech `HID++` 1.0 / 2.0
    LogitechHidpp,
    /// Razer 無線滑鼠／鍵盤／耳機 Feature Report
    RazerWireless,
    /// Sony `DualSense` / `DualShock` 4 遊戲手把
    SonyPlayStation,
    /// `SteelSeries` Arctis / Aerox 無線協定
    SteelSeries,
    /// Corsair Slipstream / 2.4GHz HID 協定
    Corsair,
    /// `HyperX` Cloud / Pulsefire 無線協定
    HyperX,
    /// Glorious Wireless HID
    Glorious,
    /// Apple Magic / BLE 週邊
    Apple,
    /// 通用標準 HID Battery System (Usage Page `0x85`)
    GenericHid,
}

/// 依 USB/HID `VID` 識別對應之廠商電量協定家族。
#[must_use]
pub const fn classify_hid_vendor(vendor_id: u16) -> HidVendorProtocol {
    match vendor_id {
        VID_LOGITECH => HidVendorProtocol::LogitechHidpp,
        VID_RAZER => HidVendorProtocol::RazerWireless,
        VID_SONY => HidVendorProtocol::SonyPlayStation,
        VID_STEELSERIES => HidVendorProtocol::SteelSeries,
        VID_CORSAIR => HidVendorProtocol::Corsair,
        VID_HYPERX_KINGSTON | VID_HYPERX_HP => HidVendorProtocol::HyperX,
        VID_GLORIOUS => HidVendorProtocol::Glorious,
        VID_APPLE => HidVendorProtocol::Apple,
        _ => HidVendorProtocol::GenericHid,
    }
}

/// 解碼 Logitech `HID++` 1.0 短暫存器 `0x07`（Battery Status）或 `0x0D`（Battery Mileage）回應。
///
/// - 暫存器 `0x07`：`frame[4]` 等級 (`1`=關鍵 `5%`、`3`=偏低 `20%`、`5`=良好 `55%`、`7`=滿電 `90%`)，`frame[5]` 充電位元 (`0x21`/`0x22`/`0x26`)
/// - 暫存器 `0x0D`：`frame[4]` 精確電量 (`0..=100`)，`frame[6]` 充電旗標 (`bit 6` 或 `0x40`/`0x80`)
#[must_use]
pub fn parse_hidpp10_battery(frame: &[u8]) -> Option<HidBatteryReading> {
    if frame.len() < 7 || frame[0] != 0x10 {
        return None;
    }
    match frame[3] {
        0x07 => {
            let percent = match frame[4] {
                1 => 5,
                3 => 20,
                5 => 55,
                7 => 90,
                _ => return None,
            };
            let charging = matches!(frame[5], 0x21 | 0x22 | 0x25 | 0x26);
            Some(HidBatteryReading {
                percent,
                charging,
                protocol: "HID++ 1.0",
                precision: BatteryPrecision::Level,
            })
        }
        0x0D => {
            let level = frame[4];
            if level > 100 {
                return None;
            }
            let charging = (frame[6] & 0xC0) != 0;
            Some(HidBatteryReading {
                percent: level,
                charging,
                protocol: "HID++ 1.0",
                precision: BatteryPrecision::Exact,
            })
        }
        _ => None,
    }
}

/// 解碼 Razer 無線滑鼠／鍵盤／耳機 90-byte HID Feature Report（命令類別 `0x07` 電量 / 充電狀態）。
///
/// - `frame[0]` 為 Report ID (`0x00`)，`frame[1]` 狀態 (`0x02` 成功)，`frame[6]` 類別 `0x07`
/// - `frame[7]` 為 `0x80`（電量）或 `0x84`（充電狀態）
/// - `frame[9]` 原始電量值 `0..=255`，線性正規化為 `0..=100%`
#[must_use]
pub fn parse_razer_battery_report(frame: &[u8]) -> Option<HidBatteryReading> {
    if frame.len() < 11 || frame[1] != 0x02 || frame[6] != 0x07 {
        return None;
    }
    match frame[7] {
        0x80 => {
            let raw = u16::from(frame[9]);
            let percent = u8::try_from(((raw * 100) + 127) / 255)
                .unwrap_or(100)
                .min(100);
            let charging = frame.get(10).is_some_and(|&v| v == 1);
            Some(HidBatteryReading {
                percent,
                charging,
                protocol: "Razer HID",
                precision: BatteryPrecision::Exact,
            })
        }
        _ => None,
    }
}

/// 解碼 Sony `DualSense` (`PID 0x0CE6`/`0x0DF2`) 與 `DualShock` 4 (`PID 0x05C4`/`0x09CC`) HID 電量狀態位元組。
///
/// - 低 4 位元 (`status_byte & 0x0F`)：電量刻度 `0..=10`（對應 `10%..=100%`）
/// - 高 4 位元 (`(status_byte >> 4) & 0x0F`)：`0x0` 放電、`0x1` 充電中、`0x2` 充飽接電
#[must_use]
pub fn parse_sony_dualsense_battery(status_byte: u8) -> Option<HidBatteryReading> {
    let charge_state = (status_byte >> 4) & 0x0F;
    let level_nibble = status_byte & 0x0F;
    if charge_state > 0x02 {
        return None;
    }
    let charging = charge_state == 0x01 || charge_state == 0x02;
    let percent = if charge_state == 0x02 {
        100
    } else {
        (level_nibble.min(9) * 10 + 10).min(100)
    };
    Some(HidBatteryReading {
        percent,
        charging,
        protocol: "DualSense HID",
        // 充飽是明確狀態，其餘每 10% 一格
        precision: if charge_state == 0x02 {
            BatteryPrecision::Exact
        } else {
            BatteryPrecision::Step
        },
    })
}

/// 解碼 `SteelSeries` 無線耳機／滑鼠（Arctis / Aerox）電量回應封包。
///
/// 支援標準 Arctis/Nova 狀態頁：`frame[2]` 為電量 (`0..=100` 或 `0..=4` 四段刻度)，`frame[3]` 為充電狀態 (`1` 充電中、`3` 充飽)。
#[must_use]
pub fn parse_steelseries_battery_report(frame: &[u8]) -> Option<HidBatteryReading> {
    if frame.len() < 4 {
        return None;
    }
    let raw = frame[2];
    let status = frame[3];
    if raw > 100 {
        return None;
    }
    let (percent, precision) = if raw <= 4 && status <= 3 {
        let percent = match raw {
            0 => 5,
            1 => 25,
            2 => 50,
            3 => 75,
            _ => 100,
        };
        // 四段刻度；滿格且回報充飽時才是明確的 100%
        let full = raw == 4 && status == 3;
        (
            percent,
            if full {
                BatteryPrecision::Exact
            } else {
                BatteryPrecision::Step
            },
        )
    } else {
        (raw, BatteryPrecision::Exact)
    };
    let charging = matches!(status, 1 | 3);
    Some(HidBatteryReading {
        percent,
        charging,
        protocol: "SteelSeries HID",
        precision,
    })
}

/// 解碼 Corsair Slipstream / 無線耳機／滑鼠 HID 電量回應封包。
///
/// - `frame[2]` 為電量百分比 (`0..=100`) 或高 bit (`0x80`) 標示充電中
#[must_use]
pub fn parse_corsair_battery_report(frame: &[u8]) -> Option<HidBatteryReading> {
    if frame.len() < 3 {
        return None;
    }
    let charging = (frame[2] & 0x80) != 0 || frame.get(3).is_some_and(|&s| s == 0x02);
    let level = frame[2] & 0x7F;
    if level > 100 {
        return None;
    }
    Some(HidBatteryReading {
        percent: level,
        charging,
        protocol: "Corsair HID",
        precision: BatteryPrecision::Exact,
    })
}

/// 解碼 `HyperX` Cloud Wireless / Pulsefire HID 電量回應封包。
#[must_use]
pub fn parse_hyperx_battery_report(frame: &[u8]) -> Option<HidBatteryReading> {
    if frame.len() < 5 {
        return None;
    }
    let level = frame[3];
    if level > 100 {
        return None;
    }
    let charging = frame[4] == 1 || frame[4] == 2;
    Some(HidBatteryReading {
        percent: level,
        charging,
        protocol: "HyperX HID",
        precision: BatteryPrecision::Exact,
    })
}

/// 解碼標準 HID Battery System（Usage Page `0x85`）Feature Report。
///
/// 期待 `report.len() >= 2`，其中 `report[1]` 為有效電量百分比 (`0..=100`)，
/// 若存在 `report[2]` 則其最低位元 (`bit 0`) 表示充電狀態。
#[must_use]
pub fn parse_hid_standard_battery_report(report: &[u8]) -> Option<HidBatteryReading> {
    if report.len() < 2 {
        return None;
    }
    let percent = report[1];
    if percent > 100 {
        return None;
    }
    let charging = report.get(2).is_some_and(|&flags| (flags & 0x01) != 0);
    Some(HidBatteryReading {
        percent,
        charging,
        protocol: "HID",
        precision: BatteryPrecision::Exact,
    })
}

/// 去除重複裝置節點並依「最低電量優先（同電量未充電優先、再依名稱排序）」整理清單。
#[must_use]
pub fn deduplicate_and_sort(devices: Vec<WirelessDeviceBattery>) -> Vec<WirelessDeviceBattery> {
    let mut by_key: HashMap<String, WirelessDeviceBattery> = HashMap::new();

    for mut dev in devices {
        dev.name = dev.name.trim().to_string();
        if dev.name.is_empty() || dev.percent > 100 {
            continue;
        }
        let key = dev.name.to_ascii_lowercase();
        match by_key.get_mut(&key) {
            Some(existing) => {
                // 優先保留較具語意的分類與正在充電的狀態
                if existing.kind == WirelessDeviceKind::Other
                    && dev.kind != WirelessDeviceKind::Other
                {
                    existing.kind = dev.kind;
                }
                if dev.charging && !existing.charging {
                    existing.charging = true;
                }
                // 較精確的讀數優先，精確程度相同時取較低（較保守）的電量
                let (old, new) = (existing.precision(), dev.precision());
                if new > old || (new == old && dev.percent < existing.percent) {
                    existing.percent = dev.percent;
                }
                let source = if existing.source() == "HID" {
                    dev.source().to_string()
                } else {
                    existing.source().to_string()
                };
                existing.set_source(&source, old.max(new));
            }
            None => {
                by_key.insert(key, dev);
            }
        }
    }

    let mut out: Vec<WirelessDeviceBattery> = by_key.into_values().collect();
    out.sort_by(|a, b| {
        a.percent
            .cmp(&b.percent)
            .then_with(|| a.charging.cmp(&b.charging))
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
    });
    out
}

/// 採集本機目前所有可讀取電量的無線週邊裝置
/// （Bluetooth + `XInput` + 非阻塞標準 HID Battery + 雷柏 2.4GHz 廠商自訂 HID）。
///
/// 100% 標準使用者免管理員權限；無無線裝置回報電量時誠實回傳空 `Vec`。
#[must_use]
pub fn collect_wireless_batteries() -> Vec<WirelessDeviceBattery> {
    let mut devices = Vec::new();
    devices.extend(collect_bluetooth_batteries());
    devices.extend(collect_xinput_batteries());
    devices.extend(collect_hid_battery_devices());
    devices.extend(collect_rapoo_batteries());
    devices = drop_rapoo_duplicates(devices);
    deduplicate_and_sort(devices)
}

/// RAII 封裝動態載入之 Windows DLL，確保離開作用域時呼叫 `FreeLibrary`。
pub(crate) struct DynamicLibrary(HMODULE);

impl DynamicLibrary {
    pub(crate) fn load(name: PCWSTR) -> Option<Self> {
        // SAFETY: `name` 為靜態合法 NUL 結尾寬字串，`LoadLibraryW` 失敗回傳 `Err`。
        let module = unsafe { LoadLibraryW(name).ok()? };
        if module.is_invalid() {
            None
        } else {
            Some(Self(module))
        }
    }

    pub(crate) fn get_proc(&self, symbol: PCSTR) -> Option<unsafe extern "system" fn() -> isize> {
        // SAFETY: `self.0` 為有效已載入模組控制代碼，`symbol` 為 NUL 結尾 ASCII 字串。
        unsafe { GetProcAddress(self.0, symbol) }
    }
}

impl Drop for DynamicLibrary {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 釋放由 `LoadLibraryW` 取得之模組參照計數。
            unsafe {
                let _ = FreeLibrary(self.0);
            }
            self.0 = HMODULE::default();
        }
    }
}

/// RAII 封裝 `SetupDiGetClassDevsW` 控制代碼。
pub(crate) struct DevInfoGuard(pub(crate) HDEVINFO);

impl Drop for DevInfoGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 釋放由 `SetupDiGetClassDevsW` 建立之裝置資訊清單。
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
            self.0 = HDEVINFO::default();
        }
    }
}

/// RAII 封裝 Win32 `HANDLE`。
pub(crate) struct WinHandleGuard(pub(crate) HANDLE);

impl Drop for WinHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 釋放由 `CreateFileW` 開啟之裝置控制代碼。
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = HANDLE::default();
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct DevPropKey {
    fmtid: GUID,
    pid: u32,
}

/// `DEVPKEY_Bluetooth_Battery` (`{104EA319-6EE2-4701-BD47-8DDBF425BBE5}`, pid 2)。
const DEVPKEY_BLUETOOTH_BATTERY: DevPropKey = DevPropKey {
    fmtid: GUID::from_u128(0x104E_A319_6EE2_4701_BD47_8DDB_F425_BBE5),
    pid: 2,
};

/// `DEVPKEY_Device_FriendlyName` (`{A45C254E-DF1C-4EFD-8020-67D146A850E0}`, pid 14)。
const DEVPKEY_DEVICE_FRIENDLY_NAME: DevPropKey = DevPropKey {
    fmtid: GUID::from_u128(0xA45C_254E_DF1C_4EFD_8020_67D1_46A8_50E0),
    pid: 14,
};

type XInputGetBatteryInformationFn =
    unsafe extern "system" fn(u32, u8, *mut XInputBatteryInformation) -> u32;

type SetupDiGetDevicePropertyWFn = unsafe extern "system" fn(
    HDEVINFO,
    *const SP_DEVINFO_DATA,
    *const DevPropKey,
    *mut u32,
    *mut u8,
    u32,
    *mut u32,
    u32,
) -> i32;

/// 動態載入 `xinput1_4.dll`（備援 `xinput1_3.dll`）並採集 0..4 槽位無線手把電量。
fn collect_xinput_batteries() -> Vec<WirelessDeviceBattery> {
    let Some(lib) = DynamicLibrary::load(w!("xinput1_4.dll"))
        .or_else(|| DynamicLibrary::load(w!("xinput1_3.dll")))
    else {
        return Vec::new();
    };
    let Some(proc) = lib.get_proc(s!("XInputGetBatteryInformation")) else {
        return Vec::new();
    };

    // SAFETY: `XInputGetBatteryInformation` 為 Windows 公開穩定 C-ABI 匯出函式，簽名完全相符。
    let query_fn: XInputGetBatteryInformationFn = unsafe { std::mem::transmute(proc) };

    let mut out = Vec::new();
    for user_index in 0u32..4 {
        let mut info = XInputBatteryInformation::default();
        // SAFETY: 傳入合法的槽位索引 (0..4) 與有效輸出指標；`lib` 生命週期覆蓋整個呼叫。
        let status = unsafe { query_fn(user_index, XINPUT_BATTERY_DEVTYPE_GAMEPAD, &raw mut info) };
        if status == 0 {
            if let Some(dev) = map_xinput_battery(user_index, info) {
                out.push(dev);
            }
        }
    }
    out
}

/// 透過 `SetupDiGetClassDevsW` + `DEVPKEY_Bluetooth_Battery` 採集所有已連線藍牙 / BLE GATT 週邊電量。
fn collect_bluetooth_batteries() -> Vec<WirelessDeviceBattery> {
    let Some(setupapi) = DynamicLibrary::load(w!("setupapi.dll")) else {
        return Vec::new();
    };
    let Some(proc) = setupapi.get_proc(s!("SetupDiGetDevicePropertyW")) else {
        return Vec::new();
    };
    // SAFETY: `SetupDiGetDevicePropertyW` 為 `setupapi.dll` 公開穩定 Win32 匯出函式，簽名與 ABI 完全相符。
    let get_dev_prop: SetupDiGetDevicePropertyWFn = unsafe { std::mem::transmute(proc) };

    // SAFETY: 列舉所有目前存在之 PnP 裝置並以 `DevInfoGuard` 確保釋放。
    let Ok(raw_dev_info) = (unsafe {
        SetupDiGetClassDevsW(None, PCWSTR::null(), None, DIGCF_ALLCLASSES | DIGCF_PRESENT)
    }) else {
        return Vec::new();
    };
    if raw_dev_info.is_invalid() {
        return Vec::new();
    }
    let dev_info = DevInfoGuard(raw_dev_info);

    let mut out = Vec::new();
    for index in 0..MAX_ENUM_DEVICES {
        let mut dev_data = SP_DEVINFO_DATA {
            cbSize: u32::try_from(std::mem::size_of::<SP_DEVINFO_DATA>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: `dev_info.0` 為有效控制代碼，`dev_data.cbSize` 已正確填寫。
        let has_more =
            unsafe { SetupDiEnumDeviceInfo(dev_info.0, index, &raw mut dev_data).is_ok() };
        if !has_more {
            break;
        }

        let Some(percent) = query_dev_prop_u8(
            get_dev_prop,
            dev_info.0,
            &dev_data,
            &DEVPKEY_BLUETOOTH_BATTERY,
        ) else {
            continue;
        };
        if percent > 100 {
            continue;
        }

        let raw_name = query_dev_prop_string(
            get_dev_prop,
            dev_info.0,
            &dev_data,
            &DEVPKEY_DEVICE_FRIENDLY_NAME,
        )
        .or_else(|| query_registry_prop_string(dev_info.0, &dev_data, SPDRP_FRIENDLYNAME))
        .or_else(|| query_registry_prop_string(dev_info.0, &dev_data, SPDRP_DEVICEDESC))
        .unwrap_or_else(|| "藍牙裝置".to_string());

        let name = clean_bluetooth_device_name(&raw_name);
        if name.is_empty() {
            continue;
        }
        let kind = classify_device_kind(&name);
        out.push(WirelessDeviceBattery {
            name,
            kind,
            percent,
            charging: false,
            protocol: "Bluetooth".to_string(),
        });
    }
    out
}

fn query_dev_prop_u8(
    get_dev_prop: SetupDiGetDevicePropertyWFn,
    dev_info: HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    key: &DevPropKey,
) -> Option<u8> {
    let mut prop_type: u32 = 0;
    let mut buf = [0u8; 4];
    let mut required_size: u32 = 0;

    // SAFETY: 所有指標與緩衝區大小皆有效，`dev_info` 指向有效裝置資訊集。
    let ok = unsafe {
        get_dev_prop(
            dev_info,
            dev_data,
            key,
            &raw mut prop_type,
            buf.as_mut_ptr(),
            u32::try_from(buf.len()).unwrap_or(4),
            &raw mut required_size,
            0,
        ) != 0
    };

    if ok && prop_type == DEVPROP_TYPE_BYTE && required_size >= 1 {
        Some(buf[0])
    } else {
        None
    }
}

fn query_dev_prop_string(
    get_dev_prop: SetupDiGetDevicePropertyWFn,
    dev_info: HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    key: &DevPropKey,
) -> Option<String> {
    let mut prop_type: u32 = 0;
    let mut buf = [0u16; 256];
    let mut required_size: u32 = 0;
    let byte_len = u32::try_from(std::mem::size_of_val(&buf)).unwrap_or(512);

    // SAFETY: `buf` 為固定 512 bytes 緩衝區，轉為 `*mut u8` 符合 `SetupDiGetDevicePropertyW` 規格。
    let ok = unsafe {
        get_dev_prop(
            dev_info,
            dev_data,
            key,
            &raw mut prop_type,
            buf.as_mut_ptr().cast::<u8>(),
            byte_len,
            &raw mut required_size,
            0,
        ) != 0
    };

    if ok && prop_type == DEVPROP_TYPE_STRING {
        let decoded = decode_utf16_z(&buf);
        (!decoded.is_empty()).then_some(decoded)
    } else {
        None
    }
}

fn query_registry_prop_string(
    dev_info: HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    property: windows::Win32::Devices::DeviceAndDriverInstallation::SETUP_DI_REGISTRY_PROPERTY,
) -> Option<String> {
    let mut buf = [0u8; 512];
    let mut req_size: u32 = 0;
    // SAFETY: `buf` 大小與指標皆有效，供 `SetupDiGetDeviceRegistryPropertyW` 寫入 UTF-16 字串。
    let ok = unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            dev_info,
            dev_data,
            property,
            None,
            Some(&mut buf),
            Some(&raw mut req_size),
        )
        .is_ok()
    };
    if !ok || req_size < 2 {
        return None;
    }
    let byte_count = usize::try_from(req_size).unwrap_or(0).min(buf.len());
    let wide: Vec<u16> = buf[..byte_count]
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();
    let decoded = decode_utf16_z(&wide);
    (!decoded.is_empty()).then_some(decoded)
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct HidpCaps {
    pub(crate) usage: u16,
    pub(crate) usage_page: u16,
    pub(crate) input_report_byte_length: u16,
    pub(crate) output_report_byte_length: u16,
    pub(crate) feature_report_byte_length: u16,
    pub(crate) reserved: [u16; 17],
    pub(crate) number_link_collection_nodes: u16,
    pub(crate) number_input_button_caps: u16,
    pub(crate) number_input_value_caps: u16,
    pub(crate) number_input_data_indices: u16,
    pub(crate) number_output_button_caps: u16,
    pub(crate) number_output_value_caps: u16,
    pub(crate) number_output_data_indices: u16,
    pub(crate) number_feature_button_caps: u16,
    pub(crate) number_feature_value_caps: u16,
    pub(crate) number_feature_data_indices: u16,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct HiddAttributes {
    pub(crate) size: u32,
    pub(crate) vendor_id: u16,
    pub(crate) product_id: u16,
    pub(crate) version_number: u16,
}

pub(crate) type FarProcFn = unsafe extern "system" fn() -> isize;
pub(crate) type HidDGetHidGuidFn = unsafe extern "system" fn(*mut GUID);
pub(crate) type HidDGetAttributesFn = unsafe extern "system" fn(HANDLE, *mut HiddAttributes) -> u8;
pub(crate) type HidDGetProductStringFn = unsafe extern "system" fn(HANDLE, *mut c_void, u32) -> u8;
pub(crate) type HidDGetPreparsedDataFn = unsafe extern "system" fn(HANDLE, *mut *mut c_void) -> u8;
pub(crate) type HidDFreePreparsedDataFn = unsafe extern "system" fn(*mut c_void) -> u8;
pub(crate) type HidPGetCapsFn = unsafe extern "system" fn(*mut c_void, *mut HidpCaps) -> i32;
type HidDGetFeatureFn = unsafe extern "system" fn(HANDLE, *mut c_void, u32) -> u8;

/// RAII 封裝 `HidD_GetPreparsedData` 配置之不透明指標，確保永遠呼叫 `HidD_FreePreparsedData`。
pub(crate) struct HidPreparsedGuard {
    pub(crate) ptr: *mut c_void,
    pub(crate) free_fn: HidDFreePreparsedDataFn,
}

impl Drop for HidPreparsedGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `self.ptr` 由同一個 `hid.dll` 的 `HidD_GetPreparsedData` 成功配置。
            unsafe {
                let _ = (self.free_fn)(self.ptr);
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

/// 盡力而為、零阻塞探測標準 HID Battery System（Usage Page `0x85`）週邊電量。
///
/// 以 `dwDesiredAccess = 0`（僅查詢中繼資料與 Feature Report，絕不對滑鼠/鍵盤呼叫阻塞 `ReadFile`）
/// 安全掃描，若系統無 `hid.dll` 或無暴露 `0x85` 電池頁的裝置則安全回傳空清單。
#[allow(clippy::too_many_lines)]
fn collect_hid_battery_devices() -> Vec<WirelessDeviceBattery> {
    let Some(hid_lib) = DynamicLibrary::load(w!("hid.dll")) else {
        return Vec::new();
    };
    let (Some(p_guid), Some(p_prod), Some(p_pre), Some(p_free), Some(p_caps), Some(p_feat)) = (
        hid_lib.get_proc(s!("HidD_GetHidGuid")),
        hid_lib.get_proc(s!("HidD_GetProductString")),
        hid_lib.get_proc(s!("HidD_GetPreparsedData")),
        hid_lib.get_proc(s!("HidD_FreePreparsedData")),
        hid_lib.get_proc(s!("HidP_GetCaps")),
        hid_lib.get_proc(s!("HidD_GetFeature")),
    ) else {
        return Vec::new();
    };
    let get_attrs: Option<HidDGetAttributesFn> =
        hid_lib.get_proc(s!("HidD_GetAttributes")).map(|p| {
            // SAFETY: `HidD_GetAttributes` 為 Windows `hid.dll` 公開穩定 C-ABI 匯出函式。
            unsafe { std::mem::transmute::<FarProcFn, HidDGetAttributesFn>(p) }
        });

    // SAFETY: 上述符號皆為 Windows `hid.dll` 公開穩定 C-ABI 匯出函式，`hid_lib` 生命週期涵蓋整個函式。
    let (get_guid, get_product, get_preparsed, free_preparsed, get_caps, get_feature) = unsafe {
        (
            std::mem::transmute::<FarProcFn, HidDGetHidGuidFn>(p_guid),
            std::mem::transmute::<FarProcFn, HidDGetProductStringFn>(p_prod),
            std::mem::transmute::<FarProcFn, HidDGetPreparsedDataFn>(p_pre),
            std::mem::transmute::<FarProcFn, HidDFreePreparsedDataFn>(p_free),
            std::mem::transmute::<FarProcFn, HidPGetCapsFn>(p_caps),
            std::mem::transmute::<FarProcFn, HidDGetFeatureFn>(p_feat),
        )
    };

    let mut hid_guid = GUID::zeroed();
    // SAFETY: 傳入有效 `GUID` 指標呼叫 `HidD_GetHidGuid`。
    unsafe { get_guid(&raw mut hid_guid) };

    // SAFETY: 列舉目前存在之 HID 裝置介面並以 `DevInfoGuard` 確保釋放。
    let Ok(raw_dev_info) = (unsafe {
        SetupDiGetClassDevsW(
            Some(&raw const hid_guid),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    }) else {
        return Vec::new();
    };
    if raw_dev_info.is_invalid() {
        return Vec::new();
    }
    let dev_info = DevInfoGuard(raw_dev_info);

    let mut out = Vec::new();
    for index in 0..MAX_ENUM_HID_INTERFACES {
        let mut iface_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: u32::try_from(std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: `dev_info.0` 為有效控制代碼，依序枚舉介面。
        let has_more = unsafe {
            SetupDiEnumDeviceInterfaces(
                dev_info.0,
                None,
                &raw const hid_guid,
                index,
                &raw mut iface_data,
            )
            .is_ok()
        };
        if !has_more {
            break;
        }

        let Some((handle, _)) = open_hid_metadata_handle(dev_info.0, &iface_data) else {
            continue;
        };

        let mut preparsed_ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: `handle.0` 為有效裝置控制代碼，`preparsed_ptr` 由 `HidPreparsedGuard` 釋放。
        let got_preparsed = unsafe { get_preparsed(handle.0, &raw mut preparsed_ptr) != 0 };
        if !got_preparsed || preparsed_ptr.is_null() {
            continue;
        }
        let preparsed = HidPreparsedGuard {
            ptr: preparsed_ptr,
            free_fn: free_preparsed,
        };

        let mut caps = HidpCaps::default();
        // SAFETY: `preparsed.ptr` 為有效已解析 HID 描述子指標，`caps` 指標有效。
        let caps_status = unsafe { get_caps(preparsed.ptr, &raw mut caps) };
        if caps_status != HIDP_STATUS_SUCCESS || caps.usage_page != HID_USAGE_PAGE_BATTERY_SYSTEM {
            continue;
        }

        let feat_len = usize::from(caps.feature_report_byte_length);
        if !(2..=64).contains(&feat_len) {
            continue;
        }

        let mut report = vec![0u8; feat_len];
        // SAFETY: `report` 長度符合 `caps.feature_report_byte_length`，`HidD_GetFeature` 為非阻塞控制查詢。
        let got_feat = unsafe {
            get_feature(
                handle.0,
                report.as_mut_ptr().cast::<c_void>(),
                u32::try_from(report.len()).unwrap_or(0),
            ) != 0
        };
        if !got_feat {
            continue;
        }

        let mut attrs = HiddAttributes {
            size: u32::try_from(std::mem::size_of::<HiddAttributes>()).unwrap_or(0),
            ..Default::default()
        };
        let vendor = if let Some(attr_fn) = get_attrs {
            // SAFETY: `handle.0` 與 `attrs` 均有效且已填寫 `size`。
            if unsafe { attr_fn(handle.0, &raw mut attrs) != 0 } {
                classify_hid_vendor(attrs.vendor_id)
            } else {
                HidVendorProtocol::GenericHid
            }
        } else {
            HidVendorProtocol::GenericHid
        };

        // Sony 使用 nibble 刻度（0..=10），標準解析器會誤讀成 0..=100 百分比，
        // 因此 Sony 先試專用解析器，失敗再退回標準解析器。
        let reading = match vendor {
            HidVendorProtocol::SonyPlayStation => report
                .get(1)
                .copied()
                .and_then(parse_sony_dualsense_battery)
                .or_else(|| parse_hid_standard_battery_report(&report)),
            _ => parse_hid_standard_battery_report(&report).or_else(|| match vendor {
                HidVendorProtocol::LogitechHidpp => parse_hidpp20_unified_battery(&report)
                    .or_else(|| parse_hidpp20_battery_status(&report))
                    .or_else(|| parse_hidpp10_battery(&report)),
                HidVendorProtocol::RazerWireless => parse_razer_battery_report(&report),
                HidVendorProtocol::SteelSeries => parse_steelseries_battery_report(&report),
                HidVendorProtocol::Corsair => parse_corsair_battery_report(&report),
                HidVendorProtocol::HyperX => parse_hyperx_battery_report(&report),
                _ => None,
            }),
        };
        let Some(reading) = reading else {
            continue;
        };

        let mut prod_buf = [0u16; 128];
        // SAFETY: `prod_buf` 為 256 bytes 固定緩衝區，符合 `HidD_GetProductString` 要求。
        let got_name = unsafe {
            get_product(
                handle.0,
                prod_buf.as_mut_ptr().cast::<c_void>(),
                u32::try_from(std::mem::size_of_val(&prod_buf)).unwrap_or(256),
            ) != 0
        };
        let name = if got_name {
            let decoded = decode_utf16_z(&prod_buf);
            if decoded.is_empty() {
                "HID 無線裝置".to_string()
            } else {
                decoded
            }
        } else {
            "HID 無線裝置".to_string()
        };

        let kind = classify_device_kind(&name);
        let mut device = WirelessDeviceBattery {
            name,
            kind,
            percent: reading.percent,
            charging: reading.charging,
            ..WirelessDeviceBattery::default()
        };
        device.set_source(reading.protocol, reading.precision);
        out.push(device);
    }
    out
}

pub(crate) fn open_hid_metadata_handle(
    dev_info: HDEVINFO,
    iface_data: &SP_DEVICE_INTERFACE_DATA,
) -> Option<(WinHandleGuard, String)> {
    let mut required_size: u32 = 0;
    // SAFETY: 先查詢所需緩衝區大小，避免任何緩衝區溢位。
    unsafe {
        let _ = SetupDiGetDeviceInterfaceDetailW(
            dev_info,
            iface_data,
            None,
            0,
            Some(&raw mut required_size),
            None,
        );
    }
    if required_size == 0 || required_size > 4096 {
        return None;
    }

    let mut detail_buf = vec![0u8; usize::try_from(required_size).unwrap_or(0)];
    let detail_ptr = detail_buf
        .as_mut_ptr()
        .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();

    // SAFETY: `detail_buf` 長度至少等於 `required_size`，填寫正確 `cbSize` 後由 Win32 寫入路徑。
    unsafe {
        (*detail_ptr).cbSize =
            u32::try_from(std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>()).unwrap_or(0);
        if SetupDiGetDeviceInterfaceDetailW(
            dev_info,
            iface_data,
            Some(detail_ptr),
            required_size,
            None,
            None,
        )
        .is_err()
        {
            return None;
        }

        let device_path = PCWSTR(std::ptr::addr_of!((*detail_ptr).DevicePath).cast::<u16>());
        // 以 `dwDesiredAccess = 0` 開啟僅讀中繼資料，避免被鍵鼠獨佔保護阻擋或造成阻塞
        let Ok(raw_handle) = CreateFileW(
            device_path,
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) else {
            return None;
        };
        if raw_handle.is_invalid() {
            None
        } else {
            // SAFETY: `device_path` 指向本 unsafe 區塊內有效的 NUL 結尾寬字串。
            let path = device_path.to_string().unwrap_or_default();
            Some((WinHandleGuard(raw_handle), path))
        }
    }
}

pub(crate) fn decode_utf16_z(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_hidpp20_battery_status_frames() {
        // 放電中 78%（7-byte 短封包）
        let discharging = [0x10, 0x01, 0x05, 0x00, 78, 50, 0x00];
        assert_eq!(
            parse_hidpp20_battery_status(&discharging),
            Some(HidBatteryReading {
                percent: 78,
                charging: false,
                protocol: "HID++",
                precision: BatteryPrecision::Exact,
            })
        );

        // 充電中 42%（20-byte 長封包）
        let mut charging = [0u8; 20];
        charging[0] = 0x11;
        charging[4] = 42;
        charging[6] = 0x01;
        assert_eq!(
            parse_hidpp20_battery_status(&charging),
            Some(HidBatteryReading {
                percent: 42,
                charging: true,
                protocol: "HID++",
                precision: BatteryPrecision::Exact,
            })
        );

        // 充飽 (status = 3)
        let full = [0x10, 0x02, 0x07, 0x00, 100, 100, 0x03];
        assert_eq!(
            parse_hidpp20_battery_status(&full),
            Some(HidBatteryReading {
                percent: 100,
                charging: true,
                protocol: "HID++",
                precision: BatteryPrecision::Exact,
            })
        );

        // 溫控錯誤 (status = 6)、無效電量 (>100)、非 HID++ Report ID、過短封包皆須拒絕
        assert_eq!(
            parse_hidpp20_battery_status(&[0x10, 0x01, 0x05, 0x00, 50, 20, 0x06]),
            None
        );
        assert_eq!(
            parse_hidpp20_battery_status(&[0x10, 0x01, 0x05, 0x00, 101, 20, 0x00]),
            None
        );
        assert_eq!(
            parse_hidpp20_battery_status(&[0x01, 0x01, 0x05, 0x00, 50, 20, 0x00]),
            None
        );
        assert_eq!(parse_hidpp20_battery_status(&[0x10, 0x01, 0x05]), None);
    }

    #[test]
    fn decodes_hidpp20_unified_battery_frames() {
        // 精確電量 85%，放電中
        let exact = [0x11, 0xFF, 0x08, 0x10, 85, 0x04, 0x00];
        assert_eq!(
            parse_hidpp20_unified_battery(&exact),
            Some(HidBatteryReading {
                percent: 85,
                charging: false,
                protocol: "HID++",
                precision: BatteryPrecision::Exact,
            })
        );

        // 僅回報粗略位元遮罩（soc = 0, bit 1 = low -> 20%，充電中 status = 1）
        let coarse_low = [0x10, 0x01, 0x08, 0x10, 0, 0x02, 0x01];
        assert_eq!(
            parse_hidpp20_unified_battery(&coarse_low),
            Some(HidBatteryReading {
                percent: 20,
                charging: true,
                protocol: "HID++",
                precision: BatteryPrecision::Level,
            })
        );

        // 危險電量位元 (bit 0 -> 5%)
        let critical = [0x10, 0x01, 0x08, 0x10, 0, 0x01, 0x00];
        assert_eq!(
            parse_hidpp20_unified_battery(&critical),
            Some(HidBatteryReading {
                percent: 5,
                charging: false,
                protocol: "HID++",
                precision: BatteryPrecision::Level,
            })
        );

        // 充電錯誤 (status = 4) 或無電量資訊 (soc=0, mask=0) 須拒絕
        assert_eq!(
            parse_hidpp20_unified_battery(&[0x10, 0x01, 0x08, 0x10, 50, 0x04, 0x04]),
            None
        );
        assert_eq!(
            parse_hidpp20_unified_battery(&[0x10, 0x01, 0x08, 0x10, 0, 0x00, 0x00]),
            None
        );
    }

    #[test]
    fn decodes_standard_hid_battery_report() {
        assert_eq!(
            parse_hid_standard_battery_report(&[0x03, 66, 0x01]),
            Some(HidBatteryReading {
                percent: 66,
                charging: true,
                protocol: "HID",
                precision: BatteryPrecision::Exact,
            })
        );
        assert_eq!(
            parse_hid_standard_battery_report(&[0x03, 95]),
            Some(HidBatteryReading {
                percent: 95,
                charging: false,
                protocol: "HID",
                precision: BatteryPrecision::Exact,
            })
        );
        assert_eq!(parse_hid_standard_battery_report(&[0x03, 120]), None);
        assert_eq!(parse_hid_standard_battery_report(&[0x03]), None);
    }

    #[test]
    fn decodes_multi_vendor_hid_battery_protocols() {
        // 廠商 VID 分類
        assert_eq!(
            classify_hid_vendor(VID_LOGITECH),
            HidVendorProtocol::LogitechHidpp
        );
        assert_eq!(
            classify_hid_vendor(VID_RAZER),
            HidVendorProtocol::RazerWireless
        );
        assert_eq!(
            classify_hid_vendor(VID_SONY),
            HidVendorProtocol::SonyPlayStation
        );
        assert_eq!(
            classify_hid_vendor(VID_STEELSERIES),
            HidVendorProtocol::SteelSeries
        );
        assert_eq!(classify_hid_vendor(VID_CORSAIR), HidVendorProtocol::Corsair);
        assert_eq!(
            classify_hid_vendor(VID_HYPERX_HP),
            HidVendorProtocol::HyperX
        );

        // Logitech HID++ 1.0 (reg 0x07 & 0x0D)
        let hidpp10_status = parse_hidpp10_battery(&[0x10, 0x01, 0x81, 0x07, 5, 0x22, 0x00])
            .expect("hidpp 1.0 status");
        assert_eq!(hidpp10_status.percent, 55);
        assert!(hidpp10_status.charging);
        assert_eq!(hidpp10_status.precision, BatteryPrecision::Level);
        let hidpp10_mileage = parse_hidpp10_battery(&[0x10, 0x01, 0x81, 0x0D, 88, 0x00, 0x00])
            .expect("hidpp 1.0 mileage");
        assert_eq!(hidpp10_mileage.percent, 88);
        assert_eq!(hidpp10_mileage.precision, BatteryPrecision::Exact);
        assert!(!hidpp10_mileage.charging);

        // Razer Wireless HID (192/255 ≈ 75%)
        let mut razer = [0u8; 90];
        razer[1] = 0x02;
        razer[6] = 0x07;
        razer[7] = 0x80;
        razer[9] = 192;
        let razer_res = parse_razer_battery_report(&razer).expect("razer battery");
        assert_eq!(razer_res.percent, 75);
        assert!(!razer_res.charging);

        // Sony DualSense (level nibble 6 -> 70%, charging state 0x1 -> charging)
        let ds_res = parse_sony_dualsense_battery(0x16).expect("dualsense battery");
        assert_eq!(ds_res.percent, 70);
        assert!(ds_res.charging);
        assert_eq!(ds_res.precision, BatteryPrecision::Step);
        let ds_full = parse_sony_dualsense_battery(0x2A).expect("dualsense full");
        assert_eq!(
            (ds_full.percent, ds_full.precision),
            (100, BatteryPrecision::Exact)
        );

        // SteelSeries Arctis (level 3 -> 75%)
        let ss_res = parse_steelseries_battery_report(&[0x06, 0x18, 3, 0]).expect("steelseries");
        assert_eq!(ss_res.percent, 75);
        assert!(!ss_res.charging);
        assert_eq!(ss_res.precision, BatteryPrecision::Step);
        let ss_exact = parse_steelseries_battery_report(&[0x06, 0x18, 63, 0]).expect("steelseries");
        assert_eq!(
            (ss_exact.percent, ss_exact.precision),
            (63, BatteryPrecision::Exact)
        );

        // Corsair Slipstream (0x80 | 64 -> 64% charging)
        let cor_res = parse_corsair_battery_report(&[0x00, 0x02, 0x80 | 64]).expect("corsair");
        assert_eq!(cor_res.percent, 64);
        assert!(cor_res.charging);

        // HyperX Cloud (92%, discharging)
        let hx_res = parse_hyperx_battery_report(&[0x21, 0xBB, 0x0B, 92, 0]).expect("hyperx");
        assert_eq!(hx_res.percent, 92);
        assert!(!hx_res.charging);
    }

    #[test]
    fn maps_xinput_battery_levels_and_skips_wired_or_disconnected() {
        let levels = [
            (XINPUT_BATTERY_LEVEL_EMPTY, 10, "低"),
            (XINPUT_BATTERY_LEVEL_LOW, 35, "低"),
            (XINPUT_BATTERY_LEVEL_MEDIUM, 70, "中"),
            (XINPUT_BATTERY_LEVEL_FULL, 100, "高"),
        ];
        for (idx, (level, expected_pct, text)) in levels.into_iter().enumerate() {
            let dev = map_xinput_battery(
                u32::try_from(idx).unwrap_or(0),
                XInputBatteryInformation {
                    battery_type: XINPUT_BATTERY_TYPE_NIMH,
                    battery_level: level,
                },
            )
            .expect("wireless xinput gamepad");
            assert_eq!(dev.percent, expected_pct);
            assert_eq!(dev.kind, WirelessDeviceKind::Gamepad);
            assert_eq!(dev.source(), "XInput");
            assert_eq!(dev.level_text(), text);
            assert!(!dev.charging);
        }

        // 略過未連線、有線、未知電池類型
        for skipped_type in [
            XINPUT_BATTERY_TYPE_DISCONNECTED,
            XINPUT_BATTERY_TYPE_WIRED,
            XINPUT_BATTERY_TYPE_UNKNOWN,
        ] {
            assert!(
                map_xinput_battery(
                    0,
                    XInputBatteryInformation {
                        battery_type: skipped_type,
                        battery_level: XINPUT_BATTERY_LEVEL_FULL,
                    },
                )
                .is_none()
            );
        }
    }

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

    #[test]
    fn merging_the_same_device_prefers_the_measured_percentage() {
        let reading = |percent, source: &str, precision| {
            let mut dev = WirelessDeviceBattery {
                name: "MX Master 3S".to_string(),
                percent,
                ..WirelessDeviceBattery::default()
            };
            dev.set_source(source, precision);
            dev
        };
        let word = || reading(20, "HID++", BatteryPrecision::Level);
        let exact = || reading(34, "Bluetooth", BatteryPrecision::Exact);
        for pair in [vec![word(), exact()], vec![exact(), word()]] {
            let merged = deduplicate_and_sort(pair);
            assert_eq!(merged.len(), 1);
            assert_eq!(merged[0].level_text(), "34%");
        }
    }

    #[test]
    fn deduplicates_sorts_lowest_first_and_detects_low_battery() {
        let input = vec![
            WirelessDeviceBattery {
                name: "WH-1000XM5".to_string(),
                kind: WirelessDeviceKind::Other,
                percent: 80,
                charging: false,
                protocol: "Bluetooth".to_string(),
            },
            WirelessDeviceBattery {
                name: "wh-1000xm5 ".to_string(),
                kind: WirelessDeviceKind::Headset,
                percent: 80,
                charging: false,
                protocol: "Bluetooth".to_string(),
            },
            WirelessDeviceBattery {
                name: "MX Master 3S".to_string(),
                kind: WirelessDeviceKind::Mouse,
                percent: 12,
                charging: false,
                protocol: "Bluetooth".to_string(),
            },
            WirelessDeviceBattery {
                name: "Keychron Q1 Pro".to_string(),
                kind: WirelessDeviceKind::Keyboard,
                percent: 12,
                charging: true,
                protocol: "Bluetooth".to_string(),
            },
        ];

        let sorted = deduplicate_and_sort(input);
        assert_eq!(sorted.len(), 3);
        // 最低電量未充電排最前
        assert_eq!(sorted[0].name, "MX Master 3S");
        assert!(is_low_battery(&sorted[0]));

        // 同電量充電中排其後，且不觸發低電量紅警
        assert_eq!(sorted[1].name, "Keychron Q1 Pro");
        assert!(!is_low_battery(&sorted[1]));

        // 重複耳機已合併並保留較精確分類
        assert_eq!(sorted[2].name, "WH-1000XM5");
        assert_eq!(sorted[2].kind, WirelessDeviceKind::Headset);
        assert!(!is_low_battery(&sorted[2]));
    }
}
