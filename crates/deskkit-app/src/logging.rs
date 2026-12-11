//! 正常模式的輪替日誌（`R-09`）。
//!
//! - 位置：`%LOCALAPPDATA%\DeskKit\logs\deskkit.log`；超過 [`MAX_LOG_FILE_BYTES`]（1 MiB）時輪替為
//!   `deskkit.1.log` … `deskkit.4.log`，連同目前的檔案最多保留 [`KEPT_LOG_FILES`]（5）份。
//! - **UI 執行緒不做檔案 I/O**：`tracing` 每筆事件格式化後只放進有界佇列，由背景執行緒寫檔與輪替。
//!   佇列同時以筆數（[`LOG_QUEUE_CAPACITY`]）與總位元組（[`LOG_QUEUE_MAX_BYTES`]）設限：大量的長訊息
//!   也不會讓佇列吃掉大量記憶體。超過任一上限時丟棄該筆並計數，之後補記一行「已略過 N 筆」，絕不阻塞呼叫端。
//! - 行程結束時 [`LogWriterGuard`] 送出結束訊號並等待背景執行緒寫完佇列。

#![forbid(unsafe_code)]

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};

/// 目前日誌檔名。
pub const LOG_FILE_NAME: &str = "deskkit.log";
/// 單一日誌檔上限（超過即輪替）。
pub const MAX_LOG_FILE_BYTES: u64 = 1024 * 1024;
/// 連同目前的檔案共保留幾份。
pub const KEPT_LOG_FILES: usize = 5;
/// 背景寫檔佇列的容量（筆）。
pub const LOG_QUEUE_CAPACITY: usize = 4096;
/// 背景寫檔佇列中尚未寫出的日誌總位元組上限。
pub const LOG_QUEUE_MAX_BYTES: usize = 1024 * 1024;

/// 預設日誌目錄：`%LOCALAPPDATA%\DeskKit\logs`。
#[must_use]
pub fn default_log_dir() -> PathBuf {
    std::env::var("LOCALAPPDATA")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map_or_else(
            || PathBuf::from("logs"),
            |root| PathBuf::from(root).join("DeskKit").join("logs"),
        )
}

/// 第 `index` 份日誌的檔名（0 = 目前的 `deskkit.log`，1.. = `deskkit.<n>.log`）。
#[must_use]
pub fn log_file_name(index: usize) -> String {
    if index == 0 {
        LOG_FILE_NAME.to_string()
    } else {
        format!("deskkit.{index}.log")
    }
}

/// 檔名是否為本模組產生的日誌（診斷包只收這些檔案）。
#[must_use]
pub fn is_rotated_log_name(name: &str) -> bool {
    (0..KEPT_LOG_FILES).any(|i| log_file_name(i) == name)
}

/// 依大小輪替的日誌檔（只由背景執行緒使用）。
#[derive(Debug)]
pub struct RotatingLogFile {
    dir: PathBuf,
    max_bytes: u64,
    keep: usize,
    file: Option<File>,
    size: u64,
}

impl RotatingLogFile {
    /// 開啟（或建立）`dir/deskkit.log`，接續既有內容。
    ///
    /// # Errors
    /// 無法建立目錄或開啟檔案時回傳 I/O 錯誤。
    pub fn open(dir: &Path, max_bytes: u64, keep: usize) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let mut log = Self {
            dir: dir.to_path_buf(),
            max_bytes: max_bytes.max(1),
            keep: keep.max(1),
            file: None,
            size: 0,
        };
        log.reopen()?;
        Ok(log)
    }

    fn path(&self, index: usize) -> PathBuf {
        self.dir.join(log_file_name(index))
    }

    fn reopen(&mut self) -> io::Result<()> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path(0))?;
        self.size = file.metadata().map_or(0, |m| m.len());
        self.file = Some(file);
        Ok(())
    }

    /// 把 `deskkit.log` → `deskkit.1.log` → … 依序後移，最舊的一份刪除，再開新的 `deskkit.log`。
    fn rotate(&mut self) -> io::Result<()> {
        self.file = None;
        let oldest = self.path(self.keep - 1);
        if oldest.exists() {
            fs::remove_file(&oldest)?;
        }
        for index in (0..self.keep - 1).rev() {
            let from = self.path(index);
            if from.exists() {
                fs::rename(&from, self.path(index + 1))?;
            }
        }
        self.reopen()
    }

    /// 寫入一筆（若寫入後會超過上限且目前檔案不是空的，先輪替）。
    ///
    /// # Errors
    /// 寫入或輪替失敗時回傳 I/O 錯誤。
    pub fn write_record(&mut self, record: &[u8]) -> io::Result<()> {
        let len = u64::try_from(record.len()).unwrap_or(u64::MAX);
        if self.size > 0 && self.size.saturating_add(len) > self.max_bytes {
            self.rotate()?;
        }
        if self.file.is_none() {
            self.reopen()?;
        }
        if let Some(file) = self.file.as_mut() {
            file.write_all(record)?;
            self.size = self.size.saturating_add(len);
        }
        Ok(())
    }

    fn flush(&mut self) {
        if let Some(file) = self.file.as_mut() {
            let _ = file.flush();
        }
    }
}

enum LogMessage {
    Record(Vec<u8>),
    Shutdown,
}

/// 佇列的筆數與位元組計量（寫入端預留、背景執行緒寫出後歸還）。
#[derive(Clone)]
struct QueueBudget {
    dropped: Arc<AtomicU64>,
    queued_bytes: Arc<AtomicUsize>,
    max_bytes: usize,
}

impl QueueBudget {
    fn new(max_bytes: usize) -> Self {
        Self {
            dropped: Arc::new(AtomicU64::new(0)),
            queued_bytes: Arc::new(AtomicUsize::new(0)),
            max_bytes: max_bytes.max(1),
        }
    }

    /// 預留 `len` 位元組；超過上限時不預留並回傳 `false`。
    fn try_reserve(&self, len: usize) -> bool {
        let before = self.queued_bytes.fetch_add(len, Ordering::AcqRel);
        if before.saturating_add(len) > self.max_bytes {
            self.queued_bytes.fetch_sub(len, Ordering::AcqRel);
            return false;
        }
        true
    }

    fn release(&self, len: usize) {
        self.queued_bytes.fetch_sub(len, Ordering::AcqRel);
    }
}

/// 交給 `tracing_subscriber` 的非阻塞寫入端：每筆事件只做一次位元組預留與 `try_send`。
#[derive(Clone)]
pub struct NonBlockingLog {
    tx: SyncSender<LogMessage>,
    budget: QueueBudget,
}

/// 單筆事件的暫存緩衝；`Drop` 時整筆送出（不會把一行拆成多筆）。
pub struct PendingRecord {
    buf: Vec<u8>,
    tx: SyncSender<LogMessage>,
    budget: QueueBudget,
}

impl Write for PendingRecord {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for PendingRecord {
    fn drop(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        let record = std::mem::take(&mut self.buf);
        let len = record.len();
        if !self.budget.try_reserve(len) {
            self.budget.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        match self.tx.try_send(LogMessage::Record(record)) {
            Ok(()) => {}
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {
                self.budget.release(len);
                self.budget.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for NonBlockingLog {
    type Writer = PendingRecord;

    fn make_writer(&'a self) -> Self::Writer {
        PendingRecord {
            buf: Vec::with_capacity(160),
            tx: self.tx.clone(),
            budget: self.budget.clone(),
        }
    }
}

impl NonBlockingLog {
    /// 因佇列已滿而丟棄、尚未補記的筆數（測試用）。
    #[cfg(test)]
    #[must_use]
    pub fn dropped_count(&self) -> u64 {
        self.budget.dropped.load(Ordering::Relaxed)
    }

    /// 佇列中尚未寫出的位元組數（測試用）。
    #[cfg(test)]
    #[must_use]
    pub fn queued_bytes(&self) -> usize {
        self.budget.queued_bytes.load(Ordering::Acquire)
    }
}

/// 背景寫檔執行緒的守衛：`Drop` 時送出結束訊號並等待佇列寫完。
pub struct LogWriterGuard {
    tx: SyncSender<LogMessage>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for LogWriterGuard {
    fn drop(&mut self) {
        // 結束時允許阻塞：此時 UI 已關閉，確保最後幾行（例如錯誤原因）寫入檔案
        let _ = self.tx.send(LogMessage::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_writer(mut file: RotatingLogFile, rx: &Receiver<LogMessage>, budget: &QueueBudget) {
    // `File` 沒有使用者層緩衝：每筆直接交給作業系統，行程異常結束時已寫出的內容不會遺失
    while let Ok(message) = rx.recv() {
        match message {
            LogMessage::Record(record) => {
                budget.release(record.len());
                let skipped = budget.dropped.swap(0, Ordering::Relaxed);
                if skipped > 0 {
                    let note = format!("[deskkit-log] 佇列已滿，略過 {skipped} 筆日誌\n");
                    let _ = file.write_record(note.as_bytes());
                }
                let _ = file.write_record(&record);
            }
            LogMessage::Shutdown => break,
        }
    }
    file.flush();
}
/// 開啟輪替日誌並啟動背景寫檔執行緒；佇列最多 `capacity` 筆、合計 `queue_max_bytes` 位元組。
///
/// # Errors
/// 無法建立日誌目錄、開啟檔案或建立執行緒時回傳 I/O 錯誤（呼叫端應改為只輸出到主控台）。
pub fn spawn_rotating_log(
    dir: &Path,
    max_bytes: u64,
    keep: usize,
    capacity: usize,
    queue_max_bytes: usize,
) -> io::Result<(NonBlockingLog, LogWriterGuard)> {
    let file = RotatingLogFile::open(dir, max_bytes, keep)?;
    let (tx, rx) = mpsc::sync_channel::<LogMessage>(capacity.max(1));
    let budget = QueueBudget::new(queue_max_bytes);
    let worker_budget = budget.clone();
    let handle = thread::Builder::new()
        .name("deskkit-log-writer".to_string())
        .spawn(move || run_writer(file, &rx, &worker_budget))?;
    Ok((
        NonBlockingLog {
            tx: tx.clone(),
            budget,
        },
        LogWriterGuard {
            tx,
            handle: Some(handle),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("deskkit-log-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn rotates_by_size_and_keeps_a_bounded_number_of_files() {
        let dir = temp_dir("rotate");
        let mut log = RotatingLogFile::open(&dir, 100, 3).expect("open");
        // 每筆 40 位元組：每個檔案放得下 2 筆
        for i in 0..20u8 {
            let line = format!("{:<39}\n", format!("line {i}"));
            log.write_record(line.as_bytes()).expect("write");
        }
        log.flush();
        let mut names: Vec<String> = fs::read_dir(&dir)
            .expect("list")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["deskkit.1.log", "deskkit.2.log", "deskkit.log"]);
        for name in &names {
            let len = fs::metadata(dir.join(name)).expect("meta").len();
            assert!(len <= 100, "{name} is {len} bytes");
        }
        // 最新的內容在 deskkit.log，較舊的依序在 .1、.2
        let current = fs::read_to_string(dir.join("deskkit.log")).expect("read");
        assert!(current.contains("line 19"));
        let older = fs::read_to_string(dir.join("deskkit.2.log")).expect("read");
        assert!(older.contains("line 14"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_single_record_is_still_written() {
        let dir = temp_dir("oversized");
        let mut log = RotatingLogFile::open(&dir, 10, 2).expect("open");
        log.write_record(b"0123456789abcdef\n").expect("write");
        log.write_record(b"next\n").expect("write");
        log.flush();
        assert_eq!(
            fs::read_to_string(dir.join("deskkit.log")).expect("read"),
            "next\n"
        );
        assert_eq!(
            fs::read_to_string(dir.join("deskkit.1.log")).expect("read"),
            "0123456789abcdef\n"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn background_writer_persists_records_and_flushes_on_shutdown() {
        let dir = temp_dir("writer");
        let (writer, guard) = spawn_rotating_log(
            &dir,
            MAX_LOG_FILE_BYTES,
            KEPT_LOG_FILES,
            64,
            LOG_QUEUE_MAX_BYTES,
        )
        .expect("spawn");
        for i in 0..10 {
            let mut record = tracing_subscriber::fmt::MakeWriter::make_writer(&writer);
            write!(record, "event {i}").expect("buffer");
            writeln!(record, " done").expect("buffer");
        }
        drop(guard);
        let text = fs::read_to_string(dir.join(LOG_FILE_NAME)).expect("read");
        for i in 0..10 {
            assert!(text.contains(&format!("event {i} done\n")), "{text}");
        }
        assert_eq!(writer.dropped_count(), 0);
        assert_eq!(writer.queued_bytes(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn full_queue_drops_records_instead_of_blocking() {
        // 沒有背景執行緒消化的佇列：寫入端必須立即返回並計數
        let (tx, _rx) = mpsc::sync_channel::<LogMessage>(1);
        let writer = NonBlockingLog {
            tx,
            budget: QueueBudget::new(LOG_QUEUE_MAX_BYTES),
        };
        for _ in 0..5 {
            let mut record = tracing_subscriber::fmt::MakeWriter::make_writer(&writer);
            writeln!(record, "x").expect("buffer");
        }
        assert_eq!(writer.dropped_count(), 4);
        assert_eq!(writer.queued_bytes(), 2);
    }

    #[test]
    fn many_large_records_stay_within_the_byte_budget() {
        // 筆數上限很寬（4096），但每筆 64 KiB：總位元組上限先擋下
        let (tx, _rx) = mpsc::sync_channel::<LogMessage>(LOG_QUEUE_CAPACITY);
        let writer = NonBlockingLog {
            tx,
            budget: QueueBudget::new(LOG_QUEUE_MAX_BYTES),
        };
        let big = "x".repeat(64 * 1024);
        for _ in 0..200 {
            let mut record = tracing_subscriber::fmt::MakeWriter::make_writer(&writer);
            writeln!(record, "{big}").expect("buffer");
            assert!(writer.queued_bytes() <= LOG_QUEUE_MAX_BYTES);
        }
        assert!(writer.queued_bytes() <= LOG_QUEUE_MAX_BYTES);
        // 1 MiB / (64 KiB + 1) = 15 筆放得進去，其餘丟棄
        assert_eq!(writer.dropped_count(), 200 - 15);
    }

    #[test]
    fn recognizes_only_rotated_log_names() {
        assert!(is_rotated_log_name("deskkit.log"));
        assert!(is_rotated_log_name("deskkit.4.log"));
        assert!(!is_rotated_log_name("deskkit.5.log"));
        assert!(!is_rotated_log_name("secrets.log"));
        assert!(!is_rotated_log_name("deskkit-debug.log"));
    }
}
