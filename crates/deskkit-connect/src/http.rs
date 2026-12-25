//! 原生 `WinHTTP` HTTPS 用戶端（零第三方相依；自動套用系統 Proxy 與憑證驗證）。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use std::ffi::c_void;
use std::fmt::Write as _;

use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
    WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_QUERY_ETAG, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_RETRY_AFTER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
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
    /// 取消旗標：讀取回應的每一輪都檢查（使用者按「取消」後不必等到下一次寫入）
    pub cancel: Option<&'a std::sync::atomic::AtomicBool>,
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
            cancel: None,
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

/// `GET` 最多跟隨的轉址次數（每一跳都重新做位址檢查）。
pub const MAX_REDIRECTS: usize = 3;

/// HTTPS 二進位回應（供下載字型檔等二進位資產使用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpBytesResponse {
    /// HTTP 狀態碼
    pub status: u32,
    /// 原始回應位元組（不經 UTF-8 轉碼）
    pub body: Vec<u8>,
    /// `Retry-After` 標頭的原文（只有 429 與 5xx 才讀取）
    pub retry_after: Option<String>,
}

/// 單次連線的結果：狀態碼與需要的標頭；本文已逐段交給呼叫端。
struct RawResponse {
    status: u32,
    /// 轉址時的 `Location`
    location: Option<String>,
    /// 429 與 5xx 的 `Retry-After`
    retry_after: Option<String>,
    /// 200 的 `ETag`
    etag: Option<String>,
}

/// [`download_https_to_writer`] 的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadReply {
    /// 狀態碼（非 2xx 時本文仍會寫入，由呼叫端捨棄；304 沒有本文）
    pub status: u32,
    /// 寫入的位元組數
    pub written: u64,
    /// 200 的 `ETag`（下次以 `If-None-Match` 詢問內容有沒有改變）
    pub etag: Option<String>,
}

/// 送出 HTTPS 請求並回傳狀態碼與本文（連線、傳送、接收逾時各 8 秒）。
///
/// 每次連線前都以 [`deskkit_common::net_guard::check_host_is_public`] 檢查主機：本機、內網、
/// link-local、CGNAT、多播與 `IPv6` ULA／對映位址一律在送出前拒絕。`WinHTTP` 的自動轉址已停用；
/// `GET` 的 3xx 由這裡逐跳重新檢查後跟隨（最多 [`MAX_REDIRECTS`] 次），其他方法直接回傳 3xx。
/// 未把連線釘在檢查過的 IP 的殘餘風險見 [`deskkit_common::net_guard`]。
///
/// # Errors
/// 位址不允許、連線失敗、逾時、標頭含換行、轉址過多或回應超過上限時回傳錯誤訊息（不含任何憑證內容）。
pub fn send(req: &HttpRequest<'_>) -> Result<HttpResponse, String> {
    let resp = send_bytes(req)?;
    Ok(HttpResponse {
        status: resp.status,
        body: String::from_utf8_lossy(&resp.body).into_owned(),
    })
}

/// 同 [`send`]，但保留原始二進位位元組（不經 UTF-8 轉碼，供 `.ttf`/`.otf` 等檔案下載與 SHA-256 校驗使用）。
///
/// # Errors
/// 位址不允許、連線失敗、逾時、標頭含換行、轉址過多或回應超過上限時回傳錯誤訊息。
pub fn send_bytes(req: &HttpRequest<'_>) -> Result<HttpBytesResponse, String> {
    send_bytes_allowlisted(req, &|_| true)
}

/// 同 [`send_bytes`]，另外要求每一跳（含轉址目標）的主機都通過 `allow_host`（例如只允許 GitHub）。
///
/// # Errors
/// 同 [`send_bytes`]；主機不在允許清單時回傳「已拒絕連線」。
pub fn send_bytes_allowlisted(
    req: &HttpRequest<'_>,
    allow_host: &dyn Fn(&str) -> bool,
) -> Result<HttpBytesResponse, String> {
    let mut body = Vec::new();
    let last = send_streaming(req, allow_host, &mut |chunk| {
        body.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(HttpBytesResponse {
        status: last.status,
        body,
        retry_after: last.retry_after,
    })
}

/// 送出請求並把 2xx 以外也一樣的回應本文逐段交給 `sink`（不整份放進記憶體）；回傳最後一跳的結果。
///
/// 轉址變更主機時會移除 `Authorization` 標頭，避免權杖跨來源外洩。
fn send_streaming(
    req: &HttpRequest<'_>,
    allow_host: &dyn Fn(&str) -> bool,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<RawResponse, String> {
    if req
        .headers
        .iter()
        .any(|(k, v)| k.contains(['\r', '\n', ':']) || v.contains(['\r', '\n']))
    {
        return Err("HTTP 標頭含不合法字元".to_string());
    }
    let mut host = req.host.to_string();
    let mut path = req.path.to_string();
    // 轉址變更主機後不沿用 `Authorization`：權杖不應透過跨來源轉址送到不相關的主機。
    let mut stripped: Option<Vec<(&str, &str)>> = None;
    for _ in 0..=MAX_REDIRECTS {
        check_host(&host).map_err(|denied| format!("已拒絕連線：{denied}"))?;
        if !allow_host(&host) {
            return Err(format!("已拒絕連線：{host} 不在允許的主機清單"));
        }
        let headers: &[(&str, &str)] = stripped.as_deref().unwrap_or(req.headers);
        let hop = HttpRequest {
            method: req.method,
            host: &host,
            path: &path,
            headers,
            body: req.body,
            max_body_bytes: req.max_body_bytes,
            cancel: req.cancel,
        };
        let raw = send_once(&hop, &host, &path, sink)?;
        let follow = req.method.eq_ignore_ascii_case("GET")
            && matches!(raw.status, 301 | 302 | 303 | 307 | 308);
        match (follow, &raw.location) {
            (true, Some(location)) => {
                let current = if host.contains(':') {
                    format!("https://[{host}]{path}")
                } else {
                    format!("https://{host}{path}")
                };
                let next = deskkit_common::net_guard::resolve_redirect(&current, location)
                    .map_err(|denied| format!("已拒絕轉址：{denied}"))?;
                let target = deskkit_common::net_guard::parse_outbound_url(&next)
                    .map_err(|denied| format!("已拒絕轉址：{denied}"))?;
                if target.host != host
                    && req
                        .headers
                        .iter()
                        .any(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                {
                    stripped = Some(
                        req.headers
                            .iter()
                            .copied()
                            .filter(|(k, _)| !k.eq_ignore_ascii_case("authorization"))
                            .collect(),
                    );
                }
                host = target.host;
                path = target.path_and_query;
            }
            _ => return Ok(raw),
        }
    }
    Err("轉址次數過多".to_string())
}

#[cfg(not(test))]
fn check_host(host: &str) -> Result<(), deskkit_common::net_guard::OutboundDenied> {
    deskkit_common::net_guard::check_host_is_public(host).map(|_| ())
}

/// 測試以本機假伺服器代替時不查詢 DNS（名稱本身的檢查照做）。
#[cfg(test)]
fn check_host(host: &str) -> Result<(), deskkit_common::net_guard::OutboundDenied> {
    if fake_server::port().is_none() {
        return deskkit_common::net_guard::check_host_is_public(host).map(|_| ());
    }
    if deskkit_common::net_guard::is_blocked_host_literal(host) {
        return Err(deskkit_common::net_guard::OutboundDenied::PrivateAddress);
    }
    Ok(())
}

/// 實際連線的位置：主機、連接埠、是否使用 TLS、Proxy 設定與要另外送出的 `Host`。
struct Route<'a> {
    host: &'a str,
    port: u16,
    flags: WINHTTP_OPEN_REQUEST_FLAGS,
    proxy: WINHTTP_ACCESS_TYPE,
    host_header: Option<&'a str>,
}

fn route(host: &str) -> Route<'_> {
    #[cfg(test)]
    if let Some(port) = fake_server::port() {
        return Route {
            host: "127.0.0.1",
            port,
            flags: WINHTTP_OPEN_REQUEST_FLAGS(0),
            proxy: windows::Win32::Networking::WinHttp::WINHTTP_ACCESS_TYPE_NO_PROXY,
            host_header: Some(host),
        };
    }
    Route {
        host,
        port: 443,
        flags: WINHTTP_FLAG_SECURE,
        proxy: WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        host_header: None,
    }
}

/// 下載被取消時的錯誤訊息。
pub const DOWNLOAD_CANCELED: &str = "下載已取消";

/// 以完整的 `https://` 網址串流下載到 `out`（每一跳主機都必須通過 `allow_host`，總量不超過
/// `max_bytes`）。狀態碼非 2xx 時本文仍會寫入，由呼叫端捨棄。
///
/// # Errors
/// 網址不合法、主機不允許、連線失敗、逾時、超過上限或寫入失敗時回傳錯誤訊息。
pub fn download_https_to_writer(
    url: &str,
    headers: &[(&str, &str)],
    max_bytes: usize,
    allow_host: &dyn Fn(&str) -> bool,
    out: &mut dyn std::io::Write,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<DownloadReply, String> {
    let target = deskkit_common::net_guard::parse_outbound_url(url)
        .map_err(|denied| format!("已拒絕下載網址：{denied}"))?;
    let mut req = HttpRequest::get(&target.host, &target.path_and_query);
    req.headers = headers;
    req.max_body_bytes = max_bytes;
    req.cancel = cancel;
    let mut written: u64 = 0;
    let last = send_streaming(&req, allow_host, &mut |chunk| {
        out.write_all(chunk)
            .map_err(|e| format!("寫入下載檔失敗: {e}"))?;
        written = written.saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
        Ok(())
    })?;
    Ok(DownloadReply {
        status: last.status,
        written,
        etag: last.etag,
    })
}

/// 便利函式：以完整安全 `https://` 網址下載二進位資料（驗證公開位址、逐跳檢查轉址並嚴格限制大小上限）。
///
/// # Errors
/// 網址不合法、非公開位址、連線失敗、超過 `max_bytes` 或 HTTP 狀態非 2xx。
pub fn download_https_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let target = deskkit_common::net_guard::parse_outbound_url(url)
        .map_err(|denied| format!("已拒絕下載網址：{denied}"))?;
    let mut req = HttpRequest::get(&target.host, &target.path_and_query);
    req.max_body_bytes = max_bytes;
    let resp = send_bytes(&req)?;
    if (200..300).contains(&resp.status) {
        Ok(resp.body)
    } else {
        Err(format!("{} 回應 HTTP {}", target.host, resp.status))
    }
}

/// 讀取一個回應標頭，例如 `WINHTTP_QUERY_LOCATION`（沒有或過長時回傳 `None`）。
///
/// # Safety
/// `request` 必須是已完成 `WinHttpReceiveResponse` 的有效請求控制代碼。
unsafe fn query_header(request: *mut c_void, header: u32) -> Option<String> {
    let mut buffer = vec![0u16; 4096];
    let mut len = u32::try_from(buffer.len() * 2).unwrap_or(0);
    // SAFETY: 緩衝區長度（位元組）與 `len` 一致；呼叫端保證 `request` 有效。
    let ok = unsafe {
        WinHttpQueryHeaders(
            request,
            header,
            PCWSTR::null(),
            Some(buffer.as_mut_ptr().cast::<c_void>()),
            &raw mut len,
            std::ptr::null_mut(),
        )
    };
    ok.ok()?;
    let chars = usize::try_from(len).unwrap_or(0) / 2;
    buffer.truncate(chars.min(buffer.len()));
    String::from_utf16(&buffer).ok()
}

/// 狀態碼與這個狀態需要的標頭。
///
/// # Safety
/// 同 [`query_header`]。
unsafe fn describe(request: *mut c_void, status: u32) -> RawResponse {
    let header = |wanted: bool, name: u32| {
        wanted
            // SAFETY: 呼叫端保證 `request` 有效且已收到回應。
            .then(|| unsafe { query_header(request, name) })
            .flatten()
    };
    RawResponse {
        status,
        location: header((300..400).contains(&status), WINHTTP_QUERY_LOCATION),
        etag: header(status == 200, WINHTTP_QUERY_ETAG),
        retry_after: header(status == 429 || status >= 500, WINHTTP_QUERY_RETRY_AFTER),
    }
}

/// 對已檢查過的主機送出一次請求（停用 `WinHTTP` 自動轉址）。
/// 呼叫端是否已要求取消。
fn is_canceled(req: &HttpRequest<'_>) -> bool {
    req.cancel
        .is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed))
}

fn send_once(
    req: &HttpRequest<'_>,
    host: &str,
    path: &str,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<RawResponse, String> {
    let agent_w = wide("DeskKit/0.1 (Windows; WinHTTP)");
    let route = route(host);
    let host_w = wide(route.host);
    let verb_w = wide(req.method);
    let path_w = wide(path);
    let body = req.body.unwrap_or(&[]);
    let body_len = u32::try_from(body.len()).map_err(|_| "請求本文過大".to_string())?;

    // SAFETY: 所有 UTF-16 緩衝區皆以 NUL 結尾且存活至函式結束；控制代碼由 `Handle` 關閉；
    // 讀寫緩衝區長度皆與傳入的長度參數一致。
    unsafe {
        let session = Handle::from_raw(WinHttpOpen(
            PCWSTR(agent_w.as_ptr()),
            route.proxy,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))
        .ok_or_else(|| "WinHttpOpen 失敗".to_string())?;
        let _ = WinHttpSetTimeouts(session.0, 8_000, 8_000, 8_000, 8_000);
        let connect = Handle::from_raw(WinHttpConnect(
            session.0,
            PCWSTR(host_w.as_ptr()),
            route.port,
            0,
        ))
        .ok_or_else(|| format!("無法連線到 {host}"))?;
        let request = Handle::from_raw(WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            route.flags,
        ))
        .ok_or_else(|| "WinHttpOpenRequest 失敗".to_string())?;
        // 停用自動轉址：轉址目標必須先經過位址檢查（見 `send`）；設定失敗就不送出
        WinHttpSetOption(
            Some(request.0.cast_const()),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
        )
        .map_err(|e| format!("無法停用自動轉址: {e}"))?;

        let host_header = route.host_header.map(|host| ("Host", host));
        for (name, value) in req.headers.iter().copied().chain(host_header) {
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
        let response = describe(request.0, status);
        if (300..400).contains(&status) {
            return Ok(response);
        }

        let mut total: usize = 0;
        let mut chunk = vec![0u8; 32 * 1024];
        loop {
            if is_canceled(req) {
                return Err(DOWNLOAD_CANCELED.to_string());
            }
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(request.0, &raw mut avail)
                .map_err(|e| format!("讀取回應失敗: {e}"))?;
            if avail == 0 {
                break;
            }
            let to_read = avail.min(32 * 1024);
            let chunk_len = usize::try_from(to_read).unwrap_or(0);
            if total.saturating_add(chunk_len) > req.max_body_bytes {
                return Err("回應超出安全上限".to_string());
            }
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
            total += read_len;
            sink(&chunk[..read_len])?;
        }
        Ok(response)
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

/// 測試用的本機假伺服器：這個執行緒之後的請求都以真正的 `WinHTTP` 送到本機（不加密），
/// 原本要連的主機寫在 `Host`。
#[cfg(test)]
pub(crate) mod fake_server;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_and_local_targets_are_refused_before_anything_is_sent() {
        // 位址檢查在 WinHttpOpen 之前：這些請求不會建立任何連線（也不查詢 DNS）
        for host in [
            "localhost",
            "127.0.0.1",
            "[::1]",
            "::1",
            "10.0.0.1",
            "169.254.169.254",
            "192.168.0.10",
            "100.64.1.1",
            "[fd12:3456::1]",
            "[::ffff:10.0.0.1]",
        ] {
            let err = send(&HttpRequest::get(host, "/feed.ics")).expect_err(host);
            assert!(err.contains("已拒絕連線"), "{host}: {err}");
        }
    }

    #[test]
    fn percent_encodes_components() {
        assert_eq!(percent_encode("a b&c=台"), "a%20b%26c%3D%E5%8F%B0");
    }

    #[test]
    fn download_https_bytes_blocks_http_and_private_hosts() {
        assert!(
            download_https_bytes("http://example.com/font.ttf", 1024)
                .expect_err("http must be refused")
                .contains("已拒絕下載網址")
        );
        assert!(
            download_https_bytes("https://127.0.0.1/font.ttf", 1024)
                .expect_err("loopback must be refused")
                .contains("已拒絕")
        );
    }
}
