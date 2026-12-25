//! 原生編譯（單元測試、`--trusted-native` 除錯）時的通知替身：不送出任何通知，只記錄呼叫，
//! 讓小工具的單元測試可以斷言「開始計時有排程、暫停有取消」。
//!
//! 記錄以執行緒為單位（每個測試各自獨立）；以 [`take_notify_calls`] 取出並清空。

#![forbid(unsafe_code)]

use std::cell::RefCell;

use deskkit_common::notify_policy::{Notification, NotifyError, validate_notification_id};

/// 一次通知 API 呼叫。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyCall {
    /// [`crate::host_notify`]
    Notify(Notification),
    /// [`crate::host_schedule_notification`]
    Schedule {
        /// 排程 id
        id: String,
        /// 送出時間（UNIX ms）
        at_ms: u64,
        /// 通知內容
        notification: Notification,
    },
    /// [`crate::host_cancel_notification`]
    Cancel(String),
    /// [`crate::host_cancel_all_notifications`]
    CancelAll,
}

#[derive(Default)]
struct StubState {
    calls: Vec<NotifyCall>,
    /// 目前「排程中」的 id（取消時據此回答是否真的有取消）
    pending: Vec<String>,
    /// `host_open_uri` 收到的網址與宿主動作
    opened: Vec<String>,
}

thread_local! {
    static STATE: RefCell<StubState> = RefCell::new(StubState::default());
}

/// 取出並清空這個執行緒記錄的呼叫。
#[must_use]
pub fn take_notify_calls() -> Vec<NotifyCall> {
    STATE.with(|s| std::mem::take(&mut s.borrow_mut().calls))
}

/// 取出並清空這個執行緒請宿主開啟的網址與宿主動作。
#[must_use]
pub fn take_open_uri_calls() -> Vec<String> {
    STATE.with(|s| std::mem::take(&mut s.borrow_mut().opened))
}

pub(crate) fn record_open_uri(uri: &str) {
    STATE.with(|s| s.borrow_mut().opened.push(uri.to_string()));
}

/// 這個執行緒目前排程中的 id（依排程順序）。
#[must_use]
pub fn pending_notification_ids() -> Vec<String> {
    STATE.with(|s| s.borrow().pending.clone())
}

pub(crate) fn record_notify(n: &Notification) -> Result<(), NotifyError> {
    let n = n.clone().sanitized()?;
    STATE.with(|s| s.borrow_mut().calls.push(NotifyCall::Notify(n)));
    Ok(())
}

pub(crate) fn record_schedule(id: &str, at_ms: u64, n: &Notification) -> Result<(), NotifyError> {
    validate_notification_id(id)?;
    let notification = n.clone().sanitized()?;
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if !s.pending.iter().any(|p| p == id) {
            s.pending.push(id.to_string());
        }
        s.calls.push(NotifyCall::Schedule {
            id: id.to_string(),
            at_ms,
            notification,
        });
    });
    Ok(())
}

pub(crate) fn record_cancel(id: &str) -> bool {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.calls.push(NotifyCall::Cancel(id.to_string()));
        let before = s.pending.len();
        s.pending.retain(|p| p != id);
        s.pending.len() != before
    })
}

pub(crate) fn record_cancel_all() {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.calls.push(NotifyCall::CancelAll);
        s.pending.clear();
    });
}
