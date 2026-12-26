//! 測試：這個 crate 能送給裝置的每一份報告，都必須在 `allowed_frames.txt` 裡。
//!
//! 清單以協定（含連線方式）分行，列出允許的動作：
//! - `O` 輸出報告、`F` 寫入 feature 報告，後面是內容；結尾的 `00` 省略，`00*5` 為
//!   連續五個 `00`，`..` 為任意位元組
//! - `G` 讀取 feature 報告、`I` 以控制管道讀取輸入報告，後面是報告 ID
//!
//! 來源有兩個：每個單元測試的問答，以及以多種假回覆推動對照表中每一部裝置。
//! 新增或修改協定時，設定 `DESKKIT_FRAMES_OUT=檔案路徑` 執行測試，會把送出的內容寫進該檔
//! 而不核對；逐項與規格比對之後才能加進清單。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::LazyLock;

use crate::interface::Bus;
use crate::link::{Link, LinkError, LinkResult};
use crate::reading::{SlotState, State};
use crate::registry::{Entry, Scene, entries};

/// 對裝置做的一個動作。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Action {
    Output(Vec<u8>),
    Feature(Vec<u8>),
    ReadFeature(u8),
    ReadInput(u8),
}

impl Action {
    fn text(&self) -> String {
        let (kind, bytes) = match self {
            Self::Output(bytes) => ("O", bytes.as_slice()),
            Self::Feature(bytes) => ("F", bytes.as_slice()),
            Self::ReadFeature(id) => return format!("G {id:02X}"),
            Self::ReadInput(id) => return format!("I {id:02X}"),
        };
        let used = bytes.iter().rposition(|b| *b != 0).map_or(1, |at| at + 1);
        let mut text = kind.to_string();
        for byte in &bytes[..used.min(bytes.len())] {
            let _ = write!(text, " {byte:02X}");
        }
        text
    }
}

fn key(entry: &Entry) -> String {
    format!("{:?} {:?}", entry.protocol, entry.by)
}

/// 展開 `00*5` 這種寫法。
fn spread(frame: &'static str) -> Vec<&'static str> {
    let mut all = Vec::new();
    for token in frame.split(' ') {
        let (byte, count) = token.split_once('*').unwrap_or((token, "1"));
        let count = count.parse().expect("次數");
        all.extend(std::iter::repeat_n(byte, count));
    }
    all
}

type Allowed = BTreeMap<&'static str, Vec<Vec<&'static str>>>;

static ALLOWED: LazyLock<Allowed> = LazyLock::new(|| {
    let mut all = Allowed::new();
    for line in include_str!("allowed_frames.txt").lines() {
        let Some((key, frames)) = line.rsplit_once(": ") else {
            continue;
        };
        if line.starts_with('#') {
            continue;
        }
        let frames = frames.split(" | ").map(spread);
        all.entry(key).or_default().extend(frames);
    }
    all
});

fn is_allowed(key: &str, action: &str) -> bool {
    let got: Vec<&str> = action.split(' ').collect();
    let same = |want: &Vec<&str>| {
        // 省略的結尾一律是 00；`..` 也包含 00
        let len = want.len().max(got.len());
        (0..len).all(|at| {
            let want = want.get(at).copied().unwrap_or("00");
            want == ".." || want == got.get(at).copied().unwrap_or("00")
        })
    };
    ALLOWED.get(key).is_some_and(|all| all.iter().any(same))
}

/// 核對一次問答中的所有動作。
pub fn check(entry: &Entry, actions: &[Action]) {
    let key = key(entry);
    if let Some(path) = std::env::var_os("DESKKIT_FRAMES_OUT") {
        use std::io::Write as _;
        let mut file = std::fs::File::options()
            .create(true)
            .append(true)
            .open(path)
            .expect("輸出檔");
        let lines: BTreeSet<String> = actions
            .iter()
            .map(|a| format!("{key}: {}\n", a.text()))
            .collect();
        let text: String = lines.into_iter().collect();
        file.write_all(text.as_bytes()).expect("寫入");
        return;
    }
    for action in actions {
        let text = action.text();
        assert!(is_allowed(&key, &text), "不在允許清單：{key}: {text}");
    }
}

/// 裝置回答的方式。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answers {
    Nothing,
    Zeros,
    Ones,
    /// 照著問題回答，其餘位元組由種子決定
    Echo(u32),
}

struct Probe {
    now: u64,
    answers: Answers,
    last: Vec<u8>,
    owed: u32,
    noise: u32,
    actions: Vec<Action>,
}

impl Probe {
    fn new(answers: Answers) -> Self {
        Self {
            now: 0,
            answers,
            last: Vec::new(),
            owed: 0,
            noise: match answers {
                Answers::Echo(seed) => seed.wrapping_mul(0x9E37_79B9) | 1,
                _ => 1,
            },
            actions: Vec::new(),
        }
    }

    fn random(&mut self) -> u32 {
        self.noise ^= self.noise << 13;
        self.noise ^= self.noise >> 17;
        self.noise ^= self.noise << 5;
        self.noise
    }

    fn asked(&mut self, report: &[u8]) {
        self.last = report.to_vec();
        self.owed = 6;
    }

    fn answer(&mut self) -> Vec<u8> {
        match self.answers {
            Answers::Nothing => Vec::new(),
            Answers::Zeros => vec![0; 65],
            Answers::Ones => vec![1; 65],
            Answers::Echo(_) => {
                let len = [8, 17, 20, 32, 33, 64, 65][self.random() as usize % 7];
                let mut r = self.last.clone();
                r.resize(len, 0);
                for (at, value) in r.iter_mut().enumerate() {
                    let roll = self.random();
                    let common = [0, 1, 2, 3, 50, 0xA1][roll as usize % 6];
                    if roll >> 8 & 3 == 0 || (at >= self.last.len() && roll >> 8 & 1 == 0) {
                        *value = common;
                    }
                }
                r
            }
        }
    }
}

impl Link for Probe {
    fn now_ms(&self) -> u64 {
        self.now
    }
    fn renew(&mut self, _budget_ms: u64) {}
    fn pause(&mut self, ms: u64) -> LinkResult<()> {
        self.now += ms;
        if self.now > 60_000 {
            return Err(LinkError::OutOfTime);
        }
        Ok(())
    }
    fn send(&mut self, report: &[u8]) -> LinkResult<()> {
        self.actions.push(Action::Output(report.to_vec()));
        self.asked(report);
        Ok(())
    }
    fn send_control(&mut self, report: &[u8]) -> LinkResult<()> {
        self.send(report)
    }
    fn receive(&mut self, wait_ms: u64) -> LinkResult<Option<Vec<u8>>> {
        if self.owed > 0 && self.answers != Answers::Nothing && wait_ms > 0 {
            self.owed -= 1;
            return Ok(Some(self.answer()));
        }
        self.pause(wait_ms)?;
        Ok(None)
    }
    fn set_feature(&mut self, report: &[u8]) -> LinkResult<()> {
        self.actions.push(Action::Feature(report.to_vec()));
        self.asked(report);
        Ok(())
    }
    fn get_feature(&mut self, id: u8) -> LinkResult<Vec<u8>> {
        self.actions.push(Action::ReadFeature(id));
        self.pause(1)?;
        match self.answers {
            Answers::Nothing => Err(LinkError::Failed),
            _ => Ok(self.answer()),
        }
    }
    fn get_input(&mut self, id: u8) -> LinkResult<Vec<u8>> {
        self.actions.push(Action::ReadInput(id));
        self.pause(1)?;
        match self.answers {
            Answers::Nothing => Err(LinkError::Failed),
            _ => Ok(self.answer()),
        }
    }
}

fn probe(
    entry: &'static Entry,
    answers: Answers,
    try_unverified: bool,
) -> (Vec<Action>, Vec<SlotState>, u64) {
    let mut link = Probe::new(answers);
    // 需要使用者另外同意的完整方式也一併核對
    let full = matches!(answers, Answers::Echo(seed) if seed % 2 == 0);
    let scene = Scene {
        entry,
        bus: Bus::Usb,
        output_ids: &[],
        feature_ids: &[],
        fresh: true,
        last: None,
        try_unverified,
        full,
    };
    let states = entry.read(&mut link, &scene).unwrap_or_default();
    (link.actions, states, link.now)
}

/// 每一部列出的裝置、多種回覆：送出的每一份報告都在清單內，被動裝置什麼都不送。
#[test]
fn every_frame_for_every_device_is_on_the_list() {
    let mut per_device: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for entry in entries() {
        let device = format!("{:04X}:{:04X} {}", entry.vendor, entry.product, key(entry));
        let ways = [Answers::Nothing, Answers::Zeros, Answers::Ones]
            .into_iter()
            .chain((0..60).map(Answers::Echo));
        for answers in ways {
            let (actions, _, took) = probe(entry, answers, true);
            assert!(took <= 60_100, "{device} 等了 {took} 毫秒");
            check(entry, &actions);
            // 部分裝置在開關打開後才會主動詢問
            let silent = !entry.is_passive() || probe(entry, answers, false).0.is_empty();
            assert!(silent, "{device}");
            per_device
                .entry(device.clone())
                .or_default()
                .extend(actions.iter().map(Action::text));
        }
    }
    for (device, frames) in &per_device {
        println!("{device}: {}", Vec::from_iter(frames.clone()).join(" | "));
    }
}

/// 只有 0 的回覆不是「電量 0%」。
#[test]
fn blank_answers_are_never_zero_percent() {
    for entry in entries() {
        for answers in [Answers::Nothing, Answers::Zeros] {
            for one in probe(entry, answers, true).1 {
                let empty = matches!(&one.state, State::Level(r) if r.percent == Some(0));
                assert!(
                    !empty,
                    "{:04X}:{:04X} {}",
                    entry.vendor, entry.product, entry.name
                );
            }
        }
    }
}
