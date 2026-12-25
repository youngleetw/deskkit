//! 掃描前確認相簿的資料夾：一定要在這台電腦的磁碟代號底下。
//!
//! - **網路位置（`\\電腦\分享`）與裝置路徑一律不讀**：光是打開，Windows 就會自動向對方登入。
//! - **連線成磁碟代號的網路磁碟可以用**：代號只能由使用者自己在這台電腦建立，設定裡的 `Z:\照片`
//!   指不到使用者沒有連過的電腦。
//! - **捷徑資料夾（junction、符號連結）先看目標再打開**：指到本機磁碟的可以用（很多人把「圖片」
//!   搬到 D 槽）；指到網路或裝置的不行。每次掃描都重新確認，因為捷徑隨時可能被換掉。

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf, Prefix};
use std::{fs, io};

use deskkit_common::photo_folder::is_rejected_folder;

use super::scan::ScanError;

/// 最多跟著幾個捷徑走。
const MAX_LINKS: usize = 16;

/// 可以讀取的實際資料夾（捷徑都已換成目標）。
///
/// # Errors
/// 網路位置、裝置路徑、系統資料夾與相對路徑回傳 [`ScanError::Denied`]，而且完全不會碰到它們。
pub fn local_folder(folder: &Path) -> Result<PathBuf, ScanError> {
    let real = resolve(folder, link_target)?;
    if is_rejected_folder(&real) {
        return Err(ScanError::Denied);
    }
    Ok(real)
}

/// 這一層是捷徑時回傳它的目標；只讀捷徑本身，不會打開目標。
fn link_target(path: &Path) -> io::Result<Option<PathBuf>> {
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        fs::read_link(path).map(Some)
    } else {
        Ok(None)
    }
}

/// 由上往下逐層走，遇到捷徑先檢查目標。
fn resolve(
    folder: &Path,
    link: impl Fn(&Path) -> io::Result<Option<PathBuf>>,
) -> Result<PathBuf, ScanError> {
    let (mut at, mut rest) = split(folder).ok_or(ScanError::Denied)?;
    let mut links = 0;
    while let Some(part) = rest.pop() {
        let next = at.join(part);
        let Some(target) = link(&next)? else {
            at = next;
            continue;
        };
        if is_volume(&target) {
            // 掛接成資料夾的本機磁碟
            at = next;
            continue;
        }
        links += 1;
        if links > MAX_LINKS {
            return Err(ScanError::Denied);
        }
        let (root, mut parts) = split(&at.join(target)).ok_or(ScanError::Denied)?;
        rest.append(&mut parts);
        at = root;
    }
    Ok(at)
}

/// 拆成磁碟根目錄與以下各層（反序，最上層在最後）；不是 `X:\…` 的回傳 `None`。
fn split(path: &Path) -> Option<(PathBuf, Vec<OsString>)> {
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return None;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return None;
    };
    if components.next() != Some(Component::RootDir) {
        return None;
    }
    let mut parts = Vec::new();
    for component in components {
        match component {
            Component::Normal(name) => parts.push(name.to_os_string()),
            Component::ParentDir => {
                parts.pop();
            }
            Component::CurDir => {}
            Component::Prefix(_) | Component::RootDir => return None,
        }
    }
    parts.reverse();
    Some((PathBuf::from(format!("{}:\\", char::from(letter))), parts))
}

/// `\\?\Volume{…}\`：本機的磁碟區。
fn is_volume(target: &Path) -> bool {
    match target.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Verbatim(name) => name.to_string_lossy().starts_with("Volume{"),
            _ => false,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 假的磁碟：列出的是捷徑，其餘都是一般資料夾；記下看過的路徑。
    fn walk(folder: &str, links: &[(&str, &str)]) -> (Result<PathBuf, ScanError>, Vec<String>) {
        let seen = std::cell::RefCell::new(Vec::new());
        let result = resolve(Path::new(folder), |path| {
            let path = path.to_string_lossy().into_owned();
            let target = links.iter().find(|(from, _)| *from == path);
            seen.borrow_mut().push(path);
            Ok(target.map(|(_, to)| PathBuf::from(to)))
        });
        (result, seen.into_inner())
    }

    #[test]
    fn network_and_device_paths_are_refused_without_touching_them() {
        for folder in [
            r"\\203.0.113.5\share",
            "//203.0.113.5/share",
            r"\\?\UNC\203.0.113.5\share",
            r"\\.\UNC\203.0.113.5\share",
            r"\\.\C:\Photos",
            r"\\?\GLOBALROOT\Device\Mup\203.0.113.5\share",
            r"\??\UNC\203.0.113.5\share",
            r"C:Photos",
            r"\Photos",
            "Photos",
            "",
        ] {
            assert_eq!(
                walk(folder, &[]),
                (Err(ScanError::Denied), vec![]),
                "{folder}"
            );
        }
    }

    #[test]
    fn links_are_checked_before_they_are_followed() {
        let ok = |path: &str| Ok(PathBuf::from(path));
        let links = [
            (r"C:\me\Pictures", r"\\?\D:\Pictures"),
            (r"D:\Pictures\near", r"..\Other"),
            (r"D:\Pictures\away", r"\\203.0.113.5\share"),
            (r"D:\Pictures\far", r"\\?\UNC\203.0.113.5\share"),
            (
                r"D:\disk",
                r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\",
            ),
            (r"D:\loop", r"D:\loop"),
        ];
        assert_eq!(
            walk(r"C:\me\Pictures\2024", &links).0,
            ok(r"D:\Pictures\2024")
        );
        assert_eq!(walk(r"C:\me\Pictures\near\a", &links).0, ok(r"D:\Other\a"));
        assert_eq!(walk(r"D:\disk\a", &links).0, ok(r"D:\disk\a"));
        assert_eq!(walk(r"D:\a\..\b\.\c", &links).0, ok(r"D:\b\c"));
        assert_eq!(walk(r"D:\loop\a", &links).0, Err(ScanError::Denied));
        for bad in [r"C:\me\Pictures\away\a", r"C:\me\Pictures\far\a"] {
            let (result, seen) = walk(bad, &links);
            assert_eq!(result, Err(ScanError::Denied));
            assert!(seen.iter().all(|p| !p.starts_with(r"\\")), "{seen:?}");
        }
    }
}
