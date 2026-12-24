//! 使用者打的時間文字：對話框即時檢查與小工具解析共用同一組純函式，兩邊的判斷不會不一致。
//!
//! 全形數字與冒號（輸入法常見）視同半形；讀不懂時回傳可以直接顯示的說明。

#![forbid(unsafe_code)]

/// 讀不懂一段時間長度時的說明。
pub const DURATION_HELP: &str = "請輸入像 25、3:30 或 1:30:00 的時間";
/// 超過 [`MAX_DURATION_SECS`] 時的說明。
pub const DURATION_TOO_LONG: &str = "最長 23 小時 59 分";
/// 讀不懂一個時刻時的說明。
pub const CLOCK_HELP: &str = "請輸入像 7:30 的時間";
/// 最長的時間長度（23 小時 59 分）。
pub const MAX_DURATION_SECS: u32 = (23 * 60 + 59) * 60;
/// [`ClockText::label`] 的長度上限（字元）。
pub const MAX_CLOCK_LABEL_CHARS: usize = 12;

/// [`parse_clock`] 的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockText {
    /// 當天的第幾分鐘（0–1439）
    pub minute_of_day: u16,
    /// 時間後面的文字；沒有寫時為空字串
    pub label: String,
}

/// 全形數字、冒號與空白改成半形。
fn half_width(text: &str) -> String {
    text.trim()
        .chars()
        .map(|c| match c {
            '\u{FF10}'..='\u{FF19}' => {
                char::from_u32(u32::from(c) - 0xFF10 + u32::from('0')).unwrap_or(c)
            }
            '：' => ':',
            '\u{3000}' => ' ',
            _ => c,
        })
        .collect()
}

/// 只含 1 到 `max_digits` 個數字的整數。
fn number(part: &str, max_digits: usize) -> Option<u32> {
    let ok = (1..=max_digits).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit());
    ok.then(|| part.parse().ok()).flatten()
}

/// 時間長度（秒）：`25`（分）、`3:30`（分:秒）或 `1:30:00`（時:分:秒）。
///
/// # Errors
/// 讀不懂、為零或超過 23 小時 59 分時回傳要顯示給使用者的說明。
pub fn parse_duration(text: &str) -> Result<u32, &'static str> {
    let text = half_width(text);
    let parts: Vec<&str> = text.split(':').map(str::trim).collect();
    let secs = match parts.as_slice() {
        [m] => number(m, 5).map(|m| m * 60),
        [m, s] => number(m, 5)
            .zip(number(s, 2).filter(|s| *s < 60))
            .map(|(m, s)| m * 60 + s),
        [h, m, s] => number(h, 3)
            .zip(number(m, 2).filter(|m| *m < 60))
            .zip(number(s, 2).filter(|s| *s < 60))
            .map(|((h, m), s)| h * 3600 + m * 60 + s),
        _ => None,
    };
    match secs {
        None | Some(0) => Err(DURATION_HELP),
        Some(s) if s > MAX_DURATION_SECS => Err(DURATION_TOO_LONG),
        Some(s) => Ok(s),
    }
}

/// 上午／下午的寫法。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Half {
    Am,
    Pm,
}

const PREFIXES: [(&str, Half); 7] = [
    ("上午", Half::Am),
    ("早上", Half::Am),
    ("凌晨", Half::Am),
    ("下午", Half::Pm),
    ("晚上", Half::Pm),
    ("am", Half::Am),
    ("pm", Half::Pm),
];

/// 開頭的 `am`／`pm`（後面必須是空白或結尾，避免把標籤的第一個字吃掉）。
fn take_suffix(rest: &str) -> (Option<Half>, &str) {
    let trimmed = rest.trim_start();
    let half = match trimmed.get(..2) {
        Some(s) if s.eq_ignore_ascii_case("am") => Half::Am,
        Some(s) if s.eq_ignore_ascii_case("pm") => Half::Pm,
        _ => return (None, rest),
    };
    let after = &trimmed[2..];
    if after.is_empty() || after.starts_with(' ') {
        (Some(half), after)
    } else {
        (None, rest)
    }
}

/// `7:30`、`0730`、`730`、`7` 的時與分。
fn hour_minute(token: &str) -> Option<(u32, u32)> {
    if let Some((h, m)) = token.split_once(':') {
        return number(h, 2).zip(number(m, 2).filter(|_| m.len() == 2));
    }
    match token.len() {
        1 | 2 => number(token, 2).map(|h| (h, 0)),
        3 | 4 if token.is_ascii() => {
            let (h, m) = token.split_at(token.len() - 2);
            number(h, 2).zip(number(m, 2))
        }
        _ => None,
    }
}

/// 時刻與標籤：`7:30`、`07:30`、`0730`、`730`、`7`（= 7:00）、`下午 7:30`、`7:30 pm`；時間後面空一格的
/// 文字是標籤（最多 [`MAX_CLOCK_LABEL_CHARS`] 字，超過的截掉）。
///
/// # Errors
/// 讀不懂時回傳要顯示給使用者的說明。
pub fn parse_clock(text: &str) -> Result<ClockText, &'static str> {
    let text = half_width(text);
    let mut rest = text.as_str();
    let mut half = None;
    for (prefix, value) in PREFIXES {
        let matches = rest
            .get(..prefix.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(prefix));
        if matches {
            half = Some(value);
            rest = rest[prefix.len()..].trim_start();
            break;
        }
    }
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == ':'))
        .unwrap_or(rest.len());
    let (token, mut rest) = rest.split_at(end);
    let (mut hour, minute) = hour_minute(token).ok_or(CLOCK_HELP)?;
    if half.is_none() {
        (half, rest) = take_suffix(rest);
    }
    // 標籤前面一定要有空白：「7:30x」是打錯，不是標籤
    if !(rest.is_empty() || rest.starts_with(' ')) || hour > 23 || minute > 59 {
        return Err(CLOCK_HELP);
    }
    match half {
        Some(Half::Pm) if hour < 12 => hour += 12,
        Some(Half::Am) if hour == 12 => hour = 0,
        Some(Half::Am) if hour > 12 => return Err(CLOCK_HELP),
        _ => {}
    }
    Ok(ClockText {
        minute_of_day: u16::try_from(hour * 60 + minute).map_err(|_| CLOCK_HELP)?,
        label: rest
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_CLOCK_LABEL_CHARS)
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_minutes_then_seconds_then_hours() {
        for (text, secs) in [
            ("25", 1_500),
            (" 3:30 ", 210),
            ("0:05", 5),
            ("90:00", 5_400),
            ("1:30:00", 5_400),
            ("２５", 1_500),
            ("3：30", 210),
            ("1439", MAX_DURATION_SECS),
        ] {
            assert_eq!(parse_duration(text), Ok(secs), "{text}");
        }
        for text in [
            "", "0", "0:00", "abc", "3:60", "1:60:00", "-5", "3:", "1:2:3:4", "2.5",
        ] {
            assert_eq!(parse_duration(text), Err(DURATION_HELP), "{text}");
        }
        for text in ["1440", "24:00:00", "99999"] {
            assert_eq!(parse_duration(text), Err(DURATION_TOO_LONG), "{text}");
        }
    }

    #[test]
    fn clocks_accept_every_documented_form() {
        for (text, minute, label) in [
            ("7:30", 450, ""),
            ("07:30", 450, ""),
            ("0730", 450, ""),
            ("730", 450, ""),
            ("7", 420, ""),
            ("下午 7:30", 1_170, ""),
            ("晚上7:30 吃藥", 1_170, "吃藥"),
            ("7:30 pm", 1_170, ""),
            ("7:30PM 開會", 1_170, "開會"),
            ("12:00 am", 0, ""),
            ("下午 12:15", 735, ""),
            ("7:30 起床", 450, "起床"),
            ("7:30 pmo 會議", 450, "pmo 會議"),
            ("０７：３０　起床", 450, "起床"),
            ("23:59", 1_439, ""),
        ] {
            let parsed = parse_clock(text);
            assert_eq!(
                parsed.as_ref().map(|c| (c.minute_of_day, c.label.as_str())),
                Ok((minute, label)),
                "{text}"
            );
        }
        for text in [
            "",
            "起床",
            "24:00",
            "7:60",
            "7:3",
            "7:30x",
            "上午 13:00",
            "12345",
            "下午",
        ] {
            assert_eq!(parse_clock(text), Err(CLOCK_HELP), "{text}");
        }
        let long = parse_clock("7 一二三四五六七八九十一二三四").map(|c| c.label.chars().count());
        assert_eq!(long, Ok(MAX_CLOCK_LABEL_CHARS));
    }
}
