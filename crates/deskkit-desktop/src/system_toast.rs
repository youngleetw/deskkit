//! Windows 通知中心的系統通知（WinRT `ToastNotifier`，`FP-34` 小工具通知的主要送出管道）。
//!
//! - **不依賴捷徑**：安裝腳本建立的 `.lnk` 沒有 AUMID。啟動時在
//!   `HKCU\Software\Classes\AppUserModelId\DeskKit.Desktop` 冪等地登記顯示名稱與圖示，
//!   並以 `SetCurrentProcessExplicitAppUserModelID` 宣告本程序的 AUMID（Windows 11 實機驗證：
//!   只登記在登錄檔的 AUMID 即可顯示通知，`Activated` 事件在 `WinRT` 的執行緒上觸發）。
//! - **不阻塞 UI 執行緒**：建立 `ToastNotifier`（首次約 120 ms）、清除舊通知、讀取設定與送出都在
//!   專屬的背景執行緒進行；UI 執行緒只把要求放進通道。點擊以 [`WM_APP_TOAST_ACTIVATED`]
//!   執行緒訊息喚醒主迴圈，結果由 [`SystemToast::take_replies`] 取出。
//! - **XML 以 DOM 建構**（`XmlDocument`），小工具給的文字不會被當成標記解讀。
//! - 沒有 COM 啟動器：程式結束後通知中心裡的舊通知點了沒有作用，因此啟動時先清除本程式的舊通知。
//!
//! 送出失敗（WinRT 不可用、被群組原則停用等）會回報給呼叫端，改用系統匣通知。

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use windows::Data::Xml::Dom::{XmlDocument, XmlElement};
use windows::Foundation::{DateTime, IReference, PropertyValue, TypedEventHandler};
use windows::UI::Notifications::{
    NotificationSetting, ToastActivatedEventArgs, ToastDismissalReason, ToastDismissedEventArgs,
    ToastNotification, ToastNotificationManager, ToastNotifier,
};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_APP};
use windows::core::{HSTRING, IInspectable, Interface};

use crate::autostart::{RegistryValueLocation, read_registry_string, write_registry_string};

/// DeskKit 的 `AppUserModelID`。
pub const DESKKIT_AUMID: &str = "DeskKit.Desktop";
/// AUMID 登記所在的子機碼（`HKEY_CURRENT_USER` 之下；解除安裝腳本會刪除）。
pub const AUMID_REGISTRY_SUBKEY: &str = r"Software\Classes\AppUserModelId\DeskKit.Desktop";
/// 使用者點擊通知時投遞給 UI 執行緒的執行緒訊息（`WM_APP + 0x103`），只用來喚醒主迴圈。
pub(crate) const WM_APP_TOAST_ACTIVATED: u32 = WM_APP + 0x103;
/// 1601-01-01（`DateTime` 起點）到 1970-01-01 的 100 奈秒數。
const UNIX_EPOCH_AS_FILETIME: i64 = 116_444_736_000_000_000;

/// 鬧鐘通知的聲音。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AlarmSound {
    /// Windows 內建的鬧鈴，重複到通知被處理為止
    #[default]
    Loop,
    /// 一般通知的提示音，響一次
    Chime,
    /// 不出聲
    Silent,
}

/// 鬧鐘通知：留在畫面上直到使用者處理，最多兩個按鈕。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastAlarm {
    /// 「稍後提醒」的文字；`None` = 沒有這個按鈕
    pub snooze: Option<String>,
    /// 「關閉」的文字；`None` = 沒有這個按鈕
    pub dismiss: Option<String>,
    /// 聲音
    pub sound: AlarmSound,
}

/// 使用者（或 Windows）對通知做了什麼。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastReply {
    /// 點了通知本身
    Open,
    /// 按了「稍後提醒」
    Snooze,
    /// 按了「關閉」，或把鬧鐘通知滑掉
    Dismiss,
    /// 鬧鐘通知被 Windows 收掉，使用者沒有處理
    TimedOut,
}

/// 「稍後提醒」與「關閉」按鈕的參數（`<token>;<動詞>`）。
const SNOOZE_VERB: &str = "snooze";
const DISMISS_VERB: &str = "dismiss";

/// 從啟動參數判斷按了哪裡；沒有動詞的是通知本身。
fn reply_from_arguments(arguments: &str) -> ToastReply {
    match arguments.split_once(';') {
        Some((_, SNOOZE_VERB)) => ToastReply::Snooze,
        Some((_, DISMISS_VERB)) => ToastReply::Dismiss,
        _ => ToastReply::Open,
    }
}

/// 一則要送出的系統通知（內容已由呼叫端清理）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastRequest {
    /// 點擊時回報的識別碼
    pub token: u64,
    /// 標題
    pub title: String,
    /// 內文
    pub body: String,
    /// 署名（例如「DeskKit · 專注番茄鐘」）
    pub attribution: String,
    /// 只進通知中心、不跳出橫幅、無音效
    pub passive: bool,
    /// 照常跳出橫幅，但沒有音效
    pub silent: bool,
    /// 通知中心裡的這則通知在這個時間（UNIX ms）自動移除（逾時後點了也沒有意義）
    pub expires_at_ms: u64,
    /// 同一個標籤的新通知取代舊的（每個小工具實例在通知中心最多留一則；最多 64 字元）
    pub tag: String,
    /// 鬧鐘；`None` = 一般通知
    pub alarm: Option<ToastAlarm>,
}

/// Windows 對 DeskKit 通知的設定（`ToastNotifier.Setting`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastSetting {
    /// 尚未查詢，或 Windows 還不認識這個 AUMID（第一次送出通知前查詢會回報找不到）
    Unknown,
    /// 允許
    Enabled,
    /// 使用者、群組原則或系統關閉了 DeskKit 的通知
    Blocked,
}

/// 送出管道的狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastAvailability {
    /// 背景執行緒仍在初始化
    Starting,
    /// 可以送出
    Ready,
    /// `WinRT` 通知不可用（改用系統匣通知）
    Unavailable,
}

enum Command {
    Show(ToastRequest),
    /// 收掉這個標籤還在畫面上（或通知中心裡）的通知，並停止鈴聲
    Hide(String),
    RefreshSetting,
}

/// 背景執行緒與 UI 執行緒共用的狀態。
struct Shared {
    replies: Mutex<Vec<(u64, ToastReply)>>,
    failures: Mutex<Vec<u64>>,
    setting: AtomicU8,
    availability: AtomicU8,
    ui_thread_id: u32,
}

impl Shared {
    fn wake_ui(&self) {
        // SAFETY: 投遞到建立者（UI）執行緒的訊息佇列；訊息不帶指標，執行緒已結束時呼叫只會失敗。
        unsafe {
            let _ = PostThreadMessageW(
                self.ui_thread_id,
                WM_APP_TOAST_ACTIVATED,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    fn push<T>(list: &Mutex<Vec<T>>, item: T) {
        if let Ok(mut guard) = list.lock() {
            guard.push(item);
        }
    }
}

/// 系統通知送出器（見模組說明）。在 UI 執行緒上建立；捨棄時結束背景執行緒。
pub struct SystemToast {
    tx: Option<Sender<Command>>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl SystemToast {
    /// 宣告本程序的 AUMID 並啟動背景執行緒（登記 AUMID、建立送出器、清除舊通知）。
    /// `icon` 為登記給通知中心顯示的圖示檔（不存在時不登記圖示）。
    #[must_use]
    pub fn spawn(icon: Option<PathBuf>) -> Self {
        // SAFETY: 只設定本程序的 AUMID 字串，不涉及任何指標生命週期；失敗不影響其他功能。
        if let Err(err) =
            unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(DESKKIT_AUMID)) }
        {
            tracing::debug!(error = %err, "無法設定程序的 AppUserModelID");
        }
        // SAFETY: 查詢目前執行緒 ID，無副作用。
        let ui_thread_id = unsafe { GetCurrentThreadId() };
        let shared = Arc::new(Shared {
            replies: Mutex::new(Vec::new()),
            failures: Mutex::new(Vec::new()),
            setting: AtomicU8::new(setting_code(ToastSetting::Unknown)),
            availability: AtomicU8::new(availability_code(ToastAvailability::Starting)),
            ui_thread_id,
        });
        let (tx, rx) = mpsc::channel();
        let shared_bg = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("deskkit-toast".to_string())
            .spawn(move || worker(&shared_bg, &rx, icon.as_ref()));
        let thread = match thread {
            Ok(handle) => Some(handle),
            Err(err) => {
                tracing::warn!(error = %err, "無法啟動系統通知執行緒，改用系統匣通知");
                shared.availability.store(
                    availability_code(ToastAvailability::Unavailable),
                    Ordering::Release,
                );
                None
            }
        };
        Self {
            tx: thread.as_ref().map(|_| tx),
            shared,
            thread,
        }
    }

    /// 送出一則通知；背景執行緒不在時回傳 `false`（呼叫端改用系統匣通知）。
    #[must_use]
    pub fn show(&self, request: ToastRequest) -> bool {
        self.availability() != ToastAvailability::Unavailable
            && self
                .tx
                .as_ref()
                .is_some_and(|tx| tx.send(Command::Show(request)).is_ok())
    }

    /// 收掉一個標籤的通知（鬧鐘在卡片上被處理了，或響太久沒有回應）。
    pub fn hide(&self, tag: String) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Command::Hide(tag));
        }
    }

    /// 請背景執行緒重新讀取 Windows 的通知設定（開啟管理中心時）。
    pub fn refresh_setting(&self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Command::RefreshSetting);
        }
    }

    /// 送出管道目前的狀態。
    #[must_use]
    pub fn availability(&self) -> ToastAvailability {
        availability_from(self.shared.availability.load(Ordering::Acquire))
    }

    /// Windows 對 DeskKit 通知的最新已知設定。
    #[must_use]
    pub fn setting(&self) -> ToastSetting {
        setting_from(self.shared.setting.load(Ordering::Acquire))
    }

    /// 取出使用者對通知的回應：(識別碼, 做了什麼)。
    #[must_use]
    pub fn take_replies(&self) -> Vec<(u64, ToastReply)> {
        self.shared
            .replies
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }

    /// 取出送出失敗的通知識別碼（呼叫端改用系統匣通知）。
    #[must_use]
    pub fn take_failures(&self) -> Vec<u64> {
        self.shared
            .failures
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }
}

impl Drop for SystemToast {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

const fn setting_code(s: ToastSetting) -> u8 {
    match s {
        ToastSetting::Unknown => 0,
        ToastSetting::Enabled => 1,
        ToastSetting::Blocked => 2,
    }
}

const fn setting_from(code: u8) -> ToastSetting {
    match code {
        1 => ToastSetting::Enabled,
        2 => ToastSetting::Blocked,
        _ => ToastSetting::Unknown,
    }
}

const fn availability_code(a: ToastAvailability) -> u8 {
    match a {
        ToastAvailability::Starting => 0,
        ToastAvailability::Ready => 1,
        ToastAvailability::Unavailable => 2,
    }
}

const fn availability_from(code: u8) -> ToastAvailability {
    match code {
        1 => ToastAvailability::Ready,
        2 => ToastAvailability::Unavailable,
        _ => ToastAvailability::Starting,
    }
}

/// 在 `HKCU` 冪等地登記 AUMID 的顯示名稱與圖示（值已相同時不寫入）。圖示檔不存在時先寫出 DeskKit 圖示。
fn register_aumid(display_name: &str, icon: Option<&PathBuf>) {
    let mut values = vec![("DisplayName", display_name.to_string())];
    if let Some(path) = icon.filter(|p| !p.is_file()) {
        if let Err(err) = std::fs::write(path, crate::app_icon::encode_ico()) {
            tracing::debug!(error = %err, "無法寫出通知圖示");
        }
    }
    if let Some(path) = icon.filter(|p| p.is_file()) {
        values.push(("IconUri", path.to_string_lossy().into_owned()));
    }
    for (name, value) in values {
        let loc = RegistryValueLocation {
            subkey: AUMID_REGISTRY_SUBKEY.to_string(),
            value_name: name.to_string(),
        };
        if read_registry_string(&loc).ok().flatten().as_deref() == Some(value.as_str()) {
            continue;
        }
        if let Err(err) = write_registry_string(&loc, &value) {
            tracing::warn!(error = %err, value = name, "無法登記通知用的 AppUserModelID");
        }
    }
}

/// 通知中心裡的群組名稱。
const TOAST_GROUP: &str = "widgets";

/// 還可能收到事件的通知。
struct LiveToast {
    toast: ToastNotification,
    expires_at_ms: u64,
    alarm: bool,
}

/// 背景執行緒本體：初始化後依序處理要求，通道關閉時結束。
fn worker(shared: &Arc<Shared>, rx: &Receiver<Command>, icon: Option<&PathBuf>) {
    // SAFETY: 本執行緒自己的 WinRT 初始化，與結尾的 `RoUninitialize` 成對。
    let ro = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    register_aumid(deskkit_common::ui_copy::NOTIFY_APP_DISPLAY_NAME, icon);
    let aumid = HSTRING::from(DESKKIT_AUMID);
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&aumid);
    match &notifier {
        Ok(n) => {
            // 沒有 COM 啟動器：上次執行留下的通知點了沒有作用，先清掉
            if let Ok(history) = ToastNotificationManager::History() {
                let _ = history.ClearWithId(&aumid);
            }
            store_setting(shared, n);
            shared.availability.store(
                availability_code(ToastAvailability::Ready),
                Ordering::Release,
            );
        }
        Err(err) => {
            tracing::warn!(error = %err, "無法建立 Windows 通知送出器，改用系統匣通知");
            shared.availability.store(
                availability_code(ToastAvailability::Unavailable),
                Ordering::Release,
            );
        }
    }
    // 通知中心裡每個標籤（實例）最新的一則：保留通知物件，點擊事件才會觸發；逾時的放掉
    let mut live: HashMap<String, LiveToast> = HashMap::new();
    while let Ok(cmd) = rx.recv() {
        match (cmd, notifier.as_ref()) {
            (Command::Show(req), Ok(n)) => {
                let token = req.token;
                let now_ms = unix_now_ms();
                live.retain(|_, t| t.expires_at_ms > now_ms);
                match show_toast(shared, n, &req) {
                    Ok(toast) => {
                        let shown = LiveToast {
                            toast,
                            expires_at_ms: req.expires_at_ms,
                            alarm: req.alarm.is_some(),
                        };
                        live.insert(req.tag.clone(), shown);
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "送出 Windows 通知失敗，改用系統匣通知");
                        Shared::push(&shared.failures, token);
                        shared.wake_ui();
                    }
                }
                // 第一次送出後 Windows 才認得這個 AUMID：順便更新設定
                store_setting(shared, n);
            }
            (Command::Show(req), Err(_)) => {
                Shared::push(&shared.failures, req.token);
                shared.wake_ui();
            }
            (Command::Hide(tag), Ok(n)) => {
                if let Some(shown) = live.remove(&tag) {
                    let _ = n.Hide(&shown.toast);
                }
                // 已經收進通知中心的也一併移除
                if let Ok(history) = ToastNotificationManager::History() {
                    let _ = history.RemoveGroupedTagWithId(
                        &HSTRING::from(tag.as_str()),
                        &HSTRING::from(TOAST_GROUP),
                        &aumid,
                    );
                }
            }
            (Command::RefreshSetting, Ok(n)) => store_setting(shared, n),
            (Command::RefreshSetting | Command::Hide(_), Err(_)) => {}
        }
    }
    // 程式結束後鬧鐘的按鈕沒有作用、鈴聲也沒有人能停：全部收掉
    if let Ok(n) = &notifier {
        for shown in live.values().filter(|t| t.alarm) {
            let _ = n.Hide(&shown.toast);
        }
    }
    drop(live);
    drop(notifier);
    if ro.is_ok() {
        // SAFETY: 與本執行緒開頭成功的 `RoInitialize` 成對；所有 WinRT 物件已在上方釋放。
        unsafe { RoUninitialize() };
    }
}

fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// 把 UNIX 時間（毫秒）換成 `WinRT` 的 `DateTime`（1601 年起的 100 奈秒數）。
fn datetime_from_unix_ms(unix_ms: u64) -> DateTime {
    let ticks = i64::try_from(unix_ms)
        .unwrap_or(i64::MAX / 10_000)
        .saturating_mul(10_000)
        .saturating_add(UNIX_EPOCH_AS_FILETIME);
    DateTime {
        UniversalTime: ticks,
    }
}

fn store_setting(shared: &Shared, notifier: &ToastNotifier) {
    let setting = match notifier.Setting() {
        Ok(s) if s == NotificationSetting::Enabled => ToastSetting::Enabled,
        Ok(_) => ToastSetting::Blocked,
        // 0x80070490（找不到元素）：Windows 還沒看過這個 AUMID 的任何通知
        Err(_) => ToastSetting::Unknown,
    };
    shared
        .setting
        .store(setting_code(setting), Ordering::Release);
}

fn text_element(
    doc: &XmlDocument,
    text: &str,
    placement: Option<&str>,
) -> windows::core::Result<XmlElement> {
    let el = doc.CreateElement(&HSTRING::from("text"))?;
    if let Some(p) = placement {
        el.SetAttribute(&HSTRING::from("placement"), &HSTRING::from(p))?;
    }
    // InnerText 由 DOM 負責跳脫：小工具文字中的 < & 不會變成標記
    el.SetInnerText(&HSTRING::from(text))?;
    Ok(el)
}

/// 以 DOM 建立通知內容。
fn build_toast_xml(req: &ToastRequest) -> windows::core::Result<XmlDocument> {
    let doc = XmlDocument::new()?;
    let toast = doc.CreateElement(&HSTRING::from("toast"))?;
    toast.SetAttribute(
        &HSTRING::from("launch"),
        &HSTRING::from(req.token.to_string()),
    )?;
    doc.AppendChild(&toast)?;
    let visual = doc.CreateElement(&HSTRING::from("visual"))?;
    toast.AppendChild(&visual)?;
    let binding = doc.CreateElement(&HSTRING::from("binding"))?;
    binding.SetAttribute(&HSTRING::from("template"), &HSTRING::from("ToastGeneric"))?;
    visual.AppendChild(&binding)?;
    binding.AppendChild(&text_element(&doc, &req.title, None)?)?;
    if !req.body.is_empty() {
        binding.AppendChild(&text_element(&doc, &req.body, None)?)?;
    }
    binding.AppendChild(&text_element(&doc, &req.attribution, Some("attribution"))?)?;
    if let Some(alarm) = &req.alarm {
        toast.SetAttribute(&HSTRING::from("scenario"), &HSTRING::from("alarm"))?;
        let actions = doc.CreateElement(&HSTRING::from("actions"))?;
        for (label, verb) in [(&alarm.snooze, SNOOZE_VERB), (&alarm.dismiss, DISMISS_VERB)] {
            let Some(label) = label else { continue };
            let button = doc.CreateElement(&HSTRING::from("action"))?;
            for (name, value) in [
                ("content", label.clone()),
                ("arguments", format!("{};{verb}", req.token)),
                ("activationType", "foreground".to_string()),
            ] {
                button.SetAttribute(&HSTRING::from(name), &HSTRING::from(value))?;
            }
            actions.AppendChild(&button)?;
        }
        toast.AppendChild(&actions)?;
    }
    let sound: &[(&str, &str)] = match &req.alarm {
        Some(alarm) => match alarm.sound {
            AlarmSound::Loop => &[
                ("src", "ms-winsoundevent:Notification.Looping.Alarm"),
                ("loop", "true"),
            ],
            // `scenario="alarm"` 沒有指定聲音時會自己重複播放鬧鈴：明確指定只響一次的提示音
            AlarmSound::Chime => &[
                ("src", "ms-winsoundevent:Notification.Default"),
                ("loop", "false"),
            ],
            AlarmSound::Silent => &[("silent", "true")],
        },
        None if req.passive || req.silent => &[("silent", "true")],
        None => &[],
    };
    if !sound.is_empty() {
        let audio = doc.CreateElement(&HSTRING::from("audio"))?;
        for (name, value) in sound {
            audio.SetAttribute(&HSTRING::from(*name), &HSTRING::from(*value))?;
        }
        toast.AppendChild(&audio)?;
    }
    Ok(doc)
}

fn show_toast(
    shared: &Arc<Shared>,
    notifier: &ToastNotifier,
    req: &ToastRequest,
) -> windows::core::Result<ToastNotification> {
    let doc = build_toast_xml(req)?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    // 同一實例的新通知取代通知中心裡的舊通知（舊的已沒有點擊目標）
    toast.SetTag(&HSTRING::from(req.tag.as_str()))?;
    toast.SetGroup(&HSTRING::from(TOAST_GROUP))?;
    let expires: IReference<DateTime> =
        PropertyValue::CreateDateTime(datetime_from_unix_ms(req.expires_at_ms))?.cast()?;
    toast.SetExpirationTime(&expires)?;
    if req.passive {
        toast.SetSuppressPopup(true)?;
    }
    let token = req.token;
    let on_click = Arc::clone(shared);
    toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
        move |_, args| {
            // WinRT 的執行緒：只記錄並喚醒 UI 執行緒，不碰任何視窗
            let arguments = args
                .as_ref()
                .and_then(|a| a.cast::<ToastActivatedEventArgs>().ok())
                .and_then(|a| a.Arguments().ok())
                .map(|a| a.to_string())
                .unwrap_or_default();
            Shared::push(&on_click.replies, (token, reply_from_arguments(&arguments)));
            on_click.wake_ui();
            Ok(())
        },
    ))?;
    if req.alarm.is_some() {
        let on_close = Arc::clone(shared);
        toast.Dismissed(&TypedEventHandler::<
            ToastNotification,
            ToastDismissedEventArgs,
        >::new(move |_, args| {
            let reason = args.as_ref().and_then(|a| a.Reason().ok());
            let reply = match reason {
                // 由 DeskKit 自己收掉的：已經知道結果
                Some(ToastDismissalReason::ApplicationHidden) => return Ok(()),
                Some(ToastDismissalReason::TimedOut) => ToastReply::TimedOut,
                _ => ToastReply::Dismiss,
            };
            Shared::push(&on_close.replies, (token, reply));
            on_close.wake_ui();
            Ok(())
        }))?;
    }
    notifier.Show(&toast)?;
    Ok(toast)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(alarm: Option<ToastAlarm>) -> ToastRequest {
        ToastRequest {
            token: 7,
            title: "鬧鐘 07:30".to_string(),
            body: "<起床>".to_string(),
            attribution: "DeskKit · 鬧鐘".to_string(),
            passive: false,
            silent: false,
            expires_at_ms: 1,
            tag: "t".to_string(),
            alarm,
        }
    }

    fn alarm(sound: AlarmSound) -> ToastAlarm {
        ToastAlarm {
            snooze: Some("稍後提醒".to_string()),
            dismiss: Some("關閉".to_string()),
            sound,
        }
    }

    /// 只建立內容、不送出。
    fn xml(req: &ToastRequest) -> String {
        build_toast_xml(req)
            .and_then(|doc| doc.GetXml())
            .map(|xml| xml.to_string())
            .expect("xml")
    }

    #[test]
    fn alarm_toasts_stay_ring_and_offer_two_buttons() {
        let ringing = xml(&request(Some(alarm(AlarmSound::Loop))));
        for part in [
            "scenario=\"alarm\"",
            "Notification.Looping.Alarm",
            "loop=\"true\"",
            "content=\"稍後提醒\"",
            "arguments=\"7;snooze\"",
            "content=\"關閉\"",
            "arguments=\"7;dismiss\"",
            "&lt;起床&gt;",
        ] {
            assert!(ringing.contains(part), "{part}: {ringing}");
        }
        let chime = xml(&request(Some(alarm(AlarmSound::Chime))));
        assert!(chime.contains("Notification.Default") && !chime.contains("Looping"));
        assert!(xml(&request(Some(alarm(AlarmSound::Silent)))).contains("silent=\"true\""));
        let plain = xml(&request(None));
        assert!(!plain.contains("scenario") && !plain.contains("<audio"));
        let quiet = xml(&ToastRequest {
            silent: true,
            ..request(None)
        });
        assert!(quiet.contains("silent=\"true\"") && !quiet.contains("scenario"));
    }

    #[test]
    fn replies_are_read_from_the_button_arguments() {
        assert_eq!(reply_from_arguments("7;snooze"), ToastReply::Snooze);
        assert_eq!(reply_from_arguments("7;dismiss"), ToastReply::Dismiss);
        assert_eq!(reply_from_arguments("7"), ToastReply::Open);
        assert_eq!(reply_from_arguments(""), ToastReply::Open);
    }

    #[test]
    fn unix_ms_converts_to_winrt_datetime_ticks() {
        assert_eq!(
            datetime_from_unix_ms(0).UniversalTime,
            UNIX_EPOCH_AS_FILETIME
        );
        assert_eq!(
            datetime_from_unix_ms(1_000).UniversalTime,
            UNIX_EPOCH_AS_FILETIME + 10_000_000
        );
        assert!(datetime_from_unix_ms(u64::MAX).UniversalTime > 0);
    }
}
