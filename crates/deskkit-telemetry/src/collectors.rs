//! 免管理員權限 Windows 原生系統採集器（PDH / `GlobalMemoryStatusEx` / `GetIfTable2` + `GetBestRoute2` / `GetSystemPowerStatus`）。
//!
//! 已依架構守則 v2.0 落實：
//! - `GetIfTable2` 檢查 `HardwareInterface` 且排除 `FilterInterface`（杜絕 NDIS LWF 雙重計數）
//! - 以 `InterfaceLuid` 為 Key 逐介面算差值（防止網卡增減產生虛假尖峰）
//! - 採 `GetBestRoute2` 判定預設路由主網卡並同步取得本機 `IPv4`
//! - `MIB_IF_TABLE2` 以 RAII Guard 確保永遠呼叫 `FreeMibTable`
//! - 採集 CPU 即時頻率 (`Processor Frequency` × `% Processor Performance`)

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskkit_common::{
    AudioSnapshot, BatterySnapshot, CpuSnapshot, DiskSnapshot, DiskVolumeSnapshot, GpuSnapshot,
    MaskedTelemetryBatch, MemorySnapshot, NetworkSnapshot, PerformanceBatch, SystemSnapshot,
};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
    DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3, IDXGIFactory1,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetBestRoute2, GetIfTable2, MIB_IF_ROW2, MIB_IF_TABLE2, MIB_IPFORWARD_ROW2,
};
use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows::Win32::Networking::WinSock::{AF_INET, IN_ADDR, SOCKADDR_IN, SOCKADDR_INET};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW,
    GetDriveTypeW, GetLogicalDrives, OPEN_EXISTING,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
    PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
    PdhGetFormattedCounterArrayW, PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows::Win32::System::Power::{
    BATTERY_INFORMATION, BATTERY_QUERY_INFORMATION, BatteryInformation, GUID_DEVICE_BATTERY,
    GetSystemPowerStatus, IOCTL_BATTERY_QUERY_INFORMATION, IOCTL_BATTERY_QUERY_TAG,
    SYSTEM_POWER_STATUS,
};
use windows::Win32::System::SystemInformation::{
    GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::System::Threading::GetActiveProcessorCount;
use windows::core::{Interface, PCWSTR, w};

use crate::WirelessCollector;
use crate::hub::TelemetryProvider;
use crate::perf_collectors::PerformanceCollectors;
use crate::volume_watch::{VolumeSignal, WatchedEndpoint};

/// `ALL_PROCESSOR_GROUPS` Win32 常數 (`0xFFFF`)。
const ALL_PROCESSOR_GROUPS: u16 = 0xFFFF;
/// `IF_TYPE_SOFTWARE_LOOPBACK` (24) 與 `IF_TYPE_TUNNEL` (131) 過濾常數。
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const IF_TYPE_TUNNEL: u32 = 131;

/// `MIB_IF_ROW2.InterfaceAndOperStatusFlags` 位元旗標（對應 Windows `netioapi.h` 位元欄位）。
const FLAG_HARDWARE_INTERFACE: u8 = 0x01;
const FLAG_FILTER_INTERFACE: u8 = 0x02;

/// `MIB_IF_TABLE2` RAII 守護結構，保證任何提前返回路徑皆會釋放系統配置表記憶體。
struct MibIfTableGuard(*mut MIB_IF_TABLE2);

impl MibIfTableGuard {
    fn query() -> Option<Self> {
        let mut table_ptr = std::ptr::null_mut();
        // SAFETY: `GetIfTable2` 配置系統 MIB 表，由 `Self::drop` 保證呼叫 `FreeMibTable`。
        let status = unsafe { GetIfTable2(&raw mut table_ptr) };
        if status.is_err() || table_ptr.is_null() {
            None
        } else {
            Some(Self(table_ptr))
        }
    }

    fn rows(&self) -> &[MIB_IF_ROW2] {
        // SAFETY: `self.0` 由成功的 `GetIfTable2` 回傳，`NumEntries` 為 `Table` 陣列的合法長度。
        unsafe {
            let table = &*self.0;
            let count = usize::try_from(table.NumEntries).unwrap_or(0);
            std::slice::from_raw_parts(table.Table.as_ptr(), count)
        }
    }
}

impl Drop for MibIfTableGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: 釋放由 `GetIfTable2` 分配之系統 MIB 記憶體。
            unsafe {
                FreeMibTable(self.0.cast());
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

/// RAII 封裝的 Windows PDH CPU 查詢器（`% Processor Utility` + 基礎頻率 + `% Processor Performance`）。
struct PdhCpuQuery {
    query: PDH_HQUERY,
    utility_counter: PDH_HCOUNTER,
    base_freq_counter: Option<PDH_HCOUNTER>,
    perf_pct_counter: Option<PDH_HCOUNTER>,
    primed: bool,
}

impl PdhCpuQuery {
    fn try_open() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        let mut utility_counter = PDH_HCOUNTER::default();
        let mut base_freq_counter = PDH_HCOUNTER::default();
        let mut perf_pct_counter = PDH_HCOUNTER::default();

        // SAFETY: 所有 PDH 呼叫皆傳入有效指標與靜態寬字串；若主計數器失敗則立即釋放 `query`。
        unsafe {
            if PdhOpenQueryW(PCWSTR::null(), 0, &raw mut query) != 0 {
                return None;
            }
            let status = PdhAddEnglishCounterW(
                query,
                w!(r"\Processor Information(_Total)\% Processor Utility"),
                0,
                &raw mut utility_counter,
            );
            if status != 0 {
                let _ = PdhCloseQuery(query);
                return None;
            }

            let has_base_freq = PdhAddEnglishCounterW(
                query,
                w!(r"\Processor Information(_Total)\Processor Frequency"),
                0,
                &raw mut base_freq_counter,
            ) == 0;
            let has_perf_pct = PdhAddEnglishCounterW(
                query,
                w!(r"\Processor Information(_Total)\% Processor Performance"),
                0,
                &raw mut perf_pct_counter,
            ) == 0;

            // PDH 差值型計數器需先預採一次基線
            let _ = PdhCollectQueryData(query);

            Some(Self {
                query,
                utility_counter,
                base_freq_counter: has_base_freq.then_some(base_freq_counter),
                perf_pct_counter: has_perf_pct.then_some(perf_pct_counter),
                primed: true,
            })
        }
    }

    fn sample(&mut self) -> Option<(f32, u32)> {
        if !self.primed {
            return None;
        }
        // SAFETY: `self.query` 與所有 counter 控制代碼在 `Drop` 前保證有效。
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let util = read_pdh_double(self.utility_counter)?.clamp(0.0, 100.0);
            let base_mhz: f64 = self
                .base_freq_counter
                .and_then(|c| read_pdh_double(c))
                .unwrap_or(0.0);
            let perf_pct: f64 = self
                .perf_pct_counter
                .and_then(|c| read_pdh_double(c))
                // 讀不到效能百分比時不把基準時脈當成目前時脈，以 0（未知）表示
                .unwrap_or(0.0);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let freq_mhz = if base_mhz > 0.0 {
                (base_mhz * (perf_pct / 100.0)).max(0.0).round() as u32
            } else {
                0
            };
            #[allow(clippy::cast_possible_truncation)]
            Some((util as f32, freq_mhz))
        }
    }
}

unsafe fn read_pdh_double(counter: PDH_HCOUNTER) -> Option<f64> {
    let mut value = PDH_FMT_COUNTERVALUE::default();
    // SAFETY: 由已確認有效之 `PdhCpuQuery` 呼叫並傳入合法可變指標。
    unsafe {
        if PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, None, &raw mut value) == 0 {
            Some(value.Anonymous.doubleValue)
        } else {
            None
        }
    }
}

impl Drop for PdhCpuQuery {
    fn drop(&mut self) {
        if !self.query.is_invalid() {
            // SAFETY: 釋放由 `PdhOpenQueryW` 建立之查詢控制代碼。
            unsafe {
                let _ = PdhCloseQuery(self.query);
            }
            self.query = PDH_HQUERY::default();
        }
    }
}

/// RAII 封裝的 Windows PDH GPU 引擎使用率查詢器（`\GPU Engine(*)\Utilization Percentage`）。
///
/// 與 Windows 工作管理員相同：將各行程之同類引擎（`engtype_3D`、`engtype_Copy`、`engtype_VideoDecode`、`engtype_Compute` 等）
/// 依實體顯卡＋引擎類型分桶加總後取最大值，忠實反映當下 GPU 總體負載且無須管理員權限。
struct PdhGpuQuery {
    query: PDH_HQUERY,
    engine_counter: PDH_HCOUNTER,
    primed: bool,
}

impl PdhGpuQuery {
    fn try_open() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        let mut engine_counter = PDH_HCOUNTER::default();
        // SAFETY: 傳入合法指標與靜態寬字串；失敗時立即關閉 `query`。
        unsafe {
            if PdhOpenQueryW(PCWSTR::null(), 0, &raw mut query) != 0 {
                return None;
            }
            let status = PdhAddEnglishCounterW(
                query,
                w!(r"\GPU Engine(*)\Utilization Percentage"),
                0,
                &raw mut engine_counter,
            );
            if status != 0 {
                let _ = PdhCloseQuery(query);
                return None;
            }
            let _ = PdhCollectQueryData(query);
            Some(Self {
                query,
                engine_counter,
                primed: true,
            })
        }
    }

    fn sample_utilization_pct(&mut self) -> Option<f32> {
        if !self.primed {
            return None;
        }
        // SAFETY: `self.query` 與 `self.engine_counter` 在 `Drop` 前維持有效；以兩階段呼叫配置足夠緩衝區讀取陣列。
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let mut buf_size: u32 = 0;
            let mut item_count: u32 = 0;
            let first = PdhGetFormattedCounterArrayW(
                self.engine_counter,
                PDH_FMT_DOUBLE,
                &raw mut buf_size,
                &raw mut item_count,
                None,
            );
            // 讀不到任何引擎實例是「未知」，不是閒置的 0%
            if first != PDH_MORE_DATA || buf_size == 0 {
                return None;
            }
            let item_size = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>().max(1);
            let slots = (buf_size as usize).div_ceil(item_size) + 1;
            let mut buf: Vec<PDH_FMT_COUNTERVALUE_ITEM_W> =
                vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); slots];
            let second = PdhGetFormattedCounterArrayW(
                self.engine_counter,
                PDH_FMT_DOUBLE,
                &raw mut buf_size,
                &raw mut item_count,
                Some(buf.as_mut_ptr()),
            );
            if second != 0 {
                return None;
            }
            let valid_count = (item_count as usize).min(buf.len());
            let mut buckets: HashMap<String, f64> = HashMap::new();
            let mut readable = false;
            for item in &buf[..valid_count] {
                if item.FmtValue.CStatus != 0 {
                    continue;
                }
                let val = item.FmtValue.Anonymous.doubleValue;
                if !val.is_finite() {
                    continue;
                }
                readable = true;
                if val <= 0.0 {
                    continue;
                }
                let inst = item.szName.to_string().unwrap_or_default();
                let key = gpu_engine_bucket_key(&inst);
                *buckets.entry(key).or_insert(0.0) += val;
            }
            if !readable {
                return None;
            }
            let peak = buckets
                .into_values()
                .fold(0.0_f64, f64::max)
                .clamp(0.0, 100.0);
            #[allow(clippy::cast_possible_truncation)]
            Some(peak as f32)
        }
    }
}

impl Drop for PdhGpuQuery {
    fn drop(&mut self) {
        if !self.query.is_invalid() {
            // SAFETY: 釋放由 `PdhOpenQueryW` 建立之 GPU 查詢控制代碼。
            unsafe {
                let _ = PdhCloseQuery(self.query);
            }
            self.query = PDH_HQUERY::default();
        }
    }
}

/// 由 PDH `GPU Engine` 實例名稱萃取 `(phys_X, engtype_Y)` 分桶鍵值（例：`phys_0|3D`）。
fn gpu_engine_bucket_key(instance_name: &str) -> String {
    let phys = instance_name.find("phys_").map_or("0", |p| {
        let rest = &instance_name[p + 5..];
        rest.split('_').next().unwrap_or("0")
    });
    let eng_type = instance_name
        .find("engtype_")
        .map_or("3D", |p| &instance_name[p + 8..]);
    format!("{phys}|{eng_type}")
}

/// 透過原生 DXGI 查詢主要實體顯示卡之友善名稱與即時 VRAM 用量（免管理員權限，自動排除軟體渲染器）。
fn query_primary_gpu_vram() -> Option<(String, u64, u64)> {
    // SAFETY: 標準只讀 DXGI 1.4 介面查詢，僅列舉本機顯示卡並查詢 VRAM 統計。
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut best: Option<(String, u64, u64)> = None;
        let mut idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(idx) {
            idx += 1;
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            #[allow(clippy::cast_sign_loss)]
            if (desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0 {
                continue;
            }
            let total_dedicated = desc.DedicatedVideoMemory as u64;
            let name = decode_utf16_null_terminated(&desc.Description)
                .trim()
                .to_string();
            let (used_bytes, total_bytes) = if let Ok(adapter3) = adapter.cast::<IDXGIAdapter3>() {
                let mut mem_info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                if adapter3
                    .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &raw mut mem_info)
                    .is_ok()
                {
                    let total = if total_dedicated > 0 {
                        total_dedicated
                    } else {
                        mem_info.Budget
                    };
                    (mem_info.CurrentUsage, total)
                } else {
                    (0, 0)
                }
            } else {
                // 用量讀不到時總量也回報 0（未知），不寫成「已用 0」
                (0, 0)
            };

            let replace = best
                .as_ref()
                .is_none_or(|(_, _, prev_total)| total_bytes > *prev_total);
            if replace {
                best = Some((clean_gpu_adapter_name(&name), used_bytes, total_bytes));
            }
        }
        best
    }
}

/// 精簡常見顯示卡冗長字樣（例：`NVIDIA GeForce RTX 4070` -> `RTX 4070`）以契合桌面卡片窄版面。
pub(crate) fn clean_gpu_adapter_name(raw: &str) -> String {
    let trimmed = raw.trim();
    for prefix in [
        "NVIDIA GeForce ",
        "NVIDIA ",
        "AMD Radeon(TM) ",
        "AMD Radeon ",
        "Intel(R) ",
        "Intel ",
    ] {
        if let Some(short) = trimmed.strip_prefix(prefix) {
            return short.trim().to_string();
        }
    }
    if trimmed.is_empty() {
        "GPU".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 單一網卡之累計位元組基線（以 `InterfaceLuid.Value` 為 Key 獨立追蹤，消除介面熱插拔尖峰）。
#[derive(Debug, Clone, Copy)]
struct InterfaceCounters {
    in_octets: u64,
    out_octets: u64,
}

/// 逐介面網路流量基線表（含 5 秒預設路由快取，避免每秒重複執行核心路由查詢）。
#[derive(Default)]
struct NetworkBaseline {
    sampled_at: Option<Instant>,
    per_luid: HashMap<u64, InterfaceCounters>,
    cached_route: Option<(Instant, u64, Option<String>)>,
}

/// 透過 `GetBestRoute2` 查詢預設路由（`1.1.1.1`）對應之主網卡 `InterfaceLuid` 與本機 `IPv4`。
fn query_default_route_interface() -> Option<(u64, Option<String>)> {
    let mut dest = SOCKADDR_INET::default();
    dest.Ipv4 = SOCKADDR_IN {
        sin_family: AF_INET,
        sin_port: 0,
        sin_addr: IN_ADDR {
            S_un: windows::Win32::Networking::WinSock::IN_ADDR_0 {
                S_addr: u32::from_ne_bytes([1, 1, 1, 1]),
            },
        },
        sin_zero: [0; 8],
    };

    let mut best_route = MIB_IPFORWARD_ROW2::default();
    let mut best_source = SOCKADDR_INET::default();

    // SAFETY: 所有輸入/輸出結構均已零初始化並傳遞有效指標，為唯讀核心路由查詢。
    let err = unsafe {
        GetBestRoute2(
            None,
            0,
            None,
            &raw const dest,
            0,
            &raw mut best_route,
            &raw mut best_source,
        )
    };
    if err.is_err() {
        return None;
    }

    // SAFETY: `InterfaceLuid` 為標準 64-bit union，讀取 `.Value` 永遠安全；`best_source` 依 `si_family` 判定。
    unsafe {
        let luid = best_route.InterfaceLuid.Value;
        let ip = if best_source.si_family == AF_INET {
            let octets = best_source.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes();
            let addr = Ipv4Addr::from(octets);
            (!addr.is_unspecified()).then(|| addr.to_string())
        } else {
            None
        };
        Some((luid, ip))
    }
}

/// 主音訊輸出控制命令（免管理員權限，經 Core Audio `IAudioEndpointVolume` 立即生效）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioControlCommand {
    /// 切換主輸出靜音狀態
    ToggleMute,
    /// 相對調整主輸出音量百分比（例如 `+10` 或 `-10`，自動鉗制於 `0..=100`）
    AdjustVolumePercent(i8),
    /// 直接設定絕對音量百分比 (`0..=100`)
    SetVolumePercent(u8),
}

/// 立即執行一次主音訊輸出控制命令並回傳更新後的 [`AudioSnapshot`]。
#[must_use]
pub fn control_master_audio(cmd: AudioControlCommand) -> Option<AudioSnapshot> {
    crate::audio_mixer::control_audio_device(None, cmd).map(|dev| AudioSnapshot {
        volume_pct: dev.volume_pct,
        muted: dev.muted,
    })
}

unsafe fn read_endpoint_audio_snapshot(endpoint: &IAudioEndpointVolume) -> Option<AudioSnapshot> {
    // SAFETY: 呼叫端確保 `endpoint` 為有效 COM 介面指標。
    unsafe {
        let scalar = endpoint.GetMasterVolumeLevelScalar().ok()?;
        let muted = endpoint.GetMute().ok()?.as_bool();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let volume_pct = (scalar.clamp(0.0, 1.0) * 100.0).round() as u8;
        Some(AudioSnapshot { volume_pct, muted })
    }
}

/// RAII 封裝 `SetupDiGetClassDevsW` 控制代碼，確保永遠呼叫 `SetupDiDestroyDeviceInfoList`。
struct DevInfoGuard(HDEVINFO);

impl Drop for DevInfoGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 釋放由 `SetupDiGetClassDevsW` 建立之裝置資訊集。
            unsafe {
                let _ = SetupDiDestroyDeviceInfoList(self.0);
            }
            self.0 = HDEVINFO::default();
        }
    }
}

/// RAII 封裝 Win32 `HANDLE`，確保永遠呼叫 `CloseHandle`。
struct WinHandleGuard(HANDLE);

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

/// 電池硬體健康資訊（透過免提權 `IOCTL_BATTERY_QUERY_INFORMATION` 讀取，快取 5 分鐘）。
#[derive(Debug, Clone, Copy, Default)]
struct BatteryHealthData {
    designed_capacity_mwh: Option<u32>,
    full_charged_capacity_mwh: Option<u32>,
    health_pct: Option<u8>,
    cycle_count: Option<u32>,
}

/// 免提權讀取第一顆實體電池之設計容量、滿電容量、健康度與循環次數（不支援或無電池時回傳空欄位，絕不估算造假）。
#[allow(clippy::too_many_lines)]
fn query_hardware_battery_health() -> BatteryHealthData {
    // SAFETY: 所有 Win32 裝置枚舉與 IOCTL 緩衝區均嚴格檢查大小，且 `DevInfoGuard` / `WinHandleGuard` 保證資源釋放。
    unsafe {
        let battery_guid = GUID_DEVICE_BATTERY;
        let Ok(raw_dev_info) = SetupDiGetClassDevsW(
            Some(&raw const battery_guid),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        ) else {
            return BatteryHealthData::default();
        };
        if raw_dev_info.is_invalid() {
            return BatteryHealthData::default();
        }
        let dev_info = DevInfoGuard(raw_dev_info);

        let mut iface_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: u32::try_from(std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>()).unwrap_or(0),
            ..Default::default()
        };
        if SetupDiEnumDeviceInterfaces(
            dev_info.0,
            None,
            &raw const battery_guid,
            0,
            &raw mut iface_data,
        )
        .is_err()
        {
            return BatteryHealthData::default();
        }

        let mut required_size: u32 = 0;
        let _ = SetupDiGetDeviceInterfaceDetailW(
            dev_info.0,
            &raw const iface_data,
            None,
            0,
            Some(&raw mut required_size),
            None,
        );
        if required_size == 0 || required_size > 4096 {
            return BatteryHealthData::default();
        }

        let mut detail_buf = vec![0u8; usize::try_from(required_size).unwrap_or(0)];
        let detail_ptr = detail_buf
            .as_mut_ptr()
            .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        (*detail_ptr).cbSize =
            u32::try_from(std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>()).unwrap_or(0);

        if SetupDiGetDeviceInterfaceDetailW(
            dev_info.0,
            &raw const iface_data,
            Some(detail_ptr),
            required_size,
            None,
            None,
        )
        .is_err()
        {
            return BatteryHealthData::default();
        }

        let device_path = PCWSTR(std::ptr::addr_of!((*detail_ptr).DevicePath).cast::<u16>());
        let Ok(raw_handle) = CreateFileW(
            device_path,
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) else {
            return BatteryHealthData::default();
        };
        if raw_handle.is_invalid() {
            return BatteryHealthData::default();
        }
        let handle = WinHandleGuard(raw_handle);

        let wait_timeout: u32 = 0;
        let mut battery_tag: u32 = 0;
        let mut bytes_ret: u32 = 0;
        if DeviceIoControl(
            handle.0,
            IOCTL_BATTERY_QUERY_TAG,
            Some((&raw const wait_timeout).cast::<c_void>()),
            u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4),
            Some((&raw mut battery_tag).cast::<c_void>()),
            u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4),
            Some(&raw mut bytes_ret),
            None,
        )
        .is_err()
            || battery_tag == 0
        {
            return BatteryHealthData::default();
        }

        let query = BATTERY_QUERY_INFORMATION {
            BatteryTag: battery_tag,
            InformationLevel: BatteryInformation,
            AtRate: 0,
        };
        let mut info = BATTERY_INFORMATION::default();
        if DeviceIoControl(
            handle.0,
            IOCTL_BATTERY_QUERY_INFORMATION,
            Some((&raw const query).cast::<c_void>()),
            u32::try_from(std::mem::size_of::<BATTERY_QUERY_INFORMATION>()).unwrap_or(0),
            Some((&raw mut info).cast::<c_void>()),
            u32::try_from(std::mem::size_of::<BATTERY_INFORMATION>()).unwrap_or(0),
            Some(&raw mut bytes_ret),
            None,
        )
        .is_err()
        {
            return BatteryHealthData::default();
        }

        let designed = (info.DesignedCapacity > 0).then_some(info.DesignedCapacity);
        let full = (info.FullChargedCapacity > 0).then_some(info.FullChargedCapacity);
        let health_pct = match (designed, full) {
            (Some(d), Some(f)) if d > 0 => {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let pct = ((f64::from(f) / f64::from(d)) * 100.0)
                    .clamp(0.0, 100.0)
                    .round() as u8;
                Some(pct)
            }
            _ => None,
        };
        let cycle_count = (info.CycleCount > 0).then_some(info.CycleCount);
        BatteryHealthData {
            designed_capacity_mwh: designed,
            full_charged_capacity_mwh: full,
            health_pct,
            cycle_count,
        }
    }
}

/// Windows 實體系統遙測提供者（100% 標準使用者免提權）。
pub struct WindowsTelemetryProvider {
    cpu_query: Option<PdhCpuQuery>,
    gpu_query: Option<PdhGpuQuery>,
    logical_cores: u16,
    net_baseline: NetworkBaseline,
    battery_health_cache: Option<(Instant, BatteryHealthData)>,
    wireless: WirelessCollector,
    /// 已經寫入批次的無線電量結果編號
    wireless_seen: u64,
    audio_enumerator: Option<IMMDeviceEnumerator>,
    audio_endpoint: Option<WatchedEndpoint<IAudioEndpointVolume>>,
    /// 音量改變時的通知；`None` 時每一拍讀取
    volume_signal: Option<Arc<VolumeSignal>>,
    /// 快取 `audio_endpoint` 時的 [`crate::audio_mixer::default_output_generation`]
    audio_generation: u64,
    /// 進階效能採集器（各頻道第一次被取樣時才開啟查詢，無人訂閱時零成本）
    performance: PerformanceCollectors,
}

impl Default for WindowsTelemetryProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsTelemetryProvider {
    /// 初始化 Windows 系統遙測採集器。
    #[must_use]
    pub fn new() -> Self {
        Self::with_wireless(WirelessCollector::default())
    }

    /// 使用既有的無線電量採集器（重建其他採集器時不中斷它）。
    #[must_use]
    pub fn with_wireless(wireless: WirelessCollector) -> Self {
        // SAFETY: `GetActiveProcessorCount(ALL_PROCESSOR_GROUPS)` 為純查詢 Win32 API；Core Audio COM 枚舉器於背景執行緒一次建立並複用。
        let (logical_cores, audio_enumerator) = unsafe {
            let count = GetActiveProcessorCount(ALL_PROCESSOR_GROUPS);
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: Option<IMMDeviceEnumerator> =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok();
            (u16::try_from(count).unwrap_or(1), enumerator)
        };
        Self {
            cpu_query: PdhCpuQuery::try_open(),
            gpu_query: PdhGpuQuery::try_open(),
            logical_cores,
            net_baseline: NetworkBaseline::default(),
            battery_health_cache: None,
            wireless,
            wireless_seen: 0,
            audio_enumerator,
            audio_endpoint: None,
            volume_signal: None,
            audio_generation: 0,
            performance: PerformanceCollectors::new(logical_cores),
        }
    }

    /// 主輸出音量在 DeskKit 以外改變時以 `signal` 通知。
    #[must_use]
    pub(crate) fn notify_volume(mut self, signal: Arc<VolumeSignal>) -> Self {
        self.volume_signal = Some(signal);
        self
    }
}

impl TelemetryProvider for WindowsTelemetryProvider {
    fn sample_cpu(&mut self, batch: &mut MaskedTelemetryBatch) {
        // PDH 查詢或取樣失敗時不捏造 0 值快照，讓消費端如實顯示「無法使用」。
        if let Some((util, freq_mhz)) = self.cpu_query.as_mut().and_then(PdhCpuQuery::sample) {
            batch.cpu = Some(CpuSnapshot {
                total_utility_pct: util,
                frequency_mhz: freq_mhz,
                logical_cores: self.logical_cores,
            });
        }
    }

    fn sample_memory(&mut self, batch: &mut MaskedTelemetryBatch) {
        let mut status = MEMORYSTATUSEX {
            dwLength: u32::try_from(std::mem::size_of::<MEMORYSTATUSEX>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: 已正確填寫 `dwLength`，傳入有效可變指標給 `GlobalMemoryStatusEx`。
        let ok = unsafe { GlobalMemoryStatusEx(&raw mut status).is_ok() };
        if ok && status.ullTotalPhys > 0 {
            let total = status.ullTotalPhys;
            let avail = status.ullAvailPhys;
            let used = total.saturating_sub(avail);
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let pct = ((used as f64 / total as f64) * 100.0) as f32;
            batch.memory = Some(MemorySnapshot {
                used_bytes: used,
                total_bytes: total,
                available_bytes: avail,
                used_pct: pct.clamp(0.0, 100.0),
            });
        }
    }

    #[allow(clippy::too_many_lines)]
    fn sample_network(&mut self, batch: &mut MaskedTelemetryBatch) {
        let Some(guard) = MibIfTableGuard::query() else {
            // 查詢失敗不等於沒有連線：不發布快照
            batch.network = None;
            return;
        };

        let now = Instant::now();
        // 間隔太短算不出可信的速率：保留基線，等下一次取樣
        if self
            .net_baseline
            .sampled_at
            .is_some_and(|at| now.duration_since(at).as_secs_f64() <= MIN_RATE_INTERVAL_SECS)
        {
            return;
        }
        let route_fresh = self
            .net_baseline
            .cached_route
            .as_ref()
            .is_some_and(|(at, luid, _)| {
                now.duration_since(*at).as_secs() < 5
                    && self.net_baseline.per_luid.contains_key(luid)
            });
        let (default_luid, local_ipv4) = if route_fresh {
            if let Some((_, luid, ref ip)) = self.net_baseline.cached_route {
                (Some(luid), ip.clone())
            } else {
                (None, None)
            }
        } else {
            let queried = query_default_route_interface();
            if let Some((luid, ref ip)) = queried {
                self.net_baseline.cached_route = Some((now, luid, ip.clone()));
            } else {
                self.net_baseline.cached_route = None;
            }
            (
                queried.as_ref().map(|(luid, _)| *luid),
                queried.and_then(|(_, ip)| ip),
            )
        };

        let mut next_per_luid: HashMap<u64, InterfaceCounters> = HashMap::new();
        let mut primary_name = String::new();
        let mut fallback_name = String::new();
        let mut fallback_traffic: u64 = 0;
        let mut any_up = false;

        for row in guard.rows() {
            if !is_relevant_hardware_interface(row) {
                continue;
            }
            any_up = true;
            // SAFETY: `NET_LUID_LH` 為標準 64-bit union，讀取 `.Value` 永遠安全。
            let luid = unsafe { row.InterfaceLuid.Value };
            next_per_luid.insert(
                luid,
                InterfaceCounters {
                    in_octets: row.InOctets,
                    out_octets: row.OutOctets,
                },
            );

            if default_luid == Some(luid) {
                primary_name = decode_utf16_null_terminated(&row.Alias);
            } else {
                let traffic = row.InOctets.saturating_add(row.OutOctets);
                if fallback_name.is_empty() || traffic > fallback_traffic {
                    fallback_traffic = traffic;
                    fallback_name = decode_utf16_null_terminated(&row.Alias);
                }
            }
        }

        if primary_name.is_empty() {
            primary_name = fallback_name;
        }

        let rates = self.net_baseline.sampled_at.and_then(|prev_at| {
            network_rates(
                &self.net_baseline.per_luid,
                &next_per_luid,
                default_luid,
                now.duration_since(prev_at).as_secs_f64(),
            )
        });

        self.net_baseline.sampled_at = Some(now);
        self.net_baseline.per_luid = next_per_luid;

        // 已連線但還沒有前一次讀數可比較：不發布 0 速率，下一次取樣才有第一筆
        let Some((rx_bps, tx_bps)) = rates.or_else(|| (!any_up).then_some((0, 0))) else {
            return;
        };

        batch.network = Some(NetworkSnapshot {
            interface_name: primary_name,
            is_connected: any_up,
            rx_bytes_per_sec: rx_bps,
            tx_bytes_per_sec: tx_bps,
            wifi_ssid: None,
            wifi_signal_pct: None,
            latency_ms: None,
            local_ipv4,
        });
    }

    fn sample_battery(&mut self, batch: &mut MaskedTelemetryBatch) {
        let mut power = SYSTEM_POWER_STATUS::default();
        // SAFETY: 傳入有效 `SYSTEM_POWER_STATUS` 指標呼叫唯讀 Win32 API。
        if unsafe { GetSystemPowerStatus(&raw mut power).is_ok() } {
            let percent = (power.BatteryLifePercent <= 100).then_some(power.BatteryLifePercent);
            let ac_powered = power.ACLineStatus == 1;
            // `BatteryLifeTime` 單位為分鐘，契約欄位為秒，在此換算（飽和防溢位）。
            let remaining_secs =
                (!ac_powered && power.BatteryLifeTime != u32::MAX && power.BatteryLifeTime > 0)
                    .then_some(power.BatteryLifeTime.saturating_mul(60));

            // 僅於系統確實存在電池時才每 5 分鐘查詢一次 IOCTL 健康度，桌機零開銷
            let health = if percent.is_some() {
                let fresh = self
                    .battery_health_cache
                    .as_ref()
                    .is_some_and(|(at, _)| at.elapsed() < Duration::from_secs(300));
                if fresh {
                    self.battery_health_cache
                        .map_or_else(BatteryHealthData::default, |(_, data)| data)
                } else {
                    let queried = query_hardware_battery_health();
                    self.battery_health_cache = Some((Instant::now(), queried));
                    queried
                }
            } else {
                BatteryHealthData::default()
            };

            batch.battery = Some(BatterySnapshot {
                percent,
                ac_powered,
                battery_saver: (power.SystemStatusFlag & 1) != 0,
                remaining_secs,
                designed_capacity_mwh: health.designed_capacity_mwh,
                full_charged_capacity_mwh: health.full_charged_capacity_mwh,
                health_pct: health.health_pct,
                cycle_count: health.cycle_count,
            });
        }
    }

    fn sample_disk(&mut self, batch: &mut MaskedTelemetryBatch) {
        /// Win32 `DRIVE_FIXED` 常數（僅掃描本機固定硬碟/SSD，避免喚醒光碟機或阻塞離線網路磁碟）。
        const DRIVE_FIXED: u32 = 3;

        // SAFETY: `GetLogicalDrives` 為無副作用唯讀 Win32 API，回傳 26 位元邏輯磁碟遮罩。
        let mask = unsafe { GetLogicalDrives() };
        let mut volumes = Vec::new();

        for idx in 0u8..26 {
            if (mask & (1u32 << idx)) == 0 {
                continue;
            }
            let letter = char::from(b'A' + idx);
            let root_w = [u16::from(b'A' + idx), u16::from(b':'), u16::from(b'\\'), 0];

            // SAFETY: `root_w` 為合法 NUL 結尾 UTF-16 路徑字串，生命週期涵蓋 `GetDriveTypeW` 與 `GetDiskFreeSpaceExW`。
            let drive_type = unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) };
            if drive_type != DRIVE_FIXED {
                continue;
            }

            let mut free_avail: u64 = 0;
            let mut total_bytes: u64 = 0;
            let mut total_free: u64 = 0;
            // SAFETY: 所有輸出指標皆指向有效堆疊變數，`root_w` 為有效 NUL 結尾 UTF-16 字串。
            let ok = unsafe {
                GetDiskFreeSpaceExW(
                    PCWSTR(root_w.as_ptr()),
                    Some(&raw mut free_avail),
                    Some(&raw mut total_bytes),
                    Some(&raw mut total_free),
                )
                .is_ok()
            };
            if !ok || total_bytes == 0 {
                continue;
            }

            let used_bytes = total_bytes.saturating_sub(total_free);
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let used_pct = ((used_bytes as f64 / total_bytes as f64) * 100.0) as f32;
            volumes.push(DiskVolumeSnapshot {
                mount: format!("{letter}:\\"),
                used_bytes,
                total_bytes,
                free_bytes: free_avail,
                used_pct: used_pct.clamp(0.0, 100.0),
            });
        }

        batch.disk = Some(DiskSnapshot { volumes });
    }

    fn sample_audio(&mut self, batch: &mut MaskedTelemetryBatch) {
        // 預設裝置換過：快取的舊裝置仍讀得到音量，但已經不是正在使用的裝置
        let generation = crate::audio_mixer::default_output_generation();
        if generation != self.audio_generation {
            self.audio_generation = generation;
            self.audio_endpoint = None;
        }
        // 優先複用已快取的 `IAudioEndpointVolume`（零 COM 重建與零 Handle 震盪）；僅在換過裝置或讀取失敗時重建
        if let Some(ep) = self.audio_endpoint.as_ref().map(WatchedEndpoint::endpoint) {
            // SAFETY: `ep` 為有效快取之 Core Audio COM 介面。
            if let Some(audio) = unsafe { read_endpoint_audio_snapshot(ep) } {
                batch.audio = Some(audio);
                return;
            }
            self.audio_endpoint = None;
        }

        let Some(ref enumerator) = self.audio_enumerator else {
            return;
        };
        // SAFETY: 透過快取之 `IMMDeviceEnumerator` 取得預設音訊裝置並快取其 `IAudioEndpointVolume`。
        let acquired = unsafe {
            enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .ok()
                .and_then(|dev| dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok())
        };
        if let Some(ep) = acquired {
            // 先登記再讀取：兩者之間的改變也會收到通知
            let ep = WatchedEndpoint::new(ep, self.volume_signal.as_ref());
            // SAFETY: `ep` 剛成功啟用。
            if let Some(audio) = unsafe { read_endpoint_audio_snapshot(ep.endpoint()) } {
                batch.audio = Some(audio);
            }
            self.audio_endpoint = Some(ep);
        }
    }

    fn audio_interval_ms(&self) -> Option<u64> {
        /// 有通知時仍偶爾讀一次：音訊服務重新啟動後舊的裝置不再通知。
        const CATCH_UP_MS: u64 = 5_000;
        let notifies = self
            .audio_endpoint
            .as_ref()
            .is_some_and(WatchedEndpoint::notifies);
        notifies.then_some(CATCH_UP_MS).or(Some(
            crate::hub::TelemetryChannel::AudioVolume.default_min_interval_ms(),
        ))
    }

    fn release_audio(&mut self) {
        self.audio_endpoint = None;
    }

    fn sample_system(&mut self, batch: &mut MaskedTelemetryBatch) {
        // SAFETY: `GetTickCount64` 為零配置、無副作用之核心唯讀查詢。
        let uptime_secs = unsafe { GetTickCount64() } / 1_000;
        batch.system = Some(SystemSnapshot { uptime_secs });
    }

    fn sample_wireless_devices(&mut self, batch: &mut MaskedTelemetryBatch) {
        self.wireless.request();
        self.poll_wireless_devices(batch);
    }

    fn poll_wireless_devices(&mut self, batch: &mut MaskedTelemetryBatch) -> bool {
        let Some((round, devices)) = self.wireless.newer_than(self.wireless_seen) else {
            return false;
        };
        self.wireless_seen = round;
        batch.wireless_devices = Some(devices);
        true
    }

    fn sample_gpu(&mut self, batch: &mut MaskedTelemetryBatch) {
        let util_pct = self
            .gpu_query
            .as_mut()
            .and_then(PdhGpuQuery::sample_utilization_pct);
        let vram_info = query_primary_gpu_vram();
        // 使用率無法取得時不捏造 0%（`GpuSnapshot` 無「未知」語意），VRAM 資料一并不上報。
        let Some(util_pct) = util_pct else {
            batch.gpu = None;
            return;
        };
        let (adapter_name, vram_used_bytes, vram_total_bytes) =
            vram_info.unwrap_or_else(|| ("GPU".to_string(), 0, 0));
        batch.gpu = Some(GpuSnapshot {
            utilization_pct: util_pct.clamp(0.0, 100.0),
            vram_used_bytes,
            vram_total_bytes,
            adapter_name,
        });
    }

    fn sample_media(&mut self, batch: &mut MaskedTelemetryBatch) {
        batch.media = crate::media_smtc::sample_current_media();
    }

    fn sample_cpu_cores(&mut self, perf: &mut PerformanceBatch) {
        self.performance.sample_cpu_cores(perf);
    }

    fn sample_processes(&mut self, perf: &mut PerformanceBatch) {
        self.performance.sample_processes(perf);
    }

    fn sample_disk_io(&mut self, perf: &mut PerformanceBatch) {
        self.performance.sample_disk_io(perf);
    }

    fn sample_gpu_detail(&mut self, perf: &mut PerformanceBatch) {
        self.performance.sample_gpu_detail(perf);
    }

    fn sample_memory_detail(&mut self, perf: &mut PerformanceBatch) {
        PerformanceCollectors::sample_memory_detail(perf);
    }

    fn sample_thermal_zones(&mut self, perf: &mut PerformanceBatch) {
        self.performance.sample_thermal_zones(perf);
    }
}

/// 兩次網路取樣的最短間隔（秒）；更短時位元組差除以時間不可信。
const MIN_RATE_INTERVAL_SECS: f64 = 0.05;

/// 由兩次累計位元組計算上下傳速率 (Bytes/s)；新出現的介面只作為下一次的基線。
///
/// 主要介面（或所有介面）都沒有前一次讀數時為 `None`：此時的速率未知，不是 0。
fn network_rates(
    previous: &HashMap<u64, InterfaceCounters>,
    current: &HashMap<u64, InterfaceCounters>,
    primary: Option<u64>,
    elapsed_secs: f64,
) -> Option<(u64, u64)> {
    if elapsed_secs <= MIN_RATE_INTERVAL_SECS
        || primary.is_some_and(|luid| current.contains_key(&luid) && !previous.contains_key(&luid))
    {
        return None;
    }
    let mut known = false;
    let (mut rx, mut tx) = (0u64, 0u64);
    for (luid, now) in current {
        if let Some(before) = previous.get(luid) {
            known = true;
            rx = rx.saturating_add(now.in_octets.saturating_sub(before.in_octets));
            tx = tx.saturating_add(now.out_octets.saturating_sub(before.out_octets));
        }
    }
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let per_sec = |bytes: u64| (bytes as f64 / elapsed_secs).round() as u64;
    known.then(|| (per_sec(rx), per_sec(tx)))
}

/// 精準過濾實體網卡：
/// 1. `OperStatus == IfOperStatusUp`
/// 2. 排除 Loopback / Tunnel
/// 3. **必須為 `HardwareInterface` 且不得為 `FilterInterface`**（徹底杜絕 NDIS LWF 篩選器雙倍計算）
/// 4. 排除 Hyper-V `vEthernet` 虛擬交換器
fn is_relevant_hardware_interface(row: &MIB_IF_ROW2) -> bool {
    if row.OperStatus != IfOperStatusUp {
        return false;
    }
    if row.Type == IF_TYPE_SOFTWARE_LOOPBACK || row.Type == IF_TYPE_TUNNEL {
        return false;
    }
    let flags = row.InterfaceAndOperStatusFlags._bitfield;
    let is_hardware = (flags & FLAG_HARDWARE_INTERFACE) != 0;
    let is_filter = (flags & FLAG_FILTER_INTERFACE) != 0;
    if !is_hardware || is_filter {
        return false;
    }
    let alias = decode_utf16_null_terminated(&row.Alias);
    let lower = alias.to_ascii_lowercase();
    !(lower.contains("vethernet") || lower.contains("loopback"))
}

fn decode_utf16_null_terminated(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_host_cpu_memory_network_and_battery_safely() {
        let mut provider = WindowsTelemetryProvider::new();
        let mut batch = MaskedTelemetryBatch::default();
        provider.sample_cpu(&mut batch);
        provider.sample_memory(&mut batch);
        provider.sample_network(&mut batch);
        provider.sample_battery(&mut batch);
        provider.sample_disk(&mut batch);
        provider.sample_audio(&mut batch);
        provider.sample_system(&mut batch);
        provider.sample_gpu(&mut batch);

        // 第一次取樣沒有基線，算不出速率：已連線時不發布，只有確定沒有連線時才有快照
        assert!(batch.network.as_ref().is_none_or(|n| !n.is_connected));
        std::thread::sleep(std::time::Duration::from_millis(120));
        provider.sample_network(&mut batch);
        assert!(batch.network.is_some());

        let cpu = batch.cpu.expect("cpu snapshot");
        assert!(cpu.logical_cores >= 1);

        let mem = batch.memory.expect("memory snapshot");
        assert!(mem.total_bytes > 0);
        assert!(mem.used_pct > 0.0 && mem.used_pct <= 100.0);
        assert!(batch.battery.is_some());
        let disk = batch.disk.expect("disk snapshot");
        assert!(
            !disk.volumes.is_empty(),
            "host must have at least one fixed volume"
        );
        let sys = batch.system.expect("system snapshot");
        assert!(sys.uptime_secs > 0);
    }

    #[test]
    fn network_rates_need_a_baseline_and_ignore_new_interfaces() {
        let counters = |rows: &[(u64, u64, u64)]| -> HashMap<u64, InterfaceCounters> {
            rows.iter()
                .map(|&(luid, in_octets, out_octets)| {
                    (
                        luid,
                        InterfaceCounters {
                            in_octets,
                            out_octets,
                        },
                    )
                })
                .collect()
        };
        let before = counters(&[(100, 1_000, 500)]);
        // 介面 200（新插入的 VPN／Wi-Fi）累計已有大量位元組，不算進速率
        let after = counters(&[(100, 1_200, 600), (200, 999_999, 888_888)]);
        assert_eq!(
            network_rates(&before, &after, Some(100), 1.0),
            Some((200, 100))
        );
        assert_eq!(
            network_rates(&before, &after, Some(100), 2.0),
            Some((100, 50))
        );
        // 主要介面剛換成 200：速率未知，不是 0
        assert_eq!(network_rates(&before, &after, Some(200), 1.0), None);
        assert_eq!(network_rates(&HashMap::new(), &after, None, 1.0), None);
        assert_eq!(network_rates(&before, &after, Some(100), 0.01), None);
    }
}
