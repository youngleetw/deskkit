//! 列出資料夾裡的照片（背景執行緒）。只讀目錄與檔頭，不寫入、不複製。

#![forbid(unsafe_code)]

use std::fs::{self, DirEntry, Metadata};
use std::io::{ErrorKind, Read};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use deskkit_common::photo_folder::{MAX_PHOTOS, needs_download, needs_listing};
use deskkit_render::photo_exif::{EXIF_HEAD_BYTES, read_exif};

use super::order::{Order, natural_cmp};
use super::root::local_folder;

/// 子資料夾最多往下幾層。
const MAX_DEPTH: usize = 4;
/// 單一檔案的大小上限。
const MAX_FILE_BYTES: u64 = 80 * 1024 * 1024;
/// 依日期排序時讀檔頭的時間上限；超過後其餘檔案用修改時間。
const EXIF_BUDGET: Duration = Duration::from_millis(1_200);
/// 一次最多看幾個目錄項目（誤選整個磁碟時不會看不完）。
const MAX_ENTRIES: usize = 200_000;
/// 一次最多看多久；很慢的磁碟只用已經看到的照片。
const MAX_TIME: Duration = Duration::from_secs(20);

const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;

/// 一張照片。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoFile {
    pub path: PathBuf,
    /// 檔案修改時間（UNIX 秒）
    pub modified: i64,
}

/// 掃描結果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    pub files: Vec<PhotoFile>,
    /// 資料夾本身的修改時間；改變時重新掃描
    pub folder_modified: Option<SystemTime>,
    /// 太大而略過的檔案數
    pub skipped: usize,
    /// 只在雲端、不在這台電腦上而略過的照片數（讀取會觸發下載）
    pub cloud: usize,
    /// 超過 [`MAX_PHOTOS`] 或看得太久，只用了前面的
    pub limited: bool,
}

/// 掃描失敗的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanError {
    Missing,
    Denied,
}

impl From<std::io::Error> for ScanError {
    fn from(err: std::io::Error) -> Self {
        if err.kind() == ErrorKind::PermissionDenied {
            Self::Denied
        } else {
            Self::Missing
        }
    }
}

/// 要掃描的資料夾與方式。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Source {
    pub folder: PathBuf,
    pub order: Order,
    pub subfolders: bool,
}

/// 資料夾目前的修改時間；打不開或不能用時回傳原因。
pub fn folder_time(folder: &Path) -> Result<Option<SystemTime>, ScanError> {
    modified_time(&local_folder(folder)?)
}

fn modified_time(folder: &Path) -> Result<Option<SystemTime>, ScanError> {
    let meta = fs::metadata(folder)?;
    if !meta.is_dir() {
        return Err(ScanError::Missing);
    }
    Ok(meta.modified().ok())
}

/// 列出並排序；每次都先確認資料夾可以用（見 [`local_folder`]）。
pub fn scan(source: &Source) -> Result<Listing, ScanError> {
    let folder = local_folder(&source.folder)?;
    let (mut out, _) = walk(
        folder,
        source.subfolders,
        MAX_ENTRIES,
        Instant::now() + MAX_TIME,
    )?;
    sort(&mut out.files, source.order);
    Ok(out)
}

/// 逐層列出；到了 `max_entries` 或 `deadline` 就整個停下。另外回傳打開了幾個資料夾。
fn walk(
    folder: PathBuf,
    subfolders: bool,
    max_entries: usize,
    deadline: Instant,
) -> Result<(Listing, usize), ScanError> {
    let mut out = Listing {
        folder_modified: modified_time(&folder)?,
        ..Listing::default()
    };
    // 先看完上層再往下：有上限時優先使用上層的照片
    let mut level = vec![folder];
    let (mut seen, mut opened) = (0_usize, 0_usize);
    let full = |seen: usize| seen >= max_entries || Instant::now() >= deadline;
    'all: for depth in 0..=MAX_DEPTH {
        let mut below = Vec::new();
        for (i, folder) in level.iter().enumerate() {
            if full(seen) {
                out.limited = true;
                break 'all;
            }
            opened += 1;
            let entries = match fs::read_dir(folder) {
                Ok(entries) => entries,
                // 只有選到的資料夾讀不到才算失敗；子資料夾讀不到就略過
                Err(err) if depth == 0 && i == 0 => return Err(err.into()),
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                if out.limited || full(seen) {
                    out.limited = true;
                    break 'all;
                }
                seen += 1;
                take(&entry, &mut out, &mut below);
            }
        }
        if !subfolders || below.is_empty() {
            break;
        }
        below.sort();
        level = below;
    }
    Ok((out, opened))
}

fn take(entry: &DirEntry, out: &mut Listing, below: &mut Vec<PathBuf>) {
    // Windows 的目錄列舉已帶著這些資料，不會多開一次檔案
    let (Ok(kind), Ok(meta)) = (entry.file_type(), entry.metadata()) else {
        return;
    };
    // 捷徑資料夾（連結、掛接點）不跟著走，避免繞圈或跑到別的地方
    if kind.is_symlink() || meta.file_attributes() & HIDDEN_OR_SYSTEM != 0 {
        return;
    }
    if kind.is_dir() {
        // 內容還沒列到這台電腦的雲端資料夾：打開就會連線，裡面也不會有本機的檔案
        if !needs_listing(meta.file_attributes()) {
            below.push(entry.path());
        }
        return;
    }
    let path = entry.path();
    if !is_photo(&path) {
        return;
    }
    if needs_download(meta.file_attributes()) {
        out.cloud += 1;
        return;
    }
    if meta.len() > MAX_FILE_BYTES {
        out.skipped += 1;
        return;
    }
    if out.files.len() >= MAX_PHOTOS {
        out.limited = true;
        return;
    }
    out.files.push(PhotoFile {
        path,
        modified: modified_secs(&meta),
    });
}

fn modified_secs(meta: &Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// 依副檔名判斷；內容是不是圖片由解碼器決定。
fn is_photo(path: &Path) -> bool {
    const KINDS: [&str; 11] = [
        "jpg", "jpeg", "png", "bmp", "gif", "tif", "tiff", "webp", "heic", "heif", "avif",
    ];
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| KINDS.iter().any(|k| e.eq_ignore_ascii_case(k)))
}

fn sort(files: &mut Vec<PhotoFile>, order: Order) {
    if order == Order::Date {
        let deadline = Instant::now() + EXIF_BUDGET;
        let mut dated: Vec<(i64, PhotoFile)> = std::mem::take(files)
            .into_iter()
            .map(|file| {
                let taken = (Instant::now() < deadline)
                    .then(|| taken_secs(&file.path))
                    .flatten();
                (taken.unwrap_or(file.modified), file)
            })
            .collect();
        dated.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| by_name(&a.1, &b.1)));
        files.extend(dated.into_iter().map(|(_, file)| file));
    } else {
        files.sort_by(by_name);
    }
}

fn by_name(a: &PhotoFile, b: &PhotoFile) -> std::cmp::Ordering {
    natural_cmp(&a.path.to_string_lossy(), &b.path.to_string_lossy())
}

/// JPEG 檔頭的拍攝時間（以 1970 年起的秒數表示，不換時區：只用來排序）。
fn taken_secs(path: &Path) -> Option<i64> {
    let ext = path.extension()?.to_str()?;
    if !(ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg")) {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if needs_download(meta.file_attributes()) {
        return None;
    }
    // 日期幾乎都在最前面；找不到才讀完整個檔頭
    let mut file = fs::File::open(path).ok()?;
    let mut head = vec![0_u8; 4 * 1024];
    let read = file.read(&mut head).ok()?;
    head.truncate(read);
    let mut info = read_exif(&head);
    if info.date.is_none() && read == 4 * 1024 {
        file.take((EXIF_HEAD_BYTES - read) as u64)
            .read_to_end(&mut head)
            .ok()?;
        info = read_exif(&head);
    }
    let (year, month, day) = info.date?;
    Some(days_from_civil(year, month, day) * 86_400 + i64::from(info.seconds))
}

/// 年月日換成 1970-01-01 起的天數。
fn days_from_civil(year: u16, month: u8, day: u8) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(tag: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("deskkit-album-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).expect("temp");
            Self(root)
        }

        fn file(&self, name: &str) {
            let path = self.0.join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("dir");
            }
            fs::write(path, b"x").expect("file");
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(listing: &Listing) -> Vec<String> {
        listing
            .files
            .iter()
            .map(|f| {
                f.path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    #[test]
    fn lists_only_pictures_and_respects_depth() {
        let temp = Temp::new("list");
        for name in [
            "IMG_10.JPG",
            "IMG_9.jpg",
            "note.txt",
            "a/b/c/d/four.png",
            "a/b/c/d/e/five.png",
        ] {
            temp.file(name);
        }
        let mut source = Source {
            folder: temp.0.clone(),
            order: Order::Name,
            subfolders: false,
        };
        assert_eq!(
            names(&scan(&source).expect("scan")),
            ["IMG_9.jpg", "IMG_10.JPG"]
        );
        source.subfolders = true;
        assert_eq!(
            names(&scan(&source).expect("scan")),
            ["four.png", "IMG_9.jpg", "IMG_10.JPG"]
        );
        source.folder = temp.0.join("no such folder");
        assert_eq!(scan(&source), Err(ScanError::Missing));
        source.folder = temp.0.join("note.txt");
        assert_eq!(scan(&source), Err(ScanError::Missing));
        // 網路位置連試都不試（試了會是「找不到」）
        source.folder = PathBuf::from(r"\\127.0.0.1\no-such-share-deskkit");
        assert_eq!(scan(&source), Err(ScanError::Denied));
        assert_eq!(folder_time(&source.folder), Err(ScanError::Denied));
    }

    #[test]
    fn a_linked_folder_on_this_computer_still_works() {
        let temp = Temp::new("link");
        temp.file("real/one.jpg");
        let link = temp.0.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .args([&link, &temp.0.join("real")])
            .output()
            .expect("mklink");
        assert!(made.status.success(), "{made:?}");
        let listing = scan(&Source {
            folder: link,
            ..Source::default()
        });
        assert_eq!(names(&listing.expect("scan")), ["one.jpg"]);
    }

    #[test]
    fn photos_that_are_only_in_the_cloud_are_counted_not_read() {
        let temp = Temp::new("cloud");
        temp.file("here.jpg");
        temp.file("away.jpg");
        let done = std::process::Command::new("attrib")
            .arg("+O")
            .arg(temp.0.join("away.jpg"))
            .status()
            .expect("attrib");
        assert!(done.success());
        let listing = scan(&Source {
            folder: temp.0.clone(),
            ..Source::default()
        })
        .expect("scan");
        assert_eq!(names(&listing), ["here.jpg"]);
        assert_eq!((listing.cloud, listing.skipped), (1, 0));
    }

    #[test]
    fn the_entry_limit_and_the_deadline_stop_everything() {
        let temp = Temp::new("entries");
        for i in 0..20 {
            temp.file(&format!("f{i}/p.jpg"));
        }
        let later = Instant::now() + Duration::from_secs(60);
        // 上層列出 20 個資料夾，再看 5 個檔案就停：其餘 15 個資料夾不會打開
        let (listing, opened) = walk(temp.0.clone(), true, 25, later).expect("walk");
        assert_eq!((opened, listing.files.len(), listing.limited), (6, 5, true));
        let (listing, opened) = walk(temp.0.clone(), true, 1_000, Instant::now()).expect("walk");
        assert_eq!((opened, listing.limited), (0, true));
        let (listing, opened) = walk(temp.0.clone(), true, 1_000, later).expect("walk");
        assert_eq!(
            (opened, listing.files.len(), listing.limited),
            (21, 20, false)
        );
    }

    #[test]
    fn stops_at_the_photo_limit() {
        let temp = Temp::new("limit");
        for i in 0..MAX_PHOTOS + 3 {
            temp.file(&format!("p{i}.jpg"));
        }
        let listing = scan(&Source {
            folder: temp.0.clone(),
            ..Source::default()
        })
        .expect("scan");
        assert_eq!(listing.files.len(), MAX_PHOTOS);
        assert!(listing.limited);
    }

    #[test]
    fn calendar_days_round_trip() {
        for days in [0, 11_016, 19_846, 20_000, -1] {
            let (y, m, d) = deskkit_render::photo_decode::civil_date(days).expect("date");
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }
}
