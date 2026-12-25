//! 清單的本機快取（`%LOCALAPPDATA%\DeskKit\store`）：`index.json`、`index.json.sig` 與 `state.json`。
//!
//! 清單每次讀出都重新驗簽；`state.json` 記住看過的最大序號與所有撤銷，清單檔壞掉或被刪除時仍然有效。

#![forbid(unsafe_code)]

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use deskkit_common::atomic_file::{backup_path, write_atomic};
use deskkit_common::store_index::{
    MAX_INDEX_BYTES, RevocationSet, RevocationUpdate, SIGNATURE_BYTES, StoreConfig, StoreIndex,
    open_index,
};
use serde::{Deserialize, Serialize};

use super::HostVersions;

const INDEX_FILE: &str = "index.json";
const SIGNATURE_FILE: &str = "index.json.sig";
const STATE_FILE: &str = "state.json";
/// 狀態檔的大小上限（撤銷的聯集會隨時間變長）。
const MAX_STATE_BYTES: usize = 16 * 1024 * 1024;
/// `ETag` 的長度上限；太長或含奇怪字元的不保存。
const MAX_ETAG_BYTES: usize = 256;

/// 清單以外要記住的狀態。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// 看過的最大序號（含小工具清單被拒絕的索引）
    highest_sequence: u64,
    /// 快取中清單的序號
    listed_sequence: u64,
    /// 快取中清單的 `ETag`
    etag: String,
    /// 上次確認清單是最新的時間（UNIX 秒）
    checked_unix: u64,
    /// 看過的所有撤銷
    revocations: RevocationSet,
}

/// 目前手上有的清單與撤銷。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreSnapshot {
    /// 最近一份通過檢查的清單
    pub index: Option<StoreIndex>,
    state: State,
}

impl StoreSnapshot {
    /// 看過的所有撤銷。
    #[must_use]
    pub const fn revocations(&self) -> &RevocationSet {
        &self.state.revocations
    }

    /// 上次確認清單是最新的時間（UNIX 秒；沒有清單時為 0）。
    #[must_use]
    pub const fn checked_unix(&self) -> u64 {
        if self.index.is_some() {
            self.state.checked_unix
        } else {
            0
        }
    }

    pub(super) fn etag(&self) -> Option<&str> {
        Some(self.state.etag.as_str()).filter(|etag| !etag.is_empty())
    }

    pub(super) const fn highest_sequence(&self) -> u64 {
        self.state.highest_sequence
    }

    pub(super) fn mark_checked(&mut self, now_unix: u64) {
        self.state.checked_unix = now_unix;
    }

    /// 記下一份簽章與序號都正確的索引（不論它的小工具清單是否被接受）。
    pub(super) fn note_index(&mut self, sequence: u64, revocations: RevocationUpdate) {
        self.state.highest_sequence = self.state.highest_sequence.max(sequence);
        self.state.revocations.apply(revocations);
    }

    /// 換上一份新的清單。
    pub(super) fn accept(&mut self, index: StoreIndex, etag: Option<String>, now_unix: u64) {
        self.state.listed_sequence = index.sequence;
        self.state.etag = etag.filter(|e| is_plain_etag(e)).unwrap_or_default();
        self.state.checked_unix = now_unix;
        self.index = Some(index);
    }
}

fn is_plain_etag(etag: &str) -> bool {
    etag.len() <= MAX_ETAG_BYTES && etag.bytes().all(|b| b.is_ascii_graphic())
}

/// 快取資料夾。
#[derive(Debug, Clone)]
pub struct StoreCache {
    dir: PathBuf,
}

impl StoreCache {
    /// `data_dir` 為 `%LOCALAPPDATA%\DeskKit`；只在需要寫入時才建立資料夾。
    #[must_use]
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join("store"),
        }
    }

    /// 快取資料夾的位置。
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 讀出快取（不連網）：清單重新驗簽，序號必須與記錄的相同；不合就當作沒有清單。
    #[must_use]
    pub fn load(&self, config: &StoreConfig, versions: &HostVersions) -> StoreSnapshot {
        let mut state = self.load_state();
        let index = self.load_index(config, versions, &mut state);
        StoreSnapshot { index, state }
    }

    /// 只讀出看過的撤銷（啟動時、載入任何小工具之前使用；不讀清單，也不連網）。
    #[must_use]
    pub fn load_revocations(&self) -> RevocationSet {
        self.load_state().revocations
    }

    fn load_index(
        &self,
        config: &StoreConfig,
        versions: &HostVersions,
        state: &mut State,
    ) -> Option<StoreIndex> {
        let bytes = read_limited(&self.dir.join(INDEX_FILE), MAX_INDEX_BYTES)?;
        let signature = read_limited(&self.dir.join(SIGNATURE_FILE), SIGNATURE_BYTES)?;
        let opened = open_index(
            config,
            &bytes,
            &signature,
            state.listed_sequence,
            &versions.host,
            &versions.wit,
        )
        .map_err(|err| tracing::warn!(error = %err, "快取的社群清單不能使用"))
        .ok()?;
        // 狀態檔遺失，或寫完清單還沒寫狀態就中斷：由簽過的清單補回。已經記過的不再套用，否則較新的索引
        // 取消的撤銷會被舊清單帶回來
        if opened.sequence > state.highest_sequence {
            state.highest_sequence = opened.sequence;
            state.revocations.apply(opened.revocations);
        }
        opened.listing.ok()
    }

    fn load_state(&self) -> State {
        let path = self.dir.join(STATE_FILE);
        [path.clone(), backup_path(&path)]
            .iter()
            .filter_map(|path| read_limited(path, MAX_STATE_BYTES))
            .find_map(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// 寫入清單與簽章；成功時為 `true`。
    pub(super) fn save_index(&self, bytes: &[u8], signature: &[u8]) -> bool {
        self.write(INDEX_FILE, bytes, false) && self.write(SIGNATURE_FILE, signature, false)
    }

    /// 寫入狀態（保留一份備份）。
    pub(super) fn save_state(&self, snapshot: &StoreSnapshot) {
        match serde_json::to_vec(&snapshot.state) {
            Ok(bytes) => {
                self.write(STATE_FILE, &bytes, true);
            }
            Err(err) => tracing::warn!(error = %err, "無法寫出社群清單的狀態"),
        }
    }

    fn write(&self, name: &str, bytes: &[u8], keep_backup: bool) -> bool {
        let result = fs::create_dir_all(&self.dir)
            .and_then(|()| write_atomic(&self.dir.join(name), bytes, keep_backup));
        if let Err(err) = &result {
            tracing::warn!(error = %err, name, "無法寫入社群清單的快取");
        }
        result.is_ok()
    }
}

/// 讀檔；不存在、讀不到或超過上限時為 `None`。
pub(super) fn read_limited(path: &Path, max_bytes: usize) -> Option<Vec<u8>> {
    let file = fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= max_bytes).then_some(bytes)
}
