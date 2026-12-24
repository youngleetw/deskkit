//! Logitech `HID++` 1.0 與 2.0：接收器、直接連接的鍵鼠，以及使用 `HID++` 的耳機。
//!
//! 每次讀取都重新查詢功能編號：同一個接收器位置可能換了另一支滑鼠，沿用舊編號會把
//! 查詢送到不相干的功能。

use deskkit_common::WirelessDeviceKind::{self, Headset, Keyboard, Mouse, Other};

use crate::interface::{Bus, HidInterface};
use crate::link::{Link, LinkError, LinkResult, drain, wait_for, word_be};
use crate::reading::{Reading, SlotState, State, from_curve};
use crate::registry::{Entry, Place, Protocol, Scene};

const SHORT: u8 = 0x10;
const LONG: u8 = 0x11;
/// 自己的軟體編號：避開其他軟體使用的小數值，裝置主動送出的事件則一律是 0。
const SOFTWARE: u8 = 0x0A;
/// 有線、接收器本身與耳機的裝置編號。
const SELF: u8 = 0xFF;

const ROOT: u8 = 0x00;
const DEVICE_INFORMATION: u16 = 0x0003;
const NAME_AND_TYPE: u16 = 0x0005;
const BATTERY_LEVEL: u16 = 0x1000;
const BATTERY_VOLTAGE: u16 = 0x1001;
const UNIFIED_BATTERY: u16 = 0x1004;
const ADC_MEASUREMENT: u16 = 0x1F20;

const REGISTER_READ: u8 = 0x81;
const REGISTER_MILEAGE: u8 = 0x0D;
const REGISTER_STATUS: u8 = 0x07;

/// 鋰電池電壓對照（毫伏、百分比）。
const CELL: [(u16, u8); 13] = [
    (3500, 0),
    (3579, 2),
    (3646, 5),
    (3671, 10),
    (3717, 20),
    (3751, 30),
    (3778, 40),
    (3811, 50),
    (3859, 60),
    (3922, 70),
    (3989, 80),
    (4067, 90),
    (4186, 100),
];
const G533_CELL: [(u16, u8); 6] = [
    (3330, 0),
    (3680, 5),
    (3750, 20),
    (3790, 30),
    (3850, 50),
    (4200, 100),
];
const G535_CELL: [(u16, u8); 6] = [
    (3310, 0),
    (3664, 5),
    (3730, 20),
    (3766, 30),
    (3817, 50),
    (4175, 100),
];

/// 這個產品 ID 是什麼。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// 接收器：依序詢問 1 到 `slots`
    Receiver { slots: u8 },
    /// 以充電線或藍牙直接連接
    Direct,
    /// 耳機接收器
    Headset(HeadsetCell),
}

/// 耳機的電壓曲線與備用查詢。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadsetCell {
    Common,
    G533,
    G535,
}

impl HeadsetCell {
    const fn curve(self) -> &'static [(u16, u8)] {
        match self {
            Self::Common => &CELL,
            Self::G533 => &G533_CELL,
            Self::G535 => &G535_CELL,
        }
    }

    /// 查不到功能編號時的固定查詢（功能編號、功能與軟體編號）。
    const fn fixed_query(self) -> Option<(u8, u8)> {
        match self {
            Self::Common => None,
            Self::G533 => Some((0x07, 0x01)),
            Self::G535 => Some((0x05, 0x0D)),
        }
    }
}

/// `HID++` 訊息所在的集合（usage page、usage、限定的介面）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pages {
    /// `FF00:0001` 短訊息與 `FF00:0002` 長訊息
    Classic,
    /// `FF43:0301` 與 `FF43:0302`（接收器 C54F）
    Lightspeed2,
    /// `FF43:0202`，或傳統的兩個集合
    Direct,
    /// `FF43:0202`，可限定介面
    Headset(Option<u8>),
    /// `000C:0001`，介面 3
    Consumer3,
}

impl Pages {
    fn accepts(self, hid: &HidInterface) -> bool {
        let id = (hid.usage_page, hid.usage);
        let classic = matches!(id, (0xFF00, 0x0001 | 0x0002));
        match self {
            Self::Classic => classic,
            Self::Lightspeed2 => matches!(id, (0xFF43, 0x0301 | 0x0302)),
            Self::Direct => classic || id == (0xFF43, 0x0202),
            Self::Headset(number) => {
                id == (0xFF43, 0x0202) && (number.is_none() || number == hid.number)
            }
            Self::Consumer3 => id == (0x000C, 0x0001) && hid.number == Some(3),
        }
    }

    /// 找出同一個介面上收發短訊息與長訊息的集合；每種訊息只能有一個集合。
    pub fn locate<'a>(
        self,
        group: impl Iterator<Item = (usize, &'a HidInterface)>,
    ) -> Option<Vec<usize>> {
        let hits: Vec<_> = group
            .filter(|(_, hid)| {
                let speaks = |id: &u8| hid.output_ids.contains(id) && hid.input_ids.contains(id);
                self.accepts(hid) && (speaks(&SHORT) || speaks(&LONG))
            })
            .collect();
        let owners = |id: u8| {
            hits.iter()
                .filter(|(_, hid)| hid.output_ids.contains(&id))
                .count()
        };
        let one_interface = hits.windows(2).all(|p| p[0].1.number == p[1].1.number);
        let clear = !hits.is_empty() && owners(SHORT) <= 1 && owners(LONG) == 1 && one_interface;
        clear.then(|| hits.iter().map(|(index, _)| *index).collect())
    }
}

/// 問答失敗的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Link(LinkError),
    /// 裝置表示睡眠或不在範圍內
    Asleep,
    /// 沒有任何回覆
    Quiet,
    /// 位置是空的
    Empty,
    /// 裝置只懂 `HID++` 1.0
    OldProtocol,
    /// 不支援或拒絕這個查詢
    Refused,
}

impl From<LinkError> for Fault {
    fn from(error: LinkError) -> Self {
        Self::Link(error)
    }
}

/// 對應某個查詢的回覆。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reply {
    /// 第 4 個位元組起的參數（短訊息後面補零）
    Data([u8; 16]),
    /// `HID++` 2.0 錯誤碼
    Error2(u8),
    /// `HID++` 1.0 錯誤碼
    Error1(u8),
}

/// 比對回覆：裝置編號、功能編號與功能／軟體編號都要相同。
fn reply_to(request: &[u8], report: &[u8]) -> Option<Reply> {
    let [_, device, feature, function, ..] = *request else {
        return None;
    };
    let [id, from, a, b, rest @ ..] = report else {
        return None;
    };
    if !matches!(*id, SHORT | LONG) || *from != device {
        return None;
    }
    let echoed = *b == feature && rest.first() == Some(&function);
    match *a {
        0xFF if echoed => return Some(Reply::Error2(*rest.get(1)?)),
        0x8F if echoed => return Some(Reply::Error1(*rest.get(1)?)),
        _ => {}
    }
    if *a != feature || *b != function {
        return None;
    }
    let mut data = [0; 16];
    for (to, from) in data.iter_mut().zip(rest) {
        *to = *from;
    }
    Some(Reply::Data(data))
}

/// 一部 `HID++` 裝置的對話。
struct Talk<'a> {
    link: &'a mut dyn Link,
    device: u8,
    wait_ms: u64,
}

impl Talk<'_> {
    fn long(&self, feature: u8, function: u8, params: &[u8]) -> Vec<u8> {
        let mut message = vec![LONG, self.device, feature, (function << 4) | SOFTWARE];
        message.extend_from_slice(params);
        message.resize(20, 0);
        message
    }

    /// 送出查詢並處理重試：忙碌最多再試三次，無法連上時再試一次。
    fn exchange(&mut self, request: &[u8]) -> Result<[u8; 16], Fault> {
        let (mut busy, mut unreachable) = (0, 0);
        loop {
            drain(self.link)?;
            self.link.send(request)?;
            let reply = wait_for(self.link, self.wait_ms, |r| reply_to(request, r))?;
            match reply {
                None => return Err(Fault::Quiet),
                Some(Reply::Data(data)) => return Ok(data),
                Some(Reply::Error2(0x08) | Reply::Error1(0x07)) if busy < 3 => {
                    busy += 1;
                    self.link.pause(40)?;
                }
                Some(Reply::Error2(0x04 | 0x0B)) if unreachable == 0 => {
                    unreachable = 1;
                    self.link.pause(80)?;
                }
                Some(Reply::Error2(0x04 | 0x0B) | Reply::Error1(0x09)) => {
                    return Err(Fault::Asleep);
                }
                Some(Reply::Error2(0x0C) | Reply::Error1(0x08)) => return Err(Fault::Empty),
                Some(Reply::Error1(0x01)) => return Err(Fault::OldProtocol),
                Some(Reply::Error2(_) | Reply::Error1(_)) => return Err(Fault::Refused),
            }
        }
    }

    /// 詢問通訊協定版本；睡眠中的裝置可能吃掉第一個封包，因此可以再送一次。
    fn greet(&mut self, second_try: bool) -> Result<(), Fault> {
        const MARKER: u8 = 0x5A;
        let request = self.long(ROOT, 1, &[0, 0, MARKER]);
        match self.exchange(&request) {
            Err(Fault::Quiet) if second_try => {
                self.link.pause(60)?;
                self.link.send(&request)?;
                match wait_for(self.link, 1_200, |r| reply_to(&request, r))? {
                    Some(Reply::Data(_)) => Ok(()),
                    Some(Reply::Error1(0x01)) => Err(Fault::OldProtocol),
                    Some(Reply::Error1(0x08) | Reply::Error2(0x0C)) => Err(Fault::Empty),
                    Some(_) => Err(Fault::Asleep),
                    None => Err(Fault::Quiet),
                }
            }
            other => other.map(|_| ()),
        }
    }

    /// 查詢功能編號；裝置沒有這項功能時為 `None`。
    fn find(&mut self, feature: u16) -> Result<Option<u8>, Fault> {
        let request = self.long(ROOT, 0, &feature.to_be_bytes());
        match self.exchange(&request) {
            Ok(data) => Ok((data[0] != 0).then_some(data[0])),
            Err(Fault::Refused) => Ok(None),
            Err(other) => Err(other),
        }
    }

    fn call(&mut self, feature: u8, function: u8, params: &[u8]) -> Result<[u8; 16], Fault> {
        let request = self.long(feature, function, params);
        self.exchange(&request)
    }

    /// 讀取一項電量功能；沒有這項功能或數值不能用時為 `None`。
    fn battery(&mut self, feature: u16, cell: HeadsetCell) -> Result<Option<Reading>, Fault> {
        let Some(index) = self.find(feature)? else {
            return Ok(None);
        };
        let read = |data: Result<[u8; 16], Fault>| match data {
            Ok(data) => Ok(Some(data)),
            Err(Fault::Refused) => Ok(None),
            Err(other) => Err(other),
        };
        if feature == UNIFIED_BATTERY {
            let Some(abilities) = read(self.call(index, 0, &[]))? else {
                return Ok(None);
            };
            let status = read(self.call(index, 1, &[]))?;
            return Ok(status.and_then(|d| unified(&d, abilities[1] & 0x02 != 0)));
        }
        let answer = self.call(index, 0, &[]);
        if feature == ADC_MEASUREMENT && answer == Err(Fault::Refused) {
            // 耳機關機時以錯誤回答
            return Err(Fault::Asleep);
        }
        let Some(data) = read(answer)? else {
            return Ok(None);
        };
        Ok(match feature {
            BATTERY_LEVEL => level_status(&data),
            BATTERY_VOLTAGE => voltage(&data),
            _ => return headset_voltage(&data, cell).ok_or(Fault::Asleep).map(Some),
        })
    }

    /// 名稱、類型與識別碼。讀不到不影響電量，只有通道本身失敗才中止。
    fn describe(&mut self, reading: &mut Reading) -> Result<bool, Fault> {
        if let Some(index) = self.find(DEVICE_INFORMATION)? {
            if let Ok(data) = self.call(index, 0, &[]) {
                let unit = [data[1], data[2], data[3], data[4]];
                reading.unit = (unit != [0; 4] && unit != [0xFF; 4]).then_some(unit);
            }
        }
        let Some(index) = self.find(NAME_AND_TYPE)? else {
            return Ok(true);
        };
        let mut has_battery = true;
        if let Ok(data) = self.call(index, 2, &[]) {
            match data[0] {
                0x00 | 0x02 => reading.kind = Some(Keyboard),
                0x03..=0x05 => reading.kind = Some(Mouse),
                0x08 => reading.kind = Some(Headset),
                0x0C => reading.kind = Some(WirelessDeviceKind::Gamepad),
                // 方向盤與搖桿沒有電池
                0x0A | 0x0B => has_battery = false,
                _ => reading.kind = Some(Other),
            }
        }
        let length = self.call(index, 0, &[]).map_or(0, |d| usize::from(d[0]));
        let mut name = Vec::new();
        // 名稱一次 16 個字元，最多取 64 個
        while name.len() < length.min(64) {
            let Ok(start) = u8::try_from(name.len()) else {
                break;
            };
            match self.call(index, 1, &[start]) {
                Ok(data) => name.extend_from_slice(&data),
                Err(_) => break,
            }
        }
        name.truncate(length);
        let name = String::from_utf8_lossy(&name)
            .trim_matches(|c: char| c.is_whitespace() || c.is_control())
            .to_string();
        reading.name = (!name.is_empty()).then_some(name);
        Ok(has_battery)
    }

    /// `HID++` 1.0 的電量暫存器。
    fn register(&mut self, address: u8) -> Result<Option<[u8; 16]>, Fault> {
        let request = [SHORT, self.device, REGISTER_READ, address, 0, 0, 0];
        match self.exchange(&request) {
            Ok(data) => Ok(Some(data)),
            Err(Fault::Refused | Fault::OldProtocol) => Ok(None),
            Err(other) => Err(other),
        }
    }

    fn read_old(&mut self) -> Result<State, Fault> {
        if let Some(reading) = self.register(REGISTER_MILEAGE)?.and_then(|d| mileage(&d)) {
            return Ok(State::of(reading));
        }
        let status = self.register(REGISTER_STATUS)?.and_then(|d| status(&d));
        Ok(State::or_silent(status))
    }

    fn read_new(&mut self, features: &[u16], cell: HeadsetCell) -> Result<State, Fault> {
        for &feature in features {
            if let Some(mut reading) = self.battery(feature, cell)? {
                if !self.describe(&mut reading)? {
                    return Ok(State::Silent);
                }
                return Ok(State::of(reading));
            }
        }
        Ok(State::Silent)
    }
}

/// 規格的錯誤碼轉成裝置狀態；空的位置沒有裝置。
fn settle(result: Result<State, Fault>) -> LinkResult<Option<State>> {
    match result {
        Ok(state) => Ok(Some(state)),
        Err(Fault::Link(error)) => Err(error),
        Err(Fault::Asleep) => Ok(Some(State::Away)),
        Err(Fault::Empty) => Ok(None),
        Err(Fault::Quiet | Fault::Refused | Fault::OldProtocol) => Ok(Some(State::Silent)),
    }
}

/// 鍵鼠依序嘗試的電量功能。
const PERIPHERAL: [u16; 3] = [UNIFIED_BATTERY, BATTERY_LEVEL, BATTERY_VOLTAGE];
/// 耳機依序嘗試的電量功能。
const HEADSET: [u16; 4] = [
    ADC_MEASUREMENT,
    UNIFIED_BATTERY,
    BATTERY_VOLTAGE,
    BATTERY_LEVEL,
];

pub fn read(role: Role, link: &mut dyn Link, scene: &Scene) -> LinkResult<Vec<SlotState>> {
    match role {
        Role::Receiver { slots } => {
            let mut found = Vec::new();
            for slot in 1..=slots {
                let state = match read_peripheral(link, slot, 1_000, true) {
                    // 時間用完：保留已經讀到的位置，其餘下次再問
                    Err(LinkError::OutOfTime) if !found.is_empty() => break,
                    other => other?,
                };
                if let Some(state) = state {
                    found.push(SlotState { slot, state });
                }
            }
            Ok(found)
        }
        Role::Direct => {
            let devices: &[u8] = match scene.bus {
                Bus::Usb => &[SELF],
                Bus::Bluetooth => &[0x00, SELF],
            };
            let mut last = State::Silent;
            for &device in devices {
                let second_try = scene.bus == Bus::Usb;
                if let Some(state) = read_peripheral(link, device, 600, second_try)? {
                    if state != State::Silent {
                        return Ok(state.alone());
                    }
                    last = state;
                }
            }
            Ok(last.alone())
        }
        Role::Headset(cell) => {
            let mut talk = Talk {
                link,
                device: SELF,
                wait_ms: 600,
            };
            let mut result = talk.read_new(&HEADSET, cell);
            if matches!(result, Ok(State::Silent) | Err(Fault::OldProtocol)) {
                if let Some((feature, function)) = cell.fixed_query() {
                    result = fixed(&mut talk, feature, function, cell);
                }
            }
            Ok(settle(result)?.unwrap_or(State::Away).alone())
        }
    }
}

fn read_peripheral(
    link: &mut dyn Link,
    device: u8,
    wait_ms: u64,
    second_try: bool,
) -> LinkResult<Option<State>> {
    let mut talk = Talk {
        link,
        device,
        wait_ms,
    };
    settle(match talk.greet(second_try) {
        Ok(()) => talk.read_new(&PERIPHERAL, HeadsetCell::Common),
        Err(Fault::OldProtocol) => talk.read_old(),
        Err(other) => Err(other),
    })
}

fn fixed(talk: &mut Talk, feature: u8, function: u8, cell: HeadsetCell) -> Result<State, Fault> {
    let mut request = vec![LONG, SELF, feature, function];
    request.resize(20, 0);
    let data = match talk.exchange(&request) {
        // 錯誤回覆代表耳機關機
        Err(Fault::Refused) => return Err(Fault::Asleep),
        other => other?,
    };
    headset_voltage(&data, cell)
        .map(State::of)
        .ok_or(Fault::Asleep)
}

/// 功能 1004：百分比（有支援時）或四段等級。
fn unified(data: &[u8; 16], has_percent: bool) -> Option<Reading> {
    let [percent, level, status, power, ..] = *data;
    if [percent, level, status, power] == [0; 4] {
        return None;
    }
    let reading = if has_percent {
        Reading::percent(percent)
    } else {
        let word = [(8, 100), (4, 60), (2, 20), (1, 5)]
            .into_iter()
            .find(|(bit, _)| level & bit != 0)?;
        Reading::percent(word.1).as_word()
    };
    Some(reading.charging(match status {
        0 => Some(false),
        1..=3 => Some(true),
        _ => None,
    }))
}

/// 功能 1000：百分比與充電狀態。
fn level_status(data: &[u8; 16]) -> Option<Reading> {
    let [percent, next, status, ..] = *data;
    if [percent, next, status] == [0; 3] {
        return None;
    }
    let charging = match status {
        0 => Some(false),
        1..=4 => Some(true),
        _ => None,
    };
    Some(match (percent, status) {
        (0, 3) => Reading::percent(100).charging(charging),
        // 充電中或電池異常時的 0 不是真的電量
        (0, 1 | 2 | 4) | (_, 5) => Reading::unknown_level(charging),
        _ => Reading::percent(percent).charging(charging),
    })
}

fn plausible(millivolts: u16) -> bool {
    (2_000..=5_000).contains(&millivolts)
}

/// 功能 1001：電壓與外部電源。
fn voltage(data: &[u8; 16]) -> Option<Reading> {
    let millivolts = word_be(data, 0).filter(|mv| plausible(*mv))?;
    let flags = data[2];
    let charging = flags & 0x80 != 0 && matches!(flags & 0x07, 0 | 1);
    let percent = from_curve(&CELL, millivolts)?;
    Some(
        Reading::percent(percent)
            .estimated()
            .charging(Some(charging)),
    )
}

/// 功能 1F20：耳機電壓；沒有連上時為 `None`。
fn headset_voltage(data: &[u8; 16], cell: HeadsetCell) -> Option<Reading> {
    let flags = data[2];
    if flags & 0x01 == 0 {
        return None;
    }
    let charging = Some(flags & 0x06 != 0);
    let floor = cell.curve().first().map_or(0, |p| p.0);
    let level = word_be(data, 0)
        .filter(|mv| plausible(*mv) && (cell == HeadsetCell::Common || *mv >= floor))
        .and_then(|mv| from_curve(cell.curve(), mv));
    Some(level.map_or_else(
        || Reading::unknown_level(charging),
        |percent| Reading::percent(percent).estimated().charging(charging),
    ))
}

/// 暫存器 0D：百分比。
fn mileage(data: &[u8; 16]) -> Option<Reading> {
    let [percent, _, state, ..] = *data;
    if data[..3] == [0; 3] || percent > 100 {
        return None;
    }
    Some(Reading::percent(percent).charging(match state >> 4 {
        3 => Some(false),
        5 | 9 => Some(true),
        _ => None,
    }))
}

/// 暫存器 07：等級。
fn status(data: &[u8; 16]) -> Option<Reading> {
    let percent = match data[0] {
        7 => 90,
        5 | 6 => 50,
        3 | 4 => 20,
        1 | 2 => 5,
        _ => return None,
    };
    Some(Reading::percent(percent).as_word().charging(match data[1] {
        0x00 => Some(false),
        0x21 | 0x22 | 0x24..=0x26 => Some(true),
        _ => None,
    }))
}

const LOGITECH: u16 = 0x046D;

pub fn entries() -> Vec<Entry> {
    let receiver = |vendor, product, name, slots, pages| {
        Entry::new(
            (vendor, product),
            ("Logitech", name),
            Other,
            Protocol::Hidpp(Role::Receiver { slots }),
            Place::Hidpp(pages),
        )
    };
    let mut all = vec![
        receiver(LOGITECH, 0xC548, "Bolt 接收器裝置", 6, Pages::Classic),
        receiver(LOGITECH, 0xC52B, "Unifying 接收器裝置", 6, Pages::Classic),
        receiver(LOGITECH, 0xC532, "Unifying 接收器裝置", 6, Pages::Classic),
        receiver(
            LOGITECH,
            0xC54F,
            "LIGHTSPEED 無線裝置",
            1,
            Pages::Lightspeed2,
        ),
        receiver(LOGITECH, 0xC534, "無線裝置", 2, Pages::Classic),
        receiver(0x17EF, 0x6042, "無線裝置", 1, Pages::Classic),
    ];
    for product in [
        0xC539, 0xC53A, 0xC53D, 0xC53F, 0xC541, 0xC543, 0xC545, 0xC547, 0xC54D,
    ] {
        all.push(receiver(
            LOGITECH,
            product,
            "LIGHTSPEED 無線裝置",
            2,
            Pages::Classic,
        ));
    }
    for product in [0xC54B, 0xC54E, 0xC550] {
        let entry = receiver(LOGITECH, product, "LIGHTSPEED 無線裝置", 2, Pages::Classic);
        all.push(entry.observed());
    }
    for product in [
        0xC518, 0xC51A, 0xC51B, 0xC521, 0xC525, 0xC526, 0xC52E, 0xC52F, 0xC531, 0xC535, 0xC537,
    ] {
        all.push(receiver(LOGITECH, product, "無線裝置", 1, Pages::Classic));
    }

    let direct = |product, name, kind| {
        Entry::new(
            (LOGITECH, product),
            ("Logitech", name),
            kind,
            Protocol::Hidpp(Role::Direct),
            Place::Hidpp(Pages::Direct),
        )
    };
    all.extend(
        CABLE
            .iter()
            .map(|&(id, name, kind)| direct(id, name, kind).cable()),
    );
    all.extend(
        BLUETOOTH
            .iter()
            .map(|&(id, name, kind)| direct(id, name, kind)),
    );

    let headset = |product, name, cell, pages| {
        Entry::new(
            (LOGITECH, product),
            ("Logitech", name),
            Headset,
            Protocol::Hidpp(Role::Headset(cell)),
            Place::Hidpp(pages),
        )
    };
    let common = |product, name| headset(product, name, HeadsetCell::Common, Pages::Headset(None));
    all.extend([
        common(0x0AA7, "G PRO"),
        common(0x0AAA, "G PRO X Wireless"),
        common(0x0ABA, "G PRO X Wireless"),
        common(0x0AFB, "G PRO X 2"),
        common(0x0AFC, "G PRO X 2"),
        common(0x0AB5, "G733"),
        common(0x0AFE, "G733"),
        common(0x0B1F, "G733"),
        common(0x0A5B, "G933"),
        common(0x0A87, "G935"),
        common(0x0ADF, "G435").observed().untested(),
        common(0x0B08, "G735").observed().untested(),
        common(0x0AED, "Zone Vibe").observed().untested(),
        common(0x0AEF, "Zone Wireless").observed().untested(),
        headset(0x0A66, "G533", HeadsetCell::G533, Pages::Headset(Some(3))),
        headset(0x0AC4, "G535", HeadsetCell::G535, Pages::Consumer3),
    ]);
    all
}

const CABLE: [(u16, &str, WirelessDeviceKind); 15] = [
    (0xC082, "G403", Mouse),
    (0xC08D, "G502 LIGHTSPEED", Mouse),
    (0xC098, "G502 X LIGHTSPEED", Mouse),
    (0xC095, "G502 X PLUS", Mouse),
    (0xC087, "G703", Mouse),
    (0xC090, "G703 HERO", Mouse),
    (0xC081, "G900", Mouse),
    (0xC086, "G903", Mouse),
    (0xC091, "G903 HERO", Mouse),
    (0xC343, "G915 TKL", Keyboard),
    (0xC088, "G Pro", Mouse),
    (0xC08A, "MX Vertical", Mouse),
    (0xC09A, "PRO 2 LIGHTSPEED", Mouse),
    (0xC094, "PRO X SUPERLIGHT", Mouse),
    (0xC09B, "PRO X SUPERLIGHT 2", Mouse),
];

const BLUETOOTH: [(u16, &str, WirelessDeviceKind); 38] = [
    (0xB02A, "Signature M650", Mouse),
    (0xB015, "M720 Triathlon", Mouse),
    (0xB01A, "MX Anywhere 2S", Mouse),
    (0xB025, "MX Anywhere 3", Mouse),
    (0xB037, "MX Anywhere 3S", Mouse),
    (0xB038, "MX Anywhere 3SB", Mouse),
    (0xB01D, "MX Ergo", Mouse),
    (0xB012, "MX Master", Mouse),
    (0xB019, "MX Master 2S", Mouse),
    (0xB023, "MX Master 3", Mouse),
    (0xB034, "MX Master 3S", Mouse),
    (0xB042, "MX Master 4", Mouse),
    (0xB020, "MX Vertical", Mouse),
    (0xB008, "V470", Mouse),
    (0xB371, "Casa Pop-Up Desk", Keyboard),
    (0xB374, "Casa Pop-Up Desk", Keyboard),
    (0xB309, "diNovo Edge", Keyboard),
    (0xB35F, "G915 TKL", Keyboard),
    (0xB397, "K250／K251", Keyboard),
    (0xB36F, "K650", Keyboard),
    (0xB370, "K650", Keyboard),
    (0xB39C, "K880", Keyboard),
    (0xB39D, "K880", Keyboard),
    (0xB386, "K950", Keyboard),
    (0xB388, "K950", Keyboard),
    (0xB391, "K980", Keyboard),
    (0xB394, "K980", Keyboard),
    (0xB38C, "Keys-To-Go 2", Keyboard),
    (0xB305, "MX5000", Keyboard),
    (0xB30B, "MX5500", Keyboard),
    (0xB369, "MX Keys Mini", Keyboard),
    (0xB36E, "MX Keys Mini", Keyboard),
    (0xB378, "MX Keys S", Keyboard),
    (0xB380, "MX Keys S", Keyboard),
    (0xB377, "Pebble Keys 2", Keyboard),
    (0xB38F, "Pop Icon Keys", Keyboard),
    (0xB383, "Wave Keys", Keyboard),
    (0xB384, "Wave Keys", Keyboard),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Script, interface, only, padded, read_as, read_on, state};

    fn long(bytes: &[u8]) -> Vec<u8> {
        padded(bytes, 20)
    }

    fn data(bytes: &[u8]) -> [u8; 16] {
        let mut out = [0; 16];
        out[..bytes.len()].copy_from_slice(bytes);
        out
    }

    /// 規格範例 1、2：查詢功能 1004，再讀取狀態。
    #[test]
    fn unified_battery_through_a_receiver() {
        let not_there = |request: &[u8]| {
            let mut reply = request[..4].to_vec();
            reply.push(0);
            long(&reply)
        };
        let info = long(&[0x11, 1, 0, 0x0A, 0x00, 0x03]);
        let name = long(&[0x11, 1, 0, 0x0A, 0x00, 0x05]);
        let mut link = Script::new()
            .expect(
                &long(&[0x11, 1, 0, 0x1A, 0, 0, 0x5A]),
                &[&long(&[0x11, 1, 0, 0x1A, 4, 5, 0x5A])],
            )
            .expect(
                &long(&[0x11, 0x01, 0x00, 0x0A, 0x10, 0x04]),
                &[&long(&[0x11, 0x01, 0x00, 0x0A, 0x08, 0x00])],
            )
            .expect(
                &long(&[0x11, 1, 8, 0x0A]),
                &[&long(&[0x11, 1, 8, 0x0A, 0x0F, 0x02])],
            )
            .expect(
                &long(&[0x11, 0x01, 0x08, 0x1A]),
                &[
                    // 裝置主動送出的事件（軟體編號 0）不是回覆
                    &long(&[0x11, 0x01, 0x08, 0x10, 0x01, 0x01, 0x00, 0x00]),
                    &long(&[0x11, 0x01, 0x08, 0x1A, 0x4B, 0x04, 0x01, 0x01]),
                ],
            )
            .expect(&info, &[&not_there(&info)])
            .expect(&name, &[&not_there(&name)]);
        let states = read_as(0x046D, 0xC54F, &mut link);
        link.finished();
        assert_eq!(states[0].slot, 1);
        let reading = only(states);
        assert_eq!((reading.percent, reading.charging), (Some(75), Some(true)));
    }

    #[test]
    fn name_type_and_unit_describe_the_paired_device() {
        let ok = |bytes: &[u8]| long(bytes);
        let mut link = Script::new()
            .expect(
                &long(&[0x11, 1, 0, 0x0A, 0, 3]),
                &[&ok(&[0x11, 1, 0, 0x0A, 2])],
            )
            .expect(
                &long(&[0x11, 1, 2, 0x0A]),
                &[&ok(&[0x11, 1, 2, 0x0A, 1, 0xDE, 0xAD, 0xBE, 0xEF])],
            )
            .expect(
                &long(&[0x11, 1, 0, 0x0A, 0, 5]),
                &[&ok(&[0x11, 1, 0, 0x0A, 3])],
            )
            .expect(&long(&[0x11, 1, 3, 0x2A]), &[&ok(&[0x11, 1, 3, 0x2A, 3])])
            .expect(&long(&[0x11, 1, 3, 0x0A]), &[&ok(&[0x11, 1, 3, 0x0A, 18])])
            .expect(
                &long(&[0x11, 1, 3, 0x1A, 0]),
                &[&[&[0x11, 1, 3, 0x1A][..], b"MX Master 3S for"].concat()],
            )
            .expect(
                &long(&[0x11, 1, 3, 0x1A, 16]),
                &[&ok(&[&[0x11, 1, 3, 0x1A][..], b" M"].concat())],
            );
        let mut talk = Talk {
            link: &mut link,
            device: 1,
            wait_ms: 100,
        };
        let mut reading = Reading::percent(50);
        assert_eq!(talk.describe(&mut reading), Ok(true));
        assert_eq!(reading.name.as_deref(), Some("MX Master 3S for M"));
        assert_eq!(reading.kind, Some(Mouse));
        assert_eq!(reading.unit, Some([0xDE, 0xAD, 0xBE, 0xEF]));
        link.finished();
    }

    /// 規格範例 3。
    #[test]
    fn voltage_becomes_an_estimate() {
        let reading = voltage(&data(&[0x0E, 0xE2, 0x00])).expect("電壓");
        assert_eq!(reading.percent, Some(50));
        assert_eq!(reading.charging, Some(false));
        assert_eq!(reading.precision, deskkit_common::BatteryPrecision::Step);
        assert_eq!(voltage(&data(&[0x01, 0x00, 0x00])), None);
        let full = voltage(&data(&[0x10, 0x68, 0x81])).expect("電壓");
        assert_eq!((full.percent, full.charging), (Some(100), Some(true)));
        let held = voltage(&data(&[0x10, 0x68, 0x82])).expect("電壓");
        assert_eq!(held.charging, Some(false));
    }

    /// 規格範例 4、5：1.0 裝置與空的位置。
    #[test]
    fn old_protocol_and_empty_slots() {
        let ping = |slot| long(&[0x11, slot, 0, 0x1A, 0, 0, 0x5A]);
        let mut link = Script::new()
            .expect(&ping(1), &[&[0x10, 1, 0x8F, 0, 0x1A, 0x01, 0]])
            .expect(
                &[0x10, 0x01, 0x81, 0x0D, 0, 0, 0],
                &[&[0x10, 0x01, 0x81, 0x0D, 0x46, 0x00, 0x30]],
            )
            .expect(&ping(2), &[&[0x10, 2, 0x8F, 0, 0x1A, 0x08, 0]]);
        let reading = only(read_as(0x046D, 0xC534, &mut link));
        link.finished();
        assert_eq!((reading.percent, reading.charging), (Some(70), Some(false)));

        assert_eq!(
            reply_to(
                &[0x10, 2, 0x81, 0x0D, 0, 0, 0],
                &[0x10, 0x02, 0x8F, 0x81, 0x0D, 0x08, 0x00]
            ),
            Some(Reply::Error1(0x08))
        );
    }

    /// 規格範例 6。
    #[test]
    fn headset_voltage_and_switched_off_headset() {
        let on = headset_voltage(&data(&[0x0F, 0x9E, 0x03]), HeadsetCell::Common).expect("開機");
        assert_eq!((on.percent, on.charging), (Some(81), Some(true)));
        assert_eq!(
            headset_voltage(&data(&[0x0F, 0x9E, 0x00]), HeadsetCell::Common),
            None
        );
        // 低於 0% 的電壓不是讀數
        let low = headset_voltage(&data(&[0x0C, 0x00, 0x01]), HeadsetCell::G533).expect("開機");
        assert_eq!(low.percent, None);
    }

    #[test]
    fn g533_falls_back_to_the_fixed_query_only_without_the_feature() {
        let mut link = Script::new();
        for feature in HEADSET {
            let [high, low] = feature.to_be_bytes();
            link = link.expect(
                &long(&[0x11, 0xFF, 0, 0x0A, high, low]),
                &[&long(&[0x11, 0xFF, 0, 0x0A, 0])],
            );
        }
        link = link.expect(
            &long(&[0x11, 0xFF, 0x07, 0x01]),
            &[&[0x10, 0xFF, 0x07, 0x01, 0x0F, 0x0A, 0x01]],
        );
        let reading = only(read_as(0x046D, 0x0A66, &mut link));
        link.finished();
        assert_eq!((reading.percent, reading.charging), (Some(50), Some(false)));
    }

    #[test]
    fn a_sleeping_mouse_gets_one_second_chance() {
        let ping = long(&[0x11, 1, 0, 0x1A, 0, 0, 0x5A]);
        let mut link = Script::new().expect(&ping, &[]).expect(&ping, &[]);
        assert_eq!(state(read_as(0x046D, 0xC54F, &mut link)), State::Silent);
        assert_eq!(link.sent().len(), 2);
        assert_eq!(link.now_ms(), 1_000 + 60 + 1_200);
    }

    #[test]
    fn bluetooth_tries_index_zero_then_ff_without_repeating() {
        let ping = |device| long(&[0x11, device, 0, 0x1A, 0, 0, 0x5A]);
        let mut link = Script::new().expect(&ping(0), &[]).expect(&ping(0xFF), &[]);
        let states = read_on(0x046D, 0xB034, Bus::Bluetooth, &[0x11], &mut link);
        assert_eq!(state(states), State::Silent);
        assert_eq!(link.sent().len(), 2);
    }

    #[test]
    fn replies_for_other_devices_functions_or_software_are_ignored() {
        let request = [0x11, 1, 8, 0x1A];
        for report in [
            &[0x11, 2, 8, 0x1A, 50][..],
            &[0x11, 1, 7, 0x1A, 50],
            &[0x11, 1, 8, 0x11, 50],
            &[0x12, 1, 8, 0x1A, 50],
            &[0x11, 1, 8],
            &[0x10, 1, 0x8F, 8, 0x1A],
            &[],
        ] {
            assert_eq!(reply_to(&request, report), None, "{report:02X?}");
        }
    }

    #[test]
    fn meaningless_battery_values_are_unknown() {
        assert_eq!(unified(&data(&[]), true), None);
        assert_eq!(
            unified(&data(&[101, 4, 0, 0]), true).and_then(|r| r.percent),
            None
        );
        let word = unified(&data(&[0, 4, 4, 1]), false).expect("等級");
        assert_eq!((word.percent, word.charging), (Some(60), None));
        assert_eq!(level_status(&data(&[])), None);
        assert_eq!(
            level_status(&data(&[0, 5, 1])).and_then(|r| r.percent),
            None
        );
        assert_eq!(
            level_status(&data(&[0, 5, 3])).and_then(|r| r.percent),
            Some(100)
        );
        assert_eq!(mileage(&data(&[])), None);
        assert_eq!(status(&data(&[0, 0])), None);
        assert_eq!(status(&data(&[7, 0x20])).and_then(|r| r.charging), None);
    }

    #[test]
    fn opens_exactly_one_pair_of_message_collections() {
        let collection = |usage, id, number| {
            let mut hid = interface(0x046D, 0xC52B, 0xFF00, usage);
            hid.number = Some(number);
            hid.output_ids = vec![id];
            hid.input_ids = vec![id];
            hid
        };
        let (short, long) = (collection(1, 0x10, 2), collection(2, 0x11, 2));
        let other = collection(2, 0x11, 1);
        let find = |list: &[&HidInterface]| {
            Pages::Classic.locate(list.iter().enumerate().map(|(i, hid)| (i, *hid)))
        };
        assert_eq!(find(&[&short, &long]), Some(vec![0, 1]));
        assert_eq!(find(&[&long]), Some(vec![0]));
        assert_eq!(find(&[&short]), None);
        assert_eq!(find(&[&short, &long, &other]), None);
    }
}
