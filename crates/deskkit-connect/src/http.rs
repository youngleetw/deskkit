//! 原生 `WinHTTP` HTTPS 用戶端（零第三方相依；自動套用系統 Proxy 與憑證驗證）。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use std::ffi::c_void;
use std::fmt::Write as _;

use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts,
};
use windows::core::PCWSTR;

/// 預設回應本文上限（1 MiB）。
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024;

/// HTTPS 請求描述。
#[derive(Debug, Clone)]
pub struct HttpRequest<'a> {
    /// HTTP 動詞（`GET` / `POST`）
    pub method: &'a str,
    /// 主機名稱（不含通訊協定）
    pub host: &'a str,
    /// 路徑與查詢字串（以 `/` 開頭）
    pub path: &'a str,
    /// 額外標頭（名稱, 值）；值不得含換行
    pub headers: &'a [(&'a str, &'a str)],
    /// 請求本文
    pub body: Option<&'a [u8]>,
    /// 回應本文上限（位元組）
    pub max_body_bytes: usize,
}

impl<'a> HttpRequest<'a> {
    /// 建立不帶標頭與本文的 GET 請求。
    #[must_use]
    pub const fn get(host: &'a str, path: &'a str) -> Self {
        Self {
            method: "GET",
            host,
            path,
            headers: &[],
            body: None,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        }
    }
}

/// HTTPS 回應。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// HTTP 狀態碼
    pub status: u32,
    /// UTF-8 本文（無效位元組以替代字元取代）
    pub body: String,
}

/// RAII 封裝 `HINTERNET`，確保任何路徑皆關閉控制代碼。
struct Handle(*mut c_void);

impl Handle {
    fn from_raw(ptr: *mut c_void) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: `self.0` 為 WinHTTP 回傳的有效且尚未關閉的控制代碼。
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 把 `https://host/path?query` 拆成（主機, 路徑）。只接受 HTTPS。
///
/// # Errors
/// 網址不是 `https://` 或缺少主機時回傳錯誤。
pub fn split_https_url(url: &str) -> Result<(String, String), String> {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("webcal://"))
        .ok_or_else(|| "只支援 https:// 網址".to_string())?;
    let (host, path) = match rest.find(['/', '?']) {
        Some(idx) if rest.as_bytes().get(idx) == Some(&b'/') => {
            (&rest[..idx], rest[idx..].to_string())
        }
        Some(idx) => (&rest[..idx], format!("/{}", &rest[idx..])),
        None => (rest, "/".to_string()),
    };
    if host.is_empty() || host.contains(['@', ' ', ':']) {
        return Err("網址主機名稱無效".to_string());
    }
    Ok((host.to_string(), path))
}

/// 以百分比編碼查詢字串元件（保留未保留字元）。
#[must_use]
pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// 送出 HTTPS 請求並回傳狀態碼與本文（連線、傳送、接收逾時各 8 秒）。
///
/// # Errors
/// 連線失敗、逾時、標頭含換行或回應超過上限時回傳錯誤訊息（不含任何憑證內容）。
pub fn send(req: &HttpRequest<'_>) -> Result<HttpResponse, String> {
    if req
        .headers
        .iter()
        .any(|(k, v)| k.contains(['\r', '\n', ':']) || v.contains(['\r', '\n']))
    {
        return Err("HTTP 標頭含不合法字元".to_string());
    }
    let agent_w = wide("DeskKit/0.1 (Windows; WinHTTP)");
    let host_w = wide(req.host);
    let verb_w = wide(req.method);
    let path_w = wide(req.path);
    let body = req.body.unwrap_or(&[]);
    let body_len = u32::try_from(body.len()).map_err(|_| "請求本文過大".to_string())?;

    // SAFETY: 所有 UTF-16 緩衝區皆以 NUL 結尾且存活至函式結束；控制代碼由 `Handle` 關閉；
    // 讀寫緩衝區長度皆與傳入的長度參數一致。
    unsafe {
        let session = Handle::from_raw(WinHttpOpen(
            PCWSTR(agent_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))
        .ok_or_else(|| "WinHttpOpen 失敗".to_string())?;
        let _ = WinHttpSetTimeouts(session.0, 8_000, 8_000, 8_000, 8_000);
        let connect = Handle::from_raw(WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), 443, 0))
            .ok_or_else(|| format!("無法連線到 {}", req.host))?;
        let request = Handle::from_raw(WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))
        .ok_or_else(|| "WinHttpOpenRequest 失敗".to_string())?;

        for (name, value) in req.headers {
            let line: Vec<u16> = format!("{name}: {value}").encode_utf16().collect();
            WinHttpAddRequestHeaders(request.0, &line, WINHTTP_ADDREQ_FLAG_ADD)
                .map_err(|e| format!("設定標頭失敗: {e}"))?;
        }
        let body_ptr = (!body.is_empty()).then(|| body.as_ptr().cast::<c_void>());
        WinHttpSendRequest(request.0, None, body_ptr, body_len, body_len, 0)
            .map_err(|e| format!("傳送請求失敗: {e}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| format!("接收回應失敗: {e}"))?;

        let mut status: u32 = 0;
        let mut status_len = u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4);
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status).cast::<c_void>()),
            &raw mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| format!("讀取狀態碼失敗: {e}"))?;

        let mut bytes = Vec::new();
        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(request.0, &raw mut avail)
                .map_err(|e| format!("讀取回應失敗: {e}"))?;
            if avail == 0 {
                break;
            }
            let to_read = avail.min(32 * 1024);
            let chunk_len = usize::try_from(to_read).unwrap_or(0);
            if bytes.len().saturating_add(chunk_len) > req.max_body_bytes {
                return Err("回應超出安全上限".to_string());
            }
            let mut chunk = vec![0u8; chunk_len];
            let mut read: u32 = 0;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast::<c_void>(),
                to_read,
                &raw mut read,
            )
            .map_err(|e| format!("讀取回應失敗: {e}"))?;
            let read_len = usize::try_from(read).unwrap_or(0).min(chunk_len);
            if read_len == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..read_len]);
        }
        Ok(HttpResponse {
            status,
            body: String::from_utf8_lossy(&bytes).into_owned(),
        })
    }
}

/// 便利函式：HTTPS GET 並要求 2xx 狀態。
///
/// # Errors
/// 連線失敗或狀態碼非 2xx。
pub fn get_text(host: &str, path: &str, headers: &[(&str, &str)]) -> Result<String, String> {
    let mut req = HttpRequest::get(host, path);
    req.headers = headers;
    let resp = send(&req)?;
    if (200..300).contains(&resp.status) {
        Ok(resp.body)
    } else {
        Err(format!("{host} 回應 HTTP {}", resp.status))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_https_urls() {
        assert_eq!(
            split_https_url("https://example.com/a/b.ics?x=1"),
            Ok(("example.com".to_string(), "/a/b.ics?x=1".to_string()))
        );
        assert_eq!(
            split_https_url("webcal://example.com"),
            Ok(("example.com".to_string(), "/".to_string()))
        );
        assert!(split_https_url("http://example.com/").is_err());
        assert!(split_https_url("https://user@example.com/").is_err());
    }

    #[test]
    fn percent_encodes_components() {
        assert_eq!(percent_encode("a b&c=台"), "a%20b%26c%3D%E5%8F%B0");
    }
}
