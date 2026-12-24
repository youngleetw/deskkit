//! 低電量通知：每部裝置每次放電只通知一次。
//!
//! - 只看目前的讀數：充電中與沿用的舊讀數不通知（規則同卡片上的紅字，見 [`PowerData::is_low`]）。
//! - 開始充電，或電量回到門檻以上 [`REARM_ABOVE`] 個百分點，才會再通知下一次。
//! - 通知過的裝置記在宿主的 KV：重新啟動或重新載入不會再通知同一次。

#![forbid(unsafe_code)]

use deskkit_sdk::{BatteryPrecision, ClickAction, Notification, Urgency, host_kv_set, host_notify};

use crate::shared::{Device, PowerData, parse_bool};

/// 已通知過的裝置（一行一部）。
pub const KV_KEY: &str = "low_battery_sent";
/// 高於門檻多少個百分點才算充過電或換過電池。
const REARM_ABOVE: u8 = 10;
/// 最多記住幾部裝置。
const MAX_DEVICES: usize = 32;
/// 太晚才顯示的不再補發。
const EXPIRES_SECS: u32 = 3_600;

/// 低電量通知的狀態。
#[derive(Debug)]
pub struct Alerts {
    on: bool,
    /// 這次放電已經通知過的裝置，舊的在前
    sent: Vec<String>,
}

impl Default for Alerts {
    fn default() -> Self {
        Self {
            on: true,
            sent: Vec::new(),
        }
    }
}

impl Alerts {
    pub fn set_on(&mut self, value: &str) {
        self.on = parse_bool(value);
    }

    /// 載入時：已經通知過哪些裝置。
    pub fn restore(&mut self, raw: &str) {
        self.sent = raw
            .lines()
            .filter(|line| !line.is_empty())
            .take(MAX_DEVICES)
            .map(str::to_string)
            .collect();
    }

    /// 收到新的讀數：該通知的通知，充過電的重新開始計算。`devices` 為這張卡片會顯示的裝置。
    pub fn check(&mut self, data: &PowerData, devices: &[Device]) {
        if !self.on {
            return;
        }
        let before = self.sent.clone();
        let mut seen: Vec<String> = Vec::new();
        for dev in devices {
            let key = key_of(dev);
            // 同名的兩部裝置分不出是哪一部：當成一部
            if seen.contains(&key) {
                continue;
            }
            let same = || devices.iter().filter(|other| key_of(other) == key);
            let low = same().find(|dev| data.is_low(dev));
            let recovered = same().all(|dev| recovered(data, dev));
            match (low, self.sent.contains(&key)) {
                (Some(dev), false) => {
                    // 超出通知上限：下一批讀數再試
                    if host_notify(&message(dev)).is_ok() {
                        self.sent.push(key.clone());
                    }
                }
                (None, true) if recovered => self.sent.retain(|sent| *sent != key),
                _ => {}
            }
            seen.push(key);
        }
        let excess = self.sent.len().saturating_sub(MAX_DEVICES);
        self.sent.drain(..excess);
        if self.sent != before {
            // 寫不進去時最多在重新載入後多通知一次
            let _ = host_kv_set(KV_KEY, &self.sent.join("\n"));
        }
    }
}

/// 種類與名稱；名稱中的換行換成空白，一部裝置佔一行。
fn key_of(dev: &Device) -> String {
    let name: String = dev
        .name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    format!("{}|{name}", dev.icon)
}

/// 充過電或換過電池；舊讀數說明不了現在的情況。
const fn recovered(data: &PowerData, dev: &Device) -> bool {
    dev.age_mins.is_none()
        && (dev.charging || dev.percent >= data.low_battery_warn.saturating_add(REARM_ABOVE))
}

fn message(dev: &Device) -> Notification {
    let body = if dev.precision() == BatteryPrecision::Level {
        // 來源只給等級，沒有百分比可寫
        format!("目前電量為「{}」，記得充電。", dev.percent_text())
    } else {
        format!("剩下 {}，記得充電。", dev.percent_text())
    };
    Notification {
        title: format!("{}電量偏低", spaced(&dev.name)),
        body,
        urgency: Urgency::Normal,
        on_click: ClickAction::RevealWidget,
        expires_after_secs: Some(EXPIRES_SECS),
    }
}

/// 名稱以英文或數字結尾時，和後面的中文之間空一格。
fn spaced(name: &str) -> String {
    if name.ends_with(|c: char| c.is_ascii_alphanumeric()) {
        format!("{name} ")
    } else {
        name.to_string()
    }
}
