//! 由宿主提供的設定選項（`[[config]] options_from`）：選項不是寫死在資訊清單裡，而是目前實際有的東西。
//!
//! 來源有 [`POWER_DEVICES`]（本機電池與現在讀得到電量的無線裝置）與 [`HOME_DEVICES`]（使用者加入的
//! 家庭裝置）。以下的規則屬於前者；後者的值是隨機產生的本機編號。
//!
//! - 宿主以 [`power_devices`] 建立清單，管理中心與卡片選單以 [`fill`] 併進欄位的選項，兩邊的內容相同。
//! - 選了的裝置不在時，選項仍然留著並註明沒有連線，不會悄悄改成別的裝置。
//! - 存下來的值是裝置名稱；同名的裝置加上第幾部。不含路徑、序號與位址。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt;

use crate::family::registry::MODE_CONFIG_KEY;
use crate::{
    BatterySnapshot, ConfigChoiceOption, WidgetConfigField, WidgetManifest, WirelessDeviceBattery,
    WirelessDeviceKind,
};

/// 來源：本機電池與現在讀得到電量的無線裝置。值的格式見 [`DeviceChoice`]。
pub const POWER_DEVICES: &str = "power.devices";
/// 來源：使用者加入的家庭裝置。值為本機編號。
pub const HOME_DEVICES: &str = "home.devices";
/// 來源：認得、但現在沒有讀數的裝置（[`power_unread`]）。只供設定頁說明，不是可以選的項目。
pub const POWER_UNREAD: &str = "power.unread";
/// 來源：同廠牌、但不認得或沒有可用通道的裝置（[`power_unknown`]），一部一項。
pub const POWER_UNKNOWN: &str = "power.unknown";
/// 來源：要使用者說明是不是 PMO 鍵盤的接收器（[`power_receiver`]）；沒有插著時沒有項目。
pub const POWER_RECEIVER: &str = "power.receiver";
/// [`power_receiver`] 的項目的值：接收器拒絕提供電量。
pub const RECEIVER_REFUSED: &str = "refused";
/// 接收器完全沒有回答：可能睡著了，也可能同樣要先開始讀取階段。
pub const RECEIVER_SILENT: &str = "silent";
/// [`power_unread`] 中等著使用者開啟「嘗試讀取未實測的裝置」的項目的值。
pub const UNREAD_WAITING: &str = "waiting";
/// 宿主傳給裝置電量小工具的設定鍵：有幾個裝置等著使用者開啟讀取。
pub const DEVICES_WAITING_KEY: &str = "devices_waiting";
/// 使用 [`POWER_DEVICES`] 需要的遙測權限。
pub const POWER_DEVICES_PERMISSION: &str = "power.wireless_devices";
/// 裝置電量「顯示裝置」的設定鍵，值見 [`DeviceChoice`]。
pub const POWER_SHOWN_KEY: &str = "shown_devices";
/// 裝置電量「顯示風格」的設定鍵。
pub const POWER_STYLE_KEY: &str = "power_display_style";
/// 以前另外指定裝置名稱的設定；[`upgrade`] 把它併進選項的值。
const DEVICE_KEYWORD: &str = "device_keyword";
/// 裝置電量以前分成兩種內容時的設定；[`upgrade`] 換成上面兩個。
const OLD_TARGET: &str = "target_mode";
const OLD_ALL_STYLE: &str = "multi_device_display_style";
const OLD_ONE_STYLE: &str = "single_device_display_style";

const NOT_CONNECTED: &str = "沒有連線";
const NO_DEVICES: &str = "目前沒有偵測到無線裝置";

/// 選項由宿主補上的部分；資訊清單裡的選項全部是預設值。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OptionOrigin {
    /// 資訊清單宣告的
    #[default]
    Declared,
    /// 資訊清單宣告的舊選項（`legacy`），宿主確認現在可用而列出
    Revived,
    /// 宿主提供的
    Host,
}

/// 只在執行期使用、不寫進資訊清單的選項內容。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OptionExtra {
    /// 選項從哪裡來
    pub origin: OptionOrigin,
    /// 圖示名稱；沒有時為空字串
    pub icon: &'static str,
    /// 右側的次要文字（電量等）
    pub detail: String,
    /// 只是說明，不能選
    pub disabled: bool,
}

/// 一個來源目前的選項。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostOptionList {
    /// 來源名稱（`options_from`）
    pub source: String,
    /// 選項，依名稱排序
    pub options: Vec<ConfigChoiceOption>,
    /// 無線裝置的名稱，依宿主回報的順序；舊設定的「第幾台」以此為準
    names: Vec<String>,
}

/// 存在設定裡的「哪一部裝置」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceChoice {
    /// 全部裝置
    All,
    /// 電量最低的裝置
    Lowest,
    /// 本機電池
    Host,
    /// 名稱完全相同的第幾部（從 0 起算）
    Named(String, usize),
    /// 舊設定：名稱包含這段文字的第一部
    Matching(String),
    /// 舊設定：第幾台無線裝置（從 0 起算）
    Slot(usize),
}

impl DeviceChoice {
    /// 解析設定值；不認得的值為 [`Self::Lowest`]。
    #[must_use]
    pub fn parse(value: &str) -> Self {
        let value = value.trim();
        if let Some(name) = value.strip_prefix("device:") {
            return Self::Named(clean(name), 0);
        }
        if let Some((nth, name)) = value
            .strip_prefix("device#")
            .and_then(|rest| rest.split_once(':'))
        {
            let nth = nth.parse::<usize>().unwrap_or(1).max(1);
            return Self::Named(clean(name), nth - 1);
        }
        if let Some(text) = value.strip_prefix("match:") {
            return Self::Matching(clean(text));
        }
        match value {
            "all" => Self::All,
            "host" => Self::Host,
            "slot_1" => Self::Slot(0),
            "slot_2" => Self::Slot(1),
            "slot_3" => Self::Slot(2),
            _ => Self::Lowest,
        }
    }

    /// 這個選擇是 `names`（無線裝置的名稱，依宿主的順序）中的哪一部；
    /// 不是指定某一部無線裝置，或那一部不在時為 `None`。
    pub fn position<'a>(&self, mut names: impl Iterator<Item = &'a str>) -> Option<usize> {
        match self {
            Self::All | Self::Lowest | Self::Host => None,
            Self::Slot(index) => names.nth(*index).map(|_| *index),
            Self::Named(name, nth) => names
                .enumerate()
                .filter(|(_, other)| clean(other) == *name)
                .nth(*nth)
                .map(|(index, _)| index),
            Self::Matching(text) => {
                let text = text.to_lowercase();
                names.position(|other| other.to_lowercase().contains(&text))
            }
        }
    }

    /// 給人看的名稱；只有指定名稱的才有。
    #[must_use]
    pub fn name(&self) -> Option<String> {
        match self {
            Self::Named(name, nth) => Some(label(name, *nth)),
            Self::Matching(text) => Some(text.clone()),
            Self::All | Self::Lowest | Self::Host | Self::Slot(_) => None,
        }
    }

    /// 舊設定（第幾台、部分名稱）換成它現在指的那一部；那一部不在，或本來就不是舊設定時為 `None`。
    #[must_use]
    pub fn settled(&self, names: &[String]) -> Option<Self> {
        if !matches!(self, Self::Slot(_) | Self::Matching(_)) {
            return None;
        }
        let index = self.position(names.iter().map(String::as_str))?;
        let name = clean(&names[index]);
        let nth = names[..index].iter().filter(|n| clean(n) == name).count();
        Some(Self::Named(name, nth))
    }
}

impl fmt::Display for DeviceChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::All => f.write_str("all"),
            Self::Lowest => f.write_str("auto_lowest"),
            Self::Host => f.write_str("host"),
            Self::Named(name, 0) => write!(f, "device:{name}"),
            Self::Named(name, nth) => write!(f, "device#{}:{name}", nth + 1),
            Self::Matching(text) => write!(f, "match:{text}"),
            Self::Slot(index) => write!(f, "slot_{}", index + 1),
        }
    }
}

/// 設定檔與小工具的設定都是一行一項：控制字元換成空白，前後的空白不算。
fn clean(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    name.trim().to_string()
}

fn label(name: &str, nth: usize) -> String {
    if nth == 0 {
        name.to_string()
    } else {
        format!("{name}（第 {} 部）", nth + 1)
    }
}

fn option(value: String, label: String, extra: OptionExtra) -> ConfigChoiceOption {
    ConfigChoiceOption {
        value,
        label,
        legacy: false,
        picture: String::new(),
        description: String::new(),
        same_at: Vec::new(),
        extra,
    }
}

/// [`HOME_DEVICES`] 目前的清單；每一台為 `(本機編號, 名稱, 房間)`。
#[must_use]
pub fn home_devices<'a>(
    devices: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
) -> HostOptionList {
    HostOptionList {
        source: HOME_DEVICES.to_string(),
        options: devices
            .map(|(id, name, room)| {
                let extra = OptionExtra {
                    origin: OptionOrigin::Host,
                    detail: room.to_string(),
                    ..OptionExtra::default()
                };
                option(id.to_string(), name.to_string(), extra)
            })
            .collect(),
        names: Vec::new(),
    }
}

/// [`POWER_DEVICES`] 目前的清單；`now_unix_ms` 用來寫出舊讀數是多久以前的。
#[must_use]
pub fn power_devices(
    battery: Option<&BatterySnapshot>,
    wireless: &[WirelessDeviceBattery],
    now_unix_ms: u64,
) -> HostOptionList {
    let extra = |icon, detail| OptionExtra {
        origin: OptionOrigin::Host,
        icon,
        detail,
        disabled: false,
    };
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut devices: Vec<ConfigChoiceOption> = wireless
        .iter()
        .map(|dev| {
            let name = clean(&dev.name);
            let count = seen.entry(name.clone()).or_default();
            let nth = std::mem::replace(count, *count + 1);
            let icon = match dev.kind {
                WirelessDeviceKind::Mouse => "mouse",
                WirelessDeviceKind::Keyboard => "keyboard",
                WirelessDeviceKind::Headset => "headset",
                WirelessDeviceKind::Gamepad => "gamepad",
                WirelessDeviceKind::Other => "battery",
            };
            let detail = match dev.age_secs(now_unix_ms).map(|secs| (secs / 60).max(1)) {
                None => dev.level_text(),
                Some(mins @ 0..60) => format!("{} · {mins} 分鐘前", dev.level_text()),
                Some(mins) => format!("{} · {} 小時前", dev.level_text(), mins / 60),
            };
            let text = label(&name, nth);
            option(
                DeviceChoice::Named(name, nth).to_string(),
                text,
                extra(icon, detail),
            )
        })
        .collect();
    devices.sort_by_cached_key(|o| (o.label.to_lowercase(), o.value.clone()));
    let host = battery.and_then(|b| b.percent).map(|percent| {
        let detail = format!("{}%", percent.min(100));
        option(
            DeviceChoice::Host.to_string(),
            "本機電池".to_string(),
            extra("laptop", detail),
        )
    });
    HostOptionList {
        source: POWER_DEVICES.to_string(),
        options: host.into_iter().chain(devices).collect(),
        names: wireless.iter().map(|dev| dev.name.clone()).collect(),
    }
}

/// [`POWER_UNREAD`] 的清單：每一項為（產品名稱, 原因, 是否等著使用者開啟讀取）。
pub fn power_unread(items: impl Iterator<Item = (String, &'static str, bool)>) -> HostOptionList {
    let row = |(name, why, waiting): (String, &str, bool)| {
        let value = if waiting { UNREAD_WAITING } else { "" };
        let extra = OptionExtra {
            origin: OptionOrigin::Host,
            detail: why.to_string(),
            disabled: true,
            ..OptionExtra::default()
        };
        option(value.to_string(), clean(&name), extra)
    };
    HostOptionList {
        source: POWER_UNREAD.to_string(),
        options: items.map(row).collect(),
        names: Vec::new(),
    }
}

/// [`POWER_RECEIVER`] 的清單：`(得到結果時的讀取方式, 原因, 種類)`；讀得到時原因為空字串。種類為
/// [`RECEIVER_REFUSED`]、[`RECEIVER_SILENT`] 或空字串。
#[must_use]
pub fn power_receiver(found: Option<(&'static str, &'static str, &'static str)>) -> HostOptionList {
    let row = |(mode, why, kind): (&str, &str, &str)| {
        let extra = OptionExtra {
            origin: OptionOrigin::Host,
            detail: why.to_string(),
            disabled: true,
            ..OptionExtra::default()
        };
        option(kind.to_string(), mode.to_string(), extra)
    };
    HostOptionList {
        source: POWER_RECEIVER.to_string(),
        options: found.into_iter().map(row).collect(),
        names: Vec::new(),
    }
}

/// [`POWER_UNKNOWN`] 的清單；只有數量，內容在使用者要複製時才讀取。
#[must_use]
pub fn power_unknown(count: usize) -> HostOptionList {
    HostOptionList {
        source: POWER_UNKNOWN.to_string(),
        options: vec![ConfigChoiceOption::default(); count],
        names: Vec::new(),
    }
}

/// 把 `lists` 中這個欄位的來源併進選項；重複呼叫的結果相同。欄位沒有 `options_from` 時不變。
///
/// 資訊清單宣告的選項排在前面。`value` 是目前的設定值：舊的寫法找得到裝置時改成新的寫法；
/// 找不到對應的選項時補上一項並註明沒有連線。
pub fn fill(field: &mut WidgetConfigField, value: &mut String, lists: &[HostOptionList]) {
    if field.options_from.is_empty() {
        return;
    }
    field.options.retain_mut(|o| {
        o.legacy |= o.extra.origin == OptionOrigin::Revived;
        let declared = o.extra.origin != OptionOrigin::Host;
        o.extra = OptionExtra::default();
        declared
    });
    let list = lists.iter().find(|list| list.source == field.options_from);
    if let Some(settled) = list.and_then(|list| DeviceChoice::parse(value).settled(&list.names)) {
        *value = settled.to_string();
    }
    for fresh in list.iter().flat_map(|list| &list.options) {
        match field.options.iter_mut().find(|o| o.value == fresh.value) {
            Some(declared) => {
                declared.extra = fresh.extra.clone();
                if std::mem::take(&mut declared.legacy) {
                    declared.extra.origin = OptionOrigin::Revived;
                } else {
                    declared.extra.origin = OptionOrigin::Declared;
                }
            }
            None => field.options.push(fresh.clone()),
        }
    }
    let host_only = |text: String, value: String, disabled| {
        let extra = OptionExtra {
            origin: OptionOrigin::Host,
            disabled,
            ..OptionExtra::default()
        };
        option(value, text, extra)
    };
    match field.options.iter_mut().find(|o| o.value == *value) {
        Some(current) if current.legacy && list.is_some() => {
            current.extra.detail = NOT_CONNECTED.to_string();
        }
        Some(_) => {}
        None => {
            if let Some(name) = DeviceChoice::parse(value).name() {
                // 宿主還沒給清單時不能說沒有連線
                let text = if list.is_some() {
                    format!("{name}（{NOT_CONNECTED}）")
                } else {
                    name
                };
                field.options.push(host_only(text, value.clone(), false));
            }
        }
    }
    if list.is_some_and(|list| list.source == POWER_DEVICES && list.names.is_empty()) {
        let text = NO_DEVICES.to_string();
        field.options.push(host_only(text, String::new(), true));
    }
}

/// 讀取舊的設定。可以重複呼叫：換過的舊設定回到預設值，之後的選擇不會再被它蓋掉。
///
/// - 另外一項的「依名稱指定裝置」併進選項的值；名稱優先於原本的選擇，與以前相同。
/// - 「裝置電量」與「單一裝置」兩種內容（`mode`）換成 [`POWER_SHOWN_KEY`] 與 [`POWER_STYLE_KEY`]，
///   顯示的裝置不變。
pub fn upgrade(manifest: &WidgetManifest, values: &mut BTreeMap<String, String>) {
    let Some(field) = manifest
        .config
        .iter()
        .find(|field| field.options_from == POWER_DEVICES)
    else {
        return;
    };
    let merged = field.key == POWER_SHOWN_KEY;
    let keyword = values.get_mut(DEVICE_KEYWORD).map(std::mem::take);
    let keyword = keyword.map(|text| clean(&text)).unwrap_or_default();
    if !keyword.is_empty() {
        let choice = DeviceChoice::Matching(keyword).to_string();
        let key = if merged { OLD_TARGET } else { &field.key };
        values.insert(key.to_string(), choice);
    }
    if merged {
        merge_power_contents(values);
    }
}

/// 裝置電量的兩種內容換成「顯示裝置」與「顯示風格」。只有舊版存的設定才有 `mode`；
/// 沒有寫出 `mode` 的舊設定是總覽，看得出來的只有改過的樣式。
fn merge_power_contents(values: &mut BTreeMap<String, String>) {
    let mode = values.remove(MODE_CONFIG_KEY);
    let mut take = |key: &str, default: &str| {
        let old = values.get_mut(key)?;
        Some(std::mem::replace(old, default.to_string())).filter(|value| value != default)
    };
    let target = take(OLD_TARGET, "auto_lowest");
    let rings = take(OLD_ALL_STYLE, "bars").is_some_and(|style| style == "rings");
    let number = take(OLD_ONE_STYLE, "ring").is_some_and(|style| style == "horizontal_bar");
    let (shown, style) = match mode.as_deref() {
        Some("single-device") => (
            target.unwrap_or_else(|| DeviceChoice::Lowest.to_string()),
            if number { "number" } else { "rings" },
        ),
        None if !rings => return,
        _ => (
            DeviceChoice::All.to_string(),
            if rings { "rings" } else { "bars" },
        ),
    };
    values.insert(POWER_SHOWN_KEY.to_string(), shown);
    values.insert(POWER_STYLE_KEY.to_string(), style.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ConfigFieldType, WirelessBatteryDetails};

    fn device(name: &str, percent: u8) -> WirelessDeviceBattery {
        WirelessDeviceBattery {
            name: name.to_string(),
            kind: WirelessDeviceKind::Mouse,
            percent,
            ..WirelessDeviceBattery::default()
        }
    }

    fn list(names: &[&str]) -> Vec<HostOptionList> {
        let devices: Vec<_> = (50..).zip(names).map(|(p, n)| device(n, p)).collect();
        let battery = BatterySnapshot {
            percent: Some(80),
            ..BatterySnapshot::default()
        };
        vec![power_devices(Some(&battery), &devices, 0)]
    }

    fn manifest() -> WidgetManifest {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../widgets/widget-power/manifest.toml"
        );
        let raw = std::fs::read_to_string(path).expect("manifest");
        WidgetManifest::from_toml_str(&raw).expect("valid")
    }

    fn field() -> WidgetConfigField {
        let config = manifest().config;
        let mut all = config.into_iter();
        all.find(|f| f.options_from == POWER_DEVICES)
            .expect("field")
    }

    /// 填入後看得到的選項與目前的值。
    fn shown(value: &str, lists: &[HostOptionList]) -> (Vec<String>, String) {
        let mut field = field();
        let mut value = value.to_string();
        fill(&mut field, &mut value, lists);
        let once = field.clone();
        fill(&mut field, &mut value, lists);
        assert_eq!(field, once, "重複填入的結果相同");
        let labels = field
            .options
            .iter()
            .filter(|o| !o.legacy || o.value == value)
            .map(|o| format!("{}|{}", o.label, o.extra.detail))
            .collect();
        (labels, value)
    }

    #[test]
    fn the_list_is_what_is_connected_now() {
        let (labels, value) = shown("auto_lowest", &list(&["雷柏 VT9 Pro", "AirPods Pro"]));
        assert_eq!(value, "auto_lowest");
        assert_eq!(
            labels,
            [
                "全部裝置|",
                "電量最低的裝置|",
                "本機電池|80%",
                "AirPods Pro|51%",
                "雷柏 VT9 Pro|50%"
            ]
        );
        let (labels, _) = shown("auto_lowest", &[power_devices(None, &[], 0)]);
        assert_eq!(
            labels,
            ["全部裝置|", "電量最低的裝置|", "目前沒有偵測到無線裝置|"]
        );
        let mut field = field();
        fill(
            &mut field,
            &mut "auto_lowest".to_string(),
            &[power_devices(None, &[], 0)],
        );
        assert!(field.options.last().is_some_and(|o| o.extra.disabled));
        // 宿主還沒給清單時不能說沒有裝置
        assert_eq!(
            shown("auto_lowest", &[]).0,
            ["全部裝置|", "電量最低的裝置|"]
        );
    }

    #[test]
    fn identical_names_are_told_apart() {
        let lists = list(&["AirPods Pro", "雷柏 VT9 Pro", "AirPods Pro"]);
        let (labels, value) = shown("device#2:AirPods Pro", &lists);
        assert_eq!(value, "device#2:AirPods Pro");
        assert_eq!(
            labels[3..5],
            ["AirPods Pro|50%", "AirPods Pro（第 2 部）|52%"]
        );
        let names = ["AirPods Pro", "雷柏 VT9 Pro", "AirPods Pro"];
        let at = |value: &str| DeviceChoice::parse(value).position(names.into_iter());
        assert_eq!(at("device:AirPods Pro"), Some(0));
        assert_eq!(at("device#2:AirPods Pro"), Some(2));
        assert_eq!(at("device#3:AirPods Pro"), None);
        assert_eq!(at("device:AirPods"), None, "名稱要完全相同");
    }

    #[test]
    fn a_missing_device_stays_chosen() {
        for value in ["device:雷柏 VT9 Pro", "match:雷柏 VT9 Pro"] {
            let (labels, kept) = shown(value, &list(&["AirPods"]));
            assert_eq!(kept, value);
            assert_eq!(labels.last().unwrap(), "雷柏 VT9 Pro（沒有連線）|");
        }
        let (labels, _) = shown("device#2:A", &list(&["A"]));
        assert_eq!(labels.last().unwrap(), "A（第 2 部）（沒有連線）|");
        // 接回來之後就是一般的選項
        let (labels, _) = shown("device:雷柏 VT9 Pro", &list(&["雷柏 VT9 Pro"]));
        assert_eq!(labels.last().unwrap(), "雷柏 VT9 Pro|50%");
        // 桌機選了本機電池
        let (labels, value) = shown("host", &[power_devices(None, &[device("A", 9)], 0)]);
        assert_eq!(
            (labels[2].as_str(), value.as_str()),
            ("本機電池|沒有連線", "host")
        );
    }

    /// 舊設定的每一種寫法：找得到就換成那一部，找不到就維持並註明。
    #[test]
    fn old_settings_point_at_the_same_device() {
        let lists = list(&["AirPods", "滑鼠", "滑鼠"]);
        for (old, new) in [
            ("slot_1", "device:AirPods"),
            ("slot_2", "device:滑鼠"),
            ("slot_3", "device#2:滑鼠"),
            ("match:airpods", "device:AirPods"),
            ("match:鼠", "device:滑鼠"),
            ("match:沒有", "match:沒有"),
            ("host", "host"),
            ("auto_lowest", "auto_lowest"),
            ("", ""),
        ] {
            assert_eq!(shown(old, &lists).1, new, "{old}");
        }
        let (labels, value) = shown("slot_3", &list(&["AirPods"]));
        assert_eq!(value, "slot_3");
        assert!(labels.contains(&"第 3 台無線裝置|沒有連線".to_string()));

        let values = |target: &str, keyword: &str| {
            let old = [
                ("mode", "single-device"),
                (OLD_TARGET, target),
                (DEVICE_KEYWORD, keyword),
            ];
            let values = upgraded(&old);
            assert_eq!(values[DEVICE_KEYWORD], "");
            values[POWER_SHOWN_KEY].clone()
        };
        assert_eq!(values("slot_2", ""), "slot_2");
        assert_eq!(values("host", " AirPods "), "match:AirPods");
        assert_eq!(values("device:A", ""), "device:A");
    }

    /// 讀取設定檔的內容（以資訊清單的預設值補齊）；再讀一次的結果相同。
    fn upgraded(stored: &[(&str, &str)]) -> BTreeMap<String, String> {
        let manifest = manifest();
        let mut values = manifest.default_config_map();
        let stored = stored.iter();
        values.extend(stored.map(|(k, v)| ((*k).to_string(), (*v).to_string())));
        upgrade(&manifest, &mut values);
        let again = values.clone();
        upgrade(&manifest, &mut values);
        assert_eq!(values, again, "再讀一次");
        values
    }

    /// 兩種內容合併之前的卡片：看的裝置不變，樣式換成最接近的。
    #[test]
    fn the_two_old_power_contents_become_two_settings() {
        for (stored, shown, style) in [
            (&[][..], "all", "bars"),
            (&[("mode", "multi-device")], "all", "bars"),
            (&[(OLD_ALL_STYLE, "rings")], "all", "rings"),
            (
                &[("mode", "multi-device"), (OLD_ALL_STYLE, "rings")],
                "all",
                "rings",
            ),
            // 另一種內容留下的設定與現在的內容無關
            (
                &[
                    ("mode", "multi-device"),
                    (OLD_TARGET, "device:A"),
                    (OLD_ONE_STYLE, "horizontal_bar"),
                ],
                "all",
                "bars",
            ),
            (&[("mode", "single-device")], "auto_lowest", "rings"),
            (
                &[
                    ("mode", "single-device"),
                    (OLD_TARGET, "device#2:A"),
                    (OLD_ONE_STYLE, "horizontal_bar"),
                    (OLD_ALL_STYLE, "rings"),
                ],
                "device#2:A",
                "number",
            ),
        ] {
            let mut values = upgraded(stored);
            assert_eq!(values[POWER_SHOWN_KEY], shown, "{stored:?}");
            assert_eq!(values[POWER_STYLE_KEY], style, "{stored:?}");
            assert_eq!(values.get("mode"), None, "{stored:?}");
            // 之後的選擇不會被舊設定蓋回去
            values.insert(POWER_SHOWN_KEY.to_string(), "host".to_string());
            values.insert(POWER_STYLE_KEY.to_string(), "columns".to_string());
            let chosen = values.clone();
            upgrade(&manifest(), &mut values);
            assert_eq!(values, chosen, "{stored:?}");
        }
    }

    #[test]
    fn values_are_one_line_and_survive_a_round_trip() {
        let odd = power_devices(None, &[device(" A=B\n# 7:x ", 5)], 0);
        let value = odd.options[0].value.clone();
        assert_eq!(value, "device:A=B # 7:x");
        assert_eq!(DeviceChoice::parse(&value).to_string(), value);
        let names = [" A=B\n# 7:x "];
        assert_eq!(
            DeviceChoice::parse(&value).position(names.into_iter()),
            Some(0)
        );
    }

    #[test]
    fn old_readings_say_how_old_they_are() {
        let mut old = device("A", 74);
        old.details = Some(WirelessBatteryDetails {
            old_since_ms: Some(0),
            ..WirelessBatteryDetails::default()
        });
        let detail = |now| {
            power_devices(None, &[old.clone()], now).options[0]
                .extra
                .detail
                .clone()
        };
        assert_eq!(detail(12 * 60_000), "74% · 12 分鐘前");
        assert_eq!(detail(3 * 3_600_000), "74% · 3 小時前");
    }

    #[test]
    fn a_source_needs_a_choice_and_its_permission() {
        assert_eq!(field().field_type, ConfigFieldType::Choice);
        let mut manifest = manifest();
        manifest.validate().expect("valid");
        manifest.permissions.telemetry.clear();
        manifest.permissions.telemetry_by_mode.clear();
        assert!(manifest.validate().is_err());
    }
}
