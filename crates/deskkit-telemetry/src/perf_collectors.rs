//! 進階效能採集器（免管理員權限、免核心驅動）：每邏輯處理器使用率、處理序排行、實體磁碟活動、
//! GPU 各引擎與視訊記憶體細項、記憶體細項與 ACPI 溫度區域。
//!
//! 設計原則：
//! - **延遲開啟**：所有 PDH 查詢與緩衝區在該頻道第一次被取樣時才建立，無人訂閱時零成本。
//! - **查詢常駐**：每個頻道只開一次 PDH 查詢並重複使用，絕不在每次取樣時重建。
//! - **緩衝區重用**：PDH 陣列緩衝區與處理序資訊緩衝區跨取樣重用，穩態下不重新配置。
//! - **絕不造假**：溫度等硬體未回報的數值一律為 `None` 或空清單。

#![allow(unsafe_code)]

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use deskkit_common::{
    CpuCoreSample, CpuCoresSnapshot, DiskIoDevice, DiskIoSnapshot, GpuDetailSnapshot,
    GpuEngineUsage, GpuSnapshot, MemoryDetailSnapshot, PerformanceBatch, ProcessSample,
    ProcessSnapshot, ThermalZone, UNKNOWN_PCT,
};
use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_ADAPTER_PERFDATA, D3DKMT_CLOSEADAPTER, D3DKMT_OPENADAPTERFROMLUID,
    D3DKMT_QUERYADAPTERINFO, D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo,
    KMTQAITYPE_ADAPTERPERFDATA,
};
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
};
use windows::Win32::System::Performance::{
    PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW,
};
use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;
use windows::core::{PCWSTR, w};

use crate::hub::{ChannelSet, TelemetryChannel};

/// 處理序排行每個榜單保留的項目數。
const TOP_PROCESS_COUNT: usize = 8;
/// GPU 引擎類型最多回報的數量。
const MAX_GPU_ENGINE_KINDS: usize = 8;
/// 顯示卡靜態資訊（名稱、LUID、記憶體總量）快取秒數。
const GPU_ADAPTER_CACHE: Duration = Duration::from_secs(60);
/// 目前的顯示卡持續沒有任何計數器這麼久，才算真的不再回報。
const GPU_SILENT: Duration = Duration::from_secs(5);
/// `STATUS_INFO_LENGTH_MISMATCH`：`NtQuerySystemInformation` 緩衝區不足。
const STATUS_INFO_LENGTH_MISMATCH: i32 = i32::from_ne_bytes(0xC000_0004_u32.to_ne_bytes());

/// 兩次讀取差值型計數器至少相隔這麼久：間隔太短的比率沒有意義。
const RATE_BASELINE: Duration = Duration::from_millis(50);
/// 上一次讀取超過這麼久（沒有卡片要這份資料、暫停中）就重新取基線：拿它計算會把很久的平均當成現在。
/// 比任何一種正常的採集間隔長（Windows 省電模式每 3 秒）。
pub(crate) const BASELINE_MAX_AGE: Duration = Duration::from_secs(5);

/// 延遲初始化狀態：頻道第一次取樣時才嘗試開啟，失敗後不再重試以免每秒重複付出開啟成本。
pub(crate) enum Lazy<T> {
    Untried,
    Ready(T),
    Failed,
}

impl<T> Lazy<T> {
    pub(crate) fn get_or_init(&mut self, init: impl FnOnce() -> Option<T>) -> Option<&mut T> {
        if matches!(self, Self::Untried) {
            *self = init().map_or(Self::Failed, Self::Ready);
        }
        match self {
            Self::Ready(value) => Some(value),
            Self::Untried | Self::Failed => None,
        }
    }
}

/// RAII 封裝的 PDH 查詢控制代碼。
pub(crate) struct PdhQuery {
    handle: PDH_HQUERY,
    /// 上一次讀取的時間，也就是下一次比率的起點
    collected_at: Cell<Option<Instant>>,
}

impl PdhQuery {
    pub(crate) fn open() -> Option<Self> {
        let mut handle = PDH_HQUERY::default();
        // SAFETY: 傳入有效輸出指標；成功後由 `Drop` 保證呼叫 `PdhCloseQuery`。
        let status = unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &raw mut handle) };
        (status == 0).then(|| Self {
            handle,
            collected_at: Cell::new(None),
        })
    }

    pub(crate) fn add(&self, path: PCWSTR) -> Option<PDH_HCOUNTER> {
        let mut counter = PDH_HCOUNTER::default();
        // SAFETY: `self.handle` 為有效查詢控制代碼，`path` 為 NUL 結尾靜態寬字串。
        let status = unsafe { PdhAddEnglishCounterW(self.handle, path, 0, &raw mut counter) };
        (status == 0).then_some(counter)
    }

    fn collect(&self) -> bool {
        self.collected_at.set(Some(Instant::now()));
        // SAFETY: `self.handle` 在 `Drop` 前維持有效。
        unsafe { PdhCollectQueryData(self.handle) == 0 }
    }

    /// 沒有基線或基線太舊時重新讀一次，作為下一次比率的起點。
    pub(crate) fn renew(&self) {
        let fresh = self
            .collected_at
            .get()
            .is_some_and(|at| at.elapsed() <= BASELINE_MAX_AGE);
        if !fresh {
            let _ = self.collect();
        }
    }

    /// 讀取差值型計數器：先確定基線是最近的，而且至少隔了 [`RATE_BASELINE`]。
    pub(crate) fn collect_rates(&self) -> bool {
        self.renew();
        if let Some(at) = self.collected_at.get() {
            let wait = RATE_BASELINE.saturating_sub(at.elapsed());
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
        }
        self.collect()
    }
}

impl Drop for PdhQuery {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: 釋放由 `PdhOpenQueryW` 建立之查詢控制代碼（連同其下所有計數器）。
            unsafe {
                let _ = PdhCloseQuery(self.handle);
            }
            self.handle = PDH_HQUERY::default();
        }
    }
}

/// 跨取樣重用的 PDH 萬用字元計數器陣列緩衝區。
#[derive(Default)]
struct PdhArrayReader {
    items: Vec<PDH_FMT_COUNTERVALUE_ITEM_W>,
    /// 最近一次 [`Self::read`] 是否成功（沒有任何實例也算成功）
    ok: bool,
}

impl PdhArrayReader {
    /// 讀取萬用字元計數器的全部實例；緩衝區不足時擴充一次後重試，穩態下零配置。
    fn read(&mut self, counter: PDH_HCOUNTER) -> &[PDH_FMT_COUNTERVALUE_ITEM_W] {
        let item_size = std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>().max(1);
        let mut valid = 0usize;
        self.ok = false;
        for _ in 0..2 {
            let mut buf_size = u32::try_from(self.items.len() * item_size).unwrap_or(0);
            let mut item_count: u32 = 0;
            let buffer = (!self.items.is_empty()).then_some(self.items.as_mut_ptr());
            // SAFETY: `buffer` 指向 `buf_size` 位元組的可寫緩衝區（或為空並回報 0），PDH 只在此範圍內寫入。
            let status = unsafe {
                PdhGetFormattedCounterArrayW(
                    counter,
                    PDH_FMT_DOUBLE,
                    &raw mut buf_size,
                    &raw mut item_count,
                    buffer,
                )
            };
            if status == 0 {
                self.ok = true;
                valid = (item_count as usize).min(self.items.len());
                break;
            }
            if status != PDH_MORE_DATA {
                break;
            }
            let slots = (buf_size as usize).div_ceil(item_size) + 4;
            self.items
                .resize(slots, PDH_FMT_COUNTERVALUE_ITEM_W::default());
        }
        &self.items[..valid]
    }
}

/// 取出計數器實例的有效數值（狀態異常或非有限值時回傳 `None`）。
fn item_value(item: &PDH_FMT_COUNTERVALUE_ITEM_W) -> Option<f64> {
    if item.FmtValue.CStatus != 0 {
        return None;
    }
    // SAFETY: 以 `PDH_FMT_DOUBLE` 格式讀取時，union 的有效成員即為 `doubleValue`。
    let value = unsafe { item.FmtValue.Anonymous.doubleValue };
    value.is_finite().then_some(value)
}

/// 取出計數器實例名稱的 UTF-16 切片。
fn item_name(item: &PDH_FMT_COUNTERVALUE_ITEM_W) -> &[u16] {
    if item.szName.is_null() {
        return &[];
    }
    // SAFETY: `szName` 指向同一個 PDH 緩衝區內的 NUL 結尾寬字串，生命週期與 `item` 相同。
    unsafe { item.szName.as_wide() }
}

/// 將 `0.0..=100.0` 的 `f64` 百分比安全轉為 `f32`。
fn pct_f32(value: f64) -> f32 {
    #[allow(clippy::cast_possible_truncation)]
    let narrowed = value.clamp(0.0, 100.0) as f32;
    narrowed
}

/// 將非負 `f64` 速率或位元組數四捨五入為 `u64`。
fn round_u64(value: f64) -> u64 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let rounded = value.max(0.0).round() as u64;
    rounded
}

/// 解析 `Processor Information` 實例名稱 `"<群組>,<編號>"`（合計列 `_Total` 回傳 `None`）。
fn parse_core_instance(name: &[u16]) -> Option<(u32, u32)> {
    let mut parts = [0u32; 2];
    let mut part = 0usize;
    let mut digits = 0usize;
    for &unit in name {
        match unit {
            0x30..=0x39 => {
                parts[part] = parts[part]
                    .checked_mul(10)?
                    .checked_add(u32::from(unit - 0x30))?;
                digits += 1;
            }
            0x2C if part == 0 && digits > 0 => {
                part = 1;
                digits = 0;
            }
            _ => return None,
        }
    }
    (part == 1 && digits > 0).then_some((parts[0], parts[1]))
}

/// 單一邏輯處理器的暫存取樣列。
#[derive(Clone, Copy)]
struct CoreRow {
    key: (u32, u32),
    utility_pct: f64,
    base_mhz: f64,
    performance_pct: f64,
}

/// 是否為全部處理器的合計列。多處理器群組時另有各群組的合計（`0,_Total`），不是同一件事。
fn is_total_instance(name: &[u16]) -> bool {
    name.iter().copied().eq("_Total".encode_utf16())
}

/// 目前時脈：基準時脈 × 效能百分比；任一項未知（0）時為 0。
fn clock_mhz(base_mhz: f64, performance_pct: f64) -> u32 {
    let mhz = (base_mhz * (performance_pct / 100.0)).clamp(0.0, 100_000.0);
    u32::try_from(round_u64(mhz)).unwrap_or(0)
}

/// 全部處理器合計列的讀數；沒有回報的項目為 `None`。
#[derive(Clone, Copy, Default)]
struct TotalRow {
    utility_pct: Option<f64>,
    base_mhz: Option<f64>,
    performance_pct: Option<f64>,
}

impl TotalRow {
    /// （使用率、時脈）；讀不到使用率時為 `None`，讀不到時脈時時脈為 0。
    fn reading(self) -> Option<(f32, u32)> {
        let clock = clock_mhz(
            self.base_mhz.unwrap_or(0.0),
            self.performance_pct.unwrap_or(0.0),
        );
        Some((pct_f32(self.utility_pct?), clock))
    }
}

/// 每邏輯處理器使用率與頻率查詢（PDH `\Processor Information(*)`）。
struct CpuCoresQuery {
    query: PdhQuery,
    utility: PDH_HCOUNTER,
    base_frequency: Option<PDH_HCOUNTER>,
    performance: Option<PDH_HCOUNTER>,
    reader: PdhArrayReader,
    rows: Vec<CoreRow>,
    /// 這一次查詢中全部處理器的合計
    total: TotalRow,
}

impl CpuCoresQuery {
    fn open() -> Option<Self> {
        let query = PdhQuery::open()?;
        let utility = query.add(w!(r"\Processor Information(*)\% Processor Utility"))?;
        let base_frequency = query.add(w!(r"\Processor Information(*)\Processor Frequency"));
        let performance = query.add(w!(r"\Processor Information(*)\% Processor Performance"));
        Some(Self {
            query,
            utility,
            base_frequency,
            performance,
            reader: PdhArrayReader::default(),
            rows: Vec::new(),
            total: TotalRow::default(),
        })
    }

    fn sample(&mut self) -> Option<CpuCoresSnapshot> {
        self.total = TotalRow::default();
        if !self.query.collect_rates() {
            return None;
        }
        self.rows.clear();
        for item in self.reader.read(self.utility) {
            if is_total_instance(item_name(item)) {
                self.total.utility_pct = item_value(item);
                continue;
            }
            let (Some(key), Some(value)) = (parse_core_instance(item_name(item)), item_value(item))
            else {
                continue;
            };
            self.rows.push(CoreRow {
                key,
                utility_pct: value,
                base_mhz: 0.0,
                // 未知：時脈以 0 回報，不假設正以基準時脈執行
                performance_pct: 0.0,
            });
        }
        if self.rows.is_empty() {
            return None;
        }
        self.rows.sort_unstable_by_key(|row| row.key);

        if let Some(counter) = self.base_frequency {
            for item in self.reader.read(counter) {
                if is_total_instance(item_name(item)) {
                    self.total.base_mhz = item_value(item);
                    continue;
                }
                let (Some(key), Some(value)) =
                    (parse_core_instance(item_name(item)), item_value(item))
                else {
                    continue;
                };
                if let Ok(idx) = self.rows.binary_search_by_key(&key, |row| row.key) {
                    self.rows[idx].base_mhz = value;
                }
            }
        }
        if let Some(counter) = self.performance {
            for item in self.reader.read(counter) {
                if is_total_instance(item_name(item)) {
                    self.total.performance_pct = item_value(item);
                    continue;
                }
                let (Some(key), Some(value)) =
                    (parse_core_instance(item_name(item)), item_value(item))
                else {
                    continue;
                };
                if let Ok(idx) = self.rows.binary_search_by_key(&key, |row| row.key) {
                    self.rows[idx].performance_pct = value;
                }
            }
        }

        let cores = self
            .rows
            .iter()
            .map(|row| CpuCoreSample {
                utility_pct: pct_f32(row.utility_pct),
                frequency_mhz: clock_mhz(row.base_mhz, row.performance_pct),
            })
            .collect();
        Some(CpuCoresSnapshot { cores })
    }
}

/// 實體磁碟讀寫速率與活動時間查詢（PDH `\PhysicalDisk(*)`）。
struct DiskIoQuery {
    query: PdhQuery,
    read_bytes: PDH_HCOUNTER,
    write_bytes: PDH_HCOUNTER,
    idle_time: Option<PDH_HCOUNTER>,
    reader: PdhArrayReader,
}

impl DiskIoQuery {
    fn open() -> Option<Self> {
        let query = PdhQuery::open()?;
        let read_bytes = query.add(w!(r"\PhysicalDisk(*)\Disk Read Bytes/sec"))?;
        let write_bytes = query.add(w!(r"\PhysicalDisk(*)\Disk Write Bytes/sec"))?;
        let idle_time = query.add(w!(r"\PhysicalDisk(*)\% Idle Time"));
        Some(Self {
            query,
            read_bytes,
            write_bytes,
            idle_time,
            reader: PdhArrayReader::default(),
        })
    }

    fn sample(&mut self) -> Option<DiskIoSnapshot> {
        if !self.query.collect_rates() {
            return None;
        }
        let mut rows: Vec<DiskRow> = Vec::new();
        for item in self.reader.read(self.read_bytes) {
            let name = String::from_utf16_lossy(item_name(item));
            if name.eq_ignore_ascii_case("_Total") {
                continue;
            }
            rows.push(DiskRow {
                name,
                read: item_value(item).map(round_u64),
                write: None,
                active_pct: None,
            });
        }
        if !self.reader.ok {
            return None;
        }
        for item in self.reader.read(self.write_bytes) {
            if let Some(row) = find_row(&mut rows, item_name(item)) {
                row.write = item_value(item).map(round_u64);
            }
        }
        if let Some(counter) = self.idle_time {
            for item in self.reader.read(counter) {
                if let Some(row) = find_row(&mut rows, item_name(item)) {
                    row.active_pct = item_value(item).map(|idle| pct_f32(100.0 - idle));
                }
            }
        }
        disk_snapshot(rows)
    }
}

/// 一顆實體磁碟的原始讀數；計數器沒有回報的項目為 `None`。
struct DiskRow {
    name: String,
    read: Option<u64>,
    write: Option<u64>,
    active_pct: Option<f32>,
}

/// 讀數整理為快照。
///
/// 系統沒有實體磁碟時為空清單；有磁碟但全部讀不到速率時為 `None`，兩者不混為一談。
fn disk_snapshot(rows: Vec<DiskRow>) -> Option<DiskIoSnapshot> {
    let none_installed = rows.is_empty();
    let mut devices: Vec<DiskIoDevice> = rows
        .into_iter()
        .filter_map(|row| {
            Some(DiskIoDevice {
                name: row.name,
                read_bytes_per_sec: row.read?,
                write_bytes_per_sec: row.write?,
                active_pct: row.active_pct.unwrap_or(UNKNOWN_PCT),
            })
        })
        .collect();
    if devices.is_empty() && !none_installed {
        return None;
    }
    devices.sort_by(|a, b| a.name.cmp(&b.name));
    Some(DiskIoSnapshot { devices })
}

/// 以 UTF-16 實例名稱比對已建立的磁碟項目（不配置暫存字串）。
fn find_row<'a>(rows: &'a mut [DiskRow], wide: &[u16]) -> Option<&'a mut DiskRow> {
    rows.iter_mut()
        .find(|row| row.name.encode_utf16().eq(wide.iter().copied()))
}

/// ACPI 溫度區域查詢（PDH `\Thermal Zone Information(*)`，單位為絕對溫度）。
struct ThermalQuery {
    query: PdhQuery,
    counter: PDH_HCOUNTER,
    /// 計數器讀數換算為絕對溫度 (K) 的倍率（高精度計數器為 0.1）。
    kelvin_scale: f64,
    reader: PdhArrayReader,
}

impl ThermalQuery {
    fn open() -> Option<Self> {
        let query = PdhQuery::open()?;
        let (counter, kelvin_scale) = query
            .add(w!(
                r"\Thermal Zone Information(*)\High Precision Temperature"
            ))
            .map(|c| (c, 0.1))
            .or_else(|| {
                query
                    .add(w!(r"\Thermal Zone Information(*)\Temperature"))
                    .map(|c| (c, 1.0))
            })?;
        Some(Self {
            query,
            counter,
            kelvin_scale,
            reader: PdhArrayReader::default(),
        })
    }

    fn sample(&mut self) -> Vec<ThermalZone> {
        if !self.query.collect() {
            return Vec::new();
        }
        let scale = self.kelvin_scale;
        self.reader
            .read(self.counter)
            .iter()
            .filter_map(|item| {
                let celsius = item_value(item)? * scale - 273.15;
                // 未實作的 ACPI 區域常回報 0 K 或離譜數值，一律捨棄而非顯示假溫度
                (celsius > 1.0 && celsius < 150.0).then(|| {
                    #[allow(clippy::cast_possible_truncation)]
                    let celsius = celsius as f32;
                    ThermalZone {
                        name: clean_thermal_zone_name(&String::from_utf16_lossy(item_name(item))),
                        celsius,
                    }
                })
            })
            .collect()
    }
}

/// 精簡 ACPI 溫度區域路徑（例：`\_TZ.THM0` → `THM0`）。
fn clean_thermal_zone_name(raw: &str) -> String {
    let tail = raw.rsplit(['.', '\\']).next().unwrap_or(raw);
    tail.trim_matches('_').to_string()
}

/// 主顯示卡靜態資訊（透過 DXGI 取得，免提權）。
#[derive(Clone)]
struct GpuAdapterInfo {
    name: String,
    luid: LUID,
    /// Windows 以處理器模擬的顯示卡
    software: bool,
    dedicated_total: u64,
    shared_total: u64,
}

/// 列舉全部顯示卡，含 Windows 的軟體顯示卡；要看哪一張見 [`choose_adapter`]。
fn list_adapters() -> Vec<GpuAdapterInfo> {
    let mut found = Vec::new();
    // SAFETY: 標準唯讀 DXGI 列舉；所有 COM 介面由 `windows` crate 以 RAII 釋放。
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return found;
        };
        let mut idx = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(idx) {
            idx += 1;
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            let software_flag = u32::try_from(DXGI_ADAPTER_FLAG_SOFTWARE.0).unwrap_or(0);
            let end = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            found.push(GpuAdapterInfo {
                name: crate::collectors::clean_gpu_adapter_name(&String::from_utf16_lossy(
                    &desc.Description[..end],
                )),
                luid: desc.AdapterLuid,
                software: (desc.Flags & software_flag) != 0,
                dedicated_total: desc.DedicatedVideoMemory as u64,
                shared_total: desc.SharedSystemMemory as u64,
            });
        }
    }
    found
}

/// Windows 對一張顯示卡回報了什麼。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reports {
    Nothing,
    /// 只有記憶體用量，沒有任何引擎的負載
    Memory,
    Engines,
}

/// 從 `adapters` 挑出要顯示的那一張；`current` 為目前看的，`settled` 為目前那張的負載是否已經持續消失
/// （不是漏掉一拍）。
///
/// 實體顯示卡優先，專用視訊記憶體最大者為主。遠端桌面與虛擬機器裡列得出來的實體顯示卡可能都沒有負載，
/// 全部記在軟體顯示卡上：這時才看軟體顯示卡，有實體顯示卡回報負載時就換回去。
fn choose_adapter(
    adapters: &[GpuAdapterInfo],
    reports: impl Fn(LUID) -> Reports,
    current: Option<LUID>,
    settled: bool,
) -> Option<&GpuAdapterInfo> {
    let is_current = |a: &&GpuAdapterInfo| Some(a.luid) == current;
    if let Some(kept) = adapters.iter().find(is_current) {
        if !settled && reports(kept.luid) != Reports::Engines {
            return Some(kept);
        }
    }
    let best = |software: bool, least: Reports| {
        let fits = adapters
            .iter()
            .filter(|a| a.software == software && reports(a.luid) >= least);
        // 一樣大時留在目前那張，其次是列在前面的
        fits.reduce(|best, a| {
            let bigger = a.dedicated_total > best.dedicated_total;
            let tie = a.dedicated_total == best.dedicated_total && is_current(&a);
            if bigger || tie { a } else { best }
        })
    };
    // 筆電的獨立顯示卡閒置時只有記憶體用量：內建顯示卡有負載就不是遠端桌面，仍以較大的那張為主
    best(false, Reports::Engines)
        .and_then(|_| best(false, Reports::Memory))
        .or_else(|| best(true, Reports::Engines))
        .or_else(|| best(false, Reports::Nothing))
}

/// RAII 封裝的 `D3DKMT` 顯示卡控制代碼（使用者模式圖形核心介面，免提權、免驅動）。
struct KmtAdapter(u32);

impl KmtAdapter {
    fn open(luid: LUID) -> Option<Self> {
        let mut request = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: luid,
            hAdapter: 0,
        };
        // SAFETY: `request` 為有效且已初始化之結構；成功後控制代碼由 `Drop` 關閉。
        let status = unsafe { D3DKMTOpenAdapterFromLuid(&raw mut request) };
        (status.is_ok() && request.hAdapter != 0).then_some(Self(request.hAdapter))
    }

    /// 讀取顯示卡驅動回報的溫度（WDDM 2.4+；未回報或為 0 時回傳 `None`，絕不估算）。
    fn temperature_c(&self) -> Option<f32> {
        let mut perf = D3DKMT_ADAPTER_PERFDATA::default();
        let mut request = D3DKMT_QUERYADAPTERINFO {
            hAdapter: self.0,
            Type: KMTQAITYPE_ADAPTERPERFDATA,
            pPrivateDriverData: (&raw mut perf).cast::<c_void>(),
            PrivateDriverDataSize: u32::try_from(std::mem::size_of::<D3DKMT_ADAPTER_PERFDATA>())
                .unwrap_or(0),
        };
        // SAFETY: `pPrivateDriverData` 指向大小正確的 `D3DKMT_ADAPTER_PERFDATA`，於呼叫期間有效。
        let status = unsafe { D3DKMTQueryAdapterInfo(&raw mut request) };
        if status.is_err() || perf.Temperature == 0 {
            return None;
        }
        // 驅動以 0.1 °C 為單位回報
        #[allow(clippy::cast_precision_loss)]
        let celsius = perf.Temperature as f32 / 10.0;
        (celsius > 1.0 && celsius < 150.0).then_some(celsius)
    }
}

impl Drop for KmtAdapter {
    fn drop(&mut self) {
        if self.0 != 0 {
            let request = D3DKMT_CLOSEADAPTER { hAdapter: self.0 };
            // SAFETY: 關閉由 `D3DKMTOpenAdapterFromLuid` 取得之控制代碼。
            unsafe {
                let _ = D3DKMTCloseAdapter(&raw const request);
            }
            self.0 = 0;
        }
    }
}

/// 一種引擎這一輪的使用率。
struct EngineBucket {
    kind: String,
    /// 同一種裡每一個引擎的（編號、各程式的合計）
    nodes: Vec<((u32, u32), f64)>,
    /// 最忙的那一個引擎，與工作管理員相同：同一種可能有好幾個，加起來會超過實際的負載
    value: Option<f64>,
    /// 有實例，但這一輪讀不到
    unreadable: bool,
}

impl EngineBucket {
    fn add(&mut self, node: (u32, u32), value: f64) {
        let at = self.nodes.iter().position(|(of, _)| *of == node);
        let total = if let Some(at) = at {
            self.nodes[at].1 += value;
            self.nodes[at].1
        } else {
            self.nodes.push((node, value));
            value
        };
        self.value = Some(self.value.map_or(total, |busiest| busiest.max(total)));
    }
}

/// 實例名稱裡的實體顯示卡與引擎編號（`…_phys_0_eng_3_engtype_3D`）。
fn engine_node(instance: &str) -> (u32, u32) {
    let number = |label: &str| {
        let rest = instance.split_once(label)?.1;
        rest.split('_').next()?.parse().ok()
    };
    (number("_phys_").unwrap_or(0), number("_eng_").unwrap_or(0))
}

/// GPU 各引擎使用率與視訊記憶體細項查詢（PDH `GPU Engine` / `GPU Adapter Memory` + DXGI + `D3DKMT`）。
struct GpuDetailQuery {
    query: PdhQuery,
    engines: PDH_HCOUNTER,
    dedicated_usage: Option<PDH_HCOUNTER>,
    shared_usage: Option<PDH_HCOUNTER>,
    reader: PdhArrayReader,
    name_buf: String,
    buckets: Vec<EngineBucket>,
    adapter: Option<(Instant, Option<GpuAdapterInfo>)>,
    /// 目前這張顯示卡從什麼時候起沒有任何引擎的負載
    silent_since: Option<Instant>,
    /// 沒有負載之後已經重新挑選過
    repicked: bool,
    kmt: Option<KmtAdapter>,
}

impl GpuDetailQuery {
    fn open() -> Option<Self> {
        let query = PdhQuery::open()?;
        let engines = query.add(w!(r"\GPU Engine(*)\Utilization Percentage"))?;
        let dedicated_usage = query.add(w!(r"\GPU Adapter Memory(*)\Dedicated Usage"));
        let shared_usage = query.add(w!(r"\GPU Adapter Memory(*)\Shared Usage"));
        Some(Self {
            query,
            engines,
            dedicated_usage,
            shared_usage,
            reader: PdhArrayReader::default(),
            name_buf: String::new(),
            buckets: Vec::new(),
            adapter: None,
            silent_since: None,
            repicked: false,
            kmt: None,
        })
    }

    /// 取得（必要時重新整理）主顯示卡靜態資訊；要在 [`PdhQuery::collect_rates`] 之後呼叫。
    fn adapter_info(&mut self) -> Option<GpuAdapterInfo> {
        // 目前這張不再回報（遠端桌面連線或中斷、驅動更新）：不等快取到期就重新挑選
        let silent = self
            .silent_since
            .is_some_and(|since| since.elapsed() >= GPU_SILENT);
        // 一直閒置的顯示卡只提早挑選一次，之後照平常的間隔
        let early = silent && !self.repicked;
        let limit = if early { GPU_SILENT } else { GPU_ADAPTER_CACHE };
        let fresh = self
            .adapter
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() < limit);
        if !fresh {
            let engines = self.instance_names(Some(self.engines));
            let mut memory = self.instance_names(self.dedicated_usage);
            memory.extend(self.instance_names(self.shared_usage));
            let reports = |luid: LUID| {
                let key = luid_instance_key(luid);
                let has = |names: &[String]| {
                    let mut names = names.iter();
                    names.any(|name| instance_matches_luid(name, Some(&key)))
                };
                if has(&engines) {
                    Reports::Engines
                } else if has(&memory) {
                    Reports::Memory
                } else {
                    Reports::Nothing
                }
            };
            let current = self.adapter.take().and_then(|(_, info)| info);
            let luid = current.map(|a| a.luid);
            let adapters = list_adapters();
            let info = choose_adapter(&adapters, reports, luid, silent).cloned();
            if info.as_ref().map(|a| a.luid) != luid {
                // 換了一張：前一張的引擎與讀數都不是它的
                self.buckets.clear();
                self.silent_since = None;
            }
            self.repicked = silent;
            self.kmt = info.as_ref().and_then(|a| KmtAdapter::open(a.luid));
            self.adapter = Some((Instant::now(), info));
        }
        self.adapter.as_ref().and_then(|(_, info)| info.clone())
    }

    /// 一種計數器目前的實例名稱。
    fn instance_names(&mut self, counter: Option<PDH_HCOUNTER>) -> Vec<String> {
        let Some(counter) = counter else {
            return Vec::new();
        };
        let items = self.reader.read(counter).iter();
        items
            .map(|item| String::from_utf16_lossy(item_name(item)))
            .collect()
    }

    fn sample(&mut self) -> Option<GpuDetailSnapshot> {
        if !self.query.collect_rates() {
            return None;
        }
        let adapter = self.adapter_info();
        let luid_key = adapter.as_ref().map(|a| luid_instance_key(a.luid));
        let mut heard = false;

        for bucket in &mut self.buckets {
            bucket.nodes.clear();
            bucket.value = None;
            bucket.unreadable = false;
        }
        // 任何一張顯示卡讀得到負載：目前這張沒有實例就是閒置，不是讀不到
        let mut readable = false;
        for item in self.reader.read(self.engines) {
            let value = item_value(item).map(|v| v.max(0.0));
            readable |= value.is_some();
            decode_into(&mut self.name_buf, item_name(item));
            if !instance_matches_luid(&self.name_buf, luid_key.as_deref()) {
                continue;
            }
            let Some(kind) = self
                .name_buf
                .find("engtype_")
                .map(|pos| &self.name_buf[pos + 8..])
            else {
                continue;
            };
            heard = true;
            // 讀不到的實例略過：全部讀不到時沒有引擎資料，不是 0%
            let at = self.buckets.iter().position(|b| b.kind == kind);
            let bucket = match at {
                Some(at) => &mut self.buckets[at],
                None => {
                    self.buckets.push(EngineBucket {
                        kind: kind.to_string(),
                        nodes: Vec::new(),
                        value: None,
                        unreadable: false,
                    });
                    let last = self.buckets.len() - 1;
                    &mut self.buckets[last]
                }
            };
            match value {
                Some(value) => bucket.add(engine_node(&self.name_buf), value),
                None => bucket.unreadable = true,
            }
        }

        let mut dedicated_used: Option<u64> = None;
        let mut shared_used: Option<u64> = None;
        for (counter, target) in [
            (self.dedicated_usage, &mut dedicated_used),
            (self.shared_usage, &mut shared_used),
        ] {
            let Some(counter) = counter else {
                continue;
            };
            for item in self.reader.read(counter) {
                decode_into(&mut self.name_buf, item_name(item));
                if !instance_matches_luid(&self.name_buf, luid_key.as_deref()) {
                    continue;
                }
                if let Some(value) = item_value(item) {
                    *target = Some(target.unwrap_or(0).saturating_add(round_u64(value)));
                }
            }
        }

        self.silent_since = match self.silent_since {
            _ if heard => None,
            Some(since) => Some(since),
            None => Some(Instant::now()),
        };
        if adapter.is_none() && self.buckets.iter().all(|b| b.value.is_none()) {
            return None;
        }

        let mut engines = engine_usages(&self.buckets, readable);
        engines.sort_by(|a, b| {
            b.utilization_pct
                .total_cmp(&a.utilization_pct)
                .then_with(|| a.kind.cmp(&b.kind))
        });
        engines.truncate(MAX_GPU_ENGINE_KINDS);

        let temperature_c = self.kmt.as_ref().and_then(KmtAdapter::temperature_c);
        let (adapter_name, dedicated_total, shared_total) = adapter.map_or_else(
            || ("GPU".to_string(), 0, 0),
            |a| (a.name, a.dedicated_total, a.shared_total),
        );
        Some(GpuDetailSnapshot {
            adapter_name,
            engines,
            // 用量讀不到的記憶體總量回報 0（未知），不寫成「已用 0」
            dedicated_used_bytes: dedicated_used.unwrap_or(0),
            dedicated_total_bytes: dedicated_used.map_or(0, |_| dedicated_total),
            shared_used_bytes: shared_used.unwrap_or(0),
            shared_total_bytes: shared_used.map_or(0, |_| shared_total),
            temperature_c,
        })
    }
}

/// 每種引擎的使用率（未排序）。讀過的引擎現在沒有程式在用時是 0%：清單的行數才不會隨著程式開關跳動；
/// 有實例卻讀不到的，以及整輪都讀不到時（`readable` 為 `false`），是未知而不列出。
fn engine_usages(buckets: &[EngineBucket], readable: bool) -> Vec<GpuEngineUsage> {
    let usage = |b: &EngineBucket| {
        let value = b.value.or((readable && !b.unreadable).then_some(0.0))?;
        Some(GpuEngineUsage {
            kind: b.kind.clone(),
            utilization_pct: pct_f32(value),
        })
    };
    buckets.iter().filter_map(usage).collect()
}

/// 由細項整理出摘要：使用率為最忙的引擎（與工作管理員相同），視訊記憶體為整台電腦的用量。
///
/// 沒有任何引擎讀數是「未知」，不是閒置的 0%：回傳 `None`。
pub(crate) fn gpu_summary(detail: &GpuDetailSnapshot) -> Option<GpuSnapshot> {
    let busiest = detail
        .engines
        .iter()
        .map(|engine| engine.utilization_pct)
        .filter(|pct| pct.is_finite())
        .reduce(f32::max)?;
    Some(GpuSnapshot {
        utilization_pct: busiest.clamp(0.0, 100.0),
        vram_used_bytes: detail.dedicated_used_bytes,
        vram_total_bytes: detail.dedicated_total_bytes,
        adapter_name: detail.adapter_name.clone(),
    })
}

/// 產生 PDH GPU 實例名稱中的 LUID 片段（小寫，例：`luid_0x00000000_0x0000c4d3`）。
fn luid_instance_key(luid: LUID) -> String {
    format!(
        "luid_0x{:08x}_0x{:08x}",
        u32::from_ne_bytes(luid.HighPart.to_ne_bytes()),
        luid.LowPart
    )
}

/// 判斷 PDH GPU 實例是否屬於指定顯示卡（未指定時一律接受；比對不分大小寫）。
fn instance_matches_luid(instance: &str, luid_key: Option<&str>) -> bool {
    let Some(key) = luid_key else {
        return true;
    };
    instance.find("luid_").is_some_and(|pos| {
        instance
            .get(pos..pos + key.len())
            .is_some_and(|segment| segment.eq_ignore_ascii_case(key))
    })
}

/// 將 UTF-16 實例名稱解碼進可重用的字串緩衝區。
fn decode_into(buf: &mut String, wide: &[u16]) {
    buf.clear();
    buf.extend(char::decode_utf16(wide.iter().copied()).map(|r| r.unwrap_or('\u{FFFD}')));
}

/// 依映像名稱彙總的暫存列。
#[derive(Clone, Copy)]
struct ProcessGroup {
    /// 名稱在系統資訊緩衝區內的位元組位移
    name_offset: usize,
    /// 名稱長度（位元組，恆為偶數）
    name_len: usize,
    cpu_time_delta: u64,
    memory_bytes: u64,
    instances: u32,
}

/// 處理序排行取樣器（`NtQuerySystemInformation(SystemProcessInformation)`：單次系統呼叫取得全部處理序，
/// 不需逐一 `OpenProcess`，受保護處理序亦可讀取，免管理員權限）。
struct ProcessSampler {
    /// 以 `u64` 為單位配置以保證 8 位元組對齊。
    buffer: Vec<u64>,
    /// 前次取樣：PID → (建立時間, 累計處理器時間 100ns)
    previous: HashMap<u32, (i64, u64)>,
    current: HashMap<u32, (i64, u64)>,
    groups: HashMap<u64, ProcessGroup>,
    sampled_at: Option<Instant>,
    logical_cores: u16,
}

impl ProcessSampler {
    fn new(logical_cores: u16) -> Self {
        Self {
            buffer: Vec::new(),
            previous: HashMap::new(),
            current: HashMap::new(),
            groups: HashMap::new(),
            sampled_at: None,
            logical_cores: logical_cores.max(1),
        }
    }

    /// 呼叫系統取得處理序清單，回傳有效位元組數。
    fn query(&mut self) -> Option<usize> {
        if self.buffer.is_empty() {
            self.buffer.resize(64 * 1024, 0);
        }
        for _ in 0..4 {
            let capacity = self.buffer.len() * 8;
            let mut returned: u32 = 0;
            // SAFETY: 緩衝區可寫且長度正確；核心最多寫入 `capacity` 位元組並回報所需大小。
            let status = unsafe {
                NtQuerySystemInformation(
                    SystemProcessInformation,
                    self.buffer.as_mut_ptr().cast::<c_void>(),
                    u32::try_from(capacity).unwrap_or(u32::MAX),
                    &raw mut returned,
                )
            };
            if status.is_ok() {
                return Some((returned as usize).min(capacity));
            }
            if status.0 != STATUS_INFO_LENGTH_MISMATCH {
                return None;
            }
            // 預留 25% 空間吸收兩次呼叫之間新增的處理序與執行緒
            let needed = (returned as usize).max(capacity) + capacity / 4;
            self.buffer.resize(needed.div_ceil(8), 0);
        }
        None
    }

    #[allow(clippy::too_many_lines)]
    fn sample(&mut self) -> Option<ProcessSnapshot> {
        let valid_len = self.query()?;
        let now = Instant::now();
        // 很久以前的一次不能當基線：從頭計算，下一次取樣才有使用率
        if self
            .sampled_at
            .is_some_and(|at| now.duration_since(at) > BASELINE_MAX_AGE)
        {
            self.sampled_at = None;
            self.previous.clear();
        }
        let elapsed_100ns = self
            .sampled_at
            .map(|at| now.duration_since(at).as_nanos() / 100)
            .and_then(|v| u64::try_from(v).ok())
            .filter(|&v| v > 0);

        self.current.clear();
        self.groups.clear();
        let base = self.buffer.as_ptr().cast::<u8>();
        // SAFETY: `valid_len` 不超過緩衝區容量（見 `query`），且這段位元組已由核心初始化；
        // 緩衝區在本函式結束前不會被修改或重新配置。
        let bytes: &[u8] = unsafe { std::slice::from_raw_parts(base, valid_len) };
        let entry_size = std::mem::size_of::<SYSTEM_PROCESS_INFORMATION>();
        let mut offset = 0usize;
        let mut process_count = 0u32;
        let mut thread_count = 0u32;

        while offset
            .checked_add(entry_size)
            .is_some_and(|end| end <= valid_len)
        {
            // SAFETY: 上方已確認整個結構落在核心寫入的範圍內；以 `read_unaligned` 複製，
            // 不對位址對齊做任何假設。
            let entry = unsafe {
                std::ptr::read_unaligned(base.add(offset).cast::<SYSTEM_PROCESS_INFORMATION>())
            };
            // PID 不會超過 32 位元；取低 32 位元即可
            let pid = u32::try_from(entry.UniqueProcessId.0 as usize & 0xFFFF_FFFF).unwrap_or(0);
            // `Reserved1` 為未公開但長期穩定的欄位：[0..8] 私有工作集、[24..32] 建立時間、
            // [32..40] 使用者模式時間、[40..48] 核心模式時間（皆為 100ns 單位）。
            let private_ws = read_u64(&entry.Reserved1, 0);
            let create_time = read_i64(&entry.Reserved1, 24);
            let cpu_time =
                read_u64(&entry.Reserved1, 32).saturating_add(read_u64(&entry.Reserved1, 40));

            // PID 0 為系統閒置處理序，其「處理器時間」是閒置時間，不列入排行
            if pid != 0 {
                process_count += 1;
                thread_count = thread_count.saturating_add(entry.NumberOfThreads);
                self.current.insert(pid, (create_time, cpu_time));
                let delta = match self.previous.get(&pid) {
                    Some(&(prev_create, prev_time)) if prev_create == create_time => {
                        cpu_time.saturating_sub(prev_time)
                    }
                    _ => 0,
                };

                // 映像名稱字串位於同一緩衝區內；換算為位移後以安全切片存取（越界即略過）
                let name_offset = (entry.ImageName.Buffer.0 as usize).wrapping_sub(base as usize);
                let name_len = usize::from(entry.ImageName.Length) & !1;
                let name_bytes = name_offset
                    .checked_add(name_len)
                    .and_then(|end| bytes.get(name_offset..end))
                    .filter(|slice| !slice.is_empty());
                if let Some(name_bytes) = name_bytes {
                    let group = self
                        .groups
                        .entry(hash_name_lowercase(utf16_units(name_bytes)))
                        .or_insert(ProcessGroup {
                            name_offset,
                            name_len,
                            cpu_time_delta: 0,
                            memory_bytes: 0,
                            instances: 0,
                        });
                    group.cpu_time_delta = group.cpu_time_delta.saturating_add(delta);
                    group.memory_bytes = group.memory_bytes.saturating_add(private_ws);
                    group.instances += 1;
                }
            }

            let next = entry.NextEntryOffset as usize;
            if next == 0 {
                break;
            }
            offset = offset.saturating_add(next);
        }

        std::mem::swap(&mut self.previous, &mut self.current);
        self.sampled_at = Some(now);

        let capacity_100ns = elapsed_100ns.map(|e| e.saturating_mul(u64::from(self.logical_cores)));
        let to_sample = |group: &ProcessGroup| -> ProcessSample {
            let name_bytes = bytes
                .get(group.name_offset..group.name_offset + group.name_len)
                .unwrap_or(&[]);
            let name: String = char::decode_utf16(utf16_units(name_bytes))
                .map(|r| r.unwrap_or('\u{FFFD}'))
                .collect();
            #[allow(clippy::cast_precision_loss)]
            let cpu_pct = capacity_100ns.map_or(UNKNOWN_PCT, |capacity| {
                pct_f32(group.cpu_time_delta as f64 / capacity as f64 * 100.0)
            });
            ProcessSample {
                name: display_process_name(&name),
                instances: u16::try_from(group.instances).unwrap_or(u16::MAX),
                cpu_pct,
                memory_bytes: group.memory_bytes,
            }
        };

        let top_cpu = if capacity_100ns.is_some() {
            top_groups(&self.groups, |g| (g.cpu_time_delta, g.memory_bytes))
                .iter()
                .map(to_sample)
                .collect()
        } else {
            // 尚無前次基線時無法計算使用率，誠實回傳空榜單
            Vec::new()
        };
        let top_memory = top_groups(&self.groups, |g| (g.memory_bytes, g.cpu_time_delta))
            .iter()
            .map(to_sample)
            .collect();

        Some(ProcessSnapshot {
            top_cpu,
            top_memory,
            process_count,
            thread_count,
        })
    }
}

/// 將小端序位元組切片視為 UTF-16 單元序列（不要求位址對齊）。
fn utf16_units(bytes: &[u8]) -> impl Iterator<Item = u16> + '_ {
    bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
}

/// 自位元組陣列指定位移讀取小端序 `i64`（越界時回傳 0）。
fn read_i64(bytes: &[u8], offset: usize) -> i64 {
    bytes
        .get(offset..offset + 8)
        .and_then(|slice| <[u8; 8]>::try_from(slice).ok())
        .map_or(0, i64::from_le_bytes)
}

/// 自位元組陣列指定位移讀取非負的小端序 64 位元整數（負值或越界時回傳 0）。
fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::try_from(read_i64(bytes, offset)).unwrap_or(0)
}

/// 對映像名稱做不分大小寫的 FNV-1a 雜湊（作為彙總鍵，避免為每個處理序配置字串）。
fn hash_name_lowercase(name: impl Iterator<Item = u16>) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for unit in name {
        let folded = if (0x41..=0x5A).contains(&unit) {
            unit + 0x20
        } else {
            unit
        };
        hash ^= u64::from(folded);
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
    }
    hash
}

/// 取出依指定鍵由高至低排序的前 [`TOP_PROCESS_COUNT`] 個彙總列。
fn top_groups(
    groups: &HashMap<u64, ProcessGroup>,
    key: impl Fn(&ProcessGroup) -> (u64, u64),
) -> Vec<ProcessGroup> {
    let mut top: Vec<ProcessGroup> = Vec::with_capacity(TOP_PROCESS_COUNT + 1);
    for group in groups.values() {
        let pos = top.partition_point(|existing| key(existing) >= key(group));
        if pos < TOP_PROCESS_COUNT {
            top.insert(pos, *group);
            top.truncate(TOP_PROCESS_COUNT);
        }
    }
    top
}

/// 將映像檔名轉為顯示名稱（去除 `.exe` 副檔名）。
fn display_process_name(image: &str) -> String {
    let trimmed = image.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower
        .strip_suffix(".exe")
        .map_or(trimmed, |stem| &trimmed[..stem.len()])
        .to_string()
}

/// 查詢記憶體細項（`GetPerformanceInfo`：單次系統呼叫、零配置）。
fn query_memory_detail() -> Option<MemoryDetailSnapshot> {
    let mut info = PERFORMANCE_INFORMATION::default();
    let size = u32::try_from(std::mem::size_of::<PERFORMANCE_INFORMATION>()).unwrap_or(0);
    info.cb = size;
    // SAFETY: 傳入大小正確且可寫的 `PERFORMANCE_INFORMATION`。
    unsafe { GetPerformanceInfo(&raw mut info, size).ok()? };
    let page = info.PageSize as u64;
    let pages = |count: usize| (count as u64).saturating_mul(page);
    Some(MemoryDetailSnapshot {
        committed_bytes: pages(info.CommitTotal),
        commit_limit_bytes: pages(info.CommitLimit),
        cached_bytes: pages(info.SystemCache),
        kernel_paged_bytes: pages(info.KernelPaged),
        kernel_nonpaged_bytes: pages(info.KernelNonpaged),
    })
}

/// 進階效能採集器集合（由 [`crate::collectors::WindowsTelemetryProvider`] 持有並於工作執行緒呼叫）。
pub(crate) struct PerformanceCollectors {
    cpu_cores: Lazy<CpuCoresQuery>,
    disk_io: Lazy<DiskIoQuery>,
    gpu_detail: Lazy<GpuDetailQuery>,
    thermal: Lazy<ThermalQuery>,
    processes: ProcessSampler,
}

impl PerformanceCollectors {
    /// 建立採集器集合（不做任何系統呼叫；各頻道第一次取樣時才開啟查詢）。
    pub(crate) fn new(logical_cores: u16) -> Self {
        Self {
            cpu_cores: Lazy::Untried,
            disk_io: Lazy::Untried,
            gpu_detail: Lazy::Untried,
            thermal: Lazy::Untried,
            processes: ProcessSampler::new(logical_cores),
        }
    }

    /// 即將讀取 `due`：太舊的基線先一起換新，之後只需要等一次。
    pub(crate) fn renew_baselines(&mut self, due: ChannelSet) {
        if due.contains(TelemetryChannel::CpuCores)
            && let Some(cores) = self.cpu_cores.get_or_init(CpuCoresQuery::open)
        {
            cores.query.renew();
        }
        if due.contains(TelemetryChannel::DiskIo)
            && let Some(disk) = self.disk_io.get_or_init(DiskIoQuery::open)
        {
            disk.query.renew();
        }
        if (due.contains(TelemetryChannel::GpuDetail) || due.contains(TelemetryChannel::GpuEngine))
            && let Some(gpu) = self.gpu_detail.get_or_init(GpuDetailQuery::open)
        {
            gpu.query.renew();
        }
    }

    pub(crate) fn sample_cpu_cores(&mut self, perf: &mut PerformanceBatch) {
        // 剛開啟查詢、尚無第二筆樣本時回傳 `None`，此時保留前值
        if let Some(snapshot) = self
            .cpu_cores
            .get_or_init(CpuCoresQuery::open)
            .and_then(CpuCoresQuery::sample)
        {
            perf.cpu_cores = Some(snapshot);
        }
    }

    /// 最近一次 [`Self::sample_cpu_cores`] 中全部處理器的（使用率、時脈）。
    pub(crate) fn cpu_total(&self) -> Option<(f32, u32)> {
        match &self.cpu_cores {
            Lazy::Ready(query) => query.total.reading(),
            Lazy::Untried | Lazy::Failed => None,
        }
    }

    pub(crate) fn sample_processes(&mut self, perf: &mut PerformanceBatch) {
        if let Some(snapshot) = self.processes.sample() {
            perf.processes = Some(snapshot);
        }
    }

    pub(crate) fn sample_disk_io(&mut self, perf: &mut PerformanceBatch) {
        if let Some(snapshot) = self
            .disk_io
            .get_or_init(DiskIoQuery::open)
            .and_then(DiskIoQuery::sample)
        {
            perf.disk_io = Some(snapshot);
        }
    }

    pub(crate) fn sample_gpu_detail(&mut self, perf: &mut PerformanceBatch) {
        // 取不到就清空（顯示卡停用或移除）：保留前值會讓卡片一直顯示已不存在的顯示卡
        perf.gpu_detail = self
            .gpu_detail
            .get_or_init(GpuDetailQuery::open)
            .and_then(GpuDetailQuery::sample);
    }

    /// 只有卡片要摘要、沒有卡片要細項時：同一個查詢，只發布摘要。
    pub(crate) fn sample_gpu_summary(&mut self) -> Option<GpuSnapshot> {
        self.gpu_detail
            .get_or_init(GpuDetailQuery::open)
            .and_then(GpuDetailQuery::sample)
            .and_then(|detail| gpu_summary(&detail))
    }

    pub(crate) fn sample_memory_detail(perf: &mut PerformanceBatch) {
        if let Some(snapshot) = query_memory_detail() {
            perf.memory_detail = Some(snapshot);
        }
    }

    pub(crate) fn sample_thermal_zones(&mut self, perf: &mut PerformanceBatch) {
        // 硬體或虛擬機未提供溫度區域時誠實回傳空清單
        perf.thermal_zones = Some(
            self.thermal
                .get_or_init(ThermalQuery::open)
                .map_or_else(Vec::new, ThermalQuery::sample),
        );
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn an_old_or_missing_baseline_is_never_the_start_of_a_rate() {
        let ago = |secs| Instant::now().checked_sub(Duration::from_secs(secs));
        let mut all = PerformanceCollectors::new(1);
        let mut due = ChannelSet::default();
        for channel in [
            TelemetryChannel::CpuCores,
            TelemetryChannel::DiskIo,
            TelemetryChannel::GpuDetail,
        ] {
            due.insert(channel);
        }
        all.renew_baselines(due);
        let queries = [
            all.cpu_cores.get_or_init(|| None).map(|q| &q.query),
            all.disk_io.get_or_init(|| None).map(|q| &q.query),
            all.gpu_detail.get_or_init(|| None).map(|q| &q.query),
        ];
        // 建置機可能沒有其中某一種計數器
        for query in queries.into_iter().flatten() {
            let opened = query.collected_at.get().expect("開啟後已有基線");
            assert!(query.collect_rates());
            let read = query.collected_at.get().expect("讀過");
            assert!(read - opened >= RATE_BASELINE, "第一次的間隔太短");
            // 正常的間隔：沿用上一次，不另取基線
            query.collected_at.set(ago(3));
            let before = query.collected_at.get();
            query.renew();
            assert_eq!(query.collected_at.get(), before);
            // 頻道停了十分鐘後再訂閱
            if let Some(old) = ago(600) {
                query.collected_at.set(Some(old));
                query.renew();
                let at = query.collected_at.get().expect("基線");
                assert!(at.elapsed() < BASELINE_MAX_AGE, "沿用了十分鐘前的基線");
            }
        }
        let mut sampler = ProcessSampler::new(1);
        assert!(sampler.sample().is_some_and(|s| s.top_cpu.is_empty()));
        std::thread::sleep(RATE_BASELINE);
        assert!(sampler.sample().is_some_and(|s| !s.top_cpu.is_empty()));
        if let Some(old) = ago(600) {
            sampler.sampled_at = Some(old);
            assert!(sampler.sample().is_some_and(|s| s.top_cpu.is_empty()));
        }
    }

    fn adapter(luid: u32, software: bool, dedicated_total: u64) -> GpuAdapterInfo {
        GpuAdapterInfo {
            name: format!("GPU {luid}"),
            luid: LUID {
                LowPart: luid,
                HighPart: 0,
            },
            software,
            dedicated_total,
            shared_total: 1,
        }
    }

    /// 遠端桌面與虛擬機器：列得出來的實體顯示卡沒有計數器，負載記在軟體顯示卡上。
    #[test]
    fn the_software_adapter_is_used_only_when_no_real_one_reports() {
        let pick = |all: &[GpuAdapterInfo], busy: &[u32], current: Option<u32>, settled| {
            let current = current.map(|low| LUID {
                LowPart: low,
                HighPart: 0,
            });
            // 每張都有記憶體用量：不能因此當成有負載
            let reports = |l: LUID| {
                if busy.contains(&l.LowPart) {
                    Reports::Engines
                } else {
                    Reports::Memory
                }
            };
            choose_adapter(all, reports, current, settled).map(|a| a.luid.LowPart)
        };
        let remote = [
            adapter(1, true, 0),
            adapter(2, false, 0),
            adapter(3, false, 0),
        ];
        assert_eq!(pick(&remote, &[1], None, false), Some(1));
        assert_eq!(pick(&remote, &[1], Some(1), false), Some(1));
        // 有實體顯示卡回報：不看軟體顯示卡，專用記憶體大的優先
        let real = [
            adapter(1, true, 0),
            adapter(2, false, 0),
            adapter(3, false, 8),
        ];
        assert_eq!(pick(&real, &[1, 2, 3], None, false), Some(3));
        assert_eq!(pick(&real, &[1, 2, 3], Some(1), false), Some(3));
        // 漏掉一拍不換來換去，持續沒有才換
        assert_eq!(pick(&real, &[1], Some(3), false), Some(3));
        assert_eq!(pick(&real, &[], Some(1), false), Some(1));
        assert_eq!(pick(&real, &[1], Some(3), true), Some(1));
        // 獨立顯示卡閒置、內建顯示卡有負載：留在獨立顯示卡
        assert_eq!(pick(&real, &[1, 2], Some(3), true), Some(3));
        // 目前那張已經不在（遠端桌面中斷）：立刻換
        assert_eq!(pick(&real[..2], &[2], Some(3), false), Some(2));
        // 一樣大時不因列舉順序改變而更換
        assert_eq!(pick(&remote, &[2, 3], Some(3), false), Some(3));
        assert_eq!(pick(&remote, &[], None, false), Some(2));
        assert_eq!(pick(&[], &[], None, false), None);
    }

    /// 用某種引擎的程式結束後那一行寫 0%，不會少一行而讓走勢圖跳動；讀不到的才不列出。
    #[test]
    fn an_idle_engine_stays_listed_and_an_unreadable_one_does_not() {
        let bucket = |kind: &str, value, unreadable| EngineBucket {
            kind: kind.to_string(),
            nodes: Vec::new(),
            value,
            unreadable,
        };
        let list = |buckets: &[EngineBucket], readable| -> Vec<(String, f32)> {
            engine_usages(buckets, readable)
                .into_iter()
                .map(|e| (e.kind, e.utilization_pct))
                .collect()
        };
        let running = [
            bucket("3D", Some(12.0), false),
            bucket("VideoDecode", None, false),
            bucket("Copy", None, true),
        ];
        assert_eq!(
            list(&running, true),
            [("3D".to_string(), 12.0), ("VideoDecode".to_string(), 0.0)]
        );
        let idle = [bucket("3D", None, true), bucket("Copy", None, false)];
        assert!(list(&idle, false).is_empty());
    }

    /// 同一種有兩個引擎時看最忙的那個，同一個引擎才把各程式加起來；與工作管理員相同。
    #[test]
    fn engines_of_one_kind_are_not_added_together() {
        let mut copy = EngineBucket {
            kind: "Copy".to_string(),
            nodes: Vec::new(),
            value: None,
            unreadable: false,
        };
        for (name, value) in [
            ("pid_4_luid_0x0_0x1_phys_0_eng_1_engtype_Copy", 30.0),
            ("pid_8_luid_0x0_0x1_phys_0_eng_1_engtype_Copy", 25.0),
            ("pid_8_luid_0x0_0x1_phys_0_eng_12_engtype_Copy", 40.0),
        ] {
            copy.add(engine_node(name), value);
        }
        assert_eq!(copy.value, Some(55.0));
    }

    /// 真實的讀數：有任何一張顯示卡回報負載時，就讀得到使用率。
    #[test]
    fn a_reporting_adapter_is_never_left_out() {
        let Some(mut query) = GpuDetailQuery::open() else {
            return;
        };
        let detail = query.sample();
        let names = query.instance_names(Some(query.engines));
        let busy = |a: &GpuAdapterInfo| {
            let key = luid_instance_key(a.luid);
            names.iter().any(|n| instance_matches_luid(n, Some(&key)))
        };
        let adapters = list_adapters();
        let chosen = query.adapter.as_ref().and_then(|(_, a)| a.as_ref());
        if adapters.iter().any(busy) {
            assert!(detail.is_some());
            let real_busy = adapters.iter().any(|a| !a.software && busy(a));
            assert!(chosen.is_some_and(|a| busy(a) || (real_busy && !a.software)));
        }
    }

    #[test]
    fn disks_without_readings_are_unknown_and_no_disks_is_an_empty_list() {
        let row = |name: &str, read, write, active_pct| DiskRow {
            name: name.to_string(),
            read,
            write,
            active_pct,
        };
        // 真的沒有磁碟
        assert_eq!(disk_snapshot(Vec::new()), Some(DiskIoSnapshot::default()));
        // 有磁碟但讀不到寫入速率：沒有快照，不寫成 0，也不說「沒有磁碟」
        assert_eq!(disk_snapshot(vec![row("0 C:", Some(5), None, None)]), None);
        // 讀不到活動時間：速率照常，活動時間標為未知
        let snapshot = disk_snapshot(vec![
            row("1 D:", Some(0), Some(0), Some(0.0)),
            row("0 C:", Some(5), Some(7), None),
        ])
        .expect("snapshot");
        assert_eq!(snapshot.devices.len(), 2);
        assert_eq!(snapshot.devices[0].write_bytes_per_sec, 7);
        assert_eq!(
            deskkit_common::known_pct(snapshot.devices[0].active_pct),
            None
        );
        assert_eq!(
            deskkit_common::known_pct(snapshot.devices[1].active_pct),
            Some(0.0)
        );
    }

    #[test]
    fn the_total_row_is_the_one_for_all_processors() {
        let wide = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
        assert!(is_total_instance(&wide("_Total")));
        for other in ["0,_Total", "0,0", "", "_Total2"] {
            assert!(!is_total_instance(&wide(other)), "{other}");
        }
        assert_eq!(TotalRow::default().reading(), None);
        let row = TotalRow {
            utility_pct: Some(37.5),
            base_mhz: Some(3_600.0),
            performance_pct: Some(125.0),
        };
        assert_eq!(row.reading(), Some((37.5, 4_500)));
        // 讀不到效能百分比時不把基準時脈當成目前時脈
        let unknown = TotalRow {
            performance_pct: None,
            ..row
        };
        assert_eq!(unknown.reading(), Some((37.5, 0)));
    }

    #[test]
    fn parses_processor_instance_names() {
        let wide = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(parse_core_instance(&wide("0,0")), Some((0, 0)));
        assert_eq!(parse_core_instance(&wide("1,37")), Some((1, 37)));
        assert_eq!(parse_core_instance(&wide("0,_Total")), None);
        assert_eq!(parse_core_instance(&wide("_Total")), None);
        assert_eq!(parse_core_instance(&wide("")), None);
        assert_eq!(parse_core_instance(&wide("3")), None);
    }

    #[test]
    fn matches_gpu_instances_by_luid_case_insensitively() {
        let key = luid_instance_key(LUID {
            LowPart: 0xC4D3,
            HighPart: 0,
        });
        assert_eq!(key, "luid_0x00000000_0x0000c4d3");
        let engine = "pid_1234_luid_0x00000000_0x0000C4D3_phys_0_eng_0_engtype_3D";
        assert!(instance_matches_luid(engine, Some(&key)));
        assert!(instance_matches_luid(engine, None));
        assert!(!instance_matches_luid(
            "pid_1234_luid_0x00000000_0x0000AAAA_phys_0_eng_0_engtype_3D",
            Some(&key)
        ));
        assert!(!instance_matches_luid("luid_0x0", Some(&key)));
    }

    #[test]
    fn cleans_process_and_thermal_names() {
        assert_eq!(display_process_name("chrome.exe"), "chrome");
        assert_eq!(display_process_name("Code.EXE"), "Code");
        assert_eq!(display_process_name("System"), "System");
        assert_eq!(clean_thermal_zone_name(r"\_TZ.THM0"), "THM0");
        assert_eq!(clean_thermal_zone_name("TZ00"), "TZ00");
        assert_eq!(
            hash_name_lowercase("Chrome.exe".encode_utf16()),
            hash_name_lowercase("chrome.EXE".encode_utf16())
        );
    }

    #[test]
    fn keeps_top_groups_sorted_descending() {
        let mut groups = HashMap::new();
        for i in 0..20u64 {
            groups.insert(
                i,
                ProcessGroup {
                    name_offset: 0,
                    name_len: 0,
                    cpu_time_delta: i * 10,
                    memory_bytes: 1_000 - i,
                    instances: 1,
                },
            );
        }
        let by_cpu = top_groups(&groups, |g| (g.cpu_time_delta, g.memory_bytes));
        assert_eq!(by_cpu.len(), TOP_PROCESS_COUNT);
        assert_eq!(by_cpu[0].cpu_time_delta, 190);
        assert!(
            by_cpu
                .windows(2)
                .all(|w| w[0].cpu_time_delta >= w[1].cpu_time_delta)
        );
        let by_mem = top_groups(&groups, |g| (g.memory_bytes, g.cpu_time_delta));
        assert_eq!(by_mem[0].memory_bytes, 1_000);
    }

    /// 實機取樣：驗證各進階頻道在本機回傳合理數值，並量測單次取樣耗時
    /// （`cargo test -p deskkit-telemetry live_performance -- --nocapture` 可看到實測數字）。
    #[test]
    #[allow(clippy::too_many_lines)]
    fn live_performance_channels_return_plausible_values() {
        let logical =
            u16::try_from(std::thread::available_parallelism().map_or(1, std::num::NonZero::get))
                .unwrap_or(1);
        let mut collectors = PerformanceCollectors::new(logical);
        let mut perf = PerformanceBatch::default();

        let timed = |label: &str, f: &mut dyn FnMut()| {
            let started = Instant::now();
            f();
            println!("[perf] {label}: {} us", started.elapsed().as_micros());
        };

        // 第一輪：開啟查詢並建立基線
        timed("cpu.cores 開啟+基線", &mut || {
            collectors.sample_cpu_cores(&mut perf);
        });
        timed("process.top 基線", &mut || {
            collectors.sample_processes(&mut perf);
        });
        timed("disk.io 開啟+基線", &mut || {
            collectors.sample_disk_io(&mut perf);
        });
        timed("gpu.detail 開啟+基線", &mut || {
            collectors.sample_gpu_detail(&mut perf);
        });
        timed("sensors.thermal 開啟", &mut || {
            collectors.sample_thermal_zones(&mut perf);
        });
        std::thread::sleep(Duration::from_millis(1_100));

        // 第二輪起為穩態取樣；取多輪觀察耗時
        for round in 0..3 {
            println!("[perf] --- 穩態第 {} 輪 ---", round + 1);
            timed("cpu.cores", &mut || collectors.sample_cpu_cores(&mut perf));
            timed("process.top", &mut || {
                collectors.sample_processes(&mut perf);
            });
            timed("disk.io", &mut || collectors.sample_disk_io(&mut perf));
            timed("gpu.detail", &mut || {
                collectors.sample_gpu_detail(&mut perf);
            });
            timed("memory.detail", &mut || {
                PerformanceCollectors::sample_memory_detail(&mut perf);
            });
            timed("sensors.thermal", &mut || {
                collectors.sample_thermal_zones(&mut perf);
            });
            std::thread::sleep(Duration::from_millis(1_050));
        }

        let cores = perf.cpu_cores.as_ref().expect("cpu cores snapshot");
        println!("[perf] 每核心: {:?}", cores.cores);
        assert_eq!(cores.cores.len(), usize::from(logical));
        assert!(
            cores
                .cores
                .iter()
                .all(|c| (0.0..=100.0).contains(&c.utility_pct))
        );

        let (total, mhz) = collectors.cpu_total().expect("cpu total");
        println!("[perf] 合計: {total:.1}% {mhz} MHz");
        assert!((0.0..=100.0).contains(&total));

        let procs = perf.processes.as_ref().expect("process snapshot");
        println!(
            "[perf] 處理序 {} 個 / 執行緒 {} 個",
            procs.process_count, procs.thread_count
        );
        for p in procs.top_cpu.iter().take(5) {
            println!(
                "[perf]   CPU 榜 {} x{} {:.1}% {} MiB",
                p.name,
                p.instances,
                p.cpu_pct,
                p.memory_bytes / (1024 * 1024)
            );
        }
        for p in procs.top_memory.iter().take(5) {
            println!(
                "[perf]   記憶體榜 {} x{} {} MiB",
                p.name,
                p.instances,
                p.memory_bytes / (1024 * 1024)
            );
        }
        assert!(procs.process_count > 5);
        assert!(procs.thread_count >= procs.process_count);
        assert_eq!(procs.top_memory.len(), TOP_PROCESS_COUNT);
        assert_eq!(procs.top_cpu.len(), TOP_PROCESS_COUNT);
        assert!(procs.top_memory[0].memory_bytes > 1024 * 1024);
        assert!(procs.top_memory.iter().all(|p| !p.name.is_empty()));
        let cpu_sum: f32 = procs.top_cpu.iter().map(|p| p.cpu_pct).sum();
        assert!((0.0..=100.5).contains(&cpu_sum));

        let disks = perf.disk_io.as_ref().expect("disk io snapshot");
        println!("[perf] 磁碟: {:?}", disks.devices);
        assert_ne!(disks.devices.len(), 0);
        assert!(
            disks
                .devices
                .iter()
                .all(|d| (0.0..=100.0).contains(&d.active_pct))
        );

        let mem = perf.memory_detail.as_ref().expect("memory detail");
        println!("[perf] 記憶體細項: {mem:?}");
        assert!(mem.committed_bytes > 0);
        assert!(mem.commit_limit_bytes >= mem.committed_bytes);

        println!("[perf] GPU 細項: {:?}", perf.gpu_detail);
        println!("[perf] 溫度區域: {:?}", perf.thermal_zones);
        assert!(perf.thermal_zones.is_some());
        if let Some(zones) = perf.thermal_zones.as_ref() {
            assert!(zones.iter().all(|z| z.celsius > 1.0 && z.celsius < 150.0));
        }
    }
}
