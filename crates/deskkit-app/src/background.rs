//! UI 執行緒以外的一次性工作（安裝套件的預編譯、匯出診斷包）。
//!
//! 工作在具名背景執行緒執行，結果經通道送回；UI 執行緒只在訊息迴圈中以 [`BackgroundTask::poll`]
//! 非阻塞查詢，取得結果後再於 UI 執行緒套用（重新探索套件、重建小工具、更新管理中心）。

#![forbid(unsafe_code)]

use std::io;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

/// 一次性背景工作的查詢結果。
#[derive(Debug, PartialEq, Eq)]
pub enum TaskPoll<T> {
    /// 尚未完成
    Pending,
    /// 已完成（結果只會回傳一次）
    Done(T),
    /// 工作執行緒沒有回傳結果就結束了（例如發生 panic）
    Lost,
}

/// 執行中的一次性背景工作。
#[derive(Debug)]
pub struct BackgroundTask<T> {
    /// 顯示給使用者的說明（例如「正在安裝「天氣」…」）
    pub label: String,
    rx: Receiver<T>,
}

impl<T: Send + 'static> BackgroundTask<T> {
    /// 在具名背景執行緒啟動工作。
    ///
    /// # Errors
    /// 無法建立執行緒時回傳 I/O 錯誤。
    pub fn spawn(
        thread_name: &str,
        label: impl Into<String>,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name(thread_name.to_string())
            .spawn(move || {
                let _ = tx.send(job());
                // 主迴圈與管理中心閒置時可能無限期等待：完成時叫醒 UI 執行緒來收尾（`FP-11`）
                deskkit_desktop::wake_ui_thread();
            })?;
        Ok(Self {
            label: label.into(),
            rx,
        })
    }
}

impl<T> BackgroundTask<T> {
    /// 非阻塞查詢工作是否完成。
    pub fn poll(&self) -> TaskPoll<T> {
        match self.rx.try_recv() {
            Ok(value) => TaskPoll::Done(value),
            Err(TryRecvError::Empty) => TaskPoll::Pending,
            Err(TryRecvError::Disconnected) => TaskPoll::Lost,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    use super::*;

    fn wait<T>(task: &BackgroundTask<T>) -> TaskPoll<T> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match task.poll() {
                TaskPoll::Pending if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5));
                }
                other => return other,
            }
        }
    }

    #[test]
    fn poll_is_non_blocking_until_the_job_finishes() {
        let (release_tx, release_rx) = channel::<()>();
        let task = BackgroundTask::spawn("test-task", "label", move || {
            let _ = release_rx.recv();
            Ok::<u32, String>(7)
        })
        .expect("spawn");
        assert_eq!(task.label, "label");
        // 工作被擋住時，查詢立即返回 Pending（不阻塞呼叫端）
        let started = Instant::now();
        assert_eq!(task.poll(), TaskPoll::Pending);
        assert!(started.elapsed() < Duration::from_millis(100));
        release_tx.send(()).expect("release");
        assert_eq!(wait(&task), TaskPoll::Done(Ok(7)));
        // 結果只回傳一次，之後通道已關閉
        assert_eq!(task.poll(), TaskPoll::Lost);
    }

    #[test]
    fn failures_are_returned_as_values() {
        let task = BackgroundTask::spawn("test-fail", "x", || Err::<u32, String>("boom".into()))
            .expect("spawn");
        assert_eq!(wait(&task), TaskPoll::Done(Err("boom".to_string())));
    }
}
