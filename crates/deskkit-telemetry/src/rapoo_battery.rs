//! 2.4GHz 雷柏（Rapoo）廠商自訂 HID 電量偵測模組。
//!
//! 雷柏 VT 系列滑鼠透過 2.4GHz 接收器被動週期性推送電量狀態報告（FF00:0002 集合），
//! 或以 7 位元組舊版 `BB B0` 格式推送；本模組以持久化 overlapped 控制代碼跨採集週期
//! drain 緩衝報告，無需任何手動命令。VT3SE（24AE:189F）則以主動查詢
//! （`SetFeature` FF02:0001 觸發 + 讀取 FF01:0001 回應 `06 56 PP`）取得電量。
//!
//! 協定來源（與參考實作 krisgfx9/Wireless-Device-Battery-Monitor 之
//! `src/drivers/rapoo.cpp` / `rapoo_protocol.h` 位元組級對應）：
//! 1. Rapoo Hub（hub.rapoo.cn）`VT_nrf54L` 輸入報告解碼器（13/16/19 位元組報告 07）。
//! 2. PyFlat/Device-Battery-Info（RapooProtocol.cs）之舊版 7 位元組 `BB B0` 格式。
//! 3. VT1 Pro Max issue #136 `USBPcap` 封包、VT3 Pro Max issue #2258、VT3 Max Gen 2 13 位元組 issue #1396。
//! 4. VT3SE 主動查詢：`SetFeature` FF02:0001 觸發後讀取 FF01:0001 之 `06 56 PP` 回應。
//!
//! 偵測結果以 `<型號> (<連線>)` 名稱呈現，協定標記為 `"2.4GHz vendor HID"`；
//! 滑鼠休眠停止回報後，最後讀數於 [`GRACE_PERIOD`] 內持續顯示（對應參考實作之 grace 機制）。

#![allow(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use deskkit_common::{WirelessDeviceBattery, WirelessDeviceKind};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile,
};
use windows::Win32::System::IO::{CancelIo, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows::core::{GUID, PCWSTR, s, w};

use crate::wireless_battery::{
    DevInfoGuard, DynamicLibrary, FarProcFn, HIDP_STATUS_SUCCESS, HidDFreePreparsedDataFn,
    HidDGetAttributesFn, HidDGetHidGuidFn, HidDGetPreparsedDataFn, HidDGetProductStringFn,
    HidPGetCapsFn, HidPreparsedGuard, HiddAttributes, HidpCaps, MAX_ENUM_HID_INTERFACES,
    WinHandleGuard, decode_utf16_z, open_hid_metadata_handle,
};

/// 雷柏供應商 ID（USB VID）。
const VID_RAPOO: u16 = 0x24AE;
/// 電量狀態報告的供應商自訂使用頁（FF00）。
const USAGE_PAGE_VENDOR: u16 = 0xFF00;
/// 供應商頁內的電量狀態報告使用值（0002）。
const USAGE_VENDOR_BATTERY: u16 = 0x0002;
/// VT3SE 輸入報告使用頁（FF01）。
const USAGE_PAGE_VT3SE_INPUT: u16 = 0xFF01;
/// VT3SE 觸發 feature 使用頁（FF02）。
const USAGE_PAGE_VT3SE_TRIGGER: u16 = 0xFF02;
/// VT3SE 輸入/觸發集合的使用值（0001）。
const USAGE_VT3SE: u16 = 0x0001;
/// 本模組偵測路徑的協定標記。
const PROTOCOL_RAAPOO: &str = "2.4GHz vendor HID";
/// 寬限期：滑鼠休眠停止回報後，最後讀數在此期間內持續顯示。
const GRACE_PERIOD: Duration = Duration::from_secs(1800);
/// 單次 overlapped 讀取的有界等待（毫秒）。
const READ_WAIT_MS: u32 = 20;
/// 每個裝置每週期最多 drain 的報告數。
const MAX_DRAIN_REPORTS: usize = 64;
/// VT3SE 主動查詢的總等待預算（毫秒）。
const VT3SE_QUERY_BUDGET_MS: u32 = 1000;
/// VT3SE 產品 ID（24AE:189F "Rapoo Gaming Device"）。
const PID_VT3SE: u16 = 0x189F;
/// VT3SE 觸發 feature 報告內容（FF02:0001，9 位元組；7E = FF - (80 + 01)）。
const VT3SE_FEATURE_REPORT: [u8; 9] = [0x00, 0x80, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7E];

/// `HidD_SetFeature`（C 簽章 `BOOLEAN HidD_SetFeature(HANDLE, PUCHAR, ULONG)`）。
type HidDSetFeatureFn = unsafe extern "system" fn(HANDLE, *const c_void, u32) -> u8;
/// `HidD_FlushQueue`（C 簽章 `BOOLEAN HidD_FlushQueue(HANDLE)`）。
type HidDFlushQueueFn = unsafe extern "system" fn(HANDLE) -> u8;

/// 雷柏狀態報告中攜帶的連線類型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RapooConnection {
    /// 2.4GHz 接收器
    Receiver,
    /// 藍牙
    Bluetooth,
    /// USB 有線
    Cable,
    /// 未報告連線（舊版韌體）
    Unknown,
}

/// 訊框解碼profile（依輸入報告長度選擇）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RapooProfile {
    /// Rapoo Hub `VT_nrf54L` 13/16/19 位元組報告 07 訊框
    Nordic54L,
    /// `PyFlat` 舊版 7 位元組 `BB B0` 訊框
    LegacyVT3Pro,
}

/// 連線通道（顯示名稱附註與跨週期合併規則使用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RapooVia {
    /// 2.4GHz 接收器
    Receiver,
    /// 藍牙
    Bluetooth,
    /// USB 有線
    UsbCable,
}

impl RapooVia {
    /// 顯示名稱括號內的連線附註。
    fn label(self) -> &'static str {
        match self {
            RapooVia::Receiver => "2.4GHz",
            RapooVia::Bluetooth => "Bluetooth",
            RapooVia::UsbCable => "USB cable",
        }
    }
}

/// 單個雷柏狀態訊框的解碼結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RapooFrame {
    /// 電量百分比；`None` 表示裝置回報「充電中但電量未知」
    pub percent: Option<u8>,
    /// 是否充電中
    pub charging: bool,
    /// 連線類型
    pub connection: RapooConnection,
    /// 訊框攜帶的滑鼠端 PID（0 = 未攜帶）
    pub mouse_pid: u16,
}

/// 解碼雷柏狀態訊框；無效訊框回傳 `None`。
///
/// 對應參考實作 `Rapoo::DecodeBattery`：Nordic 54L profile（報告 ID 0x07，
/// 連線 = byte 1 低位元、充電狀態 = byte 7、電量 = byte 8、可選滑鼠 PID =
/// bytes 13..14）與 Legacy VT3 Pro profile（7 位元組 `BB B0`，狀態 = byte 5、
/// 電量 = byte 6；充電中 0x7F 表示電量未知）。
pub(crate) fn decode_rapoo_frame(data: &[u8], profile: RapooProfile) -> Option<RapooFrame> {
    match profile {
        RapooProfile::Nordic54L => decode_nordic54l(data),
        RapooProfile::LegacyVT3Pro => decode_legacy_vt3pro(data),
    }
}

/// 解碼 VT3SE `06 56 PP` 回應訊框；回傳電量百分比。
fn decode_vt3se_frame(data: &[u8]) -> Option<u8> {
    if data.len() >= 3 && data[0] == 0x06 && data[1] == 0x56 && data[2] <= 100 {
        Some(data[2])
    } else {
        None
    }
}

fn decode_nordic54l(data: &[u8]) -> Option<RapooFrame> {
    if data.len() < 9 || data[0] != 0x07 {
        return None;
    }
    let connection = match data[1] & 0x0F {
        0 => RapooConnection::Receiver,
        1 => RapooConnection::Bluetooth,
        2 => RapooConnection::Cable,
        _ => return None,
    };
    let charging = match data[7] {
        1 | 2 => data[7] == 2,
        _ => return None,
    };
    let percent = data[8];
    if percent > 100 {
        return None;
    }
    let mouse_pid = if data.len() >= 15 {
        u16::from(data[13]) | (u16::from(data[14]) << 8)
    } else {
        0
    };
    Some(RapooFrame {
        percent: Some(percent),
        charging,
        connection,
        mouse_pid,
    })
}

fn decode_legacy_vt3pro(data: &[u8]) -> Option<RapooFrame> {
    if data.len() < 7 || data[0] != 0xBB || data[1] != 0xB0 {
        return None;
    }
    let charging = match data[5] {
        1 | 2 => data[5] == 2,
        _ => return None,
    };
    let percent = data[6];
    if percent > 100 && !(charging && percent == 0x7F) {
        return None;
    }
    Some(RapooFrame {
        percent: if percent <= 100 { Some(percent) } else { None },
        charging,
        connection: RapooConnection::Unknown,
        mouse_pid: 0,
    })
}

/// 已知雷柏型號條目（有線端 PID、接收器端 PID、官方名稱）。
struct RapooModel {
    /// 有線（USB）連線時列舉出的 PID
    cable: u16,
    /// 2.4GHz 接收器連線時列舉出的 PID
    receiver: u16,
    /// 官方型號名稱
    name: &'static str,
}

/// 型號表（與參考實作 `kModels` 一致）。
const RAAPOO_MODELS: [RapooModel; 19] = [
    RapooModel {
        cable: 0x4610,
        receiver: 0x1410,
        name: "Rapoo VT0",
    },
    RapooModel {
        cable: 0x4620,
        receiver: 0x1420,
        name: "Rapoo VT0 Max",
    },
    RapooModel {
        cable: 0x4615,
        receiver: 0x1415,
        name: "Rapoo VT1",
    },
    RapooModel {
        cable: 0x4644,
        receiver: 0x1444,
        name: "Rapoo VT1 Max",
    },
    RapooModel {
        cable: 0x4622,
        receiver: 0x1422,
        name: "Rapoo VT2",
    },
    RapooModel {
        cable: 0x4623,
        receiver: 0x1423,
        name: "Rapoo VT2 Max",
    },
    RapooModel {
        cable: 0x4612,
        receiver: 0x1412,
        name: "Rapoo VT3",
    },
    RapooModel {
        cable: 0x4617,
        receiver: 0x1417,
        name: "Rapoo VT3 Max (Gen 2)",
    },
    RapooModel {
        cable: 0x4B06,
        receiver: 0x1B06,
        name: "Rapoo VT3 Max V2",
    },
    RapooModel {
        cable: 0x4611,
        receiver: 0x1411,
        name: "Rapoo VT3S",
    },
    RapooModel {
        cable: 0x4621,
        receiver: 0x1421,
        name: "Rapoo VT3S Max",
    },
    RapooModel {
        cable: 0x4613,
        receiver: 0x1413,
        name: "Rapoo VT7",
    },
    RapooModel {
        cable: 0x4616,
        receiver: 0x1416,
        name: "Rapoo VT7 Max",
    },
    RapooModel {
        cable: 0x4614,
        receiver: 0x1414,
        name: "Rapoo VT9 (Gen 2)",
    },
    RapooModel {
        cable: 0x4618,
        receiver: 0x1418,
        name: "Rapoo VT9 Max",
    },
    RapooModel {
        cable: 0x4415,
        receiver: 0x1215,
        name: "Rapoo VT3 Pro",
    },
    RapooModel {
        cable: 0x4433,
        receiver: 0x1233,
        name: "Rapoo VT1 Pro Max",
    },
    RapooModel {
        cable: 0x185A,
        receiver: 0x185A,
        name: "Rapoo VT9 PRO",
    },
    RapooModel {
        cable: 0x1200,
        receiver: 0x1200,
        name: "Rapoo VT9 Air",
    },
];

/// 依 PID（有線或接收器端）尋找已知型號。
fn find_rapoo_model(pid: u16) -> Option<&'static RapooModel> {
    RAAPOO_MODELS
        .iter()
        .find(|model| pid == model.cable || pid == model.receiver)
}

/// 是否為舊版 VT3 Pro 韌體（7 位元組 `BB B0` 格式）。
pub(crate) fn is_legacy_vt3pro(pid: u16) -> bool {
    matches!(
        pid,
        0x1215 | 0x4415 | 0x1233 | 0x4433 | 0x1244 | 0x185A | 0x1200
    )
}

/// 解譯身分鍵（對應參考實作：型號優先，其次訊框滑鼠 PID，最後列舉 PID）。
fn resolve_rapoo_identity(model: Option<&RapooModel>, mouse_pid: u16, product_id: u16) -> u16 {
    if let Some(model) = model {
        if model.cable != 0 {
            model.cable
        } else {
            model.receiver
        }
    } else if mouse_pid != 0 {
        mouse_pid
    } else {
        product_id
    }
}

/// 解譯連線通道（對應參考實作：有線連線、或舊版訊框 + 列舉 PID 為型號有線端 → USB 有線）。
fn resolve_rapoo_via(
    connection: RapooConnection,
    model: Option<&RapooModel>,
    product_id: u16,
) -> RapooVia {
    if connection == RapooConnection::Cable
        || (connection == RapooConnection::Unknown
            && model.is_some_and(|model| product_id == model.cable))
    {
        RapooVia::UsbCable
    } else if connection == RapooConnection::Bluetooth {
        RapooVia::Bluetooth
    } else {
        RapooVia::Receiver
    }
}

/// 解譯基礎名稱（型號名稱 → 產品字串；1244 與通用名稱特殊處理，順序對應參考實作）。
fn resolve_rapoo_base_name(
    product_id: u16,
    model: Option<&RapooModel>,
    product_string: &str,
) -> String {
    // 1244 接收器無已知有線端 PID，以其自身 PID 區分辨識並使用官方名稱。
    if product_id == 0x1244 {
        return "Rapoo VT3 Pro Max".to_string();
    }
    let base = model.map_or(product_string, |model| model.name);
    if base.is_empty() || base == "Rapoo Gaming Device" {
        "Rapoo wireless mouse".to_string()
    } else {
        base.to_string()
    }
}

/// 同週期內同一身分鍵的候選讀數合併狀態。
#[derive(Debug, Clone)]
pub(crate) struct RapooCandidate {
    /// `rapoo:<PID>` 身分鍵
    pub key: String,
    /// 顯示名稱（含連線附註）
    pub name: String,
    /// 電量百分比（`None` = 裝置回報未知）
    pub percent: Option<u8>,
    /// 是否充電中
    pub charging: bool,
    /// 連線通道
    pub via: RapooVia,
    /// 列舉出的產品 PID（VT3SE 認領檢查用）
    pub product_id: u16,
}

/// 以參考實作規則將新候選併入合併表：
/// - USB 有線候選 → 整體取代既有項目，但新電量未知時繼承舊電量；
/// - 其他候選 → 僅在舊電量未知時填入電量（保留原連線與充電狀態）。
pub(crate) fn merge_rapoo_candidate(
    merged: &mut HashMap<String, RapooCandidate>,
    candidate: RapooCandidate,
    claimed: &mut HashSet<u16>,
) {
    claimed.insert(candidate.product_id);
    let key = candidate.key.clone();
    let Some(existing) = merged.get_mut(&key) else {
        merged.insert(key, candidate);
        return;
    };
    if candidate.via == RapooVia::UsbCable {
        let old_percent = existing.percent;
        *existing = candidate;
        if existing.percent.is_none() {
            existing.percent = old_percent;
        }
    } else if existing.percent.is_none() && candidate.percent.is_some() {
        existing.percent = candidate.percent;
    }
}

/// 由解碼訊框組出候選讀數（身分鍵、連線通道、名稱一次解析完成）。
fn build_rapoo_candidate(slot: &RapooSlot, frame: RapooFrame) -> RapooCandidate {
    let frame_mouse_pid = frame.mouse_pid;
    let product_id = slot.product_id;
    let model = find_rapoo_model(if frame_mouse_pid != 0 {
        frame_mouse_pid
    } else {
        product_id
    });
    let identity = resolve_rapoo_identity(model, frame_mouse_pid, product_id);
    let via = resolve_rapoo_via(frame.connection, model, product_id);
    let base = resolve_rapoo_base_name(product_id, model, &slot.product_name);
    RapooCandidate {
        key: format!("rapoo:{identity:04X}"),
        name: format!("{base} ({})", via.label()),
        percent: frame.percent,
        charging: frame.charging,
        via,
        product_id,
    }
}

/// 單一雷柏電量報告介面的持久開啟狀態。
struct RapooSlot {
    /// overlapped 模式讀取控制代碼（R|W）
    read_handle: HANDLE,
    /// 此控制代碼專用的 manual-reset 完成事件
    event: HANDLE,
    /// 輸入報告長度（含報告 ID 位元組）
    in_len: usize,
    /// 訊框解碼profile
    profile: RapooProfile,
    /// 列舉出的產品 PID
    product_id: u16,
    /// 產品字串（備用命名）
    product_name: String,
}

impl Drop for RapooSlot {
    fn drop(&mut self) {
        if !self.read_handle.is_invalid() {
            // SAFETY: 關閉 `CreateFileW` 建立的控制代碼。
            unsafe {
                let _ = CloseHandle(self.read_handle);
            }
            self.read_handle = HANDLE::default();
        }
        if !self.event.is_invalid() {
            // SAFETY: 關閉 `CreateEventW` 建立的事件。
            unsafe {
                let _ = CloseHandle(self.event);
            }
            self.event = HANDLE::default();
        }
    }
}

// SAFETY: `RapooSlot` 的 `HANDLE` 欄位僅於持有全域 `RAAPOO_STATE` 鎖時存取，
// 互斥鎖的獨佔保證使裸指標跨執行緒安全。
unsafe impl Send for RapooSlot {}

// SAFETY: 同 `Send` 之理由——所有欄位存取皆由全域鎖序列化。
unsafe impl Sync for RapooSlot {}

/// 一個雷柏電量集合的列舉結果（每個產品僅取第一個符合的集合）。
struct RapooSlotSpec {
    /// 裝置介面路徑
    path: String,
    /// 產品 PID
    product_id: u16,
    /// 輸入報告長度（含報告 ID 位元組）
    in_len: usize,
    /// 訊框解碼profile
    profile: RapooProfile,
    /// 產品字串（備用命名）
    product_name: String,
}

/// 寬限期快取條目：某身分鍵的最後一次成功解碼讀數。
struct CachedRapooReading {
    /// 直接重新發送的裝置條目
    device: WirelessDeviceBattery,
    /// 最後成功解碼時間
    decoded_at: Instant,
}

/// 全域跨週期收集器狀態（Survives 休眠/Resume 與週期切換）。
struct RapooState {
    /// 持久裝置控制代碼，以裝置介面路徑為鍵
    slots: HashMap<String, RapooSlot>,
    /// 寬限期快取，以 `rapoo:<PID>` 身分鍵為鍵
    cache: HashMap<String, CachedRapooReading>,
}

static RAAPOO_STATE: LazyLock<Mutex<RapooState>> = LazyLock::new(|| {
    Mutex::new(RapooState {
        slots: HashMap::new(),
        cache: HashMap::new(),
    })
});

fn lock_rapoo_state() -> MutexGuard<'static, RapooState> {
    // 狀態中毒回復：其他收集器 panic 不應卡死本模組。
    RAAPOO_STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// 以指定存取權限開啟雷柏裝置介面（overlapped 模式，可與其它讀取器共享）。
fn open_rapoo_handle(path: &str, access: u32) -> Option<HANDLE> {
    let path_w: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `path_w` 為 NUL 結尾寬字串且生命週期涵蓋呼叫；`access` 為合法存取權限遮罩。
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path_w.as_ptr()),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            None,
        )
    }
    .ok()?;
    if handle.is_invalid() {
        None
    } else {
        Some(handle)
    }
}

/// 建立 manual-reset、初始非_signaled 的匿名事件。
fn create_manual_reset_event() -> Option<HANDLE> {
    // SAFETY: 匿名 manual-reset 事件、初始非_signaled、無安全屬性、名稱為空。
    let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok()?;
    if event.is_invalid() {
        None
    } else {
        Some(event)
    }
}

/// 列舉結果：持久 slots 的規格、VT3SE 輸入/觸發路徑。
struct RapooEnumeration {
    /// 每個雷柏產品第一個符合的電量集合（持久 slot 用）
    specs: Vec<RapooSlotSpec>,
    /// VT3SE 輸入報告集合（FF01:0001，inLen >= 8），攜帶報告長度
    vt3se_inputs: Vec<(String, usize)>,
    /// VT3SE 觸發 feature 集合（FF02:0001，featLen == 9）
    vt3se_triggers: Vec<String>,
}

/// 列舉所有雷柏 HID 介面，篩選出電量集合與 VT3SE 主動查詢集合。
///
/// 對應參考實作 `Rapoo::Poll` 的集合比對：每個產品只取第一個符合的集合
/// （`seen_pids` 實作參考實作的 first-match `break`）；VT3SE 的輸入/觸發
/// 集合另外收集，供 [`query_vt3se`] 使用。
#[allow(clippy::too_many_lines)]
fn enumerate_rapoo_interfaces(
    get_guid: HidDGetHidGuidFn,
    get_attrs: HidDGetAttributesFn,
    get_product: HidDGetProductStringFn,
    get_preparsed: HidDGetPreparsedDataFn,
    free_preparsed: HidDFreePreparsedDataFn,
    get_caps: HidPGetCapsFn,
) -> RapooEnumeration {
    let mut result = RapooEnumeration {
        specs: Vec::new(),
        vt3se_inputs: Vec::new(),
        vt3se_triggers: Vec::new(),
    };
    let mut seen_pids: HashSet<u16> = HashSet::new();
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
        return result;
    };
    if raw_dev_info.is_invalid() {
        return result;
    }
    let dev_info = DevInfoGuard(raw_dev_info);

    for index in 0..MAX_ENUM_HID_INTERFACES {
        let mut iface_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: u32::try_from(std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: `iface_data` 已填寫 `cbSize`，`hid_guid` 有效，迴轉索引有界。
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
        let Some((handle, path)) = open_hid_metadata_handle(dev_info.0, &iface_data) else {
            continue;
        };

        let mut attrs = HiddAttributes {
            size: u32::try_from(std::mem::size_of::<HiddAttributes>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: `handle.0` 與 `attrs` 均有效且已填寫 `size`。
        let attrs_ok = unsafe { get_attrs(handle.0, &raw mut attrs) != 0 };
        if !attrs_ok || attrs.vendor_id != VID_RAPOO {
            continue;
        }
        let product_id = attrs.product_id;

        let mut preparsed_ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: `handle.0` 有效，`preparsed_ptr` 為有效輸出指標。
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
        if caps_status != HIDP_STATUS_SUCCESS {
            continue;
        }

        if caps.usage_page == USAGE_PAGE_VENDOR && caps.usage == USAGE_VENDOR_BATTERY {
            let in_len = usize::from(caps.input_report_byte_length);
            // 參考實作之集合謂詞：16/19 位元組直通；13 位元組僅 1417/1214；
            // 7 位元組僅舊版 VT3 Pro 系列。
            let accepted = in_len == 16
                || in_len == 19
                || (in_len == 13 && (product_id == 0x1417 || product_id == 0x1214))
                || (in_len == 7 && is_legacy_vt3pro(product_id));
            if !accepted || seen_pids.contains(&product_id) {
                continue;
            }
            seen_pids.insert(product_id);

            let mut prod_buf = [0u16; 128];
            // SAFETY: `prod_buf` 為 256 bytes 固定緩衝區，符合 `HidD_GetProductString` 要求。
            let got_name = unsafe {
                get_product(
                    handle.0,
                    prod_buf.as_mut_ptr().cast::<c_void>(),
                    u32::try_from(std::mem::size_of_val(&prod_buf)).unwrap_or(256),
                ) != 0
            };
            let product_name = if got_name {
                decode_utf16_z(&prod_buf)
            } else {
                String::new()
            };
            let profile = if in_len == 7 {
                RapooProfile::LegacyVT3Pro
            } else {
                RapooProfile::Nordic54L
            };
            result.specs.push(RapooSlotSpec {
                path,
                product_id,
                in_len,
                profile,
                product_name,
            });
        } else if product_id == PID_VT3SE {
            if caps.usage_page == USAGE_PAGE_VT3SE_INPUT
                && caps.usage == USAGE_VT3SE
                && usize::from(caps.input_report_byte_length) >= 8
            {
                result
                    .vt3se_inputs
                    .push((path, usize::from(caps.input_report_byte_length)));
            } else if caps.usage_page == USAGE_PAGE_VT3SE_TRIGGER
                && caps.usage == USAGE_VT3SE
                && usize::from(caps.feature_report_byte_length) == 9
            {
                result.vt3se_triggers.push(path);
            }
        }
    }
    result
}

/// 單次 overlapped 讀取結果。
enum ReadOutcome {
    /// 讀取完成且攜帶資料（已依 hidapi 語意去除報告 ID 位元組）
    Data(Vec<u8>),
    /// 等待預算內無資料（控制代碼仍可使用）
    Timeout,
    /// 讀取 outright 失敗（控制代碼不再可使用）
    Failed,
}

/// 去除 hidapi 語意的報告 ID 位元組：首 byte 為 0 時跳過。
fn strip_report_id(buf: &[u8], got: usize) -> ReadOutcome {
    let got = got.min(buf.len());
    let offset = usize::from(buf.first().copied() == Some(0));
    ReadOutcome::Data(buf[offset..got].to_vec())
}

/// 以持久事件執行一次有界 overlapped 讀取。
///
/// 對應參考實作 `HidDev::Read`：`ReadFile` 同步完成或 `ERROR_IO_PENDING` 都接受；
/// pending 時等待事件，逾時則 `CancelIo` 後以 `GetOverlappedResult(bWait=TRUE)`
/// 收割（可能在 cancel 前已完成）。
fn overlapped_read(handle: HANDLE, event: HANDLE, buf_len: usize, wait_ms: u32) -> ReadOutcome {
    let mut buf = vec![0u8; buf_len];
    let mut overlapped = OVERLAPPED {
        hEvent: event,
        ..Default::default()
    };
    // SAFETY: `event` 為有效 manual-reset 事件；重置其_signaled 狀態。
    let _ = unsafe { ResetEvent(event) };
    // SAFETY: `handle` 為有效 overlapped 模式裝置控制代碼；`buf` 長度 `buf_len`；
    // `overlapped` 生命週期涵蓋呼叫。
    let read_result = unsafe { ReadFile(handle, Some(&mut buf), None, Some(&raw mut overlapped)) };
    let pending = read_result.is_err() && {
        // SAFETY: `GetLastError` 讀取本執行緒的 last-error 碼。
        let err = unsafe { GetLastError() };
        err == ERROR_IO_PENDING
    };
    if read_result.is_err() && !pending {
        return ReadOutcome::Failed;
    }
    if pending {
        // SAFETY: `event` 由驅動程式於讀取完成時_signal。
        let wait_result = unsafe { WaitForSingleObject(event, wait_ms) };
        if wait_result != WAIT_OBJECT_0 {
            // 逾時（或等待失敗）：取消並收割，操作可能在取消前已完成。
            let _ = unsafe { CancelIo(handle) };
            let mut got = 0u32;
            // SAFETY: `overlapped` 仍為本呼叫所有；`bWait` 為 true 等待取消完成。
            let reaped =
                unsafe { GetOverlappedResult(handle, &raw const overlapped, &raw mut got, true) }
                    .is_ok();
            if reaped && got > 0 {
                return strip_report_id(&buf, usize::try_from(got).unwrap_or(buf.len()));
            }
            return ReadOutcome::Timeout;
        }
    }
    let mut got = 0u32;
    // SAFETY: 讀取已完成；`overlapped` 攜帶傳輸結果。
    let ok =
        unsafe { GetOverlappedResult(handle, &raw const overlapped, &raw mut got, false) }.is_ok();
    if !ok || got == 0 {
        return ReadOutcome::Timeout;
    }
    strip_report_id(&buf, usize::try_from(got).unwrap_or(buf.len()))
}

/// 持久 slot 的單次收集結果。
enum SlotPoll {
    /// 本週期至少成功解碼一個狀態訊框（取最後一個成功訊框）
    Decoded(RapooFrame),
    /// 本週期無可解碼訊框（逾時或訊框皆無效）
    Silent,
    /// 控制代碼讀取 outright 失敗（例如接收器於週期間重置）— 下週期需重新開啟
    Broken,
}

/// Drain 單一 slot 的緩衝報告（最多 [`MAX_DRAIN_REPORTS`] 次），保留最後成功解碼訊框。
///
/// 對應參考實作 `DrainQueued`：連續讀取直到逾時；讀取完全失敗時回報 `ReadOutcome::Failed`
/// [`SlotPoll::Broken`]（呼叫端銷毀 slot，下週期重新開啟）。
fn drain_rapoo_slot(slot: &RapooSlot) -> SlotPoll {
    let mut last: Option<RapooFrame> = None;
    for _ in 0..MAX_DRAIN_REPORTS {
        match overlapped_read(slot.read_handle, slot.event, slot.in_len, READ_WAIT_MS) {
            ReadOutcome::Data(data) => {
                if let Some(frame) = decode_rapoo_frame(&data, slot.profile) {
                    last = Some(frame);
                }
            }
            ReadOutcome::Timeout => break,
            ReadOutcome::Failed => return SlotPoll::Broken,
        }
    }
    match last {
        Some(frame) => SlotPoll::Decoded(frame),
        None => SlotPoll::Silent,
    }
}

/// 以主動查詢取得 VT3SE 電量：SetFeature 觸發 + 有界等待 `06 56 PP` 回應。
///
/// 對應參考實作 `QueryVt3se`：讀取控制代碼先試唯讀、被佔用時退回 R|W；feature
/// 控制代碼優先用存取權限 0、退回 R|W；先 `HidD_FlushQueue` 再 `HidD_SetFeature`，
/// 於總預算內等待回應；無回應代表滑鼠休眠或關閉。
fn query_vt3se(
    input_path: &str,
    in_len: usize,
    trigger_path: &str,
    set_feature: HidDSetFeatureFn,
    flush_queue: HidDFlushQueueFn,
) -> Option<u8> {
    let read_write = (GENERIC_READ | GENERIC_WRITE).0;
    let rx = open_rapoo_handle(input_path, GENERIC_READ.0)
        .or_else(|| open_rapoo_handle(input_path, read_write))?;
    let rx_guard = WinHandleGuard(rx);
    let tx = open_rapoo_handle(trigger_path, 0)
        .or_else(|| open_rapoo_handle(trigger_path, read_write))?;
    let tx_guard = WinHandleGuard(tx);

    // 先清空 rx 上排隊的舊報告，確保之後讀到的是本次觸發的回應。
    // SAFETY: `rx_guard.0` 為有效讀取控制代碼。
    unsafe {
        let _ = flush_queue(rx_guard.0);
    }

    // SAFETY: `tx_guard.0` 為有效 feature 控制代碼；`VT3SE_FEATURE_REPORT` 為 9 位元組。
    let sent = unsafe {
        set_feature(
            tx_guard.0,
            VT3SE_FEATURE_REPORT.as_ptr().cast::<c_void>(),
            u32::try_from(VT3SE_FEATURE_REPORT.len()).unwrap_or(0),
        ) != 0
    };
    if !sent {
        return None;
    }

    let event = create_manual_reset_event()?;
    let event_guard = WinHandleGuard(event);
    let deadline = Instant::now() + Duration::from_millis(u64::from(VT3SE_QUERY_BUDGET_MS));
    let mut percent = None;
    while percent.is_none() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let wait_ms = u32::try_from(left.as_millis()).unwrap_or(u32::MAX);
        match overlapped_read(rx_guard.0, event_guard.0, in_len, wait_ms) {
            ReadOutcome::Data(data) => {
                percent = decode_vt3se_frame(&data);
            }
            ReadOutcome::Timeout => (),
            ReadOutcome::Failed => break,
        }
    }
    percent
}

/// 開啟雷柏電量集合的持久 slot（R|W overlapped + 完成事件）。
fn open_rapoo_slot(spec: &RapooSlotSpec) -> Option<RapooSlot> {
    let read_handle = open_rapoo_handle(&spec.path, (GENERIC_READ | GENERIC_WRITE).0)?;
    let event = create_manual_reset_event()?;
    Some(RapooSlot {
        read_handle,
        event,
        in_len: spec.in_len,
        profile: spec.profile,
        product_id: spec.product_id,
        product_name: spec.product_name.clone(),
    })
}

/// 收集本機所有雷柏 2.4GHz 滑鼠電量（含 VT3SE 主動查詢）。
///
/// 被動路徑：持久 overlapped slot 跨週期 drain 緩衝報告；主動路徑：VT3SE
/// （24AE:189F）以 `SetFeature` 觸發查詢。同一身分鍵的多個訊框於週期內合併；
/// 休眠後的最後讀數於 [`GRACE_PERIOD`] 內持續顯示。
#[allow(clippy::too_many_lines)]
#[must_use]
pub(crate) fn collect_rapoo_batteries() -> Vec<WirelessDeviceBattery> {
    let Some(hid_lib) = DynamicLibrary::load(w!("hid.dll")) else {
        return Vec::new();
    };
    let (
        Some(p_guid),
        Some(p_prod),
        Some(p_pre),
        Some(p_free),
        Some(p_caps),
        Some(p_attrs),
        Some(p_set),
        Some(p_flush),
    ) = (
        hid_lib.get_proc(s!("HidD_GetHidGuid")),
        hid_lib.get_proc(s!("HidD_GetProductString")),
        hid_lib.get_proc(s!("HidD_GetPreparsedData")),
        hid_lib.get_proc(s!("HidD_FreePreparsedData")),
        hid_lib.get_proc(s!("HidP_GetCaps")),
        hid_lib.get_proc(s!("HidD_GetAttributes")),
        hid_lib.get_proc(s!("HidD_SetFeature")),
        hid_lib.get_proc(s!("HidD_FlushQueue")),
    )
    else {
        return Vec::new();
    };
    // SAFETY: 上述符號皆為 Windows `hid.dll` 公開穩定 C-ABI 匯出函式，`hid_lib` 生命週期涵蓋整個函式。
    let (
        get_guid,
        get_product,
        get_preparsed,
        free_preparsed,
        get_caps,
        get_attrs,
        set_feature,
        flush_queue,
    ) = unsafe {
        (
            std::mem::transmute::<FarProcFn, HidDGetHidGuidFn>(p_guid),
            std::mem::transmute::<FarProcFn, HidDGetProductStringFn>(p_prod),
            std::mem::transmute::<FarProcFn, HidDGetPreparsedDataFn>(p_pre),
            std::mem::transmute::<FarProcFn, HidDFreePreparsedDataFn>(p_free),
            std::mem::transmute::<FarProcFn, HidPGetCapsFn>(p_caps),
            std::mem::transmute::<FarProcFn, HidDGetAttributesFn>(p_attrs),
            std::mem::transmute::<FarProcFn, HidDSetFeatureFn>(p_set),
            std::mem::transmute::<FarProcFn, HidDFlushQueueFn>(p_flush),
        )
    };

    let enumeration = enumerate_rapoo_interfaces(
        get_guid,
        get_attrs,
        get_product,
        get_preparsed,
        free_preparsed,
        get_caps,
    );

    let mut out = Vec::new();
    let mut state = lock_rapoo_state();
    let now = Instant::now();

    // 1) 清理過期寬限期快取。
    state
        .cache
        .retain(|_, cached| now.duration_since(cached.decoded_at) < GRACE_PERIOD);

    // 2) 持久 slots：建立新 slot、移除已不在的裝置。
    for spec in &enumeration.specs {
        if state.slots.contains_key(&spec.path) {
            continue;
        }
        if let Some(slot) = open_rapoo_slot(spec) {
            state.slots.insert(spec.path.clone(), slot);
        }
    }
    let present: HashSet<String> = enumeration
        .specs
        .iter()
        .map(|spec| spec.path.clone())
        .collect();
    state.slots.retain(|path, _| present.contains(path));

    // 3) Drain 各 slot，同週期同身分鍵合併。
    let mut merged: HashMap<String, RapooCandidate> = HashMap::new();
    let mut claimed: HashSet<u16> = HashSet::new();
    let mut broken: HashSet<String> = HashSet::new();
    for (path, slot) in &state.slots {
        match drain_rapoo_slot(slot) {
            SlotPoll::Decoded(frame) => {
                let candidate = build_rapoo_candidate(slot, frame);
                merge_rapoo_candidate(&mut merged, candidate, &mut claimed);
            }
            SlotPoll::Silent => {}
            SlotPoll::Broken => {
                broken.insert(path.clone());
            }
        }
    }
    state.slots.retain(|path, _| !broken.contains(path));

    // 4) 發送本週期讀數並更新寬限期快取。
    let mut new_keys: HashSet<String> = HashSet::new();
    for (key, candidate) in merged {
        new_keys.insert(key.clone());
        if let Some(percent) = candidate.percent {
            let device = WirelessDeviceBattery {
                name: candidate.name,
                kind: WirelessDeviceKind::Mouse,
                percent,
                charging: candidate.charging,
                protocol: PROTOCOL_RAAPOO.to_string(),
            };
            out.push(device.clone());
            state.cache.insert(
                key,
                CachedRapooReading {
                    device,
                    decoded_at: now,
                },
            );
        }
    }

    // 5) 寬限期：本週期無新讀數的身分鍵，重新發送快取讀數。
    for (key, cached) in &state.cache {
        if !new_keys.contains(key) {
            out.push(cached.device.clone());
        }
    }

    // 6) VT3SE 主動查詢（僅在被動路徑未認領時）。
    if !claimed.contains(&PID_VT3SE)
        && !enumeration.vt3se_inputs.is_empty()
        && !enumeration.vt3se_triggers.is_empty()
    {
        'outer: for (in_path, in_len) in &enumeration.vt3se_inputs {
            for trigger_path in &enumeration.vt3se_triggers {
                if let Some(percent) =
                    query_vt3se(in_path, *in_len, trigger_path, set_feature, flush_queue)
                {
                    let device = WirelessDeviceBattery {
                        name: "Rapoo VT3SE (2.4GHz)".to_string(),
                        kind: WirelessDeviceKind::Mouse,
                        percent,
                        charging: false,
                        protocol: PROTOCOL_RAAPOO.to_string(),
                    };
                    out.push(device.clone());
                    state.cache.insert(
                        "rapoo:vt3se".to_string(),
                        CachedRapooReading {
                            device,
                            decoded_at: now,
                        },
                    );
                    break 'outer;
                }
            }
        }
    }

    out
}

/// 去掉顯示名稱尾端連線附註後的基礎名稱（小寫，供跨來源比對）。
fn rapoo_base_name(name: &str) -> Option<String> {
    let close = name.rfind(')')?;
    let open = name[..close].rfind('(')?;
    let base = name[..open].trim_end().to_ascii_lowercase();
    if base.is_empty() { None } else { Some(base) }
}

/// 跨來源去重：雷柏廠商偵測條目與其他來源條目同基礎名稱時，保留雷柏條目
/// （廠商協定較精確）、剔除其他來源條目；雷柏條目本身全部保留（同一滑鼠的多個
/// 連線已於本模組內合併）。
#[must_use]
pub(crate) fn drop_rapoo_duplicates(
    devices: Vec<WirelessDeviceBattery>,
) -> Vec<WirelessDeviceBattery> {
    let rapoo_bases: HashSet<String> = devices
        .iter()
        .filter(|device| device.protocol == PROTOCOL_RAAPOO)
        .filter_map(|device| rapoo_base_name(&device.name))
        .collect();
    if rapoo_bases.is_empty() {
        return devices;
    }
    devices
        .into_iter()
        .filter(|device| {
            device.protocol == PROTOCOL_RAAPOO
                || !rapoo_bases.contains(&device.name.trim().to_ascii_lowercase())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// VT3 Max Gen 2 接收器 19 位元組訊框（issue #1396 類擷取）。
    const NORDIC_19B_RECEIVER: [u8; 19] = [
        0x07, 0x20, 0x03, 0x20, 0x03, 0x20, 0x03, 0x01, 0x19, 0x00, 0x04, 0x84, 0x00, 0x17, 0x46,
        0x00, 0x02, 0x03, 0xBC,
    ];
    /// VT9 16 位元組訊框。
    const NORDIC_16B_VT9: [u8; 16] = [
        0x07, 0x10, 0x03, 0x40, 0x06, 0x40, 0x06, 0x01, 0x64, 0x00, 0x03, 0x01, 0x00, 0x14, 0x46,
        0x01,
    ];
    /// 有線 19 位元組充電訊框。
    const NORDIC_19B_CABLE: [u8; 19] = [
        0x07, 0x12, 0x04, 0x80, 0x0C, 0x80, 0x0C, 0x02, 0x64, 0x00, 0x03, 0x01, 0x00, 0x14, 0x46,
        0x01, 0x02, 0x02, 0x00,
    ];
    /// 舊版 VT3 Pro 接收器 7 位元組訊框（37%）。
    const LEGACY_7B_VT3PRO: [u8; 7] = [0xBB, 0xB0, 0x81, 0x20, 0x03, 0x01, 37];

    fn nordic_receiver() -> RapooFrame {
        decode_rapoo_frame(&NORDIC_19B_RECEIVER, RapooProfile::Nordic54L)
            .expect("19 位元組接收器訊框應可解碼")
    }

    #[test]
    fn decodes_nordic54l_receiver_frame() {
        let frame = nordic_receiver();
        // 25%、放電中、Receiver、滑鼠 PID 0x4617。
        assert_eq!(frame.percent, Some(25));
        assert!(!frame.charging);
        assert_eq!(frame.connection, RapooConnection::Receiver);
        assert_eq!(frame.mouse_pid, 0x4617);
    }

    #[test]
    fn decodes_nordic54l_cable_variant() {
        // data[1]=0x22（有線）、data[7]=2（充電）、末位元組 0x00。
        let mut frame_bytes = NORDIC_19B_RECEIVER;
        frame_bytes[1] = 0x22;
        frame_bytes[7] = 0x02;
        frame_bytes[18] = 0x00;
        let frame = decode_rapoo_frame(&frame_bytes, RapooProfile::Nordic54L)
            .expect("有線充電訊框應可解碼");
        assert_eq!(frame.percent, Some(25));
        assert!(frame.charging);
        assert_eq!(frame.connection, RapooConnection::Cable);
        assert_eq!(frame.mouse_pid, 0x4617);
    }

    #[test]
    fn decodes_nordic54l_vt9_16byte_frame() {
        let frame = decode_rapoo_frame(&NORDIC_16B_VT9, RapooProfile::Nordic54L)
            .expect("16 位元組訊框應可解碼");
        assert_eq!(frame.percent, Some(100));
        assert!(!frame.charging);
        assert_eq!(frame.connection, RapooConnection::Receiver);
        assert_eq!(frame.mouse_pid, 0x4614);
    }

    #[test]
    fn short_nordic_frame_has_no_mouse_pid() {
        // 前 13 位元組：無滑鼠 PID 欄位。
        let frame = decode_rapoo_frame(&NORDIC_19B_RECEIVER[..13], RapooProfile::Nordic54L)
            .expect("13 位元組訊框應可解碼");
        assert_eq!(frame.percent, Some(25));
        assert_eq!(frame.mouse_pid, 0);
    }

    #[test]
    fn decodes_nordic54l_cable_16byte_frame() {
        let frame = decode_rapoo_frame(&NORDIC_19B_CABLE, RapooProfile::Nordic54L)
            .expect("有線 19 位元組充電訊框應可解碼");
        assert_eq!(frame.percent, Some(100));
        assert!(frame.charging);
        assert_eq!(frame.connection, RapooConnection::Cable);
        assert_eq!(frame.mouse_pid, 0x4614);
    }

    #[test]
    fn mode_nibble_maps_connection_and_ignores_sensor_bits() {
        for (nibble, expected) in [
            (0x00u8, RapooConnection::Receiver),
            (0x01, RapooConnection::Bluetooth),
            (0x02, RapooConnection::Cable),
            // 高位元組（感測器旗標）不得影響連線判定。
            (0x20, RapooConnection::Receiver),
            (0x22, RapooConnection::Cable),
            (0x31, RapooConnection::Bluetooth),
        ] {
            let mut frame_bytes = NORDIC_19B_RECEIVER;
            frame_bytes[1] = nibble;
            let frame = decode_rapoo_frame(&frame_bytes, RapooProfile::Nordic54L)
                .expect("模式 nibble 合法訊框應可解碼");
            assert_eq!(frame.connection, expected, "nibble {nibble:02X}");
        }
        // nibble 3..=15 無效。
        let mut frame_bytes = NORDIC_19B_RECEIVER;
        frame_bytes[1] = 0x23;
        assert!(decode_rapoo_frame(&frame_bytes, RapooProfile::Nordic54L).is_none());
    }

    #[test]
    fn nordic54l_rejects_malformed_frames() {
        // 長度不足。
        for len in [0usize, 1, 8] {
            assert!(
                decode_rapoo_frame(&NORDIC_19B_RECEIVER[..len], RapooProfile::Nordic54L).is_none(),
                "len={len} 應拒絕"
            );
        }
        // 報告 ID 非 0x07（CH584 的 0x08）。
        let mut frame_bytes = NORDIC_19B_RECEIVER;
        frame_bytes[0] = 0x08;
        assert!(decode_rapoo_frame(&frame_bytes, RapooProfile::Nordic54L).is_none());
        // 狀態 0/3/255 無效。
        for state in [0u8, 3, 255] {
            let mut frame_bytes = NORDIC_19B_RECEIVER;
            frame_bytes[7] = state;
            assert!(
                decode_rapoo_frame(&frame_bytes, RapooProfile::Nordic54L).is_none(),
                "state={state} 應拒絕"
            );
        }
        // 電量 101/126/127/128/255 拒絕（0x7F 哨兵值僅舊版有效）。
        for percent in [101u8, 126, 127, 128, 255] {
            let mut frame_bytes = NORDIC_19B_RECEIVER;
            frame_bytes[8] = percent;
            assert!(
                decode_rapoo_frame(&frame_bytes, RapooProfile::Nordic54L).is_none(),
                "percent={percent} 應拒絕"
            );
        }
    }

    #[test]
    fn decodes_legacy_vt3pro_frame() {
        let frame = decode_rapoo_frame(&LEGACY_7B_VT3PRO, RapooProfile::LegacyVT3Pro)
            .expect("舊版 7 位元組訊框應可解碼");
        assert_eq!(frame.percent, Some(37));
        assert!(!frame.charging);
        assert_eq!(frame.connection, RapooConnection::Unknown);
        assert_eq!(frame.mouse_pid, 0);
        // 跨 profile：Nordic 拒絕舊版訊框、Legacy 拒絕 Nordic 訊框。
        assert!(decode_rapoo_frame(&LEGACY_7B_VT3PRO, RapooProfile::Nordic54L).is_none());
        assert!(decode_rapoo_frame(&NORDIC_19B_RECEIVER, RapooProfile::LegacyVT3Pro).is_none());
    }

    #[test]
    fn legacy_charging_sentinel_means_unknown_percent() {
        // 充電中 0x7F → 充電中但電量未知。
        let mut frame_bytes = LEGACY_7B_VT3PRO;
        frame_bytes[5] = 0x02;
        frame_bytes[6] = 0x7F;
        let frame = decode_rapoo_frame(&frame_bytes, RapooProfile::LegacyVT3Pro)
            .expect("充電 0x7F 訊框應可解碼");
        assert!(frame.charging);
        assert_eq!(frame.percent, None);
        // 充電中 100 → 100%。
        frame_bytes[6] = 100;
        let frame = decode_rapoo_frame(&frame_bytes, RapooProfile::LegacyVT3Pro)
            .expect("充電 100 訊框應可解碼");
        assert!(frame.charging);
        assert_eq!(frame.percent, Some(100));
        // 放電狀態 1 的 0x7F 仍拒絕（哨兵僅充電時有效），狀態不得洩漏充電旗標。
        frame_bytes[5] = 0x01;
        frame_bytes[6] = 0x7F;
        assert!(decode_rapoo_frame(&frame_bytes, RapooProfile::LegacyVT3Pro).is_none());
    }

    #[test]
    fn legacy_vt3pro_rejects_malformed_frames() {
        // 長度不足。
        for len in [0usize, 1, 6] {
            assert!(
                decode_rapoo_frame(&LEGACY_7B_VT3PRO[..len], RapooProfile::LegacyVT3Pro).is_none(),
                "len={len} 應拒絕"
            );
        }
        // 報告 ID 非 0xBB、第二 byte 非 0xB0。
        let mut frame_bytes = LEGACY_7B_VT3PRO;
        frame_bytes[0] = 0xBC;
        assert!(decode_rapoo_frame(&frame_bytes, RapooProfile::LegacyVT3Pro).is_none());
        frame_bytes[0] = 0xBB;
        frame_bytes[1] = 0xB1;
        assert!(decode_rapoo_frame(&frame_bytes, RapooProfile::LegacyVT3Pro).is_none());
        // 狀態 0/3/255 無效。
        for state in [0u8, 3, 255] {
            let mut frame_bytes = LEGACY_7B_VT3PRO;
            frame_bytes[5] = state;
            assert!(
                decode_rapoo_frame(&frame_bytes, RapooProfile::LegacyVT3Pro).is_none(),
                "state={state} 應拒絕"
            );
        }
        // 電量 >100 拒絕（0x7F + 充電例外已於另一測試驗證）。
        for percent in [101u8, 128, 255] {
            let mut frame_bytes = LEGACY_7B_VT3PRO;
            frame_bytes[6] = percent;
            assert!(
                decode_rapoo_frame(&frame_bytes, RapooProfile::LegacyVT3Pro).is_none(),
                "percent={percent} 應拒絕"
            );
        }
    }

    #[test]
    fn decodes_vt3se_response_frames() {
        assert_eq!(decode_vt3se_frame(&[0x06, 0x56, 65]), Some(65));
        assert_eq!(decode_vt3se_frame(&[0x06, 0x56, 100, 0x00]), Some(100));
        assert!(decode_vt3se_frame(&[0x06, 0x56, 101]).is_none());
        assert!(decode_vt3se_frame(&[0x06, 0x56]).is_none());
        assert!(decode_vt3se_frame(&[0x07, 0x56, 65]).is_none());
        assert!(decode_vt3se_frame(&[0x06, 0x57, 65]).is_none());
        assert!(decode_vt3se_frame(&[]).is_none());
    }

    #[test]
    fn finds_known_models_by_cable_or_receiver_pid() {
        let model = find_rapoo_model(0x1417).expect("VT3 Max Gen 2 接收器 PID 應可找到");
        assert_eq!(model.name, "Rapoo VT3 Max (Gen 2)");
        let model = find_rapoo_model(0x4617).expect("VT3 Max Gen 2 有線 PID 應可找到");
        assert_eq!(model.name, "Rapoo VT3 Max (Gen 2)");
        assert!(find_rapoo_model(0x9999).is_none());
    }

    #[test]
    fn legacy_vt3pro_pid_set_matches_reference() {
        for pid in [0x1215u16, 0x4415, 0x1233, 0x4433, 0x1244, 0x185A, 0x1200] {
            assert!(is_legacy_vt3pro(pid), "{pid:04X} 應為舊版");
        }
        for pid in [0x1417u16, 0x4617, 0x1414, 0x4610] {
            assert!(!is_legacy_vt3pro(pid), "{pid:04X} 應非舊版");
        }
    }

    #[test]
    fn resolves_identity_model_then_mouse_pid_then_product() {
        let model = find_rapoo_model(0x1215).expect("VT3 Pro 應可找到");
        // 型號優先：取型號有線端 PID。
        assert_eq!(resolve_rapoo_identity(Some(model), 0x4617, 0x1215), 0x4415);
        // 無型號：取訊框滑鼠 PID。
        assert_eq!(resolve_rapoo_identity(None, 0x4614, 0x1244), 0x4614);
        // 皆無：取列舉 PID。
        assert_eq!(resolve_rapoo_identity(None, 0, 0x1244), 0x1244);
    }

    #[test]
    fn resolves_via_cable_bluetooth_receiver() {
        let vt3pro = find_rapoo_model(0x4415).expect("VT3 Pro 應可找到");
        // 訊框回報有線 → USB 有線。
        assert_eq!(
            resolve_rapoo_via(RapooConnection::Cable, Some(vt3pro), 0x4415),
            RapooVia::UsbCable
        );
        // 舊版無連線回報 + 列舉 PID 為型號有線端 → USB 有線。
        assert_eq!(
            resolve_rapoo_via(RapooConnection::Unknown, Some(vt3pro), 0x4415),
            RapooVia::UsbCable
        );
        // 舊版 + 列舉 PID 為接收器端 → 2.4GHz 接收器。
        assert_eq!(
            resolve_rapoo_via(RapooConnection::Unknown, Some(vt3pro), 0x1215),
            RapooVia::Receiver
        );
        // 藍牙 → 藍牙。
        assert_eq!(
            resolve_rapoo_via(RapooConnection::Bluetooth, None, 0x1417),
            RapooVia::Bluetooth
        );
        // 無型號且無連線回報 → 2.4GHz 接收器。
        assert_eq!(
            resolve_rapoo_via(RapooConnection::Unknown, None, 0x1244),
            RapooVia::Receiver
        );
    }

    #[test]
    fn resolves_display_names_in_reference_order() {
        // 1244 → 官方名稱（即使有產品字串）。
        assert_eq!(
            resolve_rapoo_base_name(0x1244, None, "Rapoo Gaming Device"),
            "Rapoo VT3 Pro Max"
        );
        // 已知型號 → 型號名稱。
        let vt3max = find_rapoo_model(0x1417).expect("VT3 Max Gen 2 應可找到");
        assert_eq!(
            resolve_rapoo_base_name(0x1417, Some(vt3max), "anything"),
            "Rapoo VT3 Max (Gen 2)"
        );
        // 無型號 → 產品字串；通用名稱與空字串退回 "Rapoo wireless mouse"。
        assert_eq!(
            resolve_rapoo_base_name(0x1244, None, ""),
            "Rapoo VT3 Pro Max"
        );
        assert_eq!(
            resolve_rapoo_base_name(0x189F, None, "Rapoo Gaming Device"),
            "Rapoo wireless mouse"
        );
        assert_eq!(
            resolve_rapoo_base_name(0x189F, None, ""),
            "Rapoo wireless mouse"
        );
    }

    fn test_slot(product_id: u16, product_name: &str) -> RapooSlot {
        RapooSlot {
            read_handle: HANDLE::default(),
            event: HANDLE::default(),
            in_len: 19,
            profile: RapooProfile::Nordic54L,
            product_id,
            product_name: product_name.to_string(),
        }
    }

    #[test]
    fn builds_candidate_key_name_and_via() {
        let slot = test_slot(0x1417, "Rapoo VT3 Max (Gen 2)");
        let frame = nordic_receiver();
        let candidate = build_rapoo_candidate(&slot, frame);
        // 滑鼠 PID 0x4617 → 型號有線端身分鍵。
        assert_eq!(candidate.key, "rapoo:4617");
        assert_eq!(candidate.name, "Rapoo VT3 Max (Gen 2) (2.4GHz)");
        assert_eq!(candidate.via, RapooVia::Receiver);
        assert_eq!(candidate.percent, Some(25));
        assert!(!candidate.charging);
        assert_eq!(candidate.product_id, 0x1417);
    }

    #[test]
    fn merges_cable_reading_and_inherits_percent() {
        // 參考驅動測試情境：1215 接收器 37% 放電 + 4415 有線充電 0x7F（電量未知）。
        let mut merged: HashMap<String, RapooCandidate> = HashMap::new();
        let mut claimed: HashSet<u16> = HashSet::new();

        let receiver = RapooCandidate {
            key: "rapoo:4415".to_string(),
            name: "Rapoo VT3 Pro (2.4GHz)".to_string(),
            percent: Some(37),
            charging: false,
            via: RapooVia::Receiver,
            product_id: 0x1215,
        };
        merge_rapoo_candidate(&mut merged, receiver, &mut claimed);

        let cable_unknown = RapooCandidate {
            key: "rapoo:4415".to_string(),
            name: "Rapoo VT3 Pro (USB cable)".to_string(),
            percent: None,
            charging: true,
            via: RapooVia::UsbCable,
            product_id: 0x4415,
        };
        merge_rapoo_candidate(&mut merged, cable_unknown, &mut claimed);

        let merged_entry = merged.get("rapoo:4415").expect("合併後應存在");
        assert_eq!(merged_entry.via, RapooVia::UsbCable);
        assert!(merged_entry.charging);
        // 有線候選電量未知 → 繼承先前 37%。
        assert_eq!(merged_entry.percent, Some(37));
        assert!(claimed.contains(&0x1215));
        assert!(claimed.contains(&0x4415));

        // 其後接收器 37% 讀數：僅填入電量，保留充電與有線通道。
        let receiver_again = RapooCandidate {
            key: "rapoo:4415".to_string(),
            name: "Rapoo VT3 Pro (2.4GHz)".to_string(),
            percent: Some(37),
            charging: false,
            via: RapooVia::Receiver,
            product_id: 0x1215,
        };
        merge_rapoo_candidate(&mut merged, receiver_again, &mut claimed);
        let merged_entry = merged.get("rapoo:4415").expect("合併後應存在");
        assert_eq!(merged_entry.via, RapooVia::UsbCable);
        assert!(merged_entry.charging);
        assert_eq!(merged_entry.percent, Some(37));
    }

    #[test]
    fn merge_fills_percent_only_and_inserts_new_keys() {
        let mut merged: HashMap<String, RapooCandidate> = HashMap::new();
        let mut claimed: HashSet<u16> = HashSet::new();
        let existing = RapooCandidate {
            key: "rapoo:1244".to_string(),
            name: "Rapoo VT3 Pro Max (2.4GHz)".to_string(),
            percent: None,
            charging: true,
            via: RapooVia::Receiver,
            product_id: 0x1244,
        };
        merge_rapoo_candidate(&mut merged, existing, &mut claimed);

        // 非有線候選僅填入電量，保留原通道與充電狀態。
        let filler = RapooCandidate {
            key: "rapoo:1244".to_string(),
            name: "Rapoo VT3 Pro Max (2.4GHz)".to_string(),
            percent: Some(50),
            charging: false,
            via: RapooVia::Receiver,
            product_id: 0x1244,
        };
        merge_rapoo_candidate(&mut merged, filler, &mut claimed);
        let merged_entry = merged.get("rapoo:1244").expect("合併後應存在");
        assert_eq!(merged_entry.percent, Some(50));
        assert!(merged_entry.charging);
        assert_eq!(merged_entry.via, RapooVia::Receiver);

        // 不同身分鍵 → 新插入。
        let other = RapooCandidate {
            key: "rapoo:4614".to_string(),
            name: "Rapoo VT9 (Gen 2) (2.4GHz)".to_string(),
            percent: Some(100),
            charging: false,
            via: RapooVia::Receiver,
            product_id: 0x1414,
        };
        merge_rapoo_candidate(&mut merged, other, &mut claimed);
        assert_eq!(merged.len(), 2);
        assert!(merged.contains_key("rapoo:4614"));
    }

    #[test]
    fn strips_connection_suffix_for_cross_source_matching() {
        assert_eq!(
            rapoo_base_name("Rapoo VT3 Pro (2.4GHz)").as_deref(),
            Some("rapoo vt3 pro")
        );
        assert_eq!(rapoo_base_name("NoSuffix").as_deref(), None);
        assert_eq!(rapoo_base_name("(2.4GHz)").as_deref(), None);
    }

    #[test]
    fn drops_other_source_duplicates_but_keeps_rapoo_entries() {
        let rapoo = WirelessDeviceBattery {
            name: "Rapoo VT3 Pro (2.4GHz)".to_string(),
            kind: WirelessDeviceKind::Mouse,
            percent: 37,
            charging: false,
            protocol: PROTOCOL_RAAPOO.to_string(),
        };
        let bluetooth = WirelessDeviceBattery {
            name: "  RAPOO VT3 PRO ".to_string(),
            kind: WirelessDeviceKind::Mouse,
            percent: 40,
            charging: false,
            protocol: "Bluetooth".to_string(),
        };
        let other = WirelessDeviceBattery {
            name: "Logitech G Pro X2".to_string(),
            kind: WirelessDeviceKind::Mouse,
            percent: 80,
            charging: false,
            protocol: "HID++".to_string(),
        };
        let kept = drop_rapoo_duplicates(vec![bluetooth, other.clone(), rapoo.clone()]);
        // 藍牙同名條目被剔除；其他來源保留。
        assert_eq!(kept.len(), 2);
        assert!(kept.contains(&rapoo));
        assert!(kept.contains(&other));

        // 無雷柏條目 → 原樣返回。
        let kept = drop_rapoo_duplicates(vec![other.clone()]);
        assert_eq!(kept.len(), 1);

        // 兩個雷柏條目（不同連線）全部保留，同名藍牙條目剔除。
        let bluetooth_again = WirelessDeviceBattery {
            name: "rapoo vt3 pro".to_string(),
            kind: WirelessDeviceKind::Mouse,
            percent: 40,
            charging: false,
            protocol: "Bluetooth".to_string(),
        };
        let receiver_entry = rapoo.clone();
        let cable_entry = WirelessDeviceBattery {
            name: "Rapoo VT3 Pro (USB cable)".to_string(),
            ..rapoo.clone()
        };
        let kept = drop_rapoo_duplicates(vec![bluetooth_again, receiver_entry, cable_entry]);
        assert_eq!(kept.len(), 2);
        assert!(kept.iter().all(|device| device.protocol == PROTOCOL_RAAPOO));
    }
}
