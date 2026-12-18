//! 應用程式內更新的宿主端（`FP-24`）：背景檢查與下載、對應到管理中心的「軟體更新」卡片、每天最多一次的
//! 自動檢查，以及在使用者同意重新啟動（或結束 DeskKit）時把已校驗的新版交給更新程式
//! （[`crate::apply_update`]）。
//!
//! 所有網路與檔案工作（啟動時的復原與清理、下載、自我檢查、更新程式複本）都在背景執行緒；UI 執行緒
//! 只在 [`UpdateService::tick`] 以 `try_recv` 收結果、讀取原子進度值。網路來源以 [`ReleaseSource`]
//! 注入，測試用假端點（不連網）。

#![forbid(unsafe_code)]

mod startup;
mod view;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use deskkit_common::semver::Version;
use deskkit_common::ui_copy;
use deskkit_connect::updates::{
    CheckOutcome, DownloadOutcome, DownloadProgress, ReleaseInfo, ReleaseSource, check_for_update,
    download_and_stage,
};
use deskkit_render::{ManagerUpdateAction, ManagerUpdateCommand, ManagerUpdateView};

use crate::apply_update::{
    APPLY_UPDATE_ARG, ApplyKind, ApplyRecord, EXIT_WHEN_READY_ARG, EXPECT_VERSION_ARG,
    INSTALL_DIR_ARG, is_installed_copy, take_last_result,
};
use startup::{Prepare, StartupInput, StartupResult};
pub use startup::{PreparedHandoff, finish_after_ready, recover_before_load};
pub use view::{ViewContext, update_view};

/// 自動檢查的間隔（每天最多一次）。
pub const AUTO_CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// 啟動後多久才做第一次自動檢查（不與冷啟動搶資源）。
const AUTO_CHECK_STARTUP_DELAY: Duration = Duration::from_secs(90);
/// 下載進度最多每隔這麼久讓畫面更新一次（約每秒 4 次）。
const PROGRESS_REFRESH: Duration = Duration::from_millis(250);
/// 無法建立自動檢查的背景執行緒（資源不足）後多久再試：不讓主迴圈每次喚醒都重試而空轉。
const AUTO_CHECK_SPAWN_BACKOFF: Duration = Duration::from_secs(5 * 60);
/// 下載前要求的剩餘空間：安裝包本身、解開後的內容與換版時的複製各一份。
const DISK_SPACE_FACTOR: u64 = 3;
/// 偏好設定檔名（`%LOCALAPPDATA%\DeskKit`）。
const PREFS_FILE_NAME: &str = "update-settings.txt";

/// 更新的狀態機。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateState {
    /// 還沒檢查過（這次執行）
    Idle,
    /// 檢查中
    Checking,
    /// 已是最新版本
    UpToDate {
        /// 檢查時間（UNIX 秒）
        checked_unix: u64,
    },
    /// 有新版本
    Available(ReleaseInfo),
    /// 下載、校驗與自我檢查中
    Downloading(ReleaseInfo),
    /// 已下載並校驗，等使用者同意重新啟動（或結束 DeskKit 時安裝）
    ReadyToInstall {
        /// 已準備好的新版與更新程式
        prepared: PreparedHandoff,
        /// 使用者按了「稍後」
        deferred: bool,
    },
    /// 已交給更新程式，DeskKit 即將結束
    Installing(Version),
    /// 連不上更新伺服器
    Offline,
    /// 校驗碼不符
    HashMismatch,
    /// 其他失敗（給使用者看的原因，附下一步）
    Failed(String),
}

/// 偏好設定（`鍵=值` 純文字，不依賴 JSON）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePrefs {
    /// 是否每天自動檢查
    pub auto_check: bool,
    /// 上一次檢查（自動或手動）開始的時間（UNIX 秒）
    pub last_check_unix: u64,
    /// 已經以系統匣通知過的版本（同一版只通知一次）
    pub notified_version: String,
    /// 使用者選擇略過的版本（自動檢查不通知、不顯示藍點）
    pub skipped_version: String,
}

impl Default for UpdatePrefs {
    fn default() -> Self {
        Self {
            auto_check: true,
            last_check_unix: 0,
            notified_version: String::new(),
            skipped_version: String::new(),
        }
    }
}

impl UpdatePrefs {
    fn parse(text: &str) -> Self {
        let mut prefs = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "auto_check" => prefs.auto_check = value != "false",
                "last_check_unix" => prefs.last_check_unix = value.parse().unwrap_or(0),
                "notified_version" => prefs.notified_version = value.to_string(),
                "skipped_version" => prefs.skipped_version = value.to_string(),
                _ => {}
            }
        }
        prefs
    }

    fn to_text(&self) -> String {
        let clean = |s: &str| s.replace(['\r', '\n'], "");
        format!(
            "auto_check={}\nlast_check_unix={}\nnotified_version={}\nskipped_version={}\n",
            self.auto_check,
            self.last_check_unix,
            clean(&self.notified_version),
            clean(&self.skipped_version)
        )
    }

    fn is_skipped(&self, version: &Version) -> bool {
        !self.skipped_version.is_empty() && self.skipped_version == version.to_string()
    }
}

/// 自動檢查是否到期（時鐘倒退時視為到期）。
#[must_use]
pub fn auto_check_due(last_check_unix: u64, now_unix: u64) -> bool {
    now_unix < last_check_unix || now_unix - last_check_unix >= AUTO_CHECK_INTERVAL.as_secs()
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// 檢查結果對應到的狀態。
#[must_use]
pub fn state_after_check(outcome: CheckOutcome, now: u64) -> UpdateState {
    match outcome {
        CheckOutcome::UpToDate { .. } => UpdateState::UpToDate { checked_unix: now },
        CheckOutcome::Available(info) => UpdateState::Available(info),
        CheckOutcome::Offline(detail) => {
            tracing::info!(%detail, "檢查更新：無法連線");
            UpdateState::Offline
        }
        CheckOutcome::Failed(reason) => UpdateState::Failed(reason),
    }
}

/// 背景工作的結果。
enum JobResult {
    Check {
        outcome: CheckOutcome,
        auto: bool,
    },
    Download {
        info: ReleaseInfo,
        outcome: Result<PreparedHandoff, DownloadOutcome>,
    },
}

/// 主迴圈要處理的事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateEvent {
    /// 在系統匣顯示一次通知（標題、內文）；點擊通知開啟「軟體更新」
    Notify(String, String),
    /// 交給更新程式、DeskKit 即將重新啟動（系統匣短訊息）
    Restarting(String, String),
}

/// 下載速度的指數移動平均（新樣本占 30%）。
fn smooth_rate(previous: Option<f64>, sample: f64) -> f64 {
    previous.map_or(sample, |rate| rate * 0.7 + sample * 0.3)
}

/// 剩餘秒數；速度太慢或還沒有樣本時不顯示。
fn eta_secs(done: u64, total: u64, rate: Option<f64>) -> Option<u64> {
    let rate = rate.filter(|r| *r >= 1024.0)?;
    #[allow(clippy::cast_precision_loss)]
    let left = total.saturating_sub(done) as f64 / rate;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    (left.is_finite() && left < 24.0 * 3600.0).then(|| left.ceil() as u64)
}

/// 應用程式內更新服務（UI 執行緒擁有）。
pub struct UpdateService {
    current: Version,
    updates_dir: PathBuf,
    prefs_path: PathBuf,
    prefs: UpdatePrefs,
    state: UpdateState,
    revision: u64,
    job: Option<Receiver<JobResult>>,
    /// 啟動時的復原、清理與讀回「已可安裝」（完成前不開始下載）
    startup: Option<Receiver<StartupResult>>,
    source: Arc<dyn ReleaseSource>,
    prepare: Prepare,
    progress: Option<Arc<DownloadProgress>>,
    last_progress: (u64, Instant),
    /// 平滑後的下載速度（位元組／秒；指數移動平均，剩餘時間不會忽大忽小）
    download_rate: Option<f64>,
    minute_seen: u64,
    /// 安裝程式安裝的安裝目錄（開發建置為 `None`：可以檢查，不能安裝）
    install_dir: Option<PathBuf>,
    /// 這次執行允許自動檢查（限時執行與壓測時關閉）
    auto_allowed: bool,
    started: Instant,
    last_result: Option<ApplyRecord>,
    /// 上次更新沒有完成（啟動時在系統匣通知一次）
    last_update_failed: bool,
    exit_requested: bool,
    /// 自動檢查的背景執行緒建立失敗後，到這個時間之前不再自動檢查
    auto_retry_at: Option<Instant>,
}

impl UpdateService {
    /// 建立服務：讀取偏好設定與上次更新結果；復原中斷的更新、讀回「已可安裝」與清理暫存在背景執行。
    pub fn new(
        data_dir: &Path,
        current: Version,
        source: Arc<dyn ReleaseSource>,
        install_dir: Option<PathBuf>,
        auto_allowed: bool,
    ) -> Self {
        Self::with_copier(
            data_dir,
            current,
            source,
            install_dir,
            auto_allowed,
            startup::copy_updater,
        )
    }

    fn with_copier(
        data_dir: &Path,
        current: Version,
        source: Arc<dyn ReleaseSource>,
        install_dir: Option<PathBuf>,
        auto_allowed: bool,
        copy_updater: startup::CopyUpdater,
    ) -> Self {
        let updates_dir = data_dir.join("updates");
        let prefs_path = data_dir.join(PREFS_FILE_NAME);
        let prefs = fs::read_to_string(&prefs_path)
            .map(|t| UpdatePrefs::parse(&t))
            .unwrap_or_default();
        let last = take_last_result(&updates_dir);
        let startup = spawn_startup(StartupInput {
            updates_dir: updates_dir.clone(),
            staging_dir: data_dir.join("staging"),
            install_dir: install_dir.clone(),
            current: current.clone(),
            copy_updater,
        });
        Self {
            last_update_failed: last.as_ref().is_some_and(|r| r.kind != ApplyKind::Updated),
            last_result: last,
            current,
            updates_dir,
            prefs_path,
            prefs,
            state: UpdateState::Idle,
            revision: 1,
            job: None,
            startup,
            source,
            prepare: Arc::new(startup::prepare_handoff),
            progress: None,
            last_progress: (0, Instant::now()),
            download_rate: None,
            minute_seen: now_unix() / 60,
            install_dir,
            auto_allowed,
            started: Instant::now(),
            exit_requested: false,
            auto_retry_at: None,
        }
    }

    /// 測試用：替換自我檢查與更新程式準備。
    #[cfg(test)]
    fn with_prepare(mut self, prepare: Prepare) -> Self {
        self.prepare = prepare;
        self
    }

    /// 上次更新沒有完成時要在系統匣通知的內容（啟動時取一次）。
    pub fn startup_notice(&self) -> Option<(String, String)> {
        if !self.last_update_failed {
            return None;
        }
        let view = update_view(&UpdateState::Idle, &self.context(None));
        Some((
            ui_copy::UPDATE_ROLLED_BACK_NOTIFY_TITLE.to_string(),
            view.caption,
        ))
    }

    /// 目前狀態（測試用）。
    #[cfg(test)]
    pub const fn state(&self) -> &UpdateState {
        &self.state
    }

    fn context(&self, progress: Option<(u64, u64)>) -> ViewContext<'_> {
        ViewContext {
            current: Some(&self.current),
            can_install: self.install_dir.is_some(),
            last_result: self.last_result.as_ref(),
            skipped: Some(self.prefs.skipped_version.as_str()).filter(|s| !s.is_empty()),
            progress,
            eta_secs: progress.and_then(|(done, total)| eta_secs(done, total, self.download_rate)),
            now: now_unix(),
        }
    }

    /// 管理中心更新卡片的內容。
    pub fn view(&self) -> ManagerUpdateView {
        let progress = self.progress.as_ref().map(|p| p.snapshot());
        let mut view = update_view(&self.state, &self.context(progress));
        view.auto_check = self.prefs.auto_check;
        view.revision = self.revision;
        view
    }

    /// 狀態版本號（每次改變都前進）。
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// 已交給更新程式，主迴圈應寫入資料並結束。
    pub const fn exit_requested(&self) -> bool {
        self.exit_requested
    }

    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn set_state(&mut self, state: UpdateState) {
        self.state = state;
        self.bump();
    }

    fn save_prefs(&self) {
        if let Some(parent) = self.prefs_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Err(err) = deskkit_common::atomic_file::write_atomic(
            &self.prefs_path,
            self.prefs.to_text().as_bytes(),
            false,
        ) {
            tracing::warn!(error = %err, "無法寫入更新偏好設定");
        }
    }

    /// 管理中心的指令。
    pub fn command(&mut self, cmd: ManagerUpdateCommand) -> Option<UpdateEvent> {
        match cmd {
            ManagerUpdateCommand::Run(ManagerUpdateAction::Check) => self.start_check(false),
            ManagerUpdateCommand::Run(ManagerUpdateAction::Install) => self.start_download(),
            ManagerUpdateCommand::Run(ManagerUpdateAction::Cancel) => {
                if let Some(progress) = &self.progress {
                    progress.cancel();
                }
            }
            ManagerUpdateCommand::Run(ManagerUpdateAction::OpenNotes) => self.open_notes(),
            ManagerUpdateCommand::Run(ManagerUpdateAction::SkipVersion) => {
                if let UpdateState::Available(info) = &self.state {
                    self.prefs.skipped_version = info.version.to_string();
                    self.save_prefs();
                    self.bump();
                }
            }
            ManagerUpdateCommand::Run(ManagerUpdateAction::RestartToUpdate) => {
                if let UpdateState::ReadyToInstall { prepared, .. } = &self.state {
                    let prepared = prepared.clone();
                    return self.hand_off(&prepared, false);
                }
            }
            ManagerUpdateCommand::Run(ManagerUpdateAction::Later) => {
                if let UpdateState::ReadyToInstall { deferred, .. } = &mut self.state {
                    *deferred = true;
                    self.bump();
                }
            }
            ManagerUpdateCommand::Run(ManagerUpdateAction::OpenLogs) => {
                let dir = crate::logging::default_log_dir();
                if !deskkit_desktop::open_folder_in_explorer(&dir) {
                    tracing::warn!(dir = %dir.display(), "無法開啟日誌資料夾");
                }
            }
            ManagerUpdateCommand::Run(ManagerUpdateAction::ReportIssue) => {
                let url = deskkit_connect::updates::new_issue_url();
                if !deskkit_desktop::open_safe_external_uri(&url) {
                    tracing::warn!(%url, "無法開啟回報問題頁");
                }
            }
            ManagerUpdateCommand::SetAutoCheck(enable) => {
                self.prefs.auto_check = enable;
                self.save_prefs();
                self.bump();
            }
        }
        None
    }

    /// 使用者結束 DeskKit 時：有已可安裝的更新就交給更新程式（新版就緒後自行結束，不違背「結束」）。
    pub fn install_on_exit(&mut self) -> bool {
        let UpdateState::ReadyToInstall { prepared, .. } = &self.state else {
            return false;
        };
        let prepared = prepared.clone();
        self.hand_off(&prepared, true);
        self.exit_requested
    }

    fn open_notes(&self) {
        let url = match &self.state {
            UpdateState::Available(info) | UpdateState::Downloading(info) => info.notes_url.clone(),
            _ => None,
        };
        // 網址在解析時已確認是釘選儲存庫的發行頁；開啟前再確認一次
        if let Some(url) = url.filter(|u| deskkit_connect::updates::is_release_page_url(u)) {
            if !deskkit_desktop::open_safe_external_uri(&url) {
                tracing::warn!(%url, "無法開啟版本說明");
            }
        }
    }

    fn busy(&self) -> bool {
        self.job.is_some()
            || self.startup.is_some()
            || matches!(
                self.state,
                UpdateState::Installing(_) | UpdateState::ReadyToInstall { .. }
            )
    }

    fn start_check(&mut self, auto: bool) {
        if self.job.is_some()
            || matches!(
                self.state,
                UpdateState::Installing(_) | UpdateState::ReadyToInstall { .. }
            )
        {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let source = Arc::clone(&self.source);
        let current = self.current.clone();
        let spawned = std::thread::Builder::new()
            .name("deskkit-update-check".into())
            .spawn(move || {
                let outcome = check_for_update(source.as_ref(), &current);
                let _ = tx.send(JobResult::Check { outcome, auto });
                // 主迴圈沒有輪詢（`FP-11`）：完成時叫醒 UI 執行緒收結果
                deskkit_desktop::wake_ui_thread();
            });
        match spawned {
            Ok(_) => {
                self.prefs.last_check_unix = now_unix();
                self.save_prefs();
                self.job = Some(rx);
                if !auto {
                    self.set_state(UpdateState::Checking);
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "無法建立檢查更新的背景工作");
                if auto {
                    self.auto_retry_at = Some(Instant::now() + AUTO_CHECK_SPAWN_BACKOFF);
                } else {
                    self.set_state(UpdateState::Failed(
                        ui_copy::UPDATE_ERROR_NO_RESOURCES.to_string(),
                    ));
                }
            }
        }
    }

    fn start_download(&mut self) {
        let UpdateState::Available(info) = &self.state else {
            return;
        };
        if self.busy() || self.install_dir.is_none() {
            return;
        }
        let info = info.clone();
        let (tx, rx) = mpsc::channel();
        let job = DownloadJob {
            source: Arc::clone(&self.source),
            current: self.current.clone(),
            updates_dir: self.updates_dir.clone(),
            prepare: Arc::clone(&self.prepare),
            progress: Arc::new(DownloadProgress::default()),
            info: info.clone(),
        };
        let progress = Arc::clone(&job.progress);
        let spawned = std::thread::Builder::new()
            .name("deskkit-update-download".into())
            .spawn(move || {
                let outcome = job.run();
                let _ = tx.send(JobResult::Download {
                    info: job.info,
                    outcome,
                });
                deskkit_desktop::wake_ui_thread();
            });
        match spawned {
            Ok(_) => {
                self.job = Some(rx);
                self.progress = Some(progress);
                self.last_progress = (0, Instant::now());
                self.download_rate = None;
                self.set_state(UpdateState::Downloading(info));
            }
            Err(err) => {
                tracing::warn!(error = %err, "無法建立下載更新的背景工作");
                self.set_state(UpdateState::Failed(
                    ui_copy::UPDATE_ERROR_NO_RESOURCES.to_string(),
                ));
            }
        }
    }

    /// 下一次需要 [`Self::tick`] 的時間（主迴圈與管理中心的喚醒計畫，`FP-11`）。背景的檢查、下載與
    /// 啟動工作完成時自行叫醒 UI 執行緒，這裡只在管理中心開著且下載中時以 [`PROGRESS_REFRESH`] 更新
    /// 進度；其餘為自動檢查的到期時間，與管理中心開著時「N 分鐘前」的下一個整分。
    #[must_use]
    pub fn next_due(&self, now: Instant, manager_open: bool) -> Option<Instant> {
        if self.job.is_some() || self.startup.is_some() {
            return (manager_open && self.progress.is_some()).then(|| now + PROGRESS_REFRESH);
        }
        let idle = matches!(self.state, UpdateState::Idle | UpdateState::UpToDate { .. });
        let now_unix = now_unix();
        let auto = (self.auto_allowed && self.prefs.auto_check && idle).then(|| {
            let left = if now_unix < self.prefs.last_check_unix {
                0
            } else {
                (self.prefs.last_check_unix + AUTO_CHECK_INTERVAL.as_secs())
                    .saturating_sub(now_unix)
            };
            let due =
                (now + Duration::from_secs(left)).max(self.started + AUTO_CHECK_STARTUP_DELAY);
            self.auto_retry_at.map_or(due, |retry| due.max(retry))
        });
        let minute = (manager_open && matches!(self.state, UpdateState::UpToDate { .. }))
            .then(|| now + Duration::from_secs(60 - now_unix % 60));
        auto.into_iter().chain(minute).min()
    }

    /// 每輪主迴圈（與管理中心開啟期間）呼叫：收背景結果、更新進度與相對時間、到期時自動檢查。
    pub fn tick(&mut self) -> Option<UpdateEvent> {
        self.poll_startup();
        if let Some(rx) = &self.job {
            match rx.try_recv() {
                Ok(result) => {
                    self.job = None;
                    self.progress = None;
                    return self.finish(result);
                }
                Err(TryRecvError::Empty) => {
                    self.refresh_progress();
                    return None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.job = None;
                    self.progress = None;
                    self.set_state(UpdateState::Failed(
                        ui_copy::UPDATE_ERROR_JOB_ABORTED.to_string(),
                    ));
                    return None;
                }
            }
        }
        // 「剛剛檢查」→「1 分鐘前」：只在分鐘改變時讓畫面更新（管理中心關著時沒有人看，也不會因此醒來）
        let minute = now_unix() / 60;
        if minute != self.minute_seen {
            self.minute_seen = minute;
            if matches!(self.state, UpdateState::UpToDate { .. }) {
                self.bump();
            }
        }
        if self.auto_allowed
            && self.prefs.auto_check
            && matches!(self.state, UpdateState::Idle | UpdateState::UpToDate { .. })
            && self.started.elapsed() >= AUTO_CHECK_STARTUP_DELAY
            && self
                .auto_retry_at
                .is_none_or(|retry| Instant::now() >= retry)
            && auto_check_due(self.prefs.last_check_unix, now_unix())
        {
            self.start_check(true);
        }
        None
    }

    fn poll_startup(&mut self) {
        let Some(rx) = &self.startup else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => StartupResult::default(),
        };
        self.startup = None;
        if let Some(prepared) = result.ready {
            if matches!(self.state, UpdateState::Idle | UpdateState::UpToDate { .. }) {
                self.set_state(UpdateState::ReadyToInstall {
                    prepared,
                    deferred: false,
                });
            }
        }
    }

    /// 下載進度有變化且距離上次更新至少 [`PROGRESS_REFRESH`] 時讓畫面更新。
    fn refresh_progress(&mut self) {
        let Some(progress) = &self.progress else {
            return;
        };
        let (done, _) = progress.snapshot();
        let (seen, at) = self.last_progress;
        let elapsed = at.elapsed();
        if done != seen && elapsed >= PROGRESS_REFRESH {
            #[allow(clippy::cast_precision_loss)]
            let sample = done.saturating_sub(seen) as f64 / elapsed.as_secs_f64().max(0.001);
            self.download_rate = Some(smooth_rate(self.download_rate, sample));
            self.last_progress = (done, Instant::now());
            self.bump();
        }
    }

    fn finish(&mut self, result: JobResult) -> Option<UpdateEvent> {
        match result {
            JobResult::Check { outcome, auto } => self.finish_check(outcome, auto),
            JobResult::Download { info, outcome } => match outcome {
                Ok(prepared) => {
                    let version = prepared.staged.version.to_string();
                    self.set_state(UpdateState::ReadyToInstall {
                        prepared,
                        deferred: false,
                    });
                    Some(UpdateEvent::Notify(
                        ui_copy::UPDATE_READY_NOTIFY_TITLE.replace("{version}", &version),
                        ui_copy::UPDATE_READY_NOTIFY_BODY.to_string(),
                    ))
                }
                Err(DownloadOutcome::Canceled) => {
                    tracing::info!("已取消下載更新");
                    self.set_state(UpdateState::Available(info));
                    None
                }
                Err(DownloadOutcome::Offline(detail)) => {
                    tracing::info!(%detail, "下載更新：連線中斷");
                    self.set_state(UpdateState::Offline);
                    None
                }
                Err(DownloadOutcome::HashMismatch(mismatch)) => {
                    tracing::warn!(expected = %mismatch.expected, actual = %mismatch.actual, "更新安裝包校驗碼不符");
                    self.set_state(UpdateState::HashMismatch);
                    None
                }
                Err(DownloadOutcome::Failed(reason)) => {
                    self.set_state(UpdateState::Failed(reason));
                    None
                }
                Err(DownloadOutcome::Staged(_)) => None,
            },
        }
    }

    fn finish_check(&mut self, outcome: CheckOutcome, auto: bool) -> Option<UpdateEvent> {
        let state = state_after_check(outcome, now_unix());
        // 自動檢查失敗（離線等）不改變畫面，明天再試
        if auto
            && !matches!(
                state,
                UpdateState::Available(_) | UpdateState::UpToDate { .. }
            )
        {
            return None;
        }
        let notify = match (&state, auto) {
            (UpdateState::Available(info), true)
                if self.prefs.notified_version != info.version.to_string()
                    && !self.prefs.is_skipped(&info.version) =>
            {
                self.prefs.notified_version = info.version.to_string();
                self.save_prefs();
                Some(UpdateEvent::Notify(
                    ui_copy::UPDATE_NOTIFY_TITLE.to_string(),
                    ui_copy::UPDATE_NOTIFY_BODY.replace("{version}", &info.version.to_string()),
                ))
            }
            _ => None,
        };
        self.set_state(state);
        notify
    }

    /// 以 `--apply-update` 啟動已準備好的更新程式，並要求主程式結束。`on_exit` 為真時新版就緒後
    /// 自行結束（使用者是要結束 DeskKit）。
    fn hand_off(&mut self, prepared: &PreparedHandoff, on_exit: bool) -> Option<UpdateEvent> {
        let Some(install_dir) = self.install_dir.clone() else {
            self.set_state(UpdateState::Failed(ui_copy::UPDATE_UNSUPPORTED.to_string()));
            return None;
        };
        let staged = &prepared.staged;
        let mut command = Command::new(&prepared.updater_exe);
        command
            .arg(APPLY_UPDATE_ARG)
            .arg(&staged.root)
            .arg(INSTALL_DIR_ARG)
            .arg(&install_dir)
            .arg(EXPECT_VERSION_ARG)
            .arg(staged.version.to_string())
            .current_dir(prepared.updater_exe.parent().unwrap_or(&self.updates_dir));
        if on_exit {
            command.arg(EXIT_WHEN_READY_ARG);
        }
        match command.spawn() {
            Ok(_) => {
                tracing::info!(version = %staged.version, on_exit, "已交給更新程式，DeskKit 即將結束");
                startup::clear_pending(&self.updates_dir);
                self.exit_requested = true;
                self.set_state(UpdateState::Installing(staged.version.clone()));
                (!on_exit).then(|| {
                    UpdateEvent::Restarting(
                        ui_copy::UPDATE_RESTARTING_TITLE.to_string(),
                        ui_copy::UPDATE_RESTARTING_BODY.to_string(),
                    )
                })
            }
            Err(err) => {
                tracing::warn!(error = %err, "無法啟動更新程式");
                self.set_state(UpdateState::Failed(
                    ui_copy::UPDATE_ERROR_UPDATER.to_string(),
                ));
                None
            }
        }
    }
}

/// 下載工作（背景執行緒擁有）。
struct DownloadJob {
    source: Arc<dyn ReleaseSource>,
    current: Version,
    updates_dir: PathBuf,
    prepare: Prepare,
    progress: Arc<DownloadProgress>,
    info: ReleaseInfo,
}

impl DownloadJob {
    fn run(&self) -> Result<PreparedHandoff, DownloadOutcome> {
        // 先確認空間：安裝包、解開後的內容與換版的複製
        let need = self.info.bundle_size.saturating_mul(DISK_SPACE_FACTOR);
        if deskkit_desktop::free_disk_bytes(&self.updates_dir).is_some_and(|free| free < need) {
            return Err(DownloadOutcome::Failed(
                ui_copy::UPDATE_ERROR_DISK_SPACE.replace("{need}", &view::megabytes(need)),
            ));
        }
        let staged = match download_and_stage(
            self.source.as_ref(),
            &self.info,
            &self.current,
            &self.updates_dir,
            &self.progress,
        ) {
            DownloadOutcome::Staged(staged) => staged,
            other => return Err(other),
        };
        let prepared = (self.prepare)(&staged, &self.updates_dir).and_then(|updater_exe| {
            startup::save_pending(&self.updates_dir, &staged).map_err(|err| {
                tracing::warn!(error = %err, "無法記下已可安裝的更新");
                ui_copy::UPDATE_ERROR_DISK.to_string()
            })?;
            Ok(updater_exe)
        });
        match prepared {
            Ok(updater_exe) => Ok(PreparedHandoff {
                staged,
                updater_exe,
            }),
            Err(reason) => {
                let _ = fs::remove_dir_all(&staged.work_dir);
                Err(DownloadOutcome::Failed(reason))
            }
        }
    }
}

fn spawn_startup(input: StartupInput) -> Option<Receiver<StartupResult>> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("deskkit-update-startup".into())
        .spawn(move || {
            let _ = tx.send(startup::run_startup(&input));
            deskkit_desktop::wake_ui_thread();
        });
    match spawned {
        Ok(_) => Some(rx),
        Err(err) => {
            tracing::warn!(error = %err, "無法建立更新的啟動背景工作");
            None
        }
    }
}

/// 目前執行檔所在的安裝目錄（只有安裝程式安裝的那一份才回傳）。
#[must_use]
pub fn current_install_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.to_path_buf();
    is_installed_copy(&dir).then_some(dir)
}

#[cfg(test)]
mod tests;
