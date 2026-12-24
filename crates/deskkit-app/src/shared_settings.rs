//! 列在小工具設定頁的全域設定（見 `deskkit_render::SHARED_FIELD_PREFIX`）。目前只有裝置電量的
//! 「嘗試讀取未實測的裝置」與「顯示手機電量」。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use deskkit_common::{ConfigFieldType, ConfigTier, WidgetConfigField};
use deskkit_desktop::PersistedLayout;
use deskkit_render::ManagerWidgetEntry;
use deskkit_telemetry::{TelemetryWorker, WirelessPolicy};

const POWER_PACKAGE: &str = "com.deskkit.power";
/// 前綴必須是 `SHARED_FIELD_PREFIX`。
const TRY_UNVERIFIED: &str = "host:try_unverified_batteries";
const PHONE_LINK: &str = "host:phone_link_battery";

/// 目前設定對應的讀取方式。
pub const fn policy(persisted: &PersistedLayout) -> WirelessPolicy {
    WirelessPolicy {
        try_unverified: persisted.try_unverified_batteries,
        phone_link: persisted.phone_link_battery,
    }
}

fn switch(key: &str, label: &str, description: &str) -> WidgetConfigField {
    WidgetConfigField {
        key: key.to_string(),
        label: label.to_string(),
        description: description.to_string(),
        field_type: ConfigFieldType::Bool,
        default: "false".to_string(),
        options: Vec::new(),
        options_from: String::new(),
        min: None,
        max: None,
        step: None,
        visible_when: None,
        group: String::new(),
        tier: ConfigTier::Advanced,
        presentation: None,
        list: None,
        menu: false,
        host_only: false,
    }
}

/// 在裝置電量的設定頁加上這項設定。
pub fn add_to(entry: &mut ManagerWidgetEntry, persisted: &PersistedLayout) {
    if entry.manifest.widget.id != POWER_PACKAGE {
        return;
    }
    entry.manifest.config.push(switch(
        TRY_UNVERIFIED,
        "嘗試讀取未實測的裝置",
        "適用於所有裝置電量小工具。只送出讀取電量的指令，但這些型號還沒有人實測。",
    ));
    entry.manifest.config.push(switch(
        PHONE_LINK,
        "顯示手機電量",
        "會讀取「手機連結」的一個本機檔案，只取手機名稱與電量。認得中文、英文與日文的手機連結；中文尚未實測。",
    ));
    entry.config_values.insert(
        PHONE_LINK.to_string(),
        persisted.phone_link_battery.to_string(),
    );
    entry.config_values.insert(
        TRY_UNVERIFIED.to_string(),
        persisted.try_unverified_batteries.to_string(),
    );
}

/// 套用管理中心送回的值；有改變時立即生效並重新讀取電量，不必重新啟動。
pub fn apply(
    shared: &BTreeMap<String, String>,
    persisted: &mut PersistedLayout,
    worker: &TelemetryWorker,
) {
    if take_change(shared, persisted) {
        worker.set_wireless_policy(policy(persisted));
        worker.trigger_refresh();
    }
}

/// 寫入 `persisted`；值有改變時回傳 `true`。
fn take_change(shared: &BTreeMap<String, String>, persisted: &mut PersistedLayout) -> bool {
    let mut changed = false;
    for (key, setting) in [
        (TRY_UNVERIFIED, &mut persisted.try_unverified_batteries),
        (PHONE_LINK, &mut persisted.phone_link_battery),
    ] {
        if let Some(value) = shared.get(key) {
            let on = value == "true";
            changed |= std::mem::replace(setting, on) != on;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_changed_value_is_applied() {
        assert!(TRY_UNVERIFIED.starts_with(deskkit_render::SHARED_FIELD_PREFIX));
        let mut layout = PersistedLayout::default();
        let shared = |value: &str| [(TRY_UNVERIFIED.to_string(), value.to_string())].into();
        // 沒有裝置電量小工具時沒有這個值：維持原樣
        assert!(!take_change(&BTreeMap::new(), &mut layout));
        assert!(!take_change(&shared("false"), &mut layout));
        assert!(take_change(&shared("true"), &mut layout));
        assert!(layout.try_unverified_batteries);
        assert!(!take_change(&shared("true"), &mut layout));
        assert!(!take_change(&BTreeMap::new(), &mut layout));
        assert!(layout.try_unverified_batteries);
        assert!(take_change(&shared("odd"), &mut layout));
        assert!(!layout.try_unverified_batteries);
    }

    /// 兩個開關互不影響。
    #[test]
    fn the_phone_has_its_own_switch() {
        assert!(PHONE_LINK.starts_with(deskkit_render::SHARED_FIELD_PREFIX));
        let mut layout = PersistedLayout::default();
        let both = policy(&layout);
        assert!(!both.phone_link && !both.try_unverified);
        let on = [(PHONE_LINK.to_string(), "true".to_string())].into();
        assert!(take_change(&on, &mut layout));
        assert!(policy(&layout).phone_link && !policy(&layout).try_unverified);
        assert!(!take_change(&on, &mut layout));
    }
}
