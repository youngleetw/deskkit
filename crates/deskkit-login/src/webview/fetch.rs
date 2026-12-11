//! 背景抓取：不顯示任何視窗，在供應商官方頁面上以同源請求取得額度。
//!
//! 安全邊界：
//! - 頂層導覽只允許供應商自己的官方網域；被導向登入頁或身分提供者即判定未登入並取消導覽。
//! - 只有解析後的數字 / 短字串經宿主訊息通道離開 `WebView`；cookie 與權杖不會被讀出。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PERMISSION_STATE_DENY, ICoreWebView2, ICoreWebView2NavigationCompletedEventArgs2,
    ICoreWebView2NavigationCompletedEventHandler, ICoreWebView2NavigationStartingEventHandler,
    ICoreWebView2WebMessageReceivedEventHandler,
};
use webview2_com::{
    ExecuteScriptCompletedHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, PermissionRequestedEventHandler,
    WebMessageReceivedEventHandler,
};
use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
use windows::core::{BOOL, Interface, PCWSTR};

use super::{Browser, harden, message_only_window, open_browser, out_string, pump_until, wide};
use crate::providers::{NavClass, Provider};
use crate::script::{build_fetch_script, parse_message};
use crate::usage::Outcome;

/// 單一供應商的抓取期限。
const PER_PROVIDER_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Default)]
struct FetchState {
    provider: Option<&'static Provider>,
    nonce: String,
    script_sent: bool,
    outcome: Option<Outcome>,
}

impl FetchState {
    fn finish(&mut self, outcome: Outcome) {
        if self.outcome.is_none() {
            self.outcome = Some(outcome);
        }
    }
}

type Shared = Rc<RefCell<FetchState>>;

fn error(reason: &str) -> Outcome {
    Outcome::Error(reason.to_string())
}

fn make_nonce(index: usize) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{:x}-{nanos:x}-{index}", std::process::id())
}

/// 導覽白名單：只允許官方網域；登入頁 / 身分提供者代表未登入。
fn on_navigation_starting(state: &Shared) -> ICoreWebView2NavigationStartingEventHandler {
    let state = Rc::clone(state);
    NavigationStartingEventHandler::create(Box::new(move |_webview, args| {
        let Some(args) = args else {
            return Ok(());
        };
        // SAFETY: `args` 為事件期間有效的 COM 物件；輸出字串由 `out_string` 釋放。
        let uri = out_string(|p| unsafe { args.Uri(p) });
        let mut st = state.borrow_mut();
        let verdict = st.provider.map_or(NavClass::Blocked, |p| p.classify(&uri));
        if verdict != NavClass::Own {
            // SAFETY: 同上；取消這次導覽。
            unsafe {
                let _ = args.SetCancel(true);
            }
            if st.provider.is_some() {
                st.finish(match verdict {
                    NavClass::OwnLogin | NavClass::IdentityProvider => Outcome::SignedOut,
                    _ => error("blocked_navigation"),
                });
            }
        }
        Ok(())
    }))
}

/// 官方頁面載入後才執行同源抓取腳本。
fn on_navigation_completed(state: &Shared) -> ICoreWebView2NavigationCompletedEventHandler {
    let state = Rc::clone(state);
    NavigationCompletedEventHandler::create(Box::new(move |webview, args| {
        let (Some(webview), Some(args)) = (webview, args) else {
            return Ok(());
        };
        let mut st = state.borrow_mut();
        let Some(provider) = st.provider else {
            return Ok(());
        };
        if st.script_sent || st.outcome.is_some() {
            return Ok(());
        }
        let mut success = BOOL(0);
        let mut http_status = 0i32;
        // SAFETY: `args` / `webview` 為事件期間有效的 COM 物件；輸出參數皆為本地變數。
        let source = unsafe {
            let _ = args.IsSuccess(&raw mut success);
            if let Ok(args2) = args.cast::<ICoreWebView2NavigationCompletedEventArgs2>() {
                let _ = args2.HttpStatusCode(&raw mut http_status);
            }
            out_string(|p| webview.Source(p))
        };
        if provider.classify(&source) != NavClass::Own {
            st.finish(error("navigation_failed"));
            return Ok(());
        }
        if !success.as_bool() && http_status == 0 {
            st.finish(error("network"));
            return Ok(());
        }
        st.script_sent = true;
        let script = wide(&build_fetch_script(provider, &st.nonce));
        // 呼叫 WebView2 前先釋放借用，避免重入時重複借用
        drop(st);
        let on_done = Rc::clone(&state);
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |result, _json| {
            if result.is_err() {
                on_done.borrow_mut().finish(error("script_failed"));
            }
            Ok(())
        }));
        // SAFETY: `script` 以 NUL 結尾且存活至呼叫結束；腳本只在已確認的官方來源上執行。
        if unsafe { webview.ExecuteScript(PCWSTR(script.as_ptr()), &handler) }.is_err() {
            state.borrow_mut().finish(error("script_failed"));
        }
        Ok(())
    }))
}

/// 接收腳本回傳的解析結果（僅接受來自官方來源且 nonce 相符的訊息）。
fn on_web_message(state: &Shared) -> ICoreWebView2WebMessageReceivedEventHandler {
    let state = Rc::clone(state);
    WebMessageReceivedEventHandler::create(Box::new(move |_webview, args| {
        let Some(args) = args else {
            return Ok(());
        };
        // SAFETY: `args` 為事件期間有效的 COM 物件；輸出字串由 `out_string` 釋放。
        let (source, raw) = unsafe {
            (
                out_string(|p| args.Source(p)),
                out_string(|p| args.TryGetWebMessageAsString(p)),
            )
        };
        let mut st = state.borrow_mut();
        let Some(provider) = st.provider else {
            return Ok(());
        };
        if provider.classify(&source) != NavClass::Own {
            return Ok(());
        }
        if let Some(outcome) = parse_message(provider, &st.nonce, &raw) {
            st.finish(outcome);
        }
        Ok(())
    }))
}

fn register_handlers(webview: &ICoreWebView2, state: &Shared) -> Result<(), String> {
    let mut token = 0i64;
    let deny_window = NewWindowRequestedEventHandler::create(Box::new(|_webview, args| {
        if let Some(args) = args {
            // SAFETY: `args` 為事件期間有效的 COM 物件；標記已處理即不開新視窗。
            unsafe {
                let _ = args.SetHandled(true);
            }
        }
        Ok(())
    }));
    let deny_permission = PermissionRequestedEventHandler::create(Box::new(|_webview, args| {
        if let Some(args) = args {
            // SAFETY: `args` 為事件期間有效的 COM 物件；背景模式一律拒絕權限要求。
            unsafe {
                let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
            }
        }
        Ok(())
    }));
    // SAFETY: `webview` 為有效 COM 物件；處理常式的生命週期由 WebView2 以參考計數持有。
    unsafe {
        webview
            .add_NavigationStarting(&on_navigation_starting(state), &raw mut token)
            .and_then(|()| {
                webview.add_NavigationCompleted(&on_navigation_completed(state), &raw mut token)
            })
            .and_then(|()| webview.add_WebMessageReceived(&on_web_message(state), &raw mut token))
            .and_then(|()| webview.add_NewWindowRequested(&deny_window, &raw mut token))
            .and_then(|()| webview.add_PermissionRequested(&deny_permission, &raw mut token))
            .map_err(|e| format!("註冊 WebView2 事件失敗: {e}"))
    }
}

fn fetch_one(
    browser: &Browser,
    state: &Shared,
    provider: &'static Provider,
    index: usize,
    overall_deadline: Instant,
) -> Outcome {
    let deadline = overall_deadline.min(Instant::now() + PER_PROVIDER_TIMEOUT);
    *state.borrow_mut() = FetchState {
        provider: Some(provider),
        nonce: make_nonce(index),
        script_sent: false,
        outcome: None,
    };
    let url = wide(provider.anchor_url);
    // SAFETY: `url` 以 NUL 結尾且存活至呼叫結束。
    if unsafe { browser.webview.Navigate(PCWSTR(url.as_ptr())) }.is_err() {
        state.borrow_mut().provider = None;
        return error("navigation_failed");
    }
    let _ = pump_until(deadline, || state.borrow().outcome.is_some());
    let mut st = state.borrow_mut();
    st.provider = None;
    st.outcome.take().unwrap_or_else(|| error("timeout"))
}

/// 依序抓取各供應商；任何失敗都只影響該供應商的狀態，且必定在 `overall_deadline` 前返回。
pub fn run(
    providers: &[&'static Provider],
    profile_dir: &Path,
    overall_deadline: Instant,
) -> Vec<(&'static Provider, Outcome)> {
    let fail_all = |reason: &str| providers.iter().map(|p| (*p, error(reason))).collect();
    let Ok(parent) = message_only_window() else {
        return fail_all("window_failed");
    };
    let state: Shared = Rc::new(RefCell::new(FetchState::default()));
    let results = match open_browser(profile_dir, parent, overall_deadline) {
        Ok(browser) => {
            harden(&browser.webview, false);
            // SAFETY: 控制器為有效 COM 物件；背景模式永不顯示。
            unsafe {
                let _ = browser.controller.SetIsVisible(false);
            }
            if register_handlers(&browser.webview, &state).is_ok() {
                providers
                    .iter()
                    .enumerate()
                    .map(|(index, p)| (*p, fetch_one(&browser, &state, p, index, overall_deadline)))
                    .collect()
            } else {
                fail_all("webview_unavailable")
            }
        }
        Err(err) => {
            eprintln!("deskkit-login: {err}");
            fail_all("webview_unavailable")
        }
    };
    // SAFETY: `parent` 為本函式建立且尚未銷毀的視窗；此時控制器已關閉。
    unsafe {
        let _ = DestroyWindow(parent);
    }
    results
}
