//! 免管理員權限的無線裝置電量。
//!
//! 所有詢問都在一條自己的背景執行緒上進行：平常完全睡著，只有遙測每 60 秒要求一次時才醒來，
//! 因此沒有回應的裝置不會拖慢遙測或程式結束。協定、排程與合併在 `deskkit-battery`；
//! 這裡只有 Windows 的列舉、收發與藍牙接收。
//!
//! 沒有讀到就回傳空清單，不以示範或猜測的數值代替。

#![allow(unsafe_code)]

mod adverts;
mod bluetooth;
mod gatt;
mod hid;
mod names;
mod phone_link;
mod radio;
mod rfcomm;
mod serial;
mod system;
mod usb_battery;

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use deskkit_battery::buds::{Buds, Headphones};
use deskkit_battery::registry::{self, Unknown};
use deskkit_battery::{
    Engine, Policy, Reading, Receiver, ReceiverNote, Refusal, Sighting, Source, Unread, Why,
    airpods, merge,
};
use deskkit_common::{BatteryEvidence, WirelessDeviceBattery, WirelessDeviceKind};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::WaitForSingleObject;

use self::adverts::Air;
use self::bluetooth::BluetoothDevices;
use self::system::Apartment;
use crate::worker::SharedEventGuard;

/// 兩輪之間至少間隔這麼久（裝置插拔會連續觸發要求）。
const MIN_GAP: Duration = Duration::from_secs(5);
/// 收聽廣播的時間；Apple 耳機約每 1–2 秒送出一次。
const LISTEN_MS: u32 = 4_000;
/// 只為 Fast Pair 掃描時的最短間隔：廣播很少帶有電量，不值得每輪都掃描。
const FAST_PAIR_GAP: Duration = Duration::from_secs(110);

/// 關閉時釋放的核心控制代碼。
struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn new(handle: HANDLE) -> Option<Self> {
        (!handle.is_invalid()).then_some(Self(handle))
    }

    const fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: 控制代碼由這個物件獨自持有，只關閉一次。
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// 程式結束的訊號：讓所有等待立即返回。
struct Cancel(SharedEventGuard);

impl Cancel {
    fn new() -> Option<Self> {
        SharedEventGuard::create(true).map(Self)
    }

    const fn raw(&self) -> HANDLE {
        self.0.raw()
    }

    /// 等待訊號或時間到；回傳是否收到訊號。
    fn wait(&self, ms: u32) -> bool {
        // SAFETY: 事件在 `self` 存在期間有效。
        unsafe { WaitForSingleObject(self.raw(), ms) }.0 == 0
    }

    fn is_set(&self) -> bool {
        self.wait(0)
    }
}

/// 最近一輪的結果。
#[derive(Default)]
struct Published {
    /// 第一輪完成前為 `None`
    devices: Option<Vec<WirelessDeviceBattery>>,
    /// 每完成一輪加一
    round: u64,
}

struct Shared {
    cancel: Arc<Cancel>,
    try_unverified: AtomicBool,
    phone_link: AtomicBool,
    receiver: Mutex<Receiver>,
    published: Mutex<Published>,
}

struct Inner {
    shared: Arc<Shared>,
    /// 背景執行緒的門鈴與上次按下的時間；第一次要求時才建立執行緒
    bell: Mutex<Option<(SyncSender<()>, Instant)>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // 執行緒自行收尾：進行中的收發立即取消，不在這裡等待
        self.shared.cancel.0.signal();
    }
}

/// 這個程式最近一輪的結果，供「複製裝置報告」取用；不為此另外詢問裝置。
static LATEST: Mutex<Vec<WirelessDeviceBattery>> = Mutex::new(Vec::new());

/// 最近一輪讀到的裝置；還沒有完成任何一輪時為空清單。不詢問裝置，立即返回。
#[must_use]
pub fn last_wireless_batteries() -> Vec<WirelessDeviceBattery> {
    LATEST
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// 最近一輪沒有電量可顯示的裝置，供設定頁說明原因。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WirelessNotes {
    /// 認得、但現在沒有讀數的裝置
    pub unread: Vec<Unread>,
    /// 同廠牌、但不認得或沒有可用通道的裝置有幾部
    pub unknown: usize,
    /// 拒絕提供電量的裝置與它們的回答；只在使用者複製清單時列出
    pub refusals: Vec<Refusal>,
    /// 要使用者說明是不是 PMO 鍵盤的接收器；沒有插著時為 `None`
    pub receiver: Option<ReceiverNote>,
}

static NOTES: Mutex<WirelessNotes> = Mutex::new(WirelessNotes {
    unread: Vec::new(),
    unknown: 0,
    refusals: Vec::new(),
    receiver: None,
});

/// 最近一輪的 [`WirelessNotes`]；不詢問裝置，立即返回。不可寫進記錄或報告（可能含自訂名稱）。
#[must_use]
pub fn wireless_notes() -> WirelessNotes {
    NOTES.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// 列舉同廠牌、但不認得、沒有可用通道或拒絕提供電量的裝置，並讀取它們的產品名稱；不送出任何報告。
/// 另外回傳看到的同廠牌產品各一行（編號與通道數），用來分辨「沒偵測到」與「認不出來」。
/// 每個沒有回應的裝置最多等 0.3 秒，不要在畫面執行緒上呼叫。
#[must_use]
pub fn read_unknown_devices() -> (Vec<Unknown>, Vec<String>) {
    let mut hids = hid::HidList::with_names();
    hids.refresh(false);
    let unknown = registry::unknown_devices(&hids.interfaces(), &wireless_notes().refusals);
    (unknown, hids.found())
}

/// 無線裝置電量的採集器。複製品共用同一條背景執行緒與結果，最後一個釋放時停止。
#[derive(Clone)]
pub struct WirelessCollector {
    inner: Option<Arc<Inner>>,
}

impl WirelessCollector {
    /// 建立採集器；還不會詢問任何裝置。
    ///
    /// `policy` 決定是否詢問沒有公開資料佐證或標為未測試的裝置（預設不詢問）。
    #[must_use]
    pub fn new(policy: Policy) -> Self {
        let inner = Cancel::new().map(|cancel| {
            Arc::new(Inner {
                shared: Arc::new(Shared {
                    cancel: Arc::new(cancel),
                    try_unverified: AtomicBool::new(policy.try_unverified),
                    phone_link: AtomicBool::new(policy.phone_link),
                    receiver: Mutex::new(policy.receiver),
                    published: Mutex::default(),
                }),
                bell: Mutex::new(None),
            })
        });
        Self { inner }
    }

    /// 變更設定，從下一輪起生效。
    pub fn set_policy(&self, policy: Policy) {
        let Some(inner) = &self.inner else { return };
        let replace = |flag: &AtomicBool, on: bool| flag.swap(on, Ordering::AcqRel) != on;
        let mut receiver = inner
            .shared
            .receiver
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let changed = [
            std::mem::replace(&mut *receiver, policy.receiver) != policy.receiver,
            replace(&inner.shared.try_unverified, policy.try_unverified),
            replace(&inner.shared.phone_link, policy.phone_link),
        ];
        drop(receiver);
        if changed.contains(&true) {
            // 下一個要求立即開始新的一輪，不受最短間隔限制
            let mut bell = inner.bell.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((_, at)) = bell.as_mut() {
                *at = at.checked_sub(MIN_GAP).unwrap_or(*at);
            }
        }
    }

    /// 要求開始新的一輪；立即返回，正在進行或剛完成時略過。
    pub fn request(&self) {
        let Some(inner) = &self.inner else { return };
        let mut bell = inner.bell.lock().unwrap_or_else(PoisonError::into_inner);
        if bell.as_ref().is_some_and(|(_, at)| at.elapsed() < MIN_GAP) {
            return;
        }
        let sender = match bell.take() {
            Some((sender, _)) => Some(sender),
            None => spawn(&inner.shared),
        };
        if let Some(sender) = sender {
            // 門鈴已經響著時不必再按；執行緒意外結束時下次重新建立
            if !matches!(sender.try_send(()), Err(TrySendError::Disconnected(()))) {
                *bell = Some((sender, Instant::now()));
            }
        }
    }

    /// 比 `seen` 更新的結果與它的編號；沒有新結果時為 `None`。
    #[must_use]
    pub fn newer_than(&self, seen: u64) -> Option<(u64, Vec<WirelessDeviceBattery>)> {
        let shared = &self.inner.as_ref()?.shared;
        let published = shared
            .published
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if published.round <= seen {
            return None;
        }
        Some((published.round, published.devices.clone()?))
    }
}

/// 這筆讀數是不是來自「手機連結」；名稱常含本人姓名，不可寫進報告。
#[must_use]
pub fn is_from_phone_link(device: &WirelessDeviceBattery) -> bool {
    device.source() == phone_link::LABEL
}

impl Default for WirelessCollector {
    fn default() -> Self {
        Self::new(Policy::default())
    }
}

fn spawn(shared: &Arc<Shared>) -> Option<SyncSender<()>> {
    let (sender, receiver) = sync_channel(1);
    let shared = Arc::clone(shared);
    std::thread::Builder::new()
        .name("deskkit-wireless".to_string())
        .spawn(move || work(&shared, &receiver))
        .ok()
        .map(|_| sender)
}

fn work(shared: &Shared, bell: &mpsc::Receiver<()>) {
    let _apartment = Apartment::enter();
    let mut round = Round {
        clock: Instant::now(),
        hids: hid::HidList::default(),
        engine: Engine::new(),
        buds: Buds::new(),
        fast_pair_at: None,
    };
    while bell.recv().is_ok() {
        if shared.cancel.is_set() {
            break;
        }
        let policy = Policy {
            try_unverified: shared.try_unverified.load(Ordering::Acquire),
            phone_link: shared.phone_link.load(Ordering::Acquire),
            receiver: *shared
                .receiver
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        };
        let (devices, notes) = round.run(policy, &shared.cancel);
        if shared.cancel.is_set() {
            break;
        }
        *NOTES.lock().unwrap_or_else(PoisonError::into_inner) = notes;
        LATEST
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(&devices);
        let mut published = shared
            .published
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        published.devices = Some(devices);
        published.round += 1;
    }
}

/// 跨輪保留的狀態。
struct Round {
    clock: Instant,
    hids: hid::HidList,
    engine: Engine,
    buds: Buds,
    /// 上次收聽 Fast Pair 廣播的時間
    fast_pair_at: Option<Instant>,
}

impl Round {
    fn run(
        &mut self,
        policy: Policy,
        cancel: &Arc<Cancel>,
    ) -> (Vec<WirelessDeviceBattery>, WirelessNotes) {
        let bluetooth = bluetooth::bluetooth_devices();
        let mut seen = bluetooth_sightings(&bluetooth);
        seen.extend(system::xinput_batteries().into_iter().map(xinput_sighting));
        // 關閉時連檔案是否存在都不看
        if policy.phone_link {
            seen.extend(phone_link::phone());
        }
        if policy.try_unverified {
            seen.extend(usb_battery::headset());
        }

        // 序列埠裝置都屬於未實測的查詢：開關關閉時連列舉都不做
        self.hids.refresh(policy.try_unverified);
        let known: HashSet<_> = seen.iter().filter_map(|s| s.place).collect();
        let mut host = hid::HidHost {
            list: &self.hids,
            cancel,
            clock: self.clock,
        };
        let interfaces = self.hids.interfaces();
        let mut asked = self.engine.round(&interfaces, &known, policy, &mut host);
        for change in self.engine.take_changes() {
            tracing::info!("無線電量：{change}");
        }
        for sighting in &mut asked {
            if sighting.kind == WirelessDeviceKind::Other {
                sighting.kind = names::classify_device_kind(&sighting.name);
            }
        }
        seen.extend(asked);
        let mut unread = self.engine.unread();
        if !cancel.is_set() {
            let air = self.listen(&bluetooth, cancel);
            seen.extend(self.apple_sightings(&bluetooth, &air));
            let mut radio = radio::WindowsRadio {
                cancel,
                clock: self.clock,
            };
            let connected = &bluetooth.connected;
            seen.extend(
                self.buds
                    .round(connected, &air.fast_pair, policy, &mut radio),
            );
            for change in self.buds.take_changes() {
                tracing::info!("藍牙耳機電量：{change}");
            }
            let now = u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX);
            let has_level = |d: &Headphones| {
                d.place
                    .is_some_and(|at| seen.iter().any(|s| s.place == Some(at)))
            };
            unread.extend(self.buds.unread(connected, policy, now, has_level));
        }
        drop_shown_over_bluetooth(&mut unread, &seen);
        let devices = merge::combine(seen, unix_ms());
        unread.retain(|item| devices.iter().all(|dev| dev.name != item.name));
        let refusals = self.engine.refusals();
        let unknown = registry::unknown_devices(&interfaces, &refusals).len();
        let notes = WirelessNotes {
            unread,
            unknown,
            refusals,
            receiver: self.engine.receiver(),
        };
        (devices, notes)
    }

    /// 被動收聽廣播；沒有連接會送出電量的耳機時完全不掃描。
    fn listen(&mut self, bluetooth: &BluetoothDevices, cancel: &Cancel) -> Air {
        let apple = !bluetooth.apple.is_empty();
        let fast_pair = bluetooth.connected.iter().any(Headphones::has_fast_pair)
            && (apple
                || self
                    .fast_pair_at
                    .is_none_or(|at| at.elapsed() >= FAST_PAIR_GAP));
        if fast_pair {
            self.fast_pair_at = Some(Instant::now());
        }
        adverts::listen(self.clock, LISTEN_MS, apple, fast_pair, cancel)
    }

    fn apple_sightings(&self, bluetooth: &BluetoothDevices, air: &Air) -> Vec<Sighting> {
        let connected: Vec<u16> = bluetooth.apple.iter().map(|p| p.model).collect();
        let now = u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX);
        bluetooth
            .apple
            .iter()
            .filter_map(|product| {
                let mut reading = airpods::decide(product.model, &connected, &air.apple, now)?;
                Some(Sighting {
                    place: product.place,
                    name: reading.name.take()?,
                    evidence: BatteryEvidence::Independent,
                    ..sighting(
                        Source::AppleBroadcast,
                        "Bluetooth",
                        WirelessDeviceKind::Headset,
                        reading,
                    )
                })
            })
            .collect()
    }
}

/// 沒有識別、沒有名稱的讀數。
fn sighting(
    source: Source,
    label: &'static str,
    kind: WirelessDeviceKind,
    reading: Reading,
) -> Sighting {
    Sighting {
        source,
        label,
        place: None,
        slot: 0,
        name: String::new(),
        kind,
        reading,
        age_ms: None,
        wired: false,
        product: None,
        evidence: BatteryEvidence::Specified,
    }
}

/// Windows 已經提供同一款裝置的藍牙電量時，不再說接收器沒有電量。
fn drop_shown_over_bluetooth(unread: &mut Vec<Unread>, seen: &[Sighting]) {
    unread.retain(|item| {
        let Why::Unavailable(_) = item.why else {
            return true;
        };
        let own =
            |known: &&registry::NoLevel| item.name == format!("{} {}", known.brand, known.name);
        let known = registry::NO_LEVEL.iter().find(own);
        !known.is_some_and(|known| {
            seen.iter()
                .any(|s| s.source == Source::Bluetooth && known.is_named(&s.name))
        })
    });
}

fn bluetooth_sightings(devices: &BluetoothDevices) -> Vec<Sighting> {
    devices
        .batteries
        .iter()
        .map(|battery| {
            let name = names::clean_bluetooth_device_name(&battery.name);
            let kind = names::classify_device_kind(&name);
            let reading = Reading::percent(battery.percent);
            Sighting {
                place: battery.place,
                name,
                ..sighting(Source::Bluetooth, "Bluetooth", kind, reading)
            }
        })
        .collect()
}

fn xinput_sighting((slot, percent): (u8, u8)) -> Sighting {
    Sighting {
        slot,
        name: format!("Xbox 控制器 #{}", slot.saturating_add(1)),
        // 只有「空／低／中／滿」四個字詞，百分比是代表值
        ..sighting(
            Source::XInput,
            "XInput",
            WirelessDeviceKind::Gamepad,
            Reading::percent(percent).as_word(),
        )
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xinput_shows_a_word_instead_of_a_made_up_percentage() {
        let list = merge::combine(vec![xinput_sighting((1, 70))], 0);
        assert_eq!(list[0].name, "Xbox 控制器 #2");
        assert_eq!(list[0].level_text(), "中");
        assert_eq!(list[0].source(), "XInput");
    }

    /// 接收器插著時耳機改用藍牙連線：卡片顯示 Windows 提供的電量，「不提供電量」的說明消失；
    /// 斷線之後說明回來。
    #[test]
    fn the_receiver_hint_disappears_while_bluetooth_shows_the_level() {
        let hint = || {
            vec![Unread {
                name: "HECATE G5 Wireless".to_string(),
                why: Why::Unavailable("說明"),
            }]
        };
        let shown = |name: &str| {
            bluetooth_sightings(&BluetoothDevices {
                batteries: vec![bluetooth::BluetoothBattery {
                    place: Some([1; 16]),
                    name: name.to_string(),
                    percent: 80,
                }],
                ..BluetoothDevices::default()
            })
        };
        for (seen, left) in [
            (shown("HECATE G5无线版"), 0),
            (shown("WH-1000XM4"), 1),
            (Vec::new(), 1),
        ] {
            let mut unread = hint();
            drop_shown_over_bluetooth(&mut unread, &seen);
            assert_eq!(unread.len(), left);
        }
        let devices = merge::combine(shown("HECATE G5无线版"), 0);
        assert_eq!(devices[0].name, "HECATE G5无线版");
        assert_eq!(devices[0].level_text(), "80%");
    }

    #[test]
    fn an_idle_collector_has_no_result_and_starts_nothing() {
        let collector = WirelessCollector::default();
        assert!(collector.newer_than(0).is_none());
        let inner = collector.inner.as_ref().expect("採集器");
        assert!(inner.bell.lock().expect("門鈴").is_none());
    }

    /// 剛讀完一輪就打開開關：下一個要求不受最短間隔限制，馬上開始。
    #[test]
    fn turning_the_switch_on_is_not_held_back_by_the_minimum_gap() {
        let collector = WirelessCollector::default();
        let inner = collector.inner.as_ref().expect("採集器");
        let (sender, rings) = sync_channel(1);
        *inner.bell.lock().expect("門鈴") = Some((sender, Instant::now()));
        collector.request();
        assert!(rings.try_recv().is_err(), "剛讀過");
        collector.set_policy(Policy::default());
        collector.request();
        assert!(rings.try_recv().is_err(), "設定沒有改變");
        collector.set_policy(Policy {
            try_unverified: true,
            phone_link: false,
            receiver: Receiver::Off,
        });
        collector.request();
        assert!(rings.try_recv().is_ok());
        assert!(inner.shared.try_unverified.load(Ordering::Acquire));
        collector.request();
        assert!(rings.try_recv().is_err(), "只提前一次");
    }

    /// 在這台電腦上執行完整的一輪：沒有對照表中的裝置時不送出任何報告。
    /// 之後立刻釋放，確認不需要等待背景執行緒。
    #[test]
    fn a_round_on_this_computer_finishes_and_shuts_down_quickly() {
        let collector = WirelessCollector::default();
        let start = Instant::now();
        collector.request();
        assert!(start.elapsed() < Duration::from_millis(500), "要求不得等待");
        let mut result = None;
        while result.is_none() && start.elapsed() < Duration::from_secs(40) {
            std::thread::sleep(Duration::from_millis(50));
            result = collector.newer_than(0);
        }
        let (round, devices) = result.expect("第一輪沒有完成");
        println!("一輪 {:?}，{} 部裝置", start.elapsed(), devices.len());
        assert_eq!(round, 1);
        assert!(collector.newer_than(round).is_none());
        let stop = Instant::now();
        drop(collector);
        assert!(stop.elapsed() < Duration::from_millis(200));
    }
}
