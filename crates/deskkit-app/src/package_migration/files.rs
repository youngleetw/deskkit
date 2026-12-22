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
        Err(err) => Err(err).with_context(|| format!("讀取 {} 失敗", path.display())),
    }
}

/// 列出 `dir` 下所有檔案（相對於 `root`、已排序）；資料夾不存在時為空。連結與其他特殊項目不跟隨。
pub fn list_files(root: &Path, dir: &str) -> Result<Vec<String>> {
    fn walk(path: &Path, rel: &str, out: &mut Vec<String>) -> io::Result<()> {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "unsupported file name"))?;
            let child = format!("{rel}/{name}");
            let kind = entry.file_type()?;
            if kind.is_dir() {
                walk(&entry.path(), &child, out)?;
            } else if kind.is_file() {
                out.push(child);
            }
        }
        Ok(())
    }
    let path = root.join(dir);
    let mut out = Vec::new();
    if path
        .try_exists()
        .with_context(|| format!("檢查 {dir} 失敗"))?
    {
        walk(&path, dir, &mut out).with_context(|| format!("列出 {dir} 失敗"))?;
    }
    out.sort();
    Ok(out)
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
        fs::read(self.path(rel)).with_context(|| format!("讀取 {rel} 失敗"))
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
        self.step(&format!("commit {rel}"), || commit_replace(&tmp, &path))?;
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
            match fs::remove_file(self.path(rel)) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
                _ => Ok(()),
            }
        })
    }

    /// 讓一個不再使用的檔案離開原位：內容仍是 `known` 的副本就刪除；內容不同（之後又改過）
    /// 則移到備份資料夾的 `superseded`，不刪除使用者的內容。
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

    /// 由內而外刪除空資料夾；還有檔案的留著。
    pub fn remove_empty_dirs(&self, rel: &str) -> Result<()> {
        fn walk(path: &Path) -> io::Result<()> {
            for entry in fs::read_dir(path)? {
                let entry = entry?;
                if entry.file_type()?.is_dir() {
                    walk(&entry.path())?;
                }
            }
            match fs::remove_dir(path) {
                Err(err) if err.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
                other => other,
            }
        }
        let path = self.path(rel);
        if !path.is_dir() {
            return Ok(());
        }
        self.step(&format!("rmdir {rel}"), || walk(&path))
    }
}
