//! `WebView2` FFI 邊界：環境 / 控制器建立、訊息迴圈與共用工具。
//!
//! 這個程序是 `DeskKit` 中**唯一**載入 `WebView2` 的地方，而且用完即結束；常駐宿主不連結它。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

pub mod fetch;
pub mod login_window;
pub mod logout;

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Instant;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2Controller,
    ICoreWebView2Environment, ICoreWebView2EnvironmentOptions, ICoreWebView2Settings4,
};
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    take_pwstr,
};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, HWND_MESSAGE, MSG, MsgWaitForMultipleObjects, PM_REMOVE,
    PeekMessageW, QS_ALLINPUT, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_QUIT,
};
use windows::core::{Interface, PCWSTR, PWSTR, w};

/// 訊息迴圈結束的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PumpEnd {
    /// 等待的條件已成立
    Done,
    /// 超過期限
    TimedOut,
    /// 收到 `WM_QUIT`
    Quit,
}

/// 轉成以 NUL 結尾的 UTF-16。
pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 初始化 COM（STA）與每螢幕 DPI 感知。
pub(crate) fn init_process() -> Result<(), String> {
    // SAFETY: 於程序主執行緒啟動時呼叫一次；COM 會維持到程序結束（短命程序不另行反初始化）。
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|e| format!("COM 初始化失敗: {e}"))?;
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    Ok(())
}

/// 全域單一執行個體鎖（同一位使用者同時只允許一個登入 / 抓取程序使用 profile）。
pub(crate) struct SingleInstance(HANDLE);

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: `self.0` 為 `CreateMutexW` 回傳、尚未關閉的有效控制代碼。
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// 取得單一執行個體鎖；已有另一個執行個體時回傳 `None`。
pub(crate) fn acquire_single_instance() -> Option<SingleInstance> {
    // SAFETY: 名稱為靜態字串常值；回傳的控制代碼由 `SingleInstance` 以 RAII 關閉。
    unsafe {
        let handle = CreateMutexW(None, true, w!("Local\\DeskKitLoginHelper")).ok()?;
        let guard = SingleInstance(handle);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            None
        } else {
            Some(guard)
        }
    }
}

/// 處理訊息直到 `done()` 成立、超過期限或收到 `WM_QUIT`。
pub(crate) fn pump_until(deadline: Instant, mut done: impl FnMut() -> bool) -> PumpEnd {
    loop {
        let mut msg = MSG::default();
        // SAFETY: `msg` 為本地有效緩衝區；於建立視窗的同一執行緒處理訊息。
        unsafe {
            while PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return PumpEnd::Quit;
                }
                let _ = TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }
        }
        if done() {
            return PumpEnd::Done;
        }
        if Instant::now() >= deadline {
            return PumpEnd::TimedOut;
        }
        // SAFETY: 不等待任何控制代碼，僅在有輸入或 50ms 後返回。
        unsafe {
            let _ = MsgWaitForMultipleObjects(None, false, 50, QS_ALLINPUT);
        }
    }
}

/// 讀取 COM 以 `CoTaskMemAlloc` 配置的輸出字串並釋放；失敗時回傳空字串。
pub(crate) fn out_string(read: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> String {
    let mut raw = PWSTR::null();
    if read(&raw mut raw).is_ok() {
        take_pwstr(raw)
    } else {
        String::new()
    }
}

/// 建立不可見的訊息專用視窗，作為背景 `WebView` 的父視窗（永遠不會顯示任何 UI）。
pub(crate) fn message_only_window() -> Result<HWND, String> {
    // SAFETY: 使用系統內建 `STATIC` 類別建立 message-only 視窗；字串為靜態常值。
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("DeskKitLoginHidden"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
        .map_err(|e| format!("建立隱藏視窗失敗: {e}"))
    }
}

type Slot<T> = Rc<RefCell<Option<Result<T, String>>>>;

fn wait_slot<T>(slot: &Slot<T>, deadline: Instant, what: &str) -> Result<T, String> {
    match pump_until(deadline, || slot.borrow().is_some()) {
        PumpEnd::Done => {}
        PumpEnd::TimedOut => return Err(format!("{what}逾時")),
        PumpEnd::Quit => return Err(format!("{what}時視窗已關閉")),
    }
    slot.borrow_mut()
        .take()
        .unwrap_or_else(|| Err(format!("{what}沒有結果")))
}

fn settle<T>(result: windows::core::Result<()>, value: Option<T>, what: &str) -> Result<T, String> {
    match (result, value) {
        (Ok(()), Some(v)) => Ok(v),
        (Err(e), _) => Err(format!("{what}失敗: {e}")),
        (Ok(()), None) => Err(format!("{what}失敗: 沒有回傳物件")),
    }
}

/// 一組 `WebView2` 控制器與其核心物件；丟棄時關閉控制器（瀏覽器子程序隨之結束）。
pub(crate) struct Browser {
    /// 控制器
    pub controller: ICoreWebView2Controller,
    /// 核心 `WebView`
    pub webview: ICoreWebView2,
}

impl Drop for Browser {
    fn drop(&mut self) {
        // SAFETY: 控制器為有效 COM 物件；`Close` 可重複呼叫，失敗時忽略。
        unsafe {
            let _ = self.controller.Close();
        }
    }
}

/// 以固定的 profile 目錄建立 `WebView2`（cookie 由 Chromium 自行以 DPAPI 加密保存於該目錄）。
pub(crate) fn open_browser(
    profile_dir: &Path,
    parent: HWND,
    deadline: Instant,
) -> Result<Browser, String> {
    let dir_w = wide(&profile_dir.to_string_lossy());
    let env_slot: Slot<ICoreWebView2Environment> = Rc::new(RefCell::new(None));
    let env_out = Rc::clone(&env_slot);
    let env_handler =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
            *env_out.borrow_mut() = Some(settle(result, env, "建立 WebView2 環境"));
            Ok(())
        }));
    // SAFETY: `dir_w` 以 NUL 結尾且存活至呼叫結束；處理常式為有效 COM 物件。
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            PCWSTR(dir_w.as_ptr()),
            None::<&ICoreWebView2EnvironmentOptions>,
            &env_handler,
        )
        .map_err(|e| format!("找不到或無法啟動 WebView2 Runtime: {e}"))?;
    }
    let environment = wait_slot(&env_slot, deadline, "建立 WebView2 環境")?;

    let ctl_slot: Slot<ICoreWebView2Controller> = Rc::new(RefCell::new(None));
    let ctl_out = Rc::clone(&ctl_slot);
    let ctl_handler =
        CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, ctl| {
            *ctl_out.borrow_mut() = Some(settle(result, ctl, "建立 WebView2 控制器"));
            Ok(())
        }));
    // SAFETY: `parent` 為本執行緒建立的有效視窗；處理常式為有效 COM 物件。
    unsafe {
        environment
            .CreateCoreWebView2Controller(parent, &ctl_handler)
            .map_err(|e| format!("建立 WebView2 控制器失敗: {e}"))?;
    }
    let controller = wait_slot(&ctl_slot, deadline, "建立 WebView2 控制器")?;
    // SAFETY: 控制器剛建立成功，為有效 COM 物件。
    let webview =
        unsafe { controller.CoreWebView2() }.map_err(|e| format!("取得 CoreWebView2 失敗: {e}"))?;
    Ok(Browser {
        controller,
        webview,
    })
}

/// 套用保守的 `WebView` 設定。
///
/// `interactive` 為 `true` 表示使用者可見的登入視窗（保留右鍵貼上、關閉宿主訊息通道）；
/// 為 `false` 表示背景抓取（關閉所有互動介面，只開宿主訊息通道接收解析後的數字）。
pub(crate) fn harden(webview: &ICoreWebView2, interactive: bool) {
    // SAFETY: `webview` 為有效 COM 物件；所有呼叫皆為單純的設定存取。
    unsafe {
        let Ok(settings) = webview.Settings() else {
            return;
        };
        let _ = settings.SetAreDevToolsEnabled(false);
        let _ = settings.SetIsStatusBarEnabled(false);
        let _ = settings.SetAreHostObjectsAllowed(false);
        let _ = settings.SetAreDefaultContextMenusEnabled(interactive);
        let _ = settings.SetAreDefaultScriptDialogsEnabled(interactive);
        let _ = settings.SetIsWebMessageEnabled(!interactive);
        if let Ok(settings4) = settings.cast::<ICoreWebView2Settings4>() {
            let _ = settings4.SetIsPasswordAutosaveEnabled(false);
            let _ = settings4.SetIsGeneralAutofillEnabled(false);
        }
    }
}
