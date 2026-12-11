//! 登出：清除單一供應商在 profile 中的 cookie（不讀取任何 cookie 內容）。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use webview2_com::GetCookiesCompletedHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2_2, ICoreWebView2CookieManager};
use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
use windows::core::{Interface, PCWSTR};

use super::{PumpEnd, harden, message_only_window, open_browser, pump_until, wide};
use crate::providers::Provider;

/// 刪除某網址可見的所有 cookie；完成時把 `pending` 減一。
fn delete_cookies_for(
    manager: &ICoreWebView2CookieManager,
    url: &str,
    pending: &Rc<Cell<usize>>,
    deleted: &Rc<Cell<u32>>,
) {
    let url_w = wide(url);
    let manager_in = manager.clone();
    let pending_in = Rc::clone(pending);
    let deleted_in = Rc::clone(deleted);
    let handler = GetCookiesCompletedHandler::create(Box::new(move |result, list| {
        if let (Ok(()), Some(list)) = (result, list) {
            let mut count = 0u32;
            // SAFETY: `list` / `manager_in` 為回呼期間有效的 COM 物件；只刪除、不讀取 cookie 值。
            unsafe {
                let _ = list.Count(&raw mut count);
                for index in 0..count {
                    if let Ok(cookie) = list.GetValueAtIndex(index) {
                        if manager_in.DeleteCookie(&cookie).is_ok() {
                            deleted_in.set(deleted_in.get() + 1);
                        }
                    }
                }
            }
        }
        pending_in.set(pending_in.get().saturating_sub(1));
        Ok(())
    }));
    // SAFETY: `url_w` 以 NUL 結尾且存活至呼叫結束；處理常式為有效 COM 物件。
    if unsafe { manager.GetCookies(PCWSTR(url_w.as_ptr()), &handler) }.is_err() {
        pending.set(pending.get().saturating_sub(1));
    }
}

/// 清除某供應商的 cookie，回傳刪除的數量。
///
/// # Errors
/// `WebView2` 無法啟動、cookie 管理介面不可用或逾時。
pub fn clear_provider_cookies(
    provider: &Provider,
    profile_dir: &Path,
    deadline: Instant,
) -> Result<u32, String> {
    let parent = message_only_window()?;
    let result = (|| {
        let browser = open_browser(profile_dir, parent, deadline)?;
        harden(&browser.webview, false);
        // SAFETY: `webview` 為有效 COM 物件；介面查詢與屬性讀取不涉及外部緩衝區。
        let manager = unsafe {
            browser
                .webview
                .cast::<ICoreWebView2_2>()
                .and_then(|w| w.CookieManager())
        }
        .map_err(|e| format!("無法取得 cookie 管理介面: {e}"))?;
        let pending = Rc::new(Cell::new(provider.cookie_urls.len()));
        let deleted = Rc::new(Cell::new(0u32));
        for url in provider.cookie_urls {
            delete_cookies_for(&manager, url, &pending, &deleted);
        }
        if pump_until(deadline, || pending.get() == 0) != PumpEnd::Done {
            return Err("清除 cookie 逾時".to_string());
        }
        // 讓刪除動作有時間送達瀏覽器程序，再正常關閉控制器
        let settle = deadline.min(Instant::now() + Duration::from_millis(800));
        let _ = pump_until(settle, || false);
        Ok(deleted.get())
    })();
    // SAFETY: `parent` 為本函式建立且尚未銷毀的視窗；此時控制器已關閉。
    unsafe {
        let _ = DestroyWindow(parent);
    }
    result
}
