//! 給使用者看的診斷：每部裝置的狀態改變時一行，只含產品名稱、狀態與電量或原因。
//! 不含裝置路徑、序號、位址，也不含使用者自訂的名稱。

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt;

use crate::interface::{HidInterface, PlaceId};
use crate::registry::Entry;

/// 一部裝置目前的狀態。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// 讀到電量
    Read {
        percent: Option<u8>,
        charging: Option<bool>,
    },
    /// 沒有回應：可能睡著、關機或不在範圍內
    Silent,
    /// 收到報告，但內容不能採用
    Discarded,
    /// 接收器說裝置不在線上
    Away,
    /// 讀到的回覆不一致，可能與原廠軟體的查詢混在一起
    Muddled,
    /// 回答不符合預期
    Wrong,
    /// 多次回答不符，停用到重新插拔
    Stopped,
    /// 無法開啟或傳送
    Closed,
    /// 認得產品，但沒有唯一符合的集合；附上看到的集合
    NoPlace(String),
    /// 要開啟「嘗試讀取未實測的裝置」才會詢問
    NeedsSwitch,
}

impl Status {
    /// 同一種狀態：只有百分比改變時不算新的狀態。
    fn same_kind(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Read {
                    percent: a,
                    charging: c,
                },
                Self::Read {
                    percent: b,
                    charging: d,
                },
            ) => a.is_some() == b.is_some() && c == d,
            _ => self == other,
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { percent, charging } => {
                match percent {
                    Some(percent) => write!(f, "讀到電量 {percent}%")?,
                    None => f.write_str("電量未知")?,
                }
                f.write_str(match charging {
                    Some(true) => "，充電中",
                    Some(false) => "，使用電池",
                    None => "",
                })
            }
            Self::Silent => {
                f.write_str("沒有回應或沒有收到報告（可能睡眠、關機或不在範圍內），稍後再試")
            }
            Self::Discarded => f.write_str("收到報告，但內容不能採用，稍後再試"),
            Self::Away => f.write_str("裝置不在線上，稍後再試"),
            Self::Muddled => f.write_str("兩次讀數不一致（可能與原廠軟體同時使用），稍後再試"),
            Self::Wrong => f.write_str("回答不符合預期，稍後再試"),
            Self::Stopped => f.write_str("多次回答不符合預期，停用到重新插拔"),
            Self::Closed => f.write_str("無法開啟或傳送，稍後再試"),
            Self::NoPlace(found) => write!(f, "找不到符合的通道，看到 {found}"),
            Self::NeedsSwitch => f.write_str("預設不詢問，要開啟「嘗試讀取未實測的裝置」"),
        }
    }
}

type Unit = (Option<PlaceId>, u16, u16);

/// 記住每部裝置最近的狀態，只留下有改變的。
#[derive(Default)]
pub struct Notebook {
    last: HashMap<(Unit, &'static str), Status>,
    changes: Vec<String>,
}

impl Notebook {
    /// 記下一部裝置的狀態。
    pub fn note(&mut self, unit: Unit, entry: &Entry, status: Status) {
        let known = self.last.get(&(unit, entry.name));
        if known.is_none_or(|last| !last.same_kind(&status)) {
            let name = format!("{} {}", entry.brand, entry.name);
            self.changes.push(format!("{}：{status}", name.trim()));
            self.last.insert((unit, entry.name), status);
        }
    }

    /// 忘記已經拔除的裝置，重新插上時再寫一次。
    pub fn keep(&mut self, interfaces: &[HidInterface]) {
        self.last.retain(|(unit, _), _| {
            interfaces
                .iter()
                .any(|hid| (hid.place, hid.vendor, hid.product) == *unit)
        });
    }

    /// 取走尚未寫出的改變。
    pub fn take(&mut self) -> Vec<String> {
        std::mem::take(&mut self.changes)
    }
}

/// 一部裝置的所有集合：usage 與報告長度，用來回報為什麼對不上。
pub fn describe<'a>(hids: impl Iterator<Item = &'a HidInterface>) -> String {
    let mut all: Vec<String> = hids
        .map(|hid| {
            format!(
                "{:04X}:{:04X} 輸入 {} 輸出 {}",
                hid.usage_page, hid.usage, hid.input_len, hid.output_len
            )
        })
        .collect();
    all.sort();
    all.join("、")
}
