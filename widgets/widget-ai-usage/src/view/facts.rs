//! 由官方數值直接算出來的資訊：重置的時刻、這段時間過了多少、用量比時間快還是慢。
//!
//! 只做加減乘除，不預測之後的用量；缺少時段長度或重置時間時一律是 `None`，不顯示。

use deskkit_sdk::SemanticColor;
use deskkit_sdk::time::LocalDateTime;

use crate::data::{Quota, Window};

/// 用量與時間相差幾個百分點以內算是相當。
const EVEN_PCT: u8 = 10;
/// 時段過了幾個百分點以後才比較：剛開始時還看不出快慢。
const JUDGE_FROM_PCT: u8 = 5;

/// 用量與時間的比較。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pace {
    /// 時段剛開始，還不比較
    New,
    Slow,
    Even,
    Fast,
    /// 額度已經用完
    Spent,
}

impl Pace {
    pub const fn word(self) -> &'static str {
        match self {
            Self::New => "剛開始",
            Self::Slow => "還很夠",
            Self::Even => "剛好",
            Self::Fast => "用得快",
            Self::Spent => "已用完",
        }
    }

    pub const fn color(self) -> SemanticColor {
        match self {
            Self::New | Self::Slow | Self::Even => SemanticColor::Secondary,
            Self::Fast => SemanticColor::Warning,
            Self::Spent => SemanticColor::Danger,
        }
    }

    /// 需要注意時才加粗。
    pub const fn weight(self) -> u16 {
        match self {
            Self::New | Self::Slow | Self::Even => 500,
            Self::Fast | Self::Spent => 600,
        }
    }
}

/// 這段時間已經過了百分之幾：由時段長度與重置時間算出；資料對不起來時為 `None`。
pub fn elapsed_pct(quota: &Quota, now_ms: u64) -> Option<u8> {
    let Window::Seconds(length) = quota.window else {
        return None;
    };
    let left = quota.reset_s?.checked_sub(now_ms / 1_000)?;
    // 上游的長度偶爾差幾分鐘
    if left == 0 || left > length + length / 50 {
        return None;
    }
    u8::try_from(length.saturating_sub(left) * 100 / length.max(1)).ok()
}

pub fn pace(quota: &Quota, now_ms: u64) -> Option<Pace> {
    let elapsed = elapsed_pct(quota, now_ms)?;
    // 接近重置時差幾個百分點就差很多：剩下的額度不到剩下時間的四分之三也是用得快
    let left = |pct: u8| u16::from(100_u8.saturating_sub(pct));
    let short_by_quarter = left(quota.used_pct) * 4 < left(elapsed) * 3;
    Some(if quota.used_pct >= 100 {
        Pace::Spent
    } else if elapsed < JUDGE_FROM_PCT {
        Pace::New
    } else if quota.used_pct > elapsed.saturating_add(EVEN_PCT) || short_by_quarter {
        Pace::Fast
    } else if elapsed > quota.used_pct.saturating_add(EVEN_PCT) {
        Pace::Slow
    } else {
        Pace::Even
    })
}

/// 剩下的額度平均分到重置之前（例：「每天可用」與 `20%`、「每小時可用」與 `27%`）；不足一個單位時為 `None`。
pub fn allowance(quota: &Quota, now_ms: u64) -> Option<(&'static str, String)> {
    let left = quota.reset_s?.checked_sub(now_ms / 1_000)?;
    let (unit, name) = if left >= 86_400 {
        (86_400, "每天可用")
    } else if left >= 3_600 {
        (3_600, "每小時可用")
    } else {
        return None;
    };
    let share = u64::from(100 - quota.used_pct.min(100)) * unit / left;
    let share = if share == 0 && quota.used_pct < 100 {
        "不到 1%".to_string()
    } else {
        format!("{share}%")
    };
    Some((name, share))
}

/// 到目前為止平均用掉多少（例：「平均每天用」與 `8%`），單位與 [`allowance`] 相同，可以直接比較；
/// 時段過了不到一個單位時為 `None`。
pub fn average(quota: &Quota, now_ms: u64) -> Option<(&'static str, String)> {
    elapsed_pct(quota, now_ms)?;
    let Window::Seconds(length) = quota.window else {
        return None;
    };
    let left = quota.reset_s?.checked_sub(now_ms / 1_000)?;
    let gone = length.checked_sub(left)?;
    let (unit, name) = if left >= 86_400 {
        (86_400, "平均每天用")
    } else {
        (3_600, "平均每小時用")
    };
    let used = u64::from(quota.used_pct.min(100));
    let share = (gone >= unit).then(|| used * unit / gone)?;
    Some(if share == 0 && used > 0 {
        (name, "不到 1%".to_string())
    } else {
        (name, format!("{share}%"))
    })
}

/// 本機時刻：`今天 12:35`、`明天 09:00`、`12/27 22:29`。
pub fn clock(at_s: u64, now_ms: u64, tz_offset_min: Option<i32>) -> Option<String> {
    let tz = tz_offset_min?;
    let at = LocalDateTime::from_unix_ms(at_s.checked_mul(1_000)?, tz);
    let now = LocalDateTime::from_unix_ms(now_ms, tz);
    let time = format!("{:02}:{:02}", at.hour, at.minute);
    Some(match at.epoch_day - now.epoch_day {
        0 => format!("今天 {time}"),
        1 => format!("明天 {time}"),
        _ => format!("{}/{} {time}", at.month, at.day),
    })
}

/// 還沒到的重置時刻。
pub fn reset_clock(quota: &Quota, now_ms: u64, tz_offset_min: Option<i32>) -> Option<String> {
    let at = quota.reset_s.filter(|at| *at > now_ms / 1_000)?;
    clock(at, now_ms, tz_offset_min)
}
