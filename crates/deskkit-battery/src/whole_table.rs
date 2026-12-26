//! 測試：以整份對照表產生「剛好符合規格」的集合，確認每個集合只對上一種產品。

use super::*;
use crate::registry::{Place, Spot};
use crate::testing::interface;

const ON: Policy = Policy {
    try_unverified: true,
    phone_link: false,
    receiver: Receiver::Read,
};

fn text_for(text: Text) -> (Option<String>, Option<String>) {
    let (maker, product) = match text {
        Text::Any => (None, None),
        Text::Product(p) | Text::OneOf(&[p, ..]) | Text::Has(&[p, ..]) => (None, Some(p)),
        Text::NoMaker(p) => (Some(""), Some(p)),
        Text::Maker(m) => (Some(m), None),
        Text::Both(m, p) => (Some(m), Some(p)),
        Text::Without(_) => (None, Some("Some Receiver")),
        Text::OneOf(&[]) | Text::Has(&[]) => unreachable!("空的條件"),
    };
    (maker.map(str::to_string), product.map(str::to_string))
}

/// 一部剛好符合這一項的裝置；`Hidpp` 的集合由它自己的測試檢查。
fn devices_for(entry: &Entry) -> Vec<Vec<HidInterface>> {
    let build = |spots: &[Spot]| {
        let mut hids: Vec<HidInterface> = Vec::new();
        for spot in spots {
            if hids.iter().any(|hid| spot.matches(hid)) {
                continue;
            }
            let mut hid = interface(entry.vendor, entry.product, 0, 0);
            (hid.maker_text, hid.product_text) = text_for(entry.text);
            hid.place = Some([1; 16]);
            spot.fill(&mut hid);
            assert!(spot.matches(&hid), "{spot:?}");
            hids.push(hid);
        }
        hids
    };
    match entry.place {
        Place::One(spot) => vec![build(&[spot])],
        Place::Prefer(a, b) | Place::Either(a, b) => vec![build(&[a]), build(&[b])],
        Place::Pair(a, b) => vec![build(&[a, b])],
        Place::Among(spot, others) => {
            vec![build(&[&[spot], others].concat())]
        }
        Place::Hidpp(_) => Vec::new(),
    }
}

/// 每一項都找得到自己，而且同一部裝置不會同時被當成兩種產品來問。
#[test]
fn no_interface_matches_two_products() {
    let mut wrong = Vec::new();
    for entry in registry::entries() {
        for hids in devices_for(entry) {
            let jobs = plan(&hids, &HashSet::new(), ON);
            let own = jobs.iter().any(|job| job.entry == entry);
            if jobs.len() != 1 || !own {
                let names: Vec<_> = jobs
                    .iter()
                    .map(|j| (j.entry.brand, j.entry.name, j.entry.protocol))
                    .collect();
                wrong.push(format!(
                    "{:04X}:{:04X} {} {} -> {names:?}",
                    entry.vendor, entry.product, entry.brand, entry.name
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// 一個集合最多只交給一項去問，不論它同時符合幾項。
#[test]
fn a_shared_interface_goes_to_one_entry_or_to_none() {
    let mut all: BTreeMap<(u16, u16), Vec<HidInterface>> = BTreeMap::new();
    for entry in registry::entries() {
        let hids = devices_for(entry).concat();
        all.entry((entry.vendor, entry.product))
            .or_default()
            .extend(hids);
    }
    for hids in all.values() {
        for hid in hids {
            let jobs = plan(std::slice::from_ref(hid), &HashSet::new(), ON);
            assert!(jobs.len() <= 1, "{hid:?}");
        }
        // 全部集合一起出現時，同一個集合也不會被問兩次
        let mut used = HashSet::new();
        for job in plan(hids, &HashSet::new(), ON) {
            for member in &job.members {
                assert!(used.insert(*member), "{:?}", hids[*member]);
            }
        }
    }
}

fn mouse_8k(product: u16) -> HidInterface {
    let entry = registry::entries()
        .iter()
        .find(|e| (e.vendor, e.product) == (0x093A, product))
        .expect("對照表沒有這部裝置");
    devices_for(entry).concat().remove(0)
}

struct Quiet {
    now: u64,
    pushes: Vec<Vec<u8>>,
    opened: u32,
    refuses: bool,
}

struct QuietLink(Vec<Vec<u8>>);

impl Link for QuietLink {
    fn now_ms(&self) -> u64 {
        0
    }
    fn renew(&mut self, _budget_ms: u64) {}
    fn pause(&mut self, _ms: u64) -> LinkResult<()> {
        Ok(())
    }
    fn send(&mut self, _report: &[u8]) -> LinkResult<()> {
        unreachable!("不得送出")
    }
    fn send_control(&mut self, _report: &[u8]) -> LinkResult<()> {
        unreachable!("不得送出")
    }
    fn receive(&mut self, _wait_ms: u64) -> LinkResult<Option<Vec<u8>>> {
        Ok((!self.0.is_empty()).then(|| self.0.remove(0)))
    }
    fn set_feature(&mut self, _report: &[u8]) -> LinkResult<()> {
        unreachable!("不得送出")
    }
    fn get_feature(&mut self, _id: u8) -> LinkResult<Vec<u8>> {
        unreachable!("不得讀取")
    }
    fn get_input(&mut self, _id: u8) -> LinkResult<Vec<u8>> {
        unreachable!("不得讀取")
    }
}

impl Host for Quiet {
    fn now_ms(&self) -> u64 {
        self.now
    }
    fn is_cancelled(&self) -> bool {
        false
    }
    fn open(&mut self, _: &[usize], _: Access, _: u64) -> Option<Box<dyn Link>> {
        self.opened += 1;
        let pushes = std::mem::take(&mut self.pushes);
        (!self.refuses).then(|| Box::new(QuietLink(pushes)) as Box<dyn Link>)
    }
    fn standard_battery(&mut self, _member: usize) -> Option<standard::Snapshot> {
        unreachable!("不得讀取")
    }
}

fn quiet(pushes: Vec<Vec<u8>>) -> Quiet {
    Quiet {
        now: 0,
        pushes,
        opened: 0,
        refuses: false,
    }
}

/// 接上充電線後接收器不再送出電量：留著最後的讀數並標為充電中，拔線後照常過期。
#[test]
fn a_plugged_in_mouse_keeps_its_last_level() {
    let radio = mouse_8k(0x821D);
    let push = vec![0x06, 0xFB, 64, 0, 0, 0, 0, 0];
    let mut host = quiet(vec![push]);
    let mut engine = Engine::new();
    let mut run = |hids: &[HidInterface], host: &mut Quiet| {
        engine.round(hids, &HashSet::new(), Policy::default(), host)
    };
    let seen = run(std::slice::from_ref(&radio), &mut host);
    assert_eq!(seen[0].reading.percent, Some(64));
    assert_ne!(seen[0].reading.charging, Some(true));
    let mut cable = interface(0x093A, 0x821A, 0xFF00, 1);
    cable.place = Some([2; 16]);
    host.now += 5 * 60 * MINUTE_MS;
    let seen = run(&[radio.clone(), cable], &mut host);
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].reading.percent, Some(64));
    assert_eq!(seen[0].reading.charging, Some(true));
    host.now += 5 * 60 * MINUTE_MS;
    assert_eq!(run(&[radio], &mut host).len(), 0);
}

/// 序列埠正被別的程式使用：這一輪略過、記為無法開啟，之後再試。
#[test]
fn a_busy_serial_port_is_skipped_and_tried_again() {
    let headset = registry::entries()
        .iter()
        .find(|e| e.uses_serial_port())
        .expect("序列埠耳機");
    let hids = devices_for(headset).concat();
    let mut host = quiet(Vec::new());
    host.refuses = true;
    let mut engine = Engine::new();
    for round in 1..=3 {
        let seen = engine.round(&hids, &HashSet::new(), ON, &mut host);
        assert_eq!((seen.len(), host.opened), (0, round));
        host.now += 30 * MINUTE_MS;
    }
    let lines = engine.take_changes();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("無法開啟"), "{lines:?}");
}
