//! 無線裝置電量的細項：左右耳與充電盒、讀數是否已經過時，以及讀取方式的查證程度。
//!
//! 全部是選填：沒有這些資訊的裝置以
//! [`WirelessDeviceBattery::percent`](crate::WirelessDeviceBattery::percent) 作為主要數值。

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

use crate::WirelessDeviceBattery;

/// 分開回報電量的部位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatteryPartKind {
    /// 左耳
    Left,
    /// 右耳
    Right,
    /// 其中一耳，來源沒有可靠地說明是哪一邊
    Bud,
    /// 充電盒
    Case,
}

/// 單一部位的電量；`None` 代表裝置沒有回報。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatteryPart {
    /// 部位
    pub kind: BatteryPartKind,
    /// 電量百分比 (`0..=100`)
    pub percent: Option<u8>,
    /// 是否充電中
    pub charging: Option<bool>,
}

/// 讀取方式的查證程度。DeskKit 自己沒有在任何一部廠商裝置上實機驗證過。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatteryEvidence {
    /// 只在單一專案觀察到，沒有公開資料佐證
    Observed,
    /// 至少一個獨立的公開驅動程式有相同做法
    Independent,
    /// 公開規格或作業系統提供
    #[default]
    Specified,
}

/// 無線裝置電量的細項。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirelessBatteryDetails {
    /// 左右耳與充電盒；單一電池的裝置為空
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<BatteryPart>,
    /// 裝置睡眠或沒有回應時沿用的舊讀數，是在這個時間（UNIX 毫秒）讀到的；目前的讀數為 `None`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_since_ms: Option<u64>,
    /// 來源沒有說明是否充電中（此時 `charging` 為 `false`）
    #[serde(default)]
    pub charging_unknown: bool,
    /// 讀取方式的查證程度
    #[serde(default)]
    pub evidence: BatteryEvidence,
}

impl WirelessDeviceBattery {
    /// 指定部位的電量；裝置沒有分開回報時為 `None`。
    #[must_use]
    pub fn part(&self, kind: BatteryPartKind) -> Option<BatteryPart> {
        let parts = &self.details.as_ref()?.parts;
        parts.iter().find(|part| part.kind == kind).copied()
    }

    /// 沿用的舊讀數是幾秒前讀到的；目前的讀數為 `None`。
    #[must_use]
    pub fn age_secs(&self, now_unix_ms: u64) -> Option<u64> {
        let since = self.details.as_ref()?.old_since_ms?;
        Some(now_unix_ms.saturating_sub(since) / 1_000)
    }

    /// 來源沒有說明是否充電中。
    #[must_use]
    pub fn charging_unknown(&self) -> bool {
        self.details.as_ref().is_some_and(|d| d.charging_unknown)
    }
}
