//! 播放中媒體的細節：精確的播放位置與專輯封面，只有需要的卡片在桌面上時才讀。
//!
//! 位置供歌詞換行使用：Windows 只在播放器回報時更新位置，之間由最後一次回報的時間推算。
//! 封面是播放器交給 Windows 的縮圖，只留在記憶體，換歌或沒有卡片要用時丟掉。

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// 封面檔案的大小上限。
pub(crate) const MAX_COVER_BYTES: u32 = 8 * 1024 * 1024;
/// 同一首歌最多讀幾次封面：播放器常常先回報歌名，稍後才換封面。
const COVER_TRIES: u8 = 3;

/// 目前播放的內容。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveMedia {
    /// 歌名
    pub title: String,
    /// 演出者
    pub artist: String,
    /// 是否正在播放
    pub playing: bool,
    /// 播放位置與讀到它的時間；播放器沒有回報時為 `None`
    pub position: Option<(Duration, Instant)>,
    /// 前進速度，千分之一為單位（正常速度為 1000）
    pub rate_permille: u32,
    /// 封面的檔案內容
    pub cover: Option<Arc<[u8]>>,
}

impl LiveMedia {
    /// `now` 的播放位置。
    #[must_use]
    pub fn position_at(&self, now: Instant) -> Option<Duration> {
        let (position, read_at) = self.position?;
        Some(if self.playing {
            position + now.saturating_duration_since(read_at) * self.rate_permille / 1_000
        } else {
            position
        })
    }

    /// 從現在起過了多久才會再前進 `ahead`；沒有在前進時為 `None`。
    #[must_use]
    pub fn time_until(&self, ahead: Duration) -> Option<Duration> {
        (self.playing && self.rate_permille > 0).then(|| ahead * 1_000 / self.rate_permille)
    }

    fn same_track(&self, other: &Self) -> bool {
        self.title == other.title && self.artist == other.artist
    }
}

struct Store {
    live: LiveMedia,
    tries: u8,
}

static STORE: Mutex<Store> = Mutex::new(Store {
    live: LiveMedia {
        title: String::new(),
        artist: String::new(),
        playing: false,
        position: None,
        rate_permille: 0,
        cover: None,
    },
    tries: 0,
});
static WANT_COVER: AtomicBool = AtomicBool::new(false);

/// 目前有沒有卡片要顯示封面；沒有時不讀，並丟掉已經讀到的。
pub fn want_cover(wanted: bool) {
    if WANT_COVER.swap(wanted, Ordering::AcqRel) && !wanted {
        let mut store = STORE.lock().unwrap_or_else(PoisonError::into_inner);
        store.live.cover = None;
        store.tries = 0;
    }
}

/// 最近一次讀到的內容。
#[must_use]
pub fn live_media() -> LiveMedia {
    STORE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .live
        .clone()
}

/// 記下這次讀到的內容；`read_cover` 只在需要時呼叫（在鎖外執行）。
pub(crate) fn note(mut next: LiveMedia, read_cover: impl FnOnce() -> Option<Vec<u8>>) {
    let wanted = WANT_COVER.load(Ordering::Acquire);
    let (kept, tries) = {
        let store = STORE.lock().unwrap_or_else(PoisonError::into_inner);
        if store.live.same_track(&next) {
            (store.live.cover.clone(), store.tries)
        } else {
            (None, 0)
        }
    };
    let read = wanted && tries < COVER_TRIES;
    let fresh = if read { read_cover() } else { None };
    next.cover = match (fresh, kept) {
        // 同一張封面沿用原本那一份，畫面不必重新解碼
        (Some(new), Some(old)) if *new == *old => Some(old),
        (Some(new), _) => Some(new.into()),
        (None, old) => old,
    }
    .filter(|_| wanted);
    let mut store = STORE.lock().unwrap_or_else(PoisonError::into_inner);
    store.live = next;
    store.tries = tries.saturating_add(u8::from(read));
}

/// 沒有任何播放器。
pub(crate) fn clear() {
    let mut store = STORE.lock().unwrap_or_else(PoisonError::into_inner);
    store.live = LiveMedia::default();
    store.tries = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_moves_only_while_playing() {
        let at = Instant::now();
        let later = at + Duration::from_secs(3);
        let mut live = LiveMedia {
            playing: true,
            position: Some((Duration::from_secs(10), at)),
            rate_permille: 1_000,
            ..LiveMedia::default()
        };
        assert_eq!(live.position_at(later), Some(Duration::from_secs(13)));
        live.playing = false;
        assert_eq!(live.position_at(later), Some(Duration::from_secs(10)));
        live.position = None;
        assert_eq!(live.position_at(later), None);
    }

    #[test]
    fn covers_are_read_only_when_a_card_wants_them() {
        let song = |title: &str| LiveMedia {
            title: title.to_string(),
            ..LiveMedia::default()
        };
        want_cover(false);
        note(song("a"), || Some(vec![9]));
        assert_eq!(live_media().cover, None, "沒有卡片要封面");
        want_cover(true);
        note(song("a"), || Some(vec![1, 2]));
        let first = live_media().cover.expect("cover");
        note(song("a"), || Some(vec![1, 2]));
        assert!(Arc::ptr_eq(&first, &live_media().cover.expect("cover")));
        // 換歌：不沿用上一首的封面
        note(song("b"), || None);
        assert_eq!(live_media().cover, None);
        note(song("b"), || Some(vec![3]));
        want_cover(false);
        assert_eq!(live_media().cover, None);
        clear();
    }
}
