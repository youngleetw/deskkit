//! 測試用的假連線：依收到的要求回覆，時間由等待推進。每個送出的訊框都要在允許清單上。

use std::collections::VecDeque;

use super::frame::{ALLOWED, Frame};
use super::{Stream, StreamError};

pub(super) fn hex(text: &str) -> Vec<u8> {
    text.split_whitespace()
        .map(|pair| u8::from_str_radix(pair, 16).expect("十六進位"))
        .collect()
}

/// 測試的裝置：看到要求後要送回的內容。
type Device = Box<dyn FnMut(&[u8]) -> Vec<Vec<u8>>>;

#[derive(Default)]
pub(super) struct FakeStream {
    pub(super) now: u64,
    pub(super) sent: Vec<Vec<u8>>,
    pub(super) queue: VecDeque<Vec<u8>>,
    pub(super) device: Option<Device>,
    /// `read` 依序回傳的數值
    pub(super) reads: VecDeque<Vec<u8>>,
    /// 佇列空了以後連線關閉
    pub(super) closes: bool,
}

impl FakeStream {
    pub(super) fn push(&mut self, bytes: &[u8]) {
        self.queue.push_back(bytes.to_vec());
    }

    /// 一連上就收到這些訊框。
    pub(super) fn saying(frames: &[&str]) -> Self {
        Self {
            queue: frames.iter().map(|text| hex(text)).collect(),
            ..Self::default()
        }
    }

    /// 依要求回覆。
    pub(super) fn answering(device: impl FnMut(&[u8]) -> Vec<Vec<u8>> + 'static) -> Self {
        Self {
            device: Some(Box::new(device)),
            ..Self::default()
        }
    }

    /// 固定的問答；沒有列出的要求不回覆。
    pub(super) fn script(pairs: &[(&str, &[&str])]) -> Self {
        let pairs: Vec<(Vec<u8>, Vec<Vec<u8>>)> = pairs
            .iter()
            .map(|(ask, replies)| (hex(ask), replies.iter().map(|text| hex(text)).collect()))
            .collect();
        Self::answering(move |ask| {
            pairs
                .iter()
                .find(|(known, _)| known == ask)
                .map(|(_, replies)| replies.clone())
                .unwrap_or_default()
        })
    }
}

impl Stream for FakeStream {
    fn now_ms(&self) -> u64 {
        self.now
    }

    fn send(&mut self, frame: &Frame) -> Result<(), StreamError> {
        let bytes = frame.bytes();
        assert!(
            ALLOWED.iter().any(|allowed| hex(allowed) == bytes),
            "送出清單以外的訊框 {bytes:02X?}"
        );
        self.sent.push(bytes.to_vec());
        if let Some(device) = &mut self.device {
            self.queue.extend(device(bytes));
        }
        Ok(())
    }

    fn receive(&mut self, wait_ms: u64) -> Result<Option<Vec<u8>>, StreamError> {
        if let Some(bytes) = self.queue.pop_front() {
            self.now += 5;
            return Ok(Some(bytes));
        }
        if self.closes {
            return Err(StreamError::Closed);
        }
        self.now += wait_ms;
        Ok(None)
    }

    fn pause(&mut self, ms: u64) -> Result<(), StreamError> {
        self.now += ms;
        Ok(())
    }

    fn read(&mut self) -> Result<Vec<u8>, StreamError> {
        self.reads.pop_front().ok_or(StreamError::Closed)
    }
}

/// 各部位的電量與充電狀態。
pub(super) fn parts(reading: &crate::Reading) -> Vec<(Option<u8>, Option<bool>)> {
    reading
        .parts
        .iter()
        .map(|p| (p.percent, p.charging))
        .collect()
}
