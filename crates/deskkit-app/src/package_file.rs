//! `.dkwidget` 單檔小工具套件（`FP-33`）：解到暫存資料夾後交給既有的資料夾安裝流程，以及
//! `deskkit-app --install <檔案>` 的收件匣（第二個實例把路徑交給正在執行的實例）。
//!
//! 威脅模型見 `docs/THREAT_MODEL_UPDATE.md` 第 3 節。`.dkwidget` 根目錄只能有 `manifest.toml` 與
//! `widget.wasm`（與「選擇資料夾…」的散佈格式相同；`.cwasm` 是原生碼，一律不接受）。

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use deskkit_common::archive::{ArchiveError, ArchiveLimits, extract_file_to_new_dir};
use deskkit_common::package::{PACKAGE_MANIFEST_FILE, PACKAGE_WASM_FILE};
use deskkit_common::ui_copy;

/// 單檔套件的副檔名（不含點）。
pub const PACKAGE_FILE_EXTENSION: &str = "dkwidget";
/// 收件匣的請求超過這個時間就丟棄（例如上次執行時當機留下的）。
const INBOX_MAX_AGE: Duration = Duration::from_secs(10 * 60);
/// 收件匣單一請求檔的大小上限（只放一個路徑）。
const INBOX_MAX_BYTES: u64 = 8 * 1024;

/// 路徑是否為 `.dkwidget` 檔（不分大小寫，只看副檔名）。
#[must_use]
pub fn is_package_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(PACKAGE_FILE_EXTENSION))
}

/// 是否為網路位置（`\\server\share`、`\\?\UNC\…`；`WebDAV` 也走 UNC）。這類路徑的檔案系統呼叫可能卡住
/// 數十秒，一律不在視窗執行緒存取，並請使用者先複製到本機。對應的網路磁碟機代號（例如 `Z:`）無法
/// 不經系統呼叫判斷，仍視為本機路徑（解開在背景執行）。
#[must_use]
pub fn is_network_path(path: &Path) -> bool {
    let text = path
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    if text.starts_with(r"\\?\unc\") || text.starts_with(r"\\.\unc\") {
        return true;
    }
    if text.starts_with(r"\\?\") || text.starts_with(r"\\.\") {
        return false;
    }
    text.starts_with(r"\\")
}

/// 解開的暫存套件資料夾：`Drop` 時整個刪除（安裝完成、取消或審閱失敗都一樣）。
#[derive(Debug)]
pub struct StagedPackage {
    dir: PathBuf,
}

impl StagedPackage {
    /// 解開後的套件資料夾（含 `manifest.toml` 與 `widget.wasm`）。
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for StagedPackage {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.dir) {
            if err.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(error = %err, dir = %self.dir.display(), "無法刪除套件暫存資料夾");
            }
        }
    }
}

fn unique_suffix() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{}-{nanos:x}", std::process::id())
}

/// 給使用者看的解壓縮失敗原因。
fn archive_error_zh(err: &ArchiveError) -> String {
    match err {
        ArchiveError::ArchiveTooLarge { .. }
        | ArchiveError::EntryTooLarge { .. }
        | ArchiveError::TotalTooLarge { .. }
        | ArchiveError::TooManyEntries { .. } => ui_copy::PACKAGE_FILE_TOO_LARGE,
        ArchiveError::UnsafeName { .. } | ArchiveError::Link(_) | ArchiveError::Duplicate(_) => {
            ui_copy::PACKAGE_FILE_UNSAFE
        }
        ArchiveError::Io(_) | ArchiveError::DestinationExists(_) => ui_copy::PACKAGE_FILE_IO,
        _ => ui_copy::PACKAGE_FILE_CORRUPT,
    }
    .to_string()
}

/// 確認解開的內容只有 `manifest.toml` 與 `widget.wasm` 兩個檔案（不接受任何資料夾項目，與
/// `wgt install` 相同）。`entries` 為 `(路徑, 是否為資料夾)`。
fn check_package_layout(entries: &[(String, bool)]) -> Result<(), String> {
    let has = |name: &str| entries.iter().any(|(p, dir)| !dir && p == name);
    if let Some((extra, _)) = entries.iter().find(|(p, dir)| {
        *dir || (p.as_str() != PACKAGE_MANIFEST_FILE && p.as_str() != PACKAGE_WASM_FILE)
    }) {
        return Err(ui_copy::PACKAGE_FILE_EXTRA.replace("{name}", extra));
    }
    if !has(PACKAGE_MANIFEST_FILE) || !has(PACKAGE_WASM_FILE) {
        return Err(ui_copy::PACKAGE_FILE_MISSING.to_string());
    }
    Ok(())
}

/// 把 `.dkwidget` 解到 `staging_root` 下全新的資料夾並檢查內容配置。
///
/// # Errors
/// 不是 `.dkwidget`、壓縮檔不合法或不安全、內容不是 `manifest.toml` + `widget.wasm` 時回傳中文原因。
pub fn stage_package_file(file: &Path, staging_root: &Path) -> Result<StagedPackage, String> {
    if !is_package_file(file) {
        return Err(ui_copy::PACKAGE_FILE_WRONG_TYPE.to_string());
    }
    fs::create_dir_all(staging_root).map_err(|err| {
        tracing::warn!(error = %err, "無法建立套件暫存資料夾");
        ui_copy::PACKAGE_FILE_NO_STAGING.to_string()
    })?;
    let dir = staging_root.join(format!("pkg-{}", unique_suffix()));
    let entries =
        extract_file_to_new_dir(file, &dir, &ArchiveLimits::WIDGET_PACKAGE).map_err(|err| {
            tracing::warn!(error = %err, file = %file.display(), "拒絕 .dkwidget 套件檔");
            archive_error_zh(&err)
        })?;
    let staged = StagedPackage { dir };
    let listed: Vec<(String, bool)> = entries.into_iter().map(|e| (e.path, e.is_dir)).collect();
    check_package_layout(&listed)?;
    Ok(staged)
}

/// 把 `--install <檔案>` 的請求寫入收件匣（只寫絕對路徑；之後由正在執行的實例讀取並刪除）。
///
/// # Errors
/// 檔案不存在、不是 `.dkwidget` 或寫入失敗時回傳中文原因。
pub fn write_install_request(inbox: &Path, file: &Path) -> Result<(), String> {
    let absolute = std::path::absolute(file).unwrap_or_else(|_| file.to_path_buf());
    // 網路位置先擋下（之後的 `is_file` 在離線的分享上可能卡住數十秒）
    if is_network_path(&absolute) {
        return Err(ui_copy::PACKAGE_FILE_NETWORK_PATH.to_string());
    }
    if !absolute.is_file() || !is_package_file(&absolute) {
        return Err(
            ui_copy::PACKAGE_FILE_NOT_FOUND.replace("{path}", &absolute.display().to_string())
        );
    }
    fs::create_dir_all(inbox).map_err(|e| format!("無法建立收件匣：{e}"))?;
    let path = inbox.join(format!("install-{}.txt", unique_suffix()));
    deskkit_common::atomic_file::write_synced(&path, absolute.to_string_lossy().as_bytes())
        .map_err(|e| format!("無法寫入安裝要求：{e}"))
}

/// 收件匣的請求檔名：`install-<隨機>.txt`。
fn is_request_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("install-")
        && Path::new(&lower)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
}

/// 收件匣是否有尚未處理的請求（啟動時決定要不要開啟管理中心；只算 `install-*.txt` 檔案）。
#[must_use]
pub fn has_install_request(inbox: &Path) -> bool {
    fs::read_dir(inbox).is_ok_and(|it| {
        it.filter_map(Result::ok).any(|e| {
            e.file_type().is_ok_and(|t| t.is_file())
                && is_request_name(&e.file_name().to_string_lossy())
        })
    })
}

/// 讀出收件匣中最新、仍有效的一個請求，並刪除收件匣內所有請求（同一時間只顯示一個同意面板）。
#[must_use]
pub fn take_install_request(inbox: &Path) -> Option<PathBuf> {
    let now = SystemTime::now();
    let mut newest: Option<(SystemTime, PathBuf)> = None;
    for entry in fs::read_dir(inbox).ok()?.filter_map(Result::ok) {
        let path = entry.path();
        let is_file = entry.file_type().is_ok_and(|t| t.is_file());
        if !is_file || !is_request_name(&entry.file_name().to_string_lossy()) {
            // 收件匣只應有請求檔：其他東西（資料夾、別的檔案）一律清掉，不再讓管理中心一直被開啟
            let _ = if is_file {
                fs::remove_file(&path)
            } else {
                fs::remove_dir_all(&path)
            };
            continue;
        }
        let candidate = read_request(&path, now);
        let _ = fs::remove_file(&path);
        if let Some((when, target)) = candidate {
            if newest.as_ref().is_none_or(|(t, _)| when > *t) {
                newest = Some((when, target));
            }
        }
    }
    newest.map(|(_, path)| path)
}

/// 讀一個請求檔：太大、太舊、內容不是存在的 `.dkwidget` 一律忽略。
fn read_request(path: &Path, now: SystemTime) -> Option<(SystemTime, PathBuf)> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > INBOX_MAX_BYTES {
        return None;
    }
    let modified = meta.modified().ok()?;
    if now.duration_since(modified).unwrap_or_default() > INBOX_MAX_AGE {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let target = PathBuf::from(text.trim());
    // 網路位置不在這裡 stat（會卡住視窗執行緒），交給審閱時以白話訊息拒絕
    (target.is_absolute()
        && is_package_file(&target)
        && (is_network_path(&target) || target.is_file()))
    .then_some((modified, target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskkit_common::archive::write_zip;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("deskkit-pkgfile-{tag}-{}", unique_suffix()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_inbox_counts_only_request_files_and_clears_everything_else() {
        let root = temp_root("inbox-junk");
        let inbox = root.join("inbox");
        fs::create_dir_all(inbox.join("install-folder.txt")).unwrap();
        fs::write(inbox.join("desktop.ini"), "junk").unwrap();
        assert!(!has_install_request(&inbox), "junk is not a request");
        assert!(take_install_request(&inbox).is_none());
        assert_eq!(fs::read_dir(&inbox).unwrap().count(), 0, "junk removed");
        // 網路位置的請求被擋下（不去碰那個路徑）
        let err =
            write_install_request(&inbox, Path::new(r"\\server\share\a.dkwidget")).unwrap_err();
        assert_eq!(err, ui_copy::PACKAGE_FILE_NETWORK_PATH);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn network_paths_are_recognized_without_touching_the_file_system() {
        for path in [
            r"\\server\share\clock.dkwidget",
            r"\\?\UNC\server\share\clock.dkwidget",
            r"\\.\UNC\server\share\clock.dkwidget",
            "//server/share/clock.dkwidget",
            r"\\webdav.example.com@SSL\DavWWWRoot\clock.dkwidget",
        ] {
            assert!(is_network_path(Path::new(path)), "{path}");
        }
        for path in [
            r"C:\Users\me\Downloads\clock.dkwidget",
            r"\\?\C:\Users\me\clock.dkwidget",
            "relative\\clock.dkwidget",
        ] {
            assert!(!is_network_path(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn staging_accepts_exactly_manifest_and_wasm_and_cleans_up_on_drop() {
        let root = temp_root("ok");
        let file = root.join("hello.DKWIDGET");
        let zip = write_zip(&[("manifest.toml", b"[widget]"), ("widget.wasm", b"\0asm")]).unwrap();
        fs::write(&file, zip).unwrap();
        let staged = stage_package_file(&file, &root.join("staging")).unwrap();
        let dir = staged.dir().to_path_buf();
        assert_eq!(fs::read(dir.join("widget.wasm")).unwrap(), b"\0asm");
        drop(staged);
        assert!(
            !dir.exists(),
            "staging folder is removed when the review ends"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn staging_rejects_extra_files_missing_files_and_hostile_archives() {
        let root = temp_root("bad");
        let staging = root.join("staging");
        for (name, entries) in [
            (
                "cwasm",
                vec![
                    ("manifest.toml", b"x".as_slice()),
                    ("widget.wasm", b"x".as_slice()),
                    ("widget.cwasm", b"native".as_slice()),
                ],
            ),
            ("missing", vec![("manifest.toml", b"x".as_slice())]),
            (
                "nested",
                vec![
                    ("pkg/manifest.toml", b"x".as_slice()),
                    ("pkg/widget.wasm", b"x".as_slice()),
                ],
            ),
        ] {
            let file = root.join(format!("{name}.dkwidget"));
            fs::write(&file, write_zip(&entries).unwrap()).unwrap();
            assert!(stage_package_file(&file, &staging).is_err(), "{name}");
        }
        // 資料夾項目（`assets/`）：以同長度的名稱產生後改寫成資料夾名稱
        let mut with_dir = write_zip(&[
            ("manifest.toml", b"x".as_slice()),
            ("widget.wasm", b"x".as_slice()),
            ("assetsX", b"".as_slice()),
        ])
        .unwrap();
        let mut replaced = 0;
        for i in 0..with_dir.len().saturating_sub(7) {
            if &with_dir[i..i + 7] == b"assetsX" {
                with_dir[i + 6] = b'/';
                replaced += 1;
            }
        }
        assert_eq!(replaced, 2, "local and central names");
        let dir_file = root.join("directory.dkwidget");
        fs::write(&dir_file, with_dir).unwrap();
        let err = stage_package_file(&dir_file, &staging).unwrap_err();
        assert!(err.contains("assets"), "{err}");
        // 不是 zip、副檔名不對
        let garbage = root.join("garbage.dkwidget");
        fs::write(&garbage, b"definitely not a zip").unwrap();
        assert!(stage_package_file(&garbage, &staging).is_err());
        let wrong_ext = root.join("widget.zip");
        fs::write(&wrong_ext, b"x").unwrap();
        assert!(stage_package_file(&wrong_ext, &staging).is_err());
        // 任何失敗都不留下暫存內容
        let leftovers = fs::read_dir(&staging).map_or(0, Iterator::count);
        assert_eq!(leftovers, 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn inbox_round_trip_keeps_only_the_newest_valid_request() {
        let root = temp_root("inbox");
        let inbox = root.join("inbox");
        let first = root.join("a.dkwidget");
        let second = root.join("b.dkwidget");
        fs::write(&first, b"x").unwrap();
        fs::write(&second, b"x").unwrap();
        assert!(!has_install_request(&inbox));
        write_install_request(&inbox, &first).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        write_install_request(&inbox, &second).unwrap();
        // 不存在的檔案與非 .dkwidget 不寫入
        assert!(write_install_request(&inbox, &root.join("missing.dkwidget")).is_err());
        assert!(write_install_request(&inbox, &root.join("inbox")).is_err());
        // 手動放入的無效請求被忽略
        fs::write(inbox.join("junk.txt"), "C:\\Windows\\notepad.exe").unwrap();
        assert!(has_install_request(&inbox));
        assert_eq!(take_install_request(&inbox), Some(second));
        assert!(!has_install_request(&inbox), "all requests are consumed");
        assert_eq!(take_install_request(&inbox), None);
        let _ = fs::remove_dir_all(root);
    }
}
