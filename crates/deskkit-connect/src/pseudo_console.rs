//! 在看不見的主控台裡執行一個程式（Win32 `ConPTY`）：它以為自己在終端機裡，畫面以文字串流交給我們。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString, c_void};
use std::fs::File;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, WAIT_TIMEOUT};
use windows::Win32::System::Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, NORMAL_PRIORITY_CLASS,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, ResumeThread,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

use crate::job_object::JobObject;

/// 不和使用者正在做的事搶處理器。測試用一般的優先順序：電腦忙碌時低優先的程式可能完全分不到時間。
const PRIORITY: PROCESS_CREATION_FLAGS = if cfg!(test) {
    NORMAL_PRIORITY_CLASS
} else {
    BELOW_NORMAL_PRIORITY_CLASS
};

/// 強制結束後最多等多久。
const ENDING: Duration = Duration::from_secs(2);

/// 看不見的主控台與裡面的程式。丟棄時先結束程式（連同它啟動的程式），再關閉主控台；
/// 這段期間另一個執行緒必須繼續讀取輸出，直到結尾：較舊的 Windows 11 會等輸出讀完才關得掉。
pub(crate) struct HiddenConsole {
    console: HPCON,
    input: File,
    process: OwnedHandle,
    job: JobObject,
}

/// 啟動失敗時負責關閉主控台。
struct Closing(Option<HPCON>);

impl Drop for Closing {
    fn drop(&mut self) {
        if let Some(console) = self.0.take() {
            // SAFETY: `console` 由 `CreatePseudoConsole` 成功取得，擁有者只有這裡，而且只關閉一次。
            unsafe { ClosePseudoConsole(console) };
        }
    }
}

/// 啟動屬性：只有「使用這個主控台」一項。
struct Attributes(Vec<usize>);

impl Attributes {
    fn new(console: HPCON) -> Option<Self> {
        let mut size = 0;
        // SAFETY: 第一次呼叫只詢問大小：清單為空，`size` 在呼叫期間有效；依文件必定回報失敗。
        let _ = unsafe { InitializeProcThreadAttributeList(None, 1, None, &raw mut size) };
        // 以 `usize` 配置，對齊足夠
        let mut memory = vec![0_usize; size.div_ceil(size_of::<usize>()).max(1)];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(memory.as_mut_ptr().cast());
        // SAFETY: `memory` 至少有系統要求的 `size` 個位元組，而且活得比清單久（移動 `Vec` 不會移動內容）。
        unsafe { InitializeProcThreadAttributeList(Some(list), 1, None, &raw mut size) }.ok()?;
        let attributes = Self(memory);
        // SAFETY: 清單已初始化且有一個空位；依文件，這個屬性的值就是主控台代碼本身，不是指向它的指標。
        unsafe {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                Some(console.0 as *const c_void),
                size_of::<HPCON>(),
                None,
                None,
            )
        }
        .ok()?;
        Some(attributes)
    }

    fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.0.as_mut_ptr().cast())
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: 只有初始化成功的清單才會建立這個型別；記憶體在這之後才釋放。
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

impl HiddenConsole {
    /// 在 `columns` × `rows` 的主控台裡啟動程式；回傳它的畫面輸出。`changes` 是只給這個程式的環境變數。
    pub(crate) fn start(
        exe: &Path,
        args: &[&str],
        work_dir: &Path,
        changes: &[(&str, &str)],
        (columns, rows): (u16, u16),
    ) -> Option<(Self, File)> {
        let (console_in, input) = pipe()?;
        let (output, console_out) = pipe()?;
        let size = COORD {
            X: i16::try_from(columns).ok()?,
            Y: i16::try_from(rows).ok()?,
        };
        // SAFETY: 兩個管道代碼在呼叫期間有效；主控台會自己複製一份，所以之後可以關閉。
        let console = unsafe {
            CreatePseudoConsole(
                size,
                HANDLE(console_in.as_raw_handle()),
                HANDLE(console_out.as_raw_handle()),
                0,
            )
        }
        .ok()?;
        // 自己的這一份要先關閉：主控台結束時讀取端才會得到結尾
        drop((console_in, console_out));
        // 失敗時關閉主控台；`output` 由呼叫端擁有且還沒有人讀，但這時沒有程式也沒有輸出
        let mut closing = Closing(Some(console));

        let mut attributes = Attributes::new(console)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = u32::try_from(size_of::<STARTUPINFOEXW>()).ok()?;
        // 三個標準代碼留空：不沿用 DeskKit 自己的（例如被重新導向的）輸入輸出
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.lpAttributeList = attributes.list();
        let exe_text = wide(exe.as_os_str());
        let directory = wide(work_dir.as_os_str());
        let mut command = wide(&command_line(exe, args));
        let environment = environment_block(changes);
        let mut made = PROCESS_INFORMATION::default();
        // SAFETY: 所有字串都以 0 結尾、環境以兩個 0 結尾，`command` 可寫入；`startup` 與屬性清單在呼叫期間
        // 有效，`cb` 與 `EXTENDED_STARTUPINFO_PRESENT` 相符。不繼承任何控制代碼。
        unsafe {
            CreateProcessW(
                PCWSTR(exe_text.as_ptr()),
                Some(PWSTR(command.as_mut_ptr())),
                None,
                None,
                false,
                EXTENDED_STARTUPINFO_PRESENT
                    | CREATE_UNICODE_ENVIRONMENT
                    | CREATE_SUSPENDED
                    | PRIORITY,
                Some(environment.as_ptr().cast()),
                PCWSTR(directory.as_ptr()),
                &raw const startup.StartupInfo,
                &raw mut made,
            )
        }
        .ok()?;
        // SAFETY: 兩個控制代碼剛由系統交給我們，沒有其他擁有者。
        let (process, thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(made.hProcess.0),
                OwnedHandle::from_raw_handle(made.hThread.0),
            )
        };
        // 還沒開始執行就放進範圍：它啟動的程式一個也不會漏掉
        let Ok(job) = JobObject::around(&process) else {
            // SAFETY: 行程由 `process` 擁有，是我們剛建立、還沒開始執行的程式。
            let _ = unsafe { TerminateProcess(HANDLE(process.as_raw_handle()), 1) };
            return None;
        };
        // SAFETY: 執行緒由 `thread` 擁有，是剛才以暫停狀態建立的主執行緒。
        if unsafe { ResumeThread(HANDLE(thread.as_raw_handle())) } == u32::MAX {
            job.terminate();
            return None;
        }
        closing.0 = None;
        Some((
            Self {
                console,
                input,
                process,
                job,
            },
            output,
        ))
    }

    /// 送出按鍵。程式已經結束時寫不進去，由 [`Self::ended`] 得知。
    pub(crate) fn send(&mut self, keys: &str) {
        let _ = self
            .input
            .write_all(keys.as_bytes())
            .and_then(|()| self.input.flush());
    }

    /// 最多等 `wait`；程式結束了就回傳結束代碼。
    pub(crate) fn ended(&self, wait: Duration) -> Option<i32> {
        let process = HANDLE(self.process.as_raw_handle());
        let wait = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX - 1);
        // SAFETY: 行程控制代碼由 `self` 擁有。
        if unsafe { WaitForSingleObject(process, wait) } == WAIT_TIMEOUT {
            return None;
        }
        let mut code = 0;
        // SAFETY: 行程控制代碼由 `self` 擁有；`code` 在呼叫期間有效。
        let _ = unsafe { GetExitCodeProcess(process, &raw mut code) };
        Some(i32::from_ne_bytes(code.to_ne_bytes()))
    }
}

impl Drop for HiddenConsole {
    fn drop(&mut self) {
        self.job.terminate();
        // 結束不是立刻完成：等它真的離開，工作資料夾之後才刪得掉
        let _ = self.ended(ENDING);
        // SAFETY: `console` 由 `CreatePseudoConsole` 成功取得，擁有者只有 `self`，而且只關閉一次。
        unsafe { ClosePseudoConsole(self.console) };
    }
}

/// 一條匿名管道：讀取端與寫入端，都不讓其他程式繼承。
fn pipe() -> Option<(File, File)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    // SAFETY: 兩個指標指向本函式堆疊上的變數，只在呼叫期間寫入；不指定安全性屬性。
    unsafe { CreatePipe(&raw mut read, &raw mut write, None, 0) }.ok()?;
    // SAFETY: 兩個控制代碼剛由系統交給我們，沒有其他擁有者。
    Some(unsafe {
        (
            File::from_raw_handle(read.0),
            File::from_raw_handle(write.0),
        )
    })
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// Windows 的命令列：每一段都加上引號，內容裡的引號與它前面的反斜線照規則跳脫。
fn command_line(exe: &Path, args: &[&str]) -> OsString {
    let mut out = OsString::from("\"");
    out.push(exe);
    out.push("\"");
    for arg in args {
        let mut quoted = String::from(" \"");
        let mut slashes = 0;
        for c in arg.chars() {
            if c == '"' {
                quoted.extend(std::iter::repeat_n('\\', slashes + 1));
            }
            slashes = if c == '\\' { slashes + 1 } else { 0 };
            quoted.push(c);
        }
        quoted.extend(std::iter::repeat_n('\\', slashes));
        quoted.push('"');
        out.push(quoted);
    }
    out
}

/// `DeskKit` 的環境變數加上 `changes`，依名稱排序（系統的要求）；空的值代表移除。
fn environment_block(changes: &[(&str, &str)]) -> Vec<u16> {
    let key = |name: &OsStr| name.to_string_lossy().to_uppercase();
    let mut all: BTreeMap<String, (OsString, OsString)> = std::env::vars_os()
        .map(|(name, value)| (key(&name), (name, value)))
        .collect();
    for (name, value) in changes {
        let key = key(OsStr::new(name));
        if value.is_empty() {
            all.remove(&key);
        } else {
            all.insert(key, (OsString::from(name), OsString::from(value)));
        }
    }
    let mut block = Vec::new();
    for (name, value) in all.values() {
        block.extend(name.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.extend([0, 0]);
    block
}

/// 測試用的假程式：關閉逐行輸入，按鍵立刻送達。
#[cfg(test)]
pub(crate) fn read_keys_at_once() {
    use windows::Win32::System::Console::{ENABLE_PROCESSED_OUTPUT, ENABLE_WRAP_AT_EOL_OUTPUT};
    use windows::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, SetConsoleMode,
    };
    let input = HANDLE(std::io::stdin().as_raw_handle());
    let output = HANDLE(std::io::stdout().as_raw_handle());
    // SAFETY: 兩個都是這個行程自己的標準代碼，在行程存活期間有效。
    unsafe {
        SetConsoleMode(input, ENABLE_VIRTUAL_TERMINAL_INPUT).expect("input mode");
        let modes = ENABLE_PROCESSED_OUTPUT
            | ENABLE_WRAP_AT_EOL_OUTPUT
            | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
        SetConsoleMode(output, modes).expect("output mode");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_survive_quoting() {
        let line = command_line(
            Path::new(r"C:\a b\c.exe"),
            &["", "x y", r#"{"a":false}"#, r"end\", r#"\"q"#],
        );
        assert_eq!(
            line.to_string_lossy(),
            r#""C:\a b\c.exe" "" "x y" "{\"a\":false}" "end\\" "\\\"q""#
        );
    }

    #[test]
    fn environment_is_sorted_and_changed_only_where_asked() {
        let block = environment_block(&[("ZZ_DESKKIT", "1"), ("path", "")]);
        let text = String::from_utf16(&block).expect("utf-16");
        assert!(text.ends_with("ZZ_DESKKIT=1\0\0\0") || text.contains("ZZ_DESKKIT=1\0"));
        assert!(!text.to_uppercase().contains("\0PATH="));
        assert!(text.ends_with("\0\0"));
    }
}
