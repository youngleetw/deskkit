//! 宿主送來的狀態：四個開關、亮度、音量、輸出裝置與螢幕。

/// 四個開關，依固定的順序排列。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Wifi,
    Bluetooth,
    Dark,
    Hdr,
}

/// 全部的開關。
pub const ITEMS: [Item; 4] = [Item::Wifi, Item::Bluetooth, Item::Dark, Item::Hdr];

impl Item {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Wifi => "wifi",
            Self::Bluetooth => "bluetooth",
            Self::Dark => "dark",
            Self::Hdr => "hdr",
        }
    }

    /// 可以直接切換的項目；深色模式沒有公開的切換介面，只能開啟設定。
    pub fn from_id(id: &str) -> Option<Self> {
        [Self::Wifi, Self::Bluetooth, Self::Hdr]
            .into_iter()
            .find(|item| item.id() == id)
    }

    pub const fn icon(self) -> &'static str {
        match self {
            Self::Wifi => "wifi",
            Self::Bluetooth => "bluetooth",
            Self::Dark => "moon",
            Self::Hdr => "hdr",
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Wifi => "Wi-Fi",
            Self::Bluetooth => "藍牙",
            Self::Dark => "深色模式",
            Self::Hdr => "HDR",
        }
    }

    /// 只能到 Windows 設定調整時開啟的頁面。
    pub const fn page(self) -> &'static str {
        match self {
            Self::Wifi => "wifi",
            Self::Bluetooth => "bluetooth",
            Self::Dark => "colors",
            Self::Hdr => "display",
        }
    }
}

/// 一個開關現在的樣子。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Look {
    /// 還沒讀到
    #[default]
    Unknown,
    On,
    Off,
    /// 已經送出，等 Windows 回報
    Waiting,
    /// 上一次沒有成功，仍是開啟
    FailedOn,
    /// 上一次沒有成功，仍是關閉
    FailedOff,
    /// 有這個功能，但要到 Windows 設定切換
    Locked,
    /// 這台電腦沒有
    Missing,
}

impl Look {
    fn parse(text: &str) -> Self {
        match text {
            "on" => Self::On,
            "off" => Self::Off,
            "on!" => Self::FailedOn,
            "off!" => Self::FailedOff,
            "on~" | "off~" | "locked~" => Self::Waiting,
            "locked" | "locked!" => Self::Locked,
            "none" => Self::Missing,
            _ => Self::Unknown,
        }
    }

    pub const fn is_on(self) -> bool {
        matches!(self, Self::On | Self::FailedOn)
    }

    pub const fn failed(self) -> bool {
        matches!(self, Self::FailedOn | Self::FailedOff)
    }
}

/// 主音量。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Volume {
    pub percent: u8,
    pub muted: bool,
}

/// 一個音訊輸出裝置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub id: String,
    pub name: String,
    pub current: bool,
    /// 種類的圖示
    pub icon: &'static str,
}

/// 卡片要畫的全部內容。
#[derive(Debug, Default)]
pub struct Panel {
    looks: [Look; 4],
    /// 已經收到宿主的狀態
    pub known: bool,
    pub brightness: Option<u8>,
    pub volume: Option<Volume>,
    pub outputs: Vec<Output>,
    /// 解析度與更新率
    pub screen: Option<(u32, u32, u32)>,
    /// 1×2 顯示深色模式與 HDR
    pub narrow_screen: bool,
}

impl Panel {
    pub fn look(&self, item: Item) -> Look {
        self.looks[item as usize]
    }

    pub fn wait(&mut self, item: Item) {
        self.looks[item as usize] = Look::Waiting;
    }

    /// 解析 `wifi:on;bluetooth:off~;hdr:none;dark:on;light:62;screen:2560x1440@144`。
    pub fn read_state(&mut self, line: &str) {
        self.looks = [Look::Unknown; 4];
        self.known = false;
        self.brightness = None;
        self.screen = None;
        for (key, value) in line.split(';').filter_map(|part| part.split_once(':')) {
            match key {
                "light" => self.brightness = value.parse::<u8>().ok().filter(|v| *v <= 100),
                "screen" => self.screen = parse_screen(value),
                _ => {
                    if let Some(item) = ITEMS.into_iter().find(|item| item.id() == key) {
                        self.looks[item as usize] = Look::parse(value);
                        self.known = true;
                    }
                }
            }
        }
    }

    /// 解析 `識別碼|名稱|音量|靜音|預設|種類;…`；空清單是沒有輸出裝置。
    pub fn read_devices(&mut self, line: &str) {
        self.outputs = line
            .split(';')
            .filter_map(|entry| {
                let mut parts = entry.split('|');
                let id = parts.next()?.trim().to_string();
                let name = short_name(parts.next()?);
                let current = parts.nth(2).is_some_and(|v| v.trim() == "1");
                let icon = match parts.next().map(str::trim) {
                    Some("headphones") => "headset",
                    Some("display") => "monitor",
                    _ => "speaker",
                };
                (!id.is_empty() && !name.is_empty()).then_some(Output {
                    id,
                    name,
                    current,
                    icon,
                })
            })
            .collect();
    }
}

fn parse_screen(text: &str) -> Option<(u32, u32, u32)> {
    let (size, hertz) = text.split_once('@')?;
    let (width, height) = size.split_once('x')?;
    Some((
        width.parse().ok()?,
        height.parse().ok()?,
        hertz.parse().ok()?,
    ))
}

/// 去掉「喇叭 (…)」外層的括號與驅動程式的商標記號。
fn short_name(raw: &str) -> String {
    let raw = raw.replace("(R)", "").replace("(TM)", "");
    let raw = raw.trim();
    let inner = raw
        .split_once('(')
        .and_then(|(_, rest)| rest.strip_suffix(')'))
        .map(str::trim)
        .filter(|inner| !inner.is_empty());
    inner
        .unwrap_or(raw)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
