//! 列在小工具設定頁的全域設定（見 `deskkit_render::SHARED_FIELD_PREFIX`）。目前只有裝置電量的
//! 「嘗試讀取未實測的裝置」。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use deskkit_common::{ConfigFieldType, ConfigTier, WidgetConfigField};
use deskkit_desktop::PersistedLayout;
use deskkit_render::ManagerWidgetEntry;
use deskkit_telemetry::{TelemetryWorker, WirelessPolicy};

const POWER_PACKAGE: &str = "com.deskkit.power";
/// 前綴必須是 `SHARED_FIELD_PREFIX`。
const TRY_UNVERIFIED: &str = "host:try_unverified_batteries";

/// 在裝置電量的設定頁加上這項設定。
pub fn add_to(entry: &mut ManagerWidgetEntry, persisted: &PersistedLayout) {
    if entry.manifest.widget.id != POWER_PACKAGE {
        return;
    }
    entry.manifest.config.push(WidgetConfigField {
        key: TRY_UNVERIFIED.to_string(),
        label: "嘗試讀取未實測的裝置".to_string(),
        description: "適用於所有裝置電量小工具。只送出讀取電量的指令，但這些型號還沒有人實測。"
            .to_string(),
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
    });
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
        worker.set_wireless_policy(WirelessPolicy {
            try_unverified: persisted.try_unverified_batteries,
        });
        worker.trigger_refresh();
    }
}

/// 寫入 `persisted`；值有改變時回傳 `true`。
fn take_change(shared: &BTreeMap<String, String>, persisted: &mut PersistedLayout) -> bool {
    let Some(value) = shared.get(TRY_UNVERIFIED) else {
        return false;
    };
    let on = value == "true";
    std::mem::replace(&mut persisted.try_unverified_batteries, on) != on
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
}
