//! 小而寬容的 JSON 讀取器：只用來讀宿主送來的狀態。
//!
//! 沙盒每次呼叫的運算量有上限，所以字串盡量直接借用原文；巢狀深度與節點數也有上限，
//! 遇到不合語法的內容整份不採用，由呼叫端保留上一份狀態。

use std::borrow::Cow;

/// 巢狀深度上限（狀態本身只用到 7 層）。
const MAX_DEPTH: u8 = 12;
/// 節點數上限。
const MAX_NODES: u32 = 8_000;

/// 一個 JSON 值。
#[derive(Debug, Clone, PartialEq)]
pub enum Json<'a> {
    /// `null`
    Null,
    /// `true`／`false`
    Bool(bool),
    /// 有限的數字
    Number(f64),
    /// 字串
    Text(Cow<'a, str>),
    /// 陣列
    List(Vec<Json<'a>>),
    /// 物件；重複的鍵以第一個為準
    Object(Vec<(Cow<'a, str>, Json<'a>)>),
}

impl<'a> Json<'a> {
    /// 讀取整份文字；語法錯誤、太深或太大時為 `None`。
    pub fn parse(text: &'a str) -> Option<Self> {
        let mut reader = Reader {
            text,
            at: 0,
            nodes: 0,
        };
        let value = reader.value(0)?;
        reader.space();
        (reader.at == text.len()).then_some(value)
    }

    /// 物件的一個欄位。
    pub fn get(&self, key: &str) -> Option<&Json<'a>> {
        match self {
            Self::Object(fields) => fields.iter().find(|(name, _)| name == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// 字串欄位；沒有或型別不對時為空字串。
    pub fn text(&self, key: &str) -> &str {
        match self.get(key) {
            Some(Self::Text(text)) => text,
            _ => "",
        }
    }

    /// 是非欄位；沒有或型別不對時為 `None`。
    pub fn flag(&self, key: &str) -> Option<bool> {
        match self.get(key) {
            Some(Self::Bool(value)) => Some(*value),
            _ => None,
        }
    }

    /// 數字欄位；沒有或型別不對時為 `None`。
    pub fn number(&self, key: &str) -> Option<f64> {
        match self.get(key) {
            Some(Self::Number(value)) => Some(*value),
            _ => None,
        }
    }

    /// 陣列欄位；沒有或型別不對時為空的。
    pub fn list(&self, key: &str) -> &[Json<'a>] {
        match self.get(key) {
            Some(Self::List(items)) => items,
            _ => &[],
        }
    }
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
    nodes: u32,
}

impl<'a> Reader<'a> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.at += 1;
        }
    }

    /// 下一個非空白字元是 `wanted` 時往前一格。
    fn eat(&mut self, wanted: u8) -> bool {
        self.space();
        let found = self.peek() == Some(wanted);
        self.at += usize::from(found);
        found
    }

    fn word(&mut self, word: &str, value: Json<'a>) -> Option<Json<'a>> {
        self.text.get(self.at..)?.starts_with(word).then(|| {
            self.at += word.len();
            value
        })
    }

    fn value(&mut self, depth: u8) -> Option<Json<'a>> {
        self.nodes += 1;
        if depth > MAX_DEPTH || self.nodes > MAX_NODES {
            return None;
        }
        self.space();
        match self.peek()? {
            b'{' => {
                self.at += 1;
                let mut fields = Vec::new();
                if self.eat(b'}') {
                    return Some(Json::Object(fields));
                }
                loop {
                    self.space();
                    let key = self.string()?;
                    if !self.eat(b':') {
                        return None;
                    }
                    fields.push((key, self.value(depth + 1)?));
                    if self.eat(b'}') {
                        return Some(Json::Object(fields));
                    }
                    if !self.eat(b',') {
                        return None;
                    }
                }
            }
            b'[' => {
                self.at += 1;
                let mut items = Vec::new();
                if self.eat(b']') {
                    return Some(Json::List(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    if self.eat(b']') {
                        return Some(Json::List(items));
                    }
                    if !self.eat(b',') {
                        return None;
                    }
                }
            }
            b'"' => self.string().map(Json::Text),
            b't' => self.word("true", Json::Bool(true)),
            b'f' => self.word("false", Json::Bool(false)),
            b'n' => self.word("null", Json::Null),
            _ => self.number(),
        }
    }

    fn number(&mut self) -> Option<Json<'a>> {
        let from = self.at;
        while matches!(
            self.peek(),
            Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
        ) {
            self.at += 1;
        }
        let number: f64 = self.text.get(from..self.at)?.parse().ok()?;
        number.is_finite().then_some(Json::Number(number))
    }

    fn string(&mut self) -> Option<Cow<'a, str>> {
        if self.peek() != Some(b'"') {
            return None;
        }
        self.at += 1;
        let mut from = self.at;
        let mut out = String::new();
        loop {
            match self.peek()? {
                b'"' => {
                    let tail = self.text.get(from..self.at)?;
                    self.at += 1;
                    if out.is_empty() {
                        return Some(Cow::Borrowed(tail));
                    }
                    out.push_str(tail);
                    return Some(Cow::Owned(out));
                }
                b'\\' => {
                    out.push_str(self.text.get(from..self.at)?);
                    self.at += 1;
                    let escaped = self.peek()?;
                    self.at += 1;
                    out.push(match escaped {
                        b'"' | b'\\' | b'/' => char::from(escaped),
                        b'n' | b't' | b'r' | b'b' | b'f' => ' ',
                        b'u' => self.unicode()?,
                        _ => return None,
                    });
                    from = self.at;
                }
                _ => self.at += 1,
            }
        }
    }

    fn hex(&mut self) -> Option<u32> {
        let digits = self.text.get(self.at..self.at + 4)?;
        self.at += 4;
        u32::from_str_radix(digits, 16).ok()
    }

    /// `\u` 之後的四位十六進位，含代理對。
    fn unicode(&mut self) -> Option<char> {
        let first = self.hex()?;
        if !(0xD800..0xDC00).contains(&first) {
            return Some(char::from_u32(first).unwrap_or(char::REPLACEMENT_CHARACTER));
        }
        if !self.text.get(self.at..)?.starts_with("\\u") {
            return Some(char::REPLACEMENT_CHARACTER);
        }
        self.at += 2;
        let second = self.hex()?;
        let joined = second
            .checked_sub(0xDC00)
            .filter(|low| *low < 0x400)
            .map(|low| 0x1_0000 + ((first - 0xD800) << 10) + low);
        Some(
            joined
                .and_then(char::from_u32)
                .unwrap_or(char::REPLACEMENT_CHARACTER),
        )
    }
}
