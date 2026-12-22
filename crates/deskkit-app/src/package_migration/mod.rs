//! 啟動時把舊的單一用途套件整併為新套件（22 → 10）：設定、資料、帳號憑證、版面、情境與提醒一起換鍵。
//!
//! 換鍵規則是 [`deskkit_common::family::migration`] 的純函數；本模組負責落盤，原則是**任何一刻中斷
//! 都不會遺失資料，下次啟動會接續或退回**：
//!
//! 1. 完整備份到 `backups\before-widget-merge-<時間>`（逐檔比對；含還原說明）。
//! 2. 寫下日誌 `package-migration\journal.json`（換鍵對照與檔案雜湊；不含任何設定內容）。
//! 3. 以新的鍵寫出設定、資料與憑證的**副本**。舊檔案完全不動。
//! 4. 原子儲存版面，連同這次整併的編號——這是唯一的分界點：編號與日誌相同就是「已整併」，
//!    否則一律視為沒有發生過，刪掉第 3 步的副本後重新開始。
//! 5. 改寫情境、提醒與版面備份（可重複執行）。
//! 6. **之後的啟動**才刪除舊檔案，而且必須沒有可復原的更新：更新失敗還原舊版時，更新快照
//!    不含 `widget-data` 與 `secrets`，舊版仍要找得到它們。
//!
//! 失敗時記錄原因並保留原本的設定，下次啟動再試。備份永遠不會自動刪除。

#![forbid(unsafe_code)]

mod files;
mod transform;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use deskkit_common::family::migration::{
    LEGACY_MIGRATION_MAP, MigrationPlan, StoredConfig, renamed_legacy,
};
use deskkit_common::package::{PackageRegistry, PackageSource};
use deskkit_common::trust::sha256_hex;
use deskkit_common::widget_config::{StoredConfigFile, read_stored_config, stored_config_bytes};
use deskkit_common::{InstanceKey, package_of};
use deskkit_connect::credential_files::{CredentialMove, SECRETS_DIR, plan_credential_moves};
use deskkit_desktop::scene_store::{SceneFile, parse_scene_file, serialize_scenes};
use deskkit_desktop::{
    PersistedLayout, load_layout_checked, refresh_backups_after_migration, serialize_layout,
    write_layout_bytes,
};
use serde::{Deserialize, Serialize};

use files::{Disk, FileRecord, StepHook, list_files, read_optional};
pub use transform::Held;
use transform::{DiskKeys, KeyMap};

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
const JOURNAL_DIR: &str = "package-migration";
const JOURNAL_FILE: &str = "package-migration/journal.json";
const JOURNAL_VERSION: u32 = 1;

/// 進行中的整併。只記錄鍵、相對路徑與雜湊，不含設定內容、待辦文字或憑證。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Journal {
    version: u32,
    /// 整併編號（與版面的 `package_migration` 相同代表已提交）
    id: String,
    /// 備份資料夾的相對路徑
    backup: String,
    /// 舊鍵 → 新鍵
    keys: KeyMap,
    /// 這次沒有處理的舊套件
    held: Held,
    /// 提交後必須保留的停用實例
    retained: Vec<String>,
    /// 新寫出的副本
    created: Vec<FileRecord>,
    /// 之後要刪除的舊檔案
    old: Vec<FileRecord>,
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
}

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
    /// 需要留意的事項
    pub warnings: Vec<String>,
}

/// [`run`] 的結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 沒有舊套件的資料（全新安裝或已整併完成）：沒有改動任何檔案
    NotNeeded,
    /// 讀不到版面，或它來自更新的版本：不判斷、不改動
    LayoutUnavailable,
    /// 這次完成了整併
    Migrated(Summary),
    /// 上一次的整併已提交；接續完成收尾（`cleaned` 為舊檔案是否已刪除）
    Resumed {
        /// 舊檔案是否已刪除
        cleaned: bool,
    },
}

/// 這次不能整併的舊套件：目標的整合套件不存在，或使用中的是使用者自己安裝的版本。
pub fn held_packages(registry: &PackageRegistry) -> Held {
    LEGACY_MIGRATION_MAP
        .iter()
        .filter(|legacy| legacy.is_renamed())
        .filter(|legacy| {
            registry.get(legacy.package_id).is_none()
                || registry
                    .get(legacy.legacy_id)
                    .is_some_and(|pkg| pkg.source == PackageSource::UserInstalled)
        })
        .map(|legacy| legacy.legacy_id.to_string())
        .collect()
}

/// 進行中（尚未收尾）的整併用到的新舊鍵：清除流程不可刪除它們的檔案。
pub fn protected_keys(data_dir: &Path) -> Vec<String> {
    fs::read(data_dir.join(JOURNAL_FILE))
        .ok()
        .and_then(|raw| serde_json::from_slice::<Journal>(&raw).ok())
        .map(|journal| {
            journal
                .keys
                .into_iter()
                .flat_map(|(old, new)| [old, new])
                .collect()
        })
        .unwrap_or_default()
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
    if let Some(journal) = read_journal(&disk)? {
        if is_committed(&journal, &layout) {
            finish(&disk, &journal, options.now)?;
            let cleaned = options.clean_up != CleanUp::Keep;
            if cleaned {
                clean_up(&disk, &journal)?;
            }
            return Ok(Outcome::Resumed { cleaned });
        }
        tracing::warn!("上次的小工具整併沒有完成，已退回並重新開始");
        discard(&disk, &journal, &layout)?;
    }

    transform::normalize_stems(&mut layout);
    let Some(work) = prepare(&disk, &layout, options)? else {
        return Ok(Outcome::NotNeeded);
    };
    let backup = back_up(&disk, options)?;
    let journal = Journal {
        version: JOURNAL_VERSION,
        id: work.id,
        backup: backup.clone(),
        keys: work.keys,
        held: options.held.clone(),
        retained: work.layout.retained_instances.clone(),
        created: work.created.iter().map(|f| f.record.clone()).collect(),
        old: work.old,
    };
    let mut summary = work.summary;
    summary.backup = options.data_dir.join(&backup);

    let committed = (|| {
        disk.write(JOURNAL_FILE, &serde_json::to_vec_pretty(&journal)?)?;
        for file in &work.created {
            let bytes = match &file.source {
                Source::Bytes(bytes) => bytes.clone(),
                Source::Copy(from) => disk.read(from)?,
            };
            if sha256_hex(&bytes) != file.record.sha256 {
                bail!("{} 的來源在整併期間被改動", file.record.rel);
            }
            disk.write_new(&file.record.rel, &bytes)?;
        }
        disk.step("commit layout", || {
            write_layout_bytes(
                &disk.path(LAYOUT_FILE),
                &work.layout_bytes,
                options.now,
                true,
            )
        })
    })();
    if let Err(err) = committed {
        let current = load_layout(options.data_dir)?.unwrap_or_default();
        if !is_committed(&journal, &current) {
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
            .all(|(old, new)| renamed_legacy(old).is_some() && InstanceKey::parse(new).is_some())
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

/// 版面是否已是這次整併之後的內容。舊版 `DeskKit` 存檔時會丟掉不認得的編號：新鍵在計畫時都未被
/// 使用，因此版面用到其中任何一個、又沒有啟用任何舊鍵，也代表已提交。
fn is_committed(journal: &Journal, layout: &PersistedLayout) -> bool {
    if layout.package_migration.as_deref() == Some(journal.id.as_str()) {
        return true;
    }
    let used = layout_keys(layout);
    journal.keys.values().any(|new| used.contains(new.as_str()))
        && !layout
            .enabled_widgets
            .iter()
            .any(|key| journal.keys.contains_key(key))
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

/// 屬於某個實例鍵的設定檔（主檔、備份、暫存與損毀另存檔）。
fn config_files_of(root: &Path, key: &str) -> Result<Vec<String>> {
    let mut found = list_files(root, CONFIGS_DIR)?;
    found.retain(|rel| {
        rel.strip_prefix("configs/")
            .and_then(key_of_config_file)
            .is_some_and(|owner| owner == key)
    });
    Ok(found)
}

fn scan_disk(root: &Path) -> Result<DiskKeys> {
    let mut keys = DiskKeys::default();
    for rel in list_files(root, CONFIGS_DIR)? {
        let name = rel.trim_start_matches("configs/");
        if let Some(key) = key_of_config_file(name) {
            keys.present.insert(key.to_string());
            if name.len() == key.len() + ".toml".len() {
                keys.live.insert(key.to_string());
            }
        }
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
            if !list_files(root, &format!("{WIDGET_DATA_DIR}/{name}"))?.is_empty() {
                keys.live.insert(name);
            }
        }
    }
    Ok(keys)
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

/// 計算整併後的一切內容；沒有舊資料時為 `None`。只讀取，不改動磁碟。
fn prepare(
    disk: &Disk<'_>,
    layout: &PersistedLayout,
    options: &Options<'_>,
) -> Result<Option<Work>> {
    let root = options.data_dir;
    let held = options.held;
    let scenes = read_scenes(root)?;
    let keys_on_disk = scan_disk(root)?;
    let plan = transform::plan(
        layout,
        &scenes,
        &keys_on_disk,
        held,
        options.first_run_order,
    );
    let credentials =
        plan_credential_moves(root, &|id| held.contains(id)).context("檢查帳號憑證失敗")?;
    let keys: KeyMap = plan
        .entries
        .iter()
        .map(|e| (e.old_key.clone(), e.new_key.clone()))
        .collect();
    let notifications = read_notifications(root)?;
    let notifications_change = notifications
        .as_deref()
        .is_some_and(|raw| transform::migrate_notifications(raw, &keys, held).is_some());
    if plan.is_noop()
        && credentials.is_empty()
        && !notifications_change
        && !transform::has_package_records(layout, held)
    {
        return Ok(None);
    }

    let mut summary = Summary::default();
    if !plan.unallocated.is_empty() {
        summary.warnings.push(format!(
            "有 {} 個小工具因同一套件的數量已達上限而保留原樣",
            plan.unallocated.len()
        ));
    }
    let mut created = Vec::new();
    let mut old = Vec::new();
    for entry in &plan.entries {
        collect_instance_files(
            disk,
            &plan,
            &entry.old_key,
            &mut created,
            &mut old,
            &mut summary,
        )?;
    }
    for credential in &credentials {
        collect_credential(disk, credential, &mut created, &mut old)?;
    }
    summary.credentials = credentials.len();

    let nanos = options
        .now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    // 加上內容雜湊：系統時鐘被調回時也不會與之前的整併同號
    let digest = sha256_hex(serialize_layout(layout)?.as_bytes());
    let id = format!("{nanos:x}-{}", &digest[..12]);
    let new_layout = transform::migrate_layout(layout, &plan, held, &id);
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
            mode: e.legacy.mode,
            enabled: new_layout.enabled_widgets.contains(&e.new_key),
        })
        .collect();
    Ok(Some(Work {
        id,
        keys,
        layout: new_layout,
        layout_bytes,
        created,
        old,
        summary,
    }))
}

/// 列出一個憑證要寫出的副本與之後要刪除的舊檔案。
fn collect_credential(
    disk: &Disk<'_>,
    credential: &CredentialMove,
    created: &mut Vec<NewFile>,
    old: &mut Vec<FileRecord>,
) -> Result<()> {
    let from = format!("{SECRETS_DIR}/{}", credential.from);
    let sha256 = sha256_hex(&disk.read(&from)?);
    old.push(FileRecord {
        rel: from.clone(),
        sha256: sha256.clone(),
    });
    created.push(NewFile {
        record: FileRecord {
            rel: format!("{SECRETS_DIR}/{}", credential.to),
            sha256,
        },
        source: Source::Copy(from),
    });
    Ok(())
}

fn read_notifications(root: &Path) -> Result<Option<String>> {
    Ok(read_optional(&root.join(NOTIFICATIONS_FILE))?.and_then(|raw| String::from_utf8(raw).ok()))
}

/// 列出一個實例要寫出的新檔案與之後要刪除的舊檔案。
fn collect_instance_files(
    disk: &Disk<'_>,
    plan: &MigrationPlan,
    old_key: &str,
    created: &mut Vec<NewFile>,
    old: &mut Vec<FileRecord>,
    summary: &mut Summary,
) -> Result<()> {
    let Some(entry) = plan.entry(old_key) else {
        return Ok(());
    };
    let new_key = &entry.new_key;
    let mut config = match read_stored_config(&disk.path(CONFIGS_DIR), old_key)
        .with_context(|| format!("讀取 {old_key} 的設定失敗"))?
    {
        StoredConfigFile::Readable(config) => config,
        StoredConfigFile::Missing => StoredConfig::default(),
        StoredConfigFile::Unreadable => {
            summary.warnings.push(format!(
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
    entry.legacy.migrate_config(&mut config);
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

/// 完整備份到新的資料夾並逐檔比對，回傳相對路徑。上次失敗的整併已留有內容完全相同的備份時沿用它。
fn back_up(disk: &Disk<'_>, options: &Options<'_>) -> Result<String> {
    let mut sources = Vec::new();
    for entry in fs::read_dir(disk.root).context("列出資料資料夾失敗")? {
        let entry = entry.context("列出資料資料夾失敗")?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().is_ok_and(|t| t.is_file()) && is_settings_file(&name) {
            sources.push(name);
        }
    }
    for dir in [CONFIGS_DIR, WIDGET_DATA_DIR, SECRETS_DIR] {
        sources.extend(list_files(disk.root, dir)?);
    }
    sources.sort();
    let mut records = Vec::with_capacity(sources.len());
    for rel in sources {
        let sha256 = sha256_hex(&disk.read(&rel)?);
        records.push(FileRecord { rel, sha256 });
    }
    let manifest = serde_json::to_vec_pretty(&records)?;

    let backups = disk.path(BACKUPS_DIR);
    let mut names: Vec<String> = Vec::new();
    if backups.try_exists().context("檢查備份資料夾失敗")? {
        for entry in fs::read_dir(&backups).context("列出備份資料夾失敗")? {
            let name = entry
                .context("列出備份資料夾失敗")?
                .file_name()
                .to_string_lossy()
                .into_owned();
            if name.starts_with(BACKUP_PREFIX) {
                names.push(name);
            }
        }
    }
    let is_intact = |base: &str| -> Result<bool> {
        for record in &records {
            let copy = read_optional(&disk.path(&format!("{base}/{}", record.rel)))?;
            if copy.is_none_or(|bytes| sha256_hex(&bytes) != record.sha256) {
                return Ok(false);
            }
        }
        Ok(true)
    };
    for name in &names {
        let base = format!("{BACKUPS_DIR}/{name}");
        if name.ends_with(PARTIAL_SUFFIX) {
            // 自己上次寫到一半的備份（來源都還在原處）
            let _ = disk.step("remove partial backup", || {
                fs::remove_dir_all(disk.path(&base))
            });
        } else if read_optional(&disk.path(&format!("{base}/{BACKUP_MANIFEST}")))?.as_deref()
            == Some(manifest.as_slice())
            && is_intact(&base)?
        {
            return Ok(base);
        }
    }

    let secs = options
        .now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (_, shown) = crate::diagnostics::local_timestamp(secs, options.utc_offset_minutes);
    let stamp = shown.replace(' ', "-").replace(':', "");
    let mut name = format!("{BACKUP_PREFIX}{stamp}");
    let mut n = 2;
    while disk.path(&format!("{BACKUPS_DIR}/{name}")).exists() {
        name = format!("{BACKUP_PREFIX}{stamp}-{n}");
        n += 1;
    }
    let target = format!("{BACKUPS_DIR}/{name}");
    let partial = format!("{target}{PARTIAL_SUFFIX}");
    for record in &records {
        let bytes = disk.read(&record.rel)?;
        if sha256_hex(&bytes) != record.sha256 {
            bail!("{} 在備份期間被改動", record.rel);
        }
        disk.write(&format!("{partial}/{}", record.rel), &bytes)?;
    }
    disk.write(
        &format!("{partial}/{BACKUP_README}"),
        restore_instructions(&shown).as_bytes(),
    )?;
    disk.write(&format!("{partial}/{BACKUP_MANIFEST}"), &manifest)?;
    disk.step("commit backup", || {
        fs::rename(disk.path(&partial), disk.path(&target))
    })?;
    Ok(target)
}

/// 備份資料夾裡的還原說明（以記事本開啟：加上 BOM、使用 CRLF）。
fn restore_instructions(when: &str) -> String {
    let text = format!(
        "\u{feff}DeskKit 小工具整併前的備份\n\
         備份時間：{when}\n\
         \n\
         這個版本的 DeskKit 把功能相近的小工具合併成一個，例如時鐘、行事曆與倒數日合併為「日期與時間」。\n\
         合併前，DeskKit 自動把你的設定完整複製到這個資料夾：桌面版面、情境、小工具設定、\n\
         待辦與計時資料，以及已連結帳號的登入憑證。\n\
         \n\
         一切正常時不需要理會這個資料夾。DeskKit 不會自動刪除它；確定用不到時可以自行刪除。\n\
         \n\
         如何還原\n\
         1. 在系統匣的 DeskKit 圖示上按右鍵，選擇結束。\n\
         2. 開啟 DeskKit 的資料夾，也就是這個資料夾往上兩層（檔案總管網址列輸入 %LOCALAPPDATA%\\DeskKit）。\n\
         3. 把其中的 configs、widget-data、secrets、package-migration 資料夾與所有 .json 檔案\n\
            （包含檔名中有 .json.bak 的備份）移到別的地方，先不要刪除。\n\
         4. 把這個備份資料夾裡的內容全部複製過去。{BACKUP_README} 與 {BACKUP_MANIFEST} 不必複製。\n\
         5. 安裝合併前的 DeskKit 版本，再啟動。若直接啟動新版，它會再合併一次。\n\
         \n\
         注意\n\
         - secrets 裡的登入憑證已加密，只能在這台電腦、同一個 Windows 帳號下使用。\n\
         - 小工具設定裡的密碼與金鑰同樣維持加密。待辦內容等其他文字沒有加密，\n\
           請不要把這個資料夾分享給別人。\n\
         - 若有 superseded 資料夾，裡面是合併期間又被改動過、因此另外保留的檔案。\n"
    );
    text.replace('\n', "\r\n")
}

/// 提交後的收尾：情境、提醒、版面備份。每一步都可以重複執行。
fn finish(disk: &Disk<'_>, journal: &Journal, now: SystemTime) -> Result<()> {
    // 舊版 `DeskKit` 存過檔的版面會少了編號與保留清單：補回去
    let layout_path = disk.path(LAYOUT_FILE);
    if let Some(mut layout) = load_layout(disk.root)? {
        if layout.package_migration.as_deref() != Some(journal.id.as_str()) {
            layout.package_migration = Some(journal.id.clone());
            for key in &journal.retained {
                if !layout.retained_instances.contains(key) {
                    layout.retained_instances.push(key.clone());
                }
            }
            let bytes = serialize_layout(&layout)?;
            disk.step("restore marker", || {
                write_layout_bytes(&layout_path, bytes.as_bytes(), now, true)
            })?;
        }
    }
    for name in SCENE_FILES {
        let Some(file) = read_optional(&disk.path(name))?.and_then(|raw| parse_scene_file(&raw))
        else {
            continue;
        };
        let migrated = transform::migrate_scenes(&file, &journal.keys);
        if migrated != file {
            disk.write(name, &serialize_scenes(&migrated)?)?;
        }
    }
    if let Some(raw) = read_notifications(disk.root)? {
        if let Some(text) = transform::migrate_notifications(&raw, &journal.keys, &journal.held) {
            disk.write(NOTIFICATIONS_FILE, text.as_bytes())?;
        }
    }
    disk.step("refresh layout backups", || {
        refresh_backups_after_migration(&layout_path, &journal.id)
    })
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
fn clean_up(disk: &Disk<'_>, journal: &Journal) -> Result<()> {
    let known: BTreeMap<&str, &FileRecord> =
        journal.old.iter().map(|f| (f.rel.as_str(), f)).collect();
    for key in journal.keys.keys() {
        retire_key(disk, key, &known, &journal.backup)?;
    }
    for file in secrets_in(&journal.old) {
        disk.retire(&file.rel, Some(file), &journal.backup)?;
    }
    remove_journal(disk)
}

fn secrets_in(files: &[FileRecord]) -> impl Iterator<Item = &FileRecord> {
    files.iter().filter(|f| f.rel.starts_with("secrets/"))
}

/// 退回未提交的整併：刪掉已寫出的副本。版面或情境正在使用的新鍵不動（那是使用者後來新增的）。
fn discard(disk: &Disk<'_>, journal: &Journal, layout: &PersistedLayout) -> Result<()> {
    let scenes = read_scenes(disk.root)?;
    let mut used = layout_keys(layout);
    used.extend(
        scenes
            .scenes
            .iter()
            .flat_map(|s| &s.content.instances)
            .map(|i| i.key.as_str()),
    );
    let known: BTreeMap<&str, &FileRecord> = journal
        .created
        .iter()
        .map(|f| (f.rel.as_str(), f))
        .collect();
    for key in journal.keys.values() {
        if !used.contains(key.as_str()) {
            retire_key(disk, key, &known, &journal.backup)?;
        }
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
            disk.retire(&file.rel, Some(file), &journal.backup)?;
        }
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
    let held = Held::new();
    let outcome = run(&Options {
        data_dir: &full,
        held: &held,
        first_run_order: options.first_run_order,
        now: options.now,
        utc_offset_minutes: options.utc_offset_minutes,
        clean_up: CleanUp::Now,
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
        Outcome::Resumed { cleaned } => {
            return if *cleaned {
                "已完成上一次整併的收尾，舊檔案已刪除。\n".to_string()
            } else {
                "已完成上一次整併的收尾，舊檔案會在之後的啟動刪除。\n".to_string()
            };
        }
        Outcome::Migrated(summary) => summary,
    };
    let on_desktop = summary.moved.iter().filter(|m| m.enabled).count();
    let mut text = String::new();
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
    for warning in &summary.warnings {
        let _ = writeln!(text, "注意：{warning}");
    }
    text
}

/// 停用中、模式相同的保留實例：使用者再新增同一種小工具時沿用它，原本的內容（例如待辦）會回來，
/// 與整併前「重新啟用」的行為相同。回傳要啟用的鍵。
pub fn retained_instance_for_mode(
    layout: &PersistedLayout,
    configs_dir: &Path,
    package: &str,
    mode: &str,
) -> Option<String> {
    let mode_key = deskkit_common::family::registry::MODE_CONFIG_KEY;
    layout
        .retained_instances
        .iter()
        .filter(|key| package_of(key) == package && !layout.enabled_widgets.contains(key))
        .find(|key| {
            matches!(
                read_stored_config(configs_dir, key),
                Ok(StoredConfigFile::Readable(config))
                    if config.values.get(mode_key).is_some_and(|m| m == mode)
            )
        })
        .cloned()
}
