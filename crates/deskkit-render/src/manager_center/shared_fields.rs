//! 列在小工具設定頁、但屬於整個 DeskKit 的設定。
//!
//! 宿主把它當成一般欄位加進該套件的 `[[config]]`（鍵以 [`SHARED_FIELD_PREFIX`] 開頭），繪製、鍵盤與
//! 無障礙都沿用既有的欄位；它不寫進小工具自己的設定檔，改由
//! [`super::ManagerCenterResult::shared_settings`] 交給宿主。同一款小工具的其他頁面會跟著改變。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use super::ManagerWidgetEntry;

/// 共用設定的鍵一律以此開頭（小工具自己的鍵不會有冒號）。
pub const SHARED_FIELD_PREFIX: &str = "host:";

/// 是否為共用設定。
pub(super) fn is_shared(key: &str) -> bool {
    key.starts_with(SHARED_FIELD_PREFIX)
}

/// 把 `source` 頁剛改過的共用設定寫到其他有同一項設定的頁面。
pub(super) fn spread(widgets: &mut [ManagerWidgetEntry], source: usize, key: &str) {
    let Some(value) = widgets
        .get(source)
        .and_then(|entry| entry.config_values.get(key))
        .cloned()
    else {
        return;
    };
    for entry in widgets {
        if let Some(slot) = entry.config_values.get_mut(key) {
            slot.clone_from(&value);
        }
    }
}

/// 把共用設定從各小工具的設定值中取出；各頁的值相同，取第一個。
pub(super) fn take(values: &mut BTreeMap<String, String>, shared: &mut BTreeMap<String, String>) {
    values.retain(|key, value| {
        let own = !is_shared(key);
        if !own {
            shared
                .entry(key.clone())
                .or_insert_with(|| std::mem::take(value));
        }
        own
    });
}
