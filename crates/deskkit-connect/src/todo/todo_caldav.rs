//! iCloud 提醒事項（CalDAV）用戶端：主體探索、行事曆-collection 列舉、VTODO 解析與完成狀態回寫。
//!
//! iCloud 不提供 `OAuth`，改用「Apple ID＋應用程式密碼」的 Basic 驗證；
//! 密碼由 [`super::Job`] 以 DPAPI 保存後傳入。所有請求都經 [`crate::http`]（https-only、
//! 主機黑名單檢查、大小上限），此處只做 `CalDAV` 協定層的分析與組裝。
#![forbid(unsafe_code)]

use std::fmt::Write as _;

use super::{Src, TodoTask};
use crate::http::{self, HttpRequest, percent_encode};

/// iCloud `CalDAV` 主機。
pub(super) const ICLOUD_HOST: &str = "caldav.icloud.com";
/// 單一 HTTP 回應的大小上限（位元組）；行事曆-collection 可能很大。
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
/// 同步時保留的提醒事項上限。
const MAX_CALTASKS: usize = 100;

/// 一個 VTODO 項目（解析結果）。
pub(super) struct CalTask {
    /// UID 屬性
    pub uid: String,
    /// SUMMARY 屬性
    pub summary: String,
    /// STATUS 是否為 COMPLETED 或 CANCELLED
    pub done: bool,
    /// 到期日（本機的 `YYYYMMDD`）
    pub(super) due: Option<String>,
}

/// 組出 Basic 驗證標頭的值。
pub(super) fn basic_auth(apple_id: &str, password: &str) -> String {
    let mut pair = String::with_capacity(apple_id.len() + password.len() + 1);
    let _ = write!(pair, "{apple_id}:{password}");
    format!("Basic {}", base64_encode(pair.as_bytes()))
}

/// 標準 base64 編碼（含填充；[`crate::calendar::pkce`] 的字母表為無填充 base64url，不適用 HTTP Basic）。
fn base64_encode(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let bits = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(char::from(ALPHABET[((bits >> 18) & 0x3F) as usize]));
        out.push(char::from(ALPHABET[((bits >> 12) & 0x3F) as usize]));
        out.push(if chunk.len() > 1 {
            char::from(ALPHABET[((bits >> 6) & 0x3F) as usize])
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            char::from(ALPHABET[bits as usize & 0x3F])
        } else {
            '='
        });
    }
    out
}

/// percent-decode；非法 `%XX` 序列或非法 UTF-8 時回傳 `None`。
pub(super) fn pct_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[index + 1] as char).to_digit(16)?;
            let lo = (bytes[index + 2] as char).to_digit(16)?;
            out.push(u8::try_from((hi << 4) | lo).unwrap_or(0));
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// 取出 multistatus 回應中所有 `<…:href>` 的值（依出現順序）。
fn extract_hrefs(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(pos) = rest.find(":href>") {
        let after = &rest[pos + 6..];
        match after.find('<') {
            Some(end) => {
                let value = after[..end].trim();
                if !value.is_empty() {
                    out.push(value.to_string());
                }
                rest = &after[end..];
            }
            None => break,
        }
    }
    out
}

/// 把 Depth 1 列舉回應拆成各 `<…:response>` 區塊，挑出行事曆-collection 的 href。
///
/// 優先取 `getcontenttype` 為 `text/calendar` 的區塊；伺服器未回報內容類型時，
/// 退回「非通訊錄、非通知」的 collection（iCloud 會回報，其他伺服器不一定）。
fn calendar_collection_hrefs(xml: &str) -> Vec<String> {
    let mut starts: Vec<usize> = Vec::new();
    for marker in ["<d:response", "<D:response"] {
        starts.extend(xml.match_indices(marker).map(|(index, _)| index));
    }
    starts.sort_unstable();
    starts.dedup();
    let mut matched: Vec<String> = Vec::new();
    let mut fallback: Vec<String> = Vec::new();
    for (position, &start) in starts.iter().enumerate() {
        let end = starts.get(position + 1).copied().unwrap_or(xml.len());
        let block = &xml[start..end];
        let Some(href_pos) = block.find(":href>") else {
            continue;
        };
        let after = &block[href_pos + 6..];
        let Some(tag_end) = after.find('<') else {
            continue;
        };
        let href = after[..tag_end].trim().to_string();
        if href.is_empty() {
            continue;
        }
        if block.to_ascii_lowercase().contains("text/calendar") {
            matched.push(href);
        } else {
            let lower_href = href.to_ascii_lowercase();
            if !lower_href.contains("addressbook")
                && !lower_href.contains("notification")
                && !lower_href.contains("inbox")
            {
                fallback.push(href);
            }
        }
    }
    if matched.is_empty() {
        fallback
    } else {
        matched
    }
}

/// 把可能的絕對網址 href 轉成路徑（取第一個 `/` 起的部分）。
fn href_path(href: &str) -> String {
    for scheme in ["https://", "http://"] {
        if let Some(rest) = href.strip_prefix(scheme) {
            return match rest.find('/') {
                Some(slash) => rest[slash..].to_string(),
                None => "/".to_string(),
            };
        }
    }
    href.to_string()
}

const PRINCIPAL_QUERY: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"utf-8\" ?>",
    "<d:propfind xmlns:d=\"DAV:\"><d:prop><d:current-user-principal/></d:prop></d:propfind>"
);
const HOME_SET_QUERY: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"utf-8\" ?>",
    "<d:propfind xmlns:d=\"DAV:\"><d:prop><d:calendar-home-set/></d:prop></d:propfind>"
);
const COLLECTION_QUERY: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"utf-8\" ?>",
    "<d:propfind xmlns:d=\"DAV:\"><d:prop><d:resourcetype/><d:getcontenttype/><d:displayname/></d:prop></d:propfind>"
);

fn propfind(
    host: &str,
    path: &str,
    auth: &str,
    depth: &str,
    body: &[u8],
) -> Result<String, String> {
    let headers = [
        ("Authorization", auth),
        ("Depth", depth),
        ("Content-Type", "application/xml; charset=utf-8"),
    ];
    let request = HttpRequest {
        method: "PROPFIND",
        host,
        path,
        headers: &headers,
        body: Some(body),
        max_body_bytes: MAX_BODY_BYTES,
        cancel: None,
    };
    let response = http::send(&request).map_err(|_| "連線失敗".to_string())?;
    if (200..300).contains(&response.status) {
        Ok(response.body)
    } else {
        Err(format!("HTTP {}", response.status))
    }
}

/// GET 一個行事曆-collection（回傳 VCALENDAR 文字）。
pub(super) fn get_collection(host: &str, path: &str, auth: &str) -> Result<String, String> {
    let headers = [("Authorization", auth), ("Accept", "text/calendar")];
    let mut request = HttpRequest::get(host, path);
    request.headers = &headers;
    request.max_body_bytes = MAX_BODY_BYTES;
    let response = http::send(&request).map_err(|_| "連線失敗".to_string())?;
    if (200..300).contains(&response.status) {
        Ok(response.body)
    } else {
        Err(format!("HTTP {}", response.status))
    }
}

/// PUT 修改後的 VCALENDAR 回行事曆-collection。
pub(super) fn put_collection(
    host: &str,
    path: &str,
    auth: &str,
    body: &[u8],
) -> Result<(), String> {
    let headers = [
        ("Authorization", auth),
        ("Content-Type", "text/calendar; charset=utf-8"),
    ];
    let request = HttpRequest {
        method: "PUT",
        host,
        path,
        headers: &headers,
        body: Some(body),
        max_body_bytes: MAX_BODY_BYTES,
        cancel: None,
    };
    let response = http::send(&request).map_err(|_| "連線失敗".to_string())?;
    if (200..300).contains(&response.status) {
        Ok(())
    } else {
        Err(format!("HTTP {}", response.status))
    }
}

/// 抓取所有行事曆-collection 的 VTODO；單一 collection 失敗時跳過。
pub(super) fn fetch_all(host: &str, auth: &str) -> Result<Vec<TodoTask>, String> {
    let principal_body = propfind(host, "/", auth, "0", PRINCIPAL_QUERY.as_bytes())?;
    let principal = extract_hrefs(&principal_body)
        .into_iter()
        .next()
        .map(|href| href_path(&href))
        .ok_or_else(|| "找不到 CalDAV 主體".to_string())?;
    let home_body = propfind(host, &principal, auth, "0", HOME_SET_QUERY.as_bytes())?;
    let home = extract_hrefs(&home_body)
        .into_iter()
        .next()
        .map(|href| href_path(&href))
        .ok_or_else(|| "找不到日曆主目錄".to_string())?;
    let list_body = propfind(host, &home, auth, "1", COLLECTION_QUERY.as_bytes())?;
    let mut tasks = Vec::new();
    for href in calendar_collection_hrefs(&list_body) {
        if tasks.len() >= MAX_CALTASKS {
            break;
        }
        let path = href_path(&href);
        let Ok(body) = get_collection(host, &path, auth) else {
            continue;
        };
        for task in parse_vtodos(&body) {
            tasks.push(TodoTask {
                src: Src::Apple,
                handle: format!("{}|{}", percent_encode(&path), percent_encode(&task.uid)),
                done: task.done,
                title: task.summary,
                due: task.due,
                repeats: false,
            });
            if tasks.len() >= MAX_CALTASKS {
                break;
            }
        }
    }
    Ok(tasks)
}

/// 展開 RFC 5545 折行：以空白或定位符開頭的列併入前一列。
fn unfold(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in body.lines() {
        let line = raw.trim_end_matches('\r');
        if (line.starts_with(' ') || line.starts_with('\t')) && !out.is_empty() {
            if let Some(last) = out.last_mut() {
                last.push_str(&line[1..]);
                continue;
            }
        }
        out.push(line.to_string());
    }
    out
}

/// 反解 ICS 跳脫序列（`\\n`、`\\,`、`\;`、`\\`）。
fn unescape_ics(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(c @ (',' | ';')) => out.push(c),
            Some('\\') | None => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
        }
    }
    out
}

/// `DUE` 的日期：`Z` 結尾的換算成本機日期，其餘（只有日期、浮動或指定時區）直接取日期。
fn due_date(value: &str, offset: impl Fn(u64) -> Option<i32>) -> Option<String> {
    let date = value.get(..8)?;
    if !date.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !value.ends_with(['Z', 'z']) {
        return Some(date.to_string());
    }
    let (y, m, d) = (date.get(..4)?, date.get(4..6)?, date.get(6..8)?);
    let (hh, mm, ss) = (value.get(9..11)?, value.get(11..13)?, value.get(13..15)?);
    let at = super::parse_rfc3339(&format!("{y}-{m}-{d}T{hh}:{mm}:{ss}Z"))?;
    super::local_date(at, offset)
}

/// 解析 VCALENDAR 內的所有 VTODO；沒有 UID 的區塊忽略。
pub(super) fn parse_vtodos(body: &str) -> Vec<CalTask> {
    let lines = unfold(body);
    let mut out = Vec::new();
    let mut in_block = false;
    let mut uid = String::new();
    let mut summary = String::new();
    let mut done = false;
    let mut due = None;
    let mut has_uid = false;
    for line in &lines {
        let trimmed = line.trim();
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("BEGIN:VTODO") {
            in_block = true;
            uid.clear();
            summary.clear();
            done = false;
            due = None;
            has_uid = false;
            continue;
        }
        if upper.starts_with("END:VTODO") {
            if in_block && has_uid {
                out.push(CalTask {
                    uid: std::mem::take(&mut uid),
                    summary: std::mem::take(&mut summary),
                    done,
                    due: due.take(),
                });
            }
            in_block = false;
            continue;
        }
        if !in_block {
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key.split(';').next().unwrap_or_default();
        let value = value.trim();
        if key.eq_ignore_ascii_case("UID") {
            uid = unescape_ics(value);
            has_uid = true;
        } else if key.eq_ignore_ascii_case("SUMMARY") {
            summary = unescape_ics(value);
        } else if key.eq_ignore_ascii_case("DUE") {
            due = due_date(value, crate::local_time::offset_at);
        } else if key.eq_ignore_ascii_case("STATUS") {
            let status = value.to_ascii_uppercase();
            done = status == "COMPLETED" || status == "CANCELLED";
        }
    }
    out
}

/// 在 VCALENDAR 原文中把指定 UID 的 VTODO 狀態翻轉；找不到 UID 時回傳 `None`。
///
/// 只動一行（既有 STATUS 取代、缺少時插入），其餘位元組原樣保留，避免重新序列化造成
/// 伺服器端屬性遺失。
pub(super) fn flip_status(body: &str, uid: &str, done: bool) -> Option<String> {
    let crlf = body.contains("\r\n");
    let separator = if crlf { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = body
        .lines()
        .map(|line| line.trim_end_matches('\r').to_string())
        .collect();
    // 逐一掃描所有 VTODO 區塊：iCloud 提醒事項行事曆的同一個 collection 通常包含
    // 多個 VTODO，只看第一區塊會讓後面的提醒永遠找不到。
    let mut block_start: Option<usize> = None;
    for index in 0..lines.len() {
        let trimmed = lines[index].trim();
        if trimmed.eq_ignore_ascii_case("BEGIN:VTODO") {
            block_start = Some(index);
            continue;
        }
        let Some(start) = block_start else {
            continue;
        };
        if !trimmed.eq_ignore_ascii_case("END:VTODO") {
            continue;
        }
        block_start = None;
        let mut found_uid = false;
        let mut status_line: Option<usize> = None;
        for (offset, line) in lines[(start + 1)..index].iter().enumerate() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let key = key.split(';').next().unwrap_or_default();
            if key.eq_ignore_ascii_case("UID") && value.trim() == uid {
                found_uid = true;
            }
            if key.eq_ignore_ascii_case("STATUS") {
                status_line = Some(start + 1 + offset);
            }
        }
        if !found_uid {
            continue;
        }
        let replacement = if done {
            "STATUS:COMPLETED"
        } else {
            "STATUS:NEEDS-ACTION"
        };
        match status_line {
            Some(status) => lines[status] = replacement.to_string(),
            None => lines.insert(start + 1, replacement.to_string()),
        }
        let mut out = lines.join(separator);
        if body.ends_with('\n') {
            out.push_str(separator);
        }
        return Some(out);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn due_dates_in_every_form() {
        let taipei = |_| Some(480);
        for (value, day) in [
            ("20261225", Some("20261225")),
            ("20261225T090000", Some("20261225")),
            ("20261224T160000Z", Some("20261225")),
            ("20261224T155959Z", Some("20261224")),
            ("soon", None),
            ("2026Z", None),
        ] {
            assert_eq!(due_date(value, taipei).as_deref(), day, "{value}");
        }
        let body = "BEGIN:VTODO\r\nUID:a\r\nDUE;VALUE=DATE:20261225\r\nEND:VTODO\r\n\
                    BEGIN:VTODO\r\nUID:b\r\nDUE;TZID=Asia/Taipei:20261226T090000\r\nEND:VTODO\r\n\
                    BEGIN:VTODO\r\nUID:c\r\nEND:VTODO\r\n";
        let due: Vec<Option<String>> = parse_vtodos(body).into_iter().map(|t| t.due).collect();
        assert_eq!(
            due,
            [
                Some("20261225".to_string()),
                Some("20261226".to_string()),
                None
            ]
        );
    }

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(
            base64_encode("apple@apple.com:abcd-abcd-abcd-abcd".as_bytes()),
            "YXBwbGVAYXBwbGUuY29tOmFiY2QtYWJjZC1hYmNkLWFiY2Q="
        );
    }

    #[test]
    fn pct_decode_round_trip() {
        assert_eq!(pct_decode("abc-123").as_deref(), Some("abc-123"));
        assert_eq!(pct_decode("%2F123%2F").as_deref(), Some("/123/"));
        assert_eq!(pct_decode("%E5%8F%B0").as_deref(), Some("台"));
        assert_eq!(pct_decode("%zz"), None);
        assert_eq!(pct_decode("%2"), None);
        assert_eq!(pct_decode("%FF"), None); // 單獨 0xFF 不是合法 UTF-8
    }

    #[test]
    fn href_extraction() {
        let xml = concat!(
            "<d:multistatus>",
            "<d:response><d:href>/1234567/</d:href><d:propstat><d:prop>",
            "<d:current-user-principal><d:href>/1234567/</d:href></d:current-user-principal>",
            "</d:prop></d:propstat></d:response>",
            "</d:multistatus>"
        );
        let hrefs = extract_hrefs(xml);
        assert_eq!(hrefs, vec!["/1234567/", "/1234567/"]);
    }

    #[test]
    fn collection_filtering() {
        let xml = concat!(
            "<d:multistatus>",
            "<d:response><d:href>/home/</d:href><d:propstat><d:prop>",
            "<d:resourcetype><d:collection/></d:resourcetype>",
            "</d:prop></d:propstat></d:response>",
            "<d:response><d:href>/home/addr/</d:href><d:propstat><d:prop>",
            "<d:getcontenttype>text/directory</d:getcontenttype>",
            "</d:prop></d:propstat></d:response>",
            "<d:response><d:href>/home/cal1/</d:href><d:propstat><d:prop>",
            "<d:getcontenttype>text/calendar</d:getcontenttype>",
            "</d:prop></d:propstat></d:response>",
            "</d:multistatus>"
        );
        assert_eq!(calendar_collection_hrefs(xml), vec!["/home/cal1/"]);
    }

    #[test]
    fn vtodos_with_folding_and_escapes() {
        let body = concat!(
            "BEGIN:VCALENDAR\r\n",
            "BEGIN:VTODO\r\n",
            "UID:abc-123\r\n",
            "SUMMARY:買牛奶;\r\n 買麵包\\n明天\r\n",
            "STATUS:NEEDS-ACTION\r\n",
            "END:VTODO\r\n",
            "BEGIN:VTODO\r\n",
            "SUMMARY:沒有 UID 的項目\r\n",
            "END:VTODO\r\n",
            "BEGIN:VTODO\r\n",
            "UID:def-456\r\n",
            "STATUS:COMPLETED\r\n",
            "END:VTODO\r\n",
            "END:VCALENDAR\r\n"
        );
        let tasks = parse_vtodos(body);
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0].uid, "abc-123");
        assert_eq!(tasks[0].summary, "買牛奶;買麵包\n明天");
        assert!(!tasks[0].done);
        assert_eq!(tasks[1].uid, "def-456");
        assert!(tasks[1].done);
    }

    #[test]
    fn flip_status_replaces_and_inserts() {
        let body = "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:abc\r\nSTATUS:NEEDS-ACTION\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let flipped = flip_status(body, "abc", true).unwrap();
        assert!(flipped.contains("STATUS:COMPLETED"));
        assert!(!flipped.contains("NEEDS-ACTION"));
        let unflipped = flip_status(&flipped, "abc", false).unwrap();
        assert!(unflipped.contains("STATUS:NEEDS-ACTION"));

        let no_status =
            "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:abc\r\nSUMMARY:x\r\nEND:VTODO\r\nEND:VCALENDAR";
        let inserted = flip_status(no_status, "abc", true).unwrap();
        assert!(inserted.contains("STATUS:COMPLETED"));
        assert_eq!(flip_status(no_status, "other", true), None);
        assert!(flip_status("BEGIN:VTODO\nUID:abc\nEND:VTODO", "abc", true).is_some());
    }

    #[test]
    fn flip_status_finds_non_first_vtodo() {
        // 兩個 VTODO 在同一個 collection：翻轉第二個（無 STATUS，需插入）與第一個（取代）。
        let body = concat!(
            "BEGIN:VCALENDAR\r\n",
            "BEGIN:VTODO\r\n",
            "UID:first\r\n",
            "STATUS:NEEDS-ACTION\r\n",
            "END:VTODO\r\n",
            "BEGIN:VTODO\r\n",
            "UID:second\r\n",
            "SUMMARY:買牛奶\r\n",
            "END:VTODO\r\n",
            "END:VCALENDAR\r\n"
        );
        let flipped = flip_status(body, "second", true).unwrap();
        let lines: Vec<&str> = flipped.lines().collect();
        // STATUS:COMPLETED 插入第二個 VTODO 的 BEGIN:VTODO 之後，第一個區塊不受影響。
        let second_begin = lines
            .iter()
            .rposition(|l| l.trim() == "BEGIN:VTODO")
            .unwrap();
        assert_eq!(lines[second_begin + 1].trim(), "STATUS:COMPLETED");
        assert_eq!(lines[second_begin + 2].trim(), "UID:second");
        assert_eq!(lines[second_begin + 3].trim(), "SUMMARY:買牛奶");
        assert_eq!(flipped.matches("STATUS:NEEDS-ACTION").count(), 1);
        // 反向操作與找不到 UID 的分支。
        let restored = flip_status(&flipped, "second", false).unwrap();
        assert!(restored.contains("STATUS:NEEDS-ACTION"));
        assert_eq!(
            restored
                .lines()
                .filter(|l| l.trim() == "STATUS:COMPLETED")
                .count(),
            0
        );
        assert_eq!(flip_status(body, "missing", true), None);
    }
}
