//! 「顯示哪部裝置」等由宿主提供的選項（`options_from`，見 [`deskkit_common::host_options`]）：
//! 用遙測已經讀到的裝置建立清單，並把舊的設定值換成現在指的那一部。
//!
//! 部分名稱（舊版的「依名稱指定裝置」）一找到裝置就換。「第幾台」依當時的順序而定：開啟管理中心時，或
//! 啟動後裝置都有時間連上之後才換。換好的值寫進設定檔，之後順序改變也是同一部。
//!
//! 認得、但沒有讀數的裝置也在這裡交給設定頁與卡片，並處理「列出偵測到的裝置」。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::channel;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use deskkit_common::MaskedTelemetryBatch;
use deskkit_common::WidgetManifest;
use deskkit_common::host_options::{
    DEVICES_WAITING_KEY, DeviceChoice, HostOptionList, POWER_DEVICES, RECEIVER_REFUSED,
    RECEIVER_SILENT, power_devices, power_receiver, power_unknown, power_unread,
};
use deskkit_telemetry::{Unknown, Why, WirelessNotes};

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
        notes: WirelessNotes,
        home: Option<HostOptionList>,
    ) -> Option<(u64, Vec<HostOptionList>)> {
        let mut lists = Vec::new();
        // 還沒有任何無線裝置的讀數時不能說沒有裝置
        if let Some(wireless) = snap.wireless_devices.as_deref() {
            let unread = notes.unread.into_iter();
            let unread = unread.map(|u| (u.name, u.why.text(), u.why == Why::NeedsSwitch));
            let receiver = notes.receiver.map(|r| {
                let why = r.why.map_or("", Why::text);
                (r.mode.code(), why, receiver_kind(r.why))
            });
            lists = vec![
                power_devices(snap.battery.as_ref(), wireless, snap.timestamp_ms),
                power_unread(unread),
                power_unknown(notes.unknown),
                power_receiver(receiver),
            ];
        }
        lists.extend(home);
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

/// 接收器沒有給電量的種類；只有拒絕與沒有回答時，設定頁才提供完整方式。
pub fn receiver_kind(why: Option<Why>) -> &'static str {
    match why {
        Some(Why::Refused) => RECEIVER_REFUSED,
        Some(Why::Silent) => RECEIVER_SILENT,
        _ => "",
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

/// 告訴裝置電量小工具有幾個裝置等著使用者開啟讀取；數量沒變時不做任何事。
pub fn sync_waiting(widgets: &mut [ActiveWidget]) {
    if !widgets
        .iter()
        .any(|w| device_key(&w.pkg.manifest).is_some())
    {
        return;
    }
    let notes = deskkit_telemetry::wireless_notes();
    let waiting = |u: &&deskkit_telemetry::Unread| u.why == Why::NeedsSwitch;
    let count = notes.unread.iter().filter(waiting).count();
    for w in widgets {
        if device_key(&w.pkg.manifest).is_none() || !set_waiting(&mut w.config_values, count) {
            continue;
        }
        let kv = crate::serialize_config_kv(&w.config_values);
        let _ = w.sandbox.on_config_changed(&kv);
        w.dirty = true;
    }
}

/// 寫入數量；需要通知小工具時回傳 `true`。從來沒有過就不必特地說是零。
fn set_waiting(values: &mut BTreeMap<String, String>, count: usize) -> bool {
    let before = values.get(DEVICES_WAITING_KEY).map(String::as_str);
    let now = count.to_string();
    if before.unwrap_or("0") == now {
        return false;
    }
    values.insert(DEVICES_WAITING_KEY.to_string(), now);
    true
}

/// 卡片上點了「有 N 個裝置可以開啟讀取」：等著開啟設定頁的實例。
static PAGE_REQUEST: Mutex<Option<String>> = Mutex::new(None);

/// 處理 `devices/settings`；不是這個動作時回傳 `false`。
pub fn handle(widget: &ActiveWidget, action_path: &str) -> bool {
    if action_path.trim() != "devices/settings" {
        return false;
    }
    let mut request = PAGE_REQUEST.lock().unwrap_or_else(PoisonError::into_inner);
    *request = Some(widget.id().to_string());
    drop(request);
    deskkit_desktop::wake_thread(deskkit_desktop::current_thread_id());
    true
}

/// 取走等待中的要求。
pub fn requested_page() -> Option<String> {
    let mut request = PAGE_REQUEST.lock().unwrap_or_else(PoisonError::into_inner);
    request.take()
}

/// 讀取清單最多等這麼久；超過時請使用者再試。
const LIST_WAIT: Duration = Duration::from_secs(2);

/// 把同廠牌、但不認得或沒有可用通道的裝置複製到剪貼簿；回傳有幾部。讀取太久或剪貼簿正在使用時為
/// `None`。只在使用者按下按鈕時執行，不會送出到任何地方。
pub fn copy_unknown() -> Option<usize> {
    let (sender, receiver) = channel();
    std::thread::Builder::new()
        .name("deskkit-device-list".to_string())
        .spawn(move || {
            let _ = sender.send(deskkit_telemetry::read_unknown_devices());
        })
        .ok()?;
    let (list, found) = receiver.recv_timeout(LIST_WAIT).ok()?;
    let mut text = unknown_text(&list);
    let version = env!("CARGO_PKG_VERSION");
    text.push_str("\n這台電腦上偵測到的同廠牌裝置（DeskKit ");
    text.push_str(version);
    text.push_str("）：");
    for line in &found {
        text.push_str("\n- ");
        text.push_str(line);
    }
    text.push_str(&unread_text(&deskkit_telemetry::wireless_notes()));
    deskkit_desktop::write_clipboard_text(&text).then_some(list.len())
}

/// 附在複製內容最後：認得、但沒有電量的裝置各是什麼原因，以及共用接收器的讀取方式。
/// 名稱可能是使用者自訂的，所以只寫原因。都沒有時為空字串。
pub fn unread_text(notes: &WirelessNotes) -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    if !notes.unread.is_empty() || notes.receiver.is_some() {
        text.push_str("\n認得，但沒有電量：");
    }
    if let Some(receiver) = &notes.receiver {
        let why = match receiver.why {
            Some(Why::AsksModel) => "還沒在設定頁回答「這是 PMO 鍵盤嗎？」，所以沒有讀取",
            Some(why) => why.text(),
            None => "讀得到",
        };
        let mode = receiver.mode.code();
        let _ = write!(
            text,
            "\n- 接收器 Wireless 2.4G Dongle 36B0:3002：{why}（方式 {mode}）"
        );
    }
    for device in &notes.unread {
        let _ = write!(text, "\n- 一個裝置：{}", device.why.text());
    }
    text
}

/// 複製的內容。
fn unknown_text(list: &[Unknown]) -> String {
    let mut text = "DeskKit 還不認得或對不上的裝置：".to_string();
    for device in list {
        text.push_str("\n- ");
        text.push_str(&device.to_string());
    }
    text
}

#[cfg(test)]
mod tests {
    use deskkit_common::WirelessDeviceBattery;
    use deskkit_common::host_options::{
        HOME_DEVICES, POWER_RECEIVER, POWER_UNKNOWN, POWER_UNREAD, home_devices,
    };
    use deskkit_telemetry::{Receiver, ReceiverNote, Unread};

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
        let mut ask = |seen, names: Option<&[&str]>, notes: &WirelessNotes| {
            let snap = names.map_or_else(MaskedTelemetryBatch::default, snap);
            desk.query(seen, &snap, notes.clone(), None)
        };
        let none = WirelessNotes::default();
        assert_eq!(ask(0, None, &none), None);
        let (first, _) = ask(0, Some(&[]), &none).expect("沒有裝置也是一份清單");
        assert_eq!(ask(first, Some(&[]), &none), None);
        let (second, lists) = ask(first, Some(&["A"]), &none).expect("新清單");
        assert!(second != first && lists[0].options.len() == 1);
        assert_eq!(ask(second, Some(&["A"]), &none), None);
        assert!(ask(0, Some(&["A"]), &none).is_some(), "重新開啟管理中心");

        // 讀不到的裝置改變時也是新的清單
        let unread = |name: &str, why| Unread {
            name: name.to_string(),
            why,
        };
        let notes = WirelessNotes {
            unread: vec![
                unread("HECATE G5 Wireless", Why::Unavailable("改用藍牙")),
                unread("PMO Aurora80", Why::NeedsSwitch),
            ],
            unknown: 1,
            receiver: Some(ReceiverNote {
                mode: Receiver::Read,
                why: Some(Why::Refused),
            }),
            ..WirelessNotes::default()
        };
        let (third, lists) = ask(second, Some(&["A"]), &notes).expect("新清單");
        assert_eq!(ask(third, Some(&["A"]), &notes), None);
        let rows: Vec<_> = lists[1]
            .options
            .iter()
            .map(|o| (o.value.as_str(), o.label.as_str(), o.extra.detail.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("", "HECATE G5 Wireless", "改用藍牙"),
                ("waiting", "PMO Aurora80", "認得，但還沒有人實測過")
            ]
        );
        assert_eq!(lists[2].options.len(), 1);
        let receiver = &lists[3].options[0];
        assert_eq!(
            (receiver.value.as_str(), receiver.label.as_str()),
            ("refused", "read")
        );
    }

    /// 家庭與電量的清單各走各的：少了一邊，另一邊照常。
    #[test]
    fn home_devices_are_listed_next_to_the_power_lists() {
        let home = || Some(home_devices([("aa", "落地燈", "客廳")].into_iter()));
        let sources = |snap: &MaskedTelemetryBatch, home| {
            let found = OptionDesk::default().query(0, snap, WirelessNotes::default(), home);
            let lists = found.map(|(_, lists)| lists).unwrap_or_default();
            lists
                .iter()
                .map(|list| list.source.clone())
                .collect::<Vec<_>>()
        };
        let none = MaskedTelemetryBatch::default();
        assert_eq!(sources(&none, home()), [HOME_DEVICES]);
        assert_eq!(
            sources(&snap(&["A"]), home()),
            [
                POWER_DEVICES,
                POWER_UNREAD,
                POWER_UNKNOWN,
                POWER_RECEIVER,
                HOME_DEVICES
            ]
        );
        assert_eq!(sources(&snap(&["A"]), None).len(), 4);
    }

    /// 複製的內容寫明接收器卡在哪裡；其他裝置只寫原因，不寫可能是自訂的名稱。
    #[test]
    fn copied_text_says_why_a_known_device_has_no_level() {
        assert_eq!(unread_text(&WirelessNotes::default()), "");
        let with = |mode, why| WirelessNotes {
            receiver: Some(ReceiverNote { mode, why }),
            ..WirelessNotes::default()
        };
        let asks = unread_text(&with(Receiver::Off, Some(Why::AsksModel)));
        assert!(asks.contains("36B0:3002：還沒在設定頁回答"), "{asks}");
        let silent = unread_text(&with(Receiver::Read, Some(Why::Silent)));
        assert!(
            silent.ends_with("沒有回應（關機或睡眠）（方式 read）"),
            "{silent}"
        );
        let named = WirelessNotes {
            unread: vec![Unread {
                name: "小明的耳機".to_string(),
                why: Why::Away,
            }],
            ..WirelessNotes::default()
        };
        let text = unread_text(&named);
        assert_eq!(text, "\n認得，但沒有電量：\n- 一個裝置：裝置不在線上");
    }

    #[test]
    fn the_card_hears_about_waiting_devices_only_when_the_number_changes() {
        let mut values = BTreeMap::new();
        assert!(!set_waiting(&mut values, 0));
        assert_eq!(values.len(), 0);
        assert!(set_waiting(&mut values, 2));
        assert!(!set_waiting(&mut values, 2));
        assert_eq!(values[DEVICES_WAITING_KEY], "2");
        assert!(set_waiting(&mut values, 0), "小工具要知道已經沒有了");
        assert_eq!(values[DEVICES_WAITING_KEY], "0");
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
