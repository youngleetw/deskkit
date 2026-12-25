//! 低電量通知：由宿主用遙測讀到的電量判斷，卡片被蓋住、收在堆疊後面、全部隱藏或正在全螢幕時也會通知。
//!
//! - 開關、門檻與看哪些裝置沿用每張電量卡片自己的設定。
//! - 每部裝置每次放電只通知一次，不論有幾張卡片；開始充電，或回升到門檻以上 [`REARM_ABOVE`] 個百分點，
//!   才會再通知下一次。通知過的裝置和排程存在同一個檔案，重新啟動後不會再通知同一次。
//! - 真的交給 Windows 才算通知過：DeskKit 或 Windows 的通知開關關著時不算，重新打開後仍偏低就會通知。
//!   玩全螢幕遊戲時照樣送出、只是不出聲，所以算通知過；結束遊戲後不再補一次，一小時內可在通知中心看到。
//! - 沒有卡片開啟這個設定時完全不讀電量；卡片都看不到時每 5 分鐘讀一次
//!   （[`deskkit_telemetry::hub::BACKGROUND_INTERVAL_MS`]）。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use deskkit_common::host_options::DeviceChoice;
use deskkit_common::notify_policy::{ClickAction, Notification, Urgency};
use deskkit_common::package::{InstalledWidgetPackage, PackageRegistry};
use deskkit_common::{BatteryPrecision, WirelessDeviceKind};
use deskkit_desktop::PersistedLayout;
use deskkit_telemetry::{PowerReadings, TelemetryChannel, TelemetryWorker};

use crate::notifications::Notifier;

/// 電量卡片的套件。
const POWER: &str = "com.deskkit.power";
/// 高於門檻多少個百分點才算充過電或換過電池。
const REARM_ABOVE: u8 = 10;
/// 最多記住幾部裝置。
const MAX_DEVICES: usize = 32;
/// 太晚才顯示的不再補發。
const EXPIRES_SECS: u32 = 3_600;
/// 多久看一次卡片的設定有沒有改變。
const SETTINGS_CHECK: Duration = Duration::from_secs(1);

/// 一張開啟通知的電量卡片。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Watch {
    instance_key: String,
    warn: u8,
    devices: Devices,
}

/// 卡片看哪些裝置。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Devices {
    /// 裝置總覽：本機、無線裝置
    All { host: bool, wireless: bool },
    /// 指定的一部
    One(DeviceChoice),
}

impl Watch {
    /// 由卡片的設定建立；沒有開啟通知時為 `None`。
    fn from_config(instance_key: &str, config: &BTreeMap<String, String>) -> Option<Self> {
        let value = |key: &str| config.get(key).map(|value| value.trim());
        let on = |key: &str| value(key).is_none_or(|value| matches!(value, "true" | "1"));
        if !on("low_battery_notify") {
            return None;
        }
        let devices = if value("mode") == Some("single-device") {
            let keyword = value("device_keyword").unwrap_or_default();
            let choice = if keyword.is_empty() {
                DeviceChoice::parse(value("target_mode").unwrap_or_default())
            } else {
                DeviceChoice::Matching(keyword.to_string())
            };
            // 「電量最低的裝置」會換來換去：全部都看
            if choice == DeviceChoice::Lowest {
                Devices::All {
                    host: true,
                    wireless: true,
                }
            } else {
                Devices::One(choice)
            }
        } else {
            Devices::All {
                host: on("include_host_battery"),
                wireless: on("show_wireless"),
            }
        };
        let warn = value("low_battery_warn").and_then(|value| value.parse::<u8>().ok());
        Some(Self {
            instance_key: instance_key.to_string(),
            warn: warn.unwrap_or(15).clamp(5, 40),
            devices,
        })
    }

    const fn wants_host(&self) -> bool {
        matches!(
            self.devices,
            Devices::All { host: true, .. } | Devices::One(DeviceChoice::Host)
        )
    }

    const fn wants_wireless(&self) -> bool {
        match &self.devices {
            Devices::All { wireless, .. } => *wireless,
            Devices::One(choice) => !matches!(choice, DeviceChoice::Host),
        }
    }

    /// 是否看這一部；`names` 為無線裝置的名稱，依宿主的順序。
    fn covers(&self, device: &Device, names: &[&str]) -> bool {
        match (&self.devices, device.index) {
            (_, None) => self.wants_host(),
            (Devices::All { wireless, .. }, Some(_)) => *wireless,
            (Devices::One(choice), Some(index)) => {
                choice.position(names.iter().copied()) == Some(index)
            }
        }
    }
}

/// 一筆電量。
struct Device {
    /// 無線裝置的順序；本機為 `None`
    index: Option<usize>,
    /// 種類與名稱：同名的兩部裝置分不出是哪一部，當成一部
    key: String,
    name: String,
    percent: u8,
    /// 給人看的電量；只有低／中／高時為字詞
    level: String,
    is_word: bool,
    charging: bool,
    /// 沿用的舊讀數：說明不了現在的情況
    old: bool,
}

fn devices(readings: &PowerReadings) -> Vec<Device> {
    let host = readings.battery.as_ref().and_then(|battery| {
        let percent = battery.percent?.min(100);
        Some(Device {
            index: None,
            key: "host".to_string(),
            name: "本機".to_string(),
            percent,
            level: format!("{percent}%"),
            is_word: false,
            charging: battery.ac_powered,
            old: false,
        })
    });
    let wireless = readings.wireless.iter().flatten().enumerate();
    let wireless = wireless.map(|(index, dev)| Device {
        index: Some(index),
        key: format!("{}|{}", kind_name(dev.kind), one_line(&dev.name)),
        name: dev.name.clone(),
        percent: dev.percent.min(100),
        level: dev.level_text(),
        is_word: dev.precision() == BatteryPrecision::Level,
        charging: dev.charging,
        old: dev.age_secs(readings.timestamp_ms).is_some(),
    });
    host.into_iter().chain(wireless).collect()
}

const fn kind_name(kind: WirelessDeviceKind) -> &'static str {
    match kind {
        WirelessDeviceKind::Mouse => "mouse",
        WirelessDeviceKind::Keyboard => "keyboard",
        WirelessDeviceKind::Headset => "headset",
        WirelessDeviceKind::Gamepad => "gamepad",
        WirelessDeviceKind::Other => "other",
    }
}

fn one_line(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// 用新的讀數判斷：該通知的以 `notify`（實例鍵, 內容）送出，充過電的重新開始計算。
/// `sent` 為這次放電已經通知過的裝置，舊的在前；`notify` 回傳 `false` 時下一次讀數再試。
fn check(
    watches: &[Watch],
    readings: &PowerReadings,
    sent: &mut Vec<String>,
    mut notify: impl FnMut(&str, Notification) -> bool,
) {
    let devices = devices(readings);
    let names: Vec<&str> = devices
        .iter()
        .filter(|dev| dev.index.is_some())
        .map(|dev| dev.name.as_str())
        .collect();
    // （裝置, 看它的卡片）
    let pairs: Vec<(&Device, Vec<&Watch>)> = devices
        .iter()
        .map(|dev| {
            (
                dev,
                watches.iter().filter(|w| w.covers(dev, &names)).collect(),
            )
        })
        .filter(|(_, by): &(_, Vec<_>)| !by.is_empty())
        .collect();
    let mut seen: Vec<&str> = Vec::new();
    for (device, _) in &pairs {
        if seen.contains(&device.key.as_str()) {
            continue;
        }
        seen.push(&device.key);
        let same = || pairs.iter().filter(|(other, _)| other.key == device.key);
        let low = same().find_map(|(dev, by)| {
            let card = by
                .iter()
                .find(|w| !dev.charging && !dev.old && dev.percent <= w.warn)?;
            Some((dev, card))
        });
        // 門檻不同的幾張卡片：回升到最高的門檻以上才算
        let recovered = same().all(|(dev, by)| {
            let warn = by.iter().map(|w| w.warn).max().unwrap_or_default();
            !dev.old && (dev.charging || dev.percent >= warn.saturating_add(REARM_ABOVE))
        });
        match (low, sent.contains(&device.key)) {
            (Some((dev, card)), false) => {
                if notify(&card.instance_key, message(dev)) {
                    sent.push(device.key.clone());
                }
            }
            (None, true) if recovered => sent.retain(|key| *key != device.key),
            _ => {}
        }
    }
    let excess = sent.len().saturating_sub(MAX_DEVICES);
    sent.drain(..excess);
}

fn message(dev: &Device) -> Notification {
    let body = if dev.is_word {
        // 來源只給等級，沒有百分比可寫
        format!("目前電量為「{}」，記得充電。", dev.level)
    } else {
        format!("剩下 {}，記得充電。", dev.level)
    };
    // 名稱以英文或數字結尾時，和後面的中文之間空一格
    let space = if dev.name.ends_with(|c: char| c.is_ascii_alphanumeric()) {
        " "
    } else {
        ""
    };
    Notification {
        title: format!("{}{space}電量偏低", dev.name),
        body,
        urgency: Urgency::Normal,
        on_click: ClickAction::RevealWidget,
        expires_after_secs: Some(EXPIRES_SECS),
    }
}

/// 這些卡片需要的頻道；沒有卡片開啟通知時為空。
fn channels(watches: &[Watch]) -> Vec<TelemetryChannel> {
    let mut channels = Vec::new();
    if watches.iter().any(Watch::wants_host) {
        channels.push(TelemetryChannel::BatteryStatus);
    }
    if watches.iter().any(Watch::wants_wireless) {
        channels.push(TelemetryChannel::WirelessDevices);
    }
    channels
}

/// 卡片的設定檔與修改時間；相同時不重新讀取。
type SettingsStamp = Vec<(String, Option<SystemTime>)>;

/// 主迴圈擁有的低電量通知。
#[derive(Default)]
pub(super) struct LowBattery {
    watches: Vec<Watch>,
    stamp: Option<SettingsStamp>,
    checked_at: Option<Instant>,
    /// 看過的讀數；見 [`TelemetryWorker::power_readings`]
    seen: Option<(u64, u64)>,
}

impl LowBattery {
    /// 主迴圈每次醒來時呼叫（暫停中也要）；沒有電量卡片時幾乎沒有成本。
    pub(super) fn tick(
        &mut self,
        worker: &TelemetryWorker,
        notifier: &Notifier,
        registry: &PackageRegistry,
        persisted: &PersistedLayout,
        configs_dir: &Path,
    ) {
        if self
            .checked_at
            .is_none_or(|at| at.elapsed() >= SETTINGS_CHECK)
        {
            self.checked_at = Some(Instant::now());
            if self.reload(registry.get(POWER), persisted, configs_dir) {
                worker.set_background_channels(channels(&self.watches));
            }
        }
        if self.watches.is_empty() {
            // 之後打開時只看新的讀數
            self.seen = None;
            return;
        }
        if let Some(readings) = worker.power_readings(&mut self.seen) {
            notifier.low_battery(|sent, notify| check(&self.watches, &readings, sent, notify));
        }
    }

    /// 卡片或設定改變時重新讀取；回傳是否重新讀取。
    fn reload(
        &mut self,
        package: Option<&InstalledWidgetPackage>,
        persisted: &PersistedLayout,
        configs_dir: &Path,
    ) -> bool {
        // 收在堆疊後面的卡片也在啟用清單中
        let cards = persisted.enabled_widgets.iter().filter(|key| {
            package.is_some_and(|p| p.manifest.permissions.notifications)
                && deskkit_common::package_of(key) == POWER
        });
        let stamp: SettingsStamp = cards
            .map(|key| {
                let path = deskkit_common::widget_config::widget_config_path(configs_dir, key);
                let changed = std::fs::metadata(path).and_then(|about| about.modified());
                (key.clone(), changed.ok())
            })
            .collect();
        if self.stamp.as_ref() == Some(&stamp) {
            return false;
        }
        self.watches = package.map_or_else(Vec::new, |package| {
            let load =
                |key: &String| crate::load_widget_config_dpapi(configs_dir, &package.manifest, key);
            let cards = stamp.iter().map(|(key, _)| key);
            cards
                .filter_map(|key| Watch::from_config(key, &load(key)))
                .collect()
        });
        self.stamp = Some(stamp);
        true
    }
}

#[cfg(test)]
mod tests {
    use deskkit_common::{BatterySnapshot, WirelessBatteryDetails, WirelessDeviceBattery};

    use super::*;

    fn watch(key: &str, config: &str) -> Option<Watch> {
        let config = config
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect();
        Watch::from_config(key, &config)
    }

    fn device(name: &str, percent: u8, charging: bool) -> WirelessDeviceBattery {
        WirelessDeviceBattery {
            name: name.to_string(),
            kind: WirelessDeviceKind::Mouse,
            percent,
            charging,
            ..WirelessDeviceBattery::default()
        }
    }

    fn wireless(devices: Vec<WirelessDeviceBattery>) -> PowerReadings {
        PowerReadings {
            wireless: Some(devices),
            timestamp_ms: 3 * 3_600_000,
            ..PowerReadings::default()
        }
    }

    /// 這批讀數送出的通知：（實例鍵, 標題, 內文）。
    fn sent_by(
        watches: &[Watch],
        readings: &PowerReadings,
        sent: &mut Vec<String>,
    ) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        check(watches, readings, sent, |key, n| {
            out.push((key.to_string(), n.title, n.body));
            true
        });
        out
    }

    #[test]
    fn a_low_device_is_announced_once_per_discharge_with_several_cards() {
        let watches: Vec<Watch> = [
            ("com.deskkit.power", "low_battery_warn = 15"),
            ("com.deskkit.power#2", "low_battery_warn = 15"),
            (
                "com.deskkit.power#3",
                "mode = single-device\nlow_battery_warn = 5",
            ),
        ]
        .into_iter()
        .filter_map(|(key, config)| watch(key, config))
        .collect();
        assert_eq!(watches.len(), 3);
        let mut memory = Vec::new();
        let mut counts = Vec::new();
        for (percent, charging) in [
            (20, false),
            (14, false),
            (4, false),
            (4, true),
            (14, false),
            // 門檻附近的起伏不算充過電
            (18, false),
            (14, false),
            (24, false),
            (15, false),
            // 換電池：高出門檻 10 個百分點
            (25, false),
            (15, false),
        ] {
            let batch = wireless(vec![device("MX Master", percent, charging)]);
            counts.push(sent_by(&watches, &batch, &mut memory).len());
        }
        assert_eq!(counts, [0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 1]);
        assert_eq!(
            sent_by(
                &watches,
                &wireless(vec![device("MX Master", 14, false)]),
                &mut Vec::new()
            ),
            [(
                "com.deskkit.power".to_string(),
                "MX Master 電量偏低".to_string(),
                "剩下 14%，記得充電。".to_string()
            )]
        );
        // 只有第三張看得到較低的門檻時，由它通知
        let only = [watches[2].clone()];
        let batch = wireless(vec![device("A", 9, false)]);
        assert_eq!(sent_by(&only, &batch, &mut Vec::new()), []);
    }

    #[test]
    fn old_readings_and_charging_devices_stay_quiet() {
        let old = |percent| WirelessDeviceBattery {
            details: Some(WirelessBatteryDetails {
                old_since_ms: Some(1),
                ..WirelessBatteryDetails::default()
            }),
            ..device("耳機", percent, false)
        };
        let watches = [watch(POWER, "").expect("預設開啟")];
        let mut memory = Vec::new();
        assert_eq!(sent_by(&watches, &wireless(vec![old(5)]), &mut memory), []);
        let charging = wireless(vec![device("耳機", 5, true)]);
        assert_eq!(sent_by(&watches, &charging, &mut memory), []);
        let low = wireless(vec![device("耳機", 5, false)]);
        assert_eq!(sent_by(&watches, &low, &mut memory).len(), 1);
        // 之後的舊讀數（電量較高）不代表充過電
        assert_eq!(sent_by(&watches, &wireless(vec![old(90)]), &mut memory), []);
        assert_eq!(sent_by(&watches, &low, &mut memory), []);
        // 只讀到無線裝置時，本機的紀錄不受影響
        let host = PowerReadings {
            battery: Some(BatterySnapshot {
                percent: Some(9),
                ..BatterySnapshot::default()
            }),
            ..PowerReadings::default()
        };
        assert_eq!(
            sent_by(&watches, &host, &mut memory),
            [(
                POWER.to_string(),
                "本機電量偏低".to_string(),
                "剩下 9%，記得充電。".to_string()
            )]
        );
        assert_eq!(sent_by(&watches, &low, &mut memory), []);
        assert_eq!(sent_by(&watches, &host, &mut memory), []);
    }

    #[test]
    fn each_card_keeps_its_own_switch_threshold_and_devices() {
        let two = wireless(vec![device("A", 8, false), device("B", 9, false)]);
        for (config, count) in [
            ("mode = multi-device", 2),
            ("mode = multi-device\nshow_wireless = false", 0),
            ("mode = single-device", 2),
            ("mode = single-device\ndevice_keyword = B", 1),
            ("mode = single-device\ntarget_mode = slot_1", 1),
            ("mode = single-device\ntarget_mode = device:B", 1),
            ("mode = single-device\ntarget_mode = host", 0),
            ("mode = multi-device\nlow_battery_warn = 5", 0),
            ("low_battery_notify = false", 0),
        ] {
            let watches: Vec<Watch> = watch(POWER, config).into_iter().collect();
            let out = sent_by(&watches, &two, &mut Vec::new());
            assert_eq!(out.len(), count, "{config}");
        }
    }

    #[test]
    fn a_refused_notice_is_tried_again_at_the_next_reading() {
        let watches = [watch(POWER, "").expect("預設開啟")];
        let low = wireless(vec![device("A", 8, false)]);
        let mut memory = Vec::new();
        check(&watches, &low, &mut memory, |_, _| false);
        assert_eq!(memory, Vec::<String>::new());
        assert_eq!(sent_by(&watches, &low, &mut memory).len(), 1);
    }

    #[test]
    fn nothing_is_read_when_no_card_wants_the_notice() {
        let of = |configs: &[&str]| {
            let watches: Vec<Watch> = configs.iter().filter_map(|c| watch(POWER, c)).collect();
            channels(&watches)
        };
        assert_eq!(of(&["low_battery_notify = false"]), []);
        assert_eq!(of(&[]), []);
        assert_eq!(
            of(&["mode = single-device\ntarget_mode = host"]),
            [TelemetryChannel::BatteryStatus]
        );
        assert_eq!(
            of(&["include_host_battery = false"]),
            [TelemetryChannel::WirelessDevices]
        );
        assert_eq!(of(&["", "low_battery_notify = false"]).len(), 2);
    }

    /// 收在堆疊後面的卡片沒有載入，仍然以它存下來的設定通知；改了設定就重新讀取。
    #[test]
    fn cards_behind_a_stack_are_watched_from_their_saved_settings() {
        let dir = std::env::temp_dir().join(format!("deskkit-low-battery-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("資料夾");
        let manifest = deskkit_common::WidgetManifest::from_toml_str(include_str!(
            "../../../widgets/widget-power/manifest.toml"
        ))
        .expect("manifest");
        let package = InstalledWidgetPackage {
            manifest,
            package_dir: dir.clone(),
            cwasm_path: dir.join("widget.cwasm"),
            manifest_sha256: String::new(),
            source: deskkit_common::package::PackageSource::Bundled,
        };
        let persisted = PersistedLayout {
            enabled_widgets: vec!["com.deskkit.time".into(), POWER.into()],
            ..PersistedLayout::default()
        };
        let mut low = LowBattery::default();
        assert!(low.reload(Some(&package), &persisted, &dir));
        assert_eq!(low.watches.len(), 1);
        assert_eq!(low.watches[0].warn, 15);
        assert!(!low.reload(Some(&package), &persisted, &dir));
        let off = BTreeMap::from([("low_battery_notify".to_string(), "false".to_string())]);
        crate::save_widget_config_dpapi(&dir, POWER, &off).expect("設定");
        assert!(low.reload(Some(&package), &persisted, &dir));
        assert_eq!(low.watches, []);
        // 移除卡片
        assert!(low.reload(Some(&package), &PersistedLayout::default(), &dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
