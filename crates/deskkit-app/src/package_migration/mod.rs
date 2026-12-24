//! 啟動時把舊的單一用途套件整併為新套件（22 → 10）：設定、資料、帳號憑證、版面、情境與提醒一起換鍵。
//!
//! 換鍵規則是 [`deskkit_common::family::migration`] 的純函數；本模組負責落盤，原則是**任何一刻中斷
//! 都不會遺失資料，下次啟動會接續或退回**：
//!
//! 1. 備份到 `backups\before-widget-merge-<時間>`（逐檔比對；含還原說明）。要搬移與改寫的檔案一定要
//!    備份成功；與整併無關、讀不到或太大的檔案略過並列在說明裡。
//! 2. 寫下日誌 `package-migration\journal.json`（換鍵對照與檔案雜湊；不含任何設定內容）。
//! 3. 以新的鍵寫出設定、資料與憑證的**副本**。舊檔案完全不動。
//! 4. 原子儲存版面，連同這次整併的編號——這是唯一的分界點：編號與日誌相同就是「已整併」，
//!    否則一律視為沒有發生過，刪掉第 3 步的副本後重新開始。
//! 5. 改寫情境、提醒與版面備份（可重複執行）。
//! 6. **之後的啟動**才刪除舊檔案（刪完後同一次啟動接著整併上次留下的小工具），而且必須沒有可復原的更新：更新失敗還原舊版時，更新快照
//!    不含 `widget-data` 與 `secrets`，舊版仍要找得到它們。刪除前逐一確認新的副本存在、備份完好；
//!    只能推斷「應該整併過」時（版面沒有編號）先補上編號，不在同一次啟動刪除。
//!
//! 失敗時記錄原因並保留原本的設定，下次啟動再試；這次寫到一半或沒有用到的備份一併清掉。個別小工具的
//! 檔案讀不到時只留下那一個，其餘照常整併。已完成的整併的備份永遠不會自動刪除。

#![forbid(unsafe_code)]

mod files;
mod transform;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use deskkit_common::atomic_file::sibling_with_suffix;
use deskkit_common::family::migration::{
    KeyMigration, KeyRule, LEGACY_MIGRATION_MAP, MODE_SPLITS, MigrationPlan, StoredConfig,
    mode_split, split_source,
};
use deskkit_common::family::registry::MODE_CONFIG_KEY;
use deskkit_common::package::{PackageRegistry, PackageSource};
use deskkit_common::trust::sha256_hex;
use deskkit_common::widget_config::{StoredConfigFile, read_stored_config, stored_config_bytes};
use deskkit_common::{InstanceKey, package_of};
use deskkit_connect::credential_files::{CredentialMove, SECRETS_DIR, plan_credential_moves};
use deskkit_desktop::layout_bundle::SceneContent;
use deskkit_desktop::scene_store::{SceneFile, parse_scene_file, serialize_scenes};
use deskkit_desktop::{
    PersistedLayout, load_layout_checked, refresh_backups_after_migration, serialize_layout,
    write_layout_bytes,
};
use serde::{Deserialize, Serialize};

pub use files::FileIssue;
use files::{
    Disk, FileRecord, StepHook, blame, list_available, list_files, make_writable, read_optional,
};
pub use transform::Held;
use transform::{DiskKeys, KeyMap, Reminder};

const LAYOUT_FILE: &str = "layout.json";
const SCENE_FILES: [&str; 2] = ["scenes.json", "scenes.json.bak"];
const NOTIFICATIONS_FILE: &str = "notifications.json";
const CONFIGS_DIR: &str = "configs";
const WIDGET_DATA_DIR: &str = "widget-data";
const BACKUPS_DIR: &str = "backups";
const BACKUP_PREFIX: &str = "before-widget-merge-";
const PARTIAL_SUFFIX: &str = ".partial";
const BACKUP_MANIFEST: &str = "backup-files.json";
const BACKUP_README: &str = "還原說明.txt";
const BACKUP_SKIPPED: &str = "未備份的項目.txt";
/// 小工具資料的檔名，以及待辦內容在資料與設定中的鍵
const KV_FILE: &str = "kv.json";
const NOTES_KV_KEY: &str = "notes_v1";
const NOTES_CONFIG_KEY: &str = "notes_raw";
/// 番茄鐘搬走後，留在原處的卡片的模式
const STAYING_MODE: &str = "todo";
const JOURNAL_DIR: &str = "package-migration";
pub const JOURNAL_FILE: &str = "package-migration/journal.json";
const JOURNAL_VERSION: u32 = 1;

/// 與整併無關的檔案放進備份的上限：每個小工具的資料、合計大小與檔案數。備份在啟動時進行，必須遠快於
/// 更新程式等待新版就緒的時限（45 秒）。
const OPTIONAL_GROUP_BYTES: u64 = 4 << 20;
const OPTIONAL_TOTAL_BYTES: u64 = 24 << 20;
const OPTIONAL_FILES: usize = 300;
/// 備份與副本之外另外保留的磁碟空間
const SPACE_MARGIN: u64 = 16 << 20;

/// 進行中的整併。只記錄鍵、相對路徑與雜湊，不含設定內容、待辦文字或憑證。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Journal {
    version: u32,
    /// 整併編號（與版面的 `package_migration` 相同代表已提交）
    id: String,
    /// 備份資料夾的相對路徑
    backup: String,
    /// 備份是這次整併建立的（沒有完成時可以一併移除）；沿用先前的備份時為 `false`
    #[serde(default)]
    owns_backup: bool,
    /// 舊鍵 → 新鍵
    keys: KeyMap,
    /// 舊鍵留在版面上、只有情境改用新鍵的實例（新鍵是一份副本）
    #[serde(default)]
    scenes_only: BTreeSet<String>,
    /// 搬走之後舊鍵還要留著的實例（藏著待辦，或別的情境仍用到）
    #[serde(default)]
    kept: BTreeSet<String>,
    /// 整併前就在新鍵底下的提醒（以前留下的，捨棄）
    #[serde(default)]
    stale: Vec<Reminder>,
    /// 這次沒有處理的舊套件
    held: Held,
    /// 提交後必須保留的停用實例
    retained: Vec<String>,
    /// 新寫出的副本
    created: Vec<FileRecord>,
    /// 之後要刪除的舊檔案
    old: Vec<FileRecord>,
}

impl Journal {
    /// 桌面上的實例換鍵對照（不含只有情境換鍵的）：提醒與版面以它為準。
    fn moved_keys(&self) -> KeyMap {
        let moved = |(old, _): &(&String, &String)| !self.scenes_only.contains(*old);
        self.keys
            .iter()
            .filter(moved)
            .map(|(old, new)| (old.clone(), new.clone()))
            .collect()
    }
}

/// 執行條件。
pub struct Options<'a> {
    /// 資料資料夾（`layout.json` 所在）
    pub data_dir: &'a Path,
    /// 這次不處理的舊套件（見 [`held_packages`]）
    pub held: &'a Held,
    /// 尚未完成首次設定時優先沿用設定的舊套件
    pub first_run_order: &'a [&'a str],
    /// 現在時間
    pub now: SystemTime,
    /// 本機時區偏移（備份資料夾名稱）
    pub utc_offset_minutes: i32,
    /// 何時刪除舊檔案
    pub clean_up: CleanUp,
    /// 磁碟剩餘空間（位元組）；不知道時為 `None`（不檢查）
    pub free_bytes: Option<u64>,
}

/// 磁碟空間不足，還沒有改動任何檔案。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotEnoughSpace {
    /// 需要的空間（MB）
    pub needed_mb: u64,
}

impl std::fmt::Display for NotEnoughSpace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "磁碟空間不足：需要 {} MB", self.needed_mb)
    }
}

impl std::error::Error for NotEnoughSpace {}

/// 何時刪除舊鍵的檔案。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanUp {
    /// 整併完成後立即刪除（只用於設定的複本）
    Now,
    /// 接續上一次已提交的整併時刪除
    OnLaterLaunch,
    /// 更新仍可能還原舊版：保留
    Keep,
}

/// 換鍵結果的一列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedInstance {
    /// 舊實例鍵
    pub old_key: String,
    /// 新實例鍵
    pub new_key: String,
    /// 新的顯示模式
    pub mode: &'static str,
    /// 整併後是否在桌面上
    pub enabled: bool,
}

/// 檔案目前讀不到而留在原處的小工具（下次啟動再試）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldWidget {
    /// 舊實例鍵
    pub key: String,
    /// 擋住它的檔案；`None` 表示檔案沒有問題，只是在等上一次整併的舊檔案可以刪除
    pub issue: Option<FileIssue>,
}

/// 整併結果（不含設定內容、情境名稱或憑證）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    /// 換鍵的實例
    pub moved: Vec<MovedInstance>,
    /// 搬移的帳號憑證數
    pub credentials: usize,
    /// 改寫的情境數
    pub scenes: usize,
    /// 備份資料夾
    pub backup: PathBuf,
    /// 檔案目前讀不到而留在原處的小工具
    pub unreadable: Vec<HeldWidget>,
    /// 這次啟動先完成了上一次整併的收尾（舊檔案已刪除）
    pub finished_previous: bool,
    /// 需要留意的事項
    pub warnings: Vec<String>,
}

/// [`run`] 的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 沒有舊套件的資料（全新安裝或已整併完成）：沒有改動任何檔案
    NotNeeded,
    /// 還沒整併的小工具目前都讀不到檔案：沒有改動任何檔案，下次啟動再試
    Waiting(Vec<HeldWidget>),
    /// 讀不到版面，或它來自更新的版本：不判斷、不改動
    LayoutUnavailable,
    /// 這次完成了整併
    Migrated(Summary),
    /// 上一次的整併已提交；接續完成收尾（`cleaned` 為舊檔案是否已刪除）
    Resumed {
        /// 舊檔案是否已刪除
        cleaned: bool,
        /// 還留在原處的小工具
        waiting: Vec<HeldWidget>,
    },
}

/// 這次不能整併的舊套件：目標的整合套件不存在，或使用中的是使用者自己安裝的版本。
pub fn held_packages(registry: &PackageRegistry) -> Held {
    let packages = LEGACY_MIGRATION_MAP
        .iter()
        .filter(|legacy| legacy.is_renamed())
        .filter(|legacy| {
            registry.get(legacy.package_id).is_none()
                || registry
                    .get(legacy.legacy_id)
                    .is_some_and(|pkg| pkg.source == PackageSource::UserInstalled)
        })
        .map(|legacy| legacy.legacy_id.to_string())
        .chain(
            MODE_SPLITS
                .iter()
                .filter(|split| {
                    registry.get(split.to_package).is_none()
                        || registry
                            .get(split.from_package)
                            .is_some_and(|pkg| pkg.source == PackageSource::UserInstalled)
                })
                .map(|split| split.from_package.to_string()),
        )
        .collect();
    Held {
        packages,
        keys: BTreeSet::new(),
    }
}

/// 整併已提交、但提醒檔還沒改寫成功時，把讀到的提醒內容換成新的鍵：這次啟動就以新的小工具顯示名稱，
/// 新的小工具重新預約時也會覆寫同一則，不會響兩次。不需要改寫時為 `None`。
pub fn rename_pending_notifications(data_dir: &Path, raw: &str) -> Option<String> {
    let journal = pending_journal(data_dir)?;
    let layout = load_layout(data_dir).ok()??;
    let disk = Disk {
        root: data_dir,
        hook: &|_| Ok(()),
    };
    match status_of(&disk, &journal, &layout) {
        Ok(Status::Committed | Status::Inferred) => transform::migrate_notifications(
            raw,
            &journal.moved_keys(),
            &journal.stale,
            &journal.held,
        ),
        _ => None,
    }
}

fn pending_journal(data_dir: &Path) -> Option<Journal> {
    let raw = fs::read(data_dir.join(JOURNAL_FILE)).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// 進行中（尚未收尾）的整併：舊鍵 → 新鍵。
fn pending_renames(data_dir: &Path) -> BTreeMap<String, String> {
    pending_journal(data_dir)
        .map(|journal| journal.keys)
        .unwrap_or_default()
}

/// 有尚未收尾的整併（備份仍要用來確認與補回內容）。
pub fn is_unfinished(data_dir: &Path) -> bool {
    data_dir.join(JOURNAL_FILE).exists()
}

/// 進行中（尚未收尾）的整併用到的新舊鍵：清除流程不可刪除它們的檔案。
pub fn protected_keys(data_dir: &Path) -> Vec<String> {
    pending_renames(data_dir)
        .into_iter()
        .flat_map(|(old, new)| [old, new])
        .collect()
}

/// 忘掉已經沒有任何檔案、也不在桌面上的保留實例（例如使用者移除了整個套件）。回傳是否有改變。
pub fn prune_retained(layout: &mut PersistedLayout, data_dir: &Path) -> bool {
    let before = layout.retained_instances.len();
    let enabled = &layout.enabled_widgets;
    layout.retained_instances.retain(|key| {
        enabled.contains(key)
            || data_dir
                .join(CONFIGS_DIR)
                .join(format!("{key}.toml"))
                .exists()
            || data_dir.join(WIDGET_DATA_DIR).join(key).exists()
    });
    before != layout.retained_instances.len()
}

/// 執行整併，或接續上一次未完成的整併。
///
/// # Errors
/// 任何一步失敗時回傳錯誤；此時原本的版面、設定與資料都沒有改變（或已提交而只剩收尾），
/// 下次啟動會再試。
pub fn run(options: &Options<'_>) -> Result<Outcome> {
    run_with_hook(options, &|_| Ok(()))
}

fn run_with_hook(options: &Options<'_>, hook: StepHook<'_>) -> Result<Outcome> {
    let disk = Disk {
        root: options.data_dir,
        hook,
    };
    let Some(mut layout) = load_layout(options.data_dir)? else {
        return Ok(Outcome::LayoutUnavailable);
    };
    let mut finished_previous = false;
    if let Some(journal) = read_journal(&disk)? {
        let status = status_of(&disk, &journal, &layout)?;
        if status == Status::NotCommitted {
            tracing::warn!("上次的小工具整併沒有完成，已退回並重新開始");
            discard(&disk, &journal, &layout)?;
        } else {
            let resumed = resume(&disk, &journal, options, status);
            if !resumed.cleaned {
                return Ok(Outcome::Resumed {
                    cleaned: false,
                    waiting: still_waiting(&disk, &journal, resumed.issue.as_ref()),
                });
            }
            // 舊檔案已刪除、日誌已移除：接著整併上次留下的小工具（新的整併不會在這次啟動刪除舊檔案）
            finished_previous = true;
            let Some(current) = load_layout(options.data_dir)? else {
                return Ok(Outcome::Resumed {
                    cleaned: true,
                    waiting: Vec::new(),
                });
            };
            layout = current;
        }
    }

    transform::normalize_stems(&mut layout);
    let mut held = options.held.clone();
    let mut waiting = Vec::new();
    let Some(work) = prepare(&disk, &layout, options, &mut held, &mut waiting)? else {
        return Ok(if finished_previous {
            Outcome::Resumed {
                cleaned: true,
                waiting,
            }
        } else if waiting.is_empty() {
            Outcome::NotNeeded
        } else {
            Outcome::Waiting(waiting)
        });
    };
    let backup = stage_backup(&disk, options, &work.old)?;
    let journal = Journal {
        version: JOURNAL_VERSION,
        id: work.id,
        backup: backup.rel.clone(),
        owns_backup: backup.fresh,
        keys: work.keys,
        scenes_only: work.scenes_only,
        kept: work.kept,
        stale: work.stale,
        held,
        retained: work.layout.retained_instances.clone(),
        created: work.created.iter().map(|f| f.record.clone()).collect(),
        old: work.old,
    };
    let mut summary = work.summary;
    summary.backup = options.data_dir.join(&backup.rel);
    summary.unreadable = waiting;
    summary.finished_previous = finished_previous;
    if !backup.skipped.is_empty() {
        summary.warnings.push(format!(
            "有 {} 個與整併無關的項目讀不到或太大，沒有放進備份（列在{BACKUP_SKIPPED}）",
            backup.skipped.len()
        ));
    }

    if let Err(err) = write_copies(
        &disk,
        &journal,
        &work.created,
        &work.layout_bytes,
        options.now,
    ) {
        let current = load_layout(options.data_dir)?.unwrap_or_default();
        if !has_marker(&journal, &current) {
            if let Err(undo) = discard(&disk, &journal, &current) {
                tracing::warn!(error = %format!("{undo:#}"), "清除未完成的整併失敗，下次啟動再試");
            }
            return Err(err);
        }
    }
    // 已提交：收尾失敗不影響新的版面，下次啟動會接著做
    let finished = finish(&disk, &journal, options.now).and_then(|()| {
        if options.clean_up == CleanUp::Now {
            clean_up(&disk, &journal)?;
        }
        Ok(())
    });
    if let Err(err) = finished {
        tracing::warn!(error = %format!("{err:#}"), "小工具整併的收尾沒有完成，下次啟動再試");
        summary
            .warnings
            .push("收尾步驟沒有完成，下次啟動會再試".to_string());
    }
    Ok(Outcome::Migrated(summary))
}

/// [`resume`] 的結果。
struct ResumeResult {
    /// 舊檔案與日誌已刪除
    cleaned: bool,
    /// 擋住收尾的檔案
    issue: Option<FileIssue>,
}

/// 接續已提交的整併；做不完的部分記錄下來，下次啟動再試。
fn resume(
    disk: &Disk<'_>,
    journal: &Journal,
    options: &Options<'_>,
    status: Status,
) -> ResumeResult {
    let done = finish(disk, journal, options.now).and_then(|()| {
        // 只是推斷已整併：這次補上編號，之後的啟動才刪除
        if options.clean_up == CleanUp::Keep || status == Status::Inferred {
            return Ok(false);
        }
        clean_up(disk, journal).map(|()| true)
    });
    match done {
        Ok(cleaned) => ResumeResult {
            cleaned,
            issue: None,
        },
        Err(err) => {
            tracing::warn!(error = %format!("{err:#}"), "小工具整併的收尾沒有完成，下次啟動再試");
            ResumeResult {
                cleaned: false,
                issue: err.downcast_ref().cloned(),
            }
        }
    }
}

/// 上次整併留下的小工具，以及這次仍不能搬的原因：自己的檔案讀不到，否則是 `blocked`（擋住收尾的檔案）。
fn still_waiting(
    disk: &Disk<'_>,
    journal: &Journal,
    blocked: Option<&FileIssue>,
) -> Vec<HeldWidget> {
    let probe = |key: &str| -> Result<()> {
        let mut files = config_files_of(disk.root, key)?;
        files.extend(list_files(disk.root, &format!("{WIDGET_DATA_DIR}/{key}"))?);
        for rel in files {
            disk.read(&rel)?;
        }
        Ok(())
    };
    let keys = journal.held.keys.iter();
    keys.map(|key| HeldWidget {
        key: key.clone(),
        issue: probe(key)
            .err()
            .and_then(|err| err.downcast_ref().cloned())
            .or_else(|| blocked.cloned()),
    })
    .collect()
}

/// 寫下日誌、把備份定案、寫出新鍵的副本，最後以版面提交。
fn write_copies(
    disk: &Disk<'_>,
    journal: &Journal,
    created: &[NewFile],
    layout_bytes: &[u8],
    now: SystemTime,
) -> Result<()> {
    // 日誌先於備份定案：在兩者之間中斷時，備份仍是 `.partial`，下次啟動會清掉
    disk.write(JOURNAL_FILE, &serde_json::to_vec_pretty(journal)?)?;
    if journal.owns_backup {
        let partial = disk.path(&format!("{}{PARTIAL_SUFFIX}", journal.backup));
        disk.step("commit backup", || {
            rename_dir(&partial, &disk.path(&journal.backup))
        })?;
    }
    for file in created {
        let bytes = match &file.source {
            Source::Bytes(bytes) => bytes.clone(),
            Source::Copy(from) => disk.read(from)?,
        };
        if sha256_hex(&bytes) != file.record.sha256 {
            bail!("{} 的來源在整併期間被改動", file.record.rel);
        }
        disk.write_new(&file.record.rel, &bytes)?;
    }
    let layout_path = disk.path(LAYOUT_FILE);
    disk.step("commit layout", || {
        make_layout_writable(&layout_path)?;
        write_layout_bytes(&layout_path, layout_bytes, now, true)
    })
    .map(|_| ())
    .map_err(|err| blame(&layout_path, err))
}

/// 版面與它的備份被設成唯讀時取消唯讀，否則無法取代。
fn make_layout_writable(path: &Path) -> std::io::Result<()> {
    make_writable(path)?;
    for n in 1..=3 {
        make_writable(&sibling_with_suffix(path, &format!(".bak.{n}")))?;
    }
    Ok(())
}

/// 資料夾改名；剛寫好的檔案可能還被防毒軟體開著，短暫重試。
fn rename_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied && tries < 5 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            other => return other,
        }
    }
}

/// 改寫匯入的版面檔中的舊套件（見 [`transform::migrate_imported`]）。`in_use` 為桌面與情境用到的鍵。
pub fn migrate_imported(content: &mut SceneContent, data_dir: &Path, in_use: &[String]) {
    if !transform::needs_migration(content) {
        return;
    }
    let mut keys = scan_disk(data_dir).unwrap_or_default().present;
    keys.extend(in_use.iter().cloned());
    let local = keys
        .into_iter()
        .map(|key| {
            let mode = match read_stored_config(&data_dir.join(CONFIGS_DIR), &key) {
                Ok(StoredConfigFile::Readable(config)) => {
                    config.values.get(MODE_CONFIG_KEY).cloned()
                }
                _ => None,
            };
            (key, mode)
        })
        .collect();
    transform::migrate_imported(content, &local);
}

/// 讀取版面。讀不到、不存在或來自較新的版本時為 `None`。
fn load_layout(data_dir: &Path) -> Result<Option<PersistedLayout>> {
    #[derive(Deserialize)]
    struct Version {
        schema_version: u64,
    }
    let path = data_dir.join(LAYOUT_FILE);
    // 檔案存在但暫時讀不到時不可退回較舊的備份再整併
    if let Some(raw) = read_optional(&path)? {
        let newer = serde_json::from_slice::<Version>(&raw)
            .is_ok_and(|v| v.schema_version > u64::from(deskkit_desktop::LAYOUT_SCHEMA_VERSION));
        if newer {
            return Ok(None);
        }
    }
    let (layout, loaded) = load_layout_checked(&path);
    Ok(loaded.then_some(layout))
}

fn read_journal(disk: &Disk<'_>) -> Result<Option<Journal>> {
    let Some(raw) = read_optional(&disk.path(JOURNAL_FILE))? else {
        return Ok(None);
    };
    match serde_json::from_slice::<Journal>(&raw) {
        Ok(journal) if journal.version == JOURNAL_VERSION && journal_paths_are_safe(&journal) => {
            Ok(Some(journal))
        }
        _ => {
            // 日誌以原子取代寫入，正常不會損毀；不依它刪除任何東西，另存後重新判斷
            let aside = format!("{JOURNAL_FILE}.unreadable-{}", &sha256_hex(&raw)[..12]);
            tracing::warn!("小工具整併日誌無法解讀，已另存");
            disk.write(&aside, &raw)?;
            disk.remove(JOURNAL_FILE)?;
            Ok(None)
        }
    }
}

/// 日誌會用來刪除檔案：路徑必須留在資料資料夾內，鍵必須是合法的實例鍵。
fn journal_paths_are_safe(journal: &Journal) -> bool {
    let relative = |rel: &str| {
        !rel.is_empty()
            && !rel.contains(['\\', ':'])
            && rel
                .split('/')
                .all(|part| !matches!(part, "" | "." | "..") && !part.ends_with(['.', ' ']))
    };
    relative(&journal.backup)
        && journal.backup.starts_with(BACKUPS_DIR)
        && journal
            .created
            .iter()
            .chain(&journal.old)
            .all(|f| relative(&f.rel))
        && journal
            .keys
            .iter()
            .all(|(old, new)| KeyRule::of_moved(old).is_some() && InstanceKey::parse(new).is_some())
}

/// 版面用到的所有實例鍵（不含只記了尺寸的）。
fn layout_keys(layout: &PersistedLayout) -> BTreeSet<&str> {
    layout
        .enabled_widgets
        .iter()
        .chain(&layout.retained_instances)
        .chain(layout.widget_tones.keys())
        .chain(layout.widget_fonts.keys())
        .chain(layout.dormant_placements.keys())
        .chain(layout.monitor_layouts.values().flatten().map(|p| &p.stem))
        .chain(layout.smart_stacks.iter().flat_map(|s| &s.widget_ids))
        .map(String::as_str)
        .collect()
}

/// 日誌記錄的整併進行到哪裡。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    /// 版面帶有同一個編號
    Committed,
    /// 版面沒有編號，但用到新鍵、新的副本都在：應該整併過，之後被舊版 `DeskKit` 存過檔
    Inferred,
    /// 還沒提交
    NotCommitted,
}

fn has_marker(journal: &Journal, layout: &PersistedLayout) -> bool {
    layout.package_migration.as_deref() == Some(journal.id.as_str())
}

/// 舊版 `DeskKit` 存檔時會丟掉不認得的編號：新鍵在計畫時都未被使用，因此版面用到其中任何一個、又沒有
/// 啟用任何舊鍵，**而且新的副本都在**，才視為已提交（使用者也可能自己放了一個同樣的新小工具）。
fn status_of(disk: &Disk<'_>, journal: &Journal, layout: &PersistedLayout) -> Result<Status> {
    if has_marker(journal, layout) {
        return Ok(Status::Committed);
    }
    let used = layout_keys(layout);
    let looks_migrated = journal.keys.values().any(|new| used.contains(new.as_str()))
        && !layout
            .enabled_widgets
            .iter()
            .any(|key| journal.keys.contains_key(key) && !journal.scenes_only.contains(key));
    if !looks_migrated {
        return Ok(Status::NotCommitted);
    }
    for file in &journal.created {
        if !exists(disk, &file.rel)? {
            return Ok(Status::NotCommitted);
        }
    }
    Ok(Status::Inferred)
}

fn exists(disk: &Disk<'_>, rel: &str) -> Result<bool> {
    disk.path(rel)
        .try_exists()
        .with_context(|| format!("檢查 {rel} 失敗"))
}

enum Source {
    Bytes(Vec<u8>),
    /// 原樣複製（憑證與隔離資料不解讀）
    Copy(String),
}

struct NewFile {
    record: FileRecord,
    source: Source,
}

/// 提交之前就全部算好的內容。
struct Work {
    id: String,
    keys: KeyMap,
    scenes_only: BTreeSet<String>,
    kept: BTreeSet<String>,
    stale: Vec<Reminder>,
    layout: PersistedLayout,
    layout_bytes: Vec<u8>,
    created: Vec<NewFile>,
    old: Vec<FileRecord>,
    summary: Summary,
}

/// `<鍵>.toml`、`<鍵>.toml.bak`、`<鍵>.toml.corrupt-*`… → `<鍵>`。
fn key_of_config_file(name: &str) -> Option<&str> {
    let (key, suffix) = name.rsplit_once(".toml")?;
    (suffix.is_empty() || suffix.starts_with('.'))
        .then_some(key)
        .filter(|key| InstanceKey::parse(key).is_some())
}

/// `configs` 裡屬於某個實例的檔案：（檔名、實例鍵）。別的資料夾、名稱無法表示的項目不算。
fn config_files(root: &Path) -> Result<Vec<(String, String)>> {
    let dir = root.join(CONFIGS_DIR);
    let mut found = Vec::new();
    if !dir.try_exists().context("檢查 configs 失敗")? {
        return Ok(found);
    }
    for entry in fs::read_dir(&dir).context("列出 configs 失敗")? {
        let entry = entry.context("列出 configs 失敗")?;
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        if let Ok(name) = entry.file_name().into_string() {
            if let Some(key) = key_of_config_file(&name).map(str::to_string) {
                found.push((name, key));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// 屬於某個實例鍵的設定檔（主檔、備份、暫存與損毀另存檔）。
fn config_files_of(root: &Path, key: &str) -> Result<Vec<String>> {
    Ok(config_files(root)?
        .into_iter()
        .filter(|(_, owner)| owner == key)
        .map(|(name, _)| format!("{CONFIGS_DIR}/{name}"))
        .collect())
}

fn scan_disk(root: &Path) -> Result<DiskKeys> {
    let mut keys = DiskKeys::default();
    for (name, key) in config_files(root)? {
        if name.len() == key.len() + ".toml".len() {
            keys.live.insert(key.clone());
        }
        keys.present.insert(key);
    }
    let data = root.join(WIDGET_DATA_DIR);
    if data.try_exists().context("檢查 widget-data 失敗")? {
        for entry in fs::read_dir(&data).context("列出 widget-data 失敗")? {
            let entry = entry.context("列出 widget-data 失敗")?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if InstanceKey::parse(&name).is_none() {
                continue;
            }
            keys.present.insert(name.clone());
            let listing = list_available(root, &format!("{WIDGET_DATA_DIR}/{name}"));
            if !(listing.files.is_empty() && listing.skipped.is_empty()) {
                keys.live.insert(name);
            }
        }
    }
    for key in &keys.live {
        // 讀不到的設定下次啟動再判斷；在那之前照待辦顯示，內容不變
        if split_config_of(root, key).is_some() {
            keys.split.insert(key.clone());
            if has_todos(root, key) {
                keys.hidden_todos.insert(key.clone());
            }
        }
    }
    Ok(keys)
}

/// 設定檔目前是要分出去的模式時的內容。
fn split_config_of(root: &Path, key: &str) -> Option<StoredConfig> {
    split_source(key)?;
    match read_stored_config(&root.join(CONFIGS_DIR), key) {
        Ok(StoredConfigFile::Readable(config)) => {
            let mode = config.values.get(MODE_CONFIG_KEY).map(String::as_str);
            mode_split(key, mode).map(|_| config)
        }
        _ => None,
    }
}

/// 這張卡片存有待辦內容：小工具資料的 `notes_v1`，或更早的設定 `notes_raw`。資料讀不懂時當作有，
/// 寧可多留一份。
fn has_todos(root: &Path, key: &str) -> bool {
    let filled = |text: &str| !text.trim().is_empty();
    if let Ok(StoredConfigFile::Readable(config)) = read_stored_config(&root.join(CONFIGS_DIR), key)
    {
        let notes = config.values.get(NOTES_CONFIG_KEY);
        if notes.is_some_and(|raw| filled(raw)) {
            return true;
        }
    }
    let path = root.join(WIDGET_DATA_DIR).join(key).join(KV_FILE);
    match read_optional(&path) {
        Ok(None) => false,
        Ok(Some(raw)) => serde_json::from_slice::<BTreeMap<String, String>>(&raw)
            .map_or(true, |kv| {
                kv.get(NOTES_KV_KEY).is_some_and(|raw| filled(raw))
            }),
        Err(_) => true,
    }
}

/// 留在原處的舊實例改回待辦：否則下次啟動會再被當成要搬走的番茄鐘。
fn stay_as_todo(disk: &Disk<'_>, key: &str) -> Result<()> {
    let Some(mut config) = split_config_of(disk.root, key) else {
        return Ok(());
    };
    config
        .values
        .insert(MODE_CONFIG_KEY.to_string(), STAYING_MODE.to_string());
    let bytes = stored_config_bytes(&config)?;
    for suffix in [".toml.bak", ".toml"] {
        disk.write(&format!("{CONFIGS_DIR}/{key}{suffix}"), &bytes)?;
    }
    Ok(())
}

/// 目前會被載入的情境檔（主檔優先，其次備份）。
fn read_scenes(root: &Path) -> Result<SceneFile> {
    for name in SCENE_FILES {
        if let Some(file) = read_optional(&root.join(name))?.and_then(|raw| parse_scene_file(&raw))
        {
            return Ok(file);
        }
    }
    Ok(SceneFile::default())
}

/// 換鍵計畫與要搬的檔案。檔案讀不到的實例加進 `held`（原因記在 `waiting`）後重新計畫，直到其餘都讀得到。
fn plan_readable(
    disk: &Disk<'_>,
    layout: &PersistedLayout,
    (scenes, keys_on_disk): (&SceneFile, &DiskKeys),
    first_run_order: &[&str],
    held: &mut Held,
    waiting: &mut Vec<HeldWidget>,
) -> (MigrationPlan, Files) {
    let (plan, files) = loop {
        let plan = transform::plan(layout, scenes, keys_on_disk, held, first_run_order);
        let mut files = Files::default();
        let before = held.keys.len();
        for entry in &plan.entries {
            if let Err(err) = collect_instance_files(disk, entry, &mut files) {
                tracing::warn!(id = %entry.old_key, error = %format!("{err:#}"), "小工具的檔案讀不到，這次不整併它");
                if held.keys.insert(entry.old_key.clone()) {
                    waiting.push(HeldWidget {
                        key: entry.old_key.clone(),
                        issue: err.downcast_ref().cloned(),
                    });
                }
            }
        }
        if held.keys.len() == before {
            break (plan, files);
        }
    };
    waiting.sort_by(|a, b| a.key.cmp(&b.key));
    (plan, files)
}

/// 換鍵計畫的各種對照（意義見 [`Journal`]）。
struct KeySets {
    keys: KeyMap,
    /// 桌面上的實例（不含只有情境換鍵的）
    moved: KeyMap,
    scenes_only: BTreeSet<String>,
    kept: BTreeSet<String>,
}

fn key_sets(plan: &MigrationPlan, scenes: &SceneFile, disk: &DiskKeys) -> KeySets {
    let pairs = |plan: &MigrationPlan| -> KeyMap {
        plan.entries
            .iter()
            .map(|e| (e.old_key.clone(), e.new_key.clone()))
            .collect()
    };
    let (keys, moved) = (pairs(plan), pairs(&plan.for_layout()));
    let scenes_only = keys
        .keys()
        .filter(|key| !moved.contains_key(*key))
        .cloned()
        .collect();
    let staying = transform::scene_keys_staying(scenes);
    let kept = moved
        .keys()
        .filter(|key| disk.hidden_todos.contains(*key) || staying.contains(key.as_str()))
        .cloned()
        .collect();
    KeySets {
        keys,
        moved,
        scenes_only,
        kept,
    }
}

/// 計算整併後的一切內容；沒有舊資料時為 `None`。只讀取，不改動磁碟。
///
/// 某個實例的檔案讀不到時把它加進 `held`（原因記在 `waiting`），其餘照常整併。
fn prepare(
    disk: &Disk<'_>,
    layout: &PersistedLayout,
    options: &Options<'_>,
    held: &mut Held,
    waiting: &mut Vec<HeldWidget>,
) -> Result<Option<Work>> {
    let root = options.data_dir;
    let scenes = read_scenes(root)?;
    let keys_on_disk = scan_disk(root)?;
    let mut summary = Summary::default();
    let (plan, files) = plan_readable(
        disk,
        layout,
        (&scenes, &keys_on_disk),
        options.first_run_order,
        held,
        waiting,
    );
    let Files {
        mut created,
        mut old,
        warnings,
    } = files;
    summary.warnings = warnings;
    let credentials = plan_credential_moves(root, &|id| held.packages.contains(id))
        .context("檢查帳號憑證失敗")?;
    for credential in &credentials {
        match collect_credential(disk, credential) {
            Ok((file, source)) => {
                created.push(file);
                old.push(source);
                summary.credentials += 1;
            }
            Err(err) => {
                tracing::warn!(error = %format!("{err:#}"), "帳號憑證讀不到，下次啟動再搬");
                summary
                    .warnings
                    .push("有一個帳號的登入資料目前讀不到，下次啟動會再試".to_string());
            }
        }
    }
    let KeySets {
        keys,
        moved,
        scenes_only,
        kept,
    } = key_sets(&plan, &scenes, &keys_on_disk);
    let notifications = read_notifications(root)?;
    let stale = notifications
        .as_deref()
        .map(|raw| transform::stale_reminders(raw, &moved))
        .unwrap_or_default();
    let notifications_change = notifications
        .is_some_and(|raw| transform::migrate_notifications(&raw, &moved, &stale, held).is_some());
    if plan.is_noop()
        && summary.credentials == 0
        && !notifications_change
        && !transform::has_package_records(layout, held)
    {
        return Ok(None);
    }
    if !plan.unallocated.is_empty() {
        summary.warnings.push(format!(
            "有 {} 個小工具因同一套件的數量已達上限而保留原樣",
            plan.unallocated.len()
        ));
    }

    let id = migration_id(layout, options.now)?;
    let new_layout =
        transform::migrate_layout(layout, &plan, held, &keys_on_disk.hidden_todos, &id);
    let layout_bytes = serialize_layout(&new_layout)
        .context("整併後的版面無法序列化")?
        .into_bytes();
    // 情境在提交之後才寫入：先確認寫得出來
    let new_scenes = transform::migrate_scenes(&scenes, &keys);
    serialize_scenes(&new_scenes).context("整併後的情境無法序列化")?;
    summary.scenes = scenes
        .scenes
        .iter()
        .zip(&new_scenes.scenes)
        .filter(|(a, b)| a != b)
        .count();
    summary.moved = plan
        .entries
        .iter()
        .map(|e| MovedInstance {
            old_key: e.old_key.clone(),
            new_key: e.new_key.clone(),
            mode: e.rule.mode(),
            enabled: new_layout.enabled_widgets.contains(&e.new_key),
        })
        .collect();
    Ok(Some(Work {
        id,
        keys,
        scenes_only,
        kept,
        stale,
        layout: new_layout,
        layout_bytes,
        created,
        old,
        summary,
    }))
}

/// 時間加上內容雜湊：系統時鐘被調回時也不會與之前的整併同號。
fn migration_id(layout: &PersistedLayout, now: SystemTime) -> Result<String> {
    let nanos = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let digest = sha256_hex(serialize_layout(layout)?.as_bytes());
    Ok(format!("{nanos:x}-{}", &digest[..12]))
}

/// 一個憑證要寫出的副本，以及之後要刪除的舊檔案。
fn collect_credential(
    disk: &Disk<'_>,
    credential: &CredentialMove,
) -> Result<(NewFile, FileRecord)> {
    let from = format!("{SECRETS_DIR}/{}", credential.from);
    let sha256 = sha256_hex(&disk.read(&from)?);
    let file = NewFile {
        record: FileRecord {
            rel: format!("{SECRETS_DIR}/{}", credential.to),
            sha256: sha256.clone(),
        },
        source: Source::Copy(from.clone()),
    };
    Ok((file, FileRecord { rel: from, sha256 }))
}

fn read_notifications(root: &Path) -> Result<Option<String>> {
    Ok(read_optional(&root.join(NOTIFICATIONS_FILE))?.and_then(|raw| String::from_utf8(raw).ok()))
}

/// 要寫出的新檔案與之後要刪除的舊檔案。
#[derive(Default)]
struct Files {
    created: Vec<NewFile>,
    old: Vec<FileRecord>,
    warnings: Vec<String>,
}

/// 加入一個實例的檔案；任何一個讀不到時什麼都不加。
fn collect_instance_files(disk: &Disk<'_>, entry: &KeyMigration, files: &mut Files) -> Result<()> {
    let (old_key, new_key) = (&entry.old_key, &entry.new_key);
    let mut created = Vec::new();
    let mut old = Vec::new();
    let mut warnings = Vec::new();
    if disk.path(&format!("{CONFIGS_DIR}/{old_key}.toml")).is_dir() {
        warnings.push(format!("{old_key} 的設定檔是一個資料夾，改用預設設定"));
    }
    let mut config = match read_stored_config(&disk.path(CONFIGS_DIR), old_key)
        .map_err(|err| blame(&disk.path(&format!("{CONFIGS_DIR}/{old_key}.toml")), err))?
    {
        StoredConfigFile::Readable(config) => config,
        StoredConfigFile::Missing => StoredConfig::default(),
        StoredConfigFile::Unreadable => {
            warnings.push(format!(
                "{old_key} 的設定檔原本就已損毀，改用預設設定（損毀的檔案已保留）"
            ));
            let from = format!("{CONFIGS_DIR}/{old_key}.toml");
            created.push(NewFile {
                record: FileRecord {
                    rel: format!("{CONFIGS_DIR}/{new_key}.toml.corrupt-0"),
                    sha256: sha256_hex(&disk.read(&from)?),
                },
                source: Source::Copy(from),
            });
            StoredConfig::default()
        }
    };
    entry.rule.migrate_config(&mut config);
    let bytes =
        stored_config_bytes(&config).with_context(|| format!("{old_key} 的設定無法寫成新格式"))?;
    // 備份也寫一份：主檔之後損毀時仍有完整的內容可還原
    for suffix in [".toml.bak", ".toml"] {
        created.push(NewFile {
            record: FileRecord {
                rel: format!("{CONFIGS_DIR}/{new_key}{suffix}"),
                sha256: sha256_hex(&bytes),
            },
            source: Source::Bytes(bytes.clone()),
        });
    }

    for rel in config_files_of(disk.root, old_key)? {
        let sha256 = sha256_hex(&disk.read(&rel)?);
        if let Some((_, when)) = rel.rsplit_once(".toml.corrupt-") {
            created.push(NewFile {
                record: FileRecord {
                    rel: format!("{CONFIGS_DIR}/{new_key}.toml.corrupt-{when}"),
                    sha256: sha256.clone(),
                },
                source: Source::Copy(rel.clone()),
            });
        }
        old.push(FileRecord { rel, sha256 });
    }
    let old_dir = format!("{WIDGET_DATA_DIR}/{old_key}");
    for rel in list_files(disk.root, &old_dir)? {
        let sha256 = sha256_hex(&disk.read(&rel)?);
        let tail = &rel[old_dir.len()..];
        created.push(NewFile {
            record: FileRecord {
                rel: format!("{WIDGET_DATA_DIR}/{new_key}{tail}"),
                sha256: sha256.clone(),
            },
            source: Source::Copy(rel.clone()),
        });
        old.push(FileRecord { rel, sha256 });
    }
    files.created.append(&mut created);
    // 舊鍵仍在桌面上使用的，舊檔案不刪
    if !entry.scenes_only {
        files.old.append(&mut old);
    }
    files.warnings.append(&mut warnings);
    Ok(())
}

/// 最上層的檔案是否要備份（快取、日誌、暫存與鎖定檔除外）。
fn is_settings_file(name: &str) -> bool {
    !Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["bin", "log", "tmp", "lock"]
                .iter()
                .any(|skip| ext.eq_ignore_ascii_case(skip))
        })
}

/// 準備好的備份。
struct Backup {
    /// 定案後的資料夾（相對路徑）
    rel: String,
    /// 這次新寫的（目前仍是 `.partial`）；沿用先前內容完全相同的備份時為 `false`
    fresh: bool,
    /// 沒有放進備份的項目
    skipped: Vec<String>,
}

/// 要備份的檔案。
#[derive(Default)]
struct BackupSources {
    records: Vec<FileRecord>,
    bytes: u64,
    skipped: Vec<String>,
}

fn size_of_file(disk: &Disk<'_>, rel: &str) -> u64 {
    fs::metadata(disk.path(rel)).map_or(0, |m| m.len())
}

/// 選出要備份的檔案。`old`（要搬移的）與這次會改寫的檔案必須讀得到；其餘讀不到或超過上限就略過。
fn backup_sources(disk: &Disk<'_>, old: &[FileRecord]) -> Result<BackupSources> {
    let mut out = BackupSources {
        records: old.to_vec(),
        ..BackupSources::default()
    };
    // 提交與收尾會改寫或輪替的檔案（見 [`finish`]）
    let mut rewritten: Vec<String> = [
        LAYOUT_FILE,
        SCENE_FILES[0],
        SCENE_FILES[1],
        NOTIFICATIONS_FILE,
    ]
    .map(str::to_string)
    .to_vec();
    rewritten.extend((1..=3).map(|n| format!("{LAYOUT_FILE}.bak.{n}")));
    for rel in rewritten {
        if exists(disk, &rel)? {
            let sha256 = sha256_hex(&disk.read(&rel)?);
            out.records.push(FileRecord { rel, sha256 });
        }
    }
    out.bytes = out
        .records
        .iter()
        .map(|record| size_of_file(disk, &record.rel))
        .sum();
    let required: BTreeSet<String> = out.records.iter().map(|r| r.rel.clone()).collect();

    // 設定與憑證優先，小工具的資料以整個實例為單位
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for entry in fs::read_dir(disk.root).context("列出資料資料夾失敗")? {
        let entry = entry.context("列出資料資料夾失敗")?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().is_ok_and(|t| t.is_file()) && is_settings_file(&name) {
            groups.push((name.clone(), vec![name]));
        }
    }
    for dir in [CONFIGS_DIR, SECRETS_DIR] {
        let listing = list_available(disk.root, dir);
        out.skipped.extend(listing.skipped);
        groups.extend(
            listing
                .files
                .into_iter()
                .map(|rel| (rel.clone(), vec![rel])),
        );
    }
    let data = list_available(disk.root, WIDGET_DATA_DIR);
    out.skipped.extend(data.skipped);
    let mut instances: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for rel in data.files {
        let owner: Vec<&str> = rel.split('/').take(2).collect();
        instances.entry(owner.join("/")).or_default().push(rel);
    }
    groups.sort();
    groups.extend(instances);

    let (mut total, mut count) = (0_u64, 0_usize);
    for (group, files) in groups {
        let files: Vec<String> = files
            .into_iter()
            .filter(|rel| !required.contains(rel))
            .collect();
        let size: u64 = files.iter().map(|rel| size_of_file(disk, rel)).sum();
        if size > OPTIONAL_GROUP_BYTES
            || total + size > OPTIONAL_TOTAL_BYTES
            || count + files.len() > OPTIONAL_FILES
        {
            out.skipped.push(group);
            continue;
        }
        total += size;
        count += files.len();
        for rel in files {
            match disk.read(&rel) {
                Ok(bytes) => out.records.push(FileRecord {
                    sha256: sha256_hex(&bytes),
                    rel,
                }),
                Err(_) => out.skipped.push(rel),
            }
        }
    }
    out.bytes += total;
    out.records.sort();
    out.skipped.sort();
    Ok(out)
}

/// `base` 裡每個檔案都與 `records` 相同。
fn backup_is_intact(disk: &Disk<'_>, base: &str, records: &[FileRecord]) -> bool {
    records.iter().all(|record| {
        read_optional(&disk.path(&format!("{base}/{}", record.rel)))
            .ok()
            .flatten()
            .is_some_and(|bytes| sha256_hex(&bytes) == record.sha256)
    })
}

/// 把備份寫進 `.partial` 資料夾並逐檔比對（之後才改名定案，見 [`write_copies`]）。上次失敗的整併已留有
/// 內容完全相同的備份時沿用它。失敗時清掉寫到一半的資料夾。
fn stage_backup(disk: &Disk<'_>, options: &Options<'_>, old: &[FileRecord]) -> Result<Backup> {
    let sources = backup_sources(disk, old)?;
    let manifest = serde_json::to_vec_pretty(&sources.records)?;
    let backups = disk.path(BACKUPS_DIR);
    if backups.try_exists().context("檢查備份資料夾失敗")? {
        for entry in fs::read_dir(&backups).context("列出備份資料夾失敗")? {
            let name = entry
                .context("列出備份資料夾失敗")?
                .file_name()
                .to_string_lossy()
                .into_owned();
            if !name.starts_with(BACKUP_PREFIX) {
                continue;
            }
            let base = format!("{BACKUPS_DIR}/{name}");
            if name.ends_with(PARTIAL_SUFFIX) {
                // 自己上次寫到一半的備份（來源都還在原處）
                if let Err(err) = disk.remove_tree(&base) {
                    tracing::warn!(error = %format!("{err:#}"), "清除寫到一半的備份失敗");
                }
            } else if fs::read(disk.path(&format!("{base}/{BACKUP_MANIFEST}")))
                .is_ok_and(|raw| raw == manifest)
                && backup_is_intact(disk, &base, &sources.records)
            {
                return Ok(Backup {
                    rel: base,
                    fresh: false,
                    skipped: sources.skipped,
                });
            }
        }
    }
    let copies: u64 = old.iter().map(|r| size_of_file(disk, &r.rel)).sum();
    let needed = sources.bytes + copies + SPACE_MARGIN;
    if options.free_bytes.is_some_and(|free| free < needed) {
        return Err(NotEnoughSpace {
            needed_mb: needed.div_ceil(1 << 20),
        }
        .into());
    }

    let secs = options
        .now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (_, shown) = crate::diagnostics::local_timestamp(secs, options.utc_offset_minutes);
    let stamp = shown.replace(' ', "-").replace(':', "");
    let taken = |name: &str| {
        let base = disk.path(&format!("{BACKUPS_DIR}/{name}"));
        base.exists() || sibling_with_suffix(&base, PARTIAL_SUFFIX).exists()
    };
    let mut name = format!("{BACKUP_PREFIX}{stamp}");
    let mut n = 2;
    while taken(&name) {
        name = format!("{BACKUP_PREFIX}{stamp}-{n}");
        n += 1;
    }
    let target = format!("{BACKUPS_DIR}/{name}");
    let partial = format!("{target}{PARTIAL_SUFFIX}");
    let mut notes = vec![
        (
            BACKUP_README,
            restore_instructions(&shown, !sources.skipped.is_empty()).into_bytes(),
        ),
        (BACKUP_MANIFEST, manifest),
    ];
    if !sources.skipped.is_empty() {
        notes.push((BACKUP_SKIPPED, skipped_list(&sources.skipped).into_bytes()));
    }
    if let Err(err) = fill_backup(disk, &partial, &sources.records, &notes) {
        if let Err(undo) = disk.remove_tree(&partial) {
            tracing::warn!(error = %format!("{undo:#}"), "清除寫到一半的備份失敗，下次啟動再試");
        }
        return Err(err);
    }
    Ok(Backup {
        rel: target,
        fresh: true,
        skipped: sources.skipped,
    })
}

fn fill_backup(
    disk: &Disk<'_>,
    partial: &str,
    records: &[FileRecord],
    notes: &[(&str, Vec<u8>)],
) -> Result<()> {
    for record in records {
        let bytes = disk.read(&record.rel)?;
        if sha256_hex(&bytes) != record.sha256 {
            bail!("{} 在備份期間被改動", record.rel);
        }
        disk.write(&format!("{partial}/{}", record.rel), &bytes)?;
    }
    for (name, bytes) in notes {
        disk.write(&format!("{partial}/{name}"), bytes)?;
    }
    Ok(())
}

/// 移除沒有完成的整併自己建立的備份。原本的檔案有任何一個不在原處，或備份裡另存了使用者的內容時留著。
fn drop_backup(disk: &Disk<'_>, journal: &Journal) -> Result<()> {
    if !journal.owns_backup {
        return Ok(());
    }
    let partial = format!("{}{PARTIAL_SUFFIX}", journal.backup);
    if exists(disk, &journal.backup)? {
        let records = read_optional(&disk.path(&format!("{}/{BACKUP_MANIFEST}", journal.backup)))?
            .and_then(|raw| serde_json::from_slice::<Vec<FileRecord>>(&raw).ok());
        let mut intact =
            records.is_some() && !exists(disk, &format!("{}/superseded", journal.backup))?;
        // 版面備份（`layout.json.bak.*`）會輪替，少了一份不代表有東西遺失
        let rotates = format!("{LAYOUT_FILE}.bak.");
        for record in records.iter().flatten() {
            if record.rel.starts_with(&rotates) {
                continue;
            }
            intact = intact && exists(disk, &record.rel)?;
        }
        if !intact {
            return Ok(());
        }
        // 先改名：刪到一半中斷時，下次啟動會把它當成寫到一半的備份清掉
        disk.remove_tree(&partial)?;
        disk.step("drop backup", || {
            rename_dir(&disk.path(&journal.backup), &disk.path(&partial))
        })?;
    }
    disk.remove_tree(&partial)
}

/// 備份資料夾裡的還原說明（以記事本開啟：加上 BOM、使用 CRLF）。`has_skipped`：有項目沒有放進備份。
fn restore_instructions(when: &str, has_skipped: bool) -> String {
    let own_files = if has_skipped {
        format!("{BACKUP_README}、{BACKUP_MANIFEST} 與 {BACKUP_SKIPPED}")
    } else {
        format!("{BACKUP_README} 與 {BACKUP_MANIFEST}")
    };
    let mut text = format!(
        "\u{feff}DeskKit 小工具整併前的備份\n\
         備份時間：{when}\n\
         \n\
         這個版本的 DeskKit 把功能相近的小工具合併成一個，例如時鐘、行事曆與倒數日合併為「日期與時間」。\n\
         合併前，DeskKit 自動把你的設定複製到這個資料夾：桌面版面、情境、小工具設定、\n\
         待辦與計時資料，以及已連結帳號的登入憑證。\n\
         \n\
         一切正常時不需要理會這個資料夾。DeskKit 不會自動刪除它；確定用不到時可以自行刪除。\n\
         \n\
         還原會回到備份當時的樣子。備份之後的改變，例如新增或勾選的待辦、移動過的小工具與改過的設定，\n\
         都不會留下。\n\
         \n\
         如何還原\n\
         1. 在系統匣的 DeskKit 圖示上按右鍵，選擇結束。\n\
         2. 開啟 DeskKit 的資料夾，也就是這個資料夾往上兩層（檔案總管網址列輸入 %LOCALAPPDATA%\\DeskKit）。\n\
         3. 把其中的 configs、widget-data、secrets、package-migration 資料夾與所有 .json 檔案\n\
            （包含檔名中有 .json.bak 的備份）移到別的地方，先不要刪除。\n\
         4. 把這個備份資料夾裡的內容全部複製過去。{own_files} 不必複製。\n\
         5. 安裝合併前的 DeskKit 版本，再啟動。若直接啟動新版，它會再合併一次。\n\
         \n\
         注意\n\
         - secrets 裡的登入憑證已加密，只能在這台電腦、同一個 Windows 帳號下使用。\n\
         - 在 DeskKit 中斷某個帳號的連結時，這裡的那份登入憑證也會一併刪除。\n\
           還原後，那個帳號需要重新連結。\n\
         - 小工具設定裡的密碼與金鑰同樣維持加密。待辦內容等其他文字沒有加密，\n\
           請不要把這個資料夾分享給別人。\n\
         - 若有 superseded 資料夾，裡面是合併期間又被改動過、因此另外保留的檔案。\n"
    );
    if has_skipped {
        let _ = write!(
            text,
            "\n\
             沒有放進備份的項目\n\
             有些項目與這次合併無關，因為太大或當時讀不到而沒有複製，也沒有被改動。完整清單在\n\
             「{BACKUP_SKIPPED}」。還原時請在第 4 步之後，把清單上的項目從第 3 步移開的地方\n\
             搬回原來的位置。\n"
        );
    }
    text.replace('\n', "\r\n")
}

/// 沒有放進備份的項目的完整清單（格式同 [`restore_instructions`]）。
fn skipped_list(skipped: &[String]) -> String {
    let mut text = format!(
        "\u{feff}沒有放進備份的項目（共 {} 個，路徑從 DeskKit 的資料夾算起）\n\
         還原方法請看「{BACKUP_README}」。\n\n",
        skipped.len()
    );
    for rel in skipped {
        let _ = writeln!(text, "- {rel}");
    }
    text.replace('\n', "\r\n")
}

/// 執行每一個步驟，前面的失敗不影響後面的；最後把所有錯誤合併回傳。
fn run_all<'s>(
    steps: impl IntoIterator<Item = Box<dyn FnOnce() -> Result<()> + 's>>,
) -> Result<()> {
    let errors: Vec<_> = steps.into_iter().filter_map(|step| step().err()).collect();
    join_errors(&errors)
}

/// 把好幾個錯誤合併成一個；第一個註明了檔案的（見 [`blame`]）仍可由合併後的錯誤取得。
fn join_errors(errors: &[anyhow::Error]) -> Result<()> {
    if errors.is_empty() {
        return Ok(());
    }
    let text: Vec<String> = errors.iter().map(|err| format!("{err:#}")).collect();
    let issue = errors
        .iter()
        .find_map(|err| err.downcast_ref::<FileIssue>());
    Err(match issue {
        Some(issue) => anyhow::Error::new(issue.clone()).context(text.join("；")),
        None => anyhow::anyhow!(text.join("；")),
    })
}

/// 提交後的收尾：提醒、情境、版面備份。每一步互不相依，都可以重複執行；提醒最急，先做。
fn finish(disk: &Disk<'_>, journal: &Journal, now: SystemTime) -> Result<()> {
    run_all([
        Box::new(|| finish_notifications(disk, journal)) as Box<dyn FnOnce() -> Result<()>>,
        Box::new(|| finish_scenes(disk, journal, SCENE_FILES[0])),
        Box::new(|| finish_scenes(disk, journal, SCENE_FILES[1])),
        Box::new(|| finish_layout(disk, journal, now)),
        Box::new(|| {
            let steps = journal.kept.iter().map(|key| {
                Box::new(move || stay_as_todo(disk, key)) as Box<dyn FnOnce() -> Result<()>>
            });
            run_all(steps)
        }),
    ])
}

fn finish_notifications(disk: &Disk<'_>, journal: &Journal) -> Result<()> {
    if let Some(raw) = read_notifications(disk.root)? {
        let migrated = transform::migrate_notifications(
            &raw,
            &journal.moved_keys(),
            &journal.stale,
            &journal.held,
        );
        if let Some(text) = migrated {
            disk.write(NOTIFICATIONS_FILE, text.as_bytes())?;
        }
    }
    Ok(())
}

fn finish_scenes(disk: &Disk<'_>, journal: &Journal, name: &str) -> Result<()> {
    let Some(file) = read_optional(&disk.path(name))?.and_then(|raw| parse_scene_file(&raw)) else {
        return Ok(());
    };
    let migrated = transform::migrate_scenes(&file, &journal.keys);
    if migrated == file {
        return Ok(());
    }
    disk.write(name, &serialize_scenes(&migrated)?)
}

fn finish_layout(disk: &Disk<'_>, journal: &Journal, now: SystemTime) -> Result<()> {
    // 舊版 `DeskKit` 存過檔的版面會少了編號與保留清單：補回去
    let layout_path = disk.path(LAYOUT_FILE);
    if let Some(mut layout) = load_layout(disk.root)? {
        if !has_marker(journal, &layout) {
            layout.package_migration = Some(journal.id.clone());
            for key in &journal.retained {
                if !layout.retained_instances.contains(key) {
                    layout.retained_instances.push(key.clone());
                }
            }
            let bytes = serialize_layout(&layout)?;
            disk.step("restore marker", || {
                make_layout_writable(&layout_path)?;
                write_layout_bytes(&layout_path, bytes.as_bytes(), now, true)
            })?;
        }
    }
    disk.step("refresh layout backups", || {
        make_layout_writable(&layout_path)?;
        refresh_backups_after_migration(&layout_path, &journal.id)
    })
    .map_err(|err| blame(&layout_path, err))
}

/// 某個實例鍵在磁碟上的所有檔案離開原位（見 [`Disk::retire`]）。
fn retire_key(
    disk: &Disk<'_>,
    key: &str,
    known: &BTreeMap<&str, &FileRecord>,
    backup: &str,
) -> Result<()> {
    let dir = format!("{WIDGET_DATA_DIR}/{key}");
    let mut found = config_files_of(disk.root, key)?;
    found.extend(list_files(disk.root, &dir)?);
    for rel in found {
        disk.retire(&rel, known.get(rel.as_str()).copied(), backup)?;
    }
    disk.remove_empty_dirs(&dir)
}

/// 刪除舊鍵的檔案與日誌，整併到此結束。
///
/// 每個小工具先確認新的副本都在（不見了就補寫）、備份裡有舊檔案，才刪除舊檔案；做不到的那一個
/// 留著，日誌也留著，下次啟動再試。
fn clean_up(disk: &Disk<'_>, journal: &Journal) -> Result<()> {
    let layout = load_layout(disk.root)?.unwrap_or_default();
    let scenes = read_scenes(disk.root)?;
    let mut used = layout_keys(&layout);
    used.extend(transform::scene_keys(&scenes));
    let known: BTreeMap<&str, &FileRecord> =
        journal.old.iter().map(|f| (f.rel.as_str(), f)).collect();
    let mut errors = Vec::new();
    for (old_key, new_key) in &journal.keys {
        // 舊鍵所屬的套件還在使用：留著的、之後又放回桌面的，或存有待辦內容的都不刪
        let stays = split_source(old_key).is_some()
            && (journal.scenes_only.contains(old_key)
                || journal.kept.contains(old_key)
                || used.contains(old_key.as_str())
                || has_todos(disk.root, old_key));
        let retired = (|| {
            let primary = package_of(new_key) == new_key;
            // 使用者之後明確刪掉的額外實例不補寫
            if primary || used.contains(new_key.as_str()) {
                restore_missing_copies(disk, journal, old_key, new_key)?;
            }
            if stays {
                return stay_as_todo(disk, old_key);
            }
            for record in journal.old.iter().filter(|r| belongs_to(&r.rel, old_key)) {
                disk.ensure_backed_up(record, &journal.backup)?;
            }
            retire_key(disk, old_key, &known, &journal.backup)
        })();
        errors.extend(retired.err());
    }
    for file in secrets_in(&journal.old) {
        let retired = (|| {
            // 舊檔案還在而新的不見了：補回新的（中斷帳號連結時會把兩個都刪掉）
            for copy in secrets_in(&journal.created).filter(|c| c.sha256 == file.sha256) {
                if exists(disk, &file.rel)? && !exists(disk, &copy.rel)? {
                    disk.write_new(&copy.rel, &disk.read(&file.rel)?)?;
                }
            }
            disk.ensure_backed_up(file, &journal.backup)?;
            disk.retire(&file.rel, Some(file), &journal.backup)
        })();
        errors.extend(retired.err());
    }
    join_errors(&errors).context("有舊檔案留在原處")?;
    remove_journal(disk)
}

/// `rel` 是否為實例 `key` 的設定檔或資料。
fn belongs_to(rel: &str, key: &str) -> bool {
    match rel.split_once('/') {
        Some((CONFIGS_DIR, name)) => key_of_config_file(name) == Some(key),
        Some((WIDGET_DATA_DIR, rest)) => rest.split('/').next() == Some(key),
        _ => false,
    }
}

/// 新實例的設定或資料不見了：由舊檔案（或備份）補寫。補不回來時回傳錯誤（呼叫端就不刪舊檔案）。
fn restore_missing_copies(
    disk: &Disk<'_>,
    journal: &Journal,
    old_key: &str,
    new_key: &str,
) -> Result<()> {
    for record in journal
        .created
        .iter()
        .filter(|r| belongs_to(&r.rel, new_key))
    {
        if exists(disk, &record.rel)? {
            continue;
        }
        let bytes = original_of(disk, journal, old_key, record)?
            .with_context(|| format!("{} 不見了，而且補不回來", record.rel))?;
        tracing::warn!(rel = %record.rel, "整併寫出的檔案不見了，已由原本的內容補回");
        disk.write_new(&record.rel, &bytes)?;
    }
    Ok(())
}

/// 由整併前的內容重新產生一個副本；找不到內容相符的來源時為 `None`。
fn original_of(
    disk: &Disk<'_>,
    journal: &Journal,
    old_key: &str,
    record: &FileRecord,
) -> Result<Option<Vec<u8>>> {
    for base in [String::new(), format!("{}/", journal.backup)] {
        let same = journal.old.iter().filter(|r| r.sha256 == record.sha256);
        for source in same {
            let bytes = read_optional(&disk.path(&format!("{base}{}", source.rel)))?;
            if let Some(bytes) = bytes.filter(|b| sha256_hex(b) == record.sha256) {
                return Ok(Some(bytes));
            }
        }
        // 設定檔改寫過，沒有內容相同的來源：再改寫一次
        let configs = disk.path(&format!("{base}{CONFIGS_DIR}"));
        let mut config = match read_stored_config(&configs, old_key)? {
            StoredConfigFile::Readable(config) => config,
            _ => StoredConfig::default(),
        };
        if let Some(rule) = KeyRule::of_moved(old_key) {
            rule.migrate_config(&mut config);
        }
        let bytes = stored_config_bytes(&config)?;
        if sha256_hex(&bytes) == record.sha256 {
            return Ok(Some(bytes));
        }
    }
    Ok(None)
}

fn secrets_in(files: &[FileRecord]) -> impl Iterator<Item = &FileRecord> {
    files.iter().filter(|f| f.rel.starts_with("secrets/"))
}

/// 退回未提交的整併：刪掉已寫出的副本。版面或情境正在使用的新鍵不動（那是使用者後來新增的）。
fn discard(disk: &Disk<'_>, journal: &Journal, layout: &PersistedLayout) -> Result<()> {
    let scenes = read_scenes(disk.root)?;
    let mut used = layout_keys(layout);
    used.extend(transform::scene_keys(&scenes));
    let known: BTreeMap<&str, &FileRecord> = journal
        .created
        .iter()
        .map(|f| (f.rel.as_str(), f))
        .collect();
    let nothing_known = BTreeMap::new();
    for (old_key, key) in &journal.keys {
        if used.contains(key.as_str()) {
            continue;
        }
        // 只有來源都還在原處時才刪除副本，否則另外保留
        let mut has_source = true;
        for record in journal.old.iter().filter(|r| belongs_to(&r.rel, old_key)) {
            has_source = has_source && exists(disk, &record.rel)?;
        }
        let known = if has_source { &known } else { &nothing_known };
        retire_key(disk, key, known, &journal.backup)?;
    }
    let packages: BTreeSet<&str> = used.iter().map(|key| package_of(key)).collect();
    for file in secrets_in(&journal.created) {
        let in_use = LEGACY_MIGRATION_MAP.iter().any(|legacy| {
            packages.contains(legacy.package_id)
                && legacy.is_renamed()
                && file
                    .rel
                    .contains(&format!("--{}.bin", legacy.package_id.replace('.', "_d")))
        });
        disk.remove(&format!("{}.tmp", file.rel))?;
        if !in_use {
            let mut has_source = false;
            for source in secrets_in(&journal.old).filter(|old| old.sha256 == file.sha256) {
                has_source = has_source || exists(disk, &source.rel)?;
            }
            disk.retire(&file.rel, has_source.then_some(file), &journal.backup)?;
        }
    }
    // 清不掉備份（例如被別的程式開著）只是多佔空間，不可因此擋住之後的整併
    if let Err(err) = drop_backup(disk, journal) {
        tracing::warn!(error = %format!("{err:#}"), "清除沒有用到的備份失敗");
    }
    remove_journal(disk)
}

fn remove_journal(disk: &Disk<'_>) -> Result<()> {
    disk.remove(JOURNAL_FILE)?;
    // 只在空的時候移除（另存的損毀日誌留著）
    let _ = fs::remove_dir(disk.path(JOURNAL_DIR));
    Ok(())
}

/// `--migrate-dir`：在指定的資料夾（設定的複本）上執行整併並回傳摘要。不啟動小工具，也不碰預設位置。
///
/// # Errors
/// 資料夾不存在、就是正在使用的設定資料夾，或整併失敗時回傳錯誤。
pub fn run_on_copy(dir: &Path, live_dir: &Path, options: &CopyOptions<'_>) -> Result<String> {
    let full = fs::canonicalize(dir).with_context(|| format!("找不到資料夾 {}", dir.display()))?;
    if let Ok(live) = fs::canonicalize(live_dir) {
        if full.starts_with(&live) || live.starts_with(&full) {
            bail!("這是 DeskKit 正在使用的設定資料夾；請先複製到別的位置再試");
        }
    }
    let held = Held::default();
    let outcome = run(&Options {
        data_dir: &full,
        held: &held,
        first_run_order: options.first_run_order,
        now: options.now,
        utc_offset_minutes: options.utc_offset_minutes,
        clean_up: CleanUp::Now,
        free_bytes: deskkit_desktop::free_disk_bytes(&full),
    })?;
    Ok(describe(&outcome))
}

/// [`run_on_copy`] 的執行條件。
pub struct CopyOptions<'a> {
    /// 見 [`Options::first_run_order`]
    pub first_run_order: &'a [&'a str],
    /// 現在時間
    pub now: SystemTime,
    /// 本機時區偏移
    pub utc_offset_minutes: i32,
}

const PREVIOUS_FINISHED: &str = "已完成上一次整併的收尾，舊檔案已刪除。\n";

/// 每個留在原處的小工具一行，附上擋住它的檔案。
fn describe_waiting(waiting: &[HeldWidget]) -> String {
    let mut text = String::new();
    for item in waiting {
        let why = item
            .issue
            .as_ref()
            .map_or_else(|| "等舊檔案刪除後再整併".to_string(), ToString::to_string);
        let _ = writeln!(text, "  {}：{why}", item.key);
    }
    text
}

/// 給人看的摘要（不含設定內容、待辦、情境名稱或憑證）。
pub fn describe(outcome: &Outcome) -> String {
    let summary = match outcome {
        Outcome::NotNeeded => {
            return "沒有需要整併的舊小工具，沒有改動任何檔案。\n".to_string();
        }
        Outcome::LayoutUnavailable => {
            return "找不到可讀取的 layout.json（或它來自較新的版本），沒有改動任何檔案。\n"
                .to_string();
        }
        Outcome::Waiting(waiting) => {
            return format!(
                "有 {} 個小工具的檔案目前讀不到，沒有改動任何檔案：\n{}",
                waiting.len(),
                describe_waiting(waiting)
            );
        }
        Outcome::Resumed { cleaned, waiting } => {
            let mut text = if *cleaned {
                PREVIOUS_FINISHED.to_string()
            } else {
                "上一次整併的舊檔案還沒有刪除，會在之後的啟動再試。\n".to_string()
            };
            if !waiting.is_empty() {
                let _ = writeln!(text, "注意：有 {} 個小工具還留在原處：", waiting.len());
                text.push_str(&describe_waiting(waiting));
            }
            return text;
        }
        Outcome::Migrated(summary) => summary,
    };
    let on_desktop = summary.moved.iter().filter(|m| m.enabled).count();
    let mut text = String::new();
    if summary.finished_previous {
        text.push_str(PREVIOUS_FINISHED);
    }
    let _ = writeln!(
        text,
        "整併完成：{} 個小工具（桌面上 {on_desktop} 個、停用或只在情境中 {} 個），{} 個情境，{} 個帳號憑證。",
        summary.moved.len(),
        summary.moved.len() - on_desktop,
        summary.scenes,
        summary.credentials
    );
    for item in &summary.moved {
        let _ = writeln!(
            text,
            "  {} -> {}（模式 {}{}）",
            item.old_key,
            item.new_key,
            item.mode,
            if item.enabled {
                ""
            } else {
                "，不在桌面上"
            }
        );
    }
    let backup = summary.backup.display().to_string();
    // `canonicalize` 會加上 Windows 的長路徑前綴，檔案總管不接受
    let _ = writeln!(text, "備份：{}", backup.trim_start_matches(r"\\?\"));
    if !summary.unreadable.is_empty() {
        let _ = writeln!(
            text,
            "注意：有 {} 個小工具的檔案目前讀不到，留在原處，下次啟動會再試：",
            summary.unreadable.len()
        );
        text.push_str(&describe_waiting(&summary.unreadable));
    }
    for warning in &summary.warnings {
        let _ = writeln!(text, "注意：{warning}");
    }
    text
}
