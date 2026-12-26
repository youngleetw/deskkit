//! 協定讀到的電量與裝置狀態。

use deskkit_common::{
    BatteryEvidence, BatteryPart, BatteryPartKind, BatteryPrecision, WirelessDeviceKind,
};

use crate::interface::PlaceId;

/// 一次讀數。`None` 代表裝置沒有說明，不以猜測代替。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reading {
    /// 主要電量百分比
    pub percent: Option<u8>,
    /// 電量的精確程度
    pub precision: BatteryPrecision,
    /// 是否充電中（含接電已充飽）
    pub charging: Option<bool>,
    /// 左右耳與充電盒
    pub parts: Vec<BatteryPart>,
    /// 裝置自己回報的名稱
    pub name: Option<String>,
    /// 裝置自己回報的類型
    pub kind: Option<WirelessDeviceKind>,
    /// 裝置自己回報的識別碼，同一部裝置改用有線或無線時不變
    pub unit: Option<[u8; 4]>,
}

impl Reading {
    /// 百分比讀數；超過 100 視為沒有讀到。
    #[must_use]
    pub fn percent(percent: u8) -> Self {
        Self {
            percent: (percent <= 100).then_some(percent),
            ..Self::default()
        }
    }

    /// 只知道充電狀態，不知道電量。
    #[must_use]
    pub fn unknown_level(charging: Option<bool>) -> Self {
        Self {
            charging,
            ..Self::default()
        }
    }

    /// 由電壓或固定刻度換算，顯示為「約」。
    #[must_use]
    pub fn estimated(mut self) -> Self {
        self.precision = BatteryPrecision::Step;
        self
    }

    /// 只有「低／中／高」等級。
    #[must_use]
    pub fn as_word(mut self) -> Self {
        self.precision = BatteryPrecision::Level;
        self
    }

    /// 附上充電狀態。
    #[must_use]
    pub fn charging(mut self, charging: Option<bool>) -> Self {
        self.charging = charging;
        self
    }

    /// 由各部位組成：主要電量取沒有在充電的耳機中最低者，都在充電時取最低的耳機；
    /// 充電盒永遠不列入。
    #[must_use]
    pub fn from_parts(parts: Vec<BatteryPart>) -> Self {
        let buds = |charging_too: bool| {
            parts
                .iter()
                .filter(move |p| p.kind != BatteryPartKind::Case)
                .filter(move |p| charging_too || p.charging != Some(true))
                .filter_map(|p| p.percent.map(|percent| (percent, p.charging)))
                .min_by_key(|(percent, _)| *percent)
        };
        let headline = buds(false).or_else(|| buds(true));
        Self {
            percent: headline.map(|(percent, _)| percent),
            charging: headline.and_then(|(_, charging)| charging),
            parts,
            ..Self::default()
        }
    }
}

/// 建立一個部位；超過 100 視為沒有回報。
pub fn part(kind: BatteryPartKind, percent: u8, charging: Option<bool>) -> BatteryPart {
    BatteryPart {
        kind,
        percent: (percent <= 100).then_some(percent),
        charging,
    }
}

/// 一部裝置目前的狀態。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// 讀到了電量或充電狀態
    Level(Reading),
    /// 裝置明確表示關機、睡眠或沒有連上接收器
    Away,
    /// 沒有回應，或回應無法使用
    Silent,
    /// 收到了裝置主動送出的報告，但內容都不能採用（過渡狀態）
    Discarded,
    /// 原廠軟體同時在問答，分不出答案
    Muddled,
    /// 回覆了，但內容與規格不符：不是我們認識的裝置
    Unfit,
    /// 裝置表示自己醒著，卻不回答電量
    Mute,
    /// 回答了，但不肯提供電量；附上回答的前 12 個位元組（不含報告 ID），供使用者回報
    Refused([u8; 12]),
    /// 接收器說接的是另一款裝置：不再詢問，直到重新插拔
    Foreign,
}

impl State {
    /// 電量與充電狀態都沒有時視為沒有讀到。
    pub fn of(reading: Reading) -> Self {
        if reading.percent.is_none() && reading.charging.is_none() {
            Self::Silent
        } else {
            Self::Level(reading)
        }
    }

    /// 沒有回覆時為 [`State::Silent`]。
    pub fn or_silent(reading: Option<Reading>) -> Self {
        reading.map_or(Self::Silent, Self::of)
    }

    /// 單一裝置的結果。
    pub fn alone(self) -> Vec<SlotState> {
        vec![SlotState {
            slot: 0,
            state: self,
        }]
    }
}

/// 接收器上的一個位置與它的狀態；直接連接的裝置為位置 0。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotState {
    /// 位置
    pub slot: u8,
    /// 狀態
    pub state: State,
}

/// 讀數的來源，排在後面的較可信。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// `XInput` 的四段電量
    XInput,
    /// 標準 HID 電量欄位
    StandardHid,
    /// Windows 的藍牙電量屬性
    Bluetooth,
    /// 廠商協定
    Vendor,
    /// Apple 與 Beats 的藍牙廣播
    AppleBroadcast,
    /// 藍牙耳機的分耳電量（Fast Pair 或廠商的服務）
    Earbuds,
}

/// 某個來源看到的一部裝置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sighting {
    /// 來源
    pub source: Source,
    /// 顯示的連線方式
    pub label: &'static str,
    /// 所屬的實體裝置；同一個接收器上的裝置相同
    pub place: Option<PlaceId>,
    /// 接收器上的位置
    pub slot: u8,
    /// 名稱
    pub name: String,
    /// 類型
    pub kind: WirelessDeviceKind,
    /// 讀數；`percent` 必有值
    pub reading: Reading,
    /// 沿用的舊讀數是多久以前讀到的（毫秒）；目前的讀數為 `None`
    pub age_ms: Option<u64>,
    /// 是否經由充電線連接
    pub wired: bool,
    /// 對照表中的品牌與名稱；同一產品的有線與無線形式相同
    pub product: Option<(&'static str, &'static str)>,
    /// 查證程度
    pub evidence: BatteryEvidence,
}

/// `value` 佔 `full` 的百分比，四捨五入並限制在 0–100。
#[must_use]
pub fn share(value: u32, full: u32) -> u8 {
    if full == 0 {
        return 0;
    }
    let percent = (u64::from(value) * 100 + u64::from(full) / 2) / u64::from(full);
    u8::try_from(percent.min(100)).unwrap_or(100)
}

/// 固定刻度：第 `step` 格、每格 `size`%，超過 `top` 格視為沒有讀到。
pub fn steps(step: u8, size: u8, top: u8) -> Reading {
    if step > top {
        return Reading::default();
    }
    Reading::percent(step.saturating_mul(size).min(100)).estimated()
}

/// 單顆鋰電池的電壓換算成大略的電量，取到最接近的 10%。
///
/// 這是依一般電池常識自訂的三段直線，不是任何產品的對照表：充飽約 4.2 V；大部分電量在
/// 3.65–3.95 V 之間平緩下降；3.4 V 以下幾乎用盡。負載、溫度與充電都會使電壓偏移，
/// 只能當作估計。
pub fn cell_level(millivolts: u16) -> Reading {
    const BENDS: [(u32, u32); 4] = [(3_400, 0), (3_650, 10), (3_950, 75), (4_200, 100)];
    let now = u32::from(millivolts);
    let percent = BENDS
        .windows(2)
        .find(|part| now < part[1].0)
        .map_or(100, |part| {
            let ((from, low), (to, high)) = (part[0], part[1]);
            low + now.saturating_sub(from) * (high - low) / (to - from)
        });
    roughly(percent)
}

/// 粗略的估計值：取到最接近的 10%。
pub fn roughly(percent: u32) -> Reading {
    let tens = (percent.min(100) + 5) / 10 * 10;
    Reading::percent(u8::try_from(tens).unwrap_or(100)).estimated()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headline_is_the_lowest_bud_in_use_and_never_the_case() {
        use BatteryPartKind::{Case, Left, Right};
        let left_charging = Reading::from_parts(vec![
            part(Left, 40, Some(true)),
            part(Right, 70, Some(false)),
            part(Case, 5, Some(false)),
        ]);
        assert_eq!(left_charging.percent, Some(70));
        assert_eq!(left_charging.charging, Some(false));
        let both = Reading::from_parts(vec![
            part(Left, 80, Some(true)),
            part(Right, 70, Some(true)),
        ]);
        assert_eq!((both.percent, both.charging), (Some(70), Some(true)));
        let case_only = Reading::from_parts(vec![part(Left, 255, None), part(Case, 50, None)]);
        assert_eq!(case_only.percent, None);
    }

    #[test]
    fn cell_voltage_gives_coarse_estimates() {
        let at = |mv| cell_level(mv).percent;
        assert_eq!((at(0), at(3_400)), (Some(0), Some(0)));
        assert_eq!((at(3_650), at(3_850)), (Some(10), Some(50)));
        assert_eq!((at(4_200), at(u16::MAX)), (Some(100), Some(100)));
        let mut last = 0;
        for mv in 3_000..4_500 {
            let reading = cell_level(mv);
            assert_eq!(reading.precision, deskkit_common::BatteryPrecision::Step);
            let percent = reading.percent.expect("一定有估計值");
            assert!(percent % 10 == 0 && (last..=last + 10).contains(&percent));
            last = percent;
        }
        assert_eq!(roughly(250).percent, Some(100));
    }

    #[test]
    fn impossible_levels_are_unknown() {
        assert_eq!(Reading::percent(101).percent, None);
        assert_eq!(steps(5, 25, 4).percent, None);
        assert_eq!(State::of(Reading::percent(255)), State::Silent);
        assert_eq!(share(180, 255), 71);
        assert_eq!(share(1, 0), 0);
    }
}
