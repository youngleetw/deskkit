//! 行程自我健康監測與當機診斷鉤子（對應 `P1-07`）。
//!
//! 提供：
//! - 輕量級原生地行程資源採樣（[`sample_process_health`]：Handle、GDI/USER 物件、Private Bytes、Working Set）
//! - 門檻健康評估（[`ProcessHealthLimits`] / [`HealthStatus`]）
//! - 免崩潰當機診斷鉤子（[`install_crash_diagnostics_hook`]）：於 panic 時寫入結構化 `crash-<unix_secs>.log`，
//!   並透過動態載入 `dbghelp.dll` 盡力寫出 `MiniDumpWriteDump`（`crash-<unix_secs>.dmp`）。

#![allow(unsafe_code)]

use std::backtrace::Backtrace;
use std::ffi::c_void;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::os::windows::io::AsRawHandle;
use std::panic::{self, AssertUnwindSafe, PanicHookInfo};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetCurrentProcessId, GetGuiResources,
    GetProcessHandleCount,
};
use windows::core::{s, w};

/// `MiniDumpNormal` (`0x0000_0000`)：記錄執行緒堆疊與模組資訊，檔案精簡且不傾印大型堆積記憶體。
const MINI_DUMP_NORMAL: u32 = 0x0000_0000;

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
pub fn format_crash_log(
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
        .spawn(move || write_minidump_on_current_thread(&dmp_owned))
    {
        Ok(handle) => handle.join().unwrap_or(false),
        Err(_) => write_minidump_on_current_thread(dmp_path),
    }
}

fn write_minidump_on_current_thread(dmp_path: &Path) -> bool {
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

    let Ok(file) = File::create(dmp_path) else {
        return false;
    };
    let file_handle = HANDLE(file.as_raw_handle());

    // SAFETY: `GetCurrentProcess`、`GetCurrentProcessId` 與開啟中的 `file_handle` 皆有效；
    // 選用參數皆傳入空指標並使用 `MINI_DUMP_NORMAL`。
    let ok = unsafe {
        write_dump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            file_handle,
            MINI_DUMP_NORMAL,
            std::ptr::null(),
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
