//! 把播放器回報的位置變成會前進的時間軸（純邏輯，不碰 Windows）。
//!
//! Windows 給的是「某個時間點的位置」，多數播放器只在播放、暫停或跳轉時更新。這裡記住上一次的回報：
//! 回報沒有變就沿用原本的起點繼續往前算，變了才重新對準。播放器的時間戳記不一定可信
//! （沒有填、停在 1601 年、填到未來或舊得不合理），這時從第一次看到這個回報的時刻開始算。

#![forbid(unsafe_code)]

use std::time::Instant;

use deskkit_common::media_timeline::{
    MAX_LENGTH_MS, MediaTimeline, NORMAL_RATE, SeekRequest, track_token,
};

/// 2000-01-01 的 UNIX 毫秒：更早的時間戳記是沒有填。
const OLDEST_STAMP_MS: u64 = 946_684_800_000;
/// 播放器的時鐘比這裡快這麼多以內，視為剛剛才更新。
const STAMP_AHEAD_MS: u64 = 2_000;
/// 依時間戳記推算會超過結尾這麼多，就不相信它。
const PAST_END_MS: u64 = 5_000;
/// 新的回報與推算的位置差距在此以內，視為同一條時間軸，不重新對準。
const SAME_LINE_MS: u64 = 300;
/// 換曲時，回報的位置仍接著上一首往前（差距在此以內），是播放器還沒更新。
const LINGER_MS: u64 = 3_000;
/// 系統時間與單調時鐘差這麼多，代表系統時間被調整過。
const CLOCK_STEP_MS: u64 = 1_000;

/// 播放器回報的時間軸原始值（100 奈秒刻度；`updated_ms` 為 UNIX 毫秒）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RawTimeline {
    pub start: i64,
    pub end: i64,
    pub position: i64,
    pub updated_ms: Option<u64>,
}

impl RawTimeline {
    fn length_ms(&self) -> u64 {
        let length = ticks_to_ms(self.end.saturating_sub(self.start));
        if length > MAX_LENGTH_MS { 0 } else { length }
    }

    fn position_ms(&self) -> u64 {
        ticks_to_ms(self.position.saturating_sub(self.start))
    }
}

fn ticks_to_ms(ticks: i64) -> u64 {
    u64::try_from(ticks / 10_000).unwrap_or(0)
}

/// 跳轉時要交給播放器的刻度；`track` 是現在這一段的代號，不是要求的那一段或不知道總長時為 `None`。
/// `range` 是播放器允許跳轉的範圍，沒有填（兩者相同）時只以頭尾為界。
pub(crate) fn seek_target(
    raw: &RawTimeline,
    range: (i64, i64),
    track: u64,
    request: &SeekRequest,
) -> Option<i64> {
    if raw.length_ms() == 0 || !request.is_for(track, raw.length_ms()) {
        return None;
    }
    let offset = i64::try_from(request.position_ms)
        .ok()?
        .checked_mul(10_000)?;
    let target = raw.start.checked_add(offset)?.min(raw.end);
    let (min, max) = range;
    Some(if min < max {
        target.clamp(min, max)
    } else {
        target
    })
}

/// `WinRT` `DateTime.UniversalTime`（1601 年起的 100 奈秒）換成 UNIX 毫秒；沒有填或早於 2000 年時為 `None`。
pub(crate) fn stamp_to_unix_ms(universal_time: i64) -> Option<u64> {
    /// 1601-01-01 到 1970-01-01
    const EPOCH_GAP: i64 = 116_444_736_000_000_000;
    u64::try_from(universal_time.checked_sub(EPOCH_GAP)? / 10_000)
        .ok()
        .filter(|ms| *ms >= OLDEST_STAMP_MS)
}

/// 播放速度：沒有回報、為 0 或不合理時當成正常速度（許多播放器從不填這個值）。
fn clean_rate(rate: Option<f64>) -> u32 {
    let Some(rate) = rate.filter(|r| r.is_finite() && *r > 0.0) else {
        return NORMAL_RATE;
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let permille = (rate.clamp(0.1, 16.0) * f64::from(NORMAL_RATE)).round() as u32;
    permille
}

/// 一次讀取的內容。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Reading<'a> {
    pub app: &'a str,
    pub title: &'a str,
    pub raw: RawTimeline,
    pub playing: bool,
    pub rate: Option<f64>,
    /// 播放器說可以改變位置
    pub seekable: bool,
}

/// 目前的起點。
#[derive(Debug)]
struct Anchor {
    app: String,
    title: String,
    raw: RawTimeline,
    rate: u32,
    length_ms: u64,
    position_ms: u64,
    since: Instant,
    at_ms: u64,
    /// 換曲之後播放器還沒回報新的位置：總長可能是上一首的，不能跳轉
    stale: bool,
    /// 播放器回報過幾次往回跳
    jumps: u32,
}

impl Anchor {
    /// 單調時鐘上 `now` 的位置：不受系統時間調整影響。
    fn position(&self, now: Instant) -> u64 {
        let elapsed =
            u64::try_from(now.saturating_duration_since(self.since).as_millis()).unwrap_or(0);
        let moved = elapsed.saturating_mul(u64::from(self.rate)) / u64::from(NORMAL_RATE);
        let position = self.position_ms.saturating_add(moved);
        if self.length_ms > 0 {
            position.min(self.length_ms)
        } else {
            position
        }
    }

    /// 系統時間往前或往後調過。
    fn clock_stepped(&self, now: Instant, now_ms: u64) -> bool {
        let elapsed =
            u64::try_from(now.saturating_duration_since(self.since).as_millis()).unwrap_or(0);
        self.at_ms.saturating_add(elapsed).abs_diff(now_ms) > CLOCK_STEP_MS
    }
}

/// 目前播放器的時間軸。
#[derive(Debug, Default)]
pub(crate) struct MediaClock {
    anchor: Option<Anchor>,
    /// 拒絕過跳轉的那一段（代號）：換一首之前不再提供
    refused: Option<u64>,
}

impl MediaClock {
    /// 沒有播放器或停止讀取：下一次從頭開始。
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// 播放器拒絕在 `track` 這一段跳轉：這一首不再顯示可以拖曳。
    pub(crate) const fn refuse_seek(&mut self, track: u64) {
        self.refused = Some(track);
    }

    /// 記下一次讀取，回傳時間軸；總長未知時 `length_ms` 為 0。
    pub(crate) fn observe(
        &mut self,
        reading: Reading<'_>,
        now: Instant,
        now_ms: u64,
    ) -> MediaTimeline {
        let rate = if reading.playing {
            clean_rate(reading.rate)
        } else {
            0
        };
        let length_ms = reading.raw.length_ms();
        // 曲名晚一步才到不算換曲
        let same_track = self.anchor.as_ref().is_some_and(|a| {
            a.app == reading.app && (a.title == reading.title || a.title.is_empty())
        });
        let (position_ms, stale) = self.place(&reading, same_track, rate, now, now_ms);

        // 播放器給的位置比上一次給的小，算到現在也落後，才是真的往回跳
        let jumps = self.anchor.as_ref().map_or(0, |a| {
            let back = same_track
                && reading.raw.position_ms() + SAME_LINE_MS < a.raw.position_ms()
                && position_ms + SAME_LINE_MS < a.position(now);
            a.jumps.wrapping_add(u32::from(back))
        });

        let keeps = |a: &Anchor| {
            same_track
                && a.rate == rate
                && a.length_ms == length_ms
                && a.stale == stale
                && a.position(now).abs_diff(position_ms) <= if rate == 0 { 0 } else { SAME_LINE_MS }
                && !a.clock_stepped(now, now_ms)
        };
        let anchor = match self.anchor.take() {
            Some(kept) if keeps(&kept) => Anchor {
                raw: reading.raw,
                title: reading.title.to_string(),
                ..kept
            },
            _ => Anchor {
                app: reading.app.to_string(),
                title: reading.title.to_string(),
                raw: reading.raw,
                rate,
                length_ms,
                position_ms,
                since: now,
                at_ms: now_ms,
                stale,
                jumps,
            },
        };
        let track = track_token(&anchor.app, &anchor.title);
        self.refused = self.refused.filter(|refused| *refused == track);
        let timeline = MediaTimeline {
            position_ms: anchor.position_ms,
            at_ms: anchor.at_ms,
            rate_permille: anchor.rate,
            length_ms: anchor.length_ms,
            can_seek: reading.seekable
                && anchor.length_ms > 0
                && !anchor.stale
                && self.refused.is_none(),
            track,
            jumps: anchor.jumps,
        };
        self.anchor = Some(anchor);
        timeline
    }

    /// 現在的位置，以及它是不是還在等播放器回報新的一首。
    fn place(
        &self,
        reading: &Reading<'_>,
        same_track: bool,
        rate: u32,
        now: Instant,
        now_ms: u64,
    ) -> (u64, bool) {
        let raw = reading.raw;
        let clamp = |ms: u64| match raw.length_ms() {
            0 => ms,
            length => ms.min(length),
        };
        let Some(last) = &self.anchor else {
            return (clamp(from_stamp(&raw, rate, now_ms, true)), false);
        };
        let expected = last.position(now);
        if same_track && last.raw == raw {
            // 播放器沒有新的回報：接著算。暫停停在推算的位置，繼續播放時從那裡往前
            return (clamp(expected), last.stale);
        }
        if same_track {
            // 位置變了、時間戳記卻沒變：時間戳記不是這個位置的
            let fresh_stamp = last.raw.updated_ms != raw.updated_ms;
            return (clamp(from_stamp(&raw, rate, now_ms, fresh_stamp)), false);
        }
        let position = clamp(from_stamp(&raw, rate, now_ms, true));
        let same_length = last.raw.length_ms() == raw.length_ms();
        let lingers = last.app == reading.app
            && (last.raw == raw
                || (same_length
                    && expected > LINGER_MS
                    && position.abs_diff(expected) < LINGER_MS));
        if lingers {
            (0, true)
        } else {
            (position, false)
        }
    }
}

/// 回報的位置加上之後經過的時間；時間戳記不可信時就是回報的位置。
fn from_stamp(raw: &RawTimeline, rate: u32, now_ms: u64, trust: bool) -> u64 {
    let position = raw.position_ms();
    let Some(updated) = raw
        .updated_ms
        .filter(|at| trust && *at <= now_ms.saturating_add(STAMP_AHEAD_MS))
    else {
        return position;
    };
    let elapsed = now_ms.saturating_sub(updated);
    let moved = elapsed.saturating_mul(u64::from(rate)) / u64::from(NORMAL_RATE);
    let reached = position.saturating_add(moved);
    let length = raw.length_ms();
    if length > 0 && reached > length.saturating_add(PAST_END_MS) {
        position
    } else {
        reached
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const NOW_MS: u64 = 1_800_000_000_000;

    /// 測試用的播放器與兩個時鐘。
    struct Player {
        clock: MediaClock,
        start: Instant,
        elapsed: u64,
        wall_step: i64,
        title: &'static str,
        raw: RawTimeline,
        playing: bool,
        rate: Option<f64>,
    }

    fn raw(position_s: i64, length_s: i64, updated_ms: Option<u64>) -> RawTimeline {
        RawTimeline {
            start: 0,
            end: length_s * 10_000_000,
            position: position_s * 10_000_000,
            updated_ms,
        }
    }

    impl Player {
        fn new(raw: RawTimeline) -> Self {
            Self {
                clock: MediaClock::default(),
                start: Instant::now(),
                elapsed: 0,
                wall_step: 0,
                title: "A",
                raw,
                playing: true,
                rate: Some(1.0),
            }
        }

        fn wall(&self) -> u64 {
            (NOW_MS + self.elapsed).saturating_add_signed(self.wall_step)
        }

        fn read(&mut self) -> MediaTimeline {
            let reading = Reading {
                app: "app",
                title: self.title,
                raw: self.raw,
                playing: self.playing,
                rate: self.rate,
                seekable: true,
            };
            let now = self.start + Duration::from_millis(self.elapsed);
            self.clock.observe(reading, now, self.wall())
        }

        /// 過了 `ms` 之後讀一次，回傳目前的位置（秒）。
        fn after(&mut self, ms: u64) -> u64 {
            self.elapsed += ms;
            let line = self.read();
            line.position_at(self.wall()) / 1_000
        }
    }

    #[test]
    fn a_position_reported_once_keeps_advancing() {
        // 播放器在 8 秒前回報 30 秒，之後不再更新
        let mut p = Player::new(raw(30, 243, Some(NOW_MS - 8_000)));
        assert_eq!(p.after(0), 38);
        let first = p.read();
        for step in 1..=20 {
            assert_eq!(p.after(2_000), 38 + step * 2);
            // 時間軸沒有變：不必重送給小工具
            assert_eq!(p.read(), first);
        }
        assert_eq!(p.after(10_000_000), 243, "不超過總長");
    }

    #[test]
    fn pausing_stops_where_it_was_and_resuming_continues_from_there() {
        let mut p = Player::new(raw(30, 243, Some(NOW_MS)));
        assert_eq!(p.after(10_000), 40);
        // 播放器只改狀態，不更新位置
        p.playing = false;
        assert_eq!(p.after(0), 40);
        assert_eq!(p.after(60_000), 40);
        assert_eq!(p.read().rate_permille, 0);
        p.playing = true;
        assert_eq!(p.after(0), 40);
        assert_eq!(p.after(5_000), 45);
        // 暫停時回報了位置：以回報的為準，不加上暫停期間
        p.playing = false;
        p.raw = raw(46, 243, Some(p.wall() - 1_000));
        assert_eq!(p.after(30_000), 46);
        p.raw = raw(120, 243, Some(p.wall()));
        assert_eq!(p.after(1_000), 120, "暫停中跳轉");
    }

    #[test]
    fn the_playback_rate_is_used_when_it_makes_sense() {
        for (rate, wanted) in [
            (Some(1.5), 45),
            (Some(0.5), 35),
            (None, 40),
            (Some(0.0), 40),
            (Some(-1.0), 40),
            (Some(f64::NAN), 40),
        ] {
            let mut p = Player::new(raw(30, 243, Some(NOW_MS)));
            p.rate = rate;
            assert_eq!(p.after(0), 30, "{rate:?}");
            assert_eq!(p.after(10_000), wanted, "{rate:?}");
        }
        // 途中換速度：從目前的位置接著算
        let mut p = Player::new(raw(30, 243, Some(NOW_MS)));
        assert_eq!(p.after(10_000), 40);
        p.rate = Some(2.0);
        assert_eq!(p.after(0), 40);
        assert_eq!(p.after(5_000), 50);
    }

    #[test]
    fn unusable_timestamps_count_from_the_first_sight() {
        assert_eq!(stamp_to_unix_ms(0), None);
        assert_eq!(stamp_to_unix_ms(-5), None);
        assert_eq!(stamp_to_unix_ms(i64::MIN), None);
        assert_eq!(stamp_to_unix_ms(1), None, "1601 年");
        assert_eq!(
            stamp_to_unix_ms(116_444_736_000_000_000 + 18_000_000_000_000_000),
            Some(NOW_MS)
        );
        // 沒有填、一小時後、一天前（早就播完了）
        for stamp in [None, Some(NOW_MS + 3_600_000), Some(NOW_MS - 86_400_000)] {
            let mut p = Player::new(raw(30, 243, stamp));
            assert_eq!(p.after(0), 30, "{stamp:?}");
            assert_eq!(p.after(7_000), 37, "{stamp:?}");
        }
        // 播放器的時鐘快一點點：不倒退
        let mut p = Player::new(raw(30, 243, Some(NOW_MS + 900)));
        assert_eq!(p.after(0), 30);
        // 只更新位置、時間戳記一直是舊的
        let mut p = Player::new(raw(30, 243, Some(NOW_MS - 20_000)));
        assert_eq!(p.after(0), 50);
        p.raw.position = 90 * 10_000_000;
        assert_eq!(p.after(1_000), 90);
    }

    #[test]
    fn a_new_track_never_starts_at_the_old_position() {
        let mut p = Player::new(raw(30, 243, Some(NOW_MS)));
        assert_eq!(p.after(60_000), 90);
        assert!(p.read().can_seek);
        // 曲名先換，位置與總長還是上一首的
        p.title = "B";
        assert_eq!(p.after(100), 0);
        assert!(!p.read().can_seek, "總長可能是上一首的");
        assert_eq!(p.after(2_000), 2);
        // 播放器更新了
        p.raw = raw(0, 180, Some(p.wall() - 1_000));
        assert_eq!(p.after(0), 1);
        let line = p.read();
        assert_eq!((line.length_ms, line.can_seek), (180_000, true));

        // 舊位置剛好又更新過一次，仍是上一首的
        let mut p = Player::new(raw(30, 243, Some(NOW_MS)));
        assert_eq!(p.after(60_000), 90);
        p.title = "B";
        p.raw = raw(91, 243, Some(p.wall()));
        assert_eq!(p.after(1_000), 0);
        // 曲名晚到不算換曲
        let mut p = Player::new(raw(30, 243, Some(NOW_MS)));
        p.title = "";
        assert_eq!(p.after(10_000), 40);
        p.title = "A";
        assert_eq!(p.after(1_000), 41);
        assert!(p.read().can_seek);
    }

    #[test]
    fn changing_the_system_time_does_not_move_the_position() {
        for step in [3_600_000, -3_600_000] {
            let mut p = Player::new(raw(30, 243, Some(NOW_MS)));
            assert_eq!(p.after(5_000), 35);
            p.wall_step = step;
            assert_eq!(p.after(2_000), 37, "{step}");
            assert_eq!(p.after(2_000), 39, "{step}");
        }
    }

    #[test]
    fn frequent_reports_keep_one_steady_line_and_a_seek_moves_it() {
        let mut p = Player::new(raw(30, 243, Some(NOW_MS)));
        let first = p.read();
        // 每秒回報一次，帶著少許誤差
        for second in 1..=10_i64 {
            p.elapsed += 1_000;
            p.raw = raw(30 + second, 243, Some(p.wall() - 120));
            assert_eq!(p.read(), first);
        }
        p.raw = raw(200, 243, Some(p.wall()));
        assert_eq!(p.after(0), 200);
    }

    #[test]
    fn a_refused_seek_hides_the_knob_until_the_next_track() {
        let mut p = Player::new(raw(30, 243, Some(NOW_MS)));
        let line = p.read();
        assert!(line.can_seek);
        // 上一首的拒絕晚到：與這一首無關
        p.clock.refuse_seek(line.track ^ 1);
        assert!(p.read().can_seek);
        p.clock.refuse_seek(line.track);
        assert_eq!(p.after(5_000), 35);
        assert!(!p.read().can_seek);
        p.title = "B";
        p.raw = raw(0, 180, Some(p.wall()));
        assert!(p.read().can_seek);
        p.title = "A";
        p.raw = raw(0, 243, Some(p.wall()));
        assert!(p.read().can_seek);
    }

    #[test]
    fn a_seek_stays_inside_what_the_player_allows() {
        let line = RawTimeline {
            start: 100_000_000,
            ..raw(0, 70, None)
        };
        let target = |range, position_ms| {
            let request = SeekRequest {
                position_ms,
                track: 7,
                length_ms: 60_000,
            };
            seek_target(&line, range, 7, &request)
        };
        assert_eq!(target((0, 0), 0), Some(100_000_000));
        assert_eq!(target((0, 0), 5_000), Some(150_000_000));
        assert_eq!(target((0, 0), 900_000), Some(700_000_000));
        let range = (200_000_000, 300_000_000);
        assert_eq!(target(range, 5_000), Some(200_000_000));
        assert_eq!(target(range, 50_000), Some(300_000_000));
        assert_eq!(target((0, 0), u64::MAX), None);
    }

    /// 放開之後才換歌或換播放器：不可以把新的一段跳走。
    #[test]
    fn a_seek_for_another_track_or_player_is_dropped() {
        let mut p = Player::new(raw(30, 243, Some(NOW_MS)));
        let request = p.read().seek_to(98_000);
        let target =
            |line: MediaTimeline, raw: &RawTimeline| seek_target(raw, (0, 0), line.track, &request);
        assert_eq!(target(p.read(), &p.raw), Some(980_000_000));
        p.title = "B";
        assert_eq!(target(p.read(), &p.raw), None, "另一首一樣長的");
        p.title = "A";
        p.raw = raw(0, 180, Some(NOW_MS));
        assert_eq!(target(p.read(), &p.raw), None, "同名但不一樣長");
        p.raw = raw(0, 0, None);
        assert_eq!(target(p.read(), &p.raw), None, "不知道總長");
        let other_player = track_token("other", "A");
        let same = raw(30, 243, Some(NOW_MS));
        assert_eq!(seek_target(&same, (0, 0), other_player, &request), None);
    }

    /// 回報慢了一點與真的往回跳要分得出來：卡片只在後者往回走。
    #[test]
    fn only_a_reported_step_back_counts_as_a_jump() {
        let mut p = Player::new(raw(30, 243, Some(NOW_MS)));
        assert_eq!(p.after(10_000), 40);
        // 暫停時回報的位置比推算的少一秒
        p.playing = false;
        p.raw = raw(39, 243, Some(p.wall()));
        assert_eq!(p.after(0), 39);
        assert_eq!(p.read().jumps, 0);
        // 同一條線改用較早的起點回報
        p.playing = true;
        p.raw = raw(41, 243, Some(p.wall()));
        assert_eq!(p.after(5_000), 46);
        p.raw = raw(36, 243, Some(p.wall() - 10_000));
        assert_eq!(p.after(0), 46);
        assert_eq!(p.read().jumps, 0);
        // 使用者在播放器裡往回一秒
<<<<<<< HEAD
        p.raw = raw(35, 243, Some(p.wall() - 10_000));
=======
        p.raw = raw(34, 243, Some(p.wall() - 11_000));
>>>>>>> p12-media-seek
        assert_eq!(p.after(0), 45);
        assert_eq!(p.read().jumps, 1);
        assert_eq!(p.after(5_000), 50);
        assert_eq!(p.read().jumps, 1);
    }

    #[test]
    fn a_stream_without_a_length_has_no_timeline() {
        for end in [0, -10, i64::MAX] {
            let mut p = Player::new(RawTimeline {
                end,
                ..raw(12, 0, Some(NOW_MS))
            });
            let line = p.read();
            assert_eq!((line.length_ms, line.can_seek), (0, false), "{end}");
        }
        // 起點不是 0 的內容從起點算
        let mut p = Player::new(RawTimeline {
            start: 100_000_000,
            end: 700_000_000,
            position: 250_000_000,
            updated_ms: Some(NOW_MS),
        });
        assert_eq!(p.after(3_000), 18);
        assert_eq!(p.read().length_ms, 60_000);
    }
}
