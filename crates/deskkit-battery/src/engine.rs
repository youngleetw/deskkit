//! 每一輪決定問誰、多久再問、沒有回應時沿用什麼。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use deskkit_common::{BatteryEvidence, WirelessDeviceKind};

use crate::interface::{Bus, HidInterface, PlaceId};
use crate::link::{Link, LinkError, LinkResult};
use crate::note::{Notebook, Status, Unit, Unread, describe};
use crate::reading::{Reading, Sighting, SlotState, Source, State};
use crate::registry::{self, By, Entry, Protocol, Scene, Text};
use crate::standard;

/// 開啟裝置的方式。一律與其他程式共用，不獨占。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// 只收發 feature 報告，不要求讀寫權限（系統獨占的鍵鼠集合也能用）
    FeatureOnly,
    /// 只讀輸入報告，另以 feature 報告發問；不要求寫入權限
    ReadAndFeature,
    /// 只讀輸入報告，讀完就關閉
    Listen,
    /// 只讀輸入報告，兩輪之間保持開啟，由系統佇列保留裝置偶爾才送出的報告
    Standby,
    /// 送出查詢並讀取回覆
    Converse,
}

/// 使用者的選擇。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Policy {
    /// 「嘗試讀取未實測的裝置」：允許沒有公開資料佐證或標為未測試的查詢。預設關閉。
    pub try_unverified: bool,
    /// 讀取「手機連結」留在這台電腦上的檔案，取得手機名稱與電量。預設關閉，與上一項無關；
    /// 引擎本身不使用，由收發端處理。
    pub phone_link: bool,
}

/// 引擎需要的作業系統功能。
pub trait Host {
    /// 單調遞增的時間（毫秒）。
    fn now_ms(&self) -> u64;

    /// 程式是否正在結束。
    fn is_cancelled(&self) -> bool;

    /// 開啟同一部裝置的一個或多個集合（以本輪清單的索引表示）。
    fn open(&mut self, members: &[usize], access: Access, budget_ms: u64) -> Option<Box<dyn Link>>;

    /// 讀取一個集合的標準電量欄位；全部是 0 的空殼報告視為沒有讀到。
    fn standard_battery(&mut self, member: usize) -> Option<standard::Snapshot>;
}

/// 一輪的時間上限；沒問到的裝置下一輪優先。
const ROUND_BUDGET_MS: u64 = 20_000;
/// 剩下的時間不足以問完一部裝置時留到下一輪。
const MIN_BUDGET_MS: u64 = 500;
/// 排程的一輪約 60 秒；提早這麼多毫秒也算到期，免得時間差讓它多等一輪。
const SLACK_MS: u64 = 5_000;
const MINUTE_MS: u64 = 60_000;
/// 使用電池時的詢問間隔：查詢會短暫喚醒裝置。
const DISCHARGING_MS: u64 = 5 * MINUTE_MS;
/// 標準欄位連續讀取失敗這麼多次後，改為久久試一次：裝置可能只是睡著。
const STANDARD_SLOW_AFTER: u32 = 3;
/// 沒有回應的裝置最久隔這麼久再試一次；它可能只是關機或睡著，永遠不會因此停用。
const SILENT_MS: u64 = 30 * MINUTE_MS;
/// 醒著卻答錯或不回答這麼多次後停用，直到重新插拔。
const STRIKES: u32 = 3;
const NEVER: u64 = u64::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    place: Option<PlaceId>,
    vendor: u16,
    product: u16,
    /// 對照表的索引；標準欄位為 `None`
    entry: Option<usize>,
}

/// 接收器上一個位置最近的讀數。
struct Memory {
    reading: Reading,
    /// 讀到電量的時間
    at_ms: u64,
    /// 最近一次詢問仍讀到電量
    current: bool,
}

#[derive(Default)]
struct Track {
    slots: BTreeMap<u8, Memory>,
    /// 連續沒有讀到的次數
    misses: u32,
    /// 醒著卻答錯或不回答的次數；讀到電量就歸零
    strikes: u32,
    next_ms: u64,
    standby: Option<Box<dyn Link>>,
}

/// 一輪問答的整體結果。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Outcome {
    Silent,
    /// 收到的報告都不能採用
    Discarded,
    /// 醒著卻答錯或不回答
    Strike,
    Away,
    Muddled,
    Read {
        charging: bool,
    },
}

impl Track {
    fn is_due(&self, now: u64) -> bool {
        self.next_ms != NEVER && now.saturating_add(SLACK_MS) >= self.next_ms
    }

    /// 記下各位置的狀態；沒有讀到的位置沿用舊讀數並標為過時。
    fn absorb(&mut self, states: Vec<SlotState>, now: u64) -> Outcome {
        for memory in self.slots.values_mut() {
            memory.current = false;
        }
        let mut outcome = Outcome::Silent;
        for SlotState { slot, state } in states {
            let result = match state {
                State::Silent => Outcome::Silent,
                State::Discarded => Outcome::Discarded,
                State::Away => Outcome::Away,
                State::Muddled => Outcome::Muddled,
                State::Unfit | State::Mute => Outcome::Strike,
                State::Level(reading) => {
                    let charging = reading.charging == Some(true);
                    if reading.percent.is_some() {
                        let memory = Memory {
                            reading,
                            at_ms: now,
                            current: true,
                        };
                        self.slots.insert(slot, memory);
                    } else if let Some(memory) = self.slots.get_mut(&slot) {
                        // 充電中但電量未知：更新充電狀態，電量仍是舊的
                        memory.reading.charging = reading.charging;
                    }
                    Outcome::Read { charging }
                }
            };
            outcome = outcome.max(result);
        }
        outcome
    }

    /// 安排下一次詢問。
    ///
    /// 沒有回應代表可能睡著或關機，間隔逐次拉長到上限後一直保持，不會停用；
    /// 只有醒著卻答錯或不回答累計 [`STRIKES`] 次的裝置，才停用到重新插拔。
    fn schedule(&mut self, outcome: Outcome, passive: bool, now: u64) {
        if matches!(outcome, Outcome::Read { .. }) {
            self.misses = 0;
            self.strikes = 0;
        } else {
            self.misses = self.misses.saturating_add(1);
        }
        if outcome == Outcome::Strike {
            self.strikes = self.strikes.saturating_add(1);
            if self.strikes >= STRIKES {
                self.next_ms = NEVER;
                return;
            }
        }
        let doubled = |base: u64, most: u64| {
            let shift = self.misses.saturating_sub(1).min(6);
            (base << shift).min(most)
        };
        let wait = match outcome {
            _ if passive => MINUTE_MS,
            Outcome::Read { charging: true } => MINUTE_MS,
            Outcome::Read { charging: false } => DISCHARGING_MS,
            Outcome::Away => doubled(MINUTE_MS, 5 * MINUTE_MS),
            Outcome::Silent | Outcome::Discarded => doubled(MINUTE_MS, SILENT_MS),
            Outcome::Strike | Outcome::Muddled => doubled(10 * MINUTE_MS, 60 * MINUTE_MS),
        };
        self.next_ms = now.saturating_add(wait);
    }
}

/// 同一部實體裝置、同一個 VID/PID 的集合。
struct Job {
    key: Key,
    entry: &'static Entry,
    members: Vec<usize>,
}

/// 記住各裝置的讀數與下次詢問時間。
#[derive(Default)]
pub struct Engine {
    tracks: HashMap<Key, Track>,
    notes: Notebook,
}

impl Engine {
    /// 建立沒有任何記憶的引擎。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 取走上次之後的狀態改變，每部裝置一行，供寫入日誌；不含路徑、序號或自訂名稱。
    pub fn take_changes(&mut self) -> Vec<String> {
        self.notes.take()
    }

    /// 認得、但現在沒有任何讀數的裝置與原因，以上一輪為準。
    #[must_use]
    pub fn unread(&self) -> Vec<Unread> {
        let has_level = |(key, track): (&Key, &Track)| {
            (!track.slots.is_empty()).then_some((key.place, key.vendor, key.product))
        };
        let shown: HashSet<Unit> = self.tracks.iter().filter_map(has_level).collect();
        self.notes.unread(|unit| shown.contains(unit))
    }

    /// 執行一輪：詢問到期的裝置，回傳目前看得到的所有讀數。
    ///
    /// `system_known` 是作業系統已經提供藍牙電量的裝置，不再另外詢問。
    pub fn round(
        &mut self,
        interfaces: &[HidInterface],
        system_known: &HashSet<PlaceId>,
        policy: Policy,
        host: &mut dyn Host,
    ) -> Vec<Sighting> {
        let mut jobs = plan(interfaces, system_known, policy);
        let standard = plan_standard(interfaces, system_known, &jobs);
        let present: HashSet<Key> = jobs
            .iter()
            .map(|job| job.key)
            .chain(standard.iter().map(|(key, _)| *key))
            .collect();
        // 拔除的裝置連同長期開著的通道一起放掉
        self.tracks.retain(|key, _| present.contains(key));
        self.notes.keep(interfaces);
        note_unasked(&mut self.notes, &jobs, interfaces, system_known, policy);

        let start = host.now_ms();
        for (key, members) in &standard {
            if host.is_cancelled() {
                return Vec::new();
            }
            self.read_standard(*key, members, host);
        }
        jobs.sort_by_key(|job| self.tracks.get(&job.key).map_or(0, |t| t.next_ms));
        for job in &jobs {
            if host.is_cancelled() {
                return Vec::new();
            }
            let left = ROUND_BUDGET_MS.saturating_sub(host.now_ms().saturating_sub(start));
            if left < MIN_BUDGET_MS {
                break;
            }
            let track = self.tracks.entry(job.key).or_default();
            if track.is_due(host.now_ms()) {
                let status = ask_one(track, job, interfaces, policy, left, host);
                if let Some(status) = status {
                    let unit = (job.key.place, job.key.vendor, job.key.product);
                    self.notes.note(unit, job.entry, status);
                }
            }
        }

        let now = host.now_ms();
        let mut seen = Vec::new();
        for job in &jobs {
            if let Some(track) = self.tracks.get_mut(&job.key) {
                report(track, job, interfaces, now, &mut seen);
            }
        }
        for (key, members) in &standard {
            if let Some(track) = self.tracks.get(key) {
                seen.extend(report_standard(*key, track, members, interfaces));
            }
        }
        seen
    }

    fn read_standard(&mut self, key: Key, members: &[usize], host: &mut dyn Host) {
        let now = host.now_ms();
        let track = self.tracks.entry(key).or_default();
        if !track.is_due(now) {
            return;
        }
        let reading = members.iter().find_map(|m| {
            host.standard_battery(*m)
                .and_then(|s| standard::interpret(&s))
        });
        let state = State::or_silent(reading);
        let outcome = track.absorb(state.alone(), now);
        track.schedule(outcome, true, now);
        if track.misses >= STANDARD_SLOW_AFTER {
            track.next_ms = now.saturating_add(SILENT_MS);
        }
    }
}

/// 找出要詢問的裝置：每一項都必須恰好對上一組集合，而且沒有被查證程度擋下。
fn plan(interfaces: &[HidInterface], system_known: &HashSet<PlaceId>, policy: Policy) -> Vec<Job> {
    let mut groups: BTreeMap<Unit, Vec<(usize, &HidInterface)>> = BTreeMap::new();
    for (index, hid) in interfaces.iter().enumerate() {
        let from_system = hid.bus == Bus::Bluetooth
            && hid.place.is_some_and(|place| system_known.contains(&place));
        if !from_system {
            groups
                .entry((hid.place, hid.vendor, hid.product))
                .or_default()
                .push((index, hid));
        }
    }
    let mut jobs = Vec::new();
    for (index, entry) in registry::entries().iter().enumerate() {
        if entry.needs_opt_in() && !policy.try_unverified {
            continue;
        }
        for ((place, vendor, product), group) in &groups {
            if (*vendor, *product) != (entry.vendor, entry.product) {
                continue;
            }
            if let Some(members) = entry.locate(group) {
                jobs.push(Job {
                    key: Key {
                        place: *place,
                        vendor: *vendor,
                        product: *product,
                        entry: Some(index),
                    },
                    entry,
                    members,
                });
            }
        }
    }
    settle(jobs)
}

/// 同一個集合對上兩種產品時，比對過 USB 字串的優先；仍分不出來就都不問。
/// 規格要求預設關閉的產品，同時插著兩部也視為分不出來。
fn settle(jobs: Vec<Job>) -> Vec<Job> {
    let named = |job: &Job| job.entry.text != Text::Any;
    let blocked: Vec<bool> = jobs
        .iter()
        .enumerate()
        .map(|(i, job)| {
            jobs.iter().enumerate().any(|(j, other)| {
                let shared = job.members.iter().any(|m| other.members.contains(m));
                let twin = job.entry.held && job.key.entry == other.key.entry;
                i != j && (twin || (shared && (named(other) || !named(job))))
            })
        })
        .collect();
    let kept = jobs.into_iter().zip(blocked);
    kept.filter(|(_, blocked)| !blocked)
        .map(|(job, _)| job)
        .collect()
}

/// 有標準電量欄位、又沒有更好來源的裝置。
fn plan_standard(
    interfaces: &[HidInterface],
    system_known: &HashSet<PlaceId>,
    jobs: &[Job],
) -> Vec<(Key, Vec<usize>)> {
    let supplies: HashSet<_> = interfaces
        .iter()
        .filter(|hid| standard::is_power_supply(hid.usage_page))
        .map(|hid| (hid.place, hid.vendor, hid.product))
        .collect();
    let mut found: BTreeMap<Unit, Vec<usize>> = BTreeMap::new();
    for (index, hid) in interfaces.iter().enumerate() {
        let id = (hid.place, hid.vendor, hid.product);
        let covered = registry::must_not_be_asked(hid.vendor, hid.product)
            || supplies.contains(&id)
            || hid.place.is_some_and(|place| system_known.contains(&place))
            || jobs
                .iter()
                .any(|job| (job.key.place, job.key.vendor, job.key.product) == id);
        if !hid.battery.is_empty() && !covered {
            found.entry(id).or_default().push(index);
        }
    }
    found
        .into_iter()
        .map(|((place, vendor, product), members)| {
            let key = Key {
                place,
                vendor,
                product,
                entry: None,
            };
            (key, members)
        })
        .collect()
}

/// 認得的產品沒有詢問時說明原因。
fn note_unasked(
    notes: &mut Notebook,
    jobs: &[Job],
    interfaces: &[HidInterface],
    system_known: &HashSet<PlaceId>,
    policy: Policy,
) {
    let units: BTreeSet<Unit> = interfaces
        .iter()
        .filter(|hid| {
            let from_system = hid.place.is_some_and(|place| system_known.contains(&place));
            !from_system
        })
        .map(|hid| (hid.place, hid.vendor, hid.product))
        .collect();
    for unit in units {
        let asked = jobs
            .iter()
            .any(|job| (job.key.place, job.key.vendor, job.key.product) == unit);
        let listed: Vec<&Entry> = registry::entries()
            .iter()
            .filter(|entry| (entry.vendor, entry.product) == (unit.1, unit.2))
            // 共用識別碼的產品要靠名稱分辨：不能說它就是哪一款
            .filter(|entry| entry.text == Text::Any)
            .collect();
        let Some(first) = listed.first().filter(|_| !asked) else {
            continue;
        };
        let allowed = |entry: &&Entry| policy.try_unverified || !entry.needs_opt_in();
        let status = if listed.iter().any(allowed) {
            let own = interfaces
                .iter()
                .filter(|hid| (hid.place, hid.vendor, hid.product) == unit);
            Status::NoPlace(describe(own))
        } else {
            Status::NeedsSwitch
        };
        notes.note(unit, first, status);
    }
}

/// 詢問一部裝置；回傳這次的狀態，沒有新消息時為 `None`。
fn ask_one(
    track: &mut Track,
    job: &Job,
    interfaces: &[HidInterface],
    policy: Policy,
    left_ms: u64,
    host: &mut dyn Host,
) -> Option<Status> {
    let entry = job.entry;
    let access = entry.access(policy.try_unverified);
    let stays_open = entry.stays_open(policy.try_unverified);
    let budget = entry.budget_ms().min(left_ms);
    let kept = track.standby.take().filter(|_| stays_open).map(|mut link| {
        link.renew(budget);
        link
    });
    let fresh = kept.is_none();
    let last = track.slots.get(&0).and_then(|m| m.reading.percent);
    let result = match kept.or_else(|| host.open(&job.members, access, budget)) {
        Some(mut link) => {
            let result = converse(job, interfaces, policy, (fresh, last), link.as_mut());
            if stays_open && result != Err(LinkError::Failed) {
                track.standby = Some(link);
            }
            result
        }
        None => Err(LinkError::Failed),
    };
    if result == Err(LinkError::Cancelled) {
        return None;
    }
    let failed = result.is_err();
    let now = host.now_ms();
    let states = result.unwrap_or_default();
    let reading = states.iter().find_map(|s| match &s.state {
        State::Level(reading) => Some((reading.percent, reading.charging)),
        _ => None,
    });
    // 保持開啟的通道沒有新報告，代表電量沒有改變，不是裝置沒有回應
    let nothing_new = stays_open
        && entry.quiet_means_unchanged()
        && track.standby.is_some()
        && states.iter().all(|s| s.state == State::Silent);
    let outcome = if nothing_new {
        Outcome::Silent
    } else {
        track.absorb(states, now)
    };
    // 等事件的裝置有讀數之後只聽不問，可以每分鐘看一次
    let only_listens = entry.is_passive() || (stays_open && !track.slots.is_empty());
    track.schedule(outcome, only_listens, now);
    let rest = u64::from(entry.rest_mins) * MINUTE_MS;
    track.next_ms = track.next_ms.max(now.saturating_add(rest));
    if nothing_new {
        return None;
    }
    Some(match outcome {
        _ if failed => Status::Closed,
        _ if track.next_ms == NEVER => Status::Stopped,
        Outcome::Silent => Status::Silent,
        Outcome::Discarded => Status::Discarded,
        Outcome::Strike => Status::Wrong,
        Outcome::Away => Status::Away,
        Outcome::Muddled => Status::Muddled,
        Outcome::Read { .. } => {
            let (percent, charging) = reading.unwrap_or_default();
            Status::Read { percent, charging }
        }
    })
}

fn converse(
    job: &Job,
    interfaces: &[HidInterface],
    policy: Policy,
    (fresh, last): (bool, Option<u8>),
    link: &mut dyn Link,
) -> LinkResult<Vec<SlotState>> {
    let first = job.members.first().and_then(|m| interfaces.get(*m));
    let scene = Scene {
        entry: job.entry,
        bus: first.map_or(Bus::Usb, |hid| hid.bus),
        output_ids: first.map_or(&[], |hid| &hid.output_ids),
        feature_ids: first.map_or(&[], |hid| &hid.feature_ids),
        fresh,
        last,
        try_unverified: policy.try_unverified,
    };
    job.entry.read(link, &scene)
}

/// 對照表的名稱；型號不明的產品加上它自己的產品字串。
fn default_name(job: &Job, interfaces: &[HidInterface]) -> String {
    let own = || {
        let mut members = job.members.iter().filter_map(|m| interfaces.get(*m));
        members.find_map(|hid| hid.product_text.as_deref())
    };
    let name = match job.entry.name {
        "" => own().unwrap_or("無線裝置"),
        name => name,
    };
    format!("{} {}", job.entry.brand, name.trim())
        .trim()
        .to_string()
}

fn report(
    track: &mut Track,
    job: &Job,
    interfaces: &[HidInterface],
    now: u64,
    seen: &mut Vec<Sighting>,
) {
    let entry = job.entry;
    // 充電線接上後接收器不再送出電量：最後的讀數留著，並標為充電中
    let plugged = entry.plug.is_some_and(|cable| {
        let same = |hid: &HidInterface| (hid.vendor, hid.product) == (entry.vendor, cable);
        interfaces.iter().any(same)
    });
    track
        .slots
        .retain(|_, memory| plugged || now.saturating_sub(memory.at_ms) <= entry.keep_ms());
    let bus = job.members.first().map_or(Bus::Usb, |m| interfaces[*m].bus);
    let wired = entry.by == By::Cable;
    for (slot, memory) in &track.slots {
        let mut reading = memory.reading.clone();
        if (wired && !entry.asks_power) || plugged {
            reading.charging = Some(true);
        }
        // 接收器項目的名稱只是代稱，不能用來判斷是不是同一部裝置
        let is_receiver = matches!(
            entry.protocol,
            Protocol::Hidpp(crate::hidpp::Role::Receiver { .. })
        );
        seen.push(Sighting {
            source: Source::Vendor,
            label: match (bus, wired, entry.protocol) {
                (Bus::Bluetooth, _, _) => "Bluetooth",
                (_, true, _) => "USB",
                (_, _, Protocol::Hidpp(_)) => "HID++",
                _ => "Vendor HID",
            },
            place: job.key.place,
            slot: *slot,
            name: reading
                .name
                .clone()
                .unwrap_or_else(|| default_name(job, interfaces)),
            kind: reading.kind.unwrap_or(entry.kind),
            age_ms: (!memory.current).then(|| now.saturating_sub(memory.at_ms)),
            wired,
            product: (!is_receiver).then_some((entry.brand, entry.name)),
            evidence: entry.evidence,
            reading,
        });
    }
}

fn report_standard(
    key: Key,
    track: &Track,
    members: &[usize],
    interfaces: &[HidInterface],
) -> Option<Sighting> {
    let memory = track.slots.get(&0).filter(|memory| memory.current)?;
    let hid = members.first().and_then(|m| interfaces.get(*m))?;
    let pen = hid.usage_page == 0x0D;
    let fallback = if pen { "觸控筆" } else { "HID 無線裝置" };
    let name = hid
        .product_text
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(fallback);
    Some(Sighting {
        source: Source::StandardHid,
        label: if hid.bus == Bus::Bluetooth {
            "Bluetooth"
        } else {
            "HID"
        },
        place: key.place,
        slot: 0,
        name: name.to_string(),
        kind: WirelessDeviceKind::Other,
        reading: memory.reading.clone(),
        age_ms: None,
        wired: false,
        product: None,
        evidence: BatteryEvidence::Specified,
    })
}

#[cfg(test)]
#[path = "whole_table.rs"]
mod whole_table;

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::note::Why;
    use crate::testing::interface;

    /// 記錄所有動作的假主機；`replies` 為每次開啟後依序收到的報告。
    #[derive(Default)]
    struct Fake {
        clock: Rc<RefCell<u64>>,
        opened: Vec<(Vec<usize>, Access)>,
        sent: Rc<RefCell<Vec<Vec<u8>>>>,
        replies: Rc<RefCell<Vec<Vec<u8>>>>,
        fields: Option<standard::Snapshot>,
        standard_reads: u32,
        cancelled: bool,
    }

    struct FakeLink {
        clock: Rc<RefCell<u64>>,
        sent: Rc<RefCell<Vec<Vec<u8>>>>,
        replies: Rc<RefCell<Vec<Vec<u8>>>>,
        passive: bool,
        asked: bool,
    }

    impl Link for FakeLink {
        fn now_ms(&self) -> u64 {
            *self.clock.borrow()
        }
        fn renew(&mut self, _budget_ms: u64) {}
        fn pause(&mut self, ms: u64) -> LinkResult<()> {
            *self.clock.borrow_mut() += ms;
            Ok(())
        }
        fn send(&mut self, report: &[u8]) -> LinkResult<()> {
            assert!(!self.passive, "被動裝置不得送出");
            self.asked = true;
            self.sent.borrow_mut().push(report.to_vec());
            Ok(())
        }
        fn send_control(&mut self, report: &[u8]) -> LinkResult<()> {
            self.send(report)
        }
        fn receive(&mut self, wait_ms: u64) -> LinkResult<Option<Vec<u8>>> {
            if (self.asked || self.passive) && !self.replies.borrow().is_empty() {
                return Ok(Some(self.replies.borrow_mut().remove(0)));
            }
            *self.clock.borrow_mut() += wait_ms;
            Ok(None)
        }
        fn set_feature(&mut self, report: &[u8]) -> LinkResult<()> {
            self.send(report)
        }
        fn get_feature(&mut self, _id: u8) -> LinkResult<Vec<u8>> {
            Err(LinkError::Failed)
        }
        fn get_input(&mut self, _id: u8) -> LinkResult<Vec<u8>> {
            Err(LinkError::Failed)
        }
    }

    impl Host for Fake {
        fn now_ms(&self) -> u64 {
            *self.clock.borrow()
        }
        fn is_cancelled(&self) -> bool {
            self.cancelled
        }
        fn open(
            &mut self,
            members: &[usize],
            access: Access,
            _budget_ms: u64,
        ) -> Option<Box<dyn Link>> {
            self.opened.push((members.to_vec(), access));
            Some(Box::new(FakeLink {
                clock: Rc::clone(&self.clock),
                sent: Rc::clone(&self.sent),
                replies: Rc::clone(&self.replies),
                passive: matches!(access, Access::Listen | Access::Standby),
                asked: false,
            }))
        }
        fn standard_battery(&mut self, _member: usize) -> Option<standard::Snapshot> {
            self.standard_reads += 1;
            self.fields.clone()
        }
    }

    impl Fake {
        fn reply(&self, report: &[u8]) {
            self.replies.borrow_mut().push(report.to_vec());
        }
        fn advance(&self, ms: u64) {
            *self.clock.borrow_mut() += ms;
        }
    }

    /// `SteelSeries` Aerox 5（無線），規格與查詢都很簡單。
    fn aerox() -> HidInterface {
        HidInterface {
            number: Some(3),
            input_ids: vec![0],
            output_ids: vec![0],
            input_len: 65,
            output_len: 65,
            place: Some([1; 16]),
            ..interface(0x1038, 0x1852, 0xFFC0, 1)
        }
    }

    fn round(engine: &mut Engine, hids: &[HidInterface], host: &mut Fake) -> Vec<Sighting> {
        engine.round(hids, &HashSet::new(), Policy::default(), host)
    }

    #[test]
    fn one_line_is_written_per_state_change() {
        let vt9 = HidInterface {
            input_ids: vec![0xBB],
            input_len: 7,
            place: Some([7; 16]),
            product_text: Some("SN-12345".to_string()),
            ..interface(0x24AE, 0x185A, 0xFF00, 0x02)
        };
        let mut engine = Engine::new();
        let mut host = Fake::default();
        let hids = [vt9.clone()];
        let mut lines = Vec::new();
        for heard in [
            &[][..],
            &[],
            &[0xBB, 0xB0, 0x42, 0x20, 3, 1, 0x4A],
            // 百分比改變不算新的狀態，開始充電才算
            &[0xBB, 0xB0, 0x42, 0x20, 3, 1, 0x49],
            &[0xBB, 0xB0, 0x42, 0x20, 3, 2, 0x49],
            &[0xBB, 0xB0, 0x42, 0x20, 3, 2, 0x7F],
            &[0xBB, 0xB0, 0x42, 0x20, 3, 0, 0x49],
            &[],
        ] {
            if !heard.is_empty() {
                host.reply(heard);
            }
            round(&mut engine, &hids, &mut host);
            lines.push(engine.take_changes().concat());
            host.advance(MINUTE_MS);
        }
        let expected = [
            "沒有回應或沒有收到報告",
            "",
            "讀到電量 74%，使用電池",
            "",
            "讀到電量 73%，充電中",
            "電量未知，充電中",
            "收到報告，但內容不能採用",
            "沒有回應或沒有收到報告",
        ];
        for (line, expected) in lines.iter().zip(expected) {
            if expected.is_empty() {
                assert_eq!(line, "");
            } else {
                assert!(
                    line.starts_with(&format!("雷柏 VT9 Pro：{expected}")),
                    "{line}"
                );
            }
        }
        // 只開啟過唯讀、保持開啟的通道，什麼都沒有送出
        assert_eq!(host.opened, [(vec![0], Access::Standby)]);
        assert_eq!(host.sent.borrow().len(), 0);

        let mut other = vt9.clone();
        other.input_len = 10;
        let mut cable = vt9;
        cable.product = 0x418A;
        let mut engine = Engine::new();
        engine.round(
            &[other, cable],
            &HashSet::new(),
            Policy::default(),
            &mut host,
        );
        let lines = engine.take_changes();
        assert!(lines.iter().any(|l| l.contains("FF00:0002 輸入 10 輸出 0")));
        assert!(lines.iter().any(|l| l.contains("嘗試讀取未實測的裝置")));
        assert!(!lines.concat().contains("12345"));
        assert_eq!(host.opened.len(), 1);
    }

    /// 找不到集合時也不會改走系統的標準電量欄位。
    #[test]
    fn a_silent_series_is_never_asked_through_the_standard_fields() {
        let battery = vec![standard::Field {
            kind: standard::ReportKind::Feature,
            report: 5,
            page: 0x06,
            usage: 0x20,
            min: 0,
            max: 100,
        }];
        let mut host = Fake::default();
        for (product, reads) in [
            (0x185A, 0),
            (0x1200, 0),
            (0x1231, 0),
            (0x1601, 0),
            (0xFFFE, 1),
        ] {
            let hid = HidInterface {
                battery: battery.clone(),
                ..interface(0x24AE, product, 0x0C, 1)
            };
            host.standard_reads = 0;
            round(&mut Engine::new(), &[hid], &mut host);
            assert_eq!(host.standard_reads, reads, "{product:04X}");
        }
        assert_eq!(host.opened.len(), 0);
    }

    #[test]
    fn a_product_with_a_rest_period_waits_that_long() {
        let hid = HidInterface {
            input_ids: vec![4],
            output_ids: vec![4],
            input_len: 64,
            output_len: 64,
            ..interface(0x24AE, 0x407B, 0xFF1C, 0x92)
        };
        let mut engine = Engine::new();
        let mut host = Fake::default();
        let policy = Policy {
            try_unverified: true,
            phone_link: false,
        };
        for opened in [1, 1, 2] {
            engine.round(
                std::slice::from_ref(&hid),
                &HashSet::new(),
                policy,
                &mut host,
            );
            assert_eq!(host.opened.len(), opened);
            host.advance(5 * MINUTE_MS);
        }
    }

    #[test]
    fn unknown_and_mismatching_devices_are_never_opened() {
        let mut unknown = aerox();
        unknown.product = 0x9999;
        let mut elsewhere = aerox();
        elsewhere.number = Some(1);
        let mut undeclared = aerox();
        undeclared.output_ids = vec![7];
        for hids in [
            vec![unknown],
            vec![elsewhere],
            vec![undeclared],
            // 兩個都相符：分不出來就不問
            vec![aerox(), aerox()],
        ] {
            let mut host = Fake::default();
            assert_eq!(round(&mut Engine::new(), &hids, &mut host).len(), 0);
            assert_eq!(host.opened.len(), 0, "{hids:?}");
        }
    }

    #[test]
    fn every_unverified_entry_stays_closed_by_default() {
        for entry in registry::entries() {
            let active = !entry.is_passive();
            let weak = entry.untested || entry.evidence == BatteryEvidence::Observed;
            assert_eq!(entry.needs_opt_in(), entry.held || (active && weak));
        }
        // DAREU A3 只有單一來源
        let mut hid = HidInterface {
            number: Some(3),
            input_ids: vec![2],
            output_ids: vec![2],
            input_len: 64,
            output_len: 64,
            product_text: Some("DAREU-A3".to_string()),
            ..interface(0x260D, 0x2038, 0x008C, 1)
        };
        let mut host = Fake::default();
        round(&mut Engine::new(), std::slice::from_ref(&hid), &mut host);
        assert_eq!(host.opened.len(), 0);
        let policy = Policy {
            try_unverified: true,
            phone_link: false,
        };
        let known = HashSet::new();
        Engine::new().round(std::slice::from_ref(&hid), &known, policy, &mut host);
        assert_eq!(host.opened.len(), 1);
        hid.product_text = None;
        Engine::new().round(&[hid], &known, policy, &mut host);
        assert_eq!(host.opened.len(), 1, "讀不到產品字串就不問");
    }

    #[test]
    fn readings_age_when_the_mouse_falls_asleep_and_expire() {
        let (mut engine, mut host) = (Engine::new(), Fake::default());
        let hids = [aerox()];
        host.reply(&[0x00, 0xD2, 0x11]);
        let seen = round(&mut engine, &hids, &mut host);
        assert_eq!(seen[0].reading.percent, Some(80));
        assert_eq!(seen[0].age_ms, None);
        assert_eq!(seen[0].name, "SteelSeries Aerox 5 Wireless");

        // 五分鐘內不再打擾
        host.advance(MINUTE_MS);
        assert_eq!(round(&mut engine, &hids, &mut host)[0].age_ms, None);
        assert_eq!(host.opened.len(), 1);

        host.advance(4 * MINUTE_MS);
        let seen = round(&mut engine, &hids, &mut host);
        assert_eq!(host.opened.len(), 2);
        assert_eq!(seen[0].reading.percent, Some(80), "沿用舊讀數，不顯示 0%");
        assert!(seen[0].age_ms.is_some_and(|age| age >= 5 * MINUTE_MS));

        host.advance(30 * MINUTE_MS);
        assert_eq!(round(&mut engine, &hids, &mut host).len(), 0);
    }

    #[test]
    fn silent_devices_are_asked_less_and_less_often() {
        let (mut engine, mut host) = (Engine::new(), Fake::default());
        let hids = [aerox()];
        for _ in 0..60 {
            round(&mut engine, &hids, &mut host);
            host.advance(MINUTE_MS);
        }
        assert!(host.opened.len() <= 8, "{} 次", host.opened.len());
        // 重新插拔後立即重新詢問
        let before = host.opened.len();
        round(&mut engine, &[], &mut host);
        round(&mut engine, &hids, &mut host);
        assert_eq!(host.opened.len(), before + 1);
    }

    #[test]
    fn devices_known_to_the_system_are_left_alone() {
        let mouse = HidInterface {
            input_ids: vec![0x11],
            output_ids: vec![0x11],
            bus: Bus::Bluetooth,
            place: Some([7; 16]),
            ..interface(0x046D, 0xB034, 0xFF43, 0x0202)
        };
        let mut host = Fake::default();
        let known = HashSet::from([[7; 16]]);
        let hids = [mouse];
        Engine::new().round(&hids, &known, Policy::default(), &mut host);
        assert_eq!(host.opened.len(), 0);
        round(&mut Engine::new(), &hids, &mut host);
        assert_eq!(host.opened.len(), 1);
    }

    #[test]
    fn standby_devices_keep_their_channel_and_value() {
        let pulse = HidInterface {
            number: Some(3),
            input_ids: vec![0xB0],
            input_len: 8,
            place: Some([3; 16]),
            ..interface(0x054C, 0x0D5E, 0xFF01, 0x20)
        };
        let (mut engine, mut host) = (Engine::new(), Fake::default());
        let hids = [pulse];
        assert_eq!(round(&mut engine, &hids, &mut host).len(), 0);
        host.advance(MINUTE_MS);
        host.reply(&[0xB0, 0, 0, 60, 8, 0, 0, 0]);
        assert_eq!(round(&mut engine, &hids, &mut host).len(), 1);
        host.advance(MINUTE_MS);
        let seen = round(&mut engine, &hids, &mut host);
        assert_eq!((seen[0].reading.percent, seen[0].age_ms), (Some(60), None));
        assert_eq!(host.opened, [(vec![0], Access::Standby)]);
        assert_eq!(host.sent.borrow().len(), 0);
    }

    #[test]
    fn standard_fields_slow_down_after_three_failures() {
        let field = standard::Field {
            kind: standard::ReportKind::Feature,
            report: 5,
            page: 0x06,
            usage: 0x20,
            min: 0,
            max: 100,
        };
        let hid = HidInterface {
            battery: vec![field],
            place: Some([4; 16]),
            product_text: Some("Pen Display".to_string()),
            ..interface(0x1234, 0x5678, 0x000C, 1)
        };
        let (mut engine, mut host) = (Engine::new(), Fake::default());
        let hids = [hid.clone()];
        for _ in 0..10 {
            round(&mut engine, &hids, &mut host);
            host.advance(MINUTE_MS);
        }
        assert_eq!(host.standard_reads, 3);
        // 裝置可能只是睡著：之後久久再試一次
        for _ in 0..60 {
            round(&mut engine, &hids, &mut host);
            host.advance(MINUTE_MS);
        }
        assert_eq!(host.standard_reads, 5);
        assert_eq!(host.opened.len(), 0);

        host.fields = Some(standard::Snapshot {
            values: vec![(field, 75)],
            ..standard::Snapshot::default()
        });
        let seen = round(&mut Engine::new(), &hids, &mut host);
        assert_eq!(seen[0].reading.percent, Some(75));
        assert_eq!(seen[0].name, "Pen Display");

        // 不斷電系統不是週邊裝置
        let ups = HidInterface {
            usage_page: 0x84,
            usage: 4,
            ..hid
        };
        assert_eq!(round(&mut Engine::new(), &[ups], &mut host).len(), 0);
    }

    #[test]
    fn a_round_never_exceeds_its_budget() {
        let hids: Vec<HidInterface> = (0..40)
            .map(|i| HidInterface {
                place: Some([i; 16]),
                ..aerox()
            })
            .collect();
        let (mut engine, mut host) = (Engine::new(), Fake::default());
        round(&mut engine, &hids, &mut host);
        assert!(host.now_ms() <= ROUND_BUDGET_MS + 1_000);
        // 沒問到的下一輪優先
        let first: HashSet<_> = std::mem::take(&mut host.opened)
            .into_iter()
            .map(|o| o.0)
            .collect();
        round(&mut engine, &hids, &mut host);
        assert!(host.opened.iter().take(7).all(|o| !first.contains(&o.0)));
    }

    #[test]
    fn shutting_down_asks_nobody() {
        let mut host = Fake {
            cancelled: true,
            ..Fake::default()
        };
        assert_eq!(round(&mut Engine::new(), &[aerox()], &mut host).len(), 0);
        assert_eq!(host.opened.len(), 0);
    }

    /// 裝置宣告自己醒著卻不回答：VGN F1 V2 SE 先答連線、不答電量。
    fn f1_se() -> HidInterface {
        HidInterface {
            number: Some(2),
            input_ids: vec![0],
            output_ids: vec![0],
            input_len: 65,
            output_len: 65,
            place: Some([9; 16]),
            ..interface(0x391D, 0x1A16, 0xFF01, 0x10)
        }
    }

    /// 停用規則：睡著或關機永遠會再試，只有醒著卻三次答錯或不答才停用到重新插拔。
    #[test]
    fn only_awake_devices_that_do_not_answer_are_given_up() {
        let policy = Policy {
            try_unverified: true,
            phone_link: false,
        };
        let known = HashSet::new();
        // 一整天沒有回應：間隔拉長到 30 分鐘，但一直再試；醒來後照常讀到
        let hids = [aerox()];
        let (mut engine, mut host) = (Engine::new(), Fake::default());
        for _ in 0..24 * 60 {
            engine.round(&hids, &known, policy, &mut host);
            host.advance(MINUTE_MS);
        }
        let tries = host.opened.len();
        assert!((45..=60).contains(&tries), "{tries} 次");
        host.reply(&[0x00, 0xD2, 0x11]);
        host.advance(30 * MINUTE_MS);
        let seen = engine.round(&hids, &known, policy, &mut host);
        assert_eq!(seen[0].reading.percent, Some(80));

        let hids = [f1_se()];
        let answer = |what: u8, value: u8| {
            let mut r = vec![0; 65];
            (r[1], r[2], r[9]) = (0xAA, what, value);
            r
        };
        // 三次說自己醒著卻不回答電量：停用
        let (mut engine, mut host) = (Engine::new(), Fake::default());
        for _ in 0..24 * 60 {
            host.replies.borrow_mut().clear();
            host.reply(&answer(0xED, 2));
            engine.round(&hids, &known, policy, &mut host);
            host.advance(MINUTE_MS);
        }
        assert_eq!(host.opened.len(), 3);
        // 重新插拔後重新開始
        engine.round(&[], &known, policy, &mut host);
        engine.round(&hids, &known, policy, &mut host);
        assert_eq!(host.opened.len(), 4);
    }

    #[test]
    fn two_products_on_one_collection_are_not_guessed() {
        // 1D57:FA60 的接收器：讀到 GM3323D 的字串時採用該產品的刻度
        let receiver = |text: Option<&str>| HidInterface {
            input_ids: vec![3],
            input_len: 5,
            product_text: text.map(str::to_string),
            place: Some([5; 16]),
            ..interface(0x1D57, 0xFA60, 0x000A, 0)
        };
        for (text, expected) in [(None, "無線滑鼠"), (Some("GM3323D"), "GM3323D")] {
            let hids = [receiver(text)];
            let jobs = plan(&hids, &HashSet::new(), Policy::default());
            assert_eq!(jobs.len(), 1);
            assert_eq!(jobs[0].entry.name, expected);
        }
        // 傳輸方式不同的兩種產品都符合：都不問
        let either = HidInterface {
            input_ids: vec![8, 9],
            output_ids: vec![8],
            feature_ids: vec![8],
            input_len: 17,
            output_len: 17,
            feature_len: 17,
            place: Some([6; 16]),
            ..interface(0x25A7, 0xFA7C, 0xFF02, 2)
        };
        let all = Policy {
            try_unverified: true,
            phone_link: false,
        };
        assert_eq!(
            plan(std::slice::from_ref(&either), &HashSet::new(), all).len(),
            0
        );
        let usual = HidInterface {
            feature_ids: Vec::new(),
            feature_len: 0,
            ..either
        };
        assert_eq!(plan(&[usual], &HashSet::new(), all)[0].entry.name, "");
    }

    #[test]
    fn held_products_need_the_switch_and_must_be_alone() {
        let zen = |place| HidInterface {
            input_ids: vec![0],
            output_ids: vec![0],
            input_len: 33,
            output_len: 33,
            place: Some([place; 16]),
            ..interface(0x36B0, 0x3025, 0xFF60, 0x61)
        };
        let known = HashSet::new();
        let on = Policy {
            try_unverified: true,
            phone_link: false,
        };
        assert_eq!(plan(&[zen(1)], &known, Policy::default()).len(), 0);
        assert_eq!(plan(&[zen(1)], &known, on).len(), 1);
        assert_eq!(plan(&[zen(1), zen(2)], &known, on).len(), 0);
    }

    /// 使用者電腦上的兩部裝置，以 Windows 列出的介面組成；報告長度不在那份清單裡。
    fn collections(
        (vendor, product): (u16, u16),
        text: &str,
        list: &[(u8, u8, u16, u16)],
    ) -> Vec<HidInterface> {
        let make = |(number, collection, page, usage): &(u8, u8, u16, u16)| HidInterface {
            number: Some(*number),
            collection: (*collection > 0).then_some(*collection),
            product_text: Some(text.to_string()),
            place: Some([product.to_le_bytes()[0]; 16]),
            ..interface(vendor, product, *page, *usage)
        };
        list.iter().map(make).collect()
    }

    fn hecate_g5() -> Vec<HidInterface> {
        let list = [(3, 1, 0x000C, 1), (3, 2, 0xFF02, 2), (3, 3, 0x000C, 1)];
        let mut hids = collections((0x35BB, 0xA008), "HECATE G5无线版", &list);
        (hids[1].input_ids, hids[1].output_ids) = (vec![0xD0], vec![0xD0]);
        (hids[1].input_len, hids[1].output_len) = (64, 64);
        hids
    }

    fn aurora80(len: u16) -> Vec<HidInterface> {
        let list = [
            (0, 0, 0x0001, 6),
            (1, 0, 0xFF60, 0x61),
            (2, 1, 0x0001, 2),
            (2, 2, 0x0001, 0x80),
            (2, 3, 0x000C, 1),
            (2, 4, 0x0001, 6),
        ];
        let mut hids = collections((0x36B0, 0x3004), "Aurora80 RGB", &list);
        (hids[1].input_ids, hids[1].output_ids) = (vec![0], vec![0]);
        (hids[1].input_len, hids[1].output_len) = (len, len);
        hids
    }

    /// 開關關閉：不開啟任何東西，但說得出是哪一款與原因。打開之後同一刻就詢問，不必等下一次。
    #[test]
    fn recognised_devices_are_listed_until_the_switch_reads_them() {
        let known = HashSet::new();
        let on = Policy {
            try_unverified: true,
            phone_link: false,
        };
        let mut pmo_reply = vec![0, 0xAA, 0x30, 0, 0, 0, 0, 0, 0x55, 0x25, 1];
        pmo_reply.resize(33, 0);
        let mut hecate_reply = vec![0xD0, 0x35, 0xBB, 4, 0, 1, 70, 0];
        hecate_reply.resize(64, 0);
        for (hids, name, reply, percent) in [
            (hecate_g5(), "HECATE G5 Wireless", hecate_reply, 70),
            (aurora80(33), "PMO Aurora80", pmo_reply, 37),
        ] {
            let mut engine = Engine::new();
            let mut host = Fake::default();
            let waiting = |why| {
                let name = name.to_string();
                vec![Unread { name, why }]
            };
            assert_eq!(round(&mut engine, &hids, &mut host).len(), 0);
            assert_eq!(host.opened.len(), 0, "{name}");
            assert_eq!(engine.unread(), waiting(Why::NeedsSwitch));

            // 關機：說沒有回應，不再說要開啟開關
            engine.round(&hids, &known, on, &mut host);
            assert_eq!(host.opened.len(), 1, "{name}：打開開關就要馬上詢問");
            assert_eq!(engine.unread(), waiting(Why::Silent));

            // 關閉再打開：同樣馬上詢問，不受先前的等待影響
            round(&mut engine, &hids, &mut host);
            assert_eq!(engine.unread(), waiting(Why::NeedsSwitch));
            host.reply(&reply);
            let seen = engine.round(&hids, &known, on, &mut host);
            assert_eq!(host.opened.len(), 2, "{name}");
            assert_eq!(seen.len(), 1, "{name}");
            assert_eq!(seen[0].reading.percent, Some(percent), "{name}");
            assert_eq!(seen[0].name, name);
            assert_eq!(engine.unread(), []);

            // 拔掉就不再提起
            engine.round(&[], &known, on, &mut host);
            assert_eq!(engine.unread(), []);
        }
    }

    /// 報告長度或編號和預期不同：說得出原因，複製的清單有足夠的內容可以修正。
    #[test]
    fn a_length_we_do_not_expect_is_said_and_can_be_copied() {
        let on = Policy {
            try_unverified: true,
            phone_link: false,
        };
        let mut other_id = hecate_g5();
        other_id[1].output_ids = vec![0xE0];
        for (hids, wanted) in [
            (
                aurora80(64),
                "MI_01 FF60:0061 輸入 64（ID 00） 輸出 64（ID 00） feature 無",
            ),
            (
                other_id,
                "MI_03 COL02 FF02:0002 輸入 64（ID D0） 輸出 64（ID E0） feature 無",
            ),
        ] {
            let mut engine = Engine::new();
            let mut host = Fake::default();
            engine.round(&hids, &HashSet::new(), on, &mut host);
            assert_eq!(host.opened.len(), 0);
            assert_eq!(engine.unread()[0].why, Why::NoPlace);
            let list = registry::unknown_devices(&hids);
            assert_eq!(list.len(), 1);
            let text = list[0].to_string();
            assert!(text.contains(wanted), "{text}");
            assert!(text.starts_with(hids[0].product_text.as_deref().expect("名稱")));
        }
        // 兩種長度都認得；HECATE 不限長度
        for hids in [aurora80(33), aurora80(65), hecate_g5()] {
            assert_eq!(registry::unknown_devices(&hids), []);
        }
    }

    /// 雷柏每 3 秒送出一次：保持開啟，安靜下來就是睡著了。
    #[test]
    fn heartbeats_that_stop_mean_the_mouse_is_asleep() {
        let mouse = HidInterface {
            input_ids: vec![7],
            input_len: 19,
            place: Some([8; 16]),
            ..interface(0x24AE, 0x1B0F, 0xFF00, 2)
        };
        let (mut engine, mut host) = (Engine::new(), Fake::default());
        let hids = [mouse];
        let mut report = vec![0; 19];
        (report[0], report[7], report[8]) = (7, 1, 88);
        host.reply(&report);
        let seen = round(&mut engine, &hids, &mut host);
        assert_eq!((seen[0].reading.percent, seen[0].age_ms), (Some(88), None));
        assert_eq!(seen[0].name, "雷柏 VT7S Air MAX V2");
        host.advance(MINUTE_MS);
        let before = host.now_ms();
        let seen = round(&mut engine, &hids, &mut host);
        assert!(seen[0].age_ms.is_some_and(|age| age >= MINUTE_MS));
        assert_eq!(host.now_ms(), before, "佇列已累積一分鐘，不必再等");
        assert_eq!(host.opened, [(vec![0], Access::Standby)]);
        assert_eq!(host.sent.borrow().len(), 0);
    }

    /// 鍵盤查詢會重設睡眠計時：讀到之後只聽。
    #[test]
    fn keyboards_are_asked_once_and_stay_open() {
        let keyboard = HidInterface {
            input_ids: vec![0x13],
            output_ids: vec![0x13],
            input_len: 20,
            output_len: 20,
            place: Some([2; 16]),
            ..interface(0x258A, 0x01BB, 0xFF02, 2)
        };
        let (mut engine, mut host) = (Engine::new(), Fake::default());
        let hids = [keyboard];
        let mut reply = vec![0; 20];
        reply[..7].copy_from_slice(&[0x13, 0x4A, 1, 0, 2, 0x3B, 0x00]);
        reply[19] = 0x9B;
        host.reply(&reply);
        for _ in 0..120 {
            let seen = round(&mut engine, &hids, &mut host);
            assert_eq!((seen[0].reading.percent, seen[0].age_ms), (Some(59), None));
            host.advance(MINUTE_MS);
        }
        assert_eq!(host.sent.borrow().len(), 1);
        assert_eq!(host.opened.len(), 1);
    }
}
