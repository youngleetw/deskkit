//! 行事曆訂閱網址（ICS）清單：一個文字設定以空白分隔多個網址。
//!
//! 網址本身是秘密（拿到的人就能看到那份行事曆）：這裡只提供主機名稱給畫面顯示，錯誤訊息與
//! 識別碼都不含網址內容。管理中心（新增、移除、顯示）與連結層（下載、回報失敗）共用同一套規則。
#![forbid(unsafe_code)]

use std::hash::{DefaultHasher, Hash, Hasher};

use crate::net_guard::{OutboundDenied, parse_outbound_url};

/// 最多同時訂閱的網址數。
pub const MAX_ICS_URLS: usize = 4;

/// 拆出設定值中的網址（以空白或逗號分隔，依填寫順序）；不限制數量。
#[must_use]
pub fn split(raw: &str) -> Vec<&str> {
    raw.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|part| !part.is_empty())
        .collect()
}

/// 每個網址在畫面上的名稱：只有主機名稱；同一主機有多個時加上序號。
#[must_use]
pub fn labels(raw: &str) -> Vec<String> {
    let hosts: Vec<String> = split(raw)
        .into_iter()
        .map(|url| {
            parse_outbound_url(url)
                .map_or_else(|_| "無法辨識的網址".to_string(), |target| target.host)
        })
        .collect();
    hosts
        .iter()
        .enumerate()
        .map(|(i, host)| {
            let nth = hosts[..=i].iter().filter(|h| *h == host).count();
            if nth > 1 {
                format!("{host}（{nth}）")
            } else {
                host.clone()
            }
        })
        .collect()
}

/// 網址的識別碼（同一次執行期間內比對用；無法還原成網址）。
#[must_use]
pub fn fingerprint(url: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    hasher.finish()
}

/// 把 `input` 加進 `raw`，回傳新的設定值。
///
/// # Errors
/// 空白、格式不對、指向本機或內部網路、已經加入過，或已達 [`MAX_ICS_URLS`] 時，回傳可直接顯示的訊息。
pub fn add(raw: &str, input: &str) -> Result<String, &'static str> {
    let url = input.trim();
    if url.is_empty() {
        return Err("請先貼上行事曆的訂閱網址");
    }
    if url.contains(char::is_whitespace) {
        return Err("一次只能加入一個網址");
    }
    // 逗號是設定值的分隔字元：以等價的百分比編碼保存，網址才不會被切成兩段
    let url = url.replace(',', "%2C");
    let target = parse_outbound_url(&url).map_err(|denied| match denied {
        OutboundDenied::PrivateAddress => "不能使用這台電腦或內部網路的網址",
        OutboundDenied::Unsupported => "網址不能包含帳號密碼或連接埠",
        _ => "網址不正確，請貼上 https:// 或 webcal:// 開頭的網址",
    })?;
    let mut urls = split(raw);
    if urls
        .iter()
        .any(|old| parse_outbound_url(old).is_ok_and(|old| old == target))
    {
        return Err("這個行事曆已經加入了");
    }
    if urls.len() >= MAX_ICS_URLS {
        return Err("最多 4 個訂閱網址，請先移除一個");
    }
    urls.push(&url);
    Ok(urls.join(" "))
}

/// 移除第 `index` 個網址，回傳新的設定值（超出範圍時內容不變）。
#[must_use]
pub fn remove(raw: &str, index: usize) -> String {
    let mut urls = split(raw);
    if index < urls.len() {
        urls.remove(index);
    }
    urls.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "https://calendar.example.com/private-abc/basic.ics";

    #[test]
    fn adds_validates_dedupes_and_limits() {
        let one = add("", &format!("  {A} \r\n")).expect("first");
        assert_eq!(one, A);
        // 同一個網址換成 webcal:// 仍算重複
        let webcal = A.replace("https://", "webcal://");
        assert_eq!(add(&one, &webcal), Err("這個行事曆已經加入了"));
        for (input, part) in [
            ("", "請先貼上"),
            ("   ", "請先貼上"),
            ("not a url", "一次只能"),
            ("hello", "網址不正確"),
            ("https://hello", "內部網路"),
            ("http://example.com/a.ics", "網址不正確"),
            ("file:///c:/a.ics", "網址不正確"),
            ("https://localhost/a.ics", "內部網路"),
            ("https://192.168.1.2/a.ics", "內部網路"),
            ("https://u:p@example.com/a.ics", "帳號密碼"),
        ] {
            let err = add(&one, input).expect_err(input);
            assert!(err.contains(part), "{input}: {err}");
        }
        let mut raw = one;
        for n in 1..MAX_ICS_URLS {
            raw = add(&raw, &format!("https://c{n}.example.com/x.ics")).expect("add");
        }
        assert_eq!(split(&raw).len(), MAX_ICS_URLS);
        let full = add(&raw, "https://c9.example.com/x.ics").expect_err("full");
        assert!(full.contains("最多 4 個"));
    }

    #[test]
    fn commas_inside_a_url_do_not_split_it() {
        let raw = add("", "https://example.com/a,b.ics").expect("add");
        assert_eq!(split(&raw), ["https://example.com/a%2Cb.ics"]);
    }

    #[test]
    fn labels_show_only_the_host_and_number_duplicates() {
        let raw = format!("{A}\nhttps://calendar.example.com/two.ics,webcal://p1.icloud.com/x bad");
        let shown = labels(&raw);
        assert_eq!(
            shown,
            [
                "calendar.example.com",
                "calendar.example.com（2）",
                "p1.icloud.com",
                "無法辨識的網址"
            ]
        );
        assert!(!shown.concat().contains("private"));
        assert_ne!(fingerprint(A), fingerprint("https://calendar.example.com/"));
    }

    #[test]
    fn removes_by_position() {
        assert_eq!(remove("a  b\nc", 1), "a c");
        assert_eq!(remove("a b", 7), "a b");
        assert_eq!(remove("a", 0), "");
    }
}
