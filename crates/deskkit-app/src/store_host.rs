//! 社群小工具的宿主端：什麼時候可以連線、清單與預覽圖的狀態、下載與交給既有安裝流程。
//!
//! 規格見 `docs/WIDGET_STORE_DESIGN.md` 3.6–3.11。守住的規則：
//!
//! - **沒有設定倉庫就什麼都不做**（目前的狀態）：不讀檔、不建立執行緒、不連線。
//! - **使用者按「連線並瀏覽」之前不發任何請求**：所有連線都要先經過 [`StoreHost::network`] 取得來源。
//! - 下載的內容要與已驗簽的清單完全相同，才交給既有的本機編譯與安裝；這裡不認識任何原生碼檔案。
//! - 網路與檔案工作都在背景執行緒；UI 執行緒只在 [`StoreHost::poll`] 收結果。

#![forbid(unsafe_code)]

mod files;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use deskkit_common::package::{ExpectedSourceDigests, load_package_source_dir};
use deskkit_common::store_index::{RevocationSet, StoreConfig, StoreRevocation, StoreWidget};
use deskkit_common::ui_copy;
use deskkit_connect::store::{
    DownloadProblem, HostVersions, PreviewPack, RefreshOutcome, StoreCache, StoreSnapshot,
    StoreSource, download_package, load_previews, refresh,
};
use deskkit_connect::updates::DownloadProgress;

use crate::background::{BackgroundTask, TaskPoll};
use crate::package_file::{StagedPackage, stage_package_file};
pub use files::InstalledRecord;
use files::{Installed, Settings, Started};

/// 這段時間內不重複取得清單。
const FRESH_SECS: u64 = 60 * 60;
/// 背景取得清單的間隔。
const AUTO_SECS: u64 = 24 * 60 * 60;
/// 清單超過這麼久沒有更新成功時提醒使用者。
const STALE_SECS: u64 = 30 * 24 * 60 * 60;
/// 同時進行的預覽圖工作數。
const MAX_PREVIEW_JOBS: usize = 2;
/// 記憶體中最多保留幾個小工具的預覽圖（每個最多 4 MiB）。
const MAX_PREVIEW_PACKS: usize = 24;

/// 一個小工具的安裝進度。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallState {
    /// 下載中（0–100）
    Downloading(u8),
    /// 已下載並核對，正在本機編譯與安裝
    Processing,
    /// 沒有安裝，附給使用者看的原因
    Failed(String),
}

/// 進行中的安裝。
enum Install {
    Downloading {
        progress: Arc<DownloadProgress>,
        task: BackgroundTask<Result<StagedPackage, String>>,
    },
    Processing(InstalledRecord),
    Failed(String),
}

/// 已下載、核對並解開，等待交給安裝流程的套件。
#[derive(Debug)]
pub struct ReadyPackage {
    /// 小工具 ID
    pub id: String,
    /// 顯示名稱
    pub name: String,
    /// 解開的資料夾
    pub staged: StagedPackage,
    /// 清單釘住的雜湊；安裝時再比對一次
    pub expected: ExpectedSourceDigests,
}

/// 預覽圖的狀態。
enum Previews {
    Loading(
        BackgroundTask<Result<PreviewPack, DownloadProblem>>,
        Arc<DownloadProgress>,
    ),
    Ready(Arc<PreviewPack>),
    Missing,
}

/// 查詢預覽圖的結果。
#[derive(Debug, Clone)]
pub enum PreviewLookup {
    /// 還在下載，稍後再問
    Pending,
    /// 可以使用
    Ready(Arc<PreviewPack>),
    /// 沒有預覽圖
    Missing,
}

/// 清單目前的狀況。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStatus {
    /// 倉庫還沒有設定：不顯示社群區塊
    NotConfigured,
    /// 使用者還沒有同意連線
    NotConnected,
    /// 第一次取得清單中
    Loading,
    /// 清單可以使用
    Ready {
        /// 超過 30 天沒有更新成功
        stale: bool,
    },
    /// 連不上：有清單時顯示上次的
    Offline,
    /// 清單格式比這個版本新
    NeedsNewerApp,
    /// 清單沒有通過檢查
    Refused,
    /// 伺服器或磁碟錯誤
    Failed,
}

/// 社群小工具服務（UI 執行緒擁有）。
pub struct StoreHost {
    config: Option<StoreConfig>,
    source: Arc<dyn StoreSource>,
    cache: StoreCache,
    versions: HostVersions,
    staging_dir: PathBuf,
    settings: Settings,
    installed: Installed,
    /// 開始了、還不知道結果的安裝（含上次執行留下的）
    started: Started,
    /// 最近一次 [`Self::poll`] 的時間；`None` 表示啟動後還沒有輪詢過
    polled_unix: Option<u64>,
    snapshot: StoreSnapshot,
    /// 看過的撤銷；建立時就先讀出來，載入任何小工具之前即可使用
    revocations: RevocationSet,
    /// 清單或撤銷換過幾次
    list_revision: u64,
    /// 沒有取得的預覽圖重試過幾次
    preview_round: u64,
    /// 快取是否已經讀過
    loaded: bool,
    list_job: Option<BackgroundTask<(Option<RefreshOutcome>, StoreSnapshot)>>,
    /// 還在讀快取時使用者就要求連線：讀完接著連線
    fetch_next: bool,
    last_outcome: Option<RefreshOutcome>,
    /// 上次嘗試連線的時間（UNIX 秒；失敗後也要隔一段時間才自動再試）
    last_attempt_unix: u64,
    installs: BTreeMap<String, Install>,
    ready: Vec<ReadyPackage>,
    previews: BTreeMap<String, Previews>,
    revision: u64,
}

impl StoreHost {
    /// 建立服務。`config` 為 `None`（倉庫尚未建立）時不讀任何檔案。
    pub fn new(data_dir: &Path, config: Option<StoreConfig>, source: Arc<dyn StoreSource>) -> Self {
        let cache = StoreCache::new(data_dir);
        let configured = config.is_some();
        let dir = cache.dir().to_path_buf();
        Self {
            settings: if configured {
                Settings::load(&dir)
            } else {
                Settings::default()
            },
            installed: if configured {
                Installed::load(&dir)
            } else {
                Installed::default()
            },
            started: if configured {
                Started::load(&dir)
            } else {
                Started::default()
            },
            polled_unix: None,
            revocations: if configured {
                cache.load_revocations()
            } else {
                RevocationSet::default()
            },
            list_revision: 0,
            preview_round: 0,
            config,
            source,
            cache,
            versions: HostVersions::current(),
            staging_dir: data_dir.join("staging"),
            snapshot: StoreSnapshot::default(),
            loaded: false,
            list_job: None,
            fetch_next: false,
            last_outcome: None,
            last_attempt_unix: 0,
            installs: BTreeMap::new(),
            ready: Vec::new(),
            previews: BTreeMap::new(),
            revision: 1,
        }
    }

    /// 畫面內容的版本（每次改變都前進）。
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// 倉庫已設定（社群區塊會顯示）。
    pub const fn configured(&self) -> bool {
        self.config.is_some()
    }

    /// 清單或撤銷每換一次就前進。
    pub const fn list_revision(&self) -> u64 {
        self.list_revision
    }

    /// 沒有取得的預覽圖每重試一輪就前進。
    pub const fn preview_round(&self) -> u64 {
        self.preview_round
    }

    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// 可以連線時的設定與來源；**所有**連線都經過這裡。
    fn network(&self) -> Option<(StoreConfig, Arc<dyn StoreSource>)> {
        let config = self.config.clone()?;
        self.settings
            .browsing_allowed
            .then(|| (config, Arc::clone(&self.source)))
    }

    /// 清單目前的狀況。
    pub fn status(&self, now_unix: u64) -> ListStatus {
        use deskkit_common::store_index::IndexError;
        if self.config.is_none() {
            return ListStatus::NotConfigured;
        }
        if !self.settings.browsing_allowed {
            return ListStatus::NotConnected;
        }
        let has_list = self.snapshot.index.is_some();
        match &self.last_outcome {
            Some(RefreshOutcome::Offline) => ListStatus::Offline,
            Some(RefreshOutcome::Refused(IndexError::UnknownSchema(_))) => {
                ListStatus::NeedsNewerApp
            }
            Some(RefreshOutcome::Refused(_)) => ListStatus::Refused,
            Some(RefreshOutcome::Server(_) | RefreshOutcome::Failed) => ListStatus::Failed,
            _ if has_list => ListStatus::Ready {
                stale: now_unix.saturating_sub(self.snapshot.checked_unix()) > STALE_SECS,
            },
            _ => ListStatus::Loading,
        }
    }

    /// 清單上的小工具（還沒有清單時為空）。
    pub fn widgets(&self) -> &[StoreWidget] {
        self.snapshot
            .index
            .as_ref()
            .map_or(&[], |index| index.widgets.as_slice())
    }

    /// 依 ID 取得清單上的小工具。
    pub fn widget(&self, id: &str) -> Option<&StoreWidget> {
        self.snapshot.index.as_ref()?.get(id)
    }

    /// 上次確認清單是最新的時間（UNIX 秒；沒有清單時為 0）。
    pub const fn checked_unix(&self) -> u64 {
        self.snapshot.checked_unix()
    }

    /// 正在取得清單。
    pub const fn refreshing(&self) -> bool {
        self.list_job.is_some()
    }

    /// 這個版本能否在這個 `DeskKit` 上執行。
    pub fn runs_here(&self, widget: &StoreWidget) -> bool {
        widget
            .latest
            .runs_on(&self.versions.host, &self.versions.wit)
    }

    /// 使用者按下「連線並瀏覽」。
    pub fn connect(&mut self, now_unix: u64) {
        if self.config.is_none() {
            return;
        }
        self.settings.browsing_allowed = true;
        self.settings.save(self.cache.dir());
        self.start_list_job(true, now_unix);
        self.bump();
    }

    /// 使用者按下「重試」。
    pub fn retry(&mut self, now_unix: u64) {
        self.start_list_job(true, now_unix);
    }

    /// 社群區塊出現在畫面上：先讀快取，超過一小時才重新取得清單。
    pub fn page_opened(&mut self, now_unix: u64) {
        if !self.settings.browsing_allowed {
            return;
        }
        // 還沒讀過快取時先讀：讀完才知道要不要連線
        let fetch = self.loaded && self.is_due(FRESH_SECS, now_unix);
        if fetch || !self.loaded {
            self.start_list_job(fetch, now_unix);
        }
    }

    /// 距離上次成功與上次嘗試都超過 `secs`（時鐘倒退時視為到期）。
    fn is_due(&self, secs: u64, now_unix: u64) -> bool {
        let old = |then: u64| now_unix < then || now_unix - then >= secs;
        old(self.snapshot.checked_unix()) && old(self.last_attempt_unix)
    }

    /// 每天一次的背景更新（更新與撤銷通知）是否該執行；一個社群小工具都沒裝時永遠不會。
    pub fn auto_check(&mut self, now_unix: u64) {
        if self.auto_check_wanted() {
            if !self.loaded {
                self.start_list_job(false, now_unix);
            } else if self.is_due(AUTO_SECS, now_unix) {
                self.start_list_job(true, now_unix);
            }
        }
    }

    /// 背景更新是否開啟而且有意義。
    pub fn auto_check_wanted(&self) -> bool {
        self.network().is_some() && self.settings.auto_check && !self.installed.is_empty()
    }

    /// 距離下一次背景更新的秒數；不需要時為 `None`。
    pub fn auto_check_in(&self, now_unix: u64) -> Option<u64> {
        if !self.auto_check_wanted() || self.list_job.is_some() {
            return None;
        }
        if !self.loaded {
            return Some(0);
        }
        let last = self.snapshot.checked_unix().max(self.last_attempt_unix);
        Some(if now_unix < last {
            0
        } else {
            AUTO_SECS.saturating_sub(now_unix - last)
        })
    }

    /// 「自動檢查社群小工具」開關目前的狀態。
    pub const fn auto_check_enabled(&self) -> bool {
        self.settings.auto_check
    }

    /// 切換「自動檢查社群小工具」。
    pub fn set_auto_check(&mut self, enabled: bool) {
        self.settings.auto_check = enabled;
        self.settings.save(self.cache.dir());
        self.bump();
    }

    /// 在背景讀快取；`fetch` 時接著向倉庫取得最新的清單。
    fn start_list_job(&mut self, fetch: bool, now_unix: u64) {
        let Some((config, source)) = self.network() else {
            return;
        };
        if self.list_job.is_some() {
            self.fetch_next |= fetch;
            return;
        }
        let (cache, versions) = (self.cache.clone(), self.versions.clone());
        let job = BackgroundTask::spawn("deskkit-store-list", "", move || {
            if fetch {
                let cancel = AtomicBool::new(false);
                let (outcome, snapshot) = refresh(
                    source.as_ref(),
                    &config,
                    &cache,
                    &versions,
                    now_unix,
                    &cancel,
                );
                (Some(outcome), snapshot)
            } else {
                (None, cache.load(&config, &versions))
            }
        });
        match job {
            Ok(job) => {
                if fetch {
                    self.last_attempt_unix = now_unix;
                }
                self.list_job = Some(job);
                self.bump();
            }
            Err(err) => {
                tracing::warn!(error = %err, "無法建立社群清單的背景工作");
                self.last_outcome = Some(RefreshOutcome::Failed);
                self.last_attempt_unix = now_unix;
                self.bump();
            }
        }
    }

    /// 收回背景工作的結果（不阻塞）。`page_open` 為社群區塊是否在畫面上。
    pub fn poll(&mut self, now_unix: u64, page_open: bool) {
        // 只在啟動後丟一次：上次交給 `wgt` 的安裝可能還在跑，這次執行期間都留著
        if self.polled_unix.replace(now_unix).is_none() && self.started.drop_old(now_unix) {
            self.started.save(self.cache.dir());
        }
        self.poll_list(now_unix, page_open);
        self.poll_installs();
        self.poll_previews();
    }

    fn poll_list(&mut self, now_unix: u64, page_open: bool) {
        let Some(job) = &self.list_job else {
            return;
        };
        let mut only_read = false;
        match job.poll() {
            TaskPoll::Pending => return,
            TaskPoll::Done((outcome, snapshot)) => {
                only_read = outcome.is_none();
                self.snapshot = snapshot;
                self.revocations = self.snapshot.revocations().clone();
                self.list_revision += 1;
                if outcome.is_some() {
                    self.last_outcome = outcome;
                    self.retry_missing_previews();
                }
            }
            TaskPoll::Lost => self.last_outcome = Some(RefreshOutcome::Failed),
        }
        self.loaded = true;
        self.list_job = None;
        self.forget_outdated_previews();
        self.bump();
        if std::mem::take(&mut self.fetch_next) && only_read {
            self.start_list_job(true, now_unix);
        }
        // 剛讀完快取：需要時接著連線
        if page_open {
            self.page_opened(now_unix);
        }
    }

    /// 清單換了以後，內容已不同的預覽圖要重新取得。
    fn forget_outdated_previews(&mut self) {
        let current: Vec<String> = self
            .widgets()
            .iter()
            .map(|widget| widget.latest.previews.sha256.clone())
            .collect();
        self.previews.retain(|hash, _| current.contains(hash));
    }

    // ── 撤銷 ──

    /// 這份 `widget.wasm` 是否已被倉庫撤銷。
    pub fn revocation(&self, wasm_sha256: &str) -> Option<&StoreRevocation> {
        self.revocations.find(wasm_sha256)
    }

    /// 看過的撤銷；一筆都沒有時為 `None`。
    pub fn revocations(&self) -> Option<&RevocationSet> {
        (!self.revocations.is_empty()).then_some(&self.revocations)
    }

    // ── 安裝 ──

    /// 這個小工具的安裝進度。
    pub fn install_state(&self, id: &str) -> Option<InstallState> {
        Some(match self.installs.get(id)? {
            Install::Downloading { progress, .. } => {
                let (done, total) = progress.snapshot();
                let percent = done.saturating_mul(100) / total.max(1);
                InstallState::Downloading(u8::try_from(percent.min(100)).unwrap_or(100))
            }
            Install::Processing(_) => InstallState::Processing,
            Install::Failed(reason) => InstallState::Failed(reason.clone()),
        })
    }

    /// 有下載進行中（畫面要定期更新進度）。
    pub fn downloading(&self) -> bool {
        self.installs
            .values()
            .any(|install| matches!(install, Install::Downloading { .. }))
    }

    /// 使用者同意後開始下載與核對；完成後由 [`Self::take_ready`] 交給安裝流程。
    /// 清單上沒有、裝不上這個版本或已經在進行時不做任何事。
    pub fn install(&mut self, id: &str) {
        let Some((_, source)) = self.network() else {
            return;
        };
        let Some(widget) = self.widget(id).cloned() else {
            return;
        };
        let busy = matches!(
            self.installs.get(id),
            Some(Install::Downloading { .. } | Install::Processing(_))
        );
        if busy || !self.runs_here(&widget) {
            return;
        }
        let state = if self.revocation(&widget.latest.wasm_sha256).is_some() {
            Install::Failed(ui_copy::STORE_FAIL_REVOKED.to_string())
        } else {
            let progress = Arc::new(DownloadProgress::default());
            let shared = Arc::clone(&progress);
            let staging = self.staging_dir.clone();
            match BackgroundTask::spawn("deskkit-store-install", "", move || {
                fetch_package(source.as_ref(), &widget, &staging, &shared)
            }) {
                Ok(task) => Install::Downloading { progress, task },
                Err(err) => {
                    tracing::warn!(error = %err, "無法建立社群下載的背景工作");
                    Install::Failed(ui_copy::STORE_FAIL_BUSY.to_string())
                }
            }
        };
        self.installs.insert(id.to_string(), state);
        self.bump();
    }

    /// 取消下載（已經開始編譯的不能取消）。
    pub fn cancel_install(&mut self, id: &str) {
        if let Some(Install::Downloading { progress, .. }) = self.installs.get(id) {
            progress.cancel();
        }
    }

    fn poll_installs(&mut self) {
        let finished: Vec<(String, Result<StagedPackage, String>, bool)> = self
            .installs
            .iter()
            .filter_map(|(id, install)| {
                let Install::Downloading { progress, task } = install else {
                    return None;
                };
                let result = match task.poll() {
                    TaskPoll::Pending => return None,
                    TaskPoll::Done(result) => result,
                    TaskPoll::Lost => Err(ui_copy::STORE_FAIL_BUSY.to_string()),
                };
                Some((id.clone(), result, progress.is_canceled()))
            })
            .collect();
        for (id, result, canceled) in finished {
            self.finish_download(id, result, canceled);
            self.bump();
        }
    }

    fn finish_download(
        &mut self,
        id: String,
        result: Result<StagedPackage, String>,
        canceled: bool,
    ) {
        if canceled {
            self.installs.remove(&id);
            return;
        }
        let staged = match result {
            Ok(staged) => staged,
            Err(reason) => {
                self.installs.insert(id, Install::Failed(reason));
                return;
            }
        };
        // 下載期間清單可能更新：核對的是下載時的版本，撤銷則看現在的
        let Some(record) = InstalledRecord::of_staged(&staged) else {
            self.installs
                .insert(id, Install::Failed(ui_copy::STORE_FAIL_DISK.to_string()));
            return;
        };
        if self.revocation(&record.wasm_sha256).is_some() {
            self.installs
                .insert(id, Install::Failed(ui_copy::STORE_FAIL_REVOKED.to_string()));
            return;
        }
        self.ready.push(ReadyPackage {
            name: record.name.clone(),
            expected: ExpectedSourceDigests {
                manifest_sha256: Some(record.manifest_sha256.clone()),
                wasm_sha256: Some(record.wasm_sha256.clone()),
            },
            id: id.clone(),
            staged,
        });
        self.installs.insert(id, Install::Processing(record));
    }

    /// 取出一個等待安裝的套件（安裝流程空出來時才呼叫）。開始編譯之前先記下它的來源：
    /// 編譯途中 `DeskKit` 結束的話，由 [`Self::settle_started`] 接著處理。
    pub fn take_ready(&mut self) -> Option<ReadyPackage> {
        if self.ready.is_empty() {
            return None;
        }
        let ready = self.ready.remove(0);
        if let Some(Install::Processing(record)) = self.installs.get(&ready.id) {
            let now = self.polled_unix.unwrap_or_default();
            self.started.insert(&ready.id, record.clone(), now);
            self.started.save(self.cache.dir());
        }
        Some(ready)
    }

    /// 上次沒有等到結果的安裝，如果現在裝著的正是那一份，就記為從社群安裝的。
    pub fn settle_started(&mut self, is_installed: impl Fn(&str, &InstalledRecord) -> bool) {
        let done = self.started.take_done(is_installed);
        if done.is_empty() {
            return;
        }
        for (id, record) in done {
            tracing::info!(id = %id, version = %record.version, "補記一個從社群安裝的小工具");
            self.installed.insert(&id, record);
        }
        // 先寫來源再刪紀錄：中間又結束的話，下次啟動再補一次
        self.installed.save(self.cache.dir());
        self.started.save(self.cache.dir());
        self.bump();
    }

    /// 安裝流程的結果：成功時記下來源是社群，失敗時顯示原因。
    pub fn install_finished(&mut self, id: &str, result: Result<(), String>) {
        let Some(Install::Processing(record)) = self.installs.remove(id) else {
            return;
        };
        match result {
            Ok(()) => {
                self.installed.insert(id, record);
                self.installed.save(self.cache.dir());
            }
            Err(reason) => {
                self.installs
                    .insert(id.to_string(), Install::Failed(reason));
            }
        }
        if self.started.remove(id) {
            self.started.save(self.cache.dir());
        }
        self.bump();
    }

    /// 從社群安裝的紀錄；不是從社群安裝的（或之後被自行安裝的版本取代）為 `None`。
    pub fn installed(&self, id: &str, manifest_sha256: &str) -> Option<&InstalledRecord> {
        self.installed
            .get(id)
            .filter(|record| record.manifest_sha256 == manifest_sha256)
    }

    /// 小工具真正刪除之後，忘記它的安裝紀錄。
    pub fn forget_installed(&mut self, id: &str) {
        if self.started.remove(id) {
            self.started.save(self.cache.dir());
        }
        if self.installed.remove(id) {
            self.installed.save(self.cache.dir());
            self.bump();
        }
    }

    // ── 預覽圖 ──

    /// 取得一個小工具的預覽圖；還沒有時在背景下載（只在那一列看得見時呼叫）。
    pub fn previews(&mut self, id: &str) -> PreviewLookup {
        let Some(widget) = self.widget(id).cloned() else {
            return PreviewLookup::Missing;
        };
        let hash = widget.latest.previews.sha256.clone();
        match self.previews.get(&hash) {
            Some(Previews::Loading(..)) => return PreviewLookup::Pending,
            Some(Previews::Ready(pack)) => return PreviewLookup::Ready(Arc::clone(pack)),
            Some(Previews::Missing) => return PreviewLookup::Missing,
            None => {}
        }
        let running = self
            .previews
            .values()
            .filter(|state| matches!(state, Previews::Loading(..)))
            .count();
        let Some((_, source)) = self.network() else {
            return PreviewLookup::Missing;
        };
        if running >= MAX_PREVIEW_JOBS {
            return PreviewLookup::Pending;
        }
        let progress = Arc::new(DownloadProgress::default());
        let (cache, shared) = (self.cache.clone(), Arc::clone(&progress));
        let job = BackgroundTask::spawn("deskkit-store-previews", "", move || {
            load_previews(Some(source.as_ref()), &cache, &widget, &shared)
        });
        self.make_room_for_previews();
        match job {
            Ok(job) => {
                self.previews.insert(hash, Previews::Loading(job, progress));
                PreviewLookup::Pending
            }
            Err(err) => {
                tracing::warn!(error = %err, "無法建立社群預覽圖的背景工作");
                PreviewLookup::Missing
            }
        }
    }

    fn make_room_for_previews(&mut self) {
        while self.previews.len() >= MAX_PREVIEW_PACKS {
            let done = self
                .previews
                .iter()
                .find(|(_, state)| !matches!(state, Previews::Loading(..)))
                .map(|(hash, _)| hash.clone());
            let Some(hash) = done else { break };
            self.previews.remove(&hash);
        }
    }

    fn poll_previews(&mut self) {
        let mut changed = false;
        for state in self.previews.values_mut() {
            let Previews::Loading(job, _) = state else {
                continue;
            };
            let next = match job.poll() {
                TaskPoll::Pending => continue,
                TaskPoll::Done(Ok(pack)) => Previews::Ready(Arc::new(pack)),
                TaskPoll::Done(Err(problem)) => {
                    tracing::info!(?problem, "沒有取得社群預覽圖");
                    Previews::Missing
                }
                TaskPoll::Lost => Previews::Missing,
            };
            *state = next;
            changed = true;
        }
        if changed {
            self.bump();
        }
    }

    /// 沒有取得的預覽圖：下次看到時再試一次。
    fn retry_missing_previews(&mut self) {
        let before = self.previews.len();
        self.previews
            .retain(|_, state| !matches!(state, Previews::Missing));
        if self.previews.len() != before {
            self.preview_round += 1;
        }
    }

    /// 離開社群區塊：停止還在下載的預覽圖並釋放記憶體（磁碟快取保留）。
    pub fn page_closed(&mut self) {
        self.retry_missing_previews();
        for state in self.previews.values() {
            if let Previews::Loading(_, progress) = state {
                progress.cancel();
            }
        }
        self.previews.clear();
    }
}

impl Drop for StoreHost {
    fn drop(&mut self) {
        self.page_closed();
        for install in self.installs.values() {
            if let Install::Downloading { progress, .. } = install {
                progress.cancel();
            }
        }
    }
}

/// 下載、解開並核對一個套件（背景執行緒）。失敗時回傳給使用者看的原因，不留下任何檔案。
fn fetch_package(
    source: &dyn StoreSource,
    widget: &StoreWidget,
    staging_dir: &Path,
    progress: &DownloadProgress,
) -> Result<StagedPackage, String> {
    let file = download_package(source, widget, staging_dir, progress).map_err(|problem| {
        match problem {
            DownloadProblem::Offline => ui_copy::STORE_FAIL_OFFLINE,
            DownloadProblem::Server(_) => ui_copy::STORE_FAIL_SERVER,
            DownloadProblem::Disk => ui_copy::STORE_FAIL_DISK,
            DownloadProblem::Canceled => "",
            DownloadProblem::Mismatch | DownloadProblem::Unusable => ui_copy::STORE_FAIL_MISMATCH,
        }
        .to_string()
    })?;
    let staged = stage_package_file(&file, staging_dir);
    let _ = std::fs::remove_file(&file);
    let staged = staged?;
    let candidate = load_package_source_dir(staged.dir())
        .map_err(|err| deskkit_common::user_messages::package_error_zh(&err))?;
    // 使用者同意的是清單上的權限：套件裡真正生效的 Manifest 必須說一樣的話
    let digests = ExpectedSourceDigests::of_source(&candidate)
        .map_err(|_| ui_copy::STORE_FAIL_DISK.to_string())?;
    if digests != widget.latest.expected_digests() || !widget.describes(&candidate.manifest) {
        tracing::warn!(id = %widget.id, "社群套件的內容與清單不符");
        return Err(ui_copy::STORE_FAIL_MISMATCH.to_string());
    }
    Ok(staged)
}

#[cfg(test)]
pub mod tests;
