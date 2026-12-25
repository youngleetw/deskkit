//! 兩種模式共用的資料、狀態字詞、配色與版面元件。

#![forbid(unsafe_code)]

use deskkit_sdk::{
    BatteryPart, BatteryPartKind, BatteryPrecision, BatterySnapshot, CARD_GAP_TIGHT_DIP,
    CARD_PADDING_DIP, CARD_PADDING_SLIM_DIP, DataWait, FONT_BODY_MIN_DIP, FONT_SECONDARY_MIN_DIP,
    FlatUiNode, MaskedTelemetryBatch, Refresh, SemanticColor, UiNode, WidgetSize,
    WirelessDeviceBattery, WirelessDeviceKind, host_kv_set, refresh::Outcome,
};

use crate::history::{History, KV_KEY};

/// 多裝置總覽與沒有裝置時的卡片標題。
pub const TITLE: &str = "電池";

/// 兩次「立即更新」的最短間隔：讀取本機資料，不受網路服務限制。
const REFRESH_GAP_MS: u64 = 5_000;

/// 圓環的最小邊長 (DIP)，由版面引擎規定。
const RING_MIN_DIP: f32 = 64.0;

/// 剩餘高度的分配權重倍率：遠大於引擎給格線與圓環列的下限 1，分配結果只取決於 [`Card`] 的設計值。
const GROW_SCALE: f32 = 1_000.0;

/// 解析布林設定值。
pub fn parse_bool(value: &str) -> bool {
    matches!(value, "true" | "1")
}

/// 一部裝置（本機電池或無線週邊）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// 圖示名稱
    pub icon: &'static str,
    /// 裝置類型
    pub kind: &'static str,
    /// 裝置名稱
    pub name: String,
    /// 電量百分比；來源只給等級時為代表值，只用來排序與判斷低電量
    pub percent: u8,
    /// 給人看的電量（`85%`、`約 70%`、`低`）
    level: String,
    /// 圓環與電量條的填滿比例（百分之一）
    fill_pct: u8,
    /// 電量的精確程度
    precision: BatteryPrecision,
    /// 是否充電中（本機為接上電源）
    pub charging: bool,
    /// 連線方式；本機為空字串
    pub protocol: String,
    /// 本機電池才有的資訊
    pub host: Option<HostFacts>,
    /// 左耳、右耳、充電盒；沒有分開回報的裝置為 `None`
    pub parts: Option<[Part; 3]>,
    /// 沿用的舊讀數是幾分鐘前讀到的；目前的讀數為 `None`
    pub age_mins: Option<u64>,
    /// 來源有說明是否充電中
    charging_known: bool,
}

/// 耳機的一個部位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    /// 名稱
    pub name: &'static str,
    /// 電量百分比；沒有回報時為 `None`
    pub percent: Option<u8>,
    /// 是否充電中；來源沒有說明時為 `false`
    pub charging: bool,
}

impl Part {
    /// 一個字的名稱：左、右、盒，並排時就分得出來。
    pub fn short_name(&self) -> &'static str {
        match self.name {
            "左耳" => "左",
            "右耳" => "右",
            _ => "盒",
        }
    }

    /// 電量文字；沒有回報時為「--」。
    pub fn text(&self) -> String {
        self.percent
            .map_or_else(|| "--".to_string(), |percent| format!("{percent}%"))
    }
}

/// 左耳、右耳與充電盒，順序固定；三項都沒有電量時為 `None`。
fn earbuds(dev: &WirelessDeviceBattery, current: bool) -> Option<[Part; 3]> {
    let part = |name, kind| {
        let found: Option<BatteryPart> = dev.part(kind);
        Part {
            name,
            percent: found.and_then(|p| p.percent).map(|p| p.min(100)),
            charging: current && found.and_then(|p| p.charging) == Some(true),
        }
    };
    let parts = [
        part("左耳", BatteryPartKind::Left),
        part("右耳", BatteryPartKind::Right),
        part("充電盒", BatteryPartKind::Case),
    ];
    parts.iter().any(|p| p.percent.is_some()).then_some(parts)
}

/// 本機電池才有的資訊；系統沒有提供時為 `None`，不估算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostFacts {
    /// 剩餘使用分鐘數
    pub remaining_mins: Option<u32>,
    /// 電池健康度百分比
    pub health_pct: Option<u8>,
    /// 充電循環次數
    pub cycle_count: Option<u32>,
    /// 滿電容量 (mWh)
    pub full_mwh: Option<u32>,
    /// 設計容量 (mWh)
    pub designed_mwh: Option<u32>,
    /// 省電模式是否開啟
    pub saver: bool,
}

impl Device {
    fn wireless(dev: &WirelessDeviceBattery, now_ms: u64) -> Self {
        let age_mins = dev.age_secs(now_ms).map(|secs| (secs / 60).max(1));
        let (icon, kind) = match dev.kind {
            WirelessDeviceKind::Mouse => ("mouse", "滑鼠"),
            WirelessDeviceKind::Keyboard => ("keyboard", "鍵盤"),
            WirelessDeviceKind::Headset => ("headset", "耳機"),
            WirelessDeviceKind::Gamepad => ("gamepad", "手把"),
            WirelessDeviceKind::Other => ("battery", "週邊"),
        };
        Self {
            icon,
            kind,
            name: dev.name.clone(),
            percent: dev.percent.min(100),
            level: dev.level_text(),
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            fill_pct: (dev.level_ratio() * 100.0).round() as u8,
            precision: dev.precision(),
            // 舊讀數不代表現在還在充電
            charging: dev.charging && age_mins.is_none(),
            protocol: match dev.source() {
                "BLE" | "Bluetooth" => "藍牙".to_string(),
                // 廠商通訊協定（HID++、Razer HID…）對使用者沒有意義，只說是無線連線
                source if source.contains("HID") => "無線".to_string(),
                other => other.to_string(),
            },
            host: None,
            parts: earbuds(dev, age_mins.is_none()),
            age_mins,
            charging_known: !dev.charging_unknown(),
        }
    }

    fn from_host(battery: &BatterySnapshot) -> Option<Self> {
        battery.percent.map(|percent| Self {
            icon: "laptop",
            kind: "本機電池",
            name: "本機".to_string(),
            percent: percent.min(100),
            level: format!("{}%", percent.min(100)),
            fill_pct: percent.min(100),
            precision: BatteryPrecision::Exact,
            charging: battery.ac_powered,
            protocol: String::new(),
            host: Some(HostFacts {
                remaining_mins: battery.remaining_secs.map(|s| s / 60).filter(|m| *m > 0),
                health_pct: battery.health_pct,
                cycle_count: battery.cycle_count,
                full_mwh: battery.full_charged_capacity_mwh.filter(|mwh| *mwh > 0),
                designed_mwh: battery.designed_capacity_mwh.filter(|mwh| *mwh > 0),
                saver: battery.battery_saver,
            }),
            parts: None,
            age_mins: None,
            charging_known: true,
        })
    }

    /// 電量比例。
    pub fn ratio(&self) -> f32 {
        f32::from(self.fill_pct) / 100.0
    }

    /// 電量文字：百分比，或來源只給等級時的「約 N%」與低／中／高。
    pub fn percent_text(&self) -> String {
        self.level.clone()
    }

    /// 電量至少上升幾個百分點才算充過電：無線裝置由電壓換算，閒置後會自己回升一些；
    /// 每 10% 一格的要跳兩格。
    pub const fn clear_rise(&self) -> u8 {
        match (&self.host, self.precision) {
            (Some(_), _) => 5,
            (None, BatteryPrecision::Exact) => 15,
            (None, _) => 20,
        }
    }

    /// 「N 分鐘前」；目前的讀數為 `None`。
    pub fn age_text(&self) -> Option<String> {
        self.age_mins.map(|mins| match mins {
            0..60 => format!("{mins} 分鐘前"),
            _ => format!("{} 小時前", mins / 60),
        })
    }

    /// 確定現在使用電池：不是舊讀數，而且來源說明了沒有在充電。
    pub const fn on_battery(&self) -> bool {
        self.charging_known && !self.charging && self.age_mins.is_none()
    }

    /// 寫成一行的各部位電量，在 `width_dip` 內盡量寫完整；沒有回報的部位不寫。
    pub fn parts_line(&self, width_dip: f32) -> Option<String> {
        let known = || {
            self.parts
                .iter()
                .flatten()
                .filter_map(|p| p.percent.map(|percent| (p, percent)))
        };
        let lines = [
            join(
                known().map(|(part, p)| format!("{} {p}%", part.name)),
                " · ",
            ),
            join(
                known().map(|(part, p)| format!("{} {p}%", part.short_name())),
                " · ",
            ),
            join(
                known().map(|(part, p)| format!("{} {p}", part.short_name())),
                " · ",
            ),
            join(
                known().map(|(part, p)| format!("{}{p}", part.short_name())),
                " ",
            ),
        ];
        let fits = |line: &String| text_width(line, FONT_SECONDARY_MIN_DIP) <= width_dip;
        let [full, .., tight] = &lines;
        if full.is_empty() {
            return None;
        }
        Some(lines.iter().find(|l| fits(l)).unwrap_or(tight).clone())
    }

    /// 來源回報的不是實測百分比時的說明。
    pub const fn precision_note(&self) -> Option<&'static str> {
        match self.precision {
            BatteryPrecision::Exact => None,
            BatteryPrecision::Step => Some("約略"),
            BatteryPrecision::Level => Some("只有等級"),
        }
    }

    /// 電量是「約 N%」這種刻度值。
    pub fn is_step(&self) -> bool {
        self.precision == BatteryPrecision::Step
    }

    /// 電量文字的字級：「約 N%」比百分比寬，放不下 `width_dip`（含充電圖示）時縮小。
    pub fn percent_size(&self, size: f32, width_dip: f32) -> f32 {
        if !self.is_step() {
            return size;
        }
        // 百分號比一般數字寬，另留圖示與間距
        let em = text_width(&self.level, 1.0) + 0.3 + if self.charging { 1.0 } else { 0.0 };
        size.min((width_dip / em).floor())
            .max(FONT_SECONDARY_MIN_DIP)
    }
}

fn join(items: impl Iterator<Item = String>, separator: &str) -> String {
    items.collect::<Vec<_>>().join(separator)
}

/// 剩餘時間文字。
pub fn duration_text(mins: u32) -> String {
    match (mins / 60, mins % 60) {
        (0, m) => format!("{m} 分鐘"),
        (h, 0) => format!("{h} 小時"),
        (h, m) => format!("{h} 小時 {m} 分"),
    }
}

/// 本機使用電池時的剩餘時間。
fn remaining_text(dev: &Device) -> Option<String> {
    dev.host
        .and_then(|host| host.remaining_mins)
        .filter(|_| !dev.charging)
        .map(|mins| format!("剩餘 {}", duration_text(mins)))
}

/// 兩種模式共用的遙測資料與共用設定。
#[derive(Debug)]
pub struct PowerData {
    battery: Option<BatterySnapshot>,
    wireless: Vec<Device>,
    /// 低電量門檻百分比
    pub low_battery_warn: u8,
    /// 是否顯示連線方式
    pub show_protocol: bool,
    /// 等待首筆資料的計時
    wait: DataWait,
    /// 認得、等著使用者開啟讀取的裝置有幾個（宿主提供）
    pub waiting: u32,
    /// 「立即更新」按鈕
    pub refresh: Refresh,
    /// 小工具自己記下的電量紀錄
    pub history: History,
}

impl Default for PowerData {
    fn default() -> Self {
        Self {
            battery: None,
            wireless: Vec::new(),
            low_battery_warn: 15,
            show_protocol: false,
            wait: DataWait::default(),
            waiting: 0,
            refresh: Refresh::new("refresh", REFRESH_GAP_MS),
            history: History::default(),
        }
    }
}

impl PowerData {
    /// 寫入遙測；畫面會改變時回傳 `true`。
    pub fn update(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        let before = (self.is_loading(), self.host());
        if let Some(battery) = &batch.battery {
            self.battery = Some(battery.clone());
        }
        // 剩餘時間以分鐘比較：秒數變動不重繪
        let mut changed = before != (self.is_loading(), self.host());
        if let Some(wireless) = &batch.wireless_devices {
            // 舊讀數的時間以分鐘比較：同一分鐘內不重繪
            let wireless = wireless
                .iter()
                .map(|dev| Device::wireless(dev, batch.timestamp_ms))
                .collect();
            if self.wireless != wireless {
                self.wireless = wireless;
                changed = true;
            }
        }
        changed |= self.record(batch);
        let has_data = !self.is_loading();
        // 按了更新之後讀到的第一批電量就是結果
        if self
            .refresh
            .started_ms()
            .is_some_and(|at| batch.timestamp_ms >= at)
            && (batch.battery.is_some() || batch.wireless_devices.is_some())
        {
            self.refresh.finish(Outcome::Done);
            changed = true;
        }
        changed |= self.refresh.observe(batch.timestamp_ms);
        self.wait.observe(batch.timestamp_ms, has_data) || changed
    }

    /// 把這一批讀數記進電量紀錄；換到新的一格時保存，並回傳 `true`（走勢圖需要重畫）。
    fn record(&mut self, batch: &MaskedTelemetryBatch) -> bool {
        if batch.battery.is_none() && batch.wireless_devices.is_none() {
            return false;
        }
        let moved = self.history.advance(batch.timestamp_ms);
        let host = self.host().filter(|_| batch.battery.is_some());
        let wireless = self
            .wireless()
            .filter(|_| batch.wireless_devices.is_some())
            .collect::<Vec<_>>();
        for dev in host.iter().chain(&wireless) {
            // 只有「低／中／高」的不是讀數；同名的兩部裝置分不出是哪一部
            let unique = wireless
                .iter()
                .filter(|other| other.name == dev.name)
                .count()
                <= 1;
            // 沿用的舊讀數不是新的讀數
            if unique && dev.precision != BatteryPrecision::Level && dev.age_mins.is_none() {
                self.history.record(&dev.name, dev.percent, dev.charging);
            }
        }
        if moved {
            // 一格只保存一次；超出配額時留在記憶體，下一格再試
            let _ = host_kv_set(KV_KEY, &self.history.serialize());
        }
        moved
    }

    /// 除了 `dev` 以外的裝置，電量低者優先。
    pub fn others(&self, dev: &Device) -> Vec<Device> {
        let mut all: Vec<Device> = self.host().into_iter().chain(self.wireless()).collect();
        if let Some(index) = all.iter().position(|other| other == dev) {
            all.remove(index);
        }
        all.sort_by_key(|other| other.percent);
        all
    }

    /// 還沒有資料時的說法。
    pub const fn waiting_label(&self) -> &'static str {
        self.wait.label()
    }

    /// 首筆電池資料尚未到達，也沒有任何無線裝置。桌機沒有電池時資料仍會到達，不算載入中。
    pub fn is_loading(&self) -> bool {
        self.battery.is_none() && self.wireless.is_empty()
    }

    /// 本機電池。
    pub fn host(&self) -> Option<Device> {
        self.battery.as_ref().and_then(Device::from_host)
    }

    /// 無線裝置，依宿主回報的順序。
    pub fn wireless(&self) -> impl Iterator<Item = Device> + '_ {
        self.wireless.iter().cloned()
    }

    /// 是否達到低電量門檻（充電中與舊讀數不算）。
    pub const fn is_low(&self, dev: &Device) -> bool {
        !dev.charging && dev.age_mins.is_none() && dev.percent <= self.low_battery_warn
    }

    /// 圓環與進度條的顏色。
    pub const fn level_color(&self, dev: &Device) -> SemanticColor {
        if dev.age_mins.is_some() {
            SemanticColor::Tertiary
        } else if self.is_low(dev) {
            SemanticColor::Danger
        } else if !dev.charging && dev.percent <= 30 {
            SemanticColor::Warning
        } else {
            SemanticColor::Success
        }
    }

    /// 狀態字詞；沿用舊讀數時為讀到的時間。
    pub fn state(&self, dev: &Device) -> String {
        if let Some(age) = dev.age_text() {
            return age;
        }
        let state = if dev.charging {
            if dev.percent == 100 && matches!(dev.precision, BatteryPrecision::Exact) {
                "已充飽"
            } else {
                "充電中"
            }
        } else if self.is_low(dev) {
            "電量偏低"
        } else if dev.host.is_some() {
            "使用電池"
        } else {
            "已連線"
        };
        state.to_string()
    }

    /// 窄版面中取代名稱的一行：電量偏低的本機還能用多久，或舊讀數的時間。
    pub fn notice(&self, dev: &Device) -> Option<String> {
        self.low_remaining(dev).or_else(|| dev.age_text())
    }

    /// 電量偏低的本機還能用多久；其他情況或系統沒有回報時為 `None`。
    pub fn low_remaining(&self, dev: &Device) -> Option<String> {
        remaining_text(dev).filter(|_| self.is_low(dev))
    }

    /// 狀態的各段文字，窄的版面一段一行。
    ///
    /// 本機使用電池時寫剩餘時間，電量偏低時兩者都寫；開啟「顯示連線方式」時連線方式接在狀態前面。
    pub fn status_lines(&self, dev: &Device) -> Vec<String> {
        let state = self.state(dev);
        match remaining_text(dev) {
            Some(remaining) if self.is_low(dev) => vec![state, remaining],
            Some(remaining) => vec![remaining],
            None if self.show_protocol && !dev.protocol.is_empty() && dev.age_mins.is_none() => {
                vec![format!("{} · {state}", dev.protocol)]
            }
            None => vec![state],
        }
    }

    /// 寫成一行的狀態文字。
    pub fn status(&self, dev: &Device) -> String {
        self.status_lines(dev).join(" · ")
    }

    /// 狀態文字的顏色：只有需要處理的低電量用警示色。
    pub const fn status_color(&self, dev: &Device) -> SemanticColor {
        if self.is_low(dev) {
            SemanticColor::Danger
        } else {
            SemanticColor::Secondary
        }
    }

    /// 狀態文字節點。
    pub fn status_node(&self, dev: &Device, size: f32) -> UiNode {
        label(self.status(dev), size, 500, self.status_color(dev))
    }

    /// 清單的第二行：舊讀數的時間，其次為耳機各部位的電量，否則為狀態。
    pub fn detail_node(&self, dev: &Device, width_dip: f32) -> UiNode {
        let parts = dev.parts_line(width_dip).filter(|_| dev.age_mins.is_none());
        parts.map_or_else(
            || self.status_node(dev, FONT_SECONDARY_MIN_DIP),
            // 只有一邊偏低時，整行紅字會讓人以為全部都低；旁邊的百分比已經是紅色
            |line| label(line, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Secondary),
        )
    }

    /// 一個部位的電量顏色：低電量為警示色，舊讀數淡化。
    pub const fn part_color(&self, dev: &Device, part: &Part) -> SemanticColor {
        match part.percent {
            None => SemanticColor::Tertiary,
            Some(_) if dev.age_mins.is_some() => SemanticColor::Secondary,
            Some(p) if !part.charging && p <= self.low_battery_warn => SemanticColor::Danger,
            Some(_) => SemanticColor::Primary,
        }
    }

    /// 左耳、右耳與充電盒三欄，各為名稱在上、電量在下；沒有分開回報的裝置為 `None`。
    pub fn parts_row(&self, dev: &Device) -> Option<UiNode> {
        let parts = dev.parts?;
        let cell = |part: &Part| {
            let mut value = vec![number(
                part.text(),
                FONT_BODY_MIN_DIP,
                self.part_color(dev, part),
            )];
            if part.charging {
                value.push(bolt(FONT_SECONDARY_MIN_DIP));
            }
            value.push(UiNode::Spacer);
            let name = label(
                part.name,
                FONT_SECONDARY_MIN_DIP,
                400,
                SemanticColor::Secondary,
            );
            column(0.0, vec![name, row(0.0, value)]).with_flex_share(1.0)
        };
        Some(row(4.0, parts.iter().map(cell).collect()))
    }

    /// 一個部位的電量條；沒有回報時是空的。
    fn part_bar(&self, dev: &Device, part: &Part) -> UiNode {
        let percent = part.percent.unwrap_or(0);
        UiNode::ProgressBar {
            label: String::new(),
            ratio: f32::from(percent) / 100.0,
            value_text: String::new(),
            color: if dev.age_mins.is_some() || part.percent.is_none() {
                SemanticColor::Tertiary
            } else if part.charging || percent > 30 {
                SemanticColor::Success
            } else if percent <= self.low_battery_warn {
                SemanticColor::Danger
            } else {
                SemanticColor::Warning
            },
        }
    }

    /// 左、右、盒三欄，各為名稱與電量在上、電量條在下；放在清單裡，不寫沒有分開回報的裝置。
    pub fn part_columns(&self, dev: &Device) -> Option<UiNode> {
        let cell = |part: &Part| {
            let name = label(
                part.short_name(),
                FONT_SECONDARY_MIN_DIP,
                400,
                SemanticColor::Secondary,
            );
            let mut top = vec![name, UiNode::Spacer];
            if part.charging {
                top.push(bolt(FONT_SECONDARY_MIN_DIP));
            }
            let color = self.part_color(dev, part);
            top.push(part_number(part, FONT_SECONDARY_MIN_DIP, color));
            column(0.0, vec![row(2.0, top), self.part_bar(dev, part)]).with_flex_share(1.0)
        };
        Some(row(12.0, dev.parts.as_ref()?.iter().map(cell).collect()))
    }

    /// 左耳、右耳、充電盒三列，各為名稱、電量條與電量。
    pub fn part_lines(&self, dev: &Device) -> Vec<UiNode> {
        let charging = dev.parts.iter().flatten().any(|part| part.charging);
        // 有一項在充電時三列一起加寬，電量條才會一樣長
        let value_dip = if charging { 54.0 } else { 38.0 };
        let line = |part: &Part| {
            let color = SemanticColor::Secondary;
            let name = label(part.name, FONT_BODY_MIN_DIP, 400, color).with_width(42.0);
            let mut value = vec![UiNode::Spacer];
            if part.charging {
                value.push(bolt(FONT_SECONDARY_MIN_DIP));
            }
            let color = self.part_color(dev, part);
            value.push(part_number(part, FONT_BODY_MIN_DIP, color));
            row(
                6.0,
                vec![
                    name,
                    self.part_bar(dev, part).with_flex_share(1.0),
                    row(2.0, value).with_width(value_dip),
                ],
            )
        };
        dev.parts.iter().flatten().map(line).collect()
    }

    /// 百分比數字；低電量為警示色，舊讀數淡化。
    pub fn percent_node(&self, dev: &Device, size: f32) -> UiNode {
        let color = if self.is_low(dev) {
            SemanticColor::Danger
        } else if dev.age_mins.is_some() {
            SemanticColor::Secondary
        } else {
            SemanticColor::Primary
        };
        number(dev.percent_text(), size, color)
    }

    /// 圓環，中央為 `value`（百分比或裝置圖示）。
    pub fn ring(&self, dev: &Device, value: &str) -> UiNode {
        UiNode::RingGauge {
            label: String::new(),
            ratio: dev.ratio(),
            // 圓環把一般空白後面當成小字的單位：「約 70%」要維持一行
            value_text: value.replace(' ', "\u{a0}"),
            color: self.level_color(dev),
        }
    }

    /// 不帶文字的電量條。
    pub fn bar(&self, dev: &Device) -> UiNode {
        UiNode::ProgressBar {
            label: String::new(),
            ratio: dev.ratio(),
            value_text: String::new(),
            color: self.level_color(dev),
        }
    }
}

/// 單行文字，放不下時由引擎省略。
pub fn label(content: impl Into<String>, size: f32, weight: u16, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content: content.into(),
        size,
        weight,
        color,
        tabular_nums: true,
        ellipsis: true,
    }
}

/// 等寬數字，不省略。
pub fn number(content: String, size: f32, color: SemanticColor) -> UiNode {
    UiNode::Text {
        content,
        size,
        weight: 600,
        color,
        tabular_nums: true,
        ellipsis: false,
    }
}

/// 充電中的閃電圖示。
pub fn bolt(size: f32) -> UiNode {
    let node = UiNode::Text {
        content: "[bolt]".to_string(),
        size,
        weight: 600,
        color: SemanticColor::Success,
        tabular_nums: false,
        ellipsis: false,
    };
    // 圖示寬約 1.12 個字級，版面會捨去小數；指定整數寬度才不會被切掉邊緣
    node.with_width((size * 1.15).ceil())
}

/// 單色裝置圖示。
pub fn icon(name: &str, dip: u8) -> UiNode {
    UiNode::Image {
        asset_id: format!("icon:{name}:secondary:plain@{dip}"),
        corner_radius: 0.0,
    }
}

/// 充電中閃電圖示在 `1x2` 圖示列佔的寬度 (DIP)。
const NARROW_BOLT_DIP: f32 = 14.0;

/// `1x2` 置中的裝置圖示；充電中的閃電放在右側，裝置圖示仍在正中央。
pub fn centered_icon(dev: &Device, dip: u8) -> UiNode {
    let mut children = vec![UiNode::Spacer, icon(dev.icon, dip), UiNode::Spacer];
    if dev.charging {
        children.insert(0, column(0.0, Vec::new()).with_width(NARROW_BOLT_DIP));
        children.push(bolt(FONT_SECONDARY_MIN_DIP).with_width(NARROW_BOLT_DIP));
    }
    row(0.0, children)
}

/// 左為圓環、右為標題與內容的卡面：標題列貼齊上緣，更新按鈕與其他尺寸在同一個位置。
pub fn beside_ring(ring: UiNode, title: Vec<UiNode>, details: Vec<UiNode>) -> Card {
    // 兩邊都是直欄時各欄等高並對齊上緣
    let ring = column(0.0, vec![ring]).with_width(128.0);
    // 橫列也會分走剩餘高度：留白的份量遠大於它，標題列才會貼齊上緣
    let space = || UiNode::Spacer.with_flex_share(GROW_SCALE);
    let mut info = title;
    info.push(space());
    info.extend(details);
    info.push(space());
    let info = column(0.0, info).with_flex_share(1.0);
    Card::new(0.0).grow(row(MEDIUM_RING_GAP_DIP, vec![ring, info]), 128.0)
}

/// 4×2 圓環與右欄的間距 (DIP)。
const MEDIUM_RING_GAP_DIP: f32 = 18.0;

/// 4×2 圓環右欄的寬度 (DIP)。
pub const MEDIUM_INFO_DIP: f32 = 304.0 - 128.0 - MEDIUM_RING_GAP_DIP;

/// 狀態文字，充電中在右側帶閃電圖示；文字與上下行靠左對齊。
pub fn with_bolt(status: UiNode, size: f32) -> UiNode {
    row(2.0, vec![status, bolt(size), UiNode::Spacer])
}

/// 橫列。
pub fn row(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::HStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 直欄。
pub fn column(gap: f32, children: Vec<UiNode>) -> UiNode {
    UiNode::VStack {
        gap,
        padding: 0.0,
        children,
    }
}

/// 估計單行文字的寬度 (DIP)。小工具量不到實際字寬，依字元種類以略寬的比例計算。
pub fn text_width(text: &str, size: f32) -> f32 {
    let em: f32 = text
        .chars()
        .map(|c| match c {
            _ if u32::from(c) >= 0x2E80 => 1.0,
            'M' | 'W' => 0.88,
            'A'..='Z' => 0.7,
            ' ' | '-' | '.' | '\'' => 0.35,
            'i' | 'j' | 'l' => 0.3,
            'f' | 'r' | 't' => 0.4,
            'a'..='z' => 0.53,
            _ => 0.56,
        })
        .sum();
    em * size
}

/// 把裝置名稱排進 `width_dip`：放不下時在空白處換行，至多兩行；仍放不下的部分由引擎省略。
pub fn wrap_name(name: &str, size: f32, width_dip: f32) -> Vec<String> {
    let fits = |text: &str| text_width(text, size) <= width_dip;
    if fits(name) {
        return vec![name.to_string()];
    }
    // 第一行盡量排滿：取放得下的最後一個空白
    name.match_indices(' ')
        .rfind(|(at, _)| fits(&name[..*at]))
        .map_or_else(
            || vec![name.to_string()],
            |(at, _)| vec![name[..at].to_string(), name[at + 1..].to_string()],
        )
}

/// 同 [`wrap_name`]，但沒有合適的空白時也在中日韓文字之間換行。用在兩行名稱放得下的版面。
pub fn wrap_name_anywhere(name: &str, size: f32, width_dip: f32) -> Vec<String> {
    let fits = |text: &str| text_width(text, size) <= width_dip;
    let lines = wrap_name(name, size, width_dip);
    if lines.iter().all(|line| fits(line)) {
        return lines;
    }
    let wide = |c: char| u32::from(c) >= 0x2E80;
    // 左括號不留在行尾，右括號與句讀不放到行首
    let closing = |c: char| "）」』】〉》、，。：；！？)]".contains(c);
    let opening = |c: char| "（「『【〈《([".contains(c);
    let mut before = ' ';
    let mut breaks = Vec::new();
    for (at, c) in name.char_indices() {
        let boundary = at > 0 && (before == ' ' || c == ' ' || wide(before) || wide(c));
        if boundary && !closing(c) && !opening(before) && fits(name[..at].trim_end()) {
            breaks.push((at, c));
        }
        before = c;
    }
    let rest = |at: usize| name[at..].trim_start();
    // 依序選：括號之前（第二行放得下）、第二行至少三個字、第一行盡量排滿
    let at = breaks
        .iter()
        .rfind(|(at, c)| opening(*c) && fits(rest(*at)))
        .or_else(|| breaks.iter().rfind(|(at, _)| rest(*at).chars().count() > 2))
        .or_else(|| breaks.last())
        .map(|(at, _)| *at);
    at.map_or(lines, |at| {
        vec![name[..at].trim_end().to_string(), rest(at).to_string()]
    })
}

/// 卡片標題列：左為標題，右側選配補充（同字級，基線一致）。
pub fn header(title: impl Into<String>, trailing: Option<UiNode>) -> UiNode {
    let mut children =
        vec![label(title, FONT_BODY_MIN_DIP, 600, SemanticColor::Secondary).with_flex_share(1.0)];
    children.extend(trailing);
    row(6.0, children)
}

/// 標題列，最右邊是「立即更新」；`width_dip` 為整列寬度，放得下時按鈕左邊寫更新的結果。
pub fn refresh_header(data: &PowerData, title: impl Into<String>, width_dip: f32) -> UiNode {
    let title = title.into();
    let fits = |note: &&str| {
        text_width(&title, FONT_BODY_MIN_DIP) + text_width(note, FONT_SECONDARY_MIN_DIP)
            <= width_dip - 36.0
    };
    let note = data.refresh.note().filter(fits);
    let mut children =
        vec![label(title, FONT_BODY_MIN_DIP, 600, SemanticColor::Secondary).with_flex_share(1.0)];
    children
        .extend(note.map(|text| label(text, FONT_SECONDARY_MIN_DIP, 500, SemanticColor::Tertiary)));
    children.push(data.refresh.button());
    row(6.0, children)
}

/// `1x2`、`2x1` 的圓環直徑 (DIP)：等於扣掉內距後的寬或高。
pub const SLIM_RING_DIP: f32 = 52.0;

/// 一項的電量；「--」留下足夠的寬度，字型較寬時也不會被截短。
fn part_number(part: &Part, size: f32, color: SemanticColor) -> UiNode {
    let node = number(part.text(), size, color);
    if part.percent.is_some() {
        node
    } else {
        node.with_width(16.0)
    }
}

/// 卡面：一個直欄，並指定剩餘高度如何分給各子節點。
///
/// 圓環沒有固定高度，由所在列分到的高度決定。每個子節點的權重就是設計上要多分到的 DIP，
/// 權重總和等於實際剩餘高度時恰為設計值；字高與估計不同時，誤差依比例分攤。
#[derive(Debug)]
pub struct Card {
    gap: f32,
    padding: f32,
    items: Vec<(UiNode, f32)>,
}

impl Card {
    /// 建立卡面；`gap` 為各子節點之間的固定間距。
    pub const fn new(gap: f32) -> Self {
        Self {
            gap,
            padding: CARD_PADDING_DIP,
            items: Vec::new(),
        }
    }

    /// `1x2` 與 `2x1` 的卡面：內距較小。
    pub const fn slim(gap: f32) -> Self {
        Self {
            gap,
            padding: CARD_PADDING_SLIM_DIP,
            items: Vec::new(),
        }
    }

    /// 高度等於內容的節點。
    pub fn fixed(self, node: UiNode) -> Self {
        self.grow(node, 0.0)
    }

    /// 在內容高度之外多分到 `extra_dip` 的節點。
    pub fn grow(mut self, node: UiNode, extra_dip: f32) -> Self {
        self.items.push((node, extra_dip.max(0.0)));
        self
    }

    /// 高度約 `dip` 的留白。
    pub fn space(self, dip: f32) -> Self {
        self.grow(UiNode::Spacer, dip)
    }

    /// 固定高度的留白，不隨剩餘高度伸縮。
    pub fn pad(self, dip: f32) -> Self {
        // 沒有內容的直欄，高度就是上下內距
        self.fixed(UiNode::VStack {
            gap: 0.0,
            padding: dip / 2.0,
            children: Vec::new(),
        })
    }

    /// 直徑約 `diameter_dip` 的圓環列。
    pub fn rings(self, node: UiNode, diameter_dip: f32) -> Self {
        self.grow(node, diameter_dip - RING_MIN_DIP)
    }

    /// 巢狀在橫列裡的直欄：高度分配與卡面相同，不加內距。
    pub fn into_column(self) -> UiNode {
        // 巢狀的橫列與直欄至少有 1 份的伸展：權重放大之後它們才等於不伸展
        let items = self.items.into_iter().map(|(node, dip)| {
            if dip > 0.0 {
                node.with_flex_share(dip * GROW_SCALE)
            } else {
                node
            }
        });
        column(self.gap, items.collect())
    }

    /// 樹狀節點。
    pub fn into_node(self) -> UiNode {
        UiNode::VStack {
            gap: self.gap,
            padding: self.padding,
            children: self.items.into_iter().map(|(node, _)| node).collect(),
        }
    }

    /// 扁平節點，套用高度分配。
    pub fn into_flat(self) -> Vec<FlatUiNode> {
        let grows: Vec<f32> = self.items.iter().map(|(_, dip)| dip * GROW_SCALE).collect();
        let mut flat = self.into_node().to_flat_nodes();
        let root = flat.first().map(|node| node.id);
        let children = flat
            .iter_mut()
            .filter(|node| node.parent.is_some() && node.parent == root);
        for (node, grow) in children.zip(grows) {
            node.style.flex_grow = grow;
        }
        flat
    }
}

/// 開啟設定頁的動作。
pub const SETTINGS_ACTION: &str = "open_settings";

/// 沒有電量可顯示時的說明。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notice {
    /// 主文字
    pub headline: String,
    /// `1x2` 用的短句（一行四個字以內）
    pub short: Vec<String>,
    /// 說明；每段一行，2×2 放不下時省略
    pub details: &'static [&'static str],
    /// 標題；`None` 為小工具的名稱
    pub title: Option<String>,
    /// 點了說明文字就開啟設定頁
    pub opens_settings: bool,
}

impl Notice {
    /// 首筆資料尚未到達，或等不到資料。
    pub fn loading(data: &PowerData) -> Self {
        Self {
            headline: data.waiting_label().to_string(),
            ..Self::default()
        }
    }

    /// 固定的說明；`short` 與 `details` 見各欄位。
    pub fn plain(headline: &str, short: &[&str], details: &'static [&'static str]) -> Self {
        Self {
            headline: headline.to_string(),
            short: short.iter().map(ToString::to_string).collect(),
            details,
            ..Self::default()
        }
    }

    /// 沒有電池也沒有無線裝置（例如桌機）。
    /// 有認得、等著開啟讀取的裝置時改說有幾個，點了就開啟設定頁。
    pub fn no_devices(data: &PowerData) -> Self {
        let count = data.waiting;
        if count == 0 {
            return Self::plain(
                "沒有可顯示的裝置",
                &["沒有可顯", "示的裝置"],
                &["連接藍牙或無線裝置", "後會顯示電量"],
            );
        }
        Self {
            headline: format!("有 {count} 個裝置可以開啟讀取"),
            short: vec![format!("{count} 個裝置"), "可以讀取".to_string()],
            details: &["點這裡開啟設定"],
            opens_settings: true,
            ..Self::default()
        }
    }

    /// 排成幾行的主文字；`width_dip` 放不下時換行。
    fn headline_lines(&self, size: f32, width_dip: f32) -> Vec<String> {
        match self.headline.split_once("可以") {
            // 在詞的中間換行很難讀：固定斷在「可以」之前
            Some((count, rest)) if self.opens_settings => {
                vec![count.to_string(), format!("可以{rest}")]
            }
            _ => wrap_name_anywhere(&self.headline, size, width_dip),
        }
    }

    /// 說明文字；有設定可以開啟時整塊都能點。
    fn tappable(&self, lines: UiNode) -> UiNode {
        if self.opens_settings {
            lines.clickable(SETTINGS_ACTION)
        } else {
            lines
        }
    }

    /// 與有資料時相同的骨架：標題、空的圓環與說明，沒有任何數值。
    pub fn card(self, data: &PowerData, size: WidgetSize) -> Card {
        let lines = |align: &str, headline_dip: f32| {
            // 4×2 的說明只有半張卡片寬：能開啟設定的那句分成兩行才放得下
            let headline = if size == WidgetSize::Medium4x2 && self.opens_settings {
                self.headline_lines(headline_dip, MEDIUM_INFO_DIP)
            } else {
                vec![self.headline.clone()]
            };
            let mut lines: Vec<UiNode> = headline
                .iter()
                .map(|line| {
                    label(
                        format!("{align}{line}"),
                        headline_dip,
                        500,
                        SemanticColor::Secondary,
                    )
                })
                .collect();
            if size != WidgetSize::Small2x2 && !size.is_slim() {
                lines.extend(self.details.iter().map(|line| {
                    label(
                        format!("{align}{line}"),
                        FONT_SECONDARY_MIN_DIP,
                        400,
                        SemanticColor::Secondary,
                    )
                }));
            }
            lines
        };
        match size {
            WidgetSize::Small2x2 => Card::new(CARD_GAP_TIGHT_DIP)
                .fixed(refresh_header(
                    data,
                    self.heading(),
                    size.content_dimensions().0,
                ))
                .rings(
                    row(0.0, vec![empty_ring()]),
                    if self.opens_settings { 68.0 } else { 86.0 },
                )
                .fixed(self.tappable(if self.opens_settings {
                    let lines = self.headline_lines(FONT_BODY_MIN_DIP, 128.0);
                    notice_lines(&lines, "[center]", FONT_BODY_MIN_DIP)
                } else {
                    column(0.0, lines("[center]", FONT_BODY_MIN_DIP))
                })),
            WidgetSize::Narrow1x2 => self.narrow_card(),
            WidgetSize::Short2x1 => self.short_card(),
            WidgetSize::Tall2x4 => self.tall_card(data),
            WidgetSize::Medium4x2 => beside_ring(
                empty_ring(),
                vec![refresh_header(data, self.heading(), MEDIUM_INFO_DIP)],
                vec![self.tappable(column(2.0, lines("", 15.0)))],
            ),
            // 圓環不隨卡片放大：沒有資料時整組置中
            WidgetSize::Large4x4 | WidgetSize::XLarge6x4 => Card::new(CARD_GAP_TIGHT_DIP)
                .fixed(refresh_header(
                    data,
                    self.heading(),
                    size.content_dimensions().0,
                ))
                .space(60.0)
                .rings(row(0.0, vec![empty_ring()]), 96.0)
                .space(4.0)
                .fixed(self.tappable(column(2.0, lines("[center]", 15.0))))
                .space(70.0),
        }
    }

    fn heading(&self) -> String {
        self.title.clone().unwrap_or_else(|| TITLE.to_string())
    }

    fn narrow_card(&self) -> Card {
        // 一行放得下四個字：較長的主文字改用短句
        let short = if self.short.is_empty() {
            wrap_name_anywhere(&self.headline, FONT_SECONDARY_MIN_DIP, 52.0)
        } else {
            self.short.clone()
        };
        Card::slim(CARD_GAP_TIGHT_DIP)
            .space(1.0)
            .fixed(row(0.0, vec![empty_ring().with_width(SLIM_RING_DIP)]))
            .fixed(self.tappable(notice_lines(&short, "[center]", FONT_SECONDARY_MIN_DIP)))
            .space(1.0)
    }

    fn short_card(&self) -> Card {
        let lines = if self.short.is_empty() {
            wrap_name_anywhere(&self.headline, FONT_SECONDARY_MIN_DIP, 86.0)
        } else {
            self.short.clone()
        };
        Card::slim(0.0)
            .space(1.0)
            .fixed(row(
                10.0,
                vec![
                    empty_ring().with_width(44.0),
                    self.tappable(notice_lines(&lines, "", FONT_SECONDARY_MIN_DIP))
                        .with_flex_share(1.0),
                ],
            ))
            .space(1.0)
    }

    fn tall_card(&self, data: &PowerData) -> Card {
        let headline = self.headline_lines(FONT_BODY_MIN_DIP, 128.0);
        let details = self.details.iter().map(|line| {
            label(
                format!("[center]{line}"),
                FONT_SECONDARY_MIN_DIP,
                400,
                SemanticColor::Secondary,
            )
        });
        Card::new(CARD_GAP_TIGHT_DIP)
            .fixed(refresh_header(data, self.heading(), 128.0))
            .space(24.0)
            .rings(row(0.0, vec![empty_ring()]), 128.0)
            .space(8.0)
            .fixed(
                self.tappable(column(
                    2.0,
                    std::iter::once(notice_lines(&headline, "[center]", FONT_BODY_MIN_DIP))
                        .chain(details)
                        .collect(),
                )),
            )
            .space(40.0)
    }
}

/// 沒有資料時的空圓環。
fn empty_ring() -> UiNode {
    UiNode::RingGauge {
        label: String::new(),
        ratio: 0.0,
        value_text: String::new(),
        color: SemanticColor::Tertiary,
    }
}

/// 已經換好行的主文字。
fn notice_lines(lines: &[String], align: &str, size_dip: f32) -> UiNode {
    let line = |line: &String| {
        label(
            format!("{align}{line}"),
            size_dip,
            500,
            SemanticColor::Secondary,
        )
    };
    column(0.0, lines.iter().map(line).collect())
}
