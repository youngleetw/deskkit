//! 播放位置：宿主只在播放器回報新的位置時送來一條時間軸，兩次之間由這裡推算目前的秒數。
//!
//! `media.position_secs` 一律是卡片上顯示的秒數，已播、剩餘與進度條都從它算出來，不會各走各的。

use deskkit_sdk::media_timeline::MediaTimeline;
use deskkit_sdk::{MediaSnapshot, host_request_wakeup};

use super::NowPlayingMode;

/// 沒有東西要更新時，多久之後才需要再醒來（宿主允許的最長時間）。
pub const IDLE_WAKE_MS: u64 = 60_000;

/// 毫秒換成卡片上顯示的秒數。
fn whole_secs(ms: u64) -> u32 {
    u32::try_from(ms / 1_000).unwrap_or(u32::MAX)
}

impl NowPlayingMode {
    /// 宿主送來的時間軸；空字串是設定的預設值，不代表任何狀態。
    pub(super) fn apply_timeline(&mut self, raw: &str) {
        if !raw.is_empty() {
            self.timeline = MediaTimeline::parse(raw);
        }
    }

    /// 收到一批媒體遙測；回傳畫面是否改變。只有位置改變、而這個尺寸又看不到位置時不重繪。
    pub(super) fn update_media(&mut self, next: Option<&MediaSnapshot>, now_ms: u64) -> bool {
        let before = self.media.take();
        self.media = next.cloned();
        self.place(now_ms);
        let shown = |media: &Option<MediaSnapshot>| media.as_ref().map(|m| m.position_secs);
        let moved = shown(&before) != shown(&self.media);
        let same_track = match (before, &self.media) {
            (Some(mut old), Some(new)) => {
                old.position_secs = new.position_secs;
                old == *new
            }
            (None, None) => true,
            _ => false,
        };
        self.request_tick(now_ms);
        !same_track || (moved && self.timeline_drawn.get())
    }

    /// 時間到了：秒數往前走；回傳是否要重繪。
    pub(super) fn tick(&mut self, now_ms: u64) -> bool {
        let moved = self.place(now_ms);
        self.request_tick(now_ms);
        moved && self.timeline_drawn.get()
    }

    /// 把顯示的秒數移到 `now_ms` 當時的位置；回傳秒數是否改變。
    fn place(&mut self, now_ms: u64) -> bool {
        let (Some(media), Some(timeline)) = (&mut self.media, &self.timeline) else {
            return false;
        };
        // 剛按下播放鍵、播放器還沒回報：停在原來的秒數
        if media.is_playing != (timeline.rate_permille > 0) {
            return false;
        }
        let secs = whole_secs(timeline.position_at(now_ms));
        std::mem::replace(&mut media.position_secs, secs) != secs
    }

    /// 下一次需要醒來的時間：看得到進度而且正在播放時是下一秒，否則不需要。
    pub(super) fn next_tick(&self, now_ms: u64) -> u64 {
        let idle = now_ms.saturating_add(IDLE_WAKE_MS);
        self.timeline
            .filter(|_| self.is_playing() && self.timeline_drawn.get())
            .and_then(|timeline| timeline.next_second_at(now_ms))
            .map_or(idle, |at| at.min(idle))
    }

    fn request_tick(&self, now_ms: u64) {
        let _ = host_request_wakeup(self.next_tick(now_ms));
    }
}
