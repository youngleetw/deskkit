//! 啟動器小工具（`com.deskkit.launcher`）的共用規則：設定項目格式、目標驗證、分類與預設名稱。
//!
//! 小工具（WASM）與宿主共用同一份規則：小工具據此決定圖示磚的字符與名稱；
//! 宿主在啟動前以同一份規則再驗證一次，並另外展開環境變數、取得檔案系統上的最終路徑後重新檢查
//! （[`resolve_for_launch`]，僅原生宿主編譯）。
//!
//! **安全模型**：小工具只能請宿主「開啟第 N 個項目」（`deskkit-action://launcher/open?slot=N`），
//! 目標字串一律由宿主從該實例的設定檔讀取，沙盒無法指定任意路徑或網址。
//!
//! **允許清單**（不在清單內的一律拒絕）：
//! - `https://`／`http://` 網址；`mailto:` 收件人（查詢欄位只限 `subject`、`body`、`cc`、`bcc`）
//! - 本機磁碟上的資料夾
//! - App：只限 `.exe` 與捷徑 `.lnk`（捷徑的目標由宿主解析後再套用同一份清單，見 `deskkit-desktop`）
//! - 文件：[`DOCUMENT_EXTENSIONS`] 列出的常見文件、圖片與影音格式
//!
//! 網路位置（`\\server\share`、網路磁碟機）、指令碼、安裝程式與系統設定檔（[`BLOCKED_EXTENSIONS`]）
//! 一律拒絕。路徑中任何一段以句點或空白結尾也拒絕（Windows 會默默去掉它們，`a.bat.` 實際上是
//! `a.bat`）；宿主並以檔案系統回報的最終路徑（展開 8.3 短檔名、符號連結與交接點）重新檢查一次，
//! 開啟的是那個最終路徑。
//!
//! **項目格式**：每個項目一行文字，`名稱 | 目標` 或只寫目標（名稱自動取網站或檔名）。
//! 目標可用 `%USERPROFILE%` 等環境變數開頭，外層的引號（檔案總管「複製路徑」）會自動去除。

#![forbid(unsafe_code)]

use thiserror::Error;

use crate::ui_copy;

/// 啟動器小工具的 ID。
pub const LAUNCHER_WIDGET_ID: &str = "com.deskkit.launcher";
/// 最多可釘選的項目數（`6×4` 的 8 欄 × 4 列）。0.10.0 以前是 16 個：舊版會略過
/// `item_17` 以後的設定，不影響前面的項目。
pub const MAX_LAUNCHER_ITEMS: usize = 32;
/// 目標字串的長度上限（字元）。
pub const MAX_TARGET_CHARS: usize = 2_048;
/// 自訂名稱的長度上限（字元）；更長的部分捨去。
pub const MAX_LABEL_CHARS: usize = 24;
/// 名稱與目標之間的分隔字元（Windows 路徑不可能含有它）。
pub const LABEL_SEPARATOR: char = '|';
/// 開啟第 N 個項目的宿主動作路徑前綴（N 從 1 起算）。
pub const OPEN_ACTION_PREFIX: &str = "launcher/open?slot=";
/// 開啟「新增項目」輸入框的宿主動作路徑。
pub const ADD_ACTION: &str = "launcher/add";
/// 在管理中心開啟這個啟動器的設定（卡片放不下全部項目時的「+N」圖示磚）。
pub const MORE_ACTION: &str = "launcher/more";
/// 替第 N 個項目挑一張海報圖片的宿主動作路徑前綴（只開啟選檔視窗）。
pub const POSTER_ACTION_PREFIX: &str = "launcher/poster?slot=";
/// 重新讀取海報圖片。
pub const RELOAD_POSTERS_ACTION: &str = "launcher/reload-posters";
/// 卡片上「開啟第 N 個項目」圖示磚的動作識別碼前綴（`open:3`）。宿主以它對應
/// 真實圖示與開啟回饋，因此小工具與宿主共用。
pub const OPEN_TILE_PREFIX: &str = "open:";

/// App 的副檔名：只有執行檔與捷徑（捷徑的目標另行檢查）。
pub const APP_EXTENSIONS: &[&str] = &["exe", "lnk"];

/// 可以開啟的文件、圖片與影音（以使用者預設的 App 開啟）。巨集文件（`.docm` 等）、網頁
/// （`.html`、`.svg`）與任何會執行程式碼的格式都不在清單內。
pub const DOCUMENT_EXTENSIONS: &[&str] = &[
    // 文件
    "pdf", "txt", "md", "rtf", "csv", "log", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt",
    "ods", "odp", "epub", // 圖片
    "png", "jpg", "jpeg", "gif", "bmp", "webp", "heic", "heif", "tif", "tiff", "ico",
    // 音訊
    "mp3", "wav", "flac", "m4a", "aac", "ogg", "wma", // 影片
    "mp4", "mov", "m4v", "mkv", "avi", "wmv", "webm", // 壓縮檔（以檔案總管瀏覽）
    "zip",
];

/// 明確拒絕的副檔名：指令碼、安裝程式、系統設定檔與會轉交其他處理程式的格式。不在
/// [`APP_EXTENSIONS`]／[`DOCUMENT_EXTENSIONS`] 的檔案本來就不會開啟；列在這裡是為了在
/// 小工具卡片與輸入框中**立即**說明原因（不必等檔案系統檢查）。
pub const BLOCKED_EXTENSIONS: &[&str] = &[
    "bat",
    "cmd",
    "com",
    "pif",
    "scr",
    "ps1",
    "psm1",
    "psd1",
    "ps1xml",
    "psc1",
    "vbs",
    "vbe",
    "vb",
    "js",
    "jse",
    "wsf",
    "wsh",
    "wsc",
    "sct",
    "hta",
    "reg",
    "msi",
    "msp",
    "mst",
    "inf",
    "url",
    "website",
    "appref-ms",
    "application",
    "appinstaller",
    "appx",
    "appxbundle",
    "msix",
    "msixbundle",
    "msc",
    "cpl",
    "chm",
    "hlp",
    "scf",
    "library-ms",
    "search-ms",
    "searchconnector-ms",
    "settingcontent-ms",
    "jar",
    "gadget",
    "xbap",
    "docm",
    "dotm",
    "xlsm",
    "xltm",
    "xlam",
    "pptm",
    "potm",
    "ppam",
    "iqy",
    "slk",
    "diagcab",
    "theme",
    "themepack",
    "rdp",
    "py",
    "pyw",
    "sh",
];

/// 命令列、終端機與會把參數當成程式碼或要開啟的東西的系統工具（比對主檔名，不分大小寫）。
/// 捷徑指向它們又帶有參數時拒絕：那等於執行一段指令碼。
#[cfg(not(target_arch = "wasm32"))]
const COMMAND_HOSTS: &[&str] = &[
    "cmd",
    "powershell_ise",
    "pwsh-preview",
    "wscript",
    "cscript",
    "mshta",
    "rundll32",
    "regsvr32",
    "msiexec",
    "explorer",
    "conhost",
    "openconsole",
    "wt",
    "windowsterminal",
    "mintty",
    "bash",
    "sh",
    "wsl",
    "runas",
    "psexec",
    "psexec64",
    "forfiles",
    "schtasks",
    "sc",
    "wmic",
    "msbuild",
    "installutil",
    "regasm",
    "regsvcs",
    "cmstp",
    "certutil",
    "bitsadmin",
    "msdt",
    "hh",
    "control",
    "pcalua",
    "mmc",
    "odbcconf",
    "scriptrunner",
    "presentationhost",
    // 系統管理與常被濫用來下載、執行或改設定的內建工具（LOLBAS）
    "reg",
    "regedit",
    "netsh",
    "net",
    "net1",
    "bcdedit",
    "vssadmin",
    "wevtutil",
    "curl",
    "ftp",
    "tftp",
    "winrs",
    "ssh",
    "scp",
    "sftp",
    "tar",
    "expand",
    "extrac32",
    "esentutl",
    "msxsl",
    "ieexec",
    "mavinject",
    "atbroker",
    "infdefaultinstall",
    "xwizard",
    "diskshadow",
    "takeown",
    "icacls",
    "taskkill",
    "at",
];

/// 指令碼直譯器與執行環境：主檔名是它們本身，或後面只接版本號（`python3`、`python3.12`、
/// `node-v20`）時視為命令列宿主。`py` 不會比對到 `pycharm64`（後面接的是字母）。
#[cfg(not(target_arch = "wasm32"))]
const INTERPRETERS: &[&str] = &[
    "python",
    "pythonw",
    "py",
    "pyw",
    "node",
    "java",
    "javaw",
    "ruby",
    "rubyw",
    "perl",
    "php",
    "pwsh",
    "powershell",
    "deno",
    "bun",
    "bunx",
    "dotnet",
    "lua",
];

/// Windows 保留的裝置名稱（不分大小寫，也不論副檔名：`NUL.txt` 仍是 `NUL`）。
const RESERVED_DEVICE_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "conin$", "conout$", "com0", "com1", "com2", "com3", "com4",
    "com5", "com6", "com7", "com8", "com9", "lpt0", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6",
    "lpt7", "lpt8", "lpt9",
];

/// 第 `slot` 個項目（從 1 起算）在設定檔中的鍵名。
#[must_use]
pub fn item_key(slot: usize) -> String {
    format!("item_{slot}")
}

/// 自設定鍵名取出項目序號（`item_3` → `3`）；不是項目鍵或超出範圍時回傳 `None`。
#[must_use]
pub fn slot_of_key(key: &str) -> Option<usize> {
    key.strip_prefix("item_")
        .filter(|digits| !digits.starts_with('0'))
        .and_then(|digits| digits.parse::<usize>().ok())
        .filter(|slot| (1..=MAX_LAUNCHER_ITEMS).contains(slot))
}

/// 開啟第 `slot` 個項目的宿主動作路徑（不含 `deskkit-action://`）。
#[must_use]
pub fn open_action_path(slot: usize) -> String {
    format!("{OPEN_ACTION_PREFIX}{slot}")
}

/// 自宿主動作路徑取出項目序號；格式不符或超出範圍時回傳 `None`。
#[must_use]
pub fn slot_of_open_action(action_path: &str) -> Option<usize> {
    parse_slot(action_path.trim().strip_prefix(OPEN_ACTION_PREFIX)?)
}

/// 自「換海報」的宿主動作取出項目序號。
#[must_use]
pub fn slot_of_poster_action(action_path: &str) -> Option<usize> {
    parse_slot(action_path.trim().strip_prefix(POSTER_ACTION_PREFIX)?)
}

/// 第 `slot` 個項目的圖示磚動作識別碼（`open:3`）。
#[must_use]
pub fn open_tile_action(slot: usize) -> String {
    format!("{OPEN_TILE_PREFIX}{slot}")
}

/// 自圖示磚動作識別碼取出項目序號；格式不符或超出範圍時回傳 `None`。
#[must_use]
pub fn slot_of_open_tile(action_id: &str) -> Option<usize> {
    parse_slot(action_id.strip_prefix(OPEN_TILE_PREFIX)?)
}

fn parse_slot(digits: &str) -> Option<usize> {
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits
        .parse::<usize>()
        .ok()
        .filter(|slot| (1..=MAX_LAUNCHER_ITEMS).contains(slot))
}

/// 目標的種類（決定圖示與開啟方式）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetKind {
    /// `https://` 或 `http://` 網址
    Web,
    /// `mailto:` 收件人
    Mail,
    /// 本機資料夾（以路徑結尾的斜線、沒有副檔名或不認得的副檔名推斷；宿主開啟前以檔案系統確認）
    Folder,
    /// App（`.exe`、`.lnk`）
    App,
    /// 允許清單內的文件（以預設的 App 開啟）
    Document,
}

/// 目標無法接受的原因。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TargetError {
    /// 沒有填目標
    #[error("target is empty")]
    Empty,
    /// 超過 [`MAX_TARGET_CHARS`]
    #[error("target is too long")]
    TooLong,
    /// 含有換行等控制字元
    #[error("target contains control characters")]
    ControlCharacters,
    /// 不支援的協定（例如 `file:`、`ms-settings:`、`javascript:`）
    #[error("unsupported scheme '{0}'")]
    UnsupportedScheme(String),
    /// 網址格式不正確（缺少主機、含空白或帳號密碼）
    #[error("invalid web address")]
    InvalidUrl,
    /// 電子郵件地址格式不正確，或含有不允許的字元或查詢欄位
    #[error("invalid mail address")]
    InvalidMail,
    /// 不是完整路徑（需以磁碟機代號或 `%環境變數%` 開頭）
    #[error("path must be absolute")]
    RelativePath,
    /// 網路路徑（`\\server\share`）：開啟時可能把 Windows 登入憑證送到遠端
    #[error("network paths are not allowed")]
    NetworkPath,
    /// 網路磁碟機（`GetDriveTypeW` 回報 `DRIVE_REMOTE`）
    #[error("network drives are not allowed")]
    RemoteDrive,
    /// 路徑含有 Windows 不允許的字元，或某一段以句點、空白結尾
    #[error("path contains invalid characters")]
    InvalidPathCharacters,
    /// 路徑中有 Windows 保留的裝置名稱（`CON`、`NUL`、`COM1`……）
    #[error("path contains a reserved device name")]
    ReservedName,
    /// 殼層命名空間資料夾（名稱以 `.{CLSID}` 結尾，或 `desktop.ini` 指定了 CLSID）：檔案總管會把它
    /// 交給註冊的元件處理，不是一般資料夾
    #[error("shell namespace folders are not allowed")]
    ShellFolder,
    /// 指令碼、安裝程式或系統設定檔
    #[error("'.{0}' files cannot be launched")]
    BlockedExtension(String),
    /// 不在允許清單內的檔案類型
    #[error("'.{0}' is not an allowed file type")]
    UnsupportedFileType(String),
    /// 捷徑指向不允許的目標（網路位置、指令碼、帶參數的命令列工具、非檔案系統項目）
    #[error("shortcut target is not allowed")]
    ShortcutTarget,
    /// 捷徑指向 Windows 資料夾內的程式又帶參數（系統工具的參數多半就是命令）
    #[error("shortcuts to Windows programs cannot have arguments")]
    SystemProgramArguments,
    /// 位於 DeskKit 自己的資料或套件資料夾
    #[error("target is inside a DeskKit data folder")]
    ProtectedLocation,
    /// 環境變數不存在
    #[error("unknown environment variable '{0}'")]
    UnknownVariable(String),
    /// 檔案或資料夾不存在
    #[error("target does not exist")]
    NotFound,
}

impl TargetError {
    /// 給使用者看的一句話（繁體中文，見 [`ui_copy`]）。
    #[must_use]
    pub const fn message_zh(&self) -> &'static str {
        match self {
            Self::Empty => ui_copy::LAUNCHER_ERR_EMPTY,
            Self::TooLong => ui_copy::LAUNCHER_ERR_TOO_LONG,
            Self::ControlCharacters | Self::InvalidPathCharacters => {
                ui_copy::LAUNCHER_ERR_INVALID_CHARS
            }
            Self::UnsupportedScheme(_) => ui_copy::LAUNCHER_ERR_SCHEME,
            Self::InvalidUrl => ui_copy::LAUNCHER_ERR_URL,
            Self::InvalidMail => ui_copy::LAUNCHER_ERR_MAIL,
            Self::RelativePath => ui_copy::LAUNCHER_ERR_RELATIVE,
            Self::NetworkPath | Self::RemoteDrive => ui_copy::LAUNCHER_ERR_NETWORK,
            Self::BlockedExtension(_) => ui_copy::LAUNCHER_ERR_SCRIPT,
            Self::UnsupportedFileType(_) => ui_copy::LAUNCHER_ERR_FILE_TYPE,
            Self::ShortcutTarget => ui_copy::LAUNCHER_ERR_SHORTCUT,
            Self::SystemProgramArguments => ui_copy::LAUNCHER_ERR_SYSTEM_ARGS,
            Self::ProtectedLocation => ui_copy::LAUNCHER_ERR_PROTECTED,
            Self::UnknownVariable(_) => ui_copy::LAUNCHER_ERR_VARIABLE,
            Self::ReservedName => ui_copy::LAUNCHER_ERR_RESERVED_NAME,
            Self::ShellFolder => ui_copy::LAUNCHER_ERR_SHELL_FOLDER,
            Self::NotFound => ui_copy::LAUNCHER_ERR_NOT_FOUND,
        }
    }
}

/// 一個已通過格式驗證的項目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherEntry {
    /// 顯示名稱（自訂名稱，或自目標推得的預設名稱）
    pub label: String,
    /// 正規化後的目標（去除外層引號與空白；`www.` 開頭的網址補上 `https://`）
    pub target: String,
    /// 目標種類
    pub kind: TargetKind,
}

/// 把一行項目拆成 `(自訂名稱, 目標)`：`名稱 | 目標` 或只有目標。
///
/// 只在第一個 `|` 拆開；`|` 右側空白時視為只有目標。
#[must_use]
pub fn split_entry(raw: &str) -> (Option<&str>, &str) {
    match raw.split_once(LABEL_SEPARATOR) {
        Some((label, target)) if !target.trim().is_empty() => {
            let label = label.trim();
            ((!label.is_empty()).then_some(label), target.trim())
        }
        Some((target, _)) => (None, target.trim()),
        None => (None, raw.trim()),
    }
}

/// 解析一行項目。空白行回傳 `None`（未設定）；填了但不合規則回傳 `Some(Err(..))`。
#[must_use]
pub fn parse_entry(raw: &str) -> Option<Result<LauncherEntry, TargetError>> {
    if raw.trim().is_empty() {
        return None;
    }
    let (label, target) = split_entry(raw);
    Some(normalize_target(target).map(|(target, kind)| {
        let label = label.map_or_else(|| default_label(&target, kind), truncate_label);
        LauncherEntry {
            label,
            target,
            kind,
        }
    }))
}

/// 驗證並正規化目標，回傳 `(正規化目標, 種類)`。不碰檔案系統（小工具與宿主共用）。
///
/// # Errors
/// 目標不屬於允許的網址、郵件或本機路徑時回傳 [`TargetError`]。
pub fn normalize_target(raw: &str) -> Result<(String, TargetKind), TargetError> {
    let target = strip_quotes(raw.trim());
    if target.is_empty() {
        return Err(TargetError::Empty);
    }
    if target.chars().count() > MAX_TARGET_CHARS {
        return Err(TargetError::TooLong);
    }
    if target.chars().any(char::is_control) {
        return Err(TargetError::ControlCharacters);
    }
    if let Some(rest) = strip_prefix_ignore_case(target, "www.") {
        let web = format!("https://www.{rest}");
        validate_web(&web)?;
        return Ok((web, TargetKind::Web));
    }
    if strip_prefix_ignore_case(target, "https://").is_some()
        || strip_prefix_ignore_case(target, "http://").is_some()
    {
        validate_web(target)?;
        return Ok((target.to_string(), TargetKind::Web));
    }
    if let Some(address) = strip_prefix_ignore_case(target, "mailto:") {
        validate_mail(address)?;
        return Ok((format!("mailto:{address}"), TargetKind::Mail));
    }
    let kind = classify_path(target, PathSource::UserInput)?;
    Ok((target.to_string(), kind))
}

/// 去除一層成對的外層引號（檔案總管「複製路徑」會加上 `"`）。
fn strip_quotes(s: &str) -> &str {
    s.strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .map_or(s, str::trim)
}

fn strip_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

/// `https://` / `http://` 網址：主機非空、不含空白、不含帳號密碼（`user@host` 常用於偽裝網域）。
fn validate_web(url: &str) -> Result<(), TargetError> {
    let rest = url.split_once("://").map_or("", |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority
        .rsplit_once(':')
        .filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()))
        .map_or(authority, |(host, _)| host);
    if host.is_empty()
        || authority.contains('@')
        || url.chars().any(char::is_whitespace)
        || host.starts_with('.')
    {
        return Err(TargetError::InvalidUrl);
    }
    Ok(())
}

/// `mailto:` 允許的查詢欄位（其餘如 `attach`、`x-…` 一律拒絕）。
const MAIL_QUERY_KEYS: &[&str] = &["subject", "body", "cc", "bcc"];

/// `mailto:` 之後：收件人（`?` 之前，可用逗號分隔多位）皆為 `名稱@網域`；不含空白、引號、
/// 角括號、反引號與反斜線；查詢欄位只限 [`MAIL_QUERY_KEYS`]。
fn validate_mail(address: &str) -> Result<(), TargetError> {
    if address
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '<' | '>' | '`' | '\\'))
    {
        return Err(TargetError::InvalidMail);
    }
    let (recipients, query) = address.split_once('?').unwrap_or((address, ""));
    let recipients_ok = !recipients.is_empty()
        && recipients.split(',').all(|one| {
            one.split_once('@').is_some_and(|(local, domain)| {
                !local.is_empty()
                    && !domain.contains('@')
                    && domain.contains('.')
                    && !domain.starts_with('.')
                    && !domain.ends_with('.')
            })
        });
    let query_ok = query.is_empty()
        || query.split('&').all(|pair| {
            let key = pair.split_once('=').map_or(pair, |(key, _)| key);
            MAIL_QUERY_KEYS
                .iter()
                .any(|allowed| key.eq_ignore_ascii_case(allowed))
        });
    if recipients_ok && query_ok {
        Ok(())
    } else {
        Err(TargetError::InvalidMail)
    }
}

/// 路徑的來源：決定 `%` 怎麼看待。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PathSource {
    /// 使用者輸入的文字：開頭以外不能有 `%變數%`（只展開開頭一個，中間的看起來像變數卻不會展開）
    UserInput,
    /// 已展開變數，或檔案系統、捷徑回報的路徑：`%` 是名稱的一部分（`100% done`）
    #[cfg_attr(
        target_arch = "wasm32",
        expect(dead_code, reason = "只有宿主端（非 wasm32）會驗證已展開的路徑")
    )]
    Resolved,
}

/// 本機路徑：`C:\…`（或 `C:/…`）或 `%變數%\…`，不接受網路路徑、裝置路徑與相對路徑。
fn classify_path(path: &str, source: PathSource) -> Result<TargetKind, TargetError> {
    if path.starts_with("\\\\") || path.starts_with("//") {
        return Err(TargetError::NetworkPath);
    }
    let rest = if let Some(after_percent) = path.strip_prefix('%') {
        let (name, rest) = after_percent
            .split_once('%')
            .ok_or(TargetError::RelativePath)?;
        if !is_env_var_name(name) || !(rest.is_empty() || rest.starts_with(['\\', '/'])) {
            return Err(TargetError::RelativePath);
        }
        rest
    } else {
        if !is_drive_rooted(path) {
            // `ms-settings:`、`file:`、`javascript:` 等：冒號前像協定名稱就明說不支援
            return Err(match path.split_once(':') {
                Some((scheme, _)) if is_scheme_name(scheme) => {
                    TargetError::UnsupportedScheme(scheme.to_ascii_lowercase())
                }
                _ => TargetError::RelativePath,
            });
        }
        &path[2..]
    };
    if rest
        .chars()
        .any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*' | ':'))
        || (source == PathSource::UserInput && has_inner_variable(rest))
    {
        return Err(TargetError::InvalidPathCharacters);
    }
    check_segments(rest)?;
    kind_of_path(rest)
}

/// 每一段路徑：結尾不是句點或空白（Windows 開啟檔案時會默默去掉它們：`a.bat.`、`a.bat .` 都會
/// 開到 `a.bat`）、不是保留的裝置名稱、不是殼層命名空間資料夾（`名稱.{CLSID}`）。
fn check_segments(rest: &str) -> Result<(), TargetError> {
    for segment in rest.split(['\\', '/']) {
        if segment.ends_with('.') || segment.ends_with(' ') {
            return Err(TargetError::InvalidPathCharacters);
        }
        if is_reserved_device_name(segment) {
            return Err(TargetError::ReservedName);
        }
        if is_clsid_suffixed(segment) {
            return Err(TargetError::ShellFolder);
        }
    }
    Ok(())
}

/// 開頭以外出現 `%名稱%`（看起來像環境變數，但只有開頭的會展開）。單獨的 `%`（`100% done`）不算。
fn has_inner_variable(rest: &str) -> bool {
    let mut parts = rest.split('%');
    let _before_first = parts.next();
    let inner: Vec<&str> = parts.collect();
    // `a%B%c` 拆成 ["a", "B", "c"]：被兩個 `%` 夾住的是 inner 的偶數位置（最後一段之前）
    inner
        .iter()
        .enumerate()
        .any(|(i, name)| i + 1 < inner.len() && is_env_var_name(name))
}

/// Windows 保留的裝置名稱（`CON`、`nul.txt`、`COM1 `……）。
fn is_reserved_device_name(segment: &str) -> bool {
    let base = segment.split('.').next().unwrap_or_default().trim_end();
    RESERVED_DEVICE_NAMES
        .iter()
        .any(|name| base.eq_ignore_ascii_case(name))
}

/// 名稱以 `.{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}` 結尾（殼層命名空間交接點）。
fn is_clsid_suffixed(segment: &str) -> bool {
    segment
        .rsplit_once('.')
        .map(|(_, ext)| ext)
        .and_then(|ext| ext.strip_prefix('{'))
        .and_then(|ext| ext.strip_suffix('}'))
        .is_some_and(is_guid)
}

/// `8-4-4-4-12` 個十六進位數字。
#[must_use]
pub fn is_guid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, len)| g.len() == len && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `X:\` 或 `X:/` 開頭。
fn is_drive_rooted(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

fn is_env_var_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'(' | b')'))
}

fn is_scheme_name(s: &str) -> bool {
    s.len() >= 2
        && s.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

/// 依最後一段路徑判斷種類：結尾斜線、沒有副檔名或不認得的副檔名先視為資料夾（`Project.v2`
/// 也可能是資料夾），宿主開啟前以檔案系統確認；確定是檔案時只接受允許清單內的類型。
fn kind_of_path(rest: &str) -> Result<TargetKind, TargetError> {
    let last = last_segment(rest);
    let Some(ext) = extension(last) else {
        return Ok(TargetKind::Folder);
    };
    let ext = ext.to_ascii_lowercase();
    if BLOCKED_EXTENSIONS.contains(&ext.as_str()) {
        return Err(TargetError::BlockedExtension(ext));
    }
    Ok(if APP_EXTENSIONS.contains(&ext.as_str()) {
        TargetKind::App
    } else if DOCUMENT_EXTENSIONS.contains(&ext.as_str()) {
        TargetKind::Document
    } else {
        TargetKind::Folder
    })
}

fn last_segment(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or_default()
}

/// 副檔名（不含點）；以點開頭的名稱（`.config`）或結尾是點都不算有副檔名。
fn extension(segment: &str) -> Option<&str> {
    segment
        .rsplit_once('.')
        .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty())
        .map(|(_, ext)| ext)
}

/// 自目標推得的預設名稱：網站取主要名稱並首字大寫（`github.com` → `Github`），
/// 郵件取收件人帳號，路徑取最後一段（App 與文件去除副檔名，磁碟機根目錄為 `D:`）。
#[must_use]
pub fn default_label(target: &str, kind: TargetKind) -> String {
    let label = match kind {
        TargetKind::Web => site_name(target),
        TargetKind::Mail => {
            let address = target.get("mailto:".len()..).unwrap_or_default();
            let recipient = address.split('?').next().unwrap_or_default();
            recipient.split('@').next().unwrap_or_default().to_string()
        }
        TargetKind::Folder | TargetKind::App | TargetKind::Document => path_label(target, kind),
    };
    truncate_label(&label)
}

fn site_name(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.split(':').next().unwrap_or_default();
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    let labels: Vec<&str> = host.split('.').filter(|l| !l.is_empty()).collect();
    // 一般網域取倒數第二段；`co.uk`、`com.tw` 這類二級網域再往前一段
    let main = match labels.as_slice() {
        [] => return host,
        [only] => *only,
        [.., second, tld]
            if labels.len() >= 3
                && tld.len() == 2
                && matches!(
                    *second,
                    "co" | "com" | "net" | "org" | "gov" | "edu" | "ac" | "or" | "ne" | "go"
                ) =>
        {
            labels[labels.len() - 3]
        }
        [.., second, _] => *second,
    };
    if main.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        // IP 位址：保留完整主機
        return host;
    }
    capitalize(main)
}

fn path_label(path: &str, kind: TargetKind) -> String {
    let trimmed = path.trim_end_matches(['\\', '/']);
    let last = last_segment(trimmed);
    if last.is_empty() || (last.len() == 2 && last.ends_with(':')) {
        // 磁碟機根目錄：`D:\` → `D:`
        return trimmed.to_ascii_uppercase();
    }
    let name = match (kind, extension(last)) {
        (TargetKind::App | TargetKind::Document, Some(ext)) => &last[..last.len() - ext.len() - 1],
        _ => last,
    };
    name.trim_matches('%').to_string()
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect::<String>()
    })
}

/// 名稱最多 [`MAX_LABEL_CHARS`] 個字元（顯示時另以省略號截斷到卡面寬度）。
#[must_use]
pub fn truncate_label(label: &str) -> String {
    label.trim().chars().take(MAX_LABEL_CHARS).collect()
}

/// 圖示磚上的一個字：名稱中第一個字母、數字或中日韓文字，英文轉大寫；沒有時為 `•`。
#[must_use]
pub fn monogram(label: &str) -> String {
    label
        .chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "•".to_string(), |c| c.to_uppercase().collect())
}

/// 卡片上每個項目的字母圖示：通常是名稱的第一個字（[`monogram`]）；同一張卡片上有兩個以上
/// 項目的第一個字相同時，改用前兩個字（`GitHub`、`Gmail` → `Gi`、`Gm`），一眼就能分辨。
#[must_use]
pub fn monograms(labels: &[&str]) -> Vec<String> {
    let singles: Vec<String> = labels.iter().map(|label| monogram(label)).collect();
    labels
        .iter()
        .zip(&singles)
        .map(|(label, single)| {
            let collides = singles.iter().filter(|other| *other == single).count() > 1;
            if collides {
                two_letter_monogram(label).unwrap_or_else(|| single.clone())
            } else {
                single.clone()
            }
        })
        .collect()
}

/// 名稱中前兩個字母、數字或中日韓文字（第一個英文字母大寫、第二個小寫）；不足兩個時為 `None`。
fn two_letter_monogram(label: &str) -> Option<String> {
    let mut chars = label.chars().filter(|c| c.is_alphanumeric());
    let first = chars.next()?;
    let second = chars.next()?;
    Some(first.to_uppercase().chain(second.to_lowercase()).collect())
}

/// 無效項目的色調（系統灰）。其他項目一律是中性的霜玻璃底（有真實圖示時由宿主畫圖示）。
pub const INVALID_TINT: u32 = 0x008E_8E93;

/// 宿主環境：環境變數與磁碟機類型（測試可注入）。
#[cfg(not(target_arch = "wasm32"))]
pub trait LaunchEnv {
    /// 環境變數的值；不存在時為 `None`。
    fn var(&self, name: &str) -> Option<String>;
    /// `drive`（如 `'Z'`）是網路磁碟機（`GetDriveTypeW` 回報 `DRIVE_REMOTE`）。
    fn is_remote_drive(&self, drive: char) -> bool;
}

/// 只讀取處理程序環境變數、不認得網路磁碟機的環境（測試與 `deskkit-common` 內部使用；
/// 正式宿主使用 `deskkit-desktop` 以 `GetDriveTypeW` 判斷網路磁碟機的版本）。
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessEnv;

#[cfg(not(target_arch = "wasm32"))]
impl LaunchEnv for ProcessEnv {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn is_remote_drive(&self, _drive: char) -> bool {
        false
    }
}

/// 宿主要開啟的東西（[`resolve_with_env`] 的結果）。本機路徑都是檔案系統回報的最終路徑。
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchPlan {
    /// 重新編碼後的 `https://`／`http://` 網址或 `mailto:` 收件人，交給系統預設 App
    Uri(String),
    /// 本機資料夾
    Folder(std::path::PathBuf),
    /// 執行檔（`.exe`）
    App(std::path::PathBuf),
    /// 捷徑（`.lnk`）：宿主解析目標後再檢查一次
    Shortcut(std::path::PathBuf),
    /// 允許清單內的文件
    Document(std::path::PathBuf),
}

#[cfg(not(target_arch = "wasm32"))]
impl LaunchPlan {
    /// 本機項目的最終路徑（網址與郵件為 `None`）。
    #[must_use]
    pub fn local_path(&self) -> Option<&std::path::Path> {
        match self {
            Self::Uri(_) => None,
            Self::Folder(p) | Self::App(p) | Self::Shortcut(p) | Self::Document(p) => Some(p),
        }
    }
}

/// 宿主啟動前的檢查（不含捷徑目標，見 `deskkit-desktop`）：格式規則（同 [`normalize_target`]）、
/// 網址與郵件再經正式解析器重新編碼、環境變數展開後仍是本機磁碟路徑、取得檔案系統上的最終路徑
/// （8.3 短檔名、符號連結、交接點都已解析）後**以同一份規則重新檢查**，且不在網路磁碟機上。
///
/// # Errors
/// 任何一項不符時回傳 [`TargetError`]。
#[cfg(not(target_arch = "wasm32"))]
pub fn resolve_with_env(raw_entry: &str, env: &impl LaunchEnv) -> Result<LaunchPlan, TargetError> {
    let entry = parse_entry(raw_entry).unwrap_or(Err(TargetError::Empty))?;
    match entry.kind {
        TargetKind::Web => {
            let url = url::Url::parse(&entry.target).map_err(|_| TargetError::InvalidUrl)?;
            let web_scheme = matches!(url.scheme(), "https" | "http");
            let has_host = url.host_str().is_some_and(|h| !h.is_empty());
            if !web_scheme || !has_host || !url.username().is_empty() || url.password().is_some() {
                return Err(TargetError::InvalidUrl);
            }
            Ok(LaunchPlan::Uri(url.to_string()))
        }
        TargetKind::Mail => reencode_mail(&entry.target).map(LaunchPlan::Uri),
        TargetKind::Folder | TargetKind::App | TargetKind::Document => {
            let expanded = expand_leading_env(&entry.target, env)?;
            check_local_path(&expanded, env)
        }
    }
}

/// `mailto:` 經 `url` 解析器重新編碼（輸出的是解析器產生的字串，不是使用者原本的文字），
/// 並再檢查一次收件人與查詢欄位。
#[cfg(not(target_arch = "wasm32"))]
fn reencode_mail(target: &str) -> Result<String, TargetError> {
    let url = url::Url::parse(target).map_err(|_| TargetError::InvalidMail)?;
    if url.scheme() != "mailto" || url.fragment().is_some() {
        return Err(TargetError::InvalidMail);
    }
    let keys_ok = url.query_pairs().all(|(key, _)| {
        MAIL_QUERY_KEYS
            .iter()
            .any(|allowed| key.eq_ignore_ascii_case(allowed))
    });
    let encoded = url.to_string();
    let address = encoded.get("mailto:".len()..).unwrap_or_default();
    if !keys_ok || validate_mail(address).is_err() {
        return Err(TargetError::InvalidMail);
    }
    Ok(encoded)
}

/// 檢查一個（已展開環境變數的）本機路徑並取得它在檔案系統上的最終路徑：格式規則、網路磁碟機、
/// 最終路徑（`GetFinalPathNameByHandleW`）不是網路位置且再次通過同一份規則，最後依實際是資料夾
/// 或檔案決定開啟方式（檔案只接受 [`APP_EXTENSIONS`] 與 [`DOCUMENT_EXTENSIONS`]）。
///
/// 捷徑的目標也以它檢查（見 `deskkit-desktop`）。
///
/// # Errors
/// 任何一項不符時回傳 [`TargetError`]。
#[cfg(not(target_arch = "wasm32"))]
pub fn check_local_path(path: &str, env: &impl LaunchEnv) -> Result<LaunchPlan, TargetError> {
    if path.starts_with('%') {
        return Err(TargetError::RelativePath);
    }
    classify_path(path, PathSource::Resolved)?;
    check_drive(path, env)?;
    let canonical = std::fs::canonicalize(path).map_err(|_| TargetError::NotFound)?;
    let final_path = strip_verbatim(&canonical)?;
    // 最終路徑再走一次同樣的規則：短檔名、交接點或符號連結可能指向指令碼或網路位置
    classify_path(&final_path, PathSource::Resolved)?;
    check_drive(&final_path, env)?;
    let path_buf = std::path::PathBuf::from(&final_path);
    let meta = std::fs::metadata(&path_buf).map_err(|_| TargetError::NotFound)?;
    if meta.is_dir() {
        return Ok(LaunchPlan::Folder(path_buf));
    }
    if !meta.is_file() {
        return Err(TargetError::NotFound);
    }
    let ext = extension(last_segment(&final_path))
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "exe" => Ok(LaunchPlan::App(path_buf)),
        "lnk" => Ok(LaunchPlan::Shortcut(path_buf)),
        doc if DOCUMENT_EXTENSIONS.contains(&doc) => Ok(LaunchPlan::Document(path_buf)),
        _ => Err(TargetError::UnsupportedFileType(ext)),
    }
}

/// 磁碟機代號是網路磁碟機時拒絕。
#[cfg(not(target_arch = "wasm32"))]
fn check_drive(path: &str, env: &impl LaunchEnv) -> Result<(), TargetError> {
    let drive = path.chars().next().filter(char::is_ascii_alphabetic);
    if drive.is_some_and(|d| env.is_remote_drive(d.to_ascii_uppercase())) {
        return Err(TargetError::RemoteDrive);
    }
    Ok(())
}

/// 去掉 `std::fs::canonicalize` 的 `\\?\` 前綴；最終路徑是 `\\?\UNC\…` 或其他裝置路徑時拒絕。
#[cfg(not(target_arch = "wasm32"))]
fn strip_verbatim(path: &std::path::Path) -> Result<String, TargetError> {
    let text = path.to_str().ok_or(TargetError::InvalidPathCharacters)?;
    if strip_prefix_ignore_case(text, r"\\?\UNC\").is_some() {
        return Err(TargetError::NetworkPath);
    }
    let local = text.strip_prefix(r"\\?\").unwrap_or(text);
    if !is_drive_rooted(local) {
        return Err(TargetError::NetworkPath);
    }
    Ok(local.to_string())
}

/// 展開開頭的 `%變數%`（只展開開頭一個，與 [`classify_path`] 接受的格式一致）。
#[cfg(not(target_arch = "wasm32"))]
fn expand_leading_env(path: &str, env: &impl LaunchEnv) -> Result<String, TargetError> {
    let Some(after_percent) = path.strip_prefix('%') else {
        return Ok(path.to_string());
    };
    let (name, rest) = after_percent
        .split_once('%')
        .ok_or(TargetError::RelativePath)?;
    let value = env
        .var(name)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| TargetError::UnknownVariable(name.to_string()))?;
    Ok(format!("{}{rest}", value.trim_end_matches(['\\', '/'])))
}

/// 執行檔是命令列、終端機或指令碼宿主（見 [`COMMAND_HOSTS`] 與 [`INTERPRETERS`]）。
#[cfg(not(target_arch = "wasm32"))]
#[must_use]
pub fn is_command_host(exe: &std::path::Path) -> bool {
    exe.file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(is_command_host_stem)
}

/// [`is_command_host`] 的主檔名比對。
#[cfg(not(target_arch = "wasm32"))]
fn is_command_host_stem(stem: &str) -> bool {
    let stem = stem.to_ascii_lowercase();
    COMMAND_HOSTS.contains(&stem.as_str())
        || INTERPRETERS.iter().any(|name| {
            stem.strip_prefix(name).is_some_and(|version| {
                version
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_' | b'v'))
            })
        })
}

/// `path` 位於 `root` 之內（含 `root` 本身；逐段比較、不分大小寫）。兩者都應是最終路徑。
#[cfg(not(target_arch = "wasm32"))]
#[must_use]
pub fn path_is_within(path: &std::path::Path, root: &std::path::Path) -> bool {
    let lower = |p: &std::path::Path| -> Vec<String> {
        p.components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .filter(|c| c != "\\")
            .collect()
    };
    let (path, root) = (lower(path), lower(root));
    !root.is_empty() && path.len() >= root.len() && path[..root.len()] == root[..]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(raw: &str) -> Result<TargetKind, TargetError> {
        normalize_target(raw).map(|(_, kind)| kind)
    }

    #[test]
    fn web_and_mail_targets_are_validated() {
        assert_eq!(kind("https://github.com"), Ok(TargetKind::Web));
        assert_eq!(kind("HTTP://example.com:8080/a?b#c"), Ok(TargetKind::Web));
        assert_eq!(
            normalize_target("www.apple.com/tw"),
            Ok(("https://www.apple.com/tw".to_string(), TargetKind::Web))
        );
        assert_eq!(kind("mailto:hi@example.com"), Ok(TargetKind::Mail));
        assert_eq!(
            kind("MAILTO:hi@example.com?subject=Hello&body=Hi%20there&cc=a@b.co"),
            Ok(TargetKind::Mail)
        );
        assert_eq!(kind("mailto:a@b.co,c@d.org"), Ok(TargetKind::Mail));
        for bad in [
            "https://",
            "https:///path",
            "https://user:pw@example.com",
            "https://example.com@evil.net/",
            "https://exa mple.com",
            "https://.example.com",
        ] {
            assert_eq!(kind(bad), Err(TargetError::InvalidUrl), "{bad}");
        }
        for bad in [
            "mailto:",
            "mailto:nobody",
            "mailto:a@b",
            "mailto:a b@c.com",
            "mailto:\"a\"@b.com",
            "mailto:a@b.com?attach=C:\\secret.txt",
            "mailto:a@b.com?subject=x&X-Mailer=y",
            "mailto:<a@b.com>",
            "mailto:a@b.com?body=`calc`",
            "mailto:a@b.com\\x",
            "mailto:a@@b.com",
        ] {
            assert_eq!(kind(bad), Err(TargetError::InvalidMail), "{bad}");
        }
        for (bad, scheme) in [
            ("javascript:alert(1)", "javascript"),
            ("file:///C:/Windows", "file"),
            ("ms-settings:display", "ms-settings"),
            ("search-ms:query=x", "search-ms"),
            ("FTP://example.com", "ftp"),
        ] {
            assert_eq!(
                kind(bad),
                Err(TargetError::UnsupportedScheme(scheme.to_string())),
                "{bad}"
            );
        }
        assert_eq!(
            kind("https://a.com/\nnext"),
            Err(TargetError::ControlCharacters)
        );
        let huge = format!("https://example.com/{}", "a".repeat(MAX_TARGET_CHARS));
        assert_eq!(kind(&huge), Err(TargetError::TooLong));
    }

    #[test]
    fn local_paths_are_classified_and_unsafe_ones_rejected() {
        assert_eq!(kind(r"C:\Users\me\Downloads"), Ok(TargetKind::Folder));
        assert_eq!(kind(r"D:\"), Ok(TargetKind::Folder));
        assert_eq!(kind(r"C:\Projects\deskkit\"), Ok(TargetKind::Folder));
        assert_eq!(kind("C:/Tools/app.EXE"), Ok(TargetKind::App));
        assert_eq!(kind(r"%USERPROFILE%\Desktop\Code.lnk"), Ok(TargetKind::App));
        assert_eq!(kind(r"%ProgramFiles(x86)%\App\a.exe"), Ok(TargetKind::App));
        assert_eq!(kind("%USERPROFILE%"), Ok(TargetKind::Folder));
        assert_eq!(kind(r"C:\Docs\報告.pdf"), Ok(TargetKind::Document));
        assert_eq!(kind(r"C:\Media\clip.MP4"), Ok(TargetKind::Document));
        assert_eq!(kind(r"C:\Users\me\.config"), Ok(TargetKind::Folder));
        // 不認得的副檔名先視為資料夾（`Project.v2`）：宿主開啟前確認，是檔案就拒絕
        assert_eq!(kind(r"C:\Work\Project.v2"), Ok(TargetKind::Folder));
        // 檔案總管「複製路徑」帶引號
        assert_eq!(
            normalize_target("\"C:\\Program Files\\App\\app.exe\""),
            Ok((
                "C:\\Program Files\\App\\app.exe".to_string(),
                TargetKind::App
            ))
        );
        assert_eq!(kind(r"\\server\share\a.exe"), Err(TargetError::NetworkPath));
        assert_eq!(kind(r"\\?\C:\Windows"), Err(TargetError::NetworkPath));
        assert_eq!(kind("//server/share"), Err(TargetError::NetworkPath));
        for relative in [
            r"Windows\notepad.exe",
            "notepad.exe",
            "C:",
            r"C:relative",
            "%%",
        ] {
            assert_eq!(kind(relative), Err(TargetError::RelativePath), "{relative}");
        }
        assert_eq!(
            kind(r"%USERPROFILE%Desktop"),
            Err(TargetError::RelativePath)
        );
        for bad in [
            r"C:\a\b?.exe",
            r"C:\a\file.txt:stream",
            r"C:\a\%TEMP%\x.exe",
            // 結尾的句點與空白會被 Windows 默默去掉：`a.bat.` 實際開到 `a.bat`
            r"C:\x\a.bat.",
            r"C:\x\a.bat..",
            r"C:\x\a.bat .",
            r"C:\x\a.cmd . .",
            r"C:\x\evil.cmd.",
            r"C:\dir.\a.exe",
            r"C:\dir \a.exe",
            r"C:\x\..\Windows\System32\cmd.exe",
            r"%USERPROFILE%\a.ps1 ",
        ] {
            let result = kind(bad);
            assert!(
                matches!(
                    result,
                    Err(TargetError::InvalidPathCharacters | TargetError::BlockedExtension(_))
                ),
                "{bad}: {result:?}"
            );
        }
        for blocked in [
            "run.bat",
            "x.CMD",
            "s.ps1",
            "a.vbs",
            "setup.msi",
            "k.reg",
            "site.url",
            "app.appref-ms",
            "console.msc",
            "panel.cpl",
            "help.chm",
            "shell.scf",
            "lib.library-ms",
            "find.search-ms",
            "s.settingcontent-ms",
            "click.application",
            "pkg.appinstaller",
            "pkg.msix",
            "tool.jar",
            "macro.docm",
        ] {
            assert!(
                matches!(
                    kind(&format!(r"C:\Temp\{blocked}")),
                    Err(TargetError::BlockedExtension(_))
                ),
                "{blocked}"
            );
        }
    }

    #[test]
    fn device_names_and_shell_folders_are_rejected() {
        for device in [
            r"C:\x\CON",
            r"C:\NUL.txt",
            r"C:\a\com1.pdf",
            r"C:\a\Lpt9\b",
            r"%TEMP%\aux",
            r"C:\a\CONOUT$",
            r"D:\nul .txt",
        ] {
            assert_eq!(kind(device), Err(TargetError::ReservedName), "{device}");
        }
        // 只是開頭相同的名稱不算
        assert_eq!(kind(r"C:\x\console"), Ok(TargetKind::Folder));
        assert_eq!(kind(r"C:\x\com10.pdf"), Ok(TargetKind::Document));
        for shell in [
            r"C:\x\Tools.{21EC2020-3AEA-1069-A2DD-08002B30309D}",
            r"C:\x\a.{645ff040-5081-101b-9f08-00aa002f954e}\b.exe",
        ] {
            assert_eq!(kind(shell), Err(TargetError::ShellFolder), "{shell}");
        }
        assert_eq!(kind(r"C:\x\a.{not-a-guid}"), Ok(TargetKind::Folder));
        assert!(is_guid("21EC2020-3AEA-1069-A2DD-08002B30309D"));
        assert!(!is_guid("21EC2020-3AEA-1069-A2DD-08002B30309"));
    }

    #[test]
    fn percent_signs_are_literal_except_variable_lookalikes() {
        // 單獨的 `%` 是名稱的一部分
        assert_eq!(kind(r"C:\Work\100% done"), Ok(TargetKind::Folder));
        assert_eq!(kind(r"C:\Work\50% off 20% more"), Ok(TargetKind::Folder));
        // 開頭以外的 `%變數%` 不會展開：拒絕
        assert_eq!(
            kind(r"C:\a\%TEMP%\x.exe"),
            Err(TargetError::InvalidPathCharacters)
        );
        assert_eq!(
            kind(r"%USERPROFILE%\%APPDATA%"),
            Err(TargetError::InvalidPathCharacters)
        );
        // 已解析的路徑（檔案系統回報）中的 `%` 一律是字面
        assert_eq!(
            classify_path(r"C:\a\%TEMP%\x.exe", PathSource::Resolved),
            Ok(TargetKind::App)
        );
    }

    #[test]
    fn interpreters_match_with_version_suffixes() {
        for host in [
            "python3",
            "python3.12",
            "PYTHONW",
            "py",
            "node",
            "node-v20",
            "deno",
            "bun",
            "dotnet",
            "pwsh",
            "pwsh-preview",
            "runas",
            "sh",
            "mintty",
            "WindowsTerminal",
            "OpenConsole",
            "psexec64",
            "cmd",
        ] {
            assert!(is_command_host_stem(host), "{host}");
        }
        for app in [
            "pycharm64",
            "Code",
            "notepad",
            "nodepad",
            "shell",
            "chrome",
            "bunny",
        ] {
            assert!(!is_command_host_stem(app), "{app}");
        }
    }

    #[test]
    fn allowlists_do_not_overlap_the_blocklist() {
        for ext in APP_EXTENSIONS.iter().chain(DOCUMENT_EXTENSIONS) {
            assert!(!BLOCKED_EXTENSIONS.contains(ext), "{ext}");
            assert_eq!(ext.to_ascii_lowercase(), *ext);
        }
        assert!(!DOCUMENT_EXTENSIONS.contains(&"html"));
        assert!(!DOCUMENT_EXTENSIONS.contains(&"svg"));
    }

    #[test]
    fn entries_split_label_and_target() {
        assert_eq!(
            split_entry("GitHub | https://github.com"),
            (Some("GitHub"), "https://github.com")
        );
        assert_eq!(
            split_entry("https://github.com"),
            (None, "https://github.com")
        );
        assert_eq!(
            split_entry(" | https://github.com"),
            (None, "https://github.com")
        );
        assert_eq!(split_entry(r"C:\Tools |"), (None, r"C:\Tools"));
        assert_eq!(parse_entry("   "), None);
        let entry = parse_entry("工作資料夾 | D:\\Work").and_then(Result::ok);
        assert_eq!(
            entry,
            Some(LauncherEntry {
                label: "工作資料夾".to_string(),
                target: r"D:\Work".to_string(),
                kind: TargetKind::Folder,
            })
        );
        assert_eq!(
            parse_entry("壞 | notepad.exe"),
            Some(Err(TargetError::RelativePath))
        );
        let long = parse_entry(&format!("{} | https://a.com", "長".repeat(40)))
            .and_then(Result::ok)
            .map(|e| e.label.chars().count());
        assert_eq!(long, Some(MAX_LABEL_CHARS));
    }

    #[test]
    fn default_labels_are_short_and_readable() {
        let label = |raw: &str| parse_entry(raw).and_then(Result::ok).map(|e| e.label);
        assert_eq!(
            label("https://github.com/org/repo").as_deref(),
            Some("Github")
        );
        assert_eq!(label("https://www.bbc.co.uk/news").as_deref(), Some("Bbc"));
        assert_eq!(
            label("https://24h.pchome.com.tw").as_deref(),
            Some("Pchome")
        );
        assert_eq!(
            label("https://localhost:3000").as_deref(),
            Some("Localhost")
        );
        assert_eq!(label("http://192.168.1.1/").as_deref(), Some("192.168.1.1"));
        assert_eq!(label("mailto:team@example.com").as_deref(), Some("team"));
        assert_eq!(
            label(r"C:\Users\me\Downloads\").as_deref(),
            Some("Downloads")
        );
        assert_eq!(label(r"C:\Tools\Code.exe").as_deref(), Some("Code"));
        assert_eq!(label(r"d:\").as_deref(), Some("D:"));
        assert_eq!(label("%USERPROFILE%").as_deref(), Some("USERPROFILE"));
        assert_eq!(monogram("github"), "G");
        assert_eq!(monogram("  (工作) 資料夾"), "工");
        assert_eq!(monogram("…"), "•");
    }

    #[test]
    fn colliding_monograms_use_two_letters() {
        assert_eq!(
            monograms(&["GitHub", "Gmail", "Notion", "G"]),
            vec!["Gi", "Gm", "N", "G"]
        );
        assert_eq!(monograms(&["工作", "工具"]), vec!["工作", "工具"]);
        assert_eq!(monograms(&["Apple", "Bing"]), vec!["A", "B"]);
        assert_eq!(monograms(&[]), Vec::<String>::new());
    }

    #[test]
    fn slots_and_action_paths_round_trip() {
        assert_eq!(item_key(3), "item_3");
        assert_eq!(slot_of_key("item_3"), Some(3));
        assert_eq!(slot_of_key("item_16"), Some(16));
        assert_eq!(slot_of_key("item_32"), Some(32));
        for bad in ["item_0", "item_33", "item_03", "item_", "items_1", "item_x"] {
            assert_eq!(slot_of_key(bad), None, "{bad}");
        }
        assert_eq!(open_action_path(5), "launcher/open?slot=5");
        assert_eq!(slot_of_open_action("launcher/open?slot=5"), Some(5));
        for bad in [
            "launcher/open?slot=0",
            "launcher/open?slot=33",
            "launcher/open?slot=+1",
            "launcher/open?slot=1&x=C:\\a.exe",
            "launcher/open?slot=",
            "launcher/add",
        ] {
            assert_eq!(slot_of_open_action(bad), None, "{bad}");
        }
        assert_eq!(open_tile_action(7), "open:7");
        assert_eq!(slot_of_open_tile("open:7"), Some(7));
        for bad in ["open:", "open:0", "open:33", "open:1x", "add", "more"] {
            assert_eq!(slot_of_open_tile(bad), None, "{bad}");
        }
    }

    /// 測試用環境：`DK_ROOT` 等變數由 `vars` 提供，`remote` 內的磁碟機代號視為網路磁碟機。
    struct TestEnv {
        vars: Vec<(&'static str, String)>,
        remote: Vec<char>,
    }

    impl LaunchEnv for TestEnv {
        fn var(&self, name: &str) -> Option<String> {
            self.vars
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.clone())
        }

        fn is_remote_drive(&self, drive: char) -> bool {
            self.remote.contains(&drive)
        }
    }

    /// 測試用的暫存資料夾（結束時刪除），內含資料夾、執行檔、文件、指令碼與不在清單內的檔案。
    struct Fixture {
        root: std::path::PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("deskkit-launcher-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            assert!(std::fs::create_dir_all(root.join("Folder")).is_ok());
            for file in [
                "tool.exe",
                "notes.pdf",
                "evil.cmd",
                "a.bat",
                "data.xyz",
                "noext",
                "launcher-document-long-name.pdf",
                "launcher-script-long-name.cmd",
            ] {
                assert!(std::fs::write(root.join(file), b"x").is_ok());
            }
            Self { root }
        }

        fn env(&self) -> TestEnv {
            TestEnv {
                vars: vec![
                    ("DK_ROOT", self.root.display().to_string()),
                    (
                        "DK_SCRIPT",
                        self.root.join("evil.cmd").display().to_string(),
                    ),
                    (
                        "DK_DOTTED",
                        format!("{}.", self.root.join("evil.cmd").display()),
                    ),
                    ("HOMESHARE", r"\\attacker\share".to_string()),
                ],
                remote: Vec::new(),
            }
        }

        fn final_path(&self, name: &str) -> std::path::PathBuf {
            let canonical = std::fs::canonicalize(self.root.join(name)).unwrap_or_default();
            std::path::PathBuf::from(strip_verbatim(&canonical).unwrap_or_default())
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn host_resolution_uses_the_final_path_and_the_allowlist() {
        let fx = Fixture::new("resolve");
        let env = fx.env();
        assert_eq!(
            resolve_with_env(r"%DK_ROOT%\Folder", &env),
            Ok(LaunchPlan::Folder(fx.final_path("Folder")))
        );
        assert_eq!(
            resolve_with_env(r"Tool | %DK_ROOT%\tool.exe", &env),
            Ok(LaunchPlan::App(fx.final_path("tool.exe")))
        );
        assert_eq!(
            resolve_with_env(r"%DK_ROOT%\notes.pdf", &env),
            Ok(LaunchPlan::Document(fx.final_path("notes.pdf")))
        );
        assert_eq!(
            resolve_with_env(r"%DK_ROOT%\missing.exe", &env),
            Err(TargetError::NotFound)
        );
        assert_eq!(
            resolve_with_env(r"%NOPE%\a.exe", &env),
            Err(TargetError::UnknownVariable("NOPE".to_string()))
        );
        // 不認得的副檔名與沒有副檔名的檔案：確定是檔案後拒絕
        assert_eq!(
            resolve_with_env(r"%DK_ROOT%\data.xyz", &env),
            Err(TargetError::UnsupportedFileType("xyz".to_string()))
        );
        assert_eq!(
            resolve_with_env(r"%DK_ROOT%\noext", &env),
            Err(TargetError::UnsupportedFileType(String::new()))
        );
        // 變數展開成網路路徑、指令碼或結尾帶句點的指令碼：拒絕
        assert_eq!(
            resolve_with_env(r"%HOMESHARE%\a.exe", &env),
            Err(TargetError::NetworkPath)
        );
        assert_eq!(
            resolve_with_env("%DK_SCRIPT%", &env),
            Err(TargetError::BlockedExtension("cmd".to_string()))
        );
        assert_eq!(
            resolve_with_env("%DK_DOTTED%", &env),
            Err(TargetError::InvalidPathCharacters)
        );
        // 結尾句點／空白：即使檔案真的存在（Windows 會開到 `a.bat`）也拒絕
        for trick in [
            r"%DK_ROOT%\a.bat.",
            r"%DK_ROOT%\a.bat..",
            r"%DK_ROOT%\a.bat .",
            r"%DK_ROOT%\evil.cmd . .",
            r"%DK_ROOT%\Folder.\..\a.bat",
        ] {
            assert_eq!(
                resolve_with_env(trick, &env),
                Err(TargetError::InvalidPathCharacters),
                "{trick}"
            );
        }
        // 網路磁碟機
        let drive = fx.root.display().to_string().chars().next().unwrap_or('C');
        let remote_env = TestEnv {
            remote: vec![drive.to_ascii_uppercase()],
            ..fx.env()
        };
        assert_eq!(
            resolve_with_env(r"%DK_ROOT%\tool.exe", &remote_env),
            Err(TargetError::RemoteDrive)
        );
        // 網址與郵件經正式解析器重新編碼
        assert_eq!(
            resolve_with_env("https://Example.COM/a/../b", &env),
            Ok(LaunchPlan::Uri("https://example.com/b".to_string()))
        );
        assert_eq!(
            resolve_with_env("mailto:team@example.com?subject=Hi%20all", &env),
            Ok(LaunchPlan::Uri(
                "mailto:team@example.com?subject=Hi%20all".to_string()
            ))
        );
        assert_eq!(resolve_with_env("", &env), Err(TargetError::Empty));
    }

    /// 8.3 短檔名：以最終路徑（長檔名）檢查並開啟。磁碟區關閉短檔名時略過。
    #[test]
    fn short_names_resolve_to_the_long_final_path() {
        let fx = Fixture::new("short");
        let env = fx.env();
        let Some(short_doc) = short_name(&fx.root.join("launcher-document-long-name.pdf")) else {
            return;
        };
        assert_eq!(
            resolve_with_env(&short_doc, &env),
            Ok(LaunchPlan::Document(
                fx.final_path("launcher-document-long-name.pdf")
            ))
        );
        if let Some(short_script) = short_name(&fx.root.join("launcher-script-long-name.cmd")) {
            assert!(matches!(
                resolve_with_env(&short_script, &env),
                Err(TargetError::BlockedExtension(_))
            ));
        }
    }

    /// 以 `cmd` 的 `%~s` 取得 8.3 短檔名；沒有短檔名（或與長檔名相同）時為 `None`。
    fn short_name(path: &std::path::Path) -> Option<String> {
        use std::os::windows::process::CommandExt;
        let output = std::process::Command::new("cmd")
            .raw_arg(format!(
                "/d /c for %I in (\"{}\") do @echo %~sI",
                path.display()
            ))
            .output()
            .ok()?;
        let short = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let long = path.display().to_string();
        (!short.is_empty() && !short.eq_ignore_ascii_case(&long) && short.contains('~'))
            .then_some(short)
    }

    #[test]
    fn command_hosts_and_protected_roots_are_recognized() {
        use std::path::Path;
        assert!(is_command_host(Path::new(r"C:\Windows\System32\cmd.exe")));
        assert!(is_command_host(Path::new(
            r"C:\Windows\System32\WindowsPowerShell\v1.0\PowerShell.EXE"
        )));
        assert!(is_command_host(Path::new(r"C:\Windows\explorer.exe")));
        assert!(!is_command_host(Path::new(
            r"C:\Program Files\Google\Chrome\Application\chrome.exe"
        )));
        let root = Path::new(r"C:\Users\me\AppData\Local\DeskKit");
        assert!(path_is_within(
            Path::new(r"c:\users\ME\appdata\local\deskkit\configs\a.txt"),
            root
        ));
        assert!(path_is_within(root, root));
        assert!(!path_is_within(
            Path::new(r"C:\Users\me\AppData\Local\DeskKitOther\a.txt"),
            root
        ));
        assert!(!path_is_within(Path::new(r"C:\Users"), root));
    }
}
