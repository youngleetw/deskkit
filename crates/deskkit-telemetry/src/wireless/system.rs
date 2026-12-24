//! 作業系統已經知道的電量：藍牙屬性與 `XInput`，以及 Apple 耳機的藍牙廣播（只接收）。
//!
//! 藍牙位址只在同一輪內用來比對，不寫入記錄、不保存，也不離開這個模組。

#![allow(unsafe_code)]

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use deskkit_battery::PlaceId;
use deskkit_battery::airpods::{self, Heard};
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEManufacturerData, BluetoothLEScanningMode,
};
use windows::Foundation::TypedEventHandler;
use windows::Win32::Devices::Bluetooth::{
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BluetoothFindDeviceClose,
    BluetoothFindFirstDevice, BluetoothFindNextDevice,
};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW,
    SetupDiGetDevicePropertyW,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_ContainerId, DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_FriendlyName,
    DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID, DEVPROP_TYPE_STRING, DEVPROPTYPE,
};
use windows::Win32::Foundation::DEVPROPKEY;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::Input::XboxController::{
    BATTERY_DEVTYPE_GAMEPAD, BATTERY_LEVEL, BATTERY_LEVEL_EMPTY, BATTERY_LEVEL_FULL,
    BATTERY_LEVEL_LOW, BATTERY_LEVEL_MEDIUM, BATTERY_TYPE, BATTERY_TYPE_ALKALINE,
    BATTERY_TYPE_NIMH, XINPUT_BATTERY_INFORMATION, XInputGetBatteryInformation,
};
use windows::core::{GUID, PCWSTR, w};

use super::Cancel;

/// Windows 顯示藍牙電量所用的裝置屬性（一個位元組的百分比）。
const BLUETOOTH_BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104E_A319_6EE2_4701_BD47_8DDB_F425_BBE5),
    pid: 2,
};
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
    fn present(enumerator: PCWSTR) -> Option<Self> {
        // SAFETY: `enumerator` 為靜態字串；清單交由 RAII 釋放。
        let list = unsafe {
            SetupDiGetClassDevsW(None, enumerator, None, DIGCF_ALLCLASSES | DIGCF_PRESENT)
        };
        list.ok().and_then(Self::new)
    }

    fn nodes(&self) -> impl Iterator<Item = SP_DEVINFO_DATA> + '_ {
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
    fn property<'b>(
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

    fn text(&self, node: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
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

    fn instance_id(&self, node: &SP_DEVINFO_DATA) -> Option<String> {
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

/// 系統已知電量的藍牙裝置。
pub(super) struct BluetoothBattery {
    pub(super) place: Option<PlaceId>,
    pub(super) name: String,
    pub(super) percent: u8,
}

/// 目前連接到這台電腦的 Apple 耳機。
pub(super) struct AppleProduct {
    pub(super) model: u16,
    pub(super) place: Option<PlaceId>,
}

/// 一次列舉藍牙裝置所得的內容。
#[derive(Default)]
pub(super) struct BluetoothDevices {
    pub(super) batteries: Vec<BluetoothBattery>,
    pub(super) apple: Vec<AppleProduct>,
}

/// 列舉目前存在的藍牙裝置（傳統藍牙與低功耗藍牙），只讀取系統已有的屬性。
pub(super) fn bluetooth_devices() -> BluetoothDevices {
    let mut found = BluetoothDevices::default();
    let mut paired: Vec<(u16, u64, Option<PlaceId>)> = Vec::new();
    for enumerator in [
        w!("BTHENUM"),
        w!("BTHLE"),
        w!("BTHLEDEVICE"),
        w!("BTHHFENUM"),
    ] {
        let Some(list) = DeviceList::present(enumerator) else {
            continue;
        };
        for node in list.nodes() {
            if let Some((model, address)) = list
                .instance_id(&node)
                .and_then(|id| airpods::paired_product(&id))
            {
                if paired.iter().all(|(_, known, _)| *known != address) {
                    paired.push((model, address, container_of(&list, &node)));
                }
            }
            let mut level = [0; 4];
            let percent = list
                .property(&node, &BLUETOOTH_BATTERY, DEVPROP_TYPE_BYTE, &mut level)
                .and_then(<[u8]>::first)
                .copied()
                .filter(|percent| *percent <= 100);
            if let Some(percent) = percent {
                let name = list
                    .text(&node, &DEVPKEY_Device_FriendlyName)
                    .or_else(|| list.text(&node, &DEVPKEY_Device_DeviceDesc))
                    .unwrap_or_else(|| "藍牙裝置".to_string());
                found.batteries.push(BluetoothBattery {
                    place: container_of(&list, &node),
                    name,
                    percent,
                });
            }
        }
    }
    paired.retain(|(model, _, _)| airpods::model_name(*model).is_some());
    if !paired.is_empty() {
        let connected = connected_addresses();
        found.apple = paired
            .into_iter()
            .filter(|(_, address, _)| connected.contains(address))
            .map(|(model, _, place)| AppleProduct { model, place })
            .collect();
    }
    found
}

/// 目前連接中的傳統藍牙裝置位址。只查詢系統清單，不搜尋附近的裝置。
fn connected_addresses() -> HashSet<u64> {
    let search = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: u32::try_from(size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>()).unwrap_or(0),
        fReturnConnected: true.into(),
        ..Default::default()
    };
    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: u32::try_from(size_of::<BLUETOOTH_DEVICE_INFO>()).unwrap_or(0),
        ..Default::default()
    };
    let mut out = HashSet::new();
    // SAFETY: 兩個結構的大小欄位已填寫，指標在呼叫期間有效。
    let Ok(find) = (unsafe { BluetoothFindFirstDevice(&raw const search, &raw mut info) }) else {
        return out;
    };
    for _ in 0..MAX_NODES {
        if info.fConnected.as_bool() {
            // SAFETY: 位址聯集的兩種形式都是純整數，任何內容都有效。
            out.insert(unsafe { info.Address.Anonymous.ullLong } & 0xFFFF_FFFF_FFFF);
        }
        // SAFETY: `find` 有效，`info.dwSize` 維持不變。
        if unsafe { BluetoothFindNextDevice(find, &raw mut info) }.is_err() {
            break;
        }
    }
    // SAFETY: 關閉由 `BluetoothFindFirstDevice` 取得的搜尋。
    unsafe {
        let _ = BluetoothFindDeviceClose(find);
    }
    out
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

/// 收聽 Apple 的廣播一小段時間。被動掃描，不送出任何東西；沒有藍牙或收不到時為空。
pub(super) fn listen_for_apple(clock: Instant, window_ms: u32, cancel: &Cancel) -> Vec<Heard> {
    const MAX_HEARD: usize = 512;
    let heard: Arc<Mutex<Vec<Heard>>> = Arc::default();
    let sink = Arc::clone(&heard);
    let listen = || -> windows::core::Result<()> {
        let watcher = BluetoothLEAdvertisementWatcher::new()?;
        watcher.SetScanningMode(BluetoothLEScanningMode::Passive)?;
        watcher
            .AdvertisementFilter()?
            .Advertisement()?
            .ManufacturerData()?
            .Append(&{
                let data = BluetoothLEManufacturerData::new()?;
                data.SetCompanyId(airpods::APPLE)?;
                data
            })?;
        let handler = TypedEventHandler::<
            BluetoothLEAdvertisementWatcher,
            BluetoothLEAdvertisementReceivedEventArgs,
        >::new(move |_, args| {
            let Some(args) = args.as_ref() else {
                return Ok(());
            };
            let (sender, strength_dbm) = (args.BluetoothAddress()?, args.RawSignalStrengthInDBm()?);
            for data in args.Advertisement()?.ManufacturerData()? {
                if data.CompanyId()? != airpods::APPLE {
                    continue;
                }
                let content = data.Data()?;
                let reader = windows::Storage::Streams::DataReader::FromBuffer(&content)?;
                let mut payload = vec![0; usize::try_from(content.Length()?).unwrap_or(0)];
                reader.ReadBytes(&mut payload)?;
                if let Ok(mut list) = sink.lock() {
                    if list.len() < MAX_HEARD {
                        list.push(Heard {
                            sender,
                            strength_dbm,
                            at_ms: u64::try_from(clock.elapsed().as_millis()).unwrap_or(0),
                            payload,
                        });
                    }
                }
            }
            Ok(())
        });
        let token = watcher.Received(&handler)?;
        let started = watcher.Start();
        if started.is_ok() {
            cancel.wait(window_ms);
            let _ = watcher.Stop();
        }
        let _ = watcher.RemoveReceived(token);
        started
    };
    // 沒有藍牙硬體或藍牙關閉時會失敗，等同沒有收到
    let _ = listen();
    heard
        .lock()
        .map(|mut list| std::mem::take(&mut *list))
        .unwrap_or_default()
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

    /// 只列舉這台電腦已知的藍牙裝置，不掃描。
    #[test]
    fn listing_system_batteries_is_quick() {
        let start = Instant::now();
        let found = bluetooth_devices();
        assert!(found.batteries.iter().all(|b| b.percent <= 100));
        println!("藍牙屬性：{:?}", start.elapsed());
        assert!(start.elapsed().as_secs() < 10);
    }
}
