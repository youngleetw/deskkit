//! 社群小工具在本機保存的兩個小檔：使用者的選擇與「哪些是從社群安裝的」。
//!
//! 檔案不存在或讀不懂時一律回到最保守的狀態：還沒有同意連線、沒有從社群安裝任何小工具。

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use deskkit_common::atomic_file::{backup_path, write_atomic};
use deskkit_common::package::{ExpectedSourceDigests, load_package_source_dir};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::package_file::StagedPackage;

const SETTINGS_FILE: &str = "settings.json";
const INSTALLED_FILE: &str = "installed.json";
const STARTED_FILE: &str = "installing.json";
/// 啟動時仍沒有結果、而且比這更早開始的安裝，不會再完成了（UNIX 秒）。
const STARTED_KEEP_SECS: u64 = 60 * 60;
const MAX_FILE_BYTES: u64 = 1024 * 1024;

fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    if fs::metadata(path).ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn load<T: DeserializeOwned + Default>(dir: &Path, name: &str) -> T {
    let path = dir.join(name);
    read(&path)
        .or_else(|| read(&backup_path(&path)))
        .unwrap_or_default()
}

fn save<T: Serialize>(dir: &Path, name: &str, value: &T) {
    let result = serde_json::to_vec_pretty(value)
        .map_err(std::io::Error::other)
        .and_then(|bytes| {
            fs::create_dir_all(dir)?;
            write_atomic(&dir.join(name), &bytes, true)
        });
    if let Err(err) = result {
        tracing::warn!(error = %err, name, "無法寫入社群小工具的設定");
    }
}

/// 使用者的選擇。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 使用者按過「連線並瀏覽」
    pub browsing_allowed: bool,
    /// 裝了社群小工具時每天檢查一次更新與撤銷
    pub auto_check: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            browsing_allowed: false,
            auto_check: true,
        }
    }
}

impl Settings {
    pub fn load(dir: &Path) -> Self {
        load(dir, SETTINGS_FILE)
    }

    pub fn save(&self, dir: &Path) {
        save(dir, SETTINGS_FILE, self);
    }
}

/// 一個從社群安裝的小工具。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledRecord {
    /// 顯示名稱
    pub name: String,
    /// 版本
    pub version: String,
    /// `manifest.toml` 的 SHA-256（之後被自行安裝的版本取代時不會相同）
    pub manifest_sha256: String,
    /// `widget.wasm` 的 SHA-256
    pub wasm_sha256: String,
}

impl InstalledRecord {
    /// 由已解開並核對過的套件產生。
    pub fn of_staged(staged: &StagedPackage) -> Option<Self> {
        let source = load_package_source_dir(staged.dir()).ok()?;
        let digests = ExpectedSourceDigests::of_source(&source).ok()?;
        Some(Self {
            name: source.manifest.widget.name.clone(),
            version: source.manifest.widget.version.to_string(),
            manifest_sha256: digests.manifest_sha256?,
            wasm_sha256: digests.wasm_sha256?,
        })
    }
}

/// 從社群安裝的小工具（鍵為 ID）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Installed {
    widgets: BTreeMap<String, InstalledRecord>,
}

impl Installed {
    pub fn load(dir: &Path) -> Self {
        load(dir, INSTALLED_FILE)
    }

    pub fn save(&self, dir: &Path) {
        save(dir, INSTALLED_FILE, self);
    }

    pub fn is_empty(&self) -> bool {
        self.widgets.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&InstalledRecord> {
        self.widgets.get(id)
    }

    pub fn insert(&mut self, id: &str, record: InstalledRecord) {
        self.widgets.insert(id.to_string(), record);
    }

    pub fn remove(&mut self, id: &str) -> bool {
        self.widgets.remove(id).is_some()
    }
}

/// 一次開始了、還不知道結果的安裝。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StartedInstall {
    started_unix: u64,
    #[serde(flatten)]
    record: InstalledRecord,
}

/// 開始編譯之前先記下的安裝（鍵為 ID）：`DeskKit` 在安裝途中結束時，下次啟動才知道裝好的是社群的版本。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Started {
    installs: BTreeMap<String, StartedInstall>,
}

impl Started {
    pub fn load(dir: &Path) -> Self {
        load(dir, STARTED_FILE)
    }

    pub fn save(&self, dir: &Path) {
        save(dir, STARTED_FILE, self);
    }

    pub fn insert(&mut self, id: &str, record: InstalledRecord, started_unix: u64) {
        let install = StartedInstall {
            started_unix,
            record,
        };
        self.installs.insert(id.to_string(), install);
    }

    pub fn remove(&mut self, id: &str) -> bool {
        self.installs.remove(id).is_some()
    }

    /// 取出已經完成的：`done` 判斷現在裝著的是不是那一份。
    pub fn take_done(
        &mut self,
        done: impl Fn(&str, &InstalledRecord) -> bool,
    ) -> Vec<(String, InstalledRecord)> {
        let all = std::mem::take(&mut self.installs);
        let (finished, left) = all
            .into_iter()
            .partition(|(id, install)| done(id, &install.record));
        self.installs = left;
        let finished: BTreeMap<String, StartedInstall> = finished;
        let records = finished.into_iter();
        records.map(|(id, install)| (id, install.record)).collect()
    }

    /// 丟掉太早以前開始的；回傳是否有改變。
    pub fn drop_old(&mut self, now_unix: u64) -> bool {
        let before = self.installs.len();
        self.installs
            .retain(|_, install| now_unix.abs_diff(install.started_unix) <= STARTED_KEEP_SECS);
        before != self.installs.len()
    }
}
