//! 宿主送來的裝置與場景，以及還沒確認的變更。

use std::cell::OnceCell;

use crate::json::{Reader, Scalar};

/// 宿主附加在設定最後一行的狀態。
pub const STATE_KEY: &str = "home_state";
/// 狀態的長度上限；更長的不讀。
const MAX_STATE_BYTES: usize = 32 * 1_024;
/// 一張卡片最多的裝置與場景。
const MAX_DEVICES: usize = 24;
const MAX_SCENES: usize = 12;
/// 一台裝置最多的控制項，一個控制項最多的選項。
const MAX_CONTROLS: usize = 8;
const MAX_OPTIONS: usize = 16;
/// 顯示文字與識別碼的長度上限（字）。
const MAX_TEXT: usize = 24;
const MAX_ID: usize = 96;

/// 給人看的文字：去掉控制字元，不讓開頭的中括號變成圖示語法，太長時截斷。
fn shown(raw: &str) -> String {
    let raw = raw.trim();
    let odd = |b: &u8| *b < b' ' || matches!(b, b'[' | b']' | 0x7F | 0xC2);
    if raw.len() <= MAX_TEXT && !raw.as_bytes().iter().any(odd) {
        return raw.to_string();
    }
    raw.chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '[' => '［',
            ']' => '］',
            c => c,
        })
        .take(MAX_TEXT)
        .collect()
}

/// 含有控制字元；先看位元組，只有可能含有時才逐字檢查。
fn has_control(raw: &str) -> bool {
    let maybe = |b: &u8| *b < b' ' || matches!(b, 0x7F | 0xC2);
    raw.as_bytes().iter().any(maybe) && raw.chars().any(char::is_control)
}

/// 識別碼原樣保留；空的、太長或含控制字元的不採用。
fn identifier(raw: &str) -> Option<String> {
    let fits = !raw.is_empty() && raw.len() <= MAX_ID && !has_control(raw);
    fits.then(|| raw.to_string())
}

/// 整體狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// 正常
    Ok,
    /// 還沒有加入任何裝置
    NoDevices,
    /// 正在尋找裝置
    Scanning,
    /// 電腦沒有連上網路
    NetworkOff,
}

/// 裝置的連線狀態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// 在線
    Online,
    /// 沒有回應
    Offline,
    /// 正在確認
    Checking,
    /// 金鑰失效，要重新加入
    TokenInvalid,
}

/// 控制項的內容。
#[derive(Debug, Clone, PartialEq)]
pub enum ControlKind {
    /// 開關
    Toggle(Option<bool>),
    /// 範圍內的數值
    Range(Range),
    /// 從幾個選項選一個
    Choice {
        /// 目前的選項
        value: Option<String>,
        /// 選項的值與名稱
        options: Vec<(String, String)>,
    },
    /// 按一下就執行
    Action,
    /// 只能看的讀數
    Reading(String),
}

/// 範圍控制項。
#[derive(Debug, Clone, PartialEq)]
pub struct Range {
    /// 目前的值；還沒讀到時為 `None`
    pub value: Option<f64>,
    /// 最小值
    pub min: f64,
    /// 最大值，一定大於最小值
    pub max: f64,
    /// 一格，一定大於零
    pub step: f64,
    /// 單位
    pub unit: String,
}

impl Range {
    /// 值在範圍內的比例。
    #[allow(clippy::cast_possible_truncation)]
    pub fn ratio(&self, value: f64) -> f32 {
        ((value - self.min) / (self.max - self.min)).clamp(0.0, 1.0) as f32
    }

    /// 比例換算成最接近的一格。
    pub fn at(&self, ratio: f32) -> f64 {
        let wanted = f64::from(ratio.clamp(0.0, 1.0)) * (self.max - self.min);
        (self.min + (wanted / self.step).round() * self.step).clamp(self.min, self.max)
    }

    /// 值與單位。
    pub fn text(&self, value: f64) -> String {
        with_unit(&number(value), &self.unit)
    }
}

/// 最多一位小數，整數不帶小數點。
pub fn number(value: f64) -> String {
    let text = format!("{value:.1}");
    text.strip_suffix(".0").map_or(text.clone(), str::to_string)
}

/// 數字接上單位：百分比與溫度緊接著寫，其他單位隔一格。
fn with_unit(value: &str, unit: &str) -> String {
    match unit {
        "" => value.to_string(),
        "%" | "°C" | "°F" | "°" => format!("{value}{unit}"),
        _ => format!("{value} {unit}"),
    }
}

/// 裝置的一個控制項。
#[derive(Debug, Clone, PartialEq)]
pub struct Control {
    /// 送回宿主的鍵
    pub key: String,
    /// 名稱
    pub label: String,
    /// 內容
    pub kind: ControlKind,
    /// 色溫：滑桿的軌道畫成由暖到冷
    pub warmth: bool,
}

/// 控制項的欄位，讀完才知道是哪一種。
#[derive(Default)]
struct ControlFields<'a> {
    key: Scalar<'a>,
    label: Scalar<'a>,
    form: Scalar<'a>,
    value: Scalar<'a>,
    min: Scalar<'a>,
    max: Scalar<'a>,
    step: Scalar<'a>,
    unit: Scalar<'a>,
    role: Scalar<'a>,
    options: Vec<(String, String)>,
}

impl<'a> ControlFields<'a> {
    fn read(reader: &mut Reader<'a>) -> Option<Self> {
        let mut out = Self::default();
        reader.object(&mut |r, name| {
            let slot = match name {
                "key" => &mut out.key,
                "label" => &mut out.label,
                "type" => &mut out.form,
                "value" => &mut out.value,
                "min" => &mut out.min,
                "max" => &mut out.max,
                "step" => &mut out.step,
                "unit" => &mut out.unit,
                "role" => &mut out.role,
                "options" => return r.list(&mut |r| out.option(r)),
                _ => return r.scalar().map(|_| ()),
            };
            *slot = r.scalar()?;
            Some(())
        })?;
        Some(out)
    }

    /// 讀一個選項；沒有名稱或值不能用的不採用。
    fn option(&mut self, reader: &mut Reader<'a>) -> Option<()> {
        let (mut value, mut label) = (Scalar::Null, Scalar::Null);
        reader.object(&mut |r, name| {
            let read = r.scalar()?;
            match name {
                "v" => value = read,
                "label" => label = read,
                _ => {}
            }
            Some(())
        })?;
        let label = shown(label.text());
        if let Some(value) = sendable(&value).filter(|_| !label.is_empty()) {
            if self.options.len() < MAX_OPTIONS {
                self.options.push((value, label));
            }
        }
        Some(())
    }

    /// 組成控制項；種類不認得或範圍不合理時為 `None`。
    fn build(self) -> Option<Control> {
        let kind = match self.form.text() {
            "toggle" => ControlKind::Toggle(self.value.flag()),
            "range" => {
                let (min, max) = (self.min.number()?, self.max.number()?);
                let step = self.step.number().filter(|step| *step > 0.0);
                if max <= min {
                    return None;
                }
                ControlKind::Range(Range {
                    value: self.value.number().map(|v| v.clamp(min, max)),
                    min,
                    max,
                    step: step.unwrap_or(1.0).min(max - min),
                    unit: shown(self.unit.text()),
                })
            }
            "choice" if self.options.is_empty() => return None,
            "choice" => ControlKind::Choice {
                value: sendable(&self.value),
                options: self.options,
            },
            "action" => ControlKind::Action,
            "value" => ControlKind::Reading(match &self.value {
                Scalar::Number(n) => with_unit(&number(*n), &shown(self.unit.text())),
                Scalar::Text(text) => with_unit(&shown(text), &shown(self.unit.text())),
                _ => "--".to_string(),
            }),
            _ => return None,
        };
        Some(Control {
            key: identifier(self.key.text())?,
            label: shown(self.label.text()),
            kind,
            warmth: [&self.role, &self.key]
                .iter()
                .any(|s| s.text() == "color_temp"),
        })
    }
}

impl Control {
    /// 目前的值寫成文字；沒有值可寫時為 `None`。
    pub fn text(&self) -> Option<String> {
        match &self.kind {
            ControlKind::Toggle(on) => on.map(|on| if on { "開" } else { "關" }.to_string()),
            ControlKind::Range(range) => range.value.map(|v| range.text(v)),
            ControlKind::Choice { value, options } => {
                let value = value.as_deref()?;
                let found = options.iter().find(|(v, _)| v == value);
                found.map(|(_, label)| label.clone())
            }
            ControlKind::Action => None,
            ControlKind::Reading(text) => Some(text.clone()),
        }
    }
}

/// 選項的值：宿主可能給文字、數字或是非。
fn sendable(raw: &Scalar) -> Option<String> {
    match raw {
        Scalar::Text(text) => identifier(text),
        Scalar::Number(value) => Some(format!("{value}")),
        Scalar::Bool(value) => Some(value.to_string()),
        Scalar::Null => None,
    }
}

/// 裝置種類的圖示。
fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "light" => "light",
        "plug" => "plug",
        "switch" => "switch",
        "fan" => "fan",
        "heater" => "heater",
        "purifier" => "purifier",
        "humidifier" => "humidifier",
        "vacuum" => "vacuum",
        "sensor" => "sensor",
        _ => "device",
    }
}

/// 一台裝置。
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    /// 識別碼
    pub id: String,
    /// 名稱
    pub name: String,
    /// 房間；沒有分房間時為空字串
    pub room: String,
    /// 圖示名稱
    pub icon: &'static str,
    /// 連線狀態
    pub link: Link,
    /// 電源；沒有開關或還不知道時為 `None`
    pub on: Option<bool>,
    /// 宿主正在等裝置回應
    pub busy: bool,
    /// 宿主要使用者再點一次才執行（打開電暖器）
    pub ask: bool,
    /// 上一次操作失敗的原因；沒有時為空字串
    pub error: String,
    /// 最後一次回應的時間（UNIX ms）
    pub seen_ms: Option<u64>,
    /// 控制項的原文與第一次用到時的解析結果：一戶可以有二十幾台、每台好幾個選項，
    /// 但一張卡片只顯示其中一部分，全部先解析會超過沙盒每次呼叫的運算上限
    raw_controls: String,
    controls: OnceCell<Vec<Control>>,
}

impl Device {
    /// 外層的 `None` 是語法錯誤，內層的是這台裝置不能用（沒有識別碼）。
    #[allow(clippy::option_option)]
    fn read(reader: &mut Reader) -> Option<Option<Self>> {
        let mut id = None;
        let mut device = Self {
            id: String::new(),
            name: String::new(),
            room: String::new(),
            icon: "device",
            link: Link::Offline,
            on: None,
            busy: false,
            ask: false,
            error: String::new(),
            seen_ms: None,
            raw_controls: String::new(),
            controls: OnceCell::new(),
        };
        reader.object(&mut |r, name| {
            if name == "controls" {
                r.raw_list()?.clone_into(&mut device.raw_controls);
                return Some(());
            }
            let value = r.scalar()?;
            match name {
                "id" => id = identifier(value.text()),
                "name" => device.name = shown(value.text()),
                "room" => device.room = shown(value.text()),
                "kind" => device.icon = kind_icon(value.text()),
                "link" => {
                    device.link = match value.text() {
                        "online" => Link::Online,
                        "checking" => Link::Checking,
                        "token_invalid" => Link::TokenInvalid,
                        _ => Link::Offline,
                    }
                }
                "on" => device.on = value.flag(),
                "busy" => device.busy = value.flag() == Some(true),
                "ask" => device.ask = value.flag() == Some(true),
                "error" => device.error = shown(value.text()),
                "seen" => {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let at = value.number().filter(|at| *at > 0.0).map(|at| at as u64);
                    device.seen_ms = at;
                }
                _ => {}
            }
            Some(())
        })?;
        if device.name.is_empty() {
            device.name = "裝置".to_string();
        }
        Some(id.map(|id| Self { id, ..device }))
    }

    /// 控制項，順序由宿主決定；讀不懂時沒有任何控制項。
    pub fn controls(&self) -> &[Control] {
        self.controls.get_or_init(|| {
            let mut list = Vec::new();
            if self.raw_controls.is_empty() {
                return list;
            }
            let read = Reader::new(&self.raw_controls).list(&mut |r| {
                let control = ControlFields::read(r)?.build();
                if list.len() < MAX_CONTROLS {
                    list.extend(control);
                }
                Some(())
            });
            if read.is_none() {
                list.clear();
            }
            list
        })
    }

    /// 開著的程度：第一個範圍或選項的值（「60%」「睡眠」）。
    pub fn level(&self) -> Option<String> {
        let adjustable =
            |c: &&Control| matches!(c.kind, ControlKind::Range(_) | ControlKind::Choice { .. });
        self.controls().iter().find(adjustable)?.text()
    }

    /// 只能看的讀數（名稱與文字）。
    pub fn readings(&self) -> impl Iterator<Item = (&str, &str)> {
        self.controls().iter().filter_map(|c| match &c.kind {
            ControlKind::Reading(text) => Some((c.label.as_str(), text.as_str())),
            _ => None,
        })
    }

    /// 只有讀數、沒有東西可以操作的裝置。
    pub fn is_sensor(&self) -> bool {
        self.on.is_none()
            && self
                .controls()
                .iter()
                .all(|c| matches!(c.kind, ControlKind::Reading(_)))
    }
}

/// 一個場景。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scene {
    /// 識別碼
    pub id: String,
    /// 名稱
    pub name: String,
    /// 圖示名稱
    pub icon: &'static str,
    /// 宿主要使用者再點一次才執行（會打開電暖器）
    pub ask: bool,
}

impl Scene {
    /// 同 [`Device::read`]：內層的 `None` 是沒有識別碼或名稱的場景。
    #[allow(clippy::option_option)]
    fn read(reader: &mut Reader) -> Option<Option<Self>> {
        let (mut id, mut title, mut icon) = (None, String::new(), "scene");
        let mut ask = false;
        reader.object(&mut |r, name| {
            let value = r.scalar()?;
            match name {
                "id" => id = identifier(value.text()),
                "name" => title = shown(value.text()),
                "icon" => icon = scene_icon(value.text()),
                "ask" => ask = value.flag() == Some(true),
                _ => {}
            }
            Some(())
        })?;
        Some(id.filter(|_| !title.is_empty()).map(|id| Self {
            id,
            name: title,
            icon,
            ask,
        }))
    }
}

/// 場景的圖示；早晚用與裝置同樣粗細的線條，不用天氣的彩色圖示。
fn scene_icon(name: &str) -> &'static str {
    match name {
        "moon" => "night",
        "sun" => "day",
        "home" => "home",
        "leave" => "power",
        "leaf" => "leaf",
        "film" => "film",
        "book" => "book",
        "cup" => "cup",
        "star" => "star",
        _ => "scene",
    }
}

/// 整份狀態。
#[derive(Debug, Clone, PartialEq)]
pub struct Home {
    /// 整體狀態
    pub status: Status,
    /// 裝置，順序由宿主決定
    pub devices: Vec<Device>,
    /// 場景
    pub scenes: Vec<Scene>,
}

impl Home {
    /// 讀取宿主的狀態；不是這一版的格式時為 `None`。
    pub fn parse(raw: &str) -> Option<Self> {
        if raw.len() > MAX_STATE_BYTES {
            return None;
        }
        let mut version = None;
        let mut home = Self {
            status: Status::Ok,
            devices: Vec::new(),
            scenes: Vec::new(),
        };
        let mut reader = Reader::new(raw);
        reader.object(&mut |r, name| match name {
            "devices" => r.list(&mut |r| {
                let device = Device::read(r)?;
                let fresh = |d: &Device| home.devices.iter().all(|o| o.id != d.id);
                if let Some(device) = device.filter(fresh) {
                    if home.devices.len() < MAX_DEVICES {
                        home.devices.push(device);
                    }
                }
                Some(())
            }),
            "scenes" => r.list(&mut |r| {
                let scene = Scene::read(r)?;
                let fresh = |s: &Scene| home.scenes.iter().all(|o| o.id != s.id);
                if let Some(scene) = scene.filter(fresh) {
                    if home.scenes.len() < MAX_SCENES {
                        home.scenes.push(scene);
                    }
                }
                Some(())
            }),
            "v" => {
                version = r.scalar()?.number();
                Some(())
            }
            "status" => {
                home.status = match r.scalar()?.text() {
                    "no_devices" => Status::NoDevices,
                    "scanning" => Status::Scanning,
                    "network_off" => Status::NetworkOff,
                    _ => Status::Ok,
                };
                Some(())
            }
            _ => r.scalar().map(|_| ()),
        })?;
        (version == Some(1.0) && reader.is_finished()).then_some(home)
    }

    /// 以識別碼找裝置。
    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.id == id)
    }

    /// 依房間分組：房間與房間內的順序都照宿主給的，不受開關影響。
    pub fn rooms(&self) -> Vec<(&str, Vec<&Device>)> {
        let mut rooms: Vec<(&str, Vec<&Device>)> = Vec::new();
        for device in &self.devices {
            match rooms.iter_mut().find(|(room, _)| *room == device.room) {
                Some((_, members)) => members.push(device),
                None => rooms.push((&device.room, vec![device])),
            }
        }
        rooms
    }
}

/// 使用者按了、宿主還沒確認的變更。畫面上的值在確認之前一律維持原樣。
#[derive(Debug, Clone, PartialEq)]
pub struct Pending {
    /// 裝置
    pub device: String,
    /// 控制項的鍵；電源為 `None`
    pub key: Option<String>,
    /// 送出的值
    pub sent: String,
    /// 想要的值，寫成文字
    pub target: String,
    /// 想要的位置（範圍控制項）
    pub ratio: Option<f32>,
}

/// 還沒確認的變更清單。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Waiting {
    changes: Vec<Pending>,
    /// 執行中的場景
    pub scene: Option<String>,
}

impl Waiting {
    /// 記下一筆變更，同一個控制項只留最新的；與上一次送出的值相同時回傳 `false`。
    pub fn add(&mut self, change: Pending) -> bool {
        let same = |p: &Pending| p.device == change.device && p.key == change.key;
        if self
            .changes
            .iter()
            .any(|p| same(p) && p.sent == change.sent)
        {
            return false;
        }
        self.changes.retain(|p| !same(p));
        self.changes.push(change);
        true
    }

    /// 某個控制項等待中的變更。
    pub fn of(&self, device: &str, key: Option<&str>) -> Option<&Pending> {
        self.changes
            .iter()
            .find(|p| p.device == device && p.key.as_deref() == key)
    }

    /// 裝置是否有任何變更還沒確認。
    pub fn has(&self, device: &str) -> bool {
        self.changes.iter().any(|p| p.device == device)
    }

    /// 宿主送來新的狀態：不再忙碌的裝置就是有了結果（完成或失敗），不見的裝置也不用再等。
    pub fn settle(&mut self, home: &Home) {
        self.changes
            .retain(|p| home.device(&p.device).is_some_and(|d| d.busy));
        if !home.devices.iter().any(|d| d.busy) {
            self.scene = None;
        }
    }
}
