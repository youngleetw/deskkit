//! 電腦的管理者以登錄檔下發的 Claude Code 設定（官方文件：`SOFTWARE\Policies\ClaudeCode` 的 `Settings`，
//! 內容是 JSON）。只讀取。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    RegGetValueW,
};
use windows::core::w;

/// 內容的長度上限（字元）。
const MAX_CHARS: usize = 512 * 1024;

/// 電腦與使用者的管理設定；沒有設定時為空，讀不懂的以空字串表示。
pub(crate) fn registry() -> Vec<String> {
    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER]
        .into_iter()
        .filter_map(read)
        .collect()
}

fn read(root: HKEY) -> Option<String> {
    let mut buffer = vec![0_u16; MAX_CHARS];
    let mut len = u32::try_from(buffer.len() * 2).ok()?;
    // SAFETY: 機碼與值名稱是有效的 NUL 結尾字串；`buffer` 在呼叫期間有效，位元組長度與 `len` 相符。
    let status = unsafe {
        RegGetValueW(
            root,
            w!(r"SOFTWARE\Policies\ClaudeCode"),
            w!("Settings"),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&raw mut len),
        )
    };
    if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
        return None;
    }
    if status != ERROR_SUCCESS {
        return Some(String::new());
    }
    let chars = usize::try_from(len).ok()? / 2;
    let text = String::from_utf16_lossy(buffer.get(..chars).unwrap_or_default());
    Some(text.trim_end_matches('\0').to_string())
}
