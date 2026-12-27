//! 只改 JSON 文字裡的 `statusLine`，其餘的順序、縮排、換行與編碼一個字都不動。

use std::ops::Range;

use serde_json::Value;

const KEY: &str = "statusLine";

/// 改不了的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextFault {
    /// 不是有效的 JSON 物件
    Invalid,
    /// 同一個設定寫了兩次
    Repeated,
}

/// 物件的一個成員在文字裡的位置。
struct Member {
    key: String,
    start: usize,
    value: Range<usize>,
}

fn skip_space(bytes: &[u8], mut at: usize) -> usize {
    while bytes
        .get(at)
        .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    {
        at += 1;
    }
    at
}

fn skip_string(bytes: &[u8], mut at: usize) -> usize {
    at += 1;
    while let Some(b) = bytes.get(at) {
        match b {
            b'\\' => at += 2,
            b'"' => return at + 1,
            _ => at += 1,
        }
    }
    at
}

/// 值的結尾。文字已經由 `serde_json` 確認有效。
fn skip_value(bytes: &[u8], mut at: usize) -> usize {
    let mut depth = 0_usize;
    while let Some(b) = bytes.get(at) {
        match b {
            b'"' => {
                at = skip_string(bytes, at);
                if depth == 0 {
                    return at;
                }
                continue;
            }
            b'{' | b'[' => depth += 1,
            b'}' | b']' | b',' | b' ' | b'\t' | b'\r' | b'\n' if depth == 0 => return at,
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return at + 1;
                }
            }
            _ => {}
        }
        at += 1;
    }
    at
}

/// 物件的成員；`open` 是左大括號的位置。
fn members(text: &str, open: usize) -> Option<Vec<Member>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = skip_space(bytes, open + 1);
    while bytes.get(at) == Some(&b'"') {
        let start = at;
        at = skip_string(bytes, at);
        let key = serde_json::from_str(text.get(start..at)?).ok()?;
        at = skip_space(bytes, at);
        at = skip_space(bytes, at + 1);
        let from = at;
        at = skip_value(bytes, at);
        out.push(Member {
            key,
            start,
            value: from..at,
        });
        at = skip_space(bytes, at);
        if bytes.get(at) == Some(&b',') {
            at = skip_space(bytes, at + 1);
        }
    }
    Some(out)
}

/// 讀懂的 `settings.json`。
pub struct Settings<'a> {
    text: &'a str,
    open: usize,
    members: Vec<Member>,
    /// 內容（只用來看幾個開關，不顯示也不記錄）
    pub value: Value,
}

impl<'a> Settings<'a> {
    /// 讀取文字。
    ///
    /// # Errors
    /// 不是有效的 JSON 物件，或 `statusLine` 寫了兩次。
    pub fn parse(text: &'a str) -> Result<Self, TextFault> {
        let body = text.strip_prefix('\u{feff}').unwrap_or(text);
        let value: Value = serde_json::from_str(body).map_err(|_| TextFault::Invalid)?;
        if !value.is_object() {
            return Err(TextFault::Invalid);
        }
        let open = text.find('{').ok_or(TextFault::Invalid)?;
        let members = members(text, open).ok_or(TextFault::Invalid)?;
        if members.iter().filter(|m| m.key == KEY).count() > 1 {
            return Err(TextFault::Repeated);
        }
        Ok(Self {
            text,
            open,
            members,
            value,
        })
    }

    fn position(&self) -> Option<usize> {
        self.members.iter().position(|m| m.key == KEY)
    }

    /// `statusLine` 目前的文字。
    #[must_use]
    pub fn status_line(&self) -> Option<&'a str> {
        let member = self.members.get(self.position()?)?;
        self.text.get(member.value.clone())
    }

    /// 只換掉 `statusLine` 裡的 `command`，其他欄位不動；回傳新的 `statusLine` 文字。
    #[must_use]
    pub fn with_command(&self, command: &str) -> Option<String> {
        let current = self.status_line()?;
        let inner = members(current, 0)?;
        let mut commands = inner.iter().filter(|m| m.key == "command");
        let target = commands.next()?;
        if commands.next().is_some() {
            return None;
        }
        splice(
            current,
            target.value.clone(),
            &serde_json::to_string(command).ok()?,
        )
    }

    /// 把 `statusLine` 換成 `raw`（沒有時加在最後）；`None` 是拿掉它。回傳整份新文字。
    #[must_use]
    pub fn replaced(&self, raw: Option<&str>) -> Option<String> {
        match (self.position(), raw) {
            (Some(at), Some(raw)) => splice(self.text, self.members.get(at)?.value.clone(), raw),
            (None, None) => Some(self.text.to_string()),
            (Some(at), None) => self.removed(at),
            (None, Some(raw)) => self.appended(raw),
        }
    }

    fn removed(&self, at: usize) -> Option<String> {
        let member = self.members.get(at)?;
        let range = if let Some(before) = at.checked_sub(1).and_then(|i| self.members.get(i)) {
            before.value.end..member.value.end
        } else if let Some(next) = self.members.get(at + 1) {
            member.start..next.start
        } else {
            // 唯一的一項：留下 `{}`
            self.open + 1..skip_space(self.text.as_bytes(), member.value.end)
        };
        splice(self.text, range, "")
    }

    fn appended(&self, raw: &str) -> Option<String> {
        let newline = if self.text.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let Some(last) = self.members.last() else {
            let close = skip_space(self.text.as_bytes(), self.open + 1);
            return splice(
                self.text,
                self.open + 1..close,
                &format!("{newline}  \"{KEY}\": {raw}{newline}"),
            );
        };
        let first = self.members.first()?;
        let lead = self.text.get(self.open + 1..first.start)?;
        // 寫在同一行的檔案就接在同一行
        let gap = lead.rfind('\n').map_or(" ".to_string(), |i| {
            format!("{newline}{}", lead.get(i + 1..).unwrap_or_default())
        });
        splice(
            self.text,
            last.value.end..last.value.end,
            &format!(",{gap}\"{KEY}\": {raw}"),
        )
    }
}

fn splice(text: &str, range: Range<usize>, new: &str) -> Option<String> {
    let mut out = text.get(..range.start)?.to_string();
    out.push_str(new);
    out.push_str(text.get(range.end..)?);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &str = r#"{"type": "command", "command": "x"}"#;

    fn edit(text: &str, raw: Option<&str>) -> String {
        Settings::parse(text)
            .ok()
            .and_then(|s| s.replaced(raw))
            .unwrap_or_default()
    }

    #[test]
    fn adding_and_removing_gives_back_the_same_bytes() {
        for text in [
            "{\n  \"a\": 1,\n  \"b\": {\"c\": [1, \"}\\\"\"]}\n}\n",
            "\u{feff}{\r\n\t\"名\": \"值\\\\\"\r\n}",
            r#"{"a":1,"b":[]}"#,
            "{}",
            "{ \"a\" : null }  ",
        ] {
            let added = edit(text, Some(RAW));
            let parsed: Value =
                serde_json::from_str(added.trim_start_matches('\u{feff}')).unwrap_or_default();
            assert_eq!(parsed["statusLine"]["command"], "x", "{added}");
            assert_eq!(edit(&added, None), text, "{added}");
        }
        assert_eq!(
            edit("{\r\n    \"a\": 1\r\n}", Some(RAW)),
            format!("{{\r\n    \"a\": 1,\r\n    \"statusLine\": {RAW}\r\n}}")
        );
    }

    #[test]
    fn only_the_command_changes_inside_an_existing_status_line() {
        let text = "{\n  \"statusLine\": {\n    \"padding\": 2,\n    \"command\": \"echo \\\"舊\\\"\",\n    \"type\": \"command\", \"x\": [1]\n  },\n  \"z\": \"statusLine\"\n}";
        let settings = Settings::parse(text).ok();
        let new = settings
            .as_ref()
            .and_then(|s| s.with_command("新 \"q\" \\ \n}"))
            .unwrap_or_default();
        let out = edit(text, Some(&new));
        assert_eq!(
            out,
            text.replace(r#""echo \"舊\"""#, r#""新 \"q\" \\ \n}""#)
        );
        let old = settings.and_then(|s| s.status_line()).unwrap_or_default();
        assert_eq!(edit(&out, Some(old)), text);
    }

    #[test]
    fn the_first_member_can_be_removed_too() {
        assert_eq!(
            edit("{\n  \"statusLine\": {},\n  \"b\": 1\n}", None),
            "{\n  \"b\": 1\n}"
        );
        assert_eq!(edit("{\n  \"statusLine\": {}\n}\n", None), "{}\n");
    }

    #[test]
    fn broken_files_are_refused() {
        for text in ["", "[]", "{", "{\"a\":1,}", "// x\n{}", "{} {}"] {
            assert_eq!(
                Settings::parse(text).err(),
                Some(TextFault::Invalid),
                "{text}"
            );
        }
        assert_eq!(
            Settings::parse(r#"{"statusLine":{},"statusLine":{}}"#).err(),
            Some(TextFault::Repeated)
        );
    }
}
