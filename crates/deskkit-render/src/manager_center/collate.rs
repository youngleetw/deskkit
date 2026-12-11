//! 顯示名稱的語系排序：Windows `CompareStringEx`（繁體中文 `zh-TW`，預設為筆畫排序；英文不分大小寫、
//! 數字依數值比較）。系統呼叫失敗時退回 Unicode 碼位排序。

#![allow(unsafe_code)]

use std::cmp::Ordering;

/// `CompareStringEx` 的旗標：不分大小寫（語言學規則）。
const LINGUISTIC_IGNORECASE: u32 = 0x0000_0010;
/// `CompareStringEx` 的旗標：數字依數值排序（「時鐘 2」在「時鐘 10」之前）。
const SORT_DIGITSASNUMBERS: u32 = 0x0000_0008;
/// 回傳值：小於、等於、大於（0 表示失敗）。
const CSTR_LESS_THAN: i32 = 1;
const CSTR_EQUAL: i32 = 2;
const CSTR_GREATER_THAN: i32 = 3;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CompareStringEx(
        locale_name: *const u16,
        flags: u32,
        string1: *const u16,
        count1: i32,
        string2: *const u16,
        count2: i32,
        version_info: *mut core::ffi::c_void,
        reserved: *mut core::ffi::c_void,
        param: isize,
    ) -> i32;
}

/// 依 Windows 繁體中文語系規則比較兩個顯示名稱。
#[must_use]
pub fn compare_display_names(a: &str, b: &str) -> Ordering {
    let locale: Vec<u16> = "zh-TW".encode_utf16().chain(std::iter::once(0)).collect();
    let wa: Vec<u16> = a.encode_utf16().collect();
    let wb: Vec<u16> = b.encode_utf16().collect();
    let (Ok(la), Ok(lb)) = (i32::try_from(wa.len()), i32::try_from(wb.len())) else {
        return a.cmp(b);
    };
    // SAFETY: 三個緩衝區在呼叫期間都有效：`locale` 以 NUL 結尾，`wa`／`wb` 以明確長度傳入（不需 NUL）；
    // 版本資訊與保留參數依文件傳入空指標，函式不保留任何指標。
    let result = unsafe {
        CompareStringEx(
            locale.as_ptr(),
            LINGUISTIC_IGNORECASE | SORT_DIGITSASNUMBERS,
            wa.as_ptr(),
            la,
            wb.as_ptr(),
            lb,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    match result {
        CSTR_LESS_THAN => Ordering::Less,
        CSTR_EQUAL => Ordering::Equal,
        CSTR_GREATER_THAN => Ordering::Greater,
        _ => a.cmp(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traditional_chinese_names_sort_by_stroke_count_and_digits_by_value() {
        // 「一」1 畫、「天」4 畫、「電」13 畫：zh-TW 預設為筆畫排序（碼位順序是 一 < 天 < 電，這裡刻意打亂）
        let mut names = vec!["電池", "一週行事曆", "天氣"];
        names.sort_by(|a, b| compare_display_names(a, b));
        assert_eq!(names, ["一週行事曆", "天氣", "電池"]);
        // 「十」2 畫在「世」5 畫之前，即使碼位 世(U+4E16) < 十(U+5341)
        assert_eq!(compare_display_names("十", "世"), Ordering::Less);
        assert_eq!(compare_display_names("時鐘 2", "時鐘 10"), Ordering::Less);
        assert_eq!(compare_display_names("cpu", "CPU"), Ordering::Equal);
        assert_eq!(compare_display_names("A", "B"), Ordering::Less);
    }
}
