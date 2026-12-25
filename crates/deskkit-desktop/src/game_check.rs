//! 前景是不是全螢幕遊戲：鬧鐘到期時用來決定要不要響（使用者可能靠鬧鐘起床，所以**不確定就當作不是**）。
//!
//! 依序判斷：
//! 1. 瀏覽器、播放器、串流、簡報與會議程式一律不是遊戲，即使它們用獨占全螢幕播放；
//! 2. 程式在 Windows 的已知遊戲清單裡（見 [`Record`]），而且蓋滿整個螢幕；
//! 3. Windows 回報有 Direct3D 獨占全螢幕程式（`QUNS_RUNNING_D3D_FULL_SCREEN`）；
//! 4. 蓋滿整個螢幕，而且隨附 Microsoft Store 遊戲必備的 `MicrosoftGame.config`，或同時裝在遊戲平台的
//!    資料夾裡並被這台電腦記錄過。
//!
//! 已知遊戲清單是 `HKCU\System\GameConfigStore`（只讀）。微軟沒有公開它的格式；以下是在 Windows 11 26300
//! 上唯讀比對的結果：`Parents` 的機碼名稱是程式檔名（小寫、UTF-16）的 SHA-1，`Children` 是對應的紀錄，
//! `Type = 1` 來自微軟的清單，`Type = 2` 是這台電腦自己加的（意義不明，因此不單獨採信）。讀不到或格式
//! 改變時這一步沒有結果，鬧鐘照常響。
//!
//! 程式名稱與路徑只在查詢當下使用：不寫進記錄、不存檔，型別也刻意不實作 `Debug`。

#![allow(unsafe_code)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HWND};
use windows::Win32::Security::Cryptography::{BCRYPT_SHA1_ALG_HANDLE, BCryptHash};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_ROUTINE_FLAGS, RRF_RT_REG_DWORD, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ,
    RegGetValueW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::{HSTRING, PWSTR};

use crate::occlusion::{
    PauseReason, is_monitor_covered_by_fullscreen, monitor_id_for_window,
    query_fullscreen_pause_state,
};

const STORE: &str = r"System\GameConfigStore";
/// 一筆 `Parents` 最多讀幾個子紀錄。
const MAX_RECORDS: usize = 16;
/// 往上找幾層資料夾的 `MicrosoftGame.config`（遊戲的執行檔常在 `Binaries\Win64` 裡）。
const CONFIG_DEPTH: usize = 4;

/// 絕不當作遊戲的程式（不含副檔名、小寫）。
const NEVER_GAMES: [&str; 54] = [
    // 瀏覽器
    "chrome",
    "msedge",
    "msedgewebview2",
    "firefox",
    "brave",
    "opera",
    "vivaldi",
    "iexplore",
    "arc",
    "chromium",
    "thorium",
    "waterfox",
    "librewolf",
    "floorp",
    "zen",
    "safari",
    "tor",
    "duckduckgo",
    // 播放器與串流
    "vlc",
    "mpc-hc",
    "mpc-hc64",
    "mpc-be",
    "mpc-be64",
    "mpv",
    "mpvnet",
    "potplayer",
    "potplayermini",
    "potplayermini64",
    "smplayer",
    "kodi",
    "plex",
    "plex htpc",
    "jellyfin",
    "stremio",
    "emby.theater",
    "wmplayer",
    "video.ui",
    "netflix",
    "disneyplus",
    "primevideo",
    "spotify",
    "itunes",
    "powerdvd",
    "gom",
    // 簡報、會議、遠端桌面與截錄
    "powerpnt",
    "pptview",
    "soffice.bin",
    "zoom",
    "teams",
    "ms-teams",
    "obs64",
    "mstsc",
    "acrobat",
    "explorer",
];

/// 檔名裡有這些字的也不當作遊戲（在已知遊戲清單裡的除外，例如 `RobloxPlayerBeta`）。
const MEDIA_WORDS: [&str; 9] = [
    "player", "video", "media", "movie", "cinema", "browser", "stream", "theater", "kiosk",
];

/// 遊戲平台的資料夾（路徑的一段，小寫）。
const LIBRARIES: [&str; 6] = [
    "steamapps",
    "xboxgames",
    "epic games",
    "gog games",
    "riot games",
    "ubisoft game launcher",
];

/// Windows 對一個檔名的一筆紀錄。
#[derive(Clone, Default)]
struct Record {
    /// 1 = 微軟的已知遊戲清單，2 = 這台電腦自己加的
    kind: u32,
    /// 路徑裡要有這段文字才算（同名的程式很多）
    folder: Option<String>,
    /// 還要看有哪些程式同時執行：單憑檔名不能確定
    ambiguous: bool,
}

/// 前景程式（只在記憶體裡）。
struct Program {
    path: PathBuf,
    covers_monitor: bool,
}

/// 查詢 Windows 紀錄與檔案的方式（測試以替身取代）。
trait Evidence {
    /// 這個檔名（小寫、含副檔名）的紀錄。
    fn records(&self, file_name: &str) -> Vec<Record>;
    /// 執行檔附近有沒有 `MicrosoftGame.config`。
    fn has_game_config(&self, path: &Path) -> bool;
}

struct Windows;

impl Evidence for Windows {
    fn records(&self, file_name: &str) -> Vec<Record> {
        let Some(hash) = sha1_hex(file_name) else {
            return Vec::new();
        };
        let children = read_text(
            &format!(r"{STORE}\Parents\{hash}"),
            "Children",
            RRF_RT_REG_MULTI_SZ,
        );
        children
            .unwrap_or_default()
            .split('\0')
            .filter(|id| !id.is_empty())
            .take(MAX_RECORDS)
            .filter_map(|id| {
                let key = format!(r"{STORE}\Children\{id}");
                Some(Record {
                    kind: read_dword(&key, "Type")?,
                    folder: read_text(&key, "ExeParentDirectory", RRF_RT_REG_SZ)
                        .map(|t| t.trim_end_matches('\0').to_string())
                        .filter(|t| !t.is_empty()),
                    ambiguous: read_text(&key, "ProcessDependencies", RRF_RT_REG_MULTI_SZ)
                        .is_some(),
                })
            })
            .collect()
    }

    fn has_game_config(&self, path: &Path) -> bool {
        path.ancestors()
            .skip(1)
            .take(CONFIG_DEPTH)
            .any(|dir| dir.join("MicrosoftGame.config").is_file())
    }
}

/// 是不是遊戲（規則見模組說明）。`exclusive` = Windows 回報有獨占全螢幕程式。
fn is_game(exclusive: bool, program: &Program, evidence: &impl Evidence) -> bool {
    if !(exclusive || program.covers_monitor) {
        return false;
    }
    let lower = |text: &std::ffi::OsStr| text.to_string_lossy().to_lowercase();
    let (Some(file), Some(stem)) = (program.path.file_name(), program.path.file_stem()) else {
        return false;
    };
    let (file, stem) = (lower(file), lower(stem));
    if NEVER_GAMES.contains(&stem.as_str()) {
        return false;
    }
    let folders: Vec<String> = program
        .path
        .parent()
        .map(|dir| dir.iter().map(lower).collect())
        .unwrap_or_default();
    let records: Vec<Record> = evidence
        .records(&file)
        .into_iter()
        .filter(|r| {
            r.folder.as_ref().is_none_or(|want| {
                let want = want.to_lowercase();
                folders.iter().any(|f| f.contains(&want))
            })
        })
        .collect();
    if records.iter().any(|r| r.kind == 1 && !r.ambiguous) {
        return true;
    }
    if MEDIA_WORDS.iter().any(|word| stem.contains(word)) {
        return false;
    }
    let in_library = || folders.iter().any(|f| LIBRARIES.contains(&f.as_str()));
    exclusive
        || evidence.has_game_config(&program.path)
        || (records.iter().any(|r| r.kind == 2) && in_library())
}

/// 前景是不是全螢幕遊戲；記得上一個前景程式的答案，等遊戲結束時不必每次重讀登錄檔。
#[derive(Debug, Default)]
pub struct GameCheck {
    /// 上次確認是遊戲的行程與當時是否為獨占全螢幕
    last: Option<(u32, bool)>,
}

impl GameCheck {
    /// 現在是否有全螢幕遊戲在前景；不確定時為 `false`。
    pub fn is_playing(&mut self) -> bool {
        // SAFETY: 唯讀查詢前景視窗，沒有參數。
        let window = unsafe { GetForegroundWindow() };
        let exclusive = query_fullscreen_pause_state() == PauseReason::FullscreenGame;
        let covers_monitor = is_monitor_covered_by_fullscreen(monitor_id_for_window(window));
        if window.0.is_null() || !(exclusive || covers_monitor) {
            self.last = None;
            return false;
        }
        let pid = process_of(window);
        if pid != 0 && self.last == Some((pid, exclusive)) {
            return true;
        }
        let playing = image_path(pid).is_some_and(|path| {
            let program = Program {
                path,
                covers_monitor,
            };
            is_game(exclusive, &program, &Windows)
        });
        self.last = playing.then_some((pid, exclusive));
        playing
    }
}

fn process_of(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: `pid` 在呼叫期間有效；無效的視窗只會讓它維持 0。
    unsafe { GetWindowThreadProcessId(window, Some(&raw mut pid)) };
    pid
}

/// 行程的執行檔路徑；沒有權限查詢時為 `None`。
fn image_path(pid: u32) -> Option<PathBuf> {
    if pid == 0 {
        return None;
    }
    let mut buffer = [0u16; 1024];
    let mut len = u32::try_from(buffer.len()).ok()?;
    // SAFETY: 控制代碼只要求最低的查詢權限，成功開啟後在本區塊內關閉一次；`buffer` 與 `len` 在呼叫
    // 期間有效，`len` 傳入的是緩衝區的實際長度。
    let read = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let read = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &raw mut len,
        );
        let _ = CloseHandle(process);
        read
    };
    read.ok()?;
    let text = String::from_utf16_lossy(buffer.get(..usize::try_from(len).ok()?)?);
    Some(PathBuf::from(text))
}

/// 檔名（UTF-16LE）的 SHA-1，十六進位小寫。
fn sha1_hex(file_name: &str) -> Option<String> {
    let bytes: Vec<u8> = file_name
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut digest = [0u8; 20];
    // SAFETY: 使用系統內建的 SHA-1 虛擬控制代碼；輸入與輸出皆為有效的切片，輸出長度為 20。
    let status = unsafe { BCryptHash(BCRYPT_SHA1_ALG_HANDLE, None, &bytes, &mut digest) };
    status.is_ok().then(|| {
        digest.iter().fold(String::with_capacity(40), |mut hex, b| {
            let _ = write!(hex, "{b:02x}");
            hex
        })
    })
}

fn read_dword(key: &str, name: &str) -> Option<u32> {
    let mut value = 0u32;
    let mut len = 4u32;
    // SAFETY: 鍵與值名稱為有效的 NUL 結尾字串；`value` 為 4 位元組，與 `len` 相符。
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&raw mut len),
        )
    };
    (status == ERROR_SUCCESS).then_some(value)
}

/// Steam 的安裝資料夾（Steam 自己寫在使用者登錄檔裡）；沒有安裝時為 `None`。
#[must_use]
pub fn steam_folder() -> Option<std::path::PathBuf> {
    let text = read_text(r"Software\Valve\Steam", "SteamPath", RRF_RT_REG_SZ)?;
    let text = text.trim_end_matches('\0').replace('/', "\\");
    let path = std::path::PathBuf::from(text);
    path.is_absolute().then_some(path)
}

/// 讀取字串或多重字串（保留其中的 NUL）；超過 2 KiB 的視為讀不到。
fn read_text(key: &str, name: &str, kind: REG_ROUTINE_FLAGS) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut len = u32::try_from(std::mem::size_of_val(&buffer)).ok()?;
    // SAFETY: 鍵與值名稱為有效的 NUL 結尾字串；`buffer` 的位元組長度與 `len` 相符。
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            kind,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&raw mut len),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let chars = usize::try_from(len).ok()? / 2;
    Some(String::from_utf16_lossy(buffer.get(..chars)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 替身：檔名對應的紀錄，以及有沒有遊戲設定檔。
    #[derive(Default)]
    struct Fake {
        file: &'static str,
        record: Record,
        config: bool,
    }

    impl Evidence for Fake {
        fn records(&self, file_name: &str) -> Vec<Record> {
            if file_name == self.file {
                vec![self.record.clone()]
            } else {
                Vec::new()
            }
        }

        fn has_game_config(&self, _path: &Path) -> bool {
            self.config
        }
    }

    fn known(file: &'static str, folder: Option<&str>) -> Fake {
        Fake {
            file,
            record: Record {
                kind: 1,
                folder: folder.map(str::to_string),
                ambiguous: false,
            },
            config: false,
        }
    }

    fn check(exclusive: bool, covers: bool, path: &str, evidence: &Fake) -> bool {
        let program = Program {
            path: PathBuf::from(path),
            covers_monitor: covers,
        };
        is_game(exclusive, &program, evidence)
    }

    #[test]
    fn an_exclusive_full_screen_program_is_a_game() {
        let none = Fake::default();
        assert!(check(true, true, r"D:\Games\Foo\foo.exe", &none));
        assert!(!check(false, true, r"D:\Games\Foo\foo.exe", &none));
    }

    #[test]
    fn a_borderless_game_counts_only_with_a_record_and_full_screen() {
        let list = known("gta5.exe", Some("Grand Theft Auto V"));
        let game = r"D:\Games\Grand Theft Auto V\GTA5.exe";
        assert!(check(false, true, game, &list));
        assert!(!check(false, false, game, &list), "視窗模式");
        assert!(!check(false, true, r"C:\Other\GTA5.exe", &list), "同名");
        let store = Fake {
            config: true,
            ..Fake::default()
        };
        assert!(check(
            false,
            true,
            r"C:\XboxGames\Foo\Content\foo.exe",
            &store
        ));
    }

    #[test]
    fn browsers_players_and_slides_never_count() {
        // 就算是獨占全螢幕，而且每一種紀錄都說它是遊戲
        for name in [
            "chrome",
            "msedge",
            "firefox",
            "vlc",
            "mpc-hc64",
            "mpv",
            "PotPlayerMini64",
            "POWERPNT",
            "Video.UI",
        ] {
            let file: &'static str = Box::leak(format!("{name}.exe").to_lowercase().into());
            let evidence = Fake {
                config: true,
                ..known(file, None)
            };
            for exclusive in [true, false] {
                let path = format!(r"D:\steamapps\common\X\{name}.exe");
                assert!(!check(exclusive, true, &path, &evidence), "{name}");
            }
        }
        for name in ["SomePlayer", "My Video App", "KioskBrowser"] {
            let path = format!(r"C:\Apps\{name}.exe");
            assert!(!check(true, true, &path, &Fake::default()), "{name}");
        }
        assert!(check(
            false,
            true,
            r"C:\Roblox\RobloxPlayerBeta.exe",
            &known("robloxplayerbeta.exe", None)
        ));
    }

    #[test]
    fn uncertain_records_do_not_silence_an_alarm() {
        let mut own = known("foo.exe", None);
        own.record.kind = 2;
        assert!(!check(false, true, r"C:\Tools\foo.exe", &own));
        assert!(check(
            false,
            true,
            r"D:\SteamLibrary\steamapps\common\Foo\foo.exe",
            &own
        ));
        let mut shared = known("javaw.exe", None);
        shared.record.ambiguous = true;
        assert!(!check(false, true, r"C:\Java\bin\javaw.exe", &shared));
    }

    /// 與 `HKCU\System\GameConfigStore\Parents` 實際的機碼名稱相符的雜湊方式。
    #[test]
    fn file_names_hash_like_the_keys_windows_writes() {
        let expected = "cd628eff300490dd25e28b5bd6867dd5b3a119af";
        assert_eq!(sha1_hex("gta5.exe").as_deref(), Some(expected));
    }

    #[test]
    fn asking_windows_is_read_only_and_safe() {
        assert!(Windows.records("no-such-program.exe").is_empty());
        assert!(read_text(r"System\NoSuchKey", "x", RRF_RT_REG_SZ).is_none());
        assert!(image_path(0).is_none());
        // 測試執行檔本身：查得到路徑，附近沒有遊戲設定檔
        let own = image_path(std::process::id()).expect("own path");
        assert!(own.is_file() && !Windows.has_game_config(&own));
    }
}
