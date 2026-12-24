//! 裝置清單與屬性、`XInput` 電量、執行緒的 `WinRT` 環境。

#![allow(unsafe_code)]

use deskkit_battery::PlaceId;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW,
    SetupDiGetDevicePropertyW,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_ContainerId, DEVPROP_TYPE_GUID, DEVPROP_TYPE_STRING, DEVPROPTYPE,
};
use windows::Win32::Foundation::DEVPROPKEY;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::Input::XboxController::{
    BATTERY_DEVTYPE_GAMEPAD, BATTERY_LEVEL, BATTERY_LEVEL_EMPTY, BATTERY_LEVEL_FULL,
    BATTERY_LEVEL_LOW, BATTERY_LEVEL_MEDIUM, BATTERY_TYPE, BATTERY_TYPE_ALKALINE,
    BATTERY_TYPE_NIMH, XINPUT_BATTERY_INFORMATION, XInputGetBatteryInformation,
};
use windows::core::{GUID, PCWSTR};

/// 系統內建裝置共用的容器，不能用來辨認個別裝置。
const SYSTEM_CONTAINER: GUID = GUID::from_u128(0x0000_0000_0000_0000_FFFF_FFFF_FFFF_FFFF);
const MAX_NODES: u32 = 4_096;

/// 裝置清單，離開作用域時釋放。
pub(super) struct DeviceList(HDEVINFO);

impl DeviceList {
    pub(super) fn new(list: HDEVINFO) -> Option<Self> {
        (!list.is_invalid()).then_some(Self(list))
    }

    pub(super) const fn raw(&self) -> HDEVINFO {
        self.0
    }

    /// 目前存在的藍牙裝置節點（`enumerator` 為列舉器名稱）。
    pub(super) fn present(enumerator: PCWSTR) -> Option<Self> {
        // SAFETY: `enumerator` 為靜態字串；清單交由 RAII 釋放。
        let list = unsafe {
            SetupDiGetClassDevsW(None, enumerator, None, DIGCF_ALLCLASSES | DIGCF_PRESENT)
        };
        list.ok().and_then(Self::new)
    }

    pub(super) fn nodes(&self) -> impl Iterator<Item = SP_DEVINFO_DATA> + '_ {
        (0..MAX_NODES).map_while(|index| {
            let mut node = SP_DEVINFO_DATA {
                cbSize: u32::try_from(size_of::<SP_DEVINFO_DATA>()).unwrap_or(0),
                ..Default::default()
            };
            // SAFETY: 清單有效，`node.cbSize` 已填寫。
            unsafe { SetupDiEnumDeviceInfo(self.0, index, &raw mut node) }
                .ok()
                .map(|()| node)
        })
    }

    /// 讀取一個裝置屬性；型別不符或放不進 `buffer` 時為 `None`。
    pub(super) fn property<'b>(
        &self,
        node: &SP_DEVINFO_DATA,
        key: &DEVPROPKEY,
        kind: DEVPROPTYPE,
        buffer: &'b mut [u8],
    ) -> Option<&'b [u8]> {
        let (mut found, mut size) = (DEVPROPTYPE::default(), 0);
        // SAFETY: 清單、節點與屬性鍵有效，緩衝區大小由切片提供。
        unsafe {
            SetupDiGetDevicePropertyW(
                self.0,
                node,
                key,
                &raw mut found,
                Some(buffer),
                Some(&raw mut size),
                0,
            )
        }
        .ok()?;
        if found != kind {
            return None;
        }
        buffer.get(..usize::try_from(size).ok()?)
    }

    pub(super) fn text(&self, node: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
        let mut buffer = [0; 512];
        let bytes = self.property(node, key, DEVPROP_TYPE_STRING, &mut buffer)?;
        let wide: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|c| *c != 0)
            .collect();
        let text = String::from_utf16_lossy(&wide).trim().to_string();
        (!text.is_empty()).then_some(text)
    }

    pub(super) fn instance_id(&self, node: &SP_DEVINFO_DATA) -> Option<String> {
        let mut buffer = [0; 260];
        // SAFETY: 清單與節點有效，緩衝區大小由切片提供。
        unsafe { SetupDiGetDeviceInstanceIdW(self.0, node, Some(&mut buffer), None) }.ok()?;
        let end = buffer.iter().position(|c| *c == 0)?;
        String::from_utf16(&buffer[..end]).ok()
    }
}

impl Drop for DeviceList {
    fn drop(&mut self) {
        // SAFETY: 釋放由 `SetupDiGetClassDevsW` 建立的清單，只釋放一次。
        unsafe {
            let _ = SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

/// 裝置所屬實體裝置的識別；系統內建裝置沒有可用的識別。
pub(super) fn container_of(list: &DeviceList, node: &SP_DEVINFO_DATA) -> Option<PlaceId> {
    let mut buffer = [0; 16];
    list.property(
        node,
        &DEVPKEY_Device_ContainerId,
        DEVPROP_TYPE_GUID,
        &mut buffer,
    )?;
    let fields: (&[u8; 4], &[u8]) = buffer.split_first_chunk()?;
    let id = GUID {
        data1: u32::from_le_bytes(*fields.0),
        data2: u16::from_le_bytes([buffer[4], buffer[5]]),
        data3: u16::from_le_bytes([buffer[6], buffer[7]]),
        data4: *buffer.last_chunk()?,
    };
    (id != SYSTEM_CONTAINER && id != GUID::zeroed()).then_some(buffer)
}

/// `XInput` 槽位的代表電量；沒有連線、有線供電或類型不明時為 `None`。
const fn xinput_level(kind: BATTERY_TYPE, level: BATTERY_LEVEL) -> Option<u8> {
    if !matches!(kind, BATTERY_TYPE_ALKALINE | BATTERY_TYPE_NIMH) {
        return None;
    }
    match level {
        BATTERY_LEVEL_EMPTY => Some(10),
        BATTERY_LEVEL_LOW => Some(35),
        BATTERY_LEVEL_MEDIUM => Some(70),
        BATTERY_LEVEL_FULL => Some(100),
        _ => None,
    }
}

/// 各槽位的無線手把電量（槽位從 0 起）。
pub(super) fn xinput_batteries() -> Vec<(u8, u8)> {
    (0..4u8)
        .filter_map(|slot| {
            let mut info = XINPUT_BATTERY_INFORMATION::default();
            // SAFETY: 槽位在 0–3 之間，`info` 為有效輸出位置。
            let status = unsafe {
                XInputGetBatteryInformation(u32::from(slot), BATTERY_DEVTYPE_GAMEPAD, &raw mut info)
            };
            (status == 0)
                .then(|| xinput_level(info.BatteryType, info.BatteryLevel))
                .flatten()
                .map(|percent| (slot, percent))
        })
        .collect()
}

/// 目前執行緒的 `WinRT` 環境，離開時還原。
pub(super) struct Apartment(bool);

impl Apartment {
    pub(super) fn enter() -> Self {
        // SAFETY: 只影響目前執行緒；成功時由 `Drop` 對應還原。
        Self(unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: 與 `enter` 中成功的初始化成對，在同一個執行緒上。
            unsafe { RoUninitialize() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xinput_reports_words_and_skips_wired_or_unknown() {
        assert_eq!(
            xinput_level(BATTERY_TYPE_NIMH, BATTERY_LEVEL_EMPTY),
            Some(10)
        );
        assert_eq!(
            xinput_level(BATTERY_TYPE_ALKALINE, BATTERY_LEVEL_FULL),
            Some(100)
        );
        assert_eq!(xinput_level(BATTERY_TYPE_NIMH, BATTERY_LEVEL(9)), None);
        // 0 未連線、1 有線、FF 未知
        for kind in [0, 1, 0xFF] {
            assert_eq!(xinput_level(BATTERY_TYPE(kind), BATTERY_LEVEL_FULL), None);
        }
    }
}
