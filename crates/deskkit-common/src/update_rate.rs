//! 「更新速度」：系統數字多久採集一次（全域設定）。

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

/// 更新速度；沒有這項設定或內容看不懂時為 [`Self::Standard`]。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateRate {
    /// 省電：每 2 秒
    Saver,
    /// 標準：每秒
    #[default]
    Standard,
    /// 較快：每 0.5 秒
    Fast,
}

impl UpdateRate {
    /// 全部選項，由慢到快（分段控制的順序）。
    pub const ALL: [Self; 3] = [Self::Saver, Self::Standard, Self::Fast];
    /// 各選項的名稱，順序同 [`Self::ALL`]。
    pub const LABELS: [&'static str; 3] = ["省電", "標準", "較快"];

    /// 兩次採集之間的毫秒數。
    #[must_use]
    pub const fn period_ms(self) -> u32 {
        match self {
            Self::Saver => 2_000,
            Self::Standard => 1_000,
            Self::Fast => 500,
        }
    }

    /// 在 [`Self::ALL`] 中的位置。
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// 由 [`Self::ALL`] 中的位置取得；超出範圍時為預設值。
    #[must_use]
    pub fn from_index(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_map_to_their_position_and_period() {
        let periods = UpdateRate::ALL.map(UpdateRate::period_ms);
        assert_eq!(periods, [2_000, 1_000, 500]);
        for rate in UpdateRate::ALL {
            assert_eq!(UpdateRate::from_index(rate.index()), rate);
        }
        assert_eq!(UpdateRate::from_index(9), UpdateRate::Standard);
    }
}
