//! 行程自我健康監測與當機診斷鉤子（對應 `P1-07`）。
//!
//! 提供：
//! - 輕量級原生地行程資源採樣（[`sample_process_health`]：Handle、GDI/USER 物件、Private Bytes、Working Set）
//! - 門檻健康評估（[`ProcessHealthLimits`] / [`HealthStatus`]）
//! - 免崩潰當機診斷鉤子（[`install_crash_diagnostics_hook`]）：於 panic 時寫入結構化 `crash-<unix_secs>.log`，
//!   並透過動態載入 `dbghelp.dll` 盡力寫出 `MiniDumpWriteDump`（`crash-<unix_secs>.dmp`）。
//! - 原生例外（存取違規等）的最後防線（[`install_unhandled_exception_filter`]，`FP-18`）：
//!   寫出含例外資訊的傾印與當機紀錄後交回 Windows 錯誤回報，由 [`register_application_restart`]
//!   自動重新啟動。

#![allow(unsafe_code)]

use std::backtrace::Backtrace;
use std::ffi::c_void;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Write as _;
use std::os::windows::io::AsRawHandle;
use std::panic::{self, AssertUnwindSafe, PanicHookInfo};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
    GetGuiResources, GetProcessHandleCount, Sleep,
};
use windows::core::{s, w};

/// `MiniDumpNormal` (`0x0000_0000`)：記錄執行緒堆疊與模組資訊，檔案精簡且不傾印大型堆積記憶體。
const MINI_DUMP_NORMAL: u32 = 0x0000_0000;
/// `EXCEPTION_CONTINUE_SEARCH`：交回 Windows 錯誤回報（之後依 [`register_application_restart`] 重新啟動）。
const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
/// `RESTART_NO_PATCH | RESTART_NO_REBOOT`：只在當機或無回應時重新啟動，不因更新或重開機而啟動。
const RESTART_ONLY_AFTER_FAILURE: u32 = 0x4 | 0x8;

/// 原生例外篩選器寫入當機紀錄的資料夾（只設定一次）。
static NATIVE_CRASH_DIR: OnceLock<PathBuf> = OnceLock::new();
/// 常駐工作階段標記檔（`FP-18`）：兩種當機處理都在其中附加 `crashed=<unix>`，
/// 下次啟動據此判斷「這個工作階段」確實當機（不受其他 DeskKit 行程或時鐘調整影響）。
static SESSION_MARKER: OnceLock<PathBuf> = OnceLock::new();

/// 預先建立的傾印執行緒（篩選器內不配置記憶體、不建立執行緒，只喚醒它並有限等待）。
static CRASH_WRITER: OnceLock<thread::Thread> = OnceLock::new();
/// 篩選器已進入（防止篩選器內再發生例外時重入）。
static FILTER_ENTERED: AtomicBool = AtomicBool::new(false);
/// 第一個進入篩選器的執行緒 ID（同一執行緒重入立即交回；其他執行緒同時當機則等傾印寫完）。
static FILTER_THREAD_ID: AtomicU32 = AtomicU32::new(0);
/// 傾印執行緒自己的執行緒 ID（它自己出錯時不能等待自己寫完）。
static WRITER_THREAD_ID: AtomicU32 = AtomicU32::new(0);
/// 當機資料夾保留的傾印檔與紀錄檔數量（啟動時清理較舊的，避免連續當機塞滿磁碟）。
const KEEP_CRASH_DUMPS: usize = 10;
const KEEP_CRASH_LOGS: usize = 50;
/// 安裝時預先解析的 `dbghelp!MiniDumpWriteDump`（當機時不再取用載入器鎖；0＝未解析）。
static MINIDUMP_WRITE_DUMP: AtomicUsize = AtomicUsize::new(0);
/// 篩選器要求傾印執行緒開始寫入。
static WRITE_REQUESTED: AtomicBool = AtomicBool::new(false);
/// 傾印執行緒寫完（成功與否）。
static WRITE_DONE: AtomicBool = AtomicBool::new(false);
/// 篩選器交給傾印執行緒的例外內容（`EXCEPTION_POINTERS` 位址、執行緒、代碼與位址）。
static EXCEPTION_POINTERS_ADDR: AtomicUsize = AtomicUsize::new(0);
static EXCEPTION_THREAD_ID: AtomicU32 = AtomicU32::new(0);
static EXCEPTION_CODE: AtomicU32 = AtomicU32::new(0);
static EXCEPTION_ADDRESS: AtomicUsize = AtomicUsize::new(0);
/// 篩選器等待傾印完成的上限：超過就交回 Windows（寧可少一份傾印，也不讓行程卡住而無法重新啟動）。
const CRASH_WRITE_TIMEOUT_MS: u32 = 10_000;
/// 篩選器輪詢傾印完成的間隔。
const CRASH_WRITE_POLL_MS: u32 = 20;

/// `EXCEPTION_RECORD` 的前段欄位（`winnt.h`；只讀取例外代碼與位址，不讀其後的參數陣列）。
#[repr(C)]
struct ExceptionRecordHead {
    code: u32,
    flags: u32,
    nested_record: *const c_void,
    address: *const c_void,
}

/// `EXCEPTION_POINTERS`（`winnt.h`）。
#[repr(C)]
struct ExceptionPointers {
    exception_record: *const ExceptionRecordHead,
    context_record: *const c_void,
}

/// `LPTOP_LEVEL_EXCEPTION_FILTER`。
type TopLevelFilterFn = unsafe extern "system" fn(*const ExceptionPointers) -> i32;
/// `kernel32!SetUnhandledExceptionFilter`。
type SetFilterFn = unsafe extern "system" fn(Option<TopLevelFilterFn>) -> Option<TopLevelFilterFn>;

/// `MINIDUMP_EXCEPTION_INFORMATION`（`dbghelp.h`，4 位元組對齊封裝）。
#[repr(C, packed(4))]
struct MinidumpExceptionInformation {
    thread_id: u32,
    exception_pointers: *const ExceptionPointers,
    client_pointers: i32,
}

/// 設定這次常駐工作階段的標記檔（只設定一次）；之後 panic 鉤子與原生例外處理都會在其中
/// 附加 `crashed=<unix_secs>`。非常駐的一次性執行（預覽、驗證）不設定，不影響當機判斷。
pub fn set_session_marker(path: PathBuf) {
    let _ = SESSION_MARKER.set(path);
}

/// 在工作階段標記附加一行 `crashed=<unix_secs>`（盡力而為，失敗忽略）。
fn append_crash_to_session_marker(unix_secs: u64) {
    let Some(path) = SESSION_MARKER.get() else {
        return;
    };
    if let Ok(mut file) = fs::OpenOptions::new().append(true).open(path) {
        let _ = writeln!(file, "crashed={unix_secs}");
    }
}

/// 安裝原生例外（存取違規、堆疊溢位等）的最後防線篩選器。
///
/// 安裝時預先建立 `deskkit-crash-writer` 執行緒；發生未處理的原生例外時，篩選器只把例外內容
/// 存進靜態變數、喚醒該執行緒並最多等待 10 秒（不配置記憶體、不建立執行緒、不取用載入器鎖），
/// 由它於 `crash_dir` 寫出含例外內容的 `crash-<unix_secs>.dmp` 與 `crash-<unix_secs>.log`，
/// 再交回 Windows 錯誤回報；若已呼叫 [`register_application_restart`]，Windows 會在行程執行
/// 超過 60 秒後的當機自動重新啟動 DeskKit。
pub fn install_unhandled_exception_filter(crash_dir: PathBuf) {
    // 當機時盡量少做事：資料夾先建好、`dbghelp.dll` 先載入並解析（刻意不釋放）
    let _ = fs::create_dir_all(&crash_dir);
    prune_crash_reports(&crash_dir, KEEP_CRASH_DUMPS, KEEP_CRASH_LOGS);
    if NATIVE_CRASH_DIR.set(crash_dir).is_err() {
        return;
    }
    preload_minidump_writer();
    let Ok(writer) = thread::Builder::new()
        .name("deskkit-crash-writer".to_string())
        // `MiniDumpWriteDump` 走訪所有執行緒堆疊時本身相當耗堆疊
        .stack_size(1024 * 1024)
        .spawn(crash_writer_loop)
    else {
        return;
    };
    if CRASH_WRITER.set(writer.thread().clone()).is_err() {
        return;
    }
    // SAFETY: `kernel32.dll` 一定已載入；以公開穩定的 C-ABI 簽名呼叫 `SetUnhandledExceptionFilter`。
    // 篩選器為 `extern "system"` 函式且只讀取 Windows 傳入的例外指標；先前的篩選器不需保留，
    // Windows 錯誤回報會在本篩選器回傳 CONTINUE_SEARCH 後接手。
    unsafe {
        let Ok(kernel32) = GetModuleHandleW(w!("kernel32.dll")) else {
            return;
        };
        let Some(proc) = GetProcAddress(kernel32, s!("SetUnhandledExceptionFilter")) else {
            return;
        };
        let set_filter = std::mem::transmute::<FarProcFn, SetFilterFn>(proc);
        let _previous = set_filter(Some(native_crash_filter));
    }
}

/// 向 Windows 註冊「當機或無回應時自動重新啟動」（不因 Windows 更新或重開機而啟動）。
///
/// 以 `kernel32!RegisterApplicationRestart` 動態解析呼叫；`args` 為重新啟動時的命令列參數
/// （不含執行檔名）。回傳是否註冊成功。
#[must_use]
pub fn register_application_restart(args: &str) -> bool {
    type RegisterRestartFn = unsafe extern "system" fn(*const u16, u32) -> i32;
    let wide: Vec<u16> = args.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `kernel32.dll` 一定已載入；以公開穩定的 C-ABI 簽名呼叫，字串在呼叫期間有效。
    unsafe {
        let Ok(kernel32) = GetModuleHandleW(w!("kernel32.dll")) else {
            return false;
        };
        let Some(proc) = GetProcAddress(kernel32, s!("RegisterApplicationRestart")) else {
            return false;
        };
        let register = std::mem::transmute::<FarProcFn, RegisterRestartFn>(proc);
        register(wide.as_ptr(), RESTART_ONLY_AFTER_FAILURE) >= 0
    }
}

/// 只保留最新的 `keep_dumps` 份 `crash-*.dmp` 與 `keep_logs` 份 `crash-*.log`（依檔名中的
/// 時間排序），刪除較舊的。在啟動時呼叫，不在當機當下做。
pub fn prune_crash_reports(crash_dir: &Path, keep_dumps: usize, keep_logs: usize) {
    let Ok(entries) = fs::read_dir(crash_dir) else {
        return;
    };
    let mut dumps: Vec<(u64, PathBuf)> = Vec::new();
    let mut logs: Vec<(u64, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(rest) = name.strip_prefix("crash-") else {
            continue;
        };
        let (stamp, list) = if let Some(stamp) = rest.strip_suffix(".dmp") {
            (stamp, &mut dumps)
        } else if let Some(stamp) = rest.strip_suffix(".log") {
            (stamp, &mut logs)
        } else {
            continue;
        };
        if let Ok(stamp) = stamp.parse::<u64>() {
            list.push((stamp, entry.path()));
        }
    }
    for (mut list, keep) in [(dumps, keep_dumps), (logs, keep_logs)] {
        list.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.0));
        for (_, path) in list.into_iter().skip(keep) {
            let _ = fs::remove_file(path);
        }
    }
}

/// 解除 [`register_application_restart`] 的註冊（正常結束時呼叫，避免之後的關機流程誤觸重新啟動）。
pub fn unregister_application_restart() {
    type UnregisterRestartFn = unsafe extern "system" fn() -> i32;
    // SAFETY: `kernel32.dll` 一定已載入；以公開穩定、無參數的 C-ABI 簽名呼叫。
    unsafe {
        let Ok(kernel32) = GetModuleHandleW(w!("kernel32.dll")) else {
            return;
        };
        let Some(proc) = GetProcAddress(kernel32, s!("UnregisterApplicationRestart")) else {
            return;
        };
        let unregister = std::mem::transmute::<FarProcFn, UnregisterRestartFn>(proc);
        let _ = unregister();
    }
}

/// 預先載入 `dbghelp.dll` 並解析 `MiniDumpWriteDump`（模組刻意常駐不釋放）：當機當下可能
/// 已持有載入器鎖，傾印執行緒屆時不能再 `LoadLibrary`。
fn preload_minidump_writer() {
    // SAFETY: 載入系統內建模組並解析公開匯出函式；模組控制代碼刻意不釋放，使解析出的函式位址
    // 在行程生命週期內持續有效。
    unsafe {
        let Ok(module) = LoadLibraryW(w!("dbghelp.dll")) else {
            return;
        };
        if module.is_invalid() {
            return;
        }
        if let Some(proc) = GetProcAddress(module, s!("MiniDumpWriteDump")) {
            MINIDUMP_WRITE_DUMP.store(proc as usize, Ordering::Release);
        }
    }
}

/// 最後防線篩選器：只做不配置記憶體、不取鎖的工作（原子變數、喚醒、`Sleep` 輪詢），
/// 也能在堆疊溢位後僅剩的保證堆疊上安全執行。
unsafe extern "system" fn native_crash_filter(info: *const ExceptionPointers) -> i32 {
    // SAFETY: 無參數查詢目前（發生例外的）執行緒 ID。
    let thread_id = unsafe { GetCurrentThreadId() };
    // 傾印執行緒自己出錯：不能等待自己寫完，直接交回 Windows
    if thread_id == WRITER_THREAD_ID.load(Ordering::Acquire) {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    if FILTER_ENTERED.swap(true, Ordering::AcqRel) {
        // 篩選器內再發生例外：不重入，直接交回 Windows
        if FILTER_THREAD_ID.load(Ordering::Acquire) == thread_id {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        // 另一個執行緒同時當機：等第一份傾印寫完再交回，免得 Windows 提早結束行程而寫不完
        wait_for_crash_write();
        return EXCEPTION_CONTINUE_SEARCH;
    }
    FILTER_THREAD_ID.store(thread_id, Ordering::Release);
    let Some(writer) = CRASH_WRITER.get() else {
        return EXCEPTION_CONTINUE_SEARCH;
    };
    // SAFETY: Windows 傳入的例外指標在篩選器執行期間有效；只讀取代碼與位址兩個欄位。
    let (code, address) = unsafe {
        info.as_ref()
            .and_then(|p| p.exception_record.as_ref())
            .map_or((0, 0), |r| (r.code, r.address as usize))
    };
    EXCEPTION_POINTERS_ADDR.store(info as usize, Ordering::Release);
    EXCEPTION_THREAD_ID.store(thread_id, Ordering::Release);
    EXCEPTION_CODE.store(code, Ordering::Release);
    EXCEPTION_ADDRESS.store(address, Ordering::Release);
    WRITE_REQUESTED.store(true, Ordering::Release);
    writer.unpark();
    wait_for_crash_write();
    // 逾時返回後傾印執行緒可能仍在讀取 `info`：Windows 錯誤回報此時會結束整個行程，
    // 不會有程式碼在指標失效後繼續使用它。
    EXCEPTION_CONTINUE_SEARCH
}

/// 有限等待傾印寫完：若當機時持有堆積鎖，傾印執行緒可能卡住——逾時就交回 Windows，
/// 讓 Windows 錯誤回報結束行程並自動重新啟動（絕不讓 DeskKit 停在無回應狀態）。
fn wait_for_crash_write() {
    let mut waited = 0;
    while !WRITE_DONE.load(Ordering::Acquire) && waited < CRASH_WRITE_TIMEOUT_MS {
        // SAFETY: `Sleep` 無前置條件。
        unsafe { Sleep(CRASH_WRITE_POLL_MS) };
        waited += CRASH_WRITE_POLL_MS;
    }
}

/// 傾印執行緒：平時停在 `park`，篩選器要求時寫出傾印、當機紀錄與工作階段標記，然後結束。
fn crash_writer_loop() {
    // SAFETY: 無參數查詢目前執行緒 ID。
    WRITER_THREAD_ID.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
    while !WRITE_REQUESTED.load(Ordering::Acquire) {
        thread::park();
    }
    let info = EXCEPTION_POINTERS_ADDR.load(Ordering::Acquire) as *const ExceptionPointers;
    let thread_id = EXCEPTION_THREAD_ID.load(Ordering::Acquire);
    let code = EXCEPTION_CODE.load(Ordering::Acquire);
    let address = EXCEPTION_ADDRESS.load(Ordering::Acquire);
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    // 先記入工作階段標記（最便宜、最重要：下次啟動靠它判斷當機），再寫傾印與紀錄
    append_crash_to_session_marker(unix_secs);
    if let Some(crash_dir) = NATIVE_CRASH_DIR.get() {
        record_native_crash(crash_dir, unix_secs, info, thread_id, code, address);
    }
    WRITE_DONE.store(true, Ordering::Release);
}

fn record_native_crash(
    crash_dir: &Path,
    unix_secs: u64,
    info: *const ExceptionPointers,
    thread_id: u32,
    code: u32,
    address: usize,
) {
    let _ = fs::create_dir_all(crash_dir);
    let dmp_path = crash_dir.join(format!("crash-{unix_secs}.dmp"));
    let exception = MinidumpExceptionInformation {
        thread_id,
        exception_pointers: info,
        client_pointers: 0,
    };
    // 本執行緒就是獨立的傾印執行緒（發生例外的執行緒正停在篩選器內等待），直接以預先解析的
    // 函式寫出；沒有預先解析時才退回動態載入
    let exception_addr = std::ptr::from_ref(&exception) as usize;
    let minidump_written = match MINIDUMP_WRITE_DUMP.load(Ordering::Acquire) {
        0 => write_minidump_on_current_thread(&dmp_path, exception_addr),
        addr => {
            // SAFETY: `addr` 是 `preload_minidump_writer` 從常駐不釋放的 `dbghelp.dll` 解析出的
            // `MiniDumpWriteDump` 位址，簽名與 `MiniDumpWriteDumpFn` 完全相符。
            let write_dump = unsafe { std::mem::transmute::<usize, MiniDumpWriteDumpFn>(addr) };
            write_minidump_with(write_dump, &dmp_path, exception_addr)
        }
    };
    let report = format_crash_log(
        unix_secs,
        std::process::id(),
        &format!("<thread {thread_id}>"),
        &format!("unhandled native exception 0x{code:08X} at 0x{address:X}"),
        "<native>",
        sample_process_health(),
        minidump_written.then_some(&dmp_path),
        "<not available for native exceptions; open the minidump>",
    );
    let _ = fs::write(crash_dir.join(format!("crash-{unix_secs}.log")), report);
}

/// 單一時間點之行程自我健康指標快照。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcessHealthSnapshot {
    /// 目前開啟之 Kernel Handle 總數
    pub handle_count: u32,
    /// 目前使用之 GDI 物件總數
    pub gdi_objects: u32,
    /// 目前使用之 USER 物件總數
    pub user_objects: u32,
    /// 私有工作集記憶體 Private Bytes (Bytes)
    pub private_bytes: u64,
    /// 工作集記憶體 Working Set (Bytes)
    pub working_set_bytes: u64,
}

impl ProcessHealthSnapshot {
    /// 依指定健康門檻評估目前快照狀態。
    #[must_use]
    pub fn evaluate(self, limits: ProcessHealthLimits) -> HealthStatus {
        evaluate_process_health(self, limits)
    }

    /// 將 `private_bytes` 轉為 MiB。
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn private_mib(self) -> f64 {
        (self.private_bytes as f64) / (1024.0 * 1024.0)
    }

    /// 將 `working_set_bytes` 轉為 MiB。
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn working_set_mib(self) -> f64 {
        (self.working_set_bytes as f64) / (1024.0 * 1024.0)
    }
}

/// 行程健康警戒門檻設定（超出時回報 [`HealthStatus::Warning`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessHealthLimits {
    /// Kernel Handle 警戒上限
    pub max_handles: u32,
    /// GDI 物件警戒上限
    pub max_gdi_objects: u32,
    /// USER 物件警戒上限
    pub max_user_objects: u32,
    /// 私有記憶體 Private Bytes 警戒上限 (Bytes)
    pub max_private_bytes: u64,
    /// 工作集記憶體 Working Set 警戒上限 (Bytes)
    pub max_working_set_bytes: u64,
}

impl Default for ProcessHealthLimits {
    fn default() -> Self {
        Self {
            max_handles: 1_500,
            max_gdi_objects: 250,
            max_user_objects: 250,
            max_private_bytes: 120 * 1024 * 1024,
            max_working_set_bytes: 200 * 1024 * 1024,
        }
    }
}

/// 行程健康檢查狀態。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HealthStatus {
    /// 所有資源指標均於門檻內
    Healthy,
    /// 一或多項資源指標超出警戒門檻，內含可讀診斷清單
    Warning(Vec<String>),
}

impl HealthStatus {
    /// 是否完全健康無警戒項目。
    #[must_use]
    pub const fn is_healthy(&self) -> bool {
        matches!(self, Self::Healthy)
    }
}

/// 整理堆積，把空閒的記憶體歸還系統。
///
/// 用在大量暫時配置剛釋放之後（啟動完成、關閉管理中心，`FP-15`），讓 Private Bytes 回到接近之前的水準。
pub fn compact_process_heap() {
    use windows::Win32::System::Memory::{
        GetProcessHeap, HEAP_FLAGS, HeapCompact, HeapOptimizeResources, HeapSetInformation,
    };
    // `HEAP_OPTIMIZE_RESOURCES_INFORMATION`：版本 1、沒有旗標
    let request = [1_u32, 0];
    // SAFETY: `request` 與傳入的長度相符，在呼叫期間存活；不指定堆積時套用到整個行程。`GetProcessHeap`
    // 回傳本行程預設堆積的有效代碼（不需釋放）。兩者都不使任何已配置的區塊失效。
    unsafe {
        let _ = HeapSetInformation(
            None,
            HeapOptimizeResources,
            Some(request.as_ptr().cast()),
            std::mem::size_of_val(&request),
        );
        if let Ok(heap) = GetProcessHeap() {
            let _ = HeapCompact(heap, HEAP_FLAGS(0));
        }
    }
}

/// 採集目前行程之 Handle、GDI/USER 物件與記憶體指標。
#[must_use]
pub fn sample_process_health() -> ProcessHealthSnapshot {
    let mut snapshot = ProcessHealthSnapshot::default();
    // SAFETY: 所有 Win32 查詢函式皆對目前行程 pseudo-handle 執行唯讀查詢，並傳入正確初始化之結構指標與位元組大小。
    unsafe {
        let process = GetCurrentProcess();

        let mut handles: u32 = 0;
        if GetProcessHandleCount(process, &raw mut handles).is_ok() {
            snapshot.handle_count = handles;
        }

        snapshot.gdi_objects = GetGuiResources(process, GR_GDIOBJECTS);
        snapshot.user_objects = GetGuiResources(process, GR_USEROBJECTS);

        let mut mem = PROCESS_MEMORY_COUNTERS_EX {
            cb: u32::try_from(std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>()).unwrap_or(0),
            ..Default::default()
        };
        if K32GetProcessMemoryInfo(process, (&raw mut mem).cast(), mem.cb).as_bool() {
            snapshot.private_bytes = u64::try_from(mem.PrivateUsage).unwrap_or(0);
            snapshot.working_set_bytes = u64::try_from(mem.WorkingSetSize).unwrap_or(0);
        }
    }
    snapshot
}

/// 依據 [`ProcessHealthLimits`] 評估 [`ProcessHealthSnapshot`] 是否存在資源洩漏或超標風險。
#[must_use]
pub fn evaluate_process_health(
    snapshot: ProcessHealthSnapshot,
    limits: ProcessHealthLimits,
) -> HealthStatus {
    let mut warnings = Vec::new();

    if snapshot.handle_count > limits.max_handles {
        warnings.push(format!(
            "handle_count {} exceeded limit {}",
            snapshot.handle_count, limits.max_handles
        ));
    }
    if snapshot.gdi_objects > limits.max_gdi_objects {
        warnings.push(format!(
            "gdi_objects {} exceeded limit {}",
            snapshot.gdi_objects, limits.max_gdi_objects
        ));
    }
    if snapshot.user_objects > limits.max_user_objects {
        warnings.push(format!(
            "user_objects {} exceeded limit {}",
            snapshot.user_objects, limits.max_user_objects
        ));
    }
    if snapshot.private_bytes > limits.max_private_bytes {
        warnings.push(format!(
            "private_bytes {:.1} MiB exceeded limit {:.1} MiB",
            snapshot.private_mib(),
            bytes_to_mib(limits.max_private_bytes),
        ));
    }
    if snapshot.working_set_bytes > limits.max_working_set_bytes {
        warnings.push(format!(
            "working_set_bytes {:.1} MiB exceeded limit {:.1} MiB",
            snapshot.working_set_mib(),
            bytes_to_mib(limits.max_working_set_bytes),
        ));
    }

    if warnings.is_empty() {
        HealthStatus::Healthy
    } else {
        HealthStatus::Warning(warnings)
    }
}

#[allow(clippy::cast_precision_loss)]
fn bytes_to_mib(bytes: u64) -> f64 {
    (bytes as f64) / (1024.0 * 1024.0)
}

/// 安裝全域 Panic 當機診斷鉤子：
///
/// 發生未捕獲 Panic 時，自動於 `crash_dir/crash-<unix_secs>.log` 寫入結構化當機報告
/// （時間戳、PID、執行緒、Panic 訊息、原始碼位置、行程健康快照與堆疊回溯），
/// 並盡力透過動態載入 `dbghelp.dll` 呼叫 `MiniDumpWriteDump` 寫出 `crash-<unix_secs>.dmp`。
///
/// 本鉤子保證自身絕不會再度 Panic。
pub fn install_crash_diagnostics_hook(crash_dir: PathBuf) {
    let previous_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let _ = panic::catch_unwind(AssertUnwindSafe(|| {
            record_crash_diagnostics(&crash_dir, info);
        }));
        let _ = panic::catch_unwind(AssertUnwindSafe(|| {
            previous_hook(info);
        }));
    }));
}

fn record_crash_diagnostics(crash_dir: &Path, info: &PanicHookInfo<'_>) {
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());

    append_crash_to_session_marker(unix_secs);
    let _ = fs::create_dir_all(crash_dir);

    let dmp_path = crash_dir.join(format!("crash-{unix_secs}.dmp"));
    let minidump_written = write_best_effort_minidump(&dmp_path);

    let payload = extract_panic_payload(info);
    let location = info.location().map_or_else(
        || "<unknown>".to_string(),
        |loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()),
    );
    let thread_name = thread::current().name().unwrap_or("<unnamed>").to_string();
    let health = sample_process_health();
    let backtrace = Backtrace::force_capture();

    let report = format_crash_log(
        unix_secs,
        std::process::id(),
        &thread_name,
        payload,
        &location,
        health,
        minidump_written.then_some(&dmp_path),
        &backtrace.to_string(),
    );

    let log_path = crash_dir.join(format!("crash-{unix_secs}.log"));
    let _ = fs::write(&log_path, report);
}

fn extract_panic_payload<'a>(info: &'a PanicHookInfo<'_>) -> &'a str {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        s
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.as_str()
    } else {
        "<non-string panic payload>"
    }
}

/// 格式化結構化當機診斷報告文字（純函式，便於單元測試驗證欄位完整性）。
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(crate) fn format_crash_log(
    unix_secs: u64,
    pid: u32,
    thread_name: &str,
    payload: &str,
    location: &str,
    health: ProcessHealthSnapshot,
    minidump_path: Option<&Path>,
    backtrace_text: &str,
) -> String {
    let mut out = String::with_capacity(1024);
    let _ = writeln!(out, "=== DeskKit Crash Diagnostics Report ===");
    let _ = writeln!(out, "timestamp_unix_secs: {unix_secs}");
    let _ = writeln!(out, "pid: {pid}");
    let _ = writeln!(out, "thread: {thread_name}");
    let _ = writeln!(out, "location: {location}");
    let _ = writeln!(out, "panic_message: {payload}");
    let _ = writeln!(out, "health.handle_count: {}", health.handle_count);
    let _ = writeln!(out, "health.gdi_objects: {}", health.gdi_objects);
    let _ = writeln!(out, "health.user_objects: {}", health.user_objects);
    let _ = writeln!(
        out,
        "health.private_bytes: {} ({:.2} MiB)",
        health.private_bytes,
        health.private_mib()
    );
    let _ = writeln!(
        out,
        "health.working_set_bytes: {} ({:.2} MiB)",
        health.working_set_bytes,
        health.working_set_mib()
    );
    match minidump_path {
        Some(path) => {
            let _ = writeln!(out, "minidump: {}", path.display());
        }
        None => {
            let _ = writeln!(out, "minidump: unavailable");
        }
    }
    let _ = writeln!(out, "--- Backtrace ---");
    let _ = writeln!(out, "{backtrace_text}");
    out
}

/// RAII 封裝動態載入之 `dbghelp.dll`，確保離開作用域時呼叫 `FreeLibrary`。
struct DbgHelpGuard(HMODULE);

impl Drop for DbgHelpGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 釋放由 `LoadLibraryW` 載入之模組控制代碼。
            unsafe {
                let _ = FreeLibrary(self.0);
            }
            self.0 = HMODULE::default();
        }
    }
}

type FarProcFn = unsafe extern "system" fn() -> isize;
type MiniDumpWriteDumpFn = unsafe extern "system" fn(
    HANDLE,
    u32,
    HANDLE,
    u32,
    *const c_void,
    *const c_void,
    *const c_void,
) -> i32;

/// 動態載入 `dbghelp.dll` 並盡力寫出 `MiniDumpNormal` 檔案；任何失敗皆安全回傳 `false` 且絕不 Panic。
fn write_best_effort_minidump(dmp_path: &Path) -> bool {
    let dmp_owned = dmp_path.to_path_buf();
    // 優先於獨立輔助執行緒呼叫 `MiniDumpWriteDump`（符合微軟建議，避免自我傾印堆疊失真）
    match thread::Builder::new()
        .name("deskkit-minidump".to_string())
        .spawn(move || write_minidump_on_current_thread(&dmp_owned, 0))
    {
        Ok(handle) => handle.join().unwrap_or(false),
        Err(_) => write_minidump_on_current_thread(dmp_path, 0),
    }
}

fn write_minidump_on_current_thread(dmp_path: &Path, exception_addr: usize) -> bool {
    // SAFETY: 動態載入系統內建 `dbghelp.dll` 並以 `DbgHelpGuard` 確保釋放。
    let Ok(raw_mod) = (unsafe { LoadLibraryW(w!("dbghelp.dll")) }) else {
        return false;
    };
    if raw_mod.is_invalid() {
        return false;
    }
    let dbghelp = DbgHelpGuard(raw_mod);

    // SAFETY: `dbghelp.0` 為有效已載入模組控制代碼。
    let Some(proc) = (unsafe { GetProcAddress(dbghelp.0, s!("MiniDumpWriteDump")) }) else {
        return false;
    };
    // SAFETY: `MiniDumpWriteDump` 為 Windows `dbghelp.dll` 公開穩定 C-ABI 函式，簽名完全相符。
    let write_dump = unsafe { std::mem::transmute::<FarProcFn, MiniDumpWriteDumpFn>(proc) };
    // `dbghelp` 在寫完之前保持載入（`DbgHelpGuard` 於函式結尾釋放）
    write_minidump_with(write_dump, dmp_path, exception_addr)
}

/// 以已解析的 `MiniDumpWriteDump` 寫出傾印檔；失敗時刪除不完整的檔案。
fn write_minidump_with(
    write_dump: MiniDumpWriteDumpFn,
    dmp_path: &Path,
    exception_addr: usize,
) -> bool {
    let Ok(file) = File::create(dmp_path) else {
        return false;
    };
    let file_handle = HANDLE(file.as_raw_handle());

    // SAFETY: `GetCurrentProcess`、`GetCurrentProcessId` 與開啟中的 `file_handle` 皆有效；
    // 例外資訊指標為 0（不附）或指向呼叫端堆疊上、在本呼叫返回前持續有效的結構
    // （其中的 `EXCEPTION_POINTERS` 屬於仍停在篩選器內等待的當機執行緒）；其餘選用參數為空指標。
    let ok = unsafe {
        write_dump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            file_handle,
            MINI_DUMP_NORMAL,
            exception_addr as *const c_void,
            std::ptr::null(),
            std::ptr::null(),
        ) != 0
    };

    drop(file);
    if !ok {
        let _ = fs::remove_file(dmp_path);
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_process_health_returns_valid_nonzero_metrics() {
        let snap = sample_process_health();
        assert!(snap.handle_count > 0, "process must hold at least 1 handle");
        assert!(
            snap.working_set_bytes > 0,
            "process working set must be non-zero"
        );
        assert!(
            snap.private_bytes > 0,
            "process private bytes must be non-zero"
        );
    }

    #[test]
    fn evaluate_process_health_detects_healthy_and_limit_breaches() {
        let limits = ProcessHealthLimits {
            max_handles: 500,
            max_gdi_objects: 100,
            max_user_objects: 100,
            max_private_bytes: 100 * 1024 * 1024,
            max_working_set_bytes: 150 * 1024 * 1024,
        };

        let healthy_snap = ProcessHealthSnapshot {
            handle_count: 120,
            gdi_objects: 18,
            user_objects: 22,
            private_bytes: 32 * 1024 * 1024,
            working_set_bytes: 48 * 1024 * 1024,
        };
        assert_eq!(healthy_snap.evaluate(limits), HealthStatus::Healthy);
        assert!(healthy_snap.evaluate(limits).is_healthy());

        let leaky_snap = ProcessHealthSnapshot {
            handle_count: 880,
            gdi_objects: 140,
            user_objects: 50,
            private_bytes: 130 * 1024 * 1024,
            working_set_bytes: 180 * 1024 * 1024,
        };
        let status = leaky_snap.evaluate(limits);
        assert!(!status.is_healthy());
        if let HealthStatus::Warning(warnings) = status {
            assert_eq!(warnings.len(), 4);
            assert!(warnings.iter().any(|w| w.contains("handle_count")));
            assert!(warnings.iter().any(|w| w.contains("gdi_objects")));
            assert!(warnings.iter().any(|w| w.contains("private_bytes")));
            assert!(warnings.iter().any(|w| w.contains("working_set_bytes")));
        }
    }

    #[test]
    fn prunes_old_crash_reports_by_timestamp() {
        let dir = std::env::temp_dir().join(format!("deskkit-prune-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::create_dir_all(&dir);
        for stamp in [100_u64, 300, 200, 1_000] {
            let _ = fs::write(dir.join(format!("crash-{stamp}.dmp")), b"x");
            let _ = fs::write(dir.join(format!("crash-{stamp}.log")), b"x");
        }
        let _ = fs::write(dir.join("notes.txt"), b"keep");
        prune_crash_reports(&dir, 2, 3);
        let mut names: Vec<String> = fs::read_dir(&dir)
            .map(|it| {
                it.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        assert_eq!(
            names,
            vec![
                "crash-1000.dmp",
                "crash-1000.log",
                "crash-200.log",
                "crash-300.dmp",
                "crash-300.log",
                "notes.txt",
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn formats_structured_crash_log_cleanly() {
        let snap = ProcessHealthSnapshot {
            handle_count: 210,
            gdi_objects: 12,
            user_objects: 15,
            private_bytes: 40 * 1024 * 1024,
            working_set_bytes: 60 * 1024 * 1024,
        };
        let dmp = PathBuf::from(r"C:\Temp\crash-1700000000.dmp");
        let log = format_crash_log(
            1_700_000_000,
            4242,
            "main",
            "index out of bounds",
            "src/main.rs:10:5",
            snap,
            Some(&dmp),
            "stack frame #0",
        );
        assert!(log.contains("timestamp_unix_secs: 1700000000"));
        assert!(log.contains("pid: 4242"));
        assert!(log.contains("health.handle_count: 210"));
        assert!(log.contains("crash-1700000000.dmp"));
        assert!(log.contains("stack frame #0"));
    }
}
