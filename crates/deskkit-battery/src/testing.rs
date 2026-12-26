//! 測試用的假裝置：照腳本比對送出的位元組並回覆，時間只在等待時前進。

use std::collections::VecDeque;

use crate::frames::Action;
use crate::interface::{Bus, HidInterface};
use crate::link::{Link, LinkError, LinkResult};
use crate::reading::{Reading, SlotState, State};
use crate::registry::{self, Entry, Scene};

enum Step {
    /// 送出這份報告後收到的輸入報告
    Send(Vec<u8>, Vec<Vec<u8>>),
    /// 寫入這份 feature 報告
    SetFeature(Vec<u8>),
    /// 讀取這個報告 ID 得到的內容
    Fetch(u8, Vec<u8>),
}

#[derive(Default)]
pub struct Script {
    now: u64,
    queue: VecDeque<Vec<u8>>,
    late: VecDeque<Vec<u8>>,
    steps: VecDeque<Step>,
    sent: Vec<Vec<u8>>,
    /// 對裝置做過的所有動作，供允許清單核對
    actions: Vec<Action>,
}

impl Script {
    pub fn new() -> Self {
        Self::default()
    }

    /// 發問之前就在佇列裡的舊報告。
    pub fn queued(mut self, report: &[u8]) -> Self {
        self.queue.push_back(report.to_vec());
        self
    }

    /// 舊報告清空之後才到、不是自己問來的報告。
    pub fn arriving(mut self, report: &[u8]) -> Self {
        self.late.push_back(report.to_vec());
        self
    }

    pub fn expect(mut self, request: &[u8], replies: &[&[u8]]) -> Self {
        let replies = replies.iter().map(|r| r.to_vec()).collect();
        self.steps.push_back(Step::Send(request.to_vec(), replies));
        self
    }

    pub fn expect_feature(mut self, request: &[u8]) -> Self {
        self.steps.push_back(Step::SetFeature(request.to_vec()));
        self
    }

    pub fn fetch(mut self, id: u8, report: &[u8]) -> Self {
        self.steps.push_back(Step::Fetch(id, report.to_vec()));
        self
    }

    pub fn sent(&self) -> &[Vec<u8>] {
        &self.sent
    }

    pub fn finished(&self) {
        assert_eq!(self.steps.len(), 0, "{} 個步驟沒有發生", self.steps.len());
    }

    fn write(&mut self, report: &[u8]) -> LinkResult<()> {
        self.actions.push(Action::Output(report.to_vec()));
        self.sent.push(report.to_vec());
        match self.steps.pop_front() {
            Some(Step::Send(expected, replies)) => {
                assert_eq!(report, expected.as_slice(), "送出的報告不符");
                self.queue.extend(replies);
                Ok(())
            }
            // 腳本結束後的重試視為沒有回應
            None => Ok(()),
            Some(_) => unreachable!("腳本預期的是另一種動作"),
        }
    }

    fn read(&mut self, id: u8) -> LinkResult<Vec<u8>> {
        match self.steps.pop_front() {
            Some(Step::Fetch(expected, report)) => {
                assert_eq!(id, expected, "讀取的報告 ID 不符");
                Ok(report)
            }
            None => Err(LinkError::Failed),
            Some(_) => unreachable!("腳本預期的是另一種動作"),
        }
    }
}

impl Link for Script {
    fn now_ms(&self) -> u64 {
        self.now
    }

    fn renew(&mut self, _budget_ms: u64) {}

    fn pause(&mut self, ms: u64) -> LinkResult<()> {
        self.now += ms;
        Ok(())
    }

    fn send(&mut self, report: &[u8]) -> LinkResult<()> {
        self.write(report)
    }

    fn send_control(&mut self, report: &[u8]) -> LinkResult<()> {
        self.write(report)
    }

    fn receive(&mut self, wait_ms: u64) -> LinkResult<Option<Vec<u8>>> {
        if let Some(report) = self.queue.pop_front() {
            return Ok(Some(report));
        }
        if wait_ms > 0 {
            if let Some(report) = self.late.pop_front() {
                return Ok(Some(report));
            }
        }
        self.now += wait_ms;
        Ok(None)
    }

    fn set_feature(&mut self, report: &[u8]) -> LinkResult<()> {
        self.actions.push(Action::Feature(report.to_vec()));
        self.sent.push(report.to_vec());
        match self.steps.pop_front() {
            Some(Step::SetFeature(expected)) => {
                assert_eq!(report, expected.as_slice(), "寫入的 feature 報告不符");
                Ok(())
            }
            None => Err(LinkError::Failed),
            Some(_) => unreachable!("腳本預期的是另一種動作"),
        }
    }

    fn get_feature(&mut self, id: u8) -> LinkResult<Vec<u8>> {
        self.actions.push(Action::ReadFeature(id));
        self.read(id)
    }

    fn get_input(&mut self, id: u8) -> LinkResult<Vec<u8>> {
        self.actions.push(Action::ReadInput(id));
        self.read(id)
    }
}

/// 對照表中的一項（同一個 PID 有多項時取第 `nth` 項）。
pub fn entry(vendor: u16, product: u16, nth: usize) -> &'static Entry {
    registry::entries()
        .iter()
        .filter(|e| e.vendor == vendor && e.product == product)
        .nth(nth)
        .expect("對照表沒有這部裝置")
}

/// 以腳本扮演對照表中的裝置。
pub fn read_as(vendor: u16, product: u16, link: &mut Script) -> Vec<SlotState> {
    read_on(vendor, product, Bus::Usb, &[], link)
}

pub fn read_on(
    vendor: u16,
    product: u16,
    bus: Bus,
    output_ids: &[u8],
    link: &mut Script,
) -> Vec<SlotState> {
    let entry = entry(vendor, product, 0);
    read_entry(entry, bus, output_ids, link)
}

pub fn read_entry(
    entry: &'static Entry,
    bus: Bus,
    output_ids: &[u8],
    link: &mut Script,
) -> Vec<SlotState> {
    let scene = Scene {
        entry,
        bus,
        output_ids,
        feature_ids: &[],
        fresh: true,
        last: None,
        try_unverified: true,
        full: false,
    };
    let states = entry.read(link, &scene).expect("收發失敗");
    crate::frames::check(entry, &link.actions);
    states
}

/// 只有一個讀數時取出它。
pub fn only(states: Vec<SlotState>) -> Reading {
    assert_eq!(states.len(), 1, "{states:?}");
    match states.into_iter().next().map(|s| s.state) {
        Some(State::Level(reading)) => reading,
        other => unreachable!("沒有讀到電量：{other:?}"),
    }
}

/// 只有一個狀態時取出它。
pub fn state(states: Vec<SlotState>) -> State {
    assert_eq!(states.len(), 1, "{states:?}");
    states.into_iter().next().expect("一個狀態").state
}

/// 測試用的 HID 集合。
pub fn interface(vendor: u16, product: u16, page: u16, usage: u16) -> HidInterface {
    HidInterface {
        vendor,
        product,
        usage_page: page,
        usage,
        ..HidInterface::default()
    }
}

/// 補零到指定長度。
pub fn padded(bytes: &[u8], len: usize) -> Vec<u8> {
    let mut out = bytes.to_vec();
    out.resize(len.max(bytes.len()), 0);
    out
}
