//! 小而寬容的 JSON 讀取器：只用來讀宿主送來的狀態。
//!
//! 沙盒每次呼叫的運算量有上限，所以邊讀邊交給呼叫端，不先建出整棵樹；字串盡量直接借用原文。
//! 巢狀深度與節點數也有上限，遇到不合語法的內容整份不採用，由呼叫端保留上一份狀態。

use std::borrow::Cow;

/// 巢狀深度上限（狀態本身只用到 7 層）。
const MAX_DEPTH: u8 = 12;
/// 節點數上限。
const MAX_NODES: u32 = 8_000;

/// 一個值；物件與陣列以 [`Reader::object`]、[`Reader::list`] 讀。
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Scalar<'a> {
    /// `null`、沒有這個欄位，或是跳過的物件與陣列
    #[default]
    Null,
    /// `true`／`false`
    Bool(bool),
    /// 有限的數字
    Number(f64),
    /// 字串
    Text(Cow<'a, str>),
}

impl Scalar<'_> {
    /// 文字；型別不對時為空字串。
    pub fn text(&self) -> &str {
        match self {
            Self::Text(text) => text,
            _ => "",
        }
    }

    /// 是非；型別不對時為 `None`。
    pub const fn flag(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// 數字；型別不對時為 `None`。
    pub const fn number(&self) -> Option<f64> {
        match self {
            Self::Number(value) => Some(*value),
            _ => None,
        }
    }
}

/// 從 `at` 起第一個引號或反斜線的位置。一次看八個位元組：狀態大部分是字串，逐一比對
/// 會用掉沙盒給的大半運算量。
fn quote_or_escape(bytes: &[u8], mut at: usize) -> Option<usize> {
    const ONES: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    // 相同的位元組在異或之後是零；減一會借位到最高位，最低的那一個一定正確
    let zeros = |word: u64| word.wrapping_sub(ONES) & !word & HIGH;
    while let Some(chunk) = bytes.get(at..).and_then(<[u8]>::first_chunk::<8>) {
        let word = u64::from_le_bytes(*chunk);
        let found =
            zeros(word ^ (ONES * u64::from(b'"'))) | zeros(word ^ (ONES * u64::from(b'\\')));
        if found != 0 {
            return Some(at + found.trailing_zeros() as usize / 8);
        }
        at += 8;
    }
    let rest = bytes.get(at..)?;
    Some(at + rest.iter().position(|b| matches!(b, b'"' | b'\\'))?)
}

/// 字串結尾引號的位置；`at` 是開頭引號的下一個位元組。
fn closing_quote(bytes: &[u8], mut at: usize) -> Option<usize> {
    loop {
        at = quote_or_escape(bytes, at)?;
        if bytes.get(at) == Some(&b'"') {
            return Some(at);
        }
        at += 2;
    }
}

/// 由前往後讀的位置。所有方法遇到語法錯誤都回傳 `None`，之後不可再讀。
pub struct Reader<'a> {
    text: &'a str,
    at: usize,
    nodes: u32,
    depth: u8,
}

impl<'a> Reader<'a> {
    /// 從頭開始讀。
    pub const fn new(text: &'a str) -> Self {
        Self {
            text,
            at: 0,
            nodes: 0,
            depth: 0,
        }
    }

    /// 後面只剩空白。
    pub fn is_finished(&mut self) -> bool {
        self.space();
        self.at == self.text.len()
    }

    fn enter(&mut self) -> Option<()> {
        self.nodes += 1;
        self.depth += 1;
        (self.depth <= MAX_DEPTH && self.nodes <= MAX_NODES).then_some(())
    }

    /// 讀一個物件，每個欄位呼叫一次 `field`，它必須剛好讀掉一個值；不是物件時跳過。
    pub fn object(&mut self, field: &mut dyn FnMut(&mut Self, &str) -> Option<()>) -> Option<()> {
        if !self.eat(b'{') {
            return self.scalar().map(|_| ());
        }
        self.enter()?;
        if !self.eat(b'}') {
            loop {
                self.space();
                let key = self.string()?;
                if !self.eat(b':') {
                    return None;
                }
                field(self, &key)?;
                if self.eat(b'}') {
                    break;
                }
                if !self.eat(b',') {
                    return None;
                }
            }
        }
        self.depth -= 1;
        Some(())
    }

    /// 讀一個陣列，每一項呼叫一次 `item`，它必須剛好讀掉一個值；不是陣列時跳過。
    pub fn list(&mut self, item: &mut dyn FnMut(&mut Self) -> Option<()>) -> Option<()> {
        if !self.eat(b'[') {
            return self.scalar().map(|_| ());
        }
        self.enter()?;
        if !self.eat(b']') {
            loop {
                item(self)?;
                if self.eat(b']') {
                    break;
                }
                if !self.eat(b',') {
                    return None;
                }
            }
        }
        self.depth -= 1;
        Some(())
    }

    /// 不看內容，直接跳到陣列結尾並回傳原文；不是陣列時為空字串。只核對括號是否成對，
    /// 內容要用到時才另外解析。
    pub fn raw_list(&mut self) -> Option<&'a str> {
        self.space();
        if self.peek() != Some(b'[') {
            return self.scalar().map(|_| "");
        }
        let bytes = self.text.as_bytes();
        let from = self.at;
        let mut depth = 0_u32;
        let mut at = from;
        loop {
            match bytes.get(at)? {
                b'"' => at = closing_quote(bytes, at + 1)?,
                b'[' | b'{' => depth += 1,
                b']' | b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        self.at = at + 1;
                        return self.text.get(from..=at);
                    }
                }
                _ => {}
            }
            at += 1;
        }
    }

    /// 讀一個值；物件與陣列會檢查語法並跳過。
    pub fn scalar(&mut self) -> Option<Scalar<'a>> {
        self.space();
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return None;
        }
        match self.peek()? {
            b'{' => self
                .object(&mut |r, _| r.scalar().map(|_| ()))
                .map(|()| Scalar::Null),
            b'[' => self
                .list(&mut |r| r.scalar().map(|_| ()))
                .map(|()| Scalar::Null),
            b'"' => self.string().map(Scalar::Text),
            b't' => self.word("true", Scalar::Bool(true)),
            b'f' => self.word("false", Scalar::Bool(false)),
            b'n' => self.word("null", Scalar::Null),
            _ => self.number(),
        }
    }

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

    fn word(&mut self, word: &str, value: Scalar<'a>) -> Option<Scalar<'a>> {
        self.text.get(self.at..)?.starts_with(word).then(|| {
            self.at += word.len();
            value
        })
    }

    fn number(&mut self) -> Option<Scalar<'a>> {
        let rest = self.text.as_bytes().get(self.at..)?;
        let mut whole: i64 = 0;
        let mut digits = 0;
        // 大部分是小的正整數：不必走完整的浮點數解析
        for byte in rest.iter().take(15) {
            if !byte.is_ascii_digit() {
                break;
            }
            whole = whole * 10 + i64::from(byte - b'0');
            digits += 1;
        }
        if digits > 0 && !matches!(rest.get(digits), Some(b'0'..=b'9' | b'.' | b'e' | b'E')) {
            self.at += digits;
            #[allow(clippy::cast_precision_loss)] // 最多 15 位數，一定精確
            return Some(Scalar::Number(whole as f64));
        }
        let from = self.at;
        while matches!(
            self.peek(),
            Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
        ) {
            self.at += 1;
        }
        let number: f64 = self.text.get(from..self.at)?.parse().ok()?;
        number.is_finite().then_some(Scalar::Number(number))
    }

    /// 移到下一個引號或反斜線。
    fn skip_plain(&mut self) -> Option<u8> {
        let bytes = self.text.as_bytes();
        self.at = quote_or_escape(bytes, self.at)?;
        bytes.get(self.at).copied()
    }

    fn string(&mut self) -> Option<Cow<'a, str>> {
        if self.peek() != Some(b'"') {
            return None;
        }
        self.at += 1;
        let mut from = self.at;
        let mut out = String::new();
        loop {
            let stop = self.skip_plain()?;
            let plain = self.text.get(from..self.at)?;
            self.at += 1;
            if stop == b'"' {
                if out.is_empty() {
                    return Some(Cow::Borrowed(plain));
                }
                out.push_str(plain);
                return Some(Cow::Owned(out));
            }
            out.push_str(plain);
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
