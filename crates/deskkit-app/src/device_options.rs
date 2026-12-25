//! 「顯示哪部裝置」等由宿主提供的選項（`options_from`，見 [`deskkit_common::host_options`]）：
//! 用遙測已經讀到的裝置建立清單，並把舊的設定值換成現在指的那一部。
//!
//! 部分名稱（舊版的「依名稱指定裝置」）一找到裝置就換。「第幾台」依當時的順序而定：開啟管理中心時，或
//! 啟動後裝置都有時間連上之後才換。換好的值寫進設定檔，之後順序改變也是同一部。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use deskkit_common::MaskedTelemetryBatch;
use deskkit_common::WidgetManifest;
use deskkit_common::host_options::{DeviceChoice, HostOptionList, POWER_DEVICES, power_devices};

use crate::ActiveWidget;

/// 第一次讀到無線裝置之後多久，才依順序決定「第幾台」是哪一部：藍牙與接收器不會同時回報。
const SETTLE_AFTER: Duration = Duration::from_secs(120);

/// 目前的清單與版本；管理中心帶著看過的版本來問。
#[derive(Default)]
pub struct OptionDesk {
    revision: u64,
    lists: Vec<HostOptionList>,
}

impl OptionDesk {
    /// 內容改變時換新版本；`seen` 不是目前的版本時回傳（版本, 清單）。
    pub fn query(
        &mut self,
        seen: u64,
        snap: &MaskedTelemetryBatch,
        home: Option<HostOptionList>,
    ) -> Option<(u64, Vec<HostOptionList>)> {
        // 還沒有任何無線裝置的讀數時不能說沒有裝置
        let wireless = snap.wireless_devices.as_deref();
        let power =
            wireless.map(|list| power_devices(snap.battery.as_ref(), list, snap.timestamp_ms));
        let lists: Vec<HostOptionList> = power.into_iter().chain(home).collect();
        if lists.is_empty() {
            return None;
        }
        if self.revision == 0 || self.lists != lists {
            self.lists = lists;
            self.revision += 1;
        }
        (seen != self.revision).then(|| (self.revision, self.lists.clone()))
    }
}

/// 使用裝置清單的設定鍵；沒有這種設定的小工具為 `None`。
fn device_key(manifest: &WidgetManifest) -> Option<&str> {
    let mut fields = manifest.config.iter();
    let field = fields.find(|field| field.options_from == POWER_DEVICES)?;
    Some(&field.key)
}

/// 舊的設定值現在指的那一部；不必換時為 `None`。
fn settled(
    values: &BTreeMap<String, String>,
    key: &str,
    names: &[String],
    by_order: bool,
) -> Option<String> {
    let choice = DeviceChoice::parse(values.get(key)?);
    if matches!(choice, DeviceChoice::Slot(_)) && !by_order {
        return None;
    }
    choice.settled(names).map(|choice| choice.to_string())
}

/// 把桌面上小工具的舊設定換成現在指的裝置。`opening` 為正要開啟管理中心：使用者會看到目前的選擇。
pub fn settle(
    widgets: &mut [ActiveWidget],
    snap: &MaskedTelemetryBatch,
    configs_dir: &Path,
    opening: bool,
) {
    static FIRST_SEEN: OnceLock<Instant> = OnceLock::new();
    let Some(wireless) = snap.wireless_devices.as_deref().filter(|w| !w.is_empty()) else {
        return;
    };
    let by_order = opening || FIRST_SEEN.get_or_init(Instant::now).elapsed() >= SETTLE_AFTER;
    let mut names: Option<Vec<String>> = None;
    for w in widgets {
        let Some(key) = device_key(&w.pkg.manifest) else {
            continue;
        };
        let names =
            names.get_or_insert_with(|| wireless.iter().map(|dev| dev.name.clone()).collect());
        let Some(value) = settled(&w.config_values, key, names, by_order) else {
            continue;
        };
        w.config_values.insert(key.to_string(), value);
        crate::save_status::check_config(
            w.id(),
            crate::save_user_edited_widget_config_dpapi(
                configs_dir,
                w.id(),
                &w.pkg.manifest.default_config_map(),
                &w.config_values,
            )
            .map(|_| ()),
        );
        let kv = crate::serialize_config_kv(&w.config_values);
        let _ = w.sandbox.on_config_changed(&kv);
        w.next_wakeup_due_ms = 0;
        w.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use deskkit_common::WirelessDeviceBattery;

    use super::*;

    fn snap(names: &[&str]) -> MaskedTelemetryBatch {
        let device = |name: &&str| WirelessDeviceBattery {
            name: (*name).to_string(),
            percent: 50,
            ..WirelessDeviceBattery::default()
        };
        MaskedTelemetryBatch {
            wireless_devices: Some(names.iter().map(device).collect()),
            ..MaskedTelemetryBatch::default()
        }
    }

    #[test]
    fn the_list_has_a_new_revision_only_when_it_changes() {
        let mut desk = OptionDesk::default();
        assert_eq!(desk.query(0, &MaskedTelemetryBatch::default(), None), None);
        let (first, _) = desk
            .query(0, &snap(&[]), None)
            .expect("沒有裝置也是一份清單");
        assert_eq!(desk.query(first, &snap(&[]), None), None);
        let (second, lists) = desk.query(first, &snap(&["A"]), None).expect("新清單");
        assert!(second != first && lists[0].options.len() == 1);
        assert_eq!(desk.query(second, &snap(&["A"]), None), None);
        assert!(
            desk.query(0, &snap(&["A"]), None).is_some(),
            "重新開啟管理中心"
        );
    }

    #[test]
    fn old_values_wait_until_the_order_is_known() {
        let names = ["A".to_string(), "B".to_string()];
        let ask = |value: &str, by_order| {
            let values = [("k".to_string(), value.to_string())].into();
            settled(&values, "k", &names, by_order)
        };
        assert_eq!(ask("slot_2", false), None);
        assert_eq!(ask("slot_2", true).as_deref(), Some("device:B"));
        assert_eq!(ask("match:b", false).as_deref(), Some("device:B"));
        for same in [
            "slot_3",
            "match:c",
            "device:A",
            "device:C",
            "host",
            "auto_lowest",
        ] {
            assert_eq!(ask(same, true), None, "{same}");
        }
    }
}
