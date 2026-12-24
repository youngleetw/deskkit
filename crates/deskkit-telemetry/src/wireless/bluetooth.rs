//! 這台電腦已知的藍牙裝置：電量、目前是否連接、記錄的服務。
//!
//! 只讀取 Windows 已有的內容，不搜尋也不連接任何裝置。藍牙位址只用來比對，不寫入記錄。

#![allow(unsafe_code)]

use std::collections::HashMap;

use deskkit_battery::PlaceId;
use deskkit_battery::airpods;
use deskkit_battery::buds::Headphones;
use deskkit_common::WirelessDeviceKind;
use windows::Win32::Devices::Bluetooth::{
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BluetoothFindDeviceClose,
    BluetoothFindFirstDevice, BluetoothFindNextDevice,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_FriendlyName, DEVPKEY_Device_ProblemCode,
    DEVPROP_TYPE_BOOLEAN, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_UINT32,
};
use windows::Win32::Foundation::DEVPROPKEY;
use windows::core::{GUID, w};

use super::names;
use super::system::{DeviceList, container_of};

/// Windows 顯示藍牙電量所用的裝置屬性（一個位元組的百分比）。
const BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104E_A319_6EE2_4701_BD47_8DDB_F425_BBE5),
    pid: 2,
};
/// 裝置目前是否連接；只有主要的裝置節點可信。
const CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x83DA_6326_97A6_4088_9453_A192_3F57_3B29),
    pid: 15,
};
/// 傳統藍牙的裝置類別（Class of Device）。
const CLASS: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x2BD6_7D8B_8BEB_48D5_87E0_6CDA_3428_040A),
    pid: 10,
};
const MAX_LINKS: u32 = 4_096;

/// 系統已知電量的藍牙裝置。
#[derive(Debug, PartialEq, Eq)]
pub(super) struct BluetoothBattery {
    pub(super) place: Option<PlaceId>,
    pub(super) name: String,
    pub(super) percent: u8,
}

/// 目前連接到這台電腦的 Apple 耳機。
#[derive(Debug, PartialEq, Eq)]
pub(super) struct AppleProduct {
    pub(super) model: u16,
    pub(super) place: Option<PlaceId>,
}

/// 一次列舉藍牙裝置所得的內容。
#[derive(Default)]
pub(super) struct BluetoothDevices {
    pub(super) batteries: Vec<BluetoothBattery>,
    pub(super) apple: Vec<AppleProduct>,
    /// 目前已配對並連接的傳統藍牙裝置
    pub(super) connected: Vec<Headphones>,
}

/// 裝置管理員中的一個藍牙節點。
#[derive(Debug, Clone, Default)]
struct Node {
    id: String,
    place: Option<PlaceId>,
    name: Option<String>,
    percent: Option<u8>,
    connected: Option<bool>,
    class: Option<u32>,
    problem: bool,
}

/// 目前連接中的一部傳統藍牙裝置。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Link {
    address: u64,
    name: String,
    class: u32,
    paired: bool,
}

/// 列舉目前存在的藍牙裝置（傳統藍牙與低功耗藍牙）。
pub(super) fn bluetooth_devices() -> BluetoothDevices {
    let nodes = nodes();
    // 沒有任何配對過的裝置時不必再查
    let links = if nodes.is_empty() {
        Vec::new()
    } else {
        connected_links()
    };
    assemble(&nodes, &links)
}

/// 這個位址的裝置此刻是否已配對並連接。
pub(super) fn is_connected(address: u64) -> bool {
    connected_links()
        .iter()
        .any(|link| link.address == address && link.paired)
}

fn nodes() -> Vec<Node> {
    let mut out = Vec::new();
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
            let mut buffer = [0; 4];
            let percent = list
                .property(&node, &BATTERY, DEVPROP_TYPE_BYTE, &mut buffer)
                .and_then(<[u8]>::first)
                .copied();
            let connected = list
                .property(&node, &CONNECTED, DEVPROP_TYPE_BOOLEAN, &mut buffer)
                .and_then(<[u8]>::first)
                .map(|value| *value != 0);
            let mut number = |key: &DEVPROPKEY| {
                list.property(&node, key, DEVPROP_TYPE_UINT32, &mut buffer)
                    .and_then(<[u8]>::first_chunk)
                    .map(|bytes| u32::from_le_bytes(*bytes))
            };
            let class = number(&CLASS);
            let problem = number(&DEVPKEY_Device_ProblemCode).is_some_and(|code| code != 0);
            out.push(Node {
                id: list
                    .instance_id(&node)
                    .unwrap_or_default()
                    .to_ascii_uppercase(),
                place: container_of(&list, &node),
                name: list
                    .text(&node, &DEVPKEY_Device_FriendlyName)
                    .or_else(|| list.text(&node, &DEVPKEY_Device_DeviceDesc)),
                percent,
                connected,
                class,
                problem,
            });
        }
    }
    out
}

/// 目前連接中的傳統藍牙裝置。只查詢系統清單，不搜尋附近的裝置。
fn connected_links() -> Vec<Link> {
    let search = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: u32::try_from(size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>()).unwrap_or(0),
        fReturnConnected: true.into(),
        ..Default::default()
    };
    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: u32::try_from(size_of::<BLUETOOTH_DEVICE_INFO>()).unwrap_or(0),
        ..Default::default()
    };
    let mut out = Vec::new();
    // SAFETY: 兩個結構的大小欄位已填寫，指標在呼叫期間有效。
    let Ok(find) = (unsafe { BluetoothFindFirstDevice(&raw const search, &raw mut info) }) else {
        return out;
    };
    for _ in 0..MAX_LINKS {
        if info.fConnected.as_bool() {
            let name: Vec<u16> = info
                .szName
                .iter()
                .copied()
                .take_while(|c| *c != 0)
                .collect();
            out.push(Link {
                // SAFETY: 位址聯集的兩種形式都是純整數，任何內容都有效。
                address: unsafe { info.Address.Anonymous.ullLong } & 0xFFFF_FFFF_FFFF,
                name: String::from_utf16_lossy(&name).trim().to_string(),
                class: info.ulClassofDevice,
                paired: info.fAuthenticated.as_bool(),
            });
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

/// 主要裝置節點（`BTHENUM\DEV_…` 或 `BTHLE\DEV_…`）的位址。
fn main_address(id: &str) -> Option<u64> {
    let rest = id
        .strip_prefix(r"BTHENUM\DEV_")
        .or_else(|| id.strip_prefix(r"BTHLE\DEV_"))?;
    address(rest)
}

/// 傳統藍牙服務節點的服務與裝置位址。
fn service_of(id: &str) -> Option<(u128, u64)> {
    let (service, rest) = id.strip_prefix(r"BTHENUM\{")?.split_once('}')?;
    let service = u128::from_str_radix(&service.replace('-', ""), 16).ok()?;
    Some((service, address(rest.rsplit('&').next()?)?))
}

fn address(text: &str) -> Option<u64> {
    let digits = text.get(..12)?;
    let address = u64::from_str_radix(digits, 16).ok()?;
    (address != 0).then_some(address)
}

/// 節點上的公司編號：`VID&` 之後是 4 位來源與 4 位公司。
fn company(id: &str) -> Option<u16> {
    let digits = id.split_once("VID&")?.1.get(..8)?;
    let (source, company) = digits.split_at(4);
    matches!(source, "0001" | "0002")
        .then(|| u16::from_str_radix(company, 16).ok())
        .flatten()
}

/// 主要類別為音訊。
const fn is_audio(class: u32) -> bool {
    class >> 8 & 0x1F == 4
}

/// 沒有容器時以位址代替，讓同一個位址的節點歸在一起。
fn place_from(address: u64) -> PlaceId {
    let mut place = *b"BT-ADDR-\0\0\0\0\0\0\0\0";
    place[8..].copy_from_slice(&address.to_be_bytes());
    place
}

/// 每個節點屬於哪一部裝置：以位址或容器相連，不以名稱判斷。
struct Places {
    by_address: HashMap<u64, PlaceId>,
    alias: HashMap<PlaceId, PlaceId>,
}

impl Places {
    fn new(nodes: &[Node]) -> Self {
        let mut places = Self {
            by_address: HashMap::new(),
            alias: HashMap::new(),
        };
        let own = |node: &Node| {
            main_address(&node.id).or_else(|| service_of(&node.id).map(|(_, address)| address))
        };
        for node in nodes {
            if let (Some(address), Some(place)) = (own(node), node.place) {
                let first = *places.by_address.entry(address).or_insert(place);
                if first != place {
                    places.alias.insert(place, first);
                }
            }
        }
        places
    }

    fn at(&self, address: u64) -> PlaceId {
        self.by_address
            .get(&address)
            .copied()
            .unwrap_or_else(|| place_from(address))
    }

    fn of(&self, node: &Node) -> Option<PlaceId> {
        let address =
            main_address(&node.id).or_else(|| service_of(&node.id).map(|(_, address)| address));
        address.map(|address| self.at(address)).or_else(|| {
            node.place
                .map(|place| self.alias.get(&place).copied().unwrap_or(place))
        })
    }
}

fn assemble(nodes: &[Node], links: &[Link]) -> BluetoothDevices {
    let places = Places::new(nodes);
    // 每部裝置的主要名稱，以及音訊裝置是否連接
    let mut names: HashMap<PlaceId, &str> = HashMap::new();
    let mut linked: HashMap<PlaceId, bool> = HashMap::new();
    let mut audio: Vec<PlaceId> = Vec::new();
    for node in nodes.iter().filter(|n| main_address(&n.id).is_some()) {
        let Some(place) = places.of(node) else {
            continue;
        };
        if let Some(name) = &node.name {
            names.entry(place).or_insert(name);
        }
        if let Some(connected) = node.connected {
            *linked.entry(place).or_default() |= connected;
        }
        if node.class.is_some_and(is_audio) {
            audio.push(place);
        }
    }
    for link in links {
        linked.insert(places.at(link.address), true);
    }

    let mut found = BluetoothDevices::default();
    let mut apple: Vec<(u16, u64)> = Vec::new();
    for node in nodes {
        if let Some((model, address)) = airpods::paired_product(&node.id) {
            if apple.iter().all(|(_, known)| *known != address) {
                apple.push((model, address));
            }
        }
        // 0 表示從來沒有收到，不是沒電
        let Some(percent) = node.percent.filter(|p| (1..=100).contains(p)) else {
            continue;
        };
        let place = places.of(node);
        // 耳機斷線後系統仍留著最後的數值
        let left = place.is_some_and(|p| audio.contains(&p) && linked.get(&p) == Some(&false));
        if node.problem || left {
            continue;
        }
        let name = place
            .and_then(|p| names.get(&p).copied())
            .or(node.name.as_deref())
            .unwrap_or("藍牙裝置");
        found.batteries.push(BluetoothBattery {
            place,
            name: name.to_string(),
            percent,
        });
    }
    found.apple = apple
        .into_iter()
        .filter(|(model, address)| {
            airpods::model_name(*model).is_some() && links.iter().any(|l| l.address == *address)
        })
        .map(|(model, address)| AppleProduct {
            model,
            place: Some(places.at(address)),
        })
        .collect();
    found.connected = links
        .iter()
        .filter(|link| link.paired)
        .map(|link| headphones(link, nodes, places.at(link.address), &names))
        .collect();
    found
}

/// 一部已連接裝置的服務與公司編號，都來自 Windows 配對時的記錄。
fn headphones(
    link: &Link,
    nodes: &[Node],
    place: PlaceId,
    names: &HashMap<PlaceId, &str>,
) -> Headphones {
    let name = names
        .get(&place)
        .copied()
        .filter(|_| link.name.is_empty())
        .unwrap_or(&link.name);
    let kind = match names::classify_device_kind(name) {
        WirelessDeviceKind::Other if is_audio(link.class) => WirelessDeviceKind::Headset,
        kind => kind,
    };
    let mut out = Headphones {
        address: link.address,
        place: Some(place),
        name: name.to_string(),
        kind,
        ..Headphones::default()
    };
    for node in nodes {
        let Some((service, address)) = service_of(&node.id) else {
            continue;
        };
        if address == link.address {
            out.services.push(service);
            out.companies.extend(company(&node.id));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    const ADDRESS: u64 = 0xA1B2_C3D4_E5F6;
    const MAIN: &str = r"BTHENUM\DEV_A1B2C3D4E5F6\7&1A2B&0&BLUETOOTHDEVICE_A1B2C3D4E5F6";
    const HANDS_FREE: &str = r"BTHENUM\{0000111E-0000-1000-8000-00805F9B34FB}_VID&0002054C_PID&0D58\7&1A2B&0&A1B2C3D4E5F6_C00000000";
    const AUDIO: u32 = 0x0024_0404;

    fn node(id: &str, place: u8) -> Node {
        Node {
            id: id.to_string(),
            place: (place != 0).then_some([place; 16]),
            ..Node::default()
        }
    }

    fn main_node(place: u8, connected: bool) -> Node {
        Node {
            name: Some("WH-1000XM4".to_string()),
            connected: Some(connected),
            class: Some(AUDIO),
            ..node(MAIN, place)
        }
    }

    fn battery(id: &str, place: u8, percent: u8) -> Node {
        Node {
            name: Some("WH-1000XM4 免持聽筒 AG".to_string()),
            percent: Some(percent),
            ..node(id, place)
        }
    }

    fn link() -> Link {
        Link {
            address: ADDRESS,
            name: "WH-1000XM4".to_string(),
            class: AUDIO,
            paired: true,
        }
    }

    #[test]
    fn the_level_carries_the_name_of_the_device() {
        let nodes = [battery(HANDS_FREE, 1, 70), main_node(1, true)];
        let found = assemble(&nodes, &[link()]);
        assert_eq!(
            found.batteries,
            [BluetoothBattery {
                place: Some([1; 16]),
                name: "WH-1000XM4".to_string(),
                percent: 70
            }]
        );
        let device = &found.connected[0];
        assert_eq!(device.place, Some([1; 16]));
        assert_eq!(device.services, [0x0000_111E_0000_1000_8000_0080_5F9B_34FB]);
        assert_eq!(device.companies, [0x054C]);
        assert_eq!(device.kind, WirelessDeviceKind::Headset);
    }

    #[test]
    fn stale_zero_and_broken_levels_are_not_shown() {
        let level = |battery: Node, connected, links: &[Link]| {
            assemble(&[battery, main_node(1, connected)], links)
                .batteries
                .len()
        };
        assert_eq!(level(battery(HANDS_FREE, 1, 70), false, &[]), 0, "已斷線");
        assert_eq!(level(battery(HANDS_FREE, 1, 70), false, &[link()]), 1);
        assert_eq!(level(battery(HANDS_FREE, 1, 0), true, &[link()]), 0);
        assert_eq!(level(battery(HANDS_FREE, 1, 101), true, &[link()]), 0);
        let broken = Node {
            problem: true,
            ..battery(HANDS_FREE, 1, 70)
        };
        assert_eq!(level(broken, true, &[link()]), 0);
        // 不是音訊裝置的滑鼠睡著時維持原來的做法
        let mut mouse = main_node(1, false);
        mouse.class = Some(0x0580);
        let nodes = [battery(HANDS_FREE, 1, 70), mouse];
        assert_eq!(assemble(&nodes, &[]).batteries.len(), 1);
    }

    #[test]
    fn one_address_is_one_place() {
        // 低功耗藍牙那一側使用相同位址，但有自己的容器
        let le = Node {
            percent: Some(60),
            ..node(r"BTHLE\DEV_A1B2C3D4E5F6\8&1", 2)
        };
        let service = battery(
            r"BTHLEDEVICE\{0000180F-0000-1000-8000-00805F9B34FB}\9&1",
            2,
            61,
        );
        let nodes = [main_node(1, true), le, service];
        let found = assemble(&nodes, &[link()]);
        assert!(found.batteries.iter().all(|b| b.place == Some([1; 16])));
        assert_eq!(found.batteries.len(), 2);
        // 沒有容器時由位址產生，兩邊一致
        let nodes = [main_node(0, true), battery(HANDS_FREE, 0, 50)];
        let found = assemble(&nodes, &[link()]);
        assert_eq!(found.batteries[0].place, Some(place_from(ADDRESS)));
        assert_eq!(found.connected[0].place, Some(place_from(ADDRESS)));
    }

    #[test]
    fn only_paired_and_connected_devices_may_be_asked() {
        let nodes = [main_node(1, true), node(HANDS_FREE, 1)];
        assert_eq!(assemble(&nodes, &[]).connected.len(), 0);
        let stranger = Link {
            paired: false,
            ..link()
        };
        assert_eq!(assemble(&nodes, &[stranger]).connected.len(), 0);
        assert_eq!(assemble(&nodes, &[link()]).connected.len(), 1);
    }

    #[test]
    fn apple_products_need_a_connection() {
        let id = HANDS_FREE.replace("0002054C_PID&0D58", "0001004C_PID&2014");
        let nodes = [node(&id, 3)];
        assert_eq!(assemble(&nodes, &[]).apple.len(), 0);
        assert_eq!(
            assemble(&nodes, &[link()]).apple,
            [AppleProduct {
                model: 0x2014,
                place: Some([3; 16])
            }]
        );
    }

    /// 只列舉這台電腦已知的藍牙裝置，不掃描也不連接。
    #[test]
    fn listing_system_batteries_is_quick() {
        let start = Instant::now();
        let found = bluetooth_devices();
        assert!(
            found
                .batteries
                .iter()
                .all(|b| (1..=100).contains(&b.percent))
        );
        println!("藍牙屬性：{:?}", start.elapsed());
        assert!(start.elapsed().as_secs() < 10);
    }
}
