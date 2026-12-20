//! 外部連結（`open-uri` 的 `https://` 連結）與 `http-fetch` 目標網址的嚴格解析與目的地限制。
//!
//! 一律以 WHATWG URL 解析器（`url` crate，與瀏覽器相同的規則）取得主機名稱，不以字串切割判斷：
//! `https://allowed.com:x@evil.com/` 的主機是 `evil.com`，`https://allowed.com\@evil.com` 的主機是
//! `allowed.com`。比對與實際交給瀏覽器開啟的都是**解析後重新序列化**的網址，兩者永遠一致。
//!
//! 額外拒絕（比瀏覽器嚴格）：非 `https`、含帳號密碼（`user:pass@`）、原始字串含空白／控制字元／
//! 反斜線、IP 位址主機、超過長度上限。主機名稱一律為小寫、國際化網域為 `xn--` 形式，並去掉結尾的點。

#![forbid(unsafe_code)]

use deskkit_common::WidgetManifest;
use deskkit_common::host_actions::{MAX_EXTERNAL_URI_CHARS, link_host_matches};
use url::{Host, Url};

/// 通過檢查的外部連結。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalLink {
    /// 解析後重新序列化的網址（實際交給系統瀏覽器開啟的就是這個字串）
    pub url: String,
    /// 正規化後的主機名稱（小寫、`xn--` 形式、無結尾點）
    pub host: String,
}

/// 嚴格解析一個 `https://` 網址。
///
/// # Errors
/// 不是合法的 `https` 網域網址，或含有帳號密碼、空白、控制字元、反斜線、IP 位址主機時回傳原因。
pub(crate) fn parse_https_url(raw: &str) -> Result<ExternalLink, String> {
    if raw.chars().count() > MAX_EXTERNAL_URI_CHARS {
        return Err(format!(
            "link is longer than {MAX_EXTERNAL_URI_CHARS} characters"
        ));
    }
    if raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("link contains whitespace or control characters".to_string());
    }
    if raw.contains('\\') {
        return Err("link contains a backslash".to_string());
    }
    let parsed = Url::parse(raw).map_err(|e| format!("link is not a valid URL: {e}"))?;
    if parsed.scheme() != "https" {
        return Err("only https:// links are allowed".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("links with a user name or password are not allowed".to_string());
    }
    let host = match parsed.host() {
        Some(Host::Domain(domain)) => domain.strip_suffix('.').unwrap_or(domain).to_string(),
        Some(Host::Ipv4(_) | Host::Ipv6(_)) => {
            return Err("links to IP addresses are not allowed".to_string());
        }
        None => return Err("link has no host".to_string()),
    };
    if host.is_empty() || host.starts_with('.') || host.contains("..") {
        return Err("link host is not a valid domain".to_string());
    }
    Ok(ExternalLink {
        url: parsed.as_str().to_string(),
        host,
    })
}

/// 檢查小工具能否開啟這個外部連結，通過時回傳要交給瀏覽器的正規化連結。
///
/// - 需要 `open_uri = true`；
/// - 宣告了 `open_uri_domains` 時主機必須符合其中一項（精確或 `*.` 子網域）；
/// - 沒有宣告時可開啟任何 `https` 網站（安裝同意面板已標示為較高風險）。
///
/// # Errors
/// 未授權、網址不合法或目的地不在清單內時回傳原因。
pub fn authorize_external_link(
    manifest: &WidgetManifest,
    raw: &str,
) -> Result<ExternalLink, String> {
    if !manifest.permissions.open_uri {
        return Err("open_uri permission denied".to_string());
    }
    let link = parse_https_url(raw)?;
    let domains = &manifest.permissions.open_uri_domains;
    if !domains.is_empty() && !domains.iter().any(|p| link_host_matches(&link.host, p)) {
        return Err(format!(
            "link host '{}' is not in open_uri_domains",
            link.host
        ));
    }
    Ok(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(perms: &str) -> WidgetManifest {
        WidgetManifest::from_toml_str(&format!(
            "[widget]\nid = \"com.example.links\"\nname = \"Links\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[permissions]\n{perms}\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n"
        ))
        .expect("manifest")
    }

    #[test]
    fn hosts_come_from_a_real_url_parser() {
        let ok = |raw: &str| parse_https_url(raw).map(|l| l.host);
        assert_eq!(
            ok("https://Example.COM/a?b#c").as_deref(),
            Ok("example.com")
        );
        // 結尾的點
        assert_eq!(ok("https://example.com./x").as_deref(), Ok("example.com"));
        // 連接埠不影響主機
        assert_eq!(
            ok("https://example.com:8443/x").as_deref(),
            Ok("example.com")
        );
        // 百分比編碼的主機會被解碼（與瀏覽器相同）
        assert_eq!(ok("https://ex%61mple.com/").as_deref(), Ok("example.com"));
        // 國際化網域轉成 xn-- 形式
        assert_eq!(ok("https://例子.tw/").as_deref(), Ok("xn--fsqu00a.tw"));
        // 主機在 @ 之後（審查者指出的情形）：帶帳號密碼的連結一律拒絕
        assert!(parse_https_url("https://allowed.com:x@evil.com/").is_err());
        assert!(parse_https_url("https://allowed.com@evil.com/").is_err());
        assert!(parse_https_url("https://user:pass@example.com/").is_err());
        // 路徑或查詢字串裡的 @ 不是帳號，主機不變
        assert_eq!(
            ok("https://example.com/@evil.com").as_deref(),
            Ok("example.com")
        );
        assert_eq!(
            ok("https://example.com?x=@evil.com").as_deref(),
            Ok("example.com")
        );
        // 反斜線、空白、控制字元
        assert!(parse_https_url("https://allowed.com\\@evil.com").is_err());
        assert!(parse_https_url("https://example.com/a b").is_err());
        assert!(parse_https_url(" https://example.com").is_err());
        assert!(parse_https_url("https://exa\nmple.com").is_err());
        assert!(parse_https_url("https://exa\tmple.com").is_err());
        // 協定與主機
        assert!(parse_https_url("http://example.com").is_err());
        assert!(parse_https_url("HTTPS://example.com").is_ok());
        assert!(parse_https_url("javascript:alert(1)").is_err());
        assert!(parse_https_url("file:///C:/x").is_err());
        assert!(parse_https_url("https://").is_err());
        assert!(parse_https_url("https://127.0.0.1/").is_err());
        assert!(parse_https_url("https://[::1]/").is_err());
        assert!(parse_https_url("https://0x7f.1/").is_err());
        assert!(parse_https_url(&format!("https://example.com/{}", "a".repeat(3000))).is_err());
        // 交給瀏覽器的是重新序列化後的網址
        assert_eq!(
            parse_https_url("https://Example.com:443/a/../b").map(|l| l.url),
            Ok("https://example.com/b".to_string())
        );
    }

    #[test]
    fn links_outside_open_uri_domains_are_rejected() {
        let listed = manifest(
            "open_uri = true\nopen_uri_domains = [\"example.com\", \"*.docs.example.org\"]",
        );
        assert!(authorize_external_link(&listed, "https://example.com/help").is_ok());
        assert!(authorize_external_link(&listed, "https://EXAMPLE.com./help").is_ok());
        assert!(authorize_external_link(&listed, "https://a.docs.example.org/").is_ok());
        for bad in [
            "https://www.example.com/",
            "https://docs.example.org/",
            "https://attacker.net/?d=secret",
            "https://example.com.attacker.net/",
            "https://example.com:x@attacker.net/",
            "https://attacker.net/https://example.com",
            "https://attacker%2enet/",
        ] {
            let res = authorize_external_link(&listed, bad);
            assert!(res.is_err(), "{bad} -> {res:?}");
        }
        // 未列網域：任何 https 網站（較高風險，同意面板會標示）
        let any = manifest("open_uri = true");
        assert!(authorize_external_link(&any, "https://attacker.net/").is_ok());
        // 沒有 open_uri：一律拒絕
        let none = manifest("");
        assert!(authorize_external_link(&none, "https://example.com/").is_err());
    }

    #[test]
    fn manifests_with_bad_open_uri_domains_do_not_load() {
        let parse = |perms: &str| {
            WidgetManifest::from_toml_str(&format!(
                "[widget]\nid = \"com.example.links\"\nname = \"Links\"\nversion = \"1.0.0\"\nmin_host_version = \"0.1.0\"\nsizes = [\"small_2x2\"]\ndefault_size = \"small_2x2\"\n\n[permissions]\n{perms}\n\n[refresh]\nmode = \"on_wakeup\"\npreferred_interval_ms = 1000\n"
            ))
        };
        assert!(parse("open_uri_domains = [\"example.com\"]").is_err());
        assert!(parse("open_uri = true\nopen_uri_domains = [\"https://example.com\"]").is_err());
        assert!(parse("open_uri = true\nopen_uri_domains = [\"*\"]").is_err());
        assert!(parse("open_uri = true\nopen_uri_domains = [\"*.example.com\"]").is_ok());
    }
}
