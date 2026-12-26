//! 路徑在不在本機硬碟上：只問 Windows 磁碟機的種類，不碰路徑本身。
//!
//! 離線的網路磁碟機與分享資料夾，光是檢查檔案在不在就可能等上好幾十秒。
#![allow(unsafe_code)] // FFI 邊界模組：每個 unsafe 區塊皆附 SAFETY 說明

use std::path::{Component, Path, Prefix};

use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::core::PCWSTR;

/// `GetDriveTypeW` 的 `DRIVE_FIXED`。
const DRIVE_FIXED: u32 = 3;

/// 是本機硬碟上的絕對路徑；網路位置、網路磁碟機、卸除式磁碟與相對路徑都不是。
pub(crate) fn on_fixed_drive(path: &Path) -> bool {
    on_drive(path, &|letter| {
        let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
        // SAFETY: `root` 是以 NUL 結尾的字串，在呼叫期間有效；函式只讀取它。
        unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) }
    })
}

fn on_drive(path: &Path, kind: &dyn Fn(u8) -> u32) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    matches!(prefix.kind(), Prefix::Disk(letter) if path.is_absolute() && kind(letter) == DRIVE_FIXED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_disks_are_looked_at() {
        // 3 是硬碟，4 是網路磁碟機（離線時也是 4），2 是卸除式，1 是沒有這個磁碟機
        let kind = |letter: u8| match letter {
            b'C' => 3,
            b'Z' => 4,
            b'E' => 2,
            _ => 1,
        };
        for (path, wanted) in [
            (r"C:\Tools\agy.exe", true),
            (r"Z:\Tools\agy.exe", false),
            (r"E:\agy.exe", false),
            (r"Q:\agy.exe", false),
            (r"\\server\share\agy.exe", false),
            (r"\\?\UNC\server\share\agy.exe", false),
            (r"C:agy.exe", false),
            (r"\agy.exe", false),
            ("agy.exe", false),
        ] {
            assert_eq!(on_drive(Path::new(path), &kind), wanted, "{path}");
        }
        assert!(on_fixed_drive(&std::env::temp_dir()));
        assert!(!on_fixed_drive(Path::new(r"\\server\share")));
    }
}
