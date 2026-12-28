//! 尋找並執行使用者自己安裝的官方命令列程式，取得它輸出的內容。
//!
//! 只有 `ai_login::local` 使用，而且只在使用者選擇之後。規則：
//! - 只執行已知安裝位置或 `PATH` 中本機磁碟的絕對路徑，檔案必須是 Windows 執行檔；不經過殼層。
//! - 沒有視窗、低於一般的優先權、自己的空白工作資料夾；標準輸入關閉，只有 [`converse`] 例外。
//! - 有時間與輸出上限；超過時連同它啟動的程式一起結束。同一時間只執行一個。
//! - 輸出只交給呼叫端解析：不記錄，也不顯示。
//! - [`on_screen`] 在看不見的主控台執行，讀取畫面上的文字並按鍵；結束時同樣連同它啟動的程式一起結束。
//! - [`open_terminal`] 不同：使用者按了「在終端機登入」，在看得到的終端機執行官方的登入，不讀取任何內容。
#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use crate::drives::on_fixed_drive;
use crate::job_object::JobObject;
use crate::pseudo_console::HiddenConsole;
use crate::screen_text::Screen;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
/// 輸出上限；超過就結束程式。
const MAX_OUTPUT: usize = 1024 * 1024;
/// 多久看一次程式結束了沒。
const POLL: Duration = Duration::from_millis(50);
/// 程式結束後，等待讀完輸出的時間。
const DRAIN: Duration = Duration::from_secs(2);

/// 同一時間只執行一個外部程式。
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// [`stop_and_remove`] 呼叫過幾次。
static STOPS: AtomicU64 = AtomicU64::new(0);

/// 執行許可：取得之後呼叫過 [`stop_and_remove`] 就失效。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Permit(u64);

impl Permit {
    pub(crate) fn now() -> Self {
        Self(STOPS.load(Ordering::SeqCst))
    }

    fn valid(self) -> bool {
        self.0 == STOPS.load(Ordering::SeqCst)
    }
}

/// 結束我們啟動、還在執行的程式，再刪除工作資料夾。之前取得的許可全部失效，
/// 所以資料夾不會又被建立。
///
/// `remove_dir_all` 不會進入連結：資料夾或裡面的項目是連結時，只移除連結本身。
pub(crate) fn stop_and_remove(work_dir: &Path) -> std::io::Result<()> {
    STOPS.fetch_add(1, Ordering::SeqCst);
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let mut tries = 0;
    loop {
        match std::fs::remove_dir_all(work_dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            // 剛結束的程式可能還握著資料夾一下子
            Err(_) if tries < 20 => {
                tries += 1;
                std::thread::sleep(POLL);
            }
            result => return result,
        }
    }
}

/// 執行失敗的種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunFault {
    /// 無法啟動
    CannotStart,
    /// 超過時間
    TimedOut,
    /// 輸出太多
    TooMuchOutput,
    /// 被 [`stop_and_remove`] 結束或不再允許執行
    Stopped,
}

/// 程式結束後的結果。刻意不實作 `Debug`：輸出可能含帳號資料。
pub(crate) struct Finished {
    pub(crate) success: bool,
    /// 結束代碼（只用於診斷）
    pub(crate) code: Option<i32>,
    pub(crate) stdout: Vec<u8>,
}

/// 可以執行的檔案：本機磁碟上的絕對路徑，內容是 Windows 執行檔。
pub(crate) fn runnable(path: &Path) -> bool {
    if !(on_fixed_drive(path) && path.is_file()) {
        return false;
    }
    let mut head = [0_u8; 2];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok_and(|()| head == *b"MZ")
}

/// 在新的終端機視窗執行官方程式自己的登入。不等它、不讀取也不送出任何內容，之後也不結束它。
pub(crate) fn open_terminal(exe: &Path, args: &[&str]) -> Result<(), RunFault> {
    if !runnable(exe) {
        return Err(RunFault::CannotStart);
    }
    let mut command = Command::new(exe);
    // 從使用者自己的資料夾開始，和自己打開終端機一樣
    if let Some(home) = std::env::var_os("USERPROFILE").filter(|dir| {
        let dir = Path::new(dir);
        on_fixed_drive(dir) && dir.is_dir()
    }) {
        command.current_dir(home);
    }
    command
        .args(args)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .map(|_| ())
        .map_err(|_| RunFault::CannotStart)
}

/// 啟動程式並放進範圍。
fn start(
    exe: &Path,
    args: &[&str],
    work_dir: &Path,
    stdin: Stdio,
) -> Result<(Child, JobObject), RunFault> {
    if !runnable(exe) || std::fs::create_dir_all(work_dir).is_err() {
        return Err(RunFault::CannotStart);
    }
    let mut child = Command::new(exe)
        .args(args)
        .current_dir(work_dir)
        .stdin(stdin)
        .stdout(Stdio::piped())
        // 錯誤訊息用不到，也不保留
        .stderr(Stdio::null())
        // 官方文件列出的開關：查詢用量時不檢查更新，也不開始登入（其他程式不認得，沒有影響）
        .envs([
            ("ARKCLI_NO_UPDATE_NOTIFIER", "1"),
            ("MUSE_NO_AUTO_UPDATE", "1"),
            ("MUSE_LOGIN", "0"),
        ])
        .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
        .spawn()
        .map_err(|_| RunFault::CannotStart)?;
    let Ok(job) = JobObject::around(&child) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(RunFault::CannotStart);
    };
    Ok((child, job))
}

/// 程式輸出的一行，或輸出結束。
enum Piece {
    Line(String),
    TooMuch,
    End,
}

/// 與程式以標準輸入輸出交談：一行一則訊息。
pub(crate) trait Chat {
    /// 送出一行。
    fn send(&mut self, line: &str) -> Result<(), RunFault>;
    /// 等下一行；程式結束輸出時為 `None`。
    fn next(&mut self) -> Result<Option<String>, RunFault>;
}

struct Pipes {
    input: ChildStdin,
    lines: mpsc::Receiver<Piece>,
    deadline: Instant,
    permit: Permit,
}

impl Chat for Pipes {
    fn send(&mut self, line: &str) -> Result<(), RunFault> {
        // 程式已經結束時寫不進去：由下一次讀取得到結尾
        let _ = writeln!(self.input, "{line}").and_then(|()| self.input.flush());
        Ok(())
    }

    fn next(&mut self) -> Result<Option<String>, RunFault> {
        loop {
            if !self.permit.valid() {
                return Err(RunFault::Stopped);
            }
            if Instant::now() >= self.deadline {
                return Err(RunFault::TimedOut);
            }
            match self.lines.recv_timeout(POLL) {
                Ok(Piece::Line(line)) => return Ok(Some(line)),
                Ok(Piece::TooMuch) => return Err(RunFault::TooMuchOutput),
                Ok(Piece::End) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(None),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

/// 啟動程式並與它交談；談完（或失敗）就關閉輸入，再連同它啟動的程式一起結束。
/// 只能在背景執行緒呼叫。
pub(crate) fn converse(
    exe: &Path,
    args: &[&str],
    work_dir: &Path,
    limit: Duration,
    permit: Permit,
    talk: &mut dyn FnMut(&mut dyn Chat) -> Result<(), RunFault>,
) -> Result<(), RunFault> {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    if !permit.valid() {
        return Err(RunFault::Stopped);
    }
    let deadline = Instant::now() + limit;
    let (mut child, job) = start(exe, args, work_dir, Stdio::piped())?;
    let (tx, lines) = mpsc::channel();
    let input = child.stdin.take();
    let reading = child
        .stdout
        .take()
        .is_some_and(|pipe| crate::try_spawn_job("program-lines", move || read_lines(pipe, &tx)));
    let result = match input.filter(|_| reading) {
        Some(input) => talk(&mut Pipes {
            input,
            lines,
            deadline,
            permit,
        }),
        None => Err(RunFault::CannotStart),
    };
    // 輸入已關閉：正常的程式會自己結束，等一下再強制結束
    let grace = Instant::now() + DRAIN;
    while result.is_ok() && matches!(child.try_wait(), Ok(None)) && Instant::now() < grace {
        std::thread::sleep(POLL);
    }
    job.terminate();
    let _ = child.wait();
    result
}

/// 看不見的主控台有多大：夠寬、夠高，畫面不會被折行或捲走。
const SCREEN: (u16, u16) = (160, 200);
/// 主控台畫面輸出的上限（重畫很多次也不到這個大小）。
const MAX_SCREEN_OUTPUT: usize = 4 * MAX_OUTPUT;
/// 不再需要時，請程式自己結束的等待時間；使用者已經改變選擇時縮短。
const LEAVE: Duration = Duration::from_secs(3);
const LEAVE_AT_ONCE: Duration = Duration::from_millis(700);

/// 要在看不見的主控台啟動的程式。
pub(crate) struct Launch<'a> {
    pub(crate) exe: &'a Path,
    pub(crate) args: &'a [&'a str],
    /// 只給這個程式的環境變數
    pub(crate) environment: &'a [(&'a str, &'a str)],
    pub(crate) work_dir: &'a Path,
}

/// 程式的畫面與鍵盤。
pub(crate) trait Terminal {
    /// 等一下新的畫面；程式已經結束時為 `false`。
    fn wait(&mut self) -> Result<bool, RunFault>;
    /// 目前畫面上每一列的文字。
    fn lines(&self) -> Vec<String>;
    /// 按鍵。
    fn send(&mut self, keys: &str);
}

/// 畫面輸出的一段。
enum Drawn {
    Bytes(Vec<u8>),
    TooMuch,
}

struct ScreenTerminal {
    console: HiddenConsole,
    screen: Screen,
    drawn: mpsc::Receiver<Drawn>,
    deadline: Instant,
    permit: Permit,
}

impl ScreenTerminal {
    /// 把已經到的輸出畫上去；最多等 `wait`。
    fn draw(&mut self, wait: Duration) -> Result<(), RunFault> {
        let first = self.drawn.recv_timeout(wait).ok();
        for piece in first.into_iter().chain(self.drawn.try_iter()) {
            match piece {
                Drawn::Bytes(bytes) => self.screen.feed(&bytes),
                Drawn::TooMuch => return Err(RunFault::TooMuchOutput),
            }
        }
        let replies = self.screen.take_replies();
        if !replies.is_empty() {
            self.console.send(&replies);
        }
        Ok(())
    }

    /// 按兩次 Ctrl+C 請程式自己結束，讓它有時間寫完自己的檔案；不輸入任何文字。
    fn leave(&mut self, patience: Duration) {
        let until = Instant::now() + patience;
        let mut presses = 0;
        while Instant::now() < until && self.console.ended(Duration::ZERO).is_none() {
            // 有些畫面要按兩次；中間隔一下，程式才會當成兩次
            if presses < 4 {
                self.console.send("\u{3}");
                presses += 1;
            }
            let pause = Instant::now() + 4 * POLL;
            while Instant::now() < pause && self.console.ended(POLL).is_none() {
                let _ = self.draw(Duration::ZERO);
            }
        }
    }
}

impl Terminal for ScreenTerminal {
    fn wait(&mut self) -> Result<bool, RunFault> {
        if !self.permit.valid() {
            return Err(RunFault::Stopped);
        }
        if Instant::now() >= self.deadline {
            return Err(RunFault::TimedOut);
        }
        self.draw(POLL)?;
        if self.console.ended(Duration::ZERO).is_none() {
            return Ok(true);
        }
        // 結束前畫的最後一點內容
        self.draw(POLL)?;
        Ok(false)
    }

    fn lines(&self) -> Vec<String> {
        self.screen.lines()
    }

    fn send(&mut self, keys: &str) {
        self.console.send(keys);
    }
}

/// 在看不見的主控台裡啟動程式並操作它的畫面；談完（或失敗）就請它結束，再連同它啟動的程式一起結束。
/// 只能在背景執行緒呼叫。
pub(crate) fn on_screen(
    launch: &Launch<'_>,
    limit: Duration,
    permit: Permit,
    talk: &mut dyn FnMut(&mut dyn Terminal) -> Result<(), RunFault>,
) -> Result<(), RunFault> {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    if !permit.valid() {
        return Err(RunFault::Stopped);
    }
    let Launch {
        exe,
        args,
        environment,
        work_dir,
    } = launch;
    if !runnable(exe) || std::fs::create_dir_all(work_dir).is_err() {
        return Err(RunFault::CannotStart);
    }
    let deadline = Instant::now() + limit;
    let (console, output) = HiddenConsole::start(exe, args, work_dir, environment, SCREEN)
        .ok_or(RunFault::CannotStart)?;
    let (tx, drawn) = mpsc::channel();
    if !crate::try_spawn_job("program-screen", move || read_screen(output, &tx)) {
        return Err(RunFault::CannotStart);
    }
    let mut terminal = ScreenTerminal {
        console,
        screen: Screen::new(SCREEN),
        drawn,
        deadline,
        permit,
    };
    let result = talk(&mut terminal);
    terminal.leave(if permit.valid() { LEAVE } else { LEAVE_AT_ONCE });
    result
}

/// 把畫面輸出交出去。一直讀到結尾，超過上限的部分丟掉：主控台要等輸出讀完才關得掉。
fn read_screen(mut output: impl Read, tx: &mpsc::Sender<Drawn>) {
    let mut total = 0;
    let mut buffer = vec![0_u8; 16 * 1024];
    loop {
        match output.read(&mut buffer) {
            Ok(0) => return,
            Ok(n) if total <= MAX_SCREEN_OUTPUT => {
                total += n;
                let _ = tx.send(if total > MAX_SCREEN_OUTPUT {
                    Drawn::TooMuch
                } else {
                    Drawn::Bytes(buffer.get(..n).unwrap_or_default().to_vec())
                });
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

/// 一行一行交出去；總量超過上限時停止。
fn read_lines(pipe: impl Read, tx: &mpsc::Sender<Piece>) {
    let mut reader = BufReader::new(pipe.take(MAX_OUTPUT as u64 + 1));
    let mut total = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        let piece = match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => Piece::End,
            Ok(n) => {
                total += n;
                if total > MAX_OUTPUT {
                    Piece::TooMuch
                } else {
                    Piece::Line(String::from_utf8_lossy(&line).trim_end().to_string())
                }
            }
        };
        let last = !matches!(piece, Piece::Line(_));
        if tx.send(piece).is_err() || last {
            return;
        }
    }
}

/// 執行一個程式並等它結束。只能在背景執行緒呼叫。
pub(crate) fn run(
    exe: &Path,
    args: &[&str],
    work_dir: &Path,
    limit: Duration,
    permit: Permit,
) -> Result<Finished, RunFault> {
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    if !permit.valid() {
        return Err(RunFault::Stopped);
    }
    let deadline = Instant::now() + limit;
    let (mut child, job) = start(exe, args, work_dir, Stdio::null())?;
    let output = Arc::new(Mutex::new(Vec::new()));
    let (done_tx, done_rx) = mpsc::channel();
    let reading = child.stdout.take().is_some_and(|pipe| {
        let output = Arc::clone(&output);
        crate::try_spawn_job("program-output", move || {
            let _ = done_tx.send(collect(pipe, &output));
        })
    });
    if !reading {
        job.terminate();
        let _ = child.wait();
        return Err(RunFault::CannotStart);
    }
    let mut drained = None;
    let status = loop {
        if drained.is_none() {
            drained = done_rx.try_recv().ok();
        }
        let fault = match (child.try_wait(), drained) {
            (_, Some(false)) => RunFault::TooMuchOutput,
            (Ok(Some(status)), _) => break status,
            _ if !permit.valid() => RunFault::Stopped,
            (Ok(None), _) if Instant::now() < deadline => {
                std::thread::sleep(POLL);
                continue;
            }
            (Ok(None), _) => RunFault::TimedOut,
            (Err(_), _) => RunFault::CannotStart,
        };
        job.terminate();
        let _ = child.wait();
        return Err(fault);
    };
    job.release();
    // 它留下的背景程式可能還握著輸出：等一下就好，已讀到的內容照樣使用
    if drained.or_else(|| done_rx.recv_timeout(DRAIN).ok()) == Some(false) {
        return Err(RunFault::TooMuchOutput);
    }
    let stdout = std::mem::take(&mut *output.lock().unwrap_or_else(PoisonError::into_inner));
    Ok(Finished {
        success: status.success(),
        code: status.code(),
        stdout,
    })
}

/// 讀到結束為止；超過上限時停止並回傳 `false`。
fn collect(mut pipe: impl Read, output: &Mutex<Vec<u8>>) -> bool {
    let mut chunk = [0_u8; 8192];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => return true,
            Ok(n) => {
                let mut kept = output.lock().unwrap_or_else(PoisonError::into_inner);
                if kept.len() + n > MAX_OUTPUT {
                    return false;
                }
                kept.extend_from_slice(&chunk[..n]);
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return true,
        }
    }
}

/// 停止會影響所有執行中的程式：會執行或停止程式的測試輪流進行。
#[cfg(test)]
pub(crate) static TESTS: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("deskkit-program-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    fn cmd() -> PathBuf {
        PathBuf::from(std::env::var_os("SystemRoot").expect("windows")).join("System32\\cmd.exe")
    }

    /// 以固定內容的指令檔代替官方程式。
    fn script(dir: &Path, text: &str, limit: Duration) -> Result<Finished, RunFault> {
        std::fs::write(dir.join("fake.cmd"), text).expect("script");
        run(
            &cmd(),
            &["/d", "/c", r".\fake.cmd"],
            dir,
            limit,
            Permit::now(),
        )
    }

    #[test]
    fn only_executables_on_local_disks_can_run() {
        let dir = temp("find");
        let file = dir.join("agy.exe");
        assert!(!runnable(&file));
        // 名稱相同但不是執行檔（例如指令檔）：不採用
        std::fs::write(&file, "@echo off").expect("write");
        assert!(!runnable(&file));
        std::fs::write(&file, "MZfake").expect("write");
        assert!(runnable(&file) && !runnable(&dir));
        assert!(!runnable(Path::new(r"\\server\share\agy.exe")));
        assert!(!runnable(Path::new("agy.exe")));
        assert_eq!(
            open_terminal(&dir.join("none.exe"), &[]).err(),
            Some(RunFault::CannotStart)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn talk(
        dir: &Path,
        script: &str,
        limit: Duration,
        lines: &[&str],
    ) -> (Vec<String>, Option<RunFault>) {
        std::fs::write(dir.join("fake.cmd"), script).expect("script");
        let mut heard = Vec::new();
        let args = ["/d", "/c", r".\fake.cmd"];
        let result = converse(&cmd(), &args, dir, limit, Permit::now(), &mut |chat| {
            for line in lines {
                chat.send(line)?;
                heard.extend(chat.next()?);
            }
            heard.extend(chat.next()?);
            Ok(())
        });
        (heard, result.err())
    }

    /// 一行一則的交談；結束、太久與太多輸出都會收場。
    #[test]
    fn conversations_are_bounded_and_end_the_program() {
        let _turn = TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = temp("talk");
        let long = Duration::from_secs(20);
        let echo = "@set /p a=\r\n@echo got %a%\r\n@set /p b=\r\n@echo got %b%\r\n";
        let (heard, fault) = talk(&dir, echo, long, &["one", "two"]);
        assert_eq!((heard.join("|").as_str(), fault), ("got one|got two", None));
        // 談完了還不結束的程式：強制結束，不會一直等
        let started = Instant::now();
        let stays = "@echo hi\r\n@ping -n 30 127.0.0.1 >nul\r\n";
        assert_eq!(talk(&dir, stays, long, &[]), (vec!["hi".to_string()], None));
        assert!(started.elapsed() < Duration::from_secs(15));
        let silent = "@ping -n 30 127.0.0.1 >nul\r\n";
        let (_, fault) = talk(&dir, silent, Duration::from_secs(2), &[]);
        assert_eq!(fault, Some(RunFault::TimedOut));
        std::fs::write(dir.join("big.txt"), vec![b'x'; MAX_OUTPUT + 1]).expect("big");
        let (_, fault) = talk(&dir, "@type big.txt\r\n", long, &[]);
        assert_eq!(fault, Some(RunFault::TooMuchOutput));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn output_and_exit_code_are_returned() {
        let _turn = TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = temp("run");
        let long = Duration::from_secs(20);
        let done = script(&dir, "@echo off\r\necho hello\r\necho no 1>&2\r\n", long);
        let done = done.expect("done");
        assert!(done.success);
        assert_eq!(done.stdout, b"hello\r\n");
        let failed = script(&dir, "@exit /b 3\r\n", long).expect("done");
        assert!(!failed.success && failed.stdout.is_empty());
        // 標準輸入是關閉的：等待輸入的程式立刻得到結尾
        let asked = script(&dir, "@set /p x=\r\n@echo end\r\n", long);
        assert!(asked.expect("done").stdout.ends_with(b"end\r\n"));
        assert_eq!(
            run(&dir.join("none.exe"), &[], &dir, long, Permit::now()).err(),
            Some(RunFault::CannotStart)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 要求停止：執行中的程式立刻結束，之前取得的許可不能再用，之後的照常。
    #[test]
    fn stopping_ends_the_running_program() {
        let _turn = TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = temp("stop");
        std::fs::write(
            dir.join("wait.cmd"),
            "@echo x>started.txt\r\n@ping -n 30 127.0.0.1 >nul\r\n",
        )
        .expect("script");
        let permit = Permit::now();
        let long = Duration::from_secs(25);
        let worker = {
            let dir = dir.clone();
            std::thread::spawn(move || {
                run(&cmd(), &["/d", "/c", r".\wait.cmd"], &dir, long, permit).err()
            })
        };
        let started = Instant::now();
        while !dir.join("started.txt").exists() && started.elapsed() < long {
            std::thread::sleep(POLL);
        }
        stop_and_remove(&dir).expect("folder is free");
        assert_eq!(worker.join().expect("worker"), Some(RunFault::Stopped));
        assert!(started.elapsed() < Duration::from_secs(20));
        let again = run(&cmd(), &["/d", "/c", "exit"], &dir, long, permit);
        assert_eq!(again.err(), Some(RunFault::Stopped));
        assert!(!dir.exists(), "停止後不會再建立資料夾");
    }

    /// 超過時間：連同它啟動的程式一起結束。
    #[test]
    fn a_slow_program_is_ended_with_its_children() {
        let _turn = TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = temp("slow");
        std::fs::write(
            dir.join("child.cmd"),
            "@for /l %%i in (1,1,40) do @(echo x>>ticks.txt& ping -n 2 127.0.0.1 >nul)\r\n",
        )
        .expect("child");
        let started = Instant::now();
        let text = "@start /b cmd /d /c .\\child.cmd\r\n@ping -n 30 127.0.0.1 >nul\r\n";
        let result = script(&dir, text, Duration::from_secs(6));
        assert_eq!(result.err(), Some(RunFault::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(20));
        // 子程式每秒寫一次；結束之後檔案不再變長
        let written = || std::fs::metadata(dir.join("ticks.txt")).map_or(0, |file| file.len());
        let ended = written();
        assert!(ended > 0, "子程式有啟動");
        std::thread::sleep(Duration::from_secs(4));
        assert_eq!(written(), ended, "子程式也結束了");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn too_much_output_ends_the_program() {
        let _turn = TESTS.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = temp("flood");
        std::fs::write(dir.join("big.txt"), vec![b'x'; MAX_OUTPUT + 1]).expect("big");
        let result = script(&dir, "@type big.txt\r\n", Duration::from_secs(20));
        assert_eq!(result.err(), Some(RunFault::TooMuchOutput));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
