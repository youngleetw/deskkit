//! 最近開過的項目：只記啟動器自己開啟的，存在這張卡片的 KV，各種風格共用。

use deskkit_sdk::time::LocalDateTime;
use deskkit_sdk::{host_kv_get, host_kv_set};

use crate::{Item, LauncherWidget, Slot};

/// 紀錄在 KV 中的鍵。
const RECENT_KV_KEY: &str = "recent_v1";
/// 示意紀錄的設定鍵：只在記憶體使用。
pub(crate) const PREVIEW_KEY: &str = "recent_preview_state";
/// 最多記幾項。
const MAX_RECENT: usize = 12;

/// 一次開啟：項目的識別碼（由目標算出，換順序仍認得）與時間（UNIX ms）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Recent {
    pub id: u32,
    pub at_ms: u64,
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0))
}

/// 每筆 `識別碼@時間`，新的在前。
fn parse(wire: &str) -> Vec<Recent> {
    wire.split(',')
        .filter_map(|entry| {
            let (id, at) = entry.split_once('@')?;
            Some(Recent {
                id: id.parse().ok()?,
                at_ms: at.parse().ok()?,
            })
        })
        .take(MAX_RECENT)
        .collect()
}

impl Slot {
    /// 由目標算出的識別碼（FNV-1a）；無效項目為 `None`。
    pub(crate) fn id(&self) -> Option<u32> {
        let Item::Valid(entry) = &self.item else {
            return None;
        };
        Some(entry.target.bytes().fold(0x811c_9dc5, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        }))
    }
}

impl LauncherWidget {
    pub(crate) fn load_recent(&mut self) {
        self.recent = host_kv_get(RECENT_KV_KEY).map_or_else(Vec::new, |wire| parse(&wire));
    }

    /// 不再是示意內容：換回真正的紀錄。
    pub(crate) fn leave_preview(&mut self) {
        if std::mem::take(&mut self.preview) {
            self.load_recent();
        }
    }

    /// 示意紀錄：`序號@時間`，序號換成該項目的識別碼。
    pub(crate) fn sample_recent(&mut self, wire: &str) {
        self.preview = true;
        self.recent = parse(wire)
            .into_iter()
            .filter_map(|entry| {
                let slot = self.slots.iter().find(|s| s.slot == entry.id as usize)?;
                Some(Recent {
                    id: slot.id()?,
                    ..entry
                })
            })
            .collect();
    }

    /// 記下剛開啟的項目。
    pub(crate) fn note_opened(&mut self, slot: usize) {
        let Some(id) = self
            .slots
            .iter()
            .find(|s| s.slot == slot)
            .and_then(Slot::id)
        else {
            return;
        };
        self.recent.retain(|entry| entry.id != id);
        self.recent.insert(
            0,
            Recent {
                id,
                at_ms: now_ms(),
            },
        );
        self.recent.truncate(MAX_RECENT);
        if !self.preview {
            let wire: Vec<String> = self
                .recent
                .iter()
                .map(|entry| format!("{}@{}", entry.id, entry.at_ms))
                .collect();
            let _ = host_kv_set(RECENT_KV_KEY, &wire.join(","));
        }
    }

    /// 還在清單上的最近幾項，新的在前。
    pub(crate) fn recents(&self, most: usize) -> Vec<(&Slot, Recent)> {
        self.recent
            .iter()
            .filter_map(|entry| {
                let slot = self.slots.iter().find(|s| s.id() == Some(entry.id))?;
                Some((slot, *entry))
            })
            .take(most)
            .collect()
    }

    /// 「上次 12/24」。
    pub(crate) fn last_opened(&self, recent: Recent) -> String {
        let day = LocalDateTime::from_unix_ms(recent.at_ms, self.offset_min);
        format!("上次 {}/{}", day.month, day.day)
    }
}
