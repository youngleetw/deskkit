//! 由桌面卡片或系統匣開啟的文字輸入框：在專用執行緒上顯示，UI 執行緒不等它。
//!
//! 輸入框要跑自己的訊息迴圈直到使用者送出。在 UI 執行緒上顯示時，桌面小工具（與開著的管理中心）會跟著
//! 停住，而且當時正借用著那個小工具，無法在迴圈裡推進影格。改在自己的執行緒上顯示（與
//! [`crate::popup_menu`] 相同做法）：立即返回 [`OpenTextDialog`]，關閉時喚醒 UI 執行緒，由宿主以
//! [`OpenTextDialog::poll`] 取回文字。輸入框開著時小工具可能已被移除，由宿主以
//! [`OpenTextDialog::cancel`] 收掉。
//!
//! 輸入框不以卡片為擁有者（跨執行緒的擁有者會把兩條執行緒的輸入佇列綁在一起），只置中在卡片上。

#![allow(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use deskkit_common::PromptKind;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SetForegroundWindow, WM_CLOSE};

use crate::actions::{DialogPlace, DialogText, LaunchValidator, text_input_dialog_impl};

/// 要開哪一種輸入框。
pub enum TextDialogKind {
    /// 新增待辦，置中在觸發的卡片上（`HWND` 數值；0 = 螢幕置中）
    Note {
        /// 卡片視窗
        card: isize,
    },
    /// 加入啟動器項目
    LaunchTarget {
        /// 送出前的背景驗證
        validator: LaunchValidator,
    },
    /// 一般的單行文字
    Text {
        /// 置中在這張卡片上（`HWND` 數值；0 = 滑鼠所在的螢幕）
        card: isize,
        /// 輸入框空白時的提示
        placeholder: String,
        /// 送出前的檢查
        check: PromptKind,
        /// 標題
        title: String,
        /// 預填文字（全選）
        initial: String,
        /// 確認按鈕
        confirm: String,
    },
}

/// 輸入框執行緒與 UI 執行緒之間的狀態。
#[derive(Default)]
pub(crate) struct DialogLink {
    /// 開著的視窗（`HWND` 數值；0 = 還沒建立或已關閉）
    window: AtomicIsize,
    cancelled: AtomicBool,
}

impl DialogLink {
    /// 視窗已建立。已經要求取消時立即關閉（取消可能比視窗建立還早）。
    pub(crate) fn opened(&self, hwnd: HWND) {
        self.window.store(hwnd.0 as isize, Ordering::SeqCst);
        if self.cancelled.load(Ordering::SeqCst) {
            self.close();
        }
    }

    /// 視窗即將銷毀：之後不再對它送訊息。
    pub(crate) fn closing(&self) {
        self.window.store(0, Ordering::SeqCst);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn close(&self) {
        let window = self.window.load(Ordering::SeqCst);
        if window != 0 {
            // SAFETY: `PostMessageW` 可從任何執行緒呼叫；視窗剛好已銷毀時只回傳錯誤。
            unsafe {
                let _ = PostMessageW(Some(HWND(window as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// 開著的輸入框。
pub struct OpenTextDialog {
    result: Receiver<Option<String>>,
    link: Arc<DialogLink>,
}

/// [`OpenTextDialog::poll`] 的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextDialogPoll {
    /// 使用者還在輸入
    Open,
    /// 已關閉；取消時為 `None`
    Closed(Option<String>),
}

impl OpenTextDialog {
    /// 使用者輸入了什麼（不等待）。
    #[must_use]
    pub fn poll(&self) -> TextDialogPoll {
        match self.result.try_recv() {
            // 取消之後才送出的內容不算
            Ok(text) => TextDialogPoll::Closed(text.filter(|_| !self.link.is_cancelled())),
            Err(TryRecvError::Empty) => TextDialogPoll::Open,
            Err(TryRecvError::Disconnected) => TextDialogPoll::Closed(None),
        }
    }

    /// 帶到前景（使用者又按了一次「+」）。
    pub fn focus(&self) {
        let window = self.link.window.load(Ordering::SeqCst);
        if window != 0 {
            // SAFETY: 本行程的視窗；剛好已銷毀時呼叫失敗並被忽略。
            unsafe {
                let _ = SetForegroundWindow(HWND(window as *mut _));
            }
        }
    }

    /// 關閉，不採用已輸入的內容。不等待。
    pub fn cancel(&self) {
        self.link.cancelled.store(true, Ordering::SeqCst);
        self.link.close();
    }

    /// 測試宿主的處理流程用：不顯示視窗，由傳回的傳送端決定結果。
    #[doc(hidden)]
    #[must_use]
    pub fn scripted() -> (mpsc::Sender<Option<String>>, Self) {
        let (tx, result) = mpsc::channel();
        let link = Arc::default();
        (tx, Self { result, link })
    }
}

/// 不再需要結果時不留下沒有人收的視窗。
impl Drop for OpenTextDialog {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// 開啟輸入框並立即返回；關閉時喚醒 UI 執行緒。無法建立執行緒時回傳 `None`。
#[must_use]
pub fn open_text_dialog(kind: TextDialogKind, dark_mode: bool) -> Option<OpenTextDialog> {
    let (tx, result) = mpsc::channel();
    let link = Arc::new(DialogLink::default());
    let thread_link = Arc::clone(&link);
    std::thread::Builder::new()
        .name("deskkit-text-dialog".to_string())
        .spawn(move || {
            let text = run(kind, dark_mode, &thread_link);
            let _ = tx.send(text);
            crate::runtime_loop::wake_ui_thread();
        })
        .inspect_err(|err| tracing::warn!(error = %err, "無法建立輸入框執行緒"))
        .ok()?;
    Some(OpenTextDialog { result, link })
}

fn run(kind: TextDialogKind, dark_mode: bool, link: &DialogLink) -> Option<String> {
    match kind {
        TextDialogKind::Note { card } => text_input_dialog_impl(
            DialogPlace::OwnThread {
                center_on: card,
                link,
            },
            &DialogText::NOTE,
            dark_mode,
            None,
        ),
        TextDialogKind::LaunchTarget { validator } => text_input_dialog_impl(
            DialogPlace::OwnThread { center_on: 0, link },
            &DialogText::LAUNCHER,
            dark_mode,
            Some(validator),
        ),
        TextDialogKind::Text {
            card,
            placeholder,
            check: _,
            title,
            initial,
            confirm,
        } => text_input_dialog_impl(
            DialogPlace::OwnThread {
                center_on: card,
                link,
            },
            &DialogText {
                placeholder: &placeholder,
                ..DialogText::plain(&title, &initial, &confirm)
            },
            dark_mode,
            None,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_result_arrives_once_the_dialog_closes() {
        let (tx, dialog) = OpenTextDialog::scripted();
        assert_eq!(dialog.poll(), TextDialogPoll::Open);
        assert!(tx.send(Some("買牛奶".to_string())).is_ok());
        assert_eq!(
            dialog.poll(),
            TextDialogPoll::Closed(Some("買牛奶".to_string()))
        );
        // 執行緒意外結束：視為取消，不會一直等
        drop(tx);
        assert_eq!(dialog.poll(), TextDialogPoll::Closed(None));
    }

    #[test]
    fn a_cancelled_dialog_never_returns_text() {
        let (tx, dialog) = OpenTextDialog::scripted();
        // 視窗還沒建立就取消：不對任何視窗送訊息，但記得已取消
        dialog.cancel();
        dialog.focus();
        assert!(dialog.link.is_cancelled());
        // 使用者剛好同時按了送出
        assert!(tx.send(Some("太晚了".to_string())).is_ok());
        assert_eq!(dialog.poll(), TextDialogPoll::Closed(None));
    }
}
