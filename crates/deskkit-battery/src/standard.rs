//! 標準 HID 電量欄位（usage page 06、0D、84、85）。
//!
//! 欄位的位置由作業系統依報告描述元解析；這裡只決定要讀哪些欄位，以及如何換算成百分比。

use crate::reading::{Reading, share};

const DEVICE_CONTROLS: u16 = 0x06;
const DIGITIZER: u16 = 0x0D;
const POWER_DEVICE: u16 = 0x84;
/// Battery System usage page。
pub const BATTERY_PAGE: u16 = 0x85;

const RELATIVE_CHARGE: u16 = 0x64;
const ABSOLUTE_CHARGE: u16 = 0x65;
const REMAINING_CAPACITY: u16 = 0x66;
const FULL_CAPACITY: u16 = 0x67;
const CHARGING: u16 = 0x44;
const FULLY_CHARGED: u16 = 0x46;
const AC_PRESENT: u16 = 0xD0;

/// 報告的種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportKind {
    /// 輸入報告
    Input,
    /// feature 報告
    Feature,
}

/// 報告描述元中的一個電量欄位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    /// 報告種類
    pub kind: ReportKind,
    /// 報告 ID
    pub report: u8,
    /// usage page
    pub page: u16,
    /// usage
    pub usage: u16,
    /// 邏輯最小值
    pub min: i32,
    /// 邏輯最大值
    pub max: i32,
}

/// 一次讀到的內容。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// 數值欄位與原始值
    pub values: Vec<(Field, u32)>,
    /// 描述元宣告過的單一位元欄位（usage）
    pub flags_declared: Vec<u16>,
    /// 目前為 1 的單一位元欄位（usage）
    pub flags_set: Vec<u16>,
}

/// 是否為值得讀取的電量數值。
#[must_use]
pub const fn is_level(page: u16, usage: u16) -> bool {
    matches!(
        (page, usage),
        (DEVICE_CONTROLS, 0x20)
            | (DIGITIZER, 0x3B)
            | (
                BATTERY_PAGE,
                RELATIVE_CHARGE | ABSOLUTE_CHARGE | REMAINING_CAPACITY | FULL_CAPACITY
            )
    )
}

/// 是否為說明充電狀態的單一位元欄位。
#[must_use]
pub const fn is_power_flag(page: u16, usage: u16) -> bool {
    page == BATTERY_PAGE && matches!(usage, CHARGING | FULLY_CHARGED | AC_PRESENT)
}

/// 不斷電系統或電源供應器，不是週邊裝置。
#[must_use]
pub const fn is_power_supply(page: u16) -> bool {
    page == POWER_DEVICE
}

/// 報告內容全部是 0 時，通常是沒有實作的空殼。
#[must_use]
pub fn is_blank(report: &[u8]) -> bool {
    report.iter().skip(1).all(|b| *b == 0)
}

/// 換算成百分比；看不出單位時為 `None`。
fn scale(field: &Field, raw: u32) -> Option<u8> {
    let as_percent = || u8::try_from(raw).ok().filter(|v| *v <= 100);
    match field.max {
        // 不大於 0 是常見的錯誤描述元：255 被當成有號數
        100 | ..=0 => as_percent(),
        // 宣告 0–255 但送出百分比的裝置很多
        255 if raw <= 100 => as_percent(),
        max => {
            let span = u32::try_from(max.checked_sub(field.min)?).ok()?;
            let value = i64::from(raw) - i64::from(field.min);
            Some(share(u32::try_from(value.max(0)).ok()?, span))
        }
    }
}

/// 由讀到的欄位決定電量與充電狀態。
#[must_use]
pub fn interpret(snapshot: &Snapshot) -> Option<Reading> {
    let find = |page, usage| {
        snapshot
            .values
            .iter()
            .find(|(field, _)| field.page == page && field.usage == usage)
    };
    let capacity = || {
        let (field, raw) = find(BATTERY_PAGE, REMAINING_CAPACITY)?;
        match find(BATTERY_PAGE, FULL_CAPACITY) {
            Some((_, full)) if *full > 0 => Some(share(*raw, *full)),
            // 沒有滿電容量時，只有宣告為百分比的才看得懂
            _ if field.max <= 100 || (field.max == 255 && *raw <= 100) => scale(field, *raw),
            _ => None,
        }
    };
    let simple = |page, usage| find(page, usage).and_then(|(field, raw)| scale(field, *raw));
    let percent = simple(BATTERY_PAGE, RELATIVE_CHARGE)
        .or_else(|| simple(BATTERY_PAGE, ABSOLUTE_CHARGE))
        .or_else(capacity)
        .or_else(|| simple(DEVICE_CONTROLS, 0x20))
        .or_else(|| simple(DIGITIZER, 0x3B))?;
    let known = !snapshot.flags_declared.is_empty();
    let charging = known.then_some(!snapshot.flags_set.is_empty());
    Some(Reading::percent(percent).charging(charging))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(page: u16, usage: u16, min: i32, max: i32) -> Field {
        Field {
            kind: ReportKind::Feature,
            report: 5,
            page,
            usage,
            min,
            max,
        }
    }

    fn one(field: Field, raw: u32) -> Option<u8> {
        interpret(&Snapshot {
            values: vec![(field, raw)],
            ..Snapshot::default()
        })
        .and_then(|r| r.percent)
    }

    /// 規格範例 1 到 4。
    #[test]
    fn worked_examples() {
        assert_eq!(one(field(0x06, 0x20, 0, 100), 75), Some(75));
        assert_eq!(one(field(0x0D, 0x3B, 0, 255), 204), Some(80));
        let charging = interpret(&Snapshot {
            values: vec![(field(0x85, 0x66, 0, 100), 60)],
            flags_declared: vec![0x44],
            flags_set: vec![0x44],
        });
        assert_eq!(
            charging.map(|r| (r.percent, r.charging)),
            Some((Some(60), Some(true)))
        );
        assert!(is_blank(&[5, 0, 0, 0]));
        assert!(!is_blank(&[5, 0x4B]));
    }

    #[test]
    fn broken_and_ambiguous_ranges() {
        assert_eq!(one(field(0x06, 0x20, 0, -1), 60), Some(60));
        assert_eq!(one(field(0x06, 0x20, 0, -1), 200), None);
        assert_eq!(one(field(0x06, 0x20, 0, 255), 90), Some(90));
        assert_eq!(one(field(0x06, 0x20, 10, 30), 20), Some(50));
        assert_eq!(one(field(0x06, 0x20, 0, 100), 130), None);
        assert_eq!(one(field(0x06, 0x20, i32::MIN, i32::MAX), 5), None);
    }

    #[test]
    fn capacity_needs_the_full_capacity_or_a_percent_range() {
        assert_eq!(one(field(0x85, 0x66, 0, 65_535), 2_000), None);
        let both = Snapshot {
            values: vec![
                (field(0x85, 0x66, 0, 65_535), 2_000),
                (field(0x85, 0x67, 0, 65_535), 4_000),
            ],
            ..Snapshot::default()
        };
        assert_eq!(interpret(&both).and_then(|r| r.percent), Some(50));
    }

    #[test]
    fn charging_is_unknown_without_power_flags() {
        let plain = Snapshot {
            values: vec![(field(0x06, 0x20, 0, 100), 40)],
            ..Snapshot::default()
        };
        assert_eq!(interpret(&plain).and_then(|r| r.charging), None);
        // 訊號強度與頻道不是電量
        assert!(!is_level(0x06, 0x29));
        assert!(!is_level(0x06, 0x21));
        assert_eq!(interpret(&Snapshot::default()), None);
    }
}
