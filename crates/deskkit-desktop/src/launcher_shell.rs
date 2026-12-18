//! 啟動器（`com.deskkit.launcher`）的 Windows 端：網路磁碟機判斷、捷徑（`.lnk`）目標解析、
//! 文件的第二道關卡（`AssocIsDangerous`）、受保護的 DeskKit 資料夾、實際開啟，以及以
//! `IShellItemImageFactory` 取得項目的系統圖示。
//!
//! 格式、允許清單與最終路徑檢查都在 `deskkit_common::launcher`；這裡只補上需要 Win32 的部分：
//!
//! - **捷徑**：以 `IShellLinkW` 讀出目標、參數與工作目錄，目標以同一份規則（最終路徑、允許清單、
//!   網路位置）檢查；目標是命令列或指令碼宿主（`cmd`、`powershell`、`mshta`、`rundll32`……）
//!   又帶參數時拒絕；捷徑指向另一個捷徑或非檔案系統項目（例如 Store App）時拒絕。
//!   開啟時直接啟動**檢查過的目標**與參數，不再交給捷徑本身（避免檢查後捷徑被改寫）。
//! - **文件**：副檔名另經 `AssocIsDangerous` 檢查（系統認定的危險類型一律拒絕）。
//!   目標位於 Windows 資料夾（`%WINDIR%`）內時不接受任何參數（系統工具的參數多半就是命令）。
//! - **文件**：副檔名另經 `AssocIsDangerous` 檢查（系統認定的危險類型一律拒絕）。
//! - **資料夾**：名稱以 `.{CLSID}` 結尾的已在共用規則拒絕；這裡再拒絕 `desktop.ini` 指定了
//!   `CLSID`／`CLSID2`／`UICLSID` 的資料夾（檔案總管會把它交給註冊的元件，而不是當成一般資料夾）。
//! - **受保護位置**：DeskKit 自己的資料與套件資料夾（含設定、權杖與套件）內的項目一律拒絕。
//!
//! 開啟時使用 `ShellExecuteExW`（`SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI`，在 STA 中呼叫）：
//! 背景執行緒會等到非同步啟用的處理程式（相片、媒體播放器、`mailto:` 的郵件 App）真正接手才返回，
//! 失敗時不跳出系統錯誤對話框，而是回報給呼叫端改以桌面提示說明。資料夾以 `%WINDIR%\explorer.exe`
//! 開啟，執行檔與文件以其路徑開啟，工作目錄設為所在資料夾。沒有任何一步經過命令列直譯器：路徑與
//! 參數各自以獨立的字串交給 `ShellExecuteExW`，不拼接命令列；唯一的參數來源是使用者自己的捷徑，
//! 且目標是命令列或指令碼宿主、或位於 Windows 資料夾時一律拒絕。
//!
//! **圖示**只取自檢查過的執行檔或文件本身（捷徑取它的目標），資料夾一律用系統的一般資料夾圖示：
//! 不讀捷徑的 `IconLocation`，也不理會 `desktop.ini` 的 `IconResource`，所以釘選的項目無法讓宿主
//! 去連線遠端位置取圖示（那會送出 Windows 登入憑證）。

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use deskkit_common::launcher::{
    LaunchEnv, LaunchPlan, TargetError, check_local_path, is_command_host, path_is_within,
    resolve_with_env,
};
use windows::Win32::Foundation::{LPARAM, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, HGDIOBJ, ReleaseDC,
};
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ,
};
use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::WindowsProgramming::DRIVE_REMOTE;
use windows::Win32::UI::Shell::{
    AssocIsDangerous, IShellItemImageFactory, IShellLinkW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC,
    SHCreateItemFromParsingName, SHDefExtractIconW, SHGSI_ICONLOCATION, SHGetStockIconInfo,
    SHSTOCKICONINFO, SIID_FOLDER, SIIGBF_ICONONLY, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, HICON, ICONINFO, PostThreadMessageW, SW_SHOWNORMAL, WM_APP,
};
use windows::core::{HSTRING, Interface, PCWSTR, w};

/// `SHELLEXECUTEINFOW`（`shellapi.h`）。windows crate 只在啟用 `Win32_System_Registry` 時提供
/// 這個結構與 `ShellExecuteExW`；為了不為一個欄位（`hkeyClass`，我們不使用）多編譯整個登錄
/// 模組，這裡依 SDK 的版面自行宣告（與 `autostart.rs` 的做法相同）。
#[repr(C)]
struct ShellExecuteInfoW {
    cb_size: u32,
    f_mask: u32,
    hwnd: isize,
    verb: *const u16,
    file: *const u16,
    parameters: *const u16,
    directory: *const u16,
    show: i32,
    inst_app: isize,
    id_list: *mut c_void,
    class: *const u16,
    hkey_class: isize,
    hot_key: u32,
    icon_or_monitor: isize,
    process: isize,
}

// 64 位元 Windows 上 `SHELLEXECUTEINFOW` 為 112 位元組（版面不符時編譯失敗）
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<ShellExecuteInfoW>() == 112);
    assert!(std::mem::offset_of!(ShellExecuteInfoW, show) == 48);
    assert!(std::mem::offset_of!(ShellExecuteInfoW, hkey_class) == 80);
    assert!(std::mem::offset_of!(ShellExecuteInfoW, icon_or_monitor) == 96);
    assert!(std::mem::offset_of!(ShellExecuteInfoW, process) == 104);
};

// SAFETY: 與 Windows SDK `shellapi.h` 的 `ShellExecuteExW` 原型相符（`system` 呼叫慣例、指向
// `SHELLEXECUTEINFOW` 的指標、回傳 `BOOL`），由 shell32.dll 匯出且 Windows 11 一律提供。宣告本身
// 不執行任何程式碼；呼叫點另有 `// SAFETY:` 說明結構與字串的有效性。
#[link(name = "shell32.dll", kind = "raw-dylib", modifiers = "+verbatim")]
unsafe extern "system" {
    fn ShellExecuteExW(info: *mut ShellExecuteInfoW) -> i32;
}

/// 背景的啟動器工作（開啟結果、系統圖示）完成時投遞給 UI 執行緒的執行緒訊息（`WM_APP + 0x1A0`），
/// 只用來喚醒主迴圈。
pub const WM_APP_LAUNCHER: u32 = WM_APP + 0x1A0;

/// 目前執行緒的識別碼（在 UI 執行緒上取得，交給背景工作喚醒它）。
#[must_use]
pub fn current_thread_id() -> u32 {
    // SAFETY: 無參數、無副作用的查詢。
    unsafe { GetCurrentThreadId() }
}

/// 喚醒 `thread_id`（UI 執行緒）的訊息迴圈；執行緒已結束時靜默失敗。
pub fn wake_thread(thread_id: u32) {
    // SAFETY: 投遞到指定執行緒的訊息佇列，不帶任何指標；執行緒不存在時呼叫失敗並被忽略。
    unsafe {
        let _ = PostThreadMessageW(thread_id, WM_APP_LAUNCHER, WPARAM(0), LPARAM(0));
    }
}

/// 正式宿主的環境：處理程序環境變數，網路磁碟機以 `GetDriveTypeW` 判斷。
#[derive(Debug, Clone, Copy, Default)]
pub struct DesktopLaunchEnv;

impl LaunchEnv for DesktopLaunchEnv {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn is_remote_drive(&self, drive: char) -> bool {
        let root = HSTRING::from(format!("{drive}:\\"));
        // SAFETY: `root` 為以 NUL 結尾的 UTF-16 字串，存活至呼叫返回；`GetDriveTypeW` 只讀取它。
        let kind = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
        kind == DRIVE_REMOTE
    }
}

/// 不能開啟其中項目的資料夾（DeskKit 的資料與套件資料夾）。
#[derive(Debug, Clone, Default)]
pub struct LaunchPolicy {
    protected_roots: Vec<PathBuf>,
}

impl LaunchPolicy {
    /// 以資料夾清單建立；存在的資料夾取最終路徑（與項目的最終路徑比較），不存在的照原樣保留。
    #[must_use]
    pub fn new(roots: impl IntoIterator<Item = PathBuf>) -> Self {
        let protected_roots = roots.into_iter().map(final_path_or_self).collect();
        Self { protected_roots }
    }

    fn check(&self, path: &Path) -> Result<(), TargetError> {
        if self
            .protected_roots
            .iter()
            .any(|root| path_is_within(path, root))
        {
            return Err(TargetError::ProtectedLocation);
        }
        Ok(())
    }
}

/// 檢查完畢、可以開啟的項目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VettedLaunch {
    /// 重新編碼後的網址或郵件
    Uri(String),
    /// 本機資料夾（以 `explorer.exe` 開啟）
    Folder(PathBuf),
    /// 執行檔與（來自捷徑的）參數、工作目錄
    Program {
        /// 執行檔的最終路徑
        path: PathBuf,
        /// 參數（沒有時為空字串）
        args: String,
        /// 工作目錄
        dir: PathBuf,
    },
    /// 允許清單內的文件
    Document(PathBuf),
}

impl VettedLaunch {
    /// 顯示用的圖示來源：執行檔與文件取它本身（捷徑已換成它檢查過的目標）；資料夾是已知資料夾
    /// （下載、文件、桌面……）時用系統內建的該資料夾圖示，否則用系統的一般資料夾圖示；網址與郵件
    /// 沒有。都不讀資料夾的 `desktop.ini`。
    #[must_use]
    pub fn icon_source(&self) -> Option<IconSource> {
        match self {
            Self::Uri(_) => None,
            Self::Folder(dir) => Some(
                known_folder_icon(dir).map_or(IconSource::StockFolder, IconSource::SystemResource),
            ),
            Self::Program { path, .. } | Self::Document(path) => {
                Some(IconSource::File(path.clone()))
            }
        }
    }
}

/// 項目圖示的來源。刻意不使用捷徑或資料夾自訂的圖示位置（可能指向遠端位置）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IconSource {
    /// 檢查過的本機執行檔或文件
    File(PathBuf),
    /// 系統的一般資料夾圖示（不讀 `desktop.ini`）
    StockFolder,
    /// `%SystemRoot%\System32\imageres.dll` 內的系統圖示（資源識別碼，負值）：已知資料夾的圖示
    SystemResource(i32),
}

/// 已知資料夾與 imageres.dll 內它們的圖示（資源識別碼；Windows 10／11 一致，檔案總管也用這些）。
const KNOWN_FOLDER_ICONS: [(windows::core::GUID, i32); 6] = [
    (windows::Win32::UI::Shell::FOLDERID_Downloads, -184),
    (windows::Win32::UI::Shell::FOLDERID_Documents, -112),
    (windows::Win32::UI::Shell::FOLDERID_Desktop, -183),
    (windows::Win32::UI::Shell::FOLDERID_Pictures, -113),
    (windows::Win32::UI::Shell::FOLDERID_Music, -108),
    (windows::Win32::UI::Shell::FOLDERID_Videos, -189),
];

/// `dir` 是目前使用者的已知資料夾時回傳它的系統圖示資源。只比對路徑字串（`KF_FLAG_DONT_VERIFY`：
/// 不檢查資料夾是否存在，資料夾被重新導向到網路位置時也不會連線），不讀 `desktop.ini`。
fn known_folder_icon(dir: &Path) -> Option<i32> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath};
    KNOWN_FOLDER_ICONS.iter().find_map(|(id, icon)| {
        // SAFETY: `id` 為靜態 GUID；成功時回傳的字串由系統以 `CoTaskMemAlloc` 配置，複製後即以
        // `CoTaskMemFree` 釋放。
        let path = unsafe {
            let raw = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
            let text = raw.to_string().ok();
            CoTaskMemFree(Some(raw.0.cast_const().cast()));
            text?
        };
        let known = Path::new(&path);
        (path_is_within(dir, known) && path_is_within(known, dir)).then_some(*icon)
    })
}

/// 完整的啟動前檢查：`deskkit_common::launcher` 的規則與最終路徑、受保護位置、捷徑目標、
/// 資料夾的 `desktop.ini` 與文件的 `AssocIsDangerous`。圖示來源見 [`VettedLaunch::icon_source`]。
///
/// 會讀取檔案系統與捷徑，請在背景執行緒呼叫。
///
/// # Errors
/// 任何一項不符時回傳 [`TargetError`]。
pub fn resolve_and_vet(
    raw_entry: &str,
    policy: &LaunchPolicy,
) -> Result<VettedLaunch, TargetError> {
    let env = DesktopLaunchEnv;
    let plan = resolve_with_env(raw_entry, &env)?;
    if let Some(path) = plan.local_path() {
        policy.check(path)?;
    }
    let vetted = match plan {
        LaunchPlan::Uri(uri) => VettedLaunch::Uri(uri),
        LaunchPlan::Folder(dir) => vet_folder(dir)?,
        LaunchPlan::App(exe) => VettedLaunch::Program {
            dir: parent_dir(&exe),
            path: exe,
            args: String::new(),
        },
        LaunchPlan::Document(doc) => vet_document(doc)?,
        LaunchPlan::Shortcut(lnk) => vet_shortcut(&lnk, policy, env)?,
    };
    Ok(vetted)
}

/// 資料夾的第二道關卡：`desktop.ini` 指定了殼層元件（`CLSID`、`CLSID2`、`UICLSID`）時拒絕。
/// 檔案總管只在資料夾有唯讀或系統屬性時才採用 `desktop.ini`；這裡不論屬性一律檢查。
fn vet_folder(dir: PathBuf) -> Result<VettedLaunch, TargetError> {
    if desktop_ini_names_a_handler(&dir) {
        return Err(TargetError::ShellFolder);
    }
    Ok(VettedLaunch::Folder(dir))
}

/// `desktop.ini` 的大小上限（正常的只有數百位元組；過大的視為可疑而拒絕）。
const MAX_DESKTOP_INI_BYTES: u64 = 64 * 1024;

/// 資料夾的 `desktop.ini` 指定了殼層元件，或大到不合理。
///
/// `desktop.ini` 本身是符號連結或其他重新剖析點時也視為可疑：照著連結讀取可能連到網路位置。
fn desktop_ini_names_a_handler(dir: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let ini = dir.join("desktop.ini");
    // 不跟隨連結
    let Ok(meta) = std::fs::symlink_metadata(&ini) else {
        return false;
    };
    if meta.file_type().is_symlink()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || !meta.is_file()
        || meta.len() > MAX_DESKTOP_INI_BYTES
    {
        return true;
    }
    let Ok(bytes) = std::fs::read(&ini) else {
        return false;
    };
    ini_names_a_handler(&decode_ini(&bytes))
}

/// `desktop.ini` 可能是 UTF-16LE（有 BOM）或 ANSI／UTF-8。
fn decode_ini(bytes: &[u8]) -> String {
    match bytes {
        [0xFF, 0xFE, rest @ ..] => {
            let units: Vec<u16> = rest
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            String::from_utf16_lossy(&units)
        }
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// 有一行是非空的 `CLSID=`、`CLSID2=` 或 `UICLSID=`（不分大小寫，不論所在區段）。
fn ini_names_a_handler(text: &str) -> bool {
    text.lines().any(|line| {
        line.split_once('=').is_some_and(|(key, value)| {
            let key = key.trim();
            ["clsid", "clsid2", "uiclsid"]
                .iter()
                .any(|name| key.eq_ignore_ascii_case(name))
                && !value.trim().is_empty()
        })
    })
}

fn parent_dir(path: &Path) -> PathBuf {
    path.parent().map_or_else(PathBuf::new, Path::to_path_buf)
}

/// 文件的第二道關卡：系統認定危險的類型（`AssocIsDangerous`）拒絕。
fn vet_document(doc: PathBuf) -> Result<VettedLaunch, TargetError> {
    let ext = doc
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let assoc = HSTRING::from(format!(".{ext}"));
    // SAFETY: `assoc` 為以 NUL 結尾的 UTF-16 字串，存活至呼叫返回。
    let dangerous = unsafe { AssocIsDangerous(PCWSTR(assoc.as_ptr())) }.as_bool();
    if dangerous {
        return Err(TargetError::UnsupportedFileType(ext));
    }
    Ok(VettedLaunch::Document(doc))
}

/// 捷徑的目標、參數與工作目錄（`IShellLinkW`）。
struct ShortcutInfo {
    /// 目標的檔案系統路徑；指向非檔案系統項目（Store App、控制台項目）時為空
    target: String,
    args: String,
    working_dir: String,
}

/// 檢查捷徑：目標以同一份規則檢查（最終路徑、允許清單、網路位置、受保護位置），不可再是捷徑；
/// 目標是命令列或指令碼宿主、或位於 Windows 資料夾，又帶參數時拒絕。
fn vet_shortcut(
    lnk: &Path,
    policy: &LaunchPolicy,
    env: DesktopLaunchEnv,
) -> Result<VettedLaunch, TargetError> {
    let info = read_shortcut(lnk).ok_or(TargetError::ShortcutTarget)?;
    vet_shortcut_info(&info, policy, env)
}

/// [`vet_shortcut`] 對讀出的捷徑內容所做的檢查。
fn vet_shortcut_info(
    info: &ShortcutInfo,
    policy: &LaunchPolicy,
    env: DesktopLaunchEnv,
) -> Result<VettedLaunch, TargetError> {
    if info.target.trim().is_empty() {
        return Err(TargetError::ShortcutTarget);
    }
    let target = check_local_path(info.target.trim(), &env).map_err(|err| match err {
        TargetError::NotFound => TargetError::NotFound,
        _ => TargetError::ShortcutTarget,
    })?;
    if let Some(path) = target.local_path() {
        policy.check(path)?;
    }
    match target {
        LaunchPlan::Folder(dir) => vet_folder(dir),
        LaunchPlan::Document(doc) => vet_document(doc).map_err(|_| TargetError::ShortcutTarget),
        LaunchPlan::App(exe) => {
            let args = info.args.trim().to_string();
            if !args.is_empty() && is_command_host(&exe) {
                return Err(TargetError::ShortcutTarget);
            }
            if !args.is_empty() && is_in_windows_dir(&exe) {
                return Err(TargetError::SystemProgramArguments);
            }
            // 工作目錄：本機、存在的資料夾才採用（含環境變數或網路位置時改用執行檔所在資料夾）
            let dir = check_local_path(info.working_dir.trim(), &env)
                .ok()
                .and_then(|plan| match plan {
                    LaunchPlan::Folder(dir) => Some(dir),
                    _ => None,
                })
                .unwrap_or_else(|| parent_dir(&exe));
            Ok(VettedLaunch::Program {
                path: exe,
                args,
                dir,
            })
        }
        LaunchPlan::Shortcut(_) | LaunchPlan::Uri(_) => Err(TargetError::ShortcutTarget),
    }
}

/// 讀出捷徑的目標、參數與工作目錄；捷徑損毀時回傳 `None`。
fn read_shortcut(shortcut: &Path) -> Option<ShortcutInfo> {
    let _com = crate::desktop_icons::ComScopeGuard::enter_sta()?;
    let path_w = HSTRING::from(shortcut.as_os_str());
    // SAFETY: 標準 COM `ShellLink` 物件（COM 由 `_com` 在本執行緒初始化並於結束時成對釋放）；
    // `path_w` 與各緩衝區存活至對應呼叫返回；`GetPath` 的 `WIN32_FIND_DATAW` 指標可為空。
    // 只讀取捷徑（`STGM_READ`），不呼叫 `Resolve`（不搜尋、不改寫捷徑）。
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        file.Load(PCWSTR(path_w.as_ptr()), STGM_READ).ok()?;
        let mut target = vec![0u16; 1024];
        let target = link
            .GetPath(&mut target, std::ptr::null_mut(), 0)
            .ok()
            .map(|()| from_wide(&target))
            .unwrap_or_default();
        let mut args = vec![0u16; 4096];
        let args = link
            .GetArguments(&mut args)
            .ok()
            .map(|()| from_wide(&args))
            .unwrap_or_default();
        let mut dir = vec![0u16; 1024];
        let working_dir = link
            .GetWorkingDirectory(&mut dir)
            .ok()
            .map(|()| from_wide(&dir))
            .unwrap_or_default();
        Some(ShortcutInfo {
            target,
            args,
            working_dir,
        })
    }
}

fn from_wide(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Windows 資料夾（`GetWindowsDirectoryW`；取得失敗時為 `None`）。
fn windows_dir() -> Option<PathBuf> {
    let mut buf = [0u16; 260];
    // SAFETY: 傳入有效的可寫緩衝區；回傳值為寫入的字元數（0 表示失敗）。
    let len = unsafe { GetWindowsDirectoryW(Some(&mut buf)) };
    let len = usize::try_from(len)
        .ok()
        .filter(|l| *l > 0 && *l < buf.len())?;
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
}

/// `%WINDIR%\explorer.exe`（取得失敗時為 `None`）。
fn explorer_path() -> Option<PathBuf> {
    windows_dir().map(|dir| dir.join("explorer.exe"))
}

/// 執行檔位於 Windows 資料夾內（最終路徑比較）。取不到 Windows 資料夾時保守地視為是。
fn is_in_windows_dir(exe: &Path) -> bool {
    windows_dir()
        .map(final_path_or_self)
        .is_none_or(|dir| path_is_within(exe, &dir))
}

/// 存在的路徑取最終路徑（去掉 `\\?\` 前綴），不存在的照原樣。
fn final_path_or_self(path: PathBuf) -> PathBuf {
    std::fs::canonicalize(&path)
        .ok()
        .and_then(|c| {
            c.to_str()
                .map(|s| PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(s)))
        })
        .unwrap_or(path)
}

/// 交給 `explorer.exe` 的資料夾參數：整段加上引號（路徑可能有空白）。路徑已確認不含引號
/// （`"` 不是合法的路徑字元，啟動器規則也拒絕它）；結尾的反斜線（磁碟機根目錄 `D:\`）重複一次，
/// 否則 `\"` 會被命令列解析成字面上的引號。
fn quoted_folder_arg(folder: &Path) -> String {
    let text = folder.display().to_string();
    if text.ends_with('\\') {
        format!("\"{text}\\\"")
    } else {
        format!("\"{text}\"")
    }
}

/// 開啟檢查完畢的項目；Windows 拒絕（或找不到處理程式）時回傳 `false`。
///
/// 在 STA 中以 `ShellExecuteExW` 開啟：`SEE_MASK_NOASYNC` 讓呼叫等到非同步啟用的處理程式
/// 接手才返回（本執行緒隨後就結束，不能讓啟用半途被丟掉），`SEE_MASK_FLAG_NO_UI` 不讓系統
/// 跳出錯誤對話框（失敗由呼叫端以桌面提示說明）。會等待處理程式，請在背景執行緒呼叫。
#[must_use]
pub fn launch_vetted(item: &VettedLaunch) -> bool {
    let (file, params, dir): (HSTRING, Option<HSTRING>, Option<HSTRING>) = match item {
        VettedLaunch::Uri(uri) => (HSTRING::from(uri.as_str()), None, None),
        VettedLaunch::Folder(folder) => {
            let Some(explorer) = explorer_path() else {
                return false;
            };
            (
                HSTRING::from(explorer.as_os_str()),
                Some(HSTRING::from(quoted_folder_arg(folder))),
                None,
            )
        }
        VettedLaunch::Program { path, args, dir } => (
            HSTRING::from(path.as_os_str()),
            (!args.is_empty()).then(|| HSTRING::from(args.as_str())),
            Some(HSTRING::from(dir.as_os_str())),
        ),
        VettedLaunch::Document(doc) => (
            HSTRING::from(doc.as_os_str()),
            None,
            Some(HSTRING::from(parent_dir(doc).as_os_str())),
        ),
    };
    let Some(_com) = crate::desktop_icons::ComScopeGuard::enter_sta() else {
        return false;
    };
    let ptr = |s: &Option<HSTRING>| s.as_ref().map_or(std::ptr::null(), |h| h.as_ptr());
    let verb = w!("open");
    let mut info = ShellExecuteInfoW {
        cb_size: u32::try_from(std::mem::size_of::<ShellExecuteInfoW>()).unwrap_or(0),
        f_mask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd: 0,
        verb: verb.as_ptr(),
        file: file.as_ptr(),
        parameters: ptr(&params),
        directory: ptr(&dir),
        show: SW_SHOWNORMAL.0,
        inst_app: 0,
        id_list: std::ptr::null_mut(),
        class: std::ptr::null(),
        hkey_class: 0,
        hot_key: 0,
        icon_or_monitor: 0,
        process: 0,
    };
    // SAFETY: `info` 依 SDK 版面宣告並設定 `cbSize`；所有字串皆為以 NUL 結尾的 UTF-16
    // （`HSTRING` 與 `w!` 常值），存活至呼叫返回；未要求行程控制代碼（沒有 `SEE_MASK_NOCLOSEPROCESS`），
    // 所以不必釋放任何輸出。COM 已由 `_com` 在本執行緒以 STA 初始化。項目已通過 `resolve_and_vet`。
    // 只看回傳值：成功時 `hInstApp` 不保證被設定（例如經 `IExecuteCommand` 啟用的處理程式）
    unsafe { ShellExecuteExW(&raw mut info) != 0 }
}

/// 系統圖示的像素（BGRA、預乘 alpha、由上而下）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconPixels {
    /// 寬（像素）
    pub width: u32,
    /// 高（像素）
    pub height: u32,
    /// `width × height × 4` 位元組
    pub bgra: Vec<u8>,
}

/// 取得項目的圖示，縮放到 `size_px`（16–256）見方：檔案以 `IShellItemImageFactory` 取得
/// （與檔案總管相同；只取圖示、不取縮圖），資料夾用系統的一般資料夾圖示。
/// 會進入 COM 並可能讀取檔案，請在背景執行緒呼叫。失敗時回傳 `None`。
#[must_use]
pub fn icon_pixels(source: &IconSource, size_px: u32) -> Option<IconPixels> {
    match source {
        IconSource::File(path) => shell_icon_pixels(path, size_px),
        IconSource::StockFolder => stock_folder_icon_pixels(size_px),
        IconSource::SystemResource(id) => system_dir()
            .and_then(|dir| {
                let dll = HSTRING::from(dir.join("imageres.dll").as_os_str());
                resource_icon_pixels(PCWSTR(dll.as_ptr()), *id, size_px)
            })
            .or_else(|| stock_folder_icon_pixels(size_px)),
    }
}

/// 以 `IShellItemImageFactory` 取得檔案的系統圖示。
fn shell_icon_pixels(path: &Path, size_px: u32) -> Option<IconPixels> {
    let side = i32::try_from(size_px.clamp(16, 256)).ok()?;
    let _com = crate::desktop_icons::ComScopeGuard::enter_sta()?;
    let path_w = HSTRING::from(path.as_os_str());
    // SAFETY: 標準 Shell COM 流程（COM 由 `_com` 成對初始化／釋放）；`path_w` 存活至呼叫返回；
    // 取得的 `HBITMAP` 歸我們所有，讀出像素後以 `DeleteObject` 釋放。
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(path_w.as_ptr()), None).ok()?;
        let hbitmap = factory
            .GetImage(SIZE { cx: side, cy: side }, SIIGBF_ICONONLY)
            .ok()?;
        let pixels = bitmap_pixels(hbitmap);
        let _ = DeleteObject(HGDIOBJ(hbitmap.0));
        pixels
    }
}

/// 系統的一般資料夾圖示（`SHGetStockIconInfo(SIID_FOLDER)` 指向的系統圖示資源），不讀任何
/// 資料夾的 `desktop.ini`。
fn stock_folder_icon_pixels(size_px: u32) -> Option<IconPixels> {
    let size = size_px.clamp(16, 256);
    let mut stock = SHSTOCKICONINFO {
        cbSize: u32::try_from(std::mem::size_of::<SHSTOCKICONINFO>()).ok()?,
        ..Default::default()
    };
    // SAFETY: `stock` 已設定 `cbSize`，`SHGSI_ICONLOCATION` 只寫入 `szPath` 與 `iIcon`（不配置圖示）。
    unsafe { SHGetStockIconInfo(SIID_FOLDER, SHGSI_ICONLOCATION, &raw mut stock) }.ok()?;
    resource_icon_pixels(PCWSTR(stock.szPath.as_ptr()), stock.iIcon, size)
}

/// `%SystemRoot%\System32`（取得失敗時為 `None`）。
fn system_dir() -> Option<PathBuf> {
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 260];
    // SAFETY: 傳入有效的可寫緩衝區；回傳值為寫入的字元數（0 表示失敗）。
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) };
    let len = usize::try_from(len)
        .ok()
        .filter(|l| *l > 0 && *l < buf.len())?;
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
}

/// 自系統圖示資源檔（`file`，以 NUL 結尾）取出第 `index` 個圖示（負值為資源識別碼），縮放到
/// `size_px` 見方。
fn resource_icon_pixels(file: PCWSTR, index: i32, size_px: u32) -> Option<IconPixels> {
    let size = size_px.clamp(16, 256);
    let mut icon = HICON::default();
    // SAFETY: `file` 為呼叫端提供、存活至呼叫返回的系統資源檔路徑；只要求大圖示（`nIconSize`
    // 低字組為邊長），取得的 `HICON` 歸我們所有並在下方釋放。
    unsafe { SHDefExtractIconW(file, index, 0, Some(&raw mut icon), None, size) }
        .ok()
        .ok()?;
    if icon.is_invalid() {
        return None;
    }
    let mut info = ICONINFO::default();
    // SAFETY: `icon` 為上方取得的有效圖示；`GetIconInfo` 建立的兩張點陣圖歸我們所有，
    // 讀出像素後以 `DeleteObject` 釋放，圖示以 `DestroyIcon` 釋放。
    unsafe {
        let pixels = GetIconInfo(icon, &raw mut info)
            .ok()
            .and_then(|()| bitmap_pixels(info.hbmColor));
        if !info.hbmColor.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(info.hbmColor.0));
        }
        if !info.hbmMask.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(info.hbmMask.0));
        }
        let _ = DestroyIcon(icon);
        pixels
    }
}

/// 讀出 32 bpp 點陣圖的像素（BGRA、由上而下、整理成預乘 alpha）；不擁有 `hbitmap`。
///
/// # Safety
/// `hbitmap` 必須是有效的 GDI 點陣圖控制代碼，且在呼叫期間沒有被選入任何 DC。
unsafe fn bitmap_pixels(hbitmap: HBITMAP) -> Option<IconPixels> {
    if hbitmap.is_invalid() {
        return None;
    }
    let mut info = BITMAP::default();
    // SAFETY: `info` 是大小正確的可寫結構；`GetDIBits` 寫入的緩衝區大小為 `寬 × 高 × 4`，
    // 與傳入的 32 bpp 由上而下格式一致；螢幕 DC 以 `ReleaseDC` 釋放。
    unsafe {
        let got = GetObjectW(
            HGDIOBJ(hbitmap.0),
            i32::try_from(std::mem::size_of::<BITMAP>()).unwrap_or(0),
            Some((&raw mut info).cast::<c_void>()),
        );
        let width = u32::try_from(info.bmWidth).ok().filter(|w| *w > 0);
        let height = Some(info.bmHeight.unsigned_abs()).filter(|h| *h > 0);
        match (got > 0, width, height) {
            (true, Some(width), Some(height)) if width <= 1024 && height <= 1024 => {
                let mut bgra = vec![0u8; (width * height * 4) as usize];
                let mut bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: u32::try_from(std::mem::size_of::<BITMAPINFOHEADER>())
                            .unwrap_or(40),
                        biWidth: info.bmWidth,
                        biHeight: -info.bmHeight.abs(),
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let hdc = GetDC(None);
                let lines = GetDIBits(
                    hdc,
                    hbitmap,
                    0,
                    height,
                    Some(bgra.as_mut_ptr().cast::<c_void>()),
                    &raw mut bmi,
                    DIB_RGB_COLORS,
                );
                let _ = ReleaseDC(None, hdc);
                (lines > 0).then(|| {
                    normalize_alpha(&mut bgra);
                    IconPixels {
                        width,
                        height,
                        bgra,
                    }
                })
            }
            _ => None,
        }
    }
}

/// 把圖示像素整理成預乘 alpha：完全沒有 alpha（舊式圖示）時視為不透明；有色彩值大於 alpha
/// 的像素（未預乘）時逐點預乘。
fn normalize_alpha(bgra: &mut [u8]) {
    let chunks = || bgra.chunks_exact(4);
    if chunks().all(|px| px[3] == 0) {
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        return;
    }
    let premultiplied = chunks().all(|px| px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
    if premultiplied {
        return;
    }
    for px in bgra.chunks_exact_mut(4) {
        let a = u16::from(px[3]);
        for c in &mut px[..3] {
            *c = u8::try_from((u16::from(*c) * a + 127) / 255).unwrap_or(255);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_arguments_survive_command_line_parsing() {
        assert_eq!(
            quoted_folder_arg(Path::new(r"C:\Users\me\My Files")),
            r#""C:\Users\me\My Files""#
        );
        assert_eq!(quoted_folder_arg(Path::new("D:\\")), r#""D:\\""#);
    }

    #[test]
    fn alpha_is_normalized_to_premultiplied() {
        let mut opaque = vec![10, 20, 30, 0, 40, 50, 60, 0];
        normalize_alpha(&mut opaque);
        assert_eq!(opaque, vec![10, 20, 30, 255, 40, 50, 60, 255]);
        let mut straight = vec![200, 100, 0, 128];
        normalize_alpha(&mut straight);
        assert_eq!(straight, vec![100, 50, 0, 128]);
        let mut already = vec![50, 50, 50, 128];
        normalize_alpha(&mut already);
        assert_eq!(already, vec![50, 50, 50, 128]);
    }

    /// 測試用的暫存資料夾（結束時刪除）。
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("deskkit-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            assert!(std::fs::create_dir_all(&root).is_ok());
            Self(final_path_or_self(root))
        }

        fn file(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            assert!(std::fs::write(&path, b"MZ").is_ok());
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 以 `IShellLinkW` 寫一個捷徑；失敗時回傳 `false`。
    fn write_shortcut(at: &Path, target: &str, args: &str, icon: Option<&str>) -> bool {
        let Some(_com) = crate::desktop_icons::ComScopeGuard::enter_sta() else {
            return false;
        };
        // SAFETY: 標準 COM `ShellLink` 物件（COM 由 `_com` 在本執行緒初始化）；所有字串為
        // 存活至呼叫返回的 `HSTRING`；只寫入測試自己的暫存資料夾。
        unsafe {
            let Ok(link) =
                CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER)
            else {
                return false;
            };
            // `SetPath` 會解析目標（指向捷徑時改存它的目標、網路路徑會嘗試連線）；要原樣存下
            // 捷徑或網路路徑時改以不解析的簡單 PIDL 設定
            let raw = target.starts_with(r"\\") || target.to_ascii_lowercase().ends_with(".lnk");
            let target_set = if raw {
                let pidl =
                    windows::Win32::UI::Shell::SHSimpleIDListFromPath(&HSTRING::from(target));
                if pidl.is_null() {
                    return false;
                }
                let set = link.SetIDList(pidl);
                windows::Win32::UI::Shell::ILFree(Some(pidl.cast_const()));
                set
            } else {
                link.SetPath(&HSTRING::from(target))
            };
            if target_set.is_err() || link.SetArguments(&HSTRING::from(args)).is_err() {
                return false;
            }
            if let Some(icon) = icon {
                if link.SetIconLocation(&HSTRING::from(icon), 0).is_err() {
                    return false;
                }
            }
            let Ok(file) = link.cast::<IPersistFile>() else {
                return false;
            };
            file.Save(&HSTRING::from(at.as_os_str()), true).is_ok()
        }
    }

    fn vet(path: &Path) -> Result<VettedLaunch, TargetError> {
        resolve_and_vet(&path.display().to_string(), &LaunchPolicy::default())
    }

    #[test]
    fn protected_roots_refuse_their_contents() {
        let tmp = TempDir::new("protect");
        assert!(std::fs::create_dir_all(tmp.0.join("configs")).is_ok());
        let token = tmp.file(r"configs\token.txt");
        let policy = LaunchPolicy::new([tmp.0.clone()]);
        let raw = token.display().to_string();
        assert_eq!(
            resolve_and_vet(&raw, &policy),
            Err(TargetError::ProtectedLocation)
        );
        assert!(matches!(vet(&token), Ok(VettedLaunch::Document(_))));
    }

    #[test]
    fn shortcuts_to_command_hosts_with_arguments_are_rejected() {
        let tmp = TempDir::new("lnk-cmd");
        let windir = windows_dir().unwrap_or_default();
        let cmd = windir.join(r"System32\cmd.exe");
        let lnk = tmp.0.join("cmd.lnk");
        assert!(write_shortcut(
            &lnk,
            &cmd.display().to_string(),
            "/c calc.exe",
            None
        ));
        assert_eq!(vet(&lnk), Err(TargetError::ShortcutTarget));
        // 不在 Windows 資料夾的命令列宿主（例如自行安裝的 python3.12.exe）帶參數也拒絕
        let python = tmp.file("python3.12.exe");
        let py_lnk = tmp.0.join("py.lnk");
        assert!(write_shortcut(
            &py_lnk,
            &python.display().to_string(),
            "-c \"print(1)\"",
            None
        ));
        assert_eq!(vet(&py_lnk), Err(TargetError::ShortcutTarget));
    }

    #[test]
    fn shortcuts_with_arguments_are_accepted_outside_the_windows_folder() {
        let tmp = TempDir::new("lnk-args");
        let tool = tmp.file("tool.exe");
        let lnk = tmp.0.join("tool.lnk");
        assert!(write_shortcut(
            &lnk,
            &tool.display().to_string(),
            "--profile work",
            None
        ));
        assert_eq!(
            vet(&lnk),
            Ok(VettedLaunch::Program {
                path: tool.clone(),
                args: "--profile work".to_string(),
                dir: tmp.0.clone(),
            })
        );
        // 系統工具（位於 %WINDIR%）可以釘選，但捷徑不能帶參數
        let notepad = windows_dir().unwrap_or_default().join("notepad.exe");
        if notepad.is_file() {
            let plain = tmp.0.join("notepad.lnk");
            assert!(write_shortcut(
                &plain,
                &notepad.display().to_string(),
                "",
                None
            ));
            assert!(
                matches!(vet(&plain), Ok(VettedLaunch::Program { args, .. }) if args.is_empty())
            );
            let with_args = tmp.0.join("notepad-args.lnk");
            assert!(write_shortcut(
                &with_args,
                &notepad.display().to_string(),
                r"C:\x.txt",
                None
            ));
            assert_eq!(vet(&with_args), Err(TargetError::SystemProgramArguments));
            assert_eq!(
                TargetError::SystemProgramArguments.message_zh(),
                deskkit_common::ui_copy::LAUNCHER_ERR_SYSTEM_ARGS
            );
        }
    }

    #[test]
    fn shortcuts_to_shortcuts_and_network_paths_are_rejected() {
        let tmp = TempDir::new("lnk-chain");
        let tool = tmp.file("tool.exe");
        let inner = tmp.0.join("inner.lnk");
        assert!(write_shortcut(
            &inner,
            &tool.display().to_string(),
            "",
            None
        ));
        // 以 IShellLinkW 建立「指向捷徑的捷徑」時，系統直接存下最終目標：開啟的是檢查過的
        // tool.exe，而不是內層捷徑
        let outer = tmp.0.join("outer.lnk");
        assert!(write_shortcut(
            &outer,
            &inner.display().to_string(),
            "",
            None
        ));
        assert!(matches!(vet(&outer), Ok(VettedLaunch::Program { path, .. }) if path == tool));
        // 手工打造、目標仍是捷徑的 .lnk：讀出的目標是捷徑時拒絕
        let crafted = ShortcutInfo {
            target: inner.display().to_string(),
            args: String::new(),
            working_dir: String::new(),
        };
        assert_eq!(
            vet_shortcut_info(&crafted, &LaunchPolicy::default(), DesktopLaunchEnv),
            Err(TargetError::ShortcutTarget)
        );
        // 網路路徑（以簡單 PIDL 寫入，測試本身不連線）
        let unc = tmp.0.join("unc.lnk");
        assert!(write_shortcut(
            &unc,
            r"\\attacker.invalid\share\tool.exe",
            "",
            None
        ));
        assert_eq!(vet(&unc), Err(TargetError::ShortcutTarget));
    }

    #[test]
    fn reserved_device_names_are_rejected() {
        for raw in [r"C:\NUL", r"C:\Users\CON.txt", r"C:\tmp\com1\a.exe"] {
            assert_eq!(
                resolve_and_vet(raw, &LaunchPolicy::default()),
                Err(TargetError::ReservedName),
                "{raw}"
            );
        }
    }

    #[test]
    fn icons_never_come_from_shortcut_or_folder_customizations() {
        let tmp = TempDir::new("icon-source");
        let tool = tmp.file("tool.exe");
        // 捷徑的 IconLocation 指向遠端：圖示改取檢查過的目標執行檔
        let lnk = tmp.0.join("tool.lnk");
        assert!(write_shortcut(
            &lnk,
            &tool.display().to_string(),
            "",
            Some(r"\\attacker.invalid\share\x.ico")
        ));
        let vetted = vet(&lnk);
        assert_eq!(
            vetted.as_ref().ok().and_then(VettedLaunch::icon_source),
            Some(IconSource::File(tool))
        );
        // 資料夾的 desktop.ini 指向遠端圖示：用系統的一般資料夾圖示
        let folder = tmp.0.join("Custom");
        assert!(std::fs::create_dir_all(&folder).is_ok());
        assert!(
            std::fs::write(
                folder.join("desktop.ini"),
                "[.ShellClassInfo]\r\nIconResource=\\\\attacker.invalid\\share\\x.ico,0\r\n"
            )
            .is_ok()
        );
        assert_eq!(
            vet(&folder).ok().and_then(|v| v.icon_source()),
            Some(IconSource::StockFolder)
        );
        assert_eq!(
            VettedLaunch::Uri("https://a.com/".into()).icon_source(),
            None
        );
    }

    #[test]
    fn folders_handled_by_shell_components_are_rejected() {
        let tmp = TempDir::new("clsid");
        let folder = tmp.0.join("Bin");
        assert!(std::fs::create_dir_all(&folder).is_ok());
        assert!(
            std::fs::write(
                folder.join("desktop.ini"),
                "[.ShellClassInfo]\r\nCLSID={645FF040-5081-101B-9F08-00AA002F954E}\r\n"
            )
            .is_ok()
        );
        assert_eq!(vet(&folder), Err(TargetError::ShellFolder));
        // UTF-16LE 的 desktop.ini 也看得懂
        let wide = tmp.0.join("Wide");
        assert!(std::fs::create_dir_all(&wide).is_ok());
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "[.ShellClassInfo]\r\nUICLSID={1}\r\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert!(std::fs::write(wide.join("desktop.ini"), bytes).is_ok());
        assert_eq!(vet(&wide), Err(TargetError::ShellFolder));
        // 一般的自訂（在地化名稱、圖示）不受影響
        assert!(!ini_names_a_handler(
            "[.ShellClassInfo]\nLocalizedResourceName=@x.dll,-1\nIconResource=a.dll,3\nCLSID=\n"
        ));
    }

    #[test]
    fn linked_desktop_ini_files_are_not_followed() {
        let tmp = TempDir::new("ini-link");
        let folder = tmp.0.join("Linked");
        assert!(std::fs::create_dir_all(&folder).is_ok());
        let real = tmp.file("real.ini");
        // 建立符號連結需要開發人員模式或系統管理員；做不到時只驗證一般檔案不受影響
        if std::os::windows::fs::symlink_file(&real, folder.join("desktop.ini")).is_ok() {
            assert_eq!(vet(&folder), Err(TargetError::ShellFolder));
        }
        // 不是一般檔案（例如名為 desktop.ini 的資料夾或交接點）也拒絕
        let odd = tmp.0.join("Odd");
        assert!(std::fs::create_dir_all(odd.join("desktop.ini")).is_ok());
        assert_eq!(vet(&odd), Err(TargetError::ShellFolder));
        let plain = tmp.0.join("Plain");
        assert!(std::fs::create_dir_all(&plain).is_ok());
        assert!(std::fs::write(plain.join("desktop.ini"), "[.ShellClassInfo]\r\n").is_ok());
        assert!(matches!(vet(&plain), Ok(VettedLaunch::Folder(_))));
    }

    #[test]
    fn known_folders_use_their_system_icon() {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::{
            FOLDERID_Downloads, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
        };
        // SAFETY: 靜態 GUID；回傳的字串複製後即以 `CoTaskMemFree` 釋放。
        let downloads = unsafe {
            let Ok(raw) = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DONT_VERIFY, None)
            else {
                return;
            };
            let text = raw.to_string().unwrap_or_default();
            CoTaskMemFree(Some(raw.0.cast_const().cast()));
            PathBuf::from(text)
        };
        if !downloads.is_dir() {
            return;
        }
        let source = vet(&downloads).ok().and_then(|v| v.icon_source());
        assert_eq!(source, Some(IconSource::SystemResource(-184)));
        if let Some(icon) = source.and_then(|s| icon_pixels(&s, 96)) {
            assert_eq!((icon.width, icon.height), (96, 96));
        }
        // 其他資料夾仍是一般資料夾圖示
        let tmp = TempDir::new("plain-folder");
        assert_eq!(
            vet(&tmp.0).ok().and_then(|v| v.icon_source()),
            Some(IconSource::StockFolder)
        );
    }

    #[test]
    fn the_stock_folder_icon_is_available() {
        let Some(icon) = icon_pixels(&IconSource::StockFolder, 96) else {
            // 沒有桌面工作階段時可能取不到
            return;
        };
        assert_eq!((icon.width, icon.height), (96, 96));
        assert!(icon.bgra.chunks_exact(4).any(|px| px[3] > 0));
    }

    #[test]
    fn dangerous_associations_are_refused_for_documents() {
        let tmp = TempDir::new("assoc");
        let doc = tmp.file("a.pdf");
        assert!(vet_document(doc).is_ok());
        assert!(vet_document(tmp.0.join("a.exe")).is_err());
    }
}
