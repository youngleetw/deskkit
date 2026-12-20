//! 宿主對外連線的位址檢查（行事曆 ICS、股價、天氣、OAuth 端點共用）。
//!
//! 規則：
//! 1. 網址以正式的 URL 解析器（`url` crate）解析，只接受 `https`、預設連接埠 443、不得帶帳號密碼；
//! 2. 主機名稱 `localhost`／`*.localhost`／`*.local` 直接拒絕；
//! 3. 主機以 DNS 解析（IP 字面值則直接使用），**所有**解析結果都必須是公開位址：拒絕 loopback、
//!    私有網段（RFC 1918）、link-local（含 `169.254.169.254` 雲端中繼資料）、CGNAT（`100.64.0.0/10`）、
//!    多播、廣播、未指定、保留與文件用網段，以及 IPv6 的 loopback、ULA（`fc00::/7`）、link-local、
//!    多播、IPv4 對映（`::ffff:0:0/96`）與相容位址；NAT64／6to4 內嵌的 IPv4 也一併檢查。
//!
//! **殘餘風險（未釘住 IP）**：實際連線由 `WinHTTP` 依主機名稱再解析一次（為了 SNI 與憑證主機名稱驗證，
//! `WinHTTP` 沒有「指定連線 IP」的選項）。檢查與連線之間若 DNS 被改指向內部位址（DNS rebinding），
//! 連線仍會到達內部主機的 443 埠；但 TLS 憑證必須符合攻擊者的網域，內部服務拿不出這張憑證，
//! 握手失敗、請求本文與標頭不會送出。使用系統 Proxy 時由 Proxy 解析名稱，本檢查只能保證名稱本身不是內部位址。

#![forbid(unsafe_code)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs};

use url::{Host, Url};

/// 通過格式檢查的對外 HTTPS 目標。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundTarget {
    /// 主機（網域或 IP 字面值；IPv6 不含方括號）
    pub host: String,
    /// 路徑與查詢字串（以 `/` 開頭）
    pub path_and_query: String,
}

/// 對外連線被拒的原因（固定分類，不含網址內容，可直接寫入日誌）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboundDenied {
    /// 網址無法解析
    Malformed,
    /// 不是 `https`
    NotHttps,
    /// 帶帳號密碼或非預設連接埠
    Unsupported,
    /// 主機是本機或內部名稱／位址
    PrivateAddress,
    /// DNS 解析失敗或沒有結果
    Unresolved,
}

impl OutboundDenied {
    /// 給日誌與使用者訊息的中文說明。
    #[must_use]
    pub const fn describe_zh(self) -> &'static str {
        match self {
            Self::Malformed => "網址格式無效",
            Self::NotHttps => "只支援 https:// 網址",
            Self::Unsupported => "網址不得包含帳號密碼或自訂連接埠",
            Self::PrivateAddress => "不允許連線到本機或內部網路位址",
            Self::Unresolved => "無法解析主機名稱",
        }
    }
}

impl std::fmt::Display for OutboundDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.describe_zh())
    }
}

/// 解析並檢查對外 HTTPS 網址的格式（不做 DNS 查詢）。`webcal://` 視同 `https://`。
///
/// # Errors
/// 網址無效、不是 https、帶帳號密碼或非 443 連接埠，或主機是本機／內部名稱或位址字面值時回傳原因。
pub fn parse_outbound_url(raw: &str) -> Result<OutboundTarget, OutboundDenied> {
    let trimmed = raw.trim();
    let normalized = match trimmed.get(..9) {
        Some(prefix) if prefix.eq_ignore_ascii_case("webcal://") => {
            format!("https://{}", &trimmed[9..])
        }
        _ => trimmed.to_string(),
    };
    let url = Url::parse(&normalized).map_err(|_| OutboundDenied::Malformed)?;
    if url.scheme() != "https" {
        return Err(OutboundDenied::NotHttps);
    }
    if !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return Err(OutboundDenied::Unsupported);
    }
    let host = match url.host() {
        Some(Host::Domain(domain)) => {
            if is_internal_name(domain) {
                return Err(OutboundDenied::PrivateAddress);
            }
            domain.to_string()
        }
        Some(Host::Ipv4(v4)) => {
            check_ip(IpAddr::V4(v4))?;
            v4.to_string()
        }
        Some(Host::Ipv6(v6)) => {
            check_ip(IpAddr::V6(v6))?;
            v6.to_string()
        }
        None => return Err(OutboundDenied::Malformed),
    };
    let mut path_and_query = url.path().to_string();
    if let Some(query) = url.query() {
        path_and_query.push('?');
        path_and_query.push_str(query);
    }
    Ok(OutboundTarget {
        host,
        path_and_query,
    })
}

/// 檢查主機（網域或 IP 字面值，IPv6 可含方括號）解析到的所有位址都是公開位址。
///
/// 會做一次 DNS 查詢（IP 字面值與本機名稱不查詢）。只能在背景執行緒呼叫。
///
/// # Errors
/// 主機是本機或內部名稱、任一解析結果是非公開位址，或解析失敗時回傳原因。
pub fn check_host_is_public(host: &str) -> Result<Vec<IpAddr>, OutboundDenied> {
    let bare = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    if bare.is_empty() {
        return Err(OutboundDenied::Malformed);
    }
    if let Ok(ip) = bare.parse::<IpAddr>() {
        check_ip(ip)?;
        return Ok(vec![ip]);
    }
    if is_internal_name(bare) {
        return Err(OutboundDenied::PrivateAddress);
    }
    let addrs: Vec<IpAddr> = (bare, 443)
        .to_socket_addrs()
        .map_err(|_| OutboundDenied::Unresolved)?
        .map(|sa| sa.ip())
        .collect();
    if addrs.is_empty() {
        return Err(OutboundDenied::Unresolved);
    }
    for ip in &addrs {
        check_ip(*ip)?;
    }
    Ok(addrs)
}

/// 不執行 DNS 查詢的快速主機檢查：若主機字面值屬於本機／內網名稱或非公開 IP 位址則回傳 `true`。
///
/// 供 `deskkit-runtime` 在沙盒層攔截顯性 SSRF 目標時共用同一套規則（消除重複實作）。
#[must_use]
pub fn is_blocked_host_literal(host: &str) -> bool {
    let bare = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    if bare.is_empty() {
        return true;
    }
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return is_forbidden_ip(ip);
    }
    is_internal_name(bare)
}

/// 主機名稱本身就代表本機或區域網路（不必查詢 DNS）。
fn is_internal_name(name: &str) -> bool {
    const INTERNAL_SUFFIXES: [&str; 4] = [".localhost", ".local", ".internal", ".home.arpa"];
    let lower = name.trim_end_matches('.').to_ascii_lowercase();
    lower == "localhost"
        || INTERNAL_SUFFIXES.iter().any(|suffix| {
            lower
                .strip_suffix(suffix)
                .is_some_and(|rest| !rest.is_empty())
        })
        || !lower.contains('.')
}

fn check_ip(ip: IpAddr) -> Result<(), OutboundDenied> {
    if is_forbidden_ip(ip) {
        Err(OutboundDenied::PrivateAddress)
    } else {
        Ok(())
    }
}

/// 位址是否不允許作為對外連線目標（非公開位址）。
#[must_use]
pub fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_v4(v4),
        IpAddr::V6(v6) => is_forbidden_v6(v6),
    }
}

fn is_forbidden_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_documentation()
        || a == 0 // 0.0.0.0/8「這個網路」
        || (a == 100 && (64..=127).contains(&b)) // CGNAT 100.64.0.0/10
        || (a == 192 && b == 0 && c == 0) // IETF 協定指派 192.0.0.0/24
        || (a == 198 && (b == 18 || b == 19)) // 效能測試 198.18.0.0/15
        || a >= 240 // 保留 240.0.0.0/4
}

fn is_forbidden_v6(ip: Ipv6Addr) -> bool {
    let seg = ip.segments();
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return true;
    }
    // ULA fc00::/7、link-local fe80::/10、已棄用的 site-local fec0::/10
    if (seg[0] & 0xfe00) == 0xfc00 || (seg[0] & 0xffc0) == 0xfe80 || (seg[0] & 0xffc0) == 0xfec0 {
        return true;
    }
    // IPv4 對映 ::ffff:0:0/96 與 IPv4 相容 ::/96：一律拒絕（正常的公開服務不會以這種形式回答 AAAA）
    if seg[..5].iter().all(|&s| s == 0) && (seg[5] == 0xffff || seg[5] == 0) {
        return true;
    }
    // 文件用 2001:db8::/32
    if seg[0] == 0x2001 && seg[1] == 0x0db8 {
        return true;
    }
    // NAT64 64:ff9b::/96 與 64:ff9b:1::/48（RFC 8215）：檢查內嵌的 IPv4
    if seg[0] == 0x0064
        && seg[1] == 0xff9b
        && ((seg[2..6].iter().all(|&s| s == 0))
            || (seg[2] == 0x0001 && seg[3..6].iter().all(|&s| s == 0)))
    {
        return is_forbidden_v4(embedded_v4(seg[6], seg[7]));
    }
    // 6to4 2002::/16：檢查內嵌的 IPv4
    if seg[0] == 0x2002 {
        return is_forbidden_v4(embedded_v4(seg[1], seg[2]));
    }
    false
}

fn embedded_v4(hi: u16, lo: u16) -> Ipv4Addr {
    let [a, b] = hi.to_be_bytes();
    let [c, d] = lo.to_be_bytes();
    Ipv4Addr::new(a, b, c, d)
}

/// 由 HTTP `Location` 標頭與目前網址算出下一跳網址並重新檢查（轉址逐跳檢查用）。
///
/// # Errors
/// 下一跳不是合法的公開 https 網址時回傳原因。
pub fn resolve_redirect(current: &str, location: &str) -> Result<String, OutboundDenied> {
    let base = Url::parse(current).map_err(|_| OutboundDenied::Malformed)?;
    let next = base
        .join(location.trim())
        .map_err(|_| OutboundDenied::Malformed)?;
    parse_outbound_url(next.as_str())?;
    Ok(next.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_private_urls_are_rejected_before_any_lookup() {
        for url in [
            "https://localhost/feed.ics",
            "https://LOCALHOST./feed.ics",
            "https://printer.local/x",
            "https://intranet/x",
            "https://127.0.0.1/feed.ics",
            "https://127.1.2.3/x",
            "https://[::1]/feed.ics",
            "https://10.0.0.1/feed.ics",
            "https://172.16.5.4/x",
            "https://192.168.1.1/x",
            "https://169.254.169.254/latest/meta-data",
            "https://100.64.0.1/x",
            "https://0.0.0.0/x",
            "https://[fd00::1]/x",
            "https://[fe80::1]/x",
            "https://[::ffff:8.8.8.8]/x",
            "https://[::ffff:127.0.0.1]/x",
            "https://224.0.0.1/x",
            "https://[ff02::1]/x",
            "https://2130706433/x", // 127.0.0.1 的十進位寫法：URL 解析器正規化後仍被擋
            "https://0x7f.1/x",
        ] {
            assert_eq!(
                parse_outbound_url(url),
                Err(OutboundDenied::PrivateAddress),
                "{url}"
            );
        }
    }

    #[test]
    fn only_plain_https_on_port_443_is_accepted() {
        assert_eq!(
            parse_outbound_url("http://example.com/a"),
            Err(OutboundDenied::NotHttps)
        );
        assert_eq!(
            parse_outbound_url("file:///C:/x"),
            Err(OutboundDenied::NotHttps)
        );
        assert_eq!(
            parse_outbound_url("https://user:pw@example.com/a"),
            Err(OutboundDenied::Unsupported)
        );
        assert_eq!(
            parse_outbound_url("https://example.com:8443/a"),
            Err(OutboundDenied::Unsupported)
        );
        assert_eq!(
            parse_outbound_url("not a url"),
            Err(OutboundDenied::Malformed)
        );
        assert_eq!(
            parse_outbound_url("webcal://calendar.example.com/a/b.ics?x=1"),
            Ok(OutboundTarget {
                host: "calendar.example.com".into(),
                path_and_query: "/a/b.ics?x=1".into(),
            })
        );
        assert_eq!(
            parse_outbound_url("https://8.8.8.8"),
            Ok(OutboundTarget {
                host: "8.8.8.8".into(),
                path_and_query: "/".into(),
            })
        );
    }

    #[test]
    fn host_checks_cover_literals_without_dns() {
        for host in [
            "127.0.0.1",
            "[::1]",
            "::1",
            "10.0.0.1",
            "169.254.169.254",
            "localhost",
        ] {
            assert_eq!(
                check_host_is_public(host),
                Err(OutboundDenied::PrivateAddress),
                "{host}"
            );
        }
        assert!(check_host_is_public("1.1.1.1").is_ok());
        assert!(check_host_is_public("[2606:4700::1111]").is_ok());
    }

    #[test]
    fn embedded_ipv4_in_ipv6_is_checked() {
        let nat64_private: IpAddr = "64:ff9b::a00:1".parse().expect("ip");
        let nat64_public: IpAddr = "64:ff9b::808:808".parse().expect("ip");
        let six_to_four_private: IpAddr = "2002:c0a8:101::1".parse().expect("ip");
        assert!(is_forbidden_ip(nat64_private));
        assert!(!is_forbidden_ip(nat64_public));
        assert!(is_forbidden_ip(six_to_four_private));
        assert!(!is_forbidden_ip(
            "2001:4860:4860::8888".parse().expect("ip")
        ));
        assert!(!is_forbidden_ip("8.8.8.8".parse().expect("ip")));
        assert!(is_forbidden_ip("198.18.0.1".parse().expect("ip")));
        assert!(is_forbidden_ip("192.0.0.8".parse().expect("ip")));
    }

    #[test]
    fn redirects_are_rechecked_per_hop() {
        assert_eq!(
            resolve_redirect("https://example.com/a", "/b?c=1"),
            Ok("https://example.com/b?c=1".to_string())
        );
        assert_eq!(
            resolve_redirect("https://example.com/a", "https://127.0.0.1/x"),
            Err(OutboundDenied::PrivateAddress)
        );
        assert_eq!(
            resolve_redirect("https://example.com/a", "http://example.com/x"),
            Err(OutboundDenied::NotHttps)
        );
    }
}
