//! 便條紙的內容：最多八則，每則有顏色、文字與最後編輯的時間。

use std::fmt::Write as _;

/// 一張卡片最多幾則。
pub const MAX_NOTES: usize = 8;
/// 一則最多幾個字（與輸入框相同）。
const MAX_CHARS: usize = 500;

/// 四種顏色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tint {
    /// 黃
    #[default]
    Yellow,
    /// 粉
    Pink,
    /// 綠
    Green,
    /// 藍
    Blue,
}

impl Tint {
    /// 輪流的順序。
    pub const ALL: [Self; 4] = [Self::Yellow, Self::Pink, Self::Green, Self::Blue];

    /// 設定值與色底識別碼共用的名稱。
    pub const fn id(self) -> &'static str {
        match self {
            Self::Yellow => "yellow",
            Self::Pink => "pink",
            Self::Green => "green",
            Self::Blue => "blue",
        }
    }

    /// 解析設定值；不認得時為 `None`。
    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tint| tint.id() == id)
    }

    const fn next(self) -> Self {
        match self {
            Self::Yellow => Self::Pink,
            Self::Pink => Self::Green,
            Self::Green => Self::Blue,
            Self::Blue => Self::Yellow,
        }
    }
}

/// 一則便條紙。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub tint: Tint,
    /// 最後編輯的時間（UNIX ms）
    pub edited_ms: u64,
    pub text: String,
}

/// 一張卡片上的所有便條紙；一定有一種顏色可以畫，沒有內容時是一張空白的。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Board {
    notes: Vec<Note>,
    at: usize,
    /// 空白卡片與新增時的顏色
    blank: Tint,
    /// 上次看到的設定顏色：設定改變時才套用，重新載入不會蓋掉卡片上選的
    chosen: Option<Tint>,
}

impl Board {
    /// 目前顯示的那一則。
    pub fn shown(&self) -> Option<&Note> {
        self.notes.get(self.at)
    }

    /// 目前的顏色。
    pub fn tint(&self) -> Tint {
        self.shown().map_or(self.blank, |note| note.tint)
    }

    /// 其他幾則與它們的位置，從下一則開始輪流。
    pub fn others(&self) -> impl Iterator<Item = (usize, &Note)> {
        let count = self.notes.len();
        (1..count).map(move |step| {
            let at = (self.at + step) % count;
            (at, &self.notes[at])
        })
    }

    /// `(目前是第幾則, 共幾則)`，由 1 起算。
    pub fn place(&self) -> (usize, usize) {
        (self.at + 1, self.notes.len())
    }

    pub fn is_full(&self) -> bool {
        self.notes.len() >= MAX_NOTES
    }

    /// 改寫目前這一則；還沒有任何一則時新增。清空文字等於刪除。
    pub fn write(&mut self, text: &str, now_ms: u64) -> bool {
        let text = clean(text);
        if text.is_empty() {
            return self.delete();
        }
        let Some(note) = self.notes.get_mut(self.at) else {
            return self.add(&text, now_ms);
        };
        if note.text == text {
            return false;
        }
        note.text = text;
        note.edited_ms = now_ms;
        true
    }

    /// 新增一則並換到它；已滿或沒有文字時不動。
    pub fn add(&mut self, text: &str, now_ms: u64) -> bool {
        let text = clean(text);
        if text.is_empty() || self.is_full() {
            return false;
        }
        self.notes.push(Note {
            tint: self.blank,
            edited_ms: now_ms,
            text,
        });
        self.at = self.notes.len() - 1;
        true
    }

    /// 刪除目前這一則。
    pub fn delete(&mut self) -> bool {
        if self.at >= self.notes.len() {
            return false;
        }
        let removed = self.notes.remove(self.at);
        self.blank = removed.tint;
        self.at = self.at.min(self.notes.len().saturating_sub(1));
        true
    }

    /// 換到第 `at` 則。
    pub fn show(&mut self, at: usize) -> bool {
        let moved = at < self.notes.len() && at != self.at;
        if moved {
            self.at = at;
        }
        moved
    }

    /// 換到下一則。
    pub fn next(&mut self) -> bool {
        let count = self.notes.len().max(1);
        self.show((self.at + 1) % count)
    }

    /// 目前這一則換成下一種顏色。
    pub fn next_tint(&mut self) -> bool {
        self.paint(self.tint().next());
        true
    }

    /// 設定裡選的顏色；與上次相同時不動。
    pub fn choose(&mut self, tint: Tint) -> bool {
        if self.chosen.replace(tint) == Some(tint) {
            return false;
        }
        self.paint(tint);
        true
    }

    /// 換成示意內容；目前這一則用設定裡選的顏色。
    pub fn sample(&self, wire: &str) -> Self {
        let mut board = Self::from_wire(wire);
        board.chosen = self.chosen;
        if let Some(tint) = self.chosen {
            board.paint(tint);
        }
        board
    }

    fn paint(&mut self, tint: Tint) {
        self.blank = tint;
        if let Some(note) = self.notes.get_mut(self.at) {
            note.tint = tint;
        }
    }

    /// 存進 KV 的格式：第一行是 `v1;目前第幾則;空白顏色;設定顏色`，之後每則一行。
    pub fn to_wire(&self) -> String {
        let mut wire = format!(
            "v1;{};{};{}",
            self.at,
            self.blank.id(),
            self.chosen.map_or("", Tint::id)
        );
        for note in &self.notes {
            let text = note.text.replace('\\', "\\\\").replace('\n', "\\r");
            wire.push('\n');
            let _ = write!(wire, "{};{};{text}", note.tint.id(), note.edited_ms);
        }
        wire
    }

    /// 解析 [`Self::to_wire`]；讀不懂的行略過，不會讓整張卡片失敗。
    pub fn from_wire(wire: &str) -> Self {
        let mut lines = wire.lines();
        let mut head = lines.next().unwrap_or_default().split(';').skip(1);
        let at = head.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let mut tint = || head.next().and_then(Tint::parse);
        let blank = tint().unwrap_or_default();
        let chosen = tint();
        let notes: Vec<Note> = lines
            .filter_map(|line| {
                let mut parts = line.splitn(3, ';');
                let tint = Tint::parse(parts.next()?)?;
                let edited_ms = parts.next()?.parse().ok()?;
                let text = clean(&unescape(parts.next()?));
                (!text.is_empty()).then_some(Note {
                    tint,
                    edited_ms,
                    text,
                })
            })
            .take(MAX_NOTES)
            .collect();
        Self {
            at: at.min(notes.len().saturating_sub(1)),
            notes,
            blank,
            chosen,
        }
    }
}

fn unescape(text: &str) -> String {
    // 大多沒有換行也沒有反斜線
    if !text.contains('\\') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (c, c == '\\') {
            (_, true) => match chars.next() {
                Some('r') => out.push('\n'),
                Some(other) => out.push(other),
                None => {}
            },
            (c, false) => out.push(c),
        }
    }
    out
}

/// 去掉頭尾空白與看不見的控制字元，並限制長度。
fn clean(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .take(MAX_CHARS)
        .collect()
}
