//! 小工具自訂字型與開源字型免安裝管理（`FP-29b`：純安全 Rust，無 `unsafe`）。
//!
//! 職責：
//! - 驗證 `.ttf` / `.otf` / `.ttc` 魔數與大小上限（單檔 ≤ 32 MiB，TOCTOU-free `Read::take`）；
//! - 以純安全位元組切片解析 OpenType / TrueType `name` 表提取字族名稱（優先 `nameID = 16` Preferred Family，
//!   其次 `nameID = 1` Font Family；支援 Windows UTF-16BE 與 Mac Roman）；
//! - 原子寫入並去重管理 `%LOCALAPPDATA%\DeskKit\fonts\`，杜絕路徑穿越與檔名偽造；
//! - 提供精選開源字型官方安全 `https://` 下載連結（僅由使用者明確點擊才開啟瀏覽器，零背景連網）。

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::atomic_file::write_atomic;
use crate::is_bidi_control;
use crate::trust::sha256_hex;

/// 單一匯入字型檔案的大小上限（32 MiB；防範惡意超大檔案造成記憶體耗盡）。
pub const MAX_FONT_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// 字族顯示名稱長度上限（字元）。
pub(crate) const MAX_FONT_FAMILY_CHARS: usize = 80;
/// 最多可於使用者目錄保留的自訂匯入字型檔案數。
pub(crate) const MAX_IMPORTED_FONTS: usize = 32;

/// 支援應用程式內一鍵下載的固定版本精選字型描述（下載後強制比對固定 SHA-256 才寫入字型庫，對應 C8）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectFontDownload {
    /// 固定版本官方安全 `https://` 直連字型檔網址
    pub url: &'static str,
    /// 對應純字型檔名（決定副檔名並驗證安全性）
    pub file_name: &'static str,
    /// 預期內容 SHA-256（64 位小寫十六進位，不符即中止匯入）
    pub sha256: &'static str,
    /// 介面顯示用的檔案大小提示
    pub size_hint: &'static str,
}

/// 精選開源字型官方導引項目（支援釘選 SHA-256 一鍵下載或開啟瀏覽器下載頁）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenSourceFontRecommendation {
    /// 對應字族名稱
    pub family: &'static str,
    /// 顯示名稱
    pub display_name: &'static str,
    /// 一句話風格說明
    pub subtitle: &'static str,
    /// 官方安全 `https://` 下載頁
    pub download_url: &'static str,
    /// 選配：已釘選官方版本與 SHA-256 之應用程式內一鍵下載來源
    pub direct_download: Option<DirectFontDownload>,
}

/// 精選開源字型清單（高質感繁中／拉丁／等寬字體，一律採官方安全 HTTPS 來源）。
pub const RECOMMENDED_OPEN_SOURCE_FONTS: &[OpenSourceFontRecommendation] = &[
    OpenSourceFontRecommendation {
        family: "Noto Sans TC",
        display_name: "Noto Sans TC",
        subtitle: "思源黑體繁中 · 完整字重",
        download_url: "https://fonts.google.com/noto/specimen/Noto+Sans+TC",
        direct_download: None,
    },
    OpenSourceFontRecommendation {
        family: "Inter",
        display_name: "Inter",
        subtitle: "Apple SF 風格幾何無襯線",
        download_url: "https://rsms.me/inter/",
        direct_download: None,
    },
    OpenSourceFontRecommendation {
        family: "LXGW WenKai TC",
        display_name: "霞鶩文楷 TC",
        subtitle: "溫潤手寫楷體 · 繁中完整",
        download_url: "https://github.com/lxgw/LxgwWenkaiTC/releases",
        direct_download: None,
    },
    OpenSourceFontRecommendation {
        family: "JetBrains Mono",
        display_name: "JetBrains Mono",
        subtitle: "俐落等寬數字 · 監測與時鐘",
        download_url: "https://www.jetbrains.com/lp/mono/",
        direct_download: Some(DirectFontDownload {
            url: "https://raw.githubusercontent.com/JetBrains/JetBrainsMono/v2.304/fonts/ttf/JetBrainsMono-Regular.ttf",
            file_name: "JetBrainsMono-Regular.ttf",
            sha256: "a0bf60ef0f83c5ed4d7a75d45838548b1f6873372dfac88f71804491898d138f",
            size_hint: "~268 KB",
        }),
    },
    OpenSourceFontRecommendation {
        family: "Geist",
        display_name: "Geist",
        subtitle: "極簡現代介面無襯線",
        download_url: "https://vercel.com/font",
        direct_download: None,
    },
];

/// Windows 常見且無需額外下載即可立即可用的內建替代字型清單：（字族、顯示名稱、分類）。
pub const BUILTIN_ALTERNATE_FONTS: &[(&str, &str, &str)] = &[
    ("Microsoft JhengHei UI", "微軟正黑體", "無襯線"),
    ("Consolas", "Consolas", "等寬"),
    ("Georgia", "Georgia", "襯線"),
];

/// 字族在介面上的顯示名稱（內建替代字型用中文名稱，其餘照原名）。
#[must_use]
pub fn font_display_name(family: &str) -> &str {
    BUILTIN_ALTERNATE_FONTS
        .iter()
        .find(|(fam, _, _)| fam.eq_ignore_ascii_case(family))
        .map_or(family, |(_, display, _)| display)
}

/// 已匯入至使用者字型庫（`%LOCALAPPDATA%\DeskKit\fonts\`）的單一字型檔資訊。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedFontEntry {
    /// 儲存於 `fonts/` 目錄下的安全純檔名（不含路徑分隔符）
    pub file_name: String,
    /// 由 OpenType/TrueType `name` 表解析出的字族名稱
    pub family_name: String,
    /// 檔案內容 SHA-256（64 位小寫十六進位，用於去重與快取失效）
    pub sha256: String,
    /// 檔案大小（位元組）
    pub size_bytes: u64,
}

/// 字型驗證與匯入錯誤。
#[derive(Debug, Error)]
pub enum FontError {
    /// 檔案副檔名不受支援（僅允許 `.ttf`、`.otf`、`.ttc`）
    #[error("僅支援 .ttf、.otf 與 .ttc 字型檔")]
    UnsupportedExtension,
    /// 檔案大小超過 32 MiB 上限
    #[error("字型檔超過 32 MiB 大小上限，已拒絕載入")]
    FileTooLarge,
    /// 檔案魔數無效、格式損毀或缺少字族名稱表
    #[error("字型檔格式無效或已損毀（{0}）")]
    InvalidFormat(String),
    /// 已達使用者字型庫數量上限
    #[error("最多可匯入 {MAX_IMPORTED_FONTS} 個字型檔，請先刪除未使用的字型")]
    LimitReached,
    /// 檔名無效（含路徑分隔符或 `..`）
    #[error("字型檔名不合法")]
    InvalidFileName,
    /// 下載字型檔的 SHA-256 摘要與預期不符（已拒絕寫入磁碟）
    #[error("字型檔 SHA-256 校驗不符，已中止匯入")]
    DigestMismatch,
    /// 檔案讀寫失敗
    #[error("讀取或寫入字型檔失敗：{0}")]
    Io(#[from] io::Error),
}

/// 取得使用者免安裝字型庫目錄（`<data_root>/fonts`）。
#[must_use]
pub fn fonts_dir(data_root: &Path) -> PathBuf {
    data_root.join("fonts")
}

/// 清理並驗證字族名稱：去除首尾空白、禁止控制與雙向字元、限制長度於 80 字元內；無效時回傳空字串（退回系統預設）。
#[must_use]
pub fn sanitize_font_family(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_FONT_FAMILY_CHARS
        || trimmed
            .chars()
            .any(|c| c.is_control() || is_bidi_control(c))
    {
        return String::new();
    }
    trimmed.to_string()
}

/// 檢查檔名是否為單一純字型檔名（無路徑分隔符、無 `..`、副檔名為 `.ttf`/`.otf`/`.ttc`）。
#[must_use]
pub(crate) fn is_safe_font_file_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 {
        return false;
    }
    if name.contains(['/', '\\', ':', '\0']) || name.contains("..") {
        return false;
    }
    let Some(ext) = Path::new(name).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    is_supported_font_ext(ext)
}

fn is_supported_font_ext(ext: &str) -> bool {
    ext.eq_ignore_ascii_case("ttf")
        || ext.eq_ignore_ascii_case("otf")
        || ext.eq_ignore_ascii_case("ttc")
}

/// 有上限讀取檔案（`Read::take(limit + 1)` 杜絕 TOCTOU 競態）。
fn read_bounded_font_bytes(path: &Path) -> Result<Vec<u8>, FontError> {
    let file = fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_FONT_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FONT_FILE_BYTES {
        return Err(FontError::FileTooLarge);
    }
    Ok(bytes)
}

/// 驗證 `TrueType` / `OpenType` / TTC 魔數並解析主要字族名稱。
///
/// 優先讀取 `nameID = 16`（Typographic / Preferred Family），其次 `nameID = 1`（Font Family）；
/// 僅使用安全切片邊界檢查，任何截斷、偏移越界或非字型資料皆安全回傳 [`FontError::InvalidFormat`]。
///
/// # Errors
/// 魔數不符、表目錄越界或找不到有效字族名稱時回傳 [`FontError::InvalidFormat`]。
pub(crate) fn parse_font_family_name(bytes: &[u8]) -> Result<String, FontError> {
    parse_font_names(bytes).map(|names| names.family)
}

/// 字型檔的兩種字族名稱。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontNames {
    /// 顯示與儲存用的排版字族（`nameID = 16`，沒有時為 `nameID = 1`），例如 `Inter`
    pub family: String,
    /// DirectWrite 預設（WWS）字型集合比對用的字族（`nameID = 21`，沒有時為 `nameID = 1`），
    /// 例如單一 `SemiBold` 檔案的 `Inter SemiBold`
    pub wws_family: String,
}

/// 驗證字型檔並同時解析排版字族與 WWS 字族名稱（見 [`FontNames`]）。
///
/// # Errors
/// 同 [`parse_font_family_name`]，另外缺少必要字型表（`cmap`、`head`、`hhea`、`hmtx`、`maxp`
/// 以及 `glyf`+`loca` 或 `CFF `/`CFF2`）時也視為損毀或偽造檔。
pub fn parse_font_names(bytes: &[u8]) -> Result<FontNames, FontError> {
    if bytes.len() < 12 {
        return Err(FontError::InvalidFormat("檔案過短".into()));
    }
    let sfnt_offset = match &bytes[0..4] {
        // TrueType (0x00010000 / "true") 或 OpenType CFF ("OTTO")
        [0x00, 0x01, 0x00, 0x00] | b"true" | b"OTTO" => 0usize,
        // TrueType Collection ("ttcf")：取第一個字體偏移
        b"ttcf" => {
            if bytes.len() < 16 {
                return Err(FontError::InvalidFormat("TTC 標頭不完整".into()));
            }
            let num_fonts = read_be_u32(bytes, 8)?;
            if num_fonts == 0 {
                return Err(FontError::InvalidFormat("TTC 不含任何字體".into()));
            }
            let first = read_be_u32(bytes, 12)? as usize;
            if first.checked_add(12).is_none_or(|end| end > bytes.len()) {
                return Err(FontError::InvalidFormat("TTC 偏移越界".into()));
            }
            match &bytes[first..first + 4] {
                [0x00, 0x01, 0x00, 0x00] | b"true" | b"OTTO" => first,
                _ => return Err(FontError::InvalidFormat("TTC 內含無效字體標頭".into())),
            }
        }
        _ => {
            return Err(FontError::InvalidFormat(
                "非 TrueType/OpenType 字型檔".into(),
            ));
        }
    };

    let num_tables = usize::from(read_be_u16(bytes, sfnt_offset + 4)?);
    if num_tables == 0 || num_tables > 256 {
        return Err(FontError::InvalidFormat("表目錄數量異常".into()));
    }
    let dir_start = sfnt_offset
        .checked_add(12)
        .ok_or_else(|| FontError::InvalidFormat("偏移溢位".into()))?;
    let mut name_table: Option<(usize, usize)> = None;
    let mut tags: HashSet<[u8; 4]> = HashSet::new();
    for i in 0..num_tables {
        let rec = dir_start
            .checked_add(i * 16)
            .ok_or_else(|| FontError::InvalidFormat("表目錄溢位".into()))?;
        let rec_end = rec
            .checked_add(16)
            .ok_or_else(|| FontError::InvalidFormat("表目錄溢位".into()))?;
        if rec_end > bytes.len() {
            return Err(FontError::InvalidFormat("表目錄截斷".into()));
        }
        let tag = [bytes[rec], bytes[rec + 1], bytes[rec + 2], bytes[rec + 3]];
        tags.insert(tag);
        if &tag == b"name" && name_table.is_none() {
            let offset = read_be_u32(bytes, rec + 8)? as usize;
            let length = read_be_u32(bytes, rec + 12)? as usize;
            let end = offset
                .checked_add(length)
                .ok_or_else(|| FontError::InvalidFormat("name 表範圍溢位".into()))?;
            if end > bytes.len() || length < 6 {
                return Err(FontError::InvalidFormat("name 表截斷或越界".into()));
            }
            name_table = Some((offset, length));
        }
    }

    let has = |t: &[u8; 4]| tags.contains(t);
    let has_outlines = (has(b"glyf") && has(b"loca")) || has(b"CFF ") || has(b"CFF2");
    let has_core = [b"cmap", b"head", b"hhea", b"hmtx", b"maxp"]
        .iter()
        .all(|t| has(t));
    if !has_core || !has_outlines {
        return Err(FontError::InvalidFormat(
            "缺少必要字型表，可能是損毀或偽造的字型檔".into(),
        ));
    }

    let (table_off, table_len) =
        name_table.ok_or_else(|| FontError::InvalidFormat("缺少 name 名稱表".into()))?;
    let table = &bytes[table_off..table_off + table_len];
    let family = extract_best_family_from_name_table(table, 16)?;
    let wws_family = extract_best_family_from_name_table(table, 21)?;
    Ok(FontNames { family, wws_family })
}

/// 取 `preferred_id`（16 = 排版字族、21 = WWS 字族）的最佳名稱，沒有時退回 `nameID = 1`。
fn extract_best_family_from_name_table(
    table: &[u8],
    preferred_id: u16,
) -> Result<String, FontError> {
    let count = usize::from(read_be_u16(table, 2)?);
    let string_offset = usize::from(read_be_u16(table, 4)?);
    if string_offset > table.len() {
        return Err(FontError::InvalidFormat("name 字串區偏移越界".into()));
    }
    let mut best: Option<(u8, String)> = None;
    for i in 0..count {
        let rec = 6 + i * 12;
        if rec + 12 > table.len() {
            break;
        }
        let platform_id = read_be_u16(table, rec)?;
        let encoding_id = read_be_u16(table, rec + 2)?;
        let language_id = read_be_u16(table, rec + 4)?;
        let name_id = read_be_u16(table, rec + 6)?;
        let str_len = usize::from(read_be_u16(table, rec + 8)?);
        let str_off = usize::from(read_be_u16(table, rec + 10)?);

        // 僅取指定的偏好字族或 Font Family (1)
        if name_id != preferred_id && name_id != 1 {
            continue;
        }
        let Some(start) = string_offset.checked_add(str_off) else {
            continue;
        };
        let Some(end) = start.checked_add(str_len) else {
            continue;
        };
        if end > table.len() || str_len == 0 {
            continue;
        }
        let raw_slice = &table[start..end];
        let decoded = match (platform_id, encoding_id) {
            // Windows Unicode BMP / Full 或 Unicode 平台：UTF-16BE
            (3, 1 | 10) | (0, _) => decode_utf16be(raw_slice),
            // Macintosh Roman：取可列印 ASCII
            (1, 0) => decode_ascii_subset(raw_slice),
            _ => None,
        };
        let Some(name) = decoded
            .map(|s| sanitize_font_family(&s))
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        // 優先權：nameID=16 > nameID=1；Windows Unicode 英文(0x0409)或通用 > 其他語系 > Mac Roman
        let rank = family_record_priority(name_id == preferred_id, platform_id, language_id);
        if best.as_ref().is_none_or(|(cur_rank, _)| rank > *cur_rank) {
            best = Some((rank, name));
        }
    }
    best.map(|(_, name)| name)
        .ok_or_else(|| FontError::InvalidFormat("name 表內找不到有效字族名稱".into()))
}

const fn family_record_priority(preferred: bool, platform_id: u16, language_id: u16) -> u8 {
    let base: u8 = if preferred { 20 } else { 10 };
    let plat: u8 = match platform_id {
        3 if language_id == 0x0409 => 6,
        3 => 4,
        0 => 3,
        _ => 1,
    };
    base + plat
}

fn decode_utf16be(raw: &[u8]) -> Option<String> {
    if raw.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
        .collect();
    String::from_utf16(&units).ok()
}

fn decode_ascii_subset(raw: &[u8]) -> Option<String> {
    if raw.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        std::str::from_utf8(raw).ok().map(str::to_string)
    } else {
        None
    }
}

fn read_be_u16(bytes: &[u8], offset: usize) -> Result<u16, FontError> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| FontError::InvalidFormat("讀取 u16 越界".into()))?;
    Ok(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_be_u32(bytes: &[u8], offset: usize) -> Result<u32, FontError> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| FontError::InvalidFormat("讀取 u32 越界".into()))?;
    Ok(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// 已掃描字型檔的快取鍵：完整路徑＋大小＋修改時間（任一改變即重新讀檔、解析與雜湊）。
type FontScanKey = (PathBuf, u64, Option<std::time::SystemTime>);

fn font_scan_cache() -> &'static Mutex<HashMap<FontScanKey, Option<ImportedFontEntry>>> {
    static CACHE: OnceLock<Mutex<HashMap<FontScanKey, Option<ImportedFontEntry>>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 讀檔、驗證並雜湊單一字型檔；結果依（路徑、大小、修改時間）快取，
/// 管理中心每次開啟或重新整理時不必重讀整個字型庫（最多 32 × 32 MiB）。
fn scan_font_file_cached(path: &Path, file_name: &str) -> Option<ImportedFontEntry> {
    let meta = fs::metadata(path).ok()?;
    let key: FontScanKey = (path.to_path_buf(), meta.len(), meta.modified().ok());
    if let Some(hit) = font_scan_cache()
        .lock()
        .ok()
        .and_then(|cache| cache.get(&key).cloned())
    {
        return hit;
    }
    let scanned = read_bounded_font_bytes(path).ok().and_then(|bytes| {
        let family_name = parse_font_family_name(&bytes).ok()?;
        Some(ImportedFontEntry {
            file_name: file_name.to_string(),
            family_name,
            sha256: sha256_hex(&bytes),
            size_bytes: bytes.len() as u64,
        })
    });
    if let Ok(mut cache) = font_scan_cache().lock() {
        // 只保留目前存在的路徑，避免長時間執行後無限成長
        if cache.len() > MAX_IMPORTED_FONTS * 4 {
            cache.clear();
        }
        cache.insert(key, scanned.clone());
    }
    scanned
}

/// 掃描使用者字型庫目錄，回傳所有合法且未超限的已匯入字型清單（依字族名稱排序）。
#[must_use]
pub fn list_imported_fonts(fonts_root: &Path) -> Vec<ImportedFontEntry> {
    let Ok(read_dir) = fs::read_dir(fonts_root) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    let mut seen_hashes = HashSet::new();
    for dir_entry in read_dir.flatten() {
        let path = dir_entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_safe_font_file_name(file_name) {
            continue;
        }
        let Some(entry) = scan_font_file_cached(&path, file_name) else {
            continue;
        };
        if !seen_hashes.insert(entry.sha256.clone()) {
            continue;
        }
        entries.push(entry);
        if entries.len() >= MAX_IMPORTED_FONTS {
            break;
        }
    }
    entries.sort_by(|a, b| {
        a.family_name
            .to_ascii_lowercase()
            .cmp(&b.family_name.to_ascii_lowercase())
            .then_with(|| a.file_name.cmp(&b.file_name))
    });
    entries
}

/// 驗證並匯入本機 `.ttf`/`.otf`/`.ttc` 字型檔至使用者字型庫（不需管理員權限、自動 SHA-256 去重與原子寫入）。
///
/// # Errors
/// 副檔名不符、大小超過 32 MiB、格式損毀、超過數量上限或磁碟寫入失敗時回傳 [`FontError`]。
pub fn import_font_file(
    src_path: &Path,
    fonts_root: &Path,
) -> Result<ImportedFontEntry, FontError> {
    let ext = src_path
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| is_supported_font_ext(e))
        .map(str::to_ascii_lowercase)
        .ok_or(FontError::UnsupportedExtension)?;

    let bytes = read_bounded_font_bytes(src_path)?;
    let file_name = format!("import.{ext}");
    verify_and_import_font_bytes(fonts_root, &file_name, &bytes, None)
}

/// 驗證記憶體中字型位元組（大小上限、選配 SHA-256 校驗、OpenType 結構與字族解析）並原子寫入使用者字型庫（對應 C8）。
///
/// 若 `expected_sha256` 為 `Some`，必須完全吻合（忽略大小寫）才允許寫入磁碟；不符時回傳 [`FontError::DigestMismatch`]。
///
/// # Errors
/// 檔名或副檔名不合法、大小超過 32 MiB、SHA-256 不符、字型格式損毀、超過數量上限或磁碟寫入失敗時回傳 [`FontError`]。
pub fn verify_and_import_font_bytes(
    fonts_root: &Path,
    file_name: &str,
    bytes: &[u8],
    expected_sha256: Option<&str>,
) -> Result<ImportedFontEntry, FontError> {
    if file_name.is_empty()
        || file_name.len() > 128
        || file_name.contains(['/', '\\', ':', '\0'])
        || file_name.contains("..")
    {
        return Err(FontError::InvalidFileName);
    }
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| is_supported_font_ext(e))
        .map(str::to_ascii_lowercase)
        .ok_or(FontError::UnsupportedExtension)?;
    if bytes.len() as u64 > MAX_FONT_FILE_BYTES {
        return Err(FontError::FileTooLarge);
    }
    let sha = sha256_hex(bytes);
    if let Some(expected) = expected_sha256 {
        if expected.len() != 64 || !sha.eq_ignore_ascii_case(expected) {
            return Err(FontError::DigestMismatch);
        }
    }
    let family_name = parse_font_family_name(bytes)?;

    let existing = list_imported_fonts(fonts_root);
    if let Some(found) = existing.iter().find(|e| e.sha256 == sha) {
        return Ok(found.clone());
    }
    if existing.len() >= MAX_IMPORTED_FONTS {
        return Err(FontError::LimitReached);
    }

    fs::create_dir_all(fonts_root)?;
    let slug = slugify_family_for_file(&family_name);
    let short_hash = &sha[..8];
    let dest_name = format!("{slug}-{short_hash}.{ext}");
    let dest = fonts_root.join(&dest_name);
    write_atomic(&dest, bytes, false)?;

    Ok(ImportedFontEntry {
        file_name: dest_name,
        family_name,
        sha256: sha,
        size_bytes: bytes.len() as u64,
    })
}

/// 暫存移除字型檔（重命名為 `.<file_name>.removed`，不耗額外記憶體且可於復原視窗內原子還原）。
///
/// # Errors
/// 檔名無效或檔案系統重命名失敗時回傳 [`FontError`]。
pub fn stage_remove_imported_font(fonts_root: &Path, file_name: &str) -> Result<bool, FontError> {
    if !is_safe_font_file_name(file_name) {
        return Err(FontError::InvalidFileName);
    }
    let target = fonts_root.join(file_name);
    if !target.is_file() {
        return Ok(false);
    }
    let staged = staged_removed_font_path(fonts_root, file_name);
    if staged.is_file() {
        let _ = fs::remove_file(&staged);
    }
    fs::rename(&target, &staged)?;
    Ok(true)
}

/// 復原先前以 [`stage_remove_imported_font`] 暫存移除的字型檔。
///
/// # Errors
/// 檔名無效或檔案系統重命名失敗時回傳 [`FontError`]。
pub fn restore_removed_font(fonts_root: &Path, file_name: &str) -> Result<bool, FontError> {
    if !is_safe_font_file_name(file_name) {
        return Err(FontError::InvalidFileName);
    }
    let staged = staged_removed_font_path(fonts_root, file_name);
    if !staged.is_file() {
        return Ok(false);
    }
    let dest = fonts_root.join(file_name);
    fs::rename(&staged, &dest)?;
    Ok(true)
}

/// 清除字型目錄中已超過復原期限（或管理中心關閉後殘留）的 `.removed` 暫存字型檔。
pub fn purge_staged_removed_fonts(fonts_root: &Path) {
    let Ok(read_dir) = fs::read_dir(fonts_root) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') && name.ends_with(".removed") {
            let _ = fs::remove_file(path);
        }
    }
}

fn staged_removed_font_path(fonts_root: &Path, file_name: &str) -> std::path::PathBuf {
    fonts_root.join(format!(".{file_name}.removed"))
}

/// 刪除使用者字型庫中指定的已匯入字型檔（僅允許單一安全檔名，防止路徑穿越）。
///
/// # Errors
/// 檔名無效或刪除失敗時回傳 [`FontError`]。
pub fn remove_imported_font(fonts_root: &Path, file_name: &str) -> Result<bool, FontError> {
    if !is_safe_font_file_name(file_name) {
        return Err(FontError::InvalidFileName);
    }
    let target = fonts_root.join(file_name);
    if !target.is_file() {
        return Ok(false);
    }
    fs::remove_file(target)?;
    Ok(true)
}

fn slugify_family_for_file(family: &str) -> String {
    let mut slug = String::with_capacity(32);
    let mut prev_dash = false;
    for ch in family.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 32 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "custom-font".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 建構最小合法合成 `TrueType` 檔案（含 sfnt 標頭、`name` 表與 UTF-16BE 字族名稱；`file_base_offset` 供 TTC 包裝計算檔案起點偏移）。
    #[allow(clippy::cast_possible_truncation)]
    fn build_synthetic_ttf(
        preferred: Option<&str>,
        legacy: &str,
        file_base_offset: u32,
    ) -> Vec<u8> {
        build_synthetic_font(preferred, None, legacy, file_base_offset, true)
    }

    #[allow(clippy::cast_possible_truncation)]
    fn build_synthetic_font(
        preferred: Option<&str>,
        wws: Option<&str>,
        legacy: &str,
        file_base_offset: u32,
        core_tables: bool,
    ) -> Vec<u8> {
        let mut records: Vec<(u16, Vec<u8>)> = Vec::new();
        let encode_u16be = |s: &str| -> Vec<u8> {
            s.encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<u8>>()
        };
        records.push((1, encode_u16be(legacy)));
        if let Some(pref) = preferred {
            records.push((16, encode_u16be(pref)));
        }
        if let Some(wws) = wws {
            records.push((21, encode_u16be(wws)));
        }

        let rec_count = records.len();
        let string_offset = 6 + rec_count * 12;
        let mut name_table = Vec::new();
        name_table.extend_from_slice(&0u16.to_be_bytes()); // format = 0
        name_table.extend_from_slice(&(rec_count as u16).to_be_bytes());
        name_table.extend_from_slice(&(string_offset as u16).to_be_bytes());

        let mut string_blob = Vec::new();
        for (name_id, encoded) in &records {
            name_table.extend_from_slice(&3u16.to_be_bytes()); // platformID = Windows
            name_table.extend_from_slice(&1u16.to_be_bytes()); // encodingID = Unicode BMP
            name_table.extend_from_slice(&0x0409u16.to_be_bytes()); // en-US
            name_table.extend_from_slice(&name_id.to_be_bytes());
            name_table.extend_from_slice(&(encoded.len() as u16).to_be_bytes());
            name_table.extend_from_slice(&(string_blob.len() as u16).to_be_bytes());
            string_blob.extend_from_slice(encoded);
        }
        name_table.extend_from_slice(&string_blob);

        // 其餘必要表只需出現在表目錄（長度 0），名稱表放在最後
        let core: &[&[u8; 4]] = if core_tables {
            &[
                b"cmap", b"glyf", b"head", b"hhea", b"hmtx", b"loca", b"maxp",
            ]
        } else {
            &[]
        };
        let num_tables = core.len() as u32 + 1;
        let table_offset = file_base_offset + 12u32 + 16u32 * num_tables;
        let mut sfnt = Vec::new();
        sfnt.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]); // TrueType magic
        sfnt.extend_from_slice(&(num_tables as u16).to_be_bytes()); // numTables
        sfnt.extend_from_slice(&16u16.to_be_bytes()); // searchRange
        sfnt.extend_from_slice(&0u16.to_be_bytes()); // entrySelector
        sfnt.extend_from_slice(&0u16.to_be_bytes()); // rangeShift
        for tag in core {
            sfnt.extend_from_slice(*tag);
            sfnt.extend_from_slice(&0u32.to_be_bytes()); // checksum
            sfnt.extend_from_slice(&table_offset.to_be_bytes());
            sfnt.extend_from_slice(&0u32.to_be_bytes()); // length
        }
        // Table record for "name"
        sfnt.extend_from_slice(b"name");
        sfnt.extend_from_slice(&0u32.to_be_bytes()); // checksum
        sfnt.extend_from_slice(&table_offset.to_be_bytes());
        sfnt.extend_from_slice(&(name_table.len() as u32).to_be_bytes());
        sfnt.extend_from_slice(&name_table);
        sfnt
    }

    #[test]
    fn parses_preferred_and_legacy_family_and_ttc_wrapper() {
        let ttf = build_synthetic_ttf(Some("Inter Display"), "Inter", 0);
        assert_eq!(
            parse_font_family_name(&ttf).ok().as_deref(),
            Some("Inter Display")
        );

        let legacy_only = build_synthetic_ttf(None, "LXGW WenKai TC", 0);
        assert_eq!(
            parse_font_family_name(&legacy_only).ok().as_deref(),
            Some("LXGW WenKai TC")
        );

        // 包裝成 TTC 集合（header 16 bytes + 單一 sfnt，依 OpenType 規範 TableRecord.offset 自 TTC 檔案起點計算）
        let ttc_inner = build_synthetic_ttf(None, "LXGW WenKai TC", 16);
        let mut ttc = Vec::new();
        ttc.extend_from_slice(b"ttcf");
        ttc.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        ttc.extend_from_slice(&1u32.to_be_bytes());
        ttc.extend_from_slice(&16u32.to_be_bytes());
        ttc.extend_from_slice(&ttc_inner);
        assert_eq!(
            parse_font_family_name(&ttc).ok().as_deref(),
            Some("LXGW WenKai TC")
        );
    }

    #[test]
    fn wws_family_is_separate_from_the_typographic_family() {
        let semibold = build_synthetic_font(Some("Inter"), None, "Inter SemiBold", 0, true);
        let names = parse_font_names(&semibold).expect("names");
        assert_eq!(names.family, "Inter");
        assert_eq!(names.wws_family, "Inter SemiBold");
        let with21 = build_synthetic_font(Some("Inter"), Some("Inter Tight"), "Inter X", 0, true);
        assert_eq!(
            parse_font_names(&with21).expect("21").wws_family,
            "Inter Tight"
        );
    }

    #[test]
    fn rejects_files_with_only_a_name_table() {
        let fake = build_synthetic_font(Some("Fake"), None, "Fake", 0, false);
        assert!(parse_font_family_name(&fake).is_err());
    }

    #[test]
    fn rejects_corrupt_truncated_and_bidi_font_names() {
        assert!(parse_font_family_name(b"NOT_A_FONT_HEADER").is_err());
        assert!(parse_font_family_name(&[0, 1, 0, 0]).is_err());
        let bidi_ttf = build_synthetic_ttf(None, "Evil\u{202E}Font", 0);
        assert!(parse_font_family_name(&bidi_ttf).is_err());
    }

    #[test]
    fn import_dedupe_list_and_remove_round_trip() {
        let root = std::env::temp_dir().join(format!("deskkit-font-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let src_dir = root.join("src");
        let fonts_root = fonts_dir(&root);
        fs::create_dir_all(&src_dir).expect("create src");

        let ttf = build_synthetic_ttf(Some("Noto Sans TC"), "Noto Sans TC", 0);
        let src_file = src_dir.join("NotoSansTC-Regular.ttf");
        fs::write(&src_file, &ttf).expect("write ttf");

        let first = import_font_file(&src_file, &fonts_root).expect("import font");
        assert_eq!(first.family_name, "Noto Sans TC");
        assert!(first.file_name.starts_with("noto-sans-tc-"));
        assert!(
            Path::new(&first.file_name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ttf"))
        );

        // 重複匯入相同檔案自動去重，不建立第二份
        let second = import_font_file(&src_file, &fonts_root).expect("dedupe import");
        assert_eq!(first.file_name, second.file_name);
        assert_eq!(list_imported_fonts(&fonts_root).len(), 1);

        // 禁止路徑穿越刪除
        assert!(remove_imported_font(&fonts_root, "../evil.ttf").is_err());
        assert!(remove_imported_font(&fonts_root, &first.file_name).expect("remove"));
        assert_eq!(list_imported_fonts(&fonts_root), Vec::new());

        // 暫存移除 → 清單不可見 → 原子復原 → 再次可見 → 暫存移除後清理
        let re = import_font_file(&src_file, &fonts_root).expect("re-import");
        assert!(stage_remove_imported_font(&fonts_root, &re.file_name).expect("stage"));
        assert_eq!(list_imported_fonts(&fonts_root), Vec::new());
        assert!(restore_removed_font(&fonts_root, &re.file_name).expect("restore"));
        assert_eq!(list_imported_fonts(&fonts_root).len(), 1);
        assert!(stage_remove_imported_font(&fonts_root, &re.file_name).expect("stage2"));
        purge_staged_removed_fonts(&fonts_root);
        assert!(!restore_removed_font(&fonts_root, &re.file_name).expect("restore after purge"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn recommended_open_source_urls_are_safe_https() {
        for rec in RECOMMENDED_OPEN_SOURCE_FONTS {
            assert!(
                crate::host_actions::is_safe_external_uri(rec.download_url),
                "recommended font URL must be safe https: {}",
                rec.download_url
            );
            if let Some(dl) = rec.direct_download {
                assert!(
                    crate::host_actions::is_safe_external_uri(dl.url),
                    "direct font download URL must be safe https: {}",
                    dl.url
                );
                assert!(is_safe_font_file_name(dl.file_name));
                assert_eq!(dl.sha256.len(), 64);
                assert!(dl.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
            }
        }
    }

    #[test]
    fn verify_and_import_font_bytes_enforces_sha256_before_disk_write() {
        let root = std::env::temp_dir().join(format!("deskkit_font_c8_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let fonts_root = fonts_dir(&root);

        let bytes = build_synthetic_ttf(None, "JetBrains Mono", 0);
        let good_sha = sha256_hex(&bytes);
        let bad_sha = "0".repeat(64);

        // SHA-256 不符：直接拒絕且絕不寫入任何檔案
        let err = verify_and_import_font_bytes(
            &fonts_root,
            "JetBrainsMono-Regular.ttf",
            &bytes,
            Some(&bad_sha),
        )
        .expect_err("digest mismatch must fail");
        assert!(matches!(err, FontError::DigestMismatch));
        assert_eq!(list_imported_fonts(&fonts_root), Vec::new());

        // SHA-256 吻合：原子匯入成功且可列舉
        let entry = verify_and_import_font_bytes(
            &fonts_root,
            "JetBrainsMono-Regular.ttf",
            &bytes,
            Some(&good_sha),
        )
        .expect("matching digest must succeed");
        assert_eq!(entry.family_name, "JetBrains Mono");
        assert_eq!(entry.sha256, good_sha);
        assert_eq!(list_imported_fonts(&fonts_root).len(), 1);

        let _ = fs::remove_dir_all(&root);
    }
}
