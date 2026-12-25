//! 待辦小工具與連結層之間的文字編碼：帳號待辦的完整標題與還沒存回帳號的修改。
//!
//! 線路以 `;` 分隔記錄、以 `~` 分隔欄位；標題可能含有這兩個字元，必須原樣送回服務，不能換成空白。

#![forbid(unsafe_code)]

use std::fmt::Write as _;

/// 宿主回寫「還沒存回帳號的修改」的設定鍵。只在執行期間交給小工具：不寫入設定檔，也不匯出。
pub const EDITS_KEY: &str = "todo_edits_state";

/// 宿主回寫三個帳號連結狀態的設定鍵（`v1;g=…;m=…;a=…`）。
pub const ACCOUNTS_KEY: &str = "todo_account_state";

/// 帳號連結狀態裡是否有登入中的帳號；上一次連線失敗的也算。
#[must_use]
pub fn any_linked(accounts: &str) -> bool {
    accounts.split(';').any(|field| {
        field.split_once('=').is_some_and(|(key, value)| {
            matches!(key, "g" | "m" | "a") && matches!(value.trim(), "connected" | "error")
        })
    })
}

/// 編碼一段標題：`%`、`;`、`~` 與控制字元寫成 `%XX`，其他字元（含中文）不變。
#[must_use]
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '%' | ';' | '~') || c.is_ascii_control() {
            let _ = write!(out, "%{:02X}", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out
}

/// 還原 [`escape`]；不完整的 `%` 照原樣保留。
#[must_use]
pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        let code = rest
            .get(at + 1..at + 3)
            .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            .filter(u8::is_ascii);
        if let Some(code) = code {
            out.push(char::from(code));
            rest = &rest[at + 3..];
        } else {
            out.push('%');
            rest = &rest[at + 1..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_survive_the_wire() {
        for text in ["買牛奶", "a;b~c 100%", "%3B", "", "\u{7}~", "50%~"] {
            let wire = escape(text);
            assert!(!wire.contains([';', '~']), "{wire}");
            assert_eq!(unescape(&wire), text);
        }
        assert_eq!(unescape("%zz 5% %"), "%zz 5% %");
    }
}
