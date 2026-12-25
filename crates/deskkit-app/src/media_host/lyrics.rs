//! 本機歌詞檔（`.lrc`）：在使用者選的資料夾裡找目前這首歌，解析時間，算出該顯示哪幾行。
//!
//! 只讀檔案、不上網、不修改、不記錄檔名與路徑。資料夾規則與相簿相同
//! （見 [`crate::album_host::local_folder`]），只在雲端的檔案不讀，不會觸發下載。

#![forbid(unsafe_code)]

use std::fs;
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use deskkit_common::photo_folder::{needs_download, needs_listing};

/// 子資料夾最多往下幾層。
const MAX_DEPTH: usize = 3;
/// 最多看幾個歌詞檔。
const MAX_FILES: usize = 5_000;
/// 最多看幾個目錄項目（誤選整個磁碟時不會看不完）。
const MAX_ENTRIES: usize = 50_000;
/// 歌詞檔的大小上限。
const MAX_BYTES: u64 = 512 * 1024;
/// 比對檔案內的歌名時只讀開頭。
const HEAD_BYTES: usize = 1_024;
/// 一行最多幾個字。
const MAX_LINE_CHARS: usize = 120;
/// 交給卡片的範圍：目前這一行之前與之後各幾行。
const BEFORE: usize = 4;
const AFTER: usize = 9;
/// 分隔歌詞各行的字元（控制字元，歌詞裡不會有）。
pub const LINE_BREAK: char = '\u{1f}';

/// 一行歌詞與它開始的時間。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub at: Duration,
    pub text: String,
}

/// 比對用的文字：不分大小寫、全形與半形，去掉空白與不能當檔名的字元。
fn plain(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{ff01}'..='\u{ff5e}' => char::from_u32(u32::from(c) - 0xfee0).unwrap_or(c),
            c => c,
        })
        .filter(|c| {
            !c.is_whitespace() && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
        .flat_map(char::to_lowercase)
        .collect()
}

/// UTF-8 或 UTF-16；其他編碼看不出來，回傳 `None`。
fn decode(bytes: &[u8]) -> Option<String> {
    let wide = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = rest.chunks_exact(2).map(|b| unit([b[0], b[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => Some(wide(rest, u16::from_le_bytes)),
        [0xfe, 0xff, rest @ ..] => Some(wide(rest, u16::from_be_bytes)),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8(rest.to_vec()).ok(),
        _ => String::from_utf8(bytes.to_vec()).ok(),
    }
}

/// `mm:ss`、`mm:ss.x`～`mm:ss.xxx`（也接受 `mm:ss:xx`）。
fn time_of(tag: &str) -> Option<Duration> {
    let (minutes, rest) = tag.split_once(':')?;
    let (seconds, part) = rest.split_once(['.', ':']).unwrap_or((rest, ""));
    let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    if !digits(minutes) || !digits(seconds) || !digits(part) || part.len() > 3 {
        return None;
    }
    let millis: u64 = if part.is_empty() {
        0
    } else {
        format!("{part:0<3}").parse().ok()?
    };
    let minutes: u64 = minutes.parse().ok().filter(|m| *m < 1_000)?;
    let seconds: u64 = seconds.parse().ok().filter(|s| *s < 60)?;
    Some(Duration::from_millis(
        (minutes * 60 + seconds) * 1_000 + millis,
    ))
}

/// 拆出一行開頭的所有 `[...]` 與後面的文字。
fn tags(line: &str) -> (Vec<&str>, &str) {
    let mut rest = line.trim_start_matches('\u{feff}').trim();
    let mut out = Vec::new();
    while let Some((tag, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
        out.push(tag.trim());
        rest = after.trim_start();
    }
    (out, rest)
}

/// 檔案裡 `[ti:]`（歌名）或 `[ar:]`（演出者）的內容。
fn tag_value<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines().flat_map(|line| tags(line).0).find_map(|tag| {
        let (key, value) = tag.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

/// 解析成依時間排列的歌詞；沒有時間標記的檔案沒有任何一行。
pub fn parse(text: &str) -> Vec<Line> {
    // 正值表示歌詞要提早出現
    let offset: i64 = tag_value(text, "offset")
        .and_then(|v| v.trim_start_matches('+').parse().ok())
        .unwrap_or(0);
    let mut out = Vec::new();
    for line in text.lines() {
        let (tags, words) = tags(line);
        let words: String = words
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_LINE_CHARS)
            .collect();
        let words = words.trim();
        if words.is_empty() {
            continue;
        }
        for at in tags.into_iter().filter_map(time_of) {
            let shift = Duration::from_millis(offset.unsigned_abs());
            out.push(Line {
                at: if offset < 0 {
                    at + shift
                } else {
                    at.saturating_sub(shift)
                },
                text: words.to_string(),
            });
        }
    }
    out.sort_by_key(|line| line.at);
    out
}

/// 資料夾裡的歌詞檔（由上層往下）。
fn list(folder: PathBuf) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut level = vec![folder];
    let mut seen = 0_usize;
    for _ in 0..=MAX_DEPTH {
        let mut below = Vec::new();
        for folder in &level {
            let Ok(entries) = fs::read_dir(folder) else {
                continue;
            };
            for entry in entries.flatten() {
                seen += 1;
                if seen > MAX_ENTRIES || out.len() >= MAX_FILES {
                    return out;
                }
                let (Ok(kind), Ok(meta)) = (entry.file_type(), entry.metadata()) else {
                    continue;
                };
                // 捷徑不跟著走，避免跑到別的地方
                if kind.is_symlink() {
                    continue;
                }
                let path = entry.path();
                if kind.is_dir() {
                    if !needs_listing(meta.file_attributes()) {
                        below.push(path);
                    }
                } else if path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("lrc"))
                    && meta.len() <= MAX_BYTES
                    && !needs_download(meta.file_attributes())
                {
                    out.push(path);
                }
            }
        }
        if below.is_empty() {
            break;
        }
        below.sort();
        level = below;
    }
    out
}

fn head(path: &Path) -> Option<String> {
    let mut bytes = Vec::with_capacity(HEAD_BYTES);
    fs::File::open(path)
        .ok()?
        .take(HEAD_BYTES as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    // 只讀了開頭：最後一個字可能被切斷
    let end = match std::str::from_utf8(&bytes) {
        Err(err) if err.error_len().is_none() => err.valid_up_to(),
        _ => bytes.len(),
    };
    decode(&bytes[..end])
}

/// 找出這首歌的歌詞：先比檔名（`歌手 - 歌名`、`歌名`），再比檔案裡的 `[ar:]`／`[ti:]`。
/// 找不到、讀不懂或沒有時間標記時回傳空的清單。只在背景執行緒呼叫。
pub fn find(folder: &Path, title: &str, artist: &str) -> Vec<Line> {
    let Ok(folder) = crate::album_host::local_folder(folder) else {
        return Vec::new();
    };
    find_in(folder, title, artist)
}

fn find_in(folder: PathBuf, title: &str, artist: &str) -> Vec<Line> {
    let (title, artist) = (plain(title), plain(artist));
    if title.is_empty() {
        return Vec::new();
    }
    let full = format!("{artist}-{title}");
    let files = list(folder);
    let named = |wanted: &str| {
        files.iter().find(|path| {
            path.file_stem()
                .is_some_and(|stem| plain(&stem.to_string_lossy()) == wanted)
        })
    };
    let by_tags = || {
        files.iter().find(|path| {
            head(path).is_some_and(|text| {
                let same = |name: &str, wanted: &str| {
                    tag_value(&text, name).map(|value| plain(value) == wanted)
                };
                same("ti", &title) == Some(true)
                    && (artist.is_empty() || same("ar", &artist) == Some(true))
            })
        })
    };
    named(&full)
        .or_else(|| named(&title))
        .or_else(by_tags)
        .and_then(|path| fs::read(path).ok())
        .and_then(|bytes| decode(&bytes))
        .map(|text| parse(&text))
        .unwrap_or_default()
}

/// `position` 時唱到第幾行；第一行之前為 `None`。
pub fn current(lines: &[Line], position: Duration) -> Option<usize> {
    lines
        .partition_point(|line| line.at <= position)
        .checked_sub(1)
}

/// 交給卡片的內容：`<目前行在清單中的位置，還沒開始為 -1>;<各行>`。
pub fn window(lines: &[Line], at: Option<usize>) -> String {
    let from = at.map_or(0, |at| at.saturating_sub(BEFORE));
    let to = (at.map_or(0, |at| at + 1) + AFTER).min(lines.len());
    let text: Vec<&str> = lines
        .get(from..to)
        .unwrap_or_default()
        .iter()
        .map(|line| line.text.as_str())
        .collect();
    let place = at.map_or_else(|| "-1".to_string(), |at| (at - from).to_string());
    format!("{place};{}", text.join(&LINE_BREAK.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<(u64, String)> {
        parse(text)
            .into_iter()
            .map(|l| (u64::try_from(l.at.as_millis()).unwrap_or(0), l.text))
            .collect()
    }

    #[test]
    fn every_time_form_is_read_and_sorted() {
        let text = "[ti:Song]\n[00:12.5][01:02.25]副歌\n[00:03]第一行\n[00:20:40]b = c\n[00:30.00]\n[bad]x\n[0:61.0]x\nno tag";
        assert_eq!(
            lines(text),
            vec![
                (3_000, "第一行".to_string()),
                (12_500, "副歌".to_string()),
                (20_400, "b = c".to_string()),
                (62_250, "副歌".to_string()),
            ]
        );
    }

    #[test]
    fn the_offset_moves_every_line() {
        assert_eq!(lines("[offset:+500]\n[00:02.00]a")[0].0, 1_500);
        assert_eq!(lines("[offset:-500]\n[00:02.00]a")[0].0, 2_500);
        assert_eq!(lines("[offset:9000]\n[00:02.00]a")[0].0, 0);
    }

    #[test]
    fn the_current_line_follows_the_position() {
        let lines = parse("[00:01.00]a\n[00:02.00]b\n[00:03.00]c");
        let at = |ms| current(&lines, Duration::from_millis(ms));
        assert_eq!(
            [at(0), at(1_000), at(2_999), at(9_000)],
            [None, Some(0), Some(1), Some(2)]
        );
        assert_eq!(window(&lines, at(0)), "-1;a\u{1f}b\u{1f}c");
        assert_eq!(window(&lines, at(2_500)), "1;a\u{1f}b\u{1f}c");
        let many: Vec<String> = (0..30).map(|i| format!("[00:{i:02}.00]{i}")).collect();
        let many = parse(&many.join("\n"));
        let shown = window(&many, Some(20));
        assert!(shown.starts_with("4;16\u{1f}17"), "{shown}");
        assert!(shown.ends_with("\u{1f}29"), "{shown}");
        assert_eq!(window(&[], None), "-1;");
    }

    #[test]
    fn files_are_matched_by_name_then_by_their_tags() {
        let dir = std::env::temp_dir().join(format!("deskkit-lyrics-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("more")).expect("dir");
        let write = |name: &str, bytes: &[u8]| fs::write(dir.join(name), bytes).expect("write");
        write("The Artist - Song One.lrc", "[00:01.00]full".as_bytes());
        write("song one.lrc", "[00:01.00]title".as_bytes());
        write(
            "more/x1.LRC",
            "[ti:標籤 歌]\n[ar:某人]\n[00:01.00]tag".as_bytes(),
        );
        write("Song Two.txt", "[00:01.00]txt".as_bytes());
        let mut wide = vec![0xff, 0xfe];
        wide.extend("[00:01.00]寬".encode_utf16().flat_map(u16::to_le_bytes));
        write("wide.lrc", &wide);
        write("broken.lrc", &[b'[', 0xa4, 0xa4, b']']);
        let got = |title: &str, artist: &str| {
            find_in(dir.clone(), title, artist)
                .first()
                .map(|l| l.text.clone())
        };
        let some = |t: &str| Some(t.to_string());
        assert_eq!(got("Song One", "the artist"), some("full"));
        assert_eq!(got("ＳＯＮＧ One", "someone else"), some("title"));
        assert_eq!(got("標籤歌", "某人"), some("tag"));
        assert_eq!(got("標籤歌", "別人"), None);
        assert_eq!(got("Song Two", ""), None);
        assert_eq!(got("wide", ""), some("寬"));
        assert_eq!(got("broken", ""), None);
        assert_eq!(got("", ""), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn network_folders_are_never_opened() {
        let shared = find(Path::new(r"\\203.0.113.5\share"), "a", "b");
        assert_eq!(shared.len(), 0);
    }
}
