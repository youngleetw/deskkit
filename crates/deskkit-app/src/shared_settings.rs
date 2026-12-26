//! 列在小工具設定頁的全域設定（見 `deskkit_render::SHARED_FIELD_PREFIX`）。目前只有裝置電量的
//! 「嘗試讀取未實測的裝置」與「顯示手機電量」。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use deskkit_common::{ConfigFieldType, ConfigTier, WidgetConfigField};
use deskkit_desktop::PersistedLayout;
use deskkit_render::ManagerWidgetEntry;
use deskkit_telemetry::{Receiver, TelemetryWorker, WirelessPolicy};

const POWER_PACKAGE: &str = "com.deskkit.power";
/// 前綴必須是 `SHARED_FIELD_PREFIX`。
const TRY_UNVERIFIED: &str = deskkit_render::TRY_UNVERIFIED_KEY;
const PHONE_LINK: &str = "host:phone_link_battery";

/// PMO 接收器的讀取方式；設定頁有自己的一列，不是一般的開關。
const RECEIVER: &str = deskkit_render::RECEIVER_KEY;
/// 這項選擇只對這個產品 ID 與名稱有效。
const RECEIVER_ID: &str = "36B0:3002 Wireless 2.4G Dongle";

fn receiver(persisted: &PersistedLayout) -> Receiver {
    let saved = persisted.battery_receivers.get(RECEIVER_ID);
    saved.map_or(Receiver::Off, |code| Receiver::parse(code))
}

/// 目前設定對應的讀取方式。
pub fn policy(persisted: &PersistedLayout) -> WirelessPolicy {
    WirelessPolicy {
        try_unverified: persisted.try_unverified_batteries,
        phone_link: persisted.phone_link_battery,
        receiver: receiver(persisted),
    }
}

fn switch(key: &str, label: &str, description: &str, tier: ConfigTier) -> WidgetConfigField {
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
        tier,
        presentation: None,
        list: None,
        menu: false,
        host_only: false,
    }
}

/// 加在裝置電量設定頁的設定。
fn fields() -> [WidgetConfigField; 2] {
    [
        switch(
            TRY_UNVERIFIED,
            "嘗試讀取未實測的裝置",
            "適用於所有裝置電量小工具。只送出讀取電量的指令，但這些型號還沒有人實測。",
            // 沒有打開時認得的裝置也不顯示：要看得到，不收在「進階設定」
            ConfigTier::Basic,
        ),
        switch(
            PHONE_LINK,
            "顯示手機電量",
            "會讀取「手機連結」的一個本機檔案，只取手機名稱與電量。中文版還沒有實際確認過，讀不到時就不顯示。",
            ConfigTier::Advanced,
        ),
    ]
}

/// 在裝置電量的設定頁加上這些設定。
pub fn add_to(entry: &mut ManagerWidgetEntry, persisted: &PersistedLayout) {
    if entry.manifest.widget.id != POWER_PACKAGE {
        return;
    }
    entry.manifest.config.extend(fields());
    entry.config_values.insert(
        PHONE_LINK.to_string(),
        persisted.phone_link_battery.to_string(),
    );
    entry
        .config_values
        .insert(RECEIVER.to_string(), receiver(persisted).code().to_string());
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
    if let Some(value) = shared.get(RECEIVER) {
        let mode = Receiver::parse(value);
        if mode != receiver(persisted) {
            changed = true;
            let saved = &mut persisted.battery_receivers;
            if mode == Receiver::Off {
                saved.remove(RECEIVER_ID);
            } else {
                saved.insert(RECEIVER_ID.to_string(), mode.code().to_string());
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 開關直接列在設定頁，不收在「進階設定」。
    #[test]
    fn the_switch_is_not_hidden_among_the_advanced_settings() {
        let tiers = fields().map(|f| (f.key, f.tier));
        assert_eq!(tiers[0], (TRY_UNVERIFIED.to_string(), ConfigTier::Basic));
        assert_eq!(tiers[1], (PHONE_LINK.to_string(), ConfigTier::Advanced));
    }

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

    /// 接收器的選擇自成一格：一般的開關打開時仍然不碰它；關閉後設定檔不留下東西。
    #[test]
    fn the_receiver_has_its_own_choice() {
        assert!(RECEIVER.starts_with(deskkit_render::SHARED_FIELD_PREFIX));
        let mut layout = PersistedLayout {
            try_unverified_batteries: true,
            ..PersistedLayout::default()
        };
        assert_eq!(policy(&layout).receiver, Receiver::Off);
        let mut choose = |code: &str| {
            let shared = [(RECEIVER.to_string(), code.to_string())].into();
            let changed = take_change(&shared, &mut layout);
            (
                changed,
                policy(&layout).receiver,
                layout.battery_receivers.len(),
            )
        };
        assert_eq!(choose("off"), (false, Receiver::Off, 0));
        assert_eq!(choose("read"), (true, Receiver::Read, 1));
        assert_eq!(choose("read"), (false, Receiver::Read, 1));
        assert_eq!(choose("full"), (true, Receiver::Full, 1));
        assert_eq!(choose("odd"), (true, Receiver::Off, 0));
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
