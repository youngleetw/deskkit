//! 播放中的曲名、創作者與專輯：什麼時候要向播放器重新讀取。
//!
//! 讀取要等播放器回應，所以只在 Windows 通知改變後、換了內容，或太久沒讀時才做；其餘沿用上一次的結果。

use std::time::{Duration, Instant};

/// 沒有任何跡象時多久重讀一次：補上不發通知的播放器。
const MAX_AGE: Duration = Duration::from_secs(30);
/// 改變之後這段時間內照樣每次都讀：有些播放器先通知，過一會兒才填好內容。
const SETTLE: Duration = Duration::from_secs(8);
/// 播放位置倒退超過這麼多（100 奈秒）視為換了內容或跳轉。
const REWOUND: i64 = 20_000_000;

/// 播放器目前的跡象；任何一項改變都表示內容可能換了。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Signs<'a> {
    /// 來源應用程式
    pub(crate) app: &'a str,
    /// 總長與播放位置（100 奈秒）
    pub(crate) length: i64,
    pub(crate) position: i64,
}

/// 曲名等文字與上一次讀取時的情況。
#[derive(Debug, Default)]
pub(crate) struct Names {
    /// `(曲名, 創作者, 專輯)`
    known: Option<([String; 3], Instant)>,
    app: String,
    length: i64,
    position: i64,
    changed_at: Option<Instant>,
}

impl Names {
    /// 取得目前的文字，需要時以 `read` 讀取；`told` 為 Windows 通知過內容改變。
    pub(crate) fn get(
        &mut self,
        signs: Signs<'_>,
        told: bool,
        now: Instant,
        read: impl FnOnce() -> Option<[String; 3]>,
    ) -> Option<[String; 3]> {
        let moved_on = self.app != signs.app
            || self.length != signs.length
            || self.position.saturating_sub(signs.position) > REWOUND;
        if self.app != signs.app {
            self.app = signs.app.to_string();
        }
        self.length = signs.length;
        self.position = signs.position;
        if told || moved_on {
            self.changed_at = Some(now);
        }
        let settling = self
            .changed_at
            .is_some_and(|at| now.saturating_duration_since(at) < SETTLE);
        if !settling
            && let Some((names, at)) = &self.known
            && now.saturating_duration_since(*at) < MAX_AGE
        {
            return Some(names.clone());
        }
        self.known = read().map(|names| (names, now));
        self.known.as_ref().map(|(names, _)| names.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: i64 = 10_000_000;

    /// 每 2 秒取樣一次，回傳讀了幾次。
    fn reads(
        names: &mut Names,
        start: Instant,
        seconds: std::ops::Range<u32>,
        signs: impl Fn(u32) -> (&'static str, i64, i64),
        told_at: Option<u32>,
    ) -> usize {
        let mut count = 0;
        for second in seconds.step_by(2) {
            let (app, length, position) = signs(second);
            let signs = Signs {
                app,
                length,
                position,
            };
            let now = start + Duration::from_secs(second.into());
            let _ = names.get(signs, told_at == Some(second), now, || {
                count += 1;
                Some(["曲".into(), "人".into(), "輯".into()])
            });
        }
        count
    }

    #[test]
    fn a_song_that_just_plays_is_rarely_read_again() {
        let start = Instant::now();
        let mut names = Names::default();
        let play = |s: u32| ("a", 200 * SECOND, i64::from(s) * SECOND);
        assert_eq!(reads(&mut names, start, 0..10, play, None), 4, "剛開始");
        let minute = reads(&mut names, start, 10..70, play, None);
        assert!((1..=2).contains(&minute), "原本每分鐘 30 次：{minute}");
        // 通知之後連讀幾次，等播放器填好內容
        assert_eq!(reads(&mut names, start, 70..90, play, Some(72)), 4);
    }

    #[test]
    fn a_silent_player_is_still_noticed_at_once() {
        let start = Instant::now();
        let song = |s: u32| ("a", 200 * SECOND, (100 + i64::from(s)) * SECOND);
        for next in [
            |s: u32| ("a", 180 * SECOND, i64::from(s) * SECOND),
            |s: u32| ("a", 200 * SECOND, (i64::from(s) - 20) * SECOND),
            |s: u32| ("b", 200 * SECOND, (100 + i64::from(s)) * SECOND),
        ] {
            let mut names = Names::default();
            reads(&mut names, start, 0..20, song, None);
            assert_eq!(reads(&mut names, start, 20..22, song, None), 0);
            assert_eq!(reads(&mut names, start, 22..24, next, None), 1);
        }
    }

    #[test]
    fn a_failed_read_is_not_remembered() {
        let now = Instant::now();
        let mut names = Names::default();
        let signs = Signs {
            app: "",
            length: 0,
            position: 0,
        };
        let song = || Some(["曲".to_string(), String::new(), String::new()]);
        assert!(names.get(signs, false, now, song).is_some());
        let later = now + MAX_AGE;
        assert_eq!(names.get(signs, false, later, || None), None);
        assert_eq!(names.get(signs, false, later, song), song());
    }
}
