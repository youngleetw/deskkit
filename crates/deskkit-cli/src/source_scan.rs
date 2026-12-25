//! 倉庫的原始碼限制（`docs/WIDGET_STORE_DESIGN.md` 3.3）：以記號（token）為單位掃描 Rust 原始碼。
//!
//! 掃描的目的是保證「建置時只會執行允許名單裡的程式、而且沒有 `unsafe`」：
//! - `unsafe` 一定得以關鍵字出現才有作用，拿掉註解與字串後找不到就是沒有；
//! - `include!`、`#[path]` 會把資料夾以外的檔案拉進來，`include_str!` 會讀檔，`env!` 會讀建置機器的環境變數。
//!
//! 寧可誤擋：禁止的名稱就算只是變數名也不放行（訊息會請作者改名）。

#![forbid(unsafe_code)]

/// 一個記號。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// 識別字或關鍵字
    Ident(String),
    /// 一般或原始字串的內容（未還原跳脫字元）
    Text(String),
    /// 其他符號
    Punct(char),
}

/// 有問題的地方。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// 行號（1 起算）
    pub line: usize,
    /// 問題
    pub problem: String,
    /// 怎麼修
    pub fix: &'static str,
}

/// 掃描一個檔案。
pub fn scan(source: &str) -> Vec<Issue> {
    let tokens = tokenize(source);
    let mut issues = Vec::new();
    for (i, (line, token)) in tokens.iter().enumerate() {
        let next = |n: usize| tokens.get(i + n).map(|(_, t)| t);
        let mut report = |problem: String, fix| {
            issues.push(Issue {
                line: *line,
                problem,
                fix,
            });
        };
        match token {
            Token::Ident(name) => match name.as_str() {
                "unsafe" => report(
                    "用了 unsafe".to_string(),
                    "改用安全的寫法；小工具在沙盒裡不需要 unsafe",
                ),
                "extern" | "asm" | "global_asm" | "naked_asm" | "no_mangle" | "export_name"
                | "link_section" | "link_name" | "proc_macro" => report(
                    format!("用了 {name}"),
                    "拿掉它；小工具只能透過 deskkit-sdk 與宿主溝通（若只是變數名稱，請改名）",
                ),
                "include" | "option_env" | "env" => report(
                    format!("用了 {name}"),
                    "拿掉它；原始碼不能在建置時讀取其他檔案或環境變數（若只是變數名稱，請改名）",
                ),
                "include_str" | "include_bytes" => {
                    let literal = match (next(1), next(2), next(3), next(4)) {
                        (
                            Some(Token::Punct('!')),
                            Some(Token::Punct('(' | '[' | '{')),
                            Some(Token::Text(path)),
                            Some(Token::Punct(')' | ']' | '}' | ',')),
                        ) => Some(path.as_str()),
                        _ => None,
                    };
                    if !literal.is_some_and(is_inside_project) {
                        report(
                            format!("{name}! 讀取的不是專案裡的檔案"),
                            "直接寫出檔案路徑，而且只讀 src/ 裡的檔案或 ../manifest.toml",
                        );
                    }
                }
                _ => {}
            },
            Token::Punct('#') => {
                let open = usize::from(next(1) == Some(&Token::Punct('!'))) + 1;
                if next(open) == Some(&Token::Punct('['))
                    && attribute_sets_path(&tokens[i + open + 1..])
                {
                    report(
                        "用了 #[path = …]".to_string(),
                        "把檔案放在 Rust 預設會找的位置（src/名稱.rs），拿掉 path 屬性",
                    );
                }
            }
            Token::Text(_) | Token::Punct(_) => {}
        }
    }
    issues
}

/// `src/lib.rs` 是否宣告禁止 `unsafe`。
pub fn forbids_unsafe(source: &str) -> bool {
    let compact: String = strip_comments(source)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    compact.contains("#![forbid(unsafe_code)]")
        || compact.contains("#![cfg_attr(not(feature=\"wasm-component\"),forbid(unsafe_code))]")
}

/// 只允許 `src/` 之下的相對路徑，以及測試常用的 `../manifest.toml`。
fn is_inside_project(path: &str) -> bool {
    path == "../manifest.toml"
        || (!path.is_empty()
            && !path.starts_with('/')
            && !path.contains(['\\', ':'])
            && path.split('/').all(|part| part != ".."))
}

/// 屬性內容（`[` 之後）裡有沒有 `path = …`，含 `cfg_attr` 包住的。
fn attribute_sets_path(tokens: &[(usize, Token)]) -> bool {
    let mut depth = 1usize;
    for (i, (_, token)) in tokens.iter().enumerate() {
        match token {
            Token::Punct('[') => depth += 1,
            Token::Punct(']') => {
                depth -= 1;
                if depth == 0 {
                    return false;
                }
            }
            Token::Ident(name)
                if name == "path" && matches!(tokens.get(i + 1), Some((_, Token::Punct('=')))) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// 去掉註解；字串原樣保留。
fn strip_comments(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    while i < chars.len() {
        let end = match lexeme(&chars, i) {
            Lexeme::Comment(end) => {
                out.push(' ');
                end
            }
            Lexeme::Text { end, .. } | Lexeme::Word(end) | Lexeme::Char(end) => {
                out.extend(&chars[i..end]);
                end
            }
        };
        i = end;
    }
    out
}

fn tokenize(source: &str) -> Vec<(usize, Token)> {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens = Vec::new();
    let (mut i, mut line) = (0, 1);
    while i < chars.len() {
        let end = match lexeme(&chars, i) {
            Lexeme::Comment(end) => end,
            Lexeme::Text { from, to, end } => {
                tokens.push((line, Token::Text(chars[from..to].iter().collect())));
                end
            }
            Lexeme::Word(end) => {
                tokens.push((line, Token::Ident(chars[i..end].iter().collect())));
                end
            }
            Lexeme::Char(end) => {
                // 字元常值不是記號比對的對象；單一符號才是
                if end == i + 1 && !chars[i].is_whitespace() {
                    tokens.push((line, Token::Punct(chars[i])));
                }
                end
            }
        };
        line += chars[i..end].iter().filter(|c| **c == '\n').count();
        i = end;
    }
    tokens
}

/// 從某個位置開始的一段文字；數字是結束位置。
enum Lexeme {
    Comment(usize),
    Text {
        from: usize,
        to: usize,
        end: usize,
    },
    Word(usize),
    /// 單一符號、空白或字元常值
    Char(usize),
}

fn lexeme(chars: &[char], i: usize) -> Lexeme {
    let at = |n: usize| chars.get(n).copied().unwrap_or('\0');
    let c = at(i);
    if c == '/' && at(i + 1) == '/' {
        let end = chars[i..]
            .iter()
            .position(|c| *c == '\n')
            .map_or(chars.len(), |n| i + n);
        return Lexeme::Comment(end);
    }
    if c == '/' && at(i + 1) == '*' {
        return Lexeme::Comment(block_comment_end(chars, i));
    }
    if c == '"' {
        return quoted(chars, i + 1);
    }
    if c == '\'' {
        return Lexeme::Char(char_literal_end(chars, i));
    }
    if is_word_start(c) {
        let mut end = i + 1;
        while end < chars.len() && is_word(at(end)) {
            end += 1;
        }
        let word: String = chars[i..end].iter().collect();
        if matches!(word.as_str(), "r" | "br" | "cr") {
            let hashes = chars[end..].iter().take_while(|c| **c == '#').count();
            if at(end + hashes) == '"' {
                return raw_string(chars, end + hashes + 1, hashes);
            }
        }
        if matches!(word.as_str(), "b" | "c") && at(end) == '"' {
            return quoted(chars, end + 1);
        }
        if word == "b" && at(end) == '\'' {
            return Lexeme::Char(char_literal_end(chars, end));
        }
        return Lexeme::Word(end);
    }
    Lexeme::Char(i + 1)
}

fn is_word_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn is_word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn block_comment_end(chars: &[char], start: usize) -> usize {
    let (mut i, mut depth) = (start + 2, 1usize);
    while i < chars.len() {
        match (chars[i], chars.get(i + 1)) {
            ('/', Some('*')) => {
                depth += 1;
                i += 2;
            }
            ('*', Some('/')) => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return i;
                }
            }
            _ => i += 1,
        }
    }
    chars.len()
}

fn quoted(chars: &[char], from: usize) -> Lexeme {
    let mut i = from;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 2,
            '"' => {
                return Lexeme::Text {
                    from,
                    to: i,
                    end: i + 1,
                };
            }
            _ => i += 1,
        }
    }
    Lexeme::Text {
        from,
        to: chars.len(),
        end: chars.len(),
    }
}

fn raw_string(chars: &[char], from: usize, hashes: usize) -> Lexeme {
    let mut i = from;
    while i < chars.len() {
        if chars[i] == '"'
            && chars.len() - i > hashes
            && chars[i + 1..=i + hashes].iter().all(|c| *c == '#')
        {
            return Lexeme::Text {
                from,
                to: i,
                end: i + 1 + hashes,
            };
        }
        i += 1;
    }
    Lexeme::Text {
        from,
        to: chars.len(),
        end: chars.len(),
    }
}

/// 字元常值的結尾；生命週期（`'a`）只吃掉引號，名稱留給下一個記號。
fn char_literal_end(chars: &[char], quote: usize) -> usize {
    match (chars.get(quote + 1), chars.get(quote + 2)) {
        (Some('\\'), _) => {
            // '\'' 與 '\\' 的第三個字元屬於跳脫字元
            let mut i = quote + 3;
            while i < chars.len() && chars[i] != '\'' && chars[i] != '\n' {
                i += 1;
            }
            (i + 1).min(chars.len())
        }
        (Some(_), Some('\'')) => quote + 3,
        _ => quote + 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problems(source: &str) -> Vec<String> {
        scan(source).into_iter().map(|i| i.problem).collect()
    }

    #[test]
    fn ordinary_code_passes() {
        let ok = r##"
//! unsafe extern include!("x")
/* unsafe /* nested */ unsafe */
#![cfg_attr(not(feature = "wasm-component"), forbid(unsafe_code))]
const A: &str = "unsafe { include!(\"x\") } // not a comment";
const B: &str = r#"unsafe "quoted" env!("HOME")"#;
const C: char = '"';
const D: char = '\'';
const E: u8 = b'"';
const M: &str = include_str!("../manifest.toml");
const T: &[u8] = include_bytes!("data/table.txt",);
fn f<'a>(path: &'a str) -> &'a str { let path = path; path }
"##;
        assert_eq!(problems(ok), Vec::<String>::new());
        assert!(forbids_unsafe(ok));
    }

    #[test]
    fn forbidden_code_is_found_even_when_dressed_up() {
        for (bad, word) in [
            ("fn f() { unsafe { g() } }", "unsafe"),
            ("const Q: char = '\"'; unsafe fn f() {}", "unsafe"),
            ("const Q: &str = r\"\\\"; unsafe fn f() {}", "unsafe"),
            ("fn f<'a>() { unsafe {} }", "unsafe"),
            ("/* a /* b */ c */ unsafe fn f() {}", "unsafe"),
            ("extern \"C\" { fn g(); }", "extern"),
            ("include!(\"/etc/passwd\");", "include"),
            ("use core::include as x;", "include"),
            ("const X: &str = env!(\"SECRET\");", "env"),
            (
                "const X: &str = include_str!(\"../../other/file\");",
                "include_str",
            ),
            ("const X: &str = include_str!(\"C:/file\");", "include_str"),
            (
                "const X: &str = include_str!(concat!(\"a\", \"b\"));",
                "include_str",
            ),
            ("use core::include_str as x;", "include_str"),
            ("#[path = \"../../other.rs\"] mod other;", "path"),
            ("#[cfg_attr(all(), path = \"../x.rs\")] mod x;", "path"),
            ("# ! [ cfg_attr(all(), path = \"x\") ]", "path"),
        ] {
            let found = problems(bad);
            assert!(found.iter().any(|p| p.contains(word)), "{bad} -> {found:?}");
        }
    }

    #[test]
    fn issues_carry_the_line_number() {
        let issues = scan("// 一\n/* 二\n三 */\nfn f() {\n    unsafe {}\n}\n");
        assert_eq!(issues.iter().map(|i| i.line).collect::<Vec<_>>(), [5]);
    }

    #[test]
    fn a_commented_out_attribute_does_not_count() {
        assert!(forbids_unsafe("#![forbid(unsafe_code)]"));
        assert!(!forbids_unsafe("// #![forbid(unsafe_code)]"));
        assert!(!forbids_unsafe("#![deny(unsafe_code)]"));
    }
}
