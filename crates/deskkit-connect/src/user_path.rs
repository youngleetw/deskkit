//! 目前登錄檔中的 `PATH`：`DeskKit` 啟動之後才安裝的程式，不會出現在自己的環境變數裡。只讀取。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use std::ffi::OsString;
use std::path::PathBuf;

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    RegGetValueW,
};
use windows::core::{PCWSTR, w};

/// 比 Windows 允許的環境變數（32767 個字元）稍長。
const MAX_CHARS: usize = 32 * 1024;

/// 目前的 `PATH` 資料夾：先列這個行程繼承的，再列登錄檔裡使用者與電腦的；不重複。
pub(crate) fn folders() -> Vec<PathBuf> {
    let machine = w!(r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment");
    let own = std::env::var_os("PATH").unwrap_or_default();
    let saved = [
        read(HKEY_CURRENT_USER, w!("Environment")),
        read(HKEY_LOCAL_MACHINE, machine),
    ];
    let saved = saved
        .into_iter()
        .flatten()
        .map(|text| expand(&text, &|name| std::env::var_os(name)));
    let mut out: Vec<PathBuf> = Vec::new();
    for raw in std::iter::once(own).chain(saved) {
        for dir in std::env::split_paths(&raw) {
            if !dir.as_os_str().is_empty() && !out.contains(&dir) {
                out.push(dir);
            }
        }
    }
    out
}

fn read(root: HKEY, key: PCWSTR) -> Option<String> {
    let mut buffer = vec![0_u16; MAX_CHARS];
    let mut len = u32::try_from(buffer.len() * 2).ok()?;
    // SAFETY: 機碼與值名稱是有效的 NUL 結尾字串；`buffer` 在呼叫期間有效，位元組長度與 `len` 相符。
    let status = unsafe {
        RegGetValueW(
            root,
            key,
            w!("Path"),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&raw mut len),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let chars = usize::try_from(len).ok()? / 2;
    let text = String::from_utf16_lossy(buffer.get(..chars)?);
    Some(text.trim_end_matches('\0').to_string())
}

/// 換掉 `%NAME%`；不認得的名稱保留原樣（之後找不到那個資料夾，不會變成別的路徑）。
fn expand(text: &str, value: &dyn Fn(&str) -> Option<OsString>) -> OsString {
    let mut out = OsString::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        out.push(before);
        let known = after
            .split_once('%')
            .and_then(|(name, tail)| Some((value(name)?, tail)));
        if let Some((found, tail)) = known {
            out.push(found);
            rest = tail;
        } else {
            out.push("%");
            rest = after;
        }
    }
    out.push(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_in_the_saved_path_are_expanded() {
        let value = |name: &str| (name == "HOME").then(|| OsString::from(r"C:\Users\me"));
        for (text, expected) in [
            (r"%HOME%\bin;D:\x", r"C:\Users\me\bin;D:\x"),
            (r"%NONE%\bin;%HOME%", r"%NONE%\bin;C:\Users\me"),
            ("100%", "100%"),
            ("", ""),
        ] {
            assert_eq!(expand(text, &value), OsString::from(expected));
        }
    }

    #[test]
    fn the_saved_path_is_readable_and_has_no_repeats() {
        let all = folders();
        assert_ne!(all.len(), 0);
        let unique: std::collections::BTreeSet<_> = all.iter().collect();
        assert_eq!(unique.len(), all.len());
    }
}
