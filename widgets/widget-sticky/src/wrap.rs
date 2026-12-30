//! 便條紙內文的換行：引擎的文字節點只有一行，這裡先依欄寬拆好。

/// 一個字的估計寬度 (em)：全形 1 em，半形依字母大小估計，略寬於實際。
fn em_width(c: char) -> f32 {
    match c {
        _ if u32::from(c) >= 0x2E80 => 1.0,
        '—' | '…' => 1.0,
        'M' | 'W' | 'm' | 'w' | '%' | '@' => 0.92,
        'A'..='Z' => 0.7,
        ' ' | '-' | '.' | '\'' | 'i' | 'l' => 0.35,
        _ => 0.58,
    }
}

/// 句讀與右括號不放到行首。
///
/// 每個字都要判斷，寫滿八則時有上萬次：用比對而不是在字串裡找，才不會用完一次呼叫的運算額度。
const fn closing(c: char) -> bool {
    matches!(
        c,
        '）' | '」'
            | '』'
            | '】'
            | '〉'
            | '》'
            | '、'
            | '，'
            | '。'
            | '：'
            | '；'
            | '！'
            | '？'
            | '…'
            | ')'
            | ']'
    )
}

/// 左括號不留在行尾。
const fn opening(c: char) -> bool {
    matches!(c, '（' | '「' | '『' | '【' | '〈' | '《' | '(' | '[')
}

/// 去掉空白後的總寬度 (em)：任何排法至少要這麼寬，放不進的字級不必真的拆行。
pub fn ink_ems(text: &str) -> f32 {
    text.chars()
        .filter(|c| !c.is_whitespace())
        .map(em_width)
        .sum()
}

/// 拆成至多 `max` 行；放不下時最後一行以「…」結尾，並回傳 `false`。
pub fn lines(text: &str, size: f32, width_dip: f32, max: usize) -> (Vec<String>, bool) {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        let end = line_end(rest, size, width_dip);
        if out.len() + 1 == max && end < rest.len() {
            out.push(shorten(rest, size, width_dip));
            return (out, false);
        }
        let line = rest[..end].trim_end();
        if !line.is_empty() || !out.is_empty() {
            out.push(line.to_string());
        }
        rest = rest[end..].trim_start_matches([' ', '\n', '\u{3000}']);
        if out.len() >= max {
            return (out, rest.is_empty());
        }
    }
    (out, true)
}

/// 第一行到哪裡（位元組位置）。
fn line_end(text: &str, size: f32, width_dip: f32) -> usize {
    let wide = |c: char| u32::from(c) >= 0x2E80;
    let limit = width_dip / size;
    let mut ems = 0.0;
    // 放得下的最遠處與其中最後一個可以換行的地方
    let mut fits = 0;
    let mut breakable = 0;
    let mut before = None;
    for (at, c) in text.char_indices() {
        if c == '\n' {
            return at;
        }
        if let Some(b) = before {
            let boundary = c == ' ' || b == ' ' || wide(b) || wide(c);
            if boundary && !closing(c) && !opening(b) {
                breakable = at;
            }
        }
        ems += em_width(c);
        if ems > limit && !c.is_whitespace() {
            // 沒有可以換行的長字（網址）直接拆開；至少放一個字才會前進
            let end = if breakable > 0 { breakable } else { fits };
            return if end == 0 { at + c.len_utf8() } else { end };
        }
        fits = at + c.len_utf8();
        before = Some(c);
    }
    text.len()
}

/// 截短成一行並加上「…」。
fn shorten(text: &str, size: f32, width_dip: f32) -> String {
    let limit = width_dip / size - 1.0;
    let mut ems = 0.0;
    let mut out = String::new();
    for c in text.chars().take_while(|c| *c != '\n') {
        ems += em_width(c);
        if ems > limit {
            break;
        }
        out.push(c);
    }
    while out.ends_with(|c: char| c.is_whitespace() || closing(c)) {
        out.pop();
    }
    out.push('…');
    out
}
