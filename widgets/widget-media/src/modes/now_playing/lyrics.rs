//! 歌詞風格：目前這一行放大，前後各行淡一階；內容由 DeskKit 從使用者選的資料夾讀取。

use deskkit_sdk::{
    CARD_PADDING_DIP, FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP, FONT_SECONDARY_MIN_DIP,
    SemanticColor, UiNode, WidgetSize,
};

use super::compact::TALL_KEYS;
use super::large::KEYS;
use super::{NowPlayingMode, SMALL_KEYS, TransportKeys};
use crate::shared::{card, centered, column, label, row, slim_card, wrap_lines, wrap_title};

/// 分隔各行歌詞的字元。
const LINE_BREAK: char = '\u{1f}';

/// 目前有沒有歌詞可以顯示。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Status {
    /// 正在找
    #[default]
    Looking,
    /// 還沒選資料夾
    NoFolder,
    /// 沒有這首歌的檔案
    Missing,
    /// 播放程式不提供播放位置，只能從頭顯示
    Still,
    Following,
}

/// 宿主送來的歌詞：`<狀態>;<目前行>;<各行>`。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Lyrics {
    status: Status,
    /// 目前唱到 `lines` 的第幾行；第一行之前為 `None`
    at: Option<usize>,
    lines: Vec<String>,
}

impl Lyrics {
    pub(super) fn parse(raw: &str) -> Self {
        let mut parts = raw.splitn(3, ';');
        let status = match parts.next() {
            Some("pick") => Status::NoFolder,
            Some("none") => Status::Missing,
            Some("still") => Status::Still,
            Some("ok") => Status::Following,
            _ => Status::Looking,
        };
        Self {
            status,
            at: parts.next().and_then(|at| at.parse().ok()),
            lines: parts
                .next()
                .unwrap_or("")
                .split(LINE_BREAK)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect(),
        }
    }

    /// 確定沒有歌詞；還在找時為 `None`，版面維持上一首的樣子，換歌時才不會跳動。
    pub(super) fn wordless(&self) -> Option<bool> {
        (self.status != Status::Looking).then(|| !self.readable())
    }

    fn readable(&self) -> bool {
        matches!(self.status, Status::Still | Status::Following) && !self.lines.is_empty()
    }
}

/// 歌詞區塊的大小。
#[derive(Debug, Clone, Copy)]
struct Verse {
    width: f32,
    /// 總共幾格、目前行之前留幾格
    slots: usize,
    before: usize,
    /// 每格的高度
    pitch: f32,
    /// 目前行的字級
    size: f32,
    /// 其他行的字級
    rest: f32,
}

/// 高度固定的一格，裡面的文字垂直置中：換行時每一行的位置不變。
fn slot(height: f32, node: Option<UiNode>) -> UiNode {
    // 用兩個空直欄的間距撐高；內距會連左右一起撐開，文字就不貼齊左緣
    let empty = || column(0.0, Vec::new());
    let rod = column(height, vec![empty(), empty()]).with_width(0.0);
    let mut children = vec![rod];
    children.extend(node.map(|node| node.with_flex_share(1.0)));
    row(0.0, children)
}

impl NowPlayingMode {
    /// 歌詞：目前行固定在同一格，長的目前行最多兩行。
    fn verse(&self, look: Verse) -> UiNode {
        let words = &self.lyrics;
        let still = words.status == Status::Still;
        let mut slots: Vec<UiNode> = Vec::with_capacity(look.slots);
        // 還沒開始唱：第一行排在「目前行」的下一格
        let first = words.at.map_or(0, |at| at.saturating_sub(look.before));
        let blank = match words.at {
            _ if still => 0,
            Some(at) => look.before.saturating_sub(at),
            None => look.before + 1,
        };
        let mut used = blank;
        slots.extend((0..blank).map(|_| slot(look.pitch, None)));
        for (index, text) in words.lines.iter().enumerate().skip(first) {
            if used >= look.slots {
                break;
            }
            let distance = match words.at {
                _ if still => 1,
                Some(at) => index.abs_diff(at),
                None => index + 1,
            };
            if distance > 0 {
                let color = if distance == 1 {
                    SemanticColor::Secondary
                } else {
                    SemanticColor::Tertiary
                };
                slots.push(slot(look.pitch, Some(label(text, look.rest, 500, color))));
                used += 1;
                continue;
            }
            let room = (look.slots - used).min(2);
            for line in wrap_lines(text, look.width, look.size, room) {
                slots.push(slot(
                    look.pitch,
                    Some(label(line, look.size, 600, SemanticColor::Primary)),
                ));
                used += 1;
            }
        }
        slots.extend((used..look.slots).map(|_| slot(look.pitch, None)));
        column(0.0, slots)
    }

    /// 沒有歌詞可以顯示時的說明，放在歌詞區中央；矮的卡片靠左，和歌名對齊。
    fn verse_notice(&self, look: Verse) -> UiNode {
        let tall = look.slots > 3;
        let (main_size, more_size) = if look.width > 304.0 {
            (17.0, 13.0)
        } else if look.width > 200.0 {
            (15.0, FONT_SECONDARY_MIN_DIP)
        } else {
            (FONT_BODY_MIN_DIP, FONT_CAPTION_MIN_DIP)
        };
        let lines = |text: &str, size: f32, weight: u16, color: SemanticColor| {
            let mark = if tall { "[center]" } else { "" };
            let (_, lines) = wrap_title(text, look.width, &[size], 2);
            lines
                .into_iter()
                .map(move |line| label(format!("{mark}{line}"), size, weight, color))
        };
        let folder = self.lyrics.status == Status::NoFolder;
        let (main, more) = match self.lyrics.status {
            Status::NoFolder => ("還沒有歌詞資料夾", ""),
            _ if self.media.is_none() => ("播放音樂時在這裡顯示歌詞", ""),
            Status::Looking => ("正在找歌詞…", ""),
            _ => ("找不到這首歌的歌詞", "檔名要是「歌手 - 歌名.lrc」"),
        };
        let mut nodes = vec![UiNode::Spacer];
        // 2×1 只放得下按鈕
        if !folder || look.slots > 2 {
            nodes.extend(lines(main, main_size, 600, SemanticColor::Secondary));
        }
        if !more.is_empty() {
            nodes.extend(lines(more, more_size, 500, SemanticColor::Tertiary));
        }
        if folder {
            let pick = UiNode::Button {
                action_id: "pick_lyrics".to_string(),
                label: "選擇歌詞資料夾".to_string(),
                icon: None,
            }
            .with_size_hint(30.0)
            .with_width(look.width.min(128.0));
            nodes.push(if tall {
                centered(pick)
            } else {
                row(0.0, vec![pick, UiNode::Spacer])
            });
        }
        nodes.push(UiNode::Spacer);
        column(if tall { 6.0 } else { 3.0 }, nodes)
    }

    /// 歌詞或說明，兩者佔同樣的高度，下面的控制鍵不會移動。
    fn verse_area(&self, look: Verse) -> UiNode {
        #[allow(clippy::cast_precision_loss)]
        let height = look.pitch * look.slots as f32;
        if self.lyrics.readable() {
            return self.verse(look);
        }
        slot(height, Some(self.verse_notice(look)))
    }

    /// 播放程式不提供位置時的說明；窄的地方用短的寫法。
    fn still_note(&self, short: bool) -> Option<UiNode> {
        (self.lyrics.status == Status::Still).then(|| {
            label(
                if short {
                    "無播放位置"
                } else {
                    "這個 App 沒有提供播放位置"
                },
                FONT_CAPTION_MIN_DIP,
                500,
                SemanticColor::Tertiary,
            )
        })
    }

    /// 一行：歌名 · 演出者。
    fn song_line(&self) -> UiNode {
        let text = [self.track_title(), self.artist()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        label(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary)
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn render_lyrics(&self, size: WidgetSize, width: f32) -> UiNode {
        match size {
            // 太窄放不下歌詞：封面、歌名與播放鍵
            WidgetSize::Narrow1x2 => self.live_narrow(self.cover(52)),
            WidgetSize::Short2x1 => {
                let words = width - 44.0;
                let body = if self.lyrics.readable() || self.lyrics.status == Status::NoFolder {
                    self.verse_area(Verse {
                        width: words,
                        slots: 2,
                        before: 0,
                        pitch: 20.0,
                        size: FONT_BODY_MIN_DIP,
                        rest: FONT_BODY_MIN_DIP,
                    })
                } else {
                    // 沒有歌詞時仍看得到在播什麼
                    let state = if self.lyrics.status == Status::Missing {
                        "沒有歌詞檔"
                    } else {
                        ""
                    };
                    let mut lines =
                        vec![self.title_block(words, &[14.0, FONT_BODY_MIN_DIP], 1, false)];
                    if state.is_empty() {
                        lines.extend(self.byline(FONT_SECONDARY_MIN_DIP, false));
                    } else {
                        lines.push(label(
                            state,
                            FONT_SECONDARY_MIN_DIP,
                            500,
                            SemanticColor::Tertiary,
                        ));
                    }
                    column(0.0, lines)
                };
                slim_card(
                    0.0,
                    vec![
                        UiNode::Spacer,
                        row(
                            10.0,
                            vec![body.with_flex_share(1.0), self.play_key(34.0, 34.0)],
                        ),
                        UiNode::Spacer,
                    ],
                )
            }
            WidgetSize::Small2x2 => card(
                0.0,
                vec![
                    self.song_line(),
                    UiNode::Spacer,
                    self.verse_area(Verse {
                        width,
                        slots: 3,
                        before: 0,
                        pitch: 22.0,
                        size: 14.0,
                        rest: FONT_BODY_MIN_DIP,
                    }),
                    UiNode::Spacer,
                    centered(self.transport(SMALL_KEYS)),
                ],
            ),
            WidgetSize::Medium4x2 => {
                let words = width - 128.0 - 16.0;
                let mut song = vec![self.song_line().with_flex_share(1.0)];
                song.extend(self.still_note(true));
                let verse = self.verse_area(Verse {
                    width: words,
                    slots: 3,
                    before: 1,
                    pitch: 22.0,
                    size: 16.0,
                    rest: FONT_BODY_MIN_DIP,
                });
                let right = vec![
                    column(0.0, vec![row(8.0, song), verse]),
                    centered(self.transport(TransportKeys {
                        side: 34.0,
                        main: 56.0,
                        gap: 6.0,
                        height: Some(32.0),
                    })),
                ];
                UiNode::HStack {
                    gap: 16.0,
                    padding: CARD_PADDING_DIP,
                    children: vec![self.cover(128), column(8.0, right).with_flex_share(1.0)],
                }
            }
            WidgetSize::Tall2x4 => {
                let mut items = vec![self.title_block(width, &[15.0, 14.0, 13.0], 1, false)];
                items.extend(self.byline(FONT_SECONDARY_MIN_DIP, false));
                items.extend([
                    UiNode::Spacer,
                    self.verse_area(Verse {
                        width,
                        slots: 8,
                        before: 2,
                        pitch: 27.0,
                        size: 16.0,
                        rest: FONT_BODY_MIN_DIP,
                    }),
                    UiNode::Spacer,
                    centered(self.transport(TALL_KEYS)),
                ]);
                card(0.0, items)
            }
            WidgetSize::Large4x4
                if self.media.is_some() && self.wordless && !self.lyrics.readable() =>
            {
                let notice = self.verse_notice(Verse {
                    width,
                    slots: 7,
                    before: 0,
                    pitch: 0.0,
                    size: 0.0,
                    rest: 0.0,
                });
                self.render_large_wordless(width, notice)
            }
            WidgetSize::Large4x4 => {
                let verse = self.verse_area(Verse {
                    width,
                    slots: 7,
                    before: 2,
                    pitch: 24.0,
                    size: 17.0,
                    rest: FONT_BODY_MIN_DIP,
                });
                card(
                    0.0,
                    vec![
                        self.live_header(48, width),
                        UiNode::Spacer,
                        verse,
                        UiNode::Spacer,
                        self.lyrics_foot(),
                    ],
                )
            }
            WidgetSize::XLarge6x4 => {
                let words = width - 150.0 - 24.0;
                let mut right = vec![self.verse_area(Verse {
                    width: words,
                    slots: 7,
                    before: 2,
                    pitch: 38.0,
                    size: 28.0,
                    rest: 20.0,
                })];
                right.push(UiNode::Spacer);
                right.extend(self.still_note(false));
                UiNode::HStack {
                    gap: 24.0,
                    padding: CARD_PADDING_DIP,
                    children: vec![
                        self.live_side(self.cover(150), 150.0),
                        column(0.0, right).with_flex_share(1.0),
                    ],
                }
            }
        }
    }

    /// 歌詞 4×4 的進度條與控制鍵，時間寫在控制鍵兩側；有沒有歌詞都在同一個位置。
    pub(super) fn lyrics_foot(&self) -> UiNode {
        if !self.has_length() {
            return self.large_keys();
        }
        let (elapsed, total) = self.timeline_ends();
        column(
            6.0,
            vec![
                self.progress_bar(),
                row(
                    0.0,
                    vec![
                        row(0.0, vec![Self::time_node(elapsed), UiNode::Spacer])
                            .with_flex_share(1.0),
                        self.transport(KEYS),
                        row(0.0, vec![UiNode::Spacer, Self::time_node(total)]).with_flex_share(1.0),
                    ],
                ),
            ],
        )
    }

    /// 4×4 的控制鍵。
    pub(super) fn large_keys(&self) -> UiNode {
        centered(self.transport(KEYS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_line_is_read_and_junk_is_ignored() {
        let words = Lyrics::parse("ok;1;a; b\u{1f}c");
        assert_eq!(words.lines, ["a; b", "c"]);
        assert_eq!(words.at, Some(1));
        assert!(words.readable());
        for junk in ["", "ok", "ok;0;", "??;1;a", "none;-1;"] {
            assert!(!Lyrics::parse(junk).readable(), "{junk}");
        }
        assert_eq!(Lyrics::parse("ok;-1;a").at, None);
    }
}
