//! 排程與安全規則：何時可以開啟連線、開啟哪一個服務。

use std::cell::RefCell;
use std::rc::Rc;

use super::fake::{FakeStream, hex, parts};
use super::*;

const ON: Policy = Policy {
    try_unverified: true,
    phone_link: false,
    receiver: crate::Receiver::Off,
};
const OFF: Policy = Policy {
    try_unverified: false,
    phone_link: false,
    receiver: crate::Receiver::Off,
};
const HOME: u64 = 0x5C10_2030_4050;
const PLACE: PlaceId = [7; 16];
const BATTERY: &str = "03 03 00 03 48 C6 7F";
const LE: &str = "03 02 00 06 5A 01 02 03 04 05";

/// 轉交給假連線，時間寫回共用的時鐘。
struct Shared {
    inner: FakeStream,
    clock: Rc<RefCell<u64>>,
    open: Rc<RefCell<u32>>,
}

impl Drop for Shared {
    fn drop(&mut self) {
        *self.clock.borrow_mut() = self.inner.now;
        *self.open.borrow_mut() -= 1;
    }
}

impl Stream for Shared {
    fn now_ms(&self) -> u64 {
        self.inner.now_ms()
    }
    fn send(&mut self, frame: &Frame) -> Result<(), StreamError> {
        self.inner.send(frame)
    }
    fn receive(&mut self, wait_ms: u64) -> Result<Option<Vec<u8>>, StreamError> {
        self.inner.receive(wait_ms)
    }
    fn pause(&mut self, ms: u64) -> Result<(), StreamError> {
        self.inner.pause(ms)
    }
    fn read(&mut self) -> Result<Vec<u8>, StreamError> {
        self.inner.read()
    }
}

type Answer = Result<FakeStream, OpenError>;

struct FakeRadio {
    clock: Rc<RefCell<u64>>,
    /// 目前開著的連線數
    open: Rc<RefCell<u32>>,
    calm: bool,
    connected: bool,
    answer: Box<dyn Fn(u128) -> Answer>,
    opened: Vec<u128>,
    opened_le: Vec<(u64, u128)>,
}

impl FakeRadio {
    fn new(answer: impl Fn(u128) -> Answer + 'static) -> Self {
        Self {
            clock: Rc::default(),
            open: Rc::default(),
            calm: true,
            connected: true,
            answer: Box::new(answer),
            opened: Vec::new(),
            opened_le: Vec::new(),
        }
    }

    fn wait(&self, ms: u64) {
        *self.clock.borrow_mut() += ms;
    }

    fn give(&self, service: u128) -> Result<Box<dyn Stream + '_>, OpenError> {
        assert_eq!(*self.open.borrow(), 0, "一次只能開一條連線");
        let mut inner = (self.answer)(service)?;
        inner.now = *self.clock.borrow();
        *self.open.borrow_mut() += 1;
        Ok(Box::new(Shared {
            inner,
            clock: Rc::clone(&self.clock),
            open: Rc::clone(&self.open),
        }))
    }
}

impl Radio for FakeRadio {
    fn now_ms(&self) -> u64 {
        *self.clock.borrow()
    }
    fn is_calm(&mut self) -> bool {
        self.calm
    }
    fn is_connected(&mut self, _address: u64) -> bool {
        self.connected
    }
    fn open(
        &mut self,
        address: u64,
        service: u128,
        wait_ms: u64,
    ) -> Result<Box<dyn Stream + '_>, OpenError> {
        assert!(self.connected && address == HOME && wait_ms <= 4_000);
        self.opened.push(service);
        self.give(service)
    }
    fn open_le(
        &mut self,
        address: u64,
        service: Service,
        wait_ms: u64,
    ) -> Result<Box<dyn Stream + '_>, OpenError> {
        assert!(wait_ms <= 4_000);
        self.opened_le.push((address, service.service));
        self.give(service.service)
    }
}

fn device(name: &str, services: &[u128]) -> Headphones {
    Headphones {
        address: HOME,
        place: Some(PLACE),
        name: name.to_string(),
        kind: WirelessDeviceKind::Headset,
        services: services.to_vec(),
        companies: vec![0x054C],
    }
}

/// 每分鐘一輪，回傳最後一輪的結果。
fn minutes(
    buds: &mut Buds,
    radio: &mut FakeRadio,
    devices: &[Headphones],
    count: u64,
) -> Vec<Sighting> {
    let mut last = Vec::new();
    for _ in 0..count {
        last = buds.round(devices, &[], ON, radio);
        radio.wait(MINUTE_MS);
    }
    last
}

fn every_service() -> Vec<u128> {
    vec![
        fastpair::STREAM,
        nothing::SERVICE,
        samsung::NEW,
        sony::NEW,
        moto::SERVICES[0],
    ]
}

#[test]
fn nothing_is_opened_while_the_switch_is_off() {
    let mut radio = FakeRadio::new(|_| Err(OpenError::Refused));
    let mut buds = Buds::new();
    for service in every_service() {
        let devices = [device("WH-1000XM4", &[service])];
        for _ in 0..100 {
            assert_eq!(buds.round(&devices, &[], OFF, &mut radio).len(), 0);
            radio.wait(MINUTE_MS);
        }
    }
    assert!(radio.opened.is_empty() && radio.opened_le.is_empty());
}

#[test]
fn a_reading_is_repeated_every_ten_minutes_and_dropped_on_disconnect() {
    let mut radio = FakeRadio::new(|_| Ok(FakeStream::saying(&[BATTERY])));
    let mut buds = Buds::new();
    let devices = [device("Pixel Buds", &[fastpair::STREAM])];
    assert_eq!(
        minutes(&mut buds, &mut radio, &devices, 1).len(),
        0,
        "剛連上先不打擾"
    );
    let got = minutes(&mut buds, &mut radio, &devices, 1).remove(0);
    assert_eq!(
        parts(&got.reading),
        [
            (Some(72), Some(false)),
            (Some(70), Some(true)),
            (None, None)
        ]
    );
    assert_eq!(
        (got.source, got.place, got.age_ms),
        (Source::Earbuds, Some(PLACE), None)
    );
    minutes(&mut buds, &mut radio, &devices, 60);
    assert_eq!(radio.opened.len(), 7, "62 分鐘，第 1 分鐘起每 10 分鐘一次");
    assert_eq!(*radio.open.borrow(), 0, "讀完立即關閉");
    assert_eq!(minutes(&mut buds, &mut radio, &[], 1).len(), 0);
    assert_eq!(
        minutes(&mut buds, &mut radio, &devices, 1).len(),
        0,
        "不顯示斷線前的數值"
    );
}

#[test]
fn refusals_back_off_and_never_switch_to_another_service() {
    let mut radio = FakeRadio::new(|_| Err(OpenError::Refused));
    let mut buds = Buds::new();
    let devices = [device("x", &[fastpair::STREAM, nothing::SERVICE])];
    let mut at = Vec::new();
    for minute in 0..160_u64 {
        let before = radio.opened.len();
        buds.round(&devices, &[], ON, &mut radio);
        if radio.opened.len() > before {
            at.push(minute);
        }
        radio.wait(MINUTE_MS);
    }
    assert_eq!(at, [1, 4, 16, 61, 106, 151]);
    assert!(radio.opened.iter().all(|s| *s == fastpair::STREAM));
    assert_eq!(buds.take_changes().len(), 1, "同一種狀態只記一次");
}

/// 開關關閉時說得出有耳機可以讀；讀不到時說得出原因。
#[test]
fn earbuds_without_a_level_are_listed_with_the_reason() {
    let mut radio = FakeRadio::new(|_| Err(OpenError::InUse));
    let mut buds = Buds::new();
    let devices = [
        device("Pixel Buds", &[fastpair::STREAM]),
        // 不認得的耳機不提
        device("Plain", &[]),
    ];
    let why = |buds: &Buds, policy| -> Vec<(String, Why)> {
        let list = buds.unread(&devices, policy, 0, |_| false);
        list.into_iter().map(|u| (u.name, u.why)).collect()
    };
    buds.round(&devices, &[], OFF, &mut radio);
    let name = "Pixel Buds".to_string();
    assert_eq!(why(&buds, OFF), [(name.clone(), Why::NeedsSwitch)]);
    assert!(
        buds.unread(&devices, OFF, 0, |_| true).is_empty(),
        "系統已有電量"
    );
    assert_eq!(why(&buds, ON), [], "還沒有問過");
    minutes(&mut buds, &mut radio, &devices, 2);
    assert_eq!(why(&buds, ON), [(name, Why::Closed)]);
}

#[test]
fn a_service_used_by_another_program_is_left_alone() {
    let mut radio = FakeRadio::new(|_| Err(OpenError::InUse));
    let mut buds = Buds::new();
    let devices = [device("x", &[nothing::SERVICE])];
    minutes(&mut buds, &mut radio, &devices, 300);
    // 重新連接也不再嘗試
    minutes(&mut buds, &mut radio, &[], 1);
    minutes(&mut buds, &mut radio, &devices, 300);
    assert_eq!(radio.opened.len(), 1);
}

#[test]
fn a_stream_without_battery_is_not_opened_again_the_same_day() {
    let mut radio = FakeRadio::new(|service| {
        if service == fastpair::STREAM {
            return Ok(FakeStream::saying(&[LE]));
        }
        Ok(FakeStream::saying(&["55 40 01 01 E0 03 00 09 01 06 D9"]))
    });
    let mut buds = Buds::new();
    let devices = [device("x", &[fastpair::STREAM, nothing::SERVICE])];
    let got = minutes(&mut buds, &mut radio, &devices, 4);
    assert_eq!(radio.opened, [fastpair::STREAM, nothing::SERVICE]);
    assert_eq!(got[0].reading.percent, Some(89));

    let count = |radio: &FakeRadio| {
        radio
            .opened
            .iter()
            .filter(|s| **s == fastpair::STREAM)
            .count()
    };
    // 沒有重新連接：過了一天也不再開
    minutes(&mut buds, &mut radio, &devices, 26 * 60);
    assert_eq!(count(&radio), 1);
    // 重新連接後一天一次
    for _ in 0..10 {
        minutes(&mut buds, &mut radio, &[], 1);
        minutes(&mut buds, &mut radio, &devices, 10);
    }
    assert_eq!(count(&radio), 2);
}

#[test]
fn calls_and_vanished_devices_are_respected() {
    let mut radio = FakeRadio::new(|_| Ok(FakeStream::saying(&[BATTERY])));
    let mut buds = Buds::new();
    let devices = [device("x", &[fastpair::STREAM])];
    radio.calm = false;
    minutes(&mut buds, &mut radio, &devices, 10);
    (radio.calm, radio.connected) = (true, false);
    minutes(&mut buds, &mut radio, &devices, 10);
    assert_eq!(radio.opened.len(), 0);
}

#[test]
fn an_unstable_connection_is_not_asked_more_than_once_a_minute() {
    let mut radio = FakeRadio::new(|_| Err(OpenError::Refused));
    let mut buds = Buds::new();
    let devices = [device("x", &[fastpair::STREAM])];
    for _ in 0..60 {
        buds.round(&devices, &[], ON, &mut radio);
        radio.wait(11_000);
        buds.round(&devices, &[], ON, &mut radio);
        radio.wait(1_000);
        buds.round(&[], &[], ON, &mut radio);
    }
    assert!(radio.opened.len() <= 12, "{} 次", radio.opened.len());
}

#[test]
fn advertisements_count_only_from_the_device_itself() {
    let advert = |sender, at_ms| Advertisement {
        sender,
        at_ms,
        data: hex("00 40 1A 2B 3C 4D 11 7E 33 4B D0 7F"),
    };
    let mut radio = FakeRadio::new(|_| Ok(FakeStream::saying(&[LE])));
    let mut buds = Buds::new();
    let devices = [device("x", &[fastpair::STREAM])];
    assert_eq!(
        buds.round(&devices, &[advert(1, 0)], OFF, &mut radio).len(),
        0
    );
    assert_eq!(
        buds.round(&[], &[advert(HOME, 0)], OFF, &mut radio).len(),
        0
    );
    let got = buds.round(&devices, &[advert(HOME, 0)], OFF, &mut radio);
    assert_eq!(got[0].reading.percent, Some(75));
    // 有廣播的數值時不必開啟連線
    radio.wait(MINUTE_MS);
    buds.round(&devices, &[], ON, &mut radio);
    assert_eq!(radio.opened.len(), 0);
    radio.wait(5 * MINUTE_MS);
    assert_eq!(
        buds.round(&devices, &[], OFF, &mut radio).len(),
        0,
        "只保留 5 分鐘"
    );
    // 訊息流說明的低功耗藍牙位址也算，直到開關關閉或裝置斷線
    buds.round(&devices, &[], ON, &mut radio);
    assert_eq!(radio.opened.len(), 1);
    let now = *radio.clock.borrow();
    let ours = advert(0x5A01_0203_0405, now);
    assert_eq!(
        buds.round(&devices, std::slice::from_ref(&ours), ON, &mut radio)
            .len(),
        1
    );
    buds.round(&[], &[], ON, &mut radio);
    assert_eq!(buds.round(&devices, &[ours], ON, &mut radio).len(), 0);
}

#[test]
fn old_values_carry_their_age() {
    let first = Rc::new(RefCell::new(true));
    let mut radio = FakeRadio::new(move |_| {
        if first.replace(false) {
            Ok(FakeStream::saying(&[BATTERY]))
        } else {
            Err(OpenError::Refused)
        }
    });
    let mut buds = Buds::new();
    let devices = [device("x", &[fastpair::STREAM])];
    let got = minutes(&mut buds, &mut radio, &devices, 13);
    assert_eq!(got[0].age_ms, None);
    let got = minutes(&mut buds, &mut radio, &devices, 5);
    assert!(got[0].age_ms.is_some_and(|age| age > 12 * MINUTE_MS));
    // 關閉開關後不再顯示
    assert_eq!(buds.round(&devices, &[], OFF, &mut radio).len(), 0);
}

#[test]
fn soundcore_model_is_asked_once() {
    let asked = Rc::new(RefCell::new(0));
    let sink = Rc::clone(&asked);
    let mut radio = FakeRadio::new(move |_| {
        let sink = Rc::clone(&sink);
        Ok(FakeStream::answering(move |frame| {
            *sink.borrow_mut() += u32::from(frame[6] == 5);
            Vec::new()
        }))
    });
    let mut buds = Buds::new();
    let serial = 0x0000_1101_0000_1000_8000_0080_5F9B_34FB;
    let devices = [device("Life Q30", &[serial])];
    minutes(&mut buds, &mut radio, &devices, 200);
    assert_eq!((*asked.borrow(), radio.opened.len()), (1, 1));
}

#[test]
fn speakers_are_read_only_after_the_stream_proves_the_address() {
    const MODEL: &str = "03 01 00 03 15 AE 46";
    let run = |said: &'static [&'static str]| {
        let mut radio = FakeRadio::new(move |service| {
            if service == fastpair::STREAM {
                return Ok(FakeStream::saying(said));
            }
            Ok(FakeStream {
                reads: [vec![100], vec![40]].into(),
                ..FakeStream::default()
            })
        });
        let devices = [device("EMBERTON II", &[fastpair::STREAM])];
        let got = minutes(&mut Buds::new(), &mut radio, &devices, 2);
        (
            got.first().and_then(|s| s.reading.percent),
            radio.opened_le.len(),
        )
    };
    assert_eq!(run(&[MODEL, LE]), (Some(40), 1));
    assert_eq!(run(&[LE]), (None, 0), "沒有型號");
    assert_eq!(run(&[MODEL]), (None, 0), "沒有位址");
    assert_eq!(run(&["03 01 00 03 11 11 11", LE]), (None, 0), "型號不同");
}

/// 同一部裝置有系統的單一電量與分耳電量時，只留分耳的那一項。
#[test]
fn one_card_with_left_right_and_case() {
    let mut radio = FakeRadio::new(|_| Ok(FakeStream::saying(&[BATTERY])));
    let mut buds = Buds::new();
    let devices = [device("Pixel Buds", &[fastpair::STREAM])];
    let mut seen = minutes(&mut buds, &mut radio, &devices, 2);
    let mut system = seen[0].clone();
    system.source = Source::Bluetooth;
    system.name = "Pixel Buds Hands-Free".to_string();
    system.reading = Reading::percent(90);
    seen.push(system);
    for seen in [seen.clone(), seen.into_iter().rev().collect()] {
        let list = crate::merge::combine(seen, 0);
        assert_eq!((list.len(), list[0].percent), (1, 72));
        assert_eq!(list[0].details.as_ref().expect("細項").parts.len(), 3);
    }
}
