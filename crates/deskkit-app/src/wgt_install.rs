//! 正式版（無 JIT）把本機編譯與安裝交給同目錄的 `wgt.exe`：找到它、執行、限時，並取出給使用者看的原因。
//!
//! `wgt` 自己讀檔、自己比對使用者同意的雜湊，編譯與寫入用的都是比對過的同一份位元組；換版在最後才改名，
//! 所以這裡無論失敗、逾時或根本找不到 `wgt`，原本的版本都還在。

#![forbid(unsafe_code)]
// 開發版在本程序內編譯，只有測試會走到這裡
#![cfg_attr(feature = "jit", allow(dead_code))]

use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use deskkit_common::package::recover_interrupted_installs;
use deskkit_common::{ui_copy, user_messages};

/// 編譯一個小工具通常只要幾秒；超過這麼久視為卡住。
const LIMIT: Duration = Duration::from_secs(5 * 60);
/// 結束後最多再等多久收完錯誤輸出。
const OUTPUT_WAIT: Duration = Duration::from_secs(2);
/// 錯誤輸出最多讀這麼多（位元組）。
const OUTPUT_MAX: u64 = 256 * 1024;

/// 要執行的 `wgt` 與時限。
#[derive(Debug, Clone)]
pub struct WgtTool {
    /// 執行檔
    pub exe: PathBuf,
    /// 超過就停止它
    pub limit: Duration,
}

/// 找不到 `wgt.exe`。
#[derive(Debug)]
pub struct WgtMissing(PathBuf);

impl std::fmt::Display for WgtMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "wgt.exe not found at {}", self.0.display())
    }
}

impl std::error::Error for WgtMissing {}

impl WgtTool {
    /// 與主程式同目錄的那一個；不搜尋其他地方。
    pub fn beside_app() -> Result<Self, WgtMissing> {
        let exe = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("wgt.exe")))
            .unwrap_or_default();
        Self { exe, limit: LIMIT }.present()
    }

    /// 確認檔案存在。
    pub fn present(self) -> Result<Self, WgtMissing> {
        if self.exe.is_file() {
            Ok(self)
        } else {
            Err(WgtMissing(self.exe))
        }
    }

    /// 執行安裝（阻塞，只能在背景執行緒呼叫）；失敗時回傳給使用者看的原因。
    pub fn install(&self, args: &[OsString], packages_dir: &Path) -> Result<(), String> {
        let (status, stderr) = self.run(args).map_err(|err| {
            tracing::warn!(exe = %self.exe.display(), error = %err, "無法執行 wgt.exe");
            ui_copy::WGT_MISSING.to_string()
        })?;
        let Some(status) = status else {
            tracing::warn!(
                limit_secs = self.limit.as_secs(),
                "wgt install 逾時，已停止"
            );
            // 剛好停在換版的兩次改名之間時，把舊版放回去
            if let Err(err) = recover_interrupted_installs(packages_dir) {
                tracing::warn!(error = %err, "無法整理未完成的安裝");
            }
            return Err(ui_copy::WGT_TOO_SLOW.to_string());
        };
        if status.success() {
            return Ok(());
        }
        tracing::warn!(code = ?status.code(), stderr = %stderr.trim(), "wgt install 失敗");
        let reason = user_messages::find_user_message(&stderr).unwrap_or(ui_copy::WGT_FAILED);
        Err(reason.to_string())
    }

    /// 執行到結束或逾時（逾時時停止它並回傳 `None`）。
    fn run(&self, args: &[OsString]) -> std::io::Result<(Option<ExitStatus>, String)> {
        use std::os::windows::process::CommandExt as _;
        // 不為子行程建立主控台視窗
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut child = Command::new(&self.exe)
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        // 另一個執行緒讀輸出：管線滿了子行程會停住，也不會因為等輸出而錯過時限
        let (tx, rx) = mpsc::channel();
        let pipe = child.stderr.take();
        let reader = thread::Builder::new()
            .name("deskkit-wgt-output".to_string())
            .spawn(move || {
                let mut bytes = Vec::new();
                if let Some(mut pipe) = pipe {
                    let _ = pipe.by_ref().take(OUTPUT_MAX).read_to_end(&mut bytes);
                    let _ = tx.send(bytes);
                    let _ = std::io::copy(&mut pipe, &mut std::io::sink());
                }
            });
        let deadline = Instant::now() + self.limit;
        let wait = || -> std::io::Result<Option<ExitStatus>> {
            reader?;
            loop {
                if let Some(status) = child.try_wait()? {
                    return Ok(Some(status));
                }
                if Instant::now() >= deadline {
                    return Ok(None);
                }
                thread::sleep(Duration::from_millis(50));
            }
        };
        let ended = wait();
        if !matches!(ended, Ok(Some(_))) {
            let _ = child.kill();
            let _ = child.wait();
        }
        let status = ended?;
        let bytes = match status {
            Some(_) => rx.recv_timeout(OUTPUT_WAIT).unwrap_or_default(),
            None => Vec::new(),
        };
        Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
    }
}

#[cfg(test)]
pub mod for_tests {
    //! 只存在於測試程式：指定這個執行緒的安裝要交給哪一個 `wgt`。

    use std::cell::RefCell;

    use super::WgtTool;

    thread_local! {
        static TOOL: RefCell<Option<WgtTool>> = const { RefCell::new(None) };
    }

    pub fn use_tool(tool: Option<WgtTool>) {
        TOOL.set(tool);
    }

    pub fn tool() -> Option<WgtTool> {
        TOOL.with_borrow(Clone::clone)
    }
}
