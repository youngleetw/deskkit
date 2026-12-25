//! 強化的 zip 讀寫：`.dkwidget` 單檔套件（`FP-33`）與應用程式內更新安裝包（`FP-24`）共用。
//!
//! 威脅模型見 `docs/THREAT_MODEL_UPDATE.md` 第 3、4 節。解壓縮一律先**完整驗證整個中央目錄**
//! （名稱、屬性、大小、資料範圍）才寫出第一個位元組，並且只寫到新建立的資料夾；任何一步失敗都刪除
//! 整個資料夾，不留下部分結果。
//!
//! 只支援 stored（0）與 deflate（8）；加密、Zip64、多磁碟一律拒絕。

#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

use thiserror::Error;

/// 解壓縮的資源上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveLimits {
    /// 壓縮檔本身的大小上限（位元組）
    pub max_archive_bytes: u64,
    /// 項目數上限（含資料夾項目）
    pub max_entries: usize,
    /// 單一檔案解壓縮後的大小上限
    pub max_file_bytes: u64,
    /// 全部檔案解壓縮後的總大小上限
    pub max_total_bytes: u64,
}

const MIB: u64 = 1024 * 1024;

impl ArchiveLimits {
    /// `.dkwidget` 單檔套件：只會有 `manifest.toml` 與 `widget.wasm`。
    pub const WIDGET_PACKAGE: Self = Self {
        max_archive_bytes: 40 * MIB,
        max_entries: 16,
        max_file_bytes: 32 * MIB,
        max_total_bytes: 40 * MIB,
    };
    /// 社群小工具的預覽圖（`previews.zip`）：每種樣式 × 尺寸 × 深淺色一張。
    pub const STORE_PREVIEWS: Self = Self {
        max_archive_bytes: 2 * MIB,
        max_entries: 224,
        max_file_bytes: MIB,
        max_total_bytes: 4 * MIB,
    };
    /// 應用程式內更新的發行安裝包（主程式、`wgt` 與全部內建套件）。
    pub const RELEASE_BUNDLE: Self = Self {
        max_archive_bytes: 200 * MIB,
        max_entries: 4096,
        max_file_bytes: 128 * MIB,
        max_total_bytes: 512 * MIB,
    };
}

/// 壓縮檔被拒絕或無法解開的原因（英文細節供日誌；給使用者的中文說明由呼叫端產生）。
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ArchiveError {
    /// 不是有效的 zip，或結構損毀
    #[error("not a valid zip archive: {0}")]
    Malformed(String),
    /// 壓縮檔本身超過上限
    #[error("archive is larger than {limit} bytes")]
    ArchiveTooLarge {
        /// 上限
        limit: u64,
    },
    /// 項目數超過上限
    #[error("archive has more than {limit} entries")]
    TooManyEntries {
        /// 上限
        limit: usize,
    },
    /// 單一項目解壓縮後超過上限
    #[error("entry {name} is larger than {limit} bytes")]
    EntryTooLarge {
        /// 項目名稱
        name: String,
        /// 上限
        limit: u64,
    },
    /// 全部項目解壓縮後超過上限
    #[error("archive expands to more than {limit} bytes")]
    TotalTooLarge {
        /// 上限
        limit: u64,
    },
    /// 名稱不安全（路徑穿越、絕對路徑、ADS、保留裝置名…）
    #[error("unsafe entry name {name:?}: {reason}")]
    UnsafeName {
        /// 原始名稱（無效 UTF-8 以替代字元顯示）
        name: String,
        /// 原因
        reason: &'static str,
    },
    /// 符號連結、重新分析點或其他特殊檔案
    #[error("entry {0} is a link or special file")]
    Link(String),
    /// 加密項目
    #[error("entry {0} is encrypted")]
    Encrypted(String),
    /// 不支援的壓縮法
    #[error("entry {name} uses unsupported compression method {method}")]
    UnsupportedMethod {
        /// 項目名稱
        name: String,
        /// 壓縮法代碼
        method: u16,
    },
    /// Zip64 或多磁碟壓縮檔
    #[error("zip64 and multi-disk archives are not supported")]
    Unsupported,
    /// 重複的項目（不分大小寫）
    #[error("duplicate entry {0}")]
    Duplicate(String),
    /// 解壓縮失敗、長度或 CRC-32 不符
    #[error("entry {0} is corrupted")]
    Corrupt(String),
    /// 目的資料夾已存在（解壓縮只寫到新建立的資料夾）
    #[error("destination {0} already exists")]
    DestinationExists(String),
    /// 檔案系統錯誤
    #[error("I/O error: {0}")]
    Io(String),
}

impl From<io::Error> for ArchiveError {
    fn from(err: io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

/// 壓縮檔內的一個項目（名稱已正規化為 `/` 分隔）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    /// 正規化後的相對路徑（資料夾不含結尾的 `/`）
    pub path: String,
    /// 是否為資料夾項目
    pub is_dir: bool,
    /// 解壓縮後大小
    pub size: u64,
}

const SIG_LOCAL: u32 = 0x0403_4b50;
const SIG_CENTRAL: u32 = 0x0201_4b50;
const SIG_EOCD: u32 = 0x0605_4b50;
const EOCD_LEN: usize = 22;
const CENTRAL_LEN: usize = 46;
const LOCAL_LEN: usize = 30;
const METHOD_STORED: u16 = 0;
const METHOD_DEFLATE: u16 = 8;
const FLAG_ENCRYPTED: u16 = 0x0001;
const FLAG_UTF8: u16 = 0x0800;
const MAX_NAME_BYTES: usize = 1024;
const MAX_SEGMENT_BYTES: usize = 255;
const MAX_DEPTH: usize = 16;
/// Windows `FILE_ATTRIBUTE_REPARSE_POINT`（中央目錄外部屬性的低 16 位元）。
const DOS_REPARSE_POINT: u32 = 0x0400;
const UNIX_HOST: u16 = 3;
const UNIX_TYPE_MASK: u32 = 0o170_000;
const UNIX_REGULAR: u32 = 0o100_000;
const UNIX_DIRECTORY: u32 = 0o040_000;

fn le16(bytes: &[u8], at: usize) -> Result<u16, ArchiveError> {
    bytes
        .get(at..at + 2)
        .and_then(|b| b.try_into().ok())
        .map(u16::from_le_bytes)
        .ok_or_else(|| ArchiveError::Malformed("truncated header".to_string()))
}

fn le32(bytes: &[u8], at: usize) -> Result<u32, ArchiveError> {
    bytes
        .get(at..at + 4)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| ArchiveError::Malformed("truncated header".to_string()))
}

fn to_usize(value: u64) -> Result<usize, ArchiveError> {
    usize::try_from(value).map_err(|_| ArchiveError::Malformed("offset overflow".to_string()))
}

/// Windows 保留裝置名（不分大小寫，含副檔名時同樣保留）。
fn is_reserved_device_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment).trim_end();
    let upper = stem.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) {
        return true;
    }
    let mut chars = stem.chars();
    let prefix: String = chars
        .by_ref()
        .take(3)
        .collect::<String>()
        .to_ascii_uppercase();
    let rest: String = chars.collect();
    (prefix == "COM" || prefix == "LPT")
        && matches!(
            rest.as_str(),
            "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        )
}

/// 檢查單一路徑段；不安全時回傳原因。
fn segment_problem(segment: &str) -> Option<&'static str> {
    if segment.is_empty() {
        return Some("empty path segment");
    }
    if segment == "." || segment == ".." {
        return Some("relative path segment");
    }
    if segment.len() > MAX_SEGMENT_BYTES {
        return Some("path segment too long");
    }
    if segment
        .chars()
        .any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return Some("reserved character");
    }
    if segment.ends_with('.') || segment.ends_with(' ') {
        return Some("trailing dot or space");
    }
    if is_reserved_device_name(segment) {
        return Some("reserved device name");
    }
    let bytes = segment.as_bytes();
    if bytes
        .windows(2)
        .any(|w| w[0] == b'~' && w[1].is_ascii_digit())
    {
        return Some("8.3 short name alias");
    }
    None
}

/// 把壓縮檔內的名稱轉為安全的相對路徑段。回傳 `(路徑段, 是否為資料夾)`。
///
/// `\` 視同 `/`；拒絕絕對路徑、磁碟代號與替代資料流（`:`）、`.`/`..`、空段、保留裝置名、
/// 結尾的點或空白、控制字元與 Windows 保留字元、8.3 短檔名別名。
///
/// # Errors
/// 名稱不安全時回傳 [`ArchiveError::UnsafeName`]。
pub fn sanitize_entry_name(name: &str) -> Result<(Vec<String>, bool), ArchiveError> {
    let unsafe_name = |reason| ArchiveError::UnsafeName {
        name: name.to_string(),
        reason,
    };
    let unified = name.replace('\\', "/");
    if unified.is_empty() {
        return Err(unsafe_name("empty name"));
    }
    if unified.len() > MAX_NAME_BYTES {
        return Err(unsafe_name("name too long"));
    }
    if unified.starts_with('/') {
        return Err(unsafe_name("absolute path"));
    }
    if unified.contains(':') {
        return Err(unsafe_name("drive letter or alternate data stream"));
    }
    let is_dir = unified.ends_with('/');
    let body = unified.strip_suffix('/').unwrap_or(&unified);
    let segments: Vec<String> = body.split('/').map(str::to_string).collect();
    if segments.len() > MAX_DEPTH {
        return Err(unsafe_name("path too deep"));
    }
    if let Some(reason) = segments.iter().find_map(|s| segment_problem(s)) {
        return Err(unsafe_name(reason));
    }
    Ok((segments, is_dir))
}

/// 中央目錄中通過所有檢查的一個項目。
struct ParsedEntry {
    name: String,
    segments: Vec<String>,
    is_dir: bool,
    method: u16,
    crc: u32,
    size: u64,
    data: std::ops::Range<usize>,
}

/// 找到檔尾的 End of Central Directory 紀錄（註解長度必須剛好延伸到檔尾）。
fn find_eocd(bytes: &[u8]) -> Result<usize, ArchiveError> {
    if bytes.len() < EOCD_LEN {
        return Err(ArchiveError::Malformed("too short".to_string()));
    }
    let last = bytes.len() - EOCD_LEN;
    let first = last.saturating_sub(usize::from(u16::MAX));
    for pos in (first..=last).rev() {
        if le32(bytes, pos)? == SIG_EOCD {
            let comment = usize::from(le16(bytes, pos + 20)?);
            if pos + EOCD_LEN + comment == bytes.len() {
                return Ok(pos);
            }
        }
    }
    Err(ArchiveError::Malformed(
        "end of central directory not found".to_string(),
    ))
}

/// 檢查外部屬性：拒絕符號連結、重新分析點與其他特殊檔案。
fn check_attributes(name: &str, made_by: u16, external: u32) -> Result<(), ArchiveError> {
    if external & DOS_REPARSE_POINT != 0 {
        return Err(ArchiveError::Link(name.to_string()));
    }
    if made_by >> 8 == UNIX_HOST {
        let kind = (external >> 16) & UNIX_TYPE_MASK;
        if kind != 0 && kind != UNIX_REGULAR && kind != UNIX_DIRECTORY {
            return Err(ArchiveError::Link(name.to_string()));
        }
    }
    Ok(())
}

/// 解碼名稱：設了 UTF-8 旗標或純 ASCII 才接受。
fn decode_name(raw: &[u8], flags: u16) -> Result<String, ArchiveError> {
    if flags & FLAG_UTF8 == 0 && !raw.is_ascii() {
        return Err(ArchiveError::UnsafeName {
            name: String::from_utf8_lossy(raw).into_owned(),
            reason: "name is not UTF-8",
        });
    }
    String::from_utf8(raw.to_vec()).map_err(|_| ArchiveError::UnsafeName {
        name: String::from_utf8_lossy(raw).into_owned(),
        reason: "name is not UTF-8",
    })
}

/// 中央目錄的位置資訊。
struct CentralDirectory {
    entries: usize,
    offset: usize,
    /// 中央目錄宣告的結尾（`offset + size`）；逐筆讀取不得超過
    end: usize,
}

fn read_eocd(bytes: &[u8], limits: &ArchiveLimits) -> Result<CentralDirectory, ArchiveError> {
    let eocd = find_eocd(bytes)?;
    let disk = le16(bytes, eocd + 4)?;
    let cd_disk = le16(bytes, eocd + 6)?;
    let on_disk = le16(bytes, eocd + 8)?;
    let total = le16(bytes, eocd + 10)?;
    let cd_size = le32(bytes, eocd + 12)?;
    let cd_offset = le32(bytes, eocd + 16)?;
    if disk != 0 || cd_disk != 0 || on_disk != total {
        return Err(ArchiveError::Unsupported);
    }
    if total == u16::MAX || cd_size == u32::MAX || cd_offset == u32::MAX {
        return Err(ArchiveError::Unsupported);
    }
    let entries = usize::from(total);
    if entries > limits.max_entries {
        return Err(ArchiveError::TooManyEntries {
            limit: limits.max_entries,
        });
    }
    let offset = to_usize(u64::from(cd_offset))?;
    let end = offset
        .checked_add(to_usize(u64::from(cd_size))?)
        .ok_or_else(|| ArchiveError::Malformed("central directory overflow".to_string()))?;
    if end > eocd {
        return Err(ArchiveError::Malformed(
            "central directory overlaps its end record".to_string(),
        ));
    }
    Ok(CentralDirectory {
        entries,
        offset,
        end,
    })
}

/// 中央目錄紀錄中要與本機標頭交叉比對的欄位。
struct CentralFields<'a> {
    name: &'a [u8],
    flags: u16,
    method: u16,
    compressed: u64,
}

/// 依本機標頭找出資料範圍，並確認本機標頭的名稱、壓縮方式與旗標與中央目錄一致
/// （避免「列出來是 A、解出來是 B」的解析差異）。
fn data_range(
    bytes: &[u8],
    local: usize,
    central: &CentralFields<'_>,
    cd_offset: usize,
) -> Result<std::ops::Range<usize>, ArchiveError> {
    if le32(bytes, local)? != SIG_LOCAL {
        return Err(ArchiveError::Malformed("bad local header".to_string()));
    }
    let local_flags = le16(bytes, local + 6)?;
    let local_method = le16(bytes, local + 8)?;
    if local_method != central.method {
        return Err(ArchiveError::Malformed(
            "local header method differs from central directory".to_string(),
        ));
    }
    if local_flags & FLAG_ENCRYPTED != 0
        || (local_flags ^ central.flags) & (FLAG_ENCRYPTED | FLAG_UTF8) != 0
    {
        return Err(ArchiveError::Malformed(
            "local header flags differ from central directory".to_string(),
        ));
    }
    let central_name = central.name;
    let compressed = central.compressed;
    let name_len = usize::from(le16(bytes, local + 26)?);
    let extra_len = usize::from(le16(bytes, local + 28)?);
    let name_start = local + LOCAL_LEN;
    let local_name = bytes
        .get(name_start..name_start + name_len)
        .ok_or_else(|| ArchiveError::Malformed("truncated local header".to_string()))?;
    if local_name != central_name {
        return Err(ArchiveError::Malformed(
            "local header name differs from central directory".to_string(),
        ));
    }
    let start = name_start + name_len + extra_len;
    let end = start
        .checked_add(to_usize(compressed)?)
        .ok_or_else(|| ArchiveError::Malformed("entry overflow".to_string()))?;
    if end > cd_offset {
        return Err(ArchiveError::Malformed(
            "entry data overlaps the central directory".to_string(),
        ));
    }
    Ok(start..end)
}

/// 讀一筆中央目錄紀錄；回傳項目與下一筆的位置。
fn read_central_entry(
    bytes: &[u8],
    pos: usize,
    cd_offset: usize,
    limits: &ArchiveLimits,
) -> Result<(ParsedEntry, usize, usize), ArchiveError> {
    if le32(bytes, pos)? != SIG_CENTRAL {
        return Err(ArchiveError::Malformed("bad central directory".to_string()));
    }
    let made_by = le16(bytes, pos + 4)?;
    let flags = le16(bytes, pos + 8)?;
    let method = le16(bytes, pos + 10)?;
    let crc = le32(bytes, pos + 16)?;
    let compressed = le32(bytes, pos + 20)?;
    let size = le32(bytes, pos + 24)?;
    let name_len = usize::from(le16(bytes, pos + 28)?);
    let extra_len = usize::from(le16(bytes, pos + 30)?);
    let comment_len = usize::from(le16(bytes, pos + 32)?);
    let disk_start = le16(bytes, pos + 34)?;
    let external = le32(bytes, pos + 38)?;
    let local = to_usize(u64::from(le32(bytes, pos + 42)?))?;
    let raw_name = bytes
        .get(pos + CENTRAL_LEN..pos + CENTRAL_LEN + name_len)
        .ok_or_else(|| ArchiveError::Malformed("truncated name".to_string()))?;
    let name = decode_name(raw_name, flags)?;
    if compressed == u32::MAX || size == u32::MAX || local == to_usize(u64::from(u32::MAX))? {
        return Err(ArchiveError::Unsupported);
    }
    if disk_start != 0 {
        return Err(ArchiveError::Unsupported);
    }
    if flags & FLAG_ENCRYPTED != 0 {
        return Err(ArchiveError::Encrypted(name));
    }
    if method != METHOD_STORED && method != METHOD_DEFLATE {
        return Err(ArchiveError::UnsupportedMethod { name, method });
    }
    check_attributes(&name, made_by, external)?;
    let (segments, is_dir) = sanitize_entry_name(&name)?;
    let size = u64::from(size);
    let compressed = u64::from(compressed);
    if is_dir && size != 0 {
        return Err(ArchiveError::Corrupt(name));
    }
    if size > limits.max_file_bytes {
        return Err(ArchiveError::EntryTooLarge {
            name,
            limit: limits.max_file_bytes,
        });
    }
    if method == METHOD_STORED && compressed != size {
        return Err(ArchiveError::Corrupt(name));
    }
    let data = data_range(
        bytes,
        local,
        &CentralFields {
            name: raw_name,
            flags,
            method,
            compressed,
        },
        cd_offset,
    )?;
    let next = pos + CENTRAL_LEN + name_len + extra_len + comment_len;
    Ok((
        ParsedEntry {
            name,
            segments,
            is_dir,
            method,
            crc,
            size,
            data,
        },
        local,
        next,
    ))
}

/// 完整驗證中央目錄（不寫任何檔案）。
fn parse_archive(bytes: &[u8], limits: &ArchiveLimits) -> Result<Vec<ParsedEntry>, ArchiveError> {
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limits.max_archive_bytes {
        return Err(ArchiveError::ArchiveTooLarge {
            limit: limits.max_archive_bytes,
        });
    }
    let cd = read_eocd(bytes, limits)?;
    let mut entries = Vec::with_capacity(cd.entries);
    let mut seen: HashSet<String> = HashSet::new();
    let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(cd.entries);
    let mut total: u64 = 0;
    let mut pos = cd.offset;
    for _ in 0..cd.entries {
        let (entry, local, next) = read_central_entry(bytes, pos, cd.offset, limits)?;
        pos = next;
        if pos > cd.end {
            return Err(ArchiveError::Malformed(
                "central directory records exceed the declared size".to_string(),
            ));
        }
        total = total.saturating_add(entry.size);
        if total > limits.max_total_bytes {
            return Err(ArchiveError::TotalTooLarge {
                limit: limits.max_total_bytes,
            });
        }
        let key = entry.segments.join("/").to_lowercase();
        if !seen.insert(key) {
            return Err(ArchiveError::Duplicate(entry.name));
        }
        ranges.push((local, entry.data.end));
        entries.push(entry);
    }
    // 各項目（本機標頭到資料結尾）不得重疊：擋下重複引用同一段壓縮資料的壓縮炸彈
    ranges.sort_unstable();
    if ranges.windows(2).any(|w| w[1].0 < w[0].1) {
        return Err(ArchiveError::Malformed("overlapping entries".to_string()));
    }
    Ok(entries)
}

/// 列出壓縮檔內容（完整驗證，不寫任何檔案）。
///
/// # Errors
/// 壓縮檔不合法或超過 `limits` 時回傳 [`ArchiveError`]。
pub fn list_entries(
    bytes: &[u8],
    limits: &ArchiveLimits,
) -> Result<Vec<ArchiveEntry>, ArchiveError> {
    Ok(parse_archive(bytes, limits)?
        .into_iter()
        .map(|e| ArchiveEntry {
            path: e.segments.join("/"),
            is_dir: e.is_dir,
            size: e.size,
        })
        .collect())
}

/// 解出一個項目的內容並核對長度與 CRC-32。
fn decode_entry(bytes: &[u8], entry: &ParsedEntry) -> Result<Vec<u8>, ArchiveError> {
    let raw = bytes
        .get(entry.data.clone())
        .ok_or_else(|| ArchiveError::Corrupt(entry.name.clone()))?;
    let size = to_usize(entry.size)?;
    let out = if entry.method == METHOD_STORED {
        raw.to_vec()
    } else {
        miniz_oxide::inflate::decompress_to_vec_with_limit(raw, size)
            .map_err(|_| ArchiveError::Corrupt(entry.name.clone()))?
    };
    if out.len() != size || crc32fast::hash(&out) != entry.crc {
        return Err(ArchiveError::Corrupt(entry.name.clone()));
    }
    Ok(out)
}

fn write_entries(bytes: &[u8], entries: &[ParsedEntry], dest: &Path) -> Result<(), ArchiveError> {
    for entry in entries {
        let mut path = dest.to_path_buf();
        for segment in &entry.segments {
            path.push(segment);
        }
        if entry.is_dir {
            fs::create_dir_all(&path)?;
            continue;
        }
        let data = decode_entry(bytes, entry)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // `create_new`：已存在（含大小寫不同或短檔名別名指到的同一個檔案）即失敗，絕不覆寫
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(&data)?;
    }
    Ok(())
}

/// 把壓縮檔的檔案解到記憶體 `(路徑, 內容)`；資料夾項目略過。先完整驗證，解開時每個檔案的實際長度
/// 不得超過（也必須等於）已通過上限檢查的長度。
///
/// # Errors
/// 壓縮檔不合法或超過 `limits` 時回傳 [`ArchiveError`]。
pub fn read_entries(
    bytes: &[u8],
    limits: &ArchiveLimits,
) -> Result<Vec<(String, Vec<u8>)>, ArchiveError> {
    parse_archive(bytes, limits)?
        .iter()
        .filter(|entry| !entry.is_dir)
        .map(|entry| Ok((entry.segments.join("/"), decode_entry(bytes, entry)?)))
        .collect()
}

/// 把壓縮檔解到**新建立的** `dest` 資料夾（已存在即拒絕）。先完整驗證，任何失敗都刪除 `dest`。
///
/// # Errors
/// 壓縮檔不合法、超過 `limits`、`dest` 已存在或寫入失敗時回傳 [`ArchiveError`]。
pub fn extract_to_new_dir(
    bytes: &[u8],
    dest: &Path,
    limits: &ArchiveLimits,
) -> Result<Vec<ArchiveEntry>, ArchiveError> {
    let entries = parse_archive(bytes, limits)?;
    match fs::create_dir(dest) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            return Err(ArchiveError::DestinationExists(dest.display().to_string()));
        }
        Err(err) => return Err(err.into()),
    }
    if let Err(err) = write_entries(bytes, &entries, dest) {
        let _ = fs::remove_dir_all(dest);
        return Err(err);
    }
    Ok(entries
        .into_iter()
        .map(|e| ArchiveEntry {
            path: e.segments.join("/"),
            is_dir: e.is_dir,
            size: e.size,
        })
        .collect())
}

/// 讀取 `archive` 檔（先以檔案大小檢查上限再讀入）並解到新建立的 `dest`。
///
/// # Errors
/// 同 [`extract_to_new_dir`]，另含讀檔失敗。
pub fn extract_file_to_new_dir(
    archive: &Path,
    dest: &Path,
    limits: &ArchiveLimits,
) -> Result<Vec<ArchiveEntry>, ArchiveError> {
    let meta = fs::metadata(archive)?;
    if !meta.is_file() {
        return Err(ArchiveError::Malformed("not a regular file".to_string()));
    }
    if meta.len() > limits.max_archive_bytes {
        return Err(ArchiveError::ArchiveTooLarge {
            limit: limits.max_archive_bytes,
        });
    }
    let bytes = fs::read(archive)?;
    extract_to_new_dir(&bytes, dest, limits)
}

/// 寫入 zip 時一個項目的原始欄位（測試可組出不合法的壓縮檔）。
#[derive(Debug, Clone)]
struct RawSpec {
    name: Vec<u8>,
    local_name: Option<Vec<u8>>,
    data: Vec<u8>,
    method: u16,
    flags: u16,
    made_by: u16,
    external: u32,
    declared_size: Option<u32>,
    crc: Option<u32>,
    local_method: Option<u16>,
    local_flags: Option<u16>,
}

impl RawSpec {
    fn file(name: &str, data: &[u8]) -> Self {
        Self {
            name: name.as_bytes().to_vec(),
            local_name: None,
            data: data.to_vec(),
            method: METHOD_DEFLATE,
            flags: FLAG_UTF8,
            made_by: 20,
            external: 0,
            declared_size: None,
            crc: None,
            local_method: None,
            local_flags: None,
        }
    }
}

fn u32_len(len: usize) -> Result<u32, ArchiveError> {
    u32::try_from(len).map_err(|_| ArchiveError::Unsupported)
}

fn u16_len(len: usize) -> Result<u16, ArchiveError> {
    u16::try_from(len).map_err(|_| ArchiveError::Unsupported)
}

/// 依 [`RawSpec`] 組出 zip 位元組（DOS 時間固定為 1980-01-01，輸出可重現）。
fn assemble(specs: &[RawSpec]) -> Result<Vec<u8>, ArchiveError> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for spec in specs {
        let payload = if spec.method == METHOD_DEFLATE {
            miniz_oxide::deflate::compress_to_vec(&spec.data, 6)
        } else {
            spec.data.clone()
        };
        let crc = spec.crc.unwrap_or_else(|| crc32fast::hash(&spec.data));
        let size = match spec.declared_size {
            Some(size) => size,
            None => u32_len(spec.data.len())?,
        };
        let local_off = u32_len(out.len())?;
        let local_name = spec.local_name.as_ref().unwrap_or(&spec.name);
        for (bytes, header) in [(&mut out, SIG_LOCAL), (&mut central, SIG_CENTRAL)] {
            bytes.extend_from_slice(&header.to_le_bytes());
            if header == SIG_CENTRAL {
                bytes.extend_from_slice(&spec.made_by.to_le_bytes());
            }
            bytes.extend_from_slice(&20u16.to_le_bytes()); // version needed
            let (flags, method) = if header == SIG_LOCAL {
                (
                    spec.local_flags.unwrap_or(spec.flags),
                    spec.local_method.unwrap_or(spec.method),
                )
            } else {
                (spec.flags, spec.method)
            };
            bytes.extend_from_slice(&flags.to_le_bytes());
            bytes.extend_from_slice(&method.to_le_bytes());
            bytes.extend_from_slice(&0u16.to_le_bytes()); // time
            bytes.extend_from_slice(&0x0021u16.to_le_bytes()); // date 1980-01-01
            bytes.extend_from_slice(&crc.to_le_bytes());
            bytes.extend_from_slice(&u32_len(payload.len())?.to_le_bytes());
            bytes.extend_from_slice(&size.to_le_bytes());
            let name = if header == SIG_LOCAL {
                local_name
            } else {
                &spec.name
            };
            bytes.extend_from_slice(&u16_len(name.len())?.to_le_bytes());
            bytes.extend_from_slice(&0u16.to_le_bytes()); // extra
            if header == SIG_CENTRAL {
                bytes.extend_from_slice(&0u16.to_le_bytes()); // comment
                bytes.extend_from_slice(&0u16.to_le_bytes()); // disk start
                bytes.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
                bytes.extend_from_slice(&spec.external.to_le_bytes());
                bytes.extend_from_slice(&local_off.to_le_bytes());
            }
            bytes.extend_from_slice(name);
        }
        out.extend_from_slice(&payload);
    }
    let cd_offset = u32_len(out.len())?;
    let cd_size = u32_len(central.len())?;
    let count = u16_len(specs.len())?;
    out.extend_from_slice(&central);
    out.extend_from_slice(&SIG_EOCD.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]); // disk numbers
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

/// 把 `(名稱, 內容)` 寫成 zip（deflate；壓縮後沒有變小的項目改用 stored）。名稱必須通過
/// [`sanitize_entry_name`] 且不分大小寫不重複，產出的壓縮檔必定能被本模組解開。
///
/// # Errors
/// 名稱不安全、重複或內容超過 4 GiB 時回傳 [`ArchiveError`]。
pub fn write_zip(entries: &[(&str, &[u8])]) -> Result<Vec<u8>, ArchiveError> {
    let mut seen = HashSet::new();
    let mut specs = Vec::with_capacity(entries.len());
    for (name, data) in entries {
        let (segments, is_dir) = sanitize_entry_name(name)?;
        if is_dir {
            return Err(ArchiveError::UnsafeName {
                name: (*name).to_string(),
                reason: "directory entries are not written",
            });
        }
        let normalized = segments.join("/");
        if !seen.insert(normalized.to_lowercase()) {
            return Err(ArchiveError::Duplicate(normalized));
        }
        let mut spec = RawSpec::file(&normalized, data);
        if miniz_oxide::deflate::compress_to_vec(data, 6).len() >= data.len() {
            spec.method = METHOD_STORED;
        }
        specs.push(spec);
    }
    assemble(&specs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "deskkit-archive-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn assert_rejected(specs: &[RawSpec], check: impl Fn(&ArchiveError) -> bool, tag: &str) {
        let bytes = assemble(specs).unwrap();
        let root = temp_root(tag);
        let dest = root.join("out");
        let err = extract_to_new_dir(&bytes, &dest, &ArchiveLimits::WIDGET_PACKAGE)
            .expect_err("hostile archive must be rejected");
        assert!(check(&err), "{tag}: unexpected error {err:?}");
        assert!(!dest.exists(), "{tag}: nothing may be written");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn entries_are_read_into_memory_within_the_limits() {
        let limits = ArchiveLimits {
            max_archive_bytes: 10_000,
            max_entries: 2,
            max_file_bytes: 100,
            max_total_bytes: 150,
        };
        let read = |files: &[(&str, &[u8])]| read_entries(&write_zip(files).unwrap(), &limits);
        let picture = [1_u8; 80];
        assert_eq!(
            read(&[("a.png", &picture[..70]), ("b.png", &picture)]).unwrap(),
            [
                ("a.png".to_string(), picture[..70].to_vec()),
                ("b.png".to_string(), picture.to_vec())
            ]
        );
        assert!(matches!(
            read(&[("a.png", &[0; 101])]),
            Err(ArchiveError::EntryTooLarge { .. })
        ));
        assert!(matches!(
            read(&[("a.png", &picture), ("b.png", &picture)]),
            Err(ArchiveError::TotalTooLarge { .. })
        ));
        assert!(matches!(
            read(&[("a", b"x"), ("b", b"x"), ("c", b"x")]),
            Err(ArchiveError::TooManyEntries { .. })
        ));
        assert!(read_entries(b"not a zip", &limits).is_err());
    }

    #[test]
    fn round_trip_preserves_names_and_contents() {
        let wasm = vec![7u8; 100_000];
        let manifest = b"[widget]\nid = \"com.example.hi\"\n".to_vec();
        let bytes = write_zip(&[("manifest.toml", &manifest), ("widget.wasm", &wasm)]).unwrap();
        let root = temp_root("roundtrip");
        let dest = root.join("out");
        let entries = extract_to_new_dir(&bytes, &dest, &ArchiveLimits::WIDGET_PACKAGE).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(fs::read(dest.join("manifest.toml")).unwrap(), manifest);
        assert_eq!(fs::read(dest.join("widget.wasm")).unwrap(), wasm);
        // 已存在的目的地一律拒絕（絕不解到既有資料夾）
        assert!(matches!(
            extract_to_new_dir(&bytes, &dest, &ArchiveLimits::WIDGET_PACKAGE),
            Err(ArchiveError::DestinationExists(_))
        ));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn nested_folders_and_backslash_names_extract_inside_destination() {
        let mut spec = RawSpec::file("DeskKit-1.0.0\\packages\\a\\manifest.toml", b"x");
        spec.method = METHOD_STORED;
        let dir = RawSpec {
            data: Vec::new(),
            ..RawSpec::file("DeskKit-1.0.0/", b"")
        };
        let bytes = assemble(&[dir, spec]).unwrap();
        let root = temp_root("nested");
        let dest = root.join("out");
        extract_to_new_dir(&bytes, &dest, &ArchiveLimits::RELEASE_BUNDLE).unwrap();
        assert!(
            dest.join("DeskKit-1.0.0/packages/a/manifest.toml")
                .is_file()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn path_traversal_absolute_ads_and_reserved_names_are_rejected() {
        for name in [
            "../evil.txt",
            "..\\evil.txt",
            "a/../../evil.txt",
            "/etc/passwd",
            "\\\\server\\share\\x",
            "C:\\Windows\\evil.dll",
            "C:evil.dll",
            "widget.wasm:hidden",
            "CON",
            "nul.txt",
            "Com1.wasm",
            "LPT\u{b9}",
            "a/./b",
            "a//b",
            "trailing.",
            "trailing ",
            "WIDGET~1.WAS",
            "bad|name",
            "ctl\u{1}name",
            "",
        ] {
            assert_rejected(
                &[RawSpec::file(name, b"payload")],
                |e| matches!(e, ArchiveError::UnsafeName { .. }),
                &format!("name-{}", name.len()),
            );
        }
    }

    #[test]
    fn symlinks_reparse_points_and_special_files_are_rejected() {
        let mut symlink = RawSpec::file("link", b"../../target");
        symlink.made_by = (UNIX_HOST << 8) | 0x14;
        symlink.external = 0o120_777 << 16;
        assert_rejected(
            &[symlink],
            |e| matches!(e, ArchiveError::Link(_)),
            "symlink",
        );
        let mut reparse = RawSpec::file("junction", b"");
        reparse.external = DOS_REPARSE_POINT;
        assert_rejected(
            &[reparse],
            |e| matches!(e, ArchiveError::Link(_)),
            "reparse",
        );
        let mut fifo = RawSpec::file("fifo", b"");
        fifo.made_by = (UNIX_HOST << 8) | 0x14;
        fifo.external = 0o010_644 << 16;
        assert_rejected(&[fifo], |e| matches!(e, ArchiveError::Link(_)), "fifo");
        // 一般的 Unix 檔案權限可以接受
        let mut regular = RawSpec::file("ok.txt", b"ok");
        regular.made_by = (UNIX_HOST << 8) | 0x14;
        regular.external = 0o100_644 << 16;
        let bytes = assemble(&[regular]).unwrap();
        assert!(list_entries(&bytes, &ArchiveLimits::WIDGET_PACKAGE).is_ok());
    }

    #[test]
    fn duplicates_ignoring_case_are_rejected() {
        assert_rejected(
            &[
                RawSpec::file("widget.wasm", b"a"),
                RawSpec::file("WIDGET.WASM", b"b"),
            ],
            |e| matches!(e, ArchiveError::Duplicate(_)),
            "dup",
        );
    }

    #[test]
    fn zip_bombs_and_size_limits_are_enforced() {
        // 宣告 1 KiB，實際解出 1 MiB：以宣告大小為上限解壓縮，長度不符即拒絕
        let mut bomb = RawSpec::file("bomb.bin", &vec![0u8; 1024 * 1024]);
        bomb.declared_size = Some(1024);
        assert_rejected(&[bomb], |e| matches!(e, ArchiveError::Corrupt(_)), "bomb");
        // 宣告超過單檔上限
        let mut huge = RawSpec::file("huge.bin", b"x");
        huge.declared_size = Some(u32::try_from(33 * MIB).unwrap());
        assert_rejected(
            &[huge],
            |e| matches!(e, ArchiveError::EntryTooLarge { .. }),
            "huge",
        );
        // 累計超過總上限
        let specs: Vec<RawSpec> = (0..3)
            .map(|i| {
                let mut s = RawSpec::file(&format!("part{i}.bin"), b"x");
                s.declared_size = Some(u32::try_from(20 * MIB).unwrap());
                s
            })
            .collect();
        assert_rejected(
            &specs,
            |e| matches!(e, ArchiveError::TotalTooLarge { .. }),
            "total",
        );
        // 項目數上限
        let many: Vec<RawSpec> = (0..17)
            .map(|i| RawSpec::file(&format!("f{i}"), b"x"))
            .collect();
        assert_rejected(
            &many,
            |e| matches!(e, ArchiveError::TooManyEntries { .. }),
            "many",
        );
    }

    #[test]
    fn crc_mismatch_name_mismatch_encryption_and_methods_are_rejected() {
        let mut crc = RawSpec::file("a.txt", b"hello");
        crc.crc = Some(0xDEAD_BEEF);
        assert_rejected(&[crc], |e| matches!(e, ArchiveError::Corrupt(_)), "crc");
        let mut mismatch = RawSpec::file("manifest.toml", b"x");
        mismatch.local_name = Some(b"../evil.txt".to_vec());
        assert_rejected(
            &[mismatch],
            |e| matches!(e, ArchiveError::Malformed(_)),
            "local-name",
        );
        let mut encrypted = RawSpec::file("a.txt", b"x");
        encrypted.flags |= FLAG_ENCRYPTED;
        assert_rejected(
            &[encrypted],
            |e| matches!(e, ArchiveError::Encrypted(_)),
            "encrypted",
        );
        let mut bzip = RawSpec::file("a.txt", b"x");
        bzip.method = 12;
        assert_rejected(
            &[bzip],
            |e| matches!(e, ArchiveError::UnsupportedMethod { .. }),
            "method",
        );
        let mut non_utf8 = RawSpec::file("a.txt", b"x");
        non_utf8.name = vec![b'a', 0xE9, b'.', b't'];
        non_utf8.flags = 0;
        assert_rejected(
            &[non_utf8],
            |e| matches!(e, ArchiveError::UnsafeName { .. }),
            "cp437",
        );
    }

    #[test]
    fn local_header_method_and_flags_must_match_the_central_directory() {
        let mut method = RawSpec::file("a.txt", b"hello hello hello");
        method.local_method = Some(METHOD_STORED);
        assert_rejected(
            &[method],
            |e| matches!(e, ArchiveError::Malformed(_)),
            "local-method",
        );
        let mut encrypted_local = RawSpec::file("a.txt", b"x");
        encrypted_local.local_flags = Some(FLAG_UTF8 | FLAG_ENCRYPTED);
        assert_rejected(
            &[encrypted_local],
            |e| matches!(e, ArchiveError::Malformed(_)),
            "local-encrypted",
        );
        let mut utf8 = RawSpec::file("a.txt", b"x");
        utf8.local_flags = Some(0);
        assert_rejected(
            &[utf8],
            |e| matches!(e, ArchiveError::Malformed(_)),
            "local-utf8",
        );
    }

    #[test]
    fn central_directory_records_must_fit_the_declared_size() {
        let good = write_zip(&[("a.txt", b"hello"), ("b.txt", b"world")]).unwrap();
        let eocd = find_eocd(&good).unwrap();
        let mut short = good.clone();
        let size = le32(&good, eocd + 12).unwrap();
        short[eocd + 12..eocd + 16].copy_from_slice(&(size - 1).to_le_bytes());
        assert!(matches!(
            list_entries(&short, &ArchiveLimits::WIDGET_PACKAGE),
            Err(ArchiveError::Malformed(_))
        ));
        assert!(list_entries(&good, &ArchiveLimits::WIDGET_PACKAGE).is_ok());
    }

    #[test]
    fn windows_powershell_compress_archive_output_extracts() {
        // `Compress-Archive`（Windows PowerShell 5.1）產生的壓縮檔：子資料夾以反斜線分隔
        let bytes = include_bytes!("../tests/fixtures/compress-archive-ps51.zip");
        let root = temp_root("ps51");
        let dest = root.join("out");
        let entries = extract_to_new_dir(bytes, &dest, &ArchiveLimits::WIDGET_PACKAGE).unwrap();
        assert_eq!(entries.iter().filter(|e| !e.is_dir).count(), 2);
        assert_eq!(
            fs::read(dest.join("a.txt")).unwrap(),
            b"hello from powershell\n"
        );
        assert_eq!(
            fs::read(dest.join("sub").join("b.txt")).unwrap(),
            b"nested file\n"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn zip64_markers_truncation_and_garbage_are_rejected() {
        let mut zip64 = RawSpec::file("a.txt", b"x");
        zip64.declared_size = Some(u32::MAX);
        assert_rejected(
            &[zip64],
            |e| matches!(e, ArchiveError::Unsupported),
            "zip64",
        );
        let good = write_zip(&[("a.txt", b"hello world")]).unwrap();
        for cut in [0, 10, good.len() / 2, good.len() - 1] {
            assert!(list_entries(&good[..cut], &ArchiveLimits::WIDGET_PACKAGE).is_err());
        }
        assert!(
            list_entries(
                b"not a zip at all, definitely",
                &ArchiveLimits::WIDGET_PACKAGE
            )
            .is_err()
        );
    }

    #[test]
    fn overlapping_entries_are_rejected() {
        // 兩個中央目錄紀錄指向同一段資料（常見的重疊式壓縮炸彈）
        let bytes = assemble(&[RawSpec::file("a.txt", b"same")]).unwrap();
        let eocd = find_eocd(&bytes).unwrap();
        let cd_offset = usize::try_from(le32(&bytes, eocd + 16).unwrap()).unwrap();
        let record = bytes[cd_offset..eocd].to_vec();
        let mut second = record.clone();
        // 第二筆名稱改為 b.txt（本機標頭名稱仍是 a.txt → 被名稱檢查擋下也算拒絕）
        let name_at = CENTRAL_LEN;
        second[name_at] = b'b';
        let mut forged = bytes[..cd_offset].to_vec();
        forged.extend_from_slice(&record);
        forged.extend_from_slice(&second);
        let mut tail = bytes[eocd..].to_vec();
        tail[8..10].copy_from_slice(&2u16.to_le_bytes());
        tail[10..12].copy_from_slice(&2u16.to_le_bytes());
        tail[12..16].copy_from_slice(&u32::try_from(record.len() * 2).unwrap().to_le_bytes());
        forged.extend_from_slice(&tail);
        assert!(matches!(
            list_entries(&forged, &ArchiveLimits::WIDGET_PACKAGE),
            Err(ArchiveError::Malformed(_))
        ));
        // 同名稱（重複）也拒絕
        let mut same = bytes[..cd_offset].to_vec();
        same.extend_from_slice(&record);
        same.extend_from_slice(&record);
        same.extend_from_slice(&tail);
        assert!(list_entries(&same, &ArchiveLimits::WIDGET_PACKAGE).is_err());
    }

    #[test]
    fn write_zip_refuses_unsafe_or_duplicate_names() {
        assert!(write_zip(&[("../x", b"1")]).is_err());
        assert!(write_zip(&[("dir/", b"")]).is_err());
        assert!(write_zip(&[("a", b"1"), ("A", b"2")]).is_err());
        // 不可壓縮的內容改用 stored，仍可解開
        let noise: Vec<u8> = (0..4096u32)
            .map(|i| u8::try_from(i.wrapping_mul(2_654_435_761) >> 24).unwrap())
            .collect();
        let bytes = write_zip(&[("noise.bin", &noise)]).unwrap();
        let entries = list_entries(&bytes, &ArchiveLimits::WIDGET_PACKAGE).unwrap();
        assert_eq!(entries[0].size, 4096);
    }

    #[test]
    fn extract_file_checks_size_before_reading() {
        let root = temp_root("file-limit");
        let archive = root.join("big.dkwidget");
        let file = fs::File::create(&archive).unwrap();
        file.set_len(41 * MIB).unwrap();
        drop(file);
        assert!(matches!(
            extract_file_to_new_dir(&archive, &root.join("out"), &ArchiveLimits::WIDGET_PACKAGE),
            Err(ArchiveError::ArchiveTooLarge { .. })
        ));
        assert!(!root.join("out").exists());
        let _ = fs::remove_dir_all(root);
    }
}
