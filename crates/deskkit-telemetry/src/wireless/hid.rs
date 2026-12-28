//! Windows HID 傳輸層：列舉集合，並以有時限、可取消的重疊 I/O 收發報告。
//!
//! 一律與其他程式共用裝置，不獨占；列舉時不要求讀寫權限，也不向裝置送出任何東西
//! （只有對照表要求核對字串的裝置會讀取 USB 字串描述元）。

#![allow(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::Arc;
use std::time::Instant;

use deskkit_battery::standard::{self, Field, ReportKind, Snapshot};
use deskkit_battery::{
    Access, Bus, HidInterface, Host, Link, LinkError, LinkResult, PlaceId, registry,
};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDP_BUTTON_CAPS, HIDP_CAPS, HIDP_REPORT_TYPE, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS,
    HidD_FreePreparsedData, HidD_GetHidGuid, HidD_GetPreparsedData, HidP_Feature,
    HidP_GetButtonCaps, HidP_GetCaps, HidP_GetUsageValue, HidP_GetUsages, HidP_GetValueCaps,
    HidP_Input, HidP_MaxUsageListLength, HidP_Output, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{
    ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_MODE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{ResetEvent, WaitForMultipleObjects};
use windows::core::{GUID, PCWSTR};

use super::system::{DeviceList, container_of};
use super::{Cancel, OwnedHandle, serial};
use crate::worker::SharedEventGuard;

const IOCTL_GET_FEATURE: u32 = 0x000B_0192;
const IOCTL_SET_FEATURE: u32 = 0x000B_0191;
const IOCTL_SET_OUTPUT_REPORT: u32 = 0x000B_0195;
const IOCTL_GET_INPUT_REPORT: u32 = 0x000B_01A2;
const IOCTL_GET_PRODUCT_STRING: u32 = 0x000B_01BE;
const IOCTL_GET_MANUFACTURER_STRING: u32 = 0x000B_01BA;
const IOCTL_SET_INPUT_BUFFERS: u32 = 0x000B_0194;

/// 單一次寫入或控制要求的時限。
const REQUEST_MS: u64 = 1_000;
/// 收尾的報告最多等多久。
const CLOSE_MS: u64 = 300;
/// 讀取字串與標準電量欄位的時限。
const STANDARD_MS: u64 = 300;
/// 只聽不問的裝置每秒可送出上千份報告，佇列要大一點。
const LISTEN_BUFFERS: u32 = 512;
const TALK_BUFFERS: u32 = 64;
const MAX_INTERFACES: u32 = 512;

/// 開啟一個 HID 集合；失敗（獨占、已拔除、沒有權限）為 `None`。
pub(super) fn open_path(path: &[u16], access: u32, overlapped: bool) -> Option<OwnedHandle> {
    open_shared(path, access, overlapped, FILE_SHARE_READ | FILE_SHARE_WRITE)
}

fn open_shared(
    path: &[u16],
    access: u32,
    overlapped: bool,
    share: FILE_SHARE_MODE,
) -> Option<OwnedHandle> {
    let flags = if overlapped {
        FILE_FLAG_OVERLAPPED
    } else {
        FILE_FLAGS_AND_ATTRIBUTES(0)
    };
    // SAFETY: `path` 由列舉取得並以 NUL 結尾，呼叫期間有效；取得的控制代碼交由 RAII 關閉。
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            access,
            share,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    };
    handle.ok().and_then(OwnedHandle::new)
}

/// 已解析的報告描述元。
struct Preparsed(PHIDP_PREPARSED_DATA);

impl Preparsed {
    fn read(path: &[u16]) -> Option<Self> {
        let handle = open_path(path, 0, false)?;
        let mut data = PHIDP_PREPARSED_DATA::default();
        // SAFETY: 控制代碼有效，`data` 為有效輸出位置；成功時由 `Drop` 釋放。
        let ok = unsafe { HidD_GetPreparsedData(handle.raw(), &raw mut data) };
        (ok && data.0 != 0).then_some(Self(data))
    }

    fn caps(&self) -> Option<HIDP_CAPS> {
        let mut caps = HIDP_CAPS::default();
        // SAFETY: `self.0` 為有效的描述元資料，`caps` 為有效輸出位置。
        let status = unsafe { HidP_GetCaps(self.0, &raw mut caps) };
        (status == HIDP_STATUS_SUCCESS).then_some(caps)
    }

    fn values(&self, kind: HIDP_REPORT_TYPE, count: u16) -> Vec<HIDP_VALUE_CAPS> {
        let mut length = count;
        let mut list = vec![HIDP_VALUE_CAPS::default(); usize::from(count)];
        if count == 0 {
            return list;
        }
        // SAFETY: `list` 有 `length` 個元素，函式最多寫入這麼多並回報實際數量。
        let status = unsafe { HidP_GetValueCaps(kind, list.as_mut_ptr(), &raw mut length, self.0) };
        list.truncate(usize::from(length));
        if status != HIDP_STATUS_SUCCESS {
            list.clear();
        }
        list
    }

    fn buttons(&self, kind: HIDP_REPORT_TYPE, count: u16) -> Vec<HIDP_BUTTON_CAPS> {
        let mut length = count;
        let mut list = vec![HIDP_BUTTON_CAPS::default(); usize::from(count)];
        if count == 0 {
            return list;
        }
        // SAFETY: `list` 有 `length` 個元素，函式最多寫入這麼多並回報實際數量。
        let status =
            unsafe { HidP_GetButtonCaps(kind, list.as_mut_ptr(), &raw mut length, self.0) };
        list.truncate(usize::from(length));
        if status != HIDP_STATUS_SUCCESS {
            list.clear();
        }
        list
    }

    /// 由一份報告取出欄位的原始值。
    fn value(&self, field: &Field, report: &[u8]) -> Option<u32> {
        let mut value = 0;
        // SAFETY: `report` 與描述元屬於同一個集合，長度由切片提供；`value` 為有效輸出位置。
        let status = unsafe {
            HidP_GetUsageValue(
                report_type(field.kind),
                field.page,
                None,
                field.usage,
                &raw mut value,
                self.0,
                report,
            )
        };
        (status == HIDP_STATUS_SUCCESS).then_some(value)
    }

    /// 一份報告中目前為 1 的單一位元欄位。
    fn pressed(&self, kind: ReportKind, page: u16, report: &mut [u8]) -> Vec<u16> {
        let kind = report_type(kind);
        // SAFETY: 只查詢描述元資料，沒有輸出指標。
        let mut length = unsafe { HidP_MaxUsageListLength(kind, Some(page), self.0) };
        let mut usages = vec![0; usize::try_from(length).unwrap_or(0)];
        if usages.is_empty() {
            return usages;
        }
        // SAFETY: `usages` 有 `length` 個元素，函式最多寫入這麼多並回報實際數量。
        let status = unsafe {
            HidP_GetUsages(
                kind,
                page,
                None,
                usages.as_mut_ptr(),
                &raw mut length,
                self.0,
                report,
            )
        };
        let count = if status == HIDP_STATUS_SUCCESS {
            length
        } else {
            0
        };
        usages.truncate(usize::try_from(count).unwrap_or(0));
        usages
    }
}

impl Drop for Preparsed {
    fn drop(&mut self) {
        // SAFETY: 釋放由 `HidD_GetPreparsedData` 配置的資料，只釋放一次。
        unsafe {
            let _ = HidD_FreePreparsedData(self.0);
        }
    }
}

const fn report_type(kind: ReportKind) -> HIDP_REPORT_TYPE {
    match kind {
        ReportKind::Input => HidP_Input,
        ReportKind::Feature => HidP_Feature,
    }
}

/// 欄位的 usage 範圍。
fn value_usages(caps: &HIDP_VALUE_CAPS) -> std::ops::RangeInclusive<u16> {
    // SAFETY: 兩種形式都是同樣大小的純整數結構，由 `IsRange` 指出哪一種有效。
    unsafe {
        if caps.IsRange {
            caps.Anonymous.Range.UsageMin..=caps.Anonymous.Range.UsageMax
        } else {
            caps.Anonymous.NotRange.Usage..=caps.Anonymous.NotRange.Usage
        }
    }
}

/// 單一位元欄位的 usage 範圍。
fn button_usages(caps: &HIDP_BUTTON_CAPS) -> std::ops::RangeInclusive<u16> {
    // SAFETY: 兩種形式都是同樣大小的純整數結構，由 `IsRange` 指出哪一種有效。
    unsafe {
        if caps.IsRange {
            caps.Anonymous.Range.UsageMin..=caps.Anonymous.Range.UsageMax
        } else {
            caps.Anonymous.NotRange.Usage..=caps.Anonymous.NotRange.Usage
        }
    }
}

/// 一個集合：比對用的描述加上開啟它所需的路徑。
struct Collection {
    hid: HidInterface,
    path: Vec<u16>,
    /// 宣告過的充電狀態欄位：報告種類、報告 ID、usage
    power_flags: Vec<(ReportKind, u8, u16)>,
}

/// 讀取報告描述元；不向裝置送出要求。`names_too` 為真時，對照表中所有廠商的裝置都讀取產品名稱。
fn describe(
    path_text: &str,
    path: &[u16],
    place: Option<PlaceId>,
    names_too: bool,
) -> Option<Collection> {
    let mut hid = HidInterface::from_path(path_text)?;
    hid.place = place;
    let data = Preparsed::read(path)?;
    let caps = data.caps()?;
    hid.usage_page = caps.UsagePage;
    hid.usage = caps.Usage;
    hid.input_len = caps.InputReportByteLength;
    hid.output_len = caps.OutputReportByteLength;
    hid.feature_len = caps.FeatureReportByteLength;

    let mut power_flags = Vec::new();
    for (kind, field_kind, values, buttons) in [
        (
            HidP_Input,
            Some(ReportKind::Input),
            caps.NumberInputValueCaps,
            caps.NumberInputButtonCaps,
        ),
        (
            HidP_Output,
            None,
            caps.NumberOutputValueCaps,
            caps.NumberOutputButtonCaps,
        ),
        (
            HidP_Feature,
            Some(ReportKind::Feature),
            caps.NumberFeatureValueCaps,
            caps.NumberFeatureButtonCaps,
        ),
    ] {
        let mut ids = Vec::new();
        for value in data.values(kind, values) {
            ids.push(value.ReportID);
            let Some(kind) = field_kind else { continue };
            for usage in value_usages(&value).take(256) {
                if standard::is_level(value.UsagePage, usage) {
                    hid.battery.push(Field {
                        kind,
                        report: value.ReportID,
                        page: value.UsagePage,
                        usage,
                        min: value.LogicalMin,
                        max: value.LogicalMax,
                    });
                }
            }
        }
        for button in data.buttons(kind, buttons) {
            ids.push(button.ReportID);
            let Some(kind) = field_kind else { continue };
            for usage in button_usages(&button).take(256) {
                if standard::is_power_flag(button.UsagePage, usage) {
                    power_flags.push((kind, button.ReportID, usage));
                }
            }
        }
        ids.sort_unstable();
        ids.dedup();
        match field_kind {
            Some(ReportKind::Input) => hid.input_ids = ids,
            None => hid.output_ids = ids,
            Some(ReportKind::Feature) => hid.feature_ids = ids,
        }
    }
    let wanted = (names_too && registry::is_listed_vendor(hid.vendor))
        || registry::needs_text(hid.vendor, hid.product)
        || !hid.battery.is_empty();
    // 不提供電量的裝置連名稱都不問
    if wanted && registry::no_level(hid.vendor, hid.product).is_none() {
        if let Some(pipe) = Pipe::open(path, 0) {
            hid.product_text = pipe.text(IOCTL_GET_PRODUCT_STRING);
            hid.maker_text = pipe.text(IOCTL_GET_MANUFACTURER_STRING);
        }
    }
    Some(Collection {
        hid,
        path: path.to_vec(),
        power_flags,
    })
}

/// 靠名稱分辨的產品卻沒有讀到名稱：剛插上或剛開機時可能還沒準備好。不可記住，下一輪要再讀。
fn lacks_name(hid: &HidInterface) -> bool {
    hid.product_text.is_none() && registry::needs_text(hid.vendor, hid.product)
}

/// 目前存在的 HID 集合。描述元以路徑快取，只有新插入的裝置需要重新解析。
#[derive(Default)]
pub(super) struct HidList {
    known: HashMap<String, Arc<Collection>>,
    current: Vec<Arc<Collection>>,
    /// 連同產品名稱一起讀取（只在使用者要複製清單時）
    names_too: bool,
    /// 看得到路徑、但開不起來或解析不了的集合：廠商 ID 與產品 ID
    skipped: Vec<(u16, u16)>,
}

impl HidList {
    /// 給使用者複製的清單：另外讀取對照表中廠商的產品名稱。
    pub(super) fn with_names() -> Self {
        Self {
            names_too: true,
            ..Self::default()
        }
    }

    /// 重新列舉。`serial_too` 為真時也尋找列出的耳機所用的虛擬序列埠（只看路徑，不開啟）。
    pub(super) fn refresh(&mut self, serial_too: bool) {
        let mut seen = HashMap::new();
        self.current.clear();
        self.skipped.clear();
        // SAFETY: 純查詢，沒有參數。
        let hid_class = unsafe { HidD_GetHidGuid() };
        for_each_interface(hid_class, |text, path, place| {
            // 開不起來的集合下一輪再試，不記住失敗
            let found = self
                .known
                .remove(text)
                .filter(|known| !lacks_name(&known.hid))
                .or_else(|| describe(text, path, place(), self.names_too).map(Arc::new));
            if let Some(collection) = found {
                self.current.push(Arc::clone(&collection));
                seen.insert(text.to_string(), collection);
            } else if let Some(hid) = HidInterface::from_path(text) {
                self.skipped.push((hid.vendor, hid.product));
            }
        });
        self.known = seen;
        if serial_too {
            for_each_interface(serial::PORT_CLASS, |text, path, place| {
                if let Some(mut hid) = registry::serial_port(text) {
                    hid.place = place();
                    self.current.push(Arc::new(Collection {
                        hid,
                        path: path.to_vec(),
                        power_flags: Vec::new(),
                    }));
                }
            });
        }
    }

    /// 對照表中廠商的每個產品各一行：編號、可用與打不開的通道數、有沒有讀到名稱。
    /// 不含名稱、路徑與序號。
    pub(super) fn found(&self) -> Vec<String> {
        let opened = self.current.iter().map(|c| {
            let hid = &c.hid;
            ((hid.vendor, hid.product), hid.product_text.is_some(), true)
        });
        let skipped = self.skipped.iter().map(|id| (*id, false, false));
        count_found(opened.chain(skipped))
    }

    pub(super) fn interfaces(&self) -> Vec<HidInterface> {
        self.current.iter().map(|c| c.hid.clone()).collect()
    }
}

/// 見 [`HidList::found`]；每一項為（編號, 有名稱, 打得開）。
fn count_found(items: impl Iterator<Item = ((u16, u16), bool, bool)>) -> Vec<String> {
    let mut all: BTreeMap<(u16, u16), (usize, usize, bool)> = BTreeMap::new();
    for (id, named, opened) in items.filter(|(id, ..)| registry::is_listed_vendor(id.0)) {
        let (open, closed, name) = all.entry(id).or_default();
        *(if opened { open } else { closed }) += 1;
        *name |= named;
    }
    all.into_iter()
        .map(|((vendor, product), (open, closed, named))| {
            let name = if named {
                "有名稱"
            } else {
                "沒有讀到名稱"
            };
            format!("{vendor:04X}:{product:04X} 通道 {open}，打不開 {closed}，{name}")
        })
        .collect()
}

/// 依序交出一類裝置介面的路徑與查詢容器識別的函式。
pub(super) fn for_each_interface(
    guid: GUID,
    mut visit: impl FnMut(&str, &[u16], &dyn Fn() -> Option<PlaceId>),
) {
    // SAFETY: `guid` 在呼叫期間有效；清單交由 RAII 釋放。
    let list = unsafe {
        SetupDiGetClassDevsW(
            Some(&raw const guid),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    let Some(list) = list.ok().and_then(DeviceList::new) else {
        return;
    };
    for index in 0..MAX_INTERFACES {
        let mut interface = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of_u32::<SP_DEVICE_INTERFACE_DATA>(),
            ..Default::default()
        };
        // SAFETY: 清單有效，`interface.cbSize` 已填寫。
        let more = unsafe {
            SetupDiEnumDeviceInterfaces(
                list.raw(),
                None,
                &raw const guid,
                index,
                &raw mut interface,
            )
        };
        if more.is_err() {
            break;
        }
        let mut node = SP_DEVINFO_DATA {
            cbSize: size_of_u32::<SP_DEVINFO_DATA>(),
            ..Default::default()
        };
        if let Some(path) = interface_path(&list, &interface, &mut node) {
            let end = path.iter().position(|c| *c == 0).unwrap_or(path.len());
            let text = String::from_utf16_lossy(&path[..end]);
            visit(&text, &path, &|| container_of(&list, &node));
        }
    }
}

fn size_of_u32<T>() -> u32 {
    u32::try_from(size_of::<T>()).unwrap_or(0)
}

/// 介面的裝置路徑（以 NUL 結尾），同時填入所屬的裝置節點。
fn interface_path(
    list: &DeviceList,
    interface: &SP_DEVICE_INTERFACE_DATA,
    node: &mut SP_DEVINFO_DATA,
) -> Option<Vec<u16>> {
    let mut size = 0;
    // SAFETY: 只查詢所需大小；回傳「緩衝區不足」是預期結果。
    let _ = unsafe {
        SetupDiGetDeviceInterfaceDetailW(list.raw(), interface, None, 0, Some(&raw mut size), None)
    };
    let header = std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
    let bytes = usize::try_from(size).ok()?;
    if bytes <= header || bytes > 4_096 {
        return None;
    }
    // 以 u32 配置，符合結構的對齊要求
    let mut buffer = vec![0u32; bytes.div_ceil(4)];
    let detail = buffer
        .as_mut_ptr()
        .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    // SAFETY: `buffer` 至少有 `size` 個位元組且對齊正確；`cbSize` 依規定填入結構大小；
    // `node.cbSize` 已填寫。
    unsafe {
        (*detail).cbSize = size_of_u32::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        SetupDiGetDeviceInterfaceDetailW(
            list.raw(),
            interface,
            Some(detail),
            size,
            None,
            Some(std::ptr::from_mut(node)),
        )
    }
    .ok()?;
    let mut path: Vec<u16> = buffer
        .iter()
        .flat_map(|word| word.to_ne_bytes())
        .collect::<Vec<u8>>()
        .get(header..bytes)?
        .chunks_exact(2)
        .map(|pair| u16::from_ne_bytes([pair[0], pair[1]]))
        .take_while(|c| *c != 0)
        .collect();
    path.push(0);
    Some(path)
}

/// 進行中的重疊 I/O。核心會寫入 `state` 與 `buffer`，因此兩者都放在堆積上，
/// 而且在確定完成或取消之前不會釋放（見 [`Pipe::finish`]）。
struct Operation {
    state: Box<OVERLAPPED>,
    buffer: Vec<u8>,
    event: SharedEventGuard,
    running: bool,
}

impl Operation {
    fn new(buffer: Vec<u8>) -> Option<Self> {
        let event = SharedEventGuard::create(true)?;
        let state = Box::new(OVERLAPPED {
            hEvent: event.raw(),
            ..Default::default()
        });
        Some(Self {
            state,
            buffer,
            event,
            running: false,
        })
    }
}

/// 以重疊模式開啟的一個集合。
struct Pipe {
    handle: OwnedHandle,
}

impl Pipe {
    fn open(path: &[u16], access: u32) -> Option<Self> {
        open_path(path, access, true).map(|handle| Self { handle })
    }

    /// 記下啟動的結果：立即完成或等待中都算進行中，其餘為失敗。
    fn started(operation: &mut Operation, result: windows::core::Result<()>) -> LinkResult<()> {
        operation.running = match result {
            Ok(()) => true,
            Err(error) => error.code() == ERROR_IO_PENDING.to_hresult(),
        };
        if operation.running {
            Ok(())
        } else {
            Err(LinkError::Failed)
        }
    }

    fn reset(operation: &Operation) {
        // SAFETY: 事件有效，而且這個操作目前沒有進行中的 I/O。
        unsafe {
            let _ = ResetEvent(operation.event.raw());
        }
    }

    /// 獨占開啟序列埠並設定傳輸參數；其他程式正在使用時為 `None`。
    fn open_serial(path: &[u16]) -> Option<Self> {
        let access = GENERIC_READ.0 | GENERIC_WRITE.0;
        let handle = open_shared(path, access, true, FILE_SHARE_MODE(0))?;
        serial::configure(handle.raw())?;
        Some(Self { handle })
    }

    fn start_read(&self, operation: &mut Operation) -> LinkResult<()> {
        Self::reset(operation);
        operation.buffer.fill(0);
        // SAFETY: `state` 與 `buffer` 由 `operation` 持有，在 `finish` 確認完成前不會移動或釋放。
        let result = unsafe {
            ReadFile(
                self.handle.raw(),
                Some(&mut operation.buffer),
                None,
                Some(&raw mut *operation.state),
            )
        };
        Self::started(operation, result)
    }

    fn start_write(&self, operation: &mut Operation) -> LinkResult<()> {
        Self::reset(operation);
        // SAFETY: 同 `start_read`。
        let result = unsafe {
            WriteFile(
                self.handle.raw(),
                Some(&operation.buffer),
                None,
                Some(&raw mut *operation.state),
            )
        };
        Self::started(operation, result)
    }

    /// 控制要求；`reads` 為真時結果寫回同一個緩衝區。
    fn start_control(&self, code: u32, reads: bool, operation: &mut Operation) -> LinkResult<()> {
        Self::reset(operation);
        let size = u32::try_from(operation.buffer.len()).unwrap_or(0);
        let data = operation.buffer.as_mut_ptr().cast::<c_void>();
        // SAFETY: 同 `start_read`；大小與緩衝區一致。HID 類別驅動程式規定輸入與輸出使用同一塊緩衝區。
        let result = unsafe {
            DeviceIoControl(
                self.handle.raw(),
                code,
                Some(data.cast_const()),
                size,
                reads.then_some(data),
                if reads { size } else { 0 },
                None,
                Some(&raw mut *operation.state),
            )
        };
        Self::started(operation, result)
    }

    /// 等操作真正結束並回傳位元組數。`cancel` 為真時先要求取消。
    ///
    /// 核心保證被取消的 I/O 也會完成，因此回傳後緩衝區才可以重複使用或釋放。
    fn finish(&self, operation: &mut Operation, cancel: bool) -> LinkResult<usize> {
        if !operation.running {
            return Err(LinkError::Failed);
        }
        let mut count = 0;
        // SAFETY: 控制代碼與 `state` 有效，且這個操作仍在進行或剛完成。
        let result = unsafe {
            if cancel {
                let _ = CancelIoEx(self.handle.raw(), Some(&raw const *operation.state));
            }
            GetOverlappedResult(
                self.handle.raw(),
                &raw const *operation.state,
                &raw mut count,
                true,
            )
        };
        operation.running = false;
        match result {
            Ok(()) => Ok(usize::try_from(count).unwrap_or(0)),
            Err(_) => Err(LinkError::Failed),
        }
    }

    /// 完成一次要求；逾時或程式結束時取消。
    fn complete(
        &self,
        operation: &mut Operation,
        cancel: Option<&Cancel>,
        wait_ms: u64,
    ) -> LinkResult<usize> {
        match wait_any(cancel, &[operation.event.raw()], wait_ms) {
            Waited::Ready(_) => self.finish(operation, false),
            Waited::TimedOut => {
                let _ = self.finish(operation, true);
                Err(LinkError::Failed)
            }
            Waited::Cancelled => {
                let _ = self.finish(operation, true);
                Err(LinkError::Cancelled)
            }
        }
    }

    /// 送出一份報告或控制要求並等待結果，回傳緩衝區。
    fn control(
        &self,
        code: u32,
        reads: bool,
        buffer: Vec<u8>,
        cancel: Option<&Cancel>,
        wait_ms: u64,
    ) -> LinkResult<Vec<u8>> {
        let mut operation = Operation::new(buffer).ok_or(LinkError::Failed)?;
        self.start_control(code, reads, &mut operation)?;
        self.complete(&mut operation, cancel, wait_ms)?;
        Ok(operation.buffer)
    }

    fn write(&self, buffer: Vec<u8>, cancel: Option<&Cancel>, wait_ms: u64) -> LinkResult<()> {
        let mut operation = Operation::new(buffer).ok_or(LinkError::Failed)?;
        self.start_write(&mut operation)?;
        self.complete(&mut operation, cancel, wait_ms).map(|_| ())
    }

    /// 讀取 USB 字串；裝置沒有提供時為 `None`。
    fn text(&self, code: u32) -> Option<String> {
        let bytes = self
            .control(code, true, vec![0; 254], None, STANDARD_MS)
            .ok()?;
        let wide: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|c| *c != 0)
            .collect();
        let text = String::from_utf16(&wide).ok()?.trim().to_string();
        (!text.is_empty()).then_some(text)
    }

    fn set_input_buffers(&self, count: u32) {
        let buffer = count.to_ne_bytes().to_vec();
        // 失敗時沿用系統預設的佇列長度
        let _ = self.control(IOCTL_SET_INPUT_BUFFERS, false, buffer, None, STANDARD_MS);
    }
}

pub(super) enum Waited {
    Ready(usize),
    TimedOut,
    Cancelled,
}

/// 等待任一事件；`cancel` 永遠排第一個。
pub(super) fn wait_any(cancel: Option<&Cancel>, events: &[HANDLE], wait_ms: u64) -> Waited {
    let offset = u32::from(cancel.is_some());
    let handles: Vec<HANDLE> = cancel
        .map(Cancel::raw)
        .into_iter()
        .chain(events.iter().copied())
        .collect();
    let wait = u32::try_from(wait_ms).unwrap_or(u32::MAX - 1);
    // SAFETY: 所有控制代碼在呼叫期間由呼叫端持有；數量遠低於系統上限 64。
    let result = unsafe { WaitForMultipleObjects(&handles, false, wait) };
    if result == WAIT_TIMEOUT {
        return Waited::TimedOut;
    }
    let index = result.0.wrapping_sub(WAIT_OBJECT_0.0);
    match index.checked_sub(offset) {
        None => Waited::Cancelled,
        Some(i) if usize::try_from(i).is_ok_and(|i| i < events.len()) => {
            Waited::Ready(usize::try_from(i).unwrap_or(0))
        }
        // 等待失敗：不再等這部裝置
        Some(_) => Waited::TimedOut,
    }
}

/// 同一部裝置的一個集合與它的長期讀取。
struct Member {
    pipe: Pipe,
    read: Option<Operation>,
    collection: Arc<Collection>,
}

/// 與一部裝置的通道：依報告 ID 選擇集合，所有等待都受時限與結束訊號約束。
struct HidLink {
    members: Vec<Member>,
    cancel: Arc<Cancel>,
    clock: Instant,
    deadline_ms: u64,
}

impl HidLink {
    /// 這次最多還能等多久。
    fn allowance(&self, wait_ms: u64) -> LinkResult<u64> {
        if self.cancel.is_set() {
            return Err(LinkError::Cancelled);
        }
        let left = self.deadline_ms.saturating_sub(self.now_ms());
        if left == 0 {
            return Err(LinkError::OutOfTime);
        }
        Ok(wait_ms.min(left))
    }

    /// 找出宣告過這個報告 ID 的集合，並把報告補零到規定長度。
    fn route(
        &self,
        report: &[u8],
        declared: impl Fn(&HidInterface) -> (&[u8], u16),
    ) -> LinkResult<(&Pipe, Vec<u8>)> {
        let id = report.first().ok_or(LinkError::Failed)?;
        let (pipe, len) = self
            .members
            .iter()
            .find_map(|m| {
                let (ids, len) = declared(&m.collection.hid);
                ids.contains(id).then_some((&m.pipe, usize::from(len)))
            })
            .ok_or(LinkError::Failed)?;
        fit(report, len).map(|buffer| (pipe, buffer))
    }

    fn write_control(
        &self,
        code: u32,
        report: &[u8],
        declared: impl Fn(&HidInterface) -> (&[u8], u16),
    ) -> LinkResult<()> {
        let wait = self.allowance(REQUEST_MS)?;
        let (pipe, buffer) = self.route(report, declared)?;
        pipe.control(code, false, buffer, Some(&self.cancel), wait)
            .map(|_| ())
    }

    fn read_control(
        &self,
        code: u32,
        id: u8,
        declared: impl Fn(&HidInterface) -> (&[u8], u16),
    ) -> LinkResult<Vec<u8>> {
        let wait = self.allowance(REQUEST_MS)?;
        let (pipe, buffer) = self.route(&[id], declared)?;
        pipe.control(code, true, buffer, Some(&self.cancel), wait)
    }
}

/// 補零到規定長度；放不下的內容不能悄悄截斷。
fn fit(report: &[u8], len: usize) -> LinkResult<Vec<u8>> {
    let mut buffer = report.to_vec();
    if buffer.iter().skip(len).any(|b| *b != 0) || len == 0 {
        return Err(LinkError::Failed);
    }
    buffer.resize(len, 0);
    Ok(buffer)
}

fn outputs(hid: &HidInterface) -> (&[u8], u16) {
    (&hid.output_ids, hid.output_len)
}

fn features(hid: &HidInterface) -> (&[u8], u16) {
    (&hid.feature_ids, hid.feature_len)
}

fn inputs(hid: &HidInterface) -> (&[u8], u16) {
    (&hid.input_ids, hid.input_len)
}

impl Link for HidLink {
    fn now_ms(&self) -> u64 {
        elapsed_ms(self.clock)
    }

    fn renew(&mut self, budget_ms: u64) {
        self.deadline_ms = self.now_ms().saturating_add(budget_ms);
    }

    fn pause(&mut self, ms: u64) -> LinkResult<()> {
        let wait = self.allowance(ms)?;
        match wait_any(Some(&self.cancel), &[], wait) {
            Waited::Cancelled => Err(LinkError::Cancelled),
            _ if wait < ms => Err(LinkError::OutOfTime),
            _ => Ok(()),
        }
    }

    fn send(&mut self, report: &[u8]) -> LinkResult<()> {
        let wait = self.allowance(REQUEST_MS)?;
        let (pipe, buffer) = self.route(report, outputs)?;
        pipe.write(buffer, Some(&self.cancel), wait)
    }

    /// 不受程式結束的訊號影響；最多等 [`CLOSE_MS`]，結束時不會拖太久。
    fn send_last(&mut self, report: &[u8]) -> LinkResult<()> {
        let (pipe, buffer) = self.route(report, outputs)?;
        pipe.write(buffer, None, CLOSE_MS)
    }

    fn send_control(&mut self, report: &[u8]) -> LinkResult<()> {
        self.write_control(IOCTL_SET_OUTPUT_REPORT, report, outputs)
    }

    fn receive(&mut self, wait_ms: u64) -> LinkResult<Option<Vec<u8>>> {
        let wait = self.allowance(wait_ms)?;
        let mut events = Vec::with_capacity(self.members.len());
        let mut sources = Vec::with_capacity(self.members.len());
        for (index, member) in self.members.iter_mut().enumerate() {
            let Some(read) = member.read.as_mut() else {
                continue;
            };
            if !read.running {
                member.pipe.start_read(read)?;
            }
            events.push(read.event.raw());
            sources.push(index);
        }
        if events.is_empty() {
            return Err(LinkError::Failed);
        }
        match wait_any(Some(&self.cancel), &events, wait) {
            Waited::Cancelled => Err(LinkError::Cancelled),
            // 讀取留著繼續等，下次再收
            Waited::TimedOut => Ok(None),
            Waited::Ready(which) => {
                let Some(member) = sources.get(which).and_then(|i| self.members.get_mut(*i)) else {
                    return Err(LinkError::Failed);
                };
                let Some(read) = member.read.as_mut() else {
                    return Err(LinkError::Failed);
                };
                let count = member.pipe.finish(read, false)?;
                Ok(Some(
                    read.buffer.get(..count).unwrap_or(&read.buffer).to_vec(),
                ))
            }
        }
    }

    fn set_feature(&mut self, report: &[u8]) -> LinkResult<()> {
        self.write_control(IOCTL_SET_FEATURE, report, features)
    }

    fn get_feature(&mut self, id: u8) -> LinkResult<Vec<u8>> {
        self.read_control(IOCTL_GET_FEATURE, id, features)
    }

    fn get_input(&mut self, id: u8) -> LinkResult<Vec<u8>> {
        self.read_control(IOCTL_GET_INPUT_REPORT, id, inputs)
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        // 核心仍可能寫入緩衝區：先取消並等它結束，欄位才能釋放
        if let Some(read) = self.read.as_mut().filter(|read| read.running) {
            let _ = self.pipe.finish(read, true);
        }
    }
}

fn elapsed_ms(clock: Instant) -> u64 {
    u64::try_from(clock.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// 引擎所需的作業系統功能。
pub(super) struct HidHost<'a> {
    pub(super) list: &'a HidList,
    pub(super) cancel: &'a Arc<Cancel>,
    pub(super) clock: Instant,
}

impl HidHost<'_> {
    fn collection(&self, index: usize) -> Option<&Arc<Collection>> {
        self.list.current.get(index)
    }
}

impl Host for HidHost<'_> {
    fn now_ms(&self) -> u64 {
        elapsed_ms(self.clock)
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.is_set()
    }

    fn open(&mut self, members: &[usize], access: Access, budget_ms: u64) -> Option<Box<dyn Link>> {
        let (rights, buffers) = match access {
            Access::FeatureOnly => (0, 0),
            Access::ReadAndFeature => (GENERIC_READ.0, TALK_BUFFERS),
            Access::Listen | Access::Standby => (GENERIC_READ.0, LISTEN_BUFFERS),
            Access::Converse => (GENERIC_READ.0 | GENERIC_WRITE.0, TALK_BUFFERS),
        };
        let mut opened = Vec::with_capacity(members.len());
        for index in members {
            let collection = Arc::clone(self.collection(*index)?);
            let is_serial = collection.hid.bus == Bus::Serial;
            let pipe = if is_serial {
                Pipe::open_serial(&collection.path)?
            } else {
                Pipe::open(&collection.path, rights)?
            };
            let read = if buffers > 0 && collection.hid.input_len > 0 {
                if !is_serial {
                    pipe.set_input_buffers(buffers);
                }
                let buffer = vec![0; usize::from(collection.hid.input_len)];
                Some(Operation::new(buffer)?)
            } else {
                None
            };
            opened.push(Member {
                pipe,
                read,
                collection,
            });
        }
        Some(Box::new(HidLink {
            members: opened,
            cancel: Arc::clone(self.cancel),
            clock: self.clock,
            deadline_ms: self.now_ms().saturating_add(budget_ms),
        }))
    }

    fn standard_battery(&mut self, member: usize) -> Option<Snapshot> {
        let collection = self.collection(member)?;
        let data = Preparsed::read(&collection.path)?;
        let pipe = Pipe::open(&collection.path, 0)?;
        let mut snapshot = Snapshot::default();
        let mut reports: Vec<(ReportKind, u8)> = Vec::new();
        for field in &collection.hid.battery {
            if !reports.contains(&(field.kind, field.report)) {
                reports.push((field.kind, field.report));
            }
        }
        for (kind, id) in reports {
            let (code, len) = match kind {
                ReportKind::Input => (IOCTL_GET_INPUT_REPORT, collection.hid.input_len),
                ReportKind::Feature => (IOCTL_GET_FEATURE, collection.hid.feature_len),
            };
            let Ok(request) = fit(&[id], usize::from(len)) else {
                continue;
            };
            let reply = pipe.control(code, true, request, Some(self.cancel), STANDARD_MS);
            let Some(mut report) = reply.ok().filter(|r| !standard::is_blank(r)) else {
                continue;
            };
            for field in &collection.hid.battery {
                if (field.kind, field.report) == (kind, id) {
                    if let Some(value) = data.value(field, &report) {
                        snapshot.values.push((*field, value));
                    }
                }
            }
            let declared = collection
                .power_flags
                .iter()
                .filter(|(k, r, _)| (*k, *r) == (kind, id))
                .map(|(_, _, usage)| *usage);
            snapshot.flags_declared.extend(declared);
            for usage in data.pressed(kind, standard::BATTERY_PAGE, &mut report) {
                if snapshot.flags_declared.contains(&usage) {
                    snapshot.flags_set.push(usage);
                }
            }
        }
        (!snapshot.values.is_empty()).then_some(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 靠名稱分辨的接收器沒讀到名稱時要再讀；不需要名稱的產品不必。
    #[test]
    fn a_missing_name_is_read_again_only_when_it_matters() {
        let path = |id: &str| format!(r"\\?\hid#{id}&mi_01#7&1&0&0000#{{guid}}");
        let hid = |id: &str| HidInterface::from_path(&path(id)).expect("路徑");
        let mut dongle = hid("vid_36b0&pid_3002");
        assert!(lacks_name(&dongle));
        dongle.product_text = Some("Wireless 2.4G Dongle".to_string());
        assert!(!lacks_name(&dongle));
        assert!(!lacks_name(&hid("vid_1234&pid_5678")));
    }

    #[test]
    fn found_devices_are_counted_without_their_names() {
        let dongle = (0x36B0, 0x3002);
        let items = [
            (dongle, false, true),
            (dongle, true, true),
            (dongle, false, false),
            ((0x1234, 1), true, true),
        ];
        assert_eq!(
            count_found(items.into_iter()),
            ["36B0:3002 通道 2，打不開 1，有名稱"]
        );
    }

    #[test]
    fn reports_are_padded_but_never_cut_short() {
        assert_eq!(fit(&[1, 2], 4), Ok(vec![1, 2, 0, 0]));
        assert_eq!(fit(&[1, 2, 0, 0], 2), Ok(vec![1, 2]));
        assert_eq!(fit(&[1, 2, 3], 2), Err(LinkError::Failed));
        assert_eq!(fit(&[1], 0), Err(LinkError::Failed));
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateNamedPipeW(
            name: *const u16,
            open_mode: u32,
            pipe_mode: u32,
            instances: u32,
            out_size: u32,
            in_size: u32,
            timeout: u32,
            security: *const c_void,
        ) -> HANDLE;
    }

    /// 以具名管道代替裝置，驗證重疊 I/O 的時限、取消與釋放。
    fn fake_device(name: &str) -> (std::fs::File, HidList) {
        use std::os::windows::io::FromRawHandle;
        const DUPLEX: u32 = 3;
        let path: Vec<u16> = format!(r"\\.\pipe\deskkit-{}-{name}", std::process::id())
            .encode_utf16()
            .chain([0])
            .collect();
        // SAFETY: 名稱以 NUL 結尾；其餘為純數值。
        let server =
            unsafe { CreateNamedPipeW(path.as_ptr(), DUPLEX, 0, 1, 64, 64, 0, std::ptr::null()) };
        assert!(!server.is_invalid());
        // SAFETY: 剛取得的控制代碼交由 `File` 獨自持有。
        let server = unsafe { std::fs::File::from_raw_handle(server.0) };
        let collection = Collection {
            hid: HidInterface {
                input_ids: vec![7],
                output_ids: vec![6],
                input_len: 8,
                output_len: 8,
                ..HidInterface::default()
            },
            path,
            power_flags: Vec::new(),
        };
        let list = HidList {
            known: HashMap::new(),
            current: vec![Arc::new(collection)],
            names_too: false,
            skipped: Vec::new(),
        };
        (server, list)
    }

    #[test]
    fn overlapped_io_honours_time_limits_and_cancellation() {
        use std::io::{Read, Write};
        let (mut device, list) = fake_device("talk");
        let cancel = Arc::new(Cancel::new().expect("事件"));
        let mut host = HidHost {
            list: &list,
            cancel: &cancel,
            clock: Instant::now(),
        };
        let mut link = host.open(&[0], Access::Converse, 2_000).expect("開啟");

        // 沒有報告時準時返回，而且之後到達的報告不會遺失
        assert_eq!(link.receive(30), Ok(None));
        device.write_all(&[7, 1, 2, 3, 4, 5, 6, 7]).expect("寫入");
        assert_eq!(link.receive(500), Ok(Some(vec![7, 1, 2, 3, 4, 5, 6, 7])));

        // 補零送出；沒有宣告的報告 ID 不送
        assert_eq!(link.send(&[6, 0x55]), Ok(()));
        let mut seen = [0; 8];
        device.read_exact(&mut seen).expect("讀取");
        assert_eq!(seen, [6, 0x55, 0, 0, 0, 0, 0, 0]);
        assert_eq!(link.send(&[9, 1]), Err(LinkError::Failed));

        // 分配到的時間用完
        link.renew(40);
        let start = Instant::now();
        assert_eq!(link.receive(5_000), Ok(None));
        assert_eq!(link.receive(5_000), Err(LinkError::OutOfTime));
        assert!(start.elapsed().as_millis() < 1_000);

        // 結束訊號立即打斷等待
        link.renew(10_000);
        let start = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(30));
                cancel.0.signal();
            });
            assert_eq!(link.receive(8_000), Err(LinkError::Cancelled));
        });
        assert!(start.elapsed().as_millis() < 1_000);

        // 讀取仍在等待時釋放：先取消再釋放緩衝區
        let start = Instant::now();
        drop(link);
        assert!(start.elapsed().as_millis() < 1_000);
    }

    #[test]
    fn an_unplugged_device_fails_instead_of_waiting() {
        let (device, list) = fake_device("gone");
        let cancel = Arc::new(Cancel::new().expect("事件"));
        let mut host = HidHost {
            list: &list,
            cancel: &cancel,
            clock: Instant::now(),
        };
        let mut link = host.open(&[0], Access::Listen, 2_000).expect("開啟");
        drop(device);
        assert_eq!(link.receive(1_000), Err(LinkError::Failed));
        drop(link);
        assert!(host.open(&[0], Access::Listen, 2_000).is_none());
    }

    /// 在這台電腦上只列舉，不開啟讀寫、不送出任何報告；第二次使用快取，應該更快。
    #[test]
    fn enumerating_this_computer_is_quick_and_read_only() {
        let mut list = HidList::default();
        let first = Instant::now();
        list.refresh(true);
        let (first, count) = (first.elapsed(), list.interfaces().len());
        let second = Instant::now();
        list.refresh(true);
        let second = second.elapsed();
        println!("{count} 個 HID 集合：第一次 {first:?}、第二次 {second:?}");
        assert_eq!(list.interfaces().len(), count);
        assert!(first.as_secs() < 10 && second.as_secs() < 5);
        for hid in list.interfaces() {
            let empty = hid.input_len == 0 && hid.output_len == 0 && hid.feature_len == 0;
            assert!(empty || hid.usage_page != 0, "{hid:?}");
        }
    }
}
