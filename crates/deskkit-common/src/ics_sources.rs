//! 行事曆訂閱網址（ICS）清單：一個文字設定以空白分隔多個網址。
//!
//! 網址本身是秘密（拿到的人就能看到那份行事曆）：畫面只顯示行事曆名稱與主機名稱，錯誤訊息與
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

/// 行事曆名稱在畫面上的最多字數。
const MAX_NAME_CHARS: usize = 28;

/// 一個訂閱網址在畫面上的文字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedLabel {
    /// 行事曆自己的名稱；不知道時為主機名稱。重複時加上序號
    pub title: String,
    /// 主機名稱（`title` 已經是主機時為 `None`）
    pub host: Option<String>,
}

/// 每個網址在畫面上的文字：`names` 為已知的行事曆名稱（[`fingerprint`]、[`display_name`]）。
#[must_use]
pub fn labels(raw: &str, names: &[(u64, String)]) -> Vec<FeedLabel> {
    let mut out: Vec<FeedLabel> = split(raw)
        .into_iter()
        .map(|url| {
            let host = parse_outbound_url(url)
                .map_or_else(|_| "無法辨識的網址".to_string(), |target| target.host);
            let id = fingerprint(url);
            match names.iter().find(|(known, _)| *known == id) {
                Some((_, name)) => FeedLabel {
                    title: name.clone(),
                    host: Some(host),
                },
                None => FeedLabel {
                    title: host,
                    host: None,
                },
            }
        })
        .collect();
    let titles: Vec<String> = out.iter().map(|label| label.title.clone()).collect();
    for (i, label) in out.iter_mut().enumerate() {
        let nth = titles
            .iter()
            .take(i + 1)
            .filter(|t| **t == label.title)
            .count();
        if nth > 1 {
            label.title = format!("{}（{nth}）", label.title);
        }
    }
    out
}

/// 把 `url` 提供的行事曆名稱整理成可以顯示的文字；不適合顯示時為 `None`。
///
/// 名稱由對方伺服器決定：移除控制字元與看不見的字元（含文字方向控制）、壓縮空白並限制長度；
/// 像電子郵件地址、網址或這個訂閱網址一部分的名稱不顯示（Google 主要行事曆的名稱就是帳號地址）。
#[must_use]
pub fn display_name(url: &str, name: &str) -> Option<String> {
    let visible: String = name
        .chars()
        .filter(|c| !is_invisible(*c))
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let words: Vec<&str> = visible.split_whitespace().collect();
    let secret = |word: &str| {
        let part_of_url = word.chars().count() >= 12 && url.contains(word);
        let address = word.contains(['@', '＠']) && word.chars().count() > 1;
        let link = word.contains("://")
            || word
                .split_once('/')
                .is_some_and(|(host, _)| host.contains('.'));
        part_of_url || address || link
    };
    if words.is_empty() || words.iter().any(|word| secret(word)) {
        return None;
    }
    let name = words.join(" ");
    if name.chars().count() <= MAX_NAME_CHARS {
        return Some(name);
    }
    let short: String = name.chars().take(MAX_NAME_CHARS - 1).collect();
    Some(format!("{}…", short.trim_end()))
}

/// 看不見、或會改變其他文字排列方向的字元。
const fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e007f}'
    )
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
    fn labels_use_the_calendar_name_then_the_host_and_number_repeats() {
        let two = "https://calendar.example.com/two.ics";
        let three = "https://calendar.example.com/three.ics";
        let raw = format!("{A}\n{two},webcal://p1.icloud.com/x {three} bad");
        let show = |names: &[(u64, String)]| -> Vec<(String, Option<String>)> {
            labels(&raw, names)
                .into_iter()
                .map(|l| (l.title, l.host))
                .collect()
        };
        let plain = show(&[]);
        assert!(plain.iter().all(|(_, host)| host.is_none()));
        assert_eq!(
            plain.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(),
            [
                "calendar.example.com",
                "calendar.example.com（2）",
                "p1.icloud.com",
                "calendar.example.com（3）",
                "無法辨識的網址"
            ]
        );
        let named = show(&[
            (fingerprint(A), "工作".to_string()),
            (fingerprint(three), "工作".to_string()),
        ]);
        let host = Some("calendar.example.com".to_string());
        assert_eq!(named[0], ("工作".to_string(), host.clone()));
        assert_eq!(named[1], ("calendar.example.com".to_string(), None));
        assert_eq!(named[3], ("工作（2）".to_string(), host));
        assert!(!format!("{plain:?}{named:?}").contains("private"));
        assert_ne!(fingerprint(A), fingerprint("https://calendar.example.com/"));
    }

    #[test]
    fn calendar_names_are_cleaned_and_never_reveal_addresses() {
        let name = |text: &str| display_name(A, text);
        assert_eq!(name("  家庭\r\n\t行事曆 ").as_deref(), Some("家庭 行事曆"));
        assert_eq!(
            name("\u{202e}Work\u{200b}\u{7}!").as_deref(),
            Some("Work !")
        );
        assert_eq!(name("A/B 測試 v1.0").as_deref(), Some("A/B 測試 v1.0"));
        let long = name(&"長".repeat(200)).expect("long");
        assert_eq!(long.chars().count(), MAX_NAME_CHARS);
        assert!(long.ends_with('…'));
        for hidden in [
            "",
            " \u{200b}\n",
            "me@example.com",
            "Calendar of me@example.com",
            A,
            "calendar.example.com/private-abc/basic.ics",
            "webcal://x",
        ] {
            assert_eq!(name(hidden), None, "{hidden}");
        }
        let url = "https://example.com/0123456789abcdef/basic.ics";
        assert_eq!(display_name(url, "0123456789abcdef"), None);
    }

    #[test]
    fn removes_by_position() {
        assert_eq!(remove("a  b\nc", 1), "a c");
        assert_eq!(remove("a b", 7), "a b");
        assert_eq!(remove("a", 0), "");
    }
}
