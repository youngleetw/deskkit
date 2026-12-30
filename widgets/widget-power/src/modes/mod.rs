//! 卡片的兩個設定：顯示哪些裝置、用哪一種風格；依實際的台數選擇總覽或一部裝置的版面。

#![forbid(unsafe_code)]

mod columns;
mod concentric;
mod focus;
mod graphs;
mod large;
mod multi_device;
mod single_device;

use deskkit_sdk::WidgetSize;
use deskkit_sdk::host_options::{DeviceChoice, POWER_SHOWN_KEY, POWER_STYLE_KEY};

use crate::shared::{Card, Device, Notice, PowerData, parse_bool};

/// 顯示風格。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Style {
    /// 清單：名稱、電量條與百分比，一台一列
    #[default]
    Bars,
    /// 圓環：一台一個
    Rings,
    /// 同心圓：一台一圈，每一圈一種顏色
    Concentric,
    /// 直條：由下往上填滿的電池，並排
    Columns,
    /// 大數字：電量最低（或選定）的一台
    Number,
}

impl Style {
    fn parse(value: &str) -> Self {
        match value {
            "rings" => Self::Rings,
            "concentric" => Self::Concentric,
            "columns" => Self::Columns,
            "number" => Self::Number,
            _ => Self::Bars,
        }
    }
}

/// 卡片的設定。
#[derive(Debug)]
pub struct Settings {
    shown: DeviceChoice,
    include_host: bool,
    show_wireless: bool,
    style: Style,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            shown: DeviceChoice::All,
            include_host: true,
            show_wireless: true,
            style: Style::default(),
        }
    }
}

impl Settings {
    /// 套用一個設定鍵；不認得的鍵略過。
    pub fn apply(&mut self, key: &str, value: &str) {
        match key {
            POWER_SHOWN_KEY => self.shown = DeviceChoice::parse(value),
            POWER_STYLE_KEY => self.style = Style::parse(value),
            "include_host_battery" => self.include_host = parse_bool(value),
            "show_wireless" => self.show_wireless = parse_bool(value),
            _ => {}
        }
    }

    /// 全部裝置，電量低者優先；電量相同時本機在前，其餘維持宿主的順序。
    fn all(&self, data: &PowerData) -> Vec<Device> {
        let host = data.host().filter(|_| self.include_host);
        let wireless = data.wireless().filter(|_| self.show_wireless);
        let mut devices: Vec<Device> = host.into_iter().chain(wireless).collect();
        devices.sort_by_key(|d| d.percent);
        devices
    }

    /// 選定的那一部；不在時為 `None`，不改成別的裝置。
    fn chosen(&self, data: &PowerData) -> Option<Device> {
        match &self.shown {
            DeviceChoice::All | DeviceChoice::Lowest => data
                .wireless()
                .min_by_key(|d| (d.charging, d.percent))
                .or_else(|| data.host()),
            DeviceChoice::Host => data.host(),
            choice => {
                let devices: Vec<Device> = data.wireless().collect();
                let at = choice.position(devices.iter().map(|dev| dev.name.as_str()))?;
                devices.into_iter().nth(at)
            }
        }
    }

    /// 沒有裝置可以顯示時的說明。
    fn notice(&self, data: &PowerData) -> Notice {
        if data.is_loading() {
            return Notice::loading(data);
        }
        match &self.shown {
            DeviceChoice::All if !self.include_host && !self.show_wireless => {
                Notice::plain("沒有選擇裝置", &["沒有選擇", "裝置"], "請在設定中開啟")
            }
            DeviceChoice::All | DeviceChoice::Lowest => Notice::no_devices(data),
            DeviceChoice::Host => Notice {
                icon: "laptop",
                ..Notice::plain("沒有電池", &["沒有電池"], "這台電腦沒有內建電池")
            },
            choice => Notice {
                title: choice.name(),
                ..Notice::plain(
                    "這部裝置沒有連線",
                    &["這部裝置", "沒有連線"],
                    "確認裝置已開機並連線",
                )
            },
        }
    }
}

/// 卡面。
pub fn render(data: &PowerData, settings: &Settings, size: WidgetSize) -> Card {
    let style = settings.style;
    if settings.shown == DeviceChoice::All {
        return match settings.all(data).as_slice() {
            [] => settings.notice(data).card(data, size),
            // 只有一台時與選定那一台的畫面相同
            [only] => single_device::card(data, only, &[], style, size),
            all => multi_device::card(data, all, style, size),
        };
    }
    settings.chosen(data).map_or_else(
        || settings.notice(data).card(data, size),
        |dev| single_device::card(data, &dev, &data.others(&dev), style, size),
    )
}
