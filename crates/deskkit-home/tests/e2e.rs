//! 引擎與模擬裝置的完整流程。只使用本機位址，不送出任何封包到區域網路。

#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use deskkit_home::client::{Client, Retry};
use deskkit_home::controls::ControlType;
use deskkit_home::discovery::scan_one;
use deskkit_home::engine::{Act, Edit, Pace, ScanState, Setup, TaskState};
use deskkit_home::miot::{self, Prop};
use deskkit_home::sim::{Hostile, Sim, TestCipher};
use deskkit_home::state::{CardChoice, DeviceView, Link, Status};
use deskkit_home::{Engine, Error, Reach, Token};
use serde_json::json;

const LAMP: &str = "yeelink.light.lamp4";
const SHORT: Duration = Duration::from_millis(300);
const ON: Prop = Prop::new(2, 1);
const BRIGHT: Prop = Prop::new(2, 2);

fn token() -> Token {
    Token::new([0x42; 16])
}

fn sim(did: u64) -> Sim {
    Sim::start(did, token(), LAMP).unwrap()
}

fn client(sim: &Sim, token: Token, did: Option<u64>) -> Client {
    Client::new(Reach::Loopback, sim.addr, token, did).with_timeout(SHORT)
}

fn dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("deskkit-home-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

struct Bench {
    engine: Engine,
    changes: Arc<AtomicUsize>,
    fetches: Arc<AtomicUsize>,
    dir: PathBuf,
}

fn quick() -> Pace {
    Pace {
        online: Duration::from_millis(400),
        sensor: Duration::from_millis(400),
        offline: Duration::from_millis(400),
        longest: Duration::from_millis(1600),
        after_error: Duration::from_millis(800),
        no_network: Duration::from_millis(400),
        fresh: Duration::from_millis(1),
    }
}

fn bench_in(dir: PathBuf, pace: Pace) -> Bench {
    let changes = Arc::new(AtomicUsize::new(0));
    let fetches = Arc::new(AtomicUsize::new(0));
    let (counted, asked) = (Arc::clone(&changes), Arc::clone(&fetches));
    let engine = Engine::start(Setup {
        dir: dir.clone(),
        reach: Reach::Loopback,
        cipher: Arc::new(TestCipher),
        lans: Arc::new(Vec::new),
        fetch: Arc::new(move |_, _| {
            asked.fetch_add(1, Ordering::Relaxed);
            Err("測試不連線".to_string())
        }),
        changed: Arc::new(move || {
            counted.fetch_add(1, Ordering::Relaxed);
        }),
        pace,
    })
    .unwrap();
    Bench {
        engine,
        changes,
        fetches,
        dir,
    }
}

fn bench(name: &str) -> Bench {
    bench_in(dir(name), quick())
}

fn wait(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(25);
    while !done() {
        assert!(Instant::now() < end, "逾時：{what}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

impl Bench {
    fn add(&self, sim: &Sim, name: &str, room: &str) -> String {
        let before = self.engine.snapshot().devices.len();
        assert!(self.engine.edit(Edit::Add {
            addr: sim.addr,
            token: token(),
            name: name.to_string(),
            room: room.to_string(),
        }));
        wait("加入", || self.engine.snapshot().devices.len() > before);
        let snapshot = self.engine.snapshot();
        let found = snapshot.devices.iter().find(|d| d.name == name);
        found.unwrap().id.clone()
    }

    fn device(&self, id: &str) -> DeviceView {
        let snapshot = self.engine.snapshot();
        snapshot
            .devices
            .iter()
            .find(|d| d.id == id)
            .unwrap()
            .clone()
    }

    fn json(&self) -> String {
        self.engine.snapshot().card_json(&CardChoice::default())
    }
}

#[test]
fn add_control_confirm_and_persist() {
    let lamp = sim(7);
    let b = bench("flow");
    assert_eq!(b.engine.snapshot().status, Status::NoDevices);
    let id = b.add(&lamp, "檯燈", "書房");
    b.engine.watch(true);
    wait("上線", || {
        b.device(&id).link == Link::Online && b.device(&id).on == Some(false)
    });

    let _ = b.engine.act(Act::Power {
        id: id.clone(),
        on: true,
    });
    wait("忙碌", || b.device(&id).busy);
    assert_eq!(b.device(&id).on, Some(false), "確認之前仍是舊的值");
    wait("開燈", || !b.device(&id).busy);
    assert_eq!(b.device(&id).on, Some(true));
    assert_eq!(lamp.state().values[&ON], json!(true));

    let brightness = b.device(&id).controls[0].clone();
    assert_eq!(
        (brightness.kind, brightness.label),
        (ControlType::Range, "亮度")
    );
    // 拖曳：只送出少數幾次，最後一定是最新的值
    for value in 10..60 {
        let _ = b.engine.act(Act::Set {
            id: id.clone(),
            key: brightness.key.clone(),
            value: value.to_string(),
        });
    }
    wait("調整亮度", || {
        !b.device(&id).busy && b.device(&id).controls[0].value == json!(59)
    });
    assert!(
        lamp.count("set_properties") <= 6,
        "同一個控制項只留最新的值"
    );

    // 超出範圍、不存在的項目與唯讀的項目：不送出
    let before = lamp.count("set_properties");
    for (key, value) in [("2.2", "999"), ("9.9", "1"), ("2.2", "abc")] {
        let _ = b.engine.act(Act::Set {
            id: id.clone(),
            key: key.to_string(),
            value: value.to_string(),
        });
        wait("拒絕", || !b.device(&id).error.is_empty());
        wait("說明收起", || b.device(&id).error.is_empty());
    }
    assert_eq!(lamp.count("set_properties"), before);

    // 狀態裡沒有金鑰、位址與裝置自己的編號
    let wire = b.json();
    for secret in ["4242", "127.0.0.1", "did", "token\"", "yeelink"] {
        assert!(!wire.contains(secret), "{secret}");
    }

    // 重新啟動後仍在
    let kept = b.dir.clone();
    drop(b);
    let again = bench_in(kept.clone(), quick());
    wait("讀回清單", || again.engine.manage().loaded);
    again.engine.watch(true);
    wait("再次上線", || again.device(&id).on == Some(true));
    let _ = std::fs::remove_dir_all(kept);
}

#[test]
fn nothing_is_sent_while_nobody_is_looking() {
    let lamp = sim(8);
    let b = bench("quiet");
    let id = b.add(&lamp, "燈", "");
    let after_add = lamp.state().calls.len();
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(lamp.state().calls.len(), after_add, "沒有卡片時不輪詢");
    b.engine.watch(true);
    wait("上線", || b.device(&id).link == Link::Online);
    b.engine.watch(false);
    std::thread::sleep(Duration::from_millis(500));
    let calls = lamp.state().calls.len();
    let changes = b.changes.load(Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(lamp.state().calls.len(), calls, "被蓋住時不輪詢");
    // 狀態沒有改變的輪詢不通知畫面
    b.engine.watch(true);
    let polled = lamp.state().calls.len();
    wait("繼續輪詢", || lamp.state().calls.len() > polled + 4);
    assert_eq!(b.changes.load(Ordering::Relaxed), changes);
    // 引擎丟棄後不再有任何封包
    drop(b.engine);
    std::thread::sleep(Duration::from_millis(600));
    let end = lamp.state().calls.len();
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(lamp.state().calls.len(), end);
}

#[test]
fn offline_devices_back_off_and_come_back() {
    let lamp = sim(9);
    let b = bench("offline");
    let id = b.add(&lamp, "燈", "");
    b.engine.watch(true);
    wait("上線", || b.device(&id).link == Link::Online);
    lamp.state().mute = true;
    wait("離線", || b.device(&id).link == Link::Offline);
    assert!(b.device(&id).seen > 0);
    let _ = b.engine.act(Act::Power {
        id: id.clone(),
        on: true,
    });
    wait("說明原因", || b.device(&id).error == "裝置沒有回應");
    assert_eq!(b.device(&id).on, Some(false));
    lamp.state().mute = false;
    let before = b.engine.snapshot().updated;
    let _ = b.engine.act(Act::Refresh);
    wait("馬上有回應", || b.engine.snapshot().updated > before);
    wait("恢復", || b.device(&id).link == Link::Online);
}

#[test]
fn a_changed_token_is_told_apart_from_offline_and_can_be_replaced() {
    let lamp = sim(10);
    let b = bench("token");
    let id = b.add(&lamp, "燈", "");
    b.engine.watch(true);
    wait("上線", || b.device(&id).link == Link::Online);
    lamp.state().token = Token::new([9; 16]);
    let _ = b.engine.act(Act::Refresh);
    wait("金鑰失效", || b.device(&id).link == Link::TokenInvalid);
    let _ = b.engine.edit(Edit::Add {
        addr: lamp.addr,
        token: Token::new([9; 16]),
        name: String::new(),
        room: String::new(),
    });
    wait("換上新的金鑰", || b.device(&id).link == Link::Online);
    assert_eq!(b.engine.snapshot().devices.len(), 1, "同一台不會重複");
    assert_eq!(b.device(&id).name, "燈", "名稱不變");
}

#[test]
fn wrong_tokens_and_silent_addresses_are_not_added() {
    let lamp = sim(11);
    let b = bench("refuse");
    let add = |token: Token| {
        let _ = b.engine.edit(Edit::Dismiss);
        let _ = b.engine.edit(Edit::Add {
            addr: lamp.addr,
            token,
            name: String::new(),
            room: String::new(),
        });
        wait("結果", || {
            matches!(b.engine.manage().task, TaskState::Failed(_))
        });
        b.engine.manage().task.clone()
    };
    assert_eq!(
        add(Token::new([1; 16])),
        TaskState::Failed("Token 不正確或已變更".to_string())
    );
    lamp.state().mute = true;
    let TaskState::Failed(reason) = add(token()) else {
        unreachable!()
    };
    assert!(reason.contains("同一個網路"));
    assert_eq!(b.engine.snapshot().devices.len(), 0);
    assert!(!b.dir.join("home.json").exists());
}

#[test]
fn scenes_remember_and_restore_the_current_state() {
    let (one, two) = (sim(12), sim(13));
    let b = bench("scene");
    let first = b.add(&one, "一", "客廳");
    let second = b.add(&two, "二", "臥室");
    {
        let mut st = one.state();
        st.values.insert(ON, json!(true));
        st.values.insert(BRIGHT, json!(33));
    }
    b.engine.watch(true);
    wait("上線", || {
        b.device(&first).on == Some(true) && b.device(&second).on == Some(false)
    });
    wait("亮度", || b.device(&first).controls[0].value == json!(33));
    let _ = b.engine.edit(Edit::SaveScene {
        name: "睡前".to_string(),
        devices: vec![first.clone(), second.clone()],
    });
    wait("儲存", || b.engine.snapshot().scenes.len() == 1);
    let scene = b.engine.snapshot().scenes[0].clone();
    assert_eq!(scene.icon, "moon");

    one.state().values.insert(ON, json!(false));
    one.state().values.insert(BRIGHT, json!(90));
    two.state().values.insert(ON, json!(true));
    let _ = b.engine.act(Act::Scene {
        id: scene.id.clone(),
    });
    wait("執行中", || b.engine.snapshot().scenes[0].busy);
    wait("完成", || !b.engine.snapshot().scenes[0].busy);
    assert_eq!(one.state().values[&ON], json!(true));
    assert_eq!(one.state().values[&BRIGHT], json!(33));
    assert_eq!(two.state().values[&ON], json!(false));

    let _ = b.engine.edit(Edit::Remove(first));
    let _ = b.engine.edit(Edit::Remove(second));
    wait("移除", || {
        let s = b.engine.snapshot();
        s.devices.is_empty() && s.scenes.is_empty()
    });
    let text = std::fs::read_to_string(b.dir.join("home.json")).unwrap();
    assert!(!text.contains("test:"), "移除後不留下金鑰");
}

#[test]
fn unknown_ids_do_nothing() {
    let lamp = sim(14);
    let b = bench("unknown");
    b.add(&lamp, "燈", "");
    let calls = lamp.state().calls.len();
    let before = b.engine.snapshot().updated;
    for id in ["", "14", "00000000000000aa", "../home"] {
        let _ = b.engine.act(Act::Power {
            id: id.to_string(),
            on: true,
        });
        let _ = b.engine.act(Act::Scene { id: id.to_string() });
    }
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(lamp.state().calls.len(), calls);
    // 卡片在等回應：什麼都沒發生也要有新的狀態
    assert!(b.engine.snapshot().updated > before);
}

#[test]
fn a_model_is_only_sent_out_after_the_user_agrees() {
    let plug = Sim::start(15, token(), "cuco.plug.v3").unwrap();
    let b = bench("consent");
    let id = b.add(&plug, "插座", "");
    b.engine.watch(true);
    wait("上線", || b.device(&id).on == Some(false));
    assert!(b.device(&id).basic, "內建的基本功能");
    assert_eq!(b.fetches.load(Ordering::Relaxed), 0, "沒有同意就不連線");
    let _ = b.engine.edit(Edit::FetchSpec(id.clone()));
    wait("嘗試下載", || {
        matches!(b.engine.manage().task, TaskState::Failed(_))
    });
    assert_eq!(b.fetches.load(Ordering::Relaxed), 1);
    // 下載失敗不影響使用
    let _ = b.engine.act(Act::Power {
        id: id.clone(),
        on: true,
    });
    wait("仍可操作", || b.device(&id).on == Some(true));
}

#[test]
fn scanning_without_a_home_network_sends_nothing() {
    let b = bench("scan");
    let _ = b.engine.edit(Edit::Scan);
    wait("無法掃描", || {
        matches!(b.engine.manage().scan, ScanState::Failed(_))
    });
}

#[test]
fn a_stuck_device_is_reported() {
    let lamp = sim(16);
    let b = bench("stuck");
    let id = b.add(&lamp, "燈", "");
    b.engine.watch(true);
    wait("上線", || b.device(&id).on == Some(false));
    lamp.state().stuck = true;
    let _ = b.engine.act(Act::Power {
        id: id.clone(),
        on: true,
    });
    wait("說明", || b.device(&id).error == "裝置沒有改變");
    assert_eq!(b.device(&id).on, Some(false));
}

#[test]
fn one_bad_item_does_not_hide_the_others() {
    let lamp = sim(17);
    lamp.state().poison = Some(BRIGHT);
    let b = bench("poison");
    let id = b.add(&lamp, "燈", "");
    b.engine.watch(true);
    wait("上線", || {
        let d = b.device(&id);
        d.on == Some(false)
            && d.controls.len() == 2
            && d.controls.iter().all(|c| !c.value.is_null())
    });
}

#[test]
fn old_devices_use_the_old_protocol() {
    let lamp = Sim::start(18, token(), "yeelink.light.mono1").unwrap();
    lamp.state().legacy = true;
    let b = bench("legacy");
    let id = b.add(&lamp, "舊燈", "");
    b.engine.watch(true);
    wait("讀取", || b.device(&id).on == Some(false));
    let _ = b.engine.act(Act::Power {
        id: id.clone(),
        on: true,
    });
    wait("開燈", || b.device(&id).on == Some(true));
    assert!(lamp.count("set_power") >= 1);
    wait("亮度", || {
        b.device(&id).controls.first().map(|c| c.value.clone()) == Some(json!(50))
    });
}

/// 空氣清淨機這類裝置的 2.1 不是電源：讀不到開或關就不顯示開關，也不寫入。
#[test]
fn a_guessed_power_switch_is_never_written_blindly() {
    let device = Sim::start(19, token(), "zhimi.airpurifier.ma4").unwrap();
    device.state().values.insert(ON, json!(0));
    let b = bench("guess");
    let id = b.add(&device, "清淨機", "");
    b.engine.watch(true);
    wait("上線", || b.device(&id).link == Link::Online);
    assert_eq!(b.device(&id).on, None);
    let _ = b.engine.act(Act::Power {
        id: id.clone(),
        on: true,
    });
    wait("說明", || !b.device(&id).error.is_empty());
    assert_eq!(device.count("set_properties"), 0);
}

/// 不支援的型號：看得到裝置與說明，但什麼都不能操作，也不會把型號送出去。
#[test]
fn unsupported_models_can_only_be_seen() {
    for (did, model) in [(30, "yeelink.bhf_light.v13"), (31, "yeelink.ven_fan.vf3")] {
        let device = Sim::start(did, token(), model).unwrap();
        let b = bench(model);
        let id = b.add(&device, "裝置", "");
        b.engine.watch(true);
        wait("上線", || b.device(&id).link == Link::Online);
        let shown = b.device(&id);
        assert!(shown.unsupported && !shown.basic, "{model}");
        assert_eq!(shown.error, "不支援這款裝置");
        assert!(shown.on.is_none() && shown.controls.is_empty());
        let _ = b.engine.act(Act::Power {
            id: id.clone(),
            on: true,
        });
        let _ = b.engine.act(Act::Set {
            id: id.clone(),
            key: "2.1".to_string(),
            value: "true".to_string(),
        });
        let _ = b.engine.edit(Edit::FetchSpec(id.clone()));
        std::thread::sleep(Duration::from_millis(400));
        let calls = device.state().calls.clone();
        assert!(
            calls.iter().all(|(method, _)| method == "miIO.info"),
            "{model}: {calls:?}"
        );
        assert_eq!(b.fetches.load(Ordering::Relaxed), 0);
    }
}

// ── 惡意或損壞的封包 ─────────────────────────────────────────────────────────

#[test]
fn garbage_around_a_good_reply_is_ignored() {
    let lamp = sim(20);
    lamp.state().hostile = Some(Hostile::Garbage);
    let mut c = client(&lamp, token(), Some(20));
    assert_eq!(c.identify().unwrap(), LAMP);
    let got = miot::get(&mut c, &[ON, BRIGHT, Prop::new(99, 1)]).unwrap();
    assert_eq!(got[0], (ON, Ok(json!(false))));
    assert_eq!(got[2].1, Err(-4001));
}

#[test]
fn replies_with_wrong_numbers_depth_or_shape_never_count() {
    for (hostile, expected) in [
        (Hostile::WrongId, Error::NoReply),
        (Hostile::WrongDid, Error::NoReply),
        (Hostile::Deep, Error::NoReply),
        (Hostile::OddShape, Error::Protocol("裝置的回覆看不懂")),
    ] {
        let lamp = sim(21);
        lamp.state().hostile = Some(hostile);
        let mut c = client(&lamp, token(), Some(21));
        assert_eq!(miot::get(&mut c, &[ON]), Err(expected), "{hostile:?}");
    }
}

#[test]
fn another_device_at_the_address_is_refused() {
    let lamp = sim(22);
    let mut c = client(&lamp, token(), Some(23));
    assert_eq!(c.did(), Err(Error::WrongDevice));
    assert_eq!(lamp.state().calls.len(), 0, "不送出任何指令");
}

#[test]
fn lost_replies_retry_reads_but_never_repeat_actions() {
    let lamp = sim(24);
    let mut c = client(&lamp, token(), None);
    lamp.state().drop_replies = 1;
    assert!(miot::get(&mut c, &[ON]).is_ok());
    lamp.state().drop_replies = 1;
    assert_eq!(
        c.call("action", &json!({}), Retry::Never),
        Err(Error::NoReply)
    );
    assert_eq!(lamp.count("action"), 1);
}

#[test]
fn scanning_only_lists_answers_from_allowed_addresses() {
    let lamp = sim(25);
    let local = *lamp.addr.ip();
    let found = scan_one(Reach::Loopback, local, lamp.addr, SHORT).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].did, found[0].addr), (25, lamp.addr));
    // 正式使用的規則不接受本機位址的回覆
    let refused = scan_one(Reach::Lan, local, lamp.addr, SHORT).unwrap();
    assert_eq!(refused.len(), 0);
}
