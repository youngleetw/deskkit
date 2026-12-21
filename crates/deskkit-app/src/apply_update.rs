//! 更新程式（`deskkit-app --apply-update`，`FP-24`）：把已校驗、已解開的新版換進安裝目錄。
//!
//! **由舊版執行檔的暫存複本執行**（`%LOCALAPPDATA%\DeskKit\updates\updater-<pid>\`）：安裝目錄內的
//! 檔案此時都沒有被開啟，整個資料夾才能改名。選這個做法而不是另外產生 `PowerShell` 腳本的理由：
//! 1. 與主程式同一份 Rust 程式碼，替換、回滾與版本檢查都有單元測試（腳本無法在 `cargo test` 驗證）；
//! 2. 不受 `PowerShell` 執行原則、受限語言模式與防毒軟體對隱藏腳本的攔截影響；
//! 3. 不需要額外的檔案或相依，舊版本身就帶著「怎麼換成新版」的邏輯。
//!
//! 流程（威脅模型見 `docs/THREAT_MODEL_UPDATE.md`）：
//! 1. 等正在執行的實例結束（單一實例互斥鎖釋放；最多 [`EXIT_WAIT`]）。
//! 2. 確認安裝目錄屬於 DeskKit（擁有權標記 [`OWNER_MARKER`]），舊的 `.previous` 也必須屬於 DeskKit。
//! 3. 寫入日誌 `updates\swap-state.txt`，並登錄 `HKCU\…\RunOnce` 的 `--recover`：在任何兩步之間斷電，
//!    下次登入時都能把備份還原回來。
//! 4. 安裝目錄改名為 `<安裝目錄>.previous` → 新版移入（跨磁碟時複製）。
//! 5. **先寫入暫定結果**（`updated`）再啟動新版：新版啟動後馬上讀得到「已更新到 v…」。
//! 6. 新版必須在 [`READY_TIMEOUT`] 內寫入就緒標記（主迴圈已開始），之後 [`POST_READY_WATCH`] 內沒有
//!    以錯誤結束才算成功；否則結束新版、還原備份，**先寫入結果再**重新啟動舊版。
//! 7. 換版前把設定與版面複製到 `updates\data-snapshot`（[`snapshot`]）；回滾時一併還原，成功時刪除。
//! 8. 成功後移除日誌與 `RunOnce`。中斷的更新由 [`recovery`] 依日誌收尾。

#![forbid(unsafe_code)]

mod names;
mod recovery;
mod snapshot;
#[cfg(test)]
mod test_support;
mod watch;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use names::SNAPSHOT_DIR_NAME as SNAPSHOT_DIR_PREFIX;
pub use names::*;
pub use recovery::{
    RecoverEnv, RecoverOutcome, StartEnv, StartRecovery, journal_exists, recover, recover_at_start,
};
pub use snapshot::{LEFTOVER_MAX_AGE, sweep_leftovers};
pub use watch::{LaunchCheck, launch_and_watch};

use deskkit_common::semver::Version;
use deskkit_common::ui_copy;
use deskkit_connect::updates::{APP_EXE_NAME, VERSION_FILE_NAME, is_newer, read_bundle_version};

/// 命令列：要換進去的新版資料夾。
pub const APPLY_UPDATE_ARG: &str = "--apply-update";
/// 命令列：要替換的安裝目錄。
pub const INSTALL_DIR_ARG: &str = "--install-dir";
/// 命令列：預期的新版版本號（與新版資料夾的 `VERSION` 再比對一次）。
pub const EXPECT_VERSION_ARG: &str = "--expect-version";
/// 命令列：依日誌把中斷的更新復原（由 `RunOnce` 在下次登入時執行）。
pub const RECOVER_ARG: &str = "--recover";
/// 備份資料夾的後綴（`<安裝目錄>.previous`，保留到下次更新）。
pub const BACKUP_SUFFIX: &str = ".previous";
/// 換版失敗的新版移到 `<安裝目錄>.failed-<時間>`（下次正常啟動時才刪除，且只刪 DeskKit 的資料夾）。
pub const FAILED_INFIX: &str = ".failed-";
/// 命令列：由更新程式或復原啟動的新版（換版進行中仍允許啟動，以寫入就緒標記）。
pub const AFTER_UPDATE_ARG: &str = "--after-update";
/// 命令列：在結束 DeskKit 時安裝——更新程式把它傳給新版，新版寫入就緒標記後自行結束；失敗時也不重新
/// 啟動舊版（使用者要的是結束）。
pub const EXIT_WHEN_READY_ARG: &str = "--exit-when-ready";
/// 新版必須在這段時間內寫入就緒標記。
pub const READY_TIMEOUT: Duration = Duration::from_secs(45);
/// 就緒之後再觀察的時間：期間以錯誤結束仍視為失敗。
pub const POST_READY_WATCH: Duration = Duration::from_secs(4);
/// 等待舊版寫入資料並結束的上限（使用者可能正在處理系統的登出確認或其他對話框）。
const EXIT_WAIT: Duration = Duration::from_secs(10 * 60);

/// `--apply-update` 的參數。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyRequest {
    /// 新版資料夾（含 `deskkit-app.exe` 與 `VERSION`）
    pub staged: PathBuf,
    /// 安裝目錄
    pub install_dir: PathBuf,
    /// 預期的新版版本號
    pub expect: Version,
    /// 結束 DeskKit 時安裝：新版就緒後自行結束、失敗時不重新啟動舊版
    pub exit_when_ready: bool,
}

/// 更新的結果種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyKind {
    /// 已換成新版並通過就緒檢查
    Updated,
    /// 換了之後失敗，已還原舊版
    RolledBack,
    /// 沒有完成（安裝目錄沒有被動到，或無法還原）
    Failed,
}

impl ApplyKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::RolledBack => "rolled_back",
            Self::Failed => "failed",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "updated" => Some(Self::Updated),
            "rolled_back" => Some(Self::RolledBack),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// 更新沒有完成的原因（固定的幾種；給使用者看的文案在 `ui_copy`，細節只寫日誌）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyReason {
    /// 不比目前版本新
    NotNewer,
    /// 新版資料夾不完整或版本號不符
    Incomplete,
    /// 安裝目錄不是安裝程式安裝的
    NotInstalled,
    /// `.previous` 或安裝目錄不屬於 DeskKit
    ForeignFolder,
    /// 安裝目錄正被使用，無法改名
    InUse,
    /// 新版無法放入
    MoveFailed,
    /// 新版無法啟動或啟動後以錯誤結束
    LaunchFailed,
    /// 新版沒有在時限內就緒
    NotReady,
    /// 舊版沒有在時限內結束
    AppDidNotExit,
    /// 更新途中中斷（斷電、程式被結束），已由 `--recover` 還原
    Interrupted,
    /// 無法還原備份
    RestoreFailed,
    /// 無法在換版前備份設定與版面
    DataSnapshot,
    /// 無法寫入換版日誌（沒有變更任何檔案）
    Journal,
    /// 另一個更新程式或復原正在執行（沒有變更任何檔案）
    Busy,
    /// 換版前 DeskKit 又被開啟（沒有變更任何檔案）
    AppRunning,
}

impl ApplyReason {
    const ALL: [Self; 15] = [
        Self::NotNewer,
        Self::Incomplete,
        Self::NotInstalled,
        Self::ForeignFolder,
        Self::InUse,
        Self::MoveFailed,
        Self::LaunchFailed,
        Self::NotReady,
        Self::AppDidNotExit,
        Self::Interrupted,
        Self::RestoreFailed,
        Self::DataSnapshot,
        Self::Journal,
        Self::Busy,
        Self::AppRunning,
    ];

    const fn key(self) -> &'static str {
        match self {
            Self::NotNewer => "not_newer",
            Self::Incomplete => "incomplete",
            Self::NotInstalled => "not_installed",
            Self::ForeignFolder => "foreign_folder",
            Self::InUse => "in_use",
            Self::MoveFailed => "move_failed",
            Self::LaunchFailed => "launch_failed",
            Self::NotReady => "not_ready",
            Self::AppDidNotExit => "app_did_not_exit",
            Self::Interrupted => "interrupted",
            Self::RestoreFailed => "restore_failed",
            Self::DataSnapshot => "data_snapshot",
            Self::Journal => "journal",
            Self::Busy => "busy",
            Self::AppRunning => "app_running",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.key() == text)
    }

    /// 給使用者看的說明（附下一步）。
    #[must_use]
    pub const fn copy(self) -> &'static str {
        match self {
            Self::NotNewer => ui_copy::UPDATE_REASON_NOT_NEWER,
            Self::Incomplete => ui_copy::UPDATE_REASON_INCOMPLETE,
            Self::NotInstalled => ui_copy::UPDATE_REASON_NOT_INSTALLED,
            Self::ForeignFolder => ui_copy::UPDATE_REASON_FOREIGN_FOLDER,
            Self::InUse => ui_copy::UPDATE_REASON_IN_USE,
            Self::MoveFailed => ui_copy::UPDATE_REASON_MOVE_FAILED,
            Self::LaunchFailed => ui_copy::UPDATE_REASON_LAUNCH_FAILED,
            Self::NotReady => ui_copy::UPDATE_REASON_NOT_READY,
            Self::AppDidNotExit => ui_copy::UPDATE_REASON_APP_DID_NOT_EXIT,
            Self::Interrupted => ui_copy::UPDATE_REASON_INTERRUPTED,
            Self::RestoreFailed => ui_copy::UPDATE_REASON_RESTORE_FAILED,
            Self::DataSnapshot => ui_copy::UPDATE_REASON_DATA_SNAPSHOT,
            Self::Journal => ui_copy::UPDATE_REASON_JOURNAL,
            Self::Busy => ui_copy::UPDATE_REASON_BUSY,
            Self::AppRunning => ui_copy::UPDATE_REASON_APP_RUNNING,
        }
    }
}

/// 寫入 `last-result.txt` 的一次更新結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyRecord {
    /// 結果種類
    pub kind: ApplyKind,
    /// 更新前的版本
    pub from: String,
    /// 目標版本
    pub to: String,
    /// 沒有完成的原因（成功時為 `None`）
    pub reason: Option<ApplyReason>,
    /// 給日誌的細節（不顯示給使用者）
    pub detail: String,
    /// 換版前的資料快照：建立了、因超過上限略過，或還原舊版時沒能寫回
    pub snapshot: SnapshotState,
}

/// 換版前的資料快照狀態（結果檔的 `snapshot=`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SnapshotState {
    /// 已建立（還原舊版時也已寫回）
    #[default]
    Taken,
    /// 資料超過上限，這次沒有快照（成功時提醒沒有還原用的備份；還原舊版時設定沒有一起還原）
    Skipped,
    /// 還原舊版時沒能寫回快照（設定與版面維持目前的檔案）
    RestoreFailed,
}

impl SnapshotState {
    const fn key(self) -> &'static str {
        match self {
            Self::Taken => "taken",
            Self::Skipped => "skipped",
            Self::RestoreFailed => "restore_failed",
        }
    }

    fn parse(key: &str) -> Self {
        match key {
            "skipped" => Self::Skipped,
            "restore_failed" => Self::RestoreFailed,
            _ => Self::Taken,
        }
    }
}

impl ApplyRecord {
    fn new(kind: ApplyKind, from: &Version, to: &Version, reason: Option<ApplyReason>) -> Self {
        Self {
            kind,
            from: from.to_string(),
            to: to.to_string(),
            reason,
            detail: String::new(),
            snapshot: SnapshotState::Taken,
        }
    }

    fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    const fn with_snapshot(mut self, snapshot: SnapshotState) -> Self {
        self.snapshot = snapshot;
        self
    }

    /// 序列化為 `鍵=值` 文字（不依賴 JSON；值內的換行換成空白）。
    #[must_use]
    pub fn to_text(&self) -> String {
        let clean = |s: &str| s.replace(['\r', '\n'], " ");
        format!(
            "outcome={}\nfrom={}\nto={}\nreason={}\nsnapshot={}\ndetail={}\n",
            self.kind.as_str(),
            clean(&self.from),
            clean(&self.to),
            self.reason.map_or("", ApplyReason::key),
            self.snapshot.key(),
            clean(&self.detail)
        )
    }

    /// 由 [`Self::to_text`] 的內容還原；格式不符回傳 `None`。
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let map = parse_key_values(text);
        let get = |k: &str| map.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
        Some(Self {
            kind: ApplyKind::parse(&get("outcome")?)?,
            from: get("from").unwrap_or_default(),
            to: get("to").unwrap_or_default(),
            reason: get("reason").as_deref().and_then(ApplyReason::parse),
            detail: get("detail").unwrap_or_default(),
            snapshot: SnapshotState::parse(get("snapshot").as_deref().unwrap_or_default()),
        })
    }
}

fn parse_key_values(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

/// 換版日誌的階段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwapPhase {
    /// 準備改名（安裝目錄還在原處）
    Started,
    /// 安裝目錄已改名為備份
    BackedUp,
    /// 新版已放入，正在等它就緒
    Swapped,
}

impl SwapPhase {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::BackedUp => "backed_up",
            Self::Swapped => "swapped",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "started" => Some(Self::Started),
            "backed_up" => Some(Self::BackedUp),
            "swapped" => Some(Self::Swapped),
            _ => None,
        }
    }
}

/// `updates\swap-state.txt`：換版進行中的狀態（斷電後 `--recover` 依它還原）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwapJournal {
    /// 這次換版的編號（資料快照與就緒標記都帶著它；舊格式的日誌為空字串）
    pub id: String,
    /// 目前階段
    pub phase: SwapPhase,
    /// 安裝目錄
    pub install_dir: PathBuf,
    /// 更新前的版本
    pub from: String,
    /// 目標版本
    pub to: String,
}

impl SwapJournal {
    fn to_text(&self) -> String {
        format!(
            "id={}\nphase={}\ninstall_dir={}\nfrom={}\nto={}\n",
            self.id,
            self.phase.as_str(),
            self.install_dir.display(),
            self.from,
            self.to
        )
    }

    fn parse(text: &str) -> Option<Self> {
        let map = parse_key_values(text);
        let get = |k: &str| map.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
        let install_dir = PathBuf::from(get("install_dir")?);
        if !install_dir.is_absolute() {
            return None;
        }
        Some(Self {
            id: get("id").unwrap_or_default(),
            phase: SwapPhase::parse(&get("phase")?)?,
            install_dir,
            from: get("from").unwrap_or_default(),
            to: get("to").unwrap_or_default(),
        })
    }
}

impl SwapJournal {
    /// 這次換版的資料快照應有的綁定。
    #[must_use]
    pub fn snapshot_binding(&self) -> snapshot::SnapshotBinding {
        snapshot::SnapshotBinding {
            swap_id: self.id.clone(),
            from: self.from.clone(),
            to: self.to.clone(),
        }
    }
}

/// 新的換版編號（時間 + 行程編號，每次換版不同）。
fn new_swap_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{nanos:x}-{:x}", std::process::id())
}

/// 日誌檔位置。
#[must_use]
pub fn journal_path(updates_dir: &Path) -> PathBuf {
    updates_dir.join(JOURNAL_FILE_NAME)
}

fn write_journal(updates_dir: &Path, journal: &SwapJournal) -> std::io::Result<()> {
    fs::create_dir_all(updates_dir)?;
    deskkit_common::atomic_file::write_synced(
        &journal_path(updates_dir),
        journal.to_text().as_bytes(),
    )
}

/// 讀取日誌（不存在或格式不符時回傳 `None`）。
#[must_use]
pub fn read_journal(updates_dir: &Path) -> Option<SwapJournal> {
    let path = journal_path(updates_dir);
    if fs::metadata(&path).ok()?.len() > 16 * 1024 {
        return None;
    }
    SwapJournal::parse(&fs::read_to_string(path).ok()?)
}

fn remove_journal(updates_dir: &Path) {
    let _ = fs::remove_file(journal_path(updates_dir));
}

/// 重試設定：防毒軟體或檔案總管短暫鎖住資料夾時，改名要多試幾次。
#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    /// 最多嘗試次數
    pub attempts: u32,
    /// 每次之間的等待
    pub delay: Duration,
    /// 所有重試共用的截止時間（`Copy` 的同一份設定用在多次改名時，加總不超過這個時間）
    pub deadline: Option<std::time::Instant>,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            attempts: 20,
            delay: Duration::from_millis(500),
            deadline: None,
        }
    }
}

impl RetryPolicy {
    /// 主程式啟動時：全部改名加起來最多約 `budget`（不讓開啟 DeskKit 卡住；搬不動就交給 `--recover`）。
    #[must_use]
    pub fn within(budget: Duration) -> Self {
        Self {
            attempts: u32::MAX,
            delay: Duration::from_millis(150),
            deadline: Some(std::time::Instant::now() + budget),
        }
    }

    fn expired(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| std::time::Instant::now() >= deadline)
    }
}

fn retry<T>(policy: RetryPolicy, mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut attempt = 1;
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(err) => {
                if attempt >= policy.attempts.max(1) || policy.expired() {
                    return Err(err);
                }
                // 等待時間不可超過共用截止時間，避免一次 sleep 就超出啟動預算。
                let wait = match policy.deadline {
                    Some(deadline) => {
                        let remaining =
                            deadline.saturating_duration_since(std::time::Instant::now());
                        if remaining.is_zero() {
                            return Err(err);
                        }
                        policy.delay.min(remaining)
                    }
                    None => policy.delay,
                };
                attempt += 1;
                std::thread::sleep(wait);
                if policy.expired() {
                    return Err(err);
                }
            }
        }
    }
}

/// 備份資料夾位置（`<安裝目錄>.previous`）。
#[must_use]
pub fn backup_dir_for(install_dir: &Path) -> PathBuf {
    deskkit_common::atomic_file::sibling_with_suffix(install_dir, BACKUP_SUFFIX)
}

/// 資料夾內容是否為完整的 DeskKit（有主程式與 `VERSION`；開發建置沒有 `VERSION`）。
#[must_use]
pub fn is_installed_copy(dir: &Path) -> bool {
    dir.join(APP_EXE_NAME).is_file() && dir.join(VERSION_FILE_NAME).is_file()
}

/// 安裝目錄是否完整：有主程式、`VERSION` 與最後寫入的完成標記（複製到一半的資料夾沒有完成標記）。
#[must_use]
pub fn is_complete_install(dir: &Path) -> bool {
    is_installed_copy(dir) && dir.join(COMPLETE_MARKER).is_file()
}

/// 安裝目錄的版本號（`VERSION` 的內容）。
#[must_use]
pub fn read_install_version(dir: &Path) -> Option<String> {
    read_bundle_version(dir).map(|v| v.to_string())
}

/// 資料夾是否屬於 DeskKit：有擁有權標記，或（標記出現之前的安裝）內容是完整的 DeskKit。
#[must_use]
pub fn is_owned_dir(dir: &Path) -> bool {
    dir.join(OWNER_MARKER).is_file() || is_installed_copy(dir)
}

/// 確認安裝目錄屬於 DeskKit；標記出現之前的安裝（有主程式與 `VERSION`）補寫擁有權與完成標記
/// （這份安裝正在使用中，內容是完整的）。
fn ensure_owner_marker(dir: &Path) -> bool {
    if !is_installed_copy(dir) {
        return false;
    }
    if !dir.join(OWNER_MARKER).is_file() && write_owner_marker(dir).is_err() {
        return false;
    }
    dir.join(COMPLETE_MARKER).is_file() || write_complete_marker(dir).is_ok()
}

fn write_owner_marker(dir: &Path) -> std::io::Result<()> {
    fs::write(
        dir.join(OWNER_MARKER),
        "DeskKit install folder. Do not delete.\r\n",
    )
}

fn write_complete_marker(dir: &Path) -> std::io::Result<()> {
    deskkit_common::atomic_file::write_synced(&dir.join(COMPLETE_MARKER), b"complete\r\n")
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// 兩個路徑是否指向同一個位置（絕對路徑、不分大小寫、忽略結尾分隔符號）。
#[must_use]
pub fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        absolute(p)
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// 檢查請求：只接受嚴格較新的版本、內容完整的新版資料夾，以及屬於 DeskKit 的安裝目錄與備份。
///
/// # Errors
/// 不符合時回傳原因（此時尚未動到任何檔案；舊版安裝可能補寫擁有權標記）。
pub fn validate_request(req: &ApplyRequest, current: &Version) -> Result<(), ApplyReason> {
    if !is_newer(&req.expect, current) {
        return Err(ApplyReason::NotNewer);
    }
    if !req.staged.join(APP_EXE_NAME).is_file()
        || read_bundle_version(&req.staged).as_ref() != Some(&req.expect)
    {
        return Err(ApplyReason::Incomplete);
    }
    let staged = absolute(&req.staged);
    let install = absolute(&req.install_dir);
    if staged.starts_with(&install) || install.starts_with(&staged) {
        return Err(ApplyReason::Incomplete);
    }
    // 磁碟上的版本也必須比新版舊：更新程式啟動前，安裝腳本可能已裝了更新的版本（不降版）
    if read_bundle_version(&req.install_dir).is_some_and(|on_disk| !is_newer(&req.expect, &on_disk))
    {
        return Err(ApplyReason::NotNewer);
    }
    if !is_installed_copy(&req.install_dir) {
        // 有執行檔卻沒有 VERSION 是開發建置；連執行檔都沒有（也沒有擁有權標記）則是別人的資料夾
        let foreign = req.install_dir.is_dir()
            && !req.install_dir.join(APP_EXE_NAME).is_file()
            && !is_owned_dir(&req.install_dir);
        return Err(if foreign {
            ApplyReason::ForeignFolder
        } else {
            ApplyReason::NotInstalled
        });
    }
    let backup = backup_dir_for(&req.install_dir);
    if backup.exists() && !is_owned_dir(&backup) {
        return Err(ApplyReason::ForeignFolder);
    }
    if !ensure_owner_marker(&req.install_dir) {
        return Err(ApplyReason::NotInstalled);
    }
    Ok(())
}

/// 每複製一個檔案之前呼叫（測試以它模擬複製到一半斷電）。
pub type CopyHook<'a> = &'a mut dyn FnMut(&Path) -> std::io::Result<()>;

/// 遞迴複製資料夾內容（只複製一般檔案與資料夾；不複製完成標記，它由 [`fill_build`] 最後寫入）。
fn copy_dir_contents(src: &Path, dst: &Path, hook: CopyHook<'_>) -> std::io::Result<()> {
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name();
        let target = dst.join(&name);
        if kind.is_dir() {
            fs::create_dir(&target)?;
            copy_dir_contents(&entry.path(), &target, hook)?;
        } else if kind.is_file() && name != COMPLETE_MARKER {
            hook(&entry.path())?;
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// 把新版複製到剛建立的 `dst`：**先**寫擁有權標記（中斷時復原認得出這是 DeskKit 的資料夾），
/// 複製全部內容，**最後**寫完成標記（中斷時復原知道它不完整）。
///
/// # Errors
/// 任何一步失敗時回傳錯誤（不清理；由呼叫端決定）。
pub fn fill_build(src: &Path, dst: &Path, hook: CopyHook<'_>) -> std::io::Result<()> {
    write_owner_marker(dst)?;
    copy_dir_contents(src, dst, hook)?;
    write_complete_marker(dst)
}

/// 把 `src` 移到 `dst`：同磁碟改名；失敗（例如跨磁碟）時改為複製後刪除來源。完成後 `dst` 一定有
/// 擁有權與完成標記。
///
/// `dst` 已存在時直接失敗，不刪除它；複製失敗時只刪除這裡建立的 `dst`。
///
/// # Errors
/// `dst` 已存在、或改名與複製都失敗時回傳錯誤。
pub fn move_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    if dst.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "destination already exists",
        ));
    }
    // 標記先寫進來源：改名一次就交出完整的資料夾（改名後才寫標記時，兩者之間中斷會留下沒有完成標記的新版）
    write_owner_marker(src)?;
    write_complete_marker(src)?;
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    // 跨磁碟：複製時完成標記仍然最後寫入（來源的那一份先拿掉，不讓它在中途被複製過去）
    let _ = fs::remove_file(src.join(COMPLETE_MARKER));
    // 建立成功才代表 `dst` 是這裡建立的；之後失敗時才整個刪除
    fs::create_dir(dst)?;
    if let Err(err) = fill_build(src, dst, &mut |_| Ok(())) {
        let _ = fs::remove_dir_all(dst);
        return Err(err);
    }
    let _ = fs::remove_dir_all(src);
    Ok(())
}

/// 搬移新版的函式（測試可注入失敗）。
pub type MoveFn = fn(&Path, &Path) -> std::io::Result<()>;

/// 替換失敗的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwapError {
    /// 無法備份安裝目錄（安裝目錄沒有被動到）
    Backup(ApplyReason, String),
    /// 新版搬入失敗（已嘗試把備份改名回來；`restored` 表示是否成功）
    Move {
        /// 細節
        detail: String,
        /// 備份是否已改名回安裝目錄
        restored: bool,
    },
}

/// 以備份→搬入的順序把 `staged` 換成 `install_dir`，每一步之前更新日誌。
///
/// # Errors
/// 備份或搬入失敗時回傳 [`SwapError`]；搬入失敗時會先嘗試還原備份。
pub fn swap_in(
    staged: &Path,
    install_dir: &Path,
    policy: RetryPolicy,
    mover: MoveFn,
    journal: &mut dyn FnMut(SwapPhase) -> std::io::Result<()>,
) -> Result<(), SwapError> {
    let backup = backup_dir_for(install_dir);
    if backup.exists() {
        if !is_owned_dir(&backup) {
            return Err(SwapError::Backup(
                ApplyReason::ForeignFolder,
                format!("{} is not a DeskKit folder", backup.display()),
            ));
        }
        retry(policy, || fs::remove_dir_all(&backup)).map_err(|e| {
            SwapError::Backup(ApplyReason::InUse, format!("remove old backup: {e}"))
        })?;
    }
    // 寫不進日誌就不開始：沒有日誌的換版在斷電後無法自動還原
    journal(SwapPhase::Started)
        .map_err(|e| SwapError::Backup(ApplyReason::Journal, format!("write swap journal: {e}")))?;
    retry(policy, || fs::rename(install_dir, &backup))
        .map_err(|e| SwapError::Backup(ApplyReason::InUse, format!("rename install dir: {e}")))?;
    if let Err(err) = journal(SwapPhase::BackedUp) {
        // 日誌仍是 started：復原時依資料夾狀態判斷（安裝目錄不見、備份完整 → 還原），仍然安全
        tracing::warn!(error = %err, "無法更新換版日誌");
    }
    let placed = mover(staged, install_dir).and_then(|()| {
        if is_complete_install(install_dir) {
            Ok(())
        } else {
            Err(std::io::Error::other(
                "new build is incomplete after the move",
            ))
        }
    });
    if let Err(err) = placed {
        // 搬入失敗：`move_dir` 不留下自己建立的內容；不完整的新版先移開（只移 DeskKit 的資料夾）再還原
        if install_dir.exists() && is_owned_dir(install_dir) {
            let _ = retry(policy, || {
                fs::rename(install_dir, failed_dir_for(install_dir))
            });
        }
        let restored =
            !install_dir.exists() && retry(policy, || fs::rename(&backup, install_dir)).is_ok();
        return Err(SwapError::Move {
            detail: format!("move new build: {err}"),
            restored,
        });
    }
    if let Err(err) = journal(SwapPhase::Swapped) {
        tracing::warn!(error = %err, "無法更新換版日誌");
    }
    Ok(())
}

/// 把新版移開並把備份改名回安裝目錄。
///
/// # Errors
/// 還原失敗時回傳原因（備份仍完整保留在 `<安裝目錄>.previous`）。
pub fn roll_back(install_dir: &Path, policy: RetryPolicy) -> Result<(), String> {
    let backup = backup_dir_for(install_dir);
    if !is_owned_dir(&backup) {
        return Err("backup missing".to_string());
    }
    if install_dir.exists() {
        // 失敗的新版保留在 `.failed-*`（不在這裡刪除），下次正常啟動時才清理
        let failed = failed_dir_for(install_dir);
        retry(policy, || fs::rename(install_dir, &failed))
            .map_err(|e| format!("move new build aside: {e}"))?;
    }
    retry(policy, || fs::rename(&backup, install_dir)).map_err(|e| format!("restore backup: {e}"))
}

/// `<安裝目錄>.failed-<時間>`。
fn failed_dir_for(install_dir: &Path) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    deskkit_common::atomic_file::sibling_with_suffix(
        install_dir,
        &format!("{FAILED_INFIX}{nanos:x}"),
    )
}

/// 刪除安裝目錄旁留下的 `.failed-*`（只刪屬於 DeskKit 的資料夾）。正常啟動後在背景呼叫。
pub fn sweep_failed_builds(install_dir: &Path) {
    let (Some(parent), Some(leaf)) = (install_dir.parent(), install_dir.file_name()) else {
        return;
    };
    let prefix = format!("{}{FAILED_INFIX}", leaf.to_string_lossy()).to_lowercase();
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name.starts_with(&prefix) && path.is_dir() && is_owned_dir(&path) {
            if let Err(err) = fs::remove_dir_all(&path) {
                tracing::warn!(error = %err, dir = %path.display(), "無法刪除失敗的新版");
            }
        } else if name.starts_with(&prefix) {
            tracing::warn!(dir = %path.display(), "保留不屬於 DeskKit 的 .failed 資料夾");
        }
    }
}

/// 更新程式的環境（測試注入假的啟動與搬移）。
pub struct ApplyEnv<'a> {
    /// `updates` 資料夾（結果、日誌、就緒標記、資料快照）
    pub updates_dir: PathBuf,
    /// 使用者資料夾（換版前快照、回滾時還原）
    pub data_dir: PathBuf,
    /// 改名重試
    pub policy: RetryPolicy,
    /// 搬移新版
    pub mover: MoveFn,
    /// 啟動新版並等它就緒
    pub launch: &'a mut dyn FnMut(&Path) -> LaunchCheck,
    /// 主程式的單一實例互斥鎖名稱（正式為 [`deskkit_desktop::SINGLE_INSTANCE_MUTEX_NAME`]）：
    /// 第一次改名前再確認一次沒有 DeskKit 在執行
    pub app_lock_name: String,
}

/// 結果檔位置。
#[must_use]
pub fn result_path(updates_dir: &Path) -> PathBuf {
    updates_dir.join(RESULT_FILE_NAME)
}

pub(crate) fn write_result(updates_dir: &Path, record: &ApplyRecord) {
    let written = fs::create_dir_all(updates_dir).and_then(|()| {
        deskkit_common::atomic_file::write_synced(
            &result_path(updates_dir),
            record.to_text().as_bytes(),
        )
    });
    if let Err(err) = written {
        tracing::warn!(error = %err, "無法寫入更新結果");
    }
}

/// 驗證 → 替換 → 寫入暫定結果 → 啟動新版並等它就緒 → 失敗時回滾。
///
/// **回傳前一定已寫入結果檔**（成功時是啟動新版前寫入的暫定結果），呼叫端之後才重新啟動任何版本。結果為 [`ApplyKind::RolledBack`] 或
/// [`ApplyKind::Failed`] 時安裝目錄仍是舊版（或日誌保留給 `--recover`）。
pub fn apply(req: &ApplyRequest, current: &Version, env: &mut ApplyEnv<'_>) -> ApplyRecord {
    let record = apply_inner(req, current, env);
    // 成功時暫定結果（啟動新版前寫入）已被新版讀走，不再寫一次（否則下次啟動又顯示一次）
    if record.kind != ApplyKind::Updated {
        write_result(&env.updates_dir, &record);
    }
    record
}

fn apply_inner(req: &ApplyRequest, current: &Version, env: &mut ApplyEnv<'_>) -> ApplyRecord {
    let fail = |kind, reason| ApplyRecord::new(kind, current, &req.expect, Some(reason));
    let owner = journal_owner(&env.updates_dir, req, current);
    if owner == JournalOwner::Foreign {
        // 別次換版還沒復原：不覆寫、不刪除它的日誌，這次不更新
        return fail(ApplyKind::Failed, ApplyReason::Busy);
    }
    if let Err(reason) = validate_request(req, current) {
        // 更新程式取得鎖時寫下的交接日誌（還沒動任何檔案）
        if owner == JournalOwner::Ours {
            remove_journal(&env.updates_dir);
        }
        return fail(ApplyKind::Failed, reason);
    }
    let mut journal = begin_journal(&env.updates_dir, req, current);
    // 在資料快照之前就寫下日誌：這之後被中斷，復原都知道有一次換版開始了
    if let Err(err) = write_journal(&env.updates_dir, &journal) {
        return fail(ApplyKind::Failed, ApplyReason::Journal).with_detail(err.to_string());
    }
    let binding = journal.snapshot_binding();
    // 舊版已結束、新版還沒啟動：此時的設定與版面就是更新前的樣子
    let mut snapshot_state = SnapshotState::Taken;
    match snapshot::take(&env.data_dir, &env.updates_dir, &binding) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::FileTooLarge => {
            // 資料超過上限：不因此永遠無法更新；這次沒有快照（日誌與結果都會提醒）
            tracing::warn!(error = %err, "使用者資料超過快照上限，這次更新不建立資料快照");
            snapshot_state = SnapshotState::Skipped;
        }
        Err(err) => {
            remove_journal(&env.updates_dir);
            return fail(ApplyKind::Failed, ApplyReason::DataSnapshot).with_detail(err.to_string());
        }
    }
    // 第一次改名前：等待期間又有人開啟了 DeskKit（它會鎖住安裝目錄裡的檔案）就乾淨地放棄
    if deskkit_desktop::instance_exists(&env.app_lock_name) {
        remove_journal(&env.updates_dir);
        snapshot::discard(&env.updates_dir);
        return fail(ApplyKind::Failed, ApplyReason::AppRunning);
    }
    let updates_dir = env.updates_dir.clone();
    let mut record_phase = |phase| {
        journal.phase = phase;
        write_journal(&updates_dir, &journal)
    };
    let swapped = swap_in(
        &req.staged,
        &req.install_dir,
        env.policy,
        env.mover,
        &mut record_phase,
    );
    match swapped {
        Ok(()) => {}
        Err(SwapError::Backup(reason, detail)) => {
            remove_journal(&env.updates_dir);
            snapshot::discard(&env.updates_dir);
            return fail(ApplyKind::Failed, reason).with_detail(detail);
        }
        Err(SwapError::Move { detail, restored }) => {
            if restored {
                remove_journal(&env.updates_dir);
                snapshot::discard(&env.updates_dir);
                return fail(ApplyKind::RolledBack, ApplyReason::MoveFailed).with_detail(detail);
            }
            // 日誌保留：下次登入時 `--recover` 再試一次
            return fail(ApplyKind::Failed, ApplyReason::RestoreFailed).with_detail(detail);
        }
    }
    // 先寫入暫定結果：新版啟動後立即讀得到「已更新到 v…」
    write_result(
        &env.updates_dir,
        &ApplyRecord::new(ApplyKind::Updated, current, &req.expect, None)
            .with_snapshot(snapshot_state),
    );
    let _ = fs::remove_file(env.updates_dir.join(READY_FILE_NAME));
    let (reason, detail) = match (env.launch)(&req.install_dir.join(APP_EXE_NAME)) {
        LaunchCheck::Healthy => {
            remove_journal(&env.updates_dir);
            snapshot::discard(&env.updates_dir);
            return ApplyRecord::new(ApplyKind::Updated, current, &req.expect, None)
                .with_snapshot(snapshot_state);
        }
        LaunchCheck::Failed(detail) => (ApplyReason::LaunchFailed, detail),
        LaunchCheck::NotReady => (ApplyReason::NotReady, String::new()),
    };
    match roll_back(&req.install_dir, env.policy) {
        Ok(()) => {
            // 新版可能已遷移設定或版面：寫回更新前的快照，舊版才讀得懂（沒有快照時結果會註明設定沒有還原）
            if snapshot_state == SnapshotState::Taken {
                if let Err(err) = snapshot::restore(&env.data_dir, &env.updates_dir, &binding) {
                    tracing::warn!(error = %err, "無法還原更新前的資料快照");
                    snapshot_state = SnapshotState::RestoreFailed;
                }
            }
            snapshot::discard(&env.updates_dir);
            remove_journal(&env.updates_dir);
            fail(ApplyKind::RolledBack, reason)
                .with_detail(detail)
                .with_snapshot(snapshot_state)
        }
        Err(err) => fail(ApplyKind::Failed, ApplyReason::RestoreFailed)
            .with_detail(format!("{detail}; {err}")),
    }
}

/// 換版日誌與這次更新要求的關係。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JournalOwner {
    /// 沒有日誌
    Absent,
    /// 這次更新取得鎖時寫下的交接日誌（同一個安裝目錄與版本，還在 `started`）
    Ours,
    /// 別次換版（尚未復原）的日誌：絕不覆寫或刪除
    Foreign,
}

/// 判斷現有的換版日誌是不是這次更新的。
pub(crate) fn journal_owner(
    updates_dir: &Path,
    req: &ApplyRequest,
    current: &Version,
) -> JournalOwner {
    if !journal_exists(updates_dir) {
        return JournalOwner::Absent;
    }
    let install_dir = absolute(&req.install_dir);
    let ours = read_journal(updates_dir).is_some_and(|j| {
        j.phase == SwapPhase::Started
            && same_path(&j.install_dir, &install_dir)
            && j.from == current.to_string()
            && j.to == req.expect.to_string()
            && !j.id.is_empty()
    });
    if ours {
        JournalOwner::Ours
    } else {
        JournalOwner::Foreign
    }
}

/// 這次換版的日誌：更新程式取得鎖時已寫下的交接日誌（同一個安裝目錄、版本，還在 `started`）沿用其
/// 編號，否則開新的一次。
fn begin_journal(updates_dir: &Path, req: &ApplyRequest, current: &Version) -> SwapJournal {
    let install_dir = absolute(&req.install_dir);
    let from = current.to_string();
    let to = req.expect.to_string();
    let id = read_journal(updates_dir)
        .filter(|j| {
            j.phase == SwapPhase::Started
                && same_path(&j.install_dir, &install_dir)
                && j.from == from
                && j.to == to
                && !j.id.is_empty()
        })
        .map_or_else(new_swap_id, |j| j.id);
    SwapJournal {
        id,
        phase: SwapPhase::Started,
        install_dir,
        from,
        to,
    }
}

/// 新版主迴圈開始時呼叫：有換版日誌（更新程式正在等）時寫入就緒標記。
pub fn mark_ready(updates_dir: &Path, version: &Version) {
    if !journal_path(updates_dir).is_file() {
        return;
    }
    // 版本、行程編號與換版編號：更新程式只接受自己啟動的那個行程、這次換版的標記
    let id = read_journal(updates_dir).map(|j| j.id).unwrap_or_default();
    let text = format!("{version}\n{}\n{id}\n", std::process::id());
    if let Err(err) = deskkit_common::atomic_file::write_synced(
        &updates_dir.join(READY_FILE_NAME),
        text.as_bytes(),
    ) {
        tracing::warn!(error = %err, "無法寫入就緒標記");
    }
}

#[cfg(test)]
pub(crate) fn ready_version(updates_dir: &Path) -> Option<Version> {
    read_ready_marker(updates_dir).map(|m| m.version)
}

/// 就緒標記的內容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReadyMarker {
    pub version: Version,
    pub pid: Option<u32>,
    pub swap_id: String,
}

pub(crate) fn read_ready_marker(updates_dir: &Path) -> Option<ReadyMarker> {
    let text = fs::read_to_string(updates_dir.join(READY_FILE_NAME)).ok()?;
    let mut lines = text.lines().map(str::trim);
    Some(ReadyMarker {
        version: Version::parse(lines.next()?).ok()?,
        pid: lines.next().and_then(|l| l.parse().ok()),
        swap_id: lines.next().unwrap_or_default().to_string(),
    })
}

/// 就緒標記是否來自我們啟動的那個行程、這次換版（`swap_id` 為空表示舊格式的日誌，不比對）。
pub(crate) fn ready_matches(updates_dir: &Path, expect: &Version, pid: u32, swap_id: &str) -> bool {
    read_ready_marker(updates_dir).is_some_and(|m| {
        &m.version == expect && m.pid == Some(pid) && (swap_id.is_empty() || m.swap_id == swap_id)
    })
}

/// 啟動安裝目錄內的主程式，不等待；目錄或主程式不存在時不啟動。
pub fn relaunch_installed(install_dir: &Path) {
    let exe = install_dir.join(APP_EXE_NAME);
    if !exe.is_file() {
        tracing::error!(exe = %exe.display(), "找不到 DeskKit 主程式，無法重新啟動");
        return;
    }
    if let Err(err) = Command::new(&exe).current_dir(install_dir).spawn() {
        tracing::error!(error = %err, exe = %exe.display(), "無法重新啟動 DeskKit");
    }
}

fn runonce_location() -> deskkit_desktop::RegistryValueLocation {
    deskkit_desktop::RegistryValueLocation {
        subkey: RUNONCE_SUBKEY.to_string(),
        value_name: RUNONCE_VALUE_NAME.to_string(),
    }
}

/// 目前登錄的 `--recover` 指向的執行檔（沒有登錄或格式不符時為 `None`）。
#[must_use]
pub fn registered_recovery_exe() -> Option<PathBuf> {
    let command = deskkit_desktop::autostart::read_registry_string(&runonce_location())
        .ok()
        .flatten()?;
    recovery_exe_from_command(&command)
}

/// 由 `"<執行檔>" --recover ...` 取出執行檔路徑。
fn recovery_exe_from_command(command: &str) -> Option<PathBuf> {
    let rest = command.trim().strip_prefix('"')?;
    let (exe, _) = rest.split_once('"')?;
    let path = PathBuf::from(exe);
    path.is_absolute().then_some(path)
}

/// 登錄下次登入時執行 `--recover --install-dir <安裝目錄>`（指向目前執行檔；更新程式時是暫存複本）。
pub fn register_recovery(install_dir: &Path) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    register_recovery_with(&exe, install_dir);
}

/// 以指定的執行檔（安裝目錄外的複本）登錄下次登入時的 `--recover`。
pub fn register_recovery_with(exe: &Path, install_dir: &Path) {
    let command = format!(
        "\"{}\" {RECOVER_ARG} {INSTALL_DIR_ARG} \"{}\"",
        exe.display(),
        absolute(install_dir).display()
    );
    if let Err(err) =
        deskkit_desktop::autostart::write_registry_string(&runonce_location(), &command)
    {
        tracing::warn!(error = %err, "無法登錄更新復原");
    }
}

/// 取消下次登入時的 `--recover`。
pub fn unregister_recovery() {
    let _ = deskkit_desktop::autostart::delete_registry_value(&runonce_location());
}

const UNINSTALL_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\DeskKit";

/// `install.ps1` 登錄的安裝位置（「已安裝的應用程式」的 `InstallLocation`）。
#[must_use]
pub fn registered_install_dir() -> Option<PathBuf> {
    let location = deskkit_desktop::RegistryValueLocation {
        subkey: UNINSTALL_SUBKEY.to_string(),
        value_name: "InstallLocation".to_string(),
    };
    let text = deskkit_desktop::autostart::read_registry_string(&location)
        .ok()
        .flatten()?;
    let path = PathBuf::from(text.trim());
    path.is_absolute().then_some(path)
}

/// 換版完成（日誌已刪除）後、仍持有更新程式的鎖時呼叫：取消 `RunOnce`，並把「已安裝的應用程式」的版本號
/// 改為安裝目錄實際的版本（新版或還原的舊版）。更新程式、主程式完成換版與 `--recover` 都走這裡。
pub fn settle_registration(install_dir: &Path) {
    unregister_recovery();
    if let Some(version) = read_install_version(install_dir).and_then(|v| Version::parse(&v).ok()) {
        update_uninstall_display_version(install_dir, &version);
    }
}

/// 「設定 → 應用程式」顯示的版本：只在登錄的安裝位置就是這個安裝目錄時更新。
fn update_uninstall_display_version(install_dir: &Path, version: &Version) {
    use deskkit_desktop::RegistryValueLocation;
    use deskkit_desktop::autostart::write_registry_string;
    if !registered_install_dir().is_some_and(|p| same_path(&p, install_dir)) {
        return;
    }
    let display = RegistryValueLocation {
        subkey: UNINSTALL_SUBKEY.to_string(),
        value_name: "DisplayVersion".to_string(),
    };
    if let Err(err) = write_registry_string(&display, &version.to_string()) {
        tracing::warn!(error = %err, "無法更新「已安裝的應用程式」中的版本號");
    }
}

/// 取得具名互斥鎖（同時只有一個更新程式或復原在執行；測試用自己的名稱）。
pub(crate) fn claim_lock(name: &str) -> Option<deskkit_desktop::SingleInstanceGuard> {
    match deskkit_desktop::claim_single_instance(name) {
        Ok(deskkit_desktop::InstanceClaim::Primary(guard)) => Some(guard),
        _ => None,
    }
}

/// 一般啟動時：真的有換版正在進行嗎？只有換版日誌存在時才算——此時先等最多 `wait`（復原通常很快結束），
/// 更新程式仍持有互斥鎖（正在換版或等新版就緒）就回傳 `true`，一般啟動的 DeskKit 應直接結束，由更新程式
/// 啟動新版或舊版。沒有日誌時（例如主程式啟動時的清理短暫持有鎖）不等也不結束。
#[must_use]
pub fn swap_in_progress_at_start(updates_dir: &Path, wait: Duration) -> bool {
    swap_in_progress(updates_dir, UPDATER_MUTEX_NAME, wait)
}

/// [`swap_in_progress_at_start`] 的本體（測試注入鎖名稱）。
pub(crate) fn swap_in_progress(updates_dir: &Path, lock_name: &str, wait: Duration) -> bool {
    journal_path(updates_dir).is_file()
        && lock_held_after(lock_name, wait)
        && journal_path(updates_dir).is_file()
}

/// 互斥鎖在 `wait` 之後是否仍被持有（只探測不建立）。
pub(crate) fn lock_held_after(name: &str, wait: Duration) -> bool {
    let deadline = std::time::Instant::now() + wait;
    while deskkit_desktop::instance_exists(name) {
        if std::time::Instant::now() >= deadline {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// 在 `timeout` 內反覆嘗試取得互斥鎖（剛結束的復原或探測可能還開著它）。
pub(crate) fn claim_lock_with_retry(
    name: &str,
    timeout: Duration,
) -> Option<deskkit_desktop::SingleInstanceGuard> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(guard) = claim_lock(name) {
            return Some(guard);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 更新程式取得互斥鎖的等待上限。
const LOCK_RETRY: Duration = Duration::from_secs(5);

/// `--apply-update` 進入點：等舊版結束、替換、等新版就緒、必要時回滾，並寫下結果。
/// 已有另一個更新程式或復原在執行時不動任何檔案，寫下結果並重新開啟舊版。
pub fn run(req: &ApplyRequest, updates_dir: &Path) {
    let current = deskkit_common::host_version();
    let Some(_lock) = claim_lock_with_retry(UPDATER_MUTEX_NAME, LOCK_RETRY) else {
        // 另一個更新程式或復原正在執行：沒有動到任何檔案；寫下結果，舊版結束後重新開啟它
        tracing::warn!("另一個 DeskKit 更新程式或復原正在執行，這次不更新");
        let record = ApplyRecord::new(
            ApplyKind::Failed,
            &current,
            &req.expect,
            Some(ApplyReason::Busy),
        );
        write_result(updates_dir, &record);
        if !req.exit_when_ready
            && deskkit_desktop::wait_for_instance_exit(
                deskkit_desktop::SINGLE_INSTANCE_MUTEX_NAME,
                EXIT_WAIT,
            )
        {
            relaunch_installed(&req.install_dir);
        }
        return;
    };
    tracing::info!(
        staged = %req.staged.display(),
        install_dir = %req.install_dir.display(),
        from = %current,
        to = %req.expect,
        "更新程式啟動"
    );
    // 取得鎖後立即寫下交接日誌：舊版結束到第一次改名之間，一般啟動的 DeskKit 看得到「正在更新」而直接結束。
    // 別次換版的日誌（還沒復原）絕不覆寫：這次不更新
    let owner = journal_owner(updates_dir, req, &current);
    if owner == JournalOwner::Foreign {
        tracing::warn!("有尚未復原的換版日誌，這次不更新");
        let record = ApplyRecord::new(
            ApplyKind::Failed,
            &current,
            &req.expect,
            Some(ApplyReason::Busy),
        );
        write_result(updates_dir, &record);
        if !req.exit_when_ready
            && deskkit_desktop::wait_for_instance_exit(
                deskkit_desktop::SINGLE_INSTANCE_MUTEX_NAME,
                EXIT_WAIT,
            )
        {
            relaunch_installed(&req.install_dir);
        }
        return;
    }
    if let Err(err) = write_journal(updates_dir, &begin_journal(updates_dir, req, &current)) {
        tracing::warn!(error = %err, "無法寫入交接日誌（換版前會再試一次）");
    }
    if !deskkit_desktop::wait_for_instance_exit(
        deskkit_desktop::SINGLE_INSTANCE_MUTEX_NAME,
        EXIT_WAIT,
    ) {
        // 舊版還在執行：沒有動到任何檔案，也不重新啟動（它仍在執行）
        remove_journal(updates_dir);
        let record = ApplyRecord::new(
            ApplyKind::Failed,
            &current,
            &req.expect,
            Some(ApplyReason::AppDidNotExit),
        );
        write_result(updates_dir, &record);
        return;
    }
    register_recovery(&req.install_dir);
    let expect = req.expect.clone();
    let ready_dir = updates_dir.to_path_buf();
    let exit_when_ready = req.exit_when_ready;
    let mut launch = move |exe: &Path| launch_and_watch(exe, &ready_dir, &expect, exit_when_ready);
    let mut env = ApplyEnv {
        updates_dir: updates_dir.to_path_buf(),
        data_dir: data_dir_for(updates_dir),
        policy: RetryPolicy::default(),
        mover: move_dir,
        launch: &mut launch,
        app_lock_name: deskkit_desktop::SINGLE_INSTANCE_MUTEX_NAME.to_string(),
    };
    let record = apply(req, &current, &mut env);
    tracing::info!(outcome = record.kind.as_str(), reason = ?record.reason, detail = %record.detail, "更新程式結束");
    if journal_path(updates_dir).is_file() {
        // 無法還原：保留日誌與 `RunOnce`，下次登入時再試
        tracing::error!("換版沒有完成且無法還原，已保留復原登錄");
    } else {
        // 仍持有更新程式的鎖
        settle_registration(&req.install_dir);
    }
    match record.kind {
        ApplyKind::Updated => {}
        // 結束時安裝：使用者要的是結束，不重新啟動舊版（結果下次開啟時顯示）
        ApplyKind::RolledBack | ApplyKind::Failed if req.exit_when_ready => {}
        ApplyKind::RolledBack | ApplyKind::Failed => relaunch_installed(&req.install_dir),
    }
}

/// 使用者資料夾（`updates` 的上一層，即 `%LOCALAPPDATA%\DeskKit`）。
fn data_dir_for(updates_dir: &Path) -> PathBuf {
    updates_dir
        .parent()
        .map_or_else(|| updates_dir.to_path_buf(), Path::to_path_buf)
}

/// 受信任的安裝目錄：登錄的 `InstallLocation`，加上呼叫端自己知道的位置。
#[must_use]
pub fn trusted_install_dirs(extra: Option<&Path>) -> Vec<PathBuf> {
    registered_install_dir()
        .into_iter()
        .chain(extra.map(absolute))
        .collect()
}

/// `--recover` 進入點（`RunOnce`）：等正在執行的更新程式結束後，依日誌確認或復原（結果寫在結果檔）。
///
/// `install_arg` 是登錄 `RunOnce` 時帶的安裝目錄（受信任）。
pub fn run_recover(updates_dir: &Path, install_arg: Option<&Path>) {
    if !deskkit_desktop::wait_for_instance_exit(UPDATER_MUTEX_NAME, Duration::from_secs(120)) {
        // 更新程式仍在執行：下次登入再看
        if let Some(install) = install_arg {
            register_recovery(install);
        }
        return;
    }
    let ready_dir = updates_dir.to_path_buf();
    let to = read_journal(updates_dir).and_then(|j| Version::parse(&j.to).ok());
    let mut verify = move |exe: &Path| match &to {
        Some(expect) => launch_and_watch(exe, &ready_dir, expect, false),
        None => LaunchCheck::Failed("journal has no target version".to_string()),
    };
    let outcome = recover(&mut RecoverEnv {
        updates_dir: updates_dir.to_path_buf(),
        data_dir: data_dir_for(updates_dir),
        policy: RetryPolicy::default(),
        lock_name: UPDATER_MUTEX_NAME.to_string(),
        trusted: trusted_install_dirs(install_arg),
        verify: Some(&mut verify),
        relaunch: &mut |dir| relaunch_installed(dir),
        retain: &mut |dir| register_recovery(dir),
        settle: settle_registration,
        in_place: false,
        app_lock_name: Some(deskkit_desktop::SINGLE_INSTANCE_MUTEX_NAME.to_string()),
    });
    tracing::info!(?outcome, "更新復原結束");
    // 復原期間一般啟動的 DeskKit 會直接結束（看到更新程式的鎖）：處理完而沒有 DeskKit 在執行時重新開啟它
    if let (RecoverOutcome::Done(None), Some(journal_dir)) = (&outcome, install_arg) {
        if !deskkit_desktop::instance_exists(deskkit_desktop::SINGLE_INSTANCE_MUTEX_NAME)
            && is_complete_install(journal_dir)
        {
            relaunch_installed(journal_dir);
        }
    }
    if outcome == RecoverOutcome::Busy {
        if let Some(install) = install_arg {
            register_recovery(install);
        }
    }
}

/// 讀取並刪除上次更新的結果（主程式啟動時呼叫一次）。
#[must_use]
pub fn take_last_result(updates_dir: &Path) -> Option<ApplyRecord> {
    let path = result_path(updates_dir);
    let meta = fs::metadata(&path).ok()?;
    if meta.len() > 16 * 1024 {
        let _ = fs::remove_file(&path);
        return None;
    }
    let text = fs::read_to_string(&path).ok();
    let _ = fs::remove_file(&path);
    ApplyRecord::parse(&text?)
}

#[cfg(test)]
mod tests {
    use super::test_support::{FAST, make_build, temp_root, v};
    use super::*;

    struct Fixture {
        root: PathBuf,
        req: ApplyRequest,
        updates: PathBuf,
        data: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn setup(tag: &str, new_version: &str) -> Fixture {
        let root = temp_root(tag);
        let install = root.join("Programs").join("DeskKit");
        let data = root.join("data");
        let updates = data.join("updates");
        fs::create_dir_all(data.join("configs")).unwrap();
        fs::write(data.join("layout.json"), "before").unwrap();
        let staged = updates.join("v-new").join("extract").join("DeskKit");
        make_build(&install, "0.5.0", "old");
        make_build(&staged, new_version, "new");
        let req = ApplyRequest {
            staged,
            install_dir: install,
            expect: v(new_version),
            exit_when_ready: false,
        };
        Fixture {
            root,
            req,
            updates,
            data,
        }
    }

    fn run_apply(
        fx: &Fixture,
        mover: MoveFn,
        launch: &mut dyn FnMut(&Path) -> LaunchCheck,
    ) -> ApplyRecord {
        run_apply_with_lock(fx, &app_lock_name(), mover, launch)
    }

    static APP_LOCK_SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    /// 每個測試自己的「主程式單一實例」互斥鎖名稱。
    fn app_lock_name() -> String {
        format!(
            "Local\\DeskKit.Test.App.{}.{}",
            std::process::id(),
            APP_LOCK_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )
    }

    fn run_apply_with_lock(
        fx: &Fixture,
        app_lock: &str,
        mover: MoveFn,
        launch: &mut dyn FnMut(&Path) -> LaunchCheck,
    ) -> ApplyRecord {
        let mut env = ApplyEnv {
            updates_dir: fx.updates.clone(),
            data_dir: fx.data.clone(),
            policy: FAST,
            mover,
            launch,
            app_lock_name: app_lock.to_string(),
        };
        apply(&fx.req, &v("0.5.0"), &mut env)
    }

    #[test]
    fn a_second_instance_started_during_the_swap_stops_it_before_any_rename() {
        let fx = setup("second-instance", "0.6.0");
        let lock = app_lock_name();
        // 使用者在舊版結束後又開啟了 DeskKit
        let Some(_running) = claim_lock(&lock) else {
            unreachable!("test lock is unique")
        };
        let mut launched = false;
        let record = run_apply_with_lock(&fx, &lock, move_dir, &mut |_| {
            launched = true;
            LaunchCheck::Healthy
        });
        assert_eq!(record.kind, ApplyKind::Failed);
        assert_eq!(record.reason, Some(ApplyReason::AppRunning));
        assert!(!launched);
        assert_eq!(
            read_install_version(&fx.req.install_dir).as_deref(),
            Some("0.5.0")
        );
        assert!(
            !backup_dir_for(&fx.req.install_dir).exists(),
            "nothing was renamed"
        );
        assert!(read_journal(&fx.updates).is_none());
        assert!(!snapshot::exists(&fx.updates));
    }

    #[test]
    fn a_foreign_journal_is_never_overwritten_or_removed() {
        let fx = setup("foreign-journal", "0.6.0");
        let foreign = SwapJournal {
            id: "earlier".to_string(),
            phase: SwapPhase::Swapped,
            install_dir: absolute(&fx.req.install_dir),
            from: "0.4.0".to_string(),
            to: "0.5.0".to_string(),
        };
        write_journal(&fx.updates, &foreign).unwrap();
        assert_eq!(
            journal_owner(&fx.updates, &fx.req, &v("0.5.0")),
            JournalOwner::Foreign
        );
        let record = run_apply(&fx, move_dir, &mut |_| LaunchCheck::Healthy);
        assert_eq!(record.reason, Some(ApplyReason::Busy));
        assert_eq!(read_journal(&fx.updates), Some(foreign), "untouched");
        assert_eq!(
            read_install_version(&fx.req.install_dir).as_deref(),
            Some("0.5.0")
        );
        // 被拒絕的要求（不比較新）也不會刪掉別人的日誌
        let record = run_apply_at(&fx, &v("0.6.0"));
        assert_eq!(record.reason, Some(ApplyReason::Busy));
        assert!(read_journal(&fx.updates).is_some());
    }

    fn run_apply_at(fx: &Fixture, current: &Version) -> ApplyRecord {
        let mut env = ApplyEnv {
            updates_dir: fx.updates.clone(),
            data_dir: fx.data.clone(),
            policy: FAST,
            mover: move_dir,
            launch: &mut |_| LaunchCheck::Healthy,
            app_lock_name: app_lock_name(),
        };
        apply(&fx.req, current, &mut env)
    }

    #[test]
    fn a_normal_start_yields_only_to_a_real_swap() {
        let name = app_lock_name();
        let updates = temp_root("swap-in-progress").join("updates");
        fs::create_dir_all(&updates).unwrap();
        assert!(
            !lock_held_after(&name, Duration::from_millis(50)),
            "nobody holds it"
        );
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder_name = name.clone();
        let holder = std::thread::spawn(move || {
            let guard = claim_lock(&holder_name);
            let _ = held_tx.send(guard.is_some());
            let _ = release_rx.recv();
            drop(guard);
        });
        assert!(held_rx.recv().unwrap());
        // 鎖被持有但沒有換版日誌（主程式啟動時的清理）：不等、照常啟動
        let started = std::time::Instant::now();
        assert!(!swap_in_progress(&updates, &name, Duration::from_secs(3)));
        assert!(started.elapsed() < Duration::from_secs(1));
        // 有日誌且一直被持有（更新程式在換版）：等到時限後回報正在換版
        fs::write(updates.join(JOURNAL_FILE_NAME), "id=x\n").unwrap();
        assert!(swap_in_progress(
            &updates,
            &name,
            Duration::from_millis(200)
        ));
        // 很快就放開（復原結束）：等待中就回報沒有在進行
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            let _ = release_tx.send(());
        });
        assert!(!swap_in_progress(&updates, &name, Duration::from_secs(3)));
        release.join().unwrap();
        holder.join().unwrap();
        let _ = fs::remove_dir_all(updates.parent().unwrap());
    }

    #[test]
    fn the_handoff_journal_is_reused_and_removed_when_the_request_is_rejected() {
        let fx = setup("handoff", "0.6.0");
        // 更新程式取得鎖時寫下的交接日誌（目前版本已是 0.6.0：這次要求會被拒絕）
        let handoff = begin_journal(&fx.updates, &fx.req, &v("0.6.0"));
        write_journal(&fx.updates, &handoff).unwrap();
        // 同一次交接：沿用編號
        assert_eq!(
            begin_journal(&fx.updates, &fx.req, &v("0.6.0")).id,
            handoff.id
        );
        assert_eq!(
            journal_owner(&fx.updates, &fx.req, &v("0.6.0")),
            JournalOwner::Ours
        );
        // 不比較新：自己的交接日誌被清掉
        let record = run_apply_at(&fx, &v("0.6.0"));
        assert_eq!(record.reason, Some(ApplyReason::NotNewer));
        assert!(read_journal(&fx.updates).is_none());
    }

    #[test]
    fn the_recovery_command_names_its_executable() {
        assert_eq!(
            recovery_exe_from_command(
                r#""C:\Users\a\AppData\Local\DeskKit\updates\recover\deskkit-app.exe" --recover --install-dir "C:\x""#
            ),
            Some(PathBuf::from(
                r"C:\Users\a\AppData\Local\DeskKit\updates\recover\deskkit-app.exe"
            ))
        );
        assert_eq!(recovery_exe_from_command("deskkit-app.exe --recover"), None);
        assert_eq!(
            recovery_exe_from_command(r#""relative.exe" --recover"#),
            None
        );
    }

    #[test]
    fn a_renamed_build_arrives_with_both_markers() {
        let root = temp_root("move-markers");
        let src = root.join("src");
        make_build(&src, "1.0.0", "new");
        let dst = root.join("dst");
        move_dir(&src, &dst).unwrap();
        assert!(is_complete_install(&dst));
        assert!(dst.join(OWNER_MARKER).is_file());
        let _ = fs::remove_dir_all(root);
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn success_writes_the_provisional_result_before_launch_and_clears_the_journal() {
        let fx = setup("ok", "0.6.0");
        let updates = fx.updates.clone();
        let mut seen_at_launch = None;
        let record = run_apply(&fx, move_dir, &mut |exe| {
            // 新版啟動的當下：結果檔已是「已更新」、日誌在「已換入」
            seen_at_launch = Some((
                fs::read_to_string(result_path(&updates)).ok(),
                read_journal(&updates).map(|j| j.phase),
                fs::read_to_string(exe).ok(),
            ));
            LaunchCheck::Healthy
        });
        assert_eq!(record.kind, ApplyKind::Updated, "{record:?}");
        let (result, phase, exe) = seen_at_launch.unwrap();
        assert_eq!(
            ApplyRecord::parse(&result.unwrap()).map(|r| r.kind),
            Some(ApplyKind::Updated)
        );
        assert_eq!(phase, Some(SwapPhase::Swapped));
        assert_eq!(exe.as_deref(), Some("new"));
        assert!(read_journal(&fx.updates).is_none(), "journal removed");
        assert!(
            !snapshot::exists(&fx.updates),
            "snapshot discarded on success"
        );
        assert!(is_complete_install(&fx.req.install_dir));
        assert!(
            fx.req.install_dir.join(OWNER_MARKER).is_file(),
            "marker kept"
        );
        let backup = backup_dir_for(&fx.req.install_dir);
        assert_eq!(read(&backup.join(APP_EXE_NAME)), "old");
        assert!(!fx.req.staged.exists());
    }

    #[test]
    fn failed_or_unready_launch_rolls_back_and_records_before_returning() {
        for (check, reason) in [
            (
                LaunchCheck::Failed("exited with Some(1)".to_string()),
                ApplyReason::LaunchFailed,
            ),
            (LaunchCheck::NotReady, ApplyReason::NotReady),
        ] {
            let fx = setup("rollback", "0.6.0");
            let layout = fx.data.join("layout.json");
            let record = run_apply(&fx, move_dir, &mut |_| {
                // 新版啟動後遷移了版面
                fs::write(&layout, "migrated").unwrap();
                check.clone()
            });
            assert_eq!(read(&layout), "before", "data snapshot restored");
            assert!(!snapshot::exists(&fx.updates));
            // 失敗的新版保留在 `.failed-*`，下次正常啟動才刪除
            let parent = fx.req.install_dir.parent().unwrap();
            let failed: Vec<_> = fs::read_dir(parent)
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().contains(FAILED_INFIX))
                .collect();
            assert_eq!(failed.len(), 1);
            sweep_failed_builds(&fx.req.install_dir);
            assert!(!failed[0].path().exists(), "owned failed build swept");
            assert_eq!(record.kind, ApplyKind::RolledBack);
            assert_eq!(record.reason, Some(reason));
            assert_eq!(read(&fx.req.install_dir.join(APP_EXE_NAME)), "old");
            assert_eq!(
                read(&fx.req.install_dir.join("packages").join("marker.txt")),
                "old"
            );
            assert!(!backup_dir_for(&fx.req.install_dir).exists());
            // 結果檔在回傳（呼叫端重新啟動舊版）之前已是「已還原」
            let written = take_last_result(&fx.updates).unwrap();
            assert_eq!(written.kind, ApplyKind::RolledBack);
            assert_eq!(written.reason, Some(reason));
            assert!(read_journal(&fx.updates).is_none());
        }
    }

    fn failing_mover(_: &Path, _: &Path) -> std::io::Result<()> {
        Err(std::io::Error::other("disk full"))
    }

    #[test]
    fn failed_move_restores_the_backup() {
        let fx = setup("move-fail", "0.6.0");
        let mut never = |_: &Path| -> LaunchCheck { unreachable!("must not launch") };
        let record = run_apply(&fx, failing_mover, &mut never);
        assert_eq!(record.kind, ApplyKind::RolledBack);
        assert_eq!(record.reason, Some(ApplyReason::MoveFailed));
        assert_eq!(read(&fx.req.install_dir.join(APP_EXE_NAME)), "old");
        assert!(fx.req.staged.exists(), "staged build untouched");
        assert!(read_journal(&fx.updates).is_none());
    }

    #[test]
    fn downgrades_mismatched_versions_and_dev_builds_are_refused_without_touching_files() {
        let mut never = |_: &Path| -> LaunchCheck { unreachable!("must not launch") };
        for (tag, version, expect, current_reason) in [
            ("downgrade", "0.4.0", None, ApplyReason::NotNewer),
            ("same", "0.5.0", None, ApplyReason::NotNewer),
            ("mismatch", "0.6.0", Some("0.7.0"), ApplyReason::Incomplete),
        ] {
            let mut fx = setup(tag, version);
            if let Some(e) = expect {
                fx.req.expect = v(e);
            }
            let record = run_apply(&fx, move_dir, &mut never);
            assert_eq!(record.kind, ApplyKind::Failed, "{tag}");
            assert_eq!(record.reason, Some(current_reason), "{tag}");
            assert_eq!(read(&fx.req.install_dir.join(APP_EXE_NAME)), "old");
            assert!(fx.req.staged.exists());
        }
        // 開發建置（安裝目錄沒有 VERSION）
        let fx = setup("dev", "0.6.0");
        fs::remove_file(fx.req.install_dir.join(VERSION_FILE_NAME)).unwrap();
        assert_eq!(
            run_apply(&fx, move_dir, &mut never).reason,
            Some(ApplyReason::NotInstalled)
        );
    }

    /// 寫不進換版日誌就不改名（沒有日誌的換版在斷電後無法自動還原）。
    #[test]
    fn a_journal_write_failure_aborts_before_the_first_rename() {
        let fx = setup("journal-fail", "0.6.0");
        validate_request(&fx.req, &v("0.5.0")).unwrap();
        let result = swap_in(
            &fx.req.staged,
            &fx.req.install_dir,
            FAST,
            move_dir,
            &mut |_| Err(std::io::Error::other("disk full")),
        );
        assert!(matches!(
            result,
            Err(SwapError::Backup(ApplyReason::Journal, _))
        ));
        assert_eq!(read(&fx.req.install_dir.join(APP_EXE_NAME)), "old");
        assert!(!backup_dir_for(&fx.req.install_dir).exists());
    }

    /// 磁碟上的版本已經比新版新（安裝腳本先裝了更新的版本）：不降版。
    #[test]
    fn a_newer_build_already_on_disk_is_never_downgraded() {
        let fx = setup("on-disk-newer", "0.6.0");
        fs::write(fx.req.install_dir.join(VERSION_FILE_NAME), "0.7.0").unwrap();
        assert_eq!(
            validate_request(&fx.req, &v("0.5.0")),
            Err(ApplyReason::NotNewer)
        );
        fs::write(fx.req.install_dir.join(VERSION_FILE_NAME), "0.6.0").unwrap();
        assert_eq!(
            validate_request(&fx.req, &v("0.5.0")),
            Err(ApplyReason::NotNewer)
        );
    }

    /// 取鎖會重試：剛結束的復原釋放鎖後，更新程式仍能取得；一直被佔用則放棄。
    #[test]
    fn the_updater_retries_the_lock_briefly() {
        let name = format!("Local\\DeskKit.Test.LockRetry.{}", std::process::id());
        let (tx, rx) = std::sync::mpsc::channel();
        let holder_name = name.clone();
        let holder = std::thread::spawn(move || {
            let held = claim_lock(&holder_name);
            assert!(held.is_some());
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(600));
            drop(held);
        });
        rx.recv().unwrap();
        assert!(claim_lock_with_retry(&name, Duration::from_millis(200)).is_none());
        assert!(claim_lock_with_retry(&name, Duration::from_secs(5)).is_some());
        holder.join().unwrap();
    }

    #[test]
    fn foreign_previous_folder_and_foreign_install_dir_are_never_touched() {
        let fx = setup("foreign-prev", "0.6.0");
        let backup = backup_dir_for(&fx.req.install_dir);
        fs::create_dir_all(&backup).unwrap();
        fs::write(backup.join("thesis.docx"), "precious").unwrap();
        let mut never = |_: &Path| -> LaunchCheck { unreachable!("must not launch") };
        let record = run_apply(&fx, move_dir, &mut never);
        assert_eq!(record.reason, Some(ApplyReason::ForeignFolder));
        assert_eq!(read(&backup.join("thesis.docx")), "precious");
        assert_eq!(read(&fx.req.install_dir.join(APP_EXE_NAME)), "old");
        // `swap_in` 本身也拒絕（不經過驗證直接呼叫）
        let result = swap_in(
            &fx.req.staged,
            &fx.req.install_dir,
            FAST,
            move_dir,
            &mut |_| Ok(()),
        );
        assert!(matches!(
            result,
            Err(SwapError::Backup(ApplyReason::ForeignFolder, _))
        ));
        assert_eq!(read(&backup.join("thesis.docx")), "precious");

        // 安裝目錄不是 DeskKit
        let fx = setup("foreign-install", "0.6.0");
        fs::remove_file(fx.req.install_dir.join(VERSION_FILE_NAME)).unwrap();
        fs::remove_file(fx.req.install_dir.join(APP_EXE_NAME)).unwrap();
        assert_eq!(
            run_apply(&fx, move_dir, &mut never).reason,
            Some(ApplyReason::ForeignFolder)
        );
        assert!(fx.req.install_dir.join("packages").is_dir());
    }

    #[test]
    fn older_installs_get_the_ownership_marker_and_old_owned_backups_are_replaced() {
        let fx = setup("marker", "0.6.0");
        assert!(!fx.req.install_dir.join(OWNER_MARKER).exists());
        let backup = backup_dir_for(&fx.req.install_dir);
        make_build(&backup, "0.4.0", "older");
        validate_request(&fx.req, &v("0.5.0")).unwrap();
        assert!(fx.req.install_dir.join(OWNER_MARKER).is_file());
        swap_in(
            &fx.req.staged,
            &fx.req.install_dir,
            FAST,
            move_dir,
            &mut |_| Ok(()),
        )
        .unwrap();
        assert_eq!(read(&backup.join(APP_EXE_NAME)), "old");
    }

    #[test]
    fn a_locked_file_in_the_install_dir_stops_the_update_before_any_change() {
        let fx = setup("locked", "0.6.0");
        // 模擬防毒軟體或檔案總管開著安裝目錄內的檔案（不允許共用刪除）
        let locked = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(1) // FILE_SHARE_READ
                .open(fx.req.install_dir.join(APP_EXE_NAME))
                .unwrap()
        };
        let mut never = |_: &Path| -> LaunchCheck { unreachable!("must not launch") };
        let record = run_apply(&fx, move_dir, &mut never);
        drop(locked);
        assert_eq!(record.kind, ApplyKind::Failed);
        assert_eq!(record.reason, Some(ApplyReason::InUse));
        assert_eq!(read(&fx.req.install_dir.join(APP_EXE_NAME)), "old");
        assert!(fx.req.staged.exists());
        assert!(read_journal(&fx.updates).is_none());
    }

    #[test]
    fn move_dir_never_deletes_an_existing_destination() {
        let root = temp_root("move");
        let src = root.join("src");
        make_build(&src, "1.0.0", "copied");
        let dst = root.join("dst");
        fs::create_dir_all(&dst).unwrap();
        fs::write(dst.join("keep.txt"), "mine").unwrap();
        assert!(move_dir(&src, &dst).is_err());
        assert_eq!(read(&dst.join("keep.txt")), "mine");
        // 複製後備援（模擬跨磁碟）：結果與改名相同，最後才有完成標記
        let dst2 = root.join("dst2");
        fs::create_dir(&dst2).unwrap();
        fill_build(&src, &dst2, &mut |_| Ok(())).unwrap();
        assert_eq!(read(&dst2.join("packages").join("marker.txt")), "copied");
        assert!(is_complete_install(&dst2));
        // 外人的 `.failed-*` 不會被清掉
        let foreign = root.join(format!("dst{FAILED_INFIX}1"));
        fs::create_dir_all(&foreign).unwrap();
        fs::write(foreign.join("notes.txt"), "mine").unwrap();
        sweep_failed_builds(&root.join("dst"));
        assert!(foreign.join("notes.txt").is_file());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn ready_marker_is_written_only_while_an_update_waits() {
        let root = temp_root("ready");
        mark_ready(&root, &v("0.6.0"));
        assert!(ready_version(&root).is_none(), "no journal, no marker");
        fs::write(
            journal_path(&root),
            "id=swap-9\nphase=swapped\ninstall_dir=C:\\DeskKit\n",
        )
        .unwrap();
        mark_ready(&root, &v("0.6.0"));
        assert_eq!(ready_version(&root), Some(v("0.6.0")));
        // 只接受這個行程、這次換版、這個版本的標記
        let pid = std::process::id();
        assert!(ready_matches(&root, &v("0.6.0"), pid, "swap-9"));
        assert!(!ready_matches(&root, &v("0.6.0"), pid + 1, "swap-9"));
        assert!(!ready_matches(&root, &v("0.6.0"), pid, "swap-8"));
        assert!(!ready_matches(&root, &v("0.7.0"), pid, "swap-9"));
        assert!(ready_matches(&root, &v("0.6.0"), pid, ""), "legacy journal");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn an_expired_retry_policy_tries_once_and_never_sleeps() {
        let calls = std::cell::Cell::new(0);
        let policy = RetryPolicy {
            attempts: 2,
            delay: Duration::from_millis(50),
            deadline: Some(
                std::time::Instant::now()
                    .checked_sub(Duration::from_millis(1))
                    .unwrap(),
            ),
        };
        let result = retry(policy, || {
            calls.set(calls.get() + 1);
            Err::<(), _>(std::io::Error::other("locked"))
        });
        assert!(result.is_err());
        assert_eq!(calls.get(), 1, "an expired budget must not retry");
    }

    #[test]
    fn result_records_round_trip_and_are_consumed_once() {
        let record = ApplyRecord::new(
            ApplyKind::RolledBack,
            &v("0.5.0"),
            &v("0.6.0"),
            Some(ApplyReason::NotReady),
        )
        .with_detail("第一行\n第二行");
        let parsed = ApplyRecord::parse(&record.to_text()).unwrap();
        assert_eq!(parsed.kind, ApplyKind::RolledBack);
        assert_eq!(parsed.reason, Some(ApplyReason::NotReady));
        assert_eq!(parsed.detail, "第一行 第二行");
        assert_eq!(parsed.to, "0.6.0");
        assert_eq!(parsed.snapshot, SnapshotState::Taken);
        for state in [SnapshotState::Skipped, SnapshotState::RestoreFailed] {
            let marked = record.clone().with_snapshot(state);
            assert_eq!(
                ApplyRecord::parse(&marked.to_text()).map(|r| r.snapshot),
                Some(state)
            );
        }
        assert!(ApplyRecord::parse("garbage").is_none());
        for reason in ApplyReason::ALL {
            assert_eq!(ApplyReason::parse(reason.key()), Some(reason));
            let copy = reason.copy();
            assert!(
                copy.ends_with('。') || copy.ends_with("再試"),
                "{reason:?} has a next step"
            );
        }
        let root = temp_root("result");
        fs::write(result_path(&root), record.to_text()).unwrap();
        assert_eq!(
            take_last_result(&root).map(|r| r.kind),
            Some(ApplyKind::RolledBack)
        );
        assert!(take_last_result(&root).is_none());
        let _ = fs::remove_dir_all(root);
    }
}
