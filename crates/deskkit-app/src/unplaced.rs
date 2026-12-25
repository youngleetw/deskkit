//! 桌面放不下、暫時沒有顯示的小工具：什麼時候再找一次空位，以及日誌要不要記。
//!
//! 只有會影響擺放的條件（螢幕、桌面圖示、其他卡片、等待中的卡片）改變時才重試，另外每隔
//! [`crate::UNPLACED_RETRY_INTERVAL`] 保底一次；名單沒變時不寫日誌。

#![forbid(unsafe_code)]

use std::time::Instant;

use deskkit_common::WidgetSize;
use deskkit_desktop::{MonitorDescriptor, RectI32};

use crate::{
    ActiveSpec, ActiveWidget, NOTE_NO_ROOM, UNPLACED_RETRY_INTERVAL, WidgetNotes, occupied_rects,
};

/// 會影響擺放的條件。
#[derive(Debug, Clone, PartialEq)]
struct Scene {
    monitors: Vec<MonitorDescriptor>,
    icons: Vec<RectI32>,
    occupied: Vec<RectI32>,
    waiting: Vec<(String, WidgetSize)>,
}

/// 等空位的小工具。
#[derive(Default)]
pub struct Unplaced {
    /// 上一次重試時的條件
    tried: Option<Scene>,
    /// 日誌寫過的名單
    logged: Vec<String>,
}

impl Unplaced {
    /// 現在要不要重試；主迴圈每一輪呼叫，拖曳與歸位途中不算。
    pub fn retry_due(
        &mut self,
        notes: &WidgetNotes,
        specs: &[ActiveSpec],
        widgets: &[ActiveWidget],
        monitors: &[MonitorDescriptor],
        icons: &[RectI32],
        last: Instant,
    ) -> bool {
        self.log_changes(notes);
        if self.logged.is_empty() {
            self.tried = None;
            return false;
        }
        if widgets
            .iter()
            .any(|w| w.window.is_dragging() || w.glide.is_some())
        {
            return false;
        }
        let scene = Scene {
            monitors: monitors.to_vec(),
            icons: icons.to_vec(),
            occupied: occupied_rects(widgets, None),
            waiting: specs
                .iter()
                .filter(|(_, _, key)| self.logged.contains(key))
                .map(|(_, size, key)| (key.clone(), *size))
                .collect(),
        };
        self.changed(scene) || last.elapsed() >= UNPLACED_RETRY_INTERVAL
    }

    /// 條件和上一次重試時不同；第一次只記下來，剛才已經找過了。
    fn changed(&mut self, scene: Scene) -> bool {
        if self.tried.as_ref() == Some(&scene) {
            return false;
        }
        self.tried.replace(scene).is_some()
    }

    /// 放不下的名單改變時寫一行日誌。
    fn log_changes(&mut self, notes: &WidgetNotes) -> bool {
        let waiting = notes.iter().filter(|(_, note)| *note == NOTE_NO_ROOM);
        if waiting.clone().map(|(key, _)| key).eq(&self.logged) {
            return false;
        }
        self.logged = waiting.map(|(key, _)| key.clone()).collect();
        if self.logged.is_empty() {
            tracing::info!("放不下的小工具都有空位了");
        } else {
            tracing::info!(ids = ?self.logged, "桌面已無空位，小工具暫不顯示");
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(icon_x: i32) -> Scene {
        Scene {
            monitors: Vec::new(),
            icons: vec![RectI32::new(icon_x, 0, 80, 80)],
            occupied: vec![RectI32::new(200, 0, 160, 160)],
            waiting: vec![("a".into(), WidgetSize::Medium4x2)],
        }
    }

    #[test]
    fn only_a_change_on_the_desktop_starts_another_search() {
        let mut unplaced = Unplaced::default();
        assert!(!unplaced.changed(scene(0)), "剛剛才找過");
        assert!((0..100).all(|_| !unplaced.changed(scene(0))));
        assert!(unplaced.changed(scene(90)), "圖示移開");
        assert!(!unplaced.changed(scene(90)));
        let mut moved = scene(90);
        moved.occupied.clear();
        assert!(unplaced.changed(moved.clone()), "其他卡片移開");
        moved.waiting[0].1 = WidgetSize::Small2x2;
        assert!(unplaced.changed(moved), "改成較小的尺寸");
    }

    #[test]
    fn the_log_only_mentions_a_new_list() {
        let mut unplaced = Unplaced::default();
        let mut notes = WidgetNotes::new();
        notes.insert("z".into(), "載入失敗".into());
        assert!(!unplaced.log_changes(&notes));
        notes.insert("a".into(), NOTE_NO_ROOM.into());
        assert!(unplaced.log_changes(&notes));
        assert!((0..100).all(|_| !unplaced.log_changes(&notes)));
        notes.insert("b".into(), NOTE_NO_ROOM.into());
        assert!(unplaced.log_changes(&notes));
        notes.remove("a");
        notes.remove("b");
        assert!(unplaced.log_changes(&notes));
        assert_eq!(unplaced.logged.len(), 0);
    }
}
