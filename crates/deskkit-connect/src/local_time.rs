//! 本機時區查詢（供連結層把「更新時間」換算成使用者當地時間）。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
use windows::Win32::System::Time::{
    DYNAMIC_TIME_ZONE_INFORMATION, FileTimeToSystemTime, GetDynamicTimeZoneInformation,
    SystemTimeToTzSpecificLocalTimeEx,
};

/// 一天的分鐘數。
const DAY_MINUTES: i32 = 24 * 60;

/// 目前本機時間相對 UTC 的偏移（分鐘，東正西負；已含日光節約時間）。
#[must_use]
pub(crate) fn utc_offset_minutes() -> i32 {
    // SAFETY: 兩個函式皆無參數、僅回傳以值傳遞的 `SYSTEMTIME`，沒有指標或生命週期前置條件。
    let (local, utc) = unsafe { (GetLocalTime(), GetSystemTime()) };
    offset_between(&local, &utc)
}

/// 目前時區的 Windows 識別名稱（例如 `Taipei Standard Time`，不隨系統語言改變）；沒有名稱時為 `None`。
pub(crate) fn zone_name() -> Option<String> {
    let mut zone = DYNAMIC_TIME_ZONE_INFORMATION::default();
    // SAFETY: 指標指向本函式堆疊上的結構，只在呼叫期間寫入；失敗時結構維持全零，名稱為空。
    let _ = unsafe { GetDynamicTimeZoneInformation(&raw mut zone) };
    let name = zone.TimeZoneKeyName;
    let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    String::from_utf16(name.get(..len)?)
        .ok()
        .filter(|name| !name.is_empty())
}

/// 往後找時差變動的範圍。
const LOOK_AHEAD_MS: u64 = 60 * 86_400_000;
/// 1601-01-01 到 1970-01-01 的 100 奈秒數。
const UNIX_EPOCH_AS_FILETIME: u64 = 116_444_736_000_000_000;

/// 某個時間點（UNIX ms）的本機時差（分鐘）；系統無法換算時為 `None`。
pub(crate) fn offset_at(unix_ms: u64) -> Option<i32> {
    let ticks = unix_ms
        .checked_mul(10_000)?
        .checked_add(UNIX_EPOCH_AS_FILETIME)?;
    let file_time = FILETIME {
        dwLowDateTime: u32::try_from(ticks & 0xFFFF_FFFF).ok()?,
        dwHighDateTime: u32::try_from(ticks >> 32).ok()?,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: 三個指標都指向本函式堆疊上的結構，只在呼叫期間使用；時區參數為空代表目前的時區。
    unsafe {
        FileTimeToSystemTime(&raw const file_time, &raw mut utc).ok()?;
        SystemTimeToTzSpecificLocalTimeEx(None, &raw const utc, &raw mut local).ok()?;
    }
    Some(offset_between(&local, &utc))
}

/// `now_ms` 之後 [`LOOK_AHEAD_MS`] 內的下一次時差變動（時間取整到分鐘）。
pub(crate) fn next_change(
    now_ms: u64,
    offset_at: impl Fn(u64) -> Option<i32>,
) -> Option<(u64, i32)> {
    const MINUTE_MS: u64 = 60_000;
    let current = offset_at(now_ms)?;
    let (mut same, mut changed) = (now_ms / MINUTE_MS, (now_ms + LOOK_AHEAD_MS) / MINUTE_MS);
    if offset_at(changed * MINUTE_MS)? == current {
        return None;
    }
    while changed - same > 1 {
        let middle = same + (changed - same) / 2;
        if offset_at(middle * MINUTE_MS)? == current {
            same = middle;
        } else {
            changed = middle;
        }
    }
    let at = changed * MINUTE_MS;
    Some((at, offset_at(at)?))
}

/// 由西元年月日換算的連續天數（僅用於相減，起點無關緊要）。
fn day_number(t: &SYSTEMTIME) -> i32 {
    let (year, month, day) = (i32::from(t.wYear), i32::from(t.wMonth), i32::from(t.wDay));
    // 把 1、2 月視為前一年的第 13、14 月，閏日自然落在年尾
    let (y, m) = if month <= 2 {
        (year - 1, month + 12)
    } else {
        (year, month)
    };
    365 * y + y / 4 - y / 100 + y / 400 + (153 * (m - 3) + 2) / 5 + day
}

/// 由同一瞬間的本機時間與 UTC 時間推算偏移分鐘（四捨五入至 15 分鐘，吸收兩次取樣間的跨分誤差）。
///
/// 以完整日期相減：UTC+12 以上的時區有半天與 UTC 相差恰好一個日曆日，
/// 只比較「當日分鐘」會把 +12:00 誤判成 -12:00。
fn offset_between(local: &SYSTEMTIME, utc: &SYSTEMTIME) -> i32 {
    let minute_of_day = |t: &SYSTEMTIME| i32::from(t.wHour) * 60 + i32::from(t.wMinute);
    let diff = (day_number(local) - day_number(utc)) * DAY_MINUTES + minute_of_day(local)
        - minute_of_day(utc);
    let rounded = (diff + if diff >= 0 { 7 } else { -7 }) / 15 * 15;
    rounded.clamp(-12 * 60, 14 * 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: u16, hour: u16, minute: u16) -> SYSTEMTIME {
        on(2026, 12, day, hour, minute)
    }

    fn on(year: u16, month: u16, day: u16, hour: u16, minute: u16) -> SYSTEMTIME {
        SYSTEMTIME {
            wYear: year,
            wMonth: month,
            wDay: day,
            wHour: hour,
            wMinute: minute,
            ..SYSTEMTIME::default()
        }
    }

    #[test]
    fn the_next_change_is_found_to_the_minute() {
        // 2027-03-28 01:00 UTC：歐洲中部由 +60 變成 +120
        const CHANGE: u64 = 1_806_195_600_000;
        let zone = |ms: u64| Some(if ms >= CHANGE { 120 } else { 60 });
        for before in [1, 61_000, 20 * 86_400_000, 59 * 86_400_000] {
            assert_eq!(next_change(CHANGE - before, zone), Some((CHANGE, 120)));
        }
        assert_eq!(next_change(CHANGE - 61 * 86_400_000, zone), None);
        assert_eq!(next_change(CHANGE, zone), None);
        assert_eq!(next_change(CHANGE, |_| None), None);
    }

    #[test]
    fn the_system_offset_agrees_with_the_current_clock() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
        assert_eq!(offset_at(now), Some(utc_offset_minutes()));
    }

    /// 名稱是登錄檔的機碼名稱（英文），不是翻譯過的顯示名稱。
    #[test]
    fn the_zone_has_a_language_neutral_name() {
        let name = zone_name().expect("時區名稱");
        assert!(name.is_ascii(), "{name}");
    }

    #[test]
    fn computes_offsets_across_day_boundaries() {
        assert_eq!(offset_between(&at(10, 19, 3), &at(10, 11, 3)), 480);
        // 台北 12/11 02:00 = UTC 12/10 18:00
        assert_eq!(offset_between(&at(11, 2, 0), &at(10, 18, 0)), 480);
        // 紐約 12/10 20:00 = UTC 12/11 01:00
        assert_eq!(offset_between(&at(10, 20, 0), &at(11, 1, 0)), -300);
        // 印度 +05:30；兩次取樣跨分鐘時仍取整
        assert_eq!(offset_between(&at(10, 15, 31), &at(10, 10, 0)), 330);
        assert_eq!(offset_between(&at(10, 12, 0), &at(10, 12, 0)), 0);
    }

    #[test]
    fn far_east_and_far_west_offsets_keep_their_sign() {
        // 奧克蘭 +12:00：當地 12/11 06:00 = UTC 12/10 18:00（當日分鐘差恰為 -720）
        assert_eq!(offset_between(&at(11, 6, 0), &at(10, 18, 0)), 720);
        assert_eq!(offset_between(&at(11, 0, 0), &at(10, 12, 0)), 720);
        assert_eq!(offset_between(&at(11, 20, 0), &at(11, 8, 0)), 720);
        // 夏令 +13:00、吉里巴斯 +14:00
        assert_eq!(offset_between(&at(11, 3, 0), &at(10, 14, 0)), 780);
        assert_eq!(offset_between(&at(11, 13, 0), &at(10, 23, 0)), 840);
        assert_eq!(offset_between(&at(11, 16, 0), &at(11, 2, 0)), 840);
        // 貝克島 -12:00
        assert_eq!(offset_between(&at(10, 6, 0), &at(10, 18, 0)), -720);
        assert_eq!(offset_between(&at(10, 20, 0), &at(11, 8, 0)), -720);
        // 跨月、跨年、閏日
        assert_eq!(
            offset_between(&on(2027, 1, 1, 2, 0), &on(2026, 12, 31, 18, 0)),
            480
        );
        assert_eq!(
            offset_between(&on(2028, 3, 1, 6, 0), &on(2028, 2, 29, 18, 0)),
            720
        );
        assert_eq!(
            offset_between(&on(2027, 2, 28, 20, 0), &on(2027, 3, 1, 1, 0)),
            -300
        );
    }
}
