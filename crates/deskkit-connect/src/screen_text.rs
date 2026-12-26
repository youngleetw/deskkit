//! 小型終端機畫面：把主控台程式的輸出（文字與 ANSI／VT 控制碼）還原成畫面上看得到的文字。
//!
//! 只處理會影響文字位置的控制碼（ECMA-48 與 xterm 的常用部分）；顏色、標題與其他設定略過。
//! 記憶體固定為欄 × 列，控制碼的長度也有上限，再多的輸出也不會變大。
#![forbid(unsafe_code)]

/// 控制碼參數最多幾個字元；超過的部分捨棄。
const MAX_SEQUENCE: usize = 64;

/// 寬字元的右半邊。
const TAIL: char = '\0';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Text,
    /// 收到 ESC
    Escape,
    /// `ESC (` 之類：下一個字元是字元集名稱
    Charset,
    /// `ESC [`：參數與結尾字元
    Sequence,
    /// `ESC ]`、`ESC P` 之類的字串，內容略過
    Quoted,
    /// 字串裡的 ESC：下一個是 `\` 就結束
    QuotedEscape,
}

/// 畫面內容與游標。
pub(crate) struct Screen {
    columns: usize,
    rows: usize,
    cells: Vec<char>,
    row: usize,
    /// 等於 `columns` 時代表最後一欄已寫滿，下一個字才換行
    column: usize,
    saved: (usize, usize),
    /// 捲動範圍（頭尾都包含）
    scroll: (usize, usize),
    state: State,
    sequence: String,
    /// 還沒湊齊的 UTF-8 字元
    partial: Vec<u8>,
    last: char,
    /// 程式詢問終端機狀態時應該回答的內容
    replies: String,
}

impl Screen {
    pub(crate) fn new((columns, rows): (u16, u16)) -> Self {
        let (columns, rows) = (usize::from(columns.max(2)), usize::from(rows.max(1)));
        Self {
            columns,
            rows,
            cells: vec![' '; columns * rows],
            row: 0,
            column: 0,
            saved: (0, 0),
            scroll: (0, rows - 1),
            state: State::Text,
            sequence: String::new(),
            partial: Vec::new(),
            last: ' ',
            replies: String::new(),
        }
    }

    /// 每一列的文字，去掉結尾的空白。
    pub(crate) fn lines(&self) -> Vec<String> {
        self.cells
            .chunks(self.columns)
            .map(|row| {
                let text: String = row.iter().filter(|c| **c != TAIL).collect();
                text.trim_end().to_string()
            })
            .collect()
    }

    /// 取出要回答程式的內容。
    pub(crate) fn take_replies(&mut self) -> String {
        std::mem::take(&mut self.replies)
    }

    /// 處理一段輸出；字元與控制碼可以在任何位置被切開。
    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.partial.push(*byte);
            match std::str::from_utf8(&self.partial) {
                Ok(text) => {
                    let c = text.chars().next().unwrap_or(' ');
                    self.partial.clear();
                    self.take(c);
                }
                // 還沒湊齊
                Err(e) if e.error_len().is_none() => {}
                Err(_) => {
                    // 不正確的位元組：前面的捨棄，最後一個可能是下一個字元的開頭
                    let restart = self.partial.len() > 1;
                    self.partial.clear();
                    self.take(char::REPLACEMENT_CHARACTER);
                    if restart {
                        self.feed(&[*byte]);
                    }
                }
            }
        }
    }

    fn take(&mut self, c: char) {
        match self.state {
            State::Text => self.text(c),
            State::Escape => self.escape(c),
            State::Charset => self.state = State::Text,
            State::Sequence => match c {
                '\u{1b}' => self.state = State::Escape,
                // 取消
                '\u{18}' | '\u{1a}' => self.state = State::Text,
                // 控制碼中間的控制字元照常執行
                '\0'..='\u{1f}' => self.control(c),
                '@'..='~' => {
                    self.state = State::Text;
                    let sequence = std::mem::take(&mut self.sequence);
                    self.run(&sequence, c);
                }
                _ if self.sequence.len() < MAX_SEQUENCE => self.sequence.push(c),
                _ => {}
            },
            State::Quoted => match c {
                '\u{7}' | '\u{9c}' | '\u{18}' | '\u{1a}' => self.state = State::Text,
                '\u{1b}' => self.state = State::QuotedEscape,
                _ => {}
            },
            State::QuotedEscape => {
                if c == '\\' {
                    self.state = State::Text;
                } else {
                    // 沒有正常結束的字串：這是另一個控制碼的開頭
                    self.escape(c);
                }
            }
        }
    }

    fn text(&mut self, c: char) {
        if c == '\u{1b}' {
            self.state = State::Escape;
        } else if c < ' ' {
            self.control(c);
        } else if !('\u{7f}'..='\u{9f}').contains(&c) {
            self.put(c);
        }
    }

    fn control(&mut self, c: char) {
        match c {
            '\u{8}' => self.column = self.column.min(self.columns - 1).saturating_sub(1),
            '\t' => self.column = ((self.column / 8 + 1) * 8).min(self.columns - 1),
            '\n' | '\u{b}' | '\u{c}' => self.line_feed(),
            '\r' => self.column = 0,
            _ => {}
        }
    }

    fn escape(&mut self, c: char) {
        self.state = State::Text;
        match c {
            '[' => {
                self.sequence.clear();
                self.state = State::Sequence;
            }
            ']' | 'P' | 'X' | '^' | '_' => self.state = State::Quoted,
            '(' | ')' | '*' | '+' | '#' | '%' | ' ' => self.state = State::Charset,
            '\u{1b}' => self.state = State::Escape,
            '7' => self.saved = (self.row, self.column),
            '8' => (self.row, self.column) = self.saved,
            'D' => self.line_feed(),
            'E' => {
                self.column = 0;
                self.line_feed();
            }
            'M' if self.row == self.scroll.0 => self.scroll_down(1),
            'M' => self.row = self.row.saturating_sub(1),
            'c' => {
                self.wipe(0, self.cells.len());
                (self.row, self.column) = (0, 0);
                self.scroll = (0, self.rows - 1);
            }
            _ => {}
        }
    }

    fn put(&mut self, c: char) {
        let width = width(c);
        if width == 0 {
            return;
        }
        if self.column + width > self.columns {
            self.column = 0;
            self.line_feed();
        }
        let at = self.row * self.columns + self.column;
        self.split_wide(at);
        self.split_wide(at + width);
        self.cells[at] = c;
        if width == 2 {
            self.cells[at + 1] = TAIL;
        }
        self.column += width;
        self.last = c;
    }

    /// `at` 是寬字元的右半邊時，這個字元會被切開：左半邊變成空白。
    fn split_wide(&mut self, at: usize) {
        if self.cells.get(at) == Some(&TAIL) {
            self.cells[at] = ' ';
            if let Some(left) = at.checked_sub(1) {
                self.cells[left] = ' ';
            }
        }
    }

    fn wipe(&mut self, from: usize, to: usize) {
        let to = to.min(self.cells.len());
        if from < to {
            self.split_wide(from);
            self.split_wide(to);
            self.cells[from..to].fill(' ');
        }
    }

    fn line_feed(&mut self) {
        if self.row == self.scroll.1 {
            self.scroll_up(1);
        } else {
            self.row = (self.row + 1).min(self.rows - 1);
        }
    }

    fn scroll_up(&mut self, count: usize) {
        self.shift_up(self.scroll.0, count);
    }

    fn scroll_down(&mut self, count: usize) {
        self.shift_down(self.scroll.0, count);
    }

    /// 從 `top` 到捲動範圍的底，往上移 `count` 列。
    fn shift_up(&mut self, top: usize, count: usize) {
        let (from, end) = (top * self.columns, (self.scroll.1 + 1) * self.columns);
        let moved = (count * self.columns).min(end.saturating_sub(from));
        if moved > 0 {
            self.cells.copy_within(from + moved..end, from);
            self.cells[end - moved..end].fill(' ');
        }
    }

    /// 從 `top` 到捲動範圍的底，往下移 `count` 列。
    fn shift_down(&mut self, top: usize, count: usize) {
        let (from, end) = (top * self.columns, (self.scroll.1 + 1) * self.columns);
        let moved = (count * self.columns).min(end.saturating_sub(from));
        if moved > 0 {
            self.cells.copy_within(from..end - moved, from + moved);
            self.cells[from..from + moved].fill(' ');
        }
    }

    /// 執行 `ESC [` 控制碼。
    fn run(&mut self, sequence: &str, name: char) {
        // `?`、`>`、`<`、`=` 開頭的是私有設定，除了切換畫面之外都不影響文字
        if let Some(private) = sequence.strip_prefix('?') {
            let other = private
                .split(';')
                .any(|n| matches!(n, "47" | "1047" | "1049"));
            if matches!(name, 'h' | 'l') && other {
                // 進入或離開另一個畫面：都從空白開始，之後會重畫
                self.wipe(0, self.cells.len());
                (self.row, self.column) = (0, 0);
            }
            return;
        }
        if sequence.starts_with(['>', '<', '=']) {
            return;
        }
        let numbers: Vec<usize> = sequence
            .split(';')
            .map(|n| n.parse::<usize>().unwrap_or(0).min(9999))
            .collect();
        let raw = |at: usize| numbers.get(at).copied().unwrap_or(0);
        let count = raw(0).max(1);
        let (row, column) = (self.row, self.column.min(self.columns - 1));
        let here = row * self.columns + column;
        let line = row * self.columns;
        let line_end = line + self.columns;
        // 移動游標之後不再等待換行
        if !matches!(name, 'm' | 'n' | 'c' | 'h' | 'l' | 'b' | 'q' | 't') {
            self.column = column;
        }
        match name {
            'A' => self.row = row.saturating_sub(count),
            'B' | 'e' => self.row = (row + count).min(self.rows - 1),
            'C' | 'a' => self.column = (column + count).min(self.columns - 1),
            'D' => self.column = column.saturating_sub(count),
            'E' => (self.row, self.column) = ((row + count).min(self.rows - 1), 0),
            'F' => (self.row, self.column) = (row.saturating_sub(count), 0),
            'G' | '`' => self.column = (count - 1).min(self.columns - 1),
            'd' => self.row = (count - 1).min(self.rows - 1),
            'H' | 'f' => {
                self.row = (count - 1).min(self.rows - 1);
                self.column = (raw(1).max(1) - 1).min(self.columns - 1);
            }
            'J' => match raw(0) {
                0 => self.wipe(here, self.cells.len()),
                1 => self.wipe(0, here + 1),
                2 => self.wipe(0, self.cells.len()),
                _ => {}
            },
            'K' => match raw(0) {
                0 => self.wipe(here, line_end),
                1 => self.wipe(line, here + 1),
                2 => self.wipe(line, line_end),
                _ => {}
            },
            'X' => self.wipe(here, (here + count).min(line_end)),
            'P' => {
                let count = count.min(line_end - here);
                self.split_wide(here);
                self.split_wide(here + count);
                self.cells.copy_within(here + count..line_end, here);
                self.wipe(line_end - count, line_end);
            }
            '@' => {
                let count = count.min(line_end - here);
                self.split_wide(here);
                self.split_wide(line_end - count);
                self.cells.copy_within(here..line_end - count, here + count);
                self.cells[here..here + count].fill(' ');
            }
            'L' if (self.scroll.0..=self.scroll.1).contains(&row) => self.shift_down(row, count),
            'M' if (self.scroll.0..=self.scroll.1).contains(&row) => self.shift_up(row, count),
            'S' => self.scroll_up(count),
            'T' => self.scroll_down(count),
            'b' => {
                for _ in 0..count.min(self.columns * self.rows) {
                    self.put(self.last);
                }
            }
            'r' => {
                let top = count - 1;
                let bottom = match raw(1) {
                    0 => self.rows,
                    n => n.min(self.rows),
                };
                if top + 1 < bottom {
                    self.scroll = (top, bottom - 1);
                    (self.row, self.column) = (0, 0);
                }
            }
            's' => self.saved = (row, column),
            'u' => (self.row, self.column) = self.saved,
            // 新版主控台啟動時會先問終端機的種類，沒有回答就會等好幾秒
            'c' if raw(0) == 0 => self.reply("\u{1b}[?61c"),
            'n' if raw(0) == 6 => {
                let at = format!("\u{1b}[{};{}R", row + 1, column + 1);
                self.reply(&at);
            }
            'n' if raw(0) == 5 => self.reply("\u{1b}[0n"),
            _ => {}
        }
    }

    fn reply(&mut self, text: &str) {
        if self.replies.len() < 256 {
            self.replies.push_str(text);
        }
    }
}

/// 字元占幾欄：組合用的字元 0、東亞寬字元與表情符號 2、其他 1（Unicode 標準附錄 11 的寬字元區段）。
fn width(c: char) -> usize {
    match u32::from(c) {
        0x0300..=0x036F
        | 0x200B..=0x200F
        | 0x202A..=0x202E
        | 0x2060..=0x2064
        | 0x20D0..=0x20FF
        | 0xFE00..=0xFE0F
        | 0xFEFF
        | 0xE0100..=0xE01EF => 0,
        0x1100..=0x115F
        | 0x231A..=0x231B
        | 0x23E9..=0x23EC
        | 0x2614..=0x2615
        | 0x26A1
        | 0x2705
        | 0x2728
        | 0x274C
        | 0x2753..=0x2755
        | 0x2757
        | 0x2B50
        | 0x2E80..=0x303E
        | 0x3041..=0xA4CF
        | 0xA960..=0xA97F
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F680..=0x1F6FF
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(size: (u16, u16), text: &str) -> Vec<String> {
        let mut screen = Screen::new(size);
        screen.feed(text.as_bytes());
        let mut lines = screen.lines();
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        lines
    }

    #[test]
    fn plain_text_wraps_and_scrolls() {
        assert_eq!(shown((5, 3), "abcdefg\r\nx"), ["abcde", "fg", "x"]);
        // 剛好寫滿一列不會多空一列
        assert_eq!(shown((3, 3), "abc\r\nd"), ["abc", "d"]);
        assert_eq!(shown((5, 2), "1\r\n2\r\n3"), ["2", "3"]);
        assert_eq!(shown((20, 2), "a\tb\u{8}c"), ["a       c"]);
    }

    #[test]
    fn cursor_moves_and_erases() {
        assert_eq!(
            shown((20, 4), "one\r\ntwo\u{1b}[1;3HX\u{1b}[2;1H\u{1b}[Kok"),
            ["onX", "ok"]
        );
        assert_eq!(shown((9, 2), "abcdef\u{1b}[3D\u{1b}[2X"), ["abc  f"]);
        assert_eq!(shown((9, 2), "abcdef\u{1b}[2G\u{1b}[2P"), ["adef"]);
        assert_eq!(shown((9, 2), "abcdef\u{1b}[2G\u{1b}[2@"), ["a  bcdef"]);
        assert_eq!(
            shown((9, 3), "a\r\nb\r\nc\u{1b}[1;1H\u{1b}[L"),
            ["", "a", "b"]
        );
        assert_eq!(shown((9, 3), "a\r\nb\r\nc\u{1b}[1;1H\u{1b}[M"), ["b", "c"]);
        assert_eq!(shown((9, 3), "a\r\nb\u{1b}[2J\u{1b}[Hc"), ["c"]);
        assert_eq!(shown((9, 2), "ab\u{1b}[3b"), ["abbbb"]);
        // 往右移動不會清掉原本的字
        assert_eq!(shown((9, 2), "abc\r\u{1b}[1Cx"), ["axc"]);
    }

    #[test]
    fn styles_titles_and_other_settings_leave_no_text() {
        assert_eq!(
            shown(
                (30, 2),
                "\u{1b}]0;title 99% used\u{7}\u{1b}[38;5;12ma\u{1b}[0m\u{1b}[?25l\u{1b}(Bb\u{1b}P1$q\u{1b}\\c\u{1b}[>4;1md"
            ),
            ["abcd"]
        );
    }

    #[test]
    fn wide_characters_take_two_columns() {
        assert_eq!(shown((6, 2), "中文字x"), ["中文字", "x"]);
        // 蓋掉半個寬字元時，另一半不會留下來
        assert_eq!(shown((6, 2), "中文\u{1b}[2Gx"), [" x文"]);
        assert_eq!(shown((3, 2), "a中\u{1b}[1;2H\u{1b}[1X"), ["a"]);
    }

    #[test]
    fn output_can_be_cut_anywhere() {
        let text = "中\u{1b}[2;3H█░ 5% used\u{1b}]0;t\u{1b}\\!";
        let whole = shown((30, 3), text);
        assert_eq!(whole, ["中", "  █░ 5% used!"]);
        let mut screen = Screen::new((30, 3));
        for byte in text.as_bytes() {
            screen.feed(&[*byte]);
        }
        assert_eq!(screen.lines()[..2], whole[..]);
    }

    #[test]
    fn questions_are_answered_once() {
        let mut screen = Screen::new((9, 3));
        screen.feed(b"ab\x1b[c\x1b[6n");
        assert_eq!(screen.take_replies(), "\u{1b}[?61c\u{1b}[1;3R");
        assert_eq!(screen.take_replies(), "");
    }

    #[test]
    fn nonsense_stays_within_bounds() {
        let mut screen = Screen::new((7, 3));
        let mut seed = 7_u32;
        for _ in 0..200_000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let pick = (seed >> 16) as usize;
            let parts: [&[u8]; 12] = [
                b"\x1b[",
                b"9999",
                b";",
                b"3",
                b"H",
                b"P",
                b"@",
                b"M",
                b"\xe4\xb8\xad",
                b"\xff",
                b"L",
                b"\x1b[2;3r",
            ];
            screen.feed(parts[pick % parts.len()]);
        }
        assert_eq!(screen.cells.len(), 21);
        assert!(screen.sequence.len() <= MAX_SEQUENCE);
        assert_eq!(screen.lines().len(), 3);
    }
}
