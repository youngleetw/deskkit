//! 給使用者看的診斷：每部裝置的狀態改變時一行，只含產品名稱、狀態與電量或原因。
//! 不含裝置路徑、序號、位址，也不含使用者自訂的名稱。

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::fmt;

use crate::interface::{HidInterface, PlaceId};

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
    /// 這種連線方式不提供電量，永遠不詢問；附上給使用者的說明
    Unavailable(&'static str),
    /// 有回答，但不肯提供電量；附上回答的前 12 個位元組
    Refused([u8; 12]),
    /// 認得這個接收器，但不知道接的是哪一款裝置，還不能讀取
    Unsupported,
    /// 名稱分不出品牌：要使用者說明是不是 PMO 鍵盤
    AsksModel,
    /// 鍵盤正接著充電線，由那一邊讀取
    OnCable,
    /// 不久前才讀取過，還不到下一次
    Paused,
    /// 接的是另一款裝置
    Foreign,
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
            (Self::Refused(_), Self::Refused(_)) => true,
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
            Self::Unavailable(hint) => f.write_str(hint),
            Self::Refused(_) => f.write_str("有回應，但拒絕提供電量，稍後再試"),
            Self::Unsupported => f.write_str(Why::Unsupported.text()),
            Self::AsksModel => f.write_str("不知道是不是 PMO 鍵盤，等使用者說明才詢問"),
            Self::OnCable => f.write_str(Why::OnCable.text()),
            Self::Paused => f.write_str(Why::Paused.text()),
            Self::Foreign => f.write_str(Why::Foreign.text()),
            Self::NeedsSwitch => f.write_str("預設不詢問，要開啟「嘗試讀取未實測的裝置」"),
        }
    }
}

/// 認得的裝置現在沒有讀數的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// 還沒有人實測過，要先開啟「嘗試讀取未實測的裝置」
    NeedsSwitch,
    /// 沒有回應
    Silent,
    /// 接收器說裝置不在線上
    Away,
    /// 無法開啟：通常是原廠程式正在使用
    Closed,
    /// 報告長度或編號與預期不同，沒有可以使用的通道
    NoPlace,
    /// 收到的內容不能採用
    Unclear,
    /// 多次回答不符，停用到重新插拔
    Stopped,
    /// 裝置有回應，但沒有送出電量
    NoLevel,
    /// 這種連線方式不提供電量；附上該怎麼做
    Unavailable(&'static str),
    /// 有回答，但不肯提供電量
    Refused,
    /// 認得接收器，但還不能讀取
    Unsupported,
    /// 要使用者說明是哪一種裝置
    AsksModel,
    /// 正接著充電線
    OnCable,
    /// 不久前才讀取過
    Paused,
    /// 接的是另一款裝置
    Foreign,
}

impl Why {
    /// 給人看的說法。
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::NeedsSwitch => "認得，但還沒有人實測過",
            Self::Silent => "沒有回應（關機或睡眠）",
            Self::Away => "裝置不在線上",
            Self::Closed => "被原廠程式占用，或無法開啟",
            Self::NoPlace => "找不到符合的通道（報告長度或編號和預期不同）",
            Self::Unclear => "收到回答，但內容不能採用，稍後再試",
            Self::Stopped => "多次回答不符合預期，重新插拔後再試",
            Self::NoLevel => "有回應，但沒有送出電量",
            Self::Unavailable(hint) => hint,
            Self::Refused => "有回應，但拒絕提供電量",
            Self::Unsupported => "認得這個接收器，但還不能讀取電量",
            Self::AsksModel => "這個接收器也用在其他品牌的鍵盤",
            Self::OnCable => "鍵盤接著充電線，由充電線讀取",
            Self::Paused => "不久前才讀取過，還沒到下一次",
            Self::Foreign => "接收器說接的不是 PMO 鍵盤，不讀取",
        }
    }
}

/// 認得、但現在沒有讀數的裝置。只給畫面顯示，不寫進記錄或報告。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    /// 產品名稱
    pub name: String,
    /// 原因
    pub why: Why,
}

impl Status {
    /// 沒有讀數的原因；讀得到時為 `None`。
    pub const fn why(&self) -> Option<Why> {
        Some(match self {
            Self::Read { .. } => return None,
            Self::Silent => Why::Silent,
            Self::Discarded | Self::Muddled | Self::Wrong => Why::Unclear,
            Self::Away => Why::Away,
            Self::Stopped => Why::Stopped,
            Self::Closed => Why::Closed,
            Self::NoPlace(_) => Why::NoPlace,
            Self::NeedsSwitch => Why::NeedsSwitch,
            Self::Unavailable(hint) => Why::Unavailable(hint),
            Self::Refused(_) => Why::Refused,
            Self::Unsupported => Why::Unsupported,
            Self::AsksModel => Why::AsksModel,
            Self::OnCable => Why::OnCable,
            Self::Paused => Why::Paused,
            Self::Foreign => Why::Foreign,
        })
    }

    /// 這次沒有詢問這部裝置。
    const fn is_unasked(&self) -> bool {
        matches!(
            self,
            Self::NoPlace(_)
                | Self::NeedsSwitch
                | Self::Unavailable(_)
                | Self::Unsupported
                | Self::AsksModel
                | Self::OnCable
        )
    }
}

/// 一部裝置：所在位置、廠商與產品。
pub type Unit = (Option<PlaceId>, u16, u16);
/// 裝置拒絕提供電量時的回答，只在使用者複製清單時列出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// 廠商 ID 與產品 ID
    pub id: (u16, u16),
    /// 回答的前 12 個位元組，不含報告 ID
    pub reply: [u8; 12],
}

/// 記住每部裝置最近的狀態，只留下有改變的。
#[derive(Default)]
pub struct Notebook {
    last: HashMap<(Unit, String), Status>,
    changes: Vec<String>,
}

impl Notebook {
    /// 記下一部裝置的狀態。
    pub fn note(&mut self, unit: Unit, name: &str, status: Status) {
        // 開關或集合改變之後，另一個項目先前的「沒有詢問」不再成立
        self.last.retain(|(other, known), last| {
            *other != unit || known == name || !(last.is_unasked() || status.is_unasked())
        });
        let key = (unit, name.to_string());
        if (self.last.get(&key)).is_none_or(|last| !last.same_kind(&status)) {
            self.changes.push(format!("{name}：{status}"));
        }
        self.last.insert(key, status);
    }

    /// 這個名稱目前的狀態。
    pub fn status(&self, name: &str) -> Option<&Status> {
        let found = self.last.iter().find(|((_, known), _)| known == name);
        found.map(|(_, status)| status)
    }

    /// 接著充電線的 PMO 鍵盤是否拒絕提供電量，或沒有回答（切在 2.4G 或藍牙）。
    pub fn cable_refuses(&self) -> bool {
        self.last.iter().any(|((unit, _), status)| {
            unit.1 == 0x36B0
                && crate::odm::qmk::PMO_CABLES.contains(&unit.2)
                && matches!(status, Status::Refused(_) | Status::Silent)
        })
    }

    /// 忘記這個名稱：使用者改變了選擇，先前的狀態不再成立。
    pub fn forget(&mut self, name: &str) {
        self.last.retain(|(_, known), _| known != name);
    }

    /// 目前拒絕提供電量的裝置與它們的回答。
    pub fn refusals(&self) -> Vec<Refusal> {
        let refusal = |((unit, _), status): (&(Unit, String), &Status)| match status {
            Status::Refused(reply) => Some(Refusal {
                id: (unit.1, unit.2),
                reply: *reply,
            }),
            _ => None,
        };
        self.last.iter().filter_map(refusal).collect()
    }

    /// 忘記已經拔除的裝置，重新插上時再寫一次。
    pub fn keep(&mut self, interfaces: &[HidInterface]) {
        self.last.retain(|(unit, _), _| {
            interfaces
                .iter()
                .any(|hid| (hid.place, hid.vendor, hid.product) == *unit)
        });
    }

    /// 目前沒有讀數的裝置；`shown` 為畫面上已經有電量的裝置。同名同原因的只列一次。
    pub fn unread(&self, shown: impl Fn(&Unit) -> bool) -> Vec<Unread> {
        let has_level = |unit: &Unit, status: &Status| shown(unit) || status.why().is_none();
        let read: HashSet<&str> = self
            .last
            .iter()
            .filter(|((unit, _), status)| has_level(unit, status))
            .map(|((_, name), _)| name.as_str())
            .collect();
        let mut list: Vec<Unread> = self
            .last
            .iter()
            // 同一款產品以另一種方式（充電線、接收器）讀得到時也不列
            .filter(|((unit, name), _)| !shown(unit) && !read.contains(name.as_str()))
            .filter_map(|((_, name), status)| {
                Some(Unread {
                    name: name.clone(),
                    why: status.why()?,
                })
            })
            .collect();
        list.sort_by(|a, b| (&a.name, a.why.text()).cmp(&(&b.name, b.why.text())));
        list.dedup();
        list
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
