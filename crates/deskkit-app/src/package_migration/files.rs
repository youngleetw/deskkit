//! 整併過程的檔案操作：每個會改動磁碟的動作都先經過 [`Disk::step`]，測試據此在每一步之前中斷。

#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use deskkit_common::atomic_file::{commit_replace, sibling_with_suffix, write_synced};
use deskkit_common::trust::sha256_hex;
use serde::{Deserialize, Serialize};

/// 一個檔案與它的內容雜湊；`rel` 為相對於資料資料夾、以 `/` 分隔的路徑。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FileRecord {
    /// 相對路徑
    pub rel: String,
    /// 內容的 SHA-256
    pub sha256: String,
}

/// 整併做不下去的那一個檔案（附在錯誤裡，供日誌與系統匣訊息說明原因）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileIssue {
    /// 完整路徑
    pub path: PathBuf,
    /// 正被其他程式使用（例如備份或同步軟體）；否則是權限、損壞等其他原因
    pub in_use: bool,
}

impl std::fmt::Display for FileIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let why = if self.in_use {
            "正被其他程式使用"
        } else {
            "無法讀取或寫入"
        };
        write!(f, "{} {why}", self.path.display())
    }
}

impl std::error::Error for FileIssue {}

/// 在錯誤上註明是哪個檔案；已經註明的不變。
pub fn blame(path: &Path, err: impl Into<anyhow::Error>) -> anyhow::Error {
    // ERROR_SHARING_VIOLATION、ERROR_LOCK_VIOLATION
    const IN_USE: [i32; 2] = [32, 33];
    let err = err.into();
    if err.downcast_ref::<FileIssue>().is_some() {
        return err;
    }
    let in_use = err
        .chain()
        .filter_map(|cause| cause.downcast_ref::<io::Error>())
        .filter_map(io::Error::raw_os_error)
        .any(|code| IN_USE.contains(&code));
    err.context(FileIssue {
        path: path.to_path_buf(),
        in_use,
    })
}

/// 每個改動磁碟的步驟之前呼叫（參數為步驟名稱）；回傳錯誤代表這一步失敗。
pub type StepHook<'a> = &'a dyn Fn(&str) -> io::Result<()>;

/// 資料資料夾上的檔案操作。
pub struct Disk<'a> {
    /// 資料資料夾
    pub root: &'a Path,
    /// 步驟掛鉤（正式執行時永遠成功）
    pub hook: StepHook<'a>,
}

/// 讀檔；不存在時為 `None`，其他錯誤照實回傳（不可把「讀不到」當成「沒有」）。
pub fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(blame(path, err)),
    }
}

/// 一個資料夾的檔案清單。
#[derive(Debug, Default)]
pub struct Listing {
    /// 檔案的相對路徑（已排序）
    pub files: Vec<String>,
    /// 無法列出的項目（檔名無法表示、沒有權限…）
    pub skipped: Vec<String>,
}

/// 列出 `dir` 下所有檔案（相對於 `root`、已排序）；資料夾不存在時為空。連結與其他特殊項目不跟隨。
/// 個別項目列不出來時記在 `skipped`，不影響其他項目。
pub fn list_available(root: &Path, dir: &str) -> Listing {
    fn walk(path: &Path, rel: &str, out: &mut Listing) {
        let Ok(entries) = fs::read_dir(path) else {
            out.skipped.push(rel.to_string());
            return;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                out.skipped.push(rel.to_string());
                continue;
            };
            let raw = entry.file_name();
            let child = format!("{rel}/{}", raw.to_string_lossy());
            match entry.file_type() {
                Ok(_) if raw.to_str().is_none() => out.skipped.push(child),
                Ok(kind) if kind.is_dir() => walk(&entry.path(), &child, out),
                Ok(kind) if kind.is_file() => out.files.push(child),
                Ok(_) => {}
                Err(_) => out.skipped.push(child),
            }
        }
    }
    let path = root.join(dir);
    let mut out = Listing::default();
    // 「不存在」以外的錯誤交給 `walk` 記錄
    if path.try_exists().unwrap_or(true) {
        walk(&path, dir, &mut out);
    }
    out.files.sort();
    out.skipped.sort();
    out.skipped.dedup();
    out
}

/// 同 [`list_available`]，但任何一項列不出來就是錯誤（要搬移的資料不可遺漏）。
pub fn list_files(root: &Path, dir: &str) -> Result<Vec<String>> {
    let listing = list_available(root, dir);
    match listing.skipped.first() {
        None => Ok(listing.files),
        Some(rel) => {
            let path = root.join(rel);
            // 再列一次只為了取得原因
            let reason = fs::read_dir(&path)
                .err()
                .filter(|err| err.kind() != io::ErrorKind::NotFound)
                .unwrap_or_else(|| io::Error::other("檔名無法表示或列不出來"));
            Err(blame(&path, reason))
        }
    }
}

/// 取消唯讀屬性（唯讀的檔案不能被取代或刪除）。不存在時不做事。
pub fn make_writable(path: &Path) -> io::Result<()> {
    let Ok(meta) = fs::metadata(path) else {
        return Ok(());
    };
    let mut permissions = meta.permissions();
    if !permissions.readonly() {
        return Ok(());
    }
    // 只在 Windows 執行：這只清除唯讀屬性，不改變存取權限
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(path, permissions)
}

impl Disk<'_> {
    /// 相對路徑對應的實際路徑。
    pub fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// 執行一個會改動磁碟的步驟。
    pub fn step<T>(&self, name: &str, action: impl FnOnce() -> io::Result<T>) -> Result<T> {
        (self.hook)(name)
            .and_then(|()| action())
            .with_context(|| format!("整併步驟失敗：{name}"))
    }

    /// 讀檔（必須存在）。
    pub fn read(&self, rel: &str) -> Result<Vec<u8>> {
        let path = self.path(rel);
        fs::read(&path).map_err(|err| blame(&path, err))
    }

    /// 原子寫入：暫存檔（落盤）→ 取代 → 讀回比對。
    pub fn write(&self, rel: &str, bytes: &[u8]) -> Result<()> {
        let path = self.path(rel);
        let tmp = sibling_with_suffix(&path, ".tmp");
        self.step(&format!("write {rel}"), || {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            write_synced(&tmp, bytes)
        })?;
        self.step(&format!("commit {rel}"), || {
            make_writable(&path)?;
            commit_replace(&tmp, &path)
        })
        .map_err(|err| blame(&path, err))?;
        if self.read(rel)? != bytes {
            bail!("{rel} 寫入後的內容不一致");
        }
        Ok(())
    }

    /// 同 [`Self::write`]，但目標必須不存在（絕不覆寫別的資料）。
    pub fn write_new(&self, rel: &str, bytes: &[u8]) -> Result<()> {
        if self
            .path(rel)
            .try_exists()
            .with_context(|| format!("檢查 {rel} 失敗"))?
        {
            bail!("{rel} 已存在，不覆寫");
        }
        self.write(rel, bytes)
    }

    /// 刪除檔案（不存在也算成功）。
    pub fn remove(&self, rel: &str) -> Result<()> {
        self.step(&format!("remove {rel}"), || {
            let path = self.path(rel);
            make_writable(&path)?;
            match fs::remove_file(path) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
                _ => Ok(()),
            }
        })
        .map_err(|err| blame(&self.path(rel), err))
    }

    /// 讓一個不再使用的檔案離開原位：內容仍是 `known` 的副本就刪除；內容不同（之後又改過，或沒有
    /// 別的地方留著它）則移到備份資料夾的 `superseded`，不刪除使用者的內容。
    pub fn retire(&self, rel: &str, known: Option<&FileRecord>, backup_rel: &str) -> Result<()> {
        let is_tmp = Path::new(rel)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("tmp"));
        let Some(bytes) = read_optional(&self.path(rel))? else {
            return Ok(());
        };
        let sha = sha256_hex(&bytes);
        if !is_tmp && known.is_none_or(|record| record.sha256 != sha) {
            let kept = format!(
                "{backup_rel}/superseded/{}/{rel}",
                &sha[..12.min(sha.len())]
            );
            if read_optional(&self.path(&kept))?.as_deref() != Some(bytes.as_slice()) {
                self.write(&kept, &bytes)?;
            }
        }
        self.remove(rel)
    }

    /// `rel` 是整併前的檔案：刪除前先確認備份裡的那一份完好，不見了或不同就補寫一份。
    pub fn ensure_backed_up(&self, record: &FileRecord, backup_rel: &str) -> Result<()> {
        let live = read_optional(&self.path(&record.rel))?;
        let Some(live) = live.filter(|bytes| sha256_hex(bytes) == record.sha256) else {
            return Ok(());
        };
        let copy = format!("{backup_rel}/{}", record.rel);
        let intact = read_optional(&self.path(&copy))
            .ok()
            .flatten()
            .is_some_and(|bytes| bytes == live);
        if intact {
            return Ok(());
        }
        self.write(&copy, &live)
    }

    /// 由內而外刪除空資料夾；還有檔案的留著。每個資料夾是一個步驟。
    pub fn remove_empty_dirs(&self, rel: &str) -> Result<()> {
        let path = self.path(rel);
        if !path.is_dir() {
            return Ok(());
        }
        for entry in fs::read_dir(&path).with_context(|| format!("列出 {rel} 失敗"))? {
            let entry = entry.with_context(|| format!("列出 {rel} 失敗"))?;
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if let Some(name) = entry.file_name().to_str() {
                    self.remove_empty_dirs(&format!("{rel}/{name}"))?;
                }
            }
        }
        self.step(&format!("rmdir {rel}"), || match fs::remove_dir(&path) {
            Err(err) if err.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
            other => other,
        })
    }

    /// 刪除一個由整併自己寫出的資料夾（逐檔，每個檔案是一個步驟）。
    pub fn remove_tree(&self, rel: &str) -> Result<()> {
        for file in list_available(self.root, rel).files {
            self.remove(&file)?;
        }
        self.remove_empty_dirs(rel)
    }
}
