//! 播放位置的時間軸：在某個時刻的位置與前進的速度，之後任何時刻的位置都算得出來。
//!
//! Windows 的播放器大多只在播放、暫停或跳轉時回報一次位置。宿主把那次回報整理成 [`MediaTimeline`]，
//! 以 [`STATE_KEY`] 交給有宣告這個設定鍵的小工具；內容不變就不再送，小工具自己推算目前的秒數。

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

/// 設定鍵：`位置|當時時間|速度|總長|可否跳轉`，沒有時間軸時為 [`NONE`]。
pub const STATE_KEY: &str = "media_timeline_state";

/// 目前沒有時間軸（沒有播放器，或不知道總長）。空字串是設定的預設值，不代表任何狀態。
pub const NONE: &str = "none";

/// 合理的最長內容：有些直播把總長回報成極大值，超過就當成不知道總長。
pub const MAX_LENGTH_MS: u64 = 30 * 24 * 3_600 * 1_000;

/// 正常速度。
pub const NORMAL_RATE: u32 = 1_000;

/// 改變播放位置的宿主動作；`?` 之後是從內容開頭算起的毫秒數。
pub const SEEK_VERB: &str = "media/seek";

/// 解析 `media/seek?<毫秒>`：只接受十進位數字，而且不超過 [`MAX_LENGTH_MS`]。
#[must_use]
pub fn parse_seek(action_path: &str) -> Option<u64> {
    let digits = action_path.strip_prefix(SEEK_VERB)?.strip_prefix('?')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|ms| *ms <= MAX_LENGTH_MS)
}

/// 一段內容的播放位置。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaTimeline {
    /// `at_ms` 當時的位置（毫秒，從內容開頭算起）
    pub position_ms: u64,
    /// 量到 `position_ms` 的時間（UNIX 毫秒）
    pub at_ms: u64,
    /// 前進速度，千分之一為單位（[`NORMAL_RATE`] 為正常速度）；沒有在播放時為 0
    pub rate_permille: u32,
    /// 總長（毫秒）
    pub length_ms: u64,
    /// 播放器接受改變播放位置
    pub can_seek: bool,
}

impl MediaTimeline {
    /// `now_ms`（UNIX 毫秒）當時的位置，不超過總長；時間早於 `at_ms` 時不倒退。
    #[must_use]
    pub const fn position_at(&self, now_ms: u64) -> u64 {
        let elapsed = now_ms.saturating_sub(self.at_ms);
        let moved = elapsed.saturating_mul(self.rate_permille as u64) / NORMAL_RATE as u64;
        let position = self.position_ms.saturating_add(moved);
        if position < self.length_ms {
            position
        } else {
            self.length_ms
        }
    }

    /// 顯示的秒數下一次改變的時間（UNIX 毫秒）；沒有在前進或已到結尾時為 `None`。
    ///
    /// 比正常速度快時固定每秒一次，不隨速度增加重繪次數。
    #[must_use]
    pub fn next_second_at(&self, now_ms: u64) -> Option<u64> {
        let position = self.position_at(now_ms);
        let next = (position / 1_000 + 1) * 1_000;
        if self.rate_permille == 0 || next > self.length_ms {
            return None;
        }
        if self.rate_permille > NORMAL_RATE {
            return Some(now_ms.saturating_add(1_000));
        }
        let wait = next
            .saturating_sub(self.position_ms)
            .saturating_mul(u64::from(NORMAL_RATE))
            .div_ceil(u64::from(self.rate_permille));
        Some(self.at_ms.saturating_add(wait))
    }

    /// 寫成 [`STATE_KEY`] 的值。
    #[must_use]
    pub fn to_wire(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}",
            self.position_ms,
            self.at_ms,
            self.rate_permille,
            self.length_ms,
            u8::from(self.can_seek)
        )
    }

    /// 讀回 [`Self::to_wire`] 的內容；格式不對、沒有總長或數值不合理時為 `None`。
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let mut parts = raw.trim().split('|');
        let mut number = || parts.next()?.parse::<u64>().ok();
        let position_ms = number()?;
        let at_ms = number()?;
        let rate_permille = u32::try_from(number()?).ok()?;
        let length_ms = number()?;
        let can_seek = match number()? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let valid = parts.next().is_none()
            && (1..=MAX_LENGTH_MS).contains(&length_ms)
            && position_ms <= length_ms;
        valid.then_some(Self {
            position_ms,
            at_ms,
            rate_permille,
            length_ms,
            can_seek,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: u64 = 1_800_000_000_000;

    fn playing(position_ms: u64) -> MediaTimeline {
        MediaTimeline {
            position_ms,
            at_ms: AT,
            rate_permille: NORMAL_RATE,
            length_ms: 243_000,
            can_seek: true,
        }
    }

    #[test]
    fn the_position_moves_with_the_clock_and_stops_at_the_end() {
        let t = playing(98_400);
        assert_eq!(t.position_at(AT + 7_000), 105_400);
        assert_eq!(t.position_at(AT - 5_000), 98_400, "時鐘調回去時不倒退");
        assert_eq!(t.position_at(AT + 10_000_000), 243_000);
        assert_eq!(t.position_at(u64::MAX), 243_000);
        let paused = MediaTimeline {
            rate_permille: 0,
            ..t
        };
        assert_eq!(paused.position_at(AT + 60_000), 98_400);
        let double = MediaTimeline {
            rate_permille: 2_000,
            ..t
        };
        assert_eq!(double.position_at(AT + 7_000), 112_400);
    }

    #[test]
    fn the_next_second_lands_exactly_on_a_new_number_once_a_second() {
        for rate_permille in [500, 750, 900, NORMAL_RATE] {
            let t = MediaTimeline {
                rate_permille,
                ..playing(98_437)
            };
            let mut now = AT + 13;
            for _ in 0..50 {
                let shown = t.position_at(now) / 1_000;
                let next = t.next_second_at(now).expect("still playing");
                assert_eq!(t.position_at(next) / 1_000, shown + 1, "{rate_permille}");
                assert_eq!(t.position_at(next - 1) / 1_000, shown, "{rate_permille}");
                now = next;
            }
        }
        // 快轉播放也只有每秒一次
        let fast = MediaTimeline {
            rate_permille: 1_500,
            ..playing(0)
        };
        assert_eq!(fast.next_second_at(AT + 40), Some(AT + 1_040));
        // 暫停與結尾不需要醒來
        let paused = MediaTimeline {
            rate_permille: 0,
            ..playing(0)
        };
        assert_eq!(paused.next_second_at(AT), None);
        assert_eq!(playing(243_000).next_second_at(AT), None);
        assert_eq!(playing(242_500).next_second_at(AT), Some(AT + 500));
    }

    #[test]
    fn a_seek_needs_a_plain_number_within_bounds() {
        assert_eq!(parse_seek("media/seek?0"), Some(0));
        assert_eq!(parse_seek("media/seek?98000"), Some(98_000));
        assert_eq!(parse_seek("media/seek?2592000000"), Some(MAX_LENGTH_MS));
        for bad in [
            "media/seek",
            "media/seek?",
            "media/seek?-1",
            "media/seek?+1",
            "media/seek? 1",
            "media/seek?1 ",
            "media/seek?1.5",
            "media/seek?1e3",
            "media/seek?0x10",
            "media/seek?１２",
            "media/seek?1&2",
            "media/seek?1\n2",
            "media/seek?2592000001",
            "media/seek?99999999999999999999999",
            "media/seeking?1",
            "media/next?1",
        ] {
            assert_eq!(parse_seek(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_wire_form_is_strict() {
        let t = playing(98_400);
        assert_eq!(MediaTimeline::parse(&t.to_wire()), Some(t));
        for bad in [
            "",
            NONE,
            "1|2|3|4",
            "1|2|1000|9000|2",
            "1|2|1000|9000|1|0",
            "-1|2|1000|9000|1",
            "x|2|1000|9000|1",
            "1|2|1000|0|1",
            "9001|2|1000|9000|1",
            "1|2|99999999999|9000|1",
            "1|2|1000|99999999999999|1",
        ] {
            assert_eq!(MediaTimeline::parse(bad), None, "{bad}");
        }
    }
}
