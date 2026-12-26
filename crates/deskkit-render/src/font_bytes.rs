//! 交給 DirectWrite 的字型檔內容。
//!
//! 本機硬碟上的檔案以唯讀對映使用，不在記憶體裡留一份複本（中文字型常有十幾 MB）；頁面由系統按需讀入，
//! 記憶體吃緊時可以直接丟掉。網路或隨身碟上的檔案讀取途中可能中斷，仍整份讀進記憶體。

#![allow(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use deskkit_common::MAX_FONT_FILE_BYTES;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FILE_SHARE_DELETE, FILE_SHARE_READ, GETFINALPATHNAMEBYHANDLE_FLAGS, GetDriveTypeW,
    GetFinalPathNameByHandleW,
};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY,
};
use windows::core::{IUnknown, PCWSTR};

/// `GetDriveTypeW` 的 `DRIVE_FIXED`。
const DRIVE_FIXED: u32 = 3;

// `#[interface]` 與 `#[implement]` 展開的程式碼會觸發一些檢查，只在這個小模組放寬。
#[allow(clippy::pedantic)]
mod view {
    use std::fs::File;

    use windows::Win32::System::Memory::{MEMORY_MAPPED_VIEW_ADDRESS, UnmapViewOfFile};
    use windows::core::{IUnknown, IUnknown_Vtbl, implement, interface};

    /// DirectWrite 使用對映內容期間持有的物件；沒有自己的方法。
    #[interface("6f0c2f6e-6f0b-4c0e-9a53-0d1c6f3f5b21")]
    unsafe trait IFontView: IUnknown {}

    /// 一個字型檔的唯讀對映，最後一個使用者放掉時解除。
    #[implement(IFontView)]
    struct FontView {
        view: MEMORY_MAPPED_VIEW_ADDRESS,
        /// 開著時別人不能改寫或截短檔案，仍可改名與刪除
        _file: File,
    }

    impl IFontView_Impl for FontView_Impl {}

    impl Drop for FontView {
        fn drop(&mut self) {
            // SAFETY: `view` 由 `MapViewOfFile` 取得且只在這裡解除；可以在任何執行緒上呼叫。
            let _ = unsafe { UnmapViewOfFile(self.view) };
        }
    }

    /// 接手 `view`，由回傳的物件解除；`file` 為它的來源。
    pub(super) fn own(view: MEMORY_MAPPED_VIEW_ADDRESS, file: File) -> IUnknown {
        let owner: IFontView = FontView { view, _file: file }.into();
        owner.into()
    }
}

/// 字型檔內容。
pub(crate) enum FontBytes {
    /// 對映的檔案
    Mapped {
        /// 持有對映；交給 DirectWrite 當擁有者
        owner: IUnknown,
        data: *const u8,
        len: usize,
    },
    /// 讀進記憶體的複本
    Copied(Vec<u8>),
}

impl FontBytes {
    /// 開啟字型檔。
    ///
    /// # Errors
    /// 檔案打不開或超過 [`MAX_FONT_FILE_BYTES`] 時回傳錯誤。
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        map_local(path).map_or_else(|| read_bounded(path).map(Self::Copied), Ok)
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        match self {
            // SAFETY: `owner` 持有長度為 `len` 的唯讀對映，活得比這個借用久；檔案不允許改寫。
            Self::Mapped { data, len, .. } => unsafe { std::slice::from_raw_parts(*data, *len) },
            Self::Copied(bytes) => bytes,
        }
    }

    /// 內容的擁有者；`None` 時 DirectWrite 自己複製一份。
    pub(crate) fn owner(&self) -> Option<&IUnknown> {
        match self {
            Self::Mapped { owner, .. } => Some(owner),
            Self::Copied(_) => None,
        }
    }
}

/// 對映本機硬碟上的檔案；不能對映時為 `None`。
fn map_local(path: &Path) -> Option<FontBytes> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_DELETE.0)
        .open(path)
        .ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 || len > MAX_FONT_FILE_BYTES || !on_fixed_drive(&file) {
        return None;
    }
    let len = usize::try_from(len).ok()?;
    // SAFETY: 檔案代碼在呼叫期間有效；對映物件的代碼建立檢視後即可關閉，檢視會自行保持它。
    let view = unsafe {
        let mapping = CreateFileMappingW(
            HANDLE(file.as_raw_handle()),
            None,
            PAGE_READONLY,
            0,
            0,
            PCWSTR::null(),
        )
        .ok()?;
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, len);
        let _ = CloseHandle(mapping);
        view
    };
    if view.Value.is_null() {
        return None;
    }
    let data = view.Value.cast_const().cast();
    Some(FontBytes::Mapped {
        owner: view::own(view, file),
        data,
        len,
    })
}

/// 檔案實際所在的位置（已解開捷徑）是本機硬碟。
fn on_fixed_drive(file: &File) -> bool {
    let mut path = [0_u16; 1_024];
    // SAFETY: 檔案代碼與緩衝區在呼叫期間有效。
    let len = unsafe {
        GetFinalPathNameByHandleW(
            HANDLE(file.as_raw_handle()),
            &mut path,
            GETFINALPATHNAMEBYHANDLE_FLAGS(0),
        )
    } as usize;
    // `\\?\C:\...`；網路路徑是 `\\?\UNC\...`
    let Some([b'\\', b'\\', b'?', b'\\', letter, b':', b'\\']) = path
        .get(..len)
        .and_then(|path| path.first_chunk::<7>())
        .map(|head| head.map(|unit| u8::try_from(unit).unwrap_or(0)))
    else {
        return false;
    };
    let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    // SAFETY: `root` 是以 NUL 結尾的字串。
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == DRIVE_FIXED }
}

/// 有上限讀取字型檔。
fn read_bounded(path: &Path) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    let mut buf = Vec::new();
    file.take(MAX_FONT_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_FONT_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "font file exceeds 32 MiB limit",
        ));
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mapped_font_can_be_removed_and_put_back_but_not_rewritten() {
        let dir = std::env::temp_dir().join(format!("deskkit-font-view-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        let (path, moved) = (dir.join("a.ttf"), dir.join(".a.ttf.removed"));
        let content: Vec<u8> = (0..100_000_u32).map(|v| v.to_le_bytes()[0]).collect();
        std::fs::write(&path, &content).expect("file");

        let bytes = FontBytes::open(&path).expect("open");
        assert!(bytes.owner().is_some(), "本機硬碟上的檔案不複製");
        assert_eq!(bytes.as_slice(), content);
        assert!(std::fs::write(&path, b"other").is_err(), "使用中不能改寫");

        // 移除、復原、清掉，再放回同名的檔案
        std::fs::rename(&path, &moved).expect("stage");
        std::fs::rename(&moved, &path).expect("restore");
        std::fs::rename(&path, &moved).expect("stage again");
        std::fs::remove_file(&moved).expect("purge");
        std::fs::write(&path, b"new").expect("import again");
        assert_eq!(bytes.as_slice(), content, "正在用的內容不變");

        // 只剩 DirectWrite 持有時對映仍然有效
        let owner = bytes.owner().cloned();
        let (data, len) = (bytes.as_slice().as_ptr(), bytes.as_slice().len());
        drop(bytes);
        // SAFETY: `owner` 還持有對映。
        assert_eq!(unsafe { std::slice::from_raw_parts(data, len) }, content);
        drop(owner);

        std::fs::write(dir.join("empty.ttf"), b"").expect("file");
        let empty = FontBytes::open(&dir.join("empty.ttf")).expect("open");
        assert!(empty.owner().is_none() && empty.as_slice().is_empty());
        assert!(FontBytes::open(&dir.join("missing.ttf")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
