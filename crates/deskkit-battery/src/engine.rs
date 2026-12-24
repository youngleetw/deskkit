//! 每一輪決定問誰、多久再問、沒有回應時沿用什麼。

use std::collections::{BTreeMap, HashMap, HashSet};

use deskkit_common::{BatteryEvidence, WirelessDeviceKind};

use crate::interface::{Bus, HidInterface, PlaceId};
use crate::link::{Link, LinkError, LinkResult};
use crate::reading::{Reading, Sighting, SlotState, Source, State};
use crate::registry::{self, By, Entry, Protocol, Scene};
use crate::standard;

/// 開啟裝置的方式。一律與其他程式共用，不獨占。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// 只收發 feature 報告，不要求讀寫權限（系統獨占的鍵鼠集合也能用）
    FeatureOnly,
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
/// 標準欄位連續讀取失敗這麼多次後，直到重新插拔前不再詢問。
const STANDARD_GIVE_UP: u32 = 3;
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
    next_ms: u64,
    standby: Option<Box<dyn Link>>,
}

/// 一輪問答的整體結果。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Outcome {
    Silent,
    Away,
    Muddled,
    Read { charging: bool },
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
                State::Away => Outcome::Away,
                State::Muddled => Outcome::Muddled,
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

    /// 安排下一次詢問；沒有回應的裝置逐次拉長間隔。
    fn schedule(&mut self, outcome: Outcome, passive: bool, once: bool, now: u64) {
        if matches!(outcome, Outcome::Read { .. }) {
            self.misses = 0;
        } else {
            self.misses = self.misses.saturating_add(1);
        }
        let doubled = |base: u64, most: u64| {
            let shift = self.misses.saturating_sub(1).min(6);
            (base << shift).min(most)
        };
        let wait = match outcome {
            _ if passive => MINUTE_MS,
            Outcome::Silent if once => NEVER,
            Outcome::Read { charging: true } => MINUTE_MS,
            Outcome::Read { charging: false } => DISCHARGING_MS,
            Outcome::Away => doubled(MINUTE_MS, 5 * MINUTE_MS),
            Outcome::Silent => doubled(MINUTE_MS, 15 * MINUTE_MS),
            Outcome::Muddled => doubled(10 * MINUTE_MS, 60 * MINUTE_MS),
        };
        self.next_ms = now.saturating_add(wait);
    }
}

/// 同一部實體裝置、同一個 VID/PID 的集合。
type Unit = (Option<PlaceId>, u16, u16);

struct Job {
    key: Key,
    entry: &'static Entry,
    members: Vec<usize>,
}

/// 記住各裝置的讀數與下次詢問時間。
#[derive(Default)]
pub struct Engine {
    tracks: HashMap<Key, Track>,
}

impl Engine {
    /// 建立沒有任何記憶的引擎。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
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
                ask_one(track, job, interfaces, policy, left, host);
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
        track.schedule(outcome, true, false, now);
        if track.misses >= STANDARD_GIVE_UP {
            track.next_ms = NEVER;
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
    jobs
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
        let covered = supplies.contains(&id)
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

fn ask_one(
    track: &mut Track,
    job: &Job,
    interfaces: &[HidInterface],
    policy: Policy,
    left_ms: u64,
    host: &mut dyn Host,
) {
    let entry = job.entry;
    let access = entry.access(policy.try_unverified);
    let budget = entry.budget_ms().min(left_ms);
    let kept = track
        .standby
        .take()
        .filter(|_| access == Access::Standby)
        .map(|mut link| {
            link.renew(budget);
            link
        });
    let result = match kept.or_else(|| host.open(&job.members, access, budget)) {
        Some(mut link) => {
            let result = converse(entry, job, interfaces, policy, link.as_mut());
            if access == Access::Standby && result != Err(LinkError::Failed) {
                track.standby = Some(link);
            }
            result
        }
        None => Err(LinkError::Failed),
    };
    if result == Err(LinkError::Cancelled) {
        return;
    }
    let now = host.now_ms();
    let states = result.unwrap_or_default();
    // 保持開啟的通道沒有新報告，代表電量沒有改變，不是裝置沒有回應
    let nothing_new = access == Access::Standby
        && track.standby.is_some()
        && states.iter().all(|s| s.state == State::Silent);
    let outcome = if nothing_new {
        Outcome::Silent
    } else {
        track.absorb(states, now)
    };
    track.schedule(outcome, entry.is_passive(), entry.untested, now);
}

fn converse(
    entry: &'static Entry,
    job: &Job,
    interfaces: &[HidInterface],
    policy: Policy,
    link: &mut dyn Link,
) -> LinkResult<Vec<SlotState>> {
    let first = job.members.first().and_then(|m| interfaces.get(*m));
    let scene = Scene {
        entry,
        bus: first.map_or(Bus::Usb, |hid| hid.bus),
        output_ids: first.map_or(&[], |hid| &hid.output_ids),
        try_unverified: policy.try_unverified,
    };
    entry.read(link, &scene)
}

fn report(
    track: &mut Track,
    job: &Job,
    interfaces: &[HidInterface],
    now: u64,
    seen: &mut Vec<Sighting>,
) {
    let entry = job.entry;
    track
        .slots
        .retain(|_, memory| now.saturating_sub(memory.at_ms) <= entry.keep_ms());
    let bus = job.members.first().map_or(Bus::Usb, |m| interfaces[*m].bus);
    let wired = entry.by == By::Cable;
    for (slot, memory) in &track.slots {
        let mut reading = memory.reading.clone();
        if wired {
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
                .unwrap_or_else(|| format!("{} {}", entry.brand, entry.name)),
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
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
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
            assert_eq!(entry.needs_opt_in(), active && weak);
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
    fn standard_fields_stop_after_three_failures() {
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
}
