//! 播放位置：宿主只在播放器回報新的位置時送來一條時間軸，兩次之間由這裡推算目前的秒數；
//! 播放器允許時可以拖曳進度條改變位置。
//!
//! `media.position_secs` 一律是卡片上顯示的秒數，已播、剩餘與進度條都從它算出來，不會各走各的。

use deskkit_sdk::media_timeline::MediaTimeline;
use deskkit_sdk::{FlatNodeKind, FlatUiNode, MediaSnapshot, host_open_uri, host_request_wakeup};

use super::NowPlayingMode;

/// 沒有東西要更新時，多久之後才需要再醒來（宿主允許的最長時間）。
pub const IDLE_WAKE_MS: u64 = 60_000;

/// 拖曳播放位置的動作。
pub(super) const SEEK: &str = "media_seek";
/// 滑桿上下各讓出的高度 (DIP)：與純進度條同高，能不能拖曳都不移動其他內容。
const SLIM_PADDING_DIP: f32 = 6.0;
/// 放開之後最多等播放器這麼久，再改為顯示它實際的位置。
const HOLD_MS: u64 = 2_000;
/// 播放器回報的位置與選的差在此以內，就是已經跳過去了。
const NEAR_MS: u64 = 3_000;
/// 推算的位置比顯示的少不到這麼多時停著等它追上，不往回走。
const STEP_BACK_MS: u64 = 2_000;

/// 拖曳進度條的階段。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) enum Scrub {
    /// 沒有在拖
    #[default]
    Idle,
    /// 按住中：顯示手指下的秒數，播放器的回報不拉走它
    Dragging(u32),
    /// 按住時換了曲目或不能再跳轉：放開前不再理會
    Dropped,
    /// 已請播放器跳轉，等它回報
    Released {
        secs: u32,
        /// 最晚等到什麼時候；還不知道現在時間時為 `None`
        until: Option<u64>,
        /// 放開當時的時間軸
        from: MediaTimeline,
    },
}

/// 滑鼠在進度條上的水平比例；格式或範圍不對時為 `None`。
fn ratio(position: &str) -> Option<f32> {
    let (rx, ry) = position.split_once(':')?;
    let part = |raw: &str| {
        let value = raw.parse::<f32>().ok()?;
        (0.0..=1.0).contains(&value).then_some(value)
    };
    part(ry)?;
    part(rx)
}

/// 把拖曳播放位置的滑桿收成進度條的高度。
pub(super) fn slim_seek_bar(nodes: &mut [FlatUiNode]) {
    for node in nodes {
        if matches!(&node.kind, FlatNodeKind::Slider { action_id, .. } if action_id == SEEK) {
            node.style.padding = SLIM_PADDING_DIP;
        }
    }
}

/// 毫秒換成卡片上顯示的秒數。
fn whole_secs(ms: u64) -> u32 {
    u32::try_from(ms / 1_000).unwrap_or(u32::MAX)
}

impl NowPlayingMode {
    /// 卡片是否正在顯示另一個模式：那時照樣記住位置，但不每秒醒來。
    pub fn set_hidden(&mut self, hidden: bool) {
        if self.hidden && !hidden {
            // 還沒畫過，先當作看得到進度
            self.timeline_drawn.set(true);
        }
        self.hidden = hidden;
    }

    /// 宿主送來的時間軸；空字串是設定的預設值，不代表任何狀態。
    pub(super) fn apply_timeline(&mut self, raw: &str) {
        if raw.is_empty() {
            return;
        }
        let next = MediaTimeline::parse(raw);
        let same = matches!((&self.timeline, &next), (Some(a), Some(b)) if a.same_content(b));
        if !same {
            self.drop_scrub();
        }
        let jumped = |timeline: &Option<MediaTimeline>| timeline.map(|t| t.jumps);
        self.may_go_back |= !same || jumped(&self.timeline) != jumped(&next);
        self.timeline = next;
    }

    /// 換了一段內容或不能再跳轉：按住中的這一次作廢，也不再等播放器跳過去。
    const fn drop_scrub(&mut self) {
        self.scrub = match self.scrub {
            Scrub::Dragging(_) | Scrub::Dropped => Scrub::Dropped,
            Scrub::Idle | Scrub::Released { .. } => Scrub::Idle,
        };
    }

    /// 收到一批媒體遙測；回傳畫面是否改變。只有位置改變、而這個尺寸又看不到位置時不重繪。
    pub(super) fn update_media(&mut self, next: Option<&MediaSnapshot>, now_ms: u64) -> bool {
        self.remember_song(next);
        let before = self.media.take();
        self.media = next.cloned();
        let track = |media: &Option<MediaSnapshot>| {
            media
                .as_ref()
                .map(|m| (m.title.clone(), m.artist.clone(), m.source_app.clone()))
        };
        let another = track(&before) != track(&self.media);
        if another || !self.seekable() {
            self.drop_scrub();
        }
        self.may_go_back |= another;
        let shown = |media: &Option<MediaSnapshot>| media.as_ref().map(|m| m.position_secs);
        self.place(now_ms, shown(&before));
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
        let moved = self.place(now_ms, self.media.as_ref().map(|m| m.position_secs));
        self.request_tick(now_ms);
        moved && self.timeline_drawn.get()
    }

    /// 把顯示的秒數移到 `now_ms` 當時的位置，`shown` 是目前卡片上的秒數；回傳秒數是否改變。
    ///
    /// 遙測的時間可能比卡片上次醒來的時間早一點，播放器暫停時回報的位置也常比推算的少一點：
    /// 這種小差距停在原來的秒數，不往回走。
    fn place(&mut self, now_ms: u64, shown: Option<u32>) -> bool {
        if let Some(secs) = self.chosen_secs(now_ms) {
            return self.show_secs(secs);
        }
        let (Some(media), Some(timeline)) = (&self.media, &self.timeline) else {
            return false;
        };
        let ms = if media.is_playing == (timeline.rate_permille > 0) {
            timeline.position_at(now_ms)
        } else {
            // 剛按下播放鍵、播放器還沒回報：停在原來的秒數
            u64::from(media.position_secs) * 1_000
        };
        let may_go_back = std::mem::take(&mut self.may_go_back);
        let held = shown.filter(|secs| {
            let behind = (u64::from(*secs) * 1_000).saturating_sub(ms);
            !may_go_back && (1..STEP_BACK_MS).contains(&behind)
        });
        self.show_secs(held.unwrap_or_else(|| whole_secs(ms)))
    }

    fn show_secs(&mut self, secs: u32) -> bool {
        self.media
            .as_mut()
            .is_some_and(|m| std::mem::replace(&mut m.position_secs, secs) != secs)
    }

    /// 使用者選的秒數：按住時，以及放開後播放器還沒跟上之前。
    fn chosen_secs(&mut self, now_ms: u64) -> Option<u32> {
        match self.scrub {
            Scrub::Idle | Scrub::Dropped => None,
            Scrub::Dragging(secs) => Some(secs),
            Scrub::Released { secs, until, from } => {
                let until = until.unwrap_or_else(|| now_ms.saturating_add(HOLD_MS));
                let arrived = self.timeline.is_none_or(|timeline| {
                    timeline != from
                        && timeline
                            .position_at(now_ms)
                            .abs_diff(u64::from(secs) * 1_000)
                            <= NEAR_MS
                });
                // 等得比上限還久：系統時間往回調過
                let waiting = (1..=HOLD_MS).contains(&until.saturating_sub(now_ms));
                if arrived || !waiting {
                    self.scrub = Scrub::Idle;
                    // 跳過去的位置常比選的早一點：那是自己要求的，不算往回跳
                    self.may_go_back &= !arrived;
                    return None;
                }
                self.scrub = Scrub::Released {
                    secs,
                    until: Some(until),
                    from,
                };
                Some(secs)
            }
        }
    }

    /// 播放器允許改變位置，而且知道總長：進度條才有旋鈕。
    pub(super) fn seekable(&self) -> bool {
        self.timeline.is_some_and(|t| t.can_seek)
            && self.media.as_ref().is_some_and(|m| m.duration_secs > 0)
    }

    /// 進度條上的拖曳：`pos:` 為按住中、`end:` 為放開、`cancel` 為中斷。只有放開才請播放器跳轉。
    /// 回傳是否要重繪。
    pub(super) fn on_seek(&mut self, payload: Option<&str>) -> bool {
        let Some((step, position)) = payload.and_then(|p| p.split_once(':')) else {
            // 中斷：宿主接著會喚醒，那時回到實際的位置
            if payload == Some("cancel") {
                self.scrub = Scrub::Idle;
            }
            return false;
        };
        let target = ratio(position)
            .filter(|_| self.seekable())
            .and_then(|rx| self.secs_at(rx));
        match (step, self.scrub, target) {
            ("pos", Scrub::Idle | Scrub::Dragging(_) | Scrub::Released { .. }, Some(secs)) => {
                self.scrub = Scrub::Dragging(secs);
                self.show_secs(secs)
            }
            ("end", Scrub::Dragging(_), Some(secs)) => {
                let sent = self.timeline.filter(|timeline| {
                    let request = timeline.seek_to(u64::from(secs) * 1_000);
                    host_open_uri(&format!("deskkit-action://{}", request.to_action())).is_ok()
                });
                self.scrub = match sent {
                    Some(from) => Scrub::Released {
                        secs,
                        until: None,
                        from,
                    },
                    None => Scrub::Idle,
                };
                self.show_secs(secs)
            }
            ("end", ..) => {
                self.scrub = Scrub::Idle;
                false
            }
            _ => false,
        }
    }

    /// 進度條上 `rx` 處的秒數；最後一秒留給播放器自己播完，拖到底不會直接跳到下一首。
    fn secs_at(&self, rx: f32) -> Option<u32> {
        let length = self.media.as_ref()?.duration_secs;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let secs = (f64::from(length) * f64::from(rx)).round() as u32;
        Some(secs.min(length.saturating_sub(1)))
    }

    /// 下一次需要醒來的時間：看得到進度而且正在播放時是下一秒，否則不需要。
    pub(super) fn next_tick(&self, now_ms: u64) -> u64 {
        let idle = now_ms.saturating_add(IDLE_WAKE_MS);
        if self.hidden {
            return idle;
        }
        match self.scrub {
            Scrub::Dragging(_) => return idle,
            Scrub::Released { until, .. } => {
                return until.unwrap_or_else(|| now_ms.saturating_add(HOLD_MS));
            }
            Scrub::Idle | Scrub::Dropped => {}
        }
        self.timeline
            .filter(|_| self.is_playing() && self.timeline_drawn.get())
            .and_then(|timeline| timeline.next_second_at(now_ms))
            .map_or(idle, |at| at.min(idle))
    }

    fn request_tick(&self, now_ms: u64) {
        let _ = host_request_wakeup(self.next_tick(now_ms));
    }
}
