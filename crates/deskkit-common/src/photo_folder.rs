//! 相簿的照片資料夾：哪些資料夾不能選，以及設定頁顯示的檔案統計。

#![forbid(unsafe_code)]

use std::path::{Component, Path, PathBuf, Prefix};

/// 選到系統或 DeskKit 自己的資料夾時的說明。
pub const FOLDER_REJECTED: &str = "不能用這個資料夾";
/// 選到網路位置時的說明。
pub const FOLDER_ON_NETWORK: &str = "請先把網路資料夾連線成磁碟機，再選一次";
/// 一個資料夾最多使用幾張照片。
pub const MAX_PHOTOS: usize = 5_000;
/// 宿主保存統計的設定鍵：`<略過的檔案數>;<是否超過上限>;<只在雲端的張數>`。
pub const SCAN_NOTE_KEY: &str = "album_scan";

/// 這個資料夾不能用的原因（給使用者看）；可以用時為 `None`。只看路徑文字，不碰磁碟。
#[must_use]
pub fn folder_problem(folder: &Path) -> Option<&'static str> {
    if matches!(folder.components().next(), Some(Component::Prefix(p))
        if matches!(p.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)))
    {
        return Some(FOLDER_ON_NETWORK);
    }
    is_rejected_folder(folder).then_some(FOLDER_REJECTED)
}

const OFFLINE: u32 = 0x1000;
const RECALL_ON_OPEN: u32 = 0x0004_0000;
const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

/// 檔案內容不在這台電腦上（OneDrive 等的「僅限線上」）：讀內容會觸發下載。
#[must_use]
pub const fn needs_download(attributes: u32) -> bool {
    attributes & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0
}

/// 連檔案清單都不在這台電腦上的雲端資料夾。
#[must_use]
pub const fn needs_listing(attributes: u32) -> bool {
    attributes & RECALL_ON_OPEN != 0
}

/// 不能當相簿的資料夾：DeskKit 的資料、Windows 與程式安裝資料夾（含所有子資料夾）。
#[must_use]
pub fn is_rejected_folder(folder: &Path) -> bool {
    let env = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let app = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let roots = [
        env("LOCALAPPDATA").map(|p| p.join("DeskKit")),
        app,
        env("SystemRoot"),
        env("ProgramFiles"),
        env("ProgramFiles(x86)"),
        env("ProgramW6432"),
        env("ProgramData"),
    ];
    is_within(folder, roots.into_iter().flatten())
}

fn is_within(folder: &Path, roots: impl Iterator<Item = PathBuf>) -> bool {
    let normal = |p: &Path| -> Vec<String> {
        let mut parts: Vec<String> = Vec::new();
        for part in p.components() {
            match part {
                Component::ParentDir => {
                    parts.pop();
                }
                Component::CurDir | Component::RootDir => {}
                other => parts.push(other.as_os_str().to_string_lossy().to_lowercase()),
            }
        }
        parts
    };
    let inner = normal(folder);
    let mut roots = roots;
    roots.any(|root| {
        let root = normal(&root);
        // 只有磁碟代號的根不算（避免環境變數異常時整個磁碟都被拒絕）
        root.len() > 1 && inner.starts_with(&root)
    })
}

/// 設定頁資料夾列的補充說明；沒有要說的就是 `None`。
#[must_use]
pub fn scan_note(value: &str) -> Option<String> {
    let mut parts = value.split(';').map(str::trim);
    let skipped: usize = parts.next()?.parse().ok()?;
    let limited = parts.next()?;
    // 較早的版本沒有第三欄
    let cloud: usize = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut notes = Vec::new();
    if limited == "1" {
        notes.push("只使用前 5,000 張".to_string());
    }
    if skipped > 0 {
        notes.push(format!("略過 {skipped} 個無法讀取的檔案"));
    }
    if cloud > 0 {
        notes.push(format!("略過 {cloud} 張只在雲端的照片"));
    }
    (!notes.is_empty()).then(|| notes.join("，"))
}

/// 把過長的路徑從中間省略，保留開頭的磁碟與最後的資料夾名稱；`fits` 回答一段文字放不放得下。
#[must_use]
pub fn elide_middle(text: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(text) {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let joined = |keep: usize| -> String {
        // 結尾比開頭重要：三分之二留給結尾
        let head = keep / 3;
        let tail = keep - head;
        chars[..head]
            .iter()
            .chain(std::iter::once(&'…'))
            .chain(&chars[chars.len() - tail..])
            .collect()
    };
    let (mut low, mut high) = (0, chars.len().saturating_sub(1));
    while low < high {
        let mid = (low + high).div_ceil(2);
        if fits(&joined(mid)) {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    joined(low)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_folders_and_their_children_are_rejected() {
        let roots = || [PathBuf::from(r"C:\Windows"), PathBuf::from(r"C:\")].into_iter();
        for (folder, rejected) in [
            (r"C:\Windows", true),
            (r"c:\windows\Web\Wallpaper", true),
            (r"C:\Photos\..\Windows", true),
            (r"C:\Windows.old", false),
            (r"C:\Users\me\Pictures", false),
            (r"D:\", false),
        ] {
            assert_eq!(is_within(Path::new(folder), roots()), rejected, "{folder}");
        }
    }

    #[test]
    fn network_folders_are_explained() {
        for (folder, problem) in [
            (r"\\nas\photos", Some(FOLDER_ON_NETWORK)),
            (r"\\?\UNC\nas\photos", Some(FOLDER_ON_NETWORK)),
            (r"Z:\photos", None),
            (r"D:\", None),
        ] {
            assert_eq!(folder_problem(Path::new(folder)), problem, "{folder}");
        }
    }

    #[test]
    fn notes_are_plain_sentences() {
        assert_eq!(scan_note("0;0"), None);
        assert_eq!(scan_note(""), None);
        assert_eq!(scan_note("3;0").as_deref(), Some("略過 3 個無法讀取的檔案"));
        assert_eq!(
            scan_note("2;1").as_deref(),
            Some("只使用前 5,000 張，略過 2 個無法讀取的檔案")
        );
        assert_eq!(scan_note("0;0;0"), None);
        assert_eq!(
            scan_note("0;0;7").as_deref(),
            Some("略過 7 張只在雲端的照片")
        );
    }

    #[test]
    fn long_paths_keep_both_ends() {
        let path = r"D:\備份\很長的資料夾名稱\2024\日本旅行";
        let short = elide_middle(path, |t| t.chars().count() <= 14);
        assert_eq!(short.chars().count(), 14);
        assert!(short.starts_with("D:") && short.ends_with("日本旅行") && short.contains('…'));
        assert_eq!(elide_middle("D:\\a", |_| true), "D:\\a");
        assert_eq!(elide_middle("D:\\a", |_| false), "…");
    }
}
