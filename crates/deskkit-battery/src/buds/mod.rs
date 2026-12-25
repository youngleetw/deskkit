//! 藍牙耳機與喇叭的分耳電量。
//!
//! 依序有三種來源：
//! 1. Fast Pair 廣播：只接收，預設開啟。
//! 2. Fast Pair 訊息流：自己開啟連線但不送出任何東西。
//! 3. 廠商自己的服務：只有規格列出的產品。
//!
//! 後兩種會開啟連線，全部在 [`Policy::try_unverified`] 之後，預設不做。只對已配對而且目前
//! 連接到這台電腦的裝置進行，每次只開一條、讀完立即關閉；被拒絕時拉長間隔，發現別的程式正在
//! 使用同一個服務時，這次執行期間不再開啟。
//!
//! 藍牙位址只留在記憶體中用來比對，不寫進記錄。

mod fastpair;
mod frame;
mod huawei;
mod moto;
mod nothing;
mod samsung;
mod sony;
mod soundcore;
mod speaker;
mod talk;
mod vendor;

#[cfg(test)]
mod fake;

use std::collections::HashMap;

use deskkit_common::{BatteryEvidence, WirelessDeviceKind};

pub use fastpair::SERVICE_DATA as FAST_PAIR_DATA;
pub use frame::Frame;

use self::soundcore::Model;
use self::speaker::Speaker;
use self::talk::{Talk, Trouble};
use self::vendor::{Vendor, recognise};
use crate::engine::Policy;
use crate::interface::PlaceId;
use crate::note::{Unread, Why};
use crate::reading::{Reading, Sighting, Source};

const MINUTE_MS: u64 = 60_000;
/// 兩次成功讀取的間隔。
const INTERVAL_MS: u64 = 10 * MINUTE_MS;
/// 連續失敗後的等待，每次約為前一次的四倍。
///
/// 第一次失敗多半是耳機剛好在忙（換歌、接電話、剛連上），幾分鐘後就好，所以很快再試。
/// 再失敗就像是這部裝置不回答，而每次連線都占用藍牙，因此快速拉長。上限取 45 分鐘：
/// 耳機一次能用約 5 小時以上，情況好轉時當天仍讀得到。
const BACKOFF_MS: [u64; 3] = [3 * MINUTE_MS, 12 * MINUTE_MS, 45 * MINUTE_MS];
/// 同一部裝置的兩次連線至少相隔這麼久，不論原因。
const SPACING_MS: u64 = MINUTE_MS;
/// 剛連上的裝置先讓聲音開始。
const SETTLE_MS: u64 = 10_000;
/// 訊息流沒有送出電量的產品，重新連接後一天最多再試一次。
const DAY_MS: u64 = 24 * 60 * MINUTE_MS;
/// 廣播的數值保留的時間。
const HEARD_MS: u64 = 5 * MINUTE_MS;
/// 超過下一次讀取的時間還沒有新數值時，標示為舊的讀數。
const CURRENT_MS: u64 = INTERVAL_MS + 2 * MINUTE_MS;
/// 整次連線的時限（包含開啟）。
const SESSION_MS: u64 = 4_000;
/// 一輪中超過這個時間就不再開啟下一條連線，留到下一輪。
const ROUND_MS: u64 = 10_000;

/// 一部已配對、目前連接到這台電腦的傳統藍牙裝置。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Headphones {
    /// 藍牙位址
    pub address: u64,
    /// 所屬的實體裝置
    pub place: Option<PlaceId>,
    /// 名稱（使用者可以更改）
    pub name: String,
    /// 類型
    pub kind: WirelessDeviceKind,
    /// Windows 記下的服務
    pub services: Vec<u128>,
    /// 裝置節點上的公司編號
    pub companies: Vec<u16>,
}

impl Headphones {
    /// 是否可能送出 Fast Pair 廣播；都沒有時不必掃描。
    #[must_use]
    pub fn has_fast_pair(&self) -> bool {
        self.services.contains(&fastpair::STREAM)
    }
}

/// 收到的一則 Fast Pair 廣播（服務資料，不含識別碼）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advertisement {
    /// 發送端位址
    pub sender: u64,
    /// 收到的時間（單調毫秒）
    pub at_ms: u64,
    /// 服務資料
    pub data: Vec<u8>,
}

/// 連線中斷的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamError {
    /// 對方關閉或收發失敗
    Closed,
    /// 程式正在結束
    Cancelled,
}

/// 無法開啟連線的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    /// 這台電腦上的其他程式正在使用
    InUse,
    /// 被拒絕、逾時或找不到
    Refused,
    /// 程式正在結束
    Cancelled,
}

/// 一條已開啟的連線；釋放時關閉。
pub trait Stream {
    /// 單調遞增的時間（毫秒）。
    fn now_ms(&self) -> u64;

    /// 送出一個訊框。
    ///
    /// # Errors
    /// 連線中斷或程式正在結束。
    fn send(&mut self, frame: &Frame) -> Result<(), StreamError>;

    /// 等一段位元組；時間內沒有收到為 `Ok(None)`。
    ///
    /// # Errors
    /// 同 [`Stream::send`]。
    fn receive(&mut self, wait_ms: u64) -> Result<Option<Vec<u8>>, StreamError>;

    /// 等待。
    ///
    /// # Errors
    /// 程式正在結束。
    fn pause(&mut self, ms: u64) -> Result<(), StreamError>;

    /// 讀取一次 [`Service::read`] 指定的數值；只有低功耗藍牙的連線支援。
    ///
    /// # Errors
    /// 同 [`Stream::send`]。
    fn read(&mut self) -> Result<Vec<u8>, StreamError> {
        Err(StreamError::Closed)
    }
}

/// 低功耗藍牙的一個服務，與其中要使用的特徵。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Service {
    /// 服務
    pub service: u128,
    /// 以通知送出回答的特徵；關閉前要停止通知
    pub notify: Option<u128>,
    /// 寫入要求的特徵
    pub write: Option<u128>,
    /// 直接讀取的特徵
    pub read: Option<u128>,
}

/// 開啟連線的方法，由傳輸層實作。
pub trait Radio {
    /// 單調遞增的時間（毫秒）。
    fn now_ms(&self) -> u64;

    /// 是否適合開啟連線：通話中或正在使用麥克風時不適合。
    fn is_calm(&mut self) -> bool;

    /// 這部裝置此刻是否已配對並連接；開啟前再確認一次。
    fn is_connected(&mut self, address: u64) -> bool;

    /// 對已連接的裝置開啟一個 RFCOMM 服務，在 `wait_ms` 內放棄。
    ///
    /// # Errors
    /// 見 [`OpenError`]。
    fn open(
        &mut self,
        address: u64,
        service: u128,
        wait_ms: u64,
    ) -> Result<Box<dyn Stream + '_>, OpenError>;

    /// 使用已經連上的低功耗藍牙裝置；沒有連上時回報 [`OpenError::Refused`]，不建立連接。
    ///
    /// # Errors
    /// 見 [`OpenError`]。
    fn open_le(
        &mut self,
        address: u64,
        service: Service,
        wait_ms: u64,
    ) -> Result<Box<dyn Stream + '_>, OpenError>;
}

/// 一部裝置跨輪保留的狀態。
#[derive(Default)]
struct Record {
    /// 這次連接是從什麼時候開始看到的；沒有連接時為 `None`
    since: Option<u64>,
    last_session: Option<u64>,
    fails: usize,
    next_at: u64,
    /// 別的程式正在使用：這次執行期間不再開啟
    held: bool,
    /// 訊息流在這個時間沒有送出電量
    no_battery_at: Option<u64>,
    /// 在那之後重新連接過
    reconnected: bool,
    /// 目前的低功耗藍牙位址
    le_address: Option<u64>,
    /// 問過的 Soundcore 型號；`Some(None)` 為問過但不知道
    soundcore: Option<Option<u16>>,
    queried: Option<(Reading, u64, BatteryEvidence)>,
    heard: Option<(Reading, u64)>,
    /// 上次寫進記錄的狀態
    noted: Option<&'static str>,
    /// 上次連線沒有讀到電量的原因
    trouble: Option<Why>,
}

impl Record {
    fn disconnected(&mut self) {
        self.since = None;
        self.fails = 0;
        self.next_at = 0;
        self.reconnected = true;
        self.le_address = None;
        self.queried = None;
        self.heard = None;
        self.trouble = None;
    }

    /// 現在是否可以開啟連線。
    fn is_due(&self, now: u64) -> bool {
        let passed = |since: Option<u64>, wait| since.is_none_or(|at| now >= at + wait);
        !self.held
            && self.next_at <= now
            && passed(self.since, SETTLE_MS)
            && passed(self.last_session, SPACING_MS)
    }

    fn stream_may_have_battery(&self, now: u64) -> bool {
        self.no_battery_at
            .is_none_or(|at| self.reconnected && now >= at + DAY_MS)
    }

    fn failed(&mut self, now: u64) {
        self.next_at = now + BACKOFF_MS[self.fails.min(BACKOFF_MS.len() - 1)];
        self.fails += 1;
    }
}

/// 這一次用哪一種方法；一部裝置一次只用一種。
#[derive(Clone, Copy)]
enum Way {
    FastPair,
    Vendor(u128, Vendor),
}

/// 一次連線的結果。
enum Outcome {
    Level(Reading, BatteryEvidence),
    /// 訊息流正常，但沒有送出電量
    NoBattery,
    Held,
    Failed,
    Cancelled,
}

impl From<OpenError> for Outcome {
    fn from(error: OpenError) -> Self {
        match error {
            OpenError::InUse => Self::Held,
            OpenError::Refused => Self::Failed,
            OpenError::Cancelled => Self::Cancelled,
        }
    }
}

impl From<Trouble> for Outcome {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Cancelled => Self::Cancelled,
            Trouble::Silent | Trouble::Closed => Self::Failed,
        }
    }
}

/// 藍牙耳機的電量與排程。
#[derive(Default)]
pub struct Buds {
    records: HashMap<u64, Record>,
    changes: Vec<String>,
}

impl Buds {
    /// 建立空的排程。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 進行一輪。`devices` 為目前已配對並連接的裝置，`heard` 為這一輪收到的廣播。
    pub fn round(
        &mut self,
        devices: &[Headphones],
        heard: &[Advertisement],
        policy: Policy,
        radio: &mut dyn Radio,
    ) -> Vec<Sighting> {
        let now = radio.now_ms();
        for (address, record) in &mut self.records {
            if record.since.is_some() && devices.iter().all(|d| d.address != *address) {
                record.disconnected();
            }
        }
        for device in devices {
            let record = self.records.entry(device.address).or_default();
            record.since.get_or_insert(now);
            for message in heard {
                // 只採用這部裝置自己的位址，不以名稱或訊號強度猜測
                let sender = Some(message.sender);
                if sender != Some(device.address) && sender != record.le_address {
                    continue;
                }
                if let Some(reading) = fastpair::advertised(&message.data) {
                    if reading.percent.is_some() {
                        record.heard = Some((reading, message.at_ms));
                    }
                }
            }
            if !policy.try_unverified {
                // 關閉開關後不留下經由連線取得的內容；重新開啟時可以再試一次
                record.queried = None;
                record.le_address = None;
                record.held = false;
                record.trouble = None;
            }
        }
        if policy.try_unverified {
            self.sessions(devices, radio);
        }
        let now = radio.now_ms();
        devices
            .iter()
            .filter_map(|device| self.sighting(device, now))
            .collect()
    }

    /// 狀態改變時的說明，供寫入記錄；不含裝置名稱與位址。
    pub fn take_changes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.changes)
    }

    /// 認得、已連接，但現在沒有讀數的耳機與原因；沒有詢問過也不知道原因的不列。
    /// `has_level` 為 Windows 或廣播已經提供電量的裝置。
    pub fn unread(
        &self,
        devices: &[Headphones],
        policy: Policy,
        now: u64,
        has_level: impl Fn(&Headphones) -> bool,
    ) -> Vec<Unread> {
        let known = |device: &&Headphones| device.has_fast_pair() || recognise(device).is_some();
        let unread = devices.iter().filter(known).filter_map(|device| {
            if has_level(device) || self.sighting(device, now).is_some() {
                return None;
            }
            let why = if policy.try_unverified {
                self.records.get(&device.address)?.trouble?
            } else {
                Why::NeedsSwitch
            };
            let name = device.name.clone();
            Some(Unread { name, why })
        });
        unread.collect()
    }

    fn sessions(&mut self, devices: &[Headphones], radio: &mut dyn Radio) {
        let start = radio.now_ms();
        let mut order: Vec<&Headphones> = devices.iter().collect();
        // 最久沒有讀取的優先
        order.sort_by_key(|d| self.records.get(&d.address).and_then(|r| r.last_session));
        for device in order {
            let now = radio.now_ms();
            if now >= start + ROUND_MS {
                break;
            }
            let Some(record) = self.records.get_mut(&device.address) else {
                continue;
            };
            let fresh = |at: u64| now.saturating_sub(at) <= HEARD_MS;
            if !record.is_due(now) || record.heard.as_ref().is_some_and(|(_, at)| fresh(*at)) {
                continue;
            }
            let Some(way) = choose(device, record, now) else {
                continue;
            };
            if !radio.is_calm() || !radio.is_connected(device.address) {
                continue;
            }
            record.last_session = Some(now);
            let outcome = session(device, record, way, radio);
            let now = radio.now_ms();
            record.trouble = match outcome {
                Outcome::Cancelled | Outcome::Level(..) => None,
                Outcome::NoBattery => Some(Why::NoLevel),
                Outcome::Held => Some(Why::Closed),
                Outcome::Failed => Some(Why::Silent),
            };
            let status = match outcome {
                Outcome::Cancelled => return,
                Outcome::Level(reading, evidence) => {
                    record.fails = 0;
                    record.next_at = now + INTERVAL_MS;
                    // 沒有任何耳機的數值時保留上一次的
                    if reading.percent.is_some() {
                        record.queried = Some((reading, now, evidence));
                    }
                    "讀到電量"
                }
                Outcome::NoBattery => {
                    record.no_battery_at = Some(now);
                    record.reconnected = false;
                    record.next_at = 0;
                    "訊息流沒有送出電量"
                }
                Outcome::Held => {
                    record.held = true;
                    "其他程式正在使用，這次執行期間不再讀取"
                }
                Outcome::Failed => {
                    record.failed(now);
                    "無法連線或沒有可用的回答，稍後再試"
                }
            };
            if record.noted != Some(status) {
                record.noted = Some(status);
                let label = match way {
                    Way::FastPair => "Fast Pair 耳機",
                    Way::Vendor(_, vendor) => vendor.label(),
                };
                self.changes.push(format!("{label}：{status}"));
            }
        }
    }

    fn sighting(&self, device: &Headphones, now: u64) -> Option<Sighting> {
        let record = self.records.get(&device.address)?;
        let heard = record
            .heard
            .as_ref()
            .filter(|(_, at)| now.saturating_sub(*at) <= HEARD_MS)
            .map(|(reading, at)| (reading, *at, BatteryEvidence::Specified));
        let queried = record.queried.as_ref().map(|(r, at, e)| (r, *at, *e));
        // 兩種都有時採用較新的
        let (reading, at, evidence) = heard.into_iter().chain(queried).max_by_key(|x| x.1)?;
        let age = now.saturating_sub(at);
        Some(Sighting {
            source: Source::Earbuds,
            label: "Bluetooth",
            place: device.place,
            slot: 0,
            name: device.name.clone(),
            kind: device.kind,
            reading: reading.clone(),
            age_ms: (age > CURRENT_MS).then_some(age),
            wired: false,
            product: None,
            evidence,
        })
    }
}

/// 訊息流優先，因為不必送出任何東西；確定它沒有電量之後才用廠商的服務。
/// 開啟失敗時不改用另一種，下次仍從同一種開始。
fn choose(device: &Headphones, record: &Record, now: u64) -> Option<Way> {
    let vendor = recognise(device).filter(|(_, vendor)| {
        // 問過型號仍不知道的 Soundcore 不再詢問
        !matches!(vendor, Vendor::Soundcore(Model::Ask))
            || record
                .soundcore
                .is_none_or(|model| model.is_some_and(soundcore::is_listed))
    });
    let vendor = vendor.map(|(service, vendor)| Way::Vendor(service, vendor));
    if matches!(vendor, Some(Way::Vendor(_, Vendor::Speaker(_)))) {
        // 這些產品的步驟本來就從訊息流開始
        return vendor;
    }
    if device.has_fast_pair() && record.stream_may_have_battery(now) {
        return Some(Way::FastPair);
    }
    vendor
}

fn session(device: &Headphones, record: &mut Record, way: Way, radio: &mut dyn Radio) -> Outcome {
    let result = match way {
        Way::FastPair => listen(device, record, false, radio).map(|told| match told.reading {
            Some(reading) => Outcome::Level(reading, BatteryEvidence::Specified),
            None => Outcome::NoBattery,
        }),
        Way::Vendor(_, Vendor::Speaker(speaker)) => by_speaker(device, record, speaker, radio),
        Way::Vendor(service, vendor) => by_vendor(device, record, service, vendor, radio)
            .map(|reading| Outcome::Level(reading, BatteryEvidence::Independent)),
    };
    result.unwrap_or_else(|outcome| outcome)
}

/// 收聽訊息流，並記下目前的低功耗藍牙位址。
fn listen(
    device: &Headphones,
    record: &mut Record,
    enough: bool,
    radio: &mut dyn Radio,
) -> Result<fastpair::Told, Outcome> {
    let mut stream = radio.open(device.address, fastpair::STREAM, SESSION_MS)?;
    let deadline = stream.now_ms() + fastpair::WAIT_MS;
    let told = fastpair::listen(&mut Talk::new(&mut *stream, deadline), enough)?;
    if told.le_address.is_some() {
        record.le_address = told.le_address;
    }
    Ok(told)
}

fn by_vendor(
    device: &Headphones,
    record: &mut Record,
    service: u128,
    vendor: Vendor,
    radio: &mut dyn Radio,
) -> Result<Reading, Outcome> {
    let limit = match vendor {
        Vendor::Huawei { slow: true } => 5_500,
        Vendor::Huawei { slow: false } => 3_500,
        _ => SESSION_MS,
    };
    let deadline = radio.now_ms() + limit;
    let mut stream = radio.open(device.address, service, limit.min(SESSION_MS))?;
    let talk = &mut Talk::new(&mut *stream, deadline);
    Ok(match vendor {
        Vendor::Samsung(group) => samsung::listen(talk, group)?,
        Vendor::Nothing => nothing::read(talk)?,
        Vendor::Sony(shape) => sony::read(talk, shape)?,
        Vendor::Soundcore(Model::Known(model)) => soundcore::read(talk, model)?,
        Vendor::Soundcore(Model::Ask) => {
            let model = if let Some(known) = record.soundcore {
                known
            } else {
                // 一部裝置只問一次，沒有回答也一樣
                let answer = soundcore::ask_model(talk);
                record.soundcore = Some(answer.unwrap_or_default());
                answer?
            };
            soundcore::read(talk, model.ok_or(Outcome::Failed)?)?
        }
        Vendor::Huawei { slow } => huawei::read(talk, slow)?,
        Vendor::Moto => moto::read(talk)?,
        Vendor::Speaker(_) => return Err(Outcome::Failed),
    })
}

/// 先由訊息流證明低功耗藍牙那一側屬於這部裝置，再向它讀取。
fn by_speaker(
    device: &Headphones,
    record: &mut Record,
    speaker: Speaker,
    radio: &mut dyn Radio,
) -> Result<Outcome, Outcome> {
    let told = listen(device, record, true, radio)?;
    if let Some(reading) = told.reading {
        return Ok(Outcome::Level(reading, BatteryEvidence::Specified));
    }
    let expected = speaker.fast_pair_model();
    if expected.is_some() && told.model != expected {
        return Err(Outcome::Failed);
    }
    let address = told.le_address.ok_or(Outcome::Failed)?;
    let deadline = radio.now_ms() + speaker.limit_ms();
    let mut stream = radio.open_le(address, speaker.service(), SESSION_MS)?;
    let talk = &mut Talk::new(&mut *stream, deadline);
    let reading = speaker::read(talk, speaker, device.address)?;
    let evidence = match speaker {
        Speaker::Emberton => BatteryEvidence::Observed,
        _ => BatteryEvidence::Independent,
    };
    Ok(Outcome::Level(reading, evidence))
}

#[cfg(test)]
mod tests;
