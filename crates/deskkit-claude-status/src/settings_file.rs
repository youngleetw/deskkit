//! 讀取與原子取代 Claude Code 的 `settings.json`。

use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::windows::fs::MetadataExt as _;
use std::path::Path;

/// `settings.json` 的大小上限。
const MAX_FILE: u64 = 2 * 1024 * 1024;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// 不更動設定檔的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// 沒有 Claude Code 的設定資料夾
    NoFolder,
    /// 不是有效的 JSON
    Invalid,
    /// 檔案或資料夾是連結
    Linked,
    /// 不在本機硬碟上
    NotLocal,
    /// 唯讀
    ReadOnly,
    /// 太大
    TooLarge,
    /// 讀不到
    Unreadable,
    /// 寫不進去
    NotWritten,
    /// 備份沒有成功
    NoBackup,
    /// 預覽之後被改過
    ChangedSince,
    /// 電腦的管理設定會蓋過它
    Managed,
    /// 使用者的設定關閉了狀態列
    Disabled,
    /// 看不懂目前的狀態列設定
    Unknown,
    /// 找不到隨 `DeskKit` 安裝的小程式
    NoHelper,
}

impl Refusal {
    /// 給使用者看的說明。
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            Self::NoFolder => "找不到 Claude Code 的設定資料夾，請先打開 Claude Code 一次",
            Self::Invalid => "Claude Code 的 settings.json 格式有誤，沒有更動。請先修好它",
            Self::Linked => "Claude Code 的 settings.json 或它的資料夾是連結，為了安全沒有更動",
            Self::NotLocal => "Claude Code 的設定不在這台電腦的硬碟上，沒有更動",
            Self::ReadOnly => "Claude Code 的 settings.json 是唯讀的，沒有更動",
            Self::TooLarge => "Claude Code 的 settings.json 太大，沒有更動",
            Self::Unreadable => "讀不到 Claude Code 的 settings.json，沒有更動",
            Self::NotWritten => "無法寫入 Claude Code 的 settings.json，內容沒有改變",
            Self::NoBackup => "備份沒有成功，所以沒有更動 settings.json。請確認磁碟空間",
            Self::ChangedSince => "settings.json 剛剛被改過，沒有更動。請重新檢視一次",
            Self::Managed => "這台電腦的 Claude Code 由管理設定控制狀態列，無法使用",
            Self::Disabled => "Claude Code 的設定關閉了 hooks，狀態列也一起停用，無法使用",
            Self::Unknown => "看不懂目前的狀態列設定，沒有更動",
            Self::NoHelper => "找不到讀取狀態列的小程式，請重新安裝 DeskKit",
        }
    }
}

/// 路徑或它的任何一層資料夾是連結（符號連結、接合點或其他重新導向）。
fn redirected(path: &Path) -> bool {
    path.ancestors().any(|part| {
        fs::symlink_metadata(part)
            .is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    })
}

/// 讀取設定檔；檔案還不存在時為 `Ok(None)`。
///
/// # Errors
/// 不能安全更動的檔案（見 [`Refusal`]）。
pub fn read(path: &Path) -> Result<Option<String>, Refusal> {
    let folder = path.parent().ok_or(Refusal::NoFolder)?;
    if !path.is_absolute() || !folder.is_dir() {
        return Err(Refusal::NoFolder);
    }
    if redirected(path) {
        return Err(Refusal::Linked);
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Refusal::Unreadable),
    };
    if !meta.is_file() {
        return Err(Refusal::Unreadable);
    }
    if meta.permissions().readonly() {
        return Err(Refusal::ReadOnly);
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(MAX_FILE + 1).read_to_end(&mut bytes))
        .map_err(|_| Refusal::Unreadable)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(Refusal::TooLarge);
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| Refusal::Invalid)
}

/// 目前的內容仍是 `expected` 時換成 `new`；`None` 是沒有這個檔案。取代前的任何失敗都不影響原檔。
///
/// # Errors
/// 內容已經不同、或寫不進去。
pub fn replace(path: &Path, expected: Option<&str>, new: Option<&str>) -> Result<(), Refusal> {
    let unchanged = || match read(path) {
        Ok(now) if now.as_deref() == expected => Ok(()),
        Ok(_) => Err(Refusal::ChangedSince),
        Err(refusal) => Err(refusal),
    };
    let Some(new) = new else {
        unchanged()?;
        return fs::remove_file(path).map_err(|_| Refusal::NotWritten);
    };
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".deskkit-{}.tmp", std::process::id()));
    let tmp = Path::new(&name);
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(tmp)
        .and_then(|mut file| {
            file.write_all(new.as_bytes())?;
            file.sync_all()
        })
        .map_err(|_| Refusal::NotWritten);
    let result = written
        .and_then(|()| unchanged())
        .and_then(|()| fs::rename(tmp, path).map_err(|_| Refusal::NotWritten));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
